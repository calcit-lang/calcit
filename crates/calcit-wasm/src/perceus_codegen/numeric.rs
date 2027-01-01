//! Native numeric (`i32`/`i64`/`f32`/`f64`) and `Number` arithmetic, bitwise, comparison,
//! conversion, formatting, and parsing codegen.

use super::*;

pub(super) const SAFE_INT_MAX_U128: u128 = 9_007_199_254_740_991; // 2^53 - 1

pub(super) fn safe_int_bound_from_type(ty: &CalcitTypeAnnotation) -> Option<(u128, bool)> {
  if let Some(exp) = unwrap_schema_alias(ty) {
    return safe_int_bound_from_type(exp.as_ref());
  }
  match ty {
    CalcitTypeAnnotation::Numeric(r) => match r {
      CalcitNumericRefinement::Int8 => Some((128, true)),
      CalcitNumericRefinement::UInt8 => Some((255, true)),
      CalcitNumericRefinement::Int16 => Some((32_768, true)),
      CalcitNumericRefinement::UInt16 => Some((65_535, true)),
      CalcitNumericRefinement::Int32 => Some((2_147_483_648, true)),
      CalcitNumericRefinement::UInt32 | CalcitNumericRefinement::Char => Some((4_294_967_295, true)),
      // `Int64` / `UInt64` hold full 64-bit integers (> 2^53 - 1) and use `emit_native_numeric_expr` directly.
      CalcitNumericRefinement::Int64
      | CalcitNumericRefinement::UInt64
      | CalcitNumericRefinement::Float32
      | CalcitNumericRefinement::Float64 => None,
    },
    _ => None,
  }
}

fn expr_has_unasserted_arith(expr: &PerceusExpr) -> (bool, bool) {
  match &expr.kind {
    PerceusExprKind::CallProc {
      proc: proc @ (CalcitProc::NativeAdd | CalcitProc::NativeMinus | CalcitProc::NativeMultiply),
      args,
    } => {
      let mut has_sub = *proc == CalcitProc::NativeMinus;
      for a in args {
        let (_, sub) = expr_has_unasserted_arith(a);
        has_sub |= sub;
      }
      (true, has_sub)
    }
    PerceusExprKind::If {
      then_branch, else_branch, ..
    } => {
      let (a1, s1) = expr_has_unasserted_arith(then_branch);
      let (a2, s2) = expr_has_unasserted_arith(else_branch);
      (a1 || a2, s1 || s2)
    }
    PerceusExprKind::Do(items) => items.last().map_or((false, false), expr_has_unasserted_arith),
    PerceusExprKind::Let { body, .. } => body.last().map_or((false, false), expr_has_unasserted_arith),
    _ => (false, false),
  }
}

/// Native WASM scalar representation for statically refined Calcit numeric types.
///
/// While ABI boundaries (function calls, heap slots, closures) use canonical `f64`
/// so `Numeric(_)` remains seamlessly compatible with `Number`, intra-function
/// expressions, `let` bindings, `loop`/`recur` accumulators, arithmetic, bitwise
/// ops, remainder, and comparisons lower directly to native `i32` / `i64` / `f32`
/// WASM instructions without `f64` roundtrips.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum NativeNumericKind {
  /// Signed 32-bit integer (`Int8`, `Int16`, `Int32`).
  I32S,
  /// Unsigned 32-bit integer (`UInt8`, `UInt16`, `UInt32`, `Char`).
  I32U,
  /// Signed 64-bit integer (`Int64`).
  I64S,
  /// Unsigned 64-bit integer (`UInt64`).
  I64U,
  /// 32-bit IEEE-754 float (`Float32`).
  F32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum NativeCmpOp {
  Lt,
  Gt,
  Le,
  Ge,
}

impl NativeNumericKind {
  pub(super) fn from_refinement(r: CalcitNumericRefinement) -> Option<Self> {
    match r {
      CalcitNumericRefinement::Int8 | CalcitNumericRefinement::Int16 | CalcitNumericRefinement::Int32 => Some(Self::I32S),
      CalcitNumericRefinement::UInt8
      | CalcitNumericRefinement::UInt16
      | CalcitNumericRefinement::UInt32
      | CalcitNumericRefinement::Char => Some(Self::I32U),
      CalcitNumericRefinement::Int64 => Some(Self::I64S),
      CalcitNumericRefinement::UInt64 => Some(Self::I64U),
      CalcitNumericRefinement::Float32 => Some(Self::F32),
      CalcitNumericRefinement::Float64 => None,
    }
  }

  pub(super) fn from_type(ty: &CalcitTypeAnnotation) -> Option<Self> {
    match ty {
      CalcitTypeAnnotation::Numeric(r) => Self::from_refinement(*r),
      _ => None,
    }
  }

  pub(super) fn val_type(self) -> ValType {
    match self {
      Self::I32S | Self::I32U => ValType::I32,
      Self::I64S | Self::I64U => ValType::I64,
      Self::F32 => ValType::F32,
    }
  }

  pub(super) fn is_int(self) -> bool {
    !matches!(self, Self::F32)
  }

  pub(super) fn is_signed(self) -> bool {
    matches!(self, Self::I32S | Self::I64S)
  }

  pub(super) fn fits_literal(self, n: f64) -> bool {
    match self {
      Self::I32S => n.is_finite() && n.fract() == 0.0 && n >= f64::from(i32::MIN) && n <= f64::from(i32::MAX),
      Self::I32U => n.is_finite() && n.fract() == 0.0 && n >= 0.0 && n <= f64::from(u32::MAX),
      Self::I64S => n.is_finite() && n.fract() == 0.0 && (-9_007_199_254_740_991.0..=9_007_199_254_740_991.0).contains(&n),
      Self::I64U => n.is_finite() && n.fract() == 0.0 && (0.0..=9_007_199_254_740_991.0).contains(&n),
      Self::F32 => !n.is_nan() && ((n as f32) as f64) == n,
    }
  }

  pub(super) fn add_instr(self) -> Instruction<'static> {
    match self {
      Self::I32S | Self::I32U => Instruction::I32Add,
      Self::I64S | Self::I64U => Instruction::I64Add,
      Self::F32 => Instruction::F32Add,
    }
  }

  pub(super) fn sub_instr(self) -> Instruction<'static> {
    match self {
      Self::I32S | Self::I32U => Instruction::I32Sub,
      Self::I64S | Self::I64U => Instruction::I64Sub,
      Self::F32 => Instruction::F32Sub,
    }
  }

  pub(super) fn mul_instr(self) -> Instruction<'static> {
    match self {
      Self::I32S | Self::I32U => Instruction::I32Mul,
      Self::I64S | Self::I64U => Instruction::I64Mul,
      Self::F32 => Instruction::F32Mul,
    }
  }

  pub(super) fn div_instr(self) -> Instruction<'static> {
    match self {
      Self::I32S => Instruction::I32DivS,
      Self::I32U => Instruction::I32DivU,
      Self::I64S => Instruction::I64DivS,
      Self::I64U => Instruction::I64DivU,
      Self::F32 => Instruction::F32Div,
    }
  }

  pub(super) fn cmp_instr(self, op: NativeCmpOp) -> Instruction<'static> {
    match (self, op) {
      (Self::I32S, NativeCmpOp::Lt) => Instruction::I32LtS,
      (Self::I32S, NativeCmpOp::Gt) => Instruction::I32GtS,
      (Self::I32S, NativeCmpOp::Le) => Instruction::I32LeS,
      (Self::I32S, NativeCmpOp::Ge) => Instruction::I32GeS,
      (Self::I32U, NativeCmpOp::Lt) => Instruction::I32LtU,
      (Self::I32U, NativeCmpOp::Gt) => Instruction::I32GtU,
      (Self::I32U, NativeCmpOp::Le) => Instruction::I32LeU,
      (Self::I32U, NativeCmpOp::Ge) => Instruction::I32GeU,
      (Self::I64S, NativeCmpOp::Lt) => Instruction::I64LtS,
      (Self::I64S, NativeCmpOp::Gt) => Instruction::I64GtS,
      (Self::I64S, NativeCmpOp::Le) => Instruction::I64LeS,
      (Self::I64S, NativeCmpOp::Ge) => Instruction::I64GeS,
      (Self::I64U, NativeCmpOp::Lt) => Instruction::I64LtU,
      (Self::I64U, NativeCmpOp::Gt) => Instruction::I64GtU,
      (Self::I64U, NativeCmpOp::Le) => Instruction::I64LeU,
      (Self::I64U, NativeCmpOp::Ge) => Instruction::I64GeU,
      (Self::F32, NativeCmpOp::Lt) => Instruction::F32Lt,
      (Self::F32, NativeCmpOp::Gt) => Instruction::F32Gt,
      (Self::F32, NativeCmpOp::Le) => Instruction::F32Le,
      (Self::F32, NativeCmpOp::Ge) => Instruction::F32Ge,
    }
  }

  pub(super) fn join_for_cmp(a: Self, b: Self) -> Option<Self> {
    if a == b {
      return Some(a);
    }
    match (a, b) {
      (Self::I32S, Self::I32U)
      | (Self::I32U, Self::I32S)
      | (Self::I32S, Self::I64S)
      | (Self::I64S, Self::I32S)
      | (Self::I32U, Self::I64S)
      | (Self::I64S, Self::I32U) => Some(Self::I64S),
      (Self::I32U, Self::I64U) | (Self::I64U, Self::I32U) => Some(Self::I64U),
      _ => None,
    }
  }
}

impl<'a> FnCodegen<'a> {
  pub(super) fn emit_f64_unop(
    &mut self,
    args: &[PerceusExpr],
    op: Instruction<'static>,
    name: &str,
  ) -> Result<(), PerceusCodegenError> {
    self.expect_arity(name, args, 1)?;
    self.emit_expr(&args[0])?;
    self.emit(op);
    Ok(())
  }

  pub(super) fn emit_f64_binop(
    &mut self,
    args: &[PerceusExpr],
    op: Instruction<'static>,
    name: &str,
  ) -> Result<(), PerceusCodegenError> {
    self.expect_arity(name, args, 2)?;
    self.emit_expr(&args[0])?;
    self.emit_expr(&args[1])?;
    self.emit(op);
    Ok(())
  }

  pub(super) fn emit_f64_chain_cmp(
    &mut self,
    args: &[PerceusExpr],
    op: Instruction<'static>,
    name: &str,
  ) -> Result<(), PerceusCodegenError> {
    if args.len() < 2 {
      return Err(PerceusCodegenError::new(
        self.owner,
        format!("`{name}` expects at least 2 arguments, got {}", args.len()),
      ));
    }
    if args.len() == 2 {
      self.emit_expr(&args[0])?;
      self.emit_expr(&args[1])?;
      self.emit(op);
      return Ok(());
    }
    let mut vals = Vec::with_capacity(args.len());
    for arg in args {
      self.emit_expr(arg)?;
      let l = self.alloc_local(ValType::F64);
      self.emit(Instruction::LocalSet(l));
      vals.push(l);
    }
    self.emit(Instruction::LocalGet(vals[0]));
    self.emit(Instruction::LocalGet(vals[1]));
    self.emit(op.clone());
    for pair in vals.windows(2).skip(1) {
      self.emit(Instruction::LocalGet(pair[0]));
      self.emit(Instruction::LocalGet(pair[1]));
      self.emit(op.clone());
      self.emit(Instruction::I32And);
    }
    Ok(())
  }

  pub(super) fn emit_f64_to_i32_checked(&mut self) {
    // Trap unless `x` is a finite exact integer within `i32::MIN..=u32::MAX` (-2147483648..=4294967295).
    let x_tmp = self.alloc_local(ValType::F64);
    self.emit(Instruction::LocalTee(x_tmp));
    self.emit(Instruction::LocalGet(x_tmp));
    self.emit(Instruction::F64Trunc);
    self.emit(Instruction::F64Ne);
    self.emit(Instruction::LocalGet(x_tmp));
    self.emit(Instruction::F64Const(Ieee64::from(f64::from(i32::MIN))));
    self.emit(Instruction::F64Lt);
    self.emit(Instruction::I32Or);
    self.emit(Instruction::LocalGet(x_tmp));
    self.emit(Instruction::F64Const(Ieee64::from(f64::from(u32::MAX))));
    self.emit(Instruction::F64Gt);
    self.emit(Instruction::I32Or);
    self.emit(Instruction::If(BlockType::Empty));
    self.block_depth += 1;
    self.emit(Instruction::Unreachable);
    self.emit(Instruction::End);
    self.block_depth -= 1;
    self.emit(Instruction::LocalGet(x_tmp));
    self.emit(Instruction::I64TruncF64S);
    self.emit(Instruction::I32WrapI64);
  }

  /// Emits an expression directly as an `i32` operand for 32-bit bitwise operations,
  /// eliding `f64` round-trips and `emit_f64_to_i32_checked` when the operand is a valid
  /// integer literal, a proven-range native local, a nested bitwise operation, or a
  /// proven safe integer within `i32::MIN..=u32::MAX`.
  pub(super) fn emit_i32_bitwise_operand(&mut self, expr: &PerceusExpr) -> Result<(), PerceusCodegenError> {
    if let Some(s_expr) = match_i32_modular_wrap_if(expr)
      && self
        .expr_proven_safe_int_bound(s_expr)
        .is_some_and(|(b, _)| b <= I32_MOD_WRAP_MAX_INPUT)
    {
      self.emit_proven_safe_i64_expr(s_expr)?;
      self.emit(Instruction::I32WrapI64);
      return Ok(());
    }
    match &expr.kind {
      PerceusExprKind::Literal(TypedLiteral::Number(n))
        if n.is_finite() && n.fract() == 0.0 && *n >= f64::from(i32::MIN) && *n <= f64::from(u32::MAX) =>
      {
        self.emit(Instruction::I32Const((*n as i64) as i32));
        return Ok(());
      }
      PerceusExprKind::Local { sym, idx } => {
        let local = PerceusLocal::new(sym.clone(), *idx);
        if let Some((native_idx, kind)) = self.lookup_native_local(&local) {
          match kind {
            NativeNumericKind::I32S | NativeNumericKind::I32U => {
              self.emit(Instruction::LocalGet(native_idx));
              return Ok(());
            }
            NativeNumericKind::I64S | NativeNumericKind::I64U => {
              if let Some((bound, _)) = self.expr_proven_safe_int_bound(expr) {
                if bound <= i32::MIN.unsigned_abs() as u128 {
                  self.emit(Instruction::LocalGet(native_idx));
                  self.emit(Instruction::I32WrapI64);
                  return Ok(());
                } else if bound <= u32::MAX as u128 {
                  if kind == NativeNumericKind::I64S {
                    self.emit(Instruction::LocalGet(native_idx));
                    self.emit(Instruction::I64Const(i64::from(i32::MIN)));
                    self.emit(Instruction::I64LtS);
                    self.emit(Instruction::If(BlockType::Empty));
                    self.block_depth += 1;
                    self.emit(Instruction::Unreachable);
                    self.emit(Instruction::End);
                    self.block_depth -= 1;
                  }
                  self.emit(Instruction::LocalGet(native_idx));
                  self.emit(Instruction::I32WrapI64);
                  return Ok(());
                }
              }
            }
            NativeNumericKind::F32 => {}
          }
        }
      }
      PerceusExprKind::CallProc { proc, args } => {
        if let Some(res) = self.try_emit_i32_bitwise_proc(*proc, args) {
          return res;
        }
      }
      PerceusExprKind::CallDirect {
        callee_ns,
        callee_def,
        args,
      } if callee_ns.as_ref() == "calcit.core" => {
        if callee_def.as_ref() == "&assert-numeric" && args.len() == 1 {
          return self.emit_i32_bitwise_operand(&args[0]);
        }
        if let Ok(proc) = callee_def.parse::<CalcitProc>()
          && let Some(res) = self.try_emit_i32_bitwise_proc(proc, args)
        {
          return res;
        }
      }
      _ => {}
    }
    if self.expr_is_signed_i32_proven(expr) {
      return self.emit_native_numeric_expr(expr, NativeNumericKind::I32S);
    }
    if let Some((bound, _)) = self.expr_proven_safe_int_bound(expr)
      && bound <= i32::MIN.unsigned_abs() as u128
    {
      self.emit_proven_safe_i64_expr(expr)?;
      self.emit(Instruction::I32WrapI64);
      return Ok(());
    }
    self.emit_expr(expr)?;
    self.emit_f64_to_i32_checked();
    Ok(())
  }

  fn try_emit_i32_bitwise_proc(&mut self, proc: CalcitProc, args: &[PerceusExpr]) -> Option<Result<(), PerceusCodegenError>> {
    let binop = match proc {
      CalcitProc::BitAnd if args.len() == 2 => Some(Instruction::I32And),
      CalcitProc::BitOr if args.len() == 2 => Some(Instruction::I32Or),
      CalcitProc::BitXor if args.len() == 2 => Some(Instruction::I32Xor),
      CalcitProc::BitImul if args.len() == 2 => Some(Instruction::I32Mul),
      CalcitProc::BitShl if args.len() == 2 => Some(Instruction::I32Shl),
      CalcitProc::BitShr if args.len() == 2 => Some(Instruction::I32ShrS),
      CalcitProc::BitUshr if args.len() == 2 => Some(Instruction::I32ShrU),
      CalcitProc::BitNot if args.len() == 1 => {
        return Some((|| {
          self.emit_i32_bitwise_operand(&args[0])?;
          self.emit(Instruction::I32Const(-1));
          self.emit(Instruction::I32Xor);
          Ok(())
        })());
      }
      _ => None,
    };
    binop.map(|op| {
      self.emit_i32_bitwise_operand(&args[0])?;
      self.emit_i32_bitwise_operand(&args[1])?;
      self.emit(op);
      Ok(())
    })
  }

  pub(super) fn emit_i32_bit_binop(
    &mut self,
    args: &[PerceusExpr],
    op: Instruction<'static>,
    unsigned_result: bool,
    name: &str,
  ) -> Result<(), PerceusCodegenError> {
    self.expect_arity(name, args, 2)?;
    self.emit_i32_bitwise_operand(&args[0])?;
    self.emit_i32_bitwise_operand(&args[1])?;
    self.emit(op);
    self.emit(if unsigned_result {
      Instruction::F64ConvertI32U
    } else {
      Instruction::F64ConvertI32S
    });
    Ok(())
  }

  pub(super) fn emit_f64_to_native(&mut self, kind: NativeNumericKind) {
    match kind {
      NativeNumericKind::I32S => self.emit(Instruction::I32TruncF64S),
      NativeNumericKind::I32U => self.emit(Instruction::I32TruncF64U),
      NativeNumericKind::I64S => self.emit(Instruction::I64TruncF64S),
      NativeNumericKind::I64U => self.emit(Instruction::I64TruncF64U),
      NativeNumericKind::F32 => self.emit(Instruction::F32DemoteF64),
    }
  }

  pub(super) fn emit_native_to_f64(&mut self, kind: NativeNumericKind) {
    match kind {
      NativeNumericKind::I32S => self.emit(Instruction::F64ConvertI32S),
      NativeNumericKind::I32U => self.emit(Instruction::F64ConvertI32U),
      NativeNumericKind::I64S => self.emit(Instruction::F64ConvertI64S),
      NativeNumericKind::I64U => self.emit(Instruction::F64ConvertI64U),
      NativeNumericKind::F32 => self.emit(Instruction::F64PromoteF32),
    }
  }

  pub(super) fn emit_native_convert(&mut self, from: NativeNumericKind, to: NativeNumericKind) {
    use NativeNumericKind::*;
    match (from, to) {
      (I32S, I32S)
      | (I32U, I32U)
      | (I32S, I32U)
      | (I32U, I32S)
      | (I64S, I64S)
      | (I64U, I64U)
      | (I64S, I64U)
      | (I64U, I64S)
      | (F32, F32) => {}
      (I32S, I64S) | (I32S, I64U) => self.emit(Instruction::I64ExtendI32S),
      (I32U, I64S) | (I32U, I64U) => self.emit(Instruction::I64ExtendI32U),
      (I64S, I32S) | (I64S, I32U) | (I64U, I32S) | (I64U, I32U) => self.emit(Instruction::I32WrapI64),
      (I32S, F32) => self.emit(Instruction::F32ConvertI32S),
      (I32U, F32) => self.emit(Instruction::F32ConvertI32U),
      (I64S, F32) => self.emit(Instruction::F32ConvertI64S),
      (I64U, F32) => self.emit(Instruction::F32ConvertI64U),
      (F32, I32S) => self.emit(Instruction::I32TruncF32S),
      (F32, I32U) => self.emit(Instruction::I32TruncF32U),
      (F32, I64S) => self.emit(Instruction::I64TruncF32S),
      (F32, I64U) => self.emit(Instruction::I64TruncF32U),
    }
  }

  pub(super) fn emit_native_zero(&mut self, kind: NativeNumericKind) {
    match kind {
      NativeNumericKind::I32S | NativeNumericKind::I32U => self.emit(Instruction::I32Const(0)),
      NativeNumericKind::I64S | NativeNumericKind::I64U => self.emit(Instruction::I64Const(0)),
      NativeNumericKind::F32 => self.emit(Instruction::F32Const(Ieee32::from(0.0))),
    }
  }

  pub(super) fn emit_native_abs_i32(&mut self) {
    let x = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalTee(x));
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::I32LtS);
    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    self.block_depth += 1;
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalGet(x));
    self.emit(Instruction::I32Sub);
    self.emit(Instruction::Else);
    self.emit(Instruction::LocalGet(x));
    self.emit(Instruction::End);
    self.block_depth -= 1;
  }

  pub(super) fn emit_native_abs_i64(&mut self) {
    let x = self.alloc_local(ValType::I64);
    self.emit(Instruction::LocalTee(x));
    self.emit(Instruction::I64Const(0));
    self.emit(Instruction::I64LtS);
    self.emit(Instruction::If(BlockType::Result(ValType::I64)));
    self.block_depth += 1;
    self.emit(Instruction::I64Const(0));
    self.emit(Instruction::LocalGet(x));
    self.emit(Instruction::I64Sub);
    self.emit(Instruction::Else);
    self.emit(Instruction::LocalGet(x));
    self.emit(Instruction::End);
    self.block_depth -= 1;
  }

  pub(super) fn emit_f32_eq_locals(&mut self, a: u32, b: u32) {
    self.emit(Instruction::LocalGet(a));
    self.emit(Instruction::LocalGet(b));
    self.emit(Instruction::F32Eq);
    self.emit(Instruction::LocalGet(a));
    self.emit(Instruction::LocalGet(a));
    self.emit(Instruction::F32Ne);
    self.emit(Instruction::LocalGet(b));
    self.emit(Instruction::LocalGet(b));
    self.emit(Instruction::F32Ne);
    self.emit(Instruction::I32And);
    self.emit(Instruction::I32Or);
  }

  pub(super) fn expr_native_kind(&mut self, expr: &PerceusExpr) -> Option<NativeNumericKind> {
    if let PerceusExprKind::Local { sym, idx } = &expr.kind {
      let local = PerceusLocal::new(sym.clone(), *idx);
      if let Some((_, kind)) = self.lookup_native_local(&local) {
        return Some(kind);
      }
    }
    let eff = self.effective_type(expr);
    if let Some(kind) = NativeNumericKind::from_type(eff.as_ref()) {
      return self.adjust_32bit_arith_native_kind(expr, kind);
    }
    if self.promote_number_lets_to_i64
      && matches!(eff.as_ref(), CalcitTypeAnnotation::Number)
      && !matches!(&expr.kind, PerceusExprKind::Literal(_) | PerceusExprKind::Local { .. })
      && self.expr_proven_safe_int_bound(expr).is_some_and(|(_, nz)| nz)
    {
      return Some(NativeNumericKind::I64S);
    }
    None
  }

  /// Widens unasserted `Int32`/`UInt32` arithmetic (`+`/`-`/`*`) that can exceed
  /// 32-bit range to `I64S` (when proven within IEEE-754 safe integer range) or
  /// `None` (`f64`), preserving exact Native/JS overflow parity instead of 32-bit
  /// modular wraparound.
  pub(in crate::perceus_codegen) fn adjust_32bit_arith_native_kind(
    &mut self,
    expr: &PerceusExpr,
    kind: NativeNumericKind,
  ) -> Option<NativeNumericKind> {
    if !matches!(kind, NativeNumericKind::I32S | NativeNumericKind::I32U) {
      return Some(kind);
    }
    let (has_arith, has_sub) = expr_has_unasserted_arith(expr);
    if !has_arith {
      return Some(kind);
    }
    let bound = self.expr_proven_safe_int_bound(expr);
    match kind {
      NativeNumericKind::I32S if bound.is_some_and(|(b, _)| b <= i32::MAX as u128) => Some(NativeNumericKind::I32S),
      NativeNumericKind::I32U if !has_sub && bound.is_some_and(|(b, _)| b <= u32::MAX as u128) => Some(NativeNumericKind::I32U),
      _ if bound.is_some() => Some(NativeNumericKind::I64S),
      _ => None,
    }
  }

  pub(in crate::perceus_codegen) fn promoted_let_native_kind(
    &mut self,
    bind_eff: &CalcitTypeAnnotation,
    init: &PerceusExpr,
  ) -> (Option<NativeNumericKind>, Option<(u128, bool)>, bool) {
    let val_ty = wasm_val_type(bind_eff);
    let raw_explicit = NativeNumericKind::from_type(bind_eff);
    let explicit_kind = raw_explicit.and_then(|k| self.adjust_32bit_arith_native_kind(init, k));
    let init_safe_bound = if val_ty == ValType::F64
      && (explicit_kind.is_none() || (raw_explicit != explicit_kind && explicit_kind == Some(NativeNumericKind::I64S)))
    {
      self.expr_proven_safe_int_bound(init)
    } else {
      None
    };
    let use_proven_safe_i64 =
      explicit_kind == Some(NativeNumericKind::I64S) && raw_explicit != Some(NativeNumericKind::I64S) && init_safe_bound.is_some();
    if let Some(kind) = explicit_kind {
      return (Some(kind), init_safe_bound, use_proven_safe_i64);
    }
    if raw_explicit.is_none()
      && self.promote_number_lets_to_i64
      && matches!(bind_eff, CalcitTypeAnnotation::Number)
      && init_safe_bound.is_some_and(|(_, nz)| nz)
    {
      return (Some(NativeNumericKind::I64S), init_safe_bound, true);
    }
    (None, init_safe_bound, false)
  }

  pub(super) fn expr_is_signed_i32_proven(&mut self, expr: &PerceusExpr) -> bool {
    match &expr.kind {
      PerceusExprKind::Literal(TypedLiteral::Number(n)) => NativeNumericKind::I32S.fits_literal(*n),
      PerceusExprKind::Local { sym, idx } => {
        let local = PerceusLocal::new(sym.clone(), *idx);
        if let Some((_, kind)) = self.lookup_native_local(&local) {
          return kind == NativeNumericKind::I32S;
        }
        let eff = self.effective_type(expr);
        matches!(
          eff.as_ref(),
          CalcitTypeAnnotation::Numeric(
            CalcitNumericRefinement::Int8
              | CalcitNumericRefinement::Int16
              | CalcitNumericRefinement::Int32
              | CalcitNumericRefinement::UInt8
              | CalcitNumericRefinement::UInt16
          )
        )
      }
      _ => {
        let eff = self.effective_type(expr);
        matches!(
          eff.as_ref(),
          CalcitTypeAnnotation::Numeric(
            CalcitNumericRefinement::Int8
              | CalcitNumericRefinement::Int16
              | CalcitNumericRefinement::Int32
              | CalcitNumericRefinement::UInt8
              | CalcitNumericRefinement::UInt16
          )
        )
      }
    }
  }

  pub(super) fn kind_compatible_for_target(src: NativeNumericKind, target: NativeNumericKind) -> bool {
    use NativeNumericKind::*;
    matches!(
      (src, target),
      (I32S, I32S) | (I32U, I32U) | (I64S, I64S) | (I64U, I64U) | (F32, F32) | (I32S, I64S) | (I32U, I64S) | (I32U, I64U)
    )
  }

  pub(super) fn expr_is_native_compatible(&mut self, expr: &PerceusExpr, target: NativeNumericKind) -> bool {
    match &expr.kind {
      PerceusExprKind::Literal(TypedLiteral::Number(n)) => target.fits_literal(*n),
      PerceusExprKind::Local { .. } => self
        .expr_native_kind(expr)
        .is_some_and(|k| Self::kind_compatible_for_target(k, target)),
      PerceusExprKind::CallDirect {
        callee_ns,
        callee_def,
        args,
      } if callee_ns.as_ref() == "calcit.core" && callee_def.as_ref() == "&assert-numeric" && args.len() == 1 => {
        let eff = self.effective_type(expr);
        NativeNumericKind::from_type(eff.as_ref()).is_some_and(|k| Self::kind_compatible_for_target(k, target))
      }
      PerceusExprKind::CallDirect {
        callee_ns,
        callee_def,
        args,
      } if callee_ns.as_ref() == "calcit.core" => {
        if let Ok(proc) = callee_def.parse::<CalcitProc>()
          && self.can_emit_native_proc(proc, args, target)
        {
          true
        } else if self.can_emit_native_core_op(callee_def.as_ref(), args, target) {
          true
        } else {
          let eff = self.effective_type(expr);
          NativeNumericKind::from_type(eff.as_ref()).is_some_and(|k| Self::kind_compatible_for_target(k, target))
        }
      }
      PerceusExprKind::CallMethod { receiver, method, args } => {
        let clean = method.trim_start_matches('.').trim_start_matches(':');
        let recv_eff = self.effective_type(receiver);
        if matches!(recv_eff.as_ref(), CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_)) {
          match clean {
            "rem" if target.is_int() && args.len() == 1 => {
              self.expr_is_native_compatible(receiver, target) && self.expr_is_native_compatible(&args[0], target)
            }
            "abs" if args.is_empty() => self.expr_is_native_compatible(receiver, target),
            _ => false,
          }
        } else {
          false
        }
      }
      PerceusExprKind::Let { binding, init, body } => {
        let Some(last) = body.last() else {
          return false;
        };
        let init_eff = self.effective_type(init);
        let bind_eff = merge_type_evidence(&binding.ty, &init_eff);
        let (promoted_kind, init_safe_bound, _) = self.promoted_let_native_kind(bind_eff.as_ref(), init);
        let init_safe_bound = init_safe_bound.or_else(|| self.expr_proven_safe_int_bound(init));
        let local = binding.local();
        self.local_eff_types.entry(local.clone()).or_default().push(bind_eff);
        self.local_safe_int_bounds.entry(local.clone()).or_default().push(init_safe_bound);
        self
          .native_local_scopes
          .entry(local.clone())
          .or_default()
          .push(promoted_kind.map(|k| (0, k)));
        let ok = self.expr_is_native_compatible(last, target);
        if let Some(stack) = self.local_eff_types.get_mut(&local) {
          stack.pop();
        }
        if let Some(stack) = self.local_safe_int_bounds.get_mut(&local) {
          stack.pop();
        }
        if let Some(stack) = self.native_local_scopes.get_mut(&local) {
          stack.pop();
        }
        ok
      }
      PerceusExprKind::CallProc { proc, args } => {
        if self.can_emit_native_proc(*proc, args, target) {
          true
        } else {
          let eff = self.effective_type(expr);
          NativeNumericKind::from_type(eff.as_ref()).is_some_and(|k| Self::kind_compatible_for_target(k, target))
        }
      }
      PerceusExprKind::If {
        then_branch, else_branch, ..
      } => {
        let then_ok = matches!(self.effective_type(then_branch).as_ref(), CalcitTypeAnnotation::Never)
          || self.expr_is_native_compatible(then_branch, target);
        let else_ok = matches!(self.effective_type(else_branch).as_ref(), CalcitTypeAnnotation::Never)
          || self.expr_is_native_compatible(else_branch, target);
        then_ok && else_ok
      }
      PerceusExprKind::Do(items) => items.last().is_some_and(|last| self.expr_is_native_compatible(last, target)),
      _ => {
        let eff = self.effective_type(expr);
        NativeNumericKind::from_type(eff.as_ref()).is_some_and(|k| Self::kind_compatible_for_target(k, target))
      }
    }
  }

  pub(super) fn can_emit_native_proc(&mut self, proc: CalcitProc, args: &[PerceusExpr], target: NativeNumericKind) -> bool {
    match proc {
      CalcitProc::NativeAdd | CalcitProc::NativeMultiply => {
        args.len() == 2 && args.iter().all(|a| self.expr_is_native_compatible(a, target))
      }
      CalcitProc::NativeMinus => {
        if args.len() == 1 {
          (target.is_signed() || target == NativeNumericKind::F32) && self.expr_is_native_compatible(&args[0], target)
        } else {
          args.len() == 2 && args.iter().all(|a| self.expr_is_native_compatible(a, target))
        }
      }
      CalcitProc::NativeDivide => args.len() == 2 && args.iter().all(|a| self.expr_is_native_compatible(a, target)),
      CalcitProc::NativeNumberRem => {
        target.is_int() && args.len() == 2 && args.iter().all(|a| self.expr_is_native_compatible(a, target))
      }
      CalcitProc::BitAnd | CalcitProc::BitOr | CalcitProc::BitXor | CalcitProc::BitShl | CalcitProc::BitShr | CalcitProc::BitImul => {
        target == NativeNumericKind::I32S && args.len() == 2 && args.iter().all(|a| self.expr_is_signed_i32_proven(a))
      }
      CalcitProc::BitUshr => {
        target == NativeNumericKind::I32U && args.len() == 2 && args.iter().all(|a| self.expr_is_signed_i32_proven(a))
      }
      CalcitProc::BitNot => target == NativeNumericKind::I32S && args.len() == 1 && self.expr_is_signed_i32_proven(&args[0]),
      _ => false,
    }
  }

  pub(super) fn can_emit_native_core_op(&mut self, name: &str, args: &[PerceusExpr], target: NativeNumericKind) -> bool {
    match CoreCallIntrinsic::from_name(name) {
      Some(CoreCallIntrinsic::Sub) => {
        args.len() == 1 && (target.is_signed() || target == NativeNumericKind::F32) && self.expr_is_native_compatible(&args[0], target)
      }
      Some(CoreCallIntrinsic::Abs) => args.len() == 1 && self.expr_is_native_compatible(&args[0], target),
      _ => false,
    }
  }

  pub(super) fn can_emit_native_arith(&mut self, expr: &PerceusExpr, target: NativeNumericKind) -> bool {
    match &expr.kind {
      PerceusExprKind::CallProc { proc, args } => self.can_emit_native_proc(*proc, args, target),
      PerceusExprKind::CallDirect {
        callee_ns,
        callee_def,
        args,
      } if callee_ns.as_ref() == "calcit.core" => self.can_emit_native_core_op(callee_def.as_ref(), args, target),
      _ => false,
    }
  }

  pub(super) fn common_native_cmp_kind(&mut self, args: &[PerceusExpr]) -> Option<NativeNumericKind> {
    if args.len() < 2 {
      return None;
    }
    let mut joined: Option<NativeNumericKind> = None;
    let mut literals: Vec<f64> = Vec::new();
    for arg in args {
      if let Some(k) = self.expr_native_kind(arg) {
        joined = match joined {
          None => Some(k),
          Some(prev) => Some(NativeNumericKind::join_for_cmp(prev, k)?),
        };
      } else if let PerceusExprKind::Literal(TypedLiteral::Number(n)) = &arg.kind {
        literals.push(*n);
      } else {
        return None;
      }
    }
    let kind = joined?;
    if literals.iter().all(|n| kind.fits_literal(*n)) {
      Some(kind)
    } else {
      None
    }
  }

  pub(super) fn widening_i64_unary_kind(&mut self, arg: &PerceusExpr) -> Option<NativeNumericKind> {
    match self.expr_native_kind(arg) {
      Some(NativeNumericKind::I32S | NativeNumericKind::I32U | NativeNumericKind::I64S) => Some(NativeNumericKind::I64S),
      _ => None,
    }
  }

  pub(super) fn common_widening_i64_kind(&mut self, args: &[PerceusExpr], is_add: bool) -> Option<NativeNumericKind> {
    if args.len() != 2 {
      return None;
    }
    let mut saw_typed = false;
    let mut all_u64 = true;
    for arg in args {
      match self.expr_native_kind(arg) {
        Some(NativeNumericKind::I32S | NativeNumericKind::I32U | NativeNumericKind::I64S) => {
          saw_typed = true;
          all_u64 = false;
        }
        Some(NativeNumericKind::I64U) => {
          saw_typed = true;
        }
        Some(NativeNumericKind::F32) => return None,
        None => {
          if let PerceusExprKind::Literal(TypedLiteral::Number(n)) = &arg.kind {
            if !NativeNumericKind::I64S.fits_literal(*n) {
              return None;
            }
            if *n < 0.0 {
              all_u64 = false;
            }
          } else {
            return None;
          }
        }
      }
    }
    if !saw_typed {
      return None;
    }
    if args
      .iter()
      .any(|a| matches!(self.effective_type(a).as_ref(), CalcitTypeAnnotation::Number))
    {
      let (b0, nz0) = self.expr_proven_safe_int_bound(&args[0])?;
      let (b1, nz1) = self.expr_proven_safe_int_bound(&args[1])?;
      let sum = b0.checked_add(b1)?;
      let nz_ok = if is_add { nz0 || nz1 } else { nz0 };
      if sum > SAFE_INT_MAX_U128 || !nz_ok {
        return None;
      }
    }
    if is_add && all_u64 {
      Some(NativeNumericKind::I64U)
    } else if all_u64 {
      // Subtraction of safe UInt64 values (<= 2^53 - 1) can be negative, so widen to I64S.
      None
    } else {
      Some(NativeNumericKind::I64S)
    }
  }

  pub(super) fn common_widening_i64_mul_kind(&mut self, args: &[PerceusExpr]) -> Option<NativeNumericKind> {
    if args.len() != 2 {
      return None;
    }
    let mut saw_typed = false;
    let mut all_u32 = true;
    for arg in args {
      match self.expr_native_kind(arg) {
        Some(NativeNumericKind::I32S) => {
          saw_typed = true;
          all_u32 = false;
        }
        Some(NativeNumericKind::I32U) => {
          saw_typed = true;
        }
        Some(NativeNumericKind::I64S) if self.promote_number_lets_to_i64 => {
          saw_typed = true;
          all_u32 = false;
        }
        Some(NativeNumericKind::I64S | NativeNumericKind::I64U | NativeNumericKind::F32) => return None,
        None => {
          if let PerceusExprKind::Literal(TypedLiteral::Number(n)) = &arg.kind {
            if NativeNumericKind::I32S.fits_literal(*n) {
              if *n < 0.0 {
                all_u32 = false;
              }
            } else if NativeNumericKind::I32U.fits_literal(*n) {
              // fits u32 only
            } else {
              return None;
            }
          } else {
            return None;
          }
        }
      }
    }
    if !saw_typed {
      return None;
    }
    if args
      .iter()
      .any(|a| matches!(self.effective_type(a).as_ref(), CalcitTypeAnnotation::Number))
    {
      let (b0, nz0) = self.expr_proven_safe_int_bound(&args[0])?;
      let (b1, nz1) = self.expr_proven_safe_int_bound(&args[1])?;
      let prod = b0.checked_mul(b1)?;
      let pos0 = exact_non_neg_zero_int_lit(&args[0]).is_some_and(|v| v > 0);
      let pos1 = exact_non_neg_zero_int_lit(&args[1]).is_some_and(|v| v > 0);
      let nz_ok = (nz0 && pos1) || (nz1 && pos0);
      if prod > SAFE_INT_MAX_U128 || !nz_ok {
        return None;
      }
    }
    if all_u32 {
      Some(NativeNumericKind::I64U)
    } else {
      Some(NativeNumericKind::I64S)
    }
  }

  pub(super) fn emit_native_rem_checked(
    &mut self,
    a_expr: &PerceusExpr,
    b_expr: &PerceusExpr,
    kind: NativeNumericKind,
  ) -> Result<(), PerceusCodegenError> {
    if let PerceusExprKind::Literal(TypedLiteral::Number(n)) = &b_expr.kind
      && kind.fits_literal(*n)
    {
      match kind {
        NativeNumericKind::I32S => {
          let bi = *n as i32;
          if bi != 0 {
            self.emit_native_numeric_expr(a_expr, kind)?;
            if bi == 1 || bi == -1 {
              self.emit(Instruction::Drop);
              self.emit(Instruction::I32Const(0));
            } else {
              self.emit(Instruction::I32Const(bi));
              self.emit(Instruction::I32RemS);
            }
            return Ok(());
          }
        }
        NativeNumericKind::I32U => {
          let bu = *n as u32;
          if bu != 0 {
            self.emit_native_numeric_expr(a_expr, kind)?;
            if bu == 1 {
              self.emit(Instruction::Drop);
              self.emit(Instruction::I32Const(0));
            } else {
              self.emit(Instruction::I32Const(bu as i32));
              self.emit(Instruction::I32RemU);
            }
            return Ok(());
          }
        }
        NativeNumericKind::I64S => {
          let bi = *n as i64;
          if bi != 0 {
            self.emit_native_numeric_expr(a_expr, kind)?;
            if bi == 1 || bi == -1 {
              self.emit(Instruction::Drop);
              self.emit(Instruction::I64Const(0));
            } else {
              self.emit(Instruction::I64Const(bi));
              self.emit(Instruction::I64RemS);
            }
            return Ok(());
          }
        }
        NativeNumericKind::I64U => {
          let bu = *n as u64;
          if bu != 0 {
            self.emit_native_numeric_expr(a_expr, kind)?;
            if bu == 1 {
              self.emit(Instruction::Drop);
              self.emit(Instruction::I64Const(0));
            } else {
              self.emit(Instruction::I64Const(bu as i64));
              self.emit(Instruction::I64RemU);
            }
            return Ok(());
          }
        }
        NativeNumericKind::F32 => unreachable!(),
      }
    }

    let vt = kind.val_type();
    self.emit_native_numeric_expr(a_expr, kind)?;
    let a = self.alloc_local(vt);
    self.emit(Instruction::LocalSet(a));
    self.emit_native_numeric_expr(b_expr, kind)?;
    let b = self.alloc_local(vt);
    self.emit(Instruction::LocalSet(b));

    // Divisor must not be zero.
    self.emit(Instruction::LocalGet(b));
    match kind {
      NativeNumericKind::I32S | NativeNumericKind::I32U => self.emit(Instruction::I32Eqz),
      NativeNumericKind::I64S | NativeNumericKind::I64U => self.emit(Instruction::I64Eqz),
      NativeNumericKind::F32 => unreachable!(),
    }
    self.emit(Instruction::If(BlockType::Empty));
    self.block_depth += 1;
    self.emit(Instruction::Unreachable);
    self.emit(Instruction::End);
    self.block_depth -= 1;

    match kind {
      NativeNumericKind::I32S => {
        // Guard `i32::MIN % -1` which traps in WASM `i32.rem_s` (mathematically 0).
        self.emit(Instruction::LocalGet(b));
        self.emit(Instruction::I32Const(-1));
        self.emit(Instruction::I32Eq);
        self.emit(Instruction::If(BlockType::Result(ValType::I32)));
        self.block_depth += 1;
        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::Else);
        self.emit(Instruction::LocalGet(a));
        self.emit(Instruction::LocalGet(b));
        self.emit(Instruction::I32RemS);
        self.emit(Instruction::End);
        self.block_depth -= 1;
      }
      NativeNumericKind::I32U => {
        self.emit(Instruction::LocalGet(a));
        self.emit(Instruction::LocalGet(b));
        self.emit(Instruction::I32RemU);
      }
      NativeNumericKind::I64S => {
        // Guard `i64::MIN % -1` which traps in WASM `i64.rem_s` (mathematically 0).
        self.emit(Instruction::LocalGet(b));
        self.emit(Instruction::I64Const(-1));
        self.emit(Instruction::I64Eq);
        self.emit(Instruction::If(BlockType::Result(ValType::I64)));
        self.block_depth += 1;
        self.emit(Instruction::I64Const(0));
        self.emit(Instruction::Else);
        self.emit(Instruction::LocalGet(a));
        self.emit(Instruction::LocalGet(b));
        self.emit(Instruction::I64RemS);
        self.emit(Instruction::End);
        self.block_depth -= 1;
      }
      NativeNumericKind::I64U => {
        self.emit(Instruction::LocalGet(a));
        self.emit(Instruction::LocalGet(b));
        self.emit(Instruction::I64RemU);
      }
      NativeNumericKind::F32 => unreachable!(),
    }
    Ok(())
  }

  pub(super) fn emit_native_numeric_expr(&mut self, expr: &PerceusExpr, target: NativeNumericKind) -> Result<(), PerceusCodegenError> {
    match &expr.kind {
      PerceusExprKind::Literal(TypedLiteral::Number(n)) if target.fits_literal(*n) => {
        match target {
          NativeNumericKind::I32S => self.emit(Instruction::I32Const(*n as i32)),
          NativeNumericKind::I32U => self.emit(Instruction::I32Const((*n as u32) as i32)),
          NativeNumericKind::I64S => self.emit(Instruction::I64Const(*n as i64)),
          NativeNumericKind::I64U => self.emit(Instruction::I64Const((*n as u64) as i64)),
          NativeNumericKind::F32 => self.emit(Instruction::F32Const(Ieee32::from(*n as f32))),
        }
        return Ok(());
      }
      PerceusExprKind::Local { sym, idx } => {
        let local = PerceusLocal::new(sym.clone(), *idx);
        if let Some((native_idx, local_kind)) = self.lookup_native_local(&local) {
          self.emit(Instruction::LocalGet(native_idx));
          self.emit_native_convert(local_kind, target);
          return Ok(());
        }
      }
      PerceusExprKind::CallDirect {
        callee_ns,
        callee_def,
        args,
      } if callee_ns.as_ref() == "calcit.core" && callee_def.as_ref() == "&assert-numeric" && args.len() == 1 => {
        return self.emit_native_numeric_expr(&args[0], target);
      }
      PerceusExprKind::CallProc { proc, args } if self.can_emit_native_proc(*proc, args, target) => {
        match proc {
          CalcitProc::NativeAdd => {
            self.emit_native_numeric_expr(&args[0], target)?;
            self.emit_native_numeric_expr(&args[1], target)?;
            self.emit(target.add_instr());
          }
          CalcitProc::NativeMinus => {
            if args.len() == 1 {
              if target == NativeNumericKind::F32 {
                self.emit_native_numeric_expr(&args[0], target)?;
                self.emit(Instruction::F32Neg);
              } else {
                self.emit_native_zero(target);
                self.emit_native_numeric_expr(&args[0], target)?;
                self.emit(target.sub_instr());
              }
            } else {
              self.emit_native_numeric_expr(&args[0], target)?;
              self.emit_native_numeric_expr(&args[1], target)?;
              self.emit(target.sub_instr());
            }
          }
          CalcitProc::NativeMultiply => {
            self.emit_native_numeric_expr(&args[0], target)?;
            self.emit_native_numeric_expr(&args[1], target)?;
            self.emit(target.mul_instr());
          }
          CalcitProc::NativeDivide => {
            self.emit_native_numeric_expr(&args[0], target)?;
            self.emit_native_numeric_expr(&args[1], target)?;
            self.emit(target.div_instr());
          }
          CalcitProc::NativeNumberRem => {
            self.emit_native_rem_checked(&args[0], &args[1], target)?;
          }
          CalcitProc::BitAnd => {
            self.emit_native_numeric_expr(&args[0], NativeNumericKind::I32S)?;
            self.emit_native_numeric_expr(&args[1], NativeNumericKind::I32S)?;
            self.emit(Instruction::I32And);
          }
          CalcitProc::BitOr => {
            self.emit_native_numeric_expr(&args[0], NativeNumericKind::I32S)?;
            self.emit_native_numeric_expr(&args[1], NativeNumericKind::I32S)?;
            self.emit(Instruction::I32Or);
          }
          CalcitProc::BitXor => {
            self.emit_native_numeric_expr(&args[0], NativeNumericKind::I32S)?;
            self.emit_native_numeric_expr(&args[1], NativeNumericKind::I32S)?;
            self.emit(Instruction::I32Xor);
          }
          CalcitProc::BitShl => {
            self.emit_native_numeric_expr(&args[0], NativeNumericKind::I32S)?;
            self.emit_native_numeric_expr(&args[1], NativeNumericKind::I32S)?;
            self.emit(Instruction::I32Shl);
          }
          CalcitProc::BitShr => {
            self.emit_native_numeric_expr(&args[0], NativeNumericKind::I32S)?;
            self.emit_native_numeric_expr(&args[1], NativeNumericKind::I32S)?;
            self.emit(Instruction::I32ShrS);
          }
          CalcitProc::BitUshr => {
            self.emit_native_numeric_expr(&args[0], NativeNumericKind::I32S)?;
            self.emit_native_numeric_expr(&args[1], NativeNumericKind::I32S)?;
            self.emit(Instruction::I32ShrU);
          }
          CalcitProc::BitImul => {
            self.emit_native_numeric_expr(&args[0], NativeNumericKind::I32S)?;
            self.emit_native_numeric_expr(&args[1], NativeNumericKind::I32S)?;
            self.emit(Instruction::I32Mul);
          }
          CalcitProc::BitNot => {
            self.emit_native_numeric_expr(&args[0], NativeNumericKind::I32S)?;
            self.emit(Instruction::I32Const(-1));
            self.emit(Instruction::I32Xor);
          }
          _ => unreachable!(),
        }
        return Ok(());
      }
      PerceusExprKind::CallDirect {
        callee_ns,
        callee_def,
        args,
      } if callee_ns.as_ref() == "calcit.core"
        && callee_def
          .parse::<CalcitProc>()
          .is_ok_and(|proc| self.can_emit_native_proc(proc, args, target)) =>
      {
        let proc = callee_def.parse::<CalcitProc>().expect("checked proc");
        let synth = PerceusExpr {
          kind: PerceusExprKind::CallProc { proc, args: args.clone() },
          ty: expr.ty.clone(),
          ownership: expr.ownership,
          borrowed: expr.borrowed,
        };
        return self.emit_native_numeric_expr(&synth, target);
      }
      PerceusExprKind::CallDirect {
        callee_ns,
        callee_def,
        args,
      } if callee_ns.as_ref() == "calcit.core" && self.can_emit_native_core_op(callee_def.as_ref(), args, target) => {
        match CoreCallIntrinsic::from_name(callee_def.as_ref()).expect("guarded core op") {
          CoreCallIntrinsic::Sub => {
            if target == NativeNumericKind::F32 {
              self.emit_native_numeric_expr(&args[0], target)?;
              self.emit(Instruction::F32Neg);
            } else {
              self.emit_native_zero(target);
              self.emit_native_numeric_expr(&args[0], target)?;
              self.emit(target.sub_instr());
            }
          }
          CoreCallIntrinsic::Abs => {
            self.emit_native_numeric_expr(&args[0], target)?;
            match target {
              NativeNumericKind::I32U | NativeNumericKind::I64U => {}
              NativeNumericKind::F32 => self.emit(Instruction::F32Abs),
              NativeNumericKind::I32S => self.emit_native_abs_i32(),
              NativeNumericKind::I64S => self.emit_native_abs_i64(),
            }
          }
          _ => unreachable!(),
        }
        return Ok(());
      }
      PerceusExprKind::CallMethod { receiver, method, args } if self.expr_is_native_compatible(expr, target) => {
        let clean = method.trim_start_matches('.').trim_start_matches(':');
        match clean {
          "rem" => self.emit_native_rem_checked(receiver, &args[0], target)?,
          "abs" => {
            self.emit_native_numeric_expr(receiver, target)?;
            match target {
              NativeNumericKind::I32U | NativeNumericKind::I64U => {}
              NativeNumericKind::F32 => self.emit(Instruction::F32Abs),
              NativeNumericKind::I32S => self.emit_native_abs_i32(),
              NativeNumericKind::I64S => self.emit_native_abs_i64(),
            }
          }
          _ => unreachable!(),
        }
        return Ok(());
      }
      PerceusExprKind::If {
        cond,
        then_branch,
        else_branch,
      } => {
        if let Some(static_cond) = self.static_bool_condition(cond) {
          self.emit_expr(cond)?;
          self.emit(Instruction::Drop);
          let live_branch = if static_cond { then_branch } else { else_branch };
          if matches!(self.effective_type(live_branch).as_ref(), CalcitTypeAnnotation::Never) {
            self.emit_expr(live_branch)?;
            self.emit(Instruction::Unreachable);
          } else {
            self.emit_native_numeric_expr(live_branch, target)?;
          }
          return Ok(());
        }
        self.emit_expr(cond)?;
        self.emit(Instruction::If(BlockType::Result(target.val_type())));
        self.block_depth += 1;
        if matches!(self.effective_type(then_branch).as_ref(), CalcitTypeAnnotation::Never) {
          self.emit_expr(then_branch)?;
          self.emit(Instruction::Unreachable);
        } else {
          self.emit_native_numeric_expr(then_branch, target)?;
        }
        self.emit(Instruction::Else);
        if matches!(self.effective_type(else_branch).as_ref(), CalcitTypeAnnotation::Never) {
          self.emit_expr(else_branch)?;
          self.emit(Instruction::Unreachable);
        } else {
          self.emit_native_numeric_expr(else_branch, target)?;
        }
        self.emit(Instruction::End);
        self.block_depth -= 1;
        return Ok(());
      }
      PerceusExprKind::Do(items) if !items.is_empty() => {
        let last = items.len() - 1;
        for item in &items[..last] {
          let eff = self.effective_type(item);
          let is_heap =
            effective_ownership(item.ownership, eff.as_ref()).is_heap_managed() && wasm_val_type(eff.as_ref()) == ValType::I32;
          self.emit_expr(item)?;
          if is_heap {
            self.emit(Instruction::Call(FN_RC_DROP));
          } else {
            self.emit(Instruction::Drop);
          }
        }
        return self.emit_native_numeric_expr(&items[last], target);
      }
      PerceusExprKind::Let { binding, init, body } if !body.is_empty() => {
        let init_eff = self.effective_type(init);
        let bind_eff = merge_type_evidence(&binding.ty, &init_eff);
        let init_val_ty = wasm_val_type(init_eff.as_ref());
        let val_ty = wasm_val_type(bind_eff.as_ref());
        let local = binding.local();
        let (promoted_kind, init_safe_bound, use_proven_safe_i64) = self.promoted_let_native_kind(bind_eff.as_ref(), init);
        if init_val_ty == ValType::F64
          && val_ty == ValType::F64
          && let Some(kind) = promoted_kind
        {
          if use_proven_safe_i64 {
            self.emit_proven_safe_i64_expr(init)?;
          } else {
            self.emit_native_numeric_expr(init, kind)?;
          }
          let native_idx = self.bind_native_local(local.clone(), kind, bind_eff);
          self.set_top_local_safe_int_bound(&local, init_safe_bound);
          self.emit(Instruction::LocalSet(native_idx));
        } else {
          self.emit_expr(init)?;
          if init_val_ty != val_ty {
            match (init_val_ty, val_ty) {
              (ValType::I32, ValType::F64) => {
                if effective_ownership(init.ownership, init_eff.as_ref()).is_heap_managed() {
                  self.emit(Instruction::Call(FN_RC_DROP));
                } else {
                  self.emit(Instruction::Drop);
                }
                self.emit(Instruction::F64Const(0.0.into()));
              }
              (ValType::F64, ValType::I32) => {
                self.emit(Instruction::Drop);
                self.emit(Instruction::I32Const(0));
              }
              _ => {}
            }
          }
          let wasm_idx = self.bind_local_typed(local.clone(), val_ty, bind_eff);
          self.set_top_local_safe_int_bound(&local, init_safe_bound);
          self.emit(Instruction::LocalSet(wasm_idx));
        }
        let last = body.len() - 1;
        let mut res = Ok(());
        for item in &body[..last] {
          let eff = self.effective_type(item);
          let is_heap =
            effective_ownership(item.ownership, eff.as_ref()).is_heap_managed() && wasm_val_type(eff.as_ref()) == ValType::I32;
          if let Err(e) = self.emit_expr(item) {
            res = Err(e);
            break;
          }
          if is_heap {
            self.emit(Instruction::Call(FN_RC_DROP));
          } else {
            self.emit(Instruction::Drop);
          }
        }
        if res.is_ok() {
          res = self.emit_native_numeric_expr(&body[last], target);
        }
        self.unbind_local(&local);
        return res;
      }
      _ => {}
    }
    self.emit_expr(expr)?;
    self.emit_f64_to_native(target);
    Ok(())
  }

  pub(super) fn emit_numeric_cmp(
    &mut self,
    args: &[PerceusExpr],
    cmp: NativeCmpOp,
    f64_op: Instruction<'static>,
    name: &str,
  ) -> Result<(), PerceusCodegenError> {
    self.expect_arity(name, args, 2)?;
    if let Some(kind) = self.common_native_cmp_kind(args) {
      self.emit_native_numeric_expr(&args[0], kind)?;
      self.emit_native_numeric_expr(&args[1], kind)?;
      self.emit(kind.cmp_instr(cmp));
      Ok(())
    } else if self.expr_proven_safe_int_bound(&args[0]).is_some() && self.expr_proven_safe_int_bound(&args[1]).is_some() {
      self.emit_proven_safe_i64_expr(&args[0])?;
      self.emit_proven_safe_i64_expr(&args[1])?;
      self.emit(NativeNumericKind::I64S.cmp_instr(cmp));
      Ok(())
    } else {
      self.emit_f64_binop(args, f64_op, name)
    }
  }

  pub(super) fn emit_numeric_chain_cmp(
    &mut self,
    args: &[PerceusExpr],
    cmp: NativeCmpOp,
    f64_op: Instruction<'static>,
    name: &str,
  ) -> Result<(), PerceusCodegenError> {
    if args.len() < 2 {
      return Err(PerceusCodegenError::new(
        self.owner,
        format!("`{name}` expects at least 2 arguments, got {}", args.len()),
      ));
    }
    if let Some(kind) = self.common_native_cmp_kind(args) {
      let op = kind.cmp_instr(cmp);
      if args.len() == 2 {
        self.emit_native_numeric_expr(&args[0], kind)?;
        self.emit_native_numeric_expr(&args[1], kind)?;
        self.emit(op);
        return Ok(());
      }
      let vt = kind.val_type();
      let mut vals = Vec::with_capacity(args.len());
      for arg in args {
        self.emit_native_numeric_expr(arg, kind)?;
        let l = self.alloc_local(vt);
        self.emit(Instruction::LocalSet(l));
        vals.push(l);
      }
      self.emit(Instruction::LocalGet(vals[0]));
      self.emit(Instruction::LocalGet(vals[1]));
      self.emit(op.clone());
      for pair in vals.windows(2).skip(1) {
        self.emit(Instruction::LocalGet(pair[0]));
        self.emit(Instruction::LocalGet(pair[1]));
        self.emit(op.clone());
        self.emit(Instruction::I32And);
      }
      return Ok(());
    }
    if args.iter().all(|a| self.expr_proven_safe_int_bound(a).is_some()) {
      let op = NativeNumericKind::I64S.cmp_instr(cmp);
      if args.len() == 2 {
        self.emit_proven_safe_i64_expr(&args[0])?;
        self.emit_proven_safe_i64_expr(&args[1])?;
        self.emit(op);
        return Ok(());
      }
      let mut vals = Vec::with_capacity(args.len());
      for arg in args {
        self.emit_proven_safe_i64_expr(arg)?;
        let l = self.alloc_local(ValType::I64);
        self.emit(Instruction::LocalSet(l));
        vals.push(l);
      }
      self.emit(Instruction::LocalGet(vals[0]));
      self.emit(Instruction::LocalGet(vals[1]));
      self.emit(op.clone());
      for pair in vals.windows(2).skip(1) {
        self.emit(Instruction::LocalGet(pair[0]));
        self.emit(Instruction::LocalGet(pair[1]));
        self.emit(op.clone());
        self.emit(Instruction::I32And);
      }
      return Ok(());
    }
    self.emit_f64_chain_cmp(args, f64_op, name)
  }

  pub(super) fn emit_f64_eq_locals(&mut self, a: u32, b: u32) {
    // Calcit value equality treats `NaN == NaN` as `true`.
    self.emit(Instruction::LocalGet(a));
    self.emit(Instruction::LocalGet(b));
    self.emit(Instruction::F64Eq);
    self.emit(Instruction::LocalGet(a));
    self.emit(Instruction::LocalGet(a));
    self.emit(Instruction::F64Ne);
    self.emit(Instruction::LocalGet(b));
    self.emit(Instruction::LocalGet(b));
    self.emit(Instruction::F64Ne);
    self.emit(Instruction::I32And);
    self.emit(Instruction::I32Or);
  }

  pub(super) fn emit_round_half_away_from_zero(&mut self) {
    let x = self.alloc_local(ValType::F64);
    let t = self.alloc_local(ValType::F64);
    self.emit(Instruction::LocalTee(x));
    self.emit(Instruction::F64Abs);
    self.emit(Instruction::F64Const(Ieee64::from(4_503_599_627_370_496.0)));
    self.emit(Instruction::F64Ge);
    self.emit(Instruction::LocalGet(x));
    self.emit(Instruction::LocalGet(x));
    self.emit(Instruction::F64Ne);
    self.emit(Instruction::I32Or);
    self.emit(Instruction::If(BlockType::Result(ValType::F64)));
    self.block_depth += 1;
    self.emit(Instruction::LocalGet(x));
    self.emit(Instruction::Else);
    {
      self.emit(Instruction::LocalGet(x));
      self.emit(Instruction::F64Trunc);
      self.emit(Instruction::LocalSet(t));

      self.emit(Instruction::LocalGet(x));
      self.emit(Instruction::LocalGet(t));
      self.emit(Instruction::F64Sub);
      self.emit(Instruction::F64Abs);
      self.emit(Instruction::F64Const(Ieee64::from(0.5)));
      self.emit(Instruction::F64Ge);
      self.emit(Instruction::If(BlockType::Result(ValType::F64)));
      self.block_depth += 1;
      self.emit(Instruction::LocalGet(t));
      self.emit(Instruction::F64Const(Ieee64::from(1.0)));
      self.emit(Instruction::LocalGet(x));
      self.emit(Instruction::F64Copysign);
      self.emit(Instruction::F64Add);
      self.emit(Instruction::Else);
      self.emit(Instruction::LocalGet(t));
      self.emit(Instruction::LocalGet(x));
      self.emit(Instruction::F64Copysign);
      self.emit(Instruction::End);
      self.block_depth -= 1;
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;
  }

  /// Statically proves that `expr` evaluates to a finite exact IEEE-754 integer `v`
  /// (`v.fract() == 0.0`, neither `NaN` nor `±Infinity`) with `|v| <= max_abs <= 2^53 - 1`,
  /// returning `Some((max_abs, non_neg_zero))`.
  pub(in crate::perceus_codegen) fn expr_proven_safe_int_bound(&mut self, expr: &PerceusExpr) -> Option<(u128, bool)> {
    let eff = self.effective_type(expr);
    if wasm_val_type(eff.as_ref()) != ValType::F64 {
      return None;
    }
    if let Some(s_expr) = match_i32_modular_wrap_if(expr)
      && let Some((b, nz)) = self.expr_proven_safe_int_bound(s_expr)
      && b <= I32_MOD_WRAP_MAX_INPUT
    {
      return Some((2_147_483_648, nz));
    }
    match &expr.kind {
      PerceusExprKind::Literal(TypedLiteral::Number(n)) => {
        if !n.is_finite() || n.fract() != 0.0 || n.abs() > (SAFE_INT_MAX_U128 as f64) {
          return None;
        }
        let nz = !(*n == 0.0 && n.is_sign_negative());
        Some(((n.abs() as i64) as u128, nz))
      }
      PerceusExprKind::Local { sym, idx } => {
        let local = PerceusLocal::new(sym.clone(), *idx);
        self
          .lookup_local_safe_int_bound(&local)
          .or_else(|| safe_int_bound_from_type(eff.as_ref()))
      }
      PerceusExprKind::CallMethod { receiver, method, args } => {
        let clean = method.trim_start_matches('.').trim_start_matches(':');
        let recv_eff = self.effective_type(receiver);
        if matches!(recv_eff.as_ref(), CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_)) {
          match clean {
            "rem" if args.len() == 1 => {
              let bound = if let Some(m) = exact_non_neg_zero_int_lit(&args[0])
                && m != 0
              {
                (m.unsigned_abs() as u128).saturating_sub(1).min(SAFE_INT_MAX_U128)
              } else if let Some((mb, _)) = self.expr_proven_safe_int_bound(&args[0]) {
                mb.saturating_sub(1)
              } else {
                SAFE_INT_MAX_U128 - 1
              };
              return Some((bound, true));
            }
            "abs" if args.is_empty() => {
              let (ba, _) = self.expr_proven_safe_int_bound(receiver)?;
              return Some((ba, true));
            }
            "empty" if args.is_empty() => return Some((0, true)),
            _ => {}
          }
        } else if args.is_empty() && matches!(clean, "len" | "count" | "utf8-byte-count" | "byte-length") {
          return Some((i32::MAX as u128, true));
        }
        safe_int_bound_from_type(eff.as_ref())
      }
      PerceusExprKind::CallProc { proc, args } => self.proc_proven_safe_int_bound(*proc, args, eff.as_ref()),
      PerceusExprKind::Dup { body, .. } | PerceusExprKind::Drop { body, .. } | PerceusExprKind::DropReuse { body, .. } => {
        self.expr_proven_safe_int_bound(body)
      }
      PerceusExprKind::CallDirect {
        callee_ns,
        callee_def,
        args,
      } if callee_ns.as_ref() == "calcit.core" => {
        if callee_def.as_ref() == "&assert-numeric" && args.len() == 1 {
          return safe_int_bound_from_type(eff.as_ref());
        }
        if let Ok(proc) = callee_def.parse::<CalcitProc>() {
          return self.proc_proven_safe_int_bound(proc, args, eff.as_ref());
        }
        match CoreCallIntrinsic::from_name(callee_def.as_ref()) {
          Some(CoreCallIntrinsic::Sub) if args.len() == 1 => {
            let (ba, _) = self.expr_proven_safe_int_bound(&args[0])?;
            Some((ba, false))
          }
          Some(CoreCallIntrinsic::Abs) if args.len() == 1 => {
            let (ba, _) = self.expr_proven_safe_int_bound(&args[0])?;
            Some((ba, true))
          }
          _ => self
            .fn_return_safe_int_bounds
            .get(&(callee_ns.to_string(), callee_def.to_string()))
            .copied()
            .or_else(|| safe_int_bound_from_type(eff.as_ref())),
        }
      }
      PerceusExprKind::CallDirect { callee_ns, callee_def, .. } => self
        .fn_return_safe_int_bounds
        .get(&(callee_ns.to_string(), callee_def.to_string()))
        .copied()
        .or_else(|| safe_int_bound_from_type(eff.as_ref())),
      PerceusExprKind::Match { scrutinee, enum_def, arms } => {
        let scrut_ty = self.effective_type(scrutinee);
        let mut combined: Option<(u128, bool)> = None;
        for arm in arms {
          let mut bound_keys = Vec::new();
          if let PerceusMatchPattern::Variant {
            tag,
            variant_index,
            bindings,
          } = &arm.pattern
          {
            for (j, b) in bindings.iter().enumerate() {
              let b_eff = resolve_enum_variant_payload_type(enum_def.as_ref(), scrut_ty.as_ref(), tag, *variant_index, j)
                .map(|inst| merge_type_evidence(&b.ty, &inst))
                .unwrap_or_else(|| b.ty.clone());
              let b_bound = safe_int_bound_from_type(b_eff.as_ref());
              let key = b.local();
              self.local_eff_types.entry(key.clone()).or_default().push(b_eff);
              self.local_safe_int_bounds.entry(key.clone()).or_default().push(b_bound);
              bound_keys.push(key);
            }
          }
          let arm_never = matches!(self.effective_type(&arm.body).as_ref(), CalcitTypeAnnotation::Never);
          let arm_bound = if arm_never {
            Some(None)
          } else {
            self.expr_proven_safe_int_bound(&arm.body).map(Some)
          };
          for key in bound_keys {
            if let Some(s) = self.local_eff_types.get_mut(&key) {
              s.pop();
            }
            if let Some(s) = self.local_safe_int_bounds.get_mut(&key) {
              s.pop();
            }
          }
          match arm_bound {
            None => return None,
            Some(None) => {}
            Some(Some((b, nz))) => {
              combined = Some(match combined {
                None => (b, nz),
                Some((cb, cnz)) => (cb.max(b), cnz && nz),
              });
            }
          }
        }
        combined
      }
      PerceusExprKind::If {
        then_branch, else_branch, ..
      } => {
        let then_never = matches!(self.effective_type(then_branch).as_ref(), CalcitTypeAnnotation::Never);
        let else_never = matches!(self.effective_type(else_branch).as_ref(), CalcitTypeAnnotation::Never);
        match (then_never, else_never) {
          (true, true) => None,
          (true, false) => self.expr_proven_safe_int_bound(else_branch),
          (false, true) => self.expr_proven_safe_int_bound(then_branch),
          (false, false) => {
            let (b1, nz1) = self.expr_proven_safe_int_bound(then_branch)?;
            let (b2, nz2) = self.expr_proven_safe_int_bound(else_branch)?;
            Some((b1.max(b2), nz1 && nz2))
          }
        }
      }
      PerceusExprKind::Do(items) => items.last().and_then(|last| self.expr_proven_safe_int_bound(last)),
      PerceusExprKind::Let { binding, init, body } => {
        let last = body.last()?;
        let init_eff = self.effective_type(init);
        let bind_eff = merge_type_evidence(&binding.ty, &init_eff);
        let init_bound = self.expr_proven_safe_int_bound(init);
        let local = binding.local();
        self.local_eff_types.entry(local.clone()).or_default().push(bind_eff);
        self.local_safe_int_bounds.entry(local.clone()).or_default().push(init_bound);
        let res = self.expr_proven_safe_int_bound(last);
        if let Some(s) = self.local_eff_types.get_mut(&local) {
          s.pop();
        }
        if let Some(s) = self.local_safe_int_bounds.get_mut(&local) {
          s.pop();
        }
        res
      }
      _ => safe_int_bound_from_type(eff.as_ref()),
    }
  }

  fn proc_proven_safe_int_bound(&mut self, proc: CalcitProc, args: &[PerceusExpr], eff: &CalcitTypeAnnotation) -> Option<(u128, bool)> {
    match proc {
      CalcitProc::NativeNumberRem if args.len() == 2 => {
        let bound = if let Some(m) = exact_non_neg_zero_int_lit(&args[1])
          && m != 0
        {
          (m.unsigned_abs() as u128).saturating_sub(1).min(SAFE_INT_MAX_U128)
        } else if let Some((mb, _)) = self.expr_proven_safe_int_bound(&args[1]) {
          mb.saturating_sub(1)
        } else {
          SAFE_INT_MAX_U128 - 1
        };
        Some((bound, true))
      }
      CalcitProc::NativeAdd if args.len() == 2 => {
        let (ba, nza) = self.expr_proven_safe_int_bound(&args[0])?;
        let (bb, nzb) = self.expr_proven_safe_int_bound(&args[1])?;
        let sum = ba.checked_add(bb)?;
        (sum <= SAFE_INT_MAX_U128).then_some((sum, nza || nzb))
      }
      CalcitProc::NativeMinus if args.len() == 1 => {
        let (ba, _) = self.expr_proven_safe_int_bound(&args[0])?;
        Some((ba, false))
      }
      CalcitProc::NativeMinus if args.len() == 2 => {
        let (ba, nza) = self.expr_proven_safe_int_bound(&args[0])?;
        let (bb, _) = self.expr_proven_safe_int_bound(&args[1])?;
        let sum = ba.checked_add(bb)?;
        (sum <= SAFE_INT_MAX_U128).then_some((sum, nza))
      }
      CalcitProc::NativeMultiply if args.len() == 2 => {
        let (ba, nza) = self.expr_proven_safe_int_bound(&args[0])?;
        let (bb, nzb) = self.expr_proven_safe_int_bound(&args[1])?;
        let prod = ba.checked_mul(bb)?;
        let pos_a = exact_non_neg_zero_int_lit(&args[0]).is_some_and(|v| v > 0);
        let pos_b = exact_non_neg_zero_int_lit(&args[1]).is_some_and(|v| v > 0);
        (prod <= SAFE_INT_MAX_U128).then_some((prod, (nza && pos_b) || (nzb && pos_a)))
      }
      CalcitProc::BitAnd
      | CalcitProc::BitOr
      | CalcitProc::BitXor
      | CalcitProc::BitShl
      | CalcitProc::BitShr
      | CalcitProc::BitImul
      | CalcitProc::BitNot => Some((2_147_483_648, true)),
      CalcitProc::BitUshr => Some((u32::MAX as u128, true)),
      CalcitProc::NativeListCount
      | CalcitProc::NativeMapCount
      | CalcitProc::NativeSetCount
      | CalcitProc::NativeStrCount
      | CalcitProc::NativeStrUtf8ByteCount => Some((i32::MAX as u128, true)),
      _ => safe_int_bound_from_type(eff),
    }
  }

  /// Evaluates an expression already proven by [`Self::expr_proven_safe_int_bound`] directly
  /// into a signed `i64` on the WASM stack without redundant `f64` conversions or safe-int checks.
  pub(in crate::perceus_codegen) fn emit_proven_safe_i64_expr(&mut self, expr: &PerceusExpr) -> Result<(), PerceusCodegenError> {
    if let Some(s_expr) = match_i32_modular_wrap_if(expr)
      && self
        .expr_proven_safe_int_bound(s_expr)
        .is_some_and(|(b, _)| b <= I32_MOD_WRAP_MAX_INPUT)
    {
      self.emit_proven_safe_i64_expr(s_expr)?;
      self.emit(Instruction::I32WrapI64);
      self.emit(Instruction::I64ExtendI32S);
      return Ok(());
    }
    match &expr.kind {
      PerceusExprKind::Literal(TypedLiteral::Number(n)) => {
        self.emit(Instruction::I64Const(*n as i64));
        return Ok(());
      }
      PerceusExprKind::Local { sym, idx } => {
        let local = PerceusLocal::new(sym.clone(), *idx);
        if let Some((native_idx, kind)) = self.lookup_native_local(&local) {
          self.emit(Instruction::LocalGet(native_idx));
          self.emit_native_convert(kind, NativeNumericKind::I64S);
        } else {
          let wasm_idx = self.lookup_local(&local)?;
          self.emit(Instruction::LocalGet(wasm_idx));
          self.emit(Instruction::I64TruncF64S);
        }
        return Ok(());
      }
      PerceusExprKind::CallMethod { receiver, method, args } => {
        let clean = method.trim_start_matches('.').trim_start_matches(':');
        let recv_eff = self.effective_type(receiver);
        if matches!(recv_eff.as_ref(), CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_)) {
          match clean {
            "rem" if args.len() == 1 => return self.emit_number_rem_checked_i64(receiver, &args[0]),
            "abs" if args.is_empty() => {
              self.emit_proven_safe_i64_expr(receiver)?;
              self.emit_native_abs_i64();
              return Ok(());
            }
            _ => {}
          }
        }
      }
      PerceusExprKind::CallProc { proc, args } => match proc {
        CalcitProc::NativeNumberRem if args.len() == 2 => return self.emit_number_rem_checked_i64(&args[0], &args[1]),
        CalcitProc::NativeAdd if args.len() == 2 => {
          self.emit_proven_safe_i64_expr(&args[0])?;
          self.emit_proven_safe_i64_expr(&args[1])?;
          self.emit(Instruction::I64Add);
          return Ok(());
        }
        CalcitProc::NativeMinus if args.len() == 1 => {
          self.emit(Instruction::I64Const(0));
          self.emit_proven_safe_i64_expr(&args[0])?;
          self.emit(Instruction::I64Sub);
          return Ok(());
        }
        CalcitProc::NativeMinus if args.len() == 2 => {
          self.emit_proven_safe_i64_expr(&args[0])?;
          self.emit_proven_safe_i64_expr(&args[1])?;
          self.emit(Instruction::I64Sub);
          return Ok(());
        }
        CalcitProc::NativeMultiply if args.len() == 2 => {
          self.emit_proven_safe_i64_expr(&args[0])?;
          self.emit_proven_safe_i64_expr(&args[1])?;
          self.emit(Instruction::I64Mul);
          return Ok(());
        }
        CalcitProc::BitAnd | CalcitProc::BitOr | CalcitProc::BitXor | CalcitProc::BitShl | CalcitProc::BitShr | CalcitProc::BitImul
          if args.len() == 2 =>
        {
          self.emit_i32_bitwise_operand(expr)?;
          self.emit(Instruction::I64ExtendI32S);
          return Ok(());
        }
        CalcitProc::BitNot if args.len() == 1 => {
          self.emit_i32_bitwise_operand(expr)?;
          self.emit(Instruction::I64ExtendI32S);
          return Ok(());
        }
        CalcitProc::BitUshr if args.len() == 2 => {
          self.emit_i32_bitwise_operand(expr)?;
          self.emit(Instruction::I64ExtendI32U);
          return Ok(());
        }
        _ => {}
      },
      PerceusExprKind::CallDirect {
        callee_ns,
        callee_def,
        args,
      } if callee_ns.as_ref() == "calcit.core" => {
        if callee_def.as_ref() == "&assert-numeric" && args.len() == 1 {
          return self.emit_proven_safe_i64_expr(&args[0]);
        }
        if let Ok(proc) = callee_def.parse::<CalcitProc>()
          && matches!(
            proc,
            CalcitProc::NativeNumberRem
              | CalcitProc::NativeAdd
              | CalcitProc::NativeMinus
              | CalcitProc::NativeMultiply
              | CalcitProc::BitAnd
              | CalcitProc::BitOr
              | CalcitProc::BitXor
              | CalcitProc::BitShl
              | CalcitProc::BitShr
              | CalcitProc::BitUshr
              | CalcitProc::BitImul
              | CalcitProc::BitNot
          )
        {
          let synth = PerceusExpr {
            kind: PerceusExprKind::CallProc { proc, args: args.clone() },
            ty: expr.ty.clone(),
            ownership: expr.ownership,
            borrowed: expr.borrowed,
          };
          return self.emit_proven_safe_i64_expr(&synth);
        }
        match CoreCallIntrinsic::from_name(callee_def.as_ref()) {
          Some(CoreCallIntrinsic::Sub) if args.len() == 1 => {
            self.emit(Instruction::I64Const(0));
            self.emit_proven_safe_i64_expr(&args[0])?;
            self.emit(Instruction::I64Sub);
            return Ok(());
          }
          Some(CoreCallIntrinsic::Abs) if args.len() == 1 => {
            self.emit_proven_safe_i64_expr(&args[0])?;
            self.emit_native_abs_i64();
            return Ok(());
          }
          _ => {}
        }
      }
      PerceusExprKind::If {
        cond,
        then_branch,
        else_branch,
      } => {
        if let Some(static_cond) = self.static_bool_condition(cond) {
          self.emit_expr(cond)?;
          self.emit(Instruction::Drop);
          let live = if static_cond { then_branch } else { else_branch };
          if matches!(self.effective_type(live).as_ref(), CalcitTypeAnnotation::Never) {
            self.emit_expr(live)?;
            self.emit(Instruction::Unreachable);
          } else {
            self.emit_proven_safe_i64_expr(live)?;
          }
          return Ok(());
        }
        self.emit_expr(cond)?;
        self.emit(Instruction::If(BlockType::Result(ValType::I64)));
        self.block_depth += 1;
        if matches!(self.effective_type(then_branch).as_ref(), CalcitTypeAnnotation::Never) {
          self.emit_expr(then_branch)?;
          self.emit(Instruction::Unreachable);
        } else {
          self.emit_proven_safe_i64_expr(then_branch)?;
        }
        self.emit(Instruction::Else);
        if matches!(self.effective_type(else_branch).as_ref(), CalcitTypeAnnotation::Never) {
          self.emit_expr(else_branch)?;
          self.emit(Instruction::Unreachable);
        } else {
          self.emit_proven_safe_i64_expr(else_branch)?;
        }
        self.emit(Instruction::End);
        self.block_depth -= 1;
        return Ok(());
      }
      PerceusExprKind::Do(items) if !items.is_empty() => {
        let last = items.len() - 1;
        for item in &items[..last] {
          let eff = self.effective_type(item);
          let is_heap =
            effective_ownership(item.ownership, eff.as_ref()).is_heap_managed() && wasm_val_type(eff.as_ref()) == ValType::I32;
          self.emit_expr(item)?;
          if is_heap {
            self.emit(Instruction::Call(FN_RC_DROP));
          } else {
            self.emit(Instruction::Drop);
          }
        }
        return self.emit_proven_safe_i64_expr(&items[last]);
      }
      PerceusExprKind::Let { binding, init, body } if !body.is_empty() => {
        let init_eff = self.effective_type(init);
        let bind_eff = merge_type_evidence(&binding.ty, &init_eff);
        let init_val_ty = wasm_val_type(init_eff.as_ref());
        let val_ty = wasm_val_type(bind_eff.as_ref());
        let local = binding.local();
        let (promoted_kind, init_safe_bound, use_proven_safe_i64) = self.promoted_let_native_kind(bind_eff.as_ref(), init);
        if init_val_ty == ValType::F64
          && val_ty == ValType::F64
          && let Some(kind) = promoted_kind
        {
          if use_proven_safe_i64 {
            self.emit_proven_safe_i64_expr(init)?;
          } else {
            self.emit_native_numeric_expr(init, kind)?;
          }
          let native_idx = self.bind_native_local(local.clone(), kind, bind_eff);
          self.set_top_local_safe_int_bound(&local, init_safe_bound);
          self.emit(Instruction::LocalSet(native_idx));
        } else {
          self.emit_expr(init)?;
          if init_val_ty != val_ty {
            match (init_val_ty, val_ty) {
              (ValType::I32, ValType::F64) => {
                if effective_ownership(init.ownership, init_eff.as_ref()).is_heap_managed() {
                  self.emit(Instruction::Call(FN_RC_DROP));
                } else {
                  self.emit(Instruction::Drop);
                }
                self.emit(Instruction::F64Const(0.0.into()));
              }
              (ValType::F64, ValType::I32) => {
                self.emit(Instruction::Drop);
                self.emit(Instruction::I32Const(0));
              }
              _ => {}
            }
          }
          let wasm_idx = self.bind_local_typed(local.clone(), val_ty, bind_eff);
          self.set_top_local_safe_int_bound(&local, init_safe_bound);
          self.emit(Instruction::LocalSet(wasm_idx));
        }
        let last = body.len() - 1;
        let mut res = Ok(());
        for item in &body[..last] {
          let eff = self.effective_type(item);
          let is_heap =
            effective_ownership(item.ownership, eff.as_ref()).is_heap_managed() && wasm_val_type(eff.as_ref()) == ValType::I32;
          if let Err(e) = self.emit_expr(item) {
            res = Err(e);
            break;
          }
          if is_heap {
            self.emit(Instruction::Call(FN_RC_DROP));
          } else {
            self.emit(Instruction::Drop);
          }
        }
        if res.is_ok() {
          res = self.emit_proven_safe_i64_expr(&body[last]);
        }
        self.unbind_local(&local);
        return res;
      }
      _ => {}
    }
    self.emit_expr(expr)?;
    self.emit(Instruction::I64TruncF64S);
    Ok(())
  }

  fn emit_expr_to_checked_safe_i64(&mut self, expr: &PerceusExpr) -> Result<u32, PerceusCodegenError> {
    if self.expr_proven_safe_int_bound(expr).is_some() {
      self.emit_proven_safe_i64_expr(expr)?;
      let ai = self.alloc_local(ValType::I64);
      self.emit(Instruction::LocalSet(ai));
      return Ok(ai);
    }
    const MAX_SAFE_INT: i64 = 9_007_199_254_740_991; // 2^53 - 1
    const MAX_SAFE_SPAN: i64 = MAX_SAFE_INT * 2;
    self.emit_expr(expr)?;
    let a = self.alloc_local(ValType::F64);
    self.emit(Instruction::LocalSet(a));
    let ai = self.alloc_local(ValType::I64);
    self.emit(Instruction::LocalGet(a));
    self.emit(Instruction::I64TruncSatF64S);
    self.emit(Instruction::LocalTee(ai));
    self.emit(Instruction::F64ConvertI64S);
    self.emit(Instruction::LocalGet(a));
    self.emit(Instruction::F64Eq);

    self.emit(Instruction::LocalGet(ai));
    self.emit(Instruction::I64Const(MAX_SAFE_INT));
    self.emit(Instruction::I64Add);
    self.emit(Instruction::I64Const(MAX_SAFE_SPAN));
    self.emit(Instruction::I64LeU);
    self.emit(Instruction::I32And);

    self.emit(Instruction::I32Eqz);
    self.emit(Instruction::If(BlockType::Empty));
    self.block_depth += 1;
    self.emit(Instruction::Unreachable);
    self.emit(Instruction::End);
    self.block_depth -= 1;
    Ok(ai)
  }

  pub(super) fn emit_number_rem_checked_i64(&mut self, a_expr: &PerceusExpr, b_expr: &PerceusExpr) -> Result<(), PerceusCodegenError> {
    const MAX_SAFE_INT: i64 = 9_007_199_254_740_991; // 2^53 - 1
    let const_safe_b: Option<i64> = match &b_expr.kind {
      PerceusExprKind::Literal(TypedLiteral::Number(n))
        if n.is_finite() && n.fract() == 0.0 && *n != 0.0 && n.abs() <= (MAX_SAFE_INT as f64) =>
      {
        Some(*n as i64)
      }
      _ => None,
    };

    if let Some(bi_const) = const_safe_b {
      if self.expr_proven_safe_int_bound(a_expr).is_some() {
        self.emit_proven_safe_i64_expr(a_expr)?;
        if bi_const == 1 || bi_const == -1 {
          self.emit(Instruction::Drop);
          self.emit(Instruction::I64Const(0));
        } else {
          self.emit(Instruction::I64Const(bi_const));
          self.emit(Instruction::I64RemS);
        }
        return Ok(());
      }
      let ai = self.emit_expr_to_checked_safe_i64(a_expr)?;
      if bi_const == 1 || bi_const == -1 {
        self.emit(Instruction::I64Const(0));
      } else {
        self.emit(Instruction::LocalGet(ai));
        self.emit(Instruction::I64Const(bi_const));
        self.emit(Instruction::I64RemS);
      }
      return Ok(());
    }

    let ai = self.emit_expr_to_checked_safe_i64(a_expr)?;
    let bi = self.emit_expr_to_checked_safe_i64(b_expr)?;
    self.emit(Instruction::LocalGet(bi));
    self.emit(Instruction::I64Eqz);
    self.emit(Instruction::If(BlockType::Empty));
    self.block_depth += 1;
    self.emit(Instruction::Unreachable);
    self.emit(Instruction::End);
    self.block_depth -= 1;

    self.emit(Instruction::LocalGet(ai));
    self.emit(Instruction::LocalGet(bi));
    self.emit(Instruction::I64RemS);
    Ok(())
  }

  pub(super) fn emit_number_rem_checked(&mut self, a_expr: &PerceusExpr, b_expr: &PerceusExpr) -> Result<(), PerceusCodegenError> {
    if let Some(kind) = self.common_native_cmp_kind(&[a_expr.clone(), b_expr.clone()])
      && kind.is_int()
    {
      self.emit_native_rem_checked(a_expr, b_expr, kind)?;
      self.emit_native_to_f64(kind);
      return Ok(());
    }
    self.emit_number_rem_checked_i64(a_expr, b_expr)?;
    self.emit(Instruction::F64ConvertI64S);
    Ok(())
  }

  pub(super) fn emit_f64_min_max(
    &mut self,
    a_expr: &PerceusExpr,
    b_expr: &PerceusExpr,
    is_max: bool,
  ) -> Result<(), PerceusCodegenError> {
    self.emit_expr(a_expr)?;
    self.emit_expr(b_expr)?;
    if is_max {
      self.emit(Instruction::F64Max);
    } else {
      self.emit(Instruction::F64Min);
    }
    Ok(())
  }

  pub(super) fn emit_number_display_by(&mut self, val_expr: &PerceusExpr, base_expr: &PerceusExpr) -> Result<(), PerceusCodegenError> {
    self.emit_expr(val_expr)?;
    let val_f = self.alloc_local(ValType::F64);
    self.emit(Instruction::LocalSet(val_f));
    self.emit_expr(base_expr)?;
    let base_f = self.alloc_local(ValType::F64);
    self.emit(Instruction::LocalSet(base_f));

    // Must be non-negative safe integer <= 9007199254740991 and base in {2, 8, 16}.
    self.emit(Instruction::LocalGet(val_f));
    self.emit(Instruction::LocalGet(val_f));
    self.emit(Instruction::F64Trunc);
    self.emit(Instruction::F64Eq);

    self.emit(Instruction::LocalGet(val_f));
    self.emit(Instruction::F64Const(Ieee64::from(0.0)));
    self.emit(Instruction::F64Ge);
    self.emit(Instruction::I32And);

    self.emit(Instruction::LocalGet(val_f));
    self.emit(Instruction::F64Const(Ieee64::from(9_007_199_254_740_991.0)));
    self.emit(Instruction::F64Le);
    self.emit(Instruction::I32And);

    self.emit(Instruction::LocalGet(base_f));
    self.emit(Instruction::F64Const(Ieee64::from(2.0)));
    self.emit(Instruction::F64Eq);
    self.emit(Instruction::LocalGet(base_f));
    self.emit(Instruction::F64Const(Ieee64::from(8.0)));
    self.emit(Instruction::F64Eq);
    self.emit(Instruction::I32Or);
    self.emit(Instruction::LocalGet(base_f));
    self.emit(Instruction::F64Const(Ieee64::from(16.0)));
    self.emit(Instruction::F64Eq);
    self.emit(Instruction::I32Or);
    self.emit(Instruction::I32And);

    self.emit(Instruction::I32Eqz);
    self.emit(Instruction::If(BlockType::Empty));
    self.block_depth += 1;
    self.emit(Instruction::Unreachable);
    self.emit(Instruction::End);
    self.block_depth -= 1;

    let n = self.alloc_local(ValType::I64);
    let b = self.alloc_local(ValType::I64);
    let cur = self.alloc_local(ValType::I32);
    let rem = self.alloc_local(ValType::I32);

    self.emit(Instruction::LocalGet(val_f));
    self.emit(Instruction::I64TruncF64U);
    self.emit(Instruction::LocalSet(n));

    self.emit(Instruction::LocalGet(base_f));
    self.emit(Instruction::I64TruncF64U);
    self.emit(Instruction::LocalSet(b));

    self.emit(Instruction::I32Const(F64_FMT_SCRATCH_END));
    self.emit(Instruction::LocalSet(cur));

    self.emit(Instruction::LocalGet(n));
    self.emit(Instruction::I64Eqz);
    self.emit(Instruction::If(BlockType::Empty));
    self.block_depth += 1;
    {
      self.emit(Instruction::LocalGet(cur));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Sub);
      self.emit(Instruction::LocalTee(cur));
      self.emit(Instruction::I32Const(i32::from(b'0')));
      self.emit(Instruction::I32Store8(mem_u8(0)));
    }
    self.emit(Instruction::Else);
    {
      self.emit(Instruction::Block(BlockType::Empty));
      self.emit(Instruction::Loop(BlockType::Empty));
      self.block_depth += 2;
      {
        self.emit(Instruction::LocalGet(n));
        self.emit(Instruction::I64Eqz);
        self.emit(Instruction::BrIf(1));

        self.emit(Instruction::LocalGet(n));
        self.emit(Instruction::LocalGet(b));
        self.emit(Instruction::I64RemU);
        self.emit(Instruction::I32WrapI64);
        self.emit(Instruction::LocalSet(rem));

        self.emit(Instruction::LocalGet(n));
        self.emit(Instruction::LocalGet(b));
        self.emit(Instruction::I64DivU);
        self.emit(Instruction::LocalSet(n));

        self.emit(Instruction::LocalGet(cur));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Sub);
        self.emit(Instruction::LocalTee(cur));
        self.emit(Instruction::LocalGet(rem));
        self.emit(Instruction::I32Const(i32::from(b'0')));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(rem));
        self.emit(Instruction::I32Const(i32::from(b'a') - 10));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(rem));
        self.emit(Instruction::I32Const(10));
        self.emit(Instruction::I32LtU);
        self.emit(Instruction::Select);
        self.emit(Instruction::I32Store8(mem_u8(0)));
        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;

    // Prepend 'b' | 'o' | 'x' and '0'
    self.emit(Instruction::LocalGet(cur));
    self.emit(Instruction::I32Const(1));
    self.emit(Instruction::I32Sub);
    self.emit(Instruction::LocalTee(cur));
    self.emit(Instruction::I32Const(i32::from(b'b')));
    self.emit(Instruction::I32Const(i32::from(b'o')));
    self.emit(Instruction::LocalGet(b));
    self.emit(Instruction::I64Const(2));
    self.emit(Instruction::I64Eq);
    self.emit(Instruction::Select);
    self.emit(Instruction::I32Const(i32::from(b'x')));
    self.emit(Instruction::LocalGet(b));
    self.emit(Instruction::I64Const(16));
    self.emit(Instruction::I64Ne);
    self.emit(Instruction::Select);
    self.emit(Instruction::I32Store8(mem_u8(0)));

    self.emit(Instruction::LocalGet(cur));
    self.emit(Instruction::I32Const(1));
    self.emit(Instruction::I32Sub);
    self.emit(Instruction::LocalTee(cur));
    self.emit(Instruction::I32Const(i32::from(b'0')));
    self.emit(Instruction::I32Store8(mem_u8(0)));

    let len_local = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(F64_FMT_SCRATCH_END));
    self.emit(Instruction::LocalGet(cur));
    self.emit(Instruction::I32Sub);
    self.emit(Instruction::LocalSet(len_local));

    let dst = self.emit_alloc_bytes_of_len(len_local, DESC_STRING);
    self.emit(Instruction::LocalGet(dst));
    self.emit(Instruction::I32Const(12));
    self.emit(Instruction::I32Add);
    self.emit(Instruction::LocalGet(cur));
    self.emit(Instruction::LocalGet(len_local));
    self.emit(Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });
    self.emit(Instruction::LocalGet(dst));
    Ok(())
  }

  pub(super) fn emit_number_format(&mut self, val_expr: &PerceusExpr, prec_expr: &PerceusExpr) -> Result<(), PerceusCodegenError> {
    self.emit_expr(val_expr)?;
    let val_f = self.alloc_local(ValType::F64);
    self.emit(Instruction::LocalSet(val_f));
    self.emit_expr(prec_expr)?;
    let prec_f = self.alloc_local(ValType::F64);
    self.emit(Instruction::LocalSet(prec_f));

    if let Some(fixed_idx) = self.codecs.number_format_fixed_idx {
      self.emit(Instruction::LocalGet(prec_f));
      self.emit(Instruction::LocalGet(prec_f));
      self.emit(Instruction::F64Trunc);
      self.emit(Instruction::F64Eq);
      self.emit(Instruction::LocalGet(prec_f));
      self.emit(Instruction::F64Const(Ieee64::from(0.0)));
      self.emit(Instruction::F64Ge);
      self.emit(Instruction::I32And);
      self.emit(Instruction::LocalGet(prec_f));
      self.emit(Instruction::F64Const(Ieee64::from(100.0)));
      self.emit(Instruction::F64Le);
      self.emit(Instruction::I32And);
      self.emit(Instruction::I32Eqz);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      self.emit(Instruction::Unreachable);
      self.emit(Instruction::End);
      self.block_depth -= 1;

      let prec = self.alloc_local(ValType::I32);
      let len = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(prec_f));
      self.emit(Instruction::I32TruncF64U);
      self.emit(Instruction::LocalSet(prec));
      self.emit(Instruction::LocalGet(val_f));
      self.emit(Instruction::LocalGet(prec));
      self.emit(Instruction::I32Const(crate::number_format::NUMBER_SCRATCH));
      self.emit_raw(Instruction::Call(fixed_idx));
      self.emit(Instruction::LocalTee(len));
      self.emit(Instruction::I32Const(crate::number_format::NUMBER_SCRATCH_LIMIT));
      self.emit(Instruction::I32GtU);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      self.emit(Instruction::Unreachable);
      self.emit(Instruction::End);
      self.block_depth -= 1;
      self.emit(Instruction::I32Const(crate::number_format::NUMBER_SCRATCH));
      self.emit(Instruction::LocalGet(len));
      self.emit(Instruction::Call(FN_STR_FROM_RODATA));
      return Ok(());
    }

    self.emit(Instruction::LocalGet(prec_f));
    self.emit(Instruction::LocalGet(prec_f));
    self.emit(Instruction::F64Trunc);
    self.emit(Instruction::F64Eq);
    self.emit(Instruction::LocalGet(prec_f));
    self.emit(Instruction::F64Const(Ieee64::from(0.0)));
    self.emit(Instruction::F64Ge);
    self.emit(Instruction::I32And);
    self.emit(Instruction::LocalGet(prec_f));
    self.emit(Instruction::F64Const(Ieee64::from(18.0)));
    self.emit(Instruction::F64Le);
    self.emit(Instruction::I32And);
    self.emit(Instruction::I32Eqz);
    self.emit(Instruction::If(BlockType::Empty));
    self.block_depth += 1;
    self.emit(Instruction::Unreachable);
    self.emit(Instruction::End);
    self.block_depth -= 1;

    let prec = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(prec_f));
    self.emit(Instruction::I32TruncF64U);
    self.emit(Instruction::LocalTee(prec));
    self.emit(Instruction::I32Eqz);
    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    self.block_depth += 1;
    {
      self.emit(Instruction::LocalGet(val_f));
      self.emit_round_half_away_from_zero();
      self.emit(Instruction::Call(FN_F64_TO_STR));
    }
    self.emit(Instruction::Else);
    {
      self.emit(Instruction::F64Const(Ieee64::from(10.0)));
      self.emit(Instruction::LocalGet(prec_f));
      self.emit(Instruction::Call(FN_POW_F64));
      self.emit(Instruction::LocalGet(val_f));
      self.emit(Instruction::F64Abs);
      self.emit(Instruction::F64Mul);
      self.emit_round_half_away_from_zero();
      self.emit(Instruction::I64TruncSatF64U);
      let scaled = self.alloc_local(ValType::I64);
      self.emit(Instruction::LocalSet(scaled));

      let cur = self.alloc_local(ValType::I32);
      let k = self.alloc_local(ValType::I32);
      self.emit(Instruction::I32Const(F64_FMT_SCRATCH_END));
      self.emit(Instruction::LocalSet(cur));
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::LocalSet(k));
      self.emit(Instruction::Block(BlockType::Empty));
      self.emit(Instruction::Loop(BlockType::Empty));
      self.block_depth += 2;
      {
        self.emit(Instruction::LocalGet(k));
        self.emit(Instruction::LocalGet(prec));
        self.emit(Instruction::I32GeU);
        self.emit(Instruction::BrIf(1));

        self.emit(Instruction::LocalGet(cur));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Sub);
        self.emit(Instruction::LocalTee(cur));
        self.emit(Instruction::LocalGet(scaled));
        self.emit(Instruction::I64Const(10));
        self.emit(Instruction::I64RemU);
        self.emit(Instruction::I32WrapI64);
        self.emit(Instruction::I32Const(i32::from(b'0')));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::I32Store8(mem_u8(0)));

        self.emit(Instruction::LocalGet(scaled));
        self.emit(Instruction::I64Const(10));
        self.emit(Instruction::I64DivU);
        self.emit(Instruction::LocalSet(scaled));

        self.emit(Instruction::LocalGet(k));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(k));
        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;

      self.emit(Instruction::LocalGet(cur));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Sub);
      self.emit(Instruction::LocalTee(cur));
      self.emit(Instruction::I32Const(i32::from(b'.')));
      self.emit(Instruction::I32Store8(mem_u8(0)));

      self.emit(Instruction::LocalGet(scaled));
      self.emit(Instruction::I64Eqz);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      {
        self.emit(Instruction::LocalGet(cur));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Sub);
        self.emit(Instruction::LocalTee(cur));
        self.emit(Instruction::I32Const(i32::from(b'0')));
        self.emit(Instruction::I32Store8(mem_u8(0)));
      }
      self.emit(Instruction::Else);
      {
        self.emit(Instruction::Block(BlockType::Empty));
        self.emit(Instruction::Loop(BlockType::Empty));
        self.block_depth += 2;
        {
          self.emit(Instruction::LocalGet(scaled));
          self.emit(Instruction::I64Eqz);
          self.emit(Instruction::BrIf(1));

          self.emit(Instruction::LocalGet(cur));
          self.emit(Instruction::I32Const(1));
          self.emit(Instruction::I32Sub);
          self.emit(Instruction::LocalTee(cur));
          self.emit(Instruction::LocalGet(scaled));
          self.emit(Instruction::I64Const(10));
          self.emit(Instruction::I64RemU);
          self.emit(Instruction::I32WrapI64);
          self.emit(Instruction::I32Const(i32::from(b'0')));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::I32Store8(mem_u8(0)));

          self.emit(Instruction::LocalGet(scaled));
          self.emit(Instruction::I64Const(10));
          self.emit(Instruction::I64DivU);
          self.emit(Instruction::LocalSet(scaled));
          self.emit(Instruction::Br(0));
        }
        self.emit(Instruction::End);
        self.emit(Instruction::End);
        self.block_depth -= 2;
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;

      self.emit(Instruction::LocalGet(val_f));
      self.emit(Instruction::F64Const(Ieee64::from(0.0)));
      self.emit(Instruction::F64Lt);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      self.emit(Instruction::LocalGet(cur));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Sub);
      self.emit(Instruction::LocalTee(cur));
      self.emit(Instruction::I32Const(i32::from(b'-')));
      self.emit(Instruction::I32Store8(mem_u8(0)));
      self.emit(Instruction::End);
      self.block_depth -= 1;

      let len_local = self.alloc_local(ValType::I32);
      self.emit(Instruction::I32Const(F64_FMT_SCRATCH_END));
      self.emit(Instruction::LocalGet(cur));
      self.emit(Instruction::I32Sub);
      self.emit(Instruction::LocalSet(len_local));

      let dst = self.emit_alloc_bytes_of_len(len_local, DESC_STRING);
      self.emit(Instruction::LocalGet(dst));
      self.emit(Instruction::I32Const(12));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalGet(cur));
      self.emit(Instruction::LocalGet(len_local));
      self.emit(Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });
      self.emit(Instruction::LocalGet(dst));
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;
    Ok(())
  }

  pub(super) fn emit_f64_require_finite(&mut self, val_local: u32) {
    self.emit(Instruction::LocalGet(val_local));
    self.emit(Instruction::F64Abs);
    self.emit(Instruction::F64Const(Ieee64::from(f64::INFINITY)));
    self.emit(Instruction::F64Lt);
    self.emit(Instruction::I32Eqz);
    self.emit(Instruction::If(BlockType::Empty));
    self.block_depth += 1;
    self.emit(Instruction::Unreachable);
    self.emit(Instruction::End);
    self.block_depth -= 1;
  }

  pub(super) fn emit_parse_float_option(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    s_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let valid_fn = self
      .codecs
      .number_validator_fn()
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "number validator function not registered for `&parse-float`"))?;
    let parse_fn = self
      .codecs
      .number_parse_fn()
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "number parser function not registered for `&parse-float`"))?;
    let opt_layout = self.resolve_enum_layout(None, expr_ty, None)?;
    let some_idx = opt_layout
      .resolve_variant_index(&EdnTag::new("some"), Some(0))
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "Option layout missing `:some`"))?;
    let none_idx = opt_layout
      .resolve_variant_index(&EdnTag::new("none"), Some(1))
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "Option layout missing `:none`"))?;

    self.emit_expr(s_expr)?;
    let s_tmp = self.alloc_local(ValType::I32);
    let len_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalTee(s_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(len_tmp));

    self.emit(Instruction::LocalGet(s_tmp));
    self.emit(Instruction::I32Const(12));
    self.emit(Instruction::I32Add);
    self.emit(Instruction::LocalGet(len_tmp));
    self.emit(Instruction::Call(valid_fn));
    self.emit(Instruction::F64Const(Ieee64::from(0.0)));
    self.emit(Instruction::F64Ne);
    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    self.block_depth += 1;
    {
      let val_f64 = self.alloc_local(ValType::F64);
      self.emit(Instruction::LocalGet(s_tmp));
      self.emit(Instruction::I32Const(12));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalGet(len_tmp));
      self.emit(Instruction::Call(parse_fn));
      self.emit(Instruction::LocalSet(val_f64));
      self.emit(Instruction::LocalGet(s_tmp));
      self.emit(Instruction::Call(FN_RC_DROP));

      let ptr = self.alloc_local(ValType::I32);
      self.emit(Instruction::I32Const(opt_layout.total_bytes));
      self.emit(Instruction::Call(FN_ALLOC));
      self.emit(Instruction::LocalTee(ptr));
      self.emit(Instruction::I32Const(opt_layout.kind_and_size));
      self.emit(Instruction::I32Store(mem_i32(4)));
      self.emit(Instruction::LocalGet(ptr));
      self.emit(Instruction::I32Const(some_idx as i32));
      self.emit(Instruction::I32Store(mem_i32(8)));
      self.emit(Instruction::LocalGet(ptr));
      self.emit(Instruction::LocalGet(val_f64));
      self.emit(Instruction::F64Store(mem_f64(EnumLayout::payload_offset(0))));
      self.emit(Instruction::LocalGet(ptr));
    }
    self.emit(Instruction::Else);
    {
      self.emit(Instruction::LocalGet(s_tmp));
      self.emit(Instruction::Call(FN_RC_DROP));
      let ptr = self.alloc_local(ValType::I32);
      self.emit(Instruction::I32Const(opt_layout.total_bytes));
      self.emit(Instruction::Call(FN_ALLOC));
      self.emit(Instruction::LocalTee(ptr));
      self.emit(Instruction::I32Const(opt_layout.kind_and_size));
      self.emit(Instruction::I32Store(mem_i32(4)));
      self.emit(Instruction::LocalGet(ptr));
      self.emit(Instruction::I32Const(none_idx as i32));
      self.emit(Instruction::I32Store(mem_i32(8)));
      self.emit(Instruction::LocalGet(ptr));
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;
    Ok(())
  }

  pub(super) fn emit_parse_float_result(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    s_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let valid_fn = self
      .codecs
      .number_validator_fn()
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "number validator function not registered for `parse-float`"))?;
    let parse_fn = self
      .codecs
      .number_parse_fn()
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "number parser function not registered for `parse-float`"))?;
    let res_layout = self.resolve_enum_layout(None, expr_ty, None)?;
    let ok_idx = res_layout
      .resolve_variant_index(&EdnTag::new("ok"), Some(0))
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "Result layout missing `:ok`"))?;
    let err_idx = res_layout
      .resolve_variant_index(&EdnTag::new("err"), Some(1))
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "Result layout missing `:err`"))?;

    self.emit_expr(s_expr)?;
    let s_tmp = self.alloc_local(ValType::I32);
    let len_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalTee(s_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(len_tmp));

    self.emit(Instruction::LocalGet(s_tmp));
    self.emit(Instruction::I32Const(12));
    self.emit(Instruction::I32Add);
    self.emit(Instruction::LocalGet(len_tmp));
    self.emit(Instruction::Call(valid_fn));
    self.emit(Instruction::F64Const(Ieee64::from(0.0)));
    self.emit(Instruction::F64Ne);
    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    self.block_depth += 1;
    {
      let val_f64 = self.alloc_local(ValType::F64);
      self.emit(Instruction::LocalGet(s_tmp));
      self.emit(Instruction::I32Const(12));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalGet(len_tmp));
      self.emit(Instruction::Call(parse_fn));
      self.emit(Instruction::LocalSet(val_f64));
      self.emit(Instruction::LocalGet(s_tmp));
      self.emit(Instruction::Call(FN_RC_DROP));

      let ptr = self.alloc_local(ValType::I32);
      self.emit(Instruction::I32Const(res_layout.total_bytes));
      self.emit(Instruction::Call(FN_ALLOC));
      self.emit(Instruction::LocalTee(ptr));
      self.emit(Instruction::I32Const(res_layout.kind_and_size));
      self.emit(Instruction::I32Store(mem_i32(4)));
      self.emit(Instruction::LocalGet(ptr));
      self.emit(Instruction::I32Const(ok_idx as i32));
      self.emit(Instruction::I32Store(mem_i32(8)));
      self.emit(Instruction::LocalGet(ptr));
      self.emit(Instruction::LocalGet(val_f64));
      self.emit(Instruction::F64Store(mem_f64(EnumLayout::payload_offset(0))));
      self.emit(Instruction::LocalGet(ptr));
    }
    self.emit(Instruction::Else);
    {
      let ptr = self.alloc_local(ValType::I32);
      self.emit(Instruction::I32Const(res_layout.total_bytes));
      self.emit(Instruction::Call(FN_ALLOC));
      self.emit(Instruction::LocalTee(ptr));
      self.emit(Instruction::I32Const(res_layout.kind_and_size));
      self.emit(Instruction::I32Store(mem_i32(4)));
      self.emit(Instruction::LocalGet(ptr));
      self.emit(Instruction::I32Const(err_idx as i32));
      self.emit(Instruction::I32Store(mem_i32(8)));
      self.emit(Instruction::LocalGet(ptr));
      self.emit(Instruction::LocalGet(s_tmp));
      self.emit(Instruction::I32Store(mem_i32(EnumLayout::payload_offset(0))));
      self.emit(Instruction::LocalGet(ptr));
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;
    Ok(())
  }
}

// ---------------------------------------------------------------------------
// Static Interval Prover for Bounded `I64S` `Number` Tail Loops
// ---------------------------------------------------------------------------

const I64_FAST_LOOP_ENTRY_BOUND: u128 = 33_554_431; // 2^25 - 1 (keeps quadratic O(n) sums <= 2^53 - 1)
const I64_FAST_LOOP_MAX_STEP: u128 = 1_024;
const I64_FAST_LOOP_MAX_SAFE: u128 = 9_007_199_254_740_991; // 2^53 - 1

const I32_MOD_WRAP_POS_THRESH: i64 = 2_147_483_648;
const I32_MOD_WRAP_NEG_THRESH: i64 = -2_147_483_648;
const I32_MOD_WRAP_MODULUS: i64 = 4_294_967_296;
/// Exact maximum `|s|` for which `if s >= 2^31 { s - 2^32 } else if s < -2^31 { s + 2^32 } else { s }`
/// equals `(s as i32) as i64` (`3 * 2^31 - 1`, covering both `i32 + i32 <= 2^32` and `u32 + i32 <= 3 * 2^31 - 1`).
const I32_MOD_WRAP_MAX_INPUT: u128 = 6_442_450_943;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum EqualityGuardLimit {
  Param(usize),
  Const(i64),
}

#[derive(Clone, Debug)]
struct LinearStepGuard {
  param: PerceusLocal,
  is_inc: bool,
  limit_ok: bool,
}

#[derive(Clone, Debug)]
struct EqualityStopGuard {
  param: PerceusLocal,
  limit: EqualityGuardLimit,
}

fn exact_non_neg_zero_int_lit(expr: &PerceusExpr) -> Option<i64> {
  let PerceusExprKind::Literal(TypedLiteral::Number(n)) = &expr.kind else {
    return None;
  };
  if !n.is_finite() || n.fract() != 0.0 || (*n == 0.0 && n.is_sign_negative()) {
    return None;
  }
  if !(-9_007_199_254_740_991.0..=9_007_199_254_740_991.0).contains(n) {
    return None;
  }
  Some(*n as i64)
}

fn is_number_ty(ty: &CalcitTypeAnnotation) -> bool {
  match unwrap_schema_alias(ty) {
    Some(exp) => matches!(exp.as_ref(), CalcitTypeAnnotation::Number),
    None => matches!(ty, CalcitTypeAnnotation::Number),
  }
}

fn expr_shadows_any_param(expr: &PerceusExpr, param_set: &HashSet<PerceusLocal>) -> bool {
  match &expr.kind {
    PerceusExprKind::Let { binding, init, body } => {
      param_set.contains(&binding.local())
        || expr_shadows_any_param(init, param_set)
        || body.iter().any(|e| expr_shadows_any_param(e, param_set))
    }
    PerceusExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      expr_shadows_any_param(cond, param_set)
        || expr_shadows_any_param(then_branch, param_set)
        || expr_shadows_any_param(else_branch, param_set)
    }
    PerceusExprKind::Do(items) | PerceusExprKind::Recur(items) => items.iter().any(|e| expr_shadows_any_param(e, param_set)),
    PerceusExprKind::CallProc { args, .. } | PerceusExprKind::CallDirect { args, .. } => {
      args.iter().any(|e| expr_shadows_any_param(e, param_set))
    }
    PerceusExprKind::CallMethod { receiver, args, .. } => {
      expr_shadows_any_param(receiver, param_set) || args.iter().any(|e| expr_shadows_any_param(e, param_set))
    }
    PerceusExprKind::Dup { body, .. } | PerceusExprKind::Drop { body, .. } | PerceusExprKind::DropReuse { body, .. } => {
      expr_shadows_any_param(body, param_set)
    }
    _ => false,
  }
}

fn classify_numeric_binop(expr: &PerceusExpr) -> Option<(CalcitProc, &[PerceusExpr])> {
  match &expr.kind {
    PerceusExprKind::CallProc { proc, args } => Some((*proc, args.as_slice())),
    PerceusExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } if callee_ns.as_ref() == "calcit.core" => callee_def.parse::<CalcitProc>().ok().map(|p| (p, args.as_slice())),
    _ => None,
  }
}

fn extract_rem_const_modulus(expr: &PerceusExpr) -> Option<(&PerceusExpr, u128)> {
  if let Some((CalcitProc::NativeNumberRem, args)) = classify_numeric_binop(expr)
    && args.len() == 2
    && let Some(m) = exact_non_neg_zero_int_lit(&args[1])
    && m != 0
  {
    return Some((&args[0], m.unsigned_abs() as u128));
  }
  if let PerceusExprKind::CallMethod { receiver, method, args } = &expr.kind
    && method.trim_start_matches('.').trim_start_matches(':') == "rem"
    && args.len() == 1
    && let Some(m) = exact_non_neg_zero_int_lit(&args[0])
    && m != 0
  {
    return Some((receiver, m.unsigned_abs() as u128));
  }
  None
}

fn classify_cmp_binop(cond: &PerceusExpr) -> Option<(NativeCmpOp, &PerceusExpr, &PerceusExpr)> {
  if let Some((CalcitProc::Not, args)) = classify_numeric_binop(cond)
    && args.len() == 1
  {
    let (op, lhs, rhs) = classify_cmp_binop(&args[0])?;
    let flipped = match op {
      NativeCmpOp::Lt => NativeCmpOp::Ge,
      NativeCmpOp::Le => NativeCmpOp::Gt,
      NativeCmpOp::Gt => NativeCmpOp::Le,
      NativeCmpOp::Ge => NativeCmpOp::Lt,
    };
    return Some((flipped, lhs, rhs));
  }
  match &cond.kind {
    PerceusExprKind::CallProc {
      proc: CalcitProc::NativeLessThan,
      args,
    } if args.len() == 2 => Some((NativeCmpOp::Lt, &args[0], &args[1])),
    PerceusExprKind::CallProc {
      proc: CalcitProc::NativeGreaterThan,
      args,
    } if args.len() == 2 => Some((NativeCmpOp::Gt, &args[0], &args[1])),
    PerceusExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } if callee_ns.as_ref() == "calcit.core" && args.len() == 2 => match CoreCallIntrinsic::from_name(callee_def.as_ref()) {
      Some(CoreCallIntrinsic::Lt) => Some((NativeCmpOp::Lt, &args[0], &args[1])),
      Some(CoreCallIntrinsic::Le) => Some((NativeCmpOp::Le, &args[0], &args[1])),
      Some(CoreCallIntrinsic::Gt) => Some((NativeCmpOp::Gt, &args[0], &args[1])),
      Some(CoreCallIntrinsic::Ge) => Some((NativeCmpOp::Ge, &args[0], &args[1])),
      _ => match callee_def.parse::<CalcitProc>().ok() {
        Some(CalcitProc::NativeLessThan) => Some((NativeCmpOp::Lt, &args[0], &args[1])),
        Some(CalcitProc::NativeGreaterThan) => Some((NativeCmpOp::Gt, &args[0], &args[1])),
        _ => None,
      },
    },
    _ => None,
  }
}

fn classify_add_or_sub_binop(expr: &PerceusExpr) -> Option<(bool, &PerceusExpr, &PerceusExpr)> {
  if let Some((proc, args)) = classify_numeric_binop(expr)
    && args.len() == 2
  {
    match proc {
      CalcitProc::NativeAdd => return Some((true, &args[0], &args[1])),
      CalcitProc::NativeMinus => return Some((false, &args[0], &args[1])),
      _ => {}
    }
  }
  if let PerceusExprKind::CallDirect {
    callee_ns,
    callee_def,
    args,
  } = &expr.kind
    && callee_ns.as_ref() == "calcit.core"
    && args.len() == 2
  {
    match callee_def.as_ref() {
      "+" => return Some((true, &args[0], &args[1])),
      "-" => return Some((false, &args[0], &args[1])),
      _ => {}
    }
  }
  None
}

fn is_local_plus_const(expr: &PerceusExpr, local: &PerceusLocal, delta: i64) -> bool {
  let Some((is_add, lhs, rhs)) = classify_add_or_sub_binop(expr) else {
    return false;
  };
  if is_add {
    (is_unchanged_param(lhs, local) && exact_non_neg_zero_int_lit(rhs) == Some(delta))
      || (is_unchanged_param(rhs, local) && exact_non_neg_zero_int_lit(lhs) == Some(delta))
  } else {
    is_unchanged_param(lhs, local) && exact_non_neg_zero_int_lit(rhs) == Some(-delta)
  }
}

fn is_high_i32_wrap_branch(cond: &PerceusExpr, then_branch: &PerceusExpr, s: &PerceusLocal) -> bool {
  let Some((op, lhs, rhs)) = classify_cmp_binop(cond) else {
    return false;
  };
  let cond_ok = if is_unchanged_param(lhs, s) {
    matches!(
      (op, exact_non_neg_zero_int_lit(rhs)),
      (NativeCmpOp::Ge, Some(I32_MOD_WRAP_POS_THRESH)) | (NativeCmpOp::Gt, Some(2_147_483_647))
    )
  } else if is_unchanged_param(rhs, s) {
    matches!(
      (op, exact_non_neg_zero_int_lit(lhs)),
      (NativeCmpOp::Le, Some(I32_MOD_WRAP_POS_THRESH)) | (NativeCmpOp::Lt, Some(2_147_483_647))
    )
  } else {
    false
  };
  cond_ok && is_local_plus_const(then_branch, s, -I32_MOD_WRAP_MODULUS)
}

fn is_low_i32_wrap_branch(cond: &PerceusExpr, then_branch: &PerceusExpr, s: &PerceusLocal) -> bool {
  let Some((op, lhs, rhs)) = classify_cmp_binop(cond) else {
    return false;
  };
  let cond_ok = if is_unchanged_param(lhs, s) {
    matches!(
      (op, exact_non_neg_zero_int_lit(rhs)),
      (NativeCmpOp::Lt, Some(I32_MOD_WRAP_NEG_THRESH)) | (NativeCmpOp::Le, Some(-2_147_483_649))
    )
  } else if is_unchanged_param(rhs, s) {
    matches!(
      (op, exact_non_neg_zero_int_lit(lhs)),
      (NativeCmpOp::Gt, Some(I32_MOD_WRAP_NEG_THRESH)) | (NativeCmpOp::Ge, Some(-2_147_483_649))
    )
  } else {
    false
  };
  cond_ok && is_local_plus_const(then_branch, s, I32_MOD_WRAP_MODULUS)
}

fn match_i32_modular_wrap_if_inner(expr: &PerceusExpr) -> Option<&PerceusExpr> {
  let PerceusExprKind::If {
    cond: cond1,
    then_branch: then1,
    else_branch: else1,
  } = &expr.kind
  else {
    return None;
  };
  let PerceusExprKind::If {
    cond: cond2,
    then_branch: then2,
    else_branch: else2,
  } = &else1.kind
  else {
    return None;
  };
  let PerceusExprKind::Local { sym, idx } = &else2.kind else {
    return None;
  };
  let s = PerceusLocal::new(sym.clone(), *idx);
  let matched = (is_high_i32_wrap_branch(cond1, then1, &s) && is_low_i32_wrap_branch(cond2, then2, &s))
    || (is_low_i32_wrap_branch(cond1, then1, &s) && is_high_i32_wrap_branch(cond2, then2, &s));
  matched.then_some(else2.as_ref())
}

fn match_i32_modular_wrap_if(expr: &PerceusExpr) -> Option<&PerceusExpr> {
  if let PerceusExprKind::Let { binding, init, body } = &expr.kind
    && body.len() == 1
    && let Some(inner_s) = match_i32_modular_wrap_if_inner(&body[0])
    && is_unchanged_param(inner_s, &binding.local())
  {
    return Some(init.as_ref());
  }
  match_i32_modular_wrap_if_inner(expr)
}

fn extract_cmp_guard(cond: &PerceusExpr, truthy_branch: bool, invariant_params: &HashMap<PerceusLocal, usize>) -> Vec<LinearStepGuard> {
  let Some((op, lhs, rhs)) = classify_cmp_binop(cond) else {
    return Vec::new();
  };
  // Normalize `(op lhs rhs)` under `truthy_branch`. Since operands are integers,
  // `!(a >= b)` is `a < b`, `!(a > b)` is `a <= b`, `!(a < b)` is `a >= b`, `!(a <= b)` is `a > b`.
  let eff_op = if truthy_branch {
    op
  } else {
    match op {
      NativeCmpOp::Lt => NativeCmpOp::Ge,
      NativeCmpOp::Le => NativeCmpOp::Gt,
      NativeCmpOp::Gt => NativeCmpOp::Le,
      NativeCmpOp::Ge => NativeCmpOp::Lt,
    }
  };
  let is_bounded_limit = |e: &PerceusExpr| -> bool {
    match &e.kind {
      PerceusExprKind::Local { sym, idx } => invariant_params.contains_key(&PerceusLocal::new(sym.clone(), *idx)),
      _ => exact_non_neg_zero_int_lit(e).is_some_and(|v| (v.unsigned_abs() as u128) <= I64_FAST_LOOP_ENTRY_BOUND),
    }
  };
  let mut out = Vec::new();
  if let PerceusExprKind::Local { sym, idx } = &lhs.kind {
    let p = PerceusLocal::new(sym.clone(), *idx);
    match eff_op {
      NativeCmpOp::Lt | NativeCmpOp::Le if is_bounded_limit(rhs) => {
        out.push(LinearStepGuard {
          param: p,
          is_inc: true,
          limit_ok: true,
        });
      }
      NativeCmpOp::Gt | NativeCmpOp::Ge if is_bounded_limit(rhs) => {
        out.push(LinearStepGuard {
          param: p,
          is_inc: false,
          limit_ok: true,
        });
      }
      _ => {}
    }
  }
  if let PerceusExprKind::Local { sym, idx } = &rhs.kind {
    let p = PerceusLocal::new(sym.clone(), *idx);
    match eff_op {
      NativeCmpOp::Gt | NativeCmpOp::Ge if is_bounded_limit(lhs) => {
        out.push(LinearStepGuard {
          param: p,
          is_inc: true,
          limit_ok: true,
        });
      }
      NativeCmpOp::Lt | NativeCmpOp::Le if is_bounded_limit(lhs) => {
        out.push(LinearStepGuard {
          param: p,
          is_inc: false,
          limit_ok: true,
        });
      }
      _ => {}
    }
  }
  out
}

fn extract_eq_guard(
  cond: &PerceusExpr,
  truthy_branch: bool,
  invariant_params: &HashMap<PerceusLocal, usize>,
) -> Vec<EqualityStopGuard> {
  if let Some((CalcitProc::Not, args)) = classify_numeric_binop(cond)
    && args.len() == 1
  {
    return extract_eq_guard(&args[0], !truthy_branch, invariant_params);
  }
  let eq_op: Option<(bool, &[PerceusExpr])> = match &cond.kind {
    PerceusExprKind::CallProc {
      proc: CalcitProc::NativeEquals,
      args,
    } if args.len() == 2 => Some((true, args)),
    PerceusExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } if callee_ns.as_ref() == "calcit.core" && args.len() == 2 => match callee_def.as_ref() {
      "=" | "&=" => Some((true, args)),
      "not=" => Some((false, args)),
      _ => None,
    },
    _ => None,
  };
  let Some((is_eq, args)) = eq_op else {
    return Vec::new();
  };
  if is_eq == truthy_branch {
    return Vec::new();
  }
  let extract_limit = |e: &PerceusExpr| -> Option<EqualityGuardLimit> {
    match &e.kind {
      PerceusExprKind::Local { sym, idx } => invariant_params
        .get(&PerceusLocal::new(sym.clone(), *idx))
        .copied()
        .map(EqualityGuardLimit::Param),
      _ => exact_non_neg_zero_int_lit(e)
        .filter(|v| (v.unsigned_abs() as u128) <= I64_FAST_LOOP_ENTRY_BOUND)
        .map(EqualityGuardLimit::Const),
    }
  };
  let mut out = Vec::new();
  if let PerceusExprKind::Local { sym, idx } = &args[0].kind {
    let p = PerceusLocal::new(sym.clone(), *idx);
    if !invariant_params.contains_key(&p)
      && let Some(limit) = extract_limit(&args[1])
    {
      out.push(EqualityStopGuard { param: p, limit });
    }
  }
  if let PerceusExprKind::Local { sym, idx } = &args[1].kind {
    let p = PerceusLocal::new(sym.clone(), *idx);
    if !invariant_params.contains_key(&p)
      && let Some(limit) = extract_limit(&args[0])
    {
      out.push(EqualityStopGuard { param: p, limit });
    }
  }
  out
}

struct RecurSite<'a> {
  args: &'a [PerceusExpr],
  guards: Vec<LinearStepGuard>,
  eq_guards: Vec<EqualityStopGuard>,
  enclosing_lets: Vec<(PerceusLocal, &'a PerceusExpr)>,
}

fn collect_recur_sites<'a>(
  expr: &'a PerceusExpr,
  invariant_params: &HashMap<PerceusLocal, usize>,
  active_guards: &mut Vec<LinearStepGuard>,
  active_eq_guards: &mut Vec<EqualityStopGuard>,
  active_lets: &mut Vec<(PerceusLocal, &'a PerceusExpr)>,
  out: &mut Vec<RecurSite<'a>>,
) {
  match &expr.kind {
    PerceusExprKind::Recur(args) => {
      out.push(RecurSite {
        args,
        guards: active_guards.clone(),
        eq_guards: active_eq_guards.clone(),
        enclosing_lets: active_lets.clone(),
      });
    }
    PerceusExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      collect_recur_sites(cond, invariant_params, active_guards, active_eq_guards, active_lets, out);
      let then_g = extract_cmp_guard(cond, true, invariant_params);
      let then_eq = extract_eq_guard(cond, true, invariant_params);
      let prev_len = active_guards.len();
      let prev_eq_len = active_eq_guards.len();
      active_guards.extend(then_g);
      active_eq_guards.extend(then_eq);
      collect_recur_sites(then_branch, invariant_params, active_guards, active_eq_guards, active_lets, out);
      active_guards.truncate(prev_len);
      active_eq_guards.truncate(prev_eq_len);

      let else_g = extract_cmp_guard(cond, false, invariant_params);
      let else_eq = extract_eq_guard(cond, false, invariant_params);
      active_guards.extend(else_g);
      active_eq_guards.extend(else_eq);
      collect_recur_sites(else_branch, invariant_params, active_guards, active_eq_guards, active_lets, out);
      active_guards.truncate(prev_len);
      active_eq_guards.truncate(prev_eq_len);
    }
    PerceusExprKind::Let { binding, init, body } => {
      collect_recur_sites(init, invariant_params, active_guards, active_eq_guards, active_lets, out);
      let prev_lets = active_lets.len();
      active_lets.push((binding.local(), init.as_ref()));
      for item in body {
        collect_recur_sites(item, invariant_params, active_guards, active_eq_guards, active_lets, out);
      }
      active_lets.truncate(prev_lets);
    }
    PerceusExprKind::Do(items) => {
      for item in items {
        collect_recur_sites(item, invariant_params, active_guards, active_eq_guards, active_lets, out);
      }
    }
    PerceusExprKind::Dup { body, .. } | PerceusExprKind::Drop { body, .. } | PerceusExprKind::DropReuse { body, .. } => {
      collect_recur_sites(body, invariant_params, active_guards, active_eq_guards, active_lets, out)
    }
    _ => {}
  }
}

fn is_unchanged_param(arg: &PerceusExpr, param: &PerceusLocal) -> bool {
  matches!(&arg.kind, PerceusExprKind::Local { sym, idx } if &PerceusLocal::new(sym.clone(), *idx) == param)
}

struct ParamLinearStep {
  /// Step direction: `None` means unchanged (step 0), `Some(true)` incrementing, `Some(false)` decrementing.
  dir: Option<bool>,
  /// Minimum step magnitude across branches (`0` if unchanged on some branch, `>= 1` otherwise).
  min_step: u128,
  /// Maximum step magnitude across branches (`I64_FAST_LOOP_ENTRY_BOUND` when stepped by an invariant param).
  max_step: u128,
  /// Invariant parameter indices used as positive linear steps (require entry guard `inv_param >= 1`).
  pos_inv_indices: Vec<usize>,
}

fn match_param_linear_step(
  arg: &PerceusExpr,
  param: &PerceusLocal,
  invariant_params: &HashMap<PerceusLocal, usize>,
) -> Option<ParamLinearStep> {
  if is_unchanged_param(arg, param) {
    return Some(ParamLinearStep {
      dir: None,
      min_step: 0,
      max_step: 0,
      pos_inv_indices: Vec::new(),
    });
  }
  if let PerceusExprKind::If {
    then_branch, else_branch, ..
  } = &arg.kind
  {
    let s1 = match_param_linear_step(then_branch, param, invariant_params)?;
    let s2 = match_param_linear_step(else_branch, param, invariant_params)?;
    if s1.dir.is_none() {
      return Some(ParamLinearStep {
        dir: s2.dir,
        min_step: 0,
        max_step: s2.max_step,
        pos_inv_indices: s2.pos_inv_indices,
      });
    }
    if s2.dir.is_none() {
      return Some(ParamLinearStep {
        dir: s1.dir,
        min_step: 0,
        max_step: s1.max_step,
        pos_inv_indices: s1.pos_inv_indices,
      });
    }
    if s1.dir == s2.dir {
      let mut pos_inv_indices = s1.pos_inv_indices;
      for idx in s2.pos_inv_indices {
        if !pos_inv_indices.contains(&idx) {
          pos_inv_indices.push(idx);
        }
      }
      return Some(ParamLinearStep {
        dir: s1.dir,
        min_step: s1.min_step.min(s2.min_step),
        max_step: s1.max_step.max(s2.max_step),
        pos_inv_indices,
      });
    }
    return None;
  }
  let (proc, args) = classify_numeric_binop(arg)?;
  if args.len() != 2 {
    return None;
  }
  match proc {
    CalcitProc::NativeAdd => {
      let other = if is_unchanged_param(&args[0], param) {
        &args[1]
      } else if is_unchanged_param(&args[1], param) {
        &args[0]
      } else {
        return None;
      };
      if let Some(step) = exact_non_neg_zero_int_lit(other) {
        let mag = step.unsigned_abs() as u128;
        if mag == 0 {
          return Some(ParamLinearStep {
            dir: None,
            min_step: 0,
            max_step: 0,
            pos_inv_indices: Vec::new(),
          });
        }
        return (mag <= I64_FAST_LOOP_MAX_STEP).then_some(ParamLinearStep {
          dir: Some(step >= 0),
          min_step: mag,
          max_step: mag,
          pos_inv_indices: Vec::new(),
        });
      }
      if let PerceusExprKind::Local { sym, idx } = &other.kind
        && let Some(&inv_idx) = invariant_params.get(&PerceusLocal::new(sym.clone(), *idx))
      {
        return Some(ParamLinearStep {
          dir: Some(true),
          min_step: 1,
          max_step: I64_FAST_LOOP_ENTRY_BOUND,
          pos_inv_indices: vec![inv_idx],
        });
      }
      None
    }
    CalcitProc::NativeMinus => {
      if !is_unchanged_param(&args[0], param) {
        return None;
      }
      let step = exact_non_neg_zero_int_lit(&args[1])?;
      let mag = step.unsigned_abs() as u128;
      if mag == 0 {
        return Some(ParamLinearStep {
          dir: None,
          min_step: 0,
          max_step: 0,
          pos_inv_indices: Vec::new(),
        });
      }
      (mag <= I64_FAST_LOOP_MAX_STEP).then_some(ParamLinearStep {
        dir: Some(step < 0),
        min_step: mag,
        max_step: mag,
        pos_inv_indices: Vec::new(),
      })
    }
    _ => None,
  }
}

fn match_accum_delta_bound(arg: &PerceusExpr, acc_param: &PerceusLocal, bounds: &mut HashMap<PerceusLocal, u128>) -> Option<u128> {
  if is_unchanged_param(arg, acc_param) {
    return Some(0);
  }
  match &arg.kind {
    PerceusExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      prove_bool_or_scalar_expr(cond, bounds)?;
      let d1 = match_accum_delta_bound(then_branch, acc_param, bounds)?;
      let d2 = match_accum_delta_bound(else_branch, acc_param, bounds)?;
      Some(d1.max(d2))
    }
    PerceusExprKind::Let { binding, init, body } if !body.is_empty() => {
      let init_b = prove_expr_bound(init, bounds)?;
      let local = binding.local();
      let prev = bounds.insert(local.clone(), init_b);
      for item in &body[..body.len() - 1] {
        prove_bool_or_scalar_expr(item, bounds)?;
      }
      let res = match_accum_delta_bound(&body[body.len() - 1], acc_param, bounds);
      if let Some(old) = prev {
        bounds.insert(local, old);
      } else {
        bounds.remove(&local);
      }
      res
    }
    _ => {
      let (proc, args) = classify_numeric_binop(arg)?;
      if args.len() != 2 {
        return None;
      }
      match proc {
        CalcitProc::NativeAdd => {
          if is_unchanged_param(&args[0], acc_param) {
            prove_expr_bound(&args[1], bounds)
          } else if is_unchanged_param(&args[1], acc_param) {
            prove_expr_bound(&args[0], bounds)
          } else {
            None
          }
        }
        CalcitProc::NativeMinus => {
          if is_unchanged_param(&args[0], acc_param) {
            prove_expr_bound(&args[1], bounds)
          } else {
            None
          }
        }
        _ => None,
      }
    }
  }
}

fn prove_bool_or_scalar_expr(expr: &PerceusExpr, bounds: &mut HashMap<PerceusLocal, u128>) -> Option<()> {
  if is_number_ty(expr.ty.as_ref()) {
    prove_expr_bound(expr, bounds)?;
    return Some(());
  }
  match &expr.kind {
    PerceusExprKind::Literal(TypedLiteral::Bool(_) | TypedLiteral::Nil | TypedLiteral::Unit | TypedLiteral::Tag(_)) => Some(()),
    PerceusExprKind::Local { .. } => Some(()),
    PerceusExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      prove_bool_or_scalar_expr(cond, bounds)?;
      prove_bool_or_scalar_expr(then_branch, bounds)?;
      prove_bool_or_scalar_expr(else_branch, bounds)
    }
    PerceusExprKind::Do(items) if !items.is_empty() => {
      for item in items {
        prove_bool_or_scalar_expr(item, bounds)?;
      }
      Some(())
    }
    PerceusExprKind::Let { binding, init, body } if !body.is_empty() => {
      let local = binding.local();
      let prev = if is_number_ty(binding.ty.as_ref()) || is_number_ty(init.ty.as_ref()) {
        let b = prove_expr_bound(init, bounds)?;
        Some((true, bounds.insert(local.clone(), b)))
      } else {
        prove_bool_or_scalar_expr(init, bounds)?;
        Some((false, None))
      };
      let mut ok = Some(());
      for item in body {
        if prove_bool_or_scalar_expr(item, bounds).is_none() {
          ok = None;
          break;
        }
      }
      if let Some((true, old)) = prev {
        if let Some(v) = old {
          bounds.insert(local, v);
        } else {
          bounds.remove(&local);
        }
      }
      ok
    }
    PerceusExprKind::CallProc { proc, args } => match proc {
      CalcitProc::Not if args.len() == 1 => prove_bool_or_scalar_expr(&args[0], bounds),
      CalcitProc::NativeLessThan | CalcitProc::NativeGreaterThan | CalcitProc::NativeEquals if args.len() == 2 => {
        for a in args {
          prove_bool_or_scalar_expr(a, bounds)?;
        }
        Some(())
      }
      _ => None,
    },
    PerceusExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } if callee_ns.as_ref() == "calcit.core" => {
      if let Ok(proc) = callee_def.parse::<CalcitProc>() {
        let synth = PerceusExpr {
          kind: PerceusExprKind::CallProc { proc, args: args.clone() },
          ty: expr.ty.clone(),
          ownership: expr.ownership,
          borrowed: expr.borrowed,
        };
        return prove_bool_or_scalar_expr(&synth, bounds);
      }
      match CoreCallIntrinsic::from_name(callee_def.as_ref()) {
        Some(CoreCallIntrinsic::Lt | CoreCallIntrinsic::Le | CoreCallIntrinsic::Gt | CoreCallIntrinsic::Ge | CoreCallIntrinsic::Eq)
          if args.len() == 2 =>
        {
          for a in args {
            prove_bool_or_scalar_expr(a, bounds)?;
          }
          Some(())
        }
        _ => None,
      }
    }
    _ => None,
  }
}

fn prove_expr_bound(expr: &PerceusExpr, bounds: &mut HashMap<PerceusLocal, u128>) -> Option<u128> {
  if !is_number_ty(expr.ty.as_ref()) {
    return None;
  }
  if let Some(s_expr) = match_i32_modular_wrap_if(expr)
    && let Some(b) = prove_expr_bound(s_expr, bounds)
    && b <= I32_MOD_WRAP_MAX_INPUT
  {
    return Some(2_147_483_648);
  }
  if let Some((dividend, modulus)) = extract_rem_const_modulus(expr) {
    prove_expr_bound(dividend, bounds)?;
    if modulus <= I64_FAST_LOOP_MAX_SAFE {
      return Some(modulus.saturating_sub(1));
    }
    return None;
  }
  match &expr.kind {
    PerceusExprKind::Literal(_) => {
      let v = exact_non_neg_zero_int_lit(expr)?;
      let mag = v.unsigned_abs() as u128;
      (mag <= I64_FAST_LOOP_MAX_SAFE).then_some(mag)
    }
    PerceusExprKind::Local { sym, idx } => bounds.get(&PerceusLocal::new(sym.clone(), *idx)).copied(),
    PerceusExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      prove_bool_or_scalar_expr(cond, bounds)?;
      let b1 = prove_expr_bound(then_branch, bounds)?;
      let b2 = prove_expr_bound(else_branch, bounds)?;
      Some(b1.max(b2))
    }
    PerceusExprKind::Do(items) if !items.is_empty() => {
      for item in &items[..items.len() - 1] {
        prove_bool_or_scalar_expr(item, bounds)?;
      }
      prove_expr_bound(&items[items.len() - 1], bounds)
    }
    PerceusExprKind::Let { binding, init, body } if !body.is_empty() => {
      let local = binding.local();
      let prev = if is_number_ty(binding.ty.as_ref()) || is_number_ty(init.ty.as_ref()) {
        let b = prove_expr_bound(init, bounds)?;
        Some((true, bounds.insert(local.clone(), b)))
      } else {
        prove_bool_or_scalar_expr(init, bounds)?;
        Some((false, None))
      };
      let mut res = None;
      let mut ok = true;
      for item in &body[..body.len() - 1] {
        if prove_bool_or_scalar_expr(item, bounds).is_none() {
          ok = false;
          break;
        }
      }
      if ok {
        res = prove_expr_bound(&body[body.len() - 1], bounds);
      }
      if let Some((true, old)) = prev {
        if let Some(v) = old {
          bounds.insert(local, v);
        } else {
          bounds.remove(&local);
        }
      }
      res
    }
    PerceusExprKind::CallMethod { receiver, method, args }
      if method.trim_start_matches('.').trim_start_matches(':') == "abs" && args.is_empty() =>
    {
      prove_expr_bound(receiver, bounds)
    }
    PerceusExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } if callee_ns.as_ref() == "calcit.core"
      && matches!(CoreCallIntrinsic::from_name(callee_def.as_ref()), Some(CoreCallIntrinsic::Abs))
      && args.len() == 1 =>
    {
      prove_expr_bound(&args[0], bounds)
    }
    _ => {
      let (proc, args) = classify_numeric_binop(expr)?;
      match proc {
        CalcitProc::BitNot if args.len() == 1 => {
          prove_expr_bound(&args[0], bounds)?;
          Some(2_147_483_648)
        }
        CalcitProc::BitAnd | CalcitProc::BitOr | CalcitProc::BitXor | CalcitProc::BitShl | CalcitProc::BitShr | CalcitProc::BitImul
          if args.len() == 2 =>
        {
          prove_expr_bound(&args[0], bounds)?;
          prove_expr_bound(&args[1], bounds)?;
          Some(2_147_483_648)
        }
        CalcitProc::BitUshr if args.len() == 2 => {
          prove_expr_bound(&args[0], bounds)?;
          prove_expr_bound(&args[1], bounds)?;
          Some(u32::MAX as u128)
        }
        CalcitProc::NativeAdd | CalcitProc::NativeMinus if args.len() == 2 => {
          let b0 = prove_expr_bound(&args[0], bounds)?;
          let b1 = prove_expr_bound(&args[1], bounds)?;
          let sum = b0.checked_add(b1)?;
          (sum <= I64_FAST_LOOP_MAX_SAFE).then_some(sum)
        }
        CalcitProc::NativeMultiply if args.len() == 2 => {
          // Require a positive integer literal factor so `0 * c` cannot produce `-0.0` in IEEE-754.
          let pos_const_0 = exact_non_neg_zero_int_lit(&args[0]).is_some_and(|c| c > 0);
          let pos_const_1 = exact_non_neg_zero_int_lit(&args[1]).is_some_and(|c| c > 0);
          if !pos_const_0 && !pos_const_1 {
            return None;
          }
          let b0 = prove_expr_bound(&args[0], bounds)?;
          let b1 = prove_expr_bound(&args[1], bounds)?;
          let prod = b0.checked_mul(b1)?;
          (prod <= I64_FAST_LOOP_MAX_SAFE).then_some(prod)
        }
        _ => None,
      }
    }
  }
}

fn verify_body_in_bounds(expr: &PerceusExpr, bounds: &mut HashMap<PerceusLocal, u128>) -> Option<()> {
  match &expr.kind {
    PerceusExprKind::Recur(args) => {
      for arg in args {
        if is_number_ty(arg.ty.as_ref()) {
          prove_expr_bound(arg, bounds)?;
        } else {
          prove_bool_or_scalar_expr(arg, bounds)?;
        }
      }
      Some(())
    }
    PerceusExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      prove_bool_or_scalar_expr(cond, bounds)?;
      verify_body_in_bounds(then_branch, bounds)?;
      verify_body_in_bounds(else_branch, bounds)
    }
    PerceusExprKind::Do(items) if !items.is_empty() => {
      for item in items {
        verify_body_in_bounds(item, bounds)?;
      }
      Some(())
    }
    PerceusExprKind::Let { binding, init, body } if !body.is_empty() => {
      let local = binding.local();
      let prev = if is_number_ty(binding.ty.as_ref()) || is_number_ty(init.ty.as_ref()) {
        let b = prove_expr_bound(init, bounds)?;
        Some((true, bounds.insert(local.clone(), b)))
      } else {
        prove_bool_or_scalar_expr(init, bounds)?;
        Some((false, None))
      };
      let mut ok = Some(());
      for item in body {
        if verify_body_in_bounds(item, bounds).is_none() {
          ok = None;
          break;
        }
      }
      if let Some((true, old)) = prev {
        if let Some(v) = old {
          bounds.insert(local, v);
        } else {
          bounds.remove(&local);
        }
      }
      ok
    }
    _ => prove_bool_or_scalar_expr(expr, bounds),
  }
}

pub(super) struct BoundedI64LoopPlan {
  pub(super) promoted_params: Vec<(usize, u128)>,
  pub(super) entry_order_checks: Vec<(usize, bool, EqualityGuardLimit)>,
}

const MIXED_I64_LOOP_MAX_NODES: usize = 400;

fn is_bitwise_result_expr(expr: &PerceusExpr, param: &PerceusLocal, enclosing_lets: &[(PerceusLocal, &PerceusExpr)]) -> bool {
  let expr = resolve_site_let_expr(expr, enclosing_lets);
  if match_i32_modular_wrap_if(expr).is_some() {
    return true;
  }
  if let Some((proc, args)) = classify_numeric_binop(expr) {
    return match proc {
      CalcitProc::BitAnd
      | CalcitProc::BitOr
      | CalcitProc::BitXor
      | CalcitProc::BitShl
      | CalcitProc::BitShr
      | CalcitProc::BitUshr
      | CalcitProc::BitImul => args.len() == 2,
      CalcitProc::BitNot => args.len() == 1,
      _ => false,
    };
  }
  match &expr.kind {
    PerceusExprKind::If {
      then_branch, else_branch, ..
    } => {
      let then_r = resolve_site_let_expr(then_branch, enclosing_lets);
      let else_r = resolve_site_let_expr(else_branch, enclosing_lets);
      (is_unchanged_param(then_r, param) || is_bitwise_result_expr(then_r, param, enclosing_lets))
        && (is_unchanged_param(else_r, param) || is_bitwise_result_expr(else_r, param, enclosing_lets))
    }
    PerceusExprKind::Do(items) => items.last().is_some_and(|last| is_bitwise_result_expr(last, param, enclosing_lets)),
    PerceusExprKind::Let { body, .. } => body.last().is_some_and(|last| is_bitwise_result_expr(last, param, enclosing_lets)),
    _ => false,
  }
}

fn resolve_site_let_expr<'a>(mut expr: &'a PerceusExpr, enclosing_lets: &[(PerceusLocal, &'a PerceusExpr)]) -> &'a PerceusExpr {
  for _ in 0..=enclosing_lets.len() {
    let PerceusExprKind::Local { sym, idx } = &expr.kind else {
      break;
    };
    let target = PerceusLocal::new(sym.clone(), *idx);
    if let Some((_, init)) = enclosing_lets.iter().rev().find(|(l, _)| *l == target) {
      expr = *init;
    } else {
      break;
    }
  }
  expr
}

fn count_perceus_expr_nodes(expr: &PerceusExpr) -> usize {
  1 + match &expr.kind {
    PerceusExprKind::Literal(_)
    | PerceusExprKind::Local { .. }
    | PerceusExprKind::GlobalRef { .. }
    | PerceusExprKind::TypeValue(_)
    | PerceusExprKind::Opaque(_) => 0,
    PerceusExprKind::Dup { body, .. } | PerceusExprKind::Drop { body, .. } | PerceusExprKind::DropReuse { body, .. } => {
      count_perceus_expr_nodes(body)
    }
    PerceusExprKind::ReuseAlloc { kind, .. } => match kind {
      ReuseAllocKind::StructUpdate { updates } => updates.iter().map(|u| count_perceus_expr_nodes(&u.value)).sum(),
      ReuseAllocKind::StructConstruct { fields, .. } => fields.iter().map(|(_, v)| count_perceus_expr_nodes(v)).sum(),
      ReuseAllocKind::EnumConstruct { payloads, .. } => payloads.iter().map(count_perceus_expr_nodes).sum(),
    },
    PerceusExprKind::Let { init, body, .. } => {
      count_perceus_expr_nodes(init) + body.iter().map(count_perceus_expr_nodes).sum::<usize>()
    }
    PerceusExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => count_perceus_expr_nodes(cond) + count_perceus_expr_nodes(then_branch) + count_perceus_expr_nodes(else_branch),
    PerceusExprKind::Do(xs)
    | PerceusExprKind::Recur(xs)
    | PerceusExprKind::CallDirect { args: xs, .. }
    | PerceusExprKind::CallProc { args: xs, .. }
    | PerceusExprKind::ListLiteral { elements: xs, .. }
    | PerceusExprKind::SetLiteral { elements: xs, .. }
    | PerceusExprKind::EnumConstruct { payloads: xs, .. } => xs.iter().map(count_perceus_expr_nodes).sum(),
    PerceusExprKind::CallDynamic { callee, args } => {
      count_perceus_expr_nodes(callee) + args.iter().map(count_perceus_expr_nodes).sum::<usize>()
    }
    PerceusExprKind::CallMethod { receiver, args, .. } => {
      count_perceus_expr_nodes(receiver) + args.iter().map(count_perceus_expr_nodes).sum::<usize>()
    }
    PerceusExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      count_perceus_expr_nodes(trait_ref)
        + count_perceus_expr_nodes(receiver)
        + args.iter().map(count_perceus_expr_nodes).sum::<usize>()
    }
    PerceusExprKind::StructConstruct { fields, .. } => fields.iter().map(|(_, v)| count_perceus_expr_nodes(v)).sum(),
    PerceusExprKind::StructFieldGet { target, .. }
    | PerceusExprKind::DynBox { value: target, .. }
    | PerceusExprKind::AnyBox { value: target, .. }
    | PerceusExprKind::AnyDowncast { boxed: target, .. } => count_perceus_expr_nodes(target),
    PerceusExprKind::StructFieldUpdate { target, updates } => {
      count_perceus_expr_nodes(target) + updates.iter().map(|u| count_perceus_expr_nodes(&u.value)).sum::<usize>()
    }
    PerceusExprKind::MapLiteral { entries, .. } => entries
      .iter()
      .map(|(k, v)| count_perceus_expr_nodes(k) + count_perceus_expr_nodes(v))
      .sum(),
    PerceusExprKind::Match { scrutinee, arms, .. } => {
      count_perceus_expr_nodes(scrutinee) + arms.iter().map(|a| count_perceus_expr_nodes(&a.body)).sum::<usize>()
    }
    PerceusExprKind::Lambda { func, .. } => func.body.iter().map(count_perceus_expr_nodes).sum(),
    PerceusExprKind::ResetRef { target, value } => count_perceus_expr_nodes(target) + count_perceus_expr_nodes(value),
  }
}

/// Conservatively proves that a tail-recursive function's `Number` parameters (either all
/// scalar parameters, or self-contained invariant/induction/modulo-bounded `Number` parameters
/// in compact mixed scalar+heap loops) stay exact integers within IEEE-754 safe integer bounds
/// (`<= 2^53 - 1`, free of `-0.0`) whenever entry arguments satisfy `|arg| <= 2^25 - 1`.
///
/// Returns the parameter indices and proven magnitude bounds to promote to `NativeNumericKind::I64S`
/// on the guarded fast path (with automatic fallback to the generic `f64` loop otherwise).
pub(super) fn analyze_bounded_i64_recur_fn(perceus_fn: &PerceusFn) -> Option<BoundedI64LoopPlan> {
  if perceus_fn.rest_param.is_some() || perceus_fn.body.is_empty() {
    return None;
  }
  let all_scalar_sig = classify_ownership(perceus_fn.return_ty.as_ref()).is_scalar()
    && perceus_fn.params.iter().all(|p| classify_ownership(p.ty.as_ref()).is_scalar());
  let mut num_param_indices = Vec::new();
  let mut param_set = HashSet::with_capacity(perceus_fn.params.len());
  for (i, p) in perceus_fn.params.iter().enumerate() {
    if is_number_ty(p.ty.as_ref()) {
      num_param_indices.push(i);
    }
    param_set.insert(p.local());
  }
  if num_param_indices.is_empty() {
    return None;
  }
  if perceus_fn.body.iter().any(|e| expr_shadows_any_param(e, &param_set)) {
    return None;
  }

  // First pass: collect raw recur argument lists to identify invariant `Number` parameters.
  let empty_invariants: HashMap<PerceusLocal, usize> = HashMap::new();
  let mut raw_sites = Vec::new();
  let mut scratch_guards = Vec::new();
  let mut scratch_eq_guards = Vec::new();
  let mut scratch_lets = Vec::new();
  for item in &perceus_fn.body {
    collect_recur_sites(
      item,
      &empty_invariants,
      &mut scratch_guards,
      &mut scratch_eq_guards,
      &mut scratch_lets,
      &mut raw_sites,
    );
  }
  if raw_sites.is_empty() || raw_sites.iter().any(|s| s.args.len() != perceus_fn.params.len()) {
    return None;
  }

  let mut invariant_params: HashMap<PerceusLocal, usize> = HashMap::new();
  for &k in &num_param_indices {
    let p_local = perceus_fn.params[k].local();
    if raw_sites
      .iter()
      .all(|s| is_unchanged_param(resolve_site_let_expr(&s.args[k], &s.enclosing_lets), &p_local))
    {
      invariant_params.insert(p_local, k);
    }
  }

  // Second pass: collect recur sites with branch comparison/equality guards against invariant params or bounded constants.
  let mut sites = Vec::new();
  scratch_guards.clear();
  scratch_eq_guards.clear();
  scratch_lets.clear();
  for item in &perceus_fn.body {
    collect_recur_sites(
      item,
      &invariant_params,
      &mut scratch_guards,
      &mut scratch_eq_guards,
      &mut scratch_lets,
      &mut sites,
    );
  }

  // Pass 2a: bound invariant, modulo-bounded, and guard-stepped induction `Number` parameters,
  // and deduce maximum total loop iterations from a strictly progressing (`step >= 1`) stepped parameter.
  let mut param_bounds: HashMap<PerceusLocal, u128> = HashMap::new();
  let mut self_contained_indices: Vec<usize> = Vec::new();
  let mut entry_order_checks: Vec<(usize, bool, EqualityGuardLimit)> = Vec::new();
  let mut has_active_self_contained = false;
  let mut accum_indices: Vec<usize> = Vec::new();
  let mut min_max_iters: Option<u128> = None;

  for &k in &num_param_indices {
    let p_local = perceus_fn.params[k].local();
    if invariant_params.contains_key(&p_local) {
      param_bounds.insert(p_local, I64_FAST_LOOP_ENTRY_BOUND);
      self_contained_indices.push(k);
      continue;
    }
    // Modulo-bounded parameter: every recur site passes `(.rem expr M)` with `|M| <= MAX_SAFE`.
    let mut mod_bound: Option<u128> = Some(I64_FAST_LOOP_ENTRY_BOUND);
    for site in &sites {
      let resolved = resolve_site_let_expr(&site.args[k], &site.enclosing_lets);
      if is_unchanged_param(resolved, &p_local) {
        continue;
      }
      if let Some((_, m)) = extract_rem_const_modulus(resolved)
        && m <= I64_FAST_LOOP_MAX_SAFE
      {
        if let Some(cur) = mod_bound {
          mod_bound = Some(cur.max(m.saturating_sub(1)));
        }
      } else {
        mod_bound = None;
        break;
      }
    }
    if let Some(mb) = mod_bound {
      param_bounds.insert(p_local, mb);
      self_contained_indices.push(k);
      has_active_self_contained = true;
      continue;
    }

    // Guard-stepped induction parameter: monotonic `p ± step` (`1 <= step <= MAX_STEP`) or positive
    // invariant-parameter step `p + inv_param` (`inv_param >= 1` checked at loop entry) across all
    // recur sites, guarded in the step direction by `<` / `<=` (or `>` / `>=`) against an invariant
    // parameter or bounded constant (`<= B_ENTRY`), OR unit-stepped (`step == 1`) with an equality-stop
    // guard `p != limit` paired with a loop-entry ordering check (`p <= limit` or `p >= limit`).
    let mut dir: Option<bool> = None;
    let mut min_nonzero_step: Option<u128> = None;
    let mut max_step: u128 = 0;
    let mut pos_inv_indices: Vec<usize> = Vec::new();
    let mut all_step_ok = true;
    let mut all_ineq_guarded = true;
    let mut common_eq_limits: Option<Vec<EqualityGuardLimit>> = None;
    for site in &sites {
      let resolved = resolve_site_let_expr(&site.args[k], &site.enclosing_lets);
      let Some(step_info) = match_param_linear_step(resolved, &p_local, &invariant_params) else {
        all_step_ok = false;
        break;
      };
      if let Some(is_inc) = step_info.dir {
        if let Some(prev_dir) = dir
          && prev_dir != is_inc
        {
          all_step_ok = false;
          break;
        }
        dir = Some(is_inc);
        max_step = max_step.max(step_info.max_step);
        min_nonzero_step = Some(min_nonzero_step.map_or(step_info.min_step, |s| s.min(step_info.min_step)));
        for inv_idx in step_info.pos_inv_indices {
          if !pos_inv_indices.contains(&inv_idx) {
            pos_inv_indices.push(inv_idx);
          }
        }
        let ineq_guarded = site.guards.iter().any(|g| g.limit_ok && g.param == p_local && g.is_inc == is_inc);
        if !ineq_guarded {
          all_ineq_guarded = false;
        }
        let site_eq_limits: Vec<EqualityGuardLimit> = site.eq_guards.iter().filter(|g| g.param == p_local).map(|g| g.limit).collect();
        common_eq_limits = Some(match common_eq_limits {
          None => site_eq_limits,
          Some(prev) => prev.into_iter().filter(|l| site_eq_limits.contains(l)).collect(),
        });
      } else {
        min_nonzero_step = Some(0);
      }
    }
    if all_step_ok
      && let Some(is_inc) = dir
      && max_step > 0
    {
      if all_ineq_guarded {
        param_bounds.insert(p_local, I64_FAST_LOOP_ENTRY_BOUND + max_step);
        self_contained_indices.push(k);
        has_active_self_contained = true;
        for inv_idx in pos_inv_indices {
          let check = (inv_idx, false, EqualityGuardLimit::Const(1));
          if !entry_order_checks.contains(&check) {
            entry_order_checks.push(check);
          }
        }
        if let Some(min_s) = min_nonzero_step
          && min_s >= 1
        {
          // Initial `|p| <= B_ENTRY`, terminal limit `<= B_ENTRY`, so total iterations `<= 2 * B_ENTRY + 1`.
          let max_iters = (2 * I64_FAST_LOOP_ENTRY_BOUND + 1) / min_s + 1;
          min_max_iters = Some(min_max_iters.map_or(max_iters, |cur| cur.min(max_iters)));
        }
        continue;
      } else if pos_inv_indices.is_empty()
        && max_step == 1
        && let Some(eq_limit) = common_eq_limits.and_then(|ls| ls.into_iter().next())
      {
        param_bounds.insert(p_local, I64_FAST_LOOP_ENTRY_BOUND);
        self_contained_indices.push(k);
        has_active_self_contained = true;
        entry_order_checks.push((k, is_inc, eq_limit));
        if let Some(min_s) = min_nonzero_step
          && min_s >= 1
        {
          let max_iters = (2 * I64_FAST_LOOP_ENTRY_BOUND + 1) / min_s + 1;
          min_max_iters = Some(min_max_iters.map_or(max_iters, |cur| cur.min(max_iters)));
        }
        continue;
      }
    }

    accum_indices.push(k);
  }

  // Pass 2b: self-contained bitwise-bounded parameters whose changed recur sites all resolve
  // to `Bit*` expressions with bounded operands (fixed-point so cross-referencing bitwise state
  // parameters can be promoted together while rejecting any candidate depending on an unproven value).
  let mut bit_candidates: Vec<usize> = Vec::new();
  let mut next_accum_indices: Vec<usize> = Vec::new();
  for &k in &accum_indices {
    let p_local = perceus_fn.params[k].local();
    let all_bit_shape = sites.iter().all(|site| {
      let resolved = resolve_site_let_expr(&site.args[k], &site.enclosing_lets);
      is_unchanged_param(resolved, &p_local) || is_bitwise_result_expr(resolved, &p_local, &site.enclosing_lets)
    });
    if all_bit_shape {
      bit_candidates.push(k);
    } else {
      next_accum_indices.push(k);
    }
  }
  loop {
    let mut trial_bounds = param_bounds.clone();
    for &k in &bit_candidates {
      trial_bounds.insert(perceus_fn.params[k].local(), u32::MAX as u128);
    }
    let mut kept = Vec::with_capacity(bit_candidates.len());
    let mut dropped_any = false;
    for &k in &bit_candidates {
      let p_local = perceus_fn.params[k].local();
      let all_bounded = sites.iter().all(|site| {
        let resolved = resolve_site_let_expr(&site.args[k], &site.enclosing_lets);
        if is_unchanged_param(resolved, &p_local) {
          return true;
        }
        let mut site_bounds = trial_bounds.clone();
        for (let_local, let_init) in &site.enclosing_lets {
          if is_number_ty(let_init.ty.as_ref())
            && let Some(lb) = prove_expr_bound(let_init, &mut site_bounds)
          {
            site_bounds.insert(let_local.clone(), lb);
          }
        }
        prove_expr_bound(&site.args[k], &mut site_bounds).is_some_and(|b| b <= u32::MAX as u128)
      });
      if all_bounded {
        kept.push(k);
      } else {
        next_accum_indices.push(k);
        dropped_any = true;
      }
    }
    bit_candidates = kept;
    if !dropped_any {
      break;
    }
  }
  for k in bit_candidates {
    let p_local = perceus_fn.params[k].local();
    param_bounds.insert(p_local, u32::MAX as u128);
    self_contained_indices.push(k);
    has_active_self_contained = true;
  }
  accum_indices = next_accum_indices;

  // Full scalar fast-loop path when all parameters & body expressions are provably safe integers.
  if all_scalar_sig {
    let full_ok = (|| -> Option<Vec<(usize, u128)>> {
      let mut full_bounds = param_bounds.clone();
      if !accum_indices.is_empty() {
        let max_iters = min_max_iters?;
        for &k in &accum_indices {
          let acc_local = perceus_fn.params[k].local();
          let mut max_delta: u128 = 0;
          for site in &sites {
            let mut site_bounds = full_bounds.clone();
            for (let_local, let_init) in &site.enclosing_lets {
              if is_number_ty(let_init.ty.as_ref()) {
                let lb = prove_expr_bound(let_init, &mut site_bounds)?;
                site_bounds.insert(let_local.clone(), lb);
              } else {
                prove_bool_or_scalar_expr(let_init, &mut site_bounds)?;
              }
            }
            let resolved = resolve_site_let_expr(&site.args[k], &site.enclosing_lets);
            let d = match_accum_delta_bound(resolved, &acc_local, &mut site_bounds)?;
            max_delta = max_delta.max(d);
          }
          let total_acc_bound = I64_FAST_LOOP_ENTRY_BOUND.checked_add(max_iters.checked_mul(max_delta)?)?;
          if total_acc_bound > I64_FAST_LOOP_MAX_SAFE {
            return None;
          }
          full_bounds.insert(acc_local, total_acc_bound);
        }
      }
      for item in &perceus_fn.body[..perceus_fn.body.len() - 1] {
        prove_bool_or_scalar_expr(item, &mut full_bounds)?;
      }
      verify_body_in_bounds(&perceus_fn.body[perceus_fn.body.len() - 1], &mut full_bounds)?;
      let promoted = num_param_indices
        .iter()
        .map(|&k| {
          let b = full_bounds
            .get(&perceus_fn.params[k].local())
            .copied()
            .unwrap_or(I64_FAST_LOOP_MAX_SAFE);
          (k, b)
        })
        .collect();
      Some(promoted)
    })();
    if let Some(promoted_params) = full_ok {
      return Some(BoundedI64LoopPlan {
        promoted_params,
        entry_order_checks,
      });
    }
  }

  // Mixed scalar+heap (or partially-bounded) compact loop path: promote only self-contained
  // invariant, guard-stepped, and constant-modulo-bounded `Number` parameters.
  if has_active_self_contained && perceus_fn.body.iter().map(count_perceus_expr_nodes).sum::<usize>() <= MIXED_I64_LOOP_MAX_NODES {
    let promoted_params = self_contained_indices
      .into_iter()
      .map(|k| {
        let b = param_bounds
          .get(&perceus_fn.params[k].local())
          .copied()
          .unwrap_or(I64_FAST_LOOP_ENTRY_BOUND);
        (k, b)
      })
      .collect();
    return Some(BoundedI64LoopPlan {
      promoted_params,
      entry_order_checks,
    });
  }

  None
}

// ---------------------------------------------------------------------------
// Module-Wide Function Return Safe-Integer Bound Summary
// ---------------------------------------------------------------------------

fn static_proc_safe_int_bound(
  proc: CalcitProc,
  args: &[PerceusExpr],
  eff: &CalcitTypeAnnotation,
  local_bounds: &mut HashMap<PerceusLocal, Vec<Option<(u128, bool)>>>,
  known_fns: &HashMap<(String, String), (u128, bool)>,
) -> Option<(u128, bool)> {
  match proc {
    CalcitProc::NativeNumberRem if args.len() == 2 => {
      let bound = if let Some(m) = exact_non_neg_zero_int_lit(&args[1])
        && m != 0
      {
        (m.unsigned_abs() as u128).saturating_sub(1).min(SAFE_INT_MAX_U128)
      } else if let Some((mb, _)) = static_expr_safe_int_bound(&args[1], local_bounds, known_fns) {
        mb.saturating_sub(1)
      } else {
        SAFE_INT_MAX_U128 - 1
      };
      Some((bound, true))
    }
    CalcitProc::NativeAdd if args.len() == 2 => {
      let (ba, nza) = static_expr_safe_int_bound(&args[0], local_bounds, known_fns)?;
      let (bb, nzb) = static_expr_safe_int_bound(&args[1], local_bounds, known_fns)?;
      let sum = ba.checked_add(bb)?;
      (sum <= SAFE_INT_MAX_U128).then_some((sum, nza || nzb))
    }
    CalcitProc::NativeMinus if args.len() == 1 => {
      let (ba, _) = static_expr_safe_int_bound(&args[0], local_bounds, known_fns)?;
      Some((ba, false))
    }
    CalcitProc::NativeMinus if args.len() == 2 => {
      let (ba, nza) = static_expr_safe_int_bound(&args[0], local_bounds, known_fns)?;
      let (bb, _) = static_expr_safe_int_bound(&args[1], local_bounds, known_fns)?;
      let sum = ba.checked_add(bb)?;
      (sum <= SAFE_INT_MAX_U128).then_some((sum, nza))
    }
    CalcitProc::NativeMultiply if args.len() == 2 => {
      let (ba, nza) = static_expr_safe_int_bound(&args[0], local_bounds, known_fns)?;
      let (bb, nzb) = static_expr_safe_int_bound(&args[1], local_bounds, known_fns)?;
      let prod = ba.checked_mul(bb)?;
      let pos_a = exact_non_neg_zero_int_lit(&args[0]).is_some_and(|v| v > 0);
      let pos_b = exact_non_neg_zero_int_lit(&args[1]).is_some_and(|v| v > 0);
      (prod <= SAFE_INT_MAX_U128).then_some((prod, (nza && pos_b) || (nzb && pos_a)))
    }
    CalcitProc::BitAnd
    | CalcitProc::BitOr
    | CalcitProc::BitXor
    | CalcitProc::BitShl
    | CalcitProc::BitShr
    | CalcitProc::BitImul
    | CalcitProc::BitNot => Some((2_147_483_648, true)),
    CalcitProc::BitUshr => Some((u32::MAX as u128, true)),
    CalcitProc::NativeListCount
    | CalcitProc::NativeMapCount
    | CalcitProc::NativeSetCount
    | CalcitProc::NativeStrCount
    | CalcitProc::NativeStrUtf8ByteCount => Some((i32::MAX as u128, true)),
    _ => safe_int_bound_from_type(eff),
  }
}

fn static_expr_safe_int_bound(
  expr: &PerceusExpr,
  local_bounds: &mut HashMap<PerceusLocal, Vec<Option<(u128, bool)>>>,
  known_fns: &HashMap<(String, String), (u128, bool)>,
) -> Option<(u128, bool)> {
  let eff = unwrap_schema_alias(expr.ty.as_ref()).unwrap_or_else(|| expr.ty.clone());
  match &expr.kind {
    PerceusExprKind::Dup { body, .. } | PerceusExprKind::Drop { body, .. } | PerceusExprKind::DropReuse { body, .. } => {
      static_expr_safe_int_bound(body, local_bounds, known_fns)
    }
    PerceusExprKind::Literal(TypedLiteral::Number(n)) => {
      if !n.is_finite() || n.fract() != 0.0 || n.abs() > (SAFE_INT_MAX_U128 as f64) {
        return None;
      }
      let nz = !(*n == 0.0 && n.is_sign_negative());
      Some(((n.abs() as i64) as u128, nz))
    }
    PerceusExprKind::Local { sym, idx } => {
      let local = PerceusLocal::new(sym.clone(), *idx);
      local_bounds
        .get(&local)
        .and_then(|s| s.last().copied())
        .flatten()
        .or_else(|| safe_int_bound_from_type(eff.as_ref()))
    }
    PerceusExprKind::CallMethod { receiver, method, args } => {
      let clean = method.trim_start_matches('.').trim_start_matches(':');
      let recv_eff = unwrap_schema_alias(receiver.ty.as_ref()).unwrap_or_else(|| receiver.ty.clone());
      if matches!(recv_eff.as_ref(), CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_)) {
        match clean {
          "rem" if args.len() == 1 => {
            let bound = if let Some(m) = exact_non_neg_zero_int_lit(&args[0])
              && m != 0
            {
              (m.unsigned_abs() as u128).saturating_sub(1).min(SAFE_INT_MAX_U128)
            } else if let Some((mb, _)) = static_expr_safe_int_bound(&args[0], local_bounds, known_fns) {
              mb.saturating_sub(1)
            } else {
              SAFE_INT_MAX_U128 - 1
            };
            return Some((bound, true));
          }
          "abs" if args.is_empty() => {
            let (ba, _) = static_expr_safe_int_bound(receiver, local_bounds, known_fns)?;
            return Some((ba, true));
          }
          "empty" if args.is_empty() => return Some((0, true)),
          _ => {}
        }
      } else if args.is_empty() && matches!(clean, "len" | "count" | "utf8-byte-count" | "byte-length") {
        return Some((i32::MAX as u128, true));
      }
      safe_int_bound_from_type(eff.as_ref())
    }
    PerceusExprKind::CallProc { proc, args } => static_proc_safe_int_bound(*proc, args, eff.as_ref(), local_bounds, known_fns),
    PerceusExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } if callee_ns.as_ref() == "calcit.core" => {
      if callee_def.as_ref() == "&assert-numeric" && args.len() == 1 {
        return safe_int_bound_from_type(eff.as_ref());
      }
      if let Ok(proc) = callee_def.parse::<CalcitProc>() {
        return static_proc_safe_int_bound(proc, args, eff.as_ref(), local_bounds, known_fns);
      }
      match CoreCallIntrinsic::from_name(callee_def.as_ref()) {
        Some(CoreCallIntrinsic::Sub) if args.len() == 1 => {
          let (ba, _) = static_expr_safe_int_bound(&args[0], local_bounds, known_fns)?;
          Some((ba, false))
        }
        Some(CoreCallIntrinsic::Abs) if args.len() == 1 => {
          let (ba, _) = static_expr_safe_int_bound(&args[0], local_bounds, known_fns)?;
          Some((ba, true))
        }
        _ => known_fns
          .get(&(callee_ns.to_string(), callee_def.to_string()))
          .copied()
          .or_else(|| safe_int_bound_from_type(eff.as_ref())),
      }
    }
    PerceusExprKind::CallDirect { callee_ns, callee_def, .. } => known_fns
      .get(&(callee_ns.to_string(), callee_def.to_string()))
      .copied()
      .or_else(|| safe_int_bound_from_type(eff.as_ref())),
    PerceusExprKind::If {
      then_branch, else_branch, ..
    } => {
      let then_never = matches!(then_branch.ty.as_ref(), CalcitTypeAnnotation::Never);
      let else_never = matches!(else_branch.ty.as_ref(), CalcitTypeAnnotation::Never);
      match (then_never, else_never) {
        (true, true) => None,
        (true, false) => static_expr_safe_int_bound(else_branch, local_bounds, known_fns),
        (false, true) => static_expr_safe_int_bound(then_branch, local_bounds, known_fns),
        (false, false) => {
          let (b1, nz1) = static_expr_safe_int_bound(then_branch, local_bounds, known_fns)?;
          let (b2, nz2) = static_expr_safe_int_bound(else_branch, local_bounds, known_fns)?;
          Some((b1.max(b2), nz1 && nz2))
        }
      }
    }
    PerceusExprKind::Match { arms, .. } => {
      let mut combined: Option<(u128, bool)> = None;
      for arm in arms {
        let mut bound_keys = Vec::new();
        if let PerceusMatchPattern::Variant { bindings, .. } = &arm.pattern {
          for b in bindings {
            let key = b.local();
            local_bounds
              .entry(key.clone())
              .or_default()
              .push(safe_int_bound_from_type(b.ty.as_ref()));
            bound_keys.push(key);
          }
        }
        let arm_never = matches!(arm.body.ty.as_ref(), CalcitTypeAnnotation::Never);
        let arm_bound = if arm_never {
          Some(None)
        } else {
          static_expr_safe_int_bound(&arm.body, local_bounds, known_fns).map(Some)
        };
        for key in bound_keys {
          if let Some(s) = local_bounds.get_mut(&key) {
            s.pop();
          }
        }
        match arm_bound {
          None => return None,
          Some(None) => {}
          Some(Some((b, nz))) => {
            combined = Some(match combined {
              None => (b, nz),
              Some((cb, cnz)) => (cb.max(b), cnz && nz),
            });
          }
        }
      }
      combined
    }
    PerceusExprKind::Do(items) => items
      .last()
      .and_then(|last| static_expr_safe_int_bound(last, local_bounds, known_fns)),
    PerceusExprKind::Let { binding, init, body } => {
      let last = body.last()?;
      let init_bound = static_expr_safe_int_bound(init, local_bounds, known_fns);
      let local = binding.local();
      local_bounds.entry(local.clone()).or_default().push(init_bound);
      let res = static_expr_safe_int_bound(last, local_bounds, known_fns);
      if let Some(s) = local_bounds.get_mut(&local) {
        s.pop();
      }
      res
    }
    _ => safe_int_bound_from_type(eff.as_ref()),
  }
}

/// Computes a conservative bottom-up fixed-point summary of functions whose return
/// value is statically proven to be an exact safe integer `|v| <= bound <= 2^53 - 1`.
pub(super) fn compute_fn_return_safe_int_bounds(
  fn_entries: &[(String, String, &PerceusFn)],
) -> HashMap<(String, String), (u128, bool)> {
  let mut known: HashMap<(String, String), (u128, bool)> = HashMap::new();
  for _ in 0..4 {
    let mut next = known.clone();
    let mut changed = false;
    for (ns, def_name, perceus_fn) in fn_entries {
      if matches!(perceus_fn.export_kind, TypedExportKind::WasmImport { .. }) || perceus_fn.body.is_empty() {
        continue;
      }
      if wasm_val_type(perceus_fn.return_ty.as_ref()) != ValType::F64 {
        continue;
      }
      let mut local_bounds: HashMap<PerceusLocal, Vec<Option<(u128, bool)>>> = HashMap::new();
      for p in &perceus_fn.params {
        local_bounds
          .entry(p.local())
          .or_default()
          .push(safe_int_bound_from_type(p.ty.as_ref()));
      }
      if let Some(bound) = static_expr_safe_int_bound(perceus_fn.body.last().unwrap(), &mut local_bounds, &known) {
        let key = (ns.clone(), def_name.clone());
        let improved = match next.get(&key) {
          None => true,
          Some(&(old_b, old_nz)) => bound.0 < old_b || (bound.0 == old_b && bound.1 && !old_nz),
        };
        if improved {
          next.insert(key, bound);
          changed = true;
        }
      }
    }
    known = next;
    if !changed {
      break;
    }
  }
  known
}

// ---------------------------------------------------------------------------
// Companion `$f$i64` Unboxed `i64` Worker for Pure Self-Recursive Scalar Fns
// ---------------------------------------------------------------------------

const I64_REC_ENTRY_BOUND: i64 = 1_000_000;
const I64_REC_MAX_DEC_STEP: i64 = 16;
const I64_REC_MAX_BASE_LO: i64 = 64;
const I64_REC_MAX_DEPTH: u32 = 48;
const I64_REC_MOD_MAX: u128 = 2_147_483_648; // 2^31

#[derive(Clone, Debug)]
pub(super) struct I64RecursiveWorkerPlan {
  /// Inclusive `[min, max]` entry range for each `Number` parameter.
  pub(super) param_ranges: Vec<(i64, i64)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum I64WorkerEqOp {
  Eq,
  Ne,
}

fn classify_i64_worker_eq_binop(expr: &PerceusExpr) -> Option<(I64WorkerEqOp, &PerceusExpr, &PerceusExpr)> {
  if let Some((CalcitProc::Not, args)) = classify_numeric_binop(expr)
    && args.len() == 1
  {
    let (op, a, b) = classify_i64_worker_eq_binop(&args[0])?;
    let flipped = match op {
      I64WorkerEqOp::Eq => I64WorkerEqOp::Ne,
      I64WorkerEqOp::Ne => I64WorkerEqOp::Eq,
    };
    return Some((flipped, a, b));
  }
  match &expr.kind {
    PerceusExprKind::CallProc {
      proc: CalcitProc::NativeEquals,
      args,
    } if args.len() == 2 => Some((I64WorkerEqOp::Eq, &args[0], &args[1])),
    PerceusExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } if callee_ns.as_ref() == "calcit.core" && args.len() == 2 => match callee_def.as_ref() {
      "=" | "&=" => Some((I64WorkerEqOp::Eq, &args[0], &args[1])),
      "not=" | "!=" => Some((I64WorkerEqOp::Ne, &args[0], &args[1])),
      _ => None,
    },
    _ => None,
  }
}

fn is_bool_ty(ty: &CalcitTypeAnnotation) -> bool {
  match unwrap_schema_alias(ty) {
    Some(exp) => matches!(exp.as_ref(), CalcitTypeAnnotation::Bool),
    None => matches!(ty, CalcitTypeAnnotation::Bool),
  }
}

#[derive(Clone, Copy, Debug)]
enum RecBranchGuard {
  /// `param[idx] > k` (i.e. `param[idx] >= k + 1`).
  Gt(usize, i64),
  /// `param[idx] != k`.
  Ne(usize, i64),
}

struct SelfCallSite<'a> {
  args: &'a [PerceusExpr],
  guards: Vec<RecBranchGuard>,
}

fn extract_rec_branch_guards(
  cond: &PerceusExpr,
  truthy: bool,
  param_indices: &HashMap<PerceusLocal, usize>,
  out: &mut Vec<RecBranchGuard>,
) {
  if let Some((CalcitProc::Not, args)) = classify_numeric_binop(cond)
    && args.len() == 1
  {
    extract_rec_branch_guards(&args[0], !truthy, param_indices, out);
    return;
  }
  if let Some((op, lhs, rhs)) = classify_cmp_binop(cond) {
    let eff_op = if truthy {
      op
    } else {
      match op {
        NativeCmpOp::Lt => NativeCmpOp::Ge,
        NativeCmpOp::Le => NativeCmpOp::Gt,
        NativeCmpOp::Gt => NativeCmpOp::Le,
        NativeCmpOp::Ge => NativeCmpOp::Lt,
      }
    };
    if let PerceusExprKind::Local { sym, idx } = &lhs.kind
      && let Some(&p_idx) = param_indices.get(&PerceusLocal::new(sym.clone(), *idx))
      && let Some(c) = exact_non_neg_zero_int_lit(rhs)
    {
      match eff_op {
        NativeCmpOp::Gt => out.push(RecBranchGuard::Gt(p_idx, c)),
        NativeCmpOp::Ge => out.push(RecBranchGuard::Gt(p_idx, c.saturating_sub(1))),
        _ => {}
      }
    } else if let PerceusExprKind::Local { sym, idx } = &rhs.kind
      && let Some(&p_idx) = param_indices.get(&PerceusLocal::new(sym.clone(), *idx))
      && let Some(c) = exact_non_neg_zero_int_lit(lhs)
    {
      match eff_op {
        NativeCmpOp::Lt => out.push(RecBranchGuard::Gt(p_idx, c)),
        NativeCmpOp::Le => out.push(RecBranchGuard::Gt(p_idx, c.saturating_sub(1))),
        _ => {}
      }
    }
    return;
  }
  if let Some((op, lhs, rhs)) = classify_i64_worker_eq_binop(cond) {
    let is_ne = match (op, truthy) {
      (I64WorkerEqOp::Eq, false) | (I64WorkerEqOp::Ne, true) => true,
      (I64WorkerEqOp::Eq, true) | (I64WorkerEqOp::Ne, false) => false,
    };
    if is_ne {
      if let PerceusExprKind::Local { sym, idx } = &lhs.kind
        && let Some(&p_idx) = param_indices.get(&PerceusLocal::new(sym.clone(), *idx))
        && let Some(c) = exact_non_neg_zero_int_lit(rhs)
      {
        out.push(RecBranchGuard::Ne(p_idx, c));
      } else if let PerceusExprKind::Local { sym, idx } = &rhs.kind
        && let Some(&p_idx) = param_indices.get(&PerceusLocal::new(sym.clone(), *idx))
        && let Some(c) = exact_non_neg_zero_int_lit(lhs)
      {
        out.push(RecBranchGuard::Ne(p_idx, c));
      }
    }
  }
}

/// Verifies that `expr` uses only pure `i64`/`bool` operations supported by the
/// companion `$f$i64` worker, collecting all direct self-recursive call sites.
#[allow(clippy::too_many_arguments)]
fn validate_i64_worker_expr<'a>(
  expr: &'a PerceusExpr,
  expect_bool: bool,
  ns: &str,
  def_name: &str,
  param_count: usize,
  param_indices: &HashMap<PerceusLocal, usize>,
  locals: &mut HashMap<PerceusLocal, Vec<bool>>, // true = i64, false = bool
  guards: &mut Vec<RecBranchGuard>,
  sites: &mut Vec<SelfCallSite<'a>>,
) -> bool {
  if expect_bool {
    match &expr.kind {
      PerceusExprKind::Literal(TypedLiteral::Bool(_)) => true,
      PerceusExprKind::Local { sym, idx } => locals
        .get(&PerceusLocal::new(sym.clone(), *idx))
        .and_then(|s| s.last().copied())
        .is_some_and(|is_num| !is_num),
      PerceusExprKind::If {
        cond,
        then_branch,
        else_branch,
      } => {
        if !validate_i64_worker_expr(cond, true, ns, def_name, param_count, param_indices, locals, guards, sites) {
          return false;
        }
        let saved = guards.len();
        extract_rec_branch_guards(cond, true, param_indices, guards);
        let ok_then = validate_i64_worker_expr(then_branch, true, ns, def_name, param_count, param_indices, locals, guards, sites);
        guards.truncate(saved);
        if !ok_then {
          return false;
        }
        extract_rec_branch_guards(cond, false, param_indices, guards);
        let ok_else = validate_i64_worker_expr(else_branch, true, ns, def_name, param_count, param_indices, locals, guards, sites);
        guards.truncate(saved);
        ok_else
      }
      PerceusExprKind::Do(items) if !items.is_empty() => {
        for item in &items[..items.len() - 1] {
          let item_bool = is_bool_ty(item.ty.as_ref());
          if !validate_i64_worker_expr(item, item_bool, ns, def_name, param_count, param_indices, locals, guards, sites) {
            return false;
          }
        }
        validate_i64_worker_expr(
          items.last().unwrap(),
          true,
          ns,
          def_name,
          param_count,
          param_indices,
          locals,
          guards,
          sites,
        )
      }
      PerceusExprKind::Let { binding, init, body } if !body.is_empty() => {
        let init_bool = is_bool_ty(binding.ty.as_ref()) || is_bool_ty(init.ty.as_ref());
        if !init_bool && !is_number_ty(binding.ty.as_ref()) && !is_number_ty(init.ty.as_ref()) {
          return false;
        }
        if !validate_i64_worker_expr(init, init_bool, ns, def_name, param_count, param_indices, locals, guards, sites) {
          return false;
        }
        let local = binding.local();
        locals.entry(local.clone()).or_default().push(!init_bool);
        let mut ok = true;
        for item in &body[..body.len() - 1] {
          let item_bool = is_bool_ty(item.ty.as_ref());
          if !validate_i64_worker_expr(item, item_bool, ns, def_name, param_count, param_indices, locals, guards, sites) {
            ok = false;
            break;
          }
        }
        if ok {
          ok = validate_i64_worker_expr(
            body.last().unwrap(),
            true,
            ns,
            def_name,
            param_count,
            param_indices,
            locals,
            guards,
            sites,
          );
        }
        if let Some(s) = locals.get_mut(&local) {
          s.pop();
        }
        ok
      }
      _ => {
        if let Some((CalcitProc::Not, args)) = classify_numeric_binop(expr)
          && args.len() == 1
        {
          return validate_i64_worker_expr(&args[0], true, ns, def_name, param_count, param_indices, locals, guards, sites);
        }
        if let Some((_, lhs, rhs)) = classify_cmp_binop(expr) {
          return validate_i64_worker_expr(lhs, false, ns, def_name, param_count, param_indices, locals, guards, sites)
            && validate_i64_worker_expr(rhs, false, ns, def_name, param_count, param_indices, locals, guards, sites);
        }
        if let Some((_, lhs, rhs)) = classify_i64_worker_eq_binop(expr) {
          return validate_i64_worker_expr(lhs, false, ns, def_name, param_count, param_indices, locals, guards, sites)
            && validate_i64_worker_expr(rhs, false, ns, def_name, param_count, param_indices, locals, guards, sites);
        }
        false
      }
    }
  } else {
    match &expr.kind {
      PerceusExprKind::Literal(TypedLiteral::Number(_)) => exact_non_neg_zero_int_lit(expr).is_some(),
      PerceusExprKind::Local { sym, idx } => locals
        .get(&PerceusLocal::new(sym.clone(), *idx))
        .and_then(|s| s.last().copied())
        .is_some_and(|is_num| is_num),
      PerceusExprKind::If {
        cond,
        then_branch,
        else_branch,
      } => {
        if !validate_i64_worker_expr(cond, true, ns, def_name, param_count, param_indices, locals, guards, sites) {
          return false;
        }
        let saved = guards.len();
        extract_rec_branch_guards(cond, true, param_indices, guards);
        let ok_then = validate_i64_worker_expr(then_branch, false, ns, def_name, param_count, param_indices, locals, guards, sites);
        guards.truncate(saved);
        if !ok_then {
          return false;
        }
        extract_rec_branch_guards(cond, false, param_indices, guards);
        let ok_else = validate_i64_worker_expr(else_branch, false, ns, def_name, param_count, param_indices, locals, guards, sites);
        guards.truncate(saved);
        ok_else
      }
      PerceusExprKind::Do(items) if !items.is_empty() => {
        for item in &items[..items.len() - 1] {
          let item_bool = is_bool_ty(item.ty.as_ref());
          if !validate_i64_worker_expr(item, item_bool, ns, def_name, param_count, param_indices, locals, guards, sites) {
            return false;
          }
        }
        validate_i64_worker_expr(
          items.last().unwrap(),
          false,
          ns,
          def_name,
          param_count,
          param_indices,
          locals,
          guards,
          sites,
        )
      }
      PerceusExprKind::Let { binding, init, body } if !body.is_empty() => {
        let init_bool = is_bool_ty(binding.ty.as_ref()) || is_bool_ty(init.ty.as_ref());
        if !init_bool && !is_number_ty(binding.ty.as_ref()) && !is_number_ty(init.ty.as_ref()) {
          return false;
        }
        if !validate_i64_worker_expr(init, init_bool, ns, def_name, param_count, param_indices, locals, guards, sites) {
          return false;
        }
        let local = binding.local();
        locals.entry(local.clone()).or_default().push(!init_bool);
        let mut ok = true;
        for item in &body[..body.len() - 1] {
          let item_bool = is_bool_ty(item.ty.as_ref());
          if !validate_i64_worker_expr(item, item_bool, ns, def_name, param_count, param_indices, locals, guards, sites) {
            ok = false;
            break;
          }
        }
        if ok {
          ok = validate_i64_worker_expr(
            body.last().unwrap(),
            false,
            ns,
            def_name,
            param_count,
            param_indices,
            locals,
            guards,
            sites,
          );
        }
        if let Some(s) = locals.get_mut(&local) {
          s.pop();
        }
        ok
      }
      PerceusExprKind::CallDirect {
        callee_ns,
        callee_def,
        args,
      } if callee_ns.as_ref() == ns && callee_def.as_ref() == def_name && args.len() == param_count => {
        for arg in args {
          if !validate_i64_worker_expr(arg, false, ns, def_name, param_count, param_indices, locals, guards, sites) {
            return false;
          }
        }
        sites.push(SelfCallSite {
          args: args.as_slice(),
          guards: guards.clone(),
        });
        true
      }
      PerceusExprKind::CallMethod { receiver, method, args } => {
        let clean = method.trim_start_matches('.').trim_start_matches(':');
        match clean {
          "rem" if args.len() == 1 && exact_non_neg_zero_int_lit(&args[0]).is_some_and(|m| m != 0) => {
            validate_i64_worker_expr(receiver, false, ns, def_name, param_count, param_indices, locals, guards, sites)
          }
          "abs" if args.is_empty() => {
            validate_i64_worker_expr(receiver, false, ns, def_name, param_count, param_indices, locals, guards, sites)
          }
          _ => false,
        }
      }
      _ => {
        if let Some((a, _)) = extract_rem_const_modulus(expr) {
          return validate_i64_worker_expr(a, false, ns, def_name, param_count, param_indices, locals, guards, sites);
        }
        if let Some((_, lhs, rhs)) = classify_add_or_sub_binop(expr) {
          return validate_i64_worker_expr(lhs, false, ns, def_name, param_count, param_indices, locals, guards, sites)
            && validate_i64_worker_expr(rhs, false, ns, def_name, param_count, param_indices, locals, guards, sites);
        }
        if let Some((proc, args)) = classify_numeric_binop(expr) {
          match proc {
            CalcitProc::NativeMultiply if args.len() == 2 => {
              return validate_i64_worker_expr(&args[0], false, ns, def_name, param_count, param_indices, locals, guards, sites)
                && validate_i64_worker_expr(&args[1], false, ns, def_name, param_count, param_indices, locals, guards, sites);
            }
            CalcitProc::NativeMinus if args.len() == 1 => {
              return validate_i64_worker_expr(&args[0], false, ns, def_name, param_count, param_indices, locals, guards, sites);
            }
            _ => {}
          }
        }
        if let PerceusExprKind::CallDirect {
          callee_ns,
          callee_def,
          args,
        } = &expr.kind
          && callee_ns.as_ref() == "calcit.core"
        {
          match callee_def.as_ref() {
            "*" if args.len() == 2 => {
              return validate_i64_worker_expr(&args[0], false, ns, def_name, param_count, param_indices, locals, guards, sites)
                && validate_i64_worker_expr(&args[1], false, ns, def_name, param_count, param_indices, locals, guards, sites);
            }
            "-" if args.len() == 1 => {
              return validate_i64_worker_expr(&args[0], false, ns, def_name, param_count, param_indices, locals, guards, sites);
            }
            _ if matches!(CoreCallIntrinsic::from_name(callee_def.as_ref()), Some(CoreCallIntrinsic::Abs)) && args.len() == 1 => {
              return validate_i64_worker_expr(&args[0], false, ns, def_name, param_count, param_indices, locals, guards, sites);
            }
            _ => {}
          }
        }
        false
      }
    }
  }
}

/// Checks if `expr` is `param - d` with `1 <= d <= I64_REC_MAX_DEC_STEP`, returning `Some(d)`.
fn match_param_dec_step(expr: &PerceusExpr, param: &PerceusLocal) -> Option<i64> {
  let (is_add, lhs, rhs) = classify_add_or_sub_binop(expr)?;
  if is_add {
    if is_unchanged_param(lhs, param)
      && let Some(c) = exact_non_neg_zero_int_lit(rhs)
      && (-I64_REC_MAX_DEC_STEP..=-1).contains(&c)
    {
      return Some(-c);
    }
    if is_unchanged_param(rhs, param)
      && let Some(c) = exact_non_neg_zero_int_lit(lhs)
      && (-I64_REC_MAX_DEC_STEP..=-1).contains(&c)
    {
      return Some(-c);
    }
    None
  } else if is_unchanged_param(lhs, param)
    && let Some(c) = exact_non_neg_zero_int_lit(rhs)
    && (1..=I64_REC_MAX_DEC_STEP).contains(&c)
  {
    Some(c)
  } else {
    None
  }
}

/// Checks if `expr` is `param` or `param ± c` with `|c| <= I64_REC_MAX_DEC_STEP`, returning `Some(|c|)`.
fn match_param_bounded_step(expr: &PerceusExpr, param: &PerceusLocal) -> Option<i64> {
  if is_unchanged_param(expr, param) {
    return Some(0);
  }
  let (is_add, lhs, rhs) = classify_add_or_sub_binop(expr)?;
  if is_add {
    if is_unchanged_param(lhs, param)
      && let Some(c) = exact_non_neg_zero_int_lit(rhs)
      && c.abs() <= I64_REC_MAX_DEC_STEP
    {
      return Some(c.abs());
    }
    if is_unchanged_param(rhs, param)
      && let Some(c) = exact_non_neg_zero_int_lit(lhs)
      && c.abs() <= I64_REC_MAX_DEC_STEP
    {
      return Some(c.abs());
    }
    None
  } else if is_unchanged_param(lhs, param)
    && let Some(c) = exact_non_neg_zero_int_lit(rhs)
    && c.abs() <= I64_REC_MAX_DEC_STEP
  {
    Some(c.abs())
  } else {
    None
  }
}

/// Mode (a): checks if every return path is bounded by `rem(..., M)` (with `M <= 2^31`)
/// or small literals/params, returning `Some((ret_bound, has_rem))` if so.
fn mod_bounded_return_bound(
  expr: &PerceusExpr,
  ns: &str,
  def_name: &str,
  param_count: usize,
  local_bounds: &mut HashMap<PerceusLocal, Vec<Option<u128>>>,
) -> Option<(u128, bool)> {
  if let Some((_, m)) = extract_rem_const_modulus(expr) {
    return (m <= I64_REC_MOD_MAX).then_some((m.saturating_sub(1), true));
  }
  match &expr.kind {
    PerceusExprKind::Literal(TypedLiteral::Number(_)) => {
      let c = exact_non_neg_zero_int_lit(expr)?;
      let b = c.unsigned_abs() as u128;
      (b <= I64_REC_MOD_MAX).then_some((b, false))
    }
    PerceusExprKind::Local { sym, idx } => {
      let local = PerceusLocal::new(sym.clone(), *idx);
      let b = local_bounds.get(&local).and_then(|s| s.last().copied()).flatten()?;
      (b <= I64_REC_MOD_MAX).then_some((b, false))
    }
    PerceusExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } if callee_ns.as_ref() == ns && callee_def.as_ref() == def_name && args.len() == param_count => Some((0, false)),
    PerceusExprKind::If {
      then_branch, else_branch, ..
    } => {
      let (b1, r1) = mod_bounded_return_bound(then_branch, ns, def_name, param_count, local_bounds)?;
      let (b2, r2) = mod_bounded_return_bound(else_branch, ns, def_name, param_count, local_bounds)?;
      Some((b1.max(b2), r1 || r2))
    }
    PerceusExprKind::Do(items) => mod_bounded_return_bound(items.last()?, ns, def_name, param_count, local_bounds),
    PerceusExprKind::Let { binding, init, body } => {
      let init_b = mod_bounded_return_bound(init, ns, def_name, param_count, local_bounds).map(|(b, _)| b);
      let local = binding.local();
      local_bounds.entry(local.clone()).or_default().push(init_b);
      let res = mod_bounded_return_bound(body.last()?, ns, def_name, param_count, local_bounds);
      if let Some(s) = local_bounds.get_mut(&local) {
        s.pop();
      }
      res
    }
    _ => None,
  }
}

/// Verifies that every intermediate integer expression in `expr` stays within `SAFE_INT_MAX_U128`
/// given parameter bounds and a proven self-call return bound `ret_bound`.
#[allow(clippy::too_many_arguments)]
fn verify_mod_mode_expr_bounds(
  expr: &PerceusExpr,
  expect_bool: bool,
  ns: &str,
  def_name: &str,
  param_count: usize,
  ret_bound: u128,
  local_bounds: &mut HashMap<PerceusLocal, Vec<u128>>,
) -> Option<u128> {
  if expect_bool {
    match &expr.kind {
      PerceusExprKind::Literal(TypedLiteral::Bool(_)) | PerceusExprKind::Local { .. } => return Some(0),
      PerceusExprKind::If {
        cond,
        then_branch,
        else_branch,
      } => {
        verify_mod_mode_expr_bounds(cond, true, ns, def_name, param_count, ret_bound, local_bounds)?;
        verify_mod_mode_expr_bounds(then_branch, true, ns, def_name, param_count, ret_bound, local_bounds)?;
        verify_mod_mode_expr_bounds(else_branch, true, ns, def_name, param_count, ret_bound, local_bounds)?;
        return Some(0);
      }
      PerceusExprKind::Do(items) => {
        for item in items {
          let b = is_bool_ty(item.ty.as_ref());
          verify_mod_mode_expr_bounds(item, b, ns, def_name, param_count, ret_bound, local_bounds)?;
        }
        return Some(0);
      }
      PerceusExprKind::Let { binding, init, body } => {
        let init_bool = is_bool_ty(binding.ty.as_ref()) || is_bool_ty(init.ty.as_ref());
        let ib = verify_mod_mode_expr_bounds(init, init_bool, ns, def_name, param_count, ret_bound, local_bounds)?;
        let local = binding.local();
        local_bounds.entry(local.clone()).or_default().push(ib);
        let mut ok = Some(0);
        for item in body {
          let b = is_bool_ty(item.ty.as_ref());
          if verify_mod_mode_expr_bounds(item, b, ns, def_name, param_count, ret_bound, local_bounds).is_none() {
            ok = None;
            break;
          }
        }
        if let Some(s) = local_bounds.get_mut(&local) {
          s.pop();
        }
        return ok;
      }
      _ => {
        if let Some((CalcitProc::Not, args)) = classify_numeric_binop(expr)
          && args.len() == 1
        {
          return verify_mod_mode_expr_bounds(&args[0], true, ns, def_name, param_count, ret_bound, local_bounds);
        }
        if let Some((_, lhs, rhs)) = classify_cmp_binop(expr) {
          verify_mod_mode_expr_bounds(lhs, false, ns, def_name, param_count, ret_bound, local_bounds)?;
          verify_mod_mode_expr_bounds(rhs, false, ns, def_name, param_count, ret_bound, local_bounds)?;
          return Some(0);
        }
        if let Some((_, lhs, rhs)) = classify_i64_worker_eq_binop(expr) {
          verify_mod_mode_expr_bounds(lhs, false, ns, def_name, param_count, ret_bound, local_bounds)?;
          verify_mod_mode_expr_bounds(rhs, false, ns, def_name, param_count, ret_bound, local_bounds)?;
          return Some(0);
        }
        return None;
      }
    }
  }

  if let Some((a, m)) = extract_rem_const_modulus(expr) {
    verify_mod_mode_expr_bounds(a, false, ns, def_name, param_count, ret_bound, local_bounds)?;
    return Some(m.saturating_sub(1));
  }
  match &expr.kind {
    PerceusExprKind::Literal(TypedLiteral::Number(_)) => Some(exact_non_neg_zero_int_lit(expr)?.unsigned_abs() as u128),
    PerceusExprKind::Local { sym, idx } => local_bounds
      .get(&PerceusLocal::new(sym.clone(), *idx))
      .and_then(|s| s.last().copied()),
    PerceusExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } if callee_ns.as_ref() == ns && callee_def.as_ref() == def_name && args.len() == param_count => {
      for arg in args {
        verify_mod_mode_expr_bounds(arg, false, ns, def_name, param_count, ret_bound, local_bounds)?;
      }
      Some(ret_bound)
    }
    PerceusExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      verify_mod_mode_expr_bounds(cond, true, ns, def_name, param_count, ret_bound, local_bounds)?;
      let b1 = verify_mod_mode_expr_bounds(then_branch, false, ns, def_name, param_count, ret_bound, local_bounds)?;
      let b2 = verify_mod_mode_expr_bounds(else_branch, false, ns, def_name, param_count, ret_bound, local_bounds)?;
      Some(b1.max(b2))
    }
    PerceusExprKind::Do(items) => {
      for item in &items[..items.len() - 1] {
        let b = is_bool_ty(item.ty.as_ref());
        verify_mod_mode_expr_bounds(item, b, ns, def_name, param_count, ret_bound, local_bounds)?;
      }
      verify_mod_mode_expr_bounds(items.last()?, false, ns, def_name, param_count, ret_bound, local_bounds)
    }
    PerceusExprKind::Let { binding, init, body } => {
      let init_bool = is_bool_ty(binding.ty.as_ref()) || is_bool_ty(init.ty.as_ref());
      let ib = verify_mod_mode_expr_bounds(init, init_bool, ns, def_name, param_count, ret_bound, local_bounds)?;
      let local = binding.local();
      local_bounds.entry(local.clone()).or_default().push(ib);
      let mut res = None;
      let mut ok = true;
      for item in &body[..body.len() - 1] {
        let b = is_bool_ty(item.ty.as_ref());
        if verify_mod_mode_expr_bounds(item, b, ns, def_name, param_count, ret_bound, local_bounds).is_none() {
          ok = false;
          break;
        }
      }
      if ok {
        res = verify_mod_mode_expr_bounds(body.last()?, false, ns, def_name, param_count, ret_bound, local_bounds);
      }
      if let Some(s) = local_bounds.get_mut(&local) {
        s.pop();
      }
      res
    }
    PerceusExprKind::CallMethod { receiver, method, args } => {
      let clean = method.trim_start_matches('.').trim_start_matches(':');
      if clean == "abs" && args.is_empty() {
        return verify_mod_mode_expr_bounds(receiver, false, ns, def_name, param_count, ret_bound, local_bounds);
      }
      None
    }
    _ => {
      if let Some((_, lhs, rhs)) = classify_add_or_sub_binop(expr) {
        let b1 = verify_mod_mode_expr_bounds(lhs, false, ns, def_name, param_count, ret_bound, local_bounds)?;
        let b2 = verify_mod_mode_expr_bounds(rhs, false, ns, def_name, param_count, ret_bound, local_bounds)?;
        let sum = b1.checked_add(b2)?;
        return (sum <= SAFE_INT_MAX_U128).then_some(sum);
      }
      if let Some((proc, args)) = classify_numeric_binop(expr) {
        match proc {
          CalcitProc::NativeMultiply if args.len() == 2 => {
            let b1 = verify_mod_mode_expr_bounds(&args[0], false, ns, def_name, param_count, ret_bound, local_bounds)?;
            let b2 = verify_mod_mode_expr_bounds(&args[1], false, ns, def_name, param_count, ret_bound, local_bounds)?;
            let prod = b1.checked_mul(b2)?;
            return (prod <= SAFE_INT_MAX_U128).then_some(prod);
          }
          CalcitProc::NativeMinus if args.len() == 1 => {
            return verify_mod_mode_expr_bounds(&args[0], false, ns, def_name, param_count, ret_bound, local_bounds);
          }
          _ => {}
        }
      }
      if let PerceusExprKind::CallDirect {
        callee_ns,
        callee_def,
        args,
      } = &expr.kind
        && callee_ns.as_ref() == "calcit.core"
      {
        match callee_def.as_ref() {
          "*" if args.len() == 2 => {
            let b1 = verify_mod_mode_expr_bounds(&args[0], false, ns, def_name, param_count, ret_bound, local_bounds)?;
            let b2 = verify_mod_mode_expr_bounds(&args[1], false, ns, def_name, param_count, ret_bound, local_bounds)?;
            let prod = b1.checked_mul(b2)?;
            return (prod <= SAFE_INT_MAX_U128).then_some(prod);
          }
          "-" if args.len() == 1 => {
            return verify_mod_mode_expr_bounds(&args[0], false, ns, def_name, param_count, ret_bound, local_bounds);
          }
          _ if matches!(CoreCallIntrinsic::from_name(callee_def.as_ref()), Some(CoreCallIntrinsic::Abs)) && args.len() == 1 => {
            return verify_mod_mode_expr_bounds(&args[0], false, ns, def_name, param_count, ret_bound, local_bounds);
          }
          _ => {}
        }
      }
      None
    }
  }
}

#[derive(Clone, Copy, Debug)]
struct AdditiveSummary {
  /// Maximum number of self-recursive calls summed along any execution path.
  rec_calls: u32,
  /// Maximum leaf/base value magnitude when recursion reaches a leaf (`p[dec_idx] <= base_lo`).
  leaf_bound: u128,
  /// Maximum additive constant / param term added per recursive invocation.
  add_const: u128,
}

/// Mode (b): analyzes a pure additive recurrence (no `*`, no unary `-`), computing
/// `(rec_calls, leaf_bound, add_const)` so we can bound `R^D * (leaf_bound + add_const) <= SAFE_INT_MAX_U128 / 2`.
#[allow(clippy::too_many_arguments)]
fn analyze_additive_recurrence(
  expr: &PerceusExpr,
  expect_bool: bool,
  ns: &str,
  def_name: &str,
  param_count: usize,
  dec_local: &PerceusLocal,
  dec_leaf_bound: u128,
  dec_rec_bound: u128,
  other_param_bound: u128,
  locals: &mut HashMap<PerceusLocal, Vec<AdditiveSummary>>,
) -> Option<AdditiveSummary> {
  if expect_bool {
    match &expr.kind {
      PerceusExprKind::Literal(TypedLiteral::Bool(_)) | PerceusExprKind::Local { .. } => {
        return Some(AdditiveSummary {
          rec_calls: 0,
          leaf_bound: 0,
          add_const: 0,
        });
      }
      PerceusExprKind::If {
        cond,
        then_branch,
        else_branch,
      } => {
        analyze_additive_recurrence(
          cond,
          true,
          ns,
          def_name,
          param_count,
          dec_local,
          dec_leaf_bound,
          dec_rec_bound,
          other_param_bound,
          locals,
        )?;
        analyze_additive_recurrence(
          then_branch,
          true,
          ns,
          def_name,
          param_count,
          dec_local,
          dec_leaf_bound,
          dec_rec_bound,
          other_param_bound,
          locals,
        )?;
        analyze_additive_recurrence(
          else_branch,
          true,
          ns,
          def_name,
          param_count,
          dec_local,
          dec_leaf_bound,
          dec_rec_bound,
          other_param_bound,
          locals,
        )?;
        return Some(AdditiveSummary {
          rec_calls: 0,
          leaf_bound: 0,
          add_const: 0,
        });
      }
      PerceusExprKind::Do(items) => {
        for item in items {
          let b = is_bool_ty(item.ty.as_ref());
          analyze_additive_recurrence(
            item,
            b,
            ns,
            def_name,
            param_count,
            dec_local,
            dec_leaf_bound,
            dec_rec_bound,
            other_param_bound,
            locals,
          )?;
        }
        return Some(AdditiveSummary {
          rec_calls: 0,
          leaf_bound: 0,
          add_const: 0,
        });
      }
      PerceusExprKind::Let { binding, init, body } => {
        let init_bool = is_bool_ty(binding.ty.as_ref()) || is_bool_ty(init.ty.as_ref());
        let init_s = analyze_additive_recurrence(
          init,
          init_bool,
          ns,
          def_name,
          param_count,
          dec_local,
          dec_leaf_bound,
          dec_rec_bound,
          other_param_bound,
          locals,
        )?;
        let local = binding.local();
        locals.entry(local.clone()).or_default().push(init_s);
        let mut ok = Some(AdditiveSummary {
          rec_calls: 0,
          leaf_bound: 0,
          add_const: 0,
        });
        for item in body {
          let b = is_bool_ty(item.ty.as_ref());
          if analyze_additive_recurrence(
            item,
            b,
            ns,
            def_name,
            param_count,
            dec_local,
            dec_leaf_bound,
            dec_rec_bound,
            other_param_bound,
            locals,
          )
          .is_none()
          {
            ok = None;
            break;
          }
        }
        if let Some(s) = locals.get_mut(&local) {
          s.pop();
        }
        return ok;
      }
      _ => {
        if let Some((CalcitProc::Not, args)) = classify_numeric_binop(expr)
          && args.len() == 1
        {
          return analyze_additive_recurrence(
            &args[0],
            true,
            ns,
            def_name,
            param_count,
            dec_local,
            dec_leaf_bound,
            dec_rec_bound,
            other_param_bound,
            locals,
          );
        }
        if let Some((_, lhs, rhs)) = classify_cmp_binop(expr) {
          let l = analyze_additive_recurrence(
            lhs,
            false,
            ns,
            def_name,
            param_count,
            dec_local,
            dec_leaf_bound,
            dec_rec_bound,
            other_param_bound,
            locals,
          )?;
          let r = analyze_additive_recurrence(
            rhs,
            false,
            ns,
            def_name,
            param_count,
            dec_local,
            dec_leaf_bound,
            dec_rec_bound,
            other_param_bound,
            locals,
          )?;
          if l.rec_calls > 0 || r.rec_calls > 0 {
            return None;
          }
          return Some(AdditiveSummary {
            rec_calls: 0,
            leaf_bound: 0,
            add_const: 0,
          });
        }
        if let Some((_, lhs, rhs)) = classify_i64_worker_eq_binop(expr) {
          let l = analyze_additive_recurrence(
            lhs,
            false,
            ns,
            def_name,
            param_count,
            dec_local,
            dec_leaf_bound,
            dec_rec_bound,
            other_param_bound,
            locals,
          )?;
          let r = analyze_additive_recurrence(
            rhs,
            false,
            ns,
            def_name,
            param_count,
            dec_local,
            dec_leaf_bound,
            dec_rec_bound,
            other_param_bound,
            locals,
          )?;
          if l.rec_calls > 0 || r.rec_calls > 0 {
            return None;
          }
          return Some(AdditiveSummary {
            rec_calls: 0,
            leaf_bound: 0,
            add_const: 0,
          });
        }
        return None;
      }
    }
  }

  match &expr.kind {
    PerceusExprKind::Literal(TypedLiteral::Number(_)) => {
      let c = exact_non_neg_zero_int_lit(expr)?;
      let mag = c.unsigned_abs() as u128;
      if mag > 1_000_000_000 {
        return None;
      }
      Some(AdditiveSummary {
        rec_calls: 0,
        leaf_bound: mag,
        add_const: mag,
      })
    }
    PerceusExprKind::Local { sym, idx } => {
      let local = PerceusLocal::new(sym.clone(), *idx);
      if &local == dec_local {
        Some(AdditiveSummary {
          rec_calls: 0,
          leaf_bound: dec_leaf_bound,
          add_const: dec_rec_bound,
        })
      } else if let Some(s) = locals.get(&local).and_then(|st| st.last().copied()) {
        Some(s)
      } else {
        Some(AdditiveSummary {
          rec_calls: 0,
          leaf_bound: other_param_bound,
          add_const: other_param_bound,
        })
      }
    }
    PerceusExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } if callee_ns.as_ref() == ns && callee_def.as_ref() == def_name && args.len() == param_count => {
      for arg in args {
        let a = analyze_additive_recurrence(
          arg,
          false,
          ns,
          def_name,
          param_count,
          dec_local,
          dec_leaf_bound,
          dec_rec_bound,
          other_param_bound,
          locals,
        )?;
        if a.rec_calls > 0 {
          return None;
        }
      }
      Some(AdditiveSummary {
        rec_calls: 1,
        leaf_bound: 0,
        add_const: 0,
      })
    }
    PerceusExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      analyze_additive_recurrence(
        cond,
        true,
        ns,
        def_name,
        param_count,
        dec_local,
        dec_leaf_bound,
        dec_rec_bound,
        other_param_bound,
        locals,
      )?;
      let t = analyze_additive_recurrence(
        then_branch,
        false,
        ns,
        def_name,
        param_count,
        dec_local,
        dec_leaf_bound,
        dec_rec_bound,
        other_param_bound,
        locals,
      )?;
      let e = analyze_additive_recurrence(
        else_branch,
        false,
        ns,
        def_name,
        param_count,
        dec_local,
        dec_leaf_bound,
        dec_rec_bound,
        other_param_bound,
        locals,
      )?;
      let t_add = if t.rec_calls > 0 { t.add_const } else { 0 };
      let e_add = if e.rec_calls > 0 { e.add_const } else { 0 };
      Some(AdditiveSummary {
        rec_calls: t.rec_calls.max(e.rec_calls),
        leaf_bound: t.leaf_bound.max(e.leaf_bound),
        add_const: t_add.max(e_add),
      })
    }
    PerceusExprKind::Do(items) => {
      for item in &items[..items.len() - 1] {
        let b = is_bool_ty(item.ty.as_ref());
        analyze_additive_recurrence(
          item,
          b,
          ns,
          def_name,
          param_count,
          dec_local,
          dec_leaf_bound,
          dec_rec_bound,
          other_param_bound,
          locals,
        )?;
      }
      analyze_additive_recurrence(
        items.last()?,
        false,
        ns,
        def_name,
        param_count,
        dec_local,
        dec_leaf_bound,
        dec_rec_bound,
        other_param_bound,
        locals,
      )
    }
    PerceusExprKind::Let { binding, init, body } => {
      let init_bool = is_bool_ty(binding.ty.as_ref()) || is_bool_ty(init.ty.as_ref());
      let init_s = analyze_additive_recurrence(
        init,
        init_bool,
        ns,
        def_name,
        param_count,
        dec_local,
        dec_leaf_bound,
        dec_rec_bound,
        other_param_bound,
        locals,
      )?;
      let local = binding.local();
      locals.entry(local.clone()).or_default().push(init_s);
      let mut res = None;
      let mut ok = true;
      for item in &body[..body.len() - 1] {
        let b = is_bool_ty(item.ty.as_ref());
        if analyze_additive_recurrence(
          item,
          b,
          ns,
          def_name,
          param_count,
          dec_local,
          dec_leaf_bound,
          dec_rec_bound,
          other_param_bound,
          locals,
        )
        .is_none()
        {
          ok = false;
          break;
        }
      }
      if ok {
        res = analyze_additive_recurrence(
          body.last()?,
          false,
          ns,
          def_name,
          param_count,
          dec_local,
          dec_leaf_bound,
          dec_rec_bound,
          other_param_bound,
          locals,
        );
      }
      if let Some(s) = locals.get_mut(&local) {
        s.pop();
      }
      res
    }
    PerceusExprKind::CallMethod { receiver, method, args } => {
      let clean = method.trim_start_matches('.').trim_start_matches(':');
      if clean == "abs" && args.is_empty() {
        return analyze_additive_recurrence(
          receiver,
          false,
          ns,
          def_name,
          param_count,
          dec_local,
          dec_leaf_bound,
          dec_rec_bound,
          other_param_bound,
          locals,
        );
      }
      None
    }
    _ => {
      if let Some((_, lhs, rhs)) = classify_add_or_sub_binop(expr) {
        let l = analyze_additive_recurrence(
          lhs,
          false,
          ns,
          def_name,
          param_count,
          dec_local,
          dec_leaf_bound,
          dec_rec_bound,
          other_param_bound,
          locals,
        )?;
        let r = analyze_additive_recurrence(
          rhs,
          false,
          ns,
          def_name,
          param_count,
          dec_local,
          dec_leaf_bound,
          dec_rec_bound,
          other_param_bound,
          locals,
        )?;
        return Some(AdditiveSummary {
          rec_calls: l.rec_calls.checked_add(r.rec_calls)?,
          leaf_bound: l.leaf_bound.checked_add(r.leaf_bound)?,
          add_const: l.add_const.checked_add(r.add_const)?,
        });
      }
      if let PerceusExprKind::CallDirect {
        callee_ns,
        callee_def,
        args,
      } = &expr.kind
        && callee_ns.as_ref() == "calcit.core"
        && matches!(CoreCallIntrinsic::from_name(callee_def.as_ref()), Some(CoreCallIntrinsic::Abs))
        && args.len() == 1
      {
        return analyze_additive_recurrence(
          &args[0],
          false,
          ns,
          def_name,
          param_count,
          dec_local,
          dec_leaf_bound,
          dec_rec_bound,
          other_param_bound,
          locals,
        );
      }
      None
    }
  }
}

/// Detects pure self-recursive scalar functions `f(p0: Number, ...): Number` (1..=4 params)
/// that can safely dispatch to a companion unboxed `$f$i64 (param i64 ...) (result i64)` worker
/// with exact IEEE-754 `f64` parity.
pub(super) fn analyze_i64_recursive_worker(ns: &str, def_name: &str, perceus_fn: &PerceusFn) -> Option<I64RecursiveWorkerPlan> {
  if perceus_fn.rest_param.is_some()
    || perceus_fn.body.is_empty()
    || matches!(perceus_fn.export_kind, TypedExportKind::WasmImport { .. })
    || perceus_fn.params.is_empty()
    || perceus_fn.params.len() > 4
  {
    return None;
  }
  if !is_number_ty(perceus_fn.return_ty.as_ref()) || !perceus_fn.params.iter().all(|p| is_number_ty(p.ty.as_ref())) {
    return None;
  }
  if perceus_fn.body.iter().any(expr_contains_recur) {
    return None;
  }
  let mut param_set = HashSet::with_capacity(perceus_fn.params.len());
  let mut param_indices = HashMap::with_capacity(perceus_fn.params.len());
  let mut locals: HashMap<PerceusLocal, Vec<bool>> = HashMap::with_capacity(perceus_fn.params.len());
  for (i, p) in perceus_fn.params.iter().enumerate() {
    let local = p.local();
    param_set.insert(local.clone());
    param_indices.insert(local.clone(), i);
    locals.insert(local, vec![true]);
  }
  if perceus_fn.body.iter().any(|e| expr_shadows_any_param(e, &param_set)) {
    return None;
  }

  let mut guards = Vec::new();
  let mut sites = Vec::new();
  for item in &perceus_fn.body[..perceus_fn.body.len() - 1] {
    let item_bool = is_bool_ty(item.ty.as_ref());
    if !validate_i64_worker_expr(
      item,
      item_bool,
      ns,
      def_name,
      perceus_fn.params.len(),
      &param_indices,
      &mut locals,
      &mut guards,
      &mut sites,
    ) {
      return None;
    }
  }
  let last_expr = perceus_fn.body.last().unwrap();
  if !validate_i64_worker_expr(
    last_expr,
    false,
    ns,
    def_name,
    perceus_fn.params.len(),
    &param_indices,
    &mut locals,
    &mut guards,
    &mut sites,
  ) {
    return None;
  }
  if sites.is_empty() {
    return None;
  }

  // Find a decreasing induction parameter `dec_idx` with bounded decrements `p - d` (`1 <= d <= 16`)
  // and either an inequality base-case guard (`p > base_lo`) or equality base-case guards (`p != 0..max_d`).
  let mut dec_info: Option<(usize, i64, i64, bool)> = None; // (dec_idx, base_lo, max_d, eq_guarded)
  'param_loop: for idx in 0..perceus_fn.params.len() {
    let dec_local = perceus_fn.params[idx].local();
    let mut max_d: i64 = 0;
    for site in &sites {
      let Some(d) = match_param_dec_step(&site.args[idx], &dec_local) else {
        continue 'param_loop;
      };
      max_d = max_d.max(d);
    }
    // Check other parameters have bounded steps (`±c` with `|c| <= 16`).
    for j in 0..perceus_fn.params.len() {
      if j == idx {
        continue;
      }
      let pj = perceus_fn.params[j].local();
      if !sites.iter().all(|s| match_param_bounded_step(&s.args[j], &pj).is_some()) {
        continue 'param_loop;
      }
    }
    // Check inequality guard `p[idx] > k` on every self-call site.
    let mut min_k: Option<i64> = None;
    let mut all_gt = true;
    for site in &sites {
      let site_k = site
        .guards
        .iter()
        .filter_map(|g| match *g {
          RecBranchGuard::Gt(p, k) if p == idx && k.abs() <= I64_REC_MAX_BASE_LO => Some(k),
          _ => None,
        })
        .max();
      if let Some(k) = site_k {
        min_k = Some(min_k.map_or(k, |prev| prev.min(k)));
      } else {
        all_gt = false;
        break;
      }
    }
    if all_gt && let Some(base_lo) = min_k {
      dec_info = Some((idx, base_lo, max_d, false));
      break;
    }
    // Check equality guards `p[idx] != 0, 1, ..., max_d - 1` on every self-call site.
    let all_eq = sites.iter().all(|site| {
      (0..max_d).all(|req| {
        site
          .guards
          .iter()
          .any(|g| matches!(*g, RecBranchGuard::Ne(p, k) if p == idx && k == req))
      })
    });
    if all_eq {
      dec_info = Some((idx, max_d - 1, max_d, true));
      break;
    }
  }

  let (dec_idx, base_lo, max_d, eq_guarded) = dec_info?;
  let dec_local = perceus_fn.params[dec_idx].local();

  // Mode (a): return expression bounded by `rem(..., M)` with `M <= 2^31`, and all intermediate
  // expressions proven `<= SAFE_INT_MAX_U128`.
  {
    let param_bound = (I64_REC_ENTRY_BOUND as u128) + (I64_REC_ENTRY_BOUND as u128) * (I64_REC_MAX_DEC_STEP as u128);
    let mut mod_locals: HashMap<PerceusLocal, Vec<Option<u128>>> = perceus_fn
      .params
      .iter()
      .map(|p| (p.local(), vec![Some(I64_REC_ENTRY_BOUND as u128)]))
      .collect();
    if let Some((ret_bound, has_rem)) = mod_bounded_return_bound(last_expr, ns, def_name, perceus_fn.params.len(), &mut mod_locals)
      && has_rem
      && ret_bound <= I64_REC_MOD_MAX
    {
      let mut check_locals: HashMap<PerceusLocal, Vec<u128>> = perceus_fn
        .params
        .iter()
        .enumerate()
        .map(|(i, p)| {
          let b = if i == dec_idx { I64_REC_ENTRY_BOUND as u128 } else { param_bound };
          (p.local(), vec![b])
        })
        .collect();
      let all_ok = perceus_fn.body.iter().enumerate().all(|(pos, item)| {
        let expect_bool = pos + 1 < perceus_fn.body.len() && is_bool_ty(item.ty.as_ref());
        verify_mod_mode_expr_bounds(
          item,
          expect_bool,
          ns,
          def_name,
          perceus_fn.params.len(),
          ret_bound,
          &mut check_locals,
        )
        .is_some()
      });
      if all_ok {
        let param_ranges = (0..perceus_fn.params.len())
          .map(|i| {
            if i == dec_idx && eq_guarded {
              (0, I64_REC_ENTRY_BOUND)
            } else {
              (-I64_REC_ENTRY_BOUND, I64_REC_ENTRY_BOUND)
            }
          })
          .collect();
        return Some(I64RecursiveWorkerPlan { param_ranges });
      }
    }
  }

  // Mode (b): bounded-depth additive recurrence (e.g. `fib`, `tribonacci`, `lucas`).
  {
    let dec_leaf_bound = (base_lo.unsigned_abs() as u128).max((base_lo + 1 - max_d).unsigned_abs() as u128);
    let dec_rec_bound = (base_lo.unsigned_abs() as u128) + u128::from(I64_REC_MAX_DEPTH);
    let other_param_bound = (I64_REC_ENTRY_BOUND as u128) + u128::from(I64_REC_MAX_DEPTH) * (I64_REC_MAX_DEC_STEP as u128);
    let mut add_locals: HashMap<PerceusLocal, Vec<AdditiveSummary>> = HashMap::new();
    for item in &perceus_fn.body[..perceus_fn.body.len() - 1] {
      let b = is_bool_ty(item.ty.as_ref());
      analyze_additive_recurrence(
        item,
        b,
        ns,
        def_name,
        perceus_fn.params.len(),
        &dec_local,
        dec_leaf_bound,
        dec_rec_bound,
        other_param_bound,
        &mut add_locals,
      )?;
    }
    let summary = analyze_additive_recurrence(
      last_expr,
      false,
      ns,
      def_name,
      perceus_fn.params.len(),
      &dec_local,
      dec_leaf_bound,
      dec_rec_bound,
      other_param_bound,
      &mut add_locals,
    )?;
    if summary.rec_calls == 0 || summary.rec_calls > 8 {
      return None;
    }
    let limit = SAFE_INT_MAX_U128 / 2;
    let base_mag = summary.leaf_bound.max(1);
    let max_depth = if summary.rec_calls == 1 {
      let bound = base_mag.checked_add(u128::from(I64_REC_MAX_DEPTH).checked_mul(summary.add_const)?)?;
      if bound <= limit { I64_REC_MAX_DEPTH } else { return None }
    } else {
      let scale = base_mag.checked_add(summary.add_const)?.max(1);
      let mut best_d: u32 = 0;
      for d in 1..=I64_REC_MAX_DEPTH {
        let Some(r_pow) = (u128::from(summary.rec_calls)).checked_pow(d) else {
          break;
        };
        let Some(total) = r_pow.checked_mul(scale) else {
          break;
        };
        if total <= limit {
          best_d = d;
        } else {
          break;
        }
      }
      if best_d == 0 {
        return None;
      }
      best_d
    };
    let param_ranges = (0..perceus_fn.params.len())
      .map(|i| {
        if i == dec_idx {
          let lo = if eq_guarded { 0 } else { -I64_REC_ENTRY_BOUND };
          (lo, base_lo + i64::from(max_depth))
        } else {
          (-I64_REC_ENTRY_BOUND, I64_REC_ENTRY_BOUND)
        }
      })
      .collect();
    Some(I64RecursiveWorkerPlan { param_ranges })
  }
}

struct I64WorkerCodegen<'a> {
  ns: &'a str,
  def_name: &'a str,
  worker_func_idx: u32,
  param_count: u32,
  extra_locals: Vec<ValType>,
  local_scopes: HashMap<PerceusLocal, Vec<(u32, ValType)>>,
  instrs: Vec<Instruction<'static>>,
}

impl<'a> I64WorkerCodegen<'a> {
  fn alloc_local(&mut self, ty: ValType) -> u32 {
    let idx = self.param_count + self.extra_locals.len() as u32;
    self.extra_locals.push(ty);
    idx
  }

  fn emit_i64_abs(&mut self) {
    let x = self.alloc_local(ValType::I64);
    self.instrs.push(Instruction::LocalTee(x));
    self.instrs.push(Instruction::I64Const(0));
    self.instrs.push(Instruction::I64LtS);
    self.instrs.push(Instruction::If(BlockType::Result(ValType::I64)));
    self.instrs.push(Instruction::I64Const(0));
    self.instrs.push(Instruction::LocalGet(x));
    self.instrs.push(Instruction::I64Sub);
    self.instrs.push(Instruction::Else);
    self.instrs.push(Instruction::LocalGet(x));
    self.instrs.push(Instruction::End);
  }

  fn emit_bool(&mut self, expr: &PerceusExpr) {
    match &expr.kind {
      PerceusExprKind::Literal(TypedLiteral::Bool(b)) => {
        self.instrs.push(Instruction::I32Const(i32::from(*b)));
      }
      PerceusExprKind::Local { sym, idx } => {
        let (l, _) = *self
          .local_scopes
          .get(&PerceusLocal::new(sym.clone(), *idx))
          .and_then(|s| s.last())
          .expect("validated bool local");
        self.instrs.push(Instruction::LocalGet(l));
      }
      PerceusExprKind::If {
        cond,
        then_branch,
        else_branch,
      } => {
        self.emit_bool(cond);
        self.instrs.push(Instruction::If(BlockType::Result(ValType::I32)));
        self.emit_bool(then_branch);
        self.instrs.push(Instruction::Else);
        self.emit_bool(else_branch);
        self.instrs.push(Instruction::End);
      }
      PerceusExprKind::Do(items) => {
        for item in &items[..items.len() - 1] {
          if is_bool_ty(item.ty.as_ref()) {
            self.emit_bool(item);
          } else {
            self.emit_i64(item);
          }
          self.instrs.push(Instruction::Drop);
        }
        self.emit_bool(items.last().unwrap());
      }
      PerceusExprKind::Let { binding, init, body } => {
        let init_bool = is_bool_ty(binding.ty.as_ref()) || is_bool_ty(init.ty.as_ref());
        let ty = if init_bool { ValType::I32 } else { ValType::I64 };
        if init_bool {
          self.emit_bool(init);
        } else {
          self.emit_i64(init);
        }
        let l = self.alloc_local(ty);
        self.instrs.push(Instruction::LocalSet(l));
        let key = binding.local();
        self.local_scopes.entry(key.clone()).or_default().push((l, ty));
        for item in &body[..body.len() - 1] {
          if is_bool_ty(item.ty.as_ref()) {
            self.emit_bool(item);
          } else {
            self.emit_i64(item);
          }
          self.instrs.push(Instruction::Drop);
        }
        self.emit_bool(body.last().unwrap());
        if let Some(s) = self.local_scopes.get_mut(&key) {
          s.pop();
        }
      }
      _ => {
        if let Some((CalcitProc::Not, args)) = classify_numeric_binop(expr)
          && args.len() == 1
        {
          self.emit_bool(&args[0]);
          self.instrs.push(Instruction::I32Eqz);
          return;
        }
        if let Some((op, lhs, rhs)) = classify_cmp_binop(expr) {
          self.emit_i64(lhs);
          self.emit_i64(rhs);
          self.instrs.push(NativeNumericKind::I64S.cmp_instr(op));
          return;
        }
        if let Some((op, lhs, rhs)) = classify_i64_worker_eq_binop(expr) {
          self.emit_i64(lhs);
          self.emit_i64(rhs);
          self.instrs.push(match op {
            I64WorkerEqOp::Eq => Instruction::I64Eq,
            I64WorkerEqOp::Ne => Instruction::I64Ne,
          });
          return;
        }
        unreachable!("validated i64 worker bool expr: {:?}", expr.kind);
      }
    }
  }

  fn emit_i64(&mut self, expr: &PerceusExpr) {
    if let Some((a, m)) = extract_rem_const_modulus(expr) {
      self.emit_i64(a);
      let m_i64 = m as i64;
      if m_i64 == 1 {
        self.instrs.push(Instruction::Drop);
        self.instrs.push(Instruction::I64Const(0));
      } else {
        self.instrs.push(Instruction::I64Const(m_i64));
        self.instrs.push(Instruction::I64RemS);
      }
      return;
    }
    match &expr.kind {
      PerceusExprKind::Literal(TypedLiteral::Number(n)) => {
        self.instrs.push(Instruction::I64Const(*n as i64));
      }
      PerceusExprKind::Local { sym, idx } => {
        let (l, _) = *self
          .local_scopes
          .get(&PerceusLocal::new(sym.clone(), *idx))
          .and_then(|s| s.last())
          .expect("validated i64 local");
        self.instrs.push(Instruction::LocalGet(l));
      }
      PerceusExprKind::CallDirect {
        callee_ns,
        callee_def,
        args,
      } if callee_ns.as_ref() == self.ns && callee_def.as_ref() == self.def_name => {
        for arg in args {
          self.emit_i64(arg);
        }
        self.instrs.push(Instruction::Call(self.worker_func_idx));
      }
      PerceusExprKind::If {
        cond,
        then_branch,
        else_branch,
      } => {
        self.emit_bool(cond);
        self.instrs.push(Instruction::If(BlockType::Result(ValType::I64)));
        self.emit_i64(then_branch);
        self.instrs.push(Instruction::Else);
        self.emit_i64(else_branch);
        self.instrs.push(Instruction::End);
      }
      PerceusExprKind::Do(items) => {
        for item in &items[..items.len() - 1] {
          if is_bool_ty(item.ty.as_ref()) {
            self.emit_bool(item);
          } else {
            self.emit_i64(item);
          }
          self.instrs.push(Instruction::Drop);
        }
        self.emit_i64(items.last().unwrap());
      }
      PerceusExprKind::Let { binding, init, body } => {
        let init_bool = is_bool_ty(binding.ty.as_ref()) || is_bool_ty(init.ty.as_ref());
        let ty = if init_bool { ValType::I32 } else { ValType::I64 };
        if init_bool {
          self.emit_bool(init);
        } else {
          self.emit_i64(init);
        }
        let l = self.alloc_local(ty);
        self.instrs.push(Instruction::LocalSet(l));
        let key = binding.local();
        self.local_scopes.entry(key.clone()).or_default().push((l, ty));
        for item in &body[..body.len() - 1] {
          if is_bool_ty(item.ty.as_ref()) {
            self.emit_bool(item);
          } else {
            self.emit_i64(item);
          }
          self.instrs.push(Instruction::Drop);
        }
        self.emit_i64(body.last().unwrap());
        if let Some(s) = self.local_scopes.get_mut(&key) {
          s.pop();
        }
      }
      PerceusExprKind::CallMethod { receiver, method, args } => {
        let clean = method.trim_start_matches('.').trim_start_matches(':');
        if clean == "abs" && args.is_empty() {
          self.emit_i64(receiver);
          self.emit_i64_abs();
          return;
        }
        unreachable!("validated i64 worker method: {clean}");
      }
      _ => {
        if let Some((is_add, lhs, rhs)) = classify_add_or_sub_binop(expr) {
          self.emit_i64(lhs);
          self.emit_i64(rhs);
          self.instrs.push(if is_add { Instruction::I64Add } else { Instruction::I64Sub });
          return;
        }
        if let Some((proc, args)) = classify_numeric_binop(expr) {
          match proc {
            CalcitProc::NativeMultiply if args.len() == 2 => {
              self.emit_i64(&args[0]);
              self.emit_i64(&args[1]);
              self.instrs.push(Instruction::I64Mul);
              return;
            }
            CalcitProc::NativeMinus if args.len() == 1 => {
              self.instrs.push(Instruction::I64Const(0));
              self.emit_i64(&args[0]);
              self.instrs.push(Instruction::I64Sub);
              return;
            }
            _ => {}
          }
        }
        if let PerceusExprKind::CallDirect {
          callee_ns,
          callee_def,
          args,
        } = &expr.kind
          && callee_ns.as_ref() == "calcit.core"
        {
          match callee_def.as_ref() {
            "*" if args.len() == 2 => {
              self.emit_i64(&args[0]);
              self.emit_i64(&args[1]);
              self.instrs.push(Instruction::I64Mul);
              return;
            }
            "-" if args.len() == 1 => {
              self.instrs.push(Instruction::I64Const(0));
              self.emit_i64(&args[0]);
              self.instrs.push(Instruction::I64Sub);
              return;
            }
            _ if matches!(CoreCallIntrinsic::from_name(callee_def.as_ref()), Some(CoreCallIntrinsic::Abs)) && args.len() == 1 => {
              self.emit_i64(&args[0]);
              self.emit_i64_abs();
              return;
            }
            _ => {}
          }
        }
        unreachable!("validated i64 worker expr: {:?}", expr.kind);
      }
    }
  }
}

/// Compiles a validated pure self-recursive scalar function into its companion
/// unboxed `$f$i64 (param i64 ...) (result i64)` WebAssembly function.
pub(super) fn compile_i64_recursive_worker(ns: &str, def_name: &str, perceus_fn: &PerceusFn, worker_func_idx: u32) -> Function {
  let mut local_scopes: HashMap<PerceusLocal, Vec<(u32, ValType)>> = HashMap::with_capacity(perceus_fn.params.len());
  for (i, p) in perceus_fn.params.iter().enumerate() {
    local_scopes.insert(p.local(), vec![(i as u32, ValType::I64)]);
  }
  let mut cg = I64WorkerCodegen {
    ns,
    def_name,
    worker_func_idx,
    param_count: perceus_fn.params.len() as u32,
    extra_locals: Vec::new(),
    local_scopes,
    instrs: Vec::new(),
  };
  for item in &perceus_fn.body[..perceus_fn.body.len() - 1] {
    if is_bool_ty(item.ty.as_ref()) {
      cg.emit_bool(item);
    } else {
      cg.emit_i64(item);
    }
    cg.instrs.push(Instruction::Drop);
  }
  cg.emit_i64(perceus_fn.body.last().unwrap());

  let mut locals_rle: Vec<(u32, ValType)> = Vec::new();
  for ty in cg.extra_locals {
    if let Some((count, last_ty)) = locals_rle.last_mut()
      && *last_ty == ty
    {
      *count += 1;
    } else {
      locals_rle.push((1, ty));
    }
  }
  let mut func = Function::new(locals_rle);
  for instr in cg.instrs {
    func.instruction(&instr);
  }
  func.instruction(&Instruction::End);
  func
}
