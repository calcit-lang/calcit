use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn node_available() -> bool {
  Command::new("node").arg("--version").output().is_ok_and(|out| out.status.success())
}

fn run_calcit_test(home: &Path, snapshot: &Path, extra_args: &[&str]) -> Output {
  Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("HOME", home)
    .env("NO_COLOR", "1")
    .args(["--tips-level", "none"])
    .arg(snapshot)
    .arg("test")
    .args(extra_args)
    .output()
    .expect("Calcit CLI should run")
}

const CROSS_BACKEND_FIXTURE: &str = r#"{} (:package |test-backend-demo)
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
            %{} 'TestEntry (:name |portable-sum)
              :code $ quote $ assert= 5 (add 2 3)
              :tags $ #{} :unit :portable
            %{} 'TestEntry (:name |expected-trap)
              :code $ quote $ raise |boom-demo
              :tags $ #{} :unit :trap
              :expect-trap |boom-demo
            %{} 'TestEntry (:name |native-only-case)
              :code $ quote $ assert= 7 (add 3 4)
              :tags $ #{} :unit :native-only
            %{} 'TestEntry (:name |wasm-only-case)
              :code $ quote $ assert= 9 (add 4 5)
              :tags $ #{} :unit :wasm-only
            %{} 'TestEntry (:name |js-ffi-case)
              :code $ quote $ assert= 11 (add 5 6)
              :tags $ #{} :unit :js-ffi
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.main
"#;

const FAILING_FIXTURE: &str = r#"{} (:package |test-backend-fail)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.fail/main!) (:mode :native) (:reload-fn 'demo.fail/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'demo.fail $ %{} 'FileEntry
      :defs $ {}
        'broken $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn broken () 1
          :examples $ []
          :schema $ quote $ Fn (-> Number)
          :tests $ []
            %{} 'TestEntry (:name |assertion-fails)
              :code $ quote $ assert= 2 (broken)
              :tags $ #{} :unit
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.fail
"#;

#[test]
fn test_backend_native_default_parity_and_ns_def_filters() {
  let root = tempfile::tempdir().expect("create temp workspace");
  let snapshot = root.path().join("calcit.cirru");
  fs::write(&snapshot, CROSS_BACKEND_FIXTURE).expect("write fixture");

  let output = run_calcit_test(
    root.path(),
    &snapshot,
    &[
      "--ns",
      "demo.main",
      "--def",
      "add",
      "--tag",
      "portable",
      "--require-match",
      "--format",
      "json",
    ],
  );
  assert!(
    output.status.success(),
    "default native test failed:\nstdout={}\nstderr={}",
    String::from_utf8_lossy(&output.stdout),
    String::from_utf8_lossy(&output.stderr)
  );
  let json: serde_json::Value = serde_json::from_slice(&output.stdout).expect("valid JSON envelope");
  assert_eq!(json["schema_version"], 1);
  assert_eq!(json["command"], "test");
  assert_eq!(json["backend"], "native");
  assert_eq!(json["selected"], 1);
  assert_eq!(json["executed"], 1);
  assert_eq!(json["passed"], 1);
  assert_eq!(json["failed"], 0);
  assert_eq!(json["skipped"], 0);
  assert_eq!(json["backends"].as_array().map(Vec::len), Some(1));
  assert_eq!(json["backends"][0]["backend"], "native");

  // Zero-match with --require-match must exit non-zero.
  let empty = run_calcit_test(
    root.path(),
    &snapshot,
    &["--tag", "nonexistent", "--require-match", "--format", "json"],
  );
  assert!(!empty.status.success(), "zero matched tests under --require-match must fail");

  // Unknown backend value must fail cleanly.
  let bad_backend = run_calcit_test(root.path(), &snapshot, &["--backend", "bogus"]);
  assert!(!bad_backend.status.success(), "unknown --backend must fail");
  assert!(
    String::from_utf8_lossy(&bad_backend.stderr).contains("Unsupported --backend 'bogus'"),
    "stderr={}",
    String::from_utf8_lossy(&bad_backend.stderr)
  );
}

#[test]
fn test_backend_js_runs_tests_and_classifies_skips() {
  if !node_available() {
    return;
  }
  let root = tempfile::tempdir().expect("create temp workspace");
  let snapshot = root.path().join("calcit.cirru");
  fs::write(&snapshot, CROSS_BACKEND_FIXTURE).expect("write fixture");

  let output = run_calcit_test(root.path(), &snapshot, &["--backend", "js", "--require-match", "--format", "json"]);
  assert!(
    output.status.success(),
    "js backend test failed:\nstdout={}\nstderr={}",
    String::from_utf8_lossy(&output.stdout),
    String::from_utf8_lossy(&output.stderr)
  );
  let json: serde_json::Value = serde_json::from_slice(&output.stdout).expect("valid JSON envelope");
  assert_eq!(json["backend"], "js");
  assert_eq!(json["selected"], 5);
  // portable-sum, expected-trap, js-ffi-case execute on js; native-only-case & wasm-only-case are skipped.
  assert_eq!(json["executed"], 3);
  assert_eq!(json["passed"], 3);
  assert_eq!(json["failed"], 0);
  assert_eq!(json["skipped"], 2);

  let rows = json["tests"].as_array().expect("tests array");
  assert_eq!(rows.len(), 5);
  let skipped_rows: Vec<&serde_json::Value> = rows.iter().filter(|r| r["status"] == "skipped").collect();
  assert_eq!(skipped_rows.len(), 2);
  assert!(skipped_rows.iter().all(|r| r["skip_reason"].as_str().is_some()));

  // Failing assertion on JS must return non-zero exit code.
  let fail_snapshot = root.path().join("fail.cirru");
  fs::write(&fail_snapshot, FAILING_FIXTURE).expect("write failing fixture");
  let fail_out = run_calcit_test(root.path(), &fail_snapshot, &["--backend", "js", "--format", "json"]);
  assert!(!fail_out.status.success(), "failing JS test must exit non-zero");
  let fail_json: serde_json::Value = serde_json::from_slice(&fail_out.stdout).expect("valid JSON envelope on failure");
  assert_eq!(fail_json["failed"], 1);
  assert_eq!(fail_json["passed"], 0);
}

#[cfg(feature = "wasm")]
#[test]
fn test_backend_wasm_runs_perceus_tests_and_classifies_skips() {
  if !node_available() {
    return;
  }
  let root = tempfile::tempdir().expect("create temp workspace");
  let snapshot = root.path().join("calcit.cirru");
  fs::write(&snapshot, CROSS_BACKEND_FIXTURE).expect("write fixture");

  let output = run_calcit_test(
    root.path(),
    &snapshot,
    &["--backend", "wasm", "--require-match", "--format", "json"],
  );
  assert!(
    output.status.success(),
    "wasm backend test failed:\nstdout={}\nstderr={}",
    String::from_utf8_lossy(&output.stdout),
    String::from_utf8_lossy(&output.stderr)
  );
  let json: serde_json::Value = serde_json::from_slice(&output.stdout).expect("valid JSON envelope");
  assert_eq!(json["backend"], "wasm");
  assert_eq!(json["selected"], 5);
  // portable-sum, expected-trap, wasm-only-case execute on wasm; native-only-case & js-ffi-case are skipped.
  assert_eq!(json["executed"], 3);
  assert_eq!(json["passed"], 3);
  assert_eq!(json["failed"], 0);
  assert_eq!(json["skipped"], 2);

  let rows = json["tests"].as_array().expect("tests array");
  let js_ffi_row = rows
    .iter()
    .find(|r| r["id"] == "demo.main/add#js-ffi-case")
    .expect("js-ffi row present");
  assert_eq!(js_ffi_row["status"], "skipped");
  assert!(
    js_ffi_row["skip_reason"].as_str().is_some_and(|s| s.contains(":js-ffi")),
    "expected :js-ffi skip reason, got {js_ffi_row}"
  );

  // Failing assertion on WASM must return non-zero exit code.
  let fail_snapshot = root.path().join("fail.cirru");
  fs::write(&fail_snapshot, FAILING_FIXTURE).expect("write failing fixture");
  let fail_out = run_calcit_test(root.path(), &fail_snapshot, &["--backend", "wasm", "--format", "json"]);
  assert!(!fail_out.status.success(), "failing WASM test must exit non-zero");
  let fail_json: serde_json::Value = serde_json::from_slice(&fail_out.stdout).expect("valid JSON envelope on failure");
  assert_eq!(fail_json["failed"], 1);
  assert_eq!(fail_json["passed"], 0);
}

#[cfg(feature = "wasm")]
#[test]
fn test_backend_all_edn_and_json_envelope_parity() {
  if !node_available() {
    return;
  }
  let root = tempfile::tempdir().expect("create temp workspace");
  let snapshot = root.path().join("calcit.cirru");
  fs::write(&snapshot, CROSS_BACKEND_FIXTURE).expect("write fixture");

  let json_out = run_calcit_test(root.path(), &snapshot, &["--backend", "all", "--require-match", "--format", "json"]);
  assert!(
    json_out.status.success(),
    "all-backend JSON run failed:\nstdout={}\nstderr={}",
    String::from_utf8_lossy(&json_out.stdout),
    String::from_utf8_lossy(&json_out.stderr)
  );
  let json: serde_json::Value = serde_json::from_slice(&json_out.stdout).expect("single valid JSON document");
  assert_eq!(json["schema_version"], 1);
  assert_eq!(json["command"], "test");
  assert_eq!(json["backend"], "all");
  assert_eq!(json["selected"], 5);
  // Across 3 backends x 5 tests = 15:
  // native: 3 passed (portable, trap, native-only), 2 skipped (wasm-only, js-ffi)
  // js:     3 passed (portable, trap, js-ffi), 2 skipped (native-only, wasm-only)
  // wasm:   3 passed (portable, trap, wasm-only), 2 skipped (native-only, js-ffi)
  assert_eq!(json["executed"], 9);
  assert_eq!(json["passed"], 9);
  assert_eq!(json["failed"], 0);
  assert_eq!(json["skipped"], 6);

  let backends = json["backends"].as_array().expect("backends array");
  assert_eq!(backends.len(), 3);
  assert_eq!(backends[0]["backend"], "native");
  assert_eq!(backends[0]["passed"], 3);
  assert_eq!(backends[0]["skipped"], 2);
  assert_eq!(backends[1]["backend"], "js");
  assert_eq!(backends[1]["passed"], 3);
  assert_eq!(backends[1]["skipped"], 2);
  assert_eq!(backends[2]["backend"], "wasm");
  assert_eq!(backends[2]["passed"], 3);
  assert_eq!(backends[2]["skipped"], 2);
  assert_eq!(json["tests"].as_array().map(Vec::len), Some(15));

  // Verify EDN single-document parity.
  let edn_out = run_calcit_test(root.path(), &snapshot, &["--backend", "all", "--require-match", "--format", "edn"]);
  assert!(
    edn_out.status.success(),
    "all-backend EDN run failed:\nstdout={}\nstderr={}",
    String::from_utf8_lossy(&edn_out.stdout),
    String::from_utf8_lossy(&edn_out.stderr)
  );
  let edn_text = String::from_utf8(edn_out.stdout).expect("valid UTF-8 EDN output");
  let edn = cirru_edn::parse(&edn_text).expect("single parseable Cirru EDN document");
  let cirru_edn::Edn::Map(map) = edn else {
    panic!("expected Cirru EDN map envelope, got: {edn:?}");
  };
  assert_eq!(map.get(&cirru_edn::Edn::tag("command")), Some(&cirru_edn::Edn::str("test")));
  assert_eq!(map.get(&cirru_edn::Edn::tag("backend")), Some(&cirru_edn::Edn::str("all")));
  assert_eq!(map.get(&cirru_edn::Edn::tag("selected")), Some(&cirru_edn::Edn::Number(5.0)));
  assert_eq!(map.get(&cirru_edn::Edn::tag("passed")), Some(&cirru_edn::Edn::Number(9.0)));
  assert_eq!(map.get(&cirru_edn::Edn::tag("failed")), Some(&cirru_edn::Edn::Number(0.0)));
  assert_eq!(map.get(&cirru_edn::Edn::tag("skipped")), Some(&cirru_edn::Edn::Number(6.0)));

  // Verify --summary-only omits individual rows while keeping per-backend breakdown.
  let summary_out = run_calcit_test(
    root.path(),
    &snapshot,
    &["--backend", "all", "--summary-only", "--require-match", "--format", "json"],
  );
  assert!(summary_out.status.success());
  let summary_json: serde_json::Value = serde_json::from_slice(&summary_out.stdout).expect("valid summary JSON");
  assert_eq!(summary_json["detail"], "summary");
  assert_eq!(summary_json["passed"], 9);
  assert_eq!(summary_json["skipped"], 6);
  assert_eq!(summary_json["backends"].as_array().map(Vec::len), Some(3));
  assert!(summary_json["tests"].as_array().is_some_and(Vec::is_empty));
}

const MULTI_ENTRY_FULLSTACK_FIXTURE: &str = r#"{} (:package |fullstack-demo)
  :entries $ {}
    :default $ {} (:description |Browser client entry) (:init-fn 'app.browser/main!) (:mode :js) (:reload-fn 'app.browser/main!) (:target :browser)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
    :server $ {} (:description |Native server entry) (:init-fn 'app.server/main!) (:mode :native) (:reload-fn 'app.server/main!) (:target :native)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'app.shared $ %{} 'FileEntry
      :defs $ {}
        'shared-add $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn shared-add (a b) (&+ a b)
          :examples $ []
          :schema $ quote $ Fn Number Number (-> Number)
          :tests $ []
            %{} 'TestEntry (:name |shared-math)
              :code $ quote $ assert= 5 (shared-add 2 3)
              :tags $ #{} :unit
            %{} 'TestEntry (:name |browser-only-shared)
              :code $ quote $ assert= 6 (shared-add 3 3)
              :tags $ #{} :unit :browser
            %{} 'TestEntry (:name |slow-shared)
              :code $ quote $ assert= 8 (shared-add 4 4)
              :tags $ #{} :unit :slow
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.shared
    'app.browser $ %{} 'FileEntry
      :defs $ {}
        'dom-read $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn dom-read () 0
          :examples $ []
          :ffi $ {} (:target :browser)
            :js $ {} $ :inline "|() => 42"
          :schema $ quote $ Fn (-> Number) (:features :js-ffi)
          :tests $ []
            %{} 'TestEntry (:name |browser-dom-test)
              :code $ quote $ assert= 42 (dom-read)
              :tags $ #{} :browser
        'browser-pure $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn browser-pure () (shared-add 4 6)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
          :tests $ []
            %{} 'TestEntry (:name |browser-pure-test)
              :code $ quote $ assert= 10 (browser-pure)
              :tags $ #{} :unit
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () (do (browser-pure) &unit)
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote
          ns app.browser
            :require
              app.shared :refer $ shared-add
    'app.server $ %{} 'FileEntry
      :defs $ {}
        'server-only-op $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn server-only-op () (shared-add 90 9)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
          :tests $ []
            %{} 'TestEntry (:name |server-op-test)
              :code $ quote $ assert= 99 (server-only-op)
              :tags $ #{} :unit :native-only
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () (do (server-only-op) &unit)
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote
          ns app.server
            :require
              app.shared :refer $ shared-add
"#;

#[test]
fn test_multi_entry_scopes_discovery_and_reports_excluded_reasons() {
  let root = tempfile::tempdir().expect("create temp workspace");
  let snapshot = root.path().join("calcit.cirru");
  fs::write(&snapshot, MULTI_ENTRY_FULLSTACK_FIXTURE).expect("write multi-entry fixture");

  // 1. `--entry server` scopes to app.server + app.shared, excluding app.browser (2 tests)
  //    by entry-scope, browser-only-shared by target-scope, and slow-shared by explicit-filter.
  let server_out = run_calcit_test(
    root.path(),
    &snapshot,
    &["--entry", "server", "--exclude-tag", "slow", "--require-match", "--format", "json"],
  );
  assert!(
    server_out.status.success(),
    "server entry test failed:\nstdout={}\nstderr={}",
    String::from_utf8_lossy(&server_out.stdout),
    String::from_utf8_lossy(&server_out.stderr)
  );
  let server_json: serde_json::Value = serde_json::from_slice(&server_out.stdout).expect("valid server JSON");
  assert_eq!(server_json["entry"], "server");
  assert_eq!(server_json["entry_target"], "native");
  assert_eq!(server_json["entry_scoped"], true);
  assert_eq!(server_json["selected"], 2);
  assert_eq!(server_json["executed"], 2);
  assert_eq!(server_json["passed"], 2);
  assert_eq!(server_json["failed"], 0);
  assert_eq!(server_json["skipped"], 0);
  assert_eq!(server_json["excluded"]["entry_scope"], 2);
  assert_eq!(server_json["excluded"]["target_scope"], 1);
  assert_eq!(server_json["excluded"]["explicit_filter"], 1);
  assert_eq!(server_json["excluded"]["backend"], 0);

  // 2. Bare `calcit test` on a multi-entry snapshot defaults to `:default` (`:browser`),
  //    excluding app.server by entry-scope and skipping `:browser` tests on the native backend.
  let default_out = run_calcit_test(root.path(), &snapshot, &["--require-match", "--format", "json"]);
  assert!(
    default_out.status.success(),
    "default entry test failed:\nstdout={}\nstderr={}",
    String::from_utf8_lossy(&default_out.stdout),
    String::from_utf8_lossy(&default_out.stderr)
  );
  let default_json: serde_json::Value = serde_json::from_slice(&default_out.stdout).expect("valid default JSON");
  assert_eq!(default_json["entry"], "default");
  assert_eq!(default_json["entry_target"], "browser");
  assert_eq!(default_json["entry_scoped"], true);
  assert_eq!(default_json["selected"], 5);
  assert_eq!(default_json["executed"], 3);
  assert_eq!(default_json["passed"], 3);
  assert_eq!(default_json["failed"], 0);
  assert_eq!(default_json["skipped"], 2);
  assert_eq!(default_json["excluded"]["entry_scope"], 1);
  assert_eq!(default_json["excluded"]["target_scope"], 0);
  assert_eq!(default_json["excluded"]["explicit_filter"], 0);
  assert_eq!(default_json["excluded"]["backend"], 2);

  // Human output includes both entry scope header and excluded/skipped breakdown.
  let human_out = run_calcit_test(root.path(), &snapshot, &["--require-match"]);
  assert!(
    human_out.status.success(),
    "human default entry test failed:\nstdout={}\nstderr={}",
    String::from_utf8_lossy(&human_out.stdout),
    String::from_utf8_lossy(&human_out.stderr)
  );
  let human_stdout = String::from_utf8_lossy(&human_out.stdout);
  assert!(
    human_stdout.contains("Entry scope: default (target :browser)"),
    "expected entry scope header in stdout:\n{human_stdout}"
  );
  assert!(
    human_stdout.contains("Excluded/skipped: 1 entry-scope, 2 backend"),
    "expected excluded/skipped summary in stdout:\n{human_stdout}"
  );

  // 3. Top-level `--entry server` behaves identically to `test --entry server`.
  let top_level_out = Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("HOME", root.path())
    .env("NO_COLOR", "1")
    .args(["--tips-level", "none", "--entry", "server"])
    .arg(&snapshot)
    .args(["test", "--require-match", "--format", "json"])
    .output()
    .expect("Calcit CLI should run");
  assert!(
    top_level_out.status.success(),
    "top-level --entry server test failed:\nstdout={}\nstderr={}",
    String::from_utf8_lossy(&top_level_out.stdout),
    String::from_utf8_lossy(&top_level_out.stderr)
  );
  let top_json: serde_json::Value = serde_json::from_slice(&top_level_out.stdout).expect("valid top-level JSON");
  assert_eq!(top_json["entry"], "server");
  assert_eq!(top_json["passed"], 3);
  assert_eq!(top_json["excluded"]["entry_scope"], 2);
  assert_eq!(top_json["excluded"]["target_scope"], 1);

  // 4. Conflicting top-level and subcommand `--entry` must fail cleanly.
  let conflict_out = Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("HOME", root.path())
    .env("NO_COLOR", "1")
    .args(["--tips-level", "none", "--entry", "default"])
    .arg(&snapshot)
    .args(["test", "--entry", "server"])
    .output()
    .expect("Calcit CLI should run");
  assert!(!conflict_out.status.success(), "conflicting --entry values must fail");
  assert!(
    String::from_utf8_lossy(&conflict_out.stderr).contains("Conflicting `--entry` values"),
    "stderr={}",
    String::from_utf8_lossy(&conflict_out.stderr)
  );

  // 5. `--entry default --backend js` runs all 5 browser + shared tests including JS FFI.
  if node_available() {
    let browser_js_out = run_calcit_test(
      root.path(),
      &snapshot,
      &["--entry", "default", "--backend", "js", "--require-match", "--format", "json"],
    );
    assert!(
      browser_js_out.status.success(),
      "browser JS entry test failed:\nstdout={}\nstderr={}",
      String::from_utf8_lossy(&browser_js_out.stdout),
      String::from_utf8_lossy(&browser_js_out.stderr)
    );
    let browser_js_json: serde_json::Value = serde_json::from_slice(&browser_js_out.stdout).expect("valid browser JS JSON");
    assert_eq!(browser_js_json["entry"], "default");
    assert_eq!(browser_js_json["entry_target"], "browser");
    assert_eq!(browser_js_json["selected"], 5);
    assert_eq!(browser_js_json["executed"], 5);
    assert_eq!(browser_js_json["passed"], 5);
    assert_eq!(browser_js_json["failed"], 0);
    assert_eq!(browser_js_json["skipped"], 0);
    assert_eq!(browser_js_json["excluded"]["entry_scope"], 1);
  }
}
