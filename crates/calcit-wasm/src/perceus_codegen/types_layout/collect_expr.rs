//! Expression-level pre-scan collection for `TypeRegistry`.

use super::super::*;

impl TypeRegistry {
  pub(in crate::perceus_codegen) fn collect_expr(&mut self, owner: &str, expr: &PerceusExpr, local_types: &mut LocalEffTypeMap) {
    self.collect_type(expr.ty.as_ref());
    let eff_expr_ty = resolve_effective_expr_type(expr, local_types);
    if !Arc::ptr_eq(&eff_expr_ty, &expr.ty) {
      self.collect_type(eff_expr_ty.as_ref());
    }
    let buffer_decode = match &expr.kind {
      PerceusExprKind::CallProc {
        proc: CalcitProc::NativeBufferToUtf8,
        ..
      } => true,
      PerceusExprKind::CallDirect { callee_ns, callee_def, .. } => {
        callee_ns.as_ref() == "calcit.core" && callee_def.as_ref() == "buffer:to-utf8"
      }
      PerceusExprKind::CallMethod { method, .. } => method.as_ref() == "to-utf8",
      PerceusExprKind::TraitCall { method, .. } => method.ref_str() == "to-utf8",
      PerceusExprKind::CallDynamic { callee, args } => {
        args.len() == 1
          && extract_literal_tag(callee).is_some_and(|tag| tag.ref_str() == "to-utf8")
          && matches!(
            resolve_effective_expr_type(&args[0], local_types).as_ref(),
            CalcitTypeAnnotation::Buffer
          )
      }
      _ => false,
    };
    if buffer_decode {
      self.uses_buffer_to_utf8 = true;
      self.intern_string(BUFFER_UTF8_ERROR);
    }
    match &expr.kind {
      PerceusExprKind::Literal(TypedLiteral::Tag(tag)) => {
        self.intern_tag(tag);
      }
      PerceusExprKind::Literal(TypedLiteral::Str(s)) => {
        self.intern_string(s.as_bytes());
      }
      PerceusExprKind::Literal(TypedLiteral::Buffer(buf)) => {
        self.intern_string(buf);
      }
      PerceusExprKind::GlobalRef { ns, def, .. } => {
        let qualified = format!("{ns}/{def}");
        if self.named_structs.contains_key(&qualified) {
          self.intern_struct_def_id(&qualified);
        } else if let Some(s) = self.named_structs.get(def.as_ref()) {
          let s_ns = self.struct_namespaces.get(def.as_ref()).map(String::as_str);
          let tmpl = StructTemplate::from_def(s, s_ns);
          self.intern_struct_def_id(&tmpl.base_key);
        } else if self.named_enums.contains_key(&qualified) {
          self.intern_enum_def_id(&qualified);
        } else if let Some(e) = self.named_enums.get(def.as_ref()) {
          let e_ns = self.enum_namespaces.get(def.as_ref()).map(String::as_str);
          let tmpl = EnumTemplate::from_def(e, e_ns);
          self.intern_enum_def_id(&tmpl.base_key);
        } else if ns.as_ref() == "calcit.core" && matches!(def.as_ref(), "Option" | "Result") {
          self.intern_enum_def_id(&qualified);
        } else if ns.as_ref() == "calcit.core" && def.as_ref() == "None" {
          self.collect_type(expr.ty.as_ref());
        }
        self.register_global_fn_wrapper(ns.as_ref(), def.as_ref());
      }
      PerceusExprKind::TypeValue(TypedTypeValue::StructDef(s)) => {
        let s_ns = self.struct_namespaces.get(s.name.ref_str()).map(String::as_str);
        let tmpl = StructTemplate::from_def(s, s_ns);
        self.intern_struct_def_id(&tmpl.base_key);
      }
      PerceusExprKind::TypeValue(TypedTypeValue::EnumDef(e)) => {
        let e_ns = self.enum_namespaces.get(e.name().ref_str()).map(String::as_str);
        let tmpl = EnumTemplate::from_def(e, e_ns);
        self.intern_enum_def_id(&tmpl.base_key);
      }
      PerceusExprKind::Literal(_) | PerceusExprKind::Local { .. } | PerceusExprKind::TypeValue(_) | PerceusExprKind::Opaque(_) => {}
      PerceusExprKind::Dup { ty, body, .. } | PerceusExprKind::Drop { ty, body, .. } | PerceusExprKind::DropReuse { ty, body, .. } => {
        self.collect_type(ty.as_ref());
        self.collect_expr(owner, body, local_types);
      }
      PerceusExprKind::ReuseAlloc { layout, kind, .. } => {
        let layout_ty = match layout {
          ReuseLayout::Struct { struct_def, ty } => {
            self.register_struct_spec(struct_def.as_ref(), ty.as_ref(), None);
            self.collect_type(ty.as_ref());
            ty.as_ref()
          }
          ReuseLayout::Enum { enum_def, ty, .. } => {
            if is_anonymous_enum_type_or_def(enum_def.as_ref(), ty.as_ref()) {
              self.uses_anon_enum = true;
            } else {
              self.register_enum_spec(enum_def.as_ref(), ty.as_ref(), None);
            }
            self.collect_type(ty.as_ref());
            ty.as_ref()
          }
        };
        match kind {
          ReuseAllocKind::StructUpdate { updates } => {
            for u in updates {
              self.collect_expr(owner, &u.value, local_types);
            }
          }
          ReuseAllocKind::StructConstruct { struct_def, fields } => {
            let overrides: Vec<(EdnTag, ValType, RcOwnershipClass)> = fields
              .iter()
              .map(|(t, v)| {
                let v_eff = resolve_effective_expr_type(v, local_types);
                (
                  t.clone(),
                  wasm_val_type(v_eff.as_ref()),
                  effective_ownership(v.ownership, v_eff.as_ref()),
                )
              })
              .collect();
            self.register_struct_spec(struct_def.as_ref(), layout_ty, Some(&overrides));
            for (_, v) in fields {
              self.collect_expr(owner, v, local_types);
            }
          }
          ReuseAllocKind::EnumConstruct {
            enum_def,
            variant,
            variant_index,
            payloads,
          } => {
            if is_anonymous_enum_type_or_def(enum_def.as_ref(), layout_ty) {
              self.uses_anon_enum = true;
              self.intern_tag(variant);
              for p in payloads {
                let p_eff = resolve_effective_expr_type(p, local_types);
                if let Some(key) = self.resolve_canonical_any_key(p_eff.as_ref(), "") {
                  self.intern_any_type_id(key);
                }
              }
            } else {
              let actual: Vec<(ValType, RcOwnershipClass)> = payloads
                .iter()
                .map(|p| {
                  let p_eff = resolve_effective_expr_type(p, local_types);
                  (wasm_val_type(p_eff.as_ref()), effective_ownership(p.ownership, p_eff.as_ref()))
                })
                .collect();
              self.register_enum_spec(enum_def.as_ref(), layout_ty, Some((variant, *variant_index, &actual)));
            }
            for p in payloads {
              self.collect_expr(owner, p, local_types);
            }
          }
        }
      }
      PerceusExprKind::Let { binding, init, body } => {
        let init_eff = resolve_effective_expr_type(init, local_types);
        let bind_eff = merge_type_evidence(&binding.ty, &init_eff);
        self.collect_type(binding.ty.as_ref());
        self.collect_type(bind_eff.as_ref());
        self.collect_expr(owner, init, local_types);
        let local_key = binding.local();
        local_types.entry(local_key.clone()).or_default().push(bind_eff);
        for e in body {
          self.collect_expr(owner, e, local_types);
        }
        if let Some(stack) = local_types.get_mut(&local_key) {
          stack.pop();
        }
      }
      PerceusExprKind::If {
        cond,
        then_branch,
        else_branch,
      } => {
        self.collect_expr(owner, cond, local_types);
        self.collect_expr(owner, then_branch, local_types);
        self.collect_expr(owner, else_branch, local_types);
      }
      PerceusExprKind::Recur(args) | PerceusExprKind::Do(args) => {
        for a in args {
          self.collect_expr(owner, a, local_types);
        }
      }
      PerceusExprKind::CallDynamic { callee, args } => {
        self.collect_expr(owner, callee, local_types);
        for a in args {
          self.collect_expr(owner, a, local_types);
        }
      }
      PerceusExprKind::Lambda { captures, func } => {
        let func_ptr = std::ptr::from_ref(func.as_ref()) as usize;
        if !self.lambda_by_ptr.contains_key(&func_ptr) {
          let mut cap_layout_slots = Vec::with_capacity(captures.len());
          let mut cap_entries = Vec::with_capacity(captures.len());
          let mut inner_local_types = LocalEffTypeMap::new();
          for p in &func.params {
            self.collect_type(p.ty.as_ref());
            inner_local_types.entry(p.local()).or_default().push(p.ty.clone());
          }
          for cap in captures {
            let cap_eff = local_types
              .get(&cap.local())
              .and_then(|s| s.last().cloned())
              .map(|outer| merge_type_evidence(&cap.ty, &outer))
              .unwrap_or_else(|| cap.ty.clone());
            self.collect_type(cap.ty.as_ref());
            self.collect_type(cap_eff.as_ref());
            let vt = wasm_val_type(cap_eff.as_ref());
            let cap_own = effective_ownership(cap.ownership, cap_eff.as_ref());
            cap_layout_slots.push((vt, cap_own));
            cap_entries.push((cap.clone(), vt, cap_eff.clone()));
            inner_local_types.entry(cap.local()).or_default().push(cap_eff);
          }
          let closure_layout_idx = self.register_closure_spec(&cap_layout_slots);
          let table_idx = self.next_table_idx;
          self.next_table_idx += 1;
          if captures.is_empty() {
            self.intern_static_closure(table_idx);
          }

          let cloned_func: Box<PerceusFn> = func.clone();
          let lambda_owner = format!("{owner}::<lambda_{table_idx}>");
          for body_expr in &cloned_func.body {
            self.collect_expr(&lambda_owner, body_expr, &mut inner_local_types);
          }
          let tail_eff = cloned_func
            .body
            .last()
            .map(|tail| resolve_effective_expr_type(tail, &mut inner_local_types))
            .unwrap_or_else(|| cloned_func.return_ty.clone());
          let ret_eff_ty = merge_type_evidence(&cloned_func.return_ty, &tail_eff);
          self.collect_type(cloned_func.return_ty.as_ref());
          self.collect_type(ret_eff_ty.as_ref());

          let idx = self.lambdas.len();
          self.lambdas.push(LambdaEntry {
            owner: lambda_owner,
            func: *cloned_func,
            captures: cap_entries,
            ret_eff_ty,
            closure_layout_idx,
            table_idx,
          });
          self.lambda_by_ptr.insert(func_ptr, idx);
        }
      }
      PerceusExprKind::CallDirect {
        callee_ns,
        callee_def,
        args,
      } => self.collect_call_direct_expr(owner, callee_ns, callee_def, args, &eff_expr_ty, local_types),
      PerceusExprKind::CallProc { proc, args } => {
        self.collect_call_proc_expr(owner, *proc, args, &eff_expr_ty, local_types);
      }
      PerceusExprKind::CallMethod { receiver, method, args } => {
        self.collect_call_method_expr(owner, receiver, method, args, &eff_expr_ty, local_types);
      }
      PerceusExprKind::TraitCall {
        trait_ref,
        method,
        receiver,
        args,
        ..
      } => {
        let recv_eff = resolve_effective_expr_type(receiver, local_types);
        if matches!(method.ref_str(), "to-string" | ".to-string" | "debug" | ".debug") {
          self.uses_str_format = true;
        }
        if method.ref_str().trim_start_matches('.').trim_start_matches(':') == "parse-cirru" {
          self.uses_cirru_quote = true;
        }
        if method.ref_str() == "get"
          && let Some((_, val_ty)) = extract_map_kv_types(recv_eff.as_ref())
        {
          self.collect_option_for_elem(val_ty);
        }
        self.collect_expr(owner, trait_ref, local_types);
        self.collect_expr(owner, receiver, local_types);
        for a in args {
          self.collect_expr(owner, a, local_types);
        }
      }
      PerceusExprKind::ListLiteral { elem_ty, elements } => {
        self.collect_type(elem_ty.as_ref());
        if elements.iter().any(|e| {
          let e_eff = resolve_effective_expr_type(e, local_types);
          effective_ownership(e.ownership, e_eff.as_ref()).is_heap_managed()
        }) || classify_ownership(elem_ty.as_ref()).is_heap_managed()
          || extract_list_elem_type(eff_expr_ty.as_ref()).is_some_and(|et| classify_ownership(et.as_ref()).is_heap_managed())
        {
          self.uses_heap_list = true;
        }
        for e in elements {
          self.collect_expr(owner, e, local_types);
        }
      }
      PerceusExprKind::SetLiteral { elem_ty, elements } => {
        self.collect_type(elem_ty.as_ref());
        if elements.iter().any(|e| {
          let e_eff = resolve_effective_expr_type(e, local_types);
          effective_ownership(e.ownership, e_eff.as_ref()).is_heap_managed()
        }) || classify_ownership(elem_ty.as_ref()).is_heap_managed()
          || extract_set_elem_type(eff_expr_ty.as_ref()).is_some_and(|et| classify_ownership(et.as_ref()).is_heap_managed())
        {
          self.uses_heap_set = true;
        }
        for e in elements {
          self.collect_expr(owner, e, local_types);
        }
      }
      PerceusExprKind::MapLiteral { key_ty, val_ty, entries } => {
        self.collect_type(key_ty.as_ref());
        self.collect_type(val_ty.as_ref());
        if entries.iter().any(|(k, v)| {
          let k_eff = resolve_effective_expr_type(k, local_types);
          let v_eff = resolve_effective_expr_type(v, local_types);
          effective_ownership(k.ownership, k_eff.as_ref()).is_heap_managed()
            || effective_ownership(v.ownership, v_eff.as_ref()).is_heap_managed()
        }) || classify_ownership(key_ty.as_ref()).is_heap_managed()
          || classify_ownership(val_ty.as_ref()).is_heap_managed()
          || extract_map_kv_types(eff_expr_ty.as_ref()).is_some_and(|(kt, vt)| {
            classify_ownership(kt.as_ref()).is_heap_managed() || classify_ownership(vt.as_ref()).is_heap_managed()
          })
        {
          self.uses_heap_map = true;
        }
        for (k, v) in entries {
          self.collect_expr(owner, k, local_types);
          self.collect_expr(owner, v, local_types);
        }
      }
      PerceusExprKind::StructConstruct { struct_def, fields } => {
        let overrides: Vec<(EdnTag, ValType, RcOwnershipClass)> = fields
          .iter()
          .map(|(t, v)| {
            let v_eff = resolve_effective_expr_type(v, local_types);
            (
              t.clone(),
              wasm_val_type(v_eff.as_ref()),
              effective_ownership(v.ownership, v_eff.as_ref()),
            )
          })
          .collect();
        self.register_struct_spec(struct_def.as_ref(), eff_expr_ty.as_ref(), Some(&overrides));
        for (_, v) in fields {
          self.collect_expr(owner, v, local_types);
        }
      }
      PerceusExprKind::StructFieldGet { target, .. } => {
        let target_eff = resolve_effective_expr_type(target, local_types);
        self.register_struct_spec(None, target_eff.as_ref(), None);
        self.collect_expr(owner, target, local_types);
      }
      PerceusExprKind::StructFieldUpdate { target, updates } => {
        let target_eff = resolve_effective_expr_type(target, local_types);
        self.register_struct_spec(None, target_eff.as_ref(), None);
        self.register_struct_spec(None, eff_expr_ty.as_ref(), None);
        self.collect_expr(owner, target, local_types);
        for u in updates {
          self.collect_expr(owner, &u.value, local_types);
        }
      }
      PerceusExprKind::EnumConstruct {
        enum_def,
        variant,
        variant_index,
        payloads,
      } => {
        if is_anonymous_enum_type_or_def(enum_def.as_ref(), eff_expr_ty.as_ref()) {
          self.uses_anon_enum = true;
          self.intern_tag(variant);
          for p in payloads {
            let p_eff = resolve_effective_expr_type(p, local_types);
            if let Some(key) = self.resolve_canonical_any_key(p_eff.as_ref(), "") {
              self.intern_any_type_id(key);
            }
          }
        } else {
          let actual: Vec<(ValType, RcOwnershipClass)> = payloads
            .iter()
            .map(|p| {
              let p_eff = resolve_effective_expr_type(p, local_types);
              (wasm_val_type(p_eff.as_ref()), effective_ownership(p.ownership, p_eff.as_ref()))
            })
            .collect();
          self.register_enum_spec(enum_def.as_ref(), eff_expr_ty.as_ref(), Some((variant, *variant_index, &actual)));
        }
        for p in payloads {
          self.collect_expr(owner, p, local_types);
        }
      }
      PerceusExprKind::Match { scrutinee, enum_def, arms } => {
        let scrut_eff = resolve_effective_expr_type(scrutinee, local_types);
        if is_anonymous_enum_type_or_def(enum_def.as_ref(), scrut_eff.as_ref()) {
          self.uses_anon_enum = true;
          for arm in arms {
            if let PerceusMatchPattern::Variant { tag, .. } = &arm.pattern {
              self.intern_tag(tag);
            }
          }
        } else {
          self.register_enum_spec(enum_def.as_ref(), scrut_eff.as_ref(), None);
        }
        self.collect_expr(owner, scrutinee, local_types);
        for arm in arms {
          let mut bound_keys = Vec::new();
          if let PerceusMatchPattern::Variant {
            tag,
            variant_index,
            bindings,
          } = &arm.pattern
          {
            for (j, b) in bindings.iter().enumerate() {
              let b_eff = resolve_enum_variant_payload_type(enum_def.as_ref(), scrut_eff.as_ref(), tag, *variant_index, j)
                .map(|inst| merge_type_evidence(&b.ty, &inst))
                .unwrap_or_else(|| b.ty.clone());
              self.collect_type(b.ty.as_ref());
              self.collect_type(b_eff.as_ref());
              let key = b.local();
              local_types.entry(key.clone()).or_default().push(b_eff);
              bound_keys.push(key);
            }
          }
          self.collect_expr(owner, &arm.body, local_types);
          for key in bound_keys {
            if let Some(stack) = local_types.get_mut(&key) {
              stack.pop();
            }
          }
        }
      }
      PerceusExprKind::AnyBox { value, type_key, .. } => {
        self.uses_any_box = true;
        let val_eff = resolve_effective_expr_type(value, local_types);
        let val_eff = unwrap_schema_alias(val_eff.as_ref()).unwrap_or(val_eff);
        self.collect_type(val_eff.as_ref());
        if let Some(key) = self.resolve_canonical_any_key(val_eff.as_ref(), type_key.as_ref()) {
          let tag_id = self.intern_any_type_id(key);
          self.boxed_any_types.entry(tag_id).or_insert(val_eff);
        }
        self.collect_expr(owner, value, local_types);
      }
      PerceusExprKind::AnyDowncast {
        boxed,
        target_ty,
        type_key,
        ..
      } => {
        self.uses_any_box = true;
        let norm_target = unwrap_schema_alias(target_ty.as_ref()).unwrap_or_else(|| target_ty.clone());
        self.collect_type(norm_target.as_ref());
        self.collect_option_for_elem(norm_target.clone());
        if let Some(key) = self.resolve_canonical_any_key(norm_target.as_ref(), type_key.as_ref()) {
          self.intern_any_type_id(key);
        }
        self.collect_expr(owner, boxed, local_types);
      }
      PerceusExprKind::DynBox { value, trait_def } => {
        self.uses_dyn_box = true;
        let val_eff = resolve_effective_expr_type(value, local_types);
        let val_eff = unwrap_schema_alias(val_eff.as_ref()).unwrap_or(val_eff);
        self.collect_type(val_eff.as_ref());
        self.register_dyn_box(trait_def, &val_eff);
        self.collect_expr(owner, value, local_types);
      }
      PerceusExprKind::ResetRef { target, value } => {
        let val_eff = resolve_effective_expr_type(value, local_types);
        if effective_ownership(value.ownership, val_eff.as_ref()).is_heap_managed() {
          self.uses_heap_ref = true;
        }
        self.collect_expr(owner, target, local_types);
        self.collect_expr(owner, value, local_types);
      }
    }
  }
}
