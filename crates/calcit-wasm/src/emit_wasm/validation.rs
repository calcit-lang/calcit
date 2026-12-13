use super::*;

pub fn validate_wasm_target(init_ns: &str, init_def: &str, target: WasmTarget) -> Result<(), String> {
  validate_wasm_target_with_world(init_ns, init_def, target, WasiWorld::Command)
}

pub fn validate_wasm_target_with_world(init_ns: &str, init_def: &str, target: WasmTarget, world: WasiWorld) -> Result<(), String> {
  validate_wasm_target_with_options(init_ns, init_def, target, world, false)
}

pub fn validate_wasm_target_with_options(
  init_ns: &str,
  init_def: &str,
  target: WasmTarget,
  world: WasiWorld,
  emit_core: bool,
) -> Result<(), String> {
  let program_data = program::clone_compiled_program_snapshot()?;
  validate_wasm_target_in_program_with_emit_core(&program_data, init_ns, init_def, target, world, emit_core)
}

pub fn validate_perceus_target_in_program(
  program_data: &program::CompiledProgram,
  reachable_namespaces: &HashSet<String>,
  init_ns: &str,
  init_def: &str,
  is_wasi: bool,
) -> Result<(), String> {
  for namespace in deterministic_namespace_order(program_data, None) {
    if matches!(namespace.as_str(), "calcit.core" | "calcit.internal") || !reachable_namespaces.contains(namespace.as_str()) {
      continue;
    }
    let Some(file) = program_data.get(namespace.as_str()) else {
      continue;
    };
    for (definition, compiled) in deterministic_definition_order(file) {
      if program::lookup_def_ffi(&namespace, definition)
        .as_ref()
        .is_some_and(|ffi| calcit_core::js_ffi_source::parse_js_source(ffi).ok().flatten().is_some())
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
  let target = if is_wasi { WasmTarget::Wasi } else { WasmTarget::Core };
  if target == WasmTarget::Core {
    if reachable_wasi_effect(program_data, init_ns, init_def, expr_uses_wasi_clocks) {
      return Err("E_WASM_CAPABILITY: process clocks are unavailable for the core WASM target".into());
    }
    if reachable_wasi_effect(program_data, init_ns, init_def, expr_uses_wasi_wait) {
      return Err("E_WASM_CAPABILITY: wait-ms is unavailable for the core WASM target".into());
    }
    if reachable_wasi_effect(program_data, init_ns, init_def, expr_uses_wasi_random) {
      return Err("E_WASM_CAPABILITY: secure-random-bytes is unavailable for the core WASM target".into());
    }
    if reachable_wasi_effect(program_data, init_ns, init_def, expr_uses_wasi_read_dir) {
      return Err("E_WASM_CAPABILITY: filesystem directory reads are unavailable for the core WASM target".into());
    }
    if reachable_wasi_effect(program_data, init_ns, init_def, expr_uses_wasi_file) {
      return Err("E_WASM_CAPABILITY: filesystem effects are unavailable for the core WASM target".into());
    }
    if reachable_wasi_effect(program_data, init_ns, init_def, expr_uses_wasi_stdin) {
      return Err("E_WASM_CAPABILITY: host stdin reads are unavailable for the core WASM target".into());
    }
    if reachable_wasi_effect(program_data, init_ns, init_def, expr_uses_wasi_env) {
      return Err("E_WASM_CAPABILITY: process environment variables are unavailable for the core WASM target".into());
    }
  }
  validate_reachable_wasm_runtime_constructs(program_data, init_ns, init_def, target)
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
  validate_wasm_boundary_with_options(target, boundary, world, false, init_ns, init_def)
}

pub fn validate_wasm_boundary_with_options(
  target: WasmTarget,
  boundary: WasmBoundary,
  world: WasiWorld,
  emit_core: bool,
  init_ns: &str,
  init_def: &str,
) -> Result<(), String> {
  if emit_core && target != WasmTarget::Wasi {
    return Err("E_WASI_EMIT_CORE: `--emit-core` is only supported for `calcit wasi`".into());
  }
  if emit_core && boundary != WasmBoundary::Component {
    return Err("E_WASI_EMIT_CORE: `--emit-core` requires `--boundary component`".into());
  }
  let program_data = program::clone_compiled_program_snapshot()?;
  validate_stdin_boundary(&program_data, init_ns, init_def, target, boundary, world)?;
  if target == WasmTarget::Wasi {
    match (world, boundary) {
      (WasiWorld::Http, WasmBoundary::Native) => {
        return Err("E_WASI_WORLD: `--world http` requires `--boundary component`; WASI Preview 1 has no HTTP proxy world".into());
      }
      (WasiWorld::Realtime, WasmBoundary::Native) => {
        return Err(
          "E_WASI_WORLD: `--world realtime` requires `--boundary component`; WASI Preview 1 has no realtime component world".into(),
        );
      }
      (WasiWorld::Http, WasmBoundary::Component) => {
        let _ = http_proxy::validate_wasi_http_component_in_program(&program_data, init_ns, init_def, emit_core)?;
      }
      (WasiWorld::Command, WasmBoundary::Component) => {
        let _ = validate_wasm_command_component_in_program(&program_data, init_ns, init_def, emit_core)?;
      }
      (WasiWorld::Realtime, WasmBoundary::Component) => {
        let (fn_defs, fn_index) = collect_component_fn_defs_for_validation(&program_data, Some(init_ns))?;
        if emit_core {
          collect_component_import_adapters(&program_data)?;
        }
        let adapters = collect_component_export_adapters(&program_data, &fn_defs, &fn_index)?;
        realtime_server::validate_wasi_realtime_component_in_program(&program_data, init_ns, emit_core, &adapters)?;
      }
      (WasiWorld::Command, WasmBoundary::Native) => {}
    }
    return Ok(());
  }
  if boundary == WasmBoundary::Native {
    return Ok(());
  }
  let (fn_defs, fn_index) = collect_component_fn_defs_for_validation(&program_data, None)?;
  collect_component_import_adapters(&program_data)?;
  collect_component_export_adapters(&program_data, &fn_defs, &fn_index)?;
  Ok(())
}

type ValidationFnDefs = Vec<(String, String, CalcitFnArgs, Vec<Calcit>)>;

fn collect_component_fn_defs_for_validation(
  program_data: &program::CompiledProgram,
  package_filter: Option<&str>,
) -> Result<(ValidationFnDefs, HashMap<String, u32>), String> {
  let mut fn_defs = Vec::new();
  for namespace in deterministic_namespace_order(program_data, None) {
    if let Some(init_ns) = package_filter
      && !realtime_server::same_package(namespace.as_str(), init_ns)
    {
      continue;
    }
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
  Ok((fn_defs, fn_index))
}

pub(super) fn find_external_object_union_in_union_def(
  union_def: &calcit_core::calcit::CalcitUnionDef,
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
    if member.kind == calcit_core::calcit::union_def::UnionMemberKind::ExternalObject {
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
    | CalcitTypeAnnotation::Ref(inner, _)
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
    | CalcitTypeAnnotation::Ref(inner, _)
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
    let unsupported = if matches!(compiled.kind, program::CompiledDefKind::Value | program::CompiledDefKind::LazyValue) {
      find_unsupported_wasm_runtime_construct_in_top_level_value(&compiled.preprocessed_code, &label, target)
    } else {
      find_unsupported_wasm_runtime_construct_for_target(&compiled.preprocessed_code, &label, target)
    };
    if let Some(err) = unsupported {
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

fn is_top_level_struct_or_enum_def(expr: &Calcit, expected_enum: bool) -> bool {
  match expr {
    Calcit::StructDef(_) => !expected_enum,
    Calcit::EnumDef(_) => expected_enum,
    Calcit::List(items) => matches!(
      items.first(),
      Some(Calcit::Proc(proc))
        if (!expected_enum && *proc == CalcitProc::NativeStructNew)
          || (expected_enum && *proc == CalcitProc::NativeEnumNew)
    ),
    _ => false,
  }
}

fn find_unsupported_wasm_runtime_construct_in_top_level_value(expr: &Calcit, label: &str, target: WasmTarget) -> Option<String> {
  if let Calcit::List(items) = expr {
    match items.first() {
      Some(Calcit::Syntax(CalcitSyntax::Defref, _)) => {
        return items
          .get(2)
          .and_then(|init| find_unsupported_wasm_runtime_construct_for_target(init, label, target));
      }
      Some(Calcit::Proc(
        CalcitProc::NativeStructNew | CalcitProc::NativeEnumNew | CalcitProc::NativeUnionNew | CalcitProc::NativeTraitNew,
      )) => {
        return None;
      }
      Some(Calcit::Proc(CalcitProc::NativeImplNew)) => {
        return items
          .iter()
          .skip(1)
          .find_map(|item| find_unsupported_wasm_runtime_construct_for_target(item, label, target));
      }
      Some(Calcit::Proc(proc @ (CalcitProc::NativeStructImplTraits | CalcitProc::NativeEnumImplTraits))) => {
        let expected_enum = *proc == CalcitProc::NativeEnumImplTraits;
        let Some(target_def) = items.get(1) else {
          return Some(format!(
            "E_WASM_TARGET: {label} uses `{proc}` without a top-level nominal definition; attach traits statically with `(:impls ...)` and `defimpl`"
          ));
        };
        if !is_top_level_struct_or_enum_def(target_def, expected_enum) {
          return find_unsupported_wasm_runtime_construct_for_target(target_def, label, target).or_else(|| {
            Some(format!(
              "E_WASM_TARGET: {label} uses dynamic `{proc}`, which is not supported on WASM/WASI; attach traits statically at top level with `(:impls ...)` and `defimpl`"
            ))
          });
        }
        return items
          .iter()
          .skip(2)
          .find_map(|item| find_unsupported_wasm_runtime_construct_for_target(item, label, target));
      }
      _ => {}
    }
  }
  find_unsupported_wasm_runtime_construct_for_target(expr, label, target)
}

pub(super) fn find_unsupported_wasm_runtime_construct_in_body(exprs: &[Calcit], label: &str, target: WasmTarget) -> Option<String> {
  let executable = exprs
    .iter()
    .filter(|expr| !calcit_core::builtins::syntax::is_function_metadata_hint(expr))
    .collect::<Vec<_>>();
  for (idx, expr) in executable.iter().enumerate() {
    let is_last = idx + 1 == executable.len();
    if !is_last && is_quoted_leaf(expr) {
      continue;
    }
    if let Some(err) = find_unsupported_wasm_runtime_construct_for_target(expr, label, target) {
      return Some(err);
    }
  }
  None
}

#[cfg(test)]
pub(super) fn find_unsupported_wasm_runtime_construct(expr: &Calcit, label: &str) -> Option<String> {
  find_unsupported_wasm_runtime_construct_for_target(expr, label, WasmTarget::Core)
}

pub(super) fn find_unsupported_wasm_runtime_construct_for_target(expr: &Calcit, label: &str, target: WasmTarget) -> Option<String> {
  match expr {
    Calcit::Syntax(syn @ (CalcitSyntax::Try | CalcitSyntax::JsCast | CalcitSyntax::TryJsCast | CalcitSyntax::TryJs), _) => {
      if *syn == CalcitSyntax::Try {
        Some(format!(
          "E_WASM_UNSUPPORTED_TRY: {label} uses `try`, which is not supported on WASM/WASI; return nominal `Result` (`Result :ok` / `Result :err` with `match`) or `Option` for recoverable errors and reserve `raise` for unrecoverable traps"
        ))
      } else {
        Some(format!(
          "E_WASM_UNSUPPORTED_JS_FFI: {label} uses `{syn}`, which is not supported on WASM/WASI"
        ))
      }
    }
    Calcit::Syntax(
      syn @ (CalcitSyntax::Eval
      | CalcitSyntax::Macroexpand
      | CalcitSyntax::Macroexpand1
      | CalcitSyntax::MacroexpandAll
      | CalcitSyntax::Gensym),
      _,
    ) => Some(format!(
      "E_WASM_TARGET: {label} uses native-only syntax `{syn}`, which is not supported on WASM/WASI; expand code at compile time with `defmacro` instead"
    )),
    Calcit::Syntax(syn @ (CalcitSyntax::Quote | CalcitSyntax::Quasiquote), _) => Some(format!(
      "E_WASM_TARGET: {label}: unsupported runtime {syn} value in WASM; use compile-time macros (`defmacro`) or Static Core data (`Tag`, `Struct`, `Enum`) instead"
    )),
    Calcit::Syntax(CalcitSyntax::Defref, _) => Some(format!(
      "E_WASM_TARGET: {label} uses local `defref`, which is not supported on WASM/WASI; declare `defref` only at top level for module state or pass immutable values across pure functions"
    )),
    Calcit::CirruQuote(_) => Some(format!(
      "E_WASM_TARGET: {label} uses runtime `CirruQuote` AST data, which is not supported on WASM/WASI; use compile-time macros (`defmacro`) or Static Core data (`try-parse-cirru-edn-as`, `Struct`, `Enum`) instead"
    )),
    Calcit::Proc(CalcitProc::Ref) if target == WasmTarget::Wasi => Some(format!(
      "E_WASM_TARGET: {label} uses local mutable `ref`, which is not supported in the WASI microservice profile; pass immutable values across pure functions or use top-level `defref` for module state"
    )),
    Calcit::Proc(proc @ (CalcitProc::AddWatch | CalcitProc::RemoveWatch)) if target == WasmTarget::Wasi => Some(format!(
      "E_WASM_TARGET: {label}: unsupported proc in WASM: {proc}; WASI state does not support runtime ref watchers"
    )),
    Calcit::Proc(CalcitProc::RegisterCalcitBuiltinImpls) => Some(format!(
      "E_WASM_TARGET: {label}: runtime builtin impl registration must be eliminated before WASM codegen"
    )),
    Calcit::Proc(CalcitProc::NativeEnumValidate) => {
      Some(format!("E_WASM_TARGET: {label}: runtime enum validation is not supported in WASM"))
    }
    Calcit::Proc(
      proc @ (CalcitProc::NativeStructNew
      | CalcitProc::NativeEnumNew
      | CalcitProc::NativeUnionNew
      | CalcitProc::NativeTraitNew
      | CalcitProc::NativeImplNew),
    ) => Some(format!(
      "E_WASM_TARGET: {label} uses dynamic type or trait creation (`{proc}`), which is not supported on WASM/WASI; declare `defstruct`, `defenum`, `defunion`, `deftrait`, and `defimpl` as top-level nominal definitions"
    )),
    Calcit::Proc(CalcitProc::NativeLooseStruct) => Some(format!(
      "E_WASM_TARGET: {label} uses untyped loose struct `?{{}}`, which is not supported on WASM/WASI; declare a top-level nominal `defstruct` instead"
    )),
    Calcit::Proc(proc @ (CalcitProc::NativeStructImplTraits | CalcitProc::NativeEnumImplTraits)) => Some(format!(
      "E_WASM_TARGET: {label} uses local `{proc}` (`impl-traits`), which is not supported on WASM/WASI; attach traits statically at top level with `(:impls ...)` and `defimpl` (or use `dyn:box` with `(Dyn Trait)`)"
    )),
    Calcit::Proc(
      proc @ (CalcitProc::NativeJsStrCheck
      | CalcitProc::NativeJsStrToUpperCase
      | CalcitProc::NativeJsStrToLowerCase
      | CalcitProc::NativeJsStrReplace
      | CalcitProc::NativeJsStrReplaceRegex
      | CalcitProc::NativeJsStrCharCodeAt
      | CalcitProc::NativeJsCallableCheck),
    ) => Some(format!(
      "E_WASM_UNSUPPORTED_JS_FFI: {label} uses `{proc}`, which is not supported on WASM/WASI"
    )),
    Calcit::Proc(
      proc @ (CalcitProc::NativeGetDefDoc
      | CalcitProc::NativeGetDefSchema
      | CalcitProc::FormatCirru
      | CalcitProc::FormatCirruOneLiner
      | CalcitProc::FormatToCirru
      | CalcitProc::FormatToLisp
      | CalcitProc::ParseCirru
      | CalcitProc::NativeTryParseCirru
      | CalcitProc::ParseCirruList
      | CalcitProc::NativeTryParseCirruList
      | CalcitProc::NativeCirruType
      | CalcitProc::NativeCirruNth
      | CalcitProc::NativeCirruQuoteToList
      | CalcitProc::NativeCirruQuoteLeafText
      | CalcitProc::NativeExtractCodeIntoEdn
      | CalcitProc::NativeDataToCode
      | CalcitProc::NativeStructTryToMap
      | CalcitProc::NativeInspectType
      | CalcitProc::NativeGetOs
      | CalcitProc::NativeGetCalcitBackend),
    ) => Some(format!(
      "E_WASM_TARGET: {label}: unsupported proc in WASM: {proc}; use compile-time macros (`defmacro`) or typed Static Core codecs (`try-parse-cirru-edn-as`, `format-cirru-edn`) instead of runtime AST or metadata reflection"
    )),
    Calcit::Import(import)
      if import.ns.as_ref() == "calcit.core"
        && matches!(
          import.def.as_ref(),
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
      Some(format!(
        "E_WASM_UNSUPPORTED_JS_FFI: {label} uses `calcit.core/{}`, which is a JavaScript (`:js-ffi`) host boundary not supported on WASM/WASI",
        import.def
      ))
    }
    Calcit::Import(import)
      if import.ns.as_ref() == "calcit.core" && matches!(import.def.as_ref(), "try-struct->map" | "&struct:try-to-map") =>
    {
      Some(format!(
        "E_WASM_TARGET: {label} uses wire-struct extractor `calcit.core/{}`, which is not supported on WASM/WASI; decode closed nominal data with `try-parse-cirru-edn-as` or `try-decode-map-as` instead",
        import.def
      ))
    }
    Calcit::Import(import)
      if import.ns.as_ref() == "calcit.core"
        && matches!(
          import.def.as_ref(),
          "impl-traits" | "&struct-def:impl-traits" | "&enum-def:impl-traits" | "&struct:impl-traits" | "&enum:impl-traits"
        ) =>
    {
      Some(format!(
        "E_WASM_TARGET: {label} uses local `{}` (`impl-traits`), which is not supported on WASM/WASI; attach traits statically at top level with `(:impls ...)` and `defimpl` (or use `dyn:box` with `(Dyn Trait)`)",
        import.def
      ))
    }
    Calcit::Import(import)
      if import.ns.as_ref() == "calcit.core"
        && matches!(
          import.def.as_ref(),
          "parse-cirru"
            | "try-parse-cirru"
            | "parse-cirru-list"
            | "try-parse-cirru-list"
            | "format-cirru"
            | "format-cirru-one-liner"
            | "format-to-cirru"
            | "format-to-lisp"
            | "cirru-quote:to-list"
            | "cirru-quote:leaf-text"
            | "cirru-quote:list?"
            | "cirru-quote:leaf?"
        ) =>
    {
      Some(format!(
        "E_WASM_TARGET: {label} uses Cirru AST reflection `calcit.core/{}`, which is not supported on WASM/WASI; use compile-time macros (`defmacro`) or typed Static Core codecs (`try-parse-cirru-edn-as`, `format-cirru-edn`) instead",
        import.def
      ))
    }
    Calcit::Symbol { sym, .. }
      if matches!(
        sym.as_ref(),
        "impl-traits" | "&struct-def:impl-traits" | "&enum-def:impl-traits" | "&struct:impl-traits" | "&enum:impl-traits"
      ) =>
    {
      Some(format!(
        "E_WASM_TARGET: {label} uses local `{sym}` (`impl-traits`), which is not supported on WASM/WASI; attach traits statically at top level with `(:impls ...)` and `defimpl` (or use `dyn:box` with `(Dyn Trait)`)"
      ))
    }
    Calcit::Method(name, MethodKind::Invoke(receiver))
      if {
        let expanded = CalcitTypeAnnotation::expand_value_type_aliases(receiver);
        (matches!(name.as_ref(), "parse-cirru" | "parse-cirru-list") && matches!(expanded.as_ref(), CalcitTypeAnnotation::String))
          || (matches!(name.as_ref(), "to-list" | "leaf-text" | "list?" | "leaf?")
            && matches!(expanded.as_ref(), CalcitTypeAnnotation::CirruQuote))
      } =>
    {
      Some(format!(
        "E_WASM_TARGET: {label} calls Cirru AST reflection method `.{name}`, which is not supported on WASM/WASI; use compile-time macros (`defmacro`) or typed Static Core codecs (`try-parse-cirru-edn-as`, `format-cirru-edn`) instead"
      ))
    }
    Calcit::Fn { info, .. } => find_unsupported_wasm_runtime_construct_in_body(&info.body, label, target),
    Calcit::Thunk(thunk) => find_unsupported_wasm_runtime_construct_for_target(thunk.get_code(), label, target),
    Calcit::Recur(items) => items
      .iter()
      .find_map(|item| find_unsupported_wasm_runtime_construct_for_target(item, label, target)),
    Calcit::List(list) => {
      let items: Vec<&Calcit> = list.iter().collect();
      match items.first().copied() {
        Some(Calcit::Syntax(CalcitSyntax::HintFn | CalcitSyntax::Defmacro, _)) => None,
        Some(Calcit::Syntax(CalcitSyntax::Defn | CalcitSyntax::DefWasmExport, _)) if items.len() >= 4 => {
          let body: Vec<Calcit> = items[3..].iter().map(|it| (*it).clone()).collect();
          find_unsupported_wasm_runtime_construct_in_body(&body, label, target)
        }
        Some(Calcit::Syntax(CalcitSyntax::CoreLet, _)) if items.len() >= 3 => {
          if let Calcit::List(binding) = items[1]
            && binding.len() == 2
            && let Some(rhs) = binding.get(1)
            && let Some(err) = find_unsupported_wasm_runtime_construct_for_target(rhs, label, target)
          {
            return Some(err);
          }
          let body: Vec<Calcit> = items[2..].iter().map(|it| (*it).clone()).collect();
          find_unsupported_wasm_runtime_construct_in_body(&body, label, target)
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
        )) => items
          .get(1)
          .and_then(|value| find_unsupported_wasm_runtime_construct_for_target(value, label, target)),
        Some(Calcit::Syntax(CalcitSyntax::Match, _)) => {
          if let Some(scrutinee) = items.get(1)
            && let Some(err) = find_unsupported_wasm_runtime_construct_for_target(scrutinee, label, target)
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
                if let Some(err) = find_unsupported_wasm_runtime_construct_in_body(&body, label, target) {
                  return Some(err);
                }
              } else if let Some(err) = find_unsupported_wasm_runtime_construct_for_target(branch, label, target) {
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
              if let Some(err) = find_unsupported_wasm_runtime_construct_in_body(&body, label, target) {
                return Some(err);
              }
            } else if let Some(err) = find_unsupported_wasm_runtime_construct_for_target(branch, label, target) {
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
            "E_WASM_TARGET: {label}: unsupported runtime format-to-lisp in WASM: requires a statically quoted expression; use compile-time macros (`defmacro`) or `format-cirru-edn` for data serialization"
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
            "E_WASM_TARGET: {label}: unsupported runtime format-to-lisp in WASM: requires a statically quoted expression; use compile-time macros (`defmacro`) or `format-cirru-edn` for data serialization"
          ))
        }
        _ => items
          .into_iter()
          .find_map(|item| find_unsupported_wasm_runtime_construct_for_target(item, label, target)),
      }
    }
    Calcit::Map(map) => map.iter().find_map(|(k, v)| {
      find_unsupported_wasm_runtime_construct_for_target(k, label, target)
        .or_else(|| find_unsupported_wasm_runtime_construct_for_target(v, label, target))
    }),
    Calcit::Set(set) => set
      .iter()
      .find_map(|item| find_unsupported_wasm_runtime_construct_for_target(item, label, target)),
    _ => None,
  }
}

pub(super) fn def_uses_ffi_resource(compiled: &program::CompiledDef) -> bool {
  let mut visited = HashSet::new();
  if annotation_contains_ffi_resource(compiled.schema.as_ref(), &mut visited) {
    return true;
  }
  if let Some(type_def) = calcit_core::calcit::type_annotation::resolve_type_def_from_code(&compiled.preprocessed_code) {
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

#[cfg(test)]
pub(super) fn validate_wasm_target_in_program(
  program_data: &program::CompiledProgram,
  init_ns: &str,
  init_def: &str,
  target: WasmTarget,
  world: WasiWorld,
) -> Result<(), String> {
  validate_wasm_target_in_program_with_emit_core(program_data, init_ns, init_def, target, world, false)
}

pub(super) fn validate_wasm_target_in_program_with_emit_core(
  program_data: &program::CompiledProgram,
  init_ns: &str,
  init_def: &str,
  target: WasmTarget,
  world: WasiWorld,
  emit_core: bool,
) -> Result<(), String> {
  for namespace in deterministic_namespace_order(program_data, None) {
    let Some(file) = program_data.get(namespace.as_str()) else {
      continue;
    };
    for (definition, compiled) in deterministic_definition_order(file) {
      if program::lookup_def_ffi(&namespace, definition)
        .as_ref()
        .is_some_and(|ffi| calcit_core::js_ffi_source::parse_js_source(ffi).ok().flatten().is_some())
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
    if world == WasiWorld::Realtime && !realtime_server::same_package(ns.as_str(), init_ns) {
      continue;
    }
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
        if !emit_core && !allowed_http_import {
          if world == WasiWorld::Realtime {
            return Err(format!(
              "E_WASI_REALTIME_IMPORT: `{ns}/{def_name}` declares custom WASM import, which is disallowed in `--world realtime` without `--emit-core`"
            ));
          }
          return Err(format!(
            "E_WASM_CAPABILITY: `{ns}/{def_name}` declares a custom WASM import; the `wasi` target only permits registered capabilities (pass `--emit-core` to emit a composable core module)"
          ));
        }
      }
      if def_name.as_ref() == "_start" && world != WasiWorld::Realtime {
        return Err("E_WASM_TARGET: `_start` is reserved for the generated WASI command entry".into());
      }
    }
  }

  if world == WasiWorld::Http {
    return http_proxy::validate_wasi_http_target_in_program(program_data, init_ns, init_def);
  }
  if world == WasiWorld::Realtime {
    return Ok(());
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

fn is_reserved_wasi_command_module(module: &str) -> bool {
  [
    "wasi:cli/",
    "[export]wasi:cli/",
    "wasi:clocks/",
    "wasi:filesystem/",
    "wasi:random/",
    "wasi:sockets/",
  ]
  .iter()
  .any(|prefix| module.starts_with(prefix))
}

pub(super) fn validate_wasm_command_component_in_program(
  program_data: &program::CompiledProgram,
  init_ns: &str,
  init_def: &str,
  allow_custom_imports: bool,
) -> Result<Vec<ComponentImportAdapter>, String> {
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
  if !allow_custom_imports {
    return Ok(Vec::new());
  }
  let adapters = collect_component_import_adapters(program_data)?;
  for adapter in &adapters {
    if is_reserved_wasi_command_module(&adapter.module) {
      return Err(format!(
        "E_WASI_COMMAND_IMPORT: `{}` declares reserved WASI command import `{}`; compiler-managed WASI interfaces cannot be overridden",
        adapter.definition, adapter.module
      ));
    }
  }
  Ok(adapters)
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

pub(super) fn expr_uses_wasi_env(expr: &Calcit) -> bool {
  match expr {
    Calcit::List(xs) => xs.iter().any(expr_uses_wasi_env),
    Calcit::Fn { info, .. } => info.body.iter().any(expr_uses_wasi_env),
    Calcit::Proc(CalcitProc::GetEnv) => true,
    Calcit::Import(CalcitImport { ns, def, .. }) => ns.as_ref() == "calcit.core" && def.as_ref() == "get-env",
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
  if target == WasmTarget::Wasi
    && boundary == WasmBoundary::Component
    && world == WasiWorld::Realtime
    && reachable_wasi_effect(program_data, init_ns, init_def, expr_uses_wasi_stdin)
  {
    return Err(
      "E_WASI_REALTIME_CAPABILITY: `read-stdin-text` is not supported in `--world realtime` (`calcit:realtime/realtime`)".into(),
    );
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

#[cfg(test)]
mod tests {
  use super::*;
  use calcit_core::calcit::{CalcitList, CalcitSymbolInfo};

  fn make_compiled_def(def_id: u32, kind: program::CompiledDefKind, code: Calcit, deps: Vec<program::DefId>) -> program::CompiledDef {
    program::CompiledDef {
      def_id: program::DefId(def_id),
      version_id: 1,
      kind,
      preprocessed_code: code.clone(),
      codegen_form: code,
      deps,
      type_summary: None,
      source_code: None,
      schema: super::DYNAMIC_TYPE.clone(),
      proven_guard: None,
      doc: Arc::from(""),
      examples: vec![],
    }
  }

  fn make_fn_def(ns: &str, name: &str, def_id: u32, body: Vec<Calcit>, deps: Vec<program::DefId>) -> program::CompiledDef {
    let mut nodes = vec![
      Calcit::Syntax(CalcitSyntax::Defn, Arc::from(ns)),
      Calcit::Symbol {
        sym: Arc::from(name),
        info: Arc::new(CalcitSymbolInfo {
          at_ns: Arc::from(ns),
          at_def: Arc::from(name),
        }),
        location: None,
      },
      Calcit::from(CalcitList::default()),
    ];
    nodes.extend(body);
    make_compiled_def(def_id, program::CompiledDefKind::Fn, Calcit::from(nodes), deps)
  }

  #[test]
  fn wasi_profile_rejects_out_of_profile_constructs_with_actionable_diagnostics() {
    let ns = "tests.wasi_profile";
    let main_program = |body: Vec<Calcit>, extra: Vec<(&str, program::CompiledDef)>, deps: Vec<program::DefId>| {
      let mut defs = HashMap::new();
      defs.insert(Arc::from("main!"), make_fn_def(ns, "main!", 1, body, deps));
      for (name, def) in extra {
        defs.insert(Arc::from(name), def);
      }
      HashMap::from([(Arc::from(ns), program::CompiledFileData { defs })])
    };

    // 1. Runtime `try` points to `Result`/`Option`.
    let try_prog = main_program(
      vec![Calcit::from(vec![
        Calcit::Syntax(CalcitSyntax::Try, Arc::from(ns)),
        Calcit::Number(1.0),
        Calcit::Nil,
      ])],
      vec![],
      vec![],
    );
    let err = validate_wasm_target_in_program(&try_prog, ns, "main!", WasmTarget::Wasi, WasiWorld::Command)
      .expect_err("WASI must reject runtime try");
    assert!(
      err.contains("E_WASM_UNSUPPORTED_TRY") && err.contains("Result") && err.contains("Option"),
      "{err}"
    );

    // 2. Local mutable `ref` is rejected on WASI while permitted on Core WASM.
    let ref_prog = main_program(
      vec![Calcit::from(vec![Calcit::Proc(CalcitProc::Ref), Calcit::Number(1.0)])],
      vec![],
      vec![],
    );
    let err = validate_wasm_target_in_program(&ref_prog, ns, "main!", WasmTarget::Wasi, WasiWorld::Command)
      .expect_err("WASI must reject local mutable ref");
    assert!(
      err.contains("E_WASM_TARGET") && err.contains("local mutable `ref`") && err.contains("defref"),
      "{err}"
    );
    validate_wasm_target_in_program(&ref_prog, ns, "main!", WasmTarget::Core, WasiWorld::Command)
      .expect("Core WASM continues to allow local ref");

    // 3. Runtime `quote` & Cirru AST reflection procs/methods/values are rejected with Static Core guidance.
    for expr in [
      Calcit::from(vec![Calcit::Syntax(CalcitSyntax::Quote, Arc::from(ns)), Calcit::Number(1.0)]),
      Calcit::from(vec![Calcit::Syntax(CalcitSyntax::Quasiquote, Arc::from(ns)), Calcit::Number(1.0)]),
      Calcit::from(vec![Calcit::Syntax(CalcitSyntax::Gensym, Arc::from(ns))]),
      Calcit::CirruQuote(cirru_parser::Cirru::leaf("x")),
      Calcit::from(vec![Calcit::Proc(CalcitProc::ParseCirru), Calcit::new_str("a b")]),
      Calcit::from(vec![Calcit::Proc(CalcitProc::NativeTryParseCirru), Calcit::new_str("a b")]),
      Calcit::from(vec![Calcit::Proc(CalcitProc::ParseCirruList), Calcit::new_str("a b")]),
      Calcit::from(vec![Calcit::Proc(CalcitProc::NativeTryParseCirruList), Calcit::new_str("a b")]),
      Calcit::from(vec![Calcit::Proc(CalcitProc::FormatToCirru), Calcit::Nil]),
      Calcit::from(vec![Calcit::Proc(CalcitProc::NativeCirruType), Calcit::Nil]),
      Calcit::from(vec![Calcit::Proc(CalcitProc::NativeCirruNth), Calcit::Nil, Calcit::Number(0.0)]),
      Calcit::from(vec![Calcit::Proc(CalcitProc::NativeCirruQuoteToList), Calcit::Nil]),
      Calcit::from(vec![Calcit::Proc(CalcitProc::NativeCirruQuoteLeafText), Calcit::Nil]),
      Calcit::from(vec![Calcit::Proc(CalcitProc::NativeExtractCodeIntoEdn), Calcit::Nil]),
      Calcit::from(vec![Calcit::Proc(CalcitProc::NativeDataToCode), Calcit::Nil]),
      Calcit::from(vec![Calcit::Proc(CalcitProc::NativeInspectType), Calcit::Nil]),
      Calcit::from(vec![
        Calcit::Import(CalcitImport {
          ns: Arc::from("calcit.core"),
          def: Arc::from("try-parse-cirru"),
          info: Arc::new(ImportInfo::Core { at_ns: Arc::from(ns) }),
          def_id: None,
        }),
        Calcit::new_str("a"),
      ]),
      Calcit::from(vec![
        Calcit::Method(Arc::from("parse-cirru"), MethodKind::Invoke(Arc::new(CalcitTypeAnnotation::String))),
        Calcit::new_str("a"),
      ]),
      Calcit::from(vec![
        Calcit::Method(Arc::from("to-list"), MethodKind::Invoke(Arc::new(CalcitTypeAnnotation::CirruQuote))),
        Calcit::Nil,
      ]),
    ] {
      let prog = main_program(vec![expr.clone()], vec![], vec![]);
      let err = validate_wasm_target_in_program(&prog, ns, "main!", WasmTarget::Wasi, WasiWorld::Command)
        .expect_err("WASI must reject Cirru AST reflection expr");
      assert!(
        err.contains("E_WASM_TARGET") && (err.contains("defmacro") || err.contains("try-parse-cirru-edn-as")),
        "unexpected error for {expr}: {err}"
      );
    }

    // 3b. MethodKind::Invoke receiver aliases (via TypeSlot/deftype) are expanded before checking Cirru reflection methods.
    let str_slot: Arc<str> = Arc::from("__wasi_val_str_alias");
    let quote_slot: Arc<str> = Arc::from("__wasi_val_quote_alias");
    calcit_core::calcit::push_type_slot_override(str_slot.clone(), Arc::new(CalcitTypeAnnotation::String));
    calcit_core::calcit::push_type_slot_override(quote_slot.clone(), Arc::new(CalcitTypeAnnotation::CirruQuote));
    for expr in [
      Calcit::from(vec![
        Calcit::Method(
          Arc::from("parse-cirru"),
          MethodKind::Invoke(Arc::new(CalcitTypeAnnotation::TypeSlot(str_slot.clone()))),
        ),
        Calcit::new_str("a"),
      ]),
      Calcit::from(vec![
        Calcit::Method(
          Arc::from("to-list"),
          MethodKind::Invoke(Arc::new(CalcitTypeAnnotation::TypeSlot(quote_slot.clone()))),
        ),
        Calcit::Nil,
      ]),
    ] {
      let prog = main_program(vec![expr.clone()], vec![], vec![]);
      let err = validate_wasm_target_in_program(&prog, ns, "main!", WasmTarget::Wasi, WasiWorld::Command)
        .expect_err("WASI must reject Cirru AST reflection method on alias receiver");
      assert!(
        err.contains("E_WASM_TARGET") && err.contains("Cirru AST reflection method"),
        "unexpected error for {expr}: {err}"
      );
    }
    calcit_core::calcit::pop_type_slot_override(&quote_slot);
    calcit_core::calcit::pop_type_slot_override(&str_slot);

    // 4. Local/dynamic type creation and local `impl-traits` are rejected inside functions.
    for proc in [
      CalcitProc::NativeStructNew,
      CalcitProc::NativeEnumNew,
      CalcitProc::NativeUnionNew,
      CalcitProc::NativeTraitNew,
      CalcitProc::NativeImplNew,
      CalcitProc::NativeLooseStruct,
      CalcitProc::NativeStructImplTraits,
      CalcitProc::NativeEnumImplTraits,
    ] {
      let prog = main_program(vec![Calcit::from(vec![Calcit::Proc(proc)])], vec![], vec![]);
      let err = validate_wasm_target_in_program(&prog, ns, "main!", WasmTarget::Wasi, WasiWorld::Command)
        .expect_err("WASI must reject local type/impl proc");
      assert!(
        err.contains("E_WASM_TARGET") && (err.contains("top-level") || err.contains("top level")),
        "unexpected error for {proc}: {err}"
      );
    }

    // 5. Top-level nominal definitions, `(:impls ...)`, `defimpl` with pure body, and top-level `defref` pass,
    // while `ref` inside a reachable `defimpl` method or `defref` initializer is caught.
    let valid_top_level = main_program(
      vec![Calcit::Unit],
      vec![
        (
          "ValidStruct",
          make_compiled_def(
            2,
            program::CompiledDefKind::LazyValue,
            Calcit::from(vec![
              Calcit::Proc(CalcitProc::NativeStructImplTraits),
              Calcit::from(vec![Calcit::Proc(CalcitProc::NativeStructNew), Calcit::tag("ValidStruct")]),
              Calcit::Import(CalcitImport {
                ns: Arc::from(ns),
                def: Arc::from("ValidStruct-Show"),
                info: Arc::new(ImportInfo::SameFile {
                  at_def: Arc::from("ValidStruct"),
                }),
                def_id: Some(3),
              }),
            ]),
            vec![program::DefId(3)],
          ),
        ),
        (
          "ValidStruct-Show",
          make_compiled_def(
            3,
            program::CompiledDefKind::LazyValue,
            Calcit::from(vec![
              Calcit::Proc(CalcitProc::NativeImplNew),
              Calcit::tag("Show"),
              Calcit::from(vec![
                Calcit::tag("show"),
                Calcit::from(vec![
                  Calcit::Syntax(CalcitSyntax::Defn, Arc::from(ns)),
                  Calcit::from(vec![]),
                  Calcit::new_str("ok"),
                ]),
              ]),
            ]),
            vec![],
          ),
        ),
        (
          "*valid-counter",
          make_compiled_def(
            4,
            program::CompiledDefKind::LazyValue,
            Calcit::from(vec![
              Calcit::Syntax(CalcitSyntax::Defref, Arc::from(ns)),
              Calcit::Symbol {
                sym: Arc::from("*valid-counter"),
                info: Arc::new(CalcitSymbolInfo {
                  at_ns: Arc::from(ns),
                  at_def: Arc::from("*valid-counter"),
                }),
                location: None,
              },
              Calcit::Number(0.0),
            ]),
            vec![],
          ),
        ),
        // Unreachable bad helper must not poison valid WASI entries.
        (
          "unused-bad",
          make_fn_def(
            ns,
            "unused-bad",
            5,
            vec![Calcit::from(vec![Calcit::Proc(CalcitProc::Ref), Calcit::Number(1.0)])],
            vec![],
          ),
        ),
      ],
      vec![program::DefId(2), program::DefId(4)],
    );
    validate_wasm_target_in_program(&valid_top_level, ns, "main!", WasmTarget::Wasi, WasiWorld::Command)
      .expect("top-level nominal defs, (:impls), pure defimpl, top-level defref, and unreachable helpers must pass");

    let bad_impl_method = main_program(
      vec![Calcit::Unit],
      vec![(
        "BadImpl",
        make_compiled_def(
          2,
          program::CompiledDefKind::LazyValue,
          Calcit::from(vec![
            Calcit::Proc(CalcitProc::NativeImplNew),
            Calcit::tag("Show"),
            Calcit::from(vec![
              Calcit::tag("show"),
              Calcit::from(vec![
                Calcit::Syntax(CalcitSyntax::Defn, Arc::from(ns)),
                Calcit::from(vec![]),
                Calcit::from(vec![Calcit::Proc(CalcitProc::Ref), Calcit::Number(1.0)]),
              ]),
            ]),
          ]),
          vec![],
        ),
      )],
      vec![program::DefId(2)],
    );
    let impl_err = validate_wasm_target_in_program(&bad_impl_method, ns, "main!", WasmTarget::Wasi, WasiWorld::Command)
      .expect_err("reachable defimpl method using local ref must fail");
    assert!(
      impl_err.contains("E_WASM_TARGET") && impl_err.contains("local mutable `ref`"),
      "{impl_err}"
    );

    for (syntax, expected_name) in [
      (CalcitSyntax::JsCast, "`js-cast`"),
      (CalcitSyntax::TryJsCast, "`try-js-cast`"),
      (CalcitSyntax::TryJs, "`try-js`"),
    ] {
      let cast_prog = main_program(
        vec![Calcit::from(vec![
          Calcit::Syntax(syntax, Arc::from(ns)),
          Calcit::Nil,
          Calcit::tag("WidgetHost"),
        ])],
        vec![],
        vec![],
      );
      for target in [WasmTarget::Core, WasmTarget::Wasi] {
        let cast_err = validate_wasm_target_in_program(&cast_prog, ns, "main!", target, WasiWorld::Command)
          .expect_err("WASM/WASI must reject JS-FFI cast syntax");
        assert!(
          cast_err.contains("E_WASM_UNSUPPORTED_JS_FFI") && cast_err.contains(expected_name),
          "expected E_WASM_UNSUPPORTED_JS_FFI mentioning {expected_name}, got: {cast_err}"
        );
      }
    }

    for js_value_name in ["js-value:as-array", "js-value:as-buffer", "js-value:as-callable"] {
      let jsv_prog = main_program(
        vec![Calcit::from(vec![
          Calcit::Import(calcit_core::calcit::CalcitImport {
            ns: Arc::from("calcit.core"),
            def: Arc::from(js_value_name),
            info: Arc::new(calcit_core::calcit::ImportInfo::Core { at_ns: Arc::from(ns) }),
            def_id: None,
          }),
          Calcit::Nil,
        ])],
        vec![],
        vec![],
      );
      for target in [WasmTarget::Core, WasmTarget::Wasi] {
        let jsv_err = validate_wasm_target_in_program(&jsv_prog, ns, "main!", target, WasiWorld::Command)
          .expect_err("WASM/WASI must reject js-value:* narrowers");
        assert!(
          jsv_err.contains("E_WASM_UNSUPPORTED_JS_FFI") && jsv_err.contains(js_value_name),
          "expected E_WASM_UNSUPPORTED_JS_FFI mentioning {js_value_name}, got: {jsv_err}"
        );
      }
    }

    let try_proc_prog = main_program(
      vec![Calcit::from(vec![
        Calcit::Proc(calcit_core::calcit::CalcitProc::NativeStructTryToMap),
        Calcit::Nil,
      ])],
      vec![],
      vec![],
    );
    let try_import_prog = main_program(
      vec![Calcit::from(vec![
        Calcit::Import(calcit_core::calcit::CalcitImport {
          ns: Arc::from("calcit.core"),
          def: Arc::from("try-struct->map"),
          info: Arc::new(calcit_core::calcit::ImportInfo::Core { at_ns: Arc::from(ns) }),
          def_id: None,
        }),
        Calcit::Nil,
      ])],
      vec![],
      vec![],
    );
    for (prog, expected_name) in [(&try_proc_prog, "&struct:try-to-map"), (&try_import_prog, "try-struct->map")] {
      for target in [WasmTarget::Core, WasmTarget::Wasi] {
        let err = validate_wasm_target_in_program(prog, ns, "main!", target, WasiWorld::Command)
          .expect_err("WASM/WASI must reject wire-struct extractor");
        assert!(
          err.contains("E_WASM_TARGET") && err.contains(expected_name),
          "expected E_WASM_TARGET mentioning {expected_name}, got: {err}"
        );
      }
    }
  }
}
