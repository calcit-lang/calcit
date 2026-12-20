//! CLI integration tests for multi-target batch `query def`, `query schema`,
//! multi-`--path` `query type-at`, and `query type-at --all-bindings` (#3661).

use std::fs;
use std::process::{Command, Output};

const REF_FIXTURE: &str = "tests/fixtures/type-at-definition-reference.cirru";

fn run_calcit(snapshot: &str, args: &[&str]) -> Output {
  Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("NO_COLOR", "1")
    .args(["--tips-level", "none", snapshot])
    .args(args)
    .output()
    .expect("calcit command should run")
}

fn assert_success(output: &Output) -> String {
  assert!(
    output.status.success(),
    "command failed\nstdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&output.stdout),
    String::from_utf8_lossy(&output.stderr)
  );
  String::from_utf8(output.stdout.clone()).expect("stdout should be UTF-8")
}

fn parse_single_json(output: &Output) -> serde_json::Value {
  serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
    panic!(
      "stdout should be one JSON document: {error}\nstdout:\n{}",
      String::from_utf8_lossy(&output.stdout)
    )
  })
}

#[test]
fn query_def_batch_and_single_target_compatibility() {
  // Single-target backward compatibility: flat `data.id`, no `data.items`.
  let single_out = run_calcit(REF_FIXTURE, &["query", "def", "app.main/plain-styled", "--format", "json"]);
  assert_success(&single_out);
  let single = parse_single_json(&single_out);
  assert_eq!(single["command"], "query.def");
  assert_eq!(single["data"]["id"], "app.main/plain-styled");
  assert!(single["data"].get("items").is_none(), "single target must stay flat");

  // Multi-target JSON with --summary and one missing target reports per-item error cleanly.
  let batch_json_out = run_calcit(
    REF_FIXTURE,
    &[
      "query",
      "def",
      "app.main/plain-styled",
      "app.main/shadowed",
      "app.main/no-such-def",
      "--summary",
      "--format",
      "json",
    ],
  );
  assert_success(&batch_json_out);
  let batch_json = parse_single_json(&batch_json_out);
  assert_eq!(batch_json["command"], "query.def");
  assert_eq!(batch_json["data"]["count"], 3);
  let items = batch_json["data"]["items"].as_array().expect("items array");
  assert_eq!(items.len(), 3);
  assert_eq!(items[0]["id"], "app.main/plain-styled");
  assert!(items[0]["revision"].is_string());
  assert_eq!(items[1]["id"], "app.main/shadowed");
  assert_eq!(items[2]["id"], "app.main/no-such-def");
  assert!(items[2]["error"].as_str().is_some_and(|e| e.contains("no-such-def")));
  assert_eq!(batch_json["diagnostics"].as_array().expect("diagnostics").len(), 1);

  // Multi-target EDN parses as one valid Cirru EDN document with :items.
  let batch_edn_out = run_calcit(
    REF_FIXTURE,
    &["query", "def", "app.main/plain-styled", "app.main/shadowed", "--format", "edn"],
  );
  let edn_text = assert_success(&batch_edn_out);
  let parsed = cirru_edn::parse(&edn_text).unwrap_or_else(|error| panic!("batch query def EDN should parse: {error}\n{edn_text}"));
  let data = parsed
    .view_map()
    .expect("EDN root map")
    .tag_get("data")
    .expect(":data")
    .view_map()
    .expect(":data map");
  assert_eq!(data.tag_get("count"), Some(&cirru_edn::Edn::Number(2.0)));
  let edn_items = data.tag_get("items").expect(":items").view_list().expect(":items list");
  assert_eq!(edn_items.len(), 2);

  // Multi-target human output has separated sections.
  let batch_human = assert_success(&run_calcit(
    REF_FIXTURE,
    &["query", "def", "app.main/plain-styled", "app.main/shadowed"],
  ));
  assert!(batch_human.contains("# Definition `app.main/plain-styled`"), "{batch_human}");
  assert!(batch_human.contains("# Definition `app.main/shadowed`"), "{batch_human}");
  assert!(batch_human.contains("\n---\n"), "{batch_human}");

  // `--format cirru` rejects multiple targets cleanly.
  let cirru_multi = run_calcit(
    REF_FIXTURE,
    &["query", "def", "app.main/plain-styled", "app.main/shadowed", "--format", "cirru"],
  );
  assert!(!cirru_multi.status.success());
  assert!(
    String::from_utf8_lossy(&cirru_multi.stderr).contains("single target"),
    "stderr: {}",
    String::from_utf8_lossy(&cirru_multi.stderr)
  );
}

#[test]
fn query_schema_batch_and_single_target_compatibility() {
  // Single-target backward compatibility.
  let single_out = run_calcit(REF_FIXTURE, &["query", "schema", "app.ui/global", "--format", "json"]);
  assert_success(&single_out);
  let single = parse_single_json(&single_out);
  assert_eq!(single["command"], "query.schema");
  assert_eq!(single["data"]["id"], "app.ui/global");
  assert_eq!(single["data"]["canonical_schema"], "Map Tag Number");
  assert!(single["data"].get("items").is_none());

  // Multi-target JSON with valid targets and one missing target.
  let batch_json_out = run_calcit(
    REF_FIXTURE,
    &[
      "query",
      "schema",
      "app.ui/global",
      "app.ui/column",
      "app.ui/missing",
      "--format",
      "json",
    ],
  );
  assert_success(&batch_json_out);
  let batch_json = parse_single_json(&batch_json_out);
  assert_eq!(batch_json["command"], "query.schema");
  assert_eq!(batch_json["data"]["count"], 3);
  let items = batch_json["data"]["items"].as_array().expect("items array");
  assert_eq!(items[0]["id"], "app.ui/global");
  assert_eq!(items[0]["canonical_schema"], "Map Tag Number");
  assert_eq!(items[1]["id"], "app.ui/column");
  assert_eq!(items[1]["canonical_schema"], "Map Tag Number");
  assert_eq!(items[2]["id"], "app.ui/missing");
  assert!(items[2]["error"].is_string());
  assert_eq!(batch_json["diagnostics"].as_array().expect("diagnostics").len(), 1);

  // Multi-target EDN parses as one document with :items.
  let batch_edn_out = run_calcit(
    REF_FIXTURE,
    &["query", "schema", "app.ui/global", "app.ui/column", "--format", "edn"],
  );
  let edn_text = assert_success(&batch_edn_out);
  let parsed = cirru_edn::parse(&edn_text).unwrap_or_else(|error| panic!("batch query schema EDN should parse: {error}\n{edn_text}"));
  let data = parsed
    .view_map()
    .expect("EDN root map")
    .tag_get("data")
    .expect(":data")
    .view_map()
    .expect(":data map");
  assert_eq!(data.tag_get("count"), Some(&cirru_edn::Edn::Number(2.0)));
  assert_eq!(data.tag_get("items").expect(":items").view_list().expect(":items list").len(), 2);
}

#[test]
fn query_type_at_multi_path_and_validation() {
  // Multi-path JSON returns aggregated items in a single pass.
  let multi_json_out = run_calcit(
    REF_FIXTURE,
    &[
      "query",
      "type-at",
      "app.main/plain-styled",
      "--path",
      "@3.1",
      "--path",
      "@3.2",
      "--format",
      "json",
    ],
  );
  assert_success(&multi_json_out);
  let multi_json = parse_single_json(&multi_json_out);
  assert_eq!(multi_json["schema_version"], 2);
  assert_eq!(multi_json["command"], "query.type-at");
  assert_eq!(multi_json["data"]["id"], "app.main/plain-styled");
  assert_eq!(multi_json["data"]["count"], 2);
  let items = multi_json["data"]["items"].as_array().expect("items array");
  assert_eq!(items.len(), 2);
  assert_eq!(items[0]["path"], "code@3.1");
  assert_eq!(items[0]["expression"], "ui/global");
  assert_eq!(items[0]["inferred_type"], "Map Tag Number");
  assert_eq!(items[1]["path"], "code@3.2");
  assert_eq!(items[1]["expression"], "column");
  assert_eq!(items[1]["inferred_type"], "Map Tag Number");

  // Multi-path EDN parses cleanly as a single document.
  let multi_edn_out = run_calcit(
    REF_FIXTURE,
    &[
      "query",
      "type-at",
      "app.main/plain-styled",
      "--path",
      "@3.1",
      "--path",
      "@3.2",
      "--format",
      "edn",
    ],
  );
  let edn_text = assert_success(&multi_edn_out);
  let parsed = cirru_edn::parse(&edn_text).unwrap_or_else(|error| panic!("multi-path type-at EDN should parse: {error}\n{edn_text}"));
  let items_list = parsed
    .view_map()
    .expect("EDN root map")
    .tag_get("data")
    .expect(":data")
    .view_map()
    .expect(":data map")
    .tag_get("items")
    .expect(":items")
    .view_list()
    .expect(":items list");
  assert_eq!(items_list.len(), 2);

  // Validation: omitting both --path and --all-bindings fails.
  let missing_flags = run_calcit(REF_FIXTURE, &["query", "type-at", "app.main/plain-styled"]);
  assert!(!missing_flags.status.success());

  // Validation: combining --path and --all-bindings fails.
  let conflicting_flags = run_calcit(
    REF_FIXTURE,
    &["query", "type-at", "app.main/plain-styled", "--path", "@3.1", "--all-bindings"],
  );
  assert!(!conflicting_flags.status.success());
}

#[test]
fn query_type_at_all_bindings_reports_params_locals_narrowed_and_return_type() {
  let temp_dir = tempfile::tempdir().expect("tempdir");
  let snapshot_path = temp_dir.path().join("calcit.cirru");
  let snapshot_content = r#"
{} (:about "|type-at --all-bindings fixture") (:package |app)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/main!) (:target :native)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'app.main $ %{} 'FileEntry
      :defs $ {}
        'Input $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :schema $ quote UnionDef
          :code $ quote $ defunion Input String Number
        'compute $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :schema $ quote $ Fn Input Number (-> Number)
          :code $ quote
            defn compute (input scale)
              let
                  base (&+ scale 1)
                match input
                  (String s) (&+ (&str:count s) base)
                  (Number _) (&+ input base)
        'main! $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :schema $ quote $ Fn (-> Unit)
          :code $ quote
            defn main! ()
              compute |hello 2
              &unit
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote (ns app.main)
"#;
  fs::write(&snapshot_path, snapshot_content).expect("write fixture snapshot");
  let snapshot_str = snapshot_path.to_str().expect("utf8 path");

  // JSON format
  let json_out = run_calcit(
    snapshot_str,
    &["query", "type-at", "app.main/compute", "--all-bindings", "--format", "json"],
  );
  assert_success(&json_out);
  let report = parse_single_json(&json_out);
  assert_eq!(report["schema_version"], 2);
  assert_eq!(report["command"], "query.type-at");
  assert_eq!(report["data"]["id"], "app.main/compute");
  assert_eq!(report["data"]["return_type"], "Number");
  assert_eq!(report["data"]["declared_return_type"], "Number");

  let params = report["data"]["parameters"].as_array().expect("parameters array");
  assert_eq!(params.len(), 2);
  assert_eq!(params[0]["name"], "input");
  assert_eq!(params[0]["type"], "app.main/Input");
  assert_eq!(params[1]["name"], "scale");
  assert_eq!(params[1]["type"], "Number");

  let locals = report["data"]["locals"].as_array().expect("locals array");
  assert!(
    locals
      .iter()
      .any(|item| item["name"] == "base" && item["type"] == "Number" && item["path"].is_string()),
    "expected `base: Number` with Snapshot path in locals: {locals:?}"
  );
  assert!(
    locals
      .iter()
      .any(|item| item["name"] == "s" && item["type"] == "String" && item["path"].is_string()),
    "expected pattern binding `s: String` in locals: {locals:?}"
  );

  let narrowed = report["data"]["narrowed"].as_array().expect("narrowed array");
  assert!(
    narrowed
      .iter()
      .any(|item| item["name"] == "input" && item["from_type"] == "app.main/Input"),
    "expected narrowed `input` branch binding: {narrowed:?}"
  );

  // EDN format
  let edn_out = run_calcit(
    snapshot_str,
    &["query", "type-at", "app.main/compute", "--all-bindings", "--format", "edn"],
  );
  let edn_text = assert_success(&edn_out);
  let parsed = cirru_edn::parse(&edn_text).unwrap_or_else(|error| panic!("--all-bindings EDN should parse: {error}\n{edn_text}"));
  let data = parsed
    .view_map()
    .expect("EDN root map")
    .tag_get("data")
    .expect(":data")
    .view_map()
    .expect(":data map");
  assert_eq!(data.tag_get("return-type"), Some(&cirru_edn::Edn::str("Number")));
  assert!(data.tag_get("parameters").is_some());
  assert!(data.tag_get("locals").is_some());
  assert!(data.tag_get("narrowed").is_some());

  // Human format
  let human_text = assert_success(&run_calcit(
    snapshot_str,
    &["query", "type-at", "app.main/compute", "--all-bindings"],
  ));
  assert!(human_text.contains("# All bindings for `app.main/compute`"), "{human_text}");
  assert!(human_text.contains("## Parameters"), "{human_text}");
  assert!(human_text.contains("## Locals"), "{human_text}");
  assert!(human_text.contains("## Narrowed bindings"), "{human_text}");
  assert!(human_text.contains("`base`: `Number`"), "{human_text}");
}
