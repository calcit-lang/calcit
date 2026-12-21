//! JavaScript host FFI, Promise, and external-trait lowering.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use cirru_edn::EdnTag;

use crate::calcit::{
  CORE_NS, Calcit, CalcitFnTypeAnnotation, CalcitImport, CalcitList, CalcitProc, CalcitTrait, CalcitTraitMemberKind,
  CalcitTypeAnnotation, DYNAMIC_TYPE, ImportInfo, MethodKind,
};
use crate::program;

use super::ast::{TypedExportKind, TypedExpr, TypedExprKind, TypedFn, TypedJsHostOp, TypedJsImportedBinding, TypedLiteral};
use super::audit::is_dynamic_expr_type;
use super::call_inference::{lookup_import_type, merge_branch_never_type_args};
use super::hof_specialize::{extend_branch_join_member_forms, specialize_callback_expr_arg};
use super::lower_call::lower_args_with_spread;
use super::lower_expr::lower_expr;
use super::lower_nominal::{resolve_method_return_type_for_trait_args, resolve_trait_def_from_expr};
use super::lower_program::{expr_has_direct_await, fn_type_from_typed_fn};
use super::{current_lowering_ns, normalize_lexical_type_vars, qualify_schema_type_refs_in_ns};

pub(super) fn js_host_type_for_global(name: &str) -> Arc<CalcitTypeAnnotation> {
  if name == "globalThis" {
    Arc::new(CalcitTypeAnnotation::JsObject)
  } else {
    js_nullish_host_type()
  }
}

pub(super) fn js_nullish_host_type() -> Arc<CalcitTypeAnnotation> {
  Arc::new(CalcitTypeAnnotation::Nullable(Arc::new(CalcitTypeAnnotation::JsObject)))
}

fn core_js_string_type(compiled: &program::CompiledProgram) -> Arc<CalcitTypeAnnotation> {
  let import = CalcitImport {
    ns: Arc::from(CORE_NS),
    def: Arc::from("JsString"),
    info: Arc::new(ImportInfo::Core { at_ns: Arc::from(CORE_NS) }),
    def_id: None,
  };
  match lookup_import_type(&import, compiled).as_ref() {
    CalcitTypeAnnotation::StructDef(def) => Arc::new(CalcitTypeAnnotation::struct_type(def.clone())),
    _ => Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/JsString"), Arc::new(vec![]))),
  }
}

fn core_js_callable_type(compiled: &program::CompiledProgram) -> Arc<CalcitTypeAnnotation> {
  let import = CalcitImport {
    ns: Arc::from(CORE_NS),
    def: Arc::from("JsCallable"),
    info: Arc::new(ImportInfo::Core { at_ns: Arc::from(CORE_NS) }),
    def_id: None,
  };
  match lookup_import_type(&import, compiled).as_ref() {
    CalcitTypeAnnotation::StructDef(def) => Arc::new(CalcitTypeAnnotation::struct_type(def.clone())),
    _ => Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/JsCallable"), Arc::new(vec![]))),
  }
}

pub(super) fn is_core_js_string_annotation(ty: &CalcitTypeAnnotation) -> bool {
  match ty {
    CalcitTypeAnnotation::TypeRef(name, args) if args.is_empty() => {
      matches!(name.trim_start_matches('\''), "JsString" | "calcit.core/JsString")
    }
    CalcitTypeAnnotation::TraitSet(traits) if traits.len() == 1 => {
      traits[0].definition_ref.as_deref() == Some("calcit.core/JsStringOps")
    }
    _ => ty
      .resolve_to_struct()
      .is_some_and(|s| s.definition_ref.as_deref() == Some("calcit.core/JsString") || s.name.ref_str() == "JsString"),
  }
}

pub(super) fn lower_js_module_import_ref(import: &CalcitImport) -> Option<TypedExpr> {
  let raw_ns = import.ns.as_ref();
  match import.info.as_ref() {
    ImportInfo::JsDefault { alias, .. } => {
      let specifier = raw_ns.strip_prefix(['|', '"']).unwrap_or(raw_ns);
      Some(TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::JsObject),
        kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::ModuleImport {
          specifier: Arc::from(specifier),
          binding: TypedJsImportedBinding::Default,
          alias: alias.clone(),
        }),
        location: None,
      })
    }
    ImportInfo::NsAs { alias, .. } if raw_ns.starts_with(['|', '"']) => {
      let specifier = &raw_ns[1..];
      let ns_mod = TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::JsObject),
        kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::ModuleImport {
          specifier: Arc::from(specifier),
          binding: TypedJsImportedBinding::Namespace,
          alias: alias.clone(),
        }),
        location: None,
      };
      if import.def.is_empty() {
        Some(ns_mod)
      } else {
        Some(TypedExpr {
          ty: js_nullish_host_type(),
          kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::PropGet {
            target: Box::new(ns_mod),
            prop: import.def.clone(),
            optional: false,
          }),
          location: None,
        })
      }
    }
    ImportInfo::NsReferDef { .. } if raw_ns.starts_with(['|', '"']) => {
      let specifier = &raw_ns[1..];
      Some(TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::JsObject),
        kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::ModuleImport {
          specifier: Arc::from(specifier),
          binding: TypedJsImportedBinding::Named(import.def.clone()),
          alias: import.def.clone(),
        }),
        location: None,
      })
    }
    _ => None,
  }
}

pub(super) fn lower_try_expr(
  items: &CalcitList,
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) -> TypedExpr {
  let body_expr = items.get(1).map(|e| lower_expr(e, scope, compiled)).unwrap_or_else(|| TypedExpr {
    ty: Arc::new(CalcitTypeAnnotation::Unit),
    kind: TypedExprKind::Literal(TypedLiteral::Unit),
    location: None,
  });
  let mut handler_expr = items.get(2).map(|e| lower_expr(e, scope, compiled)).unwrap_or_else(|| TypedExpr {
    ty: DYNAMIC_TYPE.clone(),
    kind: TypedExprKind::Literal(TypedLiteral::Nil),
    location: None,
  });
  if let Some(raw_handler) = items.get(2) {
    let string_ty = Arc::new(CalcitTypeAnnotation::String);
    specialize_callback_expr_arg(raw_handler, &mut handler_expr, &[string_ty], None, scope, compiled);
  }
  let handler_ret_ty = handler_expr
    .ty
    .resolve_to_fn()
    .map(|sig| sig.return_type.clone())
    .unwrap_or_else(|| body_expr.ty.clone());
  let joined_ty = if matches!(body_expr.ty.as_ref(), CalcitTypeAnnotation::Never) {
    handler_ret_ty
  } else if matches!(handler_ret_ty.as_ref(), CalcitTypeAnnotation::Never) {
    body_expr.ty.clone()
  } else {
    let merged = merge_branch_never_type_args(&body_expr.ty, &handler_ret_ty);
    if matches!(merged.as_ref(), CalcitTypeAnnotation::Dynamic)
      && !is_dynamic_expr_type(&body_expr.ty)
      && !is_dynamic_expr_type(&handler_ret_ty)
    {
      let mut join_forms = Vec::new();
      extend_branch_join_member_forms(&body_expr.ty, &mut join_forms);
      extend_branch_join_member_forms(&handler_ret_ty, &mut join_forms);
      Arc::new(CalcitTypeAnnotation::Union(Arc::new(crate::calcit::CalcitUnionDef::new(
        EdnTag::new("BranchJoin"),
        join_forms,
      ))))
    } else {
      merged
    }
  };
  let is_body_async = expr_has_direct_await(&body_expr);
  let body_thunk_fn = TypedFn {
    params: vec![],
    rest_param: None,
    return_ty: body_expr.ty.clone(),
    body: vec![body_expr],
    export_kind: TypedExportKind::Normal,
    is_async: is_body_async,
  };
  let body_thunk = TypedExpr {
    ty: fn_type_from_typed_fn(&body_thunk_fn),
    kind: TypedExprKind::Lambda(body_thunk_fn),
    location: None,
  };
  TypedExpr {
    ty: joined_ty,
    kind: TypedExprKind::CallDirect {
      callee_ns: Arc::from(CORE_NS),
      callee_def: Arc::from("&try-catch"),
      args: vec![body_thunk, handler_expr],
    },
    location: None,
  }
}

pub(super) fn lower_js_cast_expr(
  is_try: bool,
  items: &CalcitList,
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) -> TypedExpr {
  let value = items.get(1).map(|e| lower_expr(e, scope, compiled)).unwrap_or_else(|| TypedExpr {
    ty: Arc::new(CalcitTypeAnnotation::JsObject),
    kind: TypedExprKind::Literal(TypedLiteral::Nil),
    location: None,
  });
  if let Some(trait_def) = items.get(2).and_then(|e| resolve_trait_def_from_expr(e, compiled)) {
    let (required_fields, required_methods) = collect_external_trait_host_members(&trait_def);
    let trait_label: Arc<str> = Arc::from(trait_def.origin_label());
    let trait_ty = Arc::new(CalcitTypeAnnotation::trait_bound(trait_def.clone()));
    return if is_try {
      TypedExpr {
        ty: CalcitTypeAnnotation::core_option_type(trait_ty),
        kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::TryJsCast {
          value: Box::new(value),
          trait_def,
          trait_label,
          required_fields,
          required_methods,
        }),
        location: None,
      }
    } else {
      TypedExpr {
        ty: trait_ty,
        kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::JsCast {
          value: Box::new(value),
          trait_def,
          trait_label,
          required_fields,
          required_methods,
        }),
        location: None,
      }
    };
  }
  if let Some(type_form) = items.get(2) {
    let desugared = crate::calcit::type_expr::desugar_quoted_form(type_form)
      .or_else(|| crate::calcit::type_expr::desugar_bare_form(type_form))
      .and_then(Result::ok);
    let parsed = CalcitTypeAnnotation::parse_type_annotation_form_with_generics(desugared.as_ref().unwrap_or(type_form), &[]);
    if matches!(parsed.as_ref(), CalcitTypeAnnotation::Fn(_)) {
      let lowering_ns = current_lowering_ns();
      let default_ns = if lowering_ns.is_empty() { CORE_NS } else { lowering_ns.as_ref() };
      let qualified = qualify_schema_type_refs_in_ns(&parsed, default_ns);
      if let CalcitTypeAnnotation::Fn(fn_sig) = qualified.as_ref() {
        let fn_ty = qualified.clone();
        let sig_label: Arc<str> = Arc::from(fn_ty.to_brief_string());
        let ty = if is_try {
          CalcitTypeAnnotation::core_option_type(fn_ty)
        } else {
          fn_ty
        };
        return TypedExpr {
          ty,
          kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::JsCastFn {
            value: Box::new(value),
            fn_sig: fn_sig.clone(),
            sig_label,
            is_try,
          }),
          location: None,
        };
      }
    }
  }
  TypedExpr {
    ty: DYNAMIC_TYPE.clone(),
    kind: TypedExprKind::Opaque(Calcit::List(Arc::new(items.clone()))),
    location: None,
  }
}

pub(super) fn lower_try_js_expr(
  items: &CalcitList,
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) -> TypedExpr {
  let body_expr = items.get(1).map(|e| lower_expr(e, scope, compiled)).unwrap_or_else(|| TypedExpr {
    ty: Arc::new(CalcitTypeAnnotation::Unit),
    kind: TypedExprKind::Literal(TypedLiteral::Unit),
    location: None,
  });
  let is_async = expr_has_direct_await(&body_expr);
  let ty = CalcitTypeAnnotation::core_result_type(body_expr.ty.clone(), Arc::new(CalcitTypeAnnotation::String));
  TypedExpr {
    ty,
    kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::TryJs {
      body: Box::new(body_expr),
      is_async,
    }),
    location: None,
  }
}

pub(super) fn lower_to_js_dict_expr(
  items: &CalcitList,
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) -> TypedExpr {
  let Some(raw_value) = items.get(1) else {
    return TypedExpr {
      ty: DYNAMIC_TYPE.clone(),
      kind: TypedExprKind::Opaque(Calcit::List(Arc::new(items.clone()))),
      location: None,
    };
  };
  let value_expr = lower_expr(raw_value, scope, compiled);
  let lowering_ns = current_lowering_ns();
  let default_ns = if lowering_ns.is_empty() { CORE_NS } else { lowering_ns.as_ref() };
  let qualified_ty = qualify_schema_type_refs_in_ns(&value_expr.ty, default_ns);
  match crate::calcit::js_dict_plan::JsDictEncodePlan::build(qualified_ty.as_ref(), default_ns) {
    Ok(plan) => TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::JsObject),
      kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::JsDictEncode {
        value: Box::new(value_expr),
        plan: Arc::new(plan),
      }),
      location: None,
    },
    Err(_) => TypedExpr {
      ty: DYNAMIC_TYPE.clone(),
      kind: TypedExprKind::Opaque(Calcit::List(Arc::new(items.clone()))),
      location: None,
    },
  }
}

fn collect_external_trait_host_members(trait_def: &Arc<CalcitTrait>) -> (Vec<Arc<str>>, Vec<Arc<str>>) {
  let mut fields = BTreeSet::new();
  let mut methods = BTreeSet::new();
  let reachable = trait_def.normalized_reachable_traits().unwrap_or_else(|_| vec![trait_def.clone()]);
  for required in reachable {
    let hint = Arc::new(CalcitTypeAnnotation::trait_bound(required.clone()));
    for (member, kind) in required.methods.iter().zip(required.member_kinds.iter()) {
      let host_name: Arc<str> = Arc::from(resolve_external_js_property_name(&hint, member.ref_str()));
      match kind {
        CalcitTraitMemberKind::Field => {
          fields.insert(host_name);
        }
        CalcitTraitMemberKind::Method => {
          methods.insert(host_name);
        }
      }
    }
  }
  (fields.into_iter().collect(), methods.into_iter().collect())
}

pub(super) fn extract_external_traits_from_type(hint: &CalcitTypeAnnotation) -> Vec<Arc<CalcitTrait>> {
  match hint {
    CalcitTypeAnnotation::TraitSet(ts) => ts
      .iter()
      .filter(|t| {
        t.definition_ref
          .as_deref()
          .and_then(|r| r.rsplit_once('/'))
          .and_then(|(ns, def)| program::lookup_def_ffi(ns, def))
          .is_some_and(|ffi| crate::snapshot::ffi_metadata_is_external_object(&ffi))
      })
      .cloned()
      .collect(),
    CalcitTypeAnnotation::Nullable(inner) => extract_external_traits_from_type(inner),
    other => other
      .resolve_to_external_object_trait_with_ref()
      .map(|(t, _)| vec![t])
      .unwrap_or_default(),
  }
}

pub(super) fn resolve_external_js_property_name(type_hint: &Arc<CalcitTypeAnnotation>, name: &str) -> String {
  let base_traits = extract_external_traits_from_type(type_hint.as_ref());
  let reachable: Vec<Arc<CalcitTrait>> = base_traits
    .iter()
    .flat_map(|t| t.normalized_reachable_traits().unwrap_or_else(|_| vec![t.clone()]))
    .collect();
  for trait_def in reachable.iter().rev() {
    let Some(def_ref) = trait_def.definition_ref.as_deref() else {
      continue;
    };
    let Some((ns, def)) = def_ref.rsplit_once('/') else {
      continue;
    };
    let Some(ffi) = program::lookup_def_ffi(ns, def) else {
      continue;
    };
    let names = match ffi {
      cirru_edn::Edn::Struct(value) => value.pairs.iter().find(|(key, _)| key.ref_str() == "names").map(|(_, v)| v.clone()),
      cirru_edn::Edn::Map(value) => value.get(&cirru_edn::Edn::Tag(EdnTag::new("names"))).cloned(),
      _ => None,
    };
    if let Some(cirru_edn::Edn::Map(map)) = names
      && let Some(mapped) = map.get(&cirru_edn::Edn::Tag(EdnTag::new(name)))
    {
      match mapped {
        cirru_edn::Edn::Str(v) | cirru_edn::Edn::Symbol(v) => return v.to_string(),
        cirru_edn::Edn::Tag(v) => return v.ref_str().to_owned(),
        _ => {}
      }
    }
  }
  default_external_js_member_name(name)
}

fn default_external_js_member_name(name: &str) -> String {
  let original_name = name;
  let trimmed = name.trim_end_matches(['?', '!']);
  let mut output = String::with_capacity(trimmed.len());
  let mut upper_next = false;
  for ch in trimmed.chars() {
    if ch == '-' {
      upper_next = true;
    } else if upper_next {
      output.extend(ch.to_uppercase());
      upper_next = false;
    } else {
      output.push(ch);
    }
  }
  if output.is_empty() { original_name.to_owned() } else { output }
}

pub(super) fn lookup_external_trait_field_type(hint: &CalcitTypeAnnotation, field_name: &str) -> Option<Arc<CalcitTypeAnnotation>> {
  let traits = extract_external_traits_from_type(hint);
  if traits.is_empty() {
    return None;
  }
  for trait_def in traits {
    let reachable = trait_def.normalized_reachable_traits().unwrap_or_else(|_| vec![trait_def.clone()]);
    for req in reachable {
      for ((member, kind), ty) in req.methods.iter().zip(req.member_kinds.iter()).zip(req.method_types.iter()) {
        if *kind == CalcitTraitMemberKind::Field && member.ref_str() == field_name {
          return Some(match req.definition_ref.as_deref().and_then(|r| r.rsplit_once('/')) {
            Some((ns, _)) => super::qualify_schema_type_refs_in_ns(ty, ns),
            None => ty.clone(),
          });
        }
      }
    }
  }
  None
}

pub(super) fn lower_js_method_expr(
  name: &Arc<str>,
  kind: &MethodKind,
  items: &CalcitList,
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) -> TypedExpr {
  let receiver = items.get(1).map(|e| lower_expr(e, scope, compiled)).unwrap_or_else(|| TypedExpr {
    ty: Arc::new(CalcitTypeAnnotation::JsObject),
    kind: TypedExprKind::Literal(TypedLiteral::Nil),
    location: None,
  });
  match kind {
    MethodKind::Access | MethodKind::AccessOptional => {
      let optional = matches!(kind, MethodKind::AccessOptional);
      let field_ty = lookup_external_trait_field_type(receiver.ty.as_ref(), name.as_ref());
      let ty = match (field_ty, optional) {
        (Some(ft), true) => Arc::new(CalcitTypeAnnotation::Nullable(ft)),
        (Some(ft), false) => ft,
        (None, _) => js_nullish_host_type(),
      };
      TypedExpr {
        ty,
        kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::PropGet {
          target: Box::new(receiver),
          prop: name.clone(),
          optional,
        }),
        location: None,
      }
    }
    MethodKind::ExternalAccess(type_hint) | MethodKind::ExternalGet(type_hint) => {
      let effective_ty = if !extract_external_traits_from_type(&receiver.ty).is_empty() {
        &receiver.ty
      } else {
        type_hint
      };
      let host_prop: Arc<str> = Arc::from(resolve_external_js_property_name(effective_ty, name.as_ref()));
      let base_field_ty = lookup_external_trait_field_type(effective_ty.as_ref(), name.as_ref())
        .or_else(|| lookup_external_trait_field_type(type_hint.as_ref(), name.as_ref()))
        .unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::JsObject));
      let ty = if matches!(kind, MethodKind::ExternalGet(_)) {
        Arc::new(CalcitTypeAnnotation::Nullable(base_field_ty))
      } else {
        base_field_ty
      };
      TypedExpr {
        ty,
        kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::PropGet {
          target: Box::new(receiver),
          prop: host_prop,
          optional: false,
        }),
        location: None,
      }
    }
    MethodKind::ExternalSet(type_hint) => {
      let value = items.get(2).map(|e| lower_expr(e, scope, compiled)).unwrap_or_else(|| TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::Unit),
        kind: TypedExprKind::Literal(TypedLiteral::Unit),
        location: None,
      });
      let effective_ty = if !extract_external_traits_from_type(&receiver.ty).is_empty() {
        &receiver.ty
      } else {
        type_hint
      };
      let host_prop: Arc<str> = Arc::from(resolve_external_js_property_name(effective_ty, name.as_ref()));
      let ty = value.ty.clone();
      TypedExpr {
        ty,
        kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::PropSet {
          target: Box::new(receiver),
          prop: host_prop,
          value: Box::new(value),
        }),
        location: None,
      }
    }
    MethodKind::InvokeNative | MethodKind::InvokeNativeOptional => {
      let (args, spread_indices, _) = lower_args_with_spread(items.iter().skip(2), scope, compiled);
      TypedExpr {
        ty: js_nullish_host_type(),
        kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::MethodCall {
          receiver: Box::new(receiver),
          method: name.clone(),
          args,
          spread_indices,
          optional: matches!(kind, MethodKind::InvokeNativeOptional),
        }),
        location: None,
      }
    }
    MethodKind::ExternalInvoke(type_hint) => {
      let (args, spread_indices, _) = lower_args_with_spread(items.iter().skip(2), scope, compiled);
      let effective_ty = if !extract_external_traits_from_type(&receiver.ty).is_empty() {
        &receiver.ty
      } else {
        type_hint
      };
      let host_method: Arc<str> = Arc::from(resolve_external_js_property_name(effective_ty, name.as_ref()));
      let ty = resolve_method_return_type_for_trait_args(effective_ty, name.as_ref(), &args)
        .or_else(|| resolve_method_return_type_for_trait_args(type_hint, name.as_ref(), &args))
        .map(|r| normalize_lexical_type_vars(&r))
        .unwrap_or_else(js_nullish_host_type);
      TypedExpr {
        ty,
        kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::MethodCall {
          receiver: Box::new(receiver),
          method: host_method,
          args,
          spread_indices,
          optional: false,
        }),
        location: None,
      }
    }
    _ => unreachable!("non-JS method kind passed to lower_js_method_expr"),
  }
}

pub(super) fn lower_js_proc_expr(
  proc: CalcitProc,
  items: &CalcitList,
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) -> TypedExpr {
  let args: Vec<TypedExpr> = items.iter().skip(1).map(|e| lower_expr(e, scope, compiled)).collect();
  let unit_fallback = || TypedExpr {
    ty: Arc::new(CalcitTypeAnnotation::Unit),
    kind: TypedExprKind::Literal(TypedLiteral::Unit),
    location: None,
  };
  let take = |idx: usize| -> TypedExpr { args.get(idx).cloned().unwrap_or_else(unit_fallback) };
  match proc {
    CalcitProc::NativeJsStrCheck => TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::String),
      kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::JsStrCheck(Box::new(take(0)))),
      location: None,
    },
    CalcitProc::NativeJsStrToUpperCase => TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::String),
      kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::JsStrToUpperCase {
        value: Box::new(take(0)),
        unwrap_js_string: false,
      }),
      location: None,
    },
    CalcitProc::NativeJsStrToLowerCase => TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::String),
      kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::JsStrToLowerCase {
        value: Box::new(take(0)),
        unwrap_js_string: false,
      }),
      location: None,
    },
    CalcitProc::NativeJsStrReplace => TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::String),
      kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::JsStrReplace {
        value: Box::new(take(0)),
        pattern: Box::new(take(1)),
        replacement: Box::new(take(2)),
        unwrap_js_string: false,
      }),
      location: None,
    },
    CalcitProc::NativeJsStrReplaceRegex => TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::String),
      kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::JsStrReplaceRegex {
        value: Box::new(take(0)),
        regex: Box::new(take(1)),
        callback: Box::new(take(2)),
        unwrap_js_string: false,
      }),
      location: None,
    },
    CalcitProc::NativeJsStrCharCodeAt => TypedExpr {
      ty: CalcitTypeAnnotation::core_option_type(Arc::new(CalcitTypeAnnotation::Number)),
      kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::JsStrCharCodeAt {
        value: Box::new(take(0)),
        index: Box::new(take(1)),
        unwrap_js_string: false,
      }),
      location: None,
    },
    CalcitProc::NativeJsCallableCheck => TypedExpr {
      ty: core_js_callable_type(compiled),
      kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::JsCallableCheck(Box::new(take(0)))),
      location: None,
    },
    _ => unreachable!("non-JS proc passed to lower_js_proc_expr"),
  }
}

pub(super) fn try_lower_js_string_method_call(method: &str, receiver: TypedExpr, args: &[TypedExpr]) -> Option<TypedExpr> {
  match (method, args) {
    ("to-upper-case", []) => Some(TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::String),
      kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::JsStrToUpperCase {
        value: Box::new(receiver),
        unwrap_js_string: true,
      }),
      location: None,
    }),
    ("to-lower-case", []) => Some(TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::String),
      kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::JsStrToLowerCase {
        value: Box::new(receiver),
        unwrap_js_string: true,
      }),
      location: None,
    }),
    ("replace", [pattern, replacement]) => Some(TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::String),
      kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::JsStrReplace {
        value: Box::new(receiver),
        pattern: Box::new(pattern.clone()),
        replacement: Box::new(replacement.clone()),
        unwrap_js_string: true,
      }),
      location: None,
    }),
    ("replace-regex", [regex, callback]) => Some(TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::String),
      kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::JsStrReplaceRegex {
        value: Box::new(receiver),
        regex: Box::new(regex.clone()),
        callback: Box::new(callback.clone()),
        unwrap_js_string: true,
      }),
      location: None,
    }),
    ("char-code-at", [index]) => Some(TypedExpr {
      ty: CalcitTypeAnnotation::core_option_type(Arc::new(CalcitTypeAnnotation::Number)),
      kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::JsStrCharCodeAt {
        value: Box::new(receiver),
        index: Box::new(index.clone()),
        unwrap_js_string: true,
      }),
      location: None,
    }),
    _ => None,
  }
}

fn awaited_type(inner_ty: &Arc<CalcitTypeAnnotation>) -> Arc<CalcitTypeAnnotation> {
  let expanded = CalcitTypeAnnotation::expand_schema_alias(inner_ty);
  if let CalcitTypeAnnotation::TypeRef(name, args) = expanded.as_ref()
    && name.as_ref() == "calcit.core/$AsyncInvocation"
    && args.len() == 1
  {
    return args[0].clone();
  }
  if let CalcitTypeAnnotation::JsPromise(inner) = expanded.as_ref() {
    return inner.clone();
  }
  if matches!(expanded.as_ref(), CalcitTypeAnnotation::Dynamic) {
    js_nullish_host_type()
  } else {
    inner_ty.clone()
  }
}

fn promise_executor_fn_types() -> Vec<Arc<CalcitTypeAnnotation>> {
  let t_var = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")));
  let resolver_sig = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
    open_reason: Default::default(),
    cases: Default::default(),
    guard: None,
    runtime_arity: None,
    generics: Arc::new(vec![Arc::from("T")]),
    where_bounds: Arc::new(vec![]),
    arg_types: vec![t_var],
    return_type: Arc::new(CalcitTypeAnnotation::Unit),
    fn_kind: crate::calcit::SchemaKind::Fn,
    rest_type: None,
    features: Arc::new(HashSet::new()),
  })));
  vec![resolver_sig.clone(), resolver_sig]
}

pub(super) fn try_lower_core_js_ffi_import_call(
  import: &CalcitImport,
  items: &CalcitList,
  raw_args: &[&Calcit],
  args: &mut [TypedExpr],
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) -> Option<TypedExpr> {
  if import.ns.as_ref() != CORE_NS && import.ns.as_ref() != crate::ffi_boundary::JS_FFI_NS {
    return None;
  }
  if is_js_host_syntax_symbol(import.def.as_ref()) {
    return Some(lower_js_syntax_symbol_call_with_args(
      import.def.as_ref(),
      items,
      raw_args,
      args,
      scope,
      compiled,
    ));
  }
  match (import.def.as_ref(), &args[..]) {
    ("js-string", [s]) => Some(TypedExpr {
      ty: core_js_string_type(compiled),
      kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::JsStringNew(Box::new(s.clone()))),
      location: None,
    }),
    ("js-string:to-upper-case", [recv]) => try_lower_js_string_method_call("to-upper-case", recv.clone(), &[]),
    ("js-string:to-lower-case", [recv]) => try_lower_js_string_method_call("to-lower-case", recv.clone(), &[]),
    ("js-string:replace", [recv, pat, rep]) => try_lower_js_string_method_call("replace", recv.clone(), &[pat.clone(), rep.clone()]),
    ("js-string:replace-regex", [recv, re, cb]) => {
      try_lower_js_string_method_call("replace-regex", recv.clone(), &[re.clone(), cb.clone()])
    }
    ("js-string:char-code-at", [recv, idx]) => try_lower_js_string_method_call("char-code-at", recv.clone(), std::slice::from_ref(idx)),
    ("js-callable", [val]) => Some(TypedExpr {
      ty: core_js_callable_type(compiled),
      kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::JsCallableCheck(Box::new(val.clone()))),
      location: None,
    }),
    ("js-nullish?", [val]) => Some(TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::Bool),
      kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::NullishCheck {
        value: Box::new(val.clone()),
        negate: false,
      }),
      location: None,
    }),
    ("js-present?", [val]) => Some(TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::Bool),
      kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::NullishCheck {
        value: Box::new(val.clone()),
        negate: true,
      }),
      location: None,
    }),
    ("js-nullish->option", [val]) => {
      let inner_ty = match val.ty.as_ref() {
        CalcitTypeAnnotation::Nullable(inner) => inner.clone(),
        _ => val.ty.clone(),
      };
      Some(TypedExpr {
        ty: CalcitTypeAnnotation::core_option_type(inner_ty),
        kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::NullishToOption(Box::new(val.clone()))),
        location: None,
      })
    }
    ("option->js-nullish", [val]) => {
      let inner_ty = val
        .ty
        .extract_option_inner()
        .unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::JsObject));
      Some(TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::Nullable(inner_ty)),
        kind: TypedExprKind::CallDirect {
          callee_ns: Arc::from(CORE_NS),
          callee_def: Arc::from("option->js-nullish"),
          args: vec![val.clone()],
        },
        location: None,
      })
    }
    _ => None,
  }
}

pub(super) fn is_js_host_syntax_symbol(sym: &str) -> bool {
  matches!(
    sym,
    "new"
      | "&js-object"
      | "js-object"
      | "js-array"
      | "js-get"
      | "aget"
      | "js-set"
      | "aset"
      | "js-delete"
      | "exists?"
      | "instance?"
      | "js-await"
      | "js-for-await"
      | "set!"
      | "&raw-code"
      | "timeout-call"
      | "printable"
      | "load-console-formatter!"
      | "to-js-data"
      | "to-calcit-data"
      | "to-cirru-edn"
      | "extract-cirru-edn"
  )
}

pub(super) fn lower_js_syntax_symbol_call(
  sym: &str,
  items: &CalcitList,
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) -> TypedExpr {
  if sym == "exists?"
    && items.len() == 2
    && let Some(Calcit::Symbol { sym: target_sym, .. }) = items.get(1)
  {
    let target = TypedExpr {
      ty: js_host_type_for_global(target_sym.as_ref()),
      kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::Global { name: target_sym.clone() }),
      location: None,
    };
    return TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::Bool),
      kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::Exists(Box::new(target))),
      location: None,
    };
  }
  let raw_args: Vec<&Calcit> = items.iter().skip(1).collect();
  let mut args: Vec<TypedExpr> = raw_args.iter().map(|e| lower_expr(e, scope, compiled)).collect();
  lower_js_syntax_symbol_call_with_args(sym, items, &raw_args, &mut args, scope, compiled)
}

fn lower_js_syntax_symbol_call_with_args(
  sym: &str,
  items: &CalcitList,
  raw_args: &[&Calcit],
  args: &mut [TypedExpr],
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) -> TypedExpr {
  match sym {
    "new" if !args.is_empty() => {
      if args.len() == 2
        && let TypedExprKind::JsHostBoundary(TypedJsHostOp::Global { name }) = &args[0].kind
        && matches!(name.as_ref(), "Promise" | "globalThis.Promise")
      {
        let exec_params = promise_executor_fn_types();
        let unit_ty = Arc::new(CalcitTypeAnnotation::Unit);
        specialize_callback_expr_arg(raw_args[1], &mut args[1], &exec_params, Some(&unit_ty), scope, compiled);
      }
      TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::JsObject),
        kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::New {
          ctor: Box::new(args[0].clone()),
          args: args[1..].to_vec(),
        }),
        location: None,
      }
    }
    "&js-object" | "js-object" if args.len().is_multiple_of(2) => {
      let pairs = args
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| (pair[0].clone(), pair[1].clone()))
        .collect();
      TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::JsObject),
        kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::ObjectLiteral(pairs)),
        location: None,
      }
    }
    "js-array" => TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::JsObject),
      kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::ArrayLiteral(args.to_vec())),
      location: None,
    },
    "js-get" | "aget" if args.len() == 2 => TypedExpr {
      ty: js_nullish_host_type(),
      kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::IndexGet {
        target: Box::new(args[0].clone()),
        key: Box::new(args[1].clone()),
        nullish_coalesce: sym == "js-get",
      }),
      location: None,
    },
    "js-set" | "aset" if args.len() == 3 => TypedExpr {
      ty: args[2].ty.clone(),
      kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::IndexSet {
        target: Box::new(args[0].clone()),
        key: Box::new(args[1].clone()),
        value: Box::new(args[2].clone()),
      }),
      location: None,
    },
    "js-delete" if args.len() == 2 => TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::Bool),
      kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::Delete {
        target: Box::new(args[0].clone()),
        key: Box::new(args[1].clone()),
      }),
      location: None,
    },
    "exists?" if args.len() == 1 => TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::Bool),
      kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::Exists(Box::new(args[0].clone()))),
      location: None,
    },
    "instance?" if args.len() == 2 => TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::Bool),
      kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::InstanceOf {
        ctor: Box::new(args[0].clone()),
        value: Box::new(args[1].clone()),
      }),
      location: None,
    },
    "js-await" if args.len() == 1 => {
      let ty = awaited_type(&args[0].ty);
      TypedExpr {
        ty,
        kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::Await(Box::new(args[0].clone()))),
        location: None,
      }
    }
    "js-for-await" if args.len() == 2 => {
      let item_ty = js_nullish_host_type();
      specialize_callback_expr_arg(raw_args[1], &mut args[1], &[item_ty], None, scope, compiled);
      TypedExpr {
        ty: js_nullish_host_type(),
        kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::ForAwait {
          iterable: Box::new(args[0].clone()),
          callback: Box::new(args[1].clone()),
        }),
        location: None,
      }
    }
    "set!" if args.len() == 2 => TypedExpr {
      ty: args[1].ty.clone(),
      kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::SetVar {
        target: Box::new(args[0].clone()),
        value: Box::new(args[1].clone()),
      }),
      location: None,
    },
    "&raw-code" if args.len() == 1 => {
      if let TypedExprKind::Literal(TypedLiteral::Str(s)) = &args[0].kind {
        TypedExpr {
          ty: js_nullish_host_type(),
          kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::RawCode(s.clone())),
          location: None,
        }
      } else {
        TypedExpr {
          ty: DYNAMIC_TYPE.clone(),
          kind: TypedExprKind::Opaque(Calcit::List(Arc::new(items.clone()))),
          location: None,
        }
      }
    }
    "timeout-call" if args.len() == 2 => {
      let unit_ty = Arc::new(CalcitTypeAnnotation::Unit);
      specialize_callback_expr_arg(raw_args[1], &mut args[1], &[], Some(&unit_ty), scope, compiled);
      TypedExpr {
        ty: unit_ty,
        kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::TimeoutCall {
          ms: Box::new(args[0].clone()),
          callback: Box::new(args[1].clone()),
        }),
        location: None,
      }
    }
    "printable" => TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::String),
      kind: TypedExprKind::CallDirect {
        callee_ns: Arc::from(CORE_NS),
        callee_def: Arc::from("str-spaced"),
        args: args.to_vec(),
      },
      location: None,
    },
    "load-console-formatter!" => TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::Unit),
      kind: TypedExprKind::Literal(TypedLiteral::Unit),
      location: None,
    },
    "to-js-data" if (1..=2).contains(&args.len()) => TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::JsObject),
      kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::ToJsData {
        value: Box::new(args[0].clone()),
        options: args.get(1).cloned().map(Box::new),
      }),
      location: None,
    },
    "to-calcit-data" if (1..=2).contains(&args.len()) => TypedExpr {
      ty: DYNAMIC_TYPE.clone(),
      kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::ToCalcitData {
        value: Box::new(args[0].clone()),
        no_keyword: args.get(1).cloned().map(Box::new),
      }),
      location: None,
    },
    "to-cirru-edn" if args.len() == 1 => TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::JsObject),
      kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::ToCirruEdn(Box::new(args[0].clone()))),
      location: None,
    },
    "extract-cirru-edn" if (1..=2).contains(&args.len()) => TypedExpr {
      ty: DYNAMIC_TYPE.clone(),
      kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::ExtractCirruEdn {
        value: Box::new(args[0].clone()),
        options: args.get(1).cloned().map(Box::new),
      }),
      location: None,
    },
    _ => TypedExpr {
      ty: DYNAMIC_TYPE.clone(),
      kind: TypedExprKind::Opaque(Calcit::List(Arc::new(items.clone()))),
      location: None,
    },
  }
}
