use wasm_encoder::Section;

pub(crate) const MODULE: &str = "calcit:realtime@0.1.0";

pub(crate) const REQUIRED_EXPORTS: [&str; 5] = ["export-snapshot", "init-state", "on-connect", "on-disconnect", "on-message"];

/// Scope `defwasm-export` and `defwasm-import` scanning in `--world realtime` to the entry package.
pub(crate) fn same_package(ns: &str, init_ns: &str) -> bool {
  ns.split('.').next() == init_ns.split('.').next()
}

/// Package a Canonical ABI core module targeting `calcit:realtime@0.1.0` as a validated WASM Component.
pub(crate) fn package_realtime_component(mut core: Vec<u8>) -> Result<Vec<u8>, String> {
  wasm_encoder::CustomSection {
    name: "component-type".into(),
    data: include_bytes!("realtime-server.section").as_slice().into(),
  }
  .append_to(&mut core);
  let err = |e| format!("E_WASI_REALTIME_PACKAGE: core module does not implement the {MODULE} realtime world Canonical ABI: {e:#}");
  wit_component::ComponentEncoder::default()
    .module(&core)
    .map_err(err)?
    .validate(true)
    .encode()
    .map_err(err)
}
