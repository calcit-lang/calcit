use super::*;

pub(crate) fn gen_check_warning_code(
  message: String,
  code: &'static str,
  file_ns: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) {
  let loc = NodeLocation::new(Arc::from(file_ns), Arc::from(GENERATED_DEF), Arc::from(vec![]));
  gen_check_warning_with_location_code(message, code, loc, check_warnings);
}

pub(crate) fn gen_check_warning_code_at(
  message: String,
  code: &'static str,
  file_ns: &str,
  location: Option<NodeLocation>,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) {
  if let Some(location) = location {
    gen_check_warning_with_location_code(message, code, location, check_warnings);
  } else {
    gen_check_warning_code(message, code, file_ns, check_warnings);
  }
}

pub(crate) fn gen_check_warning_code_at_with_types(
  message: String,
  code: &'static str,
  file_ns: &str,
  location: Option<NodeLocation>,
  expected: String,
  actual: String,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) {
  let location = location.unwrap_or_else(|| NodeLocation::new(Arc::from(file_ns), Arc::from(GENERATED_DEF), Arc::from(vec![])));
  check_warnings.borrow_mut().push(LocatedWarning::new_with_types(
    message,
    location,
    Some(code.to_owned()),
    expected,
    actual,
  ));
}

/// Check an explicit refer target without compiling it or changing builtin precedence.
pub(super) fn warn_on_invalid_builtin_import(
  proc: CalcitProc,
  file_ns: &str,
  location: impl FnOnce() -> NodeLocation,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) {
  let name = proc.as_ref();
  if file_ns != calcit::CORE_NS
    && let Some(target_ns) = program::lookup_def_target_in_import(file_ns, name)
    && target_ns.as_ref() != calcit::CORE_NS
    && !target_ns.starts_with('|')
    && !target_ns.starts_with('"')
    && !program::has_def_code(&target_ns, name)
    && !is_registered_proc(&format!("{target_ns}/{name}"))
  {
    gen_check_warning_with_location_code(
      format!(
        "[Error] import `{target_ns}/{name}` does not exist; bare `{name}` resolves to builtin `calcit.core/{name}` before imports. Remove the stale import or correct its target; use a qualified reference when the module implementation is intended"
      ),
      "E_STALE_IMPORT_SHADOWED_BY_CORE",
      location(),
      check_warnings,
    );
  }
}

pub(super) fn gen_check_warning_with_location_code(
  message: String,
  code: &'static str,
  location: NodeLocation,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) {
  let mut warnings = check_warnings.borrow_mut();
  warnings.push(LocatedWarning::new_with_detail(message, location, Some(code.to_string()), None));
}

pub(super) fn derive_call_expr_location(head: &Calcit) -> Option<NodeLocation> {
  let location = head.get_location()?;
  let mut parent_coord = (*location.coord).clone();
  parent_coord.pop();
  Some(NodeLocation::new(location.ns.clone(), location.def, Arc::from(parent_coord)))
}

pub(super) fn derive_list_call_expr_location(items: &CalcitList) -> Option<NodeLocation> {
  let head = items.first()?;
  if matches!(head, Calcit::Method(..)) {
    let receiver = items.get(1)?;
    let location = receiver.get_location().or_else(|| match receiver {
      Calcit::List(call) => derive_list_call_expr_location(call),
      _ => None,
    })?;
    let mut coord = (*location.coord).clone();
    coord.pop();
    return Some(NodeLocation::new(location.ns, location.def, Arc::from(coord)));
  }
  let location = head.get_location()?;
  // Reader-expanded calls share the original leaf coordinate for head and
  // operand. Unlike ordinary calls, their source expression is not a parent.
  if items.len() == 2
    && matches!(head, Calcit::Symbol { sym, .. } if sym.as_ref() == "deref")
    && items
      .get(1)
      .and_then(Calcit::get_location)
      .is_some_and(|operand| operand == location)
  {
    Some(location)
  } else {
    derive_call_expr_location(head)
  }
}

/// Check recur calls against the arity and parameter types of their lexical function.
pub(super) fn check_recur_args_in_expr(
  expr: &Calcit,
  expected_arity: usize,
  expected_types: &[Arc<CalcitTypeAnnotation>],
  scope_types: &ScopeTypes,
  file_ns: &str,
  def_name: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) {
  match expr {
    Calcit::Recur(args) => {
      // Runtime recur value (from macro expansion)
      let actual_arity = args.len();
      if actual_arity != expected_arity {
        let location = expr
          .get_location()
          .unwrap_or_else(|| NodeLocation::new(Arc::from(file_ns), Arc::from(def_name), Arc::new(vec![])));
        gen_check_warning_with_location_code(
          format!("[Error] recur expects {expected_arity} args but got {actual_arity} in {file_ns}/{def_name}"),
          "E_RECUR_ARITY",
          location,
          check_warnings,
        );
      } else {
        let source_location = find_calcit_location_matching(expr, |location| location.def.as_ref() != GENERATED_DEF);
        check_recur_arg_types(
          args,
          expected_types,
          scope_types,
          file_ns,
          def_name,
          source_location,
          check_warnings,
        );
      }
      // Also check nested expressions in recur arguments
      for arg in args {
        check_recur_args_in_expr(arg, expected_arity, expected_types, scope_types, file_ns, def_name, check_warnings);
      }
    }
    Calcit::List(xs) => {
      if xs.is_empty() {
        return;
      }
      if let Some(Calcit::Syntax(s, _)) = xs.first()
        && (s == &CalcitSyntax::Quote || s == &CalcitSyntax::Quasiquote)
      {
        // Do not inspect quoted data for recur arity.
        return;
      }
      // Check if this is a recur call: (recur arg1 arg2 ...)
      if let Some(Calcit::Proc(CalcitProc::Recur)) = xs.first() {
        // This is a recur call in preprocessed form
        let actual_arity = xs.len() - 1; // Subtract 1 for the recur proc itself
        if actual_arity != expected_arity {
          let location = expr
            .get_location()
            .unwrap_or_else(|| NodeLocation::new(Arc::from(file_ns), Arc::from(def_name), Arc::new(vec![])));
          gen_check_warning_with_location_code(
            format!("[Error] recur expects {expected_arity} args but got {actual_arity} in {file_ns}/{def_name}"),
            "E_RECUR_ARITY",
            location,
            check_warnings,
          );
        } else {
          let call_args = xs.iter().skip(1).cloned().collect::<Vec<_>>();
          let source_location = find_calcit_location_matching(expr, |location| location.def.as_ref() != GENERATED_DEF);
          check_recur_arg_types(
            &call_args,
            expected_types,
            scope_types,
            file_ns,
            def_name,
            source_location,
            check_warnings,
          );
        }
      } else if let Some(Calcit::Syntax(s, _)) = xs.first()
        && (s == &CalcitSyntax::Defn
          || s == &CalcitSyntax::Defmacro
          || s == &CalcitSyntax::DefWasmExport
          || s == &CalcitSyntax::DefWasmImport)
      {
        // This is a separate function scope. It will be checked by its own preprocess_defn call.
        return;
      }
      // Recurse into all list items
      for item in xs.iter() {
        check_recur_args_in_expr(item, expected_arity, expected_types, scope_types, file_ns, def_name, check_warnings);
      }
    }
    Calcit::Fn { info, .. } => {
      // Check recur inside nested lambda functions with their own arity
      // Get the arity of this nested function
      let nested_arity = match &*info.args {
        CalcitFnArgs::Args(args) => args.len(),
        CalcitFnArgs::MarkedArgs(args) => {
          // Count actual parameters, excluding & markers
          args.iter().filter(|a| !matches!(a, CalcitArgLabel::RestMark)).count()
        }
      };
      // Check body with nested function's arity
      for body_expr in &info.body {
        check_recur_args_in_expr(
          body_expr,
          nested_arity,
          &info.arg_types,
          scope_types,
          file_ns,
          def_name,
          check_warnings,
        );
      }
    }
    _ => {
      // For other types, we don't need to recurse into them
      // because recur can only appear in certain contexts
    }
  }
}

/// Warn about `recur` uses outside tail position of the enclosing function body.
pub(super) fn check_recur_tail_position(body: &[Calcit], file_ns: &str, def_name: &str, check_warnings: &RefCell<Vec<LocatedWarning>>) {
  for form in recur_tail::non_tail_recur_forms(body) {
    let location = form
      .get_location()
      .unwrap_or_else(|| NodeLocation::new(Arc::from(file_ns), Arc::from(def_name), Arc::new(vec![])));
    gen_check_warning_with_location_code(
      format!(
        "[Error] recur must be called directly in tail position of the function body, otherwise its value would leak as data or be dropped in {file_ns}/{def_name}\n[警告] recur 必须在函数体的尾部位置直接调用, 否则其结果会作为普通数据泄漏或被丢弃: {file_ns}/{def_name}"
      ),
      "E_RECUR_NOT_IN_TAIL",
      location,
      check_warnings,
    );
  }
}

/// Check struct field access during preprocessing
/// Validates that field names exist in struct types when type information is available
pub(super) fn check_struct_field_access(
  head: &Calcit,
  args: &CalcitList,
  scope_types: &ScopeTypes,
  file_ns: &str,
  call_stack: &CallStackList,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) {
  // `&struct:nth` embeds one concrete Struct layout in source. It is safe only
  // as compiler-generated IR: a reusable helper may later receive a different
  // nominal Struct with the same field name at another index. Keep the field
  // tag as a runtime stale-schema assertion, but reject hand-written indexed
  // access before it can escape in a published JS module.
  if let Calcit::Proc(CalcitProc::NativeStructNth) = head {
    if args.len() >= 2
      && let (Some(receiver), Some(index)) = (args.first(), args.get(1))
    {
      warn_on_raw_struct_index_access(receiver, index, args.get(2), scope_types, file_ns, call_stack, check_warnings);
    }
  }
  // Check if this is a call to &struct:get
  else if let Calcit::Proc(CalcitProc::NativeStructGet) = head {
    // &struct:get takes 2 args: (struct_value, field)
    if args.len() >= 2
      && let (Some(struct_arg), Some(field_arg)) = (args.first(), args.get(1))
    {
      check_field_in_struct(struct_arg, field_arg, scope_types, file_ns, check_warnings);
      warn_on_raw_struct_field_access(struct_arg, field_arg, scope_types, file_ns, call_stack, check_warnings);
    }
  }
  // Also check calcit.core imports that perform required struct field access.
  else if let Calcit::Import(CalcitImport { ns, def, .. }) = head {
    if ns.as_ref() == calcit::CORE_NS
      && def.as_ref() == "assoc"
      && args.len() == 3
      && let (Some(receiver), Some(field)) = (args.first(), args.get(1))
    {
      check_field_in_struct(receiver, field, scope_types, file_ns, check_warnings);
    }
    if &**ns == calcit::CORE_NS
      && (&**def == "record-get" || &**def == "&struct:get")
      && args.len() >= 2
      && let (Some(struct_arg), Some(field_arg)) = (args.first(), args.get(1))
    {
      check_field_in_struct(struct_arg, field_arg, scope_types, file_ns, check_warnings);
      warn_on_raw_struct_field_access(struct_arg, field_arg, scope_types, file_ns, call_stack, check_warnings);
    }
    if &**ns == calcit::CORE_NS
      && matches!(&**def, "get-in" | "contains-in?" | "assoc-in" | "update-in" | "dissoc-in")
      && args.len() >= 2
      && let (Some(base_arg), Some(path_arg)) = (args.first(), args.get(1))
      && let Some(base_type) = resolve_type_value(base_arg, scope_types)
    {
      let literal_path = extract_literal_list_items(path_arg);
      let known_struct_with_dynamic_path =
        literal_path.is_none() && (base_type.as_ref().resolve_to_struct().is_some() || is_anonymous_struct_type(base_type.as_ref()));
      let struct_step = find_struct_lookup_in_literal_path(base_type.as_ref(), path_arg);

      if known_struct_with_dynamic_path || struct_step.is_some() {
        let (segment_text, location_text, location) = match struct_step {
          Some((index, segment)) => (
            format!("segment {} `{}`", index + 1, segment.lisp_str()),
            "enters a Struct".to_owned(),
            segment.get_location().or_else(|| path_arg.get_location()),
          ),
          None => (
            "a dynamic path".to_owned(),
            "starts from a Struct and cannot prove that the path is empty".to_owned(),
            path_arg.get_location().or_else(|| base_arg.get_location()),
          ),
        };
        let message = format!(
          "[Error] `{def}` {location_text} at {segment_text} in {file_ns}. Collection path APIs do not traverse Struct fields. End the path before the Struct, unwrap/narrow the value, then use `(:field value)` for reads or `assoc`/`update` for declared field writes"
        );
        gen_check_warning_code_at(message, "E_STRUCT_PATH_OPERATION", file_ns, location, check_warnings);
      }
    }
  }
  // Check for Method(Access) which handles .-field syntax: (.-field struct_value)
  else if let Calcit::Method(field_name, calcit::MethodKind::Access) = head {
    // .-field takes 1 arg: the struct
    if let Some(struct_arg) = args.first() {
      // Create a tag for the field name to match the check_field_in_struct signature
      let field_tag = Calcit::Tag(cirru_edn::EdnTag::from(&**field_name));
      check_field_in_struct(struct_arg, &field_tag, scope_types, file_ns, check_warnings);
    }
  }
}

pub(super) fn reject_opaque_component_handle_construction(
  head: &Calcit,
  args: &CalcitList,
  call_stack: &CallStackList,
  location: Option<NodeLocation>,
) -> Result<(), CalcitErr> {
  let opaque_handle_kind = |value: &Calcit| -> Option<String> {
    match value {
      Calcit::Import(CalcitImport { ns, def, .. }) if ns.as_ref() == calcit::CORE_NS && def.as_ref() == "ReadableByteStream" => {
        Some("ReadableByteStream".to_owned())
      }
      Calcit::StructDef(struct_def) if struct_def.definition_ref.as_deref() == Some("calcit.core/ReadableByteStream") => {
        Some("ReadableByteStream".to_owned())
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
  } else {
    format!(
      "`{name}` is an opaque WIT resource handle and cannot be constructed as an ordinary Calcit Struct; obtain it from a `defwasm-import` constructor or function"
    )
  };
  Err(CalcitErr::use_msg_stack_location_with_code(
    CalcitErrKind::Type,
    msg,
    "E_OPAQUE_COMPONENT_HANDLE_CONSTRUCTION",
    call_stack,
    location,
  ))
}

pub(super) fn reject_opaque_js_callable_construction(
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

thread_local! {
  static PERCEUS_REF_SAFE_DEPTH: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Scoped RAII guard enabling strict `RefSafe` cycle-freedom checks on `Ref<T>`
/// during preprocessing (e.g. for `calcit wasm/wasi --perceus`).
pub struct PerceusRefSafeModeGuard(());

impl PerceusRefSafeModeGuard {
  pub fn enabled() -> Self {
    PERCEUS_REF_SAFE_DEPTH.with(|depth| depth.set(depth.get() + 1));
    Self(())
  }
}

impl Drop for PerceusRefSafeModeGuard {
  fn drop(&mut self) {
    PERCEUS_REF_SAFE_DEPTH.with(|depth| depth.set(depth.get().saturating_sub(1)));
  }
}

pub fn perceus_ref_safe_mode() -> bool {
  PERCEUS_REF_SAFE_DEPTH.with(|depth| depth.get() > 0)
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
pub(super) fn reject_cyclic_ref_types_in_definition(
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
      "E_REF_CYCLE_UNSAFE",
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
      CalcitTypeAnnotation::Map(k, _) if super::type_checking::is_non_hashable_function_type(k.as_ref()) => {
        found = Some(("Map key", k.to_brief_string()));
        false
      }
      CalcitTypeAnnotation::Set(elem) if super::type_checking::is_non_hashable_function_type(elem.as_ref()) => {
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
pub(super) fn reject_non_hashable_collection_types_in_definition(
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
      "E_NON_HASHABLE_KEY",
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

pub(super) fn reject_raw_primitive_in_strict_source(
  head: &Calcit,
  args: &CalcitList,
  scope_types: &ScopeTypes,
  file_ns: &str,
  call_stack: &CallStackList,
  location: Option<NodeLocation>,
) -> Result<(), CalcitErr> {
  if !strict_types_enabled() || !should_emit_project_source_lint(file_ns) || file_ns == calcit::CORE_NS {
    return Ok(());
  }

  let public_struct_constructor_origin = call_stack
    .0
    .iter()
    .any(|frame| matches!(frame.kind, StackKind::Macro) && frame.ns.as_ref() == calcit::CORE_NS && frame.def.as_ref() == "%{}");
  let inside_defimpl = call_stack
    .0
    .iter()
    .any(|frame| matches!(frame.kind, StackKind::Macro) && frame.ns.as_ref() == calcit::CORE_NS && frame.def.as_ref() == "defimpl");

  let violation = match head {
    Calcit::Proc(CalcitProc::NativeStruct)
      if !public_struct_constructor_origin && !raw_struct_constructor_matches_known_layout(args, scope_types) =>
    {
      Some((
        "`&%{}`",
        "use the direct Struct constructor (`Struct :field value`) so field names and declared field types are validated before lowering; persisted raw constructor IR is accepted only when it names one concrete Struct and provides every declared field exactly once",
      ))
    }
    Calcit::Proc(CalcitProc::NativeStructGet) if !inside_defimpl => Some((
      "`&struct:get`",
      "use `(:field value)` or `value.:field` on a concrete Struct so the compiler validates and lowers the access",
    )),
    Calcit::Proc(CalcitProc::NativeStructNth)
      if !inside_defimpl && !raw_struct_index_matches_known_layout(args.first(), args.get(1), args.get(2), scope_types) =>
    {
      Some((
        "`&struct:nth`",
        "use named field syntax on a concrete Struct; only indexed IR with a matching nominal layout and field tag is accepted",
      ))
    }
    Calcit::Import(CalcitImport { ns, def, .. }) if ns.as_ref() == calcit::CORE_NS && def.as_ref() == "&get-raw" && !inside_defimpl => {
      Some((
        "`&get-raw`",
        "use typed collection lookup returning Option<T>, or named Struct field syntax after narrowing the receiver",
      ))
    }
    Calcit::Import(CalcitImport { ns, def, .. })
      if ns.as_ref() == calcit::CORE_NS && def.as_ref() == "record-get" && !inside_defimpl =>
    {
      Some((
        "`record-get`",
        "use `(:field value)` or `value.:field` on a concrete Struct so the compiler validates and lowers the access",
      ))
    }
    Calcit::Symbol { sym, .. } if sym.as_ref() == "&get-raw" && !inside_defimpl => Some((
      "`&get-raw`",
      "use typed collection lookup returning Option<T>, or named Struct field syntax after narrowing the receiver",
    )),
    _ => None,
  };

  let Some((primitive, migration)) = violation else {
    return Ok(());
  };
  Err(CalcitErr::use_msg_stack_location_with_code(
    CalcitErrKind::Type,
    format!("raw primitive {primitive} is not allowed in strict project source; {migration}"),
    "E_RAW_PRIMITIVE_IN_TYPED_CODE",
    call_stack,
    location,
  ))
}

pub(super) fn raw_struct_constructor_matches_known_layout(args: &CalcitList, scope_types: &ScopeTypes) -> bool {
  let Some(definition) = args.first() else {
    return false;
  };
  let resolved_struct_def = match definition {
    Calcit::StructDef(struct_def) => Some(struct_def.as_ref().to_owned()),
    Calcit::Import(CalcitImport { ns, def, .. }) if data_definition_kind(ns, def) == Some("defstruct") => {
      CalcitTypeAnnotation::TypeRef(Arc::from(format!("{ns}/{def}")), Arc::new(vec![])).resolve_to_struct()
    }
    Calcit::Symbol { sym, info, .. }
      if !scope_types.contains_key(sym) && data_definition_kind(&info.at_ns, sym) == Some("defstruct") =>
    {
      CalcitTypeAnnotation::TypeRef(Arc::from(format!("{}/{sym}", info.at_ns)), Arc::new(vec![])).resolve_to_struct()
    }
    Calcit::Local(_) => match resolve_type_value(definition, scope_types).as_deref() {
      Some(CalcitTypeAnnotation::StructDef(struct_def)) => Some(struct_def.as_ref().to_owned()),
      _ => None,
    },
    _ => None,
  };
  let Some(struct_def) = resolved_struct_def else {
    return false;
  };
  if args.len() != 1 + struct_def.fields.len() * 2 {
    return false;
  }

  let mut provided_fields = HashSet::with_capacity(struct_def.fields.len());
  let items = args.to_vec();
  for pair in items[1..].as_chunks::<2>().0 {
    let Calcit::Tag(field) = &pair[0] else {
      return false;
    };
    if !struct_def.fields.iter().any(|declared| declared == field) || !provided_fields.insert(field.to_owned()) {
      return false;
    }
  }
  provided_fields.len() == struct_def.fields.len()
}

pub(super) fn raw_struct_index_matches_known_layout(
  receiver: Option<&Calcit>,
  index: Option<&Calcit>,
  field: Option<&Calcit>,
  scope_types: &ScopeTypes,
) -> bool {
  let (Some(receiver), Some(Calcit::Number(raw_index)), Some(Calcit::Tag(field_tag))) = (receiver, index, field) else {
    return false;
  };
  resolve_type_value(receiver, scope_types)
    .as_deref()
    .and_then(CalcitTypeAnnotation::resolve_to_struct)
    .is_some_and(|struct_def| {
      *raw_index >= 0.0
        && raw_index.fract() == 0.0
        && struct_def
          .index_of(field_tag.ref_str())
          .is_some_and(|field_index| field_index == *raw_index as usize)
    })
}

pub(super) fn warn_on_raw_struct_index_access(
  receiver: &Calcit,
  index: &Calcit,
  field: Option<&Calcit>,
  scope_types: &ScopeTypes,
  file_ns: &str,
  call_stack: &CallStackList,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) {
  if !should_emit_project_source_lint(file_ns)
    || file_ns == calcit::CORE_NS
    || call_stack
      .0
      .iter()
      .any(|frame| matches!(frame.kind, StackKind::Macro) && frame.def.as_ref() == "defimpl")
  {
    return;
  }

  // Typed `(:field value)` reads are lowered to `&struct:nth` and persisted in
  // Snapshot IR. Accept that representation when the receiver still proves the
  // exact nominal layout and the embedded index/tag pair agrees with it. Raw
  // indexed access is hazardous only when that proof is absent or stale.
  let matches_known_layout = raw_struct_index_matches_known_layout(Some(receiver), Some(index), field, scope_types);
  if matches_known_layout {
    return;
  }

  let (field_text, field_access_hint) = match field {
    Some(Calcit::Tag(field_tag)) => {
      let field_text = Calcit::Tag(field_tag.to_owned()).lisp_str();
      let access_hint = format!("({field_text} value)");
      (field_text, access_hint)
    }
    Some(value) => (value.lisp_str(), "(:field value)".to_owned()),
    None => ("<missing field tag>".to_owned(), "(:field value)".to_owned()),
  };
  let message = format!(
    "[Error] `&struct:nth` for {field_text} at index {} in {file_ns} has no matching concrete nominal Struct layout. A hard-coded index is unsafe in reusable or generic code. Use `{field_access_hint}` on a concrete typed Struct so the compiler derives the index; generic helpers must use a typed trait/accessor or keep a Map boundary. `&struct:nth` is valid only as compiler/runtime IR backed by matching type evidence",
    index.lisp_str()
  );
  gen_check_warning_code_at(
    message,
    "E_STRUCT_INDEX_RAW_ACCESS",
    file_ns,
    field
      .and_then(Calcit::get_location)
      .or_else(|| index.get_location())
      .or_else(|| receiver.get_location()),
    check_warnings,
  );
}

pub(super) fn warn_on_raw_struct_field_access(
  receiver: &Calcit,
  field: &Calcit,
  scope_types: &ScopeTypes,
  file_ns: &str,
  call_stack: &CallStackList,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) {
  if !should_emit_project_source_lint(file_ns)
    || file_ns == calcit::CORE_NS
    || call_stack
      .0
      .iter()
      .any(|frame| matches!(frame.kind, StackKind::Macro) && frame.def.as_ref() == "defimpl")
  {
    return;
  }

  let Calcit::Tag(field_tag) = field else {
    return;
  };
  let field_text = format!(":{}", field_tag.ref_str());
  let receiver_type = resolve_type_value(receiver, scope_types);
  let (code, message) = match receiver_type.as_deref().and_then(CalcitTypeAnnotation::resolve_to_struct) {
    Some(_) => (
      "E_STRUCT_RAW_ACCESS",
      format!(
        "[Error] direct `&struct:get` for field `{field_text}` in {file_ns} bypasses the typed source syntax. Use `({field_text} value)` or `value.{field_text}` so the checker exposes the declared field type and lowers the read to indexed `&struct:nth` access"
      ),
    ),
    None if matches!(receiver_type.as_deref(), Some(CalcitTypeAnnotation::TypeRef(..))) => {
      let type_text = receiver_type
        .as_deref()
        .map(CalcitTypeAnnotation::to_brief_string)
        .unwrap_or_else(|| ":unknown".to_owned());
      (
        "E_STRUCT_DYNAMIC_RAW_ACCESS",
        format!(
          "[Error] direct `&struct:get` for field `{field_text}` in {file_ns} has unresolved nominal receiver `{type_text}`. Its declaration namespace or dependency could not be recovered, so the field cannot be checked or specialized. Keep/restore a qualified schema such as `'app.schema/Type`, then use `({field_text} value)` or `value.{field_text}`; do not use `&struct:get` to hide an unresolved TypeRef"
        ),
      )
    }
    None => {
      let type_text = receiver_type
        .as_deref()
        .map(CalcitTypeAnnotation::to_brief_string)
        .unwrap_or_else(|| ":unknown".to_owned());
      (
        "E_STRUCT_DYNAMIC_RAW_ACCESS",
        format!(
          "[Error] direct `&struct:get` for field `{field_text}` in {file_ns} has receiver type `{type_text}`, so the field cannot be statically checked or specialized. Add/narrow a named Struct schema, then use `({field_text} value)` or `value.{field_text}`; reserve `&struct:get` for an intentional reusable `defimpl` or core/runtime boundary"
        ),
      )
    }
  };

  gen_check_warning_code_at(
    message,
    code,
    file_ns,
    field.get_location().or_else(|| receiver.get_location()),
    check_warnings,
  );
}

pub(super) fn struct_constructor_field_literal(field: &Calcit) -> &Calcit {
  if let Calcit::List(items) = field
    && items.len() == 2
    && matches!(items.first(), Some(Calcit::Syntax(CalcitSyntax::Quote, _)))
  {
    return &items[1];
  }
  field
}

pub(super) fn struct_constructor_field_name(field: &Calcit) -> Option<&str> {
  match struct_constructor_field_literal(field) {
    Calcit::Tag(name) => Some(name.ref_str()),
    Calcit::Str(name) | Calcit::Symbol { sym: name, .. } => Some(name),
    _ => None,
  }
}

/// Typed struct literal construction (#2652): a payload of type `T` for a
/// field declared `Option<T>` becomes `Option :some payload`. This covers
/// `%{}`, direct constructor calls and map literals rewritten to a struct;
/// assignments such as `assoc` keep exact payloads. Payloads that
/// are already Option-shaped, open (`Dynamic`), or bound to a struct generic
/// are left alone so a value is never wrapped twice.
pub(crate) fn lift_option_field_payload(
  value: &Calcit,
  field_type: &CalcitTypeAnnotation,
  struct_generics: &[Arc<str>],
  scope_types: &ScopeTypes,
  file_ns: &str,
) -> Option<Calcit> {
  if !field_type.is_option_type() || struct_generics.iter().any(|name| field_type.contains_type_var_named(name)) {
    return None;
  }
  let payload = field_type.option_payload()?;
  if matches!(payload.as_ref(), CalcitTypeAnnotation::Dynamic) {
    return None;
  }
  let actual = resolve_type_value(value, scope_types)?;
  if matches!(actual.as_ref(), CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::Nil) || actual.option_payload().is_some() {
    return None;
  }
  if type_inference::constructor_payload_is_proven(&actual, field_type)
    || !type_inference::constructor_payload_is_proven(&actual, &payload)
  {
    return None;
  }
  Some(Calcit::from(vec![
    Calcit::Proc(CalcitProc::NativeNamedEnumNew),
    core_import("Option", file_ns),
    Calcit::tag("some"),
    value.to_owned(),
  ]))
}

/// Applies [`lift_option_field_payload`] to every explicit field of a struct
/// literal (`[NativeStruct, prototype, :field value ...]`).
pub(super) fn lift_struct_literal_options(args: &CalcitList, scope_types: &ScopeTypes, file_ns: &str) -> Option<CalcitList> {
  let prototype = args.first()?;
  let value = resolve_struct_value(prototype, scope_types)?;
  let items = args.iter().skip(1).collect::<Vec<_>>();
  if !items.len().is_multiple_of(2) || items.iter().any(|item| matches!(item, Calcit::Syntax(CalcitSyntax::ArgSpread, _))) {
    return None;
  }
  let struct_type = CalcitTypeAnnotation::struct_type(value.struct_ref.clone());
  let mut lifted = false;
  let mut next = vec![prototype.to_owned()];
  for pair in items.as_chunks::<2>().0 {
    next.push(pair[0].to_owned());
    let replacement = struct_constructor_field_name(pair[0])
      .and_then(|field| value.struct_ref.fields.iter().position(|candidate| candidate.ref_str() == field))
      .and_then(|index| type_inference::resolve_struct_field_type_by_index(&struct_type, index))
      .and_then(|field_type| lift_option_field_payload(pair[1], &field_type, &value.struct_ref.generics, scope_types, file_ns));
    lifted |= replacement.is_some();
    next.push(replacement.unwrap_or_else(|| pair[1].to_owned()));
  }
  lifted.then(|| CalcitList::from(next.as_slice()))
}

/// Check resolved constructor shapes and payloads after lowering. Both public
/// spellings reach this path; spread-bearing shapes remain runtime contracts.
pub(super) fn check_struct_construction_fields(
  head: &Calcit,
  args: &CalcitList,
  scope_types: &ScopeTypes,
  (file_ns, def_name): (&str, &str),
  call_location: Option<NodeLocation>,
  call_stack: &CallStackList,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) -> Result<(), CalcitErr> {
  if !matches!(head, Calcit::Proc(CalcitProc::NativeStruct)) {
    return Ok(());
  }
  let Some(prototype) = args.first() else { return Ok(()) };
  let Some(value) = resolve_struct_value(prototype, scope_types) else {
    return Ok(());
  };
  let items = args.iter().skip(1).collect::<Vec<_>>();
  if !items.iter().any(|item| matches!(item, Calcit::Syntax(CalcitSyntax::ArgSpread, _))) {
    let mut seen = HashSet::new();
    let mut problem = if !items.len().is_multiple_of(2) {
      Some("expected field/value pairs".to_owned())
    } else {
      None
    };
    for pair in items.as_chunks::<2>().0 {
      let Some(field) = struct_constructor_field_name(pair[0]) else {
        if matches!(
          struct_constructor_field_literal(pair[0]),
          Calcit::Nil | Calcit::Bool(_) | Calcit::Number(_) | Calcit::Unit
        ) {
          problem.get_or_insert_with(|| "field key must be a Tag, String or Symbol".to_owned());
        }
        continue;
      };
      if !value.struct_ref.fields.iter().any(|candidate| candidate.ref_str() == field) {
        problem.get_or_insert_with(|| format!("unknown field `:{field}`"));
      } else if !seen.insert(field) {
        problem.get_or_insert_with(|| format!("duplicate field `:{field}`"));
      }
    }
    if items.len() / 2 != value.struct_ref.fields.len() {
      problem.get_or_insert_with(|| {
        format!(
          "expected {} fields, but received {}",
          value.struct_ref.fields.len(),
          items.len() / 2
        )
      });
    }
    if let Some(problem) = problem {
      gen_check_warning_code_at(
        format!(
          "[Error] struct `{}` construction {problem} at {file_ns}/{def_name}",
          value.struct_ref.name
        ),
        "E_FN_ARG_TYPE_MISMATCH",
        file_ns,
        call_location.clone().or_else(|| prototype.get_location()),
        check_warnings,
      );
    }
  }
  let field_types = (0..value.struct_ref.fields.len())
    .filter_map(|index| {
      type_inference::resolve_struct_field_type_by_index(&CalcitTypeAnnotation::struct_type(value.struct_ref.clone()), index)
    })
    .collect::<Vec<_>>();
  let actual_types = items
    .as_chunks::<2>()
    .0
    .iter()
    .filter_map(|pair| resolve_type_value(pair[1], scope_types))
    .collect::<Vec<_>>();
  let mut field_proof = scope_types.call_type_proof(&value.struct_ref.generics, &field_types, &actual_types);
  for pair in items.as_chunks::<2>().0 {
    let Some(field) = struct_constructor_field_name(pair[0]) else {
      continue;
    };
    let Some(index) = value.struct_ref.fields.iter().position(|candidate| candidate.ref_str() == field) else {
      continue;
    };
    let Some(expected) =
      type_inference::resolve_struct_field_type_by_index(&CalcitTypeAnnotation::struct_type(value.struct_ref.clone()), index)
    else {
      continue;
    };
    if matches!(expected.as_ref(), CalcitTypeAnnotation::Dynamic) {
      continue;
    }
    if empty_container_has_no_type_evidence(pair[1], &expected) {
      continue;
    }
    let Some(actual) = resolve_type_value(pair[1], scope_types) else {
      continue;
    };
    let generic_field = value.struct_ref.generics.iter().any(|name| expected.contains_type_var_named(name));
    let proven = if generic_field {
      field_proof.prove(&actual, &expected).is_proven()
    } else {
      type_inference::constructor_payload_is_proven(&actual, &expected)
        || type_checking::expression_is_proven_for(pair[1], &expected, scope_types, false)
    };
    let expected = if generic_field {
      field_proof.result_or_open(&expected)
    } else {
      expected
    };
    if !proven {
      let location = pair[1]
        .get_location()
        .filter(|location| location.def.as_ref() != GENERATED_DEF)
        .or_else(|| call_location.clone())
        .or_else(|| prototype.get_location());
      let field_path = format!("struct.{}.fields.{field}", value.struct_ref.name);
      // The relation has already failed. Identify a missing entry binding
      // without treating symbolic slot identity as concrete type evidence.
      if matches!(
        actual.prove_with_bindings(&expected, &mut HashMap::new()),
        TypeProof::NeedsBoundary(TypeBoundaryReason::UnresolvedTypeSlot)
      ) && let Some((path, slot)) =
        find_unbound_type_slot_schema(&expected, &field_path).or_else(|| find_unbound_type_slot_schema(&actual, &field_path))
      {
        let owner = location.as_ref().map(|location| location.def.as_ref()).unwrap_or(def_name);
        return Err(unbound_type_slot_error(file_ns, owner, &path, &slot, call_stack, location.clone()));
      }
      gen_check_warning_code_at_with_types(
        format!(
          "[Error] struct `{}` field `:{field}` expects type `{}`, but got `{}` at {file_ns}/{def_name}",
          value.struct_ref.name,
          expected.to_brief_string(),
          actual.to_brief_string(),
        ),
        "E_FN_ARG_TYPE_MISMATCH",
        file_ns,
        location,
        expected.to_brief_string(),
        actual.to_brief_string(),
        check_warnings,
      );
    }
  }
  Ok(())
}

pub(super) fn struct_update_pairs<'a>(head: &Calcit, args: &'a CalcitList) -> Option<Vec<(usize, &'a Calcit, &'a Calcit)>> {
  Some(match head {
    Calcit::Proc(CalcitProc::NativeStructAssoc) if args.len() == 3 => match (args.get(1), args.get(2)) {
      (Some(field), Some(value)) => vec![(2, field, value)],
      _ => return None,
    },
    Calcit::Proc(CalcitProc::NativeStructAssocAt) if args.len() == 4 => match (args.get(2), args.get(3)) {
      (Some(field), Some(value)) => vec![(3, field, value)],
      _ => return None,
    },
    Calcit::Proc(CalcitProc::NativeStructWith) if args.len() >= 3 && (args.len() - 1).is_multiple_of(2) => {
      let items = args.iter().skip(1).collect::<Vec<_>>();
      items
        .as_chunks::<2>()
        .0
        .iter()
        .enumerate()
        .map(|(index, pair)| (2 + index * 2, pair[0], pair[1]))
        .collect()
    }
    Calcit::Proc(CalcitProc::NativeStructWithAt) if args.len() >= 4 && (args.len() - 1).is_multiple_of(3) => {
      let items = args.iter().skip(1).collect::<Vec<_>>();
      items
        .as_chunks::<3>()
        .0
        .iter()
        .enumerate()
        .map(|(index, triple)| (3 + index * 3, triple[1], triple[2]))
        .collect()
    }
    _ => return None,
  })
}

/// Apply the shared directional proof to a concrete nominal field write.
/// A polymorphic call such as nominal `assoc` is lowered to a Struct update
/// procedure after the direct-call checks ran; prove its field value against
/// the declared field type as if the procedure had been written directly. The
/// runtime field check stays as the final safeguard. Prove the original argument
/// layout before inserting a field index, so diagnostics keep source positions.
pub(super) fn check_and_lower_specialized_struct_update(
  specialized: Calcit,
  scope_types: &ScopeTypes,
  file_ns: &str,
  call_stack: &CallStackList,
) -> Result<Calcit, CalcitErr> {
  let Calcit::List(items) = &specialized else {
    return Ok(specialized);
  };
  let Some(head) = items.first() else { return Ok(specialized) };
  if !matches!(head, Calcit::Proc(CalcitProc::NativeStructAssoc | CalcitProc::NativeStructAssocAt)) {
    return Ok(specialized);
  }
  let args = items.drop_left();
  reject_unproven_struct_update(head, &args, scope_types, file_ns, call_stack)?;
  Ok(lower_static_struct_assoc(head, &args, scope_types).map_or(specialized, Calcit::from))
}

pub(super) fn reject_unproven_struct_update(
  head: &Calcit,
  args: &CalcitList,
  scope_types: &ScopeTypes,
  file_ns: &str,
  call_stack: &CallStackList,
) -> Result<(), CalcitErr> {
  if !REQUIRE_ASSERTION_PROOF.with(Cell::get) {
    return Ok(());
  }
  let Some(pairs) = struct_update_pairs(head, args) else {
    return Ok(());
  };
  let Some(receiver) = args.first() else { return Ok(()) };
  // Unresolved name-based writes validate the actual field contract at runtime
  // and fail closed when it cannot be proved. Indexed source calls still need
  // static evidence; only lowering may carry an already proved field update.
  let runtime_checked = matches!(head, Calcit::Proc(CalcitProc::NativeStructAssoc | CalcitProc::NativeStructWith));
  for (index, field, _) in pairs {
    if runtime_checked
      && (!matches!(field, Calcit::Tag(_) | Calcit::Str(_))
        || !resolve_type_value(receiver, scope_types).is_some_and(|ty| ty.resolve_to_struct().is_some()))
    {
      continue;
    }
    let field_name = match field {
      Calcit::Tag(tag) => tag.ref_str(),
      Calcit::Str(name) => name.as_ref(),
      _ => {
        return Err(CalcitErr::use_msg_stack_location_with_code(
          CalcitErrKind::Type,
          "nominal write requires a statically resolved field before its value contract can be proved",
          "E_CALL_ARGUMENT_UNPROVEN",
          call_stack,
          field.get_location().or_else(|| receiver.get_location()),
        ));
      }
    };
    let Some(expected) = infer_struct_field_type(receiver, field_name, scope_types) else {
      return Err(CalcitErr::use_msg_stack_location_with_code(
        CalcitErrKind::Type,
        format!("nominal write cannot resolve field :{field_name} on the receiver"),
        if resolve_type_value(receiver, scope_types).is_some_and(|ty| ty.resolve_to_struct().is_some()) {
          "E_CALL_ARGUMENT_MISMATCH"
        } else {
          "E_CALL_ARGUMENT_UNPROVEN"
        },
        call_stack,
        field.get_location().or_else(|| receiver.get_location()),
      ));
    };
    let mut expected_types = vec![calcit::DYNAMIC_TYPE.clone(); args.len()];
    expected_types[index] = expected;
    let CalcitTypeAnnotation::Fn(signature) = CalcitTypeAnnotation::from_function_parts(expected_types, calcit::DYNAMIC_TYPE.clone())
    else {
      unreachable!("function parts produce a function signature")
    };
    reject_strict_unproven_generic_relation(
      head, args, &signature, scope_types, file_ns, call_stack, field.get_location().or_else(|| receiver.get_location()),
    ).map_err(|mut error| {
      error.hint = Some(format!("Nominal field :{field_name}; prove the assigned value before updating this field. A wrapper or return declaration is not a checked conversion.").into_boxed_str());
      error
    })?;
  }
  Ok(())
}

/// Validate statically known struct updates before they are rewritten to the indexed runtime procs.
/// This is the checking counterpart to preserving the receiver's nominal return type in inference.
pub(super) fn check_struct_update_fields(
  head: &Calcit,
  args: &CalcitList,
  scope_types: &ScopeTypes,
  file_ns: &str,
  def_name: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) {
  let Some(pairs) = struct_update_pairs(head, args) else { return };

  let Some(struct_arg) = args.first() else { return };
  for (_, field_arg, value_arg) in pairs {
    check_field_in_struct(struct_arg, field_arg, scope_types, file_ns, check_warnings);

    let field_name = match field_arg {
      Calcit::Tag(tag) => tag.ref_str(),
      Calcit::Str(name) => name.as_ref(),
      Calcit::Symbol { sym, .. } => sym.as_ref(),
      _ => continue,
    };
    let Some(expected_type) = infer_struct_field_type(struct_arg, field_name, scope_types) else {
      continue;
    };
    if matches!(expected_type.as_ref(), CalcitTypeAnnotation::Dynamic) {
      continue;
    }
    if let Some(actual_type) = resolve_type_value(value_arg, scope_types)
      && !actual_type.as_ref().is_compatible_with(expected_type.as_ref())
      && !type_checking::expression_is_proven_for(value_arg, &expected_type, scope_types, false)
    {
      gen_check_warning_code(
        format!(
          "[Error] struct update field `:{field_name}` expects type `{}`, but got `{}` at {file_ns}/{def_name}",
          expected_type.to_brief_string(),
          actual_type.to_brief_string(),
        ),
        "E_STRUCT_UPDATE_FIELD_TYPE",
        file_ns,
        check_warnings,
      );
    }
  }
}

/// Helper to validate a field exists in a struct type
pub(super) fn check_field_in_struct(
  struct_arg: &Calcit,
  field_arg: &Calcit,
  scope_types: &ScopeTypes,
  file_ns: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) {
  check_field_in_struct_at(struct_arg, field_arg, scope_types, file_ns, None, check_warnings);
}

/// Like `check_field_in_struct`, but a `source_location` marks the read as the
/// user's own even when both operands were generated (the field reads that
/// `let{}` expands to), and the diagnostic points at that location.
pub(super) fn check_field_in_struct_at(
  struct_arg: &Calcit,
  field_arg: &Calcit,
  scope_types: &ScopeTypes,
  file_ns: &str,
  source_location: Option<NodeLocation>,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) {
  // Macro-generated struct dispatch (for example struct pattern matching)
  // may deliberately probe variant-specific fields after its own nominal
  // guard. Source-level field diagnostics are emitted before expansion, so do
  // not report those internal probes as user mistakes.
  if source_location.is_none()
    && [struct_arg.get_location(), field_arg.get_location()]
      .into_iter()
      .flatten()
      .any(|location| location.def.as_ref() == GENERATED_DEF)
  {
    return;
  }

  // Get the type of the struct argument - reuse resolve_type_value
  let Some(type_info) = resolve_type_value(struct_arg, scope_types) else {
    return; // No type info available
  };

  // Only validate struct types
  let Some(struct_def) = type_info.as_ref().resolve_to_struct() else {
    return; // Not a struct type
  };

  // Extract field name from the argument
  let field_name = match field_arg {
    Calcit::Tag(tag) => tag.ref_str(),
    Calcit::Str(s) => s.as_ref(),
    Calcit::Symbol { sym, .. } => sym.as_ref(),
    _ => return, // Can't check dynamic field names
  };

  // Check if field exists in struct
  if struct_def.index_of(field_name).is_some() {
    return; // Field found, validation passed
  }

  // Field not found, generate warning
  let available_fields: Vec<&str> = struct_def.fields.iter().map(|f| f.ref_str()).collect();
  gen_check_warning_code_at(
    format!(
      "[Error] Field `:{field_name}` does not exist in struct `{}`. Available fields: [{}]. Struct field access is required and never returns nil/Option for a missing field; use a declared field instead",
      struct_def.name,
      available_fields
        .iter()
        .map(|field| format!(":{field}"))
        .collect::<Vec<_>>()
        .join(", ")
    ),
    "E_UNKNOWN_STRUCT_FIELD",
    file_ns,
    source_location
      .or_else(|| field_arg.get_location())
      .or_else(|| struct_arg.get_location()),
    check_warnings,
  );
}

/// Check enum construction (%::) for variant existence and payload arity
pub(crate) fn check_enum_construction(
  args: &CalcitList,
  scope_types: &ScopeTypes,
  file_ns: &str,
  def_name: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) {
  // %:: takes: (enum-proto, tag, ...payloads)
  // args here excludes the proc itself, so: (enum-proto, tag, ...payloads)
  if args.len() < 2 {
    return; // Not enough args to check
  }

  let Some(enum_arg) = args.first() else { return };

  let Some(tag_arg) = args.get(1) else { return };

  // Resolve enum prototype
  let Some(enum_proto) = resolve_enum_value(enum_arg, scope_types) else {
    return; // Can't resolve enum, skip check
  };

  // Extract tag name
  let tag_name = match tag_arg {
    Calcit::Tag(tag) => tag.ref_str(),
    Calcit::Symbol { sym, .. } => sym.as_ref(),
    _ => return, // Dynamic tag, can't check statically
  };

  // Check if variant exists
  let Some(variant) = enum_proto.find_variant_by_name(tag_name) else {
    let available_variants: Vec<&str> = enum_proto.variants().iter().map(|v| v.tag.ref_str()).collect();
    gen_check_warning_code(
      format!(
        "[Error] Enum `{}` does not have variant `:{tag_name}`. Available variants: [{}], at {file_ns}/{def_name}",
        enum_proto.name(),
        available_variants.join(", ")
      ),
      "E_ENUM_TAG_UNKNOWN",
      file_ns,
      check_warnings,
    );
    return;
  };

  // Check payload arity
  let expected_arity = variant.arity();
  let actual_arity = args.len().saturating_sub(2); // Subtract enum-proto and tag

  if expected_arity != actual_arity {
    gen_check_warning_code(
      format!(
        "[Error] Enum `{}::{}` expects {} payload(s), but got {}, at {file_ns}/{def_name}",
        enum_proto.name(),
        tag_name,
        expected_arity,
        actual_arity
      ),
      "E_ENUM_PAYLOAD_ARITY",
      file_ns,
      check_warnings,
    );
    return;
  }

  // Check payload types
  for (idx, (payload_arg, expected_type)) in args.iter().skip(2).zip(variant.payload_types().iter()).enumerate() {
    let expected_type = resolve_enum_payload_type(&enum_proto, expected_type.clone());
    if matches!(expected_type.as_ref(), CalcitTypeAnnotation::Dynamic) {
      continue; // No type constraint for this payload
    }

    if let Some(actual_type) = resolve_type_value(payload_arg, scope_types)
      && !actual_type.as_ref().is_compatible_with(expected_type.as_ref())
      && !type_checking::expression_is_proven_for(payload_arg, &expected_type, scope_types, false)
    {
      let expected_str = expected_type.as_ref().to_brief_string();
      let actual_str = actual_type.as_ref().to_brief_string();
      gen_check_warning_code(
        format!(
          "[Error] Enum `{}::{}` payload {} expects type `{expected_str}`, but got `{actual_str}`, at {file_ns}/{def_name}",
          enum_proto.name(),
          tag_name,
          idx + 1
        ),
        "E_ENUM_PAYLOAD_TYPE",
        file_ns,
        check_warnings,
      );
    }
  }
}
/// Prefer retained source over generated macro operands in call diagnostics.
pub(super) fn preferred_source_call_location(location: Option<NodeLocation>, call_stack: &CallStackList) -> Option<NodeLocation> {
  location
    .filter(|location| location.def.as_ref() != GENERATED_DEF)
    .or_else(|| find_preferred_macro_location(call_stack).filter(|location| location.def.as_ref() != GENERATED_DEF))
    .or_else(|| {
      call_stack.0.iter().find_map(|frame| {
        let source = |location: &NodeLocation| location.def.as_ref() != GENERATED_DEF && location.ns.as_ref() != calcit::CORE_NS;
        find_calcit_location_matching(&frame.code, source).or_else(|| {
          frame
            .args
            .iter()
            .find_map(|argument| find_calcit_location_matching(argument, source))
        })
      })
    })
}

/// Prove a method callback argument when compatibility leaves generic
/// callbacks uninstantiated or leaves empty-receiver generics (`Never`) unbound.
pub(super) fn method_callback_proof_matches(
  signature_generics: &[Arc<str>],
  expected_receiver: Option<&Arc<CalcitTypeAnnotation>>,
  receiver_type: &CalcitTypeAnnotation,
  expected_arg: &CalcitTypeAnnotation,
  actual_arg: &CalcitTypeAnnotation,
  bindings: &mut HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>,
  scope_types: &ScopeTypes,
) -> bool {
  let generic_callback = matches!(actual_arg, CalcitTypeAnnotation::Fn(actual) if !actual.generics.is_empty());
  let universal_expected_callback = expected_arg
    .resolve_to_nonoptional_fn()
    .is_some_and(|expected| !expected.generics.is_empty());
  let empty_receiver_callback = receiver_type.contains_never() && expected_arg.resolve_to_nonoptional_fn().is_some();
  if (!generic_callback && !universal_expected_callback && !empty_receiver_callback)
    || expected_arg.resolve_to_nonoptional_fn().is_none()
  {
    return false;
  }
  let expected = expected_arg.substitute_free_type_vars(bindings);
  let mut expected_inputs = Vec::with_capacity(2);
  let mut actual_inputs = Vec::with_capacity(2);
  if let Some(exp_recv) = expected_receiver {
    expected_inputs.push(exp_recv.clone());
    actual_inputs.push(Arc::new(receiver_type.clone()));
  }
  expected_inputs.push(expected.clone());
  actual_inputs.push(Arc::new(actual_arg.clone()));
  let mut proof = scope_types.call_type_proof(signature_generics, &expected_inputs, &actual_inputs);
  if let Some(exp_recv) = expected_receiver
    && proof.prove(receiver_type, exp_recv.as_ref()).is_mismatch()
  {
    return false;
  }
  let result = proof.prove(actual_arg, &expected);
  let matched = if generic_callback || universal_expected_callback {
    result.is_proven()
  } else {
    !result.is_mismatch()
  };
  if matched {
    for generic in signature_generics {
      if !bindings.contains_key(generic)
        && let Some(resolved) = proof.result(&CalcitTypeAnnotation::TypeVar(generic.clone()))
      {
        bindings.insert(generic.clone(), resolved);
      }
    }
  }
  matched
}

#[allow(clippy::too_many_arguments)]
pub(super) fn method_arg_matches_with_bindings(
  signature_generics: &[Arc<str>],
  expected_receiver: Option<&Arc<CalcitTypeAnnotation>>,
  receiver_type: &CalcitTypeAnnotation,
  expected_type: &CalcitTypeAnnotation,
  actual_type: &CalcitTypeAnnotation,
  bindings: &mut HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>,
  scope_types: &ScopeTypes,
) -> bool {
  let universal_expected_callback = expected_type
    .resolve_to_nonoptional_fn()
    .is_some_and(|expected| !expected.generics.is_empty());
  if universal_expected_callback {
    method_callback_proof_matches(
      signature_generics,
      expected_receiver,
      receiver_type,
      expected_type,
      actual_type,
      bindings,
      scope_types,
    )
  } else {
    actual_type.compatible_with_bindings(expected_type, bindings)
      || method_callback_proof_matches(
        signature_generics,
        expected_receiver,
        receiver_type,
        expected_type,
        actual_type,
        bindings,
        scope_types,
      )
  }
}

/// Validate method argument count and types against the receiver contract.
pub(super) fn check_struct_method_args(
  head: &Calcit,
  args: &CalcitList,
  scope_types: &ScopeTypes,
  file_ns: &str,
  def_name: &str,
  source_location: Option<NodeLocation>,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) {
  // Only check Method(Invoke) calls
  let Calcit::Method(method_name, calcit::MethodKind::Invoke(_) | calcit::MethodKind::ExternalInvoke(_)) = head else {
    return;
  };
  // Method heads carry no coordinate. Prefer the caller's retained source,
  // then fall back to the first source operand.
  let call_location = source_location.or_else(|| head.get_location()).or_else(|| {
    args
      .iter()
      .find_map(|arg| find_calcit_location_matching(arg, |location| location.def.as_ref() != GENERATED_DEF))
  });

  // Need receiver to get method info
  let Some(receiver) = args.first() else {
    return;
  };

  // Get receiver type
  let Some(type_value) = resolve_type_value(receiver, scope_types) else {
    return; // No type info, skip check
  };

  if let Some(traits) = trait_list_for_receiver(type_value.as_ref(), scope_types)
    && let Some(candidate) = selected_trait_method(&traits, method_name.as_ref())
  {
    let method_type = candidate.method_type;
    let Some(signature) = method_type.as_function() else {
      return;
    };

    type_checking::check_method_call_arg_types(
      head,
      signature,
      args,
      scope_types,
      &CallTypeCheckInfo {
        file_ns,
        def_name,
        call_location,
      },
      check_warnings,
    );
    return;
  }

  // Get impl structs for the type
  let Some(impl_values) = get_impls_from_type(&type_value) else {
    return; // No impl struct, skip check
  };

  // Get method entry from impl records
  let method_str = method_name.as_ref();
  let Some(method_entry) = find_method_entry_for_type(type_value.as_ref(), &impl_values, method_str) else {
    return; // Method not found (will be caught by validate_method_call)
  };
  check_struct_update_fields(method_entry, args, scope_types, file_ns, def_name, check_warnings);

  // Get function info from method entry
  let declared_schema = match method_entry {
    Calcit::Import(import) => Some((
      import.ns.as_ref(),
      program::lookup_def_schema(&import.ns, &import.def),
      format!("{} / {}", import.ns, import.def),
    )),
    Calcit::Fn { info, .. } if info.def_ref.is_some() => Some((
      info.def_ns.as_ref(),
      program::lookup_def_schema(&info.def_ns, &info.name),
      format!("{} / {}", info.def_ns, info.name),
    )),
    _ => None,
  };
  if let Some((schema_ns, schema, implementation_name)) = declared_schema
    && schema.contains_type_var()
    && type_value.as_ref().resolve_to_enum().is_some()
  {
    let Some(signature) = schema.as_function() else {
      return;
    };
    let Ok(method_args) = args.skip(1) else {
      return;
    };
    let expected_count = signature.arg_types.len();
    let actual_with_receiver = method_args.len() + 1;
    let trailing_options = if signature.rest_type.is_none() {
      calcit::trailing_option_arg_count(&signature.arg_types, expected_count)
    } else {
      0
    };
    let accepts_omission = trailing_options > 0 && (expected_count - trailing_options..=expected_count).contains(&actual_with_receiver);
    if expected_count != 0 && expected_count != actual_with_receiver && !accepts_omission {
      gen_check_warning_code(
        format!(
          "[Error] Method `.{method_name}` expects {expected_count} args (including receiver), got {actual_with_receiver} in call at {file_ns}/{def_name}"
        ),
        "E_METHOD_ARITY",
        file_ns,
        check_warnings,
      );
      return;
    }

    let mut bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();
    if let Some(expected_receiver) = signature.arg_types.first() {
      type_value
        .as_ref()
        .compatible_with_bindings(expected_receiver.as_ref(), &mut bindings);
    }
    for (idx, (arg, expected_type)) in method_args.iter().zip(signature.arg_types.iter().skip(1)).enumerate() {
      if matches!(**expected_type, CalcitTypeAnnotation::Dynamic) {
        continue;
      }
      if let Some(actual_type) = resolve_type_value(arg, scope_types)
        && !method_arg_matches_with_bindings(
          &signature.generics,
          signature.arg_types.first(),
          type_value.as_ref(),
          expected_type.as_ref(),
          actual_type.as_ref(),
          &mut bindings,
          scope_types,
        )
      {
        let expected_str = expected_type.substitute_free_type_vars(&bindings).to_brief_string();
        let actual_str = actual_type.as_ref().to_brief_string();
        gen_check_warning_code_at(
          format!(
            "[Error] Method `.{method_name}` arg {} expects type `{expected_str}`, but got `{actual_str}` in call at {file_ns}/{def_name} (implementation {implementation_name})",
            idx + 2,
          ),
          "E_METHOD_ARG_TYPE_MISMATCH",
          file_ns,
          call_location.clone(),
          check_warnings,
        );
      }
    }
    type_checking::check_enum_method_where_bounds(
      head,
      (schema_ns, &schema, signature),
      args,
      &bindings,
      scope_types,
      &CallTypeCheckInfo {
        file_ns,
        def_name,
        call_location,
      },
      check_warnings,
    );
    return;
  }

  let fn_info: Option<&CalcitFn> = match method_entry {
    Calcit::Fn { info, .. } => Some(info.as_ref()),
    Calcit::Proc(proc) => {
      // Inlined methods return before the lowered Proc call is preprocessed.
      check_proc_arg_types(proc, args, scope_types, file_ns, def_name, call_location, check_warnings);
      return;
    }
    _ => None,
  };

  let Some(fn_info) = fn_info else {
    if let Some(inferred_fn) = infer_type_from_expr(method_entry, scope_types).and_then(|t| t.resolve_to_nonoptional_fn()) {
      let mut adjusted = inferred_fn.as_ref().clone();
      if let Some(bindings) = method_receiver_bindings(type_value.as_ref(), &inferred_fn, Some(scope_types)) {
        // Preserve the receiver parameter so the checker still proves its bounds.
        for argument in adjusted.arg_types.iter_mut().skip(1) {
          *argument = argument.substitute_free_type_vars(&bindings);
        }
        adjusted.rest_type = adjusted.rest_type.map(|rest| rest.substitute_free_type_vars(&bindings));
      } else if let Some(receiver) = adjusted.arg_types.first_mut() {
        // Explicit impl attachment can leave nominal receiver guards to runtime.
        // Without a proof, do not specialize the rest of the signature.
        *receiver = calcit::DYNAMIC_TYPE.clone();
      }
      type_checking::check_method_call_arg_types(
        head,
        &Arc::new(adjusted),
        args,
        scope_types,
        &CallTypeCheckInfo {
          file_ns,
          def_name,
          call_location,
        },
        check_warnings,
      );
    }
    return;
  };
  let declared_method_schema = program::lookup_def_schema(&fn_info.def_ns, &fn_info.name);
  let declared_method = Some((fn_info.def_ns.as_ref(), &declared_method_schema));
  // Core methods report against the same receiver-bound contract that
  // `method_call_signature` proves, so the lowered direct call agrees.
  if let Some(signature) = type_inference::checked_method_signature(fn_info, args, scope_types) {
    type_checking::check_method_call_arg_types_with_declared(
      head,
      &signature,
      declared_method,
      args,
      scope_types,
      &CallTypeCheckInfo {
        file_ns,
        def_name,
        call_location,
      },
      check_warnings,
    );
    return;
  }

  if let Some(schema_fn) = declared_method_schema.resolve_to_fn()
    && let Some(selected_case) = checked_call_contract::select_fn_case(schema_fn.as_ref(), &fn_info.def_ns, args, scope_types)
  {
    type_checking::check_method_call_arg_types_with_declared(
      head,
      &selected_case,
      declared_method,
      args,
      scope_types,
      &CallTypeCheckInfo {
        file_ns,
        def_name,
        call_location,
      },
      check_warnings,
    );
    return;
  }

  // Method args exclude receiver (first argument in args list)
  let Ok(method_args) = args.skip(1) else {
    return;
  };

  // Check argument count
  // For method calls like `data .map f`, the receiver is already the first arg
  // So we need: actual_count + 1 (receiver) = expected_count
  let expected_count = fn_info.args.as_ref().param_len();
  let actual_count = method_args.len();
  let actual_with_receiver = actual_count + 1; // Include receiver in count

  // Check for variadic args (has RestMark)
  let has_variadic = fn_info.call_shape.has_rest()
    || matches!(fn_info.args.as_ref(), CalcitFnArgs::MarkedArgs(xs) if xs.iter().any(|label| matches!(label, CalcitArgLabel::RestMark)));

  if has_variadic || args.iter().any(|arg| matches!(arg, Calcit::Syntax(CalcitSyntax::ArgSpread, _))) {
    type_checking::check_method_call_arg_types_with_declared(
      head,
      &effective_user_call_schema(fn_info),
      declared_method,
      args,
      scope_types,
      &CallTypeCheckInfo {
        file_ns,
        def_name,
        call_location,
      },
      check_warnings,
    );
    return;
  }

  let trailing_options = fn_info
    .call_shape
    .trailing_optionals()
    .max(fn_info.args.marked_optional_count())
    .max(calcit::trailing_option_arg_count(&fn_info.arg_types, expected_count));
  let accepts_omission = trailing_options > 0 && (expected_count - trailing_options..=expected_count).contains(&actual_with_receiver);
  if expected_count != actual_with_receiver && !accepts_omission {
    gen_check_warning_code(
      format!(
        "[Error] Method `.{method_name}` expects {expected_count} args (including receiver), got {actual_with_receiver} in call at {file_ns}/{def_name}"
      ),
      "E_METHOD_ARITY",
      file_ns,
      check_warnings,
    );
    return;
  }

  // Check argument types if available
  // method_args excludes receiver, but arg_types[0] is for receiver
  // So we need to skip the first type and check remaining args
  let mut bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();
  let arg_types_without_receiver: Vec<Arc<CalcitTypeAnnotation>> = fn_info.arg_types.iter().skip(1).cloned().collect();
  if let Some(expected_receiver) = fn_info.arg_types.first() {
    type_value
      .as_ref()
      .compatible_with_bindings(expected_receiver.as_ref(), &mut bindings);
  }

  for (idx, (arg, expected_type)) in method_args.iter().zip(arg_types_without_receiver.iter()).enumerate() {
    if matches!(expected_type.as_ref(), CalcitTypeAnnotation::Dynamic) {
      continue; // No type constraint for this argument
    }

    if let Some(actual_type) = resolve_type_value(arg, scope_types) {
      let actual_type =
        type_checking::callback_tail_tuple_evidence(arg, &actual_type, expected_type, scope_types).unwrap_or(actual_type);
      // Compare types
      let method_generics = if fn_info.generics.is_empty() {
        declared_method_schema
          .resolve_to_fn()
          .map_or_else(Vec::new, |schema| schema.generics.as_ref().clone())
      } else {
        fn_info.generics.as_ref().clone()
      };
      if !method_arg_matches_with_bindings(
        &method_generics,
        fn_info.arg_types.first(),
        type_value.as_ref(),
        expected_type.as_ref(),
        actual_type.as_ref(),
        &mut bindings,
        scope_types,
      ) {
        let expected_str = expected_type.substitute_free_type_vars(&bindings).describe();
        let actual_str = actual_type.as_ref().describe();
        let migration = if method_name.as_ref() == "apply" && matches!(type_value.as_ref(), CalcitTypeAnnotation::List(_)) {
          type_checking::LIST_APPLY_MIGRATION_HINT
        } else {
          ""
        };
        gen_check_warning_code_at(
          format!(
            "[Error] Method `.{method_name}` arg {} expects type `{expected_str}`, but got `{actual_str}` in call at {file_ns}/{def_name}{migration}",
            idx + 2 // +2 because idx is 0-based and we skip receiver (arg 1)
          ),
          "E_METHOD_ARG_TYPE_MISMATCH",
          file_ns,
          call_location.clone(),
          check_warnings,
        );
      }
    }
  }
  type_checking::check_fn_where_bounds(
    head,
    fn_info,
    args,
    &bindings,
    scope_types,
    &CallTypeCheckInfo {
      file_ns,
      def_name,
      call_location,
    },
    check_warnings,
  );
}

/// Method inputs and whether they rely on a receiver-specific callback relation.
pub(super) struct MethodArgumentContext {
  pub(super) argument_types: Vec<Arc<CalcitTypeAnnotation>>,
  /// The method result with the receiver's variables filled in.
  pub(super) return_type: Arc<CalcitTypeAnnotation>,
  pub(super) receiver_specialized: bool,
  pub(super) callee_owned_generics: Vec<Arc<str>>,
}

/// Bind a method signature's receiver variables using independent receiver
/// evidence, shared by argument checking, result inference and query metadata.
pub(super) fn method_receiver_bindings(
  receiver: &CalcitTypeAnnotation,
  signature: &CalcitFnTypeAnnotation,
  scope: Option<&ScopeTypes>,
) -> Option<HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>> {
  let expected = signature.arg_types.first().or(signature.rest_type.as_ref())?;
  let mut bindings = HashMap::new();
  if receiver.prove_with_bindings(expected, &mut bindings).is_proven() {
    return Some(bindings);
  }
  let mut proof = scope?.call_type_proof(&[], &[], &[]);
  proof.prove(receiver, expected).is_proven().then_some(bindings)
}

/// Resolve method inputs before callback bodies are checked, using the actual
/// implementation rather than inferring semantics from the method's spelling.
pub(super) fn expected_method_argument_types(
  type_value: &CalcitTypeAnnotation,
  method_name: &str,
  args: &CalcitList,
  scope_types: &ScopeTypes,
) -> Option<MethodArgumentContext> {
  let mut specialized_types = None;
  let mut method_def_ns: Option<Arc<str>> = None;
  let signature = if let Some(traits) = trait_list_for_receiver(type_value, scope_types) {
    selected_trait_method(&traits, method_name).map(|candidate| candidate.method_type)?
  } else {
    let impl_values = get_impls_from_type(type_value)?;
    let method_entry = find_method_entry_for_type(type_value, &impl_values, method_name)?;
    let method_value = match method_entry {
      Calcit::Import(import) => {
        method_def_ns = Some(import.ns.clone());
        resolve_program_value_for_preprocess(&import.ns, &import.def, import.def_id)
      }
      value => Some(value.clone()),
    };
    match method_value {
      Some(Calcit::Fn { info, .. }) => {
        if method_def_ns.is_none() {
          method_def_ns = Some(info.def_ns.clone());
        }
        specialized_types = type_checking::specialize_core_callback_expected_types(&info, args, scope_types, &info.arg_types);
      }
      Some(Calcit::Proc(proc)) => {
        if method_def_ns.is_none() {
          method_def_ns = Some(Arc::from(proc.get_ns_def().0));
        }
        if let Some(signature) = proc.get_type_signature() {
          specialized_types = type_checking::specialize_proc_callback_expected_types(proc, args, scope_types, &signature.arg_types);
        }
      }
      _ => {}
    }
    match method_entry {
      // Only callback relations belong here; ordinary builtin argument proof
      // must retain its existing diagnostic and navigation path.
      Calcit::Proc(proc) if specialized_types.is_some() => {
        let (namespace, definition) = proc.get_ns_def();
        let schema = program::lookup_def_schema(namespace, definition);
        if schema.as_function().is_some() {
          schema
        } else {
          type_inference::infer_static_type_from_expr(method_entry)?
        }
      }
      Calcit::Proc(_) => return None,
      Calcit::Import(import) => program::lookup_def_schema(&import.ns, &import.def),
      Calcit::Fn { info, .. } if info.def_ref.is_some() => program::lookup_def_schema(&info.def_ns, &info.name),
      Calcit::Fn { info, .. } => Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
        open_reason: Default::default(),
        cases: Default::default(),
        guard: None,
        runtime_arity: None,
        generics: info.generics.clone(),
        where_bounds: info.where_bounds.clone(),
        arg_types: info.arg_types.clone(),
        return_type: info.return_type.clone(),
        fn_kind: SchemaKind::Fn,
        rest_type: info.rest_type.clone(),
        features: Arc::new(HashSet::new()),
      }))),
      _ => type_inference::infer_type_from_expr(method_entry, scope_types)?,
    }
  };
  let fn_annotation = signature.as_function()?;
  let mut selected_case: Option<Arc<calcit::CalcitFnTypeAnnotation>> = None;
  if specialized_types.is_none()
    && !fn_annotation.cases.is_empty()
    && let Some(def_ns) = method_def_ns.as_deref()
    && let Some(case) = super::checked_call_contract::select_fn_case(fn_annotation, def_ns, args, scope_types)
    && let Some(instantiated) = super::checked_call_contract::instantiate_fn_case_expected_types(&case, def_ns, args, scope_types)
  {
    specialized_types = Some(type_checking::carry_callback_slot_features(&fn_annotation.arg_types, instantiated));
    selected_case = Some(case);
  }
  let bindings = method_receiver_bindings(type_value, fn_annotation, Some(scope_types))?;
  if specialized_types.is_none() {
    // A receiver starts the invocation; later input evidence can still keep
    // its shared payload open. Do not freeze the first input into a concrete
    // contract before the ordinary call proof sees the remaining operands.
    let mut generics = fn_annotation.generics.as_ref().clone();
    generics.extend(bindings.keys().cloned());
    let actual_types = args.iter().map(|arg| resolve_type_value(arg, scope_types)).collect::<Vec<_>>();
    let actual_context = actual_types.iter().flatten().cloned().collect::<Vec<_>>();
    let mut expected_context = fn_annotation.arg_types.clone();
    expected_context.extend(fn_annotation.rest_type.iter().cloned());
    let mut proof = scope_types.call_type_proof(&generics, &expected_context, &actual_context);
    type_inference::prepare_generic_call_inputs(
      &mut proof,
      &generics,
      &fn_annotation.arg_types,
      fn_annotation.rest_type.as_ref(),
      args
        .iter()
        .zip(&actual_types)
        .enumerate()
        .filter_map(|(index, (argument, actual))| {
          let expected = fn_annotation.arg_types.get(index).or(fn_annotation.rest_type.as_ref())?;
          Some((argument, actual.as_deref()?, expected.as_ref()))
        }),
    );
    proof.prove(type_value, fn_annotation.arg_types.first().or(fn_annotation.rest_type.as_ref())?);
    // An unbound callback output must not erase its independently known input.
    let bindings = generics
      .iter()
      .filter_map(|name| {
        proof
          .result(&CalcitTypeAnnotation::TypeVar(name.clone()))
          .map(|value| (name.clone(), value))
      })
      .collect::<HashMap<_, _>>();
    return Some(MethodArgumentContext {
      return_type: fn_annotation
        .return_type
        .substitute_type_vars_with_where_bounds(&bindings, &fn_annotation.where_bounds),
      receiver_specialized: false,
      callee_owned_generics: fn_annotation
        .generics
        .iter()
        .filter(|name| !bindings.contains_key(*name))
        .cloned()
        .collect(),
      argument_types: fn_annotation
        .arg_types
        .iter()
        .skip(1)
        .map(|arg| arg.substitute_type_vars_with_where_bounds(&bindings, &fn_annotation.where_bounds))
        .collect(),
    });
  }
  let generics_source = selected_case.as_deref().map_or(&fn_annotation.generics, |case| &case.generics);
  let where_bounds_source = selected_case
    .as_deref()
    .map_or(&fn_annotation.where_bounds, |case| &case.where_bounds);
  let return_template = selected_case
    .as_deref()
    .map_or(&fn_annotation.return_type, |case| &case.return_type);
  Some(MethodArgumentContext {
    return_type: return_template.substitute_type_vars_with_where_bounds(&bindings, where_bounds_source),
    receiver_specialized: specialized_types.is_some(),
    callee_owned_generics: generics_source
      .iter()
      .filter(|name| !bindings.contains_key(*name))
      .cloned()
      .collect(),
    argument_types: specialized_types
      .as_deref()
      .unwrap_or(&fn_annotation.arg_types)
      .iter()
      .skip(1)
      .map(|arg| arg.substitute_type_vars_with_where_bounds(&bindings, where_bounds_source))
      .collect(),
  })
}

pub(super) fn reject_or_warn_on_dynamic_trait_call(
  head: &Calcit,
  args: &CalcitList,
  scope_types: &ScopeTypes,
  file_ns: &str,
  def_name: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
  call_stack: &CallStackList,
) -> Result<(), CalcitErr> {
  if file_ns == calcit::CORE_NS {
    return Ok(());
  }

  let Calcit::Method(method_name, calcit::MethodKind::Invoke(_) | calcit::MethodKind::ExternalInvoke(_)) = head else {
    return Ok(());
  };

  let Some(receiver) = args.first() else {
    return Ok(());
  };

  let receiver_type = resolve_type_value(receiver, scope_types);
  if receiver_type
    .as_ref()
    .is_some_and(|annotation| trait_list_for_receiver(annotation, scope_types).is_some())
  {
    return Ok(());
  }
  let Some(receiver_cause) = classify_dynamic_dispatch_receiver(receiver_type.as_deref(), current_function_has_js_ffi_feature()) else {
    return Ok(());
  };

  if strict_types_enabled()
    && should_emit_project_source_lint(file_ns)
    && let Some((receiver_requirement, helper_hint)) = dynamic_nominal_method_requirement(method_name.as_ref())
  {
    return Err(CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Type,
      format!(
        "nominal method `.{method_name}` cannot be statically specialized because its receiver source is {}; provide a statically known {receiver_requirement} schema or call {helper_hint} at an explicit open boundary",
        receiver_cause.label(),
      ),
      "E_DYNAMIC_METHOD_DISPATCH",
      call_stack,
      head.get_location().or_else(|| receiver.get_location()),
    ));
  }

  if strict_types_enabled() && should_emit_project_source_lint(file_ns) {
    return Err(CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Type,
      format!(
        "method `.{method_name}` cannot be statically specialized because its receiver source is {}; {}",
        receiver_cause.label(),
        receiver_cause.migration(),
      ),
      "E_DYNAMIC_METHOD_DISPATCH",
      call_stack,
      head.get_location().or_else(|| receiver.get_location()),
    ));
  }

  if !warn_dyn_method_enabled() {
    return Ok(());
  }

  let message = format!(
    "[Warn] method `.{method_name}` cannot be statically specialized in {file_ns}/{def_name} because its receiver source is {}; {}",
    receiver_cause.label(),
    receiver_cause.migration(),
  );

  if let Some(loc) = head.get_location().or_else(|| receiver.get_location()) {
    gen_check_warning_with_location_code(message, "P_DYNAMIC_METHOD_DISPATCH", loc, check_warnings);
  } else {
    gen_check_warning_code(message, "P_DYNAMIC_METHOD_DISPATCH", file_ns, check_warnings);
  }
  Ok(())
}

pub(super) fn validate_explicit_trait_call(
  head: &Calcit,
  args: &CalcitList,
  scope_types: &ScopeTypes,
  file_ns: &str,
  call_stack: &CallStackList,
) -> Result<(), CalcitErr> {
  if !matches!(head, Calcit::Proc(CalcitProc::NativeTraitCall)) || !strict_types_enabled() || !should_emit_project_source_lint(file_ns)
  {
    return Ok(());
  }

  let reject = |code, message: String, location| {
    CalcitErr::use_msg_stack_location_with_code(CalcitErrKind::Type, message, code, call_stack, location)
  };
  let trait_def = match args.first() {
    Some(Calcit::Trait(definition)) => definition.as_ref().to_owned(),
    Some(Calcit::Import(import)) => match resolve_program_value_for_preprocess(&import.ns, &import.def, import.def_id) {
      Some(Calcit::Trait(definition)) => definition.as_ref().to_owned(),
      _ => {
        return Err(reject(
          "E_UNPROVEN_TRAIT_CALL",
          format!(
            "&trait-call requires a resolved trait definition, not `{}/{}`",
            import.ns, import.def
          ),
          head.get_location(),
        ));
      }
    },
    Some(local @ Calcit::Local(_)) => {
      match resolve_type_value(local, scope_types).and_then(|annotation| annotation.as_trait_definition().cloned()) {
        Some(definition) => definition,
        _ => {
          return Err(reject(
            "E_UNPROVEN_TRAIT_CALL",
            "&trait-call requires a statically resolved trait definition; this local value has no nominal trait identity".to_owned(),
            local.get_location().or_else(|| head.get_location()),
          ));
        }
      }
    }
    _ => {
      return Err(reject(
        "E_UNPROVEN_TRAIT_CALL",
        "&trait-call requires a statically resolved trait definition; a dynamic trait value does not prove dispatch".to_owned(),
        head.get_location(),
      ));
    }
  };
  let method_name = match args.get(1) {
    Some(Calcit::Tag(name)) => name.ref_str(),
    Some(Calcit::Symbol { sym, .. }) => sym.as_ref(),
    Some(Calcit::Str(name)) => name.as_ref(),
    _ => {
      return Err(reject(
        "E_UNPROVEN_TRAIT_CALL",
        "&trait-call requires a static method name".to_owned(),
        head.get_location(),
      ));
    }
  };
  if !trait_def.has_method(method_name) {
    return Err(reject(
      "E_TRAIT_CALL_METHOD_MISSING",
      format!("trait {} does not define .{method_name}", trait_def.origin_label()),
      head.get_location(),
    ));
  }
  let method_type = trait_def
    .method_index(method_name)
    .and_then(|index| trait_def.method_types.get(index))
    .map(|annotation| resolve_trait_method_type(&trait_def, annotation.clone()));
  if let Some(signature) = method_type.as_deref().and_then(CalcitTypeAnnotation::as_function) {
    let method_args = args.skip(2).expect("trait and method operands were checked");
    let normalized;
    let (checked_args, checked_signature) = if method_args
      .iter()
      .any(|arg| matches!(arg, Calcit::Syntax(CalcitSyntax::ArgSpread, _)))
    {
      normalized = expanded_call_contract(signature, &method_args).map_err(|operand| {
        reject(
          "E_CALL_ARGUMENT_UNPROVEN",
          format!("&trait-call {} .{method_name} cannot prove its spread against the selected method contract; expose the fixed arguments and a checked rest List", trait_def.origin_label()),
          operand.and_then(Calcit::get_location).or_else(|| head.get_location()),
        )
      })?;
      (&normalized.0, &normalized.1)
    } else {
      (&method_args, signature)
    };
    let actual_count = checked_args.len();
    let arity = checked_signature.call_arity();
    if actual_count < arity.min || arity.max.is_some_and(|maximum| actual_count > maximum) {
      return Err(reject(
        "E_TRAIT_CALL_ARITY",
        format!(
          "&trait-call {} .{method_name} expects {}..{} argument(s) including receiver, got {actual_count}",
          trait_def.origin_label(),
          arity.min,
          arity.max.map_or_else(|| "unbounded".to_owned(), |max| max.to_string())
        ),
        head.get_location(),
      ));
    }
    reject_strict_unproven_generic_relation(head, &method_args, signature, scope_types, file_ns, call_stack, head.get_location())?;
  }
  let receiver = args.get(2).ok_or_else(|| {
    reject(
      "E_TRAIT_CALL_ARITY",
      "&trait-call requires a receiver after its trait and method".to_owned(),
      head.get_location(),
    )
  })?;
  let receiver_type = resolve_type_value(receiver, scope_types).ok_or_else(|| {
    reject(
      "E_UNPROVEN_TRAIT_CALL",
      format!(
        "&trait-call {} .{method_name} has no proven receiver type; declare its schema or narrow the value",
        trait_def.origin_label()
      ),
      receiver.get_location().or_else(|| head.get_location()),
    )
  })?;
  let receiver_traits = trait_list_for_receiver(receiver_type.as_ref(), scope_types);
  if let Some(cause) = classify_dynamic_dispatch_receiver(Some(receiver_type.as_ref()), current_function_has_js_ffi_feature())
    && (!matches!(cause, DynamicDispatchReceiverCause::UnboundGeneric(_))
      || !(receiver_traits.is_some()
        || scope_types.proves_trait_bound(&receiver_type, &CalcitTypeAnnotation::Trait(Arc::new(trait_def.clone())))
        || trait_def.get_default(method_name).is_some()))
  {
    return Err(reject(
      "E_UNPROVEN_TRAIT_CALL",
      format!(
        "&trait-call {} .{method_name} cannot use {}; {}",
        trait_def.origin_label(),
        cause.label(),
        cause.migration()
      ),
      receiver.get_location().or_else(|| head.get_location()),
    ));
  }

  if receiver_traits.is_none()
    && let Some(union_def) = receiver_type.resolve_to_union()
  {
    if trait_def.get_default(method_name).is_some() || receiver_type.satisfies_trait_bound(&trait_def) {
      return Ok(());
    }
    let missing_members = union_def
      .checked_members()
      .ok()
      .map(|members| {
        members
          .iter()
          .filter(|member| !member.annotation.satisfies_trait_bound(&trait_def))
          .map(|member| member.annotation.describe())
          .collect::<Vec<_>>()
      })
      .unwrap_or_default();
    let detail = if missing_members.is_empty() {
      String::new()
    } else {
      format!(". Union members without impl: {}", missing_members.join(", "))
    };
    return Err(reject(
      "E_TRAIT_CALL_IMPL_MISSING",
      format!(
        "&trait-call {} .{method_name} has no implementation for receiver `{}`{detail}",
        trait_def.origin_label(),
        receiver_type.describe()
      ),
      receiver.get_location().or_else(|| head.get_location()),
    ));
  }

  let (matching_count, has_complete_trait_set, available_traits) = if let Some(traits) = receiver_traits {
    let reachable = reachable_dispatch_traits(&traits).unwrap_or(traits);
    let count = reachable
      .iter()
      .filter(|candidate| CalcitTypeAnnotation::trait_references_match(candidate, &trait_def))
      .count();
    let mut available = Vec::new();
    for candidate in &reachable {
      let label = candidate.origin_label();
      if !available.contains(&label) {
        available.push(label);
      }
    }
    (count, true, available)
  } else {
    let impls = get_impls_from_type(receiver_type.as_ref());
    let count = impls
      .as_deref()
      .unwrap_or_default()
      .iter()
      .filter(|candidate| {
        candidate
          .origin
          .as_deref()
          .is_some_and(|origin| CalcitTypeAnnotation::trait_references_match(origin, &trait_def))
      })
      .count();
    let mut available = Vec::new();
    if let Some(impls) = &impls {
      for candidate in impls {
        if let Some(origin) = &candidate.origin {
          let label = origin.origin_label();
          if !available.contains(&label) {
            available.push(label);
          }
        }
      }
    }
    let receiver_load_failed = if let CalcitTypeAnnotation::TypeRef(name, _) = receiver_type.as_ref()
      && let Some((ns, def)) = name.trim_start_matches('\'').trim_start_matches(':').rsplit_once('/')
    {
      runner::evaluate_symbol_from_program(def, ns, None, &CallStackList::default()).is_err()
    } else {
      false
    };
    let complete = !receiver_load_failed
      && (core_impl_list_symbol_from_type_annotation(receiver_type.as_ref()).is_some()
        || (impls.is_some() && type_inference::expr_has_complete_impls(receiver, receiver_type.as_ref(), scope_types)));
    (count, complete, available)
  };
  match matching_count {
    1 => Ok(()),
    0 if trait_def.get_default(method_name).is_some() => Ok(()),
    0 if has_complete_trait_set => {
      let available_summary = if available_traits.is_empty() {
        "none".to_owned()
      } else {
        available_traits.join(", ")
      };
      Err(reject(
        "E_TRAIT_CALL_IMPL_MISSING",
        format!(
          "&trait-call {} .{method_name} has no implementation for receiver `{}`. Implemented traits: {available_summary}",
          trait_def.origin_label(),
          receiver_type.describe()
        ),
        receiver.get_location().or_else(|| head.get_location()),
      ))
    }
    0 => Ok(()),
    _ => Err(reject(
      "E_DUPLICATE_TRAIT_IMPL",
      format!(
        "&trait-call {} .{method_name} has multiple implementations for receiver `{}`",
        trait_def.origin_label(),
        receiver_type.describe()
      ),
      receiver.get_location().or_else(|| head.get_location()),
    )),
  }
}
