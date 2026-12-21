//! CLI integration tests for `calcit query refs --transitive` and `--max-depth` (#3745).

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use cirru_edn::Edn;

const TRANSITIVE_SNAPSHOT: &str = r#"
{} (:about "|fixture for query refs --transitive") (:package |app)
  :entries $ {}
    :default $ {} (:init-fn |app.web/main!) (:reload-fn |app.web/reload!) (:mode :native) (:description "|Web entry")
    :worker $ {} (:init-fn |app.worker/start!) (:reload-fn |app.worker/reload!) (:mode :native) (:description "|Worker entry")
    :admin $ {} (:init-fn |app.admin/main!) (:reload-fn |app.admin/reload!) (:mode :native) (:description "|Unrelated admin entry")
  :files $ {}
    |app.core $ %{} :FileEntry
      :defs $ {}
        |User $ %{} :CodeEntry (:doc "|User struct")
          :code $ quote
            defstruct User (:email String)
          :examples $ []
          :tests $ []
        |leaf $ %{} :CodeEntry (:doc "|Leaf helper")
          :code $ quote
            defn leaf (x) (+ x 1)
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
          :tests $ []
        |cycle-target $ %{} :CodeEntry (:doc "|Mutually recursive target")
          :code $ quote
            defn cycle-target (n)
              if (<= n 0) 0 (app.cycle/cycle-back (- n 1))
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
          :tests $ []
      :ns $ %{} :NsEntry (:doc "|Core defs")
        :code $ quote
          ns app.core
            :require
              app.cycle :as app.cycle
    |app.mid $ %{} :FileEntry
      :defs $ {}
        |mid-a $ %{} :CodeEntry (:doc "|Direct caller A")
          :code $ quote
            defn mid-a (x) (core/leaf x)
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
          :tests $ []
            %{} :TestEntry (:name |mid-a-smoke) (:tags $ #{} :unit)
              :code $ quote
                assert= (mid-a 1) 2
        |mid-b $ %{} :CodeEntry (:doc "|Direct caller B")
          :code $ quote
            defn mid-b (x) (core/leaf x)
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
          :tests $ []
        |make-user $ %{} :CodeEntry (:doc "|Constructs User with email")
          :code $ quote
            defn make-user (email) (core/User :email email)
          :examples $ []
          :schema $ quote $ Fn String (-> core/User)
          :tests $ []
      :ns $ %{} :NsEntry (:doc "|Mid layer")
        :code $ quote
          ns app.mid
            :require
              app.core :as core
    |app.top $ %{} :FileEntry
      :defs $ {}
        |handler $ %{} :CodeEntry (:doc "|Transitive caller via diamond")
          :code $ quote
            defn handler (x) (+ (mid/mid-a x) (mid/mid-b x))
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
          :tests $ []
            %{} :TestEntry (:name |handler-ok) (:tags $ #{} :unit)
              :code $ quote
                assert= (handler 1) 4
            %{} :TestEntry (:name |handler-zero) (:tags $ #{} :unit)
              :code $ quote
                assert= (handler 0) 2
        |load-user $ %{} :CodeEntry (:doc "|Calls make-user")
          :code $ quote
            defn load-user (email) (mid/make-user email)
          :examples $ []
          :schema $ quote $ Fn String (-> core/User)
          :tests $ []
      :ns $ %{} :NsEntry (:doc "|Top layer")
        :code $ quote
          ns app.top
            :require
              app.core :as core
              app.mid :as mid
    |app.cycle $ %{} :FileEntry
      :defs $ {}
        |cycle-a $ %{} :CodeEntry (:doc "|Cycle node A calling leaf and cycle-b")
          :code $ quote
            defn cycle-a (n)
              if (<= n 0) (core/leaf n) (cycle-b (- n 1))
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
          :tests $ []
        |cycle-b $ %{} :CodeEntry (:doc "|Cycle node B calling cycle-a")
          :code $ quote
            defn cycle-b (n)
              if (<= n 0) 0 (cycle-a (- n 1))
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
          :tests $ []
        |cycle-back $ %{} :CodeEntry (:doc "|Calls back into app.core/cycle-target")
          :code $ quote
            defn cycle-back (n)
              if (<= n 0) 0 (core/cycle-target (- n 1))
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
          :tests $ []
      :ns $ %{} :NsEntry (:doc "|Cycle layer")
        :code $ quote
          ns app.cycle
            :require
              app.core :as core
    |app.web $ %{} :FileEntry
      :defs $ {}
        |main! $ %{} :CodeEntry (:doc "|Web main")
          :code $ quote
            defn main! ()
              println (top/handler 1)
          :examples $ []
          :tests $ []
        |reload! $ %{} :CodeEntry (:doc "|Web reload")
          :code $ quote
            defn reload! () nil
          :examples $ []
          :tests $ []
      :ns $ %{} :NsEntry (:doc "|Web entry")
        :code $ quote
          ns app.web
            :require
              app.top :as top
    |app.worker $ %{} :FileEntry
      :defs $ {}
        |start! $ %{} :CodeEntry (:doc "|Worker start directly calling leaf")
          :code $ quote
            defn start! ()
              println (core/leaf 10)
          :examples $ []
          :tests $ []
        |reload! $ %{} :CodeEntry (:doc "|Worker reload")
          :code $ quote
            defn reload! () nil
          :examples $ []
          :tests $ []
      :ns $ %{} :NsEntry (:doc "|Worker entry")
        :code $ quote
          ns app.worker
            :require
              app.core :as core
    |app.admin $ %{} :FileEntry
      :defs $ {}
        |main! $ %{} :CodeEntry (:doc "|Admin entry")
          :code $ quote
            defn main! ()
              println (top/load-user |admin@example.com)
          :examples $ []
          :tests $ []
        |reload! $ %{} :CodeEntry (:doc "|Admin reload")
          :code $ quote
            defn reload! () nil
          :examples $ []
          :tests $ []
      :ns $ %{} :NsEntry (:doc "|Admin entry")
        :code $ quote
          ns app.admin
            :require
              app.top :as top
"#;

fn write_fixture() -> (tempfile::TempDir, std::path::PathBuf) {
  let dir = tempfile::tempdir().expect("create temp dir");
  let snapshot_path = dir.path().join("calcit.cirru");
  fs::write(&snapshot_path, TRANSITIVE_SNAPSHOT.trim_start()).expect("write fixture snapshot");
  (dir, snapshot_path)
}

fn run_calcit(snapshot: &Path, args: &[&str]) -> Output {
  Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("NO_COLOR", "1")
    .arg("--tips-level")
    .arg("none")
    .arg(snapshot)
    .args(args)
    .output()
    .expect("run calcit")
}

fn stdout(output: &Output) -> String {
  String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
  String::from_utf8_lossy(&output.stderr).into_owned()
}

fn edn_get<'a>(value: &'a Edn, key: &str) -> &'a Edn {
  let Edn::Map(map) = value else {
    panic!("expected EDN map, got: {value}");
  };
  map.get(&Edn::tag(key)).unwrap_or_else(|| panic!("missing :{key} in {value}"))
}

fn edn_has(value: &Edn, key: &str) -> bool {
  matches!(value, Edn::Map(map) if map.get(&Edn::tag(key)).is_some())
}

#[test]
fn query_refs_without_transitive_is_backward_compatible() {
  let (_dir, snapshot) = write_fixture();

  let json_out = run_calcit(&snapshot, &["query", "refs", "app.core/leaf", "--format", "json"]);
  assert!(json_out.status.success(), "json failed: {}", stderr(&json_out));
  let json: serde_json::Value = serde_json::from_str(&stdout(&json_out)).expect("valid json");
  let data = &json["data"];
  assert!(data.get("transitive").is_none(), "default output must omit transitive: {data}");
  assert!(data.get("transitive_total").is_none());
  assert!(data.get("transitive_truncated").is_none());
  assert!(data.get("affected_entries").is_none());
  assert!(data.get("affected_tests_total").is_none());
  assert!(data["filters"].get("transitive").is_none());
  assert!(data["filters"].get("max_depth").is_none());

  let edn_out = run_calcit(&snapshot, &["query", "refs", "app.core/leaf", "--format", "edn"]);
  assert!(edn_out.status.success(), "edn failed: {}", stderr(&edn_out));
  let edn = cirru_edn::parse(stdout(&edn_out).trim()).expect("valid edn");
  let edn_data = edn_get(&edn, "data");
  assert!(!edn_has(edn_data, "transitive"));
  assert!(!edn_has(edn_data, "affected-entries"));

  let human_out = run_calcit(&snapshot, &["query", "refs", "app.core/leaf"]);
  assert!(human_out.status.success(), "human failed: {}", stderr(&human_out));
  let human = stdout(&human_out);
  assert!(!human.contains("Transitive Impact"), "{human}");
  assert!(!human.contains("Affected entries"), "{human}");
}

#[test]
fn query_refs_transitive_multi_hop_cycle_entries_and_tests() {
  let (_dir, snapshot) = write_fixture();

  let json_out = run_calcit(&snapshot, &["query", "refs", "app.core/leaf", "--transitive", "--format", "json"]);
  assert!(json_out.status.success(), "json failed: {}", stderr(&json_out));
  let json: serde_json::Value = serde_json::from_str(&stdout(&json_out)).expect("valid json");
  let data = &json["data"];

  assert_eq!(data["filters"]["transitive"], true);
  assert!(data["filters"].get("max_depth").is_none());
  assert_eq!(data["transitive_truncated"], false);
  assert_eq!(data["affected_entries"], serde_json::json!(["default", "worker"]));
  assert_eq!(data["affected_tests_total"], 3);

  let transitive = data["transitive"].as_array().expect("transitive array");
  // Expected deterministic BFS order by (depth, definition):
  // depth 1: app.cycle/cycle-a, app.mid/mid-a (1 test), app.mid/mid-b, app.worker/start!
  // depth 2: app.cycle/cycle-b (via app.cycle/cycle-a), app.top/handler (via app.mid/mid-a, 2 tests)
  // depth 3: app.web/main! (via app.top/handler)
  let summary: Vec<(u64, &str, &str, u64)> = transitive
    .iter()
    .map(|item| {
      (
        item["depth"].as_u64().unwrap(),
        item["definition"].as_str().unwrap(),
        item["via"].as_str().unwrap(),
        item["affected_tests_count"].as_u64().unwrap(),
      )
    })
    .collect();
  assert_eq!(
    summary,
    vec![
      (1, "app.cycle/cycle-a", "app.core/leaf", 0),
      (1, "app.mid/mid-a", "app.core/leaf", 1),
      (1, "app.mid/mid-b", "app.core/leaf", 0),
      (1, "app.worker/start!", "app.core/leaf", 0),
      (2, "app.cycle/cycle-b", "app.cycle/cycle-a", 0),
      (2, "app.top/handler", "app.mid/mid-a", 2),
      (3, "app.web/main!", "app.top/handler", 0),
    ]
  );
  assert_eq!(data["transitive_total"], 7);

  // Verify attached test names on handler are deterministically sorted.
  let handler = transitive.iter().find(|i| i["definition"] == "app.top/handler").unwrap();
  assert_eq!(handler["affected_tests"], serde_json::json!(["handler-ok", "handler-zero"]));

  // Verify EDN single-document parity with JSON.
  let edn_out = run_calcit(&snapshot, &["query", "refs", "app.core/leaf", "--transitive", "--format", "edn"]);
  assert!(edn_out.status.success(), "edn failed: {}", stderr(&edn_out));
  let edn = cirru_edn::parse(stdout(&edn_out).trim()).expect("single valid Cirru EDN doc");
  let edn_data = edn_get(&edn, "data");
  assert_eq!(edn_get(edn_get(edn_data, "filters"), "transitive"), &Edn::Bool(true));
  assert_eq!(edn_get(edn_data, "transitive-total"), &Edn::Number(7.0));
  assert_eq!(edn_get(edn_data, "transitive-truncated"), &Edn::Bool(false));
  assert_eq!(edn_get(edn_data, "affected-tests-total"), &Edn::Number(3.0));
  let Edn::List(edn_entries) = edn_get(edn_data, "affected-entries") else {
    panic!("expected affected-entries list");
  };
  assert_eq!(edn_entries.0, vec![Edn::str("default"), Edn::str("worker")]);

  // Verify human output renders summary and Transitive Impact section.
  let human_out = run_calcit(&snapshot, &["query", "refs", "app.core/leaf", "--transitive", "--summary-only"]);
  assert!(human_out.status.success(), "human failed: {}", stderr(&human_out));
  let human = stdout(&human_out);
  assert!(human.contains("- Transitive impact: 7 definition(s)"), "{human}");
  assert!(human.contains("- Affected entries: `default`, `worker`"), "{human}");
  assert!(human.contains("- Affected tests: 3"), "{human}");
  assert!(human.contains("## Transitive Impact"), "{human}");
  assert!(human.contains("- depth 3: `app.web/main!` (via `app.top/handler`)"), "{human}");
}

#[test]
fn query_refs_transitive_respects_max_depth_and_validation() {
  let (_dir, snapshot) = write_fixture();

  // --max-depth 1 returns only depth 1 items, sets transitive_truncated=true, and still attributes affected_entries.
  let d1_out = run_calcit(
    &snapshot,
    &[
      "query",
      "refs",
      "app.core/leaf",
      "--transitive",
      "--max-depth",
      "1",
      "--format",
      "json",
    ],
  );
  assert!(d1_out.status.success(), "max-depth 1 failed: {}", stderr(&d1_out));
  let d1: serde_json::Value = serde_json::from_str(&stdout(&d1_out)).expect("valid json");
  assert_eq!(d1["data"]["filters"]["max_depth"], 1);
  assert_eq!(d1["data"]["transitive_total"], 4);
  assert_eq!(d1["data"]["transitive_truncated"], true);
  assert_eq!(d1["data"]["affected_entries"], serde_json::json!(["default", "worker"]));
  assert!(d1["data"]["transitive"].as_array().unwrap().iter().all(|item| item["depth"] == 1));

  // --max-depth 2 returns depth 1 and 2, truncates depth 3 (`app.web/main!`).
  let d2_out = run_calcit(
    &snapshot,
    &[
      "query",
      "refs",
      "app.core/leaf",
      "--transitive",
      "--max-depth",
      "2",
      "--format",
      "json",
    ],
  );
  assert!(d2_out.status.success(), "max-depth 2 failed: {}", stderr(&d2_out));
  let d2: serde_json::Value = serde_json::from_str(&stdout(&d2_out)).expect("valid json");
  assert_eq!(d2["data"]["transitive_total"], 6);
  assert_eq!(d2["data"]["transitive_truncated"], true);

  // Validation: --max-depth without --transitive is rejected.
  let missing_flag = run_calcit(&snapshot, &["query", "refs", "app.core/leaf", "--max-depth", "2"]);
  assert!(!missing_flag.status.success());
  assert!(stderr(&missing_flag).contains("--transitive"), "{}", stderr(&missing_flag));

  // Validation: --max-depth 0 is rejected.
  let zero_depth = run_calcit(&snapshot, &["query", "refs", "app.core/leaf", "--transitive", "--max-depth", "0"]);
  assert!(!zero_depth.status.success());
  assert!(stderr(&zero_depth).contains("at least 1"), "{}", stderr(&zero_depth));
}

#[test]
fn query_refs_transitive_handles_target_cycle_and_struct_field_entry_attribution() {
  let (_dir, snapshot) = write_fixture();

  // Mutual cycle involving the target itself (`app.core/cycle-target <-> app.cycle/cycle-back`):
  // must terminate and must not re-list `app.core/cycle-target` at depth 2.
  let cycle_out = run_calcit(
    &snapshot,
    &["query", "refs", "app.core/cycle-target", "--transitive", "--format", "json"],
  );
  assert!(cycle_out.status.success(), "cycle query failed: {}", stderr(&cycle_out));
  let cycle_json: serde_json::Value = serde_json::from_str(&stdout(&cycle_out)).expect("valid json");
  let cycle_items = cycle_json["data"]["transitive"].as_array().expect("transitive");
  assert_eq!(cycle_items.len(), 1, "{cycle_items:#?}");
  assert_eq!(cycle_items[0]["definition"], "app.cycle/cycle-back");
  assert_eq!(cycle_items[0]["depth"], 1);
  assert_eq!(cycle_json["data"]["affected_entries"], serde_json::json!([]));

  // Struct field target `app.core/User:email` propagates through `make-user -> load-user -> app.admin/main!`.
  let field_out = run_calcit(
    &snapshot,
    &["query", "refs", "app.core/User:email", "--transitive", "--format", "json"],
  );
  assert!(field_out.status.success(), "field transitive failed: {}", stderr(&field_out));
  let field_json: serde_json::Value = serde_json::from_str(&stdout(&field_out)).expect("valid json");
  assert_eq!(field_json["data"]["affected_entries"], serde_json::json!(["admin"]));
  let field_items: Vec<(u64, &str, &str)> = field_json["data"]["transitive"]
    .as_array()
    .unwrap()
    .iter()
    .map(|item| {
      (
        item["depth"].as_u64().unwrap(),
        item["definition"].as_str().unwrap(),
        item["via"].as_str().unwrap(),
      )
    })
    .collect();
  assert_eq!(
    field_items,
    vec![
      (1, "app.mid/make-user", "app.core/User:email"),
      (2, "app.top/load-user", "app.mid/make-user"),
      (3, "app.admin/main!", "app.top/load-user"),
    ]
  );

  // Querying an entry's own init-fn directly with --transitive still attributes that entry.
  let entry_self = run_calcit(&snapshot, &["query", "refs", "app.admin/main!", "--transitive", "--format", "json"]);
  assert!(entry_self.status.success(), "entry self query failed: {}", stderr(&entry_self));
  let entry_json: serde_json::Value = serde_json::from_str(&stdout(&entry_self)).expect("valid json");
  assert_eq!(entry_json["data"]["transitive_total"], 0);
  assert_eq!(entry_json["data"]["affected_entries"], serde_json::json!(["admin"]));
}
