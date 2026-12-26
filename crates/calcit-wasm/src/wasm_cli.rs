use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use colored::Colorize;

use crate::{Wasi02Version, WasiWorld, WasmBoundary, WasmTarget};
use calcit_core::calcit::LocatedWarning;
use calcit_core::call_stack::CallStackList;
use calcit_core::util::string::strip_shebang;
use calcit_core::{call_stack, program, runner, snapshot, util};

#[derive(Clone, Debug)]
pub struct WasmCliOptions {
  pub input: String,
  pub emit_path: String,
  pub output_file: Option<String>,
  pub init_fn: Option<String>,
  pub reload_fn: Option<String>,
  pub entry: Option<String>,
  pub check_only: bool,
  pub boundary: WasmBoundary,
  pub world: WasiWorld,
  pub wasi_version: Option<Wasi02Version>,
  pub emit_core: bool,
  pub compose: BTreeMap<String, PathBuf>,
}

fn expand_perceus_type_aliases_in_ns_with_visited(
  ty: &Arc<calcit_core::calcit::CalcitTypeAnnotation>,
  ns: &str,
  visited: &HashSet<String>,
) -> Arc<calcit_core::calcit::CalcitTypeAnnotation> {
  use calcit_core::calcit::CalcitTypeAnnotation;

  calcit_core::calcit::type_refs::map_type_references(ty.clone(), &|name, args| {
    let raw_key = name.as_ref().to_owned();
    let candidate = Arc::new(CalcitTypeAnnotation::TypeRef(name.clone(), args.clone()));
    if !visited.contains(&raw_key) {
      let expanded = CalcitTypeAnnotation::expand_value_type_aliases(&candidate);
      if !Arc::ptr_eq(&expanded, &candidate) && expanded.as_ref() != candidate.as_ref() {
        let mut next_visited = visited.clone();
        next_visited.insert(raw_key);
        return expand_perceus_type_aliases_in_ns_with_visited(&expanded, ns, &next_visited);
      }
    }
    let stripped = name.trim_start_matches('\'').trim_start_matches(':');
    if !stripped.contains('/') && !matches!(stripped, "Option" | "Result" | "Self") {
      let q_name = format!("{ns}/{stripped}");
      if !visited.contains(&q_name) {
        let qualified = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from(q_name.as_str()), args));
        let q_exp = CalcitTypeAnnotation::expand_value_type_aliases(&qualified);
        if !Arc::ptr_eq(&q_exp, &qualified) && q_exp.as_ref() != qualified.as_ref() {
          let mut next_visited = visited.clone();
          next_visited.insert(raw_key);
          next_visited.insert(q_name);
          return expand_perceus_type_aliases_in_ns_with_visited(&q_exp, ns, &next_visited);
        }
      }
    }
    candidate
  })
}

fn expand_perceus_type_aliases_in_ns(
  ty: &Arc<calcit_core::calcit::CalcitTypeAnnotation>,
  ns: &str,
) -> Arc<calcit_core::calcit::CalcitTypeAnnotation> {
  let visited = HashSet::new();
  expand_perceus_type_aliases_in_ns_with_visited(ty, ns, &visited)
}

fn substitute_self_type_in_ann(
  ty: &Arc<calcit_core::calcit::CalcitTypeAnnotation>,
  concrete_self: &Arc<calcit_core::calcit::CalcitTypeAnnotation>,
) -> Arc<calcit_core::calcit::CalcitTypeAnnotation> {
  use calcit_core::calcit::CalcitTypeAnnotation;

  let mut sub = std::collections::HashMap::new();
  sub.insert(Arc::from("Self"), concrete_self.clone());
  let step = ty.substitute_type_vars(&sub);
  calcit_core::calcit::type_refs::map_type_references(step, &|name, args| {
    let stripped = name.trim_start_matches('\'').trim_start_matches(':');
    if stripped == "Self" && args.is_empty() {
      concrete_self.clone()
    } else {
      Arc::new(CalcitTypeAnnotation::TypeRef(name.clone(), args))
    }
  })
}

fn find_concrete_local_type_in_expr(
  expr: &calcit_core::typed_ir::TypedExpr,
  target_sym: &str,
  target_idx: u16,
) -> Option<Arc<calcit_core::calcit::CalcitTypeAnnotation>> {
  use calcit_core::calcit::CalcitTypeAnnotation;
  use calcit_core::typed_ir::TypedExprKind;

  let is_self_or_unresolved = |t: &CalcitTypeAnnotation| match t {
    CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::Never | CalcitTypeAnnotation::TypeVar(_) => true,
    CalcitTypeAnnotation::TypeRef(n, _) => n.trim_start_matches('\'').trim_start_matches(':') == "Self",
    _ => false,
  };

  match &expr.kind {
    TypedExprKind::Local { sym, idx } if sym.as_ref() == target_sym && *idx == target_idx && !is_self_or_unresolved(&expr.ty) => {
      Some(expr.ty.clone())
    }
    TypedExprKind::Let { binding, init, body } => find_concrete_local_type_in_expr(init, target_sym, target_idx).or_else(|| {
      if binding.sym.as_ref() == target_sym && binding.idx == target_idx {
        None
      } else {
        body
          .iter()
          .find_map(|e| find_concrete_local_type_in_expr(e, target_sym, target_idx))
      }
    }),
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => find_concrete_local_type_in_expr(cond, target_sym, target_idx)
      .or_else(|| find_concrete_local_type_in_expr(then_branch, target_sym, target_idx))
      .or_else(|| find_concrete_local_type_in_expr(else_branch, target_sym, target_idx)),
    TypedExprKind::Recur(items)
    | TypedExprKind::Do(items)
    | TypedExprKind::ListLiteral { elements: items, .. }
    | TypedExprKind::TupleLiteral { elements: items }
    | TypedExprKind::SetLiteral { elements: items, .. } => items
      .iter()
      .find_map(|e| find_concrete_local_type_in_expr(e, target_sym, target_idx)),
    TypedExprKind::CallDirect { args, .. } | TypedExprKind::CallProc { args, .. } => args
      .iter()
      .find_map(|e| find_concrete_local_type_in_expr(e, target_sym, target_idx)),
    TypedExprKind::CallDynamic { callee, args } => find_concrete_local_type_in_expr(callee, target_sym, target_idx).or_else(|| {
      args
        .iter()
        .find_map(|e| find_concrete_local_type_in_expr(e, target_sym, target_idx))
    }),
    TypedExprKind::CallMethod { receiver, args, .. } => {
      find_concrete_local_type_in_expr(receiver, target_sym, target_idx).or_else(|| {
        args
          .iter()
          .find_map(|e| find_concrete_local_type_in_expr(e, target_sym, target_idx))
      })
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => find_concrete_local_type_in_expr(trait_ref, target_sym, target_idx)
      .or_else(|| find_concrete_local_type_in_expr(receiver, target_sym, target_idx))
      .or_else(|| {
        args
          .iter()
          .find_map(|e| find_concrete_local_type_in_expr(e, target_sym, target_idx))
      }),
    TypedExprKind::StructFieldGet { target, .. } | TypedExprKind::TupleNth { tuple: target, .. } => {
      find_concrete_local_type_in_expr(target, target_sym, target_idx)
    }
    TypedExprKind::StructFieldUpdate { target, updates } => {
      find_concrete_local_type_in_expr(target, target_sym, target_idx).or_else(|| {
        updates
          .iter()
          .find_map(|u| find_concrete_local_type_in_expr(&u.value, target_sym, target_idx))
      })
    }
    TypedExprKind::StructConstruct { fields, .. } => fields
      .iter()
      .find_map(|(_, v)| find_concrete_local_type_in_expr(v, target_sym, target_idx)),
    TypedExprKind::EnumConstruct { payloads, .. } => payloads
      .iter()
      .find_map(|p| find_concrete_local_type_in_expr(p, target_sym, target_idx)),
    TypedExprKind::Match { scrutinee, arms, .. } => find_concrete_local_type_in_expr(scrutinee, target_sym, target_idx).or_else(|| {
      arms.iter().find_map(|a| {
        let shadowed = matches!(
          &a.pattern,
          calcit_core::typed_ir::TypedMatchPattern::Variant { bindings, .. }
            if bindings.iter().any(|b| b.sym.as_ref() == target_sym && b.idx == target_idx)
        );
        if shadowed {
          None
        } else {
          find_concrete_local_type_in_expr(&a.body, target_sym, target_idx)
        }
      })
    }),
    TypedExprKind::MapLiteral { entries, .. } => entries.iter().find_map(|(k, v)| {
      find_concrete_local_type_in_expr(k, target_sym, target_idx)
        .or_else(|| find_concrete_local_type_in_expr(v, target_sym, target_idx))
    }),
    TypedExprKind::DynBox { value, .. } | TypedExprKind::AnyBox { value, .. } => {
      find_concrete_local_type_in_expr(value, target_sym, target_idx)
    }
    TypedExprKind::AnyDowncast { boxed, .. } => find_concrete_local_type_in_expr(boxed, target_sym, target_idx),
    TypedExprKind::Lambda(f) => {
      let shadowed = f.params.iter().any(|p| p.sym.as_ref() == target_sym && p.idx == target_idx)
        || f
          .rest_param
          .as_ref()
          .is_some_and(|rp| rp.sym.as_ref() == target_sym && rp.idx == target_idx);
      if shadowed {
        None
      } else {
        f.body
          .iter()
          .find_map(|e| find_concrete_local_type_in_expr(e, target_sym, target_idx))
      }
    }
    TypedExprKind::ResetRef { target, value } => find_concrete_local_type_in_expr(target, target_sym, target_idx)
      .or_else(|| find_concrete_local_type_in_expr(value, target_sym, target_idx)),
    _ => None,
  }
}

fn normalize_perceus_typed_fn(f: &mut calcit_core::typed_ir::TypedFn, ns: &str) {
  for p in &mut f.params {
    p.ty = expand_perceus_type_aliases_in_ns(&p.ty, ns);
  }
  if let Some(rp) = &mut f.rest_param {
    rp.ty = expand_perceus_type_aliases_in_ns(&rp.ty, ns);
  }
  f.return_ty = expand_perceus_type_aliases_in_ns(&f.return_ty, ns);
  for e in &mut f.body {
    normalize_perceus_typed_expr(e, ns);
  }
}

fn normalize_perceus_typed_expr(expr: &mut calcit_core::typed_ir::TypedExpr, ns: &str) {
  use calcit_core::calcit::CalcitTypeAnnotation;
  use calcit_core::typed_ir::TypedExprKind;

  expr.ty = expand_perceus_type_aliases_in_ns(&expr.ty, ns);
  match &mut expr.kind {
    TypedExprKind::Let { binding, init, body } => {
      binding.ty = expand_perceus_type_aliases_in_ns(&binding.ty, ns);
      normalize_perceus_typed_expr(init, ns);
      if binding.sym.as_ref() == "_"
        && matches!(binding.ty.as_ref(), CalcitTypeAnnotation::Dynamic)
        && !matches!(init.ty.as_ref(), CalcitTypeAnnotation::Dynamic)
      {
        binding.ty = init.ty.clone();
      }
      for e in body {
        normalize_perceus_typed_expr(e, ns);
      }
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      normalize_perceus_typed_expr(cond, ns);
      normalize_perceus_typed_expr(then_branch, ns);
      normalize_perceus_typed_expr(else_branch, ns);
    }
    TypedExprKind::Recur(items) | TypedExprKind::Do(items) | TypedExprKind::TupleLiteral { elements: items } => {
      for e in items {
        normalize_perceus_typed_expr(e, ns);
      }
    }
    TypedExprKind::ListLiteral { elem_ty, elements } | TypedExprKind::SetLiteral { elem_ty, elements } => {
      *elem_ty = expand_perceus_type_aliases_in_ns(elem_ty, ns);
      for e in elements {
        normalize_perceus_typed_expr(e, ns);
      }
    }
    TypedExprKind::MapLiteral { key_ty, val_ty, entries } => {
      *key_ty = expand_perceus_type_aliases_in_ns(key_ty, ns);
      *val_ty = expand_perceus_type_aliases_in_ns(val_ty, ns);
      for (k, v) in entries {
        normalize_perceus_typed_expr(k, ns);
        normalize_perceus_typed_expr(v, ns);
      }
    }
    TypedExprKind::CallDirect { args, .. } | TypedExprKind::CallProc { args, .. } => {
      for a in args {
        normalize_perceus_typed_expr(a, ns);
      }
    }
    TypedExprKind::CallDynamic { callee, args } => {
      normalize_perceus_typed_expr(callee, ns);
      for a in args {
        normalize_perceus_typed_expr(a, ns);
      }
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      normalize_perceus_typed_expr(receiver, ns);
      for a in args {
        normalize_perceus_typed_expr(a, ns);
      }
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      normalize_perceus_typed_expr(trait_ref, ns);
      normalize_perceus_typed_expr(receiver, ns);
      for a in args {
        normalize_perceus_typed_expr(a, ns);
      }
    }
    TypedExprKind::StructConstruct { struct_def, fields } => {
      if let Some(s) = struct_def {
        let mut cloned = (**s).clone();
        cloned.field_types = Arc::new(
          cloned
            .field_types
            .iter()
            .map(|ft| expand_perceus_type_aliases_in_ns(ft, ns))
            .collect(),
        );
        *s = Arc::new(cloned);
      }
      for (_, v) in fields {
        normalize_perceus_typed_expr(v, ns);
      }
    }
    TypedExprKind::StructFieldGet { target, .. } | TypedExprKind::TupleNth { tuple: target, .. } => {
      normalize_perceus_typed_expr(target, ns);
    }
    TypedExprKind::StructFieldUpdate { target, updates } => {
      normalize_perceus_typed_expr(target, ns);
      for u in updates {
        normalize_perceus_typed_expr(&mut u.value, ns);
      }
    }
    TypedExprKind::EnumConstruct { payloads, .. } => {
      for p in payloads {
        normalize_perceus_typed_expr(p, ns);
      }
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      normalize_perceus_typed_expr(scrutinee, ns);
      for arm in arms {
        if let calcit_core::typed_ir::TypedMatchPattern::Variant { bindings, .. } = &mut arm.pattern {
          for b in bindings {
            b.ty = expand_perceus_type_aliases_in_ns(&b.ty, ns);
          }
        }
        normalize_perceus_typed_expr(&mut arm.body, ns);
      }
    }
    TypedExprKind::DynBox { value, .. } | TypedExprKind::AnyBox { value, .. } => {
      normalize_perceus_typed_expr(value, ns);
    }
    TypedExprKind::AnyDowncast { boxed, target_ty, .. } => {
      *target_ty = expand_perceus_type_aliases_in_ns(target_ty, ns);
      normalize_perceus_typed_expr(boxed, ns);
    }
    TypedExprKind::Lambda(f) => normalize_perceus_typed_fn(f, ns),
    TypedExprKind::ResetRef { target, value } => {
      normalize_perceus_typed_expr(target, ns);
      normalize_perceus_typed_expr(value, ns);
    }
    _ => {}
  }
}

fn substitute_self_in_typed_fn(f: &mut calcit_core::typed_ir::TypedFn, concrete_self: &Arc<calcit_core::calcit::CalcitTypeAnnotation>) {
  for p in &mut f.params {
    p.ty = substitute_self_type_in_ann(&p.ty, concrete_self);
  }
  if let Some(rp) = &mut f.rest_param {
    rp.ty = substitute_self_type_in_ann(&rp.ty, concrete_self);
  }
  f.return_ty = substitute_self_type_in_ann(&f.return_ty, concrete_self);
  for e in &mut f.body {
    substitute_self_in_typed_expr(e, concrete_self);
  }
}

fn substitute_self_in_typed_expr(
  expr: &mut calcit_core::typed_ir::TypedExpr,
  concrete_self: &Arc<calcit_core::calcit::CalcitTypeAnnotation>,
) {
  use calcit_core::typed_ir::TypedExprKind;

  expr.ty = substitute_self_type_in_ann(&expr.ty, concrete_self);
  match &mut expr.kind {
    TypedExprKind::Let { binding, init, body } => {
      binding.ty = substitute_self_type_in_ann(&binding.ty, concrete_self);
      substitute_self_in_typed_expr(init, concrete_self);
      for e in body {
        substitute_self_in_typed_expr(e, concrete_self);
      }
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      substitute_self_in_typed_expr(cond, concrete_self);
      substitute_self_in_typed_expr(then_branch, concrete_self);
      substitute_self_in_typed_expr(else_branch, concrete_self);
    }
    TypedExprKind::Recur(items) | TypedExprKind::Do(items) | TypedExprKind::TupleLiteral { elements: items } => {
      for e in items {
        substitute_self_in_typed_expr(e, concrete_self);
      }
    }
    TypedExprKind::ListLiteral { elem_ty, elements } | TypedExprKind::SetLiteral { elem_ty, elements } => {
      *elem_ty = substitute_self_type_in_ann(elem_ty, concrete_self);
      for e in elements {
        substitute_self_in_typed_expr(e, concrete_self);
      }
    }
    TypedExprKind::MapLiteral { key_ty, val_ty, entries } => {
      *key_ty = substitute_self_type_in_ann(key_ty, concrete_self);
      *val_ty = substitute_self_type_in_ann(val_ty, concrete_self);
      for (k, v) in entries {
        substitute_self_in_typed_expr(k, concrete_self);
        substitute_self_in_typed_expr(v, concrete_self);
      }
    }
    TypedExprKind::CallDirect { args, .. }
    | TypedExprKind::CallProc { args, .. }
    | TypedExprKind::EnumConstruct { payloads: args, .. } => {
      for a in args {
        substitute_self_in_typed_expr(a, concrete_self);
      }
    }
    TypedExprKind::CallDynamic { callee, args } => {
      substitute_self_in_typed_expr(callee, concrete_self);
      for a in args {
        substitute_self_in_typed_expr(a, concrete_self);
      }
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      substitute_self_in_typed_expr(receiver, concrete_self);
      for a in args {
        substitute_self_in_typed_expr(a, concrete_self);
      }
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      substitute_self_in_typed_expr(trait_ref, concrete_self);
      substitute_self_in_typed_expr(receiver, concrete_self);
      for a in args {
        substitute_self_in_typed_expr(a, concrete_self);
      }
    }
    TypedExprKind::StructConstruct { fields, .. } => {
      for (_, v) in fields {
        substitute_self_in_typed_expr(v, concrete_self);
      }
    }
    TypedExprKind::StructFieldGet { target, .. } | TypedExprKind::TupleNth { tuple: target, .. } => {
      substitute_self_in_typed_expr(target, concrete_self);
    }
    TypedExprKind::StructFieldUpdate { target, updates } => {
      substitute_self_in_typed_expr(target, concrete_self);
      for u in updates {
        substitute_self_in_typed_expr(&mut u.value, concrete_self);
      }
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      substitute_self_in_typed_expr(scrutinee, concrete_self);
      for arm in arms {
        if let calcit_core::typed_ir::TypedMatchPattern::Variant { bindings, .. } = &mut arm.pattern {
          for b in bindings {
            b.ty = substitute_self_type_in_ann(&b.ty, concrete_self);
          }
        }
        substitute_self_in_typed_expr(&mut arm.body, concrete_self);
      }
    }
    TypedExprKind::DynBox { value, .. } | TypedExprKind::AnyBox { value, .. } => {
      substitute_self_in_typed_expr(value, concrete_self);
    }
    TypedExprKind::AnyDowncast { boxed, target_ty, .. } => {
      *target_ty = substitute_self_type_in_ann(target_ty, concrete_self);
      substitute_self_in_typed_expr(boxed, concrete_self);
    }
    TypedExprKind::Lambda(f) => substitute_self_in_typed_fn(f, concrete_self),
    TypedExprKind::ResetRef { target, value } => {
      substitute_self_in_typed_expr(target, concrete_self);
      substitute_self_in_typed_expr(value, concrete_self);
    }
    _ => {}
  }
}

fn resolve_impl_receiver_type_in_ns(
  def_name: &str,
  ns: &str,
  named_structs: &std::collections::HashMap<String, Arc<calcit_core::calcit::CalcitStructDef>>,
  named_enums: &std::collections::HashMap<String, Arc<calcit_core::calcit::CalcitEnumDef>>,
) -> Option<Arc<calcit_core::calcit::CalcitTypeAnnotation>> {
  use calcit_core::calcit::CalcitTypeAnnotation;

  let (type_short, _) = def_name.split_once(':')?;
  match type_short {
    "Number" => return Some(Arc::new(CalcitTypeAnnotation::Number)),
    "String" => return Some(Arc::new(CalcitTypeAnnotation::String)),
    "Bool" => return Some(Arc::new(CalcitTypeAnnotation::Bool)),
    "Tag" => return Some(Arc::new(CalcitTypeAnnotation::Tag)),
    "Nil" => return Some(Arc::new(CalcitTypeAnnotation::Nil)),
    "Unit" => return Some(Arc::new(CalcitTypeAnnotation::Unit)),
    _ => {
      if let Some(num_ty) = calcit_core::calcit::CalcitNumericRefinement::from_name(type_short) {
        return Some(Arc::new(CalcitTypeAnnotation::Numeric(num_ty)));
      }
    }
  }
  let qualified = format!("{ns}/{type_short}");
  if let Some(s) = named_structs.get(&qualified) {
    return Some(Arc::new(CalcitTypeAnnotation::struct_type(s.clone())));
  }
  if let Some(e) = named_enums.get(&qualified) {
    return Some(Arc::new(CalcitTypeAnnotation::enum_type(e.clone())));
  }
  if let Some((target_ns, target_def)) = calcit_core::program::resolve_type_name_in_ns(ns, type_short) {
    let imported_q = format!("{target_ns}/{target_def}");
    if let Some(s) = named_structs.get(&imported_q) {
      return Some(Arc::new(CalcitTypeAnnotation::struct_type(s.clone())));
    }
    if let Some(e) = named_enums.get(&imported_q) {
      return Some(Arc::new(CalcitTypeAnnotation::enum_type(e.clone())));
    }
    let imported_cand = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from(imported_q.as_str()), Arc::new(Vec::new())));
    let imported_exp = expand_perceus_type_aliases_in_ns(&imported_cand, &target_ns);
    if !Arc::ptr_eq(&imported_exp, &imported_cand) && imported_exp.as_ref() != imported_cand.as_ref() {
      return Some(imported_exp);
    }
  }
  let cand = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from(qualified.as_str()), Arc::new(Vec::new())));
  let expanded = expand_perceus_type_aliases_in_ns(&cand, ns);
  if !Arc::ptr_eq(&expanded, &cand) && expanded.as_ref() != cand.as_ref() {
    return Some(expanded);
  }
  None
}

fn is_self_type_ann(ty: &calcit_core::calcit::CalcitTypeAnnotation) -> bool {
  use calcit_core::calcit::CalcitTypeAnnotation;
  match ty {
    CalcitTypeAnnotation::TypeVar(v) => v.as_ref() == "Self",
    CalcitTypeAnnotation::TypeRef(n, _) => n.trim_start_matches('\'').trim_start_matches(':') == "Self",
    _ => false,
  }
}

fn infer_self_from_method_fn(
  f: &calcit_core::typed_ir::TypedFn,
  def_recv_fallback: Option<Arc<calcit_core::calcit::CalcitTypeAnnotation>>,
) -> Option<Arc<calcit_core::calcit::CalcitTypeAnnotation>> {
  let p0 = f.params.first()?;
  if !is_self_type_ann(p0.ty.as_ref())
    && !matches!(
      p0.ty.as_ref(),
      calcit_core::calcit::CalcitTypeAnnotation::Dynamic | calcit_core::calcit::CalcitTypeAnnotation::Never
    )
  {
    return Some(p0.ty.clone());
  }
  f.body
    .iter()
    .find_map(|e| find_concrete_local_type_in_expr(e, &p0.sym, p0.idx))
    .or(def_recv_fallback)
}

pub fn normalize_typed_program_for_perceus(program: &mut calcit_core::typed_ir::TypedProgram) {
  use calcit_core::typed_ir::{TypedDefKind, TypedExprKind};

  let mut named_structs = std::collections::HashMap::new();
  let mut named_enums = std::collections::HashMap::new();
  for (ns_arc, module) in &program.modules {
    let ns = ns_arc.as_ref();
    for (def_name, def) in &module.defs {
      match &def.kind {
        TypedDefKind::StructDef(s) => {
          named_structs.insert(format!("{ns}/{def_name}"), s.clone());
        }
        TypedDefKind::EnumDef(e) => {
          named_enums.insert(format!("{ns}/{def_name}"), e.clone());
        }
        _ => {}
      }
    }
  }

  for (ns_arc, module) in &mut program.modules {
    let ns = ns_arc.as_ref();
    for (def_name, def) in &mut module.defs {
      def.schema = expand_perceus_type_aliases_in_ns(&def.schema, ns);
      match &mut def.kind {
        TypedDefKind::Function(f) => {
          normalize_perceus_typed_fn(f, ns);
          if def_name.contains(":impl-") {
            let def_recv = resolve_impl_receiver_type_in_ns(def_name, ns, &named_structs, &named_enums);
            if let Some(concrete_self) = infer_self_from_method_fn(f, def_recv) {
              substitute_self_in_typed_fn(f, &concrete_self);
              def.schema = substitute_self_type_in_ann(&def.schema, &concrete_self);
            }
          }
        }
        TypedDefKind::GlobalRef { init, value_ty } => {
          *value_ty = expand_perceus_type_aliases_in_ns(value_ty, ns);
          normalize_perceus_typed_expr(init, ns);
        }
        TypedDefKind::StructDef(s) => {
          let mut cloned = (**s).clone();
          cloned.field_types = Arc::new(
            cloned
              .field_types
              .iter()
              .map(|ft| expand_perceus_type_aliases_in_ns(ft, ns))
              .collect(),
          );
          *s = Arc::new(cloned);
        }
        TypedDefKind::ImplDef(imp) => {
          let def_recv = resolve_impl_receiver_type_in_ns(def_name, ns, &named_structs, &named_enums);
          for (_, m_expr) in &mut imp.methods {
            normalize_perceus_typed_expr(m_expr, ns);
            if let TypedExprKind::Lambda(f) = &mut m_expr.kind
              && let Some(concrete_self) = infer_self_from_method_fn(f, def_recv.clone())
            {
              substitute_self_in_typed_fn(f, &concrete_self);
              m_expr.ty = substitute_self_type_in_ann(&m_expr.ty, &concrete_self);
            }
          }
        }
        TypedDefKind::Const(e) => normalize_perceus_typed_expr(e, ns),
        TypedDefKind::EnumDef(_) | TypedDefKind::TraitDef(_) => {}
      }
    }
  }
}

/// Validate static CLI target/world/boundary/output option combinations before loading or watching.
pub fn validate_wasm_cli_options(options: &WasmCliOptions, target: WasmTarget) -> Result<(), String> {
  let is_wasi = target == WasmTarget::Wasi;
  if is_wasi {
    if options.world == WasiWorld::Realtime && options.boundary != WasmBoundary::Component {
      return Err(
        "E_WASI_COMMAND: `--world realtime` requires `--boundary component`; WASI Preview 1 has no realtime component world".to_owned(),
      );
    }
    if options.world == WasiWorld::Http && options.boundary != WasmBoundary::Component {
      return Err("E_WASI_COMMAND: `--world http` requires `--boundary component`; WASI Preview 1 has no HTTP proxy world".to_owned());
    }
    if options.world == WasiWorld::Component && options.boundary != WasmBoundary::Component {
      return Err(
        "E_WASI_COMMAND: `--world component` requires `--boundary component`; WASI Preview 1 has no Component Model world".to_owned(),
      );
    }
    if options.emit_core && options.boundary != WasmBoundary::Component {
      return Err("E_WASM_TARGET: `--emit-core` requires `--boundary component`".to_owned());
    }
    if options.wasi_version.is_some() && (options.world != WasiWorld::Http || options.boundary != WasmBoundary::Component) {
      return Err("E_WASI_COMMAND: `--wasi-version` is only supported with `--world http` and `--boundary component`".to_owned());
    }
    if !options.compose.is_empty() && (options.emit_core || options.boundary != WasmBoundary::Component) {
      return Err(
        "E_WASI_COMPOSE: `--compose` requires WASI Component output (cannot be combined with `--emit-core` or `--boundary native`)"
          .to_owned(),
      );
    }
  } else {
    if options.emit_core {
      return Err("E_WASM_TARGET: `--emit-core` is only supported for `calcit wasi`".to_owned());
    }
    if options.wasi_version.is_some() {
      return Err("E_WASI_COMMAND: `--wasi-version` is only supported for `calcit wasi --world http`".to_owned());
    }
    if !options.compose.is_empty() {
      return Err("E_WASI_COMPOSE: `--compose` is only supported for `calcit wasi`".to_owned());
    }
  }
  if let Some(output_file) = options.output_file.as_deref()
    && (output_file.trim().is_empty()
      || output_file.ends_with('/')
      || output_file.ends_with('\\')
      || std::path::Path::new(output_file).is_dir())
  {
    return Err(format!(
      "E_WASM_TARGET: `--output` expects a file path such as `build/program.wasm`, got `{output_file}`; use `--emit-path` for a directory"
    ));
  }
  Ok(())
}

/// Resolve the destination `.wasm` file path for `options`.
pub fn resolved_wasm_output_path(options: &WasmCliOptions) -> PathBuf {
  if let Some(output_file) = options.output_file.as_deref() {
    PathBuf::from(output_file)
  } else {
    PathBuf::from(&options.emit_path).join("program.wasm")
  }
}

pub fn run(options: &WasmCliOptions, target: WasmTarget) -> Result<(), String> {
  run_with_snapshot_hooks(
    options,
    target,
    |_snapshot, _project_namespaces| Ok(()),
    |_snapshot, _project_namespaces| Ok(()),
  )
}

pub fn run_with_snapshot_hooks<F1, F2>(
  options: &WasmCliOptions,
  target: WasmTarget,
  before_entry: F1,
  after_advisories_reset: F2,
) -> Result<(), String>
where
  F1: FnOnce(&mut snapshot::Snapshot, &HashSet<String>) -> Result<(), String>,
  F2: FnOnce(&snapshot::Snapshot, &HashSet<String>) -> Result<(), String>,
{
  let is_wasi = target == WasmTarget::Wasi;
  let cmd_label = if is_wasi { "calcit wasi" } else { "calcit wasm" };
  validate_wasm_cli_options(options, target)?;

  let started_time = Instant::now();
  let core_snapshot = calcit_core::load_core_snapshot()?;
  let input_path = PathBuf::from(&options.input);
  calcit_core::validate_snapshot_path(&input_path)?;
  if !input_path.exists() {
    return Err(format!("{} does not exist", input_path.display()));
  }

  let mut content = fs::read_to_string(&input_path).map_err(|e| format!("Failed to read '{}': {e}", input_path.display()))?;
  strip_shebang(&mut content);
  let input_path_str = input_path.to_string_lossy().to_string();
  let data = cirru_edn::parse(&content).map_err(|e| {
    eprintln!("\nFailed to parse entry file '{}':", input_path.display());
    eprintln!("{e}");
    format!("Failed to parse entry file '{}'", input_path.display())
  })?;
  let mut snapshot = snapshot::load_snapshot_data(&data, &input_path_str)?;
  let project_namespaces: HashSet<String> = snapshot.files.keys().cloned().collect();
  let mut target_namespaces: HashSet<String> = project_namespaces.iter().filter(|ns| !ns.ends_with(".$meta")).cloned().collect();

  snapshot.select_entry(options.entry.as_deref())?;
  if options.entry.is_some() && !calcit_core::quiet_tool_output() {
    println!("running entry: {}", snapshot.active_entry_name());
  }

  let base_dir = input_path.parent().unwrap_or_else(|| std::path::Path::new("."));
  let module_folder = calcit_core::project_module_folder(base_dir);
  let required_module_target = if is_wasi {
    match options.world {
      WasiWorld::Command => snapshot::ModuleTarget::WasiCommand,
      WasiWorld::Http => snapshot::ModuleTarget::WasiHttp,
      WasiWorld::Realtime => snapshot::ModuleTarget::WasiRealtime,
      WasiWorld::Component => snapshot::ModuleTarget::WasiComponent,
    }
  } else {
    snapshot::ModuleTarget::Wasm
  };
  let module_paths = calcit_core::resolve_effective_module_paths(&snapshot.active_entry()?.modules, base_dir, &module_folder, false)?;
  let mut loaded_module_namespace_sets: Vec<HashSet<String>> = Vec::with_capacity(module_paths.len());
  let mut loaded_module_roots: BTreeSet<PathBuf> = BTreeSet::new();
  for module_path in &module_paths {
    let loaded_with_sources = calcit_core::load_module_with_sources(module_path, base_dir, &module_folder)?;
    for source_path in &loaded_with_sources.source_paths {
      if let Some(parent) = source_path.parent() {
        loaded_module_roots.insert(parent.to_path_buf());
      }
    }
    let loaded = loaded_with_sources.snapshot;
    if !snapshot::ModuleTarget::supports(&loaded.targets, required_module_target) {
      let declared = loaded
        .targets
        .iter()
        .map(|target| format!(":{}", target.as_str()))
        .collect::<Vec<_>>()
        .join(", ");
      return Err(format!(
        "[{}] module `{}` ({module_path}) declares `:targets` [{declared}], which does not support `:{}`",
        snapshot::MODULE_TARGET_INCOMPATIBLE_ERROR,
        loaded.package,
        required_module_target.as_str()
      ));
    }
    let module_namespaces: HashSet<String> = loaded.files.keys().filter(|ns| !ns.ends_with(".$meta")).cloned().collect();
    target_namespaces.extend(module_namespaces.iter().cloned());
    loaded_module_namespace_sets.push(module_namespaces);
    calcit_core::merge_project_module_files(&mut snapshot, &loaded, module_path)?;
  }

  before_entry(&mut snapshot, &project_namespaces)?;
  let selected_entry = snapshot.active_entry()?.clone();
  let init_fn = options.init_fn.as_deref().unwrap_or(&selected_entry.init_fn);
  let reload_fn = options.reload_fn.as_deref().unwrap_or(&selected_entry.reload_fn);
  let (init_ns, init_def) = util::string::extract_ns_def(init_fn)?;
  let (reload_ns, reload_def) = util::string::extract_ns_def(reload_fn)?;

  for (namespace, file) in core_snapshot.files {
    snapshot.files.entry(namespace).or_insert(file);
  }
  runner::preprocess::set_project_namespaces(&project_namespaces);
  drop(runner::preprocess::take_advisories());
  after_advisories_reset(&snapshot, &project_namespaces)?;

  program::configure_include_base_dir(Some(base_dir.to_path_buf()));
  {
    let mut prgm = program::PROGRAM_CODE_DATA.write().expect("open program data");
    *prgm = program::extract_program_data(&snapshot)?;
  }
  program::clear_runtime_caches_for_reload(Arc::from(init_ns.as_str()), Arc::from(reload_ns.as_str()), true)?;

  let _perceus_ref_safe_guard = runner::preprocess::PerceusRefSafeModeGuard::enabled();
  let bootstrap_warnings = RefCell::new(Vec::new());
  let call_stack = CallStackList::default();
  runner::preprocess::ensure_ns_def_compiled(
    calcit_core::calcit::CORE_NS,
    calcit_core::calcit::BUILTIN_IMPLS_ENTRY,
    &bootstrap_warnings,
    &call_stack,
  )
  .map_err(|e| e.msg)?;

  let code_head_is = |code: &cirru_parser::Cirru, heads: &[&str]| -> bool {
    let inner = match code {
      cirru_parser::Cirru::List(items) if matches!(items.first(), Some(cirru_parser::Cirru::Leaf(h)) if h.as_ref() == "quote") => {
        items.get(1).unwrap_or(code)
      }
      other => other,
    };
    matches!(
      inner,
      cirru_parser::Cirru::List(items)
        if matches!(items.first(), Some(cirru_parser::Cirru::Leaf(head)) if heads.contains(&head.as_ref()))
    )
  };

  let is_realtime_wasi = is_wasi && options.world == WasiWorld::Realtime;
  let is_component_world = is_wasi && options.world == WasiWorld::Component;
  let is_freestanding_component = !is_wasi && options.boundary == WasmBoundary::Component;
  let entry_package_namespaces: HashSet<String> = if project_namespaces.contains(&init_ns) {
    project_namespaces
      .iter()
      .filter(|ns| !ns.ends_with(".$meta") && ns.split('.').next() == init_ns.split('.').next())
      .cloned()
      .collect()
  } else if let Some(module_namespaces) = loaded_module_namespace_sets.iter().find(|set| set.contains(&init_ns)) {
    module_namespaces
      .iter()
      .filter(|ns| ns.split('.').next() == init_ns.split('.').next())
      .cloned()
      .collect()
  } else {
    HashSet::from([init_ns.clone()])
  };
  let is_entry_pkg_ns = |ns: &str| -> bool { entry_package_namespaces.contains(ns) };

  // Compute transitively imported project/module namespaces reachable from `init_ns` and `reload_ns`,
  // skipping unimported negative-test or unrelated namespaces in multi-namespace snapshots.
  let mut reachable_namespaces: HashSet<String> = HashSet::new();
  let mut ns_queue: Vec<String> = Vec::new();
  for seed_ns in [&init_ns, &reload_ns] {
    if target_namespaces.contains(seed_ns.as_str()) && reachable_namespaces.insert(seed_ns.to_string()) {
      ns_queue.push(seed_ns.to_string());
    }
  }
  let is_http_wasi = is_wasi && options.world == WasiWorld::Http;
  let is_component_wasi = is_wasi && options.boundary == WasmBoundary::Component;
  if is_realtime_wasi || is_component_world || is_http_wasi || is_freestanding_component {
    let seed_heads: &[&str] = if is_realtime_wasi || is_component_world || is_http_wasi {
      &["defwasm-export", "defwasm-import"]
    } else {
      &["defwasm-export"]
    };
    for ns in &target_namespaces {
      if is_entry_pkg_ns(ns)
        && let Some(file) = snapshot.files.get(ns)
        && file.defs.values().any(|entry| code_head_is(&entry.code, seed_heads))
        && reachable_namespaces.insert(ns.clone())
      {
        ns_queue.push(ns.clone());
      }
    }
  }
  while let Some(cur_ns) = ns_queue.pop() {
    if let Some(file) = snapshot.files.get(&cur_ns)
      && let Ok(imports) = program::extract_import_map(&file.ns.code, &cur_ns)
    {
      for rule in imports.values() {
        let imported_ns = match rule.as_ref() {
          program::ImportRule::NsAs(ns) | program::ImportRule::NsReferDef(ns, _) | program::ImportRule::NsDefault(ns) => ns.as_ref(),
        };
        if target_namespaces.contains(imported_ns) && reachable_namespaces.insert(imported_ns.to_owned()) {
          ns_queue.push(imported_ns.to_owned());
        }
      }
    }
  }

  let export_all_entry_ns = !is_wasi && options.boundary == WasmBoundary::Native;
  let check_warnings = RefCell::new(Vec::new());
  type Pass1Deferred = (Vec<(String, String)>, Vec<(String, String)>, Vec<(String, String, Option<String>)>);
  let (preprocess_res, mut visited_defs) = runner::preprocess::with_visited_defs_trace(|| -> Result<Pass1Deferred, String> {
    runner::preprocess::ensure_ns_def_compiled(&init_ns, &init_def, &check_warnings, &call_stack).map_err(|failure| {
      let headline = failure.headline();
      let _ = call_stack::display_stack_with_docs(&headline, &failure.stack, failure.location.as_ref(), failure.hint.as_deref());
      format!("WASM preprocessing failed for {init_ns}/{init_def}: {headline}")
    })?;
    if export_all_entry_ns {
      runner::preprocess::ensure_ns_def_compiled(&reload_ns, &reload_def, &check_warnings, &call_stack).map_err(|failure| {
        let headline = failure.headline();
        let _ = call_stack::display_stack_with_docs(&headline, &failure.stack, failure.location.as_ref(), failure.hint.as_deref());
        format!("WASM preprocessing failed for {reload_ns}/{reload_def}: {headline}")
      })?;
    }

    // Pass 1: preprocess `init_fn`, `reload_fn` (when native), and explicit export/import roots.
    let mut pass1_roots: Vec<(String, String)> = Vec::new();
    let mut deferred_nominals: Vec<(String, String)> = Vec::new();
    let mut deferred_impls: Vec<(String, String, Option<String>)> = Vec::new();
    let mut ordered_namespaces: Vec<&String> = reachable_namespaces.iter().collect();
    ordered_namespaces.sort();
    for ns in &ordered_namespaces {
      let is_entry_ns = ns.as_str() == init_ns.as_str();
      let allow_export_root =
        (!is_realtime_wasi && !is_component_world && !is_http_wasi && !is_freestanding_component) || is_entry_pkg_ns(ns);
      let allow_import_root = is_component_wasi && is_entry_pkg_ns(ns);
      let mut def_names = program::list_source_def_names(ns);
      def_names.sort();
      for def_name in &def_names {
        let entry_opt = snapshot.files.get(ns.as_str()).and_then(|f| {
          let key: &str = def_name;
          f.defs.get(key)
        });
        if entry_opt.is_some_and(|entry| code_head_is(&entry.code, &["deftype"])) {
          continue;
        }
        if entry_opt.is_some_and(|entry| code_head_is(&entry.code, &["defimpl"])) {
          let target_sym = match entry_opt.map(|e| &e.code) {
            Some(cirru_parser::Cirru::List(items)) => match items.get(1) {
              Some(cirru_parser::Cirru::Leaf(s)) => Some(s.to_string()),
              _ => None,
            },
            _ => None,
          };
          deferred_impls.push((ns.to_string(), def_name.to_string(), target_sym));
          continue;
        }
        // Only freestanding `calcit wasm --boundary native` exports every `defn` in `init_ns`.
        // WASI (`command`, `http`, `realtime`) and Component builds trace from `init_fn`,
        // synthetic test/example roots, and explicit `defwasm-export` / Component entry-package `defwasm-import` roots.
        let is_synthetic_test_def = def_name.starts_with("&calcit:test:") || def_name.as_ref() == "&calcit:check-examples";
        let should_preprocess_root = (export_all_entry_ns && is_entry_ns)
          || is_synthetic_test_def
          || entry_opt.is_some_and(|entry| {
            (allow_export_root && code_head_is(&entry.code, &["defwasm-export"]))
              || (allow_import_root && code_head_is(&entry.code, &["defwasm-import"]))
          });
        if !should_preprocess_root {
          if entry_opt.is_some_and(|entry| code_head_is(&entry.code, &["defstruct", "defenum", "deftrait"])) {
            deferred_nominals.push((ns.to_string(), def_name.to_string()));
          }
          continue;
        }
        pass1_roots.push((ns.to_string(), def_name.to_string()));
        runner::preprocess::ensure_ns_def_compiled(ns, def_name, &check_warnings, &call_stack).map_err(|failure| {
          let headline = failure.headline();
          let _ = call_stack::display_stack_with_docs(&headline, &failure.stack, failure.location.as_ref(), failure.hint.as_deref());
          format!("WASM preprocessing failed for {ns}/{def_name}: {headline}")
        })?;
      }
    }
    Ok((pass1_roots, deferred_nominals, deferred_impls))
  });
  let (pass1_roots, deferred_nominals, deferred_impls) = preprocess_res?;
  visited_defs.insert(format!("{init_ns}/{init_def}"));
  for (ns, def_name) in pass1_roots {
    visited_defs.insert(format!("{ns}/{def_name}"));
  }
  // Pass 2: fixed-point preprocess nominal `defstruct`/`defenum`/`deftrait` definitions referenced
  // in the schema or body of any visited definition (e.g. parameter-only structs on `defwasm-export`
  // boundaries), and `defimpl` blocks whose target type is already visited (or a core type),
  // avoiding pulling unreachable `defenum`/`defstruct` definitions (e.g. negative test fixtures) into Typed Core IR.
  fn collect_cirru_leaf_syms(node: &cirru_parser::Cirru, out: &mut HashSet<String>) {
    match node {
      cirru_parser::Cirru::Leaf(s) => {
        out.insert(s.to_string());
      }
      cirru_parser::Cirru::List(items) => {
        for item in items {
          collect_cirru_leaf_syms(item, out);
        }
      }
    }
  }
  fn collect_type_annotation_syms(ann: &calcit_core::calcit::CalcitTypeAnnotation, out: &mut HashSet<String>) {
    use calcit_core::calcit::CalcitTypeAnnotation;
    match ann {
      CalcitTypeAnnotation::TypeRef(name, args) => {
        out.insert(name.to_string());
        for a in args.iter() {
          collect_type_annotation_syms(a, out);
        }
      }
      CalcitTypeAnnotation::List(t)
      | CalcitTypeAnnotation::Set(t)
      | CalcitTypeAnnotation::Ref(t, _)
      | CalcitTypeAnnotation::Variadic(t)
      | CalcitTypeAnnotation::Nullable(t)
      | CalcitTypeAnnotation::JsPromise(t) => collect_type_annotation_syms(t, out),
      CalcitTypeAnnotation::Map(k, v) => {
        collect_type_annotation_syms(k, out);
        collect_type_annotation_syms(v, out);
      }
      CalcitTypeAnnotation::Tuple(ts) => {
        for t in ts.iter() {
          collect_type_annotation_syms(t, out);
        }
      }
      CalcitTypeAnnotation::Fn(fn_ann) => {
        for a in &fn_ann.arg_types {
          collect_type_annotation_syms(a, out);
        }
        if let Some(rest) = &fn_ann.rest_type {
          collect_type_annotation_syms(rest, out);
        }
        collect_type_annotation_syms(&fn_ann.return_type, out);
      }
      CalcitTypeAnnotation::Struct(s, args) => {
        out.insert(s.name.to_string());
        for a in args.iter() {
          collect_type_annotation_syms(a, out);
        }
      }
      CalcitTypeAnnotation::Enum(e, args) => {
        out.insert(e.name().to_string());
        for a in args.iter() {
          collect_type_annotation_syms(a, out);
        }
      }
      CalcitTypeAnnotation::StructDef(s) => {
        out.insert(s.name.to_string());
      }
      CalcitTypeAnnotation::EnumDef(e) => {
        out.insert(e.name().to_string());
      }
      CalcitTypeAnnotation::DynTrait(tr) => {
        out.insert(tr.name.to_string());
      }
      CalcitTypeAnnotation::TraitSet(trs) => {
        for tr in trs.iter() {
          out.insert(tr.name.to_string());
        }
      }
      _ => {}
    }
  }
  let mut scanned_for_nominals: HashSet<String> = HashSet::new();
  let mut referenced_type_syms: HashSet<String> = HashSet::new();
  let mut pending_nominals = deferred_nominals;
  let mut pending_impls = deferred_impls;
  loop {
    for fqn in &visited_defs {
      if !scanned_for_nominals.insert(fqn.clone()) {
        continue;
      }
      if let Some((ns, def_name)) = fqn.rsplit_once('/')
        && let Some(entry) = snapshot.files.get(ns).and_then(|f| f.defs.get(def_name))
      {
        collect_type_annotation_syms(entry.schema.as_ref(), &mut referenced_type_syms);
        collect_cirru_leaf_syms(&entry.code, &mut referenced_type_syms);
      }
    }

    let mut ready_defs: Vec<(String, String)> = Vec::new();
    let mut still_pending_nominals: Vec<(String, String)> = Vec::new();
    for (ns, def_name) in pending_nominals {
      let fqn = format!("{ns}/{def_name}");
      if visited_defs.contains(&fqn) {
        continue;
      }
      let is_referenced = referenced_type_syms.contains(&fqn)
        || referenced_type_syms.contains(&def_name)
        || referenced_type_syms
          .iter()
          .any(|sym| sym.rsplit_once('/').is_some_and(|(_, d)| d == def_name));
      if is_referenced {
        ready_defs.push((ns, def_name));
      } else {
        still_pending_nominals.push((ns, def_name));
      }
    }

    let mut still_pending_impls: Vec<(String, String, Option<String>)> = Vec::new();
    for (ns, def_name, target_sym) in pending_impls {
      let is_target_reachable = match target_sym.as_deref() {
        None => true,
        Some(sym) => {
          matches!(
            sym,
            "Number"
              | "String"
              | "Bool"
              | "Tag"
              | "Nil"
              | "Unit"
              | "List"
              | "Map"
              | "Set"
              | "Tuple"
              | "Buffer"
              | "Option"
              | "Result"
              | "FsPath"
          ) || visited_defs.contains(sym)
            || visited_defs.contains(&format!("{ns}/{sym}"))
            || visited_defs.iter().any(|fqn| fqn.rsplit_once('/').is_some_and(|(_, d)| d == sym))
        }
      };
      if is_target_reachable {
        ready_defs.push((ns, def_name));
      } else {
        still_pending_impls.push((ns, def_name, target_sym));
      }
    }
    if ready_defs.is_empty() {
      break;
    }
    let (pass2_res, newly_visited) = runner::preprocess::with_visited_defs_trace(|| -> Result<(), String> {
      for (ns, def_name) in &ready_defs {
        runner::preprocess::ensure_ns_def_compiled(ns, def_name, &check_warnings, &call_stack).map_err(|failure| {
          let headline = failure.headline();
          let _ = call_stack::display_stack_with_docs(&headline, &failure.stack, failure.location.as_ref(), failure.hint.as_deref());
          format!("WASM preprocessing failed for {ns}/{def_name}: {headline}")
        })?;
      }
      Ok(())
    });
    pass2_res?;
    for (ns, def_name) in ready_defs {
      visited_defs.insert(format!("{ns}/{def_name}"));
    }
    visited_defs.extend(newly_visited);
    pending_nominals = still_pending_nominals;
    pending_impls = still_pending_impls;
  }
  if export_all_entry_ns {
    visited_defs.insert(format!("{reload_ns}/{reload_def}"));
  } else {
    // Preprocess `reload_fn` and remaining uncompiled definitions in `init_ns` AFTER tracing
    // `visited_defs` so unreachable sibling `defn`s still receive ordinary preprocessing checks
    // without polluting `visited_defs` or short-circuiting `with_visited_defs_trace` caching.
    runner::preprocess::ensure_ns_def_compiled(&reload_ns, &reload_def, &check_warnings, &call_stack).map_err(|failure| {
      let headline = failure.headline();
      let _ = call_stack::display_stack_with_docs(&headline, &failure.stack, failure.location.as_ref(), failure.hint.as_deref());
      format!("Failed to preprocess `{reload_ns}/{reload_def}`: {headline}")
    })?;
    let mut entry_def_names = program::list_source_def_names(&init_ns);
    entry_def_names.sort();
    for def_name in &entry_def_names {
      let entry_opt = snapshot.files.get(&init_ns).and_then(|f| {
        let key: &str = def_name;
        f.defs.get(key)
      });
      if entry_opt.is_some_and(|entry| code_head_is(&entry.code, &["deftype"])) {
        continue;
      }
      runner::preprocess::ensure_ns_def_compiled(&init_ns, def_name, &check_warnings, &call_stack).map_err(|failure| {
        let headline = failure.headline();
        let _ = call_stack::display_stack_with_docs(&headline, &failure.stack, failure.location.as_ref(), failure.hint.as_deref());
        format!("Failed to preprocess `{init_ns}/{def_name}`: {headline}")
      })?;
    }
  }

  // Also include any project namespace reached only after macro expansion.
  for fqn in &visited_defs {
    if let Some((ns, _)) = fqn.rsplit_once('/')
      && target_namespaces.contains(ns)
    {
      reachable_namespaces.insert(ns.to_owned());
    }
  }

  let include_core = project_namespaces.contains(calcit_core::calcit::CORE_NS);
  let (blocking_advisories, advisories) = runner::preprocess::split_blocking_advisories(runner::preprocess::take_advisories());
  check_warnings.borrow_mut().extend(blocking_advisories);
  let warnings: Vec<LocatedWarning> = check_warnings
    .into_inner()
    .into_iter()
    .filter(|w| include_core || w.location().ns.as_ref() != calcit_core::calcit::CORE_NS)
    .collect();
  if !warnings.is_empty() {
    eprintln!("\n{} ({} errors)", "Errors:".red(), warnings.len());
    LocatedWarning::print_list(&warnings);
    return Err(format!("Found {} error(s) during preprocessing", warnings.len()));
  }
  let advisories: Vec<LocatedWarning> = advisories
    .into_iter()
    .filter(|w| include_core || w.location().ns.as_ref() != calcit_core::calcit::CORE_NS)
    .collect();
  if !advisories.is_empty() {
    eprintln!("\n{} ({} notes, the check still passes)", "Notes:".yellow(), advisories.len());
    LocatedWarning::print_list(&advisories);
  }

  let compiled = program::clone_entry_compiled_program_snapshot()?;
  let retained_defs_filter = if export_all_entry_ns { None } else { Some(&visited_defs) };
  crate::validate_perceus_target_in_program(&compiled, &reachable_namespaces, retained_defs_filter, &init_ns, &init_def, is_wasi)?;
  let mut typed_program = calcit_core::typed_ir::lower_compiled_program(&compiled, Some(&reachable_namespaces))?;
  let mut reachability_roots: Vec<(String, String)> = vec![(init_ns.clone(), init_def.clone())];
  for (ns, module) in &typed_program.modules {
    let is_entry_ns = ns.as_ref() == init_ns.as_str();
    let allow_import_retain = is_component_wasi && is_entry_pkg_ns(ns.as_ref());
    let file_opt = snapshot.files.get(ns.as_ref());
    for def_name in module.defs.keys() {
      if def_name.contains(":impl-") {
        continue;
      }
      let is_root = (export_all_entry_ns && is_entry_ns)
        || def_name.starts_with("&calcit:test:")
        || def_name.as_ref() == "&calcit:check-examples"
        || visited_defs.contains(&format!("{ns}/{def_name}"))
        || file_opt.and_then(|file| file.defs.get(def_name.as_ref())).is_some_and(|e| {
          code_head_is(&e.code, &["defwasm-export"]) || (allow_import_retain && code_head_is(&e.code, &["defwasm-import"]))
        });
      if is_root {
        reachability_roots.push((ns.to_string(), def_name.to_string()));
      }
    }
  }
  let root_refs: Vec<(&str, &str)> = reachability_roots.iter().map(|(n, d)| (n.as_str(), d.as_str())).collect();
  let reachable_typed_defs = calcit_core::typed_ir::collect_reachable_typed_defs(&typed_program, &root_refs);
  for (ns, module) in &mut typed_program.modules {
    let is_entry_ns = ns.as_ref() == init_ns.as_str();
    let allow_import_retain = is_component_wasi && is_entry_pkg_ns(ns.as_ref());
    let file_opt = snapshot.files.get(ns.as_ref());
    module.defs.retain(|def_name, _| {
      if file_opt
        .and_then(|file| file.defs.get(def_name.as_ref()))
        .is_some_and(|e| code_head_is(&e.code, &["deftype", "defmacro"]))
      {
        return false;
      }
      if (export_all_entry_ns && is_entry_ns)
        || (def_name.contains(":impl-") && reachable_typed_defs.contains(&(ns.clone(), def_name.clone())))
        || def_name.starts_with("&calcit:test:")
        || def_name.as_ref() == "&calcit:check-examples"
      {
        return true;
      }
      let fqn = format!("{ns}/{def_name}");
      if visited_defs.contains(&fqn) {
        return true;
      }
      file_opt.and_then(|file| file.defs.get(def_name.as_ref())).is_some_and(|e| {
        code_head_is(&e.code, &["defwasm-export"]) || (allow_import_retain && code_head_is(&e.code, &["defwasm-import"]))
      })
    });
  }
  normalize_typed_program_for_perceus(&mut typed_program);

  let wasi_dep_prefix = if is_wasi && options.world == WasiWorld::Command {
    "E_WASI_COMMAND: "
  } else {
    ""
  };
  let (_lint_report, lint_errors) = calcit_core::typed_ir_lint::lint_typed_program(&typed_program);
  if !lint_errors.is_empty() {
    let details = lint_errors
      .iter()
      .map(|err| format!("{} [{}]: {}", err.owner, err.kind, err.message))
      .collect::<Vec<_>>()
      .join("\n  - ");
    return Err(format!(
      "{wasi_dep_prefix}{cmd_label} rejected unsupported host or untyped construct(s) in Typed Core IR ({} error(s)):\n  - {}",
      lint_errors.len(),
      details
    ));
  }

  let audit = calcit_core::typed_ir::audit_static_core_ir(&typed_program);
  if !audit.is_clean_static_core() {
    let mut details = Vec::new();
    for item in &audit.js_host_boundary_expressions {
      details.push(format!("{item} [js-host-boundary]: JS/host boundary construct"));
    }
    for item in &audit.opaque_expressions {
      details.push(format!("{item} [opaque-node]: unsupported opaque construct"));
    }
    for item in &audit.dynamic_expressions {
      details.push(format!("{item} [dynamic-leakage]: untyped Dynamic expression"));
    }
    return Err(format!(
      "{wasi_dep_prefix}{cmd_label} requires portable Static Core IR ({} unsupported construct(s)):\n  - {}",
      details.len(),
      details.join("\n  - ")
    ));
  }

  let mut wasm_bytes = crate::emit_perceus_wasm_module(
    &typed_program,
    &crate::PerceusWasmOptions {
      entry: Some((init_ns, init_def)),
      wasi: is_wasi,
      boundary: options.boundary,
      world: options.world,
      wasi_version: options.wasi_version.unwrap_or_default(),
      emit_core: options.emit_core,
      entry_package_namespaces: Some(entry_package_namespaces),
      ..Default::default()
    },
  )
  .map_err(|err| format!("{cmd_label} failed: {err}"))?;

  if is_wasi && options.boundary == WasmBoundary::Component && !options.emit_core {
    let mut compose_providers: BTreeMap<String, crate::component_compose::WasiComponentProvider> = BTreeMap::new();
    for mod_root in &loaded_module_roots {
      for (iface, provider) in crate::component_compose::discover_verified_wasi_components_from_deps(mod_root)? {
        compose_providers.insert(iface, provider);
      }
    }
    for (iface, provider) in crate::component_compose::discover_verified_wasi_components_from_deps(base_dir)? {
      compose_providers.insert(iface, provider);
    }
    for (iface, path) in &options.compose {
      compose_providers.insert(
        iface.clone(),
        crate::component_compose::WasiComponentProvider {
          path: path.clone(),
          sha256: None,
        },
      );
    }
    if !compose_providers.is_empty() {
      wasm_bytes = crate::component_compose::compose_verified_wasi_components(wasm_bytes, &compose_providers)?;
    }
  }

  let duration_ms = Instant::now().duration_since(started_time).as_micros() as f64 / 1000.0;
  if options.check_only {
    println!("\n{} {}", "✓ Check passed".green().bold(), format!("({duration_ms}ms)").dimmed());
    return Ok(());
  }

  let out_path = resolved_wasm_output_path(options);
  if let Some(parent) = out_path.parent()
    && !parent.as_os_str().is_empty()
  {
    fs::create_dir_all(parent).map_err(|e| format!("Failed to create output directory '{}': {e}", parent.display()))?;
  }
  write_wasm_output_atomically(&out_path, &wasm_bytes)?;
  println!("emitted: {} ({} bytes, {duration_ms}ms)", out_path.display(), wasm_bytes.len());
  Ok(())
}

fn write_wasm_output_atomically(out_path: &std::path::Path, wasm_bytes: &[u8]) -> Result<(), String> {
  let parent = out_path
    .parent()
    .filter(|p| !p.as_os_str().is_empty())
    .unwrap_or_else(|| std::path::Path::new("."));
  let file_name = out_path.file_name().and_then(|n| n.to_str()).unwrap_or("program.wasm");
  let tmp_path = parent.join(format!(".{file_name}.tmp.{}", std::process::id()));
  if fs::write(&tmp_path, wasm_bytes).is_ok() {
    if fs::rename(&tmp_path, out_path).is_ok() {
      return Ok(());
    }
    let _ = fs::remove_file(&tmp_path);
  }
  fs::write(out_path, wasm_bytes).map_err(|e| format!("Failed to write WebAssembly module '{}': {e}", out_path.display()))
}
