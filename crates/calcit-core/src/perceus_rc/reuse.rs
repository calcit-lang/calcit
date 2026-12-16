use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use crate::calcit::{CalcitEnumDef, CalcitStructDef, CalcitTypeAnnotation};
use crate::typed_ir::{TypedExpr, TypedExprKind, TypedFn, TypedMatchPattern};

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
