//! Higher-order function lambda parameter specialization and core eta-expansion.

use super::*;

pub(in crate::perceus_codegen) fn specialize_hof_lambda_params_in_program(program: &mut TypedProgram) {
  let mut fn_param_sigs: FnParamSigMap = HashMap::new();
  for (ns, module) in &program.modules {
    for (def_name, def) in &module.defs {
      if let TypedDefKind::Function(tf) = &def.kind {
        fn_param_sigs.insert((ns.clone(), def_name.clone()), tf.params.iter().map(|p| p.ty.clone()).collect());
      }
    }
  }
  for module in program.modules.values_mut() {
    for def in module.defs.values_mut() {
      match &mut def.kind {
        TypedDefKind::Function(tf) => {
          let mut local_env: HashMap<(u16, Arc<str>), Vec<Arc<CalcitTypeAnnotation>>> = HashMap::new();
          for p in &tf.params {
            local_env.entry((p.idx, p.sym.clone())).or_default().push(p.ty.clone());
          }
          for e in &mut tf.body {
            specialize_hof_lambdas_in_expr(e, &fn_param_sigs, &mut local_env);
          }
        }
        TypedDefKind::GlobalRef { init, .. } => {
          let mut local_env = HashMap::new();
          specialize_hof_lambdas_in_expr(init, &fn_param_sigs, &mut local_env);
        }
        TypedDefKind::Const(init) => {
          let mut local_env = HashMap::new();
          specialize_hof_lambdas_in_expr(init, &fn_param_sigs, &mut local_env);
        }
        TypedDefKind::ImplDef(impl_def) => {
          for (_, m_expr) in &mut impl_def.methods {
            let mut local_env = HashMap::new();
            specialize_hof_lambdas_in_expr(m_expr, &fn_param_sigs, &mut local_env);
          }
        }
        _ => {}
      }
    }
  }
  eta_expand_core_fn_global_refs_in_program(program);
}

/// Derive whether a `calcit.core` `GlobalRef` is eligible for fixed-arity eta-expansion
/// directly from `TypedFn` / `CalcitFn` / `CalcitFnTypeAnnotation` metadata instead of a
/// hardcoded exclusion list.
pub(in crate::perceus_codegen) fn is_core_def_eta_expandable(
  def_name: &str,
  expr_sig: &calcit_core::calcit::CalcitFnTypeAnnotation,
  core_non_fixed_defs: &HashSet<Arc<str>>,
) -> bool {
  if def_name.starts_with("$eta$") {
    return false;
  }
  if expr_sig.fn_kind != calcit_core::calcit::SchemaKind::Fn || expr_sig.rest_type.is_some() || !expr_sig.cases.is_empty() {
    return false;
  }
  if core_non_fixed_defs.contains(def_name) {
    return false;
  }
  let is_concrete_sig = expr_sig.generics.is_empty()
    && !expr_sig.arg_types.iter().any(|t| t.contains_type_var())
    && !expr_sig.return_type.contains_type_var();
  if let Some(runtime_val) = calcit_core::program::lookup_runtime_ready("calcit.core", def_name) {
    match runtime_val {
      calcit_core::calcit::Calcit::Fn { info, .. } => {
        if info.call_shape.has_rest() {
          return false;
        }
        if !is_concrete_sig && info.call_shape.trailing_optionals() > 0 && info.call_shape.param_len() > 1 {
          return false;
        }
      }
      calcit_core::calcit::Calcit::Proc(_) => {}
      _ => return false,
    }
  }
  let canonical_schema = calcit_core::program::lookup_def_schema("calcit.core", def_name);
  if !matches!(canonical_schema.as_ref(), CalcitTypeAnnotation::Dynamic) {
    let Some(canon_sig) = canonical_schema.resolve_to_fn() else {
      return false;
    };
    if canon_sig.fn_kind != calcit_core::calcit::SchemaKind::Fn || canon_sig.rest_type.is_some() {
      return false;
    }
    if !is_concrete_sig && canon_sig.arg_types.len() > 1 && canon_sig.arg_types.last().is_some_and(|t| t.is_option_type()) {
      return false;
    }
    if canon_sig.open_reason.0 == Some(calcit_core::calcit::FnOpenReason::Intrinsic)
      && expr_sig
        .arg_types
        .iter()
        .any(|t| matches!(t.as_ref(), CalcitTypeAnnotation::Dynamic))
    {
      return false;
    }
  }
  true
}

pub(in crate::perceus_codegen) fn eta_expand_core_fn_global_refs_in_program(program: &mut TypedProgram) {
  let mut poly_templates: HashSet<(Arc<str>, Arc<str>)> = HashSet::new();
  let mut core_non_fixed_defs: HashSet<Arc<str>> = HashSet::new();
  for (ns, module) in &program.modules {
    for (def_name, def) in &module.defs {
      if let TypedDefKind::Function(tf) = &def.kind {
        if is_polymorphic_template_def(def, tf) {
          poly_templates.insert((ns.clone(), def_name.clone()));
        }
        if ns.as_ref() == "calcit.core" && tf.rest_param.is_some() {
          core_non_fixed_defs.insert(def_name.clone());
        }
      } else if ns.as_ref() == "calcit.core" {
        core_non_fixed_defs.insert(def_name.clone());
      }
    }
  }
  let mut synth_defs: BTreeMap<Arc<str>, calcit_core::typed_ir::TypedDef> = BTreeMap::new();
  for module in program.modules.values_mut() {
    for def in module.defs.values_mut() {
      match &mut def.kind {
        TypedDefKind::Function(tf) => {
          for e in &mut tf.body {
            eta_expand_core_fn_global_refs_in_expr(e, &poly_templates, &core_non_fixed_defs, &mut synth_defs);
          }
        }
        TypedDefKind::GlobalRef { init, .. } => {
          eta_expand_core_fn_global_refs_in_expr(init, &poly_templates, &core_non_fixed_defs, &mut synth_defs)
        }
        TypedDefKind::Const(init) => {
          eta_expand_core_fn_global_refs_in_expr(init, &poly_templates, &core_non_fixed_defs, &mut synth_defs)
        }
        TypedDefKind::ImplDef(impl_def) => {
          for (_, m_expr) in &mut impl_def.methods {
            eta_expand_core_fn_global_refs_in_expr(m_expr, &poly_templates, &core_non_fixed_defs, &mut synth_defs);
          }
        }
        _ => {}
      }
    }
  }
  if !synth_defs.is_empty() {
    let core_ns: Arc<str> = Arc::from("calcit.core");
    let core_mod = program
      .modules
      .entry(core_ns.clone())
      .or_insert_with(|| calcit_core::typed_ir::TypedModule {
        namespace: core_ns,
        defs: BTreeMap::new(),
      });
    for (name, def) in synth_defs {
      core_mod.defs.entry(name).or_insert(def);
    }
  }
}

pub(in crate::perceus_codegen) fn eta_expand_core_fn_global_refs_in_expr(
  expr: &mut TypedExpr,
  poly_templates: &HashSet<(Arc<str>, Arc<str>)>,
  core_non_fixed_defs: &HashSet<Arc<str>>,
  synth_defs: &mut BTreeMap<Arc<str>, calcit_core::typed_ir::TypedDef>,
) {
  match &mut expr.kind {
    TypedExprKind::GlobalRef { ns, def, .. } => {
      let is_poly_template_target = poly_templates.contains(&(ns.clone(), def.clone()));
      if !matches!(
        expr.ty.as_ref(),
        CalcitTypeAnnotation::EnumDef(_) | CalcitTypeAnnotation::StructDef(_)
      ) && let Some(sig) = expr.ty.resolve_to_fn()
        && sig.rest_type.is_none()
      {
        let is_core_eta_target = ns.as_ref() == "calcit.core" && is_core_def_eta_expandable(def.as_ref(), &sig, core_non_fixed_defs);
        if !is_core_eta_target && !is_poly_template_target {
          return;
        }
        let is_concrete_sig =
          sig.generics.is_empty() && !sig.arg_types.iter().any(|t| t.contains_type_var()) && !sig.return_type.contains_type_var();
        if is_poly_template_target && !is_concrete_sig {
          return;
        }
        let callee_ns = ns.clone();
        let callee_def = def.clone();
        let params: Vec<calcit_core::typed_ir::TypedParam> = sig
          .arg_types
          .iter()
          .enumerate()
          .map(|(i, ty)| calcit_core::typed_ir::TypedParam {
            sym: Arc::from(format!("__eta_p{i}")),
            idx: (59_000 + i) as u16,
            ty: ty.clone(),
          })
          .collect();
        let call_args: Vec<TypedExpr> = params
          .iter()
          .map(|p| TypedExpr {
            ty: p.ty.clone(),
            kind: TypedExprKind::Local {
              sym: p.sym.clone(),
              idx: p.idx,
            },
            location: None,
          })
          .collect();
        let eta_fn = TypedFn {
          params,
          rest_param: None,
          return_ty: sig.return_type.clone(),
          body: vec![TypedExpr {
            ty: sig.return_type.clone(),
            kind: TypedExprKind::CallDirect {
              callee_ns: callee_ns.clone(),
              callee_def: callee_def.clone(),
              args: call_args,
            },
            location: None,
          }],
          export_kind: TypedExportKind::Normal,
          is_async: false,
        };
        if is_core_eta_target && is_concrete_sig {
          let sanitize = |s: &str| -> String { s.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect() };
          let sig_suffix: Vec<String> = sig.arg_types.iter().map(|t| sanitize(&t.to_string())).collect();
          let ret_suffix = sanitize(&sig.return_type.to_string());
          let synth_name: Arc<str> = Arc::from(format!("$eta${callee_def}${}_{ret_suffix}", sig_suffix.join("_")));
          synth_defs
            .entry(synth_name.clone())
            .or_insert_with(|| calcit_core::typed_ir::TypedDef {
              ns: callee_ns.clone(),
              name: synth_name.clone(),
              kind: TypedDefKind::Function(eta_fn),
              schema: expr.ty.clone(),
              effects: Default::default(),
            });
          expr.kind = TypedExprKind::GlobalRef {
            ns: callee_ns,
            def: synth_name,
            def_id: None,
          };
        } else {
          expr.kind = TypedExprKind::Lambda(eta_fn);
        }
      }
    }
    TypedExprKind::Let { init, body, .. } => {
      eta_expand_core_fn_global_refs_in_expr(init, poly_templates, core_non_fixed_defs, synth_defs);
      for e in body {
        eta_expand_core_fn_global_refs_in_expr(e, poly_templates, core_non_fixed_defs, synth_defs);
      }
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      eta_expand_core_fn_global_refs_in_expr(cond, poly_templates, core_non_fixed_defs, synth_defs);
      eta_expand_core_fn_global_refs_in_expr(then_branch, poly_templates, core_non_fixed_defs, synth_defs);
      eta_expand_core_fn_global_refs_in_expr(else_branch, poly_templates, core_non_fixed_defs, synth_defs);
    }
    TypedExprKind::Do(xs)
    | TypedExprKind::Recur(xs)
    | TypedExprKind::ListLiteral { elements: xs, .. }
    | TypedExprKind::SetLiteral { elements: xs, .. }
    | TypedExprKind::TupleLiteral { elements: xs }
    | TypedExprKind::CallProc { args: xs, .. }
    | TypedExprKind::EnumConstruct { payloads: xs, .. } => {
      for x in xs {
        eta_expand_core_fn_global_refs_in_expr(x, poly_templates, core_non_fixed_defs, synth_defs);
      }
    }
    TypedExprKind::CallDirect { args, .. } => {
      for a in args {
        eta_expand_core_fn_global_refs_in_expr(a, poly_templates, core_non_fixed_defs, synth_defs);
      }
    }
    TypedExprKind::CallDynamic { callee, args } => {
      eta_expand_core_fn_global_refs_in_expr(callee, poly_templates, core_non_fixed_defs, synth_defs);
      for a in args {
        eta_expand_core_fn_global_refs_in_expr(a, poly_templates, core_non_fixed_defs, synth_defs);
      }
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      eta_expand_core_fn_global_refs_in_expr(receiver, poly_templates, core_non_fixed_defs, synth_defs);
      for a in args {
        eta_expand_core_fn_global_refs_in_expr(a, poly_templates, core_non_fixed_defs, synth_defs);
      }
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      eta_expand_core_fn_global_refs_in_expr(trait_ref, poly_templates, core_non_fixed_defs, synth_defs);
      eta_expand_core_fn_global_refs_in_expr(receiver, poly_templates, core_non_fixed_defs, synth_defs);
      for a in args {
        eta_expand_core_fn_global_refs_in_expr(a, poly_templates, core_non_fixed_defs, synth_defs);
      }
    }
    TypedExprKind::StructConstruct { fields, .. } => {
      for (_, v) in fields {
        eta_expand_core_fn_global_refs_in_expr(v, poly_templates, core_non_fixed_defs, synth_defs);
      }
    }
    TypedExprKind::StructFieldGet { target, .. }
    | TypedExprKind::TupleNth { tuple: target, .. }
    | TypedExprKind::DynBox { value: target, .. }
    | TypedExprKind::AnyBox { value: target, .. }
    | TypedExprKind::AnyDowncast { boxed: target, .. } => {
      eta_expand_core_fn_global_refs_in_expr(target, poly_templates, core_non_fixed_defs, synth_defs);
    }
    TypedExprKind::StructFieldUpdate { target, updates } => {
      eta_expand_core_fn_global_refs_in_expr(target, poly_templates, core_non_fixed_defs, synth_defs);
      for u in updates {
        eta_expand_core_fn_global_refs_in_expr(&mut u.value, poly_templates, core_non_fixed_defs, synth_defs);
      }
    }
    TypedExprKind::MapLiteral { entries, .. } => {
      for (k, v) in entries {
        eta_expand_core_fn_global_refs_in_expr(k, poly_templates, core_non_fixed_defs, synth_defs);
        eta_expand_core_fn_global_refs_in_expr(v, poly_templates, core_non_fixed_defs, synth_defs);
      }
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      eta_expand_core_fn_global_refs_in_expr(scrutinee, poly_templates, core_non_fixed_defs, synth_defs);
      for arm in arms {
        eta_expand_core_fn_global_refs_in_expr(&mut arm.body, poly_templates, core_non_fixed_defs, synth_defs);
      }
    }
    TypedExprKind::Lambda(f) => {
      for e in &mut f.body {
        eta_expand_core_fn_global_refs_in_expr(e, poly_templates, core_non_fixed_defs, synth_defs);
      }
    }
    TypedExprKind::ResetRef { target, value } => {
      eta_expand_core_fn_global_refs_in_expr(target, poly_templates, core_non_fixed_defs, synth_defs);
      eta_expand_core_fn_global_refs_in_expr(value, poly_templates, core_non_fixed_defs, synth_defs);
    }
    _ => {}
  }
}

pub(in crate::perceus_codegen) fn specialize_lambda_with_arg_types(
  lambda_expr: &mut TypedExpr,
  expected_args: &[Arc<CalcitTypeAnnotation>],
  fn_param_sigs: &FnParamSigMap,
  outer_env: &mut TypedLocalEnv,
) {
  if let TypedExprKind::GlobalRef { ns, def, .. } = &lambda_expr.kind
    && ns.as_ref() == "calcit.core"
    && !matches!(def.as_ref(), "do" | "Result" | "Option" | "None")
    && !expected_args.is_empty()
    && expected_args.iter().all(|t| {
      !matches!(t.as_ref(), CalcitTypeAnnotation::Never | CalcitTypeAnnotation::Dynamic) && !ty_has_poly_or_any_enum(t.as_ref())
    })
  {
    let ret_ty = lambda_expr
      .ty
      .resolve_to_fn()
      .map(|s| s.return_type.clone())
      .filter(|r| {
        !matches!(r.as_ref(), CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::Never) && !ty_has_poly_or_any_enum(r.as_ref())
      })
      .unwrap_or_else(|| expected_args[0].clone());
    let callee_ns = ns.clone();
    let callee_def = def.clone();
    let params: Vec<TypedParam> = expected_args
      .iter()
      .enumerate()
      .map(|(i, ty)| TypedParam {
        sym: Arc::from(format!("__hof_p{i}")),
        idx: (58_000 + i) as u16,
        ty: ty.clone(),
      })
      .collect();
    let call_args: Vec<TypedExpr> = params
      .iter()
      .map(|p| TypedExpr {
        ty: p.ty.clone(),
        kind: TypedExprKind::Local {
          sym: p.sym.clone(),
          idx: p.idx,
        },
        location: None,
      })
      .collect();
    lambda_expr.ty = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
      generics: Arc::new(Vec::new()),
      where_bounds: Arc::new(Vec::new()),
      arg_types: expected_args.to_vec(),
      return_type: ret_ty.clone(),
      fn_kind: calcit_core::calcit::SchemaKind::Fn,
      rest_type: None,
      features: Arc::new(HashSet::new()),
      runtime_arity: None,
      cases: Arc::new(Vec::new()),
      open_reason: Default::default(),
      guard: None,
    })));
    lambda_expr.kind = TypedExprKind::Lambda(TypedFn {
      params,
      rest_param: None,
      return_ty: ret_ty.clone(),
      body: vec![TypedExpr {
        ty: ret_ty,
        kind: TypedExprKind::CallDirect {
          callee_ns,
          callee_def,
          args: call_args,
        },
        location: None,
      }],
      export_kind: TypedExportKind::Normal,
      is_async: false,
    });
    return;
  }
  let TypedExprKind::Lambda(func) = &mut lambda_expr.kind else {
    return;
  };
  let mut inner_env = outer_env.clone();
  for (i, param) in func.params.iter_mut().enumerate() {
    if let Some(exp_ty) = expected_args.get(i) {
      param.ty = merge_type_evidence(&param.ty, exp_ty);
    }
    inner_env.entry((param.idx, param.sym.clone())).or_default().push(param.ty.clone());
  }
  let empty_bindings = HashMap::new();
  for e in &mut func.body {
    substitute_types_in_expr_simple(e, &empty_bindings, &mut inner_env);
    specialize_hof_lambdas_in_expr(e, fn_param_sigs, &mut inner_env);
  }
  if let Some(tail) = func.body.last() {
    func.return_ty = merge_type_evidence(&func.return_ty, &tail.ty);
  }
  lambda_expr.ty = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
    generics: Arc::new(Vec::new()),
    where_bounds: Arc::new(Vec::new()),
    arg_types: func.params.iter().map(|p| p.ty.clone()).collect(),
    return_type: func.return_ty.clone(),
    fn_kind: calcit_core::calcit::SchemaKind::Fn,
    rest_type: None,
    features: Arc::new(HashSet::new()),
    runtime_arity: None,
    cases: Arc::new(Vec::new()),
    open_reason: Default::default(),
    guard: None,
  })));
}

pub(in crate::perceus_codegen) fn substitute_types_in_expr_simple(
  expr: &mut TypedExpr,
  bindings: &HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>,
  local_env: &mut HashMap<(u16, Arc<str>), Vec<Arc<CalcitTypeAnnotation>>>,
) {
  if !bindings.is_empty() {
    expr.ty = expr.ty.substitute_type_vars(bindings);
  }
  match &mut expr.kind {
    TypedExprKind::Local { sym, idx } => {
      if let Some(concrete) = local_env.get(&(*idx, sym.clone())).and_then(|s| s.last()) {
        expr.ty = merge_type_evidence(&expr.ty, concrete);
      }
    }
    TypedExprKind::Let { binding, init, body } => {
      substitute_types_in_expr_simple(init, bindings, local_env);
      binding.ty = merge_type_evidence(&binding.ty, &init.ty);
      let key = (binding.idx, binding.sym.clone());
      local_env.entry(key.clone()).or_default().push(binding.ty.clone());
      for e in body.iter_mut() {
        substitute_types_in_expr_simple(e, bindings, local_env);
      }
      if let Some(tail) = body.last() {
        expr.ty = merge_type_evidence(&expr.ty, &tail.ty);
      }
      pop_scoped_env(local_env, &key);
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      substitute_types_in_expr_simple(cond, bindings, local_env);
      substitute_types_in_expr_simple(then_branch, bindings, local_env);
      substitute_types_in_expr_simple(else_branch, bindings, local_env);
      expr.ty = merge_type_evidence(&expr.ty, &merge_type_evidence(&then_branch.ty, &else_branch.ty));
    }
    TypedExprKind::Do(items) => {
      for it in items.iter_mut() {
        substitute_types_in_expr_simple(it, bindings, local_env);
      }
      if let Some(tail) = items.last() {
        expr.ty = merge_type_evidence(&expr.ty, &tail.ty);
      }
    }
    TypedExprKind::CallProc { args, .. }
    | TypedExprKind::EnumConstruct { payloads: args, .. }
    | TypedExprKind::ListLiteral { elements: args, .. }
    | TypedExprKind::SetLiteral { elements: args, .. }
    | TypedExprKind::TupleLiteral { elements: args } => {
      for a in args {
        substitute_types_in_expr_simple(a, bindings, local_env);
      }
    }
    TypedExprKind::CallDirect { args, .. } => {
      for a in args {
        substitute_types_in_expr_simple(a, bindings, local_env);
      }
    }
    TypedExprKind::CallMethod { receiver, args, .. } | TypedExprKind::CallDynamic { callee: receiver, args } => {
      substitute_types_in_expr_simple(receiver, bindings, local_env);
      for a in args {
        substitute_types_in_expr_simple(a, bindings, local_env);
      }
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      substitute_types_in_expr_simple(trait_ref, bindings, local_env);
      substitute_types_in_expr_simple(receiver, bindings, local_env);
      for a in args {
        substitute_types_in_expr_simple(a, bindings, local_env);
      }
    }
    TypedExprKind::MapLiteral { entries, .. } => {
      for (k, v) in entries {
        substitute_types_in_expr_simple(k, bindings, local_env);
        substitute_types_in_expr_simple(v, bindings, local_env);
      }
    }
    TypedExprKind::StructConstruct { fields, .. } => {
      for (_, v) in fields {
        substitute_types_in_expr_simple(v, bindings, local_env);
      }
    }
    TypedExprKind::StructFieldGet { target, .. }
    | TypedExprKind::TupleNth { tuple: target, .. }
    | TypedExprKind::DynBox { value: target, .. }
    | TypedExprKind::AnyBox { value: target, .. }
    | TypedExprKind::AnyDowncast { boxed: target, .. } => {
      substitute_types_in_expr_simple(target, bindings, local_env);
    }
    TypedExprKind::StructFieldUpdate { target, updates } => {
      substitute_types_in_expr_simple(target, bindings, local_env);
      for u in updates {
        substitute_types_in_expr_simple(&mut u.value, bindings, local_env);
      }
    }
    TypedExprKind::ResetRef { target, value } => {
      substitute_types_in_expr_simple(target, bindings, local_env);
      substitute_types_in_expr_simple(value, bindings, local_env);
    }
    TypedExprKind::Recur(args) => {
      for a in args {
        substitute_types_in_expr_simple(a, bindings, local_env);
      }
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      substitute_types_in_expr_simple(scrutinee, bindings, local_env);
      for arm in arms {
        substitute_types_in_expr_simple(&mut arm.body, bindings, local_env);
      }
    }
    TypedExprKind::Lambda(_)
    | TypedExprKind::Literal(_)
    | TypedExprKind::GlobalRef { .. }
    | TypedExprKind::TypeValue(_)
    | TypedExprKind::Opaque(_)
    | TypedExprKind::JsHostBoundary(_) => {}
  }
}

pub(in crate::perceus_codegen) fn specialize_hof_lambdas_in_expr(
  expr: &mut TypedExpr,
  fn_param_sigs: &FnParamSigMap,
  local_env: &mut TypedLocalEnv,
) {
  match &mut expr.kind {
    TypedExprKind::Local { sym, idx } => {
      if let Some(concrete) = local_env.get(&(*idx, sym.clone())).and_then(|s| s.last()) {
        expr.ty = merge_type_evidence(&expr.ty, concrete);
      }
    }
    TypedExprKind::Let { binding, init, body } => {
      specialize_hof_lambdas_in_expr(init, fn_param_sigs, local_env);
      binding.ty = merge_type_evidence(&binding.ty, &init.ty);
      let key = (binding.idx, binding.sym.clone());
      local_env.entry(key.clone()).or_default().push(binding.ty.clone());
      for e in body.iter_mut() {
        specialize_hof_lambdas_in_expr(e, fn_param_sigs, local_env);
      }
      pop_scoped_env(local_env, &key);
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      specialize_hof_lambdas_in_expr(cond, fn_param_sigs, local_env);
      specialize_hof_lambdas_in_expr(then_branch, fn_param_sigs, local_env);
      specialize_hof_lambdas_in_expr(else_branch, fn_param_sigs, local_env);
    }
    TypedExprKind::Do(items)
    | TypedExprKind::ListLiteral { elements: items, .. }
    | TypedExprKind::SetLiteral { elements: items, .. }
    | TypedExprKind::TupleLiteral { elements: items }
    | TypedExprKind::EnumConstruct { payloads: items, .. } => {
      for it in items {
        specialize_hof_lambdas_in_expr(it, fn_param_sigs, local_env);
      }
    }
    TypedExprKind::MapLiteral { entries, .. } => {
      for (k, v) in entries {
        specialize_hof_lambdas_in_expr(k, fn_param_sigs, local_env);
        specialize_hof_lambdas_in_expr(v, fn_param_sigs, local_env);
      }
    }
    TypedExprKind::StructConstruct { fields, .. } => {
      for (_, v) in fields {
        specialize_hof_lambdas_in_expr(v, fn_param_sigs, local_env);
      }
    }
    TypedExprKind::StructFieldGet { target, .. }
    | TypedExprKind::TupleNth { tuple: target, .. }
    | TypedExprKind::DynBox { value: target, .. }
    | TypedExprKind::AnyBox { value: target, .. }
    | TypedExprKind::AnyDowncast { boxed: target, .. } => {
      specialize_hof_lambdas_in_expr(target, fn_param_sigs, local_env);
    }
    TypedExprKind::StructFieldUpdate { target, updates } => {
      specialize_hof_lambdas_in_expr(target, fn_param_sigs, local_env);
      for u in updates {
        specialize_hof_lambdas_in_expr(&mut u.value, fn_param_sigs, local_env);
      }
    }
    TypedExprKind::ResetRef { target, value } => {
      specialize_hof_lambdas_in_expr(target, fn_param_sigs, local_env);
      specialize_hof_lambdas_in_expr(value, fn_param_sigs, local_env);
    }
    TypedExprKind::Recur(args) => {
      for a in args {
        specialize_hof_lambdas_in_expr(a, fn_param_sigs, local_env);
      }
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      specialize_hof_lambdas_in_expr(scrutinee, fn_param_sigs, local_env);
      for arm in arms {
        let mut bound_keys = Vec::new();
        if let TypedMatchPattern::Variant { bindings, .. } = &arm.pattern {
          for b in bindings {
            let key = (b.idx, b.sym.clone());
            local_env.entry(key.clone()).or_default().push(b.ty.clone());
            bound_keys.push(key);
          }
        }
        specialize_hof_lambdas_in_expr(&mut arm.body, fn_param_sigs, local_env);
        for key in bound_keys {
          if let Some(s) = local_env.get_mut(&key) {
            s.pop();
          }
        }
      }
    }
    TypedExprKind::Lambda(func) => {
      let mut inner_env = local_env.clone();
      for p in &func.params {
        inner_env.entry((p.idx, p.sym.clone())).or_default().push(p.ty.clone());
      }
      for e in &mut func.body {
        specialize_hof_lambdas_in_expr(e, fn_param_sigs, &mut inner_env);
      }
    }
    TypedExprKind::CallProc { proc, args } => {
      for a in args.iter_mut() {
        specialize_hof_lambdas_in_expr(a, fn_param_sigs, local_env);
      }
      match proc {
        CalcitProc::Foldl | CalcitProc::NativeListFoldl if args.len() == 3 => {
          if let Some(et) = extract_list_elem_type(args[0].ty.as_ref()).or_else(|| extract_set_elem_type(args[0].ty.as_ref())) {
            let init_ty = args[1].ty.clone();
            specialize_lambda_with_arg_types(&mut args[2], &[init_ty, et], fn_param_sigs, local_env);
          }
        }
        CalcitProc::NativeListFoldlShortcut if args.len() == 4 => {
          if let Some(et) = extract_list_elem_type(args[0].ty.as_ref()).or_else(|| extract_set_elem_type(args[0].ty.as_ref())) {
            let init_ty = args[1].ty.clone();
            specialize_lambda_with_arg_types(&mut args[3], &[init_ty, et], fn_param_sigs, local_env);
          } else if let Some((kt, vt)) = extract_map_kv_types(args[0].ty.as_ref()) {
            let init_ty = args[1].ty.clone();
            let pair_ty = Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![kt, vt])));
            specialize_lambda_with_arg_types(&mut args[3], &[init_ty, pair_ty], fn_param_sigs, local_env);
          }
        }
        CalcitProc::NativeMapFoldKv if args.len() == 3 => {
          if let Some((kt, vt)) = extract_map_kv_types(args[0].ty.as_ref()) {
            let init_ty = args[1].ty.clone();
            specialize_lambda_with_arg_types(&mut args[2], &[init_ty, kt, vt], fn_param_sigs, local_env);
          }
        }
        CalcitProc::Sort | CalcitProc::NativeListSort if args.len() == 2 => {
          if let Some(et) = extract_list_elem_type(args[0].ty.as_ref()) {
            specialize_lambda_with_arg_types(&mut args[1], &[et.clone(), et], fn_param_sigs, local_env);
          }
        }
        _ => {}
      }
    }
    TypedExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } => {
      for a in args.iter_mut() {
        specialize_hof_lambdas_in_expr(a, fn_param_sigs, local_env);
      }
      if let Some(param_tys) = fn_param_sigs.get(&(callee_ns.clone(), callee_def.clone())) {
        for (arg, p_ty) in args.iter_mut().zip(param_tys.iter()) {
          if let Some(sig) = p_ty.resolve_to_fn() {
            specialize_lambda_with_arg_types(arg, &sig.arg_types, fn_param_sigs, local_env);
          }
        }
      } else if callee_ns.as_ref() == "calcit.core" {
        match callee_def.as_ref() {
          "filter" | "&list:filter" | "map" | "&list:map" | "mapcat" | "flat-map" | "each" | "find" | "find-index" | "every?"
          | "any?"
            if args.len() == 2 =>
          {
            if let Some(et) = extract_list_elem_type(args[0].ty.as_ref()).or_else(|| extract_set_elem_type(args[0].ty.as_ref())) {
              specialize_lambda_with_arg_types(&mut args[1], &[et], fn_param_sigs, local_env);
            } else if let Some((kt, vt)) = extract_map_kv_types(args[0].ty.as_ref()) {
              let pair_ty = Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![kt, vt])));
              specialize_lambda_with_arg_types(&mut args[1], &[pair_ty], fn_param_sigs, local_env);
            }
          }
          "map-indexed" if args.len() == 2 => {
            if let Some(et) = extract_list_elem_type(args[0].ty.as_ref()) {
              specialize_lambda_with_arg_types(
                &mut args[1],
                &[Arc::new(CalcitTypeAnnotation::Number), et],
                fn_param_sigs,
                local_env,
              );
            }
          }
          "foldl" | "reduce" if args.len() == 3 => {
            if let Some(et) = extract_list_elem_type(args[0].ty.as_ref()) {
              let init_ty = args[1].ty.clone();
              specialize_lambda_with_arg_types(&mut args[2], &[init_ty, et], fn_param_sigs, local_env);
            }
          }
          "sort" if args.len() == 2 => {
            if let Some(et) = extract_list_elem_type(args[0].ty.as_ref()) {
              specialize_lambda_with_arg_types(&mut args[1], &[et.clone(), et], fn_param_sigs, local_env);
            }
          }
          "sort-by" | "&list:sort-by" if args.len() == 2 => {
            if let Some(et) = extract_list_elem_type(args[0].ty.as_ref()) {
              specialize_lambda_with_arg_types(&mut args[1], &[et], fn_param_sigs, local_env);
            }
          }
          "filter-map-kv" if args.len() == 2 => {
            if let Some((kt, vt)) = extract_map_kv_types(args[0].ty.as_ref()) {
              specialize_lambda_with_arg_types(&mut args[1], &[kt, vt], fn_param_sigs, local_env);
            }
          }
          "swap!" if args.len() == 2 => {
            if let Some(rt) = extract_ref_payload_type(args[0].ty.as_ref()) {
              specialize_lambda_with_arg_types(&mut args[1], &[rt], fn_param_sigs, local_env);
            }
          }
          "update" if args.len() == 3 => {
            if let Some(et) = extract_list_elem_type(args[0].ty.as_ref()) {
              specialize_lambda_with_arg_types(&mut args[2], &[et], fn_param_sigs, local_env);
            } else if let Some((_, vt)) = extract_map_kv_types(args[0].ty.as_ref()) {
              specialize_lambda_with_arg_types(&mut args[2], &[vt], fn_param_sigs, local_env);
            } else if let Some(e_def) = args[0].ty.resolve_to_enum()
              && e_def.definition_ref().map(|r| r.as_ref()) == Some("calcit.core/AnonymousEnum")
              && let Some(v0) = e_def.variants().first()
            {
              if v0.payload_types.len() == 1 {
                specialize_lambda_with_arg_types(&mut args[2], &[v0.payload_types[0].clone()], fn_param_sigs, local_env);
              } else if let Some(first_pt) = v0.payload_types.first()
                && v0.payload_types.iter().all(|pt| pt == first_pt)
              {
                specialize_lambda_with_arg_types(&mut args[2], std::slice::from_ref(first_pt), fn_param_sigs, local_env);
              }
            }
          }
          "option:map" | "option:and-then" | "option:filter" | "result:map" | "result:and-then" if args.len() == 2 => {
            if let Some(t0) = extract_applied_type_args(args[0].ty.as_ref()).into_iter().next() {
              specialize_lambda_with_arg_types(&mut args[1], &[t0], fn_param_sigs, local_env);
            }
          }
          "result:map-err" | "result:or-else" if args.len() == 2 => {
            if let Some(e0) = extract_applied_type_args(args[0].ty.as_ref()).into_iter().nth(1) {
              specialize_lambda_with_arg_types(&mut args[1], &[e0], fn_param_sigs, local_env);
            }
          }
          _ => {}
        }
      }
    }
    TypedExprKind::CallMethod { receiver, method, args } => {
      specialize_hof_lambdas_in_expr(receiver, fn_param_sigs, local_env);
      for a in args.iter_mut() {
        specialize_hof_lambdas_in_expr(a, fn_param_sigs, local_env);
      }
      let clean = method.trim_start_matches('.').trim_start_matches(':');
      match clean {
        "map" | "filter" | "flat-map" if args.len() == 1 => {
          if let Some(et) = extract_list_elem_type(receiver.ty.as_ref()) {
            specialize_lambda_with_arg_types(&mut args[0], &[et], fn_param_sigs, local_env);
          } else if let Some(t0) = extract_applied_type_args(receiver.ty.as_ref()).into_iter().next() {
            specialize_lambda_with_arg_types(&mut args[0], &[t0], fn_param_sigs, local_env);
          }
        }
        "and-then" if args.len() == 1 => {
          if let Some(t0) = extract_applied_type_args(receiver.ty.as_ref()).into_iter().next() {
            specialize_lambda_with_arg_types(&mut args[0], &[t0], fn_param_sigs, local_env);
          }
        }
        "map-err" | "or-else" if args.len() == 1 => {
          if let Some(e0) = extract_applied_type_args(receiver.ty.as_ref()).into_iter().nth(1) {
            specialize_lambda_with_arg_types(&mut args[0], &[e0], fn_param_sigs, local_env);
          }
        }
        "foldl" | "reduce" if args.len() == 2 => {
          if let Some(et) = extract_list_elem_type(receiver.ty.as_ref()) {
            let init_ty = args[0].ty.clone();
            specialize_lambda_with_arg_types(&mut args[1], &[init_ty, et], fn_param_sigs, local_env);
          }
        }
        "filter-map-kv" if args.len() == 1 => {
          if let Some((kt, vt)) = extract_map_kv_types(receiver.ty.as_ref()) {
            specialize_lambda_with_arg_types(&mut args[0], &[kt, vt], fn_param_sigs, local_env);
          }
        }
        "sort-by" if args.len() == 1 => {
          if let Some(et) = extract_list_elem_type(receiver.ty.as_ref()) {
            specialize_lambda_with_arg_types(&mut args[0], &[et], fn_param_sigs, local_env);
          }
        }
        _ => {}
      }
    }
    TypedExprKind::CallDynamic { callee, args } => {
      specialize_hof_lambdas_in_expr(callee, fn_param_sigs, local_env);
      for a in args.iter_mut() {
        specialize_hof_lambdas_in_expr(a, fn_param_sigs, local_env);
      }
      if let Some(sig) = callee.ty.resolve_to_fn() {
        for (arg, p_ty) in args.iter_mut().zip(sig.arg_types.iter()) {
          if let Some(cb_sig) = p_ty.resolve_to_fn() {
            specialize_lambda_with_arg_types(arg, &cb_sig.arg_types, fn_param_sigs, local_env);
          }
        }
      }
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      specialize_hof_lambdas_in_expr(trait_ref, fn_param_sigs, local_env);
      specialize_hof_lambdas_in_expr(receiver, fn_param_sigs, local_env);
      for a in args {
        specialize_hof_lambdas_in_expr(a, fn_param_sigs, local_env);
      }
    }
    TypedExprKind::Literal(_)
    | TypedExprKind::GlobalRef { .. }
    | TypedExprKind::TypeValue(_)
    | TypedExprKind::Opaque(_)
    | TypedExprKind::JsHostBoundary(_) => {}
  }
}
