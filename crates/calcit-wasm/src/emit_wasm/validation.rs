use super::*;
pub(super) use crate::perceus_validation::*;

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
