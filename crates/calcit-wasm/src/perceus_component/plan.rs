//! Component module planning, WASI host import registration, and expression usage analysis.

use std::collections::BTreeMap;
use std::sync::Arc;

use calcit_core::calcit::{CalcitProc, CalcitTypeAnnotation};
use calcit_core::perceus_rc::{PerceusDefKind, PerceusExpr, PerceusExprKind, PerceusFn, PerceusProgram};
use calcit_core::typed_ir::TypedExportKind;
use wasm_encoder::ValType;

use crate::perceus_codegen::{
  LocalEffTypeMap, PerceusCodegenError, PerceusWasmOptions, TypeRegistry, resolve_effective_expr_type, unwrap_schema_alias,
};
use crate::{WasiWorld, WasmBoundary};

use super::cabi_types::{
  CabiExportAdapter, CabiImportAdapter, CabiType, cabi_contains_resource, cabi_export_needs_post_return, cabi_flat_types,
  collect_cabi_resources, ensure_enum_layout, ensure_struct_layout, format_export_symbol, resolve_cabi_type_with_ownership,
};
use super::expr_hooks::{
  extract_perceus_stream_consumer, require_wasi_clock_or_random_capability, validate_consume_stream_call_static,
};
use super::validation::{
  collect_referenced_program_defs, is_perceus_reserved_wasi_command_module, is_perceus_reserved_wasi_http_module,
  require_wasi_component_capability, require_wasi_wait_capability, validate_component_export_symbols, validate_http_entry_signature,
  validate_perceus_command_imports, validate_perceus_component_world, validate_perceus_http_exports, validate_perceus_http_imports,
  validate_perceus_realtime_component,
};
use super::{
  CABI_MAX_FLAT_PARAMS, CABI_MAX_FLAT_RESULTS, ComponentModulePlan, FS_CREATE_DIR_ALL_ERR_MSG, FS_READ_BYTES_ERR_MSG, FS_READ_ERR_MSG,
  FS_REMOVE_FILE_ERR_MSG, FS_RENAME_ERR_MSG, FS_WRITE_ERR_MSG, HTTP_STATIC_BAD_REQUEST_MSG, HTTP_STATIC_BODY_TOO_LARGE_MSG,
  HTTP_STATIC_CONTENT_TYPE_KEY, HTTP_STATIC_CONTENT_TYPE_TEXT_PLAIN, HTTP_STATIC_INTERNAL_ERROR_MSG, READ_STDIN_ERR_MSG,
};

fn resolve_wasm_import_module_symbol(ns: &str, def_name: &str) -> Option<(String, String)> {
  let code = calcit_core::program::lookup_compiled_def(ns, def_name)
    .map(|d| d.preprocessed_code)
    .or_else(|| calcit_core::program::lookup_def_code(ns, def_name))?;
  let calcit_core::calcit::Calcit::List(xs) = &code else {
    return None;
  };
  let body: Vec<&calcit_core::calcit::Calcit> = xs
    .iter()
    .skip(3)
    .filter(|item| !calcit_core::builtins::syntax::is_function_metadata_hint(item))
    .collect();
  if let [calcit_core::calcit::Calcit::Str(m), calcit_core::calcit::Calcit::Str(s)] = body.as_slice() {
    Some((m.to_string(), s.to_string()))
  } else {
    None
  }
}

pub(crate) fn prepare_component_for_program(
  program: &PerceusProgram,
  options: &PerceusWasmOptions,
  registry: &mut TypeRegistry,
) -> Result<ComponentModulePlan, PerceusCodegenError> {
  if options.wasi && options.world == WasiWorld::Realtime && options.boundary != WasmBoundary::Component {
    return Err(PerceusCodegenError::new(
      "wasi",
      "E_WASI_COMMAND: `--world realtime` requires `--boundary component`; WASI Preview 1 has no realtime component world",
    ));
  }
  if options.wasi && options.world == WasiWorld::Http && options.boundary != WasmBoundary::Component {
    return Err(PerceusCodegenError::new(
      "wasi",
      format!(
        "`calcit wasi --world http` targets `wasi:http/proxy@{}` and requires `--boundary component`",
        options.wasi_version
      ),
    ));
  }
  if options.wasi && options.world == WasiWorld::Component && options.boundary != WasmBoundary::Component {
    return Err(PerceusCodegenError::new(
      "wasi",
      "E_WASI_COMMAND: `--world component` requires `--boundary component`; WASI Preview 1 has no Component Model world",
    ));
  }

  let mut plan = ComponentModulePlan {
    is_component: options.boundary == WasmBoundary::Component,
    needs_utf8_validator: registry.uses_buffer_to_utf8,
    is_wasi: options.wasi,
    world: options.world,
    wasi_version: options.wasi_version,
    ..Default::default()
  };

  if plan.is_component && plan.is_wasi && plan.world == WasiWorld::Http {
    let (entry_ns, entry_def) = options.entry.as_ref().ok_or_else(|| {
      PerceusCodegenError::new(
        "wasi:http/incoming-handler",
        "WASI HTTP target requires an `entry` function (`(namespace, def_name)`)",
      )
    })?;
    let entry_owner = format!("{entry_ns}/{entry_def}");
    let entry_pf = program
      .modules
      .get(entry_ns.as_str())
      .and_then(|m| m.defs.get(entry_def.as_str()))
      .and_then(|d| match &d.kind {
        PerceusDefKind::Function(pf) => Some(pf),
        _ => None,
      })
      .ok_or_else(|| PerceusCodegenError::new(&entry_owner, "E_WASI_HTTP: HTTP handler entry function was not compiled"))?;
    plan.is_http_streaming = validate_http_entry_signature(&entry_owner, entry_pf)?;
  }

  // Scan all functions & trait methods for WASI capability usage and Component exports/imports.
  for (ns, module) in &program.modules {
    for (def_name, def) in &module.defs {
      let owner = format!("{ns}/{def_name}");
      match &def.kind {
        PerceusDefKind::Function(pf) => {
          if !plan.is_component
            && options.wasi
            && options.world == WasiWorld::Command
            && !options.emit_core
            && let TypedExportKind::WasmImport { module, .. } = &pf.export_kind
          {
            let resolved_module = if module.is_empty() {
              resolve_wasm_import_module_symbol(ns, def_name)
                .map(|(m, _)| m)
                .unwrap_or_else(|| module.clone())
            } else {
              module.clone()
            };
            return Err(PerceusCodegenError::new(
              &owner,
              format!(
                "E_WASM_CAPABILITY: `{owner}` declares custom WASM import `{resolved_module}`; `calcit wasi --world command` does not permit custom host imports without `--emit-core`"
              ),
            ));
          }
          if plan.is_component {
            match &pf.export_kind {
              TypedExportKind::WasmExport { interface, symbol } => {
                if options.wasi && options.world == WasiWorld::Command {
                  return Err(PerceusCodegenError::new(
                    &owner,
                    format!(
                      "E_WASI_COMMAND: `{owner}` declares a generic Component export; `calcit wasi --boundary component` only exports `wasi:cli/run@0.3.1`"
                    ),
                  ));
                }
                if options.wasi && options.world == WasiWorld::Command && plan.is_component {
                  validate_perceus_command_imports(options.emit_core, &plan.import_adapters)?;
                  let mut referenced = collect_referenced_program_defs(program);
                  if let Some((entry_ns, entry_def)) = options.entry.as_ref() {
                    referenced.insert(format!("{entry_ns}/{entry_def}"));
                  }
                  plan.import_adapters.retain(|owner, _| referenced.contains(owner));
                }

                if options.wasi && options.world == WasiWorld::Http {
                  let Some(iface) = interface.as_deref() else {
                    return Err(PerceusCodegenError::new(
                      &owner,
                      format!(
                        "E_WASI_HTTP: `calcit wasi --world http` only exports `{}` and named WIT interfaces (`:ffi (:wasm (:interface ...))`)",
                        options.wasi_version.interface("wasi:http/incoming-handler")
                      ),
                    ));
                  };
                  if is_perceus_reserved_wasi_http_module(iface) {
                    return Err(PerceusCodegenError::new(
                      &owner,
                      format!(
                        "E_WASI_HTTP: `{owner}` declares reserved WASI HTTP export interface `{iface}`; compiler-managed interfaces cannot be overridden"
                      ),
                    ));
                  }
                }
                let is_async = def.schema.resolve_to_fn().is_some_and(|s| s.is_async_invocation());
                if options.wasi && options.world == WasiWorld::Http && is_async {
                  return Err(PerceusCodegenError::new(
                    &owner,
                    format!("E_WASI_HTTP: async `defwasm-export` `{owner}` is not supported in synchronous Preview 2 `--world http`"),
                  ));
                }
                if options.wasi && options.world == WasiWorld::Realtime && is_async {
                  return Err(PerceusCodegenError::new(
                    &owner,
                    format!(
                      "E_WASI_REALTIME: `{owner}` in `--world realtime` (`{}`) must be synchronous",
                      crate::realtime_server::MODULE
                    ),
                  ));
                }
                let export_own_params: Vec<usize> = match calcit_core::program::lookup_def_ffi(ns, def_name) {
                  Some(ffi) => calcit_core::snapshot::parse_wasm_export_binding(&ffi, &owner)
                    .map_err(|e| PerceusCodegenError::new(&owner, format!("E_COMPONENT_IR_CONTRACT: {e}")))?
                    .map(|b| b.own_params)
                    .unwrap_or_default(),
                  None => Vec::new(),
                };
                for &idx in &export_own_params {
                  if idx >= pf.params.len() {
                    return Err(PerceusCodegenError::new(
                      &owner,
                      format!(
                        "E_COMPONENT_IR_CONTRACT: `{owner}` `:own-params` index {idx} is out of bounds for {} parameter(s)",
                        pf.params.len()
                      ),
                    ));
                  }
                }
                let result = resolve_cabi_type_with_ownership(&owner, &pf.return_ty, registry, true)?;
                let base_symbol = format_export_symbol(interface.as_deref(), symbol);
                let stream_consumer = extract_perceus_stream_consumer(&owner, pf, is_async, &base_symbol, &result.0, program)?;
                let mut params = Vec::with_capacity(pf.params.len());
                if stream_consumer.is_none() {
                  for (idx, p) in pf.params.iter().enumerate() {
                    let is_owned_param = export_own_params.contains(&idx);
                    let resolved = resolve_cabi_type_with_ownership(&owner, &p.ty, registry, is_owned_param)?;
                    if is_owned_param && !cabi_contains_resource(&resolved.0) {
                      return Err(PerceusCodegenError::new(
                        &owner,
                        format!("E_COMPONENT_IR_CONTRACT: `{owner}` `:own-params` index {idx} does not contain a WIT resource type"),
                      ));
                    }
                    params.push(resolved);
                  }
                }
                let param_names = pf.params.iter().map(|p| p.sym.to_string()).collect();
                let emitted_symbol = if stream_consumer.is_some() {
                  format!("[async-lift]{base_symbol}")
                } else if is_async {
                  format!("[async-lift-stackful]{base_symbol}")
                } else {
                  base_symbol
                };
                let post_return_symbol =
                  (!is_async && cabi_export_needs_post_return(&result.0)).then(|| format!("cabi_post_{emitted_symbol}"));
                plan.export_adapters.push(CabiExportAdapter {
                  owner: owner.clone(),
                  target_ns: ns.to_string(),
                  target_def: def_name.to_string(),
                  interface: interface.clone(),
                  raw_symbol: symbol.clone(),
                  emitted_symbol,
                  post_return_symbol,
                  is_async,
                  task_return_import_idx: None,
                  stream_consumer,
                  param_names,
                  params,
                  result,
                  adapter_func_idx: 0,
                  post_return_func_idx: None,
                });
              }
              TypedExportKind::WasmImport { module, symbol } => {
                let (resolved_module, resolved_symbol) = if module.is_empty() {
                  resolve_wasm_import_module_symbol(ns, def_name).unwrap_or_else(|| (module.clone(), symbol.clone()))
                } else {
                  (module.clone(), symbol.clone())
                };
                if options.wasi && options.world == WasiWorld::Command && is_perceus_reserved_wasi_command_module(&resolved_module) {
                  return Err(PerceusCodegenError::new(
                    &owner,
                    format!(
                      "E_WASI_COMMAND: `{owner}` declares reserved WASI command import `{resolved_module}`; compiler-managed WASI interfaces cannot be overridden"
                    ),
                  ));
                }
                let is_async = def.schema.resolve_to_fn().is_some_and(|s| s.is_async_invocation());
                let is_http_db = options.wasi
                  && options.world == WasiWorld::Http
                  && matches!(resolved_module.as_str(), "calcit:db/sql@0.1.0" | "calcit:db/kv@0.1.0");
                let wrap_cabi_err = |err: PerceusCodegenError| {
                  if is_http_db {
                    PerceusCodegenError::new(
                      &owner,
                      format!(
                        "E_WASI_HTTP: `{owner} ({resolved_module}.{resolved_symbol})` violates the pinned `calcit:db@0.1.0` contract: {}",
                        err.message
                      ),
                    )
                  } else {
                    err
                  }
                };
                let import_own_params: Vec<usize> = match calcit_core::program::lookup_def_ffi(ns, def_name) {
                  Some(ffi) => calcit_core::snapshot::parse_wasm_import_binding(&ffi, &owner)
                    .map_err(|e| PerceusCodegenError::new(&owner, format!("E_COMPONENT_IR_CONTRACT: {e}")))?
                    .map(|b| b.own_params)
                    .unwrap_or_default(),
                  None => Vec::new(),
                };
                for &idx in &import_own_params {
                  if idx >= pf.params.len() {
                    return Err(PerceusCodegenError::new(
                      &owner,
                      format!(
                        "E_COMPONENT_IR_CONTRACT: `{owner}` `:own-params` index {idx} is out of bounds for {} parameter(s)",
                        pf.params.len()
                      ),
                    ));
                  }
                  if idx == 0 && resolved_symbol.starts_with("[method]") {
                    return Err(PerceusCodegenError::new(
                      &owner,
                      format!(
                        "E_COMPONENT_IR_CONTRACT: `{owner}` (`{resolved_symbol}`) cannot mark method receiver parameter 0 as `own`; WIT resource methods always borrow `self`"
                      ),
                    ));
                  }
                }
                let mut params = Vec::with_capacity(pf.params.len());
                for (idx, p) in pf.params.iter().enumerate() {
                  let is_owned_param = import_own_params.contains(&idx);
                  let resolved = resolve_cabi_type_with_ownership(&owner, &p.ty, registry, is_owned_param).map_err(wrap_cabi_err)?;
                  if is_owned_param && !cabi_contains_resource(&resolved.0) {
                    return Err(PerceusCodegenError::new(
                      &owner,
                      format!("E_COMPONENT_IR_CONTRACT: `{owner}` `:own-params` index {idx} does not contain a WIT resource type"),
                    ));
                  }
                  params.push(resolved);
                }
                let param_names = pf.params.iter().map(|p| p.sym.to_string()).collect();
                let result = resolve_cabi_type_with_ownership(&owner, &pf.return_ty, registry, true).map_err(wrap_cabi_err)?;
                plan.import_adapters.insert(
                  owner.clone(),
                  CabiImportAdapter {
                    module: resolved_module,
                    symbol: resolved_symbol,
                    is_async,
                    param_names,
                    params,
                    result,
                    host_import_idx: 0,
                  },
                );
              }
              _ => {}
            }
          }
          scan_fn_wasi_usage(&owner, pf, options, &mut plan, registry)?;
        }
        PerceusDefKind::GlobalRef { init, .. } => {
          let mut local_types = LocalEffTypeMap::new();
          scan_expr_wasi_usage(&owner, init, options, &mut plan, registry, &mut local_types)?;
        }
        PerceusDefKind::Const(init) => {
          let mut local_types = LocalEffTypeMap::new();
          scan_expr_wasi_usage(&owner, init, options, &mut plan, registry, &mut local_types)?;
        }
        PerceusDefKind::ImplDef(impl_block) => {
          for (m_tag, method_expr) in &impl_block.methods {
            let m_owner = format!("{owner}#{}", m_tag.ref_str());
            let mut local_types = LocalEffTypeMap::new();
            scan_expr_wasi_usage(&m_owner, method_expr, options, &mut plan, registry, &mut local_types)?;
          }
        }
        _ => {}
      }
    }
  }

  if options.wasi && options.world == WasiWorld::Command && plan.is_component {
    validate_perceus_command_imports(options.emit_core, &plan.import_adapters)?;
    let mut referenced = collect_referenced_program_defs(program);
    if let Some((entry_ns, entry_def)) = options.entry.as_ref() {
      referenced.insert(format!("{entry_ns}/{entry_def}"));
    }
    plan.import_adapters.retain(|owner, _| referenced.contains(owner));
  }

  if options.wasi && options.world == WasiWorld::Http {
    validate_perceus_http_imports(options.emit_core, &plan.import_adapters)?;
    let mut referenced = collect_referenced_program_defs(program);
    if let Some((entry_ns, entry_def)) = options.entry.as_ref() {
      referenced.insert(format!("{entry_ns}/{entry_def}"));
    }
    plan.import_adapters.retain(|owner, _| referenced.contains(owner));
    validate_perceus_http_exports(options.emit_core, &plan.import_adapters, &plan.export_adapters)?;
  }

  if options.wasi && options.world == WasiWorld::Realtime {
    validate_perceus_realtime_component(options.emit_core, &plan.import_adapters, &plan.export_adapters)?;
  } else if options.wasi && options.world == WasiWorld::Component {
    validate_perceus_component_world(options.emit_core, &plan.import_adapters, &plan.export_adapters)?;
    let referenced = collect_referenced_program_defs(program);
    plan.import_adapters.retain(|owner, _| referenced.contains(owner));
  } else if plan.is_component {
    validate_component_export_symbols(&plan.export_adapters)?;
  }

  // Intern static strings & nominal layouts needed by WASI / HTTP runtime helpers.
  if plan.uses_stdout || plan.uses_stderr {
    let _ = registry.intern_string(b" ");
    let _ = registry.intern_string(b"\n");
    let _ = registry.intern_string(b"Calcit raise");
    let _ = registry.intern_string(b"<value>");
  }
  if plan.uses_stdin {
    let _ = registry.intern_string(READ_STDIN_ERR_MSG);
  }
  if plan.uses_fs_read || plan.uses_preview1_fs_read {
    let _ = registry.intern_string(FS_READ_ERR_MSG);
    let _ = registry.intern_string(FS_READ_BYTES_ERR_MSG);
  }
  if plan.uses_fs_write || plan.uses_preview1_fs_write {
    let _ = registry.intern_string(FS_WRITE_ERR_MSG);
  }
  if plan.uses_fs_create_dir_all {
    let _ = registry.intern_string(FS_CREATE_DIR_ALL_ERR_MSG);
  }
  if plan.uses_fs_remove_file {
    let _ = registry.intern_string(FS_REMOVE_FILE_ERR_MSG);
  }
  if plan.uses_fs_rename {
    let _ = registry.intern_string(FS_RENAME_ERR_MSG);
  }
  if plan.uses_fs_read_dir || plan.uses_preview1_fs_read_dir {
    let _ = registry.intern_string(b"fs-path:read-dir failed");
    let _ = registry.intern_string(b"fs-path:walk-dir failed");
    let _ = registry.intern_string(b"try-read-dir failed");
  }

  let str_ty = Arc::new(CalcitTypeAnnotation::String);
  let buf_ty = Arc::new(CalcitTypeAnnotation::Buffer);
  let unit_ty = Arc::new(CalcitTypeAnnotation::Unit);
  let bool_ty = Arc::new(CalcitTypeAnnotation::Bool);

  if plan.uses_env || plan.uses_preview1_env || plan.uses_stdin_line {
    let opt_str = Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from("calcit.core/Option"),
      Arc::new(vec![str_ty.clone()]),
    ));
    plan.opt_string_layout = ensure_enum_layout(registry, None, opt_str.as_ref());
  }
  if plan.uses_stdin || plan.uses_fs_read || plan.uses_preview1_fs_read {
    let res_str = Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from("calcit.core/Result"),
      Arc::new(vec![str_ty.clone(), str_ty.clone()]),
    ));
    plan.res_string_string_layout = ensure_enum_layout(registry, None, res_str.as_ref());
  }
  if plan.uses_stdin || plan.uses_fs_read || plan.uses_preview1_fs_read || plan.uses_random || plan.uses_preview1_random {
    let res_buf = Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from("calcit.core/Result"),
      Arc::new(vec![buf_ty, str_ty.clone()]),
    ));
    plan.res_buffer_string_layout = ensure_enum_layout(registry, None, res_buf.as_ref());
  }
  if plan.uses_fs_write
    || plan.uses_fs_create_dir_all
    || plan.uses_fs_remove_file
    || plan.uses_fs_rename
    || plan.uses_preview1_fs_write
    || plan.uses_wait
    || plan.uses_preview1_poll
    || plan.uses_http_response_stream
  {
    let res_unit = Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from("calcit.core/Result"),
      Arc::new(vec![unit_ty, str_ty.clone()]),
    ));
    plan.res_unit_string_layout = ensure_enum_layout(registry, None, res_unit.as_ref());
  }
  if plan.uses_any_wasi_03_fs()
    || plan.uses_preview1_fs_read
    || plan.uses_preview1_fs_write
    || plan.uses_preview1_fs_read_dir
    || plan.fs_path_layout.is_some()
  {
    let fsp = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/FsPath"), Arc::new(Vec::new())));
    plan.fs_path_layout = ensure_struct_layout(registry, None, fsp.as_ref());
  }
  if plan.uses_fs_read_dir || plan.uses_preview1_fs_read_dir {
    let opt_bool = Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from("calcit.core/Option"),
      Arc::new(vec![bool_ty]),
    ));
    plan.opt_bool_layout = ensure_enum_layout(registry, None, opt_bool.as_ref());
    let fsp = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/FsPath"), Arc::new(Vec::new())));
    let list_fsp = Arc::new(CalcitTypeAnnotation::List(fsp));
    let res_list_fsp = Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from("calcit.core/Result"),
      Arc::new(vec![list_fsp, str_ty.clone()]),
    ));
    plan.res_list_fs_path_string_layout = ensure_enum_layout(registry, None, res_list_fsp.as_ref());
    let list_str = Arc::new(CalcitTypeAnnotation::List(str_ty.clone()));
    let res_list_str = Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from("calcit.core/Result"),
      Arc::new(vec![list_str, str_ty.clone()]),
    ));
    plan.res_list_string_string_layout = ensure_enum_layout(registry, None, res_list_str.as_ref());
  }

  if plan.is_component && plan.is_wasi && plan.world == WasiWorld::Http {
    let _ = registry.intern_string(b"/");
    let _ = registry.intern_string(HTTP_STATIC_CONTENT_TYPE_KEY);
    let _ = registry.intern_string(HTTP_STATIC_CONTENT_TYPE_TEXT_PLAIN);
    let _ = registry.intern_string(HTTP_STATIC_BAD_REQUEST_MSG);
    let _ = registry.intern_string(HTTP_STATIC_BODY_TOO_LARGE_MSG);
    let _ = registry.intern_string(HTTP_STATIC_INTERNAL_ERROR_MSG);

    let tref = |n: &'static str| Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from(n), Arc::new(Vec::new())));
    plan.http_header_layout = ensure_struct_layout(registry, None, tref("calcit.core/HttpHeader").as_ref());
    plan.http_request_layout = ensure_struct_layout(registry, None, tref("calcit.core/HttpRequest").as_ref());
    plan.http_response_layout = ensure_struct_layout(registry, None, tref("calcit.core/HttpResponse").as_ref());
    plan.http_method_layout = ensure_enum_layout(registry, None, tref("calcit.core/HttpMethod").as_ref());
    plan.http_body_layout = ensure_enum_layout(registry, None, tref("calcit.core/HttpBody").as_ref());
    let res_resp = Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from("calcit.core/Result"),
      Arc::new(vec![tref("calcit.core/HttpResponse"), str_ty]),
    ));
    plan.res_http_response_layout = ensure_enum_layout(registry, None, res_resp.as_ref());
    if plan.is_http_streaming {
      let rbs_ty = tref("calcit.core/ReadableByteStream");
      let sce_ty = tref("calcit.core/StreamConsumeError");
      plan.readable_byte_stream_layout = ensure_struct_layout(registry, None, rbs_ty.as_ref());
      plan.stream_consume_error_layout = ensure_enum_layout(registry, None, sce_ty.as_ref());
      let res_stream = Arc::new(CalcitTypeAnnotation::TypeRef(
        Arc::from("calcit.core/Result"),
        Arc::new(vec![Arc::new(CalcitTypeAnnotation::Unit), sce_ty]),
      ));
      plan.res_unit_stream_err_layout = ensure_enum_layout(registry, None, res_stream.as_ref());
    }
    if plan.uses_http_response_stream {
      let _ = registry.intern_string(super::HTTP_STREAM_ALREADY_COMMITTED_MSG);
      let _ = registry.intern_string(super::HTTP_STREAM_BAD_STATUS_MSG);
      let _ = registry.intern_string(super::HTTP_STREAM_CONTENT_LENGTH_MSG);
      let _ = registry.intern_string(super::HTTP_STREAM_BAD_HEADER_MSG);
      let _ = registry.intern_string(super::HTTP_STREAM_OPEN_FAIL_MSG);
      let _ = registry.intern_string(super::HTTP_STREAM_INACTIVE_WRITER_MSG);
      let _ = registry.intern_string(super::HTTP_STREAM_WRITE_FAIL_MSG);
      let writer_ty = tref("calcit.core/HttpStreamWriter");
      plan.http_stream_writer_layout = ensure_struct_layout(registry, None, writer_ty.as_ref());
    }
  }

  // Plan host imports for Component boundary.
  if plan.is_component {
    if plan.is_wasi {
      match plan.world {
        WasiWorld::Command => {
          if plan.uses_stdout {
            register_wasi_03_stdio_imports(&mut plan, "stdout");
          }
          if plan.uses_stderr {
            register_wasi_03_stdio_imports(&mut plan, "stderr");
          }
          if plan.uses_args {
            plan.add_import("wasi:cli/environment@0.3.1", "get-arguments", vec![ValType::I32], vec![]);
          }
          if plan.uses_env {
            plan.add_import("wasi:cli/environment@0.3.1", "get-environment", vec![ValType::I32], vec![]);
          }
          if plan.uses_exit {
            plan.add_import("wasi:cli/exit@0.3.1", "exit-with-code", vec![ValType::I32], vec![]);
          }
          if plan.uses_monotonic_clock {
            plan.add_import("wasi:clocks/monotonic-clock@0.3.1", "now", vec![], vec![ValType::I64]);
          }
          if plan.uses_wait {
            plan.add_import(
              "wasi:clocks/monotonic-clock@0.3.1",
              "[async-lower]wait-for",
              vec![ValType::I64],
              vec![ValType::I32],
            );
          }
          if plan.uses_wall_clock {
            plan.add_import("wasi:clocks/system-clock@0.3.1", "now", vec![ValType::I32], vec![]);
          }
          if plan.uses_random {
            plan.add_import(
              "wasi:random/random@0.3.1",
              "get-random-bytes",
              vec![ValType::I64, ValType::I32],
              vec![],
            );
          }
          if plan.uses_stdin {
            let m = "wasi:cli/stdin@0.3.1";
            plan.add_import(m, "read-via-stream", vec![ValType::I32], vec![]);
            plan.add_import(
              m,
              "[async-lower][stream-read-0]read-via-stream",
              vec![ValType::I32, ValType::I32, ValType::I32],
              vec![ValType::I32],
            );
            plan.add_import(m, "[stream-drop-readable-0]read-via-stream", vec![ValType::I32], vec![]);
            plan.add_import(
              m,
              "[future-read-1]read-via-stream",
              vec![ValType::I32, ValType::I32],
              vec![ValType::I32],
            );
            plan.add_import(m, "[future-drop-readable-1]read-via-stream", vec![ValType::I32], vec![]);
          }
          if plan.uses_any_wasi_03_fs() {
            plan.add_import("wasi:filesystem/preopens@0.3.1", "get-directories", vec![ValType::I32], vec![]);
            let ft = "wasi:filesystem/types@0.3.1";
            plan.add_import(ft, "[resource-drop]descriptor", vec![ValType::I32], vec![]);
            if plan.uses_fs_read || plan.uses_fs_write || plan.uses_fs_read_dir {
              plan.add_import(
                ft,
                "[async-lower][method]descriptor.open-at",
                vec![ValType::I32, ValType::I32],
                vec![ValType::I32],
              );
            }
            if plan.uses_fs_exists || plan.uses_fs_create_dir_all {
              plan.add_import(
                ft,
                "[async-lower][method]descriptor.stat-at",
                vec![ValType::I32, ValType::I32, ValType::I32, ValType::I32, ValType::I32],
                vec![ValType::I32],
              );
            }
            if plan.uses_fs_create_dir_all {
              plan.add_import(
                ft,
                "[async-lower][method]descriptor.create-directory-at",
                vec![ValType::I32, ValType::I32, ValType::I32, ValType::I32],
                vec![ValType::I32],
              );
            }
            if plan.uses_fs_remove_file {
              plan.add_import(
                ft,
                "[async-lower][method]descriptor.unlink-file-at",
                vec![ValType::I32, ValType::I32, ValType::I32, ValType::I32],
                vec![ValType::I32],
              );
            }
            if plan.uses_fs_rename {
              plan.add_import(
                ft,
                "[async-lower][method]descriptor.rename-at",
                vec![ValType::I32, ValType::I32],
                vec![ValType::I32],
              );
            }
            if plan.uses_fs_read {
              plan.add_import(
                ft,
                "[method]descriptor.read-via-stream",
                vec![ValType::I32, ValType::I64, ValType::I32],
                vec![],
              );
              plan.add_import(
                ft,
                "[async-lower][stream-read-0][method]descriptor.read-via-stream",
                vec![ValType::I32, ValType::I32, ValType::I32],
                vec![ValType::I32],
              );
              plan.add_import(
                ft,
                "[stream-drop-readable-0][method]descriptor.read-via-stream",
                vec![ValType::I32],
                vec![],
              );
              plan.add_import(
                ft,
                "[future-read-1][method]descriptor.read-via-stream",
                vec![ValType::I32, ValType::I32],
                vec![ValType::I32],
              );
              plan.add_import(
                ft,
                "[future-drop-readable-1][method]descriptor.read-via-stream",
                vec![ValType::I32],
                vec![],
              );
            }
            if plan.uses_fs_write {
              plan.add_import(ft, "[stream-new-0][method]descriptor.write-via-stream", vec![], vec![ValType::I64]);
              plan.add_import(
                ft,
                "[stream-write-0][method]descriptor.write-via-stream",
                vec![ValType::I32, ValType::I32, ValType::I32],
                vec![ValType::I32],
              );
              plan.add_import(
                ft,
                "[stream-drop-writable-0][method]descriptor.write-via-stream",
                vec![ValType::I32],
                vec![],
              );
              plan.add_import(
                ft,
                "[method]descriptor.write-via-stream",
                vec![ValType::I32, ValType::I32, ValType::I64],
                vec![ValType::I32],
              );
              plan.add_import(
                ft,
                "[future-read-1][method]descriptor.write-via-stream",
                vec![ValType::I32, ValType::I32],
                vec![ValType::I32],
              );
              plan.add_import(
                ft,
                "[future-drop-readable-1][method]descriptor.write-via-stream",
                vec![ValType::I32],
                vec![],
              );
            }
            if plan.uses_fs_read_dir {
              plan.add_import(ft, "[method]descriptor.read-directory", vec![ValType::I32, ValType::I32], vec![]);
              plan.add_import(
                ft,
                "[async-lower][stream-read-0][method]descriptor.read-directory",
                vec![ValType::I32, ValType::I32, ValType::I32],
                vec![ValType::I32],
              );
              plan.add_import(
                ft,
                "[stream-drop-readable-0][method]descriptor.read-directory",
                vec![ValType::I32],
                vec![],
              );
              plan.add_import(
                ft,
                "[future-read-1][method]descriptor.read-directory",
                vec![ValType::I32, ValType::I32],
                vec![ValType::I32],
              );
              plan.add_import(
                ft,
                "[future-drop-readable-1][method]descriptor.read-directory",
                vec![ValType::I32],
                vec![],
              );
            }
          }
          if plan.uses_async_wasi_cli() {
            plan.add_import("$root", "[waitable-set-new]", vec![], vec![ValType::I32]);
            plan.add_import("$root", "[waitable-set-wait]", vec![ValType::I32, ValType::I32], vec![ValType::I32]);
            plan.add_import("$root", "[waitable-set-drop]", vec![ValType::I32], vec![]);
            plan.add_import("$root", "[waitable-join]", vec![ValType::I32, ValType::I32], vec![]);
            plan.add_import("$root", "[subtask-drop]", vec![ValType::I32], vec![]);
            plan.add_import("[export]wasi:cli/run@0.3.1", "[task-return]run", vec![ValType::I32], vec![]);
          }
        }
        WasiWorld::Http => {
          let v = plan.wasi_version;
          register_wasi_http_02_imports(&mut plan);
          if plan.uses_stdout {
            plan.add_import(&v.interface("wasi:cli/stdout"), "get-stdout", vec![], vec![ValType::I32]);
          }
          if plan.uses_stderr {
            plan.add_import(&v.interface("wasi:cli/stderr"), "get-stderr", vec![], vec![ValType::I32]);
          }
          if plan.uses_env {
            plan.add_import(&v.interface("wasi:cli/environment"), "get-environment", vec![ValType::I32], vec![]);
          }
          if plan.uses_monotonic_clock {
            plan.add_import(&v.interface("wasi:clocks/monotonic-clock"), "now", vec![], vec![ValType::I64]);
          }
          if plan.uses_wall_clock {
            plan.add_import(&v.interface("wasi:clocks/wall-clock"), "now", vec![ValType::I32], vec![]);
          }
          if plan.uses_random {
            plan.add_import(
              &v.interface("wasi:random/random"),
              "get-random-bytes",
              vec![ValType::I64, ValType::I32],
              vec![],
            );
          }
        }
        WasiWorld::Realtime | WasiWorld::Component => {}
      }
    }

    // Register Canonical ABI async lifecycle imports for async `defwasm-export` & `ReadableByteStream` consumers.
    let has_stream_export = plan.export_adapters.iter().any(|a| a.stream_consumer.is_some());
    if has_stream_export {
      plan.add_import("$root", "[waitable-set-new]", vec![], vec![ValType::I32]);
      plan.add_import("$root", "[waitable-join]", vec![ValType::I32, ValType::I32], vec![]);
      plan.add_import("$root", "[waitable-set-drop]", vec![ValType::I32], vec![]);
      plan.add_import("$root", "[context-get-0]", vec![], vec![ValType::I32]);
      plan.add_import("$root", "[context-set-0]", vec![ValType::I32], vec![]);
      plan.add_import("[export]$root", "[task-cancel]", vec![], vec![]);
    }
    for i in 0..plan.export_adapters.len() {
      let export_mod = plan.export_adapters[i]
        .interface
        .as_deref()
        .map(|iface| format!("[export]{iface}"))
        .unwrap_or_else(|| "[export]$root".to_owned());
      let raw_sym = plan.export_adapters[i].raw_symbol.clone();
      if plan.export_adapters[i].stream_consumer.is_some() {
        let tr = plan.add_import(
          &export_mod,
          &format!("[task-return]{raw_sym}"),
          vec![ValType::I32, ValType::I32],
          vec![],
        );
        let sr = plan.add_import(
          &export_mod,
          &format!("[async-lower][stream-read-0]{raw_sym}"),
          vec![ValType::I32, ValType::I32, ValType::I32],
          vec![ValType::I32],
        );
        let sc = plan.add_import(
          &export_mod,
          &format!("[async-lower][stream-cancel-read-0]{raw_sym}"),
          vec![ValType::I32],
          vec![ValType::I32],
        );
        let sd = plan.add_import(
          &export_mod,
          &format!("[stream-drop-readable-0]{raw_sym}"),
          vec![ValType::I32],
          vec![],
        );
        plan.export_adapters[i].task_return_import_idx = Some(tr);
        let consumer = plan.export_adapters[i].stream_consumer.as_mut().expect("stream consumer");
        consumer.stream_read_idx = sr;
        consumer.stream_cancel_read_idx = sc;
        consumer.stream_drop_readable_idx = sd;
      } else if plan.export_adapters[i].is_async {
        let flat_res = cabi_flat_types(&plan.export_adapters[i].result.0);
        let tr_params = if flat_res.is_empty() {
          vec![]
        } else if flat_res.len() <= CABI_MAX_FLAT_PARAMS {
          flat_res
        } else {
          vec![ValType::I32]
        };
        let tr = plan.add_import(&export_mod, &format!("[task-return]{raw_sym}"), tr_params, vec![]);
        plan.export_adapters[i].task_return_import_idx = Some(tr);
      }
    }

    if plan.import_adapters.values().any(|a| a.is_async) {
      plan.add_import("$root", "[waitable-set-new]", vec![], vec![ValType::I32]);
      plan.add_import("$root", "[waitable-set-wait]", vec![ValType::I32, ValType::I32], vec![ValType::I32]);
      plan.add_import("$root", "[waitable-set-drop]", vec![ValType::I32], vec![]);
      plan.add_import("$root", "[waitable-join]", vec![ValType::I32, ValType::I32], vec![]);
      plan.add_import("$root", "[subtask-drop]", vec![ValType::I32], vec![]);
    }

    // Register custom `defwasm-import` Canonical ABI host imports.
    let mut import_keys: Vec<String> = plan.import_adapters.keys().cloned().collect();
    import_keys.sort();
    for k in import_keys {
      let adapter = plan.import_adapters.get(&k).expect("adapter key").clone();
      let import_symbol = if adapter.is_async && !adapter.symbol.starts_with("[async-lower]") {
        format!("[async-lower]{}", adapter.symbol)
      } else {
        adapter.symbol.clone()
      };
      let (wasm_params, wasm_results) = cabi_import_wasm_sig(&adapter);
      if let Some(&index) = plan.host_import_map.get(&(adapter.module.clone(), import_symbol.clone())) {
        let previous = &plan.host_imports[index as usize];
        if previous.params != wasm_params || previous.results != wasm_results {
          return Err(PerceusCodegenError::new(
            &k,
            format!(
              "conflicting Canonical ABI signatures for import `{}#{}`",
              adapter.module, import_symbol
            ),
          ));
        }
      }
      let idx = plan.add_import(&adapter.module, &import_symbol, wasm_params, wasm_results);
      plan.import_adapters.get_mut(&k).expect("adapter").host_import_idx = idx;
    }

    // Register `[resource-drop]<name>` host imports for all imported WIT resources referenced by retained adapters.
    let mut resources: BTreeMap<i32, (String, String)> = BTreeMap::new();
    for adapter in plan.import_adapters.values() {
      for (p_cabi, _) in &adapter.params {
        collect_cabi_resources(p_cabi, &mut resources);
      }
      collect_cabi_resources(&adapter.result.0, &mut resources);
    }
    for adapter in &plan.export_adapters {
      for (p_cabi, _) in &adapter.params {
        collect_cabi_resources(p_cabi, &mut resources);
      }
      collect_cabi_resources(&adapter.result.0, &mut resources);
    }
    for (desc_id, (interface, resource)) in resources {
      let drop_sym = format!("[resource-drop]{resource}");
      let drop_idx = plan.add_import(&interface, &drop_sym, vec![ValType::I32], vec![]);
      plan.resource_drop_hooks.push((desc_id, drop_idx));
    }
  }

  Ok(plan)
}

fn register_wasi_03_stdio_imports(plan: &mut ComponentModulePlan, iface: &str) {
  let m = format!("wasi:cli/{iface}@0.3.1");
  plan.add_import(&m, "[stream-new-0]write-via-stream", vec![], vec![ValType::I64]);
  plan.add_import(&m, "write-via-stream", vec![ValType::I32], vec![ValType::I32]);
  plan.add_import(
    &m,
    "[stream-write-0]write-via-stream",
    vec![ValType::I32, ValType::I32, ValType::I32],
    vec![ValType::I32],
  );
  plan.add_import(&m, "[stream-drop-writable-0]write-via-stream", vec![ValType::I32], vec![]);
  plan.add_import(
    &m,
    "[future-read-1]write-via-stream",
    vec![ValType::I32, ValType::I32],
    vec![ValType::I32],
  );
  plan.add_import(&m, "[future-drop-readable-1]write-via-stream", vec![ValType::I32], vec![]);
}

fn register_wasi_http_02_imports(plan: &mut ComponentModulePlan) {
  let v = plan.wasi_version;
  let ht = v.interface("wasi:http/types");
  let io_s = v.interface("wasi:io/streams");
  let io_e = v.interface("wasi:io/error");
  let ht = ht.as_str();
  let io_s = io_s.as_str();
  let io_e = io_e.as_str();
  plan.add_import(ht, "[resource-drop]incoming-request", vec![ValType::I32], vec![]);
  plan.add_import(ht, "[method]incoming-request.method", vec![ValType::I32, ValType::I32], vec![]);
  plan.add_import(
    ht,
    "[method]incoming-request.path-with-query",
    vec![ValType::I32, ValType::I32],
    vec![],
  );
  plan.add_import(ht, "[method]incoming-request.headers", vec![ValType::I32], vec![ValType::I32]);
  plan.add_import(ht, "[method]incoming-request.consume", vec![ValType::I32, ValType::I32], vec![]);
  plan.add_import(ht, "[resource-drop]incoming-body", vec![ValType::I32], vec![]);
  plan.add_import(ht, "[method]incoming-body.stream", vec![ValType::I32, ValType::I32], vec![]);
  plan.add_import(ht, "[constructor]fields", vec![], vec![ValType::I32]);
  plan.add_import(ht, "[resource-drop]fields", vec![ValType::I32], vec![]);
  plan.add_import(ht, "[method]fields.entries", vec![ValType::I32, ValType::I32], vec![]);
  plan.add_import(
    ht,
    "[method]fields.append",
    vec![ValType::I32, ValType::I32, ValType::I32, ValType::I32, ValType::I32, ValType::I32],
    vec![],
  );
  plan.add_import(ht, "[constructor]outgoing-response", vec![ValType::I32], vec![ValType::I32]);
  plan.add_import(ht, "[resource-drop]outgoing-response", vec![ValType::I32], vec![]);
  plan.add_import(
    ht,
    "[method]outgoing-response.set-status-code",
    vec![ValType::I32, ValType::I32],
    vec![ValType::I32],
  );
  plan.add_import(ht, "[method]outgoing-response.body", vec![ValType::I32, ValType::I32], vec![]);
  plan.add_import(ht, "[resource-drop]outgoing-body", vec![ValType::I32], vec![]);
  plan.add_import(ht, "[method]outgoing-body.write", vec![ValType::I32, ValType::I32], vec![]);
  plan.add_import(
    ht,
    "[static]outgoing-body.finish",
    vec![ValType::I32, ValType::I32, ValType::I32, ValType::I32],
    vec![],
  );
  plan.add_import(
    ht,
    "[static]response-outparam.set",
    vec![
      ValType::I32,
      ValType::I32,
      ValType::I32,
      ValType::I32,
      ValType::I64,
      ValType::I32,
      ValType::I32,
      ValType::I32,
      ValType::I32,
    ],
    vec![],
  );
  plan.add_import(
    io_s,
    "[method]input-stream.blocking-read",
    vec![ValType::I32, ValType::I64, ValType::I32],
    vec![],
  );
  plan.add_import(io_s, "[resource-drop]input-stream", vec![ValType::I32], vec![]);
  plan.add_import(
    io_s,
    "[method]output-stream.blocking-write-and-flush",
    vec![ValType::I32, ValType::I32, ValType::I32, ValType::I32],
    vec![],
  );
  plan.add_import(io_s, "[resource-drop]output-stream", vec![ValType::I32], vec![]);
  plan.add_import(io_e, "[resource-drop]error", vec![ValType::I32], vec![]);
}

pub(super) fn cabi_import_wasm_sig(adapter: &CabiImportAdapter) -> (Vec<ValType>, Vec<ValType>) {
  let flat_params: Vec<ValType> = adapter.params.iter().flat_map(|(t, _)| cabi_flat_types(t)).collect();
  let max_flat_params = if adapter.is_async { 4 } else { CABI_MAX_FLAT_PARAMS };
  let mut wasm_params = if flat_params.len() > max_flat_params {
    vec![ValType::I32]
  } else {
    flat_params
  };
  if adapter.is_async {
    if !matches!(adapter.result.0, CabiType::Unit) {
      wasm_params.push(ValType::I32);
    }
    return (wasm_params, vec![ValType::I32]);
  }
  let flat_results = cabi_flat_types(&adapter.result.0);
  let wasm_results = if flat_results.len() > CABI_MAX_FLAT_RESULTS {
    wasm_params.push(ValType::I32);
    vec![]
  } else {
    flat_results
  };
  (wasm_params, wasm_results)
}

pub(super) fn cabi_export_wasm_sig(adapter: &CabiExportAdapter) -> (Vec<ValType>, Vec<ValType>) {
  if adapter.stream_consumer.is_some() {
    return (vec![ValType::I32], vec![ValType::I32]);
  }
  let flat_params: Vec<ValType> = adapter.params.iter().flat_map(|(t, _)| cabi_flat_types(t)).collect();
  let wasm_params = if flat_params.len() > CABI_MAX_FLAT_PARAMS {
    vec![ValType::I32]
  } else {
    flat_params
  };
  if adapter.is_async {
    return (wasm_params, vec![]);
  }
  let flat_results = cabi_flat_types(&adapter.result.0);
  let wasm_results = if flat_results.len() > CABI_MAX_FLAT_RESULTS {
    vec![ValType::I32]
  } else {
    flat_results
  };
  (wasm_params, wasm_results)
}

fn scan_fn_wasi_usage(
  owner: &str,
  pf: &PerceusFn,
  options: &PerceusWasmOptions,
  plan: &mut ComponentModulePlan,
  registry: &mut TypeRegistry,
) -> Result<(), PerceusCodegenError> {
  let mut local_types = LocalEffTypeMap::new();
  for p in &pf.params {
    local_types.insert(p.local(), vec![p.ty.clone()]);
  }
  for e in &pf.body {
    scan_expr_wasi_usage(owner, e, options, plan, registry, &mut local_types)?;
  }
  Ok(())
}

fn scan_expr_wasi_usage(
  owner: &str,
  expr: &PerceusExpr,
  options: &PerceusWasmOptions,
  plan: &mut ComponentModulePlan,
  registry: &mut TypeRegistry,
  local_types: &mut LocalEffTypeMap,
) -> Result<(), PerceusCodegenError> {
  match &expr.kind {
    PerceusExprKind::Dup { body, .. } | PerceusExprKind::Drop { body, .. } | PerceusExprKind::DropReuse { body, .. } => {
      scan_expr_wasi_usage(owner, body, options, plan, registry, local_types)?;
    }
    PerceusExprKind::Let { binding, init, body } => {
      let init_eff = resolve_effective_expr_type(init, local_types);
      scan_expr_wasi_usage(owner, init, options, plan, registry, local_types)?;
      let key = binding.local();
      local_types.entry(key.clone()).or_default().push(init_eff);
      for b in body {
        scan_expr_wasi_usage(owner, b, options, plan, registry, local_types)?;
      }
      if let Some(st) = local_types.get_mut(&key) {
        st.pop();
      }
    }
    PerceusExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      scan_expr_wasi_usage(owner, cond, options, plan, registry, local_types)?;
      scan_expr_wasi_usage(owner, then_branch, options, plan, registry, local_types)?;
      scan_expr_wasi_usage(owner, else_branch, options, plan, registry, local_types)?;
    }
    PerceusExprKind::Do(items)
    | PerceusExprKind::Recur(items)
    | PerceusExprKind::ListLiteral { elements: items, .. }
    | PerceusExprKind::SetLiteral { elements: items, .. } => {
      for item in items {
        scan_expr_wasi_usage(owner, item, options, plan, registry, local_types)?;
      }
    }
    PerceusExprKind::MapLiteral { entries, .. } => {
      for (k, v) in entries {
        scan_expr_wasi_usage(owner, k, options, plan, registry, local_types)?;
        scan_expr_wasi_usage(owner, v, options, plan, registry, local_types)?;
      }
    }
    PerceusExprKind::Lambda { captures, func } => {
      let mut inner = LocalEffTypeMap::new();
      for p in &func.params {
        inner.entry(p.local()).or_default().push(p.ty.clone());
      }
      for c in captures {
        let ce = local_types
          .get(&c.local())
          .and_then(|s| s.last().cloned())
          .unwrap_or_else(|| c.ty.clone());
        inner.entry(c.local()).or_default().push(ce);
      }
      for b in &func.body {
        scan_expr_wasi_usage(owner, b, options, plan, registry, &mut inner)?;
      }
    }
    PerceusExprKind::CallDynamic { callee, args } => {
      scan_expr_wasi_usage(owner, callee, options, plan, registry, local_types)?;
      for arg in args {
        scan_expr_wasi_usage(owner, arg, options, plan, registry, local_types)?;
      }
    }
    PerceusExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } => {
      for arg in args {
        scan_expr_wasi_usage(owner, arg, options, plan, registry, local_types)?;
      }
      if callee_ns.as_ref() == "calcit.core" {
        match callee_def.as_ref() {
          "println" | "echo" => {
            if options.wasi && options.world == WasiWorld::Realtime {
              return Err(PerceusCodegenError::new(
                owner,
                format!(
                  "E_WASI_REALTIME: `println` / `eprintln` / `echo` are not supported in `--world realtime` (`{}`)",
                  crate::realtime_server::MODULE
                ),
              ));
            }
            if options.wasi && options.world == WasiWorld::Component {
              return Err(PerceusCodegenError::new(
                owner,
                "E_WASM_CAPABILITY: `println` / `eprintln` / `echo` are not supported in `--world component`; import a capability interface such as `wasi:logging/logging` via `defwasm-import` instead",
              ));
            }
            if options.wasi && options.boundary == WasmBoundary::Component {
              plan.uses_stdout = true;
            }
          }
          "eprintln" => {
            if options.wasi && options.world == WasiWorld::Realtime {
              return Err(PerceusCodegenError::new(
                owner,
                format!(
                  "E_WASI_REALTIME: `println` / `eprintln` / `echo` are not supported in `--world realtime` (`{}`)",
                  crate::realtime_server::MODULE
                ),
              ));
            }
            if options.wasi && options.world == WasiWorld::Component {
              return Err(PerceusCodegenError::new(
                owner,
                "E_WASM_CAPABILITY: `println` / `eprintln` / `echo` are not supported in `--world component`; import a capability interface such as `wasi:logging/logging` via `defwasm-import` instead",
              ));
            }
            if options.wasi && options.boundary == WasmBoundary::Component {
              plan.uses_stderr = true;
            }
          }
          "&apply-proc" => {
            if options.wasi
              && options.boundary == WasmBoundary::Component
              && !matches!(options.world, WasiWorld::Realtime | WasiWorld::Component)
              && matches!(args.first().map(|a| &a.kind), Some(PerceusExprKind::Literal(calcit_core::typed_ir::TypedLiteral::Str(s))) if s.as_ref() == "raise")
            {
              plan.uses_stderr = true;
            }
          }
          "try-read-dir" => {
            require_wasi_wait_capability(owner, "&fs-read-dir", options)?;
            if options.boundary == WasmBoundary::Component {
              plan.uses_fs_read_dir = true;
            } else {
              plan.uses_preview1_fs_read_dir = true;
              plan.needs_utf8_validator = true;
            }
          }
          "consume-readable-byte-stream" => {
            validate_consume_stream_call_static(owner, args, options, plan)?;
          }
          "http-stream-response!" | "http-stream-write!" | "http-stream-write-bytes!" => {
            let fn_name = callee_def.as_ref();
            let expected_arity = if fn_name == "http-stream-response!" { 3 } else { 2 };
            if !(options.wasi && options.boundary == WasmBoundary::Component && options.world == WasiWorld::Http) {
              if options.wasi && options.world == WasiWorld::Realtime {
                return Err(PerceusCodegenError::new(
                  owner,
                  format!(
                    "E_WASI_REALTIME: `{fn_name}` is not supported in `--world realtime` (`{}`)",
                    crate::realtime_server::MODULE
                  ),
                ));
              }
              return Err(PerceusCodegenError::new(
                owner,
                format!("E_WASM_CAPABILITY: `{fn_name}` requires `calcit wasi --world http`"),
              ));
            }
            if args.len() != expected_arity {
              return Err(PerceusCodegenError::new(
                owner,
                format!("E_WASI_HTTP: `{fn_name}` expects {expected_arity} arguments, got {}", args.len()),
              ));
            }
            plan.uses_http_response_stream = true;
          }
          _ => {}
        }
      }
    }
    PerceusExprKind::CallProc { proc, args } => {
      if matches!(proc, CalcitProc::Raise)
        && options.wasi
        && options.boundary == WasmBoundary::Component
        && !matches!(options.world, WasiWorld::Realtime | WasiWorld::Component)
      {
        plan.uses_stderr = true;
      }
      for arg in args {
        scan_expr_wasi_usage(owner, arg, options, plan, registry, local_types)?;
      }
      match proc {
        CalcitProc::GetArgs => {
          require_wasi_wait_capability(owner, "get-args", options)?;
          if options.boundary == WasmBoundary::Component {
            plan.uses_args = true;
          } else {
            plan.uses_preview1_args = true;
            plan.needs_utf8_validator = true;
          }
        }
        CalcitProc::GetEnv => {
          require_wasi_clock_or_random_capability(owner, "get-env", options)?;
          if options.boundary == WasmBoundary::Component {
            plan.uses_env = true;
          } else {
            plan.uses_preview1_env = true;
            plan.needs_utf8_validator = true;
          }
        }
        CalcitProc::NativeCwd => {
          require_wasi_wait_capability(owner, "cwd", options)?;
          registry.intern_string(b"/");
        }
        CalcitProc::NativeEnvMap => {
          require_wasi_component_capability(owner, "env-map", options, true)?;
          plan.uses_env = true;
          plan.uses_env_map = true;
          registry.uses_heap_map = true;
        }
        CalcitProc::NativeStdinTty => {
          require_wasi_wait_capability(owner, "stdin-tty?", options)?;
        }
        CalcitProc::NativeStdoutTty => {
          require_wasi_wait_capability(owner, "stdout-tty?", options)?;
        }
        CalcitProc::NativeReadStdinLine => {
          require_wasi_component_capability(owner, "read-stdin-line", options, false)?;
          plan.uses_stdin = true;
          plan.uses_stdin_line = true;
        }
        CalcitProc::Quit => {
          if !options.wasi {
            return Err(PerceusCodegenError::new(owner, "E_WASM_CAPABILITY: `quit!` requires `calcit wasi`"));
          }
          if options.world == WasiWorld::Http {
            return Err(PerceusCodegenError::new(
              owner,
              "E_WASI_HTTP: `quit!` is not supported in `--world http`",
            ));
          }
          if options.world == WasiWorld::Realtime {
            return Err(PerceusCodegenError::new(
              owner,
              format!(
                "E_WASI_REALTIME: `quit!` is not supported in `--world realtime` (`{}`); return `Result :err` instead",
                crate::realtime_server::MODULE
              ),
            ));
          }
          if options.world == WasiWorld::Component {
            return Err(PerceusCodegenError::new(
              owner,
              "E_WASM_CAPABILITY: `quit!` is not supported in `--world component`; return `Result :err` instead",
            ));
          }
          if options.boundary == WasmBoundary::Component {
            plan.uses_exit = true;
          } else {
            plan.uses_preview1_quit = true;
          }
        }
        CalcitProc::NativeReadStdinText => {
          require_wasi_component_capability(owner, "read-stdin-text", options, false)?;
          plan.uses_stdin = true;
        }
        CalcitProc::NativeWaitMs => {
          require_wasi_wait_capability(owner, "&wait-ms", options)?;
          if options.boundary == WasmBoundary::Component {
            plan.uses_wait = true;
          } else {
            plan.uses_preview1_poll = true;
          }
        }
        CalcitProc::MonotonicTimeMs => {
          require_wasi_clock_or_random_capability(owner, "monotonic-time-ms", options)?;
          if options.boundary == WasmBoundary::Component {
            plan.uses_monotonic_clock = true;
          } else {
            plan.uses_preview1_clock = true;
          }
        }
        CalcitProc::UnixTimeMs => {
          require_wasi_clock_or_random_capability(owner, "unix-time-ms", options)?;
          if options.boundary == WasmBoundary::Component {
            plan.uses_wall_clock = true;
          } else {
            plan.uses_preview1_clock = true;
          }
        }
        CalcitProc::NativeSecureRandomBytes => {
          require_wasi_clock_or_random_capability(owner, "&secure-random-bytes", options)?;
          if options.boundary == WasmBoundary::Component {
            plan.uses_random = true;
          } else {
            plan.uses_preview1_random = true;
          }
        }
        CalcitProc::NativeFsReadText | CalcitProc::NativeFsReadBytes => {
          require_wasi_wait_capability(owner, "FsPath .read-text", options)?;
          if options.boundary == WasmBoundary::Component {
            plan.uses_fs_read = true;
          } else {
            plan.uses_preview1_fs_read = true;
            plan.needs_utf8_validator = true;
          }
        }
        CalcitProc::NativeFsWriteText | CalcitProc::NativeFsWriteBytes => {
          require_wasi_wait_capability(owner, "FsPath .write-text!", options)?;
          if options.boundary == WasmBoundary::Component {
            plan.uses_fs_write = true;
          } else {
            plan.uses_preview1_fs_write = true;
          }
        }
        CalcitProc::NativeFsReadDir | CalcitProc::ReadDir => {
          require_wasi_wait_capability(owner, "&fs-read-dir", options)?;
          if options.boundary == WasmBoundary::Component {
            plan.uses_fs_read_dir = true;
          } else {
            plan.uses_preview1_fs_read_dir = true;
            plan.needs_utf8_validator = true;
          }
        }
        CalcitProc::NativeFsExists => {
          require_wasi_component_capability(owner, "FsPath .exists?", options, false)?;
          plan.uses_fs_exists = true;
        }
        CalcitProc::NativeFsCreateDirAll => {
          require_wasi_component_capability(owner, "FsPath .create-dir-all!", options, false)?;
          plan.uses_fs_create_dir_all = true;
        }
        CalcitProc::NativeFsRemoveFile => {
          require_wasi_component_capability(owner, "FsPath .remove-file!", options, false)?;
          plan.uses_fs_remove_file = true;
        }
        CalcitProc::NativeFsRename => {
          require_wasi_component_capability(owner, "FsPath .rename!", options, false)?;
          plan.uses_fs_rename = true;
        }
        _ => {}
      }
    }
    PerceusExprKind::CallMethod { receiver, method, args } => {
      scan_expr_wasi_usage(owner, receiver, options, plan, registry, local_types)?;
      for arg in args {
        scan_expr_wasi_usage(owner, arg, options, plan, registry, local_types)?;
      }
      let r_ty = resolve_effective_expr_type(receiver, local_types);
      let r_clean = unwrap_schema_alias(r_ty.as_ref()).unwrap_or(r_ty);
      if is_fs_path_type(r_clean.as_ref()) {
        match method.trim_start_matches('.').trim_start_matches(':') {
          "read-text" | "read-bytes" => {
            require_wasi_wait_capability(owner, "FsPath .read-text", options)?;
            if options.boundary == WasmBoundary::Component {
              plan.uses_fs_read = true;
            } else {
              plan.uses_preview1_fs_read = true;
              plan.needs_utf8_validator = true;
            }
          }
          "write-text!" | "write-bytes!" => {
            require_wasi_wait_capability(owner, "FsPath .write-text!", options)?;
            if options.boundary == WasmBoundary::Component {
              plan.uses_fs_write = true;
            } else {
              plan.uses_preview1_fs_write = true;
            }
          }
          "read-dir" | "walk-dir" => {
            require_wasi_wait_capability(owner, "&fs-read-dir", options)?;
            if options.boundary == WasmBoundary::Component {
              plan.uses_fs_read_dir = true;
            } else {
              plan.uses_preview1_fs_read_dir = true;
              plan.needs_utf8_validator = true;
            }
          }
          "exists?" => {
            require_wasi_component_capability(owner, "FsPath .exists?", options, false)?;
            plan.uses_fs_exists = true;
          }
          "create-dir-all!" => {
            require_wasi_component_capability(owner, "FsPath .create-dir-all!", options, false)?;
            plan.uses_fs_create_dir_all = true;
          }
          "remove-file!" => {
            require_wasi_component_capability(owner, "FsPath .remove-file!", options, false)?;
            plan.uses_fs_remove_file = true;
          }
          "rename!" => {
            require_wasi_component_capability(owner, "FsPath .rename!", options, false)?;
            plan.uses_fs_rename = true;
          }
          "to-string" => {
            plan.fs_path_layout = ensure_struct_layout(registry, None, r_clean.as_ref());
          }
          _ => {}
        }
      }
    }
    PerceusExprKind::TraitCall {
      trait_ref,
      method,
      receiver,
      args,
      ..
    } => {
      scan_expr_wasi_usage(owner, trait_ref, options, plan, registry, local_types)?;
      scan_expr_wasi_usage(owner, receiver, options, plan, registry, local_types)?;
      for arg in args {
        scan_expr_wasi_usage(owner, arg, options, plan, registry, local_types)?;
      }
      let r_ty = resolve_effective_expr_type(receiver, local_types);
      let r_clean = unwrap_schema_alias(r_ty.as_ref()).unwrap_or(r_ty);
      if is_fs_path_type(r_clean.as_ref()) {
        match method.ref_str().trim_start_matches('.').trim_start_matches(':') {
          "read-text" | "read-bytes" => {
            require_wasi_wait_capability(owner, "FsPath .read-text", options)?;
            if options.boundary == WasmBoundary::Component {
              plan.uses_fs_read = true;
            } else {
              plan.uses_preview1_fs_read = true;
              plan.needs_utf8_validator = true;
            }
          }
          "write-text!" | "write-bytes!" => {
            require_wasi_wait_capability(owner, "FsPath .write-text!", options)?;
            if options.boundary == WasmBoundary::Component {
              plan.uses_fs_write = true;
            } else {
              plan.uses_preview1_fs_write = true;
            }
          }
          "read-dir" | "walk-dir" => {
            require_wasi_wait_capability(owner, "&fs-read-dir", options)?;
            if options.boundary == WasmBoundary::Component {
              plan.uses_fs_read_dir = true;
            } else {
              plan.uses_preview1_fs_read_dir = true;
              plan.needs_utf8_validator = true;
            }
          }
          "exists?" => {
            require_wasi_component_capability(owner, "FsPath .exists?", options, false)?;
            plan.uses_fs_exists = true;
          }
          "create-dir-all!" => {
            require_wasi_component_capability(owner, "FsPath .create-dir-all!", options, false)?;
            plan.uses_fs_create_dir_all = true;
          }
          "remove-file!" => {
            require_wasi_component_capability(owner, "FsPath .remove-file!", options, false)?;
            plan.uses_fs_remove_file = true;
          }
          "rename!" => {
            require_wasi_component_capability(owner, "FsPath .rename!", options, false)?;
            plan.uses_fs_rename = true;
          }
          "to-string" => {
            plan.fs_path_layout = ensure_struct_layout(registry, None, r_clean.as_ref());
          }
          _ => {}
        }
      }
    }
    PerceusExprKind::StructConstruct { fields, .. } => {
      for (_, fv) in fields {
        scan_expr_wasi_usage(owner, fv, options, plan, registry, local_types)?;
      }
    }
    PerceusExprKind::StructFieldGet { target, .. } => {
      scan_expr_wasi_usage(owner, target, options, plan, registry, local_types)?;
    }
    PerceusExprKind::StructFieldUpdate { target, updates } => {
      scan_expr_wasi_usage(owner, target, options, plan, registry, local_types)?;
      for u in updates {
        scan_expr_wasi_usage(owner, &u.value, options, plan, registry, local_types)?;
      }
    }
    PerceusExprKind::ReuseAlloc { kind, .. } => match kind {
      calcit_core::perceus_rc::ReuseAllocKind::StructUpdate { updates } => {
        for u in updates {
          scan_expr_wasi_usage(owner, &u.value, options, plan, registry, local_types)?;
        }
      }
      calcit_core::perceus_rc::ReuseAllocKind::StructConstruct { fields, .. } => {
        for (_, v) in fields {
          scan_expr_wasi_usage(owner, v, options, plan, registry, local_types)?;
        }
      }
      calcit_core::perceus_rc::ReuseAllocKind::EnumConstruct { payloads, .. } => {
        for p in payloads {
          scan_expr_wasi_usage(owner, p, options, plan, registry, local_types)?;
        }
      }
    },
    PerceusExprKind::AnyBox { value, .. } | PerceusExprKind::DynBox { value, .. } => {
      scan_expr_wasi_usage(owner, value, options, plan, registry, local_types)?;
    }
    PerceusExprKind::AnyDowncast { boxed, .. } => {
      scan_expr_wasi_usage(owner, boxed, options, plan, registry, local_types)?;
    }
    PerceusExprKind::EnumConstruct { payloads, .. } => {
      for p in payloads {
        scan_expr_wasi_usage(owner, p, options, plan, registry, local_types)?;
      }
    }
    PerceusExprKind::Match { scrutinee, enum_def, arms } => {
      let scrut_eff = resolve_effective_expr_type(scrutinee, local_types);
      scan_expr_wasi_usage(owner, scrutinee, options, plan, registry, local_types)?;
      for arm in arms {
        let mut bound = Vec::new();
        if let calcit_core::perceus_rc::PerceusMatchPattern::Variant {
          tag,
          variant_index,
          bindings,
        } = &arm.pattern
        {
          for (j, b) in bindings.iter().enumerate() {
            let b_ty =
              crate::perceus_codegen::resolve_enum_variant_payload_type(enum_def.as_ref(), scrut_eff.as_ref(), tag, *variant_index, j)
                .unwrap_or_else(|| b.ty.clone());
            let key = b.local();
            local_types.entry(key.clone()).or_default().push(b_ty);
            bound.push(key);
          }
        }
        scan_expr_wasi_usage(owner, &arm.body, options, plan, registry, local_types)?;
        for key in bound {
          if let Some(st) = local_types.get_mut(&key) {
            st.pop();
          }
        }
      }
    }
    PerceusExprKind::ResetRef { target, value } => {
      scan_expr_wasi_usage(owner, target, options, plan, registry, local_types)?;
      scan_expr_wasi_usage(owner, value, options, plan, registry, local_types)?;
    }
    _ => {}
  }
  Ok(())
}

pub(super) fn is_fs_path_type(ty: &CalcitTypeAnnotation) -> bool {
  match ty {
    CalcitTypeAnnotation::Struct(def, _) => def.definition_ref.as_deref() == Some("calcit.core/FsPath"),
    CalcitTypeAnnotation::TypeRef(name, _) => name.trim_start_matches('\'') == "calcit.core/FsPath",
    _ => false,
  }
}

pub(super) fn is_nominal_core_type(ty: &CalcitTypeAnnotation, expected_full: &str) -> bool {
  let clean = unwrap_schema_alias(ty);
  let target = clean.as_deref().unwrap_or(ty);
  match target {
    CalcitTypeAnnotation::Struct(def, _) => def.definition_ref.as_deref() == Some(expected_full),
    CalcitTypeAnnotation::Enum(def, _) => def.definition_ref().map(Arc::as_ref) == Some(expected_full),
    CalcitTypeAnnotation::TypeRef(name, _) => {
      let s = name.trim_start_matches('\'');
      s == expected_full
    }
    _ => false,
  }
}
