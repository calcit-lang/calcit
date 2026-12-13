#![cfg(feature = "wasm")]

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use wasmtime::{Engine, ExternType, Linker, Module, Store, StoreLimitsBuilder, Val as CoreVal};

const EIGHT_MIB: usize = 8 * 1024 * 1024;

fn write_snapshot(path: &Path, content: &str) {
  fs::write(path, content).expect("write snapshot file");
}

fn run_native_strict_cli(home: &Path, snapshot: &Path, use_env: bool) -> (bool, String, String) {
  let mut cmd = Command::new(env!("CARGO_BIN_EXE_calcit"));
  cmd.env("HOME", home).env("NO_COLOR", "1").env("CALCIT_PROOF_AUDIT", "0");
  if use_env {
    cmd.env("CALCIT_NATIVE_TYPED_IR", "1");
    cmd.args(["--tips-level", "none"]);
  } else {
    cmd.env_remove("CALCIT_NATIVE_TYPED_IR");
    cmd.args(["--tips-level", "none", "--strict-typed-ir"]);
  }
  cmd.arg(snapshot);
  let output = cmd.output().expect("run native calcit");
  (
    output.status.success(),
    String::from_utf8_lossy(&output.stdout).trim().to_owned(),
    String::from_utf8_lossy(&output.stderr).trim().to_owned(),
  )
}

fn parse_took_f64(stdout: &str, stderr: &str) -> f64 {
  let combined = format!("{stdout}\n{stderr}");
  let result_str = combined
    .lines()
    .rev()
    .find_map(|line| {
      let trimmed = line.trim();
      if trimmed.starts_with("took ") {
        trimmed.split_once(": ").map(|(_, v)| v.trim().to_owned())
      } else {
        None
      }
    })
    .unwrap_or_else(|| panic!("could not find `took ...: <value>` in output:\nstdout:\n{stdout}\nstderr:\n{stderr}"));
  result_str
    .parse()
    .unwrap_or_else(|e| panic!("native result `{result_str}` is not a valid f64: {e}\nstdout:\n{stdout}\nstderr:\n{stderr}"))
}

fn run_typed_js(home: &Path, snapshot: &Path, out_dir: &Path) -> (bool, String, String, Option<f64>) {
  let compile = Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("HOME", home)
    .env("NO_COLOR", "1")
    .env("CALCIT_PROOF_AUDIT", "0")
    .args(["--tips-level", "none"])
    .arg(snapshot)
    .args(["js", "--emit-path"])
    .arg(out_dir)
    .output()
    .expect("run calcit js");
  let stdout = String::from_utf8_lossy(&compile.stdout).trim().to_owned();
  let stderr = String::from_utf8_lossy(&compile.stderr).trim().to_owned();
  if !compile.status.success() {
    return (false, stdout, stderr, None);
  }
  let runner_mjs = out_dir.join("main.mjs");
  let node_out = Command::new("node")
    .arg(&runner_mjs)
    .output()
    .expect("execute node on emitted main.mjs");
  let node_stdout = String::from_utf8_lossy(&node_out.stdout).trim().to_owned();
  let node_stderr = String::from_utf8_lossy(&node_out.stderr).trim().to_owned();
  if !node_out.status.success() {
    return (false, node_stdout, node_stderr, None);
  }
  let val = node_stdout.lines().last().and_then(|l| l.trim().parse::<f64>().ok());
  (true, node_stdout, node_stderr, val)
}

fn run_wasm_module(home: &Path, snapshot: &Path, out_dir: &Path) -> (bool, String, String, Option<f64>) {
  fs::create_dir_all(out_dir).expect("create wasm out dir");
  let compile = Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("HOME", home)
    .env("NO_COLOR", "1")
    .env("CALCIT_PROOF_AUDIT", "0")
    .args(["--tips-level", "none"])
    .arg(snapshot)
    .args(["wasm", "--boundary", "native", "--emit-path"])
    .arg(out_dir)
    .output()
    .expect("run calcit wasm");
  let stdout = String::from_utf8_lossy(&compile.stdout).trim().to_owned();
  let stderr = String::from_utf8_lossy(&compile.stderr).trim().to_owned();
  if !compile.status.success() {
    return (false, stdout, stderr, None);
  }

  let wasm_path: PathBuf = out_dir.join("program.wasm");
  let engine = Engine::default();
  let module = Module::from_file(&engine, &wasm_path).expect("load generated WASM module");
  let mut linker = Linker::new(&engine);
  let mut registered = HashSet::new();
  for import in module.imports() {
    let key = (import.module().to_owned(), import.name().to_owned());
    if !registered.insert(key) {
      continue;
    }
    if let ExternType::Func(func_ty) = import.ty() {
      let result_tys: Vec<_> = func_ty.results().collect();
      linker
        .func_new(import.module(), import.name(), func_ty, move |_caller, _params, results| {
          for (slot, ty) in results.iter_mut().zip(&result_tys) {
            *slot = match ty {
              wasmtime::ValType::I32 => CoreVal::I32(0),
              wasmtime::ValType::I64 => CoreVal::I64(0),
              wasmtime::ValType::F32 => CoreVal::F32(0),
              wasmtime::ValType::F64 => CoreVal::F64(0.0f64.to_bits()),
              _ => CoreVal::I32(0),
            };
          }
          Ok(())
        })
        .expect("define stub import");
    }
  }
  let limits = StoreLimitsBuilder::new().memory_size(EIGHT_MIB).build();
  let mut store = Store::new(&engine, limits);
  store.limiter(|state| state);
  let instance = linker.instantiate(&mut store, &module).expect("instantiate WASM module");
  let run_fn = instance
    .get_typed_func::<(), f64>(&mut store, "run")
    .expect("WASM module must export `run: () -> f64`");
  let val = run_fn.call(&mut store, ()).expect("execute WASM `run`");
  (true, stdout, stderr, Some(val))
}

#[test]
fn strict_typed_ir_cross_backend_parity_on_static_core_program() {
  let tmp = tempfile::tempdir().expect("tempdir");
  let home = tmp.path().join("home");
  fs::create_dir_all(&home).expect("create home");
  let snapshot = tmp.path().join("calcit.cirru");

  // Exercises structs (construct, field projection, functional update), enums + exhaustive match,
  // loop/recur, closures, AnyBox/AnyDowncast, collections (list/tuple), and direct calls.
  write_snapshot(
    &snapshot,
    r#"{} (:package |app)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/reload!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'app.main
    %{} 'FileEntry
      :defs $ {}
        'Point $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defstruct Point (:x Number) (:y Number)
          :schema $ quote Dynamic
        'Shape $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defenum Shape (:circle Number) (:rect Number Number)
          :schema $ quote Dynamic
        'shape-score $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote
            defn shape-score (s)
              match s
                (:circle r) (&* r 2)
                (:rect w h) (&+ w h)
          :schema $ quote $ Fn Shape (-> Number)
        'sum-to $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote
            defn sum-to (n)
              loop ((i n) (acc 0))
                if (&<= i 0) acc
                  recur (&- i 1) (&+ acc i)
          :schema $ quote $ Fn Number (-> Number)
        'compute $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote
            defn compute ()
              let
                  p $ Point :x 10 :y 20
                  p2 $ &struct:assoc p :x 15
                  s1 $ shape-score (Shape :rect (:x p2) (:y p2))
                  s2 $ sum-to 5
                  boxed $ any:box s2
                  unboxed $ match (any:downcast boxed Number)
                    (:some v) v
                    (:none) 0
                  pair $ [] s1 unboxed
                &+ (&list:nth pair 0) (&list:nth pair 1)
          :schema $ quote $ Fn (-> Number)
          :tests $ []
            {} (:name |compute-returns-50)
              :code $ quote
                assert= (compute) 50
        'run $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote
            defwasm-export run ()
              compute
          :schema $ quote $ Fn (-> Number)
        'main! $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote
            defn main! ()
              let
                  v $ compute
                println v
                , v
          :schema $ quote $ Fn (-> Number) (:features :io)
        'reload! $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote
            defn reload! () nil
          :schema $ quote $ Fn (-> Nil)
      :ns $ %{} 'CodeEntry (:doc |) (:examples $ [])
        :code $ quote (ns app.main)
        :schema $ quote Dynamic
"#,
  );

  // 1. Native with --strict-typed-ir flag
  let (ok_flag, stdout_flag, stderr_flag) = run_native_strict_cli(&home, &snapshot, false);
  assert!(
    ok_flag,
    "native --strict-typed-ir failed:\nstdout:\n{stdout_flag}\nstderr:\n{stderr_flag}"
  );
  let native_flag_val = parse_took_f64(&stdout_flag, &stderr_flag);
  assert_eq!(native_flag_val, 50.0);

  // 2. Native with CALCIT_NATIVE_TYPED_IR=1 env var
  let (ok_env, stdout_env, stderr_env) = run_native_strict_cli(&home, &snapshot, true);
  assert!(
    ok_env,
    "native CALCIT_NATIVE_TYPED_IR=1 failed:\nstdout:\n{stdout_env}\nstderr:\n{stderr_env}"
  );
  let native_env_val = parse_took_f64(&stdout_env, &stderr_env);
  assert_eq!(native_env_val, 50.0);

  // 3. Native --check-only --strict-typed-ir
  let check_only = Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("HOME", &home)
    .env("NO_COLOR", "1")
    .env("CALCIT_PROOF_AUDIT", "0")
    .env_remove("CALCIT_NATIVE_TYPED_IR")
    .args(["--tips-level", "none", "--check-only", "--strict-typed-ir"])
    .arg(&snapshot)
    .output()
    .expect("run calcit --check-only --strict-typed-ir");
  assert!(
    check_only.status.success(),
    "native --check-only --strict-typed-ir failed:\nstdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&check_only.stdout),
    String::from_utf8_lossy(&check_only.stderr)
  );

  // 4. Native --strict-typed-ir test --require-match
  let test_run = Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("HOME", &home)
    .env("NO_COLOR", "1")
    .env("CALCIT_PROOF_AUDIT", "0")
    .env_remove("CALCIT_NATIVE_TYPED_IR")
    .args(["--tips-level", "none", "--strict-typed-ir"])
    .arg(&snapshot)
    .args(["test", "--require-match"])
    .output()
    .expect("run calcit --strict-typed-ir test");
  assert!(
    test_run.status.success(),
    "native --strict-typed-ir test failed:\nstdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&test_run.stdout),
    String::from_utf8_lossy(&test_run.stderr)
  );

  // 5. Typed Core JS (`calcit js`)
  let js_out = tmp.path().join("js-out");
  let (js_ok, js_stdout, js_stderr, js_val) = run_typed_js(&home, &snapshot, &js_out);
  assert!(js_ok, "calcit js failed:\nstdout:\n{js_stdout}\nstderr:\n{js_stderr}");
  assert_eq!(js_val, Some(50.0), "JS result mismatch: stdout={js_stdout}");

  // 6. Perceus WASM (`calcit wasm --boundary native`)
  let wasm_out = tmp.path().join("wasm-out");
  let (wasm_ok, wasm_stdout, wasm_stderr, wasm_val) = run_wasm_module(&home, &snapshot, &wasm_out);
  assert!(wasm_ok, "calcit wasm failed:\nstdout:\n{wasm_stdout}\nstderr:\n{wasm_stderr}");
  assert_eq!(wasm_val, Some(50.0), "WASM result mismatch");
}

#[test]
fn strict_typed_ir_cross_backend_rejects_dynamic_leakage() {
  let tmp = tempfile::tempdir().expect("tempdir");
  let home = tmp.path().join("home");
  fs::create_dir_all(&home).expect("create home");
  let snapshot = tmp.path().join("calcit.cirru");

  // Explicitly allows `:dynamic` in surface feature-policy so preprocessing succeeds,
  // demonstrating the exact gap where legacy Native is permissive while strict Typed Core
  // (Native --strict-typed-ir, JS, and WASM) all reject Dynamic leakage!
  write_snapshot(
    &snapshot,
    r#"{} (:package |app)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/reload!)
      :feature-policy $ {} (:dynamic :allow)
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'app.main
    %{} 'FileEntry
      :defs $ {}
        'id-open $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote
            defn id-open (x) x
          :schema $ quote $ Fn Dynamic (-> Dynamic)
        'run $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote
            defwasm-export run ()
              let
                  v $ id-open 42
                , 1
          :schema $ quote $ Fn (-> Number)
        'main! $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote
            defn main! ()
              let
                  v $ id-open 42
                , 1
          :schema $ quote $ Fn (-> Number)
        'reload! $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote
            defn reload! () nil
          :schema $ quote $ Fn (-> Nil)
      :ns $ %{} 'CodeEntry (:doc |) (:examples $ [])
        :code $ quote (ns app.main)
        :schema $ quote Dynamic
"#,
  );

  // 1. Legacy Native without --strict-typed-ir still runs (preserving backward compatibility)
  let legacy = Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("HOME", &home)
    .env("NO_COLOR", "1")
    .env("CALCIT_PROOF_AUDIT", "0")
    .env_remove("CALCIT_NATIVE_TYPED_IR")
    .args(["--tips-level", "none"])
    .arg(&snapshot)
    .output()
    .expect("run legacy native");
  assert!(
    legacy.status.success(),
    "legacy native should preserve permissive behavior:\nstderr:\n{}",
    String::from_utf8_lossy(&legacy.stderr)
  );

  // 2. Native --strict-typed-ir rejects Dynamic leakage
  let (ok_flag, stdout_flag, stderr_flag) = run_native_strict_cli(&home, &snapshot, false);
  assert!(
    !ok_flag,
    "native --strict-typed-ir must reject Dynamic leakage:\nstdout:\n{stdout_flag}\nstderr:\n{stderr_flag}"
  );
  let combined_flag = format!("{stdout_flag}\n{stderr_flag}");
  assert!(
    combined_flag.contains("dynamic-leakage") || combined_flag.contains("Dynamic"),
    "expected dynamic-leakage diagnostic from native --strict-typed-ir, got:\n{combined_flag}"
  );

  // 3. Native CALCIT_NATIVE_TYPED_IR=1 rejects Dynamic leakage
  let (ok_env, stdout_env, stderr_env) = run_native_strict_cli(&home, &snapshot, true);
  assert!(
    !ok_env,
    "native CALCIT_NATIVE_TYPED_IR=1 must reject Dynamic leakage:\nstdout:\n{stdout_env}\nstderr:\n{stderr_env}"
  );

  // 4. Native --check-only --strict-typed-ir rejects Dynamic leakage without printing `✓ Check passed`
  let check_only = Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("HOME", &home)
    .env("NO_COLOR", "1")
    .env("CALCIT_PROOF_AUDIT", "0")
    .env_remove("CALCIT_NATIVE_TYPED_IR")
    .args(["--tips-level", "none", "--check-only", "--strict-typed-ir"])
    .arg(&snapshot)
    .output()
    .expect("run calcit --check-only --strict-typed-ir");
  let check_stdout = String::from_utf8_lossy(&check_only.stdout);
  let check_stderr = String::from_utf8_lossy(&check_only.stderr);
  assert!(
    !check_only.status.success(),
    "native --check-only --strict-typed-ir must reject Dynamic leakage"
  );
  assert!(
    !check_stdout.contains("Check passed"),
    "failing strict --check-only must not print Check passed banner:\nstdout:\n{check_stdout}"
  );
  assert!(
    check_stderr.contains("E_NATIVE_TYPED_IR"),
    "failing strict --check-only must preserve E_NATIVE_TYPED_IR code:\nstderr:\n{check_stderr}"
  );

  // 5. Typed Core JS (`calcit js`) also rejects Dynamic leakage
  let js_out = tmp.path().join("js-out");
  let (js_ok, js_stdout, js_stderr, _) = run_typed_js(&home, &snapshot, &js_out);
  assert!(
    !js_ok,
    "calcit js must also reject Dynamic leakage:\nstdout:\n{js_stdout}\nstderr:\n{js_stderr}"
  );

  // 6. Perceus WASM (`calcit wasm --boundary native`) also rejects Dynamic leakage
  let wasm_out = tmp.path().join("wasm-out");
  let (wasm_ok, wasm_stdout, wasm_stderr, _) = run_wasm_module(&home, &snapshot, &wasm_out);
  assert!(
    !wasm_ok,
    "calcit wasm must also reject Dynamic leakage:\nstdout:\n{wasm_stdout}\nstderr:\n{wasm_stderr}"
  );
}

#[test]
fn strict_typed_ir_eval_executes_static_core_expression() {
  let tmp = tempfile::tempdir().expect("tempdir");
  let home = tmp.path().join("home");
  fs::create_dir_all(&home).expect("create home");

  let output = Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("HOME", &home)
    .env("NO_COLOR", "1")
    .env("CALCIT_PROOF_AUDIT", "0")
    .env_remove("CALCIT_NATIVE_TYPED_IR")
    .args(["--tips-level", "none", "--strict-typed-ir", "eval", "let ((x 20)) (&+ x 22)"])
    .output()
    .expect("run calcit --strict-typed-ir eval");
  let stdout = String::from_utf8_lossy(&output.stdout).trim().to_owned();
  let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
  assert!(
    output.status.success(),
    "calcit --strict-typed-ir eval failed:\nstdout:\n{stdout}\nstderr:\n{stderr}"
  );
  assert_eq!(parse_took_f64(&stdout, &stderr), 42.0);
}
