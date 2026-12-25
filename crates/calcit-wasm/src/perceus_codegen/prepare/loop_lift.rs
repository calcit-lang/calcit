//! Pre-Perceus tail-recursive `loop` IIFE (`((fn (...) ...) ...)`) lifting to direct `CallDirect`.
//!
//! Calcit's `loop` macro expands to an immediately-invoked `Lambda` (`CallDynamic` on `Lambda`).
//! Lifting concrete tail-recursive `loop` IIFEs into private module-local functions before Perceus
//! lowering eliminates closure heap allocation, `call_indirect` dispatch, per-iteration linear-memory
//! capture reloads, and per-iteration capture RC churn (unlocking whole-program `@borrow` inference
//! and scalar `I64S` fast-loop specialization).

use super::*;

pub(super) fn lift_immediate_loop_lambdas_in_program(program: &mut TypedProgram) {
  for (ns, module) in &mut program.modules {
    let existing_names: HashSet<Arc<str>> = module.defs.keys().cloned().collect();
    let mut lifted_defs: Vec<(Arc<str>, TypedDef)> = Vec::new();
    let mut seq: usize = 0;

    for (def_name, def) in &mut module.defs {
      let effects = def.effects;
      let mut ctx = LoopLiftCtx {
        ns,
        owner_def: def_name,
        effects,
        existing_names: &existing_names,
        lifted_defs: &mut lifted_defs,
        seq: &mut seq,
      };
      match &mut def.kind {
        TypedDefKind::Function(tf) => {
          let mut local_env: TypedLocalEnv = HashMap::new();
          for p in &tf.params {
            local_env.entry((p.idx, p.sym.clone())).or_default().push(p.ty.clone());
          }
          for e in &mut tf.body {
            lift_loops_in_expr(e, &mut local_env, &mut ctx);
          }
        }
        TypedDefKind::GlobalRef { init, .. } => {
          let mut local_env = HashMap::new();
          lift_loops_in_expr(init, &mut local_env, &mut ctx);
        }
        TypedDefKind::Const(init) => {
          let mut local_env = HashMap::new();
          lift_loops_in_expr(init, &mut local_env, &mut ctx);
        }
        TypedDefKind::ImplDef(impl_def) => {
          for (_, m_expr) in &mut impl_def.methods {
            let mut local_env = HashMap::new();
            lift_loops_in_expr(m_expr, &mut local_env, &mut ctx);
          }
        }
        _ => {}
      }
    }

    for (name, def) in lifted_defs {
      module.defs.insert(name, def);
    }
  }
}

struct LoopLiftCtx<'a> {
  ns: &'a Arc<str>,
  owner_def: &'a Arc<str>,
  effects: calcit_core::typed_ir::TypedEffects,
  existing_names: &'a HashSet<Arc<str>>,
  lifted_defs: &'a mut Vec<(Arc<str>, TypedDef)>,
  seq: &'a mut usize,
}

impl LoopLiftCtx<'_> {
  fn next_synth_name(&mut self) -> Arc<str> {
    loop {
      let id = *self.seq;
      *self.seq += 1;
      let candidate: Arc<str> = Arc::from(format!("{}$loop${id}", self.owner_def));
      if !self.existing_names.contains(&candidate) {
        return candidate;
      }
    }
  }
}

fn ty_blocks_loop_lift(ty: &CalcitTypeAnnotation) -> bool {
  ty.contains_type_var() || matches!(ty, CalcitTypeAnnotation::TypeSlot(_)) || ty_has_poly_or_any_enum(ty)
}

fn typed_expr_has_direct_recur(expr: &TypedExpr) -> bool {
  match &expr.kind {
    TypedExprKind::Recur(_) => true,
    TypedExprKind::Lambda(_)
    | TypedExprKind::Literal(_)
    | TypedExprKind::Local { .. }
    | TypedExprKind::GlobalRef { .. }
    | TypedExprKind::TypeValue(_)
    | TypedExprKind::Opaque(_)
    | TypedExprKind::JsHostBoundary(_) => false,
    TypedExprKind::Let { init, body, .. } => typed_expr_has_direct_recur(init) || body.iter().any(typed_expr_has_direct_recur),
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => typed_expr_has_direct_recur(cond) || typed_expr_has_direct_recur(then_branch) || typed_expr_has_direct_recur(else_branch),
    TypedExprKind::Do(xs)
    | TypedExprKind::CallProc { args: xs, .. }
    | TypedExprKind::CallDirect { args: xs, .. }
    | TypedExprKind::ListLiteral { elements: xs, .. }
    | TypedExprKind::SetLiteral { elements: xs, .. }
    | TypedExprKind::TupleLiteral { elements: xs }
    | TypedExprKind::EnumConstruct { payloads: xs, .. } => xs.iter().any(typed_expr_has_direct_recur),
    TypedExprKind::CallDynamic { callee, args } => typed_expr_has_direct_recur(callee) || args.iter().any(typed_expr_has_direct_recur),
    TypedExprKind::CallMethod { receiver, args, .. } => {
      typed_expr_has_direct_recur(receiver) || args.iter().any(typed_expr_has_direct_recur)
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      typed_expr_has_direct_recur(trait_ref) || typed_expr_has_direct_recur(receiver) || args.iter().any(typed_expr_has_direct_recur)
    }
    TypedExprKind::StructConstruct { fields, .. } => fields.iter().any(|(_, v)| typed_expr_has_direct_recur(v)),
    TypedExprKind::StructFieldGet { target, .. }
    | TypedExprKind::TupleNth { tuple: target, .. }
    | TypedExprKind::DynBox { value: target, .. }
    | TypedExprKind::AnyBox { value: target, .. }
    | TypedExprKind::AnyDowncast { boxed: target, .. } => typed_expr_has_direct_recur(target),
    TypedExprKind::StructFieldUpdate { target, updates } => {
      typed_expr_has_direct_recur(target) || updates.iter().any(|u| typed_expr_has_direct_recur(&u.value))
    }
    TypedExprKind::MapLiteral { entries, .. } => entries
      .iter()
      .any(|(k, v)| typed_expr_has_direct_recur(k) || typed_expr_has_direct_recur(v)),
    TypedExprKind::Match { scrutinee, arms, .. } => {
      typed_expr_has_direct_recur(scrutinee) || arms.iter().any(|a| typed_expr_has_direct_recur(&a.body))
    }
    TypedExprKind::ResetRef { target, value } => typed_expr_has_direct_recur(target) || typed_expr_has_direct_recur(value),
  }
}

fn lift_loops_in_expr(expr: &mut TypedExpr, local_env: &mut TypedLocalEnv, ctx: &mut LoopLiftCtx<'_>) {
  match &mut expr.kind {
    TypedExprKind::Let { binding, init, body } => {
      lift_loops_in_expr(init, local_env, ctx);
      let key = (binding.idx, binding.sym.clone());
      local_env.entry(key.clone()).or_default().push(binding.ty.clone());
      for e in body {
        lift_loops_in_expr(e, local_env, ctx);
      }
      if let Some(s) = local_env.get_mut(&key) {
        s.pop();
      }
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      lift_loops_in_expr(cond, local_env, ctx);
      lift_loops_in_expr(then_branch, local_env, ctx);
      lift_loops_in_expr(else_branch, local_env, ctx);
    }
    TypedExprKind::Do(xs)
    | TypedExprKind::Recur(xs)
    | TypedExprKind::CallProc { args: xs, .. }
    | TypedExprKind::CallDirect { args: xs, .. }
    | TypedExprKind::ListLiteral { elements: xs, .. }
    | TypedExprKind::SetLiteral { elements: xs, .. }
    | TypedExprKind::TupleLiteral { elements: xs }
    | TypedExprKind::EnumConstruct { payloads: xs, .. } => {
      for x in xs {
        lift_loops_in_expr(x, local_env, ctx);
      }
    }
    TypedExprKind::CallDynamic { callee, args } => {
      lift_loops_in_expr(callee, local_env, ctx);
      for a in args {
        lift_loops_in_expr(a, local_env, ctx);
      }
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      lift_loops_in_expr(receiver, local_env, ctx);
      for a in args {
        lift_loops_in_expr(a, local_env, ctx);
      }
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      lift_loops_in_expr(trait_ref, local_env, ctx);
      lift_loops_in_expr(receiver, local_env, ctx);
      for a in args {
        lift_loops_in_expr(a, local_env, ctx);
      }
    }
    TypedExprKind::StructConstruct { fields, .. } => {
      for (_, v) in fields {
        lift_loops_in_expr(v, local_env, ctx);
      }
    }
    TypedExprKind::StructFieldGet { target, .. }
    | TypedExprKind::TupleNth { tuple: target, .. }
    | TypedExprKind::DynBox { value: target, .. }
    | TypedExprKind::AnyBox { value: target, .. }
    | TypedExprKind::AnyDowncast { boxed: target, .. } => {
      lift_loops_in_expr(target, local_env, ctx);
    }
    TypedExprKind::StructFieldUpdate { target, updates } => {
      lift_loops_in_expr(target, local_env, ctx);
      for u in updates {
        lift_loops_in_expr(&mut u.value, local_env, ctx);
      }
    }
    TypedExprKind::MapLiteral { entries, .. } => {
      for (k, v) in entries {
        lift_loops_in_expr(k, local_env, ctx);
        lift_loops_in_expr(v, local_env, ctx);
      }
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      lift_loops_in_expr(scrutinee, local_env, ctx);
      for arm in arms {
        let mut bound_keys = Vec::new();
        if let TypedMatchPattern::Variant { bindings, .. } = &arm.pattern {
          for b in bindings {
            let key = (b.idx, b.sym.clone());
            local_env.entry(key.clone()).or_default().push(b.ty.clone());
            bound_keys.push(key);
          }
        }
        lift_loops_in_expr(&mut arm.body, local_env, ctx);
        for key in bound_keys {
          if let Some(s) = local_env.get_mut(&key) {
            s.pop();
          }
        }
      }
    }
    TypedExprKind::Lambda(func) => {
      let mut pushed = Vec::with_capacity(func.params.len());
      for p in &func.params {
        let key = (p.idx, p.sym.clone());
        local_env.entry(key.clone()).or_default().push(p.ty.clone());
        pushed.push(key);
      }
      for e in &mut func.body {
        lift_loops_in_expr(e, local_env, ctx);
      }
      for key in pushed {
        if let Some(s) = local_env.get_mut(&key) {
          s.pop();
        }
      }
    }
    TypedExprKind::ResetRef { target, value } => {
      lift_loops_in_expr(target, local_env, ctx);
      lift_loops_in_expr(value, local_env, ctx);
    }
    TypedExprKind::Literal(_)
    | TypedExprKind::Local { .. }
    | TypedExprKind::GlobalRef { .. }
    | TypedExprKind::TypeValue(_)
    | TypedExprKind::Opaque(_)
    | TypedExprKind::JsHostBoundary(_) => {}
  }

  // Attempt to lift an immediately-invoked tail-recursive `Lambda` (`loop`).
  let can_lift = if let TypedExprKind::CallDynamic { callee, args } = &expr.kind
    && let TypedExprKind::Lambda(loop_fn) = &callee.kind
    && !loop_fn.is_async
    && loop_fn.rest_param.is_none()
    && loop_fn.params.len() == args.len()
    && loop_fn.body.iter().any(typed_expr_has_direct_recur)
  {
    let mut bound: HashSet<(u16, Arc<str>)> = loop_fn.params.iter().map(|p| (p.idx, p.sym.clone())).collect();
    let mut free_set: HashSet<(u16, Arc<str>)> = HashSet::new();
    for e in &loop_fn.body {
      collect_free_locals_in_typed_expr(e, &mut bound, &mut free_set);
    }
    let mut free_vec: Vec<(u16, Arc<str>)> = free_set.into_iter().collect();
    free_vec.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

    let ret_ty = merge_type_evidence(&loop_fn.return_ty, &expr.ty);
    if free_vec.len() + loop_fn.params.len() <= 24
      && !ty_blocks_loop_lift(ret_ty.as_ref())
      && !loop_fn.params.iter().any(|p| ty_blocks_loop_lift(p.ty.as_ref()))
    {
      let mut resolved_caps: Vec<(u16, Arc<str>, Arc<CalcitTypeAnnotation>)> = Vec::with_capacity(free_vec.len());
      let mut all_ok = true;
      for (c_idx, c_sym) in free_vec {
        if let Some(c_ty) = local_env.get(&(c_idx, c_sym.clone())).and_then(|s| s.last()).cloned()
          && !ty_blocks_loop_lift(c_ty.as_ref())
        {
          resolved_caps.push((c_idx, c_sym, c_ty));
        } else {
          all_ok = false;
          break;
        }
      }
      all_ok.then_some((resolved_caps, ret_ty))
    } else {
      None
    }
  } else {
    None
  };

  let Some((resolved_caps, ret_ty)) = can_lift else {
    return;
  };

  let TypedExprKind::CallDynamic { callee, args: orig_args } =
    std::mem::replace(&mut expr.kind, TypedExprKind::Literal(TypedLiteral::Unit))
  else {
    unreachable!();
  };
  let TypedExprKind::Lambda(mut loop_fn) = callee.kind else {
    unreachable!();
  };

  let mut cap_params: Vec<TypedParam> = Vec::with_capacity(resolved_caps.len());
  let mut call_args: Vec<TypedExpr> = Vec::with_capacity(resolved_caps.len() + orig_args.len());
  let mut rename_map: HashMap<(u16, Arc<str>), (u16, Arc<str>)> = HashMap::with_capacity(resolved_caps.len());

  for (k, (orig_idx, orig_sym, cap_ty)) in resolved_caps.into_iter().enumerate() {
    let fresh_idx = (54_000 + k) as u16;
    let fresh_sym: Arc<str> = Arc::from(format!("__loop_cap_{k}_{orig_sym}"));
    rename_map.insert((orig_idx, orig_sym.clone()), (fresh_idx, fresh_sym.clone()));
    cap_params.push(TypedParam {
      sym: fresh_sym,
      idx: fresh_idx,
      ty: cap_ty.clone(),
    });
    call_args.push(TypedExpr {
      ty: cap_ty,
      kind: TypedExprKind::Local {
        sym: orig_sym,
        idx: orig_idx,
      },
      location: None,
    });
  }
  call_args.extend(orig_args);

  if !rename_map.is_empty() {
    let mut shadowed: HashSet<(u16, Arc<str>)> = loop_fn.params.iter().map(|p| (p.idx, p.sym.clone())).collect();
    for e in &mut loop_fn.body {
      rename_captured_locals_in_expr(e, &rename_map, &mut shadowed);
    }
  }
  if !cap_params.is_empty() {
    for e in &mut loop_fn.body {
      prepend_captures_to_direct_recur(e, &cap_params);
    }
  }

  let mut all_params = cap_params;
  all_params.extend(loop_fn.params);
  let all_param_tys: Vec<Arc<CalcitTypeAnnotation>> = all_params.iter().map(|p| p.ty.clone()).collect();
  let fn_schema = make_plain_fn_ty(all_param_tys, None, ret_ty.clone());
  let synth_name = ctx.next_synth_name();

  ctx.lifted_defs.push((
    synth_name.clone(),
    TypedDef {
      ns: ctx.ns.clone(),
      name: synth_name.clone(),
      schema: fn_schema,
      effects: ctx.effects,
      kind: TypedDefKind::Function(TypedFn {
        params: all_params,
        rest_param: None,
        return_ty: ret_ty,
        body: loop_fn.body,
        export_kind: TypedExportKind::Normal,
        is_async: false,
      }),
    },
  ));

  expr.kind = TypedExprKind::CallDirect {
    callee_ns: ctx.ns.clone(),
    callee_def: synth_name,
    args: call_args,
  };
}

type LocalKey = (u16, Arc<str>);

fn rename_captured_locals_in_expr(expr: &mut TypedExpr, rename_map: &HashMap<LocalKey, LocalKey>, shadowed: &mut HashSet<LocalKey>) {
  match &mut expr.kind {
    TypedExprKind::Local { sym, idx } => {
      let key = (*idx, sym.clone());
      if !shadowed.contains(&key)
        && let Some((new_idx, new_sym)) = rename_map.get(&key)
      {
        *idx = *new_idx;
        *sym = new_sym.clone();
      }
    }
    TypedExprKind::Let { binding, init, body } => {
      rename_captured_locals_in_expr(init, rename_map, shadowed);
      let key = (binding.idx, binding.sym.clone());
      let inserted = shadowed.insert(key.clone());
      for e in body {
        rename_captured_locals_in_expr(e, rename_map, shadowed);
      }
      if inserted {
        shadowed.remove(&key);
      }
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      rename_captured_locals_in_expr(scrutinee, rename_map, shadowed);
      for arm in arms {
        let mut added = Vec::new();
        if let TypedMatchPattern::Variant { bindings, .. } = &arm.pattern {
          for b in bindings {
            let key = (b.idx, b.sym.clone());
            if shadowed.insert(key.clone()) {
              added.push(key);
            }
          }
        }
        rename_captured_locals_in_expr(&mut arm.body, rename_map, shadowed);
        for key in added {
          shadowed.remove(&key);
        }
      }
    }
    TypedExprKind::Lambda(inner) => {
      let mut added = Vec::new();
      for p in inner.params.iter().chain(inner.rest_param.iter()) {
        let key = (p.idx, p.sym.clone());
        if shadowed.insert(key.clone()) {
          added.push(key);
        }
      }
      for e in &mut inner.body {
        rename_captured_locals_in_expr(e, rename_map, shadowed);
      }
      for key in added {
        shadowed.remove(&key);
      }
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      rename_captured_locals_in_expr(cond, rename_map, shadowed);
      rename_captured_locals_in_expr(then_branch, rename_map, shadowed);
      rename_captured_locals_in_expr(else_branch, rename_map, shadowed);
    }
    TypedExprKind::Do(xs)
    | TypedExprKind::Recur(xs)
    | TypedExprKind::CallProc { args: xs, .. }
    | TypedExprKind::CallDirect { args: xs, .. }
    | TypedExprKind::ListLiteral { elements: xs, .. }
    | TypedExprKind::SetLiteral { elements: xs, .. }
    | TypedExprKind::TupleLiteral { elements: xs }
    | TypedExprKind::EnumConstruct { payloads: xs, .. } => {
      for x in xs {
        rename_captured_locals_in_expr(x, rename_map, shadowed);
      }
    }
    TypedExprKind::CallDynamic { callee, args } => {
      rename_captured_locals_in_expr(callee, rename_map, shadowed);
      for a in args {
        rename_captured_locals_in_expr(a, rename_map, shadowed);
      }
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      rename_captured_locals_in_expr(receiver, rename_map, shadowed);
      for a in args {
        rename_captured_locals_in_expr(a, rename_map, shadowed);
      }
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      rename_captured_locals_in_expr(trait_ref, rename_map, shadowed);
      rename_captured_locals_in_expr(receiver, rename_map, shadowed);
      for a in args {
        rename_captured_locals_in_expr(a, rename_map, shadowed);
      }
    }
    TypedExprKind::StructConstruct { fields, .. } => {
      for (_, v) in fields {
        rename_captured_locals_in_expr(v, rename_map, shadowed);
      }
    }
    TypedExprKind::StructFieldGet { target, .. }
    | TypedExprKind::TupleNth { tuple: target, .. }
    | TypedExprKind::DynBox { value: target, .. }
    | TypedExprKind::AnyBox { value: target, .. }
    | TypedExprKind::AnyDowncast { boxed: target, .. } => {
      rename_captured_locals_in_expr(target, rename_map, shadowed);
    }
    TypedExprKind::StructFieldUpdate { target, updates } => {
      rename_captured_locals_in_expr(target, rename_map, shadowed);
      for u in updates {
        rename_captured_locals_in_expr(&mut u.value, rename_map, shadowed);
      }
    }
    TypedExprKind::MapLiteral { entries, .. } => {
      for (k, v) in entries {
        rename_captured_locals_in_expr(k, rename_map, shadowed);
        rename_captured_locals_in_expr(v, rename_map, shadowed);
      }
    }
    TypedExprKind::ResetRef { target, value } => {
      rename_captured_locals_in_expr(target, rename_map, shadowed);
      rename_captured_locals_in_expr(value, rename_map, shadowed);
    }
    TypedExprKind::Literal(_)
    | TypedExprKind::GlobalRef { .. }
    | TypedExprKind::TypeValue(_)
    | TypedExprKind::Opaque(_)
    | TypedExprKind::JsHostBoundary(_) => {}
  }
}

fn prepend_captures_to_direct_recur(expr: &mut TypedExpr, cap_params: &[TypedParam]) {
  match &mut expr.kind {
    TypedExprKind::Recur(args) => {
      let mut extended = Vec::with_capacity(cap_params.len() + args.len());
      for cp in cap_params {
        extended.push(TypedExpr {
          ty: cp.ty.clone(),
          kind: TypedExprKind::Local {
            sym: cp.sym.clone(),
            idx: cp.idx,
          },
          location: None,
        });
      }
      for a in args.iter_mut() {
        prepend_captures_to_direct_recur(a, cap_params);
      }
      extended.append(args);
      *args = extended;
    }
    // Do NOT cross into nested `Lambda`s: their `Recur` targets the inner lambda.
    TypedExprKind::Lambda(_)
    | TypedExprKind::Literal(_)
    | TypedExprKind::Local { .. }
    | TypedExprKind::GlobalRef { .. }
    | TypedExprKind::TypeValue(_)
    | TypedExprKind::Opaque(_)
    | TypedExprKind::JsHostBoundary(_) => {}
    TypedExprKind::Let { init, body, .. } => {
      prepend_captures_to_direct_recur(init, cap_params);
      for e in body {
        prepend_captures_to_direct_recur(e, cap_params);
      }
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      prepend_captures_to_direct_recur(cond, cap_params);
      prepend_captures_to_direct_recur(then_branch, cap_params);
      prepend_captures_to_direct_recur(else_branch, cap_params);
    }
    TypedExprKind::Do(xs)
    | TypedExprKind::CallProc { args: xs, .. }
    | TypedExprKind::CallDirect { args: xs, .. }
    | TypedExprKind::ListLiteral { elements: xs, .. }
    | TypedExprKind::SetLiteral { elements: xs, .. }
    | TypedExprKind::TupleLiteral { elements: xs }
    | TypedExprKind::EnumConstruct { payloads: xs, .. } => {
      for x in xs {
        prepend_captures_to_direct_recur(x, cap_params);
      }
    }
    TypedExprKind::CallDynamic { callee, args } => {
      prepend_captures_to_direct_recur(callee, cap_params);
      for a in args {
        prepend_captures_to_direct_recur(a, cap_params);
      }
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      prepend_captures_to_direct_recur(receiver, cap_params);
      for a in args {
        prepend_captures_to_direct_recur(a, cap_params);
      }
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      prepend_captures_to_direct_recur(trait_ref, cap_params);
      prepend_captures_to_direct_recur(receiver, cap_params);
      for a in args {
        prepend_captures_to_direct_recur(a, cap_params);
      }
    }
    TypedExprKind::StructConstruct { fields, .. } => {
      for (_, v) in fields {
        prepend_captures_to_direct_recur(v, cap_params);
      }
    }
    TypedExprKind::StructFieldGet { target, .. }
    | TypedExprKind::TupleNth { tuple: target, .. }
    | TypedExprKind::DynBox { value: target, .. }
    | TypedExprKind::AnyBox { value: target, .. }
    | TypedExprKind::AnyDowncast { boxed: target, .. } => {
      prepend_captures_to_direct_recur(target, cap_params);
    }
    TypedExprKind::StructFieldUpdate { target, updates } => {
      prepend_captures_to_direct_recur(target, cap_params);
      for u in updates {
        prepend_captures_to_direct_recur(&mut u.value, cap_params);
      }
    }
    TypedExprKind::MapLiteral { entries, .. } => {
      for (k, v) in entries {
        prepend_captures_to_direct_recur(k, cap_params);
        prepend_captures_to_direct_recur(v, cap_params);
      }
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      prepend_captures_to_direct_recur(scrutinee, cap_params);
      for arm in arms {
        prepend_captures_to_direct_recur(&mut arm.body, cap_params);
      }
    }
    TypedExprKind::ResetRef { target, value } => {
      prepend_captures_to_direct_recur(target, cap_params);
      prepend_captures_to_direct_recur(value, cap_params);
    }
  }
}
