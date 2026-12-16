//! `calcit.core` intrinsic call dispatcher for [`FnCodegen`].

use super::super::*;

impl<'a> FnCodegen<'a> {
  pub(in crate::perceus_codegen) fn emit_core_call(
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
          self.emit_call_method(expr_ty, None, &args[0], "assoc", &args[1..])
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
          self.emit_call_method(expr_ty, None, &args[0], "dissoc", &args[1..])
        }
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
        } else if name == "map" {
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
      CoreCallIntrinsic::NumberConvert => self.emit_number_convert(expr_ty, name, args),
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
      CoreCallIntrinsic::ApplyProc => self.emit_apply_proc(expr_ty, name, args),
    }
  }
}
