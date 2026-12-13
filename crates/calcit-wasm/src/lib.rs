//! WebAssembly and WASI code generation backend for Calcit.

pub mod emit_wasm;
pub mod perceus_codecs;
pub mod perceus_codegen;
pub mod perceus_component;
pub mod wasm_cli;

pub use emit_wasm::{
  WasiWorld, WasmBoundary, WasmTarget, check_wasi_component, check_wasm_command_component, emit_wasm, emit_wasm_with_world,
  validate_perceus_target_in_program, validate_wasm_boundary, validate_wasm_boundary_with_world, validate_wasm_target,
  validate_wasm_target_with_world,
};
pub use perceus_codegen::{PerceusCodegenError, PerceusWasmOptions, emit_perceus_program_to_wasm, emit_perceus_wasm_module};
pub use wasm_cli::{WasmCliOptions, run};
