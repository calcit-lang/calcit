//! Program-level, EDN-literal, and type-level pre-scan collection for `TypeRegistry`.

use super::super::*;

impl TypeRegistry {
  pub(crate) fn ensure_scalar_format_strings(&mut self) {
    if self.uses_type_of {
      for t in [
        "number",
        "bool",
        "string",
        "tag",
        "symbol",
        "nil",
        "unit",
        "list",
        "map",
        "set",
        "tuple",
        "struct",
        "enum",
        "fn",
        "ref",
        "buffer",
        "buf-list",
        "cirru-quote",
        "any-box",
        "dyn-trait",
      ] {
        self.intern_tag(&EdnTag::new(t));
      }
    }
    if !self.uses_str_format {
      return;
    }
    for lit in [
      "true",
      "false",
      "nil",
      "&unit",
      "(&fn)",
      "(&ref ...)",
      "(&buffer)",
      "(&any-box)",
      "(&buf-list count=",
      ")",
      "",
      " ",
      "\n",
    ] {
      self.intern_string(lit.as_bytes());
    }
    let tag_names: Vec<String> = self.tag_ids.keys().cloned().collect();
    for name in tag_names {
      self.intern_string(name.as_bytes());
      self.intern_string(format!(":{name}").as_bytes());
    }
  }

  pub(in crate::perceus_codegen) fn collect_edn_value(&mut self, edn: &Edn) {
    match edn {
      Edn::Str(s) => {
        self.intern_string(s.as_bytes());
      }
      Edn::Tag(t) => {
        self.intern_tag(t);
      }
      Edn::Symbol(s) => {
        self.intern_string(s.as_bytes());
      }
      Edn::Buffer(b) => {
        self.intern_string(b);
      }
      Edn::List(xs) => {
        for x in &xs.0 {
          self.collect_edn_value(x);
        }
      }
      Edn::Set(xs) => {
        for x in &xs.0 {
          self.collect_edn_value(x);
        }
      }
      Edn::Map(m) => {
        for (k, v) in &m.0 {
          self.collect_edn_value(k);
          self.collect_edn_value(v);
        }
      }
      Edn::Struct(rec) => {
        self.intern_tag(&EdnTag::new(rec.name.as_ref()));
        for (k, v) in &rec.pairs {
          self.intern_tag(k);
          self.collect_edn_value(v);
        }
      }
      Edn::Enum(ev) => {
        self.intern_tag(&EdnTag::new(ev.variant.as_ref()));
        for x in &ev.extra {
          self.collect_edn_value(x);
        }
      }
      Edn::Quote(_) => {
        self.uses_cirru_quote = true;
      }
      _ => {}
    }
  }

  pub(in crate::perceus_codegen) fn collect_program(&mut self, program: &PerceusProgram) {
    // Pass 1: index nominal StructDef / EnumDef / TraitDef entries, compilable Function names, and Consts.
    for (ns, module) in &program.modules {
      for (def_name, def) in &module.defs {
        match &def.kind {
          PerceusDefKind::StructDef(s) => {
            let qualified = format!("{ns}/{def_name}");
            let s_norm = if s.definition_ref.is_some() {
              s.clone()
            } else {
              let mut c = (**s).clone();
              c.definition_ref = Some(Arc::from(qualified.as_str()));
              Arc::new(c)
            };
            self.intern_struct_def_id(&qualified);
            self.named_structs.insert(qualified, s_norm.clone());
            self.named_structs.entry(def_name.to_string()).or_insert_with(|| s_norm.clone());
            self.struct_namespaces.entry(def_name.to_string()).or_insert_with(|| ns.to_string());
          }
          PerceusDefKind::EnumDef(e) => {
            let qualified = format!("{ns}/{def_name}");
            let e_norm = if e.definition_ref().is_some() {
              e.clone()
            } else {
              Arc::new((**e).clone().with_definition_ref(ns.as_ref(), def_name.as_ref()))
            };
            self.named_enums.insert(qualified, e_norm.clone());
            self.named_enums.entry(def_name.to_string()).or_insert_with(|| e_norm.clone());
            self.enum_namespaces.entry(def_name.to_string()).or_insert_with(|| ns.to_string());
          }
          PerceusDefKind::TraitDef(t) => {
            self.named_traits.insert(format!("{ns}/{def_name}"), t.clone());
            self.named_traits.entry(def_name.to_string()).or_insert_with(|| t.clone());
            self.trait_namespaces.entry(def_name.to_string()).or_insert_with(|| ns.to_string());
          }
          PerceusDefKind::Function(f) => {
            if !matches!(f.export_kind, TypedExportKind::WasmImport { .. }) && f.rest_param.is_none() {
              self.known_user_fns.insert((ns.to_string(), def_name.to_string()));
            }
          }
          PerceusDefKind::Const(e) => {
            self.consts.insert((ns.to_string(), def_name.to_string()), e.clone());
          }
          PerceusDefKind::GlobalRef { init, value_ty } => {
            let mut tmp_locals = LocalEffTypeMap::new();
            let init_eff = resolve_effective_expr_type(init, &mut tmp_locals);
            let merged_val_ty = merge_type_evidence(value_ty, &init_eff);
            let merged_val_ty = unwrap_schema_alias(merged_val_ty.as_ref()).unwrap_or(merged_val_ty);
            let val_wasm_ty = wasm_val_type(merged_val_ty.as_ref());
            let is_heap = classify_ownership(merged_val_ty.as_ref()).is_heap_managed() && val_wasm_ty == ValType::I32;
            if is_heap {
              self.uses_heap_ref = true;
            }
            let idx = self.global_refs.len();
            let cell_offset = (idx as i32) * MIN_ALLOC_BYTES;
            self.global_refs.push(GlobalRefEntry {
              ns: ns.to_string(),
              def_name: def_name.to_string(),
              init: (**init).clone(),
              value_ty: merged_val_ty,
              val_wasm_ty,
              is_heap,
              cell_offset,
            });
            self.global_ref_by_key.insert((ns.to_string(), def_name.to_string()), idx);
          }
          _ => {}
        }
      }
    }

    // Pass 1b: index trait `ImplDef` method targets before Pass 2 collects bodies.
    for (ns, module) in &program.modules {
      for (def_name, def) in &module.defs {
        let PerceusDefKind::ImplDef(impl_def) = &def.kind else {
          continue;
        };
        let def_recv_ty = def_name
          .split_once(':')
          .and_then(|(type_short, _)| self.resolve_short_receiver_type_in_ns(ns, type_short));
        let trait_key = if let Some(origin) = &impl_def.origin {
          self.trait_canonical_key(origin)
        } else {
          let raw = impl_def.name.ref_str().trim_start_matches('.').trim_start_matches(':');
          let q = format!("{ns}/{raw}");
          if let Some(t) = self.named_traits.get(&q).or_else(|| self.named_traits.get(raw)) {
            self.trait_canonical_key(t)
          } else {
            q
          }
        };
        let origin_slots = impl_def
          .origin
          .as_ref()
          .map(|origin| self.trait_method_slots(origin))
          .unwrap_or_default();

        for (m_tag, m_expr) in &impl_def.methods {
          let clean_method = m_tag.ref_str().trim_start_matches('.').trim_start_matches(':').to_owned();
          let param_recv_ty = match &m_expr.kind {
            PerceusExprKind::Lambda { func, .. } => func.params.first().map(|p| qualify_unqualified_type_refs(&p.ty, ns, &[])),
            _ => m_expr
              .ty
              .resolve_to_fn()
              .and_then(|sig| sig.arg_types.first().map(|p| qualify_unqualified_type_refs(p, ns, &[]))),
          };
          let recv_ty = match (&def_recv_ty, &param_recv_ty) {
            (Some(d), Some(p)) if !contains_incomplete_type_slot(p.as_ref()) => Some(merge_type_evidence(d, p)),
            (Some(d), _) => Some(d.clone()),
            (None, Some(p)) if !contains_incomplete_type_slot(p.as_ref()) => Some(p.clone()),
            _ => None,
          };
          let Some(recv_ty) = recv_ty else {
            continue;
          };

          let trait_slot_sig = origin_slots.iter().find(|slot| slot.method_name == clean_method).and_then(|slot| {
            let mut self_sub = HashMap::new();
            self_sub.insert(Arc::from("Self"), recv_ty.clone());
            CalcitTypeAnnotation::Fn(slot.method_sig.clone())
              .substitute_type_vars(&self_sub)
              .resolve_to_fn()
          });

          let target = match &m_expr.kind {
            PerceusExprKind::Lambda { captures, func } if captures.is_empty() => {
              let mut specialized = (**func).clone();
              let mut self_sub = HashMap::new();
              self_sub.insert(Arc::from("Self"), recv_ty.clone());
              for (i, param) in specialized.params.iter_mut().enumerate() {
                let q = qualify_unqualified_type_refs(&param.ty, ns, &[]).substitute_type_vars(&self_sub);
                let mut merged = if i == 0 { merge_type_evidence(&q, &recv_ty) } else { q };
                if let Some(tsig) = &trait_slot_sig
                  && let Some(tp) = tsig.arg_types.get(i)
                {
                  merged = merge_type_evidence(&merged, tp);
                }
                param.ownership = classify_ownership(merged.as_ref());
                param.ty = merged;
              }
              let mut ret_q = qualify_unqualified_type_refs(&specialized.return_ty, ns, &[]).substitute_type_vars(&self_sub);
              if let Some(tsig) = &trait_slot_sig {
                ret_q = merge_type_evidence(&ret_q, &tsig.return_type);
              }
              specialized.return_ty = ret_q;

              let param_types: Vec<ValType> = specialized.params.iter().map(|p| wasm_val_type(p.ty.as_ref())).collect();
              let ret_type = wasm_val_type(specialized.return_ty.as_ref());
              let idx = self.impl_method_fns.len();
              self.impl_method_fns.push(ImplMethodFnEntry {
                owner: format!("{ns}/{def_name}.{clean_method}"),
                func: specialized,
                param_types,
                ret_type,
              });
              ImplMethodTarget::ImplFn(idx)
            }
            PerceusExprKind::GlobalRef {
              ns: target_ns,
              def: target_def,
              ..
            } => ImplMethodTarget::UserFn(target_ns.to_string(), target_def.to_string()),
            _ => continue,
          };

          if let Some(type_key) = self.monomorphized_type_key(recv_ty.as_ref(), 0) {
            self
              .impl_methods_by_type_trait
              .insert((type_key.clone(), trait_key.clone(), clean_method.clone()), target.clone());
            self
              .impl_methods_by_type_name
              .insert((type_key, clean_method.clone()), target.clone());
          }
          if let Some(base_key) = self.resolve_nominal_base_key(recv_ty.as_ref()) {
            self
              .impl_methods_by_type_trait
              .insert((base_key.clone(), trait_key.clone(), clean_method.clone()), target.clone());
            self.impl_methods_by_type_name.insert((base_key, clean_method), target);
          }
        }
      }
    }

    // Pass 2: collect concrete layouts, closures, tags, and UTF-8 string literals.
    for (ns, module) in &program.modules {
      for (def_name, def) in &module.defs {
        let owner = format!("{ns}/{def_name}");
        self.collect_type(def.schema.as_ref());
        match &def.kind {
          PerceusDefKind::StructDef(s) => {
            let dummy_ty = CalcitTypeAnnotation::struct_type(s.clone());
            self.register_struct_spec(Some(s), &dummy_ty, None);
          }
          PerceusDefKind::EnumDef(e) => {
            let dummy_ty = CalcitTypeAnnotation::enum_type(e.clone());
            self.register_enum_spec(Some(e), &dummy_ty, None);
          }
          PerceusDefKind::Function(f) => {
            let mut local_types = LocalEffTypeMap::new();
            for p in &f.params {
              self.collect_type(p.ty.as_ref());
              local_types.entry(p.local()).or_default().push(p.ty.clone());
            }
            self.collect_type(f.return_ty.as_ref());
            for expr in &f.body {
              self.collect_expr(&owner, expr, &mut local_types);
            }
          }
          PerceusDefKind::Const(_) => {}
          PerceusDefKind::GlobalRef { init, value_ty } => {
            self.collect_type(value_ty.as_ref());
            let mut local_types = LocalEffTypeMap::new();
            self.collect_expr(&owner, init, &mut local_types);
          }
          PerceusDefKind::TraitDef(_) => {}
          PerceusDefKind::ImplDef(_) => {}
        }
      }
    }

    let consts_snapshot = std::mem::take(&mut self.consts);
    for ((ns, def_name), expr) in &consts_snapshot {
      let owner = format!("{ns}/{def_name}");
      let mut local_types = LocalEffTypeMap::new();
      self.collect_expr(&owner, expr, &mut local_types);
    }
    self.consts = consts_snapshot;

    let impl_fns_snapshot = std::mem::take(&mut self.impl_method_fns);
    for entry in &impl_fns_snapshot {
      let mut local_types = LocalEffTypeMap::new();
      for p in &entry.func.params {
        self.collect_type(p.ty.as_ref());
        local_types.entry(p.local()).or_default().push(p.ty.clone());
      }
      self.collect_type(entry.func.return_ty.as_ref());
      for expr in &entry.func.body {
        self.collect_expr(&entry.owner, expr, &mut local_types);
      }
    }
    self.impl_method_fns = impl_fns_snapshot;

    self.ensure_scalar_format_strings();
    let rodata_aligned = ((self.rodata.len() as i32) + 7) & !7;
    self.global_ref_base = HEAP_BASE + rodata_aligned;
    self.finalize_dyn_vtables();
  }

  pub(crate) fn collect_type(&mut self, ty: &CalcitTypeAnnotation) {
    match ty {
      CalcitTypeAnnotation::List(elem) => {
        if classify_ownership(elem.as_ref()).is_heap_managed() {
          self.uses_heap_list = true;
        }
        self.collect_type(elem.as_ref());
      }
      CalcitTypeAnnotation::Set(elem) => {
        if classify_ownership(elem.as_ref()).is_heap_managed() {
          self.uses_heap_set = true;
        }
        self.collect_type(elem.as_ref());
      }
      CalcitTypeAnnotation::Ref(elem, _) => {
        if classify_ownership(elem.as_ref()).is_heap_managed() && wasm_val_type(elem.as_ref()) == ValType::I32 {
          self.uses_heap_ref = true;
        }
        self.collect_type(elem.as_ref());
      }
      CalcitTypeAnnotation::Nullable(elem) => {
        self.collect_type(elem.as_ref());
        let opt_ty = CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/Option"), Arc::new(vec![elem.clone()]));
        self.register_enum_spec(None, &opt_ty, None);
      }
      CalcitTypeAnnotation::Variadic(elem) => {
        self.collect_type(elem.as_ref());
      }
      CalcitTypeAnnotation::Map(k, v) => {
        if classify_ownership(k.as_ref()).is_heap_managed() || classify_ownership(v.as_ref()).is_heap_managed() {
          self.uses_heap_map = true;
        }
        self.collect_type(k.as_ref());
        self.collect_type(v.as_ref());
      }
      CalcitTypeAnnotation::TypeRef(_, items) => {
        for item in items.iter() {
          self.collect_type(item.as_ref());
        }
        if let Some(expanded) = unwrap_schema_alias(ty) {
          self.collect_type(expanded.as_ref());
        }
      }
      CalcitTypeAnnotation::Tuple(items) => {
        if let Some(elem) = CalcitTypeAnnotation::homogeneous_tuple_item(items)
          && classify_ownership(elem.as_ref()).is_heap_managed()
        {
          self.uses_heap_list = true;
        }
        for item in items.iter() {
          self.collect_type(item.as_ref());
        }
      }
      CalcitTypeAnnotation::Struct(_, items) | CalcitTypeAnnotation::Enum(_, items) => {
        for item in items.iter() {
          self.collect_type(item.as_ref());
        }
      }
      CalcitTypeAnnotation::Fn(sig) => {
        for arg in sig.arg_types.iter() {
          self.collect_type(arg.as_ref());
        }
        self.collect_type(sig.return_type.as_ref());
      }
      CalcitTypeAnnotation::Any => {
        self.uses_any_box = true;
      }
      CalcitTypeAnnotation::DynTrait(trait_def) => {
        self.uses_dyn_box = true;
        let dyn_display = format!("(&dyn {})", trait_def.name);
        self.intern_string(dyn_display.as_bytes());
      }
      CalcitTypeAnnotation::BufList(elem) => {
        self.uses_buf_list = true;
        self.collect_type(elem.as_ref());
      }
      CalcitTypeAnnotation::CirruQuote => {
        self.uses_cirru_quote = true;
      }
      CalcitTypeAnnotation::OpenFamily(_) => {
        if let Some(expanded) = unwrap_schema_alias(ty) {
          self.collect_type(expanded.as_ref());
        }
      }
      _ if is_anonymous_enum_type_or_def(None, ty) => {
        self.uses_anon_enum = true;
        if let Some(d) = ty.resolve_to_enum() {
          for v in d.variants() {
            self.intern_tag(&v.tag);
            for pt in v.payload_types.iter() {
              self.collect_type(pt.as_ref());
              if let Some(key) = self.resolve_canonical_any_key(pt.as_ref(), "") {
                self.intern_any_type_id(key);
              }
            }
          }
        }
      }
      _ => {}
    }

    if let Some(union_def) = resolve_union_def(ty)
      && let Ok(members) = union_def.checked_members()
    {
      let visit_key = self
        .monomorphized_type_key(ty, 0)
        .unwrap_or_else(|| format!("union:{}", union_def.name.ref_str()));
      let should_recurse = self.collected_nominal_keys.insert(visit_key);
      for member in members {
        let scalar_ty = match member.kind {
          calcit_core::calcit::UnionMemberKind::Number => Some(CalcitTypeAnnotation::Number),
          calcit_core::calcit::UnionMemberKind::Bool => Some(CalcitTypeAnnotation::Bool),
          calcit_core::calcit::UnionMemberKind::Tag => Some(CalcitTypeAnnotation::Tag),
          calcit_core::calcit::UnionMemberKind::Symbol => Some(CalcitTypeAnnotation::Symbol),
          _ => None,
        };
        if let Some(st) = scalar_ty {
          self.uses_any_box = true;
          if let Some(key) = self.resolve_canonical_any_key(&st, "") {
            let tag_id = self.intern_any_type_id(key);
            self.boxed_any_types.entry(tag_id).or_insert_with(|| Arc::new(st));
          }
        }
        if should_recurse {
          self.collect_type(member.annotation.as_ref());
        }
      }
    }

    if let Some(tmpl) = self.resolve_struct_template(None, ty) {
      self.register_struct_spec(None, ty, None);
      let visit_key = self
        .compute_struct_spec(None, ty, None)
        .map(|(k, _, _)| k)
        .unwrap_or_else(|| format!("struct:{}", tmpl.base_key));
      if self.collected_nominal_keys.insert(visit_key) {
        let applied = extract_applied_type_args(ty);
        let mut bindings = HashMap::new();
        for (g, arg) in tmpl.generics.iter().zip(applied.iter()) {
          bindings.insert(g.clone(), arg.clone());
        }
        for f in &tmpl.fields {
          if bindings.is_empty() {
            if !matches!(f.ty.as_ref(), CalcitTypeAnnotation::TypeVar(_)) {
              self.collect_type(f.ty.as_ref());
            }
          } else {
            let sub = f.ty.substitute_type_vars(&bindings);
            self.collect_type(sub.as_ref());
          }
        }
      }
    }

    if let Some(tmpl) = self.resolve_enum_template(None, ty) {
      self.register_enum_spec(None, ty, None);
      let visit_key = self
        .compute_enum_spec(None, ty, None)
        .map(|(k, _, _)| k)
        .unwrap_or_else(|| format!("enum:{}", tmpl.base_key));
      if self.collected_nominal_keys.insert(visit_key) {
        let applied = extract_applied_type_args(ty);
        let mut bindings = HashMap::new();
        for (g, arg) in tmpl.generics.iter().zip(applied.iter()) {
          bindings.insert(g.clone(), arg.clone());
        }
        for v in &tmpl.variants {
          for pt in &v.payload_types {
            if bindings.is_empty() {
              if !matches!(pt.as_ref(), CalcitTypeAnnotation::TypeVar(_)) {
                self.collect_type(pt.as_ref());
              }
            } else {
              let sub = pt.substitute_type_vars(&bindings);
              self.collect_type(sub.as_ref());
            }
          }
        }
      }
    }
  }

  pub(crate) fn collect_option_for_elem(&mut self, elem_ty: Arc<CalcitTypeAnnotation>) {
    let opt_ty = CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/Option"), Arc::new(vec![elem_ty]));
    self.collect_type(&opt_ty);
  }
}
