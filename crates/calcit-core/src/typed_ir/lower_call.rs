//! Spread call lowering, quote/list literal lowering, and local callable schema inference.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use cirru_edn::EdnTag;

use crate::calcit::{
  CORE_NS, Calcit, CalcitEnumDef, CalcitFnTypeAnnotation, CalcitList, CalcitProc, CalcitStructDef, CalcitStructValue, CalcitSyntax,
  CalcitTypeAnnotation, DYNAMIC_TYPE, MethodKind,
};
use crate::program;

use super::ast::{TypedExpr, TypedExprKind, TypedJsHostOp, TypedLiteral, TypedParam};
use super::audit::is_dynamic_expr_type;
use super::call_inference::{
  infer_import_call_return_type, infer_proc_return_type, instantiate_fn_signature_return, instantiate_matching_fn_case,
};
use super::js_ffi::{extract_external_traits_from_type, js_nullish_host_type, resolve_external_js_property_name};
use super::lower_expr::lower_expr;
use super::lower_nominal::{
  infer_homogeneous_type, lookup_trait_method_return_type_with_args, resolve_method_return_type_with_args, resolve_trait_def_from_expr,
};
use super::lower_program::is_hint_fn_form;
use super::normalize_lexical_type_vars;

pub(super) fn build_adhoc_anonymous_enum_def(variant: &EdnTag, payloads: &[TypedExpr]) -> Option<Arc<CalcitEnumDef>> {
  let value_cell = if payloads.is_empty() {
    Calcit::Nil
  } else {
    let items: Vec<Calcit> = payloads.iter().map(|p| p.ty.to_calcit()).collect();
    Calcit::List(Arc::new(CalcitList::from(items.as_slice())))
  };
  let struct_def = CalcitStructDef::from_fields(EdnTag::new("AnonymousEnum"), vec![variant.clone()]);
  let struct_val = CalcitStructValue::from_values(Arc::new(struct_def), vec![value_cell]);
  CalcitEnumDef::from_struct(struct_val)
    .ok()
    .map(|def| Arc::new(def.with_definition_ref(CORE_NS, "AnonymousEnum")))
}

pub(super) fn infer_buflist_local_elem_type<'a>(
  buf_sym: &Arc<str>,
  buf_idx: u16,
  raw_body: impl Iterator<Item = &'a Calcit>,
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) -> Option<Arc<CalcitTypeAnnotation>> {
  let mut pushed_tys: Vec<Arc<CalcitTypeAnnotation>> = Vec::new();
  let mut preview_scope = scope.clone();
  for stmt in raw_body {
    collect_buflist_writes(buf_sym, buf_idx, stmt, &mut preview_scope, compiled, &mut pushed_tys);
  }
  if pushed_tys.is_empty() {
    return None;
  }
  let elem_ty = infer_homogeneous_type(pushed_tys.iter());
  if matches!(elem_ty.as_ref(), CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::Never) {
    None
  } else {
    Some(elem_ty)
  }
}

fn collect_buflist_writes(
  buf_sym: &Arc<str>,
  buf_idx: u16,
  expr: &Calcit,
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
  out: &mut Vec<Arc<CalcitTypeAnnotation>>,
) {
  let Calcit::List(items) = expr else {
    return;
  };
  match items.first() {
    Some(Calcit::Syntax(CalcitSyntax::CoreLet, _)) => {
      let saved = scope.clone();
      if let Some(Calcit::List(pair)) = items.get(1)
        && let (Some(Calcit::Local(local)), Some(raw_init)) = (pair.first(), pair.get(1))
      {
        collect_buflist_writes(buf_sym, buf_idx, raw_init, scope, compiled, out);
        let init = lower_expr(raw_init, scope, compiled);
        let local_ty = normalize_lexical_type_vars(&local.type_info);
        let ty = if !matches!(local_ty.as_ref(), CalcitTypeAnnotation::Dynamic) {
          local_ty
        } else {
          init.ty
        };
        scope.insert((local.sym.clone(), local.idx), ty);
      }
      for child in items.iter().skip(2) {
        collect_buflist_writes(buf_sym, buf_idx, child, scope, compiled, out);
      }
      *scope = saved;
    }
    Some(Calcit::Proc(CalcitProc::NativeBufListPush)) if items.len() == 3 => {
      if let Some(Calcit::Local(target)) = items.get(1)
        && target.sym == *buf_sym
        && target.idx == buf_idx
        && let Some(val_expr) = items.get(2)
      {
        let lowered = lower_expr(val_expr, scope, compiled);
        out.push(lowered.ty);
      }
      for child in items.iter().skip(1) {
        collect_buflist_writes(buf_sym, buf_idx, child, scope, compiled, out);
      }
    }
    Some(Calcit::Proc(CalcitProc::NativeBufListConcat)) if items.len() == 3 => {
      if let Some(Calcit::Local(target)) = items.get(1)
        && target.sym == *buf_sym
        && target.idx == buf_idx
        && let Some(xs_expr) = items.get(2)
      {
        let lowered = lower_expr(xs_expr, scope, compiled);
        if let CalcitTypeAnnotation::List(elem) = CalcitTypeAnnotation::expand_schema_alias(&lowered.ty).as_ref() {
          out.push(elem.clone());
        }
      }
      for child in items.iter().skip(1) {
        collect_buflist_writes(buf_sym, buf_idx, child, scope, compiled, out);
      }
    }
    Some(Calcit::Syntax(CalcitSyntax::Defn | CalcitSyntax::Quote, _)) => {}
    _ => {
      for child in items.iter() {
        collect_buflist_writes(buf_sym, buf_idx, child, scope, compiled, out);
      }
    }
  }
}

pub(super) fn lower_quote_expr(items: &CalcitList) -> TypedExpr {
  let Some(datum) = items.get(1) else {
    return TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::Nil),
      kind: TypedExprKind::Literal(TypedLiteral::Nil),
      location: None,
    };
  };
  match datum {
    Calcit::Unit => TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::Unit),
      kind: TypedExprKind::Literal(TypedLiteral::Unit),
      location: None,
    },
    Calcit::Nil => TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::Nil),
      kind: TypedExprKind::Literal(TypedLiteral::Nil),
      location: None,
    },
    Calcit::Bool(b) => TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::Bool),
      kind: TypedExprKind::Literal(TypedLiteral::Bool(*b)),
      location: None,
    },
    Calcit::Number(n) => TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::Number),
      kind: TypedExprKind::Literal(TypedLiteral::Number(*n)),
      location: None,
    },
    Calcit::Str(s) => TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::String),
      kind: TypedExprKind::Literal(TypedLiteral::Str(s.clone())),
      location: None,
    },
    Calcit::Tag(t) => TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::Tag),
      kind: TypedExprKind::Literal(TypedLiteral::Tag(t.clone())),
      location: None,
    },
    Calcit::Symbol { sym, .. } => TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::Symbol),
      kind: TypedExprKind::CallProc {
        proc: CalcitProc::TurnSymbol,
        args: vec![TypedExpr {
          ty: Arc::new(CalcitTypeAnnotation::String),
          kind: TypedExprKind::Literal(TypedLiteral::Str(sym.clone())),
          location: None,
        }],
      },
      location: None,
    },
    Calcit::List(xs) => {
      let mut elems = Vec::with_capacity(xs.len());
      for item in xs.iter() {
        let sub_list = CalcitList::from(&[Calcit::Syntax(CalcitSyntax::Quote, Arc::from(CORE_NS)), item.clone()]);
        let lowered = lower_quote_expr(&sub_list);
        if matches!(lowered.kind, TypedExprKind::Opaque(_)) || is_dynamic_expr_type(&lowered.ty) {
          return TypedExpr {
            ty: DYNAMIC_TYPE.clone(),
            kind: TypedExprKind::Opaque(Calcit::List(Arc::new(CalcitList::from(&[
              Calcit::Syntax(CalcitSyntax::Quote, Arc::from(CORE_NS)),
              datum.clone(),
            ])))),
            location: None,
          };
        }
        elems.push(lowered);
      }
      let hom = infer_homogeneous_type(elems.iter().map(|e| &e.ty));
      if elems.is_empty() || !is_dynamic_expr_type(&hom) {
        TypedExpr {
          ty: Arc::new(CalcitTypeAnnotation::List(hom.clone())),
          kind: TypedExprKind::ListLiteral {
            elem_ty: hom,
            elements: elems,
          },
          location: None,
        }
      } else {
        TypedExpr {
          ty: Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(elems.iter().map(|e| e.ty.clone()).collect()))),
          kind: TypedExprKind::TupleLiteral { elements: elems },
          location: None,
        }
      }
    }
    other => TypedExpr {
      ty: DYNAMIC_TYPE.clone(),
      kind: TypedExprKind::Opaque(Calcit::List(Arc::new(CalcitList::from(&[
        Calcit::Syntax(CalcitSyntax::Quote, Arc::from(CORE_NS)),
        other.clone(),
      ])))),
      location: None,
    },
  }
}

pub(super) fn lower_args_with_spread<'a, I>(
  raw_iter: I,
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) -> (Vec<TypedExpr>, Vec<usize>, Vec<&'a Calcit>)
where
  I: Iterator<Item = &'a Calcit>,
{
  let mut args = Vec::new();
  let mut spread_indices = Vec::new();
  let mut raw_args = Vec::new();
  let mut next_is_spread = false;
  for item in raw_iter {
    if matches!(item, Calcit::Syntax(CalcitSyntax::ArgSpread, _)) {
      next_is_spread = true;
      continue;
    }
    if next_is_spread {
      spread_indices.push(args.len());
      next_is_spread = false;
    }
    raw_args.push(item);
    args.push(lower_expr(item, scope, compiled));
  }
  (args, spread_indices, raw_args)
}

pub(super) fn lower_list_literal_with_spread(
  items: &CalcitList,
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) -> TypedExpr {
  let mut segments: Vec<TypedExpr> = Vec::new();
  let mut current_elems: Vec<TypedExpr> = Vec::new();
  let mut elem_tys: Vec<Arc<CalcitTypeAnnotation>> = Vec::new();
  let mut fixed_tuple_slots: Option<Vec<Arc<CalcitTypeAnnotation>>> = Some(Vec::new());
  let mut next_is_spread = false;
  for item in items.iter().skip(1) {
    if matches!(item, Calcit::Syntax(CalcitSyntax::ArgSpread, _)) {
      next_is_spread = true;
      continue;
    }
    if next_is_spread {
      next_is_spread = false;
      if !current_elems.is_empty() {
        let seg_elem_ty = infer_homogeneous_type(current_elems.iter().map(|e| &e.ty));
        let elems = std::mem::take(&mut current_elems);
        segments.push(TypedExpr {
          ty: Arc::new(CalcitTypeAnnotation::List(seg_elem_ty)),
          kind: TypedExprKind::ListLiteral {
            elem_ty: DYNAMIC_TYPE.clone(),
            elements: elems,
          },
          location: None,
        });
      }
      let spread_expr = lower_expr(item, scope, compiled);
      let spread_elem_ty = match CalcitTypeAnnotation::expand_schema_alias(&spread_expr.ty).as_ref() {
        CalcitTypeAnnotation::List(inner) => {
          fixed_tuple_slots = None;
          inner.clone()
        }
        CalcitTypeAnnotation::Tuple(slots) => {
          if let Some(acc) = &mut fixed_tuple_slots {
            acc.extend(slots.iter().cloned());
          }
          CalcitTypeAnnotation::homogeneous_tuple_item(slots)
            .cloned()
            .unwrap_or_else(|| DYNAMIC_TYPE.clone())
        }
        _ => {
          fixed_tuple_slots = None;
          DYNAMIC_TYPE.clone()
        }
      };
      elem_tys.push(spread_elem_ty);
      segments.push(spread_expr);
    } else {
      let lowered = lower_expr(item, scope, compiled);
      if let Some(acc) = &mut fixed_tuple_slots {
        acc.push(lowered.ty.clone());
      }
      elem_tys.push(lowered.ty.clone());
      current_elems.push(lowered);
    }
  }
  if !current_elems.is_empty() {
    let seg_elem_ty = infer_homogeneous_type(current_elems.iter().map(|e| &e.ty));
    segments.push(TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::List(seg_elem_ty)),
      kind: TypedExprKind::ListLiteral {
        elem_ty: DYNAMIC_TYPE.clone(),
        elements: current_elems,
      },
      location: None,
    });
  }
  let unified_elem_ty = infer_homogeneous_type(elem_tys.iter());
  for seg in &mut segments {
    if let TypedExprKind::ListLiteral { elem_ty, elements } = &mut seg.kind {
      let seg_ty = if matches!(unified_elem_ty.as_ref(), CalcitTypeAnnotation::Dynamic) {
        infer_homogeneous_type(elements.iter().map(|e| &e.ty))
      } else {
        unified_elem_ty.clone()
      };
      *elem_ty = seg_ty.clone();
      seg.ty = Arc::new(CalcitTypeAnnotation::List(seg_ty));
    }
  }
  let list_ty = match (&unified_elem_ty.as_ref(), fixed_tuple_slots) {
    (CalcitTypeAnnotation::Dynamic, Some(slots)) if slots.iter().all(|s| !is_dynamic_expr_type(s)) => {
      Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(slots)))
    }
    _ => Arc::new(CalcitTypeAnnotation::List(unified_elem_ty.clone())),
  };
  if segments.is_empty() {
    TypedExpr {
      ty: list_ty,
      kind: TypedExprKind::ListLiteral {
        elem_ty: unified_elem_ty,
        elements: vec![],
      },
      location: None,
    }
  } else {
    TypedExpr {
      ty: list_ty,
      kind: TypedExprKind::CallProc {
        proc: CalcitProc::NativeListConcat,
        args: segments,
      },
      location: None,
    }
  }
}

pub(super) fn find_assert_type_for_local<'a>(
  sym: &Arc<str>,
  idx: u16,
  exprs: impl IntoIterator<Item = &'a Calcit>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  for expr in exprs {
    let Calcit::List(items) = expr else {
      continue;
    };
    match items.first() {
      Some(Calcit::Syntax(CalcitSyntax::AssertType, _)) => {
        if let (Some(Calcit::Local(loc)), Some(type_form)) = (items.get(1), items.get(2))
          && loc.idx == idx
          && loc.sym == *sym
        {
          let desugared = crate::calcit::type_expr::desugar_quoted_form(type_form)
            .or_else(|| crate::calcit::type_expr::desugar_bare_form(type_form))
            .and_then(Result::ok);
          let parsed = normalize_lexical_type_vars(&CalcitTypeAnnotation::parse_type_annotation_form_with_generics(
            desugared.as_ref().unwrap_or(type_form),
            &[],
          ));
          if matches!(parsed.as_ref(), CalcitTypeAnnotation::Fn(_)) {
            return Some(parsed);
          }
        }
      }
      Some(Calcit::Syntax(CalcitSyntax::CoreLet, _)) => {
        if let Some(Calcit::List(pair)) = items.get(1)
          && let Some(init) = pair.get(1)
          && let Some(found) = find_assert_type_for_local(sym, idx, std::iter::once(init))
        {
          return Some(found);
        }
        if let Some(found) = find_assert_type_for_local(sym, idx, items.iter().skip(2)) {
          return Some(found);
        }
      }
      _ => {}
    }
  }
  None
}

pub(super) fn infer_local_lambda_fn_schema_from_calls<'a>(
  sym: &Arc<str>,
  idx: u16,
  fn_items: &CalcitList,
  exprs: impl IntoIterator<Item = &'a Calcit>,
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) -> Option<Arc<CalcitTypeAnnotation>> {
  if fn_items.get(3).is_some_and(is_hint_fn_form) {
    return None;
  }
  let Some(Calcit::List(raw_params)) = fn_items.get(2) else {
    return None;
  };
  let mut fixed_count = 0usize;
  let mut has_rest = false;
  let mut next_is_rest = false;
  for p in raw_params.iter() {
    if matches!(p, Calcit::Syntax(CalcitSyntax::ArgSpread, _)) {
      has_rest = true;
      next_is_rest = true;
      continue;
    }
    if matches!(p, Calcit::Local(_)) {
      if next_is_rest {
        next_is_rest = false;
      } else {
        fixed_count += 1;
      }
    }
  }
  if fixed_count == 0 && !has_rest {
    return None;
  }
  infer_local_fn_schema_by_arity(sym, idx, fixed_count, has_rest, exprs, scope, compiled)
}

pub(super) fn infer_local_runtime_fn_schema_from_calls<'a>(
  sym: &Arc<str>,
  idx: u16,
  info: &crate::calcit::CalcitFn,
  exprs: impl IntoIterator<Item = &'a Calcit>,
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) -> Option<Arc<CalcitTypeAnnotation>> {
  if info.body.first().is_some_and(is_hint_fn_form) {
    return None;
  }
  match info.args.as_ref() {
    crate::calcit::CalcitFnArgs::Args(param_indices) => {
      if param_indices.is_empty() {
        return None;
      }
      infer_local_fn_schema_by_arity(sym, idx, param_indices.len(), false, exprs, scope, compiled)
    }
    crate::calcit::CalcitFnArgs::MarkedArgs(labels) => {
      let mut fixed_count = 0usize;
      let mut has_rest = false;
      let mut next_is_rest = false;
      for label in labels {
        match label {
          crate::calcit::CalcitArgLabel::RestMark => {
            has_rest = true;
            next_is_rest = true;
          }
          crate::calcit::CalcitArgLabel::Idx(_) => {
            if next_is_rest {
              next_is_rest = false;
            } else {
              fixed_count += 1;
            }
          }
        }
      }
      if fixed_count == 0 && !has_rest {
        return None;
      }
      infer_local_fn_schema_by_arity(sym, idx, fixed_count, has_rest, exprs, scope, compiled)
    }
  }
}

fn infer_local_fn_schema_by_arity<'a>(
  sym: &Arc<str>,
  idx: u16,
  fixed_count: usize,
  has_rest: bool,
  exprs: impl IntoIterator<Item = &'a Calcit>,
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) -> Option<Arc<CalcitTypeAnnotation>> {
  struct ScanCtx<'s> {
    sym: &'s Arc<str>,
    idx: u16,
    fixed_count: usize,
    has_rest: bool,
    inferred_fixed: Option<Vec<Arc<CalcitTypeAnnotation>>>,
    inferred_rest: Option<Arc<CalcitTypeAnnotation>>,
  }
  impl ScanCtx<'_> {
    fn record_call_tys(&mut self, call_tys: Vec<Arc<CalcitTypeAnnotation>>) {
      if !call_tys.iter().all(|t| !is_dynamic_expr_type(t)) {
        return;
      }
      if !self.has_rest {
        if call_tys.len() == self.fixed_count && self.inferred_fixed.is_none() {
          self.inferred_fixed = Some(call_tys);
        }
      } else if call_tys.len() >= self.fixed_count {
        if self.inferred_fixed.is_none() {
          self.inferred_fixed = Some(call_tys[..self.fixed_count].to_vec());
        }
        if call_tys.len() > self.fixed_count {
          let rest_elem = infer_homogeneous_type(call_tys[self.fixed_count..].iter());
          if !is_dynamic_expr_type(&rest_elem)
            && (self.inferred_rest.is_none() || matches!(self.inferred_rest.as_deref(), Some(CalcitTypeAnnotation::Never)))
          {
            self.inferred_rest = Some(rest_elem);
          }
        } else if self.inferred_rest.is_none() {
          self.inferred_rest = Some(Arc::new(CalcitTypeAnnotation::Never));
        }
      }
    }
    fn scan(
      &mut self,
      expr: &Calcit,
      scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
      compiled: &program::CompiledProgram,
    ) {
      let Calcit::List(items) = expr else {
        return;
      };
      match items.first() {
        Some(Calcit::Local(loc))
          if loc.idx == self.idx
            && loc.sym == *self.sym
            && (if self.has_rest {
              items.len() > self.fixed_count
            } else {
              items.len() == self.fixed_count + 1
            }) =>
        {
          let arg_tys: Vec<Arc<CalcitTypeAnnotation>> = items.iter().skip(1).map(|a| lower_expr(a, scope, compiled).ty).collect();
          self.record_call_tys(arg_tys);
        }
        Some(Calcit::Syntax(CalcitSyntax::CallSpread, _)) => {
          if let Some(Calcit::Local(loc)) = items.get(1)
            && loc.idx == self.idx
            && loc.sym == *self.sym
          {
            let mut call_tys = Vec::new();
            let mut next_spread = false;
            for a in items.iter().skip(2) {
              if matches!(a, Calcit::Syntax(CalcitSyntax::ArgSpread, _)) {
                next_spread = true;
                continue;
              }
              let ty = lower_expr(a, scope, compiled).ty;
              if next_spread {
                next_spread = false;
                match CalcitTypeAnnotation::expand_schema_alias(&ty).as_ref() {
                  CalcitTypeAnnotation::Tuple(slots) => call_tys.extend(slots.iter().cloned()),
                  CalcitTypeAnnotation::List(elem) => {
                    let target_len = if self.has_rest { self.fixed_count + 1 } else { self.fixed_count };
                    while call_tys.len() < target_len {
                      call_tys.push(elem.clone());
                    }
                  }
                  _ => {}
                }
              } else {
                call_tys.push(ty);
              }
            }
            self.record_call_tys(call_tys);
          }
          for child in items.iter().skip(2) {
            self.scan(child, scope, compiled);
          }
        }
        Some(Calcit::Syntax(CalcitSyntax::Quote, _)) => {}
        _ => {
          for child in items.iter() {
            self.scan(child, scope, compiled);
          }
        }
      }
    }
  }
  let mut ctx = ScanCtx {
    sym,
    idx,
    fixed_count,
    has_rest,
    inferred_fixed: None,
    inferred_rest: None,
  };
  let mut preview_scope = scope.clone();
  for expr in exprs {
    ctx.scan(expr, &mut preview_scope, compiled);
  }
  let arg_types = ctx.inferred_fixed?;
  let rest_type = if has_rest {
    Some(ctx.inferred_rest.unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Never)))
  } else {
    None
  };
  Some(Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
    open_reason: Default::default(),
    cases: Default::default(),
    guard: None,
    runtime_arity: None,
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    arg_types,
    return_type: DYNAMIC_TYPE.clone(),
    fn_kind: crate::calcit::SchemaKind::Fn,
    rest_type,
    features: Arc::new(HashSet::new()),
  }))))
}

pub(super) fn lower_call_spread_expr(
  items: &CalcitList,
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) -> TypedExpr {
  let Some(raw_callee) = items.get(1) else {
    return TypedExpr {
      ty: DYNAMIC_TYPE.clone(),
      kind: TypedExprKind::Opaque(Calcit::List(Arc::new(items.clone()))),
      location: None,
    };
  };
  if let Calcit::Symbol { sym, .. } = raw_callee
    && sym.as_ref() == "js-array"
  {
    let (args, spread_indices, _) = lower_args_with_spread(items.iter().skip(2), scope, compiled);
    return TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::JsObject),
      kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::MethodCall {
        receiver: Box::new(TypedExpr {
          ty: Arc::new(CalcitTypeAnnotation::JsObject),
          kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::Global { name: Arc::from("Array") }),
          location: None,
        }),
        method: Arc::from("of"),
        args,
        spread_indices,
        optional: false,
      }),
      location: None,
    };
  }
  let mut segments: Vec<(bool, TypedExpr)> = Vec::new();
  let mut synth_args: Vec<TypedExpr> = Vec::new();
  let mut next_is_spread = false;
  let mut all_fixed_slots = true;
  for item in items.iter().skip(2) {
    if matches!(item, Calcit::Syntax(CalcitSyntax::ArgSpread, _)) {
      next_is_spread = true;
      continue;
    }
    let lowered = lower_expr(item, scope, compiled);
    if next_is_spread {
      match CalcitTypeAnnotation::expand_schema_alias(&lowered.ty).as_ref() {
        CalcitTypeAnnotation::List(elem) => {
          all_fixed_slots = false;
          synth_args.push(TypedExpr {
            ty: elem.clone(),
            kind: TypedExprKind::Literal(TypedLiteral::Unit),
            location: None,
          });
        }
        CalcitTypeAnnotation::Tuple(slots) => {
          if let TypedExprKind::TupleLiteral { elements } = &lowered.kind
            && elements.len() == slots.len()
          {
            synth_args.extend(elements.iter().cloned());
          } else {
            for slot in slots.iter() {
              synth_args.push(TypedExpr {
                ty: slot.clone(),
                kind: TypedExprKind::Literal(TypedLiteral::Unit),
                location: None,
              });
            }
          }
        }
        _ => {
          all_fixed_slots = false;
        }
      }
      segments.push((true, lowered));
      next_is_spread = false;
    } else {
      synth_args.push(lowered.clone());
      segments.push((false, lowered));
    }
  }
  if segments.is_empty() {
    return TypedExpr {
      ty: DYNAMIC_TYPE.clone(),
      kind: TypedExprKind::Opaque(Calcit::List(Arc::new(items.clone()))),
      location: None,
    };
  }
  let orig_segments = segments.clone();
  let first_spread_pos = segments.iter().position(|(is_spread, _)| *is_spread).unwrap_or(segments.len());
  let mut fixed_prefix_args: Vec<TypedExpr> = Vec::with_capacity(first_spread_pos);
  let mut tail_segments: Vec<(bool, TypedExpr)> = Vec::new();
  for (idx, seg) in segments.into_iter().enumerate() {
    if idx < first_spread_pos {
      fixed_prefix_args.push(seg.1);
    } else {
      tail_segments.push(seg);
    }
  }
  let tail_elem_tys: Vec<Arc<CalcitTypeAnnotation>> = tail_segments
    .iter()
    .map(|(is_spread, expr)| {
      if *is_spread {
        match CalcitTypeAnnotation::expand_schema_alias(&expr.ty).as_ref() {
          CalcitTypeAnnotation::List(inner) => inner.clone(),
          CalcitTypeAnnotation::Tuple(slots) => CalcitTypeAnnotation::homogeneous_tuple_item(slots)
            .cloned()
            .unwrap_or_else(|| DYNAMIC_TYPE.clone()),
          CalcitTypeAnnotation::Never => Arc::new(CalcitTypeAnnotation::Never),
          _ => DYNAMIC_TYPE.clone(),
        }
      } else {
        expr.ty.clone()
      }
    })
    .collect();
  let any_arg_diverges = fixed_prefix_args
    .iter()
    .any(|a| matches!(a.ty.as_ref(), CalcitTypeAnnotation::Never))
    || tail_segments
      .iter()
      .any(|(_, expr)| matches!(expr.ty.as_ref(), CalcitTypeAnnotation::Never));
  let tail_elem_ty = infer_homogeneous_type(tail_elem_tys.iter());
  let tail_list_ty = if matches!(tail_elem_ty.as_ref(), CalcitTypeAnnotation::Dynamic)
    && all_fixed_slots
    && synth_args.iter().skip(first_spread_pos).all(|a| !is_dynamic_expr_type(&a.ty))
  {
    Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(
      synth_args.iter().skip(first_spread_pos).map(|a| a.ty.clone()).collect(),
    )))
  } else {
    Arc::new(CalcitTypeAnnotation::List(tail_elem_ty))
  };
  let tail_args_list = if tail_segments.is_empty() {
    TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Never))),
      kind: TypedExprKind::ListLiteral {
        elem_ty: Arc::new(CalcitTypeAnnotation::Never),
        elements: vec![],
      },
      location: None,
    }
  } else if tail_segments.len() == 1 && tail_segments[0].0 {
    let only = tail_segments.into_iter().next().unwrap().1;
    if matches!(only.ty.as_ref(), CalcitTypeAnnotation::Never) {
      TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Never))),
        kind: TypedExprKind::CallProc {
          proc: CalcitProc::NativeListConcat,
          args: vec![only],
        },
        location: None,
      }
    } else {
      only
    }
  } else {
    let list_parts: Vec<TypedExpr> = tail_segments
      .into_iter()
      .map(|(is_spread, expr)| {
        if is_spread {
          expr
        } else {
          let single_ty = Arc::new(CalcitTypeAnnotation::List(expr.ty.clone()));
          TypedExpr {
            ty: single_ty,
            kind: TypedExprKind::ListLiteral {
              elem_ty: expr.ty.clone(),
              elements: vec![expr],
            },
            location: None,
          }
        }
      })
      .collect();
    TypedExpr {
      ty: tail_list_ty,
      kind: TypedExprKind::CallProc {
        proc: CalcitProc::NativeListConcat,
        args: list_parts,
      },
      location: None,
    }
  };
  if let Calcit::Method(method_name, method_kind) = raw_callee {
    if matches!(method_kind, MethodKind::InvokeNative | MethodKind::InvokeNativeOptional)
      && let Some(recv) = synth_args.first()
    {
      let mut fixed_prefix = Vec::new();
      let mut spread_indices = Vec::new();
      let mut raw_iter = items.iter().skip(3);
      while let Some(raw_arg) = raw_iter.next() {
        if matches!(raw_arg, Calcit::Syntax(CalcitSyntax::ArgSpread, _)) {
          if let Some(spread_raw) = raw_iter.next() {
            spread_indices.push(fixed_prefix.len());
            fixed_prefix.push(lower_expr(spread_raw, scope, compiled));
          }
        } else {
          fixed_prefix.push(lower_expr(raw_arg, scope, compiled));
        }
      }
      return TypedExpr {
        ty: js_nullish_host_type(),
        kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::MethodCall {
          receiver: Box::new(recv.clone()),
          method: method_name.clone(),
          args: fixed_prefix,
          spread_indices,
          optional: matches!(method_kind, MethodKind::InvokeNativeOptional),
        }),
        location: None,
      };
    }
    let ext_hint = match method_kind {
      MethodKind::ExternalInvoke(h) | MethodKind::Invoke(h) => Some(h),
      _ => None,
    };
    if let Some(recv) = synth_args.first() {
      let effective_recv_ty = if !extract_external_traits_from_type(&recv.ty).is_empty() {
        Some(&recv.ty)
      } else {
        ext_hint.filter(|h| !extract_external_traits_from_type(h).is_empty())
      };
      if let Some(ext_ty) = effective_recv_ty {
        let js_prop = resolve_external_js_property_name(ext_ty, method_name);
        let mut fixed_prefix = Vec::new();
        let mut spread_indices = Vec::new();
        let mut raw_iter = items.iter().skip(3);
        while let Some(raw_arg) = raw_iter.next() {
          if matches!(raw_arg, Calcit::Syntax(CalcitSyntax::ArgSpread, _)) {
            if let Some(spread_raw) = raw_iter.next() {
              spread_indices.push(fixed_prefix.len());
              fixed_prefix.push(lower_expr(spread_raw, scope, compiled));
            }
          } else {
            fixed_prefix.push(lower_expr(raw_arg, scope, compiled));
          }
        }
        let ret_ty = resolve_method_return_type_with_args(ext_ty, method_name, &synth_args[1..]).unwrap_or_else(js_nullish_host_type);
        return TypedExpr {
          ty: ret_ty,
          kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::MethodCall {
            receiver: Box::new(recv.clone()),
            method: js_prop.into(),
            args: fixed_prefix,
            spread_indices,
            optional: false,
          }),
          location: None,
        };
      }
    }
    let ret_ty = if any_arg_diverges {
      Arc::new(CalcitTypeAnnotation::Never)
    } else {
      synth_args
        .first()
        .and_then(|recv| {
          resolve_method_return_type_with_args(&recv.ty, method_name, &synth_args[1..])
            .or_else(|| ext_hint.and_then(|h| resolve_method_return_type_with_args(h, method_name, &synth_args[1..])))
        })
        .unwrap_or_else(|| DYNAMIC_TYPE.clone())
    };
    let mut call_args = Vec::with_capacity(2 + fixed_prefix_args.len());
    call_args.push(TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::String),
      kind: TypedExprKind::Literal(TypedLiteral::Str(method_name.clone())),
      location: None,
    });
    call_args.extend(fixed_prefix_args);
    call_args.push(tail_args_list);
    return TypedExpr {
      ty: ret_ty,
      kind: TypedExprKind::CallDirect {
        callee_ns: Arc::from(CORE_NS),
        callee_def: Arc::from("&method-spread"),
        args: call_args,
      },
      location: None,
    };
  }
  if let Calcit::Proc(proc) = raw_callee {
    if *proc == CalcitProc::NativeTraitCall {
      let extract_method_tag = |expr: &TypedExpr| -> Option<EdnTag> {
        match &expr.kind {
          TypedExprKind::Literal(TypedLiteral::Tag(t)) => Some(t.clone()),
          TypedExprKind::Literal(TypedLiteral::Str(s)) => {
            let trimmed = s.trim_start_matches(':').trim_start_matches('.');
            (!trimmed.is_empty()).then(|| EdnTag::from(trimmed))
          }
          _ => None,
        }
      };
      if all_fixed_slots
        && synth_args.len() >= 3
        && let Some(method) = extract_method_tag(&synth_args[1])
      {
        let has_non_lit_tuple_spread = orig_segments.iter().any(|(is_spread, seg_expr)| {
          *is_spread
            && match CalcitTypeAnnotation::expand_schema_alias(&seg_expr.ty).as_ref() {
              CalcitTypeAnnotation::Tuple(slots) => {
                !matches!(&seg_expr.kind, TypedExprKind::TupleLiteral { elements } if elements.len() == slots.len())
              }
              _ => false,
            }
        });
        let is_trivially_pure_arg = |e: &TypedExpr| {
          matches!(
            &e.kind,
            TypedExprKind::Literal(_) | TypedExprKind::TypeValue(_) | TypedExprKind::GlobalRef { .. }
          )
        };
        let mut exec_args: Vec<TypedExpr> = Vec::with_capacity(synth_args.len());
        let mut tuple_lets: Vec<(TypedParam, TypedExpr)> = Vec::new();
        let mut can_expand_exec = true;
        for (seg_idx, (is_spread, seg_expr)) in orig_segments.into_iter().enumerate() {
          if !is_spread {
            if has_non_lit_tuple_spread && !is_trivially_pure_arg(&seg_expr) {
              let tmp_sym: Arc<str> = Arc::from(format!("#arg_ord_{seg_idx}"));
              let tmp_idx = (61_000 + seg_idx) as u16;
              let tmp_ty = seg_expr.ty.clone();
              tuple_lets.push((
                TypedParam {
                  sym: tmp_sym.clone(),
                  idx: tmp_idx,
                  ty: tmp_ty.clone(),
                },
                seg_expr,
              ));
              exec_args.push(TypedExpr {
                ty: tmp_ty,
                kind: TypedExprKind::Local {
                  sym: tmp_sym,
                  idx: tmp_idx,
                },
                location: None,
              });
            } else {
              exec_args.push(seg_expr);
            }
            continue;
          }
          let expanded_seg_ty = CalcitTypeAnnotation::expand_schema_alias(&seg_expr.ty);
          let CalcitTypeAnnotation::Tuple(slots) = expanded_seg_ty.as_ref() else {
            can_expand_exec = false;
            break;
          };
          if let TypedExprKind::TupleLiteral { elements } = &seg_expr.kind
            && elements.len() == slots.len()
          {
            for (elem_i, elem) in elements.iter().cloned().enumerate() {
              if has_non_lit_tuple_spread && !is_trivially_pure_arg(&elem) {
                let tmp_sym: Arc<str> = Arc::from(format!("#tup_lit_{seg_idx}_{elem_i}"));
                let tmp_idx = (61_100 + seg_idx * 16 + elem_i) as u16;
                let tmp_ty = elem.ty.clone();
                tuple_lets.push((
                  TypedParam {
                    sym: tmp_sym.clone(),
                    idx: tmp_idx,
                    ty: tmp_ty.clone(),
                  },
                  elem,
                ));
                exec_args.push(TypedExpr {
                  ty: tmp_ty,
                  kind: TypedExprKind::Local {
                    sym: tmp_sym,
                    idx: tmp_idx,
                  },
                  location: None,
                });
              } else {
                exec_args.push(elem);
              }
            }
          } else {
            let tmp_sym: Arc<str> = Arc::from(format!("#tup_spread_{seg_idx}"));
            let tmp_idx = (61_200 + seg_idx) as u16;
            let tmp_ty = seg_expr.ty.clone();
            tuple_lets.push((
              TypedParam {
                sym: tmp_sym.clone(),
                idx: tmp_idx,
                ty: tmp_ty.clone(),
              },
              seg_expr,
            ));
            for (slot_i, slot_ty) in slots.iter().enumerate() {
              exec_args.push(TypedExpr {
                ty: slot_ty.clone(),
                kind: TypedExprKind::TupleNth {
                  tuple: Box::new(TypedExpr {
                    ty: tmp_ty.clone(),
                    kind: TypedExprKind::Local {
                      sym: tmp_sym.clone(),
                      idx: tmp_idx,
                    },
                    location: None,
                  }),
                  index: slot_i,
                },
                location: None,
              });
            }
          }
        }
        if can_expand_exec && exec_args.len() >= 3 {
          let mut exec_iter = exec_args.into_iter();
          let trait_ref = exec_iter.next().expect("checked >= 3");
          let _method_expr = exec_iter.next().expect("checked >= 3");
          let receiver = exec_iter.next().expect("checked >= 3");
          let extra_args: Vec<TypedExpr> = exec_iter.collect();
          let trait_def = items
            .get(2)
            .and_then(|e| resolve_trait_def_from_expr(e, compiled))
            .or_else(|| match trait_ref.ty.as_ref() {
              CalcitTypeAnnotation::Trait(t) | CalcitTypeAnnotation::DynTrait(t) => Some(t.clone()),
              _ => None,
            });
          let ty = if any_arg_diverges {
            Arc::new(CalcitTypeAnnotation::Never)
          } else {
            trait_def
              .as_ref()
              .and_then(|t| lookup_trait_method_return_type_with_args(t, method.ref_str(), &receiver.ty, &extra_args))
              .unwrap_or_else(|| DYNAMIC_TYPE.clone())
          };
          let mut out_expr = TypedExpr {
            ty: ty.clone(),
            kind: TypedExprKind::TraitCall {
              trait_def,
              trait_ref: Box::new(trait_ref),
              method,
              receiver: Box::new(receiver),
              args: extra_args,
            },
            location: None,
          };
          for (binding, init) in tuple_lets.into_iter().rev() {
            out_expr = TypedExpr {
              ty: ty.clone(),
              kind: TypedExprKind::Let {
                binding,
                init: Box::new(init),
                body: vec![out_expr],
              },
              location: None,
            };
          }
          return out_expr;
        }
      }
      if !fixed_prefix_args.is_empty()
        && synth_args.len() >= 3
        && let Some(method_tag) = synth_args.get(1).and_then(extract_method_tag)
      {
        let trait_ref_ty = &fixed_prefix_args[0].ty;
        let receiver_ty = &synth_args[2].ty;
        let trait_def = items
          .get(2)
          .and_then(|e| resolve_trait_def_from_expr(e, compiled))
          .or_else(|| match trait_ref_ty.as_ref() {
            CalcitTypeAnnotation::Trait(t) | CalcitTypeAnnotation::DynTrait(t) => Some(t.clone()),
            _ => None,
          });
        if let Some(ret_ty) = trait_def
          .as_ref()
          .and_then(|t| lookup_trait_method_return_type_with_args(t, method_tag.ref_str(), receiver_ty, &synth_args[3..]))
          && !is_dynamic_expr_type(&ret_ty)
        {
          let mut call_args = Vec::with_capacity(2 + fixed_prefix_args.len());
          call_args.push(TypedExpr {
            ty: Arc::new(CalcitTypeAnnotation::String),
            kind: TypedExprKind::Literal(TypedLiteral::Str(Arc::from(CalcitProc::NativeTraitCall.as_ref()))),
            location: None,
          });
          call_args.extend(fixed_prefix_args);
          call_args.push(tail_args_list);
          return TypedExpr {
            ty: if any_arg_diverges {
              Arc::new(CalcitTypeAnnotation::Never)
            } else {
              ret_ty
            },
            kind: TypedExprKind::CallDirect {
              callee_ns: Arc::from(CORE_NS),
              callee_def: Arc::from("&apply-proc"),
              args: call_args,
            },
            location: None,
          };
        }
      }
    }
    let mut ty = infer_proc_return_type(*proc, &synth_args);
    if *proc == CalcitProc::List
      && is_dynamic_expr_type(&ty)
      && all_fixed_slots
      && synth_args.iter().all(|a| !is_dynamic_expr_type(&a.ty))
    {
      ty = Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(
        synth_args.iter().map(|a| a.ty.clone()).collect(),
      )));
    }
    let mut call_args = Vec::with_capacity(2 + fixed_prefix_args.len());
    call_args.push(TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::String),
      kind: TypedExprKind::Literal(TypedLiteral::Str(Arc::from(proc.as_ref()))),
      location: None,
    });
    call_args.extend(fixed_prefix_args);
    call_args.push(tail_args_list);
    return TypedExpr {
      ty: if any_arg_diverges {
        Arc::new(CalcitTypeAnnotation::Never)
      } else {
        ty
      },
      kind: TypedExprKind::CallDirect {
        callee_ns: Arc::from(CORE_NS),
        callee_def: Arc::from("&apply-proc"),
        args: call_args,
      },
      location: None,
    };
  }
  if let Calcit::Import(imp) = raw_callee
    && imp.ns.as_ref() == CORE_NS
    && imp.def.as_ref() == "nth"
    && all_fixed_slots
    && synth_args.len() == 2
    && let CalcitTypeAnnotation::Tuple(slots) = CalcitTypeAnnotation::expand_schema_alias(&synth_args[0].ty).as_ref()
    && let TypedExprKind::Literal(TypedLiteral::Number(n)) = synth_args[1].kind
    && n >= 0.0
    && n.fract() == 0.0
    && let Some(slot_ty) = slots.get(n as usize).cloned()
  {
    let mut call_args = Vec::with_capacity(2 + fixed_prefix_args.len());
    call_args.push(TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::String),
      kind: TypedExprKind::Literal(TypedLiteral::Str(Arc::from(CalcitProc::NativeListNth.as_ref()))),
      location: None,
    });
    call_args.extend(fixed_prefix_args);
    call_args.push(tail_args_list);
    return TypedExpr {
      ty: if any_arg_diverges {
        Arc::new(CalcitTypeAnnotation::Never)
      } else {
        slot_ty
      },
      kind: TypedExprKind::CallDirect {
        callee_ns: Arc::from(CORE_NS),
        callee_def: Arc::from("&apply-proc"),
        args: call_args,
      },
      location: None,
    };
  }
  if let Calcit::Import(imp) = raw_callee
    && imp.ns.as_ref() == CORE_NS
    && imp.def.as_ref() == "dissoc"
    && let Some(first_arg) = fixed_prefix_args.first()
    && matches!(
      CalcitTypeAnnotation::expand_schema_alias(&first_arg.ty).as_ref(),
      CalcitTypeAnnotation::Map(_, _)
    )
  {
    let map_ty = first_arg.ty.clone();
    let mut call_args = Vec::with_capacity(2 + fixed_prefix_args.len());
    call_args.push(TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::String),
      kind: TypedExprKind::Literal(TypedLiteral::Str(Arc::from("&map:dissoc"))),
      location: None,
    });
    call_args.extend(fixed_prefix_args);
    call_args.push(tail_args_list);
    return TypedExpr {
      ty: if any_arg_diverges {
        Arc::new(CalcitTypeAnnotation::Never)
      } else {
        map_ty
      },
      kind: TypedExprKind::CallDirect {
        callee_ns: Arc::from(CORE_NS),
        callee_def: Arc::from("&apply-proc"),
        args: call_args,
      },
      location: None,
    };
  }
  let mut callee = lower_expr(raw_callee, scope, compiled);
  let base_ty = if let Calcit::Import(imp) = raw_callee {
    let imported_ret = infer_import_call_return_type(imp, &callee.ty, &synth_args);
    if !matches!(imported_ret.as_ref(), CalcitTypeAnnotation::Dynamic) {
      imported_ret
    } else {
      callee
        .ty
        .resolve_to_fn()
        .map(|sig| {
          let args_have_never = synth_args.iter().any(|a| matches!(a.ty.as_ref(), CalcitTypeAnnotation::Never));
          normalize_lexical_type_vars(
            &instantiate_matching_fn_case(&sig, &synth_args, args_have_never)
              .unwrap_or_else(|| instantiate_fn_signature_return(&sig, &synth_args)),
          )
        })
        .unwrap_or(imported_ret)
    }
  } else {
    callee
      .ty
      .resolve_to_fn()
      .map(|sig| {
        let args_have_never = synth_args.iter().any(|a| matches!(a.ty.as_ref(), CalcitTypeAnnotation::Never));
        normalize_lexical_type_vars(
          &instantiate_matching_fn_case(&sig, &synth_args, args_have_never)
            .unwrap_or_else(|| instantiate_fn_signature_return(&sig, &synth_args)),
        )
      })
      .unwrap_or_else(|| DYNAMIC_TYPE.clone())
  };
  if matches!(raw_callee, Calcit::Import(_))
    && is_dynamic_expr_type(&callee.ty)
    && !is_dynamic_expr_type(&base_ty)
    && synth_args.iter().all(|a| !is_dynamic_expr_type(&a.ty))
  {
    let (arg_types, rest_type) = if all_fixed_slots {
      (synth_args.iter().map(|a| a.ty.clone()).collect(), None)
    } else if let CalcitTypeAnnotation::List(elem) = CalcitTypeAnnotation::expand_schema_alias(&tail_args_list.ty).as_ref() {
      (fixed_prefix_args.iter().map(|a| a.ty.clone()).collect(), Some(elem.clone()))
    } else {
      (synth_args.iter().map(|a| a.ty.clone()).collect(), None)
    };
    callee.ty = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
      open_reason: Default::default(),
      cases: Default::default(),
      guard: None,
      runtime_arity: None,
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      arg_types,
      return_type: base_ty.clone(),
      fn_kind: crate::calcit::SchemaKind::Fn,
      rest_type,
      features: Arc::new(HashSet::new()),
    })));
  }
  let ty = if any_arg_diverges {
    Arc::new(CalcitTypeAnnotation::Never)
  } else {
    base_ty
  };
  if fixed_prefix_args.is_empty() {
    TypedExpr {
      ty,
      kind: TypedExprKind::CallDirect {
        callee_ns: Arc::from(CORE_NS),
        callee_def: Arc::from("apply"),
        args: vec![callee, tail_args_list],
      },
      location: None,
    }
  } else {
    let mut call_args = Vec::with_capacity(2 + fixed_prefix_args.len());
    call_args.push(callee);
    call_args.extend(fixed_prefix_args);
    call_args.push(tail_args_list);
    TypedExpr {
      ty,
      kind: TypedExprKind::CallDirect {
        callee_ns: Arc::from(CORE_NS),
        callee_def: Arc::from("&call-spread"),
        args: call_args,
      },
      location: None,
    }
  }
}
pub(super) fn lower_cirru_quote_literal(node: &cirru_parser::Cirru) -> TypedExpr {
  let edn_text = cirru_edn::format(&cirru_edn::Edn::Quote(node.clone()), true).unwrap_or_else(|_| "quote ()".to_owned());
  TypedExpr {
    ty: Arc::new(CalcitTypeAnnotation::CirruQuote),
    kind: TypedExprKind::CallDirect {
      callee_ns: Arc::from(CORE_NS),
      callee_def: Arc::from("parse-cirru-edn-as"),
      args: vec![
        TypedExpr {
          ty: Arc::new(CalcitTypeAnnotation::String),
          kind: TypedExprKind::Literal(TypedLiteral::Str(Arc::from(edn_text))),
          location: None,
        },
        TypedExpr {
          ty: Arc::new(CalcitTypeAnnotation::String),
          kind: TypedExprKind::Literal(TypedLiteral::Str(Arc::from(r#"{"v":3,"root":0,"nodes":[{"k":"quote"}]}"#))),
          location: None,
        },
      ],
    },
    location: None,
  }
}
