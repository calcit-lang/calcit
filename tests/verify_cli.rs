use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use cirru_edn::Edn;

static TEST_DIRECTORY_COUNTER: AtomicU64 = AtomicU64::new(0);

struct TestDirectory(PathBuf);

impl TestDirectory {
  fn create() -> Self {
    let nonce = SystemTime::now()
      .duration_since(UNIX_EPOCH)
      .expect("test clock should be valid")
      .as_nanos();
    let counter = TEST_DIRECTORY_COUNTER.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!("calcit-verify-cli-{}-{nonce}-{counter}", std::process::id()));
    fs::create_dir(&path).expect("temporary project should create");
    Self(path)
  }

  fn snapshot(&self) -> PathBuf {
    self.0.join("calcit.cirru")
  }
}

impl Drop for TestDirectory {
  fn drop(&mut self) {
    let _ = fs::remove_dir_all(&self.0);
  }
}

fn run_calcit(snapshot: &Path, args: &[&str]) -> Output {
  Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("NO_COLOR", "1")
    .arg("--tips-level")
    .arg("none")
    .arg(snapshot)
    .args(args)
    .output()
    .expect("calcit command should run")
}

fn run_calcit_with_path(snapshot: &Path, args: &[&str], path: &Path) -> Output {
  Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("NO_COLOR", "1")
    .env("PATH", path)
    .arg("--tips-level")
    .arg("none")
    .arg(snapshot)
    .args(args)
    .output()
    .expect("calcit command should run with an isolated PATH")
}

fn edn_map_field<'a>(value: &'a Edn, key: &str) -> &'a Edn {
  let Edn::Map(map) = value else {
    panic!("expected an EDN map, got {value:?}");
  };
  map.get(&Edn::tag(key)).unwrap_or_else(|| panic!("missing EDN field :{key}"))
}

fn json_envelope_as_edn(value: &serde_json::Value) -> Edn {
  match value {
    serde_json::Value::Null => Edn::Nil,
    serde_json::Value::Bool(value) => Edn::Bool(*value),
    serde_json::Value::Number(value) => Edn::Number(value.as_f64().expect("verification numbers should fit f64")),
    serde_json::Value::String(value) => Edn::str(value.as_str()),
    serde_json::Value::Array(values) => Edn::List(cirru_edn::EdnListView(values.iter().map(json_envelope_as_edn).collect())),
    serde_json::Value::Object(values) => Edn::map_from_iter(
      values
        .iter()
        .map(|(key, value)| (Edn::tag(key.replace('_', "-")), json_envelope_as_edn(value))),
    ),
  }
}

fn snapshot_source(entries: &str) -> String {
  format!(
    r#"
{{}}
  :about |verify-fixture
  :package |verify-fixture
  :version |0.0.0
  :entries $ {{}}
{entries}
  :verification $ {{}} (:schema-version 1)
    :profiles $ {{}} $ :release
      {{}} (:on-failure :continue)
        :entries $ [] :default :js
        :checks $ [] :strict
  :files $ {{}} $ 'verify-fixture.main
    %{{}} 'FileEntry
      :defs $ {{}}
        'main! $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'reload! $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{{}} 'NsEntry (:doc |)
        :code $ quote $ ns verify-fixture.main
"#
  )
}

const VALID_ENTRIES: &str = r#"    :default $ {} (:description |) (:init-fn 'verify-fixture.main/main!) (:mode :native) (:reload-fn 'verify-fixture.main/reload!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
    :js $ {} (:description |) (:init-fn 'verify-fixture.main/main!) (:mode :js) (:reload-fn 'verify-fixture.main/reload!) (:target :node)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}"#;

#[test]
fn logging_macro_preserves_profile_and_workflow_report_channels() {
  // CLI transport is tested here; the macro body uses the real declared capability.
  let directory = TestDirectory::create();
  let snapshot = directory.snapshot();
  fs::write(&snapshot, snapshot_source(VALID_ENTRIES)).expect("fixture should write");
  let apply = |operations: serde_json::Value| {
    let payload = operations.to_string();
    let preview = run_calcit(
      &snapshot,
      &["edit", "transaction", "--code", &payload, "--dry-run", "--format", "json"],
    );
    assert!(preview.status.success(), "{}", String::from_utf8_lossy(&preview.stderr));
    let preview: serde_json::Value = serde_json::from_slice(&preview.stdout).expect("one transaction preview");
    let result = run_calcit(
      &snapshot,
      &[
        "edit",
        "transaction",
        "--code",
        &payload,
        "--expect-revision",
        preview["scoped_revision"].as_str().expect("scoped revision"),
        "--format",
        "edn",
      ],
    );
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
  };
  apply(serde_json::json!([
    ["config", "set", "target", "native"],
    [
      "edit",
      "def",
      "verify-fixture.main/noisy",
      "--input-format",
      "cirru",
      "--code",
      "quote $ defmacro noisy ()\n  println |profile-macro-log\n  quote &unit",
    ],
    [
      "edit",
      "schema",
      "verify-fixture.main/noisy",
      "--input-format",
      "cirru",
      "--code",
      "quote $ Macro (-> $ Expr Unit) (:capabilities :log)",
    ],
    [
      "edit",
      "def",
      "verify-fixture.main/main!",
      "--overwrite",
      "--input-format",
      "cirru",
      "--code",
      "quote $ defn main! ()\n  noisy\n  println |public-check-runtime-entry\n  , &unit",
    ],
    [
      "edit",
      "schema",
      "verify-fixture.main/main!",
      "--input-format",
      "cirru",
      "--code",
      "quote $ Fn (-> Unit) (:features :io)",
    ],
  ]));
  for (target, expected) in [
    (
      "noisy",
      serde_json::json!(["defmacro", "noisy", [], ["println", "|profile-macro-log"], ["quote", "&unit"]]),
    ),
    (
      "main!",
      serde_json::json!(["defn", "main!", [], ["noisy"], ["println", "|public-check-runtime-entry"], "&unit"]),
    ),
  ] {
    let output = run_calcit(
      &snapshot,
      &["query", "def", &format!("verify-fixture.main/{target}"), "--format", "json"],
    );
    assert!(output.status.success());
    let definition: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(definition["data"]["code"], expected, "complete source readback");
  }
  let before = fs::read(&snapshot).unwrap();
  for format in ["json", "edn"] {
    for args in [
      vec!["analyze", "verify", "--profile", "release", "--format", format],
      vec!["fix", "--workflow", "strict", "--verify", "--format", format],
      vec!["--check-only", "--ns", "verify-fixture.main", "--summary-only", "--format", format],
      vec!["--check-only", "--ns", "verify-fixture.main", "--format", format],
    ] {
      let output = run_calcit(&snapshot, &args);
      assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
      );
      assert!(!String::from_utf8_lossy(&output.stdout).contains("profile-macro-log"));
      assert!(String::from_utf8_lossy(&output.stderr).contains("profile-macro-log"));
      assert!(!String::from_utf8_lossy(&output.stdout).contains("public-check-runtime-entry"));
      assert!(!String::from_utf8_lossy(&output.stderr).contains("public-check-runtime-entry"));
      if format == "json" {
        let report: serde_json::Value = serde_json::from_slice(&output.stdout).expect("one JSON envelope");
        if args.contains(&"--ns") {
          assert_eq!(report["command"], "analyze.check-public");
          assert_eq!(report["data"]["summary"]["passed"], true);
          assert!(report["data"]["summary"]["definitions_checked"].as_u64().unwrap() > 0);
        } else if args[0] == "fix" {
          assert_eq!(report["data"]["workflow"]["status"], "passed");
          assert_eq!(report["data"]["validation"]["status"], "not-needed");
          let results = report["data"]["workflow"]["verification"]["results"].as_array().unwrap();
          assert_eq!(results.len(), 3, "both entries and the declared profile must run");
          assert!(results.iter().any(|result| result["scope"] == "profile:release"));
          for result in results {
            assert_eq!(result["status"], "passed");
            assert_eq!(result["report"]["data"]["status"], "passed");
            assert_eq!(result["report"]["diagnostics"], serde_json::json!([]));
          }
        } else {
          assert_eq!(report["data"]["status"], "passed");
        }
      } else {
        cirru_edn::parse(&String::from_utf8_lossy(&output.stdout)).expect("one native EDN envelope");
      }
      assert_eq!(fs::read(&snapshot).unwrap(), before, "verification preserves source");
    }
  }
  let runtime = run_calcit(&snapshot, &[]);
  assert!(runtime.status.success());
  assert!(String::from_utf8_lossy(&runtime.stdout).contains("public-check-runtime-entry"));
  assert!(!String::from_utf8_lossy(&runtime.stderr).contains("public-check-runtime-entry"));

  let invalid = serde_json::json!(["defn", "main!", [], ["noisy"], ["&+", "|invalid-check-number", "1"], "&unit"]);
  apply(serde_json::json!([[
    "edit",
    "def",
    "verify-fixture.main/main!",
    "--overwrite",
    "--input-format",
    "json-ast",
    "--code",
    invalid.to_string()
  ]]));
  let readback = run_calcit(&snapshot, &["query", "def", "verify-fixture.main/main!", "--format", "json"]);
  let definition: serde_json::Value = serde_json::from_slice(&readback.stdout).unwrap();
  assert_eq!(definition["data"]["code"], invalid);
  let invalid_source = fs::read(&snapshot).unwrap();
  for format in ["json", "edn"] {
    let output = run_calcit(&snapshot, &["--check-only", "--ns", "verify-fixture.main", "--format", format]);
    assert_eq!(output.status.code(), Some(1), "a real type failure must remain unsuccessful");
    assert!(!String::from_utf8_lossy(&output.stdout).contains("profile-macro-log"));
    assert!(String::from_utf8_lossy(&output.stderr).contains("profile-macro-log"));
    if format == "json" {
      let report: serde_json::Value = serde_json::from_slice(&output.stdout).expect("one failed JSON envelope");
      assert_eq!(report["data"]["summary"]["passed"], false);
      assert!(
        report["diagnostics"]
          .as_array()
          .unwrap()
          .iter()
          .any(|diagnostic| diagnostic["code"] == "E_PROC_ARG_TYPE_MISMATCH"),
        "{report}"
      );
    } else {
      cirru_edn::parse(&String::from_utf8_lossy(&output.stdout)).expect("one failed native EDN envelope");
    }
    assert_eq!(fs::read(&snapshot).unwrap(), invalid_source);
  }
}

#[test]
fn verification_profile_uses_one_contract_for_native_and_js_entries() {
  let directory = TestDirectory::create();
  let snapshot = directory.snapshot();
  fs::write(&snapshot, snapshot_source(VALID_ENTRIES)).expect("fixture should write");

  let output = run_calcit(&snapshot, &["analyze", "verify", "--profile", "release", "--format", "json"]);
  assert!(
    output.status.success(),
    "verification failed\nstdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&output.stdout),
    String::from_utf8_lossy(&output.stderr)
  );
  let value: serde_json::Value = serde_json::from_slice(&output.stdout).expect("stdout should contain one JSON value");
  assert_eq!(value["schema_version"], 1);
  assert_eq!(value["command"], "analyze.verify");
  assert_eq!(value["data"]["profile"], "release");
  assert_eq!(value["data"]["status"], "passed");
  assert_eq!(value["data"]["preflight"]["status"], "passed");
  assert_eq!(value["data"]["preflight"]["snapshot"]["format"], "cirru-edn");
  assert_eq!(value["data"]["preflight"]["snapshot"]["active_entries"][0], "default");
  let checks = value["data"]["checks"].as_array().expect("checks should be an array");
  assert_eq!(checks.len(), 2);
  assert_eq!(checks[0]["entry"], "default");
  assert_eq!(checks[0]["target"], "native");
  assert_eq!(checks[1]["entry"], "js");
  assert_eq!(checks[1]["target"], "node");
  assert!(checks.iter().all(|check| check["revision"] == value["revision"]));

  let edn_output = run_calcit(&snapshot, &["analyze", "verify", "--profile", "release", "--format", "edn"]);
  assert!(edn_output.status.success());
  let edn_text = String::from_utf8(edn_output.stdout).expect("EDN stdout should be UTF-8");
  let edn = cirru_edn::parse(&edn_text).expect("stdout should contain one Cirru EDN value");
  assert_eq!(edn, json_envelope_as_edn(&value));
  assert_eq!(edn_map_field(&edn, "schema-version"), &Edn::Number(1.0));
  assert_eq!(edn_map_field(&edn, "command"), &Edn::str("analyze.verify"));
  assert_eq!(edn_map_field(edn_map_field(&edn, "data"), "profile"), &Edn::str("release"));
  assert_eq!(edn_map_field(edn_map_field(&edn, "data"), "status"), &Edn::str("passed"));
  let Edn::List(edn_checks) = edn_map_field(edn_map_field(&edn, "data"), "checks") else {
    panic!("EDN checks should be a list");
  };
  assert_eq!(edn_checks.0.len(), checks.len());

  let config = run_calcit(&snapshot, &["config", "show", "--format", "json"]);
  assert!(config.status.success());
  let config_value: serde_json::Value = serde_json::from_slice(&config.stdout).expect("config stdout should contain one JSON value");
  assert_eq!(config_value["data"]["verification_schema_version"], 1);
  // No deps.cirru beside this snapshot, so no manifest identity (#2595).
  assert!(config_value["data"]["manifest"].is_null(), "{config_value}");
  let deps = snapshot.with_file_name("deps.cirru");
  let mut manifest_revisions = vec![];
  for version in ["0.9.18", "0.9.99"] {
    fs::write(&deps, format!("{{}}\n  :version |{version}\n")).unwrap();
    let output = run_calcit(&snapshot, &["query", "config", "--format", "json"]);
    assert!(output.status.success());
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["data"]["version"], version, "{value}");
    assert_eq!(
      value["revision"], config_value["revision"],
      "the envelope revision covers only the Snapshot"
    );
    assert_eq!(value["data"]["manifest"]["file"], "deps.cirru", "{value}");
    manifest_revisions.push(value["data"]["manifest"]["revision"].clone());
  }
  assert_ne!(manifest_revisions[0], manifest_revisions[1], "a manifest edit changes its revision");
  fs::remove_file(&deps).unwrap();
  assert_eq!(config_value["data"]["verification_profiles"][0]["name"], "release");

  let human = run_calcit(&snapshot, &["analyze", "verify", "--profile", "release"]);
  assert!(human.status.success());
  let stdout = String::from_utf8(human.stdout).expect("human output should be UTF-8");
  assert!(stdout.starts_with("# Verification `release`\n"));
  assert!(stdout.contains("## `default` · `strict`\n"));
  assert!(stdout.contains("## `js` · `strict`\n"));
}

#[test]
fn declared_host_requirement_fails_before_external_gate_without_guessing_other_tools() {
  let directory = TestDirectory::create();
  let snapshot = directory.snapshot();
  let source = snapshot_source(VALID_ENTRIES).replace(
    ":profiles $ {}",
    ":host-requirements $ {} (:node |>=999.0.0)\n    :external-gates $ [] |yarn-build\n    :profiles $ {}",
  );
  fs::write(&snapshot, source).expect("fixture should write");
  let fixture_bin = directory.0.join("bin");
  fs::create_dir(&fixture_bin).expect("fixture bin directory should create");
  fs::copy(
    env!("CARGO_BIN_EXE_calcit"),
    fixture_bin.join(format!("node{}", std::env::consts::EXE_SUFFIX)),
  )
  .expect("fixture node executable should copy");

  let output = run_calcit_with_path(
    &snapshot,
    &["analyze", "verify", "--profile", "release", "--format", "json"],
    &fixture_bin,
  );
  assert!(!output.status.success());
  let value: serde_json::Value = serde_json::from_slice(&output.stdout).expect("stdout should contain one JSON value");
  let preflight = &value["data"]["preflight"];
  assert_eq!(value["data"]["status"], "failed");
  assert_eq!(preflight["status"], "failed");
  assert!(
    preflight["diagnostics"]
      .as_array()
      .expect("preflight diagnostics should be an array")
      .iter()
      .any(|diagnostic| diagnostic["code"] == "E_PREFLIGHT_HOST_VERSION")
  );
  let tools = preflight["tools"].as_array().expect("preflight tools should be an array");
  assert!(tools.iter().any(|tool| tool["tool"] == "node" && tool["status"] == "mismatch"));
  assert!(
    !tools
      .iter()
      .any(|tool| matches!(tool["tool"].as_str(), Some("yarn" | "rustc" | "caps")))
  );
  assert_eq!(preflight["external_gates"][0]["name"], "yarn-build");
  assert_eq!(preflight["external_gates"][0]["executed"], false);
  assert!(value["data"]["checks"].as_array().is_some_and(|checks| !checks.is_empty()));
}

#[test]
fn preflight_reads_procs_resolution_from_yarn_lock_without_installing_dependencies() {
  let directory = TestDirectory::create();
  let snapshot = directory.snapshot();
  fs::write(&snapshot, snapshot_source(VALID_ENTRIES)).expect("fixture should write");
  let version = env!("CARGO_PKG_VERSION");
  fs::write(
    directory.0.join("package.json"),
    format!(r#"{{"dependencies":{{"@calcit/procs":"{version}"}}}}"#),
  )
  .expect("package manifest should write");
  fs::write(
    directory.0.join("yarn.lock"),
    format!("\"@calcit/procs@npm:{version}\":\n  resolution: \"@calcit/procs@npm:{version}\"\n"),
  )
  .expect("lockfile should write");

  let output = run_calcit(&snapshot, &["analyze", "verify", "--profile", "release", "--format", "json"]);
  assert!(
    output.status.success(),
    "verification failed\nstdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&output.stdout),
    String::from_utf8_lossy(&output.stderr)
  );
  let value: serde_json::Value = serde_json::from_slice(&output.stdout).expect("stdout should contain one JSON value");
  let tools = value["data"]["preflight"]["tools"]
    .as_array()
    .expect("preflight tools should be an array");
  let procs = tools
    .iter()
    .find(|tool| tool["tool"] == "@calcit/procs")
    .expect("preflight should report @calcit/procs");
  assert_eq!(procs["declared"], version);
  assert_eq!(procs["observed"], version);
  assert_eq!(procs["status"], "matched");
}

#[test]
fn verification_rejects_duplicate_normalized_host_requirement_keys() {
  let directory = TestDirectory::create();
  let snapshot = directory.snapshot();
  let source = snapshot_source(VALID_ENTRIES).replace(
    ":profiles $ {}",
    ":host-requirements $ {} (:node |>=20.0.0) (|node |>=24.0.0)\n    :profiles $ {}",
  );
  fs::write(&snapshot, source).expect("fixture should write");

  let output = run_calcit(&snapshot, &["analyze", "verify", "--profile", "release", "--format", "json"]);
  assert!(!output.status.success());
  let value: serde_json::Value = serde_json::from_slice(&output.stdout).expect("stdout should contain one JSON value");
  assert_eq!(value["diagnostics"][0]["code"], "E_VERIFY_CONFIG");
  assert!(
    value["diagnostics"][0]["message"]
      .as_str()
      .is_some_and(|message| message.contains("duplicate tool `node`"))
  );
}

#[test]
fn invalid_profile_configuration_fails_before_checks_with_json_diagnostic() {
  let directory = TestDirectory::create();
  let snapshot = directory.snapshot();
  let mut source = snapshot_source(VALID_ENTRIES);
  source = source.replace(":entries $ [] :default :js", ":entries $ [] :default :missing");
  fs::write(&snapshot, source).expect("fixture should write");

  let output = run_calcit(&snapshot, &["analyze", "verify", "--profile", "release", "--format", "json"]);
  assert!(!output.status.success());
  let value: serde_json::Value = serde_json::from_slice(&output.stdout).expect("failure stdout should remain one JSON value");
  assert_eq!(value["command"], "analyze.verify");
  assert_eq!(value["data"]["status"], "failed");
  assert_eq!(value["data"]["checks"].as_array().map(Vec::len), Some(0));
  assert!(value["revision"].as_str().is_some_and(|revision| revision.starts_with("md5:")));
  assert_eq!(value["diagnostics"][0]["code"], "E_VERIFY_CONFIG");
  assert!(
    value["diagnostics"][0]["message"]
      .as_str()
      .unwrap()
      .contains("unknown entry `missing`")
  );

  let edn_output = run_calcit(&snapshot, &["analyze", "verify", "--profile", "release", "--format", "edn"]);
  assert!(!edn_output.status.success());
  let edn_text = String::from_utf8(edn_output.stdout).expect("EDN failure stdout should be UTF-8");
  let edn = cirru_edn::parse(&edn_text).expect("failure stdout should remain one Cirru EDN value");
  assert_eq!(edn, json_envelope_as_edn(&value));
  assert_eq!(edn_map_field(edn_map_field(&edn, "data"), "status"), &Edn::str("failed"));
  let Edn::List(diagnostics) = edn_map_field(&edn, "diagnostics") else {
    panic!("EDN diagnostics should be a list");
  };
  assert_eq!(edn_map_field(&diagnostics.0[0], "code"), &Edn::str("E_VERIFY_CONFIG"));
}

#[test]
fn obsolete_dynamic_method_profile_gate_has_a_read_only_migration_hint() {
  let directory = TestDirectory::create();
  let snapshot = directory.snapshot();
  let source = snapshot_source(VALID_ENTRIES).replace(":checks $ [] :strict", ":checks $ [] :strict :dynamic-methods");
  fs::write(&snapshot, source).expect("fixture should write");

  let output = run_calcit(&snapshot, &["analyze", "verify", "--profile", "release", "--format", "json"]);
  assert!(!output.status.success());
  let value: serde_json::Value = serde_json::from_slice(&output.stdout).expect("failure should remain one JSON envelope");
  assert_eq!(value["diagnostics"][0]["code"], "E_VERIFY_CONFIG");
  assert!(value["diagnostics"][0]["message"].as_str().is_some_and(|message| {
    message.contains("replace it with `strict` and behavior tests") && message.contains("analyze weak-types --only dynamic-method")
  }));
}

#[test]
fn obsolete_quality_profile_gate_points_to_strict_checks() {
  let directory = TestDirectory::create();
  let snapshot = directory.snapshot();
  let source = snapshot_source(VALID_ENTRIES).replace(":checks $ [] :strict", ":checks $ [] :strict :quality");
  fs::write(&snapshot, source).expect("fixture should write");

  let output = run_calcit(&snapshot, &["analyze", "verify", "--profile", "release", "--format", "json"]);
  assert!(!output.status.success());
  let value: serde_json::Value = serde_json::from_slice(&output.stdout).expect("failure should remain one JSON envelope");
  assert_eq!(value["diagnostics"][0]["code"], "E_VERIFY_CONFIG");
  assert!(value["diagnostics"][0]["message"].as_str().is_some_and(|message| {
    message.contains("replace it with `strict` and behavior tests") && !message.contains("analyze quality")
  }));
}

#[test]
fn stop_policy_does_not_run_checks_after_the_first_failure() {
  let directory = TestDirectory::create();
  let snapshot = directory.snapshot();
  let source = snapshot_source(VALID_ENTRIES)
    .replace(":on-failure :continue", ":on-failure :stop")
    .replacen("defn main! () &unit", "defn main! () &list:nth 1 0", 1);
  fs::write(&snapshot, source).expect("fixture should write");

  let output = run_calcit(&snapshot, &["analyze", "verify", "--profile", "release", "--format", "json"]);
  assert!(!output.status.success());
  let value: serde_json::Value = serde_json::from_slice(&output.stdout).expect("stdout should contain one JSON value");
  let checks = value["data"]["checks"].as_array().expect("checks should be an array");
  assert_eq!(
    checks.len(),
    1,
    "stdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&output.stdout),
    String::from_utf8_lossy(&output.stderr)
  );
  assert_eq!(checks[0]["check"], "strict");
  assert_eq!(checks[0]["status"], "failed");
}

#[test]
fn preflight_allows_stale_procs_in_typed_core_js_projects_that_do_not_import_procs() {
  let directory = TestDirectory::create();
  let snapshot = directory.snapshot();
  fs::write(&snapshot, snapshot_source(VALID_ENTRIES)).expect("fixture should write");
  fs::write(directory.0.join("package.json"), r#"{"dependencies":{"@calcit/procs":"0.1.0"}}"#).expect("package manifest should write");
  fs::write(
    directory.0.join("yarn.lock"),
    "\"@calcit/procs@npm:0.1.0\":\n  resolution: \"@calcit/procs@npm:0.1.0\"\n",
  )
  .expect("lockfile should write");

  let output = run_calcit(&snapshot, &["analyze", "verify", "--profile", "release", "--format", "json"]);
  assert!(
    output.status.success(),
    "Typed Core JS project without @calcit/procs imports must not fail preflight on stale @calcit/procs:\nstdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&output.stdout),
    String::from_utf8_lossy(&output.stderr)
  );
  let value: serde_json::Value = serde_json::from_slice(&output.stdout).expect("stdout should contain one JSON value");
  assert_eq!(value["data"]["status"], "passed");
  assert_eq!(value["data"]["preflight"]["status"], "passed");
  assert!(value["data"]["preflight"]["diagnostics"].as_array().is_some_and(Vec::is_empty));
  let procs = value["data"]["preflight"]["tools"]
    .as_array()
    .expect("preflight tools should be an array")
    .iter()
    .find(|tool| tool["tool"] == "@calcit/procs")
    .expect("preflight should still record @calcit/procs tool evidence");
  assert_eq!(procs["status"], "unused");
}

#[test]
fn preflight_enforces_procs_version_when_snapshot_ffi_imports_calcit_procs() {
  let directory = TestDirectory::create();
  let snapshot = directory.snapshot();
  let source = snapshot_source(VALID_ENTRIES).replace(
    ":code $ quote $ defn main! () &unit",
    ":code $ quote $ defn main! () &unit\n          :ffi $ {} (:target :node) (:js $ {} (:inline \"|() => undefined\") (:modules $ {} (:procs |@calcit/procs)))",
  );
  fs::write(&snapshot, source).expect("fixture should write");
  fs::write(directory.0.join("package.json"), r#"{"dependencies":{"@calcit/procs":"0.1.0"}}"#).expect("package manifest should write");

  let output = run_calcit(&snapshot, &["analyze", "verify", "--profile", "release", "--format", "json"]);
  assert!(!output.status.success());
  let value: serde_json::Value = serde_json::from_slice(&output.stdout).expect("stdout should contain one JSON value");
  assert_eq!(value["data"]["preflight"]["status"], "failed");
  assert!(
    value["data"]["preflight"]["diagnostics"]
      .as_array()
      .expect("preflight diagnostics should be an array")
      .iter()
      .any(|diagnostic| diagnostic["code"] == "E_PREFLIGHT_PROCS_VERSION"),
    "expected E_PREFLIGHT_PROCS_VERSION in {value}"
  );
}

#[test]
fn preflight_ignores_plain_string_literals_mentioning_calcit_procs() {
  let directory = TestDirectory::create();
  let snapshot = directory.snapshot();
  let source = snapshot_source(VALID_ENTRIES).replace(
    ":code $ quote $ defn main! () &unit",
    ":code $ quote $ defn main! ()\n            let ((_note |@calcit/procs)) &unit",
  );
  fs::write(&snapshot, source).expect("fixture should write");
  fs::write(directory.0.join("package.json"), r#"{}"#).expect("empty package manifest should write");
  fs::write(
    directory.0.join("notes.mjs"),
    "// import { init_tags } from \"@calcit/procs\";\nexport const note = \"@calcit/procs\";\n",
  )
  .expect("non-import host JS note should write");

  let output = run_calcit(&snapshot, &["analyze", "verify", "--profile", "release", "--format", "json"]);
  assert!(
    output.status.success(),
    "ordinary string literals or comments mentioning @calcit/procs must not trigger E_PREFLIGHT_PROCS_VERSION:\nstdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&output.stdout),
    String::from_utf8_lossy(&output.stderr)
  );
  let value: serde_json::Value = serde_json::from_slice(&output.stdout).expect("stdout should contain one JSON value");
  assert_eq!(value["data"]["preflight"]["status"], "passed");
  assert!(value["data"]["preflight"]["diagnostics"].as_array().is_some_and(Vec::is_empty));
}

#[test]
fn preflight_enforces_procs_version_when_host_js_imports_calcit_procs() {
  let directory = TestDirectory::create();
  let snapshot = directory.snapshot();
  fs::write(&snapshot, snapshot_source(VALID_ENTRIES)).expect("fixture should write");
  fs::write(directory.0.join("package.json"), r#"{"dependencies":{"@calcit/procs":"0.1.0"}}"#).expect("package manifest should write");
  let host_src_dir = directory.0.join("src");
  fs::create_dir_all(&host_src_dir).expect("host src dir should create");
  fs::write(
    host_src_dir.join("host.mjs"),
    "import { init_tags } from \"@calcit/procs\";\ninit_tags();\n",
  )
  .expect("host JS should write");

  let output = run_calcit(&snapshot, &["analyze", "verify", "--profile", "release", "--format", "json"]);
  assert!(!output.status.success());
  let value: serde_json::Value = serde_json::from_slice(&output.stdout).expect("stdout should contain one JSON value");
  assert_eq!(value["data"]["preflight"]["status"], "failed");
  assert!(
    value["data"]["preflight"]["diagnostics"]
      .as_array()
      .expect("preflight diagnostics should be an array")
      .iter()
      .any(|diagnostic| diagnostic["code"] == "E_PREFLIGHT_PROCS_VERSION"),
    "expected E_PREFLIGHT_PROCS_VERSION when host JS imports @calcit/procs, got {value}"
  );
}
