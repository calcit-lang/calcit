pub use calcit_core::{
  DEFAULT_SNAPSHOT_FILE, LEGACY_SNAPSHOT_FILE, LoadedModuleSnapshot, ProgramEntries, core_snapshot, core_snapshot_revision,
  load_core_snapshot, load_module, load_module_with_sources, merge_module_files, merge_project_module_files, module_manifest_version,
  project_module_folder, quiet_tool_output, resolve_module_snapshot_candidates, resolve_module_snapshot_path, run_program,
  run_program_with_docs, set_quiet_tool_output, validate_snapshot_path,
};

pub use calcit_cli::{call_graph_diff, call_tree, cli_args, def_diff, detailed_snapshot, effects_graph, program_diff};
pub use calcit_core::{
  Calcit, CalcitErr, CalcitFnTypeAnnotation, CalcitProc, CalcitSyntax, CalcitTypeAnnotation, JsNamespaceSource, ProcArity,
  ProcTypeSignature, SyntaxTypeSignature, builtins, calcit, call_stack, data, ffi_boundary, js_ffi_source, program, project_state,
  runner, snapshot, typed_ir, typed_ir_eval, typed_ir_lint, typed_ir_opt, util,
};

#[cfg(not(target_arch = "wasm32"))]
pub use calcit_core::ffi_abi;
#[cfg(not(target_arch = "wasm32"))]
pub use calcit_core::ffi_async;
pub use calcit_core::ffi_interface_ir;
#[cfg(feature = "wasm")]
pub use calcit_wasm::wasm_cli;

pub mod codegen {
  pub use calcit_core::codegen::*;
  pub use calcit_js::emit_js;
  pub use calcit_js::typed_ir_codegen;
  #[cfg(feature = "wasm")]
  pub use calcit_wasm::emit_wasm;
}

pub mod wasm {
  #[cfg(not(target_arch = "wasm32"))]
  pub use calcit_core::wasm::ffi_abi;
  #[cfg(not(target_arch = "wasm32"))]
  pub use calcit_core::wasm::ffi_async;
  pub use calcit_core::wasm::ffi_interface_ir;

  #[cfg(feature = "wasm")]
  pub use calcit_wasm::{
    WasiWorld, WasmBoundary, WasmCliOptions, WasmTarget, check_wasi_component, check_wasm_command_component, emit_wasm,
    emit_wasm_with_world, run, validate_wasm_boundary, validate_wasm_boundary_with_world, validate_wasm_target,
    validate_wasm_target_with_world, wasm_cli,
  };
}
