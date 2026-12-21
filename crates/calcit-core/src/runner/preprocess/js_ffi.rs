//! Capability and boundary validation for JavaScript host operations.
//!
//! This module owns the `:js-ffi` feature gate, host-target validation,
//! external-object trait field checks, and the nullable/untyped access
//! diagnostics. It reads shared preprocess state (current function features and
//! program FFI metadata) through `super` but does not change language semantics.

use super::*;

/// Keep host capability checking distinct from both data decoding and unchecked casts.
pub(super) fn preprocess_js_cast(
  syntax: CalcitSyntax,
  head_ns: &str,
  args: &CalcitList,
  ctx: &mut PreprocessContext,
) -> Result<Calcit, CalcitErr> {
  let syntax_name = syntax.as_ref();
  let location = args.first().and_then(Calcit::get_location);
  let fail =
    |kind, code: &str, message| CalcitErr::use_msg_stack_location_with_code(kind, message, code, ctx.call_stack, location.clone());
  if args.len() != 2 {
    return Err(fail(
      CalcitErrKind::Arity,
      "E_JS_FFI_CONTRACT",
      format!("{syntax_name} expects a value and an external-object trait or closed Fn signature"),
    ));
  }
  let def_name = super::current_compiling_def_name(ctx.file_ns);
  super::static_core::check_js_ffi_operation(
    &format!("`{syntax_name}`"),
    ctx.file_ns,
    &def_name,
    location.clone(),
    ctx.call_stack,
  )?;
  validate_js_backend_target(
    &format!("`{syntax_name}`"),
    location.clone(),
    ctx.file_ns,
    &def_name,
    ctx.call_stack,
  )?;
  if !current_function_has_js_ffi_feature() {
    return Err(CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Type,
      format!("{syntax_name} requires a lexical :js-ffi feature on the adapter function"),
      "E_JS_FFI_FEATURE_REQUIRED",
      ctx.call_stack,
      location,
    ));
  }
  let target = resolve_program_trait_refs_for_body(resolve_namespace_type_refs_for_body(
    CalcitTypeAnnotation::parse_type_annotation_form_with_generics(&desugar_decoder_type_form(syntax_name, args, ctx)?, &[]),
    ctx.file_ns,
  ));
  let lowered_target = match target.as_ref() {
    CalcitTypeAnnotation::TraitSet(traits) if traits.len() == 1 => {
      validate_external_object_trait_target(&traits[0], syntax_name, &location, ctx)?;
      target.to_calcit()
    }
    CalcitTypeAnnotation::Fn(fn_sig) => {
      validate_js_cast_fn_signature(fn_sig, syntax_name, &location, ctx, 0)?;
      let qualified = qualify_js_cast_fn_for_source(&target);
      CalcitTypeAnnotation::edn_type_to_calcit(&qualified.to_type_edn())
    }
    _ => {
      return Err(fail(
        CalcitErrKind::Type,
        "E_JS_FFI_CONTRACT",
        format!("{syntax_name} target must be a declared external-object trait or closed Fn signature"),
      ));
    }
  };
  let value = preprocess_expr(
    args.first().expect("checked arity"),
    ctx.scope_defs,
    ctx.scope_types,
    ctx.file_ns,
    ctx.check_warnings,
    ctx.call_stack,
  )?;
  Ok(Calcit::from(vec![
    Calcit::Syntax(syntax, Arc::from(head_ns)),
    value,
    lowered_target,
  ]))
}

fn validate_external_object_trait_target(
  trait_def: &Arc<CalcitTrait>,
  syntax_name: &str,
  location: &Option<NodeLocation>,
  ctx: &PreprocessContext,
) -> Result<(), CalcitErr> {
  let fail =
    |kind, code: &str, message| CalcitErr::use_msg_stack_location_with_code(kind, message, code, ctx.call_stack, location.clone());
  trait_def
    .validate_reachable_method_schemas()
    .map_err(|message| fail(CalcitErrKind::Type, "E_JS_FFI_CONTRACT", message))?;
  for required in trait_def
    .normalized_reachable_traits()
    .map_err(|message| fail(CalcitErrKind::Type, "E_JS_FFI_CONTRACT", message))?
  {
    if !trait_is_external_object(required.as_ref()) {
      return Err(fail(
        CalcitErrKind::Type,
        "E_JS_FFI_CONTRACT",
        format!("{syntax_name} target {} is not an external-object trait", required.origin_label()),
      ));
    }
    if let Some((ns, def)) = required.definition_ref.as_deref().and_then(|path| path.rsplit_once('/'))
      && let Some(ffi) = program::lookup_def_ffi(ns, def)
      && let Some(target) = ffi_metadata_target(&ffi)
    {
      validate_js_ffi_target(target, syntax_name, location.clone(), ctx.file_ns, def, ctx.call_stack)?;
    }
  }
  Ok(())
}

fn is_core_js_ffi_opaque_type(ty: &CalcitTypeAnnotation) -> bool {
  let is_opaque_def = |def_ref: Option<&str>| matches!(def_ref, Some("calcit.core/JsCallable" | "calcit.core/JsValue"));
  match ty {
    CalcitTypeAnnotation::Struct(s, args) if args.is_empty() => is_opaque_def(s.definition_ref.as_deref()),
    CalcitTypeAnnotation::TypeRef(name, args) if args.is_empty() => {
      let trimmed = name.trim_start_matches('\'');
      matches!(trimmed, "calcit.core/JsCallable" | "calcit.core/JsValue")
        || ty.resolve_to_struct().is_some_and(|s| is_opaque_def(s.definition_ref.as_deref()))
    }
    _ => false,
  }
}

/// Maximum nesting of `Fn` signatures (including alias expansion) accepted by `js-cast`.
const JS_CAST_FN_MAX_DEPTH: usize = 16;

fn validate_js_cast_fn_abi_type(
  ty: &CalcitTypeAnnotation,
  syntax_name: &str,
  role: &str,
  location: &Option<NodeLocation>,
  ctx: &PreprocessContext,
  depth: usize,
) -> Result<(), CalcitErr> {
  if is_core_js_ffi_opaque_type(ty) {
    return Ok(());
  }
  let expanded = CalcitTypeAnnotation::expand_schema_alias(&Arc::new(ty.clone()));
  if is_core_js_ffi_opaque_type(expanded.as_ref()) {
    return Ok(());
  }
  match expanded.as_ref() {
    CalcitTypeAnnotation::Bool
    | CalcitTypeAnnotation::Number
    | CalcitTypeAnnotation::String
    | CalcitTypeAnnotation::Unit
    | CalcitTypeAnnotation::JsObject => Ok(()),
    CalcitTypeAnnotation::Nullable(inner) | CalcitTypeAnnotation::JsPromise(inner) => {
      validate_js_cast_fn_abi_type(inner, syntax_name, role, location, ctx, depth)
    }
    CalcitTypeAnnotation::TraitSet(traits) if traits.len() == 1 => {
      validate_external_object_trait_target(&traits[0], syntax_name, location, ctx)
    }
    CalcitTypeAnnotation::TypeRef(..) => {
      if let Some((trait_def, _)) = expanded.resolve_to_external_object_trait_with_ref() {
        validate_external_object_trait_target(&trait_def, syntax_name, location, ctx)
      } else if let Some(union_def) = expanded.resolve_to_union().filter(|u| u.is_external_union()) {
        if role == "return" {
          return Err(CalcitErr::use_msg_stack_location_with_code(
            CalcitErrKind::Type,
            format!(
              "{syntax_name} `Fn` target return cannot use `defexternal-union` `{}`; `defexternal-union` is input/passthrough-only",
              ty.to_brief_string()
            ),
            "E_JS_FFI_CONTRACT",
            ctx.call_stack,
            location.clone(),
          ));
        }
        union_def.checked_members().map_err(|message| {
          CalcitErr::use_msg_stack_location_with_code(
            CalcitErrKind::Type,
            message,
            "E_JS_FFI_CONTRACT",
            ctx.call_stack,
            location.clone(),
          )
        })?;
        if let Some(target) = union_def.effective_external_target() {
          validate_js_ffi_target(
            target,
            syntax_name,
            location.clone(),
            ctx.file_ns,
            union_def.name.ref_str(),
            ctx.call_stack,
          )?;
        }
        Ok(())
      } else {
        Err(CalcitErr::use_msg_stack_location_with_code(
          CalcitErrKind::Type,
          format!(
            "{syntax_name} `Fn` target {role} has unsupported ABI type `{}`; expected closed JS FFI ABI types (`Bool`, `Number`, `String`, `Unit`, `JsObject`, `JsNullish`, `JsPromise`, `JsValue`, `JsCallable`, `defexternal`, `defexternal-union` in parameter position, or closed JS-ABI `Fn`)",
            ty.to_brief_string()
          ),
          "E_JS_FFI_CONTRACT",
          ctx.call_stack,
          location.clone(),
        ))
      }
    }
    CalcitTypeAnnotation::Fn(inner_sig) => validate_js_cast_fn_signature(inner_sig, syntax_name, location, ctx, depth + 1),
    _ => Err(CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Type,
      format!(
        "{syntax_name} `Fn` target {role} has unsupported ABI type `{}`; expected closed JS FFI ABI types (`Bool`, `Number`, `String`, `Unit`, `JsObject`, `JsNullish`, `JsValue`, `JsCallable`, `defexternal`, or closed JS-ABI `Fn`)",
        ty.to_brief_string()
      ),
      "E_JS_FFI_CONTRACT",
      ctx.call_stack,
      location.clone(),
    )),
  }
}

fn validate_js_cast_fn_signature(
  fn_sig: &CalcitFnTypeAnnotation,
  syntax_name: &str,
  location: &Option<NodeLocation>,
  ctx: &PreprocessContext,
  depth: usize,
) -> Result<(), CalcitErr> {
  let fail = |message| {
    CalcitErr::use_msg_stack_location_with_code(CalcitErrKind::Type, message, "E_JS_FFI_CONTRACT", ctx.call_stack, location.clone())
  };
  if depth > JS_CAST_FN_MAX_DEPTH {
    return Err(fail(format!(
      "{syntax_name} `Fn` target nests deeper than {JS_CAST_FN_MAX_DEPTH} levels; self-referencing `Fn` aliases are not a closed JS FFI signature"
    )));
  }
  if matches!(fn_sig.fn_kind, SchemaKind::Macro) {
    return Err(fail(format!("{syntax_name} `Fn` target cannot be a macro schema")));
  }
  if !fn_sig.generics.is_empty() {
    return Err(fail(format!("{syntax_name} `Fn` target does not support generic signatures")));
  }
  if fn_sig.rest_type.is_some() {
    return Err(fail(format!(
      "{syntax_name} `Fn` target does not support variadic `:rest` signatures"
    )));
  }
  if !fn_sig.cases.is_empty() {
    return Err(fail(format!(
      "{syntax_name} `Fn` target does not support overloaded `:cases` signatures"
    )));
  }
  for (idx, arg) in fn_sig.arg_types.iter().enumerate() {
    validate_js_cast_fn_abi_type(arg, syntax_name, &format!("argument {}", idx + 1), location, ctx, depth)?;
  }
  validate_js_cast_fn_abi_type(&fn_sig.return_type, syntax_name, "return", location, ctx, depth)
}

fn qualify_js_cast_fn_for_source(ty: &Arc<CalcitTypeAnnotation>) -> Arc<CalcitTypeAnnotation> {
  let mapped = qualify_js_cast_fn_for_source;
  let rewritten = match ty.as_ref() {
    CalcitTypeAnnotation::Struct(definition, args) => match &definition.definition_ref {
      Some(owner) => CalcitTypeAnnotation::TypeRef(owner.clone(), Arc::new(args.iter().map(mapped).collect::<Vec<_>>())),
      None => CalcitTypeAnnotation::Struct(definition.clone(), Arc::new(args.iter().map(mapped).collect::<Vec<_>>())),
    },
    CalcitTypeAnnotation::Enum(definition, args) => match definition.definition_ref() {
      Some(owner) => CalcitTypeAnnotation::TypeRef(owner.clone(), Arc::new(args.iter().map(mapped).collect::<Vec<_>>())),
      None => CalcitTypeAnnotation::Enum(definition.clone(), Arc::new(args.iter().map(mapped).collect::<Vec<_>>())),
    },
    CalcitTypeAnnotation::TraitSet(traits) if traits.len() == 1 => match &traits[0].definition_ref {
      Some(owner) => CalcitTypeAnnotation::TypeRef(owner.clone(), Arc::new(vec![])),
      None => CalcitTypeAnnotation::TraitSet(traits.clone()),
    },
    CalcitTypeAnnotation::TypeRef(name, args) => {
      CalcitTypeAnnotation::TypeRef(name.clone(), Arc::new(args.iter().map(mapped).collect::<Vec<_>>()))
    }
    CalcitTypeAnnotation::Nullable(inner) => CalcitTypeAnnotation::Nullable(mapped(inner)),
    CalcitTypeAnnotation::JsPromise(inner) => CalcitTypeAnnotation::JsPromise(mapped(inner)),
    CalcitTypeAnnotation::Fn(signature) => {
      let mut signature = signature.as_ref().clone();
      signature.arg_types = signature.arg_types.iter().map(mapped).collect();
      // A `Unit` alias must reach codegen as literal `Unit`, which selects the wrapper
      // that normalizes the host return value.
      signature.return_type = if matches!(
        CalcitTypeAnnotation::expand_schema_alias(&signature.return_type).as_ref(),
        CalcitTypeAnnotation::Unit
      ) {
        Arc::new(CalcitTypeAnnotation::Unit)
      } else {
        mapped(&signature.return_type)
      };
      signature.guard = signature.guard.as_ref().map(mapped);
      signature.rest_type = signature.rest_type.as_ref().map(mapped);
      CalcitTypeAnnotation::Fn(Arc::new(signature))
    }
    _ => return ty.clone(),
  };
  Arc::new(rewritten)
}

/// Checked JavaScript exception boundary `(try-js body) -> Result<T, String>`.
pub(super) fn preprocess_try_js(
  syntax: CalcitSyntax,
  head_ns: &str,
  args: &CalcitList,
  ctx: &mut PreprocessContext,
) -> Result<Calcit, CalcitErr> {
  let syntax_name = syntax.as_ref();
  let location = args.first().and_then(Calcit::get_location);
  let fail =
    |kind, code: &str, message| CalcitErr::use_msg_stack_location_with_code(kind, message, code, ctx.call_stack, location.clone());
  if args.len() != 1 {
    return Err(fail(
      CalcitErrKind::Arity,
      "E_ARITY",
      format!("{syntax_name} expects exactly 1 body expression"),
    ));
  }
  let def_name = super::current_compiling_def_name(ctx.file_ns);
  super::static_core::check_js_ffi_operation(
    &format!("`{syntax_name}`"),
    ctx.file_ns,
    &def_name,
    location.clone(),
    ctx.call_stack,
  )?;
  validate_js_backend_target(
    &format!("`{syntax_name}`"),
    location.clone(),
    ctx.file_ns,
    &def_name,
    ctx.call_stack,
  )?;
  if !current_function_has_js_ffi_feature() {
    return Err(CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Type,
      format!("{syntax_name} requires a lexical :js-ffi feature on the adapter function"),
      "E_JS_FFI_FEATURE_REQUIRED",
      ctx.call_stack,
      location,
    ));
  }
  let body = preprocess_expr(
    args.first().expect("checked arity"),
    ctx.scope_defs,
    ctx.scope_types,
    ctx.file_ns,
    ctx.check_warnings,
    ctx.call_stack,
  )?;
  Ok(Calcit::from(vec![Calcit::Syntax(syntax, Arc::from(head_ns)), body]))
}

/// Compile-time typed JavaScript dictionary encoding `(to-js-dict value) -> JsObject`.
pub(super) fn preprocess_to_js_dict(
  syntax: CalcitSyntax,
  head_ns: &str,
  args: &CalcitList,
  ctx: &mut PreprocessContext,
) -> Result<Calcit, CalcitErr> {
  let syntax_name = syntax.as_ref();
  let location = args.first().and_then(Calcit::get_location);
  let fail =
    |kind, code: &str, message| CalcitErr::use_msg_stack_location_with_code(kind, message, code, ctx.call_stack, location.clone());
  if args.len() != 1 {
    return Err(fail(
      CalcitErrKind::Arity,
      "E_ARITY",
      format!("{syntax_name} expects exactly 1 closed nominal defstruct value"),
    ));
  }
  let def_name = super::current_compiling_def_name(ctx.file_ns);
  super::static_core::check_js_ffi_operation(
    &format!("`{syntax_name}`"),
    ctx.file_ns,
    &def_name,
    location.clone(),
    ctx.call_stack,
  )?;
  validate_js_backend_target(
    &format!("`{syntax_name}`"),
    location.clone(),
    ctx.file_ns,
    &def_name,
    ctx.call_stack,
  )?;
  if !current_function_has_js_ffi_feature() {
    return Err(CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Type,
      format!("{syntax_name} requires a lexical :js-ffi feature on the adapter function"),
      "E_JS_FFI_FEATURE_REQUIRED",
      ctx.call_stack,
      location,
    ));
  }
  let value = preprocess_expr(
    args.first().expect("checked arity"),
    ctx.scope_defs,
    ctx.scope_types,
    ctx.file_ns,
    ctx.check_warnings,
    ctx.call_stack,
  )?;
  let Some(value_ty) = resolve_type_value(&value, ctx.scope_types) else {
    return Err(fail(
      CalcitErrKind::Type,
      "E_JS_FFI_CONTRACT",
      format!("{syntax_name} expects a statically typed closed nominal defstruct value, but the argument type could not be determined"),
    ));
  };
  let resolved_ty = resolve_program_trait_refs_for_body(resolve_namespace_type_refs_for_body(value_ty, ctx.file_ns));
  if let Err(err) = crate::calcit::js_dict_plan::JsDictEncodePlan::build(resolved_ty.as_ref(), ctx.file_ns) {
    return Err(fail(CalcitErrKind::Type, "E_JS_FFI_CONTRACT", err.message));
  }
  Ok(Calcit::from(vec![Calcit::Syntax(syntax, Arc::from(head_ns)), value]))
}

/// Capability validation for operations that lower directly to JavaScript.
///
/// This deliberately runs after ordinary resolution and does not alter type
/// annotations, trait lookup, or generic bindings. A function's `:features`
/// declares what its implementation body may do; callers do not inherit it.
pub(super) fn require_js_ffi_feature(
  operation: &str,
  location: Option<NodeLocation>,
  file_ns: &str,
  def_name: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
  call_stack: &CallStackList,
) -> Result<(), CalcitErr> {
  // Core runtime initialization uses internal lowering forms that are not
  // project-level FFI boundaries and do not carry public function schemas.
  if file_ns == calcit::CORE_NS {
    return Ok(());
  }
  validate_js_ffi_definition_target(operation, location.clone(), file_ns, def_name, call_stack)?;
  let policy = program::active_feature_policy("js-ffi");
  if matches!(policy, crate::snapshot::FeaturePolicy::Allow) {
    return Ok(());
  }

  let has_ffi = session::with_session(|s| {
    s.lexical
      .current_fn_features
      .borrow()
      .as_ref()
      .is_some_and(|features| features.contains(&EdnTag::new("js-ffi")))
  }) || program::lookup_def_schema(file_ns, def_name)
    .as_ref()
    .as_function()
    .is_some_and(|fn_annot| fn_annot.features.contains(&EdnTag::new("js-ffi")));

  if has_ffi {
    return Ok(());
  }

  let message = format!(
    "[Error] {operation} used in {file_ns}/{def_name} without `:js-ffi` feature in schema — isolate host operations in a binding function with `:features $ #{{}} :js-ffi`; read `calcit docs read js-interop.md --full` for the adapter and capability policy"
  );
  if matches!(policy, crate::snapshot::FeaturePolicy::Error) {
    return Err(CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Type,
      message,
      "E_JS_FFI_FEATURE_REQUIRED",
      call_stack,
      location,
    ));
  }
  if let Some(location) = location {
    gen_check_warning_with_location_code(message, "E_JS_FFI_FEATURE_REQUIRED", location, check_warnings);
  } else {
    gen_check_warning_code(message, "E_JS_FFI_FEATURE_REQUIRED", file_ns, check_warnings);
  }
  Ok(())
}

pub(super) fn ffi_metadata_target(ffi: &cirru_edn::Edn) -> Option<crate::snapshot::SnapshotTarget> {
  crate::snapshot::parse_ffi_target(ffi).ok().flatten()
}

pub(super) fn ffi_metadata_value<'a>(ffi: &'a cirru_edn::Edn, key: &str) -> Option<&'a cirru_edn::Edn> {
  crate::snapshot::ffi_metadata_value(ffi, key)
}

pub(super) fn validate_js_ffi_target(
  expected: crate::snapshot::SnapshotTarget,
  operation: &str,
  location: Option<NodeLocation>,
  file_ns: &str,
  def_name: &str,
  call_stack: &CallStackList,
) -> Result<(), CalcitErr> {
  let Some(active) = program::active_entry_target() else {
    return Ok(());
  };
  if active == expected {
    return Ok(());
  }
  let message = format!(
    "[Error] {operation} requires `{}` target, but the selected entry targets `{}` in {file_ns}/{def_name}; read `calcit docs read js-interop.md --full` for target-specific bindings",
    expected.as_str(),
    active.as_str()
  );
  Err(CalcitErr::use_msg_stack_location_with_code(
    CalcitErrKind::Type,
    message,
    "E_TARGET_MISMATCH",
    call_stack,
    location,
  ))
}

pub(super) fn validate_js_ffi_definition_target(
  operation: &str,
  location: Option<NodeLocation>,
  file_ns: &str,
  def_name: &str,
  call_stack: &CallStackList,
) -> Result<(), CalcitErr> {
  let Some(ffi) = program::lookup_def_ffi(file_ns, def_name) else {
    return Ok(());
  };
  let Some(expected) = ffi_metadata_target(&ffi) else {
    return Ok(());
  };
  validate_js_ffi_target(expected, operation, location, file_ns, def_name, call_stack)
}

fn is_core_js_string_type(ty: &CalcitTypeAnnotation) -> bool {
  if let Some(struct_def) = ty.resolve_to_struct() {
    return struct_def.name.ref_str() == "JsString"
      && struct_def
        .impls
        .iter()
        .any(|imp| imp.origin.as_ref().and_then(|trait_def| trait_def.definition_ref.as_deref()) == Some("calcit.core/JsStringOps"));
  }
  matches!(
    ty,
    CalcitTypeAnnotation::TraitSet(traits)
      if traits.len() == 1 && traits[0].definition_ref.as_deref() == Some("calcit.core/JsStringOps")
  )
}

fn is_js_string_boundary_head(head: &Calcit) -> bool {
  match head {
    Calcit::Import(CalcitImport { ns, def, .. }) if ns.as_ref() == calcit::CORE_NS => {
      matches!(
        def.as_ref(),
        "js-string"
          | "js-string:to-upper-case"
          | "js-string:to-lower-case"
          | "js-string:replace"
          | "js-string:replace-regex"
          | "js-string:char-code-at"
          | "js-callable"
          | "js-value:from"
          | "js-value:as-string"
          | "js-value:as-number"
          | "js-value:as-bool"
          | "js-value:as-object"
          | "js-value:as-array"
          | "js-value:as-buffer"
          | "js-value:as-callable"
          | "js-value:nullish?"
      )
    }
    Calcit::Proc(
      CalcitProc::NativeJsStrCheck
      | CalcitProc::NativeJsStrToUpperCase
      | CalcitProc::NativeJsStrToLowerCase
      | CalcitProc::NativeJsStrReplace
      | CalcitProc::NativeJsStrReplaceRegex
      | CalcitProc::NativeJsStrCharCodeAt
      | CalcitProc::NativeJsCallableCheck,
    ) => true,
    Calcit::Method(name, calcit::MethodKind::Invoke(receiver_type)) => {
      is_core_js_string_type(receiver_type.as_ref())
        && matches!(
          name.as_ref(),
          "to-upper-case" | "to-lower-case" | "replace" | "replace-regex" | "char-code-at"
        )
    }
    _ => false,
  }
}

pub(super) fn validate_js_backend_target(
  operation: &str,
  location: Option<NodeLocation>,
  file_ns: &str,
  def_name: &str,
  call_stack: &CallStackList,
) -> Result<(), CalcitErr> {
  if file_ns == calcit::CORE_NS {
    return Ok(());
  }
  let Some(active) = program::active_entry_target() else {
    return Ok(());
  };
  if matches!(
    active,
    crate::snapshot::SnapshotTarget::Browser | crate::snapshot::SnapshotTarget::Node
  ) {
    return Ok(());
  }
  let message = format!(
    "[Error] {operation} requires a JavaScript target (`:browser` or `:node`), but the selected entry targets `{}` in {file_ns}/{def_name}; read `calcit docs read js-interop.md --full` for target-specific bindings",
    active.as_str()
  );
  Err(CalcitErr::use_msg_stack_location_with_code(
    CalcitErrKind::Type,
    message,
    "E_TARGET_MISMATCH",
    call_stack,
    location,
  ))
}

/// Reject `JsPromise<T>` in definition schemas when compiling for non-JS targets (`:native` / `:wasm`).
pub(super) fn validate_js_promise_target_in_definition(
  file_ns: &str,
  def_name: &str,
  code: &Calcit,
  call_stack: &CallStackList,
) -> Result<(), CalcitErr> {
  if file_ns == calcit::CORE_NS {
    return Ok(());
  }
  let Some(active) = program::active_entry_target() else {
    return Ok(());
  };
  if matches!(
    active,
    crate::snapshot::SnapshotTarget::Browser | crate::snapshot::SnapshotTarget::Node
  ) {
    return Ok(());
  }
  let schema = program::lookup_def_schema(file_ns, def_name);
  let has_js_promise = find_schema_annotation(&schema, "schema", &mut |candidate, _| {
    matches!(candidate.as_ref(), CalcitTypeAnnotation::JsPromise(_)).then_some(())
  })
  .is_some();
  if has_js_promise {
    validate_js_backend_target(
      "JavaScript host type `JsPromise`",
      code.get_location(),
      file_ns,
      def_name,
      call_stack,
    )?;
  }
  Ok(())
}

pub(super) fn js_ffi_operation_name(head: &Calcit) -> Option<&'static str> {
  match head {
    Calcit::Symbol { sym, .. } if matches!(sym.as_ref(), "js-get" | "aget") => Some("JavaScript field read"),
    Calcit::Symbol { sym, .. } if matches!(sym.as_ref(), "js-set" | "aset") => Some("JavaScript field write"),
    Calcit::Method(_, calcit::MethodKind::InvokeNative | calcit::MethodKind::InvokeNativeOptional) => {
      Some("native JavaScript method call")
    }
    Calcit::Method(_, calcit::MethodKind::Access | calcit::MethodKind::AccessOptional) => Some("native JavaScript property access"),
    Calcit::Method(_, calcit::MethodKind::ExternalAccess(_)) => Some("external-object field access"),
    Calcit::Method(_, calcit::MethodKind::ExternalGet(_)) => Some("external-object field read"),
    Calcit::Method(_, calcit::MethodKind::ExternalSet(_)) => Some("external-object field write"),
    Calcit::Method(_, calcit::MethodKind::ExternalInvoke(_)) => Some("external-object method call"),
    Calcit::Import(CalcitImport { ns, def, .. }) if ns.as_ref() == calcit::CORE_NS && def.as_ref() == "unsafe-coerce" => {
      Some("unsafe host assertion `unsafe-coerce`")
    }
    Calcit::Import(CalcitImport { ns, def, .. }) if ns.as_ref() == calcit::CORE_NS && def.as_ref() == "js-string" => {
      Some("checked JS string boundary `js-string`")
    }
    Calcit::Import(CalcitImport { ns, def, .. }) if ns.as_ref() == calcit::CORE_NS && def.as_ref() == "js-callable" => {
      Some("checked JS callable boundary `js-callable`")
    }
    Calcit::Import(CalcitImport { ns, def, .. })
      if ns.as_ref() == calcit::CORE_NS
        && matches!(
          def.as_ref(),
          "js-value:from"
            | "js-value:as-string"
            | "js-value:as-number"
            | "js-value:as-bool"
            | "js-value:as-object"
            | "js-value:as-array"
            | "js-value:as-buffer"
            | "js-value:as-callable"
            | "js-value:nullish?"
        ) =>
    {
      Some("checked JS value boundary")
    }
    Calcit::Import(CalcitImport { ns, def, .. })
      if ns.as_ref() == calcit::CORE_NS
        && matches!(
          def.as_ref(),
          "js-string:to-upper-case"
            | "js-string:to-lower-case"
            | "js-string:replace"
            | "js-string:replace-regex"
            | "js-string:char-code-at"
        ) =>
    {
      Some("JS string method")
    }
    Calcit::Proc(
      CalcitProc::NativeJsStrCheck
      | CalcitProc::NativeJsStrToUpperCase
      | CalcitProc::NativeJsStrToLowerCase
      | CalcitProc::NativeJsStrReplace
      | CalcitProc::NativeJsStrReplaceRegex
      | CalcitProc::NativeJsStrCharCodeAt,
    ) => Some("JS string primitive operation"),
    Calcit::Proc(CalcitProc::NativeJsCallableCheck) => Some("JS callable primitive operation"),
    Calcit::Method(name, calcit::MethodKind::Invoke(receiver_type))
      if is_core_js_string_type(receiver_type.as_ref())
        && matches!(
          name.as_ref(),
          "to-upper-case" | "to-lower-case" | "replace" | "replace-regex" | "char-code-at"
        ) =>
    {
      Some("JS string method call")
    }
    _ => None,
  }
}

pub(super) fn require_js_string_boundary_for_resolved_reference(
  resolved: &Calcit,
  location: Option<NodeLocation>,
  file_ns: &str,
  def_name: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
  call_stack: &CallStackList,
) -> Result<(), CalcitErr> {
  if !is_js_string_boundary_head(resolved) {
    return Ok(());
  }
  let Some(operation) = js_ffi_operation_name(resolved) else {
    return Ok(());
  };
  let effective_location = location.or_else(|| resolved.get_location());
  validate_js_backend_target(operation, effective_location.clone(), file_ns, def_name, call_stack)?;
  require_js_ffi_feature(operation, effective_location, file_ns, def_name, check_warnings, call_stack)
}

pub(super) fn require_js_ffi_feature_for_operation(
  head: &Calcit,
  file_ns: &str,
  def_name: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
  call_stack: &CallStackList,
) -> Result<(), CalcitErr> {
  if let Some(operation) = js_ffi_operation_name(head) {
    super::static_core::check_js_ffi_operation(operation, file_ns, def_name, head.get_location(), call_stack)?;
    if is_js_string_boundary_head(head) {
      validate_js_backend_target(operation, head.get_location(), file_ns, def_name, call_stack)?;
    }
    if let Some(receiver_type) = match head {
      Calcit::Method(_, calcit::MethodKind::ExternalAccess(value))
      | Calcit::Method(_, calcit::MethodKind::ExternalGet(value))
      | Calcit::Method(_, calcit::MethodKind::ExternalSet(value))
      | Calcit::Method(_, calcit::MethodKind::ExternalInvoke(value)) => Some(value.as_ref()),
      _ => None,
    } && let Some(traits) = trait_list_from_type(receiver_type)
    {
      for trait_def in traits {
        if let Some(ffi) = trait_def
          .definition_ref
          .as_deref()
          .and_then(|definition| definition.rsplit_once('/'))
          .and_then(|(ns, def)| program::lookup_def_ffi(ns, def))
          && let Some(expected) = ffi_metadata_target(&ffi)
        {
          validate_js_ffi_target(expected, operation, head.get_location(), file_ns, def_name, call_stack)?;
        }
      }
    }
    require_js_ffi_feature(operation, head.get_location(), file_ns, def_name, check_warnings, call_stack)?;
  }
  Ok(())
}

pub(super) fn reject_or_warn_on_nullable_js_ffi_dereference(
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

  let is_raw_dereference = matches!(
    head,
    Calcit::Method(_, calcit::MethodKind::Access | calcit::MethodKind::InvokeNative)
  ) || matches!(head, Calcit::Symbol { sym, .. } if matches!(sym.as_ref(), "aget" | "js-get"));
  if !is_raw_dereference {
    return Ok(());
  }

  let Some(receiver) = args.first() else {
    return Ok(());
  };
  let Some(receiver_type) = resolve_type_value(receiver, scope_types) else {
    return Ok(());
  };
  let expanded_receiver = CalcitTypeAnnotation::expand_value_type_aliases(&receiver_type);
  let CalcitTypeAnnotation::Nullable(inner) = expanded_receiver.as_ref() else {
    return Ok(());
  };
  let expanded_inner = CalcitTypeAnnotation::expand_value_type_aliases(inner);
  if !matches!(expanded_inner.as_ref(), CalcitTypeAnnotation::JsObject) {
    return Ok(());
  }

  let operation = match head {
    Calcit::Method(name, calcit::MethodKind::Access) => format!(".-{name}"),
    Calcit::Method(name, calcit::MethodKind::InvokeNative) => format!(".!{name}"),
    Calcit::Method(name, _) => format!(".{name}"),
    Calcit::Symbol { sym, .. } => sym.to_string(),
    _ => "JS FFI access".to_owned(),
  };
  let message = format!(
    "[Error] JsNullish FFI value is dereferenced by `{operation}` in {file_ns}/{def_name}; use optional access, narrow with `js-present?`/`js-nullish?`, then validate or explicitly `unsafe-coerce` the opaque JsObject value"
  );

  let location = head.get_location().or_else(|| receiver.get_location());
  if strict_types_enabled() && should_emit_project_source_lint(file_ns) {
    return Err(CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Type,
      message,
      "E_JS_FFI_CONTRACT",
      call_stack,
      location,
    ));
  }

  if let Some(location) = location {
    gen_check_warning_with_location_code(message, "E_JS_FFI_CONTRACT", location, check_warnings);
  } else {
    gen_check_warning_code(message, "E_JS_FFI_CONTRACT", file_ns, check_warnings);
  }
  Ok(())
}

pub(super) fn static_js_field_name(form: &Calcit) -> Option<&str> {
  match form {
    Calcit::Tag(tag) => Some(tag.ref_str()),
    Calcit::Str(name) => Some(name.as_ref()),
    _ => None,
  }
}

pub(super) fn rewrite_typed_js_field_operation(head: &Calcit, args: &CalcitList, scope_types: &ScopeTypes) -> Option<Calcit> {
  let operation = match head {
    Calcit::Symbol { sym, .. } if sym.as_ref() == "js-get" => "get",
    Calcit::Symbol { sym, .. } if sym.as_ref() == "js-set" => "set",
    _ => return None,
  };
  let receiver = args.first()?;
  let field_name = static_js_field_name(args.get(1)?)?;
  let receiver_type = resolve_type_value(receiver, scope_types)?;
  let traits = trait_list_from_type(receiver_type.as_ref())?;
  let (trait_def, _) = find_trait_field_type(&traits, field_name)?;
  if !trait_is_external_object(trait_def) {
    return None;
  }
  let kind = if operation == "get" {
    calcit::MethodKind::ExternalGet(receiver_type)
  } else {
    calcit::MethodKind::ExternalSet(receiver_type)
  };
  let mut rewritten = vec![Calcit::Method(Arc::from(field_name), kind), receiver.clone()];
  if operation == "set" {
    rewritten.push(args.get(2)?.clone());
  }
  Some(Calcit::from(rewritten))
}

pub(super) fn check_typed_js_field_operation(
  head: &Calcit,
  args: &CalcitList,
  scope_types: &ScopeTypes,
  file_ns: &str,
  def_name: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
  call_stack: &CallStackList,
) -> Result<(), CalcitErr> {
  let operation = match head {
    Calcit::Symbol { sym, .. } if sym.as_ref() == "js-get" => "js-get",
    Calcit::Symbol { sym, .. } if sym.as_ref() == "js-set" => "js-set",
    _ => return Ok(()),
  };
  let (Some(receiver), Some(key)) = (args.first(), args.get(1)) else {
    return Ok(());
  };
  let Some(field_name) = static_js_field_name(key) else {
    return Ok(());
  };
  let Some(receiver_type) = resolve_type_value(receiver, scope_types) else {
    return Ok(());
  };
  let Some(traits) = trait_list_from_type(receiver_type.as_ref()) else {
    return Ok(());
  };
  let external_traits = traits
    .iter()
    .filter(|trait_def| trait_is_external_object(trait_def.as_ref()))
    .cloned()
    .collect::<Vec<_>>();
  if external_traits.is_empty() {
    return Ok(());
  }
  let Some((field_trait, field_type)) = find_trait_field_type(&external_traits, field_name) else {
    let message = format!(
      "[Error] `{operation}` cannot access undeclared external-object field `:{field_name}` in {file_ns}/{def_name}; check the actual host and receiver type, use a minimal external-object capability that declares this field, and validate the host with `js-cast` at the `:js-ffi` boundary; read `calcit docs read js-interop.md --full` for capability contracts"
    );
    gen_check_warning_code_at(
      message,
      "E_JS_FFI_CONTRACT",
      file_ns,
      key.get_location().or_else(|| head.get_location()),
      check_warnings,
    );
    return Ok(());
  };
  let policy = program::active_feature_policy("js-ffi");
  if operation == "js-set"
    && !matches!(policy, crate::snapshot::FeaturePolicy::Allow)
    && !external_trait_field_is_writable(field_trait, field_name)
  {
    let message = format!(
      "[Error] `js-set` cannot write read-only external-object field `:{field_name}` in {file_ns}/{def_name}; add `:writable $ #{{}} :{field_name}` to that trait's `:ffi` metadata or expose a mutating method instead; read `calcit docs read js-interop.md --full` for external-object contracts"
    );
    let location = key.get_location().or_else(|| head.get_location());
    if matches!(policy, crate::snapshot::FeaturePolicy::Error) {
      return Err(CalcitErr::use_msg_stack_location_with_code(
        CalcitErrKind::Type,
        message,
        "E_JS_FFI_CONTRACT",
        call_stack,
        location,
      ));
    }
    gen_check_warning_code_at(message, "E_JS_FFI_CONTRACT", file_ns, location, check_warnings);
  }
  if operation == "js-set"
    && let Some(value) = args.get(2)
    && let Some(value_type) = resolve_type_value(value, scope_types)
    && !value_type.as_ref().is_compatible_with(field_type.as_ref())
  {
    let message = format!(
      "[Error] `js-set` field `:{field_name}` expects {}, got {} in {file_ns}/{def_name}",
      field_type.to_brief_string(),
      value_type.to_brief_string()
    );
    gen_check_warning_code_at(
      message,
      "E_JS_FFI_CONTRACT",
      file_ns,
      value.get_location().or_else(|| head.get_location()),
      check_warnings,
    );
  }
  Ok(())
}

/// Raw `.-`/`.!`/`.?-`/`.?!`/`aget`/`aset`/`js-get`/`js-set` on a bare `JsObject` receiver
/// (no external-object trait attached) has nothing left to check statically.
/// Strict project source must attach an external-object trait when the key is
/// statically known. Compatibility mode keeps the opt-in inventory warning;
/// dynamic keys retain explicit raw JavaScript semantics.
pub(super) fn reject_or_warn_on_untyped_js_ffi_field_access(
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

  let (operation, field_name) = match head {
    Calcit::Method(name, calcit::MethodKind::Access) => (format!(".-{name}"), name.to_string()),
    Calcit::Method(name, calcit::MethodKind::AccessOptional) => (format!(".?-{name}"), name.to_string()),
    Calcit::Method(name, calcit::MethodKind::InvokeNative) => (format!(".!{name}"), name.to_string()),
    Calcit::Method(name, calcit::MethodKind::InvokeNativeOptional) => (format!(".?!{name}"), name.to_string()),
    Calcit::Symbol { sym, .. } if matches!(sym.as_ref(), "aget" | "js-get" | "aset" | "js-set") => {
      let Some(field_name) = args.get(1).and_then(static_js_field_name) else {
        // A dynamic (non-literal) key cannot be described by a trait field
        // either, so there is no actionable next step to suggest here.
        return Ok(());
      };
      (sym.to_string(), field_name.to_owned())
    }
    _ => return Ok(()),
  };

  let Some(receiver) = args.first() else {
    return Ok(());
  };
  let Some(receiver_type) = resolve_type_value(receiver, scope_types) else {
    return Ok(());
  };
  // The bare, non-nullable `JsObject` case is targeted here: it already
  // proves the value is a raw host object, and the key is a literal the
  // developer already knows, so declaring a trait is directly actionable.
  // A type variable receiver carries no field evidence either; with a Tag key
  // the raw operation would write a `:field` property, so it takes the same
  // gate (a string key keeps explicit raw JavaScript semantics there).
  // Nullable receivers and declared traits are covered by other diagnostics.
  let expanded_receiver = CalcitTypeAnnotation::expand_value_type_aliases(&receiver_type);
  let receiver_label = match expanded_receiver.as_ref() {
    CalcitTypeAnnotation::JsObject => "`JsObject`".to_owned(),
    CalcitTypeAnnotation::TypeVar(name) if is_tag_key_operation(head, args) => format!("type variable `{name}`"),
    _ => return Ok(()),
  };

  let message = format!(
    "[Warn] `{operation}` accesses untyped JS field `:{field_name}` on inferred {receiver_label} in {file_ns}/{def_name}; declare an external-object trait (`deftrait ... :ffi {{:kind :external-object ...}}`) containing that field or method, then coerce the host value to the trait inside the lexical `:js-ffi` adapter; use a dynamic key only when raw lookup semantics are intentional"
  );

  let location = head.get_location().or_else(|| receiver.get_location());
  if strict_types_enabled() && should_emit_project_source_lint(file_ns) {
    return Err(CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Type,
      message.replacen("[Warn]", "[Error]", 1),
      "E_JS_FFI_CONTRACT",
      call_stack,
      location,
    ));
  }

  gen_check_warning_code_at(message, "W_JS_FFI_UNTYPED_ACCESS", file_ns, location, check_warnings);
  Ok(())
}

/// Whether a `js-get`/`js-set`/`aget`/`aset` call uses a literal Tag key.
fn is_tag_key_operation(head: &Calcit, args: &CalcitList) -> bool {
  matches!(head, Calcit::Symbol { sym, .. } if matches!(sym.as_ref(), "aget" | "js-get" | "aset" | "js-set"))
    && matches!(args.get(1), Some(Calcit::Tag(_)))
}

pub(super) fn reject_or_warn_on_js_nullish_predicate_mismatch(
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
  let Some(operation) = canonical_absence_operation_name(head) else {
    return Ok(());
  };
  if !matches!(operation, "nil?" | "some?" | "non-nil?") {
    return Ok(());
  }
  let Some(value) = args.first() else {
    return Ok(());
  };
  let Some(value_type) = resolve_type_value(value, scope_types) else {
    return Ok(());
  };
  if !matches!(value_type.as_ref(), CalcitTypeAnnotation::Nullable(_)) {
    return Ok(());
  }

  let message = format!(
    "[Error] `{operation}` consumes a JsNullish FFI value in {file_ns}/{def_name}; use `js-nullish?` or `js-present?` so host nullability stays explicit"
  );
  let location = head.get_location().or_else(|| value.get_location());
  if strict_types_enabled() && should_emit_project_source_lint(file_ns) {
    return Err(CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Type,
      message,
      "E_JS_FFI_CONTRACT",
      call_stack,
      location,
    ));
  }

  if let Some(location) = location {
    gen_check_warning_with_location_code(message, "E_JS_FFI_CONTRACT", location, check_warnings);
  } else {
    gen_check_warning_code(message, "E_JS_FFI_CONTRACT", file_ns, check_warnings);
  }
  Ok(())
}

/// Checks whether a type exposes a declared field through an external-object trait.
pub(super) fn is_external_trait_field(type_value: &CalcitTypeAnnotation, field_name: &str) -> bool {
  trait_list_from_type(type_value)
    .is_some_and(|traits| find_trait_field_type(&traits, field_name).is_some_and(|(trait_def, _)| trait_is_external_object(trait_def)))
}

/// Values of a declared external-object trait are host handles with no
/// structural `Eq`/hash evidence; at runtime they compare and hash by reference
/// identity only. Plain `JsObject` stays open: raw property reads type any JS
/// value, including strings and numbers, as `JsObject`.
pub(crate) fn is_host_value_type(type_value: &CalcitTypeAnnotation) -> bool {
  match type_value {
    CalcitTypeAnnotation::Nullable(inner) => is_host_value_type(inner.as_ref()),
    _ => {
      trait_list_from_type(type_value).is_some_and(|traits| traits.iter().any(|trait_def| trait_is_external_object(trait_def)))
        || type_value.resolve_to_union().is_some_and(|union_def| {
          union_def.checked_members().is_ok_and(|members| {
            members.iter().any(|member| {
              matches!(
                member.kind,
                calcit::union_def::UnionMemberKind::ExternalObject | calcit::union_def::UnionMemberKind::FfiResource
              )
            })
          })
        })
    }
  }
}

pub(crate) fn trait_is_external_object(trait_def: &CalcitTrait) -> bool {
  let Some(def_ref) = trait_def.definition_ref.as_deref() else {
    return false;
  };
  let Some((ns, def)) = def_ref.rsplit_once('/') else { return false };
  definition_is_external_object(ns, def)
}

/// Read the declaration's FFI kind without constructing or evaluating its trait.
pub(super) fn definition_is_external_object(ns: &str, def: &str) -> bool {
  program::lookup_def_ffi(ns, def)
    .as_ref()
    .is_some_and(crate::snapshot::ffi_metadata_is_external_object)
}

pub(super) fn external_trait_field_is_writable(trait_def: &CalcitTrait, field_name: &str) -> bool {
  let Some(def_ref) = trait_def.definition_ref.as_deref() else {
    return false;
  };
  let Some((ns, def)) = def_ref.rsplit_once('/') else {
    return false;
  };
  let Some(ffi) = program::lookup_def_ffi(ns, def) else {
    return false;
  };
  let Some(cirru_edn::Edn::Set(values)) = ffi_metadata_value(&ffi, "writable") else {
    return false;
  };
  values.0.iter().any(|value| match value {
    cirru_edn::Edn::Tag(tag) => tag.ref_str() == field_name,
    cirru_edn::Edn::Str(name) | cirru_edn::Edn::Symbol(name) => name.as_ref().trim_start_matches(':') == field_name,
    _ => false,
  })
}

pub(super) fn current_function_has_js_ffi_feature() -> bool {
  current_function_has_feature("js-ffi")
}

/// `:erased-cache` marks a small adapter that restores a typed value from a
/// cache whose storage erases it (for example a memo table of Dynamic values).
/// It only scopes `unsafe-coerce`; it grants no host or JS FFI capability.
pub(super) fn current_function_has_erased_cache_feature() -> bool {
  current_function_has_feature(ERASED_CACHE_FEATURE)
}

const ERASED_CACHE_FEATURE: &str = "erased-cache";

fn current_function_has_feature(name: &str) -> bool {
  session::with_session(|s| {
    s.lexical
      .current_fn_features
      .borrow()
      .as_ref()
      .is_some_and(|features| features.iter().any(|feature| feature.ref_str() == name))
  })
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::builtins;
  use crate::calcit::{CalcitScope, CalcitTrait};
  use crate::data::cirru::code_to_calcit;
  use cirru_parser::Cirru;

  #[test]
  fn try_js_cast_parses_rejects_native_and_infers_option_external_trait() {
    let parsed = code_to_calcit(
      &Cirru::List(vec![Cirru::leaf("try-js-cast"), Cirru::leaf("raw"), Cirru::leaf("WidgetHost")]),
      "app.main",
      "narrow-widget",
      vec![],
    )
    .expect("try-js-cast syntax should parse");
    let Calcit::List(items) = &parsed else {
      panic!("expected list form, got {parsed}");
    };
    assert!(matches!(items.first(), Some(Calcit::Syntax(CalcitSyntax::TryJsCast, _))));

    let args = CalcitList::from(&[Calcit::Nil, Calcit::tag("WidgetHost")][..]);
    let native_err = builtins::handle_syntax(
      &CalcitSyntax::TryJsCast,
      &args.view(),
      &CalcitScope::default(),
      "app.main",
      &CallStackList::default(),
    )
    .expect_err("native runtime must reject try-js-cast");
    assert!(
      native_err.msg.contains("try-js-cast is unavailable in the native runtime"),
      "unexpected native error: {}",
      native_err.msg
    );

    let trait_def = Arc::new(
      CalcitTrait::new(
        EdnTag::new("WidgetHost"),
        vec![EdnTag::new("label")],
        vec![Arc::new(CalcitTypeAnnotation::String)],
      )
      .with_definition_ref("app.main", "WidgetHost"),
    );
    let lowered_try = Calcit::from(vec![
      Calcit::Syntax(CalcitSyntax::TryJsCast, Arc::from("app.main")),
      Calcit::Nil,
      Calcit::Trait(trait_def),
    ]);
    let inferred = super::super::type_inference::infer_static_type_from_expr(&lowered_try).expect("try-js-cast static type");
    assert!(
      matches!(
        inferred.as_ref(),
        CalcitTypeAnnotation::TypeRef(name, args)
          if name.as_ref() == "calcit.core/Option"
            && args.len() == 1
            && args[0]
              .single_trait()
              .is_some_and(|found| found.definition_ref.as_deref() == Some("app.main/WidgetHost"))
      ),
      "expected Option<WidgetHost>, got {inferred:?}"
    );
  }

  #[test]
  fn preprocess_try_js_cast_enforces_arity_feature_and_external_trait_contracts() {
    let scope_defs: HashSet<Arc<str>> = HashSet::new();
    let mut scope_types = ScopeTypes::default();
    let warnings = RefCell::new(Vec::new());
    let call_stack = CallStackList::default();

    let mut ctx = PreprocessContext::new(&scope_defs, &mut scope_types, "app.main", &warnings, &call_stack);
    let arity_err = preprocess_js_cast(CalcitSyntax::TryJsCast, "app.main", &CalcitList::from(&[Calcit::Nil][..]), &mut ctx)
      .expect_err("single-arg try-js-cast must fail arity check");
    assert_eq!(arity_err.code.as_deref(), Some("E_JS_FFI_CONTRACT"));
    assert!(arity_err.msg.contains("try-js-cast expects a value and an external-object trait"));

    let missing_feature_err = preprocess_js_cast(
      CalcitSyntax::TryJsCast,
      "app.main",
      &CalcitList::from(
        &[
          Calcit::Nil,
          Calcit::Symbol {
            sym: Arc::from("Number"),
            info: Arc::new(CalcitSymbolInfo {
              at_ns: Arc::from("app.main"),
              at_def: Arc::from("narrow"),
            }),
            location: None,
          },
        ][..],
      ),
      &mut ctx,
    )
    .expect_err("try-js-cast without lexical :js-ffi must fail");
    assert_eq!(missing_feature_err.code.as_deref(), Some("E_JS_FFI_FEATURE_REQUIRED"));
    assert!(missing_feature_err.msg.contains("try-js-cast requires a lexical :js-ffi feature"));

    let non_trait_err = {
      let prev = session::with_session(|s| {
        s.lexical
          .current_fn_features
          .replace(Some(Arc::new(HashSet::from([EdnTag::new("js-ffi")]))))
      });
      let result = preprocess_js_cast(
        CalcitSyntax::TryJsCast,
        "app.main",
        &CalcitList::from(
          &[
            Calcit::Nil,
            Calcit::Symbol {
              sym: Arc::from("Number"),
              info: Arc::new(CalcitSymbolInfo {
                at_ns: Arc::from("app.main"),
                at_def: Arc::from("narrow"),
              }),
              location: None,
            },
          ][..],
        ),
        &mut ctx,
      );
      session::with_session(|s| s.lexical.current_fn_features.replace(prev));
      result.expect_err("try-js-cast targeting primitive Number must fail")
    };
    assert_eq!(non_trait_err.code.as_deref(), Some("E_JS_FFI_CONTRACT"));
    assert!(
      non_trait_err
        .msg
        .contains("try-js-cast target must be a declared external-object trait")
    );
  }

  #[test]
  fn try_js_parses_rejects_native_enforces_arity_feature_and_infers_result() {
    let _guard = program::lock_program_test_state();
    struct TargetGuard(Option<crate::snapshot::SnapshotTarget>);
    impl Drop for TargetGuard {
      fn drop(&mut self) {
        program::configure_entry_target(self.0);
      }
    }
    let _target_guard = TargetGuard(program::active_entry_target());
    program::configure_entry_target(None);

    let parsed = code_to_calcit(
      &Cirru::List(vec![Cirru::leaf("try-js"), Cirru::leaf("expr")]),
      "app.main",
      "wrap-host",
      vec![],
    )
    .expect("try-js syntax should parse");
    let Calcit::List(items) = &parsed else {
      panic!("expected list form, got {parsed}");
    };
    assert!(matches!(items.first(), Some(Calcit::Syntax(CalcitSyntax::TryJs, _))));

    let native_err = builtins::handle_syntax(
      &CalcitSyntax::TryJs,
      &CalcitList::from(&[Calcit::Nil][..]).view(),
      &CalcitScope::default(),
      "app.main",
      &CallStackList::default(),
    )
    .expect_err("native runtime must reject try-js");
    assert!(
      native_err.msg.contains("try-js is unavailable in the native runtime"),
      "unexpected native error: {}",
      native_err.msg
    );

    let scope_defs: HashSet<Arc<str>> = HashSet::new();
    let mut scope_types = ScopeTypes::default();
    let warnings = RefCell::new(Vec::new());
    let call_stack = CallStackList::default();
    let mut ctx = PreprocessContext::new(&scope_defs, &mut scope_types, "app.main", &warnings, &call_stack);

    let arity_err = preprocess_try_js(CalcitSyntax::TryJs, "app.main", &CalcitList::default(), &mut ctx)
      .expect_err("zero-arg try-js must fail arity check");
    assert_eq!(arity_err.code.as_deref(), Some("E_ARITY"));

    let two_arg_err = preprocess_try_js(
      CalcitSyntax::TryJs,
      "app.main",
      &CalcitList::from(&[Calcit::Number(1.0), Calcit::Number(2.0)][..]),
      &mut ctx,
    )
    .expect_err("two-arg try-js must fail arity check");
    assert_eq!(two_arg_err.code.as_deref(), Some("E_ARITY"));

    let missing_feature_err = preprocess_try_js(
      CalcitSyntax::TryJs,
      "app.main",
      &CalcitList::from(&[Calcit::Number(1.0)][..]),
      &mut ctx,
    )
    .expect_err("try-js without lexical :js-ffi must fail");
    assert_eq!(missing_feature_err.code.as_deref(), Some("E_JS_FFI_FEATURE_REQUIRED"));

    let lowered = {
      let prev = session::with_session(|s| {
        s.lexical
          .current_fn_features
          .replace(Some(Arc::new(HashSet::from([EdnTag::new("js-ffi")]))))
      });
      let result = preprocess_try_js(
        CalcitSyntax::TryJs,
        "app.main",
        &CalcitList::from(&[Calcit::Number(42.0)][..]),
        &mut ctx,
      );
      session::with_session(|s| s.lexical.current_fn_features.replace(prev));
      result.expect("try-js with :js-ffi must preprocess")
    };
    let inferred = super::super::type_inference::infer_static_type_from_expr(&lowered).expect("try-js static type");
    assert!(
      matches!(
        inferred.as_ref(),
        CalcitTypeAnnotation::TypeRef(name, args)
          if name.as_ref() == "calcit.core/Result"
            && args.len() == 2
            && matches!(args[0].as_ref(), CalcitTypeAnnotation::Number)
            && matches!(args[1].as_ref(), CalcitTypeAnnotation::String)
      ),
      "expected Result<Number, String>, got {inferred:?}"
    );
  }
}
