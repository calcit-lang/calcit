//! Unified `--format human|edn|json` surface (#1566 phase A): every leaf with structured
//! output accepts the same values, legacy spellings keep working, and the deprecated
//! `--json` switch warns on stderr.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const FIXTURE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/calcit/test-effects-graph.cirru");
const MAIN_DEF: &str = "test-effects-graph.main/main!";

fn run_in(dir: Option<&Path>, snapshot: &Path, args: &[&str]) -> Output {
  let mut command = Command::new(env!("CARGO_BIN_EXE_calcit"));
  command
    .env("NO_COLOR", "1")
    .arg("--tips-level")
    .arg("none")
    .arg(snapshot)
    .args(args);
  if let Some(dir) = dir {
    command.current_dir(dir);
  }
  command.output().expect("calcit command should run")
}

fn run(args: &[&str]) -> Output {
  run_in(None, Path::new(FIXTURE), args)
}

fn stdout(output: &Output) -> String {
  String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
  String::from_utf8_lossy(&output.stderr).into_owned()
}

/// Structured stdout must be exactly one document: it starts with the document and parses completely.
fn assert_edn_document(output: &Output, label: &str) {
  assert!(output.status.success(), "{label} failed: {}", stderr(output));
  assert_edn_stdout(output, label);
}

fn assert_edn_stdout(output: &Output, label: &str) {
  let text = stdout(output);
  let trimmed = text.trim_start();
  assert!(trimmed.starts_with("{}"), "{label} stdout should start with an EDN map:\n{text}");
  cirru_edn::parse(trimmed).unwrap_or_else(|error| panic!("{label} should print one valid Cirru EDN document: {error}\n{text}"));
}

fn assert_json_document(output: &Output, label: &str) -> serde_json::Value {
  assert!(output.status.success(), "{label} failed: {}", stderr(output));
  assert_json_stdout(output, label)
}

fn assert_json_stdout(output: &Output, label: &str) -> serde_json::Value {
  let text = stdout(output);
  let trimmed = text.trim_start();
  assert!(
    trimmed.starts_with('{') || trimmed.starts_with('['),
    "{label} stdout should start with JSON:\n{text}"
  );
  serde_json::from_str(trimmed).unwrap_or_else(|error| panic!("{label} should print one valid JSON document: {error}\n{text}"))
}

#[test]
fn graph_commands_accept_unified_format_values() {
  for base in [
    &["analyze", "call-graph"][..],
    &["analyze", "call-graph", "--counts"][..],
    &["analyze", "call-graph", "--effects"][..],
  ] {
    let with_format = |format: &'static str| {
      let mut args = base.to_vec();
      args.extend(["--format", format]);
      args
    };
    let edn_args = with_format("edn");
    let edn = run(&edn_args);
    assert_edn_document(&edn, &edn_args.join(" "));
    let json_args = with_format("json");
    let json = run(&json_args);
    assert_json_document(&json, &json_args.join(" "));
    // Status lines ("Analyzing ...", "Counting ...") belong on stderr in structured modes.
    for output in [&edn, &json] {
      assert!(
        !stdout(output).contains("Analyzing") && !stdout(output).contains("Counting"),
        "{base:?}"
      );
      assert!(
        stderr(output).contains("Analyzing") || stderr(output).contains("Counting"),
        "{base:?}: {}",
        stderr(output)
      );
    }
    let human_args = with_format("human");
    let human = run(&human_args);
    assert!(human.status.success(), "{human_args:?}: {}", stderr(&human));
    assert!(
      !stdout(&human).trim_start().starts_with('{'),
      "{human_args:?} should print the human report"
    );
  }
}

#[test]
fn graph_commands_keep_legacy_spellings_and_reject_unknown_values() {
  for base in [
    &["analyze", "call-graph"][..],
    &["analyze", "call-graph", "--counts"][..],
    &["analyze", "call-graph", "--effects"][..],
  ] {
    for legacy in ["text", "tree"] {
      let mut args = base.to_vec();
      args.extend(["--format", legacy]);
      let output = run(&args);
      assert!(output.status.success(), "{args:?}: {}", stderr(&output));
      assert!(!stdout(&output).trim_start().starts_with('{'), "{args:?}");
      assert!(!stderr(&output).contains("[Warn]"), "{args:?}: {}", stderr(&output));
    }
    // Since 0.31.0 an unknown value is an error instead of a fallback to the human report.
    let mut args = base.to_vec();
    args.extend(["--format", "yaml"]);
    let output = run(&args);
    assert!(!output.status.success(), "{args:?} should be rejected");
    assert!(stdout(&output).is_empty(), "{args:?} should not report on stdout");
    assert!(
      stderr(&output).contains("Unsupported") && stderr(&output).contains("'yaml'"),
      "{args:?}: {}",
      stderr(&output)
    );
    assert!(
      stderr(&output).contains("human (or text, tree), edn, or json"),
      "{args:?}: {}",
      stderr(&output)
    );
  }
  let tree = run(&["analyze", "call-graph", "--effects", "--format", "tree"]);
  assert!(stdout(&tree).contains("Effects Graph"));
}

#[test]
fn call_graph_diff_still_accepts_only_the_human_format() {
  let rejected = run(&["analyze", "call-graph", "--diff", "HEAD", "--format", "json"]);
  assert!(!rejected.status.success());
  assert!(stderr(&rejected).contains("--format"), "{}", stderr(&rejected));
}

#[test]
fn test_command_accepts_edn() {
  let output = run(&["test", "--list", "--format", "edn"]);
  assert_edn_document(&output, "test --format edn");
  assert!(stdout(&output).contains(":command |test"));
}

#[test]
fn query_ns_schema_and_tree_show_accept_unified_format_values() {
  assert_edn_document(&run(&["query", "ns", "--format", "edn"]), "query ns --format edn");
  let ns_json = assert_json_document(
    &run(&["query", "ns", "test-effects-graph.main", "--format", "json"]),
    "query ns <ns> --format json",
  );
  assert_eq!(ns_json["data"]["namespace"], "test-effects-graph.main");
  let cirru = run(&["query", "ns", "test-effects-graph.main", "--format", "cirru"]);
  assert!(cirru.status.success(), "{}", stderr(&cirru));
  assert_eq!(ns_json["data"]["generated"], false);

  assert_edn_document(&run(&["query", "schema", MAIN_DEF, "--format", "edn"]), "query schema --format edn");
  let schema = assert_json_document(
    &run(&["query", "schema", MAIN_DEF, "--format", "json"]),
    "query schema --format json",
  );
  assert_eq!(schema["command"], "query.schema");

  assert_edn_document(
    &run(&["tree", "show", MAIN_DEF, "--path", "0", "--format", "edn"]),
    "tree show --format edn",
  );
  let tree = assert_json_document(
    &run(&["tree", "show", MAIN_DEF, "--path", "0", "--format", "json"]),
    "tree show --format json",
  );
  assert_eq!(tree["command"], "tree.show");
  assert_eq!(tree["tree"], "defn");
}

#[test]
fn removed_json_switch_names_format_json_including_ffi_export() {
  for (args, version, subject) in [
    (
      &["query", "schema", MAIN_DEF, "--json"][..],
      "0.31.0",
      "`calcit query schema --json`",
    ),
    (&["query", "def", MAIN_DEF, "--json"][..], "0.31.0", "`calcit query def --json`"),
    (
      &["tree", "show", MAIN_DEF, "--path", "0", "--json"][..],
      "0.31.0",
      "`calcit tree show --json`",
    ),
    (
      &["query", "schema", MAIN_DEF, "--json", "--format", "edn"][..],
      "0.31.0",
      "`calcit query schema --json`",
    ),
    (
      &["query", "def", MAIN_DEF, "--json", "--format", "edn"][..],
      "0.31.0",
      "`calcit query def --json`",
    ),
    (&["ffi", "export", "--json"][..], "0.53.0", "`calcit ffi export --json`"),
    (
      &["ffi", "export", "--json", "--format", "edn"][..],
      "0.53.0",
      "`calcit ffi export --json`",
    ),
    (
      &["ffi", "export", "--json", "--format", "human"][..],
      "0.53.0",
      "`calcit ffi export --json`",
    ),
  ] {
    let output = run(args);
    assert!(!output.status.success(), "{args:?} should be rejected");
    assert!(stdout(&output).is_empty(), "{args:?} should not report on stdout");
    assert!(
      stderr(&output).contains(&format!("{subject} was removed in {version}; use `--format json`")),
      "{args:?}: {}",
      stderr(&output)
    );
  }

  let def = run(&["query", "def", MAIN_DEF, "--format", "json"]);
  let value = assert_json_document(&def, "query def --format json");
  assert_eq!(value["command"], "query.def");

  let ffi = run(&["ffi", "export", "--format", "json"]);
  let ffi_value = assert_json_document(&ffi, "ffi export --format json");
  assert_eq!(ffi_value["command"], "ffi.export");
  assert!(!stderr(&ffi).contains("[Deprecated]"), "{}", stderr(&ffi));

  let quiet = run(&["query", "schema", MAIN_DEF, "--format", "json"]);
  assert!(!stderr(&quiet).contains("[Deprecated]"), "{}", stderr(&quiet));
}

#[test]
fn root_format_flag_points_subcommands_to_the_trailing_position() {
  let rejected = Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("NO_COLOR", "1")
    .args(["--format", "edn", FIXTURE, "query", "ns"])
    .output()
    .expect("calcit command should run");
  assert!(!rejected.status.success());
  assert!(
    stderr(&rejected).contains("put `--format` after the subcommand"),
    "{}",
    stderr(&rejected)
  );
}

fn temp_workspace(name: &str) -> PathBuf {
  let dir = std::env::temp_dir().join(format!("calcit-format-flag-{name}-{}", std::process::id()));
  let _ = fs::remove_dir_all(&dir);
  fs::create_dir_all(&dir).expect("temp workspace");
  fs::copy(FIXTURE, dir.join("app.cirru")).expect("copy fixture");
  dir
}

#[test]
fn cursor_views_accept_edn() {
  let dir = temp_workspace("cursor");
  let snapshot = dir.join("app.cirru");
  let set = run_in(Some(&dir), &snapshot, &["cursor", "set", MAIN_DEF, "--path", "0"]);
  assert!(set.status.success(), "{}", stderr(&set));
  let next = run_in(Some(&dir), &snapshot, &["cursor", "move", "next"]);
  assert!(next.status.success(), "{}", stderr(&next));

  let edn = run_in(Some(&dir), &snapshot, &["cursor", "show", "--format", "edn"]);
  assert_edn_document(&edn, "cursor show --format edn");
  let json = run_in(Some(&dir), &snapshot, &["cursor", "show", "--format", "json"]);
  assert_json_document(&json, "cursor show --format json");

  let rejected = run_in(Some(&dir), &snapshot, &["cursor", "show", "--format", "yaml"]);
  assert!(!rejected.status.success());
  assert!(stderr(&rejected).contains("Expected human, edn, or json"), "{}", stderr(&rejected));
  let _ = fs::remove_dir_all(&dir);
}

#[test]
fn coverage_accepts_edn_and_ns_rejects_unknown_values() {
  let coverage = ["analyze", "weak-types", "--only", "coverage", "--summary-only", "--format"];
  assert_edn_stdout(&run(&[&coverage[..], &["edn"]].concat()), "weak-types --only coverage --format edn");
  assert_json_stdout(
    &run(&[&coverage[..], &["json"]].concat()),
    "weak-types --only coverage --format json",
  );

  let rejected = run(&["query", "ns", "--format", "yaml"]);
  assert!(!rejected.status.success());
  assert!(
    stderr(&rejected).contains("Expected human, edn, json, or cirru"),
    "{}",
    stderr(&rejected)
  );
}

/// This is a read-only CLI serialization/enumeration contract, not a language semantic test.
#[test]
fn query_defs_enumerates_names_filters_and_signatures_without_snapshot_parsing() {
  let directory = tempfile::tempdir().expect("isolated query project");
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy(FIXTURE, &snapshot).unwrap();
  let call = |args: &[&str]| run_in(Some(directory.path()), &snapshot, args);
  let operations = serde_json::json!([
    ["edit", "add-ns", "test-effects-graph.enumeration"],
    ["edit", "add-ns", "test-effects-graph.empty"],
    [
      "edit",
      "def",
      "test-effects-graph.enumeration/*cache",
      "--input-format",
      "cirru",
      "--code",
      "quote $ defref *cache ({} (:secret 99))"
    ],
    [
      "edit",
      "def",
      "test-effects-graph.enumeration/has-value?",
      "--input-format",
      "cirru",
      "--code",
      "quote $ defn has-value? (x) $ some? x"
    ],
    [
      "edit",
      "def",
      "test-effects-graph.enumeration/λ-计数!",
      "--input-format",
      "cirru",
      "--code",
      "quote $ defn λ-计数! (x) $ + x 1"
    ],
    [
      "edit",
      "schema",
      "test-effects-graph.enumeration/λ-计数!",
      "--code",
      "quote $ Fn Number (-> Number)",
      "--input-format",
      "cirru"
    ],
    ["edit", "meta", "test-effects-graph.enumeration/λ-计数!", "--tags", "macro,unit"],
    ["edit", "meta", "test-effects-graph.enumeration/has-value?", "--tags", "unit"],
    [
      "edit",
      "add-test",
      "test-effects-graph.enumeration/λ-计数!",
      "original-test",
      "--input-format",
      "cirru",
      "--code",
      "quote $ assert= 2 $ λ-计数! 1"
    ],
    [
      "edit",
      "meta",
      "test-effects-graph.enumeration/λ-计数!",
      "--add-example",
      "--input-format",
      "cirru",
      "--code",
      "quote $ λ-计数! 1"
    ]
  ])
  .to_string();
  let before = fs::read(&snapshot).unwrap();
  let preview = assert_json_document(
    &call(&["edit", "transaction", "--code", &operations, "--dry-run", "--format", "json"]),
    "preview enumeration fixture",
  );
  assert_eq!(fs::read(&snapshot).unwrap(), before);
  assert_json_document(
    &call(&[
      "edit",
      "transaction",
      "--code",
      &operations,
      "--expect-revision",
      preview["scoped_revision"].as_str().unwrap(),
      "--format",
      "json",
    ]),
    "create enumeration fixture",
  );
  let before_queries = fs::read(&snapshot).unwrap();
  let list = assert_json_document(
    &call(&["query", "defs", "test-effects-graph.enumeration", "--format", "json"]),
    "defs json",
  );
  assert_eq!(list["schema_version"], 1);
  assert_eq!(list["command"], "query.defs");
  assert!(list["revision"].as_str().unwrap().starts_with("md5:"));
  assert_eq!(list["diagnostics"], serde_json::json!([]));
  assert_eq!(list["next"], serde_json::json!([]));
  assert_eq!(
    list["data"],
    serde_json::json!({
      "namespace": "test-effects-graph.enumeration", "count": 3, "definition_count": 3,
      "filters": {"tag": null, "signatures": false},
      "definitions": [{"name": "*cache"}, {"name": "has-value?"}, {"name": "λ-计数!"}]
    })
  );
  let ns = assert_json_document(
    &call(&["query", "ns", "test-effects-graph.enumeration", "--format", "json"]),
    "namespace count",
  );
  assert_eq!(list["data"]["definition_count"], ns["data"]["definition_count"]);
  assert_eq!(
    stdout(&call(&["query", "defs", "test-effects-graph.enumeration"])),
    "Definitions: 3\n  *cache\n  has-value? [:unit]\n  λ-计数! [:macro,:unit] [schema]\n"
  );
  for definition in list["data"]["definitions"].as_array().unwrap() {
    let target = format!("test-effects-graph.enumeration/{}", definition["name"].as_str().unwrap());
    let value = assert_json_document(&call(&["query", "def", &target, "--raw", "--format", "json"]), "enumerated def");
    if target.ends_with("λ-计数!") {
      assert_eq!(value["data"]["tests"][0]["name"], "original-test");
      assert_eq!(value["data"]["examples"].as_array().unwrap().len(), 1);
    }
  }
  let signatures = assert_json_document(
    &call(&[
      "query",
      "defs",
      "test-effects-graph.enumeration",
      "--signatures",
      "--format",
      "json",
    ]),
    "defs signatures",
  );
  assert_eq!(signatures["data"]["definitions"][0]["signature"], "(untyped) defref *cache");
  assert_eq!(signatures["data"]["definitions"][1]["signature"], "(untyped) defn has-value? $ x");
  assert!(
    signatures["data"]["definitions"][2]["signature"]
      .as_str()
      .unwrap()
      .starts_with("Fn ")
  );
  let human = stdout(&call(&["query", "defs", "test-effects-graph.enumeration", "--signatures"]));
  for definition in signatures["data"]["definitions"].as_array().unwrap() {
    assert!(human.contains(definition["signature"].as_str().unwrap()));
  }
  let filtered = assert_json_document(
    &call(&[
      "query",
      "defs",
      "test-effects-graph.enumeration",
      "--tag",
      "macro",
      "--format",
      "json",
    ]),
    "filtered defs",
  );
  assert_eq!(filtered["data"]["count"], 1);
  assert_eq!(filtered["data"]["definition_count"], 3);
  assert_eq!(filtered["data"]["definitions"], serde_json::json!([{ "name": "λ-计数!" }]));
  let colon = assert_json_document(
    &call(&[
      "query",
      "defs",
      "test-effects-graph.enumeration",
      "--tag",
      ":macro",
      "--format",
      "json",
    ]),
    "colon tag",
  );
  assert_eq!(filtered, colon, "equivalent tag spellings share the result revision");
  assert_ne!(filtered["revision"], list["revision"]);
  assert_ne!(signatures["revision"], list["revision"]);
  let edn_output = call(&[
    "query",
    "defs",
    "test-effects-graph.enumeration",
    "--tag",
    ":macro",
    "--format",
    "edn",
  ]);
  assert_edn_document(&edn_output, "defs edn");
  let edn = cirru_edn::parse(&stdout(&edn_output)).unwrap();
  let expected = cirru_edn::parse(&format!(
    "{{}} (:schema-version 1) (:command |query.defs) (:revision |{}) (:diagnostics $ []) (:next $ [])\n  :data $ {{}} (:namespace |test-effects-graph.enumeration) (:count 1) (:definition-count 3)\n    :filters $ {{}} (:tag |macro) (:signatures false)\n    :definitions $ [] $ {{}} (:name |λ-计数!)",
    filtered["revision"].as_str().unwrap()
  )).unwrap();
  assert_eq!(edn, expected, "EDN and JSON envelopes carry equivalent data");
  for args in [
    vec!["query", "defs", "test-effects-graph.empty", "--format", "json"],
    vec![
      "query",
      "defs",
      "test-effects-graph.enumeration",
      "--tag",
      "absent",
      "--format",
      "json",
    ],
  ] {
    let empty = assert_json_document(&call(&args), "empty enumeration");
    assert_eq!(empty["data"]["count"], 0);
    assert_eq!(empty["data"]["definitions"], serde_json::json!([]));
    assert_eq!(
      empty["data"]["definition_count"],
      if args[2] == "test-effects-graph.empty" { 0 } else { 3 }
    );
  }
  assert_eq!(
    fs::read(&snapshot).unwrap(),
    before_queries,
    "all enumeration/follow-up queries are read-only"
  );
}

#[test]
fn query_defs_errors_keep_structured_stdout_and_reject_unknown_formats() {
  for format in ["edn", "json"] {
    for (namespace, tag, expected_code) in [
      ("missing.namespace", "unit", "E_QUERY_FAILED"),
      ("test-effects-graph.main", ":", "E_QUERY_FAILED"),
    ] {
      let output = run(&["query", "defs", namespace, "--tag", tag, "--format", format]);
      assert!(!output.status.success());
      if format == "edn" {
        assert_edn_stdout(&output, "defs error");
        assert!(stdout(&output).contains(expected_code));
      } else {
        let value = assert_json_stdout(&output, "defs error");
        assert_eq!(value["command"], "query.defs");
        assert!(value["data"].is_null());
        assert!(value["revision"].is_null());
        assert_eq!(value["diagnostics"][0]["code"], expected_code);
        assert_eq!(value["diagnostics"][0]["severity"], "error");
        assert_eq!(value["diagnostics"][0]["target"], namespace);
      }
    }
  }
  let output = run_in(
    None,
    Path::new("does-not-exist.cirru"),
    &["query", "defs", "app.main", "--format", "yaml"],
  );
  assert!(!output.status.success());
  assert!(output.stdout.is_empty());
  assert!(stderr(&output).contains("Unsupported query output format 'yaml'"));
  assert!(!stderr(&output).contains("does not exist"), "reject format before Snapshot I/O");
}

/// Git/source-metadata evidence and transport are CLI contracts, not language semantics.
#[test]
fn program_diff_formats_preserve_value_schema_evidence_and_widening_gate() {
  use cirru_edn::Edn;

  let directory = tempfile::tempdir().expect("isolated program-diff project");
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy(FIXTURE, &snapshot).unwrap();
  let call = |args: &[&str]| run_in(Some(directory.path()), &snapshot, args);
  let mutate = |operations: serde_json::Value| {
    let transaction = operations.to_string();
    let preview = assert_json_document(
      &call(&["edit", "transaction", "--code", &transaction, "--dry-run", "--format", "json"]),
      "preview metadata transaction",
    );
    assert_json_document(
      &call(&[
        "edit",
        "transaction",
        "--code",
        &transaction,
        "--expect-revision",
        preview["scoped_revision"].as_str().unwrap(),
        "--format",
        "json",
      ]),
      "apply metadata transaction",
    );
  };
  let git = |args: &[&str]| {
    let output = Command::new("git")
      .current_dir(directory.path())
      .args([
        "-c",
        "user.name=Calcit Fixture",
        "-c",
        "user.email=calcit-fixture@example.invalid",
        "-c",
        "commit.gpgsign=false",
      ])
      .arg("-c")
      .arg(format!("core.hooksPath={}", directory.path().join("no-hooks").display()))
      .args(args)
      .output()
      .expect("fixture git should run");
    assert!(output.status.success(), "git {args:?}: {}", stderr(&output));
  };
  let target = "test-effects-graph.program-diff/Probe";
  let amount = "test-effects-graph.program-diff/amount";
  assert_json_document(&call(&["query", "config", "--format", "json"]), "fixture config");
  mutate(serde_json::json!([
    ["edit", "add-ns", "test-effects-graph.program-diff"],
    [
      "edit",
      "def",
      target,
      "--input-format",
      "cirru",
      "--code",
      "quote $ defstruct Probe (:value 'Number)"
    ],
    ["edit", "schema", target, "--input-format", "cirru", "--code", "quote 'Struct"],
    ["edit", "def", amount, "--input-format", "cirru", "--code", "quote $ def amount 1"],
    ["edit", "schema", amount, "--input-format", "cirru", "--code", "quote 'Number"]
  ]));
  git(&["init", "--quiet"]);
  git(&["add", "calcit.cirru"]);
  git(&["commit", "--quiet", "-m", "Original schema"]);
  mutate(serde_json::json!([[
    "edit",
    "schema",
    target,
    "--input-format",
    "cirru",
    "--code",
    "quote 'StructDef"
  ]]));
  let before_reports = fs::read(&snapshot).unwrap();
  let readback = assert_json_document(&call(&["query", "def", target, "--format", "json"]), "schema readback");
  assert_eq!(readback["data"]["schema"], "'StructDef");
  let json = assert_json_document(
    &call(&["analyze", "program-diff", "HEAD", "--format", "json", "--fail-on-widening"]),
    "incomparable kinds require review but are not widening",
  );
  let evidence = &json["data"]["evidence"];
  assert_eq!(evidence["classification"], "semantic-change");
  assert_eq!(evidence["semantic_review_required"], true);
  assert_eq!(evidence["categories"], serde_json::json!(["schema-signature"]));
  assert_eq!(evidence["schema_widening"], serde_json::json!([]));
  assert_eq!(evidence["changes"].as_array().unwrap().len(), 1);
  let change = &evidence["changes"][0];
  assert_eq!(change["definition"], target);
  assert_eq!(change["schema_direction"], "changed");
  assert_eq!(change["path"], "files/test-effects-graph.program-diff/defs/Probe/schema");

  let edn = call(&["analyze", "program-diff", "HEAD", "--format", "edn"]);
  assert_edn_document(&edn, "program-diff EDN");
  let root = cirru_edn::parse(&stdout(&edn)).unwrap().view_map().unwrap();
  let data = root.tag_get("data").unwrap().view_map().unwrap();
  let native_evidence = data.tag_get("evidence").unwrap().view_map().unwrap();
  assert_eq!(native_evidence.tag_get("semantic-review-required"), Some(&Edn::Bool(true)));
  for (edn_key, json_key) in [
    ("classification", "classification"),
    ("before-revision", "before_revision"),
    ("after-revision", "after_revision"),
  ] {
    assert_eq!(
      native_evidence.tag_get(edn_key),
      Some(&Edn::str(evidence[json_key].as_str().unwrap()))
    );
  }
  let changes = native_evidence.tag_get("changes").unwrap().view_list().unwrap();
  assert_eq!(changes.len(), 1);
  let native_change = changes.get(0).unwrap().view_map().unwrap();
  for key in ["category", "definition", "path"] {
    assert_eq!(native_change.tag_get(key), Some(&Edn::str(change[key].as_str().unwrap())));
  }
  assert_eq!(native_change.tag_get("schema-direction"), Some(&Edn::str("changed")));
  let human = call(&["analyze", "program-diff", "HEAD"]);
  assert!(human.status.success(), "{}", stderr(&human));
  for text in [
    "# Program Diff",
    "classification: semantic-change",
    "semantic review required: true",
    "schema-signature",
    "StructDef",
  ] {
    assert!(stdout(&human).contains(text), "missing {text}: {}", stdout(&human));
  }
  assert_eq!(fs::read(&snapshot).unwrap(), before_reports);
  git(&["add", "calcit.cirru"]);
  git(&["commit", "--quiet", "-m", "Correct prototype schema"]);
  let historical = assert_json_document(
    &call(&["analyze", "program-diff", "HEAD", "--base", "HEAD^", "--format", "json"]),
    "two-ref program-diff",
  );
  assert_eq!(historical["data"]["evidence"], *evidence);
  assert_eq!(fs::read(&snapshot).unwrap(), before_reports);

  mutate(serde_json::json!([[
    "edit",
    "schema",
    amount,
    "--input-format",
    "cirru",
    "--code",
    "quote 'Dynamic"
  ]]));
  let before_gate = fs::read(&snapshot).unwrap();
  let widened = call(&["analyze", "program-diff", "HEAD", "--format", "json", "--fail-on-widening"]);
  assert!(!widened.status.success(), "actual widening must still fail");
  assert!(stderr(&widened).contains("Schema widening"));
  let widened = assert_json_stdout(&widened, "widening report");
  assert_eq!(widened["data"]["evidence"]["schema_widening"], serde_json::json!([amount]));
  assert_eq!(
    widened["data"]["evidence"]["changes"][0]["widened_slots"],
    serde_json::json!(["schema"])
  );
  assert_eq!(fs::read(&snapshot).unwrap(), before_gate);
}

/// A Git baseline written before the type storage migration is read-only history:
/// program-diff compares its in-memory `edit format` normalization (#2503).
#[test]
fn program_diff_normalizes_legacy_type_storage_in_git_baseline() {
  const LEGACY_BASELINE: &str = r#"{} (:package |app)
  :version |0.0.0
  :entries $ {}
    :default $ {} (:mode :native) (:init-fn |app.main/main!) (:reload-fn |app.main/main!)
      :modules $ []
  :files $ {}
    |app.main $ %{} :FileEntry
      :ns $ %{} :CodeEntry (:doc |) (:code $ quote (ns app.main)) (:examples $ []) (:schema nil)
      :defs $ {}
        |Store $ %{} :CodeEntry (:doc |)
          :code $ quote (defstruct Store (:count 'Number))
          :examples $ []
          :schema $ :: 'StructDef
        |main! $ %{} :CodeEntry (:doc |)
          :code $ quote (defn main! (xs) (assert-type xs $ :: 'List 'Number) (count xs))
          :examples $ []
          :schema $ :: 'Fn $ {} (:args $ [] 'Dynamic) (:return 'Number)
"#;

  let directory = tempfile::tempdir().expect("isolated program-diff project");
  let snapshot = directory.path().join("calcit.cirru");
  fs::write(&snapshot, LEGACY_BASELINE).unwrap();
  let call = |args: &[&str]| run_in(Some(directory.path()), &snapshot, args);
  let git = |args: &[&str]| {
    let output = Command::new("git")
      .current_dir(directory.path())
      .args([
        "-c",
        "user.name=Calcit Fixture",
        "-c",
        "user.email=calcit-fixture@example.invalid",
        "-c",
        "commit.gpgsign=false",
      ])
      .arg("-c")
      .arg(format!("core.hooksPath={}", directory.path().join("no-hooks").display()))
      .args(args)
      .output()
      .expect("fixture git should run");
    assert!(output.status.success(), "git {args:?}: {}", stderr(&output));
  };
  git(&["init", "--quiet"]);
  git(&["add", "calcit.cirru"]);
  git(&["commit", "--quiet", "-m", "Legacy type storage"]);

  // Execution keeps rejecting the retired storage; only the read-only view normalizes it.
  let strict = call(&["--check-only"]);
  assert!(!strict.status.success());
  assert!(stderr(&strict).contains("E_LEGACY_SYNTAX"), "{}", stderr(&strict));

  let formatted = call(&["edit", "format"]);
  assert!(formatted.status.success(), "{}", stderr(&formatted));
  let canonical = fs::read_to_string(&snapshot).unwrap();
  assert!(canonical.contains(":schema $ quote StructDef"), "{canonical}");
  assert!(canonical.contains("quote $ Fn Dynamic (-> Number)"), "{canonical}");

  let format_only = call(&["analyze", "program-diff", "HEAD", "--format", "json", "--fail-on-widening"]);
  assert!(
    stderr(&format_only).contains("compared its `edit format` normalization in memory"),
    "{}",
    stderr(&format_only)
  );
  let report = assert_json_document(&format_only, "legacy baseline program-diff");
  let evidence = &report["data"]["evidence"];
  assert_eq!(evidence["classification"], "canonical-format-only");
  assert_eq!(evidence["semantic_review_required"], false);
  assert_eq!(evidence["changes"], serde_json::json!([]));
  assert_eq!(evidence["schema_widening"], serde_json::json!([]));
  assert_ne!(evidence["before_revision"], evidence["after_revision"]);
  let def_diff = call(&["analyze", "program-diff", "HEAD", "--def", "app.main/Store"]);
  assert!(def_diff.status.success(), "{}", stderr(&def_diff));
  let call_graph = call(&["analyze", "call-graph", "--diff", "HEAD"]);
  assert!(call_graph.status.success(), "{}", stderr(&call_graph));
  assert!(
    stderr(&call_graph).contains("compared its `edit format` normalization in memory"),
    "{}",
    stderr(&call_graph)
  );

  git(&["add", "calcit.cirru"]);
  git(&["commit", "--quiet", "-m", "Format snapshot"]);
  let two_ref = assert_json_document(
    &call(&["analyze", "program-diff", "HEAD", "--base", "HEAD^", "--format", "json"]),
    "two-ref legacy baseline",
  );
  assert_eq!(two_ref["data"]["evidence"]["classification"], "canonical-format-only");
  assert_eq!(fs::read_to_string(&snapshot).unwrap(), canonical);

  // A real widening against the legacy baseline is still classified and gated.
  fs::write(
    &snapshot,
    canonical.replace("quote $ Fn Dynamic (-> Number)", "quote $ Fn Dynamic (-> Dynamic)"),
  )
  .unwrap();
  let widened = run_in(
    Some(directory.path()),
    &snapshot,
    &["analyze", "program-diff", "HEAD^", "--format", "json", "--fail-on-widening"],
  );
  assert!(!widened.status.success(), "actual widening must still fail");
  assert!(stderr(&widened).contains("Schema widening"), "{}", stderr(&widened));
  let widened = assert_json_stdout(&widened, "widening against legacy baseline");
  let evidence = &widened["data"]["evidence"];
  assert_eq!(evidence["classification"], "semantic-change");
  assert_eq!(evidence["schema_widening"], serde_json::json!(["app.main/main!"]));
  assert_eq!(evidence["changes"].as_array().unwrap().len(), 1);
  assert_eq!(evidence["changes"][0]["schema_direction"], "widened");
  assert_eq!(evidence["changes"][0]["widened_slots"], serde_json::json!(["return"]));

  // Storage that `edit format` cannot migrate is reported, not treated as equivalent.
  fs::write(
    &snapshot,
    LEGACY_BASELINE.replace("(:return 'Number)", "(:return $ :: 'Optional 'Number)"),
  )
  .unwrap();
  git(&["commit", "--quiet", "-am", "Removed Optional storage"]);
  fs::write(&snapshot, &canonical).unwrap();
  let unsupported = call(&["analyze", "program-diff", "HEAD", "--format", "json"]);
  assert!(!unsupported.status.success());
  assert!(unsupported.stdout.is_empty());
  let message = stderr(&unsupported);
  assert!(
    message.contains("read-only `edit format` normalization does not support") && message.contains("E_LEGACY_SYNTAX"),
    "{message}"
  );
}

#[test]
fn program_diff_normalizes_legacy_require_lists_in_git_baseline() {
  const LEGACY_REQUIRE_BASELINE: &str = r#"{} (:package |app)
  :version |0.0.0
  :entries $ {}
    :default $ {} (:mode :native) (:init-fn |app.main/main!) (:reload-fn |app.main/main!)
      :modules $ []
  :files $ {}
    |app.lib $ %{} :FileEntry
      :ns $ %{} :CodeEntry (:doc |) (:code $ quote (ns app.lib)) (:examples $ []) (:schema nil)
      :defs $ {}
        |helper $ %{} :CodeEntry (:doc |)
          :code $ quote (defn helper (x) x)
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
    |app.main $ %{} :FileEntry
      :ns $ %{} :CodeEntry (:doc |) (:code $ quote $ ns app.main $ :require ([] app.lib :refer $ [] helper)) (:examples $ []) (:schema nil)
      :defs $ {}
        |main! $ %{} :CodeEntry (:doc |)
          :code $ quote (defn main! () (helper 1))
          :examples $ []
          :schema $ quote $ Fn (-> Number)
"#;

  let directory = tempfile::tempdir().expect("isolated program-diff require project");
  let snapshot = directory.path().join("calcit.cirru");
  fs::write(&snapshot, LEGACY_REQUIRE_BASELINE).unwrap();
  let call = |args: &[&str]| run_in(Some(directory.path()), &snapshot, args);
  let git = |args: &[&str]| {
    let output = Command::new("git")
      .current_dir(directory.path())
      .args([
        "-c",
        "user.name=Calcit Fixture",
        "-c",
        "user.email=calcit-fixture@example.invalid",
        "-c",
        "commit.gpgsign=false",
      ])
      .arg("-c")
      .arg(format!("core.hooksPath={}", directory.path().join("no-hooks").display()))
      .args(args)
      .output()
      .expect("fixture git should run");
    assert!(output.status.success(), "git {args:?}: {}", stderr(&output));
  };
  git(&["init", "--quiet"]);
  git(&["add", "calcit.cirru"]);
  git(&["commit", "--quiet", "-m", "Legacy require list"]);

  let formatted = call(&["edit", "format"]);
  assert!(formatted.status.success(), "{}", stderr(&formatted));

  let diff_output = call(&["analyze", "program-diff", "HEAD", "--format", "json", "--fail-on-widening"]);
  let report = assert_json_document(&diff_output, "legacy require baseline program-diff");
  let evidence = &report["data"]["evidence"];
  assert_eq!(evidence["classification"], "canonical-format-only", "{report}");
  assert_eq!(evidence["semantic_review_required"], false);
  assert_eq!(evidence["changes"], serde_json::json!([]));
}

/// #2518: `<package>.$meta` is generated from the Snapshot path, so editors need to tell it apart
/// from Snapshot source without guessing from the name.
#[test]
fn query_ns_marks_generated_namespaces() {
  let list = assert_json_document(&run(&["query", "ns", "--format", "json"]), "query ns --format json");
  let namespaces = list["data"]["namespaces"].as_array().expect("namespaces");
  assert!(namespaces.iter().any(|ns| ns == "test-effects-graph.$meta"), "{list}");
  assert_eq!(list["data"]["generated"], serde_json::json!(["test-effects-graph.$meta"]));

  let human = run(&["query", "ns"]);
  assert!(human.status.success(), "{}", stderr(&human));
  assert!(
    stdout(&human).contains("test-effects-graph.$meta (generated, not in Snapshot)"),
    "{}",
    stdout(&human)
  );

  let details = assert_json_document(
    &run(&["query", "ns", "test-effects-graph.$meta", "--format", "json"]),
    "query ns <generated> --format json",
  );
  assert_eq!(details["data"]["generated"], true);

  let cirru = run(&["query", "ns", "test-effects-graph.$meta", "--format", "cirru"]);
  assert!(!cirru.status.success(), "generated namespace has no FileEntry source");
  assert!(stderr(&cirru).contains("not stored in the Snapshot"), "{}", stderr(&cirru));
}

#[test]
fn weak_types_lists_open_family_types_with_reasons_in_edn_and_json() {
  let open_family = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/open-family-types.cirru"));
  let json = assert_json_document(
    &run_in(
      None,
      open_family,
      &["analyze", "weak-types", "--only", "schema-open", "--format", "json"],
    ),
    "analyze weak-types --only schema-open --format json",
  );
  assert!(
    json["data"]["summary"]["kinds"]["schema-open"].as_u64().is_some_and(|n| n > 0),
    "{json}"
  );
  let defs = json["data"]["definitions"].as_array().expect("definitions");
  let call_any = defs.iter().find(|d| d["id"] == "app.main/call-any").expect("call-any listed");
  assert_eq!(call_any["occurrences"][0]["kind"], "schema-open");
  assert_eq!(call_any["occurrences"][0]["intent"], "intentional-open");
  assert_eq!(call_any["occurrences"][0]["detail"], "schema-open:AnyFn:arg:open=reflect");

  let edn = run_in(
    None,
    open_family,
    &["analyze", "weak-types", "--only", "schema-open", "--format", "edn"],
  );
  assert_edn_document(&edn, "analyze weak-types --only schema-open --format edn");
  assert!(stdout(&edn).contains("schema-open:AnyFn:arg:open=reflect"), "{}", stdout(&edn));
}

#[test]
fn weak_types_distinguishes_reviewed_js_null_boundaries_in_edn_and_json() {
  let directory = tempfile::tempdir().expect("isolated reviewed js-null project");
  let snapshot = directory.path().join("calcit.cirru");
  fs::write(
    &snapshot,
    r#"
{}
  :about "|reviewed JS null boundary fixture"
  :package |app
  :entries $ {} $ :default
    {}
      :description "|fixture"
      :init-fn 'app.main/main!
      :mode :js
      :reload-fn 'app.main/reload!
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'app.main
    %{} 'FileEntry
      :defs $ {}
        'format-json $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :schema $ quote $ Fn JsObject (-> $ JsNullish JsObject) (:features :js-ffi)
          :code $ quote
            defn format-json (value)
              js/JSON.stringify value (assert-type nil $ JsNullish JsObject) 2
        'main! $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :schema $ quote $ Fn (-> Unit)
          :code $ quote
            defn main! ()
              , &unit
        'reload! $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :schema $ quote $ Fn (-> Unit) (:features :js-ffi)
          :code $ quote
            defn reload! ()
              js/JSON.stringify (js-object) nil 2
              , &unit
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote (ns app.main)
"#,
  )
  .expect("write fixture snapshot");

  let check = run_in(None, &snapshot, &["--check-only", "--all-defs"]);
  assert!(
    check.status.success(),
    "check-only failed:\nstdout: {}\nstderr: {}",
    stdout(&check),
    stderr(&check)
  );

  let json = assert_json_document(
    &run_in(
      None,
      &snapshot,
      &["analyze", "weak-types", "--only", "code-nil", "--format", "json"],
    ),
    "analyze weak-types --only code-nil --format json",
  );
  assert_eq!(json["data"]["summary"]["kinds"]["code-nil"], 2);
  assert_eq!(json["data"]["summary"]["intents"]["intentional-js-ffi"], 1);
  assert_eq!(json["data"]["summary"]["intents"]["unresolved"], 1);
  let defs = json["data"]["definitions"].as_array().expect("definitions");
  let reviewed = defs.iter().find(|d| d["id"] == "app.main/format-json").expect("format-json listed");
  assert_eq!(reviewed["occurrences"][0]["kind"], "code-nil");
  assert_eq!(reviewed["occurrences"][0]["intent"], "intentional-js-ffi");
  assert_eq!(reviewed["occurrences"][0]["detail"], "code-nil:assert-type");
  let unreviewed = defs.iter().find(|d| d["id"] == "app.main/reload!").expect("reload! listed");
  assert_eq!(unreviewed["occurrences"][0]["kind"], "code-nil");
  assert_eq!(unreviewed["occurrences"][0]["intent"], "unresolved");

  let debt_only = assert_json_document(
    &run_in(
      None,
      &snapshot,
      &[
        "analyze",
        "weak-types",
        "--only",
        "code-nil",
        "--intent",
        "unresolved,declared-unit",
        "--format",
        "json",
      ],
    ),
    "analyze weak-types --only code-nil --intent unresolved,declared-unit --format json",
  );
  assert_eq!(debt_only["data"]["summary"]["kinds"]["code-nil"], 1);
  assert_eq!(debt_only["data"]["definitions"].as_array().expect("debt defs").len(), 1);
  assert_eq!(debt_only["data"]["definitions"][0]["id"], "app.main/reload!");

  let edn = run_in(None, &snapshot, &["analyze", "weak-types", "--only", "code-nil", "--format", "edn"]);
  assert_edn_document(&edn, "analyze weak-types --only code-nil --format edn");
  let edn_text = stdout(&edn);
  assert!(edn_text.contains("code-nil:assert-type"), "{edn_text}");
  assert!(edn_text.contains("intentional-js-ffi"), "{edn_text}");
}

#[test]
fn test_runner_json_omits_stale_warn_dyn_method_stderr_and_query_search_accepts_ns() {
  let directory = tempfile::tempdir().expect("isolated test workspace");
  let snapshot = directory.path().join("calcit.cirru");
  fs::write(
    &snapshot,
    r#"{} (:package |app) (:version |0.0.1)
  :entries $ {}
    :default $ {} (:description |) (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/reload!)
      :modules $ []
      :type-slots $ {}
  :files $ {}
    |app.main $ %{} :FileEntry
      :defs $ {}
        |unwrap-option $ %{} :CodeEntry (:doc |)
          :code $ quote
            defn unwrap-option (x) (.unwrap x)
          :examples $ []
          :tests $ []
            {} (:name |unwrap-some) (:tags $ #{})
              :code $ quote
                assert= 42 $ unwrap-option (Option :some 42)
          :schema $ quote $ Fn (Option Number) (-> Number)
        |main! $ %{} :CodeEntry (:doc |)
          :code $ quote
            defn main! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        |reload! $ %{} :CodeEntry (:doc |)
          :code $ quote
            defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} :CodeEntry (:doc |)
        :code $ quote (ns app.main)
        :examples $ []
        :schema nil
"#,
  )
  .expect("write snapshot");

  let test_output = run_in(None, &snapshot, &["test", "--require-match", "--format", "json"]);
  let test_json = assert_json_document(&test_output, "calcit test --format json");
  assert_eq!(test_json["passed"], 1, "{test_json}");
  assert!(
    !stderr(&test_output).contains("[warn-dyn-method]"),
    "stderr must not contain stale [warn-dyn-method] noise: {}",
    stderr(&test_output)
  );

  let via_ns = assert_json_document(
    &run_in(
      None,
      &snapshot,
      &["query", "search", "unwrap-option", "--ns", "app.main", "--format", "json"],
    ),
    "query search --ns --format json",
  );
  let via_filter = assert_json_document(
    &run_in(
      None,
      &snapshot,
      &["query", "search", "unwrap-option", "--filter", "app.main", "--format", "json"],
    ),
    "query search --filter --format json",
  );
  assert_eq!(via_ns["data"], via_filter["data"]);

  let conflict = run_in(
    None,
    &snapshot,
    &[
      "query",
      "search",
      "unwrap-option",
      "--filter",
      "app.main",
      "--ns",
      "app.main",
      "--format",
      "json",
    ],
  );
  assert!(!conflict.status.success(), "passing both --filter and --ns must fail");
}
