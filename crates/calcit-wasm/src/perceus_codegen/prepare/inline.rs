//! Pre-Perceus small non-recursive helper function inlining for [`TypedProgram`].
//!
//! Inlines compact, acyclic, concrete-typed `CallDirect` helper functions (such as per-step
//! struct transformers or monomorphized `calcit.core/fold` wrappers) prior to loop struct
//! scalarization, loop lifting, and Perceus RC lowering. Preserves exact left-to-right
//! argument evaluation order and Perceus drop/reuse lifetimes.

use super::*;

const INLINE_MAX_CALLEE_NODES: usize = 96;
const INLINE_MAX_CALLER_NODES: usize = 512;
const INLINE_SYNTH_IDX_START: u16 = 40_000;
const INLINE_SYNTH_IDX_LIMIT: u16 = 53_500;

type DefKey = (Arc<str>, Arc<str>);
type LocalKey = (u16, Arc<str>);

pub(super) fn inline_small_helpers_in_program(program: &mut TypedProgram) {
  // Two bottom-up passes suffice for small helper chains while keeping compile time negligible.
  for _pass in 0..2 {
    let candidates = collect_inlineable_candidates(program);
    if candidates.is_empty() {
      break;
    }
    let mut any_inlined = false;
    for (ns, module) in &mut program.modules {
      for (def_name, def) in &mut module.defs {
        let self_key = (ns.clone(), def_name.clone());
        let mut synth_idx = INLINE_SYNTH_IDX_START;
        match &mut def.kind {
          TypedDefKind::Function(tf) => {
            let mut cur_nodes: usize = tf.body.iter().map(count_expr_nodes).sum();
            for e in &mut tf.body {
              if inline_calls_in_expr(e, &self_key, &candidates, &mut cur_nodes, &mut synth_idx) {
                any_inlined = true;
              }
            }
          }
          TypedDefKind::GlobalRef { init, .. } => {
            let mut cur_nodes = count_expr_nodes(init);
            if inline_calls_in_expr(init, &self_key, &candidates, &mut cur_nodes, &mut synth_idx) {
              any_inlined = true;
            }
          }
          TypedDefKind::Const(init) => {
            let mut cur_nodes = count_expr_nodes(init);
            if inline_calls_in_expr(init, &self_key, &candidates, &mut cur_nodes, &mut synth_idx) {
              any_inlined = true;
            }
          }
          TypedDefKind::ImplDef(impl_def) => {
            for (_, m_expr) in &mut impl_def.methods {
              let mut cur_nodes = count_expr_nodes(m_expr);
              if inline_calls_in_expr(m_expr, &self_key, &candidates, &mut cur_nodes, &mut synth_idx) {
                any_inlined = true;
              }
            }
          }
          _ => {}
        }
      }
    }
    if !any_inlined {
      break;
    }
  }
}

#[derive(Clone)]
struct InlineCandidate {
  func: TypedFn,
  node_count: usize,
  param_uses: Vec<usize>,
}

fn ty_blocks_inline(ty: &CalcitTypeAnnotation) -> bool {
  ty.contains_type_var()
    || matches!(ty, CalcitTypeAnnotation::TypeSlot(_) | CalcitTypeAnnotation::Dynamic)
    || ty_has_poly_or_any_enum(ty)
}

fn expr_blocks_inline(expr: &TypedExpr) -> bool {
  if ty_blocks_inline(expr.ty.as_ref()) {
    return true;
  }
  match &expr.kind {
    TypedExprKind::Recur(_) | TypedExprKind::Lambda(_) | TypedExprKind::Opaque(_) | TypedExprKind::JsHostBoundary(_) => true,
    TypedExprKind::Literal(_) | TypedExprKind::Local { .. } | TypedExprKind::GlobalRef { .. } | TypedExprKind::TypeValue(_) => false,
    TypedExprKind::Let { binding, init, body } => {
      ty_blocks_inline(binding.ty.as_ref()) || expr_blocks_inline(init) || body.iter().any(expr_blocks_inline)
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => expr_blocks_inline(cond) || expr_blocks_inline(then_branch) || expr_blocks_inline(else_branch),
    TypedExprKind::Do(xs)
    | TypedExprKind::CallProc { args: xs, .. }
    | TypedExprKind::CallDirect { args: xs, .. }
    | TypedExprKind::ListLiteral { elements: xs, .. }
    | TypedExprKind::SetLiteral { elements: xs, .. }
    | TypedExprKind::TupleLiteral { elements: xs }
    | TypedExprKind::EnumConstruct { payloads: xs, .. } => xs.iter().any(expr_blocks_inline),
    TypedExprKind::CallDynamic { callee, args } => expr_blocks_inline(callee) || args.iter().any(expr_blocks_inline),
    TypedExprKind::CallMethod { receiver, args, .. } => expr_blocks_inline(receiver) || args.iter().any(expr_blocks_inline),
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => expr_blocks_inline(trait_ref) || expr_blocks_inline(receiver) || args.iter().any(expr_blocks_inline),
    TypedExprKind::StructConstruct { fields, .. } => fields.iter().any(|(_, v)| expr_blocks_inline(v)),
    TypedExprKind::StructFieldGet { target, .. }
    | TypedExprKind::TupleNth { tuple: target, .. }
    | TypedExprKind::DynBox { value: target, .. }
    | TypedExprKind::AnyBox { value: target, .. }
    | TypedExprKind::AnyDowncast { boxed: target, .. } => expr_blocks_inline(target),
    TypedExprKind::StructFieldUpdate { target, updates } => {
      expr_blocks_inline(target) || updates.iter().any(|u| expr_blocks_inline(&u.value))
    }
    TypedExprKind::MapLiteral { entries, .. } => entries.iter().any(|(k, v)| expr_blocks_inline(k) || expr_blocks_inline(v)),
    TypedExprKind::Match { scrutinee, arms, .. } => {
      expr_blocks_inline(scrutinee)
        || arms.iter().any(|arm| {
          let pat_blocked = match &arm.pattern {
            TypedMatchPattern::Variant { bindings, .. } => bindings.iter().any(|b| ty_blocks_inline(b.ty.as_ref())),
            TypedMatchPattern::Wildcard => false,
          };
          pat_blocked || expr_blocks_inline(&arm.body)
        })
    }
    TypedExprKind::ResetRef { target, value } => expr_blocks_inline(target) || expr_blocks_inline(value),
  }
}

pub(super) fn count_expr_nodes(expr: &TypedExpr) -> usize {
  1 + match &expr.kind {
    TypedExprKind::Literal(_)
    | TypedExprKind::Local { .. }
    | TypedExprKind::GlobalRef { .. }
    | TypedExprKind::TypeValue(_)
    | TypedExprKind::Opaque(_) => 0,
    TypedExprKind::Let { init, body, .. } => count_expr_nodes(init) + body.iter().map(count_expr_nodes).sum::<usize>(),
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => count_expr_nodes(cond) + count_expr_nodes(then_branch) + count_expr_nodes(else_branch),
    TypedExprKind::Do(xs)
    | TypedExprKind::Recur(xs)
    | TypedExprKind::CallProc { args: xs, .. }
    | TypedExprKind::CallDirect { args: xs, .. }
    | TypedExprKind::ListLiteral { elements: xs, .. }
    | TypedExprKind::SetLiteral { elements: xs, .. }
    | TypedExprKind::TupleLiteral { elements: xs }
    | TypedExprKind::EnumConstruct { payloads: xs, .. } => xs.iter().map(count_expr_nodes).sum(),
    TypedExprKind::CallDynamic { callee, args } => count_expr_nodes(callee) + args.iter().map(count_expr_nodes).sum::<usize>(),
    TypedExprKind::CallMethod { receiver, args, .. } => count_expr_nodes(receiver) + args.iter().map(count_expr_nodes).sum::<usize>(),
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => count_expr_nodes(trait_ref) + count_expr_nodes(receiver) + args.iter().map(count_expr_nodes).sum::<usize>(),
    TypedExprKind::StructConstruct { fields, .. } => fields.iter().map(|(_, v)| count_expr_nodes(v)).sum(),
    TypedExprKind::StructFieldGet { target, .. }
    | TypedExprKind::TupleNth { tuple: target, .. }
    | TypedExprKind::DynBox { value: target, .. }
    | TypedExprKind::AnyBox { value: target, .. }
    | TypedExprKind::AnyDowncast { boxed: target, .. } => count_expr_nodes(target),
    TypedExprKind::StructFieldUpdate { target, updates } => {
      count_expr_nodes(target) + updates.iter().map(|u| count_expr_nodes(&u.value)).sum::<usize>()
    }
    TypedExprKind::MapLiteral { entries, .. } => entries.iter().map(|(k, v)| count_expr_nodes(k) + count_expr_nodes(v)).sum(),
    TypedExprKind::Match { scrutinee, arms, .. } => {
      count_expr_nodes(scrutinee) + arms.iter().map(|a| count_expr_nodes(&a.body)).sum::<usize>()
    }
    TypedExprKind::Lambda(func) => func.body.iter().map(count_expr_nodes).sum(),
    TypedExprKind::ResetRef { target, value } => count_expr_nodes(target) + count_expr_nodes(value),
    TypedExprKind::JsHostBoundary(op) => {
      let mut sum = 0usize;
      op.for_each_child(|c| sum += count_expr_nodes(c));
      sum
    }
  }
}

fn can_reach_in_call_graph(
  start: &DefKey,
  target: &DefKey,
  edges: &HashMap<DefKey, HashSet<DefKey>>,
  visited: &mut HashSet<DefKey>,
) -> bool {
  let Some(callees) = edges.get(start) else {
    return false;
  };
  for next in callees {
    if next == target {
      return true;
    }
    if visited.insert(next.clone()) && can_reach_in_call_graph(next, target, edges, visited) {
      return true;
    }
  }
  false
}

fn collect_inlineable_candidates(program: &TypedProgram) -> HashMap<DefKey, InlineCandidate> {
  let mut call_graph: HashMap<DefKey, HashSet<DefKey>> = HashMap::new();
  let mut raw_candidates: Vec<(DefKey, TypedFn, usize)> = Vec::new();

  for (ns, module) in &program.modules {
    for (def_name, def) in &module.defs {
      let TypedDefKind::Function(tf) = &def.kind else {
        continue;
      };
      let key = (ns.clone(), def_name.clone());
      let mut refs = HashSet::new();
      for e in &tf.body {
        collect_direct_def_refs_in_typed_expr(e, &mut refs);
      }
      call_graph.insert(key.clone(), refs);

      if tf.is_async
        || tf.rest_param.is_some()
        || tf.body.is_empty()
        || matches!(tf.export_kind, TypedExportKind::WasmImport { .. } | TypedExportKind::JsFfi { .. })
        || is_polymorphic_template_def(def, tf)
        || ty_blocks_inline(tf.return_ty.as_ref())
        || tf.params.iter().any(|p| ty_blocks_inline(p.ty.as_ref()))
        || tf.body.iter().any(expr_blocks_inline)
      {
        continue;
      }
      let node_count: usize = tf.body.iter().map(count_expr_nodes).sum();
      if node_count <= INLINE_MAX_CALLEE_NODES {
        raw_candidates.push((key, tf.clone(), node_count));
      }
    }
  }

  let mut out = HashMap::new();
  for (key, tf, node_count) in raw_candidates {
    let mut visited = HashSet::new();
    if can_reach_in_call_graph(&key, &key, &call_graph, &mut visited) {
      continue;
    }
    let param_uses: Vec<usize> = tf
      .params
      .iter()
      .map(|p| {
        let lk = (p.idx, p.sym.clone());
        tf.body.iter().map(|e| count_local_uses(e, &lk)).sum()
      })
      .collect();
    out.insert(
      key,
      InlineCandidate {
        func: tf,
        node_count,
        param_uses,
      },
    );
  }
  out
}

fn count_local_uses(expr: &TypedExpr, target: &LocalKey) -> usize {
  match &expr.kind {
    TypedExprKind::Local { sym, idx } => usize::from(*idx == target.0 && *sym == target.1),
    TypedExprKind::Literal(_) | TypedExprKind::GlobalRef { .. } | TypedExprKind::TypeValue(_) | TypedExprKind::Opaque(_) => 0,
    TypedExprKind::Let { binding, init, body } => {
      let init_c = count_local_uses(init, target);
      if binding.idx == target.0 && binding.sym == target.1 {
        init_c
      } else {
        init_c + body.iter().map(|e| count_local_uses(e, target)).sum::<usize>()
      }
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => count_local_uses(cond, target) + count_local_uses(then_branch, target) + count_local_uses(else_branch, target),
    TypedExprKind::Do(xs)
    | TypedExprKind::Recur(xs)
    | TypedExprKind::CallProc { args: xs, .. }
    | TypedExprKind::CallDirect { args: xs, .. }
    | TypedExprKind::ListLiteral { elements: xs, .. }
    | TypedExprKind::SetLiteral { elements: xs, .. }
    | TypedExprKind::TupleLiteral { elements: xs }
    | TypedExprKind::EnumConstruct { payloads: xs, .. } => xs.iter().map(|e| count_local_uses(e, target)).sum(),
    TypedExprKind::CallDynamic { callee, args } => {
      count_local_uses(callee, target) + args.iter().map(|e| count_local_uses(e, target)).sum::<usize>()
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      count_local_uses(receiver, target) + args.iter().map(|e| count_local_uses(e, target)).sum::<usize>()
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      count_local_uses(trait_ref, target)
        + count_local_uses(receiver, target)
        + args.iter().map(|e| count_local_uses(e, target)).sum::<usize>()
    }
    TypedExprKind::StructConstruct { fields, .. } => fields.iter().map(|(_, v)| count_local_uses(v, target)).sum(),
    TypedExprKind::StructFieldGet { target: inner, .. }
    | TypedExprKind::TupleNth { tuple: inner, .. }
    | TypedExprKind::DynBox { value: inner, .. }
    | TypedExprKind::AnyBox { value: inner, .. }
    | TypedExprKind::AnyDowncast { boxed: inner, .. } => count_local_uses(inner, target),
    TypedExprKind::StructFieldUpdate { target: inner, updates } => {
      count_local_uses(inner, target) + updates.iter().map(|u| count_local_uses(&u.value, target)).sum::<usize>()
    }
    TypedExprKind::MapLiteral { entries, .. } => entries
      .iter()
      .map(|(k, v)| count_local_uses(k, target) + count_local_uses(v, target))
      .sum(),
    TypedExprKind::Match { scrutinee, arms, .. } => {
      let s_c = count_local_uses(scrutinee, target);
      let arms_c: usize = arms
        .iter()
        .map(|arm| {
          let shadowed = match &arm.pattern {
            TypedMatchPattern::Variant { bindings, .. } => bindings.iter().any(|b| b.idx == target.0 && b.sym == target.1),
            TypedMatchPattern::Wildcard => false,
          };
          if shadowed { 0 } else { count_local_uses(&arm.body, target) }
        })
        .sum();
      s_c + arms_c
    }
    TypedExprKind::Lambda(func) => {
      let shadowed = func.params.iter().any(|p| p.idx == target.0 && p.sym == target.1)
        || func.rest_param.as_ref().is_some_and(|rp| rp.idx == target.0 && rp.sym == target.1);
      if shadowed {
        0
      } else {
        func.body.iter().map(|e| count_local_uses(e, target)).sum()
      }
    }
    TypedExprKind::ResetRef { target: inner, value } => count_local_uses(inner, target) + count_local_uses(value, target),
    TypedExprKind::JsHostBoundary(op) => {
      let mut sum = 0usize;
      op.for_each_child(|c| sum += count_local_uses(c, target));
      sum
    }
  }
}

fn boundary_types_compatible(formal: &CalcitTypeAnnotation, actual: &CalcitTypeAnnotation) -> bool {
  let f = unwrap_schema_alias(formal);
  let f_ref = f.as_deref().unwrap_or(formal);
  let a = unwrap_schema_alias(actual);
  let a_ref = a.as_deref().unwrap_or(actual);
  if matches!(f_ref, CalcitTypeAnnotation::Never | CalcitTypeAnnotation::Dynamic)
    || matches!(a_ref, CalcitTypeAnnotation::Never | CalcitTypeAnnotation::Dynamic)
  {
    return false;
  }
  wasm_val_type(f_ref) == wasm_val_type(a_ref)
    && classify_ownership(f_ref) == classify_ownership(a_ref)
    && resolve_union_def(f_ref).is_some() == resolve_union_def(a_ref).is_some()
    && matches!(f_ref, CalcitTypeAnnotation::Nullable(_)) == matches!(a_ref, CalcitTypeAnnotation::Nullable(_))
}

fn is_scalar_literal(expr: &TypedExpr) -> bool {
  matches!(
    &expr.kind,
    TypedExprKind::Literal(
      TypedLiteral::Number(_) | TypedLiteral::Bool(_) | TypedLiteral::Tag(_) | TypedLiteral::Unit | TypedLiteral::Nil
    )
  )
}

fn alloc_fresh_param(orig: &TypedParam, synth_idx: &mut u16) -> Option<TypedParam> {
  if *synth_idx >= INLINE_SYNTH_IDX_LIMIT {
    return None;
  }
  let idx = *synth_idx;
  *synth_idx += 1;
  let sym: Arc<str> = Arc::from(format!("__inl{idx}_{}", orig.sym));
  Some(TypedParam {
    sym,
    idx,
    ty: orig.ty.clone(),
  })
}

fn alpha_rename_callee_expr(expr: &mut TypedExpr, env: &mut HashMap<LocalKey, Vec<LocalKey>>, synth_idx: &mut u16) -> bool {
  match &mut expr.kind {
    TypedExprKind::Local { sym, idx } => {
      if let Some((new_idx, new_sym)) = env.get(&(*idx, sym.clone())).and_then(|s| s.last()).cloned() {
        *idx = new_idx;
        *sym = new_sym;
      }
      true
    }
    TypedExprKind::Let { binding, init, body } => {
      if !alpha_rename_callee_expr(init, env, synth_idx) {
        return false;
      }
      let old_key = (binding.idx, binding.sym.clone());
      let Some(fresh) = alloc_fresh_param(binding, synth_idx) else {
        return false;
      };
      let new_key = (fresh.idx, fresh.sym.clone());
      *binding = fresh;
      env.entry(old_key.clone()).or_default().push(new_key);
      let ok = body.iter_mut().all(|e| alpha_rename_callee_expr(e, env, synth_idx));
      pop_scoped_env(env, &old_key);
      ok
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      if !alpha_rename_callee_expr(scrutinee, env, synth_idx) {
        return false;
      }
      for arm in arms {
        let mut pushed = Vec::new();
        if let TypedMatchPattern::Variant { bindings, .. } = &mut arm.pattern {
          for b in bindings {
            let old_key = (b.idx, b.sym.clone());
            let Some(fresh) = alloc_fresh_param(b, synth_idx) else {
              for k in &pushed {
                pop_scoped_env(env, k);
              }
              return false;
            };
            let new_key = (fresh.idx, fresh.sym.clone());
            *b = fresh;
            env.entry(old_key.clone()).or_default().push(new_key);
            pushed.push(old_key);
          }
        }
        let ok = alpha_rename_callee_expr(&mut arm.body, env, synth_idx);
        for k in &pushed {
          pop_scoped_env(env, k);
        }
        if !ok {
          return false;
        }
      }
      true
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      alpha_rename_callee_expr(cond, env, synth_idx)
        && alpha_rename_callee_expr(then_branch, env, synth_idx)
        && alpha_rename_callee_expr(else_branch, env, synth_idx)
    }
    TypedExprKind::Do(xs)
    | TypedExprKind::CallProc { args: xs, .. }
    | TypedExprKind::CallDirect { args: xs, .. }
    | TypedExprKind::ListLiteral { elements: xs, .. }
    | TypedExprKind::SetLiteral { elements: xs, .. }
    | TypedExprKind::TupleLiteral { elements: xs }
    | TypedExprKind::EnumConstruct { payloads: xs, .. } => xs.iter_mut().all(|x| alpha_rename_callee_expr(x, env, synth_idx)),
    TypedExprKind::CallDynamic { callee, args } => {
      alpha_rename_callee_expr(callee, env, synth_idx) && args.iter_mut().all(|a| alpha_rename_callee_expr(a, env, synth_idx))
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      alpha_rename_callee_expr(receiver, env, synth_idx) && args.iter_mut().all(|a| alpha_rename_callee_expr(a, env, synth_idx))
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      alpha_rename_callee_expr(trait_ref, env, synth_idx)
        && alpha_rename_callee_expr(receiver, env, synth_idx)
        && args.iter_mut().all(|a| alpha_rename_callee_expr(a, env, synth_idx))
    }
    TypedExprKind::StructConstruct { fields, .. } => fields.iter_mut().all(|(_, v)| alpha_rename_callee_expr(v, env, synth_idx)),
    TypedExprKind::StructFieldGet { target, .. }
    | TypedExprKind::TupleNth { tuple: target, .. }
    | TypedExprKind::DynBox { value: target, .. }
    | TypedExprKind::AnyBox { value: target, .. }
    | TypedExprKind::AnyDowncast { boxed: target, .. } => alpha_rename_callee_expr(target, env, synth_idx),
    TypedExprKind::StructFieldUpdate { target, updates } => {
      alpha_rename_callee_expr(target, env, synth_idx)
        && updates.iter_mut().all(|u| alpha_rename_callee_expr(&mut u.value, env, synth_idx))
    }
    TypedExprKind::MapLiteral { entries, .. } => entries
      .iter_mut()
      .all(|(k, v)| alpha_rename_callee_expr(k, env, synth_idx) && alpha_rename_callee_expr(v, env, synth_idx)),
    TypedExprKind::ResetRef { target, value } => {
      alpha_rename_callee_expr(target, env, synth_idx) && alpha_rename_callee_expr(value, env, synth_idx)
    }
    TypedExprKind::Literal(_) | TypedExprKind::GlobalRef { .. } | TypedExprKind::TypeValue(_) => true,
    TypedExprKind::Recur(_) | TypedExprKind::Lambda(_) | TypedExprKind::Opaque(_) | TypedExprKind::JsHostBoundary(_) => false,
  }
}

fn substitute_fresh_locals(expr: &mut TypedExpr, subs: &HashMap<LocalKey, TypedExpr>) {
  if subs.is_empty() {
    return;
  }
  match &mut expr.kind {
    TypedExprKind::Local { sym, idx } => {
      if let Some(replacement) = subs.get(&(*idx, sym.clone())) {
        let mut rep = replacement.clone();
        rep.ty = merge_type_evidence(&expr.ty, &rep.ty);
        *expr = rep;
      }
    }
    TypedExprKind::Let { init, body, .. } => {
      substitute_fresh_locals(init, subs);
      for e in body {
        substitute_fresh_locals(e, subs);
      }
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      substitute_fresh_locals(cond, subs);
      substitute_fresh_locals(then_branch, subs);
      substitute_fresh_locals(else_branch, subs);
    }
    TypedExprKind::Do(xs)
    | TypedExprKind::CallProc { args: xs, .. }
    | TypedExprKind::CallDirect { args: xs, .. }
    | TypedExprKind::ListLiteral { elements: xs, .. }
    | TypedExprKind::SetLiteral { elements: xs, .. }
    | TypedExprKind::TupleLiteral { elements: xs }
    | TypedExprKind::EnumConstruct { payloads: xs, .. } => {
      for x in xs {
        substitute_fresh_locals(x, subs);
      }
    }
    TypedExprKind::CallDynamic { callee, args } => {
      substitute_fresh_locals(callee, subs);
      for a in args {
        substitute_fresh_locals(a, subs);
      }
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      substitute_fresh_locals(receiver, subs);
      for a in args {
        substitute_fresh_locals(a, subs);
      }
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      substitute_fresh_locals(trait_ref, subs);
      substitute_fresh_locals(receiver, subs);
      for a in args {
        substitute_fresh_locals(a, subs);
      }
    }
    TypedExprKind::StructConstruct { fields, .. } => {
      for (_, v) in fields {
        substitute_fresh_locals(v, subs);
      }
    }
    TypedExprKind::StructFieldGet { target, .. }
    | TypedExprKind::TupleNth { tuple: target, .. }
    | TypedExprKind::DynBox { value: target, .. }
    | TypedExprKind::AnyBox { value: target, .. }
    | TypedExprKind::AnyDowncast { boxed: target, .. } => substitute_fresh_locals(target, subs),
    TypedExprKind::StructFieldUpdate { target, updates } => {
      substitute_fresh_locals(target, subs);
      for u in updates {
        substitute_fresh_locals(&mut u.value, subs);
      }
    }
    TypedExprKind::MapLiteral { entries, .. } => {
      for (k, v) in entries {
        substitute_fresh_locals(k, subs);
        substitute_fresh_locals(v, subs);
      }
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      substitute_fresh_locals(scrutinee, subs);
      for arm in arms {
        substitute_fresh_locals(&mut arm.body, subs);
      }
    }
    TypedExprKind::ResetRef { target, value } => {
      substitute_fresh_locals(target, subs);
      substitute_fresh_locals(value, subs);
    }
    TypedExprKind::Literal(_)
    | TypedExprKind::GlobalRef { .. }
    | TypedExprKind::TypeValue(_)
    | TypedExprKind::Recur(_)
    | TypedExprKind::Lambda(_)
    | TypedExprKind::Opaque(_)
    | TypedExprKind::JsHostBoundary(_) => {}
  }
}

fn inline_calls_in_expr(
  expr: &mut TypedExpr,
  caller_key: &DefKey,
  candidates: &HashMap<DefKey, InlineCandidate>,
  cur_nodes: &mut usize,
  synth_idx: &mut u16,
) -> bool {
  let mut changed = false;
  match &mut expr.kind {
    TypedExprKind::Let { init, body, .. } => {
      changed |= inline_calls_in_expr(init, caller_key, candidates, cur_nodes, synth_idx);
      for e in body {
        changed |= inline_calls_in_expr(e, caller_key, candidates, cur_nodes, synth_idx);
      }
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      changed |= inline_calls_in_expr(cond, caller_key, candidates, cur_nodes, synth_idx);
      changed |= inline_calls_in_expr(then_branch, caller_key, candidates, cur_nodes, synth_idx);
      changed |= inline_calls_in_expr(else_branch, caller_key, candidates, cur_nodes, synth_idx);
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
        changed |= inline_calls_in_expr(x, caller_key, candidates, cur_nodes, synth_idx);
      }
    }
    TypedExprKind::CallDynamic { callee, args } => {
      changed |= inline_calls_in_expr(callee, caller_key, candidates, cur_nodes, synth_idx);
      for a in args {
        changed |= inline_calls_in_expr(a, caller_key, candidates, cur_nodes, synth_idx);
      }
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      changed |= inline_calls_in_expr(receiver, caller_key, candidates, cur_nodes, synth_idx);
      for a in args {
        changed |= inline_calls_in_expr(a, caller_key, candidates, cur_nodes, synth_idx);
      }
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      changed |= inline_calls_in_expr(trait_ref, caller_key, candidates, cur_nodes, synth_idx);
      changed |= inline_calls_in_expr(receiver, caller_key, candidates, cur_nodes, synth_idx);
      for a in args {
        changed |= inline_calls_in_expr(a, caller_key, candidates, cur_nodes, synth_idx);
      }
    }
    TypedExprKind::StructConstruct { fields, .. } => {
      for (_, v) in fields {
        changed |= inline_calls_in_expr(v, caller_key, candidates, cur_nodes, synth_idx);
      }
    }
    TypedExprKind::StructFieldGet { target, .. }
    | TypedExprKind::TupleNth { tuple: target, .. }
    | TypedExprKind::DynBox { value: target, .. }
    | TypedExprKind::AnyBox { value: target, .. }
    | TypedExprKind::AnyDowncast { boxed: target, .. } => {
      changed |= inline_calls_in_expr(target, caller_key, candidates, cur_nodes, synth_idx);
    }
    TypedExprKind::StructFieldUpdate { target, updates } => {
      changed |= inline_calls_in_expr(target, caller_key, candidates, cur_nodes, synth_idx);
      for u in updates {
        changed |= inline_calls_in_expr(&mut u.value, caller_key, candidates, cur_nodes, synth_idx);
      }
    }
    TypedExprKind::MapLiteral { entries, .. } => {
      for (k, v) in entries {
        changed |= inline_calls_in_expr(k, caller_key, candidates, cur_nodes, synth_idx);
        changed |= inline_calls_in_expr(v, caller_key, candidates, cur_nodes, synth_idx);
      }
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      changed |= inline_calls_in_expr(scrutinee, caller_key, candidates, cur_nodes, synth_idx);
      for arm in arms {
        changed |= inline_calls_in_expr(&mut arm.body, caller_key, candidates, cur_nodes, synth_idx);
      }
    }
    TypedExprKind::Lambda(func) => {
      for e in &mut func.body {
        changed |= inline_calls_in_expr(e, caller_key, candidates, cur_nodes, synth_idx);
      }
    }
    TypedExprKind::ResetRef { target, value } => {
      changed |= inline_calls_in_expr(target, caller_key, candidates, cur_nodes, synth_idx);
      changed |= inline_calls_in_expr(value, caller_key, candidates, cur_nodes, synth_idx);
    }
    TypedExprKind::JsHostBoundary(op) => {
      op.for_each_child_mut(&mut |c: &mut TypedExpr| {
        changed |= inline_calls_in_expr(c, caller_key, candidates, cur_nodes, synth_idx);
      });
    }
    TypedExprKind::Literal(_)
    | TypedExprKind::Local { .. }
    | TypedExprKind::GlobalRef { .. }
    | TypedExprKind::TypeValue(_)
    | TypedExprKind::Opaque(_) => {}
  }

  let can_inline = if let TypedExprKind::CallDirect {
    callee_ns,
    callee_def,
    args,
  } = &expr.kind
  {
    let target_key = (callee_ns.clone(), callee_def.clone());
    if target_key != *caller_key
      && let Some(cand) = candidates.get(&target_key)
      && cand.func.params.len() == args.len()
      && *cur_nodes + cand.node_count <= INLINE_MAX_CALLER_NODES
      && boundary_types_compatible(cand.func.return_ty.as_ref(), expr.ty.as_ref())
      && cand
        .func
        .params
        .iter()
        .zip(args.iter())
        .all(|(p, a)| boundary_types_compatible(p.ty.as_ref(), a.ty.as_ref()))
    {
      Some(cand)
    } else {
      None
    }
  } else {
    None
  };

  let Some(cand) = can_inline else {
    return changed;
  };

  let saved_synth = *synth_idx;
  let mut rename_env: HashMap<LocalKey, Vec<LocalKey>> = HashMap::new();
  let mut fresh_params = Vec::with_capacity(cand.func.params.len());
  for p in &cand.func.params {
    let Some(fp) = alloc_fresh_param(p, synth_idx) else {
      *synth_idx = saved_synth;
      return changed;
    };
    rename_env.entry((p.idx, p.sym.clone())).or_default().push((fp.idx, fp.sym.clone()));
    fresh_params.push(fp);
  }

  let mut cloned_body = cand.func.body.clone();
  for b_expr in &mut cloned_body {
    if !alpha_rename_callee_expr(b_expr, &mut rename_env, synth_idx) {
      *synth_idx = saved_synth;
      return changed;
    }
  }

  let call_ty = merge_type_evidence(&expr.ty, &cand.func.return_ty);
  let call_loc = expr.location.clone();
  let TypedExprKind::CallDirect { args, .. } = std::mem::replace(&mut expr.kind, TypedExprKind::Literal(TypedLiteral::Unit)) else {
    unreachable!();
  };

  let mut direct_subs: HashMap<LocalKey, TypedExpr> = HashMap::new();
  let mut let_bindings: Vec<(TypedParam, TypedExpr)> = Vec::new();
  for ((mut fp, arg), &use_count) in fresh_params.into_iter().zip(args).zip(cand.param_uses.iter()) {
    let can_direct_sub = (use_count >= 1 && (matches!(arg.kind, TypedExprKind::Local { .. }) || is_scalar_literal(&arg)))
      || (use_count == 1 && matches!(arg.kind, TypedExprKind::Lambda(_)));
    if can_direct_sub {
      direct_subs.insert((fp.idx, fp.sym), arg);
    } else {
      fp.ty = merge_type_evidence(&fp.ty, &arg.ty);
      let_bindings.push((fp, arg));
    }
  }

  if !direct_subs.is_empty() {
    for b_expr in &mut cloned_body {
      substitute_fresh_locals(b_expr, &direct_subs);
    }
  }

  let mut inlined = if cloned_body.len() == 1 {
    let mut single = cloned_body.into_iter().next().expect("single callee expr");
    single.ty = merge_type_evidence(&call_ty, &single.ty);
    single
  } else {
    TypedExpr {
      ty: call_ty.clone(),
      kind: TypedExprKind::Do(cloned_body),
      location: call_loc.clone(),
    }
  };

  for (fp, arg) in let_bindings.into_iter().rev() {
    inlined = TypedExpr {
      ty: call_ty.clone(),
      kind: TypedExprKind::Let {
        binding: fp,
        init: Box::new(arg),
        body: vec![inlined],
      },
      location: call_loc.clone(),
    };
  }

  *cur_nodes += cand.node_count;
  *expr = inlined;
  true
}
