//! End-to-end integration tests for WASI Component composition (`compose_wasi_components`),
//! custom `defwasm-import` in `WasiWorld::Command`, and `.calcit/modules/*/deps.cirru`
//! `:wasi-components` auto-discovery.

use std::collections::BTreeMap;
use std::fs;
use std::sync::{Arc, Mutex};

use calcit_wasm::{WasiWorld, WasmBoundary, WasmCliOptions, WasmTarget, compose_wasi_components, wasm_cli};
use wasm_encoder::{
  CodeSection, ExportKind, ExportSection, Function, FunctionSection, Instruction, Module, Section, TypeSection, ValType,
};
use wasmtime::component::{Component, Linker, Val};
use wasmtime::{Config, Engine, Store};

/// Build a tiny valid WASI Component exporting `acme:math/ops@0.1.0` with
/// `add: func(a: f64, b: f64) -> f64` (using either `f64.add` or `f64.mul`).
fn build_math_provider_component(multiply: bool) -> Vec<u8> {
  let mut core = Module::new();

  let mut types = TypeSection::new();
  types.ty().function([ValType::F64, ValType::F64], [ValType::F64]);
  core.section(&types);

  let mut funcs = FunctionSection::new();
  funcs.function(0);
  core.section(&funcs);

  let mut exports = ExportSection::new();
  exports.export("acme:math/ops@0.1.0#add", ExportKind::Func, 0);
  core.section(&exports);

  let mut code = CodeSection::new();
  let mut f = Function::new([]);
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::LocalGet(1));
  if multiply {
    f.instruction(&Instruction::F64Mul);
  } else {
    f.instruction(&Instruction::F64Add);
  }
  f.instruction(&Instruction::End);
  code.function(&f);
  core.section(&code);

  let mut core_bytes = core.finish();

  let wit_src = r#"
package acme:math@0.1.0;

interface ops {
  add: func(a: f64, b: f64) -> f64;
}

world provider {
  export ops;
}
"#;
  let mut resolve = wit_parser::Resolve::default();
  let pkg = resolve.push_str("math.wit", wit_src).expect("parse provider WIT");
  let world = resolve.select_world(&[pkg], Some("provider")).expect("select provider world");
  let metadata =
    wit_component::metadata::encode(&resolve, world, wit_component::StringEncoding::UTF8, None).expect("encode provider WIT metadata");
  wasm_encoder::CustomSection {
    name: "component-type".into(),
    data: metadata.into(),
  }
  .append_to(&mut core_bytes);

  wit_component::ComponentEncoder::default()
    .module(&core_bytes)
    .expect("load provider core module")
    .validate(true)
    .encode()
    .expect("encode provider component")
}

/// Inspect outer component import names from a binary Component.
fn component_outer_imports(bytes: &[u8]) -> Vec<String> {
  let mut imports = Vec::new();
  let mut depth: usize = 0;
  for payload in wasmparser::Parser::new(0).parse_all(bytes) {
    let payload = payload.expect("parse component payload");
    if let wasmparser::Payload::End(_) = &payload {
      depth = depth.saturating_sub(1);
      continue;
    }
    let enters_nested = matches!(
      payload,
      wasmparser::Payload::ModuleSection { .. } | wasmparser::Payload::ComponentSection { .. }
    );
    if depth == 0
      && let wasmparser::Payload::ComponentImportSection(reader) = payload
    {
      for imp in reader {
        let imp = imp.expect("decode component import");
        imports.push(imp.name.name.to_owned());
      }
    }
    if enters_nested {
      depth += 1;
    }
  }
  imports
}

/// Run a composed WASI 0.3.1 command Component whose only outer import is
/// `acme:sink/out@0.1.0#report(f64)` and return all reported f64 values.
fn run_composed_command_in_wasmtime(component_bytes: &[u8]) -> Vec<f64> {
  let mut config = Config::new();
  config.wasm_component_model(true);
  let engine = Engine::new(&config).expect("wasmtime engine");
  let component = Component::from_binary(&engine, component_bytes).expect("parse composed component");

  let recorded: Arc<Mutex<Vec<f64>>> = Arc::new(Mutex::new(Vec::new()));
  let recorded_ref = Arc::clone(&recorded);

  let mut linker = Linker::new(&engine);
  {
    let mut inst = linker.instance("acme:sink/out@0.1.0").expect("define sink instance");
    inst
      .func_new("report", move |_ctx, _ty, params, _results| {
        let Val::Float64(v) = params[0] else {
          panic!("expected Float64 param, got {:?}", params[0]);
        };
        recorded_ref.lock().expect("lock recorded").push(v);
        Ok(())
      })
      .expect("bind sink report");
  }

  let mut store = Store::new(&engine, ());
  let instance = linker
    .instantiate(&mut store, &component)
    .expect("instantiate composed command component");

  let run_iface_idx = instance
    .get_export_index(&mut store, None, "wasi:cli/run@0.3.1")
    .expect("wasi:cli/run@0.3.1 export");
  let run_fn_idx = instance
    .get_export_index(&mut store, Some(&run_iface_idx), "run")
    .expect("wasi:cli/run@0.3.1#run func");
  let run_func = instance.get_func(&mut store, run_fn_idx).expect("wasi:cli/run@0.3.1#run callable");

  let mut results = [Val::Result(Ok(None))];
  run_func
    .call(&mut store, &[], &mut results)
    .expect("execute wasi:cli/run@0.3.1#run");
  assert!(
    matches!(&results[0], Val::Result(Ok(None))),
    "expected Ok(()) from wasi:cli/run@0.3.1#run, got {:?}",
    results[0]
  );

  recorded.lock().expect("lock recorded").clone()
}

#[test]
fn composes_command_component_with_custom_defwasm_import_and_executes_in_wasmtime() {
  let _guard = calcit_core::program::lock_program_test_state();
  let tmp = tempfile::tempdir().expect("tempdir");

  let provider_bytes = build_math_provider_component(false);
  let provider_path = tmp.path().join("math-provider.wasm");
  fs::write(&provider_path, &provider_bytes).expect("write provider.wasm");

  let snapshot_path = tmp.path().join("calcit.cirru");
  let emit_dir = tmp.path().join("out");
  fs::create_dir_all(&emit_dir).expect("create emit dir");

  let snapshot = r#"{} (:package |app)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'app.main
    %{} 'FileEntry
      :defs $ {}
        'host-add $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-import host-add (a b) |acme:math/ops@0.1.0 |add
          :examples $ []
          :schema $ quote $ Fn Number Number (-> Number)
        'sink-report $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-import sink-report (v) |acme:sink/out@0.1.0 |report
          :examples $ []
          :schema $ quote $ Fn Number (-> Unit)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                sum $ host-add 19 23
              sink-report sum
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.main
"#;
  fs::write(&snapshot_path, snapshot).expect("write calcit.cirru");

  // 1. Build uncomposed WasiWorld::Command component first and verify both imports are present.
  let uncomposed_options = WasmCliOptions {
    input: snapshot_path.to_string_lossy().into_owned(),
    emit_path: emit_dir.to_string_lossy().into_owned(),
    output_file: None,
    init_fn: None,
    reload_fn: None,
    entry: None,
    check_only: false,
    boundary: WasmBoundary::Component,
    world: WasiWorld::Command,
    wasi_version: None,
    emit_core: false,
    compose: BTreeMap::new(),
  };
  wasm_cli::run(&uncomposed_options, WasmTarget::Wasi).expect("compile uncomposed command component");
  let guest_bytes = fs::read(emit_dir.join("program.wasm")).expect("read uncomposed program.wasm");
  let guest_imports = component_outer_imports(&guest_bytes);
  assert!(
    guest_imports.iter().any(|i| i == "acme:math/ops@0.1.0"),
    "uncomposed command component must import acme:math/ops@0.1.0, got {guest_imports:?}"
  );
  assert!(
    guest_imports.iter().any(|i| i == "acme:sink/out@0.1.0"),
    "uncomposed command component must import acme:sink/out@0.1.0, got {guest_imports:?}"
  );

  // 2. Compose via `compose_wasi_components` directly and execute in Wasmtime.
  let mut providers = BTreeMap::new();
  providers.insert("acme:math/ops@0.1.0".to_owned(), provider_path);
  let composed_bytes = compose_wasi_components(guest_bytes, &providers).expect("compose command component");
  let composed_imports = component_outer_imports(&composed_bytes);
  assert!(
    !composed_imports.iter().any(|i| i == "acme:math/ops@0.1.0"),
    "composed component must satisfy acme:math/ops@0.1.0 internally, got {composed_imports:?}"
  );
  assert!(
    composed_imports.iter().any(|i| i == "acme:sink/out@0.1.0"),
    "unmatched import acme:sink/out@0.1.0 must remain an outer import, got {composed_imports:?}"
  );

  let reported = run_composed_command_in_wasmtime(&composed_bytes);
  assert_eq!(reported, vec![42.0]);

  // 3. Verify `wasm_cli::run` with explicit `options.compose` also composes end-to-end.
  let composed_out = tmp.path().join("composed.wasm");
  let cli_compose_options = WasmCliOptions {
    output_file: Some(composed_out.to_string_lossy().into_owned()),
    compose: providers,
    ..uncomposed_options
  };
  wasm_cli::run(&cli_compose_options, WasmTarget::Wasi).expect("compile + compose via wasm_cli::run");
  let cli_composed_bytes = fs::read(&composed_out).expect("read cli composed.wasm");
  assert_eq!(run_composed_command_in_wasmtime(&cli_composed_bytes), vec![42.0]);
}

#[test]
fn auto_discovers_wasi_components_from_module_deps_and_allows_cli_override() {
  let _guard = calcit_core::program::lock_program_test_state();
  let tmp = tempfile::tempdir().expect("tempdir");

  // Create a loaded module under `.calcit/modules/math-plugin/` with `deps.cirru` `:wasi-components`.
  let mod_dir = tmp.path().join(".calcit/modules/math-plugin");
  let dist_dir = mod_dir.join("dist");
  fs::create_dir_all(&dist_dir).expect("create module dist dir");

  let add_provider_bytes = build_math_provider_component(false);
  fs::write(dist_dir.join("math-add.wasm"), &add_provider_bytes).expect("write math-add.wasm");

  fs::write(
    mod_dir.join("deps.cirru"),
    r#"{}
  :version |0.1.0
  :wasi-components $ {}
    |acme:math/ops@0.1.0 $ {}
      :component |dist/math-add.wasm
"#,
  )
  .expect("write module deps.cirru");

  fs::write(
    mod_dir.join("calcit.cirru"),
    r#"{} (:package |math-plugin)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'math-plugin.core/host-add) (:mode :native) (:reload-fn 'math-plugin.core/host-add)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'math-plugin.core
    %{} 'FileEntry
      :defs $ {}
        'host-add $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-import host-add (a b) |acme:math/ops@0.1.0 |add
          :examples $ []
          :schema $ quote $ Fn Number Number (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns math-plugin.core
"#,
  )
  .expect("write module calcit.cirru");

  let app_snapshot = tmp.path().join("calcit.cirru");
  fs::write(
    &app_snapshot,
    r#"{} (:package |app)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/main!)
      :feature-policy $ {}
      :modules $ [] |math-plugin/
      :type-slots $ {}
  :files $ {} $ 'app.main
    %{} 'FileEntry
      :defs $ {}
        'sink-report $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-import sink-report (v) |acme:sink/out@0.1.0 |report
          :examples $ []
          :schema $ quote $ Fn Number (-> Unit)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            sink-report (host-add 19 23)
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.main
          :require
            math-plugin.core :refer $ host-add
"#,
  )
  .expect("write app calcit.cirru");

  // 1. Auto-discovery from `.calcit/modules/math-plugin/deps.cirru` without explicit `--compose`.
  let auto_out = tmp.path().join("auto-composed.wasm");
  let auto_options = WasmCliOptions {
    input: app_snapshot.to_string_lossy().into_owned(),
    emit_path: tmp.path().join("out").to_string_lossy().into_owned(),
    output_file: Some(auto_out.to_string_lossy().into_owned()),
    init_fn: None,
    reload_fn: None,
    entry: None,
    check_only: false,
    boundary: WasmBoundary::Component,
    world: WasiWorld::Command,
    wasi_version: None,
    emit_core: false,
    compose: BTreeMap::new(),
  };
  wasm_cli::run(&auto_options, WasmTarget::Wasi).expect("auto-discover and compose");
  let auto_bytes = fs::read(&auto_out).expect("read auto-composed.wasm");
  assert_eq!(run_composed_command_in_wasmtime(&auto_bytes), vec![42.0]);

  // 2. Explicit `--compose` overrides module `:wasi-components` with a multiply provider (19 * 23 = 437).
  let mul_provider_path = tmp.path().join("math-mul.wasm");
  fs::write(&mul_provider_path, build_math_provider_component(true)).expect("write math-mul.wasm");
  let override_out = tmp.path().join("override-composed.wasm");
  let mut override_compose = BTreeMap::new();
  override_compose.insert("acme:math/ops@0.1.0".to_owned(), mul_provider_path);
  let override_options = WasmCliOptions {
    output_file: Some(override_out.to_string_lossy().into_owned()),
    compose: override_compose,
    ..auto_options
  };
  wasm_cli::run(&override_options, WasmTarget::Wasi).expect("explicit --compose override");
  let override_bytes = fs::read(&override_out).expect("read override-composed.wasm");
  assert_eq!(run_composed_command_in_wasmtime(&override_bytes), vec![437.0]);
}

#[test]
fn enforces_sha256_integrity_verification_on_wasi_components_in_deps_cirru() {
  let _guard = calcit_core::program::lock_program_test_state();
  let tmp = tempfile::tempdir().expect("tempdir");

  let dist_dir = tmp.path().join("dist");
  fs::create_dir_all(&dist_dir).expect("create dist dir");
  let add_provider_bytes = build_math_provider_component(false);
  let actual_sha = calcit_wasm::sha256_hex(&add_provider_bytes);
  fs::write(dist_dir.join("math-add.wasm"), &add_provider_bytes).expect("write math-add.wasm");

  let app_snapshot = tmp.path().join("calcit.cirru");
  fs::write(
    &app_snapshot,
    r#"{} (:package |app)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'app.main
    %{} 'FileEntry
      :defs $ {}
        'host-add $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-import host-add (a b) |acme:math/ops@0.1.0 |add
          :examples $ []
          :schema $ quote $ Fn Number Number (-> Number)
        'sink-report $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-import sink-report (v) |acme:sink/out@0.1.0 |report
          :examples $ []
          :schema $ quote $ Fn Number (-> Unit)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            sink-report (host-add 19 23)
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.main
"#,
  )
  .expect("write app calcit.cirru");

  let out_file = tmp.path().join("verified.wasm");
  let base_options = WasmCliOptions {
    input: app_snapshot.to_string_lossy().into_owned(),
    emit_path: tmp.path().join("out").to_string_lossy().into_owned(),
    output_file: Some(out_file.to_string_lossy().into_owned()),
    init_fn: None,
    reload_fn: None,
    entry: None,
    check_only: false,
    boundary: WasmBoundary::Component,
    world: WasiWorld::Command,
    wasi_version: None,
    emit_core: false,
    compose: BTreeMap::new(),
  };

  // 1. Matching `:sha256` (uppercase to verify lowercase normalization) succeeds and runs in Wasmtime.
  fs::write(
    tmp.path().join("deps.cirru"),
    format!(
      r#"{{}}
  :wasi-components $ {{}}
    |acme:math/ops@0.1.0 $ {{}}
      :component |dist/math-add.wasm
      :sha256 |{}
"#,
      actual_sha.to_ascii_uppercase()
    ),
  )
  .expect("write matching deps.cirru");
  wasm_cli::run(&base_options, WasmTarget::Wasi).expect("matching :sha256 must compose cleanly");
  let verified_bytes = fs::read(&out_file).expect("read verified.wasm");
  assert_eq!(run_composed_command_in_wasmtime(&verified_bytes), vec![42.0]);

  // 2. Wrong 64-hex `:sha256` fails closed with `E_WASI_COMPOSE` and `SHA-256 mismatch`.
  let wrong_sha = "0000000000000000000000000000000000000000000000000000000000000000";
  fs::write(
    tmp.path().join("deps.cirru"),
    format!(
      r#"{{}}
  :wasi-components $ {{}}
    |acme:math/ops@0.1.0 $ {{}}
      :component |dist/math-add.wasm
      :sha256 |{wrong_sha}
"#
    ),
  )
  .expect("write mismatched deps.cirru");
  let mismatch_err = wasm_cli::run(&base_options, WasmTarget::Wasi).expect_err("wrong :sha256 must fail closed");
  assert!(mismatch_err.contains("E_WASI_COMPOSE"), "{mismatch_err}");
  assert!(mismatch_err.contains("SHA-256 mismatch"), "{mismatch_err}");
  assert!(mismatch_err.contains(wrong_sha), "{mismatch_err}");
  assert!(mismatch_err.contains(&actual_sha), "{mismatch_err}");

  // 3. Explicit `--compose` override still succeeds (with `sha256: None`) over a mismatched `deps.cirru`.
  let mul_provider_path = tmp.path().join("math-mul.wasm");
  fs::write(&mul_provider_path, build_math_provider_component(true)).expect("write math-mul.wasm");
  let mut override_compose = BTreeMap::new();
  override_compose.insert("acme:math/ops@0.1.0".to_owned(), mul_provider_path);
  let override_opts = WasmCliOptions {
    compose: override_compose,
    ..base_options.clone()
  };
  wasm_cli::run(&override_opts, WasmTarget::Wasi).expect("explicit --compose must override deps.cirru :sha256");
  assert_eq!(
    run_composed_command_in_wasmtime(&fs::read(&out_file).expect("read override")),
    vec![437.0]
  );

  // 4. Malformed `:sha256` (`|not-hex` and non-string) fails with `E_WASI_COMPOSE`.
  fs::write(
    tmp.path().join("deps.cirru"),
    r#"{}
  :wasi-components $ {}
    |acme:math/ops@0.1.0 $ {}
      :component |dist/math-add.wasm
      :sha256 |not-hex
"#,
  )
  .expect("write malformed deps.cirru");
  let malformed_err = wasm_cli::run(&base_options, WasmTarget::Wasi).expect_err("malformed :sha256 must fail");
  assert!(malformed_err.contains("E_WASI_COMPOSE"), "{malformed_err}");
  assert!(malformed_err.contains("expected 64-character hex string"), "{malformed_err}");
}
