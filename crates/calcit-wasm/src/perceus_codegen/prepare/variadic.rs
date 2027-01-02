//! Variadic rest-parameter desugaring and variadic function type canonicalization.

use super::*;

// ---------------------------------------------------------------------------
// Pre-Perceus TypedProgram Preparation: Variadic Desugaring & Monomorphization
// ---------------------------------------------------------------------------

#[derive(Clone)]
pub(in crate::perceus_codegen) struct VariadicFnSpec {
  pub(super) fixed_param_tys: Vec<Arc<CalcitTypeAnnotation>>,
  pub(super) fixed_arity: usize,
  pub(super) rest_elem_ty: Arc<CalcitTypeAnnotation>,
}

#[derive(Default)]
pub(in crate::perceus_codegen) struct VariadicRewriteCtx {
  pub(super) variadic_fns: HashMap<(Arc<str>, Arc<str>), VariadicFnSpec>,
  pub(super) raw_variadic_fn_tys: HashMap<(Arc<str>, Arc<str>), Arc<CalcitTypeAnnotation>>,
  pub(super) fixed_fn_arities: FnParamSigMap,
  pub(super) fixed_fn_tys: HashMap<(Arc<str>, Arc<str>), Arc<CalcitTypeAnnotation>>,
  pub(super) variadic_methods: HashMap<(String, String), VariadicFnSpec>,
  pub(super) variadic_methods_by_name: HashMap<String, Vec<VariadicFnSpec>>,
}

impl VariadicRewriteCtx {
  pub(super) fn register_variadic_method(&mut self, owners: &[String], clean_method: &str, spec: VariadicFnSpec) {
    for owner in owners {
      let trimmed = owner.trim();
      if !trimmed.is_empty() {
        self
          .variadic_methods
          .entry((trimmed.to_owned(), clean_method.to_owned()))
          .or_insert_with(|| spec.clone());
      }
    }
    let list = self.variadic_methods_by_name.entry(clean_method.to_owned()).or_default();
    if !list
      .iter()
      .any(|existing| existing.fixed_arity == spec.fixed_arity && existing.rest_elem_ty == spec.rest_elem_ty)
    {
      list.push(spec);
    }
  }

  fn lookup_variadic_method_for_owners(&self, owners: &[String], clean_method: &str) -> Option<VariadicFnSpec> {
    for owner in owners {
      if let Some(spec) = self.variadic_methods.get(&(owner.clone(), clean_method.to_owned())) {
        return Some(spec.clone());
      }
    }
    None
  }

  fn lookup_unique_variadic_method_by_name(&self, clean_method: &str) -> Option<VariadicFnSpec> {
    let list = self.variadic_methods_by_name.get(clean_method)?;
    let first = list.first()?;
    if list.iter().all(|s| s.fixed_arity == first.fixed_arity) {
      Some(first.clone())
    } else {
      None
    }
  }
}

pub(in crate::perceus_codegen) fn unwrap_variadic_elem_ty(rt: &Arc<CalcitTypeAnnotation>) -> Arc<CalcitTypeAnnotation> {
  if let CalcitTypeAnnotation::Variadic(inner) = rt.as_ref() {
    inner.clone()
  } else {
    rt.clone()
  }
}

pub(in crate::perceus_codegen) fn extract_rest_elem_ty(
  rest_param_ty: &CalcitTypeAnnotation,
  schema: &CalcitTypeAnnotation,
) -> Arc<CalcitTypeAnnotation> {
  if let Some(et) = extract_list_elem_type(rest_param_ty)
    && !matches!(et.as_ref(), CalcitTypeAnnotation::Dynamic)
  {
    return et;
  }
  if let CalcitTypeAnnotation::Variadic(inner) = rest_param_ty
    && !matches!(inner.as_ref(), CalcitTypeAnnotation::Dynamic)
  {
    return inner.clone();
  }
  if let Some(sig) = schema.resolve_to_fn()
    && let Some(rt) = &sig.rest_type
  {
    let inner = unwrap_variadic_elem_ty(rt);
    if !matches!(inner.as_ref(), CalcitTypeAnnotation::Dynamic) {
      return inner;
    }
  }
  if let Some(et) = extract_list_elem_type(rest_param_ty) {
    return et;
  }
  if let CalcitTypeAnnotation::Variadic(inner) = rest_param_ty {
    return inner.clone();
  }
  Arc::new(CalcitTypeAnnotation::Dynamic)
}

pub(in crate::perceus_codegen) fn make_plain_fn_ty(
  arg_types: Vec<Arc<CalcitTypeAnnotation>>,
  rest_elem_ty: Option<Arc<CalcitTypeAnnotation>>,
  return_type: Arc<CalcitTypeAnnotation>,
) -> Arc<CalcitTypeAnnotation> {
  Arc::new(CalcitTypeAnnotation::Fn(Arc::new(calcit_core::CalcitFnTypeAnnotation {
    generics: Arc::new(Vec::new()),
    where_bounds: Arc::new(Vec::new()),
    arg_types,
    return_type,
    fn_kind: Default::default(),
    rest_type: rest_elem_ty.map(|et| Arc::new(CalcitTypeAnnotation::Variadic(et))),
    features: Arc::new(HashSet::new()),
    runtime_arity: None,
    open_reason: Default::default(),
    guard: None,
    cases: Arc::new(Vec::new()),
  })))
}

pub(in crate::perceus_codegen) fn build_or_preserve_raw_variadic_fn_ty(
  existing_ty: &CalcitTypeAnnotation,
  fixed_param_tys: &[Arc<CalcitTypeAnnotation>],
  rest_elem_ty: &Arc<CalcitTypeAnnotation>,
  return_ty: &Arc<CalcitTypeAnnotation>,
) -> Arc<CalcitTypeAnnotation> {
  if let Some(sig) = existing_ty.resolve_to_fn() {
    let mut s = sig.as_ref().clone();
    if s.arg_types.len() != fixed_param_tys.len() {
      s.arg_types = fixed_param_tys.to_vec();
    } else {
      for (slot, p_ty) in s.arg_types.iter_mut().zip(fixed_param_tys.iter()) {
        *slot = merge_type_evidence(slot, p_ty);
      }
    }
    let merged_rest = match &s.rest_type {
      Some(rt) => merge_type_evidence(&unwrap_variadic_elem_ty(rt), rest_elem_ty),
      None => rest_elem_ty.clone(),
    };
    s.rest_type = Some(Arc::new(CalcitTypeAnnotation::Variadic(merged_rest)));
    s.return_type = merge_type_evidence(&s.return_type, return_ty);
    s.runtime_arity = None;
    Arc::new(CalcitTypeAnnotation::Fn(Arc::new(s)))
  } else {
    make_plain_fn_ty(fixed_param_tys.to_vec(), Some(rest_elem_ty.clone()), return_ty.clone())
  }
}

pub(in crate::perceus_codegen) fn collect_nominal_owner_keys(ns: &str, ty: &CalcitTypeAnnotation, out: &mut Vec<String>) {
  let push_key = |raw: &str, out: &mut Vec<String>| {
    let clean = raw.trim_start_matches('.').trim_start_matches(':');
    if clean.is_empty() {
      return;
    }
    out.push(clean.to_owned());
    if let Some((_, short)) = clean.rsplit_once('/') {
      out.push(short.to_owned());
    } else if !ns.is_empty() {
      out.push(format!("{ns}/{clean}"));
    }
  };
  match ty {
    CalcitTypeAnnotation::TypeRef(name, _) => push_key(name, out),
    CalcitTypeAnnotation::Struct(s, _) | CalcitTypeAnnotation::StructDef(s) => push_key(s.name.ref_str(), out),
    CalcitTypeAnnotation::Enum(e, _) | CalcitTypeAnnotation::EnumDef(e) => push_key(e.name().ref_str(), out),
    CalcitTypeAnnotation::DynTrait(t) => push_key(t.name.ref_str(), out),
    CalcitTypeAnnotation::TraitSet(ts) => {
      for t in ts.iter() {
        push_key(t.name.ref_str(), out);
      }
    }
    CalcitTypeAnnotation::OpenFamily(_) => {
      if let Some(unwrapped) = unwrap_schema_alias(ty) {
        collect_nominal_owner_keys(ns, unwrapped.as_ref(), out);
      }
    }
    _ => {}
  }
}

pub(in crate::perceus_codegen) type FnParamSigMap = HashMap<(Arc<str>, Arc<str>), Vec<Arc<CalcitTypeAnnotation>>>;
pub(in crate::perceus_codegen) type SelfRecurSpec = (Arc<str>, Arc<str>, Vec<Arc<CalcitTypeAnnotation>>, Arc<CalcitTypeAnnotation>);
pub(in crate::perceus_codegen) type TypedLocalEnv = HashMap<(u16, Arc<str>), Vec<Arc<CalcitTypeAnnotation>>>;

pub(in crate::perceus_codegen) fn infer_raw_callable_ty(
  expr: &TypedExpr,
  ctx: &VariadicRewriteCtx,
  local_env: &TypedLocalEnv,
) -> Arc<CalcitTypeAnnotation> {
  match &expr.kind {
    TypedExprKind::Local { sym, idx } => local_env
      .get(&(*idx, sym.clone()))
      .and_then(|stack| stack.last().cloned())
      .unwrap_or_else(|| expr.ty.clone()),
    TypedExprKind::GlobalRef { ns, def, .. } => {
      let key = (ns.clone(), def.clone());
      if let Some(raw_var_ty) = ctx.raw_variadic_fn_tys.get(&key) {
        return raw_var_ty.clone();
      }
      if let Some(fixed_ty) = ctx.fixed_fn_tys.get(&key) {
        return fixed_ty.clone();
      }
      expr.ty.clone()
    }
    TypedExprKind::Do(items) => items
      .last()
      .map(|tail| infer_raw_callable_ty(tail, ctx, local_env))
      .unwrap_or_else(|| expr.ty.clone()),
    TypedExprKind::Let { binding, init, body } => {
      let init_ty = infer_raw_callable_ty(init, ctx, local_env);
      if let Some(tail) = body.last() {
        if let TypedExprKind::Local { sym, idx } = &tail.kind
          && *idx == binding.idx
          && *sym == binding.sym
        {
          return init_ty;
        }
        return infer_raw_callable_ty(tail, ctx, local_env);
      }
      expr.ty.clone()
    }
    TypedExprKind::If {
      then_branch, else_branch, ..
    } => {
      let t_ty = infer_raw_callable_ty(then_branch, ctx, local_env);
      if t_ty.resolve_to_fn().is_some() {
        t_ty
      } else {
        infer_raw_callable_ty(else_branch, ctx, local_env)
      }
    }
    _ => expr.ty.clone(),
  }
}

pub(in crate::perceus_codegen) fn pack_variadic_tail_args(args: &mut Vec<TypedExpr>, spec: &VariadicFnSpec) {
  if args.len() < spec.fixed_arity {
    return;
  }
  let tail: Vec<TypedExpr> = args.drain(spec.fixed_arity..).collect();
  let mut elem_ty = if matches!(spec.rest_elem_ty.as_ref(), CalcitTypeAnnotation::TypeVar(_)) {
    Arc::new(CalcitTypeAnnotation::Never)
  } else {
    spec.rest_elem_ty.clone()
  };
  for t in &tail {
    elem_ty = merge_type_evidence(&elem_ty, &t.ty);
  }
  args.push(TypedExpr {
    ty: Arc::new(CalcitTypeAnnotation::List(elem_ty.clone())),
    kind: TypedExprKind::ListLiteral { elem_ty, elements: tail },
    location: None,
  });
}

pub(in crate::perceus_codegen) enum SpreadCallTarget {
  Direct(Arc<str>, Arc<str>),
  Dynamic,
}

pub(in crate::perceus_codegen) enum SpreadCallableSig {
  Variadic(VariadicFnSpec, Arc<CalcitTypeAnnotation>),
  Fixed(Vec<Arc<CalcitTypeAnnotation>>, Arc<CalcitTypeAnnotation>),
}

pub(in crate::perceus_codegen) fn build_spread_call_expr(
  target: SpreadCallTarget,
  callee_expr: TypedExpr,
  call_args: Vec<TypedExpr>,
  ret_ty: Arc<CalcitTypeAnnotation>,
) -> TypedExpr {
  match target {
    SpreadCallTarget::Direct(ns, def) => TypedExpr {
      ty: ret_ty,
      kind: TypedExprKind::CallDirect {
        callee_ns: ns,
        callee_def: def,
        args: call_args,
      },
      location: None,
    },
    SpreadCallTarget::Dynamic => TypedExpr {
      ty: ret_ty,
      kind: TypedExprKind::CallDynamic {
        callee: Box::new(callee_expr),
        args: call_args,
      },
      location: None,
    },
  }
}

pub(in crate::perceus_codegen) fn is_trivial_spread_operand(expr: &TypedExpr) -> bool {
  matches!(
    expr.kind,
    TypedExprKind::Literal(_) | TypedExprKind::Local { .. } | TypedExprKind::GlobalRef { .. }
  )
}

pub(in crate::perceus_codegen) fn wrap_spread_bindings_in_source_order(
  target: SpreadCallTarget,
  callee_expr: TypedExpr,
  prefix: Vec<TypedExpr>,
  spread_binding: TypedParam,
  spread_init: TypedExpr,
  build_inner: impl FnOnce(SpreadCallTarget, TypedExpr, Vec<TypedExpr>) -> TypedExpr,
  next_synth_idx: &mut calcit_core::typed_ir::FreshLocalAlloc,
) -> TypedExprKind {
  let mut bindings: Vec<(TypedParam, TypedExpr)> = Vec::new();

  let bound_callee = match target {
    SpreadCallTarget::Dynamic if !is_trivial_spread_operand(&callee_expr) => {
      let c_idx = next_synth_idx.alloc().expect("fresh local slot overflow in variadic spread");
      let c_sym: Arc<str> = Arc::from(format!("__callee_{c_idx}"));
      let c_ty = callee_expr.ty.clone();
      bindings.push((
        TypedParam {
          sym: c_sym.clone(),
          idx: c_idx,
          ty: c_ty.clone(),
        },
        callee_expr,
      ));
      TypedExpr {
        ty: c_ty,
        kind: TypedExprKind::Local { sym: c_sym, idx: c_idx },
        location: None,
      }
    }
    _ => callee_expr,
  };

  let mut bound_prefix = Vec::with_capacity(prefix.len());
  for arg in prefix {
    if is_trivial_spread_operand(&arg) {
      bound_prefix.push(arg);
    } else {
      let a_idx = next_synth_idx.alloc().expect("fresh local slot overflow in variadic spread");
      let a_sym: Arc<str> = Arc::from(format!("__arg_{a_idx}"));
      let a_ty = arg.ty.clone();
      bindings.push((
        TypedParam {
          sym: a_sym.clone(),
          idx: a_idx,
          ty: a_ty.clone(),
        },
        arg,
      ));
      bound_prefix.push(TypedExpr {
        ty: a_ty,
        kind: TypedExprKind::Local { sym: a_sym, idx: a_idx },
        location: None,
      });
    }
  }

  bindings.push((spread_binding, spread_init));

  let mut acc = build_inner(target, bound_callee, bound_prefix);
  let acc_ty = acc.ty.clone();
  for (binding, init) in bindings.into_iter().rev() {
    acc = TypedExpr {
      ty: acc_ty.clone(),
      kind: TypedExprKind::Let {
        binding,
        init: Box::new(init),
        body: vec![acc],
      },
      location: None,
    };
  }
  acc.kind
}

pub(in crate::perceus_codegen) fn rewrite_variadic_calls_in_fn(
  func: &mut TypedFn,
  self_variadic: Option<&VariadicFnSpec>,
  ctx: &VariadicRewriteCtx,
  alloc: &mut calcit_core::typed_ir::FreshLocalAlloc,
) {
  let mut local_env = TypedLocalEnv::new();
  for p in &func.params {
    local_env.entry((p.idx, p.sym.clone())).or_default().push(p.ty.clone());
  }
  for expr in &mut func.body {
    rewrite_variadic_calls_in_expr(expr, self_variadic, ctx, &mut local_env, alloc);
  }
}

fn collection_callback_elem_ty(ty: &CalcitTypeAnnotation) -> Option<Arc<CalcitTypeAnnotation>> {
  let clean = unwrap_schema_alias(ty).unwrap_or_else(|| Arc::new(ty.clone()));
  if let Some(et) = extract_list_elem_type(clean.as_ref()) {
    return Some(et);
  }
  if let CalcitTypeAnnotation::Tuple(items) = clean.as_ref()
    && !items.is_empty()
  {
    let mut acc = items[0].clone();
    for item in items.iter().skip(1) {
      acc = merge_type_evidence(&acc, item);
    }
    return Some(acc);
  }
  if let Some(et) = extract_set_elem_type(clean.as_ref()) {
    return Some(et);
  }
  if let Some((kt, vt)) = extract_map_kv_types(clean.as_ref()) {
    return Some(Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![kt, vt]))));
  }
  None
}

fn adapt_variadic_callback_to_fixed_arity(
  cb: &mut TypedExpr,
  expected_arg_tys: &[Arc<CalcitTypeAnnotation>],
  expected_ret_ty: Option<&Arc<CalcitTypeAnnotation>>,
  ctx: &VariadicRewriteCtx,
  next_synth_idx: &mut calcit_core::typed_ir::FreshLocalAlloc,
) {
  let resolve_ret = |cb_ty: &CalcitTypeAnnotation| -> Arc<CalcitTypeAnnotation> {
    if let Some(sig) = cb_ty.resolve_to_fn()
      && !matches!(sig.return_type.as_ref(), CalcitTypeAnnotation::Dynamic)
      && !sig.return_type.contains_type_var()
    {
      return sig.return_type.clone();
    }
    expected_ret_ty.cloned().unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Dynamic))
  };

  match &mut cb.kind {
    TypedExprKind::Lambda(inner_fn) if inner_fn.rest_param.is_some() => {
      let fixed_arity = inner_fn.params.len();
      if expected_arg_tys.len() < fixed_arity {
        return;
      }
      let rp = inner_fn.rest_param.take().expect("rest_param checked");
      let mut rest_elem_ty = extract_rest_elem_ty(rp.ty.as_ref(), cb.ty.as_ref());
      for arg_ty in expected_arg_tys.iter().skip(fixed_arity) {
        rest_elem_ty = merge_type_evidence(&rest_elem_ty, arg_ty);
      }
      for (i, p) in inner_fn.params.iter_mut().enumerate() {
        p.ty = merge_type_evidence(&p.ty, &expected_arg_tys[i]);
      }
      let mut rest_arg_refs = Vec::with_capacity(expected_arg_tys.len() - fixed_arity);
      for arg_ty in expected_arg_tys.iter().skip(fixed_arity) {
        let p_idx = next_synth_idx.alloc().expect("fresh local slot overflow in variadic adapt");
        let p_sym: Arc<str> = Arc::from(format!("__vadapt_{p_idx}"));
        inner_fn.params.push(calcit_core::typed_ir::TypedParam {
          sym: p_sym.clone(),
          idx: p_idx,
          ty: arg_ty.clone(),
        });
        rest_arg_refs.push(TypedExpr {
          ty: arg_ty.clone(),
          kind: TypedExprKind::Local { sym: p_sym, idx: p_idx },
          location: None,
        });
      }
      let rest_list_ty = Arc::new(CalcitTypeAnnotation::List(rest_elem_ty.clone()));
      let rest_init = TypedExpr {
        ty: rest_list_ty.clone(),
        kind: TypedExprKind::ListLiteral {
          elem_ty: rest_elem_ty,
          elements: rest_arg_refs,
        },
        location: None,
      };
      let old_body = std::mem::take(&mut inner_fn.body);
      let body_ty = old_body.last().map(|e| e.ty.clone()).unwrap_or_else(|| inner_fn.return_ty.clone());
      inner_fn.body = vec![TypedExpr {
        ty: body_ty,
        kind: TypedExprKind::Let {
          binding: calcit_core::typed_ir::TypedParam {
            sym: rp.sym,
            idx: rp.idx,
            ty: rest_list_ty,
          },
          init: Box::new(rest_init),
          body: old_body,
        },
        location: None,
      }];
      let new_param_tys: Vec<Arc<CalcitTypeAnnotation>> = inner_fn.params.iter().map(|p| p.ty.clone()).collect();
      let ret_ty = if !matches!(inner_fn.return_ty.as_ref(), CalcitTypeAnnotation::Dynamic) && !inner_fn.return_ty.contains_type_var() {
        inner_fn.return_ty.clone()
      } else {
        resolve_ret(cb.ty.as_ref())
      };
      inner_fn.return_ty = ret_ty.clone();
      cb.ty = make_plain_fn_ty(new_param_tys, None, ret_ty);
    }
    TypedExprKind::GlobalRef { ns, def, .. } => {
      let key = (ns.clone(), def.clone());
      let is_core_plus = ns.as_ref() == "calcit.core" && def.as_ref() == "+" && matches!(expected_arg_tys.len(), 1 | 2);
      if !is_core_plus {
        let Some(v_spec) = ctx.variadic_fns.get(&key) else {
          return;
        };
        if expected_arg_tys.len() < v_spec.fixed_arity {
          return;
        }
      }
      let ret_ty = resolve_ret(cb.ty.as_ref());
      let mut params = Vec::with_capacity(expected_arg_tys.len());
      let mut call_args = Vec::with_capacity(expected_arg_tys.len());
      for arg_ty in expected_arg_tys {
        let p_idx = next_synth_idx.alloc().expect("fresh local slot overflow in variadic adapt");
        let p_sym: Arc<str> = Arc::from(format!("__vadapt_{p_idx}"));
        params.push(calcit_core::typed_ir::TypedParam {
          sym: p_sym.clone(),
          idx: p_idx,
          ty: arg_ty.clone(),
        });
        call_args.push(TypedExpr {
          ty: arg_ty.clone(),
          kind: TypedExprKind::Local { sym: p_sym, idx: p_idx },
          location: None,
        });
      }
      let adapted_ty = make_plain_fn_ty(expected_arg_tys.to_vec(), None, ret_ty.clone());
      let body_expr = if ns.as_ref() == "calcit.core" && def.as_ref() == "+" && call_args.len() == 1 {
        call_args.into_iter().next().expect("1 arg")
      } else if ns.as_ref() == "calcit.core" && def.as_ref() == "+" && call_args.len() == 2 {
        TypedExpr {
          ty: ret_ty.clone(),
          kind: TypedExprKind::CallProc {
            proc: CalcitProc::NativeAdd,
            args: call_args,
          },
          location: None,
        }
      } else {
        TypedExpr {
          ty: ret_ty.clone(),
          kind: TypedExprKind::CallDirect {
            callee_ns: ns.clone(),
            callee_def: def.clone(),
            args: call_args,
          },
          location: None,
        }
      };
      *cb = TypedExpr {
        ty: adapted_ty,
        kind: TypedExprKind::Lambda(TypedFn {
          params,
          rest_param: None,
          return_ty: ret_ty,
          body: vec![body_expr],
          export_kind: TypedExportKind::Normal,
          is_async: false,
        }),
        location: cb.location.clone(),
      };
    }
    _ => {}
  }
}

pub(in crate::perceus_codegen) fn rewrite_variadic_calls_in_expr(
  expr: &mut TypedExpr,
  self_variadic: Option<&VariadicFnSpec>,
  ctx: &VariadicRewriteCtx,
  local_env: &mut TypedLocalEnv,
  next_synth_idx: &mut calcit_core::typed_ir::FreshLocalAlloc,
) {
  match &mut expr.kind {
    TypedExprKind::Literal(_)
    | TypedExprKind::Local { .. }
    | TypedExprKind::GlobalRef { .. }
    | TypedExprKind::TypeValue(_)
    | TypedExprKind::Opaque(_) => {}
    TypedExprKind::Let { binding, init, body } => {
      rewrite_variadic_calls_in_expr(init, self_variadic, ctx, local_env, next_synth_idx);
      binding.ty = merge_type_evidence(&binding.ty, &init.ty);
      let raw_init_ty = infer_raw_callable_ty(init, ctx, local_env);
      let eff_binding_ty = if raw_init_ty.resolve_to_fn().is_some_and(|s| s.rest_type.is_some()) {
        raw_init_ty
      } else {
        merge_type_evidence(&binding.ty, &raw_init_ty)
      };
      let key = (binding.idx, binding.sym.clone());
      local_env.entry(key.clone()).or_default().push(eff_binding_ty);
      for e in body.iter_mut() {
        rewrite_variadic_calls_in_expr(e, self_variadic, ctx, local_env, next_synth_idx);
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
      rewrite_variadic_calls_in_expr(cond, self_variadic, ctx, local_env, next_synth_idx);
      rewrite_variadic_calls_in_expr(then_branch, self_variadic, ctx, local_env, next_synth_idx);
      rewrite_variadic_calls_in_expr(else_branch, self_variadic, ctx, local_env, next_synth_idx);
    }
    TypedExprKind::Do(items)
    | TypedExprKind::ListLiteral { elements: items, .. }
    | TypedExprKind::SetLiteral { elements: items, .. }
    | TypedExprKind::TupleLiteral { elements: items } => {
      for it in items {
        rewrite_variadic_calls_in_expr(it, self_variadic, ctx, local_env, next_synth_idx);
      }
    }
    TypedExprKind::TupleNth { tuple, .. }
    | TypedExprKind::StructFieldGet { target: tuple, .. }
    | TypedExprKind::DynBox { value: tuple, .. }
    | TypedExprKind::AnyBox { value: tuple, .. }
    | TypedExprKind::AnyDowncast { boxed: tuple, .. } => {
      rewrite_variadic_calls_in_expr(tuple, self_variadic, ctx, local_env, next_synth_idx);
    }
    TypedExprKind::MapLiteral { entries, .. } => {
      for (k, v) in entries {
        rewrite_variadic_calls_in_expr(k, self_variadic, ctx, local_env, next_synth_idx);
        rewrite_variadic_calls_in_expr(v, self_variadic, ctx, local_env, next_synth_idx);
      }
    }
    TypedExprKind::StructConstruct { fields, .. } => {
      for (_, v) in fields {
        rewrite_variadic_calls_in_expr(v, self_variadic, ctx, local_env, next_synth_idx);
      }
    }
    TypedExprKind::StructFieldUpdate { target, updates } => {
      rewrite_variadic_calls_in_expr(target, self_variadic, ctx, local_env, next_synth_idx);
      for u in updates {
        rewrite_variadic_calls_in_expr(&mut u.value, self_variadic, ctx, local_env, next_synth_idx);
      }
    }
    TypedExprKind::EnumConstruct { payloads, .. } => {
      for p in payloads {
        rewrite_variadic_calls_in_expr(p, self_variadic, ctx, local_env, next_synth_idx);
      }
    }
    TypedExprKind::CallProc { proc, args: payloads } => {
      if matches!(proc, CalcitProc::NativeListFoldl)
        && payloads.len() == 3
        && let Some(elem_ty) = collection_callback_elem_ty(payloads[0].ty.as_ref())
      {
        let acc_ty = merge_type_evidence(&payloads[1].ty, &expr.ty);
        adapt_variadic_callback_to_fixed_arity(&mut payloads[2], &[acc_ty.clone(), elem_ty], Some(&acc_ty), ctx, next_synth_idx);
      }
      for p in payloads {
        rewrite_variadic_calls_in_expr(p, self_variadic, ctx, local_env, next_synth_idx);
      }
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      rewrite_variadic_calls_in_expr(scrutinee, self_variadic, ctx, local_env, next_synth_idx);
      for arm in arms {
        let mut pushed = Vec::new();
        if let calcit_core::typed_ir::TypedMatchPattern::Variant { bindings, .. } = &arm.pattern {
          for b in bindings {
            let key = (b.idx, b.sym.clone());
            local_env.entry(key.clone()).or_default().push(b.ty.clone());
            pushed.push(key);
          }
        }
        rewrite_variadic_calls_in_expr(&mut arm.body, self_variadic, ctx, local_env, next_synth_idx);
        for key in pushed {
          pop_scoped_env(local_env, &key);
        }
      }
    }
    TypedExprKind::ResetRef { target, value } => {
      rewrite_variadic_calls_in_expr(target, self_variadic, ctx, local_env, next_synth_idx);
      rewrite_variadic_calls_in_expr(value, self_variadic, ctx, local_env, next_synth_idx);
    }
    TypedExprKind::CallDynamic { callee, args } => {
      if args.len() == 1 && matches!(&callee.kind, TypedExprKind::Literal(TypedLiteral::Tag(_))) {
        rewrite_variadic_calls_in_expr(&mut args[0], self_variadic, ctx, local_env, next_synth_idx);
        return;
      }
      rewrite_variadic_calls_in_expr(callee, self_variadic, ctx, local_env, next_synth_idx);
      for a in args.iter_mut() {
        rewrite_variadic_calls_in_expr(a, self_variadic, ctx, local_env, next_synth_idx);
      }
      let callee_spec = if let TypedExprKind::GlobalRef { ns, def, .. } = &callee.kind
        && let Some(spec) = ctx.variadic_fns.get(&(ns.clone(), def.clone()))
      {
        Some(spec.clone())
      } else {
        let raw_callee_ty = infer_raw_callable_ty(callee, ctx, local_env);
        raw_callee_ty.resolve_to_fn().and_then(|sig| {
          sig.rest_type.as_ref().map(|rt| VariadicFnSpec {
            fixed_arity: sig.arg_types.len(),
            fixed_param_tys: sig.arg_types.clone(),
            rest_elem_ty: unwrap_variadic_elem_ty(rt),
          })
        })
      };
      if let Some(spec) = callee_spec {
        pack_variadic_tail_args(args, &spec);
      }
    }
    TypedExprKind::CallMethod { receiver, method, args } => {
      let clean_m_pre = method.trim_start_matches('.').trim_start_matches(':');
      if clean_m_pre == "map"
        && args.len() == 1
        && let Some(elem_ty) = collection_callback_elem_ty(receiver.ty.as_ref())
      {
        let ret_hint = extract_list_elem_type(expr.ty.as_ref());
        adapt_variadic_callback_to_fixed_arity(&mut args[0], &[elem_ty], ret_hint.as_ref(), ctx, next_synth_idx);
      } else if matches!(clean_m_pre, "foldl" | "fold" | "reduce")
        && args.len() == 2
        && let Some(elem_ty) = collection_callback_elem_ty(receiver.ty.as_ref())
      {
        let acc_ty = merge_type_evidence(&args[0].ty, &expr.ty);
        adapt_variadic_callback_to_fixed_arity(&mut args[1], &[acc_ty.clone(), elem_ty], Some(&acc_ty), ctx, next_synth_idx);
      }
      rewrite_variadic_calls_in_expr(receiver, self_variadic, ctx, local_env, next_synth_idx);
      for a in args.iter_mut() {
        rewrite_variadic_calls_in_expr(a, self_variadic, ctx, local_env, next_synth_idx);
      }
      let clean_m = method.trim_start_matches('.').trim_start_matches(':');
      let recv_eff_ty = infer_raw_callable_ty(receiver, ctx, local_env);
      let recv_clean = unwrap_schema_alias(recv_eff_ty.as_ref()).unwrap_or_else(|| recv_eff_ty.clone());
      let mut owners = Vec::new();
      collect_nominal_owner_keys("", recv_clean.as_ref(), &mut owners);
      let allow_unique_fallback = owners.is_empty()
        && matches!(
          recv_clean.as_ref(),
          CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::TypeVar(_) | CalcitTypeAnnotation::TypeSlot(_)
        );
      let m_spec = ctx.lookup_variadic_method_for_owners(&owners, clean_m).or_else(|| {
        if allow_unique_fallback {
          ctx.lookup_unique_variadic_method_by_name(clean_m)
        } else {
          None
        }
      });
      if let Some(spec) = m_spec {
        pack_variadic_tail_args(args, &spec);
      }
    }
    TypedExprKind::TraitCall {
      trait_def,
      trait_ref,
      method,
      receiver,
      args,
    } => {
      let clean_m_pre = method.ref_str().trim_start_matches('.').trim_start_matches(':');
      if clean_m_pre == "map"
        && args.len() == 1
        && let Some(elem_ty) = collection_callback_elem_ty(receiver.ty.as_ref())
      {
        let ret_hint = extract_list_elem_type(expr.ty.as_ref());
        adapt_variadic_callback_to_fixed_arity(&mut args[0], &[elem_ty], ret_hint.as_ref(), ctx, next_synth_idx);
      } else if matches!(clean_m_pre, "foldl" | "fold" | "reduce")
        && args.len() == 2
        && let Some(elem_ty) = collection_callback_elem_ty(receiver.ty.as_ref())
      {
        let acc_ty = merge_type_evidence(&args[0].ty, &expr.ty);
        adapt_variadic_callback_to_fixed_arity(&mut args[1], &[acc_ty.clone(), elem_ty], Some(&acc_ty), ctx, next_synth_idx);
      }
      rewrite_variadic_calls_in_expr(trait_ref, self_variadic, ctx, local_env, next_synth_idx);
      rewrite_variadic_calls_in_expr(receiver, self_variadic, ctx, local_env, next_synth_idx);
      for a in args.iter_mut() {
        rewrite_variadic_calls_in_expr(a, self_variadic, ctx, local_env, next_synth_idx);
      }
      let clean_m = method.ref_str().trim_start_matches('.').trim_start_matches(':');
      let from_trait_def = trait_def.as_ref().and_then(|ct| {
        ct.methods
          .iter()
          .zip(ct.method_types.iter())
          .find(|(tm, _)| tm.ref_str().trim_start_matches('.').trim_start_matches(':') == clean_m)
          .and_then(|(_, m_ty)| m_ty.resolve_to_fn())
          .and_then(|sig| {
            sig.rest_type.as_ref().map(|rt| {
              let non_recv_tys: Vec<Arc<CalcitTypeAnnotation>> = sig.arg_types.iter().skip(1).cloned().collect();
              VariadicFnSpec {
                fixed_arity: non_recv_tys.len(),
                fixed_param_tys: non_recv_tys,
                rest_elem_ty: unwrap_variadic_elem_ty(rt),
              }
            })
          })
      });
      let m_spec = from_trait_def.or_else(|| {
        let mut owners = Vec::new();
        if let Some(ct) = trait_def {
          owners.push(ct.name.ref_str().trim_start_matches('.').trim_start_matches(':').to_owned());
        }
        if let TypedExprKind::GlobalRef { ns, def, .. } = &trait_ref.kind {
          owners.push(format!("{ns}/{def}"));
          owners.push(def.to_string());
        }
        let recv_eff_ty = infer_raw_callable_ty(receiver, ctx, local_env);
        collect_nominal_owner_keys("", recv_eff_ty.as_ref(), &mut owners);
        ctx.lookup_variadic_method_for_owners(&owners, clean_m)
      });
      if let Some(spec) = m_spec {
        pack_variadic_tail_args(args, &spec);
      }
    }
    TypedExprKind::Lambda(inner_fn) => {
      let mut pushed = Vec::new();
      for p in &inner_fn.params {
        let key = (p.idx, p.sym.clone());
        local_env.entry(key.clone()).or_default().push(p.ty.clone());
        pushed.push(key);
      }
      let inner_spec = inner_fn.rest_param.take().map(|mut rp| {
        let et = extract_rest_elem_ty(rp.ty.as_ref(), expr.ty.as_ref());
        let fixed_param_tys: Vec<Arc<CalcitTypeAnnotation>> = inner_fn.params.iter().map(|p| p.ty.clone()).collect();
        let fixed_arity = fixed_param_tys.len();
        let list_ty = Arc::new(CalcitTypeAnnotation::List(et.clone()));
        rp.ty = list_ty.clone();
        let rp_key = (rp.idx, rp.sym.clone());
        local_env.entry(rp_key.clone()).or_default().push(list_ty);
        pushed.push(rp_key);
        inner_fn.params.push(rp);
        expr.ty = build_or_preserve_raw_variadic_fn_ty(expr.ty.as_ref(), &fixed_param_tys, &et, &inner_fn.return_ty);
        VariadicFnSpec {
          fixed_param_tys,
          fixed_arity,
          rest_elem_ty: et,
        }
      });
      for e in &mut inner_fn.body {
        rewrite_variadic_calls_in_expr(e, inner_spec.as_ref(), ctx, local_env, next_synth_idx);
      }
      if let Some(spec) = &inner_spec
        && let Some(tail) = inner_fn.body.last()
      {
        inner_fn.return_ty = merge_type_evidence(&inner_fn.return_ty, &tail.ty);
        expr.ty =
          build_or_preserve_raw_variadic_fn_ty(expr.ty.as_ref(), &spec.fixed_param_tys, &spec.rest_elem_ty, &inner_fn.return_ty);
      }
      for key in pushed {
        pop_scoped_env(local_env, &key);
      }
    }
    TypedExprKind::Recur(args) => {
      for a in args.iter_mut() {
        rewrite_variadic_calls_in_expr(a, self_variadic, ctx, local_env, next_synth_idx);
      }
      if let Some(spec) = self_variadic
        && args.len() >= spec.fixed_arity
      {
        pack_variadic_tail_args(args, spec);
      }
    }
    TypedExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } => {
      if callee_ns.as_ref() == "calcit.core" {
        if matches!(callee_def.as_ref(), "foldl" | "fold" | "reduce" | "&list:foldl")
          && args.len() == 3
          && let Some(elem_ty) = collection_callback_elem_ty(args[0].ty.as_ref())
        {
          let acc_ty = merge_type_evidence(&args[1].ty, &expr.ty);
          adapt_variadic_callback_to_fixed_arity(&mut args[2], &[acc_ty.clone(), elem_ty], Some(&acc_ty), ctx, next_synth_idx);
        } else if matches!(callee_def.as_ref(), "map" | "&list:map")
          && args.len() == 2
          && let Some(elem_ty) = collection_callback_elem_ty(args[0].ty.as_ref())
        {
          let ret_hint = extract_list_elem_type(expr.ty.as_ref());
          adapt_variadic_callback_to_fixed_arity(&mut args[1], &[elem_ty], ret_hint.as_ref(), ctx, next_synth_idx);
        }
      }
      if let Some(param_tys) = ctx.fixed_fn_arities.get(&(callee_ns.clone(), callee_def.clone())) {
        for (arg, param_ty) in args.iter_mut().zip(param_tys.iter()) {
          if let Some(psig) = param_ty.resolve_to_fn()
            && psig.rest_type.is_none()
            && !psig.arg_types.iter().any(|t| t.contains_type_var())
          {
            let ret_hint = (!psig.return_type.contains_type_var()).then_some(&psig.return_type);
            adapt_variadic_callback_to_fixed_arity(arg, &psig.arg_types, ret_hint, ctx, next_synth_idx);
          }
        }
      }
      for a in args.iter_mut() {
        rewrite_variadic_calls_in_expr(a, self_variadic, ctx, local_env, next_synth_idx);
      }
      if callee_ns.as_ref() == "calcit.core" && callee_def.as_ref() == "&call-spread" && args.len() >= 2 {
        // Rewrite `(&call-spread merge fixed... tail)` directly to `(&apply-proc "&merge" fixed... tail)`
        // so variadic `merge` spread does not require a first-class `GlobalRef calcit.core/merge`.
        if let TypedExprKind::GlobalRef {
          ns: target_ns,
          def: target_def,
          ..
        } = &args[0].kind
          && target_ns.as_ref() == "calcit.core"
          && matches!(target_def.as_ref(), "merge" | "&merge")
        {
          let mut new_args = Vec::with_capacity(args.len());
          new_args.push(TypedExpr {
            ty: Arc::new(CalcitTypeAnnotation::String),
            kind: TypedExprKind::Literal(TypedLiteral::Str(Arc::from("&merge"))),
            location: None,
          });
          new_args.extend(args.drain(1..));
          *callee_def = Arc::from("&apply-proc");
          *args = new_args;
          return;
        }
        let resolved_spread: Option<(SpreadCallTarget, SpreadCallableSig)> = if let TypedExprKind::GlobalRef {
          ns: target_ns,
          def: target_def,
          ..
        } = &args[0].kind
        {
          let target_key = (target_ns.clone(), target_def.clone());
          if let Some(v_spec) = ctx.variadic_fns.get(&target_key) {
            let ret_ty = ctx
              .raw_variadic_fn_tys
              .get(&target_key)
              .and_then(|t| t.resolve_to_fn())
              .map(|s| s.return_type.clone())
              .unwrap_or_else(|| expr.ty.clone());
            Some((
              SpreadCallTarget::Direct(target_key.0, target_key.1),
              SpreadCallableSig::Variadic(v_spec.clone(), ret_ty),
            ))
          } else if let Some(param_tys) = ctx.fixed_fn_arities.get(&target_key) {
            let ret_ty = ctx
              .fixed_fn_tys
              .get(&target_key)
              .and_then(|t| t.resolve_to_fn())
              .map(|s| s.return_type.clone())
              .unwrap_or_else(|| expr.ty.clone());
            Some((
              SpreadCallTarget::Direct(target_key.0, target_key.1),
              SpreadCallableSig::Fixed(param_tys.clone(), ret_ty),
            ))
          } else {
            infer_raw_callable_ty(&args[0], ctx, local_env).resolve_to_fn().map(|sig| {
              if let Some(rt) = &sig.rest_type {
                (
                  SpreadCallTarget::Dynamic,
                  SpreadCallableSig::Variadic(
                    VariadicFnSpec {
                      fixed_arity: sig.arg_types.len(),
                      fixed_param_tys: sig.arg_types.clone(),
                      rest_elem_ty: unwrap_variadic_elem_ty(rt),
                    },
                    sig.return_type.clone(),
                  ),
                )
              } else {
                (
                  SpreadCallTarget::Dynamic,
                  SpreadCallableSig::Fixed(sig.arg_types.clone(), sig.return_type.clone()),
                )
              }
            })
          }
        } else {
          infer_raw_callable_ty(&args[0], ctx, local_env).resolve_to_fn().map(|sig| {
            if let Some(rt) = &sig.rest_type {
              (
                SpreadCallTarget::Dynamic,
                SpreadCallableSig::Variadic(
                  VariadicFnSpec {
                    fixed_arity: sig.arg_types.len(),
                    fixed_param_tys: sig.arg_types.clone(),
                    rest_elem_ty: unwrap_variadic_elem_ty(rt),
                  },
                  sig.return_type.clone(),
                ),
              )
            } else {
              (
                SpreadCallTarget::Dynamic,
                SpreadCallableSig::Fixed(sig.arg_types.clone(), sig.return_type.clone()),
              )
            }
          })
        };

        if let Some((target, sig)) = resolved_spread {
          match sig {
            SpreadCallableSig::Variadic(v_spec, callee_ret_ty) => {
              expr.ty = merge_type_evidence(&expr.ty, &callee_ret_ty);
              let mut all = std::mem::take(args);
              let spread_list = all.pop().expect("spread tail list");
              let callee_expr = all.remove(0);
              let mut prefix = all;

              let mut elem_ty = v_spec.rest_elem_ty.clone();
              if let Some(sp_elem) = extract_list_elem_type(spread_list.ty.as_ref()) {
                elem_ty = merge_type_evidence(&elem_ty, &sp_elem);
              }
              for extra_arg in prefix.iter().skip(v_spec.fixed_arity) {
                elem_ty = merge_type_evidence(&elem_ty, &extra_arg.ty);
              }
              let list_ty = Arc::new(CalcitTypeAnnotation::List(elem_ty.clone()));

              if prefix.len() == v_spec.fixed_arity {
                prefix.push(spread_list);
                *expr = build_spread_call_expr(target, callee_expr, prefix, expr.ty.clone());
                return;
              } else if prefix.len() > v_spec.fixed_arity {
                let extra: Vec<TypedExpr> = prefix.drain(v_spec.fixed_arity..).collect();
                let extra_list = TypedExpr {
                  ty: list_ty.clone(),
                  kind: TypedExprKind::ListLiteral { elem_ty, elements: extra },
                  location: None,
                };
                prefix.push(TypedExpr {
                  ty: list_ty,
                  kind: TypedExprKind::CallProc {
                    proc: CalcitProc::NativeListConcat,
                    args: vec![extra_list, spread_list],
                  },
                  location: None,
                });
                *expr = build_spread_call_expr(target, callee_expr, prefix, expr.ty.clone());
                return;
              } else {
                let needed = v_spec.fixed_arity - prefix.len();
                let sp_idx = next_synth_idx.alloc().expect("fresh local slot overflow in variadic spread");
                let sp_sym: Arc<str> = Arc::from(format!("__spread_{sp_idx}"));

                let mut inferred_sp_elem = elem_ty.clone();
                for p_ty in v_spec.fixed_param_tys.iter().skip(prefix.len()) {
                  inferred_sp_elem = merge_type_evidence(&inferred_sp_elem, p_ty);
                }
                let sp_ty = merge_type_evidence(&spread_list.ty, &Arc::new(CalcitTypeAnnotation::List(inferred_sp_elem.clone())));
                let slice_elem_ty = if matches!(elem_ty.as_ref(), CalcitTypeAnnotation::Dynamic) {
                  inferred_sp_elem.clone()
                } else {
                  elem_ty
                };
                let slice_list_ty = Arc::new(CalcitTypeAnnotation::List(slice_elem_ty));

                let mut tail_args = Vec::with_capacity(needed + 1);
                for k in 0..needed {
                  let raw_p_ty = v_spec
                    .fixed_param_tys
                    .get(prefix.len() + k)
                    .cloned()
                    .unwrap_or_else(|| inferred_sp_elem.clone());
                  let p_ty = merge_type_evidence(&raw_p_ty, &inferred_sp_elem);
                  tail_args.push(TypedExpr {
                    ty: p_ty,
                    kind: TypedExprKind::CallProc {
                      proc: CalcitProc::NativeListNth,
                      args: vec![
                        TypedExpr {
                          ty: sp_ty.clone(),
                          kind: TypedExprKind::Local {
                            sym: sp_sym.clone(),
                            idx: sp_idx,
                          },
                          location: None,
                        },
                        TypedExpr {
                          ty: Arc::new(CalcitTypeAnnotation::Number),
                          kind: TypedExprKind::Literal(TypedLiteral::Number(k as f64)),
                          location: None,
                        },
                      ],
                    },
                    location: None,
                  });
                }
                tail_args.push(TypedExpr {
                  ty: slice_list_ty,
                  kind: TypedExprKind::CallProc {
                    proc: CalcitProc::NativeListSlice,
                    args: vec![
                      TypedExpr {
                        ty: sp_ty.clone(),
                        kind: TypedExprKind::Local {
                          sym: sp_sym.clone(),
                          idx: sp_idx,
                        },
                        location: None,
                      },
                      TypedExpr {
                        ty: Arc::new(CalcitTypeAnnotation::Number),
                        kind: TypedExprKind::Literal(TypedLiteral::Number(needed as f64)),
                        location: None,
                      },
                    ],
                  },
                  location: None,
                });

                let ret_ty = expr.ty.clone();
                let spread_binding = TypedParam {
                  sym: sp_sym,
                  idx: sp_idx,
                  ty: sp_ty,
                };
                expr.kind = wrap_spread_bindings_in_source_order(
                  target,
                  callee_expr,
                  prefix,
                  spread_binding,
                  spread_list,
                  move |t, c, mut bound_prefix| {
                    bound_prefix.extend(tail_args);
                    build_spread_call_expr(t, c, bound_prefix, ret_ty)
                  },
                  next_synth_idx,
                );
                return;
              }
            }
            SpreadCallableSig::Fixed(param_tys, callee_ret_ty) if args.len() - 2 <= param_tys.len() => {
              expr.ty = merge_type_evidence(&expr.ty, &callee_ret_ty);
              let mut all = std::mem::take(args);
              let spread_list = all.pop().expect("spread tail list");
              let callee_expr = all.remove(0);
              let prefix = all;
              let needed = param_tys.len() - prefix.len();
              let sp_idx = next_synth_idx.alloc().expect("fresh local slot overflow in variadic spread");
              let sp_sym: Arc<str> = Arc::from(format!("__spread_{sp_idx}"));

              let mut inferred_sp_elem =
                extract_list_elem_type(spread_list.ty.as_ref()).unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Dynamic));
              for p_ty in param_tys.iter().skip(prefix.len()) {
                inferred_sp_elem = merge_type_evidence(&inferred_sp_elem, p_ty);
              }
              let sp_ty = if needed > 0 {
                merge_type_evidence(&spread_list.ty, &Arc::new(CalcitTypeAnnotation::List(inferred_sp_elem)))
              } else {
                spread_list.ty.clone()
              };

              let mut tail_args = Vec::with_capacity(needed);
              for k in 0..needed {
                let p_ty = param_tys[prefix.len() + k].clone();
                tail_args.push(TypedExpr {
                  ty: p_ty,
                  kind: TypedExprKind::CallProc {
                    proc: CalcitProc::NativeListNth,
                    args: vec![
                      TypedExpr {
                        ty: sp_ty.clone(),
                        kind: TypedExprKind::Local {
                          sym: sp_sym.clone(),
                          idx: sp_idx,
                        },
                        location: None,
                      },
                      TypedExpr {
                        ty: Arc::new(CalcitTypeAnnotation::Number),
                        kind: TypedExprKind::Literal(TypedLiteral::Number(k as f64)),
                        location: None,
                      },
                    ],
                  },
                  location: None,
                });
              }

              let ret_ty = expr.ty.clone();
              let sp_ref = TypedExpr {
                ty: sp_ty.clone(),
                kind: TypedExprKind::Local {
                  sym: sp_sym.clone(),
                  idx: sp_idx,
                },
                location: None,
              };
              let spread_binding = TypedParam {
                sym: sp_sym,
                idx: sp_idx,
                ty: sp_ty,
              };
              expr.kind = wrap_spread_bindings_in_source_order(
                target,
                callee_expr,
                prefix,
                spread_binding,
                spread_list,
                move |t, c, mut bound_prefix| {
                  bound_prefix.extend(tail_args);
                  let inner_call = build_spread_call_expr(t, c, bound_prefix, ret_ty.clone());
                  TypedExpr {
                    ty: ret_ty,
                    kind: TypedExprKind::If {
                      cond: Box::new(TypedExpr {
                        ty: Arc::new(CalcitTypeAnnotation::Bool),
                        kind: TypedExprKind::CallProc {
                          proc: CalcitProc::NativeEquals,
                          args: vec![
                            TypedExpr {
                              ty: Arc::new(CalcitTypeAnnotation::Number),
                              kind: TypedExprKind::CallProc {
                                proc: CalcitProc::NativeListCount,
                                args: vec![sp_ref],
                              },
                              location: None,
                            },
                            TypedExpr {
                              ty: Arc::new(CalcitTypeAnnotation::Number),
                              kind: TypedExprKind::Literal(TypedLiteral::Number(needed as f64)),
                              location: None,
                            },
                          ],
                        },
                        location: None,
                      }),
                      then_branch: Box::new(inner_call),
                      else_branch: Box::new(TypedExpr {
                        ty: Arc::new(CalcitTypeAnnotation::Never),
                        kind: TypedExprKind::CallProc {
                          proc: CalcitProc::Raise,
                          args: vec![TypedExpr {
                            ty: Arc::new(CalcitTypeAnnotation::String),
                            kind: TypedExprKind::Literal(TypedLiteral::Str(Arc::from("spread call arity mismatch"))),
                            location: None,
                          }],
                        },
                        location: None,
                      }),
                    },
                    location: None,
                  }
                },
                next_synth_idx,
              );
              return;
            }
            SpreadCallableSig::Fixed(..) => {}
          }
        }
      }

      let key = (callee_ns.clone(), callee_def.clone());
      if let Some(spec) = ctx.variadic_fns.get(&key) {
        pack_variadic_tail_args(args, spec);
      }
    }
    TypedExprKind::JsHostBoundary(_) => {}
  }
}

pub(in crate::perceus_codegen) fn canonicalize_variadic_fn_ty(ty: &Arc<CalcitTypeAnnotation>) -> Arc<CalcitTypeAnnotation> {
  match ty.as_ref() {
    CalcitTypeAnnotation::Fn(sig) => {
      let mut arg_types: Vec<Arc<CalcitTypeAnnotation>> = sig.arg_types.iter().map(canonicalize_variadic_fn_ty).collect();
      if let Some(rt) = &sig.rest_type {
        let inner = canonicalize_variadic_fn_ty(&unwrap_variadic_elem_ty(rt));
        arg_types.push(Arc::new(CalcitTypeAnnotation::List(inner)));
      }
      let return_type = canonicalize_variadic_fn_ty(&sig.return_type);
      let guard = sig.guard.as_ref().map(canonicalize_variadic_fn_ty);
      let cases = if sig.cases.is_empty() {
        sig.cases.clone()
      } else {
        Arc::new(
          sig
            .cases
            .iter()
            .filter_map(|c| {
              let wrapped = Arc::new(CalcitTypeAnnotation::Fn(c.clone()));
              canonicalize_variadic_fn_ty(&wrapped).resolve_to_fn()
            })
            .collect(),
        )
      };
      let mut updated = sig.as_ref().clone();
      updated.arg_types = arg_types;
      updated.return_type = return_type;
      updated.guard = guard;
      updated.cases = cases;
      if updated.rest_type.is_some() {
        updated.rest_type = None;
        updated.runtime_arity = None;
      }
      Arc::new(CalcitTypeAnnotation::Fn(Arc::new(updated)))
    }
    CalcitTypeAnnotation::List(inner) => Arc::new(CalcitTypeAnnotation::List(canonicalize_variadic_fn_ty(inner))),
    CalcitTypeAnnotation::Set(inner) => Arc::new(CalcitTypeAnnotation::Set(canonicalize_variadic_fn_ty(inner))),
    CalcitTypeAnnotation::Ref(inner, note) => Arc::new(CalcitTypeAnnotation::Ref(canonicalize_variadic_fn_ty(inner), *note)),
    CalcitTypeAnnotation::Nullable(inner) => Arc::new(CalcitTypeAnnotation::Nullable(canonicalize_variadic_fn_ty(inner))),
    CalcitTypeAnnotation::Variadic(inner) => Arc::new(CalcitTypeAnnotation::Variadic(canonicalize_variadic_fn_ty(inner))),
    CalcitTypeAnnotation::Map(k, v) => Arc::new(CalcitTypeAnnotation::Map(
      canonicalize_variadic_fn_ty(k),
      canonicalize_variadic_fn_ty(v),
    )),
    CalcitTypeAnnotation::Tuple(items) => Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(
      items.iter().map(canonicalize_variadic_fn_ty).collect(),
    ))),
    CalcitTypeAnnotation::TypeRef(name, args) if !args.is_empty() => Arc::new(CalcitTypeAnnotation::TypeRef(
      name.clone(),
      Arc::new(args.iter().map(canonicalize_variadic_fn_ty).collect()),
    )),
    CalcitTypeAnnotation::OpenFamily(_) => {
      if let Some(unwrapped) = unwrap_schema_alias(ty.as_ref())
        && unwrapped.resolve_to_fn().is_some_and(|s| s.rest_type.is_some())
      {
        canonicalize_variadic_fn_ty(&unwrapped)
      } else {
        ty.clone()
      }
    }
    _ => ty.clone(),
  }
}

pub(in crate::perceus_codegen) fn canonicalize_variadic_types_in_fn(func: &mut TypedFn) {
  for p in &mut func.params {
    p.ty = canonicalize_variadic_fn_ty(&p.ty);
  }
  func.return_ty = canonicalize_variadic_fn_ty(&func.return_ty);
  for e in &mut func.body {
    canonicalize_variadic_types_in_expr(e);
  }
}

pub(in crate::perceus_codegen) fn canonicalize_variadic_types_in_expr(expr: &mut TypedExpr) {
  expr.ty = canonicalize_variadic_fn_ty(&expr.ty);
  match &mut expr.kind {
    TypedExprKind::Literal(_)
    | TypedExprKind::Local { .. }
    | TypedExprKind::GlobalRef { .. }
    | TypedExprKind::TypeValue(_)
    | TypedExprKind::Opaque(_)
    | TypedExprKind::JsHostBoundary(_) => {}
    TypedExprKind::Let { binding, init, body } => {
      binding.ty = canonicalize_variadic_fn_ty(&binding.ty);
      canonicalize_variadic_types_in_expr(init);
      for e in body {
        canonicalize_variadic_types_in_expr(e);
      }
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      canonicalize_variadic_types_in_expr(cond);
      canonicalize_variadic_types_in_expr(then_branch);
      canonicalize_variadic_types_in_expr(else_branch);
    }
    TypedExprKind::ListLiteral { elem_ty, elements } | TypedExprKind::SetLiteral { elem_ty, elements } => {
      *elem_ty = canonicalize_variadic_fn_ty(elem_ty);
      for it in elements {
        canonicalize_variadic_types_in_expr(it);
      }
    }
    TypedExprKind::Do(items) | TypedExprKind::TupleLiteral { elements: items } | TypedExprKind::Recur(items) => {
      for it in items {
        canonicalize_variadic_types_in_expr(it);
      }
    }
    TypedExprKind::TupleNth { tuple, .. }
    | TypedExprKind::StructFieldGet { target: tuple, .. }
    | TypedExprKind::DynBox { value: tuple, .. } => {
      canonicalize_variadic_types_in_expr(tuple);
    }
    TypedExprKind::AnyBox { value, type_key, .. } => {
      if type_key.is_empty()
        && let Ok(key) = calcit_core::calcit::canonical_type_key(&value.ty, None)
      {
        *type_key = Arc::from(key);
      }
      canonicalize_variadic_types_in_expr(value);
    }
    TypedExprKind::AnyDowncast {
      boxed,
      target_ty,
      type_key,
      ..
    } => {
      if type_key.is_empty()
        && let Ok(key) = calcit_core::calcit::canonical_type_key(target_ty, None)
      {
        *type_key = Arc::from(key);
      }
      *target_ty = canonicalize_variadic_fn_ty(target_ty);
      canonicalize_variadic_types_in_expr(boxed);
    }
    TypedExprKind::MapLiteral { key_ty, val_ty, entries } => {
      *key_ty = canonicalize_variadic_fn_ty(key_ty);
      *val_ty = canonicalize_variadic_fn_ty(val_ty);
      for (k, v) in entries {
        canonicalize_variadic_types_in_expr(k);
        canonicalize_variadic_types_in_expr(v);
      }
    }
    TypedExprKind::StructConstruct { fields, .. } => {
      for (_, v) in fields {
        canonicalize_variadic_types_in_expr(v);
      }
    }
    TypedExprKind::StructFieldUpdate { target, updates } => {
      canonicalize_variadic_types_in_expr(target);
      for u in updates {
        canonicalize_variadic_types_in_expr(&mut u.value);
      }
    }
    TypedExprKind::EnumConstruct { payloads, .. }
    | TypedExprKind::CallProc { args: payloads, .. }
    | TypedExprKind::CallDirect { args: payloads, .. } => {
      for p in payloads {
        canonicalize_variadic_types_in_expr(p);
      }
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      canonicalize_variadic_types_in_expr(scrutinee);
      for arm in arms {
        if let calcit_core::typed_ir::TypedMatchPattern::Variant { bindings, .. } = &mut arm.pattern {
          for b in bindings {
            b.ty = canonicalize_variadic_fn_ty(&b.ty);
          }
        }
        canonicalize_variadic_types_in_expr(&mut arm.body);
      }
    }
    TypedExprKind::ResetRef { target, value } => {
      canonicalize_variadic_types_in_expr(target);
      canonicalize_variadic_types_in_expr(value);
    }
    TypedExprKind::CallDynamic { callee, args }
    | TypedExprKind::CallMethod {
      receiver: callee, args, ..
    } => {
      canonicalize_variadic_types_in_expr(callee);
      for a in args {
        canonicalize_variadic_types_in_expr(a);
      }
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      canonicalize_variadic_types_in_expr(trait_ref);
      canonicalize_variadic_types_in_expr(receiver);
      for a in args {
        canonicalize_variadic_types_in_expr(a);
      }
    }
    TypedExprKind::Lambda(inner_fn) => {
      canonicalize_variadic_types_in_fn(inner_fn);
    }
  }
}

pub(in crate::perceus_codegen) fn canonicalize_variadic_fn_types_in_program(program: &mut TypedProgram) {
  for ext_ty in program.external_schemas.values_mut() {
    *ext_ty = canonicalize_variadic_fn_ty(ext_ty);
  }
  for module in program.modules.values_mut() {
    for def in module.defs.values_mut() {
      if !matches!(def.kind, TypedDefKind::TraitDef(_)) {
        def.schema = canonicalize_variadic_fn_ty(&def.schema);
      }
      match &mut def.kind {
        TypedDefKind::Function(tf) => canonicalize_variadic_types_in_fn(tf),
        TypedDefKind::GlobalRef { init, value_ty } => {
          *value_ty = canonicalize_variadic_fn_ty(value_ty);
          canonicalize_variadic_types_in_expr(init);
        }
        TypedDefKind::Const(e) => canonicalize_variadic_types_in_expr(e),
        TypedDefKind::ImplDef(impl_def) => {
          for (_, m_expr) in &mut impl_def.methods {
            canonicalize_variadic_types_in_expr(m_expr);
          }
        }
        TypedDefKind::StructDef(_) | TypedDefKind::EnumDef(_) | TypedDefKind::TraitDef(_) => {}
      }
    }
  }
}
