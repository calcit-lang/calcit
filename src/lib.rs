pub use calcit_core::{
  DEFAULT_SNAPSHOT_FILE, LEGACY_SNAPSHOT_FILE, LoadedModuleSnapshot, ProgramEntries, core_snapshot, core_snapshot_revision,
  load_core_snapshot, load_module, load_module_with_sources, merge_module_files, merge_project_module_files, module_manifest_version,
  project_module_folder, quiet_tool_output, read_deps_module_paths, resolve_all_entries_effective_module_paths,
  resolve_effective_module_paths, resolve_module_snapshot_candidates, resolve_module_snapshot_path, run_compiled_program, run_program,
  run_program_with_docs, set_quiet_tool_output, set_verbose_tool_output, validate_snapshot_path, verbose_tool_output,
};

pub use calcit_cli::{call_graph_diff, call_tree, cli_args, def_diff, detailed_snapshot, effects_graph, program_diff};
pub use calcit_core::{
  Calcit, CalcitErr, CalcitFnTypeAnnotation, CalcitProc, CalcitSyntax, CalcitTypeAnnotation, JsNamespaceSource, ProcArity,
  ProcTypeSignature, SyntaxTypeSignature, builtins, calcit, call_stack, data, disk_cache, ffi_boundary, js_ffi_source, program,
  project_state, runner, snapshot, test_support, typed_ir, typed_ir_eval, typed_ir_lint, typed_ir_opt, util,
};

#[cfg(not(target_arch = "wasm32"))]
pub use calcit_core::ffi_abi;
#[cfg(not(target_arch = "wasm32"))]
pub use calcit_core::ffi_async;
pub use calcit_core::ffi_interface_ir;
pub use calcit_core::{
  WASM_IMPORT_UNBOUND_ERROR, WasmImportHostBridge, WasmImportHostBridgeGuard, clear_wasm_import_host_bridge,
  register_wasm_import_host_bridge,
};
#[cfg(feature = "wasm")]
pub use calcit_wasm::wasm_cli;

pub mod codegen {
  pub use calcit_core::codegen::*;
  pub use calcit_js::emit_js;
  pub use calcit_js::typed_ir_codegen;
}

pub mod wasm {
  #[cfg(not(target_arch = "wasm32"))]
  pub use calcit_core::wasm::ffi_abi;
  #[cfg(not(target_arch = "wasm32"))]
  pub use calcit_core::wasm::ffi_async;
  pub use calcit_core::wasm::ffi_interface_ir;
  pub use calcit_core::wasm::host_bridge::{
    self, WASM_IMPORT_UNBOUND_ERROR, WasmImportHostBridge, WasmImportHostBridgeGuard, clear_wasm_import_host_bridge,
    register_wasm_import_host_bridge,
  };

  #[cfg(feature = "wasm")]
  pub use calcit_wasm::{
    PerceusCodegenError, PerceusWasmOptions, WasiComponentProvider, WasiWorld, WasmBoundary, WasmCliOptions, WasmTarget,
    compose_verified_wasi_components, compose_wasi_components, discover_verified_wasi_components_from_deps,
    discover_wasi_components_from_deps, emit_perceus_program_to_wasm, emit_perceus_wasm_module, parse_compose_cli_arg, run, sha256_hex,
    validate_perceus_target_in_program, wasm_cli,
  };
}
