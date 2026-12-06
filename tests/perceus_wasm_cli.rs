#![cfg(feature = "wasm")]

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use wasmtime::{Engine, Instance, Module, Store};

fn run_calcit(home: &Path, args: &[&str]) -> Output {
  Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("HOME", home)
    .env("NO_COLOR", "1")
    .args(["--tips-level", "none"])
    .args(args)
    .output()
    .expect("Calcit CLI should run")
}

struct WasmRunStats {
  result: f64,
  live_allocs: i32,
  total_allocs: i32,
  reuse_hits: i32,
}

fn execute_perceus_wasm(wasm_bytes: &[u8]) -> WasmRunStats {
  let engine = Engine::default();
  let module = Module::new(&engine, wasm_bytes).expect("compile Perceus .wasm module in wasmtime");
  let mut store = Store::new(&engine, ());
  let instance = Instance::new(&mut store, &module, &[]).expect("instantiate standalone Perceus .wasm module");

  let result = instance
    .get_typed_func::<(), f64>(&mut store, "main")
    .expect("exported main () -> f64")
    .call(&mut store, ())
    .expect("execute main");
  let live_allocs = instance
    .get_typed_func::<(), i32>(&mut store, "__perceus_live_allocs")
    .expect("exported __perceus_live_allocs")
    .call(&mut store, ())
    .expect("read __perceus_live_allocs");
  let total_allocs = instance
    .get_typed_func::<(), i32>(&mut store, "__perceus_total_allocs")
    .expect("exported __perceus_total_allocs")
    .call(&mut store, ())
    .expect("read __perceus_total_allocs");
  let reuse_hits = instance
    .get_typed_func::<(), i32>(&mut store, "__perceus_reuse_hits")
    .expect("exported __perceus_reuse_hits")
    .call(&mut store, ())
    .expect("read __perceus_reuse_hits");

  WasmRunStats {
    result,
    live_allocs,
    total_allocs,
    reuse_hits,
  }
}

#[test]
fn cli_wasm_perceus_emits_closures_maps_sets_and_executes_with_zero_leaks() {
  let root = tempfile::tempdir().expect("create temp workspace");
  let snapshot_path = root.path().join("calcit.cirru");
  let emit_dir = root.path().join("wasm-out");
  let custom_out = root.path().join("dist").join("app.wasm");

  let snapshot = r#"{} (:package |perceus-wasm-cli-e2e)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.main/main!) (:mode :native) (:reload-fn 'demo.main/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'demo.domain $ %{} 'FileEntry
      :defs $ {}
        'User $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct User (:name String) (:score Number)
          :examples $ []
          :schema nil
        'make-tagger $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn make-tagger (prefix bonus-tags)
            fn (scale)
              hint-fn $ Fn Number (-> (Fn User (-> User)))
              fn (u)
                hint-fn $ Fn User (-> User)
                User :name (&str:concat prefix (:name u)) :score (&+ (&* (:score u) scale) (count bonus-tags))
          :examples $ []
          :schema $ quote $ Fn String (List String) (-> (Fn Number (-> (Fn User (-> User)))))
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.domain
    'demo.main $ %{} 'FileEntry
      :defs $ {}
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                tagger-factory $ make-tagger (&str:concat |team: |) ([] |core |wasm)
                promote $ tagger-factory 2
                _unused $ tagger-factory 9
                raw-users $ []
                  User :name |ada :score 10
                  User :name |bob :score 4
                  User :name |cy :score 9
                promoted $ map raw-users promote
                seniors $ filter promoted $ fn (u)
                  hint-fn $ Fn User (-> Bool)
                  &>= (:score u) 20
                senior-sum $ reduce seniors 0 $ fn (acc u)
                  hint-fn $ Fn Number User (-> Number)
                  &+ acc (&+ (:score u) (&str:count (:name u)))
                m0 $ &{}
                m1 $ .assoc (assoc m0 |ada (User :name |Ada :score 10)) |bob (User :name |Bob :score 20)
                m2 $ .assoc (assoc m1 |bob (User :name |Bob2 :score 25)) |cy (User :name |Cy :score 30)
                m-shared $ dissoc m2 |ada
                m2-ada $ match (.get m2 |ada)
                  (:some u) (:score u)
                  (:none) -100
                shared-bob $ match (get m-shared |bob)
                  (:some u) (:score u)
                  (:none) -100
                s0 $ #{} |ada |bob |ada
                s1 $ include (.include s0 |cy) |bob
                s-shared $ exclude s1 |ada
                set-score $ if (and (= s-shared (#{} |cy |bob)) (contains? s1 |ada)) 15 0
              &+
                &+ senior-sum (&+ m2-ada shared-bob)
                &+ (&+ (count m-shared) (.len s-shared)) set-score
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.main
          :require
            demo.domain :refer $ User make-tagger
"#;

  fs::write(&snapshot_path, snapshot).expect("write snapshot");
  let snap_arg = snapshot_path.to_str().expect("utf8 path");
  let emit_arg = emit_dir.to_str().expect("utf8 emit dir");
  let custom_arg = custom_out.to_str().expect("utf8 custom out");

  // 1. `--check-only` validates without writing `program.wasm`.
  let check_out = run_calcit(
    root.path(),
    &[snap_arg, "wasm", "--perceus", "--check-only", "--emit-path", emit_arg],
  );
  assert!(
    check_out.status.success(),
    "check-only failed:\nstdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&check_out.stdout),
    String::from_utf8_lossy(&check_out.stderr)
  );
  assert!(!emit_dir.join("program.wasm").exists(), "--check-only must not write program.wasm");

  // 2. `--emit-path` writes standalone `program.wasm`.
  let emit_out = run_calcit(root.path(), &[snap_arg, "wasm", "--perceus", "--emit-path", emit_arg]);
  assert!(
    emit_out.status.success(),
    "emit-path failed:\nstdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&emit_out.stdout),
    String::from_utf8_lossy(&emit_out.stderr)
  );
  let program_wasm = fs::read(emit_dir.join("program.wasm")).expect("read emitted program.wasm");
  let stats = execute_perceus_wasm(&program_wasm);

  // promoted: ("team:ada", 22), ("team:bob", 10), ("team:cy", 20)
  // seniors (>= 20): ("team:ada", len 8, score 22 -> 30) + ("team:cy", len 7, score 20 -> 27) => senior-sum = 57
  // m2-ada = 10, shared-bob = 25, count(m-shared) = 2, .len(s-shared) = 2, set-score = 15
  // total = 57 + 10 + 25 + 2 + 2 + 15 = 111
  assert_eq!(stats.result, 111.0);
  assert!(stats.total_allocs > 0, "expected heap allocations during execution");
  assert!(
    stats.reuse_hits > 0,
    "expected rc == 1 collection reuse hits, got {}",
    stats.reuse_hits
  );
  assert_eq!(
    stats.live_allocs, 0,
    "expected zero leaked allocations at exit, got {}",
    stats.live_allocs
  );

  // 3. `calcit wasm <snapshot> --perceus -o <file.wasm>` also works and emits identical semantics.
  let out_flag_res = run_calcit(root.path(), &["wasm", snap_arg, "--perceus", "-o", custom_arg]);
  assert!(
    out_flag_res.status.success(),
    "wasm -o failed:\nstdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&out_flag_res.stdout),
    String::from_utf8_lossy(&out_flag_res.stderr)
  );
  let custom_wasm = fs::read(&custom_out).expect("read custom -o wasm");
  let custom_stats = execute_perceus_wasm(&custom_wasm);
  assert_eq!(custom_stats.result, 111.0);
  assert_eq!(custom_stats.live_allocs, 0);
}

#[test]
fn cli_wasm_perceus_reports_clear_errors_for_unsupported_host_constructs() {
  let root = tempfile::tempdir().expect("create temp workspace");

  // Case 1: `:js-ffi` host boundary construct rejected by Core Lint before codegen.
  let js_snap_path = root.path().join("js_host.cirru");
  let js_out_file = root.path().join("js_host.wasm");
  let js_snapshot = r#"{} (:package |perceus-wasm-js-reject)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.host/main!) (:mode :js) (:reload-fn 'demo.host/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.host
    %{} 'FileEntry
      :defs $ {}
        'HostBox $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defexternal HostBox
            .-id $ Fn (-> Number)
          :examples $ []
          :schema nil
        'use-host $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn use-host (raw)
            match (try-js-cast raw HostBox)
              (:some _) 1
              (:none) 0
          :examples $ []
          :schema $ quote $ Fn JsObject (-> Number) (:features :js-ffi)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.host
"#;
  fs::write(&js_snap_path, js_snapshot).expect("write js host snapshot");
  let out1 = run_calcit(
    root.path(),
    &[
      js_snap_path.to_str().expect("utf8"),
      "wasm",
      "--perceus",
      "-o",
      js_out_file.to_str().expect("utf8"),
    ],
  );
  assert!(!out1.status.success(), "expected :js-ffi snapshot to fail --perceus");
  let stderr1 = String::from_utf8_lossy(&out1.stderr);
  assert!(
    stderr1.contains("calcit wasm --perceus") && stderr1.contains("js-host-boundary"),
    "expected clear js-host-boundary error message, got stderr:\n{stderr1}"
  );
  assert!(!js_out_file.exists(), "failed build must not write .wasm artifact");

  // Case 2: Unsupported host effect proc (`println`) rejected cleanly by Perceus WASM codegen.
  let io_snap_path = root.path().join("io_host.cirru");
  let io_out_file = root.path().join("io_host.wasm");
  let io_snapshot = r#"{} (:package |perceus-wasm-io-reject)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.io/main!) (:mode :native) (:reload-fn 'demo.io/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.io
    %{} 'FileEntry
      :defs $ {}
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            do
              println |hello-host
              , 42
          :examples $ []
          :schema $ quote $ Fn (-> Number) (:features :io)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.io
"#;
  fs::write(&io_snap_path, io_snapshot).expect("write io host snapshot");
  let out2 = run_calcit(
    root.path(),
    &[
      io_snap_path.to_str().expect("utf8"),
      "wasm",
      "--perceus",
      "-o",
      io_out_file.to_str().expect("utf8"),
    ],
  );
  assert!(!out2.status.success(), "expected host println snapshot to fail --perceus");
  let stderr2 = String::from_utf8_lossy(&out2.stderr);
  assert!(
    stderr2.contains("calcit wasm --perceus") && stderr2.contains("println"),
    "expected clear unsupported host proc error mentioning `println`, got stderr:\n{stderr2}"
  );
  assert!(!io_out_file.exists(), "failed build must not write .wasm artifact");

  // Case 3: Statically typed builtin proc unsupported by Perceus linear-memory codegen (`sin`).
  let math_snap_path = root.path().join("math_unimpl.cirru");
  let math_out_file = root.path().join("math_unimpl.wasm");
  let math_snapshot = r#"{} (:package |perceus-wasm-proc-reject)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.math/main!) (:mode :native) (:reload-fn 'demo.math/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.math
    %{} 'FileEntry
      :defs $ {}
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () (sin 1.0)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.math
"#;
  fs::write(&math_snap_path, math_snapshot).expect("write math snapshot");
  let out_math = run_calcit(
    root.path(),
    &[
      math_snap_path.to_str().expect("utf8"),
      "wasm",
      "--perceus",
      "-o",
      math_out_file.to_str().expect("utf8"),
    ],
  );
  assert!(!out_math.status.success(), "expected unsupported proc snapshot to fail --perceus");
  let stderr_math = String::from_utf8_lossy(&out_math.stderr);
  assert!(
    stderr_math.contains("calcit wasm --perceus failed") && stderr_math.contains("sin"),
    "expected clear Perceus codegen error mentioning `sin`, got stderr:\n{stderr_math}"
  );
  assert!(!math_out_file.exists(), "failed build must not write .wasm artifact");

  // Case 3: `--boundary component` rejected cleanly.
  let out3 = run_calcit(
    root.path(),
    &[io_snap_path.to_str().expect("utf8"), "wasm", "--perceus", "--boundary", "component"],
  );
  assert!(!out3.status.success());
  let stderr3 = String::from_utf8_lossy(&out3.stderr);
  assert!(
    stderr3.contains("--boundary native"),
    "expected boundary error message, got stderr:\n{stderr3}"
  );
}
