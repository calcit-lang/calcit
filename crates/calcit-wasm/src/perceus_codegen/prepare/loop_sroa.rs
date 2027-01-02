//! Pre-Perceus tail-recursive `loop` nominal struct accumulator scalarization (SROA).
//!
//! Unboxes concrete, monomorphic, all-scalar-field nominal `Struct` accumulators in
//! immediately-invoked tail-recursive `loop` lambdas into flat scalar parameters before
//! `loop_lift` and Perceus RC lowering. Eliminates per-iteration struct memory loads/stores,
//! reference-count checks, and heap allocations while unlocking native `I64S` fast-loop
//! specialization on modular struct-update loops.

use super::*;

const SROA_MAX_STRUCT_FIELDS: usize = 12;
const SROA_MAX_TOTAL_LOOP_PARAMS: usize = 20;

type LocalKey = (u16, Arc<str>);
type PureStructSpec = (Arc<CalcitStructDef>, Vec<(EdnTag, TypedExpr)>);
type PureStructEnv = HashMap<LocalKey, PureStructSpec>;

pub(super) fn scalarize_loop_struct_accumulators_in_program(program: &mut TypedProgram) {
  for module in program.modules.values_mut() {
    for def in module.defs.values_mut() {
      let mut synth_idx = calcit_core::typed_ir::FreshLocalAlloc::for_def(def);
      let mut pure_structs = PureStructEnv::new();
      match &mut def.kind {
        TypedDefKind::Function(tf) => {
          for e in &mut tf.body {
            scalarize_loops_in_expr(e, &mut pure_structs, &mut synth_idx);
          }
        }
        TypedDefKind::GlobalRef { init, .. } => {
          scalarize_loops_in_expr(init, &mut pure_structs, &mut synth_idx);
        }
        TypedDefKind::Const(init) => {
          scalarize_loops_in_expr(init, &mut pure_structs, &mut synth_idx);
        }
        TypedDefKind::ImplDef(impl_def) => {
          for (_, m_expr) in &mut impl_def.methods {
            scalarize_loops_in_expr(m_expr, &mut pure_structs, &mut synth_idx);
          }
        }
        _ => {}
      }
    }
  }
}

fn ty_blocks_sroa(ty: &CalcitTypeAnnotation) -> bool {
  ty.contains_type_var()
    || matches!(
      ty,
      CalcitTypeAnnotation::TypeSlot(_) | CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::Never
    )
    || ty_has_poly_or_any_enum(ty)
}

fn resolve_monomorphic_scalar_struct(ty: &CalcitTypeAnnotation) -> Option<Arc<CalcitStructDef>> {
  let s = ty.resolve_to_struct()?;
  if !s.generics.is_empty()
    || s.fields.is_empty()
    || s.fields.len() > SROA_MAX_STRUCT_FIELDS
    || s.fields.len() != s.field_types.len()
    || ty_blocks_sroa(ty)
  {
    return None;
  }
  for ft in s.field_types.iter() {
    let exp = unwrap_schema_alias(ft.as_ref());
    let eff = exp.as_deref().unwrap_or_else(|| ft.as_ref());
    if ty_blocks_sroa(eff) || !classify_ownership(eff).is_scalar() {
      return None;
    }
  }
  Some(Arc::new(s))
}

fn same_sroa_struct(expected: &CalcitStructDef, actual_def: Option<&Arc<CalcitStructDef>>, actual_ty: &CalcitTypeAnnotation) -> bool {
  let resolved = actual_def.map(|d| d.as_ref().clone()).or_else(|| actual_ty.resolve_to_struct());
  let Some(actual) = resolved else {
    return false;
  };
  if expected.fields != actual.fields || expected.name != actual.name {
    return false;
  }
  match (&expected.definition_ref, &actual.definition_ref) {
    (Some(a), Some(b)) => a == b,
    _ => true,
  }
}

fn is_scalar_lit(expr: &TypedExpr) -> bool {
  matches!(
    &expr.kind,
    TypedExprKind::Literal(
      TypedLiteral::Number(_) | TypedLiteral::Bool(_) | TypedLiteral::Tag(_) | TypedLiteral::Unit | TypedLiteral::Nil
    )
  )
}

fn extract_pure_literal_struct(expr: &TypedExpr) -> Option<PureStructSpec> {
  let TypedExprKind::StructConstruct { struct_def, fields } = &expr.kind else {
    return None;
  };
  let s_def =
    resolve_monomorphic_scalar_struct(expr.ty.as_ref()).or_else(|| struct_def.as_ref().filter(|s| s.generics.is_empty()).cloned())?;
  if !same_sroa_struct(&s_def, struct_def.as_ref(), expr.ty.as_ref())
    || fields.len() != s_def.fields.len()
    || !fields.iter().all(|(_, v)| is_scalar_lit(v))
    || !s_def.fields.iter().all(|ef| fields.iter().filter(|(t, _)| t == ef).count() == 1)
  {
    return None;
  }
  Some((s_def, fields.clone()))
}

fn has_direct_recur(expr: &TypedExpr) -> bool {
  match &expr.kind {
    TypedExprKind::Recur(_) => true,
    TypedExprKind::Lambda(_)
    | TypedExprKind::Literal(_)
    | TypedExprKind::Local { .. }
    | TypedExprKind::GlobalRef { .. }
    | TypedExprKind::TypeValue(_)
    | TypedExprKind::Opaque(_)
    | TypedExprKind::JsHostBoundary(_) => false,
    TypedExprKind::Let { init, body, .. } => has_direct_recur(init) || body.iter().any(has_direct_recur),
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => has_direct_recur(cond) || has_direct_recur(then_branch) || has_direct_recur(else_branch),
    TypedExprKind::Do(xs)
    | TypedExprKind::CallProc { args: xs, .. }
    | TypedExprKind::CallDirect { args: xs, .. }
    | TypedExprKind::ListLiteral { elements: xs, .. }
    | TypedExprKind::SetLiteral { elements: xs, .. }
    | TypedExprKind::TupleLiteral { elements: xs }
    | TypedExprKind::EnumConstruct { payloads: xs, .. } => xs.iter().any(has_direct_recur),
    TypedExprKind::CallDynamic { callee, args } => has_direct_recur(callee) || args.iter().any(has_direct_recur),
    TypedExprKind::CallMethod { receiver, args, .. } => has_direct_recur(receiver) || args.iter().any(has_direct_recur),
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => has_direct_recur(trait_ref) || has_direct_recur(receiver) || args.iter().any(has_direct_recur),
    TypedExprKind::StructConstruct { fields, .. } => fields.iter().any(|(_, v)| has_direct_recur(v)),
    TypedExprKind::StructFieldGet { target, .. }
    | TypedExprKind::TupleNth { tuple: target, .. }
    | TypedExprKind::DynBox { value: target, .. }
    | TypedExprKind::AnyBox { value: target, .. }
    | TypedExprKind::AnyDowncast { boxed: target, .. } => has_direct_recur(target),
    TypedExprKind::StructFieldUpdate { target, updates } => {
      has_direct_recur(target) || updates.iter().any(|u| has_direct_recur(&u.value))
    }
    TypedExprKind::MapLiteral { entries, .. } => entries.iter().any(|(k, v)| has_direct_recur(k) || has_direct_recur(v)),
    TypedExprKind::Match { scrutinee, arms, .. } => has_direct_recur(scrutinee) || arms.iter().any(|a| has_direct_recur(&a.body)),
    TypedExprKind::ResetRef { target, value } => has_direct_recur(target) || has_direct_recur(value),
  }
}

fn expr_mentions_local_any(expr: &TypedExpr, target: &LocalKey) -> bool {
  match &expr.kind {
    TypedExprKind::Local { sym, idx } => *idx == target.0 && *sym == target.1,
    TypedExprKind::Literal(_) | TypedExprKind::GlobalRef { .. } | TypedExprKind::TypeValue(_) | TypedExprKind::Opaque(_) => false,
    TypedExprKind::Let { binding, init, body } => {
      (binding.idx == target.0 && binding.sym == target.1)
        || expr_mentions_local_any(init, target)
        || body.iter().any(|e| expr_mentions_local_any(e, target))
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      expr_mentions_local_any(cond, target)
        || expr_mentions_local_any(then_branch, target)
        || expr_mentions_local_any(else_branch, target)
    }
    TypedExprKind::Do(xs)
    | TypedExprKind::Recur(xs)
    | TypedExprKind::CallProc { args: xs, .. }
    | TypedExprKind::CallDirect { args: xs, .. }
    | TypedExprKind::ListLiteral { elements: xs, .. }
    | TypedExprKind::SetLiteral { elements: xs, .. }
    | TypedExprKind::TupleLiteral { elements: xs }
    | TypedExprKind::EnumConstruct { payloads: xs, .. } => xs.iter().any(|x| expr_mentions_local_any(x, target)),
    TypedExprKind::CallDynamic { callee, args } => {
      expr_mentions_local_any(callee, target) || args.iter().any(|a| expr_mentions_local_any(a, target))
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      expr_mentions_local_any(receiver, target) || args.iter().any(|a| expr_mentions_local_any(a, target))
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      expr_mentions_local_any(trait_ref, target)
        || expr_mentions_local_any(receiver, target)
        || args.iter().any(|a| expr_mentions_local_any(a, target))
    }
    TypedExprKind::StructConstruct { fields, .. } => fields.iter().any(|(_, v)| expr_mentions_local_any(v, target)),
    TypedExprKind::StructFieldGet { target: inner, .. }
    | TypedExprKind::TupleNth { tuple: inner, .. }
    | TypedExprKind::DynBox { value: inner, .. }
    | TypedExprKind::AnyBox { value: inner, .. }
    | TypedExprKind::AnyDowncast { boxed: inner, .. } => expr_mentions_local_any(inner, target),
    TypedExprKind::StructFieldUpdate { target: inner, updates } => {
      expr_mentions_local_any(inner, target) || updates.iter().any(|u| expr_mentions_local_any(&u.value, target))
    }
    TypedExprKind::MapLiteral { entries, .. } => entries
      .iter()
      .any(|(k, v)| expr_mentions_local_any(k, target) || expr_mentions_local_any(v, target)),
    TypedExprKind::Match { scrutinee, arms, .. } => {
      expr_mentions_local_any(scrutinee, target)
        || arms.iter().any(|arm| {
          let binds = match &arm.pattern {
            TypedMatchPattern::Variant { bindings, .. } => bindings.iter().any(|b| b.idx == target.0 && b.sym == target.1),
            TypedMatchPattern::Wildcard => false,
          };
          binds || expr_mentions_local_any(&arm.body, target)
        })
    }
    TypedExprKind::Lambda(func) => {
      func.params.iter().any(|p| p.idx == target.0 && p.sym == target.1)
        || func.rest_param.as_ref().is_some_and(|rp| rp.idx == target.0 && rp.sym == target.1)
        || func.body.iter().any(|e| expr_mentions_local_any(e, target))
    }
    TypedExprKind::ResetRef { target: inner, value } => {
      expr_mentions_local_any(inner, target) || expr_mentions_local_any(value, target)
    }
    TypedExprKind::JsHostBoundary(op) => {
      let mut found = false;
      op.for_each_child(|c| {
        if expr_mentions_local_any(c, target) {
          found = true;
        }
      });
      found
    }
  }
}

fn is_target_local(expr: &TypedExpr, target: &LocalKey) -> bool {
  matches!(&expr.kind, TypedExprKind::Local { sym, idx } if *idx == target.0 && *sym == target.1)
}

fn check_field_only_uses(expr: &TypedExpr, target: &LocalKey, struct_def: &CalcitStructDef) -> bool {
  match &expr.kind {
    TypedExprKind::Local { sym, idx } => !(*idx == target.0 && *sym == target.1),
    TypedExprKind::StructFieldGet { target: inner, field, .. } if is_target_local(inner, target) => struct_def.fields.contains(field),
    TypedExprKind::Lambda(_) | TypedExprKind::Recur(_) | TypedExprKind::JsHostBoundary(_) | TypedExprKind::Opaque(_) => {
      !expr_mentions_local_any(expr, target)
    }
    TypedExprKind::Let { binding, init, body } => {
      !(binding.idx == target.0 && binding.sym == target.1)
        && check_field_only_uses(init, target, struct_def)
        && body.iter().all(|e| check_field_only_uses(e, target, struct_def))
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      check_field_only_uses(cond, target, struct_def)
        && check_field_only_uses(then_branch, target, struct_def)
        && check_field_only_uses(else_branch, target, struct_def)
    }
    TypedExprKind::Do(xs)
    | TypedExprKind::CallProc { args: xs, .. }
    | TypedExprKind::CallDirect { args: xs, .. }
    | TypedExprKind::ListLiteral { elements: xs, .. }
    | TypedExprKind::SetLiteral { elements: xs, .. }
    | TypedExprKind::TupleLiteral { elements: xs }
    | TypedExprKind::EnumConstruct { payloads: xs, .. } => xs.iter().all(|x| check_field_only_uses(x, target, struct_def)),
    TypedExprKind::CallDynamic { callee, args } => {
      check_field_only_uses(callee, target, struct_def) && args.iter().all(|a| check_field_only_uses(a, target, struct_def))
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      check_field_only_uses(receiver, target, struct_def) && args.iter().all(|a| check_field_only_uses(a, target, struct_def))
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      check_field_only_uses(trait_ref, target, struct_def)
        && check_field_only_uses(receiver, target, struct_def)
        && args.iter().all(|a| check_field_only_uses(a, target, struct_def))
    }
    TypedExprKind::StructConstruct { fields, .. } => fields.iter().all(|(_, v)| check_field_only_uses(v, target, struct_def)),
    TypedExprKind::StructFieldGet { target: inner, .. }
    | TypedExprKind::TupleNth { tuple: inner, .. }
    | TypedExprKind::DynBox { value: inner, .. }
    | TypedExprKind::AnyBox { value: inner, .. }
    | TypedExprKind::AnyDowncast { boxed: inner, .. } => check_field_only_uses(inner, target, struct_def),
    TypedExprKind::StructFieldUpdate { target: inner, updates } => {
      check_field_only_uses(inner, target, struct_def) && updates.iter().all(|u| check_field_only_uses(&u.value, target, struct_def))
    }
    TypedExprKind::MapLiteral { entries, .. } => entries
      .iter()
      .all(|(k, v)| check_field_only_uses(k, target, struct_def) && check_field_only_uses(v, target, struct_def)),
    TypedExprKind::Match { scrutinee, arms, .. } => {
      check_field_only_uses(scrutinee, target, struct_def)
        && arms.iter().all(|arm| {
          let rebinds = match &arm.pattern {
            TypedMatchPattern::Variant { bindings, .. } => bindings.iter().any(|b| b.idx == target.0 && b.sym == target.1),
            TypedMatchPattern::Wildcard => false,
          };
          !rebinds && check_field_only_uses(&arm.body, target, struct_def)
        })
    }
    TypedExprKind::ResetRef { target: inner, value } => {
      check_field_only_uses(inner, target, struct_def) && check_field_only_uses(value, target, struct_def)
    }
    TypedExprKind::Literal(_) | TypedExprKind::GlobalRef { .. } | TypedExprKind::TypeValue(_) => true,
  }
}

fn can_unpack_struct_recur_arg(expr: &TypedExpr, target: &LocalKey, struct_def: &CalcitStructDef) -> bool {
  if has_direct_recur(expr) {
    return false;
  }
  match &expr.kind {
    TypedExprKind::Local { sym, idx } => *idx == target.0 && *sym == target.1,
    TypedExprKind::StructConstruct { struct_def: s_def, fields } => {
      same_sroa_struct(struct_def, s_def.as_ref(), expr.ty.as_ref())
        && fields.len() == struct_def.fields.len()
        && struct_def
          .fields
          .iter()
          .all(|ef| fields.iter().filter(|(t, _)| t == ef).count() == 1)
        && fields.iter().all(|(_, v)| check_field_only_uses(v, target, struct_def))
    }
    TypedExprKind::StructFieldUpdate {
      target: upd_target,
      updates,
    } => {
      is_target_local(upd_target, target)
        && updates
          .iter()
          .all(|u| struct_def.fields.contains(&u.field) && check_field_only_uses(&u.value, target, struct_def))
    }
    TypedExprKind::Let { binding, init, body } => {
      !(binding.idx == target.0 && binding.sym == target.1)
        && check_field_only_uses(init, target, struct_def)
        && body.split_last().is_some_and(|(tail, pre)| {
          pre.iter().all(|e| check_field_only_uses(e, target, struct_def)) && can_unpack_struct_recur_arg(tail, target, struct_def)
        })
    }
    TypedExprKind::Do(items) => items.split_last().is_some_and(|(tail, pre)| {
      pre.iter().all(|e| check_field_only_uses(e, target, struct_def)) && can_unpack_struct_recur_arg(tail, target, struct_def)
    }),
    _ => false,
  }
}

fn check_loop_expr_sroa(expr: &TypedExpr, target: &LocalKey, param_k: usize, arity: usize, struct_def: &CalcitStructDef) -> bool {
  if !has_direct_recur(expr) {
    return check_exit_expr_sroa(expr, target, struct_def);
  }
  match &expr.kind {
    TypedExprKind::Recur(args) => {
      args.len() == arity
        && args.iter().enumerate().all(|(i, a)| {
          if i == param_k {
            can_unpack_struct_recur_arg(a, target, struct_def)
          } else {
            check_field_only_uses(a, target, struct_def)
          }
        })
    }
    TypedExprKind::Let { binding, init, body } => {
      !(binding.idx == target.0 && binding.sym == target.1)
        && !has_direct_recur(init)
        && check_field_only_uses(init, target, struct_def)
        && body.split_last().is_some_and(|(tail, pre)| {
          pre
            .iter()
            .all(|e| !has_direct_recur(e) && check_field_only_uses(e, target, struct_def))
            && check_loop_expr_sroa(tail, target, param_k, arity, struct_def)
        })
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      !has_direct_recur(cond)
        && check_field_only_uses(cond, target, struct_def)
        && check_loop_expr_sroa(then_branch, target, param_k, arity, struct_def)
        && check_loop_expr_sroa(else_branch, target, param_k, arity, struct_def)
    }
    TypedExprKind::Do(items) => items.split_last().is_some_and(|(tail, pre)| {
      pre
        .iter()
        .all(|e| !has_direct_recur(e) && check_field_only_uses(e, target, struct_def))
        && check_loop_expr_sroa(tail, target, param_k, arity, struct_def)
    }),
    TypedExprKind::Match { scrutinee, arms, .. } => {
      !has_direct_recur(scrutinee)
        && check_field_only_uses(scrutinee, target, struct_def)
        && arms.iter().all(|arm| {
          let rebinds = match &arm.pattern {
            TypedMatchPattern::Variant { bindings, .. } => bindings.iter().any(|b| b.idx == target.0 && b.sym == target.1),
            TypedMatchPattern::Wildcard => false,
          };
          !rebinds && check_loop_expr_sroa(&arm.body, target, param_k, arity, struct_def)
        })
    }
    _ => false,
  }
}

fn check_exit_expr_sroa(expr: &TypedExpr, target: &LocalKey, struct_def: &CalcitStructDef) -> bool {
  match &expr.kind {
    TypedExprKind::Local { .. } => true,
    TypedExprKind::StructFieldGet { target: inner, field, .. } if is_target_local(inner, target) => struct_def.fields.contains(field),
    TypedExprKind::Lambda(_) | TypedExprKind::JsHostBoundary(_) | TypedExprKind::Opaque(_) => !expr_mentions_local_any(expr, target),
    TypedExprKind::Let { binding, init, body } => {
      !(binding.idx == target.0 && binding.sym == target.1)
        && check_exit_expr_sroa(init, target, struct_def)
        && body.iter().all(|e| check_exit_expr_sroa(e, target, struct_def))
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      check_exit_expr_sroa(cond, target, struct_def)
        && check_exit_expr_sroa(then_branch, target, struct_def)
        && check_exit_expr_sroa(else_branch, target, struct_def)
    }
    TypedExprKind::Do(xs)
    | TypedExprKind::CallProc { args: xs, .. }
    | TypedExprKind::CallDirect { args: xs, .. }
    | TypedExprKind::ListLiteral { elements: xs, .. }
    | TypedExprKind::SetLiteral { elements: xs, .. }
    | TypedExprKind::TupleLiteral { elements: xs }
    | TypedExprKind::EnumConstruct { payloads: xs, .. } => xs.iter().all(|x| check_exit_expr_sroa(x, target, struct_def)),
    TypedExprKind::CallDynamic { callee, args } => {
      check_exit_expr_sroa(callee, target, struct_def) && args.iter().all(|a| check_exit_expr_sroa(a, target, struct_def))
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      check_exit_expr_sroa(receiver, target, struct_def) && args.iter().all(|a| check_exit_expr_sroa(a, target, struct_def))
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      check_exit_expr_sroa(trait_ref, target, struct_def)
        && check_exit_expr_sroa(receiver, target, struct_def)
        && args.iter().all(|a| check_exit_expr_sroa(a, target, struct_def))
    }
    TypedExprKind::StructConstruct { fields, .. } => fields.iter().all(|(_, v)| check_exit_expr_sroa(v, target, struct_def)),
    TypedExprKind::StructFieldGet { target: inner, .. }
    | TypedExprKind::TupleNth { tuple: inner, .. }
    | TypedExprKind::DynBox { value: inner, .. }
    | TypedExprKind::AnyBox { value: inner, .. }
    | TypedExprKind::AnyDowncast { boxed: inner, .. } => check_exit_expr_sroa(inner, target, struct_def),
    TypedExprKind::StructFieldUpdate { target: inner, updates } => {
      check_exit_expr_sroa(inner, target, struct_def) && updates.iter().all(|u| check_exit_expr_sroa(&u.value, target, struct_def))
    }
    TypedExprKind::MapLiteral { entries, .. } => entries
      .iter()
      .all(|(k, v)| check_exit_expr_sroa(k, target, struct_def) && check_exit_expr_sroa(v, target, struct_def)),
    TypedExprKind::Match { scrutinee, arms, .. } => {
      check_exit_expr_sroa(scrutinee, target, struct_def)
        && arms.iter().all(|arm| {
          let rebinds = match &arm.pattern {
            TypedMatchPattern::Variant { bindings, .. } => bindings.iter().any(|b| b.idx == target.0 && b.sym == target.1),
            TypedMatchPattern::Wildcard => false,
          };
          !rebinds && check_exit_expr_sroa(&arm.body, target, struct_def)
        })
    }
    TypedExprKind::ResetRef { target: inner, value } => {
      check_exit_expr_sroa(inner, target, struct_def) && check_exit_expr_sroa(value, target, struct_def)
    }
    TypedExprKind::Literal(_) | TypedExprKind::GlobalRef { .. } | TypedExprKind::TypeValue(_) => true,
    TypedExprKind::Recur(_) => false,
  }
}

fn alloc_sroa_param(prefix: &str, ty: Arc<CalcitTypeAnnotation>, synth_idx: &mut calcit_core::typed_ir::FreshLocalAlloc) -> TypedParam {
  let idx = synth_idx.alloc().expect("pre-checked SROA fresh local slot capacity");
  TypedParam {
    sym: Arc::from(format!("__sroa{idx}_{prefix}")),
    idx,
    ty,
  }
}

fn make_local_expr(param: &TypedParam) -> TypedExpr {
  TypedExpr {
    ty: param.ty.clone(),
    kind: TypedExprKind::Local {
      sym: param.sym.clone(),
      idx: param.idx,
    },
    location: None,
  }
}

enum HoistedStep {
  Let(TypedParam, TypedExpr),
  Effect(TypedExpr),
}

fn rename_local_in_expr(expr: &mut TypedExpr, from: &LocalKey, to: &LocalKey) {
  match &mut expr.kind {
    TypedExprKind::Local { sym, idx } => {
      if *idx == from.0 && *sym == from.1 {
        *idx = to.0;
        *sym = to.1.clone();
      }
    }
    TypedExprKind::Let { binding, init, body } => {
      rename_local_in_expr(init, from, to);
      if !(binding.idx == from.0 && binding.sym == from.1) {
        for e in body {
          rename_local_in_expr(e, from, to);
        }
      }
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      rename_local_in_expr(cond, from, to);
      rename_local_in_expr(then_branch, from, to);
      rename_local_in_expr(else_branch, from, to);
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
        rename_local_in_expr(x, from, to);
      }
    }
    TypedExprKind::CallDynamic { callee, args } => {
      rename_local_in_expr(callee, from, to);
      for a in args {
        rename_local_in_expr(a, from, to);
      }
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      rename_local_in_expr(receiver, from, to);
      for a in args {
        rename_local_in_expr(a, from, to);
      }
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      rename_local_in_expr(trait_ref, from, to);
      rename_local_in_expr(receiver, from, to);
      for a in args {
        rename_local_in_expr(a, from, to);
      }
    }
    TypedExprKind::StructConstruct { fields, .. } => {
      for (_, v) in fields {
        rename_local_in_expr(v, from, to);
      }
    }
    TypedExprKind::StructFieldGet { target, .. }
    | TypedExprKind::TupleNth { tuple: target, .. }
    | TypedExprKind::DynBox { value: target, .. }
    | TypedExprKind::AnyBox { value: target, .. }
    | TypedExprKind::AnyDowncast { boxed: target, .. } => rename_local_in_expr(target, from, to),
    TypedExprKind::StructFieldUpdate { target, updates } => {
      rename_local_in_expr(target, from, to);
      for u in updates {
        rename_local_in_expr(&mut u.value, from, to);
      }
    }
    TypedExprKind::MapLiteral { entries, .. } => {
      for (k, v) in entries {
        rename_local_in_expr(k, from, to);
        rename_local_in_expr(v, from, to);
      }
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      rename_local_in_expr(scrutinee, from, to);
      for arm in arms {
        let shadowed = match &arm.pattern {
          TypedMatchPattern::Variant { bindings, .. } => bindings.iter().any(|b| b.idx == from.0 && b.sym == from.1),
          TypedMatchPattern::Wildcard => false,
        };
        if !shadowed {
          rename_local_in_expr(&mut arm.body, from, to);
        }
      }
    }
    TypedExprKind::ResetRef { target, value } => {
      rename_local_in_expr(target, from, to);
      rename_local_in_expr(value, from, to);
    }
    TypedExprKind::Lambda(_)
    | TypedExprKind::Literal(_)
    | TypedExprKind::GlobalRef { .. }
    | TypedExprKind::TypeValue(_)
    | TypedExprKind::Opaque(_)
    | TypedExprKind::JsHostBoundary(_) => {}
  }
}

struct SroaRewriteCtx<'a> {
  target: &'a LocalKey,
  param_k: usize,
  struct_def: &'a Arc<CalcitStructDef>,
  struct_ty: &'a Arc<CalcitTypeAnnotation>,
  field_params: &'a [TypedParam],
  synth_idx: &'a mut calcit_core::typed_ir::FreshLocalAlloc,
}

impl SroaRewriteCtx<'_> {
  fn lookup_field_param(&self, tag: &EdnTag) -> Option<&TypedParam> {
    let pos = self.struct_def.fields.iter().position(|f| f == tag)?;
    self.field_params.get(pos)
  }

  fn rewrite_non_recur_expr(&mut self, expr: &mut TypedExpr) {
    if let TypedExprKind::StructFieldGet { target: inner, field, .. } = &expr.kind
      && is_target_local(inner, self.target)
      && let Some(fp) = self.lookup_field_param(field)
    {
      let mut rep = make_local_expr(fp);
      rep.ty = merge_type_evidence(&expr.ty, &rep.ty);
      rep.location.clone_from(&expr.location);
      *expr = rep;
      return;
    }

    if is_target_local(expr, self.target) {
      let fields: Vec<(EdnTag, TypedExpr)> = self
        .struct_def
        .fields
        .iter()
        .zip(self.field_params.iter())
        .map(|(tag, fp)| (tag.clone(), make_local_expr(fp)))
        .collect();
      expr.ty = merge_type_evidence(&expr.ty, self.struct_ty);
      expr.kind = TypedExprKind::StructConstruct {
        struct_def: Some(self.struct_def.clone()),
        fields,
      };
      return;
    }

    match &mut expr.kind {
      TypedExprKind::Let { init, body, .. } => {
        self.rewrite_non_recur_expr(init);
        for e in body {
          self.rewrite_non_recur_expr(e);
        }
      }
      TypedExprKind::If {
        cond,
        then_branch,
        else_branch,
      } => {
        self.rewrite_non_recur_expr(cond);
        self.rewrite_non_recur_expr(then_branch);
        self.rewrite_non_recur_expr(else_branch);
      }
      TypedExprKind::Do(xs)
      | TypedExprKind::CallProc { args: xs, .. }
      | TypedExprKind::CallDirect { args: xs, .. }
      | TypedExprKind::ListLiteral { elements: xs, .. }
      | TypedExprKind::SetLiteral { elements: xs, .. }
      | TypedExprKind::TupleLiteral { elements: xs }
      | TypedExprKind::EnumConstruct { payloads: xs, .. } => {
        for x in xs {
          self.rewrite_non_recur_expr(x);
        }
      }
      TypedExprKind::CallDynamic { callee, args } => {
        self.rewrite_non_recur_expr(callee);
        for a in args {
          self.rewrite_non_recur_expr(a);
        }
      }
      TypedExprKind::CallMethod { receiver, args, .. } => {
        self.rewrite_non_recur_expr(receiver);
        for a in args {
          self.rewrite_non_recur_expr(a);
        }
      }
      TypedExprKind::TraitCall {
        trait_ref, receiver, args, ..
      } => {
        self.rewrite_non_recur_expr(trait_ref);
        self.rewrite_non_recur_expr(receiver);
        for a in args {
          self.rewrite_non_recur_expr(a);
        }
      }
      TypedExprKind::StructConstruct { fields, .. } => {
        for (_, v) in fields {
          self.rewrite_non_recur_expr(v);
        }
      }
      TypedExprKind::StructFieldGet { target, .. }
      | TypedExprKind::TupleNth { tuple: target, .. }
      | TypedExprKind::DynBox { value: target, .. }
      | TypedExprKind::AnyBox { value: target, .. }
      | TypedExprKind::AnyDowncast { boxed: target, .. } => self.rewrite_non_recur_expr(target),
      TypedExprKind::StructFieldUpdate { target, updates } => {
        self.rewrite_non_recur_expr(target);
        for u in updates {
          self.rewrite_non_recur_expr(&mut u.value);
        }
      }
      TypedExprKind::MapLiteral { entries, .. } => {
        for (k, v) in entries {
          self.rewrite_non_recur_expr(k);
          self.rewrite_non_recur_expr(v);
        }
      }
      TypedExprKind::Match { scrutinee, arms, .. } => {
        self.rewrite_non_recur_expr(scrutinee);
        for arm in arms {
          self.rewrite_non_recur_expr(&mut arm.body);
        }
      }
      TypedExprKind::ResetRef { target, value } => {
        self.rewrite_non_recur_expr(target);
        self.rewrite_non_recur_expr(value);
      }
      TypedExprKind::Literal(_)
      | TypedExprKind::Local { .. }
      | TypedExprKind::GlobalRef { .. }
      | TypedExprKind::TypeValue(_)
      | TypedExprKind::Lambda(_)
      | TypedExprKind::Opaque(_)
      | TypedExprKind::JsHostBoundary(_)
      | TypedExprKind::Recur(_) => {}
    }
  }

  fn unpack_recur_producer(&mut self, expr: TypedExpr, steps: &mut Vec<HoistedStep>) -> Vec<TypedExpr> {
    match expr.kind {
      TypedExprKind::Local { .. } => self.field_params.iter().map(make_local_expr).collect(),
      TypedExprKind::StructConstruct { fields, .. } => {
        let mut by_tag: HashMap<EdnTag, TypedExpr> = HashMap::with_capacity(fields.len());
        for (tag, mut val) in fields {
          self.rewrite_non_recur_expr(&mut val);
          let atomic = if matches!(val.kind, TypedExprKind::Local { .. }) || is_scalar_lit(&val) {
            val
          } else {
            let tmp = alloc_sroa_param(tag.ref_str(), val.ty.clone(), self.synth_idx);
            let loc = make_local_expr(&tmp);
            steps.push(HoistedStep::Let(tmp, val));
            loc
          };
          by_tag.insert(tag, atomic);
        }
        self
          .struct_def
          .fields
          .iter()
          .map(|f| by_tag.remove(f).expect("checked complete struct fields"))
          .collect()
      }
      TypedExprKind::StructFieldUpdate { updates, .. } => {
        let mut by_tag: HashMap<EdnTag, TypedExpr> = HashMap::with_capacity(updates.len());
        for mut upd in updates {
          self.rewrite_non_recur_expr(&mut upd.value);
          let atomic = if matches!(upd.value.kind, TypedExprKind::Local { .. }) || is_scalar_lit(&upd.value) {
            upd.value
          } else {
            let tmp = alloc_sroa_param(upd.field.ref_str(), upd.value.ty.clone(), self.synth_idx);
            let loc = make_local_expr(&tmp);
            steps.push(HoistedStep::Let(tmp, upd.value));
            loc
          };
          by_tag.insert(upd.field, atomic);
        }
        self
          .struct_def
          .fields
          .iter()
          .zip(self.field_params.iter())
          .map(|(f, fp)| by_tag.remove(f).unwrap_or_else(|| make_local_expr(fp)))
          .collect()
      }
      TypedExprKind::Let {
        binding,
        mut init,
        mut body,
      } => {
        self.rewrite_non_recur_expr(&mut init);
        let fresh_b = alloc_sroa_param(&binding.sym, binding.ty.clone(), self.synth_idx);
        let old_k = (binding.idx, binding.sym);
        let new_k = (fresh_b.idx, fresh_b.sym.clone());
        for e in &mut body {
          rename_local_in_expr(e, &old_k, &new_k);
        }
        steps.push(HoistedStep::Let(fresh_b, *init));
        let tail = body.pop().expect("checked non-empty let body");
        for mut pre in body {
          self.rewrite_non_recur_expr(&mut pre);
          steps.push(HoistedStep::Effect(pre));
        }
        self.unpack_recur_producer(tail, steps)
      }
      TypedExprKind::Do(mut items) => {
        let tail = items.pop().expect("checked non-empty do");
        for mut pre in items {
          self.rewrite_non_recur_expr(&mut pre);
          steps.push(HoistedStep::Effect(pre));
        }
        self.unpack_recur_producer(tail, steps)
      }
      _ => unreachable!("guarded by can_unpack_struct_recur_arg"),
    }
  }

  fn rewrite_loop_expr(&mut self, expr: &mut TypedExpr) {
    if !has_direct_recur(expr) {
      self.rewrite_non_recur_expr(expr);
      return;
    }
    match &mut expr.kind {
      TypedExprKind::Recur(_) => {
        let recur_ty = expr.ty.clone();
        let recur_loc = expr.location.clone();
        let TypedExprKind::Recur(orig_args) = std::mem::replace(&mut expr.kind, TypedExprKind::Literal(TypedLiteral::Unit)) else {
          unreachable!();
        };

        let mut pre_steps: Vec<HoistedStep> = Vec::new();
        let mut mid_steps: Vec<HoistedStep> = Vec::new();
        let mut post_steps: Vec<HoistedStep> = Vec::new();
        let mut prefix_args: Vec<TypedExpr> = Vec::with_capacity(self.param_k);
        let mut suffix_args: Vec<TypedExpr> = Vec::new();
        let mut struct_field_args: Vec<TypedExpr> = Vec::new();

        for (i, mut arg) in orig_args.into_iter().enumerate() {
          if i < self.param_k {
            self.rewrite_non_recur_expr(&mut arg);
            if is_scalar_lit(&arg) {
              prefix_args.push(arg);
            } else {
              let tmp = alloc_sroa_param("rpre", arg.ty.clone(), self.synth_idx);
              let loc = make_local_expr(&tmp);
              pre_steps.push(HoistedStep::Let(tmp, arg));
              prefix_args.push(loc);
            }
          } else if i == self.param_k {
            struct_field_args = self.unpack_recur_producer(arg, &mut mid_steps);
          } else {
            self.rewrite_non_recur_expr(&mut arg);
            if is_scalar_lit(&arg) || matches!(arg.kind, TypedExprKind::Local { .. }) {
              suffix_args.push(arg);
            } else {
              let tmp = alloc_sroa_param("rpost", arg.ty.clone(), self.synth_idx);
              let loc = make_local_expr(&tmp);
              post_steps.push(HoistedStep::Let(tmp, arg));
              suffix_args.push(loc);
            }
          }
        }

        let mut expanded_args = Vec::with_capacity(prefix_args.len() + struct_field_args.len() + suffix_args.len());
        expanded_args.extend(prefix_args);
        expanded_args.extend(struct_field_args);
        expanded_args.extend(suffix_args);

        let mut built = TypedExpr {
          ty: recur_ty.clone(),
          kind: TypedExprKind::Recur(expanded_args),
          location: recur_loc.clone(),
        };

        for step in pre_steps.into_iter().chain(mid_steps).chain(post_steps).rev() {
          built = match step {
            HoistedStep::Let(param, init) => TypedExpr {
              ty: recur_ty.clone(),
              kind: TypedExprKind::Let {
                binding: param,
                init: Box::new(init),
                body: vec![built],
              },
              location: recur_loc.clone(),
            },
            HoistedStep::Effect(eff) => TypedExpr {
              ty: recur_ty.clone(),
              kind: TypedExprKind::Do(vec![eff, built]),
              location: recur_loc.clone(),
            },
          };
        }
        *expr = built;
      }
      TypedExprKind::Let { init, body, .. } => {
        self.rewrite_non_recur_expr(init);
        if let Some((tail, pre)) = body.split_last_mut() {
          for e in pre {
            self.rewrite_non_recur_expr(e);
          }
          self.rewrite_loop_expr(tail);
        }
      }
      TypedExprKind::If {
        cond,
        then_branch,
        else_branch,
      } => {
        self.rewrite_non_recur_expr(cond);
        self.rewrite_loop_expr(then_branch);
        self.rewrite_loop_expr(else_branch);
      }
      TypedExprKind::Do(items) => {
        if let Some((tail, pre)) = items.split_last_mut() {
          for e in pre {
            self.rewrite_non_recur_expr(e);
          }
          self.rewrite_loop_expr(tail);
        }
      }
      TypedExprKind::Match { scrutinee, arms, .. } => {
        self.rewrite_non_recur_expr(scrutinee);
        for arm in arms {
          self.rewrite_loop_expr(&mut arm.body);
        }
      }
      _ => {}
    }
  }
}

fn scalarize_loops_in_expr(
  expr: &mut TypedExpr,
  pure_structs: &mut PureStructEnv,
  synth_idx: &mut calcit_core::typed_ir::FreshLocalAlloc,
) {
  if matches!(expr.kind, TypedExprKind::Let { .. }) {
    let TypedExprKind::Let {
      binding,
      mut init,
      mut body,
    } = std::mem::replace(&mut expr.kind, TypedExprKind::Literal(TypedLiteral::Unit))
    else {
      unreachable!();
    };
    scalarize_loops_in_expr(&mut init, pure_structs, synth_idx);
    let key = (binding.idx, binding.sym.clone());
    let pure_spec = extract_pure_literal_struct(&init);
    let prev = if let Some(spec) = &pure_spec {
      pure_structs.insert(key.clone(), spec.clone())
    } else {
      pure_structs.remove(&key)
    };
    for e in &mut body {
      scalarize_loops_in_expr(e, pure_structs, synth_idx);
    }
    if let Some(old) = prev {
      pure_structs.insert(key.clone(), old);
    } else {
      pure_structs.remove(&key);
    }

    if pure_spec.is_some() && !body.iter().any(|e| expr_mentions_local_any(e, &key)) && !body.is_empty() {
      if body.len() == 1 {
        *expr = body.into_iter().next().expect("single body");
      } else {
        expr.kind = TypedExprKind::Do(body);
      }
      return;
    }

    expr.kind = TypedExprKind::Let { binding, init, body };
    return;
  }

  match &mut expr.kind {
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      scalarize_loops_in_expr(cond, pure_structs, synth_idx);
      scalarize_loops_in_expr(then_branch, pure_structs, synth_idx);
      scalarize_loops_in_expr(else_branch, pure_structs, synth_idx);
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
        scalarize_loops_in_expr(x, pure_structs, synth_idx);
      }
    }
    TypedExprKind::CallDynamic { callee, args } => {
      scalarize_loops_in_expr(callee, pure_structs, synth_idx);
      for a in args {
        scalarize_loops_in_expr(a, pure_structs, synth_idx);
      }
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      scalarize_loops_in_expr(receiver, pure_structs, synth_idx);
      for a in args {
        scalarize_loops_in_expr(a, pure_structs, synth_idx);
      }
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      scalarize_loops_in_expr(trait_ref, pure_structs, synth_idx);
      scalarize_loops_in_expr(receiver, pure_structs, synth_idx);
      for a in args {
        scalarize_loops_in_expr(a, pure_structs, synth_idx);
      }
    }
    TypedExprKind::StructConstruct { fields, .. } => {
      for (_, v) in fields {
        scalarize_loops_in_expr(v, pure_structs, synth_idx);
      }
    }
    TypedExprKind::StructFieldGet { target, .. }
    | TypedExprKind::TupleNth { tuple: target, .. }
    | TypedExprKind::DynBox { value: target, .. }
    | TypedExprKind::AnyBox { value: target, .. }
    | TypedExprKind::AnyDowncast { boxed: target, .. } => scalarize_loops_in_expr(target, pure_structs, synth_idx),
    TypedExprKind::StructFieldUpdate { target, updates } => {
      scalarize_loops_in_expr(target, pure_structs, synth_idx);
      for u in updates {
        scalarize_loops_in_expr(&mut u.value, pure_structs, synth_idx);
      }
    }
    TypedExprKind::MapLiteral { entries, .. } => {
      for (k, v) in entries {
        scalarize_loops_in_expr(k, pure_structs, synth_idx);
        scalarize_loops_in_expr(v, pure_structs, synth_idx);
      }
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      scalarize_loops_in_expr(scrutinee, pure_structs, synth_idx);
      for arm in arms {
        let mut shadowed = Vec::new();
        if let TypedMatchPattern::Variant { bindings, .. } = &arm.pattern {
          for b in bindings {
            let k = (b.idx, b.sym.clone());
            if let Some(old) = pure_structs.remove(&k) {
              shadowed.push((k, old));
            }
          }
        }
        scalarize_loops_in_expr(&mut arm.body, pure_structs, synth_idx);
        for (k, old) in shadowed {
          pure_structs.insert(k, old);
        }
      }
    }
    TypedExprKind::Lambda(func) => {
      let mut shadowed = Vec::new();
      for p in &func.params {
        let k = (p.idx, p.sym.clone());
        if let Some(old) = pure_structs.remove(&k) {
          shadowed.push((k, old));
        }
      }
      for e in &mut func.body {
        scalarize_loops_in_expr(e, pure_structs, synth_idx);
      }
      for (k, old) in shadowed {
        pure_structs.insert(k, old);
      }
    }
    TypedExprKind::ResetRef { target, value } => {
      scalarize_loops_in_expr(target, pure_structs, synth_idx);
      scalarize_loops_in_expr(value, pure_structs, synth_idx);
    }
    TypedExprKind::JsHostBoundary(op) => {
      op.for_each_child_mut(&mut |c: &mut TypedExpr| scalarize_loops_in_expr(c, pure_structs, synth_idx));
    }
    TypedExprKind::Literal(_)
    | TypedExprKind::Local { .. }
    | TypedExprKind::GlobalRef { .. }
    | TypedExprKind::TypeValue(_)
    | TypedExprKind::Opaque(_)
    | TypedExprKind::Let { .. } => {}
  }

  let is_loop_iife = matches!(
    &expr.kind,
    TypedExprKind::CallDynamic { callee, args }
      if matches!(
        &callee.kind,
        TypedExprKind::Lambda(loop_fn)
          if !loop_fn.is_async
            && loop_fn.rest_param.is_none()
            && loop_fn.params.len() == args.len()
            && loop_fn.body.iter().any(has_direct_recur)
      )
  );
  if !is_loop_iife {
    return;
  }

  let mut outer_init_lets: Vec<(TypedParam, TypedExpr)> = Vec::new();
  loop {
    if !synth_idx.has_capacity(128) {
      break;
    }
    let candidate: Option<(usize, Arc<CalcitStructDef>)> = if let TypedExprKind::CallDynamic { callee, .. } = &expr.kind
      && let TypedExprKind::Lambda(loop_fn) = &callee.kind
    {
      let arity = loop_fn.params.len();
      loop_fn.params.iter().enumerate().find_map(|(k, p)| {
        let s_def = resolve_monomorphic_scalar_struct(p.ty.as_ref())?;
        if arity - 1 + s_def.fields.len() > SROA_MAX_TOTAL_LOOP_PARAMS {
          return None;
        }
        let target_key = (p.idx, p.sym.clone());
        let ok = loop_fn.body.split_last().is_some_and(|(tail, pre)| {
          pre
            .iter()
            .all(|e| !has_direct_recur(e) && check_field_only_uses(e, &target_key, &s_def))
            && check_loop_expr_sroa(tail, &target_key, k, arity, &s_def)
        });
        ok.then_some((k, s_def))
      })
    } else {
      None
    };

    let Some((k, struct_def)) = candidate else {
      break;
    };

    let TypedExprKind::CallDynamic { callee, args } = &mut expr.kind else {
      unreachable!();
    };
    let TypedExprKind::Lambda(loop_fn) = &mut callee.kind else {
      unreachable!();
    };

    let removed_param = loop_fn.params.remove(k);
    let target_key = (removed_param.idx, removed_param.sym.clone());
    let field_params: Vec<TypedParam> = struct_def
      .fields
      .iter()
      .zip(struct_def.field_types.iter())
      .map(|(tag, ft)| alloc_sroa_param(&format!("{}_{}", removed_param.sym, tag.ref_str()), ft.clone(), synth_idx))
      .collect();

    {
      let mut rctx = SroaRewriteCtx {
        target: &target_key,
        param_k: k,
        struct_def: &struct_def,
        struct_ty: &removed_param.ty,
        field_params: &field_params,
        synth_idx,
      };
      if let Some((tail, pre)) = loop_fn.body.split_last_mut() {
        for e in pre {
          rctx.rewrite_non_recur_expr(e);
        }
        rctx.rewrite_loop_expr(tail);
      }
    }

    let init_arg = args.remove(k);
    let folded_lits: Option<Vec<TypedExpr>> = match &init_arg.kind {
      TypedExprKind::Local { sym, idx } => pure_structs.get(&(*idx, sym.clone())).and_then(|(s_def, fields)| {
        same_sroa_struct(&struct_def, Some(s_def), init_arg.ty.as_ref()).then(|| {
          struct_def
            .fields
            .iter()
            .map(|ef| fields.iter().find(|(t, _)| t == ef).expect("checked field").1.clone())
            .collect()
        })
      }),
      _ => extract_pure_literal_struct(&init_arg).and_then(|(s_def, fields)| {
        same_sroa_struct(&struct_def, Some(&s_def), init_arg.ty.as_ref()).then(|| {
          struct_def
            .fields
            .iter()
            .map(|ef| fields.iter().find(|(t, _)| t == ef).expect("checked field").1.clone())
            .collect()
        })
      }),
    };

    let init_field_exprs: Vec<TypedExpr> = if let Some(lits) = folded_lits {
      lits
    } else {
      let init_p = alloc_sroa_param("init", removed_param.ty, synth_idx);
      let init_loc = make_local_expr(&init_p);
      outer_init_lets.push((init_p, init_arg));
      struct_def
        .fields
        .iter()
        .zip(struct_def.field_types.iter())
        .enumerate()
        .map(|(fi, (tag, ft))| TypedExpr {
          ty: ft.clone(),
          kind: TypedExprKind::StructFieldGet {
            target: Box::new(init_loc.clone()),
            field: tag.clone(),
            field_index: Some(fi),
          },
          location: None,
        })
        .collect()
    };

    loop_fn.params.splice(k..k, field_params);
    args.splice(k..k, init_field_exprs);
    let param_tys: Vec<Arc<CalcitTypeAnnotation>> = loop_fn.params.iter().map(|p| p.ty.clone()).collect();
    callee.ty = make_plain_fn_ty(param_tys, None, loop_fn.return_ty.clone());
  }

  if !outer_init_lets.is_empty() {
    let call_ty = expr.ty.clone();
    let call_loc = expr.location.clone();
    let mut wrapped = std::mem::replace(
      expr,
      TypedExpr {
        ty: call_ty.clone(),
        kind: TypedExprKind::Literal(TypedLiteral::Unit),
        location: None,
      },
    );
    for (p, init_val) in outer_init_lets.into_iter().rev() {
      wrapped = TypedExpr {
        ty: call_ty.clone(),
        kind: TypedExprKind::Let {
          binding: p,
          init: Box::new(init_val),
          body: vec![wrapped],
        },
        location: call_loc.clone(),
      };
    }
    *expr = wrapped;
  }
}
