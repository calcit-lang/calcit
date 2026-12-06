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

#[test]
fn cli_wasm_perceus_any_box_downcast_aliases_and_equality_zero_leaks() {
  let root = tempfile::tempdir().expect("create temp workspace");
  let snapshot_path = root.path().join("any_cli.cirru");
  let out_wasm = root.path().join("any_cli.wasm");

  let snapshot = r#"{} (:package |perceus-wasm-cli-any)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.any/main!) (:mode :native) (:reload-fn 'demo.any/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.any
    %{} 'FileEntry
      :defs $ {}
        'Score $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftype Score Number
          :examples $ []
          :schema nil
        'Profile $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Profile (:handle String) (:points Score)
          :examples $ []
          :schema nil
        'box-score $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn box-score (s)
            any:box s
          :examples $ []
          :schema $ quote $ Fn Score (-> Any)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                a-num $ box-score 30
                a-str $ any:box (&str:concat |al |pha)
                a-prof $ any:box (Profile :handle (&str:concat |ad |a) :points 19)
                a-prof-same $ any:box (Profile :handle |ada :points 19)
                ok-num $ match (any:downcast a-num Number)
                  (:some n) n
                  (:none) -100
                miss-num $ match (any:downcast a-str Number)
                  (:some n) n
                  (:none) 4
                ok-str $ match (any:downcast a-str String)
                  (:some s) (&str:count s)
                  (:none) -100
                miss-prof $ match (any:downcast a-prof String)
                  (:some s) (&str:count s)
                  (:none) 6
                ok-prof $ match (any:downcast a-prof Profile)
                  (:some p) (&+ (:points p) (&str:count (:handle p)))
                  (:none) -100
                eq-ok $ if (and (&= a-prof a-prof-same) (not (&= a-num a-str))) 8 0
              &+ ok-num
                &+ miss-num
                  &+ ok-str
                    &+ miss-prof (&+ ok-prof eq-ok)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.any
"#;
  fs::write(&snapshot_path, snapshot).expect("write any snapshot");

  let out = run_calcit(
    root.path(),
    &[
      snapshot_path.to_str().expect("utf8"),
      "wasm",
      "--perceus",
      "-o",
      out_wasm.to_str().expect("utf8"),
    ],
  );
  assert!(
    out.status.success(),
    "calcit wasm --perceus on Any failed:\nstdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&out.stdout),
    String::from_utf8_lossy(&out.stderr)
  );

  let stats = execute_perceus_wasm(&fs::read(&out_wasm).expect("read any_cli.wasm"));
  // 30 + 4 + 5 + 6 + (19 + 3) + 8 = 75
  assert_eq!(stats.result, 75.0);
  assert_eq!(stats.live_allocs, 0, "Any CLI run must leave zero live_allocs");
}

#[test]
fn cli_wasm_perceus_dyn_trait_heterogeneous_list_dispatch_zero_leaks() {
  let root = tempfile::tempdir().expect("create temp workspace");
  let snapshot_path = root.path().join("dyn_cli.cirru");
  let out_wasm = root.path().join("dyn_cli.wasm");

  let snapshot = r#"{} (:package |perceus-wasm-cli-dyn)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.dyn/main!) (:mode :native) (:reload-fn 'demo.dyn/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.dyn
    %{} 'FileEntry
      :defs $ {}
        'Widget $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait Widget
            .weight $ Fn Self Number (-> Number)
            .label $ Fn Self (-> String)
          :examples $ []
          :schema nil
        'Button $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Button (:caption String) (:pad Number) (:impls Widget)
          :examples $ []
          :schema nil
        'Button:Widget $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl Button Widget
            .weight $ fn (self mult)
              hint-fn $ Fn Button Number (-> Number)
              &+ (&* (:pad self) mult) (&str:count (:caption self))
            .label $ fn (self)
              hint-fn $ Fn Button (-> String)
              &str:concat |btn: (:caption self)
          :examples $ []
          :schema nil
        'Chip $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum Chip (:named String) (:num Number) (:impls Widget)
          :examples $ []
          :schema nil
        'Chip:Widget $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl Chip Widget
            .weight $ fn (self mult)
              hint-fn $ Fn Chip Number (-> Number)
              match self
                (:named s) (&* (&str:count s) mult)
                (:num n) (&+ n mult)
            .label $ fn (self)
              hint-fn $ Fn Chip (-> String)
              match self
                (:named s) s
                (:num n) (str n)
          :examples $ []
          :schema nil
        'score-widgets $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn score-widgets (xs)
            foldl xs 0 $ fn (acc w)
              hint-fn $ Fn Number (Dyn Widget) (-> Number)
              &+ acc (&+ (.weight w 3) (&str:count (&trait-call Widget :label w)))
          :examples $ []
          :schema $ quote $ Fn (List (Dyn Widget)) (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                b $ Button :caption (&str:concat |sa |ve) :pad 4
                c1 $ Chip :named (&str:concat |ta |g)
                c2 $ Chip :num 15
                widgets $ [] (dyn:box b Widget) (dyn:box c1 Widget) (dyn:box c2 Widget)
              score-widgets widgets
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.dyn
"#;
  fs::write(&snapshot_path, snapshot).expect("write dyn snapshot");

  let out = run_calcit(
    root.path(),
    &[
      snapshot_path.to_str().expect("utf8"),
      "wasm",
      "--perceus",
      "-o",
      out_wasm.to_str().expect("utf8"),
    ],
  );
  assert!(
    out.status.success(),
    "calcit wasm --perceus on dyn Trait failed:\nstdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&out.stdout),
    String::from_utf8_lossy(&out.stderr)
  );

  let stats = execute_perceus_wasm(&fs::read(&out_wasm).expect("read dyn_cli.wasm"));
  // b: weight = 4*3 + 4 = 16, label = "btn:save" (8) => 24
  // c1: weight = 3*3 = 9, label = "tag" (3) => 12
  // c2: weight = 15 + 3 = 18, label = "15" (2) => 20
  // total = 24 + 12 + 20 = 56
  assert_eq!(stats.result, 56.0);
  assert_eq!(stats.live_allocs, 0, "dyn Trait CLI run must leave zero live_allocs");
}

#[test]
fn cli_wasi_perceus_executes_stdio_in_wasmtime_with_zero_leaks() {
  use std::sync::{Arc, Mutex};
  use wasmtime::{Caller, Linker};

  let root = tempfile::tempdir().expect("create temp workspace");
  let snapshot_path = root.path().join("wasi_perceus.cirru");
  let out_wasm = root.path().join("dist").join("wasi_app.wasm");

  let snapshot = r#"{} (:package |perceus-wasi-cli-e2e)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.wasi/main!) (:mode :native) (:reload-fn 'demo.wasi/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.wasi
    %{} 'FileEntry
      :defs $ {}
        'Greeter $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait Greeter
            .greet $ Fn Self (-> String)
          :examples $ []
          :schema nil
        'Person $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Person (:name String) (:age Number) (:impls Greeter)
          :examples $ []
          :schema nil
        'Person:Greeter $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl Person Greeter
            .greet $ fn (self)
              hint-fn $ Fn Person (-> String)
              str (:name self) |: (:age self)
          :examples $ []
          :schema nil
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                g $ dyn:box (Person :name |Ada :age 36) Greeter
                boxed $ any:box (.greet g)
                line $ match (any:downcast boxed String)
                  (:some s) s
                  (:none) |missing
              do
                println |hello line true :done
                eprintln |stderr-ok 42
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.wasi
"#;
  fs::write(&snapshot_path, snapshot).expect("write wasi_perceus snapshot");

  // 1. `--check-only` validates cleanly without writing artifact.
  let check_out = run_calcit(
    root.path(),
    &[
      snapshot_path.to_str().expect("utf8"),
      "wasi",
      "--perceus",
      "--check-only",
      "-o",
      out_wasm.to_str().expect("utf8"),
    ],
  );
  assert!(
    check_out.status.success(),
    "calcit wasi --perceus --check-only failed:\n{}",
    String::from_utf8_lossy(&check_out.stderr)
  );
  assert!(!out_wasm.exists());

  // 2. Explicit `--boundary component` on `wasi --perceus` is rejected cleanly.
  let bad_boundary = run_calcit(
    root.path(),
    &[
      snapshot_path.to_str().expect("utf8"),
      "wasi",
      "--perceus",
      "--boundary",
      "component",
    ],
  );
  assert!(!bad_boundary.status.success());
  assert!(String::from_utf8_lossy(&bad_boundary.stderr).contains("--boundary component"));

  // 3. Emit standalone WASI Preview 1 command module.
  let build_out = run_calcit(
    root.path(),
    &[
      snapshot_path.to_str().expect("utf8"),
      "wasi",
      "--perceus",
      "-o",
      out_wasm.to_str().expect("utf8"),
    ],
  );
  assert!(
    build_out.status.success(),
    "calcit wasi --perceus failed:\nstdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&build_out.stdout),
    String::from_utf8_lossy(&build_out.stderr)
  );
  let wasm_bytes = fs::read(&out_wasm).expect("read emitted wasi_app.wasm");

  // 4. Execute `_start` in embedded Wasmtime with fd_write capture and assert `live_allocs == 0`.
  let stdout_buf: Arc<Mutex<Vec<u8>>> = Arc::new(Mutex::new(Vec::new()));
  let stderr_buf: Arc<Mutex<Vec<u8>>> = Arc::new(Mutex::new(Vec::new()));
  let out_cap = stdout_buf.clone();
  let err_cap = stderr_buf.clone();

  let engine = Engine::default();
  let module = Module::new(&engine, &wasm_bytes).expect("compile WASI Perceus module");
  let mut linker = Linker::new(&engine);
  linker
    .func_wrap(
      "wasi_snapshot_preview1",
      "fd_write",
      move |mut caller: Caller<'_, ()>, fd: i32, iovs_ptr: i32, iovs_len: i32, nwritten_ptr: i32| -> i32 {
        let mem = caller.get_export("memory").and_then(|e| e.into_memory()).expect("memory");
        let mut total = 0u32;
        for i in 0..(iovs_len as usize) {
          let base = (iovs_ptr as usize) + i * 8;
          let data = mem.data(&caller);
          let ptr = u32::from_le_bytes(data[base..base + 4].try_into().unwrap()) as usize;
          let len = u32::from_le_bytes(data[base + 4..base + 8].try_into().unwrap()) as usize;
          let slice = data[ptr..ptr + len].to_vec();
          if fd == 1 {
            out_cap.lock().unwrap().extend_from_slice(&slice);
          } else if fd == 2 {
            err_cap.lock().unwrap().extend_from_slice(&slice);
          }
          total += len as u32;
        }
        mem.data_mut(&mut caller)[nwritten_ptr as usize..(nwritten_ptr as usize) + 4].copy_from_slice(&total.to_le_bytes());
        0
      },
    )
    .expect("bind fd_write");

  let mut store = Store::new(&engine, ());
  let instance = linker.instantiate(&mut store, &module).expect("instantiate WASI Perceus module");
  instance
    .get_typed_func::<(), ()>(&mut store, "_start")
    .expect("exported _start")
    .call(&mut store, ())
    .expect("execute _start");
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

  assert_eq!(String::from_utf8_lossy(&stdout_buf.lock().unwrap()), "hello Ada:36 true :done\n");
  assert_eq!(String::from_utf8_lossy(&stderr_buf.lock().unwrap()), "stderr-ok 42\n");
  assert!(total_allocs > 0);
  assert_eq!(live_allocs, 0, "WASI Perceus execution must finish with 0 live_allocs");

  // 5. If `wasmtime` CLI is available on PATH, also verify direct `wasmtime run` execution.
  if let Ok(cli_run) = Command::new("wasmtime").arg("run").arg(&out_wasm).output() {
    assert!(
      cli_run.status.success(),
      "wasmtime run failed:\nstderr:\n{}",
      String::from_utf8_lossy(&cli_run.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&cli_run.stdout), "hello Ada:36 true :done\n");
    assert_eq!(String::from_utf8_lossy(&cli_run.stderr), "stderr-ok 42\n");
  }

  // 6. Core Lint remains active on both `wasm --perceus` and `wasi --perceus` (e.g. Dynamic leakage).
  let dyn_snap = root.path().join("dyn_leak.cirru");
  let dyn_snapshot = r#"{} (:package |perceus-core-lint-reject)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.bad/main!) (:mode :native) (:reload-fn 'demo.bad/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.bad
    %{} 'FileEntry
      :defs $ {}
        'take-dyn $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn take-dyn (x) 0
          :examples $ []
          :schema $ quote $ Fn Dynamic (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                _ $ take-dyn 1
              println |hi
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.bad
"#;
  fs::write(&dyn_snap, dyn_snapshot).expect("write dyn_leak snapshot");
  for subcmd in ["wasm", "wasi"] {
    let bad = run_calcit(
      root.path(),
      &[dyn_snap.to_str().expect("utf8"), subcmd, "--perceus", "--check-only"],
    );
    assert!(
      !bad.status.success(),
      "Core Lint must reject Dynamic parameter on {subcmd} --perceus"
    );
    let bad_stderr = String::from_utf8_lossy(&bad.stderr);
    assert!(
      bad_stderr.contains("rejected unsupported host or untyped construct(s) in Typed Core IR")
        && bad_stderr.contains("[dynamic-leakage]"),
      "expected Core Lint rejection on {subcmd} --perceus, got:\n{bad_stderr}"
    );
  }
}

#[test]
fn cli_wasi_perceus_module_targets_and_unused_defmacro_validation() {
  let root = tempfile::tempdir().expect("create temp workspace");

  // 1. Module declaring `:targets [:wasi/command]` is accepted by `wasi --perceus` and rejected by `wasm --perceus`.
  let wasi_mod_dir = root.path().join("wasi_mod");
  fs::create_dir_all(&wasi_mod_dir).expect("create wasi_mod dir");
  let wasi_mod_snapshot = r#"{} (:package |wasi-only-helper)
  :targets $ [] :wasi/command
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'wasi.helper/ping) (:mode :native) (:reload-fn 'wasi.helper/ping)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'wasi.helper
    %{} 'FileEntry
      :defs $ {}
        'ping $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn ping () 42
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns wasi.helper
"#;
  fs::write(wasi_mod_dir.join("calcit.cirru"), wasi_mod_snapshot).expect("write wasi_mod snapshot");

  let app_snap_path = root.path().join("app_with_wasi_mod.cirru");
  let app_snapshot = r#"{} (:package |app-wasi-mod)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/main!)
      :feature-policy $ {}
      :modules $ [] |./wasi_mod/
      :type-slots $ {}
  :files $ {} $ 'app.main
    %{} 'FileEntry
      :defs $ {}
        'good-macro $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defmacro good-macro (x) x
          :examples $ []
          :schema $ quote $ Macro (Expr Number) (-> (Expr Number))
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            println (wasi.helper/ping)
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.main
          :require
            wasi.helper :as wasi.helper
"#;
  fs::write(&app_snap_path, app_snapshot).expect("write app_with_wasi_mod snapshot");

  let ok_wasi = run_calcit(
    root.path(),
    &[app_snap_path.to_str().expect("utf8"), "wasi", "--perceus", "--check-only"],
  );
  assert!(
    ok_wasi.status.success(),
    "expected `:targets [:wasi/command]` module + unused valid defmacro to pass `wasi --perceus`:\nstdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&ok_wasi.stdout),
    String::from_utf8_lossy(&ok_wasi.stderr)
  );

  let reject_wasm = run_calcit(
    root.path(),
    &[app_snap_path.to_str().expect("utf8"), "wasm", "--perceus", "--check-only"],
  );
  assert!(
    !reject_wasm.status.success(),
    "expected `:targets [:wasi/command]` module to fail `wasm --perceus`"
  );
  let reject_wasm_err = String::from_utf8_lossy(&reject_wasm.stderr);
  assert!(
    reject_wasm_err.contains("E_MODULE_TARGET_INCOMPATIBLE") && reject_wasm_err.contains(":wasm"),
    "expected E_MODULE_TARGET_INCOMPATIBLE for `:wasm`, got:\n{reject_wasm_err}"
  );

  // 2. Module declaring `:targets [:browser]` is rejected by `wasi --perceus` mentioning `:wasi/command`.
  let browser_mod_dir = root.path().join("browser_mod");
  fs::create_dir_all(&browser_mod_dir).expect("create browser_mod dir");
  let browser_mod_snapshot = wasi_mod_snapshot
    .replace("|wasi-only-helper", "|browser-only-helper")
    .replace(":wasi/command", ":browser");
  fs::write(browser_mod_dir.join("calcit.cirru"), browser_mod_snapshot).expect("write browser_mod snapshot");
  let app_browser_path = root.path().join("app_with_browser_mod.cirru");
  fs::write(&app_browser_path, app_snapshot.replace("|./wasi_mod/", "|./browser_mod/")).expect("write app_with_browser_mod snapshot");
  let reject_wasi = run_calcit(
    root.path(),
    &[app_browser_path.to_str().expect("utf8"), "wasi", "--perceus", "--check-only"],
  );
  assert!(!reject_wasi.status.success());
  let reject_wasi_err = String::from_utf8_lossy(&reject_wasi.stderr);
  assert!(
    reject_wasi_err.contains("E_MODULE_TARGET_INCOMPATIBLE") && reject_wasi_err.contains(":wasi/command"),
    "expected E_MODULE_TARGET_INCOMPATIBLE mentioning `:wasi/command`, got:\n{reject_wasi_err}"
  );

  // 3. Unused `defmacro` with mismatched `:schema` arity is still validated and rejected during preprocessing.
  let bad_macro_path = root.path().join("bad_unused_macro.cirru");
  let bad_macro_snapshot = r#"{} (:package |bad-unused-macro)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.macro/main!) (:mode :native) (:reload-fn 'demo.macro/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.macro
    %{} 'FileEntry
      :defs $ {}
        'broken-unused-macro $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defmacro broken-unused-macro (a b) a
          :examples $ []
          :schema $ quote $ Macro (Expr Number) (-> (Expr Number))
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () 1
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.macro
"#;
  fs::write(&bad_macro_path, bad_macro_snapshot).expect("write bad_unused_macro snapshot");
  let bad_macro_out = run_calcit(
    root.path(),
    &[bad_macro_path.to_str().expect("utf8"), "wasm", "--perceus", "--check-only"],
  );
  assert!(
    !bad_macro_out.status.success(),
    "unused defmacro with mismatched schema arity must fail preprocessing"
  );
}
