//! Core expression, control-flow, closure, boxing/ref, ADT, equality, and reflection
//! codegen methods for [`FnCodegen`].

use super::*;

impl<'a> FnCodegen<'a> {
  pub(super) fn static_bool_condition(&mut self, cond: &PerceusExpr) -> Option<bool> {
    match &cond.kind {
      PerceusExprKind::Literal(TypedLiteral::Bool(b)) => Some(*b),
      PerceusExprKind::CallProc { proc, args } if args.len() == 1 => {
        let eff = self.effective_type(&args[0]);
        let is_union = eff.resolve_to_union().is_some() && wasm_val_type(eff.as_ref()) == ValType::I32;
        match proc {
          CalcitProc::ListQuestion | CalcitProc::NativeListQ => {
            Some(extract_list_elem_type(eff.as_ref()).is_some() || matches!(eff.as_ref(), CalcitTypeAnnotation::Tuple(_)))
          }
          CalcitProc::MapQuestion => Some(extract_map_kv_types(eff.as_ref()).is_some()),
          CalcitProc::SetQuestion => Some(extract_set_elem_type(eff.as_ref()).is_some()),
          CalcitProc::StringQuestion if !is_union => Some(matches!(eff.as_ref(), CalcitTypeAnnotation::String)),
          CalcitProc::NumberQuestion if !is_union => Some(matches!(
            eff.as_ref(),
            CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_)
          )),
          CalcitProc::BoolQuestion
            if !is_union && !matches!(eff.as_ref(), CalcitTypeAnnotation::Any | CalcitTypeAnnotation::Dynamic) =>
          {
            Some(matches!(eff.as_ref(), CalcitTypeAnnotation::Bool))
          }
          CalcitProc::TagQuestion
            if !is_union && !matches!(eff.as_ref(), CalcitTypeAnnotation::Any | CalcitTypeAnnotation::Dynamic) =>
          {
            Some(matches!(eff.as_ref(), CalcitTypeAnnotation::Tag))
          }
          CalcitProc::FnQuestion if !is_union => Some(eff.resolve_to_fn().is_some()),
          CalcitProc::StructQuestion if !is_union => {
            let ok = self.registry.resolve_struct_template(None, eff.as_ref()).is_some()
              || matches!(eff.as_ref(), CalcitTypeAnnotation::Custom(c) if matches!(c.as_ref(), calcit_core::Calcit::Tag(t) if t.ref_str() == "struct"));
            Some(ok)
          }
          CalcitProc::EnumQuestion if !is_union => {
            let ok = self.registry.resolve_enum_template(None, eff.as_ref()).is_some()
              || is_anonymous_enum_type_or_def(None, eff.as_ref())
              || matches!(eff.as_ref(), CalcitTypeAnnotation::Custom(c) if matches!(c.as_ref(), calcit_core::Calcit::Tag(t) if t.ref_str() == "enum"));
            Some(ok)
          }
          CalcitProc::NilQuestion
            if !is_union
              && !matches!(
                eff.as_ref(),
                CalcitTypeAnnotation::Nullable(_, _) | CalcitTypeAnnotation::TypeVar(_) | CalcitTypeAnnotation::Dynamic
              ) =>
          {
            Some(matches!(eff.as_ref(), CalcitTypeAnnotation::Nil))
          }
          _ => None,
        }
      }
      _ => None,
    }
  }

  pub(super) fn emit_option_none_alloc(&mut self, opt_layout: &EnumLayout) {
    let none_idx = opt_layout.resolve_variant_index(&EdnTag::new("none"), None).unwrap_or(0) as i32;
    let ptr = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(opt_layout.total_bytes));
    self.emit(Instruction::Call(FN_ALLOC));
    self.emit(Instruction::LocalTee(ptr));
    self.emit(Instruction::I32Const(opt_layout.kind_and_size));
    self.emit(Instruction::I32Store(mem_i32(4)));
    self.emit(Instruction::LocalGet(ptr));
    self.emit(Instruction::I32Const(none_idx));
    self.emit(Instruction::I32Store(mem_i32(8)));
    self.emit(Instruction::LocalGet(ptr));
  }

  pub(super) fn emit_option_some_alloc(&mut self, opt_layout: &EnumLayout, val_local: u32, val_vt: ValType) {
    let some_idx = opt_layout.resolve_variant_index(&EdnTag::new("some"), None).unwrap_or(1) as i32;
    let ptr = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(opt_layout.total_bytes));
    self.emit(Instruction::Call(FN_ALLOC));
    self.emit(Instruction::LocalTee(ptr));
    self.emit(Instruction::I32Const(opt_layout.kind_and_size));
    self.emit(Instruction::I32Store(mem_i32(4)));
    self.emit(Instruction::LocalGet(ptr));
    self.emit(Instruction::I32Const(some_idx));
    self.emit(Instruction::I32Store(mem_i32(8)));
    self.emit(Instruction::LocalGet(ptr));
    self.emit(Instruction::LocalGet(val_local));
    self.emit_store_slot(EnumLayout::payload_offset(0), val_vt);
    self.emit(Instruction::LocalGet(ptr));
  }

  pub(super) fn emit_expr_coerced(
    &mut self,
    expr: &PerceusExpr,
    expected_ty: &CalcitTypeAnnotation,
  ) -> Result<(), PerceusCodegenError> {
    let actual_ty = self.effective_type(expr);
    if matches!(actual_ty.as_ref(), CalcitTypeAnnotation::Never) {
      self.emit_expr(expr)?;
      if wasm_val_type(expected_ty) != wasm_val_type(actual_ty.as_ref()) {
        self.emit(Instruction::Drop);
        self.emit(Instruction::Unreachable);
      }
      return Ok(());
    }
    if let CalcitTypeAnnotation::Nullable(inner, _) = expected_ty {
      if matches!(actual_ty.as_ref(), CalcitTypeAnnotation::Nullable(_, _)) {
        return self.emit_expr(expr);
      }
      let opt_ty = CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/Option"), Arc::new(vec![inner.clone()]));
      let opt_layout = self.resolve_enum_layout(None, &opt_ty, None)?.clone();
      if matches!(actual_ty.as_ref(), CalcitTypeAnnotation::Nil) {
        self.emit_expr(expr)?;
        self.emit(Instruction::Drop);
        self.emit_option_none_alloc(&opt_layout);
        return Ok(());
      }
      let val_vt = wasm_val_type(inner.as_ref());
      let val_tmp = self.alloc_local(val_vt);
      self.emit_expr(expr)?;
      self.emit(Instruction::LocalSet(val_tmp));
      self.emit_option_some_alloc(&opt_layout, val_tmp, val_vt);
      return Ok(());
    }
    self.emit_expr(expr)
  }

  pub(super) fn emit_nil_to_option(&mut self, expr_ty: &CalcitTypeAnnotation, arg: &PerceusExpr) -> Result<(), PerceusCodegenError> {
    let arg_eff = self.effective_type(arg);
    if matches!(arg_eff.as_ref(), CalcitTypeAnnotation::Nullable(_, _)) {
      return self.emit_expr(arg);
    }
    let opt_layout = self.resolve_enum_layout(None, expr_ty, None)?.clone();
    if matches!(arg_eff.as_ref(), CalcitTypeAnnotation::Nil) {
      self.emit_expr(arg)?;
      self.emit(Instruction::Drop);
      self.emit_option_none_alloc(&opt_layout);
      return Ok(());
    }
    let some_idx = opt_layout.resolve_variant_index(&EdnTag::new("some"), None).unwrap_or(1);
    let val_vt = opt_layout
      .variants
      .get(some_idx)
      .and_then(|v| v.payloads.first().map(|(vt, _)| *vt))
      .unwrap_or_else(|| wasm_val_type(arg_eff.as_ref()));
    let val_tmp = self.alloc_local(val_vt);
    self.emit_expr(arg)?;
    self.emit(Instruction::LocalSet(val_tmp));
    self.emit_option_some_alloc(&opt_layout, val_tmp, val_vt);
    Ok(())
  }

  pub(crate) fn emit_load_slot(&mut self, offset: u64, ty: ValType) {
    match ty {
      ValType::F64 => self.emit(Instruction::F64Load(mem_f64(offset))),
      ValType::I32 => self.emit(Instruction::I32Load(mem_i32(offset))),
      _ => unreachable!("only F64 and I32 value types are emitted"),
    }
  }

  pub(crate) fn emit_store_slot(&mut self, offset: u64, ty: ValType) {
    match ty {
      ValType::F64 => self.emit(Instruction::F64Store(mem_f64(offset))),
      ValType::I32 => {
        self.emit(Instruction::I64ExtendI32U);
        self.emit(Instruction::I64Store(mem_f64(offset)));
      }
      _ => unreachable!("only F64 and I32 value types are emitted"),
    }
  }

  pub(crate) fn emit_expr(&mut self, expr: &PerceusExpr) -> Result<(), PerceusCodegenError> {
    match &expr.kind {
      PerceusExprKind::Literal(lit) => match lit {
        TypedLiteral::Number(n) => {
          self.emit(Instruction::F64Const(Ieee64::from(*n)));
          Ok(())
        }
        TypedLiteral::Bool(b) => {
          self.emit(Instruction::I32Const(i32::from(*b)));
          Ok(())
        }
        TypedLiteral::Unit | TypedLiteral::Nil => {
          self.emit(Instruction::I32Const(0));
          Ok(())
        }
        TypedLiteral::Tag(tag) => {
          let id = self.registry.tag_ids.get(tag.ref_str()).copied().unwrap_or(0);
          self.emit(Instruction::I32Const(id));
          Ok(())
        }
        TypedLiteral::Str(s) => {
          let (src_addr, byte_len) = self.registry.lookup_string(s.as_bytes());
          self.emit(Instruction::I32Const(src_addr));
          self.emit(Instruction::I32Const(byte_len));
          self.emit(Instruction::Call(FN_STR_FROM_RODATA));
          Ok(())
        }
        TypedLiteral::Buffer(buf) => {
          let (src_addr, byte_len) = self.registry.lookup_string(buf);
          let len_local = self.alloc_local(ValType::I32);
          self.emit(Instruction::I32Const(byte_len));
          self.emit(Instruction::LocalSet(len_local));
          let dst = self.emit_alloc_bytes_of_len(len_local, DESC_BUFFER);
          if byte_len > 0 {
            self.emit(Instruction::LocalGet(dst));
            self.emit(Instruction::I32Const(12));
            self.emit(Instruction::I32Add);
            self.emit(Instruction::I32Const(src_addr));
            self.emit(Instruction::I32Const(byte_len));
            self.emit(Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });
          }
          self.emit(Instruction::LocalGet(dst));
          Ok(())
        }
      },

      PerceusExprKind::Local { sym, idx } => {
        let eff_ty = self.effective_type(expr);
        if matches!(eff_ty.as_ref(), CalcitTypeAnnotation::Never) {
          self.emit(Instruction::Unreachable);
          return Ok(());
        }
        let local = PerceusLocal::new(sym.clone(), *idx);
        if let Some((native_idx, kind)) = self.lookup_native_local(&local) {
          self.emit(Instruction::LocalGet(native_idx));
          self.emit_native_to_f64(kind);
          return Ok(());
        }
        let wasm_idx = self.lookup_local(&local)?;
        self.emit(Instruction::LocalGet(wasm_idx));
        Ok(())
      }

      PerceusExprKind::GlobalRef { ns, def, .. } => {
        let key = (ns.to_string(), def.to_string());
        if let Some(&wrapper_idx) = self.registry.global_wrapper_by_target.get(&key) {
          let table_idx = self.registry.global_fn_wrappers[wrapper_idx].table_idx as i32;
          let kind_and_size = (MIN_ALLOC_BYTES << 16) | (DESC_CLOSURE_SCALAR & 0xFFFF);
          let ptr = self.alloc_local(ValType::I32);
          self.emit(Instruction::I32Const(MIN_ALLOC_BYTES));
          self.emit(Instruction::Call(FN_ALLOC));
          self.emit(Instruction::LocalTee(ptr));
          self.emit(Instruction::I32Const(kind_and_size));
          self.emit(Instruction::I32Store(mem_i32(4)));
          self.emit(Instruction::LocalGet(ptr));
          self.emit(Instruction::I32Const(table_idx));
          self.emit(Instruction::I32Store(mem_i32(8)));
          self.emit(Instruction::LocalGet(ptr));
          self.emit(Instruction::I32Const(0));
          self.emit(Instruction::I32Store(mem_i32(12)));
          self.emit(Instruction::LocalGet(ptr));
          Ok(())
        } else if let Some(&g_idx) = self.registry.global_ref_by_key.get(&key) {
          if let Some(init_idx) = self.init_globals_func_idx {
            self.emit(Instruction::GlobalGet(GLOBAL_REFS_INITED));
            self.emit(Instruction::I32Eqz);
            self.emit(Instruction::If(BlockType::Empty));
            self.block_depth += 1;
            self.emit(Instruction::Call(init_idx));
            self.emit(Instruction::End);
            self.block_depth -= 1;
          }
          let cell_addr = self.registry.global_ref_base + self.registry.global_refs[g_idx].cell_offset;
          self.emit(Instruction::I32Const(cell_addr));
          self.emit(Instruction::Call(FN_RC_DUP));
          self.emit(Instruction::I32Const(cell_addr));
          Ok(())
        } else if let Some(const_expr) = self.registry.consts.get(&key) {
          self.emit_expr(const_expr)
        } else {
          let qualified = format!("{ns}/{def}");
          if let Some(&s_id) = self.registry.struct_def_ids.get(&qualified) {
            self.emit(Instruction::I32Const(s_id));
            Ok(())
          } else if let Some(s) = self
            .registry
            .named_structs
            .get(&qualified)
            .or_else(|| self.registry.named_structs.get(def.as_ref()))
          {
            let s_ns = self.registry.struct_namespaces.get(s.name.ref_str()).map(String::as_str);
            let tmpl = StructTemplate::from_def(s, s_ns);
            let s_id = self.registry.struct_def_ids.get(&tmpl.base_key).copied().unwrap_or(0);
            self.emit(Instruction::I32Const(s_id));
            Ok(())
          } else if let Some(&e_id) = self.registry.enum_def_ids.get(&qualified) {
            self.emit(Instruction::I32Const(e_id));
            Ok(())
          } else if let Some(e) = self
            .registry
            .named_enums
            .get(&qualified)
            .or_else(|| self.registry.named_enums.get(def.as_ref()))
          {
            let e_ns = self.registry.enum_namespaces.get(e.name().ref_str()).map(String::as_str);
            let tmpl = EnumTemplate::from_def(e, e_ns);
            let e_id = self.registry.enum_def_ids.get(&tmpl.base_key).copied().unwrap_or(0);
            self.emit(Instruction::I32Const(e_id));
            Ok(())
          } else if ns.as_ref() == "calcit.core" && def.as_ref() == "None" {
            let eff_ty = self.effective_type(expr);
            let opt_layout = self.resolve_enum_layout(None, eff_ty.as_ref(), None)?;
            let none_idx = opt_layout
              .resolve_variant_index(&EdnTag::new("none"), Some(1))
              .ok_or_else(|| PerceusCodegenError::new(self.owner, "Option layout missing `:none`"))?;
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
            Ok(())
          } else if (ns.as_ref() == "calcit.core" && matches!(def.as_ref(), "do" | "Result" | "Option"))
            || matches!(
              expr.ty.as_ref(),
              CalcitTypeAnnotation::EnumDef(_) | CalcitTypeAnnotation::StructDef(_) | CalcitTypeAnnotation::Trait(_)
            )
            || self.registry.named_traits.contains_key(&qualified)
            || self.registry.named_enums.contains_key(&qualified)
            || self.registry.named_traits.contains_key(def.as_ref())
            || self.registry.named_enums.contains_key(def.as_ref())
          {
            self.emit(Instruction::I32Const(0));
            Ok(())
          } else {
            Err(PerceusCodegenError::new(
              self.owner,
              format!("unsupported first-class GlobalRef `{ns}/{def}` in Perceus RC WASM prototype backend"),
            ))
          }
        }
      }

      PerceusExprKind::Dup { local, body, .. } => {
        if self.lookup_native_local(local).is_none() {
          let wasm_idx = self.lookup_local(local)?;
          if self.local_wasm_type(wasm_idx) == ValType::I32 {
            self.emit(Instruction::LocalGet(wasm_idx));
            self.emit(Instruction::Call(FN_RC_DUP));
          }
        }
        self.emit_expr(body)
      }

      PerceusExprKind::Drop { local, body, .. } => {
        if self.lookup_native_local(local).is_none() {
          let wasm_idx = self.lookup_local(local)?;
          if self.local_wasm_type(wasm_idx) == ValType::I32 {
            self.emit(Instruction::LocalGet(wasm_idx));
            self.emit(Instruction::Call(FN_RC_DROP));
          }
        }
        self.emit_expr(body)
      }

      PerceusExprKind::DropReuse { local, token, body, .. } => {
        let src_local = self.lookup_local(local)?;
        let reuse_ptr_local = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalGet(src_local));
        self.emit(Instruction::Call(FN_RC_DROP_REUSE));
        self.emit(Instruction::LocalSet(reuse_ptr_local));

        let prev = self.reuse_slots.insert(
          *token,
          ReuseSlot {
            reuse_ptr_local,
            src_local,
          },
        );
        let res = self.emit_expr(body);
        if let Some(old) = prev {
          self.reuse_slots.insert(*token, old);
        } else {
          self.reuse_slots.remove(token);
        }
        res
      }

      PerceusExprKind::ReuseAlloc { token, layout, kind } => self.emit_reuse_alloc(*token, layout, kind),

      PerceusExprKind::Let { binding, init, body } => {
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
          let res = self.emit_sequence(body);
          self.unbind_local(&local);
          return res;
        }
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
        let res = self.emit_sequence(body);
        self.unbind_local(&local);
        res
      }

      PerceusExprKind::Do(items) => self.emit_sequence(items),

      PerceusExprKind::If {
        cond,
        then_branch,
        else_branch,
      } => {
        let eff_ty = self.effective_type(expr);
        if let Some(static_cond) = self.static_bool_condition(cond) {
          self.emit_expr(cond)?;
          self.emit(Instruction::Drop);
          let live_branch = if static_cond { then_branch } else { else_branch };
          self.emit_expr_coerced(live_branch, eff_ty.as_ref())?;
          if matches!(eff_ty.as_ref(), CalcitTypeAnnotation::Never) {
            self.emit(Instruction::Drop);
            self.emit(Instruction::Unreachable);
          }
          return Ok(());
        }
        self.emit_expr(cond)?;
        let res_ty = wasm_val_type(eff_ty.as_ref());
        self.emit(Instruction::If(BlockType::Result(res_ty)));
        self.block_depth += 1;
        self.emit_expr_coerced(then_branch, eff_ty.as_ref())?;
        self.emit(Instruction::Else);
        self.emit_expr_coerced(else_branch, eff_ty.as_ref())?;
        self.emit(Instruction::End);
        self.block_depth -= 1;
        if matches!(eff_ty.as_ref(), CalcitTypeAnnotation::Never) {
          self.emit(Instruction::Drop);
          self.emit(Instruction::Unreachable);
        }
        Ok(())
      }

      PerceusExprKind::Recur(args) => {
        let loop_depth = self
          .recur_loop_depth
          .ok_or_else(|| PerceusCodegenError::new(self.owner, "Recur encountered outside a loop-wrapped function"))?;
        if args.len() != self.param_count as usize {
          return Err(PerceusCodegenError::new(
            self.owner,
            format!("Recur arity mismatch: expected {}, got {}", self.param_count, args.len()),
          ));
        }
        // Evaluate all next-iteration arguments into temporaries first so later
        // argument expressions can still read current parameter values.
        let mut updates: Vec<(u32, u32)> = Vec::with_capacity(args.len());
        for (i, arg) in args.iter().enumerate() {
          if let Some((native_idx, kind)) = self.recur_native_params[i] {
            self.emit_native_numeric_expr(arg, kind)?;
            let tmp = self.alloc_local(kind.val_type());
            self.emit(Instruction::LocalSet(tmp));
            updates.push((tmp, native_idx));
          } else {
            self.emit_expr(arg)?;
            let tmp = self.alloc_local(self.param_types[i]);
            self.emit(Instruction::LocalSet(tmp));
            updates.push((tmp, self.param_base + (i as u32)));
          }
        }
        for (tmp, dst) in updates {
          self.emit(Instruction::LocalGet(tmp));
          self.emit(Instruction::LocalSet(dst));
        }
        let relative_depth = self.block_depth - loop_depth;
        self.emit(Instruction::Br(relative_depth));
        Ok(())
      }

      PerceusExprKind::CallDirect {
        callee_ns,
        callee_def,
        args,
      } => {
        if callee_ns.as_ref() == "calcit.core" && callee_def.as_ref() == "nil->option" && args.len() == 1 {
          let eff_ty = self.effective_type(expr);
          return self.emit_nil_to_option(eff_ty.as_ref(), &args[0]);
        }
        if let Some(info) = self.user_fns.get(&(callee_ns.to_string(), callee_def.to_string())) {
          if args.len() != info.param_types.len() {
            return Err(PerceusCodegenError::new(
              self.owner,
              format!(
                "direct call `{callee_ns}/{callee_def}` arity mismatch: expected {}, got {}",
                info.param_types.len(),
                args.len()
              ),
            ));
          }
          for arg in args {
            self.emit_expr(arg)?;
          }
          self.emit(Instruction::Call(info.func_idx));
          Ok(())
        } else if callee_ns.as_ref() == "calcit.core" {
          let eff_ty = self.effective_type(expr);
          self.emit_core_call(eff_ty.as_ref(), callee_def.as_ref(), args)
        } else if callee_ns.as_ref() == "calcit.internal" {
          let eff_ty = self.effective_type(expr);
          match callee_def.as_ref() {
            "&core-debug-value" => self.emit_call_proc(eff_ty.as_ref(), CalcitProc::NativeStr, args),
            "&slice-string" => self.emit_str_slice(args),
            "&slice-list" => self.emit_list_slice(args),
            "&seq-list-nth" => {
              self.expect_arity("&seq-list-nth", args, 2)?;
              self.emit_list_nth_optional(eff_ty.as_ref(), &args[0], &args[1])
            }
            "&seq-str-nth" => {
              self.expect_arity("&seq-str-nth", args, 2)?;
              self.emit_str_nth_or_first(eff_ty.as_ref(), &args[0], Some(&args[1]))
            }
            "&seq-str-last" => {
              self.expect_arity("&seq-str-last", args, 1)?;
              self.emit_str_last(eff_ty.as_ref(), &args[0])
            }
            "&iter-list-any?" | "&iter-set-any?" | "&iter-map-any?" => {
              self.expect_arity(callee_def, args, 2)?;
              self.emit_collection_every_or_any(&args[0], &args[1], false)
            }
            "&iter-list-every?" | "&iter-set-every?" | "&iter-map-every?" => {
              self.expect_arity(callee_def, args, 2)?;
              self.emit_collection_every_or_any(&args[0], &args[1], true)
            }
            "&iter-list-each" | "&iter-set-each" | "&iter-map-each" => {
              self.expect_arity(callee_def, args, 2)?;
              self.emit_list_each(&args[0], &args[1])
            }
            _ => Err(PerceusCodegenError::new(
              self.owner,
              format!("direct call target `{callee_ns}/{callee_def}` not found in PerceusProgram"),
            )),
          }
        } else {
          Err(PerceusCodegenError::new(
            self.owner,
            format!("direct call target `{callee_ns}/{callee_def}` not found in PerceusProgram"),
          ))
        }
      }

      PerceusExprKind::CallProc { proc, args } => {
        let eff_ty = self.effective_type(expr);
        self.emit_call_proc(eff_ty.as_ref(), *proc, args)
      }

      PerceusExprKind::CallMethod { receiver, method, args } => {
        let eff_ty = self.effective_type(expr);
        self.emit_call_method(eff_ty.as_ref(), None, receiver, method.as_ref(), args)
      }

      PerceusExprKind::TraitCall {
        trait_def,
        trait_ref,
        method,
        receiver,
        args,
      } => {
        let eff_ty = self.effective_type(expr);
        self.emit_expr(trait_ref)?;
        if trait_ref.ownership.is_heap_managed() {
          self.emit(Instruction::Call(FN_RC_DROP));
        } else {
          self.emit(Instruction::Drop);
        }
        self.emit_call_method(eff_ty.as_ref(), trait_def.as_deref(), receiver, method.ref_str(), args)
      }

      PerceusExprKind::CallDynamic { callee, args } => {
        let eff_ty = self.effective_type(expr);
        self.emit_call_dynamic(eff_ty.as_ref(), callee, args)
      }

      PerceusExprKind::Lambda { captures, func } => self.emit_lambda_closure(captures, func),

      PerceusExprKind::ListLiteral { elem_ty, elements } => {
        let eff_ty = self.effective_type(expr);
        self.emit_list_literal(eff_ty.as_ref(), Some(elem_ty.as_ref()), elements)
      }

      PerceusExprKind::SetLiteral { elem_ty, elements } => {
        let eff_ty = self.effective_type(expr);
        self.emit_set_literal(eff_ty.as_ref(), Some(elem_ty.as_ref()), elements)
      }

      PerceusExprKind::MapLiteral { key_ty, val_ty, entries } => {
        let eff_ty = self.effective_type(expr);
        let borrowed: Vec<(&PerceusExpr, &PerceusExpr)> = entries.iter().map(|(k, v)| (k, v)).collect();
        self.emit_map_literal(eff_ty.as_ref(), key_ty.as_ref(), val_ty.as_ref(), &borrowed)
      }

      PerceusExprKind::StructConstruct { struct_def, fields } => {
        let eff_ty = self.effective_type(expr);
        let overrides: Vec<(EdnTag, ValType, RcOwnershipClass)> = fields
          .iter()
          .map(|(t, v)| {
            let v_eff = self.effective_type(v);
            (
              t.clone(),
              wasm_val_type(v_eff.as_ref()),
              effective_ownership(v.ownership, v_eff.as_ref()),
            )
          })
          .collect();
        let layout = self.resolve_struct_layout(struct_def.as_ref(), eff_ty.as_ref(), Some(&overrides))?;
        // Evaluate field values left-to-right before allocation.
        let mut evaluated: Vec<(usize, u32, ValType)> = Vec::with_capacity(fields.len());
        for (tag, val_expr) in fields {
          let field_idx = layout
            .resolve_field_index(tag, None)
            .ok_or_else(|| PerceusCodegenError::new(self.owner, format!("unknown struct field `:{tag}` in StructConstruct")))?;
          let f_ty = layout.fields[field_idx].val_type;
          self.emit_expr(val_expr)?;
          let tmp = self.alloc_local(f_ty);
          self.emit(Instruction::LocalSet(tmp));
          evaluated.push((field_idx, tmp, f_ty));
        }

        let ptr = self.alloc_local(ValType::I32);
        self.emit(Instruction::I32Const(layout.total_bytes));
        self.emit(Instruction::Call(FN_ALLOC));
        self.emit(Instruction::LocalTee(ptr));
        self.emit(Instruction::I32Const(layout.kind_and_size));
        self.emit(Instruction::I32Store(mem_i32(4)));

        for (field_idx, tmp, f_ty) in evaluated {
          self.emit(Instruction::LocalGet(ptr));
          self.emit(Instruction::LocalGet(tmp));
          self.emit_store_slot(layout.field_offset(field_idx), f_ty);
        }
        self.emit(Instruction::LocalGet(ptr));
        Ok(())
      }

      PerceusExprKind::StructFieldGet {
        target,
        field,
        field_index,
      } => {
        let target_eff = self.effective_type(target);
        let layout = self.resolve_struct_layout(None, target_eff.as_ref(), None)?;
        let idx = layout
          .resolve_field_index(field, *field_index)
          .ok_or_else(|| PerceusCodegenError::new(self.owner, format!("unknown struct field `:{field}` in StructFieldGet")))?;
        let f_layout = &layout.fields[idx];
        let offset = layout.field_offset(idx);

        // Borrow optimization: reading a field from a HeapManaged local borrows it
        // without dropping the target; non-local targets are consumed and dropped.
        let borrowed_local = matches!(&target.kind, PerceusExprKind::Local { .. }) && target.ownership.is_heap_managed();
        if borrowed_local {
          self.emit_expr(target)?;
          self.emit_load_slot(offset, f_layout.val_type);
          if f_layout.ownership.is_heap_managed() {
            let val_tmp = self.alloc_local(ValType::I32);
            self.emit(Instruction::LocalTee(val_tmp));
            self.emit(Instruction::Call(FN_RC_DUP));
            self.emit(Instruction::LocalGet(val_tmp));
          }
        } else {
          self.emit_expr(target)?;
          let target_tmp = self.alloc_local(ValType::I32);
          self.emit(Instruction::LocalTee(target_tmp));
          self.emit_load_slot(offset, f_layout.val_type);
          let val_tmp = self.alloc_local(f_layout.val_type);
          self.emit(Instruction::LocalSet(val_tmp));
          if f_layout.ownership.is_heap_managed() {
            self.emit(Instruction::LocalGet(val_tmp));
            self.emit(Instruction::Call(FN_RC_DUP));
          }
          if target.ownership.is_heap_managed() {
            self.emit(Instruction::LocalGet(target_tmp));
            self.emit(Instruction::Call(FN_RC_DROP));
          }
          self.emit(Instruction::LocalGet(val_tmp));
        }
        Ok(())
      }

      PerceusExprKind::StructFieldUpdate { target, updates } => {
        let target_eff = self.effective_type(target);
        let expr_eff = self.effective_type(expr);
        let layout = self
          .resolve_struct_layout(None, target_eff.as_ref(), None)
          .or_else(|_| self.resolve_struct_layout(None, expr_eff.as_ref(), None))?;

        // Evaluate target (consumed) and all update values left-to-right.
        self.emit_expr(target)?;
        let src_ptr = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalSet(src_ptr));

        let mut upd_map: HashMap<usize, u32> = HashMap::with_capacity(updates.len());
        for upd in updates {
          let field_idx = layout.resolve_field_index(&upd.field, upd.field_index).ok_or_else(|| {
            PerceusCodegenError::new(self.owner, format!("unknown struct field `:{}` in StructFieldUpdate", upd.field))
          })?;
          let f_ty = layout.fields[field_idx].val_type;
          self.emit_expr(&upd.value)?;
          let tmp = self.alloc_local(f_ty);
          self.emit(Instruction::LocalSet(tmp));
          // If the same field is updated twice, drop the earlier superseded heap value.
          if let Some(old_tmp) = upd_map.insert(field_idx, tmp)
            && layout.fields[field_idx].ownership.is_heap_managed()
          {
            self.emit(Instruction::LocalGet(old_tmp));
            self.emit(Instruction::Call(FN_RC_DROP));
          }
        }

        // Allocate fresh struct copy.
        let dst_ptr = self.alloc_local(ValType::I32);
        self.emit(Instruction::I32Const(layout.total_bytes));
        self.emit(Instruction::Call(FN_ALLOC));
        self.emit(Instruction::LocalTee(dst_ptr));
        self.emit(Instruction::I32Const(layout.kind_and_size));
        self.emit(Instruction::I32Store(mem_i32(4)));

        for (i, field) in layout.fields.iter().enumerate() {
          let offset = layout.field_offset(i);
          if let Some(&val_tmp) = upd_map.get(&i) {
            self.emit(Instruction::LocalGet(dst_ptr));
            self.emit(Instruction::LocalGet(val_tmp));
            self.emit_store_slot(offset, field.val_type);
          } else {
            self.emit(Instruction::LocalGet(dst_ptr));
            self.emit(Instruction::LocalGet(src_ptr));
            self.emit_load_slot(offset, field.val_type);
            if field.ownership.is_heap_managed() {
              let copy_tmp = self.alloc_local(ValType::I32);
              self.emit(Instruction::LocalTee(copy_tmp));
              self.emit(Instruction::Call(FN_RC_DUP));
              self.emit(Instruction::LocalGet(copy_tmp));
            }
            self.emit_store_slot(offset, field.val_type);
          }
        }

        // `StructFieldUpdate` consumes `target`.
        self.emit(Instruction::LocalGet(src_ptr));
        self.emit(Instruction::Call(FN_RC_DROP));

        self.emit(Instruction::LocalGet(dst_ptr));
        Ok(())
      }

      PerceusExprKind::EnumConstruct {
        enum_def,
        variant,
        variant_index,
        payloads,
      } => {
        let eff_ty = self.effective_type(expr);
        if is_anonymous_enum_type_or_def(enum_def.as_ref(), eff_ty.as_ref()) {
          return self.emit_anon_enum_construct(variant, payloads, None);
        }
        let actual: Vec<(ValType, RcOwnershipClass)> = payloads
          .iter()
          .map(|p| {
            let p_eff = self.effective_type(p);
            (wasm_val_type(p_eff.as_ref()), effective_ownership(p.ownership, p_eff.as_ref()))
          })
          .collect();
        let layout = self.resolve_enum_layout(enum_def.as_ref(), eff_ty.as_ref(), Some((variant, *variant_index, &actual)))?;
        let v_idx = layout
          .resolve_variant_index(variant, *variant_index)
          .ok_or_else(|| PerceusCodegenError::new(self.owner, format!("unknown enum variant `:{variant}` in EnumConstruct")))?;
        let v_layout = &layout.variants[v_idx];
        if payloads.len() != v_layout.payloads.len() {
          return Err(PerceusCodegenError::new(
            self.owner,
            format!(
              "enum variant `:{variant}` arity mismatch: expected {}, got {}",
              v_layout.payloads.len(),
              payloads.len()
            ),
          ));
        }

        let mut payload_tmps = Vec::with_capacity(payloads.len());
        for (j, (p_expr, &(p_ty, _))) in payloads.iter().zip(v_layout.payloads.iter()).enumerate() {
          if let Some(expected_pt) = v_layout.payload_types.get(j) {
            self.emit_expr_coerced(p_expr, expected_pt.as_ref())?;
          } else {
            self.emit_expr(p_expr)?;
          }
          let tmp = self.alloc_local(p_ty);
          self.emit(Instruction::LocalSet(tmp));
          payload_tmps.push((tmp, p_ty));
        }

        let ptr = self.alloc_local(ValType::I32);
        self.emit(Instruction::I32Const(layout.total_bytes));
        self.emit(Instruction::Call(FN_ALLOC));
        self.emit(Instruction::LocalTee(ptr));
        self.emit(Instruction::I32Const(layout.kind_and_size));
        self.emit(Instruction::I32Store(mem_i32(4)));

        self.emit(Instruction::LocalGet(ptr));
        self.emit(Instruction::I32Const(v_idx as i32));
        self.emit(Instruction::I32Store(mem_i32(8)));

        for (j, (tmp, p_ty)) in payload_tmps.into_iter().enumerate() {
          self.emit(Instruction::LocalGet(ptr));
          self.emit(Instruction::LocalGet(tmp));
          self.emit_store_slot(EnumLayout::payload_offset(j), p_ty);
        }

        self.emit(Instruction::LocalGet(ptr));
        Ok(())
      }

      PerceusExprKind::Match { scrutinee, enum_def, arms } => {
        let scrut_eff = self.effective_type(scrutinee);
        let expr_eff = self.effective_type(expr);
        if matches!(scrut_eff.as_ref(), CalcitTypeAnnotation::Never) {
          self.emit_expr(scrutinee)?;
          self.emit(Instruction::Drop);
          self.emit(Instruction::Unreachable);
          return Ok(());
        }
        if is_anonymous_enum_type_or_def(enum_def.as_ref(), scrut_eff.as_ref()) {
          return self.emit_anon_enum_match(expr_eff.as_ref(), scrutinee, enum_def.as_ref(), arms);
        }
        let layout = self.resolve_enum_layout(enum_def.as_ref(), scrut_eff.as_ref(), None)?;
        self.emit_expr(scrutinee)?;
        let scrut_ptr = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalTee(scrut_ptr));
        self.emit(Instruction::I32Load(mem_i32(8)));
        let tag_local = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalSet(tag_local));

        let res_ty = wasm_val_type(expr_eff.as_ref());
        let mut open_ifs = 0usize;
        let mut saw_wildcard = false;

        for arm in arms {
          match &arm.pattern {
            PerceusMatchPattern::Variant {
              tag,
              variant_index,
              bindings,
            } => {
              let v_idx = layout
                .resolve_variant_index(tag, *variant_index)
                .ok_or_else(|| PerceusCodegenError::new(self.owner, format!("unknown enum variant `:{tag}` in Match")))?;
              let v_layout = &layout.variants[v_idx];
              if bindings.len() != v_layout.payloads.len() {
                return Err(PerceusCodegenError::new(
                  self.owner,
                  format!(
                    "match arm `:{tag}` binding count mismatch: expected {}, got {}",
                    v_layout.payloads.len(),
                    bindings.len()
                  ),
                ));
              }

              self.emit(Instruction::LocalGet(tag_local));
              self.emit(Instruction::I32Const(v_idx as i32));
              self.emit(Instruction::I32Eq);
              self.emit(Instruction::If(BlockType::Result(res_ty)));
              self.block_depth += 1;
              open_ifs += 1;

              // Extract variant payloads; heap-managed bindings receive an independent RC +1.
              let mut bound_locals = Vec::with_capacity(bindings.len());
              for (j, binding) in bindings.iter().enumerate() {
                let b_eff = resolve_enum_variant_payload_type(enum_def.as_ref(), scrut_eff.as_ref(), tag, *variant_index, j)
                  .map(|inst| merge_type_evidence(&binding.ty, &inst))
                  .unwrap_or_else(|| binding.ty.clone());
                let p_ty = if !matches!(
                  b_eff.as_ref(),
                  CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::Never | CalcitTypeAnnotation::TypeVar(_)
                ) {
                  wasm_val_type(b_eff.as_ref())
                } else {
                  v_layout.payloads[j].0
                };
                let b_is_heap = (effective_ownership(binding.ownership, b_eff.as_ref()).is_heap_managed()
                  || v_layout.payloads[j].1.is_heap_managed())
                  && p_ty == ValType::I32;
                let local_key = binding.local();
                let b_wasm = self.bind_local_typed(local_key.clone(), p_ty, b_eff);
                self.emit(Instruction::LocalGet(scrut_ptr));
                self.emit_load_slot(EnumLayout::payload_offset(j), p_ty);
                self.emit(Instruction::LocalSet(b_wasm));
                if b_is_heap {
                  self.emit(Instruction::LocalGet(b_wasm));
                  self.emit(Instruction::Call(FN_RC_DUP));
                }
                bound_locals.push(local_key);
              }

              let arm_res = self.emit_expr(&arm.body);
              for local_key in &bound_locals {
                self.unbind_local(local_key);
              }
              arm_res?;

              self.emit(Instruction::Else);
            }
            PerceusMatchPattern::Wildcard => {
              self.emit_expr(&arm.body)?;
              saw_wildcard = true;
              break;
            }
          }
        }

        if !saw_wildcard {
          self.emit(Instruction::Unreachable);
        }
        for _ in 0..open_ifs {
          self.emit(Instruction::End);
          self.block_depth -= 1;
        }
        if open_ifs > 0 && matches!(expr_eff.as_ref(), CalcitTypeAnnotation::Never) {
          self.emit(Instruction::Drop);
          self.emit(Instruction::Unreachable);
        }
        Ok(())
      }

      PerceusExprKind::TypeValue(tv) => {
        if let TypedTypeValue::StructDef(s) = tv {
          let s_ns = self.registry.struct_namespaces.get(s.name.ref_str()).map(String::as_str);
          let tmpl = StructTemplate::from_def(s, s_ns);
          let s_id = self.registry.struct_def_ids.get(&tmpl.base_key).copied().unwrap_or(0);
          self.emit(Instruction::I32Const(s_id));
        } else if let TypedTypeValue::EnumDef(e) = tv {
          let e_ns = self.registry.enum_namespaces.get(e.name().ref_str()).map(String::as_str);
          let tmpl = EnumTemplate::from_def(e, e_ns);
          let e_id = self.registry.enum_def_ids.get(&tmpl.base_key).copied().unwrap_or(0);
          self.emit(Instruction::I32Const(e_id));
        } else {
          self.emit(Instruction::I32Const(0));
        }
        Ok(())
      }

      PerceusExprKind::AnyBox { value, type_key, .. } => self.emit_any_box(value, type_key.as_ref()),

      PerceusExprKind::AnyDowncast {
        boxed,
        target_ty,
        type_key,
        ..
      } => {
        let eff_ty = self.effective_type(expr);
        self.emit_any_downcast(eff_ty.as_ref(), boxed, target_ty.as_ref(), type_key.as_ref())
      }

      PerceusExprKind::DynBox { value, trait_def } => self.emit_dyn_box(value, trait_def),

      PerceusExprKind::ResetRef { target, value } => {
        let eff_ty = self.effective_type(expr);
        self.emit_reset_ref_parts(eff_ty.as_ref(), target, value)
      }

      other => Err(PerceusCodegenError::new(
        self.owner,
        format!(
          "unsupported PerceusExprKind `{}` in Perceus RC WASM prototype backend",
          expr_kind_name(other)
        ),
      )),
    }
  }

  pub(super) fn emit_reuse_alloc(
    &mut self,
    token: ReuseToken,
    layout: &ReuseLayout,
    kind: &ReuseAllocKind,
  ) -> Result<(), PerceusCodegenError> {
    let slot = self
      .reuse_slots
      .get(&token)
      .copied()
      .ok_or_else(|| PerceusCodegenError::new(self.owner, format!("ReuseAlloc references unknown ReuseToken({})", token.0)))?;

    match kind {
      ReuseAllocKind::StructUpdate { updates } => {
        let (struct_def, ty) = match layout {
          ReuseLayout::Struct { struct_def, ty } => (struct_def.as_ref(), ty.as_ref()),
          ReuseLayout::Enum { .. } => {
            return Err(PerceusCodegenError::new(
              self.owner,
              "ReuseAlloc(StructUpdate) cannot target an Enum layout",
            ));
          }
        };
        let s_layout = self.resolve_struct_layout(struct_def, ty, None)?;

        // Evaluate all update expressions left-to-right.
        let mut upd_map: HashMap<usize, u32> = HashMap::with_capacity(updates.len());
        for upd in updates {
          let field_idx = s_layout.resolve_field_index(&upd.field, upd.field_index).ok_or_else(|| {
            PerceusCodegenError::new(
              self.owner,
              format!("unknown struct field `:{}` in ReuseAlloc(StructUpdate)", upd.field),
            )
          })?;
          let f_ty = s_layout.fields[field_idx].val_type;
          self.emit_expr(&upd.value)?;
          let tmp = self.alloc_local(f_ty);
          self.emit(Instruction::LocalSet(tmp));
          if let Some(old_tmp) = upd_map.insert(field_idx, tmp)
            && s_layout.fields[field_idx].ownership.is_heap_managed()
          {
            self.emit(Instruction::LocalGet(old_tmp));
            self.emit(Instruction::Call(FN_RC_DROP));
          }
        }

        let dst_ptr = self.alloc_local(ValType::I32);

        // Fast path: reuse_ptr != 0 -> mutate in-place without allocating!
        self.emit(Instruction::LocalGet(slot.reuse_ptr_local));
        self.emit(Instruction::If(BlockType::Result(ValType::I32)));
        self.block_depth += 1;
        {
          self.emit(Instruction::LocalGet(slot.reuse_ptr_local));
          self.emit(Instruction::I32Const(s_layout.total_bytes));
          self.emit(Instruction::Call(FN_ALLOC_REUSE));
          self.emit(Instruction::LocalSet(dst_ptr));

          // Drop overwritten heap fields before writing new values.
          let mut sorted_updates: Vec<(usize, u32)> = upd_map.iter().map(|(&i, &v)| (i, v)).collect();
          sorted_updates.sort_by_key(|(i, _)| *i);
          for (i, val_tmp) in sorted_updates {
            let field = &s_layout.fields[i];
            let offset = s_layout.field_offset(i);
            if field.ownership.is_heap_managed() {
              self.emit(Instruction::LocalGet(dst_ptr));
              self.emit(Instruction::I32Load(mem_i32(offset)));
              self.emit(Instruction::Call(FN_RC_DROP));
            }
            self.emit(Instruction::LocalGet(dst_ptr));
            self.emit(Instruction::LocalGet(val_tmp));
            self.emit_store_slot(offset, field.val_type);
          }
          self.emit(Instruction::LocalGet(dst_ptr));
        }
        self.emit(Instruction::Else);
        {
          // Shared fallback (rc was > 1, already decremented by DropReuse):
          // allocate fresh struct and copy unchanged fields from `slot.src_local`.
          self.emit(Instruction::I32Const(0));
          self.emit(Instruction::I32Const(s_layout.total_bytes));
          self.emit(Instruction::Call(FN_ALLOC_REUSE));
          self.emit(Instruction::LocalTee(dst_ptr));
          self.emit(Instruction::I32Const(s_layout.kind_and_size));
          self.emit(Instruction::I32Store(mem_i32(4)));

          for (i, field) in s_layout.fields.iter().enumerate() {
            let offset = s_layout.field_offset(i);
            if let Some(&val_tmp) = upd_map.get(&i) {
              self.emit(Instruction::LocalGet(dst_ptr));
              self.emit(Instruction::LocalGet(val_tmp));
              self.emit_store_slot(offset, field.val_type);
            } else {
              self.emit(Instruction::LocalGet(dst_ptr));
              self.emit(Instruction::LocalGet(slot.src_local));
              self.emit_load_slot(offset, field.val_type);
              if field.ownership.is_heap_managed() {
                let copy_tmp = self.alloc_local(ValType::I32);
                self.emit(Instruction::LocalTee(copy_tmp));
                self.emit(Instruction::Call(FN_RC_DUP));
                self.emit(Instruction::LocalGet(copy_tmp));
              }
              self.emit_store_slot(offset, field.val_type);
            }
          }
          self.emit(Instruction::LocalGet(dst_ptr));
        }
        self.emit(Instruction::End);
        self.block_depth -= 1;
        Ok(())
      }

      ReuseAllocKind::StructConstruct { struct_def, fields } => {
        let ty = match layout {
          ReuseLayout::Struct { ty, .. } | ReuseLayout::Enum { ty, .. } => ty.as_ref(),
        };
        let overrides: Vec<(EdnTag, ValType, RcOwnershipClass)> = fields
          .iter()
          .map(|(t, v)| {
            let v_eff = self.effective_type(v);
            (
              t.clone(),
              wasm_val_type(v_eff.as_ref()),
              effective_ownership(v.ownership, v_eff.as_ref()),
            )
          })
          .collect();
        let s_layout = self.resolve_struct_layout(struct_def.as_ref(), ty, Some(&overrides))?;

        let mut evaluated = Vec::with_capacity(fields.len());
        for (tag, val_expr) in fields {
          let field_idx = s_layout.resolve_field_index(tag, None).ok_or_else(|| {
            PerceusCodegenError::new(self.owner, format!("unknown struct field `:{tag}` in ReuseAlloc(StructConstruct)"))
          })?;
          let f_ty = s_layout.fields[field_idx].val_type;
          self.emit_expr(val_expr)?;
          let tmp = self.alloc_local(f_ty);
          self.emit(Instruction::LocalSet(tmp));
          evaluated.push((field_idx, tmp, f_ty));
        }

        // Drop old object's heap children before overwriting the reused cell.
        self.emit(Instruction::LocalGet(slot.reuse_ptr_local));
        self.emit(Instruction::If(BlockType::Empty));
        self.block_depth += 1;
        self.emit(Instruction::LocalGet(slot.reuse_ptr_local));
        self.emit(Instruction::Call(FN_RC_DROP_CHILDREN));
        self.emit(Instruction::End);
        self.block_depth -= 1;

        let dst_ptr = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalGet(slot.reuse_ptr_local));
        self.emit(Instruction::I32Const(s_layout.total_bytes));
        self.emit(Instruction::Call(FN_ALLOC_REUSE));
        self.emit(Instruction::LocalTee(dst_ptr));
        self.emit(Instruction::I32Const(s_layout.kind_and_size));
        self.emit(Instruction::I32Store(mem_i32(4)));

        for (field_idx, tmp, f_ty) in evaluated {
          self.emit(Instruction::LocalGet(dst_ptr));
          self.emit(Instruction::LocalGet(tmp));
          self.emit_store_slot(s_layout.field_offset(field_idx), f_ty);
        }
        self.emit(Instruction::LocalGet(dst_ptr));
        Ok(())
      }

      ReuseAllocKind::EnumConstruct {
        enum_def,
        variant,
        variant_index,
        payloads,
      } => {
        let ty = match layout {
          ReuseLayout::Enum { ty, .. } | ReuseLayout::Struct { ty, .. } => ty.as_ref(),
        };
        if is_anonymous_enum_type_or_def(enum_def.as_ref(), ty) {
          return self.emit_anon_enum_construct(variant, payloads, Some(slot.reuse_ptr_local));
        }
        let actual: Vec<(ValType, RcOwnershipClass)> = payloads
          .iter()
          .map(|p| {
            let p_eff = self.effective_type(p);
            (wasm_val_type(p_eff.as_ref()), effective_ownership(p.ownership, p_eff.as_ref()))
          })
          .collect();
        let e_layout = self.resolve_enum_layout(enum_def.as_ref(), ty, Some((variant, *variant_index, &actual)))?;
        let v_idx = e_layout.resolve_variant_index(variant, *variant_index).ok_or_else(|| {
          PerceusCodegenError::new(
            self.owner,
            format!("unknown enum variant `:{variant}` in ReuseAlloc(EnumConstruct)"),
          )
        })?;
        let v_layout = &e_layout.variants[v_idx];
        if payloads.len() != v_layout.payloads.len() {
          return Err(PerceusCodegenError::new(
            self.owner,
            format!(
              "ReuseAlloc enum variant `:{variant}` arity mismatch: expected {}, got {}",
              v_layout.payloads.len(),
              payloads.len()
            ),
          ));
        }

        let mut payload_tmps = Vec::with_capacity(payloads.len());
        for (j, (p_expr, &(p_ty, _))) in payloads.iter().zip(v_layout.payloads.iter()).enumerate() {
          if let Some(expected_pt) = v_layout.payload_types.get(j) {
            self.emit_expr_coerced(p_expr, expected_pt.as_ref())?;
          } else {
            self.emit_expr(p_expr)?;
          }
          let tmp = self.alloc_local(p_ty);
          self.emit(Instruction::LocalSet(tmp));
          payload_tmps.push((tmp, p_ty));
        }

        // Drop old variant's heap children before overwriting the reused cell.
        self.emit(Instruction::LocalGet(slot.reuse_ptr_local));
        self.emit(Instruction::If(BlockType::Empty));
        self.block_depth += 1;
        self.emit(Instruction::LocalGet(slot.reuse_ptr_local));
        self.emit(Instruction::Call(FN_RC_DROP_CHILDREN));
        self.emit(Instruction::End);
        self.block_depth -= 1;

        let dst_ptr = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalGet(slot.reuse_ptr_local));
        self.emit(Instruction::I32Const(e_layout.total_bytes));
        self.emit(Instruction::Call(FN_ALLOC_REUSE));
        self.emit(Instruction::LocalTee(dst_ptr));
        self.emit(Instruction::I32Const(e_layout.kind_and_size));
        self.emit(Instruction::I32Store(mem_i32(4)));

        self.emit(Instruction::LocalGet(dst_ptr));
        self.emit(Instruction::I32Const(v_idx as i32));
        self.emit(Instruction::I32Store(mem_i32(8)));

        for (j, (tmp, p_ty)) in payload_tmps.into_iter().enumerate() {
          self.emit(Instruction::LocalGet(dst_ptr));
          self.emit(Instruction::LocalGet(tmp));
          self.emit_store_slot(EnumLayout::payload_offset(j), p_ty);
        }

        self.emit(Instruction::LocalGet(dst_ptr));
        Ok(())
      }
    }
  }

  pub(super) fn emit_lambda_closure(&mut self, captures: &[PerceusParam], func: &PerceusFn) -> Result<(), PerceusCodegenError> {
    let func_ptr = std::ptr::from_ref(func) as usize;
    let &lambda_idx = self
      .registry
      .lambda_by_ptr
      .get(&func_ptr)
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "unregistered Lambda closure encountered during codegen"))?;
    let entry = &self.registry.lambdas[lambda_idx];
    let c_layout = &self.registry.closures[entry.closure_layout_idx];

    let ptr = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(c_layout.total_bytes));
    self.emit(Instruction::Call(FN_ALLOC));
    self.emit(Instruction::LocalTee(ptr));
    self.emit(Instruction::I32Const(c_layout.kind_and_size));
    self.emit(Instruction::I32Store(mem_i32(4)));

    self.emit(Instruction::LocalGet(ptr));
    self.emit(Instruction::I32Const(entry.table_idx as i32));
    self.emit(Instruction::I32Store(mem_i32(8)));

    self.emit(Instruction::LocalGet(ptr));
    self.emit(Instruction::I32Const(captures.len() as i32));
    self.emit(Instruction::I32Store(mem_i32(12)));

    for (i, cap) in captures.iter().enumerate() {
      let cap_local = cap.local();
      let cap_val_ty = c_layout.captures[i].0;
      self.emit(Instruction::LocalGet(ptr));
      if let Some((native_idx, kind)) = self.lookup_native_local(&cap_local) {
        self.emit(Instruction::LocalGet(native_idx));
        self.emit_native_to_f64(kind);
      } else {
        let cap_wasm_idx = self.lookup_local(&cap_local)?;
        self.emit(Instruction::LocalGet(cap_wasm_idx));
      }
      self.emit_store_slot(ClosureLayout::capture_offset(i), cap_val_ty);
    }

    self.emit(Instruction::LocalGet(ptr));
    Ok(())
  }

  pub(super) fn emit_call_dynamic(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    callee: &PerceusExpr,
    args: &[PerceusExpr],
  ) -> Result<(), PerceusCodegenError> {
    if args.len() == 1
      && let Some(tag) = extract_literal_tag(callee)
    {
      let receiver = &args[0];
      let receiver_ty = self.effective_type(receiver);
      if extract_map_kv_types(receiver_ty.as_ref())
        .is_some_and(|(key, _)| matches!(key.as_ref(), CalcitTypeAnnotation::Tag | CalcitTypeAnnotation::Never))
      {
        return self.emit_map_tag_get_optional(expr_ty, receiver, tag.ref_str());
      }
      return self.emit_call_method(expr_ty, None, &args[0], tag.ref_str(), &[]);
    }
    let callee_eff = self.effective_type(callee);
    let fn_sig = callee_eff.resolve_to_fn();
    if let Some(sig) = &fn_sig
      && sig.rest_type.is_some()
    {
      return Err(PerceusCodegenError::new(
        self.owner,
        "variadic indirect function calls are not yet supported in Perceus RC WASM prototype backend",
      ));
    }

    self.emit_expr(callee)?;
    let fn_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(fn_tmp));

    let mut evaluated_args: Vec<(u32, ValType)> = Vec::with_capacity(args.len());
    for (i, arg) in args.iter().enumerate() {
      let arg_eff = self.effective_type(arg);
      let merged_arg = if let Some(sig) = &fn_sig
        && let Some(param_ty) = sig.arg_types.get(i)
      {
        merge_type_evidence(param_ty, &arg_eff)
      } else {
        arg_eff
      };
      let v_ty = wasm_val_type(merged_arg.as_ref());
      self.emit_expr(arg)?;
      let tmp = self.alloc_local(v_ty);
      self.emit(Instruction::LocalSet(tmp));
      evaluated_args.push((tmp, v_ty));
    }
    if let Some(sig) = &fn_sig
      && args.len() < sig.arg_types.len()
      && sig.arg_types[args.len()..].iter().all(|t| t.is_option_type())
    {
      for opt_ty in &sig.arg_types[args.len()..] {
        let opt_layout = self.resolve_enum_layout(None, opt_ty.as_ref(), None)?.clone();
        self.emit_option_none_alloc(&opt_layout);
        let tmp = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalSet(tmp));
        evaluated_args.push((tmp, ValType::I32));
      }
    }

    let ret_eff = if let Some(sig) = &fn_sig {
      merge_type_evidence(&Arc::new(expr_ty.clone()), &sig.return_type)
    } else {
      Arc::new(expr_ty.clone())
    };
    let ret_val_ty = wasm_val_type(ret_eff.as_ref());

    let mut sig_params = Vec::with_capacity(1 + evaluated_args.len());
    sig_params.push(ValType::I32);
    for &(_, v_ty) in &evaluated_args {
      sig_params.push(v_ty);
    }
    let type_index = self.intern_sig(sig_params, vec![ret_val_ty]);

    self.emit(Instruction::LocalGet(fn_tmp));
    for &(arg_tmp, _) in &evaluated_args {
      self.emit(Instruction::LocalGet(arg_tmp));
    }
    self.emit(Instruction::LocalGet(fn_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::CallIndirect {
      type_index,
      table_index: 0,
    });
    Ok(())
  }

  pub(super) fn emit_borrowed_equals(
    &mut self,
    ty: &CalcitTypeAnnotation,
    a_local: u32,
    b_local: u32,
    depth: usize,
  ) -> Result<(), PerceusCodegenError> {
    if depth > 16 {
      return Err(PerceusCodegenError::new(
        self.owner,
        "exceeded maximum structural equality nesting depth",
      ));
    }
    if let CalcitTypeAnnotation::TypeSlot(slot) = ty
      && let Some(resolved) = resolve_type_slot(slot.as_ref())
    {
      return self.emit_borrowed_equals(resolved.as_ref(), a_local, b_local, depth + 1);
    }
    if let Some(expanded) = unwrap_schema_alias(ty) {
      return self.emit_borrowed_equals(expanded.as_ref(), a_local, b_local, depth + 1);
    }

    if classify_ownership(ty).is_scalar() {
      match wasm_val_type(ty) {
        ValType::F64 => self.emit_f64_eq_locals(a_local, b_local),
        ValType::I32 => {
          self.emit(Instruction::LocalGet(a_local));
          self.emit(Instruction::LocalGet(b_local));
          self.emit(Instruction::I32Eq);
        }
        _ => unreachable!(),
      }
      return Ok(());
    }

    if matches!(ty, CalcitTypeAnnotation::String | CalcitTypeAnnotation::Buffer) {
      self.emit(Instruction::LocalGet(a_local));
      self.emit(Instruction::LocalGet(b_local));
      self.emit(Instruction::Call(FN_STR_EQ_BORROW));
      return Ok(());
    }

    if let Some(elem_ty) = extract_list_elem_type(ty) {
      let elem_val_ty = wasm_val_type(elem_ty.as_ref());
      self.emit(Instruction::LocalGet(a_local));
      self.emit(Instruction::LocalGet(b_local));
      self.emit(Instruction::I32Eq);
      self.emit(Instruction::If(BlockType::Result(ValType::I32)));
      self.block_depth += 1;
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::Else);
      {
        let len_a = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalGet(a_local));
        self.emit(Instruction::I32Load(mem_i32(8)));
        self.emit(Instruction::LocalTee(len_a));
        self.emit(Instruction::LocalGet(b_local));
        self.emit(Instruction::I32Load(mem_i32(8)));
        self.emit(Instruction::I32Ne);
        self.emit(Instruction::If(BlockType::Result(ValType::I32)));
        self.block_depth += 1;
        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::Else);
        {
          let i_tmp = self.alloc_local(ValType::I32);
          let eq_acc = self.alloc_local(ValType::I32);
          self.emit(Instruction::I32Const(0));
          self.emit(Instruction::LocalSet(i_tmp));
          self.emit(Instruction::I32Const(1));
          self.emit(Instruction::LocalSet(eq_acc));

          self.emit(Instruction::Block(BlockType::Empty));
          self.emit(Instruction::Loop(BlockType::Empty));
          self.block_depth += 2;
          {
            self.emit(Instruction::LocalGet(i_tmp));
            self.emit(Instruction::LocalGet(len_a));
            self.emit(Instruction::I32GeU);
            self.emit(Instruction::BrIf(1));

            let ea = self.alloc_local(elem_val_ty);
            self.emit(Instruction::LocalGet(a_local));
            self.emit(Instruction::LocalGet(i_tmp));
            self.emit(Instruction::I32Const(3));
            self.emit(Instruction::I32Shl);
            self.emit(Instruction::I32Add);
            self.emit_load_slot(16, elem_val_ty);
            self.emit(Instruction::LocalSet(ea));

            let eb = self.alloc_local(elem_val_ty);
            self.emit(Instruction::LocalGet(b_local));
            self.emit(Instruction::LocalGet(i_tmp));
            self.emit(Instruction::I32Const(3));
            self.emit(Instruction::I32Shl);
            self.emit(Instruction::I32Add);
            self.emit_load_slot(16, elem_val_ty);
            self.emit(Instruction::LocalSet(eb));

            self.emit_borrowed_equals(elem_ty.as_ref(), ea, eb, depth + 1)?;
            self.emit(Instruction::I32Eqz);
            self.emit(Instruction::If(BlockType::Empty));
            self.block_depth += 1;
            self.emit(Instruction::I32Const(0));
            self.emit(Instruction::LocalSet(eq_acc));
            self.emit(Instruction::Br(2));
            self.emit(Instruction::End);
            self.block_depth -= 1;

            self.emit(Instruction::LocalGet(i_tmp));
            self.emit(Instruction::I32Const(1));
            self.emit(Instruction::I32Add);
            self.emit(Instruction::LocalSet(i_tmp));
            self.emit(Instruction::Br(0));
          }
          self.emit(Instruction::End);
          self.emit(Instruction::End);
          self.block_depth -= 2;

          self.emit(Instruction::LocalGet(eq_acc));
        }
        self.emit(Instruction::End);
        self.block_depth -= 1;
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;
      return Ok(());
    }

    if let Some(elem_ty) = extract_set_elem_type(ty) {
      let elem_val_ty = wasm_val_type(elem_ty.as_ref());
      self.emit(Instruction::LocalGet(a_local));
      self.emit(Instruction::LocalGet(b_local));
      self.emit(Instruction::I32Eq);
      self.emit(Instruction::If(BlockType::Result(ValType::I32)));
      self.block_depth += 1;
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::Else);
      {
        let len_a = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalGet(a_local));
        self.emit(Instruction::I32Load(mem_i32(8)));
        self.emit(Instruction::LocalTee(len_a));
        self.emit(Instruction::LocalGet(b_local));
        self.emit(Instruction::I32Load(mem_i32(8)));
        self.emit(Instruction::I32Ne);
        self.emit(Instruction::If(BlockType::Result(ValType::I32)));
        self.block_depth += 1;
        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::Else);
        {
          let i_tmp = self.alloc_local(ValType::I32);
          let eq_acc = self.alloc_local(ValType::I32);
          self.emit(Instruction::I32Const(0));
          self.emit(Instruction::LocalSet(i_tmp));
          self.emit(Instruction::I32Const(1));
          self.emit(Instruction::LocalSet(eq_acc));

          self.emit(Instruction::Block(BlockType::Empty));
          self.emit(Instruction::Loop(BlockType::Empty));
          self.block_depth += 2;
          {
            self.emit(Instruction::LocalGet(i_tmp));
            self.emit(Instruction::LocalGet(len_a));
            self.emit(Instruction::I32GeU);
            self.emit(Instruction::BrIf(1));

            let ea = self.alloc_local(elem_val_ty);
            self.emit(Instruction::LocalGet(a_local));
            self.emit(Instruction::LocalGet(i_tmp));
            self.emit(Instruction::I32Const(3));
            self.emit(Instruction::I32Shl);
            self.emit(Instruction::I32Add);
            self.emit_load_slot(16, elem_val_ty);
            self.emit(Instruction::LocalSet(ea));

            self.emit_set_find_index_with_depth(b_local, ea, elem_ty.as_ref(), depth + 1)?;
            self.emit(Instruction::I32Const(0));
            self.emit(Instruction::I32LtS);
            self.emit(Instruction::If(BlockType::Empty));
            self.block_depth += 1;
            self.emit(Instruction::I32Const(0));
            self.emit(Instruction::LocalSet(eq_acc));
            self.emit(Instruction::Br(2));
            self.emit(Instruction::End);
            self.block_depth -= 1;

            self.emit(Instruction::LocalGet(i_tmp));
            self.emit(Instruction::I32Const(1));
            self.emit(Instruction::I32Add);
            self.emit(Instruction::LocalSet(i_tmp));
            self.emit(Instruction::Br(0));
          }
          self.emit(Instruction::End);
          self.emit(Instruction::End);
          self.block_depth -= 2;

          self.emit(Instruction::LocalGet(eq_acc));
        }
        self.emit(Instruction::End);
        self.block_depth -= 1;
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;
      return Ok(());
    }

    if let Some((key_ty, val_ty)) = extract_map_kv_types(ty) {
      let key_val_ty = wasm_val_type(key_ty.as_ref());
      let val_val_ty = wasm_val_type(val_ty.as_ref());
      self.emit(Instruction::LocalGet(a_local));
      self.emit(Instruction::LocalGet(b_local));
      self.emit(Instruction::I32Eq);
      self.emit(Instruction::If(BlockType::Result(ValType::I32)));
      self.block_depth += 1;
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::Else);
      {
        let len_a = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalGet(a_local));
        self.emit(Instruction::I32Load(mem_i32(8)));
        self.emit(Instruction::LocalTee(len_a));
        self.emit(Instruction::LocalGet(b_local));
        self.emit(Instruction::I32Load(mem_i32(8)));
        self.emit(Instruction::I32Ne);
        self.emit(Instruction::If(BlockType::Result(ValType::I32)));
        self.block_depth += 1;
        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::Else);
        {
          let i_tmp = self.alloc_local(ValType::I32);
          let eq_acc = self.alloc_local(ValType::I32);
          self.emit(Instruction::I32Const(0));
          self.emit(Instruction::LocalSet(i_tmp));
          self.emit(Instruction::I32Const(1));
          self.emit(Instruction::LocalSet(eq_acc));

          self.emit(Instruction::Block(BlockType::Empty));
          self.emit(Instruction::Loop(BlockType::Empty));
          self.block_depth += 2;
          {
            self.emit(Instruction::LocalGet(i_tmp));
            self.emit(Instruction::LocalGet(len_a));
            self.emit(Instruction::I32GeU);
            self.emit(Instruction::BrIf(1));

            let entry_a = self.alloc_local(ValType::I32);
            self.emit(Instruction::LocalGet(a_local));
            self.emit(Instruction::LocalGet(i_tmp));
            self.emit(Instruction::I32Const(4));
            self.emit(Instruction::I32Shl);
            self.emit(Instruction::I32Add);
            self.emit(Instruction::LocalSet(entry_a));

            let ka = self.alloc_local(key_val_ty);
            self.emit(Instruction::LocalGet(entry_a));
            self.emit_load_slot(16, key_val_ty);
            self.emit(Instruction::LocalSet(ka));

            let va = self.alloc_local(val_val_ty);
            self.emit(Instruction::LocalGet(entry_a));
            self.emit_load_slot(24, val_val_ty);
            self.emit(Instruction::LocalSet(va));

            let idx_b = self.alloc_local(ValType::I32);
            self.emit_map_find_index_with_depth(b_local, ka, key_ty.as_ref(), depth + 1)?;
            self.emit(Instruction::LocalTee(idx_b));
            self.emit(Instruction::I32Const(0));
            self.emit(Instruction::I32LtS);
            self.emit(Instruction::If(BlockType::Empty));
            self.block_depth += 1;
            self.emit(Instruction::I32Const(0));
            self.emit(Instruction::LocalSet(eq_acc));
            self.emit(Instruction::Br(2));
            self.emit(Instruction::End);
            self.block_depth -= 1;

            let vb = self.alloc_local(val_val_ty);
            self.emit(Instruction::LocalGet(b_local));
            self.emit(Instruction::LocalGet(idx_b));
            self.emit(Instruction::I32Const(4));
            self.emit(Instruction::I32Shl);
            self.emit(Instruction::I32Add);
            self.emit_load_slot(24, val_val_ty);
            self.emit(Instruction::LocalSet(vb));

            self.emit_borrowed_equals(val_ty.as_ref(), va, vb, depth + 1)?;
            self.emit(Instruction::I32Eqz);
            self.emit(Instruction::If(BlockType::Empty));
            self.block_depth += 1;
            self.emit(Instruction::I32Const(0));
            self.emit(Instruction::LocalSet(eq_acc));
            self.emit(Instruction::Br(2));
            self.emit(Instruction::End);
            self.block_depth -= 1;

            self.emit(Instruction::LocalGet(i_tmp));
            self.emit(Instruction::I32Const(1));
            self.emit(Instruction::I32Add);
            self.emit(Instruction::LocalSet(i_tmp));
            self.emit(Instruction::Br(0));
          }
          self.emit(Instruction::End);
          self.emit(Instruction::End);
          self.block_depth -= 2;

          self.emit(Instruction::LocalGet(eq_acc));
        }
        self.emit(Instruction::End);
        self.block_depth -= 1;
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;
      return Ok(());
    }

    if crate::perceus_codecs::try_emit_codec_nominal_borrowed_equals(self, ty, a_local, b_local)? {
      return Ok(());
    }

    if self.registry.resolve_struct_template(None, ty).is_some()
      || self.registry.resolve_enum_template(None, ty).is_some()
      || is_anonymous_enum_type_or_def(None, ty)
      || matches!(ty, CalcitTypeAnnotation::Custom(_))
    {
      self.emit(Instruction::LocalGet(a_local));
      self.emit(Instruction::LocalGet(b_local));
      self.emit(Instruction::Call(FN_DISPATCH_EQ_BORROW));
      return Ok(());
    }

    if matches!(ty, CalcitTypeAnnotation::Any) {
      self.emit(Instruction::LocalGet(a_local));
      self.emit(Instruction::LocalGet(b_local));
      self.emit(Instruction::Call(FN_ANY_EQ_BORROW));
      return Ok(());
    }

    if let CalcitTypeAnnotation::DynTrait(trait_def) = ty {
      let trait_key = self.registry.trait_canonical_key(trait_def);
      self.emit(Instruction::LocalGet(a_local));
      self.emit(Instruction::LocalGet(b_local));
      self.emit(Instruction::I32Eq);
      self.emit(Instruction::If(BlockType::Result(ValType::I32)));
      self.block_depth += 1;
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::Else);
      {
        let vt_a = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalGet(a_local));
        self.emit(Instruction::I32Load(mem_i32(8)));
        self.emit(Instruction::LocalTee(vt_a));
        self.emit(Instruction::LocalGet(b_local));
        self.emit(Instruction::I32Load(mem_i32(8)));
        self.emit(Instruction::I32Ne);
        self.emit(Instruction::If(BlockType::Result(ValType::I32)));
        self.block_depth += 1;
        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::Else);
        {
          let mut open_ifs = 0usize;
          if let Some(info) = self.registry.dyn_traits.get(&trait_key) {
            for (vtable_id, vt_entry) in info.vtables.iter().enumerate() {
              self.emit(Instruction::LocalGet(vt_a));
              self.emit(Instruction::I32Const(vtable_id as i32));
              self.emit(Instruction::I32Eq);
              self.emit(Instruction::If(BlockType::Result(ValType::I32)));
              self.block_depth += 1;
              open_ifs += 1;
              let v_ty = wasm_val_type(vt_entry.concrete_ty.as_ref());
              let pa = self.alloc_local(v_ty);
              self.emit(Instruction::LocalGet(a_local));
              self.emit_load_slot(16, v_ty);
              self.emit(Instruction::LocalSet(pa));
              let pb = self.alloc_local(v_ty);
              self.emit(Instruction::LocalGet(b_local));
              self.emit_load_slot(16, v_ty);
              self.emit(Instruction::LocalSet(pb));
              self.emit_borrowed_equals(vt_entry.concrete_ty.as_ref(), pa, pb, depth + 1)?;
              self.emit(Instruction::Else);
            }
          }
          self.emit(Instruction::I32Const(0));
          for _ in 0..open_ifs {
            self.emit(Instruction::End);
            self.block_depth -= 1;
          }
        }
        self.emit(Instruction::End);
        self.block_depth -= 1;
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;
      return Ok(());
    }

    if matches!(
      ty,
      CalcitTypeAnnotation::Fn(_) | CalcitTypeAnnotation::Ref(_, _) | CalcitTypeAnnotation::BufList
    ) {
      self.emit(Instruction::LocalGet(a_local));
      self.emit(Instruction::LocalGet(b_local));
      self.emit(Instruction::I32Eq);
      return Ok(());
    }

    if let CalcitTypeAnnotation::Nullable(inner, _) = ty {
      let opt_ty = CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/Option"), Arc::new(vec![inner.clone()]));
      return self.emit_borrowed_equals(&opt_ty, a_local, b_local, depth + 1);
    }
    if matches!(ty, CalcitTypeAnnotation::TypeVar(_) | CalcitTypeAnnotation::Dynamic)
      || ty.resolve_to_union().is_some()
      || matches!(ty, CalcitTypeAnnotation::TypeRef(name, _) if name.as_ref() == "calcit.core/CirruNode" || name.as_ref() == "CirruNode")
    {
      self.emit(Instruction::LocalGet(a_local));
      self.emit(Instruction::LocalGet(b_local));
      self.emit(Instruction::Call(FN_DISPATCH_EQ_BORROW));
      return Ok(());
    }

    Err(PerceusCodegenError::new(
      self.owner,
      format!("structural `&=` on type `{ty:?}` is not yet supported in the Perceus RC prototype backend"),
    ))
  }

  pub(super) fn emit_hash_f64_local(&mut self, val_local: u32) {
    // Normalize -0.0 to +0.0 before bit-reinterpreting IEEE-754 f64.
    let bits = self.alloc_local(ValType::I64);
    self.emit(Instruction::LocalGet(val_local));
    self.emit(Instruction::F64Const(Ieee64::from(0.0)));
    self.emit(Instruction::F64Add);
    self.emit(Instruction::I64ReinterpretF64);
    self.emit(Instruction::LocalTee(bits));
    self.emit(Instruction::I32WrapI64);
    self.emit(Instruction::LocalGet(bits));
    self.emit(Instruction::I64Const(32));
    self.emit(Instruction::I64ShrU);
    self.emit(Instruction::I32WrapI64);
    self.emit(Instruction::I32Const(0x9E37_79B9u32 as i32));
    self.emit(Instruction::I32Mul);
    self.emit(Instruction::I32Xor);
    let h = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalTee(h));
    self.emit(Instruction::LocalGet(h));
    self.emit(Instruction::I32Const(16));
    self.emit(Instruction::I32ShrU);
    self.emit(Instruction::I32Xor);
    self.emit(Instruction::I32Const(0x85EB_CA6Bu32 as i32));
    self.emit(Instruction::I32Mul);
    self.emit(Instruction::LocalTee(h));
    self.emit(Instruction::LocalGet(h));
    self.emit(Instruction::I32Const(13));
    self.emit(Instruction::I32ShrU);
    self.emit(Instruction::I32Xor);
  }

  pub(super) fn emit_borrowed_hash(
    &mut self,
    ty: &CalcitTypeAnnotation,
    val_local: u32,
    depth: usize,
  ) -> Result<(), PerceusCodegenError> {
    if depth > 16 {
      self.emit(Instruction::I32Const(0));
      return Ok(());
    }
    if let CalcitTypeAnnotation::TypeSlot(slot) = ty
      && let Some(resolved) = resolve_type_slot(slot.as_ref())
    {
      return self.emit_borrowed_hash(resolved.as_ref(), val_local, depth + 1);
    }
    if let Some(expanded) = unwrap_schema_alias(ty) {
      return self.emit_borrowed_hash(expanded.as_ref(), val_local, depth + 1);
    }
    if classify_ownership(ty).is_scalar() {
      match wasm_val_type(ty) {
        ValType::F64 => self.emit_hash_f64_local(val_local),
        ValType::I32 => {
          let seed = match ty {
            CalcitTypeAnnotation::Bool => 0x1111_1111,
            CalcitTypeAnnotation::Tag => 0x2222_2222,
            CalcitTypeAnnotation::Nil => 0x3333_3333,
            CalcitTypeAnnotation::Unit => 0x4444_4444,
            _ => 0x5555_5555,
          };
          self.emit(Instruction::LocalGet(val_local));
          self.emit(Instruction::I32Const(0x9E37_79B9u32 as i32));
          self.emit(Instruction::I32Mul);
          self.emit(Instruction::I32Const(seed));
          self.emit(Instruction::I32Xor);
        }
        _ => unreachable!(),
      }
      return Ok(());
    }
    if let Some(elem_ty) = extract_list_elem_type(ty) {
      let elem_val_ty = wasm_val_type(elem_ty.as_ref());
      let len = self.alloc_local(ValType::I32);
      let idx = self.alloc_local(ValType::I32);
      let acc = self.alloc_local(ValType::I32);
      let elem = self.alloc_local(elem_val_ty);
      self.emit(Instruction::LocalGet(val_local));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::LocalTee(len));
      self.emit(Instruction::I32Const(0x61C8_8647));
      self.emit(Instruction::I32Xor);
      self.emit(Instruction::LocalSet(acc));
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::LocalSet(idx));
      self.emit(Instruction::Block(BlockType::Empty));
      self.emit(Instruction::Loop(BlockType::Empty));
      self.block_depth += 2;
      {
        self.emit(Instruction::LocalGet(idx));
        self.emit(Instruction::LocalGet(len));
        self.emit(Instruction::I32GeU);
        self.emit(Instruction::BrIf(1));

        self.emit(Instruction::LocalGet(val_local));
        self.emit(Instruction::LocalGet(idx));
        self.emit(Instruction::I32Const(3));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
        self.emit_load_slot(16, elem_val_ty);
        self.emit(Instruction::LocalSet(elem));

        self.emit_borrowed_hash(elem_ty.as_ref(), elem, depth + 1)?;
        self.emit(Instruction::LocalGet(acc));
        self.emit(Instruction::I32Const(31));
        self.emit(Instruction::I32Mul);
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(acc));

        self.emit(Instruction::LocalGet(idx));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(idx));
        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;
      self.emit(Instruction::LocalGet(acc));
      return Ok(());
    }
    if let Some(elem_ty) = extract_set_elem_type(ty) {
      // Order-independent commutative sum over mixed element hashes.
      let elem_val_ty = wasm_val_type(elem_ty.as_ref());
      let len = self.alloc_local(ValType::I32);
      let idx = self.alloc_local(ValType::I32);
      let acc = self.alloc_local(ValType::I32);
      let elem = self.alloc_local(elem_val_ty);
      let eh = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(val_local));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::LocalTee(len));
      self.emit(Instruction::I32Const(0x745E_1001));
      self.emit(Instruction::I32Mul);
      self.emit(Instruction::LocalSet(acc));
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::LocalSet(idx));
      self.emit(Instruction::Block(BlockType::Empty));
      self.emit(Instruction::Loop(BlockType::Empty));
      self.block_depth += 2;
      {
        self.emit(Instruction::LocalGet(idx));
        self.emit(Instruction::LocalGet(len));
        self.emit(Instruction::I32GeU);
        self.emit(Instruction::BrIf(1));

        self.emit(Instruction::LocalGet(val_local));
        self.emit(Instruction::LocalGet(idx));
        self.emit(Instruction::I32Const(3));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
        self.emit_load_slot(16, elem_val_ty);
        self.emit(Instruction::LocalSet(elem));

        self.emit_borrowed_hash(elem_ty.as_ref(), elem, depth + 1)?;
        self.emit(Instruction::I32Const(0x85EB_CA6Bu32 as i32));
        self.emit(Instruction::I32Mul);
        self.emit(Instruction::LocalTee(eh));
        self.emit(Instruction::LocalGet(eh));
        self.emit(Instruction::I32Const(15));
        self.emit(Instruction::I32ShrU);
        self.emit(Instruction::I32Xor);
        self.emit(Instruction::LocalGet(acc));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(acc));

        self.emit(Instruction::LocalGet(idx));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(idx));
        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;
      self.emit(Instruction::LocalGet(acc));
      return Ok(());
    }
    if let Some((key_ty, val_ty)) = extract_map_kv_types(ty) {
      // Order-independent commutative sum over mixed `(key_hash, val_hash)` pairs.
      let key_val_ty = wasm_val_type(key_ty.as_ref());
      let val_val_ty = wasm_val_type(val_ty.as_ref());
      let len = self.alloc_local(ValType::I32);
      let idx = self.alloc_local(ValType::I32);
      let acc = self.alloc_local(ValType::I32);
      let entry = self.alloc_local(ValType::I32);
      let kv_k = self.alloc_local(key_val_ty);
      let kv_v = self.alloc_local(val_val_ty);
      let kh = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(val_local));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::LocalTee(len));
      self.emit(Instruction::I32Const(0x5A82_7999));
      self.emit(Instruction::I32Mul);
      self.emit(Instruction::LocalSet(acc));
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::LocalSet(idx));
      self.emit(Instruction::Block(BlockType::Empty));
      self.emit(Instruction::Loop(BlockType::Empty));
      self.block_depth += 2;
      {
        self.emit(Instruction::LocalGet(idx));
        self.emit(Instruction::LocalGet(len));
        self.emit(Instruction::I32GeU);
        self.emit(Instruction::BrIf(1));

        self.emit(Instruction::LocalGet(val_local));
        self.emit(Instruction::LocalGet(idx));
        self.emit(Instruction::I32Const(4));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(entry));

        self.emit(Instruction::LocalGet(entry));
        self.emit_load_slot(16, key_val_ty);
        self.emit(Instruction::LocalSet(kv_k));

        self.emit(Instruction::LocalGet(entry));
        self.emit_load_slot(24, val_val_ty);
        self.emit(Instruction::LocalSet(kv_v));

        self.emit_borrowed_hash(key_ty.as_ref(), kv_k, depth + 1)?;
        self.emit(Instruction::I32Const(0x9E37_79B9u32 as i32));
        self.emit(Instruction::I32Mul);
        self.emit(Instruction::LocalSet(kh));

        self.emit_borrowed_hash(val_ty.as_ref(), kv_v, depth + 1)?;
        self.emit(Instruction::LocalGet(kh));
        self.emit(Instruction::I32Xor);
        self.emit(Instruction::I32Const(0xC2B2_AE35u32 as i32));
        self.emit(Instruction::I32Mul);
        self.emit(Instruction::LocalTee(kh));
        self.emit(Instruction::LocalGet(kh));
        self.emit(Instruction::I32Const(16));
        self.emit(Instruction::I32ShrU);
        self.emit(Instruction::I32Xor);
        self.emit(Instruction::LocalGet(acc));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(acc));

        self.emit(Instruction::LocalGet(idx));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(idx));
        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;
      self.emit(Instruction::LocalGet(acc));
      return Ok(());
    }
    self.emit(Instruction::LocalGet(val_local));
    self.emit(Instruction::Call(FN_DISPATCH_HASH_BORROW));
    Ok(())
  }

  pub(super) fn emit_equals_proc(&mut self, args: &[PerceusExpr]) -> Result<(), PerceusCodegenError> {
    if args.len() < 2 {
      return Err(PerceusCodegenError::new(
        self.owner,
        format!("`&=` expects at least 2 arguments, got {}", args.len()),
      ));
    }
    if args.len() > 2 {
      // Evaluate every operand once, pairwise-compare `args[0]` against `args[1..]`, then drop all.
      let mut evaluated: Vec<(u32, Arc<CalcitTypeAnnotation>, ValType, RcOwnershipClass)> = Vec::with_capacity(args.len());
      for arg in args {
        let eff = self.effective_type(arg);
        let vt = wasm_val_type(eff.as_ref());
        let own = classify_ownership(eff.as_ref());
        self.emit_expr(arg)?;
        let loc = self.alloc_local(vt);
        self.emit(Instruction::LocalSet(loc));
        evaluated.push((loc, eff, vt, own));
      }
      let eq_acc = self.alloc_local(ValType::I32);
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::LocalSet(eq_acc));
      let (loc_0, eff_0, vt_0, own_0) = &evaluated[0];
      for (loc_i, eff_i, vt_i, own_i) in &evaluated[1..] {
        self.emit(Instruction::LocalGet(eq_acc));
        self.emit(Instruction::If(BlockType::Empty));
        self.block_depth += 1;
        if *vt_0 != *vt_i || own_0.is_scalar() != own_i.is_scalar() {
          self.emit(Instruction::I32Const(0));
          self.emit(Instruction::LocalSet(eq_acc));
        } else if own_0.is_scalar() && own_i.is_scalar() {
          match *vt_0 {
            ValType::F64 => self.emit_f64_eq_locals(*loc_0, *loc_i),
            ValType::I32 => {
              self.emit(Instruction::LocalGet(*loc_0));
              self.emit(Instruction::LocalGet(*loc_i));
              self.emit(Instruction::I32Eq);
            }
            _ => unreachable!(),
          }
          self.emit(Instruction::LocalSet(eq_acc));
        } else {
          if matches!(eff_0.as_ref(), CalcitTypeAnnotation::Dynamic) || matches!(eff_i.as_ref(), CalcitTypeAnnotation::Dynamic) {
            self.emit(Instruction::LocalGet(*loc_0));
            self.emit(Instruction::LocalGet(*loc_i));
            self.emit(Instruction::Call(FN_DISPATCH_EQ_BORROW));
          } else {
            let merged_ty = merge_type_evidence(eff_0, eff_i);
            self.emit_borrowed_equals(merged_ty.as_ref(), *loc_0, *loc_i, 0)?;
          }
          self.emit(Instruction::LocalSet(eq_acc));
        }
        self.emit(Instruction::End);
        self.block_depth -= 1;
      }
      for (loc, _, vt, own) in evaluated {
        if own.is_heap_managed() && vt == ValType::I32 {
          self.emit(Instruction::LocalGet(loc));
          self.emit(Instruction::Call(FN_RC_DROP));
        }
      }
      self.emit(Instruction::LocalGet(eq_acc));
      return Ok(());
    }
    let eff_a = self.effective_type(&args[0]);
    let eff_b = self.effective_type(&args[1]);
    let lhs_ty = wasm_val_type(eff_a.as_ref());
    let rhs_ty = wasm_val_type(eff_b.as_ref());
    let a_own = classify_ownership(eff_a.as_ref());
    let b_own = classify_ownership(eff_b.as_ref());

    let a_is_any = matches!(eff_a.as_ref(), CalcitTypeAnnotation::Any);
    let b_is_any = matches!(eff_b.as_ref(), CalcitTypeAnnotation::Any);
    if a_is_any != b_is_any {
      self.emit_expr(&args[0])?;
      let a_loc = self.alloc_local(lhs_ty);
      self.emit(Instruction::LocalSet(a_loc));
      self.emit_expr(&args[1])?;
      let b_loc = self.alloc_local(rhs_ty);
      self.emit(Instruction::LocalSet(b_loc));

      let (any_loc, any_borrowed, concrete_loc, concrete_borrowed, concrete_ty, concrete_vt, concrete_own) = if a_is_any {
        (a_loc, args[0].borrowed, b_loc, args[1].borrowed, eff_b.as_ref(), rhs_ty, b_own)
      } else {
        (b_loc, args[1].borrowed, a_loc, args[0].borrowed, eff_a.as_ref(), lhs_ty, a_own)
      };

      let eq_res = self.alloc_local(ValType::I32);
      if let Some(expected_tag) = self.registry.lookup_any_type_id(concrete_ty, "") {
        self.emit(Instruction::LocalGet(any_loc));
        self.emit(Instruction::I32Load(mem_i32(8)));
        self.emit(Instruction::I32Const(expected_tag));
        self.emit(Instruction::I32Eq);
        self.emit(Instruction::If(BlockType::Result(ValType::I32)));
        self.block_depth += 1;
        let unboxed = self.alloc_local(concrete_vt);
        self.emit(Instruction::LocalGet(any_loc));
        self.emit_load_slot(16, concrete_vt);
        self.emit(Instruction::LocalSet(unboxed));
        self.emit_borrowed_equals(concrete_ty, unboxed, concrete_loc, 0)?;
        self.emit(Instruction::Else);
        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::End);
        self.block_depth -= 1;
      } else {
        self.emit(Instruction::I32Const(0));
      }
      self.emit(Instruction::LocalSet(eq_res));

      if !any_borrowed {
        self.emit(Instruction::LocalGet(any_loc));
        self.emit(Instruction::Call(FN_RC_DROP));
      }
      if concrete_own.is_heap_managed() && concrete_vt == ValType::I32 && !concrete_borrowed {
        self.emit(Instruction::LocalGet(concrete_loc));
        self.emit(Instruction::Call(FN_RC_DROP));
      }
      self.emit(Instruction::LocalGet(eq_res));
      return Ok(());
    }

    let scalar_family = |t: &CalcitTypeAnnotation| -> Option<u8> {
      match t {
        CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_) => Some(1),
        CalcitTypeAnnotation::Bool => Some(2),
        CalcitTypeAnnotation::Tag => Some(3),
        CalcitTypeAnnotation::Nil => Some(4),
        CalcitTypeAnnotation::Unit => Some(5),
        CalcitTypeAnnotation::StructDef(_) => Some(6),
        CalcitTypeAnnotation::Custom(c) if matches!(c.as_ref(), calcit_core::Calcit::Tag(t) if t.ref_str() == "struct-def") => Some(6),
        CalcitTypeAnnotation::EnumDef(_) => Some(7),
        CalcitTypeAnnotation::Custom(c) if matches!(c.as_ref(), calcit_core::Calcit::Tag(t) if t.ref_str() == "enum-def") => Some(7),
        _ => None,
      }
    };

    if lhs_ty != rhs_ty
      || a_own.is_scalar() != b_own.is_scalar()
      || (a_own.is_scalar()
        && b_own.is_scalar()
        && !matches!(eff_a.as_ref(), CalcitTypeAnnotation::Never)
        && !matches!(eff_b.as_ref(), CalcitTypeAnnotation::Never)
        && scalar_family(eff_a.as_ref()) != scalar_family(eff_b.as_ref()))
    {
      self.emit_expr(&args[0])?;
      if a_own.is_heap_managed() && lhs_ty == ValType::I32 && !args[0].borrowed {
        self.emit(Instruction::Call(FN_RC_DROP));
      } else {
        self.emit(Instruction::Drop);
      }
      self.emit_expr(&args[1])?;
      if b_own.is_heap_managed() && rhs_ty == ValType::I32 && !args[1].borrowed {
        self.emit(Instruction::Call(FN_RC_DROP));
      } else {
        self.emit(Instruction::Drop);
      }
      self.emit(Instruction::I32Const(0));
      return Ok(());
    }

    if a_own.is_scalar() && b_own.is_scalar() {
      match lhs_ty {
        ValType::F64 => {
          if let Some(kind) = self.common_native_cmp_kind(&args[..2]) {
            self.emit_native_numeric_expr(&args[0], kind)?;
            let a = self.alloc_local(kind.val_type());
            self.emit(Instruction::LocalSet(a));
            self.emit_native_numeric_expr(&args[1], kind)?;
            let b = self.alloc_local(kind.val_type());
            self.emit(Instruction::LocalSet(b));
            match kind {
              NativeNumericKind::I32S | NativeNumericKind::I32U => {
                self.emit(Instruction::LocalGet(a));
                self.emit(Instruction::LocalGet(b));
                self.emit(Instruction::I32Eq);
              }
              NativeNumericKind::I64S | NativeNumericKind::I64U => {
                self.emit(Instruction::LocalGet(a));
                self.emit(Instruction::LocalGet(b));
                self.emit(Instruction::I64Eq);
              }
              NativeNumericKind::F32 => self.emit_f32_eq_locals(a, b),
            }
          } else {
            self.emit_expr(&args[0])?;
            let a = self.alloc_local(ValType::F64);
            self.emit(Instruction::LocalSet(a));
            self.emit_expr(&args[1])?;
            let b = self.alloc_local(ValType::F64);
            self.emit(Instruction::LocalSet(b));
            self.emit_f64_eq_locals(a, b);
          }
        }
        ValType::I32 => {
          self.emit_expr(&args[0])?;
          self.emit_expr(&args[1])?;
          self.emit(Instruction::I32Eq);
        }
        _ => unreachable!(),
      }
      return Ok(());
    }

    self.emit_expr(&args[0])?;
    let a = self.alloc_local(lhs_ty);
    self.emit(Instruction::LocalSet(a));

    self.emit_expr(&args[1])?;
    let b = self.alloc_local(rhs_ty);
    self.emit(Instruction::LocalSet(b));

    if matches!(eff_a.as_ref(), CalcitTypeAnnotation::Dynamic) || matches!(eff_b.as_ref(), CalcitTypeAnnotation::Dynamic) {
      self.emit(Instruction::LocalGet(a));
      self.emit(Instruction::LocalGet(b));
      self.emit(Instruction::Call(FN_DISPATCH_EQ_BORROW));
    } else {
      let merged_ty = merge_type_evidence(&eff_a, &eff_b);
      self.emit_borrowed_equals(merged_ty.as_ref(), a, b, 0)?;
    }
    let eq_res = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(eq_res));

    if a_own.is_heap_managed() && !args[0].borrowed {
      self.emit(Instruction::LocalGet(a));
      self.emit(Instruction::Call(FN_RC_DROP));
    }
    if b_own.is_heap_managed() && !args[1].borrowed {
      self.emit(Instruction::LocalGet(b));
      self.emit(Instruction::Call(FN_RC_DROP));
    }
    self.emit(Instruction::LocalGet(eq_res));
    Ok(())
  }

  pub(super) fn emit_any_type_predicate(
    &mut self,
    arg: &PerceusExpr,
    expected_ty: &CalcitTypeAnnotation,
  ) -> Result<(), PerceusCodegenError> {
    let eff = self.effective_type(arg);
    let ptr = self.alloc_local(ValType::I32);
    let res = self.alloc_local(ValType::I32);
    self.emit_expr(arg)?;
    self.emit(Instruction::LocalSet(ptr));
    if let Some(expected_id) = self.registry.lookup_any_type_id(expected_ty, "") {
      self.emit(Instruction::LocalGet(ptr));
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::I32Ne);
      self.emit(Instruction::If(BlockType::Result(ValType::I32)));
      self.block_depth += 1;
      self.emit(Instruction::LocalGet(ptr));
      self.emit(Instruction::I32Load(mem_i32(4)));
      self.emit(Instruction::I32Const(0xFFFF));
      self.emit(Instruction::I32And);
      self.emit(Instruction::I32Const(DESC_ANY));
      self.emit(Instruction::I32Eq);
      self.emit(Instruction::LocalGet(ptr));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::I32Const(expected_id));
      self.emit(Instruction::I32Eq);
      self.emit(Instruction::I32And);
      self.emit(Instruction::Else);
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::End);
      self.block_depth -= 1;
      self.emit(Instruction::LocalSet(res));
    } else {
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::LocalSet(res));
    }
    if !arg.borrowed && effective_ownership(arg.ownership, eff.as_ref()).is_heap_managed() {
      self.emit(Instruction::LocalGet(ptr));
      self.emit(Instruction::Call(FN_RC_DROP));
    }
    self.emit(Instruction::LocalGet(res));
    Ok(())
  }

  pub(super) fn emit_union_descriptor_predicate(&mut self, arg: &PerceusExpr, expected_desc: i32) -> Result<(), PerceusCodegenError> {
    let eff = self.effective_type(arg);
    let is_heap = effective_ownership(arg.ownership, eff.as_ref()).is_heap_managed() && wasm_val_type(eff.as_ref()) == ValType::I32;
    self.emit_expr(arg)?;
    let ptr = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalTee(ptr));
    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    self.block_depth += 1;
    self.emit(Instruction::LocalGet(ptr));
    self.emit(Instruction::I32Load(mem_i32(4)));
    self.emit(Instruction::I32Const(0xFFFF));
    self.emit(Instruction::I32And);
    self.emit(Instruction::I32Const(expected_desc));
    self.emit(Instruction::I32Eq);
    self.emit(Instruction::Else);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::End);
    self.block_depth -= 1;
    if is_heap {
      let res = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalSet(res));
      self.emit(Instruction::LocalGet(ptr));
      self.emit(Instruction::Call(FN_RC_DROP));
      self.emit(Instruction::LocalGet(res));
    }
    Ok(())
  }

  pub(super) fn emit_static_type_predicate(&mut self, arg: &PerceusExpr, matches_kind: bool) -> Result<(), PerceusCodegenError> {
    let eff = self.effective_type(arg);
    self.emit_expr(arg)?;
    if effective_ownership(arg.ownership, eff.as_ref()).is_heap_managed() && wasm_val_type(eff.as_ref()) == ValType::I32 {
      self.emit(Instruction::Call(FN_RC_DROP));
    } else {
      self.emit(Instruction::Drop);
    }
    self.emit(Instruction::I32Const(i32::from(matches_kind)));
    Ok(())
  }

  pub(super) fn emit_any_box(&mut self, value: &PerceusExpr, precomputed_key: &str) -> Result<(), PerceusCodegenError> {
    let val_eff = self.effective_type(value);
    let val_eff = unwrap_schema_alias(val_eff.as_ref()).unwrap_or(val_eff);
    reject_colliding_scalar_union_box(self.owner, val_eff.as_ref(), precomputed_key)?;
    let type_tag_id = self
      .registry
      .lookup_any_type_id(val_eff.as_ref(), precomputed_key)
      .ok_or_else(|| PerceusCodegenError::new(self.owner, format!("cannot assign deterministic `Any` type tag for `{val_eff:?}`")))?;
    let val_ty = wasm_val_type(val_eff.as_ref());
    let is_heap = classify_ownership(val_eff.as_ref()).is_heap_managed() && val_ty == ValType::I32;

    self.emit_expr(value)?;
    let val_tmp = self.alloc_local(val_ty);
    self.emit(Instruction::LocalSet(val_tmp));

    let ptr = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(BOXED_EXISTENTIAL_BYTES));
    self.emit(Instruction::Call(FN_ALLOC));
    self.emit(Instruction::LocalTee(ptr));
    self.emit(Instruction::I32Const(ANY_KIND_AND_SIZE));
    self.emit(Instruction::I32Store(mem_i32(4)));

    self.emit(Instruction::LocalGet(ptr));
    self.emit(Instruction::I32Const(type_tag_id));
    self.emit(Instruction::I32Store(mem_i32(8)));

    self.emit(Instruction::LocalGet(ptr));
    self.emit(Instruction::I32Const(i32::from(is_heap)));
    self.emit(Instruction::I32Store(mem_i32(12)));

    self.emit(Instruction::LocalGet(ptr));
    self.emit(Instruction::LocalGet(val_tmp));
    self.emit_store_slot(16, val_ty);

    self.emit(Instruction::LocalGet(ptr));
    Ok(())
  }

  pub(super) fn emit_any_downcast(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    boxed: &PerceusExpr,
    target_ty: &CalcitTypeAnnotation,
    precomputed_key: &str,
  ) -> Result<(), PerceusCodegenError> {
    let norm_target = unwrap_schema_alias(target_ty).unwrap_or_else(|| Arc::new(target_ty.clone()));
    let expected_tag_id = self
      .registry
      .lookup_any_type_id(norm_target.as_ref(), precomputed_key)
      .ok_or_else(|| {
        PerceusCodegenError::new(
          self.owner,
          format!("cannot assign deterministic `Any` downcast type tag for `{norm_target:?}`"),
        )
      })?;
    let target_val_ty = wasm_val_type(norm_target.as_ref());
    let target_is_heap = classify_ownership(norm_target.as_ref()).is_heap_managed() && target_val_ty == ValType::I32;

    let fallback_opt = CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/Option"), Arc::new(vec![norm_target]));
    let opt_ty = if expr_ty.is_option_type() && !contains_incomplete_type_slot(expr_ty) {
      expr_ty
    } else {
      &fallback_opt
    };
    let opt_layout = self.resolve_enum_layout(None, opt_ty, None)?;
    let some_idx = opt_layout
      .resolve_variant_index(&EdnTag::new("some"), Some(0))
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "Option layout missing `:some` variant"))?;
    let none_idx = opt_layout
      .resolve_variant_index(&EdnTag::new("none"), Some(1))
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "Option layout missing `:none` variant"))?;

    self.emit_expr(boxed)?;
    let box_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalTee(box_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::I32Const(expected_tag_id));
    self.emit(Instruction::I32Eq);
    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    self.block_depth += 1;
    {
      let payload_tmp = self.alloc_local(target_val_ty);
      self.emit(Instruction::LocalGet(box_tmp));
      self.emit_load_slot(16, target_val_ty);
      self.emit(Instruction::LocalSet(payload_tmp));
      if target_is_heap {
        self.emit(Instruction::LocalGet(payload_tmp));
        self.emit(Instruction::Call(FN_RC_DUP));
      }
      self.emit(Instruction::LocalGet(box_tmp));
      self.emit(Instruction::Call(FN_RC_DROP));

      let opt_ptr = self.alloc_local(ValType::I32);
      self.emit(Instruction::I32Const(opt_layout.total_bytes));
      self.emit(Instruction::Call(FN_ALLOC));
      self.emit(Instruction::LocalTee(opt_ptr));
      self.emit(Instruction::I32Const(opt_layout.kind_and_size));
      self.emit(Instruction::I32Store(mem_i32(4)));

      self.emit(Instruction::LocalGet(opt_ptr));
      self.emit(Instruction::I32Const(some_idx as i32));
      self.emit(Instruction::I32Store(mem_i32(8)));

      self.emit(Instruction::LocalGet(opt_ptr));
      self.emit(Instruction::LocalGet(payload_tmp));
      self.emit_store_slot(EnumLayout::payload_offset(0), target_val_ty);

      self.emit(Instruction::LocalGet(opt_ptr));
    }
    self.emit(Instruction::Else);
    {
      self.emit(Instruction::LocalGet(box_tmp));
      self.emit(Instruction::Call(FN_RC_DROP));

      let opt_ptr = self.alloc_local(ValType::I32);
      self.emit(Instruction::I32Const(opt_layout.total_bytes));
      self.emit(Instruction::Call(FN_ALLOC));
      self.emit(Instruction::LocalTee(opt_ptr));
      self.emit(Instruction::I32Const(opt_layout.kind_and_size));
      self.emit(Instruction::I32Store(mem_i32(4)));

      self.emit(Instruction::LocalGet(opt_ptr));
      self.emit(Instruction::I32Const(none_idx as i32));
      self.emit(Instruction::I32Store(mem_i32(8)));

      self.emit(Instruction::LocalGet(opt_ptr));
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;
    Ok(())
  }

  pub(super) fn emit_dyn_box(&mut self, value: &PerceusExpr, trait_def: &Arc<CalcitTrait>) -> Result<(), PerceusCodegenError> {
    let val_eff = self.effective_type(value);
    if let CalcitTypeAnnotation::DynTrait(inner_trait) = val_eff.as_ref()
      && self.registry.trait_canonical_key(inner_trait) == self.registry.trait_canonical_key(trait_def)
    {
      return self.emit_expr(value);
    }
    let vtable_id = self.registry.lookup_dyn_vtable_id(trait_def, val_eff.as_ref()).ok_or_else(|| {
      PerceusCodegenError::new(
        self.owner,
        format!(
          "cannot resolve `dyn {}` vtable for concrete type `{val_eff:?}`",
          self.registry.trait_canonical_key(trait_def)
        ),
      )
    })?;
    let val_ty = wasm_val_type(val_eff.as_ref());
    let inner_is_heap = classify_ownership(val_eff.as_ref()).is_heap_managed() && val_ty == ValType::I32;

    self.emit_expr(value)?;
    let val_tmp = self.alloc_local(val_ty);
    self.emit(Instruction::LocalSet(val_tmp));

    let ptr = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(BOXED_EXISTENTIAL_BYTES));
    self.emit(Instruction::Call(FN_ALLOC));
    self.emit(Instruction::LocalTee(ptr));
    self.emit(Instruction::I32Const(DYN_TRAIT_KIND_AND_SIZE));
    self.emit(Instruction::I32Store(mem_i32(4)));

    self.emit(Instruction::LocalGet(ptr));
    self.emit(Instruction::I32Const(vtable_id as i32));
    self.emit(Instruction::I32Store(mem_i32(8)));

    self.emit(Instruction::LocalGet(ptr));
    self.emit(Instruction::I32Const(i32::from(inner_is_heap)));
    self.emit(Instruction::I32Store(mem_i32(12)));

    self.emit(Instruction::LocalGet(ptr));
    self.emit(Instruction::LocalGet(val_tmp));
    self.emit_store_slot(16, val_ty);

    self.emit(Instruction::LocalGet(ptr));
    Ok(())
  }

  pub(super) fn emit_ref_new(&mut self, expr_ty: &CalcitTypeAnnotation, args: &[PerceusExpr]) -> Result<(), PerceusCodegenError> {
    self.expect_arity("ref", args, 1)?;
    let arg_eff = self.effective_type(&args[0]);
    let payload_ty = extract_ref_payload_type(expr_ty)
      .map(|rt| merge_type_evidence(&rt, &arg_eff))
      .unwrap_or(arg_eff);
    let val_ty = wasm_val_type(payload_ty.as_ref());
    let is_heap = classify_ownership(payload_ty.as_ref()).is_heap_managed() && val_ty == ValType::I32;
    let desc_id = if is_heap { DESC_REF_HEAP } else { DESC_REF_SCALAR };
    let kind_and_size = (MIN_ALLOC_BYTES << 16) | (desc_id & 0xFFFF);

    self.emit_expr(&args[0])?;
    let val_tmp = self.alloc_local(val_ty);
    self.emit(Instruction::LocalSet(val_tmp));

    let ptr = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(MIN_ALLOC_BYTES));
    self.emit(Instruction::Call(FN_ALLOC));
    self.emit(Instruction::LocalTee(ptr));
    self.emit(Instruction::I32Const(kind_and_size));
    self.emit(Instruction::I32Store(mem_i32(4)));

    self.emit(Instruction::LocalGet(ptr));
    self.emit(Instruction::LocalGet(val_tmp));
    self.emit_store_slot(8, val_ty);

    self.emit(Instruction::LocalGet(ptr));
    Ok(())
  }

  pub(super) fn emit_ref_deref(&mut self, expr_ty: &CalcitTypeAnnotation, target: &PerceusExpr) -> Result<(), PerceusCodegenError> {
    let target_eff = self.effective_type(target);
    let payload_ty = extract_ref_payload_type(target_eff.as_ref())
      .map(|rt| merge_type_evidence(&Arc::new(expr_ty.clone()), &rt))
      .unwrap_or_else(|| Arc::new(expr_ty.clone()));
    let val_ty = wasm_val_type(payload_ty.as_ref());
    let is_heap = classify_ownership(payload_ty.as_ref()).is_heap_managed() && val_ty == ValType::I32;

    self.emit_expr(target)?;
    let ref_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalTee(ref_tmp));
    self.emit_load_slot(8, val_ty);
    let val_tmp = self.alloc_local(val_ty);
    self.emit(Instruction::LocalSet(val_tmp));

    if is_heap {
      self.emit(Instruction::LocalGet(val_tmp));
      self.emit(Instruction::Call(FN_RC_DUP));
    }
    self.emit(Instruction::LocalGet(ref_tmp));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(val_tmp));
    Ok(())
  }

  pub(super) fn emit_reset_ref_parts(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    target: &PerceusExpr,
    value: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let target_eff = self.effective_type(target);
    let val_eff = self.effective_type(value);
    let mut payload_ty = merge_type_evidence(&Arc::new(expr_ty.clone()), &val_eff);
    if let Some(rt) = extract_ref_payload_type(target_eff.as_ref()) {
      payload_ty = merge_type_evidence(&payload_ty, &rt);
    }
    let val_ty = wasm_val_type(payload_ty.as_ref());
    let is_heap = classify_ownership(payload_ty.as_ref()).is_heap_managed() && val_ty == ValType::I32;

    self.emit_expr(target)?;
    let ref_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(ref_tmp));

    self.emit_expr(value)?;
    let val_tmp = self.alloc_local(val_ty);
    self.emit(Instruction::LocalSet(val_tmp));

    if is_heap {
      let old_tmp = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(ref_tmp));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::LocalSet(old_tmp));

      self.emit(Instruction::LocalGet(ref_tmp));
      self.emit(Instruction::LocalGet(val_tmp));
      self.emit(Instruction::I32Store(mem_i32(8)));

      self.emit(Instruction::LocalGet(val_tmp));
      self.emit(Instruction::Call(FN_RC_DUP));
      self.emit(Instruction::LocalGet(old_tmp));
      self.emit(Instruction::Call(FN_RC_DROP));
    } else {
      self.emit(Instruction::LocalGet(ref_tmp));
      self.emit(Instruction::LocalGet(val_tmp));
      self.emit_store_slot(8, val_ty);
    }

    self.emit(Instruction::LocalGet(ref_tmp));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(val_tmp));
    Ok(())
  }

  pub(super) fn emit_ref_swap(&mut self, expr_ty: &CalcitTypeAnnotation, args: &[PerceusExpr]) -> Result<(), PerceusCodegenError> {
    if args.len() < 2 {
      return Err(PerceusCodegenError::new(
        self.owner,
        format!("`swap!` expects at least 2 arguments, got {}", args.len()),
      ));
    }
    let target_eff = self.effective_type(&args[0]);
    let fn_eff = self.effective_type(&args[1]);
    let fn_sig = fn_eff.resolve_to_fn();
    let mut payload_ty = Arc::new(expr_ty.clone());
    if let Some(rt) = extract_ref_payload_type(target_eff.as_ref()) {
      payload_ty = merge_type_evidence(&payload_ty, &rt);
    }
    if let Some(sig) = &fn_sig {
      payload_ty = merge_type_evidence(&payload_ty, &sig.return_type);
      if let Some(p0) = sig.arg_types.first() {
        payload_ty = merge_type_evidence(&payload_ty, p0);
      }
    }
    let val_ty = wasm_val_type(payload_ty.as_ref());
    let is_heap = classify_ownership(payload_ty.as_ref()).is_heap_managed() && val_ty == ValType::I32;

    self.emit_expr(&args[0])?;
    let ref_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(ref_tmp));

    self.emit_expr(&args[1])?;
    let fn_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(fn_tmp));

    let mut extra_tmps: Vec<(u32, ValType)> = Vec::with_capacity(args.len() - 2);
    for (i, extra) in args[2..].iter().enumerate() {
      let extra_eff = self.effective_type(extra);
      let merged = if let Some(sig) = &fn_sig
        && let Some(pt) = sig.arg_types.get(1 + i)
      {
        merge_type_evidence(pt, &extra_eff)
      } else {
        extra_eff
      };
      let v_ty = wasm_val_type(merged.as_ref());
      self.emit_expr(extra)?;
      let tmp = self.alloc_local(v_ty);
      self.emit(Instruction::LocalSet(tmp));
      extra_tmps.push((tmp, v_ty));
    }

    let cur_tmp = self.alloc_local(val_ty);
    self.emit(Instruction::LocalGet(ref_tmp));
    self.emit_load_slot(8, val_ty);
    self.emit(Instruction::LocalSet(cur_tmp));
    if is_heap {
      self.emit(Instruction::LocalGet(cur_tmp));
      self.emit(Instruction::Call(FN_RC_DUP));
    }

    let mut sig_params = Vec::with_capacity(2 + extra_tmps.len());
    sig_params.push(ValType::I32);
    sig_params.push(val_ty);
    for &(_, v_ty) in &extra_tmps {
      sig_params.push(v_ty);
    }
    let sig_idx = self.intern_sig(sig_params, vec![val_ty]);

    self.emit(Instruction::LocalGet(fn_tmp));
    self.emit(Instruction::LocalGet(cur_tmp));
    for &(tmp, _) in &extra_tmps {
      self.emit(Instruction::LocalGet(tmp));
    }
    self.emit(Instruction::LocalGet(fn_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::CallIndirect {
      type_index: sig_idx,
      table_index: 0,
    });
    let new_tmp = self.alloc_local(val_ty);
    self.emit(Instruction::LocalSet(new_tmp));

    if is_heap {
      let old_now = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(ref_tmp));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::LocalSet(old_now));

      self.emit(Instruction::LocalGet(ref_tmp));
      self.emit(Instruction::LocalGet(new_tmp));
      self.emit(Instruction::I32Store(mem_i32(8)));

      self.emit(Instruction::LocalGet(new_tmp));
      self.emit(Instruction::Call(FN_RC_DUP));
      self.emit(Instruction::LocalGet(old_now));
      self.emit(Instruction::Call(FN_RC_DROP));
    } else {
      self.emit(Instruction::LocalGet(ref_tmp));
      self.emit(Instruction::LocalGet(new_tmp));
      self.emit_store_slot(8, val_ty);
    }

    self.emit(Instruction::LocalGet(ref_tmp));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(new_tmp));
    Ok(())
  }

  pub(super) fn emit_option_ok_or(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    opt_expr: &PerceusExpr,
    err_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let opt_eff = self.effective_type(opt_expr);
    let ok_ty = extract_applied_type_args(opt_eff.as_ref())
      .into_iter()
      .next()
      .or_else(|| extract_applied_type_args(expr_ty).into_iter().next())
      .unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Never));
    let err_ty = self.effective_type(err_expr);
    let res_ty = CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/Result"), Arc::new(vec![ok_ty.clone(), err_ty.clone()]));
    let opt_layout = self
      .registry
      .lookup_enum_spec(None, opt_eff.as_ref(), None)
      .ok_or_else(|| PerceusCodegenError::new(self.owner, format!("missing Option layout for `{opt_eff:?}`")))?
      .clone();
    let res_layout = self
      .registry
      .lookup_enum_spec(None, expr_ty, None)
      .or_else(|| self.registry.lookup_enum_spec(None, &res_ty, None))
      .ok_or_else(|| PerceusCodegenError::new(self.owner, format!("missing Result layout for `{res_ty:?}`")))?
      .clone();
    let some_idx = opt_layout.resolve_variant_index(&EdnTag::new("some"), None).unwrap_or(0) as i32;
    let ok_idx = res_layout.resolve_variant_index(&EdnTag::new("ok"), None).unwrap_or(0) as i32;
    let err_idx = res_layout.resolve_variant_index(&EdnTag::new("err"), None).unwrap_or(1) as i32;
    let ok_vt = wasm_val_type(ok_ty.as_ref());
    let ok_heap = classify_ownership(ok_ty.as_ref()).is_heap_managed() && ok_vt == ValType::I32;
    let err_vt = wasm_val_type(err_ty.as_ref());
    let err_heap = classify_ownership(err_ty.as_ref()).is_heap_managed() && err_vt == ValType::I32;

    self.emit_expr(opt_expr)?;
    let opt_loc = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(opt_loc));
    self.emit_expr(err_expr)?;
    let err_loc = self.alloc_local(err_vt);
    self.emit(Instruction::LocalSet(err_loc));

    self.emit(Instruction::LocalGet(opt_loc));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::I32Const(some_idx));
    self.emit(Instruction::I32Eq);
    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    self.block_depth += 1;
    {
      let ok_loc = self.alloc_local(ok_vt);
      let res_ptr = self.alloc_local(ValType::I32);
      if !matches!(ok_ty.as_ref(), CalcitTypeAnnotation::Never) {
        self.emit(Instruction::LocalGet(opt_loc));
        match ok_vt {
          ValType::F64 => self.emit(Instruction::F64Load(mem_f64(16))),
          _ => self.emit(Instruction::I32Load(mem_i32(16))),
        }
        self.emit(Instruction::LocalSet(ok_loc));
        if ok_heap {
          self.emit(Instruction::LocalGet(ok_loc));
          self.emit(Instruction::Call(FN_RC_DUP));
        }
      }
      self.emit(Instruction::LocalGet(opt_loc));
      self.emit(Instruction::Call(FN_RC_DROP));
      if err_heap {
        self.emit(Instruction::LocalGet(err_loc));
        self.emit(Instruction::Call(FN_RC_DROP));
      }
      self.emit(Instruction::I32Const(res_layout.total_bytes));
      self.emit(Instruction::Call(FN_ALLOC));
      self.emit(Instruction::LocalTee(res_ptr));
      self.emit(Instruction::I32Const(res_layout.kind_and_size));
      self.emit(Instruction::I32Store(mem_i32(4)));
      self.emit(Instruction::LocalGet(res_ptr));
      self.emit(Instruction::I32Const(ok_idx));
      self.emit(Instruction::I32Store(mem_i32(8)));
      if !matches!(ok_ty.as_ref(), CalcitTypeAnnotation::Never) {
        self.emit(Instruction::LocalGet(res_ptr));
        self.emit(Instruction::LocalGet(ok_loc));
        match ok_vt {
          ValType::F64 => self.emit(Instruction::F64Store(mem_f64(16))),
          _ => self.emit(Instruction::I32Store(mem_i32(16))),
        }
      }
      self.emit(Instruction::LocalGet(res_ptr));
    }
    self.emit(Instruction::Else);
    {
      let res_ptr = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(opt_loc));
      self.emit(Instruction::Call(FN_RC_DROP));
      self.emit(Instruction::I32Const(res_layout.total_bytes));
      self.emit(Instruction::Call(FN_ALLOC));
      self.emit(Instruction::LocalTee(res_ptr));
      self.emit(Instruction::I32Const(res_layout.kind_and_size));
      self.emit(Instruction::I32Store(mem_i32(4)));
      self.emit(Instruction::LocalGet(res_ptr));
      self.emit(Instruction::I32Const(err_idx));
      self.emit(Instruction::I32Store(mem_i32(8)));
      if !matches!(err_ty.as_ref(), CalcitTypeAnnotation::Never) {
        self.emit(Instruction::LocalGet(res_ptr));
        self.emit(Instruction::LocalGet(err_loc));
        match err_vt {
          ValType::F64 => self.emit(Instruction::F64Store(mem_f64(16))),
          _ => self.emit(Instruction::I32Store(mem_i32(16))),
        }
      }
      self.emit(Instruction::LocalGet(res_ptr));
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;
    Ok(())
  }

  pub(super) fn emit_anon_enum_construct(
    &mut self,
    variant: &EdnTag,
    payloads: &[PerceusExpr],
    reuse_ptr_local: Option<u32>,
  ) -> Result<(), PerceusCodegenError> {
    let tag_id = self.registry.tag_ids.get(variant.ref_str()).copied().unwrap_or(0);
    let mut evaluated = Vec::with_capacity(payloads.len());
    for p in payloads {
      let p_eff = self.effective_type(p);
      let v_ty = wasm_val_type(p_eff.as_ref());
      let is_heap = effective_ownership(p.ownership, p_eff.as_ref()).is_heap_managed() && v_ty == ValType::I32;
      let any_tag = self.registry.lookup_any_type_id(p_eff.as_ref(), "").unwrap_or(0);
      self.emit_expr(p)?;
      let tmp = self.alloc_local(v_ty);
      self.emit(Instruction::LocalSet(tmp));
      evaluated.push((tmp, v_ty, is_heap, any_tag));
    }

    let arity = evaluated.len() as i32;
    let total_bytes = (16 + arity * 16).max(MIN_ALLOC_BYTES);
    let size_tag = compute_header_size_tag(total_bytes);
    let kind_and_size = (size_tag << 16) | (DESC_ANON_ENUM & 0xFFFF);

    let ptr = self.alloc_local(ValType::I32);
    if let Some(reuse_local) = reuse_ptr_local {
      self.emit(Instruction::LocalGet(reuse_local));
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      self.emit(Instruction::LocalGet(reuse_local));
      self.emit(Instruction::Call(FN_RC_DROP_CHILDREN));
      self.emit(Instruction::End);
      self.block_depth -= 1;

      self.emit(Instruction::LocalGet(reuse_local));
      self.emit(Instruction::I32Const(total_bytes));
      self.emit(Instruction::Call(FN_ALLOC_REUSE));
    } else {
      self.emit(Instruction::I32Const(total_bytes));
      self.emit(Instruction::Call(FN_ALLOC));
    }
    self.emit(Instruction::LocalTee(ptr));
    self.emit(Instruction::I32Const(kind_and_size));
    self.emit(Instruction::I32Store(mem_i32(4)));

    self.emit(Instruction::LocalGet(ptr));
    self.emit(Instruction::I32Const(tag_id));
    self.emit(Instruction::I32Store(mem_i32(8)));

    self.emit(Instruction::LocalGet(ptr));
    self.emit(Instruction::I32Const(arity));
    self.emit(Instruction::I32Store(mem_i32(12)));

    for (j, (tmp, v_ty, is_heap, any_tag)) in evaluated.into_iter().enumerate() {
      let base = 16 + (j as u64) * 16;
      self.emit(Instruction::LocalGet(ptr));
      self.emit(Instruction::I32Const(any_tag));
      self.emit(Instruction::I32Store(mem_i32(base)));

      self.emit(Instruction::LocalGet(ptr));
      self.emit(Instruction::I32Const(i32::from(is_heap)));
      self.emit(Instruction::I32Store(mem_i32(base + 4)));

      self.emit(Instruction::LocalGet(ptr));
      self.emit(Instruction::LocalGet(tmp));
      self.emit_store_slot(base + 8, v_ty);
    }

    self.emit(Instruction::LocalGet(ptr));
    Ok(())
  }

  pub(super) fn emit_anon_enum_match(
    &mut self,
    expr_eff: &CalcitTypeAnnotation,
    scrutinee: &PerceusExpr,
    enum_def: Option<&Arc<CalcitEnumDef>>,
    arms: &[calcit_core::perceus_rc::PerceusMatchArm],
  ) -> Result<(), PerceusCodegenError> {
    let scrut_eff = self.effective_type(scrutinee);
    self.emit_expr(scrutinee)?;
    let scrut_ptr = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalTee(scrut_ptr));
    self.emit(Instruction::I32Load(mem_i32(8)));
    let tag_local = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(tag_local));

    let arity_local = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(scrut_ptr));
    self.emit(Instruction::I32Load(mem_i32(12)));
    self.emit(Instruction::LocalSet(arity_local));

    let res_ty = wasm_val_type(expr_eff);
    let mut open_ifs = 0usize;
    let mut saw_wildcard = false;

    for arm in arms {
      match &arm.pattern {
        PerceusMatchPattern::Variant {
          tag,
          variant_index,
          bindings,
        } => {
          let expected_tag_id = self.registry.tag_ids.get(tag.ref_str()).copied().unwrap_or(-1);
          self.emit(Instruction::LocalGet(tag_local));
          self.emit(Instruction::I32Const(expected_tag_id));
          self.emit(Instruction::I32Eq);
          self.emit(Instruction::LocalGet(arity_local));
          self.emit(Instruction::I32Const(bindings.len() as i32));
          self.emit(Instruction::I32Eq);
          self.emit(Instruction::I32And);
          self.emit(Instruction::If(BlockType::Result(res_ty)));
          self.block_depth += 1;
          open_ifs += 1;

          let mut bound_locals = Vec::with_capacity(bindings.len());
          for (j, binding) in bindings.iter().enumerate() {
            let b_eff = resolve_enum_variant_payload_type(enum_def, scrut_eff.as_ref(), tag, *variant_index, j)
              .map(|inst| merge_type_evidence(&binding.ty, &inst))
              .unwrap_or_else(|| binding.ty.clone());
            let p_ty = wasm_val_type(b_eff.as_ref());
            let b_is_heap = effective_ownership(binding.ownership, b_eff.as_ref()).is_heap_managed() && p_ty == ValType::I32;
            let local_key = binding.local();
            let b_wasm = self.bind_local_typed(local_key.clone(), p_ty, b_eff);
            let slot_base = 16 + (j as u64) * 16;
            self.emit(Instruction::LocalGet(scrut_ptr));
            self.emit_load_slot(slot_base + 8, p_ty);
            self.emit(Instruction::LocalSet(b_wasm));
            if b_is_heap {
              self.emit(Instruction::LocalGet(b_wasm));
              self.emit(Instruction::Call(FN_RC_DUP));
            }
            bound_locals.push(local_key);
          }

          let arm_res = self.emit_expr(&arm.body);
          for local_key in &bound_locals {
            self.unbind_local(local_key);
          }
          arm_res?;
          self.emit(Instruction::Else);
        }
        PerceusMatchPattern::Wildcard => {
          self.emit_expr(&arm.body)?;
          saw_wildcard = true;
          break;
        }
      }
    }

    if !saw_wildcard {
      self.emit(Instruction::Unreachable);
    }
    for _ in 0..open_ifs {
      self.emit(Instruction::End);
      self.block_depth -= 1;
    }
    if open_ifs > 0 && matches!(expr_eff, CalcitTypeAnnotation::Never) {
      self.emit(Instruction::Drop);
      self.emit(Instruction::Unreachable);
    }
    Ok(())
  }

  pub(super) fn emit_generic_compare(&mut self, a_expr: &PerceusExpr, b_expr: &PerceusExpr) -> Result<(), PerceusCodegenError> {
    let eff_a = self.effective_type(a_expr);
    let eff_b = self.effective_type(b_expr);
    let rank_of = |ty: &CalcitTypeAnnotation| -> Option<u8> {
      let norm = unwrap_schema_alias(ty);
      let t = norm.as_deref().unwrap_or(ty);
      match t {
        CalcitTypeAnnotation::Nil => Some(0),
        CalcitTypeAnnotation::Unit => Some(1),
        CalcitTypeAnnotation::Bool => Some(2),
        CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_) => Some(3),
        CalcitTypeAnnotation::Tag => Some(4),
        CalcitTypeAnnotation::String => Some(5),
        CalcitTypeAnnotation::Ref(_, _) => Some(6),
        CalcitTypeAnnotation::Enum(_, _) | CalcitTypeAnnotation::EnumValue(_) => Some(7),
        CalcitTypeAnnotation::Buffer => Some(8),
        CalcitTypeAnnotation::BufList => Some(9),
        CalcitTypeAnnotation::List(_) => Some(10),
        CalcitTypeAnnotation::Set(_) => Some(11),
        CalcitTypeAnnotation::Map(_, _) => Some(12),
        CalcitTypeAnnotation::Struct(_, _) | CalcitTypeAnnotation::StructValue(_) => Some(13),
        CalcitTypeAnnotation::Fn(_) | CalcitTypeAnnotation::DynFn => Some(14),
        _ => None,
      }
    };
    if let (Some(ra), Some(rb)) = (rank_of(eff_a.as_ref()), rank_of(eff_b.as_ref()))
      && ra != rb
    {
      for (arg, eff) in [(a_expr, &eff_a), (b_expr, &eff_b)] {
        self.emit_expr(arg)?;
        if effective_ownership(arg.ownership, eff.as_ref()).is_heap_managed() && wasm_val_type(eff.as_ref()) == ValType::I32 {
          self.emit(Instruction::Call(FN_RC_DROP));
        } else {
          self.emit(Instruction::Drop);
        }
      }
      self.emit(Instruction::F64Const(Ieee64::from(if ra < rb { -1.0 } else { 1.0 })));
      return Ok(());
    }
    if matches!(eff_a.as_ref(), CalcitTypeAnnotation::String) {
      return self.emit_str_compare(a_expr, b_expr);
    }
    if wasm_val_type(eff_a.as_ref()) == ValType::F64 {
      self.emit_expr(a_expr)?;
      let a = self.alloc_local(ValType::F64);
      self.emit(Instruction::LocalSet(a));
      self.emit_expr(b_expr)?;
      let b = self.alloc_local(ValType::F64);
      self.emit(Instruction::LocalSet(b));

      self.emit(Instruction::LocalGet(a));
      self.emit(Instruction::LocalGet(b));
      self.emit(Instruction::F64Lt);
      self.emit(Instruction::If(BlockType::Result(ValType::F64)));
      self.block_depth += 1;
      self.emit(Instruction::F64Const(Ieee64::from(-1.0)));
      self.emit(Instruction::Else);
      {
        self.emit(Instruction::LocalGet(a));
        self.emit(Instruction::LocalGet(b));
        self.emit(Instruction::F64Gt);
        self.emit(Instruction::If(BlockType::Result(ValType::F64)));
        self.block_depth += 1;
        self.emit(Instruction::F64Const(Ieee64::from(1.0)));
        self.emit(Instruction::Else);
        {
          // Order NaN last: NaN == NaN -> 0.0, NaN > non-NaN -> 1.0, non-NaN < NaN -> -1.0.
          self.emit(Instruction::LocalGet(a));
          self.emit(Instruction::LocalGet(a));
          self.emit(Instruction::F64Ne);
          self.emit(Instruction::If(BlockType::Result(ValType::F64)));
          self.block_depth += 1;
          {
            self.emit(Instruction::LocalGet(b));
            self.emit(Instruction::LocalGet(b));
            self.emit(Instruction::F64Ne);
            self.emit(Instruction::If(BlockType::Result(ValType::F64)));
            self.block_depth += 1;
            self.emit(Instruction::F64Const(Ieee64::from(0.0)));
            self.emit(Instruction::Else);
            self.emit(Instruction::F64Const(Ieee64::from(1.0)));
            self.emit(Instruction::End);
            self.block_depth -= 1;
          }
          self.emit(Instruction::Else);
          {
            self.emit(Instruction::LocalGet(b));
            self.emit(Instruction::LocalGet(b));
            self.emit(Instruction::F64Ne);
            self.emit(Instruction::If(BlockType::Result(ValType::F64)));
            self.block_depth += 1;
            self.emit(Instruction::F64Const(Ieee64::from(-1.0)));
            self.emit(Instruction::Else);
            self.emit(Instruction::F64Const(Ieee64::from(0.0)));
            self.emit(Instruction::End);
            self.block_depth -= 1;
          }
          self.emit(Instruction::End);
          self.block_depth -= 1;
        }
        self.emit(Instruction::End);
        self.block_depth -= 1;
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;
      return Ok(());
    }
    self.emit_expr(a_expr)?;
    let a = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(a));
    self.emit_expr(b_expr)?;
    let b = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(b));
    self.emit(Instruction::LocalGet(a));
    self.emit(Instruction::LocalGet(b));
    self.emit(Instruction::I32LtS);
    self.emit(Instruction::If(BlockType::Result(ValType::F64)));
    self.block_depth += 1;
    self.emit(Instruction::F64Const(Ieee64::from(-1.0)));
    self.emit(Instruction::Else);
    self.emit(Instruction::F64Const(Ieee64::from(1.0)));
    self.emit(Instruction::F64Const(Ieee64::from(0.0)));
    self.emit(Instruction::LocalGet(a));
    self.emit(Instruction::LocalGet(b));
    self.emit(Instruction::I32GtS);
    self.emit(Instruction::Select);
    self.emit(Instruction::End);
    self.block_depth -= 1;
    Ok(())
  }

  pub(super) fn emit_hash_proc(&mut self, arg: &PerceusExpr) -> Result<(), PerceusCodegenError> {
    let eff = self.effective_type(arg);
    let v_ty = wasm_val_type(eff.as_ref());
    let is_heap = effective_ownership(arg.ownership, eff.as_ref()).is_heap_managed() && v_ty == ValType::I32;
    self.emit_expr(arg)?;
    let tmp = self.alloc_local(v_ty);
    self.emit(Instruction::LocalSet(tmp));
    self.emit_borrowed_hash(eff.as_ref(), tmp, 0)?;
    let h_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(h_tmp));
    if is_heap {
      self.emit(Instruction::LocalGet(tmp));
      self.emit(Instruction::Call(FN_RC_DROP));
    }
    self.emit(Instruction::LocalGet(h_tmp));
    self.emit(Instruction::F64ConvertI32U);
    Ok(())
  }

  pub(super) fn emit_type_of(&mut self, arg: &PerceusExpr) -> Result<(), PerceusCodegenError> {
    let eff = self.effective_type(arg);
    let tag_name = match eff.as_ref() {
      CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_) => "number",
      CalcitTypeAnnotation::Bool => "bool",
      CalcitTypeAnnotation::String => "string",
      CalcitTypeAnnotation::Tag => "tag",
      CalcitTypeAnnotation::Symbol => "symbol",
      CalcitTypeAnnotation::Nil => "nil",
      CalcitTypeAnnotation::Unit => "unit",
      CalcitTypeAnnotation::Buffer => "buffer",
      CalcitTypeAnnotation::BufList => "buf-list",
      CalcitTypeAnnotation::Ref(_, _) => "ref",
      CalcitTypeAnnotation::Fn(_) | CalcitTypeAnnotation::DynFn => "fn",
      CalcitTypeAnnotation::Any => "any-box",
      CalcitTypeAnnotation::DynTrait(_) => "dyn-trait",
      other => {
        if extract_list_elem_type(other).is_some() {
          "list"
        } else if extract_set_elem_type(other).is_some() {
          "set"
        } else if extract_map_kv_types(other).is_some() {
          "map"
        } else if matches!(other, CalcitTypeAnnotation::Tuple(_)) {
          "list"
        } else if self.registry.resolve_struct_template(None, other).is_some() {
          "struct"
        } else if self.registry.resolve_enum_template(None, other).is_some() || is_anonymous_enum_type_or_def(None, other) {
          "enum"
        } else {
          "nil"
        }
      }
    };
    self.emit_expr(arg)?;
    if effective_ownership(arg.ownership, eff.as_ref()).is_heap_managed() && wasm_val_type(eff.as_ref()) == ValType::I32 {
      self.emit(Instruction::Call(FN_RC_DROP));
    } else {
      self.emit(Instruction::Drop);
    }
    let id = self.registry.tag_ids.get(tag_name).copied().unwrap_or(0);
    self.emit(Instruction::I32Const(id));
    Ok(())
  }

  pub(super) fn emit_option_result_combinator(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    receiver: &PerceusExpr,
    method: &str,
    cb_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let recv_eff = self.effective_type(receiver);
    let in_layout = self.resolve_enum_layout(None, recv_eff.as_ref(), None)?;
    let out_layout = self.resolve_enum_layout(None, expr_ty, None)?;
    let is_opt = in_layout.resolve_variant_index(&EdnTag::new("some"), None).is_some();

    self.emit_expr(receiver)?;
    let r_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(r_tmp));

    self.emit_expr(cb_expr)?;
    let fn_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(fn_tmp));

    if method == "filter" {
      let some_idx = in_layout
        .resolve_variant_index(&EdnTag::new("some"), None)
        .ok_or_else(|| PerceusCodegenError::new(self.owner, "`.filter` requires Option"))?;
      let none_idx = in_layout
        .resolve_variant_index(&EdnTag::new("none"), None)
        .ok_or_else(|| PerceusCodegenError::new(self.owner, "Option missing `:none`"))?;
      let (p_ty, p_own) = in_layout.variants[some_idx].payloads[0];
      let sig_idx = self.intern_sig(vec![ValType::I32, p_ty], vec![ValType::I32]);

      self.emit(Instruction::LocalGet(r_tmp));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::I32Const(some_idx as i32));
      self.emit(Instruction::I32Eq);
      self.emit(Instruction::If(BlockType::Result(ValType::I32)));
      self.block_depth += 1;
      {
        let v_tmp = self.alloc_local(p_ty);
        self.emit(Instruction::LocalGet(r_tmp));
        self.emit_load_slot(EnumLayout::payload_offset(0), p_ty);
        self.emit(Instruction::LocalSet(v_tmp));
        if p_own.is_heap_managed() && p_ty == ValType::I32 {
          self.emit(Instruction::LocalGet(v_tmp));
          self.emit(Instruction::Call(FN_RC_DUP));
        }
        self.emit(Instruction::LocalGet(fn_tmp));
        self.emit(Instruction::LocalGet(v_tmp));
        self.emit(Instruction::LocalGet(fn_tmp));
        self.emit(Instruction::I32Load(mem_i32(8)));
        self.emit(Instruction::CallIndirect {
          type_index: sig_idx,
          table_index: 0,
        });
        self.emit(Instruction::If(BlockType::Result(ValType::I32)));
        self.block_depth += 1;
        self.emit(Instruction::LocalGet(r_tmp));
        self.emit(Instruction::Else);
        {
          self.emit(Instruction::LocalGet(r_tmp));
          self.emit(Instruction::Call(FN_RC_DROP));
          let ptr = self.alloc_local(ValType::I32);
          self.emit(Instruction::I32Const(out_layout.total_bytes));
          self.emit(Instruction::Call(FN_ALLOC));
          self.emit(Instruction::LocalTee(ptr));
          self.emit(Instruction::I32Const(out_layout.kind_and_size));
          self.emit(Instruction::I32Store(mem_i32(4)));
          self.emit(Instruction::LocalGet(ptr));
          self.emit(Instruction::I32Const(none_idx as i32));
          self.emit(Instruction::I32Store(mem_i32(8)));
          self.emit(Instruction::LocalGet(ptr));
        }
        self.emit(Instruction::End);
        self.block_depth -= 1;
      }
      self.emit(Instruction::Else);
      {
        self.emit(Instruction::LocalGet(fn_tmp));
        self.emit(Instruction::Call(FN_RC_DROP));
        self.emit(Instruction::LocalGet(r_tmp));
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;
      return Ok(());
    }

    let (active_tag, passive_tag) = match (is_opt, method) {
      (true, "or-else") => ("none", "some"),
      (true, _) => ("some", "none"),
      (false, "map-err" | "or-else") => ("err", "ok"),
      (false, _) => ("ok", "err"),
    };
    let in_active_idx = in_layout
      .resolve_variant_index(&EdnTag::new(active_tag), None)
      .ok_or_else(|| PerceusCodegenError::new(self.owner, format!("missing `:{active_tag}` on `{method}`")))?;
    let in_passive_idx = in_layout
      .resolve_variant_index(&EdnTag::new(passive_tag), None)
      .ok_or_else(|| PerceusCodegenError::new(self.owner, format!("missing `:{passive_tag}` on `{method}`")))?;
    let out_active_idx = out_layout.resolve_variant_index(&EdnTag::new(active_tag), None).unwrap_or(0);
    let out_passive_idx = out_layout.resolve_variant_index(&EdnTag::new(passive_tag), None).unwrap_or(1);

    let wraps_result = matches!(method, "map" | "map-err");
    let cb_ret_ty = if wraps_result {
      out_layout.variants[out_active_idx]
        .payloads
        .first()
        .map(|&(vt, _)| vt)
        .unwrap_or(ValType::I32)
    } else {
      ValType::I32
    };

    self.emit(Instruction::LocalGet(r_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::I32Const(in_active_idx as i32));
    self.emit(Instruction::I32Eq);
    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    self.block_depth += 1;
    {
      let cb_takes_zero_args = method == "or-else"
        && self
          .effective_type(cb_expr)
          .resolve_to_fn()
          .is_none_or(|sig| sig.arg_types.is_empty());
      if in_layout.variants[in_active_idx].payloads.is_empty() || cb_takes_zero_args {
        // Option.or-else on `:none` and Result.or-else on `:err`: 0-arg thunk `() -> Option<T> / Result<T, E>`
        let sig_idx = self.intern_sig(vec![ValType::I32], vec![ValType::I32]);
        self.emit(Instruction::LocalGet(r_tmp));
        self.emit(Instruction::Call(FN_RC_DROP));
        self.emit(Instruction::LocalGet(fn_tmp));
        self.emit(Instruction::LocalGet(fn_tmp));
        self.emit(Instruction::I32Load(mem_i32(8)));
        self.emit(Instruction::CallIndirect {
          type_index: sig_idx,
          table_index: 0,
        });
      } else {
        let (in_p_ty, in_p_own) = in_layout.variants[in_active_idx].payloads[0];
        let sig_idx = self.intern_sig(vec![ValType::I32, in_p_ty], vec![cb_ret_ty]);
        let v_tmp = self.alloc_local(in_p_ty);
        self.emit(Instruction::LocalGet(r_tmp));
        self.emit_load_slot(EnumLayout::payload_offset(0), in_p_ty);
        self.emit(Instruction::LocalSet(v_tmp));
        if in_p_own.is_heap_managed() && in_p_ty == ValType::I32 {
          self.emit(Instruction::LocalGet(v_tmp));
          self.emit(Instruction::Call(FN_RC_DUP));
        }
        self.emit(Instruction::LocalGet(r_tmp));
        self.emit(Instruction::Call(FN_RC_DROP));

        self.emit(Instruction::LocalGet(fn_tmp));
        self.emit(Instruction::LocalGet(v_tmp));
        self.emit(Instruction::LocalGet(fn_tmp));
        self.emit(Instruction::I32Load(mem_i32(8)));
        self.emit(Instruction::CallIndirect {
          type_index: sig_idx,
          table_index: 0,
        });
        if wraps_result {
          let mapped_tmp = self.alloc_local(cb_ret_ty);
          self.emit(Instruction::LocalSet(mapped_tmp));
          let ptr = self.alloc_local(ValType::I32);
          self.emit(Instruction::I32Const(out_layout.total_bytes));
          self.emit(Instruction::Call(FN_ALLOC));
          self.emit(Instruction::LocalTee(ptr));
          self.emit(Instruction::I32Const(out_layout.kind_and_size));
          self.emit(Instruction::I32Store(mem_i32(4)));
          self.emit(Instruction::LocalGet(ptr));
          self.emit(Instruction::I32Const(out_active_idx as i32));
          self.emit(Instruction::I32Store(mem_i32(8)));
          self.emit(Instruction::LocalGet(ptr));
          self.emit(Instruction::LocalGet(mapped_tmp));
          self.emit_store_slot(EnumLayout::payload_offset(0), cb_ret_ty);
          self.emit(Instruction::LocalGet(ptr));
        }
      }
    }
    self.emit(Instruction::Else);
    {
      self.emit(Instruction::LocalGet(fn_tmp));
      self.emit(Instruction::Call(FN_RC_DROP));
      if in_layout.variants[in_passive_idx].payloads.is_empty() {
        self.emit(Instruction::LocalGet(r_tmp));
        self.emit(Instruction::Call(FN_RC_DROP));
        let ptr = self.alloc_local(ValType::I32);
        self.emit(Instruction::I32Const(out_layout.total_bytes));
        self.emit(Instruction::Call(FN_ALLOC));
        self.emit(Instruction::LocalTee(ptr));
        self.emit(Instruction::I32Const(out_layout.kind_and_size));
        self.emit(Instruction::I32Store(mem_i32(4)));
        self.emit(Instruction::LocalGet(ptr));
        self.emit(Instruction::I32Const(out_passive_idx as i32));
        self.emit(Instruction::I32Store(mem_i32(8)));
        self.emit(Instruction::LocalGet(ptr));
      } else {
        let (p_ty, p_own) = in_layout.variants[in_passive_idx].payloads[0];
        let v_tmp = self.alloc_local(p_ty);
        self.emit(Instruction::LocalGet(r_tmp));
        self.emit_load_slot(EnumLayout::payload_offset(0), p_ty);
        self.emit(Instruction::LocalSet(v_tmp));
        if p_own.is_heap_managed() && p_ty == ValType::I32 {
          self.emit(Instruction::LocalGet(v_tmp));
          self.emit(Instruction::Call(FN_RC_DUP));
        }
        self.emit(Instruction::LocalGet(r_tmp));
        self.emit(Instruction::Call(FN_RC_DROP));

        let ptr = self.alloc_local(ValType::I32);
        self.emit(Instruction::I32Const(out_layout.total_bytes));
        self.emit(Instruction::Call(FN_ALLOC));
        self.emit(Instruction::LocalTee(ptr));
        self.emit(Instruction::I32Const(out_layout.kind_and_size));
        self.emit(Instruction::I32Store(mem_i32(4)));
        self.emit(Instruction::LocalGet(ptr));
        self.emit(Instruction::I32Const(out_passive_idx as i32));
        self.emit(Instruction::I32Store(mem_i32(8)));
        self.emit(Instruction::LocalGet(ptr));
        self.emit(Instruction::LocalGet(v_tmp));
        self.emit_store_slot(EnumLayout::payload_offset(0), p_ty);
        self.emit(Instruction::LocalGet(ptr));
      }
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;
    Ok(())
  }

  pub(super) fn emit_enum_definition(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    enum_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let e_eff = self.effective_type(enum_expr);
    let def_id = if is_anonymous_enum_type_or_def(None, e_eff.as_ref()) {
      0
    } else {
      self
        .resolve_enum_layout(None, e_eff.as_ref(), None)
        .map(|l| l.enum_def_id)
        .unwrap_or(0)
    };
    let opt_layout = self.resolve_enum_layout(None, expr_ty, None)?;
    let some_idx = opt_layout
      .resolve_variant_index(&EdnTag::new("some"), Some(0))
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "Option layout missing `:some`"))?;
    let none_idx = opt_layout
      .resolve_variant_index(&EdnTag::new("none"), Some(1))
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "Option layout missing `:none`"))?;

    self.emit_expr(enum_expr)?;
    self.emit(Instruction::Call(FN_RC_DROP));

    let ptr = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(opt_layout.total_bytes));
    self.emit(Instruction::Call(FN_ALLOC));
    self.emit(Instruction::LocalTee(ptr));
    self.emit(Instruction::I32Const(opt_layout.kind_and_size));
    self.emit(Instruction::I32Store(mem_i32(4)));
    if def_id > 0 {
      self.emit(Instruction::LocalGet(ptr));
      self.emit(Instruction::I32Const(some_idx as i32));
      self.emit(Instruction::I32Store(mem_i32(8)));
      self.emit(Instruction::LocalGet(ptr));
      self.emit(Instruction::I32Const(def_id));
      self.emit(Instruction::I32Store(mem_i32(EnumLayout::payload_offset(0))));
    } else {
      self.emit(Instruction::LocalGet(ptr));
      self.emit(Instruction::I32Const(none_idx as i32));
      self.emit(Instruction::I32Store(mem_i32(8)));
    }
    self.emit(Instruction::LocalGet(ptr));
    Ok(())
  }

  pub(super) fn emit_tuple_construct(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    args: &[PerceusExpr],
  ) -> Result<(), PerceusCodegenError> {
    if extract_list_elem_type(expr_ty).is_some() {
      return self.emit_list_literal(expr_ty, None, args);
    }
    let s_layout = self.resolve_struct_layout(None, expr_ty, None)?;
    if s_layout.fields.len() != args.len() {
      return Err(PerceusCodegenError::new(
        self.owner,
        format!(
          "`&tuple` arity mismatch: layout has {} fields, got {}",
          s_layout.fields.len(),
          args.len()
        ),
      ));
    }
    let mut vals = Vec::with_capacity(args.len());
    for (i, a) in args.iter().enumerate() {
      self.emit_expr(a)?;
      let vt = s_layout.fields[i].val_type;
      let tmp = self.alloc_local(vt);
      self.emit(Instruction::LocalSet(tmp));
      vals.push((tmp, vt));
    }
    let ptr = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(s_layout.total_bytes));
    self.emit(Instruction::Call(FN_ALLOC));
    self.emit(Instruction::LocalTee(ptr));
    self.emit(Instruction::I32Const(s_layout.kind_and_size));
    self.emit(Instruction::I32Store(mem_i32(4)));
    if s_layout.base_key == "calcit.core/Tuple" {
      let n = s_layout.fields.len() as i32;
      self.emit(Instruction::LocalGet(ptr));
      self.emit(Instruction::I32Const(n));
      self.emit(Instruction::I32Store(mem_i32(8)));
      self.emit(Instruction::LocalGet(ptr));
      self.emit(Instruction::I32Const(n));
      self.emit(Instruction::I32Store(mem_i32(12)));
    }
    for (i, (tmp, vt)) in vals.into_iter().enumerate() {
      self.emit(Instruction::LocalGet(ptr));
      self.emit(Instruction::LocalGet(tmp));
      self.emit_store_slot(s_layout.field_offset(i), vt);
    }
    self.emit(Instruction::LocalGet(ptr));
    Ok(())
  }

  pub(super) fn emit_tuple_nth(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    tuple_expr: &PerceusExpr,
    idx_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let tuple_eff = self.effective_type(tuple_expr);
    if let Some(elem_ty) = extract_list_elem_type(tuple_eff.as_ref()) {
      let merged = merge_type_evidence(&Arc::new(expr_ty.clone()), &elem_ty);
      let vt = wasm_val_type(merged.as_ref());
      let is_heap = classify_ownership(merged.as_ref()).is_heap_managed() && vt == ValType::I32;

      self.emit_expr(tuple_expr)?;
      let xs_tmp = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalSet(xs_tmp));
      self.emit_expr(idx_expr)?;
      let idx_f64 = self.alloc_local(ValType::F64);
      self.emit(Instruction::LocalSet(idx_f64));

      let len_tmp = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(xs_tmp));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::LocalSet(len_tmp));
      let idx_tmp = self.emit_checked_list_index(idx_f64, len_tmp);

      let out = self.alloc_local(vt);
      self.emit(Instruction::LocalGet(xs_tmp));
      self.emit(Instruction::LocalGet(idx_tmp));
      self.emit(Instruction::I32Const(3));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Add);
      self.emit_load_slot(16, vt);
      self.emit(Instruction::LocalSet(out));
      if is_heap {
        self.emit(Instruction::LocalGet(out));
        self.emit(Instruction::Call(FN_RC_DUP));
      }
      self.emit(Instruction::LocalGet(xs_tmp));
      self.emit(Instruction::Call(FN_RC_DROP));
      self.emit(Instruction::LocalGet(out));
      return Ok(());
    }

    let s_layout = self.resolve_struct_layout(None, tuple_eff.as_ref(), None)?;
    let out_vt = wasm_val_type(expr_ty);
    self.emit_expr(tuple_expr)?;
    let s_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(s_tmp));
    self.emit_expr(idx_expr)?;
    let idx_f64 = self.alloc_local(ValType::F64);
    self.emit(Instruction::LocalSet(idx_f64));

    let len_const = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(s_layout.fields.len() as i32));
    self.emit(Instruction::LocalSet(len_const));
    let idx_tmp = self.emit_checked_list_index(idx_f64, len_const);

    let out = self.alloc_local(out_vt);
    let mut opened = 0usize;
    for (fi, f) in s_layout.fields.iter().enumerate() {
      if f.val_type != out_vt {
        continue;
      }
      self.emit(Instruction::LocalGet(idx_tmp));
      self.emit(Instruction::I32Const(fi as i32));
      self.emit(Instruction::I32Eq);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      {
        self.emit(Instruction::LocalGet(s_tmp));
        self.emit_load_slot(s_layout.field_offset(fi), out_vt);
        self.emit(Instruction::LocalSet(out));
        if f.ownership.is_heap_managed() && out_vt == ValType::I32 {
          self.emit(Instruction::LocalGet(out));
          self.emit(Instruction::Call(FN_RC_DUP));
        }
      }
      self.emit(Instruction::Else);
      opened += 1;
    }
    self.emit(Instruction::Unreachable);
    for _ in 0..opened {
      self.emit(Instruction::End);
      self.block_depth -= 1;
    }

    self.emit(Instruction::LocalGet(s_tmp));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(out));
    Ok(())
  }

  pub(super) fn emit_anon_enum_dynamic_tag(
    &mut self,
    tag_expr: &PerceusExpr,
    payloads: &[PerceusExpr],
  ) -> Result<(), PerceusCodegenError> {
    let tag_eff = self.effective_type(tag_expr);
    let head_is_bool = matches!(tag_eff.as_ref(), CalcitTypeAnnotation::Bool);
    self.emit_expr(tag_expr)?;
    if head_is_bool {
      // Distinguish Bool heads (`0x8000_0000 | bool_val`) from interned Tag IDs (`0..`).
      self.emit(Instruction::I32Const(i32::MIN));
      self.emit(Instruction::I32Or);
    }
    let tag_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(tag_tmp));

    let mut evaluated = Vec::with_capacity(payloads.len());
    for p in payloads {
      let p_eff = self.effective_type(p);
      let v_ty = wasm_val_type(p_eff.as_ref());
      let is_heap = effective_ownership(p.ownership, p_eff.as_ref()).is_heap_managed() && v_ty == ValType::I32;
      let any_tag = self.registry.lookup_any_type_id(p_eff.as_ref(), "").unwrap_or(0);
      self.emit_expr(p)?;
      let tmp = self.alloc_local(v_ty);
      self.emit(Instruction::LocalSet(tmp));
      evaluated.push((tmp, v_ty, is_heap, any_tag));
    }

    let arity = evaluated.len() as i32;
    let total_bytes = (16 + arity * 16).max(MIN_ALLOC_BYTES);
    let size_tag = compute_header_size_tag(total_bytes);
    let kind_and_size = (size_tag << 16) | (DESC_ANON_ENUM & 0xFFFF);

    let ptr = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(total_bytes));
    self.emit(Instruction::Call(FN_ALLOC));
    self.emit(Instruction::LocalTee(ptr));
    self.emit(Instruction::I32Const(kind_and_size));
    self.emit(Instruction::I32Store(mem_i32(4)));
    self.emit(Instruction::LocalGet(ptr));
    self.emit(Instruction::LocalGet(tag_tmp));
    self.emit(Instruction::I32Store(mem_i32(8)));
    self.emit(Instruction::LocalGet(ptr));
    self.emit(Instruction::I32Const(arity));
    self.emit(Instruction::I32Store(mem_i32(12)));

    for (j, (tmp, v_ty, is_heap, any_tag)) in evaluated.into_iter().enumerate() {
      let base = 16 + (j as u64) * 16;
      self.emit(Instruction::LocalGet(ptr));
      self.emit(Instruction::I32Const(any_tag));
      self.emit(Instruction::I32Store(mem_i32(base)));
      self.emit(Instruction::LocalGet(ptr));
      self.emit(Instruction::I32Const(i32::from(is_heap)));
      self.emit(Instruction::I32Store(mem_i32(base + 4)));
      self.emit(Instruction::LocalGet(ptr));
      self.emit(Instruction::LocalGet(tmp));
      self.emit_store_slot(base + 8, v_ty);
    }

    self.emit(Instruction::LocalGet(ptr));
    Ok(())
  }

  pub(super) fn emit_runtime_enum_slot_count(&mut self, ptr: u32, count_i: u32) {
    // Dispatch on descriptor id so `AnyEnum` accepts both `DESC_ANON_ENUM` and nominal enum values.
    let desc_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(ptr));
    self.emit(Instruction::I32Load(mem_i32(4)));
    self.emit(Instruction::I32Const(0xFFFF));
    self.emit(Instruction::I32And);
    self.emit(Instruction::LocalSet(desc_tmp));

    self.emit(Instruction::LocalGet(desc_tmp));
    self.emit(Instruction::I32Const(DESC_ANON_ENUM));
    self.emit(Instruction::I32Eq);
    self.emit(Instruction::If(BlockType::Empty));
    self.block_depth += 1;
    {
      self.emit(Instruction::LocalGet(ptr));
      self.emit(Instruction::I32Load(mem_i32(12)));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalSet(count_i));
    }
    self.emit(Instruction::Else);
    {
      let v_idx = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(ptr));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::LocalSet(v_idx));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::LocalSet(count_i));
      let enum_specs: Vec<(i32, Vec<usize>)> = self
        .registry
        .enums
        .iter()
        .map(|e| (e.desc_id, e.variants.iter().map(|v| v.payloads.len()).collect()))
        .collect();
      for (desc_id, variant_arities) in enum_specs {
        self.emit(Instruction::LocalGet(desc_tmp));
        self.emit(Instruction::I32Const(desc_id));
        self.emit(Instruction::I32Eq);
        self.emit(Instruction::If(BlockType::Empty));
        self.block_depth += 1;
        for (vi, arity) in variant_arities.into_iter().enumerate() {
          self.emit(Instruction::LocalGet(v_idx));
          self.emit(Instruction::I32Const(vi as i32));
          self.emit(Instruction::I32Eq);
          self.emit(Instruction::If(BlockType::Empty));
          self.block_depth += 1;
          self.emit(Instruction::I32Const((1 + arity) as i32));
          self.emit(Instruction::LocalSet(count_i));
          self.emit(Instruction::End);
          self.block_depth -= 1;
        }
        self.emit(Instruction::End);
        self.block_depth -= 1;
      }
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;
  }

  pub(super) fn emit_enum_count_proc(&mut self, enum_expr: &PerceusExpr) -> Result<(), PerceusCodegenError> {
    let e_eff = self.effective_type(enum_expr);
    self.emit_expr(enum_expr)?;
    let ptr = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(ptr));

    let count_i = self.alloc_local(ValType::I32);
    if is_anonymous_enum_type_or_def(None, e_eff.as_ref()) {
      self.emit_runtime_enum_slot_count(ptr, count_i);
    } else {
      let e_layout = self.resolve_enum_layout(None, e_eff.as_ref(), None)?;
      let v_idx = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(ptr));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::LocalSet(v_idx));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::LocalSet(count_i));
      for (vi, v) in e_layout.variants.iter().enumerate() {
        self.emit(Instruction::LocalGet(v_idx));
        self.emit(Instruction::I32Const(vi as i32));
        self.emit(Instruction::I32Eq);
        self.emit(Instruction::If(BlockType::Empty));
        self.block_depth += 1;
        self.emit(Instruction::I32Const((1 + v.payloads.len()) as i32));
        self.emit(Instruction::LocalSet(count_i));
        self.emit(Instruction::End);
        self.block_depth -= 1;
      }
    }

    self.emit(Instruction::LocalGet(ptr));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(count_i));
    self.emit(Instruction::F64ConvertI32U);
    Ok(())
  }

  pub(super) fn emit_enum_nth_proc(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    enum_expr: &PerceusExpr,
    idx_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let e_eff = self.effective_type(enum_expr);
    let out_vt = wasm_val_type(expr_ty);
    let out_is_any = matches!(expr_ty, CalcitTypeAnnotation::Any | CalcitTypeAnnotation::Dynamic);

    self.emit_expr(enum_expr)?;
    let ptr = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(ptr));
    self.emit_expr(idx_expr)?;
    let idx_f64 = self.alloc_local(ValType::F64);
    self.emit(Instruction::LocalSet(idx_f64));

    if is_anonymous_enum_type_or_def(None, e_eff.as_ref()) {
      let total_slots = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(ptr));
      self.emit(Instruction::I32Load(mem_i32(12)));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalSet(total_slots));
      let idx_tmp = self.emit_checked_list_index(idx_f64, total_slots);

      let out = self.alloc_local(out_vt);
      self.emit(Instruction::LocalGet(idx_tmp));
      self.emit(Instruction::I32Eqz);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      {
        if out_vt == ValType::F64 {
          self.emit(Instruction::Unreachable);
        } else if out_is_any {
          let tag_any_id = self.registry.lookup_any_type_id(&CalcitTypeAnnotation::Tag, "").unwrap_or(0);
          let bool_any_id = self.registry.lookup_any_type_id(&CalcitTypeAnnotation::Bool, "").unwrap_or(0);
          let tag_v = self.alloc_local(ValType::I32);
          self.emit(Instruction::LocalGet(ptr));
          self.emit(Instruction::I32Load(mem_i32(8)));
          self.emit(Instruction::LocalSet(tag_v));
          let bx = self.alloc_local(ValType::I32);
          self.emit(Instruction::I32Const(BOXED_EXISTENTIAL_BYTES));
          self.emit(Instruction::Call(FN_ALLOC));
          self.emit(Instruction::LocalTee(bx));
          self.emit(Instruction::I32Const(ANY_KIND_AND_SIZE));
          self.emit(Instruction::I32Store(mem_i32(4)));
          // If bit 31 is set (`tag_v < 0`), head is a Bool (`tag_v & 1`); otherwise an interned Tag ID.
          self.emit(Instruction::LocalGet(tag_v));
          self.emit(Instruction::I32Const(0));
          self.emit(Instruction::I32LtS);
          self.emit(Instruction::If(BlockType::Empty));
          self.block_depth += 1;
          self.emit(Instruction::LocalGet(bx));
          self.emit(Instruction::I32Const(bool_any_id));
          self.emit(Instruction::I32Store(mem_i32(8)));
          self.emit(Instruction::LocalGet(bx));
          self.emit(Instruction::I32Const(0));
          self.emit(Instruction::I32Store(mem_i32(12)));
          self.emit(Instruction::LocalGet(bx));
          self.emit(Instruction::LocalGet(tag_v));
          self.emit(Instruction::I32Const(1));
          self.emit(Instruction::I32And);
          self.emit(Instruction::I32Store(mem_i32(16)));
          self.emit(Instruction::Else);
          self.emit(Instruction::LocalGet(bx));
          self.emit(Instruction::I32Const(tag_any_id));
          self.emit(Instruction::I32Store(mem_i32(8)));
          self.emit(Instruction::LocalGet(bx));
          self.emit(Instruction::I32Const(0));
          self.emit(Instruction::I32Store(mem_i32(12)));
          self.emit(Instruction::LocalGet(bx));
          self.emit(Instruction::LocalGet(tag_v));
          self.emit(Instruction::I32Store(mem_i32(16)));
          self.emit(Instruction::End);
          self.block_depth -= 1;
          self.emit(Instruction::LocalGet(bx));
          self.emit(Instruction::LocalSet(out));
        } else {
          self.emit(Instruction::LocalGet(ptr));
          self.emit(Instruction::I32Load(mem_i32(8)));
          if matches!(expr_ty, CalcitTypeAnnotation::Bool) {
            self.emit(Instruction::I32Const(1));
            self.emit(Instruction::I32And);
          }
          self.emit(Instruction::LocalSet(out));
        }
      }
      self.emit(Instruction::Else);
      {
        let slot_addr = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalGet(ptr));
        self.emit(Instruction::LocalGet(idx_tmp));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Sub);
        self.emit(Instruction::I32Const(4));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(slot_addr));

        if out_vt == ValType::F64 {
          self.emit(Instruction::LocalGet(slot_addr));
          self.emit(Instruction::I32Load(mem_i32(20)));
          self.emit(Instruction::If(BlockType::Empty));
          self.block_depth += 1;
          self.emit(Instruction::Unreachable);
          self.emit(Instruction::End);
          self.block_depth -= 1;

          self.emit(Instruction::LocalGet(slot_addr));
          self.emit(Instruction::F64Load(mem_f64(24)));
          self.emit(Instruction::LocalSet(out));
        } else if out_is_any {
          let is_h = self.alloc_local(ValType::I32);
          self.emit(Instruction::LocalGet(slot_addr));
          self.emit(Instruction::I32Load(mem_i32(20)));
          self.emit(Instruction::LocalTee(is_h));
          self.emit(Instruction::If(BlockType::Empty));
          self.block_depth += 1;
          self.emit(Instruction::LocalGet(slot_addr));
          self.emit(Instruction::I32Load(mem_i32(24)));
          self.emit(Instruction::Call(FN_RC_DUP));
          self.emit(Instruction::End);
          self.block_depth -= 1;

          let bx = self.alloc_local(ValType::I32);
          self.emit(Instruction::I32Const(BOXED_EXISTENTIAL_BYTES));
          self.emit(Instruction::Call(FN_ALLOC));
          self.emit(Instruction::LocalTee(bx));
          self.emit(Instruction::I32Const(ANY_KIND_AND_SIZE));
          self.emit(Instruction::I32Store(mem_i32(4)));
          self.emit(Instruction::LocalGet(bx));
          self.emit(Instruction::LocalGet(slot_addr));
          self.emit(Instruction::I32Load(mem_i32(16)));
          self.emit(Instruction::I32Store(mem_i32(8)));
          self.emit(Instruction::LocalGet(bx));
          self.emit(Instruction::LocalGet(is_h));
          self.emit(Instruction::I32Store(mem_i32(12)));
          self.emit(Instruction::LocalGet(bx));
          self.emit(Instruction::LocalGet(slot_addr));
          self.emit(Instruction::I64Load(mem_f64(24)));
          self.emit(Instruction::I64Store(mem_f64(16)));
          self.emit(Instruction::LocalGet(bx));
          self.emit(Instruction::LocalSet(out));
        } else {
          let v_i32 = self.alloc_local(ValType::I32);
          self.emit(Instruction::LocalGet(slot_addr));
          self.emit(Instruction::I32Load(mem_i32(24)));
          self.emit(Instruction::LocalSet(v_i32));
          self.emit(Instruction::LocalGet(slot_addr));
          self.emit(Instruction::I32Load(mem_i32(20)));
          self.emit(Instruction::If(BlockType::Empty));
          self.block_depth += 1;
          self.emit(Instruction::LocalGet(v_i32));
          self.emit(Instruction::Call(FN_RC_DUP));
          self.emit(Instruction::End);
          self.block_depth -= 1;
          self.emit(Instruction::LocalGet(v_i32));
          self.emit(Instruction::LocalSet(out));
        }
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;

      self.emit(Instruction::LocalGet(ptr));
      self.emit(Instruction::Call(FN_RC_DROP));
      self.emit(Instruction::LocalGet(out));
      return Ok(());
    }

    let e_layout = self.resolve_enum_layout(None, e_eff.as_ref(), None)?;
    let v_idx = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(ptr));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(v_idx));

    let out = self.alloc_local(out_vt);
    let mut v_opened = 0usize;
    for (vi, v) in e_layout.variants.iter().enumerate() {
      self.emit(Instruction::LocalGet(v_idx));
      self.emit(Instruction::I32Const(vi as i32));
      self.emit(Instruction::I32Eq);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      {
        let total = self.alloc_local(ValType::I32);
        self.emit(Instruction::I32Const((1 + v.payloads.len()) as i32));
        self.emit(Instruction::LocalSet(total));
        let idx_tmp = self.emit_checked_list_index(idx_f64, total);

        let mut s_opened = 0usize;
        if out_vt == ValType::I32 && !out_is_any {
          let tid = self.registry.tag_ids.get(v.tag.ref_str()).copied().unwrap_or(0);
          self.emit(Instruction::LocalGet(idx_tmp));
          self.emit(Instruction::I32Eqz);
          self.emit(Instruction::If(BlockType::Empty));
          self.block_depth += 1;
          self.emit(Instruction::I32Const(tid));
          self.emit(Instruction::LocalSet(out));
          self.emit(Instruction::Else);
          s_opened += 1;
        }
        for (pi, &(p_vt, p_own)) in v.payloads.iter().enumerate() {
          if p_vt != out_vt {
            continue;
          }
          self.emit(Instruction::LocalGet(idx_tmp));
          self.emit(Instruction::I32Const((pi + 1) as i32));
          self.emit(Instruction::I32Eq);
          self.emit(Instruction::If(BlockType::Empty));
          self.block_depth += 1;
          {
            self.emit(Instruction::LocalGet(ptr));
            self.emit_load_slot(EnumLayout::payload_offset(pi), out_vt);
            self.emit(Instruction::LocalSet(out));
            if p_own.is_heap_managed() && out_vt == ValType::I32 {
              self.emit(Instruction::LocalGet(out));
              self.emit(Instruction::Call(FN_RC_DUP));
            }
          }
          self.emit(Instruction::Else);
          s_opened += 1;
        }
        self.emit(Instruction::Unreachable);
        for _ in 0..s_opened {
          self.emit(Instruction::End);
          self.block_depth -= 1;
        }
      }
      self.emit(Instruction::Else);
      v_opened += 1;
    }
    self.emit(Instruction::Unreachable);
    for _ in 0..v_opened {
      self.emit(Instruction::End);
      self.block_depth -= 1;
    }

    self.emit(Instruction::LocalGet(ptr));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(out));
    Ok(())
  }

  pub(super) fn emit_enum_assoc_proc(
    &mut self,
    enum_expr: &PerceusExpr,
    idx_expr: &PerceusExpr,
    val_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let e_eff = self.effective_type(enum_expr);
    let val_eff = self.effective_type(val_expr);
    let val_vt = wasm_val_type(val_eff.as_ref());
    let val_is_heap = effective_ownership(val_expr.ownership, val_eff.as_ref()).is_heap_managed() && val_vt == ValType::I32;
    let val_any_tag = self.registry.lookup_any_type_id(val_eff.as_ref(), "").unwrap_or(0);

    self.emit_expr(enum_expr)?;
    let src = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(src));
    self.emit_expr(idx_expr)?;
    let idx_f64 = self.alloc_local(ValType::F64);
    self.emit(Instruction::LocalSet(idx_f64));
    self.emit_expr(val_expr)?;
    let val_tmp = self.alloc_local(val_vt);
    self.emit(Instruction::LocalSet(val_tmp));

    if !is_anonymous_enum_type_or_def(None, e_eff.as_ref()) {
      let e_layout = self.resolve_enum_layout(None, e_eff.as_ref(), None)?;
      let v_idx = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(src));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::LocalSet(v_idx));

      let dst = self.alloc_local(ValType::I32);
      self.emit(Instruction::I32Const(e_layout.total_bytes));
      self.emit(Instruction::Call(FN_ALLOC));
      self.emit(Instruction::LocalTee(dst));
      self.emit(Instruction::LocalGet(src));
      self.emit(Instruction::I32Load(mem_i32(4)));
      self.emit(Instruction::I32Store(mem_i32(4)));
      self.emit(Instruction::LocalGet(dst));
      self.emit(Instruction::LocalGet(v_idx));
      self.emit(Instruction::I32Store(mem_i32(8)));

      let mut v_opened = 0usize;
      for (vi, v) in e_layout.variants.iter().enumerate() {
        self.emit(Instruction::LocalGet(v_idx));
        self.emit(Instruction::I32Const(vi as i32));
        self.emit(Instruction::I32Eq);
        self.emit(Instruction::If(BlockType::Empty));
        self.block_depth += 1;
        {
          let total = self.alloc_local(ValType::I32);
          self.emit(Instruction::I32Const((1 + v.payloads.len()) as i32));
          self.emit(Instruction::LocalSet(total));
          let idx_tmp = self.emit_checked_list_index(idx_f64, total);

          self.emit(Instruction::LocalGet(idx_tmp));
          self.emit(Instruction::I32Eqz);
          self.emit(Instruction::If(BlockType::Empty));
          self.block_depth += 1;
          self.emit(Instruction::Unreachable);
          self.emit(Instruction::End);
          self.block_depth -= 1;

          for (pi, &(p_vt, p_own)) in v.payloads.iter().enumerate() {
            let offset = EnumLayout::payload_offset(pi);
            self.emit(Instruction::LocalGet(idx_tmp));
            self.emit(Instruction::I32Const((pi + 1) as i32));
            self.emit(Instruction::I32Eq);
            self.emit(Instruction::If(BlockType::Empty));
            self.block_depth += 1;
            {
              if p_vt == val_vt {
                self.emit(Instruction::LocalGet(dst));
                self.emit(Instruction::LocalGet(val_tmp));
                self.emit_store_slot(offset, p_vt);
              } else {
                self.emit(Instruction::Unreachable);
              }
            }
            self.emit(Instruction::Else);
            {
              let copied = self.alloc_local(p_vt);
              self.emit(Instruction::LocalGet(src));
              self.emit_load_slot(offset, p_vt);
              self.emit(Instruction::LocalSet(copied));
              if p_own.is_heap_managed() && p_vt == ValType::I32 {
                self.emit(Instruction::LocalGet(copied));
                self.emit(Instruction::Call(FN_RC_DUP));
              }
              self.emit(Instruction::LocalGet(dst));
              self.emit(Instruction::LocalGet(copied));
              self.emit_store_slot(offset, p_vt);
            }
            self.emit(Instruction::End);
            self.block_depth -= 1;
          }
        }
        self.emit(Instruction::Else);
        v_opened += 1;
      }
      self.emit(Instruction::Unreachable);
      for _ in 0..v_opened {
        self.emit(Instruction::End);
        self.block_depth -= 1;
      }

      self.emit(Instruction::LocalGet(src));
      self.emit(Instruction::Call(FN_RC_DROP));
      self.emit(Instruction::LocalGet(dst));
      return Ok(());
    }

    let arity = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(src));
    self.emit(Instruction::I32Load(mem_i32(12)));
    self.emit(Instruction::LocalSet(arity));

    let total_slots = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(arity));
    self.emit(Instruction::I32Const(1));
    self.emit(Instruction::I32Add);
    self.emit(Instruction::LocalSet(total_slots));
    let idx_tmp = self.emit_checked_list_index(idx_f64, total_slots);

    // Slot 0 is the enum tag; `&enum:assoc` updates payload slots `1..=arity` (or tag if `idx == 0` and Tag).
    if !matches!(val_eff.as_ref(), CalcitTypeAnnotation::Tag) {
      self.emit(Instruction::LocalGet(idx_tmp));
      self.emit(Instruction::I32Eqz);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      self.emit(Instruction::Unreachable);
      self.emit(Instruction::End);
      self.block_depth -= 1;
    }

    let total_bytes = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(arity));
    self.emit(Instruction::I32Const(4));
    self.emit(Instruction::I32Shl);
    self.emit(Instruction::I32Const(16));
    self.emit(Instruction::I32Add);
    self.emit(Instruction::LocalSet(total_bytes));

    let dst = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(total_bytes));
    self.emit(Instruction::Call(FN_ALLOC));
    self.emit(Instruction::LocalTee(dst));
    self.emit(Instruction::LocalGet(src));
    self.emit(Instruction::I32Load(mem_i32(4)));
    self.emit(Instruction::I32Store(mem_i32(4)));
    self.emit(Instruction::LocalGet(dst));
    self.emit(Instruction::LocalGet(src));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::I32Store(mem_i32(8)));
    self.emit(Instruction::LocalGet(dst));
    self.emit(Instruction::LocalGet(arity));
    self.emit(Instruction::I32Store(mem_i32(12)));

    let j_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(j_tmp));
    self.emit(Instruction::Block(BlockType::Empty));
    self.emit(Instruction::Loop(BlockType::Empty));
    self.block_depth += 2;
    {
      self.emit(Instruction::LocalGet(j_tmp));
      self.emit(Instruction::LocalGet(arity));
      self.emit(Instruction::I32GeU);
      self.emit(Instruction::BrIf(1));

      let off = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(j_tmp));
      self.emit(Instruction::I32Const(4));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::LocalSet(off));

      let s_addr = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(src));
      self.emit(Instruction::LocalGet(off));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalSet(s_addr));

      let d_addr = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(dst));
      self.emit(Instruction::LocalGet(off));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalSet(d_addr));

      self.emit(Instruction::LocalGet(j_tmp));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalGet(idx_tmp));
      self.emit(Instruction::I32Eq);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      {
        self.emit(Instruction::LocalGet(d_addr));
        self.emit(Instruction::I32Const(val_any_tag));
        self.emit(Instruction::I32Store(mem_i32(16)));
        self.emit(Instruction::LocalGet(d_addr));
        self.emit(Instruction::I32Const(i32::from(val_is_heap)));
        self.emit(Instruction::I32Store(mem_i32(20)));
        self.emit(Instruction::LocalGet(d_addr));
        self.emit(Instruction::LocalGet(val_tmp));
        self.emit_store_slot(24, val_vt);
      }
      self.emit(Instruction::Else);
      {
        self.emit(Instruction::LocalGet(s_addr));
        self.emit(Instruction::I32Load(mem_i32(20)));
        self.emit(Instruction::If(BlockType::Empty));
        self.block_depth += 1;
        self.emit(Instruction::LocalGet(s_addr));
        self.emit(Instruction::I32Load(mem_i32(24)));
        self.emit(Instruction::Call(FN_RC_DUP));
        self.emit(Instruction::End);
        self.block_depth -= 1;

        self.emit(Instruction::LocalGet(d_addr));
        self.emit(Instruction::LocalGet(s_addr));
        self.emit(Instruction::I32Load(mem_i32(16)));
        self.emit(Instruction::I32Store(mem_i32(16)));
        self.emit(Instruction::LocalGet(d_addr));
        self.emit(Instruction::LocalGet(s_addr));
        self.emit(Instruction::I32Load(mem_i32(20)));
        self.emit(Instruction::I32Store(mem_i32(20)));
        self.emit(Instruction::LocalGet(d_addr));
        self.emit(Instruction::LocalGet(s_addr));
        self.emit(Instruction::I64Load(mem_f64(24)));
        self.emit(Instruction::I64Store(mem_f64(24)));
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;

      self.emit(Instruction::LocalGet(j_tmp));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalSet(j_tmp));
      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

    if matches!(val_eff.as_ref(), CalcitTypeAnnotation::Tag) && val_vt == ValType::I32 {
      self.emit(Instruction::LocalGet(idx_tmp));
      self.emit(Instruction::I32Eqz);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      self.emit(Instruction::LocalGet(dst));
      self.emit(Instruction::LocalGet(val_tmp));
      self.emit(Instruction::I32Store(mem_i32(8)));
      self.emit(Instruction::End);
      self.block_depth -= 1;
    }

    self.emit(Instruction::LocalGet(src));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(dst));
    Ok(())
  }

  pub(super) fn emit_enum_contains(
    &mut self,
    receiver: &PerceusExpr,
    key_expr: &PerceusExpr,
    require_integer: bool,
  ) -> Result<(), PerceusCodegenError> {
    let recv_eff = self.effective_type(receiver);
    let key_eff = self.effective_type(key_expr);
    let key_vt = wasm_val_type(key_eff.as_ref());
    let key_is_heap = effective_ownership(key_expr.ownership, key_eff.as_ref()).is_heap_managed() && key_vt == ValType::I32;

    // Evaluate receiver then key in source order so side effects happen before type trap!
    self.emit_expr(receiver)?;
    let r_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(r_tmp));
    self.emit_expr(key_expr)?;
    let k_tmp = self.alloc_local(key_vt);
    self.emit(Instruction::LocalSet(k_tmp));

    if !matches!(key_eff.as_ref(), CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_)) {
      self.emit(Instruction::LocalGet(r_tmp));
      self.emit(Instruction::Call(FN_RC_DROP));
      if key_is_heap {
        self.emit(Instruction::LocalGet(k_tmp));
        self.emit(Instruction::Call(FN_RC_DROP));
      }
      self.emit(Instruction::Unreachable);
      return Ok(());
    }

    let count_i = self.alloc_local(ValType::I32);
    if is_anonymous_enum_type_or_def(None, recv_eff.as_ref()) {
      self.emit_runtime_enum_slot_count(r_tmp, count_i);
    } else {
      let e_layout = self.resolve_enum_layout(None, recv_eff.as_ref(), None)?;
      let v_idx = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(r_tmp));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::LocalSet(v_idx));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::LocalSet(count_i));
      for (vi, v) in e_layout.variants.iter().enumerate() {
        self.emit(Instruction::LocalGet(v_idx));
        self.emit(Instruction::I32Const(vi as i32));
        self.emit(Instruction::I32Eq);
        self.emit(Instruction::If(BlockType::Empty));
        self.block_depth += 1;
        self.emit(Instruction::I32Const((1 + v.payloads.len()) as i32));
        self.emit(Instruction::LocalSet(count_i));
        self.emit(Instruction::End);
        self.block_depth -= 1;
      }
    }

    self.emit(Instruction::LocalGet(r_tmp));
    self.emit(Instruction::Call(FN_RC_DROP));

    self.emit(Instruction::LocalGet(k_tmp));
    self.emit(Instruction::F64Const(Ieee64::from(0.0)));
    self.emit(Instruction::F64Ge);

    self.emit(Instruction::LocalGet(k_tmp));
    self.emit(Instruction::LocalGet(count_i));
    self.emit(Instruction::F64ConvertI32U);
    self.emit(Instruction::F64Lt);
    self.emit(Instruction::I32And);

    if require_integer {
      self.emit(Instruction::LocalGet(k_tmp));
      self.emit(Instruction::LocalGet(k_tmp));
      self.emit(Instruction::F64Trunc);
      self.emit(Instruction::F64Eq);
      self.emit(Instruction::I32And);
    }
    Ok(())
  }

  pub(super) fn emit_struct_to_map(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    struct_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let s_eff = self.effective_type(struct_expr);
    let s_layout = self.resolve_struct_layout(None, s_eff.as_ref(), None)?;
    let out_v_ty = extract_map_kv_types(expr_ty).map(|(_, vt)| vt).unwrap_or_else(|| {
      s_layout
        .fields
        .first()
        .map(|f| f.ty.clone())
        .unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Any))
    });
    let boxes_to_any = matches!(out_v_ty.as_ref(), CalcitTypeAnnotation::Any | CalcitTypeAnnotation::Dynamic);
    let out_v_vt = if boxes_to_any {
      ValType::I32
    } else {
      wasm_val_type(out_v_ty.as_ref())
    };
    let out_v_heap = boxes_to_any || (classify_ownership(out_v_ty.as_ref()).is_heap_managed() && out_v_vt == ValType::I32);

    self.emit_expr(struct_expr)?;
    let s_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(s_tmp));

    let desc_id = map_desc_id(false, out_v_heap);
    let cap = s_layout.fields.len() as i32;
    let total_bytes = (16 + cap * 16).max(MIN_ALLOC_BYTES);
    let size_tag = compute_header_size_tag(total_bytes);
    let kind_and_size = (size_tag << 16) | (desc_id & 0xFFFF);

    let mut map_ptr = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(total_bytes));
    self.emit(Instruction::Call(FN_ALLOC));
    self.emit(Instruction::LocalTee(map_ptr));
    self.emit(Instruction::I32Const(kind_and_size));
    self.emit(Instruction::I32Store(mem_i32(4)));
    self.emit(Instruction::LocalGet(map_ptr));
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::I32Store(mem_i32(8)));
    self.emit(Instruction::LocalGet(map_ptr));
    self.emit(Instruction::I32Const(cap));
    self.emit(Instruction::I32Store(mem_i32(12)));

    let effective_val_ty = if boxes_to_any {
      CalcitTypeAnnotation::Any
    } else {
      out_v_ty.as_ref().clone()
    };

    for (fi, f) in s_layout.fields.iter().enumerate() {
      let k_local = self.alloc_local(ValType::I32);
      let tid = s_layout.field_tag_ids.get(fi).copied().unwrap_or(0);
      self.emit(Instruction::I32Const(tid));
      self.emit(Instruction::LocalSet(k_local));

      let raw_v = self.alloc_local(f.val_type);
      self.emit(Instruction::LocalGet(s_tmp));
      self.emit_load_slot(s_layout.field_offset(fi), f.val_type);
      self.emit(Instruction::LocalSet(raw_v));
      if f.ownership.is_heap_managed() && f.val_type == ValType::I32 {
        self.emit(Instruction::LocalGet(raw_v));
        self.emit(Instruction::Call(FN_RC_DUP));
      }

      let v_local = if boxes_to_any && !matches!(f.ty.as_ref(), CalcitTypeAnnotation::Any | CalcitTypeAnnotation::Dynamic) {
        let any_tag = self.registry.lookup_any_type_id(f.ty.as_ref(), "").unwrap_or(0);
        let is_h = f.ownership.is_heap_managed() && f.val_type == ValType::I32;
        let bx = self.alloc_local(ValType::I32);
        self.emit(Instruction::I32Const(BOXED_EXISTENTIAL_BYTES));
        self.emit(Instruction::Call(FN_ALLOC));
        self.emit(Instruction::LocalTee(bx));
        self.emit(Instruction::I32Const(ANY_KIND_AND_SIZE));
        self.emit(Instruction::I32Store(mem_i32(4)));
        self.emit(Instruction::LocalGet(bx));
        self.emit(Instruction::I32Const(any_tag));
        self.emit(Instruction::I32Store(mem_i32(8)));
        self.emit(Instruction::LocalGet(bx));
        self.emit(Instruction::I32Const(i32::from(is_h)));
        self.emit(Instruction::I32Store(mem_i32(12)));
        self.emit(Instruction::LocalGet(bx));
        self.emit(Instruction::LocalGet(raw_v));
        self.emit_store_slot(16, f.val_type);
        bx
      } else {
        raw_v
      };

      map_ptr = self.emit_map_put_kv(map_ptr, k_local, v_local, &CalcitTypeAnnotation::Tag, &effective_val_ty, false)?;
    }

    self.emit(Instruction::LocalGet(s_tmp));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(map_ptr));
    Ok(())
  }

  pub(super) fn emit_struct_get_name(&mut self, struct_expr: &PerceusExpr) -> Result<(), PerceusCodegenError> {
    let s_eff = self.effective_type(struct_expr);
    let s_layout = self.resolve_struct_layout(None, s_eff.as_ref(), None)?;
    let name_tag_id = s_layout.short_name_tag_id;
    self.emit_expr(struct_expr)?;
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::I32Const(name_tag_id));
    Ok(())
  }

  pub(super) fn emit_struct_field_tag(&mut self, struct_expr: &PerceusExpr, idx_expr: &PerceusExpr) -> Result<(), PerceusCodegenError> {
    let s_eff = self.effective_type(struct_expr);
    let s_layout = self.resolve_struct_layout(None, s_eff.as_ref(), None)?;
    let field_tag_ids = s_layout.field_tag_ids.clone();

    self.emit_expr(struct_expr)?;
    let s_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(s_tmp));
    self.emit_expr(idx_expr)?;
    let idx_f64 = self.alloc_local(ValType::F64);
    self.emit(Instruction::LocalSet(idx_f64));

    let len_const = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(field_tag_ids.len() as i32));
    self.emit(Instruction::LocalSet(len_const));
    let idx_tmp = self.emit_checked_list_index(idx_f64, len_const);

    let out = self.alloc_local(ValType::I32);
    let mut opened = 0usize;
    for (fi, &tid) in field_tag_ids.iter().enumerate() {
      self.emit(Instruction::LocalGet(idx_tmp));
      self.emit(Instruction::I32Const(fi as i32));
      self.emit(Instruction::I32Eq);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      self.emit(Instruction::I32Const(tid));
      self.emit(Instruction::LocalSet(out));
      self.emit(Instruction::Else);
      opened += 1;
    }
    self.emit(Instruction::Unreachable);
    for _ in 0..opened {
      self.emit(Instruction::End);
      self.block_depth -= 1;
    }

    self.emit(Instruction::LocalGet(s_tmp));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(out));
    Ok(())
  }

  pub(super) fn emit_struct_matches(&mut self, a_expr: &PerceusExpr, b_expr: &PerceusExpr) -> Result<(), PerceusCodegenError> {
    let a_eff = self.effective_type(a_expr);
    let b_eff = self.effective_type(b_expr);
    let a_vt = wasm_val_type(a_eff.as_ref());
    let b_vt = wasm_val_type(b_eff.as_ref());
    let a_heap = effective_ownership(a_expr.ownership, a_eff.as_ref()).is_heap_managed() && a_vt == ValType::I32;
    let b_heap = effective_ownership(b_expr.ownership, b_eff.as_ref()).is_heap_managed() && b_vt == ValType::I32;

    self.emit_expr(a_expr)?;
    let a_tmp = self.alloc_local(a_vt);
    self.emit(Instruction::LocalSet(a_tmp));
    self.emit_expr(b_expr)?;
    let b_tmp = self.alloc_local(b_vt);
    self.emit(Instruction::LocalSet(b_tmp));

    let is_struct_def_ty = |t: &CalcitTypeAnnotation| -> bool {
      matches!(t, CalcitTypeAnnotation::StructDef(_))
        || matches!(t, CalcitTypeAnnotation::Custom(c) if matches!(c.as_ref(), calcit_core::Calcit::Tag(tag) if tag.ref_str() == "struct-def"))
    };
    let is_any_struct_ty = |t: &CalcitTypeAnnotation| -> bool {
      matches!(t, CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::Any)
        || matches!(t, CalcitTypeAnnotation::Custom(c) if matches!(c.as_ref(), calcit_core::Calcit::Tag(tag) if tag.ref_str() == "struct"))
    };

    // Helper: emit `struct_def_id` (0 if not a struct) for a runtime struct/StructDef operand.
    let emit_struct_def_id = |cg: &mut Self, eff: &CalcitTypeAnnotation, tmp: u32, is_heap: bool| -> Option<u32> {
      if let Ok(layout) = cg.resolve_struct_layout(None, eff, None) {
        let id_loc = cg.alloc_local(ValType::I32);
        cg.emit(Instruction::I32Const(layout.struct_def_id));
        cg.emit(Instruction::LocalSet(id_loc));
        return Some(id_loc);
      }
      if is_struct_def_ty(eff) {
        return Some(tmp);
      }
      if is_heap && is_any_struct_ty(eff) {
        let desc = cg.alloc_local(ValType::I32);
        let id_loc = cg.alloc_local(ValType::I32);
        cg.emit(Instruction::I32Const(0));
        cg.emit(Instruction::LocalSet(id_loc));
        cg.emit(Instruction::LocalGet(tmp));
        cg.emit(Instruction::I32Load(mem_i32(4)));
        cg.emit(Instruction::I32Const(0xFFFF));
        cg.emit(Instruction::I32And);
        cg.emit(Instruction::LocalSet(desc));
        let layouts: Vec<(i32, i32)> = cg.registry.structs.iter().map(|s| (s.desc_id, s.struct_def_id)).collect();
        for (d_id, s_id) in layouts {
          cg.emit(Instruction::LocalGet(desc));
          cg.emit(Instruction::I32Const(d_id));
          cg.emit(Instruction::I32Eq);
          cg.emit(Instruction::If(BlockType::Empty));
          cg.block_depth += 1;
          cg.emit(Instruction::I32Const(s_id));
          cg.emit(Instruction::LocalSet(id_loc));
          cg.emit(Instruction::End);
          cg.block_depth -= 1;
        }
        return Some(id_loc);
      }
      None
    };

    let res_local = self.alloc_local(ValType::I32);
    let a_id_opt = emit_struct_def_id(self, a_eff.as_ref(), a_tmp, a_heap);
    let b_id_opt = emit_struct_def_id(self, b_eff.as_ref(), b_tmp, b_heap);
    if let (Some(a_id), Some(b_id)) = (a_id_opt, b_id_opt) {
      self.emit(Instruction::LocalGet(a_id));
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::I32Ne);
      self.emit(Instruction::LocalGet(a_id));
      self.emit(Instruction::LocalGet(b_id));
      self.emit(Instruction::I32Eq);
      self.emit(Instruction::I32And);
      self.emit(Instruction::LocalSet(res_local));
    } else {
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::LocalSet(res_local));
    }

    if a_heap {
      self.emit(Instruction::LocalGet(a_tmp));
      self.emit(Instruction::Call(FN_RC_DROP));
    }
    if b_heap {
      self.emit(Instruction::LocalGet(b_tmp));
      self.emit(Instruction::Call(FN_RC_DROP));
    }
    self.emit(Instruction::LocalGet(res_local));
    Ok(())
  }

  pub(super) fn emit_struct_definition(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    struct_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let s_eff = self.effective_type(struct_expr);
    let s_layout = self.resolve_struct_layout(None, s_eff.as_ref(), None)?;
    let def_id = s_layout.struct_def_id;
    let opt_layout = self.resolve_enum_layout(None, expr_ty, None)?;
    let some_idx = opt_layout
      .resolve_variant_index(&EdnTag::new("some"), Some(0))
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "Option layout missing `:some`"))?;
    let none_idx = opt_layout
      .resolve_variant_index(&EdnTag::new("none"), Some(1))
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "Option layout missing `:none`"))?;

    self.emit_expr(struct_expr)?;
    self.emit(Instruction::Call(FN_RC_DROP));

    let ptr = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(opt_layout.total_bytes));
    self.emit(Instruction::Call(FN_ALLOC));
    self.emit(Instruction::LocalTee(ptr));
    self.emit(Instruction::I32Const(opt_layout.kind_and_size));
    self.emit(Instruction::I32Store(mem_i32(4)));
    if def_id > 0 {
      self.emit(Instruction::LocalGet(ptr));
      self.emit(Instruction::I32Const(some_idx as i32));
      self.emit(Instruction::I32Store(mem_i32(8)));
      self.emit(Instruction::LocalGet(ptr));
      self.emit(Instruction::I32Const(def_id));
      self.emit(Instruction::I32Store(mem_i32(EnumLayout::payload_offset(0))));
    } else {
      self.emit(Instruction::LocalGet(ptr));
      self.emit(Instruction::I32Const(none_idx as i32));
      self.emit(Instruction::I32Store(mem_i32(8)));
    }
    self.emit(Instruction::LocalGet(ptr));
    Ok(())
  }

  pub(super) fn emit_struct_contains_field(
    &mut self,
    struct_expr: &PerceusExpr,
    key_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let s_eff = self.effective_type(struct_expr);
    let k_eff = self.effective_type(key_expr);
    let k_vt = wasm_val_type(k_eff.as_ref());
    let k_heap = effective_ownership(key_expr.ownership, k_eff.as_ref()).is_heap_managed() && k_vt == ValType::I32;
    let s_layout = self.resolve_struct_layout(None, s_eff.as_ref(), None)?;
    let field_tag_ids = s_layout.field_tag_ids.clone();

    self.emit_expr(struct_expr)?;
    let s_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(s_tmp));
    self.emit_expr(key_expr)?;
    let k_tmp = self.alloc_local(k_vt);
    self.emit(Instruction::LocalSet(k_tmp));

    self.emit(Instruction::LocalGet(s_tmp));
    self.emit(Instruction::Call(FN_RC_DROP));
    if k_heap {
      self.emit(Instruction::LocalGet(k_tmp));
      self.emit(Instruction::Call(FN_RC_DROP));
    }

    if !matches!(k_eff.as_ref(), CalcitTypeAnnotation::Tag) {
      self.emit(Instruction::I32Const(0));
      return Ok(());
    }

    if field_tag_ids.is_empty() {
      self.emit(Instruction::I32Const(0));
      return Ok(());
    }
    for (i, &tid) in field_tag_ids.iter().enumerate() {
      self.emit(Instruction::LocalGet(k_tmp));
      self.emit(Instruction::I32Const(tid));
      self.emit(Instruction::I32Eq);
      if i > 0 {
        self.emit(Instruction::I32Or);
      }
    }
    Ok(())
  }

  pub(super) fn emit_struct_try_with(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    args: &[PerceusExpr],
  ) -> Result<(), PerceusCodegenError> {
    if args.len() < 3 || !(args.len() - 1).is_multiple_of(2) {
      return Err(PerceusCodegenError::new(
        self.owner,
        format!(
          "`&struct:try-with` expects a struct and one or more key/value pairs, got {} argument(s)",
          args.len()
        ),
      ));
    }
    let res_layout = self.resolve_enum_layout(None, expr_ty, None)?;
    let ok_idx = res_layout
      .resolve_variant_index(&EdnTag::new("ok"), None)
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "Result layout missing `:ok` variant"))?;
    let err_idx = res_layout
      .resolve_variant_index(&EdnTag::new("err"), None)
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "Result layout missing `:err` variant"))?;
    let ok_payload_vt = res_layout.variants[ok_idx]
      .payloads
      .first()
      .map(|(vt, _)| *vt)
      .unwrap_or(ValType::I32);

    let s_eff = self.effective_type(&args[0]);
    let s_vt = wasm_val_type(s_eff.as_ref());
    let s_heap = effective_ownership(args[0].ownership, s_eff.as_ref()).is_heap_managed() && s_vt == ValType::I32;

    self.emit_expr(&args[0])?;
    let cur_struct = self.alloc_local(s_vt);
    self.emit(Instruction::LocalSet(cur_struct));

    let pair_count = (args.len() - 1) / 2;
    struct PairTmp {
      k_local: u32,
      k_eff: Arc<CalcitTypeAnnotation>,
      k_heap: bool,
      v_local: u32,
      v_eff: Arc<CalcitTypeAnnotation>,
      v_vt: ValType,
      v_heap: bool,
    }
    let mut pairs = Vec::with_capacity(pair_count);
    for j in 0..pair_count {
      let k_expr = &args[1 + j * 2];
      let v_expr = &args[2 + j * 2];
      let k_eff = self.effective_type(k_expr);
      let k_vt = wasm_val_type(k_eff.as_ref());
      let k_heap = effective_ownership(k_expr.ownership, k_eff.as_ref()).is_heap_managed() && k_vt == ValType::I32;
      let v_eff = self.effective_type(v_expr);
      let v_vt = wasm_val_type(v_eff.as_ref());
      let v_heap = effective_ownership(v_expr.ownership, v_eff.as_ref()).is_heap_managed() && v_vt == ValType::I32;

      self.emit_expr(k_expr)?;
      let k_local = self.alloc_local(k_vt);
      self.emit(Instruction::LocalSet(k_local));

      self.emit_expr(v_expr)?;
      let v_local = self.alloc_local(v_vt);
      self.emit(Instruction::LocalSet(v_local));

      pairs.push(PairTmp {
        k_local,
        k_eff,
        k_heap,
        v_local,
        v_eff,
        v_vt,
        v_heap,
      });
    }

    let emit_result_err = |cg: &mut Self, msg: &[u8]| {
      let (src_addr, byte_len) = cg.registry.lookup_string(msg);
      cg.emit(Instruction::I32Const(src_addr));
      cg.emit(Instruction::I32Const(byte_len));
      cg.emit(Instruction::Call(FN_STR_FROM_RODATA));
      let msg_ptr = cg.alloc_local(ValType::I32);
      cg.emit(Instruction::LocalSet(msg_ptr));

      let ptr = cg.alloc_local(ValType::I32);
      cg.emit(Instruction::I32Const(res_layout.total_bytes));
      cg.emit(Instruction::Call(FN_ALLOC));
      cg.emit(Instruction::LocalTee(ptr));
      cg.emit(Instruction::I32Const(res_layout.kind_and_size));
      cg.emit(Instruction::I32Store(mem_i32(4)));
      cg.emit(Instruction::LocalGet(ptr));
      cg.emit(Instruction::I32Const(err_idx as i32));
      cg.emit(Instruction::I32Store(mem_i32(8)));
      cg.emit(Instruction::LocalGet(ptr));
      cg.emit(Instruction::LocalGet(msg_ptr));
      cg.emit_store_slot(EnumLayout::payload_offset(0), ValType::I32);
      cg.emit(Instruction::LocalGet(ptr));
    };

    let drop_pairs = |cg: &mut Self, pairs: &[PairTmp]| {
      for p in pairs {
        if p.k_heap {
          cg.emit(Instruction::LocalGet(p.k_local));
          cg.emit(Instruction::Call(FN_RC_DROP));
        }
        if p.v_heap {
          cg.emit(Instruction::LocalGet(p.v_local));
          cg.emit(Instruction::Call(FN_RC_DROP));
        }
      }
    };

    let s_def_opt = match s_eff.as_ref() {
      CalcitTypeAnnotation::Struct(_, _) | CalcitTypeAnnotation::StructValue(_) | CalcitTypeAnnotation::TypeRef(_, _) => {
        s_eff.resolve_to_struct()
      }
      _ => None,
    };
    let s_layout_opt = s_def_opt
      .as_ref()
      .and_then(|_| self.resolve_struct_layout(None, s_eff.as_ref(), None).ok())
      .filter(|layout| layout.base_key != "calcit.core/Tuple");
    let (Some(s_def), Some(s_layout)) = (s_def_opt, s_layout_opt) else {
      if s_heap {
        self.emit(Instruction::LocalGet(cur_struct));
        self.emit(Instruction::Call(FN_RC_DROP));
      }
      drop_pairs(self, &pairs);
      emit_result_err(self, b"&struct:try-with requires a struct value as prototype");
      return Ok(());
    };
    let applied_args = extract_applied_type_args(s_eff.as_ref());
    let mut generic_bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();
    for (g, arg) in s_def.generics.iter().zip(applied_args.iter()) {
      generic_bindings.insert(g.clone(), arg.clone());
    }
    let semantic_field_types: Vec<Arc<CalcitTypeAnnotation>> = s_layout
      .fields
      .iter()
      .map(|f| {
        s_def
          .fields
          .iter()
          .position(|sf| sf == &f.tag)
          .and_then(|pos| s_def.field_types.get(pos))
          .map(|ft| {
            if generic_bindings.is_empty() {
              ft.clone()
            } else {
              ft.substitute_type_vars(&generic_bindings)
            }
          })
          .unwrap_or_else(|| f.ty.clone())
      })
      .collect();

    if pairs
      .iter()
      .any(|p| !matches!(p.k_eff.as_ref(), CalcitTypeAnnotation::Tag | CalcitTypeAnnotation::String))
    {
      if s_heap {
        self.emit(Instruction::LocalGet(cur_struct));
        self.emit(Instruction::Call(FN_RC_DROP));
      }
      drop_pairs(self, &pairs);
      emit_result_err(self, b"&struct:try-with requires field in string/tag");
      return Ok(());
    }

    // Track error code: 0 = ok, 1 = unexpected field, 2 = field type mismatch.
    let err_code = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(err_code));

    self.emit(Instruction::Block(BlockType::Empty));
    for p in &pairs {
      self.emit(Instruction::Block(BlockType::Empty));
      for (f_idx, field) in s_layout.fields.iter().enumerate() {
        if matches!(p.k_eff.as_ref(), CalcitTypeAnnotation::Tag) {
          self.emit(Instruction::LocalGet(p.k_local));
          self.emit(Instruction::I32Const(s_layout.field_tag_ids[f_idx]));
          self.emit(Instruction::I32Eq);
        } else {
          let (f_addr, f_len) = self.registry.lookup_string(field.tag.ref_str().as_bytes());
          self.emit(Instruction::I32Const(f_addr));
          self.emit(Instruction::I32Const(f_len));
          self.emit(Instruction::Call(FN_STR_FROM_RODATA));
          let f_str = self.alloc_local(ValType::I32);
          self.emit(Instruction::LocalTee(f_str));
          self.emit(Instruction::LocalGet(p.k_local));
          self.emit(Instruction::Call(FN_STR_EQ_BORROW));
          let eq_tmp = self.alloc_local(ValType::I32);
          self.emit(Instruction::LocalSet(eq_tmp));
          self.emit(Instruction::LocalGet(f_str));
          self.emit(Instruction::Call(FN_RC_DROP));
          self.emit(Instruction::LocalGet(eq_tmp));
        }
        self.emit(Instruction::If(BlockType::Empty));
        let semantic_ty = &semantic_field_types[f_idx];
        let compatible = p.v_vt == field.val_type
          && (matches!(semantic_ty.as_ref(), CalcitTypeAnnotation::Dynamic)
            || (!semantic_ty.contains_type_var() && p.v_eff.as_ref().is_proven_for(semantic_ty.as_ref())));
        if compatible {
          let dst_ptr = self.alloc_local(ValType::I32);
          self.emit(Instruction::I32Const(s_layout.total_bytes));
          self.emit(Instruction::Call(FN_ALLOC));
          self.emit(Instruction::LocalTee(dst_ptr));
          self.emit(Instruction::I32Const(s_layout.kind_and_size));
          self.emit(Instruction::I32Store(mem_i32(4)));

          for (i, fld) in s_layout.fields.iter().enumerate() {
            let offset = s_layout.field_offset(i);
            if i == f_idx {
              self.emit(Instruction::LocalGet(dst_ptr));
              self.emit(Instruction::LocalGet(p.v_local));
              if fld.ownership.is_heap_managed() {
                self.emit(Instruction::Call(FN_RC_DUP));
                self.emit(Instruction::LocalGet(p.v_local));
              }
              self.emit_store_slot(offset, fld.val_type);
            } else {
              self.emit(Instruction::LocalGet(dst_ptr));
              self.emit(Instruction::LocalGet(cur_struct));
              self.emit_load_slot(offset, fld.val_type);
              if fld.ownership.is_heap_managed() {
                let copy_tmp = self.alloc_local(ValType::I32);
                self.emit(Instruction::LocalTee(copy_tmp));
                self.emit(Instruction::Call(FN_RC_DUP));
                self.emit(Instruction::LocalGet(copy_tmp));
              }
              self.emit_store_slot(offset, fld.val_type);
            }
          }
          self.emit(Instruction::LocalGet(cur_struct));
          self.emit(Instruction::Call(FN_RC_DROP));
          self.emit(Instruction::LocalGet(dst_ptr));
          self.emit(Instruction::LocalSet(cur_struct));
          // Matched and updated; break out of inner pair block to next pair.
          self.emit(Instruction::Br(1));
        } else {
          self.emit(Instruction::I32Const(2));
          self.emit(Instruction::LocalSet(err_code));
          // Type mismatch; break out of outer block.
          self.emit(Instruction::Br(2));
        }
        self.emit(Instruction::End);
      }
      // No field matched.
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::LocalSet(err_code));
      self.emit(Instruction::Br(1));
      self.emit(Instruction::End);
    }
    self.emit(Instruction::End);

    drop_pairs(self, &pairs);

    self.emit(Instruction::LocalGet(err_code));
    self.emit(Instruction::I32Eqz);
    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    // Ok(cur_struct)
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
    self.emit(Instruction::LocalGet(cur_struct));
    self.emit_store_slot(EnumLayout::payload_offset(0), ok_payload_vt);
    self.emit(Instruction::LocalGet(ptr));
    self.emit(Instruction::Else);
    // Error: drop cur_struct and emit Result :err
    self.emit(Instruction::LocalGet(cur_struct));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(err_code));
    self.emit(Instruction::I32Const(2));
    self.emit(Instruction::I32Eq);
    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    emit_result_err(self, b"&struct:try-with field type mismatch");
    self.emit(Instruction::Else);
    emit_result_err(self, b"&struct:try-with unexpected field");
    self.emit(Instruction::End);
    self.emit(Instruction::End);

    Ok(())
  }

  pub(super) fn emit_core_update(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    coll_expr: &PerceusExpr,
    key_expr: &PerceusExpr,
    fn_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let coll_eff = self.effective_type(coll_expr);
    let fn_eff = self.effective_type(fn_expr);
    let fn_sig = fn_eff
      .resolve_to_fn()
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "`update` requires a function callback"))?;

    if is_anonymous_enum_type_or_def(None, coll_eff.as_ref()) {
      let in_arg_ty = fn_sig
        .arg_types
        .first()
        .cloned()
        .unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Any));
      let in_boxes_any = matches!(in_arg_ty.as_ref(), CalcitTypeAnnotation::Any | CalcitTypeAnnotation::Dynamic);
      let in_vt = wasm_val_type(in_arg_ty.as_ref());

      let ret_ty = fn_sig.return_type.clone();
      let ret_is_any = matches!(ret_ty.as_ref(), CalcitTypeAnnotation::Any | CalcitTypeAnnotation::Dynamic);
      let ret_vt = wasm_val_type(ret_ty.as_ref());
      let ret_is_heap = classify_ownership(ret_ty.as_ref()).is_heap_managed() && ret_vt == ValType::I32;
      let ret_any_tag = self.registry.lookup_any_type_id(ret_ty.as_ref(), "").unwrap_or(0);

      self.emit_expr(coll_expr)?;
      let src = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalSet(src));
      self.emit_expr(key_expr)?;
      let idx_f64 = self.alloc_local(ValType::F64);
      self.emit(Instruction::LocalSet(idx_f64));
      self.emit_expr(fn_expr)?;
      let fn_tmp = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalSet(fn_tmp));

      let arity = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(src));
      self.emit(Instruction::I32Load(mem_i32(12)));
      self.emit(Instruction::LocalSet(arity));

      let total_slots = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(arity));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalSet(total_slots));
      let idx_tmp = self.emit_checked_list_index(idx_f64, total_slots);

      // `update` on enum updates payload slots `1..=arity`; slot 0 is the tag.
      self.emit(Instruction::LocalGet(idx_tmp));
      self.emit(Instruction::I32Eqz);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      self.emit(Instruction::Unreachable);
      self.emit(Instruction::End);
      self.block_depth -= 1;

      let slot_addr = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(src));
      self.emit(Instruction::LocalGet(idx_tmp));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Sub);
      self.emit(Instruction::I32Const(4));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalSet(slot_addr));

      let cb_arg = self.alloc_local(in_vt);
      if in_boxes_any {
        let is_h = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalGet(slot_addr));
        self.emit(Instruction::I32Load(mem_i32(20)));
        self.emit(Instruction::LocalTee(is_h));
        self.emit(Instruction::If(BlockType::Empty));
        self.block_depth += 1;
        self.emit(Instruction::LocalGet(slot_addr));
        self.emit(Instruction::I32Load(mem_i32(24)));
        self.emit(Instruction::Call(FN_RC_DUP));
        self.emit(Instruction::End);
        self.block_depth -= 1;

        let bx = self.alloc_local(ValType::I32);
        self.emit(Instruction::I32Const(BOXED_EXISTENTIAL_BYTES));
        self.emit(Instruction::Call(FN_ALLOC));
        self.emit(Instruction::LocalTee(bx));
        self.emit(Instruction::I32Const(ANY_KIND_AND_SIZE));
        self.emit(Instruction::I32Store(mem_i32(4)));
        self.emit(Instruction::LocalGet(bx));
        self.emit(Instruction::LocalGet(slot_addr));
        self.emit(Instruction::I32Load(mem_i32(16)));
        self.emit(Instruction::I32Store(mem_i32(8)));
        self.emit(Instruction::LocalGet(bx));
        self.emit(Instruction::LocalGet(is_h));
        self.emit(Instruction::I32Store(mem_i32(12)));
        self.emit(Instruction::LocalGet(bx));
        self.emit(Instruction::LocalGet(slot_addr));
        self.emit(Instruction::I64Load(mem_f64(24)));
        self.emit(Instruction::I64Store(mem_f64(16)));
        self.emit(Instruction::LocalGet(bx));
        self.emit(Instruction::LocalSet(cb_arg));
      } else {
        self.emit(Instruction::LocalGet(slot_addr));
        self.emit_load_slot(24, in_vt);
        self.emit(Instruction::LocalSet(cb_arg));
        if in_vt == ValType::I32 {
          self.emit(Instruction::LocalGet(slot_addr));
          self.emit(Instruction::I32Load(mem_i32(20)));
          self.emit(Instruction::If(BlockType::Empty));
          self.block_depth += 1;
          self.emit(Instruction::LocalGet(cb_arg));
          self.emit(Instruction::Call(FN_RC_DUP));
          self.emit(Instruction::End);
          self.block_depth -= 1;
        }
      }

      let sig_idx = self.intern_sig(vec![ValType::I32, in_vt], vec![ret_vt]);
      self.emit(Instruction::LocalGet(fn_tmp));
      self.emit(Instruction::LocalGet(cb_arg));
      self.emit(Instruction::LocalGet(fn_tmp));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::CallIndirect {
        type_index: sig_idx,
        table_index: 0,
      });
      let new_val = self.alloc_local(ret_vt);
      self.emit(Instruction::LocalSet(new_val));

      let total_bytes = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(arity));
      self.emit(Instruction::I32Const(4));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Const(16));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalSet(total_bytes));

      let dst = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(total_bytes));
      self.emit(Instruction::Call(FN_ALLOC));
      self.emit(Instruction::LocalTee(dst));
      self.emit(Instruction::LocalGet(src));
      self.emit(Instruction::I32Load(mem_i32(4)));
      self.emit(Instruction::I32Store(mem_i32(4)));
      self.emit(Instruction::LocalGet(dst));
      self.emit(Instruction::LocalGet(src));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::I32Store(mem_i32(8)));
      self.emit(Instruction::LocalGet(dst));
      self.emit(Instruction::LocalGet(arity));
      self.emit(Instruction::I32Store(mem_i32(12)));

      let j_tmp = self.alloc_local(ValType::I32);
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::LocalSet(j_tmp));
      self.emit(Instruction::Block(BlockType::Empty));
      self.emit(Instruction::Loop(BlockType::Empty));
      self.block_depth += 2;
      {
        self.emit(Instruction::LocalGet(j_tmp));
        self.emit(Instruction::LocalGet(arity));
        self.emit(Instruction::I32GeU);
        self.emit(Instruction::BrIf(1));

        let off = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalGet(j_tmp));
        self.emit(Instruction::I32Const(4));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::LocalSet(off));

        let s_addr = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalGet(src));
        self.emit(Instruction::LocalGet(off));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(s_addr));

        let d_addr = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalGet(dst));
        self.emit(Instruction::LocalGet(off));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(d_addr));

        self.emit(Instruction::LocalGet(j_tmp));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(idx_tmp));
        self.emit(Instruction::I32Eq);
        self.emit(Instruction::If(BlockType::Empty));
        self.block_depth += 1;
        {
          if ret_is_any && ret_vt == ValType::I32 {
            // Unpack returned DESC_ANY cell into the enum slot and drop the wrapper!
            self.emit(Instruction::LocalGet(new_val));
            self.emit(Instruction::I32Load(mem_i32(12)));
            self.emit(Instruction::If(BlockType::Empty));
            self.block_depth += 1;
            self.emit(Instruction::LocalGet(new_val));
            self.emit(Instruction::I32Load(mem_i32(16)));
            self.emit(Instruction::Call(FN_RC_DUP));
            self.emit(Instruction::End);
            self.block_depth -= 1;

            self.emit(Instruction::LocalGet(d_addr));
            self.emit(Instruction::LocalGet(new_val));
            self.emit(Instruction::I32Load(mem_i32(8)));
            self.emit(Instruction::I32Store(mem_i32(16)));
            self.emit(Instruction::LocalGet(d_addr));
            self.emit(Instruction::LocalGet(new_val));
            self.emit(Instruction::I32Load(mem_i32(12)));
            self.emit(Instruction::I32Store(mem_i32(20)));
            self.emit(Instruction::LocalGet(d_addr));
            self.emit(Instruction::LocalGet(new_val));
            self.emit(Instruction::I64Load(mem_f64(16)));
            self.emit(Instruction::I64Store(mem_f64(24)));

            self.emit(Instruction::LocalGet(new_val));
            self.emit(Instruction::Call(FN_RC_DROP));
          } else {
            self.emit(Instruction::LocalGet(d_addr));
            self.emit(Instruction::I32Const(ret_any_tag));
            self.emit(Instruction::I32Store(mem_i32(16)));
            self.emit(Instruction::LocalGet(d_addr));
            self.emit(Instruction::I32Const(i32::from(ret_is_heap)));
            self.emit(Instruction::I32Store(mem_i32(20)));
            self.emit(Instruction::LocalGet(d_addr));
            self.emit(Instruction::LocalGet(new_val));
            self.emit_store_slot(24, ret_vt);
          }
        }
        self.emit(Instruction::Else);
        {
          self.emit(Instruction::LocalGet(s_addr));
          self.emit(Instruction::I32Load(mem_i32(20)));
          self.emit(Instruction::If(BlockType::Empty));
          self.block_depth += 1;
          self.emit(Instruction::LocalGet(s_addr));
          self.emit(Instruction::I32Load(mem_i32(24)));
          self.emit(Instruction::Call(FN_RC_DUP));
          self.emit(Instruction::End);
          self.block_depth -= 1;

          self.emit(Instruction::LocalGet(d_addr));
          self.emit(Instruction::LocalGet(s_addr));
          self.emit(Instruction::I32Load(mem_i32(16)));
          self.emit(Instruction::I32Store(mem_i32(16)));
          self.emit(Instruction::LocalGet(d_addr));
          self.emit(Instruction::LocalGet(s_addr));
          self.emit(Instruction::I32Load(mem_i32(20)));
          self.emit(Instruction::I32Store(mem_i32(20)));
          self.emit(Instruction::LocalGet(d_addr));
          self.emit(Instruction::LocalGet(s_addr));
          self.emit(Instruction::I64Load(mem_f64(24)));
          self.emit(Instruction::I64Store(mem_f64(24)));
        }
        self.emit(Instruction::End);
        self.block_depth -= 1;

        self.emit(Instruction::LocalGet(j_tmp));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(j_tmp));
        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;

      self.emit(Instruction::LocalGet(src));
      self.emit(Instruction::Call(FN_RC_DROP));
      self.emit(Instruction::LocalGet(dst));
      return Ok(());
    }

    if let Some(elem_ty) = extract_list_elem_type(coll_eff.as_ref()) {
      let in_ty = fn_sig
        .arg_types
        .first()
        .map(|p| merge_type_evidence(&elem_ty, p))
        .unwrap_or(elem_ty);
      let in_vt = wasm_val_type(in_ty.as_ref());
      let in_heap = classify_ownership(in_ty.as_ref()).is_heap_managed() && in_vt == ValType::I32;

      let out_elem_ty = extract_list_elem_type(expr_ty)
        .map(|et| merge_type_evidence(&et, &fn_sig.return_type))
        .unwrap_or_else(|| fn_sig.return_type.clone());
      let out_vt = wasm_val_type(out_elem_ty.as_ref());
      let out_heap = classify_ownership(out_elem_ty.as_ref()).is_heap_managed() && out_vt == ValType::I32;
      let desc_id = if out_heap { DESC_LIST_HEAP } else { DESC_LIST_SCALAR };

      self.emit_expr(coll_expr)?;
      let xs_tmp = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalSet(xs_tmp));
      self.emit_expr(key_expr)?;
      let idx_f64 = self.alloc_local(ValType::F64);
      self.emit(Instruction::LocalSet(idx_f64));
      self.emit_expr(fn_expr)?;
      let fn_tmp = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalSet(fn_tmp));

      let len_tmp = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(xs_tmp));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::LocalSet(len_tmp));

      let len_f64 = self.alloc_local(ValType::F64);
      self.emit(Instruction::LocalGet(len_tmp));
      self.emit(Instruction::F64ConvertI32U);
      self.emit(Instruction::LocalSet(len_f64));

      // `update` skips out-of-bounds / non-integer indices without calling `f` and returns `xs` unchanged.
      self.emit(Instruction::LocalGet(idx_f64));
      self.emit(Instruction::F64Const(Ieee64::from(0.0)));
      self.emit(Instruction::F64Ge);
      self.emit(Instruction::LocalGet(idx_f64));
      self.emit(Instruction::LocalGet(len_f64));
      self.emit(Instruction::F64Lt);
      self.emit(Instruction::I32And);
      self.emit(Instruction::LocalGet(idx_f64));
      self.emit(Instruction::LocalGet(idx_f64));
      self.emit(Instruction::F64Trunc);
      self.emit(Instruction::F64Eq);
      self.emit(Instruction::I32And);
      self.emit(Instruction::If(BlockType::Result(ValType::I32)));
      self.block_depth += 1;
      {
        let idx_tmp = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalGet(idx_f64));
        self.emit(Instruction::I32TruncF64S);
        self.emit(Instruction::LocalSet(idx_tmp));

        let old_v = self.alloc_local(in_vt);
        self.emit(Instruction::LocalGet(xs_tmp));
        self.emit(Instruction::LocalGet(idx_tmp));
        self.emit(Instruction::I32Const(3));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
        self.emit_load_slot(16, in_vt);
        self.emit(Instruction::LocalSet(old_v));
        if in_heap {
          self.emit(Instruction::LocalGet(old_v));
          self.emit(Instruction::Call(FN_RC_DUP));
        }

        let sig_idx = self.intern_sig(vec![ValType::I32, in_vt], vec![out_vt]);
        self.emit(Instruction::LocalGet(fn_tmp));
        self.emit(Instruction::LocalGet(old_v));
        self.emit(Instruction::LocalGet(fn_tmp));
        self.emit(Instruction::I32Load(mem_i32(8)));
        self.emit(Instruction::CallIndirect {
          type_index: sig_idx,
          table_index: 0,
        });
        let new_v = self.alloc_local(out_vt);
        self.emit(Instruction::LocalSet(new_v));

        let dst = self.emit_alloc_list_of_len(len_tmp, desc_id);
        let i_tmp = self.alloc_local(ValType::I32);
        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::LocalSet(i_tmp));
        self.emit(Instruction::Block(BlockType::Empty));
        self.emit(Instruction::Loop(BlockType::Empty));
        self.block_depth += 2;
        {
          self.emit(Instruction::LocalGet(i_tmp));
          self.emit(Instruction::LocalGet(len_tmp));
          self.emit(Instruction::I32GeU);
          self.emit(Instruction::BrIf(1));

          self.emit(Instruction::LocalGet(i_tmp));
          self.emit(Instruction::LocalGet(idx_tmp));
          self.emit(Instruction::I32Eq);
          self.emit(Instruction::If(BlockType::Empty));
          self.block_depth += 1;
          {
            self.emit(Instruction::LocalGet(dst));
            self.emit(Instruction::LocalGet(i_tmp));
            self.emit(Instruction::I32Const(3));
            self.emit(Instruction::I32Shl);
            self.emit(Instruction::I32Add);
            self.emit(Instruction::LocalGet(new_v));
            self.emit_store_slot(16, out_vt);
          }
          self.emit(Instruction::Else);
          {
            let v = self.alloc_local(out_vt);
            self.emit(Instruction::LocalGet(xs_tmp));
            self.emit(Instruction::LocalGet(i_tmp));
            self.emit(Instruction::I32Const(3));
            self.emit(Instruction::I32Shl);
            self.emit(Instruction::I32Add);
            self.emit_load_slot(16, out_vt);
            self.emit(Instruction::LocalSet(v));
            if out_heap {
              self.emit(Instruction::LocalGet(v));
              self.emit(Instruction::Call(FN_RC_DUP));
            }
            self.emit(Instruction::LocalGet(dst));
            self.emit(Instruction::LocalGet(i_tmp));
            self.emit(Instruction::I32Const(3));
            self.emit(Instruction::I32Shl);
            self.emit(Instruction::I32Add);
            self.emit(Instruction::LocalGet(v));
            self.emit_store_slot(16, out_vt);
          }
          self.emit(Instruction::End);
          self.block_depth -= 1;

          self.emit(Instruction::LocalGet(i_tmp));
          self.emit(Instruction::I32Const(1));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::LocalSet(i_tmp));
          self.emit(Instruction::Br(0));
        }
        self.emit(Instruction::End);
        self.emit(Instruction::End);
        self.block_depth -= 2;

        self.emit(Instruction::LocalGet(xs_tmp));
        self.emit(Instruction::Call(FN_RC_DROP));
        self.emit(Instruction::LocalGet(dst));
      }
      self.emit(Instruction::Else);
      {
        self.emit(Instruction::LocalGet(fn_tmp));
        self.emit(Instruction::Call(FN_RC_DROP));
        self.emit(Instruction::LocalGet(xs_tmp));
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;
      return Ok(());
    }

    if let Some((raw_k_ty, raw_v_ty)) = extract_map_kv_types(coll_eff.as_ref()) {
      let key_eff = self.effective_type(key_expr);
      let (out_k_ty, out_v_ty) = extract_map_kv_types(expr_ty).unwrap_or_else(|| (raw_k_ty.clone(), raw_v_ty.clone()));
      let k_ty = merge_type_evidence(&merge_type_evidence(&raw_k_ty, &out_k_ty), &key_eff);
      let v_ty_0 = merge_type_evidence(&raw_v_ty, &out_v_ty);
      let v_ty_1 = fn_sig.arg_types.first().map(|p| merge_type_evidence(&v_ty_0, p)).unwrap_or(v_ty_0);
      let v_ty = merge_type_evidence(&v_ty_1, &fn_sig.return_type);
      let k_vt = wasm_val_type(k_ty.as_ref());
      let k_heap = classify_ownership(k_ty.as_ref()).is_heap_managed() && k_vt == ValType::I32;
      let v_vt = wasm_val_type(v_ty.as_ref());
      let v_heap = classify_ownership(v_ty.as_ref()).is_heap_managed() && v_vt == ValType::I32;

      self.emit_expr(coll_expr)?;
      let map_tmp = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalSet(map_tmp));
      self.emit_expr(key_expr)?;
      let k_tmp = self.alloc_local(k_vt);
      self.emit(Instruction::LocalSet(k_tmp));
      self.emit_expr(fn_expr)?;
      let fn_tmp = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalSet(fn_tmp));

      let idx = self.alloc_local(ValType::I32);
      self.emit_map_find_index_with_depth(map_tmp, k_tmp, k_ty.as_ref(), 0)?;
      self.emit(Instruction::LocalTee(idx));
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::I32LtS);
      self.emit(Instruction::If(BlockType::Result(ValType::I32)));
      self.block_depth += 1;
      {
        self.emit(Instruction::LocalGet(fn_tmp));
        self.emit(Instruction::Call(FN_RC_DROP));
        if k_heap {
          self.emit(Instruction::LocalGet(k_tmp));
          self.emit(Instruction::Call(FN_RC_DROP));
        }
        self.emit(Instruction::LocalGet(map_tmp));
      }
      self.emit(Instruction::Else);
      {
        let old_v = self.alloc_local(v_vt);
        self.emit(Instruction::LocalGet(map_tmp));
        self.emit(Instruction::LocalGet(idx));
        self.emit(Instruction::I32Const(4));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
        self.emit_load_slot(24, v_vt);
        self.emit(Instruction::LocalSet(old_v));
        if v_heap {
          self.emit(Instruction::LocalGet(old_v));
          self.emit(Instruction::Call(FN_RC_DUP));
        }

        let sig_idx = self.intern_sig(vec![ValType::I32, v_vt], vec![v_vt]);
        self.emit(Instruction::LocalGet(fn_tmp));
        self.emit(Instruction::LocalGet(old_v));
        self.emit(Instruction::LocalGet(fn_tmp));
        self.emit(Instruction::I32Load(mem_i32(8)));
        self.emit(Instruction::CallIndirect {
          type_index: sig_idx,
          table_index: 0,
        });
        let new_v = self.alloc_local(v_vt);
        self.emit(Instruction::LocalSet(new_v));

        let next_map = self.emit_map_put_kv(map_tmp, k_tmp, new_v, k_ty.as_ref(), v_ty.as_ref(), true)?;
        self.emit(Instruction::LocalGet(next_map));
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;
      return Ok(());
    }

    Err(PerceusCodegenError::new(
      self.owner,
      format!("unsupported `update` target `{coll_eff:?}` in Perceus RC WASM prototype backend"),
    ))
  }

  pub(super) fn emit_decode_map_as(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    val_expr: &PerceusExpr,
    shape_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let val_eff = self.effective_type(val_expr);
    let shape_eff = self.effective_type(shape_expr);
    let shape_vt = wasm_val_type(shape_eff.as_ref());
    let shape_heap = effective_ownership(shape_expr.ownership, shape_eff.as_ref()).is_heap_managed() && shape_vt == ValType::I32;

    let out_vt = wasm_val_type(expr_ty);
    let out_heap = classify_ownership(expr_ty).is_heap_managed() && out_vt == ValType::I32;

    if matches!(val_eff.as_ref(), CalcitTypeAnnotation::Any | CalcitTypeAnnotation::Dynamic)
      && !matches!(expr_ty, CalcitTypeAnnotation::Any | CalcitTypeAnnotation::Dynamic)
    {
      self.emit_expr(val_expr)?;
      let bx = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalSet(bx));

      self.emit_expr(shape_expr)?;
      if shape_heap {
        self.emit(Instruction::Call(FN_RC_DROP));
      } else {
        self.emit(Instruction::Drop);
      }

      if let Some(expected_tag) = self.registry.lookup_any_type_id(expr_ty, "")
        && expected_tag != 0
      {
        self.emit(Instruction::LocalGet(bx));
        self.emit(Instruction::I32Load(mem_i32(8)));
        self.emit(Instruction::I32Const(expected_tag));
        self.emit(Instruction::I32Ne);
        self.emit(Instruction::If(BlockType::Empty));
        self.block_depth += 1;
        self.emit(Instruction::Unreachable);
        self.emit(Instruction::End);
        self.block_depth -= 1;
      }

      let out = self.alloc_local(out_vt);
      self.emit(Instruction::LocalGet(bx));
      self.emit_load_slot(16, out_vt);
      self.emit(Instruction::LocalSet(out));
      if out_heap {
        self.emit(Instruction::LocalGet(out));
        self.emit(Instruction::Call(FN_RC_DUP));
      }
      self.emit(Instruction::LocalGet(bx));
      self.emit(Instruction::Call(FN_RC_DROP));
      self.emit(Instruction::LocalGet(out));
      return Ok(());
    }

    self.emit_expr(val_expr)?;
    let out = self.alloc_local(out_vt);
    self.emit(Instruction::LocalSet(out));
    self.emit_expr(shape_expr)?;
    if shape_heap {
      self.emit(Instruction::Call(FN_RC_DROP));
    } else {
      self.emit(Instruction::Drop);
    }
    self.emit(Instruction::LocalGet(out));
    Ok(())
  }

  pub(super) fn emit_edn_value_for_type(&mut self, edn_val: &Edn, target_ty: &CalcitTypeAnnotation) -> Result<(), PerceusCodegenError> {
    if let CalcitTypeAnnotation::TypeSlot(slot) = target_ty
      && let Some(resolved) = resolve_type_slot(slot.as_ref())
    {
      return self.emit_edn_value_for_type(edn_val, resolved.as_ref());
    }
    if let Some(expanded) = unwrap_schema_alias(target_ty) {
      return self.emit_edn_value_for_type(edn_val, expanded.as_ref());
    }

    match (edn_val, target_ty) {
      (Edn::Number(n), CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_)) => {
        self.emit(Instruction::F64Const(Ieee64::from(*n)));
        Ok(())
      }
      (Edn::Bool(b), CalcitTypeAnnotation::Bool) => {
        self.emit(Instruction::I32Const(i32::from(*b)));
        Ok(())
      }
      (Edn::Nil, CalcitTypeAnnotation::Nil | CalcitTypeAnnotation::Unit) => {
        self.emit(Instruction::I32Const(0));
        Ok(())
      }
      (Edn::Tag(t), CalcitTypeAnnotation::Tag) => {
        let tid = self.registry.tag_ids.get(t.ref_str()).copied().unwrap_or(0);
        self.emit(Instruction::I32Const(tid));
        Ok(())
      }
      (Edn::Str(s), CalcitTypeAnnotation::String) => {
        let (addr, len) = self.registry.lookup_string(s.as_bytes());
        self.emit(Instruction::I32Const(addr));
        self.emit(Instruction::I32Const(len));
        self.emit(Instruction::Call(FN_STR_FROM_RODATA));
        Ok(())
      }
      (Edn::Struct(rec), _) => {
        let s_layout = self.resolve_struct_layout(None, target_ty, None)?.clone();
        let expected_short = s_layout.base_key.rsplit('/').next().unwrap_or(s_layout.base_key.as_str());
        if rec.name.as_ref().trim_start_matches(':') != expected_short {
          return Err(PerceusCodegenError::new(
            self.owner,
            format!("EDN struct name `{}` does not match `{expected_short}`", rec.name),
          ));
        }
        let mut field_locals = Vec::with_capacity(s_layout.fields.len());
        for f in &s_layout.fields {
          let fv = rec
            .pairs
            .iter()
            .find(|(k, _)| k == &f.tag)
            .map(|(_, v)| v)
            .ok_or_else(|| PerceusCodegenError::new(self.owner, format!("EDN struct missing field `{}`", f.tag)))?;
          self.emit_edn_value_for_type(fv, f.ty.as_ref())?;
          let tmp = self.alloc_local(f.val_type);
          self.emit(Instruction::LocalSet(tmp));
          field_locals.push((tmp, f.val_type));
        }
        let ptr = self.alloc_local(ValType::I32);
        self.emit(Instruction::I32Const(s_layout.total_bytes));
        self.emit(Instruction::Call(FN_ALLOC));
        self.emit(Instruction::LocalTee(ptr));
        self.emit(Instruction::I32Const(s_layout.kind_and_size));
        self.emit(Instruction::I32Store(mem_i32(4)));
        for (fi, (tmp, vt)) in field_locals.into_iter().enumerate() {
          self.emit(Instruction::LocalGet(ptr));
          self.emit(Instruction::LocalGet(tmp));
          self.emit_store_slot(s_layout.field_offset(fi), vt);
        }
        self.emit(Instruction::LocalGet(ptr));
        Ok(())
      }
      (Edn::List(xs), _) if extract_list_elem_type(target_ty).is_some() => {
        let elem_ty = extract_list_elem_type(target_ty).unwrap();
        let vt = wasm_val_type(elem_ty.as_ref());
        let is_heap = classify_ownership(elem_ty.as_ref()).is_heap_managed() && vt == ValType::I32;
        let desc = if is_heap { DESC_LIST_HEAP } else { DESC_LIST_SCALAR };
        let mut locals = Vec::with_capacity(xs.0.len());
        for item in &xs.0 {
          self.emit_edn_value_for_type(item, elem_ty.as_ref())?;
          let tmp = self.alloc_local(vt);
          self.emit(Instruction::LocalSet(tmp));
          locals.push(tmp);
        }
        let len_l = self.alloc_local(ValType::I32);
        self.emit(Instruction::I32Const(locals.len() as i32));
        self.emit(Instruction::LocalSet(len_l));
        let ptr = self.emit_alloc_list_of_len(len_l, desc);
        for (i, tmp) in locals.into_iter().enumerate() {
          self.emit(Instruction::LocalGet(ptr));
          self.emit(Instruction::LocalGet(tmp));
          self.emit_store_slot(16 + (i as u64) * 8, vt);
        }
        self.emit(Instruction::LocalGet(ptr));
        Ok(())
      }
      _ => Err(PerceusCodegenError::new(
        self.owner,
        format!("EDN value `{edn_val:?}` does not match target type `{target_ty:?}`"),
      )),
    }
  }

  pub(super) fn emit_try_parse_cirru_edn_as(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    text_expr: &PerceusExpr,
    shape_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let res_layout = self.resolve_enum_layout(None, expr_ty, None)?.clone();
    let ok_idx = res_layout
      .resolve_variant_index(&EdnTag::new("ok"), Some(0))
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "Result layout missing `:ok`"))?;
    let err_idx = res_layout
      .resolve_variant_index(&EdnTag::new("err"), Some(1))
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "Result layout missing `:err`"))?;
    let ok_ty = extract_applied_type_args(expr_ty)
      .into_iter()
      .next()
      .or_else(|| res_layout.variants[ok_idx].payload_types.first().cloned())
      .unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Any));
    let ok_vt = wasm_val_type(ok_ty.as_ref());

    let PerceusExprKind::Literal(TypedLiteral::Str(edn_text)) = &text_expr.kind else {
      return Err(PerceusCodegenError::new(
        self.owner,
        "`try-parse-cirru-edn-as` in Perceus WASM currently requires a static string literal input",
      ));
    };

    // Evaluate and drop `shape_expr` (e.g. `TypeValue(StructDef)`) to preserve any side effects/ownership.
    let shape_eff = self.effective_type(shape_expr);
    let shape_vt = wasm_val_type(shape_eff.as_ref());
    let shape_heap = effective_ownership(shape_expr.ownership, shape_eff.as_ref()).is_heap_managed() && shape_vt == ValType::I32;
    self.emit_expr(shape_expr)?;
    if shape_heap {
      self.emit(Instruction::Call(FN_RC_DROP));
    } else {
      self.emit(Instruction::Drop);
    }

    match cirru_edn::parse(edn_text) {
      Ok(parsed) => {
        self.emit_edn_value_for_type(&parsed, ok_ty.as_ref())?;
        let val_tmp = self.alloc_local(ok_vt);
        self.emit(Instruction::LocalSet(val_tmp));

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
        self.emit(Instruction::LocalGet(val_tmp));
        self.emit_store_slot(EnumLayout::payload_offset(0), ok_vt);
        self.emit(Instruction::LocalGet(ptr));
        Ok(())
      }
      Err(err) => {
        let msg = err.to_string();
        let (addr, len) = self.registry.lookup_string(msg.as_bytes());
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
        Ok(())
      }
    }
  }
}
