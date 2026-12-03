use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static TEST_DIRECTORY_COUNTER: AtomicU64 = AtomicU64::new(0);

struct TestDirectory(PathBuf);

impl TestDirectory {
  fn create() -> Self {
    let nonce = SystemTime::now()
      .duration_since(UNIX_EPOCH)
      .expect("test clock should be valid")
      .as_nanos();
    let counter = TEST_DIRECTORY_COUNTER.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!("calcit-js-namespace-import-{}-{nonce}-{counter}", std::process::id()));
    fs::create_dir(&path).expect("temporary project should create");
    Self(path)
  }

  fn path(&self) -> &Path {
    &self.0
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

fn assert_success(output: &Output, context: &str) {
  assert!(
    output.status.success(),
    "{context} failed:\nstdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&output.stdout),
    String::from_utf8_lossy(&output.stderr)
  );
}

fn assert_generated_js_runs(project_path: &Path, emit_path: &Path) {
  let script = r#"
import { symlink } from "node:fs/promises";
import { join, resolve } from "node:path";
import { pathToFileURL } from "node:url";

const projectPath = process.env.CALCIT_JS_PROJECT_PATH;
const emitPath = process.env.CALCIT_JS_EMIT_PATH;
await symlink(resolve("node_modules"), join(projectPath, "node_modules"), process.platform === "win32" ? "junction" : "dir");
const generated = await import(pathToFileURL(join(emitPath, "app.main.mjs")).href);
await generated.main_$x_();
"#;
  let output = Command::new("node")
    .current_dir(env!("CARGO_MANIFEST_DIR"))
    .arg("--input-type=module")
    .arg("--eval")
    .arg(script)
    .env("CALCIT_JS_PROJECT_PATH", project_path)
    .env("CALCIT_JS_EMIT_PATH", emit_path)
    .output()
    .expect("node command should run");
  assert_success(&output, "generated JavaScript execution");
}

#[test]
fn legacy_require_list_markers_are_rejected_and_migrated_by_edit_format() {
  // Import syntax and stderr/stdout routing are loader/CLI boundaries, not definition semantics.
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("calcit/fibo.cirru", &snapshot).unwrap();
  let legacy_rules = r#"["[]",["[]","calcit.core",":refer",["[]","range"]]]"#;
  let rejected_edit = run_calcit(
    &snapshot,
    &["edit", "imports", "app.main", "--input-format", "json-ast", "--code", legacy_rules],
  );
  assert!(!rejected_edit.status.success(), "legacy `[]` in edit imports must fail");
  let edit_stderr = String::from_utf8_lossy(&rejected_edit.stderr);
  assert!(edit_stderr.contains("E_LEGACY_REQUIRE_LIST"), "stderr:\n{edit_stderr}");

  // Install canonical import first, update main!, then inject legacy `[]` directly on disk
  // to verify loader rejection and `edit format` migration.
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "imports",
        "app.main",
        "--input-format",
        "cirru",
        "--code",
        "quote $ [] (calcit.core :refer $ range)",
      ],
    ),
    "canonical import edit",
  );
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "def",
        "app.main/main!",
        "--overwrite",
        "--input-format",
        "cirru",
        "--code",
        "quote $ defn main! () $ assert= ([] 0 1 2) (range 3)",
      ],
    ),
    "imported range reference",
  );
  let original_text = fs::read_to_string(&snapshot).unwrap();
  let legacy_text = original_text.replace("(calcit.core :refer (range))", "([] calcit.core :refer ([] range))");
  let legacy_text = if legacy_text == original_text {
    original_text.replace("calcit.core :refer $ range", "[] calcit.core :refer $ [] range")
  } else {
    legacy_text
  };
  assert_ne!(
    legacy_text, original_text,
    "test fixture should inject legacy `[]` markers:\n{original_text}"
  );
  fs::write(&snapshot, &legacy_text).unwrap();

  let query = run_calcit(&snapshot, &["query", "ns", "app.main", "--format", "json"]);
  assert_success(&query, "read-only JSON query still inspects legacy snapshot");
  serde_json::from_slice::<serde_json::Value>(&query.stdout).expect("stdout remains one JSON document");

  let checked_json = run_calcit(&snapshot, &["--check-only", "--keep-going", "--format", "json"]);
  assert!(
    !checked_json.status.success(),
    "check-only --keep-going --format json must reject legacy `[]` in :require"
  );
  let combined_checked = format!(
    "{}{}",
    String::from_utf8_lossy(&checked_json.stdout),
    String::from_utf8_lossy(&checked_json.stderr)
  );
  assert!(combined_checked.contains("E_LEGACY_REQUIRE_LIST"), "output:\n{combined_checked}");
  let checked_human = run_calcit(&snapshot, &["--check-only"]);
  assert!(!checked_human.status.success(), "check-only must reject legacy `[]` in :require");
  assert!(
    String::from_utf8_lossy(&checked_human.stderr).contains("E_LEGACY_REQUIRE_LIST"),
    "stderr:\n{}",
    String::from_utf8_lossy(&checked_human.stderr)
  );
  let native_run = run_calcit(&snapshot, &[]);
  assert!(!native_run.status.success(), "native run must reject legacy `[]` in :require");
  assert!(String::from_utf8_lossy(&native_run.stderr).contains("E_LEGACY_REQUIRE_LIST"));
  let emit_path = directory.path().join("js-out");
  let js_run = run_calcit(&snapshot, &["--emit-path", emit_path.to_str().unwrap(), "js"]);
  assert!(!js_run.status.success(), "JS generation must reject legacy `[]` in :require");
  assert!(String::from_utf8_lossy(&js_run.stderr).contains("E_LEGACY_REQUIRE_LIST"));

  let formatted = run_calcit(&snapshot, &["edit", "format"]);
  assert_success(&formatted, "edit format migrates legacy `[]` in :require");
  assert!(
    String::from_utf8_lossy(&formatted.stdout).contains("Stripped legacy `[]` marker(s)"),
    "stdout:\n{}",
    String::from_utf8_lossy(&formatted.stdout)
  );

  let checked = run_calcit(&snapshot, &["--check-only"]);
  assert_success(&checked, "canonical import strict check after edit format");
  assert!(!String::from_utf8_lossy(&checked.stderr).contains("E_LEGACY_REQUIRE_LIST"));
  assert_success(&run_calcit(&snapshot, &[]), "native execution after edit format");
  assert_success(
    &run_calcit(&snapshot, &["--emit-path", emit_path.to_str().unwrap(), "js"]),
    "JS generation after edit format",
  );
  assert_generated_js_runs(directory.path(), &emit_path);
}

#[test]
fn nominal_decoder_and_source_alias_share_one_js_namespace_binding() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("calcit/fibo.cirru", &snapshot).expect("project fixture should copy");

  for (args, context) in [
    (vec!["edit", "add-ns", "app.model"], "model namespace"),
    (
      vec![
        "edit",
        "def",
        "app.model/Thing",
        "--code",
        "quote $ defstruct Thing (:name 'String)",
      ],
      "nominal struct",
    ),
    (
      vec!["edit", "def", "app.model/sample", "--code", "quote $ def sample $ Thing :name |Ada"],
      "aliased value",
    ),
    (
      vec!["edit", "add-import", "app.main", "--code", "quote $ app.model :as model"],
      "source namespace alias",
    ),
    (
      vec![
        "edit",
        "def",
        "app.main/probe",
        "--code",
        "quote $ defn probe () (println model/sample) (parse-cirru-edn-as \"|%{} :Thing (:name |Ada)\" app.model/Thing)",
      ],
      "value and nominal decoder references",
    ),
    (
      vec![
        "edit",
        "schema",
        "app.main/probe",
        "--code",
        "quote $ Fn (-> app.model/Thing) (:features :io)",
      ],
      "probe schema",
    ),
    (
      vec![
        "edit",
        "def",
        "app.main/main!",
        "--overwrite",
        "--code",
        "quote $ defn main! () $ println $ probe",
      ],
      "reachable entry",
    ),
  ] {
    assert_success(&run_calcit(&snapshot, &args), context);
  }

  assert_success(&run_calcit(&snapshot, &["--check-only"]), "strict entry check");
  let emit_path = directory.path().join("js-out");
  assert_success(
    &run_calcit(
      &snapshot,
      &["--emit-path", emit_path.to_str().expect("emit path should be UTF-8"), "js"],
    ),
    "JS emission",
  );

  let generated = fs::read_to_string(emit_path.join("app.main.mjs")).expect("generated module should exist");
  let import = "import * as $app_DOT_model from \"./app.model.mjs\";";
  assert_eq!(
    generated.matches(import).count(),
    1,
    "namespace binding must be unique:\n{generated}"
  );
  assert!(generated.contains("$app_DOT_model.sample"), "value alias must remain:\n{generated}");
  assert!(
    generated.contains("nominal:$app_DOT_model.Thing"),
    "nominal decoder must remain:\n{generated}"
  );
  if std::env::var_os("CALCIT_JS_NAMESPACE_IMPORT_RUNTIME").is_some() {
    assert_generated_js_runs(directory.path(), &emit_path);
  }
}

#[test]
fn sibling_codec_dependencies_are_emitted_without_unrelated_namespaces() {
  // Artifact closure and Node module loading are JS host boundaries. Decoder
  // semantics are asserted by the fixture's definition-attached tests.
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/js-codec-dependency.cirru", &snapshot).unwrap();
  let emit_path = directory.path().join("js-out");
  assert_success(
    &run_calcit(&snapshot, &["--emit-path", emit_path.to_str().unwrap(), "js"]),
    "emit the entry and its sibling codec",
  );
  assert!(
    emit_path.join("app.model.mjs").is_file(),
    "the sibling codec imports this nominal type"
  );
  assert!(
    emit_path.join("app.leaf.mjs").is_file(),
    "newly filled namespaces contribute transitive codec dependencies"
  );
  assert!(
    !emit_path.join("app.unrelated.mjs").exists(),
    "unreachable namespaces stay excluded"
  );
  assert_generated_js_runs(directory.path(), &emit_path);
}
