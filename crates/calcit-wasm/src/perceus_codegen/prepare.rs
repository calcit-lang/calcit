//! Pre-Perceus `TypedProgram` preparation passes: enum folding, HTTP/realtime scoping,
//! variadic call desugaring, polymorphic monomorphization, core def pulling, and HOF specialization.

use super::*;

pub(super) fn collect_direct_def_refs_in_typed_expr(expr: &TypedExpr, out: &mut HashSet<(Arc<str>, Arc<str>)>) {
  match &expr.kind {
    TypedExprKind::GlobalRef { ns, def, .. } => {
      out.insert((ns.clone(), def.clone()));
    }
    TypedExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } => {
      out.insert((callee_ns.clone(), callee_def.clone()));
      for a in args {
        collect_direct_def_refs_in_typed_expr(a, out);
      }
    }
    TypedExprKind::Let { init, body, .. } => {
      collect_direct_def_refs_in_typed_expr(init, out);
      for e in body {
        collect_direct_def_refs_in_typed_expr(e, out);
      }
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      collect_direct_def_refs_in_typed_expr(cond, out);
      collect_direct_def_refs_in_typed_expr(then_branch, out);
      collect_direct_def_refs_in_typed_expr(else_branch, out);
    }
    TypedExprKind::Do(items)
    | TypedExprKind::ListLiteral { elements: items, .. }
    | TypedExprKind::SetLiteral { elements: items, .. }
    | TypedExprKind::TupleLiteral { elements: items }
    | TypedExprKind::Recur(items)
    | TypedExprKind::EnumConstruct { payloads: items, .. }
    | TypedExprKind::CallProc { args: items, .. } => {
      for it in items {
        collect_direct_def_refs_in_typed_expr(it, out);
      }
    }
    TypedExprKind::TupleNth { tuple: inner, .. }
    | TypedExprKind::StructFieldGet { target: inner, .. }
    | TypedExprKind::DynBox { value: inner, .. }
    | TypedExprKind::AnyBox { value: inner, .. }
    | TypedExprKind::AnyDowncast { boxed: inner, .. } => {
      collect_direct_def_refs_in_typed_expr(inner, out);
    }
    TypedExprKind::MapLiteral { entries, .. } => {
      for (k, v) in entries {
        collect_direct_def_refs_in_typed_expr(k, out);
        collect_direct_def_refs_in_typed_expr(v, out);
      }
    }
    TypedExprKind::StructConstruct { fields, .. } => {
      for (_, v) in fields {
        collect_direct_def_refs_in_typed_expr(v, out);
      }
    }
    TypedExprKind::StructFieldUpdate { target, updates } => {
      collect_direct_def_refs_in_typed_expr(target, out);
      for u in updates {
        collect_direct_def_refs_in_typed_expr(&u.value, out);
      }
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      collect_direct_def_refs_in_typed_expr(scrutinee, out);
      for arm in arms {
        collect_direct_def_refs_in_typed_expr(&arm.body, out);
      }
    }
    TypedExprKind::ResetRef { target, value } => {
      collect_direct_def_refs_in_typed_expr(target, out);
      collect_direct_def_refs_in_typed_expr(value, out);
    }
    TypedExprKind::CallDynamic { callee, args }
    | TypedExprKind::CallMethod {
      receiver: callee, args, ..
    } => {
      collect_direct_def_refs_in_typed_expr(callee, out);
      for a in args {
        collect_direct_def_refs_in_typed_expr(a, out);
      }
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      collect_direct_def_refs_in_typed_expr(trait_ref, out);
      collect_direct_def_refs_in_typed_expr(receiver, out);
      for a in args {
        collect_direct_def_refs_in_typed_expr(a, out);
      }
    }
    TypedExprKind::Lambda(inner_fn) => {
      for e in &inner_fn.body {
        collect_direct_def_refs_in_typed_expr(e, out);
      }
    }
    TypedExprKind::Literal(_)
    | TypedExprKind::Local { .. }
    | TypedExprKind::TypeValue(_)
    | TypedExprKind::Opaque(_)
    | TypedExprKind::JsHostBoundary(_) => {}
  }
}

pub(super) fn fold_static_enum_matches_in_expr(expr: &mut TypedExpr, known_unit_variants: &mut HashMap<(Arc<str>, u16), EdnTag>) {
  match &mut expr.kind {
    TypedExprKind::Let { binding, init, body } => {
      fold_static_enum_matches_in_expr(init, known_unit_variants);
      let key = (binding.sym.clone(), binding.idx);
      let prev = if let TypedExprKind::EnumConstruct { variant, payloads, .. } = &init.kind
        && payloads.is_empty()
      {
        known_unit_variants.insert(key.clone(), variant.clone())
      } else {
        known_unit_variants.remove(&key)
      };
      for e in body {
        fold_static_enum_matches_in_expr(e, known_unit_variants);
      }
      match prev {
        Some(v) => {
          known_unit_variants.insert(key, v);
        }
        None => {
          known_unit_variants.remove(&key);
        }
      }
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      fold_static_enum_matches_in_expr(scrutinee, known_unit_variants);
      let known_tag = match &scrutinee.kind {
        TypedExprKind::Local { sym, idx } => known_unit_variants.get(&(sym.clone(), *idx)).cloned(),
        TypedExprKind::EnumConstruct { variant, payloads, .. } if payloads.is_empty() => Some(variant.clone()),
        _ => None,
      };
      if let Some(tag) = known_tag
        && let Some(matched_idx) = arms.iter().position(|arm| match &arm.pattern {
          calcit_core::typed_ir::TypedMatchPattern::Variant {
            tag: arm_tag, bindings, ..
          } => *arm_tag == tag && bindings.is_empty(),
          calcit_core::typed_ir::TypedMatchPattern::Wildcard => true,
        })
      {
        let mut chosen = arms.swap_remove(matched_idx).body;
        fold_static_enum_matches_in_expr(&mut chosen, known_unit_variants);
        *expr = chosen;
        return;
      }
      for arm in arms {
        let shadowed = match &arm.pattern {
          calcit_core::typed_ir::TypedMatchPattern::Variant { bindings, .. } => bindings
            .iter()
            .map(|b| {
              let k = (b.sym.clone(), b.idx);
              let prev = known_unit_variants.remove(&k);
              (k, prev)
            })
            .collect::<Vec<_>>(),
          calcit_core::typed_ir::TypedMatchPattern::Wildcard => Vec::new(),
        };
        fold_static_enum_matches_in_expr(&mut arm.body, known_unit_variants);
        for (k, prev) in shadowed {
          match prev {
            Some(v) => {
              known_unit_variants.insert(k, v);
            }
            None => {
              known_unit_variants.remove(&k);
            }
          }
        }
      }
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      fold_static_enum_matches_in_expr(cond, known_unit_variants);
      fold_static_enum_matches_in_expr(then_branch, known_unit_variants);
      fold_static_enum_matches_in_expr(else_branch, known_unit_variants);
    }
    TypedExprKind::Do(items)
    | TypedExprKind::ListLiteral { elements: items, .. }
    | TypedExprKind::SetLiteral { elements: items, .. }
    | TypedExprKind::TupleLiteral { elements: items }
    | TypedExprKind::Recur(items) => {
      for e in items {
        fold_static_enum_matches_in_expr(e, known_unit_variants);
      }
    }
    TypedExprKind::CallDirect { args, .. } | TypedExprKind::CallProc { args, .. } => {
      for a in args {
        fold_static_enum_matches_in_expr(a, known_unit_variants);
      }
    }
    TypedExprKind::CallDynamic { callee, args }
    | TypedExprKind::CallMethod {
      receiver: callee, args, ..
    } => {
      fold_static_enum_matches_in_expr(callee, known_unit_variants);
      for a in args {
        fold_static_enum_matches_in_expr(a, known_unit_variants);
      }
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      fold_static_enum_matches_in_expr(trait_ref, known_unit_variants);
      fold_static_enum_matches_in_expr(receiver, known_unit_variants);
      for a in args {
        fold_static_enum_matches_in_expr(a, known_unit_variants);
      }
    }
    TypedExprKind::MapLiteral { entries, .. } => {
      for (k, v) in entries {
        fold_static_enum_matches_in_expr(k, known_unit_variants);
        fold_static_enum_matches_in_expr(v, known_unit_variants);
      }
    }
    TypedExprKind::StructConstruct { fields, .. } => {
      for (_, v) in fields {
        fold_static_enum_matches_in_expr(v, known_unit_variants);
      }
    }
    TypedExprKind::TupleNth { tuple: inner, .. }
    | TypedExprKind::StructFieldGet { target: inner, .. }
    | TypedExprKind::DynBox { value: inner, .. }
    | TypedExprKind::AnyBox { value: inner, .. }
    | TypedExprKind::AnyDowncast { boxed: inner, .. } => {
      fold_static_enum_matches_in_expr(inner, known_unit_variants);
    }
    TypedExprKind::StructFieldUpdate { target, updates } => {
      fold_static_enum_matches_in_expr(target, known_unit_variants);
      for u in updates {
        fold_static_enum_matches_in_expr(&mut u.value, known_unit_variants);
      }
    }
    TypedExprKind::ResetRef { target, value } => {
      fold_static_enum_matches_in_expr(target, known_unit_variants);
      fold_static_enum_matches_in_expr(value, known_unit_variants);
    }
    TypedExprKind::EnumConstruct { payloads, .. } => {
      for p in payloads {
        fold_static_enum_matches_in_expr(p, known_unit_variants);
      }
    }
    TypedExprKind::Lambda(inner) => {
      let mut lambda_known = HashMap::new();
      for e in &mut inner.body {
        fold_static_enum_matches_in_expr(e, &mut lambda_known);
      }
    }
    TypedExprKind::Literal(_)
    | TypedExprKind::Local { .. }
    | TypedExprKind::GlobalRef { .. }
    | TypedExprKind::TypeValue(_)
    | TypedExprKind::Opaque(_)
    | TypedExprKind::JsHostBoundary(_) => {}
  }
}

pub(super) fn fold_static_enum_matches_in_typed_program(program: &mut TypedProgram) {
  for module in program.modules.values_mut() {
    for def in module.defs.values_mut() {
      let mut known = HashMap::new();
      match &mut def.kind {
        TypedDefKind::Function(tf) => {
          for e in &mut tf.body {
            fold_static_enum_matches_in_expr(e, &mut known);
          }
        }
        TypedDefKind::GlobalRef { init, .. } => fold_static_enum_matches_in_expr(init, &mut known),
        TypedDefKind::Const(e) => fold_static_enum_matches_in_expr(e, &mut known),
        TypedDefKind::ImplDef(impl_def) => {
          for (_, m) in &mut impl_def.methods {
            fold_static_enum_matches_in_expr(m, &mut known);
          }
        }
        _ => {}
      }
    }
  }
}

pub(super) fn prune_unreachable_http_functions(program: &mut TypedProgram, options: &PerceusWasmOptions) {
  let Some((entry_ns, entry_def)) = options.entry.as_ref() else {
    return;
  };
  let mut reached: HashSet<(Arc<str>, Arc<str>)> = HashSet::new();
  let mut queue: Vec<(Arc<str>, Arc<str>)> = Vec::new();
  let entry_key = (Arc::from(entry_ns.as_str()), Arc::from(entry_def.as_str()));
  if reached.insert(entry_key.clone()) {
    queue.push(entry_key);
  }
  for (ns, module) in &program.modules {
    for (def_name, def) in &module.defs {
      if matches!(
        def.kind,
        TypedDefKind::GlobalRef { .. } | TypedDefKind::Const(_) | TypedDefKind::ImplDef(_)
      ) {
        let key = (ns.clone(), def_name.clone());
        if reached.insert(key.clone()) {
          queue.push(key);
        }
      }
    }
  }
  while let Some((cur_ns, cur_def)) = queue.pop() {
    let Some(def) = program.modules.get(&cur_ns).and_then(|m| m.defs.get(&cur_def)) else {
      continue;
    };
    let mut edges = HashSet::new();
    match &def.kind {
      TypedDefKind::Function(tf) => {
        for e in &tf.body {
          collect_direct_def_refs_in_typed_expr(e, &mut edges);
        }
      }
      TypedDefKind::GlobalRef { init, .. } => collect_direct_def_refs_in_typed_expr(init, &mut edges),
      TypedDefKind::Const(e) => collect_direct_def_refs_in_typed_expr(e, &mut edges),
      TypedDefKind::ImplDef(impl_def) => {
        for (_, m) in &impl_def.methods {
          collect_direct_def_refs_in_typed_expr(m, &mut edges);
        }
      }
      _ => {}
    }
    for edge in edges {
      if reached.insert(edge.clone()) {
        queue.push(edge);
      }
    }
  }
  for (ns, module) in &mut program.modules {
    module.defs.retain(|def_name, def| match &def.kind {
      TypedDefKind::Function(tf) if matches!(tf.export_kind, TypedExportKind::Normal) => {
        reached.contains(&(ns.clone(), def_name.clone()))
      }
      _ => true,
    });
  }
}

pub(super) fn scope_realtime_foreign_exports_and_imports(program: &TypedProgram, options: &PerceusWasmOptions) -> TypedProgram {
  let Some((entry_ns, _)) = options.entry.as_ref() else {
    return program.clone();
  };
  if !options.wasi || options.world != crate::WasiWorld::Realtime || entry_ns.is_empty() {
    return program.clone();
  }
  let is_entry_pkg = |ns: &str| -> bool {
    if let Some(owned) = options.entry_package_namespaces.as_ref() {
      owned.contains(ns)
    } else {
      crate::realtime_server::same_package(ns, entry_ns)
    }
  };
  let has_foreign = program.modules.keys().any(|ns| !is_entry_pkg(ns));
  if !has_foreign {
    return program.clone();
  }

  let mut reached: HashSet<(Arc<str>, Arc<str>)> = HashSet::new();
  let mut queue: Vec<(Arc<str>, Arc<str>)> = Vec::new();
  for (ns, module) in &program.modules {
    let in_entry_pkg = is_entry_pkg(ns);
    for (def_name, def) in &module.defs {
      // Seed entry-package definitions plus all unconditionally retained foreign
      // definitions (such as `defimpl` methods and helper functions) so any foreign
      // `defwasm-export` / `defwasm-import` they call is retained rather than pruned.
      let is_foreign_prunable = !in_entry_pkg
        && matches!(
          &def.kind,
          TypedDefKind::Function(tf)
            if matches!(
              tf.export_kind,
              TypedExportKind::WasmExport { .. } | TypedExportKind::WasmImport { .. }
            )
        );
      if !is_foreign_prunable {
        let key = (ns.clone(), def_name.clone());
        if reached.insert(key.clone()) {
          queue.push(key);
        }
      }
    }
  }
  while let Some((cur_ns, cur_def)) = queue.pop() {
    let Some(def) = program.modules.get(&cur_ns).and_then(|m| m.defs.get(&cur_def)) else {
      continue;
    };
    let mut edges = HashSet::new();
    match &def.kind {
      TypedDefKind::Function(tf) => {
        for e in &tf.body {
          collect_direct_def_refs_in_typed_expr(e, &mut edges);
        }
      }
      TypedDefKind::GlobalRef { init, .. } => collect_direct_def_refs_in_typed_expr(init, &mut edges),
      TypedDefKind::Const(e) => collect_direct_def_refs_in_typed_expr(e, &mut edges),
      TypedDefKind::ImplDef(impl_def) => {
        for (_, m_expr) in &impl_def.methods {
          collect_direct_def_refs_in_typed_expr(m_expr, &mut edges);
        }
      }
      TypedDefKind::StructDef(_) | TypedDefKind::EnumDef(_) | TypedDefKind::TraitDef(_) => {}
    }
    for next in edges {
      if reached.insert(next.clone()) {
        queue.push(next);
      }
    }
  }

  let mut out = program.clone();
  for (ns, module) in &mut out.modules {
    if is_entry_pkg(ns) {
      continue;
    }
    module.defs.retain(|def_name, def| {
      if let TypedDefKind::Function(tf) = &def.kind
        && matches!(
          tf.export_kind,
          TypedExportKind::WasmExport { .. } | TypedExportKind::WasmImport { .. }
        )
      {
        return reached.contains(&(ns.clone(), def_name.clone()));
      }
      true
    });
    for def in module.defs.values_mut() {
      if let TypedDefKind::Function(tf) = &mut def.kind
        && matches!(tf.export_kind, TypedExportKind::WasmExport { .. })
      {
        tf.export_kind = TypedExportKind::Normal;
      }
    }
  }
  out
}

// ---------------------------------------------------------------------------
// Pre-Perceus TypedProgram Preparation: Variadic Desugaring & Monomorphization
// ---------------------------------------------------------------------------

#[derive(Clone)]
pub(super) struct VariadicFnSpec {
  fixed_param_tys: Vec<Arc<CalcitTypeAnnotation>>,
  fixed_arity: usize,
  rest_elem_ty: Arc<CalcitTypeAnnotation>,
}

#[derive(Default)]
pub(super) struct VariadicRewriteCtx {
  variadic_fns: HashMap<(Arc<str>, Arc<str>), VariadicFnSpec>,
  raw_variadic_fn_tys: HashMap<(Arc<str>, Arc<str>), Arc<CalcitTypeAnnotation>>,
  fixed_fn_arities: FnParamSigMap,
  fixed_fn_tys: HashMap<(Arc<str>, Arc<str>), Arc<CalcitTypeAnnotation>>,
  variadic_methods: HashMap<(String, String), VariadicFnSpec>,
  variadic_methods_by_name: HashMap<String, Vec<VariadicFnSpec>>,
}

impl VariadicRewriteCtx {
  fn register_variadic_method(&mut self, owners: &[String], clean_method: &str, spec: VariadicFnSpec) {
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

pub(super) fn unwrap_variadic_elem_ty(rt: &Arc<CalcitTypeAnnotation>) -> Arc<CalcitTypeAnnotation> {
  if let CalcitTypeAnnotation::Variadic(inner) = rt.as_ref() {
    inner.clone()
  } else {
    rt.clone()
  }
}

pub(super) fn extract_rest_elem_ty(rest_param_ty: &CalcitTypeAnnotation, schema: &CalcitTypeAnnotation) -> Arc<CalcitTypeAnnotation> {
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

pub(super) fn make_plain_fn_ty(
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

pub(super) fn build_or_preserve_raw_variadic_fn_ty(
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

pub(super) fn collect_nominal_owner_keys(ns: &str, ty: &CalcitTypeAnnotation, out: &mut Vec<String>) {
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
    CalcitTypeAnnotation::Trait(t) | CalcitTypeAnnotation::DynTrait(t) => push_key(t.name.ref_str(), out),
    CalcitTypeAnnotation::TraitSet(ts) => {
      for t in ts.iter() {
        push_key(t.name.ref_str(), out);
      }
    }
    CalcitTypeAnnotation::Custom(inner) => {
      if let Some(unwrapped) = unwrap_schema_alias(ty) {
        collect_nominal_owner_keys(ns, unwrapped.as_ref(), out);
      } else {
        let _ = inner;
      }
    }
    _ => {}
  }
}

pub(super) type FnParamSigMap = HashMap<(Arc<str>, Arc<str>), Vec<Arc<CalcitTypeAnnotation>>>;
pub(super) type SelfRecurSpec = (Arc<str>, Arc<str>, Vec<Arc<CalcitTypeAnnotation>>, Arc<CalcitTypeAnnotation>);
pub(super) type TypedLocalEnv = HashMap<(u16, Arc<str>), Vec<Arc<CalcitTypeAnnotation>>>;

pub(super) fn infer_raw_callable_ty(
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

pub(super) fn pack_variadic_tail_args(args: &mut Vec<TypedExpr>, spec: &VariadicFnSpec) {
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

pub(super) enum SpreadCallTarget {
  Direct(Arc<str>, Arc<str>),
  Dynamic,
}

pub(super) enum SpreadCallableSig {
  Variadic(VariadicFnSpec, Arc<CalcitTypeAnnotation>),
  Fixed(Vec<Arc<CalcitTypeAnnotation>>, Arc<CalcitTypeAnnotation>),
}

pub(super) fn build_spread_call_expr(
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

pub(super) fn is_trivial_spread_operand(expr: &TypedExpr) -> bool {
  matches!(
    expr.kind,
    TypedExprKind::Literal(_) | TypedExprKind::Local { .. } | TypedExprKind::GlobalRef { .. }
  )
}

pub(super) fn wrap_spread_bindings_in_source_order(
  target: SpreadCallTarget,
  callee_expr: TypedExpr,
  prefix: Vec<TypedExpr>,
  spread_binding: TypedParam,
  spread_init: TypedExpr,
  build_inner: impl FnOnce(SpreadCallTarget, TypedExpr, Vec<TypedExpr>) -> TypedExpr,
  next_synth_idx: &mut u16,
) -> TypedExprKind {
  let mut bindings: Vec<(TypedParam, TypedExpr)> = Vec::new();

  let bound_callee = match target {
    SpreadCallTarget::Dynamic if !is_trivial_spread_operand(&callee_expr) => {
      let c_idx = *next_synth_idx;
      *next_synth_idx = next_synth_idx.wrapping_add(1);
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
      let a_idx = *next_synth_idx;
      *next_synth_idx = next_synth_idx.wrapping_add(1);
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

pub(super) fn rewrite_variadic_calls_in_fn(func: &mut TypedFn, self_variadic: Option<&VariadicFnSpec>, ctx: &VariadicRewriteCtx) {
  let mut next_synth_idx: u16 = 60_000;
  let mut local_env = TypedLocalEnv::new();
  for p in &func.params {
    local_env.entry((p.idx, p.sym.clone())).or_default().push(p.ty.clone());
  }
  for expr in &mut func.body {
    rewrite_variadic_calls_in_expr(expr, self_variadic, ctx, &mut local_env, &mut next_synth_idx);
  }
}

pub(super) fn rewrite_variadic_calls_in_expr(
  expr: &mut TypedExpr,
  self_variadic: Option<&VariadicFnSpec>,
  ctx: &VariadicRewriteCtx,
  local_env: &mut TypedLocalEnv,
  next_synth_idx: &mut u16,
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
      if let Some(stack) = local_env.get_mut(&key) {
        stack.pop();
      }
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
    TypedExprKind::EnumConstruct { payloads, .. } | TypedExprKind::CallProc { args: payloads, .. } => {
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
          if let Some(stack) = local_env.get_mut(&key) {
            stack.pop();
          }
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
        if let Some(stack) = local_env.get_mut(&key) {
          stack.pop();
        }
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
      for a in args.iter_mut() {
        rewrite_variadic_calls_in_expr(a, self_variadic, ctx, local_env, next_synth_idx);
      }
      if callee_ns.as_ref() == "calcit.core" && matches!(callee_def.as_ref(), "&call-spread" | "apply") && args.len() >= 2 {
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
                let sp_idx = *next_synth_idx;
                *next_synth_idx = next_synth_idx.wrapping_add(1);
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
              let sp_idx = *next_synth_idx;
              *next_synth_idx = next_synth_idx.wrapping_add(1);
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

pub(super) fn canonicalize_variadic_fn_ty(ty: &Arc<CalcitTypeAnnotation>) -> Arc<CalcitTypeAnnotation> {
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
    CalcitTypeAnnotation::Nullable(inner, origin) => {
      Arc::new(CalcitTypeAnnotation::Nullable(canonicalize_variadic_fn_ty(inner), *origin))
    }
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
    CalcitTypeAnnotation::Custom(_) => {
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

pub(super) fn canonicalize_variadic_types_in_fn(func: &mut TypedFn) {
  for p in &mut func.params {
    p.ty = canonicalize_variadic_fn_ty(&p.ty);
  }
  func.return_ty = canonicalize_variadic_fn_ty(&func.return_ty);
  for e in &mut func.body {
    canonicalize_variadic_types_in_expr(e);
  }
}

pub(super) fn canonicalize_variadic_types_in_expr(expr: &mut TypedExpr) {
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

pub(super) fn canonicalize_variadic_fn_types_in_program(program: &mut TypedProgram) {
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

pub(super) fn ty_contains_fn(ty: &CalcitTypeAnnotation) -> bool {
  if let Some(expanded) = unwrap_schema_alias(ty) {
    return ty_contains_fn(expanded.as_ref());
  }
  if let CalcitTypeAnnotation::TypeSlot(slot) = ty {
    return resolve_type_slot(slot.as_ref()).is_some_and(|resolved| ty_contains_fn(resolved.as_ref()));
  }
  match ty {
    CalcitTypeAnnotation::Fn(_) => true,
    CalcitTypeAnnotation::List(inner)
    | CalcitTypeAnnotation::Set(inner)
    | CalcitTypeAnnotation::Ref(inner, _)
    | CalcitTypeAnnotation::Nullable(inner, _)
    | CalcitTypeAnnotation::Variadic(inner) => ty_contains_fn(inner.as_ref()),
    CalcitTypeAnnotation::Map(k, v) => ty_contains_fn(k.as_ref()) || ty_contains_fn(v.as_ref()),
    CalcitTypeAnnotation::Tuple(items) | CalcitTypeAnnotation::TypeRef(_, items) => {
      items.iter().any(|item| ty_contains_fn(item.as_ref()))
    }
    _ => false,
  }
}

pub(super) fn clean_type_var_name(name: &str) -> &str {
  let src = if name.starts_with("#lexical:") {
    name.split_once('\0').map_or(name, |(_, source)| source)
  } else {
    name
  };
  src.trim_start_matches('\'')
}

pub(super) fn ty_has_poly_or_any_enum(ty: &CalcitTypeAnnotation) -> bool {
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
    | CalcitTypeAnnotation::Nullable(inner, _)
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

pub(super) fn is_polymorphic_template_def(def: &TypedDef, func: &TypedFn) -> bool {
  if !matches!(func.export_kind, TypedExportKind::Normal) {
    return false;
  }
  if def.schema.resolve_to_fn().is_some_and(|sig| !sig.generics.is_empty()) {
    return true;
  }
  func.params.iter().any(|p| ty_has_poly_or_any_enum(p.ty.as_ref())) || ty_has_poly_or_any_enum(func.return_ty.as_ref())
}

pub(super) fn unify_poly_pattern(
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

pub(super) fn sub_mono_ty(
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
    CalcitTypeAnnotation::Nullable(inner, origin) => Arc::new(CalcitTypeAnnotation::Nullable(sub_mono_ty(inner, bindings), *origin)),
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

pub(super) fn mangle_mono_ty(ty: &CalcitTypeAnnotation) -> String {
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

pub(super) fn mono_type_nesting_depth(ty: &CalcitTypeAnnotation) -> usize {
  match ty {
    CalcitTypeAnnotation::List(inner)
    | CalcitTypeAnnotation::Set(inner)
    | CalcitTypeAnnotation::Ref(inner, _)
    | CalcitTypeAnnotation::Nullable(inner, _)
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

pub(super) fn is_polymorphic_local_lambda(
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

pub(super) fn typed_expr_contains_recur(expr: &TypedExpr) -> bool {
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

pub(super) fn try_inline_fn_map_expr(expr: &mut TypedExpr) {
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

pub(super) fn strip_noop_local_refs_in_expr(expr: &mut TypedExpr, target_idx: u16, target_sym: &Arc<str>) {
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

pub(super) fn strip_noop_local_refs_in_block(stmts: &mut Vec<TypedExpr>, target_idx: u16, target_sym: &Arc<str>) {
  if stmts.len() > 1 {
    let last = stmts.pop().unwrap();
    stmts.retain(|stmt| !matches!(&stmt.kind, TypedExprKind::Local { idx, sym } if *idx == target_idx && sym == target_sym));
    stmts.push(last);
  }
  for stmt in stmts.iter_mut() {
    strip_noop_local_refs_in_expr(stmt, target_idx, target_sym);
  }
}

pub(super) fn expr_references_local(expr: &TypedExpr, target_idx: u16, target_sym: &Arc<str>) -> bool {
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

pub(super) type LocalEnvDepths = HashMap<(u16, Arc<str>), usize>;
pub(super) type LocalGenericLambdaEnv = HashMap<(u16, Arc<str>), Vec<Option<(Arc<CalcitTypeAnnotation>, TypedFn, LocalEnvDepths)>>>;
pub(super) type LocalCoreAliasEnv = HashMap<(u16, Arc<str>), Vec<Option<(Arc<str>, Arc<str>)>>>;

pub(super) fn collect_free_locals_in_typed_expr(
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

pub(super) fn lambda_captures_unshadowed(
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

type PolyImplMethodMap = HashMap<(String, String), (Arc<str>, Arc<str>)>;

pub(super) struct MonoState<'a> {
  templates: &'a HashMap<(Arc<str>, Arc<str>), TypedDef>,
  poly_impl_methods: &'a PolyImplMethodMap,
  specialized: BTreeMap<(Arc<str>, Arc<str>), TypedDef>,
  worklist: Vec<(Arc<str>, Arc<str>)>,
  active_stack: Vec<(Arc<str>, Arc<str>, usize)>,
  local_generic_lambdas: LocalGenericLambdaEnv,
  local_core_aliases: LocalCoreAliasEnv,
  local_lambda_depth: usize,
  overflow_error: Option<PerceusCodegenError>,
}

fn nominal_base_keys_for_ty(ty: &CalcitTypeAnnotation) -> Vec<String> {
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
          "E_WASM_POLYMORPHIC_GROWTH: `{callee_ns}/{callee_def}` triggers unbounded recursive growing specialization with expanding type arguments"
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
    let self_ctx = (callee_ns.clone(), callee_def.clone(), concrete_param_tys, ret_ty);
    for body_expr in &mut cloned_fn.body {
      self.rewrite_expr(body_expr, &bindings, &mut local_env, Some(&self_ctx));
    }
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

  fn rewrite_expr(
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
            || (ns.as_ref() == "calcit.core" && matches!(def.as_ref(), "slice" | "+")))
        {
          Some((ns.clone(), def.clone()))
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
          if let Some(stack) = local_env.get_mut(&key) {
            stack.pop();
          }
          if let Some(stack) = self.local_core_aliases.get_mut(&key) {
            stack.pop();
          }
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
          if let Some(stack) = local_env.get_mut(&key) {
            stack.pop();
          }
          if let Some(stack) = self.local_generic_lambdas.get_mut(&key) {
            stack.pop();
          }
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
          if let Some(stack) = local_env.get_mut(&key) {
            stack.pop();
          }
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
        expr.ty = merge_type_evidence(&expr.ty, &merge_type_evidence(&then_branch.ty, &else_branch.ty));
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
            if let Some(stack) = local_env.get_mut(&key) {
              stack.pop();
            }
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
          if let Some(stack) = local_env.get_mut(&key) {
            stack.pop();
          }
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
            for (p_ty, a) in sig.arg_types.iter().zip(args.iter()) {
              unify_poly_pattern(p_ty.as_ref(), &a.ty, &mut inner_bindings);
            }
          }
          for (p, a) in tmpl_lfn.params.iter().zip(args.iter()) {
            unify_poly_pattern(p.ty.as_ref(), &a.ty, &mut inner_bindings);
          }
          for (p, a) in tmpl_lfn.params.iter().zip(args.iter()) {
            unify_poly_pattern(p.ty.as_ref(), &a.ty, &mut inner_bindings);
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
            if let Some(stack) = local_env.get_mut(&key) {
              stack.pop();
            }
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
        // Adapt a local alias to variadic `calcit.core/+` passed as a unary callback to `map`/`&list:map`.
        if callee_ns.as_ref() == "calcit.core"
          && matches!(callee_def.as_ref(), "map" | "&list:map")
          && args.len() == 2
          && let TypedExprKind::Local { idx, sym } = &args[1].kind
          && self
            .local_core_aliases
            .get(&(*idx, sym.clone()))
            .and_then(|s| s.last())
            .and_then(|o| o.as_ref())
            .is_some_and(|(ns, def)| ns.as_ref() == "calcit.core" && def.as_ref() == "+")
        {
          let elem_ty = extract_list_elem_type(args[0].ty.as_ref()).unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Number));
          let p_sym: Arc<str> = Arc::from("__plus_unary_x");
          let p_idx = 59_500u16;
          args[1] = TypedExpr {
            ty: Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
              generics: Arc::new(Vec::new()),
              where_bounds: Arc::new(Vec::new()),
              arg_types: vec![elem_ty.clone()],
              rest_type: None,
              return_type: elem_ty.clone(),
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
              return_ty: elem_ty.clone(),
              body: vec![TypedExpr {
                ty: elem_ty,
                kind: TypedExprKind::Local { sym: p_sym, idx: p_idx },
                location: None,
              }],
              export_kind: TypedExportKind::Normal,
              is_async: false,
            }),
            location: None,
          };
        }
        // Specialize local polymorphic lambdas passed as callbacks to core higher-order calls.
        if self.local_lambda_depth < 8
          && callee_ns.as_ref() == "calcit.core"
          && args.len() >= 2
          && matches!(
            callee_def.as_ref(),
            "map" | "&list:map" | "filter" | "&list:filter" | "any?" | "every?" | "mapcat" | "flat-map" | "each" | "for-each"
          )
        {
          let coll_ty = args[0].ty.clone();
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
            self.try_specialize_local_lambda_expr(&mut args[1], &[elem_ty], bindings, local_env);
          }
        }
        let arg_tys: Vec<Arc<CalcitTypeAnnotation>> = args.iter().map(|a| a.ty.clone()).collect();
        if callee_ns.as_ref() == "calcit.core"
          && callee_def.as_ref() == "map"
          && args.len() == 2
          && let Some((impl_ns, tmpl_def)) = self.lookup_poly_impl_method(&args[0].ty, "map")
          && let Some((spec_def, spec_ret)) = self.instantiate_call(&impl_ns, &tmpl_def, self_owner, &arg_tys)
        {
          *callee_ns = impl_ns;
          *callee_def = spec_def;
          expr.ty = merge_type_evidence(&expr.ty, &spec_ret);
        } else if let Some((spec_def, spec_ret)) = self.instantiate_call(callee_ns, callee_def, self_owner, &arg_tys) {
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
      for (p_ty, a_ty) in sig.arg_types.iter().zip(expected_arg_tys.iter()) {
        unify_poly_pattern(p_ty.as_ref(), a_ty, &mut inner_bindings);
      }
    }
    for (p, a_ty) in tmpl_lfn.params.iter().zip(expected_arg_tys.iter()) {
      unify_poly_pattern(p.ty.as_ref(), a_ty, &mut inner_bindings);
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
      if let Some(stack) = local_env.get_mut(&key) {
        stack.pop();
      }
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

/// Single source of truth for `calcit.core` direct calls lowered inline by `emit_core_call`.
/// Both `is_perceus_core_intrinsic` and `emit_core_call` dispatch through this enum so they
/// cannot silently drift out of sync.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CoreCallIntrinsic {
  BufferToUtf8,
  Le,
  Ge,
  NotEq,
  NonNil,
  Add,
  Mul,
  Sub,
  Div,
  Lt,
  Gt,
  Eq,
  Inc,
  Dec,
  Negate,
  Abs,
  Min,
  Max,
  ListQuote,
  Sin,
  Cos,
  Round,
  Floor,
  Ceil,
  Sqrt,
  Rem,
  AssertEq,
  ContainsField,
  TryStructAssoc,
  Count,
  Empty,
  Append,
  Prepend,
  Nth,
  Get,
  Assoc,
  Dissoc,
  ContainsIn,
  Contains,
  Includes,
  Include,
  Exclude,
  Map,
  AndThen,
  Every,
  Any,
  Filter,
  Reduce,
  FnCall,
  First,
  Last,
  Rest,
  Reverse,
  PairsMap,
  Slice,
  Subs,
  Replace,
  Trim,
  Blank,
  StartsWith,
  EndsWith,
  StripPrefix,
  StripSuffix,
  Concat,
  Union,
  Difference,
  Intersection,
  Merge,
  Str,
  StrSpaced,
  InternalStrSpaced,
  ToString,
  Pow,
  IsInteger,
  StdioLine,
  RefNew,
  Deref,
  Reset,
  Swap,
  IsRef,
  OptionOkOr,
  OptionOrResultMethod,
  CollectionEmpty,
  StrEmpty,
  NumberEmpty,
  CollectionMax,
  CollectionMin,
  StrFindIndex,
  CharFromCode,
  GetCharCode,
  Mapcat,
  Identity,
  SliceList,
  SliceString,
  Compare,
  Hash,
  Range,
  Repeat,
  Sort,
  SortBy,
  Butlast,
  Find,
  FindIndex,
  MapIndexed,
  Each,
  DestructList,
  DestructSet,
  DestructMap,
  DestructStr,
  ParseFloat,
  Keys,
  FilterMapKv,
  ToPairs,
  JoinString,
  Split,
  SplitLines,
  TupleConstruct,
  TupleNth,
  Update,
  BufferToUtf8Alias,
  StrToUtf8Bytes,
  StrUtf8ByteCount,
  DecodeMapAs,
  TryParseCirruEdnAs,
  NumberConvert,
  AssertNumeric,
  ApplyProc,
}

impl CoreCallIntrinsic {
  pub(super) fn from_name(name: &str) -> Option<Self> {
    match name {
      "buffer:to-utf8" => Some(Self::BufferToUtf8),
      "&<=" | "<=" => Some(Self::Le),
      "&>=" | ">=" => Some(Self::Ge),
      "&!=" | "!=" | "not=" | "/=" => Some(Self::NotEq),
      "non-nil?" => Some(Self::NonNil),
      "+" => Some(Self::Add),
      "*" => Some(Self::Mul),
      "-" => Some(Self::Sub),
      "/" => Some(Self::Div),
      "<" => Some(Self::Lt),
      ">" => Some(Self::Gt),
      "=" => Some(Self::Eq),
      "inc" => Some(Self::Inc),
      "dec" => Some(Self::Dec),
      "negate" => Some(Self::Negate),
      "abs" => Some(Self::Abs),
      "min" => Some(Self::Min),
      "max" => Some(Self::Max),
      "'" => Some(Self::ListQuote),
      "sin" => Some(Self::Sin),
      "cos" => Some(Self::Cos),
      "round" => Some(Self::Round),
      "floor" => Some(Self::Floor),
      "ceil" => Some(Self::Ceil),
      "sqrt" => Some(Self::Sqrt),
      "rem" => Some(Self::Rem),
      "assert=" => Some(Self::AssertEq),
      "contains-field?" | "internal/&core-contains-field-struct-impl" => Some(Self::ContainsField),
      "try-struct-assoc" => Some(Self::TryStructAssoc),
      "count"
      | "len"
      | "internal/&core-len-list-impl"
      | "internal/&core-len-map-impl"
      | "internal/&core-len-set-impl"
      | "internal/&core-len-string-impl"
      | "internal/&core-countable-list-impl"
      | "internal/&core-countable-map-impl"
      | "internal/&core-countable-set-impl"
      | "internal/&core-countable-string-impl"
      | "internal/&core-countable-struct-impl" => Some(Self::Count),
      "empty?" => Some(Self::Empty),
      "append" => Some(Self::Append),
      "prepend" => Some(Self::Prepend),
      "nth" => Some(Self::Nth),
      "get" => Some(Self::Get),
      "assoc" => Some(Self::Assoc),
      "dissoc" => Some(Self::Dissoc),
      "contains-in?" => Some(Self::ContainsIn),
      "contains?" | "contains-index?" => Some(Self::Contains),
      "includes?" => Some(Self::Includes),
      "include" => Some(Self::Include),
      "exclude" => Some(Self::Exclude),
      "map" | "&list:map" => Some(Self::Map),
      "and-then" => Some(Self::AndThen),
      "every?" => Some(Self::Every),
      "any?" => Some(Self::Any),
      "filter" | "&list:filter" => Some(Self::Filter),
      "reduce" | "foldl" => Some(Self::Reduce),
      "&fn:call" => Some(Self::FnCall),
      "first" => Some(Self::First),
      "last" => Some(Self::Last),
      "rest" => Some(Self::Rest),
      "reverse" => Some(Self::Reverse),
      "pairs-map" => Some(Self::PairsMap),
      "slice" => Some(Self::Slice),
      "subs" => Some(Self::Subs),
      "replace" => Some(Self::Replace),
      "trim" => Some(Self::Trim),
      "blank?" => Some(Self::Blank),
      "starts-with?" => Some(Self::StartsWith),
      "ends-with?" => Some(Self::EndsWith),
      "strip-prefix" => Some(Self::StripPrefix),
      "strip-suffix" => Some(Self::StripSuffix),
      "concat" => Some(Self::Concat),
      "union" => Some(Self::Union),
      "difference" => Some(Self::Difference),
      "intersection" => Some(Self::Intersection),
      "merge" => Some(Self::Merge),
      "str" => Some(Self::Str),
      "str-spaced" => Some(Self::StrSpaced),
      "&str-spaced" => Some(Self::InternalStrSpaced),
      "to-string" => Some(Self::ToString),
      "pow" => Some(Self::Pow),
      "integer?" => Some(Self::IsInteger),
      "println" | "echo" | "eprintln" => Some(Self::StdioLine),
      "ref" => Some(Self::RefNew),
      "deref" => Some(Self::Deref),
      "reset!" => Some(Self::Reset),
      "swap!" => Some(Self::Swap),
      "ref?" => Some(Self::IsRef),
      "option:ok-or" => Some(Self::OptionOkOr),
      "option:some?" | "option:none?" | "option:unwrap" | "option:unwrap-or" | "option:map" | "option:and-then" | "option:or-else"
      | "option:filter" | "result:ok?" | "result:err?" | "result:unwrap" | "result:unwrap-or" | "result:map" | "result:and-then"
      | "result:map-err" | "result:or-else" => Some(Self::OptionOrResultMethod),
      "&list:empty" | "&set:empty" | "&map:empty" => Some(Self::CollectionEmpty),
      "&str:empty" => Some(Self::StrEmpty),
      "&number:empty" => Some(Self::NumberEmpty),
      "&list:max" | "&set:max" => Some(Self::CollectionMax),
      "&list:min" | "&set:min" => Some(Self::CollectionMin),
      "str-find-index" => Some(Self::StrFindIndex),
      "char-from-code" => Some(Self::CharFromCode),
      "get-char-code" => Some(Self::GetCharCode),
      "mapcat" | "flat-map" => Some(Self::Mapcat),
      "identity" => Some(Self::Identity),
      "internal/&slice-list" => Some(Self::SliceList),
      "internal/&slice-string" => Some(Self::SliceString),
      "compare" | "&compare" => Some(Self::Compare),
      "hash" | "&hash" => Some(Self::Hash),
      "range" => Some(Self::Range),
      "repeat" => Some(Self::Repeat),
      "sort" => Some(Self::Sort),
      "sort-by" | "&list:sort-by" => Some(Self::SortBy),
      "butlast" => Some(Self::Butlast),
      "find" => Some(Self::Find),
      "find-index" => Some(Self::FindIndex),
      "map-indexed" => Some(Self::MapIndexed),
      "each" => Some(Self::Each),
      "destruct-list" => Some(Self::DestructList),
      "destruct-set" => Some(Self::DestructSet),
      "destruct-map" => Some(Self::DestructMap),
      "destruct-str" => Some(Self::DestructStr),
      "parse-float" => Some(Self::ParseFloat),
      "keys" => Some(Self::Keys),
      "filter-map-kv" => Some(Self::FilterMapKv),
      "to-pairs" => Some(Self::ToPairs),
      "join-string" => Some(Self::JoinString),
      "split" => Some(Self::Split),
      "split-lines" => Some(Self::SplitLines),
      "&tuple" => Some(Self::TupleConstruct),
      "&tuple:nth" => Some(Self::TupleNth),
      "update" => Some(Self::Update),
      "buffer->utf8" => Some(Self::BufferToUtf8Alias),
      "str:to-utf8-bytes" | "&buffer:from-utf8" => Some(Self::StrToUtf8Bytes),
      "str:utf8-byte-count" => Some(Self::StrUtf8ByteCount),
      "decode-map-as" => Some(Self::DecodeMapAs),
      "try-parse-cirru-edn-as" => Some(Self::TryParseCirruEdnAs),
      "number->int8" | "number->int16" | "number->int32" | "number->int64" | "number->uint8" | "number->uint16" | "number->uint32"
      | "number->uint64" | "number->float32" | "number->float64" => Some(Self::NumberConvert),
      "&assert-numeric" => Some(Self::AssertNumeric),
      "&apply-proc" => Some(Self::ApplyProc),
      _ => None,
    }
  }
}

pub(super) fn is_perceus_core_intrinsic(name: &str) -> bool {
  // Pre-pass / CallDirect-dispatch intrinsics handled outside `emit_core_call`:
  // - `nil->option`: lowered directly in `CallDirect` dispatch before `user_fns`
  // - `apply` / `&call-spread`: rewritten in `rewrite_variadic_calls_in_expr`
  matches!(name, "nil->option" | "apply" | "&call-spread")
    || CoreCallIntrinsic::from_name(name).is_some()
    || crate::perceus_codecs::is_codec_core_intrinsic(name)
    || crate::perceus_component::is_wasi_core_intrinsic(name)
}

pub(super) fn pull_reachable_core_defs_for_perceus(out: &mut TypedProgram) {
  let Ok(compiled) = calcit_core::program::clone_reachable_compiled_program_snapshot() else {
    return;
  };
  let Some(core_file) = compiled.get("calcit.core") else {
    return;
  };
  let core_ns: Arc<str> = Arc::from("calcit.core");

  let mut refs: HashSet<(Arc<str>, Arc<str>)> = HashSet::new();
  for module in out.modules.values() {
    for def in module.defs.values() {
      match &def.kind {
        TypedDefKind::Function(tf) => {
          for e in &tf.body {
            collect_direct_def_refs_in_typed_expr(e, &mut refs);
          }
        }
        TypedDefKind::GlobalRef { init, .. } => {
          collect_direct_def_refs_in_typed_expr(init, &mut refs);
        }
        TypedDefKind::Const(init) => {
          collect_direct_def_refs_in_typed_expr(init, &mut refs);
        }
        TypedDefKind::ImplDef(imp) => {
          for (_, m_expr) in &imp.methods {
            collect_direct_def_refs_in_typed_expr(m_expr, &mut refs);
          }
        }
        _ => {}
      }
    }
  }

  let mut worklist: Vec<Arc<str>> = refs
    .into_iter()
    .filter(|(ns, def)| ns.as_ref() == "calcit.core" && !is_perceus_core_intrinsic(def.as_ref()))
    .map(|(_, def)| def)
    .collect();
  worklist.sort();
  worklist.dedup();

  let mut visited: HashSet<Arc<str>> = out
    .modules
    .get("calcit.core")
    .map(|m| m.defs.keys().cloned().collect())
    .unwrap_or_default();
  let mut pulled: BTreeMap<Arc<str>, TypedDef> = BTreeMap::new();

  while let Some(def_name) = worklist.pop() {
    if !visited.insert(def_name.clone()) {
      continue;
    }
    let Some(entry) = core_file.defs.get(def_name.as_ref()) else {
      continue;
    };
    let Ok(lowered) = calcit_core::typed_ir::lower_definition(&core_ns, &def_name, entry, &compiled) else {
      continue;
    };
    let TypedDefKind::Function(ref tf) = lowered.kind else {
      continue;
    };
    let mut sub_refs: HashSet<(Arc<str>, Arc<str>)> = HashSet::new();
    for e in &tf.body {
      collect_direct_def_refs_in_typed_expr(e, &mut sub_refs);
    }
    for (ns, sub_def) in sub_refs {
      if ns.as_ref() == "calcit.core" && !is_perceus_core_intrinsic(sub_def.as_ref()) && !visited.contains(&sub_def) {
        worklist.push(sub_def);
      }
    }
    pulled.insert(def_name, lowered);
  }

  if !pulled.is_empty() {
    let core_mod = out
      .modules
      .entry(core_ns.clone())
      .or_insert_with(|| calcit_core::typed_ir::TypedModule {
        namespace: core_ns,
        defs: BTreeMap::new(),
      });
    for (name, def) in pulled {
      core_mod.defs.entry(name).or_insert(def);
    }
  }
}

pub(super) fn expr_contains_nil_predicate(expr: &TypedExpr) -> bool {
  match &expr.kind {
    TypedExprKind::CallProc {
      proc: CalcitProc::NilQuestion,
      ..
    } => true,
    TypedExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } => {
      (callee_ns.as_ref() == "calcit.core" && matches!(callee_def.as_ref(), "nil?" | "non-nil?"))
        || args.iter().any(expr_contains_nil_predicate)
    }
    TypedExprKind::Local { .. }
    | TypedExprKind::Literal(_)
    | TypedExprKind::GlobalRef { .. }
    | TypedExprKind::TypeValue(_)
    | TypedExprKind::Opaque(_)
    | TypedExprKind::JsHostBoundary(_) => false,
    TypedExprKind::Let { init, body, .. } => expr_contains_nil_predicate(init) || body.iter().any(expr_contains_nil_predicate),
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => expr_contains_nil_predicate(cond) || expr_contains_nil_predicate(then_branch) || expr_contains_nil_predicate(else_branch),
    TypedExprKind::Do(items)
    | TypedExprKind::Recur(items)
    | TypedExprKind::ListLiteral { elements: items, .. }
    | TypedExprKind::SetLiteral { elements: items, .. }
    | TypedExprKind::TupleLiteral { elements: items }
    | TypedExprKind::EnumConstruct { payloads: items, .. }
    | TypedExprKind::CallProc { args: items, .. } => items.iter().any(expr_contains_nil_predicate),
    TypedExprKind::MapLiteral { entries, .. } => entries
      .iter()
      .any(|(k, v)| expr_contains_nil_predicate(k) || expr_contains_nil_predicate(v)),
    TypedExprKind::TupleNth { tuple, .. }
    | TypedExprKind::StructFieldGet { target: tuple, .. }
    | TypedExprKind::DynBox { value: tuple, .. }
    | TypedExprKind::AnyBox { value: tuple, .. }
    | TypedExprKind::AnyDowncast { boxed: tuple, .. } => expr_contains_nil_predicate(tuple),
    TypedExprKind::StructConstruct { fields, .. } => fields.iter().any(|(_, v)| expr_contains_nil_predicate(v)),
    TypedExprKind::StructFieldUpdate { target, updates } => {
      expr_contains_nil_predicate(target) || updates.iter().any(|u| expr_contains_nil_predicate(&u.value))
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      expr_contains_nil_predicate(scrutinee) || arms.iter().any(|arm| expr_contains_nil_predicate(&arm.body))
    }
    TypedExprKind::ResetRef { target, value } => expr_contains_nil_predicate(target) || expr_contains_nil_predicate(value),
    TypedExprKind::Lambda(lfn) => lfn.body.iter().any(expr_contains_nil_predicate),
    TypedExprKind::CallDynamic { callee, args } => expr_contains_nil_predicate(callee) || args.iter().any(expr_contains_nil_predicate),
    TypedExprKind::CallMethod { receiver, args, .. } => {
      expr_contains_nil_predicate(receiver) || args.iter().any(expr_contains_nil_predicate)
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      expr_contains_nil_predicate(trait_ref) || expr_contains_nil_predicate(receiver) || args.iter().any(expr_contains_nil_predicate)
    }
  }
}

pub(super) fn check_no_poly_nil_spread_in_expr(
  expr: &TypedExpr,
  caller: &str,
  poly_nil_defs: &HashSet<(Arc<str>, Arc<str>)>,
) -> Result<(), PerceusCodegenError> {
  match &expr.kind {
    TypedExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } => {
      if callee_ns.as_ref() == "calcit.core"
        && matches!(callee_def.as_ref(), "&call-spread" | "apply")
        && let Some(first) = args.first()
        && let TypedExprKind::GlobalRef {
          ns: target_ns,
          def: target_def,
          ..
        } = &first.kind
        && poly_nil_defs.contains(&(target_ns.clone(), target_def.clone()))
      {
        return Err(PerceusCodegenError::new(
          caller.to_owned(),
          format!(
            "E_WASM_NIL_TYPE_EVIDENCE: `{target_ns}/{target_def}` cannot be called through a spread call before its generic argument type is known"
          ),
        ));
      }
      for a in args {
        check_no_poly_nil_spread_in_expr(a, caller, poly_nil_defs)?;
      }
    }
    TypedExprKind::Let { init, body, .. } => {
      check_no_poly_nil_spread_in_expr(init, caller, poly_nil_defs)?;
      for e in body {
        check_no_poly_nil_spread_in_expr(e, caller, poly_nil_defs)?;
      }
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      check_no_poly_nil_spread_in_expr(cond, caller, poly_nil_defs)?;
      check_no_poly_nil_spread_in_expr(then_branch, caller, poly_nil_defs)?;
      check_no_poly_nil_spread_in_expr(else_branch, caller, poly_nil_defs)?;
    }
    TypedExprKind::Do(items)
    | TypedExprKind::Recur(items)
    | TypedExprKind::ListLiteral { elements: items, .. }
    | TypedExprKind::SetLiteral { elements: items, .. }
    | TypedExprKind::TupleLiteral { elements: items }
    | TypedExprKind::EnumConstruct { payloads: items, .. }
    | TypedExprKind::CallProc { args: items, .. } => {
      for it in items {
        check_no_poly_nil_spread_in_expr(it, caller, poly_nil_defs)?;
      }
    }
    TypedExprKind::MapLiteral { entries, .. } => {
      for (k, v) in entries {
        check_no_poly_nil_spread_in_expr(k, caller, poly_nil_defs)?;
        check_no_poly_nil_spread_in_expr(v, caller, poly_nil_defs)?;
      }
    }
    TypedExprKind::TupleNth { tuple, .. }
    | TypedExprKind::StructFieldGet { target: tuple, .. }
    | TypedExprKind::DynBox { value: tuple, .. }
    | TypedExprKind::AnyBox { value: tuple, .. }
    | TypedExprKind::AnyDowncast { boxed: tuple, .. } => {
      check_no_poly_nil_spread_in_expr(tuple, caller, poly_nil_defs)?;
    }
    TypedExprKind::StructConstruct { fields, .. } => {
      for (_, v) in fields {
        check_no_poly_nil_spread_in_expr(v, caller, poly_nil_defs)?;
      }
    }
    TypedExprKind::StructFieldUpdate { target, updates } => {
      check_no_poly_nil_spread_in_expr(target, caller, poly_nil_defs)?;
      for u in updates {
        check_no_poly_nil_spread_in_expr(&u.value, caller, poly_nil_defs)?;
      }
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      check_no_poly_nil_spread_in_expr(scrutinee, caller, poly_nil_defs)?;
      for arm in arms {
        check_no_poly_nil_spread_in_expr(&arm.body, caller, poly_nil_defs)?;
      }
    }
    TypedExprKind::ResetRef { target, value } => {
      check_no_poly_nil_spread_in_expr(target, caller, poly_nil_defs)?;
      check_no_poly_nil_spread_in_expr(value, caller, poly_nil_defs)?;
    }
    TypedExprKind::Lambda(lfn) => {
      for e in &lfn.body {
        check_no_poly_nil_spread_in_expr(e, caller, poly_nil_defs)?;
      }
    }
    TypedExprKind::CallDynamic { callee, args } => {
      check_no_poly_nil_spread_in_expr(callee, caller, poly_nil_defs)?;
      for a in args {
        check_no_poly_nil_spread_in_expr(a, caller, poly_nil_defs)?;
      }
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      check_no_poly_nil_spread_in_expr(receiver, caller, poly_nil_defs)?;
      for a in args {
        check_no_poly_nil_spread_in_expr(a, caller, poly_nil_defs)?;
      }
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      check_no_poly_nil_spread_in_expr(trait_ref, caller, poly_nil_defs)?;
      check_no_poly_nil_spread_in_expr(receiver, caller, poly_nil_defs)?;
      for a in args {
        check_no_poly_nil_spread_in_expr(a, caller, poly_nil_defs)?;
      }
    }
    TypedExprKind::Local { .. }
    | TypedExprKind::Literal(_)
    | TypedExprKind::GlobalRef { .. }
    | TypedExprKind::TypeValue(_)
    | TypedExprKind::Opaque(_)
    | TypedExprKind::JsHostBoundary(_) => {}
  }
  Ok(())
}

pub(super) fn validate_no_polymorphic_nil_spread_calls(program: &TypedProgram) -> Result<(), PerceusCodegenError> {
  let mut poly_nil_defs: HashSet<(Arc<str>, Arc<str>)> = HashSet::new();
  for (ns, module) in &program.modules {
    for (def_name, def) in &module.defs {
      if let TypedDefKind::Function(tf) = &def.kind
        && is_polymorphic_template_def(def, tf)
        && tf.body.iter().any(expr_contains_nil_predicate)
      {
        poly_nil_defs.insert((ns.clone(), def_name.clone()));
      }
    }
  }
  if poly_nil_defs.is_empty() {
    return Ok(());
  }
  for (ns, module) in &program.modules {
    for (def_name, def) in &module.defs {
      let caller = format!("{ns}/{def_name}");
      match &def.kind {
        TypedDefKind::Function(tf) => {
          for e in &tf.body {
            check_no_poly_nil_spread_in_expr(e, &caller, &poly_nil_defs)?;
          }
        }
        TypedDefKind::GlobalRef { init, .. } => {
          check_no_poly_nil_spread_in_expr(init, &caller, &poly_nil_defs)?;
        }
        TypedDefKind::Const(init) => {
          check_no_poly_nil_spread_in_expr(init, &caller, &poly_nil_defs)?;
        }
        TypedDefKind::ImplDef(impl_def) => {
          for (_, m_expr) in &impl_def.methods {
            check_no_poly_nil_spread_in_expr(m_expr, &caller, &poly_nil_defs)?;
          }
        }
        _ => {}
      }
    }
  }
  Ok(())
}

pub(super) fn prepare_typed_program_for_perceus(program: &TypedProgram) -> Result<TypedProgram, PerceusCodegenError> {
  let mut out = program.clone();
  pull_reachable_core_defs_for_perceus(&mut out);
  validate_no_polymorphic_nil_spread_calls(&out)?;

  // Phase 1a: Variadic rest parameter desugaring (`rest_param` -> trailing `List<T>` param)
  // across top-level functions, closures, and trait/impl methods, plus call-site packing
  // (`CallDirect`, `CallDynamic`, `CallMethod`, `TraitCall`, `Recur`) and general
  // `&call-spread` / `apply` lowering (both direct and dynamic callees across all prefix arities).
  let mut ctx = VariadicRewriteCtx::default();

  for (ns, module) in &out.modules {
    for (def_name, def) in &module.defs {
      if let TypedDefKind::TraitDef(ct) = &def.kind {
        let short_trait = ct.name.ref_str().trim_start_matches('.').trim_start_matches(':').to_owned();
        let owner_keys = [
          format!("{ns}/{def_name}"),
          format!("{ns}/{short_trait}"),
          def_name.to_string(),
          short_trait,
        ];
        for (m_tag, m_ty) in ct.methods.iter().zip(ct.method_types.iter()) {
          if let Some(sig) = m_ty.resolve_to_fn()
            && let Some(rt) = &sig.rest_type
          {
            let clean_m = m_tag.ref_str().trim_start_matches('.').trim_start_matches(':').to_owned();
            let non_recv_tys: Vec<Arc<CalcitTypeAnnotation>> = sig.arg_types.iter().skip(1).cloned().collect();
            let spec = VariadicFnSpec {
              fixed_arity: non_recv_tys.len(),
              fixed_param_tys: non_recv_tys,
              rest_elem_ty: unwrap_variadic_elem_ty(rt),
            };
            ctx.register_variadic_method(&owner_keys, &clean_m, spec);
          }
        }
      }
    }
  }

  for (ns, module) in &mut out.modules {
    for (def_name, def) in &mut module.defs {
      if let TypedDefKind::Function(tf) = &mut def.kind {
        if let Some(mut rp) = tf.rest_param.take() {
          let elem_ty = extract_rest_elem_ty(rp.ty.as_ref(), def.schema.as_ref());
          let fixed_param_tys: Vec<Arc<CalcitTypeAnnotation>> = tf.params.iter().map(|p| p.ty.clone()).collect();
          let fixed_arity = fixed_param_tys.len();
          let raw_fn_ty = build_or_preserve_raw_variadic_fn_ty(def.schema.as_ref(), &fixed_param_tys, &elem_ty, &tf.return_ty);
          ctx.raw_variadic_fn_tys.insert((ns.clone(), def_name.clone()), raw_fn_ty);
          rp.ty = Arc::new(CalcitTypeAnnotation::List(elem_ty.clone()));
          tf.params.push(rp);
          ctx.variadic_fns.insert(
            (ns.clone(), def_name.clone()),
            VariadicFnSpec {
              fixed_param_tys,
              fixed_arity,
              rest_elem_ty: elem_ty,
            },
          );
        } else if !matches!(tf.export_kind, TypedExportKind::WasmImport { .. } | TypedExportKind::JsFfi { .. }) {
          let param_tys: Vec<Arc<CalcitTypeAnnotation>> = tf.params.iter().map(|p| p.ty.clone()).collect();
          let fn_ty = if def.schema.resolve_to_fn().is_some() {
            def.schema.clone()
          } else {
            make_plain_fn_ty(param_tys.clone(), None, tf.return_ty.clone())
          };
          ctx.fixed_fn_tys.insert((ns.clone(), def_name.clone()), fn_ty);
          ctx.fixed_fn_arities.insert((ns.clone(), def_name.clone()), param_tys);
        } else if let TypedExportKind::WasmImport { module, symbol } = &mut tf.export_kind
          && module.is_empty()
          && let Some(calcit_core::Calcit::List(items)) = calcit_core::program::lookup_def_code(ns, def_name)
        {
          let mut str_args = items.iter().skip(3).filter_map(|it| {
            if let calcit_core::Calcit::Str(s) = it {
              Some(s.to_string())
            } else {
              None
            }
          });
          if let Some(m) = str_args.next() {
            *module = m;
          }
          if let Some(s) = str_args.next() {
            *symbol = s;
          }
        }
      }
    }
  }

  for (ns, module) in &mut out.modules {
    for (def_name, def) in &mut module.defs {
      if let TypedDefKind::ImplDef(impl_def) = &mut def.kind {
        let mut base_owners: Vec<String> = Vec::new();
        if let Some((type_short, trait_short)) = def_name.split_once(':') {
          base_owners.push(type_short.to_owned());
          base_owners.push(format!("{ns}/{type_short}"));
          base_owners.push(trait_short.to_owned());
          base_owners.push(format!("{ns}/{trait_short}"));
        }
        let raw_impl_name = impl_def.name.ref_str().trim_start_matches('.').trim_start_matches(':').to_owned();
        if !raw_impl_name.is_empty() {
          base_owners.push(format!("{ns}/{raw_impl_name}"));
          base_owners.push(raw_impl_name);
        }
        if let Some(origin) = &impl_def.origin {
          let origin_short = origin.name.ref_str().trim_start_matches('.').trim_start_matches(':').to_owned();
          base_owners.push(format!("{ns}/{origin_short}"));
          base_owners.push(origin_short);
        }

        for (m_tag, m_expr) in &mut impl_def.methods {
          let clean_m = m_tag.ref_str().trim_start_matches('.').trim_start_matches(':').to_owned();
          if let Some(origin) = &impl_def.origin
            && let Some((_, trait_m_ty)) = origin
              .methods
              .iter()
              .zip(origin.method_types.iter())
              .find(|(tm, _)| tm.ref_str().trim_start_matches('.').trim_start_matches(':') == clean_m)
            && m_expr.ty.resolve_to_fn().is_none_or(|s| s.rest_type.is_none())
            && trait_m_ty.resolve_to_fn().is_some_and(|s| s.rest_type.is_some())
          {
            m_expr.ty = trait_m_ty.clone();
          }

          let mut owners = base_owners.clone();
          let method_spec = match &m_expr.kind {
            TypedExprKind::Lambda(lfn) => {
              if let Some(recv_p) = lfn.params.first() {
                collect_nominal_owner_keys(ns, recv_p.ty.as_ref(), &mut owners);
              }
              lfn.rest_param.as_ref().map(|rp| {
                let elem_ty = extract_rest_elem_ty(rp.ty.as_ref(), m_expr.ty.as_ref());
                let non_recv_tys: Vec<Arc<CalcitTypeAnnotation>> = lfn.params.iter().skip(1).map(|p| p.ty.clone()).collect();
                VariadicFnSpec {
                  fixed_arity: non_recv_tys.len(),
                  fixed_param_tys: non_recv_tys,
                  rest_elem_ty: elem_ty,
                }
              })
            }
            TypedExprKind::GlobalRef { ns: g_ns, def: g_def, .. } => {
              ctx.variadic_fns.get(&(g_ns.clone(), g_def.clone())).map(|fn_spec| {
                if let Some(recv_ty) = fn_spec.fixed_param_tys.first() {
                  collect_nominal_owner_keys(ns, recv_ty.as_ref(), &mut owners);
                }
                let non_recv_tys: Vec<Arc<CalcitTypeAnnotation>> = fn_spec.fixed_param_tys.iter().skip(1).cloned().collect();
                VariadicFnSpec {
                  fixed_arity: non_recv_tys.len(),
                  fixed_param_tys: non_recv_tys,
                  rest_elem_ty: fn_spec.rest_elem_ty.clone(),
                }
              })
            }
            _ => None,
          };
          if let Some(spec) = method_spec {
            ctx.register_variadic_method(&owners, &clean_m, spec);
          }
        }
      }
    }
  }

  for (ns, module) in &mut out.modules {
    for (def_name, def) in &mut module.defs {
      match &mut def.kind {
        TypedDefKind::Function(tf) => {
          let self_var = ctx.variadic_fns.get(&(ns.clone(), def_name.clone()));
          rewrite_variadic_calls_in_fn(tf, self_var, &ctx);
        }
        TypedDefKind::GlobalRef { init, .. } => {
          let mut synth = 60_000u16;
          let mut local_env = TypedLocalEnv::new();
          rewrite_variadic_calls_in_expr(init, None, &ctx, &mut local_env, &mut synth);
        }
        TypedDefKind::Const(e) => {
          let mut synth = 60_000u16;
          let mut local_env = TypedLocalEnv::new();
          rewrite_variadic_calls_in_expr(e, None, &ctx, &mut local_env, &mut synth);
        }
        TypedDefKind::ImplDef(impl_def) => {
          let mut synth = 60_000u16;
          for (_, m_expr) in &mut impl_def.methods {
            let mut local_env = TypedLocalEnv::new();
            rewrite_variadic_calls_in_expr(m_expr, None, &ctx, &mut local_env, &mut synth);
          }
        }
        _ => {}
      }
    }
  }

  // Phase 1b: Canonicalize all remaining variadic `Fn` type annotations (`rest_type: Some(...)`
  // -> trailing `List<T>` argument + `rest_type: None`) across definitions, parameters, and
  // expressions, while keeping `TraitDef` `CalcitTrait` signatures untouched so `dyn Trait`
  // continues to reject non-object-safe variadic trait methods.
  // Phase 1b: Canonicalize variadic fn types, and eta-expand concrete `calcit.core` GlobalRefs
  // BEFORE monomorphization so higher-order references like `(filter xs non-nil?)` turn into
  // `(filter xs (fn (x) (non-nil? x)))` and get monomorphized cleanly by `MonoState`.
  canonicalize_variadic_fn_types_in_program(&mut out);
  eta_expand_core_fn_global_refs_in_program(&mut out);

  // Phase 2: Call-site monomorphization of `:generics` / `TypeVar` / `AnyEnum` helper functions
  // and polymorphic `defimpl` methods (such as GAT `Mappable` on generic structs).
  let mut templates: HashMap<(Arc<str>, Arc<str>), TypedDef> = HashMap::new();
  let mut poly_impl_methods: PolyImplMethodMap = HashMap::new();
  for (ns, module) in &out.modules {
    for (def_name, def) in &module.defs {
      match &def.kind {
        TypedDefKind::Function(tf) if is_polymorphic_template_def(def, tf) => {
          templates.insert((ns.clone(), def_name.clone()), def.clone());
        }
        TypedDefKind::ImplDef(impl_def) => {
          for (m_tag, m_expr) in &impl_def.methods {
            if let TypedExprKind::Lambda(lfn) = &m_expr.kind {
              let synth_name: Arc<str> = Arc::from(format!("&impl_method:{def_name}:{}", m_tag.ref_str()));
              let synth_def = TypedDef {
                ns: ns.clone(),
                name: synth_name.clone(),
                schema: m_expr.ty.clone(),
                effects: def.effects,
                kind: TypedDefKind::Function((*lfn).clone()),
              };
              if is_polymorphic_template_def(&synth_def, lfn)
                && let Some(first_param) = lfn.params.first()
              {
                let clean_method = m_tag.ref_str().trim_start_matches('.').trim_start_matches(':').to_owned();
                let keys = nominal_base_keys_for_ty(first_param.ty.as_ref());
                if !keys.is_empty() {
                  for key in keys {
                    poly_impl_methods.insert((key.clone(), clean_method.clone()), (ns.clone(), synth_name.clone()));
                    if !key.contains('/') {
                      poly_impl_methods.insert((format!("{ns}/{key}"), clean_method.clone()), (ns.clone(), synth_name.clone()));
                    }
                  }
                  templates.insert((ns.clone(), synth_name), synth_def);
                }
              }
            }
          }
        }
        _ => {}
      }
    }
  }
  let empty_bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();
  let mut mono = MonoState {
    templates: &templates,
    poly_impl_methods: &poly_impl_methods,
    specialized: BTreeMap::new(),
    worklist: Vec::new(),
    active_stack: Vec::new(),
    local_generic_lambdas: HashMap::new(),
    local_core_aliases: HashMap::new(),
    local_lambda_depth: 0,
    overflow_error: None,
  };

  for (ns, module) in &mut out.modules {
    for (def_name, def) in &mut module.defs {
      if templates.contains_key(&(ns.clone(), def_name.clone())) {
        continue;
      }
      match &mut def.kind {
        TypedDefKind::Function(tf) => {
          let mut local_env: HashMap<(u16, Arc<str>), Vec<Arc<CalcitTypeAnnotation>>> = HashMap::new();
          for p in &tf.params {
            local_env.entry((p.idx, p.sym.clone())).or_default().push(p.ty.clone());
          }
          for e in &mut tf.body {
            mono.rewrite_expr(e, &empty_bindings, &mut local_env, None);
          }
        }
        TypedDefKind::GlobalRef { init, .. } => {
          let mut local_env = HashMap::new();
          mono.rewrite_expr(init, &empty_bindings, &mut local_env, None);
        }
        TypedDefKind::Const(e) => {
          let mut local_env = HashMap::new();
          mono.rewrite_expr(e, &empty_bindings, &mut local_env, None);
        }
        TypedDefKind::ImplDef(impl_def) => {
          for (_, m_expr) in &mut impl_def.methods {
            let mut local_env = HashMap::new();
            mono.rewrite_expr(m_expr, &empty_bindings, &mut local_env, None);
          }
        }
        _ => {}
      }
    }
  }

  if let Some(err) = mono.overflow_error {
    return Err(err);
  }
  // Drain worklist (already specialized during instantiate_call, kept for completeness).
  mono.worklist.clear();

  // Remove polymorphic templates and insert concrete specialized clones.
  for (ns, module) in &mut out.modules {
    module
      .defs
      .retain(|def_name, _| !templates.contains_key(&(ns.clone(), def_name.clone())));
  }
  for ((ns, spec_name), spec_def) in mono.specialized {
    if let Some(module) = out.modules.get_mut(&ns) {
      module.defs.insert(spec_name, spec_def);
    }
  }

  specialize_hof_lambda_params_in_program(&mut out);
  Ok(out)
}

pub(super) fn specialize_hof_lambda_params_in_program(program: &mut TypedProgram) {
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
pub(super) fn is_core_def_eta_expandable(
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

pub(super) fn eta_expand_core_fn_global_refs_in_program(program: &mut TypedProgram) {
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

pub(super) fn eta_expand_core_fn_global_refs_in_expr(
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

pub(super) fn specialize_lambda_with_arg_types(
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

pub(super) fn substitute_types_in_expr_simple(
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
      if let Some(stack) = local_env.get_mut(&key) {
        stack.pop();
      }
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

pub(super) fn specialize_hof_lambdas_in_expr(expr: &mut TypedExpr, fn_param_sigs: &FnParamSigMap, local_env: &mut TypedLocalEnv) {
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
      if let Some(stack) = local_env.get_mut(&key) {
        stack.pop();
      }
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
