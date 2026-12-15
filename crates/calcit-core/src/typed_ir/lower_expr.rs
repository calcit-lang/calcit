//! Core expression and list-form lowering.

use std::collections::HashMap;
use std::sync::Arc;

use cirru_edn::EdnTag;

use crate::calcit::{
  CALCIT_INTERNAL_NS, CORE_NS, Calcit, CalcitList, CalcitProc, CalcitSyntax, CalcitTypeAnnotation, DYNAMIC_TYPE, ImportInfo,
  MethodKind, NullableOrigin, RawCodeType,
};
use crate::program;

use super::ast::{
  TypedExportKind, TypedExpr, TypedExprKind, TypedJsHostOp, TypedJsImportedBinding, TypedLiteral, TypedParam, TypedTypeValue,
  extract_expr_location,
};
use super::audit::is_dynamic_expr_type;
use super::call_inference::{
  infer_import_call_return_type, infer_proc_return_type, instantiate_fn_signature_return, lookup_import_type, lower_proc_as_lambda,
  merge_branch_never_type_args, refine_never_type_slot,
};
use super::data_shape::lower_data_shape_syntax_expr;
use super::hof_specialize::{
  is_empty_container_expr, lookup_synthesized_impl_method_name, sanitize_unconstrained_lambda_params, specialize_callback_expr_arg,
  specialize_callback_expr_arg_inner, specialize_fn_map_left_callback, specialize_fn_sig_callbacks, specialize_import_hof_callbacks,
  specialize_method_hof_callbacks, specialize_proc_hof_callbacks, try_inline_polymorphic_let_callable, type_has_empty_never_slot,
};
use super::js_ffi::{
  extract_external_traits_from_type, is_core_js_string_annotation, is_js_host_syntax_symbol, js_host_type_for_global,
  js_nullish_host_type, lookup_external_trait_field_type, lower_js_cast_expr, lower_js_method_expr, lower_js_module_import_ref,
  lower_js_proc_expr, lower_js_syntax_symbol_call, lower_try_expr, lower_try_js_expr, resolve_external_js_property_name,
  try_lower_core_js_ffi_import_call, try_lower_js_string_method_call,
};
use super::lower_call::{
  build_adhoc_anonymous_enum_def, find_assert_type_for_local, infer_buflist_local_elem_type, infer_local_lambda_fn_schema_from_calls,
  infer_local_runtime_fn_schema_from_calls, lower_args_with_spread, lower_call_spread_expr, lower_cirru_quote_literal,
  lower_list_literal_with_spread, lower_quote_expr,
};
use super::lower_nominal::{
  coerce_expr_to_expected_type, coerce_non_tail_statements_to_unit, collect_type_var_bindings, infer_enum_construct_type,
  infer_homogeneous_type, infer_map_val_type, infer_struct_construct_type, lower_any_box_expr, lower_any_downcast_expr,
  lower_direct_enum_def_call, lower_direct_struct_def_call, lower_dyn_box_expr, lower_enum_construct_expr, lower_match_expr,
  lower_struct_construct_expr, lower_struct_field_get_expr, lower_struct_field_update_expr, lower_trait_call_expr,
  resolve_method_return_type_with_args, resolve_struct_field_by_name,
};
use super::lower_program::{
  core_io_print_schema, data_def_args_need_runtime_eval, extract_embedded_hint_fn_schema, extract_tag_from_calcit,
  fn_type_from_typed_fn, fn_type_from_typed_fn_with_hint, lower_fn_form, lower_runtime_fn, lower_runtime_impl_def,
  peel_non_compact_quotes_in_data_def,
};
use super::{current_lowering_generics, normalize_lexical_type_vars};

pub(super) fn lower_expr(
  expr: &Calcit,
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) -> TypedExpr {
  let mut lowered = lower_expr_inner(expr, scope, compiled);
  if lowered.location.is_none() {
    lowered.location = extract_expr_location(expr);
  }
  lowered
}

fn lower_expr_inner(
  expr: &Calcit,
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) -> TypedExpr {
  match expr {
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
    Calcit::Buffer(b) => TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::Buffer),
      kind: TypedExprKind::Literal(TypedLiteral::Buffer(Arc::from(&b[..]))),
      location: None,
    },
    Calcit::Local(local) => {
      let ty = if let Some(override_ty) = scope.get(&(Arc::from(format!("#override:{}", local.sym)), local.idx)) {
        override_ty.clone()
      } else if !matches!(local.type_info.as_ref(), CalcitTypeAnnotation::Dynamic) {
        let local_ty = normalize_lexical_type_vars(&local.type_info);
        if is_dynamic_expr_type(&local_ty)
          && let Some(scope_ty) = scope.get(&(local.sym.clone(), local.idx))
          && !is_dynamic_expr_type(scope_ty)
        {
          if matches!(scope_ty.as_ref(), CalcitTypeAnnotation::TypeVar(_)) {
            match local_ty.as_ref() {
              CalcitTypeAnnotation::List(inner) if matches!(inner.as_ref(), CalcitTypeAnnotation::Dynamic) => {
                Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from(
                  format!("#list_elem_{}_{}", local.sym, local.idx),
                )))))
              }
              CalcitTypeAnnotation::Set(inner) if matches!(inner.as_ref(), CalcitTypeAnnotation::Dynamic) => {
                Arc::new(CalcitTypeAnnotation::Set(Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from(
                  format!("#set_elem_{}_{}", local.sym, local.idx),
                )))))
              }
              CalcitTypeAnnotation::Map(k, v)
                if matches!(k.as_ref(), CalcitTypeAnnotation::Dynamic) && matches!(v.as_ref(), CalcitTypeAnnotation::Dynamic) =>
              {
                Arc::new(CalcitTypeAnnotation::Map(
                  Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from(format!(
                    "#map_key_{}_{}",
                    local.sym, local.idx
                  )))),
                  Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from(format!(
                    "#map_val_{}_{}",
                    local.sym, local.idx
                  )))),
                ))
              }
              _ => scope_ty.clone(),
            }
          } else {
            scope_ty.clone()
          }
        } else {
          local_ty
        }
      } else {
        scope
          .get(&(local.sym.clone(), local.idx))
          .cloned()
          .unwrap_or_else(|| DYNAMIC_TYPE.clone())
      };
      if let Some(scope_ty) = scope.get(&(local.sym.clone(), local.idx)) {
        let ty_expanded = CalcitTypeAnnotation::expand_schema_alias(&ty);
        let scope_expanded = CalcitTypeAnnotation::expand_schema_alias(scope_ty);
        if matches!(ty_expanded.as_ref(), CalcitTypeAnnotation::Numeric(_))
          && matches!(
            scope_expanded.as_ref(),
            CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_)
          )
          && ty_expanded != scope_expanded
        {
          let base_local = TypedExpr {
            ty: scope_ty.clone(),
            kind: TypedExprKind::Local {
              sym: local.sym.clone(),
              idx: local.idx,
            },
            location: None,
          };
          return TypedExpr {
            ty,
            kind: TypedExprKind::CallDirect {
              callee_ns: Arc::from(CORE_NS),
              callee_def: Arc::from("&assert-numeric"),
              args: vec![base_local],
            },
            location: None,
          };
        }
      }
      TypedExpr {
        ty,
        kind: TypedExprKind::Local {
          sym: local.sym.clone(),
          idx: local.idx,
        },
        location: None,
      }
    }
    Calcit::Proc(proc) => lower_proc_as_lambda(*proc),
    Calcit::Registered(name) if matches!(name.as_ref(), "println" | "echo" | "eprintln") => TypedExpr {
      ty: core_io_print_schema(),
      kind: TypedExprKind::GlobalRef {
        ns: Arc::from(CORE_NS),
        def: name.clone(),
        def_id: None,
      },
      location: None,
    },
    Calcit::Import(import) => {
      if let Some(js_import) = lower_js_module_import_ref(import) {
        return js_import;
      }
      let ty = lookup_import_type(import, compiled);
      TypedExpr {
        ty,
        kind: TypedExprKind::GlobalRef {
          ns: import.ns.clone(),
          def: import.def.clone(),
          def_id: import.def_id,
        },
        location: None,
      }
    }
    Calcit::RawCode(RawCodeType::Js, code) => TypedExpr {
      ty: js_host_type_for_global(code.as_ref()),
      kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::Global { name: code.clone() }),
      location: None,
    },
    Calcit::StructDef(def) => TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::StructDef(def.clone())),
      kind: TypedExprKind::TypeValue(TypedTypeValue::StructDef(def.clone())),
      location: None,
    },
    Calcit::EnumDef(def) => TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::EnumDef(def.clone())),
      kind: TypedExprKind::TypeValue(TypedTypeValue::EnumDef(def.clone())),
      location: None,
    },
    Calcit::Trait(def) => TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::Trait(def.clone())),
      kind: TypedExprKind::TypeValue(TypedTypeValue::Trait(def.clone())),
      location: None,
    },
    Calcit::Impl(impl_def) => {
      let impl_ty = Arc::new(CalcitTypeAnnotation::Custom(Arc::new(Calcit::Impl(impl_def.clone()))));
      if impl_def.fields.is_empty() {
        TypedExpr {
          ty: impl_ty,
          kind: TypedExprKind::TypeValue(TypedTypeValue::Impl(impl_def.clone())),
          location: None,
        }
      } else {
        let lowered_impl = lower_runtime_impl_def(impl_def, compiled);
        let head_expr = match &lowered_impl.origin {
          Some(trait_def) => TypedExpr {
            ty: Arc::new(CalcitTypeAnnotation::Trait(trait_def.clone())),
            kind: TypedExprKind::TypeValue(TypedTypeValue::Trait(trait_def.clone())),
            location: None,
          },
          None => TypedExpr {
            ty: Arc::new(CalcitTypeAnnotation::Tag),
            kind: TypedExprKind::Literal(TypedLiteral::Tag(lowered_impl.name)),
            location: None,
          },
        };
        let mut args = Vec::with_capacity(1 + lowered_impl.methods.len());
        args.push(head_expr);
        for (field_tag, method_expr) in lowered_impl.methods {
          let tag_ty = Arc::new(CalcitTypeAnnotation::Tag);
          let method_ty = method_expr.ty.clone();
          args.push(TypedExpr {
            ty: Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![tag_ty.clone(), method_ty]))),
            kind: TypedExprKind::TupleLiteral {
              elements: vec![
                TypedExpr {
                  ty: tag_ty,
                  kind: TypedExprKind::Literal(TypedLiteral::Tag(field_tag)),
                  location: None,
                },
                method_expr,
              ],
            },
            location: None,
          });
        }
        TypedExpr {
          ty: impl_ty,
          kind: TypedExprKind::CallProc {
            proc: CalcitProc::NativeImplNew,
            args,
          },
          location: None,
        }
      }
    }
    Calcit::Fn { info, .. } => {
      let embedded = info.body.iter().find_map(|item| {
        let parsed = CalcitTypeAnnotation::extract_surrounding_fn_annotation_from_hint_form(item)
          .or_else(|| CalcitTypeAnnotation::extract_fn_annotation_from_hint_form(item))?;
        (!matches!(parsed.as_ref(), CalcitTypeAnnotation::Dynamic)).then_some(parsed)
      });
      let lambda = lower_runtime_fn(info, embedded.as_deref(), compiled);
      TypedExpr {
        ty: fn_type_from_typed_fn_with_hint(&lambda, embedded.as_deref()),
        kind: TypedExprKind::Lambda(lambda),
        location: None,
      }
    }
    Calcit::Struct(struct_val) => {
      let fields: Vec<(EdnTag, TypedExpr)> = struct_val
        .struct_ref
        .fields
        .iter()
        .zip(struct_val.values.iter())
        .map(|(field, val)| (field.clone(), lower_expr(val, scope, compiled)))
        .collect();
      let ty = infer_struct_construct_type(&struct_val.struct_ref, &fields);
      TypedExpr {
        ty,
        kind: TypedExprKind::StructConstruct {
          struct_def: Some(struct_val.struct_ref.clone()),
          fields,
        },
        location: None,
      }
    }
    Calcit::Enum(enum_val) => {
      let variant = match enum_val.tag.as_ref() {
        Calcit::Tag(t) => t.clone(),
        other => EdnTag(Arc::from(other.to_string())),
      };
      let payloads: Vec<TypedExpr> = enum_val.extra.iter().map(|v| lower_expr(v, scope, compiled)).collect();
      let mut enum_def = enum_val.sum_type.clone();
      if enum_def.is_none() && payloads.iter().all(|p| !is_dynamic_expr_type(&p.ty)) {
        enum_def = build_adhoc_anonymous_enum_def(&variant, &payloads);
      }
      let variant_index = enum_def.as_ref().and_then(|e| e.variants().iter().position(|v| v.tag == variant));
      let ty = match &enum_def {
        Some(def) => infer_enum_construct_type(def, &variant, &payloads),
        None => DYNAMIC_TYPE.clone(),
      };
      TypedExpr {
        ty,
        kind: TypedExprKind::EnumConstruct {
          enum_def,
          variant,
          variant_index,
          payloads,
        },
        location: None,
      }
    }
    Calcit::Map(map) => {
      let mut pairs: Vec<(&Calcit, &Calcit)> = map.iter().collect();
      pairs.sort_by(|a, b| a.0.cmp(b.0));
      let entries: Vec<(TypedExpr, TypedExpr)> = pairs
        .into_iter()
        .map(|(k, v)| (lower_expr(k, scope, compiled), lower_expr(v, scope, compiled)))
        .collect();
      let key_ty = infer_homogeneous_type(entries.iter().map(|(k, _)| &k.ty));
      let val_ty = infer_map_val_type(&entries, &key_ty);
      TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::Map(key_ty.clone(), val_ty.clone())),
        kind: TypedExprKind::MapLiteral { key_ty, val_ty, entries },
        location: None,
      }
    }
    Calcit::Set(set) => {
      let mut raw_elems: Vec<&Calcit> = set.iter().collect();
      raw_elems.sort();
      let elements: Vec<TypedExpr> = raw_elems.into_iter().map(|e| lower_expr(e, scope, compiled)).collect();
      let elem_ty = infer_homogeneous_type(elements.iter().map(|e| &e.ty));
      TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::Set(elem_ty.clone())),
        kind: TypedExprKind::SetLiteral { elem_ty, elements },
        location: None,
      }
    }
    Calcit::List(items) => lower_list_expr(items, scope, compiled),
    Calcit::CirruQuote(node) => lower_cirru_quote_literal(node),
    other => TypedExpr {
      ty: DYNAMIC_TYPE.clone(),
      kind: TypedExprKind::Opaque(other.clone()),
      location: None,
    },
  }
}

fn lower_list_expr(
  items: &CalcitList,
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) -> TypedExpr {
  let Some(head) = items.first() else {
    return TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::Unit),
      kind: TypedExprKind::Do(vec![]),
      location: None,
    };
  };

  match head {
    Calcit::Syntax(CalcitSyntax::CoreLet, _) => {
      if matches!(items.get(1), Some(Calcit::List(pair)) if pair.is_empty()) {
        let saved = scope.clone();
        let mut body: Vec<TypedExpr> = items.iter().skip(2).map(|item| lower_expr(item, scope, compiled)).collect();
        coerce_non_tail_statements_to_unit(&mut body);
        let ty = body
          .last()
          .map(|e| e.ty.clone())
          .unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Unit));
        *scope = saved;
        return TypedExpr {
          ty,
          kind: TypedExprKind::Do(body),
          location: None,
        };
      }
      let saved = scope.clone();
      let mut binding = TypedParam {
        sym: Arc::from("_"),
        idx: 0,
        ty: DYNAMIC_TYPE.clone(),
      };
      let mut init = TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::Unit),
        kind: TypedExprKind::Literal(TypedLiteral::Unit),
        location: None,
      };
      if let Some(Calcit::List(pair)) = items.get(1)
        && let (Some(Calcit::Local(local)), Some(raw_init)) = (pair.first(), pair.get(1))
      {
        if let Some(inlined) = try_inline_polymorphic_let_callable(local, raw_init, items, scope, compiled) {
          return inlined;
        }
        init = if matches!(
          local.type_info.as_ref(),
          CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::DynFn
        ) || is_dynamic_expr_type(&local.type_info)
        {
          if let Calcit::List(fn_items) = raw_init
            && matches!(fn_items.first(), Some(Calcit::Syntax(CalcitSyntax::Defn, _)))
            && let Some(asserted_fn) = find_assert_type_for_local(&local.sym, local.idx, items.iter().skip(2)).or_else(|| {
              infer_local_lambda_fn_schema_from_calls(&local.sym, local.idx, fn_items, items.iter().skip(2), scope, compiled)
            })
          {
            let mut lambda = lower_fn_form(fn_items, &asserted_fn, TypedExportKind::Normal, compiled);
            if is_dynamic_expr_type(&lambda.return_ty)
              && let Some(last) = lambda.body.last()
              && !is_dynamic_expr_type(&last.ty)
            {
              lambda.return_ty = last.ty.clone();
            }
            let fn_ty = if is_dynamic_expr_type(&asserted_fn) {
              fn_type_from_typed_fn(&lambda)
            } else {
              asserted_fn
            };
            TypedExpr {
              ty: fn_ty,
              kind: TypedExprKind::Lambda(lambda),
              location: None,
            }
          } else if let Calcit::Fn { info, .. } = raw_init
            && let Some(asserted_fn) = find_assert_type_for_local(&local.sym, local.idx, items.iter().skip(2))
              .or_else(|| infer_local_runtime_fn_schema_from_calls(&local.sym, local.idx, info, items.iter().skip(2), scope, compiled))
          {
            let mut lambda = lower_runtime_fn(info, Some(&asserted_fn), compiled);
            if is_dynamic_expr_type(&lambda.return_ty)
              && let Some(last) = lambda.body.last()
              && !is_dynamic_expr_type(&last.ty)
            {
              lambda.return_ty = last.ty.clone();
            }
            let fn_ty = if is_dynamic_expr_type(&asserted_fn) {
              fn_type_from_typed_fn(&lambda)
            } else {
              asserted_fn
            };
            TypedExpr {
              ty: fn_ty,
              kind: TypedExprKind::Lambda(lambda),
              location: None,
            }
          } else {
            lower_expr(raw_init, scope, compiled)
          }
        } else {
          lower_expr(raw_init, scope, compiled)
        };
        if is_dynamic_expr_type(&init.ty)
          && let Some(asserted_fn) = find_assert_type_for_local(&local.sym, local.idx, items.iter().skip(2))
          && !is_dynamic_expr_type(&asserted_fn)
          && let Some(fn_sig) = asserted_fn.resolve_to_fn()
        {
          specialize_callback_expr_arg(raw_init, &mut init, &fn_sig.arg_types, Some(&fn_sig.return_type), scope, compiled);
        }
        let local_ty = normalize_lexical_type_vars(&local.type_info);
        let closes_inferred_binding = if local_ty.contains_type_var() && !init.ty.contains_type_var() && !is_dynamic_expr_type(&init.ty)
        {
          let lexical = current_lowering_generics();
          let mut bindings = HashMap::new();
          collect_type_var_bindings(&local_ty, &init.ty, &mut bindings);
          bindings.retain(|name, _| !lexical.iter().any(|g| g.as_ref() == name.trim_start_matches('\'')));
          !bindings.is_empty() && local_ty.substitute_type_vars(&bindings) == init.ty
        } else {
          false
        };
        let use_init_ty = closes_inferred_binding
          || (type_has_empty_never_slot(&local_ty)
            && !type_has_empty_never_slot(&init.ty)
            && !is_dynamic_expr_type(&init.ty)
            && !init.ty.contains_type_var()
            && local_ty.as_ref().is_proven_for(init.ty.as_ref()))
          || matches!(local_ty.as_ref(), CalcitTypeAnnotation::Dynamic)
          || matches!(local_ty.as_ref(), CalcitTypeAnnotation::Enum(def, args) if args.is_empty() && crate::calcit::is_internal_anonymous_enum_def(def))
          || (matches!(local_ty.as_ref(), CalcitTypeAnnotation::DynFn)
            && !matches!(init.ty.as_ref(), CalcitTypeAnnotation::DynFn)
            && !is_dynamic_expr_type(&init.ty))
          || (is_dynamic_expr_type(&local_ty) && !is_dynamic_expr_type(&init.ty))
          || (matches!(local_ty.as_ref(), CalcitTypeAnnotation::Custom(inner) if matches!(inner.as_ref(), Calcit::Tag(t) if t.ref_str() == "struct"))
            && init.ty.resolve_to_struct().is_some()
            && !is_dynamic_expr_type(&init.ty))
          || (matches!(
            &init.kind,
            TypedExprKind::CallProc {
              proc: CalcitProc::NativeTraitNew
                | CalcitProc::NativeStructNew
                | CalcitProc::NativeEnumNew
                | CalcitProc::NativeImplNew
                | CalcitProc::NativeStructImplTraits
                | CalcitProc::NativeEnumImplTraits,
              ..
            }
          ) && matches!(
            local_ty.as_ref(),
            CalcitTypeAnnotation::Trait(_)
              | CalcitTypeAnnotation::StructDef(_)
              | CalcitTypeAnnotation::EnumDef(_)
              | CalcitTypeAnnotation::Custom(_)
          ));
        let ty = if !use_init_ty {
          coerce_expr_to_expected_type(&mut init, &local_ty);
          local_ty
        } else {
          scope.insert((Arc::from(format!("#override:{}", local.sym)), local.idx), init.ty.clone());
          init.ty.clone()
        };
        scope.insert((local.sym.clone(), local.idx), ty.clone());
        if let TypedExprKind::Lambda(ref lambda) = init.kind
          && lambda
            .body
            .last()
            .is_some_and(|tail| matches!(tail.ty.as_ref(), CalcitTypeAnnotation::Never))
        {
          scope.insert(
            (Arc::from(format!("#never_return:{}", local.sym)), local.idx),
            Arc::new(CalcitTypeAnnotation::Never),
          );
        }
        if matches!(ty.as_ref(), CalcitTypeAnnotation::BufList)
          && let Some(buf_elem_ty) = infer_buflist_local_elem_type(&local.sym, local.idx, items.iter().skip(2), scope, compiled)
        {
          scope.insert((Arc::from(format!("#buflist:{}", local.sym)), local.idx), buf_elem_ty);
        }
        binding = TypedParam {
          sym: local.sym.clone(),
          idx: local.idx,
          ty,
        };
      }
      let mut body: Vec<TypedExpr> = items.iter().skip(2).map(|item| lower_expr(item, scope, compiled)).collect();
      coerce_non_tail_statements_to_unit(&mut body);
      let ty = body
        .last()
        .map(|e| e.ty.clone())
        .unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Unit));
      *scope = saved;
      TypedExpr {
        ty,
        kind: TypedExprKind::Let {
          binding,
          init: Box::new(init),
          body,
        },
        location: None,
      }
    }
    Calcit::Syntax(CalcitSyntax::If, _) => {
      let cond = items.get(1).map(|e| lower_expr(e, scope, compiled)).unwrap_or_else(|| TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::Bool),
        kind: TypedExprKind::Literal(TypedLiteral::Bool(false)),
        location: None,
      });
      let then_branch = items.get(2).map(|e| lower_expr(e, scope, compiled)).unwrap_or_else(|| TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::Unit),
        kind: TypedExprKind::Literal(TypedLiteral::Unit),
        location: None,
      });
      let else_branch = items.get(3).map(|e| lower_expr(e, scope, compiled)).unwrap_or_else(|| TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::Unit),
        kind: TypedExprKind::Literal(TypedLiteral::Unit),
        location: None,
      });
      let ty = merge_branch_never_type_args(&then_branch.ty, &else_branch.ty);
      TypedExpr {
        ty,
        kind: TypedExprKind::If {
          cond: Box::new(cond),
          then_branch: Box::new(then_branch),
          else_branch: Box::new(else_branch),
        },
        location: None,
      }
    }
    Calcit::Syntax(CalcitSyntax::Match, _) => lower_match_expr(items, scope, compiled),
    Calcit::Syntax(CalcitSyntax::DynBox, _) => lower_dyn_box_expr(items, scope, compiled),
    Calcit::Syntax(CalcitSyntax::AnyBox, _) => lower_any_box_expr(items, scope, compiled),
    Calcit::Syntax(CalcitSyntax::AnyDowncast, _) => lower_any_downcast_expr(items, scope, compiled),
    Calcit::Syntax(CalcitSyntax::AssertType, _) => {
      let mut inner = items.get(1).map(|e| lower_expr(e, scope, compiled)).unwrap_or_else(|| TypedExpr {
        ty: DYNAMIC_TYPE.clone(),
        kind: TypedExprKind::Literal(TypedLiteral::Nil),
        location: None,
      });
      if let Some(type_form) = items.get(2) {
        let desugared = crate::calcit::type_expr::desugar_quoted_form(type_form)
          .or_else(|| crate::calcit::type_expr::desugar_bare_form(type_form))
          .and_then(Result::ok);
        let active_generics = current_lowering_generics();
        let parsed = normalize_lexical_type_vars(&CalcitTypeAnnotation::parse_type_annotation_form_with_generics(
          desugared.as_ref().unwrap_or(type_form),
          &active_generics,
        ));
        if !matches!(parsed.as_ref(), CalcitTypeAnnotation::Dynamic)
          && (!is_dynamic_expr_type(&parsed) || is_dynamic_expr_type(&inner.ty))
        {
          coerce_expr_to_expected_type(&mut inner, &parsed);
          let parsed_expanded = CalcitTypeAnnotation::expand_schema_alias(&parsed);
          let inner_expanded = CalcitTypeAnnotation::expand_schema_alias(&inner.ty);
          if matches!(parsed_expanded.as_ref(), CalcitTypeAnnotation::Numeric(_))
            && matches!(
              inner_expanded.as_ref(),
              CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_)
            )
            && inner_expanded != parsed_expanded
            && !matches!(
              (&inner.kind, parsed_expanded.as_ref()),
              (TypedExprKind::Literal(TypedLiteral::Number(n)), CalcitTypeAnnotation::Numeric(r)) if r.accepts(*n)
            )
          {
            return TypedExpr {
              ty: parsed,
              kind: TypedExprKind::CallDirect {
                callee_ns: Arc::from(CORE_NS),
                callee_def: Arc::from("&assert-numeric"),
                args: vec![inner],
              },
              location: None,
            };
          }
          inner.ty = parsed;
        }
      }
      inner
    }
    Calcit::Syntax(CalcitSyntax::UnsafeCoerce, _) => {
      let mut inner = items.get(1).map(|e| lower_expr(e, scope, compiled)).unwrap_or_else(|| TypedExpr {
        ty: DYNAMIC_TYPE.clone(),
        kind: TypedExprKind::Literal(TypedLiteral::Nil),
        location: None,
      });
      if let Some(type_form) = items.get(2) {
        let desugared = crate::calcit::type_expr::desugar_quoted_form(type_form)
          .or_else(|| crate::calcit::type_expr::desugar_bare_form(type_form))
          .and_then(Result::ok);
        let active_generics = current_lowering_generics();
        let parsed = normalize_lexical_type_vars(&CalcitTypeAnnotation::parse_type_annotation_form_with_generics(
          desugared.as_ref().unwrap_or(type_form),
          &active_generics,
        ));
        if !matches!(parsed.as_ref(), CalcitTypeAnnotation::Dynamic) && !parsed.contains_type_var() {
          coerce_expr_to_expected_type(&mut inner, &parsed);
          if inner.ty != parsed {
            // Keep the operand's synthesized type and record the trusted re-annotation on a
            // wrapper node, so Core Lint can verify the operand instead of trusting a forged type.
            return TypedExpr {
              ty: parsed,
              kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::UnsafeCoerce(Box::new(inner))),
              location: None,
            };
          }
        }
      }
      inner
    }
    Calcit::Syntax(CalcitSyntax::Quote, _) => lower_quote_expr(items),
    Calcit::Syntax(CalcitSyntax::CallSpread, _) => lower_call_spread_expr(items, scope, compiled),
    Calcit::Syntax(
      syntax @ (CalcitSyntax::ParseCirruEdnAs
      | CalcitSyntax::TryParseCirruEdnAs
      | CalcitSyntax::DecodeMapAs
      | CalcitSyntax::TryDecodeMapAs
      | CalcitSyntax::EncodeMapAs),
      _,
    ) => lower_data_shape_syntax_expr(*syntax, items, scope, compiled),
    Calcit::Syntax(CalcitSyntax::AssertTraits, _) => {
      items.get(1).map(|e| lower_expr(e, scope, compiled)).unwrap_or_else(|| TypedExpr {
        ty: DYNAMIC_TYPE.clone(),
        kind: TypedExprKind::Literal(TypedLiteral::Nil),
        location: None,
      })
    }
    Calcit::Proc(CalcitProc::Recur) => {
      let args = items.iter().skip(1).map(|e| lower_expr(e, scope, compiled)).collect();
      TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::Never),
        kind: TypedExprKind::Recur(args),
        location: None,
      }
    }
    Calcit::Syntax(CalcitSyntax::Reset, _) => {
      let target = items.get(1).map(|e| lower_expr(e, scope, compiled)).unwrap_or_else(|| TypedExpr {
        ty: DYNAMIC_TYPE.clone(),
        kind: TypedExprKind::Literal(TypedLiteral::Nil),
        location: None,
      });
      let mut value = items.get(2).map(|e| lower_expr(e, scope, compiled)).unwrap_or_else(|| TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::Unit),
        kind: TypedExprKind::Literal(TypedLiteral::Unit),
        location: None,
      });
      let ref_inner = match CalcitTypeAnnotation::expand_schema_alias(&target.ty).as_ref() {
        CalcitTypeAnnotation::Ref(inner, _) if !matches!(inner.as_ref(), CalcitTypeAnnotation::Dynamic) => Some(inner.clone()),
        _ => None,
      };
      if let Some(inner) = &ref_inner {
        coerce_expr_to_expected_type(&mut value, inner);
      }
      let reset_ty =
        if matches!(target.ty.as_ref(), CalcitTypeAnnotation::Never) || matches!(value.ty.as_ref(), CalcitTypeAnnotation::Never) {
          Arc::new(CalcitTypeAnnotation::Never)
        } else if let Some(inner) = &ref_inner {
          refine_never_type_slot(&value.ty, inner)
        } else {
          value.ty.clone()
        };
      TypedExpr {
        ty: reset_ty,
        kind: TypedExprKind::ResetRef {
          target: Box::new(target),
          value: Box::new(value),
        },
        location: None,
      }
    }
    Calcit::Syntax(CalcitSyntax::Defn, _) => {
      let embedded = extract_embedded_hint_fn_schema(items);
      let is_generated_loop = matches!(items.get(1), Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "generated-loop");
      let has_explicit_user_hint = items.get(3).is_some_and(|first_body| match first_body {
        Calcit::List(xs) => {
          matches!(xs.first(), Some(Calcit::Syntax(CalcitSyntax::HintFn, _)))
            && !matches!(xs.call_kind(), crate::calcit::CalcitCallKind::GeneratedFnHint)
            && !(is_generated_loop && items.len() == 4)
        }
        _ => false,
      });
      let mut lambda = lower_fn_form(
        items,
        embedded.as_deref().unwrap_or(&DYNAMIC_TYPE),
        TypedExportKind::Normal,
        compiled,
      );
      if !has_explicit_user_hint {
        sanitize_unconstrained_lambda_params(&mut lambda);
        if is_dynamic_expr_type(&lambda.return_ty)
          && let Some(last) = lambda.body.last()
          && !is_dynamic_expr_type(&last.ty)
        {
          lambda.return_ty = last.ty.clone();
        }
      }
      TypedExpr {
        ty: fn_type_from_typed_fn_with_hint(&lambda, embedded.as_deref()),
        kind: TypedExprKind::Lambda(lambda),
        location: None,
      }
    }
    Calcit::Syntax(CalcitSyntax::HintFn, _) => TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::Unit),
      kind: TypedExprKind::Literal(TypedLiteral::Unit),
      location: None,
    },
    Calcit::Syntax(CalcitSyntax::JsCast, _) => lower_js_cast_expr(false, items, scope, compiled),
    Calcit::Syntax(CalcitSyntax::TryJsCast, _) => lower_js_cast_expr(true, items, scope, compiled),
    Calcit::Syntax(CalcitSyntax::TryJs, _) => lower_try_js_expr(items, scope, compiled),
    Calcit::Syntax(CalcitSyntax::Try, _) => lower_try_expr(items, scope, compiled),
    Calcit::RawCode(RawCodeType::Js, code) => {
      let args: Vec<TypedExpr> = items.iter().skip(1).map(|e| lower_expr(e, scope, compiled)).collect();
      if code.as_ref() == "typeof" && args.len() == 1 {
        let mut iter = args.into_iter();
        let inner = iter.next().expect("checked single arg");
        TypedExpr {
          ty: Arc::new(CalcitTypeAnnotation::String),
          kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::Typeof(Box::new(inner))),
          location: None,
        }
      } else {
        TypedExpr {
          ty: js_nullish_host_type(),
          kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::GlobalCall { name: code.clone(), args }),
          location: None,
        }
      }
    }
    Calcit::Proc(CalcitProc::List) => {
      if items
        .iter()
        .skip(1)
        .any(|e| matches!(e, Calcit::Syntax(CalcitSyntax::ArgSpread, _)))
      {
        return lower_list_literal_with_spread(items, scope, compiled);
      }
      let elements: Vec<TypedExpr> = items.iter().skip(1).map(|e| lower_expr(e, scope, compiled)).collect();
      let elem_ty = infer_homogeneous_type(elements.iter().map(|e| &e.ty));
      if !elements.is_empty()
        && matches!(elem_ty.as_ref(), CalcitTypeAnnotation::Dynamic)
        && elements.iter().all(|e| !is_dynamic_expr_type(&e.ty))
      {
        let slot_tys: Vec<Arc<CalcitTypeAnnotation>> = elements.iter().map(|e| e.ty.clone()).collect();
        TypedExpr {
          ty: Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(slot_tys))),
          kind: TypedExprKind::TupleLiteral { elements },
          location: None,
        }
      } else {
        TypedExpr {
          ty: Arc::new(CalcitTypeAnnotation::List(elem_ty.clone())),
          kind: TypedExprKind::ListLiteral { elem_ty, elements },
          location: None,
        }
      }
    }
    Calcit::Proc(CalcitProc::Set) => {
      let elements: Vec<TypedExpr> = items.iter().skip(1).map(|e| lower_expr(e, scope, compiled)).collect();
      let elem_ty = infer_homogeneous_type(elements.iter().map(|e| &e.ty));
      TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::Set(elem_ty.clone())),
        kind: TypedExprKind::SetLiteral { elem_ty, elements },
        location: None,
      }
    }
    Calcit::Proc(CalcitProc::NativeMap) => {
      let raw_args: Vec<&Calcit> = items.iter().skip(1).collect();
      if !raw_args.len().is_multiple_of(2) {
        let args = raw_args.into_iter().map(|e| lower_expr(e, scope, compiled)).collect();
        return TypedExpr {
          ty: Arc::new(CalcitTypeAnnotation::Map(DYNAMIC_TYPE.clone(), DYNAMIC_TYPE.clone())),
          kind: TypedExprKind::CallProc {
            proc: CalcitProc::NativeMap,
            args,
          },
          location: None,
        };
      }
      let mut entries = Vec::with_capacity(raw_args.len() / 2);
      for pair in raw_args.as_chunks::<2>().0 {
        entries.push((lower_expr(pair[0], scope, compiled), lower_expr(pair[1], scope, compiled)));
      }
      let key_ty = infer_homogeneous_type(entries.iter().map(|(k, _)| &k.ty));
      let val_ty = infer_map_val_type(&entries, &key_ty);
      TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::Map(key_ty.clone(), val_ty.clone())),
        kind: TypedExprKind::MapLiteral { key_ty, val_ty, entries },
        location: None,
      }
    }
    Calcit::Proc(CalcitProc::NativeStructNew | CalcitProc::NativeStructImplTraits) => {
      if !data_def_args_need_runtime_eval(items)
        && let Some(Calcit::StructDef(def)) =
          crate::calcit::type_annotation::resolve_type_def_from_code(&peel_non_compact_quotes_in_data_def(items, Some(compiled)))
      {
        return TypedExpr {
          ty: Arc::new(CalcitTypeAnnotation::StructDef(def.clone())),
          kind: TypedExprKind::TypeValue(TypedTypeValue::StructDef(def)),
          location: None,
        };
      }
      let proc = match head {
        Calcit::Proc(p) => *p,
        _ => unreachable!(),
      };
      let args = items.iter().skip(1).map(|e| lower_expr(e, scope, compiled)).collect();
      TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::Custom(Arc::new(Calcit::tag("struct-def")))),
        kind: TypedExprKind::CallProc { proc, args },
        location: None,
      }
    }
    Calcit::Proc(CalcitProc::NativeEnumNew | CalcitProc::NativeEnumImplTraits) => {
      if !data_def_args_need_runtime_eval(items)
        && let Some(Calcit::EnumDef(def)) =
          crate::calcit::type_annotation::resolve_type_def_from_code(&peel_non_compact_quotes_in_data_def(items, Some(compiled)))
      {
        return TypedExpr {
          ty: Arc::new(CalcitTypeAnnotation::EnumDef(def.clone())),
          kind: TypedExprKind::TypeValue(TypedTypeValue::EnumDef(def)),
          location: None,
        };
      }
      let proc = match head {
        Calcit::Proc(p) => *p,
        _ => unreachable!(),
      };
      let args = items.iter().skip(1).map(|e| lower_expr(e, scope, compiled)).collect();
      TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::Custom(Arc::new(Calcit::tag("enum-def")))),
        kind: TypedExprKind::CallProc { proc, args },
        location: None,
      }
    }
    Calcit::Proc(CalcitProc::NativeUnionNew) => TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::Tag),
      kind: TypedExprKind::Literal(TypedLiteral::Tag(EdnTag::new("union-def"))),
      location: None,
    },
    Calcit::Proc(CalcitProc::NativeStruct) => lower_struct_construct_expr(items, scope, compiled),
    Calcit::Proc(CalcitProc::NativeStructGet | CalcitProc::NativeStructNth) => lower_struct_field_get_expr(items, scope, compiled),
    Calcit::Proc(
      CalcitProc::NativeStructAssoc | CalcitProc::NativeStructAssocAt | CalcitProc::NativeStructWith | CalcitProc::NativeStructWithAt,
    ) => lower_struct_field_update_expr(items, scope, compiled),
    Calcit::Proc(CalcitProc::NativeNamedEnumNew) => lower_enum_construct_expr(items, scope, compiled),
    Calcit::Proc(CalcitProc::NativeTraitCall) => lower_trait_call_expr(items, scope, compiled),
    Calcit::StructDef(struct_def) => lower_direct_struct_def_call(struct_def, items, scope, compiled),
    Calcit::EnumDef(enum_def) => lower_direct_enum_def_call(enum_def, items, scope, compiled),
    Calcit::Proc(
      proc @ (CalcitProc::NativeJsStrCheck
      | CalcitProc::NativeJsStrToUpperCase
      | CalcitProc::NativeJsStrToLowerCase
      | CalcitProc::NativeJsStrReplace
      | CalcitProc::NativeJsStrReplaceRegex
      | CalcitProc::NativeJsStrCharCodeAt
      | CalcitProc::NativeJsCallableCheck),
    ) => lower_js_proc_expr(*proc, items, scope, compiled),
    Calcit::Proc(proc) => {
      if matches!(proc, CalcitProc::FormatToLisp | CalcitProc::FormatToCirru)
        && items.len() == 2
        && let Some(Calcit::List(quote_items)) = items.get(1)
        && matches!(quote_items.first(), Some(Calcit::Syntax(CalcitSyntax::Quote, _)))
        && let Some(datum) = quote_items.get(1)
      {
        let formatted = if *proc == CalcitProc::FormatToLisp {
          crate::builtins::meta::format_to_lisp(std::slice::from_ref(datum))
        } else {
          crate::builtins::meta::format_to_cirru(std::slice::from_ref(datum))
        };
        if let Ok(Calcit::Str(s)) = formatted {
          return TypedExpr {
            ty: Arc::new(CalcitTypeAnnotation::String),
            kind: TypedExprKind::Literal(TypedLiteral::Str(s)),
            location: None,
          };
        }
      }
      let raw_args: Vec<&Calcit> = items.iter().skip(1).collect();
      let mut args: Vec<TypedExpr> = raw_args.iter().map(|e| lower_expr(e, scope, compiled)).collect();
      if *proc == CalcitProc::NativeEnum
        && !args.is_empty()
        && let Some(variant) = items.get(1).and_then(extract_tag_from_calcit)
      {
        let payloads: Vec<TypedExpr> = args.iter().skip(1).cloned().collect();
        if payloads.iter().all(|p| !is_dynamic_expr_type(&p.ty))
          && let Some(def) = build_adhoc_anonymous_enum_def(&variant, &payloads)
        {
          let ty = infer_enum_construct_type(&def, &variant, &payloads);
          return TypedExpr {
            ty,
            kind: TypedExprKind::EnumConstruct {
              enum_def: Some(def),
              variant,
              variant_index: Some(0),
              payloads,
            },
            location: None,
          };
        }
      }
      if *proc == CalcitProc::NativeBufListToList
        && args.len() == 1
        && let TypedExprKind::Local { sym, idx } = &args[0].kind
        && let Some(elem_ty) = scope.get(&(Arc::from(format!("#buflist:{sym}")), *idx)).cloned()
        && !is_dynamic_expr_type(&elem_ty)
      {
        return TypedExpr {
          ty: Arc::new(CalcitTypeAnnotation::List(elem_ty)),
          kind: TypedExprKind::CallProc { proc: *proc, args },
          location: None,
        };
      }
      if *proc == CalcitProc::NativeListNth
        && args.len() == 2
        && let CalcitTypeAnnotation::Tuple(slots) = CalcitTypeAnnotation::expand_schema_alias(&args[0].ty).as_ref()
        && let TypedExprKind::Literal(TypedLiteral::Number(n)) = args[1].kind
        && n >= 0.0
        && n.fract() == 0.0
        && let Some(slot_ty) = slots.get(n as usize).cloned()
      {
        let mut iter = args.into_iter();
        let tuple = iter.next().expect("checked 2 args");
        return TypedExpr {
          ty: slot_ty,
          kind: TypedExprKind::TupleNth {
            tuple: Box::new(tuple),
            index: n as usize,
          },
          location: None,
        };
      }
      specialize_proc_hof_callbacks(*proc, &raw_args, &mut args, scope, compiled);
      let ty = infer_proc_return_type(*proc, &args);
      TypedExpr {
        ty,
        kind: TypedExprKind::CallProc { proc: *proc, args },
        location: None,
      }
    }
    Calcit::Import(import) => {
      if let ImportInfo::NsAs { alias, .. } = import.info.as_ref()
        && import.ns.starts_with(['|', '"'])
        && !import.def.is_empty()
      {
        let specifier: Arc<str> = Arc::from(&import.ns[1..]);
        let ns_mod = TypedExpr {
          ty: Arc::new(CalcitTypeAnnotation::JsObject),
          kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::ModuleImport {
            specifier,
            binding: TypedJsImportedBinding::Namespace,
            alias: alias.clone(),
          }),
          location: None,
        };
        let (args, spread_indices, _) = lower_args_with_spread(items.iter().skip(1), scope, compiled);
        return TypedExpr {
          ty: js_nullish_host_type(),
          kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::MethodCall {
            receiver: Box::new(ns_mod),
            method: import.def.clone(),
            args,
            spread_indices,
            optional: false,
          }),
          location: None,
        };
      }
      if let Some(js_import) = lower_js_module_import_ref(import) {
        let args: Vec<TypedExpr> = items.iter().skip(1).map(|e| lower_expr(e, scope, compiled)).collect();
        return TypedExpr {
          ty: js_nullish_host_type(),
          kind: TypedExprKind::CallDynamic {
            callee: Box::new(js_import),
            args,
          },
          location: None,
        };
      }
      let raw_args: Vec<&Calcit> = items.iter().skip(1).collect();
      let mut args: Vec<TypedExpr> = raw_args.iter().map(|e| lower_expr(e, scope, compiled)).collect();
      if import.ns.as_ref() == CALCIT_INTERNAL_NS
        && !args.is_empty()
        && let Some(method_name) = lookup_synthesized_impl_method_name(import.ns.as_ref(), import.def.as_ref(), compiled)
      {
        let mut iter = args.into_iter();
        let mut receiver = iter.next().expect("checked non-empty");
        let mut extra_args: Vec<TypedExpr> = iter.collect();
        let raw_extra: Vec<&Calcit> = raw_args.iter().copied().skip(1).collect();
        if method_name == "map"
          && extra_args.len() == 1
          && receiver.ty.resolve_to_fn().is_some()
          && let Some(g_sig) = extra_args[0].ty.resolve_to_fn()
        {
          specialize_fn_map_left_callback(raw_args[0], &mut receiver, &g_sig, None, scope, compiled);
        }
        specialize_method_hof_callbacks(&receiver.ty, method_name, &raw_extra, &mut extra_args, scope, compiled);
        let ty = resolve_method_return_type_with_args(&receiver.ty, method_name, &extra_args).unwrap_or_else(|| DYNAMIC_TYPE.clone());
        return TypedExpr {
          ty,
          kind: TypedExprKind::CallMethod {
            receiver: Box::new(receiver),
            method: Arc::from(method_name),
            args: extra_args,
          },
          location: None,
        };
      }
      if import.ns.as_ref() == CORE_NS && import.def.as_ref() == "reset!" && args.len() == 2 {
        let mut iter = args.into_iter();
        let target = iter.next().expect("checked 2 args");
        let mut value = iter.next().expect("checked 2 args");
        let ref_inner = match CalcitTypeAnnotation::expand_schema_alias(&target.ty).as_ref() {
          CalcitTypeAnnotation::Ref(inner, _) if !matches!(inner.as_ref(), CalcitTypeAnnotation::Dynamic) => Some(inner.clone()),
          _ => None,
        };
        if let Some(inner) = &ref_inner {
          coerce_expr_to_expected_type(&mut value, inner);
        }
        let reset_ty =
          if matches!(target.ty.as_ref(), CalcitTypeAnnotation::Never) || matches!(value.ty.as_ref(), CalcitTypeAnnotation::Never) {
            Arc::new(CalcitTypeAnnotation::Never)
          } else if let Some(inner) = &ref_inner {
            refine_never_type_slot(&value.ty, inner)
          } else {
            value.ty.clone()
          };
        return TypedExpr {
          ty: reset_ty,
          kind: TypedExprKind::ResetRef {
            target: Box::new(target),
            value: Box::new(value),
          },
          location: None,
        };
      }
      if import.ns.as_ref() == CORE_NS
        && import.def.as_ref() == "nth"
        && args.len() == 2
        && let CalcitTypeAnnotation::Tuple(slots) = CalcitTypeAnnotation::expand_schema_alias(&args[0].ty).as_ref()
        && let TypedExprKind::Literal(TypedLiteral::Number(n)) = args[1].kind
        && n >= 0.0
        && n.fract() == 0.0
        && let Some(slot_ty) = slots.get(n as usize).cloned()
      {
        let mut iter = args.into_iter();
        let tuple = iter.next().expect("checked 2 args");
        return TypedExpr {
          ty: slot_ty,
          kind: TypedExprKind::TupleNth {
            tuple: Box::new(tuple),
            index: n as usize,
          },
          location: None,
        };
      }
      if let Some(js_expr) = try_lower_core_js_ffi_import_call(import, items, &raw_args, &mut args, scope, compiled) {
        return js_expr;
      }
      let callee_ty = normalize_lexical_type_vars(&lookup_import_type(import, compiled));
      specialize_import_hof_callbacks(import, &callee_ty, &raw_args, &mut args, scope, compiled);
      if let Some(fn_sig) = callee_ty.resolve_to_fn() {
        for (idx, arg) in args.iter_mut().enumerate() {
          if let Some(expected) = fn_sig.arg_types.get(idx).or(fn_sig.rest_type.as_ref())
            && !matches!(expected.as_ref(), CalcitTypeAnnotation::Dynamic)
            && !expected.contains_type_var()
          {
            coerce_expr_to_expected_type(arg, expected);
          }
        }
      }
      let ty = normalize_lexical_type_vars(&infer_import_call_return_type(import, &callee_ty, &args));
      TypedExpr {
        ty,
        kind: TypedExprKind::CallDirect {
          callee_ns: import.ns.clone(),
          callee_def: import.def.clone(),
          args,
        },
        location: None,
      }
    }
    Calcit::Registered(name) if matches!(name.as_ref(), "println" | "echo" | "eprintln") => {
      let args: Vec<TypedExpr> = items.iter().skip(1).map(|e| lower_expr(e, scope, compiled)).collect();
      TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::Unit),
        kind: TypedExprKind::CallDirect {
          callee_ns: Arc::from(CORE_NS),
          callee_def: name.clone(),
          args,
        },
        location: None,
      }
    }
    Calcit::Symbol { sym, .. } if sym.as_ref() == "swap!" => {
      let args: Vec<TypedExpr> = items.iter().skip(1).map(|e| lower_expr(e, scope, compiled)).collect();
      let ty = match args.first().map(|a| a.ty.as_ref()) {
        Some(CalcitTypeAnnotation::Ref(inner, _)) => inner.clone(),
        _ => DYNAMIC_TYPE.clone(),
      };
      TypedExpr {
        ty,
        kind: TypedExprKind::CallDirect {
          callee_ns: Arc::from(CORE_NS),
          callee_def: Arc::from("swap!"),
          args,
        },
        location: None,
      }
    }
    Calcit::Symbol { sym, .. } if is_js_host_syntax_symbol(sym.as_ref()) => {
      lower_js_syntax_symbol_call(sym.as_ref(), items, scope, compiled)
    }
    Calcit::Method(
      name,
      kind @ (MethodKind::Access
      | MethodKind::AccessOptional
      | MethodKind::InvokeNative
      | MethodKind::InvokeNativeOptional
      | MethodKind::ExternalAccess(_)
      | MethodKind::ExternalGet(_)
      | MethodKind::ExternalSet(_)
      | MethodKind::ExternalInvoke(_)),
    ) => lower_js_method_expr(name, kind, items, scope, compiled),
    Calcit::Method(field_name, MethodKind::TagAccess) => {
      let target = items.get(1).map(|e| lower_expr(e, scope, compiled)).unwrap_or_else(|| TypedExpr {
        ty: DYNAMIC_TYPE.clone(),
        kind: TypedExprKind::Literal(TypedLiteral::Nil),
        location: None,
      });
      if let Some((field_index, field_ty)) = resolve_struct_field_by_name(&target.ty, field_name.as_ref()) {
        return TypedExpr {
          ty: field_ty,
          kind: TypedExprKind::StructFieldGet {
            target: Box::new(target),
            field: EdnTag(field_name.clone()),
            field_index: Some(field_index),
          },
          location: None,
        };
      }
      if !extract_external_traits_from_type(&target.ty).is_empty() {
        let host_prop: Arc<str> = Arc::from(resolve_external_js_property_name(&target.ty, field_name.as_ref()));
        let ty =
          lookup_external_trait_field_type(&target.ty, field_name.as_ref()).unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::JsObject));
        return TypedExpr {
          ty,
          kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::PropGet {
            target: Box::new(target),
            prop: host_prop,
            optional: false,
          }),
          location: None,
        };
      }
      let ty = match CalcitTypeAnnotation::expand_schema_alias(&target.ty).as_ref() {
        CalcitTypeAnnotation::Map(_, val_ty) => match val_ty.as_ref() {
          CalcitTypeAnnotation::Nullable(_, _) | CalcitTypeAnnotation::Nil | CalcitTypeAnnotation::Dynamic => val_ty.clone(),
          _ => Arc::new(CalcitTypeAnnotation::Nullable(val_ty.clone(), NullableOrigin::Inferred)),
        },
        _ => DYNAMIC_TYPE.clone(),
      };
      TypedExpr {
        ty,
        kind: TypedExprKind::CallMethod {
          receiver: Box::new(target),
          method: field_name.clone(),
          args: vec![],
        },
        location: None,
      }
    }
    Calcit::Method(method, MethodKind::Invoke(receiver_hint)) => {
      let mut receiver = items.get(1).map(|e| lower_expr(e, scope, compiled)).unwrap_or_else(|| TypedExpr {
        ty: DYNAMIC_TYPE.clone(),
        kind: TypedExprKind::Literal(TypedLiteral::Nil),
        location: None,
      });
      let (mut args, spread_indices, raw_args) = lower_args_with_spread(items.iter().skip(2), scope, compiled);
      if spread_indices.is_empty()
        && method.as_ref() == "map"
        && args.len() == 1
        && receiver.ty.resolve_to_fn().is_some()
        && let Some(raw_recv) = items.get(1)
        && let Some(g_sig) = args[0].ty.resolve_to_fn()
      {
        specialize_fn_map_left_callback(raw_recv, &mut receiver, &g_sig, None, scope, compiled);
      }
      let effective_receiver_ty = if !matches!(receiver.ty.as_ref(), CalcitTypeAnnotation::Dynamic) {
        &receiver.ty
      } else {
        receiver_hint
      };
      if spread_indices.is_empty() {
        specialize_method_hof_callbacks(effective_receiver_ty, method.as_ref(), &raw_args, &mut args, scope, compiled);
        if is_core_js_string_annotation(effective_receiver_ty.as_ref())
          && let Some(js_str_expr) = try_lower_js_string_method_call(method.as_ref(), receiver.clone(), &args)
        {
          return js_str_expr;
        }
      }
      let ty =
        resolve_method_return_type_with_args(effective_receiver_ty, method.as_ref(), &args).unwrap_or_else(|| DYNAMIC_TYPE.clone());
      if !extract_external_traits_from_type(effective_receiver_ty).is_empty() {
        let host_method: Arc<str> = Arc::from(resolve_external_js_property_name(effective_receiver_ty, method.as_ref()));
        return TypedExpr {
          ty,
          kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::MethodCall {
            receiver: Box::new(receiver),
            method: host_method,
            args,
            spread_indices,
            optional: false,
          }),
          location: None,
        };
      }
      TypedExpr {
        ty,
        kind: TypedExprKind::CallMethod {
          receiver: Box::new(receiver),
          method: method.clone(),
          args,
        },
        location: None,
      }
    }
    _ => {
      let mut callee = lower_expr(head, scope, compiled);
      if let CalcitTypeAnnotation::StructDef(struct_def) = callee.ty.as_ref() {
        return lower_direct_struct_def_call(struct_def, items, scope, compiled);
      }
      if let CalcitTypeAnnotation::EnumDef(enum_def) = callee.ty.as_ref() {
        return lower_direct_enum_def_call(enum_def, items, scope, compiled);
      }
      let raw_args: Vec<&Calcit> = items.iter().skip(1).collect();
      let mut args: Vec<TypedExpr> = raw_args.iter().map(|e| lower_expr(e, scope, compiled)).collect();
      if let TypedExprKind::Lambda(lambda) = &callee.kind {
        for (arg, param) in args.iter_mut().zip(lambda.params.iter()) {
          if !is_dynamic_expr_type(&param.ty)
            && !param.ty.contains_type_var()
            && !type_has_empty_never_slot(&param.ty)
            && (is_empty_container_expr(arg) || type_has_empty_never_slot(&arg.ty))
          {
            coerce_expr_to_expected_type(arg, &param.ty);
          }
        }
      }
      if matches!(callee.kind, TypedExprKind::Lambda(_)) && args.iter().all(|a| !is_dynamic_expr_type(&a.ty)) {
        let arg_tys: Vec<Arc<CalcitTypeAnnotation>> = args.iter().map(|a| a.ty.clone()).collect();
        specialize_callback_expr_arg_inner(head, &mut callee, &arg_tys, None, true, scope, compiled);
      }
      if let Some(fn_sig) = callee.ty.resolve_to_fn() {
        specialize_fn_sig_callbacks(&fn_sig, &raw_args, &mut args, scope, compiled);
        for (idx, arg) in args.iter_mut().enumerate() {
          if let Some(expected) = fn_sig.arg_types.get(idx).or(fn_sig.rest_type.as_ref())
            && !matches!(expected.as_ref(), CalcitTypeAnnotation::Dynamic)
            && !expected.contains_type_var()
          {
            coerce_expr_to_expected_type(arg, expected);
          }
        }
      }
      let ty = if let TypedExprKind::Local { sym, idx } = &callee.kind
        && scope.contains_key(&(Arc::from(format!("#never_return:{sym}")), *idx))
      {
        Arc::new(CalcitTypeAnnotation::Never)
      } else {
        callee
          .ty
          .resolve_to_fn()
          .map(|sig| instantiate_fn_signature_return(&sig, &args))
          .unwrap_or_else(|| DYNAMIC_TYPE.clone())
      };
      TypedExpr {
        ty,
        kind: TypedExprKind::CallDynamic {
          callee: Box::new(callee),
          args,
        },
        location: None,
      }
    }
  }
}
