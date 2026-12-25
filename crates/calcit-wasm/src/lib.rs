//! WebAssembly and WASI code generation backend for Calcit.

pub(crate) mod compiled_fn;
pub mod component_compose;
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
pub(crate) mod wit_world;

pub use component_compose::{compose_wasi_components, discover_wasi_components_from_deps, parse_compose_cli_arg};
pub use perceus_codegen::{PerceusCodegenError, PerceusWasmOptions, emit_perceus_program_to_wasm, emit_perceus_wasm_module};
pub use perceus_validation::validate_perceus_target_in_program;
pub use target::{Wasi02Version, WasiWorld, WasmBoundary, WasmTarget};
pub use wasm_cli::{WasmCliOptions, run};
