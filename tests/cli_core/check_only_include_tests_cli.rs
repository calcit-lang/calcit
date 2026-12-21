use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn run_calcit(home: &Path, args: &[&str]) -> Output {
  Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("HOME", home)
    .env("NO_COLOR", "1")
    .args(["--tips-level", "none"])
    .args(args)
    .output()
    .expect("Calcit CLI should run")
}

/// Valid definition bodies, but a `:js`-tagged attached `:tests` block contains a bare `nil` literal
/// (`E_NIL_LITERAL_FORBIDDEN`), and a native attached `:tests` block contains a type mismatch.
const BROKEN_ATTACHED_TESTS_SNAPSHOT: &str = r#"{} (:package |include-tests-broken)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.main/main!) (:mode :native) (:reload-fn 'demo.main/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'demo.main $ %{} 'FileEntry
      :defs $ {}
        'add $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn add (a b) (&+ a b)
          :examples $ []
          :schema $ quote $ Fn Number Number (-> Number)
          :tests $ []
            %{} 'TestEntry (:name |valid-native-case)
              :code $ quote $ assert= 5 (add 2 3)
              :tags $ #{} :unit
            %{} 'TestEntry (:name |stale-js-nil-case)
              :code $ quote $ let ((x nil)) (assert= 5 (add 2 3))
              :tags $ #{} :js
            %{} 'TestEntry (:name |broken-type-case)
              :code $ quote $ assert= 5 (add 2 |oops)
              :tags $ #{} :unit
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.main
"#;

/// Multi-entry project (`default` native + `client` browser JS) with valid native and `:js`/`:browser`/`:js-ffi`
/// attached `:tests` blocks, plus a JS-only external-object trait helper exercised by a `:js`-tagged test.
const MULTI_ENTRY_VALID_TESTS_SNAPSHOT: &str = r#"{} (:package |include-tests-valid)
  :entries $ {}
    :default
      {} (:description |) (:init-fn 'demo.main/main!) (:mode :native) (:target :native) (:reload-fn 'demo.main/main!)
        :feature-policy $ {}
        :modules $ []
        :type-slots $ {}
    :client
      {} (:description |) (:init-fn 'demo.client/client-main!) (:mode :js) (:target :browser) (:reload-fn 'demo.client/client-main!)
        :feature-policy $ {}
        :modules $ []
        :type-slots $ {}
  :files $ {}
    'demo.main $ %{} 'FileEntry
      :defs $ {}
        'add $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn add (a b) (&+ a b)
          :examples $ []
          :schema $ quote $ Fn Number Number (-> Number)
          :tests $ []
            %{} 'TestEntry (:name |native-sum)
              :code $ quote $ assert= 5 (add 2 3)
              :tags $ #{} :unit :native
            %{} 'TestEntry (:name |js-sum)
              :code $ quote $ assert= 9 (add 4 5)
              :tags $ #{} :js
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let ((_ (add 1 2))) &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.main
    'demo.client $ %{} 'FileEntry
      :defs $ {}
        'BrowserHost $ %{} 'CodeEntry (:doc |)
          :code $ quote
            deftrait BrowserHost
              .title $ Fn BrowserHost (-> String)
          :examples $ []
          :ffi $ {} (:backend :js) (:kind :external-object) (:target :browser)
        'read-title $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn read-title (host) (host .title)
          :examples $ []
          :schema $ quote $ Fn demo.client/BrowserHost (-> String) (:features :js-ffi)
          :tests $ []
            %{} 'TestEntry (:name |browser-helper-signature)
              :code $ quote $ let ((f read-title)) &unit
              :tags $ #{} :browser
        'client-main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn client-main! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.client
"#;

#[test]
fn check_only_include_tests_catches_broken_js_and_native_tests_while_default_skips() {
  let root = tempfile::tempdir().expect("create temp workspace");
  let snapshot = root.path().join("calcit.cirru");
  fs::write(&snapshot, BROKEN_ATTACHED_TESTS_SNAPSHOT).expect("write fixture");
  let snap_str = snapshot.to_str().expect("utf-8 path");

  // Without --include-tests, `--check-only --all-defs` passes because definition bodies are valid.
  let without = run_calcit(root.path(), &["--check-only", "--all-defs", "--format", "json", snap_str]);
  assert!(
    without.status.success(),
    "--check-only --all-defs without --include-tests should pass:\nstdout={}\nstderr={}",
    String::from_utf8_lossy(&without.stdout),
    String::from_utf8_lossy(&without.stderr)
  );
  let without_json: serde_json::Value = serde_json::from_slice(&without.stdout).expect("valid JSON");
  assert_eq!(without_json["data"]["status"], "passed");
  assert!(without_json["data"].get("include_tests").is_none());

  // With --include-tests, `--check-only --all-defs --include-tests` fails cleanly with both test diagnostics.
  let with_json_out = run_calcit(
    root.path(),
    &["--check-only", "--all-defs", "--include-tests", "--format", "json", snap_str],
  );
  assert!(
    !with_json_out.status.success(),
    "--check-only --all-defs --include-tests must fail on broken attached tests:\nstdout={}\nstderr={}",
    String::from_utf8_lossy(&with_json_out.stdout),
    String::from_utf8_lossy(&with_json_out.stderr)
  );
  let json: serde_json::Value = serde_json::from_slice(&with_json_out.stdout).expect("single valid JSON document");
  assert_eq!(json["schema_version"], 1);
  assert_eq!(json["command"], "check-only");
  assert_eq!(json["data"]["status"], "failed");
  assert_eq!(json["data"]["include_tests"], true);
  assert_eq!(json["data"]["summary"]["failed"], 2);

  let defs = json["data"]["definitions"].as_array().expect("definitions array");
  let valid_test = defs
    .iter()
    .find(|d| d["definition"] == "demo.main/add#valid-native-case")
    .expect("valid test row present");
  assert_eq!(valid_test["status"], "passed");

  let nil_test = defs
    .iter()
    .find(|d| d["definition"] == "demo.main/add#stale-js-nil-case")
    .expect("stale js nil test row present");
  assert_eq!(nil_test["status"], "failed");
  let nil_diags = nil_test["diagnostics"].as_array().expect("diagnostics array");
  assert!(
    nil_diags.iter().any(|d| d["code"] == "E_NIL_LITERAL_FORBIDDEN"),
    "expected E_NIL_LITERAL_FORBIDDEN in stale-js-nil-case diagnostics, got: {nil_test}"
  );

  let type_test = defs
    .iter()
    .find(|d| d["definition"] == "demo.main/add#broken-type-case")
    .expect("broken type test row present");
  assert_eq!(type_test["status"], "failed");
  assert!(
    !type_test["diagnostics"].as_array().expect("diagnostics array").is_empty(),
    "expected diagnostic for broken-type-case"
  );

  // Plain `--check-only --include-tests` (without --all-defs) must also fail cleanly with clear test IDs.
  let plain_out = run_calcit(root.path(), &["--check-only", "--include-tests", snap_str]);
  assert!(!plain_out.status.success(), "plain --check-only --include-tests must fail");
  let plain_stderr = String::from_utf8_lossy(&plain_out.stderr);
  assert!(
    plain_stderr.contains("demo.main/add#stale-js-nil-case") && plain_stderr.contains("E_NIL_LITERAL_FORBIDDEN"),
    "expected clear test diagnostic in stderr, got:\n{plain_stderr}"
  );
}

#[test]
fn check_only_include_tests_passes_valid_native_and_js_tests_and_isolates_disk_cache() {
  let root = tempfile::tempdir().expect("create temp workspace");
  let snapshot = root.path().join("calcit.cirru");
  fs::write(&snapshot, MULTI_ENTRY_VALID_TESTS_SNAPSHOT).expect("write fixture");
  let snap_str = snapshot.to_str().expect("utf-8 path");

  let output = run_calcit(
    root.path(),
    &["--check-only", "--all-defs", "--include-tests", "--format", "json", snap_str],
  );
  assert!(
    output.status.success(),
    "valid multi-entry native + js attached tests must pass:\nstdout={}\nstderr={}",
    String::from_utf8_lossy(&output.stdout),
    String::from_utf8_lossy(&output.stderr)
  );
  let json: serde_json::Value = serde_json::from_slice(&output.stdout).expect("single valid JSON document");
  assert_eq!(json["data"]["status"], "passed");
  assert_eq!(json["data"]["include_tests"], true);
  assert_eq!(json["data"]["summary"]["failed"], 0);

  let defs = json["data"]["definitions"].as_array().expect("definitions array");
  for expected_id in [
    "demo.main/add#native-sum",
    "demo.main/add#js-sum",
    "demo.client/read-title#browser-helper-signature",
  ] {
    let row = defs
      .iter()
      .find(|d| d["definition"] == expected_id)
      .unwrap_or_else(|| panic!("missing test row `{expected_id}` in {defs:?}"));
    assert_eq!(row["status"], "passed", "test `{expected_id}` should pass");
  }

  // Verify synthetic `&calcit:check-test:*` wrappers never leak into proj-prep disk cache files.
  let cache_dir = root.path().join(".calcit").join("preprocess-cache");
  if cache_dir.is_dir() {
    for entry in fs::read_dir(&cache_dir).expect("read preprocess-cache dir") {
      let path = entry.expect("dir entry").path();
      if path.is_file() {
        let bytes = fs::read(&path).expect("read cache file");
        let text = String::from_utf8_lossy(&bytes);
        assert!(
          !text.contains("&calcit:check-test:"),
          "synthetic test wrapper leaked into disk cache file {}",
          path.display()
        );
      }
    }
  }

  // Plain `--check-only --include-tests` should also pass cleanly.
  let plain = run_calcit(root.path(), &["--check-only", "--include-tests", snap_str]);
  assert!(
    plain.status.success(),
    "plain --check-only --include-tests should pass:\nstdout={}\nstderr={}",
    String::from_utf8_lossy(&plain.stdout),
    String::from_utf8_lossy(&plain.stderr)
  );
}

#[test]
fn check_only_include_tests_rejects_invalid_flag_combinations() {
  let root = tempfile::tempdir().expect("create temp workspace");
  let snapshot = root.path().join("calcit.cirru");
  fs::write(&snapshot, MULTI_ENTRY_VALID_TESTS_SNAPSHOT).expect("write fixture");
  let snap_str = snapshot.to_str().expect("utf-8 path");

  // --include-tests without --check-only must fail.
  let no_check_only = run_calcit(root.path(), &["--include-tests", snap_str]);
  assert!(!no_check_only.status.success());
  assert!(
    String::from_utf8_lossy(&no_check_only.stderr).contains("--include-tests"),
    "stderr={}",
    String::from_utf8_lossy(&no_check_only.stderr)
  );

  // --check-only --incremental --include-tests must fail.
  let incremental = run_calcit(root.path(), &["--check-only", "--incremental", "--include-tests", snap_str]);
  assert!(!incremental.status.success());
  assert!(
    String::from_utf8_lossy(&incremental.stderr).contains("--incremental"),
    "stderr={}",
    String::from_utf8_lossy(&incremental.stderr)
  );
}
