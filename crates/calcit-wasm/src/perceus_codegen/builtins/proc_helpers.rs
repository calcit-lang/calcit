//! Heavy builtin proc & numeric conversion lowering helpers for [`FnCodegen`].

use super::super::*;

impl<'a> FnCodegen<'a> {
  pub(super) fn emit_identical_proc(&mut self, args: &[PerceusExpr]) -> Result<(), PerceusCodegenError> {
    self.expect_arity("identical?", args, 2)?;
    let eff_a = self.effective_type(&args[0]);
    let eff_b = self.effective_type(&args[1]);
    let lhs_ty = wasm_val_type(eff_a.as_ref());
    let rhs_ty = wasm_val_type(eff_b.as_ref());
    let disjoint_i32_scalar = lhs_ty == ValType::I32
      && rhs_ty == ValType::I32
      && !effective_ownership(args[0].ownership, eff_a.as_ref()).is_heap_managed()
      && !effective_ownership(args[1].ownership, eff_b.as_ref()).is_heap_managed()
      && std::mem::discriminant(eff_a.as_ref()) != std::mem::discriminant(eff_b.as_ref())
      && matches!(
        eff_a.as_ref(),
        CalcitTypeAnnotation::Bool | CalcitTypeAnnotation::Tag | CalcitTypeAnnotation::Nil | CalcitTypeAnnotation::Unit
      )
      && matches!(
        eff_b.as_ref(),
        CalcitTypeAnnotation::Bool | CalcitTypeAnnotation::Tag | CalcitTypeAnnotation::Nil | CalcitTypeAnnotation::Unit
      );
    if lhs_ty != rhs_ty || disjoint_i32_scalar {
      self.emit_drop_expr_value(&args[0])?;
      self.emit_drop_expr_value(&args[1])?;
      self.emit(Instruction::I32Const(0));
      return Ok(());
    }
    self.emit_expr(&args[0])?;
    let a = self.alloc_local(lhs_ty);
    self.emit(Instruction::LocalSet(a));
    self.emit_expr(&args[1])?;
    let b = self.alloc_local(rhs_ty);
    self.emit(Instruction::LocalSet(b));

    match lhs_ty {
      ValType::F64 => {
        self.emit(Instruction::LocalGet(a));
        self.emit(Instruction::LocalGet(b));
        self.emit(Instruction::F64Eq);
      }
      ValType::I32 => {
        let a_str = matches!(eff_a.as_ref(), CalcitTypeAnnotation::String);
        let b_str = matches!(eff_b.as_ref(), CalcitTypeAnnotation::String);
        let a_dyn = matches!(eff_a.as_ref(), CalcitTypeAnnotation::Dynamic);
        let b_dyn = matches!(eff_b.as_ref(), CalcitTypeAnnotation::Dynamic);
        if a_str && b_str {
          self.emit(Instruction::LocalGet(a));
          self.emit(Instruction::LocalGet(b));
          self.emit(Instruction::Call(FN_STR_EQ_BORROW));
        } else if (a_str && b_dyn) || (a_dyn && b_str) {
          let dyn_local = if a_dyn { a } else { b };
          self.emit(Instruction::LocalGet(dyn_local));
          self.emit(Instruction::I32Const(0));
          self.emit(Instruction::I32Ne);
          self.emit(Instruction::If(BlockType::Result(ValType::I32)));
          self.block_depth += 1;
          self.emit(Instruction::LocalGet(dyn_local));
          self.emit(Instruction::I32Load(mem_i32(4)));
          self.emit(Instruction::I32Const(0xFFFF));
          self.emit(Instruction::I32And);
          self.emit(Instruction::I32Const(DESC_STRING));
          self.emit(Instruction::I32Eq);
          self.emit(Instruction::If(BlockType::Result(ValType::I32)));
          self.block_depth += 1;
          self.emit(Instruction::LocalGet(a));
          self.emit(Instruction::LocalGet(b));
          self.emit(Instruction::Call(FN_STR_EQ_BORROW));
          self.emit(Instruction::Else);
          self.emit(Instruction::I32Const(0));
          self.emit(Instruction::End);
          self.block_depth -= 1;
          self.emit(Instruction::Else);
          self.emit(Instruction::I32Const(0));
          self.emit(Instruction::End);
          self.block_depth -= 1;
        } else {
          self.emit(Instruction::LocalGet(a));
          self.emit(Instruction::LocalGet(b));
          self.emit(Instruction::I32Eq);
          if (eff_a.resolve_to_fn().is_some() || matches!(eff_a.as_ref(), CalcitTypeAnnotation::DynFn | CalcitTypeAnnotation::Dynamic))
            && (eff_b.resolve_to_fn().is_some()
              || matches!(eff_b.as_ref(), CalcitTypeAnnotation::DynFn | CalcitTypeAnnotation::Dynamic))
          {
            // Zero-capture lifted functions / GlobalFn singletons share identity by `table_idx`!
            self.emit(Instruction::LocalGet(a));
            self.emit(Instruction::I32Const(0));
            self.emit(Instruction::I32Ne);
            self.emit(Instruction::LocalGet(b));
            self.emit(Instruction::I32Const(0));
            self.emit(Instruction::I32Ne);
            self.emit(Instruction::I32And);
            self.emit(Instruction::If(BlockType::Result(ValType::I32)));
            self.block_depth += 1;
            self.emit(Instruction::LocalGet(a));
            self.emit(Instruction::I32Load(mem_i32(4)));
            self.emit(Instruction::I32Const(0xFFFF));
            self.emit(Instruction::I32And);
            self.emit(Instruction::I32Const(DESC_CLOSURE_SCALAR));
            self.emit(Instruction::I32Eq);
            self.emit(Instruction::LocalGet(b));
            self.emit(Instruction::I32Load(mem_i32(4)));
            self.emit(Instruction::I32Const(0xFFFF));
            self.emit(Instruction::I32And);
            self.emit(Instruction::I32Const(DESC_CLOSURE_SCALAR));
            self.emit(Instruction::I32Eq);
            self.emit(Instruction::I32And);
            self.emit(Instruction::LocalGet(a));
            self.emit(Instruction::I32Load(mem_i32(12)));
            self.emit(Instruction::I32Eqz);
            self.emit(Instruction::I32And);
            self.emit(Instruction::LocalGet(b));
            self.emit(Instruction::I32Load(mem_i32(12)));
            self.emit(Instruction::I32Eqz);
            self.emit(Instruction::I32And);
            self.emit(Instruction::LocalGet(a));
            self.emit(Instruction::I32Load(mem_i32(8)));
            self.emit(Instruction::LocalGet(b));
            self.emit(Instruction::I32Load(mem_i32(8)));
            self.emit(Instruction::I32Eq);
            self.emit(Instruction::I32And);
            self.emit(Instruction::Else);
            self.emit(Instruction::I32Const(0));
            self.emit(Instruction::End);
            self.block_depth -= 1;
            self.emit(Instruction::I32Or);
          }
        }
      }
      _ => unreachable!(),
    }
    let eq_res = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(eq_res));

    if effective_ownership(args[0].ownership, eff_a.as_ref()).is_heap_managed() && !args[0].borrowed {
      self.emit(Instruction::LocalGet(a));
      self.emit(Instruction::Call(FN_RC_DROP));
    }
    if effective_ownership(args[1].ownership, eff_b.as_ref()).is_heap_managed() && !args[1].borrowed {
      self.emit(Instruction::LocalGet(b));
      self.emit(Instruction::Call(FN_RC_DROP));
    }
    self.emit(Instruction::LocalGet(eq_res));
    Ok(())
  }

  pub(super) fn emit_native_str_concat(&mut self, args: &[PerceusExpr]) -> Result<(), PerceusCodegenError> {
    self.expect_arity("&str:concat", args, 2)?;
    let eff_a = self.effective_type(&args[0]);
    let eff_b = self.effective_type(&args[1]);
    let a_is_str = matches!(eff_a.as_ref(), CalcitTypeAnnotation::String);
    let b_is_str = matches!(eff_b.as_ref(), CalcitTypeAnnotation::String);
    if !a_is_str || !b_is_str {
      let vt_a = wasm_val_type(eff_a.as_ref());
      let vt_b = wasm_val_type(eff_b.as_ref());
      self.emit_expr(&args[0])?;
      let raw_a = self.alloc_local(vt_a);
      self.emit(Instruction::LocalSet(raw_a));
      self.emit_expr(&args[1])?;
      let raw_b = self.alloc_local(vt_b);
      self.emit(Instruction::LocalSet(raw_b));
      let str_a = if a_is_str {
        if args[0].borrowed {
          self.emit(Instruction::LocalGet(raw_a));
          self.emit(Instruction::Call(FN_RC_DUP));
        }
        raw_a
      } else if matches!(eff_a.as_ref(), CalcitTypeAnnotation::Nil) {
        self.emit(Instruction::Unreachable);
        return Ok(());
      } else {
        self.emit_local_to_str(raw_a, eff_a.as_ref(), true, true)?
      };
      let str_b = if b_is_str {
        if args[1].borrowed {
          self.emit(Instruction::LocalGet(raw_b));
          self.emit(Instruction::Call(FN_RC_DUP));
        }
        raw_b
      } else if matches!(eff_b.as_ref(), CalcitTypeAnnotation::Nil) {
        self.emit(Instruction::Unreachable);
        return Ok(());
      } else {
        self.emit_local_to_str(raw_b, eff_b.as_ref(), true, true)?
      };
      self.emit(Instruction::LocalGet(str_a));
      self.emit(Instruction::LocalGet(str_b));
      self.emit(Instruction::Call(FN_STR_CONCAT));
      return Ok(());
    }
    self.emit_expr(&args[0])?;
    let a = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(a));
    self.emit_expr(&args[1])?;
    let b = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(b));
    if args[0].borrowed || args[1].borrowed {
      let len_a = self.alloc_local(ValType::I32);
      let len_b = self.alloc_local(ValType::I32);
      let total_len = self.alloc_local(ValType::I32);
      let aligned_bytes = self.alloc_local(ValType::I32);
      let dst = self.alloc_local(ValType::I32);

      self.emit(Instruction::LocalGet(a));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::LocalSet(len_a));

      self.emit(Instruction::LocalGet(b));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::LocalSet(len_b));

      self.emit(Instruction::LocalGet(len_a));
      self.emit(Instruction::LocalGet(len_b));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalTee(total_len));

      self.emit(Instruction::I32Const(19));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::I32Const(-8));
      self.emit(Instruction::I32And);
      self.emit(Instruction::LocalTee(aligned_bytes));

      self.emit(Instruction::Call(FN_ALLOC));
      self.emit(Instruction::LocalTee(dst));
      self.emit(Instruction::LocalGet(aligned_bytes));
      self.emit(Instruction::I32Const(16));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Const(DESC_STRING & 0xFFFF));
      self.emit(Instruction::I32Or);
      self.emit(Instruction::I32Store(mem_i32(4)));

      self.emit(Instruction::LocalGet(dst));
      self.emit(Instruction::LocalGet(total_len));
      self.emit(Instruction::I32Store(mem_i32(8)));

      self.emit(Instruction::LocalGet(len_a));
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::I32GtU);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      self.emit(Instruction::LocalGet(dst));
      self.emit(Instruction::I32Const(12));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalGet(a));
      self.emit(Instruction::I32Const(12));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalGet(len_a));
      self.emit(Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });
      self.emit(Instruction::End);
      self.block_depth -= 1;

      self.emit(Instruction::LocalGet(len_b));
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::I32GtU);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      self.emit(Instruction::LocalGet(dst));
      self.emit(Instruction::I32Const(12));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalGet(len_a));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalGet(b));
      self.emit(Instruction::I32Const(12));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalGet(len_b));
      self.emit(Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });
      self.emit(Instruction::End);
      self.block_depth -= 1;

      if !args[0].borrowed {
        self.emit(Instruction::LocalGet(a));
        self.emit(Instruction::Call(FN_RC_DROP));
      }
      if !args[1].borrowed {
        self.emit(Instruction::LocalGet(b));
        self.emit(Instruction::Call(FN_RC_DROP));
      }
      self.emit(Instruction::LocalGet(dst));
    } else {
      self.emit(Instruction::LocalGet(a));
      self.emit(Instruction::LocalGet(b));
      self.emit(Instruction::Call(FN_STR_CONCAT));
    }
    Ok(())
  }

  pub(super) fn emit_native_str_count(&mut self, args: &[PerceusExpr]) -> Result<(), PerceusCodegenError> {
    self.expect_arity("&str:count", args, 1)?;
    if args[0].borrowed {
      self.emit_expr(&args[0])?;
      let s_tmp = self.alloc_local(ValType::I32);
      let len_tmp = self.alloc_local(ValType::I32);
      let i_tmp = self.alloc_local(ValType::I32);
      let chars_tmp = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalTee(s_tmp));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::LocalSet(len_tmp));
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::LocalSet(i_tmp));
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::LocalSet(chars_tmp));

      self.emit(Instruction::Block(BlockType::Empty));
      self.emit(Instruction::Loop(BlockType::Empty));
      self.block_depth += 2;
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::LocalGet(len_tmp));
      self.emit(Instruction::I32GeU);
      self.emit(Instruction::BrIf(1));

      self.emit(Instruction::LocalGet(chars_tmp));
      self.emit(Instruction::LocalGet(s_tmp));
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::I32Load8U(mem_u8(12)));
      self.emit(Instruction::I32Const(0xC0));
      self.emit(Instruction::I32And);
      self.emit(Instruction::I32Const(0x80));
      self.emit(Instruction::I32Ne);
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalSet(chars_tmp));

      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalSet(i_tmp));
      self.emit(Instruction::Br(0));
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;

      self.emit(Instruction::LocalGet(chars_tmp));
      self.emit(Instruction::F64ConvertI32U);
    } else {
      self.emit_expr(&args[0])?;
      self.emit(Instruction::Call(FN_STR_CHAR_COUNT));
    }
    Ok(())
  }

  pub(super) fn emit_native_str_utf8_byte_count(&mut self, args: &[PerceusExpr]) -> Result<(), PerceusCodegenError> {
    self.expect_arity("&str:utf8-byte-count", args, 1)?;
    self.emit_expr(&args[0])?;
    let s_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalTee(s_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    let len_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(len_tmp));
    if !args[0].borrowed {
      self.emit(Instruction::LocalGet(s_tmp));
      self.emit(Instruction::Call(FN_RC_DROP));
    }
    self.emit(Instruction::LocalGet(len_tmp));
    self.emit(Instruction::F64ConvertI32U);
    Ok(())
  }

  pub(super) fn emit_native_str_empty(&mut self, args: &[PerceusExpr]) -> Result<(), PerceusCodegenError> {
    self.expect_arity("&str:empty?", args, 1)?;
    self.emit_expr(&args[0])?;
    let s_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalTee(s_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::I32Eqz);
    let z_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(z_tmp));
    if !args[0].borrowed {
      self.emit(Instruction::LocalGet(s_tmp));
      self.emit(Instruction::Call(FN_RC_DROP));
    }
    self.emit(Instruction::LocalGet(z_tmp));
    Ok(())
  }

  pub(super) fn emit_native_number_fits(&mut self, args: &[PerceusExpr]) -> Result<(), PerceusCodegenError> {
    self.expect_arity("&number:fits?", args, 2)?;
    self.emit_expr(&args[0])?;
    let value = self.alloc_local(ValType::F64);
    self.emit(Instruction::LocalSet(value));
    self.emit_expr(&args[1])?;
    let target = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(target));
    let result = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(result));
    let refinement_tags: Vec<(i32, CalcitNumericRefinement)> = self
      .registry
      .tag_ids
      .iter()
      .filter_map(|(tag_name, &tag_id)| CalcitNumericRefinement::from_name(tag_name).map(|r| (tag_id, r)))
      .collect();
    for (tag_id, refinement) in refinement_tags {
      self.emit(Instruction::LocalGet(target));
      self.emit(Instruction::I32Const(tag_id));
      self.emit(Instruction::I32Eq);
      self.emit(Instruction::If(BlockType::Empty));
      match refinement {
        CalcitNumericRefinement::Float64 => {
          self.emit(Instruction::I32Const(1));
        }
        CalcitNumericRefinement::Float32 => {
          self.emit(Instruction::LocalGet(value));
          self.emit(Instruction::F32DemoteF64);
          self.emit(Instruction::F64PromoteF32);
          self.emit(Instruction::LocalGet(value));
          self.emit(Instruction::F64Eq);
        }
        CalcitNumericRefinement::Char => {
          self.emit_f64_int_range_check(value, 0.0, 0x10_FFFF as f64);
          self.emit(Instruction::If(BlockType::Result(ValType::I32)));
          self.emit(Instruction::LocalGet(value));
          self.emit(Instruction::I32TruncF64U);
          self.emit(Instruction::I32Const(-0x800));
          self.emit(Instruction::I32And);
          self.emit(Instruction::I32Const(0xD800));
          self.emit(Instruction::I32Ne);
          self.emit(Instruction::Else);
          self.emit(Instruction::I32Const(0));
          self.emit(Instruction::End);
        }
        other => {
          let (min, max) = match other {
            CalcitNumericRefinement::Int8 => (-128.0, 127.0),
            CalcitNumericRefinement::UInt8 => (0.0, 255.0),
            CalcitNumericRefinement::Int16 => (-32_768.0, 32_767.0),
            CalcitNumericRefinement::UInt16 => (0.0, 65_535.0),
            CalcitNumericRefinement::Int32 => (f64::from(i32::MIN), f64::from(i32::MAX)),
            CalcitNumericRefinement::UInt32 => (0.0, f64::from(u32::MAX)),
            CalcitNumericRefinement::Int64 => (-9_007_199_254_740_991.0, 9_007_199_254_740_991.0),
            CalcitNumericRefinement::UInt64 => (0.0, 9_007_199_254_740_991.0),
            CalcitNumericRefinement::Float32 | CalcitNumericRefinement::Float64 | CalcitNumericRefinement::Char => unreachable!(),
          };
          self.emit_f64_int_range_check(value, min, max);
        }
      }
      self.emit(Instruction::LocalSet(result));
      self.emit(Instruction::End);
    }
    self.emit(Instruction::LocalGet(result));
    Ok(())
  }

  pub(super) fn emit_number_convert(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    name: &str,
    args: &[PerceusExpr],
  ) -> Result<(), PerceusCodegenError> {
    self.expect_arity(name, args, 1)?;
    let refinement = numeric_refinement_for_core_converter(name).expect("matched numeric converter");
    let fallback_res = CalcitTypeAnnotation::TypeRef(
      Arc::from("calcit.core/Result"),
      Arc::new(vec![
        Arc::new(CalcitTypeAnnotation::Numeric(refinement)),
        Arc::new(CalcitTypeAnnotation::String),
      ]),
    );
    let res_layout = self
      .resolve_enum_layout(None, expr_ty, None)
      .or_else(|_| self.resolve_enum_layout(None, &fallback_res, None))?
      .clone();
    let ok_idx = res_layout
      .resolve_variant_index(&EdnTag::new("ok"), Some(0))
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "Result layout missing `:ok`"))?;
    let err_idx = res_layout
      .resolve_variant_index(&EdnTag::new("err"), Some(1))
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "Result layout missing `:err`"))?;

    self.emit_expr(&args[0])?;
    let n_tmp = self.alloc_local(ValType::F64);
    self.emit(Instruction::LocalSet(n_tmp));

    match name {
      "number->float64" => {
        // `CalcitNumericRefinement::Float64::accepts` accepts every `Number`, including `NaN`.
        self.emit(Instruction::I32Const(1));
      }
      "number->float32" => {
        // Matches `!value.is_nan() && (value as f32) as f64 == value`:
        // `f64.eq` rejects `NaN`, accepts `+-inf`, and accepts exact finite values only.
        self.emit(Instruction::LocalGet(n_tmp));
        self.emit(Instruction::F32DemoteF64);
        self.emit(Instruction::F64PromoteF32);
        self.emit(Instruction::LocalGet(n_tmp));
        self.emit(Instruction::F64Eq);
      }
      _ => {
        let (min_v, max_v) = match name {
          "number->int8" => (-128.0, 127.0),
          "number->int16" => (-32768.0, 32767.0),
          "number->int32" => (-2147483648.0, 2147483647.0),
          "number->int64" => (-9007199254740991.0, 9007199254740991.0),
          "number->uint8" => (0.0, 255.0),
          "number->uint16" => (0.0, 65535.0),
          "number->uint32" => (0.0, 4294967295.0),
          _ => (0.0, 9007199254740991.0),
        };
        self.emit_f64_int_range_check(n_tmp, min_v, max_v);
      }
    }

    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    self.block_depth += 1;
    self.emit_alloc_single_payload_enum(&res_layout, ok_idx, n_tmp, ValType::F64);
    self.emit(Instruction::Else);
    let err_msg = format!("{name}: value out of range");
    let err_tmp = self.emit_str_from_rodata_local(err_msg.as_bytes());
    self.emit_alloc_single_payload_enum(&res_layout, err_idx, err_tmp, ValType::I32);
    self.emit(Instruction::End);
    self.block_depth -= 1;
    Ok(())
  }
}
