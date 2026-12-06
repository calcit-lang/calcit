use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn emit_js(emit_path: &Path) -> Output {
  Command::new(env!("CARGO_BIN_EXE_calcit"))
    .args(["--tips-level", "none", "--init-fn", "app.main/manifest-main!", "--emit-path"])
    .arg(emit_path)
    .args(["examples/wasi-command/calcit.cirru", "js"])
    .output()
    .expect("Calcit CLI should run")
}

#[test]
fn js_codegen_creates_nested_output_and_only_reports_written_artifacts() {
  let root = tempfile::tempdir().expect("temporary output root");
  let emit_path = root.path().join("not-created/js");
  assert!(!emit_path.exists());

  let output = emit_js(&emit_path);
  assert!(
    output.status.success(),
    "stdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&output.stdout),
    String::from_utf8_lossy(&output.stderr)
  );
  assert!(emit_path.join("app.main.mjs").is_file());
  let stdout = String::from_utf8_lossy(&output.stdout);
  let emitted: Vec<_> = stdout.lines().filter_map(|line| line.strip_prefix("emitted: ")).collect();
  assert!(!emitted.is_empty(), "expected artifact paths in stdout: {stdout}");
  for path in emitted {
    assert!(Path::new(path).is_file(), "reported artifact does not exist: {path}");
  }
}

#[test]
fn generated_core_graphs_preserve_each_others_nominal_builtin_dispatch() {
  // Module loading and shared-runtime lifetime are JS host boundaries, not
  // operations that an ordinary Calcit definition test can express.
  assert!(
    Path::new(env!("CARGO_MANIFEST_DIR")).join("lib/calcit.procs.mjs").is_file(),
    "lib/calcit.procs.mjs is missing; run `yarn compile` before `cargo test`"
  );
  let root = tempfile::tempdir().expect("temporary graph root");
  let graphs = [root.path().join("graph-a"), root.path().join("graph-b")];
  for graph in &graphs {
    let output = emit_js(graph);
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
  }
  assert_eq!(
    fs::read(graphs[0].join("calcit.core.mjs")).unwrap(),
    fs::read(graphs[1].join("calcit.core.mjs")).unwrap(),
    "the regression must load two instances of identical generated core code"
  );
  let script = r#"
import assert from "node:assert/strict";
import { join } from "node:path";
import { pathToFileURL } from "node:url";

const root = process.env.CALCIT_GRAPH_ROOT;
const order = JSON.parse(process.env.CALCIT_GRAPH_ORDER);
const loadCore = name => import(pathToFileURL(join(root, name, "calcit.core.mjs")).href);
const loadApp = name => import(pathToFileURL(join(root, name, "app.main.mjs")).href);
const firstCore = await loadCore(order[0]);
const secondCore = await loadCore(order[1]);
const firstApp = await loadApp(order[0]);
const secondApp = await loadApp(order[1]);

const tag = Symbol.for(":synthetic");
assert.equal(firstCore.to_string(tag), "synthetic");
assert.equal(secondCore.to_string(tag), "synthetic");
assert.notEqual(firstCore.Option, secondCore.Option, "evaluated nominal definitions per module instance remain distinct");
assert.equal(firstCore.Option.name, "calcit.core/Option");
assert.equal(secondCore.Result.name, "calcit.core/Result");
assert.equal(firstCore.FsPath.name, "calcit.core/FsPath");

const sharedImpls = globalThis[Symbol.for("calcit.typed_ir.impls")];
assert.ok(sharedImpls instanceof Map, "module graphs share the global nominal trait dispatch table");
assert.equal(typeof firstApp.manifest_main_$x_, "function");
assert.equal(typeof secondApp.manifest_main_$x_, "function");
"#;
  for order in [["graph-a", "graph-b"], ["graph-b", "graph-a"]] {
    let output = Command::new("node")
      .current_dir(env!("CARGO_MANIFEST_DIR"))
      .args(["--input-type=module", "--eval", script])
      .env("CALCIT_GRAPH_ROOT", root.path())
      .env("CALCIT_RUNTIME_ROOT", env!("CARGO_MANIFEST_DIR"))
      .env("CALCIT_GRAPH_ORDER", serde_json::to_string(&order).unwrap())
      .output()
      .expect("Node should load the generated graphs");
    assert!(
      output.status.success(),
      "{order:?} failed\nstdout:\n{}\nstderr:\n{}",
      String::from_utf8_lossy(&output.stdout),
      String::from_utf8_lossy(&output.stderr)
    );
  }
}

#[test]
fn js_codegen_rejects_output_path_that_is_a_file_without_claiming_success() {
  let root = tempfile::tempdir().expect("temporary output root");
  let emit_path = root.path().join("blocked-js");
  fs::write(&emit_path, "keep this file").expect("block output directory with a regular file");

  let output = emit_js(&emit_path);
  assert!(
    !output.status.success(),
    "codegen falsely succeeded:\n{}",
    String::from_utf8_lossy(&output.stdout)
  );
  assert!(!String::from_utf8_lossy(&output.stdout).contains("emitted:"));
  assert!(String::from_utf8_lossy(&output.stderr).contains("blocked-js"));
  assert_eq!(fs::read_to_string(&emit_path).expect("blocking file remains"), "keep this file");
}

#[test]
fn js_codegen_does_not_report_partial_output_when_an_artifact_is_blocked() {
  let root = tempfile::tempdir().expect("temporary output root");
  let emit_path = root.path().join("js-out");
  fs::create_dir(&emit_path).expect("output directory should create");
  fs::create_dir(emit_path.join("app.main.mjs")).expect("block a generated artifact with a directory");

  let output = emit_js(&emit_path);
  assert!(!output.status.success());
  assert!(!String::from_utf8_lossy(&output.stdout).contains("emitted:"));
  assert!(String::from_utf8_lossy(&output.stderr).contains("app.main.mjs"));
}
