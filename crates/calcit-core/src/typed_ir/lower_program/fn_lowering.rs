//! Function-level lowering (`defn` / `fn` forms and runtime `CalcitFn` values).

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use cirru_edn::EdnTag;

use crate::calcit::{
  CORE_NS, Calcit, CalcitArgLabel, CalcitFn, CalcitFnArgs, CalcitList, CalcitLocal, CalcitSyntax, CalcitTypeAnnotation, DYNAMIC_TYPE,
};
use crate::program;

use super::super::ast::{TypedExportKind, TypedExpr, TypedExprKind, TypedFn, TypedJsHostOp, TypedParam};
use super::super::lower_expr::lower_expr;
use super::super::lower_nominal::{coerce_expr_to_expected_type, coerce_non_tail_statements_to_unit};
use super::super::{LoweringGenericsGuard, normalize_lexical_type_vars};

pub(in crate::typed_ir) fn fn_type_from_typed_fn(lambda: &TypedFn) -> Arc<CalcitTypeAnnotation> {
  lambda.to_fn_type()
}

pub(in crate::typed_ir) fn fn_type_from_typed_fn_with_hint(
  lambda: &TypedFn,
  hint: Option<&CalcitTypeAnnotation>,
) -> Arc<CalcitTypeAnnotation> {
  let (mut generics_vec, where_bounds, features, open_reason) = hint
    .and_then(|s| s.resolve_to_fn())
    .map(|sig| {
      let norm_generics: Vec<Arc<str>> = sig
        .generics
        .iter()
        .map(|g| Arc::from(CalcitTypeAnnotation::canonical_type_var_name(g)))
        .collect();
      (norm_generics, sig.where_bounds.clone(), sig.features.clone(), sig.open_reason)
    })
    .unwrap_or_else(|| (vec![], Arc::new(vec![]), Arc::new(HashSet::new()), Default::default()));
  if generics_vec.is_empty() {
    generics_vec = lambda.implicit_synthetic_generics();
  }
  lambda.to_fn_type_full(generics_vec, where_bounds, features, open_reason)
}

pub(in crate::typed_ir) fn fn_type_from_typed_fn_full(
  lambda: &TypedFn,
  features: Arc<HashSet<EdnTag>>,
  open_reason: crate::calcit::FnOpenReasonNote,
) -> Arc<CalcitTypeAnnotation> {
  lambda.to_fn_type_full(lambda.implicit_synthetic_generics(), Arc::new(vec![]), features, open_reason)
}

pub(in crate::typed_ir) fn extract_embedded_hint_fn_schema(items: &CalcitList) -> Option<Arc<CalcitTypeAnnotation>> {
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

pub(in crate::typed_ir) fn expr_has_direct_await(expr: &TypedExpr) -> bool {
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

pub(in crate::typed_ir) fn lower_fn_form(
  items: &CalcitList,
  schema: &CalcitTypeAnnotation,
  export_kind: TypedExportKind,
  compiled: &program::CompiledProgram,
) -> TypedFn {
  lower_fn_form_with_scope(items, schema, export_kind, None, compiled)
}

type LocalScopeMap = HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>;

pub(in crate::typed_ir) fn lower_fn_form_with_scope(
  items: &CalcitList,
  schema: &CalcitTypeAnnotation,
  export_kind: TypedExportKind,
  outer_scope: Option<&LocalScopeMap>,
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
  if let Some(outer) = outer_scope {
    for (key, ty) in outer {
      if matches!(ty.as_ref(), CalcitTypeAnnotation::BufList(inner) if !matches!(inner.as_ref(), CalcitTypeAnnotation::Never)) {
        scope.insert(key.clone(), ty.clone());
      }
    }
  }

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

pub(in crate::typed_ir) fn lower_runtime_fn(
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

  let export_kind = match &info.usage.wasm_import {
    Some((module, symbol)) => TypedExportKind::WasmImport {
      module: module.to_string(),
      symbol: symbol.to_string(),
    },
    None => TypedExportKind::Normal,
  };

  let mut body: Vec<TypedExpr> = if matches!(export_kind, TypedExportKind::WasmImport { .. }) {
    vec![]
  } else {
    info
      .body
      .iter()
      .filter(|item| !is_hint_fn_form(item))
      .map(|item| lower_expr(item, &mut scope, compiled))
      .collect()
  };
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
    export_kind,
    is_async,
  }
}

pub(in crate::typed_ir) fn is_hint_fn_form(expr: &Calcit) -> bool {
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
