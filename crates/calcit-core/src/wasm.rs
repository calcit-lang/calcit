#[cfg(not(target_arch = "wasm32"))]
pub mod ffi_abi;
#[cfg(not(target_arch = "wasm32"))]
pub mod ffi_async;
pub mod ffi_interface_ir;
pub mod host_bridge;
