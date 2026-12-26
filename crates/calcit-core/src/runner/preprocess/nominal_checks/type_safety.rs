use super::super::*;

pub(in super::super) fn reject_opaque_component_handle_construction(
  head: &Calcit,
  args: &CalcitList,
  call_stack: &CallStackList,
  location: Option<NodeLocation>,
) -> Result<(), CalcitErr> {
  let opaque_handle_kind = |value: &Calcit| -> Option<String> {
    match value {
      Calcit::Import(CalcitImport { ns, def, .. })
        if ns.as_ref() == calcit::CORE_NS && matches!(def.as_ref(), "ReadableByteStream" | "HttpStreamWriter") =>
      {
        Some(def.to_string())
      }
      Calcit::StructDef(struct_def) if struct_def.definition_ref.as_deref() == Some("calcit.core/ReadableByteStream") => {
        Some("ReadableByteStream".to_owned())
      }
      Calcit::StructDef(struct_def) if struct_def.definition_ref.as_deref() == Some("calcit.core/HttpStreamWriter") => {
        Some("HttpStreamWriter".to_owned())
      }
      Calcit::Import(CalcitImport { ns, def, .. }) => {
        let ffi = crate::program::lookup_def_ffi(ns, def)?;
        let owner = format!("{ns}/{def}");
        crate::snapshot::parse_wasm_resource_binding(&ffi, &owner)
          .ok()
          .flatten()
          .map(|_| owner)
      }
      Calcit::StructDef(struct_def) => {
        let def_ref = struct_def.definition_ref.as_deref()?;
        let (ns, def) = def_ref.split_once('/')?;
        let ffi = crate::program::lookup_def_ffi(ns, def)?;
        crate::snapshot::parse_wasm_resource_binding(&ffi, def_ref)
          .ok()
          .flatten()
          .map(|_| def_ref.to_owned())
      }
      Calcit::Symbol { sym, info, .. } => {
        let ffi = crate::program::lookup_def_ffi(&info.at_ns, sym)?;
        let owner = format!("{}/{sym}", info.at_ns);
        crate::snapshot::parse_wasm_resource_binding(&ffi, &owner)
          .ok()
          .flatten()
          .map(|_| owner)
      }
      _ => None,
    }
  };
  let constructed = opaque_handle_kind(head).or_else(|| {
    if matches!(head, Calcit::Proc(CalcitProc::NativeStruct)) {
      args.first().and_then(opaque_handle_kind)
    } else {
      None
    }
  });
  let Some(name) = constructed else {
    return Ok(());
  };
  let msg = if name == "ReadableByteStream" {
    "ReadableByteStream is an opaque Component host handle and cannot be constructed as an ordinary Calcit Struct".to_owned()
  } else if name == "HttpStreamWriter" {
    "HttpStreamWriter is an opaque HTTP streaming response writer token and cannot be constructed as an ordinary Calcit Struct"
      .to_owned()
  } else {
    format!(
      "`{name}` is an opaque WIT resource handle and cannot be constructed as an ordinary Calcit Struct; obtain it from a `defwasm-import` constructor or function"
    )
  };
  Err(CalcitErr::use_msg_stack_location_with_code(
    CalcitErrKind::Type,
    msg,
    "E_COMPONENT_IR_CONTRACT",
    call_stack,
    location,
  ))
}

pub(in super::super) fn reject_opaque_js_callable_construction(
  head: &Calcit,
  args: &CalcitList,
  call_stack: &CallStackList,
  location: Option<NodeLocation>,
) -> Result<(), CalcitErr> {
  let opaque_js_kind = |value: &Calcit| -> Option<&'static str> {
    match value {
      Calcit::Import(CalcitImport { ns, def, .. }) if ns.as_ref() == calcit::CORE_NS => match def.as_ref() {
        "JsCallable" => Some("JsCallable"),
        "JsValue" => Some("JsValue"),
        _ => None,
      },
      Calcit::StructDef(struct_def) => match struct_def.definition_ref.as_deref() {
        Some("calcit.core/JsCallable") => Some("JsCallable"),
        Some("calcit.core/JsValue") => Some("JsValue"),
        _ => None,
      },
      _ => None,
    }
  };
  let constructed = opaque_js_kind(head).or_else(|| {
    if matches!(head, Calcit::Proc(CalcitProc::NativeStruct)) {
      args.first().and_then(opaque_js_kind)
    } else {
      None
    }
  });
  let Some(kind) = constructed else {
    return Ok(());
  };
  let msg = match kind {
    "JsCallable" => {
      "JsCallable is an opaque JavaScript callable handle and cannot be constructed directly; validate a JS function with `js-callable` at the `:js-ffi` boundary"
    }
    _ => {
      "JsValue is an opaque JavaScript host value and cannot be constructed directly; wrap a host boundary value with `js-value:from` at the `:js-ffi` boundary"
    }
  };
  Err(CalcitErr::use_msg_stack_location(CalcitErrKind::Type, msg, call_stack, location))
}

pub(in super::super) fn reject_opaque_native_async_capability_construction(
  head: &Calcit,
  args: &CalcitList,
  call_stack: &CallStackList,
  location: Option<NodeLocation>,
) -> Result<(), CalcitErr> {
  let is_native_async_capability = |value: &Calcit| -> bool {
    match value {
      Calcit::Import(CalcitImport { ns, def, .. }) => ns.as_ref() == calcit::CORE_NS && def.as_ref() == "NativeAsyncCapability",
      Calcit::StructDef(struct_def) => struct_def.definition_ref.as_deref() == Some("calcit.core/NativeAsyncCapability"),
      _ => false,
    }
  };
  let constructed = is_native_async_capability(head)
    || (matches!(head, Calcit::Proc(CalcitProc::NativeStruct | CalcitProc::NativeStructFromMap))
      && args.first().is_some_and(is_native_async_capability));
  if !constructed {
    return Ok(());
  }
  Err(CalcitErr::use_msg_stack_location(
    CalcitErrKind::Type,
    "NativeAsyncCapability is an opaque native async host capability handle and cannot be constructed directly; obtain it from the native async FFI host runtime",
    call_stack,
    location,
  ))
}

/// Scoped RAII guard enabling strict `RefSafe` cycle-freedom checks on `Ref<T>`
/// during preprocessing (e.g. for `calcit wasm/wasi --perceus`).
pub struct PerceusRefSafeModeGuard(());

impl PerceusRefSafeModeGuard {
  pub fn enabled() -> Self {
    session::with_session(|s| s.flags.perceus_ref_safe_depth.set(s.flags.perceus_ref_safe_depth.get() + 1));
    Self(())
  }
}

impl Drop for PerceusRefSafeModeGuard {
  fn drop(&mut self) {
    session::with_session(|s| {
      s.flags
        .perceus_ref_safe_depth
        .set(s.flags.perceus_ref_safe_depth.get().saturating_sub(1))
    });
  }
}

pub fn perceus_ref_safe_mode() -> bool {
  session::with_session(|s| s.flags.perceus_ref_safe_depth.get() > 0)
}

fn check_ref_safe_in_annotation(ty: &CalcitTypeAnnotation) -> Option<(String, String)> {
  let mut found: Option<(String, String)> = None;
  ty.walk_components(&mut |component| {
    if found.is_some() {
      return false;
    }
    if let CalcitTypeAnnotation::Ref(inner, _) = component {
      if let Some(reason) = crate::perceus_rc::ref_payload_cycle_violation(inner.as_ref(), None) {
        found = Some((inner.to_brief_string(), reason));
        return false;
      }
      false
    } else {
      true
    }
  });
  found
}

fn find_cyclic_ref_in_expr(expr: &Calcit, ns: &str, scope_types: &ScopeTypes) -> Option<(String, String, Option<NodeLocation>)> {
  match expr {
    Calcit::List(items) if !items.is_empty() => {
      if matches!(
        items.first(),
        Some(Calcit::Syntax(CalcitSyntax::Quote | CalcitSyntax::Quasiquote, _))
      ) {
        return None;
      }
      if let CalcitCallKind::TypedFnHint(sig, _) = items.call_kind() {
        let fn_ty = CalcitTypeAnnotation::Fn(sig.clone());
        if let Some((inner_str, reason)) = check_ref_safe_in_annotation(&fn_ty) {
          return Some((
            inner_str,
            reason,
            items.first().and_then(Calcit::get_location).or_else(|| expr.get_location()),
          ));
        }
      }
      if let Some(Calcit::Syntax(CalcitSyntax::AssertType, _)) = items.first()
        && let Some(type_form) = items.get(2)
      {
        let parsed =
          resolve_namespace_type_refs_for_body(CalcitTypeAnnotation::parse_type_annotation_form_with_generics(type_form, &[]), ns);
        if let Some((inner_str, reason)) = check_ref_safe_in_annotation(parsed.as_ref()) {
          return Some((inner_str, reason, type_form.get_location().or_else(|| expr.get_location())));
        }
      }
      let is_ref_ctor = match items.first() {
        Some(Calcit::Proc(CalcitProc::Ref)) => true,
        Some(Calcit::Import(CalcitImport { ns: i_ns, def: i_def, .. })) => i_ns.as_ref() == calcit::CORE_NS && i_def.as_ref() == "ref",
        _ => false,
      };
      if is_ref_ctor && let Some(arg) = items.get(1) {
        let arg_ty = infer_type_from_expr(arg, scope_types).unwrap_or_else(|| calcit::DYNAMIC_TYPE.clone());
        if let Some(reason) = crate::perceus_rc::ref_payload_cycle_violation(arg_ty.as_ref(), None) {
          return Some((
            arg_ty.to_brief_string(),
            reason,
            arg.get_location().or_else(|| derive_list_call_expr_location(items)),
          ));
        }
      }
      for item in items.iter() {
        if let Some(hit) = find_cyclic_ref_in_expr(item, ns, scope_types) {
          return Some(hit);
        }
      }
      None
    }
    Calcit::Fn { info, .. } => {
      for arg_ty in info.arg_types.iter() {
        if let Some((inner_str, reason)) = check_ref_safe_in_annotation(arg_ty.as_ref()) {
          return Some((inner_str, reason, expr.get_location()));
        }
      }
      if let Some((inner_str, reason)) = check_ref_safe_in_annotation(info.return_type.as_ref()) {
        return Some((inner_str, reason, expr.get_location()));
      }
      let mut inner_scope = scope_types.clone();
      match &*info.args {
        CalcitFnArgs::Args(args) => {
          for (idx, param_ty) in info.arg_types.iter().enumerate() {
            if let Some(local_idx) = args.get(idx) {
              let sym = CalcitLocal::read_name(*local_idx);
              inner_scope.insert(sym.into(), param_ty.clone());
            }
          }
        }
        CalcitFnArgs::MarkedArgs(marked) => {
          let mut ty_idx = 0usize;
          for mark in marked {
            if let CalcitArgLabel::Idx(local_idx) = mark {
              if let Some(param_ty) = info.arg_types.get(ty_idx) {
                let sym = CalcitLocal::read_name(*local_idx);
                inner_scope.insert(sym.into(), param_ty.clone());
              }
              ty_idx += 1;
            }
          }
        }
      }
      for body_item in &info.body {
        if let Some(hit) = find_cyclic_ref_in_expr(body_item, ns, &inner_scope) {
          return Some(hit);
        }
      }
      None
    }
    _ => None,
  }
}

/// Enforce `RefSafe` cycle-freedom on `Ref<T>` in Perceus WASM/WASI
/// (`perceus_ref_safe_mode()`) and `--static-core` (`static_core_mode()`) modes,
/// covering definition schemas, nominal type declarations, `defref`, and local
/// `(ref ...)` constructions.
///
/// Default Native and Browser JS preprocessing runs on tracing-GC hosts and does
/// not impose Perceus RC cycle-freedom as a surface type error.
pub(in super::super) fn reject_cyclic_ref_types_in_definition(
  ns: &str,
  def: &str,
  source: &Calcit,
  resolved: &Calcit,
  scope_types: &ScopeTypes,
  call_stack: &CallStackList,
) -> Result<(), CalcitErr> {
  if is_core_or_replay_ns(ns) {
    return Ok(());
  }
  let is_macro = matches!(
    source,
    Calcit::List(items) if matches!(items.first(), Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "defmacro")
  );
  if is_macro {
    return Ok(());
  }

  let strict_ref_safe = static_core::static_core_mode() || perceus_ref_safe_mode();
  if !strict_ref_safe {
    return Ok(());
  }
  let def_location = Some(NodeLocation::new(Arc::from(ns), Arc::from(def), Arc::new(vec![])));
  let make_err = |inner_str: String, reason: String, loc: Option<NodeLocation>| {
    CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Type,
      format!(
        "`Ref<{inner_str}>` in `{ns}/{def}` violates static cycle-free `RefSafe` invariant: {reason}. Store only acyclic pure values (scalars, String, Buffer, List, Set, Map, Tuple, Option, Result, or RefSafe nominal Struct/Enum ADTs) inside `Ref`"
      ),
      "E_SCHEMA_DEF_MISMATCH",
      call_stack,
      loc.or_else(|| def_location.clone()),
    )
  };

  // 1. Check `deftype` alias body.
  let is_deftype = matches!(
    source,
    Calcit::List(items) if matches!(items.first(), Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "deftype")
  );
  if is_deftype {
    if let Calcit::List(items) = resolved
      && matches!(items.first(), Some(Calcit::Syntax(CalcitSyntax::Quote, _)))
      && let Some(type_form) = items.get(1)
    {
      let parsed =
        resolve_namespace_type_refs_for_body(CalcitTypeAnnotation::parse_type_annotation_form_with_generics(type_form, &[]), ns);
      if let Some((inner_str, reason)) = check_ref_safe_in_annotation(parsed.as_ref()) {
        return Err(make_err(inner_str, reason, type_form.get_location()));
      }
    }
    return Ok(());
  }

  // 2. Check nominal `defstruct` / `defenum` declarations.
  let self_ref = CalcitTypeAnnotation::TypeRef(Arc::from(format!("{ns}/{def}")), Arc::new(vec![]));
  if let Some(struct_def) = self_ref.resolve_to_struct() {
    for field_ty in struct_def.field_types.iter() {
      if let Some((inner_str, reason)) = check_ref_safe_in_annotation(field_ty.as_ref()) {
        return Err(make_err(inner_str, reason, None));
      }
    }
    return Ok(());
  }
  if let Some(enum_def) = self_ref.resolve_to_enum() {
    for variant in enum_def.variants() {
      for pt in variant.payload_types() {
        if let Some((inner_str, reason)) = check_ref_safe_in_annotation(pt.as_ref()) {
          return Err(make_err(inner_str, reason, None));
        }
      }
    }
    return Ok(());
  }

  // 3. Check declared `:schema`.
  let raw_schema = program::lookup_def_schema(ns, def);
  if !crate::snapshot::schema_annotation_is_missing(&raw_schema) {
    let declared = resolve_namespace_type_refs_for_body(raw_schema, ns);
    if let Some((inner_str, reason)) = check_ref_safe_in_annotation(declared.as_ref()) {
      return Err(make_err(inner_str, reason, None));
    }
  }

  // 4. Check `defref` initializer type even when `:schema` is omitted.
  let is_defref = matches!(
    resolved,
    Calcit::List(items) if matches!(items.first(), Some(Calcit::Syntax(CalcitSyntax::Defref, _)))
  );
  if is_defref
    && let Calcit::List(items) = resolved
    && let Some(init_expr) = items.get(2)
  {
    let init_ty = infer_type_from_expr(init_expr, scope_types).unwrap_or_else(|| calcit::DYNAMIC_TYPE.clone());
    if let Some(reason) = crate::perceus_rc::ref_payload_cycle_violation(init_ty.as_ref(), None) {
      return Err(make_err(init_ty.to_brief_string(), reason, init_expr.get_location()));
    }
  }

  // 5. Walk lowered expression tree for `(ref ...)`, `hint-fn`, and `assert-type`.
  if let Some((inner_str, reason, loc)) = find_cyclic_ref_in_expr(resolved, ns, scope_types) {
    return Err(make_err(inner_str, reason, loc));
  }

  Ok(())
}

fn check_hashable_collection_in_annotation(ty: &CalcitTypeAnnotation) -> Option<(&'static str, String)> {
  let mut found: Option<(&'static str, String)> = None;
  ty.walk_components(&mut |component| {
    if found.is_some() {
      return false;
    }
    match component {
      CalcitTypeAnnotation::Map(k, _) if super::super::type_checking::is_non_hashable_function_type(k.as_ref()) => {
        found = Some(("Map key", k.to_brief_string()));
        false
      }
      CalcitTypeAnnotation::Set(elem) if super::super::type_checking::is_non_hashable_function_type(elem.as_ref()) => {
        found = Some(("Set element", elem.to_brief_string()));
        false
      }
      _ => true,
    }
  });
  found
}

fn find_non_hashable_collection_in_expr(expr: &Calcit, ns: &str) -> Option<(&'static str, String, Option<NodeLocation>)> {
  match expr {
    Calcit::List(items) if !items.is_empty() => {
      if matches!(
        items.first(),
        Some(Calcit::Syntax(CalcitSyntax::Quote | CalcitSyntax::Quasiquote, _))
      ) {
        return None;
      }
      if let CalcitCallKind::TypedFnHint(sig, _) = items.call_kind() {
        let fn_ty = CalcitTypeAnnotation::Fn(sig.clone());
        if let Some((role, key_str)) = check_hashable_collection_in_annotation(&fn_ty) {
          return Some((
            role,
            key_str,
            items.first().and_then(Calcit::get_location).or_else(|| expr.get_location()),
          ));
        }
      }
      if let Some(Calcit::Syntax(CalcitSyntax::AssertType, _)) = items.first()
        && let Some(type_form) = items.get(2)
      {
        let parsed =
          resolve_namespace_type_refs_for_body(CalcitTypeAnnotation::parse_type_annotation_form_with_generics(type_form, &[]), ns);
        if let Some((role, key_str)) = check_hashable_collection_in_annotation(parsed.as_ref()) {
          return Some((role, key_str, type_form.get_location().or_else(|| expr.get_location())));
        }
      }
      for item in items.iter() {
        if let Some(hit) = find_non_hashable_collection_in_expr(item, ns) {
          return Some(hit);
        }
      }
      None
    }
    Calcit::Fn { info, .. } => {
      for arg_ty in info.arg_types.iter() {
        if let Some((role, key_str)) = check_hashable_collection_in_annotation(arg_ty.as_ref()) {
          return Some((role, key_str, expr.get_location()));
        }
      }
      if let Some((role, key_str)) = check_hashable_collection_in_annotation(info.return_type.as_ref()) {
        return Some((role, key_str, expr.get_location()));
      }
      for body_item in &info.body {
        if let Some(hit) = find_non_hashable_collection_in_expr(body_item, ns) {
          return Some(hit);
        }
      }
      None
    }
    _ => None,
  }
}

/// Statically reject function-valued (`Fn`/`AnyFn`) `Map` keys and `Set` elements
/// in definition schemas, nominal declarations, `deftype`, `hint-fn`, and `assert-type`.
pub(in super::super) fn reject_non_hashable_collection_types_in_definition(
  ns: &str,
  def: &str,
  source: &Calcit,
  resolved: &Calcit,
  call_stack: &CallStackList,
) -> Result<(), CalcitErr> {
  if is_core_or_replay_ns(ns) {
    return Ok(());
  }
  let is_macro = matches!(
    source,
    Calcit::List(items) if matches!(items.first(), Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "defmacro")
  );
  if is_macro {
    return Ok(());
  }

  let def_location = Some(NodeLocation::new(Arc::from(ns), Arc::from(def), Arc::new(vec![])));
  let make_err = |role: &'static str, key_str: String, loc: Option<NodeLocation>| {
    CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Type,
      format!(
        "function-valued type `{key_str}` cannot be used as a {role} in `{ns}/{def}` because functions do not implement structural `Eq`/`Hash`; use a hashable key (e.g. `Tag`, `String`, `Number`, or nominal `Struct`/`Enum`) instead"
      ),
      "E_FN_ARG_TYPE_MISMATCH",
      call_stack,
      loc.or_else(|| def_location.clone()),
    )
  };

  let is_deftype = matches!(
    source,
    Calcit::List(items) if matches!(items.first(), Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "deftype")
  );
  if is_deftype {
    if let Calcit::List(items) = resolved
      && matches!(items.first(), Some(Calcit::Syntax(CalcitSyntax::Quote, _)))
      && let Some(type_form) = items.get(1)
    {
      let parsed =
        resolve_namespace_type_refs_for_body(CalcitTypeAnnotation::parse_type_annotation_form_with_generics(type_form, &[]), ns);
      if let Some((role, key_str)) = check_hashable_collection_in_annotation(parsed.as_ref()) {
        return Err(make_err(role, key_str, type_form.get_location()));
      }
    }
    return Ok(());
  }

  let self_ref = CalcitTypeAnnotation::TypeRef(Arc::from(format!("{ns}/{def}")), Arc::new(vec![]));
  if let Some(struct_def) = self_ref.resolve_to_struct() {
    for field_ty in struct_def.field_types.iter() {
      if let Some((role, key_str)) = check_hashable_collection_in_annotation(field_ty.as_ref()) {
        return Err(make_err(role, key_str, None));
      }
    }
    return Ok(());
  }
  if let Some(enum_def) = self_ref.resolve_to_enum() {
    for variant in enum_def.variants() {
      for pt in variant.payload_types() {
        if let Some((role, key_str)) = check_hashable_collection_in_annotation(pt.as_ref()) {
          return Err(make_err(role, key_str, None));
        }
      }
    }
    return Ok(());
  }

  let raw_schema = program::lookup_def_schema(ns, def);
  if !crate::snapshot::schema_annotation_is_missing(&raw_schema) {
    let declared = resolve_namespace_type_refs_for_body(raw_schema, ns);
    if let Some((role, key_str)) = check_hashable_collection_in_annotation(declared.as_ref()) {
      return Err(make_err(role, key_str, None));
    }
  }

  if let Some((role, key_str, loc)) = find_non_hashable_collection_in_expr(resolved, ns) {
    return Err(make_err(role, key_str, loc));
  }

  Ok(())
}
