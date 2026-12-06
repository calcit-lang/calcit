use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use cirru_edn::Edn;

fn run_calcit(home: &Path, snapshot: &Path, args: &[&str]) -> Output {
  Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("HOME", home)
    .env("NO_COLOR", "1")
    .args(["--tips-level", "none"])
    .arg(snapshot)
    .args(args)
    .output()
    .expect("Calcit CLI should run")
}

fn json_envelope_as_edn(value: &serde_json::Value) -> Edn {
  match value {
    serde_json::Value::Null => Edn::Nil,
    serde_json::Value::Bool(value) => Edn::Bool(*value),
    serde_json::Value::Number(value) => Edn::Number(value.as_f64().expect("numbers should fit f64")),
    serde_json::Value::String(value) => Edn::str(value.as_str()),
    serde_json::Value::Array(values) => Edn::List(cirru_edn::EdnListView(values.iter().map(json_envelope_as_edn).collect())),
    serde_json::Value::Object(values) => Edn::map_from_iter(
      values
        .iter()
        .map(|(key, value)| (Edn::tag(key.replace('_', "-")), json_envelope_as_edn(value))),
    ),
  }
}

fn repo_root() -> PathBuf {
  PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

#[test]
fn analyze_typed_ir_passes_strict_on_wasmcloud_http_example_with_equivalent_edn_and_json() {
  let home = tempfile::tempdir().expect("create temp home");
  let snapshot = repo_root().join("examples/wasmcloud-http/calcit.cirru");

  let json_out = run_calcit(home.path(), &snapshot, &["analyze", "typed-ir", "--strict", "--format", "json"]);
  let json_stdout = String::from_utf8_lossy(&json_out.stdout);
  let json_stderr = String::from_utf8_lossy(&json_out.stderr);
  assert!(
    json_out.status.success(),
    "expected --strict JSON run to succeed on wasmcloud-http:\nstdout:\n{json_stdout}\nstderr:\n{json_stderr}"
  );

  let json_doc: serde_json::Value =
    serde_json::from_str(json_stdout.trim()).expect("JSON stdout should parse as a single JSON document");
  assert_eq!(json_doc["schema_version"], 1);
  assert_eq!(json_doc["command"], "analyze.typed-ir");
  assert!(
    json_doc["revision"].as_str().is_some_and(|rev| rev.starts_with("md5:")),
    "expected md5 revision, got: {}",
    json_doc["revision"]
  );
  assert_eq!(json_doc["data"]["status"], "passed");
  assert_eq!(json_doc["data"]["filters"]["strict"], true);
  assert_eq!(json_doc["data"]["namespaces"], serde_json::json!(["app.main"]));
  assert_eq!(json_doc["data"]["audit"]["clean"], true);
  assert_eq!(json_doc["data"]["audit"]["findings_count"], 0);
  assert_eq!(json_doc["data"]["audit"]["dynamic_expressions"], serde_json::json!([]));
  assert_eq!(json_doc["data"]["audit"]["opaque_expressions"], serde_json::json!([]));
  assert_eq!(json_doc["data"]["core_lint"]["verified"], true);
  assert_eq!(json_doc["data"]["core_lint"]["error_count"], 0);
  assert_eq!(json_doc["data"]["core_lint"]["errors"], serde_json::json!([]));
  assert!(
    json_doc["data"]["core_lint"]["definitions_checked"].as_u64().unwrap_or(0) >= 8,
    "expected checked definitions in wasmcloud-http, got: {}",
    json_doc["data"]["core_lint"]
  );
  assert!(
    json_doc["data"]["core_lint"]["expressions_checked"].as_u64().unwrap_or(0) >= 20,
    "expected checked expressions in wasmcloud-http, got: {}",
    json_doc["data"]["core_lint"]
  );
  assert_eq!(json_doc["data"]["perceus"]["verified"], true);
  assert_eq!(json_doc["data"]["perceus"]["errors"], serde_json::json!([]));
  assert!(
    json_doc["data"]["perceus"]["functions_analyzed"].as_u64().unwrap_or(0) >= 1,
    "expected analyzed functions in wasmcloud-http"
  );

  let edn_out = run_calcit(home.path(), &snapshot, &["analyze", "typed-ir", "--strict", "--format", "edn"]);
  let edn_stdout = String::from_utf8_lossy(&edn_out.stdout);
  let edn_stderr = String::from_utf8_lossy(&edn_out.stderr);
  assert!(
    edn_out.status.success(),
    "expected --strict EDN run to succeed on wasmcloud-http:\nstdout:\n{edn_stdout}\nstderr:\n{edn_stderr}"
  );
  let edn_doc = cirru_edn::parse(edn_stdout.trim()).expect("EDN stdout should parse as a single Cirru EDN document");
  assert_eq!(
    edn_doc,
    json_envelope_as_edn(&json_doc),
    "EDN and JSON envelopes must be semantically equivalent"
  );

  let human_out = run_calcit(home.path(), &snapshot, &["analyze", "typed-ir", "--ns", "app.main", "--strict"]);
  let human_stdout = String::from_utf8_lossy(&human_out.stdout);
  let human_stderr = String::from_utf8_lossy(&human_out.stderr);
  assert!(
    human_out.status.success(),
    "expected human output with --ns app.main --strict to succeed:\nstdout:\n{human_stdout}\nstderr:\n{human_stderr}"
  );
  assert!(human_stdout.contains("# Typed Core IR & Perceus RC Analysis"));
  assert!(human_stdout.contains("## Core Lint Type Verification"));
  assert!(human_stdout.contains("- clean: true"));
  assert!(human_stdout.contains("- error count: 0"));
  assert!(human_stdout.contains("- verified: true"));

  let missing_ns = run_calcit(home.path(), &snapshot, &["analyze", "typed-ir", "--ns", "app.missing"]);
  assert!(!missing_ns.status.success(), "unknown --ns should fail");
}

#[test]
fn analyze_typed_ir_reports_inplace_reuse_on_last_use_struct_update() {
  let root = tempfile::tempdir().expect("create temp workspace");
  let snapshot_path = root.path().join("calcit.cirru");
  let snapshot = r#"{} (:package |perceus-reuse-cli)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.reuse/main!) (:mode :native) (:reload-fn 'demo.reuse/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.reuse
    %{} 'FileEntry
      :defs $ {}
        'Point $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Point (:x Number) (:y Number)
          :examples $ []
          :schema $ quote StructDef
        'move-point $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn move-point (p dx)
            let
                next-x $ &+ (:x p) dx
                moved $ &struct:assoc p :x next-x
              &struct:with moved :y (&+ (:y moved) 1)
          :examples $ []
          :schema $ quote $ Fn Point Number (-> Point)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                p $ Point :x 1 :y 2
                p2 $ move-point p 3
              :x p2
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.reuse
"#;
  fs::write(&snapshot_path, snapshot).expect("write temp snapshot");

  let output = run_calcit(
    root.path(),
    &snapshot_path,
    &["analyze", "typed-ir", "--ns", "demo.reuse", "--strict", "--format", "json"],
  );
  let stdout = String::from_utf8_lossy(&output.stdout);
  let stderr = String::from_utf8_lossy(&output.stderr);
  assert!(
    output.status.success(),
    "expected last-use struct update snapshot to pass --strict:\nstdout:\n{stdout}\nstderr:\n{stderr}"
  );

  let doc: serde_json::Value = serde_json::from_str(stdout.trim()).expect("stdout should parse as JSON");
  assert_eq!(doc["data"]["audit"]["clean"], true);
  assert_eq!(doc["data"]["core_lint"]["verified"], true);
  assert_eq!(doc["data"]["core_lint"]["error_count"], 0);
  assert_eq!(doc["data"]["perceus"]["verified"], true);
  assert!(
    doc["data"]["perceus"]["total_reuses"].as_u64().unwrap_or(0) >= 1,
    "expected total_reuses >= 1, got: {}",
    doc["data"]["perceus"]
  );
  assert_eq!(doc["data"]["perceus"]["total_dups"], 0);
}

#[test]
fn analyze_typed_ir_flags_dynamic_and_opaque_findings_and_fails_strict() {
  let root = tempfile::tempdir().expect("create temp workspace");
  let snapshot_path = root.path().join("calcit.cirru");
  let snapshot = r#"{} (:package |typed-ir-dynamic-cli)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.bad/main!) (:mode :native) (:reload-fn 'demo.bad/main!)
      :feature-policy $ {} (:dynamic :allow)
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.bad
    %{} 'FileEntry
      :defs $ {}
        'bad-dyn $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn bad-dyn (x) x
          :examples $ []
          :schema $ quote $ Fn Dynamic (-> Dynamic)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                _ $ bad-dyn 1
              , 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.bad
"#;
  fs::write(&snapshot_path, snapshot).expect("write temp snapshot");

  let non_strict = run_calcit(root.path(), &snapshot_path, &["analyze", "typed-ir", "--format", "json"]);
  let non_strict_stdout = String::from_utf8_lossy(&non_strict.stdout);
  let non_strict_stderr = String::from_utf8_lossy(&non_strict.stderr);
  assert!(
    non_strict.status.success(),
    "without --strict, dynamic snapshot should exit 0 and report findings:\nstdout:\n{non_strict_stdout}\nstderr:\n{non_strict_stderr}"
  );
  let non_strict_doc: serde_json::Value = serde_json::from_str(non_strict_stdout.trim()).expect("parse JSON");
  assert_eq!(non_strict_doc["data"]["status"], "failed");
  assert_eq!(non_strict_doc["data"]["audit"]["clean"], false);
  assert!(
    non_strict_doc["data"]["audit"]["findings_count"].as_u64().unwrap_or(0) >= 1,
    "expected findings_count >= 1, got: {}",
    non_strict_doc["data"]["audit"]
  );
  let dyn_locs = non_strict_doc["data"]["audit"]["dynamic_expressions"]
    .as_array()
    .expect("dynamic_expressions should be an array");
  assert!(
    dyn_locs.iter().any(|loc| loc.as_str() == Some("demo.bad/bad-dyn")),
    "expected demo.bad/bad-dyn in dynamic_expressions, got: {dyn_locs:?}"
  );
  assert_eq!(non_strict_doc["data"]["core_lint"]["verified"], false);
  assert!(
    non_strict_doc["data"]["core_lint"]["error_count"].as_u64().unwrap_or(0) >= 1,
    "expected Core Lint error_count >= 1, got: {}",
    non_strict_doc["data"]["core_lint"]
  );
  let lint_errors = non_strict_doc["data"]["core_lint"]["errors"]
    .as_array()
    .expect("core_lint.errors should be an array");
  assert!(
    lint_errors
      .iter()
      .any(|err| err["owner"] == "demo.bad/bad-dyn" && err["kind"] == "dynamic-leakage"),
    "expected dynamic-leakage Core Lint error on demo.bad/bad-dyn, got: {lint_errors:?}"
  );

  let non_strict_edn = run_calcit(root.path(), &snapshot_path, &["analyze", "typed-ir", "--format", "edn"]);
  let non_strict_edn_stdout = String::from_utf8_lossy(&non_strict_edn.stdout);
  assert!(non_strict_edn.status.success());
  let parsed_edn = cirru_edn::parse(non_strict_edn_stdout.trim()).expect("parse non-strict EDN");
  assert_eq!(
    parsed_edn,
    json_envelope_as_edn(&non_strict_doc),
    "failing EDN and JSON envelopes must also be semantically equivalent"
  );

  let strict = run_calcit(
    root.path(),
    &snapshot_path,
    &["analyze", "typed-ir", "--strict", "--format", "json"],
  );
  let strict_stdout = String::from_utf8_lossy(&strict.stdout);
  let strict_stderr = String::from_utf8_lossy(&strict.stderr);
  assert!(
    !strict.status.success(),
    "with --strict, dynamic snapshot must exit non-zero:\nstdout:\n{strict_stdout}\nstderr:\n{strict_stderr}"
  );
  let strict_doc: serde_json::Value =
    serde_json::from_str(strict_stdout.trim()).expect("--strict failure must still emit single valid JSON on stdout");
  assert_eq!(strict_doc["data"]["audit"]["clean"], false);
  assert!(
    strict_stderr.contains("Typed Core IR strict audit failed"),
    "expected strict failure message on stderr, got: {strict_stderr}"
  );
}
