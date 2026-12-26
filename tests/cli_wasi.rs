#[cfg(feature = "wasm")]
#[path = "cli_wasi/perceus_wasi_component_cli.rs"]
mod perceus_wasi_component_cli;
#[cfg(feature = "wasm")]
#[path = "cli_wasi/wasi_command_component_cli.rs"]
mod wasi_command_component_cli;
#[cfg(feature = "wasm")]
#[path = "cli_wasi/wasi_compose_sha256_and_watch_cli.rs"]
mod wasi_compose_sha256_and_watch_cli;
#[cfg(feature = "wasm")]
#[path = "cli_wasi/wasi_http_bff_cli.rs"]
mod wasi_http_bff_cli;
#[path = "cli_wasi/wasi_http_compose_cli.rs"]
mod wasi_http_compose_cli;
#[path = "cli_wasi/wasi_http_db_cli.rs"]
mod wasi_http_db_cli;
#[path = "cli_wasi/wasi_http_db_example_cli.rs"]
mod wasi_http_db_example_cli;
#[cfg(feature = "wasm")]
#[path = "cli_wasi/wasi_http_fullstack_cli.rs"]
mod wasi_http_fullstack_cli;
#[path = "cli_wasi/wasi_http_proxy_cli.rs"]
mod wasi_http_proxy_cli;
#[path = "cli_wasi/wasi_http_ssr_cli.rs"]
mod wasi_http_ssr_cli;
#[path = "cli_wasi/wasi_http_stream_cli.rs"]
mod wasi_http_stream_cli;
#[path = "cli_wasi/wasi_http_web_api_cli.rs"]
mod wasi_http_web_api_cli;
#[cfg(feature = "wasm")]
#[path = "cli_wasi/wasi_microservice_result_cli.rs"]
mod wasi_microservice_result_cli;
#[path = "cli_wasi/wasi_polyglot_component_cli.rs"]
mod wasi_polyglot_component_cli;
