use super::*;

pub fn validate_wasm_target(init_ns: &str, init_def: &str, target: WasmTarget) -> Result<(), String> {
  validate_wasm_target_with_world(init_ns, init_def, target, WasiWorld::Command)
}

pub fn validate_wasm_target_with_world(init_ns: &str, init_def: &str, target: WasmTarget, world: WasiWorld) -> Result<(), String> {
  let program_data = program::clone_compiled_program_snapshot()?;
  validate_wasm_target_in_program(&program_data, init_ns, init_def, target, world)
}

pub fn validate_wasm_boundary(target: WasmTarget, boundary: WasmBoundary, init_ns: &str, init_def: &str) -> Result<(), String> {
  validate_wasm_boundary_with_world(target, boundary, WasiWorld::Command, init_ns, init_def)
}

pub fn validate_wasm_boundary_with_world(
  target: WasmTarget,
  boundary: WasmBoundary,
  world: WasiWorld,
  init_ns: &str,
  init_def: &str,
) -> Result<(), String> {
  let program_data = program::clone_compiled_program_snapshot()?;
  validate_stdin_boundary(&program_data, init_ns, init_def, target, boundary, world)?;
  if target == WasmTarget::Wasi {
    match (world, boundary) {
      (WasiWorld::Http, WasmBoundary::Native) => {
        return Err("E_WASI_WORLD: `--world http` requires `--boundary component`; WASI Preview 1 has no HTTP proxy world".into());
      }
      (WasiWorld::Http, WasmBoundary::Component) => {
        let _ = http_proxy::validate_wasi_http_component_in_program(&program_data, init_ns, init_def)?;
      }
      (WasiWorld::Command, WasmBoundary::Component) => {
        validate_wasm_command_component_in_program(&program_data, init_ns, init_def)?;
      }
      (WasiWorld::Command, WasmBoundary::Native) => {}
    }
    return Ok(());
  }
  if boundary == WasmBoundary::Native {
    return Ok(());
  }
  let mut fn_defs = Vec::new();
  for namespace in deterministic_namespace_order(&program_data, None) {
    let file = program_data
      .get(namespace.as_str())
      .expect("ordered namespace must remain in the compiled program");
    for (name, compiled) in deterministic_definition_order(file) {
      if compiled.kind != program::CompiledDefKind::Fn || is_wasm_import_def(&compiled.preprocessed_code) {
        continue;
      }
      match extract_fn_parts(&compiled.preprocessed_code) {
        Ok((args, body)) => fn_defs.push((namespace.to_string(), name.to_string(), args, body)),
        Err(reason) if is_wasm_export_def(&compiled.preprocessed_code) => {
          return Err(format!("E_COMPONENT_ABI_TARGET: `{namespace}/{name}` is not compilable: {reason}"));
        }
        Err(_) => {}
      }
    }
  }
  let fn_index = fn_defs
    .iter()
    .enumerate()
    .map(|(index, (namespace, name, _, _))| (format!("{namespace}/{name}"), index as u32))
    .collect::<HashMap<_, _>>();
  collect_component_import_adapters(&program_data)?;
  collect_component_export_adapters(&program_data, &fn_defs, &fn_index)?;
  Ok(())
}

pub(super) fn find_external_object_union_in_union_def(
  union_def: &crate::wasm::host::calcit::CalcitUnionDef,
  visited: &mut HashSet<Arc<str>>,
) -> Option<(String, String)> {
  let union_name: Arc<str> = union_def
    .definition_ref()
    .cloned()
    .unwrap_or_else(|| Arc::from(union_def.name.ref_str()));
  if !visited.insert(union_name.clone()) {
    return None;
  }
  let members = union_def.checked_members().ok()?;
  for member in members {
    if member.kind == crate::wasm::host::calcit::union_def::UnionMemberKind::ExternalObject {
      return Some((union_name.to_string(), member.annotation.to_brief_string()));
    }
    if let Some(found) = find_external_object_union_in_annotation(member.annotation.as_ref(), visited) {
      return Some(found);
    }
  }
  None
}

pub(super) fn find_external_object_union_in_annotation(
  annotation: &CalcitTypeAnnotation,
  visited: &mut HashSet<Arc<str>>,
) -> Option<(String, String)> {
  if let Some(union_def) = annotation.resolve_to_union() {
    return find_external_object_union_in_union_def(union_def.as_ref(), visited);
  }
  match annotation {
    CalcitTypeAnnotation::List(inner)
    | CalcitTypeAnnotation::Set(inner)
    | CalcitTypeAnnotation::Ref(inner)
    | CalcitTypeAnnotation::Nullable(inner, _)
    | CalcitTypeAnnotation::Variadic(inner) => find_external_object_union_in_annotation(inner.as_ref(), visited),
    CalcitTypeAnnotation::Map(key, value) => find_external_object_union_in_annotation(key.as_ref(), visited)
      .or_else(|| find_external_object_union_in_annotation(value.as_ref(), visited)),
    CalcitTypeAnnotation::Tuple(args)
    | CalcitTypeAnnotation::Struct(_, args)
    | CalcitTypeAnnotation::Enum(_, args)
    | CalcitTypeAnnotation::TypeRef(_, args) => args
      .iter()
      .find_map(|arg| find_external_object_union_in_annotation(arg.as_ref(), visited)),
    CalcitTypeAnnotation::Fn(signature) => signature
      .arg_types
      .iter()
      .find_map(|arg| find_external_object_union_in_annotation(arg.as_ref(), visited))
      .or_else(|| {
        signature
          .rest_type
          .as_ref()
          .and_then(|rest| find_external_object_union_in_annotation(rest.as_ref(), visited))
      })
      .or_else(|| find_external_object_union_in_annotation(signature.return_type.as_ref(), visited)),
    _ => None,
  }
}

pub(super) fn find_external_object_union_in_expr(expr: &Calcit, visited: &mut HashSet<Arc<str>>) -> Option<(String, String)> {
  match expr {
    Calcit::Local(local) => find_external_object_union_in_annotation(local.type_info.as_ref(), visited),
    Calcit::UnionDef(union_def) => find_external_object_union_in_union_def(union_def.as_ref(), visited),
    Calcit::Method(
      _,
      MethodKind::Invoke(ty)
      | MethodKind::ExternalAccess(ty)
      | MethodKind::ExternalGet(ty)
      | MethodKind::ExternalSet(ty)
      | MethodKind::ExternalInvoke(ty),
    ) => find_external_object_union_in_annotation(ty.as_ref(), visited),
    Calcit::List(items) => items.iter().find_map(|item| find_external_object_union_in_expr(item, visited)),
    Calcit::Fn { info, .. } => info.body.iter().find_map(|item| find_external_object_union_in_expr(item, visited)),
    Calcit::Thunk(thunk) => find_external_object_union_in_expr(thunk.get_code(), visited),
    Calcit::Map(map) => map
      .iter()
      .find_map(|(k, v)| find_external_object_union_in_expr(k, visited).or_else(|| find_external_object_union_in_expr(v, visited))),
    Calcit::Set(set) => set.iter().find_map(|item| find_external_object_union_in_expr(item, visited)),
    Calcit::Recur(args) => args.iter().find_map(|item| find_external_object_union_in_expr(item, visited)),
    _ => None,
  }
}

pub(super) fn annotation_contains_ffi_resource(annotation: &CalcitTypeAnnotation, visited: &mut HashSet<Arc<str>>) -> bool {
  match annotation {
    CalcitTypeAnnotation::FfiResource => true,
    CalcitTypeAnnotation::List(inner)
    | CalcitTypeAnnotation::Set(inner)
    | CalcitTypeAnnotation::Ref(inner)
    | CalcitTypeAnnotation::Nullable(inner, _)
    | CalcitTypeAnnotation::Variadic(inner) => annotation_contains_ffi_resource(inner, visited),
    CalcitTypeAnnotation::Tuple(items) => items.iter().any(|item| annotation_contains_ffi_resource(item, visited)),
    CalcitTypeAnnotation::Map(k, v) => annotation_contains_ffi_resource(k, visited) || annotation_contains_ffi_resource(v, visited),
    CalcitTypeAnnotation::Fn(signature) => {
      signature.arg_types.iter().any(|arg| annotation_contains_ffi_resource(arg, visited))
        || annotation_contains_ffi_resource(&signature.return_type, visited)
        || signature
          .rest_type
          .as_deref()
          .is_some_and(|rest| annotation_contains_ffi_resource(rest, visited))
    }
    CalcitTypeAnnotation::Struct(struct_def, args) => {
      args.iter().any(|arg| annotation_contains_ffi_resource(arg, visited))
        || struct_def
          .field_types
          .iter()
          .any(|field| annotation_contains_ffi_resource(field, visited))
    }
    CalcitTypeAnnotation::StructValue(struct_def) | CalcitTypeAnnotation::StructDef(struct_def) => struct_def
      .field_types
      .iter()
      .any(|field| annotation_contains_ffi_resource(field, visited)),
    CalcitTypeAnnotation::Enum(enum_def, args) => {
      args.iter().any(|arg| annotation_contains_ffi_resource(arg, visited))
        || enum_def.variants().iter().any(|variant| {
          variant
            .payload_types()
            .iter()
            .any(|payload| annotation_contains_ffi_resource(payload, visited))
        })
    }
    CalcitTypeAnnotation::EnumValue(enum_def) | CalcitTypeAnnotation::EnumDef(enum_def) => enum_def.variants().iter().any(|variant| {
      variant
        .payload_types()
        .iter()
        .any(|payload| annotation_contains_ffi_resource(payload, visited))
    }),
    CalcitTypeAnnotation::TypeRef(name, args) => {
      if args.iter().any(|arg| annotation_contains_ffi_resource(arg, visited)) {
        return true;
      }
      if !visited.insert(name.clone()) {
        return false;
      }
      if let Some(struct_def) = annotation.resolve_to_struct() {
        return struct_def
          .field_types
          .iter()
          .any(|field| annotation_contains_ffi_resource(field, visited));
      }
      if let Some(enum_def) = annotation.resolve_to_enum() {
        return enum_def.variants().iter().any(|variant| {
          variant
            .payload_types()
            .iter()
            .any(|payload| annotation_contains_ffi_resource(payload, visited))
        });
      }
      if let Some(union_def) = annotation.resolve_to_union() {
        if let Ok(members) = union_def.checked_members() {
          return members
            .iter()
            .any(|member| annotation_contains_ffi_resource(&member.annotation, visited));
        }
        return union_def
          .members()
          .iter()
          .any(|member| annotation_contains_ffi_resource(member, visited));
      }
      false
    }
    _ => false,
  }
}

pub(super) fn validate_reachable_wasm_runtime_constructs(
  program_data: &program::CompiledProgram,
  init_ns: &str,
  init_def: &str,
  target: WasmTarget,
) -> Result<(), String> {
  let definitions = program_data
    .iter()
    .flat_map(|(namespace, file)| {
      file
        .defs
        .iter()
        .map(move |(def_name, definition)| (definition.def_id, (namespace.as_ref(), def_name.as_ref(), definition)))
    })
    .collect::<HashMap<_, _>>();

  let mut pending = Vec::new();
  if let Some(entry) = program_data.get(init_ns).and_then(|file| file.defs.get(init_def)) {
    pending.push(entry.def_id);
  }
  for namespace in deterministic_namespace_order(program_data, None) {
    let Some(file) = program_data.get(namespace.as_str()) else {
      continue;
    };
    for (_, compiled) in deterministic_definition_order(file) {
      if is_wasm_export_def(&compiled.preprocessed_code) {
        pending.push(compiled.def_id);
      }
    }
  }

  let mut visited = HashSet::new();
  let mut reachable = Vec::new();
  while let Some(def_id) = pending.pop() {
    if !visited.insert(def_id) {
      continue;
    }
    let Some(&(ns, def_name, compiled)) = definitions.get(&def_id) else {
      continue;
    };
    reachable.push((ns, def_name, compiled));
    pending.extend(compiled.deps.iter().copied());
  }
  reachable.sort_by(|(ns_a, def_a, _), (ns_b, def_b, _)| (ns_a, def_a).cmp(&(ns_b, def_b)));

  for (ns, def_name, compiled) in reachable {
    let in_core_ns = matches!(ns, "calcit.core" | "calcit.internal");
    if in_core_ns && !def_name.starts_with("&calcit:test:") {
      continue;
    }
    if compiled.kind == program::CompiledDefKind::Macro
      || matches!(
        &compiled.preprocessed_code,
        Calcit::StructDef(_) | Calcit::EnumDef(_) | Calcit::UnionDef(_) | Calcit::Trait(_) | Calcit::Impl(_)
      )
    {
      continue;
    }
    let is_entry = ns == init_ns && def_name == init_def;
    let label = format!("`{ns}/{def_name}`");
    if let Some(err) = find_unsupported_wasm_runtime_construct(&compiled.preprocessed_code, &label) {
      if is_entry {
        return Err(err);
      }
      if matches!(compiled.kind, program::CompiledDefKind::Value | program::CompiledDefKind::LazyValue) {
        return Err(format!("E_WASM_TARGET: imported value `{ns}/{def_name}` cannot compile: {err}"));
      }
      let code = if target == WasmTarget::Wasi {
        "E_WASI_COMMAND_DEPENDENCY"
      } else {
        "E_WASM_TARGET"
      };
      return Err(format!("{code}: reachable `{ns}/{def_name}` cannot compile: {err}"));
    }
  }
  Ok(())
}

pub(super) fn find_unsupported_wasm_runtime_construct_in_body(exprs: &[Calcit], label: &str) -> Option<String> {
  let executable = exprs
    .iter()
    .filter(|expr| !crate::wasm::host::builtins::syntax::is_function_metadata_hint(expr))
    .collect::<Vec<_>>();
  for (idx, expr) in executable.iter().enumerate() {
    let is_last = idx + 1 == executable.len();
    if !is_last && is_quoted_leaf(expr) {
      continue;
    }
    if let Some(err) = find_unsupported_wasm_runtime_construct(expr, label) {
      return Some(err);
    }
  }
  None
}

pub(super) fn find_unsupported_wasm_runtime_construct(expr: &Calcit, label: &str) -> Option<String> {
  match expr {
    Calcit::Syntax(syn @ (CalcitSyntax::Try | CalcitSyntax::JsCast), _) => {
      if *syn == CalcitSyntax::Try {
        Some(format!(
          "E_WASM_UNSUPPORTED_TRY: {label} uses `try`, which is not supported on WASM/WASI; return nominal `Result` (`Result :ok` / `Result :err` with `match`) for recoverable errors and reserve `raise` for unrecoverable traps"
        ))
      } else {
        Some(format!(
          "E_WASM_UNSUPPORTED_JS_FFI: {label} uses `js-cast`, which is not supported on WASM/WASI"
        ))
      }
    }
    Calcit::Syntax(
      syn @ (CalcitSyntax::Eval | CalcitSyntax::Macroexpand | CalcitSyntax::Macroexpand1 | CalcitSyntax::MacroexpandAll),
      _,
    ) => Some(format!(
      "E_WASM_TARGET: {label} uses native-only syntax `{syn}`, which is not supported on WASM/WASI"
    )),
    Calcit::Syntax(syn @ (CalcitSyntax::Quote | CalcitSyntax::Quasiquote), _) => {
      Some(format!("E_WASM_TARGET: {label}: unsupported runtime {syn} value in WASM"))
    }
    Calcit::Proc(CalcitProc::RegisterCalcitBuiltinImpls) => Some(format!(
      "E_WASM_TARGET: {label}: runtime builtin impl registration must be eliminated before WASM codegen"
    )),
    Calcit::Proc(CalcitProc::NativeEnumValidate) => {
      Some(format!("E_WASM_TARGET: {label}: runtime enum validation is not supported in WASM"))
    }
    Calcit::Proc(
      proc @ (CalcitProc::NativeJsStrCheck
      | CalcitProc::NativeJsStrToUpperCase
      | CalcitProc::NativeJsStrToLowerCase
      | CalcitProc::NativeJsStrReplace
      | CalcitProc::NativeJsStrReplaceRegex),
    ) => Some(format!(
      "E_WASM_UNSUPPORTED_JS_FFI: {label} uses `{proc}`, which is not supported on WASM/WASI"
    )),
    Calcit::Proc(
      proc @ (CalcitProc::NativeGetDefDoc
      | CalcitProc::NativeGetDefSchema
      | CalcitProc::FormatCirru
      | CalcitProc::FormatCirruOneLiner
      | CalcitProc::NativeGetOs
      | CalcitProc::NativeGetCalcitBackend),
    ) => Some(format!("E_WASM_TARGET: {label}: unsupported proc in WASM: {proc}")),
    Calcit::Fn { info, .. } => find_unsupported_wasm_runtime_construct_in_body(&info.body, label),
    Calcit::Thunk(thunk) => find_unsupported_wasm_runtime_construct(thunk.get_code(), label),
    Calcit::Recur(items) => items.iter().find_map(|item| find_unsupported_wasm_runtime_construct(item, label)),
    Calcit::List(list) => {
      let items: Vec<&Calcit> = list.iter().collect();
      match items.first().copied() {
        Some(Calcit::Syntax(CalcitSyntax::HintFn | CalcitSyntax::Defmacro, _)) => None,
        Some(Calcit::Syntax(CalcitSyntax::Defn | CalcitSyntax::DefWasmExport, _)) if items.len() >= 4 => {
          let body: Vec<Calcit> = items[3..].iter().map(|it| (*it).clone()).collect();
          find_unsupported_wasm_runtime_construct_in_body(&body, label)
        }
        Some(Calcit::Syntax(CalcitSyntax::CoreLet, _)) if items.len() >= 3 => {
          if let Calcit::List(binding) = items[1]
            && binding.len() == 2
            && let Some(rhs) = binding.get(1)
            && let Some(err) = find_unsupported_wasm_runtime_construct(rhs, label)
          {
            return Some(err);
          }
          let body: Vec<Calcit> = items[2..].iter().map(|it| (*it).clone()).collect();
          find_unsupported_wasm_runtime_construct_in_body(&body, label)
        }
        Some(Calcit::Syntax(
          CalcitSyntax::AssertType
          | CalcitSyntax::AssertTraits
          | CalcitSyntax::UnsafeCoerce
          | CalcitSyntax::ParseCirruEdnAs
          | CalcitSyntax::TryParseCirruEdnAs
          | CalcitSyntax::DecodeMapAs
          | CalcitSyntax::TryDecodeMapAs
          | CalcitSyntax::EncodeMapAs
          | CalcitSyntax::DynBox
          | CalcitSyntax::AnyDowncast
          | CalcitSyntax::AnyBox,
          _,
        )) => items.get(1).and_then(|value| find_unsupported_wasm_runtime_construct(value, label)),
        Some(Calcit::Syntax(CalcitSyntax::Match, _)) => {
          if let Some(scrutinee) = items.get(1)
            && let Some(err) = find_unsupported_wasm_runtime_construct(scrutinee, label)
          {
            return Some(err);
          }
          if items.len() == 4
            && matches!(items.get(2), Some(Calcit::EnumDef(_)))
            && let Some(Calcit::List(branches)) = items.get(3)
          {
            for branch in branches.iter() {
              if let Calcit::List(parts) = branch
                && parts.len() >= 2
              {
                let body: Vec<Calcit> = parts.iter().skip(1).cloned().collect();
                if let Some(err) = find_unsupported_wasm_runtime_construct_in_body(&body, label) {
                  return Some(err);
                }
              } else if let Some(err) = find_unsupported_wasm_runtime_construct(branch, label) {
                return Some(err);
              }
            }
            return None;
          }
          for branch in items.iter().skip(2) {
            if let Calcit::List(parts) = branch
              && parts.len() >= 2
            {
              let body: Vec<Calcit> = parts.iter().skip(1).cloned().collect();
              if let Some(err) = find_unsupported_wasm_runtime_construct_in_body(&body, label) {
                return Some(err);
              }
            } else if let Some(err) = find_unsupported_wasm_runtime_construct(branch, label) {
              return Some(err);
            }
          }
          None
        }
        Some(Calcit::Proc(CalcitProc::FormatToLisp)) => {
          if items.len() == 2
            && let Calcit::List(quoted) = items[1]
            && matches!(quoted.first(), Some(Calcit::Syntax(CalcitSyntax::Quote, _)))
          {
            return None;
          }
          Some(format!(
            "E_WASM_TARGET: {label}: unsupported runtime format-to-lisp in WASM: requires a statically quoted expression"
          ))
        }
        Some(Calcit::Import(import)) if import.ns.as_ref() == "calcit.core" && import.def.as_ref() == "format-to-lisp" => {
          if items.len() == 2
            && let Calcit::List(quoted) = items[1]
            && matches!(quoted.first(), Some(Calcit::Syntax(CalcitSyntax::Quote, _)))
          {
            return None;
          }
          Some(format!(
            "E_WASM_TARGET: {label}: unsupported runtime format-to-lisp in WASM: requires a statically quoted expression"
          ))
        }
        Some(Calcit::Proc(
          CalcitProc::NativeStructNew
          | CalcitProc::NativeEnumNew
          | CalcitProc::NativeUnionNew
          | CalcitProc::NativeTraitNew
          | CalcitProc::NativeImplNew,
        )) => None,
        _ => items
          .into_iter()
          .find_map(|item| find_unsupported_wasm_runtime_construct(item, label)),
      }
    }
    Calcit::Map(map) => map.iter().find_map(|(k, v)| {
      find_unsupported_wasm_runtime_construct(k, label).or_else(|| find_unsupported_wasm_runtime_construct(v, label))
    }),
    Calcit::Set(set) => set.iter().find_map(|item| find_unsupported_wasm_runtime_construct(item, label)),
    _ => None,
  }
}

pub(super) fn def_uses_ffi_resource(compiled: &program::CompiledDef) -> bool {
  let mut visited = HashSet::new();
  if annotation_contains_ffi_resource(compiled.schema.as_ref(), &mut visited) {
    return true;
  }
  if let Some(type_def) = crate::wasm::host::calcit::type_annotation::resolve_type_def_from_code(&compiled.preprocessed_code) {
    match type_def {
      Calcit::StructDef(struct_def) => {
        return struct_def
          .field_types
          .iter()
          .any(|field| annotation_contains_ffi_resource(field, &mut visited));
      }
      Calcit::EnumDef(enum_def) => {
        return enum_def.variants().iter().any(|variant| {
          variant
            .payload_types()
            .iter()
            .any(|payload| annotation_contains_ffi_resource(payload, &mut visited))
        });
      }
      Calcit::UnionDef(union_def) => {
        if let Ok(members) = union_def.checked_members() {
          return members
            .iter()
            .any(|member| annotation_contains_ffi_resource(&member.annotation, &mut visited));
        }
        return union_def
          .members()
          .iter()
          .any(|member| annotation_contains_ffi_resource(member, &mut visited));
      }
      _ => {}
    }
  }
  false
}

pub(super) fn validate_wasm_target_in_program(
  program_data: &program::CompiledProgram,
  init_ns: &str,
  init_def: &str,
  target: WasmTarget,
  world: WasiWorld,
) -> Result<(), String> {
  for namespace in deterministic_namespace_order(program_data, None) {
    let Some(file) = program_data.get(namespace.as_str()) else {
      continue;
    };
    for (definition, compiled) in deterministic_definition_order(file) {
      if program::lookup_def_ffi(&namespace, definition)
        .as_ref()
        .is_some_and(|ffi| crate::wasm::host::js_ffi_source::parse_js_source(ffi).ok().flatten().is_some())
      {
        return Err(format!(
          "E_WASM_UNSUPPORTED_JS_FFI: `{namespace}/{definition}` has a JavaScript implementation; WASM cannot lower this definition"
        ));
      }
      let mut visited = HashSet::new();
      let self_ref = CalcitTypeAnnotation::TypeRef(Arc::from(format!("{namespace}/{definition}")), Arc::new(vec![]));
      if let Some((union_name, member_name)) = find_external_object_union_in_annotation(&self_ref, &mut visited)
        .or_else(|| find_external_object_union_in_annotation(compiled.schema.as_ref(), &mut visited))
        .or_else(|| find_external_object_union_in_expr(&compiled.preprocessed_code, &mut visited))
      {
        return Err(format!(
          "E_WASM_UNSUPPORTED_JS_FFI: `{namespace}/{definition}` uses union `{union_name}` with external-object host trait member `{member_name}`; WASM/WASI cannot lower JavaScript host handles"
        ));
      }
      if def_uses_ffi_resource(compiled) {
        return Err(format!(
          "E_WASM_UNSUPPORTED_FFI_RESOURCE: `{namespace}/{definition}` uses native `FfiResource`; WASM/WASI cannot lower native resource-v1 handles"
        ));
      }
    }
  }
  validate_reachable_wasm_runtime_constructs(program_data, init_ns, init_def, target)?;
  if target == WasmTarget::Core {
    return Ok(());
  }

  for ns in deterministic_namespace_order(program_data, None) {
    let file_info = program_data
      .get(ns.as_str())
      .expect("ordered namespace must remain in the compiled program");
    for (def_name, compiled) in deterministic_definition_order(file_info) {
      if compiled.kind != program::CompiledDefKind::Fn {
        continue;
      }
      if is_wasm_import_def(&compiled.preprocessed_code) {
        let allowed_http_import = world == WasiWorld::Http
          && parse_wasm_import_def(&compiled.preprocessed_code)
            .is_some_and(|(module, _, _)| http_proxy::is_wasi_http_db_module(&module) || module == http_outgoing::MODULE);
        if !allowed_http_import {
          return Err(format!(
            "E_WASM_CAPABILITY: `{ns}/{def_name}` declares a custom WASM import; the `wasi` target only permits registered capabilities"
          ));
        }
      }
      if def_name.as_ref() == "_start" {
        return Err("E_WASM_TARGET: `_start` is reserved for the generated WASI command entry".into());
      }
    }
  }

  if world == WasiWorld::Http {
    return http_proxy::validate_wasi_http_target_in_program(program_data, init_ns, init_def);
  }

  let qualified_init = format!("{init_ns}/{init_def}");
  let compiled_init = program_data
    .get(init_ns)
    .and_then(|file| file.defs.get(init_def))
    .ok_or_else(|| format!("E_WASM_TARGET: command entry `{qualified_init}` was not compiled"))?;
  let (args, _) = extract_fn_parts(&compiled_init.preprocessed_code)
    .map_err(|reason| format!("E_WASM_TARGET: command entry `{qualified_init}` is not a function: {reason}"))?;
  let (init_arity, _) = compute_fn_arity(&args);
  if init_arity != 0 {
    return Err(format!(
      "E_WASM_TARGET: WASI command entry `{qualified_init}` must take no arguments, got {init_arity}"
    ));
  }
  Ok(())
}

pub(super) fn validate_wasm_command_component_in_program(
  program_data: &program::CompiledProgram,
  init_ns: &str,
  init_def: &str,
) -> Result<(), String> {
  for namespace in deterministic_namespace_order(program_data, None) {
    let file = program_data.get(namespace.as_str()).expect("ordered namespace must exist");
    for (name, compiled) in deterministic_definition_order(file) {
      if is_wasm_export_def(&compiled.preprocessed_code) {
        return Err(format!(
          "E_WASI_COMMAND_EXPORT: `{namespace}/{name}` declares a generic Component export; `calcit wasi --boundary component` only exports `wasi:cli/run@0.3.1`"
        ));
      }
    }
  }
  let qualified_init = format!("{init_ns}/{init_def}");
  let signature = program_data
    .get(init_ns)
    .and_then(|file| file.defs.get(init_def))
    .and_then(|compiled| compiled.schema.resolve_to_fn())
    .ok_or_else(|| format!("E_WASI_COMMAND_ENTRY: `{qualified_init}` needs an explicit function schema returning Unit"))?;
  if !matches!(signature.return_type.as_ref(), CalcitTypeAnnotation::Unit) {
    return Err(format!(
      "E_WASI_COMMAND_ENTRY: `{qualified_init}` must return Unit; other results cannot be silently discarded"
    ));
  }
  Ok(())
}

#[cfg(test)]
pub(super) fn reject_reachable_wasi_command_dependencies(
  functions: &[CompiledFn],
  num_imports: u32,
  entry_index: u32,
  unsupported: &HashMap<u32, (String, String)>,
) -> Result<(), String> {
  reject_reachable_wasm_dependencies(functions, num_imports, entry_index, unsupported, &HashMap::new(), true)
}

pub(super) fn reject_reachable_wasm_dependencies(
  functions: &[CompiledFn],
  num_imports: u32,
  entry_index: u32,
  unsupported: &HashMap<u32, (String, String)>,
  function_values: &HashMap<u32, HashSet<u32>>,
  wasi_command: bool,
) -> Result<(), String> {
  let mut pending = vec![entry_index];
  let mut visited = HashSet::new();
  while let Some(index) = pending.pop() {
    if !visited.insert(index) {
      continue;
    }
    if let Some((definition, reason)) = unsupported.get(&index) {
      let code = if !wasi_command {
        "E_WASM_TARGET"
      } else if reason.starts_with("E_WASI_HTTP_CAPABILITY:") {
        "E_WASI_HTTP_CAPABILITY"
      } else if reason.starts_with("E_WASI_COMMAND_CAPABILITY:") {
        "E_WASI_COMMAND_CAPABILITY"
      } else {
        "E_WASI_COMMAND_DEPENDENCY"
      };
      return Err(format!("{code}: reachable `{definition}` cannot compile: {reason}"));
    }
    if index < num_imports {
      continue;
    }
    if let Some(references) = function_values.get(&index) {
      pending.extend(references.iter().copied());
    }
    let function = functions
      .get((index - num_imports) as usize)
      .ok_or_else(|| format!("E_WASI_COMMAND_DEPENDENCY: missing function index {index}"))?;
    for instruction in &function.instructions {
      if let Instruction::Call(callee) = instruction {
        pending.push(*callee);
      }
    }
  }
  Ok(())
}

/// Replace unreachable non-exported function bodies with `unreachable` in WASI Components.
pub(super) fn prune_unreachable_wasi_component_fns(functions: &mut [CompiledFn], num_imports: u32, entry_index: u32) {
  let mut pending = vec![entry_index];
  for (i, func) in functions.iter().enumerate() {
    if func.export_name.is_some() {
      pending.push(num_imports + i as u32);
    }
  }
  let mut reachable = HashSet::new();
  while let Some(index) = pending.pop() {
    if !reachable.insert(index) || index < num_imports {
      continue;
    }
    let Some(func) = functions.get((index - num_imports) as usize) else {
      continue;
    };
    for instr in &func.instructions {
      if let Instruction::Call(callee) = instr {
        pending.push(*callee);
      }
    }
  }
  for (i, func) in functions.iter_mut().enumerate() {
    if !reachable.contains(&(num_imports + i as u32)) {
      func.locals.clear();
      func.instructions = vec![Instruction::Unreachable];
    }
  }
}

pub(super) fn expr_uses_wasi_trap(expr: &Calcit) -> bool {
  match expr {
    Calcit::List(xs) => {
      let callee = match xs.first() {
        Some(Calcit::Syntax(CalcitSyntax::CallSpread, _)) => xs.get(1),
        head => head,
      };
      matches!(
        callee,
        Some(Calcit::Proc(
          CalcitProc::Raise | CalcitProc::Unreachable | CalcitProc::NativeUnreachable
        ))
      ) || xs.iter().any(expr_uses_wasi_trap)
    }
    Calcit::Fn { info, .. } => info.body.iter().any(expr_uses_wasi_trap),
    _ => false,
  }
}

pub(super) fn expr_uses_wasi_stdio(expr: &Calcit) -> bool {
  match expr {
    Calcit::List(xs) => {
      let writes = match xs.first() {
        Some(Calcit::Symbol { sym, .. }) => matches!(sym.as_ref(), "println" | "eprintln" | "echo"),
        Some(Calcit::Registered(name)) => matches!(name.as_ref(), "println" | "eprintln" | "echo"),
        Some(Calcit::Import(import)) => {
          import.ns.as_ref() == "calcit.core" && matches!(import.def.as_ref(), "println" | "eprintln" | "echo")
        }
        _ => false,
      };
      writes || xs.iter().any(expr_uses_wasi_stdio)
    }
    Calcit::Fn { info, .. } => info.body.iter().any(expr_uses_wasi_stdio),
    _ => false,
  }
}

pub(super) fn expr_uses_wasi_file(expr: &Calcit) -> bool {
  match expr {
    Calcit::List(xs) => xs.iter().any(expr_uses_wasi_file),
    Calcit::Fn { info, .. } => info.body.iter().any(expr_uses_wasi_file),
    Calcit::Proc(
      CalcitProc::NativeFsReadText | CalcitProc::NativeFsWriteText | CalcitProc::NativeFsReadBytes | CalcitProc::NativeFsWriteBytes,
    ) => true,
    Calcit::Import(CalcitImport { ns, def, .. }) => {
      ns.as_ref() == "calcit.core"
        && matches!(
          def.as_ref(),
          "fs-path:read-text" | "fs-path:write-text" | "fs-path:read-bytes" | "fs-path:write-bytes"
        )
    }
    Calcit::Method(name, MethodKind::Invoke(receiver)) => {
      matches!(name.as_ref(), "read-text" | "write-text!" | "read-bytes" | "write-bytes!")
        && matches!(receiver.as_ref(), CalcitTypeAnnotation::TypeRef(type_name, _) if type_name.as_ref() == "calcit.core/FsPath")
    }
    _ => false,
  }
}

pub(super) fn expr_uses_wasi_read_dir(expr: &Calcit) -> bool {
  match expr {
    Calcit::List(xs) => xs.iter().any(expr_uses_wasi_read_dir),
    Calcit::Fn { info, .. } => info.body.iter().any(expr_uses_wasi_read_dir),
    Calcit::Proc(CalcitProc::NativeFsReadDir) => true,
    Calcit::Import(CalcitImport { ns, def, .. }) => {
      ns.as_ref() == "calcit.core" && matches!(def.as_ref(), "fs-path:read-dir" | "fs-path:walk-dir" | "try-read-dir")
    }
    Calcit::Method(name, MethodKind::Invoke(receiver)) => {
      name.as_ref() == "read-dir"
        && matches!(receiver.as_ref(), CalcitTypeAnnotation::TypeRef(type_name, _) if type_name.as_ref() == "calcit.core/FsPath")
    }
    _ => false,
  }
}

pub(super) fn expr_uses_wasi_clocks(expr: &Calcit) -> bool {
  match expr {
    Calcit::List(xs) => xs.iter().any(expr_uses_wasi_clocks),
    Calcit::Fn { info, .. } => info.body.iter().any(expr_uses_wasi_clocks),
    Calcit::Proc(CalcitProc::UnixTimeMs | CalcitProc::MonotonicTimeMs) => true,
    Calcit::Import(CalcitImport { ns, def, .. }) => {
      ns.as_ref() == "calcit.core" && matches!(def.as_ref(), "unix-time-ms" | "monotonic-time-ms")
    }
    _ => false,
  }
}

pub(super) fn expr_uses_wasi_wait(expr: &Calcit) -> bool {
  match expr {
    Calcit::List(xs) => xs.iter().any(expr_uses_wasi_wait),
    Calcit::Fn { info, .. } => info.body.iter().any(expr_uses_wasi_wait),
    Calcit::Proc(CalcitProc::NativeWaitMs) => true,
    Calcit::Import(CalcitImport { ns, def, .. }) => ns.as_ref() == "calcit.core" && def.as_ref() == "wait-ms",
    _ => false,
  }
}

pub(super) fn expr_uses_wasi_random(expr: &Calcit) -> bool {
  match expr {
    Calcit::List(xs) => xs.iter().any(expr_uses_wasi_random),
    Calcit::Fn { info, .. } => info.body.iter().any(expr_uses_wasi_random),
    Calcit::Proc(CalcitProc::NativeSecureRandomBytes) => true,
    Calcit::Import(CalcitImport { ns, def, .. }) => ns.as_ref() == "calcit.core" && def.as_ref() == "secure-random-bytes",
    _ => false,
  }
}

pub(super) fn validate_stdin_boundary(
  program_data: &program::CompiledProgram,
  init_ns: &str,
  init_def: &str,
  target: WasmTarget,
  boundary: WasmBoundary,
  world: WasiWorld,
) -> Result<(), String> {
  if target == WasmTarget::Wasi
    && boundary == WasmBoundary::Component
    && world == WasiWorld::Http
    && reachable_wasi_effect(program_data, init_ns, init_def, expr_uses_wasi_stdin)
  {
    return Err("E_WASI_HTTP_CAPABILITY: `read-stdin-text` is not supported in `--world http` (`wasi:http/proxy`)".into());
  }
  if (target != WasmTarget::Wasi || boundary != WasmBoundary::Component)
    && reachable_wasi_effect(program_data, init_ns, init_def, expr_uses_wasi_stdin)
  {
    return Err("E_WASI_COMMAND_CAPABILITY: read-stdin-text requires `calcit wasi --boundary component`".into());
  }
  Ok(())
}

pub(super) fn expr_uses_wasi_stdin(expr: &Calcit) -> bool {
  match expr {
    Calcit::List(xs) => xs.iter().any(expr_uses_wasi_stdin),
    Calcit::Fn { info, .. } => info.body.iter().any(expr_uses_wasi_stdin),
    Calcit::Proc(CalcitProc::NativeReadStdinText) => true,
    Calcit::Import(CalcitImport { ns, def, .. }) => ns.as_ref() == "calcit.core" && def.as_ref() == "read-stdin-text",
    _ => false,
  }
}

pub(super) fn reachable_wasi_effect(
  program_data: &program::CompiledProgram,
  init_ns: &str,
  init_def: &str,
  uses_effect: fn(&Calcit) -> bool,
) -> bool {
  let definitions = program_data
    .iter()
    .flat_map(|(namespace, file)| {
      file
        .defs
        .iter()
        .map(move |(def_name, definition)| (definition.def_id, (namespace.as_ref(), def_name.as_ref(), definition)))
    })
    .collect::<HashMap<_, _>>();
  let Some(entry) = program_data.get(init_ns).and_then(|file| file.defs.get(init_def)) else {
    return false;
  };
  let mut pending = vec![entry.def_id];
  let mut visited = HashSet::new();
  while let Some(id) = pending.pop() {
    if !visited.insert(id) {
      continue;
    }
    let Some((namespace, def_name, definition)) = definitions.get(&id) else {
      continue;
    };
    if (*namespace != "calcit.core" || def_name.starts_with("&calcit:test:")) && uses_effect(&definition.preprocessed_code) {
      return true;
    }
    pending.extend(definition.deps.iter().copied());
  }
  false
}

pub(super) fn wasi_component_stdin_imports() -> Vec<HostImport> {
  [
    ("read-via-stream", vec![ValType::I32], vec![]),
    (
      "[async-lower][stream-read-0]read-via-stream",
      vec![ValType::I32; 3],
      vec![ValType::I32],
    ),
    ("[stream-drop-readable-0]read-via-stream", vec![ValType::I32], vec![]),
    ("[future-read-1]read-via-stream", vec![ValType::I32; 2], vec![ValType::I32]),
    ("[future-drop-readable-1]read-via-stream", vec![ValType::I32], vec![]),
  ]
  .into_iter()
  .map(|(name, params, results)| HostImport {
    module: "wasi:cli/stdin@0.3.1".into(),
    name: name.into(),
    params,
    results,
  })
  .collect()
}

pub(super) fn wasi_component_fs_common_imports() -> Vec<HostImport> {
  vec![
    HostImport {
      module: "wasi:filesystem/preopens@0.3.1".into(),
      name: "get-directories".into(),
      params: vec![ValType::I32],
      results: vec![],
    },
    HostImport {
      module: "wasi:filesystem/types@0.3.1".into(),
      name: "[resource-drop]descriptor".into(),
      params: vec![ValType::I32],
      results: vec![],
    },
    HostImport {
      module: "wasi:filesystem/types@0.3.1".into(),
      name: "[async-lower][method]descriptor.open-at".into(),
      params: vec![ValType::I32, ValType::I32],
      results: vec![ValType::I32],
    },
  ]
}

pub(super) fn wasi_component_file_imports() -> Vec<HostImport> {
  // Keep descriptors, streams, and futures below the FsPath Result boundary.
  // WIT counts the write stream as slot 0, so its returned future is slot 1.
  let mut imports = wasi_component_fs_common_imports();
  imports.extend([
    HostImport {
      module: "wasi:filesystem/types@0.3.1".into(),
      name: "[method]descriptor.read-via-stream".into(),
      params: vec![ValType::I32, ValType::I64, ValType::I32],
      results: vec![],
    },
    HostImport {
      module: "wasi:filesystem/types@0.3.1".into(),
      name: "[async-lower][stream-read-0][method]descriptor.read-via-stream".into(),
      params: vec![ValType::I32; 3],
      results: vec![ValType::I32],
    },
    HostImport {
      module: "wasi:filesystem/types@0.3.1".into(),
      name: "[stream-drop-readable-0][method]descriptor.read-via-stream".into(),
      params: vec![ValType::I32],
      results: vec![],
    },
    HostImport {
      module: "wasi:filesystem/types@0.3.1".into(),
      name: "[future-read-1][method]descriptor.read-via-stream".into(),
      params: vec![ValType::I32; 2],
      results: vec![ValType::I32],
    },
    HostImport {
      module: "wasi:filesystem/types@0.3.1".into(),
      name: "[future-drop-readable-1][method]descriptor.read-via-stream".into(),
      params: vec![ValType::I32],
      results: vec![],
    },
    HostImport {
      module: "wasi:filesystem/types@0.3.1".into(),
      name: "[stream-new-0][method]descriptor.write-via-stream".into(),
      params: vec![],
      results: vec![ValType::I64],
    },
    HostImport {
      module: "wasi:filesystem/types@0.3.1".into(),
      name: "[stream-write-0][method]descriptor.write-via-stream".into(),
      params: vec![ValType::I32; 3],
      results: vec![ValType::I32],
    },
    HostImport {
      module: "wasi:filesystem/types@0.3.1".into(),
      name: "[stream-drop-writable-0][method]descriptor.write-via-stream".into(),
      params: vec![ValType::I32],
      results: vec![],
    },
    HostImport {
      module: "wasi:filesystem/types@0.3.1".into(),
      name: "[method]descriptor.write-via-stream".into(),
      params: vec![ValType::I32, ValType::I32, ValType::I64],
      results: vec![ValType::I32],
    },
    HostImport {
      module: "wasi:filesystem/types@0.3.1".into(),
      name: "[future-read-1][method]descriptor.write-via-stream".into(),
      params: vec![ValType::I32; 2],
      results: vec![ValType::I32],
    },
    HostImport {
      module: "wasi:filesystem/types@0.3.1".into(),
      name: "[future-drop-readable-1][method]descriptor.write-via-stream".into(),
      params: vec![ValType::I32],
      results: vec![],
    },
  ]);
  imports
}

pub(super) fn wasi_component_read_dir_imports() -> Vec<HostImport> {
  vec![
    HostImport {
      module: "wasi:filesystem/types@0.3.1".into(),
      name: "[method]descriptor.read-directory".into(),
      params: vec![ValType::I32, ValType::I32],
      results: vec![],
    },
    HostImport {
      module: "wasi:filesystem/types@0.3.1".into(),
      name: "[async-lower][stream-read-0][method]descriptor.read-directory".into(),
      params: vec![ValType::I32; 3],
      results: vec![ValType::I32],
    },
    HostImport {
      module: "wasi:filesystem/types@0.3.1".into(),
      name: "[stream-drop-readable-0][method]descriptor.read-directory".into(),
      params: vec![ValType::I32],
      results: vec![],
    },
    HostImport {
      module: "wasi:filesystem/types@0.3.1".into(),
      name: "[future-read-1][method]descriptor.read-directory".into(),
      params: vec![ValType::I32; 2],
      results: vec![ValType::I32],
    },
    HostImport {
      module: "wasi:filesystem/types@0.3.1".into(),
      name: "[future-drop-readable-1][method]descriptor.read-directory".into(),
      params: vec![ValType::I32],
      results: vec![],
    },
  ]
}
