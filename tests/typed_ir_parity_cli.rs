#![cfg(feature = "wasm")]

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use wasmtime::{Engine, ExternType, Linker, Module, Store, StoreLimitsBuilder, Val as CoreVal};

const EIGHT_MIB: usize = 8 * 1024 * 1024;

/// Execute a snapshot's `<ns>/main!` on the Native `calcit` interpreter via `eval --dep`
/// and parse the returned numeric result.
fn run_native(home: &Path, snapshot: &Path, entry_ns: &str) -> (String, f64) {
  let expr = format!("{entry_ns}/main!");
  let output = Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("HOME", home)
    .env("NO_COLOR", "1")
    .env("CALCIT_PROOF_AUDIT", "0")
    .args(["--tips-level", "none", "eval", "--dep"])
    .arg(snapshot)
    .arg(&expr)
    .output()
    .expect("run native calcit eval");
  let stdout = String::from_utf8_lossy(&output.stdout).trim().to_owned();
  let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
  assert!(
    output.status.success(),
    "native calcit eval failed for `{expr}`:\nstdout:\n{stdout}\nstderr:\n{stderr}"
  );
  let result_str = stdout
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
    .unwrap_or_else(|| panic!("could not find `took ...: <value>` line in native stdout:\n{stdout}\nstderr:\n{stderr}"));
  let val: f64 = result_str
    .parse()
    .unwrap_or_else(|e| panic!("native result `{result_str}` is not a valid f64: {e}\nstdout:\n{stdout}\nstderr:\n{stderr}"));
  (result_str, val)
}

/// Compile a snapshot with `calcit wasm --boundary native` and execute the
/// exported `defwasm-export run ()` function under Wasmtime.
fn run_wasm(home: &Path, snapshot: &Path, out_dir: &Path) -> f64 {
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
  let stdout = String::from_utf8_lossy(&compile.stdout);
  let stderr = String::from_utf8_lossy(&compile.stderr);
  assert!(
    compile.status.success(),
    "calcit wasm compilation failed:\nstdout:\n{stdout}\nstderr:\n{stderr}"
  );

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
      let mod_name = import.module().to_owned();
      let fn_name = import.name().to_owned();
      let result_tys: Vec<_> = func_ty.results().collect();
      linker
        .func_new(import.module(), import.name(), func_ty, move |_caller, params, results| {
          match (mod_name.as_str(), fn_name.as_str()) {
            ("math", "pow") if params.len() == 2 && results.len() == 1 => {
              let a = params[0].unwrap_f64();
              let b = params[1].unwrap_f64();
              results[0] = CoreVal::F64(a.powf(b).to_bits());
              return Ok(());
            }
            ("math", "sin") if params.len() == 1 && results.len() == 1 => {
              results[0] = CoreVal::F64(params[0].unwrap_f64().sin().to_bits());
              return Ok(());
            }
            ("math", "cos") if params.len() == 1 && results.len() == 1 => {
              results[0] = CoreVal::F64(params[0].unwrap_f64().cos().to_bits());
              return Ok(());
            }
            _ => {}
          }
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
  run_fn.call(&mut store, ()).expect("execute WASM `run`")
}

/// Compile a snapshot with `calcit js --typed-ir` and execute `main.mjs` under Node.js.
fn run_typed_ir_js(home: &Path, snapshot: &Path, out_dir: &Path) -> (String, f64) {
  let compile = Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("HOME", home)
    .env("NO_COLOR", "1")
    .env("CALCIT_PROOF_AUDIT", "0")
    .args(["--tips-level", "none"])
    .arg(snapshot)
    .args(["js", "--typed-ir", "--emit-path"])
    .arg(out_dir)
    .output()
    .expect("run calcit js --typed-ir");
  let stdout = String::from_utf8_lossy(&compile.stdout);
  let stderr = String::from_utf8_lossy(&compile.stderr);
  assert!(
    compile.status.success(),
    "calcit js --typed-ir failed:\nstdout:\n{stdout}\nstderr:\n{stderr}"
  );

  let runner_mjs = out_dir.join("main.mjs");
  assert!(runner_mjs.is_file(), "missing emitted {}", runner_mjs.display());

  let node_out = Command::new("node")
    .arg(&runner_mjs)
    .output()
    .expect("execute node on emitted main.mjs");
  let node_stdout = String::from_utf8_lossy(&node_out.stdout).trim().to_owned();
  let node_stderr = String::from_utf8_lossy(&node_out.stderr).trim().to_owned();
  assert!(
    node_out.status.success(),
    "node execution failed for {}:\nstdout:\n{node_stdout}\nstderr:\n{node_stderr}",
    runner_mjs.display()
  );
  let val: f64 = node_stdout
    .parse()
    .unwrap_or_else(|e| panic!("node stdout `{node_stdout}` is not a valid f64: {e}\nstderr:\n{node_stderr}"));
  (node_stdout, val)
}

/// Compile a snapshot with `calcit wasm --perceus` and execute `run` & `main` in Wasmtime,
/// asserting zero heap leaks (`__perceus_live_allocs() == 0`).
fn run_perceus_wasm(home: &Path, snapshot: &Path, out_dir: &Path) -> f64 {
  let compile = Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("HOME", home)
    .env("NO_COLOR", "1")
    .env("CALCIT_PROOF_AUDIT", "0")
    .args(["--tips-level", "none"])
    .arg(snapshot)
    .args(["wasm", "--perceus", "--emit-path"])
    .arg(out_dir)
    .output()
    .expect("run calcit wasm --perceus");
  let stdout = String::from_utf8_lossy(&compile.stdout);
  let stderr = String::from_utf8_lossy(&compile.stderr);
  assert!(
    compile.status.success(),
    "calcit wasm --perceus failed:\nstdout:\n{stdout}\nstderr:\n{stderr}"
  );

  let wasm_file: PathBuf = out_dir.join("program.wasm");
  let wasm_bytes = fs::read(&wasm_file).expect("read Perceus program.wasm");

  let engine = Engine::default();
  let module = Module::new(&engine, &wasm_bytes).expect("compile Perceus WASM module");
  let limits = StoreLimitsBuilder::new().memory_size(EIGHT_MIB).build();
  let mut store = Store::new(&engine, limits);
  store.limiter(|state| state);
  let instance = wasmtime::Instance::new(&mut store, &module, &[]).expect("instantiate standalone Perceus WASM module");

  let run_val = instance
    .get_typed_func::<(), f64>(&mut store, "run")
    .expect("Perceus WASM module must export `run: () -> f64`")
    .call(&mut store, ())
    .expect("execute Perceus WASM `run`");
  let live_after_run = instance
    .get_typed_func::<(), i32>(&mut store, "__perceus_live_allocs")
    .expect("Perceus WASM module must export `__perceus_live_allocs`")
    .call(&mut store, ())
    .expect("read `__perceus_live_allocs` after `run`");
  assert_eq!(live_after_run, 0, "Perceus WASM `run` leaked {live_after_run} heap allocation(s)");

  let main_val = instance
    .get_typed_func::<(), f64>(&mut store, "main")
    .expect("Perceus WASM module must export `main: () -> f64`")
    .call(&mut store, ())
    .expect("execute Perceus WASM `main`");
  let live_after_main = instance
    .get_typed_func::<(), i32>(&mut store, "__perceus_live_allocs")
    .expect("Perceus WASM module must export `__perceus_live_allocs`")
    .call(&mut store, ())
    .expect("read `__perceus_live_allocs` after `main`");
  assert_eq!(
    live_after_main, 0,
    "Perceus WASM `main` leaked {live_after_main} heap allocation(s)"
  );
  assert_eq!(
    run_val.to_bits(),
    main_val.to_bits(),
    "Perceus WASM `run` vs `main` mismatch: {run_val} vs {main_val}"
  );

  run_val
}

/// Assert that Native, legacy WASM (Wasmtime), Typed Core IR JS (Node.js), and
/// Perceus RC WASM (`wasm --perceus` in Wasmtime with `live_allocs == 0`) all
/// produce the exact same bit-for-bit numeric result `expected`.
fn assert_three_way_parity(label: &str, entry_ns: &str, snapshot_src: &str, expected: f64) {
  let root = tempfile::tempdir().expect("create temp workspace");
  let snapshot_path = root.path().join("calcit.cirru");
  let wasm_out = root.path().join("wasm-out");
  let perceus_wasm_out = root.path().join("perceus-wasm-out");
  let js_out = root.path().join("js-out");
  fs::write(&snapshot_path, snapshot_src).expect("write temp snapshot");

  let (native_str, native_val) = run_native(root.path(), &snapshot_path, entry_ns);
  let wasm_val = run_wasm(root.path(), &snapshot_path, &wasm_out);
  let (js_str, js_val) = run_typed_ir_js(root.path(), &snapshot_path, &js_out);
  let perceus_wasm_val = run_perceus_wasm(root.path(), &snapshot_path, &perceus_wasm_out);

  assert_eq!(
    native_val.to_bits(),
    expected.to_bits(),
    "[{label}] native result mismatch: got {native_val} (`{native_str}`), expected {expected}"
  );
  assert_eq!(
    wasm_val.to_bits(),
    expected.to_bits(),
    "[{label}] WASM result mismatch: got {wasm_val}, expected {expected}"
  );
  assert_eq!(
    js_val.to_bits(),
    expected.to_bits(),
    "[{label}] typed-ir JS result mismatch: got {js_val} (`{js_str}`), expected {expected}"
  );
  assert_eq!(
    perceus_wasm_val.to_bits(),
    expected.to_bits(),
    "[{label}] Perceus WASM (`wasm --perceus`) result mismatch: got {perceus_wasm_val}, expected {expected}"
  );
  assert_eq!(
    native_str, js_str,
    "[{label}] native vs typed-ir JS formatted output mismatch: native=`{native_str}`, js=`{js_str}`"
  );
}

#[test]
fn parity_arithmetic_logic_strings_shadowing_control_and_recur() {
  let snapshot = r#"{} (:package |parity-core)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'parity.core/main!) (:mode :native) (:reload-fn 'parity.core/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'parity.core
    %{} 'FileEntry
      :defs $ {}
        'sum-recur $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn sum-recur (n acc)
            if (&< n 1)
              , acc
              recur (&- n 1) (&+ acc n)
          :examples $ []
          :schema $ quote $ Fn Number Number (-> Number)
        'loop-fact $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn loop-fact (n)
            loop ((k n) (acc 1))
              if (&< k 2)
                , acc
                recur (&- k 1) (&* acc k)
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'shadow-and-do $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn shadow-and-do (x)
            let
                x $ &+ x 3
                x $ do
                  &* x 10
                  &* x 2
                inner $ &+ 1
                  let
                      x $ &+ x 5
                    , x
              &+ x inner
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'string-score $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn string-score ()
            let
                s1 $ &str:concat |hello |-world
                s2 $ &str:slice s1 0 5
                s3 $ &str:replace s1 |world |calcit
                trimmed $ trim "|  abc  "
                first-len $ match (&str:first trimmed)
                  (:some ch) (&str:count ch)
                  (:none) 0
                ok1 $ if (&str:includes? s3 |calcit) 1 0
                ok2 $ if (starts-with? s1 |hello) 1 0
                ok3 $ if (ends-with? s1 |world) 1 0
                ok4 $ if (&str:empty? |) 1 0
                ok5 $ if (not (&str:empty? s2)) 1 0
                idx $ &str:find-index s1 |world
              &+ (&str:count s3)
                &+ (&str:count trimmed)
                  &+ first-len
                    &+ idx
                      &+ ok1 (&+ ok2 (&+ ok3 (&+ ok4 ok5)))
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'arith-and-logic $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn arith-and-logic ()
            let
                a $ &+ (&* 6 7) (&/ 10 2)
                b $ &number:rem 23 5
                c $ floor 3.9
                d $ ceil 2.1
                e $ round 4.6
                f $ sqrt 16
                g $ pow 2 3
                bits $ bit-or (bit-and 15 6) (bit-shl 1 3)
                logic-ok $ and (&< 1 2) (&> 5 3) (not false) (or false true) (&= a 47) (not (&= b 0))
                logic-n $ if logic-ok 10 0
              &+ a (&+ b (&+ c (&+ d (&+ e (&+ f (&+ g (&+ bits logic-n)))))))
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'run $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export run ()
            &+ (sum-recur 10 0)
              &+ (loop-fact 5)
                &+ (shadow-and-do 4)
                  &+ (string-score) (arith-and-logic)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () (run)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns parity.core
"#;

  // sum-recur(10, 0) = 55
  // loop-fact(5) = 120
  // shadow-and-do(4): x = (4 + 3) * 2 = 14; inner = 1 + (14 + 5) = 20 => 34
  // string-score():
  //   s1 = "hello-world", s3 = "hello-calcit" (len 12), trimmed = "abc" (len 3),
  //   first-len = 1, idx = 6, ok1..ok5 = 5 => 12 + 3 + 1 + 6 + 5 = 27
  // arith-and-logic():
  //   a = 42 + 5 = 47, b = 3, c = 3, d = 3, e = 5, f = 4, g = 8,
  //   bits = (15 & 6) | (1 << 3) = 6 | 8 = 14, logic-n = 10
  //   sum = 47 + 3 + 3 + 3 + 5 + 4 + 8 + 14 + 10 = 97
  // total = 55 + 120 + 34 + 27 + 97 = 333
  assert_three_way_parity("core-arith-logic-str-recur", "parity.core", snapshot, 333.0);
}

#[test]
fn parity_nominal_struct_construct_access_and_immutable_assoc() {
  let snapshot = r#"{} (:package |parity-struct)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'parity.struct/main!) (:mode :native) (:reload-fn 'parity.struct/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'parity.struct
    %{} 'FileEntry
      :defs $ {}
        'Vec2 $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Vec2 (:x Number) (:y Number)
          :examples $ []
          :schema nil
        'Player $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Player (:name String) (:pos Vec2) (:active Bool) (:role Tag)
          :examples $ []
          :schema nil
        'shift-player $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn shift-player (p dx dy)
            let
                old-pos $ :pos p
                new-pos $ &struct:with (&struct:assoc old-pos :x (&+ (:x old-pos) dx)) :y (&+ (:y old-pos) dy)
              &struct:assoc p :pos new-pos
          :examples $ []
          :schema $ quote $ Fn Player Number Number (-> Player)
        'run $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export run ()
            let
                p0 $ Player :name |Ada :pos (Vec2 :x 3 :y 4) :active true :role :admin
                p1 $ shift-player p0 7 6
                p2 $ &struct:assoc p1 :active false
                orig-preserved $ if (and (&= (:x (:pos p0)) 3) (&= (:y (:pos p0)) 4) (:active p0)) 100 0
                updated-ok $ if (and (&= (:x (:pos p1)) 10) (&= (:y (:pos p1)) 10) (not (:active p2)) (&= (:role p2) :admin)) 50 0
                name-len $ &str:count (:name p2)
              &+ orig-preserved (&+ updated-ok name-len)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () (run)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns parity.struct
"#;

  // orig-preserved = 100, updated-ok = 50, name-len("Ada") = 3 => 153
  assert_three_way_parity("nominal-struct", "parity.struct", snapshot, 153.0);
}

#[test]
fn parity_nominal_enum_match_option_result_and_let_question() {
  let snapshot = r#"{} (:package |parity-enum)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'parity.enum/main!) (:mode :native) (:reload-fn 'parity.enum/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'parity.enum
    %{} 'FileEntry
      :defs $ {}
        'Shape $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum Shape (:dot) (:circle Number) (:rect Number Number)
          :examples $ []
          :schema nil
        'area $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn area (s)
            match s
              (:dot) 1
              (:circle r) (&* r r)
              (:rect w h) (&* w h)
          :examples $ []
          :schema $ quote $ Fn Shape (-> Number)
        'area-with-wildcard $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn area-with-wildcard (s)
            match s
              (:circle r) (&* r 2)
              (:rect _ _) 15
              _ 9
          :examples $ []
          :schema $ quote $ Fn Shape (-> Number)
        'safe-div $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn safe-div (a b)
            if (&= b 0)
              Result :err |div-by-zero
              Result :ok (&/ a b)
          :examples $ []
          :schema $ quote $ Fn Number Number (-> (Result Number String))
        'chain-result $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn chain-result (a b c)
            let?
                q1 $ safe-div a b
                q2 $ safe-div q1 c
              Result :ok (&+ q1 q2)
          :examples $ []
          :schema $ quote $ Fn Number Number Number (-> (Result Number String))
        'chain-option $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn chain-option (a b)
            let-some?
                x a
                y b
              Some (&+ x y)
          :examples $ []
          :schema $ quote $ Fn (Option Number) (Option Number) (-> (Option Number))
        'run $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export run ()
            let
                s-dot $ area (Shape :dot)
                s-cir $ area (Shape :circle 5)
                s-rec $ area (Shape :rect 3 4)
                s-wc $ &+ (area-with-wildcard (Shape :dot)) (area-with-wildcard (Shape :rect 2 3))
                r-ok $ match (chain-result 24 2 3)
                  (:ok v) v
                  (:err _) -1
                r-err $ match (chain-result 24 0 3)
                  (:ok v) v
                  (:err msg) (&str:count msg)
                o-some $ match (chain-option (Some 10) (Some 20))
                  (:some v) v
                  (:none) -1
                o-none $ match (chain-option (Some 10) None)
                  (:some v) v
                  (:none) 7
              &+ s-dot (&+ s-cir (&+ s-rec (&+ s-wc (&+ r-ok (&+ r-err (&+ o-some o-none))))))
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () (run)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns parity.enum
"#;

  // s-dot = 1, s-cir = 25, s-rec = 12, s-wc = 9 + 15 = 24
  // r-ok: q1 = 12, q2 = 4 => 16
  // r-err: len("div-by-zero") = 11
  // o-some = 30, o-none = 7
  // total = 1 + 25 + 12 + 24 + 16 + 11 + 30 + 7 = 126
  assert_three_way_parity("nominal-enum-option-result-letq", "parity.enum", snapshot, 126.0);
}

#[test]
fn parity_typed_collections_list_map_set() {
  let snapshot = r#"{} (:package |parity-coll)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'parity.coll/main!) (:mode :native) (:reload-fn 'parity.coll/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'parity.coll
    %{} 'FileEntry
      :defs $ {}
        'list-score $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn list-score ()
            let
                xs $ [] 10 20 30
                xs2 $ &list:assoc xs 1 99
                xs3 $ append xs2 40
                c1 $ &list:count xs
                c3 $ &list:count xs3
                n-orig $ &list:nth xs 1
                n-upd $ &list:nth xs3 1
                has-2 $ if (&list:contains? xs 2) 1 0
                has-9 $ if (&list:contains? xs 9) 1 0
                inc-40 $ if (&list:includes? xs3 40) 1 0
                sum-xs3 $ foldl xs3 0 (fn (acc x) (hint-fn $ Fn Number Number (-> Number)) (&+ acc x))
              &+ c1 (&+ c3 (&+ n-orig (&+ n-upd (&+ has-2 (&+ has-9 (&+ inc-40 sum-xs3))))))
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'map-score $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn map-score ()
            let
                m0 $ &{} :a 10 :b 20
                m1 $ &map:assoc m0 :c 30
                m2 $ &map:dissoc m1 :a
                c0 $ &map:count m0
                c2 $ &map:count m2
                v-b $ match (&map:get m2 :b)
                  (:some v) v
                  (:none) 0
                v-a-gone $ match (&map:get m2 :a)
                  (:some v) v
                  (:none) 5
                orig-has-a $ if (&map:contains? m0 :a) 1 0
                new-has-c $ if (&map:contains? m2 :c) 1 0
                new-has-a $ if (&map:contains? m2 :a) 1 0
              &+ c0 (&+ c2 (&+ v-b (&+ v-a-gone (&+ orig-has-a (&+ new-has-c new-has-a)))))
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'set-score $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn set-score ()
            let
                s0 $ #{} :x :y
                s1 $ &include s0 :z
                s2 $ &exclude s1 :x
                c0 $ &set:count s0
                c2 $ &set:count s2
                orig-x $ if (&set:includes? s0 :x) 1 0
                new-z $ if (&set:includes? s2 :z) 1 0
                new-x $ if (&set:includes? s2 :x) 1 0
              &+ c0 (&+ c2 (&+ orig-x (&+ new-z new-x)))
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'run $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export run ()
            &+ (list-score) (&+ (map-score) (set-score))
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () (run)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns parity.coll
"#;

  // list-score:
  //   c1=3, c3=4, n-orig=20, n-upd=99, has-2=1, has-9=0, inc-40=1, sum-xs3=10+99+30+40=179
  //   => 3 + 4 + 20 + 99 + 1 + 0 + 1 + 179 = 307
  // map-score:
  //   c0=2, c2=2, v-b=20, v-a-gone=5, orig-has-a=1, new-has-c=1, new-has-a=0
  //   => 2 + 2 + 20 + 5 + 1 + 1 + 0 = 31
  // set-score:
  //   c0=2, c2=2, orig-x=1, new-z=1, new-x=0
  //   => 2 + 2 + 1 + 1 + 0 = 6
  // total = 307 + 31 + 6 = 344
  assert_three_way_parity("typed-collections", "parity.coll", snapshot, 344.0);
}

#[test]
fn parity_traits_dyn_dispatch_and_any_box_downcast() {
  let snapshot = r#"{} (:package |parity-traits)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'parity.traits/main!) (:mode :native) (:reload-fn 'parity.traits/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'parity.traits
    %{} 'FileEntry
      :defs $ {}
        'Scoreable $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait Scoreable
            .score $ Fn Self (-> Number)
          :examples $ []
          :schema nil
        'Card $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Card (:rank Number) (:bonus Number) (:impls Scoreable)
          :examples $ []
          :schema nil
        'Card:Scoreable $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl Card Scoreable
            .score $ fn (self)
              hint-fn $ Fn Card (-> Number)
              &+ (:rank self) (:bonus self)
          :examples $ []
          :schema nil
        'Token $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Token (:weight Number) (:impls Scoreable)
          :examples $ []
          :schema nil
        'Token:Scoreable $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl Token Scoreable
            .score $ fn (self)
              hint-fn $ Fn Token (-> Number)
              &* (:weight self) 3
          :examples $ []
          :schema nil
        'eval-dyn $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn eval-dyn (obj)
            &+ (&trait-call Scoreable :score obj) (.score obj)
          :examples $ []
          :schema $ quote $ Fn (Dyn Scoreable) (-> Number)
        'any-roundtrip $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn any-roundtrip (card)
            let
                b-num $ any:box 42
                b-card $ any:box card
                n-hit $ match (any:downcast b-num Number)
                  (:some v) v
                  (:none) 0
                n-miss $ match (any:downcast b-num String)
                  (:some s) (&str:count s)
                  (:none) 10
                c-hit $ match (any:downcast b-card Card)
                  (:some c) (.score c)
                  (:none) 0
                c-miss $ match (any:downcast b-card Token)
                  (:some t) (.score t)
                  (:none) 20
              &+ n-hit (&+ n-miss (&+ c-hit c-miss))
          :examples $ []
          :schema $ quote $ Fn Card (-> Number)
        'run $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export run ()
            let
                c $ Card :rank 7 :bonus 5
                t $ Token :weight 9
                direct-c $ .score c
                direct-t $ &trait-call Scoreable :score t
                dyn-c $ eval-dyn (dyn:box c Scoreable)
                dyn-t $ eval-dyn (dyn:box t Scoreable)
                any-v $ any-roundtrip c
              &+ direct-c (&+ direct-t (&+ dyn-c (&+ dyn-t any-v)))
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () (run)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns parity.traits
"#;

  // c.score = 12, t.score = 27
  // direct-c = 12, direct-t = 27
  // dyn-c = 24, dyn-t = 54
  // any-v: n-hit = 42, n-miss = 10, c-hit = 12, c-miss = 20 => 84
  // total = 12 + 27 + 24 + 54 + 84 = 201
  assert_three_way_parity("traits-dyn-any-box", "parity.traits", snapshot, 201.0);
}

#[test]
fn parity_cross_module_traits_and_structural_collection_ops() {
  let snapshot = r#"{} (:package |parity-xmod)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'parity.app/main!) (:mode :native) (:reload-fn 'parity.app/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'parity.types $ %{} 'FileEntry
      :defs $ {}
        'Measure $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait Measure
            .measure $ Fn Self (-> Number)
          :examples $ []
          :schema nil
        'KeyPair $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct KeyPair (:k Number) (:v Number) (:impls Measure)
          :examples $ []
          :schema nil
        'KeyPair:Measure $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl KeyPair Measure
            .measure $ fn (self)
              hint-fn $ Fn KeyPair (-> Number)
              &+ (:k self) (:v self)
          :examples $ []
          :schema nil
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns parity.types
    'parity.app $ %{} 'FileEntry
      :defs $ {}
        'run-dyn $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn run-dyn (m)
            &+ (.measure m) (&trait-call Measure :measure m)
          :examples $ []
          :schema $ quote $ Fn (Dyn Measure) (-> Number)
        'poly-coll-score $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn poly-coll-score ()
            let
                kp1 $ KeyPair :k 2 :v 3
                kp1-copy $ KeyPair :k 2 :v 3
                kp2 $ KeyPair :k 4 :v 5
                xs $ [] 1 2 3
                xs-rev $ reverse xs
                xs-rest $ rest xs
                xs-upd $ assoc xs 0 10
                m0 $ &{} :a 1
                m1 $ &map:assoc m0 :b 2 :c 3
                m2 $ dissoc m1 :a :b
                sm $ &{} kp1 77
                sm-hit $ match (&map:get sm kp1-copy)
                  (:some v) v
                  (:none) 0
                ss $ #{} kp1 kp2
                ss-has $ if (contains? ss kp1-copy) 10 0
                ss-u $ &union (#{} :a :b) (#{} :b :c)
                ss-d $ &difference (#{} :a :b :c) (#{} :b)
                ss-i $ &set:intersection (#{} :a :b :c) (#{} :b :c :d)
                list-c $ count xs-upd
                map-c $ count m2
                set-c $ &+ (count ss-u) (&+ (count ss-d) (count ss-i))
                first-rev $ &list:nth xs-rev 0
                first-rest $ &list:nth xs-rest 0
                first-upd $ &list:nth xs-upd 0
                m2-has-c $ if (contains? m2 :c) 1 0
                m2-has-a $ if (contains? m2 :a) 1 0
                list-emp $ if (empty? xs) 1 0
              &+ sm-hit
                &+ ss-has
                  &+ list-c
                    &+ map-c
                      &+ set-c
                        &+ first-rev
                          &+ first-rest
                            &+ first-upd
                              &+ m2-has-c (&+ m2-has-a list-emp)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'run $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export run ()
            let
                kp $ KeyPair :k 10 :v 20
                direct $ .measure kp
                via-dyn $ run-dyn (dyn:box kp Measure)
              &+ direct (&+ via-dyn (poly-coll-score))
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () (run)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns parity.app
          :require
            parity.types :refer $ Measure KeyPair
"#;

  // direct = 30, via-dyn = 60
  // poly-coll-score:
  //   sm-hit = 77, ss-has = 10, list-c = 3, map-c = 1, set-c = 3 + 2 + 2 = 7
  //   first-rev = 3, first-rest = 2, first-upd = 10, m2-has-c = 1, m2-has-a = 0, list-emp = 0
  //   poly-coll-score = 77 + 10 + 3 + 1 + 7 + 3 + 2 + 10 + 1 = 114
  // total = 30 + 60 + 114 = 204
  assert_three_way_parity("cross-module-traits-and-structural-coll", "parity.app", snapshot, 204.0);
}

#[test]
fn parity_enum_traits_recursive_match_recur_and_floats() {
  let snapshot = r#"{} (:package |parity-extra)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'parity.extra/main!) (:mode :native) (:reload-fn 'parity.extra/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'parity.extra
    %{} 'FileEntry
      :defs $ {}
        'Eval $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait Eval
            .eval $ Fn Self (-> Number)
          :examples $ []
          :schema nil
        'Expr $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum Expr (:lit Number) (:add Number Number) (:impls Eval)
          :examples $ []
          :schema nil
        'Expr:Eval $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl Expr Eval
            .eval $ fn (self)
              hint-fn $ Fn Expr (-> Number)
              match self
                (:lit n) n
                (:add a b) (&+ a b)
          :examples $ []
          :schema nil
        'Node $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Node (:val Number) (:next (Option parity.extra/Node))
          :examples $ []
          :schema nil
        'sum-chain $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn sum-chain (head)
            loop ((cur head) (acc 0))
              match cur
                (:none) acc
                (:some node) (recur (:next node) (&+ acc (:val node)))
          :examples $ []
          :schema $ quote $ Fn (Option Node) (-> Number)
        'eval-dyn $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn eval-dyn (e)
            .eval e
          :examples $ []
          :schema $ quote $ Fn (Dyn Eval) (-> Number)
        'extra-ops $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn extra-ops ()
            let
                xs $ &list:concat (prepend ([] 2 3) 1) ([] 4 5)
                sliced $ &list:slice xs 1 4
                dissoced $ &list:dissoc sliced 1
                f-val $ match (&list:first dissoced)
                  (:some v) v
                  (:none) 0
                l-val $ match (&list:last dissoced)
                  (:some v) v
                  (:none) 0
                merged $ &merge (&{} :a 1 :b 2) (&{} :b 20 :c 30)
                m-b $ match (&map:get merged :b)
                  (:some v) v
                  (:none) 0
                m-c $ match (&map:get merged :c)
                  (:some v) v
                  (:none) 0
                s-rest $ &str:rest |abcd
                s-nth-ok $ match (&str:nth s-rest 1)
                  (:some ch) (if (&= ch |c) 1 0)
                  (:none) 0
                s-nth-miss $ match (&str:nth s-rest 9)
                  (:some _) 0
                  (:none) 1
                s-has $ if (&str:contains? s-rest 2) 1 0
                s-cmp $ &str:compare |apple |banana
                fr $ &number:fract 3.25
                rem-neg $ &number:rem -7 4
                is-int $ if (and (integer? 4) (not (integer? 4.5))) 1 0
              &+ f-val
                &+ l-val
                  &+ m-b
                    &+ m-c
                      &+ s-nth-ok
                        &+ s-nth-miss
                          &+ s-has
                            &+ s-cmp
                              &+ fr (&+ rem-neg is-int)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'run $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export run ()
            let
                e1 $ Expr :lit 11
                e2 $ Expr :add 5 7
                v-enum $ &+ (.eval e1) (eval-dyn (dyn:box e2 Eval))
                chain $ Some (Node :val 3 :next (Some (Node :val 4 :next (Some (Node :val 5 :next None)))))
                v-chain $ sum-chain chain
              &+ v-enum (&+ v-chain (extra-ops))
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () (run)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns parity.extra
"#;

  // v-enum = 11 + 12 = 23
  // v-chain = 3 + 4 + 5 = 12
  // extra-ops:
  //   xs = [1 2 3 4 5], sliced = [2 3 4], dissoced = [2 4]
  //   f-val = 2, l-val = 4, m-b = 20, m-c = 30
  //   s-rest = "bcd", s-nth-ok = 1, s-nth-miss = 1, s-has = 1, s-cmp = -1
  //   fr = 0.25, rem-neg = -3, is-int = 1
  //   extra-ops = 2 + 4 + 20 + 30 + 1 + 1 + 1 + (-1) + 0.25 + (-3) + 1 = 56.25
  // total = 23 + 12 + 56.25 = 91.25
  assert_three_way_parity("enum-traits-recur-floats", "parity.extra", snapshot, 91.25);
}
