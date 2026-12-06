use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn run_calcit_js_typed_ir(home: &Path, snapshot: &Path, emit_path: &Path) -> Output {
  Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("HOME", home)
    .env("NO_COLOR", "1")
    .args(["--tips-level", "none"])
    .arg(snapshot)
    .args(["js", "--typed-ir", "--emit-path"])
    .arg(emit_path)
    .output()
    .expect("Calcit CLI should run")
}

#[test]
fn typed_ir_js_cli_emits_and_runs_static_core_program_in_node() {
  let root = tempfile::tempdir().expect("create temp workspace");
  let snapshot_path = root.path().join("calcit.cirru");
  let emit_path = root.path().join("js-out");

  let snapshot = r#"{} (:package |typed-ir-cli-preview)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.main/main!) (:mode :js) (:reload-fn 'demo.main/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'demo.geom $ %{} 'FileEntry
      :defs $ {}
        'Point $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Point (:x Number) (:y Number)
          :examples $ []
          :schema nil
        'Shape $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum Shape (:circle Number) (:rect Number Number)
          :examples $ []
          :schema nil
        'move-point $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn move-point (p dx)
            let
                next-x $ &+ (:x p) dx
                moved $ &struct:assoc p :x next-x
              &struct:with moved :y (&+ (:y moved) 1)
          :examples $ []
          :schema $ quote $ Fn Point Number (-> Point)
        'shape-area $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn shape-area (s)
            match s
              (:circle r) (&* r r)
              (:rect w h) (&* w h)
          :examples $ []
          :schema $ quote $ Fn Shape (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.geom
    'demo.main $ %{} 'FileEntry
      :defs $ {}
        'collection-score $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn collection-score ()
            let
                nums $ [] 1 2 3
                tags $ #{} :a :b
                scores $ &{} :x 10 :y 20
              &+ (&list:count nums) (&+ (&set:count tags) (&map:count scores))
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'box-roundtrip $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn box-roundtrip (n)
            let
                boxed $ any:box n
                hit $ any:downcast boxed Number
                miss $ any:downcast boxed String
                hit-val $ match hit
                  (:some v) v
                  (:none) 0
                miss-val $ match miss
                  (:some s) (&str:count s)
                  (:none) 100
              &+ hit-val miss-val
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                p $ Point :x 1 :y 2
                p2 $ move-point p 3
                s1 $ Shape :circle (:x p2)
                s2 $ Shape :rect (:x p2) (:y p2)
              &+ (&+ (shape-area s1) (shape-area s2)) (&+ (collection-score) (box-roundtrip 7))
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.main
          :require
            demo.geom :refer $ Point Shape move-point shape-area
"#;

  fs::write(&snapshot_path, snapshot).expect("write temp snapshot");

  let output = run_calcit_js_typed_ir(root.path(), &snapshot_path, &emit_path);
  let stdout = String::from_utf8_lossy(&output.stdout);
  let stderr = String::from_utf8_lossy(&output.stderr);
  assert!(
    output.status.success(),
    "calcit js --typed-ir failed:\nstdout:\n{stdout}\nstderr:\n{stderr}"
  );

  let geom_mjs = emit_path.join("demo.geom.mjs");
  let main_mod_mjs = emit_path.join("demo.main.mjs");
  let runner_mjs = emit_path.join("main.mjs");
  assert!(geom_mjs.is_file(), "missing {}", geom_mjs.display());
  assert!(main_mod_mjs.is_file(), "missing {}", main_mod_mjs.display());
  assert!(runner_mjs.is_file(), "missing {}", runner_mjs.display());

  let emitted_lines: Vec<_> = stdout.lines().filter_map(|line| line.strip_prefix("emitted: ")).collect();
  for expected in [&geom_mjs, &main_mod_mjs, &runner_mjs] {
    let expected_str = expected.to_string_lossy();
    assert!(
      emitted_lines.iter().any(|line| *line == expected_str),
      "expected `{expected_str}` in emitted list, got:\n{stdout}"
    );
  }

  // Verify Node.js executes the emitted ES Modules and produces exact expected output:
  // p2 = (4, 3) => circle(4)=16, rect(4,3)=12
  // collection-score() = 3 + 2 + 2 = 7
  // box-roundtrip(7) = 7 + 100 = 107
  // total = 16 + 12 + 7 + 107 = 142
  let node_check = Command::new("node").arg("--version").output();
  assert!(
    node_check.as_ref().is_ok_and(|o| o.status.success()),
    "node is required to execute emitted typed-ir ES modules"
  );
  let node_out = Command::new("node")
    .arg(&runner_mjs)
    .output()
    .expect("execute node on emitted main.mjs");
  assert!(
    node_out.status.success(),
    "node execution failed:\nstdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&node_out.stdout),
    String::from_utf8_lossy(&node_out.stderr)
  );
  assert_eq!(String::from_utf8_lossy(&node_out.stdout).trim(), "142");
}

#[test]
fn typed_ir_js_cli_rejects_unisolated_dynamic_with_clear_error() {
  let root = tempfile::tempdir().expect("create temp workspace");
  let snapshot_path = root.path().join("calcit.cirru");
  let emit_path = root.path().join("js-out");

  // `(:open :reflect)` is accepted by normal preprocessing, but must be rejected
  // by the Typed Core IR static-core audit under `js --typed-ir`.
  let snapshot = r#"{} (:package |typed-ir-cli-dynamic-fail)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.dyn/main!) (:mode :js) (:reload-fn 'demo.dyn/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.dyn
    %{} 'FileEntry
      :defs $ {}
        'id-open $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn id-open (x) x
          :examples $ []
          :schema $ quote $ Fn Dynamic (-> Dynamic) (:open :reflect)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            id-open 42
          :examples $ []
          :schema $ quote $ Fn (-> Dynamic) (:open :reflect)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.dyn
"#;

  fs::write(&snapshot_path, snapshot).expect("write dynamic snapshot");

  let output = run_calcit_js_typed_ir(root.path(), &snapshot_path, &emit_path);
  let combined = format!(
    "{}\n{}",
    String::from_utf8_lossy(&output.stdout),
    String::from_utf8_lossy(&output.stderr)
  );
  assert!(
    !output.status.success(),
    "expected js --typed-ir to reject unisolated Dynamic, but it succeeded:\n{combined}"
  );
  assert!(
    combined.contains("static-core audit") && combined.contains("Dynamic"),
    "expected clear static-core Dynamic audit error, got:\n{combined}"
  );
}

#[test]
fn typed_ir_js_cli_rejects_unsupported_proc_with_clear_error() {
  let root = tempfile::tempdir().expect("create temp workspace");
  let snapshot_path = root.path().join("calcit.cirru");
  let emit_path = root.path().join("js-out");

  let snapshot = r#"{} (:package |typed-ir-cli-unsupported-proc-fail)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.unsupported/main!) (:mode :js) (:reload-fn 'demo.unsupported/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.unsupported
    %{} 'FileEntry
      :defs $ {}
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            &get-os
          :examples $ []
          :schema $ quote $ Fn (-> Tag)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.unsupported
"#;

  fs::write(&snapshot_path, snapshot).expect("write unsupported-proc snapshot");

  let output = run_calcit_js_typed_ir(root.path(), &snapshot_path, &emit_path);
  let combined = format!(
    "{}\n{}",
    String::from_utf8_lossy(&output.stdout),
    String::from_utf8_lossy(&output.stderr)
  );
  assert!(
    !output.status.success(),
    "expected js --typed-ir to reject unsupported proc `&get-os`, but it succeeded:\n{combined}"
  );
  assert!(
    combined.contains("unsupported proc") && combined.contains("typed-ir"),
    "expected clear unsupported proc error, got:\n{combined}"
  );
}

#[test]
fn typed_ir_js_cli_emits_and_runs_static_core_domain_with_js_ffi_node_adapter() {
  let root = tempfile::tempdir().expect("create temp workspace");
  let snapshot_path = root.path().join("calcit.cirru");
  let emit_path = root.path().join("js-out");

  let snapshot = r#"{} (:package |typed-ir-js-ffi-e2e)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.adapter/main!) (:mode :js) (:reload-fn 'demo.adapter/main!) (:target :node)
      :feature-policy $ {} (:js-ffi :error)
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'demo.domain $ %{} 'FileEntry
      :defs $ {}
        'BatchReport $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct BatchReport (:label String) (:total Number)
          :examples $ []
          :schema nil
        '*runs $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defref *runs 0
          :examples $ []
          :schema $ quote $ Ref Number
        'compute-batch! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn compute-batch! (tag-prefix scores bonus)
            let
                prev $ deref *runs
                _ $ reset! *runs (+ prev 1)
                run-no $ .deref *runs
                extended $ concat scores ([] 5 6)
                doubled $ map extended $ fn (x) (* x 2)
                kept $ filter doubled $ fn (x) (>= x 6)
                top-three $ slice kept 0 (Some 3)
                sum-top $ reduce top-three 0 +
                clean-tag $ slice (trim tag-prefix) 0 (Some 7)
                label $ join-string ([] clean-tag (to-string run-no)) |#
              BatchReport :label label :total (+ sum-top bonus)
          :examples $ []
          :schema $ quote $ Fn String (List Number) Number (-> BatchReport) (:features :state)
        'format-report $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn format-report (report)
            str (:label report) |= (to-string (:total report))
          :examples $ []
          :schema $ quote $ Fn BatchReport (-> String)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.domain
    'demo.adapter $ %{} 'FileEntry
      :defs $ {}
        'RunnerHost $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defexternal RunnerHost (:target :node)
            :names $ {} (:run-plugin! |runPlugin)
            :host-name 'String
            .run-plugin! $ Fn RunnerHost JsCallable (-> Number)
          :examples $ []
          :schema $ quote Trait
        'create-runner-host $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn create-runner-host (host-name) (raise |host-only)
          :examples $ []
          :ffi $ {} (:target :node)
            :js $ {} (:inline "|(hostName) => ({ hostName, runPlugin(fn) { return fn(10) + 5; } })")
          :schema $ quote $ Fn String (-> JsObject) (:features :js-ffi)
        'create-triple-plugin $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn create-triple-plugin () (raise |host-only)
          :examples $ []
          :ffi $ {} (:target :node)
            :js $ {} (:inline "|() => (n) => n * 3")
          :schema $ quote $ Fn (-> JsObject) (:features :js-ffi)
        'create-incomplete-host $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn create-incomplete-host () (raise |host-only)
          :examples $ []
          :ffi $ {} (:target :node)
            :js $ {} (:inline "|() => ({ hostName: 'missing-method' })")
          :schema $ quote $ Fn (-> JsObject) (:features :js-ffi)
        'create-uint8-view $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn create-uint8-view () (raise |host-only)
          :examples $ []
          :ffi $ {} (:target :node)
            :js $ {} (:inline "|() => new Uint8Array([1, 2])")
          :schema $ quote $ Fn (-> JsObject) (:features :js-ffi)
        'execute-with-host! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn execute-with-host! (raw-host raw-plugin)
            let
                runner $ js-cast raw-host RunnerHost
                plugin $ js-callable raw-plugin
                plugin-score $ .run-plugin! runner plugin
                try-valid-bonus $ match (try-js-cast raw-host RunnerHost)
                  (:some narrowed) (if (= (.-host-name narrowed) |node-ok) 7 0)
                  (:none) 0
                try-missing-bonus $ match (try-js-cast (create-incomplete-host) RunnerHost)
                  (:some _narrowed) 0
                  (:none) 3
                try-buffer-bonus $ match (try-js-cast (create-uint8-view) RunnerHost)
                  (:some _narrowed) 0
                  (:none) 5
                upper-name $ .to-upper-case (js-string (.-host-name runner))
                normalized $ .replace (js-string upper-name) |- |:
                code0 $ match (.char-code-at (js-string normalized) 0)
                  (:some c) c
                  (:none) 0
                code-oob $ match (.char-code-at (js-string normalized) 50)
                  (:some c) c
                  (:none) 2
                typeof-ok $ if (= (js/typeof plugin) |function) 1 0
                bonus $ + plugin-score try-valid-bonus try-missing-bonus try-buffer-bonus code0 code-oob typeof-ok
                report $ compute-batch! normalized ([] 1 2 3 4) bonus
              format-report report
          :examples $ []
          :schema $ quote $ Fn JsObject JsObject (-> String) (:features :js-ffi :state)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            execute-with-host! (create-runner-host |node-ok) (create-triple-plugin)
          :examples $ []
          :schema $ quote $ Fn (-> String) (:features :js-ffi :state)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.adapter
          :require
            demo.domain :refer $ BatchReport compute-batch! format-report
"#;

  fs::write(&snapshot_path, snapshot).expect("write js-ffi e2e snapshot");

  // 1. Verify `analyze typed-ir` (pure Static Core audit):
  //    - `demo.domain` is pure Static Core and MUST pass (`"clean":true`).
  //    - `demo.adapter` contains `JsHostBoundary` / `:ffi :js` and MUST be flagged (`"clean":false`).
  let domain_audit = Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("HOME", root.path())
    .env("NO_COLOR", "1")
    .args(["--tips-level", "none"])
    .arg(&snapshot_path)
    .args(["analyze", "typed-ir", "--ns", "demo.domain", "--format", "json"])
    .output()
    .expect("run analyze typed-ir on demo.domain");
  let domain_json: serde_json::Value = serde_json::from_slice(&domain_audit.stdout).expect("parse demo.domain typed-ir JSON");
  assert_eq!(domain_json["data"]["status"], "passed", "got: {domain_json}");
  assert_eq!(domain_json["data"]["audit"]["clean"], true, "got: {domain_json}");
  assert_eq!(domain_json["data"]["core_lint"]["verified"], true, "got: {domain_json}");

  let adapter_audit = Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("HOME", root.path())
    .env("NO_COLOR", "1")
    .args(["--tips-level", "none"])
    .arg(&snapshot_path)
    .args(["analyze", "typed-ir", "--ns", "demo.adapter", "--format", "json"])
    .output()
    .expect("run analyze typed-ir on demo.adapter");
  let adapter_json: serde_json::Value = serde_json::from_slice(&adapter_audit.stdout).expect("parse demo.adapter typed-ir JSON");
  assert_eq!(adapter_json["data"]["status"], "failed", "got: {adapter_json}");
  assert_eq!(
    adapter_json["data"]["audit"]["clean"], false,
    "pure static-core audit must flag JsHostBoundary in demo.adapter, got: {adapter_json}"
  );
  let js_locs = adapter_json["data"]["audit"]["js_host_boundary_expressions"]
    .as_array()
    .expect("js_host_boundary_expressions must be an array");
  assert!(
    js_locs.iter().any(|loc| loc.as_str() == Some("demo.adapter/execute-with-host!")),
    "expected demo.adapter/execute-with-host! in js_host_boundary_expressions, got: {js_locs:?}"
  );
  assert_eq!(
    adapter_json["data"]["core_lint"]["verified"], false,
    "portable Core Lint must reject :js-ffi adapter, got: {adapter_json}"
  );
  let lint_errors = adapter_json["data"]["core_lint"]["errors"]
    .as_array()
    .expect("core_lint.errors must be an array");
  assert!(
    lint_errors.iter().any(|err| err["kind"] == "js-host-boundary"),
    "expected js-host-boundary Core Lint error in demo.adapter, got: {lint_errors:?}"
  );

  // 2. Verify `calcit js --typed-ir` compiles both namespaces cleanly and executes in Node.js!
  let output = run_calcit_js_typed_ir(root.path(), &snapshot_path, &emit_path);
  let stdout = String::from_utf8_lossy(&output.stdout);
  let stderr = String::from_utf8_lossy(&output.stderr);
  assert!(
    output.status.success(),
    "calcit js --typed-ir failed on static-core + :js-ffi program:\nstdout:\n{stdout}\nstderr:\n{stderr}"
  );

  let domain_mjs = emit_path.join("demo.domain.mjs");
  let adapter_mjs = emit_path.join("demo.adapter.mjs");
  let runner_mjs = emit_path.join("main.mjs");
  assert!(domain_mjs.is_file(), "missing {}", domain_mjs.display());
  assert!(adapter_mjs.is_file(), "missing {}", adapter_mjs.display());
  assert!(runner_mjs.is_file(), "missing {}", runner_mjs.display());

  // Expected Node.js result:
  // - plugin-score: 10 * 3 + 5 = 35
  // - try-js-cast bonuses: valid = 7, missing-method = 3, Uint8Array = 5 => 15
  // - upper-name: "NODE-OK" -> normalized: "NODE:OK"
  // - code0 ('N') = 78, code-oob = 2, typeof-ok = 1 => bonus = 35 + 15 + 78 + 2 + 1 = 131
  // - extended = [1, 2, 3, 4, 5, 6] -> doubled = [2, 4, 6, 8, 10, 12]
  // - kept (>= 6) = [6, 8, 10, 12] -> top-three = [6, 8, 10] -> sum-top = 24
  // - total = 24 + 131 = 155, run-no = 1 -> "NODE:OK#1=155"
  let node_out = Command::new("node")
    .arg(&runner_mjs)
    .output()
    .expect("execute node on emitted main.mjs");
  assert!(
    node_out.status.success(),
    "node execution failed:\nstdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&node_out.stdout),
    String::from_utf8_lossy(&node_out.stderr)
  );
  assert_eq!(String::from_utf8_lossy(&node_out.stdout).trim(), "NODE:OK#1=155");
}

#[test]
fn typed_ir_js_cli_still_rejects_dynamic_inside_js_ffi_adapter() {
  let root = tempfile::tempdir().expect("create temp workspace");
  let snapshot_path = root.path().join("calcit.cirru");
  let emit_path = root.path().join("js-out");

  let snapshot = r#"{} (:package |typed-ir-js-ffi-dyn-reject)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.dynffi/main!) (:mode :js) (:reload-fn 'demo.dynffi/main!) (:target :node)
      :feature-policy $ {} (:js-ffi :error)
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.dynffi
    %{} 'FileEntry
      :defs $ {}
        'leak-open $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn leak-open (x) x
          :examples $ []
          :schema $ quote $ Fn Dynamic (-> Dynamic) (:open :reflect) (:features :js-ffi)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            leak-open 1
          :examples $ []
          :schema $ quote $ Fn (-> Dynamic) (:open :reflect) (:features :js-ffi)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.dynffi
"#;

  fs::write(&snapshot_path, snapshot).expect("write dynamic js-ffi snapshot");

  let output = run_calcit_js_typed_ir(root.path(), &snapshot_path, &emit_path);
  let combined = format!(
    "{}\n{}",
    String::from_utf8_lossy(&output.stdout),
    String::from_utf8_lossy(&output.stderr)
  );
  assert!(
    !output.status.success(),
    "expected js --typed-ir to reject Dynamic even with :features :js-ffi, got:\n{combined}"
  );
  assert!(
    combined.contains("static-core audit") && combined.contains("Dynamic"),
    "expected static-core Dynamic audit error, got:\n{combined}"
  );
}
