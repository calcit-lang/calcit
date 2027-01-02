//! Pre-Perceus struct field projection hoisting for [`TypedProgram`].
//!
//! When an owned nominal `Struct` local (e.g. `LruCache`) is never used as a whole
//! escaping value from a block or subexpression onward — only accessed via
//! `StructFieldGet` projections (or static `StructFieldUpdate` chains when a COW
//! collection field is mutated) — and at least one projected reusable heap field
//! (`Map`, `Set`, `List`, `Buffer`, `BufList`, `String`, or nested `Struct`) flows
//! into an in-place-capable consuming operation (or is projected inside a nested
//! `Lambda`), hoisting all projected fields into leading `Let` bindings (`FreshLocalAlloc`)
//! and ending the struct container's lifetime immediately before the consuming operation
//! drops inner field refcounts back to `rc == 1` and unlocks in-place mutation/reuse.

use calcit_core::typed_ir::TypedStructFieldUpdate;

use super::*;

const MAX_ALIAS_UNFOLD_DEPTH: usize = 8;
const MAX_CASCADE_HOIST_ROUNDS: usize = 4;

type LocalKey = (u16, Arc<str>);
type FnKey = (Arc<str>, Arc<str>);
type StructLocalEntry = Option<(Arc<CalcitTypeAnnotation>, CalcitStructDef)>;
type StructLocalEnv = BTreeMap<LocalKey, Vec<StructLocalEntry>>;
type CalleeConsumeMap = HashMap<FnKey, Vec<bool>>;

struct HoistCtx<'a> {
  callee_consumes: &'a CalleeConsumeMap,
  enclosing_recur_consumes: Vec<Vec<bool>>,
}

impl<'a> HoistCtx<'a> {
  fn current_recur_consumes(&self) -> Option<&[bool]> {
    self.enclosing_recur_consumes.last().map(Vec::as_slice)
  }
}

pub(super) fn hoist_struct_field_projections_in_program(program: &mut TypedProgram) {
  let callee_consumes = build_callee_consume_map(program);
  let empty_live: HashSet<LocalKey> = HashSet::new();
  let empty_recur_caps: HashSet<LocalKey> = HashSet::new();

  for (ns, module) in &mut program.modules {
    for (def_name, def) in &mut module.defs {
      let mut synth_idx = calcit_core::typed_ir::FreshLocalAlloc::for_def(def);
      let mut struct_env = StructLocalEnv::new();
      let mut ctx = HoistCtx {
        callee_consumes: &callee_consumes,
        enclosing_recur_consumes: Vec::new(),
      };
      match &mut def.kind {
        TypedDefKind::Function(tf) => {
          let fn_recur = callee_consumes
            .get(&(ns.clone(), def_name.clone()))
            .cloned()
            .unwrap_or_else(|| vec![false; tf.params.len()]);
          ctx.enclosing_recur_consumes.push(fn_recur);
          push_fn_params(&mut struct_env, tf);
          hoist_in_block(
            &mut tf.body,
            &mut struct_env,
            &empty_live,
            &empty_recur_caps,
            &mut ctx,
            &mut synth_idx,
          );
          pop_fn_params(&mut struct_env, tf);
          ctx.enclosing_recur_consumes.pop();
        }
        TypedDefKind::GlobalRef { init, .. } => {
          hoist_in_scope_expr(init, &mut struct_env, &empty_live, &empty_recur_caps, &mut ctx, &mut synth_idx);
        }
        TypedDefKind::Const(init) => {
          hoist_in_scope_expr(init, &mut struct_env, &empty_live, &empty_recur_caps, &mut ctx, &mut synth_idx);
        }
        TypedDefKind::ImplDef(impl_def) => {
          for (_, m_expr) in &mut impl_def.methods {
            hoist_in_scope_expr(m_expr, &mut struct_env, &empty_live, &empty_recur_caps, &mut ctx, &mut synth_idx);
          }
        }
        _ => {}
      }
    }
  }
}

fn unfold_aliases(ty: &CalcitTypeAnnotation) -> Cow<'_, CalcitTypeAnnotation> {
  let mut cur: Cow<'_, CalcitTypeAnnotation> = Cow::Borrowed(ty);
  for _ in 0..MAX_ALIAS_UNFOLD_DEPTH {
    let next = unwrap_schema_alias(cur.as_ref());
    match next {
      Some(expanded) => cur = Cow::Owned(expanded.as_ref().clone()),
      None => break,
    }
  }
  cur
}

fn is_cow_collection_ty(ty: &CalcitTypeAnnotation) -> bool {
  let eff = unfold_aliases(ty);
  match eff.as_ref() {
    CalcitTypeAnnotation::List(_)
    | CalcitTypeAnnotation::Map(_, _)
    | CalcitTypeAnnotation::Set(_)
    | CalcitTypeAnnotation::Buffer
    | CalcitTypeAnnotation::BufList(_) => true,
    CalcitTypeAnnotation::Tuple(slots) => CalcitTypeAnnotation::homogeneous_tuple_item(slots).is_some(),
    _ => false,
  }
}

fn is_reusable_heap_field_ty(ty: &CalcitTypeAnnotation) -> bool {
  let eff = unfold_aliases(ty);
  if matches!(
    eff.as_ref(),
    CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::TypeSlot(_) | CalcitTypeAnnotation::TypeVar(_) | CalcitTypeAnnotation::Any
  ) {
    return false;
  }
  is_cow_collection_ty(eff.as_ref()) || matches!(eff.as_ref(), CalcitTypeAnnotation::String) || eff.resolve_to_struct().is_some()
}

fn struct_has_reusable_heap_field(sdef: &CalcitStructDef, struct_ty: &CalcitTypeAnnotation) -> bool {
  for (idx, field_tag) in sdef.fields.iter().enumerate() {
    if let Some(inst_ty) = resolve_struct_field_eff_type(struct_ty, field_tag.ref_str(), Some(idx))
      && is_reusable_heap_field_ty(inst_ty.as_ref())
    {
      return true;
    }
  }
  if sdef.field_types.iter().any(|ft| is_reusable_heap_field_ty(ft.as_ref())) {
    return true;
  }
  let eff = unfold_aliases(struct_ty);
  if let CalcitTypeAnnotation::Struct(_, args) | CalcitTypeAnnotation::TypeRef(_, args) = eff.as_ref()
    && args.iter().any(|a| is_reusable_heap_field_ty(a.as_ref()))
  {
    return true;
  }
  false
}

fn resolve_nominal_struct_ty(ty: &CalcitTypeAnnotation) -> Option<CalcitStructDef> {
  if matches!(
    ty,
    CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::TypeSlot(_) | CalcitTypeAnnotation::TypeVar(_) | CalcitTypeAnnotation::Any
  ) {
    return None;
  }
  let eff = unfold_aliases(ty);
  if matches!(
    eff.as_ref(),
    CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::TypeSlot(_) | CalcitTypeAnnotation::TypeVar(_) | CalcitTypeAnnotation::Any
  ) {
    return None;
  }
  let sdef = eff.resolve_to_struct()?;
  struct_has_reusable_heap_field(&sdef, eff.as_ref()).then_some(sdef)
}

fn resolve_instantiated_field_ty(
  struct_ty: &CalcitTypeAnnotation,
  sdef: &CalcitStructDef,
  field: &EdnTag,
  field_idx: usize,
) -> Option<Arc<CalcitTypeAnnotation>> {
  resolve_struct_field_eff_type(struct_ty, field.ref_str(), Some(field_idx))
    .or_else(|| sdef.field_types.get(field_idx).cloned())
    .filter(|t| !t.contains_type_var() && !matches!(t.as_ref(), CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::TypeSlot(_)))
}

fn can_expand_struct_def_to_construct(sdef: &CalcitStructDef, struct_ty: &CalcitTypeAnnotation) -> bool {
  if sdef.fields.is_empty() || sdef.fields.len() != sdef.field_types.len() {
    return false;
  }
  sdef
    .fields
    .iter()
    .enumerate()
    .all(|(i, f)| resolve_instantiated_field_ty(struct_ty, sdef, f, i).is_some())
}

fn is_cow_collection_mutating_proc(proc: CalcitProc, arg_idx: usize) -> bool {
  arg_idx == 0
    && matches!(
      proc,
      CalcitProc::NativeMapAssoc
        | CalcitProc::NativeMapDissoc
        | CalcitProc::NativeMerge
        | CalcitProc::NativeListAssoc
        | CalcitProc::NativeListAppend
        | CalcitProc::NativeListPrepend
        | CalcitProc::Append
        | CalcitProc::Prepend
        | CalcitProc::Butlast
        | CalcitProc::NativeListAssocBefore
        | CalcitProc::NativeListAssocAfter
        | CalcitProc::NativeListDissoc
        | CalcitProc::NativeListRest
        | CalcitProc::NativeListButlast
        | CalcitProc::NativeListSlice
        | CalcitProc::NativeListReverse
        | CalcitProc::NativeListConcat
        | CalcitProc::NativeListSort
        | CalcitProc::Sort
        | CalcitProc::NativeListDistinct
        | CalcitProc::NativeInclude
        | CalcitProc::NativeExclude
        | CalcitProc::NativeDifference
        | CalcitProc::NativeUnion
        | CalcitProc::NativeSetIntersection
        | CalcitProc::NativeBufferConcat
        | CalcitProc::NativeBufferSlice
    )
}

fn is_inplace_consuming_proc(proc: CalcitProc, arg_idx: usize) -> bool {
  is_cow_collection_mutating_proc(proc, arg_idx)
    || (arg_idx == 0
      && matches!(
        proc,
        CalcitProc::NativeStrConcat
          | CalcitProc::NativeStructAssoc
          | CalcitProc::NativeStructAssocAt
          | CalcitProc::NativeStructWith
          | CalcitProc::NativeStructWithAt
      ))
}

fn clean_method_str(raw: &str) -> &str {
  raw.trim_start_matches('.').trim_start_matches(':')
}

fn is_cow_collection_mutating_method(raw_method: &str, recv_ty: &CalcitTypeAnnotation) -> bool {
  if !is_cow_collection_ty(recv_ty) {
    return false;
  }
  matches!(
    clean_method_str(raw_method),
    "assoc"
      | "dissoc"
      | "update"
      | "merge"
      | "add"
      | "mappend"
      | "include"
      | "exclude"
      | "union"
      | "difference"
      | "intersection"
      | "append"
      | "prepend"
      | "rest"
      | "butlast"
      | "reverse"
      | "slice"
      | "concat"
      | "sort"
      | "sort-by"
      | "distinct"
      | "map"
      | "map-indexed"
      | "filter"
      | "filter-map-kv"
  )
}

fn is_inplace_consuming_method(raw_method: &str, recv_ty: &CalcitTypeAnnotation) -> bool {
  if is_cow_collection_mutating_method(raw_method, recv_ty) {
    return true;
  }
  let eff = unfold_aliases(recv_ty);
  let clean = clean_method_str(raw_method);
  (matches!(eff.as_ref(), CalcitTypeAnnotation::String)
    && matches!(
      clean,
      "concat" | "add" | "mappend" | "trim" | "strip-prefix" | "strip-suffix" | "slice" | "subs" | "rest" | "replace"
    ))
    || (eff.resolve_to_struct().is_some() && clean == "update")
}

fn is_core_consuming_direct_call(callee_ns: &str, callee_def: &str, arg_idx: usize) -> bool {
  arg_idx == 0
    && callee_ns == CORE_NS
    && matches!(
      callee_def,
      "assoc"
        | "dissoc"
        | "update"
        | "merge"
        | "&merge"
        | "include"
        | "exclude"
        | "union"
        | "difference"
        | "intersection"
        | "append"
        | "prepend"
        | "concat"
        | "&list:concat"
        | "butlast"
        | "reverse"
        | "rest"
        | "slice"
        | "sort"
        | "sort-by"
        | "distinct"
        | "str-concat"
    )
}

fn same_struct_identity(a: &CalcitStructDef, b: &CalcitStructDef) -> bool {
  if a.fields != b.fields || a.name != b.name {
    return false;
  }
  match (&a.definition_ref, &b.definition_ref) {
    (Some(ra), Some(rb)) => ra == rb,
    _ => true,
  }
}

fn tail_reconstructs_same_struct_for_param(expr: &TypedExpr, param_key: &LocalKey, param_sdef: &CalcitStructDef) -> bool {
  match &expr.kind {
    TypedExprKind::StructConstruct { struct_def, .. } => struct_def
      .as_deref()
      .cloned()
      .or_else(|| unfold_aliases(expr.ty.as_ref()).resolve_to_struct())
      .is_some_and(|sd| same_struct_identity(param_sdef, &sd)),
    TypedExprKind::StructFieldUpdate { target, .. } => is_matching_local(target, param_key),
    TypedExprKind::Let { binding, body, .. } => {
      !(binding.idx == param_key.0 && binding.sym == param_key.1)
        && body
          .last()
          .is_some_and(|tail| tail_reconstructs_same_struct_for_param(tail, param_key, param_sdef))
    }
    TypedExprKind::Do(xs) => xs
      .last()
      .is_some_and(|tail| tail_reconstructs_same_struct_for_param(tail, param_key, param_sdef)),
    TypedExprKind::If {
      then_branch, else_branch, ..
    } => {
      tail_reconstructs_same_struct_for_param(then_branch, param_key, param_sdef)
        || tail_reconstructs_same_struct_for_param(else_branch, param_key, param_sdef)
    }
    TypedExprKind::Match { arms, .. } => arms.iter().any(|arm| {
      let shadowed = match &arm.pattern {
        TypedMatchPattern::Variant { bindings, .. } => bindings.iter().any(|b| b.idx == param_key.0 && b.sym == param_key.1),
        TypedMatchPattern::Wildcard => false,
      };
      !shadowed && tail_reconstructs_same_struct_for_param(&arm.body, param_key, param_sdef)
    }),
    _ => false,
  }
}

fn build_callee_consume_map(program: &TypedProgram) -> CalleeConsumeMap {
  let mut map: CalleeConsumeMap = HashMap::new();
  let mut fns: Vec<(FnKey, &TypedFn)> = Vec::new();
  for (ns, module) in &program.modules {
    for (name, def) in &module.defs {
      if let TypedDefKind::Function(tf) = &def.kind {
        let key = (ns.clone(), name.clone());
        map.insert(key.clone(), vec![false; tf.params.len()]);
        fns.push((key, tf));
      }
    }
  }

  loop {
    let mut changed = false;
    for (fn_key, tf) in &fns {
      let cur_self = map.get(fn_key).cloned().unwrap_or_default();
      for (p_idx, param) in tf.params.iter().enumerate() {
        if cur_self.get(p_idx).copied().unwrap_or(false) || !is_reusable_heap_field_ty(param.ty.as_ref()) {
          continue;
        }
        if fn_body_consumes_param_for_reuse(tf, p_idx, &map, &cur_self)
          && let Some(vec) = map.get_mut(fn_key)
        {
          vec[p_idx] = true;
          changed = true;
        }
      }
    }
    if !changed {
      break;
    }
  }

  map
}

fn compute_lambda_param_consumes(lfn: &TypedFn, callee_consumes: &CalleeConsumeMap) -> Vec<bool> {
  let mut flags = vec![false; lfn.params.len()];
  loop {
    let mut changed = false;
    let snap = flags.clone();
    for (p_idx, param) in lfn.params.iter().enumerate() {
      if flags[p_idx] || !is_reusable_heap_field_ty(param.ty.as_ref()) {
        continue;
      }
      if fn_body_consumes_param_for_reuse(lfn, p_idx, callee_consumes, &snap) {
        flags[p_idx] = true;
        changed = true;
      }
    }
    if !changed {
      break;
    }
  }
  flags
}

fn fn_body_consumes_param_for_reuse(
  tf: &TypedFn,
  p_idx: usize,
  callee_consumes: &CalleeConsumeMap,
  self_recur_consumes: &[bool],
) -> bool {
  let param = &tf.params[p_idx];
  let param_key: LocalKey = (param.idx, param.sym.clone());
  if let Some(param_sdef) = unfold_aliases(param.ty.as_ref()).resolve_to_struct()
    && tf.body.last().is_some_and(|tail| {
      block_mentions_free_local(&tf.body, &param_key) && tail_reconstructs_same_struct_for_param(tail, &param_key, &param_sdef)
    })
  {
    return true;
  }
  let mut tracked = HashSet::new();
  tracked.insert(param_key);
  block_consumes_tracked_for_reuse(&tf.body, &mut tracked, callee_consumes, self_recur_consumes)
}

fn expr_yields_tracked(expr: &TypedExpr, tracked: &HashSet<LocalKey>) -> bool {
  match &expr.kind {
    TypedExprKind::Local { sym, idx } => tracked.contains(&(*idx, sym.clone())),
    TypedExprKind::StructFieldGet { target, .. } => expr_yields_tracked(target, tracked) && is_reusable_heap_field_ty(expr.ty.as_ref()),
    TypedExprKind::Do(xs) => xs.last().is_some_and(|t| expr_yields_tracked(t, tracked)),
    TypedExprKind::If {
      then_branch, else_branch, ..
    } => expr_yields_tracked(then_branch, tracked) || expr_yields_tracked(else_branch, tracked),
    TypedExprKind::Match { arms, .. } => arms.iter().any(|arm| {
      let shadowed = match &arm.pattern {
        TypedMatchPattern::Variant { bindings, .. } => bindings.iter().any(|b| tracked.contains(&(b.idx, b.sym.clone()))),
        TypedMatchPattern::Wildcard => false,
      };
      !shadowed && expr_yields_tracked(&arm.body, tracked)
    }),
    TypedExprKind::Let { binding, init, body } => {
      let b_key = (binding.idx, binding.sym.clone());
      let init_yields = expr_yields_tracked(init, tracked) && is_reusable_heap_field_ty(binding.ty.as_ref());
      let Some(tail) = body.last() else {
        return false;
      };
      if is_matching_local(tail, &b_key) {
        return init_yields;
      }
      if !init_yields && tracked.contains(&b_key) {
        return false;
      }
      expr_yields_tracked(tail, tracked)
    }
    _ => false,
  }
}

fn block_consumes_tracked_for_reuse(
  block: &[TypedExpr],
  tracked: &mut HashSet<LocalKey>,
  callee_consumes: &CalleeConsumeMap,
  self_recur_consumes: &[bool],
) -> bool {
  block
    .iter()
    .any(|e| expr_consumes_tracked_for_reuse(e, tracked, callee_consumes, self_recur_consumes))
}

fn expr_consumes_tracked_for_reuse(
  expr: &TypedExpr,
  tracked: &mut HashSet<LocalKey>,
  callee_consumes: &CalleeConsumeMap,
  self_recur_consumes: &[bool],
) -> bool {
  match &expr.kind {
    TypedExprKind::Literal(_)
    | TypedExprKind::Local { .. }
    | TypedExprKind::GlobalRef { .. }
    | TypedExprKind::TypeValue(_)
    | TypedExprKind::Opaque(_) => false,
    TypedExprKind::CallProc { proc, args } => {
      args
        .iter()
        .enumerate()
        .any(|(i, a)| is_inplace_consuming_proc(*proc, i) && expr_yields_tracked(a, tracked))
        || args
          .iter()
          .any(|a| expr_consumes_tracked_for_reuse(a, tracked, callee_consumes, self_recur_consumes))
    }
    TypedExprKind::CallMethod { receiver, method, args } => {
      (is_inplace_consuming_method(method, receiver.ty.as_ref()) && expr_yields_tracked(receiver, tracked))
        || expr_consumes_tracked_for_reuse(receiver, tracked, callee_consumes, self_recur_consumes)
        || args
          .iter()
          .any(|a| expr_consumes_tracked_for_reuse(a, tracked, callee_consumes, self_recur_consumes))
    }
    TypedExprKind::TraitCall {
      trait_ref,
      receiver,
      method,
      args,
      ..
    } => {
      (is_inplace_consuming_method(method.ref_str(), receiver.ty.as_ref()) && expr_yields_tracked(receiver, tracked))
        || expr_consumes_tracked_for_reuse(trait_ref, tracked, callee_consumes, self_recur_consumes)
        || expr_consumes_tracked_for_reuse(receiver, tracked, callee_consumes, self_recur_consumes)
        || args
          .iter()
          .any(|a| expr_consumes_tracked_for_reuse(a, tracked, callee_consumes, self_recur_consumes))
    }
    TypedExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } => {
      let sig = callee_consumes.get(&(callee_ns.clone(), callee_def.clone()));
      args.iter().enumerate().any(|(i, a)| {
        let consumes_slot = sig.and_then(|v| v.get(i)).copied().unwrap_or(false)
          || is_core_consuming_direct_call(callee_ns.as_ref(), callee_def.as_ref(), i);
        consumes_slot && expr_yields_tracked(a, tracked)
      }) || args
        .iter()
        .any(|a| expr_consumes_tracked_for_reuse(a, tracked, callee_consumes, self_recur_consumes))
    }
    TypedExprKind::Recur(args) => {
      args
        .iter()
        .enumerate()
        .any(|(i, a)| self_recur_consumes.get(i).copied().unwrap_or(false) && expr_yields_tracked(a, tracked))
        || args
          .iter()
          .any(|a| expr_consumes_tracked_for_reuse(a, tracked, callee_consumes, self_recur_consumes))
    }
    TypedExprKind::StructFieldUpdate { target, updates } => {
      expr_yields_tracked(target, tracked)
        || expr_consumes_tracked_for_reuse(target, tracked, callee_consumes, self_recur_consumes)
        || updates
          .iter()
          .any(|u| expr_consumes_tracked_for_reuse(&u.value, tracked, callee_consumes, self_recur_consumes))
    }
    TypedExprKind::Let { binding, init, body } => {
      if expr_consumes_tracked_for_reuse(init, tracked, callee_consumes, self_recur_consumes) {
        return true;
      }
      let b_key = (binding.idx, binding.sym.clone());
      let was_in = tracked.contains(&b_key);
      if expr_yields_tracked(init, tracked) && is_reusable_heap_field_ty(binding.ty.as_ref()) {
        tracked.insert(b_key.clone());
      } else {
        tracked.remove(&b_key);
      }
      let res = block_consumes_tracked_for_reuse(body, tracked, callee_consumes, self_recur_consumes);
      if was_in {
        tracked.insert(b_key);
      } else {
        tracked.remove(&b_key);
      }
      res
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      if expr_consumes_tracked_for_reuse(scrutinee, tracked, callee_consumes, self_recur_consumes) {
        return true;
      }
      for arm in arms {
        let mut removed = Vec::new();
        if let TypedMatchPattern::Variant { bindings, .. } = &arm.pattern {
          for b in bindings {
            let k = (b.idx, b.sym.clone());
            if tracked.remove(&k) {
              removed.push(k);
            }
          }
        }
        let hit = expr_consumes_tracked_for_reuse(&arm.body, tracked, callee_consumes, self_recur_consumes);
        for k in removed {
          tracked.insert(k);
        }
        if hit {
          return true;
        }
      }
      false
    }
    TypedExprKind::Lambda(lfn) => {
      let mut removed = Vec::new();
      for p in lfn.params.iter().chain(lfn.rest_param.iter()) {
        let k = (p.idx, p.sym.clone());
        if tracked.remove(&k) {
          removed.push(k);
        }
      }
      let inner_recur = vec![false; lfn.params.len()];
      let hit = block_consumes_tracked_for_reuse(&lfn.body, tracked, callee_consumes, &inner_recur);
      for k in removed {
        tracked.insert(k);
      }
      hit
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      expr_consumes_tracked_for_reuse(cond, tracked, callee_consumes, self_recur_consumes)
        || expr_consumes_tracked_for_reuse(then_branch, tracked, callee_consumes, self_recur_consumes)
        || expr_consumes_tracked_for_reuse(else_branch, tracked, callee_consumes, self_recur_consumes)
    }
    TypedExprKind::Do(xs)
    | TypedExprKind::ListLiteral { elements: xs, .. }
    | TypedExprKind::TupleLiteral { elements: xs }
    | TypedExprKind::SetLiteral { elements: xs, .. }
    | TypedExprKind::EnumConstruct { payloads: xs, .. } => {
      block_consumes_tracked_for_reuse(xs, tracked, callee_consumes, self_recur_consumes)
    }
    TypedExprKind::CallDynamic { callee, args } => {
      if let TypedExprKind::Lambda(lfn) = &callee.kind {
        let lfn_consumes = compute_lambda_param_consumes(lfn, callee_consumes);
        if args
          .iter()
          .enumerate()
          .any(|(i, a)| lfn_consumes.get(i).copied().unwrap_or(false) && expr_yields_tracked(a, tracked))
        {
          return true;
        }
      }
      expr_consumes_tracked_for_reuse(callee, tracked, callee_consumes, self_recur_consumes)
        || block_consumes_tracked_for_reuse(args, tracked, callee_consumes, self_recur_consumes)
    }
    TypedExprKind::StructConstruct { fields, .. } => fields
      .iter()
      .any(|(_, v)| expr_consumes_tracked_for_reuse(v, tracked, callee_consumes, self_recur_consumes)),
    TypedExprKind::StructFieldGet { target: inner, .. }
    | TypedExprKind::TupleNth { tuple: inner, .. }
    | TypedExprKind::DynBox { value: inner, .. }
    | TypedExprKind::AnyBox { value: inner, .. }
    | TypedExprKind::AnyDowncast { boxed: inner, .. } => {
      expr_consumes_tracked_for_reuse(inner, tracked, callee_consumes, self_recur_consumes)
    }
    TypedExprKind::MapLiteral { entries, .. } => entries.iter().any(|(k, v)| {
      expr_consumes_tracked_for_reuse(k, tracked, callee_consumes, self_recur_consumes)
        || expr_consumes_tracked_for_reuse(v, tracked, callee_consumes, self_recur_consumes)
    }),
    TypedExprKind::ResetRef { target, value } => {
      expr_consumes_tracked_for_reuse(target, tracked, callee_consumes, self_recur_consumes)
        || expr_consumes_tracked_for_reuse(value, tracked, callee_consumes, self_recur_consumes)
    }
    TypedExprKind::JsHostBoundary(op) => {
      let mut found = false;
      op.for_each_child(|c| {
        if !found && expr_consumes_tracked_for_reuse(c, tracked, callee_consumes, self_recur_consumes) {
          found = true;
        }
      });
      found
    }
  }
}

fn push_param(env: &mut StructLocalEnv, param: &TypedParam) {
  let key = (param.idx, param.sym.clone());
  let entry = resolve_nominal_struct_ty(param.ty.as_ref()).map(|sdef| (param.ty.clone(), sdef));
  env.entry(key).or_default().push(entry);
}

fn pop_param(env: &mut StructLocalEnv, param: &TypedParam) {
  let key = (param.idx, param.sym.clone());
  if let Some(stack) = env.get_mut(&key) {
    stack.pop();
    if stack.is_empty() {
      env.remove(&key);
    }
  }
}

fn push_fn_params(env: &mut StructLocalEnv, tf: &TypedFn) {
  for p in &tf.params {
    push_param(env, p);
  }
  if let Some(rp) = &tf.rest_param {
    push_param(env, rp);
  }
}

fn pop_fn_params(env: &mut StructLocalEnv, tf: &TypedFn) {
  if let Some(rp) = &tf.rest_param {
    pop_param(env, rp);
  }
  for p in tf.params.iter().rev() {
    pop_param(env, p);
  }
}

fn has_any_live_struct_local(env: &StructLocalEnv) -> bool {
  env.values().any(|stack| matches!(stack.last(), Some(Some(_))))
}

fn live_struct_locals(env: &StructLocalEnv) -> Vec<(LocalKey, Arc<CalcitTypeAnnotation>, CalcitStructDef)> {
  let mut out = Vec::new();
  for (key, stack) in env {
    if let Some(Some((ty, sdef))) = stack.last() {
      out.push((key.clone(), ty.clone(), sdef.clone()));
    }
  }
  out
}

fn is_matching_local(expr: &TypedExpr, target: &LocalKey) -> bool {
  matches!(&expr.kind, TypedExprKind::Local { sym, idx } if *idx == target.0 && *sym == target.1)
}

fn expr_has_direct_recur(expr: &TypedExpr) -> bool {
  match &expr.kind {
    TypedExprKind::Recur(_) => true,
    TypedExprKind::Lambda(_)
    | TypedExprKind::Literal(_)
    | TypedExprKind::Local { .. }
    | TypedExprKind::GlobalRef { .. }
    | TypedExprKind::TypeValue(_)
    | TypedExprKind::Opaque(_)
    | TypedExprKind::JsHostBoundary(_) => false,
    TypedExprKind::Let { init, body, .. } => expr_has_direct_recur(init) || body.iter().any(expr_has_direct_recur),
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => expr_has_direct_recur(cond) || expr_has_direct_recur(then_branch) || expr_has_direct_recur(else_branch),
    TypedExprKind::Do(xs)
    | TypedExprKind::CallProc { args: xs, .. }
    | TypedExprKind::CallDirect { args: xs, .. }
    | TypedExprKind::ListLiteral { elements: xs, .. }
    | TypedExprKind::SetLiteral { elements: xs, .. }
    | TypedExprKind::TupleLiteral { elements: xs }
    | TypedExprKind::EnumConstruct { payloads: xs, .. } => xs.iter().any(expr_has_direct_recur),
    TypedExprKind::CallDynamic { callee, args } => expr_has_direct_recur(callee) || args.iter().any(expr_has_direct_recur),
    TypedExprKind::CallMethod { receiver, args, .. } => expr_has_direct_recur(receiver) || args.iter().any(expr_has_direct_recur),
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => expr_has_direct_recur(trait_ref) || expr_has_direct_recur(receiver) || args.iter().any(expr_has_direct_recur),
    TypedExprKind::StructConstruct { fields, .. } => fields.iter().any(|(_, v)| expr_has_direct_recur(v)),
    TypedExprKind::StructFieldGet { target, .. }
    | TypedExprKind::TupleNth { tuple: target, .. }
    | TypedExprKind::DynBox { value: target, .. }
    | TypedExprKind::AnyBox { value: target, .. }
    | TypedExprKind::AnyDowncast { boxed: target, .. } => expr_has_direct_recur(target),
    TypedExprKind::StructFieldUpdate { target, updates } => {
      expr_has_direct_recur(target) || updates.iter().any(|u| expr_has_direct_recur(&u.value))
    }
    TypedExprKind::MapLiteral { entries, .. } => entries.iter().any(|(k, v)| expr_has_direct_recur(k) || expr_has_direct_recur(v)),
    TypedExprKind::Match { scrutinee, arms, .. } => {
      expr_has_direct_recur(scrutinee) || arms.iter().any(|a| expr_has_direct_recur(&a.body))
    }
    TypedExprKind::ResetRef { target, value } => expr_has_direct_recur(target) || expr_has_direct_recur(value),
  }
}

fn collect_active_struct_refs_in_block(
  block: &[TypedExpr],
  struct_env: &StructLocalEnv,
  shadowed: &mut HashSet<LocalKey>,
  out: &mut HashSet<LocalKey>,
) {
  if !has_any_live_struct_local(struct_env) {
    return;
  }
  for e in block {
    collect_active_struct_refs_in_expr(e, struct_env, shadowed, out);
  }
}

fn collect_active_struct_refs_in_expr(
  expr: &TypedExpr,
  struct_env: &StructLocalEnv,
  shadowed: &mut HashSet<LocalKey>,
  out: &mut HashSet<LocalKey>,
) {
  match &expr.kind {
    TypedExprKind::Literal(_) | TypedExprKind::GlobalRef { .. } | TypedExprKind::TypeValue(_) => {}
    TypedExprKind::Opaque(_) => {
      for (k, stack) in struct_env {
        if matches!(stack.last(), Some(Some(_))) && !shadowed.contains(k) {
          out.insert(k.clone());
        }
      }
    }
    TypedExprKind::Local { sym, idx } => {
      let key = (*idx, sym.clone());
      if !shadowed.contains(&key)
        && let Some(Some(_)) = struct_env.get(&key).and_then(|s| s.last())
      {
        out.insert(key);
      }
    }
    TypedExprKind::Let { binding, init, body } => {
      collect_active_struct_refs_in_expr(init, struct_env, shadowed, out);
      let b_key = (binding.idx, binding.sym.clone());
      let added = shadowed.insert(b_key.clone());
      collect_active_struct_refs_in_block(body, struct_env, shadowed, out);
      if added {
        shadowed.remove(&b_key);
      }
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      collect_active_struct_refs_in_expr(scrutinee, struct_env, shadowed, out);
      for arm in arms {
        let mut added = Vec::new();
        if let TypedMatchPattern::Variant { bindings, .. } = &arm.pattern {
          for b in bindings {
            let k = (b.idx, b.sym.clone());
            if shadowed.insert(k.clone()) {
              added.push(k);
            }
          }
        }
        collect_active_struct_refs_in_expr(&arm.body, struct_env, shadowed, out);
        for k in added {
          shadowed.remove(&k);
        }
      }
    }
    TypedExprKind::Lambda(lfn) => {
      let mut added = Vec::new();
      for p in lfn.params.iter().chain(lfn.rest_param.iter()) {
        let k = (p.idx, p.sym.clone());
        if shadowed.insert(k.clone()) {
          added.push(k);
        }
      }
      collect_active_struct_refs_in_block(&lfn.body, struct_env, shadowed, out);
      for k in added {
        shadowed.remove(&k);
      }
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      collect_active_struct_refs_in_expr(cond, struct_env, shadowed, out);
      collect_active_struct_refs_in_expr(then_branch, struct_env, shadowed, out);
      collect_active_struct_refs_in_expr(else_branch, struct_env, shadowed, out);
    }
    TypedExprKind::Do(xs)
    | TypedExprKind::Recur(xs)
    | TypedExprKind::CallDirect { args: xs, .. }
    | TypedExprKind::CallProc { args: xs, .. }
    | TypedExprKind::ListLiteral { elements: xs, .. }
    | TypedExprKind::TupleLiteral { elements: xs }
    | TypedExprKind::SetLiteral { elements: xs, .. }
    | TypedExprKind::EnumConstruct { payloads: xs, .. } => {
      collect_active_struct_refs_in_block(xs, struct_env, shadowed, out);
    }
    TypedExprKind::CallDynamic { callee, args } => {
      collect_active_struct_refs_in_expr(callee, struct_env, shadowed, out);
      collect_active_struct_refs_in_block(args, struct_env, shadowed, out);
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      collect_active_struct_refs_in_expr(receiver, struct_env, shadowed, out);
      collect_active_struct_refs_in_block(args, struct_env, shadowed, out);
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      collect_active_struct_refs_in_expr(trait_ref, struct_env, shadowed, out);
      collect_active_struct_refs_in_expr(receiver, struct_env, shadowed, out);
      collect_active_struct_refs_in_block(args, struct_env, shadowed, out);
    }
    TypedExprKind::StructConstruct { fields, .. } => {
      for (_, v) in fields {
        collect_active_struct_refs_in_expr(v, struct_env, shadowed, out);
      }
    }
    TypedExprKind::StructFieldGet { target: inner, .. }
    | TypedExprKind::TupleNth { tuple: inner, .. }
    | TypedExprKind::DynBox { value: inner, .. }
    | TypedExprKind::AnyBox { value: inner, .. }
    | TypedExprKind::AnyDowncast { boxed: inner, .. } => {
      collect_active_struct_refs_in_expr(inner, struct_env, shadowed, out);
    }
    TypedExprKind::StructFieldUpdate { target: inner, updates } => {
      collect_active_struct_refs_in_expr(inner, struct_env, shadowed, out);
      for u in updates {
        collect_active_struct_refs_in_expr(&u.value, struct_env, shadowed, out);
      }
    }
    TypedExprKind::MapLiteral { entries, .. } => {
      for (k, v) in entries {
        collect_active_struct_refs_in_expr(k, struct_env, shadowed, out);
        collect_active_struct_refs_in_expr(v, struct_env, shadowed, out);
      }
    }
    TypedExprKind::ResetRef { target: inner, value } => {
      collect_active_struct_refs_in_expr(inner, struct_env, shadowed, out);
      collect_active_struct_refs_in_expr(value, struct_env, shadowed, out);
    }
    TypedExprKind::JsHostBoundary(op) => {
      op.for_each_child(|c| collect_active_struct_refs_in_expr(c, struct_env, shadowed, out));
    }
  }
}

struct ProjectedField {
  field: EdnTag,
  field_index: Option<usize>,
  resolved_index: usize,
  field_ty: Arc<CalcitTypeAnnotation>,
  location: Option<Arc<calcit_core::calcit::NodeLocation>>,
  first_seen: usize,
}

fn peel_update_chain_on_target<'e>(expr: &'e TypedExpr, target: &LocalKey) -> Option<Vec<&'e TypedStructFieldUpdate>> {
  let mut chain_rev: Vec<&[TypedStructFieldUpdate]> = Vec::new();
  let mut cur = expr;
  while let TypedExprKind::StructFieldUpdate { target: inner, updates } = &cur.kind {
    chain_rev.push(updates.as_slice());
    cur = inner.as_ref();
  }
  if !is_matching_local(cur, target) || chain_rev.is_empty() {
    return None;
  }
  let mut out = Vec::new();
  for slice in chain_rev.into_iter().rev() {
    out.extend(slice.iter());
  }
  Some(out)
}

struct ScanState<'a> {
  target: &'a LocalKey,
  local_ty: &'a Arc<CalcitTypeAnnotation>,
  struct_def: &'a CalcitStructDef,
  callee_consumes: &'a CalleeConsumeMap,
  recur_consumes_stack: Vec<Vec<bool>>,
  invalid: bool,
  total_projections: usize,
  single_at_immediate_top: bool,
  seen_non_trivial_before: bool,
  has_struct_field_update: bool,
  dup_update_temp_count: usize,
  has_consumed_heap_projection: bool,
  has_consumed_cow_collection_projection: bool,
  in_iife_lambda: bool,
  projected_inside_lambda: bool,
  control_depth: usize,
  reusable_proj_locals: HashSet<LocalKey>,
  cow_proj_locals: HashSet<LocalKey>,
  fields: HashMap<EdnTag, ProjectedField>,
  next_order: usize,
}

impl<'a> ScanState<'a> {
  fn new(
    target: &'a LocalKey,
    local_ty: &'a Arc<CalcitTypeAnnotation>,
    struct_def: &'a CalcitStructDef,
    callee_consumes: &'a CalleeConsumeMap,
    current_recur: Option<&[bool]>,
  ) -> Self {
    let mut recur_consumes_stack = Vec::new();
    if let Some(rc) = current_recur {
      recur_consumes_stack.push(rc.to_vec());
    }
    Self {
      target,
      local_ty,
      struct_def,
      callee_consumes,
      recur_consumes_stack,
      invalid: false,
      total_projections: 0,
      single_at_immediate_top: false,
      seen_non_trivial_before: false,
      has_struct_field_update: false,
      dup_update_temp_count: 0,
      has_consumed_heap_projection: false,
      has_consumed_cow_collection_projection: false,
      in_iife_lambda: false,
      projected_inside_lambda: false,
      control_depth: usize::default(),
      reusable_proj_locals: HashSet::new(),
      cow_proj_locals: HashSet::new(),
      fields: HashMap::new(),
      next_order: 0,
    }
  }

  fn resolve_field_index_and_ty(
    &self,
    field: &EdnTag,
    field_index: Option<usize>,
    annotated_ty: &Arc<CalcitTypeAnnotation>,
  ) -> Option<(usize, Arc<CalcitTypeAnnotation>)> {
    let resolved_index = field_index
      .filter(|&i| i < self.struct_def.fields.len() && &self.struct_def.fields[i] == field)
      .or_else(|| self.struct_def.fields.iter().position(|f| f == field))?;
    let ty = if !matches!(
      annotated_ty.as_ref(),
      CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::TypeSlot(_)
    ) && !annotated_ty.contains_type_var()
    {
      annotated_ty.clone()
    } else {
      resolve_instantiated_field_ty(self.local_ty.as_ref(), self.struct_def, field, resolved_index)
        .unwrap_or_else(|| annotated_ty.clone())
    };
    Some((resolved_index, ty))
  }

  fn record_projection(
    &mut self,
    field: &EdnTag,
    field_index: Option<usize>,
    resolved_index: usize,
    field_ty: Arc<CalcitTypeAnnotation>,
    location: Option<Arc<calcit_core::calcit::NodeLocation>>,
    is_top_candidate: bool,
  ) {
    self.total_projections += 1;
    if self.in_iife_lambda {
      self.projected_inside_lambda = true;
    }
    if self.total_projections == 1 && is_top_candidate {
      self.single_at_immediate_top = self.control_depth == 0 && !self.seen_non_trivial_before;
    } else {
      self.single_at_immediate_top = false;
    }
    if let Some(existing) = self.fields.get_mut(field) {
      if matches!(existing.field_ty.as_ref(), CalcitTypeAnnotation::Dynamic)
        && !matches!(field_ty.as_ref(), CalcitTypeAnnotation::Dynamic)
      {
        existing.field_ty = field_ty;
      }
    } else {
      let order = self.next_order;
      self.next_order += 1;
      self.fields.insert(
        field.clone(),
        ProjectedField {
          field: field.clone(),
          field_index: field_index.or(Some(resolved_index)),
          resolved_index,
          field_ty,
          location,
          first_seen: order,
        },
      );
    }
  }

  /// Returns `(yields_reusable_heap_proj, yields_cow_collection_proj)` when `expr`
  /// directly yields a projected reusable heap field (or nested field / `Let` alias)
  /// of `self.target`.
  fn classify_proj_yield(&self, expr: &TypedExpr) -> (bool, bool) {
    match &expr.kind {
      TypedExprKind::Local { sym, idx } => {
        let key = (*idx, sym.clone());
        (self.reusable_proj_locals.contains(&key), self.cow_proj_locals.contains(&key))
      }
      TypedExprKind::StructFieldGet {
        target,
        field,
        field_index,
      } => {
        if is_matching_local(target, self.target) {
          let Some((_, fty)) = self.resolve_field_index_and_ty(field, *field_index, &expr.ty) else {
            return (false, false);
          };
          (is_reusable_heap_field_ty(fty.as_ref()), is_cow_collection_ty(fty.as_ref()))
        } else {
          let (parent_reusable, _) = self.classify_proj_yield(target);
          if parent_reusable {
            (is_reusable_heap_field_ty(expr.ty.as_ref()), is_cow_collection_ty(expr.ty.as_ref()))
          } else {
            (false, false)
          }
        }
      }
      TypedExprKind::Do(xs) => xs.last().map(|t| self.classify_proj_yield(t)).unwrap_or((false, false)),
      TypedExprKind::If {
        then_branch, else_branch, ..
      } => {
        let (r1, c1) = self.classify_proj_yield(then_branch);
        let (r2, c2) = self.classify_proj_yield(else_branch);
        (r1 || r2, c1 || c2)
      }
      TypedExprKind::Match { arms, .. } => {
        let mut any_r = false;
        let mut any_c = false;
        for arm in arms {
          let shadowed = match &arm.pattern {
            TypedMatchPattern::Variant { bindings, .. } => bindings.iter().any(|b| b.idx == self.target.0 && b.sym == self.target.1),
            TypedMatchPattern::Wildcard => false,
          };
          if !shadowed {
            let (r, c) = self.classify_proj_yield(&arm.body);
            any_r |= r;
            any_c |= c;
          }
        }
        (any_r, any_c)
      }
      TypedExprKind::Let { binding, init, body } => {
        let b_key = (binding.idx, binding.sym.clone());
        let (init_r, init_c) = self.classify_proj_yield(init);
        let Some(tail) = body.last() else {
          return (false, false);
        };
        if let TypedExprKind::Local { sym, idx } = &tail.kind
          && *idx == b_key.0
          && *sym == b_key.1
        {
          return (init_r, init_c);
        }
        if b_key == *self.target || (!init_r && (self.reusable_proj_locals.contains(&b_key) || self.cow_proj_locals.contains(&b_key))) {
          return (false, false);
        }
        self.classify_proj_yield(tail)
      }
      _ => (false, false),
    }
  }

  fn scan_lambda(&mut self, lfn: &TypedFn, is_iife: bool) {
    self.seen_non_trivial_before = true;
    let shadowed = lfn.params.iter().any(|p| p.idx == self.target.0 && p.sym == self.target.1)
      || lfn
        .rest_param
        .as_ref()
        .is_some_and(|p| p.idx == self.target.0 && p.sym == self.target.1);
    if !shadowed {
      let mut removed_r = Vec::new();
      let mut removed_c = Vec::new();
      for p in lfn.params.iter().chain(lfn.rest_param.iter()) {
        let k = (p.idx, p.sym.clone());
        if self.reusable_proj_locals.remove(&k) {
          removed_r.push(k.clone());
        }
        if self.cow_proj_locals.remove(&k) {
          removed_c.push(k);
        }
      }
      let lfn_recur = compute_lambda_param_consumes(lfn, self.callee_consumes);
      self.recur_consumes_stack.push(lfn_recur);
      let prev_iife = self.in_iife_lambda;
      self.in_iife_lambda = is_iife;
      self.control_depth += 1;
      self.scan_block(&lfn.body);
      self.control_depth -= 1;
      self.in_iife_lambda = prev_iife;
      self.recur_consumes_stack.pop();
      for k in removed_r {
        self.reusable_proj_locals.insert(k);
      }
      for k in removed_c {
        self.cow_proj_locals.insert(k);
      }
    }
  }

  fn scan_block(&mut self, block: &[TypedExpr]) {
    for expr in block {
      if self.invalid {
        return;
      }
      self.scan_expr(expr);
    }
  }

  fn scan_expr(&mut self, expr: &TypedExpr) {
    if self.invalid {
      return;
    }
    match &expr.kind {
      TypedExprKind::Literal(_) | TypedExprKind::GlobalRef { .. } | TypedExprKind::TypeValue(_) => {}
      TypedExprKind::Local { sym, idx } => {
        if *idx == self.target.0 && *sym == self.target.1 {
          self.invalid = true;
        }
      }
      TypedExprKind::StructFieldGet {
        target,
        field,
        field_index,
      } => {
        if is_matching_local(target, self.target) {
          let Some((resolved_index, field_ty)) = self.resolve_field_index_and_ty(field, *field_index, &expr.ty) else {
            self.invalid = true;
            return;
          };
          self.record_projection(field, *field_index, resolved_index, field_ty, expr.location.clone(), true);
          self.seen_non_trivial_before = true;
        } else {
          self.scan_expr(target);
          self.seen_non_trivial_before = true;
        }
      }
      TypedExprKind::StructFieldUpdate { target, updates } => {
        if let Some(chain_updates) = peel_update_chain_on_target(expr, self.target) {
          if !can_expand_struct_def_to_construct(self.struct_def, self.local_ty.as_ref())
            || chain_updates.iter().any(|u| self.struct_def.index_of(u.field.ref_str()).is_none())
          {
            self.invalid = true;
            return;
          }
          self.has_struct_field_update = true;
          let mut seen_tags: HashSet<&EdnTag> = HashSet::with_capacity(chain_updates.len());
          let mut has_dup_tag = false;
          for u in &chain_updates {
            if !seen_tags.insert(&u.field) {
              has_dup_tag = true;
            }
          }
          if has_dup_tag {
            self.dup_update_temp_count += chain_updates.len();
          }
          for u in &chain_updates {
            self.scan_expr(&u.value);
            if self.invalid {
              return;
            }
          }
          for (idx, field_tag) in self.struct_def.fields.iter().enumerate() {
            if !seen_tags.contains(field_tag) {
              let Some(fty) = resolve_instantiated_field_ty(self.local_ty.as_ref(), self.struct_def, field_tag, idx) else {
                self.invalid = true;
                return;
              };
              self.record_projection(field_tag, Some(idx), idx, fty, expr.location.clone(), false);
            }
          }
          self.seen_non_trivial_before = true;
        } else {
          let (reusable, cow) = self.classify_proj_yield(target);
          if reusable {
            self.has_consumed_heap_projection = true;
          }
          if cow {
            self.has_consumed_cow_collection_projection = true;
          }
          self.scan_expr(target);
          for u in updates {
            self.scan_expr(&u.value);
          }
          self.seen_non_trivial_before = true;
        }
      }
      TypedExprKind::Let { binding, init, body } => {
        let (init_reusable, init_cow) = self.classify_proj_yield(init);
        self.scan_expr(init);
        self.seen_non_trivial_before = true;
        if !(binding.idx == self.target.0 && binding.sym == self.target.1) {
          let b_key = (binding.idx, binding.sym.clone());
          let was_reusable = self.reusable_proj_locals.contains(&b_key);
          let was_cow = self.cow_proj_locals.contains(&b_key);
          if init_reusable && is_reusable_heap_field_ty(binding.ty.as_ref()) {
            self.reusable_proj_locals.insert(b_key.clone());
          } else {
            self.reusable_proj_locals.remove(&b_key);
          }
          if init_cow && is_cow_collection_ty(binding.ty.as_ref()) {
            self.cow_proj_locals.insert(b_key.clone());
          } else {
            self.cow_proj_locals.remove(&b_key);
          }

          self.control_depth += 1;
          self.scan_block(body);
          self.control_depth -= 1;

          if was_reusable {
            self.reusable_proj_locals.insert(b_key.clone());
          } else {
            self.reusable_proj_locals.remove(&b_key);
          }
          if was_cow {
            self.cow_proj_locals.insert(b_key);
          } else {
            self.cow_proj_locals.remove(&b_key);
          }
        }
      }
      TypedExprKind::If {
        cond,
        then_branch,
        else_branch,
      } => {
        self.scan_expr(cond);
        self.seen_non_trivial_before = true;
        self.control_depth += 1;
        self.scan_expr(then_branch);
        self.scan_expr(else_branch);
        self.control_depth -= 1;
      }
      TypedExprKind::Match { scrutinee, arms, .. } => {
        self.scan_expr(scrutinee);
        self.seen_non_trivial_before = true;
        self.control_depth += 1;
        for arm in arms {
          let shadowed = match &arm.pattern {
            TypedMatchPattern::Variant { bindings, .. } => bindings.iter().any(|b| b.idx == self.target.0 && b.sym == self.target.1),
            TypedMatchPattern::Wildcard => false,
          };
          if !shadowed {
            let mut removed_r = Vec::new();
            let mut removed_c = Vec::new();
            if let TypedMatchPattern::Variant { bindings, .. } = &arm.pattern {
              for b in bindings {
                let k = (b.idx, b.sym.clone());
                if self.reusable_proj_locals.remove(&k) {
                  removed_r.push(k.clone());
                }
                if self.cow_proj_locals.remove(&k) {
                  removed_c.push(k);
                }
              }
            }
            self.scan_expr(&arm.body);
            for k in removed_r {
              self.reusable_proj_locals.insert(k);
            }
            for k in removed_c {
              self.cow_proj_locals.insert(k);
            }
          }
        }
        self.control_depth -= 1;
      }
      TypedExprKind::Lambda(lfn) => {
        self.scan_lambda(lfn, false);
      }
      TypedExprKind::Do(xs) => {
        self.scan_block(xs);
      }
      TypedExprKind::CallProc { proc, args } => {
        for (i, x) in args.iter().enumerate() {
          let (reusable, cow) = self.classify_proj_yield(x);
          if reusable && is_inplace_consuming_proc(*proc, i) {
            self.has_consumed_heap_projection = true;
          }
          if cow && is_cow_collection_mutating_proc(*proc, i) {
            self.has_consumed_cow_collection_projection = true;
          }
        }
        for x in args {
          self.scan_expr(x);
        }
        self.seen_non_trivial_before = true;
      }
      TypedExprKind::CallMethod { receiver, method, args } => {
        let (reusable, cow) = self.classify_proj_yield(receiver);
        if reusable && is_inplace_consuming_method(method, receiver.ty.as_ref()) {
          self.has_consumed_heap_projection = true;
        }
        if cow && is_cow_collection_mutating_method(method, receiver.ty.as_ref()) {
          self.has_consumed_cow_collection_projection = true;
        }
        self.scan_expr(receiver);
        for a in args {
          self.scan_expr(a);
        }
        self.seen_non_trivial_before = true;
      }
      TypedExprKind::TraitCall {
        trait_ref,
        receiver,
        method,
        args,
        ..
      } => {
        let (reusable, cow) = self.classify_proj_yield(receiver);
        if reusable && is_inplace_consuming_method(method.ref_str(), receiver.ty.as_ref()) {
          self.has_consumed_heap_projection = true;
        }
        if cow && is_cow_collection_mutating_method(method.ref_str(), receiver.ty.as_ref()) {
          self.has_consumed_cow_collection_projection = true;
        }
        self.scan_expr(trait_ref);
        self.scan_expr(receiver);
        for a in args {
          self.scan_expr(a);
        }
        self.seen_non_trivial_before = true;
      }
      TypedExprKind::CallDirect {
        callee_ns,
        callee_def,
        args,
      } => {
        let sig = self.callee_consumes.get(&(callee_ns.clone(), callee_def.clone()));
        for (i, a) in args.iter().enumerate() {
          let (reusable, cow) = self.classify_proj_yield(a);
          if reusable || cow {
            let slot_consumes = sig.and_then(|v| v.get(i)).copied().unwrap_or(false)
              || is_core_consuming_direct_call(callee_ns.as_ref(), callee_def.as_ref(), i);
            if slot_consumes {
              if reusable {
                self.has_consumed_heap_projection = true;
              }
              if cow {
                self.has_consumed_cow_collection_projection = true;
              }
            }
          }
        }
        for a in args {
          self.scan_expr(a);
        }
        self.seen_non_trivial_before = true;
      }
      TypedExprKind::Recur(xs) => {
        if let Some(cur_recur) = self.recur_consumes_stack.last() {
          for (i, x) in xs.iter().enumerate() {
            if cur_recur.get(i).copied().unwrap_or(false) {
              let (reusable, cow) = self.classify_proj_yield(x);
              if reusable {
                self.has_consumed_heap_projection = true;
              }
              if cow {
                self.has_consumed_cow_collection_projection = true;
              }
            }
          }
        }
        for x in xs {
          self.scan_expr(x);
        }
        self.seen_non_trivial_before = true;
      }
      TypedExprKind::ListLiteral { elements: xs, .. }
      | TypedExprKind::TupleLiteral { elements: xs }
      | TypedExprKind::SetLiteral { elements: xs, .. }
      | TypedExprKind::EnumConstruct { payloads: xs, .. } => {
        for x in xs {
          self.scan_expr(x);
        }
        self.seen_non_trivial_before = true;
      }
      TypedExprKind::CallDynamic { callee, args } => {
        if let TypedExprKind::Lambda(lfn) = &callee.kind {
          let lfn_consumes = compute_lambda_param_consumes(lfn, self.callee_consumes);
          for (i, a) in args.iter().enumerate() {
            if lfn_consumes.get(i).copied().unwrap_or(false) {
              let (reusable, cow) = self.classify_proj_yield(a);
              if reusable {
                self.has_consumed_heap_projection = true;
              }
              if cow {
                self.has_consumed_cow_collection_projection = true;
              }
            }
          }
          self.scan_lambda(lfn, true);
        } else {
          self.scan_expr(callee);
        }
        for a in args {
          self.scan_expr(a);
        }
        self.seen_non_trivial_before = true;
      }
      TypedExprKind::StructConstruct { fields, .. } => {
        for (_, v) in fields {
          self.scan_expr(v);
        }
        self.seen_non_trivial_before = true;
      }
      TypedExprKind::TupleNth { tuple: inner, .. }
      | TypedExprKind::DynBox { value: inner, .. }
      | TypedExprKind::AnyBox { value: inner, .. }
      | TypedExprKind::AnyDowncast { boxed: inner, .. } => {
        self.scan_expr(inner);
        self.seen_non_trivial_before = true;
      }
      TypedExprKind::MapLiteral { entries, .. } => {
        for (k, v) in entries {
          self.scan_expr(k);
          self.scan_expr(v);
        }
        self.seen_non_trivial_before = true;
      }
      TypedExprKind::ResetRef { target, value } => {
        self.scan_expr(target);
        self.scan_expr(value);
        self.seen_non_trivial_before = true;
      }
      TypedExprKind::JsHostBoundary(op) => {
        op.for_each_child(|c| self.scan_expr(c));
        self.seen_non_trivial_before = true;
      }
      TypedExprKind::Opaque(_) => {
        self.invalid = true;
      }
    }
  }
}

fn expr_mentions_free_local(expr: &TypedExpr, target: &LocalKey) -> bool {
  match &expr.kind {
    TypedExprKind::Literal(_) | TypedExprKind::GlobalRef { .. } | TypedExprKind::TypeValue(_) => false,
    TypedExprKind::Local { sym, idx } => *idx == target.0 && *sym == target.1,
    TypedExprKind::Opaque(_) => true,
    TypedExprKind::Let { binding, init, body } => {
      expr_mentions_free_local(init, target)
        || (!(binding.idx == target.0 && binding.sym == target.1) && block_mentions_free_local(body, target))
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      expr_mentions_free_local(cond, target)
        || expr_mentions_free_local(then_branch, target)
        || expr_mentions_free_local(else_branch, target)
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      expr_mentions_free_local(scrutinee, target)
        || arms.iter().any(|arm| {
          let shadowed = match &arm.pattern {
            TypedMatchPattern::Variant { bindings, .. } => bindings.iter().any(|b| b.idx == target.0 && b.sym == target.1),
            TypedMatchPattern::Wildcard => false,
          };
          !shadowed && expr_mentions_free_local(&arm.body, target)
        })
    }
    TypedExprKind::Lambda(lfn) => {
      let shadowed = lfn.params.iter().any(|p| p.idx == target.0 && p.sym == target.1)
        || lfn.rest_param.as_ref().is_some_and(|p| p.idx == target.0 && p.sym == target.1);
      !shadowed && block_mentions_free_local(&lfn.body, target)
    }
    TypedExprKind::Do(xs)
    | TypedExprKind::Recur(xs)
    | TypedExprKind::CallDirect { args: xs, .. }
    | TypedExprKind::CallProc { args: xs, .. }
    | TypedExprKind::ListLiteral { elements: xs, .. }
    | TypedExprKind::TupleLiteral { elements: xs }
    | TypedExprKind::SetLiteral { elements: xs, .. }
    | TypedExprKind::EnumConstruct { payloads: xs, .. } => xs.iter().any(|x| expr_mentions_free_local(x, target)),
    TypedExprKind::CallDynamic { callee, args } => {
      expr_mentions_free_local(callee, target) || args.iter().any(|a| expr_mentions_free_local(a, target))
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      expr_mentions_free_local(receiver, target) || args.iter().any(|a| expr_mentions_free_local(a, target))
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      expr_mentions_free_local(trait_ref, target)
        || expr_mentions_free_local(receiver, target)
        || args.iter().any(|a| expr_mentions_free_local(a, target))
    }
    TypedExprKind::StructConstruct { fields, .. } => fields.iter().any(|(_, v)| expr_mentions_free_local(v, target)),
    TypedExprKind::StructFieldGet { target: inner, .. }
    | TypedExprKind::TupleNth { tuple: inner, .. }
    | TypedExprKind::DynBox { value: inner, .. }
    | TypedExprKind::AnyBox { value: inner, .. }
    | TypedExprKind::AnyDowncast { boxed: inner, .. } => expr_mentions_free_local(inner, target),
    TypedExprKind::StructFieldUpdate { target: inner, updates } => {
      expr_mentions_free_local(inner, target) || updates.iter().any(|u| expr_mentions_free_local(&u.value, target))
    }
    TypedExprKind::MapLiteral { entries, .. } => entries
      .iter()
      .any(|(k, v)| expr_mentions_free_local(k, target) || expr_mentions_free_local(v, target)),
    TypedExprKind::ResetRef { target: inner, value } => {
      expr_mentions_free_local(inner, target) || expr_mentions_free_local(value, target)
    }
    TypedExprKind::JsHostBoundary(op) => {
      let mut found = false;
      op.for_each_child(|c| {
        if expr_mentions_free_local(c, target) {
          found = true;
        }
      });
      found
    }
  }
}

fn block_mentions_free_local(block: &[TypedExpr], target: &LocalKey) -> bool {
  block.iter().any(|e| expr_mentions_free_local(e, target))
}

#[cfg(test)]
fn is_already_leading_projection_prefix(block: &[TypedExpr], target: &LocalKey) -> bool {
  is_already_hoisted_prefix(block, target, false)
}

fn is_already_hoisted_prefix(block: &[TypedExpr], target: &LocalKey, require_consume_anchor: bool) -> bool {
  let mut cur: &[TypedExpr] = block;
  let mut peeled = 0usize;
  while cur.len() == 1 {
    if let TypedExprKind::Let { binding, init, body } = &cur[0].kind
      && let TypedExprKind::StructFieldGet { target: get_target, .. } = &init.kind
      && is_matching_local(get_target, target)
    {
      peeled += 1;
      if binding.idx == target.0 && binding.sym == target.1 {
        return !require_consume_anchor;
      }
      cur = body.as_slice();
    } else {
      break;
    }
  }
  if peeled == 0 {
    return false;
  }
  let mut has_anchor = false;
  if cur.len() == 1
    && let TypedExprKind::Let { binding, init, body } = &cur[0].kind
    && is_matching_local(init, target)
  {
    has_anchor = true;
    if binding.idx == target.0 && binding.sym == target.1 {
      return true;
    }
    cur = body.as_slice();
  }
  if require_consume_anchor && !has_anchor {
    return false;
  }
  !block_mentions_free_local(cur, target)
}

/// Defer outer hoisting into the single active branch/arm when `slice` is a single
/// `If` or `Match` whose condition/scrutinee does not consume a projected field of
/// `target` (nor project `target` inside a `Lambda`) and at most one branch/arm
/// references `target`. This avoids projecting heap fields along fast-fail error/guard
/// branches where `target` is dropped untouched.
fn should_defer_to_single_branch(
  slice: &[TypedExpr],
  target: &LocalKey,
  local_ty: &Arc<CalcitTypeAnnotation>,
  struct_def: &CalcitStructDef,
  ctx: &HoistCtx<'_>,
) -> bool {
  if slice.len() != 1 {
    return false;
  }
  match &slice[0].kind {
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      let mut cond_scan = ScanState::new(target, local_ty, struct_def, ctx.callee_consumes, ctx.current_recur_consumes());
      cond_scan.scan_expr(cond);
      if cond_scan.invalid || cond_scan.has_consumed_heap_projection || cond_scan.projected_inside_lambda {
        return false;
      }
      let active_branches =
        usize::from(expr_mentions_free_local(then_branch, target)) + usize::from(expr_mentions_free_local(else_branch, target));
      active_branches == 1
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      let mut scrut_scan = ScanState::new(target, local_ty, struct_def, ctx.callee_consumes, ctx.current_recur_consumes());
      scrut_scan.scan_expr(scrutinee);
      if scrut_scan.invalid || scrut_scan.has_consumed_heap_projection || scrut_scan.projected_inside_lambda {
        return false;
      }
      let active_arms = arms
        .iter()
        .filter(|arm| {
          let shadowed = match &arm.pattern {
            TypedMatchPattern::Variant { bindings, .. } => bindings.iter().any(|b| b.idx == target.0 && b.sym == target.1),
            TypedMatchPattern::Wildcard => false,
          };
          !shadowed && expr_mentions_free_local(&arm.body, target)
        })
        .count();
      active_arms == 1
    }
    _ => false,
  }
}

fn make_target_field_get(
  local_key: &LocalKey,
  local_ty: &Arc<CalcitTypeAnnotation>,
  field: &EdnTag,
  field_index: usize,
  field_ty: Arc<CalcitTypeAnnotation>,
  location: Option<Arc<calcit_core::calcit::NodeLocation>>,
) -> TypedExpr {
  TypedExpr {
    ty: field_ty,
    kind: TypedExprKind::StructFieldGet {
      target: Box::new(TypedExpr {
        ty: local_ty.clone(),
        kind: TypedExprKind::Local {
          sym: local_key.1.clone(),
          idx: local_key.0,
        },
        location: location.clone(),
      }),
      field: field.clone(),
      field_index: Some(field_index),
    },
    location,
  }
}

fn drain_owned_update_chain(expr: &mut TypedExpr) -> Vec<TypedStructFieldUpdate> {
  let mut chain_rev: Vec<Vec<TypedStructFieldUpdate>> = Vec::new();
  let mut cur = std::mem::replace(
    expr,
    TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::Unit),
      kind: TypedExprKind::Literal(TypedLiteral::Unit),
      location: None,
    },
  );
  while let TypedExprKind::StructFieldUpdate { target, updates } = cur.kind {
    chain_rev.push(updates);
    cur = *target;
  }
  let mut out = Vec::new();
  for vec in chain_rev.into_iter().rev() {
    out.extend(vec);
  }
  out
}

fn expand_struct_updates_in_block(
  block: &mut [TypedExpr],
  target: &LocalKey,
  local_ty: &Arc<CalcitTypeAnnotation>,
  struct_def: &CalcitStructDef,
  synth_idx: &mut calcit_core::typed_ir::FreshLocalAlloc,
) {
  for expr in block {
    expand_struct_updates_in_expr(expr, target, local_ty, struct_def, synth_idx);
  }
}

fn expand_struct_updates_in_expr(
  expr: &mut TypedExpr,
  target: &LocalKey,
  local_ty: &Arc<CalcitTypeAnnotation>,
  struct_def: &CalcitStructDef,
  synth_idx: &mut calcit_core::typed_ir::FreshLocalAlloc,
) {
  if peel_update_chain_on_target(expr, target).is_some() {
    let expr_ty = expr.ty.clone();
    let expr_loc = expr.location.clone();
    let mut all_updates = drain_owned_update_chain(expr);
    for u in &mut all_updates {
      expand_struct_updates_in_expr(&mut u.value, target, local_ty, struct_def, synth_idx);
    }

    let mut seen_check: HashSet<EdnTag> = HashSet::with_capacity(all_updates.len());
    let has_dup_tag = all_updates.iter().any(|u| !seen_check.insert(u.field.clone()));

    let sdef_arc = Arc::new(struct_def.clone());
    if !has_dup_tag {
      let mut updated_tags: HashSet<EdnTag> = HashSet::with_capacity(all_updates.len());
      let mut fields: Vec<(EdnTag, TypedExpr)> = Vec::with_capacity(struct_def.fields.len());
      for u in all_updates {
        updated_tags.insert(u.field.clone());
        fields.push((u.field, u.value));
      }
      for (i, f_tag) in struct_def.fields.iter().enumerate() {
        if !updated_tags.contains(f_tag) {
          let f_ty = resolve_instantiated_field_ty(local_ty.as_ref(), struct_def, f_tag, i)
            .expect("pre-validated instantiated struct field type");
          fields.push((
            f_tag.clone(),
            make_target_field_get(target, local_ty, f_tag, i, f_ty, expr_loc.clone()),
          ));
        }
      }
      *expr = TypedExpr {
        ty: expr_ty,
        kind: TypedExprKind::StructConstruct {
          struct_def: Some(sdef_arc),
          fields,
        },
        location: expr_loc,
      };
      return;
    }

    // Duplicate field tags in update chain: evaluate every update value left-to-right
    // in fresh `Let` bindings so side effects and drops of superseded heap values stay exact.
    let mut temp_bindings: Vec<(TypedParam, TypedExpr)> = Vec::with_capacity(all_updates.len());
    let mut last_param_for_tag: HashMap<EdnTag, TypedParam> = HashMap::with_capacity(struct_def.fields.len());
    for u in all_updates {
      let idx = synth_idx.alloc().expect("pre-checked duplicate struct update fresh local capacity");
      let clean = u.field.ref_str().trim_start_matches(':');
      let sym: Arc<str> = Arc::from(format!("__upd{idx}_{clean}"));
      let param = TypedParam {
        sym,
        idx,
        ty: u.value.ty.clone(),
      };
      last_param_for_tag.insert(u.field, param.clone());
      temp_bindings.push((param, u.value));
    }

    let mut fields: Vec<(EdnTag, TypedExpr)> = Vec::with_capacity(struct_def.fields.len());
    for (i, f_tag) in struct_def.fields.iter().enumerate() {
      if let Some(p) = last_param_for_tag.get(f_tag) {
        fields.push((
          f_tag.clone(),
          TypedExpr {
            ty: p.ty.clone(),
            kind: TypedExprKind::Local {
              sym: p.sym.clone(),
              idx: p.idx,
            },
            location: expr_loc.clone(),
          },
        ));
      } else {
        let f_ty =
          resolve_instantiated_field_ty(local_ty.as_ref(), struct_def, f_tag, i).expect("pre-validated instantiated struct field type");
        fields.push((
          f_tag.clone(),
          make_target_field_get(target, local_ty, f_tag, i, f_ty, expr_loc.clone()),
        ));
      }
    }

    let mut wrapped = TypedExpr {
      ty: expr_ty.clone(),
      kind: TypedExprKind::StructConstruct {
        struct_def: Some(sdef_arc),
        fields,
      },
      location: expr_loc.clone(),
    };
    for (param, init) in temp_bindings.into_iter().rev() {
      wrapped = TypedExpr {
        ty: expr_ty.clone(),
        kind: TypedExprKind::Let {
          binding: param,
          init: Box::new(init),
          body: vec![wrapped],
        },
        location: expr_loc.clone(),
      };
    }
    *expr = wrapped;
    return;
  }

  match &mut expr.kind {
    TypedExprKind::Literal(_)
    | TypedExprKind::Local { .. }
    | TypedExprKind::GlobalRef { .. }
    | TypedExprKind::TypeValue(_)
    | TypedExprKind::Opaque(_) => {}
    TypedExprKind::Let { binding, init, body } => {
      expand_struct_updates_in_expr(init, target, local_ty, struct_def, synth_idx);
      if !(binding.idx == target.0 && binding.sym == target.1) {
        expand_struct_updates_in_block(body, target, local_ty, struct_def, synth_idx);
      }
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      expand_struct_updates_in_expr(cond, target, local_ty, struct_def, synth_idx);
      expand_struct_updates_in_expr(then_branch, target, local_ty, struct_def, synth_idx);
      expand_struct_updates_in_expr(else_branch, target, local_ty, struct_def, synth_idx);
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      expand_struct_updates_in_expr(scrutinee, target, local_ty, struct_def, synth_idx);
      for arm in arms {
        let shadowed = match &arm.pattern {
          TypedMatchPattern::Variant { bindings, .. } => bindings.iter().any(|b| b.idx == target.0 && b.sym == target.1),
          TypedMatchPattern::Wildcard => false,
        };
        if !shadowed {
          expand_struct_updates_in_expr(&mut arm.body, target, local_ty, struct_def, synth_idx);
        }
      }
    }
    TypedExprKind::Lambda(lfn) => {
      let shadowed = lfn.params.iter().any(|p| p.idx == target.0 && p.sym == target.1)
        || lfn.rest_param.as_ref().is_some_and(|p| p.idx == target.0 && p.sym == target.1);
      if !shadowed {
        expand_struct_updates_in_block(&mut lfn.body, target, local_ty, struct_def, synth_idx);
      }
    }
    TypedExprKind::Do(xs)
    | TypedExprKind::Recur(xs)
    | TypedExprKind::CallDirect { args: xs, .. }
    | TypedExprKind::CallProc { args: xs, .. }
    | TypedExprKind::ListLiteral { elements: xs, .. }
    | TypedExprKind::TupleLiteral { elements: xs }
    | TypedExprKind::SetLiteral { elements: xs, .. }
    | TypedExprKind::EnumConstruct { payloads: xs, .. } => {
      expand_struct_updates_in_block(xs, target, local_ty, struct_def, synth_idx);
    }
    TypedExprKind::CallDynamic { callee, args } => {
      expand_struct_updates_in_expr(callee, target, local_ty, struct_def, synth_idx);
      expand_struct_updates_in_block(args, target, local_ty, struct_def, synth_idx);
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      expand_struct_updates_in_expr(receiver, target, local_ty, struct_def, synth_idx);
      expand_struct_updates_in_block(args, target, local_ty, struct_def, synth_idx);
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      expand_struct_updates_in_expr(trait_ref, target, local_ty, struct_def, synth_idx);
      expand_struct_updates_in_expr(receiver, target, local_ty, struct_def, synth_idx);
      expand_struct_updates_in_block(args, target, local_ty, struct_def, synth_idx);
    }
    TypedExprKind::StructConstruct { fields, .. } => {
      for (_, v) in fields {
        expand_struct_updates_in_expr(v, target, local_ty, struct_def, synth_idx);
      }
    }
    TypedExprKind::StructFieldGet { target: inner, .. }
    | TypedExprKind::TupleNth { tuple: inner, .. }
    | TypedExprKind::DynBox { value: inner, .. }
    | TypedExprKind::AnyBox { value: inner, .. }
    | TypedExprKind::AnyDowncast { boxed: inner, .. } => {
      expand_struct_updates_in_expr(inner, target, local_ty, struct_def, synth_idx);
    }
    TypedExprKind::StructFieldUpdate { target: inner, updates } => {
      expand_struct_updates_in_expr(inner, target, local_ty, struct_def, synth_idx);
      for u in updates {
        expand_struct_updates_in_expr(&mut u.value, target, local_ty, struct_def, synth_idx);
      }
    }
    TypedExprKind::MapLiteral { entries, .. } => {
      for (k, v) in entries {
        expand_struct_updates_in_expr(k, target, local_ty, struct_def, synth_idx);
        expand_struct_updates_in_expr(v, target, local_ty, struct_def, synth_idx);
      }
    }
    TypedExprKind::ResetRef { target: inner, value } => {
      expand_struct_updates_in_expr(inner, target, local_ty, struct_def, synth_idx);
      expand_struct_updates_in_expr(value, target, local_ty, struct_def, synth_idx);
    }
    TypedExprKind::JsHostBoundary(op) => {
      op.for_each_child_mut(&mut |c: &mut TypedExpr| {
        expand_struct_updates_in_expr(c, target, local_ty, struct_def, synth_idx);
      });
    }
  }
}

fn rewrite_field_gets_in_block(block: &mut [TypedExpr], target: &LocalKey, replacements: &HashMap<EdnTag, LocalKey>) {
  for expr in block {
    rewrite_field_gets_in_expr(expr, target, replacements);
  }
}

fn rewrite_field_gets_in_expr(expr: &mut TypedExpr, target: &LocalKey, replacements: &HashMap<EdnTag, LocalKey>) {
  if let TypedExprKind::StructFieldGet {
    target: get_target, field, ..
  } = &expr.kind
    && is_matching_local(get_target, target)
    && let Some((fresh_idx, fresh_sym)) = replacements.get(field)
  {
    expr.kind = TypedExprKind::Local {
      sym: fresh_sym.clone(),
      idx: *fresh_idx,
    };
    return;
  }

  match &mut expr.kind {
    TypedExprKind::Literal(_)
    | TypedExprKind::Local { .. }
    | TypedExprKind::GlobalRef { .. }
    | TypedExprKind::TypeValue(_)
    | TypedExprKind::Opaque(_) => {}
    TypedExprKind::Let { binding, init, body } => {
      rewrite_field_gets_in_expr(init, target, replacements);
      if !(binding.idx == target.0 && binding.sym == target.1) {
        rewrite_field_gets_in_block(body, target, replacements);
      }
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      rewrite_field_gets_in_expr(cond, target, replacements);
      rewrite_field_gets_in_expr(then_branch, target, replacements);
      rewrite_field_gets_in_expr(else_branch, target, replacements);
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      rewrite_field_gets_in_expr(scrutinee, target, replacements);
      for arm in arms {
        let shadowed = match &arm.pattern {
          TypedMatchPattern::Variant { bindings, .. } => bindings.iter().any(|b| b.idx == target.0 && b.sym == target.1),
          TypedMatchPattern::Wildcard => false,
        };
        if !shadowed {
          rewrite_field_gets_in_expr(&mut arm.body, target, replacements);
        }
      }
    }
    TypedExprKind::Lambda(lfn) => {
      let shadowed = lfn.params.iter().any(|p| p.idx == target.0 && p.sym == target.1)
        || lfn.rest_param.as_ref().is_some_and(|p| p.idx == target.0 && p.sym == target.1);
      if !shadowed {
        rewrite_field_gets_in_block(&mut lfn.body, target, replacements);
      }
    }
    TypedExprKind::Do(xs)
    | TypedExprKind::Recur(xs)
    | TypedExprKind::CallDirect { args: xs, .. }
    | TypedExprKind::CallProc { args: xs, .. }
    | TypedExprKind::ListLiteral { elements: xs, .. }
    | TypedExprKind::TupleLiteral { elements: xs }
    | TypedExprKind::SetLiteral { elements: xs, .. }
    | TypedExprKind::EnumConstruct { payloads: xs, .. } => {
      rewrite_field_gets_in_block(xs, target, replacements);
    }
    TypedExprKind::CallDynamic { callee, args } => {
      rewrite_field_gets_in_expr(callee, target, replacements);
      rewrite_field_gets_in_block(args, target, replacements);
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      rewrite_field_gets_in_expr(receiver, target, replacements);
      rewrite_field_gets_in_block(args, target, replacements);
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      rewrite_field_gets_in_expr(trait_ref, target, replacements);
      rewrite_field_gets_in_expr(receiver, target, replacements);
      rewrite_field_gets_in_block(args, target, replacements);
    }
    TypedExprKind::StructConstruct { fields, .. } => {
      for (_, v) in fields {
        rewrite_field_gets_in_expr(v, target, replacements);
      }
    }
    TypedExprKind::StructFieldGet { target: inner, .. }
    | TypedExprKind::TupleNth { tuple: inner, .. }
    | TypedExprKind::DynBox { value: inner, .. }
    | TypedExprKind::AnyBox { value: inner, .. }
    | TypedExprKind::AnyDowncast { boxed: inner, .. } => {
      rewrite_field_gets_in_expr(inner, target, replacements);
    }
    TypedExprKind::StructFieldUpdate { target: inner, updates } => {
      rewrite_field_gets_in_expr(inner, target, replacements);
      for u in updates {
        rewrite_field_gets_in_expr(&mut u.value, target, replacements);
      }
    }
    TypedExprKind::MapLiteral { entries, .. } => {
      for (k, v) in entries {
        rewrite_field_gets_in_expr(k, target, replacements);
        rewrite_field_gets_in_expr(v, target, replacements);
      }
    }
    TypedExprKind::ResetRef { target: inner, value } => {
      rewrite_field_gets_in_expr(inner, target, replacements);
      rewrite_field_gets_in_expr(value, target, replacements);
    }
    TypedExprKind::JsHostBoundary(op) => {
      op.for_each_child_mut(&mut |c: &mut TypedExpr| rewrite_field_gets_in_expr(c, target, replacements));
    }
  }
}

fn try_hoist_candidates_in_slice(
  slice: &mut [TypedExpr],
  struct_env: &StructLocalEnv,
  live_after: &HashSet<LocalKey>,
  recur_captured_outer: &HashSet<LocalKey>,
  ctx: &HoistCtx<'_>,
  synth_idx: &mut calcit_core::typed_ir::FreshLocalAlloc,
) -> Vec<(TypedParam, TypedExpr)> {
  let mut hoisted_bindings: Vec<(TypedParam, TypedExpr)> = Vec::new();
  let candidates = live_struct_locals(struct_env);

  for (local_key, local_ty, struct_def) in candidates {
    if live_after.contains(&local_key) || recur_captured_outer.contains(&local_key) {
      continue;
    }

    let mut scan = ScanState::new(
      &local_key,
      &local_ty,
      &struct_def,
      ctx.callee_consumes,
      ctx.current_recur_consumes(),
    );
    scan.scan_block(slice);

    if scan.invalid || scan.total_projections == 0 || scan.single_at_immediate_top {
      continue;
    }

    let worth_hoisting = if scan.has_struct_field_update {
      scan.has_consumed_cow_collection_projection
    } else {
      scan.has_consumed_heap_projection || scan.projected_inside_lambda
    };
    if !worth_hoisting {
      continue;
    }

    let emit_consume_anchor = scan.has_consumed_heap_projection;
    if !scan.has_struct_field_update && is_already_hoisted_prefix(slice, &local_key, emit_consume_anchor) {
      continue;
    }

    if should_defer_to_single_branch(slice, &local_key, &local_ty, &struct_def, ctx) {
      continue;
    }

    let mut fields: Vec<ProjectedField> = scan.fields.into_values().collect();
    fields.sort_by_key(|f| (f.resolved_index, f.first_seen));

    let needed_locals = fields.len() + usize::from(emit_consume_anchor) + scan.dup_update_temp_count;
    if !synth_idx.has_capacity(needed_locals) {
      continue;
    }

    if scan.has_struct_field_update {
      expand_struct_updates_in_block(slice, &local_key, &local_ty, &struct_def, synth_idx);
    }

    let anchor_loc = fields.last().and_then(|f| f.location.clone());
    let mut replacements: HashMap<EdnTag, LocalKey> = HashMap::with_capacity(fields.len());
    for proj in fields {
      let idx = synth_idx.alloc().expect("pre-checked field hoist fresh local capacity");
      let clean_field = proj.field.ref_str().trim_start_matches(':');
      let sym: Arc<str> = Arc::from(format!("__proj{idx}_{clean_field}"));
      let fresh = TypedParam {
        sym: sym.clone(),
        idx,
        ty: proj.field_ty.clone(),
      };
      let field_get = TypedExpr {
        ty: proj.field_ty,
        kind: TypedExprKind::StructFieldGet {
          target: Box::new(TypedExpr {
            ty: local_ty.clone(),
            kind: TypedExprKind::Local {
              sym: local_key.1.clone(),
              idx: local_key.0,
            },
            location: proj.location.clone(),
          }),
          field: proj.field.clone(),
          field_index: proj.field_index,
        },
        location: proj.location,
      };
      replacements.insert(proj.field, (idx, sym));
      hoisted_bindings.push((fresh, field_get));
    }

    rewrite_field_gets_in_block(slice, &local_key, &replacements);

    if emit_consume_anchor {
      let anchor_idx = synth_idx.alloc().expect("pre-checked consume anchor fresh local capacity");
      let anchor_param = TypedParam {
        sym: local_key.1.clone(),
        idx: anchor_idx,
        ty: local_ty.clone(),
      };
      let anchor_init = TypedExpr {
        ty: local_ty,
        kind: TypedExprKind::Local {
          sym: local_key.1,
          idx: local_key.0,
        },
        location: anchor_loc,
      };
      hoisted_bindings.push((anchor_param, anchor_init));
    }
  }

  hoisted_bindings
}

fn try_hoist_cascade_in_slice(
  slice: &mut [TypedExpr],
  struct_env: &mut StructLocalEnv,
  live_after: &HashSet<LocalKey>,
  recur_captured_outer: &HashSet<LocalKey>,
  ctx: &HoistCtx<'_>,
  synth_idx: &mut calcit_core::typed_ir::FreshLocalAlloc,
) -> Vec<(TypedParam, TypedExpr)> {
  let mut all_bindings: Vec<(TypedParam, TypedExpr)> = Vec::new();
  for _ in 0..MAX_CASCADE_HOIST_ROUNDS {
    let round = try_hoist_candidates_in_slice(slice, struct_env, live_after, recur_captured_outer, ctx, synth_idx);
    if round.is_empty() {
      break;
    }
    let mut pushed_nested_struct = false;
    for (param, init) in &round {
      // Do not push unused ownership-anchor bindings (`init == Local(s)`) as new struct candidates.
      if !matches!(init.kind, TypedExprKind::Local { .. }) {
        push_param(struct_env, param);
        if resolve_nominal_struct_ty(param.ty.as_ref()).is_some() {
          pushed_nested_struct = true;
        }
      }
    }
    all_bindings.extend(round);
    if !pushed_nested_struct {
      break;
    }
  }
  all_bindings
}

fn pop_non_anchor_bindings(struct_env: &mut StructLocalEnv, bindings: &[(TypedParam, TypedExpr)]) {
  for (param, init) in bindings.iter().rev() {
    if !matches!(init.kind, TypedExprKind::Local { .. }) {
      pop_param(struct_env, param);
    }
  }
}

fn wrap_block_in_lets(mut body: Vec<TypedExpr>, bindings: Vec<(TypedParam, TypedExpr)>) -> Vec<TypedExpr> {
  if bindings.is_empty() {
    return body;
  }
  let block_ty = body
    .last()
    .map(|e| e.ty.clone())
    .unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Unit));
  let block_loc = body.first().and_then(|e| e.location.clone());
  for (fresh, init) in bindings.into_iter().rev() {
    body = vec![TypedExpr {
      ty: block_ty.clone(),
      kind: TypedExprKind::Let {
        binding: fresh,
        init: Box::new(init),
        body,
      },
      location: block_loc.clone(),
    }];
  }
  body
}

fn hoist_in_block(
  block: &mut Vec<TypedExpr>,
  struct_env: &mut StructLocalEnv,
  live_after: &HashSet<LocalKey>,
  recur_captured_outer: &HashSet<LocalKey>,
  ctx: &mut HoistCtx<'_>,
  synth_idx: &mut calcit_core::typed_ir::FreshLocalAlloc,
) {
  if block.is_empty() {
    return;
  }

  let hoisted_top = try_hoist_cascade_in_slice(block.as_mut_slice(), struct_env, live_after, recur_captured_outer, ctx, synth_idx);

  let len = block.len();
  let mut idx = 0usize;
  while idx < len {
    if idx > 0 {
      let suffix_bindings = try_hoist_cascade_in_slice(&mut block[idx..], struct_env, live_after, recur_captured_outer, ctx, synth_idx);
      if !suffix_bindings.is_empty() {
        let mut suffix_vec: Vec<TypedExpr> = block.drain(idx..).collect();
        hoist_in_block(&mut suffix_vec, struct_env, live_after, recur_captured_outer, ctx, synth_idx);
        pop_non_anchor_bindings(struct_env, &suffix_bindings);
        let wrapped_suffix = wrap_block_in_lets(suffix_vec, suffix_bindings);
        block.extend(wrapped_suffix);
        break;
      }
    }

    if idx == 0 && len == 1 {
      // `block[0..1]` was already checked by `hoisted_top`; recurse directly into children.
      hoist_in_expr_children(&mut block[0], struct_env, live_after, recur_captured_outer, ctx, synth_idx);
    } else if idx + 1 == block.len() {
      hoist_in_scope_expr(&mut block[idx], struct_env, live_after, recur_captured_outer, ctx, synth_idx);
    } else {
      let mut elem_live = live_after.clone();
      let mut shadowed = HashSet::new();
      collect_active_struct_refs_in_block(&block[idx + 1..], struct_env, &mut shadowed, &mut elem_live);
      hoist_in_scope_expr(&mut block[idx], struct_env, &elem_live, recur_captured_outer, ctx, synth_idx);
    }
    idx += 1;
  }

  pop_non_anchor_bindings(struct_env, &hoisted_top);

  if !hoisted_top.is_empty() {
    let taken = std::mem::take(block);
    *block = wrap_block_in_lets(taken, hoisted_top);
  }
}

fn hoist_in_scope_expr(
  expr: &mut TypedExpr,
  struct_env: &mut StructLocalEnv,
  live_after: &HashSet<LocalKey>,
  recur_captured_outer: &HashSet<LocalKey>,
  ctx: &mut HoistCtx<'_>,
  synth_idx: &mut calcit_core::typed_ir::FreshLocalAlloc,
) {
  if matches!(
    expr.kind,
    TypedExprKind::Literal(_)
      | TypedExprKind::Local { .. }
      | TypedExprKind::GlobalRef { .. }
      | TypedExprKind::TypeValue(_)
      | TypedExprKind::Opaque(_)
  ) {
    return;
  }

  let hoisted_bindings = try_hoist_cascade_in_slice(
    std::slice::from_mut(expr),
    struct_env,
    live_after,
    recur_captured_outer,
    ctx,
    synth_idx,
  );

  hoist_in_expr_children(expr, struct_env, live_after, recur_captured_outer, ctx, synth_idx);

  pop_non_anchor_bindings(struct_env, &hoisted_bindings);

  if !hoisted_bindings.is_empty() {
    let expr_ty = expr.ty.clone();
    let expr_loc = expr.location.clone();
    let mut wrapped = std::mem::replace(
      expr,
      TypedExpr {
        ty: expr_ty.clone(),
        kind: TypedExprKind::Literal(TypedLiteral::Unit),
        location: expr_loc.clone(),
      },
    );
    for (fresh, init) in hoisted_bindings.into_iter().rev() {
      wrapped = TypedExpr {
        ty: expr_ty.clone(),
        kind: TypedExprKind::Let {
          binding: fresh,
          init: Box::new(init),
          body: vec![wrapped],
        },
        location: expr_loc.clone(),
      };
    }
    *expr = wrapped;
  }
}

fn hoist_in_expr_seq(
  xs: &mut [TypedExpr],
  struct_env: &mut StructLocalEnv,
  base_live_after: &HashSet<LocalKey>,
  recur_captured_outer: &HashSet<LocalKey>,
  ctx: &mut HoistCtx<'_>,
  synth_idx: &mut calcit_core::typed_ir::FreshLocalAlloc,
) {
  let len = xs.len();
  for i in 0..len {
    if i + 1 == len {
      hoist_in_scope_expr(&mut xs[i], struct_env, base_live_after, recur_captured_outer, ctx, synth_idx);
    } else {
      let mut item_live = base_live_after.clone();
      let mut shadowed = HashSet::new();
      collect_active_struct_refs_in_block(&xs[i + 1..], struct_env, &mut shadowed, &mut item_live);
      hoist_in_scope_expr(&mut xs[i], struct_env, &item_live, recur_captured_outer, ctx, synth_idx);
    }
  }
}

fn hoist_in_expr_children(
  expr: &mut TypedExpr,
  struct_env: &mut StructLocalEnv,
  live_after: &HashSet<LocalKey>,
  recur_captured_outer: &HashSet<LocalKey>,
  ctx: &mut HoistCtx<'_>,
  synth_idx: &mut calcit_core::typed_ir::FreshLocalAlloc,
) {
  match &mut expr.kind {
    TypedExprKind::Literal(_)
    | TypedExprKind::Local { .. }
    | TypedExprKind::GlobalRef { .. }
    | TypedExprKind::TypeValue(_)
    | TypedExprKind::Opaque(_) => {}
    TypedExprKind::Let { binding, init, body } => {
      let b_key = (binding.idx, binding.sym.clone());
      let mut init_live = live_after.clone();
      let mut shadowed = HashSet::new();
      shadowed.insert(b_key.clone());
      collect_active_struct_refs_in_block(body, struct_env, &mut shadowed, &mut init_live);
      hoist_in_scope_expr(init, struct_env, &init_live, recur_captured_outer, ctx, synth_idx);

      let mut body_live = live_after.clone();
      body_live.remove(&b_key);
      let mut body_recur_caps = recur_captured_outer.clone();
      body_recur_caps.remove(&b_key);
      push_param(struct_env, binding);
      hoist_in_block(body, struct_env, &body_live, &body_recur_caps, ctx, synth_idx);
      pop_param(struct_env, binding);
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      let mut cond_live = live_after.clone();
      let mut shadowed = HashSet::new();
      collect_active_struct_refs_in_expr(then_branch, struct_env, &mut shadowed, &mut cond_live);
      collect_active_struct_refs_in_expr(else_branch, struct_env, &mut shadowed, &mut cond_live);
      hoist_in_scope_expr(cond, struct_env, &cond_live, recur_captured_outer, ctx, synth_idx);
      hoist_in_scope_expr(then_branch, struct_env, live_after, recur_captured_outer, ctx, synth_idx);
      hoist_in_scope_expr(else_branch, struct_env, live_after, recur_captured_outer, ctx, synth_idx);
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      let mut scrut_live = live_after.clone();
      for arm in arms.iter() {
        let mut shadowed = HashSet::new();
        if let TypedMatchPattern::Variant { bindings, .. } = &arm.pattern {
          for b in bindings {
            shadowed.insert((b.idx, b.sym.clone()));
          }
        }
        collect_active_struct_refs_in_expr(&arm.body, struct_env, &mut shadowed, &mut scrut_live);
      }
      hoist_in_scope_expr(scrutinee, struct_env, &scrut_live, recur_captured_outer, ctx, synth_idx);

      for arm in arms {
        let mut arm_live = live_after.clone();
        let mut arm_recur_caps = recur_captured_outer.clone();
        if let TypedMatchPattern::Variant { bindings, .. } = &arm.pattern {
          for b in bindings {
            let k = (b.idx, b.sym.clone());
            arm_live.remove(&k);
            arm_recur_caps.remove(&k);
            push_param(struct_env, b);
          }
        }
        hoist_in_scope_expr(&mut arm.body, struct_env, &arm_live, &arm_recur_caps, ctx, synth_idx);
        if let TypedMatchPattern::Variant { bindings, .. } = &arm.pattern {
          for b in bindings.iter().rev() {
            pop_param(struct_env, b);
          }
        }
      }
    }
    TypedExprKind::Lambda(lfn) => {
      let empty_live: HashSet<LocalKey> = HashSet::new();
      let mut inner_recur_caps = recur_captured_outer.clone();
      if lfn.body.iter().any(expr_has_direct_recur) {
        for (k, _, _) in live_struct_locals(struct_env) {
          inner_recur_caps.insert(k);
        }
      }
      for p in lfn.params.iter().chain(lfn.rest_param.iter()) {
        inner_recur_caps.remove(&(p.idx, p.sym.clone()));
      }
      let lfn_recur = compute_lambda_param_consumes(lfn, ctx.callee_consumes);
      ctx.enclosing_recur_consumes.push(lfn_recur);
      push_fn_params(struct_env, lfn);
      hoist_in_block(&mut lfn.body, struct_env, &empty_live, &inner_recur_caps, ctx, synth_idx);
      pop_fn_params(struct_env, lfn);
      ctx.enclosing_recur_consumes.pop();
    }
    TypedExprKind::Do(xs) => {
      hoist_in_block(xs, struct_env, live_after, recur_captured_outer, ctx, synth_idx);
    }
    TypedExprKind::Recur(xs) => {
      let empty_live: HashSet<LocalKey> = HashSet::new();
      hoist_in_expr_seq(xs, struct_env, &empty_live, recur_captured_outer, ctx, synth_idx);
    }
    TypedExprKind::CallDirect { args: xs, .. }
    | TypedExprKind::CallProc { args: xs, .. }
    | TypedExprKind::ListLiteral { elements: xs, .. }
    | TypedExprKind::TupleLiteral { elements: xs }
    | TypedExprKind::SetLiteral { elements: xs, .. }
    | TypedExprKind::EnumConstruct { payloads: xs, .. } => {
      hoist_in_expr_seq(xs, struct_env, live_after, recur_captured_outer, ctx, synth_idx);
    }
    TypedExprKind::CallDynamic { callee, args } => {
      let mut callee_live = live_after.clone();
      let mut shadowed = HashSet::new();
      collect_active_struct_refs_in_block(args, struct_env, &mut shadowed, &mut callee_live);
      if matches!(callee.kind, TypedExprKind::Lambda(_)) {
        // Preserve `CallDynamic { callee: Lambda(_), args }` shape for downstream `loop_sroa` / `loop_lift`.
        hoist_in_expr_children(callee, struct_env, &callee_live, recur_captured_outer, ctx, synth_idx);
      } else {
        hoist_in_scope_expr(callee, struct_env, &callee_live, recur_captured_outer, ctx, synth_idx);
      }
      hoist_in_expr_seq(args, struct_env, live_after, recur_captured_outer, ctx, synth_idx);
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      let mut recv_live = live_after.clone();
      let mut shadowed = HashSet::new();
      collect_active_struct_refs_in_block(args, struct_env, &mut shadowed, &mut recv_live);
      hoist_in_scope_expr(receiver, struct_env, &recv_live, recur_captured_outer, ctx, synth_idx);
      hoist_in_expr_seq(args, struct_env, live_after, recur_captured_outer, ctx, synth_idx);
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      let mut recv_live = live_after.clone();
      let mut shadowed = HashSet::new();
      collect_active_struct_refs_in_block(args, struct_env, &mut shadowed, &mut recv_live);
      let mut trait_live = recv_live.clone();
      collect_active_struct_refs_in_expr(receiver, struct_env, &mut shadowed, &mut trait_live);
      // Preserve pure `trait_ref` node kind (`GlobalRef` / `TypeValue`) unwrapped.
      hoist_in_expr_children(trait_ref, struct_env, &trait_live, recur_captured_outer, ctx, synth_idx);
      hoist_in_scope_expr(receiver, struct_env, &recv_live, recur_captured_outer, ctx, synth_idx);
      hoist_in_expr_seq(args, struct_env, live_after, recur_captured_outer, ctx, synth_idx);
    }
    TypedExprKind::StructConstruct { fields, .. } => {
      let len = fields.len();
      for i in 0..len {
        if i + 1 == len {
          hoist_in_scope_expr(&mut fields[i].1, struct_env, live_after, recur_captured_outer, ctx, synth_idx);
        } else {
          let mut item_live = live_after.clone();
          let mut shadowed = HashSet::new();
          for (_, later_v) in &fields[i + 1..] {
            collect_active_struct_refs_in_expr(later_v, struct_env, &mut shadowed, &mut item_live);
          }
          hoist_in_scope_expr(&mut fields[i].1, struct_env, &item_live, recur_captured_outer, ctx, synth_idx);
        }
      }
    }
    TypedExprKind::StructFieldGet { target: inner, .. }
    | TypedExprKind::TupleNth { tuple: inner, .. }
    | TypedExprKind::DynBox { value: inner, .. }
    | TypedExprKind::AnyBox { value: inner, .. }
    | TypedExprKind::AnyDowncast { boxed: inner, .. } => {
      hoist_in_scope_expr(inner, struct_env, live_after, recur_captured_outer, ctx, synth_idx);
    }
    TypedExprKind::StructFieldUpdate { target: inner, updates } => {
      let mut target_live = live_after.clone();
      let mut shadowed = HashSet::new();
      for u in updates.iter() {
        collect_active_struct_refs_in_expr(&u.value, struct_env, &mut shadowed, &mut target_live);
      }
      hoist_in_scope_expr(inner, struct_env, &target_live, recur_captured_outer, ctx, synth_idx);
      let len = updates.len();
      for i in 0..len {
        if i + 1 == len {
          hoist_in_scope_expr(&mut updates[i].value, struct_env, live_after, recur_captured_outer, ctx, synth_idx);
        } else {
          let mut item_live = live_after.clone();
          let mut s2 = HashSet::new();
          for u in &updates[i + 1..] {
            collect_active_struct_refs_in_expr(&u.value, struct_env, &mut s2, &mut item_live);
          }
          hoist_in_scope_expr(&mut updates[i].value, struct_env, &item_live, recur_captured_outer, ctx, synth_idx);
        }
      }
    }
    TypedExprKind::MapLiteral { entries, .. } => {
      let len = entries.len();
      for i in 0..len {
        let mut after_entry = live_after.clone();
        if i + 1 < len {
          let mut s2 = HashSet::new();
          for (lk, lv) in &entries[i + 1..] {
            collect_active_struct_refs_in_expr(lk, struct_env, &mut s2, &mut after_entry);
            collect_active_struct_refs_in_expr(lv, struct_env, &mut s2, &mut after_entry);
          }
        }
        let mut key_live = after_entry.clone();
        let mut sk = HashSet::new();
        collect_active_struct_refs_in_expr(&entries[i].1, struct_env, &mut sk, &mut key_live);
        hoist_in_scope_expr(&mut entries[i].0, struct_env, &key_live, recur_captured_outer, ctx, synth_idx);
        hoist_in_scope_expr(&mut entries[i].1, struct_env, &after_entry, recur_captured_outer, ctx, synth_idx);
      }
    }
    TypedExprKind::ResetRef { target: inner, value } => {
      let mut target_live = live_after.clone();
      let mut shadowed = HashSet::new();
      collect_active_struct_refs_in_expr(value, struct_env, &mut shadowed, &mut target_live);
      hoist_in_scope_expr(inner, struct_env, &target_live, recur_captured_outer, ctx, synth_idx);
      hoist_in_scope_expr(value, struct_env, live_after, recur_captured_outer, ctx, synth_idx);
    }
    TypedExprKind::JsHostBoundary(op) => {
      let mut all_live = live_after.clone();
      let mut shadowed = HashSet::new();
      op.for_each_child(|c| collect_active_struct_refs_in_expr(c, struct_env, &mut shadowed, &mut all_live));
      op.for_each_child_mut(&mut |c: &mut TypedExpr| {
        hoist_in_scope_expr(c, struct_env, &all_live, recur_captured_outer, ctx, synth_idx);
      });
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use calcit_core::calcit::CalcitStructDef;
  use calcit_core::perceus_rc::{PerceusDefKind, PerceusExpr, PerceusExprKind, lower_perceus_program, verify_perceus_program};
  use calcit_core::typed_ir::{TypedDef, TypedEffects, TypedExportKind, TypedMatchArm, TypedModule};

  fn ty_num() -> Arc<CalcitTypeAnnotation> {
    Arc::new(CalcitTypeAnnotation::Number)
  }

  fn ty_str() -> Arc<CalcitTypeAnnotation> {
    Arc::new(CalcitTypeAnnotation::String)
  }

  fn ty_bool() -> Arc<CalcitTypeAnnotation> {
    Arc::new(CalcitTypeAnnotation::Bool)
  }

  fn ty_map(k: Arc<CalcitTypeAnnotation>, v: Arc<CalcitTypeAnnotation>) -> Arc<CalcitTypeAnnotation> {
    Arc::new(CalcitTypeAnnotation::Map(k, v))
  }

  fn make_lru_entry_struct() -> Arc<CalcitStructDef> {
    Arc::new(CalcitStructDef {
      definition_ref: Some(Arc::from("test.lru/LruEntry")),
      name: EdnTag::new("LruEntry"),
      fields: Arc::new(vec![EdnTag::new("tick"), EdnTag::new("value")]),
      declaration_fields: None,
      field_types: Arc::new(vec![ty_num(), ty_str()]),
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      field_defaults: Arc::new(vec![]),
      impls: vec![],
    })
  }

  fn make_lru_cache_struct(entry_ty: Arc<CalcitTypeAnnotation>) -> Arc<CalcitStructDef> {
    Arc::new(CalcitStructDef {
      definition_ref: Some(Arc::from("test.lru/LruCache")),
      name: EdnTag::new("LruCache"),
      fields: Arc::new(vec![
        EdnTag::new("capacity"),
        EdnTag::new("entries"),
        EdnTag::new("min-tick"),
        EdnTag::new("next-tick"),
        EdnTag::new("ticks"),
      ]),
      declaration_fields: None,
      field_types: Arc::new(vec![
        ty_num(),
        ty_map(ty_str(), entry_ty),
        ty_num(),
        ty_num(),
        ty_map(ty_num(), ty_str()),
      ]),
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      field_defaults: Arc::new(vec![]),
      impls: vec![],
    })
  }

  fn ty_option(inner_ty: Arc<CalcitTypeAnnotation>) -> Arc<CalcitTypeAnnotation> {
    Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from("calcit.core/Option"),
      Arc::new(vec![inner_ty]),
    ))
  }

  fn local_expr(sym: &str, idx: u16, ty: Arc<CalcitTypeAnnotation>) -> TypedExpr {
    TypedExpr {
      ty,
      kind: TypedExprKind::Local { sym: Arc::from(sym), idx },
      location: None,
    }
  }

  fn field_get(target: TypedExpr, field: &str, field_index: usize, ty: Arc<CalcitTypeAnnotation>) -> TypedExpr {
    TypedExpr {
      ty,
      kind: TypedExprKind::StructFieldGet {
        target: Box::new(target),
        field: EdnTag::new(field),
        field_index: Some(field_index),
      },
      location: None,
    }
  }

  fn proc_call(proc: CalcitProc, args: Vec<TypedExpr>, ty: Arc<CalcitTypeAnnotation>) -> TypedExpr {
    TypedExpr {
      ty,
      kind: TypedExprKind::CallProc { proc, args },
      location: None,
    }
  }

  fn num_lit(v: f64) -> TypedExpr {
    TypedExpr {
      ty: ty_num(),
      kind: TypedExprKind::Literal(TypedLiteral::Number(v)),
      location: None,
    }
  }

  fn wrap_program(ns: &str, defs: Vec<(&str, TypedFn)>) -> TypedProgram {
    let mut mod_defs = BTreeMap::new();
    for (name, tf) in defs {
      let schema = make_plain_fn_ty(tf.params.iter().map(|p| p.ty.clone()).collect(), None, tf.return_ty.clone());
      mod_defs.insert(
        Arc::from(name),
        TypedDef {
          ns: Arc::from(ns),
          name: Arc::from(name),
          schema,
          effects: TypedEffects::default(),
          kind: TypedDefKind::Function(tf),
        },
      );
    }
    let mut modules = BTreeMap::new();
    modules.insert(
      Arc::from(ns),
      TypedModule {
        namespace: Arc::from(ns),
        defs: mod_defs,
      },
    );
    TypedProgram {
      modules,
      external_schemas: BTreeMap::new(),
    }
  }

  /// Walk a Perceus expression and verify that along any path reaching a `CallProc`
  /// matching `target_proc`, `dropped_sym` has ALREADY been `Drop`ped or `DropReuse`d
  /// before that `CallProc` executes.
  fn assert_local_dropped_before_proc(
    expr: &PerceusExpr,
    dropped_sym: &str,
    target_proc: CalcitProc,
    already_dropped: bool,
    saw_proc: &mut bool,
  ) -> bool {
    match &expr.kind {
      PerceusExprKind::Drop { local, body, .. } | PerceusExprKind::DropReuse { local, body, .. } => {
        let now_dropped = already_dropped || local.sym.as_ref() == dropped_sym;
        assert_local_dropped_before_proc(body, dropped_sym, target_proc, now_dropped, saw_proc)
      }
      PerceusExprKind::Dup { body, .. } => assert_local_dropped_before_proc(body, dropped_sym, target_proc, already_dropped, saw_proc),
      PerceusExprKind::Let { init, body, .. } => {
        let mut dropped = assert_local_dropped_before_proc(init, dropped_sym, target_proc, already_dropped, saw_proc);
        for e in body {
          dropped = assert_local_dropped_before_proc(e, dropped_sym, target_proc, dropped, saw_proc);
        }
        dropped
      }
      PerceusExprKind::If {
        cond,
        then_branch,
        else_branch,
      } => {
        let after_cond = assert_local_dropped_before_proc(cond, dropped_sym, target_proc, already_dropped, saw_proc);
        let d_then = assert_local_dropped_before_proc(then_branch, dropped_sym, target_proc, after_cond, saw_proc);
        let d_else = assert_local_dropped_before_proc(else_branch, dropped_sym, target_proc, after_cond, saw_proc);
        d_then && d_else
      }
      PerceusExprKind::Match { scrutinee, arms, .. } => {
        let after_scrut = assert_local_dropped_before_proc(scrutinee, dropped_sym, target_proc, already_dropped, saw_proc);
        let mut all_dropped = true;
        for arm in arms {
          all_dropped &= assert_local_dropped_before_proc(&arm.body, dropped_sym, target_proc, after_scrut, saw_proc);
        }
        all_dropped
      }
      PerceusExprKind::Lambda { func, .. } => {
        let mut dropped = already_dropped;
        for e in &func.body {
          dropped = assert_local_dropped_before_proc(e, dropped_sym, target_proc, dropped, saw_proc);
        }
        already_dropped
      }
      PerceusExprKind::CallProc { proc, args } => {
        let mut dropped = already_dropped;
        for a in args {
          dropped = assert_local_dropped_before_proc(a, dropped_sym, target_proc, dropped, saw_proc);
        }
        if *proc == target_proc {
          *saw_proc = true;
          assert!(
            dropped,
            "expected `{dropped_sym}` to be dropped/drop-reused BEFORE `{target_proc:?}`, but it was still live!\nexpr={expr:#?}"
          );
        }
        dropped
      }
      PerceusExprKind::Do(xs)
      | PerceusExprKind::Recur(xs)
      | PerceusExprKind::CallDirect { args: xs, .. }
      | PerceusExprKind::ListLiteral { elements: xs, .. }
      | PerceusExprKind::SetLiteral { elements: xs, .. }
      | PerceusExprKind::EnumConstruct { payloads: xs, .. } => {
        let mut dropped = already_dropped;
        for x in xs {
          dropped = assert_local_dropped_before_proc(x, dropped_sym, target_proc, dropped, saw_proc);
        }
        dropped
      }
      PerceusExprKind::CallDynamic { callee, args } => {
        let mut dropped = assert_local_dropped_before_proc(callee, dropped_sym, target_proc, already_dropped, saw_proc);
        for a in args {
          dropped = assert_local_dropped_before_proc(a, dropped_sym, target_proc, dropped, saw_proc);
        }
        dropped
      }
      PerceusExprKind::StructConstruct { fields, .. } => {
        let mut dropped = already_dropped;
        for (_, v) in fields {
          dropped = assert_local_dropped_before_proc(v, dropped_sym, target_proc, dropped, saw_proc);
        }
        dropped
      }
      PerceusExprKind::ReuseAlloc { kind, .. } => {
        let mut dropped = already_dropped;
        match kind {
          calcit_core::perceus_rc::ReuseAllocKind::StructConstruct { fields, .. } => {
            for (_, v) in fields {
              dropped = assert_local_dropped_before_proc(v, dropped_sym, target_proc, dropped, saw_proc);
            }
          }
          calcit_core::perceus_rc::ReuseAllocKind::EnumConstruct { payloads, .. } => {
            for p in payloads {
              dropped = assert_local_dropped_before_proc(p, dropped_sym, target_proc, dropped, saw_proc);
            }
          }
          calcit_core::perceus_rc::ReuseAllocKind::StructUpdate { updates, .. } => {
            for u in updates {
              dropped = assert_local_dropped_before_proc(&u.value, dropped_sym, target_proc, dropped, saw_proc);
            }
          }
        }
        dropped
      }
      PerceusExprKind::StructFieldGet { target, .. } => {
        assert_local_dropped_before_proc(target, dropped_sym, target_proc, already_dropped, saw_proc)
      }
      _ => already_dropped,
    }
  }

  #[test]
  fn hoists_lru_get_some_arm_so_cache_drops_before_assoc() {
    let entry_def = make_lru_entry_struct();
    let entry_ty = Arc::new(CalcitTypeAnnotation::Struct(entry_def.clone(), Arc::new(vec![])));
    let cache_def = make_lru_cache_struct(entry_ty.clone());
    let cache_ty = Arc::new(CalcitTypeAnnotation::Struct(cache_def.clone(), Arc::new(vec![])));
    let opt_entry_ty = ty_option(entry_ty.clone());

    let entries_ty = ty_map(ty_str(), entry_ty.clone());
    let ticks_ty = ty_map(ty_num(), ty_str());

    // LruCache-shaped `get`:
    // match (&map:get (:entries cache) k)
    //   (:some entry) ->
    //     let new-entries = (&map:assoc (:entries cache) k (LruEntry (:next-tick cache) (:value entry)))
    //     let new-ticks = (&map:assoc (&map:dissoc (:ticks cache) (:tick entry)) (:next-tick cache) k)
    //     (LruCache (:capacity cache) new-entries (:min-tick cache) (+ (:next-tick cache) 1) new-ticks)
    //   (:none) -> cache
    let cache_var = || local_expr("cache", 0, cache_ty.clone());
    let k_var = || local_expr("k", 1, ty_str());
    let entry_var = || local_expr("entry", 2, entry_ty.clone());

    let new_entry = TypedExpr {
      ty: entry_ty.clone(),
      kind: TypedExprKind::StructConstruct {
        struct_def: Some(entry_def),
        fields: vec![
          (EdnTag::new("tick"), field_get(cache_var(), "next-tick", 3, ty_num())),
          (EdnTag::new("value"), field_get(entry_var(), "value", 1, ty_str())),
        ],
      },
      location: None,
    };

    let new_entries_init = proc_call(
      CalcitProc::NativeMapAssoc,
      vec![field_get(cache_var(), "entries", 1, entries_ty.clone()), k_var(), new_entry],
      entries_ty.clone(),
    );
    let dissoc_ticks = proc_call(
      CalcitProc::NativeMapDissoc,
      vec![
        field_get(cache_var(), "ticks", 4, ticks_ty.clone()),
        field_get(entry_var(), "tick", 0, ty_num()),
      ],
      ticks_ty.clone(),
    );
    let new_ticks_init = proc_call(
      CalcitProc::NativeMapAssoc,
      vec![dissoc_ticks, field_get(cache_var(), "next-tick", 3, ty_num()), k_var()],
      ticks_ty.clone(),
    );
    let next_tick_plus_1 = proc_call(
      CalcitProc::NativeAdd,
      vec![field_get(cache_var(), "next-tick", 3, ty_num()), num_lit(1.0)],
      ty_num(),
    );
    let rebuilt_cache = TypedExpr {
      ty: cache_ty.clone(),
      kind: TypedExprKind::StructConstruct {
        struct_def: Some(cache_def),
        fields: vec![
          (EdnTag::new("capacity"), field_get(cache_var(), "capacity", 0, ty_num())),
          (EdnTag::new("entries"), local_expr("new-entries", 3, entries_ty.clone())),
          (EdnTag::new("min-tick"), field_get(cache_var(), "min-tick", 2, ty_num())),
          (EdnTag::new("next-tick"), next_tick_plus_1),
          (EdnTag::new("ticks"), local_expr("new-ticks", 4, ticks_ty.clone())),
        ],
      },
      location: None,
    };

    let some_body = TypedExpr {
      ty: cache_ty.clone(),
      kind: TypedExprKind::Let {
        binding: TypedParam {
          sym: Arc::from("new-entries"),
          idx: 3,
          ty: entries_ty.clone(),
        },
        init: Box::new(new_entries_init),
        body: vec![TypedExpr {
          ty: cache_ty.clone(),
          kind: TypedExprKind::Let {
            binding: TypedParam {
              sym: Arc::from("new-ticks"),
              idx: 4,
              ty: ticks_ty,
            },
            init: Box::new(new_ticks_init),
            body: vec![rebuilt_cache],
          },
          location: None,
        }],
      },
      location: None,
    };

    let get_fn = TypedFn {
      params: vec![
        TypedParam {
          sym: Arc::from("cache"),
          idx: 0,
          ty: cache_ty.clone(),
        },
        TypedParam {
          sym: Arc::from("k"),
          idx: 1,
          ty: ty_str(),
        },
      ],
      rest_param: None,
      return_ty: cache_ty.clone(),
      body: vec![TypedExpr {
        ty: cache_ty.clone(),
        kind: TypedExprKind::Match {
          scrutinee: Box::new(proc_call(
            CalcitProc::NativeMapGet,
            vec![field_get(cache_var(), "entries", 1, entries_ty), k_var()],
            opt_entry_ty,
          )),
          enum_def: None,
          arms: vec![
            TypedMatchArm {
              pattern: TypedMatchPattern::Variant {
                tag: EdnTag::new("some"),
                variant_index: Some(1),
                bindings: vec![TypedParam {
                  sym: Arc::from("entry"),
                  idx: 2,
                  ty: entry_ty.clone(),
                }],
              },
              body: some_body,
            },
            TypedMatchArm {
              pattern: TypedMatchPattern::Variant {
                tag: EdnTag::new("none"),
                variant_index: Some(0),
                bindings: vec![],
              },
              body: cache_var(),
            },
          ],
        },
        location: None,
      }],
      is_async: false,
      export_kind: TypedExportKind::Normal,
    };

    let mut prog = wrap_program("test.lru", vec![("lru-get", get_fn)]);
    hoist_struct_field_projections_in_program(&mut prog);

    let perceus = lower_perceus_program(&prog);
    verify_perceus_program(&perceus).expect("perceus program should verify after field hoisting");

    let PerceusDefKind::Function(pfn) = &perceus.modules["test.lru"].defs["lru-get"].kind else {
      panic!("expected function");
    };
    let mut saw_assoc = false;
    let mut saw_dissoc = false;
    assert_local_dropped_before_proc(&pfn.body[0], "cache", CalcitProc::NativeMapAssoc, false, &mut saw_assoc);
    assert_local_dropped_before_proc(&pfn.body[0], "cache", CalcitProc::NativeMapDissoc, false, &mut saw_dissoc);
    assert!(saw_assoc && saw_dissoc, "expected both assoc and dissoc in lru-get");
  }

  #[test]
  fn hoists_lru_put_some_arm_and_none_base_let_body() {
    let entry_def = make_lru_entry_struct();
    let entry_ty = Arc::new(CalcitTypeAnnotation::Struct(entry_def.clone(), Arc::new(vec![])));
    let cache_def = make_lru_cache_struct(entry_ty.clone());
    let cache_ty = Arc::new(CalcitTypeAnnotation::Struct(cache_def.clone(), Arc::new(vec![])));
    let opt_entry_ty = ty_option(entry_ty.clone());

    let entries_ty = ty_map(ty_str(), entry_ty.clone());
    let ticks_ty = ty_map(ty_num(), ty_str());

    let cache_var = || local_expr("cache", 0, cache_ty.clone());
    let k_var = || local_expr("k", 1, ty_str());
    let v_var = || local_expr("v", 2, ty_str());
    let existing_var = || local_expr("existing", 3, entry_ty.clone());
    let base_var = || local_expr("base", 4, cache_ty.clone());

    // :some existing arm: uses only projections of `cache` and `existing`
    let some_body = TypedExpr {
      ty: cache_ty.clone(),
      kind: TypedExprKind::Let {
        binding: TypedParam {
          sym: Arc::from("new-entries"),
          idx: 5,
          ty: entries_ty.clone(),
        },
        init: Box::new(proc_call(
          CalcitProc::NativeMapAssoc,
          vec![
            field_get(cache_var(), "entries", 1, entries_ty.clone()),
            k_var(),
            TypedExpr {
              ty: entry_ty.clone(),
              kind: TypedExprKind::StructConstruct {
                struct_def: Some(entry_def.clone()),
                fields: vec![
                  (EdnTag::new("tick"), field_get(cache_var(), "next-tick", 3, ty_num())),
                  (EdnTag::new("value"), v_var()),
                ],
              },
              location: None,
            },
          ],
          entries_ty.clone(),
        )),
        body: vec![TypedExpr {
          ty: cache_ty.clone(),
          kind: TypedExprKind::StructConstruct {
            struct_def: Some(cache_def.clone()),
            fields: vec![
              (EdnTag::new("capacity"), field_get(cache_var(), "capacity", 0, ty_num())),
              (EdnTag::new("entries"), local_expr("new-entries", 5, entries_ty.clone())),
              (EdnTag::new("min-tick"), field_get(cache_var(), "min-tick", 2, ty_num())),
              (
                EdnTag::new("next-tick"),
                proc_call(
                  CalcitProc::NativeAdd,
                  vec![field_get(cache_var(), "next-tick", 3, ty_num()), num_lit(1.0)],
                  ty_num(),
                ),
              ),
              (
                EdnTag::new("ticks"),
                proc_call(
                  CalcitProc::NativeMapDissoc,
                  vec![
                    field_get(cache_var(), "ticks", 4, ticks_ty.clone()),
                    field_get(existing_var(), "tick", 0, ty_num()),
                  ],
                  ticks_ty.clone(),
                ),
              ),
            ],
          },
          location: None,
        }],
      },
      location: None,
    };

    // :none arm:
    // let base = (if (>= (&map:count (:entries cache)) (:capacity cache)) (evict-oldest cache) cache)
    // in let new-entries = (&map:assoc (:entries base) k ...)
    //    (LruCache (:capacity base) new-entries (:min-tick base) (+ (:next-tick base) 1) (:ticks base))
    let base_init = TypedExpr {
      ty: cache_ty.clone(),
      kind: TypedExprKind::If {
        cond: Box::new(proc_call(
          CalcitProc::NativeGreaterThan,
          vec![
            proc_call(
              CalcitProc::NativeMapCount,
              vec![field_get(cache_var(), "entries", 1, entries_ty.clone())],
              ty_num(),
            ),
            field_get(cache_var(), "capacity", 0, ty_num()),
          ],
          ty_bool(),
        )),
        then_branch: Box::new(TypedExpr {
          ty: cache_ty.clone(),
          kind: TypedExprKind::CallDirect {
            callee_ns: Arc::from("test.lru"),
            callee_def: Arc::from("evict-oldest"),
            args: vec![cache_var()],
          },
          location: None,
        }),
        else_branch: Box::new(cache_var()),
      },
      location: None,
    };

    let none_body = TypedExpr {
      ty: cache_ty.clone(),
      kind: TypedExprKind::Let {
        binding: TypedParam {
          sym: Arc::from("base"),
          idx: 4,
          ty: cache_ty.clone(),
        },
        init: Box::new(base_init),
        body: vec![TypedExpr {
          ty: cache_ty.clone(),
          kind: TypedExprKind::Let {
            binding: TypedParam {
              sym: Arc::from("new-entries"),
              idx: 6,
              ty: entries_ty.clone(),
            },
            init: Box::new(proc_call(
              CalcitProc::NativeMapAssoc,
              vec![
                field_get(base_var(), "entries", 1, entries_ty.clone()),
                k_var(),
                TypedExpr {
                  ty: entry_ty.clone(),
                  kind: TypedExprKind::StructConstruct {
                    struct_def: Some(entry_def),
                    fields: vec![
                      (EdnTag::new("tick"), field_get(base_var(), "next-tick", 3, ty_num())),
                      (EdnTag::new("value"), v_var()),
                    ],
                  },
                  location: None,
                },
              ],
              entries_ty.clone(),
            )),
            body: vec![TypedExpr {
              ty: cache_ty.clone(),
              kind: TypedExprKind::StructConstruct {
                struct_def: Some(cache_def),
                fields: vec![
                  (EdnTag::new("capacity"), field_get(base_var(), "capacity", 0, ty_num())),
                  (EdnTag::new("entries"), local_expr("new-entries", 6, entries_ty.clone())),
                  (EdnTag::new("min-tick"), field_get(base_var(), "min-tick", 2, ty_num())),
                  (
                    EdnTag::new("next-tick"),
                    proc_call(
                      CalcitProc::NativeAdd,
                      vec![field_get(base_var(), "next-tick", 3, ty_num()), num_lit(1.0)],
                      ty_num(),
                    ),
                  ),
                  (EdnTag::new("ticks"), field_get(base_var(), "ticks", 4, ticks_ty)),
                ],
              },
              location: None,
            }],
          },
          location: None,
        }],
      },
      location: None,
    };

    let put_fn = TypedFn {
      params: vec![
        TypedParam {
          sym: Arc::from("cache"),
          idx: 0,
          ty: cache_ty.clone(),
        },
        TypedParam {
          sym: Arc::from("k"),
          idx: 1,
          ty: ty_str(),
        },
        TypedParam {
          sym: Arc::from("v"),
          idx: 2,
          ty: ty_str(),
        },
      ],
      rest_param: None,
      return_ty: cache_ty.clone(),
      body: vec![TypedExpr {
        ty: cache_ty.clone(),
        kind: TypedExprKind::Match {
          scrutinee: Box::new(proc_call(
            CalcitProc::NativeMapGet,
            vec![field_get(cache_var(), "entries", 1, entries_ty), k_var()],
            opt_entry_ty,
          )),
          enum_def: None,
          arms: vec![
            TypedMatchArm {
              pattern: TypedMatchPattern::Variant {
                tag: EdnTag::new("some"),
                variant_index: Some(1),
                bindings: vec![TypedParam {
                  sym: Arc::from("existing"),
                  idx: 3,
                  ty: entry_ty.clone(),
                }],
              },
              body: some_body,
            },
            TypedMatchArm {
              pattern: TypedMatchPattern::Variant {
                tag: EdnTag::new("none"),
                variant_index: Some(0),
                bindings: vec![],
              },
              body: none_body,
            },
          ],
        },
        location: None,
      }],
      is_async: false,
      export_kind: TypedExportKind::Normal,
    };

    let evict_stub = TypedFn {
      params: vec![TypedParam {
        sym: Arc::from("cache"),
        idx: 0,
        ty: cache_ty.clone(),
      }],
      rest_param: None,
      return_ty: cache_ty.clone(),
      body: vec![cache_var()],
      is_async: false,
      export_kind: TypedExportKind::Normal,
    };

    let mut prog = wrap_program("test.lru", vec![("lru-put", put_fn), ("evict-oldest", evict_stub)]);
    hoist_struct_field_projections_in_program(&mut prog);

    let perceus = lower_perceus_program(&prog);
    verify_perceus_program(&perceus).expect("perceus program should verify after field hoisting");

    let PerceusDefKind::Function(pfn) = &perceus.modules["test.lru"].defs["lru-put"].kind else {
      panic!("expected function");
    };
    fn find_match_arms(expr: &PerceusExpr) -> Option<&[calcit_core::perceus_rc::PerceusMatchArm]> {
      match &expr.kind {
        PerceusExprKind::Match { arms, .. } => Some(arms),
        PerceusExprKind::Drop { body, .. } | PerceusExprKind::DropReuse { body, .. } | PerceusExprKind::Dup { body, .. } => {
          find_match_arms(body)
        }
        PerceusExprKind::Let { body, .. } => body.last().and_then(find_match_arms),
        _ => None,
      }
    }
    let arms = find_match_arms(&pfn.body[0]).expect("expected match in lru-put");
    // `:some` arm drops `cache` before `assoc` and `dissoc`
    let mut saw_some_assoc = false;
    let mut saw_some_dissoc = false;
    assert_local_dropped_before_proc(&arms[0].body, "cache", CalcitProc::NativeMapAssoc, false, &mut saw_some_assoc);
    assert_local_dropped_before_proc(&arms[0].body, "cache", CalcitProc::NativeMapDissoc, false, &mut saw_some_dissoc);
    assert!(saw_some_assoc && saw_some_dissoc);

    // `:none` arm drops `base` before `assoc`
    let mut saw_none_assoc = false;
    assert_local_dropped_before_proc(&arms[1].body, "base", CalcitProc::NativeMapAssoc, false, &mut saw_none_assoc);
    assert!(saw_none_assoc);
  }

  #[test]
  fn hoists_evict_oldest_fields_out_of_nested_loop_lambda() {
    let entry_def = make_lru_entry_struct();
    let entry_ty = Arc::new(CalcitTypeAnnotation::Struct(entry_def, Arc::new(vec![])));
    let cache_def = make_lru_cache_struct(entry_ty.clone());
    let cache_ty = Arc::new(CalcitTypeAnnotation::Struct(cache_def.clone(), Arc::new(vec![])));
    let opt_str_ty = ty_option(ty_str());

    let entries_ty = ty_map(ty_str(), entry_ty);
    let ticks_ty = ty_map(ty_num(), ty_str());

    let cache_var = || local_expr("cache", 0, cache_ty.clone());
    let ticks_var = || local_expr("ticks", 1, ticks_ty.clone());
    let t_var = || local_expr("t", 2, ty_num());
    let k_var = || local_expr("k", 3, ty_str());

    // evict-oldest(cache):
    //   let ticks = (:ticks cache)
    //   ((fn (t)
    //      (if (>= t (:next-tick cache))
    //        (LruCache (:capacity cache) (:entries cache) t (:next-tick cache) ticks)
    //        (match (&map:get ticks t)
    //          (:some k)
    //            (LruCache (:capacity cache) (&map:dissoc (:entries cache) k) (+ t 1) (:next-tick cache) (&map:dissoc ticks t))
    //          (:none)
    //            (recur (+ t 1)))))
    //    (:min-tick cache))
    let loop_fn = TypedFn {
      params: vec![TypedParam {
        sym: Arc::from("t"),
        idx: 2,
        ty: ty_num(),
      }],
      rest_param: None,
      return_ty: cache_ty.clone(),
      body: vec![TypedExpr {
        ty: cache_ty.clone(),
        kind: TypedExprKind::If {
          cond: Box::new(proc_call(
            CalcitProc::NativeGreaterThan,
            vec![t_var(), field_get(cache_var(), "next-tick", 3, ty_num())],
            ty_bool(),
          )),
          then_branch: Box::new(TypedExpr {
            ty: cache_ty.clone(),
            kind: TypedExprKind::StructConstruct {
              struct_def: Some(cache_def.clone()),
              fields: vec![
                (EdnTag::new("capacity"), field_get(cache_var(), "capacity", 0, ty_num())),
                (EdnTag::new("entries"), field_get(cache_var(), "entries", 1, entries_ty.clone())),
                (EdnTag::new("min-tick"), t_var()),
                (EdnTag::new("next-tick"), field_get(cache_var(), "next-tick", 3, ty_num())),
                (EdnTag::new("ticks"), ticks_var()),
              ],
            },
            location: None,
          }),
          else_branch: Box::new(TypedExpr {
            ty: cache_ty.clone(),
            kind: TypedExprKind::Match {
              scrutinee: Box::new(proc_call(CalcitProc::NativeMapGet, vec![ticks_var(), t_var()], opt_str_ty)),
              enum_def: None,
              arms: vec![
                TypedMatchArm {
                  pattern: TypedMatchPattern::Variant {
                    tag: EdnTag::new("some"),
                    variant_index: Some(1),
                    bindings: vec![TypedParam {
                      sym: Arc::from("k"),
                      idx: 3,
                      ty: ty_str(),
                    }],
                  },
                  body: TypedExpr {
                    ty: cache_ty.clone(),
                    kind: TypedExprKind::StructConstruct {
                      struct_def: Some(cache_def),
                      fields: vec![
                        (EdnTag::new("capacity"), field_get(cache_var(), "capacity", 0, ty_num())),
                        (
                          EdnTag::new("entries"),
                          proc_call(
                            CalcitProc::NativeMapDissoc,
                            vec![field_get(cache_var(), "entries", 1, entries_ty.clone()), k_var()],
                            entries_ty,
                          ),
                        ),
                        (
                          EdnTag::new("min-tick"),
                          proc_call(CalcitProc::NativeAdd, vec![t_var(), num_lit(1.0)], ty_num()),
                        ),
                        (EdnTag::new("next-tick"), field_get(cache_var(), "next-tick", 3, ty_num())),
                        (
                          EdnTag::new("ticks"),
                          proc_call(CalcitProc::NativeMapDissoc, vec![ticks_var(), t_var()], ticks_ty.clone()),
                        ),
                      ],
                    },
                    location: None,
                  },
                },
                TypedMatchArm {
                  pattern: TypedMatchPattern::Variant {
                    tag: EdnTag::new("none"),
                    variant_index: Some(0),
                    bindings: vec![],
                  },
                  body: TypedExpr {
                    ty: cache_ty.clone(),
                    kind: TypedExprKind::Recur(vec![proc_call(CalcitProc::NativeAdd, vec![t_var(), num_lit(1.0)], ty_num())]),
                    location: None,
                  },
                },
              ],
            },
            location: None,
          }),
        },
        location: None,
      }],
      is_async: false,
      export_kind: TypedExportKind::Normal,
    };

    let evict_fn = TypedFn {
      params: vec![TypedParam {
        sym: Arc::from("cache"),
        idx: 0,
        ty: cache_ty.clone(),
      }],
      rest_param: None,
      return_ty: cache_ty.clone(),
      body: vec![TypedExpr {
        ty: cache_ty.clone(),
        kind: TypedExprKind::Let {
          binding: TypedParam {
            sym: Arc::from("ticks"),
            idx: 1,
            ty: ticks_ty,
          },
          init: Box::new(field_get(cache_var(), "ticks", 4, ty_map(ty_num(), ty_str()))),
          body: vec![TypedExpr {
            ty: cache_ty.clone(),
            kind: TypedExprKind::CallDynamic {
              callee: Box::new(TypedExpr {
                ty: make_plain_fn_ty(vec![ty_num()], None, cache_ty.clone()),
                kind: TypedExprKind::Lambda(loop_fn),
                location: None,
              }),
              args: vec![field_get(cache_var(), "min-tick", 2, ty_num())],
            },
            location: None,
          }],
        },
        location: None,
      }],
      is_async: false,
      export_kind: TypedExportKind::Normal,
    };

    let mut prog = wrap_program("test.lru", vec![("evict-oldest", evict_fn)]);
    hoist_struct_field_projections_in_program(&mut prog);

    // Confirm `cache` is no longer referenced inside the `loop` Lambda after hoisting.
    let TypedDefKind::Function(tf) = &prog.modules["test.lru"].defs["evict-oldest"].kind else {
      panic!("expected function");
    };
    let cache_key = (0u16, Arc::from("cache"));
    assert!(
      is_already_leading_projection_prefix(&tf.body, &cache_key),
      "expected evict-oldest body to start with hoisted field projections after which `cache` has 0 remaining uses"
    );

    let perceus = lower_perceus_program(&prog);
    verify_perceus_program(&perceus).expect("perceus program should verify after hoisting out of loop lambda");

    let PerceusDefKind::Function(pfn) = &perceus.modules["test.lru"].defs["evict-oldest"].kind else {
      panic!("expected function");
    };
    let mut saw_dissoc = false;
    assert_local_dropped_before_proc(&pfn.body[0], "cache", CalcitProc::NativeMapDissoc, false, &mut saw_dissoc);
    assert!(saw_dissoc, "expected dissoc in evict-oldest");
  }

  #[test]
  fn skips_single_immediate_top_level_getter_and_whole_value_uses() {
    let entry_def = make_lru_entry_struct();
    let entry_ty = Arc::new(CalcitTypeAnnotation::Struct(entry_def, Arc::new(vec![])));
    let entry_var = || local_expr("entry", 0, entry_ty.clone());

    let getter_fn = TypedFn {
      params: vec![TypedParam {
        sym: Arc::from("entry"),
        idx: 0,
        ty: entry_ty.clone(),
      }],
      rest_param: None,
      return_ty: ty_num(),
      body: vec![field_get(entry_var(), "tick", 0, ty_num())],
      is_async: false,
      export_kind: TypedExportKind::Normal,
    };

    let mut prog = wrap_program("test.lru", vec![("get-tick", getter_fn)]);
    hoist_struct_field_projections_in_program(&mut prog);

    let TypedDefKind::Function(tf) = &prog.modules["test.lru"].defs["get-tick"].kind else {
      panic!("expected function");
    };
    assert!(
      matches!(tf.body[0].kind, TypedExprKind::StructFieldGet { .. }),
      "single immediate top-level getter should NOT be wrapped in a redundant Let"
    );
  }

  struct WasmRunMetrics {
    result: f64,
    live_allocs: i32,
    total_allocs: i32,
    reuse_hits: i32,
  }

  fn compile_snapshot_to_typed(snapshot_text: &str, ns: &str, defs: &[&str]) -> TypedProgram {
    let edn = cirru_edn::parse(snapshot_text).expect("parse snapshot");
    let mut snap = calcit_core::snapshot::load_snapshot_data(&edn, "calcit.cirru").expect("load snapshot");
    let core = calcit_core::load_core_snapshot().expect("load core snapshot");
    for (core_ns, file) in core.files {
      snap.files.entry(core_ns).or_insert(file);
    }
    let project_ns: HashSet<String> = HashSet::from([ns.to_owned()]);
    calcit_core::runner::preprocess::set_project_namespaces(&project_ns);
    {
      let mut data = calcit_core::program::PROGRAM_CODE_DATA.write().expect("write program data");
      *data = calcit_core::program::extract_program_data(&snap).expect("extract program data");
    }
    let core_warnings = RefCell::new(vec![]);
    calcit_core::runner::preprocess::ensure_ns_def_compiled(
      calcit_core::calcit::CORE_NS,
      calcit_core::calcit::BUILTIN_IMPLS_ENTRY,
      &core_warnings,
      &calcit_core::call_stack::CallStackList::default(),
    )
    .expect("bootstrap core impls");
    let warnings = RefCell::new(vec![]);
    for def in defs {
      calcit_core::runner::preprocess::ensure_ns_def_compiled(ns, def, &warnings, &calcit_core::call_stack::CallStackList::default())
        .unwrap_or_else(|e| panic!("preprocess {ns}/{def} failed: {e}"));
    }
    let project_warnings: Vec<_> = warnings
      .borrow()
      .iter()
      .filter(|w| w.location().ns.as_ref() == ns)
      .cloned()
      .collect();
    assert!(
      project_warnings.is_empty(),
      "unexpected preprocess warnings in {ns}: {project_warnings:?}"
    );
    let compiled = calcit_core::program::clone_compiled_program_snapshot().expect("clone compiled snapshot");
    calcit_core::typed_ir::lower_compiled_program(&compiled, Some(&project_ns)).expect("lower to Typed Core IR")
  }

  fn prepare_without_field_hoist(program: &TypedProgram) -> TypedProgram {
    let mut out = program.clone();
    fold_static_enum_matches_in_typed_program(&mut out);
    let _ = calcit_core::typed_ir_opt::optimize_typed_program(&mut out);
    pull_reachable_core_defs_for_perceus(&mut out);
    canonicalize_variadic_fn_types_in_program(&mut out);
    eta_expand_core_fn_global_refs_in_program(&mut out);
    specialize_hof_lambda_params_in_program(&mut out);
    calcit_core::typed_ir::desugar_typed_program(&mut out);
    fold_static_type_predicates_in_program(&mut out);
    let _ = calcit_core::typed_ir_opt::fuse_collection_pipelines_in_program(&mut out);
    super::super::inline::inline_small_helpers_in_program(&mut out);
    fold_static_type_predicates_in_program(&mut out);
    super::super::sink_flat_struct_let_into_assoc_in_program(&mut out);
    super::super::loop_sroa::scalarize_loop_struct_accumulators_in_program(&mut out);
    super::super::loop_lift::lift_immediate_loop_lambdas_in_program(&mut out);
    out
  }

  fn run_wasm_entry_f64(wasm_bytes: &[u8]) -> WasmRunMetrics {
    let engine = wasmtime::Engine::default();
    let module = wasmtime::Module::new(&engine, wasm_bytes).expect("compile wasm in wasmtime");
    let mut store = wasmtime::Store::new(&engine, ());
    let instance = wasmtime::Instance::new(&mut store, &module, &[]).expect("instantiate wasm");

    let main_fn = instance
      .get_typed_func::<(), f64>(&mut store, "main")
      .expect("get exported main () -> f64");
    let result = main_fn.call(&mut store, ()).expect("execute main");

    let live_allocs = instance
      .get_typed_func::<(), i32>(&mut store, "__perceus_live_allocs")
      .expect("get __perceus_live_allocs")
      .call(&mut store, ())
      .expect("call __perceus_live_allocs");
    let total_allocs = instance
      .get_typed_func::<(), i32>(&mut store, "__perceus_total_allocs")
      .expect("get __perceus_total_allocs")
      .call(&mut store, ())
      .expect("call __perceus_total_allocs");
    let reuse_hits = instance
      .get_typed_func::<(), i32>(&mut store, "__perceus_reuse_hits")
      .expect("get __perceus_reuse_hits")
      .call(&mut store, ())
      .expect("call __perceus_reuse_hits");

    WasmRunMetrics {
      result,
      live_allocs,
      total_allocs,
      reuse_hits,
    }
  }

  /// Walk a Perceus expression and assert `dropped_sym` has ALREADY been `Drop`ped or
  /// `DropReuse`d before ANY Map mutation (`NativeMapAssoc`/`NativeMapDissoc` or `.assoc`/`.dissoc`).
  fn assert_local_dropped_before_any_map_mutation(
    expr: &PerceusExpr,
    dropped_sym: &str,
    already_dropped: bool,
    saw_mut: &mut bool,
  ) -> bool {
    match &expr.kind {
      PerceusExprKind::Drop { local, body, .. } | PerceusExprKind::DropReuse { local, body, .. } => {
        let now_dropped = already_dropped || local.sym.as_ref() == dropped_sym;
        assert_local_dropped_before_any_map_mutation(body, dropped_sym, now_dropped, saw_mut)
      }
      PerceusExprKind::Dup { body, .. } => assert_local_dropped_before_any_map_mutation(body, dropped_sym, already_dropped, saw_mut),
      PerceusExprKind::Let { init, body, .. } => {
        let mut dropped = assert_local_dropped_before_any_map_mutation(init, dropped_sym, already_dropped, saw_mut);
        for e in body {
          dropped = assert_local_dropped_before_any_map_mutation(e, dropped_sym, dropped, saw_mut);
        }
        dropped
      }
      PerceusExprKind::If {
        cond,
        then_branch,
        else_branch,
      } => {
        let after_cond = assert_local_dropped_before_any_map_mutation(cond, dropped_sym, already_dropped, saw_mut);
        let d_then = assert_local_dropped_before_any_map_mutation(then_branch, dropped_sym, after_cond, saw_mut);
        let d_else = assert_local_dropped_before_any_map_mutation(else_branch, dropped_sym, after_cond, saw_mut);
        d_then && d_else
      }
      PerceusExprKind::Match { scrutinee, arms, .. } => {
        let after_scrut = assert_local_dropped_before_any_map_mutation(scrutinee, dropped_sym, already_dropped, saw_mut);
        let mut all_dropped = true;
        for arm in arms {
          all_dropped &= assert_local_dropped_before_any_map_mutation(&arm.body, dropped_sym, after_scrut, saw_mut);
        }
        all_dropped
      }
      PerceusExprKind::Lambda { func, .. } => {
        let mut dropped = already_dropped;
        for e in &func.body {
          dropped = assert_local_dropped_before_any_map_mutation(e, dropped_sym, dropped, saw_mut);
        }
        already_dropped
      }
      PerceusExprKind::CallProc { proc, args } => {
        let mut dropped = already_dropped;
        for a in args {
          dropped = assert_local_dropped_before_any_map_mutation(a, dropped_sym, dropped, saw_mut);
        }
        if matches!(
          proc,
          CalcitProc::NativeMapAssoc | CalcitProc::NativeMapDissoc | CalcitProc::NativeMerge
        ) {
          *saw_mut = true;
          assert!(
            dropped,
            "expected `{dropped_sym}` to be dropped BEFORE `{proc:?}`, but it remained live!\nexpr={expr:#?}"
          );
        }
        dropped
      }
      PerceusExprKind::CallMethod { receiver, method, args } => {
        let mut dropped = assert_local_dropped_before_any_map_mutation(receiver, dropped_sym, already_dropped, saw_mut);
        for a in args {
          dropped = assert_local_dropped_before_any_map_mutation(a, dropped_sym, dropped, saw_mut);
        }
        let clean = method.trim_start_matches('.').trim_start_matches(':');
        if matches!(clean, "assoc" | "dissoc" | "update" | "merge") && is_cow_collection_ty(receiver.ty.as_ref()) {
          *saw_mut = true;
          assert!(
            dropped,
            "expected `{dropped_sym}` to be dropped BEFORE `.{clean}`, but it remained live!\nexpr={expr:#?}"
          );
        }
        dropped
      }
      PerceusExprKind::Do(xs)
      | PerceusExprKind::Recur(xs)
      | PerceusExprKind::CallDirect { args: xs, .. }
      | PerceusExprKind::ListLiteral { elements: xs, .. }
      | PerceusExprKind::SetLiteral { elements: xs, .. }
      | PerceusExprKind::EnumConstruct { payloads: xs, .. } => {
        let mut dropped = already_dropped;
        for x in xs {
          dropped = assert_local_dropped_before_any_map_mutation(x, dropped_sym, dropped, saw_mut);
        }
        dropped
      }
      PerceusExprKind::CallDynamic { callee, args } => {
        let mut dropped = assert_local_dropped_before_any_map_mutation(callee, dropped_sym, already_dropped, saw_mut);
        for a in args {
          dropped = assert_local_dropped_before_any_map_mutation(a, dropped_sym, dropped, saw_mut);
        }
        dropped
      }
      PerceusExprKind::StructConstruct { fields, .. } => {
        let mut dropped = already_dropped;
        for (_, v) in fields {
          dropped = assert_local_dropped_before_any_map_mutation(v, dropped_sym, dropped, saw_mut);
        }
        dropped
      }
      PerceusExprKind::StructFieldUpdate { target, updates } => {
        let mut dropped = assert_local_dropped_before_any_map_mutation(target, dropped_sym, already_dropped, saw_mut);
        for u in updates {
          dropped = assert_local_dropped_before_any_map_mutation(&u.value, dropped_sym, dropped, saw_mut);
        }
        dropped
      }
      PerceusExprKind::ReuseAlloc { kind, .. } => {
        let mut dropped = already_dropped;
        match kind {
          calcit_core::perceus_rc::ReuseAllocKind::StructConstruct { fields, .. } => {
            for (_, v) in fields {
              dropped = assert_local_dropped_before_any_map_mutation(v, dropped_sym, dropped, saw_mut);
            }
          }
          calcit_core::perceus_rc::ReuseAllocKind::EnumConstruct { payloads, .. } => {
            for p in payloads {
              dropped = assert_local_dropped_before_any_map_mutation(p, dropped_sym, dropped, saw_mut);
            }
          }
          calcit_core::perceus_rc::ReuseAllocKind::StructUpdate { updates, .. } => {
            for u in updates {
              dropped = assert_local_dropped_before_any_map_mutation(&u.value, dropped_sym, dropped, saw_mut);
            }
          }
        }
        dropped
      }
      PerceusExprKind::StructFieldGet { target, .. } => {
        assert_local_dropped_before_any_map_mutation(target, dropped_sym, already_dropped, saw_mut)
      }
      _ => already_dropped,
    }
  }

  #[test]
  fn lru_cache_loop_recur_and_fn_hoist_all_fields_drop_cache_before_assoc_and_execute_rc1_zero_map_copies() {
    let _guard = calcit_core::program::lock_program_test_state();
    let snapshot = r#"{} (:package |test-lru-hoist-rc1)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.lru/main!) (:mode :native) (:reload-fn 'demo.lru/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.lru
    %{} 'FileEntry
      :defs $ {}
        'LruCache $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct LruCache
            :entries $ Map Number Number
            :ticks $ Map Number Number
            :min-tick Number
            :cap Number
          :examples $ []
          :schema nil
        'seed-cache $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn seed-cache (cap)
            loop ((i 0) (e ({})) (t ({})))
              if (>= i cap)
                LruCache :entries e :ticks t :min-tick 0 :cap cap
                recur (+ i 1) (assoc e i (* i 10)) (assoc t i i)
          :examples $ []
          :schema $ quote $ Fn Number (-> LruCache)
        'put-step $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn put-step (cache k v next-tick)
            let
                entries2 $ assoc (:entries cache) k v
                ticks2 $ assoc (:ticks cache) k next-tick
              LruCache :entries entries2 :ticks ticks2 :min-tick (+ (:min-tick cache) 1) :cap (:cap cache)
          :examples $ []
          :schema $ quote $ Fn LruCache Number Number Number (-> LruCache)
        'run-lru-loop $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn run-lru-loop (iters init-cache)
            loop ((i 0) (cache init-cache))
              if (>= i iters)
                +
                  + (.unwrap-or (.get (:entries cache) 3) -1) (.unwrap-or (.get (:ticks cache) 3) -1)
                  + (:min-tick cache) (:cap cache)
                let
                    k $ .rem i 16
                    entries2 $ assoc (:entries cache) k (+ (* i 100) 7)
                    ticks2 $ assoc (:ticks cache) k (+ i 1000)
                    next-c $ LruCache :entries entries2 :ticks ticks2 :min-tick (+ (:min-tick cache) 1) :cap (:cap cache)
                  recur (+ i 1) next-c
          :examples $ []
          :schema $ quote $ Fn Number LruCache (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                c0 $ seed-cache 16
                c1 $ put-step c0 3 999 500
                score $ run-lru-loop 200 c1
                ; Also verify shared/aliased caller persistence when `shared` remains live after `put-step`
                shared $ seed-cache 4
                shared2 $ put-step shared 1 777 88
                orig-intact $ + (.unwrap-or (.get (:entries shared) 1) -1) (.unwrap-or (.get (:entries shared2) 1) -1)
              + score orig-intact
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.lru
"#;

    let typed = compile_snapshot_to_typed(
      snapshot,
      "demo.lru",
      &["LruCache", "seed-cache", "put-step", "run-lru-loop", "main!"],
    );

    // 1. Verify prepared TypedProgram passes CoreLint and Perceus IR verifier, and drops `cache` BEFORE `assoc`.
    let prepared = prepare_typed_program_for_perceus(&typed).expect("prepare typed program");
    let (_, lint_errs) = calcit_core::typed_ir_lint::lint_typed_program(&prepared);
    assert!(lint_errs.is_empty(), "post-hoist CoreLint must have 0 errors, got {lint_errs:?}");

    let perceus = lower_perceus_program(&prepared);
    verify_perceus_program(&perceus).expect("Perceus IR must verify cleanly");

    let PerceusDefKind::Function(put_pfn) = &perceus.modules["demo.lru"].defs["put-step"].kind else {
      panic!("expected put-step function");
    };
    let mut saw_put_mut = false;
    assert_local_dropped_before_any_map_mutation(&put_pfn.body[0], "cache", false, &mut saw_put_mut);
    assert!(saw_put_mut, "expected map assoc in put-step");

    let loop_def_entry = perceus.modules["demo.lru"]
      .defs
      .iter()
      .find(|(name, _)| name.starts_with("run-lru-loop$loop$"))
      .map(|(_, d)| d)
      .expect("expected lifted loop function for run-lru-loop");
    let PerceusDefKind::Function(loop_pfn) = &loop_def_entry.kind else {
      panic!("expected lifted loop function");
    };
    let mut saw_loop_mut = false;
    assert_local_dropped_before_any_map_mutation(&loop_pfn.body[0], "cache", false, &mut saw_loop_mut);
    assert!(saw_loop_mut, "expected map assoc in lifted run-lru-loop");

    // 2. Execute hoisted WASM in Wasmtime and compare against unhoisted baseline!
    let opts = PerceusWasmOptions {
      entry: Some(("demo.lru".to_owned(), "main!".to_owned())),
      ..Default::default()
    };
    let wasm_hoisted = emit_perceus_wasm_module(&typed, &opts).expect("emit hoisted perceus wasm");
    let hoisted_metrics = run_wasm_entry_f64(&wasm_hoisted);

    let unhoisted_prepared = prepare_without_field_hoist(&typed);
    let unhoisted_perceus = lower_perceus_program(&unhoisted_prepared);
    verify_perceus_program(&unhoisted_perceus).expect("verify unhoisted perceus");
    let wasm_unhoisted = emit_perceus_program_to_wasm(&unhoisted_perceus, &opts).expect("emit unhoisted perceus wasm");
    let unhoisted_metrics = run_wasm_entry_f64(&wasm_unhoisted);

    // At i = 195 (195 % 16 == 3): entries[3] = 19507, ticks[3] = 1195; min-tick = 1 + 200 = 201, cap = 16
    // score = 19507 + 1195 + 201 + 16 = 20919; orig-intact = 10 + 777 = 787 => total = 21706.
    assert_eq!(hoisted_metrics.result, 21706.0);
    assert_eq!(unhoisted_metrics.result, 21706.0);
    assert_eq!(hoisted_metrics.live_allocs, 0, "hoisted LruCache loop must leave 0 live_allocs");
    assert_eq!(unhoisted_metrics.live_allocs, 0);

    // Across 200 steady-state loop iterations (400 HAMT Map `assoc` overwrites + 200 LruCache struct cells):
    // - Hoisted (`rc == 1` on both inner HAMTs) performs ZERO Map copy allocations across all 402 linear
    //   overwrites (252 total allocs: 35 for `seed-cache 16` + 1 `put-step` shell + 200 loop struct shells
    //   + 11 for `seed-cache 4` + 5 for aliased `put-step shared`) and >= 400 `rc == 1` HAMT reuse hits!
    // - Unhoisted (`rc == 2` on both inner HAMTs) is forced to path-copy 400 Map roots + 400 HAMT nodes!
    assert!(
      hoisted_metrics.total_allocs <= 260,
      "expected zero Map copy allocations across 400 steady-state assoc overwrites (<= 260 total allocs), got {}",
      hoisted_metrics.total_allocs
    );
    assert!(
      hoisted_metrics.total_allocs + 200 <= unhoisted_metrics.total_allocs,
      "hoisted total_allocs ({}) must eliminate all 400 full-map copies vs unhoisted ({})",
      hoisted_metrics.total_allocs,
      unhoisted_metrics.total_allocs
    );
    assert!(
      hoisted_metrics.reuse_hits >= unhoisted_metrics.reuse_hits + 200 && hoisted_metrics.reuse_hits >= 400,
      "expected >= 400 rc == 1 Map reuse hits (vs {} struct-only reuses in unhoisted), got {}",
      unhoisted_metrics.reuse_hits,
      hoisted_metrics.reuse_hits
    );
  }

  #[test]
  fn struct_field_update_and_duplicate_tags_hoist_cow_maps_preserve_eval_order_and_zero_leaks() {
    let _guard = calcit_core::program::lock_program_test_state();
    let snapshot = r#"{} (:package |test-lru-struct-with-hoist)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.swith/main!) (:mode :native) (:reload-fn 'demo.swith/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.swith
    %{} 'FileEntry
      :defs $ {}
        'LruCache $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct LruCache
            :entries $ Map Number Number
            :ticks $ Map Number Number
            :min-tick Number
            :cap Number
          :examples $ []
          :schema nil
        'update-via-struct-with $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn update-via-struct-with (cache k v)
            let
                e2 $ assoc (:entries cache) k v
                t2 $ assoc (:ticks cache) k (+ (:min-tick cache) 1)
              struct-with cache (:entries e2) (:ticks t2) (:min-tick (+ (:min-tick cache) 1))
          :examples $ []
          :schema $ quote $ Fn LruCache Number Number (-> LruCache)
        'update-via-chained-assoc $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn update-via-chained-assoc (cache k v log-ref)
            assoc
              assoc
                assoc cache :entries
                  do
                    reset! log-ref (+ (* (deref log-ref) 10) 1)
                    assoc (:entries cache) k (+ v 1)
                , :entries
                do
                  reset! log-ref (+ (* (deref log-ref) 10) 2)
                  assoc (:entries cache) k v
              , :ticks
              do
                reset! log-ref (+ (* (deref log-ref) 10) 3)
                assoc (:ticks cache) k (+ (:min-tick cache) 10)
          :examples $ []
          :schema $ quote $ Fn LruCache Number Number (Ref Number) (-> LruCache)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                base $ LruCache :entries ({} (0 10) (1 20) (2 30) (3 40)) :ticks ({} (0 0) (1 1) (2 2) (3 3)) :min-tick 0 :cap 4
                c100 $ loop ((i 0) (c base))
                  if (>= i 100) c
                    recur (+ i 1) (update-via-struct-with c (.rem i 4) (* i 5))
                log-ref $ ref 0
                c-dup $ update-via-chained-assoc c100 2 888 log-ref
              +
                + (.unwrap-or (.get (:entries c-dup) 2) -1) (.unwrap-or (.get (:ticks c-dup) 2) -1)
                + (:min-tick c-dup) (deref log-ref)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.swith
"#;

    let typed = compile_snapshot_to_typed(
      snapshot,
      "demo.swith",
      &["LruCache", "update-via-struct-with", "update-via-chained-assoc", "main!"],
    );
    let prepared = prepare_typed_program_for_perceus(&typed).expect("prepare struct-with program");
    let (_, lint_errs) = calcit_core::typed_ir_lint::lint_typed_program(&prepared);
    assert!(
      lint_errs.is_empty(),
      "StructFieldUpdate expansion + hoisting must pass CoreLint cleanly, got {lint_errs:?}"
    );
    let perceus = lower_perceus_program(&prepared);
    verify_perceus_program(&perceus).expect("Perceus IR must verify cleanly");

    let wasm = emit_perceus_wasm_module(
      &typed,
      &PerceusWasmOptions {
        entry: Some(("demo.swith".to_owned(), "main!".to_owned())),
        ..Default::default()
      },
    )
    .expect("emit struct-with wasm");
    let metrics = run_wasm_entry_f64(&wasm);

    // entries[2] = 888, ticks[2] = 100 + 10 = 110, min-tick = 100, log-ref = 123 (exact left-to-right 1 -> 2 -> 3!)
    // total = 888 + 110 + 100 + 123 = 1221
    assert_eq!(metrics.result, 1221.0);
    assert_eq!(
      metrics.live_allocs, 0,
      "superseded duplicate field update Map and all LruCache structs must drop to 0 live_allocs"
    );
    assert!(
      metrics.total_allocs <= 125,
      "100 struct-with updates over 2 Maps (200 assoc calls) must perform 0 Map copies, got {} total_allocs",
      metrics.total_allocs
    );
    assert!(
      metrics.reuse_hits >= 200,
      "expected >= 200 rc == 1 Map overwrite reuse hits in struct-with loop, got {}",
      metrics.reuse_hits
    );
  }

  #[test]
  fn nested_struct_cascade_deftype_aliases_mid_block_borrow_and_non_struct_return_hoist_rc1() {
    let _guard = calcit_core::program::lock_program_test_state();
    let snapshot = r#"{} (:package |test-nested-cascade-hoist)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.cascade/main!) (:mode :native) (:reload-fn 'demo.cascade/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.cascade
    %{} 'FileEntry
      :defs $ {}
        'NumMap $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftype NumMap $ Map Number Number
          :examples $ []
          :schema nil
        'LruCache $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct LruCache
            :entries NumMap
            :ticks NumMap
            :min-tick Number
            :cap Number
          :examples $ []
          :schema nil
        'EngineState $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct EngineState
            :cache LruCache
            :epoch Number
          :examples $ []
          :schema nil
        'header-cap $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn header-cap (cache)
            :cap cache
          :examples $ []
          :schema $ quote $ Fn LruCache (-> Number)
        'step-engine-inline $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn step-engine-inline (state k v)
            let
                e2 $ .assoc (:entries (:cache state)) k v
                t2 $ .assoc (:ticks (:cache state)) k (+ (:min-tick (:cache state)) 1)
                c2 $ LruCache :entries e2 :ticks t2 :min-tick (+ (:min-tick (:cache state)) 1) :cap (:cap (:cache state))
              EngineState :cache c2 :epoch (+ (:epoch state) 1)
          :examples $ []
          :schema $ quote $ Fn EngineState Number Number (-> EngineState)
        'post-borrow-update $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn post-borrow-update (cache k v)
            let
                cap0 $ header-cap cache
                e2 $ .assoc (:entries cache) k (+ v cap0)
                t2 $ .assoc (:ticks cache) k 1
              LruCache :entries e2 :ticks t2 :min-tick (+ (:min-tick cache) 1) :cap (:cap cache)
          :examples $ []
          :schema $ quote $ Fn LruCache Number Number (-> LruCache)
        'touch-and-score $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn touch-and-score (cache k v)
            let
                e2 $ .assoc (:entries cache) k v
              + (.unwrap-or (.get e2 k) 0) (:cap cache)
          :examples $ []
          :schema $ quote $ Fn LruCache Number Number (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                c0 $ LruCache :entries ({} (0 1) (1 2) (2 3) (3 4)) :ticks ({} (0 0) (1 0) (2 0) (3 0)) :min-tick 0 :cap 4
                s0 $ EngineState :cache c0 :epoch 0
                s80 $ loop ((i 0) (s s0))
                  if (>= i 80) s
                    recur (+ i 1) (step-engine-inline s (.rem i 4) (* i 10))
                c-after $ post-borrow-update (:cache s80) 1 50
                ; Unique call to non-struct-returning `touch-and-score` mutates `:entries` at rc == 1
                unique-score $ touch-and-score c-after 1 300
                ; Shared call preserves caller's `shared-c`
                shared-c $ LruCache :entries ({} (1 42)) :ticks ({} (1 1)) :min-tick 0 :cap 1
                shared-score $ touch-and-score shared-c 1 900
                orig-v $ .unwrap-or (.get (:entries shared-c) 1) -1
              +
                + (:epoch s80) unique-score
                + shared-score orig-v
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.cascade
"#;

    let typed = compile_snapshot_to_typed(
      snapshot,
      "demo.cascade",
      &[
        "NumMap",
        "LruCache",
        "EngineState",
        "header-cap",
        "step-engine-inline",
        "post-borrow-update",
        "touch-and-score",
        "main!",
      ],
    );
    let prepared = prepare_typed_program_for_perceus(&typed).expect("prepare cascade program");
    let (_, lint_errs) = calcit_core::typed_ir_lint::lint_typed_program(&prepared);
    assert!(lint_errs.is_empty(), "cascade + deftype hoist must pass CoreLint: {lint_errs:?}");

    let wasm = emit_perceus_wasm_module(
      &typed,
      &PerceusWasmOptions {
        entry: Some(("demo.cascade".to_owned(), "main!".to_owned())),
        ..Default::default()
      },
    )
    .expect("emit cascade wasm");
    let metrics = run_wasm_entry_f64(&wasm);

    // epoch = 80, unique-score = 300 + 4 = 304, shared-score = 900 + 1 = 901, orig-v = 42 => 80 + 304 + 901 + 42 = 1327
    assert_eq!(metrics.result, 1327.0);
    assert_eq!(metrics.live_allocs, 0, "nested EngineState -> LruCache must leave 0 live_allocs");
    assert!(
      metrics.reuse_hits >= 162,
      "80 two-map nested EngineState updates + post-borrow + unique touch-and-score must hit >= 162 rc==1 Map reuses, got {}",
      metrics.reuse_hits
    );
  }

  #[test]
  fn conditional_guard_iife_loop_and_other_heap_fields_preserve_purity_and_zero_leaks() {
    let _guard = calcit_core::program::lock_program_test_state();
    let snapshot = r#"{} (:package |test-guard-and-heap-fields)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.guard/main!) (:mode :native) (:reload-fn 'demo.guard/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.guard
    %{} 'FileEntry
      :defs $ {}
        'MultiBag $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct MultiBag
            :items $ List Number
            :tags $ Set Number
            :buf Buffer
            :label String
            :weight Number
          :examples $ []
          :schema nil
        'LruCache $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct LruCache
            :entries $ Map Number Number
            :ticks $ Map Number Number
            :min-tick Number
            :cap Number
          :examples $ []
          :schema nil
        'guarded-put $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn guarded-put (cache k v)
            if (<= (:cap cache) 0)
              , None
              let
                  e2 $ assoc (:entries cache) k v
                  t2 $ assoc (:ticks cache) k (:min-tick cache)
                Some $ LruCache :entries e2 :ticks t2 :min-tick (+ (:min-tick cache) 1) :cap (:cap cache)
          :examples $ []
          :schema $ quote $ Fn LruCache Number Number (-> (Option LruCache))
        'populate-via-inner-loop $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn populate-via-inner-loop (cache n)
            let
                entries2 $ loop ((i 0) (m (:entries cache)))
                  if (>= i n) m
                    recur (+ i 1) (assoc m (.rem i 4) (+ i 100))
              LruCache :entries entries2 :ticks (:ticks cache) :min-tick (+ (:min-tick cache) n) :cap (:cap cache)
          :examples $ []
          :schema $ quote $ Fn LruCache Number (-> LruCache)
        'branch-selected-proj $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn branch-selected-proj (cache pick-entries? k v)
            let
                chosen $ if pick-entries? (:entries cache) (:ticks cache)
                updated $ assoc chosen k v
              + (.unwrap-or (.get updated k) 0) (:cap cache)
          :examples $ []
          :schema $ quote $ Fn LruCache Bool Number Number (-> Number)
        'evolve-bag $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn evolve-bag (bag x)
            let
                items2 $ append (:items bag) x
                tags2 $ include (:tags bag) x
                buf2 $ .concat (:buf bag) (&buffer x)
                lbl2 $ .add (:label bag) |!
              MultiBag :items items2 :tags tags2 :buf buf2 :label lbl2 :weight (+ (:weight bag) x)
          :examples $ []
          :schema $ quote $ Fn MultiBag Number (-> MultiBag)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                disabled $ LruCache :entries ({} (0 1)) :ticks ({} (0 0)) :min-tick 0 :cap 0
                g-none $ match (guarded-put disabled 0 99)
                  (:some _) 1000
                  (:none) 5
                active $ LruCache :entries ({} (0 1) (1 2) (2 3) (3 4)) :ticks ({} (0 0) (1 0) (2 0) (3 0)) :min-tick 10 :cap 4
                g-some $ match (guarded-put active 2 77)
                  (:some c2)
                    let
                        c3 $ populate-via-inner-loop c2 40
                      branch-selected-proj c3 true 2 500
                  (:none) 0
                bag0 $ MultiBag :items ([] 1 2) :tags (#{} 1 2) :buf (&buffer 10 20) :label (&str:concat |seed |0) :weight 3
                bag1 $ evolve-bag (evolve-bag bag0 3) 4
                bag-score $ +
                  +
                    + (count (:items bag1)) (count (:tags bag1))
                    .len (:buf bag1)
                  + (count (:label bag1)) (:weight bag1)
              + (+ g-none g-some) bag-score
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.guard
"#;

    let typed = compile_snapshot_to_typed(
      snapshot,
      "demo.guard",
      &[
        "MultiBag",
        "LruCache",
        "guarded-put",
        "populate-via-inner-loop",
        "branch-selected-proj",
        "evolve-bag",
        "main!",
      ],
    );
    let prepared = prepare_typed_program_for_perceus(&typed).expect("prepare guard & bag program");
    let (_, lint_errs) = calcit_core::typed_ir_lint::lint_typed_program(&prepared);
    assert!(lint_errs.is_empty(), "guard & bag hoist must pass CoreLint: {lint_errs:?}");

    // Confirm `guarded-put` deferred hoisting OUT of the fast-fail `(<= (:cap cache) 0) -> None` branch!
    let TypedDefKind::Function(guarded_tf) = &prepared.modules["demo.guard"].defs["guarded-put"].kind else {
      panic!("expected guarded-put function");
    };
    assert!(
      matches!(guarded_tf.body[0].kind, TypedExprKind::If { .. }),
      "single-branch guarded-put must keep `If` at top rather than projecting heap maps before the fast-fail guard"
    );

    let wasm = emit_perceus_wasm_module(
      &typed,
      &PerceusWasmOptions {
        entry: Some(("demo.guard".to_owned(), "main!".to_owned())),
        ..Default::default()
      },
    )
    .expect("emit guard & bag wasm");
    let metrics = run_wasm_entry_f64(&wasm);

    // g-none = 5
    // g-some = 500 + 4 = 504
    // bag1: items=[1,2,3,4] (4), tags=#{1,2,3,4} (4), buf=[10,20,3,4] (4), label="seed0!!" (7), weight=3+3+4=10 => bag-score = 29
    // total = 5 + 504 + 29 = 538
    assert_eq!(metrics.result, 538.0);
    assert_eq!(
      metrics.live_allocs, 0,
      "all guarded Option, loop Map, List, Set, Buffer, and String fields must drop to 0 live_allocs"
    );
    assert!(
      metrics.reuse_hits >= 44,
      "expected rc == 1 reuse across guarded-put, 40-step inner loop (including iteration 0!), branch-selected-proj, and MultiBag, got {}",
      metrics.reuse_hits
    );
  }
}
