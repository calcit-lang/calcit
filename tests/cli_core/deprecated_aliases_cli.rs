//! CLI entries deprecated in #1566 and #2033.
//!
//! Removed entries fail before argument parsing with one line naming the
//! replacement, and never write the snapshot. Active replacement forms keep
//! their stdout contract and print no deprecation hint on stderr.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use calcit::test_support::{CheckOptions, InProcessSession};

const HINT_PREFIX: &str = "[Deprecated] `calcit ";

const MINIMAL_PROJECT_SNAPSHOT: &str = r#"
{}
  :package |app
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/reload!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'app.main
    %{} 'FileEntry
      :defs $ {}
        'items $ %{} 'CodeEntry (:doc |)
          :code $ quote $ def items $ [] 1 2 3 4
          :examples $ []
            quote $ count items
            quote $ first items
            quote $ last items
          :schema nil
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () (+ 1 2)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'nested $ %{} 'CodeEntry (:doc |)
          :code $ quote $ def nested $ [] 1 ([] 2 3) 4
          :examples $ []
          :schema nil
        'reload! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.main (:require)
"#;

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

fn hint_lines(output: &Output) -> Vec<String> {
  String::from_utf8_lossy(&output.stderr)
    .lines()
    .filter(|line| line.starts_with(HINT_PREFIX))
    .map(str::to_owned)
    .collect()
}

/// A removed entry exits non-zero with an empty stdout, names its replacement on
/// stderr, and leaves the snapshot file untouched.
fn assert_removed(snapshot: &Path, old: &[&str], replacement: &str) {
  let before = fs::read(snapshot).ok();
  let output = run_calcit(snapshot, old);
  let stderr = String::from_utf8_lossy(&output.stderr);
  assert!(
    !output.status.success(),
    "{old:?} should be rejected\nstdout:\n{}",
    String::from_utf8_lossy(&output.stdout)
  );
  assert!(output.stdout.is_empty(), "{old:?} should not report on stdout");
  assert!(
    stderr.contains("was removed in 0.31.0") || stderr.contains("was removed in 0.41.0") || stderr.contains("was removed in 0.53.0"),
    "{old:?} should say it was removed: {stderr}"
  );
  assert!(stderr.contains(replacement), "{old:?} should name `{replacement}`: {stderr}");
  assert!(
    stderr.contains("docs/run/upgrade.md"),
    "{old:?} should point at the upgrade notes: {stderr}"
  );
  assert_eq!(fs::read(snapshot).ok(), before, "{old:?} must not write the snapshot");
}

struct TempProject(PathBuf);

impl TempProject {
  fn create(name: &str) -> Self {
    let path = std::env::temp_dir().join(format!("calcit-deprecated-aliases-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&path);
    fs::create_dir_all(&path).expect("temporary project should create");
    let project = Self(path);
    fs::write(project.snapshot(), MINIMAL_PROJECT_SNAPSHOT).expect("write minimal snapshot");
    project
  }

  fn snapshot(&self) -> PathBuf {
    self.0.join("calcit.cirru")
  }
}

impl Drop for TempProject {
  fn drop(&mut self) {
    let _ = fs::remove_dir_all(&self.0);
  }
}

fn edit_ok(project: &TempProject, args: &[&str]) -> Output {
  let output = run_calcit(&project.snapshot(), args);
  assert!(output.status.success(), "{args:?}: {}", String::from_utf8_lossy(&output.stderr));
  output
}

fn snapshot_text(project: &TempProject) -> String {
  fs::read_to_string(project.snapshot()).expect("snapshot should read")
}

fn cursor_json(project: &TempProject) -> String {
  String::from_utf8_lossy(&edit_ok(project, &["cursor", "show", "--format", "json"]).stdout)
    .replace(&project.0.display().to_string(), "<project>")
}

/// Converts a Cirru EDN envelope to JSON with the key spelling of the JSON envelope (`-` as `_`).
fn edn_to_json(value: &cirru_edn::Edn) -> serde_json::Value {
  use cirru_edn::Edn;
  match value {
    Edn::Nil => serde_json::Value::Null,
    Edn::Bool(value) => serde_json::Value::Bool(*value),
    Edn::Number(value) => serde_json::json!(*value),
    Edn::Str(value) => serde_json::Value::String(value.to_string()),
    Edn::Tag(value) => serde_json::Value::String(value.ref_str().to_owned()),
    Edn::List(values) => serde_json::Value::Array(values.0.iter().map(edn_to_json).collect()),
    Edn::Map(fields) => serde_json::Value::Object(
      fields
        .0
        .iter()
        .map(|(key, value)| {
          let Edn::Tag(key) = key else {
            panic!("EDN envelope keys should be tags: {key:?}");
          };
          (key.ref_str().replace('-', "_"), edn_to_json(value))
        })
        .collect(),
    ),
    other => panic!("unexpected EDN value in an analysis envelope: {other:?}"),
  }
}

/// Numbers become f64 (EDN has one number type) and timing fields are dropped.
fn normalize_report(value: &serde_json::Value) -> serde_json::Value {
  match value {
    serde_json::Value::Object(fields) => serde_json::Value::Object(
      fields
        .iter()
        .filter(|(key, _)| key.as_str() != "duration_ms")
        .map(|(key, value)| (key.clone(), normalize_report(value)))
        .collect(),
    ),
    serde_json::Value::Array(values) => serde_json::Value::Array(values.iter().map(normalize_report).collect()),
    serde_json::Value::Number(number) => serde_json::json!(number.as_f64().expect("finite number")),
    other => other.clone(),
  }
}

fn collect_codes(value: &serde_json::Value, codes: &mut Vec<String>) {
  match value {
    serde_json::Value::Object(map) => {
      for (key, item) in map {
        match (key.as_str(), item) {
          ("code", serde_json::Value::String(code)) => codes.push(code.clone()),
          _ => collect_codes(item, codes),
        }
      }
    }
    serde_json::Value::Array(items) => items.iter().for_each(|item| collect_codes(item, codes)),
    _ => {}
  }
}

/// One representative rejection per retired CLI subcommand.
#[test]
fn removed_cli_entries_report_replacement_without_writing() {
  let snapshot = Path::new("calcit/test.cirru");
  let cases: &[(&[&str], &str)] = &[
    (&["analyze", "check-types", "--summary-only"], "weak-types --only coverage"),
    (&["analyze", "deprecated", "--format", "json"], "weak-types --only deprecated-call"),
    (
      &["analyze", "dynamic-methods", "--format", "json"],
      "weak-types --only dynamic-method",
    ),
    (&["analyze", "check-public", "--ns", "calcit.test"], "--check-only --ns"),
    (&["analyze", "quality", "--format", "json"], "weak-types"),
    (&["analyze", "count-calls"], "call-graph --counts"),
    (&["analyze", "call-graph-diff", "HEAD"], "call-graph --diff"),
    (&["analyze", "js-escape", "a?"], "has no replacement"),
    (&["analyze", "js-unescape", "a_$q_"], "has no replacement"),
    (&["query", "pkg"], "`calcit query config`"),
    (&["query", "modules"], "`calcit config modules`"),
    (&["query", "host-procs"], "has no replacement"),
    (
      &["docs", "read-lines", "cirru-syntax.md", "--start", "4"],
      "docs read <file> --start",
    ),
    (&["cirru", "show-guide"], "`calcit docs read cirru-syntax.md`"),
    (&["tree", "batch-delete", "app.main/items", "--paths", "@2.1"], "edit transaction"),
    (
      &["tree", "insert-before", "app.main/items", "--path", "@2.2", "--code", "quote 9"],
      "tree insert --at before",
    ),
    (
      &["tree", "insert-after", "app.main/items", "--path", "@2.2", "--code", "quote 9"],
      "tree insert --at after",
    ),
    (
      &["tree", "insert-child", "app.main/items", "--path", "@2", "--code", "quote 9"],
      "tree insert --at prepend-child",
    ),
    (
      &["tree", "append-child", "app.main/items", "--path", "@2", "--code", "quote 9"],
      "tree insert --at append-child",
    ),
    (&["tree", "swap-next", "app.main/items", "--path", "@2.1"], "tree swap --with next"),
    (&["tree", "swap-prev", "app.main/items", "--path", "@2.2"], "tree swap --with prev"),
    (
      &["edit", "rm-example", "app.main/items", "1"],
      "`calcit edit meta <ns/def> --examples`",
    ),
    (&["edit", "ns-doc", "app.main", "Demo namespace."], "`calcit edit ns <ns>`"),
    (&["cursor", "child", "1"], "cursor move child"),
    (&["cursor", "next"], "cursor move next"),
    (&["cursor", "prev"], "cursor move prev"),
    (&["cursor", "parent"], "cursor move parent"),
    (&["cursor", "forward"], "cursor move forward"),
    (&["cursor", "backward"], "cursor move backward"),
    (&["cursor", "back"], "cursor move back"),
    (&["cursor", "slurp-next"], "cursor apply slurp-next"),
    (&["cursor", "barf-last"], "cursor apply barf-last"),
    (&["cursor", "barf-first"], "cursor apply barf-first"),
    (&["cursor", "slurp-prev"], "cursor apply slurp-prev"),
    (&["cursor", "duplicate"], "cursor apply duplicate"),
    (&["cursor", "anchor"], "was removed in 0.53.0"),
    (&["cursor", "marks"], "was removed in 0.53.0"),
    (&["cursor", "clipboard"], "was removed in 0.53.0"),
  ];
  for (old, replacement) in cases {
    assert_removed(snapshot, old, replacement);
  }
}

#[test]
fn removed_transaction_operations_are_rejected_without_writing() {
  let project = TempProject::create("removed-tx-ops");
  let before = snapshot_text(&project);
  let cases: &[(&str, &str, &str)] = &[
    (
      r#"[["tree","batch-delete","app.main/items","--paths","@2.1","--paths","@2.3"]]"#,
      "Transaction operation 1 uses `tree batch-delete`, which was removed in 0.31.0",
      "tree delete",
    ),
    (
      r#"[["edit","rm-example","app.main/items","1"]]"#,
      "Transaction operation 1 uses `edit rm-example`, which was removed in 0.31.0",
      "edit meta",
    ),
    (
      r#"[["tree","insert-after","app.main/items","--path","@2.4","--code","quote 5"]]"#,
      "Transaction operation 1 uses `tree insert-after`, which was removed in 0.31.0",
      "`tree insert --at after`",
    ),
  ];
  for (tx_json, expected_msg, expected_replacement) in cases {
    let output = run_calcit(&project.snapshot(), &["edit", "transaction", "--code", tx_json]);
    assert!(!output.status.success(), "{tx_json} should fail");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
      stderr.contains(expected_msg) && stderr.contains(expected_replacement),
      "{tx_json}: {stderr}"
    );
  }
  assert_eq!(before, snapshot_text(&project));
}

#[test]
fn weak_types_views_offer_edn_equivalent_to_json() {
  for (snapshot, view) in [
    ("calcit/test.cirru", "coverage"),
    ("calcit/test.cirru", "deprecated-call"),
    ("calcit/test-wasm.cirru", "dynamic-method"),
    ("tests/fixtures/option-nil-roundtrip.cirru", "option-nil-roundtrip"),
    ("tests/fixtures/option-nil-roundtrip.cirru", "legacy-migration"),
  ] {
    let args = |format| vec!["analyze", "weak-types", "--only", view, "--format", format];
    let json = run_calcit(Path::new(snapshot), &args("json"));
    let edn = run_calcit(Path::new(snapshot), &args("edn"));
    assert!(edn.status.success(), "{view}: {}", String::from_utf8_lossy(&edn.stderr));
    assert!(
      hint_lines(&json).is_empty() && hint_lines(&edn).is_empty(),
      "{view} must not print a hint"
    );
    let json: serde_json::Value = serde_json::from_slice(&json.stdout).expect("stdout should be exactly one JSON document");
    let edn = cirru_edn::parse(&String::from_utf8_lossy(&edn.stdout)).expect("stdout should be exactly one Cirru EDN document");
    assert_eq!(
      normalize_report(&edn_to_json(&edn)),
      normalize_report(&json),
      "{snapshot} --only {view}: EDN and JSON envelopes differ"
    );
  }
}

#[test]
fn weak_types_views_reject_options_they_cannot_honor() {
  let snapshot = Path::new("calcit/test.cirru");
  for args in [
    &["analyze", "weak-types", "--only", "coverage,code-nil"][..],
    &["analyze", "weak-types", "--only", "dynamic-method", "--ns", "app.main"][..],
    &["analyze", "weak-types", "--coverage-level", "none"][..],
    &["analyze", "weak-types", "--only", "option-nil-roundtrip", "--incremental"][..],
    &["analyze", "weak-types", "--only", "legacy-migration", "--intent", "unresolved"][..],
  ] {
    let output = run_calcit(snapshot, args);
    assert!(!output.status.success(), "{args:?} should be rejected");
    assert!(output.stdout.is_empty(), "{args:?} should not report on stdout");
  }
}

#[test]
fn option_nil_view_reports_source_types_and_consumers_without_writes_or_new_diagnostics() {
  // Rust owns the CLI envelope and read-only boundary. The fixture's attached
  // Calcit tests own None/Some-nil/false/zero/empty/Unicode value semantics.
  let snapshot = Path::new("tests/fixtures/option-nil-roundtrip.cirru");
  let before = fs::read(snapshot).unwrap();
  let strict_before = run_calcit(snapshot, &["--check-only", "--all-defs", "--format", "json"]);
  assert_ne!(
    strict_before.status.code(),
    Some(0),
    "{}",
    String::from_utf8_lossy(&strict_before.stderr)
  );
  let strict_report: serde_json::Value = serde_json::from_slice(&strict_before.stdout).expect("one JSON document");
  let mut codes = Vec::new();
  collect_codes(&strict_report["data"]["definitions"], &mut codes);
  assert!(!codes.is_empty(), "the kept erasures should be reported as errors");
  assert!(
    codes
      .iter()
      .all(|code| matches!(code.as_str(), "E_NIL_LITERAL_FORBIDDEN" | "E_LEGACY_NIL_USAGE")),
    "{codes:?}"
  );
  let failed = strict_report["data"]["definitions"]
    .as_array()
    .expect("definitions array")
    .iter()
    .filter(|item| item["status"] == "failed")
    .map(|item| item["definition"].as_str().unwrap())
    .collect::<std::collections::BTreeSet<_>>();
  assert_eq!(
    failed,
    std::collections::BTreeSet::from([
      "app.other/unwrap-value",
      "app.roundtrip/match-value",
      "app.roundtrip/read-field",
      "app.roundtrip/reader-value",
      "app.roundtrip/threaded-value",
      "app.roundtrip/unwrap-value",
    ])
  );
  let notes = strict_report["data"]["advisories"].as_array().expect("advisories array");
  assert!(
    notes.iter().all(|note| note["code"] == "W_RUNTIME_TYPE_PREDICATE"),
    "only runtime nil? predicate advisory may remain: {notes:?}"
  );
  let tests = run_calcit(snapshot, &["test", "--tag", "option-nil-roundtrip", "--require-match"]);
  assert!(tests.status.success(), "{}", String::from_utf8_lossy(&tests.stderr));

  let view = ["analyze", "weak-types", "--only", "option-nil-roundtrip"];
  let report = run_calcit(snapshot, &[&view[..], &["--format", "json"]].concat());
  assert!(report.status.success(), "{}", String::from_utf8_lossy(&report.stderr));
  let report: serde_json::Value = serde_json::from_slice(&report.stdout).expect("one JSON document");
  assert_eq!(report["diagnostics"], serde_json::json!([]));
  assert_eq!(report["data"]["summary"], serde_json::json!({"findings":6,"unknown":0}));
  let findings = report["data"]["findings"].as_array().unwrap();
  let at = |id: &str| {
    findings
      .iter()
      .find(|finding| finding["definition"] == id)
      .expect("source location")
  };
  assert_eq!(at("app.roundtrip/read-field")["path"], "code@3.1.0.1");
  assert_eq!(at("app.roundtrip/read-field")["input"]["path"], "code@3.1.0.1.1");
  assert_eq!(at("app.roundtrip/read-field")["input"]["expression"], "get data :name");
  assert_eq!(at("app.roundtrip/unwrap-value")["input"]["expression"], "value");
  assert_eq!(at("app.roundtrip/reader-value")["input"]["expression"], "@state");
  assert_eq!(
    at("app.roundtrip/read-field")["consumer"],
    serde_json::json!({"path":"code@3.1.0","head":"v","child_index":1})
  );
  assert_eq!(at("app.roundtrip/threaded-value")["input"]["path"], "code@3.0");
  for finding in findings {
    assert_eq!(finding["input"]["inferred_type"], "calcit.core/Option Dynamic");
    assert_eq!(finding["input"]["confidence"], "partial");
  }
  // Cross-check one representative finding against `query type-at`.
  let sample = at("app.roundtrip/read-field");
  let query = run_calcit(
    snapshot,
    &[
      "query",
      "type-at",
      sample["definition"].as_str().unwrap(),
      "--path",
      sample["input"]["path"].as_str().unwrap(),
      "--format",
      "json",
    ],
  );
  assert!(query.status.success(), "{}", String::from_utf8_lossy(&query.stderr));
  let query: serde_json::Value = serde_json::from_slice(&query.stdout).unwrap();
  assert_eq!(sample["input"]["expression"], query["data"]["expression"]);
  assert_eq!(sample["input"]["inferred_type"], query["data"]["inferred_type"]);
  assert_eq!(sample["input"]["confidence"], query["data"]["confidence"]);
  assert!(!findings.iter().any(|finding| matches!(
    finding["definition"].as_str(),
    Some("app.roundtrip/quoted-value" | "app.roundtrip/other-match")
  )));

  let scoped = run_calcit(snapshot, &[&view[..], &["--ns", "app.roundtrip", "--format", "json"]].concat());
  let scoped: serde_json::Value = serde_json::from_slice(&scoped.stdout).unwrap();
  assert_eq!(scoped["data"]["summary"]["findings"], 5);
  let summary = run_calcit(
    snapshot,
    &[&view[..], &["--ns-prefix", "app.round", "--summary-only", "--format", "json"]].concat(),
  );
  let summary: serde_json::Value = serde_json::from_slice(&summary.stdout).unwrap();
  assert_eq!(summary["data"]["summary"], scoped["data"]["summary"]);
  assert_eq!(summary["data"]["findings"], serde_json::json!([]));
  let human = run_calcit(snapshot, &view);
  assert!(human.status.success());
  let human = String::from_utf8(human.stdout).unwrap();
  assert!(human.starts_with("# Option → nil\n\n"));
  assert!(human.contains("```cirru\n") && human.contains("Direct consumer: v @ code@3.1.0"));
  assert_eq!(
    fs::read(snapshot).unwrap(),
    before,
    "read-only view must preserve every source byte"
  );
}

#[test]
fn option_nil_view_keeps_unavailable_evidence_unknown_and_never_runs_the_entry() {
  let directory = tempfile::tempdir().unwrap();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/option-nil-roundtrip.cirru", &snapshot).unwrap();
  let operations = serde_json::json!([
    [
      "edit",
      "def",
      "app.main/main!",
      "--overwrite",
      "--input-format",
      "cirru",
      "--code",
      "quote $ defn main! () $ raise |entry-must-not-run"
    ],
    [
      "edit",
      "def",
      "app.roundtrip/unwrap-value",
      "--overwrite",
      "--input-format",
      "cirru",
      "--code",
      "quote $ defn unwrap-value (value) $ .unwrap-or (unknown-expression value) nil"
    ],
    [
      "edit",
      "def",
      "app.roundtrip/loud-option",
      "--input-format",
      "cirru",
      "--code",
      "quote $ defmacro loud-option (value)\n  println |macro-output-sentinel\n  quasiquote $ Option :some ~value"
    ],
    [
      "edit",
      "schema",
      "app.roundtrip/loud-option",
      "--input-format",
      "cirru",
      "--code",
      "quote $ Macro Syntax (-> $ Expr $ Option Dynamic) (:capabilities :log)"
    ],
    [
      "edit",
      "def",
      "app.roundtrip/loud-value",
      "--input-format",
      "cirru",
      "--code",
      "quote $ defn loud-value (value) $ .unwrap-or (loud-option value) nil"
    ],
    [
      "edit",
      "schema",
      "app.roundtrip/loud-value",
      "--input-format",
      "cirru",
      "--code",
      "quote $ Fn Dynamic (-> Dynamic)"
    ]
  ])
  .to_string();
  let preview = run_calcit(
    &snapshot,
    &["edit", "transaction", "--code", &operations, "--dry-run", "--format", "json"],
  );
  assert!(preview.status.success(), "{}", String::from_utf8_lossy(&preview.stderr));
  let preview: serde_json::Value = serde_json::from_slice(&preview.stdout).unwrap();
  let applied = run_calcit(
    &snapshot,
    &[
      "edit",
      "transaction",
      "--code",
      &operations,
      "--expect-revision",
      preview["scoped_revision"].as_str().unwrap(),
      "--format",
      "json",
    ],
  );
  assert!(applied.status.success(), "{}", String::from_utf8_lossy(&applied.stderr));
  let before = fs::read(&snapshot).unwrap();
  let output = run_calcit(
    &snapshot,
    &[
      "analyze",
      "weak-types",
      "--only",
      "option-nil-roundtrip",
      "--ns",
      "app.roundtrip",
      "--format",
      "json",
    ],
  );
  assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
  let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
  assert!(
    String::from_utf8_lossy(&output.stderr).contains("macro-output-sentinel"),
    "{}",
    String::from_utf8_lossy(&output.stderr)
  );
  let finding = report["data"]["findings"]
    .as_array()
    .unwrap()
    .iter()
    .find(|finding| finding["definition"] == "app.roundtrip/unwrap-value")
    .unwrap();
  assert_eq!(finding["input"]["inferred_type"], serde_json::Value::Null);
  assert_eq!(finding["input"]["confidence"], "unknown");
  assert_eq!(report["diagnostics"], serde_json::json!([]));
  assert_eq!(fs::read(&snapshot).unwrap(), before);
}

#[test]
fn check_only_namespace_scope_replaces_check_public() {
  let snapshot = Path::new("calcit/test-wasi-command.cirru");
  let json = run_calcit(snapshot, &["--check-only", "--ns", "calcit.test", "--deps", "--format", "json"]);
  let edn = run_calcit(snapshot, &["--check-only", "--ns", "calcit.test", "--deps", "--format", "edn"]);
  assert!(edn.status.success(), "{}", String::from_utf8_lossy(&edn.stderr));
  let json: serde_json::Value = serde_json::from_slice(&json.stdout).expect("one JSON document");
  let edn = cirru_edn::parse(&String::from_utf8_lossy(&edn.stdout)).expect("one Cirru EDN document");
  let cirru_edn::Edn::Map(root) = edn else {
    panic!("EDN envelope should be a map");
  };
  assert_eq!(
    root.get(&cirru_edn::Edn::tag("command")),
    Some(&cirru_edn::Edn::str(json["command"].as_str().expect("command name")))
  );
  let Some(cirru_edn::Edn::Map(data)) = root.get(&cirru_edn::Edn::tag("data")) else {
    panic!("EDN data should be a map");
  };
  let Some(cirru_edn::Edn::List(ids)) = data.get(&cirru_edn::Edn::tag("checked-definition-ids")) else {
    panic!("EDN should list checked definition ids");
  };
  assert_eq!(ids.len(), json["data"]["checked_definition_ids"].as_array().expect("ids").len());

  for args in [
    &["--ns", "calcit.test"][..],
    &["--check-only", "--deps"][..],
    &["--check-only", "--ns", "calcit.test", "--keep-going"][..],
  ] {
    let output = run_calcit(snapshot, args);
    assert!(!output.status.success(), "{args:?} should be rejected");
  }
}

#[test]
fn query_config_and_config_modules_work_without_hints() {
  let snapshot = Path::new("calcit/test.cirru");
  let config = run_calcit(snapshot, &["query", "config"]);
  assert!(String::from_utf8_lossy(&config.stdout).contains("Package: `app`"));
  assert!(hint_lines(&config).is_empty());

  let config_modules = run_calcit(snapshot, &["config", "modules"]);
  assert!(config_modules.status.success());
  assert!(hint_lines(&config_modules).is_empty());
}

#[test]
fn edit_transaction_meta_and_ns_replace_removed_edit_entries() {
  let project = TempProject::create("edit-replacements");
  let output = edit_ok(
    &project,
    &[
      "edit",
      "transaction",
      "--code",
      r#"[["tree","delete","app.main/items","--path","@2.3"],["tree","delete","app.main/items","--path","@2.1"]]"#,
    ],
  );
  assert!(hint_lines(&output).is_empty());
  assert!(snapshot_text(&project).contains("[] 2 4"), "{}", snapshot_text(&project));

  let output = edit_ok(
    &project,
    &[
      "edit",
      "meta",
      "app.main/items",
      "--examples",
      "--code",
      "quote $ count items\nquote $ last items",
    ],
  );
  assert!(hint_lines(&output).is_empty());
  assert!(!snapshot_text(&project).contains("first items"), "{}", snapshot_text(&project));

  let view = edit_ok(&project, &["query", "ns", "app.main", "--format", "cirru"]);
  let view = String::from_utf8_lossy(&view.stdout).into_owned();
  assert!(view.contains("'NsEntry $ :code"), "{view}");
  let changed = view.replace("'NsEntry $ :code\n    ", "'NsEntry (:doc \"|Demo namespace.\")\n    :code $ ");
  let output = edit_ok(&project, &["edit", "ns", "app.main", "--code", &changed]);
  assert!(hint_lines(&output).is_empty());
  assert!(snapshot_text(&project).contains("Demo namespace."), "{}", snapshot_text(&project));
}

#[test]
fn call_graph_options_and_json_sort_replace_removed_aliases() {
  let snapshot = Path::new("calcit/test.cirru");
  let graph = run_calcit(snapshot, &["analyze", "call-graph", "--format", "json"]);
  assert!(graph.status.success(), "{}", String::from_utf8_lossy(&graph.stderr));
  serde_json::from_slice::<serde_json::Value>(&graph.stdout).expect("stdout should be exactly one JSON document");
  assert!(String::from_utf8_lossy(&graph.stderr).contains(" from: app.main/main!"));

  let names = |args: &[&str]| {
    let output = run_calcit(snapshot, args);
    assert!(output.status.success(), "{args:?}: {}", String::from_utf8_lossy(&output.stderr));
    assert!(hint_lines(&output).is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).contains(" from: app.main/main!"));
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).expect("one JSON document");
    report["counts"]
      .as_array()
      .expect("counts array")
      .iter()
      .map(|entry| {
        (
          entry["count"].as_u64().expect("count"),
          entry["fqn"].as_str().expect("fqn").to_owned(),
        )
      })
      .collect::<Vec<_>>()
  };
  let by_name = names(&["analyze", "call-graph", "--counts", "--sort", "name", "--format", "json"]);
  assert!(by_name.windows(2).all(|pair| pair[0].1 <= pair[1].1), "{by_name:?}");
  let by_count = names(&["analyze", "call-graph", "--counts", "--format", "json"]);
  assert!(
    by_count
      .windows(2)
      .all(|pair| pair[0].0 > pair[1].0 || (pair[0].0 == pair[1].0 && pair[0].1 <= pair[1].1)),
    "{by_count:?}"
  );
  assert_eq!(by_count.len(), by_name.len());

  for args in [
    &["analyze", "call-graph", "--counts", "--diff", "HEAD"][..],
    &["analyze", "call-graph", "--sort", "name"][..],
    &["analyze", "call-graph", "--diff", "HEAD", "--format", "json"][..],
    &["analyze", "call-graph", "--counts", "--sort", "size", "--format", "json"][..],
  ] {
    let output = run_calcit(snapshot, args);
    assert!(!output.status.success(), "{args:?} should be rejected");
    assert!(output.stdout.is_empty(), "{args:?} should not report on stdout");
  }
}

/// A HOME whose `.config/calcit/docs` points at this repository's docs, so the guidebook commands can run.
struct GuidebookHome(PathBuf);

impl GuidebookHome {
  fn create(name: &str) -> Self {
    let home = std::env::temp_dir().join(format!("calcit-deprecated-aliases-{}-home-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&home);
    fs::create_dir_all(home.join(".config/calcit")).expect("temporary HOME should create");
    let docs = fs::canonicalize("docs").expect("repository docs directory");
    std::os::unix::fs::symlink(docs, home.join(".config/calcit/docs")).expect("link guidebook docs");
    Self(home)
  }

  fn run(&self, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_calcit"))
      .env("NO_COLOR", "1")
      .env("HOME", &self.0)
      .arg("--tips-level")
      .arg("none")
      .arg("calcit/test.cirru")
      .args(args)
      .output()
      .expect("calcit command should run")
  }
}

impl Drop for GuidebookHome {
  fn drop(&mut self) {
    let _ = fs::remove_dir_all(&self.0);
  }
}

#[test]
fn docs_read_replaces_guidebook_aliases_and_validates_ranges() {
  let home = GuidebookHome::create("docs-read");
  let ranged = home.run(&["docs", "read", "cirru-syntax.md", "--start", "4", "--lines", "6"]);
  assert!(String::from_utf8_lossy(&ranged.stdout).contains("Lines 5-10 of"));
  let default_lines = home.run(&["docs", "read", "cirru-syntax.md", "--start", "0"]);
  assert!(String::from_utf8_lossy(&default_lines.stdout).contains("Lines 1-80 of"));
  let rejected = home.run(&["docs", "read", "cirru-syntax.md", "Mistakes", "--lines", "6"]);
  assert!(!rejected.status.success() && rejected.stdout.is_empty());

  let guide = fs::read_to_string("docs/cirru-syntax.md").expect("guide source");
  let read = home.run(&["docs", "read", "cirru-syntax.md"]);
  assert!(read.status.success(), "{}", String::from_utf8_lossy(&read.stderr));
  let heading = guide
    .lines()
    .find(|line| line.starts_with("## "))
    .expect("guide should have a section heading");
  assert!(String::from_utf8_lossy(&read.stdout).contains(heading.trim_start_matches("## ")));

  let past_end = home.run(&["docs", "read", "cirru-syntax.md", "--start", "99999", "--lines", "3"]);
  assert_eq!(past_end.status.code(), Some(1));
  assert!(past_end.stdout.is_empty());
  assert!(String::from_utf8_lossy(&past_end.stderr).contains("past the end"));

  let clipped = home.run(&["docs", "read", "cirru-syntax.md", "--start", "1", "--lines", "99999"]);
  assert!(clipped.status.success(), "{}", String::from_utf8_lossy(&clipped.stderr));
  assert!(String::from_utf8_lossy(&clipped.stdout).contains("End of document."));
}

#[test]
fn tree_insert_and_swap_replace_removed_leaves_and_validate_guards() {
  let cases: [(&str, &[&str], Option<&str>); 6] = [
    (
      "before",
      &[
        "tree",
        "insert",
        "app.main/items",
        "--at",
        "before",
        "--path",
        "@2.2",
        "--code",
        "quote 9",
      ],
      Some("[] 1 9 2 3 4"),
    ),
    (
      "after",
      &[
        "tree",
        "insert",
        "app.main/items",
        "--at",
        "after",
        "--path",
        "@2.2",
        "--code",
        "quote 9",
      ],
      Some("[] 1 2 9 3 4"),
    ),
    (
      "prepend",
      &[
        "tree",
        "insert",
        "app.main/items",
        "--at",
        "prepend-child",
        "--path",
        "@2",
        "--code",
        "quote 9",
      ],
      None,
    ),
    (
      "append",
      &[
        "tree",
        "insert",
        "app.main/items",
        "--at",
        "append-child",
        "--path",
        "@2",
        "--code",
        "quote 9",
      ],
      None,
    ),
    (
      "next",
      &["tree", "swap", "app.main/items", "--with", "next", "--path", "@2.1"],
      Some("[] 2 1 3 4"),
    ),
    (
      "prev",
      &["tree", "swap", "app.main/items", "--with", "prev", "--path", "@2.2"],
      Some("[] 2 1 3 4"),
    ),
  ];
  for (name, new, expected) in cases {
    let project = TempProject::create(&format!("tree-{name}"));
    let before = snapshot_text(&project);
    let output = edit_ok(&project, new);
    assert!(hint_lines(&output).is_empty(), "{new:?} must not print a hint");
    let after = snapshot_text(&project);
    assert_ne!(after, before, "{new:?} should change the snapshot");
    if let Some(expected) = expected {
      assert!(after.contains(expected), "{new:?} should produce `{expected}`:\n{after}");
    }
  }

  // Merged tree commands work inside transactions, reject invalid positions, enforce --expect,
  // reject root paths without leaking legacy names, and accept --file input.
  let project = TempProject::create("tree-tx-and-guards");
  let output = edit_ok(
    &project,
    &[
      "edit",
      "transaction",
      "--code",
      r#"[["tree","insert","app.main/items","--at","after","--path","@2.4","--code","quote 5"],["tree","swap","app.main/items","--with","prev","--path","@2.5"]]"#,
    ],
  );
  assert!(hint_lines(&output).is_empty());
  assert!(snapshot_text(&project).contains("[] 1 2 3 5 4"));

  let before = snapshot_text(&project);
  for (args, expected_err) in [
    (
      &[
        "tree",
        "insert",
        "app.main/items",
        "--at",
        "around",
        "--path",
        "@2.1",
        "--code",
        "quote 9",
      ][..],
      "Unsupported",
    ),
    (
      &["tree", "swap", "app.main/items", "--with", "up", "--path", "@2.1"][..],
      "Unsupported",
    ),
    (
      &[
        "tree",
        "insert",
        "app.main/items",
        "--at",
        "after",
        "--path",
        "@2.1",
        "--expect",
        "quote 7",
        "--code",
        "quote 9",
      ][..],
      "guard failed",
    ),
    (
      &[
        "tree",
        "insert",
        "app.main/items",
        "--at",
        "before",
        "--path",
        "",
        "--code",
        "quote 9",
      ][..],
      "tree insert --at before",
    ),
    (
      &["tree", "swap", "app.main/items", "--with", "next", "--path", ""][..],
      "tree swap --with next",
    ),
  ] {
    let output = run_calcit(&project.snapshot(), args);
    assert!(!output.status.success(), "{args:?} should fail");
    let stderr = String::from_utf8_lossy(&output.stderr);
    for legacy in ["insert-before", "insert-after", "insert-child", "swap-next", "swap-prev"] {
      assert!(!stderr.contains(legacy), "{args:?} leaks legacy name `{legacy}`: {stderr}");
    }
    assert!(stderr.contains(expected_err) || stderr.contains("path"), "{args:?}: {stderr}");
  }
  assert_eq!(before, snapshot_text(&project));

  let snippet = project.0.join("snippet.cirru");
  fs::write(&snippet, "quote 9\n").expect("snippet should write");
  edit_ok(
    &project,
    &[
      "tree",
      "insert",
      "app.main/items",
      "--at",
      "after",
      "--path",
      "@2.1",
      "--expect",
      "quote 1",
      "--input-format",
      "cirru",
      "--file",
      snippet.to_str().expect("utf8 path"),
    ],
  );
  assert!(snapshot_text(&project).contains("[] 1 9 2 3 5 4"));
}

#[test]
fn tree_insert_and_swap_resolve_cursor_and_maintain_it() {
  let project = TempProject::create("cursor");
  edit_ok(&project, &["cursor", "set", "app.main/items", "--path", "@2.3"]);
  assert!(cursor_json(&project).contains("@2.3"));

  edit_ok(
    &project,
    &[
      "tree",
      "insert",
      "app.main/items",
      "--at",
      "before",
      "--path",
      "@2.1",
      "--code",
      "quote 8",
    ],
  );
  assert!(cursor_json(&project).contains("@2.4"));

  edit_ok(&project, &["tree", "swap", "app.main/items", "--with", "next", "--path", "@2.4"]);
  assert!(cursor_json(&project).contains("@2.5"));

  edit_ok(
    &project,
    &[
      "tree", "insert", "@cursor", "--at", "after", "--path", "@cursor", "--code", "quote 7",
    ],
  );
  assert!(snapshot_text(&project).contains("[] 8 1 2 4 3 7"));
  edit_ok(&project, &["tree", "swap", "@cursor", "--with", "prev", "--path", "@cursor"]);
  assert!(snapshot_text(&project).contains("[] 8 1 2 3 4 7"));
}

#[test]
fn cursor_move_and_apply_replace_removed_leaves_and_validate_inputs() {
  let project = TempProject::create("cursor-merged");
  edit_ok(&project, &["cursor", "set", "app.main/items", "--path", "@2"]);
  for step in [
    &["cursor", "move", "child", "1"][..],
    &["cursor", "move", "next", "--count", "2"][..],
    &["cursor", "move", "prev"][..],
    &["cursor", "move", "parent"][..],
    &["cursor", "move", "child", "--last"][..],
    &["cursor", "move", "parent"][..],
    &["cursor", "move", "child"][..],
    &["cursor", "move", "forward", "--count", "2"][..],
    &["cursor", "move", "backward"][..],
    &["cursor", "move", "back"][..],
  ] {
    let output = edit_ok(&project, step);
    assert!(hint_lines(&output).is_empty(), "{step:?} must not print a hint");
  }

  edit_ok(&project, &["cursor", "set", "app.main/nested", "--path", "@2.2"]);
  for step in [
    &["cursor", "apply", "slurp-next"][..],
    &["cursor", "apply", "barf-last"][..],
    &["cursor", "apply", "barf-first"][..],
    &["cursor", "apply", "slurp-prev"][..],
    &["cursor", "apply", "duplicate", "--at", "before"][..],
    &["cursor", "apply", "delete"][..],
  ] {
    let output = edit_ok(&project, step);
    assert!(hint_lines(&output).is_empty(), "{step:?} must not print a hint");
  }

  // Invalid merged cursor values are rejected without mutating snapshot or cursor.
  edit_ok(&project, &["cursor", "set", "app.main/nested", "--path", "@2.2"]);
  let snapshot_before = snapshot_text(&project);
  let cursor_before = cursor_json(&project);
  for (args, expected) in [
    (&["cursor", "move", "sideways"][..], "Unsupported `cursor move sideways`"),
    (&["cursor", "move", "parent", "--count", "2"][..], "does not accept --count"),
    (&["cursor", "move", "next", "3"][..], "does not accept an index"),
    (
      &["cursor", "apply", "duplicate", "--at", "around"][..],
      "Unsupported duplicate position",
    ),
    (
      &["cursor", "apply", "slurp-next", "--code", "quote 1"][..],
      "does not accept --file, --code",
    ),
    (&["cursor", "apply", "barf-last", "--at", "before"][..], "does not accept --at"),
    (&["cursor", "apply", "tidy"][..], "Unsupported cursor operation"),
  ] {
    let output = run_calcit(&project.snapshot(), args);
    assert!(!output.status.success(), "{args:?} should fail");
    assert!(String::from_utf8_lossy(&output.stderr).contains(expected), "{args:?}");
    assert!(hint_lines(&output).is_empty(), "{args:?} must not print a deprecation hint");
  }
  assert_eq!(snapshot_text(&project), snapshot_before);
  assert_eq!(cursor_json(&project), cursor_before);

  // `--cursor-after focus` works with merged forms without hints.
  for args in [&["cursor", "move", "next"][..], &["cursor", "apply", "duplicate"][..]] {
    let output = Command::new(env!("CARGO_BIN_EXE_calcit"))
      .env("NO_COLOR", "1")
      .args(["--tips-level", "none", "--cursor-after", "focus"])
      .arg(project.snapshot())
      .args(args)
      .output()
      .expect("calcit command should run");
    assert!(output.status.success(), "{args:?}: {}", String::from_utf8_lossy(&output.stderr));
    assert!(hint_lines(&output).is_empty(), "{args:?} must not print a hint");
  }
}

#[test]
fn removed_entry_detection_reads_the_subcommand_path_only() {
  // Top-level option values are not the subcommand: `--entry tree` precedes `cursor parent`.
  let output = Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("NO_COLOR", "1")
    .args(["--tips-level", "none", "--entry", "tree", "calcit/test.cirru", "cursor", "parent"])
    .output()
    .expect("calcit command should run");
  assert!(!output.status.success());
  let stderr = String::from_utf8_lossy(&output.stderr);
  assert!(
    stderr.contains("`calcit cursor parent` was removed in 0.31.0") && stderr.contains("cursor move parent"),
    "{stderr}"
  );

  // A positional value that spells a removed entry is not a command.
  let output = run_calcit(Path::new("calcit/test.cirru"), &["query", "find", "query", "pkg"]);
  assert!(
    !String::from_utf8_lossy(&output.stderr).contains("was removed in 0.31.0"),
    "{}",
    String::from_utf8_lossy(&output.stderr)
  );
}

#[cfg(unix)]
#[test]
fn non_utf8_arguments_are_reported_without_a_panic() {
  use std::ffi::OsStr;
  use std::os::unix::ffi::OsStrExt;
  let output = Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("NO_COLOR", "1")
    .arg("calcit/test.cirru")
    .arg("query")
    .arg("def")
    .arg(OsStr::from_bytes(b"app.main/\xff"))
    .output()
    .expect("calcit command should run");
  assert_eq!(output.status.code(), Some(1));
  assert!(output.stdout.is_empty());
  let stderr = String::from_utf8_lossy(&output.stderr);
  assert!(stderr.contains("Invalid utf8"), "{stderr}");
  assert!(!stderr.contains("panicked"), "{stderr}");
}

#[test]
fn legacy_migration_view_inventories_all_categories_without_requiring_strict_compile() {
  let directory = tempfile::tempdir().unwrap();
  let snapshot = directory.path().join("calcit.cirru");
  fs::write(
    &snapshot,
    r#"
{} (:package |demo)
  :entries $ {}
    :default $ {} (:init-fn 'demo.main/main!) (:mode :native) (:reload-fn 'demo.main/main!) (:modules $ []) (:type-slots $ {})
  :files $ {}
    |demo.main $ %{} :FileEntry
      :ns $ %{} :CodeEntry (:doc |) (:schema nil) (:code $ quote (ns demo.main))
      :defs $ {}
        |Point $ %{} :CodeEntry (:doc |) (:schema $ quote StructDef)
          :code $ quote (defstruct Point (:x Number))
        |main! $ %{} :CodeEntry (:doc |) (:schema $ quote (Fn (-> Unit)))
          :code $ quote
            defn main! ()
              ;nil
              let ((v (either nil 1)) (anon (%{} _ (:a 1))) (pt (%{} Point (:x 1))))
                when (tag? v)
                  let ((kept (filter ([] 1) non-nil?)))
                    , &unit
              impl-traits pt Show
              quote $ type-of v
"#,
  )
  .expect("write legacy migration snapshot");
  let before = fs::read(&snapshot).unwrap();

  let json_out = run_calcit(
    &snapshot,
    &["analyze", "weak-types", "--only", "legacy-migration", "--format", "json"],
  );
  assert!(json_out.status.success(), "{}", String::from_utf8_lossy(&json_out.stderr));
  let report: serde_json::Value = serde_json::from_slice(&json_out.stdout).expect("single JSON report");
  assert_eq!(report["data"]["view"], "legacy-migration");
  assert_eq!(report["data"]["summary"]["definitions"], 1);
  assert_eq!(report["data"]["summary"]["by_category"]["legacy_nil"], 2);
  assert_eq!(report["data"]["summary"]["by_category"]["legacy_dynamic_style"], 2);
  assert_eq!(report["data"]["summary"]["by_category"]["runtime_type_predicate"], 2);
  assert_eq!(report["data"]["summary"]["findings"], 6);
  assert_eq!(report["data"]["findings"].as_array().unwrap().len(), 6);

  let summary_out = run_calcit(
    &snapshot,
    &[
      "analyze",
      "weak-types",
      "--only",
      "legacy-migration",
      "--summary-only",
      "--format",
      "json",
    ],
  );
  assert!(summary_out.status.success());
  let summary_report: serde_json::Value = serde_json::from_slice(&summary_out.stdout).unwrap();
  assert_eq!(summary_report["data"]["summary"]["findings"], 6);
  assert!(summary_report["data"]["findings"].as_array().unwrap().is_empty());

  let human_out = run_calcit(&snapshot, &["analyze", "weak-types", "--only", "legacy-migration"]);
  assert!(human_out.status.success());
  let human_stdout = String::from_utf8_lossy(&human_out.stdout);
  assert!(human_stdout.contains("# Legacy Migration Inventory"), "{human_stdout}");
  assert!(human_stdout.contains("legacy-nil=2"), "{human_stdout}");
  assert_eq!(fs::read(&snapshot).unwrap(), before, "legacy-migration view must stay read-only");
}

#[test]
fn deprecated_call_skips_synthetic_top_level_impl_traits() {
  let directory = tempfile::tempdir().unwrap();
  let snapshot = directory.path().join("calcit.cirru");
  fs::write(
    &snapshot,
    r#"
{} (:package |app)
  :entries $ {}
    :default $ {} (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/main!) (:modules $ []) (:type-slots $ {})
  :files $ {}
    |app.main $ %{} :FileEntry
      :ns $ %{} :CodeEntry (:doc |) (:schema nil) (:code $ quote (ns app.main))
      :defs $ {}
        |Show $ %{} :CodeEntry (:doc |) (:schema $ quote Trait)
          :code $ quote $ deftrait Show
            .show $ Fn Self (-> String)
        |Box $ %{} :CodeEntry (:doc |) (:schema $ quote StructDef)
          :code $ quote $ defstruct Box (:n Number) (:impls Show)
        |BoxImpl $ %{} :CodeEntry (:doc |) (:schema $ quote Dynamic)
          :code $ quote $ defimpl Box Show
            .show $ fn (self) |ok
        |main! $ %{} :CodeEntry (:doc |) (:schema $ quote (Fn (-> Unit)))
          :code $ quote $ defn main! () &unit
"#,
  )
  .expect("write snapshot");

  let canonical_out = run_calcit(
    &snapshot,
    &["analyze", "weak-types", "--only", "deprecated-call", "--format", "json"],
  );
  assert!(canonical_out.status.success(), "{}", String::from_utf8_lossy(&canonical_out.stderr));
  let report: serde_json::Value = serde_json::from_slice(&canonical_out.stdout).expect("single JSON report");
  assert_eq!(
    report["data"]["summary"]["calls"], 0,
    "canonical (:impls ...) must not trigger deprecated-call on synthetic impl-traits: {report}"
  );

  // Handwritten local and top-level `impl-traits` must still fail with E_REMOVED_CORE_FUNCTION.
  let mut session = InProcessSession::new();
  for (label, edn, all_defs) in [
    (
      "handwritten local impl-traits",
      r#"
{} (:package |app)
  :entries $ {}
    :default $ {} (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/main!) (:modules $ []) (:type-slots $ {})
  :files $ {}
    |app.main $ %{} :FileEntry
      :ns $ %{} :CodeEntry (:doc |) (:schema nil) (:code $ quote (ns app.main))
      :defs $ {}
        |Show $ %{} :CodeEntry (:doc |) (:schema $ quote Trait)
          :code $ quote $ deftrait Show
            .show $ Fn Self (-> String)
        |LocalBox $ %{} :CodeEntry (:doc |) (:schema $ quote StructDef)
          :code $ quote $ defstruct LocalBox (:n Number)
        |LocalImpl $ %{} :CodeEntry (:doc |) (:schema $ quote Impl)
          :code $ quote $ defimpl LocalBox Show
            .show $ fn (self) |ok
        |legacy! $ %{} :CodeEntry (:doc |) (:schema $ quote (Fn (-> Unit)))
          :code $ quote
            defn legacy! ()
              impl-traits LocalBox LocalImpl
              , &unit
        |main! $ %{} :CodeEntry (:doc |) (:schema $ quote (Fn (-> Unit)))
          :code $ quote $ defn main! () (legacy!)
"#,
      false,
    ),
    (
      "handwritten top-level impl-traits",
      r#"
{} (:package |app)
  :entries $ {}
    :default $ {} (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/main!) (:modules $ []) (:type-slots $ {})
  :files $ {}
    |app.main $ %{} :FileEntry
      :ns $ %{} :CodeEntry (:doc |) (:schema nil) (:code $ quote (ns app.main))
      :defs $ {}
        |Show $ %{} :CodeEntry (:doc |) (:schema $ quote Trait)
          :code $ quote $ deftrait Show
            .show $ Fn Self (-> String)
        |ValidInner $ %{} :CodeEntry (:doc |) (:schema $ quote StructDef)
          :code $ quote $ defstruct ValidInner (:n Number)
        |LegacyImpl $ %{} :CodeEntry (:doc |) (:schema $ quote Dynamic)
          :code $ quote $ defimpl ValidInner Show
            .show $ fn (self) |ok
        |LegacyBox $ %{} :CodeEntry (:doc |) (:schema $ quote StructDef)
          :code $ quote $ def LegacyBox $ impl-traits (defstruct LegacyInner (:n Number)) LegacyImpl
        |main! $ %{} :CodeEntry (:doc |) (:schema $ quote (Fn (-> Unit)))
          :code $ quote $ defn main! () &unit
"#,
      true,
    ),
  ] {
    let outcome = session
      .check_snapshot_edn(edn, &CheckOptions::new().with_all_defs(all_defs))
      .expect("snapshot EDN should parse");
    assert!(
      !outcome.is_ok() && outcome.has_diagnostic_code("E_REMOVED_CORE_FUNCTION"),
      "{label} must fail with E_REMOVED_CORE_FUNCTION: {:?}",
      outcome.all_diagnostics()
    );
  }
}
