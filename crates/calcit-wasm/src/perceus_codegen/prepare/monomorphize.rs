//! Polymorphic function and local-lambda monomorphization engine.

use super::*;

pub(super) type PolyImplMethodMap = HashMap<(String, String), (Arc<str>, Arc<str>)>;

pub(in crate::perceus_codegen) struct MonoState<'a> {
  pub(super) templates: &'a HashMap<(Arc<str>, Arc<str>), TypedDef>,
  pub(super) poly_impl_methods: &'a PolyImplMethodMap,
  pub(super) specialized: BTreeMap<(Arc<str>, Arc<str>), TypedDef>,
  pub(super) worklist: Vec<(Arc<str>, Arc<str>)>,
  pub(super) active_stack: Vec<(Arc<str>, Arc<str>, usize)>,
  pub(super) local_generic_lambdas: LocalGenericLambdaEnv,
  pub(super) local_core_aliases: LocalCoreAliasEnv,
  pub(super) local_lambda_depth: usize,
  pub(super) alloc: calcit_core::typed_ir::FreshLocalAlloc,
  pub(super) overflow_error: Option<PerceusCodegenError>,
}

pub(super) fn nominal_base_keys_for_ty(ty: &CalcitTypeAnnotation) -> Vec<String> {
  let mut keys = Vec::new();
  match ty {
    CalcitTypeAnnotation::Struct(s, _) => {
      if let Some(def_ref) = &s.definition_ref {
        keys.push(def_ref.to_string());
      }
      keys.push(s.name.ref_str().to_owned());
    }
    CalcitTypeAnnotation::Enum(e, _) => {
      if let Some(def_ref) = e.definition_ref() {
        keys.push(def_ref.to_string());
      }
      keys.push(e.name().ref_str().to_owned());
    }
    CalcitTypeAnnotation::TypeRef(name, _) => {
      let clean = name.trim_start_matches('\'');
      keys.push(clean.to_owned());
      if let Some((_, short)) = clean.rsplit_once('/') {
        keys.push(short.to_owned());
      }
    }
    _ => {}
  }
  keys
}

impl<'a> MonoState<'a> {
  fn lookup_poly_impl_method(&self, recv_ty: &CalcitTypeAnnotation, clean_method: &str) -> Option<(Arc<str>, Arc<str>)> {
    for key in nominal_base_keys_for_ty(recv_ty) {
      if let Some(found) = self.poly_impl_methods.get(&(key, clean_method.to_owned())) {
        return Some(found.clone());
      }
    }
    None
  }
  fn instantiate_call(
    &mut self,
    callee_ns: &Arc<str>,
    callee_def: &Arc<str>,
    self_owner: Option<&SelfRecurSpec>,
    arg_tys: &[Arc<CalcitTypeAnnotation>],
  ) -> Option<(Arc<str>, Arc<CalcitTypeAnnotation>)> {
    if self.overflow_error.is_some() {
      return None;
    }
    if let Some((self_ns, self_orig, self_param_tys, self_ret_ty)) = self_owner
      && self_ns == callee_ns
      && self_orig == callee_def
      && self_param_tys.len() == arg_tys.len()
    {
      // Recursive self-call with identical specialized argument types
      let same = self_param_tys
        .iter()
        .zip(arg_tys.iter())
        .all(|(a, b)| mangle_mono_ty(a.as_ref()) == mangle_mono_ty(b.as_ref()));
      if same {
        let spec_name: Arc<str> = Arc::from(format!(
          "{callee_def}$mono${}",
          self_param_tys
            .iter()
            .map(|t| mangle_mono_ty(t.as_ref()))
            .collect::<Vec<_>>()
            .join("$")
        ));
        return Some((spec_name, self_ret_ty.clone()));
      }
    }

    let tmpl_def = self.templates.get(&(callee_ns.clone(), callee_def.clone()))?;
    let TypedDefKind::Function(tmpl_fn) = &tmpl_def.kind else {
      return None;
    };
    if tmpl_fn.params.len() != arg_tys.len() {
      return None;
    }

    let mut bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();
    if let Some(sig) = tmpl_def.schema.resolve_to_fn() {
      for (p_ty, a_ty) in sig.arg_types.iter().zip(arg_tys.iter()) {
        unify_poly_pattern(p_ty.as_ref(), a_ty, &mut bindings);
      }
    }
    for (p, a_ty) in tmpl_fn.params.iter().zip(arg_tys.iter()) {
      unify_poly_pattern(p.ty.as_ref(), a_ty, &mut bindings);
    }
    if let Some(sig) = tmpl_def.schema.resolve_to_fn() {
      for g in sig.generics.iter() {
        let clean: Arc<str> = Arc::from(clean_type_var_name(g));
        if !bindings.contains_key(g) && !bindings.contains_key(&clean) {
          let never = Arc::new(CalcitTypeAnnotation::Never);
          bindings.insert(g.clone(), never.clone());
          bindings.insert(clean, never);
        }
      }
    }

    let mut concrete_param_tys: Vec<Arc<CalcitTypeAnnotation>> = Vec::with_capacity(tmpl_fn.params.len());
    for (p, a_ty) in tmpl_fn.params.iter().zip(arg_tys.iter()) {
      let sub = sub_mono_ty(&p.ty, &bindings);
      let chosen = if matches!(sub.as_ref(), CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::TypeVar(_))
        && !matches!(a_ty.as_ref(), CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::Never)
      {
        a_ty.clone()
      } else {
        merge_type_evidence(&sub, a_ty)
      };
      concrete_param_tys.push(chosen);
    }

    let spec_name: Arc<str> = Arc::from(format!(
      "{callee_def}$mono${}",
      concrete_param_tys
        .iter()
        .map(|t| mangle_mono_ty(t.as_ref()))
        .collect::<Vec<_>>()
        .join("$")
    ));
    let ret_ty = sub_mono_ty(&tmpl_fn.return_ty, &bindings);

    let spec_key = (callee_ns.clone(), spec_name.clone());
    if let Some(existing) = self.specialized.get(&spec_key) {
      if let TypedDefKind::Function(ef) = &existing.kind {
        return Some((spec_name, ef.return_ty.clone()));
      }
      return Some((spec_name, ret_ty));
    }

    let cur_depth = concrete_param_tys.iter().map(|t| mono_type_nesting_depth(t)).max().unwrap_or(1);
    let growing_occurrences = self
      .active_stack
      .iter()
      .filter(|(n, d, prev_depth)| n == callee_ns && d == callee_def && cur_depth > *prev_depth)
      .count();
    if (!self.active_stack.is_empty() && cur_depth > 20) || growing_occurrences >= 3 {
      self.overflow_error = Some(PerceusCodegenError::new(
        format!("{callee_ns}/{callee_def}"),
        format!(
          "E_WASM_TARGET: `{callee_ns}/{callee_def}` triggers unbounded recursive growing specialization with expanding type arguments"
        ),
      ));
      return None;
    }

    let mut cloned_fn = tmpl_fn.clone();
    let mut local_env: HashMap<(u16, Arc<str>), Vec<Arc<CalcitTypeAnnotation>>> = HashMap::new();
    for (p, c_ty) in cloned_fn.params.iter_mut().zip(concrete_param_tys.iter()) {
      p.ty = c_ty.clone();
      local_env.entry((p.idx, p.sym.clone())).or_default().push(c_ty.clone());
    }
    cloned_fn.return_ty = ret_ty.clone();

    let mut spec_schema = sub_mono_ty(&tmpl_def.schema, &bindings);
    if let Some(sig) = spec_schema.resolve_to_fn() {
      let mut s = sig.as_ref().clone();
      s.generics = Arc::new(Vec::new());
      s.arg_types.clone_from(&concrete_param_tys);
      s.return_type = ret_ty.clone();
      spec_schema = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(s)));
    }

    // Insert placeholder before rewriting body to break recursive cycles cleanly.
    self.specialized.insert(
      spec_key.clone(),
      TypedDef {
        ns: callee_ns.clone(),
        name: spec_name.clone(),
        schema: spec_schema.clone(),
        effects: tmpl_def.effects,
        kind: TypedDefKind::Function(cloned_fn.clone()),
      },
    );

    self.active_stack.push((callee_ns.clone(), callee_def.clone(), cur_depth));
    let saved_alloc = self.alloc;
    self.alloc = calcit_core::typed_ir::FreshLocalAlloc::for_fn(&cloned_fn);
    let self_ctx = (callee_ns.clone(), callee_def.clone(), concrete_param_tys, ret_ty);
    for body_expr in &mut cloned_fn.body {
      self.rewrite_expr(body_expr, &bindings, &mut local_env, Some(&self_ctx));
    }
    self.alloc = saved_alloc;
    self.active_stack.pop();
    if self.overflow_error.is_some() {
      return None;
    }
    if let Some(tail) = cloned_fn.body.last() {
      cloned_fn.return_ty = merge_type_evidence(&cloned_fn.return_ty, &tail.ty);
    }
    let final_ret = cloned_fn.return_ty.clone();
    self.specialized.insert(
      spec_key.clone(),
      TypedDef {
        ns: callee_ns.clone(),
        name: spec_name.clone(),
        schema: spec_schema,
        effects: tmpl_def.effects,
        kind: TypedDefKind::Function(cloned_fn),
      },
    );
    self.worklist.push(spec_key);
    Some((spec_name, final_ret))
  }

  pub(super) fn rewrite_expr(
    &mut self,
    expr: &mut TypedExpr,
    bindings: &HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>,
    local_env: &mut TypedLocalEnv,
    self_owner: Option<&SelfRecurSpec>,
  ) {
    expr.ty = sub_mono_ty(&expr.ty, bindings);
    match &mut expr.kind {
      TypedExprKind::Literal(_) | TypedExprKind::GlobalRef { .. } | TypedExprKind::TypeValue(_) | TypedExprKind::Opaque(_) => {}
      TypedExprKind::Local { sym, idx } => {
        if let Some(stack) = local_env.get(&(*idx, sym.clone()))
          && let Some(top) = stack.last()
        {
          if matches!(expr.ty.as_ref(), CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::TypeVar(_)) {
            expr.ty = top.clone();
          } else {
            expr.ty = merge_type_evidence(&expr.ty, top);
          }
        }
      }
      TypedExprKind::Let { binding, init, body } => {
        // Inline `(&fn:map f g)` / `(.map f g)` (when `f` is a `Fn`) into a composed `Lambda`
        // so polymorphic compositions like `let direct (&fn:map str identity)` specialize at each call site.
        try_inline_fn_map_expr(init);
        let local_poly_template = if let TypedExprKind::Lambda(lfn) = &init.kind
          && is_polymorphic_local_lambda(&binding.ty, &init.ty, lfn, bindings)
        {
          let fn_ty = if binding.ty.resolve_to_fn().is_some_and(|s| !s.generics.is_empty()) {
            binding.ty.clone()
          } else {
            init.ty.clone()
          };
          Some((fn_ty, lfn.clone()))
        } else {
          None
        };

        let local_core_alias = if let TypedExprKind::GlobalRef { ns, def, .. } = &init.kind
          && (self.templates.contains_key(&(ns.clone(), def.clone()))
            || (ns.as_ref() == "calcit.core" && matches!(def.as_ref(), "slice" | "+" | "format-cirru")))
        {
          Some((ns.clone(), def.clone()))
        } else if let TypedExprKind::Lambda(lfn) = &init.kind
          && lfn.body.len() == 1
          && matches!(
            &lfn.body[0].kind,
            TypedExprKind::CallProc {
              proc: CalcitProc::FormatCirru,
              ..
            }
          )
        {
          Some((Arc::from("calcit.core"), Arc::from("format-cirru")))
        } else if let TypedExprKind::Local { sym, idx } = &init.kind {
          self
            .local_core_aliases
            .get(&(*idx, sym.clone()))
            .and_then(|s| s.last())
            .and_then(|o| o.as_ref())
            .cloned()
        } else {
          None
        };

        let key = (binding.idx, binding.sym.clone());
        if let Some(alias) = local_core_alias {
          self.local_core_aliases.entry(key.clone()).or_default().push(Some(alias));
          let shadowed_lambda = self.local_generic_lambdas.contains_key(&key);
          if shadowed_lambda {
            self.local_generic_lambdas.entry(key.clone()).or_default().push(None);
          }
          local_env.entry(key.clone()).or_default().push(binding.ty.clone());
          for e in body.iter_mut() {
            self.rewrite_expr(e, bindings, local_env, self_owner);
          }
          if let Some(tail) = body.last() {
            expr.ty = merge_type_evidence(&expr.ty, &tail.ty);
          }
          pop_scoped_env(local_env, &key);
          pop_scoped_env(&mut self.local_core_aliases, &key);
          if shadowed_lambda && let Some(stack) = self.local_generic_lambdas.get_mut(&key) {
            stack.pop();
          }
          // Strip no-op bare `Local` statements (left over from erased `assert-type`) recursively before checking `still_used`.
          strip_noop_local_refs_in_block(body, binding.idx, &binding.sym);
          let still_used = body.iter().any(|e| expr_references_local(e, binding.idx, &binding.sym));
          if !still_used {
            let taken_body = std::mem::take(body);
            expr.kind = TypedExprKind::Do(taken_body);
          } else {
            self.rewrite_expr(init, bindings, local_env, self_owner);
          }
        } else if let Some((fn_ty, tmpl_lfn)) = local_poly_template {
          let def_depths: LocalEnvDepths = local_env.iter().map(|(k, v)| (k.clone(), v.len())).collect();
          self
            .local_generic_lambdas
            .entry(key.clone())
            .or_default()
            .push(Some((fn_ty, tmpl_lfn, def_depths)));
          let shadowed_alias = self.local_core_aliases.contains_key(&key);
          if shadowed_alias {
            self.local_core_aliases.entry(key.clone()).or_default().push(None);
          }
          local_env.entry(key.clone()).or_default().push(binding.ty.clone());
          for e in body.iter_mut() {
            self.rewrite_expr(e, bindings, local_env, self_owner);
          }
          if let Some(tail) = body.last() {
            expr.ty = merge_type_evidence(&expr.ty, &tail.ty);
          }
          pop_scoped_env(local_env, &key);
          pop_scoped_env(&mut self.local_generic_lambdas, &key);
          if shadowed_alias && let Some(stack) = self.local_core_aliases.get_mut(&key) {
            stack.pop();
          }
          // Strip no-op bare `Local` statements (left over from erased `assert-type`) recursively before checking `still_used`.
          strip_noop_local_refs_in_block(body, binding.idx, &binding.sym);
          let still_used = body.iter().any(|e| expr_references_local(e, binding.idx, &binding.sym));
          if !still_used {
            let taken_body = std::mem::take(body);
            expr.kind = TypedExprKind::Do(taken_body);
          } else {
            self.rewrite_expr(init, bindings, local_env, self_owner);
          }
        } else {
          self.rewrite_expr(init, bindings, local_env, self_owner);
          let sub_b = sub_mono_ty(&binding.ty, bindings);
          binding.ty = if matches!(sub_b.as_ref(), CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::TypeVar(_)) {
            init.ty.clone()
          } else {
            merge_type_evidence(&sub_b, &init.ty)
          };
          let shadowed_lambda = self.local_generic_lambdas.contains_key(&key);
          let shadowed_alias = self.local_core_aliases.contains_key(&key);
          if shadowed_lambda {
            self.local_generic_lambdas.entry(key.clone()).or_default().push(None);
          }
          if shadowed_alias {
            self.local_core_aliases.entry(key.clone()).or_default().push(None);
          }
          local_env.entry(key.clone()).or_default().push(binding.ty.clone());
          for e in body.iter_mut() {
            self.rewrite_expr(e, bindings, local_env, self_owner);
          }
          if let Some(tail) = body.last() {
            expr.ty = merge_type_evidence(&expr.ty, &tail.ty);
          }
          pop_scoped_env(local_env, &key);
          if shadowed_lambda && let Some(stack) = self.local_generic_lambdas.get_mut(&key) {
            stack.pop();
          }
          if shadowed_alias && let Some(stack) = self.local_core_aliases.get_mut(&key) {
            stack.pop();
          }
        }
      }
      TypedExprKind::If {
        cond,
        then_branch,
        else_branch,
      } => {
        self.rewrite_expr(cond, bindings, local_env, self_owner);
        self.rewrite_expr(then_branch, bindings, local_env, self_owner);
        self.rewrite_expr(else_branch, bindings, local_env, self_owner);
        expr.ty = merge_if_expr_ty(&expr.ty, &then_branch.ty, &else_branch.ty);
      }
      TypedExprKind::Do(items) => {
        for it in items.iter_mut() {
          self.rewrite_expr(it, bindings, local_env, self_owner);
        }
        if let Some(tail) = items.last() {
          expr.ty = merge_type_evidence(&expr.ty, &tail.ty);
        }
      }
      TypedExprKind::Recur(args) => {
        for a in args.iter_mut() {
          self.rewrite_expr(a, bindings, local_env, self_owner);
        }
      }
      TypedExprKind::ListLiteral { elem_ty, elements } => {
        *elem_ty = sub_mono_ty(elem_ty, bindings);
        for el in elements.iter_mut() {
          self.rewrite_expr(el, bindings, local_env, self_owner);
          *elem_ty = merge_type_evidence(elem_ty, &el.ty);
        }
        expr.ty = Arc::new(CalcitTypeAnnotation::List(elem_ty.clone()));
      }
      TypedExprKind::SetLiteral { elem_ty, elements } => {
        *elem_ty = sub_mono_ty(elem_ty, bindings);
        for el in elements.iter_mut() {
          self.rewrite_expr(el, bindings, local_env, self_owner);
          *elem_ty = merge_type_evidence(elem_ty, &el.ty);
        }
        expr.ty = Arc::new(CalcitTypeAnnotation::Set(elem_ty.clone()));
      }
      TypedExprKind::MapLiteral { key_ty, val_ty, entries } => {
        *key_ty = sub_mono_ty(key_ty, bindings);
        *val_ty = sub_mono_ty(val_ty, bindings);
        for (k, v) in entries.iter_mut() {
          self.rewrite_expr(k, bindings, local_env, self_owner);
          self.rewrite_expr(v, bindings, local_env, self_owner);
          *key_ty = merge_type_evidence(key_ty, &k.ty);
          *val_ty = merge_type_evidence(val_ty, &v.ty);
        }
        expr.ty = Arc::new(CalcitTypeAnnotation::Map(key_ty.clone(), val_ty.clone()));
      }
      TypedExprKind::TupleLiteral { elements } => {
        for el in elements.iter_mut() {
          self.rewrite_expr(el, bindings, local_env, self_owner);
        }
        expr.ty = Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(
          elements.iter().map(|e| e.ty.clone()).collect(),
        )));
      }
      TypedExprKind::TupleNth { tuple, index } => {
        self.rewrite_expr(tuple, bindings, local_env, self_owner);
        if let CalcitTypeAnnotation::Tuple(slots) = tuple.ty.as_ref()
          && let Some(slot_ty) = slots.get(*index)
        {
          expr.ty = merge_type_evidence(&expr.ty, slot_ty);
        }
      }
      TypedExprKind::StructConstruct { fields, .. } => {
        for (_, v) in fields.iter_mut() {
          self.rewrite_expr(v, bindings, local_env, self_owner);
        }
      }
      TypedExprKind::StructFieldGet { target, .. } => {
        self.rewrite_expr(target, bindings, local_env, self_owner);
      }
      TypedExprKind::StructFieldUpdate { target, updates } => {
        self.rewrite_expr(target, bindings, local_env, self_owner);
        for u in updates.iter_mut() {
          self.rewrite_expr(&mut u.value, bindings, local_env, self_owner);
        }
      }
      TypedExprKind::EnumConstruct { payloads, .. } => {
        for p in payloads.iter_mut() {
          self.rewrite_expr(p, bindings, local_env, self_owner);
        }
      }
      TypedExprKind::Match { scrutinee, enum_def, arms } => {
        self.rewrite_expr(scrutinee, bindings, local_env, self_owner);
        for arm in arms.iter_mut() {
          let mut pushed = Vec::new();
          if let TypedMatchPattern::Variant {
            tag,
            variant_index,
            bindings: arm_bindings,
          } = &mut arm.pattern
          {
            for (j, b) in arm_bindings.iter_mut().enumerate() {
              let sub_b = sub_mono_ty(&b.ty, bindings);
              b.ty = resolve_enum_variant_payload_type(enum_def.as_ref(), scrutinee.ty.as_ref(), tag, *variant_index, j)
                .map(|inst| merge_type_evidence(&sub_b, &inst))
                .unwrap_or(sub_b);
              let key = (b.idx, b.sym.clone());
              local_env.entry(key.clone()).or_default().push(b.ty.clone());
              pushed.push(key);
            }
          }
          self.rewrite_expr(&mut arm.body, bindings, local_env, self_owner);
          expr.ty = merge_type_evidence(&expr.ty, &arm.body.ty);
          for key in pushed {
            pop_scoped_env(local_env, &key);
          }
        }
      }
      TypedExprKind::DynBox { value, .. } | TypedExprKind::AnyBox { value, .. } => {
        self.rewrite_expr(value, bindings, local_env, self_owner);
      }
      TypedExprKind::AnyDowncast { boxed, target_ty, .. } => {
        *target_ty = sub_mono_ty(target_ty, bindings);
        self.rewrite_expr(boxed, bindings, local_env, self_owner);
      }
      TypedExprKind::ResetRef { target, value } => {
        self.rewrite_expr(target, bindings, local_env, self_owner);
        self.rewrite_expr(value, bindings, local_env, self_owner);
        expr.ty = merge_type_evidence(&expr.ty, &value.ty);
      }
      TypedExprKind::Lambda(lfn) => {
        let mut pushed = Vec::new();
        for p in &mut lfn.params {
          p.ty = sub_mono_ty(&p.ty, bindings);
          let key = (p.idx, p.sym.clone());
          local_env.entry(key.clone()).or_default().push(p.ty.clone());
          pushed.push(key);
        }
        lfn.return_ty = sub_mono_ty(&lfn.return_ty, bindings);
        for e in &mut lfn.body {
          self.rewrite_expr(e, bindings, local_env, None);
        }
        if let Some(tail) = lfn.body.last() {
          lfn.return_ty = merge_type_evidence(&lfn.return_ty, &tail.ty);
        }
        for key in pushed {
          pop_scoped_env(local_env, &key);
        }
      }
      TypedExprKind::CallDynamic { callee, args } => {
        for a in args.iter_mut() {
          self.rewrite_expr(a, bindings, local_env, self_owner);
        }
        if let TypedExprKind::Local { sym, idx } = &callee.kind
          && let Some((c_ns, c_def)) = self
            .local_core_aliases
            .get(&(*idx, sym.clone()))
            .and_then(|s| s.last())
            .and_then(|o| o.as_ref())
            .cloned()
        {
          let mut taken_args = std::mem::take(args);
          // Variadic `+` calls may already have their trailing arguments packed into a `List<Number>`
          // by `canonicalize_variadic_fn_types_in_program`; route those through `&apply-proc "&+"`.
          if c_ns.as_ref() == "calcit.core"
            && c_def.as_ref() == "+"
            && taken_args.last().is_some_and(|a| extract_list_elem_type(a.ty.as_ref()).is_some())
          {
            let mut apply_args = Vec::with_capacity(1 + taken_args.len());
            apply_args.push(TypedExpr {
              ty: Arc::new(CalcitTypeAnnotation::String),
              kind: TypedExprKind::Literal(TypedLiteral::Str(Arc::from("&+"))),
              location: None,
            });
            apply_args.extend(taken_args);
            expr.kind = TypedExprKind::CallDirect {
              callee_ns: c_ns,
              callee_def: Arc::from("&apply-proc"),
              args: apply_args,
            };
          } else {
            let mut target_def = c_def;
            let arg_tys: Vec<Arc<CalcitTypeAnnotation>> = taken_args.iter().map(|a| a.ty.clone()).collect();
            if let Some((spec_def, spec_ret)) = self.instantiate_call(&c_ns, &target_def, self_owner, &arg_tys) {
              if let Some(spec_entry) = self.specialized.get(&(c_ns.clone(), spec_def.clone())).cloned()
                && let TypedDefKind::Function(spec_fn) = &spec_entry.kind
              {
                for (arg, p) in taken_args.iter_mut().zip(spec_fn.params.iter()) {
                  if let Some(p_fn) = p.ty.resolve_to_fn()
                    && !p_fn.arg_types.is_empty()
                  {
                    self.try_specialize_local_lambda_expr(arg, &p_fn.arg_types, bindings, local_env);
                  }
                  arg.ty = merge_type_evidence(&p.ty, &arg.ty);
                  if let TypedExprKind::ListLiteral { elem_ty, .. } = &mut arg.kind
                    && let Some(p_elem) = extract_list_elem_type(p.ty.as_ref())
                  {
                    *elem_ty = merge_type_evidence(&p_elem, elem_ty);
                  }
                }
              }
              target_def = spec_def;
              expr.ty = merge_type_evidence(&expr.ty, &spec_ret);
            }
            expr.kind = TypedExprKind::CallDirect {
              callee_ns: c_ns,
              callee_def: target_def,
              args: taken_args,
            };
          }
          return;
        }
        let mut inner_bindings_override: Option<HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>> = None;
        if self.local_lambda_depth < 8
          && let TypedExprKind::Local { sym, idx } = &callee.kind
          && let Some((fn_ty, tmpl_lfn, def_depths)) = self
            .local_generic_lambdas
            .get(&(*idx, sym.clone()))
            .and_then(|s| s.last())
            .and_then(|o| o.as_ref())
            .cloned()
          && tmpl_lfn.params.len() == args.len()
          && lambda_captures_unshadowed(&tmpl_lfn, &def_depths, local_env)
        {
          let mut inner_bindings = bindings.clone();
          if let Some(sig) = fn_ty.resolve_to_fn() {
            for g in sig.generics.iter() {
              inner_bindings.remove(g.as_ref());
              inner_bindings.remove(clean_type_var_name(g));
            }
            for (p_ty, a) in sig.arg_types.iter().zip(args.iter()) {
              let a_ty = sub_mono_ty(&a.ty, bindings);
              unify_poly_pattern(p_ty.as_ref(), &a_ty, &mut inner_bindings);
            }
          }
          for (p, a) in tmpl_lfn.params.iter().zip(args.iter()) {
            let a_ty = sub_mono_ty(&a.ty, bindings);
            unify_poly_pattern(p.ty.as_ref(), &a_ty, &mut inner_bindings);
          }
          if let Some(sig) = fn_ty.resolve_to_fn() {
            for g in sig.generics.iter() {
              let clean: Arc<str> = Arc::from(clean_type_var_name(g));
              if !inner_bindings.contains_key(g) && !inner_bindings.contains_key(&clean) {
                let never = Arc::new(CalcitTypeAnnotation::Never);
                inner_bindings.insert(g.clone(), never.clone());
                inner_bindings.insert(clean, never);
              }
            }
          }
          callee.ty = sub_mono_ty(&fn_ty, &inner_bindings);
          callee.kind = TypedExprKind::Lambda(tmpl_lfn);
          inner_bindings_override = Some(inner_bindings);
        }
        let active_bindings = inner_bindings_override.as_ref().unwrap_or(bindings);
        if let TypedExprKind::Lambda(lfn) = &mut callee.kind
          && lfn.params.len() == args.len()
        {
          if inner_bindings_override.is_some() {
            self.local_lambda_depth += 1;
          }
          let mut pushed = Vec::new();
          for (p, a) in lfn.params.iter_mut().zip(args.iter()) {
            let sub_p = sub_mono_ty(&p.ty, active_bindings);
            p.ty = if matches!(sub_p.as_ref(), CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::TypeVar(_)) {
              a.ty.clone()
            } else {
              merge_type_evidence(&sub_p, &a.ty)
            };
            let key = (p.idx, p.sym.clone());
            local_env.entry(key.clone()).or_default().push(p.ty.clone());
            pushed.push(key);
          }
          lfn.return_ty = sub_mono_ty(&lfn.return_ty, active_bindings);
          for e in &mut lfn.body {
            self.rewrite_expr(e, active_bindings, local_env, None);
          }
          if let Some(tail) = lfn.body.last() {
            lfn.return_ty = merge_type_evidence(&lfn.return_ty, &tail.ty);
          }
          for key in pushed {
            pop_scoped_env(local_env, &key);
          }
          callee.ty = sub_mono_ty(&callee.ty, active_bindings);
          if let Some(sig) = callee.ty.resolve_to_fn() {
            let mut s = sig.as_ref().clone();
            s.arg_types = lfn.params.iter().map(|p| p.ty.clone()).collect();
            s.return_type = lfn.return_ty.clone();
            callee.ty = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(s)));
          }
          expr.ty = merge_type_evidence(&expr.ty, &lfn.return_ty);
          if inner_bindings_override.is_some() {
            self.local_lambda_depth -= 1;
          }
        } else {
          self.rewrite_expr(callee, bindings, local_env, self_owner);
        }
      }
      TypedExprKind::CallMethod { receiver, method, args } => {
        self.rewrite_expr(receiver, bindings, local_env, self_owner);
        for a in args.iter_mut() {
          self.rewrite_expr(a, bindings, local_env, self_owner);
        }
        let clean = method.trim_start_matches('.').trim_start_matches(':');
        // Adapt a local alias to variadic `calcit.core/+` or optional-arity `calcit.core/format-cirru`
        // passed as a unary callback to `.map`.
        if clean == "map"
          && args.len() == 1
          && let TypedExprKind::Local { idx, sym } = &args[0].kind
          && let Some((ns, def)) = self
            .local_core_aliases
            .get(&(*idx, sym.clone()))
            .and_then(|s| s.last())
            .and_then(|o| o.as_ref())
            .cloned()
          && ns.as_ref() == "calcit.core"
          && matches!(def.as_ref(), "+" | "format-cirru")
        {
          let is_format_cirru = def.as_ref() == "format-cirru";
          let elem_ty = extract_list_elem_type(receiver.ty.as_ref()).unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Number));
          let ret_ty = if is_format_cirru {
            Arc::new(CalcitTypeAnnotation::String)
          } else {
            elem_ty.clone()
          };
          let p_sym: Arc<str> = Arc::from(if is_format_cirru { "__fmt_cirru_x" } else { "__plus_unary_x" });
          let Some(p_idx) = self.alloc.alloc() else {
            return;
          };
          args[0] = TypedExpr {
            ty: Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
              generics: Arc::new(Vec::new()),
              where_bounds: Arc::new(Vec::new()),
              arg_types: vec![elem_ty.clone()],
              rest_type: None,
              return_type: ret_ty.clone(),
              fn_kind: Default::default(),
              features: Arc::new(HashSet::new()),
              runtime_arity: None,
              open_reason: Default::default(),
              guard: None,
              cases: Arc::new(Vec::new()),
            }))),
            kind: TypedExprKind::Lambda(TypedFn {
              params: vec![calcit_core::typed_ir::TypedParam {
                sym: p_sym.clone(),
                idx: p_idx,
                ty: elem_ty.clone(),
              }],
              rest_param: None,
              return_ty: ret_ty.clone(),
              body: vec![TypedExpr {
                ty: ret_ty,
                kind: if is_format_cirru {
                  TypedExprKind::CallDirect {
                    callee_ns: Arc::from("calcit.core"),
                    callee_def: Arc::from("format-cirru"),
                    args: vec![TypedExpr {
                      ty: elem_ty,
                      kind: TypedExprKind::Local { sym: p_sym, idx: p_idx },
                      location: None,
                    }],
                  }
                } else {
                  TypedExprKind::Local { sym: p_sym, idx: p_idx }
                },
                location: None,
              }],
              export_kind: TypedExportKind::Normal,
              is_async: false,
            }),
            location: None,
          };
        }
        // Specialize local polymorphic lambdas passed as callbacks to higher-order collection/Option methods.
        if self.local_lambda_depth < 8 && args.len() == 1 && matches!(clean, "map" | "filter" | "any?" | "every?" | "flat-map" | "each")
        {
          let coll_ty = receiver.ty.clone();
          let cb_elem_ty = extract_list_elem_type(coll_ty.as_ref())
            .or_else(|| extract_set_elem_type(coll_ty.as_ref()))
            .or_else(|| {
              extract_map_kv_types(coll_ty.as_ref()).map(|(k, v)| Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![k, v]))))
            })
            .or_else(|| {
              if coll_ty.is_option_type() {
                extract_applied_type_args(coll_ty.as_ref()).into_iter().next()
              } else {
                None
              }
            });
          if let Some(elem_ty) = cb_elem_ty {
            self.try_specialize_local_lambda_expr(&mut args[0], &[elem_ty], bindings, local_env);
          }
        }
        if let Some((impl_ns, tmpl_def)) = self.lookup_poly_impl_method(&receiver.ty, clean) {
          let mut all_arg_tys = Vec::with_capacity(args.len() + 1);
          all_arg_tys.push(receiver.ty.clone());
          for a in args.iter() {
            all_arg_tys.push(a.ty.clone());
          }
          if let Some((spec_def, spec_ret)) = self.instantiate_call(&impl_ns, &tmpl_def, self_owner, &all_arg_tys) {
            let mut call_args = Vec::with_capacity(args.len() + 1);
            call_args.push((**receiver).clone());
            call_args.extend(args.iter().cloned());
            expr.kind = TypedExprKind::CallDirect {
              callee_ns: impl_ns,
              callee_def: spec_def,
              args: call_args,
            };
            expr.ty = merge_type_evidence(&expr.ty, &spec_ret);
          }
        }
      }
      TypedExprKind::TraitCall {
        trait_ref, receiver, args, ..
      } => {
        self.rewrite_expr(trait_ref, bindings, local_env, self_owner);
        self.rewrite_expr(receiver, bindings, local_env, self_owner);
        for a in args.iter_mut() {
          self.rewrite_expr(a, bindings, local_env, self_owner);
        }
      }
      TypedExprKind::CallProc { proc, args } => {
        for a in args.iter_mut() {
          self.rewrite_expr(a, bindings, local_env, self_owner);
        }
        if matches!(proc, CalcitProc::NativeListNth)
          && !expr.ty.is_option_type()
          && let Some(first) = args.first()
          && let Some(et) = extract_list_elem_type(first.ty.as_ref())
        {
          expr.ty = merge_type_evidence(&expr.ty, &et);
        } else if matches!(proc, CalcitProc::NativeListRest)
          && let Some(first) = args.first()
        {
          expr.ty = merge_type_evidence(&expr.ty, &first.ty);
        }
      }
      TypedExprKind::CallDirect {
        callee_ns,
        callee_def,
        args,
      } => {
        for a in args.iter_mut() {
          self.rewrite_expr(a, bindings, local_env, self_owner);
        }
        let arg_tys: Vec<Arc<CalcitTypeAnnotation>> = args.iter().map(|a| a.ty.clone()).collect();
        if let Some((spec_def, spec_ret)) = self.instantiate_call(callee_ns, callee_def, self_owner, &arg_tys) {
          if let Some(spec_entry) = self.specialized.get(&(callee_ns.clone(), spec_def.clone())).cloned()
            && let TypedDefKind::Function(spec_fn) = &spec_entry.kind
          {
            for (arg, p) in args.iter_mut().zip(spec_fn.params.iter()) {
              if let Some(p_fn) = p.ty.resolve_to_fn()
                && !p_fn.arg_types.is_empty()
              {
                self.try_specialize_local_lambda_expr(arg, &p_fn.arg_types, bindings, local_env);
              }
              arg.ty = merge_type_evidence(&p.ty, &arg.ty);
              if let TypedExprKind::ListLiteral { elem_ty, .. } = &mut arg.kind
                && let Some(p_elem) = extract_list_elem_type(p.ty.as_ref())
              {
                *elem_ty = merge_type_evidence(&p_elem, elem_ty);
              }
            }
          }
          *callee_def = spec_def;
          expr.ty = merge_type_evidence(&expr.ty, &spec_ret);
        }
      }
      TypedExprKind::JsHostBoundary(_) => {}
    }
  }

  fn try_specialize_local_lambda_expr(
    &mut self,
    arg: &mut TypedExpr,
    expected_arg_tys: &[Arc<CalcitTypeAnnotation>],
    bindings: &HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>,
    local_env: &mut HashMap<(u16, Arc<str>), Vec<Arc<CalcitTypeAnnotation>>>,
  ) {
    if self.local_lambda_depth >= 8 {
      return;
    }
    let TypedExprKind::Local { sym, idx } = &arg.kind else {
      return;
    };
    let Some((fn_ty, mut tmpl_lfn, def_depths)) = self
      .local_generic_lambdas
      .get(&(*idx, sym.clone()))
      .and_then(|s| s.last())
      .and_then(|o| o.as_ref())
      .cloned()
    else {
      return;
    };
    if tmpl_lfn.params.len() != expected_arg_tys.len() || !lambda_captures_unshadowed(&tmpl_lfn, &def_depths, local_env) {
      return;
    }
    let mut inner_bindings = bindings.clone();
    if let Some(sig) = fn_ty.resolve_to_fn() {
      for g in sig.generics.iter() {
        inner_bindings.remove(g.as_ref());
        inner_bindings.remove(clean_type_var_name(g));
      }
      for (p_ty, a_ty) in sig.arg_types.iter().zip(expected_arg_tys.iter()) {
        let concrete_a = sub_mono_ty(a_ty, bindings);
        unify_poly_pattern(p_ty.as_ref(), &concrete_a, &mut inner_bindings);
      }
    }
    for (p, a_ty) in tmpl_lfn.params.iter().zip(expected_arg_tys.iter()) {
      let concrete_a = sub_mono_ty(a_ty, bindings);
      unify_poly_pattern(p.ty.as_ref(), &concrete_a, &mut inner_bindings);
    }
    if let Some(sig) = fn_ty.resolve_to_fn() {
      for g in sig.generics.iter() {
        let clean: Arc<str> = Arc::from(clean_type_var_name(g));
        if !inner_bindings.contains_key(g) && !inner_bindings.contains_key(&clean) {
          let never = Arc::new(CalcitTypeAnnotation::Never);
          inner_bindings.insert(g.clone(), never.clone());
          inner_bindings.insert(clean, never);
        }
      }
    }
    self.local_lambda_depth += 1;
    let mut pushed = Vec::new();
    for (p, a_ty) in tmpl_lfn.params.iter_mut().zip(expected_arg_tys.iter()) {
      let sub_p = sub_mono_ty(&p.ty, &inner_bindings);
      p.ty = if matches!(sub_p.as_ref(), CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::TypeVar(_)) {
        a_ty.clone()
      } else {
        merge_type_evidence(&sub_p, a_ty)
      };
      let key = (p.idx, p.sym.clone());
      local_env.entry(key.clone()).or_default().push(p.ty.clone());
      pushed.push(key);
    }
    tmpl_lfn.return_ty = sub_mono_ty(&tmpl_lfn.return_ty, &inner_bindings);
    for e in &mut tmpl_lfn.body {
      self.rewrite_expr(e, &inner_bindings, local_env, None);
    }
    if let Some(tail) = tmpl_lfn.body.last() {
      tmpl_lfn.return_ty = merge_type_evidence(&tmpl_lfn.return_ty, &tail.ty);
    }
    for key in pushed {
      pop_scoped_env(local_env, &key);
    }
    self.local_lambda_depth -= 1;
    let concrete_sig = CalcitTypeAnnotation::Fn(Arc::new(calcit_core::calcit::CalcitFnTypeAnnotation {
      generics: Arc::new(Vec::new()),
      where_bounds: Arc::new(Vec::new()),
      arg_types: tmpl_lfn.params.iter().map(|p| p.ty.clone()).collect(),
      return_type: tmpl_lfn.return_ty.clone(),
      fn_kind: calcit_core::calcit::SchemaKind::Fn,
      rest_type: None,
      features: Default::default(),
      runtime_arity: None,
      open_reason: Default::default(),
      guard: None,
      cases: Arc::new(Vec::new()),
    }));
    arg.ty = Arc::new(concrete_sig);
    arg.kind = TypedExprKind::Lambda(tmpl_lfn);
  }
}
