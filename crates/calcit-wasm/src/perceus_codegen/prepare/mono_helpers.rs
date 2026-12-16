//! Type-variable unification, substitution, and free-local helpers for monomorphization.

use super::*;

pub(in crate::perceus_codegen) fn ty_contains_fn(ty: &CalcitTypeAnnotation) -> bool {
  if let Some(expanded) = unwrap_schema_alias(ty) {
    return ty_contains_fn(expanded.as_ref());
  }
  match ty {
    CalcitTypeAnnotation::Fn(_) => true,
    CalcitTypeAnnotation::List(inner)
    | CalcitTypeAnnotation::Set(inner)
    | CalcitTypeAnnotation::Ref(inner, _)
    | CalcitTypeAnnotation::Nullable(inner)
    | CalcitTypeAnnotation::Variadic(inner) => ty_contains_fn(inner.as_ref()),
    CalcitTypeAnnotation::Map(k, v) => ty_contains_fn(k.as_ref()) || ty_contains_fn(v.as_ref()),
    CalcitTypeAnnotation::Tuple(items) | CalcitTypeAnnotation::TypeRef(_, items) => {
      items.iter().any(|item| ty_contains_fn(item.as_ref()))
    }
    _ => false,
  }
}

pub(in crate::perceus_codegen) fn clean_type_var_name(name: &str) -> &str {
  let src = if name.starts_with("#lexical:") {
    name.split_once('\0').map_or(name, |(_, source)| source)
  } else {
    name
  };
  src.trim_start_matches('\'')
}

pub(in crate::perceus_codegen) fn ty_has_poly_or_any_enum(ty: &CalcitTypeAnnotation) -> bool {
  if is_anonymous_enum_type_or_def(None, ty) {
    return true;
  }
  match ty {
    CalcitTypeAnnotation::TypeVar(_) => true,
    CalcitTypeAnnotation::AssocType(base, _, args) => {
      ty_has_poly_or_any_enum(base.as_ref()) || args.iter().any(|a| ty_has_poly_or_any_enum(a.as_ref()))
    }
    CalcitTypeAnnotation::List(inner)
    | CalcitTypeAnnotation::Set(inner)
    | CalcitTypeAnnotation::Ref(inner, _)
    | CalcitTypeAnnotation::Nullable(inner)
    | CalcitTypeAnnotation::Variadic(inner) => ty_has_poly_or_any_enum(inner.as_ref()),
    CalcitTypeAnnotation::Map(k, v) => ty_has_poly_or_any_enum(k.as_ref()) || ty_has_poly_or_any_enum(v.as_ref()),
    CalcitTypeAnnotation::Tuple(items)
    | CalcitTypeAnnotation::Struct(_, items)
    | CalcitTypeAnnotation::Enum(_, items)
    | CalcitTypeAnnotation::TypeRef(_, items) => items.iter().any(|it| ty_has_poly_or_any_enum(it.as_ref())),
    CalcitTypeAnnotation::Fn(sig) => {
      !sig.generics.is_empty()
        || sig.arg_types.iter().any(|a| ty_has_poly_or_any_enum(a.as_ref()))
        || ty_has_poly_or_any_enum(sig.return_type.as_ref())
    }
    _ => false,
  }
}

pub(in crate::perceus_codegen) fn is_polymorphic_template_def(def: &TypedDef, func: &TypedFn) -> bool {
  if !matches!(func.export_kind, TypedExportKind::Normal) {
    return false;
  }
  if def.schema.resolve_to_fn().is_some_and(|sig| !sig.generics.is_empty()) {
    return true;
  }
  func.params.iter().any(|p| ty_has_poly_or_any_enum(p.ty.as_ref())) || ty_has_poly_or_any_enum(func.return_ty.as_ref())
}

pub(in crate::perceus_codegen) fn unify_poly_pattern(
  pattern: &CalcitTypeAnnotation,
  actual: &Arc<CalcitTypeAnnotation>,
  bindings: &mut HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>,
) {
  if matches!(
    actual.as_ref(),
    CalcitTypeAnnotation::Never | CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::TypeVar(_)
  ) {
    return;
  }
  match pattern {
    CalcitTypeAnnotation::TypeVar(name) => {
      let clean: Arc<str> = Arc::from(clean_type_var_name(name));
      bindings
        .entry(name.clone())
        .and_modify(|prev| *prev = merge_type_evidence(prev, actual))
        .or_insert_with(|| actual.clone());
      if clean != *name {
        bindings
          .entry(clean)
          .and_modify(|prev| *prev = merge_type_evidence(prev, actual))
          .or_insert_with(|| actual.clone());
      }
    }
    CalcitTypeAnnotation::List(p_inner) => {
      if let Some(a_inner) = extract_list_elem_type(actual.as_ref()) {
        unify_poly_pattern(p_inner.as_ref(), &a_inner, bindings);
      }
    }
    CalcitTypeAnnotation::Set(p_inner) => {
      if let Some(a_inner) = extract_set_elem_type(actual.as_ref()) {
        unify_poly_pattern(p_inner.as_ref(), &a_inner, bindings);
      }
    }
    CalcitTypeAnnotation::Ref(p_inner, _) => {
      if let Some(a_inner) = extract_ref_payload_type(actual.as_ref()) {
        unify_poly_pattern(p_inner.as_ref(), &a_inner, bindings);
      }
    }
    CalcitTypeAnnotation::Map(pk, pv) => {
      if let Some((ak, av)) = extract_map_kv_types(actual.as_ref()) {
        unify_poly_pattern(pk.as_ref(), &ak, bindings);
        unify_poly_pattern(pv.as_ref(), &av, bindings);
      }
    }
    CalcitTypeAnnotation::Tuple(p_items) => {
      if let CalcitTypeAnnotation::Tuple(a_items) = actual.as_ref() {
        for (p, a) in p_items.iter().zip(a_items.iter()) {
          unify_poly_pattern(p.as_ref(), a, bindings);
        }
      }
    }
    CalcitTypeAnnotation::Struct(_, p_args) | CalcitTypeAnnotation::Enum(_, p_args) | CalcitTypeAnnotation::TypeRef(_, p_args) => {
      let a_args = extract_applied_type_args(actual.as_ref());
      for (p, a) in p_args.iter().zip(a_args.iter()) {
        unify_poly_pattern(p.as_ref(), a, bindings);
      }
    }
    CalcitTypeAnnotation::Fn(p_sig) => {
      if let Some(a_sig) = actual.resolve_to_fn() {
        for (p, a) in p_sig.arg_types.iter().zip(a_sig.arg_types.iter()) {
          unify_poly_pattern(p.as_ref(), a, bindings);
        }
        unify_poly_pattern(p_sig.return_type.as_ref(), &a_sig.return_type, bindings);
      }
    }
    _ => {}
  }
}

pub(in crate::perceus_codegen) fn sub_mono_ty(
  ty: &Arc<CalcitTypeAnnotation>,
  bindings: &HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>,
) -> Arc<CalcitTypeAnnotation> {
  if bindings.is_empty() {
    return ty.clone();
  }
  match ty.as_ref() {
    CalcitTypeAnnotation::TypeVar(name) => {
      if let Some(found) = bindings.get(name) {
        return found.clone();
      }
      let clean = clean_type_var_name(name);
      bindings.get(clean).cloned().unwrap_or_else(|| ty.clone())
    }
    CalcitTypeAnnotation::AssocType(base, assoc, args) => {
      let next_base = sub_mono_ty(base, bindings);
      let next_args: Vec<Arc<CalcitTypeAnnotation>> = args.iter().map(|a| sub_mono_ty(a, bindings)).collect();
      CalcitTypeAnnotation::project_associated_type_with_args(next_base, assoc.clone(), Arc::new(next_args))
    }
    CalcitTypeAnnotation::List(inner) => Arc::new(CalcitTypeAnnotation::List(sub_mono_ty(inner, bindings))),
    CalcitTypeAnnotation::Set(inner) => Arc::new(CalcitTypeAnnotation::Set(sub_mono_ty(inner, bindings))),
    CalcitTypeAnnotation::Ref(inner, note) => Arc::new(CalcitTypeAnnotation::Ref(sub_mono_ty(inner, bindings), *note)),
    CalcitTypeAnnotation::Nullable(inner) => Arc::new(CalcitTypeAnnotation::Nullable(sub_mono_ty(inner, bindings))),
    CalcitTypeAnnotation::Variadic(inner) => Arc::new(CalcitTypeAnnotation::Variadic(sub_mono_ty(inner, bindings))),
    CalcitTypeAnnotation::Map(k, v) => Arc::new(CalcitTypeAnnotation::Map(sub_mono_ty(k, bindings), sub_mono_ty(v, bindings))),
    CalcitTypeAnnotation::Tuple(items) => Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(
      items.iter().map(|it| sub_mono_ty(it, bindings)).collect(),
    ))),
    CalcitTypeAnnotation::Struct(def, args) => Arc::new(CalcitTypeAnnotation::Struct(
      def.clone(),
      Arc::new(args.iter().map(|a| sub_mono_ty(a, bindings)).collect()),
    )),
    CalcitTypeAnnotation::Enum(def, args) => Arc::new(CalcitTypeAnnotation::Enum(
      def.clone(),
      Arc::new(args.iter().map(|a| sub_mono_ty(a, bindings)).collect()),
    )),
    CalcitTypeAnnotation::TypeRef(name, args) => Arc::new(CalcitTypeAnnotation::TypeRef(
      name.clone(),
      Arc::new(args.iter().map(|a| sub_mono_ty(a, bindings)).collect()),
    )),
    CalcitTypeAnnotation::Fn(sig) => {
      let mut cloned = sig.as_ref().clone();
      cloned.generics = Arc::new(sig.generics.iter().filter(|g| !bindings.contains_key(*g)).cloned().collect());
      cloned.arg_types = sig.arg_types.iter().map(|a| sub_mono_ty(a, bindings)).collect();
      cloned.rest_type = sig.rest_type.as_ref().map(|r| sub_mono_ty(r, bindings));
      cloned.return_type = sub_mono_ty(&sig.return_type, bindings);
      Arc::new(CalcitTypeAnnotation::Fn(Arc::new(cloned)))
    }
    _ => ty.clone(),
  }
}

pub(in crate::perceus_codegen) fn mangle_mono_ty(ty: &CalcitTypeAnnotation) -> String {
  if let Ok(k) = calcit_core::calcit::canonical_type_key(ty, None) {
    return k
      .chars()
      .map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' })
      .collect();
  }
  format!("{ty:?}")
    .chars()
    .map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' })
    .collect()
}

pub(in crate::perceus_codegen) fn mono_type_nesting_depth(ty: &CalcitTypeAnnotation) -> usize {
  match ty {
    CalcitTypeAnnotation::List(inner)
    | CalcitTypeAnnotation::Set(inner)
    | CalcitTypeAnnotation::Ref(inner, _)
    | CalcitTypeAnnotation::Nullable(inner)
    | CalcitTypeAnnotation::Variadic(inner) => 1 + mono_type_nesting_depth(inner),
    CalcitTypeAnnotation::Map(k, v) => 1 + mono_type_nesting_depth(k).max(mono_type_nesting_depth(v)),
    CalcitTypeAnnotation::Tuple(items) => 1 + items.iter().map(|i| mono_type_nesting_depth(i)).max().unwrap_or(0),
    CalcitTypeAnnotation::Struct(_, args) | CalcitTypeAnnotation::Enum(_, args) | CalcitTypeAnnotation::TypeRef(_, args) => {
      1 + args.iter().map(|a| mono_type_nesting_depth(a)).max().unwrap_or(0)
    }
    CalcitTypeAnnotation::Fn(sig) => {
      let arg_d = sig.arg_types.iter().map(|a| mono_type_nesting_depth(a)).max().unwrap_or(0);
      1 + arg_d.max(mono_type_nesting_depth(&sig.return_type))
    }
    _ => 1,
  }
}

pub(in crate::perceus_codegen) fn is_polymorphic_local_lambda(
  binding_ty: &Arc<CalcitTypeAnnotation>,
  init_ty: &Arc<CalcitTypeAnnotation>,
  func: &TypedFn,
  bindings: &HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>,
) -> bool {
  let sub_binding = sub_mono_ty(binding_ty, bindings);
  let sub_init = sub_mono_ty(init_ty, bindings);
  if sub_binding.resolve_to_fn().is_some_and(|sig| !sig.generics.is_empty())
    || sub_init.resolve_to_fn().is_some_and(|sig| !sig.generics.is_empty())
  {
    return true;
  }
  func.params.iter().any(|p| {
    let sp = sub_mono_ty(&p.ty, bindings);
    ty_has_poly_or_any_enum(sp.as_ref()) || matches!(sp.as_ref(), CalcitTypeAnnotation::Dynamic)
  }) || ty_has_poly_or_any_enum(sub_mono_ty(&func.return_ty, bindings).as_ref())
}

pub(in crate::perceus_codegen) fn typed_expr_contains_recur(expr: &TypedExpr) -> bool {
  match &expr.kind {
    TypedExprKind::Recur { .. } => true,
    TypedExprKind::Do(items) => items.iter().any(typed_expr_contains_recur),
    TypedExprKind::Let { init, body, .. } => typed_expr_contains_recur(init) || body.iter().any(typed_expr_contains_recur),
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => typed_expr_contains_recur(cond) || typed_expr_contains_recur(then_branch) || typed_expr_contains_recur(else_branch),
    TypedExprKind::Match { scrutinee, arms, .. } => {
      typed_expr_contains_recur(scrutinee) || arms.iter().any(|a| typed_expr_contains_recur(&a.body))
    }
    TypedExprKind::CallDirect { args, .. } | TypedExprKind::CallProc { args, .. } => args.iter().any(typed_expr_contains_recur),
    TypedExprKind::CallDynamic { callee, args } => typed_expr_contains_recur(callee) || args.iter().any(typed_expr_contains_recur),
    TypedExprKind::CallMethod { receiver, args, .. } | TypedExprKind::TraitCall { receiver, args, .. } => {
      typed_expr_contains_recur(receiver) || args.iter().any(typed_expr_contains_recur)
    }
    TypedExprKind::Lambda(_) => false,
    _ => false,
  }
}

pub(in crate::perceus_codegen) fn try_inline_fn_map_expr(expr: &mut TypedExpr) {
  let Some(composed_sig) = expr.ty.resolve_to_fn() else {
    return;
  };
  let (f_expr, g_expr) = match &expr.kind {
    TypedExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } if callee_ns.as_ref() == "calcit.core" && callee_def.as_ref() == "&fn:map" && args.len() == 2 => {
      (args[0].clone(), args[1].clone())
    }
    TypedExprKind::CallMethod { receiver, method, args }
      if method.trim_start_matches('.').trim_start_matches(':') == "map"
        && args.len() == 1
        && receiver.ty.resolve_to_fn().is_some() =>
    {
      ((**receiver).clone(), args[0].clone())
    }
    _ => return,
  };
  if composed_sig.arg_types.len() != 1 || composed_sig.rest_type.is_some() {
    return;
  }
  // Only inline pure function references/lambdas so effectful expressions passed to
  // `(&fn:map (make-f) (make-g))` still evaluate eagerly at composition time.
  let is_pure_fn_expr = |e: &TypedExpr| matches!(e.kind, TypedExprKind::GlobalRef { .. } | TypedExprKind::Lambda(_));
  if !is_pure_fn_expr(&f_expr) || !is_pure_fn_expr(&g_expr) {
    return;
  }
  let g_sig = g_expr.ty.resolve_to_fn();
  let f_sig = f_expr.ty.resolve_to_fn();
  let param_ty = g_sig
    .as_ref()
    .and_then(|s| s.arg_types.first().cloned())
    .unwrap_or_else(|| composed_sig.arg_types[0].clone());
  let mid_ty = g_sig
    .as_ref()
    .map(|s| s.return_type.clone())
    .or_else(|| f_sig.as_ref().and_then(|s| s.arg_types.first().cloned()))
    .unwrap_or_else(|| param_ty.clone());
  let ret_ty = composed_sig.return_type.clone();
  let p_sym: Arc<str> = Arc::from("__fnmap_x");
  let p_idx = 59_600u16;
  let x_ref = TypedExpr {
    ty: param_ty.clone(),
    kind: TypedExprKind::Local {
      sym: p_sym.clone(),
      idx: p_idx,
    },
    location: None,
  };
  let g_call = match g_expr.kind {
    TypedExprKind::Lambda(mut g_fn)
      if g_fn.params.len() == 1 && g_fn.rest_param.is_none() && !g_fn.body.iter().any(typed_expr_contains_recur) =>
    {
      TypedExpr {
        ty: mid_ty,
        kind: TypedExprKind::Let {
          binding: g_fn.params.remove(0),
          init: Box::new(x_ref),
          body: g_fn.body,
        },
        location: None,
      }
    }
    TypedExprKind::GlobalRef { ns, def, .. } => TypedExpr {
      ty: mid_ty,
      kind: TypedExprKind::CallDirect {
        callee_ns: ns,
        callee_def: def,
        args: vec![x_ref],
      },
      location: None,
    },
    _ => TypedExpr {
      ty: mid_ty,
      kind: TypedExprKind::CallDynamic {
        callee: Box::new(g_expr),
        args: vec![x_ref],
      },
      location: None,
    },
  };
  let f_call = match f_expr.kind {
    TypedExprKind::Lambda(mut f_fn)
      if f_fn.params.len() == 1 && f_fn.rest_param.is_none() && !f_fn.body.iter().any(typed_expr_contains_recur) =>
    {
      TypedExpr {
        ty: ret_ty.clone(),
        kind: TypedExprKind::Let {
          binding: f_fn.params.remove(0),
          init: Box::new(g_call),
          body: f_fn.body,
        },
        location: None,
      }
    }
    TypedExprKind::GlobalRef { ns, def, .. } => TypedExpr {
      ty: ret_ty.clone(),
      kind: TypedExprKind::CallDirect {
        callee_ns: ns,
        callee_def: def,
        args: vec![g_call],
      },
      location: None,
    },
    _ => TypedExpr {
      ty: ret_ty.clone(),
      kind: TypedExprKind::CallDynamic {
        callee: Box::new(f_expr),
        args: vec![g_call],
      },
      location: None,
    },
  };
  expr.kind = TypedExprKind::Lambda(TypedFn {
    params: vec![calcit_core::typed_ir::TypedParam {
      sym: p_sym,
      idx: p_idx,
      ty: param_ty,
    }],
    rest_param: None,
    return_ty: ret_ty,
    body: vec![f_call],
    export_kind: TypedExportKind::Normal,
    is_async: false,
  });
}

pub(in crate::perceus_codegen) fn strip_noop_local_refs_in_expr(expr: &mut TypedExpr, target_idx: u16, target_sym: &Arc<str>) {
  match &mut expr.kind {
    TypedExprKind::Do(items) => strip_noop_local_refs_in_block(items, target_idx, target_sym),
    TypedExprKind::Let { binding, init, body } => {
      strip_noop_local_refs_in_expr(init, target_idx, target_sym);
      if binding.idx != target_idx || &binding.sym != target_sym {
        strip_noop_local_refs_in_block(body, target_idx, target_sym);
      }
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      strip_noop_local_refs_in_expr(cond, target_idx, target_sym);
      strip_noop_local_refs_in_expr(then_branch, target_idx, target_sym);
      strip_noop_local_refs_in_expr(else_branch, target_idx, target_sym);
    }
    _ => {}
  }
}

pub(in crate::perceus_codegen) fn strip_noop_local_refs_in_block(stmts: &mut Vec<TypedExpr>, target_idx: u16, target_sym: &Arc<str>) {
  if stmts.len() > 1 {
    let last = stmts.pop().unwrap();
    stmts.retain(|stmt| !matches!(&stmt.kind, TypedExprKind::Local { idx, sym } if *idx == target_idx && sym == target_sym));
    stmts.push(last);
  }
  for stmt in stmts.iter_mut() {
    strip_noop_local_refs_in_expr(stmt, target_idx, target_sym);
  }
}

pub(in crate::perceus_codegen) fn expr_references_local(expr: &TypedExpr, target_idx: u16, target_sym: &Arc<str>) -> bool {
  match &expr.kind {
    TypedExprKind::Local { idx, sym } => *idx == target_idx && sym == target_sym,
    TypedExprKind::Literal(_) | TypedExprKind::GlobalRef { .. } | TypedExprKind::TypeValue(_) | TypedExprKind::Opaque(_) => false,
    TypedExprKind::Let { binding, init, body } => {
      if expr_references_local(init, target_idx, target_sym) {
        return true;
      }
      if binding.idx == target_idx && &binding.sym == target_sym {
        return false;
      }
      body.iter().any(|e| expr_references_local(e, target_idx, target_sym))
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      expr_references_local(cond, target_idx, target_sym)
        || expr_references_local(then_branch, target_idx, target_sym)
        || expr_references_local(else_branch, target_idx, target_sym)
    }
    TypedExprKind::Do(items)
    | TypedExprKind::Recur(items)
    | TypedExprKind::ListLiteral { elements: items, .. }
    | TypedExprKind::SetLiteral { elements: items, .. }
    | TypedExprKind::TupleLiteral { elements: items }
    | TypedExprKind::EnumConstruct { payloads: items, .. }
    | TypedExprKind::CallDirect { args: items, .. }
    | TypedExprKind::CallProc { args: items, .. } => items.iter().any(|e| expr_references_local(e, target_idx, target_sym)),
    TypedExprKind::MapLiteral { entries, .. } => entries
      .iter()
      .any(|(k, v)| expr_references_local(k, target_idx, target_sym) || expr_references_local(v, target_idx, target_sym)),
    TypedExprKind::TupleNth { tuple, .. }
    | TypedExprKind::StructFieldGet { target: tuple, .. }
    | TypedExprKind::DynBox { value: tuple, .. }
    | TypedExprKind::AnyBox { value: tuple, .. }
    | TypedExprKind::AnyDowncast { boxed: tuple, .. } => expr_references_local(tuple, target_idx, target_sym),
    TypedExprKind::StructConstruct { fields, .. } => fields.iter().any(|(_, v)| expr_references_local(v, target_idx, target_sym)),
    TypedExprKind::StructFieldUpdate { target, updates } => {
      expr_references_local(target, target_idx, target_sym)
        || updates.iter().any(|u| expr_references_local(&u.value, target_idx, target_sym))
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      if expr_references_local(scrutinee, target_idx, target_sym) {
        return true;
      }
      arms.iter().any(|arm| {
        if let TypedMatchPattern::Variant { bindings, .. } = &arm.pattern
          && bindings.iter().any(|b| b.idx == target_idx && &b.sym == target_sym)
        {
          return false;
        }
        expr_references_local(&arm.body, target_idx, target_sym)
      })
    }
    TypedExprKind::ResetRef { target, value } => {
      expr_references_local(target, target_idx, target_sym) || expr_references_local(value, target_idx, target_sym)
    }
    TypedExprKind::Lambda(lfn) => {
      if lfn.params.iter().any(|p| p.idx == target_idx && &p.sym == target_sym) {
        return false;
      }
      lfn.body.iter().any(|e| expr_references_local(e, target_idx, target_sym))
    }
    TypedExprKind::CallDynamic { callee, args } => {
      expr_references_local(callee, target_idx, target_sym) || args.iter().any(|a| expr_references_local(a, target_idx, target_sym))
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      expr_references_local(receiver, target_idx, target_sym) || args.iter().any(|a| expr_references_local(a, target_idx, target_sym))
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      expr_references_local(trait_ref, target_idx, target_sym)
        || expr_references_local(receiver, target_idx, target_sym)
        || args.iter().any(|a| expr_references_local(a, target_idx, target_sym))
    }
    TypedExprKind::JsHostBoundary(_) => true,
  }
}

pub(in crate::perceus_codegen) type LocalEnvDepths = HashMap<(u16, Arc<str>), usize>;
pub(in crate::perceus_codegen) type LocalGenericLambdaEnv =
  HashMap<(u16, Arc<str>), Vec<Option<(Arc<CalcitTypeAnnotation>, TypedFn, LocalEnvDepths)>>>;
pub(in crate::perceus_codegen) type LocalCoreAliasEnv = HashMap<(u16, Arc<str>), Vec<Option<(Arc<str>, Arc<str>)>>>;

pub(in crate::perceus_codegen) fn collect_free_locals_in_typed_expr(
  expr: &TypedExpr,
  bound: &mut HashSet<(u16, Arc<str>)>,
  out: &mut HashSet<(u16, Arc<str>)>,
) {
  match &expr.kind {
    TypedExprKind::Local { idx, sym } => {
      let k = (*idx, sym.clone());
      if !bound.contains(&k) {
        out.insert(k);
      }
    }
    TypedExprKind::Let { binding, init, body } => {
      collect_free_locals_in_typed_expr(init, bound, out);
      let k = (binding.idx, binding.sym.clone());
      let inserted = bound.insert(k.clone());
      for e in body {
        collect_free_locals_in_typed_expr(e, bound, out);
      }
      if inserted {
        bound.remove(&k);
      }
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      collect_free_locals_in_typed_expr(cond, bound, out);
      collect_free_locals_in_typed_expr(then_branch, bound, out);
      collect_free_locals_in_typed_expr(else_branch, bound, out);
    }
    TypedExprKind::Do(xs)
    | TypedExprKind::Recur(xs)
    | TypedExprKind::ListLiteral { elements: xs, .. }
    | TypedExprKind::SetLiteral { elements: xs, .. }
    | TypedExprKind::TupleLiteral { elements: xs }
    | TypedExprKind::CallProc { args: xs, .. }
    | TypedExprKind::CallDirect { args: xs, .. }
    | TypedExprKind::EnumConstruct { payloads: xs, .. } => {
      for x in xs {
        collect_free_locals_in_typed_expr(x, bound, out);
      }
    }
    TypedExprKind::CallDynamic { callee, args } => {
      collect_free_locals_in_typed_expr(callee, bound, out);
      for a in args {
        collect_free_locals_in_typed_expr(a, bound, out);
      }
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      collect_free_locals_in_typed_expr(receiver, bound, out);
      for a in args {
        collect_free_locals_in_typed_expr(a, bound, out);
      }
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      collect_free_locals_in_typed_expr(trait_ref, bound, out);
      collect_free_locals_in_typed_expr(receiver, bound, out);
      for a in args {
        collect_free_locals_in_typed_expr(a, bound, out);
      }
    }
    TypedExprKind::StructConstruct { fields, .. } => {
      for (_, v) in fields {
        collect_free_locals_in_typed_expr(v, bound, out);
      }
    }
    TypedExprKind::StructFieldGet { target, .. }
    | TypedExprKind::TupleNth { tuple: target, .. }
    | TypedExprKind::DynBox { value: target, .. }
    | TypedExprKind::AnyBox { value: target, .. }
    | TypedExprKind::AnyDowncast { boxed: target, .. } => {
      collect_free_locals_in_typed_expr(target, bound, out);
    }
    TypedExprKind::StructFieldUpdate { target, updates } => {
      collect_free_locals_in_typed_expr(target, bound, out);
      for u in updates {
        collect_free_locals_in_typed_expr(&u.value, bound, out);
      }
    }
    TypedExprKind::MapLiteral { entries, .. } => {
      for (k, v) in entries {
        collect_free_locals_in_typed_expr(k, bound, out);
        collect_free_locals_in_typed_expr(v, bound, out);
      }
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      collect_free_locals_in_typed_expr(scrutinee, bound, out);
      for arm in arms {
        let mut added = Vec::new();
        if let calcit_core::typed_ir::TypedMatchPattern::Variant { bindings, .. } = &arm.pattern {
          for b in bindings {
            let k = (b.idx, b.sym.clone());
            if bound.insert(k.clone()) {
              added.push(k);
            }
          }
        }
        collect_free_locals_in_typed_expr(&arm.body, bound, out);
        for k in added {
          bound.remove(&k);
        }
      }
    }
    TypedExprKind::Lambda(f) => {
      let mut added = Vec::new();
      for p in &f.params {
        let k = (p.idx, p.sym.clone());
        if bound.insert(k.clone()) {
          added.push(k);
        }
      }
      for e in &f.body {
        collect_free_locals_in_typed_expr(e, bound, out);
      }
      for k in added {
        bound.remove(&k);
      }
    }
    TypedExprKind::ResetRef { target, value } => {
      collect_free_locals_in_typed_expr(target, bound, out);
      collect_free_locals_in_typed_expr(value, bound, out);
    }
    TypedExprKind::Literal(_)
    | TypedExprKind::GlobalRef { .. }
    | TypedExprKind::TypeValue(_)
    | TypedExprKind::Opaque(_)
    | TypedExprKind::JsHostBoundary(_) => {}
  }
}

pub(in crate::perceus_codegen) fn lambda_captures_unshadowed(
  lfn: &TypedFn,
  def_depths: &LocalEnvDepths,
  local_env: &HashMap<(u16, Arc<str>), Vec<Arc<CalcitTypeAnnotation>>>,
) -> bool {
  let mut bound: HashSet<(u16, Arc<str>)> = lfn.params.iter().map(|p| (p.idx, p.sym.clone())).collect();
  let mut free = HashSet::new();
  for e in &lfn.body {
    collect_free_locals_in_typed_expr(e, &mut bound, &mut free);
  }
  for k in free {
    let cur_depth = local_env.get(&k).map(Vec::len).unwrap_or(0);
    let def_depth = def_depths.get(&k).copied().unwrap_or(0);
    if cur_depth != def_depth {
      return false;
    }
  }
  true
}
