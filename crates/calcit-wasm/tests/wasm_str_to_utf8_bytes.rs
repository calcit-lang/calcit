use std::fs;

use calcit_wasm::{WasiWorld, WasmBoundary, WasmCliOptions, WasmTarget, wasm_cli};
use wasmtime::{Engine, Instance, Module, Store};

#[test]
fn wasm_core_encodes_utf8_bytes_and_round_trips_without_wasi_imports() {
  let _guard = calcit_core::program::lock_program_test_state();
  let snapshot = r#"{} (:package |wasm-str-to-buf)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'wasm-str.main/main!) (:mode :native) (:reload-fn 'wasm-str.main/reload!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'wasm-str.main
    %{} 'FileEntry
      :defs $ {}
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'reload! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'check-empty $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export check-empty ()
            let
                buf $ .to-utf8-bytes |
                empty-lit $ &buffer
              and
                = buf empty-lit
                = "|(&buffer)" $ .debug buf
                = "|(&buffer)" $ .debug empty-lit
                = 0 $ .len empty-lit
                = 0 $ .count empty-lit
                = 0 $ count empty-lit
                = 0 $ &buffer:count empty-lit
                = (Result :ok |) (.to-utf8 buf)
                = (Result :ok |) (.to-utf8 empty-lit)
          :examples $ []
          :schema $ quote $ Fn (-> Bool)
        'check-ascii $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export check-ascii ()
            let
                buf $ .to-utf8-bytes |abc
              and (= (&buffer |61 |62 |63) buf)
                = 3 $ .len buf
                = 3 $ .count buf
                = 3 $ count buf
                = 3 $ &buffer:count buf
                = (Result :ok |abc) (.to-utf8 buf)
          :examples $ []
          :schema $ quote $ Fn (-> Bool)
        'check-unicode $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export check-unicode ()
            let
                text "|你好🚀"
                buf $ .to-utf8-bytes text
              and (= (&buffer |e4 |bd |a0 |e5 |a5 |bd |f0 |9f |9a |80) buf)
                = 10 $ .len buf
                = 10 $ .count buf
                = 10 $ count buf
                = 10 $ &buffer:count buf
                = (Result :ok text) (.to-utf8 buf)
          :examples $ []
          :schema $ quote $ Fn (-> Bool)
        'trap-non-string $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export trap-non-string ()
            let
                bad $ .unwrap (&try-parse-json Result |123)
              &buffer:from-utf8 bad
              , true
          :examples $ []
          :schema $ quote $ Fn (-> Bool) (:open :intrinsic)
        'trap-non-buffer-count $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export trap-non-buffer-count ()
            let
                bad $ .unwrap (&try-parse-json Result |123)
              &buffer:count bad
              , true
          :examples $ []
          :schema $ quote $ Fn (-> Bool) (:open :intrinsic)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns wasm-str.main
"#;

  let dir = tempfile::tempdir().expect("create tempdir");
  let snapshot_path = dir.path().join("calcit.cirru");
  let emit_dir = dir.path().join("out");
  fs::write(&snapshot_path, snapshot).expect("write snapshot");
  fs::create_dir_all(&emit_dir).expect("create emit dir");

  let options = WasmCliOptions {
    input: snapshot_path.to_string_lossy().into_owned(),
    emit_path: emit_dir.to_string_lossy().into_owned(),
    output_file: None,
    init_fn: None,
    reload_fn: None,
    entry: None,
    check_only: false,
    boundary: WasmBoundary::Native,
    world: WasiWorld::Command,
    emit_core: false,
  };
  wasm_cli::run(&options, WasmTarget::Core).expect("compile snapshot to core WASM");
  let wasm_bytes = fs::read(emit_dir.join("program.wasm")).expect("read compiled program.wasm");

  let engine = Engine::default();
  let module = Module::from_binary(&engine, &wasm_bytes).expect("load compiled core WASM");
  assert_eq!(
    module.imports().count(),
    0,
    "core WASM .to-utf8-bytes must require zero WASI imports"
  );

  let mut store = Store::new(&engine, ());
  let instance = Instance::new(&mut store, &module, &[]).expect("instantiate core WASM");
  for name in ["check-empty", "check-ascii", "check-unicode"] {
    let func = instance
      .get_typed_func::<(), f64>(&mut store, name)
      .unwrap_or_else(|e| panic!("missing export {name}: {e}"));
    let result = func.call(&mut store, ()).unwrap_or_else(|e| panic!("call {name}: {e}"));
    assert_eq!(result, 1.0, "{name} should return true (1.0)");
  }

  let trap_fn = instance
    .get_typed_func::<(), f64>(&mut store, "trap-non-string")
    .expect("missing trap-non-string export");
  trap_fn
    .call(&mut store, ())
    .expect_err("dynamic non-String passed to &buffer:from-utf8 must trap");

  let trap_count_fn = instance
    .get_typed_func::<(), f64>(&mut store, "trap-non-buffer-count")
    .expect("missing trap-non-buffer-count export");
  trap_count_fn
    .call(&mut store, ())
    .expect_err("dynamic non-Buffer passed to &buffer:count must trap");
}

#[test]
fn wasm_component_exports_named_wit_interface_symbols_without_conflict() {
  let _guard = calcit_core::program::lock_program_test_state();
  let snapshot = r#"{} (:package |wasm-named-iface)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'named-iface.main/main!) (:mode :native) (:reload-fn 'named-iface.main/reload!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'named-iface.main
    %{} 'FileEntry
      :defs $ {}
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'reload! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'handle-messaging $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export handle-messaging (payload)
            str |msg: payload
          :examples $ []
          :ffi $ {}
            :wasm $ {}
              :interface |demo:messaging/handler@0.1.0
              :symbol |handle
          :schema $ quote $ Fn String (-> String)
        'handle-admin $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export handle-admin (payload)
            str |admin: payload
          :examples $ []
          :ffi $ {}
            :wasm $ {}
              :interface |demo:admin/handler@0.1.0
              :symbol |handle
          :schema $ quote $ Fn String (-> String)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns named-iface.main
"#;

  let dir = tempfile::tempdir().expect("create tempdir");
  let snapshot_path = dir.path().join("calcit.cirru");
  let emit_dir = dir.path().join("out");
  fs::write(&snapshot_path, snapshot).expect("write snapshot");
  fs::create_dir_all(&emit_dir).expect("create emit dir");

  // 1. Verify Interface IR exports `:module` and `:symbol` accurately.
  let parsed = cirru_edn::parse(snapshot).expect("parse snapshot edn");
  let loaded = calcit_core::snapshot::load_snapshot_data(&parsed, "calcit.cirru").expect("load snapshot");
  let ir = calcit_core::wasm::ffi_interface_ir::export_component_snapshot(&loaded, None).expect("export component IR");
  assert_eq!(ir.summary.diagnostics, 0, "unexpected diagnostics: {:?}", ir.diagnostics);
  assert_eq!(ir.summary.supported, 2);
  let modules_and_symbols: Vec<(Option<&str>, &str)> = ir
    .interface
    .definitions
    .iter()
    .map(|def| (def.module.as_deref(), def.symbol.as_str()))
    .collect();
  assert!(
    modules_and_symbols.contains(&(Some("demo:messaging/handler@0.1.0"), "handle")),
    "missing messaging interface export in IR: {modules_and_symbols:?}"
  );
  assert!(
    modules_and_symbols.contains(&(Some("demo:admin/handler@0.1.0"), "handle")),
    "missing admin interface export in IR: {modules_and_symbols:?}"
  );

  // 2. Compile Component-boundary core module and verify Canonical ABI export names.
  let options = WasmCliOptions {
    input: snapshot_path.to_string_lossy().into_owned(),
    emit_path: emit_dir.to_string_lossy().into_owned(),
    output_file: None,
    init_fn: None,
    reload_fn: None,
    entry: None,
    check_only: false,
    boundary: WasmBoundary::Component,
    world: WasiWorld::Command,
    emit_core: false,
  };
  wasm_cli::run(&options, WasmTarget::Core).expect("compile named-interface component core module");
  let wasm_bytes = fs::read(emit_dir.join("program.wasm")).expect("read compiled program.wasm");

  let engine = Engine::default();
  let module = Module::from_binary(&engine, &wasm_bytes).expect("load compiled core WASM");
  let export_names: std::collections::HashSet<&str> = module.exports().map(|exp| exp.name()).collect();
  for expected in [
    "demo:messaging/handler@0.1.0#handle",
    "cabi_post_demo:messaging/handler@0.1.0#handle",
    "demo:admin/handler@0.1.0#handle",
    "cabi_post_demo:admin/handler@0.1.0#handle",
    "cabi_realloc",
  ] {
    assert!(
      export_names.contains(expected),
      "missing expected Canonical ABI export `{expected}` in {export_names:?}"
    );
  }
}
