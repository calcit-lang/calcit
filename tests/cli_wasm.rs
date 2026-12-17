#[path = "cli_wasm/component_ffi_cli.rs"]
mod component_ffi_cli;
#[path = "cli_wasm/component_wasm_cli.rs"]
mod component_wasm_cli;
#[cfg(feature = "wasm")]
#[path = "cli_wasm/fullstack_shared_contract_cli.rs"]
mod fullstack_shared_contract_cli;
#[cfg(feature = "wasm")]
#[path = "cli_wasm/perceus_wasm_cli.rs"]
mod perceus_wasm_cli;
#[cfg(feature = "wasm")]
#[path = "cli_wasm/wasm_component_char_tuple_cli.rs"]
mod wasm_component_char_tuple_cli;
#[cfg(feature = "wasm")]
#[path = "cli_wasm/wasm_component_flags_wide_cli.rs"]
mod wasm_component_flags_wide_cli;
#[cfg(feature = "wasm")]
#[path = "cli_wasm/wasm_component_named_interface_export_cli.rs"]
mod wasm_component_named_interface_export_cli;
#[cfg(feature = "wasm")]
#[path = "cli_wasm/wasm_component_resource_cli.rs"]
mod wasm_component_resource_cli;
#[cfg(feature = "wasm")]
#[path = "cli_wasm/wasm_component_wit_order_cli.rs"]
mod wasm_component_wit_order_cli;
#[path = "cli_wasm/wasm_support_matrix.rs"]
mod wasm_support_matrix;
#[cfg(feature = "wasm")]
#[path = "cli_wasm/wasmcloud_messaging_kv_example_cli.rs"]
mod wasmcloud_messaging_kv_example_cli;
