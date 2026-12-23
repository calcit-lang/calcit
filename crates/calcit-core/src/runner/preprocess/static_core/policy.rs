use std::sync::Arc;

use super::super::js_ffi::ffi_metadata_target;
use super::super::{ScopeTypes, is_core_or_replay_ns};
use super::*;
use crate::calcit::{
  self, Calcit, CalcitCallKind, CalcitErr, CalcitErrKind, CalcitProc, CalcitSyntax, CalcitTypeAnnotation, LocatedWarning, NodeLocation,
};
use crate::call_stack::CallStackList;
use crate::program;
use crate::snapshot::{self, FeaturePolicy};

fn calcit_root_head(source: &Calcit) -> Option<&str> {
  match source {
    Calcit::List(items) => match items.first() {
      Some(Calcit::Symbol { sym, .. }) => Some(sym.as_ref()),
      Some(Calcit::Proc(proc)) => Some(proc.as_ref()),
      Some(Calcit::Syntax(syntax, _)) => Some(match syntax {
        CalcitSyntax::Defn => "defn",
        CalcitSyntax::Defmacro => "defmacro",
        CalcitSyntax::Defref => "defref",
        CalcitSyntax::DefWasmImport => "defwasm-import",
        CalcitSyntax::DefWasmExport => "defwasm-export",
        _ => return None,
      }),
      _ => None,
    },
    _ => None,
  }
}

pub(super) fn is_defref_source(source: &Calcit) -> bool {
  calcit_root_head(source) == Some("defref")
}

fn project_open_reason(note: crate::calcit::FnOpenReasonNote) -> Option<crate::calcit::FnOpenReason> {
  note.0.filter(|reason| *reason != crate::calcit::FnOpenReason::Intrinsic)
}

fn signature_isolates_weak_types(signature: &crate::calcit::CalcitFnTypeAnnotation) -> bool {
  project_open_reason(signature.open_reason).is_some() || signature.features.iter().any(|tag| tag.ref_str() == "js-ffi")
}

fn find_unisolated_weak_type(annotation: &Arc<CalcitTypeAnnotation>) -> Option<&'static str> {
  super::super::schema_validation::find_schema_annotation_with(
    annotation,
    "schema",
    &mut |candidate, _| match candidate.as_ref() {
      CalcitTypeAnnotation::Dynamic => Some("Dynamic"),
      CalcitTypeAnnotation::DynFn => Some("AnyFn"),
      CalcitTypeAnnotation::OpenFamily(calcit::OpenTypeFamily::Struct) => Some("AnyStruct"),
      _ => candidate.open_family_name(),
    },
    &|candidate| match candidate.as_ref() {
      CalcitTypeAnnotation::Fn(signature) => signature_isolates_weak_types(signature),
      CalcitTypeAnnotation::Ref(_, open_reason) => project_open_reason(*open_reason).is_some(),
      _ => false,
    },
  )
}

fn find_nominal_weak_type(ns: &str, def: &str, source: &Calcit, _resolved: &Calcit) -> Option<&'static str> {
  if is_deftype_source(source) {
    if let Some(alias) = crate::calcit::type_annotation::type_alias_from_code(source) {
      let generic_vars: Vec<Arc<CalcitTypeAnnotation>> = alias
        .generics
        .iter()
        .map(|g| Arc::new(CalcitTypeAnnotation::TypeVar(g.clone())))
        .collect();
      let expanded = alias.expand(ns, &generic_vars);
      return find_unisolated_weak_type(&expanded);
    }
    return None;
  }
  let self_ref = CalcitTypeAnnotation::TypeRef(Arc::from(format!("{ns}/{def}")), Arc::new(vec![]));
  if let Some(struct_def) = self_ref.resolve_to_struct() {
    return struct_def.field_types.iter().find_map(find_unisolated_weak_type);
  }
  if let Some(enum_def) = self_ref.resolve_to_enum() {
    return enum_def
      .variants()
      .iter()
      .flat_map(|variant| variant.payload_types().iter())
      .find_map(find_unisolated_weak_type);
  }
  if let Some(union_def) = self_ref.resolve_to_union() {
    return match union_def.checked_members() {
      Ok(members) => members.iter().find_map(|member| find_unisolated_weak_type(&member.annotation)),
      Err(_) => union_def.members().iter().find_map(find_unisolated_weak_type),
    };
  }
  if let Some((trait_def, _)) = self_ref.resolve_to_source_trait_with_ref() {
    return trait_def.method_types.iter().find_map(find_unisolated_weak_type);
  }
  None
}

fn fn_has_isolated_boundary_hint(body: &[Calcit]) -> bool {
  body.iter().any(|item| {
    let Calcit::List(list) = item else {
      return false;
    };
    if let CalcitCallKind::TypedFnHint(signature, _) = list.call_kind() {
      return signature_isolates_weak_types(signature);
    }
    CalcitTypeAnnotation::extract_surrounding_fn_annotation_from_hint_form(item)
      .and_then(|parsed| match parsed.as_ref() {
        CalcitTypeAnnotation::Fn(signature) => Some(signature_isolates_weak_types(signature)),
        _ => None,
      })
      .unwrap_or(false)
  })
}

/// A weak-type use that the `:dynamic` policy reports inside a definition body.
enum WeakUse {
  Coerce(Option<NodeLocation>),
  Signature(&'static str, Option<NodeLocation>),
  AnonymousEnum(Option<NodeLocation>),
  LooseStruct(Option<NodeLocation>),
  OpenDynamicCall {
    callee: String,
    hint: &'static str,
    loc: Option<NodeLocation>,
  },
  UnhintedDynamicLambda {
    param: Option<Arc<str>>,
    loc: Option<NodeLocation>,
  },
}

/// The first weak type that one explicit `hint-fn` form leaves unisolated.
fn hint_form_weak_type(expr: &Calcit) -> Option<&'static str> {
  let Calcit::List(list) = expr else {
    return None;
  };
  let is_surrounding = CalcitTypeAnnotation::extract_surrounding_fn_annotation_from_hint_form(expr);
  let annotation = if let CalcitCallKind::TypedFnHint(signature, _) = list.call_kind() {
    Arc::new(CalcitTypeAnnotation::Fn(signature.clone()))
  } else if let Some(parsed) = is_surrounding.as_ref() {
    parsed.clone()
  } else {
    let form = list.get(1).filter(|_| list.len() == 2)?;
    CalcitTypeAnnotation::parse_type_annotation_form_with_generics(form, &[])
  };
  if let CalcitTypeAnnotation::Fn(sig) = annotation.as_ref() {
    if signature_isolates_weak_types(sig) {
      return None;
    }
    if is_surrounding.is_some() {
      if CalcitTypeAnnotation::surrounding_fn_hint_declares(expr, "args")
        && let Some(kind) = sig.arg_types.iter().find_map(|ty| find_unisolated_weak_type(ty))
      {
        return Some(kind);
      }
      if CalcitTypeAnnotation::surrounding_fn_hint_declares(expr, "rest")
        && let Some(kind) = sig.rest_type.as_ref().and_then(|ty| find_unisolated_weak_type(ty))
      {
        return Some(kind);
      }
      if let Some(kind) = sig
        .cases
        .iter()
        .find_map(|case| find_unisolated_weak_type(&Arc::new(CalcitTypeAnnotation::Fn(Arc::clone(case)))))
      {
        return Some(kind);
      }
      if CalcitTypeAnnotation::surrounding_fn_hint_declares(expr, "return") {
        return find_unisolated_weak_type(&sig.return_type);
      }
      return None;
    }
  }
  find_unisolated_weak_type(&annotation)
}

fn is_generated_fn_hint(expr: &Calcit) -> bool {
  matches!(
    expr,
    Calcit::List(list) if matches!(list.call_kind(), CalcitCallKind::GeneratedFnHint | CalcitCallKind::TypedFnHint(_, true))
  )
}

fn hint_declares_parameters(expr: &Calcit) -> bool {
  CalcitTypeAnnotation::surrounding_fn_hint_declares(expr, "args") || CalcitTypeAnnotation::surrounding_fn_hint_declares(expr, "rest")
}

fn is_user_hint_fn_form(expr: &Calcit) -> bool {
  let Calcit::List(list) = expr else {
    return false;
  };
  !is_generated_fn_hint(expr)
    && hint_declares_parameters(expr)
    && (matches!(list.first(), Some(Calcit::Syntax(CalcitSyntax::HintFn, _)))
      || matches!(list.call_kind(), CalcitCallKind::TypedFnHint(_, false)))
}

fn is_closed_fn_hint_form(expr: &Calcit) -> bool {
  let Calcit::List(list) = expr else {
    return false;
  };
  hint_declares_parameters(expr)
    && (matches!(list.first(), Some(Calcit::Syntax(CalcitSyntax::HintFn, _)))
      || matches!(
        list.call_kind(),
        CalcitCallKind::GeneratedFnHint | CalcitCallKind::TypedFnHint(_, _)
      ))
    && hint_form_weak_type(expr).is_none()
}

fn open_dynamic_callee_hint(ns: &str, def: &str) -> Option<&'static str> {
  if ns == calcit::CORE_NS || ns == crate::ffi_boundary::JS_FFI_NS {
    return match def {
      "json-parse" | "try-parse-json" | "&try-parse-json" => Some(
        "migrate to `json:parse` (returning `Result JsonValue String`) or `try-decode-map-as`, or mark an intentional boundary with `(:open :decode)`",
      ),
      "parse-cirru-edn" | "try-parse-cirru-edn" | "&try-parse-cirru-edn" | "edn:from-dynamic" | "tagging-edn" => Some(
        "migrate to `edn:parse` (returning `Result EdnValue String`) or `try-parse-cirru-edn-as`, or mark an intentional boundary with `(:open :decode)`",
      ),
      "to-calcit-data" | "extract-cirru-edn" => Some(
        "narrow host values at a `:features :js-ffi` boundary with `JsValue` (`js-value:from` / `js-value:as-*`), `try-js-cast`, or `try-decode-map-as`",
      ),
      "data-view" | "&get-def-schema" => Some(
        "replace open runtime reflection with static `match` / `Any` (`any:box`/`any:downcast`), or mark an intentional boundary with `(:open :reflect)`",
      ),
      _ => None,
    };
  }
  let raw_schema = program::lookup_def_schema(ns, def);
  if snapshot::schema_annotation_is_missing(&raw_schema) {
    return None;
  }
  let resolved_schema = super::super::resolve_namespace_type_refs_for_body(raw_schema, ns);
  match resolved_schema.as_ref() {
    CalcitTypeAnnotation::Fn(sig) if sig.cases.is_empty() && find_unisolated_weak_type(&sig.return_type).is_some() => Some(
      "decode or narrow the open return inside the callee before returning a closed static type (or `Any`), or mark the caller with `(:open ...)`",
    ),
    _ => None,
  }
}

fn bind_defn_params_into_scope(params_expr: Option<&Calcit>, base_scope: &ScopeTypes) -> ScopeTypes {
  let mut next = base_scope.clone();
  if let Some(Calcit::List(params)) = params_expr {
    for param in params.iter() {
      if let Calcit::Local(local) = param {
        next.shadow_parameter(&local.sym);
        if !matches!(local.type_info.as_ref(), CalcitTypeAnnotation::Dynamic) {
          next.bind_parameter(local.sym.clone(), local.type_info.clone());
        }
      }
    }
  }
  next
}

fn local_node_location(local: &crate::calcit::CalcitLocal) -> Option<NodeLocation> {
  local
    .location
    .as_ref()
    .map(|coord| NodeLocation::new(local.info.at_ns.clone(), local.info.at_def.clone(), coord.clone()))
}

fn find_unisolated_weak_use(expr: &Calcit, isolated: bool, is_root_defn: bool, scope_types: &ScopeTypes) -> Option<WeakUse> {
  match expr {
    Calcit::Proc(proc) if !isolated => match proc {
      CalcitProc::NativeEnum => Some(WeakUse::AnonymousEnum(expr.get_location())),
      CalcitProc::NativeLooseStruct => Some(WeakUse::LooseStruct(expr.get_location())),
      _ => open_dynamic_callee_hint(calcit::CORE_NS, proc.as_ref()).map(|hint| WeakUse::OpenDynamicCall {
        callee: proc.as_ref().to_owned(),
        hint,
        loc: expr.get_location(),
      }),
    },
    Calcit::Import(import) if !isolated => open_dynamic_callee_hint(import.ns.as_ref(), import.def.as_ref()).map(|hint| {
      let callee = if import.ns.as_ref() == calcit::CORE_NS {
        import.def.to_string()
      } else {
        format!("{}/{}", import.ns, import.def)
      };
      WeakUse::OpenDynamicCall {
        callee,
        hint,
        loc: expr.get_location(),
      }
    }),
    Calcit::Symbol { sym, .. } if !isolated => crate::ffi_boundary::js_syntax_proc_name(sym.as_ref())
      .and_then(|canonical| open_dynamic_callee_hint(crate::ffi_boundary::JS_FFI_NS, canonical))
      .map(|hint| WeakUse::OpenDynamicCall {
        callee: sym.to_string(),
        hint,
        loc: expr.get_location(),
      }),
    Calcit::Fn { info, .. } => {
      let fn_isolated = isolated || fn_has_isolated_boundary_hint(&info.body);
      info
        .body
        .iter()
        .find_map(|item| find_unisolated_weak_use(item, fn_isolated, false, scope_types))
    }
    Calcit::Impl(impl_def) => impl_def
      .values
      .iter()
      .find_map(|item| find_unisolated_weak_use(item, isolated, false, scope_types)),
    Calcit::Thunk(thunk) => find_unisolated_weak_use(thunk.get_code(), isolated, false, scope_types),
    Calcit::Recur(items) => items
      .iter()
      .find_map(|item| find_unisolated_weak_use(item, isolated, false, scope_types)),
    Calcit::List(list) => {
      let items: Vec<&Calcit> = list.iter().collect();
      match items.first().copied() {
        Some(Calcit::Syntax(CalcitSyntax::UnsafeCoerce, head_ns)) => {
          if !isolated && head_ns.as_ref() != calcit::CORE_NS {
            return Some(WeakUse::Coerce(expr.get_location()));
          }
          items
            .get(1)
            .and_then(|value| find_unisolated_weak_use(value, isolated, false, scope_types))
        }
        Some(Calcit::Syntax(
          CalcitSyntax::AssertType
          | CalcitSyntax::AssertTraits
          | CalcitSyntax::ParseCirruEdnAs
          | CalcitSyntax::TryParseCirruEdnAs
          | CalcitSyntax::FormatCirruEdnAs
          | CalcitSyntax::TryParseJsonAs
          | CalcitSyntax::FormatJsonAs
          | CalcitSyntax::DecodeMapAs
          | CalcitSyntax::TryDecodeMapAs
          | CalcitSyntax::EncodeMapAs
          | CalcitSyntax::DynBox
          | CalcitSyntax::AnyDowncast
          | CalcitSyntax::JsCast
          | CalcitSyntax::TryJsCast
          | CalcitSyntax::TryJs
          | CalcitSyntax::ToJsDict
          | CalcitSyntax::AnyBox,
          _,
        )) => items
          .get(1)
          .and_then(|value| find_unisolated_weak_use(value, isolated, false, scope_types)),
        Some(Calcit::Syntax(CalcitSyntax::HintFn, _)) => {
          // Each explicit signature is checked at its own position, so a nested one is not hidden by the outer closed signature.
          if isolated || is_generated_fn_hint(expr) {
            return None;
          }
          hint_form_weak_type(expr).map(|kind| WeakUse::Signature(kind, expr.get_location()))
        }
        Some(Calcit::Syntax(CalcitSyntax::Defmacro | CalcitSyntax::Quote | CalcitSyntax::Quasiquote, _)) => None,
        Some(Calcit::Syntax(CalcitSyntax::CoreLet, _)) => {
          if let Some(Calcit::List(pair)) = items.get(1)
            && let Some(init) = pair.get(1)
            && let Some(found) = find_unisolated_weak_use(init, isolated, false, scope_types)
          {
            return Some(found);
          }
          let inner_scope = super::super::type_inference::core_let_scope(list, scope_types);
          items
            .iter()
            .skip(2)
            .find_map(|item| find_unisolated_weak_use(item, isolated, false, &inner_scope))
        }
        Some(Calcit::Syntax(CalcitSyntax::Defn, _)) if items.len() >= 4 => {
          let body: Vec<Calcit> = items[3..].iter().map(|it| (*it).clone()).collect();
          let fn_isolated = isolated || fn_has_isolated_boundary_hint(&body);
          let has_user_hint = body.iter().any(is_user_hint_fn_form);
          let has_closed_hint = body.iter().any(is_closed_fn_hint_form);
          if !is_root_defn
            && !fn_isolated
            && !has_user_hint
            && !has_closed_hint
            && let Some(Calcit::List(params)) = items.get(2)
          {
            if params.iter().any(|p| matches!(p, Calcit::Syntax(CalcitSyntax::ArgSpread, _))) {
              return Some(WeakUse::UnhintedDynamicLambda {
                param: None,
                loc: expr.get_location(),
              });
            }
            for param in params.iter() {
              if let Calcit::Local(local) = param
                && find_unisolated_weak_type(&local.type_info).is_some()
              {
                return Some(WeakUse::UnhintedDynamicLambda {
                  param: Some(local.sym.clone()),
                  loc: local_node_location(local).or_else(|| expr.get_location()),
                });
              }
            }
          }
          let inner_scope = bind_defn_params_into_scope(items.get(2).copied(), scope_types);
          body
            .iter()
            .find_map(|item| find_unisolated_weak_use(item, fn_isolated, false, &inner_scope))
        }
        Some(Calcit::List(head_list))
          if matches!(head_list.first(), Some(Calcit::Syntax(CalcitSyntax::Defn, _))) && head_list.len() >= 4 =>
        {
          let call_args = &items[1..];
          if let Some(found) = call_args
            .iter()
            .find_map(|arg| find_unisolated_weak_use(arg, isolated, false, scope_types))
          {
            return Some(found);
          }
          if let Some(Calcit::List(params)) = head_list.get(2)
            && !params.iter().any(|p| matches!(p, Calcit::Syntax(CalcitSyntax::ArgSpread, _)))
            && params.len() == call_args.len()
          {
            let mut arg_types = Vec::with_capacity(call_args.len());
            for arg in call_args {
              if let Some(arg_ty) = super::super::infer_type_from_expr(arg, scope_types)
                && find_unisolated_weak_type(&arg_ty).is_none()
              {
                arg_types.push(arg_ty);
              } else {
                break;
              }
            }
            if arg_types.len() == call_args.len() {
              let mut iife_scope = scope_types.clone();
              for (param, arg_ty) in params.iter().zip(arg_types) {
                if let Calcit::Local(local) = param {
                  iife_scope.shadow_parameter(&local.sym);
                  iife_scope.bind_parameter(local.sym.clone(), arg_ty);
                }
              }
              let head_body: Vec<Calcit> = head_list.iter().skip(3).cloned().collect();
              let fn_isolated = isolated || fn_has_isolated_boundary_hint(&head_body);
              return head_body
                .iter()
                .find_map(|item| find_unisolated_weak_use(item, fn_isolated, false, &iife_scope));
            }
          }
          items
            .into_iter()
            .find_map(|item| find_unisolated_weak_use(item, isolated, false, scope_types))
        }
        _ => items
          .into_iter()
          .find_map(|item| find_unisolated_weak_use(item, isolated, false, scope_types)),
      }
    }
    Calcit::Map(map) => map.iter().find_map(|(k, v)| {
      find_unisolated_weak_use(k, isolated, false, scope_types).or_else(|| find_unisolated_weak_use(v, isolated, false, scope_types))
    }),
    Calcit::Set(set) => set
      .iter()
      .find_map(|item| find_unisolated_weak_use(item, isolated, false, scope_types)),
    _ => None,
  }
}

fn is_host_ffi_definition(ns: &str, def: &str, source: &Calcit, declared_schema: &CalcitTypeAnnotation) -> bool {
  if matches!(calcit_root_head(source), Some("defwasm-import" | "defwasm-export")) {
    return true;
  }
  if let Some(ffi) = program::lookup_def_ffi(ns, def)
    && (ffi_metadata_target(&ffi).is_some() || ffi_metadata_is_js(&ffi))
  {
    return true;
  }
  // Only a boundary declared on the definition itself exempts it; a nested host
  // callback exempts just its own subtree (handled by `find_unisolated_weak_type`).
  matches!(declared_schema, CalcitTypeAnnotation::Fn(signature) if signature.features.iter().any(|tag| tag.ref_str() == "js-ffi"))
}

/// Enforce configurable entry `:feature-policy` `:dynamic` (`:allow` | `:warn` | `:error`)
/// so weak/open types (`Dynamic`, `AnyEnum`/`AnyFn`/`AnyStruct`, unannotated `defref`,
/// and user-written `unsafe-coerce`) stay confined to explicit host FFI or `(:open ...)` boundaries.
pub(crate) fn check_dynamic_boundary_policy(ns: &str, def: &str, source: &Calcit, resolved: &Calcit) -> Vec<LocatedWarning> {
  if is_core_or_replay_ns(ns) {
    return vec![];
  }
  let policy = program::configured_feature_policy(DYNAMIC_POLICY).unwrap_or_else(|| {
    if super::super::default_proof_enabled() {
      FeaturePolicy::Error
    } else {
      FeaturePolicy::Allow
    }
  });
  let (code, severity_label) = match policy {
    FeaturePolicy::Allow => return vec![],
    FeaturePolicy::Warn => (DYNAMIC_BOUNDARY_WARNING, "Warning"),
    FeaturePolicy::Error => (DYNAMIC_BOUNDARY_ERROR, "Error"),
  };
  if matches!(calcit_root_head(source), Some("defmacro" | "deftype-slot")) {
    return vec![];
  }
  let raw_schema = program::lookup_def_schema(ns, def);
  let schema_missing = snapshot::schema_annotation_is_missing(&raw_schema);
  let declared_schema = if schema_missing {
    raw_schema
  } else {
    super::super::resolve_namespace_type_refs_for_body(raw_schema, ns)
  };
  if is_host_ffi_definition(ns, def, source, declared_schema.as_ref()) {
    return vec![];
  }
  let def_location = NodeLocation::new(Arc::from(ns), Arc::from(def), Arc::new(vec![]));
  let make_warning = |message: String, loc: Option<NodeLocation>| {
    LocatedWarning::new_with_detail(
      format!("[{severity_label}] {message}"),
      loc.unwrap_or_else(|| def_location.clone()),
      Some(code.to_owned()),
      None,
    )
  };

  if is_defref_source(source) && schema_missing {
    return vec![make_warning(
      format!("unannotated `defref` `{ns}/{def}` falls back to `Dynamic`; add `:schema $ quote $ Ref <Type>`"),
      source.get_location(),
    )];
  }

  let weak_use_warning = |weak_use: WeakUse| match weak_use {
    WeakUse::Coerce(loc) => make_warning(
      format!(
        "`unsafe-coerce` in `{ns}/{def}` is outside an FFI (`:features :js-ffi`) or `(:open ...)` boundary; move coercions into a host adapter or narrow with `match`/`try-decode-map-as`/`any:downcast`"
      ),
      loc,
    ),
    WeakUse::Signature(kind, loc) => make_warning(
      format!(
        "nested function signature in `{ns}/{def}` uses unisolated weak type `{kind}`; mark its own `(:open :decode)` / `(:open :reflect)` / `(:open :host)` or `:features :js-ffi`, or replace with `:generics`, `Any`, `(Dyn Trait)`, `EdnValue`, or `JsonValue`"
      ),
      loc,
    ),
    WeakUse::AnonymousEnum(loc) => make_warning(
      format!(
        "anonymous untyped enum constructor `::` in `{ns}/{def}` is outside an FFI (`:features :js-ffi`) or `(:open ...)` boundary; define a nominal `defenum` and use direct constructor syntax (e.g. `Result :ok value`)"
      ),
      loc,
    ),
    WeakUse::LooseStruct(loc) => make_warning(
      format!(
        "anonymous loose struct constructor `?{{}}` / `%{{}} _` in `{ns}/{def}` is outside an FFI (`:features :js-ffi`) or `(:open ...)` boundary; define a nominal `defstruct` and use direct constructor syntax (e.g. `Point :x 1`)"
      ),
      loc,
    ),
    WeakUse::OpenDynamicCall { callee, hint, loc } => make_warning(
      format!(
        "open `Dynamic`-returning `{callee}` in `{ns}/{def}` is outside an FFI (`:features :js-ffi`) or `(:open ...)` boundary; {hint}"
      ),
      loc,
    ),
    WeakUse::UnhintedDynamicLambda { param, loc } => {
      let detail = match param {
        Some(sym) => format!("parameter `{sym}` falls back to `Dynamic`"),
        None => "variadic rest parameter falls back to `Dynamic`".to_owned(),
      };
      make_warning(
        format!(
          "unhinted local function in `{ns}/{def}` ({detail}) is outside an FFI (`:features :js-ffi`) or `(:open ...)` boundary; add `fn-type $ Fn <ParamTypes> (-> <ReturnType>)`, pass it directly to a typed higher-order function, or use `Any` / `JsValue`"
        ),
        loc,
      )
    }
  };

  let mut root_scope = ScopeTypes::default();
  if let CalcitTypeAnnotation::Fn(signature) = declared_schema.as_ref() {
    root_scope.bind_function_generics(signature, ns);
  }
  if let Calcit::List(items) = resolved
    && matches!(items.first(), Some(Calcit::Syntax(CalcitSyntax::Defn, _)))
  {
    root_scope = bind_defn_params_into_scope(items.get(2), &root_scope);
  }

  if is_deftype_source(source) || is_nominal_type_declaration(source, resolved) {
    if let Some(kind) = find_nominal_weak_type(ns, def, source, resolved) {
      return vec![make_warning(
        format!(
          "nominal type or alias `{ns}/{def}` uses weak type `{kind}` outside an FFI/open boundary; use a concrete type, `:generics`, `(Dyn Trait)`, or `Any` (`any:box`/`any:downcast`)"
        ),
        source.get_location(),
      )];
    }
    if is_deftype_source(source) {
      return vec![];
    }
    // Implementation bodies (`defimpl`) hold ordinary function values.
    return find_unisolated_weak_use(resolved, false, false, &root_scope)
      .map(weak_use_warning)
      .into_iter()
      .collect();
  }

  if !schema_missing && let Some(kind) = find_unisolated_weak_type(&declared_schema) {
    return vec![make_warning(
      format!(
        "`{ns}/{def}` schema uses unisolated weak type `{kind}`; move dynamic logic into FFI (`:features :js-ffi`), mark `(:open :decode)` / `(:open :reflect)` / `(:open :host)`, or replace with `:generics`, `Any`, `(Dyn Trait)`, `EdnValue`, or `JsonValue`"
      ),
      None,
    )];
  }

  let top_isolated = matches!(
    declared_schema.as_ref(),
    CalcitTypeAnnotation::Fn(signature) if signature_isolates_weak_types(signature)
  );
  find_unisolated_weak_use(resolved, top_isolated, true, &root_scope)
    .map(weak_use_warning)
    .into_iter()
    .collect()
}

fn find_in_quasiquote<T>(expr: &Calcit, pred: &mut impl FnMut(&Calcit, bool) -> Option<T>) -> Option<T> {
  let Calcit::List(items) = expr else {
    return None;
  };
  if items.is_empty() {
    return None;
  }
  if matches!(
    items.first(),
    Some(Calcit::Syntax(
      CalcitSyntax::MacroInterpolate | CalcitSyntax::MacroInterpolateSpread,
      _
    ))
  ) {
    return items
      .iter()
      .skip(1)
      .find_map(|item| find_in_expr_skipping_quotes(item, false, pred));
  }
  items.iter().find_map(|item| find_in_quasiquote(item, pred))
}

fn find_in_expr_skipping_quotes<T>(
  expr: &Calcit,
  allow_top_level: bool,
  pred: &mut impl FnMut(&Calcit, bool) -> Option<T>,
) -> Option<T> {
  if let Some(hit) = pred(expr, allow_top_level) {
    return Some(hit);
  }
  match expr {
    Calcit::List(items) if !items.is_empty() => {
      if matches!(items.first(), Some(Calcit::Syntax(CalcitSyntax::Quote, _))) {
        return None;
      }
      if matches!(items.first(), Some(Calcit::Syntax(CalcitSyntax::Quasiquote, _))) {
        return items.iter().skip(1).find_map(|item| find_in_quasiquote(item, pred));
      }
      let child_allow_top_level = allow_top_level
        && matches!(
          items.first(),
          Some(Calcit::Proc(CalcitProc::NativeStructImplTraits | CalcitProc::NativeEnumImplTraits))
        );
      items
        .iter()
        .find_map(|item| find_in_expr_skipping_quotes(item, child_allow_top_level, pred))
    }
    Calcit::Fn { info, .. } => info
      .body
      .iter()
      .find_map(|body_item| find_in_expr_skipping_quotes(body_item, false, pred)),
    _ => None,
  }
}

/// Reject local non-top-level nominal declarations (`defstruct`/`defenum`/`defunion`/`impl-traits`)
/// inside function bodies or local expressions (`E_STATIC_CORE_BOUNDARY`, removed in 0.63.0).
pub(in super::super) fn reject_local_nominal_declarations_in_definition(
  ns: &str,
  def: &str,
  source: &Calcit,
  resolved: &Calcit,
  call_stack: &CallStackList,
) -> Result<(), CalcitErr> {
  if is_core_or_replay_ns(ns) {
    return Ok(());
  }
  if matches!(calcit_root_head(source), Some("defmacro" | "deftype-slot")) {
    return Ok(());
  }

  let allow_top_level_nominal = is_nominal_type_declaration(source, resolved);
  let hit = find_in_expr_skipping_quotes(resolved, allow_top_level_nominal, &mut |expr, allow_top| {
    let Calcit::List(items) = expr else {
      return None;
    };
    if allow_top {
      return None;
    }
    let kind = match items.first() {
      Some(Calcit::Proc(CalcitProc::NativeStructNew)) => "defstruct",
      Some(Calcit::Proc(CalcitProc::NativeEnumNew)) => "defenum",
      Some(Calcit::Proc(CalcitProc::NativeUnionNew)) => "defunion",
      Some(Calcit::Proc(CalcitProc::NativeStructImplTraits | CalcitProc::NativeEnumImplTraits)) => "impl-traits",
      Some(Calcit::Import(import)) if import.ns.as_ref() == calcit::CORE_NS && import.def.as_ref() == "impl-traits" => "impl-traits",
      _ => return None,
    };
    Some((kind, items.first().and_then(Calcit::get_location).or_else(|| expr.get_location())))
  });
  if let Some((kind, loc)) = hit {
    let location = loc.unwrap_or_else(|| NodeLocation::new(Arc::from(ns), Arc::from(def), Arc::new(vec![])));
    return Err(
      CalcitErr::use_msg_stack_location(
        CalcitErrKind::Syntax,
        format!(
          "local non-top-level `{kind}` in `{ns}/{def}` is not allowed; declare nominal types (`defstruct`/`defenum`/`defunion`) and `defimpl` at module top level"
        ),
        call_stack,
        Some(location),
      )
      .with_code(LOCAL_NOMINAL_FORBIDDEN_ERROR),
    );
  }
  Ok(())
}

/// Emit a blocking compile-time error (`E_REMOVED_SYNTAX`) when user code uses
/// retired `try` outside `calcit.core`, `calcit.test`, and synthetic `:tests`
/// wrappers (removed in 0.65.0).
pub(crate) fn check_removed_try_error(ns: &str, def: &str, source: &Calcit, resolved: &Calcit) -> Vec<LocatedWarning> {
  if static_core_mode() || is_core_or_replay_ns(ns) || def.starts_with("&calcit:test:") {
    return vec![];
  }
  if matches!(calcit_root_head(source), Some("defmacro" | "deftype-slot")) {
    return vec![];
  }
  let Some(loc) = find_in_expr_skipping_quotes(resolved, false, &mut |expr, _| match expr {
    Calcit::List(items) if matches!(items.first(), Some(Calcit::Syntax(CalcitSyntax::Try, _))) => {
      Some(items.first().and_then(Calcit::get_location).or_else(|| expr.get_location()))
    }
    Calcit::Syntax(CalcitSyntax::Try, _) => Some(expr.get_location()),
    _ => None,
  }) else {
    return vec![];
  };
  let location = loc.unwrap_or_else(|| NodeLocation::new(Arc::from(ns), Arc::from(def), Arc::new(vec![])));
  vec![LocatedWarning::new_with_detail(
    format!(
      "[Error] `{ns}/{def}` uses `try`, which was removed for user code in 0.65.0; return `Result<T, E>` with `let?` / `match` for business errors, use `try-js` for JS host exceptions, or `:expect-trap` for trap tests"
    ),
    location,
    Some(REMOVED_TRY_ERROR.to_owned()),
    Some(
      "Migrate recoverable error handling to `Result<T, E>` + `let?` / `match`, JS host exception catching to `try-js`, and trap assertions to `:expect-trap`.".to_owned(),
    ),
  )]
}
