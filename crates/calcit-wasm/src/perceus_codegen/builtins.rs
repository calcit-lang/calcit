//! Builtin proc, method, and core-intrinsic call dispatchers for [`FnCodegen`].

use super::*;

impl<'a> FnCodegen<'a> {
  pub(super) fn emit_call_proc(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    proc: CalcitProc,
    args: &[PerceusExpr],
  ) -> Result<(), PerceusCodegenError> {
    match proc {
      CalcitProc::NativeAdd => {
        if args.len() == 2
          && let Some(kind) = self.common_widening_i64_kind(args, true)
        {
          self.emit_native_numeric_expr(&args[0], kind)?;
          self.emit_native_numeric_expr(&args[1], kind)?;
          self.emit(kind.add_instr());
          self.emit_native_to_f64(kind);
          Ok(())
        } else {
          self.emit_f64_binop(args, Instruction::F64Add, "&+")
        }
      }
      CalcitProc::NativeMinus => {
        if args.len() == 1 {
          if let Some(kind) = self.widening_i64_unary_kind(&args[0]) {
            self.emit(Instruction::I64Const(0));
            self.emit_native_numeric_expr(&args[0], kind)?;
            self.emit(Instruction::I64Sub);
            self.emit_native_to_f64(kind);
            Ok(())
          } else {
            self.emit_expr(&args[0])?;
            self.emit(Instruction::F64Neg);
            Ok(())
          }
        } else if args.len() == 2
          && let Some(kind) = self.common_widening_i64_kind(args, false)
        {
          self.emit_native_numeric_expr(&args[0], kind)?;
          self.emit_native_numeric_expr(&args[1], kind)?;
          self.emit(kind.sub_instr());
          self.emit_native_to_f64(kind);
          Ok(())
        } else {
          self.emit_f64_binop(args, Instruction::F64Sub, "&-")
        }
      }
      CalcitProc::NativeMultiply => {
        if args.len() == 2
          && let Some(kind) = self.common_widening_i64_mul_kind(args)
        {
          self.emit_native_numeric_expr(&args[0], kind)?;
          self.emit_native_numeric_expr(&args[1], kind)?;
          self.emit(kind.mul_instr());
          self.emit_native_to_f64(kind);
          Ok(())
        } else {
          self.emit_f64_binop(args, Instruction::F64Mul, "&*")
        }
      }
      CalcitProc::NativeDivide => self.emit_f64_binop(args, Instruction::F64Div, "&/"),
      CalcitProc::Floor => self.emit_f64_unop(args, Instruction::F64Floor, "floor"),
      CalcitProc::Ceil => self.emit_f64_unop(args, Instruction::F64Ceil, "ceil"),
      CalcitProc::Round => {
        self.expect_arity("round", args, 1)?;
        self.emit_expr(&args[0])?;
        self.emit_round_half_away_from_zero();
        Ok(())
      }
      CalcitProc::Sqrt => self.emit_f64_unop(args, Instruction::F64Sqrt, "sqrt"),
      CalcitProc::Sin => {
        self.expect_arity("sin", args, 1)?;
        self.emit_expr(&args[0])?;
        self.emit(Instruction::Call(FN_SIN_F64));
        Ok(())
      }
      CalcitProc::Cos => {
        self.expect_arity("cos", args, 1)?;
        self.emit_expr(&args[0])?;
        self.emit(Instruction::Call(FN_COS_F64));
        Ok(())
      }
      CalcitProc::NativeNumberRem => {
        self.expect_arity("&number:rem", args, 2)?;
        self.emit_number_rem_checked(&args[0], &args[1])
      }
      CalcitProc::NativeNumberDisplayBy => {
        self.expect_arity("&number:display-by", args, 2)?;
        self.emit_number_display_by(&args[0], &args[1])
      }
      CalcitProc::NativeNumberFormat => {
        self.expect_arity("&number:format", args, 2)?;
        self.emit_number_format(&args[0], &args[1])
      }
      CalcitProc::NativeNumberFract => {
        self.expect_arity("&number:fract", args, 1)?;
        self.emit_expr(&args[0])?;
        let a = self.alloc_local(ValType::F64);
        self.emit(Instruction::LocalTee(a));
        self.emit(Instruction::LocalGet(a));
        self.emit(Instruction::F64Floor);
        self.emit(Instruction::F64Sub);
        Ok(())
      }
      CalcitProc::NativeLessThan => self.emit_numeric_cmp(args, NativeCmpOp::Lt, Instruction::F64Lt, "&<"),
      CalcitProc::NativeGreaterThan => self.emit_numeric_cmp(args, NativeCmpOp::Gt, Instruction::F64Gt, "&>"),
      CalcitProc::NativeEquals => self.emit_equals_proc(args),
      CalcitProc::Identical => {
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
          for (arg, eff, vt) in [(&args[0], &eff_a, lhs_ty), (&args[1], &eff_b, rhs_ty)] {
            self.emit_expr(arg)?;
            if effective_ownership(arg.ownership, eff.as_ref()).is_heap_managed() && vt == ValType::I32 {
              self.emit(Instruction::Call(FN_RC_DROP));
            } else {
              self.emit(Instruction::Drop);
            }
          }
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
              if (eff_a.resolve_to_fn().is_some()
                || matches!(eff_a.as_ref(), CalcitTypeAnnotation::DynFn | CalcitTypeAnnotation::Dynamic))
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
      CalcitProc::Not => {
        self.expect_arity("not", args, 1)?;
        self.emit_expr(&args[0])?;
        self.emit(Instruction::I32Eqz);
        Ok(())
      }
      CalcitProc::BitAnd => self.emit_i32_bit_binop(args, Instruction::I32And, "bit-and"),
      CalcitProc::BitOr => self.emit_i32_bit_binop(args, Instruction::I32Or, "bit-or"),
      CalcitProc::BitXor => self.emit_i32_bit_binop(args, Instruction::I32Xor, "bit-xor"),
      CalcitProc::BitShl => self.emit_i32_bit_binop(args, Instruction::I32Shl, "bit-shl"),
      CalcitProc::BitShr => self.emit_i32_bit_binop(args, Instruction::I32ShrS, "bit-shr"),
      CalcitProc::BitNot => {
        self.expect_arity("bit-not", args, 1)?;
        if self.expr_is_signed_i32_proven(&args[0]) {
          self.emit_native_numeric_expr(&args[0], NativeNumericKind::I32S)?;
        } else {
          self.emit_expr(&args[0])?;
          self.emit_f64_to_i32_checked();
        }
        self.emit(Instruction::I32Const(-1));
        self.emit(Instruction::I32Xor);
        self.emit(Instruction::F64ConvertI32S);
        Ok(())
      }
      CalcitProc::NativeCompare => {
        self.expect_arity("&compare", args, 2)?;
        self.emit_generic_compare(&args[0], &args[1])
      }
      CalcitProc::NativeHash => {
        self.expect_arity("&hash", args, 1)?;
        self.emit_hash_proc(&args[0])
      }
      CalcitProc::TypeOf => {
        self.expect_arity("type-of", args, 1)?;
        self.emit_type_of(&args[0])
      }
      // String primitives
      CalcitProc::NativeStrConcat => {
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
          } else {
            self.emit_local_to_str(raw_a, eff_a.as_ref(), true, true)?
          };
          let str_b = if b_is_str {
            if args[1].borrowed {
              self.emit(Instruction::LocalGet(raw_b));
              self.emit(Instruction::Call(FN_RC_DUP));
            }
            raw_b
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
      CalcitProc::NativeStrCount => {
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
      CalcitProc::NativeStrUtf8ByteCount => {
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
      CalcitProc::NativeStrEmpty => {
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
      // List primitives
      CalcitProc::List => self.emit_list_literal(expr_ty, None, args),
      CalcitProc::NativeListCount => {
        self.expect_arity("&list:count", args, 1)?;
        self.emit_list_count(&args[0])
      }
      CalcitProc::NativeListEmpty => {
        self.expect_arity("&list:empty?", args, 1)?;
        self.emit_list_empty(&args[0])
      }
      CalcitProc::Append | CalcitProc::NativeListAppend => {
        self.expect_arity("append", args, 2)?;
        self.emit_list_push(&args[0], &args[1], false)
      }
      CalcitProc::Prepend | CalcitProc::NativeListPrepend => {
        self.expect_arity("prepend", args, 2)?;
        self.emit_list_push(&args[0], &args[1], true)
      }
      CalcitProc::NativeListNth => {
        self.expect_arity("&list:nth", args, 2)?;
        let xs_eff = self.effective_type(&args[0]);
        let returns_option =
          expr_ty.is_option_type() && extract_list_elem_type(xs_eff.as_ref()).is_none_or(|et| et.as_ref() != expr_ty);
        if returns_option {
          self.emit_list_nth_optional(expr_ty, &args[0], &args[1])
        } else {
          self.emit_list_nth_unchecked(expr_ty, &args[0], &args[1])
        }
      }
      CalcitProc::NativeListFirst => {
        self.expect_arity("&list:first", args, 1)?;
        self.emit_list_edge_optional(expr_ty, &args[0], false)
      }
      CalcitProc::NativeListLast => {
        self.expect_arity("&list:last", args, 1)?;
        self.emit_list_edge_optional(expr_ty, &args[0], true)
      }
      CalcitProc::NativeListRest => {
        self.expect_arity("&list:rest", args, 1)?;
        self.emit_list_rest(expr_ty, &args[0])
      }
      CalcitProc::Foldl | CalcitProc::NativeListFoldl => {
        self.expect_arity("foldl", args, 3)?;
        self.emit_list_foldl(expr_ty, &args[0], &args[1], &args[2])
      }
      CalcitProc::NativeListFoldlShortcut => {
        self.expect_arity("&list:foldl-shortcut", args, 4)?;
        self.emit_fold_shortcut(expr_ty, &args[0], &args[1], &args[2], &args[3], false)
      }
      // Set primitives
      CalcitProc::Set => self.emit_set_literal(expr_ty, None, args),
      CalcitProc::NativeSetCount => {
        self.expect_arity("&set:count", args, 1)?;
        self.emit_list_count(&args[0])
      }
      CalcitProc::NativeSetEmpty => {
        self.expect_arity("&set:empty?", args, 1)?;
        self.emit_list_empty(&args[0])
      }
      CalcitProc::NativeSetIncludes => {
        self.expect_arity("&set:includes?", args, 2)?;
        self.emit_set_contains(&args[0], &args[1])
      }
      CalcitProc::NativeInclude => {
        if args.len() < 2 {
          return Err(PerceusCodegenError::new(
            self.owner,
            format!("`&include` expects at least 2 arguments, got {}", args.len()),
          ));
        }
        self.emit_set_include(expr_ty, &args[0], &args[1..])
      }
      CalcitProc::NativeExclude => {
        if args.len() < 2 {
          return Err(PerceusCodegenError::new(
            self.owner,
            format!("`&exclude` expects at least 2 arguments, got {}", args.len()),
          ));
        }
        self.emit_set_exclude(&args[0], &args[1..])
      }
      // Map primitives
      CalcitProc::NativeMap => {
        if !args.len().is_multiple_of(2) {
          return Err(PerceusCodegenError::new(
            self.owner,
            format!("`&{{}}` expects an even number of key/value arguments, got {}", args.len()),
          ));
        }
        let pairs: Vec<(&PerceusExpr, &PerceusExpr)> = args.as_chunks::<2>().0.iter().map(|p| (&p[0], &p[1])).collect();
        let (kt, vt) = extract_map_kv_types(expr_ty)
          .unwrap_or_else(|| (Arc::new(CalcitTypeAnnotation::Never), Arc::new(CalcitTypeAnnotation::Never)));
        self.emit_map_literal(expr_ty, kt.as_ref(), vt.as_ref(), &pairs)
      }
      CalcitProc::NativeMapCount => {
        self.expect_arity("&map:count", args, 1)?;
        self.emit_list_count(&args[0])
      }
      CalcitProc::NativeMapEmpty => {
        self.expect_arity("&map:empty?", args, 1)?;
        self.emit_list_empty(&args[0])
      }
      CalcitProc::NativeMapGet => {
        self.expect_arity("&map:get", args, 2)?;
        self.emit_map_get_optional(expr_ty, &args[0], &args[1])
      }
      CalcitProc::NativeMapContains => {
        self.expect_arity("&map:contains?", args, 2)?;
        self.emit_map_contains(&args[0], &args[1])
      }
      CalcitProc::NativeMapAssoc => {
        if args.len() < 3 || args.len().is_multiple_of(2) {
          return Err(PerceusCodegenError::new(
            self.owner,
            format!("`&map:assoc` expects map plus key/value pairs, got {}", args.len()),
          ));
        }
        self.emit_map_assoc(expr_ty, &args[0], &args[1..])
      }
      CalcitProc::NativeMapDissoc => {
        if args.len() < 2 {
          return Err(PerceusCodegenError::new(
            self.owner,
            format!("`&map:dissoc` expects at least 2 arguments, got {}", args.len()),
          ));
        }
        self.emit_map_dissoc(&args[0], &args[1..])
      }
      // Static type predicates (e.g. emitted by `nth` / `get` lowering or `(:open :reflect)`)
      CalcitProc::NumberQuestion => {
        self.expect_arity("number?", args, 1)?;
        let eff = self.effective_type(&args[0]);
        let ok = matches!(eff.as_ref(), CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_));
        self.emit_static_type_predicate(&args[0], ok)
      }
      CalcitProc::BoolQuestion => {
        self.expect_arity("bool?", args, 1)?;
        let eff = self.effective_type(&args[0]);
        if matches!(eff.as_ref(), CalcitTypeAnnotation::Any | CalcitTypeAnnotation::Dynamic) {
          self.emit_any_type_predicate(&args[0], &CalcitTypeAnnotation::Bool)
        } else {
          self.emit_static_type_predicate(&args[0], matches!(eff.as_ref(), CalcitTypeAnnotation::Bool))
        }
      }
      CalcitProc::StringQuestion => {
        self.expect_arity("string?", args, 1)?;
        let eff = self.effective_type(&args[0]);
        if eff.resolve_to_union().is_some() && wasm_val_type(eff.as_ref()) == ValType::I32 {
          self.emit_union_descriptor_predicate(&args[0], DESC_STRING)
        } else {
          self.emit_static_type_predicate(&args[0], matches!(eff.as_ref(), CalcitTypeAnnotation::String))
        }
      }
      CalcitProc::ListQuestion | CalcitProc::NativeListQ => {
        self.expect_arity("list?", args, 1)?;
        let eff = self.effective_type(&args[0]);
        self.emit_static_type_predicate(
          &args[0],
          extract_list_elem_type(eff.as_ref()).is_some() || matches!(eff.as_ref(), CalcitTypeAnnotation::Tuple(_)),
        )
      }
      CalcitProc::MapQuestion => {
        self.expect_arity("map?", args, 1)?;
        let eff = self.effective_type(&args[0]);
        self.emit_static_type_predicate(&args[0], extract_map_kv_types(eff.as_ref()).is_some())
      }
      CalcitProc::SetQuestion => {
        self.expect_arity("set?", args, 1)?;
        let eff = self.effective_type(&args[0]);
        self.emit_static_type_predicate(&args[0], extract_set_elem_type(eff.as_ref()).is_some())
      }
      CalcitProc::FnQuestion => {
        self.expect_arity("fn?", args, 1)?;
        let eff = self.effective_type(&args[0]);
        self.emit_static_type_predicate(&args[0], eff.resolve_to_fn().is_some())
      }
      CalcitProc::TagQuestion => {
        self.expect_arity("tag?", args, 1)?;
        let eff = self.effective_type(&args[0]);
        if matches!(eff.as_ref(), CalcitTypeAnnotation::Any | CalcitTypeAnnotation::Dynamic) {
          self.emit_any_type_predicate(&args[0], &CalcitTypeAnnotation::Tag)
        } else {
          self.emit_static_type_predicate(&args[0], matches!(eff.as_ref(), CalcitTypeAnnotation::Tag))
        }
      }
      CalcitProc::TurnTag => Err(PerceusCodegenError::new(
        self.owner.to_owned(),
        format!(
          "E_WASM_TARGET: reachable `{}` cannot compile: E_WASM_TAG_CONVERSION: turn-tag/to-tag requires runtime tag interning, which WASM does not support",
          self.owner
        ),
      )),
      CalcitProc::TurnSymbol => {
        self.expect_arity("turn-symbol", args, 1)?;
        if let PerceusExprKind::Literal(TypedLiteral::Str(s)) = &args[0].kind {
          let id = self.registry.tag_ids.get(s.as_ref()).copied().unwrap_or(0);
          self.emit(Instruction::I32Const(id));
          Ok(())
        } else {
          let eff = self.effective_type(&args[0]);
          if matches!(eff.as_ref(), CalcitTypeAnnotation::Tag | CalcitTypeAnnotation::Symbol) {
            self.emit_expr(&args[0])
          } else {
            Err(PerceusCodegenError::new(
              self.owner.to_owned(),
              format!(
                "E_WASM_TARGET: reachable `{}` cannot compile: turn-symbol requires a static string literal, tag, or symbol on Perceus WASM, got `{eff}`",
                self.owner
              ),
            ))
          }
        }
      }
      CalcitProc::NilQuestion => {
        self.expect_arity("nil?", args, 1)?;
        let eff = self.effective_type(&args[0]);
        if let CalcitTypeAnnotation::Nullable(inner, _) = eff.as_ref() {
          let opt_ty = CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/Option"), Arc::new(vec![inner.clone()]));
          let opt_layout = self.resolve_enum_layout(None, &opt_ty, None)?;
          let none_idx = opt_layout.resolve_variant_index(&EdnTag::new("none"), None).unwrap_or(0) as i32;
          let ptr = self.alloc_local(ValType::I32);
          let is_nil = self.alloc_local(ValType::I32);
          self.emit_expr(&args[0])?;
          self.emit(Instruction::LocalTee(ptr));
          self.emit(Instruction::I32Load(mem_i32(8)));
          self.emit(Instruction::I32Const(none_idx));
          self.emit(Instruction::I32Eq);
          self.emit(Instruction::LocalSet(is_nil));
          if !args[0].borrowed {
            self.emit(Instruction::LocalGet(ptr));
            self.emit(Instruction::Call(FN_RC_DROP));
          }
          self.emit(Instruction::LocalGet(is_nil));
          return Ok(());
        }
        if matches!(eff.as_ref(), CalcitTypeAnnotation::TypeVar(_) | CalcitTypeAnnotation::Dynamic) {
          return Err(PerceusCodegenError::new(
            self.owner.to_owned(),
            format!("E_WASM_NIL_TYPE_EVIDENCE: nil? requires a statically proven argument type in the current scalar ABI, got `{eff}`"),
          ));
        }
        self.emit_static_type_predicate(&args[0], matches!(eff.as_ref(), CalcitTypeAnnotation::Nil))
      }
      CalcitProc::StructQuestion => {
        self.expect_arity("struct?", args, 1)?;
        let eff = self.effective_type(&args[0]);
        let ok = self.registry.resolve_struct_template(None, eff.as_ref()).is_some()
          || matches!(eff.as_ref(), CalcitTypeAnnotation::Custom(c) if matches!(c.as_ref(), calcit_core::Calcit::Tag(t) if t.ref_str() == "struct"));
        self.emit_static_type_predicate(&args[0], ok)
      }
      CalcitProc::EnumQuestion => {
        self.expect_arity("enum?", args, 1)?;
        let eff = self.effective_type(&args[0]);
        let ok = self.registry.resolve_enum_template(None, eff.as_ref()).is_some()
          || is_anonymous_enum_type_or_def(None, eff.as_ref())
          || matches!(eff.as_ref(), CalcitTypeAnnotation::Custom(c) if matches!(c.as_ref(), calcit_core::Calcit::Tag(t) if t.ref_str() == "enum"));
        self.emit_static_type_predicate(&args[0], ok)
      }
      CalcitProc::Raise => {
        if self.wasi && self.boundary == crate::WasmBoundary::Component {
          return crate::perceus_component::emit_component_raise_stderr(self, args);
        }
        for arg in args {
          let a_eff = self.effective_type(arg);
          self.emit_expr(arg)?;
          if effective_ownership(arg.ownership, a_eff.as_ref()).is_heap_managed() && wasm_val_type(a_eff.as_ref()) == ValType::I32 {
            self.emit(Instruction::Call(FN_RC_DROP));
          } else {
            self.emit(Instruction::Drop);
          }
        }
        self.emit(Instruction::Unreachable);
        Ok(())
      }
      CalcitProc::Unreachable | CalcitProc::NativeUnreachable | CalcitProc::Todo => {
        for arg in args {
          let a_eff = self.effective_type(arg);
          self.emit_expr(arg)?;
          if effective_ownership(arg.ownership, a_eff.as_ref()).is_heap_managed() && wasm_val_type(a_eff.as_ref()) == ValType::I32 {
            self.emit(Instruction::Call(FN_RC_DROP));
          } else {
            self.emit(Instruction::Drop);
          }
        }
        self.emit(Instruction::Unreachable);
        Ok(())
      }
      CalcitProc::Pow => {
        self.expect_arity("pow", args, 2)?;
        self.emit_expr(&args[0])?;
        self.emit_expr(&args[1])?;
        self.emit(Instruction::Call(FN_POW_F64));
        Ok(())
      }
      CalcitProc::IsInteger => {
        self.expect_arity("integer?", args, 1)?;
        self.emit_expr(&args[0])?;
        let n_tmp = self.alloc_local(ValType::F64);
        self.emit(Instruction::LocalTee(n_tmp));
        self.emit(Instruction::LocalGet(n_tmp));
        self.emit(Instruction::F64Trunc);
        self.emit(Instruction::F64Eq);
        self.emit(Instruction::LocalGet(n_tmp));
        self.emit(Instruction::F64Abs);
        self.emit(Instruction::F64Const(Ieee64::from(f64::INFINITY)));
        self.emit(Instruction::F64Ne);
        self.emit(Instruction::I32And);
        Ok(())
      }
      CalcitProc::NativeNumberFits => {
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
              self.emit(Instruction::LocalGet(value));
              self.emit(Instruction::F64Const(Ieee64::from(0.0)));
              self.emit(Instruction::F64Ge);
              self.emit(Instruction::LocalGet(value));
              self.emit(Instruction::F64Const(Ieee64::from(0x10_FFFF as f64)));
              self.emit(Instruction::F64Le);
              self.emit(Instruction::I32And);
              self.emit(Instruction::LocalGet(value));
              self.emit(Instruction::F64Trunc);
              self.emit(Instruction::LocalGet(value));
              self.emit(Instruction::F64Eq);
              self.emit(Instruction::I32And);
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
              self.emit(Instruction::LocalGet(value));
              self.emit(Instruction::F64Const(Ieee64::from(min)));
              self.emit(Instruction::F64Ge);
              self.emit(Instruction::LocalGet(value));
              self.emit(Instruction::F64Const(Ieee64::from(max)));
              self.emit(Instruction::F64Le);
              self.emit(Instruction::I32And);
              self.emit(Instruction::LocalGet(value));
              self.emit(Instruction::F64Trunc);
              self.emit(Instruction::LocalGet(value));
              self.emit(Instruction::F64Eq);
              self.emit(Instruction::I32And);
            }
          }
          self.emit(Instruction::LocalSet(result));
          self.emit(Instruction::End);
        }
        self.emit(Instruction::LocalGet(result));
        Ok(())
      }
      CalcitProc::NativeStr => {
        if args.is_empty() {
          return Err(PerceusCodegenError::new(self.owner, "`&str` expects at least 1 argument"));
        }
        let eff = self.effective_type(&args[0]);
        self.emit_expr(&args[0])?;
        let v_ty = wasm_val_type(eff.as_ref());
        let tmp = self.alloc_local(v_ty);
        self.emit(Instruction::LocalSet(tmp));
        for extra in &args[1..] {
          let e_eff = self.effective_type(extra);
          self.emit_expr(extra)?;
          if effective_ownership(extra.ownership, e_eff.as_ref()).is_heap_managed() && wasm_val_type(e_eff.as_ref()) == ValType::I32 {
            self.emit(Instruction::Call(FN_RC_DROP));
          } else {
            self.emit(Instruction::Drop);
          }
        }
        let s_tmp = self.emit_local_to_str(tmp, eff.as_ref(), true, true)?;
        self.emit(Instruction::LocalGet(s_tmp));
        Ok(())
      }
      CalcitProc::TurnString => {
        self.expect_arity("&turn-string", args, 1)?;
        let eff = self.effective_type(&args[0]);
        self.emit_expr(&args[0])?;
        let v_ty = wasm_val_type(eff.as_ref());
        let tmp = self.alloc_local(v_ty);
        self.emit(Instruction::LocalSet(tmp));
        let s_tmp = self.emit_local_to_str(tmp, eff.as_ref(), false, false)?;
        self.emit(Instruction::LocalGet(s_tmp));
        Ok(())
      }
      CalcitProc::NativeStrSlice => self.emit_str_slice(args),
      CalcitProc::NativeStrRest => {
        self.expect_arity("&str:rest", args, 1)?;
        self.emit_str_rest(&args[0])
      }
      CalcitProc::NativeStrFirst => {
        self.expect_arity("&str:first", args, 1)?;
        self.emit_str_nth_or_first(expr_ty, &args[0], None)
      }
      CalcitProc::NativeStrNth => {
        self.expect_arity("&str:nth", args, 2)?;
        self.emit_str_nth_or_first(expr_ty, &args[0], Some(&args[1]))
      }
      CalcitProc::NativeStrContains => {
        self.expect_arity("&str:contains?", args, 2)?;
        self.emit_str_contains_index(&args[0], &args[1])
      }
      CalcitProc::NativeStrIncludes => {
        self.expect_arity("&str:includes?", args, 2)?;
        self.emit_str_includes(&args[0], &args[1])
      }
      CalcitProc::StartsWith => {
        self.expect_arity("starts-with?", args, 2)?;
        self.emit_str_affix(&args[0], &args[1], false)
      }
      CalcitProc::EndsWith => {
        self.expect_arity("ends-with?", args, 2)?;
        self.emit_str_affix(&args[0], &args[1], true)
      }
      CalcitProc::NativeStrFindIndex => {
        self.expect_arity("&str:find-index", args, 2)?;
        self.emit_str_find_index(&args[0], &args[1])
      }
      CalcitProc::NativeStrReplace => {
        self.expect_arity("&str:replace", args, 3)?;
        self.emit_str_replace(&args[0], &args[1], &args[2])
      }
      CalcitProc::Trim => self.emit_str_trim(args),
      CalcitProc::NativeStrCompare => {
        self.expect_arity("&str:compare", args, 2)?;
        self.emit_str_compare(&args[0], &args[1])
      }
      CalcitProc::NativeListAssoc => {
        self.expect_arity("&list:assoc", args, 3)?;
        self.emit_list_assoc(expr_ty, &args[0], &args[1], &args[2])
      }
      CalcitProc::NativeListDissoc => {
        self.expect_arity("&list:dissoc", args, 2)?;
        self.emit_list_dissoc(&args[0], &args[1])
      }
      CalcitProc::NativeListSlice => self.emit_list_slice(args),
      CalcitProc::NativeListConcat => self.emit_list_concat(expr_ty, args),
      CalcitProc::NativeListReverse => {
        self.expect_arity("&list:reverse", args, 1)?;
        self.emit_list_reverse(&args[0])
      }
      CalcitProc::NativeListContains => {
        self.expect_arity("&list:contains?", args, 2)?;
        self.emit_list_contains_index(&args[0], &args[1])
      }
      CalcitProc::NativeListIncludes => {
        self.expect_arity("&list:includes?", args, 2)?;
        self.emit_list_includes(&args[0], &args[1])
      }
      CalcitProc::NativeUnion => {
        self.expect_arity("&union", args, 2)?;
        self.emit_set_union(expr_ty, &args[0], &args[1])
      }
      CalcitProc::NativeDifference => {
        self.expect_arity("&difference", args, 2)?;
        self.emit_set_difference(&args[0], &args[1])
      }
      CalcitProc::NativeSetIntersection => {
        self.expect_arity("&set:intersection", args, 2)?;
        self.emit_set_intersection(expr_ty, &args[0], &args[1])
      }
      CalcitProc::NativeMerge => {
        self.expect_arity("&merge", args, 2)?;
        self.emit_map_merge(expr_ty, &args[0], &args[1])
      }
      CalcitProc::Ref => self.emit_ref_new(expr_ty, args),
      CalcitProc::AtomDeref => {
        self.expect_arity("&atom:deref", args, 1)?;
        self.emit_ref_deref(expr_ty, &args[0])
      }
      CalcitProc::CharFromCode => {
        self.expect_arity("char-from-code", args, 1)?;
        self.emit_char_from_code(&args[0])
      }
      CalcitProc::GetCharCode => {
        self.expect_arity("get-char-code", args, 1)?;
        self.emit_get_char_code(&args[0])
      }
      CalcitProc::IsBlank => {
        self.expect_arity("blank?", args, 1)?;
        self.emit_str_is_blank(&args[0])
      }
      CalcitProc::Split => {
        self.expect_arity("split", args, 2)?;
        self.emit_str_split(&args[0], &args[1], false)
      }
      CalcitProc::SplitLines => {
        self.expect_arity("split-lines", args, 1)?;
        self.emit_str_split_lines(&args[0])
      }
      CalcitProc::NativeStrEscape => {
        self.expect_arity("&str:escape", args, 1)?;
        self.emit_str_escape(&args[0])
      }
      CalcitProc::NativeStrPadLeft => {
        self.expect_arity("&str:pad-left", args, 3)?;
        self.emit_str_pad(&args[0], &args[1], &args[2], true)
      }
      CalcitProc::NativeStrPadRight => {
        self.expect_arity("&str:pad-right", args, 3)?;
        self.emit_str_pad(&args[0], &args[1], &args[2], false)
      }
      CalcitProc::Range | CalcitProc::NativeListRange => self.emit_list_range(args),
      CalcitProc::Sort | CalcitProc::NativeListSort => self.emit_list_sort(args),
      CalcitProc::Butlast | CalcitProc::NativeListButlast => {
        self.expect_arity("butlast", args, 1)?;
        self.emit_list_butlast(&args[0])
      }
      CalcitProc::NativeListAssocBefore => {
        self.expect_arity("&list:assoc-before", args, 3)?;
        self.emit_list_assoc_neighbor(expr_ty, &args[0], &args[1], &args[2], false)
      }
      CalcitProc::NativeListAssocAfter => {
        self.expect_arity("&list:assoc-after", args, 3)?;
        self.emit_list_assoc_neighbor(expr_ty, &args[0], &args[1], &args[2], true)
      }
      CalcitProc::NativeMapIncludes => {
        self.expect_arity("&map:includes?", args, 2)?;
        self.emit_map_includes(&args[0], &args[1])
      }
      CalcitProc::NativeMapKeys => {
        self.expect_arity("&map:keys", args, 1)?;
        self.emit_map_keys(expr_ty, &args[0])
      }
      CalcitProc::NativeMapFoldKv => {
        self.expect_arity("&map:fold-kv", args, 3)?;
        self.emit_map_fold_kv(expr_ty, &args[0], &args[1], &args[2])
      }
      CalcitProc::NativeListDistinct => {
        self.expect_arity("&list:distinct", args, 1)?;
        self.emit_list_distinct(expr_ty, &args[0])
      }
      CalcitProc::NativeMapVals => {
        self.expect_arity("&map:vals", args, 1)?;
        self.emit_map_vals(expr_ty, &args[0])
      }
      CalcitProc::NativeMapCommonKeys => {
        self.expect_arity("&map:common-keys", args, 2)?;
        self.emit_map_key_set_diff(expr_ty, &args[0], &args[1], true)
      }
      CalcitProc::NativeMapDiffKeys => {
        self.expect_arity("&map:diff-keys", args, 2)?;
        self.emit_map_key_set_diff(expr_ty, &args[0], &args[1], false)
      }
      CalcitProc::NativeMapDiffNew => {
        self.expect_arity("&map:diff-new", args, 2)?;
        self.emit_map_diff_new(expr_ty, &args[0], &args[1])
      }
      CalcitProc::NativeMapDiffTriple => {
        self.expect_arity("&map:diff-triple", args, 2)?;
        self.emit_map_diff_triple(expr_ty, &args[0], &args[1])
      }
      CalcitProc::ToPairs => {
        self.expect_arity("to-pairs", args, 1)?;
        self.emit_map_to_pairs(expr_ty, &args[0], true)
      }
      CalcitProc::NativeMapToList => {
        self.expect_arity("&map:to-list", args, 1)?;
        self.emit_map_to_pairs(expr_ty, &args[0], false)
      }
      CalcitProc::NativeSetToList => {
        self.expect_arity("&set:to-list", args, 1)?;
        self.emit_set_to_list(&args[0])
      }
      CalcitProc::NativeListToSet => {
        self.expect_arity("&list:to-set", args, 1)?;
        self.emit_list_to_set(expr_ty, &args[0])
      }
      CalcitProc::NativeSetDestruct => {
        self.expect_arity("&set:destruct", args, 1)?;
        self.emit_set_destruct(expr_ty, &args[0])
      }
      CalcitProc::NativeMapDestruct => {
        self.expect_arity("&map:destruct", args, 1)?;
        self.emit_map_destruct(expr_ty, &args[0])
      }
      CalcitProc::ParseFloat => {
        self.expect_arity("&parse-float", args, 1)?;
        self.emit_parse_float_option(expr_ty, &args[0])
      }
      CalcitProc::NativeEnumDefinition => {
        self.expect_arity("&enum:definition", args, 1)?;
        self.emit_enum_definition(expr_ty, &args[0])
      }
      CalcitProc::NativeBufListNew => {
        self.expect_arity("&buf-list:new", args, 0)?;
        self.emit_buf_list_new()
      }
      CalcitProc::NativeBufListPush => {
        self.expect_arity("&buf-list:push", args, 2)?;
        self.emit_buf_list_push(&args[0], &args[1])
      }
      CalcitProc::NativeBufListConcat => {
        self.expect_arity("&buf-list:concat", args, 2)?;
        self.emit_buf_list_concat(&args[0], &args[1])
      }
      CalcitProc::NativeBufListCount => {
        self.expect_arity("&buf-list:count", args, 1)?;
        self.emit_buf_list_count(&args[0])
      }
      CalcitProc::NativeBufListToList => {
        self.expect_arity("&buf-list:to-list", args, 1)?;
        self.emit_buf_list_to_list(&args[0])
      }
      CalcitProc::NativeBuffer => self.emit_buffer_new(args),
      CalcitProc::NativeBufferCount => {
        self.expect_arity("&buffer:count", args, 1)?;
        self.emit_call_proc(expr_ty, CalcitProc::NativeStrUtf8ByteCount, args)
      }
      CalcitProc::NativeBufferFromUtf8 => {
        self.expect_arity("&buffer:from-utf8", args, 1)?;
        self.emit_buffer_recode(&args[0], DESC_BUFFER)
      }
      CalcitProc::NativeBufferToUtf8 => {
        self.expect_arity("&buffer:to-utf8", args, 2)?;
        self.emit_expr(&args[0])?;
        self.emit(Instruction::Drop);
        self.emit_buffer_to_utf8(expr_ty, &args[1])
      }
      CalcitProc::NativeEnum => {
        if args.is_empty() {
          return Err(PerceusCodegenError::new(self.owner, "`&::` expects at least 1 tag argument"));
        }
        if let PerceusExprKind::Literal(TypedLiteral::Tag(t)) = &args[0].kind {
          self.emit_anon_enum_construct(t, &args[1..], None)
        } else {
          self.emit_anon_enum_dynamic_tag(&args[0], &args[1..])
        }
      }
      CalcitProc::NativeEnumCount => {
        self.expect_arity("&enum:count", args, 1)?;
        self.emit_enum_count_proc(&args[0])
      }
      CalcitProc::NativeEnumNth => {
        self.expect_arity("&enum:nth", args, 2)?;
        self.emit_enum_nth_proc(expr_ty, &args[0], &args[1])
      }
      CalcitProc::NativeEnumAssoc => {
        self.expect_arity("&enum:assoc", args, 3)?;
        self.emit_enum_assoc_proc(&args[0], &args[1], &args[2])
      }
      CalcitProc::NativeStructToMap => {
        self.expect_arity("&struct:to-map", args, 1)?;
        self.emit_struct_to_map(expr_ty, &args[0])
      }
      CalcitProc::NativeStructTryToMap => Err(PerceusCodegenError::new(
        self.owner,
        "E_WASM_TARGET: `&struct:try-to-map` / `try-struct->map` is not supported in WASM",
      )),
      CalcitProc::NativeStructTryWith => self.emit_struct_try_with(expr_ty, args),
      CalcitProc::NativeStructGetName => {
        self.expect_arity("&struct:get-name", args, 1)?;
        self.emit_struct_get_name(&args[0])
      }
      CalcitProc::NativeStructFieldTag => {
        self.expect_arity("&struct:field-tag", args, 2)?;
        self.emit_struct_field_tag(&args[0], &args[1])
      }
      CalcitProc::NativeStructMatches => {
        self.expect_arity("&struct:matches?", args, 2)?;
        self.emit_struct_matches(&args[0], &args[1])
      }
      CalcitProc::NativeStructDefinition => {
        self.expect_arity("&struct:definition", args, 1)?;
        self.emit_struct_definition(expr_ty, &args[0])
      }
      CalcitProc::NativeStructCount => {
        self.expect_arity("&struct:count", args, 1)?;
        self.emit_core_call(expr_ty, "count", args)
      }
      CalcitProc::NativeStructContains => {
        self.expect_arity("&struct:contains?", args, 2)?;
        self.emit_struct_contains_field(&args[0], &args[1])
      }
      CalcitProc::NativeAssertTraits => {
        if args.is_empty() {
          return Err(PerceusCodegenError::new(self.owner, "`&assert-traits` expects at least 1 argument"));
        }
        self.emit_expr(&args[0])?;
        let eff0 = self.effective_type(&args[0]);
        let v_ty = wasm_val_type(eff0.as_ref());
        let tmp = self.alloc_local(v_ty);
        self.emit(Instruction::LocalSet(tmp));
        for extra in &args[1..] {
          let e_eff = self.effective_type(extra);
          self.emit_expr(extra)?;
          if effective_ownership(extra.ownership, e_eff.as_ref()).is_heap_managed() && wasm_val_type(e_eff.as_ref()) == ValType::I32 {
            self.emit(Instruction::Call(FN_RC_DROP));
          } else {
            self.emit(Instruction::Drop);
          }
        }
        self.emit(Instruction::LocalGet(tmp));
        Ok(())
      }
      other => {
        if crate::perceus_codecs::try_emit_codec_proc(self, expr_ty, other, args)? {
          return Ok(());
        }
        if crate::perceus_component::try_emit_wasi_proc(self, expr_ty, other, args)? {
          return Ok(());
        }
        Err(PerceusCodegenError::new(
          self.owner,
          format!("unsupported CalcitProc `{other}` in Perceus RC WASM prototype backend"),
        ))
      }
    }
  }

  pub(super) fn emit_call_method(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    trait_hint: Option<&CalcitTrait>,
    receiver: &PerceusExpr,
    method: &str,
    args: &[PerceusExpr],
  ) -> Result<(), PerceusCodegenError> {
    let clean_method = method.trim_start_matches('.').trim_start_matches(':');
    let recv_eff = self.effective_type(receiver);
    let recv_ty = recv_eff.as_ref();

    if let CalcitTypeAnnotation::DynTrait(recv_trait) = recv_ty {
      let trait_key = self.registry.trait_canonical_key(recv_trait);
      let slots = self.registry.trait_method_slots(recv_trait);
      let (slot_idx, slot) = slots
        .iter()
        .enumerate()
        .find(|(_, s)| s.method_name == clean_method)
        .ok_or_else(|| {
          PerceusCodegenError::new(
            self.owner,
            format!("trait `{trait_key}` has no object-safe method `.{clean_method}`"),
          )
        })?;
      let method_sig = &slot.method_sig;
      if args.len() + 1 != method_sig.arg_types.len() {
        return Err(PerceusCodegenError::new(
          self.owner,
          format!(
            "dyn trait method `.{clean_method}` expects {} arguments (excluding receiver), got {}",
            method_sig.arg_types.len().saturating_sub(1),
            args.len()
          ),
        ));
      }
      let Some(info) = self.registry.dyn_traits.get(&trait_key) else {
        self.emit_expr(receiver)?;
        self.emit(Instruction::Call(FN_RC_DROP));
        for arg in args {
          self.emit_expr(arg)?;
          if arg.ownership.is_heap_managed() {
            self.emit(Instruction::Call(FN_RC_DROP));
          } else {
            self.emit(Instruction::Drop);
          }
        }
        self.emit(Instruction::Unreachable);
        return Ok(());
      };
      if info.vtables.is_empty() {
        self.emit_expr(receiver)?;
        self.emit(Instruction::Call(FN_RC_DROP));
        for arg in args {
          self.emit_expr(arg)?;
          if arg.ownership.is_heap_managed() {
            self.emit(Instruction::Call(FN_RC_DROP));
          } else {
            self.emit(Instruction::Drop);
          }
        }
        self.emit(Instruction::Unreachable);
        return Ok(());
      }

      let mut sig_params = Vec::with_capacity(method_sig.arg_types.len());
      sig_params.push(ValType::I32);
      for arg_ty in method_sig.arg_types.iter().skip(1) {
        sig_params.push(wasm_val_type(arg_ty.as_ref()));
      }
      let ret_val_ty = wasm_val_type(method_sig.return_type.as_ref());
      let sig_idx = self.intern_sig(sig_params, vec![ret_val_ty]);

      self.emit_expr(receiver)?;
      let dyn_tmp = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalSet(dyn_tmp));

      let mut arg_tmps = Vec::with_capacity(args.len());
      for (i, arg) in args.iter().enumerate() {
        let a_ty = wasm_val_type(method_sig.arg_types[i + 1].as_ref());
        self.emit_expr(arg)?;
        let tmp = self.alloc_local(a_ty);
        self.emit(Instruction::LocalSet(tmp));
        arg_tmps.push(tmp);
      }

      self.emit(Instruction::LocalGet(dyn_tmp));
      for tmp in arg_tmps {
        self.emit(Instruction::LocalGet(tmp));
      }
      self.emit(Instruction::LocalGet(dyn_tmp));
      self.emit(Instruction::I32Load(mem_i32(8)));
      if info.methods.len() > 1 {
        self.emit(Instruction::I32Const(info.methods.len() as i32));
        self.emit(Instruction::I32Mul);
      }
      let base_plus_slot = (info.table_base as i32) + (slot_idx as i32);
      if base_plus_slot != 0 {
        self.emit(Instruction::I32Const(base_plus_slot));
        self.emit(Instruction::I32Add);
      }
      self.emit(Instruction::CallIndirect {
        type_index: sig_idx,
        table_index: 0,
      });
      return Ok(());
    }

    let trait_hint_key = trait_hint.map(|t| self.registry.trait_canonical_key(t));
    if let Some(target) = self
      .registry
      .lookup_impl_method_target(recv_ty, trait_hint_key.as_deref(), clean_method)
    {
      let info = match target {
        ImplMethodTarget::ImplFn(idx) => self.impl_fns.get(*idx),
        ImplMethodTarget::UserFn(ns, def) => self.user_fns.get(&(ns.clone(), def.clone())),
      }
      .ok_or_else(|| PerceusCodegenError::new(self.owner, format!("unresolved impl method `.{clean_method}`")))?;
      if args.len() + 1 != info.param_types.len() {
        return Err(PerceusCodegenError::new(
          self.owner,
          format!(
            "method `.{clean_method}` expects {} arguments (excluding receiver), got {}",
            info.param_types.len().saturating_sub(1),
            args.len()
          ),
        ));
      }
      self.emit_expr(receiver)?;
      for arg in args {
        self.emit_expr(arg)?;
      }
      self.emit(Instruction::Call(info.func_idx));
      return Ok(());
    }

    if clean_method == "to-string"
      && args.is_empty()
      && matches!(
        recv_ty,
        CalcitTypeAnnotation::String
          | CalcitTypeAnnotation::Number
          | CalcitTypeAnnotation::Numeric(_)
          | CalcitTypeAnnotation::Bool
          | CalcitTypeAnnotation::Tag
      )
    {
      self.emit_expr(receiver)?;
      let v_ty = wasm_val_type(recv_ty);
      let tmp = self.alloc_local(v_ty);
      self.emit(Instruction::LocalSet(tmp));
      let s_tmp = self.emit_local_to_str(tmp, recv_ty, false, false)?;
      self.emit(Instruction::LocalGet(s_tmp));
      return Ok(());
    }

    let method = clean_method;
    if crate::perceus_codecs::try_emit_codec_method(self, expr_ty, receiver, recv_ty, method, args)? {
      return Ok(());
    }
    if crate::perceus_component::try_emit_wasi_method(self, expr_ty, receiver, recv_ty, method, args)? {
      return Ok(());
    }
    if matches!(recv_ty, CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_)) {
      return match method {
        "compare" => {
          self.expect_arity(".compare", args, 1)?;
          self.emit_generic_compare(receiver, &args[0])
        }
        "rem" => {
          self.expect_arity(".rem", args, 1)?;
          self.emit_number_rem_checked(receiver, &args[0])
        }
        "abs" => {
          self.expect_arity(".abs", args, 0)?;
          self.emit_expr(receiver)?;
          self.emit(Instruction::F64Abs);
          Ok(())
        }
        "floor" => {
          self.expect_arity(".floor", args, 0)?;
          self.emit_expr(receiver)?;
          self.emit(Instruction::F64Floor);
          Ok(())
        }
        "ceil" => {
          self.expect_arity(".ceil", args, 0)?;
          self.emit_expr(receiver)?;
          self.emit(Instruction::F64Ceil);
          Ok(())
        }
        "round" => {
          self.expect_arity(".round", args, 0)?;
          self.emit_expr(receiver)?;
          self.emit_round_half_away_from_zero();
          Ok(())
        }
        "empty" => {
          self.expect_arity(".empty", args, 0)?;
          self.emit_expr(receiver)?;
          self.emit(Instruction::Drop);
          self.emit(Instruction::F64Const(Ieee64::from(0.0)));
          Ok(())
        }
        _ => Err(PerceusCodegenError::new(
          self.owner,
          format!("unsupported Number method `.{method}` in Perceus RC WASM prototype backend"),
        )),
      };
    }

    if matches!(recv_ty, CalcitTypeAnnotation::String) {
      return match method {
        "len" | "count" => {
          self.expect_arity(".len", args, 0)?;
          self.emit_expr(receiver)?;
          self.emit(Instruction::Call(FN_STR_CHAR_COUNT));
          Ok(())
        }
        "empty?" => {
          self.expect_arity(".empty?", args, 0)?;
          self.emit_call_proc(expr_ty, CalcitProc::NativeStrEmpty, std::slice::from_ref(receiver))
        }
        "blank?" => {
          self.expect_arity(".blank?", args, 0)?;
          self.emit_str_is_blank(receiver)
        }
        "concat" => {
          self.expect_arity(".concat", args, 1)?;
          self.emit_expr(receiver)?;
          let a = self.alloc_local(ValType::I32);
          self.emit(Instruction::LocalSet(a));
          self.emit_expr(&args[0])?;
          let b = self.alloc_local(ValType::I32);
          self.emit(Instruction::LocalSet(b));
          self.emit(Instruction::LocalGet(a));
          self.emit(Instruction::LocalGet(b));
          self.emit(Instruction::Call(FN_STR_CONCAT));
          Ok(())
        }
        "compare" => {
          self.expect_arity(".compare", args, 1)?;
          self.emit_str_compare(receiver, &args[0])
        }
        "includes?" => {
          self.expect_arity(".includes?", args, 1)?;
          self.emit_str_includes(receiver, &args[0])
        }
        "contains?" | "contains-index?" => {
          self.expect_arity(".contains?", args, 1)?;
          self.emit_str_contains_index(receiver, &args[0])
        }
        "find-index" => {
          self.expect_arity(".find-index", args, 1)?;
          self.emit_str_find_index_optional(expr_ty, receiver, &args[0])
        }
        "get-char-code" => {
          self.expect_arity(".get-char-code", args, 0)?;
          self.emit_get_char_code(receiver)
        }
        "nth" | "get" => {
          self.expect_arity(".nth", args, 1)?;
          self.emit_str_nth_or_first(expr_ty, receiver, Some(&args[0]))
        }
        "first" => {
          self.expect_arity(".first", args, 0)?;
          self.emit_str_nth_or_first(expr_ty, receiver, None)
        }
        "last" => {
          self.expect_arity(".last", args, 0)?;
          self.emit_str_last(expr_ty, receiver)
        }
        "rest" => {
          self.expect_arity(".rest", args, 0)?;
          self.emit_str_rest(receiver)
        }
        "slice" | "subs" => {
          let mut full = Vec::with_capacity(1 + args.len());
          full.push(receiver.clone());
          full.extend_from_slice(args);
          self.emit_str_slice(&full)
        }
        "trim" => {
          let mut full = Vec::with_capacity(1 + args.len());
          full.push(receiver.clone());
          full.extend_from_slice(args);
          self.emit_str_trim(&full)
        }
        "replace" => {
          self.expect_arity(".replace", args, 2)?;
          self.emit_str_replace(receiver, &args[0], &args[1])
        }
        "starts-with?" => {
          self.expect_arity(".starts-with?", args, 1)?;
          self.emit_str_affix(receiver, &args[0], false)
        }
        "ends-with?" => {
          self.expect_arity(".ends-with?", args, 1)?;
          self.emit_str_affix(receiver, &args[0], true)
        }
        "strip-prefix" => {
          self.expect_arity(".strip-prefix", args, 1)?;
          self.emit_str_strip_affix(receiver, &args[0], false)
        }
        "strip-suffix" => {
          self.expect_arity(".strip-suffix", args, 1)?;
          self.emit_str_strip_affix(receiver, &args[0], true)
        }
        "pad-left" => {
          self.expect_arity(".pad-left", args, 2)?;
          self.emit_str_pad(receiver, &args[0], &args[1], true)
        }
        "pad-right" => {
          self.expect_arity(".pad-right", args, 2)?;
          self.emit_str_pad(receiver, &args[0], &args[1], false)
        }
        "escape" => {
          self.expect_arity(".escape", args, 0)?;
          self.emit_str_escape(receiver)
        }
        "split" => {
          self.expect_arity(".split", args, 1)?;
          self.emit_str_split(receiver, &args[0], false)
        }
        "split-lines" => {
          self.expect_arity(".split-lines", args, 0)?;
          self.emit_str_split_lines(receiver)
        }
        "utf8-byte-count" => {
          self.expect_arity(".utf8-byte-count", args, 0)?;
          self.emit_call_proc(expr_ty, CalcitProc::NativeStrUtf8ByteCount, std::slice::from_ref(receiver))
        }
        "to-utf8-bytes" => {
          self.expect_arity(".to-utf8-bytes", args, 0)?;
          self.emit_buffer_recode(receiver, DESC_BUFFER)
        }
        "empty" => {
          self.expect_arity(".empty", args, 0)?;
          self.emit_expr(receiver)?;
          if !receiver.borrowed {
            self.emit(Instruction::Call(FN_RC_DROP));
          } else {
            self.emit(Instruction::Drop);
          }
          let (addr, len) = self.registry.lookup_string(b"");
          self.emit(Instruction::I32Const(addr));
          self.emit(Instruction::I32Const(len));
          self.emit(Instruction::Call(FN_STR_FROM_RODATA));
          Ok(())
        }
        _ => Err(PerceusCodegenError::new(
          self.owner,
          format!("unsupported String method `.{method}` in Perceus RC WASM prototype backend"),
        )),
      };
    }

    if matches!(recv_ty, CalcitTypeAnnotation::Buffer) {
      return match method {
        "len" | "count" | "byte-length" => {
          self.expect_arity(".len", args, 0)?;
          self.emit_list_count(receiver)
        }
        "empty?" => {
          self.expect_arity(".empty?", args, 0)?;
          self.emit_list_empty(receiver)
        }
        "to-utf8" => {
          self.expect_arity(".to-utf8", args, 0)?;
          self.emit_buffer_to_utf8(expr_ty, receiver)
        }
        _ => Err(PerceusCodegenError::new(
          self.owner,
          format!("unsupported Buffer method `.{method}` in Perceus RC WASM prototype backend"),
        )),
      };
    }

    if extract_list_elem_type(recv_ty).is_some() {
      return match method {
        "len" | "count" => {
          self.expect_arity(".len", args, 0)?;
          self.emit_list_count(receiver)
        }
        "empty?" => {
          self.expect_arity(".empty?", args, 0)?;
          self.emit_list_empty(receiver)
        }
        "empty" => {
          self.expect_arity(".empty", args, 0)?;
          self.emit_expr(receiver)?;
          self.emit(Instruction::Call(FN_RC_DROP));
          self.emit_list_literal(recv_ty, None, &[])
        }
        "get" | "nth" => {
          self.expect_arity(".get", args, 1)?;
          self.emit_list_nth_optional(expr_ty, receiver, &args[0])
        }
        "update" => {
          self.expect_arity(".update", args, 2)?;
          self.emit_core_update(expr_ty, receiver, &args[0], &args[1])
        }
        "first" => {
          self.expect_arity(".first", args, 0)?;
          self.emit_list_edge_optional(expr_ty, receiver, false)
        }
        "last" => {
          self.expect_arity(".last", args, 0)?;
          self.emit_list_edge_optional(expr_ty, receiver, true)
        }
        "rest" => {
          self.expect_arity(".rest", args, 0)?;
          self.emit_list_rest(expr_ty, receiver)
        }
        "butlast" => {
          self.expect_arity(".butlast", args, 0)?;
          self.emit_list_butlast(receiver)
        }
        "reverse" => {
          self.expect_arity(".reverse", args, 0)?;
          self.emit_list_reverse(receiver)
        }
        "slice" => {
          let mut full = Vec::with_capacity(1 + args.len());
          full.push(receiver.clone());
          full.extend_from_slice(args);
          self.emit_list_slice(&full)
        }
        "append" => {
          self.expect_arity(".append", args, 1)?;
          self.emit_list_push(receiver, &args[0], false)
        }
        "prepend" => {
          self.expect_arity(".prepend", args, 1)?;
          self.emit_list_push(receiver, &args[0], true)
        }
        "assoc" => {
          self.expect_arity(".assoc", args, 2)?;
          self.emit_list_assoc(expr_ty, receiver, &args[0], &args[1])
        }
        "dissoc" => {
          self.expect_arity(".dissoc", args, 1)?;
          self.emit_list_dissoc(receiver, &args[0])
        }
        "contains?" | "contains-index?" => {
          self.expect_arity(".contains?", args, 1)?;
          self.emit_list_contains_index(receiver, &args[0])
        }
        "includes?" => {
          self.expect_arity(".includes?", args, 1)?;
          self.emit_list_includes(receiver, &args[0])
        }
        "map" => {
          self.expect_arity(".map", args, 1)?;
          self.emit_list_map(expr_ty, receiver, &args[0])
        }
        "map-indexed" => {
          self.expect_arity(".map-indexed", args, 1)?;
          self.emit_list_map_indexed(expr_ty, receiver, &args[0])
        }
        "flat-map" => {
          self.expect_arity(".flat-map", args, 1)?;
          self.emit_list_flat_map(expr_ty, receiver, &args[0])
        }
        "filter" => {
          self.expect_arity(".filter", args, 1)?;
          self.emit_list_filter(expr_ty, receiver, &args[0])
        }
        "any?" => {
          self.expect_arity(".any?", args, 1)?;
          self.emit_collection_every_or_any(receiver, &args[0], false)
        }
        "every?" => {
          self.expect_arity(".every?", args, 1)?;
          self.emit_collection_every_or_any(receiver, &args[0], true)
        }
        "each" => {
          self.expect_arity(".each", args, 1)?;
          self.emit_list_each(receiver, &args[0])
        }
        "foldl" | "reduce" => {
          self.expect_arity(".foldl", args, 2)?;
          self.emit_list_foldl(expr_ty, receiver, &args[0], &args[1])
        }
        "find" => {
          self.expect_arity(".find", args, 1)?;
          self.emit_list_find(expr_ty, receiver, &args[0], false)
        }
        "find-index" => {
          self.expect_arity(".find-index", args, 1)?;
          self.emit_list_find(expr_ty, receiver, &args[0], true)
        }
        "sort" => {
          let mut full = Vec::with_capacity(1 + args.len());
          full.push(receiver.clone());
          full.extend_from_slice(args);
          self.emit_list_sort(&full)
        }
        "sort-by" => {
          self.expect_arity(".sort-by", args, 1)?;
          self.emit_list_sort_by(receiver, &args[0])
        }
        "join-string" | "join" => {
          self.expect_arity(".join-string", args, 1)?;
          self.emit_list_join_string(receiver, &args[0])
        }
        "max" => {
          self.expect_arity(".max", args, 0)?;
          self.emit_collection_min_max(expr_ty, receiver, true)
        }
        "min" => {
          self.expect_arity(".min", args, 0)?;
          self.emit_collection_min_max(expr_ty, receiver, false)
        }
        "to-list" => {
          self.expect_arity(".to-list", args, 0)?;
          self.emit_expr(receiver)
        }
        _ => Err(PerceusCodegenError::new(
          self.owner,
          format!("unsupported List method `.{method}` in Perceus RC WASM prototype backend"),
        )),
      };
    }

    if extract_set_elem_type(recv_ty).is_some() {
      return match method {
        "len" | "count" => {
          self.expect_arity(".len", args, 0)?;
          self.emit_list_count(receiver)
        }
        "empty?" => {
          self.expect_arity(".empty?", args, 0)?;
          self.emit_list_empty(receiver)
        }
        "empty" => {
          self.expect_arity(".empty", args, 0)?;
          self.emit_expr(receiver)?;
          self.emit(Instruction::Call(FN_RC_DROP));
          self.emit_set_literal(recv_ty, None, &[])
        }
        "includes?" | "contains?" => {
          self.expect_arity(".includes?", args, 1)?;
          self.emit_set_contains(receiver, &args[0])
        }
        "include" => {
          if args.is_empty() {
            return Err(PerceusCodegenError::new(self.owner, "`.include` requires at least 1 argument"));
          }
          self.emit_set_include(expr_ty, receiver, args)
        }
        "exclude" => {
          if args.is_empty() {
            return Err(PerceusCodegenError::new(self.owner, "`.exclude` requires at least 1 argument"));
          }
          self.emit_set_exclude(receiver, args)
        }
        "union" => {
          self.expect_arity(".union", args, 1)?;
          self.emit_set_union(expr_ty, receiver, &args[0])
        }
        "difference" => {
          self.expect_arity(".difference", args, 1)?;
          self.emit_set_difference(receiver, &args[0])
        }
        "intersection" => {
          self.expect_arity(".intersection", args, 1)?;
          self.emit_set_intersection(expr_ty, receiver, &args[0])
        }
        "to-list" => {
          self.expect_arity(".to-list", args, 0)?;
          self.emit_set_to_list(receiver)
        }
        "max" => {
          self.expect_arity(".max", args, 0)?;
          self.emit_collection_min_max(expr_ty, receiver, true)
        }
        "min" => {
          self.expect_arity(".min", args, 0)?;
          self.emit_collection_min_max(expr_ty, receiver, false)
        }
        "any?" => {
          self.expect_arity(".any?", args, 1)?;
          self.emit_collection_every_or_any(receiver, &args[0], false)
        }
        "every?" => {
          self.expect_arity(".every?", args, 1)?;
          self.emit_collection_every_or_any(receiver, &args[0], true)
        }
        "filter" => {
          self.expect_arity(".filter", args, 1)?;
          self.emit_list_filter(expr_ty, receiver, &args[0])
        }
        _ => Err(PerceusCodegenError::new(
          self.owner,
          format!("unsupported Set method `.{method}` in Perceus RC WASM prototype backend"),
        )),
      };
    }

    if let Some((map_k, map_v)) = extract_map_kv_types(recv_ty) {
      return match method {
        "len" | "count" => {
          self.expect_arity(".len", args, 0)?;
          self.emit_list_count(receiver)
        }
        "empty?" => {
          self.expect_arity(".empty?", args, 0)?;
          self.emit_list_empty(receiver)
        }
        "empty" => {
          self.expect_arity(".empty", args, 0)?;
          self.emit_expr(receiver)?;
          self.emit(Instruction::Call(FN_RC_DROP));
          self.emit_map_literal(recv_ty, map_k.as_ref(), map_v.as_ref(), &[])
        }
        "get" => {
          self.expect_arity(".get", args, 1)?;
          self.emit_map_get_optional(expr_ty, receiver, &args[0])
        }
        "update" => {
          self.expect_arity(".update", args, 2)?;
          self.emit_core_update(expr_ty, receiver, &args[0], &args[1])
        }
        "contains-key?" | "contains?" => {
          self.expect_arity(".contains-key?", args, 1)?;
          self.emit_map_contains(receiver, &args[0])
        }
        "includes?" => {
          self.expect_arity(".includes?", args, 1)?;
          self.emit_map_includes(receiver, &args[0])
        }
        "keys" => {
          self.expect_arity(".keys", args, 0)?;
          self.emit_map_keys(expr_ty, receiver)
        }
        "to-pairs" => {
          self.expect_arity(".to-pairs", args, 0)?;
          self.emit_map_to_pairs(expr_ty, receiver, true)
        }
        "to-list" => {
          self.expect_arity(".to-list", args, 0)?;
          self.emit_map_to_pairs(expr_ty, receiver, false)
        }
        "merge" => {
          self.expect_arity(".merge", args, 1)?;
          self.emit_map_merge(expr_ty, receiver, &args[0])
        }
        "filter-map-kv" => {
          self.expect_arity(".filter-map-kv", args, 1)?;
          self.emit_map_filter_map_kv(expr_ty, receiver, &args[0])
        }
        "filter" => {
          self.expect_arity(".filter", args, 1)?;
          self.emit_map_filter(expr_ty, receiver, &args[0])
        }
        "any?" => {
          self.expect_arity(".any?", args, 1)?;
          self.emit_collection_every_or_any(receiver, &args[0], false)
        }
        "every?" => {
          self.expect_arity(".every?", args, 1)?;
          self.emit_collection_every_or_any(receiver, &args[0], true)
        }
        "assoc" => {
          if args.len() < 2 || !args.len().is_multiple_of(2) {
            return Err(PerceusCodegenError::new(
              self.owner,
              format!("`.assoc` on Map expects key/value pairs, got {} argument(s)", args.len()),
            ));
          }
          self.emit_map_assoc(expr_ty, receiver, args)
        }
        "dissoc" => {
          if args.is_empty() {
            return Err(PerceusCodegenError::new(self.owner, "`.dissoc` on Map requires at least 1 key"));
          }
          self.emit_map_dissoc(receiver, args)
        }
        _ if args.is_empty() && matches!(map_k.as_ref(), CalcitTypeAnnotation::Tag | CalcitTypeAnnotation::Never) => {
          self.emit_map_tag_get_optional(expr_ty, receiver, method)
        }
        _ => Err(PerceusCodegenError::new(
          self.owner,
          format!("unsupported Map method `.{method}` in Perceus RC WASM prototype backend"),
        )),
      };
    }

    if let Ok(s_layout) = self.resolve_struct_layout(None, recv_ty, None) {
      match method {
        "len" | "count" => {
          self.expect_arity(".len", args, 0)?;
          let n = s_layout.fields.len() as f64;
          self.emit_expr(receiver)?;
          self.emit(Instruction::Call(FN_RC_DROP));
          self.emit(Instruction::F64Const(Ieee64::from(n)));
          return Ok(());
        }
        "contains-field?" | "contains?" => {
          self.expect_arity(".contains-field?", args, 1)?;
          return self.emit_struct_contains_field(receiver, &args[0]);
        }
        "to-map" => {
          self.expect_arity(".to-map", args, 0)?;
          return self.emit_struct_to_map(expr_ty, receiver);
        }
        _ => {}
      }
    }

    if recv_ty.resolve_to_fn().is_some() && method == "call" {
      return self.emit_call_dynamic(expr_ty, receiver, args);
    }

    if extract_ref_payload_type(recv_ty).is_some() && method == "deref" {
      self.expect_arity(".deref", args, 0)?;
      return self.emit_ref_deref(expr_ty, receiver);
    }

    if let Ok(e_layout) = self.resolve_enum_layout(None, recv_ty, None) {
      match method {
        "some?" | "none?" | "ok?" | "err?" => {
          self.expect_arity(method, args, 0)?;
          let tag_name = method.trim_end_matches('?');
          let v_idx = e_layout
            .resolve_variant_index(&EdnTag::new(tag_name), None)
            .ok_or_else(|| PerceusCodegenError::new(self.owner, format!("enum does not have `:{tag_name}` for `.{method}`")))?;
          self.emit_expr(receiver)?;
          let r_tmp = self.alloc_local(ValType::I32);
          self.emit(Instruction::LocalTee(r_tmp));
          self.emit(Instruction::I32Load(mem_i32(8)));
          self.emit(Instruction::I32Const(v_idx as i32));
          self.emit(Instruction::I32Eq);
          let res_tmp = self.alloc_local(ValType::I32);
          self.emit(Instruction::LocalSet(res_tmp));
          self.emit(Instruction::LocalGet(r_tmp));
          self.emit(Instruction::Call(FN_RC_DROP));
          self.emit(Instruction::LocalGet(res_tmp));
          return Ok(());
        }
        "unwrap" | "unwrap-or" => {
          let active_tag = if e_layout.resolve_variant_index(&EdnTag::new("some"), None).is_some() {
            "some"
          } else {
            "ok"
          };
          let v_idx = e_layout
            .resolve_variant_index(&EdnTag::new(active_tag), None)
            .ok_or_else(|| PerceusCodegenError::new(self.owner, format!("enum cannot resolve `:{active_tag}` for `.{method}`")))?;
          let val_ty = wasm_val_type(expr_ty);
          let val_is_heap = classify_ownership(expr_ty).is_heap_managed();

          if method == "unwrap" {
            self.expect_arity(".unwrap", args, 0)?;
            self.emit_expr(receiver)?;
            let r_tmp = self.alloc_local(ValType::I32);
            self.emit(Instruction::LocalTee(r_tmp));
            self.emit(Instruction::I32Load(mem_i32(8)));
            self.emit(Instruction::I32Const(v_idx as i32));
            self.emit(Instruction::I32Eq);
            self.emit(Instruction::If(BlockType::Result(val_ty)));
            self.block_depth += 1;
            {
              let v_tmp = self.alloc_local(val_ty);
              self.emit(Instruction::LocalGet(r_tmp));
              self.emit_load_slot(EnumLayout::payload_offset(0), val_ty);
              self.emit(Instruction::LocalSet(v_tmp));
              if val_is_heap {
                self.emit(Instruction::LocalGet(v_tmp));
                self.emit(Instruction::Call(FN_RC_DUP));
              }
              self.emit(Instruction::LocalGet(r_tmp));
              self.emit(Instruction::Call(FN_RC_DROP));
              self.emit(Instruction::LocalGet(v_tmp));
            }
            self.emit(Instruction::Else);
            self.emit(Instruction::Unreachable);
            self.emit(Instruction::End);
            self.block_depth -= 1;
            return Ok(());
          } else {
            self.expect_arity(".unwrap-or", args, 1)?;
            let def_eff = self.effective_type(&args[0]);
            let def_is_heap = effective_ownership(args[0].ownership, def_eff.as_ref()).is_heap_managed();
            self.emit_expr(receiver)?;
            let r_tmp = self.alloc_local(ValType::I32);
            self.emit(Instruction::LocalSet(r_tmp));
            self.emit_expr(&args[0])?;
            let def_tmp = self.alloc_local(val_ty);
            self.emit(Instruction::LocalSet(def_tmp));

            self.emit(Instruction::LocalGet(r_tmp));
            self.emit(Instruction::I32Load(mem_i32(8)));
            self.emit(Instruction::I32Const(v_idx as i32));
            self.emit(Instruction::I32Eq);
            self.emit(Instruction::If(BlockType::Result(val_ty)));
            self.block_depth += 1;
            {
              let v_tmp = self.alloc_local(val_ty);
              self.emit(Instruction::LocalGet(r_tmp));
              self.emit_load_slot(EnumLayout::payload_offset(0), val_ty);
              self.emit(Instruction::LocalSet(v_tmp));
              if val_is_heap {
                self.emit(Instruction::LocalGet(v_tmp));
                self.emit(Instruction::Call(FN_RC_DUP));
              }
              self.emit(Instruction::LocalGet(r_tmp));
              self.emit(Instruction::Call(FN_RC_DROP));
              if def_is_heap {
                self.emit(Instruction::LocalGet(def_tmp));
                self.emit(Instruction::Call(FN_RC_DROP));
              }
              self.emit(Instruction::LocalGet(v_tmp));
            }
            self.emit(Instruction::Else);
            {
              self.emit(Instruction::LocalGet(r_tmp));
              self.emit(Instruction::Call(FN_RC_DROP));
              self.emit(Instruction::LocalGet(def_tmp));
            }
            self.emit(Instruction::End);
            self.block_depth -= 1;
            return Ok(());
          }
        }
        "map" | "and-then" | "map-err" | "or-else" | "filter" => {
          self.expect_arity(method, args, 1)?;
          return self.emit_option_result_combinator(expr_ty, receiver, method, &args[0]);
        }
        "contains?" | "contains-index?" => {
          self.expect_arity(".contains?", args, 1)?;
          return self.emit_enum_contains(receiver, &args[0], method == "contains-index?");
        }
        _ => {}
      }
    }

    if is_anonymous_enum_type_or_def(None, recv_ty) && matches!(method, "contains?" | "contains-index?") {
      self.expect_arity(".contains?", args, 1)?;
      return self.emit_enum_contains(receiver, &args[0], method == "contains-index?");
    }

    if args.is_empty()
      && let Ok(s_layout) = self.resolve_struct_layout(None, recv_ty, None)
      && let Some(idx) = s_layout.resolve_field_index(&EdnTag::new(method), None)
    {
      let f_layout = &s_layout.fields[idx];
      let offset = s_layout.field_offset(idx);
      self.emit_expr(receiver)?;
      let target_tmp = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalTee(target_tmp));
      self.emit_load_slot(offset, f_layout.val_type);
      let val_tmp = self.alloc_local(f_layout.val_type);
      self.emit(Instruction::LocalSet(val_tmp));
      if f_layout.ownership.is_heap_managed() {
        self.emit(Instruction::LocalGet(val_tmp));
        self.emit(Instruction::Call(FN_RC_DUP));
      }
      if receiver.ownership.is_heap_managed() {
        self.emit(Instruction::LocalGet(target_tmp));
        self.emit(Instruction::Call(FN_RC_DROP));
      }
      self.emit(Instruction::LocalGet(val_tmp));
      return Ok(());
    }

    if clean_method == "hash" && args.is_empty() {
      return self.emit_hash_proc(receiver);
    }
    if clean_method == "debug" && args.is_empty() {
      return self.emit_call_proc(expr_ty, CalcitProc::NativeStr, std::slice::from_ref(receiver));
    }
    if clean_method == "count" && args.is_empty() {
      if self.registry.resolve_struct_template(None, recv_ty).is_some() {
        return self.emit_call_proc(expr_ty, CalcitProc::NativeStructCount, std::slice::from_ref(receiver));
      }
      if self.registry.resolve_enum_template(None, recv_ty).is_some() || is_anonymous_enum_type_or_def(None, recv_ty) {
        return self.emit_enum_count_proc(receiver);
      }
    }

    Err(PerceusCodegenError::new(
      self.owner,
      format!("unsupported method call `.{method}` in Perceus RC WASM prototype backend"),
    ))
  }

  pub(super) fn emit_core_call(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    name: &str,
    args: &[PerceusExpr],
  ) -> Result<(), PerceusCodegenError> {
    if let Ok(proc) = name.parse::<CalcitProc>() {
      return self.emit_call_proc(expr_ty, proc, args);
    }
    let Some(intrinsic) = CoreCallIntrinsic::from_name(name) else {
      if crate::perceus_codecs::try_emit_codec_core_call(self, expr_ty, name, args)? {
        return Ok(());
      }
      if crate::perceus_component::try_emit_wasi_core_call(self, expr_ty, name, args)? {
        return Ok(());
      }
      return Err(PerceusCodegenError::new(
        self.owner,
        format!("unsupported calcit.core direct call `calcit.core/{name}` in Perceus RC WASM prototype backend"),
      ));
    };
    match intrinsic {
      CoreCallIntrinsic::BufferToUtf8 => {
        self.expect_arity(name, args, 1)?;
        self.emit_buffer_to_utf8(expr_ty, &args[0])
      }
      CoreCallIntrinsic::Le => self.emit_numeric_chain_cmp(args, NativeCmpOp::Le, Instruction::F64Le, name),
      CoreCallIntrinsic::Ge => self.emit_numeric_chain_cmp(args, NativeCmpOp::Ge, Instruction::F64Ge, name),
      CoreCallIntrinsic::NotEq => {
        self.emit_equals_proc(args)?;
        self.emit(Instruction::I32Eqz);
        Ok(())
      }
      CoreCallIntrinsic::NonNil => {
        self.expect_arity("non-nil?", args, 1)?;
        let eff = self.effective_type(&args[0]);
        if matches!(eff.as_ref(), CalcitTypeAnnotation::TypeVar(_) | CalcitTypeAnnotation::Dynamic) {
          return Err(PerceusCodegenError::new(
            self.owner.to_owned(),
            format!("E_WASM_NIL_TYPE_EVIDENCE: nil? requires a statically proven argument type in the current scalar ABI, got `{eff}`"),
          ));
        }
        self.emit_static_type_predicate(&args[0], !matches!(eff.as_ref(), CalcitTypeAnnotation::Nil))
      }
      CoreCallIntrinsic::Add => {
        if args.is_empty() {
          self.emit(Instruction::F64Const(Ieee64::from(0.0)));
        } else if args.len() == 2
          && let Some(kind) = self.common_widening_i64_kind(args, true)
        {
          self.emit_native_numeric_expr(&args[0], kind)?;
          self.emit_native_numeric_expr(&args[1], kind)?;
          self.emit(kind.add_instr());
          self.emit_native_to_f64(kind);
        } else {
          self.emit_expr(&args[0])?;
          for a in &args[1..] {
            self.emit_expr(a)?;
            self.emit(Instruction::F64Add);
          }
        }
        Ok(())
      }
      CoreCallIntrinsic::Mul => {
        if args.is_empty() {
          self.emit(Instruction::F64Const(Ieee64::from(1.0)));
        } else if args.len() == 2
          && let Some(kind) = self.common_widening_i64_mul_kind(args)
        {
          self.emit_native_numeric_expr(&args[0], kind)?;
          self.emit_native_numeric_expr(&args[1], kind)?;
          self.emit(kind.mul_instr());
          self.emit_native_to_f64(kind);
        } else {
          self.emit_expr(&args[0])?;
          for a in &args[1..] {
            self.emit_expr(a)?;
            self.emit(Instruction::F64Mul);
          }
        }
        Ok(())
      }
      CoreCallIntrinsic::Sub => {
        if args.is_empty() {
          return Err(PerceusCodegenError::new(self.owner, "`-` expects at least 1 argument"));
        }
        if args.len() == 1 {
          if let Some(kind) = self.widening_i64_unary_kind(&args[0]) {
            self.emit(Instruction::I64Const(0));
            self.emit_native_numeric_expr(&args[0], kind)?;
            self.emit(Instruction::I64Sub);
            self.emit_native_to_f64(kind);
          } else {
            self.emit_expr(&args[0])?;
            self.emit(Instruction::F64Neg);
          }
        } else if args.len() == 2
          && let Some(kind) = self.common_widening_i64_kind(args, false)
        {
          self.emit_native_numeric_expr(&args[0], kind)?;
          self.emit_native_numeric_expr(&args[1], kind)?;
          self.emit(kind.sub_instr());
          self.emit_native_to_f64(kind);
        } else {
          self.emit_expr(&args[0])?;
          for a in &args[1..] {
            self.emit_expr(a)?;
            self.emit(Instruction::F64Sub);
          }
        }
        Ok(())
      }
      CoreCallIntrinsic::Div => {
        if args.is_empty() {
          return Err(PerceusCodegenError::new(self.owner, "`/` expects at least 1 argument"));
        }
        if args.len() == 1 {
          self.emit(Instruction::F64Const(Ieee64::from(1.0)));
          self.emit_expr(&args[0])?;
          self.emit(Instruction::F64Div);
        } else {
          self.emit_expr(&args[0])?;
          for a in &args[1..] {
            self.emit_expr(a)?;
            self.emit(Instruction::F64Div);
          }
        }
        Ok(())
      }
      CoreCallIntrinsic::Lt => self.emit_numeric_chain_cmp(args, NativeCmpOp::Lt, Instruction::F64Lt, "<"),
      CoreCallIntrinsic::Gt => self.emit_numeric_chain_cmp(args, NativeCmpOp::Gt, Instruction::F64Gt, ">"),
      CoreCallIntrinsic::Eq => self.emit_equals_proc(args),
      CoreCallIntrinsic::Inc => {
        self.expect_arity("inc", args, 1)?;
        if let Some(kind) = self.widening_i64_unary_kind(&args[0]) {
          self.emit_native_numeric_expr(&args[0], kind)?;
          self.emit(Instruction::I64Const(1));
          self.emit(Instruction::I64Add);
          self.emit_native_to_f64(kind);
        } else {
          self.emit_expr(&args[0])?;
          self.emit(Instruction::F64Const(Ieee64::from(1.0)));
          self.emit(Instruction::F64Add);
        }
        Ok(())
      }
      CoreCallIntrinsic::Dec => {
        self.expect_arity("dec", args, 1)?;
        if let Some(kind) = self.widening_i64_unary_kind(&args[0]) {
          self.emit_native_numeric_expr(&args[0], kind)?;
          self.emit(Instruction::I64Const(1));
          self.emit(Instruction::I64Sub);
          self.emit_native_to_f64(kind);
        } else {
          self.emit_expr(&args[0])?;
          self.emit(Instruction::F64Const(Ieee64::from(1.0)));
          self.emit(Instruction::F64Sub);
        }
        Ok(())
      }
      CoreCallIntrinsic::Negate => {
        self.expect_arity("negate", args, 1)?;
        if let Some(kind) = self.widening_i64_unary_kind(&args[0]) {
          self.emit(Instruction::I64Const(0));
          self.emit_native_numeric_expr(&args[0], kind)?;
          self.emit(Instruction::I64Sub);
          self.emit_native_to_f64(kind);
        } else {
          self.emit_expr(&args[0])?;
          self.emit(Instruction::F64Neg);
        }
        Ok(())
      }
      CoreCallIntrinsic::Abs => {
        self.expect_arity("abs", args, 1)?;
        if let Some(kind) = self.widening_i64_unary_kind(&args[0]) {
          self.emit_native_numeric_expr(&args[0], kind)?;
          self.emit_native_abs_i64();
          self.emit_native_to_f64(kind);
        } else {
          self.emit_expr(&args[0])?;
          self.emit(Instruction::F64Abs);
        }
        Ok(())
      }
      CoreCallIntrinsic::Min => {
        if args.len() == 1 {
          self.emit_collection_min_max(expr_ty, &args[0], false)
        } else {
          self.expect_arity("min", args, 2)?;
          self.emit_f64_min_max(&args[0], &args[1], false)
        }
      }
      CoreCallIntrinsic::Max => {
        if args.len() == 1 {
          self.emit_collection_min_max(expr_ty, &args[0], true)
        } else {
          self.expect_arity("max", args, 2)?;
          self.emit_f64_min_max(&args[0], &args[1], true)
        }
      }
      CoreCallIntrinsic::ListQuote => self.emit_call_proc(expr_ty, CalcitProc::List, args),
      CoreCallIntrinsic::Sin => self.emit_call_proc(expr_ty, CalcitProc::Sin, args),
      CoreCallIntrinsic::Cos => self.emit_call_proc(expr_ty, CalcitProc::Cos, args),
      CoreCallIntrinsic::Round => self.emit_call_proc(expr_ty, CalcitProc::Round, args),
      CoreCallIntrinsic::Floor => self.emit_call_proc(expr_ty, CalcitProc::Floor, args),
      CoreCallIntrinsic::Ceil => self.emit_call_proc(expr_ty, CalcitProc::Ceil, args),
      CoreCallIntrinsic::Sqrt => self.emit_call_proc(expr_ty, CalcitProc::Sqrt, args),
      CoreCallIntrinsic::Rem => self.emit_call_proc(expr_ty, CalcitProc::NativeNumberRem, args),
      CoreCallIntrinsic::AssertEq => {
        self.expect_arity("assert=", args, 2)?;
        self.emit_equals_proc(args)?;
        self.emit(Instruction::I32Eqz);
        self.emit(Instruction::If(BlockType::Empty));
        self.block_depth += 1;
        self.emit(Instruction::Unreachable);
        self.emit(Instruction::End);
        self.block_depth -= 1;
        self.emit(Instruction::I32Const(0));
        Ok(())
      }
      CoreCallIntrinsic::ContainsField => {
        self.expect_arity(name, args, 2)?;
        self.emit_struct_contains_field(&args[0], &args[1])
      }
      CoreCallIntrinsic::TryStructAssoc => {
        self.expect_arity(name, args, 3)?;
        self.emit_struct_try_with(expr_ty, args)
      }
      CoreCallIntrinsic::Count => {
        self.expect_arity("count", args, 1)?;
        let recv_eff = self.effective_type(&args[0]);
        let recv_ty = recv_eff.as_ref();
        if matches!(recv_ty, CalcitTypeAnnotation::String) {
          self.emit_expr(&args[0])?;
          self.emit(Instruction::Call(FN_STR_CHAR_COUNT));
          Ok(())
        } else if matches!(recv_ty, CalcitTypeAnnotation::Buffer) {
          self.emit_call_proc(expr_ty, CalcitProc::NativeStrUtf8ByteCount, args)
        } else if is_anonymous_enum_type_or_def(None, recv_ty) {
          self.emit_enum_count_proc(&args[0])
        } else if extract_list_elem_type(recv_ty).is_some()
          || extract_set_elem_type(recv_ty).is_some()
          || extract_map_kv_types(recv_ty).is_some()
        {
          self.emit_list_count(&args[0])
        } else if let Ok(s_layout) = self.resolve_struct_layout(None, recv_ty, None) {
          let field_count = s_layout.fields.len() as f64;
          self.emit_expr(&args[0])?;
          self.emit(Instruction::Call(FN_RC_DROP));
          self.emit(Instruction::F64Const(Ieee64::from(field_count)));
          Ok(())
        } else if let Ok(e_layout) = self.resolve_enum_layout(None, recv_ty, None) {
          self.emit_expr(&args[0])?;
          let r_tmp = self.alloc_local(ValType::I32);
          self.emit(Instruction::LocalTee(r_tmp));
          self.emit(Instruction::I32Load(mem_i32(8)));
          let tag_tmp = self.alloc_local(ValType::I32);
          self.emit(Instruction::LocalSet(tag_tmp));
          self.emit(Instruction::LocalGet(r_tmp));
          self.emit(Instruction::Call(FN_RC_DROP));

          let mut open_ifs = 0usize;
          for (v_idx, v_layout) in e_layout.variants.iter().enumerate() {
            self.emit(Instruction::LocalGet(tag_tmp));
            self.emit(Instruction::I32Const(v_idx as i32));
            self.emit(Instruction::I32Eq);
            self.emit(Instruction::If(BlockType::Result(ValType::F64)));
            self.block_depth += 1;
            open_ifs += 1;
            self.emit(Instruction::F64Const(Ieee64::from((1 + v_layout.payloads.len()) as f64)));
            self.emit(Instruction::Else);
          }
          self.emit(Instruction::F64Const(Ieee64::from(1.0)));
          for _ in 0..open_ifs {
            self.emit(Instruction::End);
            self.block_depth -= 1;
          }
          Ok(())
        } else {
          Err(PerceusCodegenError::new(
            self.owner,
            format!("unsupported `count` receiver type `{recv_ty:?}` in Perceus RC WASM prototype backend"),
          ))
        }
      }
      CoreCallIntrinsic::Empty => {
        self.expect_arity("empty?", args, 1)?;
        let recv_eff = self.effective_type(&args[0]);
        let recv_ty = recv_eff.as_ref();
        if matches!(recv_ty, CalcitTypeAnnotation::String) {
          self.emit_call_proc(expr_ty, CalcitProc::NativeStrEmpty, args)
        } else if extract_list_elem_type(recv_ty).is_some()
          || extract_set_elem_type(recv_ty).is_some()
          || extract_map_kv_types(recv_ty).is_some()
        {
          self.emit_list_empty(&args[0])
        } else {
          Err(PerceusCodegenError::new(
            self.owner,
            format!("unsupported `empty?` receiver type `{recv_ty:?}` in Perceus RC WASM prototype backend"),
          ))
        }
      }
      CoreCallIntrinsic::Append => {
        self.expect_arity("append", args, 2)?;
        self.emit_list_push(&args[0], &args[1], false)
      }
      CoreCallIntrinsic::Prepend => {
        self.expect_arity("prepend", args, 2)?;
        self.emit_list_push(&args[0], &args[1], true)
      }
      CoreCallIntrinsic::Nth => {
        self.expect_arity("nth", args, 2)?;
        let recv_eff = self.effective_type(&args[0]);
        if extract_list_elem_type(recv_eff.as_ref()).is_some() {
          self.emit_list_nth_optional(expr_ty, &args[0], &args[1])
        } else if matches!(recv_eff.as_ref(), CalcitTypeAnnotation::String) {
          self.emit_str_nth_or_first(expr_ty, &args[0], Some(&args[1]))
        } else {
          Err(PerceusCodegenError::new(
            self.owner,
            format!("unsupported `nth` receiver type `{recv_eff:?}` in Perceus RC WASM prototype backend"),
          ))
        }
      }
      CoreCallIntrinsic::Get => {
        self.expect_arity("get", args, 2)?;
        let recv_eff = self.effective_type(&args[0]);
        if extract_map_kv_types(recv_eff.as_ref()).is_some() {
          self.emit_map_get_optional(expr_ty, &args[0], &args[1])
        } else if extract_list_elem_type(recv_eff.as_ref()).is_some() {
          self.emit_list_nth_optional(expr_ty, &args[0], &args[1])
        } else if matches!(recv_eff.as_ref(), CalcitTypeAnnotation::String) {
          self.emit_str_nth_or_first(expr_ty, &args[0], Some(&args[1]))
        } else {
          self.emit_call_method(expr_ty, None, &args[0], "get", &args[1..])
        }
      }
      CoreCallIntrinsic::Assoc => {
        if args.len() < 3 || args.len().is_multiple_of(2) {
          return Err(PerceusCodegenError::new(
            self.owner,
            format!("`assoc` expects receiver plus key/value pairs, got {}", args.len()),
          ));
        }
        let recv_eff = self.effective_type(&args[0]);
        if extract_map_kv_types(recv_eff.as_ref()).is_some() {
          self.emit_map_assoc(expr_ty, &args[0], &args[1..])
        } else if extract_list_elem_type(recv_eff.as_ref()).is_some() && args.len() == 3 {
          self.emit_list_assoc(expr_ty, &args[0], &args[1], &args[2])
        } else if matches!(recv_eff.as_ref(), CalcitTypeAnnotation::Dynamic) {
          for arg in args {
            let a_eff = self.effective_type(arg);
            self.emit_expr(arg)?;
            if effective_ownership(arg.ownership, a_eff.as_ref()).is_heap_managed() && wasm_val_type(a_eff.as_ref()) == ValType::I32 {
              self.emit(Instruction::Call(FN_RC_DROP));
            } else {
              self.emit(Instruction::Drop);
            }
          }
          self.emit(Instruction::Unreachable);
          Ok(())
        } else {
          Err(PerceusCodegenError::new(
            self.owner,
            format!("unsupported `assoc` receiver type `{recv_eff:?}` in Perceus RC WASM prototype backend"),
          ))
        }
      }
      CoreCallIntrinsic::Dissoc => {
        if args.len() < 2 {
          return Err(PerceusCodegenError::new(
            self.owner,
            format!("`dissoc` expects at least 2 arguments, got {}", args.len()),
          ));
        }
        let recv_eff = self.effective_type(&args[0]);
        if extract_map_kv_types(recv_eff.as_ref()).is_some() {
          self.emit_map_dissoc(&args[0], &args[1..])
        } else if extract_list_elem_type(recv_eff.as_ref()).is_some() && args.len() == 2 {
          self.emit_list_dissoc(&args[0], &args[1])
        } else if matches!(recv_eff.as_ref(), CalcitTypeAnnotation::Dynamic) {
          for arg in args {
            let a_eff = self.effective_type(arg);
            self.emit_expr(arg)?;
            if effective_ownership(arg.ownership, a_eff.as_ref()).is_heap_managed() && wasm_val_type(a_eff.as_ref()) == ValType::I32 {
              self.emit(Instruction::Call(FN_RC_DROP));
            } else {
              self.emit(Instruction::Drop);
            }
          }
          self.emit(Instruction::Unreachable);
          Ok(())
        } else {
          Err(PerceusCodegenError::new(
            self.owner,
            format!("unsupported `dissoc` receiver type `{recv_eff:?}` in Perceus RC WASM prototype backend"),
          ))
        }
      }
      CoreCallIntrinsic::ContainsIn => {
        self.expect_arity("contains-in?", args, 2)?;
        self.emit_contains_in(&args[0], &args[1])
      }
      CoreCallIntrinsic::Contains => {
        self.expect_arity("contains?", args, 2)?;
        let recv_eff = self.effective_type(&args[0]);
        if extract_map_kv_types(recv_eff.as_ref()).is_some() {
          self.emit_map_contains(&args[0], &args[1])
        } else if extract_set_elem_type(recv_eff.as_ref()).is_some() {
          self.emit_set_contains(&args[0], &args[1])
        } else if extract_list_elem_type(recv_eff.as_ref()).is_some() {
          self.emit_list_contains_index(&args[0], &args[1])
        } else if matches!(recv_eff.as_ref(), CalcitTypeAnnotation::String) {
          self.emit_str_contains_index(&args[0], &args[1])
        } else if self.registry.resolve_enum_template(None, recv_eff.as_ref()).is_some()
          || is_anonymous_enum_type_or_def(None, recv_eff.as_ref())
        {
          self.emit_enum_contains(&args[0], &args[1], name == "contains-index?")
        } else if self.registry.resolve_struct_template(None, recv_eff.as_ref()).is_some() {
          self.emit_struct_contains_field(&args[0], &args[1])
        } else if matches!(recv_eff.as_ref(), CalcitTypeAnnotation::Dynamic) {
          for arg in args {
            let a_eff = self.effective_type(arg);
            self.emit_expr(arg)?;
            if effective_ownership(arg.ownership, a_eff.as_ref()).is_heap_managed() && wasm_val_type(a_eff.as_ref()) == ValType::I32 {
              self.emit(Instruction::Call(FN_RC_DROP));
            } else {
              self.emit(Instruction::Drop);
            }
          }
          self.emit(Instruction::I32Const(0));
          Ok(())
        } else if matches!(recv_eff.as_ref(), CalcitTypeAnnotation::Never) {
          self.emit_expr(&args[0])?;
          self.emit(Instruction::Unreachable);
          Ok(())
        } else {
          Err(PerceusCodegenError::new(
            self.owner,
            format!("unsupported `contains?` receiver type `{recv_eff:?}` in Perceus RC WASM prototype backend"),
          ))
        }
      }
      CoreCallIntrinsic::Includes => {
        self.expect_arity("includes?", args, 2)?;
        let recv_eff = self.effective_type(&args[0]);
        if extract_set_elem_type(recv_eff.as_ref()).is_some() {
          self.emit_set_contains(&args[0], &args[1])
        } else if extract_list_elem_type(recv_eff.as_ref()).is_some() {
          self.emit_list_includes(&args[0], &args[1])
        } else if matches!(recv_eff.as_ref(), CalcitTypeAnnotation::String) {
          self.emit_str_includes(&args[0], &args[1])
        } else if extract_map_kv_types(recv_eff.as_ref()).is_some() {
          self.emit_map_includes(&args[0], &args[1])
        } else {
          self.emit_call_method(expr_ty, None, &args[0], "includes?", &args[1..])
        }
      }
      CoreCallIntrinsic::Include => {
        if args.len() < 2 {
          return Err(PerceusCodegenError::new(
            self.owner,
            format!("`include` expects at least 2 arguments, got {}", args.len()),
          ));
        }
        self.emit_set_include(expr_ty, &args[0], &args[1..])
      }
      CoreCallIntrinsic::Exclude => {
        if args.len() < 2 {
          return Err(PerceusCodegenError::new(
            self.owner,
            format!("`exclude` expects at least 2 arguments, got {}", args.len()),
          ));
        }
        self.emit_set_exclude(&args[0], &args[1..])
      }
      CoreCallIntrinsic::Map => {
        self.expect_arity(name, args, 2)?;
        let recv_eff = self.effective_type(&args[0]);
        if extract_list_elem_type(recv_eff.as_ref()).is_some() {
          self.emit_list_map(expr_ty, &args[0], &args[1])
        } else if name == "map" && (recv_eff.is_option_type() || is_result_type_annotation(recv_eff.as_ref())) {
          self.emit_call_method(expr_ty, None, &args[0], "map", &args[1..])
        } else {
          Err(PerceusCodegenError::new(
            self.owner,
            format!("unsupported `{name}` receiver type `{recv_eff:?}` in Perceus RC WASM prototype backend"),
          ))
        }
      }
      CoreCallIntrinsic::AndThen => {
        self.expect_arity(name, args, 2)?;
        self.emit_call_method(expr_ty, None, &args[0], "and-then", &args[1..])
      }
      CoreCallIntrinsic::Every => {
        self.expect_arity("every?", args, 2)?;
        let recv_eff = self.effective_type(&args[0]);
        if extract_list_elem_type(recv_eff.as_ref()).is_some()
          || extract_set_elem_type(recv_eff.as_ref()).is_some()
          || extract_map_kv_types(recv_eff.as_ref()).is_some()
        {
          self.emit_collection_every_or_any(&args[0], &args[1], true)
        } else {
          self.emit_call_method(expr_ty, None, &args[0], "every?", &args[1..])
        }
      }
      CoreCallIntrinsic::Any => {
        self.expect_arity("any?", args, 2)?;
        let recv_eff = self.effective_type(&args[0]);
        if extract_list_elem_type(recv_eff.as_ref()).is_some()
          || extract_set_elem_type(recv_eff.as_ref()).is_some()
          || extract_map_kv_types(recv_eff.as_ref()).is_some()
        {
          self.emit_collection_every_or_any(&args[0], &args[1], false)
        } else {
          self.emit_call_method(expr_ty, None, &args[0], "any?", &args[1..])
        }
      }
      CoreCallIntrinsic::Filter => {
        self.expect_arity(name, args, 2)?;
        let recv_eff = self.effective_type(&args[0]);
        if extract_list_elem_type(recv_eff.as_ref()).is_some() || extract_set_elem_type(recv_eff.as_ref()).is_some() {
          self.emit_list_filter(expr_ty, &args[0], &args[1])
        } else if extract_map_kv_types(recv_eff.as_ref()).is_some() {
          self.emit_map_filter(expr_ty, &args[0], &args[1])
        } else {
          self.emit_call_method(expr_ty, None, &args[0], "filter", &args[1..])
        }
      }
      CoreCallIntrinsic::Reduce => {
        self.expect_arity(name, args, 3)?;
        let recv_eff = self.effective_type(&args[0]);
        if extract_list_elem_type(recv_eff.as_ref()).is_some() {
          self.emit_list_foldl(expr_ty, &args[0], &args[1], &args[2])
        } else {
          Err(PerceusCodegenError::new(
            self.owner,
            format!("unsupported `{name}` receiver type `{recv_eff:?}` in Perceus RC WASM prototype backend"),
          ))
        }
      }
      CoreCallIntrinsic::FnCall => {
        if args.is_empty() {
          return Err(PerceusCodegenError::new(self.owner, "`&fn:call` requires a function argument"));
        }
        self.emit_call_dynamic(expr_ty, &args[0], &args[1..])
      }
      CoreCallIntrinsic::First => {
        self.expect_arity("first", args, 1)?;
        let recv_eff = self.effective_type(&args[0]);
        if extract_list_elem_type(recv_eff.as_ref()).is_some() {
          self.emit_list_edge_optional(expr_ty, &args[0], false)
        } else if matches!(recv_eff.as_ref(), CalcitTypeAnnotation::String) {
          self.emit_str_nth_or_first(expr_ty, &args[0], None)
        } else {
          Err(PerceusCodegenError::new(
            self.owner,
            format!("unsupported `first` receiver type `{recv_eff:?}` in Perceus RC WASM prototype backend"),
          ))
        }
      }
      CoreCallIntrinsic::Last => {
        self.expect_arity("last", args, 1)?;
        let recv_eff = self.effective_type(&args[0]);
        if extract_list_elem_type(recv_eff.as_ref()).is_some() {
          self.emit_list_edge_optional(expr_ty, &args[0], true)
        } else if matches!(recv_eff.as_ref(), CalcitTypeAnnotation::String) {
          self.emit_str_last(expr_ty, &args[0])
        } else {
          Err(PerceusCodegenError::new(
            self.owner,
            format!("unsupported `last` receiver type `{recv_eff:?}` in Perceus RC WASM prototype backend"),
          ))
        }
      }
      CoreCallIntrinsic::Rest => {
        self.expect_arity("rest", args, 1)?;
        let recv_eff = self.effective_type(&args[0]);
        if extract_list_elem_type(recv_eff.as_ref()).is_some() {
          self.emit_list_rest(expr_ty, &args[0])
        } else if matches!(recv_eff.as_ref(), CalcitTypeAnnotation::String) {
          self.emit_str_rest(&args[0])
        } else {
          Err(PerceusCodegenError::new(
            self.owner,
            format!("unsupported `rest` receiver type `{recv_eff:?}` in Perceus RC WASM prototype backend"),
          ))
        }
      }
      CoreCallIntrinsic::Reverse => {
        self.expect_arity("reverse", args, 1)?;
        let recv_eff = self.effective_type(&args[0]);
        if extract_list_elem_type(recv_eff.as_ref()).is_some() {
          self.emit_list_reverse(&args[0])
        } else {
          Err(PerceusCodegenError::new(
            self.owner,
            format!("unsupported `reverse` receiver type `{recv_eff:?}` in Perceus RC WASM prototype backend"),
          ))
        }
      }
      CoreCallIntrinsic::PairsMap => {
        self.expect_arity("pairs-map", args, 1)?;
        self.emit_pairs_map(expr_ty, &args[0])
      }
      CoreCallIntrinsic::Slice => {
        if args.len() < 2 || args.len() > 3 {
          return Err(PerceusCodegenError::new(
            self.owner,
            format!("`slice` expects 2 or 3 arguments, got {}", args.len()),
          ));
        }
        let recv_eff = self.effective_type(&args[0]);
        if extract_list_elem_type(recv_eff.as_ref()).is_some() {
          self.emit_list_slice(args)
        } else if matches!(recv_eff.as_ref(), CalcitTypeAnnotation::String) {
          self.emit_str_slice(args)
        } else {
          self.emit_call_method(expr_ty, None, &args[0], "slice", &args[1..])
        }
      }
      CoreCallIntrinsic::Subs => self.emit_str_slice(args),
      CoreCallIntrinsic::Replace => {
        self.expect_arity("replace", args, 3)?;
        self.emit_str_replace(&args[0], &args[1], &args[2])
      }
      CoreCallIntrinsic::Trim => self.emit_str_trim(args),
      CoreCallIntrinsic::Blank => {
        self.expect_arity("blank?", args, 1)?;
        self.emit_str_is_blank(&args[0])
      }
      CoreCallIntrinsic::StartsWith => {
        self.expect_arity("starts-with?", args, 2)?;
        self.emit_str_affix(&args[0], &args[1], false)
      }
      CoreCallIntrinsic::EndsWith => {
        self.expect_arity("ends-with?", args, 2)?;
        self.emit_str_affix(&args[0], &args[1], true)
      }
      CoreCallIntrinsic::StripPrefix => {
        self.expect_arity("strip-prefix", args, 2)?;
        self.emit_str_strip_affix(&args[0], &args[1], false)
      }
      CoreCallIntrinsic::StripSuffix => {
        self.expect_arity("strip-suffix", args, 2)?;
        self.emit_str_strip_affix(&args[0], &args[1], true)
      }
      CoreCallIntrinsic::Concat => {
        if args.is_empty() {
          return self.emit_list_literal(expr_ty, None, &[]);
        }
        let first_eff = self.effective_type(&args[0]);
        if matches!(first_eff.as_ref(), CalcitTypeAnnotation::String) {
          self.emit_str_variadic(args)
        } else {
          self.emit_list_concat(expr_ty, args)
        }
      }
      CoreCallIntrinsic::Union => {
        if args.is_empty() {
          return self.emit_set_literal(expr_ty, None, &[]);
        }
        let borrowed: Vec<&PerceusExpr> = args.iter().collect();
        self.emit_set_variadic_op(expr_ty, &borrowed, SetBinOp::Union)
      }
      CoreCallIntrinsic::Difference => {
        if args.is_empty() {
          return self.emit_set_literal(expr_ty, None, &[]);
        }
        let borrowed: Vec<&PerceusExpr> = args.iter().collect();
        self.emit_set_variadic_op(expr_ty, &borrowed, SetBinOp::Difference)
      }
      CoreCallIntrinsic::Intersection => {
        if args.is_empty() {
          return self.emit_set_literal(expr_ty, None, &[]);
        }
        let borrowed: Vec<&PerceusExpr> = args.iter().collect();
        self.emit_set_variadic_op(expr_ty, &borrowed, SetBinOp::Intersection)
      }
      CoreCallIntrinsic::Merge => {
        if args.is_empty() {
          return self.emit_map_literal(expr_ty, &CalcitTypeAnnotation::Never, &CalcitTypeAnnotation::Never, &[]);
        }
        let borrowed: Vec<&PerceusExpr> = args.iter().collect();
        self.emit_map_variadic_merge(expr_ty, &borrowed)
      }
      CoreCallIntrinsic::Str => self.emit_str_variadic(args),
      CoreCallIntrinsic::StrSpaced => self.emit_str_spaced(args),
      CoreCallIntrinsic::InternalStrSpaced => self.emit_internal_str_spaced(args),
      CoreCallIntrinsic::ToString => {
        self.expect_arity("to-string", args, 1)?;
        let eff = self.effective_type(&args[0]);
        if matches!(eff.as_ref(), CalcitTypeAnnotation::TypeVar(_) | CalcitTypeAnnotation::Dynamic) {
          return Err(PerceusCodegenError::new(
            self.owner.to_owned(),
            format!("E_WASM_TRAIT_TYPE_EVIDENCE: `calcit.core/to-string` requires concrete receiver type evidence, got `{eff}`"),
          ));
        }
        self.emit_call_proc(expr_ty, CalcitProc::TurnString, args)
      }
      CoreCallIntrinsic::Pow => self.emit_call_proc(expr_ty, CalcitProc::Pow, args),
      CoreCallIntrinsic::IsInteger => self.emit_call_proc(expr_ty, CalcitProc::IsInteger, args),
      CoreCallIntrinsic::StdioLine => self.emit_wasi_stdio_line(name, args),
      CoreCallIntrinsic::RefNew => self.emit_ref_new(expr_ty, args),
      CoreCallIntrinsic::Deref => {
        self.expect_arity("deref", args, 1)?;
        self.emit_ref_deref(expr_ty, &args[0])
      }
      CoreCallIntrinsic::Reset => {
        self.expect_arity("reset!", args, 2)?;
        self.emit_reset_ref_parts(expr_ty, &args[0], &args[1])
      }
      CoreCallIntrinsic::Swap => self.emit_ref_swap(expr_ty, args),
      CoreCallIntrinsic::IsRef => {
        self.expect_arity("ref?", args, 1)?;
        let eff = self.effective_type(&args[0]);
        self.emit_static_type_predicate(&args[0], extract_ref_payload_type(eff.as_ref()).is_some())
      }
      CoreCallIntrinsic::OptionOkOr => {
        self.expect_arity("option:ok-or", args, 2)?;
        self.emit_option_ok_or(expr_ty, &args[0], &args[1])
      }
      CoreCallIntrinsic::OptionOrResultMethod => {
        if args.is_empty() {
          return Err(PerceusCodegenError::new(
            self.owner,
            format!("`calcit.core/{name}` requires a receiver argument"),
          ));
        }
        let method = name.split_once(':').map(|(_, m)| m).unwrap_or(name);
        self.emit_call_method(expr_ty, None, &args[0], method, &args[1..])
      }
      CoreCallIntrinsic::CollectionEmpty => {
        self.expect_arity(name, args, 1)?;
        self.emit_call_method(expr_ty, None, &args[0], "empty", &[])
      }
      CoreCallIntrinsic::StrEmpty => {
        self.expect_arity(name, args, 1)?;
        self.emit_expr(&args[0])?;
        self.emit(Instruction::Call(FN_RC_DROP));
        let zero = self.alloc_local(ValType::I32);
        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::LocalSet(zero));
        let empty = self.emit_alloc_bytes_of_len(zero, DESC_STRING);
        self.emit(Instruction::LocalGet(empty));
        Ok(())
      }
      CoreCallIntrinsic::NumberEmpty => {
        self.expect_arity(name, args, 1)?;
        self.emit_expr(&args[0])?;
        self.emit(Instruction::Drop);
        self.emit(Instruction::F64Const(Ieee64::from(0.0)));
        Ok(())
      }
      CoreCallIntrinsic::CollectionMax => {
        self.expect_arity(name, args, 1)?;
        self.emit_collection_min_max(expr_ty, &args[0], true)
      }
      CoreCallIntrinsic::CollectionMin => {
        self.expect_arity(name, args, 1)?;
        self.emit_collection_min_max(expr_ty, &args[0], false)
      }
      CoreCallIntrinsic::StrFindIndex => {
        self.expect_arity(name, args, 2)?;
        self.emit_str_find_index_optional(expr_ty, &args[0], &args[1])
      }
      CoreCallIntrinsic::CharFromCode => {
        self.expect_arity(name, args, 1)?;
        self.emit_char_from_code(&args[0])
      }
      CoreCallIntrinsic::GetCharCode => {
        self.expect_arity(name, args, 1)?;
        self.emit_get_char_code(&args[0])
      }
      CoreCallIntrinsic::Mapcat => {
        self.expect_arity(name, args, 2)?;
        self.emit_list_flat_map(expr_ty, &args[0], &args[1])
      }
      CoreCallIntrinsic::Identity => {
        self.expect_arity("identity", args, 1)?;
        self.emit_expr(&args[0])
      }
      CoreCallIntrinsic::SliceList => self.emit_list_slice(args),
      CoreCallIntrinsic::SliceString => self.emit_str_slice(args),
      CoreCallIntrinsic::Compare => {
        self.expect_arity(name, args, 2)?;
        self.emit_generic_compare(&args[0], &args[1])
      }
      CoreCallIntrinsic::Hash => {
        self.expect_arity(name, args, 1)?;
        self.emit_hash_proc(&args[0])
      }
      CoreCallIntrinsic::Range => self.emit_list_range(args),
      CoreCallIntrinsic::Repeat => self.emit_list_repeat(args),
      CoreCallIntrinsic::Sort => self.emit_list_sort(args),
      CoreCallIntrinsic::SortBy => {
        self.expect_arity(name, args, 2)?;
        self.emit_list_sort_by(&args[0], &args[1])
      }
      CoreCallIntrinsic::Butlast => {
        self.expect_arity("butlast", args, 1)?;
        self.emit_list_butlast(&args[0])
      }
      CoreCallIntrinsic::Find => {
        self.expect_arity("find", args, 2)?;
        self.emit_list_find(expr_ty, &args[0], &args[1], false)
      }
      CoreCallIntrinsic::FindIndex => {
        self.expect_arity("find-index", args, 2)?;
        self.emit_list_find(expr_ty, &args[0], &args[1], true)
      }
      CoreCallIntrinsic::MapIndexed => {
        self.expect_arity("map-indexed", args, 2)?;
        self.emit_list_map_indexed(expr_ty, &args[0], &args[1])
      }
      CoreCallIntrinsic::Each => {
        self.expect_arity("each", args, 2)?;
        let recv_eff = self.effective_type(&args[0]);
        if extract_list_elem_type(recv_eff.as_ref()).is_some() {
          self.emit_list_each(&args[0], &args[1])
        } else {
          self.emit_call_method(expr_ty, None, &args[0], "each", &args[1..])
        }
      }
      CoreCallIntrinsic::DestructList => {
        self.expect_arity("destruct-list", args, 1)?;
        self.emit_destruct_list(expr_ty, &args[0])
      }
      CoreCallIntrinsic::DestructSet => {
        self.expect_arity("destruct-set", args, 1)?;
        self.emit_set_destruct(expr_ty, &args[0])
      }
      CoreCallIntrinsic::DestructMap => {
        self.expect_arity("destruct-map", args, 1)?;
        self.emit_map_destruct(expr_ty, &args[0])
      }
      CoreCallIntrinsic::DestructStr => {
        self.expect_arity("destruct-str", args, 1)?;
        self.emit_str_destruct(expr_ty, &args[0])
      }
      CoreCallIntrinsic::ParseFloat => {
        self.expect_arity("parse-float", args, 1)?;
        self.emit_parse_float_result(expr_ty, &args[0])
      }
      CoreCallIntrinsic::Keys => {
        self.expect_arity("keys", args, 1)?;
        self.emit_map_keys(expr_ty, &args[0])
      }
      CoreCallIntrinsic::FilterMapKv => {
        self.expect_arity("filter-map-kv", args, 2)?;
        self.emit_map_filter_map_kv(expr_ty, &args[0], &args[1])
      }
      CoreCallIntrinsic::ToPairs => {
        self.expect_arity("to-pairs", args, 1)?;
        self.emit_map_to_pairs(expr_ty, &args[0], true)
      }
      CoreCallIntrinsic::JoinString => {
        if args.len() == 2 {
          let a0_eff = self.effective_type(&args[0]);
          if extract_list_elem_type(a0_eff.as_ref()).is_some() {
            self.emit_list_join_string(&args[0], &args[1])
          } else {
            self.emit_list_join_string(&args[1], &args[0])
          }
        } else {
          Err(PerceusCodegenError::new(
            self.owner,
            format!("`{name}` expects 2 arguments, got {}", args.len()),
          ))
        }
      }
      CoreCallIntrinsic::Split => {
        self.expect_arity("split", args, 2)?;
        self.emit_str_split(&args[0], &args[1], false)
      }
      CoreCallIntrinsic::SplitLines => {
        self.expect_arity("split-lines", args, 1)?;
        self.emit_str_split_lines(&args[0])
      }
      CoreCallIntrinsic::TupleConstruct => self.emit_tuple_construct(expr_ty, args),
      CoreCallIntrinsic::TupleNth => {
        self.expect_arity("&tuple:nth", args, 2)?;
        self.emit_tuple_nth(expr_ty, &args[0], &args[1])
      }
      CoreCallIntrinsic::Update => {
        self.expect_arity("update", args, 3)?;
        self.emit_core_update(expr_ty, &args[0], &args[1], &args[2])
      }
      CoreCallIntrinsic::BufferToUtf8Alias => {
        self.expect_arity("buffer->utf8", args, 1)?;
        self.emit_buffer_recode(&args[0], DESC_STRING)
      }
      CoreCallIntrinsic::StrToUtf8Bytes => {
        self.expect_arity(name, args, 1)?;
        self.emit_buffer_recode(&args[0], DESC_BUFFER)
      }
      CoreCallIntrinsic::StrUtf8ByteCount => {
        self.expect_arity(name, args, 1)?;
        self.emit_call_proc(expr_ty, CalcitProc::NativeStrUtf8ByteCount, args)
      }
      CoreCallIntrinsic::DecodeMapAs => {
        if crate::perceus_codecs::try_emit_codec_core_call(self, expr_ty, name, args)? {
          return Ok(());
        }
        self.expect_arity("decode-map-as", args, 2)?;
        self.emit_decode_map_as(expr_ty, &args[0], &args[1])
      }
      CoreCallIntrinsic::TryParseCirruEdnAs => {
        if crate::perceus_codecs::try_emit_codec_core_call(self, expr_ty, name, args)? {
          return Ok(());
        }
        self.expect_arity("try-parse-cirru-edn-as", args, 2)?;
        self.emit_try_parse_cirru_edn_as(expr_ty, &args[0], &args[1])
      }
      CoreCallIntrinsic::NumberConvert => {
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
            // Finite check: `(n - n) == 0.0` is 1 iff `n` is finite in IEEE-754.
            self.emit(Instruction::LocalGet(n_tmp));
            self.emit(Instruction::LocalGet(n_tmp));
            self.emit(Instruction::F64Sub);
            self.emit(Instruction::F64Const(Ieee64::from(0.0)));
            self.emit(Instruction::F64Eq);

            self.emit(Instruction::LocalGet(n_tmp));
            self.emit(Instruction::LocalGet(n_tmp));
            self.emit(Instruction::F64Trunc);
            self.emit(Instruction::F64Eq);
            self.emit(Instruction::I32And);

            self.emit(Instruction::LocalGet(n_tmp));
            self.emit(Instruction::F64Const(Ieee64::from(min_v)));
            self.emit(Instruction::F64Ge);
            self.emit(Instruction::I32And);

            self.emit(Instruction::LocalGet(n_tmp));
            self.emit(Instruction::F64Const(Ieee64::from(max_v)));
            self.emit(Instruction::F64Le);
            self.emit(Instruction::I32And);
          }
        }

        self.emit(Instruction::If(BlockType::Result(ValType::I32)));
        self.block_depth += 1;
        {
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
          self.emit(Instruction::LocalGet(n_tmp));
          self.emit(Instruction::F64Store(mem_f64(EnumLayout::payload_offset(0))));
          self.emit(Instruction::LocalGet(ptr));
        }
        self.emit(Instruction::Else);
        {
          let err_msg = format!("{name}: value out of range");
          let (addr, len) = self.registry.lookup_string(err_msg.as_bytes());
          self.emit(Instruction::I32Const(addr));
          self.emit(Instruction::I32Const(len));
          self.emit(Instruction::Call(FN_STR_FROM_RODATA));
          let err_tmp = self.alloc_local(ValType::I32);
          self.emit(Instruction::LocalSet(err_tmp));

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
          self.emit(Instruction::LocalGet(err_tmp));
          self.emit(Instruction::I32Store(mem_i32(EnumLayout::payload_offset(0))));
          self.emit(Instruction::LocalGet(ptr));
        }
        self.emit(Instruction::End);
        self.block_depth -= 1;
        Ok(())
      }
      CoreCallIntrinsic::AssertNumeric => {
        self.expect_arity("&assert-numeric", args, 1)?;
        if let Some(kind) = NativeNumericKind::from_type(expr_ty)
          && self.can_emit_native_arith(&args[0], kind)
        {
          self.emit_native_numeric_expr(&args[0], kind)?;
          self.emit_native_to_f64(kind);
          Ok(())
        } else {
          self.emit_expr(&args[0])
        }
      }
      CoreCallIntrinsic::ApplyProc
        if args.len() >= 2
          && matches!(&args[0].kind, PerceusExprKind::Literal(TypedLiteral::Str(s)) if s.as_ref() == "&list:concat") =>
      {
        let out_elem = extract_list_elem_type(expr_ty).unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Never));
        let elem_vt = wasm_val_type(out_elem.as_ref());
        let elem_heap = classify_ownership(out_elem.as_ref()).is_heap_managed() && elem_vt == ValType::I32;
        let desc_id = if elem_heap { DESC_LIST_HEAP } else { DESC_LIST_SCALAR };
        let zero = self.alloc_local(ValType::I32);
        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::LocalSet(zero));
        let acc = self.emit_alloc_list_of_len(zero, desc_id);

        // Append fixed list args `args[1..args.len()-1]`, then iterate tail `List<List<T>>` at `args[args.len()-1]`.
        let append_one_list = |cg: &mut Self, list_local: u32, acc_local: u32| {
          let l_len = cg.alloc_local(ValType::I32);
          cg.emit(Instruction::LocalGet(list_local));
          cg.emit(Instruction::I32Load(mem_i32(8)));
          cg.emit(Instruction::LocalSet(l_len));
          let j = cg.alloc_local(ValType::I32);
          let ev = cg.alloc_local(elem_vt);
          cg.emit(Instruction::I32Const(0));
          cg.emit(Instruction::LocalSet(j));
          cg.emit(Instruction::Block(BlockType::Empty));
          cg.emit(Instruction::Loop(BlockType::Empty));
          cg.block_depth += 2;
          {
            cg.emit(Instruction::LocalGet(j));
            cg.emit(Instruction::LocalGet(l_len));
            cg.emit(Instruction::I32GeU);
            cg.emit(Instruction::BrIf(1));
            cg.emit(Instruction::LocalGet(list_local));
            cg.emit(Instruction::LocalGet(j));
            cg.emit(Instruction::I32Const(3));
            cg.emit(Instruction::I32Shl);
            cg.emit(Instruction::I32Add);
            cg.emit_load_slot(16, elem_vt);
            cg.emit(Instruction::LocalSet(ev));
            if elem_heap {
              cg.emit(Instruction::LocalGet(ev));
              cg.emit(Instruction::Call(FN_RC_DUP));
            }
            let old_len = cg.alloc_local(ValType::I32);
            cg.emit(Instruction::LocalGet(acc_local));
            cg.emit(Instruction::I32Load(mem_i32(8)));
            cg.emit(Instruction::LocalSet(old_len));
            cg.emit(Instruction::LocalGet(acc_local));
            cg.emit(Instruction::I32Const(desc_id));
            cg.emit(Instruction::Call(FN_LIST_PREPARE_APPEND));
            cg.emit(Instruction::LocalTee(acc_local));
            cg.emit(Instruction::LocalGet(old_len));
            cg.emit(Instruction::I32Const(3));
            cg.emit(Instruction::I32Shl);
            cg.emit(Instruction::I32Add);
            cg.emit(Instruction::LocalGet(ev));
            cg.emit_store_slot(16, elem_vt);
            cg.emit(Instruction::LocalGet(j));
            cg.emit(Instruction::I32Const(1));
            cg.emit(Instruction::I32Add);
            cg.emit(Instruction::LocalSet(j));
            cg.emit(Instruction::Br(0));
          }
          cg.emit(Instruction::End);
          cg.emit(Instruction::End);
          cg.block_depth -= 2;
        };

        for fixed_list in &args[1..args.len() - 1] {
          self.emit_expr(fixed_list)?;
          let l_tmp = self.alloc_local(ValType::I32);
          self.emit(Instruction::LocalSet(l_tmp));
          append_one_list(self, l_tmp, acc);
          self.emit(Instruction::LocalGet(l_tmp));
          self.emit(Instruction::Call(FN_RC_DROP));
        }

        self.emit_expr(&args[args.len() - 1])?;
        let tail_lists = self.alloc_local(ValType::I32);
        let tail_len = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalTee(tail_lists));
        self.emit(Instruction::I32Load(mem_i32(8)));
        self.emit(Instruction::LocalSet(tail_len));
        let outer_i = self.alloc_local(ValType::I32);
        let sub_list = self.alloc_local(ValType::I32);
        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::LocalSet(outer_i));
        self.emit(Instruction::Block(BlockType::Empty));
        self.emit(Instruction::Loop(BlockType::Empty));
        self.block_depth += 2;
        {
          self.emit(Instruction::LocalGet(outer_i));
          self.emit(Instruction::LocalGet(tail_len));
          self.emit(Instruction::I32GeU);
          self.emit(Instruction::BrIf(1));
          self.emit(Instruction::LocalGet(tail_lists));
          self.emit(Instruction::LocalGet(outer_i));
          self.emit(Instruction::I32Const(3));
          self.emit(Instruction::I32Shl);
          self.emit(Instruction::I32Add);
          self.emit(Instruction::I32Load(mem_i32(16)));
          self.emit(Instruction::LocalSet(sub_list));
          append_one_list(self, sub_list, acc);
          self.emit(Instruction::LocalGet(outer_i));
          self.emit(Instruction::I32Const(1));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::LocalSet(outer_i));
          self.emit(Instruction::Br(0));
        }
        self.emit(Instruction::End);
        self.emit(Instruction::End);
        self.block_depth -= 2;
        self.emit(Instruction::LocalGet(tail_lists));
        self.emit(Instruction::Call(FN_RC_DROP));
        self.emit(Instruction::LocalGet(acc));
        Ok(())
      }
      CoreCallIntrinsic::ApplyProc
        if args.len() >= 2 && matches!(&args[0].kind, PerceusExprKind::Literal(TypedLiteral::Str(s)) if s.as_ref() == "&+") =>
      {
        // Sum fixed f64 arguments `args[1..args.len()-1]` plus all elements of tail `List<Number>` at `args[args.len()-1]`.
        // Seed `acc` from the first operand so `(&+ & ([] -0.0))` preserves `-0.0` (only empty sums return `+0.0`).
        let acc = self.alloc_local(ValType::F64);
        let has_val = self.alloc_local(ValType::I32);
        let v_tmp = self.alloc_local(ValType::F64);
        self.emit(Instruction::F64Const(Ieee64::from(0.0)));
        self.emit(Instruction::LocalSet(acc));
        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::LocalSet(has_val));
        for fixed in &args[1..args.len() - 1] {
          self.emit_expr(fixed)?;
          self.emit(Instruction::LocalSet(v_tmp));
          self.emit(Instruction::LocalGet(has_val));
          self.emit(Instruction::If(BlockType::Empty));
          self.block_depth += 1;
          self.emit(Instruction::LocalGet(acc));
          self.emit(Instruction::LocalGet(v_tmp));
          self.emit(Instruction::F64Add);
          self.emit(Instruction::LocalSet(acc));
          self.emit(Instruction::Else);
          self.emit(Instruction::LocalGet(v_tmp));
          self.emit(Instruction::LocalSet(acc));
          self.emit(Instruction::I32Const(1));
          self.emit(Instruction::LocalSet(has_val));
          self.emit(Instruction::End);
          self.block_depth -= 1;
        }
        self.emit_expr(&args[args.len() - 1])?;
        let tail_ptr = self.alloc_local(ValType::I32);
        let tail_len = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalTee(tail_ptr));
        self.emit(Instruction::I32Load(mem_i32(8)));
        self.emit(Instruction::LocalSet(tail_len));
        let idx = self.alloc_local(ValType::I32);
        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::LocalSet(idx));
        self.emit(Instruction::Block(BlockType::Empty));
        self.emit(Instruction::Loop(BlockType::Empty));
        self.block_depth += 2;
        {
          self.emit(Instruction::LocalGet(idx));
          self.emit(Instruction::LocalGet(tail_len));
          self.emit(Instruction::I32GeU);
          self.emit(Instruction::BrIf(1));
          self.emit(Instruction::LocalGet(tail_ptr));
          self.emit(Instruction::LocalGet(idx));
          self.emit(Instruction::I32Const(3));
          self.emit(Instruction::I32Shl);
          self.emit(Instruction::I32Add);
          self.emit(Instruction::F64Load(mem_f64(16)));
          self.emit(Instruction::LocalSet(v_tmp));
          self.emit(Instruction::LocalGet(has_val));
          self.emit(Instruction::If(BlockType::Empty));
          self.block_depth += 1;
          self.emit(Instruction::LocalGet(acc));
          self.emit(Instruction::LocalGet(v_tmp));
          self.emit(Instruction::F64Add);
          self.emit(Instruction::LocalSet(acc));
          self.emit(Instruction::Else);
          self.emit(Instruction::LocalGet(v_tmp));
          self.emit(Instruction::LocalSet(acc));
          self.emit(Instruction::I32Const(1));
          self.emit(Instruction::LocalSet(has_val));
          self.emit(Instruction::End);
          self.block_depth -= 1;
          self.emit(Instruction::LocalGet(idx));
          self.emit(Instruction::I32Const(1));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::LocalSet(idx));
          self.emit(Instruction::Br(0));
        }
        self.emit(Instruction::End);
        self.emit(Instruction::End);
        self.block_depth -= 2;
        self.emit(Instruction::LocalGet(tail_ptr));
        self.emit(Instruction::Call(FN_RC_DROP));
        self.emit(Instruction::LocalGet(acc));
        Ok(())
      }
      CoreCallIntrinsic::ApplyProc
        if args.len() >= 2
          && matches!(&args[0].kind, PerceusExprKind::Literal(TypedLiteral::Str(s)) if matches!(s.as_ref(), "[]" | "list")) =>
      {
        // Construct a list from fixed items `args[1..args.len()-1]` plus tail list `args[args.len()-1]`.
        let tail_expr = &args[args.len() - 1];
        if args.len() == 2 {
          return self.emit_expr(tail_expr);
        }
        let tail_eff = self.effective_type(tail_expr);
        if matches!(tail_eff.as_ref(), CalcitTypeAnnotation::Tuple(_)) {
          return Err(PerceusCodegenError::new(
            self.owner,
            "unsupported heterogeneous Tuple tail in `[]` spread with fixed prefix on Perceus RC WASM backend",
          ));
        }
        let out_elem = extract_list_elem_type(expr_ty)
          .or_else(|| extract_list_elem_type(self.effective_type(tail_expr).as_ref()))
          .unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Any));
        let elem_vt = wasm_val_type(out_elem.as_ref());
        let elem_heap = classify_ownership(out_elem.as_ref()).is_heap_managed() && elem_vt == ValType::I32;
        let desc_id = if elem_heap { DESC_LIST_HEAP } else { DESC_LIST_SCALAR };
        let zero = self.alloc_local(ValType::I32);
        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::LocalSet(zero));
        let acc = self.emit_alloc_list_of_len(zero, desc_id);
        for fixed in &args[1..args.len() - 1] {
          let f_eff = self.effective_type(fixed);
          let ev = self.alloc_local(elem_vt);
          if matches!(out_elem.as_ref(), CalcitTypeAnnotation::Any | CalcitTypeAnnotation::Dynamic)
            && !matches!(f_eff.as_ref(), CalcitTypeAnnotation::Any | CalcitTypeAnnotation::Dynamic)
          {
            self.emit_any_box(fixed, "")?;
          } else {
            self.emit_expr(fixed)?;
          }
          self.emit(Instruction::LocalSet(ev));
          let old_len = self.alloc_local(ValType::I32);
          self.emit(Instruction::LocalGet(acc));
          self.emit(Instruction::I32Load(mem_i32(8)));
          self.emit(Instruction::LocalSet(old_len));
          self.emit(Instruction::LocalGet(acc));
          self.emit(Instruction::I32Const(desc_id));
          self.emit(Instruction::Call(FN_LIST_PREPARE_APPEND));
          self.emit(Instruction::LocalTee(acc));
          self.emit(Instruction::LocalGet(old_len));
          self.emit(Instruction::I32Const(3));
          self.emit(Instruction::I32Shl);
          self.emit(Instruction::I32Add);
          self.emit(Instruction::LocalGet(ev));
          self.emit_store_slot(16, elem_vt);
        }
        self.emit_expr(tail_expr)?;
        let tail_ptr = self.alloc_local(ValType::I32);
        let tail_len = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalTee(tail_ptr));
        self.emit(Instruction::I32Load(mem_i32(8)));
        self.emit(Instruction::LocalSet(tail_len));
        let j = self.alloc_local(ValType::I32);
        let ev = self.alloc_local(elem_vt);
        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::LocalSet(j));
        self.emit(Instruction::Block(BlockType::Empty));
        self.emit(Instruction::Loop(BlockType::Empty));
        self.block_depth += 2;
        {
          self.emit(Instruction::LocalGet(j));
          self.emit(Instruction::LocalGet(tail_len));
          self.emit(Instruction::I32GeU);
          self.emit(Instruction::BrIf(1));
          self.emit(Instruction::LocalGet(tail_ptr));
          self.emit(Instruction::LocalGet(j));
          self.emit(Instruction::I32Const(3));
          self.emit(Instruction::I32Shl);
          self.emit(Instruction::I32Add);
          self.emit_load_slot(16, elem_vt);
          self.emit(Instruction::LocalSet(ev));
          if elem_heap {
            self.emit(Instruction::LocalGet(ev));
            self.emit(Instruction::Call(FN_RC_DUP));
          }
          let old_len = self.alloc_local(ValType::I32);
          self.emit(Instruction::LocalGet(acc));
          self.emit(Instruction::I32Load(mem_i32(8)));
          self.emit(Instruction::LocalSet(old_len));
          self.emit(Instruction::LocalGet(acc));
          self.emit(Instruction::I32Const(desc_id));
          self.emit(Instruction::Call(FN_LIST_PREPARE_APPEND));
          self.emit(Instruction::LocalTee(acc));
          self.emit(Instruction::LocalGet(old_len));
          self.emit(Instruction::I32Const(3));
          self.emit(Instruction::I32Shl);
          self.emit(Instruction::I32Add);
          self.emit(Instruction::LocalGet(ev));
          self.emit_store_slot(16, elem_vt);
          self.emit(Instruction::LocalGet(j));
          self.emit(Instruction::I32Const(1));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::LocalSet(j));
          self.emit(Instruction::Br(0));
        }
        self.emit(Instruction::End);
        self.emit(Instruction::End);
        self.block_depth -= 2;
        self.emit(Instruction::LocalGet(tail_ptr));
        self.emit(Instruction::Call(FN_RC_DROP));
        self.emit(Instruction::LocalGet(acc));
        Ok(())
      }
      CoreCallIntrinsic::ApplyProc
        if args.len() >= 3
          && matches!(&args[0].kind, PerceusExprKind::Literal(TypedLiteral::Str(s)) if s.as_ref() == "&map:dissoc") =>
      {
        // `(&apply-proc "|&map:dissoc" map fixed_keys... tail_key_list)`
        let map_expr = &args[1];
        let fixed_keys = &args[2..args.len() - 1];
        let tail_expr = &args[args.len() - 1];
        let map_eff = self.effective_type(map_expr);
        let (mut k_acc, v_acc) = extract_map_kv_types(map_eff.as_ref())
          .unwrap_or_else(|| (Arc::new(CalcitTypeAnnotation::Never), Arc::new(CalcitTypeAnnotation::Never)));
        for k_expr in fixed_keys {
          let k_eff = self.effective_type(k_expr);
          k_acc = merge_type_evidence(&k_acc, &k_eff);
        }
        if let Some(tail_elem) = extract_list_elem_type(self.effective_type(tail_expr).as_ref()) {
          k_acc = merge_type_evidence(&k_acc, &tail_elem);
        }
        let k_val_ty = wasm_val_type(k_acc.as_ref());
        let k_is_heap = classify_ownership(k_acc.as_ref()).is_heap_managed() && k_val_ty == ValType::I32;
        let v_is_heap = classify_ownership(v_acc.as_ref()).is_heap_managed();
        let desc_id = map_desc_id(k_is_heap, v_is_heap);

        self.emit_expr(map_expr)?;
        let map_tmp = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalSet(map_tmp));

        let mut k_tmps = Vec::with_capacity(fixed_keys.len());
        for k_expr in fixed_keys {
          self.emit_expr(k_expr)?;
          let tmp = self.alloc_local(k_val_ty);
          self.emit(Instruction::LocalSet(tmp));
          k_tmps.push(tmp);
        }
        self.emit_expr(tail_expr)?;
        let tail_ptr = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalSet(tail_ptr));

        for k_tmp in k_tmps {
          let idx_tmp = self.alloc_local(ValType::I32);
          self.emit_map_find_index_with_depth(map_tmp, k_tmp, k_acc.as_ref(), 0)?;
          self.emit(Instruction::LocalSet(idx_tmp));
          if k_is_heap {
            self.emit(Instruction::LocalGet(k_tmp));
            self.emit(Instruction::Call(FN_RC_DROP));
          }
          self.emit(Instruction::LocalGet(idx_tmp));
          self.emit(Instruction::I32Const(0));
          self.emit(Instruction::I32GeS);
          self.emit(Instruction::If(BlockType::Empty));
          self.block_depth += 1;
          self.emit(Instruction::LocalGet(map_tmp));
          self.emit(Instruction::LocalGet(idx_tmp));
          self.emit(Instruction::I32Const(desc_id));
          self.emit(Instruction::Call(FN_MAP_REMOVE_AT));
          self.emit(Instruction::LocalSet(map_tmp));
          self.emit(Instruction::End);
          self.block_depth -= 1;
        }

        let tail_len = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalGet(tail_ptr));
        self.emit(Instruction::I32Load(mem_i32(8)));
        self.emit(Instruction::LocalSet(tail_len));
        if fixed_keys.is_empty() {
          // Preserve public `dissoc` contract: at least one key must be supplied.
          self.emit(Instruction::LocalGet(tail_len));
          self.emit(Instruction::I32Eqz);
          self.emit(Instruction::If(BlockType::Empty));
          self.block_depth += 1;
          self.emit(Instruction::LocalGet(tail_ptr));
          self.emit(Instruction::Call(FN_RC_DROP));
          self.emit(Instruction::LocalGet(map_tmp));
          self.emit(Instruction::Call(FN_RC_DROP));
          self.emit(Instruction::Unreachable);
          self.emit(Instruction::End);
          self.block_depth -= 1;
        }
        let j = self.alloc_local(ValType::I32);
        let k_elem = self.alloc_local(k_val_ty);
        let idx_tmp = self.alloc_local(ValType::I32);
        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::LocalSet(j));
        self.emit(Instruction::Block(BlockType::Empty));
        self.emit(Instruction::Loop(BlockType::Empty));
        self.block_depth += 2;
        {
          self.emit(Instruction::LocalGet(j));
          self.emit(Instruction::LocalGet(tail_len));
          self.emit(Instruction::I32GeU);
          self.emit(Instruction::BrIf(1));
          self.emit(Instruction::LocalGet(tail_ptr));
          self.emit(Instruction::LocalGet(j));
          self.emit(Instruction::I32Const(3));
          self.emit(Instruction::I32Shl);
          self.emit(Instruction::I32Add);
          self.emit_load_slot(16, k_val_ty);
          self.emit(Instruction::LocalSet(k_elem));
          self.emit_map_find_index_with_depth(map_tmp, k_elem, k_acc.as_ref(), 0)?;
          self.emit(Instruction::LocalSet(idx_tmp));
          self.emit(Instruction::LocalGet(idx_tmp));
          self.emit(Instruction::I32Const(0));
          self.emit(Instruction::I32GeS);
          self.emit(Instruction::If(BlockType::Empty));
          self.block_depth += 1;
          self.emit(Instruction::LocalGet(map_tmp));
          self.emit(Instruction::LocalGet(idx_tmp));
          self.emit(Instruction::I32Const(desc_id));
          self.emit(Instruction::Call(FN_MAP_REMOVE_AT));
          self.emit(Instruction::LocalSet(map_tmp));
          self.emit(Instruction::End);
          self.block_depth -= 1;
          self.emit(Instruction::LocalGet(j));
          self.emit(Instruction::I32Const(1));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::LocalSet(j));
          self.emit(Instruction::Br(0));
        }
        self.emit(Instruction::End);
        self.emit(Instruction::End);
        self.block_depth -= 2;
        self.emit(Instruction::LocalGet(tail_ptr));
        self.emit(Instruction::Call(FN_RC_DROP));
        self.emit(Instruction::LocalGet(map_tmp));
        Ok(())
      }
      CoreCallIntrinsic::ApplyProc
        if args.len() >= 2 && matches!(&args[0].kind, PerceusExprKind::Literal(TypedLiteral::Str(s)) if s.as_ref() == "&merge") =>
      {
        // `(&apply-proc "|&merge" fixed_maps... tail_map_list)` (supports both `args.len() >= 3` and tail-only `args.len() == 2`).
        let fixed_maps = &args[1..args.len() - 1];
        let tail_expr = &args[args.len() - 1];
        let (k_ty, v_ty) = extract_map_kv_types(expr_ty)
          .or_else(|| {
            fixed_maps
              .first()
              .and_then(|b| extract_map_kv_types(self.effective_type(b).as_ref()))
          })
          .or_else(|| extract_list_elem_type(self.effective_type(tail_expr).as_ref()).and_then(|et| extract_map_kv_types(et.as_ref())))
          .unwrap_or_else(|| (Arc::new(CalcitTypeAnnotation::Never), Arc::new(CalcitTypeAnnotation::Never)));
        let k_vt = wasm_val_type(k_ty.as_ref());
        let v_vt = wasm_val_type(v_ty.as_ref());
        let k_heap = classify_ownership(k_ty.as_ref()).is_heap_managed() && k_vt == ValType::I32;
        let v_heap = classify_ownership(v_ty.as_ref()).is_heap_managed() && v_vt == ValType::I32;

        let acc = self.alloc_local(ValType::I32);
        let mut fixed_ptrs = Vec::with_capacity(fixed_maps.len());
        if let Some((first_m, rest_m)) = fixed_maps.split_first() {
          self.emit_expr(first_m)?;
          self.emit(Instruction::LocalSet(acc));
          for m in rest_m {
            self.emit_expr(m)?;
            let mp = self.alloc_local(ValType::I32);
            self.emit(Instruction::LocalSet(mp));
            fixed_ptrs.push(mp);
          }
        } else {
          let m_desc = map_desc_id(k_heap, v_heap);
          self.emit(Instruction::I32Const(16));
          self.emit(Instruction::Call(FN_ALLOC));
          self.emit(Instruction::LocalTee(acc));
          self.emit(Instruction::I32Const((16 << 16) | (m_desc & 0xFFFF)));
          self.emit(Instruction::I32Store(mem_i32(4)));
          self.emit(Instruction::LocalGet(acc));
          self.emit(Instruction::I32Const(0));
          self.emit(Instruction::I32Store(mem_i32(8)));
          self.emit(Instruction::LocalGet(acc));
          self.emit(Instruction::I32Const(0));
          self.emit(Instruction::I32Store(mem_i32(12)));
        }
        self.emit_expr(tail_expr)?;
        let tail_ptr = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalSet(tail_ptr));

        let merge_one_map = |cg: &mut Self, src_map: u32, acc_map: u32| -> Result<(), PerceusCodegenError> {
          let m_len = cg.alloc_local(ValType::I32);
          cg.emit(Instruction::LocalGet(src_map));
          cg.emit(Instruction::I32Load(mem_i32(8)));
          cg.emit(Instruction::LocalSet(m_len));
          let idx = cg.alloc_local(ValType::I32);
          let kv_k = cg.alloc_local(k_vt);
          let kv_v = cg.alloc_local(v_vt);
          cg.emit(Instruction::I32Const(0));
          cg.emit(Instruction::LocalSet(idx));
          cg.emit(Instruction::Block(BlockType::Empty));
          cg.emit(Instruction::Loop(BlockType::Empty));
          cg.block_depth += 2;
          {
            cg.emit(Instruction::LocalGet(idx));
            cg.emit(Instruction::LocalGet(m_len));
            cg.emit(Instruction::I32GeU);
            cg.emit(Instruction::BrIf(1));
            cg.emit(Instruction::LocalGet(src_map));
            cg.emit(Instruction::LocalGet(idx));
            cg.emit(Instruction::I32Const(4));
            cg.emit(Instruction::I32Shl);
            cg.emit(Instruction::I32Add);
            cg.emit_load_slot(16, k_vt);
            cg.emit(Instruction::LocalSet(kv_k));
            cg.emit(Instruction::LocalGet(src_map));
            cg.emit(Instruction::LocalGet(idx));
            cg.emit(Instruction::I32Const(4));
            cg.emit(Instruction::I32Shl);
            cg.emit(Instruction::I32Add);
            cg.emit_load_slot(24, v_vt);
            cg.emit(Instruction::LocalSet(kv_v));
            if k_heap {
              cg.emit(Instruction::LocalGet(kv_k));
              cg.emit(Instruction::Call(FN_RC_DUP));
            }
            if v_heap {
              cg.emit(Instruction::LocalGet(kv_v));
              cg.emit(Instruction::Call(FN_RC_DUP));
            }
            let next_acc = cg.emit_map_put_kv(acc_map, kv_k, kv_v, k_ty.as_ref(), v_ty.as_ref(), true)?;
            cg.emit(Instruction::LocalGet(next_acc));
            cg.emit(Instruction::LocalSet(acc_map));
            cg.emit(Instruction::LocalGet(idx));
            cg.emit(Instruction::I32Const(1));
            cg.emit(Instruction::I32Add);
            cg.emit(Instruction::LocalSet(idx));
            cg.emit(Instruction::Br(0));
          }
          cg.emit(Instruction::End);
          cg.emit(Instruction::End);
          cg.block_depth -= 2;
          Ok(())
        };

        for mp in fixed_ptrs {
          merge_one_map(self, mp, acc)?;
          self.emit(Instruction::LocalGet(mp));
          self.emit(Instruction::Call(FN_RC_DROP));
        }

        let tail_len = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalGet(tail_ptr));
        self.emit(Instruction::I32Load(mem_i32(8)));
        self.emit(Instruction::LocalSet(tail_len));
        let oi = self.alloc_local(ValType::I32);
        let sub_m = self.alloc_local(ValType::I32);
        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::LocalSet(oi));
        self.emit(Instruction::Block(BlockType::Empty));
        self.emit(Instruction::Loop(BlockType::Empty));
        self.block_depth += 2;
        {
          self.emit(Instruction::LocalGet(oi));
          self.emit(Instruction::LocalGet(tail_len));
          self.emit(Instruction::I32GeU);
          self.emit(Instruction::BrIf(1));
          self.emit(Instruction::LocalGet(tail_ptr));
          self.emit(Instruction::LocalGet(oi));
          self.emit(Instruction::I32Const(3));
          self.emit(Instruction::I32Shl);
          self.emit(Instruction::I32Add);
          self.emit(Instruction::I32Load(mem_i32(16)));
          self.emit(Instruction::LocalSet(sub_m));
          merge_one_map(self, sub_m, acc)?;
          self.emit(Instruction::LocalGet(oi));
          self.emit(Instruction::I32Const(1));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::LocalSet(oi));
          self.emit(Instruction::Br(0));
        }
        self.emit(Instruction::End);
        self.emit(Instruction::End);
        self.block_depth -= 2;
        self.emit(Instruction::LocalGet(tail_ptr));
        self.emit(Instruction::Call(FN_RC_DROP));
        self.emit(Instruction::LocalGet(acc));
        Ok(())
      }
      CoreCallIntrinsic::ApplyProc
        if args.len() >= 2 && matches!(&args[0].kind, PerceusExprKind::Literal(TypedLiteral::Str(s)) if s.as_ref() == "raise") =>
      {
        let fixed = &args[1..args.len() - 1];
        let tail = &args[args.len() - 1];
        if self.wasi && self.boundary == crate::WasmBoundary::Component {
          return crate::perceus_component::emit_component_raise_spread_stderr(self, fixed, tail);
        }
        for arg in &args[1..] {
          let a_eff = self.effective_type(arg);
          self.emit_expr(arg)?;
          if effective_ownership(arg.ownership, a_eff.as_ref()).is_heap_managed() && wasm_val_type(a_eff.as_ref()) == ValType::I32 {
            self.emit(Instruction::Call(FN_RC_DROP));
          } else {
            self.emit(Instruction::Drop);
          }
        }
        self.emit(Instruction::Unreachable);
        Ok(())
      }
      CoreCallIntrinsic::ApplyProc => Err(PerceusCodegenError::new(
        self.owner,
        format!("unsupported calcit.core direct call `calcit.core/{name}` in Perceus RC WASM prototype backend"),
      )),
    }
  }

  pub(crate) fn expect_arity(&self, op: &str, args: &[PerceusExpr], expected: usize) -> Result<(), PerceusCodegenError> {
    if args.len() != expected {
      return Err(PerceusCodegenError::new(
        self.owner,
        format!("`{op}` expects {expected} arguments, got {}", args.len()),
      ));
    }
    Ok(())
  }

  pub(super) fn emit_wasi_stdio_line(&mut self, name: &str, args: &[PerceusExpr]) -> Result<(), PerceusCodegenError> {
    if self.wasi && self.boundary == crate::WasmBoundary::Component {
      return crate::perceus_component::emit_component_stdio_line(self, name, args);
    }
    let fd = if name == "eprintln" { 2 } else { 1 };
    let mut evaluated = Vec::with_capacity(args.len());
    for arg in args {
      let eff = self.effective_type(arg);
      let v_ty = wasm_val_type(eff.as_ref());
      self.emit_expr(arg)?;
      let tmp = self.alloc_local(v_ty);
      self.emit(Instruction::LocalSet(tmp));
      evaluated.push((tmp, eff));
    }
    if !self.wasi {
      let log_idx = self
        .io_log_line_idx
        .ok_or_else(|| PerceusCodegenError::new(self.owner, "missing `io.log_line` host import index"))?;
      let (sp_addr, sp_len) = self.registry.lookup_string(b" ");
      let line_local = if evaluated.is_empty() {
        let (e_addr, e_len) = self.registry.lookup_string(b"");
        let tmp_s = self.alloc_local(ValType::I32);
        self.emit(Instruction::I32Const(e_addr));
        self.emit(Instruction::I32Const(e_len));
        self.emit(Instruction::Call(FN_STR_FROM_RODATA));
        self.emit(Instruction::LocalSet(tmp_s));
        tmp_s
      } else {
        let mut acc: Option<u32> = None;
        for (idx, (tmp, eff)) in evaluated.into_iter().enumerate() {
          let part = self.emit_local_to_str(tmp, eff.as_ref(), true, true)?;
          acc = Some(if let Some(prev) = acc {
            let sp = self.alloc_local(ValType::I32);
            self.emit(Instruction::I32Const(sp_addr));
            self.emit(Instruction::I32Const(sp_len));
            self.emit(Instruction::Call(FN_STR_FROM_RODATA));
            self.emit(Instruction::LocalSet(sp));

            let with_sp = self.alloc_local(ValType::I32);
            self.emit(Instruction::LocalGet(prev));
            self.emit(Instruction::LocalGet(sp));
            self.emit(Instruction::Call(FN_STR_CONCAT));
            self.emit(Instruction::LocalSet(with_sp));

            let joined = self.alloc_local(ValType::I32);
            self.emit(Instruction::LocalGet(with_sp));
            self.emit(Instruction::LocalGet(part));
            self.emit(Instruction::Call(FN_STR_CONCAT));
            self.emit(Instruction::LocalSet(joined));
            let _ = idx;
            joined
          } else {
            part
          });
        }
        acc.expect("non-empty evaluated")
      };
      self.emit(Instruction::I32Const(fd));
      self.emit(Instruction::LocalGet(line_local));
      // Use Direct Call to imported `io.log_line` (`log_idx < import_offset` — emit raw Instruction into self.instrs!).
      self.instrs.push(Instruction::Call(log_idx));
      self.emit(Instruction::Drop);
      self.emit(Instruction::LocalGet(line_local));
      self.emit(Instruction::Call(FN_RC_DROP));
      self.emit(Instruction::I32Const(0));
      return Ok(());
    }
    let (sp_addr, sp_len) = self.registry.lookup_string(b" ");
    for (idx, (tmp, eff)) in evaluated.into_iter().enumerate() {
      if idx > 0 {
        self.emit(Instruction::I32Const(fd));
        self.emit(Instruction::I32Const(sp_addr));
        self.emit(Instruction::I32Const(sp_len));
        self.emit(Instruction::Call(FN_WASI_WRITE_ALL));
      }
      let str_local = self.emit_local_to_str(tmp, eff.as_ref(), true, true)?;
      self.emit(Instruction::I32Const(fd));
      self.emit(Instruction::LocalGet(str_local));
      self.emit(Instruction::I32Const(12));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalGet(str_local));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::Call(FN_WASI_WRITE_ALL));
      self.emit(Instruction::LocalGet(str_local));
      self.emit(Instruction::Call(FN_RC_DROP));
    }
    let (nl_addr, nl_len) = self.registry.lookup_string(b"\n");
    self.emit(Instruction::I32Const(fd));
    self.emit(Instruction::I32Const(nl_addr));
    self.emit(Instruction::I32Const(nl_len));
    self.emit(Instruction::Call(FN_WASI_WRITE_ALL));
    self.emit(Instruction::I32Const(0));
    Ok(())
  }
}
