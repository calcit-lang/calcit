use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static TEST_DIRECTORY_COUNTER: AtomicU64 = AtomicU64::new(0);

#[path = "fix_cli/attached_and_rewrite.rs"]
mod attached_and_rewrite;
#[path = "fix_cli/core_nominal_rules.rs"]
mod core_nominal_rules;
#[path = "fix_cli/presets_and_cleanup.rs"]
mod presets_and_cleanup;
#[path = "fix_cli/proof_and_boundary.rs"]
mod proof_and_boundary;
#[path = "fix_cli/rename_and_refactor.rs"]
mod rename_and_refactor;
#[path = "fix_cli/schema_synthesis.rs"]
mod schema_synthesis;
#[path = "fix_cli/spread_and_variadic.rs"]
mod spread_and_variadic;
#[path = "fix_cli/strict_workflow.rs"]
mod strict_workflow;

struct TestDirectory(PathBuf);

impl TestDirectory {
  fn create() -> Self {
    let nonce = SystemTime::now()
      .duration_since(UNIX_EPOCH)
      .expect("test clock should be valid")
      .as_nanos();
    let counter = TEST_DIRECTORY_COUNTER.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!("calcit-fix-cli-{}-{nonce}-{counter}", std::process::id()));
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

fn run_fix(snapshot: &Path, args: &[&str]) -> Output {
  Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("NO_COLOR", "1")
    .arg("--tips-level")
    .arg("none")
    .arg(snapshot)
    .arg("fix")
    .args(args)
    .output()
    .expect("fix command should run")
}

fn run_fix_with_entry(snapshot: &Path, entry: &str, args: &[&str]) -> Output {
  Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("NO_COLOR", "1")
    .arg("--tips-level")
    .arg("none")
    .arg("--entry")
    .arg(entry)
    .arg(snapshot)
    .arg("fix")
    .args(args)
    .output()
    .expect("entry-scoped fix command should run")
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

fn run_calcit_with_emit_path(snapshot: &Path, emit_path: &Path, args: &[&str]) -> Output {
  Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("NO_COLOR", "1")
    .arg("--tips-level")
    .arg("none")
    .arg("--emit-path")
    .arg(emit_path)
    .arg(snapshot)
    .args(args)
    .output()
    .expect("calcit command should run with an isolated emit path")
}

fn parse_stdout(output: &Output) -> serde_json::Value {
  serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
    panic!(
      "fix stdout should contain one JSON value: {error}\nstdout:\n{}\nstderr:\n{}",
      String::from_utf8_lossy(&output.stdout),
      String::from_utf8_lossy(&output.stderr)
    )
  })
}

fn assert_migration_fixture_contract_diagnostics(report: &serde_json::Value, migrated: bool) {
  // The removed API receives a declared Enum, so its migration is proven;
  // only the unrelated contradicted field contracts remain for review.
  let mut expected = vec![
    ("E_GENERIC_WHERE_BOUND_MISMATCH", "fix-command.main/dynamic-struct-field"),
    ("E_FN_ARG_TYPE_MISMATCH", "fix-command.main/option-struct-field"),
    ("E_GENERIC_WHERE_BOUND_MISMATCH", "fix-command.main/runtime-struct-field"),
    ("E_FN_ARG_TYPE_MISMATCH", "fix-command.main/union-struct-field"),
    ("E_GENERIC_WHERE_BOUND_MISMATCH", "fix-command.main/unknown-struct-field"),
  ];
  if !migrated {
    expected.push(("E_FN_RETURN_UNPROVEN", "fix-command.main/fixable"));
    expected.push(("E_FN_RETURN_UNPROVEN", "fix-command.main/legacy-enum"));
    expected.push(("E_FN_RETURN_UNPROVEN", "fix-command.main/legacy-enum-overlap"));
    expected.push(("E_FN_RETURN_UNPROVEN", "fix-command.main/legacy-nested"));
  }
  let diagnostics = report["diagnostics"].as_array().expect("workflow diagnostics should be an array");
  assert_eq!(diagnostics.len(), expected.len(), "{diagnostics:?}");
  for (code, definition) in expected {
    assert!(
      diagnostics
        .iter()
        .any(|item| item["code"] == code && item["definition"] == definition),
      "missing {code} at {definition}: {diagnostics:?}"
    );
  }
  for definition in ["fix-command.main/option-struct-field", "fix-command.main/union-struct-field"] {
    let diagnostic = diagnostics.iter().find(|item| item["definition"] == definition).unwrap();
    assert!(
      diagnostic["message"]
        .as_str()
        .unwrap()
        .contains("argument 2: expected `:number`, got `:tag`")
    );
    assert_eq!(diagnostic["location"]["ns"], "fix-command.main");
    assert_eq!(diagnostic["location"]["coord"], serde_json::json!([3]));
  }
  if migrated {
    assert!(
      diagnostics.iter().all(|item| !matches!(
        item["definition"].as_str(),
        Some(
          "fix-command.main/fixable"
            | "fix-command.main/legacy-enum"
            | "fix-command.main/legacy-enum-overlap"
            | "fix-command.main/legacy-nested"
        )
      )),
      "{diagnostics:?}"
    );
  }
}

fn assert_success(output: &Output, context: &str) {
  assert!(
    output.status.success(),
    "{context} failed:\nstdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&output.stdout),
    String::from_utf8_lossy(&output.stderr)
  );
}

fn copy_fixture(fixture: &str) -> (TestDirectory, PathBuf) {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy(fixture, &snapshot).unwrap_or_else(|e| panic!("fixture `{fixture}` should copy: {e}"));
  (directory, snapshot)
}

fn write_snapshot(content: &str) -> (TestDirectory, PathBuf) {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::write(&snapshot, content).expect("snapshot should write");
  (directory, snapshot)
}

fn run_fix_json(snapshot: &Path, args: &[&str], context: &str) -> serde_json::Value {
  let output = run_fix(snapshot, args);
  assert_success(&output, context);
  parse_stdout(&output)
}

fn apply_fix_json(snapshot: &Path, preview_args: &[&str], revision: &str, context: &str) -> serde_json::Value {
  let mut args = preview_args.to_vec();
  args.extend(["--apply", "--allow-no-vcs", "--expect-revision", revision]);
  run_fix_json(snapshot, &args, context)
}

fn apply_edit_transaction(snapshot: &Path, operations: &[&[&str]], context: &str) {
  let code = serde_json::to_string(operations).expect("edit transaction operations should serialize");
  let output = run_calcit(snapshot, &["edit", "transaction", "--code", &code, "--format", "json"]);
  assert_success(&output, context);
}
