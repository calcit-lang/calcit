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
  assert_eq!(json_doc["data"]["portable_ready"], true);
  assert_eq!(json_doc["data"]["js_target_ready"], true);
  assert_eq!(json_doc["data"]["filters"]["strict"], true);
  assert_eq!(json_doc["data"]["namespaces"], serde_json::json!(["app.main"]));
  assert_eq!(json_doc["data"]["audit"]["clean"], true);
  assert_eq!(json_doc["data"]["audit"]["findings_count"], 0);
  assert_eq!(json_doc["data"]["audit"]["dynamic_expressions"], serde_json::json!([]));
  assert_eq!(json_doc["data"]["audit"]["opaque_expressions"], serde_json::json!([]));
  assert_eq!(json_doc["data"]["audit"]["findings"], serde_json::json!([]));
  assert_eq!(json_doc["data"]["js_target"]["ready"], true);
  assert_eq!(json_doc["data"]["js_target"]["audit_clean"], true);
  assert_eq!(json_doc["data"]["js_target"]["findings_count"], 0);
  assert_eq!(json_doc["data"]["js_target"]["allowed_js_host_boundary_count"], 0);
  assert_eq!(json_doc["data"]["js_target"]["blocking_lint_error_count"], 0);
  assert_eq!(json_doc["data"]["js_target"]["findings"], serde_json::json!([]));
  assert_eq!(json_doc["data"]["core_lint"]["verified"], true);
  assert_eq!(json_doc["data"]["core_lint"]["error_count"], 0);
  assert_eq!(json_doc["data"]["core_lint"]["js_host_boundary_count"], 0);
  assert_eq!(json_doc["data"]["core_lint"]["blocking_error_count"], 0);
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
  assert!(human_stdout.contains("- portable ready: true"));
  assert!(human_stdout.contains("- js target ready: true"));
  assert!(human_stdout.contains("## Typed Core JS Target Readiness"));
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
  assert_eq!(non_strict_doc["data"]["portable_ready"], false);
  assert_eq!(non_strict_doc["data"]["js_target_ready"], false);
  assert_eq!(non_strict_doc["data"]["audit"]["clean"], false);
  assert_eq!(non_strict_doc["data"]["js_target"]["ready"], false);
  assert_eq!(non_strict_doc["data"]["js_target"]["audit_clean"], false);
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
  let js_findings = non_strict_doc["data"]["js_target"]["findings"]
    .as_array()
    .expect("js_target.findings should be an array");
  assert!(
    js_findings.iter().any(|item| {
      item["owner"] == "demo.bad/bad-dyn"
        && item["kind"] == "dynamic"
        && item["remedy"]
          .as_str()
          .is_some_and(|r| r.contains("any:box") && !r.contains("calcit js --typed-ir"))
    }),
    "expected actionable dynamic remedy in js_target.findings, got: {js_findings:?}"
  );
  assert_eq!(non_strict_doc["data"]["core_lint"]["verified"], false);
  assert!(
    non_strict_doc["data"]["core_lint"]["error_count"].as_u64().unwrap_or(0) >= 1,
    "expected Core Lint error_count >= 1, got: {}",
    non_strict_doc["data"]["core_lint"]
  );
  assert!(
    non_strict_doc["data"]["core_lint"]["blocking_error_count"].as_u64().unwrap_or(0) >= 1,
    "expected blocking_error_count >= 1, got: {}",
    non_strict_doc["data"]["core_lint"]
  );
  let lint_errors = non_strict_doc["data"]["core_lint"]["errors"]
    .as_array()
    .expect("core_lint.errors should be an array");
  assert!(
    lint_errors.iter().any(|err| {
      err["owner"] == "demo.bad/bad-dyn"
        && err["kind"] == "dynamic-leakage"
        && err["remedy"].as_str().is_some_and(|r| r.contains("any:downcast"))
    }),
    "expected dynamic-leakage Core Lint error with actionable remedy on demo.bad/bad-dyn, got: {lint_errors:?}"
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

  let non_strict_human = run_calcit(root.path(), &snapshot_path, &["analyze", "typed-ir"]);
  let non_strict_human_stdout = String::from_utf8_lossy(&non_strict_human.stdout);
  assert!(non_strict_human.status.success());
  assert!(non_strict_human_stdout.contains("- portable ready: false"));
  assert!(non_strict_human_stdout.contains("- js target ready: false"));
  assert!(non_strict_human_stdout.contains("any:box"));
  assert!(non_strict_human_stdout.contains("any:downcast"));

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
  assert_eq!(strict_doc["data"]["js_target_ready"], false);
  assert!(
    strict_stderr.contains("Typed Core IR strict audit failed"),
    "expected strict failure message on stderr, got: {strict_stderr}"
  );
}

#[test]
fn analyze_typed_ir_marks_authorized_js_ffi_try_js_cast_adapter_ready_for_typed_js() {
  let root = tempfile::tempdir().expect("create temp workspace");
  let snapshot_path = root.path().join("calcit.cirru");
  let snapshot = r#"{} (:package |typed-ir-js-ffi-cli)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.ffi/main!) (:mode :js) (:reload-fn 'demo.ffi/main!) (:target :node)
      :feature-policy $ {} (:dynamic :error) (:js-ffi :error)
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.ffi
    %{} 'FileEntry
      :defs $ {}
        'CanvasHost $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defexternal CanvasHost (:target :node)
            :width 'Number
            .measure $ Fn CanvasHost (-> Number)
          :examples $ []
          :schema $ quote Trait
        'read-canvas-width $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn read-canvas-width (raw)
            match (try-js-cast raw CanvasHost)
              (:some host) (&+ (.-width host) (.measure host))
              (:none) 0
          :examples $ []
          :schema $ quote $ Fn JsObject (-> Number) (:features :js-ffi)
        'pure-total $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn pure-total (a b) (&+ a b)
          :examples $ []
          :schema $ quote $ Fn Number Number (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () (pure-total 10 20)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.ffi
"#;
  fs::write(&snapshot_path, snapshot).expect("write temp snapshot");

  let json_out = run_calcit(root.path(), &snapshot_path, &["analyze", "typed-ir", "--format", "json"]);
  let json_stdout = String::from_utf8_lossy(&json_out.stdout);
  let json_stderr = String::from_utf8_lossy(&json_out.stderr);
  assert!(
    json_out.status.success(),
    "expected non-strict analyze typed-ir on :js-ffi adapter to exit 0:\nstdout:\n{json_stdout}\nstderr:\n{json_stderr}"
  );

  let json_doc: serde_json::Value = serde_json::from_str(json_stdout.trim()).expect("stdout should parse as JSON");
  assert_eq!(json_doc["data"]["status"], "failed");
  assert_eq!(json_doc["data"]["portable_ready"], false);
  assert_eq!(json_doc["data"]["js_target_ready"], true);
  assert_eq!(json_doc["data"]["audit"]["clean"], false);
  assert_eq!(json_doc["data"]["audit"]["dynamic_expressions"], serde_json::json!([]));
  assert_eq!(json_doc["data"]["audit"]["opaque_expressions"], serde_json::json!([]));
  assert!(
    json_doc["data"]["audit"]["js_host_boundary_expressions"]
      .as_array()
      .is_some_and(|items| items.iter().any(|loc| loc == "demo.ffi/read-canvas-width")),
    "expected portable static-core audit to flag demo.ffi/read-canvas-width: {}",
    json_doc["data"]["audit"]
  );
  assert!(
    json_doc["data"]["audit"]["findings"].as_array().is_some_and(|items| {
      items.iter().any(|item| {
        item["owner"] == "demo.ffi/read-canvas-width"
          && item["kind"] == "js-host-boundary"
          && item["remedy"]
            .as_str()
            .is_some_and(|r| r.contains("calcit js") && !r.contains("--typed-ir"))
      })
    }),
    "expected portable audit remedy explaining :js-ffi validity for Typed Core JS: {}",
    json_doc["data"]["audit"]["findings"]
  );

  assert_eq!(json_doc["data"]["js_target"]["ready"], true);
  assert_eq!(json_doc["data"]["js_target"]["audit_clean"], true);
  assert_eq!(json_doc["data"]["js_target"]["findings_count"], 0);
  assert_eq!(json_doc["data"]["js_target"]["findings"], serde_json::json!([]));
  assert!(
    json_doc["data"]["js_target"]["allowed_js_host_boundary_count"]
      .as_u64()
      .unwrap_or(0)
      >= 1
  );
  assert_eq!(json_doc["data"]["js_target"]["blocking_lint_error_count"], 0);

  assert_eq!(json_doc["data"]["core_lint"]["verified"], false);
  assert_eq!(json_doc["data"]["core_lint"]["blocking_error_count"], 0);
  assert!(json_doc["data"]["core_lint"]["js_host_boundary_count"].as_u64().unwrap_or(0) >= 1);
  assert!(
    json_doc["data"]["core_lint"]["errors"].as_array().is_some_and(|errs| {
      !errs.is_empty()
        && errs.iter().all(|err| {
          err["kind"] == "js-host-boundary"
            && err["remedy"]
              .as_str()
              .is_some_and(|r| r.contains("calcit js") && !r.contains("--typed-ir"))
        })
    }),
    "expected Core Lint errors on :js-ffi adapter to be exclusively js-host-boundary with Typed Core JS remedy: {}",
    json_doc["data"]["core_lint"]
  );
  assert_eq!(json_doc["data"]["perceus"]["verified"], true);

  let edn_out = run_calcit(root.path(), &snapshot_path, &["analyze", "typed-ir", "--format", "edn"]);
  let edn_stdout = String::from_utf8_lossy(&edn_out.stdout);
  assert!(edn_out.status.success());
  let edn_doc = cirru_edn::parse(edn_stdout.trim()).expect("EDN stdout should parse as a single Cirru EDN document");
  assert_eq!(
    edn_doc,
    json_envelope_as_edn(&json_doc),
    "EDN and JSON envelopes for :js-ffi adapter must be semantically equivalent"
  );
  if let Edn::Map(root_map) = &edn_doc
    && let Some(Edn::Map(data_map)) = root_map.get(&Edn::tag("data"))
  {
    assert_eq!(data_map.get(&Edn::tag("portable-ready")), Some(&Edn::Bool(false)));
    assert_eq!(data_map.get(&Edn::tag("js-target-ready")), Some(&Edn::Bool(true)));
  } else {
    panic!("expected EDN envelope with :data map");
  }

  let human_out = run_calcit(root.path(), &snapshot_path, &["analyze", "typed-ir"]);
  let human_stdout = String::from_utf8_lossy(&human_out.stdout);
  assert!(human_out.status.success());
  assert!(human_stdout.contains("- portable ready: false"));
  assert!(human_stdout.contains("- js target ready: true"));
  assert!(human_stdout.contains("## Typed Core JS Target Readiness"));
  assert!(human_stdout.contains("- ready: true"));
  assert!(human_stdout.contains("calcit js") && !human_stdout.contains("calcit js --typed-ir"));

  let strict_out = run_calcit(
    root.path(),
    &snapshot_path,
    &["analyze", "typed-ir", "--strict", "--format", "json"],
  );
  assert!(
    !strict_out.status.success(),
    "--strict must remain backward-compatible and exit non-zero when portable static-core audit flags :js-ffi"
  );
}

#[test]
fn analyze_typed_ir_marks_defwasm_import_not_ready_for_typed_js_with_remedy() {
  let root = tempfile::tempdir().expect("create temp workspace");
  let snapshot_path = root.path().join("calcit.cirru");
  let snapshot = r#"{} (:package |typed-ir-wasm-import-cli)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.wasi/main!) (:mode :native) (:reload-fn 'demo.wasi/main!) (:target :wasm)
      :feature-policy $ {} (:dynamic :error)
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.wasi
    %{} 'FileEntry
      :defs $ {}
        'host-clock $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-import host-clock () |demo:host/clock@0.1.0 |now
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () (host-clock)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.wasi
"#;
  fs::write(&snapshot_path, snapshot).expect("write temp snapshot");

  let json_out = run_calcit(root.path(), &snapshot_path, &["analyze", "typed-ir", "--format", "json"]);
  let json_stdout = String::from_utf8_lossy(&json_out.stdout);
  let json_stderr = String::from_utf8_lossy(&json_out.stderr);
  assert!(
    json_out.status.success(),
    "expected analyze typed-ir on defwasm-import snapshot to exit 0:\nstdout:\n{json_stdout}\nstderr:\n{json_stderr}"
  );

  let json_doc: serde_json::Value = serde_json::from_str(json_stdout.trim()).expect("stdout should parse as JSON");
  assert_eq!(json_doc["data"]["js_target_ready"], false);
  assert_eq!(json_doc["data"]["js_target"]["ready"], false);
  assert_eq!(json_doc["data"]["js_target"]["audit_clean"], false);
  assert_eq!(
    json_doc["data"]["js_target"]["wasm_import_expressions"],
    serde_json::json!(["demo.wasi/host-clock"])
  );
  assert!(
    json_doc["data"]["js_target"]["findings"].as_array().is_some_and(|items| {
      items.iter().any(|item| {
        item["owner"] == "demo.wasi/host-clock"
          && item["kind"] == "wasm-import"
          && item["remedy"].as_str().is_some_and(|r| {
            r.contains("defwasm-import") && r.contains(":js-ffi") && r.contains("calcit js") && !r.contains("calcit js --typed-ir")
          })
      })
    }),
    "expected actionable wasm-import JS migration remedy, got: {}",
    json_doc["data"]["js_target"]["findings"]
  );

  let edn_out = run_calcit(root.path(), &snapshot_path, &["analyze", "typed-ir", "--format", "edn"]);
  let edn_stdout = String::from_utf8_lossy(&edn_out.stdout);
  assert!(edn_out.status.success());
  let edn_doc = cirru_edn::parse(edn_stdout.trim()).expect("parse EDN");
  assert_eq!(edn_doc, json_envelope_as_edn(&json_doc));

  let human_out = run_calcit(root.path(), &snapshot_path, &["analyze", "typed-ir"]);
  let human_stdout = String::from_utf8_lossy(&human_out.stdout);
  assert!(human_out.status.success());
  assert!(human_stdout.contains("- js target ready: false"));
  assert!(human_stdout.contains("- wasm import expressions:"));
  assert!(human_stdout.contains("demo.wasi/host-clock"));
  assert!(human_stdout.contains("defwasm-import"));
}

#[test]
fn analyze_typed_ir_handles_multi_target_js_ffi_and_strips_defmacro_deftype_without_ns_filter() {
  let root = tempfile::tempdir().expect("create temp workspace");
  let snapshot_path = root.path().join("calcit.cirru");
  let snapshot = r#"
{}
  :package |demo
  :entries $ {}
    :default $ {} (:init-fn 'demo.node/main!) (:mode :js) (:reload-fn 'demo.node/main!) (:target :node)
      :modules $ []
    :browser $ {} (:init-fn 'demo.browser/main!) (:mode :js) (:reload-fn 'demo.browser/main!) (:target :browser)
      :modules $ []
  :files $ {}
    'demo.shared $ %{} 'FileEntry
      :defs $ {}
        'm-double $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defmacro m-double (x)
            quasiquote $ &+ (~ x) (~ x)
          :examples $ []
          :schema $ quote $ Macro (Expr Number) (-> (Expr Number))
        'NumPair $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftype NumPair $ Tuple Number Number
          :examples $ []
          :schema nil
        'Token $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defunion Token Number Tag
          :examples $ []
          :schema nil
        'pair-sum $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn pair-sum (p t)
            println |checking-pair
            &+ (&list:nth p 0)
              match t
                (Number n) n
                (Tag _k) (m-double 3)
          :examples $ []
          :schema $ quote $ Fn NumPair Token (-> Number) (:features :io)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.shared
    'demo.node $ %{} 'FileEntry
      :defs $ {}
        'node-arch $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn node-arch () |arm64
          :examples $ []
          :ffi $ {} (:target :node)
            :js $ {} (:inline "|() => process.arch")
          :schema $ quote $ Fn (-> String) (:features :js-ffi)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                _a $ node-arch
              pair-sum ([] 2 5) :ok
          :examples $ []
          :schema $ quote $ Fn (-> Number) (:features :io :js-ffi)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.node
          :require
            demo.shared :refer $ pair-sum
    'demo.browser $ %{} 'FileEntry
      :defs $ {}
        'doc-title $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn doc-title () |demo
          :examples $ []
          :ffi $ {} (:target :browser)
            :js $ {} (:inline "|() => document.title")
          :schema $ quote $ Fn (-> String) (:features :js-ffi)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                _t $ doc-title
              pair-sum ([] 4 6) 10
          :examples $ []
          :schema $ quote $ Fn (-> Number) (:features :io :js-ffi)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.browser
          :require
            demo.shared :refer $ pair-sum
"#;
  fs::write(&snapshot_path, snapshot).expect("write multi-target snapshot");

  let json_out = run_calcit(root.path(), &snapshot_path, &["analyze", "typed-ir", "--format", "json"]);
  let json_stdout = String::from_utf8_lossy(&json_out.stdout);
  let json_stderr = String::from_utf8_lossy(&json_out.stderr);
  assert!(
    json_out.status.success(),
    "expected whole-snapshot analyze typed-ir on multi-target :js-ffi package to exit 0 without --ns:\nstdout:\n{json_stdout}\nstderr:\n{json_stderr}"
  );

  let json_doc: serde_json::Value = serde_json::from_str(json_stdout.trim()).expect("parse JSON stdout");
  assert_eq!(
    json_doc["data"]["namespaces"],
    serde_json::json!(["demo.browser", "demo.node", "demo.shared"])
  );
  assert_eq!(
    json_doc["data"]["audit"]["opaque_expressions"],
    serde_json::json!([]),
    "defmacro and deftype must not emit false-positive Opaque findings"
  );
  assert_eq!(json_doc["data"]["audit"]["dynamic_expressions"], serde_json::json!([]));
  assert_eq!(json_doc["data"]["js_target_ready"], true);
  assert_eq!(json_doc["data"]["js_target"]["ready"], true);
  assert_eq!(json_doc["data"]["js_target"]["audit_clean"], true);
  assert_eq!(json_doc["data"]["js_target"]["blocking_lint_error_count"], 0);
  assert_eq!(
    json_doc["data"]["js_target"]["unauthorized_js_host_boundary_expressions"],
    serde_json::json!([])
  );
  assert!(
    json_doc["data"]["js_target"]["allowed_js_host_boundary_count"]
      .as_u64()
      .is_some_and(|n| n >= 2),
    "expected authorized JS host boundary expressions across node + browser targets, got: {}",
    json_doc["data"]["js_target"]
  );
  assert!(
    json_doc["data"]["audit"]["findings"].as_array().is_some_and(|items| {
      items.iter().any(|item| {
        item["kind"] == "js-host-boundary"
          && item["remedy"]
            .as_str()
            .is_some_and(|r| r.contains("calcit js") && !r.contains("calcit js --typed-ir"))
      })
    }),
    "expected portable audit remedy referencing `calcit js` without `--typed-ir`, got: {}",
    json_doc["data"]["audit"]["findings"]
  );

  // Also verify `calcit <snapshot> js --check-only` succeeds on both target entries under CoreLint enforcement.
  let js_node_out = run_calcit(root.path(), &snapshot_path, &["js", "--check-only"]);
  assert!(
    js_node_out.status.success(),
    "expected `calcit js --check-only` on :default (:node) entry to succeed:\nstdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&js_node_out.stdout),
    String::from_utf8_lossy(&js_node_out.stderr)
  );
  let js_browser_out = run_calcit(root.path(), &snapshot_path, &["--entry", "browser", "js", "--check-only"]);
  assert!(
    js_browser_out.status.success(),
    "expected `calcit --entry browser js --check-only` on :browser entry to succeed:\nstdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&js_browser_out.stdout),
    String::from_utf8_lossy(&js_browser_out.stderr)
  );
}

#[test]
fn analyze_typed_ir_reports_optimization_stats_and_preserves_impure_bindings() {
  let root = tempfile::tempdir().expect("create temp workspace");
  let snapshot_path = root.path().join("calcit.cirru");
  let snapshot = r#"{} (:package |typed-ir-opt-cli)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.opt/main!) (:mode :native) (:reload-fn 'demo.opt/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    |demo.opt $ %{} :FileEntry
      :ns $ %{} :CodeEntry (:doc |)
        :code $ quote $ ns demo.opt
      :defs $ {}
        |counter $ %{} :CodeEntry (:doc |)
          :code $ quote $ defref counter 0
        |compute $ %{} :CodeEntry (:doc |)
          :code $ quote $ defn compute ()
            fn-type $ Fn (-> Number)
            let
                unused $ + 10 20
              if (= (+ 2 3) 5)
                + 40 2
                - 0 1
        |main! $ %{} :CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            fn-type $ Fn (-> Number) (:features :io :state)
            let
                _io $ println |side-effect
                _st $ reset! counter (compute)
              deref counter
"#;
  fs::write(&snapshot_path, snapshot).expect("write snapshot");

  let json_out = run_calcit(
    root.path(),
    &snapshot_path,
    &["analyze", "typed-ir", "--ns", "demo.opt", "--strict", "--format", "json"],
  );
  let json_stdout = String::from_utf8_lossy(&json_out.stdout);
  let json_stderr = String::from_utf8_lossy(&json_out.stderr);
  assert!(
    json_out.status.success(),
    "expected --strict JSON analyze typed-ir to succeed:\nstdout:\n{json_stdout}\nstderr:\n{json_stderr}"
  );
  let json_doc: serde_json::Value = serde_json::from_str(json_stdout.trim()).expect("parse JSON");
  assert_eq!(json_doc["data"]["core_lint"]["verified"], true);
  assert_eq!(json_doc["data"]["perceus"]["verified"], true);
  assert!(
    json_doc["data"]["optimization"]["folded_constants"].as_u64().unwrap_or(0) >= 3,
    "expected folded_constants >= 3, got: {}",
    json_doc["data"]["optimization"]
  );
  assert!(
    json_doc["data"]["optimization"]["eliminated_branches"].as_u64().unwrap_or(0) >= 1,
    "expected eliminated_branches >= 1, got: {}",
    json_doc["data"]["optimization"]
  );
  assert!(
    json_doc["data"]["optimization"]["eliminated_pure_lets"].as_u64().unwrap_or(0) >= 1,
    "expected eliminated_pure_lets >= 1, got: {}",
    json_doc["data"]["optimization"]
  );

  let edn_out = run_calcit(
    root.path(),
    &snapshot_path,
    &["analyze", "typed-ir", "--ns", "demo.opt", "--strict", "--format", "edn"],
  );
  let edn_stdout = String::from_utf8_lossy(&edn_out.stdout);
  assert!(edn_out.status.success(), "expected EDN analyze typed-ir to succeed");
  let edn_doc = cirru_edn::parse(edn_stdout.trim()).expect("parse EDN");
  assert_eq!(edn_doc, json_envelope_as_edn(&json_doc), "EDN/JSON equivalence");

  let human_out = run_calcit(
    root.path(),
    &snapshot_path,
    &["analyze", "typed-ir", "--ns", "demo.opt", "--strict"],
  );
  let human_stdout = String::from_utf8_lossy(&human_out.stdout);
  assert!(human_out.status.success(), "expected human analyze typed-ir to succeed");
  assert!(human_stdout.contains("## Typed IR Optimization"));
  assert!(human_stdout.contains("- folded constants:"));
  assert!(human_stdout.contains("- eliminated branches:"));
  assert!(human_stdout.contains("- eliminated pure lets:"));
}

#[test]
fn analyze_typed_ir_summary_only_passes_strict_with_edn_json_parity_and_human_digest() {
  let home = tempfile::tempdir().expect("create temp home");
  let snapshot = repo_root().join("examples/wasmcloud-http/calcit.cirru");

  let json_out = run_calcit(
    home.path(),
    &snapshot,
    &[
      "analyze",
      "typed-ir",
      "--ns",
      "app.main",
      "--strict",
      "--summary-only",
      "--format",
      "json",
    ],
  );
  let json_stdout = String::from_utf8_lossy(&json_out.stdout);
  let json_stderr = String::from_utf8_lossy(&json_out.stderr);
  assert!(
    json_out.status.success(),
    "expected --strict --summary-only JSON run to succeed:\nstdout:\n{json_stdout}\nstderr:\n{json_stderr}"
  );

  let json_doc: serde_json::Value =
    serde_json::from_str(json_stdout.trim()).expect("JSON stdout should parse as a single JSON document");
  assert_eq!(json_doc["schema_version"], 1);
  assert_eq!(json_doc["command"], "analyze.typed-ir");
  assert_eq!(json_doc["data"]["status"], "passed");
  assert_eq!(json_doc["data"]["portable_ready"], true);
  assert_eq!(json_doc["data"]["js_target_ready"], true);
  assert_eq!(json_doc["data"]["filters"]["ns"], "app.main");
  assert_eq!(json_doc["data"]["filters"]["strict"], true);
  assert_eq!(json_doc["data"]["filters"]["summary_only"], true);

  let total_defs = json_doc["data"]["summary"]["total_definitions"].as_u64().unwrap_or(0);
  assert!(total_defs >= 8, "expected >= 8 total definitions, got: {total_defs}");
  assert_eq!(json_doc["data"]["summary"]["portable_ready_definitions"], total_defs);
  assert_eq!(json_doc["data"]["summary"]["js_target_ready_definitions"], total_defs);
  assert_eq!(json_doc["data"]["summary"]["blockers"]["dynamic"], 0);
  assert_eq!(json_doc["data"]["summary"]["blockers"]["opaque"], 0);
  assert_eq!(json_doc["data"]["summary"]["blockers"]["js_ffi"], 0);
  assert_eq!(json_doc["data"]["summary"]["blockers"]["unauthorized_js_ffi"], 0);
  assert_eq!(json_doc["data"]["summary"]["blockers"]["wasm_import"], 0);
  assert_eq!(json_doc["data"]["summary"]["blockers"]["core_lint_errors"], 0);
  assert_eq!(json_doc["data"]["summary"]["blockers"]["core_lint_blocking_errors"], 0);
  assert_eq!(json_doc["data"]["summary"]["blockers"]["perceus_errors"], 0);
  assert_eq!(json_doc["data"]["perceus"]["verified"], true);
  assert_eq!(json_doc["data"]["perceus"]["error_count"], 0);
  assert!(json_doc["data"]["perceus"]["functions_analyzed"].as_u64().unwrap_or(0) >= 1);

  let edn_out = run_calcit(
    home.path(),
    &snapshot,
    &[
      "analyze",
      "typed-ir",
      "--ns",
      "app.main",
      "--strict",
      "--summary-only",
      "--format",
      "edn",
    ],
  );
  let edn_stdout = String::from_utf8_lossy(&edn_out.stdout);
  assert!(edn_out.status.success(), "expected --strict --summary-only EDN run to succeed");
  let edn_doc = cirru_edn::parse(edn_stdout.trim()).expect("EDN stdout should parse as a single Cirru EDN document");
  assert_eq!(
    edn_doc,
    json_envelope_as_edn(&json_doc),
    "summary-only EDN and JSON envelopes must be semantically equivalent"
  );

  let human_out = run_calcit(
    home.path(),
    &snapshot,
    &["analyze", "typed-ir", "--ns", "app.main", "--strict", "--summary-only"],
  );
  let human_stdout = String::from_utf8_lossy(&human_out.stdout);
  assert!(human_out.status.success(), "expected --strict --summary-only human run to succeed");
  assert!(human_stdout.contains("# Typed Core IR & Perceus RC Summary"));
  assert!(human_stdout.contains(&format!("- portable ready: true ({total_defs}/{total_defs} definitions)")));
  assert!(human_stdout.contains(&format!("- js target ready: true ({total_defs}/{total_defs} definitions)")));
  assert!(human_stdout.contains("## Blocker Counts"));
  assert!(human_stdout.contains("## Optimization & Perceus RC Reuse"));
  assert!(!human_stdout.contains("rerun without `--summary-only`"));
}

#[test]
fn analyze_typed_ir_summary_only_omits_details_preserves_counts_and_strict_exit_code() {
  let root = tempfile::tempdir().expect("create temp workspace");
  let snapshot_path = root.path().join("calcit.cirru");
  let snapshot = r#"{} (:package |typed-ir-summary-dynamic-cli)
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
        'pure-ok $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn pure-ok (x) (&+ x 1)
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () (pure-ok 1)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.bad
"#;
  fs::write(&snapshot_path, snapshot).expect("write temp snapshot");

  let json_out = run_calcit(
    root.path(),
    &snapshot_path,
    &["analyze", "typed-ir", "--summary-only", "--format", "json"],
  );
  let json_stdout = String::from_utf8_lossy(&json_out.stdout);
  assert!(json_out.status.success(), "non-strict --summary-only should exit 0");
  let json_doc: serde_json::Value = serde_json::from_str(json_stdout.trim()).expect("parse JSON");
  assert_eq!(json_doc["data"]["status"], "failed");
  assert_eq!(json_doc["data"]["portable_ready"], false);
  assert_eq!(json_doc["data"]["js_target_ready"], false);
  assert_eq!(json_doc["data"]["filters"]["summary_only"], true);
  assert_eq!(json_doc["data"]["summary"]["total_definitions"], 3);
  assert_eq!(json_doc["data"]["summary"]["portable_ready_definitions"], 2);
  assert_eq!(json_doc["data"]["summary"]["js_target_ready_definitions"], 2);
  assert!(json_doc["data"]["summary"]["blockers"]["dynamic"].as_u64().unwrap_or(0) >= 1);
  assert!(json_doc["data"]["summary"]["blockers"]["core_lint_errors"].as_u64().unwrap_or(0) >= 1);
  assert_eq!(json_doc["data"]["audit"]["dynamic_expressions"], serde_json::json!([]));
  assert_eq!(json_doc["data"]["audit"]["opaque_expressions"], serde_json::json!([]));
  assert_eq!(json_doc["data"]["audit"]["js_host_boundary_expressions"], serde_json::json!([]));
  assert_eq!(json_doc["data"]["audit"]["findings"], serde_json::json!([]));
  assert_eq!(json_doc["data"]["js_target"]["dynamic_expressions"], serde_json::json!([]));
  assert_eq!(json_doc["data"]["js_target"]["findings"], serde_json::json!([]));
  assert_eq!(json_doc["data"]["core_lint"]["errors"], serde_json::json!([]));
  assert_eq!(json_doc["data"]["perceus"]["errors"], serde_json::json!([]));
  assert!(json_doc["data"]["audit"]["findings_count"].as_u64().unwrap_or(0) >= 1);
  assert!(json_doc["data"]["core_lint"]["error_count"].as_u64().unwrap_or(0) >= 1);

  let edn_out = run_calcit(
    root.path(),
    &snapshot_path,
    &["analyze", "typed-ir", "--summary-only", "--format", "edn"],
  );
  let edn_stdout = String::from_utf8_lossy(&edn_out.stdout);
  assert!(edn_out.status.success(), "non-strict --summary-only EDN should exit 0");
  let edn_doc = cirru_edn::parse(edn_stdout.trim()).expect("parse EDN");
  assert_eq!(
    edn_doc,
    json_envelope_as_edn(&json_doc),
    "failing summary-only EDN and JSON envelopes must be semantically equivalent"
  );

  let human_out = run_calcit(root.path(), &snapshot_path, &["analyze", "typed-ir", "--summary-only"]);
  let human_stdout = String::from_utf8_lossy(&human_out.stdout);
  assert!(human_out.status.success(), "non-strict --summary-only human should exit 0");
  assert!(human_stdout.contains("- portable ready: false (2/3 definitions)"));
  assert!(human_stdout.contains("- js target ready: false (2/3 definitions)"));
  assert!(human_stdout.contains("rerun without `--summary-only`"));
  assert!(
    !human_stdout.contains("demo.bad/bad-dyn"),
    "human --summary-only must omit per-definition details:\n{human_stdout}"
  );

  let strict_json = run_calcit(
    root.path(),
    &snapshot_path,
    &["analyze", "typed-ir", "--strict", "--summary-only", "--format", "json"],
  );
  let strict_stdout = String::from_utf8_lossy(&strict_json.stdout);
  let strict_stderr = String::from_utf8_lossy(&strict_json.stderr);
  assert!(
    !strict_json.status.success(),
    "with --strict --summary-only, dynamic snapshot must exit non-zero:\nstdout:\n{strict_stdout}\nstderr:\n{strict_stderr}"
  );
  let strict_doc: serde_json::Value =
    serde_json::from_str(strict_stdout.trim()).expect("--strict --summary-only must still emit single valid JSON");
  assert_eq!(strict_doc["data"]["filters"]["strict"], true);
  assert_eq!(strict_doc["data"]["filters"]["summary_only"], true);
  assert_eq!(strict_doc["data"]["audit"]["findings"], serde_json::json!([]));
  assert!(strict_stderr.contains("Typed Core IR strict audit failed"));
}

#[test]
fn analyze_typed_ir_summary_only_distinguishes_portable_vs_js_target_ready_counts() {
  let root = tempfile::tempdir().expect("create temp workspace");
  let snapshot_path = root.path().join("calcit.cirru");
  let snapshot = r#"{} (:package |typed-ir-summary-js-ffi-cli)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.ffi/main!) (:mode :js) (:reload-fn 'demo.ffi/main!) (:target :node)
      :feature-policy $ {} (:dynamic :error) (:js-ffi :error)
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.ffi
    %{} 'FileEntry
      :defs $ {}
        'CanvasHost $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defexternal CanvasHost (:target :node)
            :width 'Number
            .measure $ Fn CanvasHost (-> Number)
          :examples $ []
          :schema $ quote Trait
        'read-canvas-width $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn read-canvas-width (raw)
            match (try-js-cast raw CanvasHost)
              (:some host) (&+ (.-width host) (.measure host))
              (:none) 0
          :examples $ []
          :schema $ quote $ Fn JsObject (-> Number) (:features :js-ffi)
        'pure-total $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn pure-total (a b) (&+ a b)
          :examples $ []
          :schema $ quote $ Fn Number Number (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () (pure-total 10 20)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.ffi
"#;
  fs::write(&snapshot_path, snapshot).expect("write temp snapshot");

  let json_out = run_calcit(
    root.path(),
    &snapshot_path,
    &["analyze", "typed-ir", "--summary-only", "--format", "json"],
  );
  let json_stdout = String::from_utf8_lossy(&json_out.stdout);
  assert!(json_out.status.success());
  let json_doc: serde_json::Value = serde_json::from_str(json_stdout.trim()).expect("parse JSON");
  assert_eq!(json_doc["data"]["portable_ready"], false);
  assert_eq!(json_doc["data"]["js_target_ready"], true);

  let total = json_doc["data"]["summary"]["total_definitions"].as_u64().unwrap_or(0);
  let portable_ready = json_doc["data"]["summary"]["portable_ready_definitions"].as_u64().unwrap_or(0);
  let js_ready = json_doc["data"]["summary"]["js_target_ready_definitions"].as_u64().unwrap_or(0);
  assert!(total >= 3, "expected >= 3 definitions, got: {total}");
  assert_eq!(portable_ready, total - 1, "only read-canvas-width blocks portable static core");
  assert_eq!(js_ready, total, "authorized :js-ffi adapter should be js-target-ready");
  assert_eq!(json_doc["data"]["summary"]["blockers"]["dynamic"], 0);
  assert_eq!(json_doc["data"]["summary"]["blockers"]["opaque"], 0);
  assert_eq!(json_doc["data"]["summary"]["blockers"]["js_ffi"], 1);
  assert_eq!(json_doc["data"]["summary"]["blockers"]["unauthorized_js_ffi"], 0);
  assert_eq!(json_doc["data"]["audit"]["js_host_boundary_expressions"], serde_json::json!([]));
  assert_eq!(json_doc["data"]["audit"]["findings"], serde_json::json!([]));

  let strict_out = run_calcit(
    root.path(),
    &snapshot_path,
    &["analyze", "typed-ir", "--strict", "--summary-only", "--format", "edn"],
  );
  assert!(
    !strict_out.status.success(),
    "authorized :js-ffi adapter must still fail --strict --summary-only because portable_ready is false"
  );
  let strict_edn = cirru_edn::parse(String::from_utf8_lossy(&strict_out.stdout).trim())
    .expect("failing --strict --summary-only EDN should still parse");
  assert!(matches!(strict_edn, Edn::Map(_)));
}

#[test]
fn generic_unsafe_coerce_passes_native_js_and_typed_ir_checks() {
  let root = tempfile::tempdir().expect("create temp workspace");
  let snapshot_path = root.path().join("calcit.cirru");
  let snapshot = r#"{} (:package |generic-unsafe-coerce-cli)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.app/main!) (:mode :js) (:reload-fn 'demo.app/reload!) (:target :node)
      :feature-policy $ {} (:dynamic :error)
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'demo.cache $ %{} 'FileEntry
      :defs $ {}
        'StateValue $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct StateValue (:tag String)
          :examples $ []
          :schema $ quote StructDef
        'restore-value $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn restore-value (raw)
            unsafe-coerce raw Value
          :examples $ []
          :schema $ quote $ Fn StateValue (-> Value) (:generics Value) (:features :erased-cache) (:open :decode)
        'restore-quoted $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn restore-quoted (raw)
            unsafe-coerce raw 'Value
          :examples $ []
          :schema $ quote $ Fn StateValue (-> Value) (:generics Value) (:features :erased-cache) (:open :decode)
        'restore-list $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn restore-list (raw)
            unsafe-coerce raw (List Value)
          :examples $ []
          :schema $ quote $ Fn StateValue (-> (List Value)) (:generics Value) (:features :erased-cache) (:open :decode)
        'restore-option $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn restore-option (raw)
            unsafe-coerce raw (Option Value)
          :examples $ []
          :schema $ quote $ Fn StateValue (-> (Option Value)) (:generics Value) (:features :erased-cache) (:open :decode)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.cache
    'demo.open $ %{} 'FileEntry
      :defs $ {}
        'restore-open $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn restore-open (raw)
            unsafe-coerce raw Value
          :examples $ []
          :schema $ quote $ Fn Dynamic (-> Value) (:generics Value) (:features :erased-cache) (:open :decode)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.open
    'demo.app $ %{} 'FileEntry
      :defs $ {}
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                raw $ cache/StateValue :tag |ok
                _a $ assert-type (cache/restore-value raw) Number
                _b $ assert-type (cache/restore-quoted raw) String
                _c $ assert-type (cache/restore-list raw) (List Number)
                _d $ assert-type (cache/restore-option raw) (Option Number)
              , &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'reload! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.app
          :require $ demo.cache :as cache
"#;
  fs::write(&snapshot_path, snapshot).expect("write temp snapshot");

  let native_check = run_calcit(root.path(), &snapshot_path, &["--check-only"]);
  assert!(
    native_check.status.success(),
    "expected calcit --check-only to pass:\nstdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&native_check.stdout),
    String::from_utf8_lossy(&native_check.stderr),
  );

  let js_check = run_calcit(root.path(), &snapshot_path, &["js", "--check-only"]);
  assert!(
    js_check.status.success(),
    "expected calcit js --check-only to pass:\nstdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&js_check.stdout),
    String::from_utf8_lossy(&js_check.stderr),
  );

  // Caller namespace (no unsafe-coerce itself) passes strict portable Typed Core IR audit.
  let app_strict = run_calcit(
    root.path(),
    &snapshot_path,
    &["analyze", "typed-ir", "--ns", "demo.app", "--strict", "--format", "json"],
  );
  assert!(
    app_strict.status.success(),
    "expected analyze typed-ir --ns demo.app --strict to pass:\nstdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&app_strict.stdout),
    String::from_utf8_lossy(&app_strict.stderr),
  );
  let app_doc: serde_json::Value = serde_json::from_str(String::from_utf8_lossy(&app_strict.stdout).trim()).expect("parse app JSON");
  assert_eq!(app_doc["data"]["portable_ready"], true);
  assert_eq!(app_doc["data"]["js_target_ready"], true);

  // Adapter namespace with `:features :erased-cache` unsafe-coerce is JS-target ready with zero blocking lint errors.
  let cache_audit = run_calcit(
    root.path(),
    &snapshot_path,
    &["analyze", "typed-ir", "--ns", "demo.cache", "--format", "json"],
  );
  assert!(
    cache_audit.status.success(),
    "expected analyze typed-ir --ns demo.cache to succeed:\nstdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&cache_audit.stdout),
    String::from_utf8_lossy(&cache_audit.stderr),
  );
  let cache_doc: serde_json::Value =
    serde_json::from_str(String::from_utf8_lossy(&cache_audit.stdout).trim()).expect("parse cache JSON");
  assert_eq!(cache_doc["data"]["js_target_ready"], true);
  assert_eq!(cache_doc["data"]["js_target"]["blocking_lint_error_count"], 0);
  assert_eq!(
    cache_doc["data"]["core_lint"]["blocking_error_count"], 0,
    "unexpected blocking core_lint errors: {}",
    cache_doc["data"]["core_lint"]["errors"]
  );

  // Open Dynamic `:erased-cache` + `(:open :decode)` generic adapter is also JS-target ready.
  let open_audit = run_calcit(
    root.path(),
    &snapshot_path,
    &["analyze", "typed-ir", "--ns", "demo.open", "--format", "json"],
  );
  assert!(
    open_audit.status.success(),
    "expected analyze typed-ir --ns demo.open to succeed:\nstdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&open_audit.stdout),
    String::from_utf8_lossy(&open_audit.stderr),
  );
  let open_doc: serde_json::Value = serde_json::from_str(String::from_utf8_lossy(&open_audit.stdout).trim()).expect("parse open JSON");
  assert_eq!(open_doc["data"]["js_target_ready"], true);
  assert_eq!(open_doc["data"]["js_target"]["blocking_lint_error_count"], 0);
}

#[test]
fn generic_unsafe_coerce_rejects_invalid_and_mismatched_targets_cli() {
  let root = tempfile::tempdir().expect("create temp workspace");
  let snapshot_path = root.path().join("calcit.cirru");
  let bad_non_generic = r#"{} (:package |generic-unsafe-coerce-bad-cli)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.bad/main!) (:mode :js) (:reload-fn 'demo.bad/reload!) (:target :node)
      :feature-policy $ {} (:dynamic :error)
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'demo.bad $ %{} 'FileEntry
      :defs $ {}
        'StateValue $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct StateValue (:tag String)
          :examples $ []
          :schema $ quote Struct
        'bad-target $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn bad-target (raw)
            unsafe-coerce raw Value
          :examples $ []
          :schema $ quote $ Fn StateValue (-> Number) (:features :erased-cache)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                _ $ bad-target (StateValue :tag |x)
              , &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'reload! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.bad
"#;
  fs::write(&snapshot_path, bad_non_generic).expect("write bad non-generic snapshot");

  let js_bad = run_calcit(root.path(), &snapshot_path, &["js", "--check-only"]);
  assert!(
    !js_bad.status.success(),
    "undeclared unsafe-coerce target in non-generic function must fail js --check-only"
  );

  let bad_mismatched_generic = r#"{} (:package |generic-unsafe-coerce-mismatch-cli)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.bad/main!) (:mode :js) (:reload-fn 'demo.bad/reload!) (:target :node)
      :feature-policy $ {} (:dynamic :error)
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'demo.bad $ %{} 'FileEntry
      :defs $ {}
        'StateValue $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct StateValue (:tag String)
          :examples $ []
          :schema $ quote Struct
        'wrong-var $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn wrong-var (raw _other)
            unsafe-coerce raw B
          :examples $ []
          :schema $ quote $ Fn StateValue B (-> A) (:generics A B) (:features :erased-cache)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                _ $ assert-type (wrong-var (StateValue :tag |x) |s) Number
              , &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'reload! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.bad
"#;
  fs::write(&snapshot_path, bad_mismatched_generic).expect("write bad mismatched generic snapshot");

  let js_mismatch = run_calcit(root.path(), &snapshot_path, &["js", "--check-only"]);
  assert!(
    !js_mismatch.status.success(),
    "mismatched generic type variable in unsafe-coerce must fail js --check-only"
  );
}
