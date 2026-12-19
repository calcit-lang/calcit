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
            defn reload! () &unit
          :schema $ quote $ Fn (-> Unit)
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
            defn reload! () &unit
          :schema $ quote $ Fn (-> Unit)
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

#[test]
fn native_strict_typed_ir_optimized_execution_matches_js_and_wasm() {
  let tmp = tempfile::tempdir().expect("tempdir");
  let home = tmp.path().join("home");
  fs::create_dir_all(&home).expect("create home");
  let snapshot = tmp.path().join("calcit.cirru");

  // Exercises pure helper inlining, constant arithmetic folding, dead-let elimination,
  // and constant-condition branch folding through `optimize_typed_program`.
  write_snapshot(
    &snapshot,
    r#"{} (:package |native-typed-ir-opt-parity)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.opt/main!) (:mode :native) (:reload-fn 'demo.opt/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.opt
    %{} 'FileEntry
      :defs $ {}
        'scale $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn scale (n)
            &+ (&* n 3) (&+ 1 2)
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'compute $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn compute (x)
            let
                unused $ &+ 100 200
                flag $ &= 2 (&+ 1 1)
                base $ if flag (scale x) 0
              &+ base (&* 2 5)
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'run $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export run ()
            compute 10
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                result $ compute 10
              println result
              , result
          :examples $ []
          :schema $ quote $ Fn (-> Number) (:features :io)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.opt
"#,
  );

  let (ok_flag, stdout_flag, stderr_flag) = run_native_strict_cli(&home, &snapshot, false);
  assert!(
    ok_flag,
    "native --strict-typed-ir failed on optimized program:\nstdout:\n{stdout_flag}\nstderr:\n{stderr_flag}"
  );
  let native_flag_val = parse_took_f64(&stdout_flag, &stderr_flag);
  assert_eq!(native_flag_val, 43.0);

  let (ok_env, stdout_env, stderr_env) = run_native_strict_cli(&home, &snapshot, true);
  assert!(
    ok_env,
    "native CALCIT_NATIVE_TYPED_IR=1 failed on optimized program:\nstdout:\n{stdout_env}\nstderr:\n{stderr_env}"
  );
  assert_eq!(parse_took_f64(&stdout_env, &stderr_env), 43.0);

  let js_out = tmp.path().join("js-out");
  let (js_ok, js_stdout, js_stderr, js_val) = run_typed_js(&home, &snapshot, &js_out);
  assert!(
    js_ok,
    "calcit js failed on optimized parity snapshot:\nstdout:\n{js_stdout}\nstderr:\n{js_stderr}"
  );
  assert_eq!(js_val, Some(43.0));

  let wasm_out = tmp.path().join("wasm-out");
  let (wasm_ok, wasm_stdout, wasm_stderr, wasm_val) = run_wasm_module(&home, &snapshot, &wasm_out);
  assert!(
    wasm_ok,
    "calcit wasm failed on optimized parity snapshot:\nstdout:\n{wasm_stdout}\nstderr:\n{wasm_stderr}"
  );
  assert_eq!(wasm_val, Some(43.0));
}

#[test]
fn ref_safe_is_scoped_to_static_core_and_perceus_while_default_allows_typed_refs() {
  let tmp = tempfile::tempdir().expect("tempdir");
  let home = tmp.path().join("home");
  fs::create_dir_all(&home).expect("create home");

  let cases = [
    (
      "ref-fn-schema",
      "E_SCHEMA_DEF_MISMATCH",
      r#"'*cb $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defref *cb (fn (x) (hint-fn $ Fn Number (-> Number)) x)
          :examples $ []
          :schema $ quote $ Ref (Fn Number (-> Number))"#,
    ),
    (
      "ref-any-schema",
      "E_SCHEMA_DEF_MISMATCH",
      r#"'*erased $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defref *erased (any:box 1)
          :examples $ []
          :schema $ quote $ Ref Any"#,
    ),
    (
      "local-ref-fn",
      "E_SCHEMA_DEF_MISMATCH",
      r#"'mk $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn mk ()
            let
                f $ fn (x) (hint-fn $ Fn Number (-> Number)) x
                r $ ref f
              , 0
          :examples $ []
          :schema $ quote $ Fn (-> Number) (:features :state)"#,
    ),
    (
      "struct-with-fn-in-ref",
      "E_SCHEMA_DEF_MISMATCH",
      r#"'CbHolder $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct CbHolder (:cb (Fn Number (-> Number)))
          :examples $ []
          :schema $ quote StructDef
        'take $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn take (r) 0
          :examples $ []
          :schema $ quote $ Fn (Ref CbHolder) (-> Number)"#,
    ),
  ];

  for (label, expected_static_err, def_code) in cases {
    let snapshot = tmp.path().join(format!("refsafe_{label}.cirru"));
    write_snapshot(
      &snapshot,
      &format!(
        r#"{{}} (:package |refsafe-scope-{label})
  :entries $ {{}} $ :default
    {{}} (:description |) (:init-fn 'demo.rs/main!) (:mode :native) (:reload-fn 'demo.rs/main!)
      :feature-policy $ {{}}
      :modules $ []
      :type-slots $ {{}}
  :files $ {{}} $ 'demo.rs
    %{{}} 'FileEntry
      :defs $ {{}}
        {def_code}
        'main! $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{{}} 'NsEntry (:doc |)
        :code $ quote $ ns demo.rs
"#
      ),
    );

    // 1. Default Native/JS preprocessing (tracing-GC host) allows typed Ref<T>
    //    holding closures / Any / Dyn Trait.
    let default_output = Command::new(env!("CARGO_BIN_EXE_calcit"))
      .env("HOME", &home)
      .env("NO_COLOR", "1")
      .env("CALCIT_PROOF_AUDIT", "0")
      .args(["--tips-level", "none", "--check-only", "--all-defs"])
      .arg(&snapshot)
      .output()
      .expect("run default calcit --check-only");
    let default_combined = format!(
      "{}\n{}",
      String::from_utf8_lossy(&default_output.stdout),
      String::from_utf8_lossy(&default_output.stderr)
    );
    assert!(
      default_output.status.success(),
      "default --check-only must accept `{label}` on tracing-GC host:\n{default_combined}"
    );
    assert!(
      !default_combined.contains("E_SCHEMA_DEF_MISMATCH"),
      "default --check-only must not emit E_SCHEMA_DEF_MISMATCH on `{label}`:\n{default_combined}"
    );

    // 2. --static-core enforces Perceus RefSafe cycle-freedom and rejects all cases.
    let static_output = Command::new(env!("CARGO_BIN_EXE_calcit"))
      .env("HOME", &home)
      .env("NO_COLOR", "1")
      .env("CALCIT_PROOF_AUDIT", "0")
      .args(["--tips-level", "none", "--static-core", "--check-only", "--all-defs"])
      .arg(&snapshot)
      .output()
      .expect("run calcit --static-core --check-only");
    let static_combined = format!(
      "{}\n{}",
      String::from_utf8_lossy(&static_output.stdout),
      String::from_utf8_lossy(&static_output.stderr)
    );
    assert!(
      !static_output.status.success(),
      "--static-core --check-only must reject `{label}`:\n{static_combined}"
    );
    assert!(
      static_combined.contains(expected_static_err),
      "expected {expected_static_err} under --static-core on `{label}`, got:\n{static_combined}"
    );
  }
}

#[test]
fn preprocess_rejects_function_valued_map_keys_and_set_elements() {
  let tmp = tempfile::tempdir().expect("tempdir");
  let home = tmp.path().join("home");
  fs::create_dir_all(&home).expect("create home");

  let cases = [
    (
      "map-literal-fn-key",
      r#"'bad $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn bad ()
            let
                f $ fn (x) (hint-fn $ Fn Number (-> Number)) x
                m $ {} (f 1)
              , 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)"#,
    ),
    (
      "map-assoc-fn-key",
      r#"'bad $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn bad ()
            let
                f $ fn (x) (hint-fn $ Fn Number (-> Number)) x
                m $ &map:assoc ({}) f 1
              , 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)"#,
    ),
    (
      "set-literal-fn-elem",
      r#"'bad $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn bad ()
            let
                f $ fn (x) (hint-fn $ Fn Number (-> Number)) x
                s $ #{} f
              , 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)"#,
    ),
    (
      "set-include-fn-elem",
      r#"'bad $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn bad ()
            let
                f $ fn (x) (hint-fn $ Fn Number (-> Number)) x
                s $ &include (#{}) f
              , 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)"#,
    ),
    (
      "map-schema-fn-key",
      r#"'bad $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn bad (m) 0
          :examples $ []
          :schema $ quote $ Fn (Map (Fn Number (-> Number)) Number) (-> Number)"#,
    ),
    (
      "set-schema-anyfn-elem",
      r#"'bad $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn bad (s) 0
          :examples $ []
          :schema $ quote $ Fn (Set AnyFn) (-> Number) (:open :reflect)"#,
    ),
  ];

  for (label, bad_def) in cases {
    let snapshot = tmp.path().join(format!("nonhash_{label}.cirru"));
    write_snapshot(
      &snapshot,
      &format!(
        r#"{{}} (:package |nonhash-{label})
  :entries $ {{}} $ :default
    {{}} (:description |) (:init-fn 'demo.nh/main!) (:mode :native) (:reload-fn 'demo.nh/main!)
      :feature-policy $ {{}}
      :modules $ []
      :type-slots $ {{}}
  :files $ {{}} $ 'demo.nh
    %{{}} 'FileEntry
      :defs $ {{}}
        {bad_def}
        'main! $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{{}} 'NsEntry (:doc |)
        :code $ quote $ ns demo.nh
"#
      ),
    );
    let output = Command::new(env!("CARGO_BIN_EXE_calcit"))
      .env("HOME", &home)
      .env("NO_COLOR", "1")
      .env("CALCIT_PROOF_AUDIT", "0")
      .args(["--tips-level", "none", "--check-only", "--all-defs"])
      .arg(&snapshot)
      .output()
      .expect("run calcit --check-only");
    let combined = format!(
      "{}\n{}",
      String::from_utf8_lossy(&output.stdout),
      String::from_utf8_lossy(&output.stderr)
    );
    assert!(!output.status.success(), "preprocessing must reject `{label}`:\n{combined}");
    assert!(
      combined.contains("E_FN_ARG_TYPE_MISMATCH"),
      "expected E_FN_ARG_TYPE_MISMATCH on `{label}`, got:\n{combined}"
    );
  }
}

#[test]
fn removed_open_cache_and_local_nominals_emit_clear_migration_errors() {
  let tmp = tempfile::tempdir().expect("tempdir");
  let home = tmp.path().join("home");
  fs::create_dir_all(&home).expect("create home");

  // 1. `(:open :cache)` on `Ref` fails with `E_REMOVED_SYNTAX` and migration hint.
  let open_cache_ref = tmp.path().join("removed_open_cache_ref.cirru");
  write_snapshot(
    &open_cache_ref,
    r#"{} (:package |removed-open-cache-ref)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.cache/main!) (:mode :native) (:reload-fn 'demo.cache/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.cache
    %{} 'FileEntry
      :defs $ {}
        '*cache $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defref *cache $ {}
          :examples $ []
          :schema $ quote $ Ref Dynamic (:open :cache)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.cache
"#,
  );
  let output = Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("HOME", &home)
    .env("NO_COLOR", "1")
    .env("CALCIT_PROOF_AUDIT", "0")
    .args(["--tips-level", "none", "--check-only", "--all-defs"])
    .arg(&open_cache_ref)
    .output()
    .expect("run calcit --check-only on removed Ref (:open :cache)");
  let combined = format!(
    "{}\n{}",
    String::from_utf8_lossy(&output.stdout),
    String::from_utf8_lossy(&output.stderr)
  );
  assert!(!output.status.success(), "Ref (:open :cache) must fail:\n{combined}");
  assert!(
    combined.contains("E_REMOVED_SYNTAX") && combined.contains("RefSafe"),
    "expected E_REMOVED_SYNTAX with RefSafe migration hint:\n{combined}"
  );

  // 2. `(:open :cache)` on `Fn` fails with `E_REMOVED_SYNTAX`.
  let open_cache_fn = tmp.path().join("removed_open_cache_fn.cirru");
  write_snapshot(
    &open_cache_fn,
    r#"{} (:package |removed-open-cache-fn)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.cachefn/main!) (:mode :native) (:reload-fn 'demo.cachefn/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.cachefn
    %{} 'FileEntry
      :defs $ {}
        'read-cache $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn read-cache (x) 0
          :examples $ []
          :schema $ quote $ Fn Dynamic (-> Number) (:open :cache)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.cachefn
"#,
  );
  let output = Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("HOME", &home)
    .env("NO_COLOR", "1")
    .env("CALCIT_PROOF_AUDIT", "0")
    .args(["--tips-level", "none", "--check-only", "--all-defs"])
    .arg(&open_cache_fn)
    .output()
    .expect("run calcit --check-only on removed Fn (:open :cache)");
  let combined = format!(
    "{}\n{}",
    String::from_utf8_lossy(&output.stdout),
    String::from_utf8_lossy(&output.stderr)
  );
  assert!(!output.status.success(), "Fn (:open :cache) must fail:\n{combined}");
  assert!(
    combined.contains("E_REMOVED_SYNTAX"),
    "expected E_REMOVED_SYNTAX on Fn:\n{combined}"
  );

  // 3. Local `defstruct`, `defenum`, `defunion`, and `quasiquote` `~` interpolations fail with `E_STATIC_CORE_BOUNDARY`.
  for (kind, decl) in [
    ("defstruct", "LocalPoint $ defstruct LocalPoint (:x Number)"),
    ("defenum", "LocalColor $ defenum LocalColor (:red) (:blue)"),
    ("defunion", "LocalAtom $ defunion LocalAtom Number String"),
    ("defstruct", "QuotedLocal $ quasiquote $ ~ $ defstruct LocalInQq (:x Number)"),
  ] {
    let local_snap = tmp.path().join(format!("local_{kind}.cirru"));
    write_snapshot(
      &local_snap,
      &format!(
        r#"{{}} (:package |local-{kind})
  :entries $ {{}} $ :default
    {{}} (:description |) (:init-fn 'demo.local/main!) (:mode :native) (:reload-fn 'demo.local/main!)
      :feature-policy $ {{}}
      :modules $ []
      :type-slots $ {{}}
  :files $ {{}} $ 'demo.local
    %{{}} 'FileEntry
      :defs $ {{}}
        'use-local $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defn use-local ()
            let
                {decl}
              , 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'main! $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{{}} 'NsEntry (:doc |)
        :code $ quote $ ns demo.local
"#
      ),
    );
    let output = Command::new(env!("CARGO_BIN_EXE_calcit"))
      .env("HOME", &home)
      .env("NO_COLOR", "1")
      .env("CALCIT_PROOF_AUDIT", "0")
      .args(["--tips-level", "none", "--check-only", "--all-defs"])
      .arg(&local_snap)
      .output()
      .expect("run calcit --check-only on local nominal");
    let combined = format!(
      "{}\n{}",
      String::from_utf8_lossy(&output.stdout),
      String::from_utf8_lossy(&output.stderr)
    );
    assert!(!output.status.success(), "local {kind} must fail:\n{combined}");
    assert!(
      combined.contains("E_STATIC_CORE_BOUNDARY") && combined.contains(&format!("local non-top-level `{kind}`")),
      "expected E_STATIC_CORE_BOUNDARY for local {kind}:\n{combined}"
    );
  }
}

#[test]
fn removed_watch_and_map_tag_access_emit_clear_migration_errors() {
  let tmp = tempfile::tempdir().expect("tempdir");
  let home = tmp.path().join("home");
  fs::create_dir_all(&home).expect("create home");

  // 1. `add-watch!` and `remove-watch!` emit `E_REMOVED_CORE_FUNCTION` with migration hint.
  let watch_snapshot = tmp.path().join("removed_watch.cirru");
  write_snapshot(
    &watch_snapshot,
    r#"{} (:package |removed-watch)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.watch/main!) (:mode :native) (:reload-fn 'demo.watch/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.watch
    %{} 'FileEntry
      :defs $ {}
        'use-watch! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn use-watch! (r)
            add-watch! r :k $ fn (curr prev)
              hint-fn $ Fn Number Number (-> Unit)
              , &unit
            remove-watch! r :k
          :examples $ []
          :schema $ quote $ Fn (Ref Number) (-> Unit) (:features :state)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.watch
"#,
  );
  let watch_out = Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("HOME", &home)
    .env("NO_COLOR", "1")
    .env("CALCIT_PROOF_AUDIT", "0")
    .args(["--tips-level", "none", "--check-only", "--all-defs", "--format", "json"])
    .arg(&watch_snapshot)
    .output()
    .expect("run calcit --check-only on removed watch");
  let watch_combined = format!(
    "{}\n{}",
    String::from_utf8_lossy(&watch_out.stdout),
    String::from_utf8_lossy(&watch_out.stderr)
  );
  assert!(!watch_out.status.success(), "removed watch APIs must fail check:\n{watch_combined}");
  assert!(
    watch_combined.contains("E_REMOVED_CORE_FUNCTION"),
    "expected E_REMOVED_CORE_FUNCTION in:\n{watch_combined}"
  );
  assert!(
    watch_combined.contains("add-watch!") && watch_combined.contains("remove-watch!") && watch_combined.contains("0.63.0"),
    "expected 0.63.0 migration hints for add-watch! and remove-watch! in:\n{watch_combined}"
  );

  // 2. Postfix `m.:a` on Map emits `E_REMOVED_SYNTAX` with migration hint.
  let tag_snapshot = tmp.path().join("removed_tag_access.cirru");
  write_snapshot(
    &tag_snapshot,
    r#"{} (:package |removed-tag-access)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.tag/main!) (:mode :native) (:reload-fn 'demo.tag/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.tag
    %{} 'FileEntry
      :defs $ {}
        'use-map-shorthand $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn use-map-shorthand (m)
            let
                _ m.:a
              , 0
          :examples $ []
          :schema $ quote $ Fn (Map Tag Number) (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.tag
"#,
  );
  let tag_out = Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("HOME", &home)
    .env("NO_COLOR", "1")
    .env("CALCIT_PROOF_AUDIT", "0")
    .args(["--tips-level", "none", "--check-only", "--all-defs", "--format", "json"])
    .arg(&tag_snapshot)
    .output()
    .expect("run calcit --check-only on removed map tag access");
  let tag_combined = format!(
    "{}\n{}",
    String::from_utf8_lossy(&tag_out.stdout),
    String::from_utf8_lossy(&tag_out.stderr)
  );
  assert!(
    !tag_out.status.success(),
    "removed map .:a shorthand must fail check:\n{tag_combined}"
  );
  assert!(
    tag_combined.contains("E_REMOVED_SYNTAX"),
    "expected E_REMOVED_SYNTAX in:\n{tag_combined}"
  );
  assert!(
    tag_combined.contains(".get m :a") && tag_combined.contains("0.63.0"),
    "expected 0.63.0 migration hint for map .:a in:\n{tag_combined}"
  );

  // 3. Retired `defrecord` emits `E_REMOVED_CORE_FUNCTION` with `defstruct` migration hint.
  let defrecord_snapshot = tmp.path().join("removed_defrecord.cirru");
  write_snapshot(
    &defrecord_snapshot,
    r#"{} (:package |removed-defrecord)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.rec/main!) (:mode :native) (:reload-fn 'demo.rec/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.rec
    %{} 'FileEntry
      :defs $ {}
        'Point $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defrecord Point (:x Number) (:y Number)
          :examples $ []
          :schema $ quote StructDef
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.rec
"#,
  );
  let defrecord_out = Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("HOME", &home)
    .env("NO_COLOR", "1")
    .env("CALCIT_PROOF_AUDIT", "0")
    .args(["--tips-level", "none", "--check-only", "--all-defs", "--format", "json"])
    .arg(&defrecord_snapshot)
    .output()
    .expect("run calcit --check-only on removed defrecord");
  let defrecord_combined = format!(
    "{}\n{}",
    String::from_utf8_lossy(&defrecord_out.stdout),
    String::from_utf8_lossy(&defrecord_out.stderr)
  );
  assert!(
    !defrecord_out.status.success(),
    "removed defrecord must fail check:\n{defrecord_combined}"
  );
  assert!(
    defrecord_combined.contains("E_REMOVED_CORE_FUNCTION"),
    "expected E_REMOVED_CORE_FUNCTION in:\n{defrecord_combined}"
  );
  assert!(
    defrecord_combined.contains("defrecord") && defrecord_combined.contains("defstruct") && defrecord_combined.contains("0.63.0"),
    "expected 0.63.0 defstruct migration hint for defrecord in:\n{defrecord_combined}"
  );
}

#[test]
fn strict_typed_ir_handles_try_catch_spread_codecs_and_escaping_hof_callbacks() {
  let tmp = tempfile::tempdir().expect("tempdir");
  let home = tmp.path().join("home");
  fs::create_dir_all(&home).expect("create home");
  let snapshot = tmp.path().join("calcit.cirru");

  // Exercises:
  // 1. `try` error recovery (`&try-catch`)
  // 2. Spread calls (`&apply-proc` via `&` on `dissoc` and `&list:concat`)
  // 3. `DataShapeGraph` codecs (`parse-cirru-edn-as`, `try-parse-cirru-edn-as`, `decode-map-as`, `encode-map-as`)
  // 4. Escaping closures passed to `calcit.core` HOFs (`map`, `filter-map-kv`, `each` calling `println`)
  //    constructing structs/enums, updating structs, matching enums, and using `Do` blocks + nested lambdas.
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
        'Item $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defstruct Item (:id Number) (:weight Number)
          :schema $ quote StructDef
        'TagVal $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defenum TagVal (:num Number) (:empty)
          :schema $ quote EnumDef
        'compute $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote
            defn compute ()
              let
                  recovered $ match (assert-type (Result :err |boom) (Result Number String))
                    (:ok _) 0
                    (:err msg)
                      if (= msg |boom) 10 0
                  extra-lists $ [] ([] 2) ([] 3)
                  joined $ &list:concat ([] 0) & extra-lists
                  from-spread $ &+ (&list:nth joined 1) (&list:nth joined 2)
                  parsed $ parse-cirru-edn-as "|%{} :Item (:id 2) (:weight 7)" Item
                  encoded $ encode-map-as parsed Item
                  decoded $ decode-map-as encoded Item
                  bad-parse $ match (try-parse-cirru-edn-as "|[] 1 2" Item)
                    (:ok _) 0
                    (:err _) 3
                  items $ map ([] 1 2)
                    fn (n)
                      let
                          base $ Item :id n :weight (&* n 3)
                          bumped $ &struct:with base :weight (&+ (:weight base) 1)
                          wrapped $ TagVal :num (:weight bumped)
                        match wrapped
                          (:num w) w
                          (:empty) 0
                  kept $ filter-map-kv ({} (:k1 4) (:k2 1))
                    fn (k v)
                      if (&> v 2)
                        MapEntryDecision :keep k (&* v 2)
                        MapEntryDecision :drop
                  from-kept $ match (.get kept :k1)
                    (:some v) v
                    (:none) 0
                  sum-items $ &+ (&list:nth items 0) (&list:nth items 1)
                &+ recovered (&+ from-spread (&+ (:weight decoded) (&+ bad-parse (&+ sum-items from-kept))))
          :schema $ quote $ Fn (-> Number)
        'main! $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote
            defn main! ()
              let
                  v $ compute
                each ([] |ok)
                  fn (label)
                    println label v
                    , &unit
                , v
          :schema $ quote $ Fn (-> Number) (:features :io)
        'reload! $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote
            defn reload! () &unit
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'CodeEntry (:doc |) (:examples $ [])
        :code $ quote (ns app.main)
        :schema $ quote Dynamic
"#,
  );

  // Expected: recovered(10) + from-map(5) + decoded.weight(7) + bad-parse(3) + sum-items(4+7=11) + from-kept(8) = 44
  // 1. Legacy Native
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
    "legacy native failed:\nstdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&legacy.stdout),
    String::from_utf8_lossy(&legacy.stderr)
  );
  let legacy_val = parse_took_f64(&String::from_utf8_lossy(&legacy.stdout), &String::from_utf8_lossy(&legacy.stderr));
  assert_eq!(legacy_val, 44.0);

  // 2. Native --strict-typed-ir
  let (ok_flag, stdout_flag, stderr_flag) = run_native_strict_cli(&home, &snapshot, false);
  assert!(
    ok_flag,
    "native --strict-typed-ir failed:\nstdout:\n{stdout_flag}\nstderr:\n{stderr_flag}"
  );
  assert_eq!(parse_took_f64(&stdout_flag, &stderr_flag), legacy_val);
  assert!(stdout_flag.contains("ok 44"), "expected `each`/`println` output in:\n{stdout_flag}");

  // 3. Native CALCIT_NATIVE_TYPED_IR=1
  let (ok_env, stdout_env, stderr_env) = run_native_strict_cli(&home, &snapshot, true);
  assert!(
    ok_env,
    "native CALCIT_NATIVE_TYPED_IR=1 failed:\nstdout:\n{stdout_env}\nstderr:\n{stderr_env}"
  );
  assert_eq!(parse_took_f64(&stdout_env, &stderr_env), legacy_val);
}

#[test]
fn strict_typed_ir_core_parity_spread_postfix_identity_try_recur_and_option_fold() {
  let tmp = tempfile::tempdir().expect("tempdir");
  let home = tmp.path().join("home");
  fs::create_dir_all(&home).expect("create home");
  let snapshot = tmp.path().join("calcit.cirru");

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
        'sum-rest $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote
            defn sum-rest (base xs)
              foldl xs base $ fn (acc x) (&+ acc x)
          :schema $ quote $ Fn Number (List Number) (-> Number)
        'compute $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote
            defn compute ()
              let
                  extras $ [] 2 3 4
                  spread-sum $ sum-rest 1 extras
                  dict $ {} (:a 10)
                  postfix-v $ match (.get dict :a)
                    (:some v) v
                    (:none) 0
                  distinct-none $ if (identical? None None) 0 5
                  loop-val $ loop
                      i 1
                    if (&> i 3) i $ recur (&+ i 1)
                  folded $ (Some 7) .fold
                    fn () 0
                    fn (v) (&+ v 1)
                  empty-check $ if (.empty? (Some 1)) 0 2
                &+ spread-sum (&+ postfix-v (&+ distinct-none (&+ loop-val (&+ folded empty-check))))
          :schema $ quote $ Fn (-> Number)
        'main! $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote
            defn main! () (compute)
          :schema $ quote $ Fn (-> Number)
        'reload! $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote
            defn reload! () &unit
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'CodeEntry (:doc |) (:examples $ [])
        :code $ quote (ns app.main)
        :schema $ quote Dynamic
"#,
  );

  // Expected: spread-sum(10) + postfix-v(10) + distinct-none(5) + loop-val(4) + folded(8) + empty-check(2) = 39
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
    "legacy native failed:\nstdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&legacy.stdout),
    String::from_utf8_lossy(&legacy.stderr)
  );
  let legacy_val = parse_took_f64(&String::from_utf8_lossy(&legacy.stdout), &String::from_utf8_lossy(&legacy.stderr));
  assert_eq!(legacy_val, 39.0);

  let (ok_flag, stdout_flag, stderr_flag) = run_native_strict_cli(&home, &snapshot, false);
  assert!(
    ok_flag,
    "native --strict-typed-ir failed:\nstdout:\n{stdout_flag}\nstderr:\n{stderr_flag}"
  );
  assert_eq!(parse_took_f64(&stdout_flag, &stderr_flag), legacy_val);

  let (ok_env, stdout_env, stderr_env) = run_native_strict_cli(&home, &snapshot, true);
  assert!(
    ok_env,
    "native CALCIT_NATIVE_TYPED_IR=1 failed:\nstdout:\n{stdout_env}\nstderr:\n{stderr_env}"
  );
  assert_eq!(parse_took_f64(&stdout_env, &stderr_env), legacy_val);
}

#[test]
fn default_native_executes_static_core_via_typed_ir_and_supports_opt_out() {
  let tmp = tempfile::tempdir().expect("tempdir");
  let home = tmp.path().join("home");
  fs::create_dir_all(&home).expect("create home");
  let snapshot = tmp.path().join("calcit.cirru");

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
        'add-pair $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote
            defn add-pair (a b) (&+ a b)
          :schema $ quote $ Fn Number Number (-> Number)
        'main! $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote
            defn main! () (add-pair 19 23)
          :schema $ quote $ Fn (-> Number)
        'reload! $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote
            defn reload! () &unit
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'CodeEntry (:doc |) (:examples $ [])
        :code $ quote (ns app.main)
        :schema $ quote Dynamic
"#,
  );

  // 1. Default mode (no --strict-typed-ir, no CALCIT_NATIVE_TYPED_IR) runs Static-Core via typed_ir_eval.
  let default_run = Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("HOME", &home)
    .env("NO_COLOR", "1")
    .env("CALCIT_PROOF_AUDIT", "0")
    .env_remove("CALCIT_NATIVE_TYPED_IR")
    .args(["--tips-level", "none", "--verbose"])
    .arg(&snapshot)
    .output()
    .expect("run default native");
  let default_stdout = String::from_utf8_lossy(&default_run.stdout);
  let default_stderr = String::from_utf8_lossy(&default_run.stderr);
  assert!(
    default_run.status.success(),
    "default native failed:\nstdout:\n{default_stdout}\nstderr:\n{default_stderr}"
  );
  assert_eq!(parse_took_f64(&default_stdout, &default_stderr), 42.0);
  assert!(
    default_stderr.contains("native execution: typed-ir (default static-core) for `app.main/main!`"),
    "expected default native to execute via typed-ir, got stderr:\n{default_stderr}"
  );

  // 2. Default `calcit eval` on a Static-Core snippet also runs via typed_ir_eval.
  let eval_run = Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("HOME", &home)
    .env("NO_COLOR", "1")
    .env("CALCIT_PROOF_AUDIT", "0")
    .env_remove("CALCIT_NATIVE_TYPED_IR")
    .args(["--tips-level", "none", "--verbose", "eval", "&+ 20 22"])
    .output()
    .expect("run default eval");
  let eval_stdout = String::from_utf8_lossy(&eval_run.stdout);
  let eval_stderr = String::from_utf8_lossy(&eval_run.stderr);
  assert!(
    eval_run.status.success(),
    "default calcit eval failed:\nstdout:\n{eval_stdout}\nstderr:\n{eval_stderr}"
  );
  assert_eq!(parse_took_f64(&eval_stdout, &eval_stderr), 42.0);
  assert!(
    eval_stderr.contains("native execution: typed-ir (default static-core)"),
    "expected default calcit eval to execute via typed-ir, got stderr:\n{eval_stderr}"
  );

  // 3. CALCIT_NATIVE_TYPED_IR=0 opts out cleanly to legacy AST evaluator.
  let disabled_run = Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("HOME", &home)
    .env("NO_COLOR", "1")
    .env("CALCIT_PROOF_AUDIT", "0")
    .env("CALCIT_NATIVE_TYPED_IR", "0")
    .args(["--tips-level", "none", "--verbose"])
    .arg(&snapshot)
    .output()
    .expect("run native with CALCIT_NATIVE_TYPED_IR=0");
  let disabled_stdout = String::from_utf8_lossy(&disabled_run.stdout);
  let disabled_stderr = String::from_utf8_lossy(&disabled_run.stderr);
  assert!(
    disabled_run.status.success(),
    "CALCIT_NATIVE_TYPED_IR=0 failed:\nstdout:\n{disabled_stdout}\nstderr:\n{disabled_stderr}"
  );
  assert_eq!(parse_took_f64(&disabled_stdout, &disabled_stderr), 42.0);
  assert!(
    disabled_stderr.contains("native execution: legacy-ast (disabled via CALCIT_NATIVE_TYPED_IR=0) for `app.main/main!`"),
    "expected CALCIT_NATIVE_TYPED_IR=0 to select legacy-ast, got stderr:\n{disabled_stderr}"
  );

  // 4. Explicit --strict-typed-ir takes precedence over CALCIT_NATIVE_TYPED_IR=0.
  let override_run = Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("HOME", &home)
    .env("NO_COLOR", "1")
    .env("CALCIT_PROOF_AUDIT", "0")
    .env("CALCIT_NATIVE_TYPED_IR", "0")
    .args(["--tips-level", "none", "--verbose", "--strict-typed-ir"])
    .arg(&snapshot)
    .output()
    .expect("run native with --strict-typed-ir overriding CALCIT_NATIVE_TYPED_IR=0");
  let override_stdout = String::from_utf8_lossy(&override_run.stdout);
  let override_stderr = String::from_utf8_lossy(&override_run.stderr);
  assert!(
    override_run.status.success(),
    "--strict-typed-ir override failed:\nstdout:\n{override_stdout}\nstderr:\n{override_stderr}"
  );
  assert_eq!(parse_took_f64(&override_stdout, &override_stderr), 42.0);
  assert!(
    override_stderr.contains("native execution: typed-ir (strict) for `app.main/main!`"),
    "expected --strict-typed-ir to override CALCIT_NATIVE_TYPED_IR=0, got stderr:\n{override_stderr}"
  );
}

#[test]
fn default_native_falls_back_cleanly_on_open_dynamic_without_double_side_effects() {
  let tmp = tempfile::tempdir().expect("tempdir");
  let home = tmp.path().join("home");
  fs::create_dir_all(&home).expect("create home");
  let snapshot = tmp.path().join("calcit.cirru");

  // Side effect occurs BEFORE touching the open-dynamic helper; fallback must happen
  // during pre-execution verification so `SIDE_EFFECT_ONCE` prints exactly once.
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
        'main! $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote
            defn main! ()
              println |SIDE_EFFECT_ONCE
              let
                  _v $ id-open 42
                , 42
          :schema $ quote $ Fn (-> Number) (:features :io)
        'reload! $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote
            defn reload! () &unit
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'CodeEntry (:doc |) (:examples $ [])
        :code $ quote (ns app.main)
        :schema $ quote Dynamic
"#,
  );

  // 1. Default mode falls back transparently to legacy AST without duplicating side effects.
  let default_run = Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("HOME", &home)
    .env("NO_COLOR", "1")
    .env("CALCIT_PROOF_AUDIT", "0")
    .env_remove("CALCIT_NATIVE_TYPED_IR")
    .args(["--tips-level", "none", "--verbose"])
    .arg(&snapshot)
    .output()
    .expect("run default native on open-dynamic program");
  let default_stdout = String::from_utf8_lossy(&default_run.stdout);
  let default_stderr = String::from_utf8_lossy(&default_run.stderr);
  assert!(
    default_run.status.success(),
    "default native must fall back cleanly on open-dynamic program:\nstdout:\n{default_stdout}\nstderr:\n{default_stderr}"
  );
  assert_eq!(parse_took_f64(&default_stdout, &default_stderr), 42.0);
  assert_eq!(
    default_stdout.matches("SIDE_EFFECT_ONCE").count(),
    1,
    "side effect must execute exactly once on fallback:\nstdout:\n{default_stdout}"
  );
  assert!(
    default_stderr.contains("native execution: legacy-ast (fallback for `app.main/main!`"),
    "expected fallback trace in verbose stderr:\n{default_stderr}"
  );

  // 2. --strict-typed-ir still hard-fails before executing side effects.
  let strict_run = Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("HOME", &home)
    .env("NO_COLOR", "1")
    .env("CALCIT_PROOF_AUDIT", "0")
    .env_remove("CALCIT_NATIVE_TYPED_IR")
    .args(["--tips-level", "none", "--strict-typed-ir"])
    .arg(&snapshot)
    .output()
    .expect("run strict native on open-dynamic program");
  let strict_stdout = String::from_utf8_lossy(&strict_run.stdout);
  let strict_stderr = String::from_utf8_lossy(&strict_run.stderr);
  assert!(
    !strict_run.status.success(),
    "--strict-typed-ir must hard-fail on open-dynamic program:\nstdout:\n{strict_stdout}\nstderr:\n{strict_stderr}"
  );
  assert_eq!(
    strict_stdout.matches("SIDE_EFFECT_ONCE").count(),
    0,
    "strict mode must fail before executing side effects:\nstdout:\n{strict_stdout}"
  );
  assert!(
    strict_stderr.contains("Native strict Typed Core IR") && strict_stderr.contains("dynamic-leakage"),
    "expected Native strict Typed Core IR dynamic-leakage diagnostic in strict stderr:\n{strict_stderr}"
  );

  // 3. CALCIT_NATIVE_TYPED_IR=0 bypasses Typed Core IR directly and executes side effects once.
  let opt_out_run = Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("HOME", &home)
    .env("NO_COLOR", "1")
    .env("CALCIT_PROOF_AUDIT", "0")
    .env("CALCIT_NATIVE_TYPED_IR", "0")
    .args(["--tips-level", "none", "--verbose"])
    .arg(&snapshot)
    .output()
    .expect("run opt-out native on open-dynamic program");
  let opt_out_stdout = String::from_utf8_lossy(&opt_out_run.stdout);
  let opt_out_stderr = String::from_utf8_lossy(&opt_out_run.stderr);
  assert!(
    opt_out_run.status.success(),
    "CALCIT_NATIVE_TYPED_IR=0 failed on open-dynamic program:\nstdout:\n{opt_out_stdout}\nstderr:\n{opt_out_stderr}"
  );
  assert_eq!(parse_took_f64(&opt_out_stdout, &opt_out_stderr), 42.0);
  assert_eq!(
    opt_out_stdout.matches("SIDE_EFFECT_ONCE").count(),
    1,
    "side effect must execute exactly once under CALCIT_NATIVE_TYPED_IR=0:\nstdout:\n{opt_out_stdout}"
  );
  assert!(
    opt_out_stderr.contains("native execution: legacy-ast (disabled via CALCIT_NATIVE_TYPED_IR=0)"),
    "expected disabled trace in verbose stderr:\n{opt_out_stderr}"
  );
}

#[test]
fn retired_runtime_eval_rejected_across_backends_while_eval_cli_works() {
  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp.path();
  let home = root.join("home");
  fs::create_dir_all(&home).expect("create temp home");
  let snapshot = root.join("calcit.cirru");
  fs::write(
    &snapshot,
    r#"{} (:about "|retired runtime eval test") (:package |app)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/reload!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'app.main $ %{} 'FileEntry
      :defs $ {}
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            eval $ quote 1
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'reload! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.main
"#,
  )
  .expect("write snapshot");

  // 1. The `calcit eval` CLI subcommand compiles and runs normal snippets.
  let cli_ok = Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("HOME", &home)
    .env("NO_COLOR", "1")
    .args(["--tips-level", "none", "eval", "&+ 20 22"])
    .output()
    .expect("run calcit eval CLI smoke");
  let cli_ok_stdout = String::from_utf8_lossy(&cli_ok.stdout);
  let cli_ok_stderr = String::from_utf8_lossy(&cli_ok.stderr);
  assert!(
    cli_ok.status.success(),
    "calcit eval CLI subcommand must keep working:\nstdout:\n{cli_ok_stdout}\nstderr:\n{cli_ok_stderr}"
  );
  assert_eq!(parse_took_f64(&cli_ok_stdout, &cli_ok_stderr), 42.0);

  // 2. Runtime `(eval ...)` inside `calcit eval` fails with E_REMOVED_SYNTAX.
  let cli_bad = Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("HOME", &home)
    .env("NO_COLOR", "1")
    .args(["--tips-level", "none", "eval", "eval (quote 1)"])
    .output()
    .expect("run calcit eval with runtime eval syntax");
  let cli_bad_combined = format!(
    "{}\n{}",
    String::from_utf8_lossy(&cli_bad.stdout),
    String::from_utf8_lossy(&cli_bad.stderr)
  );
  assert!(
    !cli_bad.status.success() && cli_bad_combined.contains("E_REMOVED_SYNTAX"),
    "expected E_REMOVED_SYNTAX for runtime eval inside `calcit eval`, got:\n{cli_bad_combined}"
  );

  // 3. Native check-only, JS, WASM, and WASI all reject runtime `(eval ...)` with E_REMOVED_SYNTAX.
  let js_out = root.join("js-out");
  let wasm_out = root.join("app.wasm");
  let wasi_out = root.join("app-wasi.wasm");
  let backend_cases: &[(&str, Vec<String>)] = &[
    ("native", vec!["--check-only".to_owned()]),
    ("js", vec!["js".to_owned(), "--emit-path".to_owned(), js_out.display().to_string()]),
    ("wasm", vec!["wasm".to_owned(), "-o".to_owned(), wasm_out.display().to_string()]),
    ("wasi", vec!["wasi".to_owned(), "-o".to_owned(), wasi_out.display().to_string()]),
  ];
  for (label, extra_args) in backend_cases {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_calcit"));
    cmd
      .env("HOME", &home)
      .env("NO_COLOR", "1")
      .arg("--tips-level")
      .arg("none")
      .arg(&snapshot);
    for arg in extra_args {
      cmd.arg(arg);
    }
    let out = cmd.output().unwrap_or_else(|e| panic!("run {label} backend: {e}"));
    let combined = format!("{}\n{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(
      !out.status.success() && combined.contains("E_REMOVED_SYNTAX"),
      "{label} backend must reject runtime `(eval ...)` with E_REMOVED_SYNTAX, got:\n{combined}"
    );
  }
}
