//! WebAssembly and WASI code generation backend for Calcit.

pub(crate) mod compiled_fn;
pub mod emit_wasm;
pub(crate) mod http_outgoing;
pub(crate) mod number_format;
pub(crate) mod number_parse;
pub mod perceus_codecs;
pub mod perceus_codegen;
pub mod perceus_component;
pub mod perceus_validation;
pub(crate) mod realtime_server;
pub mod target;
pub mod wasm_cli;

pub use emit_wasm::{
  check_wasi_component, check_wasm_command_component, emit_wasm, emit_wasm_with_world, validate_wasm_boundary,
  validate_wasm_boundary_with_world, validate_wasm_target, validate_wasm_target_with_world,
};
pub use perceus_codegen::{PerceusCodegenError, PerceusWasmOptions, emit_perceus_program_to_wasm, emit_perceus_wasm_module};
pub use perceus_validation::validate_perceus_target_in_program;
pub use target::{WasiWorld, WasmBoundary, WasmTarget};
pub use wasm_cli::{WasmCliOptions, run};
