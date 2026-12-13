use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn run_calcit(home: &Path, snapshot: &Path, args: &[&str]) -> Output {
  Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("HOME", home)
    .env("NO_COLOR", "1")
    .args(["--tips-level", "none"])
    .arg(snapshot)
    .args(args)
    .output()
    .expect("Calcit CLI should run")
}

fn write_snapshot(dir: &Path, defs: &str) -> PathBuf {
  let snapshot_path = dir.join("calcit.cirru");
  let content = format!(
    r#"{{}} (:package |match-parity-cli)
  :entries $ {{}} $ :default
    {{}} (:description |) (:init-fn 'demo.main/main!) (:mode :native) (:reload-fn 'demo.main/main!) (:target :native)
      :feature-policy $ {{}} (:dynamic :error)
      :modules $ []
      :type-slots $ {{}}
  :files $ {{}} $ 'demo.main
    %{{}} 'FileEntry
      :defs $ {{}}
{defs}
      :ns $ %{{}} 'NsEntry (:doc |)
        :code $ quote $ ns demo.main
"#
  );
  fs::write(&snapshot_path, content).expect("write temp snapshot");
  snapshot_path
}

#[test]
fn check_only_and_typed_ir_reject_duplicate_variant_on_nominal_enum() {
  let root = tempfile::tempdir().expect("create temp workspace");
  let snapshot = write_snapshot(
    root.path(),
    r#"        'Status $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum Status (:ok Number) (:err String)
          :examples $ []
          :schema $ quote EnumDef
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                s $ Status :ok 1
              match s
                (:ok n) n
                (:ok m) m
                (:err _e) 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)"#,
  );

  let check = run_calcit(root.path(), &snapshot, &["--check-only", "--ns", "demo.main", "--format", "json"]);
  let stdout = String::from_utf8_lossy(&check.stdout);
  assert!(!check.status.success(), "duplicate variant match must fail --check-only");
  let doc: serde_json::Value = serde_json::from_str(stdout.trim()).expect("single JSON diagnostic report");
  let diagnostics = doc["diagnostics"].as_array().expect("diagnostics array");
  assert!(
    diagnostics.iter().any(|d| d["code"] == "E_MATCH_DUPLICATE_PATTERN"),
    "expected E_MATCH_DUPLICATE_PATTERN, got: {diagnostics:#?}"
  );

  let typed_ir = run_calcit(root.path(), &snapshot, &["analyze", "typed-ir", "--strict", "--format", "json"]);
  assert!(
    !typed_ir.status.success(),
    "analyze typed-ir --strict must also reject duplicate variant match"
  );
}

#[test]
fn check_only_rejects_non_trailing_and_duplicate_wildcards_with_e_match_wildcard_not_last() {
  for (label, body) in [
    (
      "nominal non-trailing wildcard",
      r#"        'Status $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum Status (:ok Number) (:err String)
          :examples $ []
          :schema $ quote EnumDef
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                s $ Status :ok 1
              match s
                _ 0
                (:ok n) n
          :examples $ []
          :schema $ quote $ Fn (-> Number)"#,
    ),
    (
      "open/anonymous non-trailing wildcard",
      r#"        'classify $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn classify (x)
            match x
              _ 0
              (:dyn n) 1
          :examples $ []
          :schema $ quote $ Fn Dynamic (-> Number) (:open :reflect)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            classify $ :: :dyn 1
          :examples $ []
          :schema $ quote $ Fn (-> Number)"#,
    ),
    (
      "duplicate wildcard",
      r#"        'Status $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum Status (:ok Number) (:err String)
          :examples $ []
          :schema $ quote EnumDef
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                s $ Status :ok 1
              match s
                (:ok n) n
                _ 0
                _ 1
          :examples $ []
          :schema $ quote $ Fn (-> Number)"#,
    ),
  ] {
    let root = tempfile::tempdir().expect("create temp workspace");
    let snapshot = write_snapshot(root.path(), body);

    let check = run_calcit(root.path(), &snapshot, &["--check-only", "--ns", "demo.main", "--format", "json"]);
    let stdout = String::from_utf8_lossy(&check.stdout);
    let stderr = String::from_utf8_lossy(&check.stderr);
    assert!(
      !check.status.success(),
      "{label}: expected --check-only failure\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    let has_code = stdout.contains("E_MATCH_WILDCARD_NOT_LAST") || stderr.contains("E_MATCH_WILDCARD_NOT_LAST");
    assert!(
      has_code,
      "{label}: expected E_MATCH_WILDCARD_NOT_LAST in output\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
  }
}

#[test]
fn exhaustive_nominal_match_with_trailing_wildcard_and_parameterized_deftype_pass_strict() {
  let root = tempfile::tempdir().expect("create temp workspace");
  let snapshot = write_snapshot(
    root.path(),
    r#"        'Status $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum Status (:ok Number) (:err String)
          :examples $ []
          :schema $ quote EnumDef
        'NumResult $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftype NumResult (Result Number String)
          :examples $ []
          :schema nil
        'read-status $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn read-status (s)
            match s
              (:ok n) (str n)
              (:err msg) msg
              _ $ unreachable! |covered
          :examples $ []
          :schema $ quote $ Fn Status (-> String)
        'read-num-result $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn read-num-result (r)
            match r
              (:ok n) (&+ n 1)
              (:err msg) (count msg)
          :examples $ []
          :schema $ quote $ Fn NumResult (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            read-status $ Status :ok 7
          :examples $ []
          :schema $ quote $ Fn (-> String)"#,
  );

  let check = run_calcit(root.path(), &snapshot, &["--check-only", "--ns", "demo.main", "--format", "json"]);
  let check_stdout = String::from_utf8_lossy(&check.stdout);
  let check_stderr = String::from_utf8_lossy(&check.stderr);
  assert!(
    check.status.success(),
    "expected --check-only to pass:\nstdout:\n{check_stdout}\nstderr:\n{check_stderr}"
  );

  let typed_ir = run_calcit(
    root.path(),
    &snapshot,
    &["analyze", "typed-ir", "--ns", "demo.main", "--strict", "--format", "json"],
  );
  let ir_stdout = String::from_utf8_lossy(&typed_ir.stdout);
  let ir_stderr = String::from_utf8_lossy(&typed_ir.stderr);
  assert!(
    typed_ir.status.success(),
    "expected analyze typed-ir --strict to pass:\nstdout:\n{ir_stdout}\nstderr:\n{ir_stderr}"
  );
  let ir_doc: serde_json::Value = serde_json::from_str(ir_stdout.trim()).expect("single JSON report");
  assert_eq!(ir_doc["data"]["portable_ready"], true);
  assert_eq!(ir_doc["data"]["core_lint"]["verified"], true);
  assert_eq!(ir_doc["data"]["core_lint"]["error_count"], 0);
  assert!(
    ir_doc["data"]["core_lint"]["definitions_checked"].as_u64().unwrap_or(0) >= 3,
    "expected read-status, read-num-result, and main! to be checked by Core Lint: {}",
    ir_doc["data"]["core_lint"]
  );
}

#[test]
fn never_scrutinee_and_diverging_branch_avoid_false_not_exhaustive_and_validate_bodies() {
  let ok_root = tempfile::tempdir().expect("create temp workspace");
  let ok_snapshot = write_snapshot(
    ok_root.path(),
    r#"        'Status $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum Status (:ok Number) (:err String)
          :examples $ []
          :schema $ quote EnumDef
        'diverge-scrutinee $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn diverge-scrutinee ()
            match (raise |boom)
              (:ok _v) 1
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'diverge-branch $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn diverge-branch (s)
            match s
              (:ok n) n
              (:err _msg) (unreachable! |err)
          :examples $ []
          :schema $ quote $ Fn Status (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            diverge-branch $ Status :ok 5
          :examples $ []
          :schema $ quote $ Fn (-> Number)"#,
  );

  let check = run_calcit(
    ok_root.path(),
    &ok_snapshot,
    &["--check-only", "--ns", "demo.main", "--format", "json"],
  );
  let check_stdout = String::from_utf8_lossy(&check.stdout);
  let check_stderr = String::from_utf8_lossy(&check.stderr);
  assert!(
    check.status.success(),
    "Never scrutinee and diverging branch should pass --check-only:\nstdout:\n{check_stdout}\nstderr:\n{check_stderr}"
  );

  let typed_ir = run_calcit(
    ok_root.path(),
    &ok_snapshot,
    &["analyze", "typed-ir", "--strict", "--format", "json"],
  );
  let ir_stdout = String::from_utf8_lossy(&typed_ir.stdout);
  let ir_stderr = String::from_utf8_lossy(&typed_ir.stderr);
  assert!(
    typed_ir.status.success(),
    "Never scrutinee and diverging branch should pass analyze typed-ir --strict:\nstdout:\n{ir_stdout}\nstderr:\n{ir_stderr}"
  );

  // Branch body inside a Never-scrutinee match must still be type-checked without reporting E_MATCH_NOT_EXHAUSTIVE.
  let bad_root = tempfile::tempdir().expect("create temp workspace");
  let bad_snapshot = write_snapshot(
    bad_root.path(),
    r#"        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            match (raise |boom)
              (:ok _v) (&+ 1 |bad)
          :examples $ []
          :schema $ quote $ Fn (-> Number)"#,
  );

  let bad_check = run_calcit(
    bad_root.path(),
    &bad_snapshot,
    &["--check-only", "--ns", "demo.main", "--format", "json"],
  );
  let bad_stdout = String::from_utf8_lossy(&bad_check.stdout);
  assert!(
    !bad_check.status.success(),
    "invalid branch body under Never scrutinee must fail --check-only"
  );
  let doc: serde_json::Value = serde_json::from_str(bad_stdout.trim()).expect("single JSON report");
  let diagnostics = doc["diagnostics"].as_array().expect("diagnostics array");
  assert!(
    diagnostics.iter().all(|d| d["code"] != "E_MATCH_NOT_EXHAUSTIVE"),
    "Never scrutinee must not emit E_MATCH_NOT_EXHAUSTIVE: {diagnostics:#?}"
  );
  assert!(!diagnostics.is_empty(), "expected branch body diagnostic: {diagnostics:#?}");
}

#[test]
fn literal_match_in_loop_with_empty_accumulator_passes_check_only_and_typed_ir_strict() {
  let root = tempfile::tempdir().expect("create temp workspace");
  let snapshot = write_snapshot(
    root.path(),
    r#"        'loop-lit $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn loop-lit (n tag)
            loop
                i n
                acc $ []
              if (&<= i 0)
                , acc
                let
                    next-acc $ match tag
                      :a (conj acc 1)
                      :b (conj acc 2)
                      _ acc
                  recur (&- i 1) next-acc
          :examples $ []
          :schema $ quote $ Fn Number Tag (-> (List Number))
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            loop-lit 2 :a
          :examples $ []
          :schema $ quote $ Fn (-> (List Number))"#,
  );

  let check = run_calcit(root.path(), &snapshot, &["--check-only", "--ns", "demo.main", "--format", "json"]);
  let check_stdout = String::from_utf8_lossy(&check.stdout);
  let check_stderr = String::from_utf8_lossy(&check.stderr);
  assert!(
    check.status.success(),
    "expected --check-only to pass for loop with literal match:\nstdout:\n{check_stdout}\nstderr:\n{check_stderr}"
  );

  let typed_ir = run_calcit(
    root.path(),
    &snapshot,
    &["analyze", "typed-ir", "--ns", "demo.main", "--strict", "--format", "json"],
  );
  let ir_stdout = String::from_utf8_lossy(&typed_ir.stdout);
  let ir_stderr = String::from_utf8_lossy(&typed_ir.stderr);
  assert!(
    typed_ir.status.success(),
    "expected analyze typed-ir --strict to pass for loop with literal match:\nstdout:\n{ir_stdout}\nstderr:\n{ir_stderr}"
  );
  let ir_doc: serde_json::Value = serde_json::from_str(ir_stdout.trim()).expect("single JSON report");
  assert_eq!(ir_doc["data"]["portable_ready"], true);
  assert_eq!(ir_doc["data"]["core_lint"]["verified"], true);
  assert_eq!(ir_doc["data"]["core_lint"]["error_count"], 0);
}

#[test]
fn literal_match_preserves_expected_enum_type_for_zero_payload_variants() {
  let root = tempfile::tempdir().expect("create temp workspace");
  let snapshot = write_snapshot(
    root.path(),
    r#"        'Status $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum Status (:ok) (:err)
          :examples $ []
          :schema $ quote EnumDef
        'to-status $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn to-status (tag)
            match tag
              :a :ok
              _ :err
          :examples $ []
          :schema $ quote $ Fn Tag (-> Status)
        'describe-status $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn describe-status (s)
            match s
              (:ok) |ok
              (:err) |err
          :examples $ []
          :schema $ quote $ Fn Status (-> String)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                a $ to-status :a
                b $ to-status :other
              assert= a $ Status :ok
              assert= b $ Status :err
              assert= (describe-status a) |ok
              assert= (describe-status b) |err
              str (describe-status a) |: (describe-status b)
          :examples $ []
          :schema $ quote $ Fn (-> String)"#,
  );

  let check = run_calcit(root.path(), &snapshot, &["--check-only", "--ns", "demo.main", "--format", "json"]);
  let check_stdout = String::from_utf8_lossy(&check.stdout);
  let check_stderr = String::from_utf8_lossy(&check.stderr);
  assert!(
    check.status.success(),
    "expected --check-only to pass for zero-payload enum variants in literal match:\nstdout:\n{check_stdout}\nstderr:\n{check_stderr}"
  );

  let typed_ir = run_calcit(
    root.path(),
    &snapshot,
    &["analyze", "typed-ir", "--ns", "demo.main", "--strict", "--format", "json"],
  );
  let ir_stdout = String::from_utf8_lossy(&typed_ir.stdout);
  let ir_stderr = String::from_utf8_lossy(&typed_ir.stderr);
  assert!(
    typed_ir.status.success(),
    "expected analyze typed-ir --strict to pass for zero-payload enum variants in literal match:\nstdout:\n{ir_stdout}\nstderr:\n{ir_stderr}"
  );
  let ir_doc: serde_json::Value = serde_json::from_str(ir_stdout.trim()).expect("single JSON report");
  assert_eq!(ir_doc["data"]["portable_ready"], true);
  assert_eq!(ir_doc["data"]["core_lint"]["verified"], true);
  assert_eq!(ir_doc["data"]["core_lint"]["error_count"], 0);

  let run = run_calcit(root.path(), &snapshot, &[]);
  let run_stdout = String::from_utf8_lossy(&run.stdout);
  let run_stderr = String::from_utf8_lossy(&run.stderr);
  assert!(
    run.status.success(),
    "expected runtime execution to construct Status enum values:\nstdout:\n{run_stdout}\nstderr:\n{run_stderr}"
  );
}
