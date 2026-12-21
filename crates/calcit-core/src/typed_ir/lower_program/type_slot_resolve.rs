//! Eager substitution of bound `TypeSlot` references across types and `TypedDef`s.

use std::sync::Arc;

use crate::calcit::{
  CalcitAssociatedTypeBinding, CalcitEnumDef, CalcitFnTypeAnnotation, CalcitGenericBound, CalcitImpl, CalcitStructDef, CalcitTrait,
  CalcitTypeAnnotation,
};

use super::super::ast::{TypedDef, TypedDefKind, TypedExpr, TypedExprKind, TypedFn, TypedJsHostOp, TypedMatchPattern, TypedTypeValue};
use super::super::normalize_lexical_type_vars;

fn resolve_arc_slice<T>(
  items: &[Arc<T>],
  visiting_slots: &mut Vec<Arc<str>>,
  depth: usize,
  f: impl Fn(&Arc<T>, &mut Vec<Arc<str>>, usize) -> Arc<T>,
) -> Option<Vec<Arc<T>>> {
  let mut changed = false;
  let mut out = Vec::with_capacity(items.len());
  for item in items {
    let next = f(item, visiting_slots, depth);
    if !Arc::ptr_eq(&next, item) {
      changed = true;
    }
    out.push(next);
  }
  changed.then_some(out)
}

fn resolve_type_slots_in_slice(
  items: &[Arc<CalcitTypeAnnotation>],
  visiting_slots: &mut Vec<Arc<str>>,
  depth: usize,
) -> Option<Vec<Arc<CalcitTypeAnnotation>>> {
  resolve_arc_slice(items, visiting_slots, depth, resolve_type_slots_in_type_inner)
}

fn resolve_type_slots_in_trait_def(trait_def: &Arc<CalcitTrait>, visiting_slots: &mut Vec<Arc<str>>, depth: usize) -> Arc<CalcitTrait> {
  if depth >= 64 {
    return trait_def.clone();
  }
  let next_methods = resolve_type_slots_in_slice(&trait_def.method_types, visiting_slots, depth + 1);
  let next_requires = resolve_arc_slice(&trait_def.requires, visiting_slots, depth + 1, resolve_type_slots_in_trait_def);
  if next_methods.is_none() && next_requires.is_none() {
    return trait_def.clone();
  }
  let mut cloned = trait_def.as_ref().clone();
  if let Some(methods) = next_methods {
    cloned.method_types = Arc::new(methods);
  }
  if let Some(requires) = next_requires {
    cloned.requires = Arc::new(requires);
  }
  Arc::new(cloned)
}

fn resolve_type_slots_in_generic_bounds(
  bounds: &[CalcitGenericBound],
  visiting_slots: &mut Vec<Arc<str>>,
  depth: usize,
) -> Option<Vec<CalcitGenericBound>> {
  let mut changed = false;
  let mut out = Vec::with_capacity(bounds.len());
  for bound in bounds {
    if let Some(next_traits) = resolve_arc_slice(&bound.traits, visiting_slots, depth + 1, resolve_type_slots_in_trait_def) {
      changed = true;
      out.push(CalcitGenericBound {
        name: bound.name.clone(),
        traits: Arc::new(next_traits),
      });
    } else {
      out.push(bound.clone());
    }
  }
  changed.then_some(out)
}

fn resolve_type_slots_in_impl(imp: &Arc<CalcitImpl>, visiting_slots: &mut Vec<Arc<str>>, depth: usize) -> Arc<CalcitImpl> {
  if depth >= 64 {
    return imp.clone();
  }
  let mut changed = false;
  let next_origin = imp.origin.as_ref().map(|t| {
    let next = resolve_type_slots_in_trait_def(t, visiting_slots, depth + 1);
    if !Arc::ptr_eq(&next, t) {
      changed = true;
    }
    next
  });
  let mut next_assoc = Vec::with_capacity(imp.associated_types.len());
  for binding in imp.associated_types.iter() {
    let next_ty = resolve_type_slots_in_type_inner(&binding.ty, visiting_slots, depth + 1);
    if !Arc::ptr_eq(&next_ty, &binding.ty) {
      changed = true;
      next_assoc.push(CalcitAssociatedTypeBinding {
        name: binding.name.clone(),
        params: binding.params.clone(),
        ty: next_ty,
      });
    } else {
      next_assoc.push(binding.clone());
    }
  }
  if !changed {
    return imp.clone();
  }
  let mut cloned = imp.as_ref().clone();
  cloned.origin = next_origin;
  cloned.associated_types = Arc::new(next_assoc);
  Arc::new(cloned)
}

fn resolve_type_slots_in_struct_def(
  struct_def: &Arc<CalcitStructDef>,
  visiting_slots: &mut Vec<Arc<str>>,
  depth: usize,
) -> Arc<CalcitStructDef> {
  if depth >= 64 {
    return struct_def.clone();
  }
  let next_fields = resolve_type_slots_in_slice(&struct_def.field_types, visiting_slots, depth + 1);
  let next_bounds = resolve_type_slots_in_generic_bounds(&struct_def.where_bounds, visiting_slots, depth + 1);
  let next_impls = resolve_arc_slice(&struct_def.impls, visiting_slots, depth + 1, resolve_type_slots_in_impl);
  if next_fields.is_none() && next_bounds.is_none() && next_impls.is_none() {
    return struct_def.clone();
  }
  let mut cloned = struct_def.as_ref().clone();
  if let Some(fields) = next_fields {
    cloned.field_types = Arc::new(fields);
  }
  if let Some(bounds) = next_bounds {
    cloned.where_bounds = Arc::new(bounds);
  }
  if let Some(impls) = next_impls {
    cloned.impls = impls;
  }
  Arc::new(cloned)
}

fn resolve_type_slots_in_enum_def(
  enum_def: &Arc<CalcitEnumDef>,
  visiting_slots: &mut Vec<Arc<str>>,
  depth: usize,
) -> Arc<CalcitEnumDef> {
  if depth >= 64 {
    return enum_def.clone();
  }
  let mut payloads_changed = false;
  let mapped = enum_def.map_payload_types(|pt| {
    let next = resolve_type_slots_in_type_inner(pt, visiting_slots, depth + 1);
    if !Arc::ptr_eq(&next, pt) {
      payloads_changed = true;
    }
    next
  });
  let next_impls = resolve_arc_slice(&enum_def.impls, visiting_slots, depth + 1, resolve_type_slots_in_impl);
  if !payloads_changed && next_impls.is_none() {
    return enum_def.clone();
  }
  let mut cloned = if payloads_changed { mapped } else { enum_def.as_ref().clone() };
  if let Some(impls) = next_impls {
    cloned.impls = impls;
  }
  Arc::new(cloned)
}

fn resolve_type_slots_in_fn_sig(
  sig: &Arc<CalcitFnTypeAnnotation>,
  visiting_slots: &mut Vec<Arc<str>>,
  depth: usize,
) -> Arc<CalcitFnTypeAnnotation> {
  if depth >= 64 {
    return sig.clone();
  }
  let next_args = resolve_type_slots_in_slice(&sig.arg_types, visiting_slots, depth + 1);
  let next_ret = resolve_type_slots_in_type_inner(&sig.return_type, visiting_slots, depth + 1);
  let ret_changed = !Arc::ptr_eq(&next_ret, &sig.return_type);
  let mut rest_changed = false;
  let next_rest = sig.rest_type.as_ref().map(|r| {
    let next = resolve_type_slots_in_type_inner(r, visiting_slots, depth + 1);
    if !Arc::ptr_eq(&next, r) {
      rest_changed = true;
    }
    next
  });
  let next_bounds = resolve_type_slots_in_generic_bounds(&sig.where_bounds, visiting_slots, depth + 1);
  let next_cases = resolve_arc_slice(&sig.cases, visiting_slots, depth + 1, resolve_type_slots_in_fn_sig);
  if next_args.is_none() && !ret_changed && !rest_changed && next_bounds.is_none() && next_cases.is_none() {
    return sig.clone();
  }
  let mut cloned = sig.as_ref().clone();
  if let Some(args) = next_args {
    cloned.arg_types = args;
  }
  cloned.return_type = next_ret;
  cloned.rest_type = next_rest;
  if let Some(bounds) = next_bounds {
    cloned.where_bounds = Arc::new(bounds);
  }
  if let Some(cases) = next_cases {
    cloned.cases = Arc::new(cases);
  }
  Arc::new(cloned)
}

fn resolve_type_slots_in_type_inner(
  ty: &Arc<CalcitTypeAnnotation>,
  visiting_slots: &mut Vec<Arc<str>>,
  depth: usize,
) -> Arc<CalcitTypeAnnotation> {
  if depth >= 64 {
    return ty.clone();
  }
  match ty.as_ref() {
    CalcitTypeAnnotation::TypeSlot(slot) => {
      let clean = slot.trim_start_matches('*').trim_start_matches(':');
      if visiting_slots.iter().any(|s| s.as_ref() == clean) {
        return ty.clone();
      }
      let Some(resolved_slot) = crate::calcit::type_annotation::resolve_type_slot(clean) else {
        return ty.clone();
      };
      let expanded = CalcitTypeAnnotation::expand_value_type_aliases(&resolved_slot);
      let normalized = normalize_lexical_type_vars(&expanded);
      visiting_slots.push(Arc::from(clean));
      let result = resolve_type_slots_in_type_inner(&normalized, visiting_slots, depth + 1);
      visiting_slots.pop();
      result
    }
    CalcitTypeAnnotation::List(inner) => {
      let next = resolve_type_slots_in_type_inner(inner, visiting_slots, depth + 1);
      if Arc::ptr_eq(&next, inner) {
        ty.clone()
      } else {
        Arc::new(CalcitTypeAnnotation::List(next))
      }
    }
    CalcitTypeAnnotation::Set(inner) => {
      let next = resolve_type_slots_in_type_inner(inner, visiting_slots, depth + 1);
      if Arc::ptr_eq(&next, inner) {
        ty.clone()
      } else {
        Arc::new(CalcitTypeAnnotation::Set(next))
      }
    }
    CalcitTypeAnnotation::Ref(inner, open_reason) => {
      let next = resolve_type_slots_in_type_inner(inner, visiting_slots, depth + 1);
      if Arc::ptr_eq(&next, inner) {
        ty.clone()
      } else {
        Arc::new(CalcitTypeAnnotation::Ref(next, *open_reason))
      }
    }
    CalcitTypeAnnotation::Variadic(inner) => {
      let next = resolve_type_slots_in_type_inner(inner, visiting_slots, depth + 1);
      if Arc::ptr_eq(&next, inner) {
        ty.clone()
      } else {
        Arc::new(CalcitTypeAnnotation::Variadic(next))
      }
    }
    CalcitTypeAnnotation::Nullable(inner) => {
      let next = resolve_type_slots_in_type_inner(inner, visiting_slots, depth + 1);
      if Arc::ptr_eq(&next, inner) {
        ty.clone()
      } else {
        Arc::new(CalcitTypeAnnotation::Nullable(next))
      }
    }
    CalcitTypeAnnotation::JsPromise(inner) => {
      let next = resolve_type_slots_in_type_inner(inner, visiting_slots, depth + 1);
      if Arc::ptr_eq(&next, inner) {
        ty.clone()
      } else {
        Arc::new(CalcitTypeAnnotation::JsPromise(next))
      }
    }
    CalcitTypeAnnotation::Map(k, v) => {
      let next_k = resolve_type_slots_in_type_inner(k, visiting_slots, depth + 1);
      let next_v = resolve_type_slots_in_type_inner(v, visiting_slots, depth + 1);
      if Arc::ptr_eq(&next_k, k) && Arc::ptr_eq(&next_v, v) {
        ty.clone()
      } else {
        Arc::new(CalcitTypeAnnotation::Map(next_k, next_v))
      }
    }
    CalcitTypeAnnotation::Tuple(items) => match resolve_type_slots_in_slice(items, visiting_slots, depth + 1) {
      Some(next) => Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(next))),
      None => ty.clone(),
    },
    CalcitTypeAnnotation::TypeRef(name, items) => match resolve_type_slots_in_slice(items, visiting_slots, depth + 1) {
      Some(next) => Arc::new(CalcitTypeAnnotation::TypeRef(name.clone(), Arc::new(next))),
      None => ty.clone(),
    },
    CalcitTypeAnnotation::Struct(s, items) => {
      let next_s = resolve_type_slots_in_struct_def(s, visiting_slots, depth + 1);
      let next_items = resolve_type_slots_in_slice(items, visiting_slots, depth + 1);
      if Arc::ptr_eq(&next_s, s) && next_items.is_none() {
        ty.clone()
      } else {
        Arc::new(CalcitTypeAnnotation::Struct(
          next_s,
          next_items.map(Arc::new).unwrap_or_else(|| items.clone()),
        ))
      }
    }
    CalcitTypeAnnotation::Enum(e, items) => {
      let next_e = resolve_type_slots_in_enum_def(e, visiting_slots, depth + 1);
      let next_items = resolve_type_slots_in_slice(items, visiting_slots, depth + 1);
      if Arc::ptr_eq(&next_e, e) && next_items.is_none() {
        ty.clone()
      } else {
        Arc::new(CalcitTypeAnnotation::Enum(
          next_e,
          next_items.map(Arc::new).unwrap_or_else(|| items.clone()),
        ))
      }
    }
    CalcitTypeAnnotation::StructDef(s) => {
      let next_s = resolve_type_slots_in_struct_def(s, visiting_slots, depth + 1);
      if Arc::ptr_eq(&next_s, s) {
        ty.clone()
      } else {
        Arc::new(CalcitTypeAnnotation::StructDef(next_s))
      }
    }
    CalcitTypeAnnotation::EnumDef(e) => {
      let next_e = resolve_type_slots_in_enum_def(e, visiting_slots, depth + 1);
      if Arc::ptr_eq(&next_e, e) {
        ty.clone()
      } else {
        Arc::new(CalcitTypeAnnotation::EnumDef(next_e))
      }
    }
    CalcitTypeAnnotation::DynTrait(t) => {
      let next_t = resolve_type_slots_in_trait_def(t, visiting_slots, depth + 1);
      if Arc::ptr_eq(&next_t, t) {
        ty.clone()
      } else {
        Arc::new(CalcitTypeAnnotation::DynTrait(next_t))
      }
    }
    CalcitTypeAnnotation::TraitSet(ts) => match resolve_arc_slice(ts, visiting_slots, depth + 1, resolve_type_slots_in_trait_def) {
      Some(next_ts) => Arc::new(CalcitTypeAnnotation::TraitSet(Arc::new(next_ts))),
      None => ty.clone(),
    },
    CalcitTypeAnnotation::Fn(sig) => {
      let next_sig = resolve_type_slots_in_fn_sig(sig, visiting_slots, depth + 1);
      if Arc::ptr_eq(&next_sig, sig) {
        ty.clone()
      } else {
        Arc::new(CalcitTypeAnnotation::Fn(next_sig))
      }
    }
    CalcitTypeAnnotation::AssocType(base, assoc, args) => {
      let next_base = resolve_type_slots_in_type_inner(base, visiting_slots, depth + 1);
      let next_args = resolve_type_slots_in_slice(args, visiting_slots, depth + 1);
      if Arc::ptr_eq(&next_base, base) && next_args.is_none() {
        ty.clone()
      } else {
        Arc::new(CalcitTypeAnnotation::AssocType(
          next_base,
          assoc.clone(),
          next_args.map(Arc::new).unwrap_or_else(|| args.clone()),
        ))
      }
    }
    _ => ty.clone(),
  }
}

/// Eagerly substitute all bound `TypeSlot` references inside `ty` using the active
/// entry's static `:type-slots` table (with cycle safety). Unbound slots are preserved.
pub fn resolve_bound_type_slots_in_type(ty: &Arc<CalcitTypeAnnotation>) -> Arc<CalcitTypeAnnotation> {
  resolve_type_slots_in_type_inner(ty, &mut Vec::new(), 0)
}

fn resolve_type_slots_in_fn(f: &mut TypedFn) {
  for p in &mut f.params {
    p.ty = resolve_bound_type_slots_in_type(&p.ty);
  }
  if let Some(rp) = &mut f.rest_param {
    rp.ty = resolve_bound_type_slots_in_type(&rp.ty);
  }
  f.return_ty = resolve_bound_type_slots_in_type(&f.return_ty);
  for expr in &mut f.body {
    resolve_type_slots_in_expr(expr);
  }
}

fn resolve_type_slots_in_expr(expr: &mut TypedExpr) {
  expr.ty = resolve_bound_type_slots_in_type(&expr.ty);
  match &mut expr.kind {
    TypedExprKind::Literal(_) | TypedExprKind::Local { .. } | TypedExprKind::GlobalRef { .. } | TypedExprKind::Opaque(_) => {}
    TypedExprKind::Let { binding, init, body } => {
      binding.ty = resolve_bound_type_slots_in_type(&binding.ty);
      resolve_type_slots_in_expr(init);
      for item in body {
        resolve_type_slots_in_expr(item);
      }
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      resolve_type_slots_in_expr(cond);
      resolve_type_slots_in_expr(then_branch);
      resolve_type_slots_in_expr(else_branch);
    }
    TypedExprKind::Do(xs)
    | TypedExprKind::Recur(xs)
    | TypedExprKind::CallDirect { args: xs, .. }
    | TypedExprKind::CallProc { args: xs, .. }
    | TypedExprKind::TupleLiteral { elements: xs } => {
      for x in xs {
        resolve_type_slots_in_expr(x);
      }
    }
    TypedExprKind::CallDynamic { callee, args } => {
      resolve_type_slots_in_expr(callee);
      for arg in args {
        resolve_type_slots_in_expr(arg);
      }
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      resolve_type_slots_in_expr(receiver);
      for arg in args {
        resolve_type_slots_in_expr(arg);
      }
    }
    TypedExprKind::TraitCall {
      trait_def,
      trait_ref,
      receiver,
      args,
      ..
    } => {
      if let Some(t) = trait_def {
        *t = resolve_type_slots_in_trait_def(t, &mut Vec::new(), 0);
      }
      resolve_type_slots_in_expr(trait_ref);
      resolve_type_slots_in_expr(receiver);
      for arg in args {
        resolve_type_slots_in_expr(arg);
      }
    }
    TypedExprKind::StructConstruct { struct_def, fields } => {
      if let Some(s) = struct_def {
        *s = resolve_type_slots_in_struct_def(s, &mut Vec::new(), 0);
      }
      for (_, value) in fields {
        resolve_type_slots_in_expr(value);
      }
    }
    TypedExprKind::StructFieldGet { target, .. }
    | TypedExprKind::TupleNth { tuple: target, .. }
    | TypedExprKind::AnyBox { value: target, .. } => {
      resolve_type_slots_in_expr(target);
    }
    TypedExprKind::StructFieldUpdate { target, updates } => {
      resolve_type_slots_in_expr(target);
      for update in updates {
        resolve_type_slots_in_expr(&mut update.value);
      }
    }
    TypedExprKind::EnumConstruct { enum_def, payloads, .. } => {
      if let Some(e) = enum_def {
        *e = resolve_type_slots_in_enum_def(e, &mut Vec::new(), 0);
      }
      for p in payloads {
        resolve_type_slots_in_expr(p);
      }
    }
    TypedExprKind::Match { scrutinee, enum_def, arms } => {
      if let Some(e) = enum_def {
        *e = resolve_type_slots_in_enum_def(e, &mut Vec::new(), 0);
      }
      resolve_type_slots_in_expr(scrutinee);
      for arm in arms {
        if let TypedMatchPattern::Variant { bindings, .. } = &mut arm.pattern {
          for b in bindings {
            b.ty = resolve_bound_type_slots_in_type(&b.ty);
          }
        }
        resolve_type_slots_in_expr(&mut arm.body);
      }
    }
    TypedExprKind::ListLiteral { elem_ty, elements } | TypedExprKind::SetLiteral { elem_ty, elements } => {
      *elem_ty = resolve_bound_type_slots_in_type(elem_ty);
      for elem in elements {
        resolve_type_slots_in_expr(elem);
      }
    }
    TypedExprKind::MapLiteral { key_ty, val_ty, entries } => {
      *key_ty = resolve_bound_type_slots_in_type(key_ty);
      *val_ty = resolve_bound_type_slots_in_type(val_ty);
      for (k, v) in entries {
        resolve_type_slots_in_expr(k);
        resolve_type_slots_in_expr(v);
      }
    }
    TypedExprKind::TypeValue(tv) => match tv {
      TypedTypeValue::StructDef(s) => *s = resolve_type_slots_in_struct_def(s, &mut Vec::new(), 0),
      TypedTypeValue::EnumDef(e) => *e = resolve_type_slots_in_enum_def(e, &mut Vec::new(), 0),
      TypedTypeValue::Trait(t) => *t = resolve_type_slots_in_trait_def(t, &mut Vec::new(), 0),
      TypedTypeValue::Impl(i) => *i = resolve_type_slots_in_impl(i, &mut Vec::new(), 0),
    },
    TypedExprKind::DynBox { value, trait_def } => {
      *trait_def = resolve_type_slots_in_trait_def(trait_def, &mut Vec::new(), 0);
      resolve_type_slots_in_expr(value);
    }
    TypedExprKind::AnyDowncast { boxed, target_ty, .. } => {
      *target_ty = resolve_bound_type_slots_in_type(target_ty);
      resolve_type_slots_in_expr(boxed);
    }
    TypedExprKind::Lambda(f) => resolve_type_slots_in_fn(f),
    TypedExprKind::ResetRef { target, value } => {
      resolve_type_slots_in_expr(target);
      resolve_type_slots_in_expr(value);
    }
    TypedExprKind::JsHostBoundary(op) => {
      match op {
        TypedJsHostOp::JsCast { trait_def, .. } | TypedJsHostOp::TryJsCast { trait_def, .. } => {
          *trait_def = resolve_type_slots_in_trait_def(trait_def, &mut Vec::new(), 0);
        }
        TypedJsHostOp::JsCastFn { fn_sig, .. } => {
          *fn_sig = resolve_type_slots_in_fn_sig(fn_sig, &mut Vec::new(), 0);
        }
        _ => {}
      }
      op.for_each_child_mut(resolve_type_slots_in_expr);
    }
  }
}

pub(super) fn resolve_type_slots_in_def(def: &mut TypedDef) {
  def.schema = resolve_bound_type_slots_in_type(&def.schema);
  match &mut def.kind {
    TypedDefKind::Function(f) => resolve_type_slots_in_fn(f),
    TypedDefKind::GlobalRef { init, value_ty } => {
      *value_ty = resolve_bound_type_slots_in_type(value_ty);
      resolve_type_slots_in_expr(init);
    }
    TypedDefKind::StructDef(s) => {
      *s = resolve_type_slots_in_struct_def(s, &mut Vec::new(), 0);
    }
    TypedDefKind::EnumDef(e) => {
      *e = resolve_type_slots_in_enum_def(e, &mut Vec::new(), 0);
    }
    TypedDefKind::TraitDef(t) => {
      *t = resolve_type_slots_in_trait_def(t, &mut Vec::new(), 0);
    }
    TypedDefKind::ImplDef(imp) => {
      if let Some(origin) = &mut imp.origin {
        *origin = resolve_type_slots_in_trait_def(origin, &mut Vec::new(), 0);
      }
      for (_, expr) in &mut imp.methods {
        resolve_type_slots_in_expr(expr);
      }
    }
    TypedDefKind::Const(expr) => resolve_type_slots_in_expr(expr),
  }
}
