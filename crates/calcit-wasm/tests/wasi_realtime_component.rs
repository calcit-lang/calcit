use std::fs;
use std::sync::{Arc, Once};

use calcit_core::builtins::{self, RegisteredProcDescriptor};
use calcit_core::calcit::{Calcit, CalcitErr, CalcitTypeAnnotation, DYNAMIC_TYPE, ProcTypeSignature};
use calcit_core::call_stack::CallStackList;
use calcit_core::program::lock_program_test_state;
use calcit_wasm::{WasiWorld, WasmBoundary, WasmCliOptions, WasmTarget, wasm_cli};

static INIT_LOG_PROCS: Once = Once::new();

fn noop_log(_xs: Vec<Calcit>, _call_stack: &CallStackList) -> Result<Calcit, CalcitErr> {
  Ok(Calcit::Unit)
}

fn run_isolated_wasi(options: &WasmCliOptions) -> Result<(), String> {
  let _guard = lock_program_test_state();
  INIT_LOG_PROCS.call_once(|| {
    let log_signature = ProcTypeSignature {
      arg_types: vec![Arc::new(CalcitTypeAnnotation::Variadic(DYNAMIC_TYPE.clone()))],
      return_type: Arc::new(CalcitTypeAnnotation::Unit),
    };
    for name in ["echo", "println", "eprintln"] {
      builtins::register_import_proc_with_descriptor(
        name,
        noop_log,
        RegisteredProcDescriptor {
          type_signature: Some(log_signature.clone()),
          ..Default::default()
        },
      );
    }
  });
  wasm_cli::run(options, WasmTarget::Wasi)
}

fn realtime_snapshot(case: &str, init_state_body: &str, with_import: bool, extra_export: bool) -> String {
  let ns_types = format!("realtime-test-{case}.types");
  let ns_main = format!("realtime-test-{case}.main");
  let import_block = if with_import {
    r#"
        'host-ping $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-import host-ping () |example:host/ping@0.1.0 |ping
          :examples $ []
          :schema $ quote $ Fn (-> Unit)"#
  } else {
    ""
  };
  let extra_export_block = if extra_export {
    r#"
        'extra-export $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export extra-export () |extra
          :examples $ []
          :schema $ quote $ Fn (-> String)"#
  } else {
    ""
  };
  format!(
    r#"{{}} (:package |wasi-realtime-test-{case})
  :entries $ {{}} $ :default
    {{}} (:description |) (:init-fn '{ns_main}/main!) (:mode :native) (:reload-fn '{ns_main}/reload!) (:target :wasm)
      :feature-policy $ {{}}
      :modules $ []
      :type-slots $ {{}}
  :files $ {{}}
    '{ns_types} $ %{{}} 'FileEntry
      :defs $ {{}}
        'OutboundFrame $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defstruct OutboundFrame (:sid UInt32) (:payload String)
          :examples $ []
          :schema $ quote StructDef
        'StepResult $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defstruct StepResult
            :frames $ List {ns_types}/OutboundFrame
            :dirty Bool
            :reel-length UInt32
          :examples $ []
          :schema $ quote StructDef
        'EngineError $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defenum EngineError (:invalid-wire String) (:invalid-snapshot String) (:unknown-op String)
          :examples $ []
          :schema $ quote EnumDef
      :ns $ %{{}} 'NsEntry (:doc |)
        :code $ quote $ ns {ns_types}
    '{ns_main} $ %{{}} 'FileEntry
      :defs $ {{}}
        '*counter $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defref *counter 0
          :examples $ []
          :schema $ quote $ Ref Number
        'main! $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'reload! $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'to-u32 $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defn to-u32 (n)
            match (number->uint32 n)
              (:ok v) v
              (:err _) $ .unwrap $ number->uint32 0
          :examples $ []
          :schema $ quote $ Fn Number (-> UInt32)
        'init-state $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export init-state (snapshot-edn)
            {init_state_body}
          :examples $ []
          :schema $ quote $ Fn String
            -> $ Result Unit types/EngineError
            :features :state
        'on-connect $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export on-connect (sid now-ms)
            let ((next-count (&+ @*counter 1)))
              reset! *counter next-count
              Result :ok $ types/StepResult
                , :frames
                  [] $ types/OutboundFrame :sid sid :payload (str |connected- sid |- next-count)
                , :dirty false :reel-length (to-u32 next-count)
          :examples $ []
          :schema $ quote $ Fn UInt32 UInt64
            -> $ Result types/StepResult types/EngineError
            :features :state
        'on-message $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export on-message (sid payload op-id now-ms)
            let ((next-count (&+ @*counter 1)))
              reset! *counter next-count
              Result :ok $ types/StepResult
                , :frames
                  [] $ types/OutboundFrame :sid sid :payload (str payload |: op-id |: now-ms)
                , :dirty true :reel-length (to-u32 next-count)
          :examples $ []
          :schema $ quote $ Fn UInt32 String String UInt64
            -> $ Result types/StepResult types/EngineError
            :features :state
        'on-disconnect $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export on-disconnect (sid now-ms)
            Result :ok $ types/StepResult
              , :frames ([]) :dirty false :reel-length (to-u32 @*counter)
          :examples $ []
          :schema $ quote $ Fn UInt32 UInt64
            -> $ Result types/StepResult types/EngineError
            :features :state
        'export-snapshot $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export export-snapshot () $ str |count= @*counter
          :examples $ []
          :schema $ quote $ Fn (-> String) (:features :state)
{import_block}{extra_export_block}
      :ns $ %{{}} 'NsEntry (:doc |)
        :code $ quote $ ns {ns_main} $ :require ({ns_types} :as types)
"#
  )
}

#[test]
fn wasi_realtime_world_packages_valid_component_and_executes_roundtrip() {
  let snapshot = realtime_snapshot(
    "roundtrip",
    r#"if (= snapshot-edn |bad)
              Result :err $ types/EngineError :invalid-snapshot |bad-snapshot
              do
                reset! *counter 10
                Result :ok &unit"#,
    false,
    false,
  );
  let dir = tempfile::tempdir().expect("create tempdir");
  let snapshot_path = dir.path().join("calcit.cirru");
  let emit_dir = dir.path().join("out");
  fs::write(&snapshot_path, &snapshot).expect("write snapshot");
  fs::create_dir_all(&emit_dir).expect("create emit dir");

  // Validate check-only mode first without writing program.wasm.
  let check_options = WasmCliOptions {
    input: snapshot_path.to_string_lossy().into_owned(),
    emit_path: emit_dir.to_string_lossy().into_owned(),
    init_fn: None,
    reload_fn: None,
    entry: None,
    check_only: true,
    boundary: WasmBoundary::Component,
    world: WasiWorld::Realtime,
    emit_core: false,
  };
  run_isolated_wasi(&check_options).expect("--check-only succeeds for --world realtime");
  assert!(!emit_dir.join("program.wasm").exists(), "--check-only must not write program.wasm");

  // Compile full WASM component.
  let options = WasmCliOptions {
    check_only: false,
    ..check_options
  };
  run_isolated_wasi(&options).expect("compile snapshot to WASI realtime component");
  let component_bytes = fs::read(emit_dir.join("program.wasm")).expect("read compiled program.wasm");

  // Validate Component binary structure with wasmparser.
  let mut validator = wasmparser::Validator::new_with_features(wasmparser::WasmFeatures::all());
  validator
    .validate_all(&component_bytes)
    .expect("packaged --world realtime component must validate");

  // Verify decoded WIT shape matches the documented top-level world exports.
  match wit_component::decode(&component_bytes).expect("decode component WIT") {
    wit_component::DecodedWasm::Component(resolve, world_id) => {
      let world = &resolve.worlds[world_id];
      let mut import_names: Vec<String> = world.imports.keys().map(|key| resolve.name_world_key(key)).collect();
      import_names.sort_unstable();
      assert_eq!(
        import_names,
        vec!["engine-error", "outbound-frame", "step-result"],
        "realtime component must only declare boundary types, with no host function/interface imports"
      );
      let mut export_names: Vec<String> = world.exports.keys().map(|key| resolve.name_world_key(key)).collect();
      export_names.sort_unstable();
      assert_eq!(
        export_names,
        vec!["export-snapshot", "init-state", "on-connect", "on-disconnect", "on-message"]
      );
    }
    wit_component::DecodedWasm::WitPackage(_, _) => panic!("expected DecodedWasm::Component, got WitPackage"),
  }

  // Execute via Wasmtime Component runtime against dynamic typed Component ABI.
  let mut config = wasmtime::Config::new();
  config.wasm_component_model(true);
  let engine = wasmtime::Engine::new(&config).expect("wasmtime engine");
  let component = wasmtime::component::Component::from_binary(&engine, &component_bytes).expect("parse wasmtime component");
  let linker = wasmtime::component::Linker::new(&engine);
  let mut store = wasmtime::Store::new(&engine, ());
  let instance = linker.instantiate(&mut store, &component).expect("instantiate component");

  let init_func = instance.get_func(&mut store, "init-state").expect("init-state func");
  use wasmtime::component::Val;
  let mut err_results = [Val::Bool(false)];
  init_func
    .call(&mut store, &[Val::String("bad".into())], &mut err_results)
    .expect("call init-state bad");
  assert!(
    matches!(&err_results[0], Val::Result(Err(Some(_)))),
    "expected invalid-snapshot variant error, got {:?}",
    err_results[0]
  );

  let mut results = [Val::Bool(false)];
  init_func
    .call(&mut store, &[Val::String("ok".into())], &mut results)
    .expect("call init-state");
  assert!(
    matches!(&results[0], Val::Result(Ok(_))),
    "unexpected init-state result: {:?}",
    results[0]
  );

  let on_connect = instance.get_func(&mut store, "on-connect").expect("on-connect func");
  let mut connect_out = [Val::Bool(false)];
  on_connect
    .call(&mut store, &[Val::U32(7), Val::U64(1000)], &mut connect_out)
    .expect("call on-connect");
  let Val::Result(Ok(Some(boxed_step))) = &connect_out[0] else {
    panic!("expected ok StepResult from on-connect, got {:?}", connect_out[0]);
  };
  let Val::Record(fields) = boxed_step.as_ref() else {
    panic!("expected StepResult record");
  };
  assert_eq!(fields[0].0, "frames");
  assert_eq!(fields[1].0, "dirty");
  assert_eq!(fields[2].0, "reel-length");
  assert_eq!(fields[1].1, Val::Bool(false));
  assert_eq!(fields[2].1, Val::U32(11));

  let on_message = instance.get_func(&mut store, "on-message").expect("on-message func");
  let mut msg_out = [Val::Bool(false)];
  on_message
    .call(
      &mut store,
      &[Val::U32(7), Val::String("hello".into()), Val::String("op-1".into()), Val::U64(2000)],
      &mut msg_out,
    )
    .expect("call on-message");
  let Val::Result(Ok(Some(boxed_msg_step))) = &msg_out[0] else {
    panic!("expected ok StepResult from on-message, got {:?}", msg_out[0]);
  };
  let Val::Record(msg_fields) = boxed_msg_step.as_ref() else {
    panic!("expected StepResult record");
  };
  assert_eq!(msg_fields[1].1, Val::Bool(true));
  assert_eq!(msg_fields[2].1, Val::U32(12));

  let export_snapshot = instance
    .get_typed_func::<(), (String,)>(&mut store, "export-snapshot")
    .expect("export-snapshot export signature");
  let (exported_text,) = export_snapshot.call(&mut store, ()).expect("call export-snapshot");
  assert_eq!(exported_text, "count=12");
}

#[test]
fn wasi_realtime_world_rejects_invalid_boundary_imports_extra_exports_and_io() {
  let dir = tempfile::tempdir().expect("create tempdir");

  let check_err = |filename: &str, content: &str, boundary: WasmBoundary, emit_core: bool| -> Result<(), String> {
    let path = dir.path().join(filename);
    fs::write(&path, content).expect("write snapshot");
    run_isolated_wasi(&WasmCliOptions {
      input: path.to_string_lossy().into_owned(),
      emit_path: dir.path().join(format!("out-{filename}")).to_string_lossy().into_owned(),
      init_fn: None,
      reload_fn: None,
      entry: None,
      check_only: !emit_core,
      boundary,
      world: WasiWorld::Realtime,
      emit_core,
    })
  };

  // 1. Native boundary rejected
  let valid = realtime_snapshot("native", "Result :ok &unit", false, false);
  let err_native = check_err("valid.cirru", &valid, WasmBoundary::Native, false).unwrap_err();
  assert!(err_native.contains("E_WASI_WORLD"), "unexpected error: {err_native}");

  // 2. Custom import rejected without --emit-core, accepted with --emit-core
  let with_import = realtime_snapshot("import", "Result :ok &unit", true, false);
  let err_import = check_err("import.cirru", &with_import, WasmBoundary::Component, false).unwrap_err();
  assert!(err_import.contains("E_WASI_REALTIME_IMPORT"), "unexpected error: {err_import}");

  check_err("import.cirru", &with_import, WasmBoundary::Component, true)
    .expect("--emit-core allows custom imports in --world realtime");
  let core_bytes = fs::read(dir.path().join("out-import.cirru").join("program.wasm")).expect("read core module");
  let mut core_validator = wasmparser::Validator::new_with_features(wasmparser::WasmFeatures::all());
  core_validator.validate_all(&core_bytes).expect("emit-core module must validate");
  assert!(
    !wasmparser::Parser::is_component(&core_bytes),
    "--emit-core must output a raw core module"
  );

  // 3. Extra export rejected without --emit-core
  let extra = realtime_snapshot("extra", "Result :ok &unit", false, true);
  let err_extra = check_err("extra.cirru", &extra, WasmBoundary::Component, false).unwrap_err();
  assert!(err_extra.contains("E_WASI_REALTIME_EXPORT"), "unexpected error: {err_extra}");

  // 4. Reachable println rejected with E_WASI_REALTIME_CAPABILITY
  let with_print = realtime_snapshot("print", "do (println |nope) (Result :ok &unit)", false, false);
  let err_print = check_err("print.cirru", &with_print, WasmBoundary::Component, false).unwrap_err();
  assert!(err_print.contains("E_WASI_REALTIME_CAPABILITY"), "unexpected error: {err_print}");

  // 5. Missing required export rejected with E_WASI_REALTIME_EXPORT
  let missing_export =
    realtime_snapshot("missing", "Result :ok &unit", false, false).replace("defwasm-export export-snapshot", "defn export-snapshot");
  let err_missing = check_err("missing.cirru", &missing_export, WasmBoundary::Component, false).unwrap_err();
  assert!(err_missing.contains("E_WASI_REALTIME_EXPORT"), "unexpected error: {err_missing}");
  assert!(err_missing.contains("export-snapshot"), "unexpected error: {err_missing}");

  // 6. Reordered StepResult fields rejected with E_WASI_REALTIME_SIGNATURE
  let bad_order = realtime_snapshot("order", "Result :ok &unit", false, false).replace(
    r#"        'StepResult $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct StepResult
            :frames $ List realtime-test-order.types/OutboundFrame
            :dirty Bool
            :reel-length UInt32"#,
    r#"        'StepResult $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct StepResult
            :dirty Bool
            :frames $ List realtime-test-order.types/OutboundFrame
            :reel-length UInt32"#,
  );
  let err_order = check_err("order.cirru", &bad_order, WasmBoundary::Component, false).unwrap_err();
  assert!(err_order.contains("E_WASI_REALTIME_SIGNATURE"), "unexpected error: {err_order}");

  // 7. Foreign module namespaces with defwasm-export / defwasm-import must be ignored in --world realtime
  let foreign_probe = r#"
    'dep-lib.wasm-probe $ %{} 'FileEntry
      :defs $ {}
        'probe-import $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-import probe-import (x) |custom |probe
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'probe-all-count $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export probe-all-count () 42
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns dep-lib.wasm-probe
"#;
  let with_foreign_module = realtime_snapshot("foreign", "Result :ok &unit", false, false).replace(
    "\n    'realtime-test-foreign.types",
    &format!("{foreign_probe}    'realtime-test-foreign.types"),
  );
  check_err("foreign.cirru", &with_foreign_module, WasmBoundary::Component, false)
    .expect("unrelated dependency defwasm-export/defwasm-import must not reject --world realtime");
}
