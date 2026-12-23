use std::fs;
use std::path::Path;
use std::process::{Command, Output};
use tempfile::tempdir;

fn run_calcit(args: &[&str]) -> Output {
  Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("NO_COLOR", "1")
    .arg("--tips-level")
    .arg("none")
    .args(args)
    .output()
    .expect("calcit command should execute")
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

fn write_snapshot(dir: &Path, name: &str, defs_edn: &str) -> String {
  let content = format!(
    r#"
{{}} (:about "|api-diff test fixture") (:package |demo) (:version |0.1.0)
  :entries $ {{}}
    :default $ {{}} (:mode :native) (:init-fn |demo.core/main!) (:reload-fn |demo.core/main!)
      :modules $ []
  :files $ {{}}
    |demo.core $ %{{}} :FileEntry
      :defs $ {{}}
{defs_edn}
      :ns $ %{{}} :NsEntry (:doc |)
        :code $ quote
          ns demo.core
"#
  );
  let path = dir.join(name);
  fs::write(&path, content).expect("write fixture snapshot");
  path.to_string_lossy().into_owned()
}

#[test]
fn api_diff_identical_and_patch_changes() {
  let dir = tempdir().expect("tempdir");
  let base = write_snapshot(
    dir.path(),
    "base.cirru",
    r#"        |main! $ %{} :CodeEntry (:doc |)
          :code $ quote
            defn main! () nil
          :schema $ quote
            Fn (-> Unit)
        |add $ %{} :CodeEntry (:doc "|adds two numbers")
          :code $ quote
            defn add (a b) (+ a b)
          :schema $ quote
            Fn Number Number (-> Number)"#,
  );
  let same_target = write_snapshot(
    dir.path(),
    "same.cirru",
    r#"        |main! $ %{} :CodeEntry (:doc |)
          :code $ quote
            defn main! () nil
          :schema $ quote
            Fn (-> Unit)
        |add $ %{} :CodeEntry (:doc "|adds two numbers")
          :code $ quote
            defn add (a b) (+ a b)
          :schema $ quote
            Fn Number Number (-> Number)"#,
  );
  let patch_target = write_snapshot(
    dir.path(),
    "patch.cirru",
    r#"        |main! $ %{} :CodeEntry (:doc |)
          :code $ quote
            defn main! () nil
          :schema $ quote
            Fn (-> Unit)
        |add $ %{} :CodeEntry (:doc "|adds two numbers (improved)")
          :code $ quote
            defn add (a b) (+ b a)
          :schema $ quote
            Fn Number Number (-> Number)"#,
  );

  // Identical snapshots => none
  let out_none = run_calcit(&["analyze", "api-diff", &base, &same_target, "--format", "json"]);
  assert_success(&out_none);
  let json_none = parse_single_json(&out_none);
  assert_eq!(json_none["schema_version"], 1);
  assert_eq!(json_none["kind"], "api-diff");
  assert_eq!(json_none["data"]["compatibility"], "none");
  assert_eq!(json_none["data"]["recommended_bump"], "none");
  assert_eq!(json_none["data"]["pre_1_0_bump"], "none");
  assert_eq!(json_none["data"]["summary"]["total"], 0);

  // Body-only change via positional main snapshot input (`calcit <target> analyze api-diff <base>`)
  let out_patch = run_calcit(&[&patch_target, "analyze", "api-diff", &base, "--format", "json"]);
  assert_success(&out_patch);
  let json_patch = parse_single_json(&out_patch);
  assert_eq!(json_patch["data"]["compatibility"], "patch");
  assert_eq!(json_patch["data"]["recommended_bump"], "patch");
  assert_eq!(json_patch["data"]["pre_1_0_bump"], "patch");
  assert_eq!(json_patch["data"]["summary"]["patch"], 1);
  assert_eq!(json_patch["data"]["changes"][0]["kind"], "body-changed");
}

#[test]
fn api_diff_additive_and_breaking_with_human_edn_json_parity() {
  let dir = tempdir().expect("tempdir");
  let base = write_snapshot(
    dir.path(),
    "base.cirru",
    r#"        |main! $ %{} :CodeEntry (:doc |)
          :code $ quote
            defn main! () nil
          :schema $ quote
            Fn (-> Unit)
        |on-event $ %{} :CodeEntry (:doc |)
          :code $ quote
            defn on-event (cb) nil
          :schema $ quote
            Fn (Fn String (-> Unit)) (-> Unit)
        |Status $ %{} :CodeEntry (:doc |)
          :code $ quote
            defenum Status (:ok) (:err String)"#,
  );

  // Additive: new public definition
  let additive_target = write_snapshot(
    dir.path(),
    "additive.cirru",
    r#"        |main! $ %{} :CodeEntry (:doc |)
          :code $ quote
            defn main! () nil
          :schema $ quote
            Fn (-> Unit)
        |on-event $ %{} :CodeEntry (:doc |)
          :code $ quote
            defn on-event (cb) nil
          :schema $ quote
            Fn (Fn String (-> Unit)) (-> Unit)
        |Status $ %{} :CodeEntry (:doc |)
          :code $ quote
            defenum Status (:ok) (:err String)
        |helper $ %{} :CodeEntry (:doc |)
          :code $ quote
            defn helper (x) x
          :schema $ quote
            Fn Number (-> Number)"#,
  );

  let out_add = run_calcit(&["analyze", "api-diff", &base, &additive_target, "--format", "json"]);
  assert_success(&out_add);
  let json_add = parse_single_json(&out_add);
  assert_eq!(json_add["data"]["compatibility"], "additive");
  assert_eq!(json_add["data"]["recommended_bump"], "minor");
  assert_eq!(json_add["data"]["pre_1_0_bump"], "patch");
  assert_eq!(json_add["data"]["summary"]["additive"], 1);

  // Breaking: added :features #{:io} on main!, changed callback :features on on-event, added variant on Status
  let breaking_target = write_snapshot(
    dir.path(),
    "breaking.cirru",
    r#"        |main! $ %{} :CodeEntry (:doc |)
          :code $ quote
            defn main! () nil
          :schema $ quote
            Fn (-> Unit) (:features :io)
        |on-event $ %{} :CodeEntry (:doc |)
          :code $ quote
            defn on-event (cb) nil
          :schema $ quote
            Fn (Fn String (-> Unit) (:features :state)) (-> Unit)
        |Status $ %{} :CodeEntry (:doc |)
          :code $ quote
            defenum Status (:ok) (:err String) (:pending)"#,
  );

  // Human output
  let out_human = assert_success(&run_calcit(&["analyze", "api-diff", &base, &breaking_target]));
  assert!(out_human.contains("# API Diff"), "human output:\n{out_human}");
  assert!(out_human.contains("Compatibility: **breaking**"), "human output:\n{out_human}");
  assert!(
    out_human.contains("Recommended bump (>=1.0): `major`"),
    "human output:\n{out_human}"
  );
  assert!(out_human.contains("Pre-1.0 bump (0.y.z): `minor`"), "human output:\n{out_human}");
  assert!(out_human.contains("schema-features-added"), "human output:\n{out_human}");
  assert!(out_human.contains("schema-callback-features-changed"), "human output:\n{out_human}");
  assert!(out_human.contains("enum-variant-added"), "human output:\n{out_human}");

  // JSON output
  let out_json = run_calcit(&["analyze", "api-diff", &base, &breaking_target, "--format", "json"]);
  assert_success(&out_json);
  let json = parse_single_json(&out_json);
  assert_eq!(json["data"]["compatibility"], "breaking");
  assert_eq!(json["data"]["recommended_bump"], "major");
  assert_eq!(json["data"]["pre_1_0_bump"], "minor");
  assert_eq!(json["data"]["summary"]["breaking"], 3);

  // Cirru EDN output (single parseable document, kebab-case keys, semantically equivalent)
  let out_edn = assert_success(&run_calcit(&["analyze", "api-diff", &base, &breaking_target, "--format", "edn"]));
  let parsed_edn =
    cirru_edn::parse(&out_edn).unwrap_or_else(|error| panic!("--format edn should parse as one EDN document: {error}\n{out_edn}"));
  let root = parsed_edn.view_map().expect("EDN root should be a map");
  assert_eq!(root.tag_get("schema-version"), Some(&cirru_edn::Edn::Number(1.0)));
  assert_eq!(root.tag_get("kind"), Some(&cirru_edn::Edn::str("api-diff")));
  let data = root.tag_get("data").expect("EDN :data").view_map().expect(":data map");
  assert_eq!(data.tag_get("compatibility"), Some(&cirru_edn::Edn::str("breaking")));
  assert_eq!(data.tag_get("recommended-bump"), Some(&cirru_edn::Edn::str("major")));
  assert_eq!(data.tag_get("pre-1-0-bump"), Some(&cirru_edn::Edn::str("minor")));
}

#[test]
fn api_diff_reports_missing_file_and_invalid_format_errors() {
  let dir = tempdir().expect("tempdir");
  let existing = write_snapshot(
    dir.path(),
    "ok.cirru",
    r#"        |main! $ %{} :CodeEntry (:doc |)
          :code $ quote
            defn main! () nil"#,
  );
  let missing = dir.path().join("does-not-exist.cirru").to_string_lossy().into_owned();

  let out_missing = run_calcit(&["analyze", "api-diff", &missing, &existing]);
  assert!(!out_missing.status.success(), "missing base file must fail");

  let out_bad_fmt = run_calcit(&["analyze", "api-diff", &existing, &existing, "--format", "yaml"]);
  assert!(!out_bad_fmt.status.success(), "invalid format must fail");
}
