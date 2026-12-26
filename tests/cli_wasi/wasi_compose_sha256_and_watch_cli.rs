use std::fs;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use wasmtime::component::{Component, Linker, Val};
use wasmtime::{Config, Engine, Instance, Module, Store};

struct ChildKillGuard(Option<Child>);

impl Drop for ChildKillGuard {
  fn drop(&mut self) {
    if let Some(mut child) = self.0.take() {
      let _ = child.kill();
      let _ = child.wait();
    }
  }
}

/// Build a valid WASI Component exporting `acme:math/ops@0.1.0#add(f64, f64) -> f64` via `calcit wasi --world component`.
fn compile_math_provider_via_calcit(dir: &Path, out_wasm: &Path) -> Vec<u8> {
  let provider_snap = dir.join("provider.cirru");
  fs::write(
    &provider_snap,
    r#"{} (:package |provider)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'provider.main/main!) (:mode :native) (:reload-fn 'provider.main/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'provider.main
    %{} 'FileEntry
      :defs $ {}
        'add $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export add (a b) (+ a b)
          :examples $ []
          :ffi $ {} (:wasm $ {} (:interface |acme:math/ops@0.1.0) (:symbol |add))
          :schema $ quote $ Fn Number Number (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns provider.main
"#,
  )
  .expect("write provider.cirru");

  let output = Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("NO_COLOR", "1")
    .args(["--tips-level", "none", "wasi"])
    .arg(&provider_snap)
    .args(["--world", "component", "-o"])
    .arg(out_wasm)
    .output()
    .expect("compile math provider component");
  assert!(
    output.status.success(),
    "provider compile failed:\nstdout: {}\nstderr: {}",
    String::from_utf8_lossy(&output.stdout),
    String::from_utf8_lossy(&output.stderr)
  );
  fs::read(out_wasm).expect("read compiled provider.wasm")
}

fn run_sink_command_component(wasm_bytes: &[u8]) -> Result<Vec<f64>, String> {
  let mut config = Config::new();
  config.wasm_component_model(true);
  let engine = Engine::new(&config).map_err(|e| e.to_string())?;
  let component = Component::from_binary(&engine, wasm_bytes).map_err(|e| e.to_string())?;

  let recorded: Arc<Mutex<Vec<f64>>> = Arc::new(Mutex::new(Vec::new()));
  let recorded_ref = Arc::clone(&recorded);

  let mut linker = Linker::new(&engine);
  {
    let mut inst = linker.instance("acme:sink/out@0.1.0").map_err(|e| e.to_string())?;
    inst
      .func_new("report", move |_ctx, _ty, params, _results| {
        let Val::Float64(v) = params[0] else {
          panic!("expected Float64 param, got {:?}", params[0]);
        };
        recorded_ref.lock().expect("lock recorded").push(v);
        Ok(())
      })
      .map_err(|e| e.to_string())?;
  }

  let mut store = Store::new(&engine, ());
  let instance = linker.instantiate(&mut store, &component).map_err(|e| e.to_string())?;
  let run_iface_idx = instance
    .get_export_index(&mut store, None, "wasi:cli/run@0.3.1")
    .ok_or_else(|| "missing wasi:cli/run@0.3.1 export".to_owned())?;
  let run_fn_idx = instance
    .get_export_index(&mut store, Some(&run_iface_idx), "run")
    .ok_or_else(|| "missing run func".to_owned())?;
  let run_func = instance
    .get_func(&mut store, run_fn_idx)
    .ok_or_else(|| "run not callable".to_owned())?;

  let mut results = [Val::Result(Ok(None))];
  run_func.call(&mut store, &[], &mut results).map_err(|e| e.to_string())?;
  let out = recorded.lock().expect("lock recorded").clone();
  Ok(out)
}

fn run_core_wasm_export_f64(wasm_bytes: &[u8], export_name: &str) -> Result<f64, String> {
  let engine = Engine::default();
  let module = Module::from_binary(&engine, wasm_bytes).map_err(|e| e.to_string())?;
  let mut store = Store::new(&engine, ());
  let instance = Instance::new(&mut store, &module, &[]).map_err(|e| e.to_string())?;
  let func = instance
    .get_typed_func::<(), f64>(&mut store, export_name)
    .map_err(|e| e.to_string())?;
  func.call(&mut store, ()).map_err(|e| e.to_string())
}

fn write_file_atomically(path: &Path, content: &str) {
  let parent = path.parent().expect("parent dir");
  let tmp = parent.join(".atomic-write.cirru.tmp");
  fs::write(&tmp, content).expect("write temp file");
  fs::rename(&tmp, path).expect("atomic rename");
}

fn sink_command_snapshot(expr: &str) -> String {
  format!(
    r#"{{}} (:package |app)
  :entries $ {{}} $ :default
    {{}} (:description |) (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/main!)
      :feature-policy $ {{}}
      :modules $ []
      :type-slots $ {{}}
  :files $ {{}} $ 'app.main
    %{{}} 'FileEntry
      :defs $ {{}}
        'sink-report $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-import sink-report (v) |acme:sink/out@0.1.0 |report
          :examples $ []
          :schema $ quote $ Fn Number (-> Unit)
        'main! $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            sink-report ({expr})
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{{}} 'NsEntry (:doc |)
        :code $ quote $ ns app.main
"#
  )
}

#[test]
fn calcit_wasi_cli_verifies_deps_cirru_wasi_components_sha256() {
  let tmp = tempfile::tempdir().expect("tempdir");
  let dist_dir = tmp.path().join("dist");
  fs::create_dir_all(&dist_dir).expect("create dist dir");

  let provider_wasm_path = dist_dir.join("math.wasm");
  let provider_bytes = compile_math_provider_via_calcit(tmp.path(), &provider_wasm_path);
  let valid_sha = calcit::wasm::sha256_hex(&provider_bytes);

  let app_snap = tmp.path().join("calcit.cirru");
  fs::write(
    &app_snap,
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
            sink-report (host-add 15 27)
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.main
"#,
  )
  .expect("write app calcit.cirru");

  let out_wasm = tmp.path().join("out/program.wasm");

  // 1. Matching `:sha256` succeeds and composes cleanly.
  fs::write(
    tmp.path().join("deps.cirru"),
    format!(
      r#"{{}}
  :wasi-components $ []
    {{}}
      :interface |acme:math/ops@0.1.0
      :component |dist/math.wasm
      :sha256 |{valid_sha}
"#
    ),
  )
  .expect("write valid deps.cirru");

  let ok_run = Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("NO_COLOR", "1")
    .args(["--tips-level", "none"])
    .arg(&app_snap)
    .args(["wasi", "-o"])
    .arg(&out_wasm)
    .output()
    .expect("run calcit wasi with valid sha256");
  assert!(
    ok_run.status.success(),
    "expected success with matching :sha256, stderr: {}",
    String::from_utf8_lossy(&ok_run.stderr)
  );
  let composed_bytes = fs::read(&out_wasm).expect("read composed output");
  assert_eq!(run_sink_command_component(&composed_bytes).expect("run in wasmtime"), vec![42.0]);

  // 2. Wrong 64-hex `:sha256` fails with `E_WASI_COMPOSE` and `SHA-256 mismatch`.
  fs::write(
    tmp.path().join("deps.cirru"),
    r#"{}
  :wasi-components $ {}
    |acme:math/ops@0.1.0 $ {}
      :component |dist/math.wasm
      :sha256 |ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff
"#,
  )
  .expect("write mismatched deps.cirru");

  let mismatch_run = Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("NO_COLOR", "1")
    .args(["--tips-level", "none"])
    .arg(&app_snap)
    .args(["wasi", "-o"])
    .arg(&out_wasm)
    .output()
    .expect("run calcit wasi with mismatched sha256");
  assert!(!mismatch_run.status.success(), "mismatched :sha256 must fail");
  let mismatch_stderr = String::from_utf8_lossy(&mismatch_run.stderr);
  assert!(mismatch_stderr.contains("E_WASI_COMPOSE"), "{mismatch_stderr}");
  assert!(mismatch_stderr.contains("SHA-256 mismatch"), "{mismatch_stderr}");
  assert!(mismatch_stderr.contains(&valid_sha), "{mismatch_stderr}");

  // 3. Malformed `:sha256` fails with `E_WASI_COMPOSE` and `invalid :sha256`.
  fs::write(
    tmp.path().join("deps.cirru"),
    r#"{}
  :wasi-components $ {}
    |acme:math/ops@0.1.0 $ {}
      :component |dist/math.wasm
      :sha256 |not-64-hex
"#,
  )
  .expect("write malformed deps.cirru");

  let malformed_run = Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("NO_COLOR", "1")
    .args(["--tips-level", "none"])
    .arg(&app_snap)
    .args(["wasi", "-o"])
    .arg(&out_wasm)
    .output()
    .expect("run calcit wasi with malformed sha256");
  assert!(!malformed_run.status.success(), "malformed :sha256 must fail");
  let malformed_stderr = String::from_utf8_lossy(&malformed_run.stderr);
  assert!(malformed_stderr.contains("E_WASI_COMPOSE"), "{malformed_stderr}");
  assert!(malformed_stderr.contains("expected 64-character hex string"), "{malformed_stderr}");
}

#[test]
fn calcit_wasi_and_wasm_watch_rebuilds_automatically_and_recovers_from_compile_errors() {
  let tmp = tempfile::tempdir().expect("tempdir");
  let snap_path = tmp.path().join("calcit.cirru");
  let greeting_path = tmp.path().join("greeting.txt");
  // Place output right in the same directory as `calcit.cirru` to also verify the watcher does not self-loop!
  let out_wasm = tmp.path().join("program.wasm");

  fs::write(&greeting_path, "hello").expect("write greeting.txt");
  fs::write(&snap_path, sink_command_snapshot("count (include-text |greeting.txt)")).expect("write initial calcit.cirru");

  let child = Command::new(env!("CARGO_BIN_EXE_calcit"))
    .current_dir(tmp.path())
    .env("NO_COLOR", "1")
    .args(["--tips-level", "none", "wasi", "--watch", "calcit.cirru", "-o", "program.wasm"])
    .stdout(Stdio::null())
    .stderr(Stdio::null())
    .spawn()
    .expect("spawn calcit wasi --watch");
  let mut guard = ChildKillGuard(Some(child));

  let wait_for_reported_value = |expected: f64, guard: &mut ChildKillGuard| {
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut last_seen = None;
    while Instant::now() < deadline {
      if let Some(status) = guard.0.as_mut().unwrap().try_wait().expect("poll watcher child") {
        panic!("`calcit wasi --watch` exited unexpectedly with status {status}");
      }
      if let Ok(bytes) = fs::read(&out_wasm)
        && let Ok(vals) = run_sink_command_component(&bytes)
      {
        if vals == vec![expected] {
          return;
        }
        last_seen = Some(vals);
      }
      thread::sleep(Duration::from_millis(80));
    }
    panic!("timed out waiting for watched `program.wasm` to report {expected}, last_seen={last_seen:?}");
  };

  // 1. Initial build emits `program.wasm` reporting `count("hello") == 5`.
  wait_for_reported_value(5.0, &mut guard);
  // Allow macOS FSEvents initial watch subscription to settle before triggering incremental edits.
  thread::sleep(Duration::from_millis(350));

  // 2. Updating `calcit.cirru` atomically triggers a clean rebuild reporting `42`.
  write_file_atomically(&snap_path, &sink_command_snapshot("+ 19 23"));
  wait_for_reported_value(42.0, &mut guard);

  // 3. Updating an `include-text` asset triggers a rebuild reporting the new character count (`12`)!
  write_file_atomically(&snap_path, &sink_command_snapshot("count (include-text |greeting.txt)"));
  wait_for_reported_value(5.0, &mut guard);
  fs::write(&greeting_path, "hello-world!").expect("update greeting.txt");
  wait_for_reported_value(12.0, &mut guard);

  // 4. Saving a broken `.cirru` file keeps the watcher alive, and fixing it rebuilds to `99`.
  write_file_atomically(&snap_path, "{} (:broken");
  thread::sleep(Duration::from_millis(450));
  assert!(
    guard.0.as_mut().unwrap().try_wait().expect("poll watcher after error").is_none(),
    "watcher must stay alive after a compile/parse error"
  );
  write_file_atomically(&snap_path, &sink_command_snapshot("+ 40 59"));
  wait_for_reported_value(99.0, &mut guard);

  // 5. Terminate `calcit wasi --watch` cleanly.
  let mut wasi_child = guard.0.take().expect("take wasi watcher");
  wasi_child.kill().expect("terminate calcit wasi --watch");
  let _ = wasi_child.wait();

  // 6. Also verify top-level `-w` on `calcit wasm` (`calcit -w calcit.cirru wasm -o core.wasm`).
  let core_snap = tmp.path().join("core-app.cirru");
  let core_wasm = tmp.path().join("core.wasm");
  let core_snapshot_with_val = |n: i32| {
    format!(
      r#"{{}} (:package |coreapp)
  :entries $ {{}} $ :default
    {{}} (:description |) (:init-fn 'coreapp.main/main!) (:mode :native) (:reload-fn 'coreapp.main/main!)
      :feature-policy $ {{}}
      :modules $ []
      :type-slots $ {{}}
  :files $ {{}} $ 'coreapp.main
    %{{}} 'FileEntry
      :defs $ {{}}
        'answer $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export answer () |answer
            + {n} 1
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'main! $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{{}} 'NsEntry (:doc |)
        :code $ quote $ ns coreapp.main
"#
    )
  };
  fs::write(&core_snap, core_snapshot_with_val(10)).expect("write core-app.cirru");

  let wasm_child = Command::new(env!("CARGO_BIN_EXE_calcit"))
    .current_dir(tmp.path())
    .env("NO_COLOR", "1")
    .args(["--tips-level", "none", "-w", "core-app.cirru", "wasm", "-o", "core.wasm"])
    .stdout(Stdio::null())
    .stderr(Stdio::null())
    .spawn()
    .expect("spawn calcit -w core-app.cirru wasm");
  let mut wasm_guard = ChildKillGuard(Some(wasm_child));

  let wait_for_core_export = |expected: f64, guard: &mut ChildKillGuard| {
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
      if let Some(status) = guard.0.as_mut().unwrap().try_wait().expect("poll wasm watcher") {
        panic!("`calcit -w ... wasm` exited unexpectedly with status {status}");
      }
      if let Ok(bytes) = fs::read(&core_wasm)
        && let Ok(val) = run_core_wasm_export_f64(&bytes, "answer")
        && (val - expected).abs() < f64::EPSILON
      {
        return;
      }
      thread::sleep(Duration::from_millis(80));
    }
    panic!("timed out waiting for `core.wasm` export `answer` == {expected}");
  };

  wait_for_core_export(11.0, &mut wasm_guard);
  thread::sleep(Duration::from_millis(350));
  write_file_atomically(&core_snap, &core_snapshot_with_val(76));
  wait_for_core_export(77.0, &mut wasm_guard);

  let mut core_child = wasm_guard.0.take().expect("take wasm watcher");
  core_child.kill().expect("terminate calcit wasm watcher");
  let _ = core_child.wait();
}
