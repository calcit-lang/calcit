use std::sync::Arc;

use crate::builtins;
use crate::calcit::data_shape::DataShapeGraph;
use crate::calcit::{CORE_NS, Calcit, CalcitLocal, CalcitProc, CalcitSymbolInfo, CalcitSyntax, CompiledAnyTypeId, MethodKind};
use crate::call_stack::CallStackList;
use crate::typed_ir::{TypedExpr, TypedExprKind, TypedLiteral, TypedMatchPattern, TypedTypeValue};

use super::NATIVE_TYPED_IR_UNSUPPORTED_CODE;
use super::data_shape::deserialize_data_shape_graph_json;
use super::evaluator::{
  eval_literal, is_anonymous_enum_def, resolve_runtime_enum_def, resolve_runtime_struct_def, unwrap_proc_eta_lambda,
};

fn make_fallback_local(param: &crate::typed_ir::TypedParam, current_ns: &Arc<str>) -> Calcit {
  Calcit::Local(CalcitLocal {
    idx: param.idx,
    sym: param.sym.clone(),
    info: Arc::new(CalcitSymbolInfo {
      at_ns: current_ns.clone(),
      at_def: Arc::from("<typed-ir>"),
    }),
    location: None,
    type_info: param.ty.clone(),
  })
}

fn make_fallback_global(ns: &Arc<str>, def: &Arc<str>, def_id: Option<u32>, current_ns: &Arc<str>) -> Calcit {
  if ns.as_ref() == CORE_NS && builtins::is_registered_proc(def.as_ref()) {
    return Calcit::Registered(def.clone());
  }
  Calcit::Import(crate::calcit::CalcitImport {
    ns: ns.clone(),
    def: def.clone(),
    info: Arc::new(crate::calcit::ImportInfo::NsAs {
      alias: ns.clone(),
      at_def: Arc::from("<typed-ir>"),
      at_ns: current_ns.clone(),
    }),
    def_id,
  })
}

/// Fallback bridge that reconstructs a minimal `Calcit` expression for a `TypedFn` body
/// solely when a `Lambda` escapes into an external `calcit.core` higher-order function
/// (such as `map`, `filter`, or `foldl`) executed by the legacy `runner`.
pub(super) fn lower_typed_expr_to_calcit_fallback(expr: &TypedExpr, current_ns: &Arc<str>) -> Calcit {
  match &expr.kind {
    TypedExprKind::Literal(lit) => eval_literal(lit),
    TypedExprKind::Local { sym, idx } => Calcit::Local(CalcitLocal {
      idx: *idx,
      sym: sym.clone(),
      info: Arc::new(CalcitSymbolInfo {
        at_ns: current_ns.clone(),
        at_def: Arc::from("<typed-ir>"),
      }),
      location: expr.location.as_ref().map(|loc| loc.coord.clone()),
      type_info: expr.ty.clone(),
    }),
    TypedExprKind::GlobalRef { ns, def, def_id } => make_fallback_global(ns, def, *def_id, current_ns),
    TypedExprKind::CallProc { proc, args } => {
      let mut list = Vec::with_capacity(args.len() + 1);
      list.push(Calcit::Proc(*proc));
      for a in args {
        list.push(lower_typed_expr_to_calcit_fallback(a, current_ns));
      }
      Calcit::from(list)
    }
    TypedExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } => {
      if callee_ns.as_ref() == CORE_NS
        && callee_def.as_ref() == "&try-catch"
        && args.len() == 2
        && let TypedExprKind::Lambda(body_fn) = &args[0].kind
      {
        let body_expr = if body_fn.body.len() == 1 {
          lower_typed_expr_to_calcit_fallback(&body_fn.body[0], current_ns)
        } else {
          let mut block = Vec::with_capacity(body_fn.body.len() + 2);
          block.push(Calcit::Syntax(CalcitSyntax::CoreLet, current_ns.clone()));
          block.push(Calcit::from(Vec::<Calcit>::new()));
          for item in &body_fn.body {
            block.push(lower_typed_expr_to_calcit_fallback(item, current_ns));
          }
          Calcit::from(block)
        };
        return Calcit::from(vec![
          Calcit::Syntax(CalcitSyntax::Try, current_ns.clone()),
          body_expr,
          lower_typed_expr_to_calcit_fallback(&args[1], current_ns),
        ]);
      }
      if callee_ns.as_ref() == CORE_NS && callee_def.as_ref() == "&assert-numeric" && args.len() == 1 {
        return lower_typed_expr_to_calcit_fallback(&args[0], current_ns);
      }
      if callee_ns.as_ref() == CORE_NS && args.len() == 2 {
        let codec_syntax = match callee_def.as_ref() {
          "parse-cirru-edn-as" => Some(CalcitSyntax::ParseCirruEdnAs),
          "try-parse-cirru-edn-as" => Some(CalcitSyntax::TryParseCirruEdnAs),
          "format-cirru-edn-as" => Some(CalcitSyntax::FormatCirruEdnAs),
          "try-parse-json-as" => Some(CalcitSyntax::TryParseJsonAs),
          "format-json-as" => Some(CalcitSyntax::FormatJsonAs),
          "decode-map-as" => Some(CalcitSyntax::DecodeMapAs),
          "try-decode-map-as" => Some(CalcitSyntax::TryDecodeMapAs),
          "encode-map-as" => Some(CalcitSyntax::EncodeMapAs),
          _ => None,
        };
        if let Some(syntax) = codec_syntax {
          let shape_handle = match &args[1].kind {
            TypedExprKind::Literal(TypedLiteral::Str(shape_json)) => {
              deserialize_data_shape_graph_json(shape_json.as_ref(), &CallStackList::default())
                .ok()
                .map(DataShapeGraph::into_calcit_handle)
            }
            TypedExprKind::Opaque(raw) if DataShapeGraph::from_calcit_handle(raw).is_some() => Some(raw.clone()),
            _ => None,
          };
          if let Some(handle) = shape_handle {
            return Calcit::from(vec![
              Calcit::Syntax(syntax, current_ns.clone()),
              lower_typed_expr_to_calcit_fallback(&args[0], current_ns),
              Calcit::Nil,
              handle,
            ]);
          }
        }
      }
      if callee_ns.as_ref() == CORE_NS && callee_def.as_ref() == "&call-spread" && args.len() >= 2 {
        let callee_expr = lower_typed_expr_to_calcit_fallback(&args[0], current_ns);
        let tail_expr = lower_typed_expr_to_calcit_fallback(&args[args.len() - 1], current_ns);
        let spread_args = if args.len() == 2 {
          tail_expr
        } else {
          let mut prefix_list = Vec::with_capacity(args.len() - 1);
          prefix_list.push(Calcit::Proc(CalcitProc::List));
          for a in &args[1..args.len() - 1] {
            prefix_list.push(lower_typed_expr_to_calcit_fallback(a, current_ns));
          }
          Calcit::from(vec![
            Calcit::Proc(CalcitProc::NativeListConcat),
            Calcit::from(prefix_list),
            tail_expr,
          ])
        };
        return Calcit::from(vec![
          make_fallback_global(callee_ns, &Arc::from("apply"), None, current_ns),
          callee_expr,
          spread_args,
        ]);
      }
      let mut list = Vec::with_capacity(args.len() + 1);
      list.push(make_fallback_global(callee_ns, callee_def, None, current_ns));
      for a in args {
        list.push(lower_typed_expr_to_calcit_fallback(a, current_ns));
      }
      Calcit::from(list)
    }
    TypedExprKind::CallDynamic { callee, args } => {
      let mut list = Vec::with_capacity(args.len() + 1);
      list.push(lower_typed_expr_to_calcit_fallback(callee, current_ns));
      for a in args {
        list.push(lower_typed_expr_to_calcit_fallback(a, current_ns));
      }
      Calcit::from(list)
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => Calcit::from(vec![
      Calcit::Syntax(CalcitSyntax::If, current_ns.clone()),
      lower_typed_expr_to_calcit_fallback(cond, current_ns),
      lower_typed_expr_to_calcit_fallback(then_branch, current_ns),
      lower_typed_expr_to_calcit_fallback(else_branch, current_ns),
    ]),
    TypedExprKind::Let { binding, init, body } => {
      let mut list = Vec::with_capacity(body.len() + 2);
      list.push(Calcit::Syntax(CalcitSyntax::CoreLet, current_ns.clone()));
      let pair = Calcit::from(vec![
        make_fallback_local(binding, current_ns),
        lower_typed_expr_to_calcit_fallback(init, current_ns),
      ]);
      list.push(pair);
      for item in body {
        list.push(lower_typed_expr_to_calcit_fallback(item, current_ns));
      }
      Calcit::from(list)
    }
    TypedExprKind::Do(items) => {
      let mut list = Vec::with_capacity(items.len() + 2);
      list.push(Calcit::Syntax(CalcitSyntax::CoreLet, current_ns.clone()));
      list.push(Calcit::from(Vec::<Calcit>::new()));
      for item in items {
        list.push(lower_typed_expr_to_calcit_fallback(item, current_ns));
      }
      Calcit::from(list)
    }
    TypedExprKind::Recur(args) => {
      let mut list = Vec::with_capacity(args.len() + 1);
      list.push(Calcit::Proc(CalcitProc::Recur));
      for a in args {
        list.push(lower_typed_expr_to_calcit_fallback(a, current_ns));
      }
      Calcit::from(list)
    }
    TypedExprKind::ListLiteral { elements, .. } | TypedExprKind::TupleLiteral { elements } => {
      let mut list = Vec::with_capacity(elements.len() + 1);
      list.push(Calcit::Proc(CalcitProc::List));
      for e in elements {
        list.push(lower_typed_expr_to_calcit_fallback(e, current_ns));
      }
      Calcit::from(list)
    }
    TypedExprKind::StructConstruct { struct_def, fields } => {
      if let Some(def) = struct_def {
        let resolved = resolve_runtime_struct_def(def, &CallStackList::default());
        let mut list = Vec::with_capacity(fields.len() * 2 + 2);
        list.push(Calcit::Proc(CalcitProc::NativeStruct));
        list.push(Calcit::StructDef(resolved));
        for (tag, val_expr) in fields {
          list.push(Calcit::Tag(tag.clone()));
          list.push(lower_typed_expr_to_calcit_fallback(val_expr, current_ns));
        }
        Calcit::from(list)
      } else {
        let mut list = Vec::with_capacity(fields.len() * 2 + 1);
        list.push(Calcit::Proc(CalcitProc::NativeLooseStruct));
        for (tag, val_expr) in fields {
          list.push(Calcit::Tag(tag.clone()));
          list.push(lower_typed_expr_to_calcit_fallback(val_expr, current_ns));
        }
        Calcit::from(list)
      }
    }
    TypedExprKind::StructFieldGet { target, field, .. } => Calcit::from(vec![
      Calcit::Proc(CalcitProc::NativeStructGet),
      lower_typed_expr_to_calcit_fallback(target, current_ns),
      Calcit::Tag(field.clone()),
    ]),
    TypedExprKind::StructFieldUpdate { target, updates } => {
      if updates.is_empty() {
        return lower_typed_expr_to_calcit_fallback(target, current_ns);
      }
      let mut list = Vec::with_capacity(updates.len() * 2 + 2);
      list.push(Calcit::Proc(CalcitProc::NativeStructWith));
      list.push(lower_typed_expr_to_calcit_fallback(target, current_ns));
      for upd in updates {
        list.push(Calcit::Tag(upd.field.clone()));
        list.push(lower_typed_expr_to_calcit_fallback(&upd.value, current_ns));
      }
      Calcit::from(list)
    }
    TypedExprKind::EnumConstruct {
      enum_def,
      variant,
      payloads,
      ..
    } => {
      if let Some(def) = enum_def.as_ref().filter(|e| !is_anonymous_enum_def(e)) {
        let resolved = resolve_runtime_enum_def(def, &CallStackList::default());
        let mut list = Vec::with_capacity(payloads.len() + 3);
        list.push(Calcit::Proc(CalcitProc::NativeNamedEnumNew));
        list.push(Calcit::EnumDef(resolved));
        list.push(Calcit::Tag(variant.clone()));
        for p in payloads {
          list.push(lower_typed_expr_to_calcit_fallback(p, current_ns));
        }
        Calcit::from(list)
      } else {
        let mut list = Vec::with_capacity(payloads.len() + 2);
        list.push(Calcit::Proc(CalcitProc::NativeEnum));
        list.push(Calcit::Tag(variant.clone()));
        for p in payloads {
          list.push(lower_typed_expr_to_calcit_fallback(p, current_ns));
        }
        Calcit::from(list)
      }
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      let mut list = Vec::with_capacity(arms.len() + 2);
      list.push(Calcit::Syntax(CalcitSyntax::Match, current_ns.clone()));
      list.push(lower_typed_expr_to_calcit_fallback(scrutinee, current_ns));
      for arm in arms {
        let pat = match &arm.pattern {
          TypedMatchPattern::Wildcard => Calcit::Symbol {
            sym: Arc::from("_"),
            info: Arc::new(CalcitSymbolInfo {
              at_ns: current_ns.clone(),
              at_def: Arc::from("<typed-ir>"),
            }),
            location: None,
          },
          TypedMatchPattern::Variant { tag, bindings, .. } => {
            let mut pat_items = Vec::with_capacity(bindings.len() + 1);
            pat_items.push(Calcit::Tag(tag.clone()));
            for b in bindings {
              pat_items.push(make_fallback_local(b, current_ns));
            }
            Calcit::from(pat_items)
          }
        };
        list.push(Calcit::from(vec![pat, lower_typed_expr_to_calcit_fallback(&arm.body, current_ns)]));
      }
      Calcit::from(list)
    }
    TypedExprKind::CallMethod { receiver, method, args } => {
      let mut list = Vec::with_capacity(args.len() + 2);
      list.push(Calcit::Method(method.clone(), MethodKind::Invoke(receiver.ty.clone())));
      list.push(lower_typed_expr_to_calcit_fallback(receiver, current_ns));
      for a in args {
        list.push(lower_typed_expr_to_calcit_fallback(a, current_ns));
      }
      Calcit::from(list)
    }
    TypedExprKind::TraitCall {
      trait_def,
      trait_ref,
      method,
      receiver,
      args,
    } => {
      let mut list = Vec::with_capacity(args.len() + 4);
      list.push(Calcit::Proc(CalcitProc::NativeTraitCall));
      list.push(match trait_def {
        Some(td) => Calcit::Trait(td.clone()),
        None => lower_typed_expr_to_calcit_fallback(trait_ref, current_ns),
      });
      list.push(Calcit::Tag(method.clone()));
      list.push(lower_typed_expr_to_calcit_fallback(receiver, current_ns));
      for a in args {
        list.push(lower_typed_expr_to_calcit_fallback(a, current_ns));
      }
      Calcit::from(list)
    }
    TypedExprKind::TupleNth { tuple, index } => Calcit::from(vec![
      Calcit::Proc(CalcitProc::NativeListNth),
      lower_typed_expr_to_calcit_fallback(tuple, current_ns),
      Calcit::Number(*index as f64),
    ]),
    TypedExprKind::MapLiteral { entries, .. } => {
      let mut list = Vec::with_capacity(entries.len() * 2 + 1);
      list.push(Calcit::Proc(CalcitProc::NativeMap));
      for (k, v) in entries {
        list.push(lower_typed_expr_to_calcit_fallback(k, current_ns));
        list.push(lower_typed_expr_to_calcit_fallback(v, current_ns));
      }
      Calcit::from(list)
    }
    TypedExprKind::SetLiteral { elements, .. } => {
      let mut list = Vec::with_capacity(elements.len() + 1);
      list.push(Calcit::Proc(CalcitProc::Set));
      for e in elements {
        list.push(lower_typed_expr_to_calcit_fallback(e, current_ns));
      }
      Calcit::from(list)
    }
    TypedExprKind::TypeValue(tv) => match tv {
      TypedTypeValue::StructDef(s) => Calcit::StructDef(resolve_runtime_struct_def(s, &CallStackList::default())),
      TypedTypeValue::EnumDef(e) => Calcit::EnumDef(resolve_runtime_enum_def(e, &CallStackList::default())),
      TypedTypeValue::Trait(t) => Calcit::Trait(t.clone()),
      TypedTypeValue::Impl(i) => Calcit::Impl(i.clone()),
    },
    TypedExprKind::DynBox { value, trait_def } => Calcit::from(vec![
      Calcit::Syntax(CalcitSyntax::DynBox, current_ns.clone()),
      lower_typed_expr_to_calcit_fallback(value, current_ns),
      Calcit::Trait(trait_def.clone()),
    ]),
    TypedExprKind::AnyBox { value, type_key, .. } => Calcit::from(vec![
      Calcit::Syntax(CalcitSyntax::AnyBox, current_ns.clone()),
      lower_typed_expr_to_calcit_fallback(value, current_ns),
      CompiledAnyTypeId::new(type_key.clone()).into_calcit_handle(),
    ]),
    TypedExprKind::AnyDowncast { boxed, type_key, .. } => Calcit::from(vec![
      Calcit::Syntax(CalcitSyntax::AnyDowncast, current_ns.clone()),
      lower_typed_expr_to_calcit_fallback(boxed, current_ns),
      Calcit::Nil,
      CompiledAnyTypeId::new(type_key.clone()).into_calcit_handle(),
    ]),
    TypedExprKind::Lambda(func) => {
      if let Some(proc) = unwrap_proc_eta_lambda(func) {
        return Calcit::Proc(proc);
      }
      let mut params_list = Vec::with_capacity(func.params.len() + usize::from(func.rest_param.is_some()) * 2);
      for p in &func.params {
        params_list.push(make_fallback_local(p, current_ns));
      }
      if let Some(rest) = &func.rest_param {
        params_list.push(Calcit::Syntax(CalcitSyntax::ArgSpread, current_ns.clone()));
        params_list.push(make_fallback_local(rest, current_ns));
      }
      let mut list = Vec::with_capacity(func.body.len() + 3);
      list.push(Calcit::Syntax(CalcitSyntax::Defn, current_ns.clone()));
      list.push(Calcit::Symbol {
        sym: Arc::from("<lambda>"),
        info: Arc::new(CalcitSymbolInfo {
          at_ns: current_ns.clone(),
          at_def: Arc::from("<typed-ir>"),
        }),
        location: None,
      });
      list.push(Calcit::from(params_list));
      for item in &func.body {
        list.push(lower_typed_expr_to_calcit_fallback(item, current_ns));
      }
      Calcit::from(list)
    }
    TypedExprKind::ResetRef { target, value } => Calcit::from(vec![
      Calcit::Syntax(CalcitSyntax::Reset, current_ns.clone()),
      lower_typed_expr_to_calcit_fallback(target, current_ns),
      lower_typed_expr_to_calcit_fallback(value, current_ns),
    ]),
    TypedExprKind::Opaque(raw) => raw.clone(),
    TypedExprKind::JsHostBoundary(op) => Calcit::from(vec![
      Calcit::Proc(CalcitProc::Raise),
      Calcit::Str(Arc::from(format!(
        "[{NATIVE_TYPED_IR_UNSUPPORTED_CODE}] escaping Typed Core IR callback form `JsHostBoundary({op:?})` cannot be executed via legacy runner fallback"
      ))),
    ]),
  }
}
