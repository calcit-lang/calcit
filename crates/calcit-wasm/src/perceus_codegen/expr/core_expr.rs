//! Core expression, control-flow, reuse allocation, and closure lowering for [`FnCodegen`].

use super::*;

pub(super) fn type_has_unresolved_generic(ty: &CalcitTypeAnnotation) -> bool {
  match ty {
    CalcitTypeAnnotation::TypeVar(_) | CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::Never => true,
    CalcitTypeAnnotation::List(inner) | CalcitTypeAnnotation::Set(inner) | CalcitTypeAnnotation::Nullable(inner) => {
      type_has_unresolved_generic(inner)
    }
    CalcitTypeAnnotation::Map(k, v) => type_has_unresolved_generic(k) || type_has_unresolved_generic(v),
    CalcitTypeAnnotation::Tuple(items) => items.iter().any(|it| type_has_unresolved_generic(it)),
    CalcitTypeAnnotation::Struct(_, args) | CalcitTypeAnnotation::Enum(_, args) | CalcitTypeAnnotation::TypeRef(_, args) => {
      args.iter().any(|a| type_has_unresolved_generic(a))
    }
    CalcitTypeAnnotation::AssocType(base, _, args) => {
      type_has_unresolved_generic(base) || args.iter().any(|a| type_has_unresolved_generic(a))
    }
    CalcitTypeAnnotation::Fn(f) => {
      f.arg_types.iter().any(|a| type_has_unresolved_generic(a)) || type_has_unresolved_generic(&f.return_type)
    }
    _ => false,
  }
}

impl<'a> FnCodegen<'a> {
  pub(in crate::perceus_codegen) fn static_bool_condition(&mut self, cond: &PerceusExpr) -> Option<bool> {
    match &cond.kind {
      PerceusExprKind::Literal(TypedLiteral::Bool(b)) => Some(*b),
      PerceusExprKind::CallProc { proc, args } if args.len() == 1 => {
        let eff = self.effective_type(&args[0]);
        let is_union = eff.resolve_to_union().is_some() && wasm_val_type(eff.as_ref()) == ValType::I32;
        match proc {
          CalcitProc::ListQuestion | CalcitProc::NativeListQ if !is_union => {
            Some(extract_list_elem_type(eff.as_ref()).is_some() || matches!(eff.as_ref(), CalcitTypeAnnotation::Tuple(_)))
          }
          CalcitProc::MapQuestion if !is_union => Some(extract_map_kv_types(eff.as_ref()).is_some()),
          CalcitProc::SetQuestion if !is_union => Some(extract_set_elem_type(eff.as_ref()).is_some()),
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
              || matches!(eff.as_ref(), CalcitTypeAnnotation::OpenFamily(calcit_core::OpenTypeFamily::Struct));
            Some(ok)
          }
          CalcitProc::EnumQuestion if !is_union => {
            let ok = self.registry.resolve_enum_template(None, eff.as_ref()).is_some()
              || is_anonymous_enum_type_or_def(None, eff.as_ref())
              || matches!(eff.as_ref(), CalcitTypeAnnotation::OpenFamily(calcit_core::OpenTypeFamily::Enum));
            Some(ok)
          }
          CalcitProc::NilQuestion
            if !is_union
              && !matches!(
                eff.as_ref(),
                CalcitTypeAnnotation::Nullable(_) | CalcitTypeAnnotation::TypeVar(_) | CalcitTypeAnnotation::Dynamic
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

  pub(in crate::perceus_codegen) fn emit_option_none_alloc(&mut self, opt_layout: &EnumLayout) {
    let none_idx = opt_layout.resolve_variant_index(&EdnTag::new("none"), None).unwrap_or(0) as i32;
    let ptr = emit_alloc_const_header(self, opt_layout.total_bytes, opt_layout.kind_and_size);
    self.emit(Instruction::LocalGet(ptr));
    self.emit(Instruction::I32Const(none_idx));
    self.emit(Instruction::I32Store(mem_i32(8)));
    self.emit(Instruction::LocalGet(ptr));
  }

  pub(in crate::perceus_codegen) fn emit_option_some_alloc(&mut self, opt_layout: &EnumLayout, val_local: u32, val_vt: ValType) {
    let some_idx = opt_layout.resolve_variant_index(&EdnTag::new("some"), None).unwrap_or(1) as i32;
    let ptr = emit_alloc_const_header(self, opt_layout.total_bytes, opt_layout.kind_and_size);
    self.emit(Instruction::LocalGet(ptr));
    self.emit(Instruction::I32Const(some_idx));
    self.emit(Instruction::I32Store(mem_i32(8)));
    self.emit(Instruction::LocalGet(ptr));
    self.emit(Instruction::LocalGet(val_local));
    self.emit_store_slot(EnumLayout::payload_offset(0), val_vt);
    self.emit(Instruction::LocalGet(ptr));
  }

  pub(in crate::perceus_codegen) fn emit_expr_coerced(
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
    if let CalcitTypeAnnotation::Nullable(inner) = expected_ty {
      if matches!(actual_ty.as_ref(), CalcitTypeAnnotation::Nullable(_)) {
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
    if resolve_union_def(expected_ty).is_some()
      && wasm_val_type(expected_ty) == ValType::I32
      && resolve_union_def(actual_ty.as_ref()).is_none()
      && classify_ownership(actual_ty.as_ref()).is_scalar()
      && !matches!(actual_ty.as_ref(), CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::Never)
    {
      return self.emit_scalar_union_box(expr, actual_ty.as_ref());
    }
    self.emit_expr(expr)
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

  /// Emits a zero-allocation reference to a static immortal rodata object (initialized with
  /// `rc = 0x4000_0000`): increments `rc` inline to balance its matching Perceus drop without
  /// `FN_ALLOC`, `FN_FREE`, or extra branches in `$rc_dup` / `$rc_drop`.
  pub(in crate::perceus_codegen) fn emit_static_immortal_ref(&mut self, obj_addr: i32) {
    self.emit(Instruction::I32Const(obj_addr));
    self.emit(Instruction::I32Const(obj_addr));
    self.emit(Instruction::I32Load(mem_i32(0)));
    self.emit(Instruction::I32Const(1));
    self.emit(Instruction::I32Add);
    self.emit(Instruction::I32Store(mem_i32(0)));
    self.emit(Instruction::I32Const(obj_addr));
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
          if let Some(obj_addr) = self.registry.lookup_static_string_obj(s.as_bytes()) {
            self.emit_static_immortal_ref(obj_addr);
          } else {
            let (src_addr, byte_len) = self.registry.lookup_string(s.as_bytes());
            self.emit(Instruction::I32Const(src_addr));
            self.emit(Instruction::I32Const(byte_len));
            self.emit(Instruction::Call(FN_STR_FROM_RODATA));
          }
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
          let table_idx = self.registry.global_fn_wrappers[wrapper_idx].table_idx;
          if let Some(obj_addr) = self.registry.lookup_static_closure_addr(table_idx) {
            self.emit_static_immortal_ref(obj_addr);
          } else {
            let kind_and_size = (MIN_ALLOC_BYTES << 16) | (DESC_CLOSURE_SCALAR & 0xFFFF);
            let ptr = self.emit_alloc_header(MIN_ALLOC_BYTES, kind_and_size);
            self.emit(Instruction::LocalGet(ptr));
            self.emit(Instruction::I32Const(table_idx as i32));
            self.emit(Instruction::I32Store(mem_i32(8)));
            self.emit(Instruction::LocalGet(ptr));
            self.emit(Instruction::I32Const(0));
            self.emit(Instruction::I32Store(mem_i32(12)));
            self.emit(Instruction::LocalGet(ptr));
          }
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
            let ptr = self.emit_alloc_header(opt_layout.total_bytes, opt_layout.kind_and_size);
            self.emit(Instruction::LocalGet(ptr));
            self.emit(Instruction::I32Const(none_idx as i32));
            self.emit(Instruction::I32Store(mem_i32(8)));
            self.emit(Instruction::LocalGet(ptr));
            Ok(())
          } else if (ns.as_ref() == "calcit.core" && matches!(def.as_ref(), "do" | "Result" | "Option"))
            || matches!(
              expr.ty.as_ref(),
              CalcitTypeAnnotation::EnumDef(_) | CalcitTypeAnnotation::StructDef(_) | CalcitTypeAnnotation::TraitSet(_)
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
            self.emit_dup_ptr(wasm_idx);
          }
        }
        self.emit_expr(body)
      }

      PerceusExprKind::Drop { local, ty, body } => {
        if self.lookup_native_local(local).is_none() {
          let wasm_idx = self.lookup_local(local)?;
          if self.local_wasm_type(wasm_idx) == ValType::I32 {
            let eff_ty = self.lookup_local_eff_type(local).unwrap_or_else(|| ty.clone());
            self.emit_drop_ptr_typed(wasm_idx, eff_ty.as_ref());
          }
        }
        self.emit_expr(body)
      }

      PerceusExprKind::DropReuse {
        local,
        ty: drop_ty,
        token,
        body,
      } => {
        let src_local = self.lookup_local(local)?;
        let raw_eff = self.lookup_local_eff_type(local).unwrap_or_else(|| drop_ty.clone());
        let src_eff = unwrap_schema_alias(raw_eff.as_ref()).unwrap_or(raw_eff);
        let (src_total_bytes, src_kind_and_size, src_has_heap_children) =
          if !is_anonymous_enum_type_or_def(None, src_eff.as_ref()) && resolve_union_def(src_eff.as_ref()).is_none() {
            if let Ok(s_layout) = self.resolve_struct_layout(None, src_eff.as_ref(), None)
              && s_layout.total_bytes < FREE_LIST_MAX_BYTES
              && !s_layout.fields.iter().any(|f| type_has_unresolved_generic(&f.ty))
            {
              (
                Some(s_layout.total_bytes),
                Some(s_layout.kind_and_size),
                Some(s_layout.has_heap_fields()),
              )
            } else if let Ok(e_layout) = self.resolve_enum_layout(None, src_eff.as_ref(), None)
              && e_layout.total_bytes < FREE_LIST_MAX_BYTES
              && !e_layout
                .variants
                .iter()
                .any(|v| v.payload_types.iter().any(|pt| type_has_unresolved_generic(pt)))
            {
              (
                Some(e_layout.total_bytes),
                Some(e_layout.kind_and_size),
                Some(e_layout.has_heap_payloads()),
              )
            } else {
              (None, None, None)
            }
          } else {
            (None, None, None)
          };

        let reuse_ptr_local = self.alloc_local(ValType::I32);
        if src_total_bytes.is_some() {
          let rc_tmp = self.alloc_local(ValType::I32);
          self.emit(Instruction::LocalGet(src_local));
          self.emit(Instruction::If(BlockType::Result(ValType::I32)));
          self.block_depth += 1;
          {
            self.emit(Instruction::LocalGet(src_local));
            self.emit(Instruction::I32Load(mem_i32(0)));
            self.emit(Instruction::LocalTee(rc_tmp));
            self.emit(Instruction::I32Const(1));
            self.emit(Instruction::I32Eq);
            self.emit(Instruction::If(BlockType::Result(ValType::I32)));
            self.block_depth += 1;
            self.emit(Instruction::LocalGet(src_local));
            self.emit(Instruction::Else);
            self.emit(Instruction::LocalGet(src_local));
            self.emit(Instruction::LocalGet(rc_tmp));
            self.emit(Instruction::I32Const(1));
            self.emit(Instruction::I32Sub);
            self.emit(Instruction::I32Store(mem_i32(0)));
            self.emit(Instruction::I32Const(0));
            self.emit(Instruction::End);
            self.block_depth -= 1;
          }
          self.emit(Instruction::Else);
          self.emit(Instruction::I32Const(0));
          self.emit(Instruction::End);
          self.block_depth -= 1;
          self.emit(Instruction::LocalSet(reuse_ptr_local));
        } else {
          self.emit(Instruction::LocalGet(src_local));
          self.emit(Instruction::Call(FN_RC_DROP_REUSE));
          self.emit(Instruction::LocalSet(reuse_ptr_local));
        }

        let prev = self.reuse_slots.insert(
          *token,
          ReuseSlot {
            reuse_ptr_local,
            src_local,
            src_total_bytes,
            src_kind_and_size,
            src_has_heap_children,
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
          let res = self.emit_sequence(body);
          self.unbind_local(&local);
          return res;
        }
        if resolve_union_def(init_eff.as_ref()).is_some()
          && init_val_ty == ValType::I32
          && resolve_union_def(bind_eff.as_ref()).is_none()
          && classify_ownership(bind_eff.as_ref()).is_scalar()
          && !matches!(bind_eff.as_ref(), CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::Never)
        {
          self.emit_expr(init)?;
          let box_ptr = self.alloc_set(ValType::I32);
          let unboxed = self.alloc_local(val_ty);
          self.emit(Instruction::LocalGet(box_ptr));
          self.emit_load_slot(16, val_ty);
          self.emit(Instruction::LocalSet(unboxed));
          if !init.borrowed && effective_ownership(init.ownership, init_eff.as_ref()).is_heap_managed() {
            self.emit_drop_ptr(box_ptr);
          }
          let wasm_idx = self.bind_local_typed(local.clone(), val_ty, bind_eff);
          self.emit(Instruction::LocalGet(unboxed));
          self.emit(Instruction::LocalSet(wasm_idx));
          let res = self.emit_sequence(body);
          self.unbind_local(&local);
          return res;
        }
        if resolve_union_def(bind_eff.as_ref()).is_some()
          && val_ty == ValType::I32
          && resolve_union_def(init_eff.as_ref()).is_none()
          && classify_ownership(init_eff.as_ref()).is_scalar()
          && !matches!(init_eff.as_ref(), CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::Never)
        {
          self.emit_scalar_union_box(init, init_eff.as_ref())?;
          let wasm_idx = self.bind_local_typed(local.clone(), val_ty, bind_eff);
          self.emit(Instruction::LocalSet(wasm_idx));
          let res = self.emit_sequence(body);
          self.unbind_local(&local);
          return res;
        }
        if val_ty == ValType::I32
          && init_val_ty == ValType::I32
          && classify_ownership(bind_eff.as_ref()).is_heap_managed()
          && resolve_union_def(bind_eff.as_ref()).is_none()
          && resolve_union_def(init_eff.as_ref()).is_none()
          && !matches!(bind_eff.as_ref(), CalcitTypeAnnotation::Nullable(_))
          && !matches!(init_eff.as_ref(), CalcitTypeAnnotation::Nullable(_))
          && !body.iter().any(perceus_expr_contains_lambda)
          && analyze_seq_borrowed(body.iter(), &local) == Some(1)
          && let Some(borrowed_lookup) = self.match_borrowed_list_lookup(init)
        {
          let sources: Vec<PerceusLocal> = match &borrowed_lookup {
            BorrowedListLookup::GetOr { xs_local, def_local, .. } => vec![xs_local.clone(), def_local.clone()],
            BorrowedListLookup::GetUnwrap { xs_local, .. } => vec![xs_local.clone()],
          };
          if !sources.contains(&local) && seq_sources_unmodified_before_drop(body.iter(), &local, &sources) == Some(true) {
            match borrowed_lookup {
              BorrowedListLookup::GetOr {
                xs_wasm_idx,
                idx_expr,
                def_wasm_idx,
                ..
              } => {
                self.emit_list_get_or_borrowed(xs_wasm_idx, idx_expr, def_wasm_idx)?;
              }
              BorrowedListLookup::GetUnwrap { xs_wasm_idx, idx_expr, .. } => {
                self.emit_list_get_unwrap_borrowed(xs_wasm_idx, idx_expr)?;
              }
            }
            let wasm_idx = self.bind_local_typed(local.clone(), val_ty, bind_eff);
            self.emit(Instruction::LocalSet(wasm_idx));
            let mut elided = HashSet::new();
            elided.insert(local.clone());
            let rewritten_body: Vec<PerceusExpr> = body.iter().map(|e| strip_elided_drops(e, &elided)).collect();
            let res = self.emit_sequence(&rewritten_body);
            self.unbind_local(&local);
            return res;
          }
        }
        let prev_dom = self.let_init_dominating_depth.replace(self.block_depth);
        let pending_base = self.pending_let_map_lookups.len();
        let init_res = self.emit_expr(init);
        self.let_init_dominating_depth = prev_dom;
        if let Err(e) = init_res {
          self.pending_let_map_lookups.truncate(pending_base);
          return Err(e);
        }
        let cache_base = self.cached_map_lookups.len();
        self.cached_map_lookups.extend(self.pending_let_map_lookups.drain(pending_base..));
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
        let res = self.emit_sequence(body);
        self.cached_map_lookups.truncate(cache_base);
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
            let arg_eff = self.effective_type(arg);
            if NativeNumericKind::from_type(arg_eff.as_ref()).is_none()
              && kind == NativeNumericKind::I64S
              && self.expr_proven_safe_int_bound(arg).is_some()
            {
              self.emit_proven_safe_i64_expr(arg)?;
            } else {
              self.emit_native_numeric_expr(arg, kind)?;
            }
            let tmp = self.alloc_local(kind.val_type());
            self.emit(Instruction::LocalSet(tmp));
            updates.push((tmp, native_idx));
          } else {
            self.emit_expr(arg)?;
            let tmp = self.alloc_set(self.param_types[i]);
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
            "&slice-buffer" => self.emit_buffer_slice(args),
            "&buffer-empty?" => {
              self.expect_arity("&buffer-empty?", args, 1)?;
              self.emit_list_empty(&args[0])
            }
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
          let tmp = self.alloc_set(f_ty);
          evaluated.push((field_idx, tmp, f_ty));
        }

        let ptr = emit_alloc_const_header(self, layout.total_bytes, layout.kind_and_size);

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
          let val_tmp = self.alloc_set(f_layout.val_type);
          if f_layout.ownership.is_heap_managed() {
            self.emit_dup_ptr(val_tmp);
          }
          if target.ownership.is_heap_managed() {
            self.emit_drop_ptr_typed(target_tmp, target_eff.as_ref());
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
        let src_ptr = self.alloc_set(ValType::I32);

        let mut upd_map: HashMap<usize, u32> = HashMap::with_capacity(updates.len());
        for upd in updates {
          let field_idx = layout.resolve_field_index(&upd.field, upd.field_index).ok_or_else(|| {
            PerceusCodegenError::new(self.owner, format!("unknown struct field `:{}` in StructFieldUpdate", upd.field))
          })?;
          let f_ty = layout.fields[field_idx].val_type;
          self.emit_expr(&upd.value)?;
          let tmp = self.alloc_set(f_ty);
          // If the same field is updated twice, drop the earlier superseded heap value.
          if let Some(old_tmp) = upd_map.insert(field_idx, tmp)
            && layout.fields[field_idx].ownership.is_heap_managed()
          {
            self.emit_drop_ptr(old_tmp);
          }
        }

        // Allocate fresh struct copy.
        let dst_ptr = emit_alloc_const_header(self, layout.total_bytes, layout.kind_and_size);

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
        self.emit_drop_ptr(src_ptr);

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
          let tmp = self.alloc_set(p_ty);
          payload_tmps.push((tmp, p_ty));
        }

        let ptr = emit_alloc_const_header(self, layout.total_bytes, layout.kind_and_size);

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
        if let Some(fused) =
          self.try_emit_fused_option_match(expr_eff.as_ref(), scrutinee, scrut_eff.as_ref(), enum_def.as_ref(), layout, arms)
        {
          return fused;
        }
        self.emit_expr(scrutinee)?;
        let scrut_ptr = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalTee(scrut_ptr));
        self.emit(Instruction::I32Load(mem_i32(8)));
        let tag_local = self.alloc_set(ValType::I32);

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

              // Extract variant payloads; elide Dup+Drop for unused or read-only borrowed heap bindings.
              let (leading_drops, core_body) = peel_leading_drops(&arm.body);
              let scrut_local_opt = match &scrutinee.kind {
                PerceusExprKind::Local { sym, idx } => Some(PerceusLocal::new(sym.clone(), *idx)),
                _ => None,
              };

              let mut unused_elided: HashSet<PerceusLocal> = HashSet::new();
              let mut borrowed_elided: HashSet<PerceusLocal> = HashSet::new();

              let mut binding_meta: Vec<(PerceusLocal, ValType, Arc<CalcitTypeAnnotation>, bool)> = Vec::with_capacity(bindings.len());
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
                if b_is_heap
                  && bindings.iter().filter(|other| other.local() == local_key).count() == 1
                  && leading_drops.iter().filter(|&&d| *d == local_key).count() == 1
                  && !perceus_expr_mentions_local(core_body, &local_key)
                {
                  unused_elided.insert(local_key.clone());
                }
                binding_meta.push((local_key, p_ty, b_eff, b_is_heap));
              }

              let mut defer_scrut_drop = false;
              let scrut_alive_for_borrow = if let Some(ref scrut_local) = scrut_local_opt
                && !binding_meta.iter().any(|(k, _, _, _)| k == scrut_local)
                && !perceus_expr_contains_lambda(core_body)
                && !perceus_expr_contains_reset_ref(core_body)
              {
                let scrut_leading_drops = leading_drops.iter().filter(|&&d| *d == *scrut_local).count();
                if scrut_leading_drops == 0 {
                  perceus_expr_scrutinee_safe_in_body(core_body, scrut_local)
                } else if scrut_leading_drops == 1
                  && !perceus_expr_mentions_local(core_body, scrut_local)
                  && !expr_contains_recur(core_body)
                  && !matches!(self.effective_type(core_body).as_ref(), CalcitTypeAnnotation::Never)
                {
                  defer_scrut_drop = true;
                  true
                } else {
                  false
                }
              } else {
                false
              };

              if scrut_alive_for_borrow {
                for (local_key, _, _, b_is_heap) in &binding_meta {
                  if *b_is_heap
                    && !unused_elided.contains(local_key)
                    && bindings.iter().filter(|other| other.local() == *local_key).count() == 1
                    && !leading_drops.iter().any(|&d| *d == *local_key)
                    && analyze_borrowed_binding(core_body, local_key) == Some(1)
                  {
                    borrowed_elided.insert(local_key.clone());
                  }
                }
              }
              if borrowed_elided.is_empty() {
                defer_scrut_drop = false;
              }

              let mut bound_locals = Vec::with_capacity(bindings.len());
              for (j, (local_key, p_ty, b_eff, b_is_heap)) in binding_meta.into_iter().enumerate() {
                if unused_elided.contains(&local_key) {
                  continue;
                }
                let b_wasm = self.bind_local_typed(local_key.clone(), p_ty, b_eff);
                self.emit(Instruction::LocalGet(scrut_ptr));
                self.emit_load_slot(EnumLayout::payload_offset(j), p_ty);
                self.emit(Instruction::LocalSet(b_wasm));
                if b_is_heap && !borrowed_elided.contains(&local_key) {
                  self.emit_dup_ptr(b_wasm);
                }
                bound_locals.push(local_key);
              }

              let arm_res = if unused_elided.is_empty() && borrowed_elided.is_empty() {
                self.emit_expr(&arm.body)
              } else {
                let mut drop_err = None;
                for &dropped_local in &leading_drops {
                  if unused_elided.contains(dropped_local) {
                    continue;
                  }
                  if defer_scrut_drop && scrut_local_opt.as_ref() == Some(dropped_local) {
                    continue;
                  }
                  if self.lookup_native_local(dropped_local).is_none() {
                    match self.lookup_local(dropped_local) {
                      Ok(wasm_idx) => {
                        if self.local_wasm_type(wasm_idx) == ValType::I32 {
                          self.emit_drop_ptr(wasm_idx);
                        }
                      }
                      Err(e) => {
                        drop_err = Some(e);
                        break;
                      }
                    }
                  }
                }
                if let Some(e) = drop_err {
                  Err(e)
                } else {
                  let body_res = if borrowed_elided.is_empty() {
                    self.emit_expr(core_body)
                  } else {
                    let rewritten = strip_elided_drops(core_body, &borrowed_elided);
                    self.emit_expr(&rewritten)
                  };
                  if body_res.is_ok() && defer_scrut_drop {
                    let arm_val = self.alloc_set(res_ty);
                    self.emit_drop_ptr_typed(scrut_ptr, scrut_eff.as_ref());
                    self.emit(Instruction::LocalGet(arm_val));
                  }
                  body_res
                }
              };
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

  pub(in crate::perceus_codegen) fn emit_reuse_alloc(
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
          let tmp = self.alloc_set(f_ty);
          if let Some(old_tmp) = upd_map.insert(field_idx, tmp)
            && s_layout.fields[field_idx].ownership.is_heap_managed()
          {
            self.emit_drop_ptr(old_tmp);
          }
        }

        let dst_ptr = self.alloc_local(ValType::I32);
        let exact_small_match = s_layout.total_bytes < FREE_LIST_MAX_BYTES && slot.src_total_bytes == Some(s_layout.total_bytes);

        // Fast path: reuse_ptr != 0 -> mutate in-place without allocating!
        self.emit(Instruction::LocalGet(slot.reuse_ptr_local));
        self.emit(Instruction::If(BlockType::Result(ValType::I32)));
        self.block_depth += 1;
        {
          if exact_small_match {
            self.emit(Instruction::LocalGet(slot.reuse_ptr_local));
            self.emit(Instruction::LocalSet(dst_ptr));
            if slot.src_kind_and_size != Some(s_layout.kind_and_size) {
              self.emit(Instruction::LocalGet(dst_ptr));
              self.emit(Instruction::I32Const(s_layout.kind_and_size));
              self.emit(Instruction::I32Store(mem_i32(4)));
            }
            self.emit(Instruction::GlobalGet(GLOBAL_REUSE_HITS));
            self.emit(Instruction::I32Const(1));
            self.emit(Instruction::I32Add);
            self.emit(Instruction::GlobalSet(GLOBAL_REUSE_HITS));
          } else {
            self.emit(Instruction::LocalGet(slot.reuse_ptr_local));
            self.emit(Instruction::I32Const(s_layout.total_bytes));
            self.emit(Instruction::Call(FN_ALLOC_REUSE));
            self.emit(Instruction::LocalSet(dst_ptr));
          }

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
          if s_layout.total_bytes < FREE_LIST_MAX_BYTES {
            let fresh_ptr = emit_alloc_const_header(self, s_layout.total_bytes, s_layout.kind_and_size);
            self.emit(Instruction::LocalGet(fresh_ptr));
            self.emit(Instruction::LocalSet(dst_ptr));
          } else {
            self.emit(Instruction::I32Const(0));
            self.emit(Instruction::I32Const(s_layout.total_bytes));
            self.emit(Instruction::Call(FN_ALLOC_REUSE));
            self.emit(Instruction::LocalTee(dst_ptr));
            self.emit(Instruction::I32Const(s_layout.kind_and_size));
            self.emit(Instruction::I32Store(mem_i32(4)));
          }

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
          let tmp = self.alloc_set(f_ty);
          evaluated.push((field_idx, tmp, f_ty));
        }

        // Drop old object's heap children before overwriting the reused cell.
        if slot.src_has_heap_children != Some(false) {
          self.emit(Instruction::LocalGet(slot.reuse_ptr_local));
          self.emit(Instruction::If(BlockType::Empty));
          self.block_depth += 1;
          self.emit(Instruction::LocalGet(slot.reuse_ptr_local));
          self.emit(Instruction::Call(FN_RC_DROP_CHILDREN));
          self.emit(Instruction::End);
          self.block_depth -= 1;
        }

        let dst_ptr = self.alloc_local(ValType::I32);
        if s_layout.total_bytes < FREE_LIST_MAX_BYTES && slot.src_total_bytes == Some(s_layout.total_bytes) {
          self.emit(Instruction::LocalGet(slot.reuse_ptr_local));
          self.emit(Instruction::If(BlockType::Result(ValType::I32)));
          self.block_depth += 1;
          {
            if slot.src_kind_and_size != Some(s_layout.kind_and_size) {
              self.emit(Instruction::LocalGet(slot.reuse_ptr_local));
              self.emit(Instruction::I32Const(s_layout.kind_and_size));
              self.emit(Instruction::I32Store(mem_i32(4)));
            }
            self.emit(Instruction::GlobalGet(GLOBAL_REUSE_HITS));
            self.emit(Instruction::I32Const(1));
            self.emit(Instruction::I32Add);
            self.emit(Instruction::GlobalSet(GLOBAL_REUSE_HITS));
            self.emit(Instruction::LocalGet(slot.reuse_ptr_local));
          }
          self.emit(Instruction::Else);
          {
            let fresh_ptr = emit_alloc_const_header(self, s_layout.total_bytes, s_layout.kind_and_size);
            self.emit(Instruction::LocalGet(fresh_ptr));
          }
          self.emit(Instruction::End);
          self.block_depth -= 1;
          self.emit(Instruction::LocalSet(dst_ptr));
        } else {
          self.emit(Instruction::LocalGet(slot.reuse_ptr_local));
          self.emit(Instruction::I32Const(s_layout.total_bytes));
          self.emit(Instruction::Call(FN_ALLOC_REUSE));
          self.emit(Instruction::LocalTee(dst_ptr));
          self.emit(Instruction::I32Const(s_layout.kind_and_size));
          self.emit(Instruction::I32Store(mem_i32(4)));
        }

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
          let tmp = self.alloc_set(p_ty);
          payload_tmps.push((tmp, p_ty));
        }

        // Drop old variant's heap children before overwriting the reused cell.
        if slot.src_has_heap_children != Some(false) {
          self.emit(Instruction::LocalGet(slot.reuse_ptr_local));
          self.emit(Instruction::If(BlockType::Empty));
          self.block_depth += 1;
          self.emit(Instruction::LocalGet(slot.reuse_ptr_local));
          self.emit(Instruction::Call(FN_RC_DROP_CHILDREN));
          self.emit(Instruction::End);
          self.block_depth -= 1;
        }

        let dst_ptr = self.alloc_local(ValType::I32);
        if e_layout.total_bytes < FREE_LIST_MAX_BYTES && slot.src_total_bytes == Some(e_layout.total_bytes) {
          self.emit(Instruction::LocalGet(slot.reuse_ptr_local));
          self.emit(Instruction::If(BlockType::Result(ValType::I32)));
          self.block_depth += 1;
          {
            if slot.src_kind_and_size != Some(e_layout.kind_and_size) {
              self.emit(Instruction::LocalGet(slot.reuse_ptr_local));
              self.emit(Instruction::I32Const(e_layout.kind_and_size));
              self.emit(Instruction::I32Store(mem_i32(4)));
            }
            self.emit(Instruction::GlobalGet(GLOBAL_REUSE_HITS));
            self.emit(Instruction::I32Const(1));
            self.emit(Instruction::I32Add);
            self.emit(Instruction::GlobalSet(GLOBAL_REUSE_HITS));
            self.emit(Instruction::LocalGet(slot.reuse_ptr_local));
          }
          self.emit(Instruction::Else);
          {
            let fresh_ptr = emit_alloc_const_header(self, e_layout.total_bytes, e_layout.kind_and_size);
            self.emit(Instruction::LocalGet(fresh_ptr));
          }
          self.emit(Instruction::End);
          self.block_depth -= 1;
          self.emit(Instruction::LocalSet(dst_ptr));
        } else {
          self.emit(Instruction::LocalGet(slot.reuse_ptr_local));
          self.emit(Instruction::I32Const(e_layout.total_bytes));
          self.emit(Instruction::Call(FN_ALLOC_REUSE));
          self.emit(Instruction::LocalTee(dst_ptr));
          self.emit(Instruction::I32Const(e_layout.kind_and_size));
          self.emit(Instruction::I32Store(mem_i32(4)));
        }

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

  pub(in crate::perceus_codegen) fn emit_lambda_closure(
    &mut self,
    captures: &[PerceusParam],
    func: &PerceusFn,
  ) -> Result<(), PerceusCodegenError> {
    let func_ptr = std::ptr::from_ref(func) as usize;
    let &lambda_idx = self
      .registry
      .lambda_by_ptr
      .get(&func_ptr)
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "unregistered Lambda closure encountered during codegen"))?;
    let entry = &self.registry.lambdas[lambda_idx];
    if captures.is_empty()
      && let Some(obj_addr) = self.registry.lookup_static_closure_addr(entry.table_idx)
    {
      self.emit_static_immortal_ref(obj_addr);
      return Ok(());
    }
    let c_layout = &self.registry.closures[entry.closure_layout_idx];

    let ptr = self.emit_alloc_header(c_layout.total_bytes, c_layout.kind_and_size);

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

  pub(in crate::perceus_codegen) fn emit_call_dynamic(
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
    let fn_tmp = self.alloc_set(ValType::I32);

    let mut evaluated_args: Vec<(u32, ValType)> = Vec::with_capacity(args.len());
    for (i, arg) in args.iter().enumerate() {
      let arg_eff = self.effective_type(arg);
      let param_ty = fn_sig.as_ref().and_then(|sig| sig.arg_types.get(i));
      let merged_arg = if let Some(param_ty) = param_ty {
        merge_type_evidence(param_ty, &arg_eff)
      } else {
        arg_eff
      };
      let v_ty = wasm_val_type(merged_arg.as_ref());
      if let Some(param_ty) = param_ty {
        self.emit_expr_coerced(arg, param_ty.as_ref())?;
      } else {
        self.emit_expr(arg)?;
      }
      let tmp = self.alloc_set(v_ty);
      evaluated_args.push((tmp, v_ty));
    }
    if let Some(sig) = &fn_sig
      && args.len() < sig.arg_types.len()
      && sig.arg_types[args.len()..].iter().all(|t| t.is_option_type())
    {
      for opt_ty in &sig.arg_types[args.len()..] {
        let opt_layout = self.resolve_enum_layout(None, opt_ty.as_ref(), None)?.clone();
        self.emit_option_none_alloc(&opt_layout);
        let tmp = self.alloc_set(ValType::I32);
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

  /// Zero-allocation fusion for `match` / `if-let` / `when-let` / `let-some?`
  /// directly over `List .get`/`.nth`, `Buffer .get`/`&buffer:get`, or `Map .get`/`&map:get`.
  #[allow(clippy::too_many_arguments)]
  fn try_emit_fused_option_match(
    &mut self,
    expr_eff: &CalcitTypeAnnotation,
    scrutinee: &PerceusExpr,
    scrut_eff: &CalcitTypeAnnotation,
    enum_def: Option<&Arc<CalcitEnumDef>>,
    layout: &EnumLayout,
    arms: &[calcit_core::perceus_rc::PerceusMatchArm],
  ) -> Option<Result<(), PerceusCodegenError>> {
    if arms.len() != 2 {
      return None;
    }
    let some_idx = layout.resolve_variant_index(&EdnTag::new("some"), None)?;
    let none_idx = layout.resolve_variant_index(&EdnTag::new("none"), None)?;

    let mut some_arm: Option<(&PerceusParam, &PerceusExpr, Option<usize>)> = None;
    let mut none_arm: Option<&PerceusExpr> = None;
    for arm in arms {
      match &arm.pattern {
        PerceusMatchPattern::Variant {
          tag,
          variant_index,
          bindings,
        } => {
          let resolved = layout.resolve_variant_index(tag, *variant_index)?;
          if resolved == some_idx && bindings.len() == 1 && some_arm.is_none() {
            some_arm = Some((&bindings[0], &arm.body, *variant_index));
          } else if resolved == none_idx && bindings.is_empty() && none_arm.is_none() {
            none_arm = Some(&arm.body);
          } else {
            return None;
          }
        }
        PerceusMatchPattern::Wildcard if none_arm.is_none() => {
          none_arm = Some(&arm.body);
        }
        _ => return None,
      }
    }
    let (some_binding, some_body, some_v_idx) = some_arm?;
    let none_body = none_arm?;

    enum FusedSource<'a> {
      List(&'a PerceusExpr, &'a PerceusExpr, Arc<CalcitTypeAnnotation>),
      Buffer(&'a PerceusExpr, &'a PerceusExpr),
      Map(
        &'a PerceusExpr,
        &'a PerceusExpr,
        Arc<CalcitTypeAnnotation>,
        Arc<CalcitTypeAnnotation>,
      ),
    }

    let source = match &scrutinee.kind {
      PerceusExprKind::CallMethod { receiver, method, args } if matches!(method.as_ref(), "get" | "nth") && args.len() == 1 => {
        let recv_eff = self.effective_type(receiver);
        if let Some(elem_ty) = extract_list_elem_type(recv_eff.as_ref()) {
          FusedSource::List(receiver, &args[0], elem_ty)
        } else if matches!(recv_eff.as_ref(), CalcitTypeAnnotation::Buffer) && method.as_ref() == "get" {
          FusedSource::Buffer(receiver, &args[0])
        } else if let Some((k_ty, v_ty)) = extract_map_kv_types(recv_eff.as_ref())
          && method.as_ref() == "get"
        {
          FusedSource::Map(receiver, &args[0], k_ty, v_ty)
        } else {
          return None;
        }
      }
      PerceusExprKind::CallProc {
        proc: CalcitProc::NativeBufferGet,
        args,
      } if args.len() == 2 => FusedSource::Buffer(&args[0], &args[1]),
      PerceusExprKind::CallProc {
        proc: CalcitProc::NativeMapGet,
        args,
      } if args.len() == 2 => {
        let recv_eff = self.effective_type(&args[0]);
        let (k_ty, v_ty) = extract_map_kv_types(recv_eff.as_ref())?;
        FusedSource::Map(&args[0], &args[1], k_ty, v_ty)
      }
      _ => return None,
    };

    let v_layout = &layout.variants[some_idx];
    let some_tag = EdnTag::new("some");
    let b_eff = resolve_enum_variant_payload_type(enum_def, scrut_eff, &some_tag, some_v_idx, 0)
      .map(|inst| merge_type_evidence(&some_binding.ty, &inst))
      .unwrap_or_else(|| some_binding.ty.clone());
    let p_ty = if !matches!(
      b_eff.as_ref(),
      CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::Never | CalcitTypeAnnotation::TypeVar(_)
    ) {
      wasm_val_type(b_eff.as_ref())
    } else {
      v_layout.payloads[0].0
    };
    let b_is_heap = (effective_ownership(some_binding.ownership, b_eff.as_ref()).is_heap_managed()
      || v_layout.payloads[0].1.is_heap_managed())
      && p_ty == ValType::I32;
    let res_ty = wasm_val_type(expr_eff);

    // Ensure slot representation matches expected binding representation.
    match &source {
      FusedSource::List(_, _, elem_ty) => {
        if wasm_val_type(elem_ty.as_ref()) != p_ty {
          return None;
        }
      }
      FusedSource::Buffer(_, _) => {
        if p_ty != ValType::F64 {
          return None;
        }
      }
      FusedSource::Map(_, _, _, v_ty) => {
        if wasm_val_type(v_ty.as_ref()) != p_ty {
          return None;
        }
      }
    }

    let emit_result = (|| -> Result<(), PerceusCodegenError> {
      match source {
        FusedSource::List(xs_expr, idx_expr, _) => {
          let (xs_tmp, needs_coll_drop) = if let Some(borrowed_idx) = self.try_borrow_dup_local(xs_expr, &[idx_expr]) {
            (borrowed_idx, false)
          } else {
            self.emit_expr(xs_expr)?;
            let tmp = self.alloc_local(ValType::I32);
            self.emit(Instruction::LocalSet(tmp));
            (tmp, !xs_expr.borrowed)
          };

          let native_idx = self.try_emit_native_int_index(idx_expr)?;
          let idx_f64 = if native_idx.is_none() {
            self.emit_expr(idx_expr)?;
            let tmp = self.alloc_local(ValType::F64);
            self.emit(Instruction::LocalSet(tmp));
            Some(tmp)
          } else {
            None
          };

          let len_tmp = self.emit_load_collection_len(xs_tmp);

          if let Some(idx_i64) = native_idx {
            self.emit(Instruction::LocalGet(idx_i64));
            self.emit(Instruction::LocalGet(len_tmp));
            self.emit(Instruction::I64ExtendI32U);
            self.emit(Instruction::I64LtU);
          } else {
            let idx_tmp = idx_f64.expect("f64 index local");
            self.emit(Instruction::LocalGet(idx_tmp));
            self.emit(Instruction::F64Const(Ieee64::from(0.0)));
            self.emit(Instruction::F64Ge);

            self.emit(Instruction::LocalGet(idx_tmp));
            self.emit(Instruction::LocalGet(idx_tmp));
            self.emit(Instruction::F64Trunc);
            self.emit(Instruction::F64Eq);
            self.emit(Instruction::I32And);

            self.emit(Instruction::LocalGet(idx_tmp));
            self.emit(Instruction::LocalGet(len_tmp));
            self.emit(Instruction::F64ConvertI32U);
            self.emit(Instruction::F64Lt);
            self.emit(Instruction::I32And);
          }

          self.emit(Instruction::If(BlockType::Result(res_ty)));
          self.block_depth += 1;
          {
            let local_key = some_binding.local();
            let b_wasm = self.bind_local_typed(local_key.clone(), p_ty, b_eff.clone());
            self.emit(Instruction::LocalGet(xs_tmp));
            if let Some(idx_i64) = native_idx {
              self.emit(Instruction::LocalGet(idx_i64));
              self.emit(Instruction::I32WrapI64);
            } else {
              self.emit(Instruction::LocalGet(idx_f64.expect("f64 index local")));
              self.emit(Instruction::I32TruncF64U);
            }
            self.emit(Instruction::I32Const(3));
            self.emit(Instruction::I32Shl);
            self.emit(Instruction::I32Add);
            self.emit_load_slot(16, p_ty);
            self.emit(Instruction::LocalSet(b_wasm));
            if b_is_heap {
              self.emit_rc_dup(b_wasm);
            }
            if needs_coll_drop {
              self.emit_rc_drop(xs_tmp);
            }
            let arm_res = self.emit_expr(some_body);
            self.unbind_local(&local_key);
            arm_res?;
          }
          self.emit(Instruction::Else);
          {
            if needs_coll_drop {
              self.emit_rc_drop(xs_tmp);
            }
            self.emit_expr(none_body)?;
          }
          self.emit(Instruction::End);
          self.block_depth -= 1;
        }
        FusedSource::Buffer(buf_expr, idx_expr) => {
          let (buf_tmp, needs_coll_drop) = if let Some(borrowed_idx) = self.try_borrow_dup_local(buf_expr, &[idx_expr]) {
            (borrowed_idx, false)
          } else {
            self.emit_expr(buf_expr)?;
            let tmp = self.alloc_local(ValType::I32);
            self.emit(Instruction::LocalSet(tmp));
            (tmp, !buf_expr.borrowed)
          };

          let native_idx = self.try_emit_native_int_index(idx_expr)?;
          let idx_f64 = if native_idx.is_none() {
            self.emit_expr(idx_expr)?;
            let tmp = self.alloc_local(ValType::F64);
            self.emit(Instruction::LocalSet(tmp));
            Some(tmp)
          } else {
            None
          };

          let len = self.alloc_local(ValType::I32);
          self.emit(Instruction::LocalGet(buf_tmp));
          self.emit(Instruction::I32Load(mem_i32(8)));
          self.emit(Instruction::LocalSet(len));

          if let Some(idx_i64) = native_idx {
            self.emit(Instruction::LocalGet(idx_i64));
            self.emit(Instruction::LocalGet(len));
            self.emit(Instruction::I64ExtendI32U);
            self.emit(Instruction::I64LtU);
          } else {
            let idx_f = idx_f64.expect("f64 index local");
            self.emit(Instruction::LocalGet(idx_f));
            self.emit(Instruction::LocalGet(idx_f));
            self.emit(Instruction::F64Trunc);
            self.emit(Instruction::F64Eq);
            self.emit(Instruction::LocalGet(idx_f));
            self.emit(Instruction::F64Const(Ieee64::from(0.0)));
            self.emit(Instruction::F64Ge);
            self.emit(Instruction::I32And);
            self.emit(Instruction::LocalGet(idx_f));
            self.emit(Instruction::LocalGet(len));
            self.emit(Instruction::F64ConvertI32U);
            self.emit(Instruction::F64Lt);
            self.emit(Instruction::I32And);
          }

          self.emit(Instruction::If(BlockType::Result(res_ty)));
          self.block_depth += 1;
          {
            let local_key = some_binding.local();
            let b_wasm = self.bind_local_typed(local_key.clone(), ValType::F64, b_eff.clone());
            self.emit(Instruction::LocalGet(buf_tmp));
            if let Some(idx_i64) = native_idx {
              self.emit(Instruction::LocalGet(idx_i64));
              self.emit(Instruction::I32WrapI64);
            } else {
              self.emit(Instruction::LocalGet(idx_f64.expect("f64 index local")));
              self.emit(Instruction::I32TruncSatF64U);
            }
            self.emit(Instruction::I32Add);
            self.emit(Instruction::I32Load8U(mem_u8(12)));
            self.emit(Instruction::F64ConvertI32U);
            self.emit(Instruction::LocalSet(b_wasm));
            if needs_coll_drop {
              self.emit_rc_drop(buf_tmp);
            }
            let arm_res = self.emit_expr(some_body);
            self.unbind_local(&local_key);
            arm_res?;
          }
          self.emit(Instruction::Else);
          {
            if needs_coll_drop {
              self.emit_rc_drop(buf_tmp);
            }
            self.emit_expr(none_body)?;
          }
          self.emit(Instruction::End);
          self.block_depth -= 1;
        }
        FusedSource::Map(map_expr, key_expr, raw_k, _) => {
          let key_eff = self.effective_type(key_expr);
          let merged_k = merge_type_evidence(&raw_k, &key_eff);
          let k_val_ty = wasm_val_type(merged_k.as_ref());
          let k_is_heap = classify_ownership(merged_k.as_ref()).is_heap_managed() && k_val_ty == ValType::I32;

          let (map_tmp, needs_coll_drop) = if let Some(borrowed_idx) = self.try_borrow_dup_local(map_expr, &[key_expr]) {
            (borrowed_idx, false)
          } else {
            self.emit_expr(map_expr)?;
            let tmp = self.alloc_local(ValType::I32);
            self.emit(Instruction::LocalSet(tmp));
            (tmp, !map_expr.borrowed)
          };

          self.emit_expr_coerced(key_expr, merged_k.as_ref())?;
          let k_tmp = self.alloc_local(k_val_ty);
          self.emit(Instruction::LocalSet(k_tmp));

          let idx_tmp = self.alloc_local(ValType::I32);
          self.emit_map_find_index_with_depth(map_tmp, k_tmp, merged_k.as_ref(), 0)?;
          self.emit(Instruction::LocalSet(idx_tmp));
          if k_is_heap {
            self.emit_rc_drop(k_tmp);
          }

          self.emit(Instruction::LocalGet(idx_tmp));
          self.emit(Instruction::I32Const(0));
          self.emit(Instruction::I32GeS);
          self.emit(Instruction::If(BlockType::Result(res_ty)));
          self.block_depth += 1;
          {
            let local_key = some_binding.local();
            let b_wasm = self.bind_local_typed(local_key.clone(), p_ty, b_eff.clone());
            self.emit_slot_addr(map_tmp, idx_tmp, 4);
            self.emit_load_slot(24, p_ty);
            self.emit(Instruction::LocalSet(b_wasm));
            if b_is_heap {
              self.emit_rc_dup(b_wasm);
            }
            if needs_coll_drop {
              self.emit_rc_drop(map_tmp);
            }
            let arm_res = self.emit_expr(some_body);
            self.unbind_local(&local_key);
            arm_res?;
          }
          self.emit(Instruction::Else);
          {
            if needs_coll_drop {
              self.emit_rc_drop(map_tmp);
            }
            self.emit_expr(none_body)?;
          }
          self.emit(Instruction::End);
          self.block_depth -= 1;
        }
      }
      if matches!(expr_eff, CalcitTypeAnnotation::Never) {
        self.emit(Instruction::Drop);
        self.emit(Instruction::Unreachable);
      }
      Ok(())
    })();
    Some(emit_result)
  }
}

/// Peels leading `PerceusExprKind::Drop` nodes from `expr`, returning the dropped
/// locals in outer-to-inner order alongside the remaining inner body.
fn peel_leading_drops(mut expr: &PerceusExpr) -> (Vec<&PerceusLocal>, &PerceusExpr) {
  let mut drops = Vec::new();
  while let PerceusExprKind::Drop { local, body, .. } = &expr.kind {
    drops.push(local);
    expr = body.as_ref();
  }
  (drops, expr)
}

fn perceus_expr_mentions_local(expr: &PerceusExpr, target: &PerceusLocal) -> bool {
  match &expr.kind {
    PerceusExprKind::Local { sym, idx } => *idx == target.idx && *sym == target.sym,
    PerceusExprKind::Dup { local, body, .. }
    | PerceusExprKind::Drop { local, body, .. }
    | PerceusExprKind::DropReuse { local, body, .. } => local == target || perceus_expr_mentions_local(body, target),
    PerceusExprKind::ReuseAlloc { kind, .. } => match kind {
      ReuseAllocKind::StructUpdate { updates } => updates.iter().any(|u| perceus_expr_mentions_local(&u.value, target)),
      ReuseAllocKind::StructConstruct { fields, .. } => fields.iter().any(|(_, v)| perceus_expr_mentions_local(v, target)),
      ReuseAllocKind::EnumConstruct { payloads, .. } => payloads.iter().any(|p| perceus_expr_mentions_local(p, target)),
    },
    PerceusExprKind::Let { binding, init, body } => {
      perceus_expr_mentions_local(init, target)
        || (binding.local() != *target && body.iter().any(|e| perceus_expr_mentions_local(e, target)))
    }
    PerceusExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      perceus_expr_mentions_local(cond, target)
        || perceus_expr_mentions_local(then_branch, target)
        || perceus_expr_mentions_local(else_branch, target)
    }
    PerceusExprKind::Do(xs)
    | PerceusExprKind::Recur(xs)
    | PerceusExprKind::CallDirect { args: xs, .. }
    | PerceusExprKind::CallProc { args: xs, .. }
    | PerceusExprKind::EnumConstruct { payloads: xs, .. }
    | PerceusExprKind::ListLiteral { elements: xs, .. }
    | PerceusExprKind::SetLiteral { elements: xs, .. } => xs.iter().any(|x| perceus_expr_mentions_local(x, target)),
    PerceusExprKind::CallDynamic { callee, args } => {
      perceus_expr_mentions_local(callee, target) || args.iter().any(|a| perceus_expr_mentions_local(a, target))
    }
    PerceusExprKind::CallMethod { receiver, args, .. } => {
      perceus_expr_mentions_local(receiver, target) || args.iter().any(|a| perceus_expr_mentions_local(a, target))
    }
    PerceusExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      perceus_expr_mentions_local(trait_ref, target)
        || perceus_expr_mentions_local(receiver, target)
        || args.iter().any(|a| perceus_expr_mentions_local(a, target))
    }
    PerceusExprKind::StructConstruct { fields, .. } => fields.iter().any(|(_, v)| perceus_expr_mentions_local(v, target)),
    PerceusExprKind::StructFieldGet { target: recv, .. }
    | PerceusExprKind::DynBox { value: recv, .. }
    | PerceusExprKind::AnyBox { value: recv, .. }
    | PerceusExprKind::AnyDowncast { boxed: recv, .. } => perceus_expr_mentions_local(recv, target),
    PerceusExprKind::StructFieldUpdate { target: recv, updates } => {
      perceus_expr_mentions_local(recv, target) || updates.iter().any(|u| perceus_expr_mentions_local(&u.value, target))
    }
    PerceusExprKind::Match { scrutinee, arms, .. } => {
      perceus_expr_mentions_local(scrutinee, target)
        || arms.iter().any(|arm| {
          let shadowed = match &arm.pattern {
            PerceusMatchPattern::Variant { bindings, .. } => bindings.iter().any(|b| b.local() == *target),
            PerceusMatchPattern::Wildcard => false,
          };
          !shadowed && perceus_expr_mentions_local(&arm.body, target)
        })
    }
    PerceusExprKind::MapLiteral { entries, .. } => entries
      .iter()
      .any(|(k, v)| perceus_expr_mentions_local(k, target) || perceus_expr_mentions_local(v, target)),
    PerceusExprKind::Lambda { captures, func } => {
      if captures.iter().any(|c| c.local() == *target) {
        return true;
      }
      let shadowed = func.params.iter().chain(func.rest_param.iter()).any(|p| p.local() == *target);
      !shadowed && func.body.iter().any(|e| perceus_expr_mentions_local(e, target))
    }
    PerceusExprKind::ResetRef { target: ref_target, value } => {
      perceus_expr_mentions_local(ref_target, target) || perceus_expr_mentions_local(value, target)
    }
    PerceusExprKind::Literal(_) | PerceusExprKind::GlobalRef { .. } | PerceusExprKind::TypeValue(_) | PerceusExprKind::Opaque(_) => {
      false
    }
  }
}

fn perceus_expr_contains_lambda(expr: &PerceusExpr) -> bool {
  match &expr.kind {
    PerceusExprKind::Lambda { .. } => true,
    PerceusExprKind::Dup { body, .. } | PerceusExprKind::Drop { body, .. } | PerceusExprKind::DropReuse { body, .. } => {
      perceus_expr_contains_lambda(body)
    }
    PerceusExprKind::ReuseAlloc { kind, .. } => match kind {
      ReuseAllocKind::StructUpdate { updates } => updates.iter().any(|u| perceus_expr_contains_lambda(&u.value)),
      ReuseAllocKind::StructConstruct { fields, .. } => fields.iter().any(|(_, v)| perceus_expr_contains_lambda(v)),
      ReuseAllocKind::EnumConstruct { payloads, .. } => payloads.iter().any(perceus_expr_contains_lambda),
    },
    PerceusExprKind::Let { init, body, .. } => perceus_expr_contains_lambda(init) || body.iter().any(perceus_expr_contains_lambda),
    PerceusExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => perceus_expr_contains_lambda(cond) || perceus_expr_contains_lambda(then_branch) || perceus_expr_contains_lambda(else_branch),
    PerceusExprKind::Do(xs)
    | PerceusExprKind::Recur(xs)
    | PerceusExprKind::CallDirect { args: xs, .. }
    | PerceusExprKind::CallProc { args: xs, .. }
    | PerceusExprKind::EnumConstruct { payloads: xs, .. }
    | PerceusExprKind::ListLiteral { elements: xs, .. }
    | PerceusExprKind::SetLiteral { elements: xs, .. } => xs.iter().any(perceus_expr_contains_lambda),
    PerceusExprKind::CallDynamic { callee, args } => {
      perceus_expr_contains_lambda(callee) || args.iter().any(perceus_expr_contains_lambda)
    }
    PerceusExprKind::CallMethod { receiver, args, .. } => {
      perceus_expr_contains_lambda(receiver) || args.iter().any(perceus_expr_contains_lambda)
    }
    PerceusExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      perceus_expr_contains_lambda(trait_ref) || perceus_expr_contains_lambda(receiver) || args.iter().any(perceus_expr_contains_lambda)
    }
    PerceusExprKind::StructConstruct { fields, .. } => fields.iter().any(|(_, v)| perceus_expr_contains_lambda(v)),
    PerceusExprKind::StructFieldGet { target: recv, .. }
    | PerceusExprKind::DynBox { value: recv, .. }
    | PerceusExprKind::AnyBox { value: recv, .. }
    | PerceusExprKind::AnyDowncast { boxed: recv, .. } => perceus_expr_contains_lambda(recv),
    PerceusExprKind::StructFieldUpdate { target: recv, updates } => {
      perceus_expr_contains_lambda(recv) || updates.iter().any(|u| perceus_expr_contains_lambda(&u.value))
    }
    PerceusExprKind::Match { scrutinee, arms, .. } => {
      perceus_expr_contains_lambda(scrutinee) || arms.iter().any(|a| perceus_expr_contains_lambda(&a.body))
    }
    PerceusExprKind::MapLiteral { entries, .. } => entries
      .iter()
      .any(|(k, v)| perceus_expr_contains_lambda(k) || perceus_expr_contains_lambda(v)),
    PerceusExprKind::ResetRef { target, value } => perceus_expr_contains_lambda(target) || perceus_expr_contains_lambda(value),
    PerceusExprKind::Literal(_)
    | PerceusExprKind::Local { .. }
    | PerceusExprKind::GlobalRef { .. }
    | PerceusExprKind::TypeValue(_)
    | PerceusExprKind::Opaque(_) => false,
  }
}

fn perceus_expr_contains_reset_ref(expr: &PerceusExpr) -> bool {
  match &expr.kind {
    PerceusExprKind::ResetRef { .. } => true,
    PerceusExprKind::Dup { body, .. } | PerceusExprKind::Drop { body, .. } | PerceusExprKind::DropReuse { body, .. } => {
      perceus_expr_contains_reset_ref(body)
    }
    PerceusExprKind::ReuseAlloc { kind, .. } => match kind {
      ReuseAllocKind::StructUpdate { updates } => updates.iter().any(|u| perceus_expr_contains_reset_ref(&u.value)),
      ReuseAllocKind::StructConstruct { fields, .. } => fields.iter().any(|(_, v)| perceus_expr_contains_reset_ref(v)),
      ReuseAllocKind::EnumConstruct { payloads, .. } => payloads.iter().any(perceus_expr_contains_reset_ref),
    },
    PerceusExprKind::Let { init, body, .. } => {
      perceus_expr_contains_reset_ref(init) || body.iter().any(perceus_expr_contains_reset_ref)
    }
    PerceusExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      perceus_expr_contains_reset_ref(cond)
        || perceus_expr_contains_reset_ref(then_branch)
        || perceus_expr_contains_reset_ref(else_branch)
    }
    PerceusExprKind::Do(xs)
    | PerceusExprKind::Recur(xs)
    | PerceusExprKind::CallDirect { args: xs, .. }
    | PerceusExprKind::CallProc { args: xs, .. }
    | PerceusExprKind::EnumConstruct { payloads: xs, .. }
    | PerceusExprKind::ListLiteral { elements: xs, .. }
    | PerceusExprKind::SetLiteral { elements: xs, .. } => xs.iter().any(perceus_expr_contains_reset_ref),
    PerceusExprKind::CallDynamic { callee, args } => {
      perceus_expr_contains_reset_ref(callee) || args.iter().any(perceus_expr_contains_reset_ref)
    }
    PerceusExprKind::CallMethod { receiver, args, .. } => {
      perceus_expr_contains_reset_ref(receiver) || args.iter().any(perceus_expr_contains_reset_ref)
    }
    PerceusExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      perceus_expr_contains_reset_ref(trait_ref)
        || perceus_expr_contains_reset_ref(receiver)
        || args.iter().any(perceus_expr_contains_reset_ref)
    }
    PerceusExprKind::StructConstruct { fields, .. } => fields.iter().any(|(_, v)| perceus_expr_contains_reset_ref(v)),
    PerceusExprKind::StructFieldGet { target: recv, .. }
    | PerceusExprKind::DynBox { value: recv, .. }
    | PerceusExprKind::AnyBox { value: recv, .. }
    | PerceusExprKind::AnyDowncast { boxed: recv, .. } => perceus_expr_contains_reset_ref(recv),
    PerceusExprKind::StructFieldUpdate { target: recv, updates } => {
      perceus_expr_contains_reset_ref(recv) || updates.iter().any(|u| perceus_expr_contains_reset_ref(&u.value))
    }
    PerceusExprKind::Match { scrutinee, arms, .. } => {
      perceus_expr_contains_reset_ref(scrutinee) || arms.iter().any(|a| perceus_expr_contains_reset_ref(&a.body))
    }
    PerceusExprKind::MapLiteral { entries, .. } => entries
      .iter()
      .any(|(k, v)| perceus_expr_contains_reset_ref(k) || perceus_expr_contains_reset_ref(v)),
    PerceusExprKind::Lambda { func, .. } => func.body.iter().any(perceus_expr_contains_reset_ref),
    PerceusExprKind::Literal(_)
    | PerceusExprKind::Local { .. }
    | PerceusExprKind::GlobalRef { .. }
    | PerceusExprKind::TypeValue(_)
    | PerceusExprKind::Opaque(_) => false,
  }
}

/// Returns `true` if `scrut` is guaranteed not to be dropped, reused, or consumed
/// anywhere inside `expr` (so its heap payloads remain live for the duration of `expr`).
fn perceus_expr_scrutinee_safe_in_body(expr: &PerceusExpr, scrut: &PerceusLocal) -> bool {
  match &expr.kind {
    PerceusExprKind::Local { sym, idx } => {
      if *idx == scrut.idx && *sym == scrut.sym {
        expr.borrowed
      } else {
        true
      }
    }
    PerceusExprKind::Drop { local, body, .. } | PerceusExprKind::DropReuse { local, body, .. } => {
      local != scrut && perceus_expr_scrutinee_safe_in_body(body, scrut)
    }
    PerceusExprKind::Dup { body, .. } => perceus_expr_scrutinee_safe_in_body(body, scrut),
    PerceusExprKind::ReuseAlloc { kind, .. } => match kind {
      ReuseAllocKind::StructUpdate { updates } => updates.iter().all(|u| perceus_expr_scrutinee_safe_in_body(&u.value, scrut)),
      ReuseAllocKind::StructConstruct { fields, .. } => fields.iter().all(|(_, v)| perceus_expr_scrutinee_safe_in_body(v, scrut)),
      ReuseAllocKind::EnumConstruct { payloads, .. } => payloads.iter().all(|p| perceus_expr_scrutinee_safe_in_body(p, scrut)),
    },
    PerceusExprKind::Let { binding, init, body } => {
      perceus_expr_scrutinee_safe_in_body(init, scrut)
        && (binding.local() == *scrut || body.iter().all(|e| perceus_expr_scrutinee_safe_in_body(e, scrut)))
    }
    PerceusExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      perceus_expr_scrutinee_safe_in_body(cond, scrut)
        && perceus_expr_scrutinee_safe_in_body(then_branch, scrut)
        && perceus_expr_scrutinee_safe_in_body(else_branch, scrut)
    }
    PerceusExprKind::Do(xs)
    | PerceusExprKind::Recur(xs)
    | PerceusExprKind::CallDirect { args: xs, .. }
    | PerceusExprKind::CallProc { args: xs, .. }
    | PerceusExprKind::EnumConstruct { payloads: xs, .. }
    | PerceusExprKind::ListLiteral { elements: xs, .. }
    | PerceusExprKind::SetLiteral { elements: xs, .. } => xs.iter().all(|x| perceus_expr_scrutinee_safe_in_body(x, scrut)),
    PerceusExprKind::CallDynamic { callee, args } => {
      perceus_expr_scrutinee_safe_in_body(callee, scrut) && args.iter().all(|a| perceus_expr_scrutinee_safe_in_body(a, scrut))
    }
    PerceusExprKind::CallMethod { receiver, args, .. } => {
      perceus_expr_scrutinee_safe_in_body(receiver, scrut) && args.iter().all(|a| perceus_expr_scrutinee_safe_in_body(a, scrut))
    }
    PerceusExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      perceus_expr_scrutinee_safe_in_body(trait_ref, scrut)
        && perceus_expr_scrutinee_safe_in_body(receiver, scrut)
        && args.iter().all(|a| perceus_expr_scrutinee_safe_in_body(a, scrut))
    }
    PerceusExprKind::StructConstruct { fields, .. } => fields.iter().all(|(_, v)| perceus_expr_scrutinee_safe_in_body(v, scrut)),
    PerceusExprKind::StructFieldGet { target: recv, .. } => {
      matches!(&recv.kind, PerceusExprKind::Local { sym, idx } if *idx == scrut.idx && *sym == scrut.sym)
        || perceus_expr_scrutinee_safe_in_body(recv, scrut)
    }
    PerceusExprKind::DynBox { value: recv, .. }
    | PerceusExprKind::AnyBox { value: recv, .. }
    | PerceusExprKind::AnyDowncast { boxed: recv, .. } => perceus_expr_scrutinee_safe_in_body(recv, scrut),
    PerceusExprKind::StructFieldUpdate { target: recv, updates } => {
      perceus_expr_scrutinee_safe_in_body(recv, scrut) && updates.iter().all(|u| perceus_expr_scrutinee_safe_in_body(&u.value, scrut))
    }
    PerceusExprKind::Match { scrutinee, arms, .. } => {
      let scrut_ok = matches!(&scrutinee.kind, PerceusExprKind::Local { sym, idx } if *idx == scrut.idx && *sym == scrut.sym)
        || perceus_expr_scrutinee_safe_in_body(scrutinee, scrut);
      scrut_ok
        && arms.iter().all(|arm| {
          let shadowed = match &arm.pattern {
            PerceusMatchPattern::Variant { bindings, .. } => bindings.iter().any(|b| b.local() == *scrut),
            PerceusMatchPattern::Wildcard => false,
          };
          shadowed || perceus_expr_scrutinee_safe_in_body(&arm.body, scrut)
        })
    }
    PerceusExprKind::MapLiteral { entries, .. } => entries
      .iter()
      .all(|(k, v)| perceus_expr_scrutinee_safe_in_body(k, scrut) && perceus_expr_scrutinee_safe_in_body(v, scrut)),
    PerceusExprKind::Lambda { captures, .. } => !captures.iter().any(|c| c.local() == *scrut),
    PerceusExprKind::ResetRef { .. } => false,
    PerceusExprKind::Literal(_) | PerceusExprKind::GlobalRef { .. } | PerceusExprKind::TypeValue(_) | PerceusExprKind::Opaque(_) => {
      true
    }
  }
}

/// Checks whether `target` is used strictly in read-only borrowed positions within `expr`
/// and counts how many times `Drop(target)` executes along every control-flow path.
/// Returns `Some(0)` (borrowed/unused, not dropped), `Some(1)` (dropped exactly once on all
/// paths, with no post-drop use), or `None` (escaping, consumed, dup'd, reused, or unbalanced).
fn analyze_borrowed_binding(expr: &PerceusExpr, target: &PerceusLocal) -> Option<u32> {
  match &expr.kind {
    PerceusExprKind::Local { sym, idx } => {
      if *idx == target.idx && *sym == target.sym {
        expr.borrowed.then_some(0)
      } else {
        Some(0)
      }
    }
    PerceusExprKind::Literal(_) | PerceusExprKind::GlobalRef { .. } | PerceusExprKind::TypeValue(_) | PerceusExprKind::Opaque(_) => {
      Some(0)
    }
    PerceusExprKind::Dup { local, body, .. } => {
      if local == target {
        None
      } else {
        analyze_borrowed_binding(body, target)
      }
    }
    PerceusExprKind::Drop { local, body, .. } => {
      if local == target {
        if perceus_expr_mentions_local(body, target) { None } else { Some(1) }
      } else {
        analyze_borrowed_binding(body, target)
      }
    }
    PerceusExprKind::DropReuse { local, body, .. } => {
      if local == target {
        None
      } else {
        analyze_borrowed_binding(body, target)
      }
    }
    PerceusExprKind::ReuseAlloc { kind, .. } => match kind {
      ReuseAllocKind::StructUpdate { updates } => analyze_seq_borrowed(updates.iter().map(|u| &u.value), target),
      ReuseAllocKind::StructConstruct { fields, .. } => analyze_seq_borrowed(fields.iter().map(|(_, v)| v), target),
      ReuseAllocKind::EnumConstruct { payloads, .. } => analyze_seq_borrowed(payloads.iter(), target),
    },
    PerceusExprKind::StructFieldGet { target: recv, .. } => {
      if matches!(&recv.kind, PerceusExprKind::Local { sym, idx } if *idx == target.idx && *sym == target.sym) {
        Some(0)
      } else {
        analyze_borrowed_binding(recv, target)
      }
    }
    PerceusExprKind::Match { scrutinee, arms, .. } => {
      let scrut_drops = if matches!(&scrutinee.kind, PerceusExprKind::Local { sym, idx } if *idx == target.idx && *sym == target.sym) {
        0
      } else {
        analyze_borrowed_binding(scrutinee, target)?
      };
      if arms.is_empty() {
        return Some(scrut_drops);
      }
      let mut expected_arm_drops: Option<u32> = None;
      for arm in arms {
        let shadowed = match &arm.pattern {
          PerceusMatchPattern::Variant { bindings, .. } => bindings.iter().any(|b| b.local() == *target),
          PerceusMatchPattern::Wildcard => false,
        };
        let arm_drops = if shadowed {
          0
        } else if scrut_drops == 1 {
          if perceus_expr_mentions_local(&arm.body, target) {
            return None;
          }
          0
        } else {
          analyze_borrowed_binding(&arm.body, target)?
        };
        match expected_arm_drops {
          None => expected_arm_drops = Some(arm_drops),
          Some(prev) if prev == arm_drops => {}
          Some(_) => return None,
        }
      }
      let total = scrut_drops + expected_arm_drops.unwrap_or(0);
      (total <= 1).then_some(total)
    }
    PerceusExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      let cond_drops = analyze_borrowed_binding(cond, target)?;
      if cond_drops == 1 {
        if perceus_expr_mentions_local(then_branch, target) || perceus_expr_mentions_local(else_branch, target) {
          return None;
        }
        return Some(1);
      }
      let then_drops = analyze_borrowed_binding(then_branch, target)?;
      let else_drops = analyze_borrowed_binding(else_branch, target)?;
      (then_drops == else_drops).then_some(then_drops)
    }
    PerceusExprKind::Let { binding, init, body } => {
      let init_drops = analyze_borrowed_binding(init, target)?;
      if binding.local() == *target {
        return Some(init_drops);
      }
      if init_drops == 1 {
        if body.iter().any(|e| perceus_expr_mentions_local(e, target)) {
          return None;
        }
        return Some(1);
      }
      analyze_seq_borrowed(body.iter(), target)
    }
    PerceusExprKind::CallProc { proc, args } => {
      let mut total = 0u32;
      for (i, arg) in args.iter().enumerate() {
        if total == 1 {
          if perceus_expr_mentions_local(arg, target) {
            return None;
          }
        } else if matches!(&arg.kind, PerceusExprKind::Local { sym, idx } if *idx == target.idx && *sym == target.sym)
          && !arg.borrowed
          && calcit_core::perceus_rc::proc_arg_supports_borrow(*proc, i, args.len())
        {
          // Last-use `CallProc` on a borrow-capable slot drops `target` inside the builtin;
          // flipping `borrowed = true` during drop-stripping elides that drop.
          total += 1;
        } else {
          total += analyze_borrowed_binding(arg, target)?;
          if total > 1 {
            return None;
          }
        }
      }
      Some(total)
    }
    PerceusExprKind::Do(xs)
    | PerceusExprKind::Recur(xs)
    | PerceusExprKind::CallDirect { args: xs, .. }
    | PerceusExprKind::EnumConstruct { payloads: xs, .. }
    | PerceusExprKind::ListLiteral { elements: xs, .. }
    | PerceusExprKind::SetLiteral { elements: xs, .. } => analyze_seq_borrowed(xs.iter(), target),
    PerceusExprKind::CallDynamic { callee, args } => analyze_seq_borrowed(std::iter::once(callee.as_ref()).chain(args.iter()), target),
    PerceusExprKind::CallMethod { receiver, args, .. } => {
      analyze_seq_borrowed(std::iter::once(receiver.as_ref()).chain(args.iter()), target)
    }
    PerceusExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => analyze_seq_borrowed([trait_ref.as_ref(), receiver.as_ref()].into_iter().chain(args.iter()), target),
    PerceusExprKind::StructConstruct { fields, .. } => analyze_seq_borrowed(fields.iter().map(|(_, v)| v), target),
    PerceusExprKind::StructFieldUpdate { target: recv, updates } => {
      analyze_seq_borrowed(std::iter::once(recv.as_ref()).chain(updates.iter().map(|u| &u.value)), target)
    }
    PerceusExprKind::MapLiteral { entries, .. } => analyze_seq_borrowed(entries.iter().flat_map(|(k, v)| [k, v]), target),
    PerceusExprKind::DynBox { value, .. }
    | PerceusExprKind::AnyBox { value, .. }
    | PerceusExprKind::AnyDowncast { boxed: value, .. } => analyze_borrowed_binding(value, target),
    PerceusExprKind::Lambda { captures, .. } => {
      if captures.iter().any(|c| c.local() == *target) {
        None
      } else {
        Some(0)
      }
    }
    PerceusExprKind::ResetRef { .. } => None,
  }
}

fn analyze_seq_borrowed<'e>(iter: impl Iterator<Item = &'e PerceusExpr>, target: &PerceusLocal) -> Option<u32> {
  let mut total = 0u32;
  for e in iter {
    if total == 1 {
      if perceus_expr_mentions_local(e, target) {
        return None;
      }
    } else {
      total += analyze_borrowed_binding(e, target)?;
      if total > 1 {
        return None;
      }
    }
  }
  Some(total)
}

enum BorrowedListLookup<'e> {
  GetOr {
    xs_local: PerceusLocal,
    xs_wasm_idx: u32,
    idx_expr: &'e PerceusExpr,
    def_local: PerceusLocal,
    def_wasm_idx: u32,
  },
  GetUnwrap {
    xs_local: PerceusLocal,
    xs_wasm_idx: u32,
    idx_expr: &'e PerceusExpr,
  },
}

/// Extracts `(xs_expr, idx_expr)` from a `List` `.get`/`.nth` or `calcit.core`/`calcit.internal` nth call.
fn extract_list_get_parts(expr: &PerceusExpr) -> Option<(&PerceusExpr, &PerceusExpr)> {
  match &expr.kind {
    PerceusExprKind::CallMethod { receiver, method, args }
      if matches!(method.trim_start_matches('.').trim_start_matches(':'), "get" | "nth") && args.len() == 1 =>
    {
      Some((receiver.as_ref(), &args[0]))
    }
    PerceusExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } if args.len() == 2
      && ((callee_ns.as_ref() == "calcit.internal" && callee_def.as_ref() == "&seq-list-nth")
        || (callee_ns.as_ref() == "calcit.core" && matches!(callee_def.as_ref(), "nth" | "get"))) =>
    {
      Some((&args[0], &args[1]))
    }
    _ => None,
  }
}

/// Matches a fused `List` lookup (`.get-or`, `.unwrap-or (.get xs i) def`, or `.unwrap (.get xs i)`).
fn extract_fused_list_lookup(expr: &PerceusExpr) -> Option<(&PerceusExpr, &PerceusExpr, Option<&PerceusExpr>)> {
  let PerceusExprKind::CallMethod { receiver, method, args } = &expr.kind else {
    return None;
  };
  let clean = method.trim_start_matches('.').trim_start_matches(':');
  match clean {
    "get-or" if args.len() == 2 => Some((receiver.as_ref(), &args[0], Some(&args[1]))),
    "unwrap-or" if args.len() == 1 => {
      let (xs_expr, idx_expr) = extract_list_get_parts(receiver)?;
      Some((xs_expr, idx_expr, Some(&args[0])))
    }
    "unwrap" if args.is_empty() => {
      let (xs_expr, idx_expr) = extract_list_get_parts(receiver)?;
      Some((xs_expr, idx_expr, None))
    }
    _ => None,
  }
}

/// Checks whether `expr` is either a borrowed `Local` (when `allow_borrowed_local` is true)
/// or `Dup(local, Local(local))`, returning the `PerceusLocal`.
fn extract_live_local_expr(expr: &PerceusExpr, allow_borrowed_local: bool) -> Option<PerceusLocal> {
  if allow_borrowed_local && expr.borrowed {
    if let PerceusExprKind::Local { sym, idx } = &expr.kind {
      return Some(PerceusLocal::new(sym.clone(), *idx));
    }
    return None;
  }
  if !expr.borrowed
    && let PerceusExprKind::Dup { local, body, .. } = &expr.kind
    && matches!(&body.kind, PerceusExprKind::Local { sym, idx } if *idx == local.idx && sym == &local.sym)
  {
    return Some(local.clone());
  }
  None
}

impl<'a> FnCodegen<'a> {
  fn resolve_live_i32_local(&self, expr: &PerceusExpr, allow_borrowed_local: bool) -> Option<(PerceusLocal, u32)> {
    let local = extract_live_local_expr(expr, allow_borrowed_local)?;
    if self.lookup_native_local(&local).is_some() {
      return None;
    }
    let wasm_idx = self.lookup_local(&local).ok()?;
    if self.local_wasm_type(wasm_idx) != ValType::I32 {
      return None;
    }
    Some((local, wasm_idx))
  }

  fn match_borrowed_list_lookup<'e>(&mut self, init: &'e PerceusExpr) -> Option<BorrowedListLookup<'e>> {
    let (xs_expr, idx_expr, default_expr) = extract_fused_list_lookup(init)?;
    let xs_eff = self.effective_type(xs_expr);
    let elem_ty = extract_list_elem_type(xs_eff.as_ref())?;
    if wasm_val_type(elem_ty.as_ref()) != ValType::I32
      || !classify_ownership(elem_ty.as_ref()).is_heap_managed()
      || resolve_union_def(elem_ty.as_ref()).is_some()
    {
      return None;
    }
    let (xs_local, xs_wasm_idx) = self.resolve_live_i32_local(xs_expr, true)?;
    if !FnCodegen::expr_cannot_drop_local(idx_expr, &xs_local) {
      return None;
    }
    if let Some(def_expr) = default_expr {
      let def_eff = self.effective_type(def_expr);
      if wasm_val_type(def_eff.as_ref()) != ValType::I32
        || !effective_ownership(def_expr.ownership, def_eff.as_ref()).is_heap_managed()
        || resolve_union_def(def_eff.as_ref()).is_some()
      {
        return None;
      }
      // Require `Dup(def_local, Local(def_local))` so eliding `Dup` + eliding `Drop(local)` is 0-sum RC.
      let (def_local, def_wasm_idx) = self.resolve_live_i32_local(def_expr, false)?;
      if !FnCodegen::expr_cannot_drop_local(idx_expr, &def_local) {
        return None;
      }
      Some(BorrowedListLookup::GetOr {
        xs_local,
        xs_wasm_idx,
        idx_expr,
        def_local,
        def_wasm_idx,
      })
    } else {
      Some(BorrowedListLookup::GetUnwrap {
        xs_local,
        xs_wasm_idx,
        idx_expr,
      })
    }
  }
}

/// Conservatively verifies that along every control-flow path in `expr` up to `Drop(target)`,
/// no local in `sources` is dropped, consumed, or mutated.
/// Returns:
/// - `Some(true)`: safe, and `target` has been dropped on all paths through `expr`.
/// - `Some(false)`: safe so far, and `target` has not yet been dropped.
/// - `None`: unsafe (a source may be dropped, consumed, or mutated before `Drop(target)`).
fn expr_sources_unmodified_before_drop(expr: &PerceusExpr, target: &PerceusLocal, sources: &[PerceusLocal]) -> Option<bool> {
  if sources.is_empty() {
    return Some(false);
  }
  let mentions_any_source = |e: &PerceusExpr| sources.iter().any(|s| perceus_expr_mentions_local(e, s));
  match &expr.kind {
    PerceusExprKind::Literal(_) | PerceusExprKind::GlobalRef { .. } | PerceusExprKind::TypeValue(_) | PerceusExprKind::Opaque(_) => {
      Some(false)
    }
    PerceusExprKind::Local { sym, idx } => {
      if sources.iter().any(|s| s.idx == *idx && s.sym == *sym) {
        expr.borrowed.then_some(false)
      } else {
        Some(false)
      }
    }
    PerceusExprKind::Dup { local, body, .. } => {
      if sources.contains(local) {
        None
      } else {
        expr_sources_unmodified_before_drop(body, target, sources)
      }
    }
    PerceusExprKind::Drop { local, body, .. } => {
      if local == target {
        Some(true)
      } else if sources.contains(local) {
        None
      } else {
        expr_sources_unmodified_before_drop(body, target, sources)
      }
    }
    PerceusExprKind::DropReuse { local, body, .. } => {
      if local == target || sources.contains(local) {
        None
      } else {
        expr_sources_unmodified_before_drop(body, target, sources)
      }
    }
    PerceusExprKind::StructFieldGet { target: recv, .. } => {
      if let PerceusExprKind::Local { sym, idx } = &recv.kind
        && sources.iter().any(|s| s.idx == *idx && s.sym == *sym)
      {
        return Some(false);
      }
      expr_sources_unmodified_before_drop(recv, target, sources)
    }
    PerceusExprKind::CallProc { proc, args } => {
      if !FnCodegen::is_pure_scalar_proc(*proc) {
        return None;
      }
      let mut dropped = false;
      for (i, arg) in args.iter().enumerate() {
        if dropped {
          break;
        }
        if (matches!(&arg.kind, PerceusExprKind::Local { sym, idx } if *idx == target.idx && *sym == target.sym)
          && !arg.borrowed
          && calcit_core::perceus_rc::proc_arg_supports_borrow(*proc, i, args.len()))
          || expr_sources_unmodified_before_drop(arg, target, sources)?
        {
          dropped = true;
        }
      }
      Some(dropped)
    }
    PerceusExprKind::StructConstruct { fields, .. } => {
      if fields.iter().any(|(_, v)| mentions_any_source(v)) {
        return None;
      }
      seq_sources_unmodified_before_drop(fields.iter().map(|(_, v)| v), target, sources)
    }
    PerceusExprKind::EnumConstruct { payloads, .. } => {
      if payloads.iter().any(mentions_any_source) {
        return None;
      }
      seq_sources_unmodified_before_drop(payloads.iter(), target, sources)
    }
    PerceusExprKind::ReuseAlloc { kind, .. } => match kind {
      ReuseAllocKind::StructUpdate { updates } => {
        if updates.iter().any(|u| mentions_any_source(&u.value)) {
          return None;
        }
        seq_sources_unmodified_before_drop(updates.iter().map(|u| &u.value), target, sources)
      }
      ReuseAllocKind::StructConstruct { fields, .. } => {
        if fields.iter().any(|(_, v)| mentions_any_source(v)) {
          return None;
        }
        seq_sources_unmodified_before_drop(fields.iter().map(|(_, v)| v), target, sources)
      }
      ReuseAllocKind::EnumConstruct { payloads, .. } => {
        if payloads.iter().any(mentions_any_source) {
          return None;
        }
        seq_sources_unmodified_before_drop(payloads.iter(), target, sources)
      }
    },
    PerceusExprKind::Let { binding, init, body } => {
      if expr_sources_unmodified_before_drop(init, target, sources)? {
        return Some(true);
      }
      if binding.local() == *target {
        return Some(false);
      }
      let active_sources: Vec<PerceusLocal> = sources.iter().filter(|s| **s != binding.local()).cloned().collect();
      seq_sources_unmodified_before_drop(body.iter(), target, &active_sources)
    }
    PerceusExprKind::Do(items) => seq_sources_unmodified_before_drop(items.iter(), target, sources),
    PerceusExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      if expr_sources_unmodified_before_drop(cond, target, sources)? {
        return Some(true);
      }
      let then_dropped = expr_sources_unmodified_before_drop(then_branch, target, sources)?;
      let else_dropped = expr_sources_unmodified_before_drop(else_branch, target, sources)?;
      Some(then_dropped && else_dropped)
    }
    PerceusExprKind::Match { scrutinee, arms, .. } => {
      if expr_sources_unmodified_before_drop(scrutinee, target, sources)? {
        return Some(true);
      }
      if arms.is_empty() {
        return Some(false);
      }
      let mut all_dropped = true;
      for arm in arms {
        let arm_dropped = match &arm.pattern {
          PerceusMatchPattern::Variant { bindings, .. } => {
            if bindings.iter().any(|b| b.local() == *target) {
              false
            } else {
              let active_sources: Vec<PerceusLocal> = sources
                .iter()
                .filter(|s| !bindings.iter().any(|b| b.local() == **s))
                .cloned()
                .collect();
              expr_sources_unmodified_before_drop(&arm.body, target, &active_sources)?
            }
          }
          PerceusMatchPattern::Wildcard => expr_sources_unmodified_before_drop(&arm.body, target, sources)?,
        };
        all_dropped &= arm_dropped;
      }
      Some(all_dropped)
    }
    PerceusExprKind::CallMethod { receiver, method, args } => {
      // Allow another read-only fused list lookup (e.g., `bj` lookup in `nbody` while `bi` is borrowed)
      // or read-only `.len` / `.count` / `.empty?` on a live source.
      if let Some((xs_expr, idx_expr, default_expr)) = extract_fused_list_lookup(expr) {
        let xs_ok = extract_live_local_expr(xs_expr, true).is_some()
          || (!mentions_any_source(xs_expr) && expr_sources_unmodified_before_drop(xs_expr, target, sources).is_some());
        if !xs_ok {
          return None;
        }
        let idx_dropped = expr_sources_unmodified_before_drop(idx_expr, target, sources)?;
        if idx_dropped {
          return Some(true);
        }
        if let Some(def_expr) = default_expr {
          if extract_live_local_expr(def_expr, true).is_some() {
            return Some(false);
          }
          return expr_sources_unmodified_before_drop(def_expr, target, sources);
        }
        return Some(false);
      }
      let clean = method.trim_start_matches('.').trim_start_matches(':');
      if matches!(clean, "len" | "count" | "empty?") && args.is_empty() && extract_live_local_expr(receiver, true).is_some() {
        return Some(false);
      }
      if mentions_any_source(receiver) || args.iter().any(mentions_any_source) {
        return None;
      }
      seq_sources_unmodified_before_drop(std::iter::once(receiver.as_ref()).chain(args.iter()), target, sources)
    }
    PerceusExprKind::CallDirect { args, .. } => {
      if args.iter().any(mentions_any_source) {
        return None;
      }
      seq_sources_unmodified_before_drop(args.iter(), target, sources)
    }
    PerceusExprKind::CallDynamic { callee, args } => {
      if mentions_any_source(callee) || args.iter().any(mentions_any_source) {
        return None;
      }
      seq_sources_unmodified_before_drop(std::iter::once(callee.as_ref()).chain(args.iter()), target, sources)
    }
    PerceusExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      if mentions_any_source(trait_ref) || mentions_any_source(receiver) || args.iter().any(mentions_any_source) {
        return None;
      }
      seq_sources_unmodified_before_drop(
        [trait_ref.as_ref(), receiver.as_ref()].into_iter().chain(args.iter()),
        target,
        sources,
      )
    }
    PerceusExprKind::Recur(args) => {
      // `Recur` evaluates all arguments left-to-right into temporaries before updating loop
      // parameters, so forwarding a bare or dup'd source local as a recur argument does not
      // drop or mutate it before `Drop(target)` completes in a sibling argument.
      let mut dropped = false;
      for arg in args {
        if dropped {
          break;
        }
        if matches!(&arg.kind, PerceusExprKind::Local { sym, idx } if sources.iter().any(|s| s.idx == *idx && s.sym == *sym))
          || extract_live_local_expr(arg, true).is_some()
        {
          continue;
        }
        if expr_sources_unmodified_before_drop(arg, target, sources)? {
          dropped = true;
        }
      }
      Some(dropped)
    }
    PerceusExprKind::ResetRef { .. } | PerceusExprKind::Lambda { .. } => None,
    _ => {
      if mentions_any_source(expr) {
        None
      } else {
        Some(false)
      }
    }
  }
}

fn seq_sources_unmodified_before_drop<'e>(
  iter: impl Iterator<Item = &'e PerceusExpr>,
  target: &PerceusLocal,
  sources: &[PerceusLocal],
) -> Option<bool> {
  for e in iter {
    if expr_sources_unmodified_before_drop(e, target, sources)? {
      return Some(true);
    }
  }
  Some(false)
}

/// Clones `expr` while removing `PerceusExprKind::Drop` nodes for locals in `elided`,
/// respecting lexical shadowing. Caller guarantees `expr` contains no `Lambda` nodes
/// (whose `Box<PerceusFn>` pointer identity is indexed in `registry.lambda_by_ptr`).
fn strip_elided_drops(expr: &PerceusExpr, elided: &HashSet<PerceusLocal>) -> PerceusExpr {
  if elided.is_empty() {
    return expr.clone();
  }
  match &expr.kind {
    PerceusExprKind::Drop { local, body, ty } => {
      if elided.contains(local) {
        strip_elided_drops(body, elided)
      } else {
        PerceusExpr {
          ty: expr.ty.clone(),
          ownership: expr.ownership,
          borrowed: expr.borrowed,
          kind: PerceusExprKind::Drop {
            local: local.clone(),
            ty: ty.clone(),
            body: Box::new(strip_elided_drops(body, elided)),
          },
        }
      }
    }
    PerceusExprKind::Dup { local, ty, body } => PerceusExpr {
      ty: expr.ty.clone(),
      ownership: expr.ownership,
      borrowed: expr.borrowed,
      kind: PerceusExprKind::Dup {
        local: local.clone(),
        ty: ty.clone(),
        body: Box::new(strip_elided_drops(body, elided)),
      },
    },
    PerceusExprKind::DropReuse { local, ty, token, body } => PerceusExpr {
      ty: expr.ty.clone(),
      ownership: expr.ownership,
      borrowed: expr.borrowed,
      kind: PerceusExprKind::DropReuse {
        local: local.clone(),
        ty: ty.clone(),
        token: *token,
        body: Box::new(strip_elided_drops(body, elided)),
      },
    },
    PerceusExprKind::ReuseAlloc { token, layout, kind } => {
      let new_kind = match kind {
        ReuseAllocKind::StructUpdate { updates } => ReuseAllocKind::StructUpdate {
          updates: updates
            .iter()
            .map(|u| calcit_core::perceus_rc::PerceusStructFieldUpdate {
              field: u.field.clone(),
              field_index: u.field_index,
              value: strip_elided_drops(&u.value, elided),
            })
            .collect(),
        },
        ReuseAllocKind::StructConstruct { struct_def, fields } => ReuseAllocKind::StructConstruct {
          struct_def: struct_def.clone(),
          fields: fields.iter().map(|(t, v)| (t.clone(), strip_elided_drops(v, elided))).collect(),
        },
        ReuseAllocKind::EnumConstruct {
          enum_def,
          variant,
          variant_index,
          payloads,
        } => ReuseAllocKind::EnumConstruct {
          enum_def: enum_def.clone(),
          variant: variant.clone(),
          variant_index: *variant_index,
          payloads: payloads.iter().map(|p| strip_elided_drops(p, elided)).collect(),
        },
      };
      PerceusExpr {
        ty: expr.ty.clone(),
        ownership: expr.ownership,
        borrowed: expr.borrowed,
        kind: PerceusExprKind::ReuseAlloc {
          token: *token,
          layout: layout.clone(),
          kind: new_kind,
        },
      }
    }
    PerceusExprKind::Let { binding, init, body } => {
      let new_init = Box::new(strip_elided_drops(init, elided));
      let b_local = binding.local();
      let new_body = if elided.contains(&b_local) {
        let mut filtered = elided.clone();
        filtered.remove(&b_local);
        body.iter().map(|e| strip_elided_drops(e, &filtered)).collect()
      } else {
        body.iter().map(|e| strip_elided_drops(e, elided)).collect()
      };
      PerceusExpr {
        ty: expr.ty.clone(),
        ownership: expr.ownership,
        borrowed: expr.borrowed,
        kind: PerceusExprKind::Let {
          binding: binding.clone(),
          init: new_init,
          body: new_body,
        },
      }
    }
    PerceusExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => PerceusExpr {
      ty: expr.ty.clone(),
      ownership: expr.ownership,
      borrowed: expr.borrowed,
      kind: PerceusExprKind::If {
        cond: Box::new(strip_elided_drops(cond, elided)),
        then_branch: Box::new(strip_elided_drops(then_branch, elided)),
        else_branch: Box::new(strip_elided_drops(else_branch, elided)),
      },
    },
    PerceusExprKind::Do(xs) => PerceusExpr {
      ty: expr.ty.clone(),
      ownership: expr.ownership,
      borrowed: expr.borrowed,
      kind: PerceusExprKind::Do(xs.iter().map(|e| strip_elided_drops(e, elided)).collect()),
    },
    PerceusExprKind::Recur(xs) => PerceusExpr {
      ty: expr.ty.clone(),
      ownership: expr.ownership,
      borrowed: expr.borrowed,
      kind: PerceusExprKind::Recur(xs.iter().map(|e| strip_elided_drops(e, elided)).collect()),
    },
    PerceusExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } => PerceusExpr {
      ty: expr.ty.clone(),
      ownership: expr.ownership,
      borrowed: expr.borrowed,
      kind: PerceusExprKind::CallDirect {
        callee_ns: callee_ns.clone(),
        callee_def: callee_def.clone(),
        args: args.iter().map(|a| strip_elided_drops(a, elided)).collect(),
      },
    },
    PerceusExprKind::CallProc { proc, args } => PerceusExpr {
      ty: expr.ty.clone(),
      ownership: expr.ownership,
      borrowed: expr.borrowed,
      kind: PerceusExprKind::CallProc {
        proc: *proc,
        args: args
          .iter()
          .enumerate()
          .map(|(i, a)| {
            if let PerceusExprKind::Local { sym, idx } = &a.kind
              && !a.borrowed
              && elided.contains(&PerceusLocal::new(sym.clone(), *idx))
              && calcit_core::perceus_rc::proc_arg_supports_borrow(*proc, i, args.len())
            {
              let mut borrowed_arg = a.clone();
              borrowed_arg.borrowed = true;
              borrowed_arg
            } else {
              strip_elided_drops(a, elided)
            }
          })
          .collect(),
      },
    },
    PerceusExprKind::CallDynamic { callee, args } => PerceusExpr {
      ty: expr.ty.clone(),
      ownership: expr.ownership,
      borrowed: expr.borrowed,
      kind: PerceusExprKind::CallDynamic {
        callee: Box::new(strip_elided_drops(callee, elided)),
        args: args.iter().map(|a| strip_elided_drops(a, elided)).collect(),
      },
    },
    PerceusExprKind::CallMethod { receiver, method, args } => PerceusExpr {
      ty: expr.ty.clone(),
      ownership: expr.ownership,
      borrowed: expr.borrowed,
      kind: PerceusExprKind::CallMethod {
        receiver: Box::new(strip_elided_drops(receiver, elided)),
        method: method.clone(),
        args: args.iter().map(|a| strip_elided_drops(a, elided)).collect(),
      },
    },
    PerceusExprKind::TraitCall {
      trait_def,
      trait_ref,
      method,
      receiver,
      args,
    } => PerceusExpr {
      ty: expr.ty.clone(),
      ownership: expr.ownership,
      borrowed: expr.borrowed,
      kind: PerceusExprKind::TraitCall {
        trait_def: trait_def.clone(),
        trait_ref: Box::new(strip_elided_drops(trait_ref, elided)),
        method: method.clone(),
        receiver: Box::new(strip_elided_drops(receiver, elided)),
        args: args.iter().map(|a| strip_elided_drops(a, elided)).collect(),
      },
    },
    PerceusExprKind::StructConstruct { struct_def, fields } => PerceusExpr {
      ty: expr.ty.clone(),
      ownership: expr.ownership,
      borrowed: expr.borrowed,
      kind: PerceusExprKind::StructConstruct {
        struct_def: struct_def.clone(),
        fields: fields.iter().map(|(t, v)| (t.clone(), strip_elided_drops(v, elided))).collect(),
      },
    },
    PerceusExprKind::StructFieldGet {
      target,
      field,
      field_index,
    } => PerceusExpr {
      ty: expr.ty.clone(),
      ownership: expr.ownership,
      borrowed: expr.borrowed,
      kind: PerceusExprKind::StructFieldGet {
        target: Box::new(strip_elided_drops(target, elided)),
        field: field.clone(),
        field_index: *field_index,
      },
    },
    PerceusExprKind::StructFieldUpdate { target, updates } => PerceusExpr {
      ty: expr.ty.clone(),
      ownership: expr.ownership,
      borrowed: expr.borrowed,
      kind: PerceusExprKind::StructFieldUpdate {
        target: Box::new(strip_elided_drops(target, elided)),
        updates: updates
          .iter()
          .map(|u| calcit_core::perceus_rc::PerceusStructFieldUpdate {
            field: u.field.clone(),
            field_index: u.field_index,
            value: strip_elided_drops(&u.value, elided),
          })
          .collect(),
      },
    },
    PerceusExprKind::EnumConstruct {
      enum_def,
      variant,
      variant_index,
      payloads,
    } => PerceusExpr {
      ty: expr.ty.clone(),
      ownership: expr.ownership,
      borrowed: expr.borrowed,
      kind: PerceusExprKind::EnumConstruct {
        enum_def: enum_def.clone(),
        variant: variant.clone(),
        variant_index: *variant_index,
        payloads: payloads.iter().map(|p| strip_elided_drops(p, elided)).collect(),
      },
    },
    PerceusExprKind::Match { scrutinee, enum_def, arms } => PerceusExpr {
      ty: expr.ty.clone(),
      ownership: expr.ownership,
      borrowed: expr.borrowed,
      kind: PerceusExprKind::Match {
        scrutinee: Box::new(strip_elided_drops(scrutinee, elided)),
        enum_def: enum_def.clone(),
        arms: arms
          .iter()
          .map(|arm| {
            let body = if let PerceusMatchPattern::Variant { bindings, .. } = &arm.pattern
              && bindings.iter().any(|b| elided.contains(&b.local()))
            {
              let mut filtered = elided.clone();
              for b in bindings {
                filtered.remove(&b.local());
              }
              strip_elided_drops(&arm.body, &filtered)
            } else {
              strip_elided_drops(&arm.body, elided)
            };
            calcit_core::perceus_rc::PerceusMatchArm {
              pattern: arm.pattern.clone(),
              body,
            }
          })
          .collect(),
      },
    },
    PerceusExprKind::ListLiteral { elem_ty, elements } => PerceusExpr {
      ty: expr.ty.clone(),
      ownership: expr.ownership,
      borrowed: expr.borrowed,
      kind: PerceusExprKind::ListLiteral {
        elem_ty: elem_ty.clone(),
        elements: elements.iter().map(|e| strip_elided_drops(e, elided)).collect(),
      },
    },
    PerceusExprKind::SetLiteral { elem_ty, elements } => PerceusExpr {
      ty: expr.ty.clone(),
      ownership: expr.ownership,
      borrowed: expr.borrowed,
      kind: PerceusExprKind::SetLiteral {
        elem_ty: elem_ty.clone(),
        elements: elements.iter().map(|e| strip_elided_drops(e, elided)).collect(),
      },
    },
    PerceusExprKind::MapLiteral { key_ty, val_ty, entries } => PerceusExpr {
      ty: expr.ty.clone(),
      ownership: expr.ownership,
      borrowed: expr.borrowed,
      kind: PerceusExprKind::MapLiteral {
        key_ty: key_ty.clone(),
        val_ty: val_ty.clone(),
        entries: entries
          .iter()
          .map(|(k, v)| (strip_elided_drops(k, elided), strip_elided_drops(v, elided)))
          .collect(),
      },
    },
    PerceusExprKind::DynBox { value, trait_def } => PerceusExpr {
      ty: expr.ty.clone(),
      ownership: expr.ownership,
      borrowed: expr.borrowed,
      kind: PerceusExprKind::DynBox {
        value: Box::new(strip_elided_drops(value, elided)),
        trait_def: trait_def.clone(),
      },
    },
    PerceusExprKind::AnyBox {
      value,
      type_key,
      type_hash,
    } => PerceusExpr {
      ty: expr.ty.clone(),
      ownership: expr.ownership,
      borrowed: expr.borrowed,
      kind: PerceusExprKind::AnyBox {
        value: Box::new(strip_elided_drops(value, elided)),
        type_key: type_key.clone(),
        type_hash: *type_hash,
      },
    },
    PerceusExprKind::AnyDowncast {
      boxed,
      target_ty,
      type_key,
      type_hash,
    } => PerceusExpr {
      ty: expr.ty.clone(),
      ownership: expr.ownership,
      borrowed: expr.borrowed,
      kind: PerceusExprKind::AnyDowncast {
        boxed: Box::new(strip_elided_drops(boxed, elided)),
        target_ty: target_ty.clone(),
        type_key: type_key.clone(),
        type_hash: *type_hash,
      },
    },
    PerceusExprKind::ResetRef { target, value } => PerceusExpr {
      ty: expr.ty.clone(),
      ownership: expr.ownership,
      borrowed: expr.borrowed,
      kind: PerceusExprKind::ResetRef {
        target: Box::new(strip_elided_drops(target, elided)),
        value: Box::new(strip_elided_drops(value, elided)),
      },
    },
    PerceusExprKind::Literal(_)
    | PerceusExprKind::Local { .. }
    | PerceusExprKind::GlobalRef { .. }
    | PerceusExprKind::TypeValue(_)
    | PerceusExprKind::Lambda { .. }
    | PerceusExprKind::Opaque(_) => expr.clone(),
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use calcit_core::call_stack::CallStackList;
  use calcit_core::program;
  use calcit_core::runner::preprocess;
  use calcit_core::typed_ir::lower_compiled_program;
  use wasmtime::{Engine, Instance, Module as WasmModule, Store};

  struct RunResult {
    value: f64,
    live_allocs: i32,
    wasm_bytes: Vec<u8>,
  }

  fn compile_and_run_match_f64(snapshot_text: &str, ns: &str, defs: &[&str]) -> RunResult {
    let _guard = program::lock_program_test_state();
    let edn = cirru_edn::parse(snapshot_text).expect("parse snapshot");
    let mut snap = calcit_core::snapshot::load_snapshot_data(&edn, "calcit.cirru").expect("load snapshot");
    let core = calcit_core::load_core_snapshot().expect("load core snapshot");
    for (core_ns, file) in core.files {
      snap.files.entry(core_ns).or_insert(file);
    }
    let project_ns: HashSet<String> = HashSet::from([ns.to_owned()]);
    preprocess::set_project_namespaces(&project_ns);
    {
      let mut data = program::PROGRAM_CODE_DATA.write().expect("write program data");
      *data = program::extract_program_data(&snap).expect("extract program data");
    }
    let core_warnings = RefCell::new(vec![]);
    preprocess::ensure_ns_def_compiled(
      calcit_core::calcit::CORE_NS,
      calcit_core::calcit::BUILTIN_IMPLS_ENTRY,
      &core_warnings,
      &CallStackList::default(),
    )
    .expect("bootstrap core impls");
    let warnings = RefCell::new(vec![]);
    for def in defs {
      preprocess::ensure_ns_def_compiled(ns, def, &warnings, &CallStackList::default())
        .unwrap_or_else(|e| panic!("preprocess {ns}/{def} failed: {e}"));
    }
    let compiled = program::clone_compiled_program_snapshot().expect("clone compiled snapshot");
    let typed = lower_compiled_program(&compiled, Some(&project_ns)).expect("lower to Typed Core IR");
    let wasm_bytes = emit_perceus_wasm_module(
      &typed,
      &PerceusWasmOptions {
        entry: Some((ns.to_owned(), "main!".to_owned())),
        ..Default::default()
      },
    )
    .expect("emit perceus wasm");

    let engine = Engine::default();
    let module = WasmModule::new(&engine, &wasm_bytes).expect("compile wasm");
    let mut store = Store::new(&engine, ());
    let instance = Instance::new(&mut store, &module, &[]).expect("instantiate wasm");
    let value = instance
      .get_typed_func::<(), f64>(&mut store, "main")
      .expect("get main")
      .call(&mut store, ())
      .expect("call main");
    let live_allocs = instance
      .get_typed_func::<(), i32>(&mut store, "__perceus_live_allocs")
      .expect("get __perceus_live_allocs")
      .call(&mut store, ())
      .expect("call __perceus_live_allocs");
    RunResult {
      value,
      live_allocs,
      wasm_bytes,
    }
  }

  /// Counts `(rc_dup_calls, rc_drop_calls)` in the named function from the emitted WASM bytecode.
  fn count_rc_calls_in_fn(wasm_bytes: &[u8], fn_name: &str) -> (usize, usize) {
    let mut import_count = 0u32;
    let mut func_names: HashMap<u32, String> = HashMap::new();
    let mut code_ops: Vec<(u32, Vec<u32>)> = Vec::new();
    let mut defined_idx = 0u32;
    for payload in wasmparser::Parser::new(0).parse_all(wasm_bytes) {
      match payload.expect("parse wasm") {
        wasmparser::Payload::ImportSection(reader) => {
          for imp in reader.into_imports() {
            if matches!(imp.expect("import").ty, wasmparser::TypeRef::Func(_)) {
              import_count += 1;
            }
          }
        }
        wasmparser::Payload::CodeSectionEntry(body) => {
          let func_idx = import_count + defined_idx;
          defined_idx += 1;
          let mut calls = Vec::new();
          for op in body.get_operators_reader().expect("ops") {
            if let wasmparser::Operator::Call { function_index } = op.expect("op") {
              calls.push(function_index);
            }
          }
          code_ops.push((func_idx, calls));
        }
        wasmparser::Payload::CustomSection(sec) if sec.name() == "name" => {
          let reader = wasmparser::NameSectionReader::new(wasmparser::BinaryReader::new(sec.data(), 0));
          for name in reader {
            if let wasmparser::Name::Function(map) = name.expect("name entry") {
              for naming in map {
                let naming = naming.expect("func naming");
                func_names.insert(naming.index, naming.name.to_owned());
              }
            }
          }
        }
        _ => {}
      }
    }
    let target_idx = func_names
      .iter()
      .find(|(_, name)| name.as_str() == fn_name)
      .map(|(&idx, _)| idx)
      .unwrap_or_else(|| panic!("function `{fn_name}` not found in name section: {func_names:?}"));
    let (_, calls) = code_ops.iter().find(|(idx, _)| *idx == target_idx).expect("target function body");
    let dups = calls.iter().filter(|&&c| c == FN_RC_DUP).count();
    let drops = calls.iter().filter(|&&c| c == FN_RC_DROP).count();
    (dups, drops)
  }

  #[test]
  fn match_elides_dup_drop_for_unused_and_borrowed_heap_payloads() {
    let snap = r#"{} (:package |app)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'app.main
    %{} 'FileEntry
      :defs $ {}
        'Boxed $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum Boxed
            :pair String String
            :empty
          :examples $ []
          :schema nil
        'Tree $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum Tree
            :leaf Number
            :branch Tree Tree
          :examples $ []
          :schema nil
        'borrowed-len $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn borrowed-len (b)
            match b
              (:pair a _unused) (&str:count a)
              (:empty) 0
          :examples $ []
          :schema $ quote $ Fn Boxed (-> Number)
        'owned-last-use-len $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn owned-last-use-len (s1 s2)
            let
                b $ Boxed :pair s1 s2
              match b
                (:pair a _) (&str:count a)
                (:empty) 0
          :examples $ []
          :schema $ quote $ Fn String String (-> Number)
        'check-tree $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn check-tree (node)
            match node
              (:leaf v) v
              (:branch l r) (+ (check-tree l) (check-tree r))
          :examples $ []
          :schema $ quote $ Fn Tree (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                b $ Boxed :pair (str |hel |lo) (str |wor |ld)
                n1 $ borrowed-len b
                n2 $ borrowed-len b
                n3 $ owned-last-use-len (str |a |bc) (str |x |yz)
                t $ Tree :branch (Tree :leaf 4) (Tree :branch (Tree :leaf 6) (Tree :leaf 7))
                n4 $ check-tree t
              + n1 n2 n3 n4
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.main
"#;
    let res = compile_and_run_match_f64(
      snap,
      "app.main",
      &["Boxed", "Tree", "borrowed-len", "owned-last-use-len", "check-tree", "main!"],
    );
    assert_eq!(res.value, 30.0);
    assert_eq!(res.live_allocs, 0, "zero leaks for borrowed and unused match payloads");

    let (borrowed_dups, borrowed_drops) = count_rc_calls_in_fn(&res.wasm_bytes, "app.main/borrowed-len");
    assert_eq!(
      (borrowed_dups, borrowed_drops),
      (0, 0),
      "borrowed-len should elide $rc_dup and $rc_drop for both borrowed `a` and unused `_unused`"
    );

    let (owned_dups, _owned_drops) = count_rc_calls_in_fn(&res.wasm_bytes, "app.main/owned-last-use-len");
    assert_eq!(owned_dups, 0, "owned-last-use-len should elide $rc_dup by deferring scrutinee drop");

    let (tree_dups, tree_drops) = count_rc_calls_in_fn(&res.wasm_bytes, "app.main/check-tree");
    assert_eq!(
      (tree_dups, tree_drops),
      (0, 0),
      "recursive @borrow check-tree must elide all $rc_dup and $rc_drop on branch payloads"
    );
  }

  #[test]
  fn match_preserves_dup_when_heap_payload_escapes_or_arm_has_reset_ref() {
    let snap = r#"{} (:package |app)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'app.main
    %{} 'FileEntry
      :defs $ {}
        'Wrap $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum Wrap
            :val String
            :none
          :examples $ []
          :schema nil
        '*counter $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defref *counter 0
          :examples $ []
          :schema $ quote $ Ref Number
        'extract-escape $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn extract-escape (w)
            match w
              (:val s) s
              (:none) |fallback
          :examples $ []
          :schema $ quote $ Fn Wrap (-> String)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                w $ Wrap :val (str |calc |it)
                s1 $ extract-escape w
                s2 $ extract-escape w
                n3 $ match w
                  (:val s)
                    do
                      reset! *counter (&str:count s)
                      deref *counter
                  (:none) 0
              + (&str:count s1) (&str:count s2) n3
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.main
"#;
    let res = compile_and_run_match_f64(snap, "app.main", &["Wrap", "*counter", "extract-escape", "main!"]);
    assert_eq!(res.value, 18.0);
    assert_eq!(res.live_allocs, 0, "zero leaks when payload escapes or arm uses reset!");
  }
}
