//! Builtin `CalcitProc` call dispatcher for [`FnCodegen`].

use super::super::*;

impl<'a> FnCodegen<'a> {
  pub(in crate::perceus_codegen) fn emit_call_proc(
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
      CalcitProc::Identical => self.emit_identical_proc(args),
      CalcitProc::Not => {
        self.expect_arity("not", args, 1)?;
        self.emit_expr(&args[0])?;
        self.emit(Instruction::I32Eqz);
        Ok(())
      }
      CalcitProc::BitAnd => self.emit_i32_bit_binop(args, Instruction::I32And, false, "bit-and"),
      CalcitProc::BitOr => self.emit_i32_bit_binop(args, Instruction::I32Or, false, "bit-or"),
      CalcitProc::BitXor => self.emit_i32_bit_binop(args, Instruction::I32Xor, false, "bit-xor"),
      CalcitProc::BitShl => self.emit_i32_bit_binop(args, Instruction::I32Shl, false, "bit-shl"),
      CalcitProc::BitShr => self.emit_i32_bit_binop(args, Instruction::I32ShrS, false, "bit-shr"),
      CalcitProc::BitUshr => self.emit_i32_bit_binop(args, Instruction::I32ShrU, true, "bit-ushr"),
      CalcitProc::BitImul => self.emit_i32_bit_binop(args, Instruction::I32Mul, false, "bit-imul"),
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
      CalcitProc::NativeStrConcat => self.emit_native_str_concat(args),
      CalcitProc::NativeStrCount => self.emit_native_str_count(args),
      CalcitProc::NativeStrUtf8ByteCount => self.emit_native_str_utf8_byte_count(args),
      CalcitProc::NativeStrEmpty => self.emit_native_str_empty(args),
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
      CalcitProc::NativeListAppend => {
        self.expect_arity("append", args, 2)?;
        self.emit_list_push(&args[0], &args[1], false)
      }
      CalcitProc::NativeListPrepend => {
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
      CalcitProc::NativeListFoldl => {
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
        if matches!(eff.as_ref(), CalcitTypeAnnotation::Any | CalcitTypeAnnotation::Dynamic)
          || (eff.resolve_to_union().is_some() && wasm_val_type(eff.as_ref()) == ValType::I32)
        {
          self.emit_any_type_predicate(&args[0], &CalcitTypeAnnotation::Number)
        } else {
          let ok = matches!(eff.as_ref(), CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_));
          self.emit_static_type_predicate(&args[0], ok)
        }
      }
      CalcitProc::BoolQuestion => {
        self.expect_arity("bool?", args, 1)?;
        let eff = self.effective_type(&args[0]);
        if matches!(eff.as_ref(), CalcitTypeAnnotation::Any | CalcitTypeAnnotation::Dynamic)
          || (eff.resolve_to_union().is_some() && wasm_val_type(eff.as_ref()) == ValType::I32)
        {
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
      CalcitProc::ListQuestion => {
        self.expect_arity("list?", args, 1)?;
        let eff = self.effective_type(&args[0]);
        if eff.resolve_to_union().is_some() && wasm_val_type(eff.as_ref()) == ValType::I32 {
          self.emit_union_descriptor_range_predicate(&args[0], DESC_LIST_SCALAR, DESC_LIST_HEAP)
        } else {
          self.emit_static_type_predicate(
            &args[0],
            extract_list_elem_type(eff.as_ref()).is_some() || matches!(eff.as_ref(), CalcitTypeAnnotation::Tuple(_)),
          )
        }
      }
      CalcitProc::MapQuestion => {
        self.expect_arity("map?", args, 1)?;
        let eff = self.effective_type(&args[0]);
        if eff.resolve_to_union().is_some() && wasm_val_type(eff.as_ref()) == ValType::I32 {
          self.emit_union_descriptor_range_predicate(&args[0], DESC_MAP_SS, DESC_MAP_HH)
        } else {
          self.emit_static_type_predicate(&args[0], extract_map_kv_types(eff.as_ref()).is_some())
        }
      }
      CalcitProc::SetQuestion => {
        self.expect_arity("set?", args, 1)?;
        let eff = self.effective_type(&args[0]);
        if eff.resolve_to_union().is_some() && wasm_val_type(eff.as_ref()) == ValType::I32 {
          self.emit_union_descriptor_range_predicate(&args[0], DESC_SET_SCALAR, DESC_SET_HEAP)
        } else {
          self.emit_static_type_predicate(&args[0], extract_set_elem_type(eff.as_ref()).is_some())
        }
      }
      CalcitProc::FnQuestion => {
        self.expect_arity("fn?", args, 1)?;
        let eff = self.effective_type(&args[0]);
        self.emit_static_type_predicate(&args[0], eff.resolve_to_fn().is_some())
      }
      CalcitProc::TagQuestion => {
        self.expect_arity("tag?", args, 1)?;
        let eff = self.effective_type(&args[0]);
        if matches!(eff.as_ref(), CalcitTypeAnnotation::Any | CalcitTypeAnnotation::Dynamic)
          || (eff.resolve_to_union().is_some() && wasm_val_type(eff.as_ref()) == ValType::I32)
        {
          self.emit_any_type_predicate(&args[0], &CalcitTypeAnnotation::Tag)
        } else {
          self.emit_static_type_predicate(&args[0], matches!(eff.as_ref(), CalcitTypeAnnotation::Tag))
        }
      }
      CalcitProc::TurnTag => {
        self.expect_arity("&turn-tag", args, 1)?;
        let eff = self.effective_type(&args[0]);
        match eff.as_ref() {
          CalcitTypeAnnotation::Tag => self.emit_expr(&args[0]),
          CalcitTypeAnnotation::String | CalcitTypeAnnotation::Symbol => {
            self.emit_expr(&args[0])?;
            let s_tmp = self.alloc_local(ValType::I32);
            let res_tmp = self.alloc_local(ValType::I32);
            self.emit(Instruction::LocalTee(s_tmp));
            self.emit_raw(Instruction::Call(self.codecs.fn_turn_tag));
            self.emit(Instruction::LocalSet(res_tmp));
            if !args[0].borrowed {
              self.emit(Instruction::LocalGet(s_tmp));
              self.emit(Instruction::Call(FN_RC_DROP));
            }
            self.emit(Instruction::LocalGet(res_tmp));
            Ok(())
          }
          other => Err(PerceusCodegenError::new(
            self.owner.to_owned(),
            format!("E_WASM_TARGET: `&turn-tag` expects String, Symbol, or Tag, got `{other:?}`"),
          )),
        }
      }
      CalcitProc::TurnSymbol => {
        self.expect_arity("turn-symbol", args, 1)?;
        if let PerceusExprKind::Literal(TypedLiteral::Str(s)) = &args[0].kind {
          let (addr, len) = self.registry.lookup_string(s.as_bytes());
          let ptr = self.alloc_local(ValType::I32);
          self.emit(Instruction::I32Const(addr));
          self.emit(Instruction::I32Const(len));
          self.emit(Instruction::Call(FN_STR_FROM_RODATA));
          self.emit(Instruction::LocalTee(ptr));
          self.emit(Instruction::LocalGet(ptr));
          self.emit(Instruction::I32Load(mem_i32(4)));
          self.emit(Instruction::I32Const(!0xFFFF));
          self.emit(Instruction::I32And);
          self.emit(Instruction::I32Const(DESC_SYMBOL));
          self.emit(Instruction::I32Or);
          self.emit(Instruction::I32Store(mem_i32(4)));
          self.emit(Instruction::LocalGet(ptr));
          Ok(())
        } else {
          let eff = self.effective_type(&args[0]);
          match eff.as_ref() {
            CalcitTypeAnnotation::Symbol => {
              self.emit_expr(&args[0])?;
              if args[0].borrowed {
                let tmp = self.alloc_local(ValType::I32);
                self.emit(Instruction::LocalTee(tmp));
                self.emit(Instruction::Call(FN_RC_DUP));
                self.emit(Instruction::LocalGet(tmp));
              }
              Ok(())
            }
            CalcitTypeAnnotation::String => {
              let src = self.alloc_local(ValType::I32);
              let byte_len = self.alloc_local(ValType::I32);
              self.emit_expr(&args[0])?;
              self.emit(Instruction::LocalTee(src));
              self.emit(Instruction::I32Load(mem_i32(8)));
              self.emit(Instruction::LocalSet(byte_len));
              let dst = self.emit_alloc_bytes_of_len(byte_len, DESC_SYMBOL);
              self.emit(Instruction::LocalGet(dst));
              self.emit(Instruction::I32Const(12));
              self.emit(Instruction::I32Add);
              self.emit(Instruction::LocalGet(src));
              self.emit(Instruction::I32Const(12));
              self.emit(Instruction::I32Add);
              self.emit(Instruction::LocalGet(byte_len));
              self.emit(Instruction::MemoryCopy { src_mem: 0, dst_mem: 0 });
              if !args[0].borrowed {
                self.emit(Instruction::LocalGet(src));
                self.emit(Instruction::Call(FN_RC_DROP));
              }
              self.emit(Instruction::LocalGet(dst));
              Ok(())
            }
            CalcitTypeAnnotation::Tag => {
              let tmp = self.alloc_local(ValType::I32);
              self.emit_expr(&args[0])?;
              self.emit(Instruction::LocalSet(tmp));
              let ptr = self.emit_local_to_str(tmp, &CalcitTypeAnnotation::Tag, false, false)?;
              self.emit(Instruction::LocalGet(ptr));
              self.emit(Instruction::LocalGet(ptr));
              self.emit(Instruction::I32Load(mem_i32(4)));
              self.emit(Instruction::I32Const(!0xFFFF));
              self.emit(Instruction::I32And);
              self.emit(Instruction::I32Const(DESC_SYMBOL));
              self.emit(Instruction::I32Or);
              self.emit(Instruction::I32Store(mem_i32(4)));
              self.emit(Instruction::LocalGet(ptr));
              Ok(())
            }
            _ => Err(PerceusCodegenError::new(
              self.owner.to_owned(),
              format!(
                "E_WASM_TARGET: reachable `{}` cannot compile: turn-symbol requires a string, tag, or symbol on Perceus WASM, got `{eff}`",
                self.owner
              ),
            )),
          }
        }
      }
      CalcitProc::NilQuestion => {
        self.expect_arity("nil?", args, 1)?;
        let eff = self.effective_type(&args[0]);
        if let CalcitTypeAnnotation::Nullable(inner) = eff.as_ref() {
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
            format!("E_WASM_TARGET: nil? requires a statically proven argument type in the current scalar ABI, got `{eff}`"),
          ));
        }
        self.emit_static_type_predicate(&args[0], matches!(eff.as_ref(), CalcitTypeAnnotation::Nil))
      }
      CalcitProc::StructQuestion => {
        self.expect_arity("struct?", args, 1)?;
        let eff = self.effective_type(&args[0]);
        if eff.resolve_to_union().is_some() && wasm_val_type(eff.as_ref()) == ValType::I32 {
          let is_heap = effective_ownership(args[0].ownership, eff.as_ref()).is_heap_managed();
          let ptr = self.alloc_local(ValType::I32);
          let desc = self.alloc_local(ValType::I32);
          let res = self.alloc_local(ValType::I32);
          self.emit_expr(&args[0])?;
          self.emit(Instruction::LocalTee(ptr));
          self.emit(Instruction::I32Load(mem_i32(4)));
          self.emit(Instruction::I32Const(0xFFFF));
          self.emit(Instruction::I32And);
          self.emit(Instruction::LocalSet(desc));
          let struct_descs: Vec<i32> = self
            .registry
            .structs
            .iter()
            .filter(|s| s.base_key != "calcit.core/Tuple")
            .map(|s| s.desc_id)
            .collect();
          self.emit(Instruction::I32Const(0));
          for d_id in struct_descs {
            self.emit(Instruction::LocalGet(desc));
            self.emit(Instruction::I32Const(d_id));
            self.emit(Instruction::I32Eq);
            self.emit(Instruction::I32Or);
          }
          self.emit(Instruction::LocalSet(res));
          if is_heap {
            self.emit(Instruction::LocalGet(ptr));
            self.emit(Instruction::Call(FN_RC_DROP));
          }
          self.emit(Instruction::LocalGet(res));
          Ok(())
        } else {
          let ok = self.registry.resolve_struct_template(None, eff.as_ref()).is_some()
            || matches!(eff.as_ref(), CalcitTypeAnnotation::OpenFamily(calcit_core::OpenTypeFamily::Struct));
          self.emit_static_type_predicate(&args[0], ok)
        }
      }
      CalcitProc::EnumQuestion => {
        self.expect_arity("enum?", args, 1)?;
        let eff = self.effective_type(&args[0]);
        if eff.resolve_to_union().is_some() && wasm_val_type(eff.as_ref()) == ValType::I32 {
          let is_heap = effective_ownership(args[0].ownership, eff.as_ref()).is_heap_managed();
          let ptr = self.alloc_local(ValType::I32);
          let desc = self.alloc_local(ValType::I32);
          let res = self.alloc_local(ValType::I32);
          self.emit_expr(&args[0])?;
          self.emit(Instruction::LocalTee(ptr));
          self.emit(Instruction::I32Load(mem_i32(4)));
          self.emit(Instruction::I32Const(0xFFFF));
          self.emit(Instruction::I32And);
          self.emit(Instruction::LocalSet(desc));
          let enum_descs: Vec<i32> = self.registry.enums.iter().map(|e| e.desc_id).collect();
          self.emit(Instruction::LocalGet(desc));
          self.emit(Instruction::I32Const(DESC_ANON_ENUM));
          self.emit(Instruction::I32Eq);
          for d_id in enum_descs {
            self.emit(Instruction::LocalGet(desc));
            self.emit(Instruction::I32Const(d_id));
            self.emit(Instruction::I32Eq);
            self.emit(Instruction::I32Or);
          }
          self.emit(Instruction::LocalSet(res));
          if is_heap {
            self.emit(Instruction::LocalGet(ptr));
            self.emit(Instruction::Call(FN_RC_DROP));
          }
          self.emit(Instruction::LocalGet(res));
          Ok(())
        } else {
          let ok = self.registry.resolve_enum_template(None, eff.as_ref()).is_some()
            || is_anonymous_enum_type_or_def(None, eff.as_ref())
            || matches!(eff.as_ref(), CalcitTypeAnnotation::OpenFamily(calcit_core::OpenTypeFamily::Enum));
          self.emit_static_type_predicate(&args[0], ok)
        }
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
      CalcitProc::NativeNumberFits => self.emit_native_number_fits(args),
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
      CalcitProc::NativeListRange => self.emit_list_range(args),
      CalcitProc::NativeListSort => self.emit_list_sort(args),
      CalcitProc::NativeListButlast => {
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
        self.emit_buf_list_new(expr_ty)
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
      CalcitProc::NativeBufferFromBytes => {
        self.expect_arity("&buffer:from-bytes", args, 1)?;
        self.emit_buffer_from_bytes(&args[0])
      }
      CalcitProc::NativeBufferToBytes => {
        self.expect_arity("&buffer:to-bytes", args, 1)?;
        self.emit_buffer_to_bytes(&args[0])
      }
      CalcitProc::NativeBufferGet => {
        self.expect_arity("&buffer:get", args, 2)?;
        self.emit_buffer_get(expr_ty, &args[0], &args[1])
      }
      CalcitProc::NativeBufferSlice => self.emit_buffer_slice(args),
      CalcitProc::NativeBufferConcat => {
        self.expect_arity("&buffer:concat", args, 2)?;
        self.emit_buffer_concat(&args[0], &args[1])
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
        self.expect_arity("count", args, 1)?;
        self.emit_call_method(expr_ty, None, &args[0], "count", &[])
      }
      CalcitProc::NativeStructContains => {
        self.expect_arity("&struct:contains?", args, 2)?;
        self.emit_struct_contains_field(&args[0], &args[1])
      }
      CalcitProc::NativeCirruType => {
        self.expect_arity("&cirru-type", args, 1)?;
        self.emit_expr(&args[0])?;
        let q_tmp = self.alloc_local(ValType::I32);
        let res_tmp = self.alloc_local(ValType::I32);
        let leaf_tag = self.registry.tag_ids.get("leaf").copied().unwrap_or(0);
        let list_tag = self.registry.tag_ids.get("list").copied().unwrap_or(0);
        self.emit(Instruction::LocalTee(q_tmp));
        self.emit(Instruction::I32Load(mem_i32(8)));
        self.emit(Instruction::I32Eqz);
        self.emit(Instruction::If(BlockType::Result(ValType::I32)));
        self.emit(Instruction::I32Const(leaf_tag));
        self.emit(Instruction::Else);
        self.emit(Instruction::I32Const(list_tag));
        self.emit(Instruction::End);
        self.emit(Instruction::LocalSet(res_tmp));
        if !args[0].borrowed {
          self.emit(Instruction::LocalGet(q_tmp));
          self.emit(Instruction::Call(FN_RC_DROP));
        }
        self.emit(Instruction::LocalGet(res_tmp));
        Ok(())
      }
      CalcitProc::NativeCirruNth => {
        self.expect_arity("&cirru-nth", args, 2)?;
        self.emit_expr(&args[0])?;
        let q_tmp = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalSet(q_tmp));
        self.emit_expr(&args[1])?;
        let idx_f64 = self.alloc_local(ValType::F64);
        let idx_i32 = self.alloc_local(ValType::I32);
        let res_tmp = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalTee(idx_f64));
        // Validate non-negative integer index
        self.emit(Instruction::F64Trunc);
        self.emit(Instruction::LocalGet(idx_f64));
        self.emit(Instruction::F64Ne);
        self.emit(Instruction::LocalGet(idx_f64));
        self.emit(Instruction::F64Const(Ieee64::from(0.0)));
        self.emit(Instruction::F64Lt);
        self.emit(Instruction::I32Or);
        self.emit(Instruction::LocalGet(q_tmp));
        self.emit(Instruction::I32Load(mem_i32(8)));
        self.emit(Instruction::I32Eqz);
        self.emit(Instruction::I32Or);
        self.emit(Instruction::If(BlockType::Empty));
        self.emit(Instruction::Unreachable);
        self.emit(Instruction::End);
        self.emit(Instruction::LocalGet(idx_f64));
        self.emit(Instruction::I32TruncF64S);
        self.emit(Instruction::LocalTee(idx_i32));
        self.emit(Instruction::LocalGet(q_tmp));
        self.emit(Instruction::I32Load(mem_i32(12)));
        self.emit(Instruction::I32GeU);
        self.emit(Instruction::If(BlockType::Empty));
        self.emit(Instruction::Unreachable);
        self.emit(Instruction::End);
        self.emit(Instruction::LocalGet(q_tmp));
        self.emit(Instruction::LocalGet(idx_i32));
        self.emit(Instruction::I32Const(3));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
        self.emit(Instruction::I32Load(mem_i32(16)));
        self.emit(Instruction::LocalTee(res_tmp));
        self.emit(Instruction::Call(FN_RC_DUP));
        if !args[0].borrowed {
          self.emit(Instruction::LocalGet(q_tmp));
          self.emit(Instruction::Call(FN_RC_DROP));
        }
        self.emit(Instruction::LocalGet(res_tmp));
        Ok(())
      }
      CalcitProc::NativeCirruQuoteLeafText => {
        self.expect_arity("&cirru-quote:leaf-text", args, 1)?;
        self.emit_expr(&args[0])?;
        let q_tmp = self.alloc_local(ValType::I32);
        let res_tmp = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalTee(q_tmp));
        self.emit(Instruction::I32Load(mem_i32(8)));
        self.emit(Instruction::If(BlockType::Empty));
        self.emit(Instruction::Unreachable);
        self.emit(Instruction::End);
        self.emit(Instruction::LocalGet(q_tmp));
        self.emit(Instruction::I32Load(mem_i32(12)));
        self.emit(Instruction::LocalTee(res_tmp));
        self.emit(Instruction::Call(FN_RC_DUP));
        if !args[0].borrowed {
          self.emit(Instruction::LocalGet(q_tmp));
          self.emit(Instruction::Call(FN_RC_DROP));
        }
        self.emit(Instruction::LocalGet(res_tmp));
        Ok(())
      }
      CalcitProc::NativeDisplayStack => {
        for arg in args {
          let eff = self.effective_type(arg);
          self.emit_expr(arg)?;
          if !arg.borrowed
            && effective_ownership(arg.ownership, eff.as_ref()).is_heap_managed()
            && wasm_val_type(eff.as_ref()) == ValType::I32
          {
            self.emit(Instruction::Call(FN_RC_DROP));
          } else {
            self.emit(Instruction::Drop);
          }
        }
        self.emit(Instruction::I32Const(0));
        Ok(())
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
}
