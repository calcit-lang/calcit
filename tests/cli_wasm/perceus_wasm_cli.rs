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
              fn-type $ Fn Number (-> (Fn User (-> User)))
              fn (u)
                fn-type $ Fn User (-> User)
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
                  fn-type $ Fn User (-> Bool)
                  &>= (:score u) 20
                senior-sum $ reduce seniors 0 $ fn (acc u)
                  fn-type $ Fn Number User (-> Number)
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
  let check_out = run_calcit(root.path(), &[snap_arg, "wasm", "--check-only", "--emit-path", emit_arg]);
  assert!(
    check_out.status.success(),
    "check-only failed:\nstdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&check_out.stdout),
    String::from_utf8_lossy(&check_out.stderr)
  );
  assert!(!emit_dir.join("program.wasm").exists(), "--check-only must not write program.wasm");

  // 2. `--emit-path` writes standalone `program.wasm`.
  let emit_out = run_calcit(root.path(), &[snap_arg, "wasm", "--emit-path", emit_arg]);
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
  let out_flag_res = run_calcit(root.path(), &["wasm", snap_arg, "-o", custom_arg]);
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
      "-o",
      js_out_file.to_str().expect("utf8"),
    ],
  );
  assert!(!out1.status.success(), "expected :js-ffi snapshot to fail --perceus");
  let stderr1 = String::from_utf8_lossy(&out1.stderr);
  assert!(
    stderr1.contains("calcit wasm") && stderr1.contains("js-host-boundary"),
    "expected clear js-host-boundary error message, got stderr:\n{stderr1}"
  );
  assert!(!js_out_file.exists(), "failed build must not write .wasm artifact");

  // Case 2: Unsupported host process-exit proc (`quit!`) rejected cleanly by non-WASI Perceus WASM codegen.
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
              quit! 0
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
      "-o",
      io_out_file.to_str().expect("utf8"),
    ],
  );
  assert!(!out2.status.success(), "expected host quit! snapshot to fail --perceus");
  let stderr2 = String::from_utf8_lossy(&out2.stderr);
  assert!(
    stderr2.contains("calcit wasm") && stderr2.contains("quit!"),
    "expected clear unsupported host proc error mentioning `quit!`, got stderr:\n{stderr2}"
  );
  assert!(!io_out_file.exists(), "failed build must not write .wasm artifact");

  // Case 3: Statically typed host-environment proc unsupported by Perceus linear-memory codegen (`&get-os`).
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
          :code $ quote $ defn main! ()
            if (&= (&get-os) :macos) 1 0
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
      "-o",
      math_out_file.to_str().expect("utf8"),
    ],
  );
  assert!(!out_math.status.success(), "expected unsupported proc snapshot to fail --perceus");
  let stderr_math = String::from_utf8_lossy(&out_math.stderr);
  assert!(
    stderr_math.contains("E_WASM_TARGET") && stderr_math.contains("&get-os"),
    "expected clear Perceus codegen error mentioning `&get-os`, got stderr:\n{stderr_math}"
  );
  assert!(!math_out_file.exists(), "failed build must not write .wasm artifact");

  // Case 4: Freestanding `calcit wasm --perceus --boundary component` rejects WASI-only `quit!` with `E_WASM_CAPABILITY`,
  // while `calcit wasi --boundary native --perceus --emit-core` is rejected cleanly.
  let out3 = run_calcit(
    root.path(),
    &[io_snap_path.to_str().expect("utf8"), "wasm", "--boundary", "component"],
  );
  assert!(!out3.status.success());
  let stderr3 = String::from_utf8_lossy(&out3.stderr);
  assert!(
    stderr3.contains("E_WASM_CAPABILITY") && stderr3.contains("quit!"),
    "expected E_WASM_CAPABILITY on freestanding component quit!, got stderr:\n{stderr3}"
  );
  let out_emit_core = run_calcit(
    root.path(),
    &[io_snap_path.to_str().expect("utf8"), "wasi", "--boundary", "native", "--emit-core"],
  );
  assert!(!out_emit_core.status.success());
  let stderr_emit_core = String::from_utf8_lossy(&out_emit_core.stderr);
  assert!(
    stderr_emit_core.contains("E_WASM_TARGET"),
    "expected --emit-core rejection on wasi --boundary native --perceus, got stderr:\n{stderr_emit_core}"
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
              fn-type $ Fn Button Number (-> Number)
              &+ (&* (:pad self) mult) (&str:count (:caption self))
            .label $ fn (self)
              fn-type $ Fn Button (-> String)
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
              fn-type $ Fn Chip Number (-> Number)
              match self
                (:named s) (&* (&str:count s) mult)
                (:num n) (&+ n mult)
            .label $ fn (self)
              fn-type $ Fn Chip (-> String)
              match self
                (:named s) s
                (:num n) (str n)
          :examples $ []
          :schema nil
        'score-widgets $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn score-widgets (xs)
            foldl xs 0 $ fn (acc w)
              fn-type $ Fn Number (Dyn Widget) (-> Number)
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
              fn-type $ Fn Person (-> String)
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

  // 2. Default `--boundary component` on `wasi --perceus` emits a packaged WASI 0.3.1 Component.
  let comp_wasm = root.path().join("wasi_component.wasm");
  let comp_out = run_calcit(
    root.path(),
    &[
      snapshot_path.to_str().expect("utf8"),
      "wasi",
      "--boundary",
      "component",
      "-o",
      comp_wasm.to_str().expect("utf8"),
    ],
  );
  assert!(
    comp_out.status.success(),
    "calcit wasi --perceus --boundary component failed:\n{}",
    String::from_utf8_lossy(&comp_out.stderr)
  );
  let comp_bytes = fs::read(&comp_wasm).expect("read component wasm");
  assert_eq!(&comp_bytes[0..8], &[0x00, b'a', b's', b'm', 0x0d, 0x00, 0x01, 0x00]);

  // 3. Emit standalone WASI Preview 1 command module via `--boundary native`.
  let build_out = run_calcit(
    root.path(),
    &[
      snapshot_path.to_str().expect("utf8"),
      "wasi",
      "--boundary",
      "native",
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
      :feature-policy $ {} (:dynamic :allow)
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
    let bad = run_calcit(root.path(), &[dyn_snap.to_str().expect("utf8"), subcmd, "--check-only"]);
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

  let ok_wasi = run_calcit(root.path(), &[app_snap_path.to_str().expect("utf8"), "wasi", "--check-only"]);
  assert!(
    ok_wasi.status.success(),
    "expected `:targets [:wasi/command]` module + unused valid defmacro to pass `wasi --perceus`:\nstdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&ok_wasi.stdout),
    String::from_utf8_lossy(&ok_wasi.stderr)
  );

  let reject_wasm = run_calcit(root.path(), &[app_snap_path.to_str().expect("utf8"), "wasm", "--check-only"]);
  assert!(
    !reject_wasm.status.success(),
    "expected `:targets [:wasi/command]` module to fail `wasm --perceus`"
  );
  let reject_wasm_err = String::from_utf8_lossy(&reject_wasm.stderr);
  assert!(
    reject_wasm_err.contains("E_TARGET_MISMATCH") && reject_wasm_err.contains(":wasm"),
    "expected E_TARGET_MISMATCH for `:wasm`, got:\n{reject_wasm_err}"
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
  let reject_wasi = run_calcit(root.path(), &[app_browser_path.to_str().expect("utf8"), "wasi", "--check-only"]);
  assert!(!reject_wasi.status.success());
  let reject_wasi_err = String::from_utf8_lossy(&reject_wasi.stderr);
  assert!(
    reject_wasi_err.contains("E_TARGET_MISMATCH") && reject_wasi_err.contains(":wasi/command"),
    "expected E_TARGET_MISMATCH mentioning `:wasi/command`, got:\n{reject_wasi_err}"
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
  let bad_macro_out = run_calcit(root.path(), &[bad_macro_path.to_str().expect("utf8"), "wasm", "--check-only"]);
  assert!(
    !bad_macro_out.status.success(),
    "unused defmacro with mismatched schema arity must fail preprocessing"
  );
}

#[test]
fn cli_wasm_perceus_cross_namespace_mismatched_nominal_conversion_zero_corruption() {
  let root = tempfile::tempdir().expect("create temp workspace");
  let snapshot_path = root.path().join("cross_ns_msg.cirru");
  let out_wasm = root.path().join("cross_ns_msg.wasm");

  let snapshot = r#"{} (:package |perceus-cross-ns-msg)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.main/main!) (:mode :native) (:reload-fn 'demo.main/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'ns1.proto $ %{} 'FileEntry
      :defs $ {}
        'Msg $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum Msg (:ping) (:pong)
          :examples $ []
          :schema nil
        'Packet $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Packet (:code Number)
          :examples $ []
          :schema nil
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns ns1.proto
    'ns2.proto $ %{} 'FileEntry
      :defs $ {}
        'Msg $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum Msg (:ping Number String Number) (:pong Number Number Number)
          :examples $ []
          :schema nil
        'Packet $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Packet (:code Number) (:label String) (:weight Number) (:ok Bool)
          :examples $ []
          :schema nil
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns ns2.proto
    'demo.main $ %{} 'FileEntry
      :defs $ {}
        'upgrade-msg $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn upgrade-msg (m)
            match m
              (:ping) (ns2.proto/Msg :ping 10 (&str:concat |al |pha) 30)
              (:pong) (ns2.proto/Msg :pong 1 2 3)
          :examples $ []
          :schema $ quote $ Fn ns1.proto/Msg (-> ns2.proto/Msg)
        'upgrade-pkt $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn upgrade-pkt (p)
            ns2.proto/Packet :code (&+ (:code p) 5) :label (&str:concat |pkt- (str (:code p))) :weight 7 :ok true
          :examples $ []
          :schema $ quote $ Fn ns1.proto/Packet (-> ns2.proto/Packet)
        'stress-loop $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn stress-loop (n acc)
            if (&<= n 0) acc
              let
                  m1 $ ns1.proto/Msg :ping
                  guard-pkt $ ns1.proto/Packet :code 99
                  m2 $ upgrade-msg m1
                  p2 $ upgrade-pkt guard-pkt
                  step $ match m2
                    (:ping a tag b) (&+ (&+ a b) (&+ (&str:count tag) (&+ (:code p2) (:weight p2))))
                    (:pong x y z) (&+ x (&+ y z))
                recur (&- n 1) (&+ acc step)
          :examples $ []
          :schema $ quote $ Fn Number Number (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            stress-loop 100 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.main
          :require
            ns1.proto :as ns1.proto
            ns2.proto :as ns2.proto
"#;
  fs::write(&snapshot_path, snapshot).expect("write cross_ns_msg snapshot");

  let out = run_calcit(
    root.path(),
    &[
      snapshot_path.to_str().expect("utf8"),
      "wasm",
      "-o",
      out_wasm.to_str().expect("utf8"),
    ],
  );
  assert!(
    out.status.success(),
    "cross-namespace nominal conversion build failed:\nstdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&out.stdout),
    String::from_utf8_lossy(&out.stderr)
  );

  let stats = execute_perceus_wasm(&fs::read(&out_wasm).expect("read cross_ns_msg.wasm"));
  // Each iteration: (10 + 30) + 5 ("alpha") + (104 + 7) = 156; 100 iterations => 15600
  assert_eq!(stats.result, 15600.0);
  assert_eq!(
    stats.live_allocs, 0,
    "cross-namespace 16B -> 40B conversion must finish with 0 live_allocs"
  );
}

#[test]
fn cli_wasm_perceus_large_block_alloc_free_loop_recycles_4kib_and_64kib_flat_memory() {
  let root = tempfile::tempdir().expect("create temp workspace");
  let snapshot_path = root.path().join("large_alloc_loop.cirru");
  let out_wasm = root.path().join("large_alloc_loop.wasm");

  // Allocates and drops both > 4 KiB and > 64 KiB strings AND > 4 KiB and > 64 KiB lists
  // across 1,000 iterations, verifying `__perceus_live_allocs() == 0` and flat `memory.size`.
  let snapshot = r#"{} (:package |perceus-large-alloc-loop)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.large/main!) (:mode :native) (:reload-fn 'demo.large/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.large
    %{} 'FileEntry
      :defs $ {}
        'double-str $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn double-str (s steps)
            if (&<= steps 0) s
              recur (&str:concat s s) (&- steps 1)
          :examples $ []
          :schema $ quote $ Fn String Number (-> String)
        'grow-list $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn grow-list (n acc)
            if (&<= n 0) acc
              recur (&- n 1) (.append acc n)
          :examples $ []
          :schema $ quote $ Fn Number (List Number) (-> (List Number))
        'one-round $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn one-round ()
            let
                seed |0123456789abcdef0123456789abcdef
                str-5k $ double-str seed 8
                str-70k $ double-str |0123456789abcdef0123 12
                xs-5k $ grow-list 600 ([])
                xs-70k $ grow-list 4500 ([])
              &+
                &+ (&str:count str-5k) (&str:count str-70k)
                &+ (count xs-5k) (count xs-70k)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'run-loops $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn run-loops (iters acc)
            if (&<= iters 0) acc
              recur (&- iters 1) (&+ acc (one-round))
          :examples $ []
          :schema $ quote $ Fn Number Number (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            run-loops 1000 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.large
"#;
  fs::write(&snapshot_path, snapshot).expect("write large_alloc_loop snapshot");

  let out = run_calcit(
    root.path(),
    &[
      snapshot_path.to_str().expect("utf8"),
      "wasm",
      "-o",
      out_wasm.to_str().expect("utf8"),
    ],
  );
  assert!(
    out.status.success(),
    "large-block Perceus build failed:\nstdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&out.stdout),
    String::from_utf8_lossy(&out.stderr)
  );

  let wasm_bytes = fs::read(&out_wasm).expect("read large_alloc_loop.wasm");
  let engine = Engine::default();
  let module = Module::new(&engine, &wasm_bytes).expect("compile large_alloc_loop.wasm");
  let mut store = Store::new(&engine, ());
  let instance = Instance::new(&mut store, &module, &[]).expect("instantiate large_alloc_loop.wasm");

  let memory = instance.get_memory(&mut store, "memory").expect("exported linear memory");
  let one_round = instance
    .get_typed_func::<(), f64>(&mut store, "demo.large/one-round")
    .expect("exported demo.large/one-round");
  let main_fn = instance.get_typed_func::<(), f64>(&mut store, "main").expect("exported main");
  let live_fn = instance
    .get_typed_func::<(), i32>(&mut store, "__perceus_live_allocs")
    .expect("exported __perceus_live_allocs");
  let heap_ptr_fn = instance
    .get_typed_func::<(), i32>(&mut store, "__perceus_heap_ptr")
    .expect("exported __perceus_heap_ptr");

  // Warm up allocator with 1 round (> 4 KiB & > 64 KiB strings and > 4 KiB & > 64 KiB lists).
  // Note: grow-list 4500 doubles capacity 4 -> ... -> 4096 -> 8192 slots = 65,552 bytes (> 64 KiB)!
  let single = one_round.call(&mut store, ()).expect("execute warmup round");
  // str-5k = 32 * 256 = 8192; str-70k = 20 * 4096 = 81920; xs-5k = 600; xs-70k = 4500 => 95212
  assert_eq!(single, 95212.0);
  assert_eq!(live_fn.call(&mut store, ()).expect("live after warmup"), 0);

  let pages_after_warmup = memory.size(&store);
  let heap_ptr_after_warmup = heap_ptr_fn.call(&mut store, ()).expect("heap_ptr after warmup");

  // Execute 1,000 full iterations (~200+ MiB of large-block churn if leaked!).
  let total = main_fn.call(&mut store, ()).expect("execute 1,000 large-block iterations");
  assert_eq!(total, 95_212_000.0);
  assert_eq!(
    live_fn.call(&mut store, ()).expect("live after 1,000 iterations"),
    0,
    "expected 0 live_allocs after 1,000 large-block iterations"
  );

  let pages_after_1000 = memory.size(&store);
  let heap_ptr_after_1000 = heap_ptr_fn.call(&mut store, ()).expect("heap_ptr after 1,000 iterations");
  assert_eq!(
    pages_after_1000, pages_after_warmup,
    "WASM linear memory grew from {pages_after_warmup} to {pages_after_1000} pages across 1,000 iterations (large blocks leaked!)"
  );
  assert_eq!(
    heap_ptr_after_1000, heap_ptr_after_warmup,
    "bump $heap_ptr grew from {heap_ptr_after_warmup} to {heap_ptr_after_1000} instead of recycling coalesced large blocks"
  );
}

#[test]
fn cli_wasm_perceus_struct_enum_closure_and_list_inplace_reuse_hits() {
  let root = tempfile::tempdir().expect("create temp workspace");
  let snapshot_path = root.path().join("inplace_reuse_suite.cirru");
  let out_wasm = root.path().join("inplace_reuse_suite.wasm");

  let snapshot = r#"{} (:package |perceus-inplace-reuse-suite)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.reuse/main!) (:mode :native) (:reload-fn 'demo.reuse/main!)
      :feature-policy $ {} (:dynamic :allow)
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.reuse
    %{} 'FileEntry
      :defs $ {}
        'Score $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftype Score Number
          :examples $ []
          :schema nil
        'Scalable $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait Scalable
            .scale-score $ Fn Self Number (-> Self)
          :examples $ []
          :schema nil
        'Manifest $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Manifest (:name String) (:enabled Bool) (:revision Number) (:impls Scalable)
          :examples $ []
          :schema nil
        'ManifestImpl $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl Manifest Scalable
            .scale-score $ fn (self factor)
              Manifest :name (:name self) :enabled (:enabled self) :revision (&* (:revision self) factor)
          :examples $ []
          :schema nil
        'Step $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum Step (:active Number) (:done Number)
          :examples $ []
          :schema nil
        'rebuild-manifest $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn rebuild-manifest (prefix m)
            let
                scaled $ .scale-score m 2
                name $ :name scaled
                rev $ :revision scaled
              Manifest :name (&str:concat prefix name) :enabled (:enabled scaled) :revision rev
          :examples $ []
          :schema $ quote $ Fn String Manifest (-> Manifest)
        'advance-step $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn advance-step (s)
            match s
              (:active x)
                Step :done $ &+ x
                  match s
                    (:active y) y
                    (:done z) z
              (:done z) (Step :done z)
          :examples $ []
          :schema $ quote $ Fn Step (-> Step)
        'apply-once-closure $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn apply-once-closure (m)
            let
                updater $ fn (delta)
                  fn-type $ Fn Number (-> Manifest)
                  Manifest :name (&str:concat |clos- (:name m)) :enabled (:enabled m) :revision (&+ (:revision m) delta)
              updater 5
          :examples $ []
          :schema $ quote $ Fn Manifest (-> Manifest)
        'test-struct-and-closure $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn test-struct-and-closure ()
            let
                m0 $ Manifest :name (&str:concat |ap |i) :enabled true :revision 3
                m1 $ rebuild-manifest |prod- m0
                m2 $ apply-once-closure m1
                st $ advance-step (Step :active 7)
                st-val $ match st
                  (:active v) v
                  (:done d) d
              &+ (&+ (&str:count (:name m2)) (:revision m2)) st-val
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-list-ops $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn test-list-ops ()
            let
                nums0 $ [] 1 2 3 4
                nums1 $ map nums0 $ fn (x)
                  fn-type $ Fn Number (-> Number)
                  &* x 10
                nums2 $ filter nums1 $ fn (x)
                  fn-type $ Fn Number (-> Bool)
                  &>= x 20
                nums3 $ reverse nums2
                nums4 $ assoc nums3 0 99
                strs1 $ map nums4 $ fn (x)
                  fn-type $ Fn Number (-> String)
                  str |v x
                strs2 $ filter strs1 $ fn (s)
                  fn-type $ Fn String (-> Bool)
                  not (&= s |v30)
                strs3 $ reverse strs2
                strs4 $ map strs3 $ fn (s)
                  fn-type $ Fn String (-> String)
                  &str:concat s |!
                strs5 $ assoc strs4 0 (&str:concat |head |!)
                lens $ map strs5 $ fn (s)
                  fn-type $ Fn String (-> Number)
                  &str:count s
                shared-src $ [] (&str:concat |keep |1) (&str:concat |keep |2)
                shared-rev $ reverse shared-src
                shared-filt $ filter shared-src $ fn (s)
                  fn-type $ Fn String (-> Bool)
                  &= s |keep2
                shared-map $ map shared-src $ fn (s)
                  fn-type $ Fn String (-> Number)
                  &str:count s
                shared-intact $ if (and (&= (&list:nth shared-src 0) |keep1) (&= (count shared-filt) 1)) 3 0
                sum-lens $ reduce lens 0 $ fn (acc n)
                  fn-type $ Fn Number Number (-> Number)
                  &+ acc n
                sum-shared $ reduce shared-map 0 $ fn (acc n)
                  fn-type $ Fn Number Number (-> Number)
                  &+ acc n
              &+ shared-intact (&+ sum-lens (&+ sum-shared (&str:count (&list:nth shared-rev 0))))
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            &+ (test-struct-and-closure) (test-list-ops)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.reuse
"#;
  fs::write(&snapshot_path, snapshot).expect("write inplace_reuse_suite snapshot");

  let out = run_calcit(
    root.path(),
    &[
      snapshot_path.to_str().expect("utf8"),
      "wasm",
      "-o",
      out_wasm.to_str().expect("utf8"),
    ],
  );
  assert!(
    out.status.success(),
    "inplace reuse suite build failed:\nstdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&out.stdout),
    String::from_utf8_lossy(&out.stderr)
  );

  let wasm_bytes = fs::read(&out_wasm).expect("read inplace_reuse_suite.wasm");
  let engine = Engine::default();
  let module = Module::new(&engine, &wasm_bytes).expect("compile inplace_reuse_suite.wasm");
  let mut store = Store::new(&engine, ());
  let instance = Instance::new(&mut store, &module, &[]).expect("instantiate inplace_reuse_suite.wasm");

  let struct_clos_fn = instance
    .get_typed_func::<(), f64>(&mut store, "demo.reuse/test-struct-and-closure")
    .expect("exported test-struct-and-closure");
  let list_ops_fn = instance
    .get_typed_func::<(), f64>(&mut store, "demo.reuse/test-list-ops")
    .expect("exported test-list-ops");
  let live_fn = instance
    .get_typed_func::<(), i32>(&mut store, "__perceus_live_allocs")
    .expect("exported __perceus_live_allocs");
  let reuse_fn = instance
    .get_typed_func::<(), i32>(&mut store, "__perceus_reuse_hits")
    .expect("exported __perceus_reuse_hits");

  // 1. Verify StructConstruct + ImplDef Self without fn-type (both Score:Scalable scalar & ManifestImpl nominal)
  //    + unique-capture closure unboxing + EnumConstruct borrow hoisting:
  // m0 = ("api", true, 3) -> scaled = ("api", true, 6) [ManifestImpl .scale-score StructConstruct reuse #1]
  // -> m1 = ("prod-api", true, 6) [rebuild-manifest Let-seeded StructConstruct reuse #2]
  // -> m2 = ("clos-prod-api" len 13, true, 11) [closure unboxes m1 with rc==1 -> inner StructConstruct reuse #3]
  // st = Step::active(7) -> Step::done(14) [borrow-hoisting EnumConstruct reuse #4]
  // result = 13 + 11 + 14 = 38
  let r1 = struct_clos_fn.call(&mut store, ()).expect("run test-struct-and-closure");
  assert_eq!(r1, 38.0);
  let reuse_after_sc = reuse_fn.call(&mut store, ()).expect("read reuse_hits after struct/closure");
  assert_eq!(
    reuse_after_sc, 4,
    "expected 4 reuse hits (ImplDef Self StructConstruct + Let-seeded StructConstruct + unique-capture closure StructConstruct + EnumConstruct), got {reuse_after_sc}"
  );
  assert_eq!(live_fn.call(&mut store, ()).expect("live after struct/closure"), 0);

  // 2. Verify rc == 1 List map (S->S, S->H, H->H, H->S), filter (S & H), reverse (S & H), assoc (S & H), plus shared rc > 1 safety:
  // nums0=[1,2,3,4] -> nums1=[10,20,30,40] (map S->S #1) -> nums2=[20,30,40] (filter S #2)
  // -> nums3=[40,30,20] (reverse S #3) -> nums4=[99,30,20] (assoc S #4)
  // -> strs1=["v99","v30","v20"] (map S->H #5) -> strs2=["v99","v20"] (filter H #6)
  // -> strs3=["v20","v99"] (reverse H #7) -> strs4=["v20!","v99!"] (map H->H #8 + 2 `$str_concat` in-place appends on 16-byte blocks #9,#10, separated by reverse so not stream-fused)
  // -> strs5=["head!","v99!"] (assoc H #11) -> lens=[5,4] (map H->S #12)
  // shared-intact = 3, sum-lens = 9, sum-shared = 5 + 5 = 10, nth(shared-rev, 0) = "keep2" (len 5) => 27
  let r2 = list_ops_fn.call(&mut store, ()).expect("run test-list-ops");
  assert_eq!(r2, 27.0);
  let reuse_after_list = reuse_fn.call(&mut store, ()).expect("read reuse_hits after list ops");
  assert_eq!(
    reuse_after_list - reuse_after_sc,
    12,
    "expected 12 in-place reuse hits (10 List map/filter/reverse/assoc + 2 $str_concat in-place appends)"
  );
  assert_eq!(live_fn.call(&mut store, ()).expect("live after list ops"), 0);
}

#[test]
fn cli_wasm_perceus_interleaved_large_block_teardown_and_foreign_shadow_defimpl() {
  let root = tempfile::tempdir().expect("create temp workspace");
  let snapshot_path = root.path().join("interleaved_large_teardown.cirru");
  let out_wasm = root.path().join("interleaved_large_teardown.wasm");

  // 1. `alpha.foreign` defines `defstruct Badge` (sorted before `demo.interleaved` in BTreeMap!),
  //    while `demo.interleaved` defines `defenum Badge (:impls Rankable)` + `defimpl Badge Rankable`
  //    using `Self`, verifying `resolve_impl_receiver_type_in_ns` checks local qualified definitions first.
  // 2. Allocates a 4,000-element `List<Entry>` where every `Entry` is a small 24-byte struct wrapping
  //    a non-coalescible ~1,100-byte large `String` (`4,000` interleaved large blocks), tears down the
  //    entire list in ascending allocation order via O(1) roving-finger `$free`, and repeats a second
  //    4,000-element wave to prove flat WASM `memory.size` and fast O(N) teardown!
  let snapshot = r#"{} (:package |perceus-interleaved-large-teardown)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.interleaved/main!) (:mode :native) (:reload-fn 'demo.interleaved/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'alpha.foreign $ %{} 'FileEntry
      :defs $ {}
        'Badge $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Badge (:unused String) (:extra Number)
          :examples $ []
          :schema nil
        'touch-foreign $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn touch-foreign ()
            :extra (Badge :unused |x :extra 1)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns alpha.foreign
    'demo.interleaved $ %{} 'FileEntry
      :defs $ {}
        'Rankable $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait Rankable
            .rank-val $ Fn Self (-> Number)
          :examples $ []
          :schema nil
        'Badge $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum Badge (:gold Number) (:silver Number) (:impls Rankable)
          :examples $ []
          :schema nil
        'Badge:Rankable $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl Badge Rankable
            .rank-val $ fn (self)
              match self
                (:gold n) (&* n 2)
                (:silver n) n
          :examples $ []
          :schema nil
        'Entry $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Entry (:id Number) (:payload String)
          :examples $ []
          :schema nil
        'make-1100b-str $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn make-1100b-str (seed steps)
            if (&<= steps 0) seed
              recur (&str:concat seed seed) (&- steps 1)
          :examples $ []
          :schema $ quote $ Fn String Number (-> String)
        'build-interleaved $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn build-interleaved (n base-1100 acc)
            if (&<= n 0) acc
              let
                  fresh-1100 $ &str:concat base-1100 |!
                  item $ Entry :id n :payload fresh-1100
                recur (&- n 1) base-1100 (.append acc item)
          :examples $ []
          :schema $ quote $ Fn Number String (List Entry) (-> (List Entry))
        'wave $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn wave ()
            let
                base $ make-1100b-str |0123456789abcdef0123456789abcdef012 5
                items $ build-interleaved 4000 base ([])
              count items
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                w1 $ wave
                b $ Badge :gold 5
              &+ w1 (&+ (.rank-val b) (alpha.foreign/touch-foreign))
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.interleaved
          :require
            alpha.foreign :as alpha.foreign
"#;
  fs::write(&snapshot_path, snapshot).expect("write interleaved snapshot");

  let out = run_calcit(
    root.path(),
    &[
      snapshot_path.to_str().expect("utf8"),
      "wasm",
      "-o",
      out_wasm.to_str().expect("utf8"),
    ],
  );
  assert!(
    out.status.success(),
    "interleaved large teardown build failed:\nstdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&out.stdout),
    String::from_utf8_lossy(&out.stderr)
  );

  let wasm_bytes = fs::read(&out_wasm).expect("read interleaved_large_teardown.wasm");
  let engine = Engine::default();
  let module = Module::new(&engine, &wasm_bytes).expect("compile interleaved_large_teardown.wasm");
  let mut store = Store::new(&engine, ());
  let instance = Instance::new(&mut store, &module, &[]).expect("instantiate interleaved_large_teardown.wasm");

  let memory = instance.get_memory(&mut store, "memory").expect("exported linear memory");
  let main_fn = instance.get_typed_func::<(), f64>(&mut store, "main").expect("exported main");
  let wave_fn = instance
    .get_typed_func::<(), f64>(&mut store, "demo.interleaved/wave")
    .expect("exported wave");
  let live_fn = instance
    .get_typed_func::<(), i32>(&mut store, "__perceus_live_allocs")
    .expect("exported __perceus_live_allocs");

  let t0 = std::time::Instant::now();
  // Wave 1 (via main!): 4000 + (5 * 2) + 1 = 4011
  let r1 = main_fn.call(&mut store, ()).expect("execute main (wave 1)");
  assert_eq!(r1, 4011.0);
  assert_eq!(live_fn.call(&mut store, ()).expect("live after wave 1"), 0);
  let pages_after_wave1 = memory.size(&store);

  // Wave 2: re-allocates and tears down another 4,000 interleaved ~1,136-byte blocks;
  // all 4,000 non-coalesced free blocks must be recycled with 0 page growth and O(N) runtime!
  let r2 = wave_fn.call(&mut store, ()).expect("execute wave 2");
  let elapsed = t0.elapsed();
  assert_eq!(r2, 4000.0);
  assert_eq!(live_fn.call(&mut store, ()).expect("live after wave 2"), 0);
  let pages_after_wave2 = memory.size(&store);
  assert_eq!(
    pages_after_wave2, pages_after_wave1,
    "4,000 interleaved ~1.1 KiB blocks must be recycled without growing linear memory ({pages_after_wave1} -> {pages_after_wave2} pages)"
  );
  assert!(
    elapsed.as_secs_f64() < 5.0,
    "roving-finger teardown of 2 x 4,000 interleaved large blocks should finish in milliseconds, took {elapsed:?}"
  );
}

#[test]
fn cli_perceus_ref_safe_rejects_cyclic_ref_payloads_and_allows_recursive_adts() {
  let root = tempfile::tempdir().expect("tempdir");

  for (label, bad_def) in [
    (
      "nested-ref",
      r#"'*bad $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defref *bad (ref 1)
          :examples $ []
          :schema $ quote $ Ref $ Ref Number"#,
    ),
    (
      "fn-in-ref",
      r#"'*bad $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defref *bad $ fn (x) (+ x 1)
          :examples $ []
          :schema $ quote $ Ref $ Fn Number $ -> Number"#,
    ),
    (
      "any-in-ref",
      r#"'*bad $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defref *bad $ any:box 1
          :examples $ []
          :schema $ quote $ Ref Any"#,
    ),
    (
      "dyn-trait-in-ref",
      r#"'Score $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait Score $ .score $ Fn Self $ -> Number
          :examples $ []
          :schema $ quote TraitDef
        'take-dyn-ref $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export take-dyn-ref (r) 0
          :examples $ []
          :schema $ quote $ Fn (Ref (Dyn Score)) $ -> Number"#,
    ),
  ] {
    let snap_path = root.path().join(format!("reject_{label}.cirru"));
    let snapshot = format!(
      r#"{{}} (:package |perceus-refsafe-{label})
  :entries $ {{}} $ :default
    {{}} (:description |) (:init-fn 'demo.refsafe/main!) (:mode :native) (:reload-fn 'demo.refsafe/main!)
      :feature-policy $ {{}}
      :modules $ []
      :type-slots $ {{}}
  :files $ {{}} $ 'demo.refsafe
    %{{}} 'FileEntry
      :defs $ {{}}
        {bad_def}
        'main! $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{{}} 'NsEntry (:doc |)
        :code $ quote $ ns demo.refsafe
"#
    );
    fs::write(&snap_path, snapshot).expect("write refsafe negative snapshot");
    let out = run_calcit(root.path(), &[snap_path.to_str().expect("utf8"), "wasm", "--check-only"]);
    assert!(
      !out.status.success(),
      "expected `{label}` cyclic Ref payload to be rejected on `wasm --perceus`"
    );
    let combined = format!("{}\n{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(
      combined.contains("E_SCHEMA_DEF_MISMATCH"),
      "expected `E_SCHEMA_DEF_MISMATCH` diagnostic on `{label}`, got:\n{combined}"
    );
  }

  // Recursive immutable ADT inside `defref` / `Ref` is acyclic (`RefSafe`) and executes with 0 leaks.
  let ok_snap = root.path().join("recursive_adt_ref_ok.cirru");
  let ok_wasm = root.path().join("recursive_adt_ref_ok.wasm");
  let ok_snapshot = r#"{} (:package |perceus-refsafe-rec-adt)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.ok/main!) (:mode :native) (:reload-fn 'demo.ok/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.ok
    %{} 'FileEntry
      :defs $ {}
        'RecList $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum RecList
            :nil
            :cons Number RecList
          :examples $ []
          :schema $ quote EnumDef
        '*items $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defref *items $ RecList :cons 10 $ RecList :nil
          :examples $ []
          :schema $ quote $ Ref RecList
        'sum-rec $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn sum-rec (xs acc)
            match xs
              (:nil) acc
              (:cons h tail) (recur tail (&+ acc h))
          :examples $ []
          :schema $ quote $ Fn RecList Number (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                old @*items
                _ $ reset! *items $ RecList :cons 32 old
              sum-rec @*items 0
          :examples $ []
          :schema $ quote $ Fn (-> Number) (:features :state)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.ok
"#;
  fs::write(&ok_snap, ok_snapshot).expect("write recursive adt ref snapshot");
  let out_ok = run_calcit(
    root.path(),
    &[ok_snap.to_str().expect("utf8"), "wasm", "-o", ok_wasm.to_str().expect("utf8")],
  );
  assert!(
    out_ok.status.success(),
    "recursive immutable ADT inside Ref must compile cleanly:\nstdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&out_ok.stdout),
    String::from_utf8_lossy(&out_ok.stderr)
  );
  let wasm_bytes = fs::read(&ok_wasm).expect("read recursive_adt_ref_ok.wasm");
  let engine = Engine::default();
  let module = Module::new(&engine, &wasm_bytes).expect("compile recursive_adt_ref_ok.wasm");
  let mut store = Store::new(&engine, ());
  let instance = Instance::new(&mut store, &module, &[]).expect("instantiate recursive_adt_ref_ok.wasm");
  let res = instance
    .get_typed_func::<(), f64>(&mut store, "main")
    .expect("exported main")
    .call(&mut store, ())
    .expect("run main");
  assert_eq!(res, 42.0);
  instance
    .get_typed_func::<(), ()>(&mut store, "__perceus_drop_globals")
    .expect("exported __perceus_drop_globals")
    .call(&mut store, ())
    .expect("drop globals");
  let live = instance
    .get_typed_func::<(), i32>(&mut store, "__perceus_live_allocs")
    .expect("exported __perceus_live_allocs")
    .call(&mut store, ())
    .expect("live_allocs");
  assert_eq!(live, 0, "recursive ADT inside defref must leave 0 live allocations after teardown");
}

#[test]
fn cli_wasm_perceus_compiles_and_passes_test_wasm_cirru_parity_suite() {
  let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"));
  let emit_dir = tempfile::tempdir().expect("tempdir");
  let out = run_calcit(
    repo_root,
    &[
      "wasm",
      "calcit/test-wasm.cirru",
      "--emit-path",
      emit_dir.path().to_str().expect("utf8"),
    ],
  );
  assert!(
    out.status.success(),
    "`calcit wasm --perceus calcit/test-wasm.cirru` failed:\nstdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&out.stdout),
    String::from_utf8_lossy(&out.stderr)
  );
  let wasm_file = emit_dir.path().join("program.wasm");
  assert!(wasm_file.exists(), "expected emitted Perceus program.wasm");

  let node_run = Command::new("node")
    .current_dir(repo_root)
    .arg("scripts/test-wasm.mjs")
    .arg(&wasm_file)
    .output()
    .expect("run node scripts/test-wasm.mjs");
  let stdout = String::from_utf8_lossy(&node_run.stdout);
  let stderr = String::from_utf8_lossy(&node_run.stderr);
  assert!(
    node_run.status.success(),
    "node scripts/test-wasm.mjs failed on Perceus WASM:\nstdout:\n{stdout}\nstderr:\n{stderr}"
  );
  assert!(stdout.contains("=== All WASM checks passed ==="));
  assert!(stdout.contains("Perceus __perceus_live_allocs() === 0"));
}

#[test]
fn cli_wasm_perceus_rejects_open_generic_to_string_with_e_wasm_target() {
  let root = tempfile::tempdir().expect("create temp workspace");
  let snapshot_path = root.path().join("calcit.cirru");
  let emit_dir = root.path().join("wasm-out");

  let snapshot = r#"{} (:package |open-to-string-wasm-test)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.main/open-to-string) (:mode :native) (:reload-fn 'demo.main/open-to-string)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'demo.main $ %{} 'FileEntry
      :defs $ {}
        'open-to-string $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export open-to-string (x) (to-string x)
          :examples $ []
          :schema $ quote $ Fn T (-> String) (:generics T) (:where $ T ToString)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.main
"#;
  fs::write(&snapshot_path, snapshot).expect("write snapshot");

  let out = run_calcit(
    root.path(),
    &[
      "wasm",
      snapshot_path.to_str().expect("utf8"),
      "--emit-path",
      emit_dir.to_str().expect("utf8"),
    ],
  );
  let stderr = String::from_utf8_lossy(&out.stderr);
  assert!(
    !out.status.success(),
    "open generic `to-string` WASM export must fail with E_WASM_TARGET\nstderr:\n{stderr}"
  );
  assert!(
    stderr.contains("E_WASM_TARGET:") && stderr.contains("calcit.core/to-string"),
    "expected E_WASM_TARGET diagnostic referencing calcit.core/to-string, got:\n{stderr}"
  );
  assert!(
    !emit_dir.join("program.wasm").exists(),
    "rejected open generic export must not emit program.wasm"
  );
}
