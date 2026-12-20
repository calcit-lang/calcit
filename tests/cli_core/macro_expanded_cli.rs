//! Integration tests for `--expanded` macro expansion inspection on `tree show` and `query def` (#3663).

use std::fs;
use std::path::Path;
use std::process::{Command, Output};
use tempfile::tempdir;

fn run_cli(snapshot: &Path, args: &[&str]) -> Output {
  Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("NO_COLOR", "1")
    .arg("--tips-level")
    .arg("none")
    .arg(snapshot)
    .args(args)
    .output()
    .expect("calcit command should run")
}

fn stdout(output: &Output) -> String {
  String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
  String::from_utf8_lossy(&output.stderr).into_owned()
}

fn assert_json_document(output: &Output, label: &str) -> serde_json::Value {
  assert!(output.status.success(), "{label} failed: {}", stderr(output));
  let text = stdout(output);
  serde_json::from_str(text.trim()).unwrap_or_else(|error| panic!("{label} invalid JSON: {error}\n{text}"))
}

fn assert_edn_document(output: &Output, label: &str) -> cirru_edn::Edn {
  assert!(output.status.success(), "{label} failed: {}", stderr(output));
  let text = stdout(output);
  let trimmed = text.trim_start();
  assert!(trimmed.starts_with("{}"), "{label} stdout should start with an EDN map:\n{text}");
  cirru_edn::parse(trimmed).unwrap_or_else(|error| panic!("{label} invalid EDN: {error}\n{text}"))
}

fn write_test_snapshot(dir: &Path) -> std::path::PathBuf {
  let snapshot = r#"
{} (:about "|macro expansion inspection fixture") (:package |demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.main/main!) (:mode :native) (:reload-fn 'demo.main/reload!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'demo.main $ %{} 'FileEntry
      :defs $ {}
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote
            defn main! ()
              println $ classify 3
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'reload! $ %{} 'CodeEntry (:doc |)
          :code $ quote
            defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'plain-add $ %{} 'CodeEntry (:doc |)
          :code $ quote
            defn plain-add (a b) (&+ a b)
          :examples $ []
          :schema $ quote $ Fn Number Number (-> Number)
        'classify $ %{} 'CodeEntry (:doc |)
          :code $ quote
            defn classify (x)
              cond
                  > x 0
                  , |pos
                true |non-pos
          :examples $ []
          :schema $ quote $ Fn Number (-> String)
        'double-cond $ %{} 'CodeEntry (:doc "|user macro expanding into cond")
          :code $ quote
            defmacro double-cond (v)
              quasiquote $ cond
                (> (~ v) 10) |big
                true |small
          :examples $ []
          :schema $ quote $ Macro (Expr Number) (-> $ Expr String)
        'use-user-macro $ %{} 'CodeEntry (:doc |)
          :code $ quote
            defn use-user-macro (n)
              double-cond n
          :examples $ []
          :schema $ quote $ Fn Number (-> String)
        'thread-example $ %{} 'CodeEntry (:doc |)
          :code $ quote
            defn thread-example (x)
              -> x (+ 1) (* 2)
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'broken-macro-call $ %{} 'CodeEntry (:doc |)
          :code $ quote
            defn broken-macro-call (n)
              double-cond n 1 2
          :examples $ []
          :schema $ quote $ Fn Number (-> String)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote
          ns demo.main
"#;
  let path = dir.join("calcit.cirru");
  fs::write(&path, snapshot.trim_start()).expect("write snapshot");
  path
}

#[test]
fn tree_show_expanded_core_macro_with_and_without_path_in_all_formats() {
  let dir = tempdir().expect("tempdir");
  let snapshot = write_test_snapshot(dir.path());

  // 1. Targeted --path @3 on core macro `cond` (with free local `x`)
  let json = assert_json_document(
    &run_cli(
      &snapshot,
      &[
        "tree",
        "show",
        "demo.main/classify",
        "--path",
        "@3",
        "--expanded",
        "--format",
        "json",
      ],
    ),
    "tree show --path @3 --expanded --format json",
  );
  assert_eq!(json["schema_version"], 1);
  assert_eq!(json["command"], "tree.show");
  assert_eq!(json["target"], "demo.main/classify");
  assert_eq!(json["path"], "@3");
  assert_eq!(json["type"], "list");
  assert_eq!(json["expanded_type"], "list");
  assert_eq!(json["changed"], true);
  assert_eq!(json["expansion_steps"], 1);
  assert_eq!(json["macros_applied"], serde_json::json!(["calcit.core/cond"]));
  assert_eq!(json["source"][0], "cond");
  assert_eq!(json["expanded"], serde_json::json!(["if", [">", "x", "0"], "|pos", "|non-pos"]));

  // 2. Semantic parity in EDN format
  let edn = assert_edn_document(
    &run_cli(
      &snapshot,
      &[
        "tree",
        "show",
        "demo.main/classify",
        "--path",
        "@3",
        "--expanded",
        "--format",
        "edn",
      ],
    ),
    "tree show --path @3 --expanded --format edn",
  );
  let edn_text = cirru_edn::format(&edn, true).expect("format edn");
  assert!(edn_text.contains(":changed true"), "{edn_text}");
  assert!(edn_text.contains(":expansion-steps 1"), "{edn_text}");
  assert!(edn_text.contains("|calcit.core/cond"), "{edn_text}");
  assert!(edn_text.contains("|if"), "{edn_text}");

  // 3. Human format
  let human = run_cli(&snapshot, &["tree", "show", "demo.main/classify", "--path", "@3", "--expanded"]);
  assert!(human.status.success(), "{}", stderr(&human));
  let human_out = stdout(&human);
  assert!(human_out.contains("# Tree node `demo.main/classify` (expanded)"), "{human_out}");
  assert!(human_out.contains("- Changed: `true`"), "{human_out}");
  assert!(human_out.contains("`calcit.core/cond`"), "{human_out}");
  assert!(human_out.contains("## Source"), "{human_out}");
  assert!(human_out.contains("## Expanded"), "{human_out}");
  assert!(human_out.contains("if (> x 0) |pos |non-pos"), "{human_out}");

  // 4. Whole definition (without --path) on `->` thread macro
  let root_json = assert_json_document(
    &run_cli(
      &snapshot,
      &["tree", "show", "demo.main/thread-example", "--expanded", "--format", "json"],
    ),
    "tree show root --expanded --format json",
  );
  assert_eq!(root_json["path"], "root");
  assert_eq!(root_json["changed"], true);
  assert_eq!(root_json["macros_applied"], serde_json::json!(["calcit.core/->"]));
  assert_eq!(
    root_json["expanded"],
    serde_json::json!(["defn", "thread-example", ["x"], ["*", ["+", "x", "1"], "2"]])
  );
}

#[test]
fn tree_show_expanded_user_defmacro_and_chained_expansion() {
  let dir = tempdir().expect("tempdir");
  let snapshot = write_test_snapshot(dir.path());

  let json = assert_json_document(
    &run_cli(
      &snapshot,
      &[
        "tree",
        "show",
        "demo.main/use-user-macro",
        "--path",
        "@3",
        "--expanded",
        "--format",
        "json",
      ],
    ),
    "tree show user defmacro --expanded --format json",
  );
  assert_eq!(json["changed"], true);
  assert_eq!(json["expansion_steps"], 2);
  assert_eq!(
    json["macros_applied"],
    serde_json::json!(["demo.main/double-cond", "calcit.core/cond"])
  );
  assert_eq!(json["source"], serde_json::json!(["double-cond", "n"]));
  assert_eq!(json["expanded"], serde_json::json!(["if", [">", "n", "10"], "|big", "|small"]));
}

#[test]
fn tree_show_expanded_handles_non_macro_expr_and_leaf_gracefully() {
  let dir = tempdir().expect("tempdir");
  let snapshot = write_test_snapshot(dir.path());

  // Plain non-macro list expression
  let json = assert_json_document(
    &run_cli(
      &snapshot,
      &[
        "tree",
        "show",
        "demo.main/plain-add",
        "--path",
        "@3",
        "--expanded",
        "--format",
        "json",
      ],
    ),
    "tree show plain expr --expanded --format json",
  );
  assert_eq!(json["changed"], false);
  assert_eq!(json["expansion_steps"], 0);
  assert_eq!(json["macros_applied"], serde_json::json!([]));
  assert_eq!(json["source"], json["expanded"]);
  assert_eq!(json["expanded"], serde_json::json!(["&+", "a", "b"]));

  // Leaf node
  let leaf_json = assert_json_document(
    &run_cli(
      &snapshot,
      &[
        "tree",
        "show",
        "demo.main/plain-add",
        "--path",
        "@0",
        "--expanded",
        "--format",
        "json",
      ],
    ),
    "tree show leaf --expanded --format json",
  );
  assert_eq!(leaf_json["type"], "leaf");
  assert_eq!(leaf_json["expanded_type"], "leaf");
  assert_eq!(leaf_json["changed"], false);
  assert_eq!(leaf_json["expanded"], "defn");

  // Human output for unchanged node
  let human = run_cli(&snapshot, &["tree", "show", "demo.main/plain-add", "--path", "@3", "--expanded"]);
  assert!(human.status.success(), "{}", stderr(&human));
  let human_out = stdout(&human);
  assert!(human_out.contains("- Changed: `false`"), "{human_out}");
  assert!(human_out.contains("_Unchanged (same as source)._"), "{human_out}");
}

#[test]
fn query_def_expanded_single_and_batch_in_all_formats() {
  let dir = tempdir().expect("tempdir");
  let snapshot = write_test_snapshot(dir.path());

  // 1. Single target JSON
  let json = assert_json_document(
    &run_cli(
      &snapshot,
      &["query", "def", "demo.main/use-user-macro", "--expanded", "--format", "json"],
    ),
    "query def --expanded --format json",
  );
  assert_eq!(json["command"], "query.def");
  assert_eq!(json["data"]["id"], "demo.main/use-user-macro");
  assert_eq!(json["data"]["expansion_changed"], true);
  assert_eq!(json["data"]["expansion_steps"], 2);
  assert_eq!(
    json["data"]["macros_applied"],
    serde_json::json!(["demo.main/double-cond", "calcit.core/cond"])
  );
  assert_eq!(
    json["data"]["expanded_code"],
    serde_json::json!(["defn", "use-user-macro", ["n"], ["if", [">", "n", "10"], "|big", "|small"]])
  );

  // 2. Single target EDN
  let edn = assert_edn_document(
    &run_cli(
      &snapshot,
      &["query", "def", "demo.main/use-user-macro", "--expanded", "--format", "edn"],
    ),
    "query def --expanded --format edn",
  );
  let edn_text = cirru_edn::format(&edn, true).expect("format edn");
  assert!(edn_text.contains(":expansion-changed true"), "{edn_text}");
  assert!(edn_text.contains(":expansion-steps 2"), "{edn_text}");
  assert!(edn_text.contains("|demo.main/double-cond"), "{edn_text}");

  // 3. Single target human
  let human = run_cli(&snapshot, &["query", "def", "demo.main/classify", "--expanded"]);
  assert!(human.status.success(), "{}", stderr(&human));
  let human_out = stdout(&human);
  assert!(human_out.contains("## Cirru"), "{human_out}");
  assert!(human_out.contains("## Expanded Cirru"), "{human_out}");
  assert!(human_out.contains("- Changed: `true`"), "{human_out}");
  assert!(human_out.contains("if (> x 0) |pos |non-pos"), "{human_out}");

  // 4. Multi-target batch JSON (compatible with #3661)
  let batch = assert_json_document(
    &run_cli(
      &snapshot,
      &[
        "query",
        "def",
        "demo.main/classify",
        "demo.main/plain-add",
        "--expanded",
        "--format",
        "json",
      ],
    ),
    "query def batch --expanded --format json",
  );
  assert_eq!(batch["data"]["count"], 2);
  assert_eq!(batch["data"]["items"][0]["id"], "demo.main/classify");
  assert_eq!(batch["data"]["items"][0]["expansion_changed"], true);
  assert_eq!(batch["data"]["items"][1]["id"], "demo.main/plain-add");
  assert_eq!(batch["data"]["items"][1]["expansion_changed"], false);

  // 5. Multi-target batch EDN
  assert_edn_document(
    &run_cli(
      &snapshot,
      &[
        "query",
        "def",
        "demo.main/classify",
        "demo.main/plain-add",
        "--expanded",
        "--format",
        "edn",
      ],
    ),
    "query def batch --expanded --format edn",
  );
}

#[test]
fn expanded_error_diagnostics_and_flag_validation() {
  let dir = tempdir().expect("tempdir");
  let snapshot = write_test_snapshot(dir.path());

  // Malformed macro call (arity mismatch) reports a clean error without panicking
  let bad_arity = run_cli(
    &snapshot,
    &[
      "tree",
      "show",
      "demo.main/broken-macro-call",
      "--path",
      "@3",
      "--expanded",
      "--format",
      "json",
    ],
  );
  assert!(!bad_arity.status.success(), "expected arity error");
  let err_text = stderr(&bad_arity);
  assert!(err_text.contains("double-cond"), "expected macro name in error: {err_text}");

  // Incompatible flag combinations on `query def --expanded`
  for bad_args in [
    &["query", "def", "demo.main/classify", "--expanded", "--summary"][..],
    &["query", "def", "demo.main/classify", "--expanded", "--only", "examples"][..],
    &["query", "def", "demo.main/classify", "--expanded", "--format", "cirru"][..],
  ] {
    let output = run_cli(&snapshot, bad_args);
    assert!(!output.status.success(), "{bad_args:?} should be rejected");
    assert!(
      stderr(&output).contains("--expanded"),
      "{bad_args:?} error should mention --expanded: {}",
      stderr(&output)
    );
  }
}
