#[path = "cli_core/auto_mount_deps_cli.rs"]
mod auto_mount_deps_cli;
#[path = "cli_core/cache_module_coords_cli.rs"]
mod cache_module_coords_cli;
#[path = "cli_core/call_stack_renderer.rs"]
mod call_stack_renderer;
#[path = "cli_core/check_only_include_tests_cli.rs"]
mod check_only_include_tests_cli;
#[path = "cli_core/cirru_parse_edn_cli.rs"]
mod cirru_parse_edn_cli;
#[path = "cli_core/cli_stdout.rs"]
mod cli_stdout;
#[path = "cli_core/deprecated_aliases_cli.rs"]
mod deprecated_aliases_cli;
#[path = "cli_core/disk_preprocess_cache_cli.rs"]
mod disk_preprocess_cache_cli;
#[path = "cli_core/encode_map_as_cli.rs"]
mod encode_map_as_cli;
#[path = "cli_core/ffi_evidence_cli.rs"]
mod ffi_evidence_cli;
#[path = "cli_core/format_flag_cli.rs"]
mod format_flag_cli;
#[path = "cli_core/human_markdown_cli.rs"]
mod human_markdown_cli;
#[path = "cli_core/include_content_cli.rs"]
mod include_content_cli;
#[path = "cli_core/ir_sources_cli.rs"]
mod ir_sources_cli;
#[path = "cli_core/macro_expanded_cli.rs"]
mod macro_expanded_cli;
#[path = "cli_core/macro_purity_and_provenance_cli.rs"]
mod macro_purity_and_provenance_cli;
#[path = "cli_core/native_async_exit_cli.rs"]
mod native_async_exit_cli;
#[cfg(feature = "wasm")]
#[path = "cli_core/native_typed_ir_cli.rs"]
mod native_typed_ir_cli;
#[path = "cli_core/query_refs_transitive_cli.rs"]
mod query_refs_transitive_cli;
#[path = "cli_core/script_mode_cli.rs"]
mod script_mode_cli;
#[path = "cli_core/scripting_host_primitives_cli.rs"]
mod scripting_host_primitives_cli;
#[path = "cli_core/test_backend_cli.rs"]
mod test_backend_cli;
#[cfg(feature = "wasm")]
#[path = "cli_core/typed_ir_parity_cli.rs"]
mod typed_ir_parity_cli;
