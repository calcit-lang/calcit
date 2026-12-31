use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn run_calcit_js_typed_ir(home: &Path, snapshot: &Path, emit_path: &Path) -> Output {
  Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("HOME", home)
    .env("NO_COLOR", "1")
    .args(["--tips-level", "none"])
    .arg(snapshot)
    .args(["js", "--emit-path"])
    .arg(emit_path)
    .output()
    .expect("Calcit CLI should run")
}

#[test]
fn typed_ir_js_cli_joins_named_union_map_and_callback_without_accepting_invalid_values() {
  let root = tempfile::tempdir().expect("create temp workspace");
  let snapshot_path = root.path().join("calcit.cirru");
  let emit_path = root.path().join("js-out");
  let snapshot = include_str!("../fixtures/nested_union_map_callback.cirru");
  fs::write(&snapshot_path, snapshot).expect("write snapshot");

  let output = run_calcit_js_typed_ir(root.path(), &snapshot_path, &emit_path);
  assert!(
    output.status.success(),
    "typed JS generation failed:\n{}",
    String::from_utf8_lossy(&output.stderr)
  );
  let node = Command::new("node")
    .args([
      "--input-type=module",
      "-e",
      r#"
import assert from 'node:assert/strict';
import { choose } from './app.main.mjs';
const immediate = choose('GET');
let delayed;
choose('POST')(value => { delayed = value; });
for (const value of [immediate, delayed]) {
  assert.equal(value.get(Symbol.for(':code')), 200);
  assert.equal(value.get(Symbol.for(':body')), 'ok');
}
const missing = choose('OTHER');
assert.equal(missing.get(Symbol.for(':code')), 404);
assert.equal(missing.get(Symbol.for(':body')), 'missing');
"#,
    ])
    .current_dir(&emit_path)
    .output()
    .expect("run generated JavaScript");
  assert!(
    node.status.success(),
    "generated JS failed:\n{}",
    String::from_utf8_lossy(&node.stderr)
  );

  let short_names = snapshot.replacen("(Map Tag app.main/ResponseField)", "(Map Tag ResponseField)", 2);
  assert_ne!(short_names, snapshot, "fixture must contain named union members");
  fs::write(&snapshot_path, &short_names).expect("write short-name snapshot");
  let short_output = run_calcit_js_typed_ir(root.path(), &snapshot_path, &root.path().join("short-js"));
  assert!(
    short_output.status.success(),
    "short-name union failed:\n{}",
    String::from_utf8_lossy(&short_output.stderr)
  );

  let (before, after) = short_names.rsplit_once("(:body |ok)").expect("immediate map value in fixture");
  let invalid = format!("{before}(:body true){after}");
  fs::write(&snapshot_path, invalid).expect("write invalid snapshot");
  let invalid_output = run_calcit_js_typed_ir(root.path(), &snapshot_path, &root.path().join("invalid-js"));
  assert!(!invalid_output.status.success(), "a Boolean outside ResponseField must be rejected");
  assert!(String::from_utf8_lossy(&invalid_output.stderr).contains("E_FN_RETURN_UNPROVEN"));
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

fn run_calcit_native(home: &Path, snapshot: &Path) -> Output {
  Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("HOME", home)
    .env("NO_COLOR", "1")
    .env("CALCIT_PROOF_AUDIT", "0")
    .args(["--tips-level", "none"])
    .arg(snapshot)
    .output()
    .expect("Calcit native CLI should run")
}

fn extract_parity_lines(stdout: &str) -> Vec<String> {
  stdout
    .lines()
    .filter_map(|line| {
      let trimmed = line.trim();
      trimmed.starts_with("PARITY:").then(|| trimmed.to_owned())
    })
    .collect()
}

#[test]
fn typed_ir_js_cli_native_vs_node_parity_for_defref_watches_lifecycle_collections_buffer_tuple_and_stdlib() {
  let root = tempfile::tempdir().expect("create temp workspace");
  let snapshot_path = root.path().join("calcit.cirru");
  let emit_path = root.path().join("js-out");

  let snapshot = r#"{} (:package |typed-ir-native-node-parity)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'parity.app/main!) (:mode :native) (:reload-fn 'parity.app/reload!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'parity.model $ %{} 'FileEntry
      :defs $ {}
        'Coord $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Coord (:x Number) (:y Number)
          :examples $ []
          :schema nil
        'make-coord $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn make-coord (x y)
            Coord :x x :y y
          :examples $ []
          :schema $ quote $ Fn Number Number (-> Coord)
        'make-tag-pair $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn make-tag-pair (k v)
            [] k v
          :examples $ []
          :schema $ quote $ Fn Tag Number (-> (Tuple Tag Number))
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns parity.model
    'parity.app $ %{} 'FileEntry
      :defs $ {}
        '*store $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defref *store 10
          :examples $ []
          :schema $ quote $ Ref Number
        '*watch-log $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defref *watch-log ([])
          :examples $ []
          :schema $ quote $ Ref (List String)
        '*side-effects $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defref *side-effects 0
          :examples $ []
          :schema $ quote $ Ref Number
        'tick! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn tick! (delta)
            let
                next $ swap! *side-effects + delta
              , next
          :examples $ []
          :schema $ quote $ Fn Number (-> Number) (:features :state)
        'verify-defref-and-watches! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn verify-defref-and-watches! ()
            let
                p0 $ deref *store
                after-swap1 $ swap! *store + 5
                _ $ reset! *watch-log $ append (deref *watch-log)
                  str (to-string p0) |-> (to-string after-swap1)
                after-reset $ reset! *store (* after-swap1 2)
                _ $ reset! *watch-log $ append (deref *watch-log)
                  str (to-string after-swap1) |-> (to-string after-reset)
                after-unwatched $ swap! *store + 3
                current-val $ .deref *store
                log-joined $ join-string (.deref *watch-log) |,
              str |val= (to-string current-val) |;after= (to-string after-unwatched) |;log= log-joined
          :examples $ []
          :schema $ quote $ Fn (-> String) (:features :state)
        'verify-maps! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn verify-maps! ()
            let
                c1 $ make-coord 1 2
                c2 $ make-coord 3 4
                c3 $ make-coord 5 6
                m0 $ {} ((make-coord 1 2) 10) ((make-coord 3 4) 20)
                m1 $ .assoc m0 (make-coord 1 2) 15 (make-coord 5 6) 30
                m2 $ .dissoc m1 (make-coord 3 4)
                m3 $ merge m2 (&{} (make-coord 5 6) 35 (make-coord 7 8) 40)
                hit-c1 $ match (.get m3 c1)
                  (:some v) v
                  (:none) -1
                miss-c2 $ match (&map:get m3 c2)
                  (:some v) v
                  (:none) -1
                has-c3 $ if (and (contains? m3 (make-coord 5 6)) (.contains-key? m3 c3)) 1 0
                key-set $ .keys m3
                has-key $ if (.includes? key-set (make-coord 7 8)) 1 0
                val-sum $ reduce (&map:vals m3) 0 +
                pair-set $ to-pairs m3
                target-pair $ assert-type ([] (make-coord 1 2) 15) (Tuple Coord Number)
                has-pair $ if (.includes? pair-set target-pair) 1 0
                list-entries $ .to-list m3
                mapped-scores $ .map-list m3 $ fn (pair)
                  fn-type $ Fn (Tuple Coord Number) (-> Number)
                  + (:x (nth pair 0)) (nth pair 1)
                mapped-sum $ reduce mapped-scores 0 +
                tuple-map $ &{} (make-tag-pair :alpha 1) |one (make-tag-pair :beta 2) |two
                tuple-hit $ match (.get tuple-map (make-tag-pair :alpha 1))
                  (:some label) label
                  (:none) |miss
                reordered $ &{} (make-coord 7 8) 40 (make-coord 5 6) 35 (make-coord 1 2) 15
                eq-ok $ if (= m3 reordered) 1 0
                empty-ok $ if (and (empty? ({})) (not (.empty? m3))) 1 0
              str |len= (to-string (.len m3))
                , |;cnt= (to-string (count list-entries))
                , |;hit= (to-string hit-c1)
                , |;miss= (to-string miss-c2)
                , |;has= (to-string (+ has-c3 has-key has-pair))
                , |;vsum= (to-string val-sum)
                , |;msum= (to-string mapped-sum)
                , |;thit= tuple-hit
                , |;eq= (to-string (+ eq-ok empty-ok))
          :examples $ []
          :schema $ quote $ Fn (-> String)
        'verify-sets! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn verify-sets! ()
            let
                s0 $ #{} (make-coord 1 1) (make-coord 2 2) (make-coord 1 1)
                s1 $ include s0 (make-coord 3 3) (make-coord 2 2)
                s2 $ .exclude s1 (make-coord 1 1)
                s3 $ #{} (make-coord 2 2) (make-coord 4 4)
                u $ union s2 s3
                d $ difference u (#{} (make-coord 4 4))
                inter $ intersection u s3
                has-22 $ if (and (contains? inter (make-coord 2 2)) (.includes? inter (make-coord 2 2))) 1 0
                as-list $ .to-list inter
                eq-ok $ if (= d (#{} (make-coord 3 3) (make-coord 2 2))) 1 0
                empty-ok $ if (and (empty? (#{})) (not (.empty? u))) 1 0
              str |s0= (to-string (.len s0))
                , |;u= (to-string (count u))
                , |;d= (to-string (.len d))
                , |;i= (to-string (.len inter))
                , |;list= (to-string (.len as-list))
                , |;flags= (to-string (+ has-22 eq-ok empty-ok))
          :examples $ []
          :schema $ quote $ Fn (-> String)
        'verify-buffers! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn verify-buffers! ()
            let
                empty-b $ &buffer
                raw-a $ &buffer |68 |69 33
                raw-b $ &buffer 104 105 |21
                eq-raw $ if (= raw-a raw-b) 1 0
                neq-raw $ if (= raw-a (&buffer 104 105 34)) 0 1
                utf8-cjk $ .to-utf8-bytes "|你好🚀"
                roundtrip-ok $ match (.to-utf8 utf8-cjk)
                  (:ok text) (if (= text "|你好🚀") 1 0)
                  (:err _e) 0
                raw-ascii $ match (.to-utf8 raw-a)
                  (:ok text) text
                  (:err _e) |err
                bad-utf8 $ match (.to-utf8 (&buffer |ff |fe))
                  (:ok _text) 0
                  (:err _msg) 1
              str |empty= (to-string (.len empty-b))
                , |;cjkBytes= (to-string (count utf8-cjk))
                , |;ascii= raw-ascii
                , |;flags= (to-string (+ eq-raw neq-raw roundtrip-ok bad-utf8))
          :examples $ []
          :schema $ quote $ Fn (-> String)
        'verify-tuples! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn verify-tuples! ()
            let
                t1 $ assert-type ([] :item 42 |ready) (Tuple Tag Number String)
                t2 $ assert-type ([] :item 42 |ready) (Tuple Tag Number String)
                k $ nth t1 0
                n $ nth t1 1
                label $ nth t1 2
                eq-tup $ if (= t1 t2) 1 0
              str |tag= (to-string k) |;n= (to-string n) |;label= label |;eq= (to-string eq-tup)
          :examples $ []
          :schema $ quote $ Fn (-> String)
        'verify-stdlib-and-single-eval! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn verify-stdlib-and-single-eval! ()
            let
                s "|alpha,,beta,gamma"
                parts $ split s |,
                chars $ .split "|A😀B" |
                lines $ split-lines "|first\r\nsecond\nthird\n"
                empty-lines $ .split-lines |
                sw $ if (and (starts-with? s |alpha) (.ends-with? s |gamma)) 1 0
                rep $ .replace "|a-b-c" |- |:
                sub $ &str:slice "|hello-world" (tick! 1) (+ 4 (tick! 1))
                joined $ join-string (intersperse parts ||) |_
                rev $ reverse ([] 1 2 3 4 5)
                taken $ take rev 3
                dropped $ drop rev 2
                zmap $ zipmap ([] (make-coord 1 0) (make-coord 2 0) (make-coord 1 0)) ([] 10 20 30)
                zhit $ match (.get zmap (make-coord 1 0))
                  (:some v) v
                  (:none) 0
                grouped $ group-by ([] 1 2 3 4 5 6) $ fn (n) (&number:rem n 2)
                evens $ match (.get grouped 0)
                  (:some xs) (reduce xs 0 +)
                  (:none) 0
                freqs $ frequencies ([] (make-coord 9 9) (make-coord 8 8) (make-coord 9 9) (make-coord 9 9))
                freq9 $ match (.get freqs (make-coord 9 9))
                  (:some c) c
                  (:none) 0
                pf-ok $ match (&parse-float |42.25)
                  (:some v) (* v 4)
                  (:none) 0
                pf-bad $ match (&parse-float |42px)
                  (:some _v) -100
                  (:none) 7
                effects $ .deref *side-effects
              str |parts= (to-string (.len parts))
                , |;chars= (to-string (.len chars))
                , |;lines= (to-string (+ (.len lines) (.len empty-lines)))
                , |;sw= (to-string sw)
                , |;rep= rep
                , |;sub= sub
                , |;join= joined
                , |;td= (to-string (+ (reduce taken 0 +) (reduce dropped 0 +)))
                , |;zhit= (to-string zhit)
                , |;evens= (to-string evens)
                , |;freq9= (to-string freq9)
                , |;pf= (to-string (+ pf-ok pf-bad))
                , |;fx= (to-string effects)
          :examples $ []
          :schema $ quote $ Fn (-> String) (:features :state)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            println (str |PARITY:ref= (verify-defref-and-watches!))
            println (str |PARITY:map= (verify-maps!))
            println (str |PARITY:set= (verify-sets!))
            println (str |PARITY:buf= (verify-buffers!))
            println (str |PARITY:tup= (verify-tuples!))
            println (str |PARITY:std= (verify-stdlib-and-single-eval!))
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io :state)
        'reload! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn reload! ()
            let
                next-val $ swap! *store + 100
              println (str |PARITY:reload= (to-string next-val))
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io :state)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns parity.app
          :require
            parity.model :refer $ Coord make-coord make-tag-pair
"#;

  fs::write(&snapshot_path, snapshot).expect("write parity snapshot");

  // 1. Run Native `calcit <snapshot>` and capture `PARITY:*` lines.
  let native_out = run_calcit_native(root.path(), &snapshot_path);
  let native_stdout = String::from_utf8_lossy(&native_out.stdout);
  let native_stderr = String::from_utf8_lossy(&native_out.stderr);
  assert!(
    native_out.status.success(),
    "native calcit failed:\nstdout:\n{native_stdout}\nstderr:\n{native_stderr}"
  );
  let native_lines = extract_parity_lines(&native_stdout);
  assert_eq!(
    native_lines.len(),
    6,
    "expected 6 PARITY lines from native run, got:\n{native_stdout}"
  );

  // 2. Compile with `calcit <snapshot> js --typed-ir --emit-path <emit_path>`.
  let js_compile = run_calcit_js_typed_ir(root.path(), &snapshot_path, &emit_path);
  let compile_stdout = String::from_utf8_lossy(&js_compile.stdout);
  let compile_stderr = String::from_utf8_lossy(&js_compile.stderr);
  assert!(
    js_compile.status.success(),
    "calcit js --typed-ir failed:\nstdout:\n{compile_stdout}\nstderr:\n{compile_stderr}"
  );

  let index_mjs = emit_path.join("index.mjs");
  let main_mjs = emit_path.join("main.mjs");
  assert!(index_mjs.is_file(), "missing {}", index_mjs.display());
  assert!(main_mjs.is_file(), "missing {}", main_mjs.display());

  // 3. Execute `node index.mjs` directly and assert 100% line-for-line parity with Native!
  let node_index_out = Command::new("node")
    .arg(&index_mjs)
    .output()
    .expect("execute node on emitted index.mjs");
  let node_stdout = String::from_utf8_lossy(&node_index_out.stdout);
  let node_stderr = String::from_utf8_lossy(&node_index_out.stderr);
  assert!(
    node_index_out.status.success(),
    "node index.mjs failed:\nstdout:\n{node_stdout}\nstderr:\n{node_stderr}"
  );
  let node_lines = extract_parity_lines(&node_stdout);
  assert_eq!(
    native_lines, node_lines,
    "Native vs Typed Core JS (`node index.mjs`) parity mismatch!"
  );

  // 4. Verify `index.mjs` exports both `main_$x_` and `reload_$x_` and preserves `defref` state across reload!
  let reload_driver = root.path().join("verify-lifecycle.mjs");
  fs::write(
    &reload_driver,
    format!(
      "import {{ main_$x_, reload_$x_ }} from {};\nmain_$x_();\nreload_$x_();\n",
      serde_json::to_string(&index_mjs.to_string_lossy().as_ref()).expect("json string")
    ),
  )
  .expect("write reload driver");
  let lifecycle_out = Command::new("node")
    .arg(&reload_driver)
    .output()
    .expect("execute node lifecycle driver");
  let lifecycle_stdout = String::from_utf8_lossy(&lifecycle_out.stdout);
  let lifecycle_stderr = String::from_utf8_lossy(&lifecycle_out.stderr);
  assert!(
    lifecycle_out.status.success(),
    "node lifecycle driver failed:\nstdout:\n{lifecycle_stdout}\nstderr:\n{lifecycle_stderr}"
  );
  let lifecycle_lines = extract_parity_lines(&lifecycle_stdout);
  assert_eq!(&lifecycle_lines[..6], native_lines.as_slice());
  // After main!(): *store went 10 -> 15 -> 30 -> 33; reload!() swaps +100 => 133!
  assert_eq!(lifecycle_lines[6], "PARITY:reload=133");
}

fn run_calcit_analyze_typed_ir_json(home: &Path, snapshot: &Path, ns: Option<&str>) -> serde_json::Value {
  let mut cmd = Command::new(env!("CARGO_BIN_EXE_calcit"));
  cmd
    .env("HOME", home)
    .env("NO_COLOR", "1")
    .args(["--tips-level", "none"])
    .arg(snapshot)
    .args(["analyze", "typed-ir"]);
  if let Some(target_ns) = ns {
    cmd.args(["--ns", target_ns]);
  }
  cmd.args(["--format", "json"]);
  let out = cmd.output().expect("run calcit analyze typed-ir --format json");
  let stdout = String::from_utf8_lossy(&out.stdout);
  let stderr = String::from_utf8_lossy(&out.stderr);
  assert!(
    out.status.success(),
    "analyze typed-ir failed (ns={ns:?}):\nstdout:\n{stdout}\nstderr:\n{stderr}"
  );
  let envelope: serde_json::Value = serde_json::from_str(stdout.trim())
    .unwrap_or_else(|e| panic!("failed to parse analyze typed-ir JSON (ns={ns:?}): {e}\nstdout:\n{stdout}"));
  envelope["data"].clone()
}

#[test]
fn test_wasm_cirru_analyze_typed_ir_reports_portable_ready_and_static_core_js_ready() {
  let root = tempfile::tempdir().expect("create temp workspace");
  let test_wasm_snapshot = Path::new(env!("CARGO_MANIFEST_DIR")).join("calcit/test-wasm.cirru");

  // 1. Entry namespace `test-wasm.main`: 0 dynamic, 0 opaque, 0 Core Lint errors, 0 Perceus errors,
  //    `portable_ready == true`, and only the explicit `host-string-upcase` WasmImport flagged on JS target.
  let main_report = run_calcit_analyze_typed_ir_json(root.path(), &test_wasm_snapshot, Some("test-wasm.main"));
  assert_eq!(
    main_report["portable_ready"].as_bool(),
    Some(true),
    "expected test-wasm.main portable_ready == true, got:\n{main_report}"
  );
  assert_eq!(main_report["audit"]["dynamic_expressions"], serde_json::json!([]));
  assert_eq!(main_report["audit"]["opaque_expressions"], serde_json::json!([]));
  assert_eq!(main_report["core_lint"]["blocking_error_count"].as_u64(), Some(0));
  assert_eq!(main_report["core_lint"]["errors"], serde_json::json!([]));
  assert_eq!(main_report["perceus"]["verified"].as_bool(), Some(true));
  assert_eq!(main_report["perceus"]["errors"], serde_json::json!([]));
  assert_eq!(
    main_report["js_target"]["wasm_import_expressions"],
    serde_json::json!(["test-wasm.main/host-string-upcase"])
  );

  // 2. All static-core helper namespaces achieve `portable_ready == true` AND `js_target.ready == true`.
  for helper_ns in [
    "test-wasm.helper",
    "test-wasm.layout",
    "test-wasm.nominal",
    "test-wasm.zzz-collision",
  ] {
    let report = run_calcit_analyze_typed_ir_json(root.path(), &test_wasm_snapshot, Some(helper_ns));
    assert_eq!(
      report["portable_ready"].as_bool(),
      Some(true),
      "expected {helper_ns} portable_ready == true, got:\n{report}"
    );
    assert_eq!(
      report["js_target"]["ready"].as_bool(),
      Some(true),
      "expected {helper_ns} js_target.ready == true, got:\n{report}"
    );
    assert_eq!(report["audit"]["dynamic_expressions"], serde_json::json!([]));
    assert_eq!(report["audit"]["opaque_expressions"], serde_json::json!([]));
    assert_eq!(report["core_lint"]["errors"], serde_json::json!([]));
  }

  // 3. Intentional negative-test namespace `test-wasm.specialization-fail` remains rejected by Core Lint.
  let neg_report = run_calcit_analyze_typed_ir_json(root.path(), &test_wasm_snapshot, Some("test-wasm.specialization-fail"));
  assert_eq!(neg_report["portable_ready"].as_bool(), Some(false));
  assert!(
    neg_report["core_lint"]["blocking_error_count"].as_u64().unwrap_or(0) >= 1,
    "expected Core Lint to reject test-wasm.specialization-fail, got:\n{neg_report}"
  );
}

#[test]
fn test_wasm_cirru_compiles_and_executes_under_typed_ir_js_with_native_parity() {
  let root = tempfile::tempdir().expect("create temp workspace");
  let emit_path = root.path().join("js-out");
  let test_wasm_snapshot = Path::new(env!("CARGO_MANIFEST_DIR")).join("calcit/test-wasm.cirru");

  // 1. Run Native `calcit calcit/test-wasm.cirru`.
  let native_out = run_calcit_native(root.path(), &test_wasm_snapshot);
  let native_stdout = String::from_utf8_lossy(&native_out.stdout);
  let native_stderr = String::from_utf8_lossy(&native_out.stderr);
  assert!(
    native_out.status.success(),
    "native calcit/test-wasm.cirru failed:\nstdout:\n{native_stdout}\nstderr:\n{native_stderr}"
  );
  let native_last_line = native_stdout
    .lines()
    .rev()
    .map(str::trim)
    .find(|l| !l.is_empty() && !l.starts_with("took "))
    .expect("native output line");

  // 2. Compile `calcit calcit/test-wasm.cirru js --typed-ir --emit-path <emit_path>`.
  let js_compile = run_calcit_js_typed_ir(root.path(), &test_wasm_snapshot, &emit_path);
  let compile_stdout = String::from_utf8_lossy(&js_compile.stdout);
  let compile_stderr = String::from_utf8_lossy(&js_compile.stderr);
  assert!(
    js_compile.status.success(),
    "calcit calcit/test-wasm.cirru js --typed-ir failed:\nstdout:\n{compile_stdout}\nstderr:\n{compile_stderr}"
  );

  let index_mjs = emit_path.join("index.mjs");
  let main_runner_mjs = emit_path.join("main.mjs");
  let ns_main_mjs = emit_path.join("test-wasm.main.mjs");
  let ns_helper_mjs = emit_path.join("test-wasm.helper.mjs");
  let ns_layout_mjs = emit_path.join("test-wasm.layout.mjs");
  let ns_nominal_mjs = emit_path.join("test-wasm.nominal.mjs");
  let ns_unreachable_neg = emit_path.join("test-wasm.specialization-fail.mjs");

  for expected_file in [
    &index_mjs,
    &main_runner_mjs,
    &ns_main_mjs,
    &ns_helper_mjs,
    &ns_layout_mjs,
    &ns_nominal_mjs,
  ] {
    assert!(expected_file.is_file(), "missing emitted module {}", expected_file.display());
  }
  assert!(
    !ns_unreachable_neg.exists(),
    "unimported negative-test namespace should be pruned from emitted JS output"
  );

  // 3. Execute `node index.mjs` and assert exit 0 + exact parity with Native `main!`.
  let node_index = Command::new("node").arg(&index_mjs).output().expect("execute node on index.mjs");
  let node_index_stdout = String::from_utf8_lossy(&node_index.stdout);
  let node_index_stderr = String::from_utf8_lossy(&node_index.stderr);
  assert!(
    node_index.status.success(),
    "node index.mjs failed:\nstdout:\n{node_index_stdout}\nstderr:\n{node_index_stderr}"
  );
  assert_eq!(node_index_stdout.trim(), native_last_line);

  // 4. Import `test-wasm.main.mjs` directly (`run-core-tests.mjs`-style `${ns}.mjs` ESM import),
  //    execute every exported zero-arg `test_*` function (plus variadic `sum_rest_forward`),
  //    and assert 100% value-for-value parity with Native `calcit eval --dep ./calcit/test-wasm.cirru`!
  let driver_path = root.path().join("verify-test-wasm-ns.mjs");
  let ns_main_url_json = serde_json::to_string(&ns_main_mjs.to_string_lossy().as_ref()).expect("json path");
  let driver_js = format!(
    r#"import {{ pathToFileURL }} from "node:url";
const mod = await import(pathToFileURL({ns_main_url_json}).href);
if (mod.sum_rest_forward(1, 2, 3, 4) !== 10) {{
  throw new Error("sum_rest_forward mismatch: " + mod.sum_rest_forward(1, 2, 3, 4));
}}
const keys = Object.keys(mod)
  .filter((k) => k.startsWith("test_") && !k.includes("$") && typeof mod[k] === "function" && mod[k].length === 0)
  .sort();
const okResults = [];
const threwNames = [];
const origLog = console.log;
for (const k of keys) {{
  try {{
    console.log = () => {{}};
    let val;
    try {{
      val = mod[k]();
    }} finally {{
      console.log = origLog;
    }}
    okResults.push([k, String(val)]);
  }} catch (_err) {{
    threwNames.push(k);
  }}
}}
console.log(JSON.stringify({{ okResults, threwNames }}));
"#
  );
  fs::write(&driver_path, driver_js).expect("write node ns driver");

  let node_ns_out = Command::new("node")
    .arg(&driver_path)
    .output()
    .expect("execute node test-wasm.main.mjs driver");
  let node_ns_stdout = String::from_utf8_lossy(&node_ns_out.stdout);
  let node_ns_stderr = String::from_utf8_lossy(&node_ns_out.stderr);
  assert!(
    node_ns_out.status.success(),
    "node test-wasm.main.mjs driver failed:\nstdout:\n{node_ns_stdout}\nstderr:\n{node_ns_stderr}"
  );

  let parsed: serde_json::Value = serde_json::from_str(node_ns_stdout.trim()).expect("parse node driver JSON");
  let ok_results = parsed["okResults"].as_array().expect("okResults array");
  assert!(
    ok_results.len() >= 150,
    "expected at least 150 zero-arg test_* functions in test-wasm.main.mjs, got {}",
    ok_results.len()
  );

  let mut eval_lines = Vec::with_capacity(ok_results.len() + 1);
  eval_lines.push("println (str |@@sum_rest_forward= (test-wasm.main/sum-rest-forward 1 2 3 4))".to_owned());
  for pair in ok_results {
    let js_name = pair[0].as_str().expect("js fn name");
    let calcit_name = js_name.replace('_', "-");
    eval_lines.push(format!("println (str |@@{js_name}= (test-wasm.main/{calcit_name}))"));
  }
  let native_eval = Command::new(env!("CARGO_BIN_EXE_calcit"))
    .current_dir(env!("CARGO_MANIFEST_DIR"))
    .env("HOME", root.path())
    .env("NO_COLOR", "1")
    .args(["eval", "--dep", "./calcit/test-wasm.cirru", &eval_lines.join("\n")])
    .output()
    .expect("run native calcit eval on test-wasm.main functions");
  let native_eval_stdout = String::from_utf8_lossy(&native_eval.stdout);
  let native_eval_stderr = String::from_utf8_lossy(&native_eval.stderr);
  assert!(
    native_eval.status.success(),
    "native calcit eval failed:\nstdout:\n{native_eval_stdout}\nstderr:\n{native_eval_stderr}"
  );

  let mut native_values = std::collections::HashMap::new();
  for line in native_eval_stdout.lines() {
    if let Some(rest) = line.strip_prefix("@@")
      && let Some((k, v)) = rest.split_once('=')
    {
      native_values.insert(k.to_owned(), v.to_owned());
    }
  }
  assert_eq!(native_values.get("sum_rest_forward").map(String::as_str), Some("10"));
  for pair in ok_results {
    let js_name = pair[0].as_str().expect("js fn name");
    let js_val = pair[1].as_str().expect("js fn return value");
    let native_val = native_values
      .get(js_name)
      .unwrap_or_else(|| panic!("missing native eval result for {js_name}"));
    assert_eq!(js_val, native_val, "Native vs Typed Core JS mismatch on test-wasm.main/{js_name}");
  }
}

#[test]
fn typed_ir_js_cli_executes_any_box_and_any_downcast_with_native_parity() {
  let root = tempfile::tempdir().expect("create temp workspace");
  let snapshot_path = root.path().join("calcit.cirru");
  let emit_path = root.path().join("js-out");

  let snapshot = r#"{} (:package |typed-ir-any-box-parity)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'anybox.main/main!) (:mode :native) (:reload-fn 'anybox.main/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'anybox.other $ %{} 'FileEntry
      :defs $ {}
        'Packet $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Packet (:code Number)
          :examples $ []
          :schema nil
        'make-other-packet $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn make-other-packet (n)
            Packet :code n
          :examples $ []
          :schema $ quote $ Fn Number (-> Packet)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns anybox.other
    'anybox.extra+ns $ %{} 'FileEntry
      :defs $ {}
        'extra-bonus? $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn extra-bonus? (n)
            > n 0
          :examples $ []
          :schema $ quote $ Fn Number (-> Bool)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns anybox.extra+ns
    'anybox.main $ %{} 'FileEntry
      :defs $ {}
        'Packet $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Packet (:code Number)
          :examples $ []
          :schema nil
        'Outcome $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum Outcome (:ok Number) (:fail String)
          :examples $ []
          :schema nil
        '&calcit:test:0 $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn &calcit:test:0 ()
            let
                boxed-num $ any:box 42
                hit-num $ .unwrap-or (any:downcast boxed-num Number) -1
                miss-str $ match (any:downcast boxed-num String)
                  (:some _) 0
                  (:none) 10
                miss-bool $ match (any:downcast boxed-num Bool)
                  (:some _) 0
                  (:none) 20
                boxed-tag $ any:box :ready
                hit-tag $ match (any:downcast boxed-tag Tag)
                  (:some t) (if (= t :ready) 5 0)
                  (:none) 0
                local-pkt $ any:box (Packet :code 7)
                other-pkt $ any:box (make-other-packet 99)
                hit-local-pkt $ match (any:downcast local-pkt Packet)
                  (:some p) (:code p)
                  (:none) -100
                cross-ns-pkt-miss $ match (any:downcast other-pkt Packet)
                  (:some _) -200
                  (:none) 30
                hit-other-pkt $ match (any:downcast other-pkt other/Packet)
                  (:some p) (:code p)
                  (:none) -300
                boxed-enum $ any:box (Outcome :ok 11)
                hit-enum $ match (any:downcast boxed-enum Outcome)
                  (:some out)
                    match out
                      (:ok v) v
                      (:fail _) -1
                  (:none) -2
                boxed-nums $ any:box ([] 3 4 5)
                hit-nums $ match (any:downcast boxed-nums (List Number))
                  (:some xs) (reduce xs 0 +)
                  (:none) -400
                miss-strs $ match (any:downcast boxed-nums (List String))
                  (:some _) -500
                  (:none) 40
                boxed-map $ any:box (&{} :a 6 :b 8)
                hit-map $ match (any:downcast boxed-map (Map Tag Number))
                  (:some m) (.unwrap-or (.get m :b) 0)
                  (:none) -600
                miss-map $ match (any:downcast boxed-map (Map Tag String))
                  (:some _) -700
                  (:none) 50
                extra-ok $ if (extra-bonus? hit-num) 1 0
              + hit-num miss-str miss-bool hit-tag hit-local-pkt cross-ns-pkt-miss hit-other-pkt hit-enum hit-nums miss-strs hit-map miss-map extra-ok
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            println (str |PARITY:any= (to-string (&calcit:test:0)))
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns anybox.main
          :require
            anybox.other :as other
            anybox.other :refer $ make-other-packet
            anybox.extra+ns :refer $ extra-bonus?
"#;

  fs::write(&snapshot_path, snapshot).expect("write any:box snapshot");

  // 1. Whole-program `analyze typed-ir --format json` must report `portable_ready == true` and `js_target.ready == true`.
  let report = run_calcit_analyze_typed_ir_json(root.path(), &snapshot_path, None);
  assert_eq!(report["portable_ready"].as_bool(), Some(true), "report:\n{report}");
  assert_eq!(report["js_target"]["ready"].as_bool(), Some(true), "report:\n{report}");

  // 2. Native execution baseline.
  let native_out = run_calcit_native(root.path(), &snapshot_path);
  let native_stdout = String::from_utf8_lossy(&native_out.stdout);
  let native_stderr = String::from_utf8_lossy(&native_out.stderr);
  assert!(
    native_out.status.success(),
    "native any:box run failed:\nstdout:\n{native_stdout}\nstderr:\n{native_stderr}"
  );
  let native_lines = extract_parity_lines(&native_stdout);
  // 42 + 10 + 20 + 5 + 7 + 30 + 99 + 11 + 12 + 40 + 8 + 50 + 1 = 335
  assert_eq!(native_lines, vec!["PARITY:any=335"]);

  // 3. Compile `js --typed-ir` and run `index.mjs` + `${ns}.mjs` (`escape_symbol_for_js` export naming!).
  let js_compile = run_calcit_js_typed_ir(root.path(), &snapshot_path, &emit_path);
  let compile_stdout = String::from_utf8_lossy(&js_compile.stdout);
  let compile_stderr = String::from_utf8_lossy(&js_compile.stderr);
  assert!(
    js_compile.status.success(),
    "js --typed-ir compile failed:\nstdout:\n{compile_stdout}\nstderr:\n{compile_stderr}"
  );

  let index_mjs = emit_path.join("index.mjs");
  let main_ns_mjs = emit_path.join("anybox.main.mjs");
  let literal_extra_ns_mjs = emit_path.join("anybox.extra+ns.mjs");
  assert!(main_ns_mjs.is_file(), "missing {}", main_ns_mjs.display());
  assert!(
    literal_extra_ns_mjs.is_file(),
    "missing literal ${{ns}}.mjs re-export {}",
    literal_extra_ns_mjs.display()
  );

  let node_index = Command::new("node").arg(&index_mjs).output().expect("run node index.mjs");
  assert!(node_index.status.success());
  let node_lines = extract_parity_lines(&String::from_utf8_lossy(&node_index.stdout));
  assert_eq!(native_lines, node_lines);

  // Verify `run-core-tests.mjs` export contract: `compiled["_$n_calcit_$o_test_$o_0"]()` on `anybox.main.mjs`
  // and `compiled["extra_bonus_$q_"](10)` on `anybox.extra+ns.mjs`!
  let compat_driver = root.path().join("verify-compat-exports.mjs");
  fs::write(
    &compat_driver,
    format!(
      r#"import {{ pathToFileURL }} from "node:url";
const mainMod = await import(pathToFileURL({}).href);
const extraMod = await import(pathToFileURL({}).href);
if (mainMod._$n_calcit_$o_test_$o_0() !== 335) {{
  throw new Error("unexpected _$n_calcit_$o_test_$o_0 result");
}}
if (extraMod.extra_bonus_$q_(10) !== true || extraMod.extra_bonus_$q_(0) !== false) {{
  throw new Error("unexpected extra_bonus_$q_ result on literal ${{ns}}.mjs");
}}
console.log("COMPAT_OK");
"#,
      serde_json::to_string(&main_ns_mjs.to_string_lossy().as_ref()).expect("json"),
      serde_json::to_string(&literal_extra_ns_mjs.to_string_lossy().as_ref()).expect("json"),
    ),
  )
  .expect("write compat driver");
  let compat_out = Command::new("node").arg(&compat_driver).output().expect("run compat driver");
  let compat_stdout = String::from_utf8_lossy(&compat_out.stdout);
  let compat_stderr = String::from_utf8_lossy(&compat_out.stderr);
  assert!(
    compat_out.status.success() && compat_stdout.trim() == "COMPAT_OK",
    "compat driver failed:\nstdout:\n{compat_stdout}\nstderr:\n{compat_stderr}"
  );
}

#[test]
fn typed_ir_js_cli_single_eval_order_and_quoted_cirru_edn_leaves_parity() {
  let root = tempfile::tempdir().expect("create temp workspace");
  let snapshot_path = root.path().join("calcit.cirru");
  let emit_path = root.path().join("js-out");

  let snapshot = r#"{} (:package |typed-ir-eval-order-and-edn)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.order/main!) (:mode :native) (:reload-fn 'demo.order/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.order
    %{} 'FileEntry
      :defs $ {}
        '*trace $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defref *trace ([] :init)
          :examples $ []
          :schema $ quote $ Ref (List Tag)
        'mark! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn mark! (tag val)
            let
                _ $ swap! *trace append tag
              , val
          :examples $ []
          :schema $ quote $ Fn Tag Number (-> Number) (:features :state)
        'mark-opt! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn mark-opt! (tag opt)
            let
                _ $ swap! *trace append tag
              , opt
          :examples $ []
          :schema $ quote $ Fn Tag (Option Number) (-> (Option Number)) (:features :state)
        'mark-res! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn mark-res! (tag res)
            let
                _ $ swap! *trace append tag
              , res
          :examples $ []
          :schema $ quote $ Fn Tag (Result Number Number) (-> (Result Number Number)) (:features :state)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                o1 $ .or-else (mark-opt! :or-lhs (Some 10))
                  fn ()
                    fn-type $ Fn (-> (Option Number)) (:features :state)
                    mark-opt! :or-rhs (Some 20)
                r1 $ .ok-or (mark-opt! :ok-lhs (Some 30)) (mark! :ok-rhs 40)
                f1 $ .fold (mark-opt! :fold-opt (Some 5))
                  fn ()
                    fn-type $ Fn (-> Number) (:features :state)
                    mark! :fold-none 99
                  fn (x)
                    fn-type $ Fn Number (-> Number) (:features :state)
                    mark! :fold-some (+ x 1)
                f2 $ .fold (mark-opt! :fold-opt-none None)
                  fn ()
                    fn-type $ Fn (-> Number) (:features :state)
                    mark! :fold-none-hit 77
                  fn (x)
                    fn-type $ Fn Number (-> Number) (:features :state)
                    mark! :fold-some-miss (+ x 1)
                ro $ .ok (mark-res! :res-ok (Result :ok 7))
                re $ .err (mark-res! :res-err (Result :err 8))
                ap-list $ .apply
                  let
                      _ $ swap! *trace append :apply-xs
                    [] 3 4
                  let
                      _ $ swap! *trace append :apply-fs
                    []
                      fn (n)
                        fn-type $ Fn Number (-> Number)
                        + n 10
                      fn (n)
                        fn-type $ Fn Number (-> Number)
                        * n 2
                ap $ reduce ap-list 0 +
                quoted-str $ parse-cirru-edn-as "|do \"|hello world\"" String
                quoted-tags $ parse-cirru-edn-as "|[] \":my tag\" :plain" (List Tag)
                trace-strs $ map (deref *trace)
                  fn (t)
                    fn-type $ Fn Tag (-> String)
                    str t
                trace-str $ .join-string trace-strs |,
              println (str |PARITY:trace= trace-str)
              println
                str |PARITY:vals=
                  to-string (.unwrap-or o1 0)
                  , |: (to-string (.unwrap-or r1 0))
                  , |: (to-string (+ f1 f2))
                  , |: (to-string (.unwrap-or ro 0))
                  , |: (to-string (.unwrap-or re 0))
                  , |: (to-string ap)
                  , |: quoted-str
                  , |# (to-string (&str:count quoted-str))
                  , |: (to-string (&list:count quoted-tags))
                  , |: (str (.unwrap-or (first quoted-tags) :missing))
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io :state)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.order
"#;

  fs::write(&snapshot_path, snapshot).expect("write eval-order snapshot");

  let report = run_calcit_analyze_typed_ir_json(root.path(), &snapshot_path, None);
  assert_eq!(report["portable_ready"].as_bool(), Some(true), "report:\n{report}");
  assert_eq!(report["js_target"]["ready"].as_bool(), Some(true), "report:\n{report}");

  let native_out = run_calcit_native(root.path(), &snapshot_path);
  assert!(
    native_out.status.success(),
    "native run failed:\n{}\n{}",
    String::from_utf8_lossy(&native_out.stdout),
    String::from_utf8_lossy(&native_out.stderr)
  );
  let native_lines = extract_parity_lines(&String::from_utf8_lossy(&native_out.stdout));
  assert_eq!(native_lines.len(), 2);
  assert!(native_lines[1].contains(":hello world#11:2::my tag"), "got: {native_lines:?}");

  let js_compile = run_calcit_js_typed_ir(root.path(), &snapshot_path, &emit_path);
  assert!(
    js_compile.status.success(),
    "js --typed-ir compile failed:\n{}\n{}",
    String::from_utf8_lossy(&js_compile.stdout),
    String::from_utf8_lossy(&js_compile.stderr)
  );

  let node_out = Command::new("node")
    .arg(emit_path.join("index.mjs"))
    .output()
    .expect("run node index.mjs");
  assert!(
    node_out.status.success(),
    "node index.mjs failed:\n{}\n{}",
    String::from_utf8_lossy(&node_out.stdout),
    String::from_utf8_lossy(&node_out.stderr)
  );
  let node_lines = extract_parity_lines(&String::from_utf8_lossy(&node_out.stdout));
  assert_eq!(native_lines, node_lines);
}

#[test]
fn typed_ir_js_check_only_rejects_unsupported_proc_without_false_pass_banner() {
  let root = tempfile::tempdir().expect("create temp workspace");
  let snapshot_path = root.path().join("calcit.cirru");
  let emit_path = root.path().join("js-out");

  let bad_snapshot = r#"{} (:package |typed-ir-js-check-only-bad)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.check/main!) (:mode :native) (:reload-fn 'demo.check/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'demo.check $ %{} 'FileEntry
      :defs $ {}
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                os-tag $ &get-os
              str os-tag
          :examples $ []
          :schema $ quote $ Fn (-> String)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.check
"#;
  fs::write(&snapshot_path, bad_snapshot).expect("write bad snapshot");

  let out = Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("HOME", root.path())
    .env("NO_COLOR", "1")
    .args(["--tips-level", "none"])
    .arg(&snapshot_path)
    .args(["js", "--check-only", "--emit-path"])
    .arg(&emit_path)
    .output()
    .expect("run calcit js --check-only");
  let stdout = String::from_utf8_lossy(&out.stdout);
  let stderr = String::from_utf8_lossy(&out.stderr);
  assert!(
    !out.status.success(),
    "expected js --check-only to reject &get-os:\nstdout:\n{stdout}\nstderr:\n{stderr}"
  );
  assert!(
    !stdout.contains("Check passed"),
    "failed js --check-only must not print Check passed:\nstdout:\n{stdout}\nstderr:\n{stderr}"
  );
  assert!(
    stderr.contains("JavaScript target check failed") && stderr.contains("&get-os"),
    "expected actionable JS target error mentioning &get-os:\nstdout:\n{stdout}\nstderr:\n{stderr}"
  );
  assert!(!emit_path.exists(), "js --check-only must not create emit_path");
}

#[test]
fn typed_ir_js_or_else_and_edn_symbol_parity() {
  let root = tempfile::tempdir().expect("create temp workspace");
  let snapshot_path = root.path().join("calcit.cirru");
  let emit_path = root.path().join("js-out");

  let snapshot = r#"{} (:package |typed-ir-or-else-parity)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.nested/main!) (:mode :native) (:reload-fn 'demo.nested/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'demo.nested $ %{} 'FileEntry
      :defs $ {}
        'lookup2 $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn lookup2 (m k1 k2)
            match (&map:get m k1)
              (:some sub) (.unwrap-or (&map:get sub k2) -1)
              (:none) -1
          :examples $ []
          :schema $ quote $ Fn (Map Tag (Map Tag Number)) Tag Tag (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            fn-type $ Fn (-> Unit) (:features :io)
            let
                tree $ &{} :a (&{} :b 10)
                hit-val $ lookup2 tree :a :b
                miss-val $ lookup2 tree :a :missing
                r-ok $ result:or-else
                  assert-type (Result :ok 7) (Result Number String)
                  fn ()
                    fn-type $ Fn (-> (Result Number String))
                    Result :ok 0
                r-fallback $ result:or-else
                  assert-type (Result :err |bad) (Result Number String)
                  fn ()
                    fn-type $ Fn (-> (Result Number String))
                    Result :ok 42
                sym-as-str-rejected $ .err? $ try-parse-cirru-edn-as "|'hello" String
                assert_bool $ fn (assert_bool)
                  fn-type $ Fn Bool (-> Bool)
                  if assert_bool true false
              println $ str |PARITY:
                , (to-string hit-val)
                , |: (to-string (= miss-val -1))
                , |: (to-string (.unwrap-or r-ok -1))
                , |: (to-string (.unwrap-or r-fallback -1))
                , |: (to-string sym-as-str-rejected)
                , |: (to-string (assert_bool true))
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.nested
"#;

  fs::write(&snapshot_path, snapshot).expect("write nested parity snapshot");

  let check_out = Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("HOME", root.path())
    .env("NO_COLOR", "1")
    .args(["--tips-level", "none"])
    .arg(&snapshot_path)
    .args(["js", "--check-only", "--emit-path"])
    .arg(&emit_path)
    .output()
    .expect("run calcit js --check-only");
  assert!(
    check_out.status.success(),
    "js --check-only failed:\n{}\n{}",
    String::from_utf8_lossy(&check_out.stdout),
    String::from_utf8_lossy(&check_out.stderr)
  );
  assert!(
    String::from_utf8_lossy(&check_out.stdout).contains("Check passed"),
    "passing js --check-only must print Check passed"
  );
  assert!(!emit_path.exists(), "js --check-only must not create emit_path");

  let native_out = run_calcit_native(root.path(), &snapshot_path);
  assert!(
    native_out.status.success(),
    "native run failed:\n{}\n{}",
    String::from_utf8_lossy(&native_out.stdout),
    String::from_utf8_lossy(&native_out.stderr)
  );
  let native_lines = extract_parity_lines(&String::from_utf8_lossy(&native_out.stdout));
  assert_eq!(native_lines, vec!["PARITY:10:true:7:42:true:true".to_owned()]);

  let js_compile = run_calcit_js_typed_ir(root.path(), &snapshot_path, &emit_path);
  assert!(
    js_compile.status.success(),
    "js compile failed:\n{}\n{}",
    String::from_utf8_lossy(&js_compile.stdout),
    String::from_utf8_lossy(&js_compile.stderr)
  );

  let node_out = Command::new("node")
    .arg(emit_path.join("index.mjs"))
    .output()
    .expect("run node index.mjs");
  assert!(
    node_out.status.success(),
    "node index.mjs failed:\n{}\n{}",
    String::from_utf8_lossy(&node_out.stdout),
    String::from_utf8_lossy(&node_out.stderr)
  );
  let node_lines = extract_parity_lines(&String::from_utf8_lossy(&node_out.stdout));
  assert_eq!(native_lines, node_lines);
}

#[test]
fn typed_ir_js_enum_eq_and_hash_preserve_nominal_anonymous_parity() {
  let root = tempfile::tempdir().expect("create temp workspace");
  let snapshot_path = root.path().join("calcit.cirru");
  let emit_path = root.path().join("js-out");

  let snapshot = r#"{} (:package |typed-ir-enum-hash-parity)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.enum-hash/main!) (:mode :native) (:reload-fn 'demo.enum-hash/main!)
      :feature-policy $ {} (:dynamic :allow)
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'demo.enum-hash $ %{} 'FileEntry
      :defs $ {}
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            fn-type $ Fn (-> Unit) (:features :io) (:open :decode)
            let
                nom $ Option :some 42
                other $ Some 42
                eq-ok $ &= nom other
                s $ #{} other nom
                m $ &{} other |hit
                hit $ match (&map:get m nom)
                  (:some v) v
                  (:none) |miss
              println $ str |PARITY:
                , (to-string eq-ok)
                , |: (to-string (&set:count s))
                , |: hit
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io) (:open :decode)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.enum-hash
"#;

  fs::write(&snapshot_path, snapshot).expect("write enum-hash snapshot");

  let native_out = run_calcit_native(root.path(), &snapshot_path);
  assert!(
    native_out.status.success(),
    "native run failed:\n{}\n{}",
    String::from_utf8_lossy(&native_out.stdout),
    String::from_utf8_lossy(&native_out.stderr)
  );
  let native_lines = extract_parity_lines(&String::from_utf8_lossy(&native_out.stdout));
  assert_eq!(native_lines, vec!["PARITY:true:1:hit".to_owned()]);

  let js_compile = run_calcit_js_typed_ir(root.path(), &snapshot_path, &emit_path);
  assert!(
    js_compile.status.success(),
    "js compile failed:\n{}\n{}",
    String::from_utf8_lossy(&js_compile.stdout),
    String::from_utf8_lossy(&js_compile.stderr)
  );

  let node_out = Command::new("node")
    .arg(emit_path.join("index.mjs"))
    .output()
    .expect("run node index.mjs");
  assert!(
    node_out.status.success(),
    "node index.mjs failed:\n{}\n{}",
    String::from_utf8_lossy(&node_out.stdout),
    String::from_utf8_lossy(&node_out.stderr)
  );
  let node_lines = extract_parity_lines(&String::from_utf8_lossy(&node_out.stdout));
  assert_eq!(native_lines, node_lines);
}

#[test]
fn typed_ir_js_shared_runtime_incremental_hmr_tla_free_index_and_defn_source_maps() {
  use std::time::{Duration, SystemTime};

  let root = tempfile::tempdir().expect("create temp workspace");
  let snapshot_path = root.path().join("calcit.cirru");
  let emit_path = root.path().join("js-out");

  let snapshot_v1 = r#"{} (:package |typed-ir-hmr-runtime)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'hmr.main/main!) (:mode :js) (:reload-fn 'hmr.main/reload!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'hmr.keep $ %{} 'FileEntry
      :defs $ {}
        'keep-base $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn keep-base ()
            , 100
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns hmr.keep
    'hmr.edit $ %{} 'FileEntry
      :defs $ {}
        'edit-delta $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn edit-delta ()
            , 10
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns hmr.edit
    'hmr.remove $ %{} 'FileEntry
      :defs $ {}
        'legacy-bonus $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn legacy-bonus ()
            , 7
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns hmr.remove
    'hmr.main $ %{} 'FileEntry
      :defs $ {}
        'fail-here! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn fail-here! (flag)
            if flag
              raise |boom-from-defn
              , 0
          :examples $ []
          :schema $ quote $ Fn Bool (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                _ $ fail-here! false
                total $ + (keep-base) (edit-delta) (legacy-bonus)
              println (str |HMR_OUT= (to-string total))
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io)
        'reload! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn reload! ()
            println (str |HMR_RELOAD= (to-string (+ (keep-base) (edit-delta))))
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns hmr.main
          :require
            hmr.keep :refer $ keep-base
            hmr.edit :refer $ edit-delta
            hmr.remove :refer $ legacy-bonus
"#;

  fs::write(&snapshot_path, snapshot_v1).expect("write v1 snapshot");
  let build1 = run_calcit_js_typed_ir(root.path(), &snapshot_path, &emit_path);
  assert!(
    build1.status.success(),
    "initial js build failed:\nstdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&build1.stdout),
    String::from_utf8_lossy(&build1.stderr)
  );

  let runtime_mjs = emit_path.join("$runtime.mjs");
  let core_mjs = emit_path.join("calcit.core.mjs");
  let keep_mjs = emit_path.join("hmr.keep.mjs");
  let keep_map = emit_path.join("hmr.keep.mjs.map");
  let edit_mjs = emit_path.join("hmr.edit.mjs");
  let edit_map = emit_path.join("hmr.edit.mjs.map");
  let remove_mjs = emit_path.join("hmr.remove.mjs");
  let remove_map = emit_path.join("hmr.remove.mjs.map");
  let main_ns_mjs = emit_path.join("hmr.main.mjs");
  let main_ns_map = emit_path.join("hmr.main.mjs.map");
  let index_mjs = emit_path.join("index.mjs");
  let runner_mjs = emit_path.join("main.mjs");

  // (a) `$runtime.mjs` is emitted once and `<ns>.mjs` + `calcit.core.mjs` are tiny (< 5 KB) instead of > 146 KB!
  assert!(runtime_mjs.is_file(), "expected shared $runtime.mjs");
  let runtime_size = fs::metadata(&runtime_mjs).expect("stat $runtime.mjs").len();
  assert!(
    runtime_size > 100_000,
    "$runtime.mjs should hold shared runtime helpers, got {runtime_size}B"
  );
  for compact_mod in [&keep_mjs, &edit_mjs, &remove_mjs, &main_ns_mjs, &core_mjs] {
    let meta = fs::metadata(compact_mod).unwrap_or_else(|e| panic!("stat {}: {e}", compact_mod.display()));
    assert!(
      meta.len() < 5_000,
      "expected {} to be < 5 KB without duplicated runtime preamble, got {} bytes",
      compact_mod.display(),
      meta.len()
    );
    let src = fs::read_to_string(compact_mod).expect("read compact module");
    assert!(
      !src.contains("function $builtinTraitVtable"),
      "{} must not inline RUNTIME_PREAMBLE",
      compact_mod.display()
    );
  }
  let main_ns_src = fs::read_to_string(&main_ns_mjs).expect("read hmr.main.mjs");
  assert!(
    main_ns_src.contains("from \"./$runtime.mjs\""),
    "hmr.main.mjs should import shared helpers from ./$runtime.mjs:\n{main_ns_src}"
  );

  // (c) `index.mjs` has zero `await ` at top level (and anywhere) and zero `node:` imports while executing cleanly!
  let index_src = fs::read_to_string(&index_mjs).expect("read index.mjs");
  assert!(
    !index_src.contains("await ") && !index_src.contains("node:") && !index_src.contains("import("),
    "index.mjs must have zero top-level await, zero node:* imports, and zero dynamic import():\n{index_src}"
  );
  let run_main_v1 = Command::new("node").arg(&runner_mjs).output().expect("run node main.mjs");
  assert!(run_main_v1.status.success());
  assert_eq!(String::from_utf8_lossy(&run_main_v1.stdout).trim(), "HMR_OUT=117");

  let run_index_v1 = Command::new("node").arg(&index_mjs).output().expect("run node index.mjs");
  assert!(run_index_v1.status.success());
  assert_eq!(String::from_utf8_lossy(&run_index_v1.stdout).trim(), "HMR_OUT=117");

  // Also verify importing `index.mjs` from another script named `index.mjs` does NOT auto-run `main_$x_`!
  let consumer_dir = root.path().join("consumer");
  fs::create_dir_all(&consumer_dir).expect("create consumer dir");
  let consumer_index = consumer_dir.join("index.mjs");
  fs::write(
    &consumer_index,
    format!(
      "import {{ main_$x_, reload_$x_ }} from {};\nconsole.log('IMPORTED_CLEAN');\nmain_$x_();\nreload_$x_();\n",
      serde_json::to_string(&index_mjs.to_string_lossy().as_ref()).expect("json path")
    ),
  )
  .expect("write consumer/index.mjs");
  let consumer_out = Command::new("node").arg(&consumer_index).output().expect("run consumer/index.mjs");
  assert!(consumer_out.status.success());
  let consumer_lines: Vec<&str> = std::str::from_utf8(&consumer_out.stdout).expect("utf8").lines().collect();
  assert_eq!(consumer_lines, vec!["IMPORTED_CLEAN", "HMR_OUT=117", "HMR_RELOAD=110"]);

  // (d) `.mjs.map` maps Calcit `defn`s accurately (including Node `--enable-source-maps` stack frames)!
  for map_file in [&keep_map, &edit_map, &remove_map, &main_ns_map] {
    assert!(map_file.is_file(), "expected source map sidecar {}", map_file.display());
  }
  let main_map_val: serde_json::Value =
    serde_json::from_str(&fs::read_to_string(&main_ns_map).expect("read hmr.main.mjs.map")).expect("parse hmr.main.mjs.map");
  assert_eq!(main_map_val["version"], 3);
  assert_eq!(main_map_val["file"], "hmr.main.mjs");
  let sources = main_map_val["sources"].as_array().expect("sources array");
  assert!(
    sources
      .iter()
      .any(|s| s.as_str().is_some_and(|u| u.contains("/hmr.main/fail-here%21/defn.cirru"))),
    "expected fail-here! defn URI in sources, got: {sources:?}"
  );
  assert!(
    main_map_val["sourcesContent"]
      .as_array()
      .expect("sourcesContent array")
      .iter()
      .any(|c| c.as_str().is_some_and(|t| t.starts_with("defn fail-here!"))),
    "expected formatted Cirru defn without leading blank line in sourcesContent, got: {main_map_val}"
  );
  assert!(
    main_map_val["names"]
      .as_array()
      .expect("names array")
      .iter()
      .any(|n| n.as_str() == Some("hmr.main/fail-here!")),
    "expected hmr.main/fail-here! in names, got: {main_map_val}"
  );

  let stack_probe = root.path().join("probe-sourcemap.mjs");
  fs::write(
    &stack_probe,
    format!(
      "import {{ fail_here$bang }} from {};\ntry {{ fail_here$bang(true); }} catch (e) {{ console.log(String(e.stack)); }}\n",
      serde_json::to_string(&main_ns_mjs.to_string_lossy().as_ref()).expect("json")
    ),
  )
  .expect("write stack_probe");
  let probe_out = Command::new("node")
    .arg("--enable-source-maps")
    .arg(&stack_probe)
    .output()
    .expect("run node --enable-source-maps");
  assert!(probe_out.status.success());
  let probe_stdout = String::from_utf8_lossy(&probe_out.stdout);
  let fail_source_text = main_map_val["sourcesContent"]
    .as_array()
    .expect("sourcesContent array")
    .iter()
    .find_map(|c| c.as_str().filter(|t| t.starts_with("defn fail-here!")))
    .expect("expected fail-here! Cirru source starting at line 1 without leading newline");
  let fail_source_lines: Vec<&str> = fail_source_text.lines().collect();
  assert!(
    fail_source_lines.get(1).is_some_and(|l| l.trim_start().starts_with("if flag")),
    "expected line 2 of fail-here! Cirru source to be body `if flag`, got: {fail_source_lines:?}"
  );
  assert!(
    probe_stdout.contains("/hmr.main/fail-here%21/defn.cirru") && probe_stdout.contains(":2:"),
    "expected --enable-source-maps stack trace to map to body line 2 (`if flag`) rather than line 1 header, got:\n{probe_stdout}"
  );

  // (b) Re-emitting after editing `hmr.edit` and deleting `hmr.remove` preserves unchanged mtimes and removes stale artifacts!
  let custom_user_mjs = emit_path.join("user-custom-helper.mjs");
  fs::write(&custom_user_mjs, "export const customHelper = 1;\n").expect("write custom user file");
  // Also place a user-owned `.mjs.map` next to an inactive Calcit namespace (`hmr.user-map-ns.mjs`)
  // to verify `cleanup_stale_namespace_artifacts` removes the stale `.mjs` without deleting a non-Calcit `.mjs.map`!
  let stale_with_user_map_mjs = emit_path.join("hmr.user-map-ns.mjs");
  let user_owned_adjacent_map = emit_path.join("hmr.user-map-ns.mjs.map");
  fs::write(&stale_with_user_map_mjs, "// namespace: hmr.user-map-ns\nexport const x = 1;\n").expect("write stale ns mjs");
  fs::write(
    &user_owned_adjacent_map,
    r#"{"version":3,"file":"hmr.user-map-ns.mjs","sources":["handwritten.js"],"mappings":"AAAA"}"#,
  )
  .expect("write user-owned adjacent map");
  let backdated = SystemTime::now() - Duration::from_secs(60);
  for tracked in [
    &runtime_mjs,
    &core_mjs,
    &keep_mjs,
    &keep_map,
    &edit_mjs,
    &edit_map,
    &main_ns_mjs,
    &main_ns_map,
    &index_mjs,
    &runner_mjs,
    &custom_user_mjs,
  ] {
    let f = fs::File::options().write(true).open(tracked).expect("open for set_modified");
    f.set_modified(backdated).expect("set backdated mtime");
  }
  let keep_mtime_before = fs::metadata(&keep_mjs).unwrap().modified().unwrap();
  let keep_map_mtime_before = fs::metadata(&keep_map).unwrap().modified().unwrap();
  let runtime_mtime_before = fs::metadata(&runtime_mjs).unwrap().modified().unwrap();
  let core_mtime_before = fs::metadata(&core_mjs).unwrap().modified().unwrap();
  let index_mtime_before = fs::metadata(&index_mjs).unwrap().modified().unwrap();
  let runner_mtime_before = fs::metadata(&runner_mjs).unwrap().modified().unwrap();

  let snapshot_v2 = r#"{} (:package |typed-ir-hmr-runtime)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'hmr.main/main!) (:mode :js) (:reload-fn 'hmr.main/reload!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'hmr.keep $ %{} 'FileEntry
      :defs $ {}
        'keep-base $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn keep-base ()
            , 100
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns hmr.keep
    'hmr.edit $ %{} 'FileEntry
      :defs $ {}
        'edit-delta $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn edit-delta ()
            , 25
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns hmr.edit
    'hmr.main $ %{} 'FileEntry
      :defs $ {}
        'fail-here! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn fail-here! (flag)
            if flag
              raise |boom-from-defn
              , 0
          :examples $ []
          :schema $ quote $ Fn Bool (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                _ $ fail-here! false
                total $ + (keep-base) (edit-delta)
              println (str |HMR_OUT= (to-string total))
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io)
        'reload! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn reload! ()
            println (str |HMR_RELOAD= (to-string (+ (keep-base) (edit-delta))))
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns hmr.main
          :require
            hmr.keep :refer $ keep-base
            hmr.edit :refer $ edit-delta
"#;

  fs::write(&snapshot_path, snapshot_v2).expect("write v2 snapshot");
  let build2 = run_calcit_js_typed_ir(root.path(), &snapshot_path, &emit_path);
  let build2_stdout = String::from_utf8_lossy(&build2.stdout);
  assert!(
    build2.status.success(),
    "incremental js build failed:\nstdout:\n{build2_stdout}\nstderr:\n{}",
    String::from_utf8_lossy(&build2.stderr)
  );

  // Unchanged files keep exact mtimes!
  assert_eq!(fs::metadata(&keep_mjs).unwrap().modified().unwrap(), keep_mtime_before);
  assert_eq!(fs::metadata(&keep_map).unwrap().modified().unwrap(), keep_map_mtime_before);
  assert_eq!(fs::metadata(&runtime_mjs).unwrap().modified().unwrap(), runtime_mtime_before);
  assert_eq!(fs::metadata(&core_mjs).unwrap().modified().unwrap(), core_mtime_before);
  assert_eq!(fs::metadata(&index_mjs).unwrap().modified().unwrap(), index_mtime_before);
  assert_eq!(fs::metadata(&runner_mjs).unwrap().modified().unwrap(), runner_mtime_before);

  // Edited modules updated!
  assert!(fs::metadata(&edit_mjs).unwrap().modified().unwrap() > keep_mtime_before);
  assert!(fs::metadata(&main_ns_mjs).unwrap().modified().unwrap() > keep_mtime_before);
  assert!(
    !build2_stdout.contains("hmr.keep.mjs"),
    "unchanged hmr.keep.mjs must not be rewritten:\n{build2_stdout}"
  );
  assert!(
    build2_stdout.contains("hmr.edit.mjs"),
    "modified hmr.edit.mjs must be written:\n{build2_stdout}"
  );

  // Removed namespace `.mjs` and `.mjs.map` cleaned up, while user and error files stay intact!
  assert!(!remove_mjs.exists(), "deleted namespace hmr.remove.mjs must be removed");
  assert!(!remove_map.exists(), "deleted namespace hmr.remove.mjs.map must be removed");
  assert!(
    !stale_with_user_map_mjs.exists(),
    "inactive generated namespace mjs must be removed"
  );
  assert!(
    user_owned_adjacent_map.is_file(),
    "user-supplied .mjs.map without calcit:// source URI must be preserved"
  );
  assert!(custom_user_mjs.is_file(), "non-Calcit user file must not be deleted");
  assert!(
    emit_path.join("calcit.build-errors.mjs").is_file(),
    "calcit.build-errors.mjs must be preserved"
  );

  let run_main_v2 = Command::new("node").arg(&runner_mjs).output().expect("run node main.mjs v2");
  assert!(run_main_v2.status.success());
  assert_eq!(String::from_utf8_lossy(&run_main_v2.stdout).trim(), "HMR_OUT=125");
}

#[test]
fn typed_ir_js_executes_js_value_narrowers_and_try_js_cast_composition() {
  let root = tempfile::tempdir().expect("create temp workspace");
  let snapshot_path = root.path().join("calcit.cirru");
  let emit_path = root.path().join("js-out");

  let snapshot = r#"{} (:package |typed-ir-js-value-cli)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.jsv/main!) (:mode :js) (:reload-fn 'demo.jsv/main!) (:target :node)
      :feature-policy $ {} (:dynamic :error) (:js-ffi :error)
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.jsv
    %{} 'FileEntry
      :defs $ {}
        'Point $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Point (:x Number)
          :examples $ []
          :schema $ quote StructDef
        'BadgeHost $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defexternal BadgeHost (:target :node)
            :label String
            :count Number
          :examples $ []
          :schema $ quote Trait
        'make-nan $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn make-nan () (js-value:from 0)
          :examples $ []
          :ffi $ {} (:target :node)
            :js $ {} (:inline "|() => Number.NaN")
          :schema $ quote $ Fn (-> JsValue) (:features :js-ffi)
        'make-inf $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn make-inf () (js-value:from 0)
          :examples $ []
          :ffi $ {} (:target :node)
            :js $ {} (:inline "|() => Number.POSITIVE_INFINITY")
          :schema $ quote $ Fn (-> JsValue) (:features :js-ffi)
        'make-undef $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn make-undef () (js-value:from 0)
          :examples $ []
          :ffi $ {} (:target :node)
            :js $ {} (:inline "|() => undefined")
          :schema $ quote $ Fn (-> JsValue) (:features :js-ffi)
        'make-null $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn make-null () (js-value:from 0)
          :examples $ []
          :ffi $ {} (:target :node)
            :js $ {} (:inline "|() => null")
          :schema $ quote $ Fn (-> JsValue) (:features :js-ffi)
        'make-throwing-proxy $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn make-throwing-proxy () (js-value:from 0)
          :examples $ []
          :ffi $ {} (:target :node)
            :js $ {} (:inline "|() => new Proxy({}, { has() { throw new Error('proxy-trap'); } })")
          :schema $ quote $ Fn (-> JsValue) (:features :js-ffi)
        'classify-js-value $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn classify-js-value (v)
            if (js-value:nullish? v) |nullish
              match (js-value:as-string v)
                (:some s) (str |str: s)
                (:none)
                  match (js-value:as-number v)
                    (:some n) (str |num: (to-string n))
                    (:none)
                      match (js-value:as-bool v)
                        (:some b) (str |bool: (to-string b))
                        (:none)
                          match (js-value:as-object v)
                            (:some obj)
                              match (try-js-cast obj BadgeHost)
                                (:some badge) (str |badge: (.-label badge) |: (to-string (.-count badge)))
                                (:none) |plain-obj
                            (:none) |other
          :examples $ []
          :schema $ quote $ Fn JsValue (-> String) (:features :js-ffi)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                as-str-fn js-value:as-string
                from-fn js-value:from
                badge-raw $ calcit.js/&js-object :label |pro :count 7
                plain-raw $ calcit.js/&js-object :x 1
              assert= (Some |direct) (as-str-fn (from-fn |direct))
              assert= |str:hello $ classify-js-value (js-value:from |hello)
              assert= |num:42 $ classify-js-value (js-value:from 42)
              assert= |other $ classify-js-value (make-nan)
              assert= |other $ classify-js-value (make-inf)
              assert= |bool:true $ classify-js-value (js-value:from true)
              assert= |bool:false $ classify-js-value (js-value:from false)
              assert= |nullish $ classify-js-value (make-null)
              assert= |nullish $ classify-js-value (make-undef)
              assert= |badge:pro:7 $ classify-js-value (js-value:from badge-raw)
              assert= |plain-obj $ classify-js-value (js-value:from plain-raw)
              assert= |other $ classify-js-value (js-value:from ([] 1 2))
              assert= |other $ classify-js-value (js-value:from (&{} :a 1))
              assert= |other $ classify-js-value (js-value:from (#{} 1 2))
              assert= |other $ classify-js-value (js-value:from (&buffer 1 2))
              assert= |other $ classify-js-value (js-value:from (Point :x 9))
              assert= |other $ classify-js-value (js-value:from (Some 3))
              assert= |other $ classify-js-value (make-throwing-proxy)
              println |JS_VALUE_OK
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io :js-ffi)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.jsv
"#;

  fs::write(&snapshot_path, snapshot).expect("write js-value snapshot");

  let js_compile = run_calcit_js_typed_ir(root.path(), &snapshot_path, &emit_path);
  assert!(
    js_compile.status.success(),
    "js compile failed:\n{}\n{}",
    String::from_utf8_lossy(&js_compile.stdout),
    String::from_utf8_lossy(&js_compile.stderr)
  );

  let node_out = Command::new("node")
    .arg(emit_path.join("index.mjs"))
    .output()
    .expect("run node index.mjs");
  assert!(
    node_out.status.success(),
    "node index.mjs failed:\n{}\n{}",
    String::from_utf8_lossy(&node_out.stdout),
    String::from_utf8_lossy(&node_out.stderr)
  );
  assert!(
    String::from_utf8_lossy(&node_out.stdout).contains("JS_VALUE_OK"),
    "expected JS_VALUE_OK in stdout, got:\n{}",
    String::from_utf8_lossy(&node_out.stdout)
  );
}

#[test]
fn typed_ir_js_executes_try_js_and_extended_js_value_narrowers() {
  let root = tempfile::tempdir().expect("create temp workspace");
  let snapshot_path = root.path().join("calcit.cirru");
  let emit_path = root.path().join("js-out");

  let snapshot = r#"{} (:package |typed-ir-try-js-e2e)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.tryjs/main!) (:mode :js) (:reload-fn 'demo.tryjs/main!) (:target :node)
      :feature-policy $ {} (:dynamic :error) (:js-ffi :error)
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.tryjs
    %{} 'FileEntry
      :defs $ {}
        'Showable $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait Showable
            .tag-label $ Fn Self (-> String)
          :examples $ []
          :schema $ quote Trait
        'Point $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Point (:impls Showable) (:x Number)
          :examples $ []
          :schema $ quote StructDef
        'PointShowImpl $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl Point Showable
            .tag-label $ fn (p) |point
          :examples $ []
          :schema $ quote Impl
        'throw-sync-value $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn throw-sync-value () 0
          :examples $ []
          :ffi $ {} (:target :node)
            :js $ {} (:inline "|() => { throw new Error('sync-boom'); }")
          :schema $ quote $ Fn (-> Number) (:features :js-ffi)
        'read-throwing-getter $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn read-throwing-getter ()
            let
                host $ calcit.js/&js-object :ok true
              calcit.js/js-get host :localStorage
          :examples $ []
          :ffi $ {} (:target :node)
            :js $ {} (:inline "|() => { const host = {}; Object.defineProperty(host, 'localStorage', { get() { throw new Error('SecurityError'); } }); return host.localStorage; }")
          :schema $ quote $ Fn (-> JsObject) (:features :js-ffi)
        'AsyncTextHost $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defexternal AsyncTextHost (:target :node)
            .text $ Fn Self (-> String) (:async)
          :examples $ []
          :schema $ quote Trait
        'make-async-ok-host $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn make-async-ok-host ()
            js-cast (calcit.js/&js-object) AsyncTextHost
          :examples $ []
          :ffi $ {} (:target :node)
            :js $ {} (:inline "|() => ({ text: () => Promise.resolve('async-ok') })")
          :schema $ quote $ Fn (-> AsyncTextHost) (:features :js-ffi)
        'make-async-fail-host $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn make-async-fail-host ()
            js-cast (calcit.js/&js-object) AsyncTextHost
          :examples $ []
          :ffi $ {} (:target :node)
            :js $ {} (:inline "|() => ({ text: () => Promise.reject(new Error('async-boom')) })")
          :schema $ quote $ Fn (-> AsyncTextHost) (:features :js-ffi)
        'make-js-array $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn make-js-array () (js-value:from 0)
          :examples $ []
          :ffi $ {} (:target :node)
            :js $ {} (:inline "|() => ['a', 'b']")
          :schema $ quote $ Fn (-> JsValue) (:features :js-ffi)
        'make-null-proto-obj $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn make-null-proto-obj () (js-value:from 0)
          :examples $ []
          :ffi $ {} (:target :node)
            :js $ {} (:inline "|() => Object.assign(Object.create(null), { k: 1 })")
          :schema $ quote $ Fn (-> JsValue) (:features :js-ffi)
        'make-uint8 $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn make-uint8 () (js-value:from 0)
          :examples $ []
          :ffi $ {} (:target :node)
            :js $ {} (:inline "|() => new Uint8Array([9, 8])")
          :schema $ quote $ Fn (-> JsValue) (:features :js-ffi)
        'make-node-buffer $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn make-node-buffer () (js-value:from 0)
          :examples $ []
          :ffi $ {} (:target :node)
            :js $ {} (:inline "|() => Buffer.from([1, 2, 3])")
          :schema $ quote $ Fn (-> JsValue) (:features :js-ffi)
        'make-js-fn $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn make-js-fn () (js-value:from 0)
          :examples $ []
          :ffi $ {} (:target :node)
            :js $ {} (:inline "|() => ((x) => x + 1)")
          :schema $ quote $ Fn (-> JsValue) (:features :js-ffi)
        'make-throwing-proxy $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn make-throwing-proxy () (js-value:from 0)
          :examples $ []
          :ffi $ {} (:target :node)
            :js $ {} (:inline "|() => new Proxy({}, { getPrototypeOf() { throw new Error('revoked'); }, has() { throw new Error('revoked'); } })")
          :schema $ quote $ Fn (-> JsValue) (:features :js-ffi)
        'make-spoofed-int16 $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn make-spoofed-int16 () (js-value:from 0)
          :examples $ []
          :ffi $ {} (:target :node)
            :js $ {} (:inline "|() => Object.defineProperty(new Int16Array([256]), Symbol.toStringTag, { value: 'Uint8Array' })")
          :schema $ quote $ Fn (-> JsValue) (:features :js-ffi)
        'make-foreign-uint8 $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn make-foreign-uint8 () (js-value:from 0)
          :examples $ []
          :ffi $ {} (:target :node)
            :js $ {} (:inline "|() => vm.runInNewContext('new Uint8Array([104, 105])')")
              :modules $ {} $ :vm |node:vm
          :schema $ quote $ Fn (-> JsValue) (:features :js-ffi)
        'throw-null-proto-err $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn throw-null-proto-err () 0
          :examples $ []
          :ffi $ {} (:target :node)
            :js $ {} (:inline "|() => { throw Object.create(null); }")
          :schema $ quote $ Fn (-> Number) (:features :js-ffi)
        'throw-bad-getter-err $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn throw-bad-getter-err () 0
          :examples $ []
          :ffi $ {} (:target :node)
            :js $ {} (:inline "|() => { throw { get message() { throw new Error('getter'); } }; }")
          :schema $ quote $ Fn (-> Number) (:features :js-ffi)
        'sync-getter-case $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn sync-getter-case ()
            try-js
              let
                  _ $ read-throwing-getter
                , |unreachable
          :examples $ []
          :schema $ quote $ Fn (-> (Result String String)) (:features :js-ffi)
        'sync-throw-case $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn sync-throw-case ()
            try-js $ throw-sync-value
          :examples $ []
          :schema $ quote $ Fn (-> (Result Number String)) (:features :js-ffi)
        'async-ok-case $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn async-ok-case ()
            try-js
              calcit.js/js-await $ .text (make-async-ok-host)
          :examples $ []
          :schema $ quote $ Fn (-> (Result String String)) (:async) (:features :js-ffi)
        'async-reject-case $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn async-reject-case ()
            try-js
              calcit.js/js-await $ .text (make-async-fail-host)
          :examples $ []
          :schema $ quote $ Fn (-> (Result String String)) (:async) (:features :js-ffi)
        'async-pre-throw-case $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn async-pre-throw-case ()
            try-js
              do
                let ((_ $ throw-sync-value)) &unit
                calcit.js/js-await $ .text (make-async-ok-host)
          :examples $ []
          :schema $ quote $ Fn (-> (Result String String)) (:async) (:features :js-ffi)
        'classify-kind $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn classify-kind (v)
            match (js-value:as-object v)
              (:some _) :object
              (:none)
                match (js-value:as-array v)
                  (:some _) :array
                  (:none)
                    match (js-value:as-buffer v)
                      (:some _) :buffer
                      (:none)
                        match (js-value:as-callable v)
                          (:some _) :callable
                          (:none) :other
          :examples $ []
          :schema $ quote $ Fn JsValue (-> Tag) (:features :js-ffi)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            do
              assert= (Result :ok 42) (try-js 42)
              assert= (Result :err |sync-boom) (sync-throw-case)
              assert= (Result :err |SecurityError) (sync-getter-case)
              let
                  ok-async $ calcit.js/js-await (async-ok-case)
                  err-async $ calcit.js/js-await (async-reject-case)
                  pre-err $ calcit.js/js-await (async-pre-throw-case)
                assert= (Result :ok |async-ok) ok-async
                assert= (Result :err |async-boom) err-async
                assert= (Result :err |sync-boom) pre-err
              let
                  as-arr-fn js-value:as-array
                  as-buf-fn js-value:as-buffer
                  as-fn js-value:as-callable
                assert= true $ .some? (as-arr-fn (make-js-array))
                assert= true $ .some? (as-buf-fn (make-uint8))
                assert= true $ .some? (as-fn (make-js-fn))
              assert= :object $ classify-kind (make-null-proto-obj)
              assert= :array $ classify-kind (make-js-array)
              assert= :buffer $ classify-kind (make-uint8)
              assert= :buffer $ classify-kind (make-node-buffer)
              assert= :callable $ classify-kind (make-js-fn)
              assert= :other $ classify-kind (make-throwing-proxy)
              assert= :object $ classify-kind (make-spoofed-int16)
              assert= true $ .none? (js-value:as-buffer (make-spoofed-int16))
              match (js-value:as-buffer (make-foreign-uint8))
                (:some buf) (assert= (Result :ok |hi) (.to-utf8 buf))
                (:none) (raise |expected-foreign-uint8-buffer)
              assert= (Result :err "|JavaScript host error") (try-js $ throw-null-proto-err)
              assert= (Result :err "|JavaScript host error") (try-js $ throw-bad-getter-err)
              ; Ensure `js-value:as-object` rejects ALL Calcit runtime values
              let
                  r $ ref 10
                  d $ dyn:box (Point :x 1) Showable
                  a $ any:box (Point :x 2)
                assert= :other $ classify-kind (js-value:from (Point :x 3))
                assert= :other $ classify-kind (js-value:from (Some 1))
                assert= :other $ classify-kind (js-value:from (Result :ok 1))
                assert= :other $ classify-kind (js-value:from (&{} :a 1))
                assert= :other $ classify-kind (js-value:from (#{} 1 2))
                assert= :other $ classify-kind (js-value:from r)
                assert= :other $ classify-kind (js-value:from (quote sym))
                assert= :other $ classify-kind (js-value:from :kw)
                match ("|a b" .parse-cirru)
                  (:ok cq) (assert= :other $ classify-kind (js-value:from cq))
                  (:err err) (raise err)
                assert= :other $ classify-kind (js-value:from d)
                assert= :other $ classify-kind (js-value:from a)
                assert= :buffer $ classify-kind (js-value:from (&buffer 4 5))
                println |TRY_JS_E2E_OK
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:async) (:features :io :js-ffi)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.tryjs
"#;

  fs::write(&snapshot_path, snapshot).expect("write try-js e2e snapshot");

  let dep_out = Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("HOME", root.path())
    .env("NO_COLOR", "1")
    .args(["--tips-level", "none"])
    .arg(&snapshot_path)
    .args(["analyze", "weak-types", "--only", "deprecated-call", "--format", "json"])
    .output()
    .expect("run analyze weak-types");
  assert!(
    dep_out.status.success(),
    "analyze weak-types failed:\n{}\n{}",
    String::from_utf8_lossy(&dep_out.stdout),
    String::from_utf8_lossy(&dep_out.stderr)
  );
  let dep_json: serde_json::Value = serde_json::from_slice(&dep_out.stdout).expect("parse weak-types json");
  assert_eq!(dep_json["data"]["summary"]["calls"], 0, "expected 0 deprecated calls: {dep_json}");

  let js_compile = run_calcit_js_typed_ir(root.path(), &snapshot_path, &emit_path);
  assert!(
    js_compile.status.success(),
    "js compile failed:\n{}\n{}",
    String::from_utf8_lossy(&js_compile.stdout),
    String::from_utf8_lossy(&js_compile.stderr)
  );

  let node_out = Command::new("node")
    .arg(emit_path.join("index.mjs"))
    .output()
    .expect("run node index.mjs");
  assert!(
    node_out.status.success(),
    "node index.mjs failed:\n{}\n{}",
    String::from_utf8_lossy(&node_out.stdout),
    String::from_utf8_lossy(&node_out.stderr)
  );
  assert!(
    String::from_utf8_lossy(&node_out.stdout).contains("TRY_JS_E2E_OK"),
    "expected TRY_JS_E2E_OK in stdout, got:\n{}",
    String::from_utf8_lossy(&node_out.stdout)
  );
}

#[test]
fn typed_ir_js_cli_cirru_descriptors_and_static_surface_parity() {
  let root = tempfile::tempdir().expect("create temp workspace");
  let snapshot_path = root.path().join("calcit.cirru");
  let emit_path = root.path().join("js-out");

  let snapshot = r#"{} (:package |typed-ir-cli-parity-3281)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.parity/main!) (:mode :js) (:reload-fn 'demo.parity/main!)
      :feature-policy $ {} (:dynamic :allow)
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.parity
    %{} 'FileEntry
      :defs $ {}
        'Point $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Point (:x Number) (:y Number)
          :examples $ []
          :schema $ quote StructDef
        'WireRow $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct WireRow (:label String) (:score (Option Number))
          :examples $ []
          :schema $ quote StructDef
        'decode-wire-row $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn decode-wire-row (raw-json)
            match (json:parse raw-json)
              (:ok payload) (try-decode-map-as payload WireRow)
              (:err msg) (Result :err msg)
          :examples $ []
          :schema $ quote $ Fn String (-> (Result WireRow String))
        'LocalRecNum $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct LocalRec (:v Number)
          :examples $ []
          :schema $ quote StructDef
        'LocalRecStr $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct LocalRec (:v String)
          :examples $ []
          :schema $ quote StructDef
        'LocalRecNum2 $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct LocalRec (:v Number)
          :examples $ []
          :schema $ quote StructDef
        'ProtoBox $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct ProtoBox (:__proto__ Number)
          :examples $ []
          :schema $ quote StructDef
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                tree $ parse-cirru "|defn add (a b)\n  + a b"
                rows $ parse-cirru-list "|a b\nc (d e)"
                semi-rows $ parse-cirru-list "|; comment\n  child\na b"
                semi-mid $ parse-cirru-list "|a;b c"
                comma-leaf $ parse-cirru-list "|a,b"
                comma-paren-leaf $ parse-cirru-list "|(,b)"
                comma-sib $ parse-cirru-list "|a\n  , b c\n  d"
                comma-nest $ parse-cirru-list "|a\n  , b c\n    e\n  d"
                comma-inline $ parse-cirru-list "|a (, b c) d"
                comma-top $ parse-cirru-list "|, a b\n  c"
                one-line $ format-cirru-one-liner ([] |add |a ([] |inc |b))
                multi-line $ format-cirru $ [] ([] |a |b)
                empty-line-fmt $ format-cirru $ [] ([])
                t1 $ deftrait Marker
                t2 $ deftrait Marker
                s-num LocalRecNum
                s-str LocalRecStr
                s-num-2 LocalRecNum
                pbox $ ProtoBox :__proto__ 42
                proto-imp $ &impl::new :ProtoImpl ([] :__proto__ inc)
                poly-id $ fn (x) x
                clos-fn $ fn () 42
                clos-comb $ .map inc inc
                pt $ Point :x 10 :y 20
                pt2 $ update pt :x inc
                m0 $ &{} :a 1 :b 2 :c 3 :d 4
                ks $ [] :b :d
                m1 $ dissoc m0 :a & ks
                m2 $ .dissoc m0 :a & ks
                fmt-inc $ .map str inc
                row0 $ WireRow :label |alpha :score (Some 9)
                wire-str $ json-stringify $ encode-map-as row0 WireRow
              assert= true (.list? tree)
              assert= (Some ([] ([] |defn |add ([] |a |b) ([] |+ |a |b)))) (.to-list tree)
              assert= 2 (count rows)
              assert= ([] ([] "|;" |comment ([] |child)) ([] |a |b)) semi-rows
              assert= ([] ([] "|a;b" |c)) semi-mid
              assert= ([] ([] |a,b)) comma-leaf
              assert= ([] ([] ([] |,b))) comma-paren-leaf
              assert= ([] ([] |a |b |c ([] |d))) comma-sib
              assert= ([] ([] |a |b |c ([] |e) ([] |d))) comma-nest
              assert= ([] ([] |a |b |c |d)) comma-inline
              assert= ([] |a |b ([] |c)) comma-top
              assert= "|add a $ inc b" one-line
              assert= "|\na b\n" multi-line
              assert= "|\n\n" empty-line-fmt
              assert= false (= t1 t2)
              assert= true (< (&compare t1 t2) 0)
              assert= false (= s-num s-str)
              assert= true (= s-num s-num-2)
              assert= 2 (count (#{} s-num s-str s-num-2))
              assert= 42 (:__proto__ pbox)
              assert= None (&impl:origin proto-imp)
              assert= true (= proto-imp (&impl::new :ProtoImpl ([] :__proto__ inc)))
              assert= 7 (poly-id 7)
              assert= |ok (poly-id |ok)
              assert= true (identical? clos-fn clos-fn)
              assert= 42 (clos-fn)
              assert= true (identical? clos-comb clos-comb)
              assert= 7 (clos-comb 5)
              assert= 11 (:x pt2)
              assert= (&{} :c 3) m1
              assert= (&{} :c 3) m2
              assert= |8 (fmt-inc 7)
              assert= (Result :ok row0) (decode-wire-row wire-str)
              println |PARITY_3281_OK
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.parity
"#;

  fs::write(&snapshot_path, snapshot).expect("write parity snapshot");

  let js_compile = run_calcit_js_typed_ir(root.path(), &snapshot_path, &emit_path);
  assert!(
    js_compile.status.success(),
    "js compile failed:\n{}\n{}",
    String::from_utf8_lossy(&js_compile.stdout),
    String::from_utf8_lossy(&js_compile.stderr)
  );

  let node_out = Command::new("node")
    .arg(emit_path.join("index.mjs"))
    .output()
    .expect("run node index.mjs");
  assert!(
    node_out.status.success(),
    "node index.mjs failed:\n{}\n{}",
    String::from_utf8_lossy(&node_out.stdout),
    String::from_utf8_lossy(&node_out.stderr)
  );
  assert!(
    String::from_utf8_lossy(&node_out.stdout).contains("PARITY_3281_OK"),
    "expected PARITY_3281_OK in stdout, got:\n{}",
    String::from_utf8_lossy(&node_out.stdout)
  );

  let runtime_mjs_path = emit_path.join("$runtime.mjs");
  let proto_guard_script = r#"
import { pathToFileURL } from "node:url";
const { $structDefNew, $nativeStructConstruct, $implNew, $implGet } = await import(pathToFileURL(process.argv[1]).href);
const def = $structDefNew(Symbol.for(':S'), [Symbol.for(':__proto__'), 'Number']);
const inst = $nativeStructConstruct(def, Symbol.for(':__proto__'), 99);
if (Object.getPrototypeOf(inst) !== Object.prototype || inst.__proto__ !== 99) throw new Error('bad struct __proto__');
let rejectedStruct = false;
try { $nativeStructConstruct(def, '__struct', 1); } catch (_) { rejectedStruct = true; }
if (!rejectedStruct) throw new Error('expected __struct field rejection');
const fn = (x) => x + 1;
const imp = $implNew(Symbol.for(':I'), [Symbol.for(':__proto__'), fn]);
if (Object.getPrototypeOf(imp) !== Object.prototype || $implGet(imp, Symbol.for(':__proto__')) !== fn) throw new Error('bad impl __proto__');
"#;
  let proto_out = Command::new("node")
    .args(["--input-type=module", "-e", proto_guard_script, "--"])
    .arg(&runtime_mjs_path)
    .output()
    .expect("run node proto guard check");
  assert!(
    proto_out.status.success(),
    "proto guard failed:\n{}\n{}",
    String::from_utf8_lossy(&proto_out.stdout),
    String::from_utf8_lossy(&proto_out.stderr)
  );
}

#[test]
fn typed_ir_js_cli_coderabbit_pr3290_regressions() {
  let root = tempfile::tempdir().expect("create temp workspace");
  let snapshot_path = root.path().join("calcit.cirru");
  let emit_path = root.path().join("js-out");

  let fake_mod_path = root.path().join("proto_mod.mjs");
  fs::write(&fake_mod_path, "const v = 777;\nexport { v as __proto__ };\n").expect("write proto_mod.mjs");
  let fake_spec = format!("./{}", fake_mod_path.file_name().unwrap().to_string_lossy());

  let snapshot = format!(
    r#"{{}} (:package |typed-ir-cli-cr-3290)
  :entries $ {{}} $ :default
    {{}} (:description |) (:init-fn 'demo.cr3290/main!) (:mode :js) (:reload-fn 'demo.cr3290/main!)
      :feature-policy $ {{}}
      :modules $ []
      :type-slots $ {{}}
  :files $ {{}} $ 'demo.cr3290
    %{{}} 'FileEntry
      :defs $ {{}}
        'BoxVal $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defstruct BoxVal (:impls RestBoxOps AltBoxOps) (:label String) (:base Number) (:__def Number) (:__proto__ Number)
          :examples $ []
          :schema $ quote StructDef
        'RestBoxOps $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ deftrait RestBoxOps
            .sum $ Fn Self String (List Number) (-> String)
            .pair-tag $ Fn Self Number Number (-> String)
          :examples $ []
          :schema $ quote Trait
        'AltBoxOps $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ deftrait AltBoxOps
            .sum $ Fn Self String (List Number) (-> String)
            .__proto__ $ Fn Self (-> Number)
          :examples $ []
          :schema $ quote Trait
        'BoxVal:RestBoxOps $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defimpl BoxVal RestBoxOps
            .sum $ fn (self tag xs)
              str tag |: (:base self) |: (foldl xs 0 &+)
            .pair-tag $ fn (self n m)
              str (:label self) |: n |: m
          :examples $ []
          :schema $ quote Impl
        'BoxVal:AltBoxOps $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defimpl BoxVal AltBoxOps
            .sum $ fn (self tag _xs)
              str |ALT: tag |: (:label self)
            .__proto__ $ fn (self) (:__proto__ self)
          :examples $ []
          :schema $ quote Impl
        'WireCustom $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ deftrait WireCustom
            .parse-json $ Fn Self (-> (Result String String))
          :examples $ []
          :schema $ quote Trait
        'CustomReader $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defstruct CustomReader (:impls WireCustom) (:payload String)
          :examples $ []
          :schema $ quote StructDef
        'CustomReader:WireCustom $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defimpl CustomReader WireCustom
            .parse-json $ fn (self)
              Result :ok (str |custom: (:payload self))
          :examples $ []
          :schema $ quote Impl
        'Status $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defenum Status (:ready) (:code Number)
          :examples $ []
          :schema $ quote EnumDef
        'StatusOrStr $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defunion StatusOrStr Status String
          :examples $ []
          :schema $ quote UnionDef
        'MapRowNum $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defstruct MapRowNum (:x Number)
          :examples $ []
          :schema $ quote StructDef
        'MapRowStr $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defstruct MapRowStr (:x String)
          :examples $ []
          :schema $ quote StructDef
        'RowNumOrMap $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defunion RowNumOrMap MapRowNum (Map Tag Number)
          :examples $ []
          :schema $ quote UnionDef
        'RowStrOrMap $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defunion RowStrOrMap MapRowStr (Map Tag Number)
          :examples $ []
          :schema $ quote UnionDef
        'WireRec $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defstruct WireRec (:id Number)
          :examples $ []
          :schema $ quote StructDef
        'LocalDef $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defstruct LocalDef (:__def Number)
          :examples $ []
          :schema $ quote StructDef
        'SdD1 $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Box (:x Number 1)
          :examples $ []
          :schema $ quote StructDef
        'SdD2 $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Box (:x Number 2)
          :examples $ []
          :schema $ quote StructDef
        'BoxNum $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defstruct B (:v Number)
          :examples $ []
          :schema $ quote StructDef
        'BoxStr $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defstruct B (:v String)
          :examples $ []
          :schema $ quote StructDef
        'read-custom-wire $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defn read-custom-wire (r)
            match (&trait-call WireCustom :parse-json r)
              (:ok s) s
              (:err e) e
          :examples $ []
          :schema $ quote $ Fn (Dyn WireCustom) (-> String)
        'main! $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                bv $ BoxVal :label |box :base 10 :__def 42 :__proto__ 99
                tup-pair $ assert-type ([] 7 8) (Tuple Number Number)
                tup-res $ &trait-call RestBoxOps :sum bv |tup ([] 7 8)
                ord-ref $ ref 0
                mk-ord-tup $ fn () (fn-type $ Fn (-> (List Number))) ([] (deref ord-ref) 9)
                ord-tup-res $ &trait-call RestBoxOps :sum (do (reset! ord-ref 1) bv) |ord (mk-ord-tup)
                str-method-res $ &trait-call RestBoxOps |pair-tag bv 8 9 & ([])
                nums $ [] 1 2 3
                rest-sum $ &trait-call RestBoxOps :sum bv |numbers nums
                alt-sum $ &trait-call AltBoxOps :sum bv |numbers nums
                proto-m $ &trait-call AltBoxOps :__proto__ bv
                dyn-reader $ dyn:box (CustomReader :payload |ok) WireCustom
                custom-wire $ read-custom-wire dyn-reader
                iife-tup $ (fn (d) (fn-type $ Fn Dynamic (-> (Tuple Number Number))) ([] 1 2)) 99
                cap-res $ let ((x 1))
                  let ((f (fn (n) ([] x n))))
                    let ((x 10))
                      [] (f 2) (f 3)
                deep-let-res $ let ((f (fn (v) v)))
                  let ((a (f 1)))
                    let ((b (f 2)))
                      let ((c (f 3)))
                        let ((d (f 4)))
                          let ((e (f 5)))
                            let ((g (f 6)))
                              [] a b c d e g (f |done)
                shadow-fn $ let ((f (fn (v) v)))
                  let ((inner (fn (f) (+ f 10))))
                    [] (inner 5) (f |s)
                loc-def $ let ((inst (LocalDef :__def 42)))
                  let ((updated (assoc inst :__def 55)))
                    [] (:__def inst) (:__def updated) (= (struct-definition inst) (struct-definition updated))
                probe-imp $ &impl::new :Probe ([] :name inc)
                mk-clos $ fn (k)
                  fn-type $ Fn Number (-> Impl)
                  &impl::new :Clos ([] :run (fn (x) (fn-type $ Fn Number (-> Number)) (+ x k)))
                imp-c1 $ mk-clos 1
                imp-c2 $ mk-clos 1
                sd-d1 SdD1
                sd-d2 SdD2
                ol-1 $ BoxNum :v 1
                ol-2 $ BoxStr :v |s
                jv $ JsonValue :number 7
                jv-self $ try-decode-map-as jv JsonValue
                r0 $ ref 7
                r-enc $ encode-map-as r0 (Ref Number)
                r-dec $ decode-map-as r-enc (Ref Number)
                r-bare-err $ result:err? (try-decode-map-as 7 (Ref Number))
                u-str $ encode-map-as (assert-type |ready StatusOrStr) StatusOrStr
                u-ok-str $ encode-map-as (assert-type (MapRowStr :x |ok) RowStrOrMap) RowStrOrMap
                plain-edn-map $ match (edn:parse "|{{}} (:id 7)") ((:ok v) (try-decode-map-as v WireRec)) ((:err e) (Result :err e))
                c-paren-dollar $ parse-cirru-list "|outer (a $ b)"
                c-indent4 $ parse-cirru-list "|a\n    b"
                c-bad-q $ result:err? $ try-parse-cirru-list (str "|a " (char-from-code 34) (char-from-code 92) |q (char-from-code 34))
                c-bad-u $ result:err? $ try-parse-cirru-list (str "|a " (char-from-code 34) (char-from-code 92) "|u{{41}}" (char-from-code 34))
                c-ok-sq $ try-parse-cirru-list (str "|a " (char-from-code 34) (char-from-code 92) (char-from-code 39) (char-from-code 34))
                c-fmt-ctrl $ format-cirru-one-liner ([] |a |$ "|," |)
                c-rt-ctrl $ parse-cirru-list c-fmt-ctrl
              assert= |tup:10:15 tup-res
              assert= |ord:10:10 ord-tup-res
              assert= |box:8:9 str-method-res
              assert= |numbers:10:6 rest-sum
              assert= |ALT:numbers:box alt-sum
              assert= 99 proto-m
              assert= 42 (:__def bv)
              assert= 99 (:__proto__ bv)
              assert= |custom:ok custom-wire
              assert-type iife-tup (Tuple Number Number)
              assert= ([] 1 2) iife-tup
              assert= ([] ([] 1 2) ([] 1 3)) cap-res
              assert= ([] 1 2 3 4 5 6 |done) deep-let-res
              assert= ([] 15 |s) shadow-fn
              assert= ([] 42 55 true) loc-def
              assert= None (&impl:origin probe-imp)
              assert= false (= imp-c1 imp-c2)
              assert= false (= 0 (&compare imp-c1 imp-c2))
              assert= 0 (&compare imp-c1 imp-c1)
              assert= false (= sd-d1 sd-d2)
              assert= 2 (count (#{{}} sd-d1 sd-d2))
              assert= false (&struct:matches? ol-1 ol-2)
              assert= true (&struct:matches? ol-1 BoxNum)
              assert= (Result :ok jv) jv-self
              assert= 7 (deref r-dec)
              assert= true r-bare-err
              assert= |ready u-str
              assert= (&{{}} :x |ok) u-ok-str
              assert= (Result :ok (WireRec :id 7)) plain-edn-map
              assert= ([] ([] |outer ([] |a ([] |b)))) c-paren-dollar
              assert= ([] ([] |a ([] ([] |b)))) c-indent4
              assert= true c-bad-q
              assert= true c-bad-u
              assert= (Result :ok ([] ([] |a "|'"))) c-ok-sq
              assert= ([] ([] |a |$ "|," |)) c-rt-ctrl
              assert= (Some 777) (js-value:as-number (js-value:from __proto__))
              println |CR_3290_OK
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io :state :js-ffi)
      :ns $ %{{}} 'NsEntry (:doc |)
        :code $ quote $ ns demo.cr3290
          :require
            "|{fake_spec}" :refer $ __proto__
"#
  );

  fs::write(&snapshot_path, snapshot).expect("write cr3290 snapshot");
  fs::copy(&fake_mod_path, emit_path.parent().unwrap().join("js-out-placeholder")).ok();
  fs::create_dir_all(&emit_path).expect("create js-out");
  fs::copy(&fake_mod_path, emit_path.join("proto_mod.mjs")).expect("copy proto_mod.mjs into js-out");

  let js_compile = run_calcit_js_typed_ir(root.path(), &snapshot_path, &emit_path);
  assert!(
    js_compile.status.success(),
    "js compile failed:\n{}\n{}",
    String::from_utf8_lossy(&js_compile.stdout),
    String::from_utf8_lossy(&js_compile.stderr)
  );

  let main_mjs = fs::read_to_string(emit_path.join("demo.cr3290.mjs")).expect("read emitted demo.cr3290.mjs");
  assert!(
    main_mjs.contains("import { __proto__ as "),
    "expected valid named import for __proto__, got:\n{}",
    main_mjs.lines().take(20).collect::<Vec<_>>().join("\n")
  );

  let node_out = Command::new("node")
    .arg(emit_path.join("index.mjs"))
    .output()
    .expect("run node index.mjs");
  assert!(
    node_out.status.success(),
    "node index.mjs failed:\n{}\n{}",
    String::from_utf8_lossy(&node_out.stdout),
    String::from_utf8_lossy(&node_out.stderr)
  );
  assert!(
    String::from_utf8_lossy(&node_out.stdout).contains("CR_3290_OK"),
    "expected CR_3290_OK in stdout, got:\n{}",
    String::from_utf8_lossy(&node_out.stdout)
  );

  // Also verify RowNumOrMap rejects ambiguous MapRowNum(:x 1) encoding just like native
  let runtime_mjs_path = emit_path.join("$runtime.mjs");
  let mod_mjs_path = emit_path.join("demo.cr3290.mjs");
  let ambig_check_script = r#"
import { pathToFileURL } from "node:url";
const rt = await import(pathToFileURL(process.argv[1]).href);
await import(pathToFileURL(process.argv[2]).href);
const shape = JSON.stringify({
  root: 0,
  nodes: [
    { k: "union", name: "RowNumOrMap", members: [1, 3] },
    { k: "struct", id: "demo.cr3290/MapRowNum", name: "MapRowNum", fields: [["x", 2]] },
    { k: "number" },
    { k: "map", key: 4, value: 2 },
    { k: "tag" },
  ],
});
let threwAmbig = false;
try {
  rt.$encodeMapAs({ __struct: "demo.cr3290/MapRowNum", x: 1 }, shape);
} catch (err) {
  threwAmbig = String(err.message ?? err).includes("share one shape");
}
if (!threwAmbig) throw new Error("expected struct-first union ambiguity rejection");
if (rt.$formatCirruOneLiner(["add", 1, 2, true, null, undefined]) !== "add 1 2 true nil &unit") {
  throw new Error("expected $formatCirruOneLiner data conversion");
}
if (rt.$formatCirru(rt.$parseCirru("a b")) !== "\na b\n") {
  throw new Error("expected $formatCirru to accept list-root CirruQuote");
}
const wireRecShape = JSON.stringify({
  root: 0,
  nodes: [{ k: "struct", id: "demo.cr3290/WireRec", name: "WireRec", fields: [["id", 1]] }, { k: "number" }],
});
const recDecoded = rt.$tryDecodeMapAs(rt.$parseCirruEdnRaw("%{} :WireRec (:id 7)"), wireRecShape);
if (recDecoded.tag !== "ok" || recDecoded.fields[0].id !== 7) {
  throw new Error("expected raw %{} record EDN to decode cleanly");
}
const edA = rt.$enumDefinition(rt.$parseCirruEdnRaw("%:: 'A :x"));
const edB = rt.$enumDefinition(rt.$parseCirruEdnRaw("%:: 'B :x"));
if (rt.$eq(edA, edB) || rt.$compare(edA, edB) === 0 || rt.$hash(edA) === rt.$hash(edB)) {
  throw new Error("expected fallback enum descriptors %:: 'A and %:: 'B to remain distinct");
}
const unownedDef = rt.$structDefNew(Symbol.for(":Point"), [Symbol.for(":__def"), "Number"]);
const unownedInst = rt.$nativeStructConstruct(unownedDef, Symbol.for(":__def"), 42);
const unownedMerged = rt.$mapMerge(unownedInst, new Map([[Symbol.for(":__def"), 55]]));
if (unownedMerged.__def !== 55 || !rt.$eq(rt.$structDefinition(unownedInst), rt.$structDefinition(unownedMerged))) {
  throw new Error("expected $mapMerge to preserve attached struct definition and :__def user field");
}
const probeFn = (x) => x + 1;
const probeImp = rt.$implNew(Symbol.for(":Probe"), [Symbol.for(":name"), probeFn]);
if (probeImp.name !== "Probe" || rt.$implGet(probeImp, Symbol.for(":name")) !== probeFn || rt.$implNth(probeImp, 0) !== probeFn) {
  throw new Error("expected $implNew/:name method to remain separate from descriptor metadata");
}
// Round-2 CodeRabbit checks:
// 1. Struct with `:__kind "cirru-quote"` must NOT be misidentified as CirruQuote:
const fakeQuoteStruct = Object.freeze({ __struct: "demo.cr3290/FakeQuote", __kind: "cirru-quote", node: "hi" });
if (rt.$isCirruQuote(fakeQuoteStruct)) {
  throw new Error("struct with __kind='cirru-quote' must not satisfy $isCirruQuote");
}
if (!rt.$toStr(fakeQuoteStruct).includes("FakeQuote") || !rt.$formatCirruEdn(fakeQuoteStruct).includes(":__kind")) {
  throw new Error("struct with __kind='cirru-quote' must format as struct, not quote");
}
if (!rt.$isCalcitInternalObject(rt.$cirruQuote(["a"]))) {
  throw new Error("symbol-branded CirruQuote must be rejected as Calcit internal object in checked host casts");
}
// 2. Runtime-generated trait IDs must be disjoint from compiler-embedded trait IDs:
const embeddedTrait = Object.freeze({
  __kind: "trait-def",
  name: "demo.cr3290/Embedded",
  shortName: "Embedded",
  hasOwner: true,
  runtimeSource: 0,
  runtimeId: 1,
  methods: ["foo"],
  cmpKey: [1, 0, 1],
});
const dynTrait = rt.$traitNew(Symbol.for(":DynTrait"), [[Symbol.for(":bar"), rt.$sym("Fn")]]);
if (rt.$eq(embeddedTrait, dynTrait) || rt.$compare(embeddedTrait, dynTrait) === 0 || rt.$hash(embeddedTrait) === rt.$hash(dynTrait)) {
  throw new Error("runtime-allocated trait ID collided with compiler-embedded trait ID");
}
// 3. Union of `(Ref Unit)` and `String` preserves `Unit` (`undefined`) and roundtrips `(Ref Number)`:
const refUnitUnionShape = JSON.stringify({
  root: 0,
  nodes: [{ k: "union", name: "RefUnitOrStr", members: [1, 3] }, { k: "ref", inner: 2 }, { k: "unit" }, { k: "string" }],
});
const encRefUnit = rt.$encodeMapAs(new rt.$Ref(undefined), refUnitUnionShape);
if (!(encRefUnit instanceof rt.$Ref) || encRefUnit.value !== undefined) {
  throw new Error("expected (Ref Unit) union encoding to preserve undefined (&unit)");
}
const decRefUnit = rt.$decodeMapAs(encRefUnit, refUnitUnionShape);
if (!(decRefUnit instanceof rt.$Ref) || decRefUnit.value !== undefined) {
  throw new Error("expected (Ref Unit) union decoding to roundtrip undefined (&unit)");
}
const refNumUnionShape = JSON.stringify({
  root: 0,
  nodes: [{ k: "union", name: "RefNumOrStr", members: [1, 3] }, { k: "ref", inner: 2 }, { k: "number" }, { k: "string" }],
});
const encRefNum = rt.$encodeMapAs(new rt.$Ref(7), refNumUnionShape);
const decRefNum = rt.$decodeMapAs(encRefNum, refNumUnionShape);
if (decRefNum.value !== 7) {
  throw new Error("expected (Ref Number) union roundtrip to preserve 7");
}
// 4. Cirru quote leaves starting with `;` or `,` must be quoted in EDN output and roundtrip:
const semiCommaQuote = rt.$cirruQuote([";note", ",note", "plain"]);
const semiCommaEdn = rt.$formatCirruEdn(semiCommaQuote);
const reparsedQuote = rt.$parseCirruEdnRaw(semiCommaEdn);
if (
  !rt.$isCirruQuote(reparsedQuote)
  || !Array.isArray(reparsedQuote.node)
  || reparsedQuote.node[0] !== ";note"
  || reparsedQuote.node[1] !== ",note"
  || reparsedQuote.node[2] !== "plain"
) {
  throw new Error("expected ;note and ,note leaves to survive Cirru EDN roundtrip, got: " + JSON.stringify(reparsedQuote));
}
// 5. Round-4 checks:
// 5a. Host Proxy throwing on symbol `get` traps must not fail `$isCirruQuote` / `$isCalcitInternalObject`:
const symbolRejectingProxy = new Proxy({ ok: 1 }, {
  get(target, prop, receiver) {
    if (typeof prop === "symbol") {
      throw new TypeError("symbol property access forbidden");
    }
    return Reflect.get(target, prop, receiver);
  },
});
if (rt.$isCirruQuote(symbolRejectingProxy) || rt.$isCalcitInternalObject(symbolRejectingProxy)) {
  throw new Error("symbol-rejecting host proxy must not be flagged as CirruQuote or Calcit internal object");
}
// 5c. `JsonValue :object` decoded against `Row | Map<String, Number>` selects exact `Map` arm before fallback `Row`:
const rowOrMapShape = JSON.stringify({
  root: 0,
  nodes: [
    { k: "union", name: "RowOrMap", members: [1, 3] },
    { k: "struct", id: "demo.cr3290/Row", name: "Row", fields: [["id", 2]] },
    { k: "number" },
    { k: "map", key: 4, value: 2 },
    { k: "string" },
  ],
});
const jsonValObj = rt.$jsonParseValue('{"id":7}').fields[0];
const decodedRowOrMap = rt.$decodeMapAs(jsonValObj, rowOrMapShape);
if (!(decodedRowOrMap instanceof Map) || decodedRowOrMap.get("id") !== 7) {
  throw new Error("expected JsonValue :object to select exact Map arm before fallback Row arm");
}
// A nominal wire value matches its own arm before payload conversion in either order.
const wireNumber = rt.$jsonParseValue("7").fields[0];
for (const members of [[1, 2], [2, 1]]) {
  const wireOrNumberShape = JSON.stringify({
    root: 0,
    nodes: [
      { k: "union", name: "WireOrNumber", members },
      { k: "number" },
      { k: "enum", id: "calcit.core/JsonValue", name: "JsonValue", variants: [["number", [1]]] },
    ],
  });
  if (rt.$decodeMapAs(wireNumber, wireOrNumberShape) !== wireNumber) {
    throw new Error("decoding to a union with a matching nominal arm must preserve the wire value");
  }
}
// 5d. Both `JsonValue :null` and raw `null` decoded against `Option<Number> | String` retain `map_option` arm and decode to `Option :none`,
// while plain non-nil numbers are still not implicitly wrapped into Option inside a union:
const optOrStrShape = JSON.stringify({
  root: 0,
  nodes: [
    { k: "union", name: "OptOrStr", members: [1, 3] },
    { k: "map_option", inner: 2 },
    { k: "number" },
    { k: "string" },
  ],
});
const jsonValNull = rt.$jsonParseValue("null").fields[0];
const decodedOptOrStr = rt.$decodeMapAs(jsonValNull, optOrStrShape);
if (!decodedOptOrStr || decodedOptOrStr.__enum !== "calcit.core/Option" || decodedOptOrStr.tag !== "none") {
  throw new Error("expected JsonValue :null against Option<Number> | String to decode as Option :none");
}
const decodedRawNilOptOrStr = rt.$decodeMapAs(null, optOrStrShape);
if (!decodedRawNilOptOrStr || decodedRawNilOptOrStr.__enum !== "calcit.core/Option" || decodedRawNilOptOrStr.tag !== "none") {
  throw new Error("expected raw null against Option<Number> | String to decode as Option :none");
}
let plainNumberRejectedInUnion = false;
try {
  rt.$decodeMapAs(7, optOrStrShape);
} catch (_) {
  plainNumberRejectedInUnion = true;
}
if (!plainNumberRejectedInUnion) {
  throw new Error("expected plain Number against Option<Number> | String union to be rejected without implicit wrapping");
}
// 5e. JS closed-wire decoder rejects malformed wire payloads and duplicate decoded map keys / set values (parity with Native):
const dynShape = JSON.stringify({ root: 0, nodes: [{ k: "dynamic" }] });
const boolShape = JSON.stringify({ root: 0, nodes: [{ k: "bool" }] });
const malformedJsonNum = Object.freeze({ __enum: "calcit.core/JsonValue", tag: "number", fields: [false] });
let rejectedMalformedWire = false;
try {
  rt.$decodeMapAs(malformedJsonNum, boolShape);
} catch (err) {
  rejectedMalformedWire = String(err.message ?? err).includes("invalid calcit.core/JsonValue :number payload");
}
if (!rejectedMalformedWire) {
  throw new Error("expected malformed JsonValue :number with boolean payload to be rejected");
}
const dupWireMap = Object.freeze({
  __enum: "calcit.core/EdnValue",
  tag: "map",
  fields: [
    new Map([
      [Object.freeze({ __enum: "calcit.core/EdnValue", tag: "tag", fields: ["age"] }), Object.freeze({ __enum: "calcit.core/EdnValue", tag: "number", fields: [1] })],
      [Object.freeze({ __enum: "calcit.core/EdnValue", tag: "tag", fields: ["age"] }), Object.freeze({ __enum: "calcit.core/EdnValue", tag: "number", fields: [2] })],
    ]),
  ],
});
let rejectedDupWireMapDynamic = false;
try {
  rt.$decodeMapAs(dupWireMap, dynShape);
} catch (err) {
  rejectedDupWireMapDynamic = String(err.message ?? err).includes("duplicate decoded map key");
}
if (!rejectedDupWireMapDynamic) {
  throw new Error("expected duplicate decoded map key in Dynamic closed-wire unwrapping to be rejected");
}
let rejectedDupWireMapStruct = false;
try {
  rt.$decodeMapAs(dupWireMap, wireRecShape);
} catch (err) {
  rejectedDupWireMapStruct = String(err.message ?? err).includes("duplicate decoded map key");
}
if (!rejectedDupWireMapStruct) {
  throw new Error("expected duplicate decoded map key in Struct closed-wire unwrapping to be rejected");
}
const jsonObject = (entries) => ({ __enum: "calcit.core/JsonValue", tag: "object", fields: [new Map(entries)] });
const jsonNumber = (value) => ({ __enum: "calcit.core/JsonValue", tag: "number", fields: [value] });
const jsonFieldCollision = rt.$tryDecodeMapAs(jsonObject([
  [Symbol.for(":id"), jsonNumber(7)],
  [{ __enum: "calcit.core/EdnValue", tag: "tag", fields: ["id"] }, jsonNumber(8)],
]), wireRecShape);
if (jsonFieldCollision.tag !== "err" || !jsonFieldCollision.fields[0].includes("duplicate decoded map key")) {
  throw new Error("expected duplicate normalized JsonValue object keys to be rejected before Struct decoding");
}
if (rt.$decodeMapAs(jsonObject([["id", jsonNumber(7)]]), wireRecShape).id !== 7) {
  throw new Error("expected an ordinary JSON String field key to decode unchanged");
}

const listDynShape = JSON.stringify({ root: 0, nodes: [{ k: "list", inner: 1 }, { k: "dynamic" }] });
let nestedWire = jsonNumber(1);
for (let depth = 0; depth < 1024; depth++) {
  nestedWire = { __enum: "calcit.core/JsonValue", tag: "array", fields: [[nestedWire]] };
}
if (rt.$tryDecodeMapAs(nestedWire, listDynShape).tag !== "ok") {
  throw new Error("expected List<Dynamic> decoding at the 1024 depth limit to succeed");
}
nestedWire = { __enum: "calcit.core/JsonValue", tag: "array", fields: [[nestedWire]] };
for (const shape of [dynShape, listDynShape]) {
  const tooDeep = rt.$tryDecodeMapAs(nestedWire, shape);
  if (tooDeep.tag !== "err" || !tooDeep.fields[0].includes("decode nesting exceeds 1024")) {
    throw new Error("expected a shared nesting limit for Dynamic and List<Dynamic>");
  }
}

const recursiveShape = JSON.stringify({
  root: 0, nodes: [
    { k: "list", inner: 1 },
    { k: "struct", id: "demo.cr3290/Chain", name: "Chain", fields: [["value", 3], ["next", 2]] },
    { k: "map_option", inner: 1 },
    { k: "map_option", inner: 4 },
    { k: "nil" },
  ],
});
const absent = { __enum: "calcit.core/Option", tag: "none", fields: [] };
let chain = new Map([["value", null], ["next", absent]]);
for (let link = 1; link < 512; link++) {
  chain = new Map([["value", absent], ["next", chain]]);
}
const optionNilTooDeep = rt.$tryDecodeMapAs([chain], recursiveShape);
if (optionNilTooDeep.tag !== "err" || !optionNilTooDeep.fields[0].includes("decode nesting exceeds 1024")) {
  throw new Error(`expected Option Nil depth error, got ${optionNilTooDeep.tag}: ${optionNilTooDeep.fields[0]}`);
}

const dupWireSet = Object.freeze({
  __enum: "calcit.core/EdnValue",
  tag: "set",
  fields: [
    new Set([
      Object.freeze({ __enum: "calcit.core/EdnValue", tag: "tag", fields: ["a"] }),
      Object.freeze({ __enum: "calcit.core/EdnValue", tag: "tag", fields: ["a"] }),
    ]),
  ],
});
let rejectedDupWireSet = false;
try {
  rt.$decodeMapAs(dupWireSet, dynShape);
} catch (err) {
  rejectedDupWireSet = String(err.message ?? err).includes("duplicate decoded set value");
}
if (!rejectedDupWireSet) {
  throw new Error("expected duplicate decoded set value in Dynamic closed-wire unwrapping to be rejected");
}

// 6. Non-throwing $tryDecodeMapAs / union backtracking (zero caught JS exceptions under Debugger pause-on-caught)
//    + O(1) Dynamic collection identity fast paths:
const inspector = await import("node:inspector");
const session = new inspector.Session();
session.connect();
let caughtThrows = 0;
session.on("Debugger.paused", () => {
  caughtThrows++;
  session.post("Debugger.resume");
});
session.post("Debugger.enable");
session.post("Debugger.setPauseOnExceptions", { state: "all" });

const symShape = '{"root":0,"nodes":[{"k":"symbol"}]}';
const symMiss = rt.$tryDecodeMapAs("str", symShape);
if (symMiss.tag !== "err" || symMiss.fields[0] !== "decode-map-as failed at $: expected symbol, got string") {
  throw new Error("unexpected symbol mismatch result: " + JSON.stringify(symMiss));
}
const multiUnionShape = JSON.stringify({
  root: 0,
  nodes: [
    { k: "union", name: "NumOrRecOrSym", members: [1, 2, 3] },
    { k: "number" },
    { k: "struct", id: "demo.cr3290/WireRec", name: "WireRec", fields: [["id", 1]] },
    { k: "symbol" },
  ],
});
const unionBacktrackHit = rt.$tryDecodeMapAs(new Map([[Symbol.for(":id"), 9]]), multiUnionShape);
if (unionBacktrackHit.tag !== "ok" || unionBacktrackHit.fields[0].id !== 9) {
  throw new Error("expected union backtracking hit without throwing");
}
const unionBacktrackMiss = rt.$tryDecodeMapAs(new Map([[Symbol.for(":id"), "bad"]]), multiUnionShape);
if (unionBacktrackMiss.tag !== "err" || !unionBacktrackMiss.fields[0].includes("expected number, got string")) {
  throw new Error("unexpected union backtracking miss: " + JSON.stringify(unionBacktrackMiss));
}
session.post("Debugger.setPauseOnExceptions", { state: "none" });
session.post("Debugger.disable");
session.disconnect();
if (caughtThrows !== 0) {
  throw new Error(`expected zero caught exceptions in $tryDecodeMapAs & union backtracking, saw ${caughtThrows}`);
}

const mapDynShape = JSON.stringify({ root: 0, nodes: [{ k: "map", key: 1, value: 1 }, { k: "dynamic" }] });
const setDynShape = JSON.stringify({ root: 0, nodes: [{ k: "set", inner: 1 }, { k: "dynamic" }] });
const plainList = [1, "two", Symbol.for(":three"), new Map([[Symbol.for(":a"), 4]])];
const plainMap = new Map([[Symbol.for(":a"), 1], ["b", [2, 3]]]);
const plainSet = new Set([1, "two", Symbol.for(":three")]);
if (rt.$tryDecodeMapAs(plainList, listDynShape).fields[0] !== plainList) {
  throw new Error("expected List<Dynamic> fast path to return original Array reference");
}
if (rt.$tryDecodeMapAs(plainMap, mapDynShape).fields[0] !== plainMap) {
  throw new Error("expected Map<Dynamic, Dynamic> fast path to return original Map reference");
}
if (rt.$tryDecodeMapAs(plainSet, setDynShape).fields[0] !== plainSet) {
  throw new Error("expected Set<Dynamic> fast path to return original Set reference");
}
const listWithWire = [1, jsonNumber(42)];
const decodedListWithWire = rt.$tryDecodeMapAs(listWithWire, listDynShape);
if (decodedListWithWire.tag !== "ok" || decodedListWithWire.fields[0][1] !== 42) {
  throw new Error("expected List<Dynamic> containing closed-wire JsonValue to unwrap wire element");
}
const mapWithWire = new Map([[Symbol.for(":k"), jsonNumber(99)]]);
const decodedMapWithWire = rt.$tryDecodeMapAs(mapWithWire, mapDynShape);
if (decodedMapWithWire.tag !== "ok" || decodedMapWithWire.fields[0].get(Symbol.for(":k")) !== 99) {
  throw new Error("expected Map<Dynamic, Dynamic> containing closed-wire JsonValue to unwrap wire value");
}
"#;
  let ambig_out = Command::new("node")
    .args(["--stack-size=4096", "--input-type=module", "-e", ambig_check_script, "--"])
    .arg(&runtime_mjs_path)
    .arg(&mod_mjs_path)
    .output()
    .expect("run node ambiguity check");
  assert!(
    ambig_out.status.success(),
    "ambiguity check failed:\n{}\n{}",
    String::from_utf8_lossy(&ambig_out.stdout),
    String::from_utf8_lossy(&ambig_out.stderr)
  );
}

#[test]
fn typed_ir_js_executes_try_struct_to_map() {
  let root = tempfile::tempdir().expect("create temp workspace");
  let snapshot_path = root.path().join("try-struct-to-map.cirru");
  let emit_path = root.path().join("js-out");

  let snapshot = r#"{} (:package |try-struct-js-e2e)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.wire/main!) (:mode :js) (:reload-fn 'demo.wire/main!) (:target :node)
      :feature-policy $ {} (:io :error) (:dynamic :error)
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'demo.wire $ %{} 'FileEntry
      :defs $ {}
        'Point $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Point (:x Number) (:y Number)
          :examples $ []
          :schema nil
        'WirePoint $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct WirePoint (:x Number) (:y Number)
          :examples $ []
          :schema nil
        'apply-extractor $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn apply-extractor (f v)
            match (f v)
              (:some m) (try-decode-map-as m Point)
              (:none) (Result :err |not-struct)
          :examples $ []
          :schema $ quote $ Fn (Fn Dynamic (-> (Option (Map Tag Dynamic)))) Dynamic (-> (Result Point String)) (:open :decode)
        'decode-via-ref $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn decode-via-ref (raw)
            apply-extractor try-struct->map raw
          :examples $ []
          :schema $ quote $ Fn Dynamic (-> (Result Point String)) (:open :decode)
        'decode-wire-point $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn decode-wire-point (raw)
            match (try-struct->map raw)
              (:some m) (try-decode-map-as m Point)
              (:none) (Result :err |not-struct)
          :examples $ []
          :schema $ quote $ Fn Dynamic (-> (Result Point String)) (:open :decode)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            do
              assert= (Result :ok (Point :x 1 :y 2)) (decode-via-ref (Point :x 1 :y 2))
              assert= (Result :ok (Point :x 3 :y 4)) (decode-wire-point (WirePoint :x 3 :y 4))
              assert= (Result :err |not-struct) (decode-wire-point ({} (:x 1) (:y 2)))
              assert= (Result :err |not-struct) (decode-wire-point 42)
              assert= (Result :err |not-struct) (decode-wire-point (Option :some 1))
              println |TRY_STRUCT_TO_MAP_JS_OK
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.wire
"#;

  fs::write(&snapshot_path, snapshot).expect("write try-struct->map js snapshot");

  let dep_out = Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("HOME", root.path())
    .env("NO_COLOR", "1")
    .args(["--tips-level", "none"])
    .arg(&snapshot_path)
    .args(["analyze", "weak-types", "--only", "deprecated-call", "--format", "json"])
    .output()
    .expect("run analyze weak-types");
  assert!(
    dep_out.status.success(),
    "analyze weak-types failed:\n{}\n{}",
    String::from_utf8_lossy(&dep_out.stdout),
    String::from_utf8_lossy(&dep_out.stderr)
  );
  let dep_json: serde_json::Value = serde_json::from_slice(&dep_out.stdout).expect("parse weak-types json");
  assert_eq!(dep_json["data"]["summary"]["calls"], 0, "expected 0 deprecated calls: {dep_json}");

  let js_compile = run_calcit_js_typed_ir(root.path(), &snapshot_path, &emit_path);
  assert!(
    js_compile.status.success(),
    "js compile failed:\n{}\n{}",
    String::from_utf8_lossy(&js_compile.stdout),
    String::from_utf8_lossy(&js_compile.stderr)
  );

  let node_out = Command::new("node")
    .arg(emit_path.join("index.mjs"))
    .output()
    .expect("run node index.mjs");
  assert!(
    node_out.status.success(),
    "node index.mjs failed:\n{}\n{}",
    String::from_utf8_lossy(&node_out.stdout),
    String::from_utf8_lossy(&node_out.stderr)
  );
  assert!(
    String::from_utf8_lossy(&node_out.stdout).contains("TRY_STRUCT_TO_MAP_JS_OK"),
    "expected TRY_STRUCT_TO_MAP_JS_OK in stdout, got:\n{}",
    String::from_utf8_lossy(&node_out.stdout)
  );
}

#[test]
fn typed_ir_js_reports_diagnostic_coordinates_and_multiple_errors_in_single_pass() {
  let root = tempfile::tempdir().expect("create temp workspace");
  let snapshot_path = root.path().join("multi-diag.cirru");
  let emit_path = root.path().join("js-out");

  let snapshot = r#"{} (:package |diag-coords-e2e)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.diag/main!) (:mode :js) (:reload-fn 'demo.diag/main!) (:target :node)
      :feature-policy $ {} (:io :error) (:js-ffi :error)
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'demo.diag $ %{} 'FileEntry
      :defs $ {}
        'second-dyn $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn second-dyn (flag)
            let
                items $ &{} (if flag :a :c) (ref 1) :b |two
              if (<= (&map:count items) 2) &unit &unit
          :examples $ []
          :schema $ quote $ Fn Bool (-> Unit) (:features :io)
        'multi-dyn $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn multi-dyn (flag text)
            let
                chosen $ if flag (js/JSON.stringify text) |fallback
                mixed $ &{} (if flag :a :b) (ref 1) :c :two
              if (<= (&map:count mixed) 2) &unit &unit
          :examples $ []
          :schema $ quote $ Fn Bool String (-> Unit) (:features :io :js-ffi)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            do
              multi-dyn true |hello
              second-dyn true
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io :js-ffi)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.diag
"#;
  fs::write(&snapshot_path, snapshot).expect("write multi-diag snapshot");

  // Baseline native check passes (reproducing #3309 where --check-only passes while JS target audit rejects).
  let native_check = Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("HOME", root.path())
    .env("NO_COLOR", "1")
    .args(["--tips-level", "none"])
    .arg(&snapshot_path)
    .args(["--check-only", "--all-defs"])
    .output()
    .expect("run native check-only");
  assert!(
    native_check.status.success(),
    "native check-only unexpectedly failed:\n{}\n{}",
    String::from_utf8_lossy(&native_check.stdout),
    String::from_utf8_lossy(&native_check.stderr)
  );

  for js_args in [&["js", "--check-only"][..], &["js", "--emit-path", emit_path.to_str().unwrap()][..]] {
    let out = Command::new(env!("CARGO_BIN_EXE_calcit"))
      .env("HOME", root.path())
      .env("NO_COLOR", "1")
      .args(["--tips-level", "none"])
      .arg(&snapshot_path)
      .args(js_args)
      .output()
      .expect("run calcit js command");
    assert!(!out.status.success(), "expected JS check/emit failure");
    let combined = format!("{}\n{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(
      combined.contains("6 error(s)"),
      "expected all 6 independent audit + CoreLint errors in a single pass ({js_args:?}), got:\n{combined}"
    );
    assert!(
      combined.contains("demo.diag/multi-dyn @3.1.0.1 [type-mismatch]"),
      "expected CoreLint TypeMismatch with @3.1.0.1 coord in the same pass, got:\n{combined}"
    );
    assert!(
      combined.contains("demo.diag/multi-dyn @") && combined.contains("if (then:"),
      "expected @coord + `if (then:` label for multi-dyn, got:\n{combined}"
    );
    assert!(
      combined.contains("map (2 entries, values:") && combined.contains("-> map<:tag,dynamic>"),
      "expected specific map value summary, got:\n{combined}"
    );
    assert!(
      combined.contains("demo.diag/second-dyn @"),
      "expected @coord for second-dyn in the same run, got:\n{combined}"
    );
    assert!(
      !combined.contains("[expr `dynamic`]"),
      "must not emit bare [expr `dynamic`] fallback, got:\n{combined}"
    );
  }

  let analyze_out = Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("HOME", root.path())
    .env("NO_COLOR", "1")
    .args(["--tips-level", "none"])
    .arg(&snapshot_path)
    .args(["analyze", "typed-ir", "--format", "json"])
    .output()
    .expect("run analyze typed-ir json");
  assert!(
    analyze_out.status.success(),
    "analyze typed-ir json failed:\n{}\n{}",
    String::from_utf8_lossy(&analyze_out.stdout),
    String::from_utf8_lossy(&analyze_out.stderr)
  );
  let doc: serde_json::Value = serde_json::from_slice(&analyze_out.stdout).expect("parse analyze typed-ir json");
  let js_dyn = doc["data"]["js_target"]["dynamic_expressions"]
    .as_array()
    .expect("js_target.dynamic_expressions array");
  assert!(
    js_dyn.iter().any(|v| v
      .as_str()
      .is_some_and(|s| s.contains("demo.diag/multi-dyn @") && s.contains("if (then:"))),
    "expected @coord in js_target.dynamic_expressions: {js_dyn:?}"
  );
  assert!(
    js_dyn.iter().any(|v| v
      .as_str()
      .is_some_and(|s| s.contains("demo.diag/second-dyn @") && s.contains("map (2 entries"))),
    "expected second-dyn @coord in js_target.dynamic_expressions: {js_dyn:?}"
  );
  let core_lint_errors = doc["data"]["core_lint"]["errors"].as_array().expect("core_lint.errors array");
  assert!(
    core_lint_errors.iter().any(|e| {
      e["owner"] == "demo.diag/multi-dyn"
        && e["kind"] == "dynamic-leakage"
        && e["location"]["ns"] == "demo.diag"
        && e["location"]["def"] == "multi-dyn"
        && e["location"]["coord"].as_array().is_some_and(|c| !c.is_empty())
    }),
    "expected structured location on core_lint.errors: {core_lint_errors:?}"
  );
}

fn js_cast_fn_snapshot(main_body: &str) -> String {
  format!(
    r#"{{}} (:package |js-cast-fn)
  :entries $ {{}} $ :default
    {{}} (:description |) (:init-fn 'demo.main/main!) (:mode :js) (:reload-fn 'demo.main/main!) (:target :node)
      :feature-policy $ {{}}
      :modules $ []
      :type-slots $ {{}}
  :files $ {{}}
    'demo.main $ %{{}} 'FileEntry
      :defs $ {{}}
        'main! $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
{main_body}
          :examples $ []
          :schema $ quote $ Fn (-> Number) (:features :js-ffi)
      :ns $ %{{}} 'NsEntry (:doc |)
        :code $ quote $ ns demo.main
          :require
            |hudpkg :default raw-fn!
            |numpkg :default raw-num!
"#
  )
}

fn stage_js_cast_packages(root: &Path) {
  for (name, source) in [
    ("hudpkg", "export default function hud(text, n) { return text.length + n; }\n"),
    ("numpkg", "export default 42;\n"),
  ] {
    let dir = root.join("node_modules").join(name);
    fs::create_dir_all(&dir).expect("create package dir");
    fs::write(
      dir.join("package.json"),
      format!("{{\"name\":\"{name}\",\"type\":\"module\",\"main\":\"index.js\"}}"),
    )
    .expect("write package.json");
    fs::write(dir.join("index.js"), source).expect("write package index");
  }
}

#[test]
fn typed_ir_js_cli_js_cast_closed_fn_narrows_npm_default_export() {
  let root = tempfile::tempdir().expect("create temp workspace");
  stage_js_cast_packages(root.path());
  let snapshot_path = root.path().join("calcit.cirru");
  let emit_path = root.path().join("js-out");
  let body = "            let\n                f $ js-cast raw-fn! (Fn String Number (-> Number))\n                maybe $ try-js-cast raw-num! (Fn String Number (-> Number))\n                miss $ match maybe\n                  (:some _g) 0\n                  (:none) 100\n              + (f |abc 4) miss";
  fs::write(&snapshot_path, js_cast_fn_snapshot(body)).expect("write snapshot");

  let output = run_calcit_js_typed_ir(root.path(), &snapshot_path, &emit_path);
  assert!(
    output.status.success(),
    "calcit js failed:\nstdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&output.stdout),
    String::from_utf8_lossy(&output.stderr)
  );
  let node_out = Command::new("node").arg(emit_path.join("main.mjs")).output().expect("run node");
  assert!(
    node_out.status.success(),
    "node failed:\nstdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&node_out.stdout),
    String::from_utf8_lossy(&node_out.stderr)
  );
  assert_eq!(String::from_utf8_lossy(&node_out.stdout).trim(), "107");
}

#[test]
fn typed_ir_js_cli_js_cast_throws_on_non_function_and_uncast_call_is_rejected() {
  let root = tempfile::tempdir().expect("create temp workspace");
  stage_js_cast_packages(root.path());
  let snapshot_path = root.path().join("calcit.cirru");
  let emit_path = root.path().join("js-out");

  // `js-cast` on a non-function default export must throw at runtime.
  let throwing = "            let\n                f $ js-cast raw-num! (Fn String Number (-> Number))\n              f |abc 4";
  fs::write(&snapshot_path, js_cast_fn_snapshot(throwing)).expect("write snapshot");
  let output = run_calcit_js_typed_ir(root.path(), &snapshot_path, &emit_path);
  assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
  let node_out = Command::new("node").arg(emit_path.join("main.mjs")).output().expect("run node");
  assert!(!node_out.status.success(), "js-cast on a non-function must fail at runtime");
  assert!(String::from_utf8_lossy(&node_out.stderr).contains("expected a JavaScript function"));

  // Non-ABI signatures (here a Calcit `List` parameter) are rejected at the cast.
  let bad_abi = "            let\n                f $ js-cast raw-fn! (Fn (List Number) Number (-> Number))\n              , 0";
  fs::write(&snapshot_path, js_cast_fn_snapshot(bad_abi)).expect("write snapshot");
  let bad = run_calcit_js_typed_ir(root.path(), &snapshot_path, &root.path().join("js-out-abi"));
  let bad_text = format!("{}{}", String::from_utf8_lossy(&bad.stdout), String::from_utf8_lossy(&bad.stderr));
  assert!(!bad.status.success(), "non-ABI Fn target must be rejected: {bad_text}");
  assert!(bad_text.contains("E_JS_FFI_CONTRACT"), "expected E_JS_FFI_CONTRACT: {bad_text}");

  // An uncast call on the imported default must be rejected with an actionable hint.
  let uncast = "            let\n                r $ raw-fn! |abc 4\n              , 0";
  fs::write(&snapshot_path, js_cast_fn_snapshot(uncast)).expect("write snapshot");
  let rejected = run_calcit_js_typed_ir(root.path(), &snapshot_path, &root.path().join("js-out-2"));
  let text = format!(
    "{}{}",
    String::from_utf8_lossy(&rejected.stdout),
    String::from_utf8_lossy(&rejected.stderr)
  );
  assert!(!rejected.status.success(), "uncast host call must be rejected: {text}");
  assert!(text.contains("js-cast"), "diagnostic must point at js-cast: {text}");
}

fn with_extra_js_cast_defs(snapshot: String, extra: &str) -> String {
  snapshot.replace("        'main! $", &format!("{extra}        'main! $"))
}

#[test]
fn typed_ir_js_cli_js_cast_unit_alias_return_keeps_unit_wrapper() {
  let root = tempfile::tempdir().expect("create temp workspace");
  stage_js_cast_packages(root.path());
  let snapshot_path = root.path().join("calcit.cirru");
  let emit_path = root.path().join("js-out");
  let extra = "        'Void $ %{} 'CodeEntry (:doc |)\n          :code $ quote $ deftype Void Unit\n          :examples $ []\n";
  let body = "            let\n                f $ js-cast raw-fn! (Fn String Number (-> Void))\n                _r $ f |abc 4\n              , 7";
  fs::write(&snapshot_path, with_extra_js_cast_defs(js_cast_fn_snapshot(body), extra)).expect("write snapshot");
  let output = run_calcit_js_typed_ir(root.path(), &snapshot_path, &emit_path);
  assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
  let emitted = fs::read_to_string(emit_path.join("demo.main.mjs")).expect("read emitted module");
  assert!(
    emitted.contains(", true, false, \"demo.main/main!\")") && emitted.contains("$jsCastFn("),
    "a `Unit` alias return must select the Unit-normalizing wrapper with callsite attribution:\n{emitted}"
  );
}

#[test]
fn typed_ir_js_cli_js_cast_rejects_self_referencing_fn_alias_without_crashing() {
  let root = tempfile::tempdir().expect("create temp workspace");
  stage_js_cast_packages(root.path());
  let snapshot_path = root.path().join("calcit.cirru");
  let extra =
    "        'Loop $ %{} 'CodeEntry (:doc |)\n          :code $ quote $ deftype Loop $ Fn (-> Loop)\n          :examples $ []\n";
  let body = "            let\n                f $ js-cast raw-fn! (Fn (-> Loop))\n              , 0";
  fs::write(&snapshot_path, with_extra_js_cast_defs(js_cast_fn_snapshot(body), extra)).expect("write snapshot");
  let output = run_calcit_js_typed_ir(root.path(), &snapshot_path, &root.path().join("js-out"));
  let text = format!(
    "{}{}",
    String::from_utf8_lossy(&output.stdout),
    String::from_utf8_lossy(&output.stderr)
  );
  assert!(
    output.status.code().is_some(),
    "validator must terminate instead of aborting: {text}"
  );
  assert!(!output.status.success(), "self-referencing alias must be rejected: {text}");
  assert!(text.contains("E_JS_FFI_CONTRACT"), "expected E_JS_FFI_CONTRACT: {text}");
  assert!(
    text.contains("nests deeper"),
    "expected the depth-limit diagnostic, not a plain TypeRef rejection: {text}"
  );
}

#[test]
fn typed_ir_js_cli_hint_fn_expands_deftype_fn_aliases_and_rejects_non_fn_aliases() {
  let root = tempfile::tempdir().expect("create temp workspace");
  let snapshot_path = root.path().join("calcit.cirru");
  let emit_path = root.path().join("js-out");

  let snapshot = r#"{} (:package |hint-fn-alias-demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.main/main!) (:mode :js) (:reload-fn 'demo.main/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'demo.schema $ %{} 'FileEntry
      :defs $ {}
        'EventHandler $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftype EventHandler $ Fn String (-> Number)
          :examples $ []
          :schema nil
        'ReferredHandler $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftype ReferredHandler $ Fn Number (-> Number)
          :examples $ []
          :schema nil
        'Mapper $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftype Mapper (:generics T) $ Fn T (-> T)
          :examples $ []
          :schema nil
        'NonFnAlias $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftype NonFnAlias Number
          :examples $ []
          :schema nil
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.schema
    'demo.main $ %{} 'FileEntry
      :defs $ {}
        'LocalHandler $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftype LocalHandler $ Fn Number (-> Number)
          :examples $ []
          :schema nil
        'run-local $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn run-local (n)
            fn-type LocalHandler
            &+ n 1
          :examples $ []
          :schema nil
        'run-qualified $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn run-qualified (s)
            fn-type demo.schema/EventHandler
            count s
          :examples $ []
          :schema nil
        'run-as-alias $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn run-as-alias (s)
            fn-type schema/EventHandler
            &+ (count s) 10
          :examples $ []
          :schema nil
        'run-referred $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn run-referred (n)
            fn-type ReferredHandler
            &* n 2
          :examples $ []
          :schema nil
        'run-parameterized $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn run-parameterized (n)
            fn-type $ schema/Mapper Number
            &+ n 5
          :examples $ []
          :schema nil
        'run-lambda $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn run-lambda ()
            let
                f $ fn (s)
                  fn-type demo.schema/EventHandler
                  count s
              f |hello
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            &+ (run-local 1)
              &+ (run-qualified |ab)
                &+ (run-as-alias |abc)
                  &+ (run-referred 4)
                    &+ (run-parameterized 3) (run-lambda)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.main
          :require
            demo.schema :as schema
            demo.schema :refer $ ReferredHandler
"#;

  fs::write(&snapshot_path, snapshot).expect("write snapshot");
  let output = run_calcit_js_typed_ir(root.path(), &snapshot_path, &emit_path);
  assert!(
    output.status.success(),
    "typed JS generation with deftype fn aliases failed:\nstdout: {}\nstderr: {}",
    String::from_utf8_lossy(&output.stdout),
    String::from_utf8_lossy(&output.stderr)
  );

  let node = Command::new("node")
    .args([
      "--input-type=module",
      "-e",
      r#"
import assert from 'node:assert/strict';
import { main_$x_ } from './demo.main.mjs';
// (1+1) + 2 + (3+10) + (4*2) + (3+5) + 5 = 2 + 2 + 13 + 8 + 8 + 5 = 38
assert.equal(main_$x_(), 38);
"#,
    ])
    .current_dir(&emit_path)
    .output()
    .expect("run generated JavaScript");
  assert!(
    node.status.success(),
    "generated JS failed:\n{}",
    String::from_utf8_lossy(&node.stderr)
  );

  // Non-function deftype alias inside a lambda must still fail with E_SYNTAX.
  let invalid = snapshot.replacen("fn-type demo.schema/EventHandler", "fn-type demo.schema/NonFnAlias", 2);
  let invalid = invalid.replacen("fn-type demo.schema/NonFnAlias", "fn-type demo.schema/EventHandler", 1);
  assert_ne!(invalid, snapshot);
  fs::write(&snapshot_path, invalid).expect("write invalid snapshot");
  let invalid_output = run_calcit_js_typed_ir(root.path(), &snapshot_path, &root.path().join("js-out-invalid"));
  let text = format!(
    "{}{}",
    String::from_utf8_lossy(&invalid_output.stdout),
    String::from_utf8_lossy(&invalid_output.stderr)
  );
  assert!(!invalid_output.status.success(), "non-fn deftype alias in fn-type must fail");
  assert!(
    text.contains("E_SYNTAX"),
    "expected E_SYNTAX for non-fn deftype alias, got:\n{text}"
  );
}

#[test]
fn typed_ir_js_cli_unifies_match_and_if_arms_for_option_result_list_struct_of_union() {
  let root = tempfile::tempdir().expect("create temp workspace");
  let snapshot_path = root.path().join("calcit.cirru");
  let emit_path = root.path().join("js-out");

  let snapshot = r#"{} (:package |option-union-match-demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.main/main!) (:mode :js) (:reload-fn 'demo.main/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'demo.main $ %{} 'FileEntry
      :defs $ {}
        'CoordKey $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defunion CoordKey Tag String Number
          :examples $ []
          :schema $ quote UnionDef
        'RawCoord $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum RawCoord (:tag String) (:str String) (:num Number) (:none)
          :examples $ []
          :schema $ quote EnumDef
        'Box $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Box (:generics T) (:value T)
          :examples $ []
          :schema $ quote StructDef
        'parse-option $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn parse-option (raw)
            match raw
              (:tag t) (Some (to-tag t))
              (:str s) (Some s)
              (:num n) (Some n)
              (:none) None
          :examples $ []
          :schema $ quote $ Fn RawCoord (-> (Option CoordKey))
        'pick-option-if $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn pick-option-if (flag)
            if flag (Some :k) (Some |v)
          :examples $ []
          :schema $ quote $ Fn Bool (-> (Option CoordKey))
        'parse-result $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn parse-result (raw)
            match raw
              (:tag t) (Result :ok (to-tag t))
              (:str s) (Result :ok s)
              (:num n) (Result :ok n)
              (:none) (Result :err |missing)
          :examples $ []
          :schema $ quote $ Fn RawCoord (-> (Result CoordKey String))
        'parse-list $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn parse-list (raw)
            match raw
              (:tag t) ([] (to-tag t))
              (:str s) ([] s)
              (:num n) ([] n)
              (:none) ([] :empty)
          :examples $ []
          :schema $ quote $ Fn RawCoord (-> (List CoordKey))
        'parse-box $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn parse-box (raw)
            match raw
              (:tag t) (Box :value (to-tag t))
              (:str s) (Box :value s)
              (:num n) (Box :value n)
              (:none) (Box :value :empty)
          :examples $ []
          :schema $ quote $ Fn RawCoord (-> (Box CoordKey))
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                a $ parse-option (RawCoord :tag |row)
                b $ parse-option (RawCoord :str |col)
                c $ parse-option (RawCoord :num 7)
                d $ parse-option (RawCoord :none)
                e $ pick-option-if true
                e2 $ pick-option-if false
                f $ parse-result (RawCoord :num 9)
                f2 $ parse-result (RawCoord :none)
                g $ parse-list (RawCoord :str |x)
                h $ parse-box (RawCoord :tag |y)
              assert= (Some :row) a
              assert= (Some |col) b
              assert= (Some 7) c
              assert= None d
              assert= (Some :k) e
              assert= (Some |v) e2
              assert= (Result :ok 9) f
              assert= (Result :err |missing) f2
              assert= ([] |x) g
              assert= (Box :value :y) h
              , 42
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.main
"#;

  fs::write(&snapshot_path, snapshot).expect("write snapshot");
  let output = run_calcit_js_typed_ir(root.path(), &snapshot_path, &emit_path);
  assert!(
    output.status.success(),
    "typed JS generation for Option/Result/List/Box<Union> match failed:\nstdout: {}\nstderr: {}",
    String::from_utf8_lossy(&output.stdout),
    String::from_utf8_lossy(&output.stderr)
  );

  let node = Command::new("node")
    .args([
      "--input-type=module",
      "-e",
      r#"
import assert from 'node:assert/strict';
import { main_$x_ } from './demo.main.mjs';
assert.equal(main_$x_(), 42);
"#,
    ])
    .current_dir(&emit_path)
    .output()
    .expect("run generated JavaScript");
  assert!(
    node.status.success(),
    "generated JS failed:\n{}",
    String::from_utf8_lossy(&node.stderr)
  );

  // Returning a Bool (not in CoordKey) wrapped in Some must still be rejected.
  let invalid = snapshot.replace("(:none) None", "(:none) (Some true)");
  assert_ne!(invalid, snapshot);
  fs::write(&snapshot_path, invalid).expect("write invalid snapshot");
  let invalid_output = run_calcit_js_typed_ir(root.path(), &snapshot_path, &root.path().join("js-out-invalid"));
  assert!(
    !invalid_output.status.success(),
    "Option<Bool> arm must be rejected when expecting Option<CoordKey>"
  );
}

#[test]
fn typed_ir_js_cli_preserves_recursive_edn_value_payloads_when_used_in_defunion() {
  let root = tempfile::tempdir().expect("create temp workspace");
  let snapshot_path = root.path().join("calcit.cirru");
  let emit_path = root.path().join("js-out");

  let snapshot = r#"{} (:package |recursive-edn-union)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'app.main/main!) (:mode :js) (:reload-fn 'app.main/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'app.main $ %{} 'FileEntry
      :defs $ {}
        'Schedule $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Schedule (:name String)
          :examples $ []
          :schema nil
        'ScheduleInput $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defunion ScheduleInput Schedule EdnValue
          :examples $ []
          :schema $ quote UnionDef
        'count-map $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn count-map (m)
            fn-type $ Fn (Map EdnValue EdnValue) (-> Number)
            count m
          :examples $ []
          :schema $ quote $ Fn (Map EdnValue EdnValue) (-> Number)
        'use-union $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn use-union (x)
            fn-type $ Fn ScheduleInput (-> Number)
            match x
              (Schedule s) (count (:name s))
              (EdnValue e)
                match e
                  (:map m) (count-map m)
                  (:list xs) (count xs)
                  (:set s) (count s)
                  _ 0
          :examples $ []
          :schema $ quote $ Fn ScheduleInput (-> Number)
        'z-inspect-edn $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn z-inspect-edn (v)
            fn-type $ Fn EdnValue (-> Number)
            match v
              (:map m) (count-map m)
              (:list xs)
                match (first xs)
                  (:some x)
                    match x
                      (:number n) n
                      _ 0
                  (:none) 0
              (:set s) (count s)
              _ 0
          :examples $ []
          :schema $ quote $ Fn EdnValue (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            fn-type $ Fn (-> Number)
            let
                r1 $ use-union (Schedule :name |demo)
                r2 $ match (edn:parse "|{} (:a 1)")
                  (:ok v) (+ (use-union v) (z-inspect-edn v))
                  (:err _) 0
                r3 $ use-union (EdnValue :list ([] (EdnValue :number 7)))
                r4 $ use-union (EdnValue :set (#{} (EdnValue :tag |k)))
              + r1 (+ r2 (+ r3 r4))
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.main
"#;

  fs::write(&snapshot_path, snapshot).expect("write snapshot");
  let output = run_calcit_js_typed_ir(root.path(), &snapshot_path, &emit_path);
  assert!(
    output.status.success(),
    "typed JS generation for recursive EdnValue inside defunion failed:\nstdout: {}\nstderr: {}",
    String::from_utf8_lossy(&output.stdout),
    String::from_utf8_lossy(&output.stderr)
  );

  let node = Command::new("node")
    .args([
      "--input-type=module",
      "-e",
      r#"
import assert from 'node:assert/strict';
import { main_$x_ } from './app.main.mjs';
assert.equal(main_$x_(), 8);
"#,
    ])
    .current_dir(&emit_path)
    .output()
    .expect("run generated JavaScript");
  assert!(
    node.status.success(),
    "generated JS failed:\n{}",
    String::from_utf8_lossy(&node.stderr)
  );

  // Passing an EdnValue map payload to a function expecting (Map String Number) must still be rejected.
  let invalid = snapshot.replace("Fn (Map EdnValue EdnValue) (-> Number)", "Fn (Map String Number) (-> Number)");
  assert_ne!(invalid, snapshot);
  fs::write(&snapshot_path, invalid).expect("write invalid snapshot");
  let invalid_output = run_calcit_js_typed_ir(root.path(), &snapshot_path, &root.path().join("js-out-invalid"));
  assert!(
    !invalid_output.status.success(),
    "mismatched EdnValue map payload type must still be rejected"
  );
}

#[test]
fn typed_ir_js_cli_propagates_expected_map_value_type_into_struct_and_enum_constructors() {
  let root = tempfile::tempdir().expect("create temp workspace");
  let snapshot_path = root.path().join("calcit.cirru");
  let emit_path = root.path().join("js-out");

  let snapshot = r#"{} (:package |map-literal-expected-union)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'app.main/main!) (:mode :js) (:reload-fn 'app.main/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'app.main $ %{} 'FileEntry
      :defs $ {}
        'StateData $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defunion StateData String (List String)
          :examples $ []
          :schema $ quote UnionDef
        'Store $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Store
            :data (Map Tag (Option StateData))
            :items (List (Option StateData))
            :uniq (Set (Option StateData))
          :examples $ []
          :schema nil
        'Wrapper $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum Wrapper (:wrap (Map Tag (Option StateData)))
          :examples $ []
          :schema nil
        'make-store $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn make-store ()
            fn-type $ Fn (-> Store)
            Store :data
              {}
                :k1 (Some |hello)
                :k2 (Some ([]))
                :k3 (Some ([] |a |b))
                :k4 None
              , :items ([] (Some |x) (Some ([])) None) :uniq (#{} (Some |u) (Some ([] |v)))
          :examples $ []
          :schema $ quote $ Fn (-> Store)
        'update-store $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn update-store (s)
            fn-type $ Fn Store (-> Store)
            &struct:assoc s :data
              {}
                :k1 (Some ([] |updated))
                :k2 (Some |)
          :examples $ []
          :schema $ quote $ Fn Store (-> Store)
        'make-wrapper $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn make-wrapper ()
            fn-type $ Fn (-> Wrapper)
            Wrapper :wrap
              {}
                :a (Some |)
                :b (Some ([]))
          :examples $ []
          :schema $ quote $ Fn (-> Wrapper)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            fn-type $ Fn (-> Number)
            let
                s1 $ make-store
                s2 $ update-store s1
                w $ make-wrapper
                w-count $ match w
                  (:wrap m) (count m)
              + (count (:data s1)) (+ (count (:items s1)) (+ (count (:uniq s1)) (+ (count (:data s2)) w-count)))
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.main
"#;

  fs::write(&snapshot_path, snapshot).expect("write snapshot");
  let output = run_calcit_js_typed_ir(root.path(), &snapshot_path, &emit_path);
  assert!(
    output.status.success(),
    "typed JS generation for MapLiteral/ListLiteral/SetLiteral with Option<Union> failed:\nstdout: {}\nstderr: {}",
    String::from_utf8_lossy(&output.stdout),
    String::from_utf8_lossy(&output.stderr)
  );

  let node = Command::new("node")
    .args([
      "--input-type=module",
      "-e",
      r#"
import assert from 'node:assert/strict';
import { main_$x_ } from './app.main.mjs';
assert.equal(main_$x_(), 13);
"#,
    ])
    .current_dir(&emit_path)
    .output()
    .expect("run generated JavaScript");
  assert!(
    node.status.success(),
    "generated JS failed:\n{}",
    String::from_utf8_lossy(&node.stderr)
  );

  // A member outside StateData (Number) inside the map literal must still be rejected.
  let invalid = snapshot.replace(":k2 (Some ([]))", ":k2 (Some 42)");
  assert_ne!(invalid, snapshot);
  fs::write(&snapshot_path, invalid).expect("write invalid snapshot");
  let invalid_output = run_calcit_js_typed_ir(root.path(), &snapshot_path, &root.path().join("js-out-invalid"));
  assert!(
    !invalid_output.status.success(),
    "Option<Number> entry in Map Tag (Option StateData) must be rejected"
  );
}

#[test]
fn typed_ir_js_local_bindings_and_params_do_not_tdz_or_shadow_js_globals() {
  let root = tempfile::tempdir().expect("create temp workspace");
  let snapshot_path = root.path().join("global-shadowing.cirru");
  let emit_path = root.path().join("js-out");

  let snapshot = r#"{} (:package |global-shadowing-e2e)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.shadow/main!) (:mode :js) (:reload-fn 'demo.shadow/main!) (:target :node)
      :feature-policy $ {} (:js-ffi :error)
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'demo.shadow $ %{} 'FileEntry
      :defs $ {}
        'DocumentHost $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defexternal DocumentHost (:target :node)
            :title 'String
            .measure $ Fn DocumentHost String (-> Number)
          :examples $ []
          :schema $ quote Trait
        'MathHost $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defexternal MathHost (:target :node)
            .floor $ Fn MathHost Number (-> Number)
          :examples $ []
          :schema $ quote Trait
        'KeyListHost $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defexternal KeyListHost (:target :node)
            :length 'Number
          :examples $ []
          :schema $ quote Trait
        'ObjectHost $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defexternal ObjectHost (:target :node)
            .keys $ Fn ObjectHost JsObject (-> KeyListHost)
          :examples $ []
          :schema $ quote Trait
        'Box $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Box (:v Number)
          :examples $ []
          :schema nil
        'let-shadow-globals $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn let-shadow-globals ()
            let
                has-doc $ if (calcit.js/exists? js/document) 1 0
                raw-doc js/document
                document $ js-cast js/document DocumentHost
                same-doc $ js-cast raw-doc DocumentHost
                Math $ js-cast js/Math MathHost
                Object $ js-cast js/Object ObjectHost
                Array 10
                Map 20
                Set 30
                globalThis 40
                b $ Box :v (+ Array Map Set globalThis)
                xs $ [] 1 2 3
                m $ {} (:a 1) (:b 2)
                s $ #{} 1 2
                doc-w $ .measure document |abcd
                same-w $ .measure same-doc |xy
                m1 $ .floor Math 3.9
                m2 $ floor 4.8
                m3 $ match (js-value:as-number (js-value:from (js/Math.floor 5.7)))
                  (:some n) n
                  (:none) 0
                ks $ .keys Object (calcit.js/&js-object :k1 1 :k2 2)
                ks-len $ .-length ks
                vals-len $ count (&map:vals m)
              + has-doc doc-w same-w m1 m2 m3 ks-len (:v b) (count xs) (count m) (count s) vals-len
          :examples $ []
          :schema $ quote $ Fn (-> Number) (:features :js-ffi)
        'param-shadow-globals $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn param-shadow-globals (document Math _Math Object globalThis)
            let
                doc-host $ js-cast js/document DocumentHost
                b $ Box :v (+ document Math _Math Object globalThis)
                m1 $ floor 2.9
                m2 $ match (js-value:as-number (js-value:from (js/Math.floor 6.9)))
                  (:some n) n
                  (:none) 0
                doc-w $ .measure doc-host |hi
              + (:v b) m1 m2 doc-w
          :examples $ []
          :schema $ quote $ Fn Number Number Number Number Number (-> Number) (:features :js-ffi)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            + (let-shadow-globals) (param-shadow-globals 1 2 5 3 4)
          :examples $ []
          :schema $ quote $ Fn (-> Number) (:features :js-ffi)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.shadow
"#;

  fs::write(&snapshot_path, snapshot).expect("write snapshot");
  let output = run_calcit_js_typed_ir(root.path(), &snapshot_path, &emit_path);
  assert!(
    output.status.success(),
    "typed JS generation for global shadowing regression failed:\nstdout: {}\nstderr: {}",
    String::from_utf8_lossy(&output.stdout),
    String::from_utf8_lossy(&output.stderr)
  );

  // let-shadow-globals:
  //   has-doc=1, doc-w=4, same-w=2, m1=3, m2=4, m3=5, ks-len=2, (:v b)=100, count xs=3, count m=2, count s=2, vals-len=2 => 130
  // param-shadow-globals(1, 2, 5, 3, 4):
  //   (:v b)=15, m1=2, m2=6, doc-w=2 => 25
  // total = 155
  let node = Command::new("node")
    .args([
      "--input-type=module",
      "-e",
      r#"
import assert from 'node:assert/strict';
globalThis.document = {
  title: 'test-doc',
  measure(text) { return text.length; },
};
const { main_$x_, let_shadow_globals, param_shadow_globals } = await import('./demo.shadow.mjs');
assert.equal(let_shadow_globals(), 130);
assert.equal(param_shadow_globals(1, 2, 5, 3, 4), 25);
assert.equal(main_$x_(), 155);
"#,
    ])
    .current_dir(&emit_path)
    .output()
    .expect("run generated JavaScript");
  assert!(
    node.status.success(),
    "generated JS failed under Node:\nstdout: {}\nstderr: {}",
    String::from_utf8_lossy(&node.stdout),
    String::from_utf8_lossy(&node.stderr)
  );
}

#[test]
fn typed_ir_js_cli_narrows_enum_question_on_generic_typevar_in_open_decode_only() {
  let root = tempfile::tempdir().expect("create temp workspace");
  let snapshot_path = root.path().join("calcit.cirru");
  let emit_path = root.path().join("js-out");

  let snapshot = r#"{} (:package |enum-question-typevar-decode)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.decode/main!) (:mode :js) (:reload-fn 'demo.decode/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'demo.decode $ %{} 'FileEntry
      :defs $ {}
        'is-option? $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn is-option? (value)
            if (enum? value)
              &= (&enum:definition value) (Some Option)
              , false
          :examples $ []
          :schema $ quote $ Fn V (-> Bool) (:generics V) (:open :decode)
        'enum-arity $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn enum-arity (value)
            if (enum? value)
              &enum:count value
              , 0
          :examples $ []
          :schema $ quote $ Fn V (-> Number) (:generics V) (:open :decode)
        'describe-enum $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn describe-enum (value)
            if (enum? value)
              match value
                (:some _) :some-variant
                (:none) :none-variant
                _ :other-enum
              , :not-enum
          :examples $ []
          :schema $ quote $ Fn V (-> Tag) (:generics V) (:open :decode)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                a $ if (is-option? (Some 42)) 1 0
                b $ if (is-option? None) 2 0
                c $ if (is-option? (Result :ok 1)) 0 4
                d $ if (is-option? 42) 0 8
                e $ enum-arity (Some 42)
                f $ enum-arity |text
                g $ if (= (describe-enum (Some 42)) :some-variant) 16 0
                h $ if (= (describe-enum None) :none-variant) 32 0
                i $ if (= (describe-enum (Result :ok 1)) :other-enum) 64 0
                j $ if (= (describe-enum 42) :not-enum) 128 0
              + a b c d e f g h i j
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.decode
"#;

  fs::write(&snapshot_path, snapshot).expect("write snapshot");
  let output = run_calcit_js_typed_ir(root.path(), &snapshot_path, &emit_path);
  assert!(
    output.status.success(),
    "typed JS generation for (:open :decode) enum? TypeVar narrowing failed:\nstdout: {}\nstderr: {}",
    String::from_utf8_lossy(&output.stdout),
    String::from_utf8_lossy(&output.stderr)
  );

  // a=1, b=2, c=4, d=8, e=2, f=0, g=16, h=32, i=64, j=128 => 257
  let node = Command::new("node")
    .args([
      "--input-type=module",
      "-e",
      r#"
import assert from 'node:assert/strict';
import { main_$x_ } from './demo.decode.mjs';
assert.equal(main_$x_(), 257);
"#,
    ])
    .current_dir(&emit_path)
    .output()
    .expect("run generated JavaScript");
  assert!(
    node.status.success(),
    "generated JS failed under Node:\nstdout: {}\nstderr: {}",
    String::from_utf8_lossy(&node.stdout),
    String::from_utf8_lossy(&node.stderr)
  );

  // Without `(:open :decode)`, `if (enum? value)` on generic `V` must remain strictly rejected.
  let strict_snapshot_path = root.path().join("calcit-strict.cirru");
  let strict_emit_path = root.path().join("js-out-strict");
  let strict_snapshot = r#"{} (:package |enum-question-typevar-strict)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.strict/main!) (:mode :js) (:reload-fn 'demo.strict/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'demo.strict $ %{} 'FileEntry
      :defs $ {}
        'is-option? $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn is-option? (value)
            if (enum? value)
              &= (&enum:definition value) (Some Option)
              , false
          :examples $ []
          :schema $ quote $ Fn V (-> Bool) (:generics V)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            is-option? (Some 42)
          :examples $ []
          :schema $ quote $ Fn (-> Bool)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.strict
"#;
  fs::write(&strict_snapshot_path, strict_snapshot).expect("write strict snapshot");
  let strict_output = run_calcit_js_typed_ir(root.path(), &strict_snapshot_path, &strict_emit_path);
  let strict_stderr = String::from_utf8_lossy(&strict_output.stderr);
  assert!(
    !strict_output.status.success(),
    "non-(:open :decode) generic enum? narrowing must stay rejected"
  );
  assert!(
    strict_stderr.contains("E_RUNTIME_TYPE_PREDICATE") || strict_stderr.contains("`&enum:definition` expects enum"),
    "expected strict rejection diagnostic, got:\n{strict_stderr}"
  );
}

#[test]
fn typed_ir_js_struct_assoc_dynamic_tag_key_updates_field() {
  let root = tempfile::tempdir().expect("create temp workspace");
  let snapshot_path = root.path().join("calcit.cirru");
  let emit_path = root.path().join("js-out");

  let snapshot = r#"{} (:package |struct-assoc-dynamic-key)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.main/main!) (:mode :js) (:reload-fn 'demo.main/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'demo.main $ %{} 'FileEntry
      :defs $ {}
        'Point $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Point (:x Number) (:y Number)
          :examples $ []
        'set-field $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn set-field (p k v)
            &struct:assoc p k v
          :examples $ []
          :schema $ quote $ Fn Point Tag Number (-> Point)
        'set-two $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn set-two (p k1 v1 v2)
            &struct:with p k1 v1 :y v2
          :examples $ []
          :schema $ quote $ Fn Point Tag Number Number (-> Point)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                p0 $ Point :x 1 :y 2
                p1 $ set-field p0 :x 10
                p2 $ set-field p1 :y 20
                p3 $ set-two p0 :x 30 40
              []
                :x p0
                :y p0
                :x p1
                :y p1
                :x p2
                :y p2
                :x p3
                :y p3
          :examples $ []
          :schema $ quote $ Fn (-> (List Number))
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.main
"#;

  fs::write(&snapshot_path, snapshot).expect("write snapshot");
  let output = run_calcit_js_typed_ir(root.path(), &snapshot_path, &emit_path);
  assert!(
    output.status.success(),
    "typed JS generation for dynamic &struct:assoc failed:\nstdout: {}\nstderr: {}",
    String::from_utf8_lossy(&output.stdout),
    String::from_utf8_lossy(&output.stderr)
  );

  let node = Command::new("node")
    .args([
      "--input-type=module",
      "-e",
      r#"
import assert from 'node:assert/strict';
import { main_$x_, set_field } from './demo.main.mjs';
assert.deepEqual(main_$x_(), [1, 2, 10, 2, 10, 20, 30, 40]);
const base = Object.freeze({ __struct: 'demo.main/Point', x: 1, y: 2 });
assert.throws(() => set_field(base, Symbol.for(':missing'), 99), /invalid field :missing/);
"#,
    ])
    .current_dir(&emit_path)
    .output()
    .expect("run generated JavaScript");
  assert!(
    node.status.success(),
    "generated JS failed under Node:\nstdout: {}\nstderr: {}",
    String::from_utf8_lossy(&node.stdout),
    String::from_utf8_lossy(&node.stderr)
  );
}
