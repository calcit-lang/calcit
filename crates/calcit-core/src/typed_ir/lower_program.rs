//! Program-, module-, definition-, impl-, and function-level lowering.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use cirru_edn::EdnTag;

use crate::calcit::{
  CALCIT_INTERNAL_NS, CORE_NS, Calcit, CalcitArgLabel, CalcitEnumDef, CalcitFn, CalcitFnArgs, CalcitFnTypeAnnotation, CalcitImpl,
  CalcitImport, CalcitList, CalcitLocal, CalcitProc, CalcitStructDef, CalcitSyntax, CalcitTrait, CalcitTypeAnnotation, DYNAMIC_TYPE,
};
use crate::js_ffi_source::parse_js_source;
use crate::program;
use crate::snapshot::{WasmExportBinding, parse_ffi_target, parse_wasm_export_binding};

use super::ast::{
  TypedDef, TypedDefKind, TypedEffects, TypedExportKind, TypedExpr, TypedExprKind, TypedFn, TypedImplDef, TypedJsHostOp, TypedLiteral,
  TypedMatchPattern, TypedModule, TypedParam, TypedProgram, TypedTypeValue,
};
use super::call_inference::lookup_import_type_by_ns_def;
use super::lower_expr::lower_expr;
use super::lower_nominal::{
  coerce_expr_to_expected_type, coerce_non_tail_statements_to_unit, collect_type_var_bindings, lookup_trait_method_type,
  resolve_trait_def_from_expr,
};
use super::{LoweringGenericsGuard, LoweringNsGuard, normalize_lexical_type_vars, qualify_schema_type_refs_in_ns};

fn is_defmacro_calcit(code: &Calcit) -> bool {
  match code {
    Calcit::Macro { .. } | Calcit::Syntax(CalcitSyntax::Defmacro, _) => true,
    Calcit::Thunk(thunk) => is_defmacro_calcit(thunk.get_code()),
    Calcit::List(items) => match items.first() {
      Some(Calcit::Syntax(CalcitSyntax::Defmacro, _)) => true,
      Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "defmacro" => true,
      Some(Calcit::Import(CalcitImport { ns, def, .. })) if ns.as_ref() == CORE_NS && def.as_ref() == "defmacro" => true,
      Some(Calcit::Syntax(CalcitSyntax::Quote, _)) => items.get(1).is_some_and(is_defmacro_calcit),
      Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "quote" => items.get(1).is_some_and(is_defmacro_calcit),
      Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "def" => items.get(2).is_some_and(is_defmacro_calcit),
      Some(Calcit::Import(CalcitImport { ns, def, .. })) if ns.as_ref() == CORE_NS && def.as_ref() == "def" => {
        items.get(2).is_some_and(is_defmacro_calcit)
      }
      _ => false,
    },
    _ => false,
  }
}

fn is_compile_time_only_def(ns: &str, def_name: &str, entry: &program::CompiledDef) -> bool {
  matches!(entry.kind, program::CompiledDefKind::Macro | program::CompiledDefKind::Syntax)
    || is_defmacro_calcit(&entry.preprocessed_code)
    || entry.source_code.as_ref().is_some_and(is_defmacro_calcit)
    || entry
      .source_code
      .as_ref()
      .and_then(crate::calcit::type_annotation::type_alias_from_code)
      .is_some()
    || crate::calcit::type_annotation::type_alias_from_code(&entry.preprocessed_code).is_some()
    || crate::calcit::type_annotation::is_type_alias_definition(&format!("{ns}/{def_name}"))
    || program::lookup_def_code(ns, def_name)
      .is_some_and(|code| is_defmacro_calcit(&code) || crate::calcit::type_annotation::type_alias_from_code(&code).is_some())
}

pub(super) fn core_io_print_schema() -> Arc<CalcitTypeAnnotation> {
  let t_var = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")));
  let mut features = HashSet::new();
  features.insert(EdnTag::new("io"));
  Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
    open_reason: Default::default(),
    cases: Default::default(),
    guard: None,
    runtime_arity: None,
    generics: Arc::new(vec![Arc::from("T")]),
    where_bounds: Arc::new(vec![]),
    arg_types: vec![],
    return_type: Arc::new(CalcitTypeAnnotation::Unit),
    fn_kind: crate::calcit::SchemaKind::Fn,
    rest_type: Some(t_var),
    features: Arc::new(features),
  })))
}

fn encode_type_alias_for_external_schemas(
  ns: &str,
  alias: &crate::calcit::type_annotation::TypeAliasDecl,
) -> Arc<CalcitTypeAnnotation> {
  let var_args: Vec<Arc<CalcitTypeAnnotation>> = alias
    .generics
    .iter()
    .map(|g| Arc::new(CalcitTypeAnnotation::TypeVar(g.clone())))
    .collect();
  let expanded_body = alias.expand(ns, &var_args);
  let qualified_body = qualify_schema_type_refs_in_ns(&normalize_lexical_type_vars(&expanded_body), ns);
  let normalized_generics: Vec<Arc<str>> = alias
    .generics
    .iter()
    .map(|g| Arc::from(crate::calcit::type_annotation::source_type_variable(g).trim_start_matches('\'')))
    .collect();
  Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
    open_reason: Default::default(),
    cases: Default::default(),
    guard: None,
    runtime_arity: None,
    generics: Arc::new(normalized_generics),
    where_bounds: Arc::new(vec![]),
    arg_types: vec![],
    return_type: qualified_body,
    fn_kind: crate::calcit::SchemaKind::Fn,
    rest_type: None,
    features: Arc::new(HashSet::new()),
  })))
}

pub(super) fn qualify_struct_def_in_ns(raw: &CalcitStructDef, ns: &str, def_name: &str) -> Arc<CalcitStructDef> {
  let mut cloned = if raw.definition_ref.is_some() {
    raw.clone()
  } else {
    raw.clone().with_definition_ref(ns, def_name)
  };
  cloned.field_types = Arc::new(
    cloned
      .field_types
      .iter()
      .map(|ft| qualify_schema_type_refs_in_ns(&normalize_lexical_type_vars(ft), ns))
      .collect(),
  );
  Arc::new(cloned)
}

pub(super) fn qualify_enum_def_in_ns(raw: &CalcitEnumDef, ns: &str, def_name: &str) -> Arc<CalcitEnumDef> {
  let mut mapped = raw.map_payload_types(|pt| qualify_schema_type_refs_in_ns(&normalize_lexical_type_vars(pt), ns));
  if mapped.definition_ref().is_none() {
    mapped = mapped.with_definition_ref(ns, def_name);
  }
  Arc::new(mapped)
}

pub(super) fn qualify_trait_def_in_ns(raw: &CalcitTrait, ns: &str, def_name: &str) -> Arc<CalcitTrait> {
  let mut cloned = if raw.definition_ref.is_some() {
    raw.clone()
  } else {
    raw.clone().with_definition_ref(ns, def_name)
  };
  cloned.method_types = Arc::new(
    cloned
      .method_types
      .iter()
      .map(|mt| qualify_schema_type_refs_in_ns(&normalize_lexical_type_vars(mt), ns))
      .collect(),
  );
  Arc::new(cloned)
}

fn resolve_type_slots_in_slice(
  items: &[Arc<CalcitTypeAnnotation>],
  visiting_slots: &mut Vec<Arc<str>>,
  depth: usize,
) -> Option<Vec<Arc<CalcitTypeAnnotation>>> {
  let mut changed = false;
  let mut out = Vec::with_capacity(items.len());
  for item in items {
    let next = resolve_type_slots_in_type_inner(item, visiting_slots, depth);
    if !Arc::ptr_eq(&next, item) {
      changed = true;
    }
    out.push(next);
  }
  changed.then_some(out)
}

fn resolve_type_slots_in_trait_def(trait_def: &Arc<CalcitTrait>, visiting_slots: &mut Vec<Arc<str>>, depth: usize) -> Arc<CalcitTrait> {
  if depth >= 64 {
    return trait_def.clone();
  }
  let next_methods = resolve_type_slots_in_slice(&trait_def.method_types, visiting_slots, depth + 1);
  let mut requires_changed = false;
  let mut next_requires = Vec::with_capacity(trait_def.requires.len());
  for req in trait_def.requires.iter() {
    let next = resolve_type_slots_in_trait_def(req, visiting_slots, depth + 1);
    if !Arc::ptr_eq(&next, req) {
      requires_changed = true;
    }
    next_requires.push(next);
  }
  if next_methods.is_none() && !requires_changed {
    return trait_def.clone();
  }
  let mut cloned = trait_def.as_ref().clone();
  if let Some(methods) = next_methods {
    cloned.method_types = Arc::new(methods);
  }
  if requires_changed {
    cloned.requires = Arc::new(next_requires);
  }
  Arc::new(cloned)
}

fn resolve_type_slots_in_generic_bounds(
  bounds: &[crate::calcit::CalcitGenericBound],
  visiting_slots: &mut Vec<Arc<str>>,
  depth: usize,
) -> Option<Vec<crate::calcit::CalcitGenericBound>> {
  let mut changed = false;
  let mut out = Vec::with_capacity(bounds.len());
  for bound in bounds {
    let mut traits_changed = false;
    let mut next_traits = Vec::with_capacity(bound.traits.len());
    for t in bound.traits.iter() {
      let next = resolve_type_slots_in_trait_def(t, visiting_slots, depth + 1);
      if !Arc::ptr_eq(&next, t) {
        traits_changed = true;
      }
      next_traits.push(next);
    }
    if traits_changed {
      changed = true;
      out.push(crate::calcit::CalcitGenericBound {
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
      next_assoc.push(crate::calcit::CalcitAssociatedTypeBinding {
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
  let mut impls_changed = false;
  let mut next_impls = Vec::with_capacity(struct_def.impls.len());
  for imp in &struct_def.impls {
    let next = resolve_type_slots_in_impl(imp, visiting_slots, depth + 1);
    if !Arc::ptr_eq(&next, imp) {
      impls_changed = true;
    }
    next_impls.push(next);
  }
  if next_fields.is_none() && next_bounds.is_none() && !impls_changed {
    return struct_def.clone();
  }
  let mut cloned = struct_def.as_ref().clone();
  if let Some(fields) = next_fields {
    cloned.field_types = Arc::new(fields);
  }
  if let Some(bounds) = next_bounds {
    cloned.where_bounds = Arc::new(bounds);
  }
  if impls_changed {
    cloned.impls = next_impls;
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
  let mut impls_changed = false;
  let mut next_impls = Vec::with_capacity(enum_def.impls.len());
  for imp in &enum_def.impls {
    let next = resolve_type_slots_in_impl(imp, visiting_slots, depth + 1);
    if !Arc::ptr_eq(&next, imp) {
      impls_changed = true;
    }
    next_impls.push(next);
  }
  if !payloads_changed && !impls_changed {
    return enum_def.clone();
  }
  let mut cloned = if payloads_changed { mapped } else { enum_def.as_ref().clone() };
  if impls_changed {
    cloned.impls = next_impls;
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
  let mut cases_changed = false;
  let mut next_cases = Vec::with_capacity(sig.cases.len());
  for case in sig.cases.iter() {
    let next_case = resolve_type_slots_in_fn_sig(case, visiting_slots, depth + 1);
    if !Arc::ptr_eq(&next_case, case) {
      cases_changed = true;
    }
    next_cases.push(next_case);
  }
  if next_args.is_none() && !ret_changed && !rest_changed && next_bounds.is_none() && !cases_changed {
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
  if cases_changed {
    cloned.cases = Arc::new(next_cases);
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
    CalcitTypeAnnotation::Trait(t) => {
      let next_t = resolve_type_slots_in_trait_def(t, visiting_slots, depth + 1);
      if Arc::ptr_eq(&next_t, t) {
        ty.clone()
      } else {
        Arc::new(CalcitTypeAnnotation::Trait(next_t))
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
    CalcitTypeAnnotation::TraitSet(ts) => {
      let mut changed = false;
      let mut next_ts = Vec::with_capacity(ts.len());
      for t in ts.iter() {
        let next = resolve_type_slots_in_trait_def(t, visiting_slots, depth + 1);
        if !Arc::ptr_eq(&next, t) {
          changed = true;
        }
        next_ts.push(next);
      }
      if changed {
        Arc::new(CalcitTypeAnnotation::TraitSet(Arc::new(next_ts)))
      } else {
        ty.clone()
      }
    }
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

fn resolve_type_slots_in_def(def: &mut TypedDef) {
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

/// Lower a compiled program snapshot into [`TypedProgram`].
///
/// When `namespaces` is `Some`, only those namespaces are lowered; otherwise
/// all non-core namespaces in `compiled` are lowered in deterministic order.
pub fn lower_compiled_program(
  compiled: &program::CompiledProgram,
  namespaces: Option<&HashSet<String>>,
) -> Result<TypedProgram, String> {
  let mut modules = BTreeMap::new();
  for (ns, file_info) in compiled.iter() {
    if let Some(filter) = namespaces {
      if !filter.contains(ns.as_ref()) {
        if crate::calcit::is_bundled_core_ns(ns.as_ref()) {
          let mut synthetic_defs = BTreeMap::new();
          for (def_name, entry) in file_info.defs.iter() {
            if is_compile_time_only_def(ns, def_name, entry) {
              continue;
            }
            if entry.synthesized_impl.is_some()
              || def_name.starts_with("&calcit:test:")
              || def_name.as_ref() == "&calcit:check-examples"
            {
              let lowered = lower_definition(ns, def_name, entry, compiled)?;
              synthetic_defs.insert(def_name.clone(), lowered);
            }
          }
          if !synthetic_defs.is_empty() {
            modules.insert(
              ns.clone(),
              TypedModule {
                namespace: ns.clone(),
                defs: synthetic_defs,
              },
            );
          }
        }
        continue;
      }
    } else if crate::calcit::is_bundled_core_ns(ns.as_ref()) {
      let bundled_defs = crate::core_snapshot().ok().and_then(|s| s.files.get(ns.as_ref())).map(|f| &f.defs);
      let mut synthetic_defs = BTreeMap::new();
      for (def_name, entry) in file_info.defs.iter() {
        if is_compile_time_only_def(ns, def_name, entry) {
          continue;
        }
        let is_non_bundled = bundled_defs.is_none_or(|b| !b.contains_key(def_name.as_ref()));
        if def_name.starts_with("&calcit:test:") || def_name.as_ref() == "&calcit:check-examples" || is_non_bundled {
          let lowered = lower_definition(ns, def_name, entry, compiled)?;
          synthetic_defs.insert(def_name.clone(), lowered);
        }
      }
      if !synthetic_defs.is_empty() {
        modules.insert(
          ns.clone(),
          TypedModule {
            namespace: ns.clone(),
            defs: synthetic_defs,
          },
        );
      }
      continue;
    }
    let mut defs = BTreeMap::new();
    for (def_name, entry) in file_info.defs.iter() {
      if is_compile_time_only_def(ns, def_name, entry) {
        continue;
      }
      let lowered = lower_definition(ns, def_name, entry, compiled)?;
      defs.insert(def_name.clone(), lowered);
    }
    modules.insert(
      ns.clone(),
      TypedModule {
        namespace: ns.clone(),
        defs,
      },
    );
  }

  let mut external_schemas = BTreeMap::new();
  let print_schema = core_io_print_schema();
  for builtin_io in ["println", "eprintln", "echo"] {
    external_schemas.insert((Arc::from(CORE_NS), Arc::from(builtin_io)), print_schema.clone());
  }

  // Record compile-time type aliases (`deftype`), closed unions (`defunion`), and
  // external definition schemas from `compiled` and `PROGRAM_CODE_DATA` so `CoreLint`
  // remains 100% self-contained without consulting frontend caches.
  let deftype_marker: Arc<str> = Arc::from("#deftype");
  let union_marker: Arc<str> = Arc::from("#union-members");

  for (ns, file_info) in compiled.iter() {
    if crate::calcit::is_bundled_core_ns(ns.as_ref()) || ns.as_ref() == CALCIT_INTERNAL_NS {
      continue;
    }
    for (def_name, entry) in file_info.defs.iter() {
      let full_key: Arc<str> = Arc::from(format!("{ns}/{def_name}"));
      if let Some(alias) = entry
        .source_code
        .as_ref()
        .and_then(crate::calcit::type_annotation::type_alias_from_code)
        .or_else(|| crate::calcit::type_annotation::type_alias_from_code(&entry.preprocessed_code))
      {
        external_schemas.insert(
          (deftype_marker.clone(), full_key.clone()),
          encode_type_alias_for_external_schemas(ns, &alias),
        );
      }
      if let Some(Calcit::UnionDef(union_def)) = crate::calcit::type_annotation::resolve_type_def_from_code(&entry.preprocessed_code)
        .or_else(|| {
          entry
            .source_code
            .as_ref()
            .and_then(crate::calcit::type_annotation::resolve_type_def_from_code)
        })
      {
        let qualified_members: Vec<Arc<CalcitTypeAnnotation>> = union_def
          .members()
          .into_iter()
          .map(|m| qualify_schema_type_refs_in_ns(&normalize_lexical_type_vars(&m), ns))
          .collect();
        external_schemas.insert(
          (union_marker.clone(), full_key),
          Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(qualified_members))),
        );
      }
      if is_compile_time_only_def(ns, def_name, entry) {
        continue;
      }
      if modules.get(ns.as_ref()).is_some_and(|m| m.defs.contains_key(def_name.as_ref())) {
        continue;
      }
      let ty = normalize_lexical_type_vars(&lookup_import_type_by_ns_def(ns, def_name, compiled));
      if !matches!(ty.as_ref(), CalcitTypeAnnotation::Dynamic) {
        external_schemas.insert((ns.clone(), def_name.clone()), ty);
      }
    }
  }

  type ProgramDefEntrySnapshot = (Arc<str>, Calcit, Arc<CalcitTypeAnnotation>);
  let program_entries_snapshot: Vec<(Arc<str>, Vec<ProgramDefEntrySnapshot>)> = {
    if let Ok(prgm) = program::PROGRAM_CODE_DATA.read() {
      prgm
        .iter()
        .filter(|(ns, _)| !crate::calcit::is_bundled_core_ns(ns.as_ref()) && ns.as_ref() != CALCIT_INTERNAL_NS)
        .map(|(ns, file)| {
          let defs = file
            .defs
            .iter()
            .map(|(def_name, entry)| (def_name.clone(), entry.code.clone(), entry.schema.clone()))
            .collect();
          (ns.clone(), defs)
        })
        .collect()
    } else {
      Vec::new()
    }
  };

  for (ns, defs) in program_entries_snapshot {
    for (def_name, code, raw_schema) in defs {
      let full_key: Arc<str> = Arc::from(format!("{ns}/{def_name}"));
      if !external_schemas.contains_key(&(deftype_marker.clone(), full_key.clone()))
        && let Some(alias) = crate::calcit::type_annotation::type_alias_from_code(&code)
      {
        external_schemas.insert(
          (deftype_marker.clone(), full_key.clone()),
          encode_type_alias_for_external_schemas(&ns, &alias),
        );
      }
      if !external_schemas.contains_key(&(union_marker.clone(), full_key.clone()))
        && let Some(Calcit::UnionDef(union_def)) = crate::calcit::type_annotation::resolve_type_def_from_code(&code)
      {
        let qualified_members: Vec<Arc<CalcitTypeAnnotation>> = union_def
          .members()
          .into_iter()
          .map(|m| qualify_schema_type_refs_in_ns(&normalize_lexical_type_vars(&m), &ns))
          .collect();
        external_schemas.insert(
          (union_marker.clone(), full_key),
          Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(qualified_members))),
        );
      }
      if is_defmacro_calcit(&code) || crate::calcit::type_annotation::type_alias_from_code(&code).is_some() {
        continue;
      }
      if modules.get(ns.as_ref()).is_some_and(|m| m.defs.contains_key(def_name.as_ref()))
        || external_schemas.contains_key(&(ns.clone(), def_name.clone()))
      {
        continue;
      }
      let resolved_ty = if let Some(resolved_def) = crate::calcit::type_annotation::resolve_type_def_from_code(&code) {
        match resolved_def {
          Calcit::StructDef(s) => Arc::new(CalcitTypeAnnotation::StructDef(qualify_struct_def_in_ns(&s, &ns, &def_name))),
          Calcit::EnumDef(e) => Arc::new(CalcitTypeAnnotation::EnumDef(qualify_enum_def_in_ns(&e, &ns, &def_name))),
          Calcit::UnionDef(u) => Arc::new(CalcitTypeAnnotation::Custom(Arc::new(Calcit::UnionDef(Arc::new(
            u.as_ref().clone().with_definition_ref(&ns, &def_name),
          ))))),
          _ => normalize_lexical_type_vars(&qualify_schema_type_refs_in_ns(&raw_schema, &ns)),
        }
      } else if let Some(trait_def) = crate::runner::preprocess::lookup_source_backed_trait_def(&ns, &def_name) {
        Arc::new(CalcitTypeAnnotation::Trait(qualify_trait_def_in_ns(&trait_def, &ns, &def_name)))
      } else {
        let looked_up = normalize_lexical_type_vars(&lookup_import_type_by_ns_def(&ns, &def_name, compiled));
        if !matches!(looked_up.as_ref(), CalcitTypeAnnotation::Dynamic) {
          looked_up
        } else {
          normalize_lexical_type_vars(&qualify_schema_type_refs_in_ns(&raw_schema, &ns))
        }
      };
      if !matches!(resolved_ty.as_ref(), CalcitTypeAnnotation::Dynamic) {
        external_schemas.insert((ns.clone(), def_name), resolved_ty);
      }
    }
  }

  let mut referenced_externals = BTreeSet::new();
  for module in modules.values() {
    for def in module.defs.values() {
      def.for_each_root_expr(|expr| {
        collect_external_targets_in_expr(expr, &modules, &mut referenced_externals);
      });
    }
  }
  for (ext_ns, ext_def) in referenced_externals {
    if external_schemas.contains_key(&(ext_ns.clone(), ext_def.clone())) {
      continue;
    }
    let ty = normalize_lexical_type_vars(&lookup_import_type_by_ns_def(&ext_ns, &ext_def, compiled));
    if !matches!(ty.as_ref(), CalcitTypeAnnotation::Dynamic) {
      external_schemas.insert((ext_ns, ext_def), ty);
    }
  }
  // Eagerly resolve all bound `TypeSlot` references inside external schemas too,
  // guaranteeing that every `TypedProgram` boundary is free of bound `TypeSlot`s.
  for ext_ty in external_schemas.values_mut() {
    *ext_ty = resolve_bound_type_slots_in_type(ext_ty);
  }
  let mut program = TypedProgram { modules, external_schemas };
  pad_trailing_option_calls_in_program(&mut program, compiled);
  super::desugar::desugar_typed_program(&mut program);
  Ok(program)
}

type TrailingOptionParamMap = HashMap<(Arc<str>, Arc<str>), Vec<Arc<CalcitTypeAnnotation>>>;
type CoreTrailingOptionCache = HashMap<Arc<str>, Option<Vec<Arc<CalcitTypeAnnotation>>>>;

fn fixed_fn_param_types_with_options(tf: &TypedFn, schema: &CalcitTypeAnnotation) -> Option<Vec<Arc<CalcitTypeAnnotation>>> {
  if tf.rest_param.is_some() {
    return None;
  }
  let schema_args = schema
    .resolve_to_fn()
    .filter(|sig| sig.rest_type.is_none() && sig.arg_types.len() == tf.params.len())
    .map(|sig| sig.arg_types.clone());
  Some(
    tf.params
      .iter()
      .enumerate()
      .map(|(i, p)| {
        if p.ty.is_option_type() {
          p.ty.clone()
        } else if let Some(s_ty) = schema_args.as_ref().and_then(|v| v.get(i))
          && s_ty.is_option_type()
        {
          s_ty.clone()
        } else {
          p.ty.clone()
        }
      })
      .collect(),
  )
}

fn pad_trailing_option_calls_in_program(program: &mut TypedProgram, compiled: &program::CompiledProgram) {
  let option_enum = program::lookup_runtime_ready(CORE_NS, "Option").and_then(|v| match v {
    Calcit::EnumDef(e) => Some(e),
    _ => None,
  });

  // Collect fixed-arity function parameter types for every definition that has trailing `Option<T>` params.
  let mut fn_param_map: TrailingOptionParamMap = HashMap::new();
  for (ns, module) in &program.modules {
    for (def_name, def) in &module.defs {
      if let TypedDefKind::Function(tf) = &def.kind
        && let Some(param_types) = fixed_fn_param_types_with_options(tf, &def.schema)
        && crate::calcit::trailing_option_arg_count(&param_types, param_types.len()) > 0
      {
        fn_param_map.insert((ns.clone(), def_name.clone()), param_types);
      }
    }
  }
  for ((ns, def_name), schema) in &program.external_schemas {
    if fn_param_map.contains_key(&(ns.clone(), def_name.clone())) {
      continue;
    }
    if let Some(sig) = schema.resolve_to_fn()
      && sig.rest_type.is_none()
      && crate::calcit::trailing_option_arg_count(&sig.arg_types, sig.arg_types.len()) > 0
    {
      fn_param_map.insert((ns.clone(), def_name.clone()), sig.arg_types.clone());
    }
  }

  let mut core_schema_cache: CoreTrailingOptionCache = HashMap::new();
  for module in program.modules.values_mut() {
    for def in module.defs.values_mut() {
      match &mut def.kind {
        TypedDefKind::Function(tf) => {
          let recur_params = fixed_fn_param_types_with_options(tf, &def.schema);
          for expr in &mut tf.body {
            pad_trailing_option_calls_in_expr(
              expr,
              recur_params.as_deref(),
              &fn_param_map,
              &mut core_schema_cache,
              compiled,
              option_enum.as_ref(),
            );
          }
        }
        TypedDefKind::GlobalRef { init, .. } => {
          pad_trailing_option_calls_in_expr(init, None, &fn_param_map, &mut core_schema_cache, compiled, option_enum.as_ref());
        }
        TypedDefKind::Const(init) => {
          pad_trailing_option_calls_in_expr(init, None, &fn_param_map, &mut core_schema_cache, compiled, option_enum.as_ref());
        }
        TypedDefKind::ImplDef(impl_def) => {
          for (_, m_expr) in &mut impl_def.methods {
            pad_trailing_option_calls_in_expr(m_expr, None, &fn_param_map, &mut core_schema_cache, compiled, option_enum.as_ref());
          }
        }
        TypedDefKind::StructDef(_) | TypedDefKind::EnumDef(_) | TypedDefKind::TraitDef(_) => {}
      }
    }
  }
}

fn pad_args_with_trailing_option_none(
  args: &mut Vec<TypedExpr>,
  param_types: &[Arc<CalcitTypeAnnotation>],
  option_enum: Option<&Arc<CalcitEnumDef>>,
) {
  let optional_count = crate::calcit::trailing_option_arg_count(param_types, param_types.len());
  let required_len = param_types.len().saturating_sub(optional_count);
  if optional_count == 0 || args.len() < required_len || args.len() >= param_types.len() {
    return;
  }
  let mut tv_bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();
  for (p_ty, a) in param_types.iter().zip(args.iter()) {
    if p_ty.contains_type_var() {
      collect_type_var_bindings(p_ty.as_ref(), &a.ty, &mut tv_bindings);
    }
  }
  let variant = EdnTag::new("none");
  let variant_index = option_enum
    .and_then(|e| e.variants().iter().position(|v| v.tag == variant))
    .or(Some(1));
  for missing_ty in &param_types[args.len()..] {
    let resolved_ty = if missing_ty.contains_type_var() && !tv_bindings.is_empty() {
      missing_ty.substitute_type_vars(&tv_bindings)
    } else {
      missing_ty.clone()
    };
    args.push(TypedExpr {
      ty: resolved_ty,
      kind: TypedExprKind::EnumConstruct {
        enum_def: option_enum.cloned(),
        variant: variant.clone(),
        variant_index,
        payloads: vec![],
      },
      location: None,
    });
  }
}

fn pad_trailing_option_calls_in_expr(
  expr: &mut TypedExpr,
  recur_params: Option<&[Arc<CalcitTypeAnnotation>]>,
  fn_param_map: &TrailingOptionParamMap,
  core_schema_cache: &mut CoreTrailingOptionCache,
  compiled: &program::CompiledProgram,
  option_enum: Option<&Arc<CalcitEnumDef>>,
) {
  match &mut expr.kind {
    TypedExprKind::Literal(_)
    | TypedExprKind::Local { .. }
    | TypedExprKind::GlobalRef { .. }
    | TypedExprKind::TypeValue(_)
    | TypedExprKind::Opaque(_) => {}
    TypedExprKind::Let { init, body, .. } => {
      pad_trailing_option_calls_in_expr(init, recur_params, fn_param_map, core_schema_cache, compiled, option_enum);
      for e in body {
        pad_trailing_option_calls_in_expr(e, recur_params, fn_param_map, core_schema_cache, compiled, option_enum);
      }
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      pad_trailing_option_calls_in_expr(cond, recur_params, fn_param_map, core_schema_cache, compiled, option_enum);
      pad_trailing_option_calls_in_expr(then_branch, recur_params, fn_param_map, core_schema_cache, compiled, option_enum);
      pad_trailing_option_calls_in_expr(else_branch, recur_params, fn_param_map, core_schema_cache, compiled, option_enum);
    }
    TypedExprKind::Recur(args) => {
      for a in args.iter_mut() {
        pad_trailing_option_calls_in_expr(a, recur_params, fn_param_map, core_schema_cache, compiled, option_enum);
      }
      if let Some(pts) = recur_params {
        pad_args_with_trailing_option_none(args, pts, option_enum);
      }
    }
    TypedExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } => {
      for a in args.iter_mut() {
        pad_trailing_option_calls_in_expr(a, recur_params, fn_param_map, core_schema_cache, compiled, option_enum);
      }
      if let Some(pts) = fn_param_map.get(&(callee_ns.clone(), callee_def.clone())) {
        pad_args_with_trailing_option_none(args, pts, option_enum);
      } else if callee_ns.as_ref() == CORE_NS {
        let cached = core_schema_cache.entry(callee_def.clone()).or_insert_with(|| {
          let ty = normalize_lexical_type_vars(&lookup_import_type_by_ns_def(callee_ns, callee_def, compiled));
          ty.resolve_to_fn()
            .filter(|sig| sig.rest_type.is_none() && crate::calcit::trailing_option_arg_count(&sig.arg_types, sig.arg_types.len()) > 0)
            .map(|sig| sig.arg_types.clone())
        });
        if let Some(pts) = cached.as_deref() {
          pad_args_with_trailing_option_none(args, pts, option_enum);
        }
      }
    }
    TypedExprKind::CallDynamic { callee, args } => {
      pad_trailing_option_calls_in_expr(callee, recur_params, fn_param_map, core_schema_cache, compiled, option_enum);
      for a in args.iter_mut() {
        pad_trailing_option_calls_in_expr(a, recur_params, fn_param_map, core_schema_cache, compiled, option_enum);
      }
      if let TypedExprKind::Lambda(lfn) = &callee.kind {
        if let Some(pts) = fixed_fn_param_types_with_options(lfn, &callee.ty) {
          pad_args_with_trailing_option_none(args, &pts, option_enum);
        }
      } else if let Some(sig) = callee.ty.resolve_to_fn()
        && sig.rest_type.is_none()
      {
        pad_args_with_trailing_option_none(args, &sig.arg_types, option_enum);
      }
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      pad_trailing_option_calls_in_expr(receiver, recur_params, fn_param_map, core_schema_cache, compiled, option_enum);
      for a in args {
        pad_trailing_option_calls_in_expr(a, recur_params, fn_param_map, core_schema_cache, compiled, option_enum);
      }
    }
    TypedExprKind::TraitCall {
      trait_def,
      trait_ref,
      method,
      receiver,
      args,
    } => {
      pad_trailing_option_calls_in_expr(trait_ref, recur_params, fn_param_map, core_schema_cache, compiled, option_enum);
      pad_trailing_option_calls_in_expr(receiver, recur_params, fn_param_map, core_schema_cache, compiled, option_enum);
      for a in args.iter_mut() {
        pad_trailing_option_calls_in_expr(a, recur_params, fn_param_map, core_schema_cache, compiled, option_enum);
      }
      if let Some(td) = trait_def
        && let Some(pos) = td.methods.iter().position(|m| m == method)
        && let Some(m_ty) = td.method_types.get(pos)
        && let Some(sig) = m_ty.resolve_to_fn()
        && sig.rest_type.is_none()
        && sig.arg_types.len() > 1
      {
        pad_args_with_trailing_option_none(args, &sig.arg_types[1..], option_enum);
      }
    }
    TypedExprKind::StructConstruct { fields, .. } => {
      for (_, v) in fields {
        pad_trailing_option_calls_in_expr(v, recur_params, fn_param_map, core_schema_cache, compiled, option_enum);
      }
    }
    TypedExprKind::StructFieldGet { target, .. }
    | TypedExprKind::TupleNth { tuple: target, .. }
    | TypedExprKind::DynBox { value: target, .. }
    | TypedExprKind::AnyBox { value: target, .. }
    | TypedExprKind::AnyDowncast { boxed: target, .. } => {
      pad_trailing_option_calls_in_expr(target, recur_params, fn_param_map, core_schema_cache, compiled, option_enum);
    }
    TypedExprKind::StructFieldUpdate { target, updates } => {
      pad_trailing_option_calls_in_expr(target, recur_params, fn_param_map, core_schema_cache, compiled, option_enum);
      for u in updates {
        pad_trailing_option_calls_in_expr(&mut u.value, recur_params, fn_param_map, core_schema_cache, compiled, option_enum);
      }
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      pad_trailing_option_calls_in_expr(scrutinee, recur_params, fn_param_map, core_schema_cache, compiled, option_enum);
      for arm in arms {
        pad_trailing_option_calls_in_expr(&mut arm.body, recur_params, fn_param_map, core_schema_cache, compiled, option_enum);
      }
    }
    TypedExprKind::CallProc { args: elements, .. }
    | TypedExprKind::EnumConstruct { payloads: elements, .. }
    | TypedExprKind::ListLiteral { elements, .. }
    | TypedExprKind::TupleLiteral { elements }
    | TypedExprKind::SetLiteral { elements, .. }
    | TypedExprKind::Do(elements) => {
      for e in elements {
        pad_trailing_option_calls_in_expr(e, recur_params, fn_param_map, core_schema_cache, compiled, option_enum);
      }
    }
    TypedExprKind::MapLiteral { entries, .. } => {
      for (k, v) in entries {
        pad_trailing_option_calls_in_expr(k, recur_params, fn_param_map, core_schema_cache, compiled, option_enum);
        pad_trailing_option_calls_in_expr(v, recur_params, fn_param_map, core_schema_cache, compiled, option_enum);
      }
    }
    TypedExprKind::Lambda(lfn) => {
      let inner_recur = fixed_fn_param_types_with_options(lfn, &expr.ty);
      for e in &mut lfn.body {
        pad_trailing_option_calls_in_expr(e, inner_recur.as_deref(), fn_param_map, core_schema_cache, compiled, option_enum);
      }
    }
    TypedExprKind::ResetRef { target, value } => {
      pad_trailing_option_calls_in_expr(target, recur_params, fn_param_map, core_schema_cache, compiled, option_enum);
      pad_trailing_option_calls_in_expr(value, recur_params, fn_param_map, core_schema_cache, compiled, option_enum);
    }
    TypedExprKind::JsHostBoundary(op) => {
      op.for_each_child_mut(|child| {
        pad_trailing_option_calls_in_expr(child, recur_params, fn_param_map, core_schema_cache, compiled, option_enum);
      });
    }
  }
}

fn collect_external_targets_in_expr(
  expr: &TypedExpr,
  modules: &BTreeMap<Arc<str>, TypedModule>,
  out: &mut BTreeSet<(Arc<str>, Arc<str>)>,
) {
  let target = match &expr.kind {
    TypedExprKind::GlobalRef { ns, def, .. } => Some((ns, def)),
    TypedExprKind::CallDirect { callee_ns, callee_def, .. } => Some((callee_ns, callee_def)),
    _ => None,
  };
  if let Some((ns, def)) = target
    && !modules.contains_key(ns.as_ref())
    && !crate::calcit::is_bundled_core_ns(ns.as_ref())
    && ns.as_ref() != CALCIT_INTERNAL_NS
  {
    out.insert((ns.clone(), def.clone()));
  }
  expr.for_each_child(|child| collect_external_targets_in_expr(child, modules, out));
}

fn is_self_or_unresolved_impl_ty(ty: &CalcitTypeAnnotation) -> bool {
  match ty {
    CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::Never | CalcitTypeAnnotation::TypeVar(_) => true,
    CalcitTypeAnnotation::TypeRef(n, _) => n.trim_start_matches('\'').trim_start_matches(':') == "Self",
    _ => false,
  }
}

fn find_concrete_local_type_in_typed_expr(expr: &TypedExpr, target_sym: &str, target_idx: u16) -> Option<Arc<CalcitTypeAnnotation>> {
  match &expr.kind {
    TypedExprKind::Local { sym, idx }
      if sym.as_ref() == target_sym && *idx == target_idx && !is_self_or_unresolved_impl_ty(&expr.ty) =>
    {
      Some(expr.ty.clone())
    }
    TypedExprKind::Let { binding, init, body } => find_concrete_local_type_in_typed_expr(init, target_sym, target_idx).or_else(|| {
      if binding.sym.as_ref() == target_sym && binding.idx == target_idx {
        None
      } else {
        body
          .iter()
          .find_map(|e| find_concrete_local_type_in_typed_expr(e, target_sym, target_idx))
      }
    }),
    TypedExprKind::Match { scrutinee, arms, .. } => {
      find_concrete_local_type_in_typed_expr(scrutinee, target_sym, target_idx).or_else(|| {
        arms.iter().find_map(|a| {
          let shadowed = matches!(
            &a.pattern,
            TypedMatchPattern::Variant { bindings, .. }
              if bindings.iter().any(|b| b.sym.as_ref() == target_sym && b.idx == target_idx)
          );
          if shadowed {
            None
          } else {
            find_concrete_local_type_in_typed_expr(&a.body, target_sym, target_idx)
          }
        })
      })
    }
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
          .find_map(|e| find_concrete_local_type_in_typed_expr(e, target_sym, target_idx))
      }
    }
    _ => {
      let mut hit = None;
      expr.for_each_child(|c| {
        if hit.is_none() {
          hit = find_concrete_local_type_in_typed_expr(c, target_sym, target_idx);
        }
      });
      hit
    }
  }
}

fn resolve_synthetic_impl_receiver_from_meta(
  ns: &Arc<str>,
  meta: &program::SynthesizedImplMeta,
  compiled: &program::CompiledProgram,
) -> Option<Arc<CalcitTypeAnnotation>> {
  let owner = meta.impl_owner.as_deref()?;
  let type_cand = owner.split(':').next()?;
  let ns_file = compiled.get(ns)?;
  if let Some(def_entry) = ns_file.defs.get(type_cand) {
    match &def_entry.preprocessed_code {
      Calcit::StructDef(s) if s.generics.is_empty() => return Some(Arc::new(CalcitTypeAnnotation::struct_type(s.clone()))),
      Calcit::EnumDef(e) if e.generics().is_empty() => return Some(Arc::new(CalcitTypeAnnotation::enum_type(e.clone()))),
      Calcit::List(xs)
        if matches!(
          xs.first(),
          Some(Calcit::Proc(
            CalcitProc::NativeStructNew
              | CalcitProc::NativeStructImplTraits
              | CalcitProc::NativeEnumNew
              | CalcitProc::NativeEnumImplTraits
          ))
        ) =>
      {
        return Some(Arc::new(CalcitTypeAnnotation::TypeRef(
          Arc::from(format!("{ns}/{type_cand}")),
          Arc::new(vec![]),
        )));
      }
      _ => {}
    }
  }
  None
}

fn substitute_self_type(
  ty: &Arc<CalcitTypeAnnotation>,
  sub: &HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>,
  concrete_self: &Arc<CalcitTypeAnnotation>,
) -> Arc<CalcitTypeAnnotation> {
  let after_vars = ty.substitute_type_vars(sub);
  crate::calcit::type_refs::map_type_references(after_vars, &|ref_name, ref_args| {
    if ref_args.is_empty() && ref_name.trim_start_matches('\'').trim_start_matches(':') == "Self" {
      concrete_self.clone()
    } else {
      Arc::new(CalcitTypeAnnotation::TypeRef(ref_name.clone(), ref_args))
    }
  })
}

fn substitute_self_in_typed_fn(
  typed_fn: &mut TypedFn,
  sub: &HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>,
  concrete_self: &Arc<CalcitTypeAnnotation>,
) {
  for p in &mut typed_fn.params {
    p.ty = substitute_self_type(&p.ty, sub, concrete_self);
  }
  if let Some(rp) = &mut typed_fn.rest_param {
    rp.ty = substitute_self_type(&rp.ty, sub, concrete_self);
  }
  typed_fn.return_ty = substitute_self_type(&typed_fn.return_ty, sub, concrete_self);
}

fn specialize_synthetic_impl_fn(
  ns: &Arc<str>,
  meta: &program::SynthesizedImplMeta,
  typed_fn: &mut TypedFn,
  schema: &mut Arc<CalcitTypeAnnotation>,
  compiled: &program::CompiledProgram,
) {
  let Some(p0) = typed_fn.params.first() else {
    return;
  };
  if !is_self_or_unresolved_impl_ty(&p0.ty) {
    return;
  }
  let p0_sym = p0.sym.clone();
  let p0_idx = p0.idx;
  let p0_ty = p0.ty.clone();
  let Some(concrete_self) = typed_fn
    .body
    .iter()
    .find_map(|e| find_concrete_local_type_in_typed_expr(e, &p0_sym, p0_idx))
    .or_else(|| resolve_synthetic_impl_receiver_from_meta(ns, meta, compiled))
  else {
    return;
  };
  let qualified_self = qualify_schema_type_refs_in_ns(&normalize_lexical_type_vars(&concrete_self), ns);
  let mut sub: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();
  sub.insert(Arc::from("Self"), qualified_self.clone());
  sub.insert(Arc::from("'Self"), qualified_self.clone());
  let mut bound_recv_canon: Option<String> = None;
  if let CalcitTypeAnnotation::TypeVar(tv) = p0_ty.as_ref() {
    let canon = crate::calcit::type_annotation::source_type_variable(tv)
      .trim_start_matches('\'')
      .to_owned();
    sub.insert(tv.clone(), qualified_self.clone());
    sub.insert(Arc::from(canon.as_str()), qualified_self.clone());
    sub.insert(Arc::from(format!("'{canon}")), qualified_self.clone());
    bound_recv_canon = Some(canon);
  }

  substitute_self_in_typed_fn(typed_fn, &sub, &qualified_self);

  if let Some(sig) = schema.resolve_to_fn() {
    let mut next_sig = sig.as_ref().clone();
    if let Some(canon) = &bound_recv_canon {
      next_sig.generics = Arc::new(
        sig
          .generics
          .iter()
          .filter(|g| crate::calcit::type_annotation::source_type_variable(g).trim_start_matches('\'') != canon.as_str())
          .cloned()
          .collect(),
      );
      next_sig.where_bounds = Arc::new(
        sig
          .where_bounds
          .iter()
          .filter(|wb| crate::calcit::type_annotation::source_type_variable(&wb.name).trim_start_matches('\'') != canon.as_str())
          .cloned()
          .collect(),
      );
    }
    next_sig.arg_types = sig
      .arg_types
      .iter()
      .map(|t| substitute_self_type(t, &sub, &qualified_self))
      .collect();
    next_sig.rest_type = sig.rest_type.as_ref().map(|t| substitute_self_type(t, &sub, &qualified_self));
    next_sig.return_type = substitute_self_type(&sig.return_type, &sub, &qualified_self);
    *schema = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(next_sig)));
  }
}

/// Lower a single compiled definition into [`TypedDef`].
pub fn lower_definition(
  ns: &Arc<str>,
  name: &Arc<str>,
  entry: &program::CompiledDef,
  compiled: &program::CompiledProgram,
) -> Result<TypedDef, String> {
  let _ns_guard = LoweringNsGuard::enter(ns);
  let mut schema = qualify_schema_type_refs_in_ns(&normalize_lexical_type_vars(&entry.schema), ns);
  let mut effects = extract_effects(&schema);
  let code = &entry.preprocessed_code;

  if entry
    .source_code
    .as_ref()
    .and_then(crate::calcit::type_annotation::type_alias_from_code)
    .is_some()
    || crate::calcit::type_annotation::is_type_alias_definition(&format!("{ns}/{name}"))
  {
    if matches!(schema.as_ref(), CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::Nil) {
      schema = Arc::new(CalcitTypeAnnotation::Tag);
    }
    return Ok(TypedDef {
      ns: ns.clone(),
      name: name.clone(),
      schema,
      effects,
      kind: TypedDefKind::Const(TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::Tag),
        kind: TypedExprKind::Literal(TypedLiteral::Tag(EdnTag(name.clone()))),
        location: None,
      }),
    });
  }

  let kind = match code {
    Calcit::StructDef(def) => {
      let mut qualified = def.as_ref().clone();
      if qualified.definition_ref.is_none() {
        qualified.definition_ref = Some(Arc::from(format!("{ns}/{name}")));
      }
      qualified.field_types = Arc::new(def.field_types.iter().map(|ft| qualify_schema_type_refs_in_ns(ft, ns)).collect());
      TypedDefKind::StructDef(Arc::new(qualified))
    }
    Calcit::EnumDef(def) => TypedDefKind::EnumDef(def.clone()),
    Calcit::UnionDef(def) => {
      if matches!(schema.as_ref(), CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::Nil) {
        schema = Arc::new(CalcitTypeAnnotation::Tag);
      }
      TypedDefKind::Const(TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::Tag),
        kind: TypedExprKind::Literal(TypedLiteral::Tag(def.name.clone())),
        location: None,
      })
    }
    Calcit::Trait(def) => TypedDefKind::TraitDef(def.clone()),
    Calcit::Impl(impl_def) => TypedDefKind::ImplDef(lower_runtime_impl_def(impl_def, compiled)),
    Calcit::List(items) => match items.first() {
      Some(Calcit::Syntax(CalcitSyntax::Defn | CalcitSyntax::DefWasmExport | CalcitSyntax::DefWasmImport, _)) => {
        if matches!(schema.as_ref(), CalcitTypeAnnotation::Dynamic)
          && let Some(inferred_fn) = extract_embedded_hint_fn_schema(items).or_else(|| {
            crate::runner::preprocess::infer_static_type_from_expr(code).filter(|t| matches!(t.as_ref(), CalcitTypeAnnotation::Fn(_)))
          })
        {
          schema = qualify_schema_type_refs_in_ns(&normalize_lexical_type_vars(&inferred_fn), ns);
          effects = extract_effects(&schema);
        }
        let export_kind = classify_export_kind(ns, name, items)?;
        let mut typed_fn = lower_fn_form(items, &schema, export_kind, compiled);
        if let Some(synth_meta) = entry.synthesized_impl.as_ref() {
          specialize_synthetic_impl_fn(ns, synth_meta, &mut typed_fn, &mut schema, compiled);
        }
        TypedDefKind::Function(typed_fn)
      }
      Some(Calcit::Syntax(CalcitSyntax::Defref, _)) => {
        let mut scope = HashMap::new();
        let mut init = items
          .get(2)
          .map(|expr| lower_expr(expr, &mut scope, compiled))
          .unwrap_or_else(|| TypedExpr {
            ty: Arc::new(CalcitTypeAnnotation::Unit),
            kind: TypedExprKind::Literal(TypedLiteral::Unit),
            location: None,
          });
        let value_ty = match schema.as_ref() {
          CalcitTypeAnnotation::Ref(inner, _) if !matches!(inner.as_ref(), CalcitTypeAnnotation::Dynamic) => {
            coerce_expr_to_expected_type(&mut init, inner);
            inner.clone()
          }
          _ => init.ty.clone(),
        };
        if matches!(schema.as_ref(), CalcitTypeAnnotation::Dynamic)
          || matches!(schema.as_ref(), CalcitTypeAnnotation::Ref(inner, _) if matches!(inner.as_ref(), CalcitTypeAnnotation::Dynamic))
        {
          schema = Arc::new(CalcitTypeAnnotation::Ref(value_ty.clone(), Default::default()));
        }
        TypedDefKind::GlobalRef {
          init: Box::new(init),
          value_ty,
        }
      }
      Some(Calcit::Proc(CalcitProc::NativeStructNew | CalcitProc::NativeStructImplTraits)) => {
        if let Some(struct_def) = resolve_named_struct_def(ns, name, &schema, items) {
          TypedDefKind::StructDef(struct_def)
        } else {
          let mut scope = HashMap::new();
          TypedDefKind::Const(lower_expr(code, &mut scope, compiled))
        }
      }
      Some(Calcit::Proc(CalcitProc::NativeEnumNew | CalcitProc::NativeEnumImplTraits)) => {
        if let Some(enum_def) = resolve_named_enum_def(ns, name, &schema, items) {
          TypedDefKind::EnumDef(enum_def)
        } else {
          let mut scope = HashMap::new();
          TypedDefKind::Const(lower_expr(code, &mut scope, compiled))
        }
      }
      Some(Calcit::Proc(CalcitProc::NativeUnionNew)) => {
        if matches!(schema.as_ref(), CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::Nil) {
          schema = Arc::new(CalcitTypeAnnotation::Tag);
        }
        TypedDefKind::Const(TypedExpr {
          ty: Arc::new(CalcitTypeAnnotation::Tag),
          kind: TypedExprKind::Literal(TypedLiteral::Tag(EdnTag(name.clone()))),
          location: None,
        })
      }
      Some(Calcit::Proc(CalcitProc::NativeTraitNew)) => {
        if let Some(trait_def) = resolve_named_trait_def(ns, name, &schema, items) {
          TypedDefKind::TraitDef(trait_def)
        } else {
          let mut scope = HashMap::new();
          TypedDefKind::Const(lower_expr(code, &mut scope, compiled))
        }
      }
      Some(Calcit::Proc(CalcitProc::NativeImplNew)) => TypedDefKind::ImplDef(lower_impl_new_form(ns, name, items, compiled)),
      _ => lower_const_def_with_schema(code, &mut schema, compiled),
    },
    _ => lower_const_def_with_schema(code, &mut schema, compiled),
  };

  // JS external-object host traits (`:ffi {:backend :js :kind :external-object}`) belong to `:js-ffi`.
  if matches!(kind, TypedDefKind::TraitDef(_))
    && program::lookup_def_ffi(ns, name).is_some_and(|ffi| crate::snapshot::ffi_metadata_is_external_object(&ffi))
  {
    effects.js_ffi = true;
  }

  let mut def = TypedDef {
    ns: ns.clone(),
    name: name.clone(),
    schema,
    effects,
    kind,
  };
  resolve_type_slots_in_def(&mut def);
  Ok(def)
}

fn lower_const_def_with_schema(
  code: &Calcit,
  schema: &mut Arc<CalcitTypeAnnotation>,
  compiled: &program::CompiledProgram,
) -> TypedDefKind {
  let mut scope = HashMap::new();
  let mut lowered_const = lower_expr(code, &mut scope, compiled);
  if !matches!(schema.as_ref(), CalcitTypeAnnotation::Dynamic) {
    coerce_expr_to_expected_type(&mut lowered_const, schema);
  } else if !matches!(lowered_const.ty.as_ref(), CalcitTypeAnnotation::Dynamic) {
    *schema = lowered_const.ty.clone();
  }
  TypedDefKind::Const(lowered_const)
}

fn extract_effects(schema: &CalcitTypeAnnotation) -> TypedEffects {
  let Some(fn_ty) = schema.resolve_to_fn() else {
    return TypedEffects::default();
  };
  let mut effects = TypedEffects::default();
  for feature in fn_ty.features.iter() {
    match feature.ref_str() {
      "state" => effects.state = true,
      "io" => effects.io = true,
      "js-ffi" => effects.js_ffi = true,
      _ => {}
    }
  }
  effects
}

fn classify_export_kind(ns: &str, name: &str, items: &CalcitList) -> Result<TypedExportKind, String> {
  match items.first() {
    Some(Calcit::Syntax(CalcitSyntax::DefWasmExport, _)) => {
      let owner = format!("{ns}/{name}");
      let binding: WasmExportBinding = match program::lookup_def_ffi(ns, name) {
        Some(ffi) => parse_wasm_export_binding(&ffi, &owner)?.unwrap_or_default(),
        None => WasmExportBinding::default(),
      };
      Ok(TypedExportKind::WasmExport {
        interface: binding.interface,
        symbol: binding.symbol.unwrap_or_else(|| name.to_owned()),
      })
    }
    Some(Calcit::Syntax(CalcitSyntax::DefWasmImport, _)) => {
      let module = match items.get(3) {
        Some(Calcit::Str(m)) => m.to_string(),
        _ => String::new(),
      };
      let symbol = match items.get(4) {
        Some(Calcit::Str(s)) => s.to_string(),
        _ => name.to_owned(),
      };
      Ok(TypedExportKind::WasmImport { module, symbol })
    }
    Some(Calcit::Syntax(CalcitSyntax::Defn, _)) => {
      if let Some(ffi) = program::lookup_def_ffi(ns, name)
        && let Some(js_impl) = parse_js_source(&ffi).map_err(|e| format!("{ns}/{name}: {e}"))?
      {
        let target = parse_ffi_target(&ffi).map_err(|e| format!("{ns}/{name}: {e}"))?;
        return Ok(TypedExportKind::JsFfi {
          source: js_impl.source,
          modules: js_impl.modules,
          target,
        });
      }
      Ok(TypedExportKind::Normal)
    }
    _ => Ok(TypedExportKind::Normal),
  }
}

pub(super) fn resolve_named_struct_def(
  ns: &str,
  name: &str,
  schema: &CalcitTypeAnnotation,
  items: &CalcitList,
) -> Option<Arc<CalcitStructDef>> {
  if let Some(Calcit::StructDef(def)) = program::lookup_runtime_ready(ns, name) {
    return Some(def);
  }
  match schema {
    CalcitTypeAnnotation::StructDef(def) | CalcitTypeAnnotation::Struct(def, _) => {
      return Some(def.clone());
    }
    _ => {}
  }
  // Handle `(&struct-def:impl-traits base impl1 ...)` by recursing into `base`.
  if matches!(items.first(), Some(Calcit::Proc(CalcitProc::NativeStructImplTraits)))
    && let Some(Calcit::List(base_items)) = items.get(1)
  {
    return resolve_named_struct_def(ns, name, schema, base_items);
  }
  if let Some(def) = CalcitTypeAnnotation::TypeRef(Arc::from(format!("{ns}/{name}")), Arc::new(vec![])).resolve_to_struct() {
    return Some(Arc::new(if def.definition_ref.is_some() {
      def
    } else {
      def.with_definition_ref(ns, name)
    }));
  }
  if matches!(items.first(), Some(Calcit::Proc(CalcitProc::NativeStructNew))) {
    if let Some(Calcit::StructDef(def)) =
      crate::calcit::type_annotation::resolve_type_def_from_code(&peel_non_compact_quotes_in_data_def(items, None))
    {
      return Some(Arc::new(def.as_ref().clone().with_definition_ref(ns, name)));
    }
    let args: Vec<Calcit> = items.iter().skip(1).cloned().collect();
    if let Ok(Calcit::StructDef(def)) = crate::builtins::structs::new_struct(&args) {
      return Some(Arc::new(def.as_ref().clone().with_definition_ref(ns, name)));
    }
  }
  None
}

pub(super) fn data_def_args_need_runtime_eval(items: &CalcitList) -> bool {
  fn inner_needs_eval(expr: &Calcit) -> bool {
    match expr {
      Calcit::Local(_) => true,
      Calcit::List(xs) => {
        if matches!(xs.first(), Some(Calcit::Syntax(CalcitSyntax::Quote, _)))
          || matches!(xs.first(), Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "quote")
        {
          return false;
        }
        xs.iter().any(inner_needs_eval)
      }
      Calcit::Map(m) => m.iter().any(|(k, v)| inner_needs_eval(k) || inner_needs_eval(v)),
      Calcit::Set(s) => s.iter().any(inner_needs_eval),
      _ => false,
    }
  }
  items.iter().skip(1).any(inner_needs_eval)
}

fn peel_non_compact_quote_form(form: &Calcit) -> Calcit {
  if let Calcit::List(xs) = form
    && xs.len() == 2
    && (matches!(xs.first(), Some(Calcit::Syntax(CalcitSyntax::Quote, _)))
      || matches!(xs.first(), Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "quote")
      || matches!(xs.first(), Some(Calcit::Import(imp)) if imp.ns.as_ref() == CORE_NS && imp.def.as_ref() == "quote"))
    && crate::calcit::type_expr::desugar_quoted_form(form).is_none()
  {
    return xs[1].clone();
  }
  form.clone()
}

fn resolve_static_trait_imports_in_form(form: &Calcit, compiled: Option<&program::CompiledProgram>) -> Calcit {
  match form {
    Calcit::Import(_) => {
      if let Some(prog) = compiled
        && let Some(t) = resolve_trait_def_from_expr(form, prog)
      {
        return Calcit::Trait(t);
      }
      form.clone()
    }
    Calcit::List(xs) => {
      if matches!(xs.first(), Some(Calcit::Syntax(CalcitSyntax::Quote, _)))
        || matches!(xs.first(), Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "quote")
      {
        return form.clone();
      }
      Calcit::from(
        xs.iter()
          .map(|child| resolve_static_trait_imports_in_form(child, compiled))
          .collect::<Vec<_>>(),
      )
    }
    _ => form.clone(),
  }
}

pub(super) fn peel_non_compact_quotes_in_data_def(items: &CalcitList, compiled: Option<&program::CompiledProgram>) -> Calcit {
  let mut out: Vec<Calcit> = Vec::with_capacity(items.len());
  for (idx, item) in items.iter().enumerate() {
    if idx >= 2
      && let Calcit::List(pair) = item
      && matches!(pair.first(), Some(Calcit::Proc(CalcitProc::NativeMap)))
    {
      let rest: Vec<&Calcit> = pair.iter().skip(1).collect();
      if rest.len().is_multiple_of(2) && rest.first().is_some_and(|first| !matches!(first, Calcit::List(_))) {
        let mut map_items = Vec::with_capacity(1 + rest.len() / 2);
        map_items.push(Calcit::Proc(CalcitProc::NativeMap));
        for kv in rest.as_chunks::<2>().0 {
          let k = peel_non_compact_quote_form(kv[0]);
          let v = resolve_static_trait_imports_in_form(kv[1], compiled);
          map_items.push(Calcit::from(vec![k, v]));
        }
        out.push(Calcit::from(map_items));
        continue;
      }
      out.push(resolve_static_trait_imports_in_form(item, compiled));
    } else if idx >= 2
      && let Calcit::List(pair) = item
      && pair.len() >= 3
      && matches!(pair.first(), Some(Calcit::Proc(CalcitProc::List)))
    {
      let mut new_pair: Vec<Calcit> = pair.iter().cloned().collect();
      new_pair[2] = resolve_static_trait_imports_in_form(&peel_non_compact_quote_form(&new_pair[2]), compiled);
      out.push(Calcit::from(new_pair));
    } else {
      out.push(item.clone());
    }
  }
  Calcit::from(out)
}

pub(super) fn resolve_named_enum_def(
  ns: &str,
  name: &str,
  schema: &CalcitTypeAnnotation,
  items: &CalcitList,
) -> Option<Arc<CalcitEnumDef>> {
  if let Some(Calcit::EnumDef(def)) = program::lookup_runtime_ready(ns, name) {
    return Some(def);
  }
  match schema {
    CalcitTypeAnnotation::EnumDef(def) | CalcitTypeAnnotation::Enum(def, _) => {
      return Some(def.clone());
    }
    _ => {}
  }
  if matches!(items.first(), Some(Calcit::Proc(CalcitProc::NativeEnumImplTraits)))
    && let Some(Calcit::List(base_items)) = items.get(1)
  {
    return resolve_named_enum_def(ns, name, schema, base_items);
  }
  if let Some(def) = CalcitTypeAnnotation::TypeRef(Arc::from(format!("{ns}/{name}")), Arc::new(vec![])).resolve_to_enum() {
    return Some(Arc::new(if def.definition_ref().is_some() {
      def
    } else {
      def.with_definition_ref(ns, name)
    }));
  }
  if matches!(items.first(), Some(Calcit::Proc(CalcitProc::NativeEnumNew))) {
    if let Some(Calcit::EnumDef(def)) =
      crate::calcit::type_annotation::resolve_type_def_from_code(&Calcit::List(Arc::new(items.clone())))
    {
      return Some(Arc::new(def.as_ref().clone().with_definition_ref(ns, name)));
    }
    let args: Vec<Calcit> = items.iter().skip(1).cloned().collect();
    if let Ok(Calcit::EnumDef(def)) = crate::builtins::structs::new_enum(&args) {
      return Some(Arc::new(def.as_ref().clone().with_definition_ref(ns, name)));
    }
  }
  None
}

pub(super) fn resolve_named_trait_def(
  ns: &str,
  name: &str,
  schema: &CalcitTypeAnnotation,
  items: &CalcitList,
) -> Option<Arc<CalcitTrait>> {
  if let Some(Calcit::Trait(def)) = program::lookup_runtime_ready(ns, name) {
    return Some(def);
  }
  match schema {
    CalcitTypeAnnotation::Trait(def) | CalcitTypeAnnotation::DynTrait(def) => return Some(def.clone()),
    CalcitTypeAnnotation::Custom(inner) => {
      if let Calcit::Trait(def) = inner.as_ref() {
        return Some(def.clone());
      }
    }
    _ => {}
  }
  if let Some(trait_def) = crate::runner::preprocess::lookup_source_backed_trait_def(ns, name) {
    return Some(Arc::new(trait_def.with_definition_ref(ns, name)));
  }
  if matches!(items.first(), Some(Calcit::Proc(CalcitProc::NativeTraitNew))) {
    let args: Vec<Calcit> = items.iter().skip(1).cloned().collect();
    if let Ok(Calcit::Trait(def)) = crate::builtins::meta::trait_new(&args) {
      return Some(Arc::new(def.as_ref().clone().with_definition_ref(ns, name)));
    }
  }
  None
}

pub(super) fn lower_runtime_impl_def(impl_def: &CalcitImpl, compiled: &program::CompiledProgram) -> TypedImplDef {
  let mut methods = Vec::with_capacity(impl_def.fields.len());
  for (field, val) in impl_def.fields.iter().zip(impl_def.values.iter()) {
    let mut scope = HashMap::new();
    let mut method_expr = lower_expr(val, &mut scope, compiled);
    specialize_impl_method_self(&mut method_expr);
    methods.push((field.clone(), method_expr));
  }
  TypedImplDef {
    name: impl_def.name.clone(),
    origin: impl_def.origin.clone(),
    methods,
  }
}

/// Replace `Self` in an impl method lambda with its concrete receiver type: the declared first
/// parameter when it is already concrete, otherwise the receiver type evidenced by the body.
fn specialize_impl_method_self(method: &mut TypedExpr) {
  let TypedExprKind::Lambda(typed_fn) = &mut method.kind else {
    return;
  };
  let Some(p0) = typed_fn.params.first() else {
    return;
  };
  let concrete = if is_self_or_unresolved_impl_ty(&p0.ty) {
    let (sym, idx) = (p0.sym.clone(), p0.idx);
    typed_fn
      .body
      .iter()
      .find_map(|e| find_concrete_local_type_in_typed_expr(e, &sym, idx))
  } else {
    Some(p0.ty.clone())
  };
  let Some(concrete) = concrete.filter(|t| !matches!(t.as_ref(), CalcitTypeAnnotation::TypeVar(_) | CalcitTypeAnnotation::Dynamic))
  else {
    return;
  };
  let mut sub: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();
  sub.insert(Arc::from("Self"), concrete.clone());
  sub.insert(Arc::from("'Self"), concrete.clone());
  substitute_self_in_typed_fn(typed_fn, &sub, &concrete);
  method.ty = substitute_self_type(&method.ty, &sub, &concrete);
}

fn lower_impl_new_form(ns: &str, name: &str, items: &CalcitList, compiled: &program::CompiledProgram) -> TypedImplDef {
  let origin = items
    .get(1)
    .and_then(|origin_expr| resolve_trait_def_from_expr(origin_expr, compiled))
    .or_else(|| match program::lookup_runtime_ready(ns, name) {
      Some(Calcit::Impl(imp)) => imp.origin.clone(),
      _ => None,
    });
  let impl_name = origin.as_ref().map(|t| t.name.clone()).unwrap_or_else(|| EdnTag(Arc::from(name)));
  let mut methods = Vec::new();
  for item in items.iter().skip(2) {
    if let Some((field_tag, raw_method)) = extract_impl_method_pair(item) {
      if field_tag.ref_str() == "&associated-types" {
        continue;
      }
      let mut scope = HashMap::new();
      let method_expr = match raw_method {
        Calcit::List(fn_items) if matches!(fn_items.first(), Some(Calcit::Syntax(CalcitSyntax::Defn, _))) => {
          let method_schema = origin
            .as_ref()
            .and_then(|t| lookup_trait_method_type(t, field_tag.ref_str()))
            .unwrap_or_else(|| DYNAMIC_TYPE.clone());
          let lambda = lower_fn_form(fn_items, &method_schema, TypedExportKind::Normal, compiled);
          TypedExpr {
            ty: fn_type_from_typed_fn(&lambda),
            kind: TypedExprKind::Lambda(lambda),
            location: None,
          }
        }
        _ => lower_expr(raw_method, &mut scope, compiled),
      };
      let mut method_expr = method_expr;
      specialize_impl_method_self(&mut method_expr);
      methods.push((field_tag, method_expr));
    }
  }
  TypedImplDef {
    name: impl_name,
    origin,
    methods,
  }
}

fn extract_impl_method_pair(item: &Calcit) -> Option<(EdnTag, &Calcit)> {
  let (raw_field, raw_method) = match item {
    Calcit::Enum(enum_val) if enum_val.extra.len() == 1 => (enum_val.tag.as_ref(), enum_val.extra.first()?),
    Calcit::List(pair) if pair.len() == 2 => (pair.first()?, pair.get(1)?),
    Calcit::List(triple)
      if triple.len() == 3 && matches!(triple.first(), Some(Calcit::Proc(CalcitProc::List | CalcitProc::NativeEnum))) =>
    {
      (triple.get(1)?, triple.get(2)?)
    }
    _ => return None,
  };
  let field_tag = extract_tag_from_calcit(raw_field)?;
  Some((field_tag, raw_method))
}

pub(super) fn extract_tag_from_calcit(val: &Calcit) -> Option<EdnTag> {
  match val {
    Calcit::Tag(t) => Some(t.clone()),
    Calcit::Method(name, _) | Calcit::Str(name) | Calcit::Symbol { sym: name, .. } => {
      Some(EdnTag(Arc::from(name.trim_start_matches('.'))))
    }
    Calcit::List(xs) if xs.len() == 2 && matches!(xs.first(), Some(Calcit::Syntax(CalcitSyntax::Quote, _))) => match xs.get(1) {
      Some(Calcit::Symbol { sym, .. } | Calcit::Str(sym)) => Some(EdnTag(Arc::from(sym.trim_start_matches('.')))),
      Some(Calcit::Tag(t)) => Some(t.clone()),
      _ => None,
    },
    _ => None,
  }
}

pub(super) fn fn_type_from_typed_fn(lambda: &TypedFn) -> Arc<CalcitTypeAnnotation> {
  fn_type_from_typed_fn_full(lambda, Arc::new(HashSet::new()), Default::default())
}

fn collect_synthetic_id_generics(ty: &CalcitTypeAnnotation, out: &mut Vec<Arc<str>>) {
  match ty {
    CalcitTypeAnnotation::TypeVar(v) if v.starts_with("__id_") || v.starts_with("__unused_") => {
      if !out.contains(v) {
        out.push(v.clone());
      }
    }
    CalcitTypeAnnotation::List(inner)
    | CalcitTypeAnnotation::Set(inner)
    | CalcitTypeAnnotation::Ref(inner, _)
    | CalcitTypeAnnotation::Variadic(inner)
    | CalcitTypeAnnotation::Nullable(inner) => collect_synthetic_id_generics(inner, out),
    CalcitTypeAnnotation::Map(k, v) => {
      collect_synthetic_id_generics(k, out);
      collect_synthetic_id_generics(v, out);
    }
    CalcitTypeAnnotation::Tuple(xs)
    | CalcitTypeAnnotation::Struct(_, xs)
    | CalcitTypeAnnotation::Enum(_, xs)
    | CalcitTypeAnnotation::TypeRef(_, xs) => {
      for x in xs.iter() {
        collect_synthetic_id_generics(x, out);
      }
    }
    _ => {}
  }
}

fn implicit_id_generics_for_lambda(lambda: &TypedFn) -> Vec<Arc<str>> {
  let mut out = Vec::new();
  for p in &lambda.params {
    collect_synthetic_id_generics(&p.ty, &mut out);
  }
  collect_synthetic_id_generics(&lambda.return_ty, &mut out);
  out
}

#[allow(clippy::rc_buffer)]
fn build_typed_fn_type(
  lambda: &TypedFn,
  generics: Vec<Arc<str>>,
  where_bounds: Arc<Vec<crate::calcit::CalcitGenericBound>>,
  features: Arc<HashSet<EdnTag>>,
  open_reason: crate::calcit::FnOpenReasonNote,
) -> Arc<CalcitTypeAnnotation> {
  Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
    open_reason,
    cases: Default::default(),
    guard: None,
    runtime_arity: None,
    generics: Arc::new(generics),
    where_bounds,
    arg_types: lambda.params.iter().map(|p| p.ty.clone()).collect(),
    return_type: lambda.return_ty.clone(),
    fn_kind: crate::calcit::SchemaKind::Fn,
    rest_type: lambda.rest_param.as_ref().map(|p| match p.ty.as_ref() {
      CalcitTypeAnnotation::List(inner) => inner.clone(),
      _ => p.ty.clone(),
    }),
    features,
  })))
}

pub(super) fn fn_type_from_typed_fn_with_hint(lambda: &TypedFn, hint: Option<&CalcitTypeAnnotation>) -> Arc<CalcitTypeAnnotation> {
  let (mut generics_vec, where_bounds, features, open_reason) = hint
    .and_then(|s| s.resolve_to_fn())
    .map(|sig| {
      let norm_generics: Vec<Arc<str>> = sig
        .generics
        .iter()
        .map(|g| {
          let bare = crate::calcit::type_annotation::source_type_variable(g).trim_start_matches('\'');
          Arc::from(bare)
        })
        .collect();
      (norm_generics, sig.where_bounds.clone(), sig.features.clone(), sig.open_reason)
    })
    .unwrap_or_else(|| (vec![], Arc::new(vec![]), Arc::new(HashSet::new()), Default::default()));
  if generics_vec.is_empty() {
    generics_vec = implicit_id_generics_for_lambda(lambda);
  }
  build_typed_fn_type(lambda, generics_vec, where_bounds, features, open_reason)
}

pub(super) fn fn_type_from_typed_fn_full(
  lambda: &TypedFn,
  features: Arc<HashSet<EdnTag>>,
  open_reason: crate::calcit::FnOpenReasonNote,
) -> Arc<CalcitTypeAnnotation> {
  build_typed_fn_type(
    lambda,
    implicit_id_generics_for_lambda(lambda),
    Arc::new(vec![]),
    features,
    open_reason,
  )
}

pub(super) fn extract_embedded_hint_fn_schema(items: &CalcitList) -> Option<Arc<CalcitTypeAnnotation>> {
  for item in items.iter().skip(3) {
    if let Some(parsed) = CalcitTypeAnnotation::extract_surrounding_fn_annotation_from_hint_form(item)
      .or_else(|| CalcitTypeAnnotation::extract_fn_annotation_from_hint_form(item))
      && !matches!(parsed.as_ref(), CalcitTypeAnnotation::Dynamic)
    {
      return Some(normalize_lexical_type_vars(&parsed));
    }
  }
  None
}

pub(super) fn expr_has_direct_await(expr: &TypedExpr) -> bool {
  match &expr.kind {
    TypedExprKind::JsHostBoundary(TypedJsHostOp::Await(_) | TypedJsHostOp::ForAwait { .. }) => true,
    TypedExprKind::Lambda(_) => false,
    TypedExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } if callee_ns.as_ref() == CORE_NS && callee_def.as_ref() == "&try-catch" => {
      if let [thunk, handler] = args.as_slice()
        && let TypedExprKind::Lambda(f) = &thunk.kind
        && f.params.is_empty()
      {
        f.body.iter().any(expr_has_direct_await) || expr_has_direct_await(handler)
      } else {
        args.iter().any(expr_has_direct_await)
      }
    }
    _ => {
      let mut hit = false;
      expr.for_each_child(|c| hit = hit || expr_has_direct_await(c));
      hit
    }
  }
}

pub(super) fn lower_fn_form(
  items: &CalcitList,
  schema: &CalcitTypeAnnotation,
  export_kind: TypedExportKind,
  compiled: &program::CompiledProgram,
) -> TypedFn {
  let embedded_schema = if matches!(schema, CalcitTypeAnnotation::Dynamic) {
    extract_embedded_hint_fn_schema(items)
  } else {
    None
  };
  let effective_schema = embedded_schema.as_deref().unwrap_or(schema);
  let fn_sig = effective_schema.resolve_to_fn();
  let _generics_guard = LoweringGenericsGuard::enter(fn_sig.as_ref().map_or(&[], |s| s.generics.as_slice()));
  let mut params = Vec::new();
  let mut rest_param = None;
  let mut scope: HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>> = HashMap::new();

  if let Some(Calcit::List(raw_params)) = items.get(2) {
    let mut next_is_rest = false;
    let mut arg_index = 0usize;
    for raw in raw_params.iter() {
      match raw {
        Calcit::Syntax(CalcitSyntax::ArgSpread, _) => {
          next_is_rest = true;
        }
        Calcit::Local(local) => {
          let raw_ty = if !matches!(local.type_info.as_ref(), CalcitTypeAnnotation::Dynamic) {
            if next_is_rest && let CalcitTypeAnnotation::Variadic(inner) = local.type_info.as_ref() {
              Arc::new(CalcitTypeAnnotation::List(inner.clone()))
            } else {
              local.type_info.clone()
            }
          } else if next_is_rest {
            fn_sig
              .as_ref()
              .and_then(|sig| sig.rest_type.clone())
              .map(|item| Arc::new(CalcitTypeAnnotation::List(item)))
              .unwrap_or_else(|| DYNAMIC_TYPE.clone())
          } else {
            fn_sig
              .as_ref()
              .and_then(|sig| sig.arg_types.get(arg_index).cloned())
              .unwrap_or_else(|| DYNAMIC_TYPE.clone())
          };
          let ty = normalize_lexical_type_vars(&raw_ty);
          scope.insert((local.sym.clone(), local.idx), ty.clone());
          let param = TypedParam {
            sym: local.sym.clone(),
            idx: local.idx,
            ty,
          };
          if next_is_rest {
            rest_param = Some(param);
            next_is_rest = false;
          } else {
            params.push(param);
            arg_index += 1;
          }
        }
        _ => {}
      }
    }
  }

  let mut body: Vec<TypedExpr> = if matches!(export_kind, TypedExportKind::WasmImport { .. } | TypedExportKind::JsFfi { .. }) {
    vec![]
  } else {
    items
      .iter()
      .skip(3)
      .filter(|item| !is_hint_fn_form(item))
      .map(|item| lower_expr(item, &mut scope, compiled))
      .collect()
  };
  coerce_non_tail_statements_to_unit(&mut body);

  let return_ty = normalize_lexical_type_vars(
    &fn_sig
      .as_ref()
      .map(|sig| sig.return_type.clone())
      .or_else(|| body.last().map(|expr| expr.ty.clone()))
      .unwrap_or_else(|| DYNAMIC_TYPE.clone()),
  );

  if !matches!(return_ty.as_ref(), CalcitTypeAnnotation::Dynamic)
    && let Some(tail) = body.last_mut()
  {
    coerce_expr_to_expected_type(tail, &return_ty);
  }

  let is_async = fn_sig.as_ref().is_some_and(|sig| sig.is_async_invocation())
    || items.iter().skip(3).any(CalcitTypeAnnotation::hint_form_marks_async)
    || body.iter().any(expr_has_direct_await);

  TypedFn {
    params,
    rest_param,
    return_ty,
    body,
    export_kind,
    is_async,
  }
}

pub(super) fn lower_runtime_fn(
  info: &CalcitFn,
  schema_override: Option<&CalcitTypeAnnotation>,
  compiled: &program::CompiledProgram,
) -> TypedFn {
  let override_sig = schema_override.and_then(|s| s.resolve_to_fn());
  let mut active_generics: Vec<Arc<str>> = info.generics.iter().cloned().collect();
  if let Some(sig) = &override_sig {
    active_generics.extend(sig.generics.iter().cloned());
  }
  let _generics_guard = LoweringGenericsGuard::enter(&active_generics);
  let mut params = Vec::new();
  let mut rest_param = None;
  let mut scope: HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>> = HashMap::new();

  match info.args.as_ref() {
    CalcitFnArgs::Args(indices) => {
      for (arg_index, &idx) in indices.iter().enumerate() {
        let sym: Arc<str> = Arc::from(CalcitLocal::read_name(idx));
        let raw_ty = info
          .arg_types
          .get(arg_index)
          .filter(|t| !matches!(t.as_ref(), CalcitTypeAnnotation::Dynamic))
          .cloned()
          .or_else(|| override_sig.as_ref().and_then(|sig| sig.arg_types.get(arg_index).cloned()))
          .unwrap_or_else(|| DYNAMIC_TYPE.clone());
        let ty = normalize_lexical_type_vars(&raw_ty);
        scope.insert((sym.clone(), idx), ty.clone());
        params.push(TypedParam { sym, idx, ty });
      }
    }
    CalcitFnArgs::MarkedArgs(labels) => {
      let mut next_is_rest = false;
      let mut arg_index = 0usize;
      for label in labels {
        match label {
          CalcitArgLabel::RestMark => {
            next_is_rest = true;
          }
          CalcitArgLabel::Idx(idx) => {
            let sym: Arc<str> = Arc::from(CalcitLocal::read_name(*idx));
            let ty = normalize_lexical_type_vars(&if next_is_rest {
              info
                .rest_type
                .clone()
                .or_else(|| override_sig.as_ref().and_then(|sig| sig.rest_type.clone()))
                .map(|item| Arc::new(CalcitTypeAnnotation::List(item)))
                .unwrap_or_else(|| DYNAMIC_TYPE.clone())
            } else {
              info
                .arg_types
                .get(arg_index)
                .filter(|t| !matches!(t.as_ref(), CalcitTypeAnnotation::Dynamic))
                .cloned()
                .or_else(|| override_sig.as_ref().and_then(|sig| sig.arg_types.get(arg_index).cloned()))
                .unwrap_or_else(|| DYNAMIC_TYPE.clone())
            });
            scope.insert((sym.clone(), *idx), ty.clone());
            let param = TypedParam { sym, idx: *idx, ty };
            if next_is_rest {
              rest_param = Some(param);
              next_is_rest = false;
            } else {
              params.push(param);
              arg_index += 1;
            }
          }
        }
      }
    }
  }

  let mut body: Vec<TypedExpr> = info
    .body
    .iter()
    .filter(|item| !is_hint_fn_form(item))
    .map(|item| lower_expr(item, &mut scope, compiled))
    .collect();
  coerce_non_tail_statements_to_unit(&mut body);

  let return_ty = normalize_lexical_type_vars(&if !matches!(info.return_type.as_ref(), CalcitTypeAnnotation::Dynamic) {
    info.return_type.clone()
  } else if let Some(sig) = &override_sig
    && !matches!(sig.return_type.as_ref(), CalcitTypeAnnotation::Dynamic)
  {
    sig.return_type.clone()
  } else {
    body.last().map(|expr| expr.ty.clone()).unwrap_or_else(|| DYNAMIC_TYPE.clone())
  });

  if !matches!(return_ty.as_ref(), CalcitTypeAnnotation::Dynamic)
    && let Some(tail) = body.last_mut()
  {
    coerce_expr_to_expected_type(tail, &return_ty);
  }

  let is_async = info.body.iter().any(CalcitTypeAnnotation::hint_form_marks_async) || body.iter().any(expr_has_direct_await);

  TypedFn {
    params,
    rest_param,
    return_ty,
    body,
    export_kind: TypedExportKind::Normal,
    is_async,
  }
}

pub(super) fn is_hint_fn_form(expr: &Calcit) -> bool {
  match expr {
    Calcit::List(items) => {
      matches!(items.first(), Some(Calcit::Syntax(CalcitSyntax::HintFn, _)))
        || matches!(
          items.call_kind(),
          crate::calcit::CalcitCallKind::GeneratedFnHint | crate::calcit::CalcitCallKind::TypedFnHint(_, _)
        )
    }
    _ => false,
  }
}
