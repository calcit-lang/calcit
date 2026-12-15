//! Native numeric (`i32`/`i64`/`f32`/`f64`) and `Number` arithmetic, bitwise, comparison,
//! conversion, formatting, and parsing codegen.

use super::*;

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
    // Trap unless `x` is a finite exact integer within `i32::MIN..=i32::MAX`.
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
    self.emit(Instruction::F64Const(Ieee64::from(f64::from(i32::MAX))));
    self.emit(Instruction::F64Gt);
    self.emit(Instruction::I32Or);
    self.emit(Instruction::If(BlockType::Empty));
    self.block_depth += 1;
    self.emit(Instruction::Unreachable);
    self.emit(Instruction::End);
    self.block_depth -= 1;
    self.emit(Instruction::LocalGet(x_tmp));
    self.emit(Instruction::I32TruncF64S);
  }

  pub(super) fn emit_i32_bit_binop(
    &mut self,
    args: &[PerceusExpr],
    op: Instruction<'static>,
    name: &str,
  ) -> Result<(), PerceusCodegenError> {
    self.expect_arity(name, args, 2)?;
    let a_proven = self.expr_is_signed_i32_proven(&args[0]);
    let b_proven = self.expr_is_signed_i32_proven(&args[1]);
    let a_i32 = self.alloc_local(ValType::I32);
    if a_proven {
      self.emit_native_numeric_expr(&args[0], NativeNumericKind::I32S)?;
      self.emit(Instruction::LocalSet(a_i32));
    } else {
      self.emit_expr(&args[0])?;
      let a_f64 = self.alloc_local(ValType::F64);
      self.emit(Instruction::LocalSet(a_f64));
      self.emit(Instruction::LocalGet(a_f64));
      self.emit_f64_to_i32_checked();
      self.emit(Instruction::LocalSet(a_i32));
    }

    let b_i32 = self.alloc_local(ValType::I32);
    if b_proven {
      self.emit_native_numeric_expr(&args[1], NativeNumericKind::I32S)?;
      self.emit(Instruction::LocalSet(b_i32));
    } else {
      self.emit_expr(&args[1])?;
      let b_f64 = self.alloc_local(ValType::F64);
      self.emit(Instruction::LocalSet(b_f64));
      self.emit(Instruction::LocalGet(b_f64));
      self.emit_f64_to_i32_checked();
      self.emit(Instruction::LocalSet(b_i32));
    }

    self.emit(Instruction::LocalGet(a_i32));
    self.emit(Instruction::LocalGet(b_i32));
    self.emit(op);
    self.emit(Instruction::F64ConvertI32S);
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

  pub(super) fn emit_native_one(&mut self, kind: NativeNumericKind) {
    match kind {
      NativeNumericKind::I32S | NativeNumericKind::I32U => self.emit(Instruction::I32Const(1)),
      NativeNumericKind::I64S | NativeNumericKind::I64U => self.emit(Instruction::I64Const(1)),
      NativeNumericKind::F32 => self.emit(Instruction::F32Const(Ieee32::from(1.0))),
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
    NativeNumericKind::from_type(eff.as_ref())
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
        if self.can_emit_native_core_op(callee_def.as_ref(), args, target) {
          true
        } else {
          let eff = self.effective_type(expr);
          NativeNumericKind::from_type(eff.as_ref()).is_some_and(|k| Self::kind_compatible_for_target(k, target))
        }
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
      CalcitProc::BitAnd | CalcitProc::BitOr | CalcitProc::BitXor | CalcitProc::BitShl | CalcitProc::BitShr => {
        target == NativeNumericKind::I32S && args.len() == 2 && args.iter().all(|a| self.expr_is_signed_i32_proven(a))
      }
      CalcitProc::BitNot => target == NativeNumericKind::I32S && args.len() == 1 && self.expr_is_signed_i32_proven(&args[0]),
      _ => false,
    }
  }

  pub(super) fn can_emit_native_core_op(&mut self, name: &str, args: &[PerceusExpr], target: NativeNumericKind) -> bool {
    match CoreCallIntrinsic::from_name(name) {
      Some(CoreCallIntrinsic::Add | CoreCallIntrinsic::Mul) => args.iter().all(|a| self.expr_is_native_compatible(a, target)),
      Some(CoreCallIntrinsic::Sub) => {
        if args.is_empty() {
          false
        } else if args.len() == 1 {
          (target.is_signed() || target == NativeNumericKind::F32) && self.expr_is_native_compatible(&args[0], target)
        } else {
          args.iter().all(|a| self.expr_is_native_compatible(a, target))
        }
      }
      Some(CoreCallIntrinsic::Div) => {
        if args.len() == 1 {
          target == NativeNumericKind::F32 && self.expr_is_native_compatible(&args[0], target)
        } else {
          args.len() >= 2 && args.iter().all(|a| self.expr_is_native_compatible(a, target))
        }
      }
      Some(CoreCallIntrinsic::Inc | CoreCallIntrinsic::Dec) => args.len() == 1 && self.expr_is_native_compatible(&args[0], target),
      Some(CoreCallIntrinsic::Negate) => {
        args.len() == 1 && (target.is_signed() || target == NativeNumericKind::F32) && self.expr_is_native_compatible(&args[0], target)
      }
      Some(CoreCallIntrinsic::Abs) => args.len() == 1 && self.expr_is_native_compatible(&args[0], target),
      Some(CoreCallIntrinsic::Rem) => {
        target.is_int() && args.len() == 2 && args.iter().all(|a| self.expr_is_native_compatible(a, target))
      }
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
      } if callee_ns.as_ref() == "calcit.core" && self.can_emit_native_core_op(callee_def.as_ref(), args, target) => {
        match CoreCallIntrinsic::from_name(callee_def.as_ref()).expect("guarded core op") {
          CoreCallIntrinsic::Add => {
            if args.is_empty() {
              self.emit_native_zero(target);
            } else {
              self.emit_native_numeric_expr(&args[0], target)?;
              for a in &args[1..] {
                self.emit_native_numeric_expr(a, target)?;
                self.emit(target.add_instr());
              }
            }
          }
          CoreCallIntrinsic::Mul => {
            if args.is_empty() {
              self.emit_native_one(target);
            } else {
              self.emit_native_numeric_expr(&args[0], target)?;
              for a in &args[1..] {
                self.emit_native_numeric_expr(a, target)?;
                self.emit(target.mul_instr());
              }
            }
          }
          CoreCallIntrinsic::Sub => {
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
              for a in &args[1..] {
                self.emit_native_numeric_expr(a, target)?;
                self.emit(target.sub_instr());
              }
            }
          }
          CoreCallIntrinsic::Div => {
            if args.len() == 1 {
              self.emit_native_one(target);
              self.emit_native_numeric_expr(&args[0], target)?;
              self.emit(target.div_instr());
            } else {
              self.emit_native_numeric_expr(&args[0], target)?;
              for a in &args[1..] {
                self.emit_native_numeric_expr(a, target)?;
                self.emit(target.div_instr());
              }
            }
          }
          CoreCallIntrinsic::Inc => {
            self.emit_native_numeric_expr(&args[0], target)?;
            self.emit_native_one(target);
            self.emit(target.add_instr());
          }
          CoreCallIntrinsic::Dec => {
            self.emit_native_numeric_expr(&args[0], target)?;
            self.emit_native_one(target);
            self.emit(target.sub_instr());
          }
          CoreCallIntrinsic::Negate => {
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
          CoreCallIntrinsic::Rem => {
            self.emit_native_rem_checked(&args[0], &args[1], target)?;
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
        if init_val_ty == ValType::F64
          && val_ty == ValType::F64
          && let Some(kind) = NativeNumericKind::from_type(bind_eff.as_ref())
        {
          self.emit_native_numeric_expr(init, kind)?;
          let native_idx = self.bind_native_local(local.clone(), kind, bind_eff);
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

  pub(super) fn emit_number_rem_checked(&mut self, a_expr: &PerceusExpr, b_expr: &PerceusExpr) -> Result<(), PerceusCodegenError> {
    if let Some(kind) = self.common_native_cmp_kind(&[a_expr.clone(), b_expr.clone()])
      && kind.is_int()
    {
      self.emit_native_rem_checked(a_expr, b_expr, kind)?;
      self.emit_native_to_f64(kind);
      return Ok(());
    }
    self.emit_expr(a_expr)?;
    let a = self.alloc_local(ValType::F64);
    self.emit(Instruction::LocalSet(a));
    self.emit_expr(b_expr)?;
    let b = self.alloc_local(ValType::F64);
    self.emit(Instruction::LocalSet(b));

    const SAFE_INT_LIMIT: f64 = 9_007_199_254_740_992.0; // 2^53
    self.emit(Instruction::LocalGet(a));
    self.emit(Instruction::LocalGet(a));
    self.emit(Instruction::F64Trunc);
    self.emit(Instruction::F64Eq);

    self.emit(Instruction::LocalGet(b));
    self.emit(Instruction::LocalGet(b));
    self.emit(Instruction::F64Trunc);
    self.emit(Instruction::F64Eq);
    self.emit(Instruction::I32And);

    self.emit(Instruction::LocalGet(a));
    self.emit(Instruction::F64Abs);
    self.emit(Instruction::F64Const(Ieee64::from(SAFE_INT_LIMIT)));
    self.emit(Instruction::F64Lt);
    self.emit(Instruction::I32And);

    self.emit(Instruction::LocalGet(b));
    self.emit(Instruction::F64Abs);
    self.emit(Instruction::F64Const(Ieee64::from(SAFE_INT_LIMIT)));
    self.emit(Instruction::F64Lt);
    self.emit(Instruction::I32And);

    self.emit(Instruction::LocalGet(b));
    self.emit(Instruction::F64Const(Ieee64::from(0.0)));
    self.emit(Instruction::F64Ne);
    self.emit(Instruction::I32And);

    self.emit(Instruction::I32Eqz);
    self.emit(Instruction::If(BlockType::Empty));
    self.block_depth += 1;
    self.emit(Instruction::Unreachable);
    self.emit(Instruction::End);
    self.block_depth -= 1;

    self.emit(Instruction::LocalGet(a));
    self.emit(Instruction::I64TruncF64S);
    self.emit(Instruction::LocalGet(b));
    self.emit(Instruction::I64TruncF64S);
    self.emit(Instruction::I64RemS);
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
