//! Trailing `Option<T>` argument padding across a lowered `TypedProgram`.

use std::collections::HashMap;
use std::sync::Arc;

use cirru_edn::EdnTag;

use crate::calcit::{CORE_NS, Calcit, CalcitEnumDef, CalcitTypeAnnotation};
use crate::program;

use super::super::ast::{TypedDefKind, TypedExpr, TypedExprKind, TypedFn, TypedProgram};
use super::super::call_inference::lookup_import_type_by_ns_def;
use super::super::lower_nominal::collect_type_var_bindings;
use super::super::normalize_lexical_type_vars;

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

pub(super) fn pad_trailing_option_calls_in_program(program: &mut TypedProgram, compiled: &program::CompiledProgram) {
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
      && sig.has_trailing_optional_params()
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
  let Some(missing_types) = crate::calcit::missing_trailing_option_types(param_types, args.len()) else {
    return;
  };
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
  for missing_ty in missing_types {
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
            .filter(|sig| sig.has_trailing_optional_params())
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
