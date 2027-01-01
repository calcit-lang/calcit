use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use crate::calcit::{CalcitEnumDef, CalcitProc, CalcitStructDef, CalcitTypeAnnotation};
use crate::typed_ir::{TypedDefKind, TypedExpr, TypedExprKind, TypedFn, TypedMatchPattern, TypedParam, TypedProgram};

use super::ir::PerceusLocal;

/// Candidate local allocation available for in-place reuse on a `Match` arm's
/// return path or `Let`-seeded nominal reconstruction.
#[derive(Clone, Debug)]
pub(super) struct ReuseCandidate {
  pub(super) local: PerceusLocal,
  pub(super) ty: Arc<CalcitTypeAnnotation>,
  pub(super) enum_def: Option<Arc<CalcitEnumDef>>,
  pub(super) struct_def: Option<Arc<CalcitStructDef>>,
}

/// Returns `true` if a `TypedMatchPattern` binds `target` (shadowing any outer local).
pub(super) fn match_arm_shadows_local(pattern: &TypedMatchPattern, target: &PerceusLocal) -> bool {
  match pattern {
    TypedMatchPattern::Variant { bindings, .. } => bindings.iter().any(|b| PerceusLocal::from_param(b) == *target),
    TypedMatchPattern::Wildcard => false,
  }
}

/// Insert all locals bound by a `TypedMatchPattern` into `set`.
pub(super) fn insert_match_arm_bindings(pattern: &TypedMatchPattern, set: &mut HashSet<PerceusLocal>) {
  if let TypedMatchPattern::Variant { bindings, .. } = pattern {
    for b in bindings {
      set.insert(PerceusLocal::from_param(b));
    }
  }
}

/// Visit immediate child expressions of all non-binding `TypedExprKind` variants.
/// Returns `false` as soon as `visit` returns `false` (short-circuiting).
/// Leaf and binding forms (`Literal`, `Local`, `GlobalRef`, `TypeValue`, `Opaque`,
/// `Let`, `Match`, `Lambda`) are no-ops and must be handled by callers.
pub(super) fn visit_non_binding_typed_expr_children(expr: &TypedExpr, visit: &mut impl FnMut(&TypedExpr) -> bool) -> bool {
  match &expr.kind {
    TypedExprKind::Literal(_)
    | TypedExprKind::Local { .. }
    | TypedExprKind::GlobalRef { .. }
    | TypedExprKind::TypeValue(_)
    | TypedExprKind::Opaque(_)
    | TypedExprKind::Let { .. }
    | TypedExprKind::Match { .. }
    | TypedExprKind::Lambda(_) => true,

    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => visit(cond) && visit(then_branch) && visit(else_branch),

    TypedExprKind::Recur(args)
    | TypedExprKind::Do(args)
    | TypedExprKind::CallDirect { args, .. }
    | TypedExprKind::CallProc { args, .. }
    | TypedExprKind::EnumConstruct { payloads: args, .. }
    | TypedExprKind::ListLiteral { elements: args, .. }
    | TypedExprKind::TupleLiteral { elements: args }
    | TypedExprKind::SetLiteral { elements: args, .. } => args.iter().all(visit),

    TypedExprKind::CallDynamic { callee, args } => visit(callee) && args.iter().all(visit),
    TypedExprKind::CallMethod { receiver, args, .. } => visit(receiver) && args.iter().all(visit),
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => visit(trait_ref) && visit(receiver) && args.iter().all(visit),
    TypedExprKind::StructConstruct { fields, .. } => fields.iter().all(|(_, v)| visit(v)),
    TypedExprKind::StructFieldGet { target, .. } => visit(target),
    TypedExprKind::StructFieldUpdate { target, updates } => visit(target) && updates.iter().all(|u| visit(&u.value)),
    TypedExprKind::TupleNth { tuple, .. } => visit(tuple),
    TypedExprKind::MapLiteral { entries, .. } => entries.iter().all(|(k, v)| visit(k) && visit(v)),
    TypedExprKind::DynBox { value, .. } | TypedExprKind::AnyBox { value, .. } => visit(value),
    TypedExprKind::AnyDowncast { boxed, .. } => visit(boxed),
    TypedExprKind::ResetRef { target, value } => visit(target) && visit(value),
    TypedExprKind::JsHostBoundary(op) => {
      let mut keep_going = true;
      op.for_each_child(|c| {
        if keep_going {
          keep_going = visit(c);
        }
      });
      keep_going
    }
  }
}

pub(super) fn for_each_non_binding_typed_expr_child(expr: &TypedExpr, mut f: impl FnMut(&TypedExpr)) {
  visit_non_binding_typed_expr_children(expr, &mut |c| {
    f(c);
    true
  });
}

const MIN_NOMINAL_CELL_BYTES: usize = 16;

fn nominal_enum_cell_bytes(def: &CalcitEnumDef) -> usize {
  let max_arity = def.variants().iter().map(|v| v.arity()).max().unwrap_or(0);
  (16 + max_arity * 8).max(MIN_NOMINAL_CELL_BYTES)
}

fn nominal_struct_cell_bytes(def: &CalcitStructDef) -> usize {
  (8 + def.fields.len() * 8).max(MIN_NOMINAL_CELL_BYTES)
}

fn is_builtin_option_enum(def: &CalcitEnumDef) -> bool {
  def.variants().len() == 2 && def.find_variant_by_name("some").is_some() && def.find_variant_by_name("none").is_some()
}

fn is_builtin_result_enum(def: &CalcitEnumDef) -> bool {
  def.variants().len() == 2 && def.find_variant_by_name("ok").is_some() && def.find_variant_by_name("err").is_some()
}

fn canonical_enum_def_ref(def: &CalcitEnumDef, ty: &CalcitTypeAnnotation) -> Option<String> {
  if let Some(raw_ref) = def.definition_ref().map(AsRef::as_ref) {
    if matches!(raw_ref, "Option" | "calcit.core/Option") && is_builtin_option_enum(def) {
      return Some("calcit.core/Option".to_owned());
    }
    if matches!(raw_ref, "Result" | "calcit.core/Result") && is_builtin_result_enum(def) {
      return Some("calcit.core/Result".to_owned());
    }
    if raw_ref.contains('/') {
      return Some(raw_ref.to_owned());
    }
  }
  if let CalcitTypeAnnotation::TypeRef(name, _) = ty {
    let stripped = name.trim_start_matches('\'').trim_start_matches(':');
    if matches!(stripped, "Option" | "calcit.core/Option") && is_builtin_option_enum(def) {
      return Some("calcit.core/Option".to_owned());
    }
    if matches!(stripped, "Result" | "calcit.core/Result") && is_builtin_result_enum(def) {
      return Some("calcit.core/Result".to_owned());
    }
    if stripped.contains('/') {
      return Some(stripped.to_owned());
    }
  }
  if def.definition_ref().is_none() {
    if def.name().ref_str() == "Option" && is_builtin_option_enum(def) {
      return Some("calcit.core/Option".to_owned());
    }
    if def.name().ref_str() == "Result" && is_builtin_result_enum(def) {
      return Some("calcit.core/Result".to_owned());
    }
  }
  def.definition_ref().map(|r| r.to_string())
}

fn canonical_struct_def_ref(def: &CalcitStructDef, ty: &CalcitTypeAnnotation) -> Option<String> {
  if let Some(raw_ref) = def.definition_ref.as_deref()
    && raw_ref.contains('/')
  {
    return Some(raw_ref.to_owned());
  }
  if let CalcitTypeAnnotation::TypeRef(name, _) = ty {
    let stripped = name.trim_start_matches('\'').trim_start_matches(':');
    if stripped.contains('/') {
      return Some(stripped.to_owned());
    }
  }
  def.definition_ref.as_deref().map(str::to_owned)
}

pub(super) fn same_nominal_enum(
  a_def: Option<&Arc<CalcitEnumDef>>,
  a_ty: &Arc<CalcitTypeAnnotation>,
  b_def: Option<&Arc<CalcitEnumDef>>,
  b_ty: &Arc<CalcitTypeAnnotation>,
) -> bool {
  let resolved_a = a_def.cloned().or_else(|| a_ty.resolve_to_enum().map(Arc::new));
  let resolved_b = b_def.cloned().or_else(|| b_ty.resolve_to_enum().map(Arc::new));
  match (resolved_a, resolved_b) {
    (Some(ea), Some(eb)) => {
      if nominal_enum_cell_bytes(&ea) != nominal_enum_cell_bytes(&eb) || ea.variants().len() != eb.variants().len() {
        return false;
      }
      if !ea
        .variants()
        .iter()
        .zip(eb.variants().iter())
        .all(|(va, vb)| va.tag == vb.tag && va.arity() == vb.arity())
      {
        return false;
      }
      if Arc::ptr_eq(&ea, &eb) {
        return true;
      }
      match (canonical_enum_def_ref(&ea, a_ty), canonical_enum_def_ref(&eb, b_ty)) {
        (Some(ra), Some(rb)) => ra == rb,
        _ => false,
      }
    }
    _ => match (a_ty.as_ref(), b_ty.as_ref()) {
      (CalcitTypeAnnotation::TypeRef(na, args_a), CalcitTypeAnnotation::TypeRef(nb, args_b)) => {
        fn canon_enum_type_ref(raw: &str) -> Option<&str> {
          match raw.trim_start_matches('\'').trim_start_matches(':') {
            "Option" | "calcit.core/Option" => Some("calcit.core/Option"),
            "Result" | "calcit.core/Result" => Some("calcit.core/Result"),
            s if s.contains('/') => Some(s),
            _ => None,
          }
        }
        args_a.len() == args_b.len() && matches!((canon_enum_type_ref(na), canon_enum_type_ref(nb)), (Some(qa), Some(qb)) if qa == qb)
      }
      _ => false,
    },
  }
}

pub(super) fn same_nominal_struct(
  a_def: Option<&Arc<CalcitStructDef>>,
  a_ty: &Arc<CalcitTypeAnnotation>,
  b_def: Option<&Arc<CalcitStructDef>>,
  b_ty: &Arc<CalcitTypeAnnotation>,
) -> bool {
  let resolved_a = a_def.cloned().or_else(|| a_ty.resolve_to_struct().map(Arc::new));
  let resolved_b = b_def.cloned().or_else(|| b_ty.resolve_to_struct().map(Arc::new));
  match (resolved_a, resolved_b) {
    (Some(sa), Some(sb)) => {
      if nominal_struct_cell_bytes(&sa) != nominal_struct_cell_bytes(&sb) || sa.fields != sb.fields {
        return false;
      }
      if Arc::ptr_eq(&sa, &sb) {
        return true;
      }
      match (canonical_struct_def_ref(&sa, a_ty), canonical_struct_def_ref(&sb, b_ty)) {
        (Some(ra), Some(rb)) => ra == rb,
        _ => false,
      }
    }
    _ => false,
  }
}

pub(super) fn tail_can_reuse_candidate(expr: &TypedExpr, cand: &ReuseCandidate) -> bool {
  if cand.enum_def.is_some() {
    tail_constructs_same_enum(expr, &cand.local, cand.enum_def.as_ref(), &cand.ty)
  } else if cand.struct_def.is_some() {
    tail_constructs_same_struct(expr, &cand.local, cand.struct_def.as_ref(), &cand.ty)
  } else {
    false
  }
}

fn tail_constructs_same_enum(
  expr: &TypedExpr,
  cand_local: &PerceusLocal,
  cand_def: Option<&Arc<CalcitEnumDef>>,
  cand_ty: &Arc<CalcitTypeAnnotation>,
) -> bool {
  match &expr.kind {
    TypedExprKind::EnumConstruct { enum_def, payloads, .. } => {
      same_nominal_enum(cand_def, cand_ty, enum_def.as_ref(), &expr.ty) && !payloads.iter().any(|p| expr_consumes_local(p, cand_local))
    }
    TypedExprKind::Let { binding, init, body } => {
      PerceusLocal::from_param(binding) != *cand_local
        && !expr_consumes_local(init, cand_local)
        && body.split_last().is_some_and(|(tail, pre)| {
          !pre.iter().any(|e| expr_consumes_local(e, cand_local)) && tail_constructs_same_enum(tail, cand_local, cand_def, cand_ty)
        })
    }
    TypedExprKind::Do(items) => items.split_last().is_some_and(|(tail, pre)| {
      !pre.iter().any(|e| expr_consumes_local(e, cand_local)) && tail_constructs_same_enum(tail, cand_local, cand_def, cand_ty)
    }),
    TypedExprKind::If {
      then_branch, else_branch, ..
    } => {
      tail_constructs_same_enum(then_branch, cand_local, cand_def, cand_ty)
        || tail_constructs_same_enum(else_branch, cand_local, cand_def, cand_ty)
    }
    TypedExprKind::Match { arms, .. } => arms.iter().any(|arm| {
      !match_arm_shadows_local(&arm.pattern, cand_local) && tail_constructs_same_enum(&arm.body, cand_local, cand_def, cand_ty)
    }),
    _ => false,
  }
}

pub(super) fn tail_constructs_same_struct(
  expr: &TypedExpr,
  cand_local: &PerceusLocal,
  cand_def: Option<&Arc<CalcitStructDef>>,
  cand_ty: &Arc<CalcitTypeAnnotation>,
) -> bool {
  match &expr.kind {
    TypedExprKind::StructConstruct { struct_def, fields } => {
      same_nominal_struct(cand_def, cand_ty, struct_def.as_ref(), &expr.ty)
        && !fields.iter().any(|(_, v)| expr_consumes_local(v, cand_local))
    }
    TypedExprKind::Let { binding, init, body } => {
      PerceusLocal::from_param(binding) != *cand_local
        && !expr_consumes_local(init, cand_local)
        && body.split_last().is_some_and(|(tail, pre)| {
          !pre.iter().any(|e| expr_consumes_local(e, cand_local)) && tail_constructs_same_struct(tail, cand_local, cand_def, cand_ty)
        })
    }
    TypedExprKind::Do(items) => items.split_last().is_some_and(|(tail, pre)| {
      !pre.iter().any(|e| expr_consumes_local(e, cand_local)) && tail_constructs_same_struct(tail, cand_local, cand_def, cand_ty)
    }),
    TypedExprKind::If {
      then_branch, else_branch, ..
    } => {
      tail_constructs_same_struct(then_branch, cand_local, cand_def, cand_ty)
        || tail_constructs_same_struct(else_branch, cand_local, cand_def, cand_ty)
    }
    TypedExprKind::Match { arms, .. } => arms.iter().any(|arm| {
      !match_arm_shadows_local(&arm.pattern, cand_local) && tail_constructs_same_struct(&arm.body, cand_local, cand_def, cand_ty)
    }),
    TypedExprKind::EnumConstruct { payloads, .. } => payloads.split_last().is_some_and(|(tail, pre)| {
      !pre.iter().any(|p| expr_consumes_local(p, cand_local)) && tail_constructs_same_struct(tail, cand_local, cand_def, cand_ty)
    }),
    _ => false,
  }
}

fn is_direct_local(expr: &TypedExpr, target: &PerceusLocal) -> bool {
  matches!(&expr.kind, TypedExprKind::Local { sym, idx } if *idx == target.idx && *sym == target.sym)
}

fn expr_uses_local(expr: &TypedExpr, target: &PerceusLocal, ignore_borrows: bool) -> bool {
  match &expr.kind {
    TypedExprKind::Literal(_) | TypedExprKind::GlobalRef { .. } | TypedExprKind::TypeValue(_) | TypedExprKind::Opaque(_) => false,
    TypedExprKind::Local { sym, idx } => *idx == target.idx && *sym == target.sym,
    TypedExprKind::StructFieldGet { target: inner, .. } => {
      if ignore_borrows && is_direct_local(inner, target) {
        false
      } else {
        expr_uses_local(inner, target, ignore_borrows)
      }
    }
    TypedExprKind::Let { binding, init, body } => {
      expr_uses_local(init, target, ignore_borrows)
        || (PerceusLocal::from_param(binding) != *target && body.iter().any(|e| expr_uses_local(e, target, ignore_borrows)))
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      let scrut_uses = if ignore_borrows && is_direct_local(scrutinee, target) {
        false
      } else {
        expr_uses_local(scrutinee, target, ignore_borrows)
      };
      scrut_uses
        || arms
          .iter()
          .any(|arm| !match_arm_shadows_local(&arm.pattern, target) && expr_uses_local(&arm.body, target, ignore_borrows))
    }
    TypedExprKind::Lambda(f) => collect_free_locals_in_fn(f).into_iter().any(|(l, _)| l == *target),
    _ => !visit_non_binding_typed_expr_children(expr, &mut |c| !expr_uses_local(c, target, ignore_borrows)),
  }
}

/// Returns `true` if `expr` references `target` anywhere (respecting shadowing).
pub(super) fn expr_mentions_local(expr: &TypedExpr, target: &PerceusLocal) -> bool {
  expr_uses_local(expr, target, false)
}

/// Returns `true` if `expr` has a *consuming* (non-borrowing) use of `target`.
/// Read-only `StructFieldGet { target: Local(target), .. }` and `Match { scrutinee: Local(target), .. }`
/// are borrows and return `false`.
pub(super) fn expr_consumes_local(expr: &TypedExpr, target: &PerceusLocal) -> bool {
  expr_uses_local(expr, target, true)
}

/// Collect free locals referenced inside a `TypedFn` (excluding its own parameters
/// and inner `Let`/`Match` bindings) in deterministic order.
pub(super) fn collect_free_locals_in_fn(func: &TypedFn) -> Vec<(PerceusLocal, Arc<CalcitTypeAnnotation>)> {
  let mut bound: HashSet<PerceusLocal> = HashSet::new();
  for p in &func.params {
    bound.insert(PerceusLocal::from_param(p));
  }
  if let Some(rest) = &func.rest_param {
    bound.insert(PerceusLocal::from_param(rest));
  }
  let mut free: BTreeMap<PerceusLocal, Arc<CalcitTypeAnnotation>> = BTreeMap::new();
  for expr in &func.body {
    collect_free_locals_in_expr(expr, &bound, &mut free);
  }
  free.into_iter().collect()
}

fn collect_free_locals_in_expr(
  expr: &TypedExpr,
  bound: &HashSet<PerceusLocal>,
  free: &mut BTreeMap<PerceusLocal, Arc<CalcitTypeAnnotation>>,
) {
  match &expr.kind {
    TypedExprKind::Literal(_) | TypedExprKind::GlobalRef { .. } | TypedExprKind::TypeValue(_) | TypedExprKind::Opaque(_) => {}
    TypedExprKind::Local { sym, idx } => {
      let local = PerceusLocal::new(sym.clone(), *idx);
      if !bound.contains(&local) {
        free.entry(local).or_insert_with(|| expr.ty.clone());
      }
    }
    TypedExprKind::Let { binding, init, body } => {
      collect_free_locals_in_expr(init, bound, free);
      let mut inner_bound = bound.clone();
      inner_bound.insert(PerceusLocal::from_param(binding));
      for item in body {
        collect_free_locals_in_expr(item, &inner_bound, free);
      }
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      collect_free_locals_in_expr(scrutinee, bound, free);
      for arm in arms {
        let mut arm_bound = bound.clone();
        insert_match_arm_bindings(&arm.pattern, &mut arm_bound);
        collect_free_locals_in_expr(&arm.body, &arm_bound, free);
      }
    }
    TypedExprKind::Lambda(inner) => {
      for (local, ty) in collect_free_locals_in_fn(inner) {
        if !bound.contains(&local) {
          free.entry(local).or_insert(ty);
        }
      }
    }
    _ => for_each_non_binding_typed_expr_child(expr, |c| collect_free_locals_in_expr(c, bound, free)),
  }
}

pub(super) fn is_cow_collection_type(ty: &CalcitTypeAnnotation) -> bool {
  matches!(
    ty,
    CalcitTypeAnnotation::List(_)
      | CalcitTypeAnnotation::Map(_, _)
      | CalcitTypeAnnotation::Set(_)
      | CalcitTypeAnnotation::Buffer
      | CalcitTypeAnnotation::BufList(_)
  )
}

fn is_cow_mutating_proc(proc: CalcitProc) -> bool {
  matches!(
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
      | CalcitProc::NativeInclude
      | CalcitProc::NativeExclude
      | CalcitProc::NativeDifference
      | CalcitProc::NativeUnion
      | CalcitProc::NativeSetIntersection
  )
}

fn expr_yields_projected_cow(expr: &TypedExpr, struct_local: Option<&PerceusLocal>, cow_locals: &HashSet<PerceusLocal>) -> bool {
  match &expr.kind {
    TypedExprKind::Local { sym, idx } => cow_locals.contains(&PerceusLocal::new(sym.clone(), *idx)),
    TypedExprKind::StructFieldGet { target, .. } => {
      struct_local.is_some_and(|s| is_direct_local(target, s)) && is_cow_collection_type(&expr.ty)
    }
    TypedExprKind::CallProc { proc, args } if is_cow_mutating_proc(*proc) && !args.is_empty() => {
      expr_yields_projected_cow(&args[0], struct_local, cow_locals)
    }
    TypedExprKind::Let { binding, init, body } => {
      let mut inner_cow = cow_locals.clone();
      let bind_local = PerceusLocal::from_param(binding);
      inner_cow.remove(&bind_local);
      if let Some(s) = struct_local
        && matches!(&init.kind, TypedExprKind::StructFieldGet { target, .. } if is_direct_local(target, s))
        && (is_cow_collection_type(&binding.ty) || is_cow_collection_type(&init.ty))
      {
        inner_cow.insert(bind_local.clone());
      }
      let inner_struct = struct_local.filter(|s| **s != bind_local);
      body
        .last()
        .is_some_and(|tail| expr_yields_projected_cow(tail, inner_struct, &inner_cow))
    }
    _ => false,
  }
}

fn callee_param_mutates_cow(
  program: &TypedProgram,
  ns: &Arc<str>,
  def: &Arc<str>,
  param_idx: usize,
  visited: &mut HashSet<(Arc<str>, Arc<str>, usize)>,
) -> bool {
  let Some(module) = program.modules.get(ns) else {
    return false;
  };
  let Some(typed_def) = module.defs.get(def) else {
    return false;
  };
  let TypedDefKind::Function(tf) = &typed_def.kind else {
    return false;
  };
  if param_idx >= tf.params.len() || !visited.insert((ns.clone(), def.clone(), param_idx)) {
    return false;
  }
  let mut cow_locals = HashSet::new();
  cow_locals.insert(PerceusLocal::from_param(&tf.params[param_idx]));
  scan_block_for_cow_mutation(&tf.body, None, &mut cow_locals, Some((program, ns, def)), visited)
}

fn scan_block_for_cow_mutation(
  block: &[TypedExpr],
  mut struct_local: Option<&PerceusLocal>,
  cow_locals: &mut HashSet<PerceusLocal>,
  prog_ctx: Option<(&TypedProgram, &Arc<str>, &Arc<str>)>,
  visited: &mut HashSet<(Arc<str>, Arc<str>, usize)>,
) -> bool {
  for expr in block {
    if scan_expr_for_cow_mutation(expr, &mut struct_local, cow_locals, prog_ctx, visited) {
      return true;
    }
  }
  false
}

fn scan_expr_for_cow_mutation(
  expr: &TypedExpr,
  struct_local: &mut Option<&PerceusLocal>,
  cow_locals: &mut HashSet<PerceusLocal>,
  prog_ctx: Option<(&TypedProgram, &Arc<str>, &Arc<str>)>,
  visited: &mut HashSet<(Arc<str>, Arc<str>, usize)>,
) -> bool {
  match &expr.kind {
    TypedExprKind::Literal(_)
    | TypedExprKind::Local { .. }
    | TypedExprKind::GlobalRef { .. }
    | TypedExprKind::TypeValue(_)
    | TypedExprKind::Opaque(_) => false,

    TypedExprKind::CallProc { proc, args } => {
      if is_cow_mutating_proc(*proc) && !args.is_empty() && expr_yields_projected_cow(&args[0], *struct_local, cow_locals) {
        return true;
      }
      let mut s = *struct_local;
      let mut c = cow_locals.clone();
      args
        .iter()
        .any(|a| scan_expr_for_cow_mutation(a, &mut s, &mut c, prog_ctx, visited))
    }

    TypedExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } => {
      if let Some((program, _, _)) = prog_ctx {
        for (idx, arg) in args.iter().enumerate() {
          if expr_yields_projected_cow(arg, *struct_local, cow_locals)
            && callee_param_mutates_cow(program, callee_ns, callee_def, idx, visited)
          {
            return true;
          }
        }
      }
      let mut s = *struct_local;
      let mut c = cow_locals.clone();
      args
        .iter()
        .any(|a| scan_expr_for_cow_mutation(a, &mut s, &mut c, prog_ctx, visited))
    }

    TypedExprKind::Recur(args) => {
      if let Some((program, cur_ns, cur_def)) = prog_ctx {
        for (idx, arg) in args.iter().enumerate() {
          if expr_yields_projected_cow(arg, *struct_local, cow_locals)
            && callee_param_mutates_cow(program, cur_ns, cur_def, idx, visited)
          {
            return true;
          }
        }
      }
      let mut s = *struct_local;
      let mut c = cow_locals.clone();
      args
        .iter()
        .any(|a| scan_expr_for_cow_mutation(a, &mut s, &mut c, prog_ctx, visited))
    }

    TypedExprKind::Let { binding, init, body } => {
      let mut init_s = *struct_local;
      let mut init_c = cow_locals.clone();
      if scan_expr_for_cow_mutation(init, &mut init_s, &mut init_c, prog_ctx, visited) {
        return true;
      }
      let bind_local = PerceusLocal::from_param(binding);
      let mut body_c = cow_locals.clone();
      body_c.remove(&bind_local);
      if let Some(s) = *struct_local
        && matches!(&init.kind, TypedExprKind::StructFieldGet { target, .. } if is_direct_local(target, s))
        && (is_cow_collection_type(&binding.ty) || is_cow_collection_type(&init.ty))
      {
        body_c.insert(bind_local.clone());
      }
      let mut body_s = struct_local.filter(|s| **s != bind_local);
      scan_block_for_cow_mutation(body, body_s.take(), &mut body_c, prog_ctx, visited)
    }

    TypedExprKind::Match { scrutinee, arms, .. } => {
      let mut scrut_s = *struct_local;
      let mut scrut_c = cow_locals.clone();
      if scan_expr_for_cow_mutation(scrutinee, &mut scrut_s, &mut scrut_c, prog_ctx, visited) {
        return true;
      }
      for arm in arms {
        let mut arm_c = cow_locals.clone();
        let mut arm_bound = HashSet::new();
        insert_match_arm_bindings(&arm.pattern, &mut arm_bound);
        for b in &arm_bound {
          arm_c.remove(b);
        }
        let mut arm_s = struct_local.filter(|s| !arm_bound.contains(*s));
        if scan_expr_for_cow_mutation(&arm.body, &mut arm_s, &mut arm_c, prog_ctx, visited) {
          return true;
        }
      }
      false
    }

    TypedExprKind::Lambda(inner) => {
      let mut inner_c = cow_locals.clone();
      let mut inner_bound = HashSet::new();
      for p in &inner.params {
        inner_bound.insert(PerceusLocal::from_param(p));
      }
      if let Some(rp) = &inner.rest_param {
        inner_bound.insert(PerceusLocal::from_param(rp));
      }
      for b in &inner_bound {
        inner_c.remove(b);
      }
      let inner_s = struct_local.filter(|s| !inner_bound.contains(*s));
      scan_block_for_cow_mutation(&inner.body, inner_s, &mut inner_c, prog_ctx, visited)
    }

    _ => {
      let mut found = false;
      visit_non_binding_typed_expr_children(expr, &mut |child| {
        let mut s = *struct_local;
        let mut c = cow_locals.clone();
        if scan_expr_for_cow_mutation(child, &mut s, &mut c, prog_ctx, visited) {
          found = true;
          return false;
        }
        true
      });
      found
    }
  }
}

/// Returns `true` if `expr` directly mutates a COW collection projected from `cand_local`.
pub(super) fn expr_mutates_direct_cow_projection(expr: &TypedExpr, cand_local: &PerceusLocal) -> bool {
  let mut s = Some(cand_local);
  let mut cow_locals = HashSet::new();
  let mut visited = HashSet::new();
  scan_expr_for_cow_mutation(expr, &mut s, &mut cow_locals, None, &mut visited)
}

/// Returns `true` if a `Let` chain starting at `(binding = init; body)` projects a
/// copy-on-write collection (`List`/`Map`/`Set`/`Buffer`) from `cand_local` and mutates
/// it via a COW collection proc (such as `&map:assoc` / `&map:dissoc`), meaning keeping
/// `cand_local` alive for deferred `StructConstruct` cell reuse would forfeit `rc == 1`
/// in-place collection mutation.
pub(super) fn let_mutates_projected_cow_field(
  init: &TypedExpr,
  binding: &TypedParam,
  body: &[TypedExpr],
  cand_local: &PerceusLocal,
  outer_cow_locals: &HashSet<PerceusLocal>,
) -> bool {
  let mut init_s = Some(cand_local);
  let mut init_c = outer_cow_locals.clone();
  let mut visited = HashSet::new();
  if scan_expr_for_cow_mutation(init, &mut init_s, &mut init_c, None, &mut visited) {
    return true;
  }
  let bind_local = PerceusLocal::from_param(binding);
  let mut cow_locals = outer_cow_locals.clone();
  cow_locals.remove(&bind_local);
  if matches!(&init.kind, TypedExprKind::StructFieldGet { target, .. } if is_direct_local(target, cand_local))
    && (is_cow_collection_type(&binding.ty) || is_cow_collection_type(&init.ty))
  {
    cow_locals.insert(bind_local.clone());
  }
  let active_struct = (bind_local != *cand_local).then_some(cand_local);
  scan_block_for_cow_mutation(body, active_struct, &mut cow_locals, None, &mut visited)
}

/// Returns `true` if `typed_fn` projects a COW collection field from `struct_local`
/// and mutates it (directly, inside a `Lambda`, or via a `CallDirect` helper in `program`),
/// so borrowing `struct_local` as `@borrow` would force the caller to keep `struct_local`
/// alive with `rc >= 2` on its collection fields across the mutation.
pub(super) fn fn_mutates_projected_cow_field(
  typed_fn: &TypedFn,
  fn_key: &(Arc<str>, Arc<str>),
  struct_local: &PerceusLocal,
  program: &TypedProgram,
) -> bool {
  let mut cow_locals = HashSet::new();
  let mut visited = HashSet::new();
  scan_block_for_cow_mutation(
    &typed_fn.body,
    Some(struct_local),
    &mut cow_locals,
    Some((program, &fn_key.0, &fn_key.1)),
    &mut visited,
  )
}
