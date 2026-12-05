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
