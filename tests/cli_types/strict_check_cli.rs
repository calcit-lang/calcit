use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use calcit::test_support::CheckOptions;

#[cfg(feature = "wasm")]
use crate::in_process::check_wasm_edn_doc;
use crate::in_process::{
  add_edn_import, add_edn_ns, assert_def_failed, assert_def_passed, check_all_defs_edn, check_all_defs_edn_doc, check_default_edn,
  check_default_edn_doc, check_edn_doc_with, check_edn_with, check_snippet, clear_edn_schema, eval_default_edn, eval_snippet,
  format_check_diagnostics, format_eval_diagnostics, mutate_snapshot_edn_file, set_edn_def, set_edn_default_entry_feature_policy,
  set_edn_default_entry_fns, set_edn_default_entry_target, set_edn_schema,
};

static TEST_DIRECTORY_COUNTER: AtomicU64 = AtomicU64::new(0);

#[test]
fn js_check_only_supports_all_defs_and_rejects_without_check_only() {
  let directory = TestDirectory::create();
  let snapshot = directory.snapshot();
  fs::copy("calcit/add.cirru", &snapshot).unwrap();

  let ok = run_calcit(
    &snapshot,
    &["js", "--check-only", "--all-defs", "--summary-only", "--format", "json"],
  );
  assert_success(&ok, "js --check-only --all-defs --summary-only --format json");
  let report: serde_json::Value = serde_json::from_slice(&ok.stdout).unwrap();
  assert_eq!(report["command"], "check-only");
  assert_eq!(report["data"]["summary"]["failed"], 0);

  let bad = run_calcit(&snapshot, &["js", "--all-defs"]);
  assert!(!bad.status.success(), "js --all-defs without --check-only must fail");
  let stderr = String::from_utf8_lossy(&bad.stderr);
  assert!(stderr.contains("--check-only"), "expected --check-only hint: {stderr}");
}

#[test]
fn unknown_symbol_diagnostics_sort_local_names() {
  let directory = TestDirectory::create();
  let snapshot = directory.snapshot();
  fs::copy("calcit/add.cirru", &snapshot).unwrap();
  edit_definition(
    &snapshot,
    "unknown-probe",
    "quote $ defn unknown-probe (cherry apple berry) (missing-name apple berry cherry)",
    false,
  );
  edit_definition(
    &snapshot,
    "retired-probe",
    "quote $ defn retired-probe (cherry apple berry) (aget apple berry cherry)",
    false,
  );
  for id in ["app.main/unknown-probe", "app.main/retired-probe"] {
    assert_success(
      &run_calcit(
        &snapshot,
        &["edit", "schema", id, "--code", "quote $ Fn Number Number Number (-> Number)"],
      ),
      "declare probe schema",
    );
  }

  let result = run_calcit(&snapshot, &["--check-only", "--all-defs", "--summary-only", "--format", "json"]);
  assert!(!result.status.success());
  let report: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
  let rows = report["data"]["definitions"].as_array().unwrap();
  for (id, code) in [
    ("app.main/unknown-probe", "E_UNKNOWN_SYMBOL"),
    ("app.main/retired-probe", "E_REMOVED_CORE_FUNCTION"),
  ] {
    let row = rows
      .iter()
      .find(|row| row["definition"] == id)
      .unwrap_or_else(|| panic!("missing {id}: {report}"));
    let diagnostic = row["diagnostics"]
      .as_array()
      .unwrap()
      .iter()
      .find(|item| item["code"] == code)
      .unwrap_or_else(|| panic!("missing {code}: {row}"));
    let message = diagnostic["message"].as_str().unwrap();
    assert!(message.contains("locals {apple berry cherry}"), "{message}");
  }
}

#[test]
fn failing_test_compilation_does_not_poison_later_tests() {
  let directory = TestDirectory::create();
  let snapshot = directory.snapshot();
  fs::copy("tests/fixtures/test-compile-rollback.cirru", &snapshot).unwrap();
  for args in [
    vec!["test", "--require-match", "--format", "json"],
    vec!["test", "--require-match", "--affected", "app.lib/z-bad", "--format", "json"],
  ] {
    let result = run_calcit(&snapshot, &args);
    assert!(!result.status.success());
    let report: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    let rows = report["tests"].as_array().unwrap();
    for id in ["app.lib/a-caller#indirect", "app.lib/z-bad#direct"] {
      assert!(rows.iter().any(|row| row["id"] == id && row["status"] == "failed"), "{report}");
    }
    if args.len() == 4 {
      assert_eq!(report["failed"], 3);
      assert_eq!(report["passed"], 2);
      assert!(
        rows
          .iter()
          .any(|row| row["id"] == "app.lib/b-mutate#runtime-failure" && row["status"] == "failed"),
        "{report}"
      );
      assert!(
        rows
          .iter()
          .any(|row| row["id"] == "app.lib/zz-read#state-preserved" && row["status"] == "passed"),
        "{report}"
      );
      assert!(
        rows
          .iter()
          .any(|row| row["id"] == "app.lib/m-good#independent" && row["status"] == "passed"),
        "{report}"
      );
    } else {
      assert_eq!(report["failed"], 2);
      assert_eq!(report["passed"], 0);
    }
  }
}

#[test]
fn equivalent_value_and_deftype_aliases_work_in_both_directions() {
  let directory = TestDirectory::create();
  let snapshot = directory.snapshot();
  fs::copy("tests/fixtures/equivalent-map-aliases.cirru", &snapshot).unwrap();
  let check_snapshot_all = |path: &Path| check_all_defs_edn(&fs::read_to_string(path).unwrap());

  let ok = check_snapshot_all(&snapshot);
  assert!(ok.is_ok(), "value alias to deftype:\n{}", format_check_diagnostics(&ok));
  mutate_snapshot_edn_file(&snapshot, |root| {
    set_edn_schema(root, "app.main", "produce", "quote $ Fn (-> app.main/New)");
    set_edn_schema(root, "app.main", "consume", "quote $ Fn app.main/Old (-> Unit)");
  });
  let ok = check_snapshot_all(&snapshot);
  assert!(ok.is_ok(), "deftype to value alias:\n{}", format_check_diagnostics(&ok));
  mutate_snapshot_edn_file(&snapshot, |root| {
    set_edn_def(root, "app.main", "New", "quote $ deftype New (Map String Number)", true);
    set_edn_schema(root, "app.main", "produce", "quote $ Fn (-> app.main/Old)");
    set_edn_schema(root, "app.main", "consume", "quote $ Fn app.main/New (-> Unit)");
  });
  let rejected = check_edn_with(
    &fs::read_to_string(&snapshot).unwrap(),
    &CheckOptions::new()
      .with_all_defs(true)
      .with_proof_audit(true)
      .with_assertion_proof(true),
  );
  let output = format_check_diagnostics(&rejected);
  assert!(!rejected.is_ok(), "an open map must not satisfy a narrow map alias:\n{output}");
  assert!(output.contains("E_CALL_ARGUMENT_UNPROVEN"), "{output}");
}

#[test]
fn nested_generic_aliases_expand_without_accepting_different_types() {
  let directory = TestDirectory::create();
  let snapshot = directory.snapshot();
  fs::copy("tests/fixtures/nested-generic-aliases.cirru", &snapshot).unwrap();
  let check_snapshot_all = |path: &Path| check_all_defs_edn(&fs::read_to_string(path).unwrap());

  let ok = check_snapshot_all(&snapshot);
  assert!(ok.is_ok(), "nested identity aliases:\n{}", format_check_diagnostics(&ok));
  mutate_snapshot_edn_file(&snapshot, |root| {
    set_edn_schema(root, "app.main", "consume", "quote $ Fn (app.main/New String) (-> Unit)");
  });
  let rejected = check_snapshot_all(&snapshot);
  assert!(!rejected.is_ok(), "a number alias must not satisfy a string alias");
  let output = format_check_diagnostics(&rejected);
  assert!(output.contains("E_FN_ARG_TYPE_MISMATCH"), "{output}");
  mutate_snapshot_edn_file(&snapshot, |root| {
    set_edn_def(root, "app.main", "Old", "quote $ deftype Old (:generics T) (Old (List T))", true);
  });
  let recursive = check_snapshot_all(&snapshot);
  let output = format_check_diagnostics(&recursive);
  assert!(!recursive.is_ok(), "expected a normal type-check failure: {output}");
  assert!(
    output.contains("E_FN_RETURN_TYPE_MISMATCH") && output.contains("app.main/produce"),
    "{output}"
  );
}

struct TestDirectory(PathBuf);

impl TestDirectory {
  fn create() -> Self {
    let nonce = SystemTime::now()
      .duration_since(UNIX_EPOCH)
      .expect("test clock should be valid")
      .as_nanos();
    let counter = TEST_DIRECTORY_COUNTER.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!("calcit-strict-check-cli-{}-{nonce}-{counter}", std::process::id()));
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
    "{context} failed\nstdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&output.stdout),
    String::from_utf8_lossy(&output.stderr)
  );
}

#[test]
fn slot_bound_to_union_accepts_callbacks_over_that_union() {
  // `:dispatch-op` is bound to the union `ViewOp`; a callback typed over the
  // same union is the slot's callback, and a slot value fits a `ViewOp`
  // parameter (#2642). A callback over one member
  // cannot take every slot value and stays rejected.
  let source = fs::read_to_string("tests/fixtures/slot-union-callback.cirru").unwrap();
  let ok = check_all_defs_edn(&source);
  assert!(
    ok.is_ok(),
    "union-typed callback for a union-bound slot:\n{}",
    format_check_diagnostics(&ok)
  );

  // A slot bound to one member passes where the union is expected.
  let member_source = source.replace("(:dispatch-op 'demo.main/ViewOp)", "(:dispatch-op 'demo.main/AppOp)");
  let member_ok = check_all_defs_edn(&member_source);
  assert!(
    member_ok.is_ok(),
    "member-bound slot value passed to a union parameter:\n{}",
    format_check_diagnostics(&member_ok)
  );

  let mut narrowed_doc = cirru_edn::parse(&source).unwrap();
  set_edn_schema(&mut narrowed_doc, "demo.main", "on-op!", "quote $ Fn demo.main/AppOp (-> Unit)");
  let rejected = check_all_defs_edn_doc(&narrowed_doc);
  let output = format_check_diagnostics(&rejected);
  assert!(!rejected.is_ok(), "a member-only callback cannot take every slot value:\n{output}");
  assert!(output.contains("E_FN_ARG_TYPE_MISMATCH"), "{output}");
}

#[test]
fn enum_slot_accepts_nominal_enum_but_rejects_other_values() {
  let source = fs::read_to_string("tests/fixtures/enum-slot-nominal-argument.cirru").unwrap();
  let ok = check_all_defs_edn(&source);
  assert!(
    ok.is_ok(),
    "nominal enum passed to a callback with an AnyEnum-bound slot:\n{}",
    format_check_diagnostics(&ok)
  );

  let mut doc = cirru_edn::parse(&source).unwrap();
  set_edn_def(
    &mut doc,
    "demo.main",
    "invoke",
    "quote $ defn invoke (f) (fn-type $ Fn (Fn *dispatch-op (-> Unit)) (-> Unit)) (f 42)",
    true,
  );
  let rejected = check_all_defs_edn_doc(&doc);
  let output = format_check_diagnostics(&rejected);
  assert!(!rejected.is_ok(), "a number must not satisfy an enum slot:\n{output}");
  assert!(output.contains("E_FN_ARG_TYPE_MISMATCH"), "{output}");
}

#[test]
fn deftype_enum_slot_preserves_open_enum_calls() {
  let source = fs::read_to_string("tests/fixtures/enum-slot-nominal-argument.cirru").unwrap();
  let mut doc = cirru_edn::parse(&source).unwrap();
  set_edn_def(&mut doc, "demo.main", "consume", "quote $ defn consume (op) &unit", false);
  set_edn_schema(&mut doc, "demo.main", "consume", "quote $ Fn demo.main/ViewDispatch (-> Unit)");
  let legacy = check_all_defs_edn_doc(&doc);
  let legacy_text = format_check_diagnostics(&legacy);
  assert!(
    !legacy.is_ok(),
    "the value alias must be rejected with E_UNKNOWN_TYPE_NAME:\n{legacy_text}"
  );
  assert!(legacy_text.contains("E_UNKNOWN_TYPE_NAME"), "{legacy_text}");
  assert!(legacy_text.contains("deftype ViewDispatch $ AnyStruct"), "{legacy_text}");

  set_edn_def(
    &mut doc,
    "demo.main",
    "main!",
    "quote $ defn main! () (consume $ RemoteOp :send |hi)",
    true,
  );
  let rejected = check_default_edn_doc(&doc);
  let text = format_check_diagnostics(&rejected);
  assert!(!rejected.is_ok(), "entry check must also reject value-style alias:\n{text}");
  assert!(text.contains("E_UNKNOWN_TYPE_NAME"), "{text}");
  assert!(text.contains("deftype ViewDispatch $ AnyStruct"), "{text}");

  set_edn_def(
    &mut doc,
    "demo.main",
    "ViewDispatch",
    "quote $ deftype ViewDispatch AnyStruct",
    true,
  );
  clear_edn_schema(&mut doc, "demo.main", "ViewDispatch");
  set_edn_def(
    &mut doc,
    "demo.main",
    "anonymous",
    "quote $ defn anonymous (f) (fn-type $ Fn (Fn *dispatch-op (-> Unit)) (-> Unit)) (f $ RemoteOp :send |sample)",
    false,
  );
  let ok = check_all_defs_edn_doc(&doc);
  assert!(
    ok.is_ok(),
    "a deftype AnyStruct slot accepts nominal struct callback arguments:\n{}",
    format_check_diagnostics(&ok)
  );

  set_edn_def(
    &mut doc,
    "demo.main",
    "anonymous",
    "quote $ defn anonymous (f) (fn-type $ Fn (Fn *dispatch-op (-> Unit)) (-> Unit)) (f 42)",
    true,
  );
  let rejected = check_all_defs_edn_doc(&doc);
  let output = format_check_diagnostics(&rejected);
  assert!(!rejected.is_ok(), "a deftype enum slot must reject numbers:\n{output}");
  assert!(output.contains("E_FN_ARG_TYPE_MISMATCH"), "{output}");
}

#[test]
fn deftype_struct_slot_preserves_family_and_nominal_boundaries() {
  let source = fs::read_to_string("tests/fixtures/enum-slot-nominal-argument.cirru").unwrap();
  let mut doc = cirru_edn::parse(&source).unwrap();
  set_edn_def(
    &mut doc,
    "demo.main",
    "ViewDispatch",
    "quote $ deftype ViewDispatch AnyStruct",
    true,
  );
  clear_edn_schema(&mut doc, "demo.main", "ViewDispatch");
  set_edn_def(&mut doc, "demo.main", "RemoteOp", "quote $ defstruct RemoteOp (:send String)", true);
  set_edn_schema(&mut doc, "demo.main", "RemoteOp", "quote StructDef");

  let ok = check_all_defs_edn_doc(&doc);
  assert!(
    ok.is_ok(),
    "a deftype AnyStruct slot accepts a named struct:\n{}",
    format_check_diagnostics(&ok)
  );

  set_edn_def(
    &mut doc,
    "demo.main",
    "invoke",
    "quote $ defn invoke (f) (fn-type $ Fn (Fn *dispatch-op (-> Unit)) (-> Unit)) (f 42)",
    true,
  );
  let rejected = check_all_defs_edn_doc(&doc);
  let output = format_check_diagnostics(&rejected);
  assert!(!rejected.is_ok(), "AnyStruct must reject Number:\n{output}");
  assert!(output.contains("E_FN_ARG_TYPE_MISMATCH"), "{output}");

  set_edn_def(
    &mut doc,
    "demo.main",
    "invoke",
    "quote $ defn invoke (f) (fn-type $ Fn (Fn *dispatch-op (-> Unit)) (-> Unit)) (f $ RemoteOp :send |hello)",
    true,
  );
  set_edn_def(
    &mut doc,
    "demo.main",
    "ViewDispatch",
    "quote $ defstruct ViewDispatch (:send String)",
    true,
  );
  let rejected = check_all_defs_edn_doc(&doc);
  let output = format_check_diagnostics(&rejected);
  assert!(
    !rejected.is_ok(),
    "a nominal slot must reject a different struct with the same fields:\n{output}"
  );
  assert!(output.contains("E_FN_ARG_TYPE_MISMATCH"), "{output}");
}

#[test]
fn enum_payload_lambdas_take_the_declared_payload_type() {
  // A lambda passed as a variant payload gets the declared `Fn Task (-> String)`
  // like a Struct field does, so a misspelled field on `t` is caught (#2644).
  let source = fs::read_to_string("tests/fixtures/enum-payload-lambda.cirru").unwrap();
  let outcome = check_all_defs_edn(&source);
  assert!(!outcome.is_ok(), "misspelled payload fields are reported");
  let output = format_check_diagnostics(&outcome);
  // A generic payload keeps its concrete `Task` input; only `T` stays open.
  for def in ["anonymous-ctor", "named-ctor", "generic-ctor"] {
    let found = outcome.warnings.iter().any(|w| {
      w.location().ns.as_ref() == "demo.main"
        && w.location().def.as_ref() == def
        && w.code() == Some("E_STRUCT_CONTRACT")
        && w.to_string().contains("`:titel`")
    });
    assert!(found, "demo.main/{def} reports the unknown field of `Task`:\n{output}");
  }
}

#[test]
fn option_fn_field_lambdas_take_the_payload_type() {
  // An `Option (Fn Click (-> Unit))` field takes an unhinted lambda through a
  // map literal, a direct constructor and `Some $ fn` alike, and the lambda
  // sees `Click` as its input type (D4).
  let source = fs::read_to_string("tests/fixtures/option-fn-field-lambda.cirru").unwrap();
  let ok = check_all_defs_edn(&source);
  assert!(
    ok.is_ok(),
    "unhinted lambdas in an Option (Fn …) field:\n{}",
    format_check_diagnostics(&ok)
  );

  let rejected = check_all_defs_edn(&source.replace("(:x e)", "(:xx e)"));
  assert!(!rejected.is_ok(), "misspelled fields on the callback input are reported");
  let output = format_check_diagnostics(&rejected);
  for def in ["map-literal", "map-literal-some", "direct-ctor", "direct-ctor-some"] {
    let found = rejected.warnings.iter().any(|w| {
      w.location().ns.as_ref() == "demo.main"
        && w.location().def.as_ref() == def
        && w.code() == Some("E_STRUCT_CONTRACT")
        && w.to_string().contains("`:xx`")
    });
    assert!(found, "demo.main/{def} reports the unknown field of `Click`:\n{output}");
  }

  let wrong_result = check_all_defs_edn(&source.replace("fn (e) (println |ctor (:x e))", "fn (e) (:x e)"));
  assert!(!wrong_result.is_ok(), "a callback returning Number for a Unit result is reported");
}

#[test]
fn explicit_dynamic_alias_does_not_recover_asserted_trait_capabilities() {
  let source = fs::read_to_string("tests/fixtures/enum-slot-alias.cirru").unwrap();
  let mut doc = cirru_edn::parse(&source).unwrap();
  set_edn_def(&mut doc, "app.main", "RawOpen", "quote $ def RawOpen ([] 1)", false);
  set_edn_schema(&mut doc, "app.main", "RawOpen", "quote Dynamic");
  set_edn_def(
    &mut doc,
    "app.main",
    "OpenCountable",
    "quote $ def OpenCountable $ let ((raw RawOpen)) (assert-traits raw calcit.core/Countable) raw",
    false,
  );
  set_edn_schema(&mut doc, "app.main", "OpenCountable", "quote Dynamic");
  set_edn_def(
    &mut doc,
    "app.main",
    "AliasCountable",
    "quote $ def AliasCountable OpenCountable",
    false,
  );
  clear_edn_schema(&mut doc, "app.main", "AliasCountable");
  set_edn_def(
    &mut doc,
    "app.main",
    "consume-countable",
    "quote $ defn consume-countable (x) &unit",
    false,
  );
  set_edn_schema(
    &mut doc,
    "app.main",
    "consume-countable",
    "quote $ Fn T (-> Unit) (:generics T) (:where $ T calcit.core/Countable)",
  );
  set_edn_def(
    &mut doc,
    "app.main",
    "main!",
    "quote $ defn main! () (consume-countable AliasCountable) &unit",
    true,
  );

  let rejected = check_edn_doc_with(&doc, &CheckOptions::new().with_proof_audit(true));
  let output = format_check_diagnostics(&rejected);
  assert!(!rejected.is_ok(), "explicit Dynamic must not recover a Trait capability:\n{output}");
  assert!(output.contains("_GENERIC_WHERE_BOUND_MISMATCH"), "{output}");

  clear_edn_schema(&mut doc, "app.main", "OpenCountable");
  let ok = check_edn_doc_with(&doc, &CheckOptions::new().with_proof_audit(true));
  assert!(
    ok.is_ok(),
    "a missing schema can retain independently checked trait evidence:\n{}",
    format_check_diagnostics(&ok)
  );
}

#[test]
fn enum_schema_and_inferred_aliases_prove_entry_slots_without_accepting_open_inputs() {
  let directory = TestDirectory::create();
  let snapshot = directory.snapshot();
  fs::copy("tests/fixtures/enum-slot-alias.cirru", &snapshot).unwrap();
  let operations = vec![
    serde_json::json!([
      "edit",
      "def",
      "app.main/Wrong",
      "--input-format",
      "cirru",
      "--code",
      "quote $ def Wrong |text"
    ]),
    serde_json::json!([
      "edit",
      "schema",
      "app.main/Wrong",
      "--input-format",
      "cirru",
      "--code",
      "quote String"
    ]),
  ];
  let operations = serde_json::to_string(&operations).unwrap();
  let preview = run_calcit(
    &snapshot,
    &["edit", "transaction", "--code", &operations, "--dry-run", "--format", "json"],
  );
  assert_success(&preview, "preview entry slot callback fixture");
  let preview: serde_json::Value = serde_json::from_slice(&preview.stdout).unwrap();
  assert_success(
    &run_calcit(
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
    ),
    "apply guarded slot fixture",
  );
  for entry in ["default", "inferred"] {
    for args in [vec!["--check-only", "--all-defs"], vec!["--check-only"], vec![]] {
      let mut selected = vec!["--entry", entry];
      selected.extend(args);
      assert_success(
        &run_calcit(&snapshot, &selected),
        "declared/inferred Enum aliases work in both callback directions",
      );
    }
  }
  // A runtime effect in the representative is not evaluated by type checking.
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "def",
        "app.main/Effectful",
        "--input-format",
        "cirru",
        "--code",
        "quote $ def Effectful $ do (println |SLOT_INITIALIZER_EXECUTED) (Op :kind :sample)",
      ],
    ),
    "add effectful representative",
  );
  assert_success(
    &run_calcit(&snapshot, &["config", "set-type-slot", "dispatch-op", "app.main/Effectful"]),
    "bind effectful representative",
  );
  for args in [vec!["--check-only"], vec!["--check-only", "--all-defs"], vec![]] {
    let output = run_calcit(&snapshot, &args);
    assert_success(&output, "representative inference must not execute the initializer");
    assert!(!String::from_utf8_lossy(&output.stdout).contains("SLOT_INITIALIZER_EXECUTED"));
  }
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "def",
        "app.main/UnannotatedWrong",
        "--input-format",
        "cirru",
        "--code",
        "quote $ def UnannotatedWrong |text",
      ],
    ),
    "add inferred wrong kind",
  );
  for (kind, code) in [
    ("def", "quote $ def ExplicitDynamic $ Op :kind :sample"),
    ("schema", "quote Dynamic"),
  ] {
    assert_success(
      &run_calcit(
        &snapshot,
        &["edit", kind, "app.main/ExplicitDynamic", "--input-format", "cirru", "--code", code],
      ),
      "explicit Dynamic representative",
    );
  }
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "def",
        "app.main/ThroughDynamic",
        "--input-format",
        "cirru",
        "--code",
        "quote $ def ThroughDynamic ExplicitDynamic",
      ],
    ),
    "alias of explicitly Dynamic value",
  );
  for binding in [
    "app.main/Wrong",
    "app.main/UnannotatedWrong",
    "app.main/ExplicitDynamic",
    "app.main/ThroughDynamic",
    ":dynamic",
  ] {
    assert_success(
      &run_calcit(&snapshot, &["config", "set-type-slot", "dispatch-op", binding]),
      "select negative slot binding",
    );
    let result = run_calcit(&snapshot, &["--check-only", "--all-defs", "--format", "json"]);
    assert!(
      !result.status.success(),
      "{binding} must not prove Enum: {}",
      String::from_utf8_lossy(&result.stdout)
    );
    let report: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert!(
      report["data"]["definitions"]
        .as_array()
        .unwrap()
        .iter()
        .any(
          |item| item["diagnostics"].as_array().unwrap().iter().any(|diagnostic| diagnostic["code"]
            .as_str()
            .is_some_and(|code| code.contains("TYPE_MISMATCH") || code.starts_with("E_CALL_ARGUMENT_")))
        ),
      "{report}"
    );
  }
  assert_success(
    &run_calcit(&snapshot, &["config", "rm-type-slot", "dispatch-op"]),
    "remove slot binding",
  );
  let result = run_calcit(&snapshot, &["--check-only", "--all-defs", "--format", "json"]);
  assert!(!result.status.success());
  assert!(String::from_utf8_lossy(&result.stdout).contains("E_UNBOUND_TYPE_SLOT"));
  for (name, code) in [
    ("app.main/CycleA", "quote $ def CycleA CycleB"),
    ("app.main/CycleB", "quote $ def CycleB CycleA"),
  ] {
    assert_success(
      &run_calcit(&snapshot, &["edit", "def", name, "--input-format", "cirru", "--code", code]),
      "add cyclic representative",
    );
  }
  assert_success(
    &run_calcit(&snapshot, &["config", "set-type-slot", "dispatch-op", "app.main/CycleA"]),
    "bind cyclic representative",
  );
  let result = run_calcit(&snapshot, &["--check-only"]);
  assert_eq!(
    result.status.code(),
    Some(1),
    "cycles must fail normally, not overflow or terminate by signal"
  );
  assert!(String::from_utf8_lossy(&result.stderr).contains("TYPE_MISMATCH"));
}

#[test]
fn entry_slot_preparation_respects_scope_dependencies_and_snapshot_reuse() {
  let directory = TestDirectory::create();
  let snapshot = directory.snapshot();
  fs::copy("tests/fixtures/enum-slot-alias.cirru", &snapshot).unwrap();
  let edit = |target: &str, code: &str| {
    assert_success(
      &run_calcit(
        &snapshot,
        &["edit", "def", target, "--overwrite", "--input-format", "cirru", "--code", code],
      ),
      target,
    );
  };
  // Verify dependent representatives and JS inventory compilation through the
  // same public entry points.
  fs::copy("tests/fixtures/enum-slot-alias.cirru", &snapshot).unwrap();
  edit(
    "app.main/ARepresentative",
    "quote $ def ARepresentative $ do (accept callback) (Op :kind :sample)",
  );
  edit(
    "app.main/ZRepresentative",
    "quote $ def ZRepresentative $ do (deftype-slot :inventory-once) (Op :kind :sample)",
  );
  for (slot, binding) in [
    ("a-dependent", "app.main/ARepresentative"),
    ("dispatch-op", "app.main/ZRepresentative"),
  ] {
    assert_success(
      &run_calcit(&snapshot, &["config", "set-type-slot", slot, binding]),
      "bind representative dependency",
    );
  }
  edit("app.main/SlotAlias", "quote $ deftype SlotAlias $ Fn *a-dependent (-> Unit)");
  edit(
    "app.main/require-dependent",
    "quote $ defn require-dependent (callback) $ callback (Op :kind :sample)",
  );
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "schema",
        "app.main/require-dependent",
        "--input-format",
        "cirru",
        "--code",
        "quote $ Fn SlotAlias (-> Unit)",
      ],
    ),
    "dependent slot schema",
  );
  edit("app.main/main!", "quote $ defn main! () $ require-dependent callback");
  for args in [vec!["--check-only"], vec!["--check-only", "--all-defs"], vec![]] {
    assert_success(
      &run_calcit(&snapshot, &args),
      "representative dependency compiles before callback validation",
    );
  }
  let output = Command::new(env!("CARGO_BIN_EXE_calcit"))
    .args(["--tips-level", "none", "--emit-path"])
    .arg(directory.0.join("js-out"))
    .arg(&snapshot)
    .arg("js")
    .output()
    .unwrap();
  assert_success(&output, "snapshot reuses representative without redeclaring its slot");
}

#[test]
fn malformed_struct_match_reports_the_pattern_without_log_capability_noise() {
  for (arm, expected) in [
    (
      "(Tiny item) item",
      "struct-match expected (StructDef binding & body) or (_ binding & body)",
    ),
    ("(Tiny item) item &unit", "struct-match expected struct or symbol as pattern"),
    (
      "Tiny item",
      "struct-match expected (StructDef binding & body) or (_ binding & body)",
    ),
    ("_ other", "struct-match expected (StructDef binding & body) or (_ binding & body)"),
    ("()", "struct-match expected (StructDef binding & body) or (_ binding & body)"),
  ] {
    let snippet = format!("let\n    Tiny $ defstruct Tiny $ :value Number\n  struct-match (Tiny :value 1)\n    {arm}");
    let outcome = check_snippet(&snippet);
    assert!(!outcome.is_ok(), "malformed struct-match arms must fail preprocessing");
    let diagnostic = format_check_diagnostics(&outcome);
    assert!(diagnostic.contains(expected), "arm={arm}: {diagnostic}");
    let has_caller = diagnostic.contains("app.main/main!")
      || outcome.error.as_ref().is_some_and(|err| {
        err
          .stack
          .0
          .iter()
          .any(|frame| frame.ns.as_ref() == "app.main" && frame.def.as_ref() == "main!")
      });
    assert!(has_caller, "the caller must remain in the source trace: {diagnostic}");
    assert!(!diagnostic.contains("E_MACRO_CAPABILITY"), "{diagnostic}");
    assert!(!diagnostic.contains("capability :log"), "{diagnostic}");
  }
}

#[test]
fn public_check_retains_cached_callee_warnings_on_their_source_definition() {
  for (caller, bad, passed) in [("a-caller", "z-bad", 2), ("z-caller", "a-bad", 3)] {
    let directory = TestDirectory::create();
    let snapshot = directory.snapshot();
    fs::copy("tests/fixtures/def-value-schema.cirru", &snapshot).expect("copy public-check fixture");
    let bad_id = format!("app.check-probe/{bad}");
    let mut operations = vec![
      serde_json::json!(["config", "set", "target", "native"]),
      serde_json::json!(["edit", "add-ns", "app.check-probe"]),
      serde_json::json!(["edit", "add-ns", "app.other-probe"]),
    ];
    let number_fn = "quote $ Fn (-> Number)";
    for (id, code, schema) in [
      (
        format!("app.check-probe/{caller}"),
        format!("quote $ defn {caller} () ({bad} |x)"),
        number_fn,
      ),
      (
        bad_id.clone(),
        format!("quote $ defn {bad} (x) (inc x)"),
        "quote $ Fn String (-> Number)",
      ),
      ("app.check-probe/good".to_owned(), "quote $ defn good () 1".to_owned(), number_fn),
      (format!("app.other-probe/{bad}"), format!("quote $ defn {bad} () 1"), number_fn),
    ] {
      operations.push(serde_json::json!(["edit", "def", id, "--input-format", "cirru", "--code", code]));
      operations.push(serde_json::json!([
        "edit",
        "schema",
        id,
        "--input-format",
        "cirru",
        "--code",
        schema
      ]));
    }
    let operations = serde_json::to_string(&operations).unwrap();
    let preview = run_calcit(
      &snapshot,
      &["edit", "transaction", "--code", &operations, "--dry-run", "--format", "json"],
    );
    assert_success(&preview, "preview diagnostic ownership fixture");
    let preview: serde_json::Value = serde_json::from_slice(&preview.stdout).unwrap();
    assert_success(
      &run_calcit(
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
      ),
      "apply guarded diagnostic ownership fixture",
    );
    let original = fs::read(&snapshot).unwrap();

    let output = run_calcit(
      &snapshot,
      &[
        "--check-only",
        "--ns",
        "app.check-probe",
        "--ns",
        "app.other-probe",
        "--format",
        "json",
      ],
    );
    assert!(!output.status.success(), "the known String-to-Number mismatch must fail checking");
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["data"]["summary"]["complete"], true, "{report}");
    assert_eq!(report["data"]["summary"]["passed"], false, "{report}");
    let definitions = report["data"]["definitions"].as_array().unwrap();
    let bad_result = definitions.iter().find(|row| row["id"] == bad_id).unwrap();
    assert_eq!(bad_result["status"], "warning", "{report}");
    let same_name = format!("app.other-probe/{bad}");
    assert_eq!(definitions.iter().find(|row| row["id"] == same_name).unwrap()["status"], "passed");
    assert_eq!(
      definitions.iter().find(|row| row["definition"] == "good").unwrap()["status"],
      "passed"
    );
    assert_eq!(report["data"]["summary"]["definitions_passed"], passed, "{report}");
    assert_eq!(report["data"]["summary"]["definitions_checked"], 4, "{report}");
    let diagnostics = report["diagnostics"].as_array().unwrap();
    assert_eq!(diagnostics.len(), 1, "{report}");
    assert_eq!(diagnostics[0]["code"], "E_FN_ARG_TYPE_MISMATCH");
    assert_eq!(diagnostics[0]["expected"], ":number");
    assert_eq!(diagnostics[0]["actual"], ":string");
    assert_eq!(
      diagnostics[0]["location"],
      serde_json::json!({"ns":"app.check-probe", "def":bad, "coord":[3,1]})
    );

    let independent = run_calcit(
      &snapshot,
      &[
        "--check-only",
        "--keep-going",
        "--init-fn",
        &bad_id,
        "--reload-fn",
        &bad_id,
        "--format",
        "json",
      ],
    );
    assert!(!independent.status.success());
    let independent: serde_json::Value = serde_json::from_slice(&independent.stdout).unwrap();
    assert_eq!(independent["data"]["summary"]["failed"], 1);
    assert_eq!(independent["data"]["summary"]["passed"], 0);
    assert_eq!(fs::read(&snapshot).unwrap(), original, "checking must not write the snapshot");
  }
}

#[test]
fn method_on_impl_traits_alias_reports_the_failed_trait_load() {
  // #1712: a trait that fails to load leaves the `impl-traits` alias without impls;
  // the method call must surface that failure instead of `unknown method`.
  // #2128: the invalid signature is now reported at its declaration during preprocessing.
  let source = fs::read_to_string("tests/fixtures/enum-impl-load-error.cirru").unwrap();
  let outcome = check_default_edn(&source);
  assert!(!outcome.is_ok(), "a trait that fails to load must fail checking");
  let stderr = format_check_diagnostics(&outcome);
  assert!(stderr.contains("app.core/HookAtomOps"), "stderr: {stderr}");
  assert!(
    stderr.contains("does not allow Dynamic inside method signatures"),
    "stderr: {stderr}"
  );
  assert!(!stderr.contains("unknown method `.deref`"), "stderr: {stderr}");
}

#[test]
fn immutable_value_schemas_reject_contradictions_before_codegen() {
  // Validate the unmodified fixture once before testing contradictory schemas.
  let base_source = fs::read_to_string("tests/fixtures/def-value-schema.cirru").expect("read value contract fixture");
  let base_ok = check_default_edn(&base_source);
  assert!(base_ok.is_ok(), "valid value schemas:\n{}", format_check_diagnostics(&base_ok));
  let base_dir = TestDirectory::create();
  let base_snapshot = base_dir.snapshot();
  fs::write(&base_snapshot, &base_source).expect("write value contract fixture");
  assert_success(
    &run_calcit(&base_snapshot, &["test", "--tag", "def-value-contract", "--require-match"]),
    "Calcit attached value semantics",
  );

  for (target, schema) in [
    ("app.values/initial-state", "quote $ Map Tag String"),
    ("app.main/initial-state", "quote $ Map Tag String"),
    ("app.main/state-alias", "quote $ Map Tag String"),
    ("app.reader/state-alias", "quote $ Map Tag String"),
    ("app.main/members", "quote $ Map String String"),
    ("app.main/answer", "quote String"),
    ("app.main/label", "quote Number"),
  ] {
    let directory = TestDirectory::create();
    let snapshot = directory.snapshot();
    fs::write(&snapshot, &base_source).expect("write value contract fixture");
    let (ns, name) = target.split_once('/').unwrap();
    mutate_snapshot_edn_file(&snapshot, |root| {
      set_edn_schema(root, ns, name, schema);
    });
    let mutated_source = fs::read_to_string(&snapshot).unwrap();
    let check = check_default_edn(&mutated_source);
    assert!(!check.is_ok(), "contradictory {target} schema was accepted");
    let report = format_check_diagnostics(&check);
    assert!(report.contains("E_SCHEMA_DEF_MISMATCH"), "{report}");
    assert!(report.contains(&format!("{target} @2")), "{report}");

    let original = fs::read(&snapshot).unwrap();
    let output_directory = directory.0.join("rejected-js");
    for args in [
      vec!["--check-only", "--keep-going", "--format", "edn"],
      vec!["--emit-path", output_directory.to_str().unwrap(), "js"],
    ] {
      let output = run_calcit(&snapshot, &args);
      assert!(!output.status.success(), "contradictory {target} schema was accepted");
      let report = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
      );
      assert!(report.contains("E_SCHEMA_DEF_MISMATCH"), "{report}");
      assert!(report.contains(target), "{report}");
      if !args.contains(&"--format") {
        assert!(report.contains(&format!("at {target} @2")), "{report}");
      }
      assert_eq!(fs::read(&snapshot).unwrap(), original);
    }
    assert!(!output_directory.join("app.main.mjs").exists());
  }
}

#[test]
fn mixed_collection_value_schemas_reject_known_members_and_preserve_open_policy() {
  // Invalid initializers cannot execute attached tests; valid mixed values
  // replay as collection-value-contract on native/JS in the shared runner.
  let base_content = fs::read_to_string("tests/fixtures/def-value-schema.cirru").unwrap();
  let mut base_doc = cirru_edn::parse(&base_content).unwrap();
  set_edn_default_entry_target(&mut base_doc, "native");
  set_edn_def(
    &mut base_doc,
    "app.collection-value",
    "ref-value",
    "quote $ def ref-value $ ref $ [] 12 :block |sans",
    true,
  );
  set_edn_schema(
    &mut base_doc,
    "app.collection-value",
    "ref-value",
    "quote (Ref (List app.collection-value/Scalar))",
  );
  set_edn_def(
    &mut base_doc,
    "app.collection-value",
    "open-value",
    "quote $ def open-value 12",
    true,
  );
  set_edn_schema(&mut base_doc, "app.collection-value", "open-value", "quote Dynamic");
  set_edn_def(
    &mut base_doc,
    "app.collection-value",
    "base-style",
    "quote $ def base-style $ {} (:display :block)",
    true,
  );
  set_edn_schema(
    &mut base_doc,
    "app.collection-value",
    "base-style",
    "quote $ Map Tag app.collection-value/Scalar",
  );

  for (name, source, accepted) in [
    ("style", "quote $ def style $ {} (:width open-value) (:display :block)", true),
    ("style", "quote $ def style $ {} (:width open-value) (:display false)", false),
    ("style", "quote $ def style $ {} (:width false) (:display :block)", false),
    ("style", "quote $ def style $ {} (12 |bad-key) (:display :block)", false),
    ("values", "quote $ def values $ [] 12 false :block", false),
    ("members", "quote $ def members $ #{} 12 false :block", false),
    ("nested", "quote $ def nested $ {} (:items $ [] 12 false :block)", false),
    ("sequence-value", "quote $ def sequence-value $ [] 12 |ready :block", true),
    ("sequence-value", "quote $ def sequence-value $ [] open-value :block", true),
    ("sequence-value", "quote $ def sequence-value $ [] open-value false", false),
    ("sequence-value", "quote $ def sequence-value $ [] 12 false :block", false),
    ("pair-value", "quote $ def pair-value $ [] 12 false", false),
    ("pair-value", "quote $ def pair-value $ [] 12 |ready |extra", false),
    ("ref-value", "quote $ def ref-value $ ref $ [] 12 :block |sans", true),
    ("ref-value", "quote $ def ref-value $ ref $ [] 12 false :block", false),
    // A merged literal is checked against the receiver's contract too (#2589).
    (
      "style",
      "quote $ def style $ .merge base-style $ {} (:width 12) (:display :inline)",
      true,
    ),
    (
      "style",
      "quote $ def style $ .merge base-style $ {} (:width open-value) (:display :inline)",
      true,
    ),
    (
      "style",
      "quote $ def style $ .merge base-style $ {} (:display :inline) (:height true)",
      false,
    ),
    (
      "style",
      "quote $ def style $ merge base-style $ {} (:width open-value) (:height true)",
      false,
    ),
    (
      "app.collection-shadow/nested-values",
      "quote $ def nested-values $ [] 12 :block |sans",
      true,
    ),
    (
      "app.collection-shadow/nested-values",
      "quote $ def nested-values $ [] false 'bad",
      false,
    ),
  ] {
    let target = if name.contains('/') {
      name.to_owned()
    } else {
      format!("app.collection-value/{name}")
    };
    let (namespace, def_name) = target.rsplit_once('/').unwrap();
    let probe = format!("{namespace}/probe!");

    let mut doc = base_doc.clone();
    set_edn_def(&mut doc, namespace, def_name, source, true);
    set_edn_def(
      &mut doc,
      namespace,
      "probe!",
      &format!("quote $ defn probe! () (identity {target}) &unit"),
      true,
    );
    set_edn_schema(&mut doc, namespace, "probe!", "quote $ Fn (-> Unit)");
    set_edn_default_entry_fns(&mut doc, &probe, &probe);

    let outcome = check_default_edn_doc(&doc);
    let report = format_check_diagnostics(&outcome);
    assert_eq!(outcome.is_ok(), accepted, "--check-only {target}: {source}\n{report}");
    if !accepted {
      let expected_text = if source.contains("merge") {
        "arg 2 expects type `map<tag, type app.collection-value/Scalar>`"
      } else {
        "E_SCHEMA_DEF_MISMATCH"
      };
      assert!(report.contains(expected_text) && report.contains(&target), "{report}");
    }

    // Also verify JS codegen accepts/rejects consistently on representative valid + invalid cases.
    if matches!(
      (name, accepted),
      ("style", true) | ("style", false) | ("values", false) | ("app.collection-shadow/nested-values", false)
    ) {
      let directory = TestDirectory::create();
      let snapshot = directory.snapshot();
      let formatted = cirru_edn::format(&doc, true).unwrap();
      fs::write(&snapshot, &formatted).unwrap();
      let original = fs::read(&snapshot).unwrap();
      let output_directory = directory.0.join("checked-js");
      let output = run_calcit(
        &snapshot,
        &[
          "--init-fn",
          &probe,
          "--reload-fn",
          &probe,
          "--emit-path",
          output_directory.to_str().unwrap(),
          "js",
        ],
      );
      assert_eq!(
        output.status.success(),
        accepted,
        "js {target}: {source}\n{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
      );
      if !accepted {
        let report = format!(
          "{}{}",
          String::from_utf8_lossy(&output.stdout),
          String::from_utf8_lossy(&output.stderr)
        );
        let expected_text = if source.contains("merge") {
          "arg 2 expects type `map<tag, type app.collection-value/Scalar>`"
        } else {
          "E_SCHEMA_DEF_MISMATCH"
        };
        assert!(report.contains(expected_text) && report.contains(&target), "{report}");
        assert!(!output_directory.join(format!("{namespace}.mjs")).exists());
      }
      assert_eq!(fs::read(&snapshot).unwrap(), original);
    }
  }
}

#[test]
fn immutable_value_schema_check_does_not_execute_the_initializer() {
  let directory = TestDirectory::create();
  let snapshot = directory.snapshot();
  fs::copy("tests/fixtures/def-value-schema.cirru", &snapshot).expect("copy effect contract fixture");
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "def",
        "app.main/answer",
        "--overwrite",
        "--input-format",
        "cirru",
        "--code",
        "quote $ def answer $ do (println |initializer-effect-marker) 42",
      ],
    ),
    "add an effectful but correctly typed initializer",
  );
  let output_directory = directory.0.join("generated-js");
  for args in [
    vec!["--check-only"],
    vec!["--check-only", "--keep-going", "--format", "edn"],
    vec!["--emit-path", output_directory.to_str().unwrap(), "js"],
  ] {
    let output = run_calcit(&snapshot, &args);
    assert_success(&output, "check effectful initializer without evaluating it");
    assert!(!String::from_utf8_lossy(&output.stdout).contains("initializer-effect-marker"));
    assert!(!String::from_utf8_lossy(&output.stderr).contains("initializer-effect-marker"));
  }
  let runtime = run_calcit(&snapshot, &[]);
  assert_success(&runtime, "execute the unchanged value contract");
  assert_eq!(
    String::from_utf8_lossy(&runtime.stdout)
      .matches("initializer-effect-marker")
      .count(),
    1
  );
}

#[test]
fn large_case_under_a_dependency_chain_checks_without_aborting() {
  let directory = TestDirectory::create();
  let snapshot = directory.snapshot();
  fs::copy("tests/fixtures/large-case-check.cirru", &snapshot).expect("large case fixture should copy");
  assert_success(&run_calcit(&snapshot, &["--check-only"]), "ordinary large case check");
  assert_success(
    &run_calcit(&snapshot, &["--check-only", "--keep-going", "--format", "edn"]),
    "definition graph must check the same large case",
  );
  assert_success(
    &run_calcit(&snapshot, &["test", "app.main/lookup", "--require-match"]),
    "Calcit tests retain first, middle, last and default branch results",
  );

  let patterns = (0..160)
    .map(|index| {
      if index == 159 {
        format!("(|p{index} (inc |not-a-number))")
      } else {
        format!("(|p{index} {index})")
      }
    })
    .collect::<Vec<_>>()
    .join(" ");
  edit_definition(
    &snapshot,
    "lookup",
    &format!("quote $ defn lookup (name) $ match name {patterns} (_ -1)"),
    true,
  );
  let invalid = run_calcit(&snapshot, &["--check-only"]);
  assert!(!invalid.status.success(), "an invalid late branch must still fail type checking");
  assert!(
    invalid.status.code().is_some(),
    "late-branch diagnostics must not abort the process"
  );
  let stderr = String::from_utf8_lossy(&invalid.stderr);
  assert!(!stderr.contains("stack overflow"), "{stderr}");
  assert!(stderr.contains("number") && stderr.contains("string"), "{stderr}");
}

#[test]
fn trait_bearing_enum_cycle_preserves_nominal_evidence_in_graph_checks() {
  let directory = TestDirectory::create();
  let snapshot = directory.snapshot();
  fs::copy("tests/fixtures/enum-impl-cycle.cirru", &snapshot).expect("enum cycle fixture should copy");
  assert_success(&run_calcit(&snapshot, &["--check-only"]), "ordinary enum cycle check");
  assert_success(
    &run_calcit(&snapshot, &["--check-only", "--keep-going", "--format", "edn"]),
    "definition graph must preserve the same nominal constructor evidence",
  );
  assert_success(&run_calcit(&snapshot, &["test", "--require-match"]), "attached nominal method test");
  let original = fs::read(&snapshot).unwrap();
  let workflow = run_calcit(&snapshot, &["fix", "--workflow", "strict", "--verify", "--format", "json"]);
  // Both graph validation and independent return proof must succeed, including
  // assert='s lexical raise branch and the recursive equality dependency.
  assert_success(
    &workflow,
    "strict verification must preserve nominal cycle and independent exit evidence",
  );
  let report: serde_json::Value = serde_json::from_slice(&workflow.stdout).expect("strict workflow must preserve a structured report");
  assert_eq!(report["data"]["workflow"]["status"], "passed");
  let results = report["data"]["workflow"]["verification"]["results"].as_array().unwrap();
  assert_eq!(results.len(), 1);
  assert_eq!(results[0]["status"], "passed");
  let definitions = results[0]["report"]["data"]["definitions"].as_array().unwrap();
  assert_eq!(definitions.len(), 6);
  assert!(definitions.iter().all(|definition| definition["status"] == "passed"));
  let diagnostics = report["diagnostics"].as_array().unwrap();
  assert!(diagnostics.is_empty(), "{diagnostics:?}");
  assert_eq!(fs::read(&snapshot).unwrap(), original);

  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "def",
        "fix-command.reader/%make-plugin",
        "--overwrite",
        "--input-format",
        "cirru",
        "--code",
        "quote $ defn %make-plugin (value) (Plugin :item |wrong-payload)",
      ],
    ),
    "introduce an invalid enum payload",
  );
  let invalid = run_calcit(&snapshot, &["--check-only", "--keep-going", "--format", "edn"]);
  assert!(
    !invalid.status.success(),
    "source-backed nominal recovery must not waive payload checking"
  );

  fs::copy("tests/fixtures/enum-impl-cycle.cirru", &snapshot).expect("valid fixture should restore before cyclic alias check");
  assert_success(
    &run_calcit(&snapshot, &["--check-only", "--keep-going", "--format", "edn"]),
    "restored fixture must pass before introducing the cyclic alias",
  );
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "def",
        "fix-command.reader/Plugin",
        "--overwrite",
        "--input-format",
        "cirru",
        "--code",
        "quote $ def Plugin Plugin",
      ],
    ),
    "introduce a cyclic source alias",
  );
  let cyclic = run_calcit(&snapshot, &["--check-only", "--keep-going", "--format", "edn"]);
  assert!(!cyclic.status.success(), "cyclic source aliases must not supply nominal evidence");
  assert!(
    cyclic.status.code().is_some(),
    "cyclic source resolution must fail normally, not abort"
  );
  assert!(!String::from_utf8_lossy(&cyclic.stderr).contains("stack overflow"));
}

fn edit_definition(snapshot: &Path, name: &str, code: &str, overwrite: bool) {
  mutate_snapshot_edn_file(snapshot, |root| {
    set_edn_def(root, "app.main", name, code, overwrite);
  });
}

fn set_schema(snapshot: &Path, name: &str, code: &str) {
  mutate_snapshot_edn_file(snapshot, |root| {
    set_edn_schema(root, "app.main", name, code);
  });
}

fn edit_schema(snapshot: &Path, name: &str, return_type: &str) {
  let code = format!("quote $ Fn (-> {return_type})");
  mutate_snapshot_edn_file(snapshot, |root| {
    set_edn_schema(root, "app.main", name, &code);
  });
}

fn prepare_project() -> (TestDirectory, PathBuf) {
  let directory = TestDirectory::create();
  let snapshot = directory.snapshot();
  fs::copy("calcit/add.cirru", &snapshot).expect("minimal snapshot fixture should copy");

  mutate_snapshot_edn_file(&snapshot, |root| {
    set_edn_def(root, "app.main", "bad-a", "quote $ defn bad-a () $ inc |x", false);
    set_edn_def(root, "app.main", "bad-b", "quote $ defn bad-b () $ inc |y", false);
    set_edn_def(root, "app.main", "cycle-a", "quote $ defn cycle-a () $ cycle-z", false);
    set_edn_def(
      root,
      "app.main",
      "cycle-z",
      "quote $ defn cycle-z () $ do (inc |cycle-error) (cycle-a)",
      false,
    );
    set_edn_def(root, "app.main", "dependent", "quote $ defn dependent () $ bad-a", false);
    set_edn_def(root, "app.main", "reload!", "quote $ defn reload! () &unit", true);
    set_edn_def(
      root,
      "app.main",
      "main!",
      "quote $ defn main! () $ do (dependent) (bad-b) (cycle-a)",
      true,
    );
    for name in ["bad-a", "bad-b", "cycle-a", "cycle-z", "dependent", "main!"] {
      set_edn_schema(root, "app.main", name, "quote $ Fn (-> Number)");
    }
    set_edn_schema(root, "app.main", "reload!", "quote $ Fn (-> Unit)");
  });
  (directory, snapshot)
}

#[test]
fn recur_arguments_follow_the_lexical_function_contract() {
  let directory = TestDirectory::create();
  let snapshot = directory.snapshot();
  fs::copy("calcit/add.cirru", &snapshot).expect("minimal snapshot fixture should copy");
  assert_success(&run_calcit(&snapshot, &["config", "set", "target", "native"]), "set native target");
  edit_definition(
    &snapshot,
    "typed-recur",
    "quote $ defn typed-recur (label index) $ if (>= index 2) index $ recur label (inc index)",
    false,
  );
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "schema",
        "app.main/typed-recur",
        "--code",
        "quote $ Fn String Number (-> Number)",
      ],
    ),
    "declare typed recur contract",
  );
  edit_definition(&snapshot, "main!", "quote $ defn main! () $ typed-recur |point 0", true);
  edit_schema(&snapshot, "main!", "Number");

  assert_success(&run_calcit(&snapshot, &["--check-only"]), "correct recur argument order");
  assert_success(
    &run_calcit(&snapshot, &["--check-only", "--ns", "app.main", "--format", "json"]),
    "correct public contract",
  );

  edit_definition(
    &snapshot,
    "typed-recur",
    "quote $ defn typed-recur (label index) $ if (>= index 2) index $ recur (inc index) label",
    true,
  );
  let strict = run_calcit(&snapshot, &["--check-only", "--keep-going", "--format", "json"]);
  assert!(!strict.status.success(), "wrong recur argument order must fail strict checking");
  let report: serde_json::Value = serde_json::from_slice(&strict.stdout).expect("strict check should return JSON");
  let diagnostics = report["data"]["definitions"]
    .as_array()
    .expect("definitions should be an array")
    .iter()
    .find(|definition| definition["definition"] == "app.main/typed-recur")
    .expect("typed recur definition should be present")["diagnostics"]
    .as_array()
    .expect("diagnostics should be an array");
  let mismatches = diagnostics
    .iter()
    .filter(|diagnostic| diagnostic["code"] == "E_FN_ARG_TYPE_MISMATCH")
    .collect::<Vec<_>>();
  assert_eq!(mismatches.len(), 2, "report: {report}");
  assert_eq!(mismatches[0]["expected"], ":string");
  assert_eq!(mismatches[0]["actual"], ":number");
  assert_eq!(mismatches[0]["path"], serde_json::json!([3, 3, 1, 1]));
  assert_eq!(mismatches[1]["expected"], ":number");
  assert_eq!(mismatches[1]["actual"], ":string");
  assert_eq!(mismatches[1]["path"], serde_json::json!([3, 3, 2]));
  assert!(
    mismatches[0]["message"]
      .as_str()
      .expect("recur diagnostic should include a message")
      .contains("app.main/typed-recur")
  );

  let public = run_calcit(&snapshot, &["--check-only", "--ns", "app.main", "--format", "json"]);
  assert!(!public.status.success(), "public analysis must reject wrong recur arguments");
  let report: serde_json::Value = serde_json::from_slice(&public.stdout).expect("public check should return JSON");
  let recur_diagnostics = report["diagnostics"]
    .as_array()
    .expect("diagnostics should be an array")
    .iter()
    .filter(|diagnostic| diagnostic["code"] == "E_FN_ARG_TYPE_MISMATCH")
    .collect::<Vec<_>>();
  assert_eq!(recur_diagnostics.len(), 2, "report: {report}");
  assert_eq!(recur_diagnostics[0]["location"]["def"], "typed-recur");
  assert_eq!(recur_diagnostics[0]["location"]["coord"], serde_json::json!([3, 3, 1, 1]));
  assert_eq!(recur_diagnostics[1]["location"]["coord"], serde_json::json!([3, 3, 2]));

  // A direct self-call in tail position is lowered to `recur` (#1553); the
  // lowered call follows the same contract as a written `recur`.
  edit_definition(
    &snapshot,
    "typed-recur",
    "quote $ defn typed-recur (label index) $ if (>= index 2) index $ typed-recur label (inc index)",
    true,
  );
  assert_success(&run_calcit(&snapshot, &["--check-only"]), "correct self-call argument order");
  edit_definition(
    &snapshot,
    "typed-recur",
    "quote $ defn typed-recur (label index) $ if (>= index 2) index $ typed-recur (inc index) label",
    true,
  );
  let self_call = run_calcit(&snapshot, &["--check-only", "--keep-going", "--format", "json"]);
  assert!(!self_call.status.success(), "wrong self-call argument order must fail checking");
  let report: serde_json::Value = serde_json::from_slice(&self_call.stdout).expect("check should return JSON");
  let mismatches = report["data"]["definitions"]
    .as_array()
    .expect("definitions should be an array")
    .iter()
    .find(|definition| definition["definition"] == "app.main/typed-recur")
    .expect("typed recur definition should be present")["diagnostics"]
    .as_array()
    .expect("diagnostics should be an array")
    .iter()
    .filter(|diagnostic| diagnostic["code"] == "E_FN_ARG_TYPE_MISMATCH")
    .map(|diagnostic| diagnostic["path"].clone())
    .collect::<Vec<_>>();
  assert_eq!(
    mismatches,
    vec![serde_json::json!([3, 3, 1, 1]), serde_json::json!([3, 3, 2])],
    "report: {report}"
  );
}

#[test]
fn methods_on_a_schema_alias_dispatch_through_the_aliased_type() {
  // `Coord` is a plain schema alias for `List Number`, so `.rest xs` keeps the
  // list contract and `recur` accepts it (#2590); unknown methods still fail.
  let source = fs::read_to_string("calcit/add.cirru").expect("minimal snapshot fixture should read");
  let mut doc = cirru_edn::parse(&source).unwrap();
  set_edn_default_entry_target(&mut doc, "native");
  set_edn_def(&mut doc, "app.main", "Coord", "quote $ deftype Coord $ List Number", false);
  set_edn_def(
    &mut doc,
    "app.main",
    "drain",
    "quote $ defn drain (xs acc) $ if (.empty? xs) acc $ recur (.rest xs) (+ acc (.len xs))",
    false,
  );
  set_edn_schema(&mut doc, "app.main", "drain", "quote $ Fn app.main/Coord Number (-> Number)");
  set_edn_def(
    &mut doc,
    "app.main",
    "main!",
    "quote $ defn main! () $ println $ drain ([] 1 2 3) 0",
    true,
  );
  set_edn_schema(&mut doc, "app.main", "main!", "quote $ Fn (-> Unit) (:features :io)");

  let ok = check_edn_doc_with(&doc, &CheckOptions::new().with_proof_audit(true));
  assert!(ok.is_ok(), "methods on a schema alias:\n{}", format_check_diagnostics(&ok));

  // Verify runtime execution and stdout via CLI subprocess.
  let directory = TestDirectory::create();
  let snapshot = directory.snapshot();
  fs::write(&snapshot, cirru_edn::format(&doc, true).unwrap()).unwrap();
  let run = run_calcit(&snapshot, &[]);
  assert_success(&run, "run recursion over a schema alias");
  assert!(
    String::from_utf8_lossy(&run.stdout).contains('6'),
    "{}",
    String::from_utf8_lossy(&run.stdout)
  );

  set_edn_def(&mut doc, "app.main", "bad", "quote $ defn bad (xs) $ .no-such-method xs", false);
  set_edn_schema(&mut doc, "app.main", "bad", "quote $ Fn app.main/Coord (-> Number)");
  set_edn_def(&mut doc, "app.main", "main!", "quote $ defn main! () $ println $ bad $ [] 1", true);
  let unknown = check_edn_doc_with(&doc, &CheckOptions::new().with_proof_audit(true));
  let report = format_check_diagnostics(&unknown);
  assert!(!unknown.is_ok(), "unknown method on a schema alias must fail checking:\n{report}");
  assert!(
    report.contains("unknown method `.no-such-method` for type app.main/Coord"),
    "diagnostics:\n{report}"
  );
}

/// #2521: the bundled core `cirru-quote?` guard narrows a Dynamic argument
/// before it fills a CirruQuote struct field; a same-named user function does not.
#[test]
fn core_cirru_quote_guard_narrows_dynamic_for_struct_fields() {
  let directory = TestDirectory::create();
  let snapshot = directory.snapshot();
  fs::copy("calcit/add.cirru", &snapshot).expect("minimal snapshot fixture should copy");
  assert_success(&run_calcit(&snapshot, &["config", "set", "target", "native"]), "set native target");
  edit_definition(&snapshot, "QuoteBox", "quote $ defstruct QuoteBox (:code CirruQuote)", false);
  edit_definition(
    &snapshot,
    "checked-quote",
    "quote $ defn checked-quote (value) $ if (cirru-quote? value) (QuoteBox :code value) (raise |Expected-CirruQuote)",
    false,
  );
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "schema",
        "app.main/checked-quote",
        "--code",
        "quote $ Fn Dynamic (-> app.main/QuoteBox) (:open :decode)",
      ],
    ),
    "declare Dynamic to QuoteBox contract",
  );
  let public = run_calcit(&snapshot, &["--check-only", "--ns", "app.main", "--format", "json"]);
  assert_success(&public, "core cirru-quote? guard narrows the field value");

  // A user predicate with the same short name is an ordinary Bool function.
  edit_definition(
    &snapshot,
    "checked-quote",
    "quote $ defn checked-quote (value) $ if (app.main/cirru-quote? value) (QuoteBox :code value) (raise |Expected-CirruQuote)",
    true,
  );
  edit_definition(&snapshot, "cirru-quote?", "quote $ defn cirru-quote? (x) true", false);
  let spoofed = run_calcit(&snapshot, &["--check-only", "--ns", "app.main", "--format", "json"]);
  assert!(
    !spoofed.status.success(),
    "a user predicate must not narrow Dynamic\nstdout:\n{}",
    String::from_utf8_lossy(&spoofed.stdout)
  );
  assert!(
    String::from_utf8_lossy(&spoofed.stdout).contains("QuoteBox"),
    "the field boundary should still be reported: {}",
    String::from_utf8_lossy(&spoofed.stdout)
  );
}

#[test]
fn decoder_derivation_failures_are_reported_as_root_failures() {
  let directory = TestDirectory::create();
  let snapshot = directory.snapshot();
  fs::copy("calcit/add.cirru", &snapshot).expect("minimal snapshot fixture should copy");
  edit_definition(&snapshot, "Box", "quote $ defstruct Box (:generics T) (:value T)", false);
  for (name, body) in [
    ("bad-map", "quote $ defn bad-map (raw) $ decode-map-as raw $ app.main/Box T"),
    ("bad-text", "quote $ defn bad-text (raw) $ parse-cirru-edn-as raw $ app.main/Box T"),
    (
      "bad-text-nil",
      "quote $ defn bad-text-nil (raw) $ parse-cirru-edn-as raw $ Fn Number (-> Number)",
    ),
  ] {
    edit_definition(&snapshot, name, body, false);
    let (input, generics) = if name.starts_with("bad-text") {
      ("String", "T")
    } else {
      ("Raw", "Raw T")
    };
    let schema = format!("quote $ Fn {input} (-> (app.main/Box T)) (:generics {generics}) (:open :decode)");
    assert_success(
      &run_calcit(&snapshot, &["edit", "schema", &format!("app.main/{name}"), "--code", &schema]),
      "set schema",
    );
  }
  let output = run_calcit(&snapshot, &["--check-only", "--all-defs", "--summary-only", "--format", "json"]);
  assert!(!output.status.success());
  let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
  assert_eq!(report["data"]["summary"]["failed"], 3, "{report}");
  assert_eq!(report["data"]["summary"]["cascaded"], 0, "{report}");
  for name in ["app.main/bad-map", "app.main/bad-text", "app.main/bad-text-nil"] {
    let row = report["data"]["definitions"]
      .as_array()
      .unwrap()
      .iter()
      .find(|row| row["definition"] == name)
      .unwrap();
    assert_eq!(row["status"], "failed", "{row}");
    assert_eq!(row["diagnostics"][0]["code"], "E_CODEC_DERIVE", "{row}");
    assert!(!row["diagnostics"][0]["path"].as_array().unwrap().is_empty(), "{row}");
  }
}

#[test]
fn keep_going_reports_independent_failures_and_blocks_dependents() {
  let (_directory, snapshot) = prepare_project();
  let output = run_calcit(&snapshot, &["--check-only", "--keep-going", "--format", "json"]);
  assert!(!output.status.success(), "strict failures must retain a non-zero exit status");
  let report: serde_json::Value = serde_json::from_slice(&output.stdout).expect("stdout should contain one JSON envelope");
  assert_eq!(report["schema_version"], 1);
  assert_eq!(report["command"], "check-only");
  assert_eq!(report["data"]["summary"]["failed"], 3);
  assert_eq!(report["data"]["summary"]["blocked"], 3);
  assert_eq!(report["data"]["summary"]["cascaded"], 0);

  let definitions = report["data"]["definitions"].as_array().expect("definitions should be an array");
  let by_name = definitions
    .iter()
    .map(|item| (item["definition"].as_str().expect("definition should be text"), item))
    .collect::<std::collections::HashMap<_, _>>();
  assert_eq!(by_name["app.main/bad-a"]["status"], "failed");
  assert_eq!(by_name["app.main/bad-b"]["status"], "failed");
  assert_eq!(by_name["app.main/bad-a"]["diagnostics"][0]["expected"], ":number");
  assert_eq!(by_name["app.main/bad-a"]["diagnostics"][0]["actual"], ":string");
  assert_eq!(by_name["app.main/cycle-z"]["status"], "failed");
  assert_eq!(by_name["app.main/cycle-a"]["status"], "blocked");
  assert_eq!(by_name["app.main/cycle-a"]["blocked_by"], serde_json::json!(["app.main/cycle-z"]));
  assert_eq!(by_name["app.main/dependent"]["status"], "blocked");
  assert_eq!(by_name["app.main/dependent"]["blocked_by"], serde_json::json!(["app.main/bad-a"]));
  assert_eq!(by_name["app.main/main!"]["status"], "blocked");

  let repeated = run_calcit(&snapshot, &["--check-only", "--keep-going", "--format", "json"]);
  assert_eq!(
    output.stdout, repeated.stdout,
    "definition and diagnostic ordering should be stable"
  );
}

#[test]
fn keep_going_supports_markdown_human_and_native_edn_reports() {
  let (_directory, snapshot) = prepare_project();
  let human = run_calcit(&snapshot, &["--check-only", "--keep-going"]);
  assert!(!human.status.success());
  let human_stdout = String::from_utf8_lossy(&human.stdout);
  assert!(human_stdout.starts_with("# Strict check\n"), "stdout:\n{human_stdout}");
  assert!(human_stdout.contains("## `app.main/bad-a`\n"), "stdout:\n{human_stdout}");
  assert!(human_stdout.contains("- status: **BLOCKED**"), "stdout:\n{human_stdout}");
  assert!(
    human_stdout.contains("```text\n"),
    "diagnostic text should have a Markdown boundary:\n{human_stdout}"
  );

  let edn = run_calcit(&snapshot, &["--check-only", "--keep-going", "--format", "edn"]);
  assert!(!edn.status.success());
  let edn_stdout = String::from_utf8(edn.stdout).expect("EDN output should be UTF-8");
  let parsed = cirru_edn::parse(&edn_stdout).expect("stdout should contain one Cirru EDN envelope");
  let cirru_edn::Edn::Map(root) = parsed else {
    panic!("EDN envelope should be a map");
  };
  assert_eq!(root.get(&cirru_edn::Edn::tag("command")), Some(&cirru_edn::Edn::str("check-only")));
}

#[test]
fn default_check_only_remains_fail_fast_and_format_requires_keep_going() {
  let (_directory, snapshot) = prepare_project();
  let fail_fast = run_calcit(&snapshot, &["--check-only"]);
  assert!(!fail_fast.status.success());
  assert!(!String::from_utf8_lossy(&fail_fast.stdout).contains("# Strict check"));

  let invalid = run_calcit(&snapshot, &["--check-only", "--format", "json"]);
  assert!(!invalid.status.success());
  assert!(
    String::from_utf8_lossy(&invalid.stderr).contains("only available with `--check-only --keep-going`"),
    "stderr:\n{}",
    String::from_utf8_lossy(&invalid.stderr)
  );

  let removed_strict = run_calcit(&snapshot, &["--check-only", "--keep-going", "--strict-types", "--format", "json"]);
  assert!(!removed_strict.status.success(), "--strict-types must fail once removed in 0.52.0");
  let removed_stderr = String::from_utf8_lossy(&removed_strict.stderr);
  assert!(
    removed_stderr.contains("was removed in 0.52.0") && removed_stderr.contains("--check-only"),
    "stderr:\n{removed_stderr}"
  );

  let default_strict = run_calcit(&snapshot, &["--check-only", "--keep-going", "--format", "json"]);
  assert!(
    !default_strict.status.success(),
    "type errors must still fail strict checking by default"
  );
  let report: serde_json::Value = serde_json::from_slice(&default_strict.stdout).expect("strict check should emit one JSON envelope");
  assert_eq!(report["data"]["summary"]["failed"], 3);
  assert!(
    !String::from_utf8_lossy(&default_strict.stderr).contains("quality gate"),
    "strict preprocessing must not run a statistical quality gate"
  );
}

#[test]
fn typed_edn_decoder_rejects_unknown_alias_and_missing_definition() {
  // Imported type names are resolved through the namespace's imports; an unknown
  // alias or a missing definition must stop preprocessing instead of widening to Dynamic.
  // Positive alias / `:refer` / full-path cases live in `test-edn.main/test-imported-type-names`.
  for (decoder, type_name, expected) in [
    (
      "parse-cirru-edn-as",
      "schema/Missing",
      "cannot resolve named type `test-edn.schema/Missing`",
    ),
    (
      "try-parse-cirru-edn-as",
      "schema/Missing",
      "cannot resolve named type `test-edn.schema/Missing`",
    ),
    ("parse-cirru-edn-as", "nope/External", "cannot resolve named type `nope/External`"),
    (
      "try-parse-cirru-edn-as",
      "nope/External",
      "cannot resolve named type `nope/External`",
    ),
  ] {
    let directory = TestDirectory::create();
    let snapshot = directory.snapshot();
    fs::copy("calcit/test-edn.cirru", &snapshot).expect("copy typed EDN fixture");
    fs::copy("calcit/util.cirru", directory.0.join("util.cirru")).expect("copy util module");
    let code = format!("quote $ defn probe-decoder () ({decoder} \"|%{{}} :External (:label |linked)\" {type_name})");
    assert_success(
      &run_calcit(
        &snapshot,
        &[
          "edit",
          "def",
          "test-edn.main/probe-decoder",
          "--input-format",
          "cirru",
          "--code",
          &code,
        ],
      ),
      "add decoder probe",
    );
    assert_success(
      &run_calcit(
        &snapshot,
        &[
          "edit",
          "add-test",
          "test-edn.main/probe-decoder",
          "probe",
          "--input-format",
          "cirru",
          "--code",
          "quote $ probe-decoder",
        ],
      ),
      "attach decoder probe test",
    );
    let output = run_calcit(&snapshot, &["test", "test-edn.main/probe-decoder", "--require-match"]);
    assert!(!output.status.success(), "{decoder} {type_name} was accepted");
    let report = format!(
      "{}{}",
      String::from_utf8_lossy(&output.stdout),
      String::from_utf8_lossy(&output.stderr)
    );
    assert!(report.contains(&format!("{decoder} cannot derive a decoder")), "{report}");
    assert!(report.contains(expected), "{report}");
  }
}

#[test]
fn typed_map_decoder_expands_deftype_aliases_and_bound_slots() {
  let directory = TestDirectory::create();
  let snapshot = directory.snapshot();
  fs::copy("calcit/add.cirru", &snapshot).unwrap();
  edit_definition(&snapshot, "MapOf", "quote $ deftype MapOf (:generics T) (Map Tag T)", false);
  edit_definition(&snapshot, "State", "quote $ deftype State (MapOf Bool)", false);
  edit_definition(&snapshot, "*state", "quote $ deftype-slot :state", false);
  assert_success(
    &run_calcit(&snapshot, &["config", "set-type-slot", ":state", "app.main/State"]),
    "bind the state slot",
  );
  edit_definition(
    &snapshot,
    "main!",
    "quote $ defn main! () (assert= true (result:ok? (try-decode-map-as ({} (:show? true)) app.main/State))) (assert= true (result:err? (try-decode-map-as ({} (:show? |bad)) *state))) (assert= true (result:ok? (try-parse-cirru-edn-as \"|{} (:show? true)\" app.main/State))) (assert= true (result:err? (try-parse-cirru-edn-as \"|{} (:show? |bad)\" app.main/State))) &unit",
    true,
  );
  edit_schema(&snapshot, "main!", "Unit");
  assert_success(&run_calcit(&snapshot, &["--check-only", "--all-defs"]), "check decoder alias");
  assert_success(&run_calcit(&snapshot, &[]), "run decoder alias");

  edit_definition(&snapshot, "Nested", "quote $ deftype Nested (MapOf (MapOf Bool))", false);
  edit_definition(
    &snapshot,
    "main!",
    "quote $ defn main! () (assert= true (result:ok? (try-decode-map-as ({} (:outer ({} (:inner true)))) app.main/Nested))) (assert= true (result:err? (try-decode-map-as ({} (:outer ({} (:inner |bad)))) app.main/Nested))) &unit",
    true,
  );
  assert_success(
    &run_calcit(&snapshot, &["--check-only", "--all-defs"]),
    "check nested generic alias",
  );
  assert_success(&run_calcit(&snapshot, &[]), "run nested generic alias");

  edit_definition(&snapshot, "Loop", "quote $ deftype Loop (List Loop)", false);
  edit_definition(
    &snapshot,
    "main!",
    "quote $ defn main! () (try-decode-map-as ([]) app.main/Loop) &unit",
    true,
  );
  let recursive = run_calcit(&snapshot, &["--check-only", "--all-defs"]);
  assert!(
    !recursive.status.success(),
    "recursive aliases must not produce an unbounded decoder"
  );
  let diagnostic = format!(
    "{}{}",
    String::from_utf8_lossy(&recursive.stdout),
    String::from_utf8_lossy(&recursive.stderr)
  );
  assert!(diagnostic.contains("recursive type alias"), "{diagnostic}");

  edit_definition(
    &snapshot,
    "Grow",
    "quote $ deftype Grow (:generics T) (List (Grow (List T)))",
    false,
  );
  edit_definition(
    &snapshot,
    "main!",
    "quote $ defn main! () (try-decode-map-as ([]) (app.main/Grow Bool)) &unit",
    true,
  );
  let growing = run_calcit(&snapshot, &["--check-only", "--all-defs"]);
  assert!(!growing.status.success(), "growing recursive aliases must be rejected");
  let diagnostic = format!(
    "{}{}",
    String::from_utf8_lossy(&growing.stdout),
    String::from_utf8_lossy(&growing.stderr)
  );
  assert!(diagnostic.contains("recursive type alias"), "{diagnostic}");

  edit_definition(&snapshot, "Open", "quote $ deftype Open Dynamic", false);
  edit_definition(
    &snapshot,
    "main!",
    "quote $ defn main! () (try-parse-cirru-edn-as |1 app.main/Open) &unit",
    true,
  );
  let open = run_calcit(&snapshot, &["--check-only", "--keep-going", "--format", "json"]);
  assert!(
    !open.status.success(),
    "an alias must not make open data eligible for closed EDN decoding"
  );
  let diagnostic = format!("{}{}", String::from_utf8_lossy(&open.stdout), String::from_utf8_lossy(&open.stderr));
  assert!(diagnostic.contains("E_CODEC_DERIVE"), "{diagnostic}");
}

fn edit_def_at(snapshot: &Path, target: &str, code: &str) {
  let (ns, name) = target.split_once('/').expect("target must be ns/name");
  mutate_snapshot_edn_file(snapshot, |root| {
    set_edn_def(root, ns, name, code, true);
  });
}

fn edit_schema_at(snapshot: &Path, target: &str, return_type: &str) {
  let (ns, name) = target.split_once('/').expect("target must be ns/name");
  let code = format!("quote $ Fn (-> {return_type})");
  mutate_snapshot_edn_file(snapshot, |root| {
    set_edn_schema(root, ns, name, &code);
  });
}

/// Entry closure is clean; `unreferenced-bad` and `app.zeta/zeta-bad` are not referenced by any entry.
/// `app.alpha/alpha-user` sorts before the namespace it depends on, and `reversed` flips the creation order.
fn prepare_all_defs_project(reversed: bool, with_unreferenced_bad: bool) -> (TestDirectory, PathBuf) {
  let directory = TestDirectory::create();
  let snapshot = directory.snapshot();
  fs::copy("calcit/add.cirru", &snapshot).expect("minimal snapshot fixture should copy");
  mutate_snapshot_edn_file(&snapshot, |root| {
    set_edn_def(root, "app.main", "main!", "quote $ defn main! () 1", true);
    set_edn_def(root, "app.main", "reload!", "quote $ defn reload! () &unit", true);
    set_edn_schema(root, "app.main", "main!", "quote $ Fn (-> Number)");
    set_edn_schema(root, "app.main", "reload!", "quote $ Fn (-> Unit)");

    if reversed {
      // Imports are resolved lazily, so the dependent namespace may exist before its provider.
      add_edn_ns(root, "app.alpha");
      add_edn_ns(root, "app.zeta");
      add_edn_import(root, "app.alpha", "quote $ app.zeta :refer $ zeta-bad");
      set_edn_def(root, "app.alpha", "alpha-user", "quote $ defn alpha-user () $ zeta-bad", true);
      set_edn_schema(root, "app.alpha", "alpha-user", "quote $ Fn (-> Number)");
      set_edn_def(root, "app.zeta", "zeta-bad", "quote $ defn zeta-bad () $ inc |x", true);
      set_edn_schema(root, "app.zeta", "zeta-bad", "quote $ Fn (-> Number)");
    } else {
      add_edn_ns(root, "app.zeta");
      set_edn_def(root, "app.zeta", "zeta-bad", "quote $ defn zeta-bad () $ inc |x", true);
      set_edn_schema(root, "app.zeta", "zeta-bad", "quote $ Fn (-> Number)");
      add_edn_ns(root, "app.alpha");
      add_edn_import(root, "app.alpha", "quote $ app.zeta :refer $ zeta-bad");
      set_edn_def(root, "app.alpha", "alpha-user", "quote $ defn alpha-user () $ zeta-bad", true);
      set_edn_schema(root, "app.alpha", "alpha-user", "quote $ Fn (-> Number)");
    }

    if with_unreferenced_bad {
      set_edn_def(
        root,
        "app.main",
        "unreferenced-bad",
        "quote $ defn unreferenced-bad () $ inc |y",
        true,
      );
      set_edn_schema(root, "app.main", "unreferenced-bad", "quote $ Fn (-> Number)");
    }
    set_edn_def(root, "app.main", "unreferenced-ok", "quote $ defn unreferenced-ok () 2", true);
    set_edn_schema(root, "app.main", "unreferenced-ok", "quote $ Fn (-> Number)");
  });
  (directory, snapshot)
}

fn definition_statuses(report: &serde_json::Value) -> std::collections::BTreeMap<String, String> {
  report["data"]["definitions"]
    .as_array()
    .expect("definitions should be an array")
    .iter()
    .filter(|item| !item["definition"].as_str().unwrap().contains("$meta"))
    .map(|item| {
      (
        item["definition"].as_str().unwrap().to_owned(),
        item["status"].as_str().unwrap().to_owned(),
      )
    })
    .collect()
}

#[test]
fn all_defs_reports_unreferenced_definitions_without_changing_default_checks() {
  let (_directory, snapshot) = prepare_all_defs_project(false, true);

  // Default entry-driven checks and execution never reach the unreferenced definitions.
  assert_success(
    &run_calcit(&snapshot, &["--check-only"]),
    "default check ignores unreferenced definitions",
  );
  let reachable = run_calcit(&snapshot, &["--check-only", "--keep-going", "--format", "json"]);
  assert_success(&reachable, "keep-going check stays entry-reachable");
  let reachable_report: serde_json::Value = serde_json::from_slice(&reachable.stdout).unwrap();
  assert_eq!(reachable_report["data"]["scope"], "reachable");
  assert!(!definition_statuses(&reachable_report).contains_key("app.main/unreferenced-bad"));
  assert_success(&run_calcit(&snapshot, &[]), "default run is unaffected");

  let all = run_calcit(&snapshot, &["--check-only", "--all-defs", "--format", "json"]);
  assert!(!all.status.success(), "all-defs must reject unreferenced type errors");
  let report: serde_json::Value = serde_json::from_slice(&all.stdout).expect("all-defs should emit one JSON envelope");
  assert_eq!(report["data"]["scope"], "all-defs");
  let statuses = definition_statuses(&report);
  assert_eq!(statuses["app.main/unreferenced-bad"], "failed");
  assert_eq!(statuses["app.main/unreferenced-ok"], "passed");
  assert_eq!(statuses["app.zeta/zeta-bad"], "failed");
  assert_eq!(statuses["app.alpha/alpha-user"], "blocked");
  assert_eq!(statuses["app.main/main!"], "passed");
  let bad = report["data"]["definitions"]
    .as_array()
    .unwrap()
    .iter()
    .find(|item| item["definition"] == "app.main/unreferenced-bad")
    .unwrap();
  assert_eq!(bad["diagnostics"][0]["code"], "E_FN_ARG_TYPE_MISMATCH");

  // The human report shares the keep-going Markdown shape and names the scope.
  let human = run_calcit(&snapshot, &["--check-only", "--all-defs"]);
  assert!(!human.status.success());
  let human_stdout = String::from_utf8_lossy(&human.stdout);
  assert!(human_stdout.contains("- scope: all-defs"), "stdout:\n{human_stdout}");
  assert!(human_stdout.contains("## `app.main/unreferenced-bad`"), "stdout:\n{human_stdout}");
}

#[test]
fn all_defs_treats_calcit_prefixed_packages_as_project_code() {
  // Packages such as calcit.std share the `calcit.` prefix but are not bundled core:
  // their definitions are roots and edges, while calcit.core stays out of the graph.
  let build = |with_bad: bool| {
    let directory = TestDirectory::create();
    let snapshot = directory.snapshot();
    let fixture = fs::read_to_string("calcit/add.cirru").expect("minimal snapshot fixture should read");
    fs::write(
      &snapshot,
      fixture
        .replace(":package |app", ":package |calcit.demo")
        .replace("app.main", "calcit.demo.main"),
    )
    .expect("prefixed package snapshot should write");
    assert_success(
      &run_calcit(&snapshot, &["edit", "add-ns", "calcit.demo.util"]),
      "add prefixed namespace",
    );
    edit_def_at(&snapshot, "calcit.demo.util/util-ok", "quote $ defn util-ok () 2");
    edit_schema_at(&snapshot, "calcit.demo.util/util-ok", "Number");
    assert_success(
      &run_calcit(
        &snapshot,
        &[
          "edit",
          "add-import",
          "calcit.demo.main",
          "--code",
          "quote $ calcit.demo.util :refer $ util-ok",
        ],
      ),
      "import util-ok",
    );
    edit_def_at(&snapshot, "calcit.demo.main/main!", "quote $ defn main! () $ util-ok");
    edit_def_at(&snapshot, "calcit.demo.main/reload!", "quote $ defn reload! () &unit");
    edit_schema_at(&snapshot, "calcit.demo.main/main!", "Number");
    edit_schema_at(&snapshot, "calcit.demo.main/reload!", "Unit");
    if with_bad {
      edit_def_at(&snapshot, "calcit.demo.util/util-bad", "quote $ defn util-bad () $ inc |x");
      edit_schema_at(&snapshot, "calcit.demo.util/util-bad", "Number");
      edit_def_at(&snapshot, "calcit.demo.util/util-user", "quote $ defn util-user () $ util-bad");
      edit_schema_at(&snapshot, "calcit.demo.util/util-user", "Number");
    }
    (directory, snapshot)
  };
  let args = ["--check-only", "--all-defs", "--format", "json"];

  let (_clean_directory, clean) = build(false);
  let output = run_calcit(&clean, &args);
  assert_success(&output, "a clean calcit.-prefixed package passes all-defs");
  let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
  let statuses = definition_statuses(&report);
  assert!(
    statuses.keys().all(|definition| !definition.starts_with("calcit.core/")),
    "{statuses:?}"
  );
  assert_eq!(statuses["calcit.demo.util/util-ok"], "passed");
  assert_eq!(statuses["calcit.demo.main/main!"], "passed");

  let (_bad_directory, bad) = build(true);
  let output = run_calcit(&bad, &args);
  assert!(!output.status.success(), "prefixed package errors must still fail");
  let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
  let statuses = definition_statuses(&report);
  assert!(
    statuses.keys().all(|definition| !definition.starts_with("calcit.core/")),
    "{statuses:?}"
  );
  assert_eq!(statuses["calcit.demo.util/util-bad"], "failed");
  assert_eq!(statuses["calcit.demo.util/util-user"], "blocked");
  assert_eq!(statuses["calcit.demo.util/util-ok"], "passed");
}

#[test]
fn all_defs_results_do_not_depend_on_definition_or_namespace_order() {
  let (_forward_directory, forward) = prepare_all_defs_project(false, true);
  let (_reversed_directory, reversed) = prepare_all_defs_project(true, true);
  let args = ["--check-only", "--all-defs", "--format", "json"];
  let first = run_calcit(&forward, &args);
  let second = run_calcit(&reversed, &args);
  assert!(!first.status.success() && !second.status.success());
  assert_eq!(
    String::from_utf8_lossy(&first.stdout),
    String::from_utf8_lossy(&second.stdout),
    "creation order of definitions and namespaces must not change the report"
  );
  assert_eq!(first.stdout, run_calcit(&forward, &args).stdout, "repeated runs must be identical");

  // A definition's verdict is its own: removing an unrelated failing definition leaves every other row unchanged.
  let (_clean_directory, without_bad) = prepare_all_defs_project(false, false);
  let full: serde_json::Value = serde_json::from_slice(&first.stdout).unwrap();
  let partial_output = run_calcit(&without_bad, &args);
  let partial: serde_json::Value = serde_json::from_slice(&partial_output.stdout).unwrap();
  let mut expected = definition_statuses(&full);
  expected.remove("app.main/unreferenced-bad");
  assert_eq!(definition_statuses(&partial), expected);
}

#[test]
fn all_defs_requires_direct_check_only_and_rejects_incremental() {
  let (_directory, snapshot) = prepare_all_defs_project(false, false);
  for args in [
    vec!["--all-defs"],
    vec!["--check-only", "--all-defs", "--incremental"],
    vec!["--all-defs", "--check-only", "ir"],
  ] {
    let output = run_calcit(&snapshot, &args);
    assert!(!output.status.success(), "{args:?} should be rejected");
    assert!(String::from_utf8_lossy(&output.stderr).contains("--all-defs"), "{args:?}");
  }
}

/// #2449: `.each` relates the receiver's elements to the callback exactly like `each`,
/// while a mismatched callback or an open receiver stays rejected.
#[test]
fn map_get_primitive_rejects_an_incompatible_known_key() {
  let outcome = check_snippet("&map:get ({} (:one 1)) |one");
  let stderr = format_check_diagnostics(&outcome);
  assert!(!outcome.is_ok(), "accepted a String key for a Map<Tag, Number>");
  assert!(
    stderr.contains("E_FN_ARG_TYPE_MISMATCH") && stderr.contains("Proc `&map:get` arg 2 expects type `:tag`, but got `:string`"),
    "{stderr}"
  );
}

#[test]
fn each_method_keeps_the_element_callback_relation() {
  let fixture = fs::read_to_string("tests/fixtures/method-each-contract.cirru").expect("each fixture should read");
  let ok = check_all_defs_edn(&fixture);
  assert!(
    ok.is_ok(),
    "typed element callbacks through .each:\n{}",
    format_check_diagnostics(&ok)
  );

  let typed_callback = "fn-type $ Fn app.main/Res (-> Unit)";
  let open_receiver = "fn-type $ Fn (List app.main/Res) (List app.main/Res) (-> Unit)";
  let mismatched = fixture
    .replace(typed_callback, "fn-type $ Fn String (-> Unit)")
    .replace("assert |kind $ = (:kind r) :font", ", &unit");
  assert_ne!(mismatched, fixture, "callback for another element type: fixture edit should apply");
  let outcome = check_default_edn(&mismatched);
  let stderr = format_check_diagnostics(&outcome);
  assert!(!outcome.is_ok(), "callback for another element type should be rejected");
  assert!(
    stderr.contains("E_FN_ARG_TYPE_MISMATCH") && stderr.contains("`.each`"),
    "callback for another element type:\n{stderr}"
  );

  // Open receiver check relies on the default proof-audit pass.
  let open_source = fixture
    .replace(open_receiver, "fn-type $ Fn (List Dynamic) (List Dynamic) (-> Unit)")
    .replace(
      ":schema $ quote $ Fn (List app.main/Res) (List app.main/Res) (-> Unit)",
      ":schema $ quote $ Fn (List Dynamic) (List Dynamic) (-> Unit)",
    );
  assert_ne!(open_source, fixture, "open receiver: fixture edit should apply");
  let open_outcome = check_edn_with(&open_source, &CheckOptions::new().with_proof_audit(true).with_assertion_proof(true));
  let stderr = format_check_diagnostics(&open_outcome);
  assert!(!open_outcome.is_ok(), "open receiver should be rejected");
  assert!(
    stderr.contains("E_CALL_ARGUMENT_UNPROVEN") && stderr.contains("`.each`"),
    "open receiver:\n{stderr}"
  );
}

#[test]
fn keep_going_and_all_defs_fail_on_an_option_erased_to_nil() {
  let (_directory, snapshot) = prepare_all_defs_project(false, false);
  edit_def_at(
    &snapshot,
    "app.main/erase-field",
    "quote $ defn erase-field (m) (fn-type $ Fn (Map Tag Dynamic) (-> Dynamic) (:open :host)) (.unwrap-or (get m :a) nil)",
  );
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "schema",
        "app.main/erase-field",
        "--code",
        "quote $ Fn (Map Tag Dynamic) (-> Dynamic) (:open :host)",
      ],
    ),
    "edit erase-field schema",
  );
  // #2124: blocking since 0.36.0, so the erasure fails the definition that writes it.
  let all = run_calcit(&snapshot, &["--check-only", "--all-defs", "--format", "json"]);
  assert!(!all.status.success(), "an Option erased to nil must fail --all-defs");
  let report: serde_json::Value = serde_json::from_slice(&all.stdout).expect("all-defs should emit one JSON envelope");
  let erased = option_erased_diagnostics(&report);
  assert_eq!(erased.len(), 1, "{erased:?}");
  assert_eq!(erased[0]["severity"], "error");
  assert_eq!(erased[0]["definition"], "app.main/erase-field");
  assert!(!erased[0]["path"].as_array().unwrap().is_empty());
  let statuses = definition_statuses(&report);
  assert_eq!(statuses["app.main/erase-field"], "failed");
  let advisories = report["data"]["advisories"].as_array().expect("advisories should be an array");
  assert!(
    advisories.iter().all(|item| item["code"] != "E_NIL_LITERAL_FORBIDDEN"),
    "the error is not repeated as a note: {advisories:?}"
  );

  let human = run_calcit(&snapshot, &["--check-only", "--all-defs"]);
  assert!(!human.status.success());
  let output = format!(
    "{}{}",
    String::from_utf8_lossy(&human.stdout),
    String::from_utf8_lossy(&human.stderr)
  );
  assert!(output.contains("E_NIL_LITERAL_FORBIDDEN"), "output:\n{output}");

  // The entry-reachable keep-going report never reaches erase-field.
  let reachable = run_calcit(&snapshot, &["--check-only", "--keep-going", "--format", "json"]);
  assert_success(&reachable, "keep-going check stays entry-reachable");
  let reachable_report: serde_json::Value = serde_json::from_slice(&reachable.stdout).unwrap();
  assert!(option_erased_diagnostics(&reachable_report).is_empty());
}

#[test]
fn scoped_check_fails_on_an_option_erasure_reached_in_another_namespace() {
  // The erasure is written in a macro of `app.macros`, so the error sits there,
  // outside the `--ns app.main` scope; the scoped check must still fail.
  let directory = TestDirectory::create();
  let snapshot = directory.snapshot();
  fs::copy("calcit/add.cirru", &snapshot).expect("minimal snapshot fixture should copy");
  assert_success(&run_calcit(&snapshot, &["config", "set", "target", "native"]), "set native target");
  assert_success(&run_calcit(&snapshot, &["edit", "add-ns", "app.macros"]), "create macro namespace");
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "def",
        "app.macros/read-field",
        "--code",
        "quote $ defmacro read-field (value field) $ quasiquote $ match (get ~value ~field) ((:some v) v) ((:none) nil)",
      ],
    ),
    "declare erasing macro",
  );
  assert_success(
    &run_calcit(
      &snapshot,
      &["edit", "add-import", "app.main", "--code", "quote $ app.macros :refer $ read-field"],
    ),
    "import the macro",
  );
  edit_definition(&snapshot, "use-field", "quote $ defn use-field (m) $ read-field m :a", false);
  set_schema(&snapshot, "use-field", "quote $ Fn (Map Tag Dynamic) (-> Dynamic)");
  let output = run_calcit(&snapshot, &["--check-only", "--ns", "app.main"]);
  let report = format!(
    "{}{}",
    String::from_utf8_lossy(&output.stdout),
    String::from_utf8_lossy(&output.stderr)
  );
  assert!(
    !output.status.success() && report.contains("macro `app.macros/read-field` turns an Option back into nil"),
    "the reached erasure must fail the scoped check:\n{report}"
  );
}

fn option_erased_diagnostics(report: &serde_json::Value) -> Vec<serde_json::Value> {
  report["data"]["definitions"]
    .as_array()
    .expect("definitions should be an array")
    .iter()
    .flat_map(|item| item["diagnostics"].as_array().cloned().unwrap_or_default())
    .filter(|item| {
      item["code"] == "E_NIL_LITERAL_FORBIDDEN"
        && item["message"]
          .as_str()
          .is_some_and(|message| message.contains("turns an Option back into nil"))
    })
    .collect()
}

#[test]
fn option_erasure_written_in_a_macro_body_is_reported_once_on_the_macro() {
  let (_directory, snapshot) = prepare_all_defs_project(false, false);
  edit_def_at(
    &snapshot,
    "app.main/read-field",
    "quote $ defmacro read-field (value field) $ quasiquote $ match (get ~value ~field) ((:some v) v) ((:none) nil)",
  );
  edit_def_at(&snapshot, "app.main/wrap", "quote $ defmacro wrap (body) $ quasiquote ~body");
  // The branch is written in `outer` and only passed through `wrap`.
  edit_def_at(
    &snapshot,
    "app.main/outer",
    "quote $ defmacro outer (m) $ quasiquote $ wrap $ match (get ~m :d) ((:some v) v) ((:none) nil)",
  );
  for (name, code) in [
    ("use-a", "quote $ defn use-a (m) $ read-field m :a"),
    ("use-b", "quote $ defn use-b (m) $ read-field m :b"),
    (
      "use-wrapped",
      "quote $ defn use-wrapped (m) $ wrap $ match (get m :c) ((:some v) v) ((:none) nil)",
    ),
    ("use-outer", "quote $ defn use-outer (m) $ outer m"),
  ] {
    let target = format!("app.main/{name}");
    edit_def_at(&snapshot, &target, code);
    assert_success(
      &run_calcit(
        &snapshot,
        &["edit", "schema", &target, "--code", "quote $ Fn (Map Tag Dynamic) (-> Dynamic)"],
      ),
      "edit caller schema",
    );
  }

  let all = run_calcit(&snapshot, &["--check-only", "--all-defs", "--format", "json"]);
  let report: serde_json::Value = serde_json::from_slice(&all.stdout).unwrap_or_else(|e| {
    panic!(
      "all-defs should emit one JSON envelope: {e}\nstdout:\n{}\nstderr:\n{}",
      String::from_utf8_lossy(&all.stdout),
      String::from_utf8_lossy(&all.stderr)
    )
  });
  let erased = option_erased_diagnostics(&report);
  let definitions = erased
    .iter()
    .map(|item| item["definition"].as_str().unwrap())
    .collect::<std::collections::BTreeSet<_>>();
  // Both expansions share one error on the macro body; the branch the caller
  // passed through `wrap` stays on the caller, and the one `outer` passes
  // through `wrap` stays on `outer`.
  assert_eq!(erased.len(), 3, "{erased:?}");
  assert_eq!(
    definitions,
    std::collections::BTreeSet::from(["app.main/outer", "app.main/read-field", "app.main/use-wrapped"])
  );
  let on_macro = erased.iter().find(|item| item["definition"] == "app.main/read-field").unwrap();
  // `defmacro read-field (value field) $ quasiquote $ match … ((:none) nil)`
  assert_eq!(on_macro["path"], serde_json::json!([3, 1, 3]));
  let message = on_macro["message"].as_str().unwrap();
  assert!(message.contains("in the body of macro `app.main/read-field`"), "{message}");
  assert!(message.contains("expanded at 2 call sites, first at app.main/use-"), "{message}");
}

#[test]
fn proven_trait_method_inside_get_survives_the_proof_audit() {
  // The direct callable generated for `.get-name` has no source code; the
  // default proof audit must reuse it rather than report it missing (#2598).
  let source = fs::read_to_string("tests/fixtures/trait-method-in-get.cirru").unwrap();
  let default_ok = check_edn_with(&source, &CheckOptions::new().with_proof_audit(true));
  assert!(default_ok.is_ok(), "--check-only:\n{}", format_check_diagnostics(&default_ok));
  let all_ok = check_edn_with(&source, &CheckOptions::new().with_all_defs(true).with_proof_audit(true));
  assert!(all_ok.is_ok(), "--check-only --all-defs:\n{}", format_check_diagnostics(&all_ok));

  // Scoped `--ns` CLI check stays covered via subprocess.
  let directory = TestDirectory::create();
  let snapshot = directory.snapshot();
  fs::write(&snapshot, &source).unwrap();
  assert_success(
    &run_calcit(&snapshot, &["--check-only", "--ns", "app.min"]),
    "--check-only --ns app.min",
  );
}

#[test]
fn unrelated_warning_does_not_skip_the_proof_audit_of_other_definitions() {
  // `bad-call` has an ordinary argument warning; `bad-map` passes ordinary
  // checking but has no return proof. Both must be reported (#2591).
  let directory = TestDirectory::create();
  let snapshot = directory.snapshot();
  fs::copy("tests/fixtures/proof-audit-after-warning.cirru", &snapshot).unwrap();

  let output = run_calcit(&snapshot, &["--check-only", "--all-defs", "--format", "json"]);
  assert!(!output.status.success());
  let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
  let status = |id: &str| {
    let row = report["data"]["definitions"]
      .as_array()
      .unwrap()
      .iter()
      .find(|row| row["definition"] == id)
      .unwrap_or_else(|| panic!("{id} missing: {report}"));
    let codes = row["diagnostics"]
      .as_array()
      .unwrap()
      .iter()
      .filter_map(|diagnostic| diagnostic["code"].as_str().map(str::to_owned))
      .collect::<Vec<_>>();
    (row["status"].as_str().unwrap().to_owned(), codes)
  };
  assert_eq!(
    status("app.proof/bad-call"),
    ("failed".to_owned(), vec!["E_FN_ARG_TYPE_MISMATCH".to_owned()])
  );
  assert_eq!(
    status("app.proof/bad-map"),
    ("failed".to_owned(), vec!["E_FN_RETURN_UNPROVEN".to_owned()])
  );
  assert_eq!(status("app.proof/take-string").0, "passed");

  let output = run_calcit(&snapshot, &["--check-only", "--ns", "app.proof"]);
  assert!(!output.status.success());
  let text = String::from_utf8_lossy(&output.stdout);
  assert!(text.contains("- [failed] app.proof/bad-map (fn)"), "{text}");
  assert!(text.contains("- [warning] app.proof/bad-call (fn)"), "{text}");
  assert!(text.contains("source definitions passed: 3;"), "{text}");
  // The audit re-checks dependencies, but the ordinary warning is reported once.
  assert_eq!(text.matches("arg 1 expects type `:string`").count(), 1, "{text}");
}

#[test]
fn referred_union_short_name_is_the_declared_type() {
  // `Tree` imported with `:refer` names `app.model/Tree` in decoder targets,
  // schemas and body hints alike (#2577).
  let source = fs::read_to_string("tests/fixtures/referred-union-name.cirru").unwrap();
  let default_check = check_default_edn(&source);
  assert!(default_check.is_ok(), "--check-only:\n{}", format_check_diagnostics(&default_check));
  let all_defs_check = check_all_defs_edn(&source);
  assert!(
    all_defs_check.is_ok(),
    "--check-only --all-defs:\n{}",
    format_check_diagnostics(&all_defs_check)
  );
}

#[test]
fn recursive_union_relation_terminates() {
  // #2687: relating two recursive unions used to recurse through their
  // members until the stack overflowed. The pair in progress is now assumed
  // to hold, so the check finishes and real mismatches are still reported.
  let source = fs::read_to_string("tests/fixtures/recursive-union-relation.cirru").unwrap();
  let outcome = check_all_defs_edn(&source);
  let diag = format_check_diagnostics(&outcome);
  assert!(!outcome.is_ok(), "only `narrow` should fail:\n{diag}");
  assert_def_passed(&outcome, "demo.main", "accept");
  assert_def_passed(&outcome, "demo.main", "accept-mutual");
  assert_def_failed(&outcome, "demo.main", "narrow");
}

#[test]
fn list_insertions_reject_a_known_incompatible_item() {
  for expression in [
    "append ([] 1) |text",
    "prepend ([] 1) |text",
    "&list:append ([] 1) |text",
    "&list:prepend ([] 1) |text",
    "([] 1) .append |text",
  ] {
    let outcome = check_snippet(expression);
    let stderr = format_check_diagnostics(&outcome);
    assert!(!outcome.is_ok(), "accepted {expression}");
    assert!(
      stderr.contains("E_FN_ARG_TYPE_MISMATCH") && stderr.contains("arg 2 expects type `:number`, but got `:string`"),
      "{expression}: {stderr}"
    );
  }
}

#[test]
fn later_union_argument_widens_generic_binding() {
  // #2608: a later `Map Tag Scalar` sets the shared variable to the union,
  // so a narrower first literal is accepted in either argument order.
  let directory = TestDirectory::create();
  let snapshot = directory.snapshot();
  fs::copy("calcit/add.cirru", &snapshot).expect("minimal snapshot fixture should copy");
  mutate_snapshot_edn_file(&snapshot, |root| {
    set_edn_def(root, "app.main", "Scalar", "quote $ defunion Scalar Number String", false);
    set_edn_def(
      root,
      "app.main",
      "merge-maps",
      "quote $ defn merge-maps (left right) (fn-type $ Fn (Map Tag V) (Map Tag V) (-> (Map Tag V)) (:generics V)) (&merge left right)",
      false,
    );
    set_edn_schema(
      root,
      "app.main",
      "merge-maps",
      "quote $ Fn (Map Tag V) (Map Tag V) (-> (Map Tag V)) (:generics V)",
    );
    set_edn_def(
      root,
      "app.main",
      "same-ref",
      "quote $ defn same-ref (a b) (fn-type $ Fn (Ref V) (Ref V) (-> Bool) (:generics V)) (identical? a b)",
      false,
    );
    set_edn_schema(root, "app.main", "same-ref", "quote $ Fn (Ref V) (Ref V) (-> Bool) (:generics V)");
    set_edn_def(root, "app.main", "reload!", "quote $ defn reload! () &unit", true);
    set_edn_schema(root, "app.main", "reload!", "quote $ Fn (-> Unit)");
  });
  let body = |calls: &str| {
    format!(
      "quote $ defn main! () (fn-type $ Fn (-> Unit)) (let ((overrides $ assert-type ({{}} (:color |red)) (Map Tag app.main/Scalar)) (words $ assert-type ({{}} (:a |x)) (Map Tag String)) (r1 $ assert-type (ref 1) (Ref Number)) (r2 $ assert-type (ref 2) (Ref app.main/Scalar))) {calls} &unit)"
    )
  };
  let check = |calls: &str| {
    mutate_snapshot_edn_file(&snapshot, |root| {
      set_edn_def(root, "app.main", "main!", &body(calls), true);
      set_edn_schema(root, "app.main", "main!", "quote $ Fn (-> Unit)");
    });
    check_default_edn(&fs::read_to_string(&snapshot).unwrap())
  };

  for calls in [
    "(merge-maps ({} (:width 10)) overrides) (merge-maps overrides ({} (:width 10)))",
    "(&merge ({} (:width 10)) overrides) (&merge overrides ({} (:width 10)))",
  ] {
    let outcome = check(calls);
    assert!(outcome.is_ok(), "{calls}:\n{}", format_check_diagnostics(&outcome));
  }

  // Real mismatches and invariant references are still refused.
  for (calls, code, detail) in [
    ("(merge-maps ({} (:width 10)) words)", "E_FN_ARG_TYPE_MISMATCH", "map<tag, string>"),
    (
      "(&merge ({} (:width 10)) words)",
      "E_FN_ARG_TYPE_MISMATCH",
      "in call at app.main/main!",
    ),
    ("(same-ref r1 r2)", "E_FN_ARG_TYPE_MISMATCH", "ref<"),
  ] {
    let outcome = check(calls);
    let stderr = format_check_diagnostics(&outcome);
    assert!(!outcome.is_ok(), "{calls} must fail");
    assert!(stderr.contains(code) && stderr.contains(detail), "{calls} stderr:\n{stderr}");
  }
}

#[test]
fn set_difference_and_intersection_preserve_the_left_element_type() {
  for (proc, expected, disjoint, allows_disjoint_member_type) in [
    ("&difference", "(#{} 1)", "(#{} 1)", true),
    ("&set:intersection", "(#{} 2)", "(#{})", true),
    ("difference", "(#{} 1)", "(#{} 1)", false),
    ("intersection", "(#{} 2)", "(#{})", false),
  ] {
    let positive = if allows_disjoint_member_type {
      format!(
        "do (assert= {expected} ({proc} (#{{}} 1 2) (#{{}} 2 3))) \
         (assert= (#{{}}) ({proc} (#{{}}) (#{{}} 1))) \
         (assert= {disjoint} ({proc} (#{{}} 1) (#{{}}))) \
         (assert= {disjoint} (assert-type ({proc} (#{{}} 1) (#{{}} |text)) (Set Number)))",
      )
    } else {
      format!(
        "do (assert= {expected} ({proc} (#{{}} 1 2) (#{{}} 2 3))) \
         (assert= (#{{}}) ({proc} (#{{}}) (#{{}} 1))) \
         (assert= {disjoint} (assert-type ({proc} (#{{}} 1) (#{{}})) (Set Number)))",
      )
    };
    let pos_outcome = eval_snippet(&positive);
    assert!(pos_outcome.is_ok(), "{proc}:\n{}", format_eval_diagnostics(&pos_outcome));

    if !allows_disjoint_member_type {
      let mismatch = check_snippet(&format!("{proc} (#{{}} 1) (#{{}} |text)"));
      let stderr = format_check_diagnostics(&mismatch);
      assert!(!mismatch.is_ok(), "{proc} accepted mismatched Set element types");
      assert!(
        stderr.contains("E_FN_ARG_TYPE_MISMATCH") && stderr.contains("set<number>") && stderr.contains("set<string>"),
        "{stderr}"
      );
    }

    let output = check_snippet(&format!("{proc} (#{{}} 1) |text"));
    let stderr = format_check_diagnostics(&output);
    assert!(!output.is_ok(), "{proc} accepted a non-set operand");
    assert!(
      stderr.contains("MISMATCH") && stderr.contains("string") && stderr.contains("set"),
      "{stderr}"
    );
  }
}

#[test]
fn set_growth_procs_reject_mismatched_concrete_members() {
  for expression in ["&include (#{} 1) |x", "&union (#{} 1) (#{} |x)", "&union (#{} |x) (#{} 1)"] {
    let outcome = check_snippet(expression);
    let stderr = format_check_diagnostics(&outcome);
    assert!(!outcome.is_ok(), "{expression} must fail");
    assert!(
      stderr.contains("E_FN_ARG_TYPE_MISMATCH") && stderr.contains("number") && stderr.contains("string"),
      "{expression}: {stderr}"
    );
  }
}

#[test]
fn retired_trait_attachment_names_fail_with_removed_core_function() {
  for (proc, receiver) in [
    ("&struct-def:impl-traits", "S"),
    ("&enum-def:impl-traits", "E"),
    ("&struct:impl-traits", "(S :value 1)"),
    ("&enum:impl-traits", "(E :item)"),
    ("impl-traits", "S"),
  ] {
    let expression = format!("({proc} {receiver} implementation)");
    let source = format!(
      r#"{{}} (:package |app)
  :entries $ {{}}
    :default $ {{}} (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/main!) (:modules $ []) (:type-slots $ {{}})
  :files $ {{}}
    |app.main $ %{{}} :FileEntry
      :ns $ %{{}} :NsEntry (:doc |) (:code $ quote (ns app.main))
      :defs $ {{}}
        |Marker $ %{{}} :CodeEntry (:doc |) (:examples $ []) (:schema $ quote Trait)
          :code $ quote $ deftrait Marker
        |S $ %{{}} :CodeEntry (:doc |) (:examples $ []) (:schema $ quote StructDef)
          :code $ quote $ defstruct S (:value Number)
        |E $ %{{}} :CodeEntry (:doc |) (:examples $ []) (:schema $ quote EnumDef)
          :code $ quote $ defenum E (:item)
        |implementation $ %{{}} :CodeEntry (:doc |) (:examples $ []) (:schema $ quote Impl)
          :code $ quote $ defimpl S Marker
        |main! $ %{{}} :CodeEntry (:doc |) (:examples $ []) (:schema $ quote (Fn (-> Unit)))
          :code $ quote $ defn main! ()
            {expression}
            , &unit
"#
    );
    let outcome = check_default_edn(&source);
    let stderr = format_check_diagnostics(&outcome);
    assert!(!outcome.is_ok(), "{expression} must fail");
    assert!(
      stderr.contains("E_REMOVED_CORE_FUNCTION") && stderr.contains("0.48.0"),
      "{expression}: {stderr}"
    );
  }
}

#[test]
fn incremental_check_reports_snapshot_level_diagnostics() {
  let directory = TestDirectory::create();
  let snapshot = directory.snapshot();
  fs::copy("calcit/add.cirru", &snapshot).expect("minimal snapshot fixture should copy");
  // Outside the entry closure, so a warm cache stays warm after it changes.
  edit_definition(&snapshot, "spread", "quote $ defn spread (f) (f 1)", false);
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "schema",
        "app.main/spread",
        "--code",
        "quote $ Fn (Fn (& Number) (-> Number)) (-> Number)",
      ],
    ),
    "edit spread schema",
  );
  let output = run_calcit(&snapshot, &["--check-only", "--incremental"]);
  assert_success(&output, "cold incremental check");
  assert!(String::from_utf8_lossy(&output.stdout).contains("status=cold"));

  // 0.37.0 removed the bare `& T` rest spelling; the changed source misses the cache and fails to load.
  let source = fs::read_to_string(&snapshot).expect("snapshot should read");
  fs::write(&snapshot, source.replace("Fn (& Number) (-> Number)", "Fn & Number (-> Number)")).expect("snapshot should write");
  for run in ["first", "second"] {
    let output = run_calcit(&snapshot, &["--check-only", "--incremental"]);
    assert!(
      !output.status.success(),
      "{run} incremental check must reject the bare rest spelling"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
      stderr.contains("[E_LEGACY_SYNTAX]") && stderr.contains("bare `& T`"),
      "{run} stderr:\n{stderr}"
    );
  }
  assert_success(
    &run_calcit(&snapshot, &["edit", "format"]),
    "edit format migrates the rest spelling",
  );
  assert!(
    fs::read_to_string(&snapshot)
      .expect("snapshot should read")
      .contains("Fn (& Number) (-> Number)")
  );

  assert_success(
    &run_calcit(
      &snapshot,
      &["edit", "schema", "app.main/spread", "--code", "quote $ Fn Fn (-> Number)"],
    ),
    "edit spread schema to a bare Fn",
  );
  let output = run_calcit(&snapshot, &["--check-only", "--incremental"]);
  assert!(!output.status.success(), "--incremental must fail on a bare broad type");
  let stderr = String::from_utf8_lossy(&output.stderr);
  assert!(stderr.contains("[E_BROAD_TYPE] [Error]"), "stderr:\n{stderr}");
}

#[test]
fn string_type_slot_bindings_are_rejected_until_edit_format() {
  // 0.37.0 removed `:type-slots` bindings written as strings; `edit format` writes symbols.
  let directory = TestDirectory::create();
  let snapshot = directory.snapshot();
  fs::copy("calcit/add.cirru", &snapshot).expect("minimal snapshot fixture should copy");
  let content = fs::read_to_string(&snapshot).expect("snapshot should be readable");
  assert!(
    content.contains(":type-slots $ {}\n"),
    "fixture should have an empty type-slot map:\n{content}"
  );
  fs::write(
    &snapshot,
    content.replacen(":type-slots $ {}\n", ":type-slots $ {} (:payload |app.main/main!)\n", 1),
  )
  .expect("snapshot should be writable");

  let output = run_calcit(&snapshot, &["--check-only"]);
  assert!(!output.status.success(), "a string type-slot binding must fail to load");
  let stderr = String::from_utf8_lossy(&output.stderr);
  assert!(
    stderr.contains("[E_LEGACY_SYNTAX]") && stderr.contains("type slot `:payload` is bound with the string"),
    "stderr:\n{stderr}"
  );

  assert_success(
    &run_calcit(&snapshot, &["edit", "format"]),
    "edit format migrates the type-slot binding",
  );
  let content = fs::read_to_string(&snapshot).expect("snapshot should be readable");
  assert!(
    content.contains(":payload 'app.main/main!"),
    "edit format should write a symbol:\n{content}"
  );
}

#[test]
fn bare_union_assertion_rejects_a_nonmember() {
  let source = fs::read_to_string("calcit/test-union.cirru").expect("union fixture should read");
  let mut doc = cirru_edn::parse(&source).unwrap();
  set_edn_def(
    &mut doc,
    "test-union.main",
    "main!",
    "quote $ defn main! () (assert-type true test-union.main/CssValue) &unit",
    true,
  );
  set_edn_schema(&mut doc, "test-union.main", "main!", "quote $ Fn (-> Unit)");

  let outcome = check_default_edn_doc(&doc);
  let diag = format_check_diagnostics(&outcome);
  assert!(!outcome.is_ok(), "a String or Number union cannot contain Bool:\n{diag}");
  assert!(
    diag.contains("E_ASSERT_TYPE_MISMATCH") && diag.contains("CssValue") && diag.contains("bool"),
    "{diag}"
  );
}

#[test]
fn quoted_compound_types_are_rejected_until_edit_format() {
  // #2583: 0.37.0 rejects `quote $ <compound type>` in type-only positions at load,
  // tests included; `edit format` writes them bare.
  let directory = TestDirectory::create();
  let snapshot = directory.snapshot();
  fs::copy("calcit/add.cirru", &snapshot).expect("minimal snapshot fixture should copy");
  edit_definition(
    &snapshot,
    "xs",
    "quote $ defn xs () (fn-type $ Fn (-> (List Number))) (assert-type ([] 1) (List Number))",
    false,
  );
  set_schema(&snapshot, "xs", "quote $ Fn (-> (List Number))");
  let content = fs::read_to_string(&snapshot).expect("snapshot should be readable");
  let bare = "assert-type ([] 1) (List Number)";
  assert!(content.contains(bare), "edit should write the bare spelling:\n{content}");
  fs::write(&snapshot, content.replace(bare, "assert-type ([] 1) (quote (List Number))")).expect("snapshot should be writable");

  let output = run_calcit(&snapshot, &["--check-only"]);
  assert!(!output.status.success(), "a quoted compound type must fail to load");
  let stderr = String::from_utf8_lossy(&output.stderr);
  assert!(
    stderr.contains("[E_LEGACY_SYNTAX] app.main/xs quotes the compound type `quote $ List Number`")
      && stderr.contains("Write `List Number` instead"),
    "stderr:\n{stderr}"
  );

  assert_success(&run_calcit(&snapshot, &["edit", "format"]), "edit format");
  assert!(fs::read_to_string(&snapshot).expect("snapshot should be readable").contains(bare));
  assert_success(&run_calcit(&snapshot, &["--check-only"]), "check after edit format");
}

#[test]
fn dynamic_bound_type_slots_fail_the_check() {
  // 0.37.0: a type slot bound to `Dynamic` (or left unbound outside strict
  // project source) is an error, no longer the W_UNBOUND_TYPE_SLOT note.
  let directory = TestDirectory::create();
  let snapshot = directory.snapshot();
  fs::copy("calcit/add.cirru", &snapshot).expect("minimal snapshot fixture should copy");
  edit_definition(&snapshot, "slotted", "quote $ defn slotted (op) (println op)", false);
  set_schema(&snapshot, "slotted", "quote $ Fn *dispatch-op (-> Unit) (:features :io)");
  edit_definition(&snapshot, "main!", "quote $ defn main! () (slotted 1)", true);
  set_schema(&snapshot, "main!", "quote $ Fn (-> Unit) (:features :io)");
  assert_success(
    &run_calcit(&snapshot, &["config", "set-type-slot", "dispatch-op", ":dynamic"]),
    "bind the slot to Dynamic",
  );
  for args in [&["--check-only"][..], &["--check-only", "--incremental"][..], &[][..]] {
    let output = run_calcit(&snapshot, args);
    assert!(!output.status.success(), "{args:?} must fail on a Dynamic-bound slot");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
      stderr.contains("[E_UNBOUND_TYPE_SLOT] app.main/slotted uses type slot `*dispatch-op`")
        && stderr.contains("Found 1 use(s) of type slots")
        && !stderr.contains("W_UNBOUND_TYPE_SLOT"),
      "{args:?} stderr:\n{stderr}"
    );
  }
  // Code generation without the preflight and the scoped namespace check
  // must refuse the open slot too, and so must the test runner.
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "add-test",
        "app.main/slotted",
        "slot-use",
        "--input-format",
        "cirru",
        "--code",
        "quote $ slotted 1",
      ],
    ),
    "add a test that uses the slot",
  );
  for args in [
    &["test"][..],
    &["--no-proof-audit", "js"][..],
    &["ir"][..],
    &["--check-only", "--ns", "app.main"][..],
  ] {
    if args[0] == "--check-only" {
      assert_success(&run_calcit(&snapshot, &["config", "set", "target", "native"]), "set native target");
    }
    let output = run_calcit(&snapshot, args);
    let report = format!(
      "{}{}",
      String::from_utf8_lossy(&output.stdout),
      String::from_utf8_lossy(&output.stderr)
    );
    assert!(
      !output.status.success() && report.contains("uses type slot `*dispatch-op`"),
      "{args:?} must fail on a Dynamic-bound slot:\n{report}"
    );
  }
  assert_success(
    &run_calcit(&snapshot, &["edit", "def", "app.main/Op", "--code", "quote $ defenum Op (:ping)"]),
    "add a named slot type",
  );
  assert_success(
    &run_calcit(&snapshot, &["config", "set-type-slot", "dispatch-op", "app.main/Op"]),
    "bind the slot to a named type",
  );
  edit_definition(&snapshot, "main!", "quote $ defn main! () (slotted $ Op :ping)", true);
  assert_success(&run_calcit(&snapshot, &["--check-only"]), "check with a named slot binding");
}

#[test]
fn bare_broad_types_fail_the_check_and_block_dependents() {
  let directory = TestDirectory::create();
  let snapshot = directory.snapshot();
  fs::copy("calcit/add.cirru", &snapshot).expect("minimal snapshot fixture should copy");
  assert_success(
    &run_calcit(&snapshot, &["config", "set", "feature-policy.dynamic", "allow"]),
    "allow broad Dynamic return in broad-types blocking fixture",
  );
  edit_definition(&snapshot, "broad", "quote $ defn broad (f) (f 1)", false);
  edit_definition(&snapshot, "user", "quote $ defn user () $ broad inc", false);
  edit_definition(&snapshot, "main!", "quote $ defn main! () $ do (user) &unit", true);
  edit_definition(&snapshot, "reload!", "quote $ defn reload! () &unit", true);
  let set_broad_schema = |schema: &str| {
    assert_success(
      &run_calcit(&snapshot, &["edit", "schema", "app.main/broad", "--code", schema]),
      "edit broad schema",
    );
  };
  set_broad_schema("quote $ Fn Fn (-> Dynamic)");
  edit_schema(&snapshot, "user", "Dynamic");
  edit_schema(&snapshot, "main!", "Unit");
  edit_schema(&snapshot, "reload!", "Unit");

  // Fail-fast check and the run preflight both refuse the bare `Fn`.
  for args in [&["--check-only"][..], &[][..]] {
    let output = run_calcit(&snapshot, args);
    assert!(!output.status.success(), "{args:?} must fail on a bare broad type");
    assert!(
      String::from_utf8_lossy(&output.stderr).contains("[E_BROAD_TYPE] [Error]"),
      "{args:?} stderr:\n{}",
      String::from_utf8_lossy(&output.stderr)
    );
  }

  let output = run_calcit(&snapshot, &["--check-only", "--keep-going", "--format", "json"]);
  assert!(!output.status.success(), "the strict check must fail");
  let report: serde_json::Value = serde_json::from_slice(&output.stdout).expect("stdout should contain one JSON envelope");
  let by_name = report["data"]["definitions"]
    .as_array()
    .expect("definitions should be an array")
    .iter()
    .map(|item| (item["definition"].as_str().expect("definition should be text"), item))
    .collect::<std::collections::HashMap<_, _>>();
  assert_eq!(by_name["app.main/broad"]["status"], "failed");
  assert_eq!(by_name["app.main/broad"]["diagnostics"][0]["code"], "E_BROAD_TYPE");
  assert_eq!(by_name["app.main/broad"]["diagnostics"][0]["severity"], "error");
  assert_eq!(by_name["app.main/user"]["status"], "blocked");
  assert_eq!(by_name["app.main/user"]["blocked_by"], serde_json::json!(["app.main/broad"]));
  assert_eq!(by_name["app.main/main!"]["status"], "blocked");
  assert_eq!(by_name["app.main/main!"]["blocked_by"], serde_json::json!(["app.main/user"]));
  assert_eq!(by_name["app.main/reload!"]["status"], "passed");

  // `AnyFn` is the same type, written on purpose with a reviewed reason (#2635).
  set_broad_schema("quote $ Fn AnyFn (-> Dynamic) (:open :reflect)");
  assert_success(&run_calcit(&snapshot, &["--check-only"]), "AnyFn check");
  assert_success(
    &run_calcit(&snapshot, &["--check-only", "--keep-going", "--format", "json"]),
    "AnyFn strict check",
  );

  // Without the reason the open family is an error since 0.39.0 (#2635).
  set_broad_schema("quote $ Fn AnyFn (-> Dynamic)");
  let output = run_calcit(&snapshot, &["--check-only"]);
  assert!(!output.status.success(), "an unreasoned AnyFn must fail the check");
  let stderr = String::from_utf8_lossy(&output.stderr);
  assert!(stderr.contains("[E_BROAD_TYPE] [Error]"), "stderr:\n{stderr}");
  let output = run_calcit(&snapshot, &["--check-only", "--keep-going", "--format", "json"]);
  assert!(!output.status.success(), "an unreasoned AnyFn must fail the strict check");
  let report: serde_json::Value = serde_json::from_slice(&output.stdout).expect("strict check json");
  let results = report["data"]["definitions"].as_array().expect("strict check definitions");
  let broad = results
    .iter()
    .find(|row| row["definition"] == "app.main/broad")
    .expect("broad definition row");
  assert_eq!(broad["status"], "failed");
  assert_eq!(broad["diagnostics"][0]["code"], "E_BROAD_TYPE");
}

#[test]
fn lambdas_in_return_position_and_bound_once_take_the_expected_callable_type() {
  // #2637: the declared `Fn` result types a lambda written as the last body
  // form (through `let` bodies and `if` branches), and a lambda bound once by
  // `let` takes the callback type of its only use. `dup-macro` passes that
  // use to a macro that copies it into both `if` branches.
  let directory = TestDirectory::create();
  let snapshot = directory.snapshot();
  fs::copy("tests/fixtures/contextual-lambda-positions.cirru", &snapshot).unwrap();
  let ok = check_default_edn(&fs::read_to_string(&snapshot).unwrap());
  assert!(
    ok.is_ok(),
    "inferred lambdas check without hints:\n{}",
    format_check_diagnostics(&ok)
  );
  let run = run_calcit(&snapshot, &[]);
  assert_success(&run, "inferred lambdas run");
  assert!(
    String::from_utf8_lossy(&run.stdout).contains("3 abc? 0 ([] \"|abc!\") 1 3 ([] \"|abc!\")"),
    "{}",
    String::from_utf8_lossy(&run.stdout)
  );

  // The same positions with a body that cannot accept `Task` now fail, which
  // shows each parameter is typed rather than left open.
  let mismatch_source = fs::read_to_string("tests/fixtures/contextual-lambda-mismatch.cirru").unwrap();
  let check = check_default_edn(&mismatch_source);
  assert!(!check.is_ok(), "typed parameters reject `&+` on a Task");
  let report = format_check_diagnostics(&check);
  // `hint-after` returns the lambda before a trailing `hint-fn`;
  // `called-once` receives the Task parameter of its direct call.
  for def in [
    "tail-lambda",
    "let-tail",
    "if-tail",
    "bound-once",
    "bound-returned",
    "hint-after",
    "called-once",
  ] {
    assert!(
      report.contains(&format!("got `'demo.main/Task` in call at demo.main/{def}")),
      "{def} should see a Task parameter:\n{report}"
    );
  }
}

#[test]
fn public_predicates_reject_proven_receiver_key_and_result_mismatches_at_the_call() {
  let content = fs::read_to_string("calcit/test-traits.cirru").unwrap();
  let mut doc = cirru_edn::parse(&content).unwrap();
  let target = "test-traits.main/test-qualified-contains-boundary";
  set_edn_default_entry_fns(&mut doc, target, target);

  for (expr, code) in [
    ("empty? 42", "E_UNKNOWN_METHOD"),
    ("contains? 42 :x", "E_UNKNOWN_METHOD"),
    ("let ((pred empty?)) (pred 42)", "E_UNKNOWN_METHOD"),
    ("let ((pred contains?)) (pred 42 :key)", "E_UNKNOWN_METHOD"),
    ("empty? (dyn:box 42 Debug)", "E_UNKNOWN_METHOD"),
    ("contains? (dyn:box 42 Debug) 0", "E_UNKNOWN_METHOD"),
    (
      "contains? (dyn:box (ContainsBox :value :real) CustomContains) 42",
      "E_FN_ARG_TYPE_MISMATCH",
    ),
    (
      "let ((p (fn (x) (fn-type (Fn FfiResource (-> Bool))) (empty? x)))) true",
      "E_UNKNOWN_METHOD",
    ),
    ("empty? & ([] 42)", "E_UNKNOWN_METHOD"),
    ("contains? & ([] 42 :x)", "E_UNKNOWN_METHOD"),
    ("contains? & ([] ([] 1) :bad)", "E_FN_ARG_TYPE_MISMATCH"),
    ("empty? &unit", "E_UNKNOWN_METHOD"),
    ("contains? &unit 0", "E_UNKNOWN_METHOD"),
    ("contains? ([] 1 2) :bad", "E_FN_ARG_TYPE_MISMATCH"),
    ("contains? |text :bad", "E_FN_ARG_TYPE_MISMATCH"),
    ("contains? ({} (:key 1)) 1", "E_FN_ARG_TYPE_MISMATCH"),
    ("contains? (#{} :key) 1", "E_FN_ARG_TYPE_MISMATCH"),
    ("contains? (TagKeyProbe :item :real) 0", "E_FN_ARG_TYPE_MISMATCH"),
    ("contains? (ContainsBox :value :real) 42", "E_FN_ARG_TYPE_MISMATCH"),
    ("contains? (ContainsProbe :item 1) 0", "E_FN_RETURN_TYPE_MISMATCH"),
    ("empty? (EmptyProbe :item 1)", "E_FN_RETURN_TYPE_MISMATCH"),
  ] {
    let form = format!("quote $ defn test-qualified-contains-boundary () $ {expr}");
    set_edn_def(&mut doc, "test-traits.main", "test-qualified-contains-boundary", &form, true);
    let outcome = check_default_edn_doc(&doc);
    let diag = format_check_diagnostics(&outcome);
    assert!(!outcome.is_ok(), "{expr}");
    let matched = outcome
      .warnings
      .iter()
      .chain(outcome.blocking_advisories.iter())
      .find(|w| w.location().ns.as_ref() == "test-traits.main" && w.location().def.as_ref() == "test-qualified-contains-boundary")
      .map(|w| (w.code().map(ToOwned::to_owned), w.location().coord.first().copied()))
      .or_else(|| {
        outcome
          .error
          .as_ref()
          .map(|e| (e.code.clone(), e.location.as_ref().and_then(|loc| loc.coord.first().copied())))
      })
      .unwrap_or_else(|| panic!("{expr}: missing diagnostic for {target}:\n{diag}"));
    assert_eq!(matched.0.as_deref(), Some(code), "{expr}:\n{diag}");
    assert_eq!(matched.1, Some(3), "{expr}:\n{diag}");
  }
  // User variadic `& probes` in a trait impl is rejected at compile time (0.65.0).
  for (name, code) in [
    (
      "CustomContains",
      "deftrait CustomContains $ .contains? $ Fn Self (& Number) (-> Bool)",
    ),
    (
      "ContainsBoxImpl",
      "defimpl ContainsBox CustomContains $ .contains? $ fn (self & probes) true",
    ),
  ] {
    set_edn_def(&mut doc, "test-traits.main", name, &format!("quote $ {code}"), true);
  }
  let form = "quote $ defn test-qualified-contains-boundary () $ contains? (ContainsBox :value :real) 42";
  set_edn_def(&mut doc, "test-traits.main", "test-qualified-contains-boundary", form, true);
  let outcome = check_default_edn_doc(&doc);
  let diag = format_check_diagnostics(&outcome);
  assert!(
    !outcome.is_ok() && diag.contains("E_REMOVED_SYNTAX"),
    "user variadic trait impl must fail with E_REMOVED_SYNTAX:\n{diag}"
  );
}

#[test]
fn predicate_constraints_carry_through_generic_wrappers_higher_order_calls_and_custom_containers() {
  let content = fs::read_to_string("calcit/test-traits.cirru").unwrap();
  let mut doc = cirru_edn::parse(&content).unwrap();

  set_edn_def(
    &mut doc,
    "test-traits.main",
    "KeyBag",
    "quote $ defstruct KeyBag (:tag Tag) (:size Number) (:impls ContainsKey EmptyCheck)",
    false,
  );
  set_edn_def(
    &mut doc,
    "test-traits.main",
    "KeyBagContainsImpl",
    "quote $ defimpl KeyBag ContainsKey (:types (Key Tag)) $ .contains? $ fn (self k) (fn-type $ Fn KeyBag Tag (-> Bool)) (&= (:tag self) k)",
    false,
  );
  set_edn_def(
    &mut doc,
    "test-traits.main",
    "KeyBagEmptyImpl",
    "quote $ defimpl KeyBag EmptyCheck $ .empty? $ fn (self) (fn-type $ Fn KeyBag (-> Bool)) (&= 0 (:size self))",
    false,
  );
  set_edn_def(
    &mut doc,
    "test-traits.main",
    "wrap-empty",
    "quote $ defn wrap-empty (x) (fn-type $ Fn T (-> Bool) (:generics T) (:where $ T EmptyCheck)) (empty? x)",
    false,
  );
  set_edn_schema(
    &mut doc,
    "test-traits.main",
    "wrap-empty",
    "quote $ Fn T (-> Bool) (:generics T) (:where $ T EmptyCheck)",
  );
  set_edn_def(
    &mut doc,
    "test-traits.main",
    "wrap-contains",
    "quote $ defn wrap-contains (x k) (fn-type $ Fn T T::Key (-> Bool) (:generics T) (:where $ T ContainsKey)) (contains? x k)",
    false,
  );
  set_edn_schema(
    &mut doc,
    "test-traits.main",
    "wrap-contains",
    "quote $ Fn T T::Key (-> Bool) (:generics T) (:where $ T ContainsKey)",
  );
  set_edn_def(
    &mut doc,
    "test-traits.main",
    "apply-pred-1",
    "quote $ defn apply-pred-1 (p x) (fn-type $ Fn (Fn T (-> Bool)) T (-> Bool) (:generics T)) (p x)",
    false,
  );
  set_edn_schema(
    &mut doc,
    "test-traits.main",
    "apply-pred-1",
    "quote $ Fn (Fn T (-> Bool)) T (-> Bool) (:generics T)",
  );
  set_edn_def(
    &mut doc,
    "test-traits.main",
    "apply-pred-2",
    "quote $ defn apply-pred-2 (p x k) (fn-type $ Fn (Fn T K (-> Bool)) T K (-> Bool) (:generics T K)) (p x k)",
    false,
  );
  set_edn_schema(
    &mut doc,
    "test-traits.main",
    "apply-pred-2",
    "quote $ Fn (Fn T K (-> Bool)) T K (-> Bool) (:generics T K)",
  );
  set_edn_def(
    &mut doc,
    "test-traits.main",
    "emptyable-only-wrapper",
    "quote $ defn emptyable-only-wrapper (x) (fn-type $ Fn T (-> Bool) (:generics T) (:where $ T Emptyable)) (empty? x)",
    false,
  );
  set_edn_schema(
    &mut doc,
    "test-traits.main",
    "emptyable-only-wrapper",
    "quote $ Fn T (-> Bool) (:generics T) (:where $ T Emptyable)",
  );

  // Positive: custom container implementing ContainsKey + EmptyCheck works directly and via constrained wrappers.
  let target = "test-traits.main/test-qualified-contains-boundary";
  set_edn_default_entry_fns(&mut doc, target, target);
  set_edn_def(
    &mut doc,
    "test-traits.main",
    "test-qualified-contains-boundary",
    "quote $ defn test-qualified-contains-boundary () (let ((bag (KeyBag :tag :ready :size 0))) (and (wrap-empty bag) (wrap-contains bag :ready) (not (wrap-contains bag :done)) (wrap-empty ([])) (wrap-contains ([] 1 2) 1) (wrap-contains |abc 0) (wrap-contains ({} (:k 1)) :k) (wrap-contains (#{} :x) :x)))",
    true,
  );
  let pos = check_default_edn_doc(&doc);
  assert!(
    pos.is_ok(),
    "positive wrapper/custom container check failed:\n{}",
    format_check_diagnostics(&pos)
  );

  // Negative: wrong keys through wrapper, higher-order calls, unconstrained wrappers, and Emptyable != EmptyCheck.
  for (expr, expected_code) in [
    ("wrap-contains (KeyBag :tag :ready :size 0) 42", "E_FN_ARG_TYPE_MISMATCH"),
    ("wrap-contains ([] 1 2) :bad", "E_FN_ARG_TYPE_MISMATCH"),
    ("wrap-contains |abc :bad", "E_FN_ARG_TYPE_MISMATCH"),
    ("wrap-contains ({} (:k 1)) 42", "E_FN_ARG_TYPE_MISMATCH"),
    ("wrap-contains (#{} :x) 42", "E_FN_ARG_TYPE_MISMATCH"),
    ("wrap-empty 42", "E_GENERIC_WHERE_BOUND_MISMATCH"),
    ("wrap-contains 42 :k", "E_GENERIC_WHERE_BOUND_MISMATCH"),
    ("apply-pred-1 empty? 42", "E_FN_ARG_TYPE_MISMATCH"),
    ("apply-pred-2 contains? 42 :a", "E_FN_ARG_TYPE_MISMATCH"),
    ("apply-pred-2 contains? ([] 1) :bad", "E_FN_ARG_TYPE_MISMATCH"),
    ("map ([] 42) empty?", "E_FN_ARG_TYPE_MISMATCH"),
  ] {
    let form = format!("quote $ defn test-qualified-contains-boundary () $ {expr}");
    set_edn_def(&mut doc, "test-traits.main", "test-qualified-contains-boundary", &form, true);
    let outcome = check_default_edn_doc(&doc);
    let diag = format_check_diagnostics(&outcome);
    assert!(!outcome.is_ok(), "{expr} should fail type checking");
    assert!(
      diag.contains(expected_code),
      "{expr}: expected diagnostic `{expected_code}`, got:\n{diag}"
    );
  }

  // Negative: unconstrained generic wrappers and Emptyable-only wrappers must be rejected at definition site.
  for (name, form) in [
    (
      "bad-wrap-empty",
      "quote $ defn bad-wrap-empty (x) (fn-type $ Fn T (-> Bool) (:generics T)) (empty? x)",
    ),
    (
      "bad-wrap-contains",
      "quote $ defn bad-wrap-contains (x k) (fn-type $ Fn T K (-> Bool) (:generics T K)) (contains? x k)",
    ),
    (
      "emptyable-only-wrapper",
      "quote $ defn emptyable-only-wrapper (x) (fn-type $ Fn T (-> Bool) (:generics T) (:where $ T Emptyable)) (empty? x)",
    ),
  ] {
    set_edn_def(&mut doc, "test-traits.main", name, form, true);
    let target = format!("test-traits.main/{name}");
    set_edn_default_entry_fns(&mut doc, &target, &target);
    let outcome = check_default_edn_doc(&doc);
    let diag = format_check_diagnostics(&outcome);
    assert!(!outcome.is_ok(), "{name} should fail without EmptyCheck/ContainsKey bound");
    assert!(
      diag.contains("E_GENERIC_WHERE_BOUND_MISMATCH"),
      "{name}: expected E_GENERIC_WHERE_BOUND_MISMATCH, got:\n{diag}"
    );
  }
}

#[test]
fn traversal_and_predicate_receivers_reject_closed_unsupported_inputs_and_preserve_open_boundaries() {
  let content = fs::read_to_string("calcit/test-traits.cirru").unwrap();
  let mut doc = cirru_edn::parse(&content).unwrap();
  set_edn_default_entry_feature_policy(&mut doc, "dynamic", "allow");
  set_edn_def(
    &mut doc,
    "test-traits.main",
    "ClosedScalar",
    "quote $ defunion ClosedScalar Number Bool",
    false,
  );
  set_edn_def(
    &mut doc,
    "test-traits.main",
    "MixedCollection",
    "quote $ defunion MixedCollection Number (List Number)",
    false,
  );
  let target = "test-traits.main/test-qualified-contains-boundary";
  set_edn_default_entry_fns(&mut doc, target, target);
  for (expr, code) in [
    ("any? 42 (fn (x) true)", "E_FN_ARG_TYPE_MISMATCH"),
    ("every? 42 (fn (x) true)", "E_FN_ARG_TYPE_MISMATCH"),
    ("each 42 (fn (x) &unit)", "E_FN_ARG_TYPE_MISMATCH"),
    ("filter 42 (fn (x) true)", "E_GENERIC_WHERE_BOUND_MISMATCH"),
    ("includes? 42 :x", "E_FN_ARG_TYPE_MISMATCH"),
    ("any? |text (fn (x) true)", "E_FN_ARG_TYPE_MISMATCH"),
    ("every? |text (fn (x) true)", "E_FN_ARG_TYPE_MISMATCH"),
    ("each |text (fn (x) &unit)", "E_FN_ARG_TYPE_MISMATCH"),
    ("filter |text (fn (x) true)", "E_GENERIC_WHERE_BOUND_MISMATCH"),
    ("includes? |text 1", "E_FN_ARG_TYPE_MISMATCH"),
    ("any? &unit (fn (x) true)", "E_FN_ARG_TYPE_MISMATCH"),
    ("every? &unit (fn (x) true)", "E_FN_ARG_TYPE_MISMATCH"),
    ("each &unit (fn (x) &unit)", "E_FN_ARG_TYPE_MISMATCH"),
    ("filter &unit (fn (x) true)", "E_GENERIC_WHERE_BOUND_MISMATCH"),
    ("includes? &unit :x", "E_FN_ARG_TYPE_MISMATCH"),
    ("any? (Person0 :name |Ada) (fn (x) true)", "E_FN_ARG_TYPE_MISMATCH"),
    ("every? (Some 1) (fn (x) true)", "E_FN_ARG_TYPE_MISMATCH"),
    ("each (Some 1) (fn (x) &unit)", "E_FN_ARG_TYPE_MISMATCH"),
    ("filter (Person0 :name |Ada) (fn (x) true)", "E_GENERIC_WHERE_BOUND_MISMATCH"),
    ("includes? (Person0 :name |Ada) :Ada", "E_FN_ARG_TYPE_MISMATCH"),
    ("filter (Some 1) (fn (x) true)", "E_GENERIC_WHERE_BOUND_MISMATCH"),
    ("includes? (Some 1) 1", "E_FN_ARG_TYPE_MISMATCH"),
    ("any? (dyn:box ([] 1) Debug) (fn (x) true)", "E_FN_ARG_TYPE_MISMATCH"),
    ("filter (dyn:box 42 Debug) (fn (x) true)", "E_GENERIC_WHERE_BOUND_MISMATCH"),
    ("includes? (dyn:box 42 Debug) :x", "E_FN_ARG_TYPE_MISMATCH"),
    (
      "let ((p (fn (x) (fn-type (Fn FfiResource (-> Bool))) (any? x (fn (_y) true))))) true",
      "E_FN_ARG_TYPE_MISMATCH",
    ),
    (
      "let ((p (fn (x) (fn-type (Fn FfiResource (-> Dynamic))) (filter x (fn (_y) true))))) true",
      "E_GENERIC_WHERE_BOUND_MISMATCH",
    ),
    (
      "let ((p (fn (x) (fn-type (Fn FfiResource (-> Bool))) (includes? x :k)))) true",
      "E_FN_ARG_TYPE_MISMATCH",
    ),
    ("let ((pred any?)) (pred 42 (fn (x) true))", "E_FN_ARG_TYPE_MISMATCH"),
    ("let ((pred every?)) (pred 42 (fn (x) true))", "E_FN_ARG_TYPE_MISMATCH"),
    ("let ((pred each)) (pred 42 (fn (x) &unit))", "E_FN_ARG_TYPE_MISMATCH"),
    ("let ((pred filter)) (pred 42 (fn (x) true))", "E_GENERIC_WHERE_BOUND_MISMATCH"),
    ("let ((pred includes?)) (pred 42 :x)", "E_FN_ARG_TYPE_MISMATCH"),
    ("any? & ([] 42 (fn (x) true))", "E_FN_ARG_TYPE_MISMATCH"),
    ("filter & ([] 42 (fn (x) true))", "E_GENERIC_WHERE_BOUND_MISMATCH"),
    ("includes? & ([] 42 :x)", "E_FN_ARG_TYPE_MISMATCH"),
    ("any? & ([] ([] 1 2) inc)", "E_FN_ARG_TYPE_MISMATCH"),
    ("every? & ([] ([] 1 2) inc)", "E_FN_ARG_TYPE_MISMATCH"),
    (
      "each & ([] ([] 1 2) (fn (s) (fn-type (Fn String (-> Number))) 1))",
      "E_FN_ARG_TYPE_MISMATCH",
    ),
    (
      "let ((p (fn (x) (fn-type (Fn ClosedScalar (-> Bool))) (any? x (fn (_y) true))))) true",
      "E_FN_ARG_TYPE_MISMATCH",
    ),
    (
      "let ((p (fn (x) (fn-type (Fn MixedCollection (-> Bool))) (any? x (fn (_y) true))))) true",
      "E_GENERIC_WHERE_BOUND_MISMATCH",
    ),
    (
      "let ((p (fn (x) (fn-type (Fn (JsNullish (List Number)) (-> Bool))) (any? x (fn (_y) true))))) true",
      "E_GENERIC_WHERE_BOUND_MISMATCH",
    ),
    (
      "let ((p (fn (x) (fn-type (Fn ClosedScalar (-> Dynamic))) (filter x (fn (_y) true))))) true",
      "E_GENERIC_WHERE_BOUND_MISMATCH",
    ),
    (
      "let ((p (fn (x) (fn-type (Fn MixedCollection (-> Dynamic))) (filter x (fn (_y) true))))) true",
      "E_GENERIC_WHERE_BOUND_MISMATCH",
    ),
    (
      "let ((p (fn (x) (fn-type (Fn (JsNullish (List Number)) (-> Dynamic))) (filter x (fn (_y) true))))) true",
      "E_GENERIC_WHERE_BOUND_MISMATCH",
    ),
    (
      "let ((p (fn (x) (fn-type (Fn ClosedScalar (-> Bool))) (includes? x :k)))) true",
      "E_FN_ARG_TYPE_MISMATCH",
    ),
    (
      "let ((p (fn (x) (fn-type (Fn MixedCollection (-> Bool))) (includes? x 1)))) true",
      "E_FN_ARG_TYPE_MISMATCH",
    ),
    (
      "let ((p (fn (x) (fn-type (Fn (JsNullish (List Number)) (-> Bool))) (includes? x 1)))) true",
      "E_FN_ARG_TYPE_MISMATCH",
    ),
    (
      "let ((p (fn (x) (fn-type (Fn (JsNullish Number) (-> Bool))) (any? x (fn (_y) true))))) true",
      "E_FN_ARG_TYPE_MISMATCH",
    ),
    (
      "let ((p (fn (x) (fn-type (Fn (JsNullish Number) (-> Dynamic))) (filter x (fn (_y) true))))) true",
      "E_GENERIC_WHERE_BOUND_MISMATCH",
    ),
    (
      "let ((p (fn (x) (fn-type (Fn (JsNullish Number) (-> Bool))) (includes? x :k)))) true",
      "E_FN_ARG_TYPE_MISMATCH",
    ),
    ("filter (FilterBox :items ([] 1 2)) inc", "E_FN_ARG_TYPE_MISMATCH"),
    (
      "filter (dyn:box (FilterBox :items ([] 1 2)) CustomFilter) inc",
      "E_FN_ARG_TYPE_MISMATCH",
    ),
    ("includes? (IncludesBox :value :real) 42", "E_FN_ARG_TYPE_MISMATCH"),
    ("includes? (IncludesProbe :item 1) 0", "E_FN_ARG_TYPE_MISMATCH"),
    ("any? ([] 1 2) inc", "E_FN_ARG_TYPE_MISMATCH"),
    ("every? (&{} :a 1) inc", "E_FN_ARG_TYPE_MISMATCH"),
    ("each ([] |a |b) inc", "E_FN_ARG_TYPE_MISMATCH"),
    ("filter ([] 1 2) inc", "E_FN_ARG_TYPE_MISMATCH"),
    ("includes? ([] 1 2) :bad", "E_FN_ARG_TYPE_MISMATCH"),
  ] {
    let form = format!("quote $ defn test-qualified-contains-boundary () $ {expr}");
    set_edn_def(&mut doc, "test-traits.main", "test-qualified-contains-boundary", &form, true);
    let outcome = check_default_edn_doc(&doc);
    let diag = format_check_diagnostics(&outcome);
    assert!(!outcome.is_ok(), "{expr}");
    let matched = outcome
      .warnings
      .iter()
      .chain(outcome.blocking_advisories.iter())
      .find(|w| w.location().ns.as_ref() == "test-traits.main" && w.location().def.as_ref() == "test-qualified-contains-boundary")
      .map(|w| (w.code().map(ToOwned::to_owned), w.location().coord.first().copied()))
      .or_else(|| {
        outcome
          .error
          .as_ref()
          .map(|e| (e.code.clone(), e.location.as_ref().and_then(|loc| loc.coord.first().copied())))
      })
      .unwrap_or_else(|| panic!("{expr}: missing diagnostic for {target}:\n{diag}"));
    assert_eq!(matched.0.as_deref(), Some(code), "{expr}:\n{diag}");
    assert_eq!(matched.1, Some(3), "{expr}:\n{diag}");
  }

  // Positive contracts remain accepted.
  for expr in [
    "any? ([]) (fn (_x) true)",
    "every? ([]) (fn (_x) false)",
    "includes? |abc |b",
    "let ((filtered (filter (SelfFilterBox :items ([] 1 2 3)) (fn (n) (> n 1))))) (= (SelfFilterBox :items ([] 2 3)) filtered)",
    "let ((pred filter) (filtered (pred (SelfFilterBox :items ([] 1 2 3)) (fn (n) (> n 1))))) (= ([] 2 3) (:items filtered))",
    "includes? (IncludesBox :value :real) :real",
  ] {
    let form = format!("quote $ defn test-qualified-contains-boundary () $ {expr}");
    set_edn_def(&mut doc, "test-traits.main", "test-qualified-contains-boundary", &form, true);
    let outcome = check_default_edn_doc(&doc);
    assert!(outcome.is_ok(), "{expr}:\n{}", format_check_diagnostics(&outcome));
  }
}

#[test]
fn a_single_local_call_uses_positional_evidence_without_assuming_its_result() {
  let directory = TestDirectory::create();
  let snapshot = directory.snapshot();
  fs::copy("tests/fixtures/contextual-lambda-positions.cirru", &snapshot).unwrap();
  let target = "demo.main/direct-call";
  assert_success(&run_calcit(&snapshot, &["--check-only", "--all-defs"]), "strict direct call");
  assert_success(&run_calcit(&snapshot, &["test", target, "--require-match"]), "direct call result");
  for path in ["3.1.0.1.1.0", "3.1.0.1.2.1", "3.2"] {
    let query = run_calcit(&snapshot, &["query", "type-at", target, "--path", path, "--format", "json"]);
    assert_success(&query, "direct call type evidence");
    let report: serde_json::Value = serde_json::from_slice(&query.stdout).unwrap();
    assert_eq!(report["data"]["inferred_type"], "Number", "{path}: {report}");
    assert_eq!(report["data"]["confidence"], "exact", "{path}: {report}");
  }

  for (body, code) in [
    ("let ((f (fn (v) (&+ v 1)))) (f |bad)", "E_FN_ARG_TYPE_MISMATCH"),
    ("let ((f (fn (v) v))) (f |bad)", "E_FN_RETURN_TYPE_MISMATCH"),
    ("let ((f (fn (v) (&+ v 1)))) (f 41) (f |bad)", "E_FN_ARG_TYPE_MISMATCH"),
    (
      "let ((f (fn (v) (fn-type (Fn Number (-> Number))) v))) (f |bad)",
      "E_FN_ARG_TYPE_MISMATCH",
    ),
    ("let ((f (fn (v) (&+ v 1))) (fs ([] f))) 42", "E_CALL_ARGUMENT_UNPROVEN"),
    (
      "let ((f (fn (v) (&+ v 1)))) (f (assert-type 41 Dynamic))",
      "E_CALL_ARGUMENT_UNPROVEN",
    ),
  ] {
    let form = format!("quote $ defn direct-call () $ {body}");
    assert_success(
      &run_calcit(&snapshot, &["edit", "def", target, "--overwrite", "--code", &form]),
      "edit negative case",
    );
    let rejected = run_calcit(&snapshot, &["--check-only", "--all-defs", "--format", "json"]);
    assert!(!rejected.status.success(), "{body} must fail");
    let report: serde_json::Value = serde_json::from_slice(&rejected.stdout).unwrap();
    let row = report["data"]["definitions"]
      .as_array()
      .unwrap()
      .iter()
      .find(|row| row["definition"] == target)
      .unwrap();
    assert_eq!(row["diagnostics"][0]["code"], code, "{body}: {row}");
  }
  assert_success(
    &run_calcit(&snapshot, &["config", "set", "feature-policy.dynamic", "allow"]),
    "allow polymorphic macro-duplicated unhinted fn in call-twice test",
  );
  // A macro can duplicate one value use into calls with different arguments.
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "def",
        "demo.main/call-twice",
        "--code",
        "quote $ defmacro call-twice (f) $ quasiquote $ do (~f 1) (~f |two)",
      ],
    ),
    "create macro",
  );
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "def",
        target,
        "--overwrite",
        "--code",
        "quote $ defn direct-call () $ let ((f (fn (v) 42))) (call-twice f)",
      ],
    ),
    "pass the local as a value",
  );
  assert_success(
    &run_calcit(&snapshot, &["--check-only", "--all-defs"]),
    "both generated calls must check",
  );
}

#[test]
fn effect_error_policy_blocks_native_runs_without_the_proof_audit() {
  // Under `:feature-policy {:io :error}` an undeclared `:io` blocks the runner
  // whether or not the proof audit runs, as type errors do (#2723).
  let directory = TestDirectory::create();
  let snapshot = directory.snapshot();
  fs::copy("tests/fixtures/effect-io-error-policy.cirru", &snapshot).unwrap();
  let runs: [(&[&str], bool); 3] = [(&[], false), (&["--no-proof-audit"], false), (&[], true)];
  for (args, env_off) in runs {
    let mut command = Command::new(env!("CARGO_BIN_EXE_calcit"));
    command.arg("--tips-level").arg("none").arg(&snapshot).args(args);
    if env_off {
      command.env("CALCIT_PROOF_AUDIT", "0");
    }
    let output = command.output().expect("calcit command should run");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
      !output.status.success() && !stdout.contains("ran") && stderr.contains("[E_IO_FEATURE_REQUIRED]"),
      "{args:?} env_off={env_off} must block the run\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
  }
}

#[cfg(feature = "wasm")]
#[test]
fn wasm_try_parse_json_rejects_an_unproven_result_prototype() {
  let source = fs::read_to_string("calcit/add.cirru").expect("minimal snapshot fixture should read");
  let mut doc = cirru_edn::parse(&source).unwrap();
  set_edn_def(
    &mut doc,
    "app.main",
    "check-prototype",
    "quote $ defwasm-export check-prototype () (if (.ok? (&try-parse-json-value (&list:nth (assert-type ([] Result) (List Dynamic)) 0) JsonValue |1)) 1 0)",
    false,
  );
  set_edn_schema(&mut doc, "app.main", "check-prototype", "quote $ Fn (-> Number)");
  let err =
    check_wasm_edn_doc(&doc, false, calcit::wasm::WasmBoundary::Native).expect_err("an unproven enum prototype must not be ignored");
  assert!(!err.is_empty(), "expected rejection diagnostic for unproven enum prototype");
}

#[test]
fn dual_entry_browser_and_node_all_defs_checks_each_target_and_rejects_cross_target_calls() {
  let directory = TestDirectory::create();
  let snapshot = directory.snapshot();
  let base_snapshot = r#"
{} (:about "|file is generated - never edit directly; learn cr edit/tree workflows before changing") (:package |demo)
  :entries $ {}
    :default $ {} (:description "|Browser entry") (:init-fn 'demo.browser/main!) (:mode :js) (:reload-fn 'demo.browser/reload!) (:target :browser)
      :feature-policy $ {} (:js-ffi :error)
      :modules $ []
      :type-slots $ {}
    :server $ {} (:description "|Node entry") (:init-fn 'demo.server/main!) (:mode :js) (:reload-fn 'demo.server/reload!) (:target :node)
      :feature-policy $ {} (:js-ffi :error)
      :modules $ []
      :type-slots $ {}
  :files $ {}
    |demo.shared $ %{} :FileEntry
      :defs $ {}
        |format-label $ %{} :CodeEntry (:doc |) (:schema $ quote $ Fn String (-> String))
          :code $ quote
            defn format-label (text)
              str "|label:" text
          :examples $ []
        |unwired-shared-pure $ %{} :CodeEntry (:doc |) (:schema $ quote $ Fn Number (-> Number))
          :code $ quote
            defn unwired-shared-pure (x) (+ x 1)
          :examples $ []
      :ns $ %{} :CodeEntry (:doc |) (:schema nil)
        :code $ quote (ns demo.shared)
        :examples $ []
    |demo.browser $ %{} :FileEntry
      :defs $ {}
        |BrowserWindow $ %{} :CodeEntry (:doc |) (:schema $ quote Trait)
          :code $ quote
            deftrait BrowserWindow
              .title $ Fn demo.browser/BrowserWindow (-> String)
          :examples $ []
          :ffi $ {} (:backend :js) (:kind :external-object) (:target :browser)
            :names $ {} (:title |title)
        |read-title $ %{} :CodeEntry (:doc |) (:schema $ quote $ Fn demo.browser/BrowserWindow (-> String) (:features :js-ffi))
          :code $ quote
            defn read-title (win)
              win .title
          :examples $ []
          :ffi $ {} (:backend :js) (:target :browser)
        |unwired-browser-helper $ %{} :CodeEntry (:doc |) (:schema $ quote $ Fn demo.browser/BrowserWindow (-> String))
          :code $ quote
            defn unwired-browser-helper (win)
              demo.shared/format-label (read-title win)
          :examples $ []
        |main! $ %{} :CodeEntry (:doc |) (:schema $ quote $ Fn (-> Unit) (:features :js-ffi :io))
          :code $ quote
            defn main! ()
              let
                  win $ js-cast (calcit.js/new js/Object) BrowserWindow
                println $ demo.shared/format-label (read-title win)
                , &unit
          :examples $ []
        |reload! $ %{} :CodeEntry (:doc |) (:schema $ quote $ Fn (-> Unit))
          :code $ quote
            defn reload! () &unit
          :examples $ []
      :ns $ %{} :CodeEntry (:doc |) (:schema nil)
        :code $ quote
          ns demo.browser
            :require
              demo.shared :as demo.shared
        :examples $ []
    |demo.server $ %{} :FileEntry
      :defs $ {}
        |NodeRequest $ %{} :CodeEntry (:doc |) (:schema $ quote Trait)
          :code $ quote
            deftrait NodeRequest
              .url $ Fn demo.server/NodeRequest (-> String)
          :examples $ []
          :ffi $ {} (:backend :js) (:kind :external-object) (:target :node)
            :names $ {} (:url |url)
        |read-url $ %{} :CodeEntry (:doc |) (:schema $ quote $ Fn demo.server/NodeRequest (-> String) (:features :js-ffi))
          :code $ quote
            defn read-url (req)
              req .url
          :examples $ []
          :ffi $ {} (:backend :js) (:target :node)
        |unwired-server-helper $ %{} :CodeEntry (:doc |) (:schema $ quote $ Fn demo.server/NodeRequest (-> String))
          :code $ quote
            defn unwired-server-helper (req)
              demo.shared/format-label (read-url req)
          :examples $ []
        |main! $ %{} :CodeEntry (:doc |) (:schema $ quote $ Fn (-> Unit) (:features :js-ffi :io))
          :code $ quote
            defn main! ()
              let
                  req $ js-cast (calcit.js/new js/Object) NodeRequest
                println $ demo.shared/format-label (read-url req)
                , &unit
          :examples $ []
        |reload! $ %{} :CodeEntry (:doc |) (:schema $ quote $ Fn (-> Unit))
          :code $ quote
            defn reload! () &unit
          :examples $ []
      :ns $ %{} :CodeEntry (:doc |) (:schema nil)
        :code $ quote
          ns demo.server
            :require
              demo.shared :as demo.shared
        :examples $ []
    |demo.draft $ %{} :FileEntry
      :defs $ {}
        |a-unwired-caller $ %{} :CodeEntry (:doc |) (:schema $ quote $ Fn (-> String))
          :code $ quote
            defn a-unwired-caller ()
              m-node-helper
          :examples $ []
        |m-node-helper $ %{} :CodeEntry (:doc |) (:schema $ quote $ Fn (-> String) (:features :js-ffi))
          :code $ quote
            defn m-node-helper ()
              demo.server/read-url (js-cast (calcit.js/new js/Object) demo.server/NodeRequest)
          :examples $ []
        |unwired-node-only $ %{} :CodeEntry (:doc |) (:schema $ quote $ Fn demo.server/NodeRequest (-> String))
          :code $ quote
            defn unwired-node-only (req)
              demo.server/read-url req
          :examples $ []
        |z-unwired-caller $ %{} :CodeEntry (:doc |) (:schema $ quote $ Fn (-> String))
          :code $ quote
            defn z-unwired-caller ()
              m-node-helper
          :examples $ []
      :ns $ %{} :CodeEntry (:doc |) (:schema nil)
        :code $ quote
          ns demo.draft
            :require
              demo.server :as demo.server
              demo.browser :as demo.browser
        :examples $ []
"#;
  fs::write(&snapshot, base_snapshot).expect("write dual-entry snapshot");

  // 1. Clean dual-entry project passes `--check-only --all-defs` across both targets,
  // including unwired definitions in target-owned and draft namespaces.
  let clean = run_calcit(&snapshot, &["--check-only", "--all-defs", "--format", "json"]);
  assert_success(&clean, "clean dual-entry browser+node project must pass --all-defs");
  let report: serde_json::Value = serde_json::from_slice(&clean.stdout).expect("JSON envelope");
  assert_eq!(report["data"]["scope"], "all-defs");
  assert_eq!(report["data"]["status"], "passed");
  let entries = report["data"]["entries"].as_array().expect("entries list");
  assert!(entries.iter().any(|item| item == "demo.browser/main!"), "{report}");
  assert!(entries.iter().any(|item| item == "demo.server/main!"), "{report}");
  let defs = report["data"]["definitions"].as_array().expect("definitions list");
  for expected_def in [
    "demo.browser/read-title",
    "demo.browser/unwired-browser-helper",
    "demo.server/read-url",
    "demo.server/unwired-server-helper",
    "demo.shared/format-label",
    "demo.shared/unwired-shared-pure",
    "demo.draft/a-unwired-caller",
    "demo.draft/m-node-helper",
    "demo.draft/unwired-node-only",
    "demo.draft/z-unwired-caller",
  ] {
    assert!(
      defs
        .iter()
        .any(|row| row["definition"] == expected_def && row["status"] == "passed"),
      "expected {expected_def} to pass in report: {report}"
    );
  }

  // 2. Real cross-target bug: browser entry calls Node FFI -> rejected.
  let browser_calls_node = directory.0.join("browser-calls-node.cirru");
  fs::write(
    &browser_calls_node,
    base_snapshot
      .replace(
        "ns demo.browser\n            :require\n              demo.shared :as demo.shared",
        "ns demo.browser\n            :require\n              demo.shared :as demo.shared\n              demo.server :as demo.server",
      )
      .replace(
        "println $ demo.shared/format-label (read-title win)",
        "println $ demo.server/read-url (js-cast (new js/Object) demo.server/NodeRequest)",
      ),
  )
  .expect("write browser-calls-node snapshot");
  let rejected_browser = run_calcit(&browser_calls_node, &["--check-only", "--all-defs", "--format", "json"]);
  assert!(!rejected_browser.status.success(), "browser calling node FFI must fail");
  let browser_stdout = String::from_utf8_lossy(&rejected_browser.stdout);
  assert!(browser_stdout.contains("E_TARGET_MISMATCH"), "{browser_stdout}");

  // 3. Real cross-target bug: shared helper (reached by both browser and node) uses browser FFI -> rejected under node.
  let shared_uses_browser = directory.0.join("shared-uses-browser.cirru");
  fs::write(
    &shared_uses_browser,
    base_snapshot
      .replace(
        "(ns demo.shared)",
        "(ns demo.shared (:require (demo.browser :as demo.browser)))",
      )
      .replace(
        "defn format-label (text)\n              str \"|label:\" text",
        "defn format-label (text)\n              str text (demo.browser/read-title (js-cast (new js/Object) demo.browser/BrowserWindow))",
      )
      .replace(
        "|format-label $ %{} :CodeEntry (:doc |) (:schema $ quote $ Fn String (-> String))",
        "|format-label $ %{} :CodeEntry (:doc |) (:schema $ quote $ Fn String (-> String) (:features :js-ffi))",
      ),
  )
  .expect("write shared-uses-browser snapshot");
  let rejected_shared = run_calcit(&shared_uses_browser, &["--check-only", "--all-defs", "--format", "json"]);
  assert!(
    !rejected_shared.status.success(),
    "shared helper using browser FFI must fail when reached by node entry"
  );
  let shared_stdout = String::from_utf8_lossy(&rejected_shared.stdout);
  assert!(shared_stdout.contains("E_TARGET_MISMATCH"), "{shared_stdout}");

  // 4. Real cross-target bug: unwired definition in Node-owned namespace calls browser FFI -> rejected.
  let unwired_cross_target = directory.0.join("unwired-cross-target.cirru");
  fs::write(
    &unwired_cross_target,
    base_snapshot
      .replace(
        "ns demo.server\n            :require\n              demo.shared :as demo.shared",
        "ns demo.server\n            :require\n              demo.shared :as demo.shared\n              demo.browser :as demo.browser",
      )
      .replace(
        "defn unwired-server-helper (req)\n              demo.shared/format-label (read-url req)",
        "defn unwired-server-helper (req)\n              str (read-url req) (demo.browser/read-title (js-cast (new js/Object) demo.browser/BrowserWindow))",
      )
      .replace(
        "|unwired-server-helper $ %{} :CodeEntry (:doc |) (:schema $ quote $ Fn demo.server/NodeRequest (-> String))",
        "|unwired-server-helper $ %{} :CodeEntry (:doc |) (:schema $ quote $ Fn demo.server/NodeRequest (-> String) (:features :js-ffi))",
      ),
  )
  .expect("write unwired-cross-target snapshot");
  let rejected_unwired = run_calcit(&unwired_cross_target, &["--check-only", "--all-defs", "--format", "json"]);
  assert!(
    !rejected_unwired.status.success(),
    "unwired server helper calling browser FFI must fail"
  );
  let unwired_stdout = String::from_utf8_lossy(&rejected_unwired.stdout);
  assert!(unwired_stdout.contains("E_TARGET_MISMATCH"), "{unwired_stdout}");

  // 5. Real cross-target bug: unwired definition in draft namespace mixes browser and node FFI -> rejected.
  let unwired_mixed = directory.0.join("unwired-mixed.cirru");
  fs::write(
    &unwired_mixed,
    base_snapshot
      .replace(
        "|unwired-node-only $ %{} :CodeEntry (:doc |) (:schema $ quote $ Fn demo.server/NodeRequest (-> String))",
        "|unwired-node-only $ %{} :CodeEntry (:doc |) (:schema $ quote $ Fn demo.server/NodeRequest demo.browser/BrowserWindow (-> String))",
      )
      .replace(
        "defn unwired-node-only (req)\n              demo.server/read-url req",
        "defn unwired-node-only (req win)\n              str (demo.server/read-url req) (demo.browser/read-title win)",
      ),
  )
  .expect("write unwired-mixed snapshot");
  let rejected_mixed = run_calcit(&unwired_mixed, &["--check-only", "--all-defs", "--format", "json"]);
  assert!(
    !rejected_mixed.status.success(),
    "unwired draft definition mixing browser and node FFI must fail"
  );
  let mixed_stdout = String::from_utf8_lossy(&rejected_mixed.stdout);
  assert!(mixed_stdout.contains("E_TARGET_MISMATCH"), "{mixed_stdout}");

  // 6. Single-entry browser-only project still rejects unwired Node FFI definitions.
  let single_entry = directory.0.join("single-entry-browser.cirru");
  fs::write(
    &single_entry,
    base_snapshot.replace(
      "    :server $ {} (:description \"|Node entry\") (:init-fn 'demo.server/main!) (:mode :js) (:reload-fn 'demo.server/reload!) (:target :node)\n      :feature-policy $ {} (:js-ffi :error)\n      :modules $ []\n      :type-slots $ {}\n",
      "",
    ),
  )
  .expect("write single-entry browser snapshot");
  let rejected_single = run_calcit(&single_entry, &["--check-only", "--all-defs", "--format", "json"]);
  assert!(
    !rejected_single.status.success(),
    "single-entry browser project must still reject node FFI definitions"
  );
  let single_stdout = String::from_utf8_lossy(&rejected_single.stdout);
  assert!(single_stdout.contains("E_TARGET_MISMATCH"), "{single_stdout}");

  // 7. Quoted symbols naming another target's FFI do not create false call edges.
  let quoted_symbol = directory.0.join("quoted-symbol.cirru");
  fs::write(
    &quoted_symbol,
    base_snapshot
      .replace(
        "ns demo.browser\n            :require\n              demo.shared :as demo.shared",
        "ns demo.browser\n            :require\n              demo.shared :as demo.shared\n              demo.server :as demo.server",
      )
      .replace(
        "defn reload! () &unit",
        "defn reload! ()\n              let\n                  _ $ quote (demo.server/read-url)\n                , &unit",
      ),
  )
  .expect("write quoted-symbol snapshot");
  assert_success(
    &run_calcit(&quoted_symbol, &["--check-only", "--all-defs", "--format", "json"]),
    "quoted symbol naming a node FFI inside browser code must not trigger target mismatch",
  );

  // 8. A secondary entry whose declared reload-fn is missing must fail rather than being silently dropped.
  let missing_secondary_root = directory.0.join("missing-secondary-root.cirru");
  fs::write(
    &missing_secondary_root,
    base_snapshot.replace("(:reload-fn 'demo.server/reload!)", "(:reload-fn 'demo.server/missing-reload!)"),
  )
  .expect("write missing-secondary-root snapshot");
  let rejected_missing = run_calcit(&missing_secondary_root, &["--check-only", "--all-defs", "--format", "json"]);
  assert!(
    !rejected_missing.status.success(),
    "secondary entry with missing reload-fn must fail --all-defs"
  );
  let missing_stdout = String::from_utf8_lossy(&rejected_missing.stdout);
  assert!(missing_stdout.contains("demo.server/missing-reload!"), "{missing_stdout}");
}

#[test]
fn deny_migration_warnings_promotes_runtime_type_predicates_and_invalidates_incremental_cache() {
  let directory = TestDirectory::create();
  let snapshot = directory.snapshot();
  fs::write(
    &snapshot,
    r#"
{} (:package |demo)
  :entries $ {}
    :default $ {} (:init-fn 'demo.main/main!) (:mode :js) (:reload-fn 'demo.main/main!) (:target :browser) (:modules $ []) (:type-slots $ {})
  :files $ {}
    |demo.main $ %{} :FileEntry
      :ns $ %{} :CodeEntry (:doc |) (:schema nil) (:code $ quote (ns demo.main))
      :defs $ {}
        |is-tag? $ %{} :CodeEntry (:doc |) (:schema $ quote (Fn Dynamic (-> Bool) (:open :reflect)))
          :code $ quote
            defn is-tag? (x)
              tag? x
        |plain-callee $ %{} :CodeEntry (:doc |) (:schema $ quote (Fn Dynamic (-> Bool)))
          :code $ quote
            defn plain-callee (x)
              bool? x
        |main! $ %{} :CodeEntry (:doc |) (:schema $ quote (Fn (-> Unit)))
          :code $ quote
            defn main! ()
              let ((_ (is-tag? :ok)))
                , &unit
"#,
  )
  .expect("write snapshot");

  // Unannotated runtime predicate on `plain-callee` must fail by default with E_RUNTIME_TYPE_PREDICATE.
  let unannotated = run_calcit(&snapshot, &["--check-only", "--all-defs"]);
  assert!(!unannotated.status.success(), "unannotated predicate must fail default check-only");
  let unannotated_output = format!(
    "{}\n{}",
    String::from_utf8_lossy(&unannotated.stdout),
    String::from_utf8_lossy(&unannotated.stderr)
  );
  assert!(unannotated_output.contains("E_RUNTIME_TYPE_PREDICATE"), "{unannotated_output}");
  assert!(unannotated_output.contains("plain-callee"), "{unannotated_output}");

  // Remove `plain-callee` so only the explicit `(:open :reflect)` boundary remains.
  assert_success(
    &run_calcit(&snapshot, &["edit", "rm-def", "demo.main/plain-callee"]),
    "remove unannotated plain-callee",
  );

  // Default check-only passes with a downgraded W_RUNTIME_TYPE_PREDICATE note on `(:open :reflect)`.
  let default_check = run_calcit(&snapshot, &["--check-only"]);
  assert_success(&default_check, "default check-only allows W_RUNTIME_TYPE_PREDICATE note");
  let default_stderr = String::from_utf8_lossy(&default_check.stderr);
  assert!(default_stderr.contains("W_RUNTIME_TYPE_PREDICATE"), "{default_stderr}");

  // Warm incremental cache while default policy passes.
  let warm_cold = run_calcit(&snapshot, &["--check-only", "--incremental"]);
  assert_success(&warm_cold, "initial incremental check");

  // --deny-migration-warnings promotes W_RUNTIME_TYPE_PREDICATE to blocking across check paths.
  let denied_cli = run_calcit(&snapshot, &["--deny-migration-warnings", "--check-only"]);
  assert!(!denied_cli.status.success(), "--deny-migration-warnings must reject tag?");
  let denied_stderr = String::from_utf8_lossy(&denied_cli.stderr);
  assert!(denied_stderr.contains("W_RUNTIME_TYPE_PREDICATE"), "{denied_stderr}");
  assert!(denied_stderr.contains("--deny-migration-warnings"), "{denied_stderr}");

  let denied_incremental = run_calcit(&snapshot, &["--deny-migration-warnings", "--check-only", "--incremental"]);
  assert!(
    !denied_incremental.status.success(),
    "toggling --deny-migration-warnings must invalidate incremental pass cache"
  );

  let denied_ns = run_calcit(&snapshot, &["--deny-migration-warnings", "--check-only", "--ns", "demo.main"]);
  assert!(
    !denied_ns.status.success(),
    "--check-only --ns must reject W_RUNTIME_TYPE_PREDICATE when denied"
  );

  let denied_wasm = run_calcit(&snapshot, &["--deny-migration-warnings", "wasm", "--check-only"]);
  assert!(
    !denied_wasm.status.success(),
    "wasm --check-only must reject W_RUNTIME_TYPE_PREDICATE when denied"
  );

  let denied_env = Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("CALCIT_DENY_MIGRATION_WARNINGS", "1")
    .args(["--tips-level", "none"])
    .arg(&snapshot)
    .args(["--check-only", "--keep-going", "--format", "json"])
    .output()
    .expect("run calcit with CALCIT_DENY_MIGRATION_WARNINGS=1");
  assert!(
    !denied_env.status.success(),
    "CALCIT_DENY_MIGRATION_WARNINGS=1 must fail keep-going check"
  );
  let keep_going_stdout = String::from_utf8_lossy(&denied_env.stdout);
  assert!(keep_going_stdout.contains("W_RUNTIME_TYPE_PREDICATE"), "{keep_going_stdout}");
}

#[test]
fn check_only_all_defs_summary_only_compacts_passing_and_failing_reports() {
  let directory = TestDirectory::create();
  let snapshot = directory.snapshot();
  fs::write(
    &snapshot,
    r#"
{} (:package |demo)
  :entries $ {}
    :default $ {} (:init-fn 'demo.main/main!) (:mode :js) (:reload-fn 'demo.main/main!) (:target :browser) (:modules $ []) (:type-slots $ {})
  :files $ {}
    |demo.main $ %{} :FileEntry
      :ns $ %{} :CodeEntry (:doc |) (:schema nil) (:code $ quote (ns demo.main))
      :defs $ {}
        |clean-helper $ %{} :CodeEntry (:doc |) (:schema $ quote (Fn Number (-> Number)))
          :code $ quote
            defn clean-helper (x)
              + x 1
        |main! $ %{} :CodeEntry (:doc |) (:schema $ quote (Fn (-> Unit)))
          :code $ quote
            defn main! ()
              let ((_ (clean-helper 1)))
                , &unit
"#,
  )
  .expect("write clean snapshot");

  // 1. Passing project with --all-defs --summary-only across human, edn, and json.
  let full_clean_json = run_calcit(&snapshot, &["--check-only", "--all-defs", "--format", "json"]);
  assert_success(&full_clean_json, "clean all-defs json should pass");
  let summary_clean_json = run_calcit(&snapshot, &["--check-only", "--all-defs", "--summary-only", "--format", "json"]);
  assert_success(&summary_clean_json, "clean all-defs summary-only json should pass");
  assert!(
    summary_clean_json.stdout.len() < full_clean_json.stdout.len(),
    "compact passing JSON ({} bytes) must be smaller than full JSON ({} bytes)",
    summary_clean_json.stdout.len(),
    full_clean_json.stdout.len()
  );
  let clean_report: serde_json::Value = serde_json::from_slice(&summary_clean_json.stdout).expect("compact clean JSON should parse");
  assert_eq!(clean_report["data"]["summary_only"], true);
  assert_eq!(clean_report["data"]["scope"], "all-defs");
  assert_eq!(clean_report["data"]["summary"]["total"], clean_report["data"]["summary"]["passed"]);
  assert_eq!(clean_report["data"]["definitions"], serde_json::json!([]));

  let summary_clean_edn = run_calcit(&snapshot, &["--check-only", "--all-defs", "--summary-only", "--format", "edn"]);
  assert_success(&summary_clean_edn, "clean all-defs summary-only edn should pass");
  let edn_text = String::from_utf8_lossy(&summary_clean_edn.stdout);
  let parsed_edn = cirru_edn::parse(&edn_text).expect("compact EDN output should parse");
  let cirru_edn::Edn::Map(root_edn) = parsed_edn else {
    panic!("expected map EDN envelope: {edn_text}");
  };
  let Some(cirru_edn::Edn::Map(data_edn)) = root_edn.get(&cirru_edn::Edn::tag("data")) else {
    panic!("expected :data map in EDN envelope: {edn_text}");
  };
  assert_eq!(
    data_edn.get(&cirru_edn::Edn::tag("summary-only")),
    Some(&cirru_edn::Edn::Bool(true))
  );

  let full_clean_human = run_calcit(&snapshot, &["--check-only", "--all-defs"]);
  let summary_clean_human = run_calcit(&snapshot, &["--check-only", "--all-defs", "--summary-only"]);
  assert_success(&summary_clean_human, "clean all-defs summary-only human should pass");
  let clean_human_stdout = String::from_utf8_lossy(&summary_clean_human.stdout);
  assert!(clean_human_stdout.contains("- summary-only: true"), "{clean_human_stdout}");
  assert!(!clean_human_stdout.contains("clean-helper"), "{clean_human_stdout}");
  assert!(
    summary_clean_human.stdout.len() < full_clean_human.stdout.len(),
    "compact passing human report must be smaller than full human report"
  );

  // 2. Failing + blocked project under --all-defs --summary-only and --keep-going --summary-only.
  fs::write(
    &snapshot,
    r#"
{} (:package |demo)
  :entries $ {}
    :default $ {} (:init-fn 'demo.main/main!) (:mode :js) (:reload-fn 'demo.main/main!) (:target :browser) (:modules $ []) (:type-slots $ {})
  :files $ {}
    |demo.main $ %{} :FileEntry
      :ns $ %{} :CodeEntry (:doc |) (:schema nil) (:code $ quote (ns demo.main))
      :defs $ {}
        |clean-helper $ %{} :CodeEntry (:doc |) (:schema $ quote (Fn Number (-> Number)))
          :code $ quote
            defn clean-helper (x)
              + x 1
        |broken-dep $ %{} :CodeEntry (:doc |) (:schema $ quote (Fn Number (-> Number)))
          :code $ quote
            defn broken-dep (x)
              + x |oops
        |blocked-caller $ %{} :CodeEntry (:doc |) (:schema $ quote (Fn Number (-> Number)))
          :code $ quote
            defn blocked-caller (x)
              broken-dep x
        |main! $ %{} :CodeEntry (:doc |) (:schema $ quote (Fn (-> Unit)))
          :code $ quote
            defn main! ()
              let ((_ (clean-helper 1)) (_2 (blocked-caller 2)))
                , &unit
"#,
  )
  .expect("write failing+blocked snapshot");

  for extra in ["--all-defs", "--keep-going"] {
    let full_fail_json = run_calcit(&snapshot, &["--check-only", extra, "--format", "json"]);
    assert!(!full_fail_json.status.success(), "full {extra} with broken-dep must fail");
    let full_fail_report: serde_json::Value = serde_json::from_slice(&full_fail_json.stdout).expect("full failing JSON");

    let compact_fail_json = run_calcit(&snapshot, &["--check-only", extra, "--summary-only", "--format", "json"]);
    assert!(
      !compact_fail_json.status.success(),
      "{extra} --summary-only must preserve non-zero exit"
    );
    assert!(
      compact_fail_json.stdout.len() < full_fail_json.stdout.len(),
      "{extra} compact JSON ({} bytes) must be smaller than full JSON ({} bytes)",
      compact_fail_json.stdout.len(),
      full_fail_json.stdout.len()
    );
    let compact_report: serde_json::Value = serde_json::from_slice(&compact_fail_json.stdout).expect("compact failing JSON");
    assert_eq!(compact_report["data"]["summary_only"], true);
    assert_eq!(compact_report["data"]["summary"], full_fail_report["data"]["summary"]);

    let rows = compact_report["data"]["definitions"].as_array().expect("definitions array");
    assert!(
      rows.iter().all(|row| row["status"] != "passed"),
      "passed definitions must be omitted: {rows:?}"
    );
    let failed_row = rows
      .iter()
      .find(|row| row["definition"] == "demo.main/broken-dep")
      .expect("broken-dep row preserved");
    assert_eq!(failed_row["status"], "failed");
    assert!(failed_row["diagnostics"][0]["code"].is_string(), "{failed_row:?}");
    assert!(failed_row["diagnostics"][0]["path"].is_array(), "{failed_row:?}");
    let compact_message = failed_row["diagnostics"][0]["message"]
      .as_str()
      .expect("compact diagnostic preserves actionable message");
    assert!(!compact_message.trim().is_empty(), "{failed_row:?}");
    let full_failed_row = full_fail_report["data"]["definitions"]
      .as_array()
      .expect("full definitions array")
      .iter()
      .find(|row| row["definition"] == "demo.main/broken-dep")
      .expect("full broken-dep row");
    assert_eq!(compact_message, full_failed_row["diagnostics"][0]["message"].as_str().unwrap());
    assert!(failed_row["diagnostics"][0].get("provenance").is_none(), "{failed_row:?}");

    let blocked_row = rows
      .iter()
      .find(|row| row["definition"] == "demo.main/blocked-caller")
      .expect("blocked-caller row preserved");
    assert_eq!(blocked_row["status"], "blocked");
    assert_eq!(blocked_row["blocked_by"], serde_json::json!(["demo.main/broken-dep"]));

    let failures = run_calcit(
      &snapshot,
      &["--check-only", extra, "--summary-only", "--failures-only", "--format", "json"],
    );
    assert!(!failures.status.success(), "filtered failures must still fail");
    let report: serde_json::Value = serde_json::from_slice(&failures.stdout).expect("filtered JSON");
    assert_eq!(report["data"]["failures_only"], true);
    assert_eq!(report["data"]["summary"], compact_report["data"]["summary"]);
    assert_eq!(report["data"]["advisories"], compact_report["data"]["advisories"]);
    let filtered = report["data"]["definitions"].as_array().expect("filtered definitions");
    assert!(filtered.iter().all(|row| row["status"] == "failed" || row["status"] == "cascaded"));
    assert_eq!(
      filtered.iter().find(|row| row["definition"] == "demo.main/broken-dep"),
      Some(failed_row)
    );
    assert!(filtered.iter().all(|row| row["definition"] != "demo.main/blocked-caller"));
  }

  let compact_fail_edn = run_calcit(&snapshot, &["--check-only", "--all-defs", "--summary-only", "--format", "edn"]);
  assert!(!compact_fail_edn.status.success(), "compact failing EDN must fail");
  let fail_edn_text = String::from_utf8_lossy(&compact_fail_edn.stdout);
  let parsed_fail_edn = cirru_edn::parse(&fail_edn_text).expect("compact failing EDN should parse");
  let cirru_edn::Edn::Map(fail_root_edn) = parsed_fail_edn else {
    panic!("expected map EDN envelope: {fail_edn_text}");
  };
  let Some(cirru_edn::Edn::Map(fail_data_edn)) = fail_root_edn.get(&cirru_edn::Edn::tag("data")) else {
    panic!("expected :data map in failing EDN envelope: {fail_edn_text}");
  };
  assert_eq!(
    fail_data_edn.get(&cirru_edn::Edn::tag("summary-only")),
    Some(&cirru_edn::Edn::Bool(true))
  );
  let Some(cirru_edn::Edn::List(fail_defs_edn)) = fail_data_edn.get(&cirru_edn::Edn::tag("definitions")) else {
    panic!("expected :definitions list in failing EDN envelope: {fail_edn_text}");
  };
  assert!(
    fail_defs_edn.iter().all(|item| match item {
      cirru_edn::Edn::Map(row) => row.get(&cirru_edn::Edn::tag("status")) != Some(&cirru_edn::Edn::str("passed")),
      _ => false,
    }),
    "passed definitions must be omitted in EDN: {fail_edn_text}"
  );
  let broken_edn_row = fail_defs_edn
    .iter()
    .find_map(|item| match item {
      cirru_edn::Edn::Map(row) if row.get(&cirru_edn::Edn::tag("definition")) == Some(&cirru_edn::Edn::str("demo.main/broken-dep")) => {
        Some(row)
      }
      _ => None,
    })
    .expect("broken-dep row preserved in EDN");
  let Some(cirru_edn::Edn::List(edn_diags)) = broken_edn_row.get(&cirru_edn::Edn::tag("diagnostics")) else {
    panic!("expected :diagnostics list in failing EDN row: {fail_edn_text}");
  };
  let Some(cirru_edn::Edn::Map(first_edn_diag)) = edn_diags.get(0) else {
    panic!("expected map diagnostic in EDN: {fail_edn_text}");
  };
  let Some(cirru_edn::Edn::Str(edn_message)) = first_edn_diag.get(&cirru_edn::Edn::tag("message")) else {
    panic!("expected :message string in failing EDN diagnostic: {fail_edn_text}");
  };
  assert!(!edn_message.trim().is_empty(), "{fail_edn_text}");

  let full_fail_human = run_calcit(&snapshot, &["--check-only", "--all-defs"]);
  let compact_fail_human = run_calcit(&snapshot, &["--check-only", "--all-defs", "--summary-only"]);
  assert!(!compact_fail_human.status.success(), "compact failing human must fail");
  let fail_human_stdout = String::from_utf8_lossy(&compact_fail_human.stdout);
  assert!(fail_human_stdout.contains("## Failed"), "{fail_human_stdout}");
  assert!(fail_human_stdout.contains("`demo.main/broken-dep`"), "{fail_human_stdout}");
  for line in edn_message.lines().map(str::trim).filter(|line| !line.is_empty()) {
    assert!(
      fail_human_stdout.contains(line),
      "compact human output must include actionable message line `{line}`:\n{fail_human_stdout}"
    );
  }
  assert!(fail_human_stdout.contains("## Blocked"), "{fail_human_stdout}");
  assert!(fail_human_stdout.contains("`demo.main/blocked-caller`"), "{fail_human_stdout}");
  assert!(fail_human_stdout.contains("rerun without `--summary-only`"), "{fail_human_stdout}");
  assert!(!fail_human_stdout.contains("clean-helper"), "{fail_human_stdout}");
  assert!(
    compact_fail_human.stdout.len() < full_fail_human.stdout.len(),
    "compact failing human ({} bytes) must be smaller than full ({} bytes)",
    compact_fail_human.stdout.len(),
    full_fail_human.stdout.len()
  );

  let filtered_edn = run_calcit(
    &snapshot,
    &["--check-only", "--all-defs", "--summary-only", "--failures-only", "--format", "edn"],
  );
  assert!(!filtered_edn.status.success());
  let filtered_edn = String::from_utf8_lossy(&filtered_edn.stdout);
  assert!(cirru_edn::parse(&filtered_edn).is_ok(), "{filtered_edn}");
  assert!(
    filtered_edn.contains("failures-only") && !filtered_edn.contains("demo.main/blocked-caller"),
    "{filtered_edn}"
  );
  let filtered_human = run_calcit(&snapshot, &["--check-only", "--all-defs", "--summary-only", "--failures-only"]);
  assert!(!filtered_human.status.success());
  let filtered_human = String::from_utf8_lossy(&filtered_human.stdout);
  assert!(
    filtered_human.contains("failures-only: true") && !filtered_human.contains("demo.main/blocked-caller"),
    "{filtered_human}"
  );
  assert!(
    filtered_human.contains("without `--summary-only` and `--failures-only`"),
    "{filtered_human}"
  );
  for args in [
    vec!["--failures-only"],
    vec!["--check-only", "--all-defs", "--failures-only"],
    vec!["--check-only", "--ns", "demo.main", "--summary-only", "--failures-only"],
  ] {
    let rejected = run_calcit(&snapshot, &args);
    assert!(!rejected.status.success(), "{args:?}");
    assert!(String::from_utf8_lossy(&rejected.stderr).contains("--failures-only"));
  }

  // 3. Invalid --summary-only flag combinations keep clear error messages.
  for bad_args in [vec!["--check-only", "--summary-only"], vec!["--summary-only"]] {
    let rejected = run_calcit(&snapshot, &bad_args);
    assert!(!rejected.status.success(), "{bad_args:?} must be rejected");
    let stderr = String::from_utf8_lossy(&rejected.stderr);
    assert!(
      stderr.contains("--summary-only") && stderr.contains("--all-defs") && stderr.contains("--keep-going"),
      "{bad_args:?}: {stderr}"
    );
  }
}

#[test]
fn check_only_root_cause_only_filters_downstream_and_groups_repeated_errors() {
  let directory = TestDirectory::create();
  let snapshot = directory.snapshot();
  fs::write(
    &snapshot,
    r#"
{} (:package |demo)
  :entries $ {}
    :default $ {} (:init-fn 'demo.main/main!) (:mode :js) (:reload-fn 'demo.main/main!) (:target :browser) (:modules $ []) (:type-slots $ {})
  :files $ {}
    |demo.main $ %{} :FileEntry
      :ns $ %{} :CodeEntry (:doc |) (:schema nil) (:code $ quote (ns demo.main))
      :defs $ {}
        |clean-helper $ %{} :CodeEntry (:doc |) (:schema $ quote (Fn Number (-> Number)))
          :code $ quote
            defn clean-helper (x)
              + x 1
        |broken-root-a $ %{} :CodeEntry (:doc |) (:schema $ quote (Fn Number (-> Number)))
          :code $ quote
            defn broken-root-a (x)
              + x |oops
        |broken-root-b $ %{} :CodeEntry (:doc |) (:schema $ quote (Fn Number (-> Number)))
          :code $ quote
            defn broken-root-b (x)
              + x |oops
        |blocked-mid $ %{} :CodeEntry (:doc |) (:schema $ quote (Fn Number (-> Number)))
          :code $ quote
            defn blocked-mid (x)
              + (broken-root-a x) (broken-root-b x)
        |blocked-leaf $ %{} :CodeEntry (:doc |) (:schema $ quote (Fn Number (-> Number)))
          :code $ quote
            defn blocked-leaf (x)
              blocked-mid x
        |main! $ %{} :CodeEntry (:doc |) (:schema $ quote (Fn (-> Unit)))
          :code $ quote
            defn main! ()
              let ((_ (clean-helper 1)) (_2 (blocked-leaf 2)))
                , &unit
"#,
  )
  .expect("write root-cause snapshot");

  // Default full JSON output preserves all definitions and omits root_cause_only fields.
  let full_json_out = run_calcit(&snapshot, &["--check-only", "--all-defs", "--format", "json"]);
  assert!(!full_json_out.status.success(), "default full check must fail");
  let full_report: serde_json::Value = serde_json::from_slice(&full_json_out.stdout).expect("parse full JSON");
  assert!(full_report["data"].get("root_cause_only").is_none());
  assert!(full_report["data"].get("suppressed_downstream").is_none());
  assert!(full_report["data"].get("root_cause_groups").is_none());
  let full_blocked = full_report["data"]["summary"]["blocked"].as_u64().expect("blocked count");
  assert!(full_blocked >= 2, "expected downstream blocked definitions: {full_report}");

  // --root-cause-only (both direct and with --summary-only) across --all-defs and --keep-going.
  for scope_flag in ["--all-defs", "--keep-going"] {
    let scope_full_out = run_calcit(&snapshot, &["--check-only", scope_flag, "--format", "json"]);
    assert!(!scope_full_out.status.success(), "{scope_flag} full check must fail");
    let scope_full_report: serde_json::Value = serde_json::from_slice(&scope_full_out.stdout).expect("parse scope full JSON");
    let scope_blocked = scope_full_report["data"]["summary"]["blocked"].as_u64().expect("blocked count");
    let scope_cascaded = scope_full_report["data"]["summary"]["cascaded"].as_u64().expect("cascaded count");

    for summary_flags in [vec![], vec!["--summary-only"]] {
      let mut args = vec!["--check-only", scope_flag];
      args.extend(summary_flags.iter().copied());
      args.extend(["--root-cause-only", "--format", "json"]);

      let rc_json_out = run_calcit(&snapshot, &args);
      assert!(!rc_json_out.status.success(), "{args:?} must preserve failing exit code");
      let rc_report: serde_json::Value = serde_json::from_slice(&rc_json_out.stdout).expect("parse root-cause JSON");
      assert_eq!(rc_report["data"]["root_cause_only"], true, "{args:?}: {rc_report}");
      assert_eq!(rc_report["data"]["summary"], scope_full_report["data"]["summary"], "{args:?}");
      assert_eq!(rc_report["data"]["advisories"], scope_full_report["data"]["advisories"], "{args:?}");
      assert_eq!(
        rc_report["data"]["suppressed_downstream"].as_u64(),
        Some(scope_blocked + scope_cascaded),
        "{args:?}: {rc_report}"
      );

      let defs = rc_report["data"]["definitions"].as_array().expect("definitions array");
      assert_eq!(defs.len(), 2, "only the two root-cause failures should remain: {defs:?}");
      assert!(defs.iter().all(|row| row["status"] == "failed"), "{defs:?}");
      assert!(defs.iter().any(|row| row["definition"] == "demo.main/broken-root-a"));
      assert!(defs.iter().any(|row| row["definition"] == "demo.main/broken-root-b"));
      assert!(defs.iter().all(|row| row["definition"] != "demo.main/blocked-mid"));
      assert!(defs.iter().all(|row| row["definition"] != "demo.main/blocked-leaf"));
      assert!(defs.iter().all(|row| row["definition"] != "demo.main/clean-helper"));

      let groups = rc_report["data"]["root_cause_groups"].as_array().expect("root_cause_groups array");
      assert!(!groups.is_empty(), "expected grouped diagnostics: {rc_report}");
      assert!(
        groups.iter().any(|group| group["count"].as_u64().unwrap_or(0) >= 2),
        "identical diagnostics across broken-root-a and broken-root-b should group together: {groups:?}"
      );
      let repeated = groups.iter().find(|group| group["count"].as_u64().unwrap_or(0) >= 2).unwrap();
      let locations = repeated["locations"].as_array().expect("group locations");
      assert!(locations.iter().any(|loc| loc["definition"] == "demo.main/broken-root-a"));
      assert!(locations.iter().any(|loc| loc["definition"] == "demo.main/broken-root-b"));
    }
  }

  // EDN format output.
  let rc_edn_out = run_calcit(&snapshot, &["--check-only", "--all-defs", "--root-cause-only", "--format", "edn"]);
  assert!(!rc_edn_out.status.success(), "EDN --root-cause-only must fail");
  let rc_edn_text = String::from_utf8_lossy(&rc_edn_out.stdout);
  let parsed_edn = cirru_edn::parse(&rc_edn_text).expect("EDN --root-cause-only must parse");
  let cirru_edn::Edn::Map(root_map) = parsed_edn else {
    panic!("expected map EDN envelope: {rc_edn_text}");
  };
  let Some(cirru_edn::Edn::Map(data_map)) = root_map.get(&cirru_edn::Edn::tag("data")) else {
    panic!("expected :data map in EDN envelope: {rc_edn_text}");
  };
  assert_eq!(
    data_map.get(&cirru_edn::Edn::tag("root-cause-only")),
    Some(&cirru_edn::Edn::Bool(true))
  );
  assert!(
    data_map.get(&cirru_edn::Edn::tag("suppressed-downstream")).is_some(),
    "expected :suppressed-downstream in EDN: {rc_edn_text}"
  );
  assert!(
    data_map.get(&cirru_edn::Edn::tag("root-cause-groups")).is_some(),
    "expected :root-cause-groups in EDN: {rc_edn_text}"
  );
  assert!(!rc_edn_text.contains("demo.main/blocked-mid"), "{rc_edn_text}");
  assert!(!rc_edn_text.contains("demo.main/blocked-leaf"), "{rc_edn_text}");

  // Human output (both direct and --summary-only).
  let rc_human_out = run_calcit(&snapshot, &["--check-only", "--all-defs", "--root-cause-only"]);
  assert!(!rc_human_out.status.success(), "human --root-cause-only must fail");
  let rc_human = String::from_utf8_lossy(&rc_human_out.stdout);
  assert!(rc_human.contains("- root-cause-only: true"), "{rc_human}");
  assert!(rc_human.contains("suppressed"), "{rc_human}");
  assert!(rc_human.contains("## Root cause groups"), "{rc_human}");
  assert!(rc_human.contains("demo.main/broken-root-a"), "{rc_human}");
  assert!(rc_human.contains("demo.main/broken-root-b"), "{rc_human}");
  assert!(!rc_human.contains("demo.main/blocked-mid"), "{rc_human}");
  assert!(!rc_human.contains("demo.main/blocked-leaf"), "{rc_human}");

  let rc_compact_human_out = run_calcit(&snapshot, &["--check-only", "--all-defs", "--summary-only", "--root-cause-only"]);
  assert!(!rc_compact_human_out.status.success());
  let rc_compact_human = String::from_utf8_lossy(&rc_compact_human_out.stdout);
  assert!(rc_compact_human.contains("- summary-only: true"), "{rc_compact_human}");
  assert!(rc_compact_human.contains("- root-cause-only: true"), "{rc_compact_human}");
  assert!(rc_compact_human.contains("## Root cause groups"), "{rc_compact_human}");
  assert!(!rc_compact_human.contains("demo.main/blocked-mid"), "{rc_compact_human}");

  // Invalid --root-cause-only flag combinations are rejected with clear guidance.
  for bad_args in [
    vec!["--root-cause-only"],
    vec!["--check-only", "--root-cause-only"],
    vec!["--check-only", "--ns", "demo.main", "--root-cause-only"],
  ] {
    let rejected = run_calcit(&snapshot, &bad_args);
    assert!(!rejected.status.success(), "{bad_args:?} must be rejected");
    assert!(
      String::from_utf8_lossy(&rejected.stderr).contains("--root-cause-only"),
      "{bad_args:?}: {}",
      String::from_utf8_lossy(&rejected.stderr)
    );
  }

  // Retired --warn-dyn-method switch reports 0.65.0 migration guidance.
  let retired = run_calcit(&snapshot, &["--warn-dyn-method", "--check-only"]);
  assert!(!retired.status.success(), "--warn-dyn-method must be rejected");
  let retired_stderr = String::from_utf8_lossy(&retired.stderr);
  assert!(
    retired_stderr.contains("--warn-dyn-method") && retired_stderr.contains("0.65.0"),
    "{retired_stderr}"
  );
}

#[test]
fn check_only_include_schemas_attaches_snippets_and_deduplicated_caller_callee_schemas() {
  let directory = TestDirectory::create();
  let snapshot = directory.snapshot();
  fs::write(
    &snapshot,
    r#"
{} (:package |demo)
  :entries $ {}
    :default $ {} (:init-fn 'demo.main/main!) (:mode :js) (:reload-fn 'demo.main/main!) (:target :browser) (:modules $ []) (:type-slots $ {})
  :files $ {}
    |demo.util $ %{} :FileEntry
      :ns $ %{} :CodeEntry (:doc |) (:schema nil) (:code $ quote (ns demo.util))
      :defs $ {}
        |scale $ %{} :CodeEntry (:doc |) (:schema $ quote (Fn Number Number (-> Number)))
          :code $ quote
            defn scale (x factor)
              * x factor
    |demo.main $ %{} :FileEntry
      :ns $ %{} :CodeEntry (:doc |) (:schema nil) (:code $ quote (ns demo.main (:require (demo.util :as util))))
      :defs $ {}
        |clean-helper $ %{} :CodeEntry (:doc |) (:schema $ quote (Fn Number (-> Number)))
          :code $ quote
            defn clean-helper (x)
              + x 1
        |format-count $ %{} :CodeEntry (:doc |) (:schema $ quote (Fn Number String (-> String)))
          :code $ quote
            defn format-count (n label)
              str label |: n
        |broken-add-a $ %{} :CodeEntry (:doc |) (:schema $ quote (Fn Number (-> Number)))
          :code $ quote
            defn broken-add-a (x)
              + x |oops
        |broken-add-b $ %{} :CodeEntry (:doc |) (:schema $ quote (Fn Number (-> Number)))
          :code $ quote
            defn broken-add-b (x)
              + x |bad
        |broken-helper-call $ %{} :CodeEntry (:doc |) (:schema $ quote (Fn Number (-> String)))
          :code $ quote
            defn broken-helper-call (x)
              format-count |not-a-num |items
        |broken-aliased-call $ %{} :CodeEntry (:doc |) (:schema $ quote (Fn Number (-> Number)))
          :code $ quote
            defn broken-aliased-call (x)
              util/scale x |bad
        |broken-arity-call $ %{} :CodeEntry (:doc |) (:schema $ quote (Fn (-> Number)))
          :code $ quote
            defn broken-arity-call ()
              &list:nth ([] 1)
        |blocked-downstream $ %{} :CodeEntry (:doc |) (:schema $ quote (Fn Number (-> Number)))
          :code $ quote
            defn blocked-downstream (x)
              + (broken-add-a x) (broken-add-b x)
        |main! $ %{} :CodeEntry (:doc |) (:schema $ quote (Fn (-> Unit)))
          :code $ quote
            defn main! ()
              let ((_ (clean-helper 1)) (_2 (blocked-downstream 2)) (_3 (broken-helper-call 3)) (_4 (broken-aliased-call 4)) (_5 (broken-arity-call)))
                , &unit
"#,
  )
  .expect("write include-schemas snapshot");

  // Without --include-schemas, output stays 100% backward-compatible with zero schema-context fields.
  let baseline_out = run_calcit(&snapshot, &["--check-only", "--all-defs", "--root-cause-only", "--format", "json"]);
  assert!(!baseline_out.status.success(), "baseline check must fail");
  let baseline_report: serde_json::Value = serde_json::from_slice(&baseline_out.stdout).expect("parse baseline JSON");
  assert!(baseline_report["data"].get("include_schemas").is_none());
  assert!(baseline_report["data"].get("schemas").is_none());
  for def in baseline_report["data"]["definitions"].as_array().expect("definitions") {
    for diag in def["diagnostics"].as_array().expect("diagnostics") {
      assert!(diag.get("snippet").is_none(), "unexpected snippet without flag: {diag}");
      assert!(diag.get("caller").is_none(), "unexpected caller without flag: {diag}");
      assert!(diag.get("callee").is_none(), "unexpected callee without flag: {diag}");
    }
  }

  // With --root-cause-only --include-schemas (direct and --summary-only), verify JSON output.
  let mut reference_schemas: Option<serde_json::Value> = None;
  for summary_flags in [vec![], vec!["--summary-only"]] {
    let mut args = vec!["--check-only", "--all-defs"];
    args.extend(summary_flags.iter().copied());
    args.extend(["--root-cause-only", "--include-schemas", "--format", "json"]);

    let json_out = run_calcit(&snapshot, &args);
    assert!(!json_out.status.success(), "{args:?} must fail");
    let report: serde_json::Value = serde_json::from_slice(&json_out.stdout).expect("parse include-schemas JSON");
    assert_eq!(report["data"]["root_cause_only"], true, "{args:?}: {report}");
    assert_eq!(report["data"]["include_schemas"], true, "{args:?}: {report}");

    let schemas = report["data"]["schemas"].as_array().expect("schemas array");
    assert!(!schemas.is_empty(), "expected non-empty schemas: {report}");

    let schema_symbols: Vec<&str> = schemas
      .iter()
      .map(|entry| entry["symbol"].as_str().expect("schema symbol"))
      .collect();
    // Deduplicated and deterministically sorted.
    let mut sorted_unique = schema_symbols.clone();
    sorted_unique.sort();
    sorted_unique.dedup();
    assert_eq!(
      schema_symbols, sorted_unique,
      "schemas must be sorted and deduplicated: {schemas:?}"
    );

    let schema_map: std::collections::BTreeMap<&str, &str> = schemas
      .iter()
      .map(|entry| (entry["symbol"].as_str().expect("symbol"), entry["schema"].as_str().expect("schema")))
      .collect();

    assert_eq!(schema_map.get("demo.main/broken-add-a"), Some(&"Fn Number $ -> Number"));
    assert_eq!(schema_map.get("demo.main/broken-add-b"), Some(&"Fn Number $ -> Number"));
    assert_eq!(schema_map.get("demo.main/broken-helper-call"), Some(&"Fn Number $ -> String"));
    assert_eq!(schema_map.get("demo.main/broken-aliased-call"), Some(&"Fn Number $ -> Number"));
    assert_eq!(schema_map.get("demo.main/broken-arity-call"), Some(&"Fn $ -> Number"));
    assert_eq!(schema_map.get("demo.main/format-count"), Some(&"Fn Number String $ -> String"));
    assert_eq!(schema_map.get("demo.util/scale"), Some(&"Fn Number Number $ -> Number"));
    assert!(
      schema_map.contains_key("calcit.core/&list:nth"),
      "expected calcit.core/&list:nth schema in {schema_map:?}"
    );
    assert!(
      schema_map.contains_key("calcit.core/+") || schema_map.contains_key("calcit.core/&+"),
      "expected core addition schema in {schema_map:?}"
    );
    assert!(
      !schema_map.contains_key("demo.main/blocked-downstream"),
      "suppressed downstream definition should not be in root-cause schemas: {schema_map:?}"
    );
    assert!(
      !schema_map.contains_key("demo.main/clean-helper"),
      "clean definition should not be in schemas: {schema_map:?}"
    );

    let defs = report["data"]["definitions"].as_array().expect("definitions");
    assert_eq!(defs.len(), 5, "expected 5 root-cause definitions: {defs:?}");
    for def in defs {
      let def_name = def["definition"].as_str().expect("definition");
      let diags = def["diagnostics"].as_array().expect("diagnostics");
      assert!(!diags.is_empty(), "expected diagnostics for {def_name}");
      for diag in diags {
        let snippet = diag["snippet"].as_str().expect("call-site snippet");
        assert!(snippet.contains("<--"), "snippet should mark offending node: {snippet}");
        let caller = diag["caller"].as_str().expect("caller");
        assert_eq!(caller, def_name, "caller should match enclosing definition");
        assert!(schema_map.contains_key(caller), "caller {caller} missing from schemas");
        let callee = diag["callee"].as_str().expect("callee");
        if def_name == "demo.main/broken-helper-call" {
          assert_eq!(callee, "demo.main/format-count");
        } else if def_name == "demo.main/broken-aliased-call" {
          assert_eq!(callee, "demo.util/scale");
        } else if def_name == "demo.main/broken-arity-call" {
          assert_eq!(callee, "calcit.core/&list:nth");
        } else {
          assert!(
            callee == "calcit.core/+" || callee == "calcit.core/&+",
            "unexpected callee: {callee}"
          );
        }
        assert!(schema_map.contains_key(callee), "callee {callee} missing from schemas");
      }
    }

    if let Some(prev) = &reference_schemas {
      assert_eq!(prev, &report["data"]["schemas"], "summary-only should preserve schemas table");
    } else {
      reference_schemas = Some(report["data"]["schemas"].clone());
    }
  }

  // Also works without --root-cause-only.
  let full_inc_out = run_calcit(&snapshot, &["--check-only", "--all-defs", "--include-schemas", "--format", "json"]);
  assert!(!full_inc_out.status.success(), "full --include-schemas must fail");
  let full_inc_report: serde_json::Value = serde_json::from_slice(&full_inc_out.stdout).expect("parse full include-schemas JSON");
  assert_eq!(full_inc_report["data"]["include_schemas"], true);
  assert!(full_inc_report["data"].get("root_cause_only").is_none());
  assert!(!full_inc_report["data"]["schemas"].as_array().expect("schemas").is_empty());

  // EDN format parses as a single document and matches JSON schemas semantically.
  let edn_out = run_calcit(
    &snapshot,
    &[
      "--check-only",
      "--all-defs",
      "--root-cause-only",
      "--include-schemas",
      "--format",
      "edn",
    ],
  );
  assert!(!edn_out.status.success(), "EDN --include-schemas must fail");
  let edn_text = String::from_utf8_lossy(&edn_out.stdout);
  let parsed_edn = cirru_edn::parse(&edn_text).expect("EDN --include-schemas must parse as a single document");
  let cirru_edn::Edn::Map(root_map) = parsed_edn else {
    panic!("expected map EDN envelope: {edn_text}");
  };
  let Some(cirru_edn::Edn::Map(data_map)) = root_map.get(&cirru_edn::Edn::tag("data")) else {
    panic!("expected :data map in EDN envelope: {edn_text}");
  };
  assert_eq!(
    data_map.get(&cirru_edn::Edn::tag("include-schemas")),
    Some(&cirru_edn::Edn::Bool(true))
  );
  let Some(cirru_edn::Edn::List(edn_schemas)) = data_map.get(&cirru_edn::Edn::tag("schemas")) else {
    panic!("expected :schemas list in EDN: {edn_text}");
  };
  let expected_schemas = reference_schemas.as_ref().expect("reference schemas").as_array().unwrap();
  assert_eq!(edn_schemas.len(), expected_schemas.len(), "EDN and JSON schema counts must match");
  for (edn_entry, json_entry) in edn_schemas.iter().zip(expected_schemas.iter()) {
    let cirru_edn::Edn::Map(entry_map) = edn_entry else {
      panic!("expected schema entry map in EDN: {edn_entry:?}");
    };
    assert_eq!(
      entry_map.get(&cirru_edn::Edn::tag("symbol")),
      Some(&cirru_edn::Edn::str(json_entry["symbol"].as_str().unwrap()))
    );
    assert_eq!(
      entry_map.get(&cirru_edn::Edn::tag("schema")),
      Some(&cirru_edn::Edn::str(json_entry["schema"].as_str().unwrap()))
    );
  }
  assert!(edn_text.contains(":snippet"), "expected :snippet in EDN diagnostics: {edn_text}");
  assert!(edn_text.contains(":caller"), "expected :caller in EDN diagnostics: {edn_text}");
  assert!(edn_text.contains(":callee"), "expected :callee in EDN diagnostics: {edn_text}");

  // Human output (both direct and --summary-only).
  for human_args in [
    vec!["--check-only", "--all-defs", "--root-cause-only", "--include-schemas"],
    vec![
      "--check-only",
      "--all-defs",
      "--summary-only",
      "--root-cause-only",
      "--include-schemas",
    ],
  ] {
    let human_out = run_calcit(&snapshot, &human_args);
    assert!(!human_out.status.success(), "{human_args:?} must fail");
    let human = String::from_utf8_lossy(&human_out.stdout);
    assert!(human.contains("- include-schemas: true"), "{human_args:?}:\n{human}");
    assert!(human.contains("## Schemas"), "{human_args:?}:\n{human}");
    assert!(human.contains("demo.main/format-count"), "{human_args:?}:\n{human}");
    assert!(human.contains("Fn Number String $ -> String"), "{human_args:?}:\n{human}");
  }

  // Invalid --include-schemas flag combinations are rejected clearly.
  for bad_args in [
    vec!["--include-schemas"],
    vec!["--check-only", "--include-schemas"],
    vec!["--check-only", "--ns", "demo.main", "--include-schemas"],
  ] {
    let rejected = run_calcit(&snapshot, &bad_args);
    assert!(!rejected.status.success(), "{bad_args:?} must be rejected");
    assert!(
      String::from_utf8_lossy(&rejected.stderr).contains("--include-schemas"),
      "{bad_args:?}: {}",
      String::from_utf8_lossy(&rejected.stderr)
    );
  }
}

#[test]
fn retired_dynamic_path_helpers_and_pairs_map_report_removal_errors() {
  let directory = TestDirectory::create();
  let snapshot = directory.snapshot();
  let initial = r#"
{} (:about "|retired dynamic path helpers and pairs-map test") (:package |demo)
  :entries $ {}
    :default $ {} (:init-fn |demo.main/main!) (:reload-fn |demo.main/reload!) (:version |0.0.1) (:modules $ []) (:mode :native) (:feature-policy $ {} (:dynamic :allow))
  :files $ {}
    |demo.main $ %{} :FileEntry
      :ns $ %{} :CodeEntry (:doc |) (:schema nil) (:code $ quote (ns demo.main))
      :defs $ {}
        |main! $ %{} :CodeEntry (:doc |) (:examples $ [])
          :code $ quote
            defn main! () &unit
          :schema $ quote $ Fn (-> Unit)
        |reload! $ %{} :CodeEntry (:doc |) (:examples $ [])
          :code $ quote
            defn reload! () &unit
          :schema $ quote $ Fn (-> Unit)
        |probe $ %{} :CodeEntry (:doc |) (:examples $ [])
          :code $ quote
            defn probe () &unit
          :schema $ quote $ Fn (-> Unit)
"#;
  fs::write(&snapshot, initial).expect("write retired helpers test snapshot");

  let mut probe_doc = cirru_edn::parse(initial).expect("parse initial snapshot EDN");
  set_edn_default_entry_fns(&mut probe_doc, "demo.main/probe", "demo.main/reload!");

  for (expr, expected_code) in [
    ("get-in ({} (:a 1)) ([] :a)", "E_REMOVED_CORE_FUNCTION"),
    ("assoc-in ({} (:a 1)) ([] :a) 2", "E_REMOVED_CORE_FUNCTION"),
    ("update-in ({} (:a 1)) ([] :a) (fn (v) 2)", "E_REMOVED_CORE_FUNCTION"),
    ("dissoc-in ({} (:a 1)) ([] :a)", "E_REMOVED_CORE_FUNCTION"),
    ("contains-in? ({} (:a 1)) ([] :a)", "E_REMOVED_CORE_FUNCTION"),
    ("pairs-map ([] ([] :a 1))", "E_REMOVED_CORE_FUNCTION"),
    (".get-in ({} (:a 1)) ([] :a)", "E_REMOVED_SYNTAX"),
    (".get-in ([] 1 2) ([] 0)", "E_REMOVED_SYNTAX"),
    (".pairs-map ([] ([] :a 1))", "E_REMOVED_SYNTAX"),
    ("([] ([] :a 1)) .pairs-map", "E_REMOVED_SYNTAX"),
  ] {
    let form = format!("quote $ defn probe () $ {expr}");
    assert_success(
      &run_calcit(&snapshot, &["edit", "def", "demo.main/probe", "--overwrite", "--code", &form]),
      &format!("set negative probe for {expr}"),
    );
    let rejected = run_calcit(
      &snapshot,
      &[
        "--init-fn",
        "demo.main/probe",
        "--reload-fn",
        "demo.main/reload!",
        "--check-only",
        "--keep-going",
        "--format",
        "json",
      ],
    );
    assert!(!rejected.status.success(), "{expr} must fail strict check");
    let report: serde_json::Value = serde_json::from_slice(&rejected.stdout).expect("parse negative probe json");
    let row = report["data"]["definitions"]
      .as_array()
      .unwrap()
      .iter()
      .find(|row| row["definition"] == "demo.main/probe")
      .unwrap();
    assert_eq!(row["diagnostics"][0]["code"], expected_code, "{expr}: {row}");
    assert!(
      row["diagnostics"][0]["message"].as_str().is_some_and(|msg| msg.contains("0.65.0")),
      "expected 0.65.0 migration guidance for {expr}: {row}"
    );
  }
}

#[test]
fn indexed_readers_preserve_receiver_checks_and_semantics_across_aliases_and_spreads() {
  let directory = TestDirectory::create();
  let snapshot = directory.snapshot();
  let initial = r#"
{} (:about "|indexed access alias and spread test") (:package |demo)
  :entries $ {}
    :default $ {} (:init-fn |demo.main/main!) (:reload-fn |demo.main/reload!) (:version |0.0.1) (:modules $ []) (:mode :native) (:feature-policy $ {} (:dynamic :allow))
  :files $ {}
    |demo.shadow $ %{} :FileEntry
      :ns $ %{} :CodeEntry (:doc |) (:schema nil)
        :code $ quote
          ns demo.shadow
            :require
              demo.shadow :as shadow
      :defs $ {}
        |first $ %{} :CodeEntry (:doc |) (:examples $ [])
          :code $ quote
            defn first (x) x
          :schema $ quote $ Fn Number (-> Number)
        |get $ %{} :CodeEntry (:doc |) (:examples $ [])
          :code $ quote
            defn get (x k) k
          :schema $ quote $ Fn Number Tag (-> Tag)
        |run-shadowed $ %{} :CodeEntry (:doc |) (:examples $ [])
          :code $ quote
            defn run-shadowed ()
              let
                  f-alias shadow/first
                  g-alias shadow/get
                assert= 42 (shadow/first 42)
                assert= 42 (f-alias 42)
                assert= 42 (shadow/first & $ [] 42)
                assert= :x (shadow/get 42 :x)
                assert= :x (g-alias 42 :x)
                assert= :x (shadow/get & $ [] 42 :x)
                , :shadow-ok
          :schema $ quote $ Fn (-> Tag)
    |demo.main $ %{} :FileEntry
      :ns $ %{} :CodeEntry (:doc |) (:schema nil)
        :code $ quote
          ns demo.main
            :require
              demo.shadow :as shadow
      :defs $ {}
        |Item $ %{} :CodeEntry (:doc |) (:examples $ [])
          :code $ quote
            defstruct Item (:value Number)
          :schema $ quote StructDef
        |*eval-count $ %{} :CodeEntry (:doc |) (:examples $ [])
          :code $ quote
            defref *eval-count 0
          :schema $ quote $ Ref Number
        |next-list! $ %{} :CodeEntry (:doc |) (:examples $ [])
          :code $ quote
            defn next-list! ()
              swap! *eval-count inc
              [] 4 5
          :schema $ quote $ Fn (-> $ List Number) (:features :state)
        |next-map! $ %{} :CodeEntry (:doc |) (:examples $ [])
          :code $ quote
            defn next-map! ()
              swap! *eval-count inc
              {} (:a 10)
          :schema $ quote $ Fn (-> $ Map Tag Number) (:features :state)
        |next-key! $ %{} :CodeEntry (:doc |) (:examples $ [])
          :code $ quote
            defn next-key! ()
              swap! *eval-count inc
              , :a
          :schema $ quote $ Fn (-> Tag) (:features :state)
        |main! $ %{} :CodeEntry (:doc |) (:examples $ [])
          :code $ quote
            defn main! ()
              let
                  f-alias first
                  f-chain f-alias
                  l-alias last
                  n-alias nth
                  g-alias get
                  tup $ assert-type ([] 7 |ok) (Tuple Number String)
                assert-type (f-alias ([] 4)) (Option Number)
                assert-type (g-alias ({} (:a 1)) :a) (Option Number)
                assert-type (n-alias tup 0) Number
                assert-type (nth & $ [] tup 0) Number
                assert= (Some 4) (f-alias ([] 4))
                assert= (Some 4) (f-chain ([] 4))
                assert= (Some 5) (l-alias ([] 4 5))
                assert= (Some 5) (n-alias ([] 4 5) 1)
                assert= None (n-alias ([] 4 5) 9)
                assert= (Some 1) (g-alias ({} (:a 1)) :a)
                assert= None (g-alias ({} (:a 1)) :missing)
                assert= (Some |a) (f-alias |abc)
                assert= (Some |c) (l-alias |abc)
                assert= (Some |b) (n-alias |abc 1)
                assert= None (g-alias |abc 5)
                assert= (Some :some) (f-alias (Some 8))
                assert= (Some 8) (l-alias (Some 8))
                assert= (Some 8) (n-alias (Some 8) 1)
                assert= (Some 8) (g-alias (Some 8) 1)
                assert= None (g-alias (Some 8) 5)
                assert= 7 (n-alias tup 0)
                assert= 7 (nth & $ [] tup 0)
                assert= (Some 4) (first & $ [] ([] 4))
                assert= (Some 5) (last & $ [] ([] 4 5))
                assert= None (nth & $ [] ([] 4 5) 9)
                assert= (Some 1) (get & $ [] ({} (:a 1)) :a)
                assert= None (get & $ [] ({} (:a 1)) :missing)
                assert= (Some 1) (g-alias & $ [] ({} (:a 1)) :a)
                reset! *eval-count 0
                assert= (Some 4) (f-alias (next-list!))
                assert= 1 @*eval-count
                assert= (Some 4) (first & $ [] (next-list!))
                assert= 2 @*eval-count
                assert= (Some 5) (l-alias (next-list!))
                assert= 3 @*eval-count
                assert= (Some 4) (n-alias (next-list!) 0)
                assert= 4 @*eval-count
                assert= (Some 10) (g-alias (next-map!) (next-key!))
                assert= 6 @*eval-count
                assert= (Some 10) (get & $ [] (next-map!) (next-key!))
                assert= 8 @*eval-count
                let ((shadowed first))
                  let ((shadowed (fn (x) (fn-type (Fn Number (-> Number))) x)))
                    assert= 42 (shadowed 42)
                assert= :shadow-ok (shadow/run-shadowed)
                println |indexed-ok
                , &unit
          :schema $ quote $ Fn (-> Unit) (:features :state :io)
        |js-main! $ %{} :CodeEntry (:doc |) (:examples $ [])
          :code $ quote
            defn js-main! ()
              let
                  f-list $ fn (xs) (fn-type (Fn (List Number) (-> (Option Number)))) (first xs)
                  f-chain f-list
                  l-list $ fn (xs) (fn-type (Fn (List Number) (-> (Option Number)))) (last xs)
                  n-list $ fn (xs i) (fn-type (Fn (List Number) Number (-> (Option Number)))) (nth xs i)
                  g-map $ fn (m k) (fn-type (Fn (Map Tag Number) Tag (-> (Option Number)))) (get m k)
                  f-str $ fn (s) (fn-type (Fn String (-> (Option String)))) (first s)
                  l-str $ fn (s) (fn-type (Fn String (-> (Option String)))) (last s)
                  n-str $ fn (s i) (fn-type (Fn String Number (-> (Option String)))) (nth s i)
                  tup $ assert-type ([] 7 |ok) (Tuple Number String)
                assert-type (f-list ([] 4)) (Option Number)
                assert-type (g-map ({} (:a 1)) :a) (Option Number)
                assert-type (nth tup 0) Number
                assert-type (nth & $ [] tup 0) Number
                assert= (Some 4) (f-list ([] 4))
                assert= (Some 4) (f-chain ([] 4))
                assert= (Some 5) (l-list ([] 4 5))
                assert= (Some 5) (n-list ([] 4 5) 1)
                assert= None (n-list ([] 4 5) 9)
                assert= (Some 1) (g-map ({} (:a 1)) :a)
                assert= None (g-map ({} (:a 1)) :missing)
                assert= (Some |a) (f-str |abc)
                assert= (Some |c) (l-str |abc)
                assert= (Some |b) (n-str |abc 1)
                assert= 7 (nth tup 0)
                assert= 7 (nth & $ [] tup 0)
                assert= (Some 4) (first & $ [] ([] 4))
                assert= (Some 5) (last & $ [] ([] 4 5))
                assert= None (nth & $ [] ([] 4 5) 9)
                assert= (Some 1) (get & $ [] ({} (:a 1)) :a)
                assert= None (get & $ [] ({} (:a 1)) :missing)
                assert= (Some 1) (g-map & $ [] ({} (:a 1)) :a)
                reset! *eval-count 0
                assert= (Some 4) (f-list (next-list!))
                assert= 1 @*eval-count
                assert= (Some 4) (first & $ [] (next-list!))
                assert= 2 @*eval-count
                assert= (Some 5) (l-list (next-list!))
                assert= 3 @*eval-count
                assert= (Some 4) (n-list (next-list!) 0)
                assert= 4 @*eval-count
                assert= (Some 10) (g-map (next-map!) (next-key!))
                assert= 6 @*eval-count
                assert= (Some 10) (get & $ [] (next-map!) (next-key!))
                assert= 8 @*eval-count
                let ((shadowed (fn (x) (fn-type (Fn Number (-> Number))) x)))
                  assert= 42 (shadowed 42)
                assert= :shadow-ok (shadow/run-shadowed)
                println |indexed-ok
                , &unit
          :schema $ quote $ Fn (-> Unit) (:features :state :io)
        |reload! $ %{} :CodeEntry (:doc |) (:examples $ [])
          :code $ quote
            defn reload! () &unit
          :schema $ quote $ Fn (-> Unit)
        |probe $ %{} :CodeEntry (:doc |) (:examples $ [])
          :code $ quote
            defn probe () &unit
          :schema $ quote $ Fn (-> Unit)
        |probe-arg $ %{} :CodeEntry (:doc |) (:examples $ [])
          :code $ quote
            defn probe-arg (n)
              fn-type $ Fn Number (-> Dynamic)
              , &unit
          :schema $ quote $ Fn Number (-> Dynamic)
"#;
  fs::write(&snapshot, initial).expect("write indexed access snapshot");

  assert_success(
    &run_calcit(&snapshot, &["--check-only", "--all-defs"]),
    "valid indexed alias, spread, open, shadowed, and eval-count cases must pass strict check",
  );
  let native_run = run_calcit(&snapshot, &[]);
  assert_success(&native_run, "valid indexed cases must pass in native");
  assert!(
    String::from_utf8_lossy(&native_run.stdout).contains("indexed-ok"),
    "{}",
    String::from_utf8_lossy(&native_run.stdout)
  );

  let open_js_out = tempfile::tempdir_in("target").expect("temporary open JS output directory");
  let open_js_build = run_calcit(&snapshot, &["--emit-path", open_js_out.path().to_str().unwrap(), "js"]);
  assert!(
    !open_js_build.status.success(),
    "open Dynamic indexed cases must be rejected by Typed Core JS"
  );
  assert!(
    String::from_utf8_lossy(&open_js_build.stderr).contains("static-core audit rejected expression with Dynamic type"),
    "{}",
    String::from_utf8_lossy(&open_js_build.stderr)
  );

  let js_out = tempfile::tempdir_in("target").expect("temporary JS output directory");
  let js_build = run_calcit(
    &snapshot,
    &[
      "--init-fn",
      "demo.main/js-main!",
      "--reload-fn",
      "demo.main/reload!",
      "--emit-path",
      js_out.path().to_str().unwrap(),
      "js",
    ],
  );
  assert_success(&js_build, "valid static indexed cases must compile to JS");
  let module = fs::canonicalize(js_out.path().join("demo.main.mjs")).expect("generated JS module exists");
  let node_run = Command::new("node")
    .args([
      "--input-type=module",
      "-e",
      "import { pathToFileURL } from 'node:url'; import(pathToFileURL(process.env.INDEXED_TEST_MODULE).href).then(m => m.js_main_$x_())",
    ])
    .env("INDEXED_TEST_MODULE", &module)
    .output()
    .expect("node should run");
  assert!(
    node_run.status.success(),
    "JS execution failed:\nstdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&node_run.stdout),
    String::from_utf8_lossy(&node_run.stderr)
  );
  assert!(
    String::from_utf8_lossy(&node_run.stdout).contains("indexed-ok"),
    "{}",
    String::from_utf8_lossy(&node_run.stdout)
  );

  // Dynamic spreads stay on the existing spread proof/runtime boundary rather than failing E_FN_ARG_TYPE_MISMATCH.
  let dyn_spread_probe = "quote $ defn probe () $ let ((dyn-good ([] ([] 4)))) (do (assert= (Some 4) (first & dyn-good)) &unit)";
  assert_success(
    &run_calcit(
      &snapshot,
      &["edit", "def", "demo.main/probe", "--overwrite", "--code", dyn_spread_probe],
    ),
    "set dynamic spread probe",
  );
  let dyn_spread_strict = run_calcit(
    &snapshot,
    &[
      "--init-fn",
      "demo.main/probe",
      "--reload-fn",
      "demo.main/reload!",
      "--check-only",
      "--keep-going",
      "--format",
      "json",
    ],
  );
  assert!(
    !dyn_spread_strict.status.success(),
    "dynamic spread in strict mode uses spread proof"
  );
  let dyn_spread_report: serde_json::Value = serde_json::from_slice(&dyn_spread_strict.stdout).unwrap_or_else(|err| {
    panic!(
      "parse dynamic spread json failed: {err}\nstdout:\n{}\nstderr:\n{}",
      String::from_utf8_lossy(&dyn_spread_strict.stdout),
      String::from_utf8_lossy(&dyn_spread_strict.stderr)
    )
  });
  let dyn_row = dyn_spread_report["data"]["definitions"]
    .as_array()
    .unwrap()
    .iter()
    .find(|row| row["definition"] == "demo.main/probe")
    .unwrap();
  assert_eq!(dyn_row["diagnostics"][0]["code"], "E_CALL_ARGUMENT_UNPROVEN", "{dyn_row}");
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "--no-proof-audit",
        "--init-fn",
        "demo.main/probe",
        "--reload-fn",
        "demo.main/reload!",
      ],
    ),
    "dynamic spread runs cleanly without proof audit",
  );

  for (expr, expected_code, expected_path_prefix) in [
    ("first 42", "E_FN_ARG_TYPE_MISMATCH", vec![3]),
    ("last 42", "E_FN_ARG_TYPE_MISMATCH", vec![3]),
    ("nth 42 0", "E_FN_ARG_TYPE_MISMATCH", vec![3]),
    ("get 42 :x", "E_FN_ARG_TYPE_MISMATCH", vec![3]),
    ("let ((pred first)) (pred 42)", "E_FN_ARG_TYPE_MISMATCH", vec![3, 2]),
    ("let ((pred last)) (pred 42)", "E_FN_ARG_TYPE_MISMATCH", vec![3, 2]),
    ("let ((pred nth)) (pred 42 0)", "E_FN_ARG_TYPE_MISMATCH", vec![3, 2]),
    ("let ((pred get)) (pred 42 :x)", "E_FN_ARG_TYPE_MISMATCH", vec![3, 2]),
    ("let ((a first) (b a)) (b 42)", "E_FN_ARG_TYPE_MISMATCH", vec![3, 2]),
    ("first & $ [] 42", "E_FN_ARG_TYPE_MISMATCH", vec![3]),
    ("last & $ [] 42", "E_FN_ARG_TYPE_MISMATCH", vec![3]),
    ("nth & $ [] 42 0", "E_FN_ARG_TYPE_MISMATCH", vec![3]),
    ("get & $ [] 42 :x", "E_FN_ARG_TYPE_MISMATCH", vec![3]),
    ("get 42 & $ [] :x", "E_FN_ARG_TYPE_MISMATCH", vec![3]),
    ("first & $ [] & ([] 42)", "E_FN_ARG_TYPE_MISMATCH", vec![3]),
    ("let ((pred first)) (pred & $ [] 42)", "E_FN_ARG_TYPE_MISMATCH", vec![3, 2]),
    ("let ((pred get)) (pred & $ [] 42 :x)", "E_FN_ARG_TYPE_MISMATCH", vec![3, 2]),
    ("let ((pred get)) (pred (Item :value 1) :value)", "E_STRUCT_CONTRACT", vec![3, 2]),
    ("get & $ [] (Item :value 1) :value", "E_STRUCT_CONTRACT", vec![3]),
    ("get & $ [] ({} (:a 1)) 123", "E_FN_ARG_TYPE_MISMATCH", vec![3]),
    (
      "let ((k (assert-type :a Dynamic))) (get & $ [] ({} (:a 1)) k)",
      "E_ERASED_GENERIC_RELATION",
      vec![3, 2, 2, 2],
    ),
    ("nth & $ [] ([] 1 2) :bad", "E_FN_ARG_TYPE_MISMATCH", vec![3]),
    (
      "nth & $ [] (assert-type ([] 1 |a) (Tuple Number String)) 5",
      "E_TUPLE_INDEX",
      vec![3],
    ),
    ("first & $ [] 42 99", "E_FN_ARG_TYPE_MISMATCH", vec![3]),
    ("get & $ [] 42", "E_FN_ARG_TYPE_MISMATCH", vec![3]),
    ("let ((pred first)) (do (pred 42 99) &unit)", "E_ARITY", vec![]),
  ] {
    let form = format!("quote $ defn probe () $ {expr}");
    assert_success(
      &run_calcit(&snapshot, &["edit", "def", "demo.main/probe", "--overwrite", "--code", &form]),
      &format!("set negative probe for {expr}"),
    );
    let rejected = run_calcit(
      &snapshot,
      &[
        "--init-fn",
        "demo.main/probe",
        "--reload-fn",
        "demo.main/reload!",
        "--check-only",
        "--keep-going",
        "--format",
        "json",
      ],
    );
    assert!(!rejected.status.success(), "{expr} must fail strict check");
    let report: serde_json::Value = serde_json::from_slice(&rejected.stdout).expect("parse negative probe json");
    let row = report["data"]["definitions"]
      .as_array()
      .unwrap()
      .iter()
      .find(|row| row["definition"] == "demo.main/probe")
      .unwrap();
    let diagnostic = &row["diagnostics"][0];
    assert_eq!(diagnostic["code"], expected_code, "{expr}: {row}");
    let actual_path: Vec<u64> = diagnostic["path"]
      .as_array()
      .unwrap()
      .iter()
      .map(|item| item.as_u64().unwrap())
      .collect();
    assert_eq!(actual_path, expected_path_prefix, "{expr}: {row}");
  }

  for (body, expected_path) in [
    ("first n", vec![4, 1]),
    ("let ((pred first)) (pred n)", vec![4, 2, 1]),
    ("first & $ [] n", vec![4, 2, 1]),
  ] {
    let form = format!("quote $ defn probe-arg (n) (fn-type $ Fn Number (-> Dynamic)) $ {body}");
    assert_success(
      &run_calcit(&snapshot, &["edit", "def", "demo.main/probe-arg", "--overwrite", "--code", &form]),
      &format!("set probe-arg for {body}"),
    );
    let rejected = run_calcit(
      &snapshot,
      &[
        "--init-fn",
        "demo.main/probe-arg",
        "--reload-fn",
        "demo.main/reload!",
        "--check-only",
        "--keep-going",
        "--format",
        "json",
      ],
    );
    assert!(!rejected.status.success(), "{body} must fail strict check");
    let report: serde_json::Value = serde_json::from_slice(&rejected.stdout).expect("parse probe-arg json");
    let row = report["data"]["definitions"]
      .as_array()
      .unwrap()
      .iter()
      .find(|row| row["definition"] == "demo.main/probe-arg")
      .unwrap();
    let diagnostic = &row["diagnostics"][0];
    assert_eq!(diagnostic["code"], "E_FN_ARG_TYPE_MISMATCH", "{body}: {row}");
    let actual_path: Vec<u64> = diagnostic["path"]
      .as_array()
      .unwrap()
      .iter()
      .map(|item| item.as_u64().unwrap())
      .collect();
    assert_eq!(actual_path, expected_path, "{body}: {row}");
  }
}

#[test]
fn collection_updates_enforce_closed_receivers_arity_and_preserve_open_runtime_errors() {
  let directory = TestDirectory::create();
  let snapshot = directory.snapshot();
  let initial = r#"
{} (:about "|assoc/update/dissoc receiver and arity test") (:package |demo)
  :entries $ {}
    :default $ {} (:init-fn |demo.main/main!) (:reload-fn |demo.main/reload!) (:version |0.0.1) (:modules $ []) (:mode :native) (:feature-policy $ {} (:dynamic :allow))
  :files $ {}
    |demo.main $ %{} :FileEntry
      :ns $ %{} :CodeEntry (:doc |) (:schema nil) (:code $ quote (ns demo.main))
      :defs $ {}
        |Point $ %{} :CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defstruct Point (:x Number) (:label String)
          :schema $ quote StructDef
        |Box $ %{} :CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defenum Box (:item Number) (:pair Number String)
          :schema $ quote EnumDef
        |main! $ %{} :CodeEntry (:doc |) (:examples $ [])
          :code $ quote
            defn main! ()
              let
                  xs $ [] 5 9
                  xs1 $ assoc xs 0 11
                  xs2 $ update xs1 1 (fn (n) (+ n 1))
                  xs3 $ dissoc xs2 0
                  m $ {} (:a 1) (:b 2) (:c 3)
                  m1 $ assoc m :d 4
                  m2 $ update m1 :a (fn (n) (+ n 10))
                  m3 $ dissoc m2 :b :c
                  m4 $ dissoc m :missing
                  tup $ assert-type ([] 1 2) (Tuple Number Number)
                  tup-assoc $ assoc tup 0 9
                  tup-dissoc $ dissoc tup 1
                  p $ Point :x 3 :label |hi
                  p1 $ assoc p :x 8
                  p2 $ update p1 :label (fn (s) (&str:concat s |!))
                  p3 $ update p2 :missing (fn (v) (raise |unexpected))
                  b $ Box :item 7
                  b1 $ assoc b 1 20
                  b2 $ update (Box :item 20) 1 (fn (v) (+ (decode-map-as v Number) 2))
                  calls $ ref 0
                  order-assoc $ assoc
                    do (assert= 0 @calls) (swap! calls inc) ([] 1 2)
                    do (assert= 1 @calls) (swap! calls inc) 0
                    do (assert= 2 @calls) (swap! calls inc) 9
                  order-update $ update
                    do (assert= 3 @calls) (swap! calls inc) ({} (:k 1))
                    do (assert= 4 @calls) (swap! calls inc) :k
                    do
                      assert= 5 @calls
                      swap! calls inc
                      fn (v) (assert= 6 @calls) (swap! calls inc) (+ v 5)
                  order-dissoc $ dissoc
                    do (assert= 7 @calls) (swap! calls inc) ({} (:a 1) (:b 2) (:c 3))
                    do (assert= 8 @calls) (swap! calls inc) :a
                    do (assert= 9 @calls) (swap! calls inc) :b
                assert-type xs1 $ List Number
                assert-type xs2 $ List Number
                assert-type xs3 $ List Number
                assert-type m1 $ Map Tag Number
                assert-type m2 $ Map Tag Number
                assert-type m3 $ Map Tag Number
                assert-type tup-assoc $ List Number
                assert-type tup-dissoc $ List Number
                assert-type p1 Point
                assert-type p2 Point
                assert= ([] 10) xs3
                assert= ({} (:a 11) (:d 4)) m3
                assert= m m4
                assert= ([] 9 2) tup-assoc
                assert= ([] 1) tup-dissoc
                assert= 8 (:x p1)
                assert= |hi! (:label p2)
                assert= p2 p3
                assert= (Box :item 20) b1
                assert= (Box :item 22) b2
                assert= ([] 9 2) order-assoc
                assert= ({} (:k 6)) order-update
                assert= ({} (:c 3)) order-dissoc
                assert= 10 @calls
                , &unit
          :schema $ quote $ Fn (-> Unit)
        |js-main! $ %{} :CodeEntry (:doc |) (:examples $ [])
          :code $ quote
            defn js-main! ()
              let
                  xs $ [] 5 9
                  xs1 $ assoc xs 0 11
                  xs2 $ update xs1 1 (fn (n) (+ n 1))
                  xs3 $ dissoc xs2 0
                  m $ {} (:a 1) (:b 2) (:c 3)
                  m1 $ assoc m :d 4
                  m2 $ update m1 :a (fn (n) (+ n 10))
                  m3 $ dissoc m2 :b :c
                  m4 $ dissoc m :missing
                  tup $ assert-type ([] 1 2) (Tuple Number Number)
                  tup-assoc $ assoc tup 0 9
                  tup-dissoc $ dissoc tup 1
                  p $ Point :x 3 :label |hi
                  p1 $ assoc p :x 8
                  p2 $ update p1 :label (fn (s) (&str:concat s |!))
                  b $ Box :item 7
                  b1 $ assoc b 1 20
                  calls $ ref 0
                  order-assoc $ assoc
                    do (assert= 0 @calls) (swap! calls inc) ([] 1 2)
                    do (assert= 1 @calls) (swap! calls inc) 0
                    do (assert= 2 @calls) (swap! calls inc) 9
                  order-update $ update
                    do (assert= 3 @calls) (swap! calls inc) ({} (:k 1))
                    do (assert= 4 @calls) (swap! calls inc) :k
                    do
                      assert= 5 @calls
                      swap! calls inc
                      fn (v) (assert= 6 @calls) (swap! calls inc) (+ v 5)
                  order-dissoc $ dissoc
                    do (assert= 7 @calls) (swap! calls inc) ({} (:a 1) (:b 2) (:c 3))
                    do (assert= 8 @calls) (swap! calls inc) :a
                    do (assert= 9 @calls) (swap! calls inc) :b
                assert= ([] 10) xs3
                assert= ({} (:a 11) (:d 4)) m3
                assert= m m4
                assert= ([] 9 2) tup-assoc
                assert= ([] 1) tup-dissoc
                assert= 8 (:x p1)
                assert= |hi! (:label p2)
                assert= (Box :item 20) b1
                assert= ([] 9 2) order-assoc
                assert= ({} (:k 6)) order-update
                assert= ({} (:c 3)) order-dissoc
                assert= 10 @calls
                , &unit
          :schema $ quote $ Fn (-> Unit) (:features :state)
        |reload! $ %{} :CodeEntry (:doc |) (:examples $ [])
          :code $ quote
            defn reload! () &unit
          :schema $ quote $ Fn (-> Unit)
        |probe $ %{} :CodeEntry (:doc |) (:examples $ [])
          :code $ quote
            defn probe () &unit
          :schema $ quote $ Fn (-> Unit)
"#;
  fs::write(&snapshot, initial).expect("write collection update test snapshot");
  assert_success(
    &run_calcit(&snapshot, &["--check-only", "--all-defs"]),
    "valid collection updates and open runtime checks must pass strict check",
  );
  assert_success(&run_calcit(&snapshot, &[]), "valid collection updates must run cleanly on native");

  let js_out = directory.0.join("js-out");
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "--init-fn",
        "demo.main/js-main!",
        "--reload-fn",
        "demo.main/reload!",
        "--emit-path",
        js_out.to_str().unwrap(),
        "js",
      ],
    ),
    "valid closed collection updates must emit JS cleanly",
  );
  let js_run = Command::new("node")
    .current_dir(&directory.0)
    .args([
      "--input-type=module",
      "-e",
      "import { js_main_$x_ } from './js-out/demo.main.mjs'; js_main_$x_();",
    ])
    .output()
    .expect("node should execute emitted JS");
  assert_success(&js_run, "valid closed collection updates must run cleanly in generated JS");

  let mut probe_doc = cirru_edn::parse(initial).expect("parse initial snapshot EDN");
  set_edn_default_entry_fns(&mut probe_doc, "demo.main/probe", "demo.main/reload!");

  for (expr, expected_code) in [
    ("assoc 42 :x 1", "E_FN_ARG_TYPE_MISMATCH"),
    ("update 42 :x (fn (x) x)", "E_FN_ARG_TYPE_MISMATCH"),
    ("dissoc 42 :x", "E_FN_ARG_TYPE_MISMATCH"),
    (
      "let ((d (assert-type 42 Dynamic))) (assoc d :x 1)",
      "E_GENERIC_WHERE_BOUND_MISMATCH",
    ),
    ("let ((d (assert-type 42 Dynamic))) (dissoc d :x)", "E_GENERIC_WHERE_BOUND_MISMATCH"),
    ("dissoc ({} (:a 1))", "E_ARITY"),
    ("dissoc ([] 5 9)", "E_ARITY"),
    ("dissoc ([] 5 9) 0 1", "E_ARITY"),
    ("dissoc ([] 5 9) & ([])", "E_ARITY"),
    ("dissoc ([] 5 9) & ([] 0 1)", "E_ARITY"),
    ("dissoc ({} (:a 1)) & ([])", "E_ARITY"),
    ("assoc & ([] 42 :x 1)", "E_FN_ARG_TYPE_MISMATCH"),
    ("update & ([] 42 :x (fn (x) x))", "E_ERASED_GENERIC_RELATION"),
    ("dissoc & ([] 42 :x)", "E_FN_ARG_TYPE_MISMATCH"),
    ("let ((f assoc)) (f 42 :x 1)", "E_FN_ARG_TYPE_MISMATCH"),
    ("let ((f update)) (f 42 :x (fn (x) x))", "E_GENERIC_WHERE_BOUND_MISMATCH"),
    ("let ((f dissoc)) (f 42 :x)", "E_FN_ARG_TYPE_MISMATCH"),
    ("let ((f dissoc)) (f ([] 5 9) 0 1)", "E_ARITY"),
    ("let ((f dissoc)) (f ({} (:a 1)))", "E_ARITY"),
    (".assoc 42 :x 1", "E_UNKNOWN_METHOD"),
    ("42 .assoc :x 1", "E_UNKNOWN_METHOD"),
    (".update 42 :x (fn (x) x)", "E_UNKNOWN_METHOD"),
    (".dissoc 42 :x", "E_UNKNOWN_METHOD"),
    (".dissoc ([] 5 9)", "E_ARITY"),
    (".dissoc ([] 5 9) 0 1", "E_ARITY"),
    (".dissoc ({} (:a 1))", "E_ARITY"),
    ("assoc |abc 0 |z", "E_FN_ARG_TYPE_MISMATCH"),
    ("update |abc 0 (fn (x) x)", "E_GENERIC_WHERE_BOUND_MISMATCH"),
    ("dissoc |abc 0", "E_FN_ARG_TYPE_MISMATCH"),
    ("assoc (#{} 1) 1 2", "E_FN_ARG_TYPE_MISMATCH"),
    ("update (#{} 1) 1 (fn (x) x)", "E_GENERIC_WHERE_BOUND_MISMATCH"),
    ("dissoc (#{} 1) 1", "E_FN_ARG_TYPE_MISMATCH"),
    ("assoc &unit :x 1", "E_FN_ARG_TYPE_MISMATCH"),
    ("update &unit :x (fn (x) x)", "E_GENERIC_WHERE_BOUND_MISMATCH"),
    ("dissoc &unit :x", "E_FN_ARG_TYPE_MISMATCH"),
    ("assoc (any:box 1) :x 2", "E_FN_ARG_TYPE_MISMATCH"),
    ("dissoc (Box :item 1) 0", "E_FN_ARG_TYPE_MISMATCH"),
    ("dissoc (Point :x 1 :label |a) :x", "E_FN_ARG_TYPE_MISMATCH"),
    (
      "let ((t (assert-type ([] 1 |a) (Tuple Number String)))) (assoc t 0 9)",
      "E_FN_ARG_TYPE_MISMATCH",
    ),
    (
      "let ((t (assert-type ([] 1 |a) (Tuple Number String)))) (update t 0 (fn (x) x))",
      "E_GENERIC_WHERE_BOUND_MISMATCH",
    ),
    (
      "let ((t (assert-type ([] 1 |a) (Tuple Number String)))) (dissoc t 0)",
      "E_FN_ARG_TYPE_MISMATCH",
    ),
    ("let ((b (dyn:box ([] 1) Debug))) (assoc b 0 2)", "E_FN_ARG_TYPE_MISMATCH"),
    (
      "let ((b (dyn:box ([] 1) Debug))) (update b 0 (fn (x) x))",
      "E_GENERIC_WHERE_BOUND_MISMATCH",
    ),
    ("let ((b (dyn:box ([] 1) Debug))) (dissoc b 0)", "E_FN_ARG_TYPE_MISMATCH"),
    ("assoc ([] 1 2) :bad 3", "E_FN_ARG_TYPE_MISMATCH"),
    ("assoc ([] 1 2) 0 :bad", "E_FN_ARG_TYPE_MISMATCH"),
    ("assoc ({} (:a 1)) |bad 2", "E_FN_ARG_TYPE_MISMATCH"),
    ("assoc ({} (:a 1)) :a |bad", "E_FN_ARG_TYPE_MISMATCH"),
    ("assoc (Point :x 1 :label |a) 0 2", "E_FN_ARG_TYPE_MISMATCH"),
    ("update (Point :x 1 :label |a) 0 (fn (x) x)", "E_FN_ARG_TYPE_MISMATCH"),
    ("update (Point :x 1 :label |a) |x (fn (x) x)", "E_FN_ARG_TYPE_MISMATCH"),
    ("update (Point :x 1 :label |a) :x (fn (x) |bad)", "E_FN_ARG_TYPE_MISMATCH"),
    ("update (Box :item 1) :bad (fn (x) x)", "E_FN_ARG_TYPE_MISMATCH"),
    ("dissoc ([] 5 9) :bad", "E_FN_ARG_TYPE_MISMATCH"),
    ("dissoc ({} (:a 1) (:b 2)) :a |bad", "E_FN_ARG_TYPE_MISMATCH"),
  ] {
    let form = format!("quote $ defn probe () ({expr}) &unit");
    set_edn_def(&mut probe_doc, "demo.main", "probe", &form, true);
    let outcome = check_default_edn_doc(&probe_doc);
    let diag = format_check_diagnostics(&outcome);
    assert!(!outcome.is_ok(), "{expr} must fail strict check");
    let matched_coord = outcome
      .warnings
      .iter()
      .chain(outcome.blocking_advisories.iter())
      .find(|w| w.location().ns.as_ref() == "demo.main" && w.location().def.as_ref() == "probe" && w.code() == Some(expected_code))
      .map(|w| w.location().coord.clone())
      .or_else(|| {
        outcome
          .error
          .as_ref()
          .filter(|e| e.code.as_deref() == Some(expected_code))
          .map(|e| e.location.as_ref().map(|loc| loc.coord.clone()).unwrap_or_default())
      })
      .unwrap_or_else(|| panic!("{expr}: expected {expected_code} in:\n{diag}"));
    if expected_code != "E_UNKNOWN_METHOD" {
      assert!(!matched_coord.is_empty(), "{expr}: diagnostic must carry call-site path:\n{diag}");
    }
  }
}

#[test]
fn static_core_flag_checks_portable_subset_and_enforces_boundaries() {
  let directory = TestDirectory::create();
  let snapshot = directory.snapshot();

  let portable_snapshot = r#"
{} (:package |app)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'app.main $ %{} 'FileEntry
      :defs $ {}
        'Point $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defstruct Point (:x Number) (:y Number)
        'Choice $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defenum Choice (:left Number) (:right String)
        'Value $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defunion Value Number Point
        'CountAlias $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ deftype CountAlias 'Number
        'sum-point $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn sum-point (p)
            fn-type $ Fn Point (-> Number)
            + (:x p) (:y p)
        'show-value $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn show-value (v)
            fn-type $ Fn Value (-> Number)
            match v
              (Number n) n
              (Point p) (sum-point p)
        'main! $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn main! ()
            fn-type $ Fn (-> CountAlias)
            show-value (Point :x 1 :y 2)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.main
"#;
  fs::write(&snapshot, portable_snapshot).expect("write portable snapshot");

  let ns_check = run_calcit(
    &snapshot,
    &["--check-only", "--ns", "app.main", "--static-core", "--format", "json"],
  );
  assert_success(&ns_check, "--check-only --ns app.main --static-core");
  let ns_report: serde_json::Value = serde_json::from_slice(&ns_check.stdout).expect("parse ns static-core json");
  assert_eq!(ns_report["command"], "analyze.check-public");
  assert_eq!(ns_report["data"]["target"], "static-core");
  assert_eq!(ns_report["data"]["filters"]["static_core"], true);
  assert_eq!(ns_report["data"]["summary"]["passed"], true);

  let all_defs_check = run_calcit(&snapshot, &["--check-only", "--all-defs", "--static-core"]);
  assert_success(&all_defs_check, "--check-only --all-defs --static-core");

  let invalid_flags = run_calcit(&snapshot, &["--static-core"]);
  assert!(!invalid_flags.status.success(), "--static-core without --check-only must fail");

  let incompatible_inc = run_calcit(&snapshot, &["--check-only", "--incremental", "--static-core"]);
  assert!(!incompatible_inc.status.success(), "--static-core with --incremental must fail");

  let non_portable_snapshot = r#"
{} (:package |app)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'app.main $ %{} 'FileEntry
      :defs $ {}
        'bad-js $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn bad-js (x)
            fn-type $ Fn String (-> Unit)
            .!log js/console x
        'bad-wasi $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn bad-wasi ()
            fn-type $ Fn (-> String)
            let ((p $ FsPath :value |demo.txt))
              match (.read-text p)
                (:ok s) s
                (:err e) e
        'bad-dynamic $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn bad-dynamic (x)
            fn-type $ Fn Dynamic (-> String)
            , |dyn
        'bad-reflect $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn bad-reflect (x)
            fn-type $ Fn (List Number) (-> Bool) (:open :reflect)
            list? x
        'bad-nil $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn bad-nil ()
            fn-type $ Fn (-> Unit)
            let ((_x nil))
              , &unit
        'main! $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn main! ()
            fn-type $ Fn (-> Unit)
            , &unit
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.main
"#;
  fs::write(&snapshot, non_portable_snapshot).expect("write non-portable snapshot");

  let ns_fail = run_calcit(
    &snapshot,
    &["--check-only", "--ns", "app.main", "--static-core", "--format", "json"],
  );
  assert_eq!(ns_fail.status.code(), Some(1), "non-portable namespace must fail static-core");
  let fail_report: serde_json::Value = serde_json::from_slice(&ns_fail.stdout).expect("parse failing static-core json");
  assert_eq!(fail_report["data"]["summary"]["passed"], false);
  let failed_defs = fail_report["data"]["definitions"].as_array().unwrap();
  let diagnostics = fail_report["diagnostics"].as_array().unwrap();
  for def_name in [
    "app.main/bad-js",
    "app.main/bad-wasi",
    "app.main/bad-dynamic",
    "app.main/bad-reflect",
    "app.main/bad-nil",
  ] {
    let row = failed_defs
      .iter()
      .find(|row| row["id"] == def_name)
      .unwrap_or_else(|| panic!("missing failure row for {def_name}: {fail_report}"));
    assert_eq!(row["status"], "failed", "{def_name} should fail: {row}");
    let expected_code = if def_name == "app.main/bad-nil" {
      "E_NIL_LITERAL_FORBIDDEN"
    } else {
      "E_STATIC_CORE_BOUNDARY"
    };
    assert!(
      diagnostics
        .iter()
        .any(|d| d["definition"] == def_name && d["code"] == expected_code),
      "{def_name} expected {expected_code} in {diagnostics:?}"
    );
  }

  // `bad-nil` keeps a closed signature, so only the literal can reject it.
  assert!(
    diagnostics
      .iter()
      .any(|d| d["definition"] == "app.main/bad-nil"
        && d["message"].as_str().is_some_and(|message| message.contains("bare `nil` literal"))),
    "expected the nil-literal reason for app.main/bad-nil in {diagnostics:?}"
  );

  let all_defs_fail = run_calcit(
    &snapshot,
    &["--check-only", "--all-defs", "--static-core", "--keep-going", "--format", "json"],
  );
  assert_eq!(all_defs_fail.status.code(), Some(1));
  let all_defs_report: serde_json::Value =
    serde_json::from_slice(&all_defs_fail.stdout).expect("parse all-defs failing static-core json");
  assert_eq!(all_defs_report["command"], "check-only");
  assert_eq!(all_defs_report["data"]["status"], "failed");
}

#[test]
fn static_core_cli_covers_union_buffers_nested_hints_qualified_procs_js_imports_and_query_layers() {
  let directory = TestDirectory::create();
  let snapshot = directory.snapshot();

  let portable_union_snapshot = r#"
{} (:package |app)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'app.main $ %{} 'FileEntry
      :defs $ {}
        'BufOrNum $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defunion BufOrNum Number Buffer
        'RefOrNum $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defunion RefOrNum Number (Ref Number)
        'read-buf $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn read-buf (v)
            fn-type $ Fn BufOrNum (-> Number)
            match v
              (Number n) n
              (Buffer _b) 0
        'read-ref $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn read-ref (v)
            fn-type $ Fn RefOrNum (-> Number)
            match v
              (Number n) n
              (Ref r) @r
        'main! $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn main! ()
            fn-type $ Fn (-> Number)
            + (read-buf 1) (read-ref 2)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.main
"#;
  fs::write(&snapshot, portable_union_snapshot).expect("write portable union snapshot");
  assert_success(
    &run_calcit(&snapshot, &["--check-only", "--ns", "app.main", "--static-core"]),
    "defunion match on Buffer and Ref under --static-core",
  );

  let non_portable_snapshot = r#"
{} (:package |app)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'app.host $ %{} 'FileEntry
      :defs $ {}
        'CounterHost $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ deftrait CounterHost (.inc $ Fn Self (-> Number))
          :ffi $ {} (:kind :external-object) (:target :browser)
        'use-counter-host $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn use-counter-host (host)
            fn-type $ Fn CounterHost (-> Number)
            .inc host
          :schema $ quote $ Fn app.host/CounterHost (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.host
    'app.main $ %{} 'FileEntry
      :defs $ {}
        'bad-nested-dyn $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn bad-nested-dyn ()
            fn-type $ Fn (-> Unit)
            let ((f $ fn (x)
                fn-type $ Fn Dynamic (-> String)
                , |ok))
              , &unit
        'bad-nested-js-ffi $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn bad-nested-js-ffi ()
            fn-type $ Fn (-> Unit)
            let ((f $ fn (x)
                fn-type $ Fn String (-> String) (:features :js-ffi)
                , x))
              , &unit
        'bad-unix-time $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn bad-unix-time ()
            fn-type $ Fn (-> Number)
            unix-time-ms
        'bad-qualified-list? $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn bad-qualified-list? (xs)
            fn-type $ Fn (List Number) (-> Bool)
            calcit.core/list? xs
        'bad-aliased-list? $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn bad-aliased-list? (xs)
            fn-type $ Fn (List Number) (-> Bool)
            c/list? xs
        'bad-fs-exists $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn bad-fs-exists (p)
            fn-type $ Fn String (-> Bool)
            fs/existsSync p
        'bad-buffer-pred $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn bad-buffer-pred (b)
            fn-type $ Fn Buffer (-> Bool)
            buffer? b
        'use-fspath $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn use-fspath ()
            fn-type $ Fn (-> String)
            let ((p $ FsPath :value |demo.txt))
              match (.read-text p)
                (:ok s) s
                (:err e) e
        'use-stdin $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn use-stdin ()
            fn-type $ Fn (-> (Result String String))
            read-stdin-text
        'shadowed-exists $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn shadowed-exists (exists?)
            fn-type $ Fn Bool (-> Bool)
            , exists?
        'main! $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn main! ()
            fn-type $ Fn (-> Unit)
            , &unit
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.main
          :require
            |fs :as fs
            calcit.core :as c
"#;
  fs::write(&snapshot, non_portable_snapshot).expect("write non-portable static-core snapshot");

  let ns_fail = run_calcit(
    &snapshot,
    &["--check-only", "--ns", "app.main", "--static-core", "--format", "json"],
  );
  assert_eq!(ns_fail.status.code(), Some(1), "non-portable namespace must fail static-core");
  let fail_report: serde_json::Value = serde_json::from_slice(&ns_fail.stdout).expect("parse failing static-core json");
  let diagnostics = fail_report["diagnostics"].as_array().unwrap();
  for def_name in [
    "app.main/bad-nested-dyn",
    "app.main/bad-nested-js-ffi",
    "app.main/bad-unix-time",
    "app.main/bad-qualified-list?",
    "app.main/bad-aliased-list?",
    "app.main/bad-fs-exists",
    "app.main/bad-buffer-pred",
  ] {
    let expected_code = if def_name == "app.main/bad-nil" {
      "E_NIL_LITERAL_FORBIDDEN"
    } else {
      "E_STATIC_CORE_BOUNDARY"
    };
    assert!(
      diagnostics
        .iter()
        .any(|d| d["definition"] == def_name && d["code"] == expected_code),
      "{def_name} expected {expected_code} in {diagnostics:?}"
    );
  }

  for (def_id, expected_layer) in [
    ("app.main/use-fspath", "wasi-host-boundary"),
    ("app.main/use-stdin", "wasi-host-boundary"),
    ("app.host/use-counter-host", "js-ffi-boundary"),
    ("app.main/shadowed-exists", "static-core"),
    ("app.main/bad-nested-dyn", "dynamic-boundary"),
    ("app.main/bad-aliased-list?", "dynamic-boundary"),
  ] {
    for command in ["def", "context"] {
      let query_out = run_calcit(&snapshot, &["query", command, def_id, "--format", "json"]);
      assert_success(&query_out, &format!("query {command} {def_id}"));
      let report: serde_json::Value = serde_json::from_slice(&query_out.stdout).expect("parse query json");
      assert_eq!(
        report["data"]["layer"], expected_layer,
        "query {command} {def_id} layer mismatch: {report}"
      );
    }
  }
}

#[test]
fn open_ref_cache_passes_weak_type_gates_and_fails_static_core() {
  let directory = TestDirectory::create();
  let snapshot = directory.snapshot();
  fs::write(
    &snapshot,
    r#"{} (:package |app)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    |app.main $ %{} :FileEntry
      :ns $ %{} :NsEntry (:doc |)
        :code $ quote $ ns app.main
      :defs $ {}
        |*cache $ %{} :CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defref *cache $ {}
          :schema $ quote $ Ref Dynamic (:open :host)
        |main! $ %{} :CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn main! () &unit
          :schema $ quote $ Fn (-> Unit)
"#,
  )
  .expect("write open ref cache snapshot");

  let check = run_calcit(&snapshot, &["--check-only"]);
  assert_success(&check, "check-only on open defref cache");
  let combined = format!(
    "{}{}",
    String::from_utf8_lossy(&check.stdout),
    String::from_utf8_lossy(&check.stderr)
  );
  assert!(
    !combined.contains("W_OPEN_FAMILY"),
    "reviewed Ref (:open :host) must not trigger W_OPEN_FAMILY:\n{combined}"
  );

  let weak = run_calcit(&snapshot, &["analyze", "weak-types", "--ns", "app.main", "--format", "json"]);
  assert_success(&weak, "analyze weak-types on open defref cache");
  let weak_json: serde_json::Value = serde_json::from_slice(&weak.stdout).expect("parse weak-types json");
  assert_eq!(weak_json["data"]["summary"]["intents"]["unresolved"].as_u64(), Some(0));
  assert_eq!(weak_json["data"]["summary"]["intents"]["intentional-open"].as_u64(), Some(1));

  let coverage = run_calcit(
    &snapshot,
    &[
      "analyze",
      "weak-types",
      "--only",
      "coverage",
      "--ns",
      "app.main",
      "--format",
      "json",
    ],
  );
  assert_success(&coverage, "analyze weak-types --only coverage on open defref cache");
  let cov_json: serde_json::Value = serde_json::from_slice(&coverage.stdout).expect("parse coverage json");
  assert_eq!(cov_json["data"]["summary"]["levels"]["partial"].as_u64(), Some(0));
  assert_eq!(cov_json["data"]["summary"]["levels"]["full"].as_u64(), Some(2));
  let cache_row = cov_json["data"]["definitions"]
    .as_array()
    .expect("definitions")
    .iter()
    .find(|row| row["id"] == "app.main/*cache")
    .expect("*cache coverage row");
  assert_eq!(cache_row["coverage"], "full");
  assert_eq!(cache_row["data_type"], "ref<dynamic (:open :host)>");

  let static_core = run_calcit(&snapshot, &["--check-only", "--ns", "app.main", "--static-core"]);
  assert!(
    !static_core.status.success(),
    "--static-core must still reject open Ref (:open :host)"
  );
  let static_core_text = format!(
    "{}{}",
    String::from_utf8_lossy(&static_core.stdout),
    String::from_utf8_lossy(&static_core.stderr)
  );
  assert!(
    static_core_text.contains("E_STATIC_CORE_BOUNDARY"),
    "expected E_STATIC_CORE_BOUNDARY in:\n{static_core_text}"
  );

  for command in ["def", "context"] {
    let query_cache = run_calcit(&snapshot, &["query", command, "app.main/*cache", "--format", "json"]);
    assert_success(&query_cache, &format!("query {command} app.main/*cache"));
    let report: serde_json::Value = serde_json::from_slice(&query_cache.stdout).expect("parse query cache json");
    assert_eq!(report["data"]["layer"], "dynamic-boundary", "{command}: {report}");

    let query_main = run_calcit(&snapshot, &["query", command, "app.main/main!", "--format", "json"]);
    assert_success(&query_main, &format!("query {command} app.main/main!"));
    let report_main: serde_json::Value = serde_json::from_slice(&query_main.stdout).expect("parse query main json");
    assert_eq!(report_main["data"]["layer"], "static-core", "{command}: {report_main}");
  }
}

#[test]
fn contextual_fn_parameters_infer_in_struct_map_enum_and_generic_calls() {
  let directory = TestDirectory::create();
  let snapshot = directory.snapshot();
  fs::write(
    &snapshot,
    r#"{} (:package |app)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    |app.main $ %{} :FileEntry
      :ns $ %{} :NsEntry (:doc |)
        :code $ quote $ ns app.main
      :defs $ {}
        |HandlerBox $ %{} :CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defstruct HandlerBox
            :cb $ Fn Number (-> Number)
          :schema $ quote StructDef
        |make-struct-handler $ %{} :CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn make-struct-handler ()
            HandlerBox :cb $ fn (x) (+ x 1)
          :schema $ quote $ Fn (-> HandlerBox)
        |assoc-struct-handler $ %{} :CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn assoc-struct-handler (box)
            assoc box :cb $ fn (x) (+ x 2)
          :schema $ quote $ Fn HandlerBox (-> HandlerBox)
        |make-map-handlers $ %{} :CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn make-map-handlers ()
            {}
              :inc $ fn (x) (+ x 1)
          :schema $ quote $ Fn (-> (Map Tag (Fn Number (-> Number))))
        |make-some-handler $ %{} :CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn make-some-handler ()
            Some $ fn (x) (+ x 1)
          :schema $ quote $ Fn (-> (Option (Fn Number (-> Number))))
        |make-ok-handler $ %{} :CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn make-ok-handler ()
            Result :ok $ fn (x) (+ x 1)
          :schema $ quote $ Fn (-> (Result (Fn Number (-> Number)) String))
        |make-err-handler $ %{} :CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn make-err-handler ()
            Result :err $ fn (msg) (&str:count msg)
          :schema $ quote $ Fn (-> (Result Number (Fn String (-> Number))))
        |wrap-fn-result $ %{} :CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn wrap-fn-result (f)
            Result :ok f
          :schema $ quote $ Fn (Fn A (-> B)) (-> (Result (Fn A (-> B)) String)) (:generics A B)
        |use-generic-wrap $ %{} :CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn use-generic-wrap ()
            wrap-fn-result $ fn (x) (+ x 1)
          :schema $ quote $ Fn (-> (Result (Fn Number (-> Number)) String))
        |apply-later $ %{} :CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn apply-later (f x)
            f x
          :schema $ quote $ Fn (Fn A (-> B)) A (-> B) (:generics A B)
        |use-apply-later $ %{} :CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn use-apply-later ()
            apply-later (fn (x) (+ x 1)) 10
          :schema $ quote $ Fn (-> Number)
        |main! $ %{} :CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn main! ()
            let
                box $ make-struct-handler
                updated $ assoc-struct-handler box
                handlers $ make-map-handlers
                opt-handler $ make-some-handler
                ok-handler $ make-ok-handler
                err-handler $ make-err-handler
                wrapped $ use-generic-wrap
              assert= 2 $ (:cb box) 1
              assert= 3 $ (:cb updated) 1
              assert= 11 $ use-apply-later
              assert= 6 $ (.unwrap-or (&map:get handlers :inc) (fn (n) n)) 5
              assert= 6 $ (.unwrap-or opt-handler (fn (n) n)) 5
              assert= 6 $ (.unwrap-or ok-handler (fn (n) n)) 5
              match err-handler
                (:err f) (assert= 3 $ f |hey)
                (:ok _) (assert= true false)
              assert= 6 $ (.unwrap-or wrapped (fn (n) n)) 5
              , &unit
          :schema $ quote $ Fn (-> Unit)
"#,
  )
  .expect("write positive contextual fn snapshot");

  assert_success(&run_calcit(&snapshot, &["--check-only"]), "positive contextual fn check");
  let run = run_calcit(&snapshot, &[]);
  assert_success(&run, "positive contextual fn run");

  // Negative cases: contextual parameters are strictly typed as Number / String, so
  // incompatible operations inside those inferred callbacks must still fail cleanly.
  let bad_snapshot = directory.snapshot();
  fs::write(
    &bad_snapshot,
    r#"{} (:package |app)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    |app.main $ %{} :FileEntry
      :ns $ %{} :NsEntry (:doc |)
        :code $ quote $ ns app.main
      :defs $ {}
        |HandlerBox $ %{} :CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defstruct HandlerBox
            :cb $ Fn Number (-> Number)
          :schema $ quote StructDef
        |bad-struct-handler $ %{} :CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn bad-struct-handler ()
            HandlerBox :cb $ fn (x) (&str:count x)
          :schema $ quote $ Fn (-> HandlerBox)
        |bad-map-handler $ %{} :CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn bad-map-handler ()
            {}
              :inc $ fn (x) (&str:count x)
          :schema $ quote $ Fn (-> (Map Tag (Fn Number (-> Number))))
        |bad-result-handler $ %{} :CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn bad-result-handler ()
            Result :ok $ fn (x) (&str:count x)
          :schema $ quote $ Fn (-> (Result (Fn Number (-> Number)) String))
        |wrap-fn-result $ %{} :CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn wrap-fn-result (f)
            Result :ok f
          :schema $ quote $ Fn (Fn A (-> B)) (-> (Result (Fn A (-> B)) String)) (:generics A B)
        |bad-generic-wrap $ %{} :CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn bad-generic-wrap ()
            wrap-fn-result $ fn (x) (&str:count x)
          :schema $ quote $ Fn (-> (Result (Fn Number (-> Number)) String))
        |main! $ %{} :CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn main! () &unit
          :schema $ quote $ Fn (-> Unit)
"#,
  )
  .expect("write negative contextual fn snapshot");

  let bad_check = run_calcit(&bad_snapshot, &["--check-only", "--all-defs", "--keep-going", "--format", "json"]);
  assert!(
    !bad_check.status.success(),
    "mismatched contextual callback bodies must fail strict check"
  );
  let report: serde_json::Value = serde_json::from_slice(&bad_check.stdout).expect("parse negative check json");
  let defs = report["data"]["definitions"].as_array().expect("definitions array");
  for name in [
    "app.main/bad-struct-handler",
    "app.main/bad-map-handler",
    "app.main/bad-result-handler",
    "app.main/bad-generic-wrap",
  ] {
    let row = defs
      .iter()
      .find(|row| row["definition"] == name)
      .unwrap_or_else(|| panic!("missing definition row for {name}: {report}"));
    assert_eq!(row["status"], "failed", "{name} should fail strict check: {row}");
  }
}

#[test]
fn feature_policy_dynamic_isolates_weak_types_to_ffi_and_open_boundaries() {
  let directory = TestDirectory::create();
  let snapshot = directory.snapshot();

  let build_snapshot = |policy_cirru: &str| {
    format!(
      r#"
{{}} (:package |app)
  :entries $ {{}}
    :default $ {{}} (:description |) (:init-fn 'app.main/main!) (:mode :js) (:reload-fn 'app.main/main!) (:target :browser)
      :feature-policy $ {policy_cirru}
      :modules $ []
      :type-slots $ {{}}
  :files $ {{}}
    |app.main $ %{{}} :FileEntry
      :ns $ %{{}} :NsEntry (:doc |)
        :code $ quote $ ns app.main
      :defs $ {{}}
        |BadBox $ %{{}} :CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defstruct BadBox (:payload Dynamic)
        |*unannotated $ %{{}} :CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defref *unannotated $ {{}}
        |*cache $ %{{}} :CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defref *cache $ {{}}
          :schema $ quote $ Ref Dynamic (:open :host)
        |bad-dyn-fn $ %{{}} :CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn bad-dyn-fn (x)
            , |dyn
          :schema $ quote $ Fn Dynamic (-> String)
        |bad-coerce $ %{{}} :CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn bad-coerce (x)
            unsafe-coerce x String
          :schema $ quote $ Fn Number (-> String) (:features :erased-cache)
        |open-decode $ %{{}} :CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn open-decode (x)
            , |ok
          :schema $ quote $ Fn Dynamic (-> String) (:open :decode)
        |ffi-adapter $ %{{}} :CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn ffi-adapter (raw)
            unsafe-coerce raw String
          :schema $ quote $ Fn JsObject (-> Dynamic) (:features :js-ffi)
        |closed-any $ %{{}} :CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn closed-any (n)
            any:box n
          :schema $ quote $ Fn Number (-> Any)
        |main! $ %{{}} :CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn main! ()
            let
                _b $ BadBox :payload 1
                _s $ bad-dyn-fn 1
                _c $ bad-coerce 1
                _d $ open-decode 1
                _a $ closed-any 1
              deref *unannotated
              deref *cache
              , &unit
          :schema $ quote $ Fn (-> Unit) (:features :state)
"#
    )
  };

  // 1. Explicit `:dynamic :allow` preserves legacy weak types, while omitted `{}` defaults to `:error`.
  fs::write(&snapshot, build_snapshot("{} (:dynamic :allow)")).expect("write allow policy snapshot");
  assert_success(
    &run_calcit(&snapshot, &["--check-only"]),
    ":dynamic :allow preserves legacy weak types",
  );
  fs::write(&snapshot, build_snapshot("{}")).expect("write omitted default policy snapshot");
  let default_err = run_calcit(&snapshot, &["--check-only"]);
  assert!(
    !default_err.status.success(),
    "omitted :dynamic policy must default to :dynamic :error on unisolated weak types"
  );
  let default_stderr = String::from_utf8_lossy(&default_err.stderr);
  assert!(
    default_stderr.contains("E_DYNAMIC_BOUNDARY_REQUIRED"),
    "expected E_DYNAMIC_BOUNDARY_REQUIRED on omitted :dynamic policy:\n{default_stderr}"
  );

  // 2. `:dynamic :warn` passes while reporting W_DYNAMIC_BOUNDARY_REQUIRED.
  fs::write(&snapshot, build_snapshot("{} (:dynamic :warn)")).expect("write warn policy snapshot");
  assert_success(
    &run_calcit(&snapshot, &["--check-only", "--ns", "app.main", "--format", "json"]),
    ":dynamic :warn must remain non-blocking on --ns check",
  );
  let warn_out = run_calcit(&snapshot, &["--check-only", "--all-defs", "--keep-going", "--format", "json"]);
  assert_success(&warn_out, ":dynamic :warn must remain non-blocking");
  let warn_json: serde_json::Value = serde_json::from_slice(&warn_out.stdout).expect("parse warn json");
  assert_eq!(warn_json["data"]["status"], "passed");
  let warn_advisories = warn_json["data"]["advisories"].as_array().expect("warn advisories");
  for expected_def in [
    "app.main/BadBox",
    "app.main/*unannotated",
    "app.main/bad-dyn-fn",
    "app.main/bad-coerce",
  ] {
    assert!(
      warn_advisories
        .iter()
        .any(|d| d["definition"] == expected_def && d["code"] == "W_DYNAMIC_BOUNDARY_REQUIRED"),
      "expected W_DYNAMIC_BOUNDARY_REQUIRED for {expected_def} in {warn_advisories:?}"
    );
  }
  for clean_def in [
    "app.main/*cache",
    "app.main/open-decode",
    "app.main/ffi-adapter",
    "app.main/closed-any",
  ] {
    assert!(
      !warn_advisories
        .iter()
        .any(|d| d["definition"] == clean_def && d["code"] == "W_DYNAMIC_BOUNDARY_REQUIRED"),
      "did not expect dynamic warning for {clean_def} in {warn_advisories:?}"
    );
  }

  // 3. `:dynamic :error` blocks unisolated weak types with E_DYNAMIC_BOUNDARY_REQUIRED.
  fs::write(&snapshot, build_snapshot("{} (:dynamic :error)")).expect("write error policy snapshot");
  let err_check = run_calcit(&snapshot, &["--check-only"]);
  assert!(
    !err_check.status.success(),
    ":dynamic :error must fail --check-only on unisolated weak types"
  );
  let err_check_stderr = String::from_utf8_lossy(&err_check.stderr);
  assert!(
    err_check_stderr.contains("E_DYNAMIC_BOUNDARY_REQUIRED"),
    "expected E_DYNAMIC_BOUNDARY_REQUIRED in stderr:\n{err_check_stderr}"
  );

  let err_keep = run_calcit(&snapshot, &["--check-only", "--all-defs", "--keep-going", "--format", "json"]);
  assert_eq!(err_keep.status.code(), Some(1), ":dynamic :error must fail --all-defs --keep-going");
  let err_keep_json: serde_json::Value = serde_json::from_slice(&err_keep.stdout).expect("parse keep-going err json");
  let err_defs = err_keep_json["data"]["definitions"].as_array().expect("err definitions");
  for expected_def in [
    "app.main/BadBox",
    "app.main/*unannotated",
    "app.main/bad-dyn-fn",
    "app.main/bad-coerce",
  ] {
    let row = err_defs
      .iter()
      .find(|row| row["definition"] == expected_def)
      .unwrap_or_else(|| panic!("missing definition row for {expected_def}: {err_keep_json}"));
    assert_eq!(row["status"], "failed", "{expected_def} should fail under :dynamic :error: {row}");
    let row_diags = row["diagnostics"].as_array().expect("row diagnostics");
    assert!(
      row_diags.iter().any(|d| d["code"] == "E_DYNAMIC_BOUNDARY_REQUIRED"),
      "expected E_DYNAMIC_BOUNDARY_REQUIRED for {expected_def} in {row_diags:?}"
    );
  }
  for clean_def in [
    "app.main/*cache",
    "app.main/open-decode",
    "app.main/ffi-adapter",
    "app.main/closed-any",
  ] {
    let row = err_defs
      .iter()
      .find(|row| row["definition"] == clean_def)
      .unwrap_or_else(|| panic!("missing clean row for {clean_def}: {err_keep_json}"));
    assert_eq!(row["status"], "passed", "{clean_def} should pass under :dynamic :error: {row}");
  }

  let err_ns = run_calcit(&snapshot, &["--check-only", "--ns", "app.main", "--format", "json"]);
  assert_eq!(err_ns.status.code(), Some(1), ":dynamic :error must fail --ns check");
  let err_json: serde_json::Value = serde_json::from_slice(&err_ns.stdout).expect("parse err json");
  let err_diags = err_json["diagnostics"].as_array().expect("error diagnostics");
  for expected_def in ["BadBox", "*unannotated", "bad-dyn-fn", "bad-coerce"] {
    assert!(
      err_diags.iter().any(|d| {
        d["code"] == "E_DYNAMIC_BOUNDARY_REQUIRED" && d["location"]["ns"] == "app.main" && d["location"]["def"] == expected_def
      }),
      "expected E_DYNAMIC_BOUNDARY_REQUIRED for app.main/{expected_def} in {err_diags:?}"
    );
  }
  for clean_def in ["*cache", "open-decode", "ffi-adapter", "closed-any"] {
    assert!(
      !err_diags
        .iter()
        .any(|d| d["location"]["ns"] == "app.main" && d["location"]["def"] == clean_def),
      "did not expect dynamic error for app.main/{clean_def} in {err_diags:?}"
    );
  }

  // 4. Static Core check accepts `app.main/closed-any` as static-core layer.
  for cmd in ["def", "context"] {
    let q = run_calcit(&snapshot, &["query", cmd, "app.main/closed-any", "--format", "json"]);
    assert_success(&q, "query closed-any");
    let qj: serde_json::Value = serde_json::from_slice(&q.stdout).expect("parse query json");
    assert_eq!(qj["data"]["layer"], "static-core", "{cmd}: {qj}");
  }
}

#[test]
fn calcit_js_namespace_and_fix_rule_isolate_js_syntax_procs() {
  let directory = TestDirectory::create();
  let snapshot = directory.snapshot();
  fs::write(
    &snapshot,
    r#"{} (:package |app)
  :entries $ {}
    :default $ {} (:description |) (:init-fn 'app.main/main!) (:mode :js) (:reload-fn 'app.main/main!) (:target :browser)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
    :native $ {} (:description |) (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/main!) (:target :native)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'app.main $ %{} 'FileEntry
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.main
          :require
            calcit.js :as j
      :defs $ {}
        'read-qualified $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn read-qualified (obj key)
            let
                arr $ j/js-array 1 2
                _ $ calcit.js/&js-object :a 1
              calcit.js/js-get obj key
          :schema $ quote $ Fn JsObject String (-> (JsNullish Dynamic)) (:features :js-ffi)
        'read-bare $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn read-bare (obj key)
            let
                new |shadowed-local
                _ $ quote aget
                _ $ &js-object :k new
              js-get obj key
          :schema $ quote $ Fn JsObject String (-> (JsNullish Dynamic)) (:features :js-ffi)
        'main! $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn main! ()
            let
                obj $ &js-object :x 1
              read-qualified obj |x
              read-bare obj |x
              , &unit
          :schema $ quote $ Fn (-> Unit) (:features :js-ffi)
"#,
  )
  .expect("write calcit.js namespace snapshot");

  // 1. Bare JS FFI procs are retired (`E_REMOVED_CORE_FUNCTION`), while `read-qualified` (`calcit.js/*` + `j/*`) classifies as `js-ffi-boundary`.
  let pre_fix_fail = run_calcit(&snapshot, &["--check-only"]);
  assert!(
    !pre_fix_fail.status.success(),
    "bare JS procs must fail JS check-only before migration"
  );
  let pre_fix_output = format!(
    "{}{}",
    String::from_utf8_lossy(&pre_fix_fail.stdout),
    String::from_utf8_lossy(&pre_fix_fail.stderr)
  );
  assert!(
    pre_fix_output.contains("E_REMOVED_CORE_FUNCTION") && pre_fix_output.contains("calcit.js/"),
    "expected E_REMOVED_CORE_FUNCTION pointing to calcit.js/*, got:\n{pre_fix_output}"
  );
  let q = run_calcit(&snapshot, &["query", "def", "app.main/read-qualified", "--format", "json"]);
  assert_success(&q, "query read-qualified");
  let qj: serde_json::Value = serde_json::from_slice(&q.stdout).expect("parse query json");
  assert_eq!(qj["data"]["layer"], "js-ffi-boundary", "{qj}");

  // 2. Native mode rejects `calcit.js/*` explicitly with E_TARGET_MISMATCH.
  let native_fail = run_calcit(&snapshot, &["--entry", "native", "--check-only"]);
  assert!(!native_fail.status.success(), "native mode must reject calcit.js/*");
  let native_err = String::from_utf8_lossy(&native_fail.stderr);
  assert!(
    native_err.contains("E_TARGET_MISMATCH"),
    "expected E_TARGET_MISMATCH in:\n{native_err}"
  );

  // 3. `calcit fix --rule js-ffi-namespace-v1` rewrites bare JS procs while preserving locals & quotes.
  let preview = run_calcit(&snapshot, &["fix", "--rule", "js-ffi-namespace-v1", "--format", "json"]);
  assert_success(&preview, "fix js-ffi-namespace-v1 preview");
  let pj: serde_json::Value = serde_json::from_slice(&preview.stdout).expect("parse fix preview json");
  let revision = pj["revision"].as_str().expect("revision").to_owned();
  let suggestions = pj["data"]["suggestions"].as_array().expect("suggestions");
  assert_eq!(
    suggestions.len(),
    3,
    "expected 3 bare JS proc rewrites (&js-object x2, js-get x1): {suggestions:?}"
  );
  assert!(
    suggestions
      .iter()
      .all(|s| s["diagnostic_code"] == "FIX_JS_FFI_NAMESPACE" && s["applicability"] == "machine-applicable"),
    "all suggestions must be machine-applicable: {suggestions:?}"
  );

  let apply = run_calcit(
    &snapshot,
    &[
      "fix",
      "--rule",
      "js-ffi-namespace-v1",
      "--apply",
      "--allow-no-vcs",
      "--expect-revision",
      &revision,
      "--format",
      "json",
    ],
  );
  assert_success(&apply, "fix js-ffi-namespace-v1 apply");

  // 4. After applying, zero bare JS procs remain and `--check-only` still passes cleanly.
  let after = run_calcit(&snapshot, &["fix", "--rule", "js-ffi-namespace-v1", "--format", "json"]);
  assert_success(&after, "fix js-ffi-namespace-v1 post-apply preview");
  let aj: serde_json::Value = serde_json::from_slice(&after.stdout).expect("parse post-apply json");
  assert_eq!(aj["data"]["suggestions"].as_array().unwrap().len(), 0);
  assert_success(&run_calcit(&snapshot, &["--check-only"]), "post-fix JS check-only must pass");
}

#[test]
fn module_targets_metadata_validates_snapshot_and_blocks_incompatible_modules() {
  let directory = TestDirectory::create();
  let js_only_mod = directory.0.join("js-only.cirru");
  let wasm_ok_mod = directory.0.join("wasm-ok.cirru");
  let app_snapshot = directory.snapshot();

  fs::write(
    &js_only_mod,
    r#"{} (:package |js-only)
  :targets $ [] :browser :node
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'js-only.core/val) (:mode :js) (:reload-fn 'js-only.core/val) (:target :browser)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'js-only.core $ %{} 'FileEntry
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns js-only.core
      :defs $ {}
        'val $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ def val 1
          :schema $ quote Number
"#,
  )
  .expect("write js-only module");

  fs::write(
    &wasm_ok_mod,
    r#"{} (:package |wasm-ok)
  :targets $ [] :wasm :native
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'wasm-ok.core/val) (:mode :native) (:reload-fn 'wasm-ok.core/val) (:target :wasm)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'wasm-ok.core $ %{} 'FileEntry
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns wasm-ok.core
      :defs $ {}
        'val $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ def val 2
          :schema $ quote Number
"#,
  )
  .expect("write wasm-ok module");

  // 1. `calcit config show --format json` reports `:targets`.
  let cfg = run_calcit(&js_only_mod, &["config", "show", "--format", "json"]);
  assert_success(&cfg, "config show on module with :targets");
  let cfg_json: serde_json::Value = serde_json::from_slice(&cfg.stdout).expect("parse config json");
  assert_eq!(cfg_json["data"]["targets"], serde_json::json!(["browser", "node"]));

  // 2. Wasm entry loading a browser/node-only module fails with E_TARGET_MISMATCH.
  fs::write(
    &app_snapshot,
    r#"{} (:package |app)
  :entries $ {}
    :default $ {} (:description |) (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/main!) (:target :wasm)
      :feature-policy $ {}
      :modules $ [] |./js-only.cirru
      :type-slots $ {}
    :good $ {} (:description |) (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/main!) (:target :wasm)
      :feature-policy $ {}
      :modules $ [] |./wasm-ok.cirru
      :type-slots $ {}
  :files $ {}
    'app.main $ %{} 'FileEntry
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.main
      :defs $ {}
        'main! $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn main! () &unit
          :schema $ quote $ Fn (-> Unit)
"#,
  )
  .expect("write app snapshot");

  let bad = run_calcit(&app_snapshot, &["--check-only"]);
  assert!(!bad.status.success(), "wasm entry must reject browser/node-only module");
  let bad_err = String::from_utf8_lossy(&bad.stderr);
  assert!(bad_err.contains("E_TARGET_MISMATCH"), "expected E_TARGET_MISMATCH in:\n{bad_err}");

  // 3. Wasm entry loading a `:wasm`-compatible module passes.
  assert_success(
    &run_calcit(&app_snapshot, &["--entry", "good", "--check-only"]),
    "wasm entry must accept module declaring :wasm",
  );
}

#[test]
fn static_core_and_dynamic_policy_reject_legacy_js_aliases_and_dynamic_constructs_with_migration_hints() {
  let directory = TestDirectory::create();
  let snapshot = directory.snapshot();

  let test_snapshot = r#"
{} (:package |app)
  :entries $ {}
    :default $ {} (:description |) (:init-fn 'app.static-ok/main!) (:mode :native) (:reload-fn 'app.static-ok/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
    :browser-ffi $ {} (:description |) (:init-fn 'app.browser-ffi/main!) (:mode :js) (:reload-fn 'app.browser-ffi/main!) (:target :browser)
      :feature-policy $ {} (:dynamic :error)
      :modules $ []
      :type-slots $ {}
    :strict-dyn $ {} (:description |) (:init-fn 'app.dyn-policy/main!) (:mode :native) (:reload-fn 'app.dyn-policy/main!) (:target :native)
      :feature-policy $ {} (:dynamic :error)
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'app.legacy $ %{} 'FileEntry
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.legacy
      :defs $ {}
        'bad-js-get $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn bad-js-get (x)
            fn-type $ Fn String (-> Unit)
            js-get x :k
            , &unit
        'bad-js-set $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn bad-js-set (x)
            fn-type $ Fn String (-> Unit)
            js-set x :k 1
            , &unit
        'bad-js-delete $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn bad-js-delete (x)
            fn-type $ Fn String (-> Bool)
            js-delete x :k
        'bad-js-array $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn bad-js-array ()
            fn-type $ Fn (-> Unit)
            js-array 1 2
            , &unit
        'bad-js-object $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn bad-js-object ()
            fn-type $ Fn (-> Unit)
            js-object (:a 1)
            , &unit
        'bad-raw-js-object $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn bad-raw-js-object ()
            fn-type $ Fn (-> Unit)
            &js-object :a 1
            , &unit
        'bad-js-await $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn bad-js-await (x)
            fn-type $ Fn String (-> Unit)
            js-await x
            , &unit
        'bad-js-for-await $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn bad-js-for-await (x)
            fn-type $ Fn String (-> Unit)
            js-for-await x
            , &unit
        'bad-to-js-data $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn bad-to-js-data (x)
            fn-type $ Fn String (-> Unit)
            to-js-data x
            , &unit
        'bad-to-calcit-data $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn bad-to-calcit-data (x)
            fn-type $ Fn String (-> Unit)
            to-calcit-data x
            , &unit
        'bad-to-cirru-edn $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn bad-to-cirru-edn (x)
            fn-type $ Fn String (-> Unit)
            to-cirru-edn x
            , &unit
        'bad-extract-cirru-edn $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn bad-extract-cirru-edn (x)
            fn-type $ Fn String (-> Unit)
            extract-cirru-edn x
            , &unit
        'bad-aget $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn bad-aget (x)
            fn-type $ Fn String (-> Unit)
            aget x :k
            , &unit
        'bad-aset $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn bad-aset (x)
            fn-type $ Fn String (-> Unit)
            aset x :k 1
            , &unit
        'bad-core-to-js $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn bad-core-to-js (x)
            fn-type $ Fn String (-> Unit)
            calcit.core/to-js-data x
            , &unit
        'bad-try $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn bad-try ()
            fn-type $ Fn (-> Number)
            try
              + 1 2
              fn (_e) 0
        'bad-anon-enum $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn bad-anon-enum ()
            fn-type $ Fn (-> Unit)
            let ((_e $ :: :ok 1))
              , &unit
        'bad-loose-struct $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn bad-loose-struct ()
            fn-type $ Fn (-> Unit)
            let ((_s $ %{} _ (:x 1)))
              , &unit
        'bad-dyn-struct $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn bad-dyn-struct (proto)
            fn-type $ Fn StructDef (-> Unit)
            let ((_s $ %{} proto (:x 1)))
              , &unit
    'app.static-ok $ %{} 'FileEntry
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.static-ok
      :defs $ {}
        'AppState $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defstruct AppState (:count Number)
        'DomainErr $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defenum DomainErr (:negative)
        'apply-delta $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn apply-delta (state delta)
            fn-type $ Fn AppState Number (-> (Result AppState DomainErr))
            let ((next $ + (:count state) delta))
              if (< next 0)
                Result :err (DomainErr :negative)
                Result :ok (AppState :count next)
        'step-twice $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn step-twice (state delta)
            fn-type $ Fn AppState Number (-> (Result AppState DomainErr))
            let?
                s1 $ apply-delta state delta
                s2 $ apply-delta s1 delta
              Result :ok s2
        'main! $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn main! ()
            fn-type $ Fn (-> Number)
            match (step-twice (AppState :count 1) 2)
              (:ok st) (:count st)
              (:err _e) 0
    'app.browser-ffi $ %{} 'FileEntry
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.browser-ffi
      :defs $ {}
        'DomTitle $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ deftrait DomTitle (.title $ Fn Self (-> String))
          :ffi $ {} (:kind :external-object) (:target :browser)
        'read-title $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn read-title (el)
            fn-type $ Fn DomTitle (-> String) (:features :js-ffi)
            .title el
        'main! $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn main! ()
            fn-type $ Fn (-> Unit)
            , &unit
    'app.dyn-policy $ %{} 'FileEntry
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.dyn-policy
      :defs $ {}
        'Point $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defstruct Point (:x Number)
        'Status $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defenum Status (:ok Number)
        'bad-anon-enum $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn bad-anon-enum ()
            let ((_e $ :: :ok 1))
              , &unit
          :schema $ quote $ Fn (-> Unit)
        'bad-loose-struct $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn bad-loose-struct ()
            let ((_s $ %{} _ (:x 1)))
              , &unit
          :schema $ quote $ Fn (-> Unit)
        'open-anon-enum $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn open-anon-enum ()
            let ((_t $ &type-of 1))
              , &unit
          :schema $ quote $ Fn (-> Unit) (:open :reflect)
        'ok-nominal $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn ok-nominal ()
            let ((_p $ Point :x 1) (_s $ Status :ok 1))
              , &unit
          :schema $ quote $ Fn (-> Unit)
        'main! $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn main! ()
            ok-nominal
            open-anon-enum
            , &unit
          :schema $ quote $ Fn (-> Unit)
"#;
  fs::write(&snapshot, test_snapshot).expect("write legacy dynamic audit snapshot");

  // 1. `--static-core` rejects all 14 legacy JS interop helpers and legacy dynamic constructs
  //    with `E_STATIC_CORE_BOUNDARY` and actionable migration hints.
  let legacy_check = run_calcit(
    &snapshot,
    &["--check-only", "--ns", "app.legacy", "--static-core", "--format", "json"],
  );
  assert_eq!(legacy_check.status.code(), Some(1), "app.legacy must fail --static-core");
  let legacy_report: serde_json::Value = serde_json::from_slice(&legacy_check.stdout).expect("parse legacy json");
  let diagnostics = legacy_report["diagnostics"].as_array().expect("diagnostics array");

  let expected_legacy: &[(&str, &str)] = &[
    ("app.legacy/bad-js-get", "calcit.js/js-get"),
    ("app.legacy/bad-js-set", "calcit.js/js-set"),
    ("app.legacy/bad-js-delete", "calcit.js/js-delete"),
    ("app.legacy/bad-js-array", "calcit.js/js-array"),
    ("app.legacy/bad-js-object", "external-object"),
    ("app.legacy/bad-raw-js-object", "calcit.js/&js-object"),
    ("app.legacy/bad-js-await", "calcit.js/js-await"),
    ("app.legacy/bad-js-for-await", "calcit.js/js-for-await"),
    ("app.legacy/bad-to-js-data", "calcit.js/to-js-data"),
    ("app.legacy/bad-to-calcit-data", "calcit.js/to-calcit-data"),
    ("app.legacy/bad-to-cirru-edn", "calcit.js/to-cirru-edn"),
    ("app.legacy/bad-extract-cirru-edn", "calcit.js/extract-cirru-edn"),
    ("app.legacy/bad-aget", "calcit.js/aget"),
    ("app.legacy/bad-aset", "calcit.js/aset"),
    ("app.legacy/bad-core-to-js", "calcit.js/to-js-data"),
    ("app.legacy/bad-try", "Result<T, E>"),
    ("app.legacy/bad-anon-enum", "defenum"),
    ("app.legacy/bad-loose-struct", "defstruct"),
    ("app.legacy/bad-dyn-struct", "direct constructor syntax"),
  ];
  for &(def_name, expected_hint) in expected_legacy {
    assert!(
      diagnostics.iter().any(|d| {
        d["definition"] == def_name
          && d["code"] == "E_STATIC_CORE_BOUNDARY"
          && d["message"].as_str().is_some_and(|msg| msg.contains(expected_hint))
      }),
      "{def_name} expected E_STATIC_CORE_BOUNDARY with hint `{expected_hint}` in {diagnostics:?}"
    );
  }

  // 2. Recommended Static Core alternatives (`Result` + `let?` + `match`, nominal `defstruct`/`defenum`,
  //    pure updater function) pass `--static-core` cleanly.
  assert_success(
    &run_calcit(
      &snapshot,
      &["--check-only", "--ns", "app.static-ok", "--static-core", "--format", "json"],
    ),
    "app.static-ok must pass --static-core cleanly",
  );

  // 3. Typed `:ffi` external-object adapter passes in its dedicated `:target :browser` entry
  //    even with `:feature-policy (:dynamic :error)`.
  assert_success(
    &run_calcit(&snapshot, &["--entry", "browser-ffi", "--check-only", "--ns", "app.browser-ffi"]),
    "typed JS-FFI adapter entry must pass cleanly",
  );

  // 4. `:feature-policy (:dynamic :error)` rejects unisolated `::` and `%{} _` with
  //    `E_DYNAMIC_BOUNDARY_REQUIRED` and migration hints, while accepting nominal constructors
  //    and `(:open :reflect)` boundaries.
  let dyn_fail = run_calcit(
    &snapshot,
    &[
      "--entry",
      "strict-dyn",
      "--check-only",
      "--ns",
      "app.dyn-policy",
      "--format",
      "json",
    ],
  );
  assert_eq!(dyn_fail.status.code(), Some(1), "app.dyn-policy must fail under :dynamic :error");
  let dyn_report: serde_json::Value = serde_json::from_slice(&dyn_fail.stdout).expect("parse dyn json");
  let dyn_diags = dyn_report["diagnostics"].as_array().expect("dyn diagnostics");
  for &(def_name, expected_hint) in &[("bad-anon-enum", "defenum"), ("bad-loose-struct", "defstruct")] {
    assert!(
      dyn_diags.iter().any(|d| {
        d["location"]["ns"] == "app.dyn-policy"
          && d["location"]["def"] == def_name
          && d["code"] == "E_DYNAMIC_BOUNDARY_REQUIRED"
          && d["message"].as_str().is_some_and(|msg| msg.contains(expected_hint))
      }),
      "app.dyn-policy/{def_name} expected E_DYNAMIC_BOUNDARY_REQUIRED with hint `{expected_hint}` in {dyn_diags:?}"
    );
  }
  assert_success(
    &run_calcit(&snapshot, &["--entry", "strict-dyn", "--check-only"]),
    "strict-dyn entry main! calling only ok-nominal and open-anon-enum must pass",
  );
}

#[test]
fn cross_target_native_entry_checks_unreachable_js_ffi_isolated_defs_and_rejects_violations() {
  let directory = TestDirectory::create();
  let snapshot = directory.snapshot();
  let initial_repro = r#"{}
  :about "|repro for E_TARGET_MISMATCH with --check-only --all-defs and --ns"
  :package |repro
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'repro.main/main!) (:mode :native) (:reload-fn 'repro.main/reload!) (:target :native)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'repro.core $ %{} 'FileEntry
      :defs $ {}
        'add-one $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn add-one (x) (+ x 1)
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'to-js $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn to-js (x) (js-array x)
          :examples $ []
          :schema $ quote $ Fn Number (-> JsObject) (:features :js-ffi)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns repro.core
    'repro.main $ %{} 'FileEntry
      :defs $ {}
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            println $ add-one 1
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io)
        'reload! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn reload! () (println |reloaded)
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns repro.main
          :require $ repro.core :refer $ add-one
"#;
  fs::write(&snapshot, initial_repro).expect("write #3260 minimal reproduction snapshot");

  // 1. Migrate bare `js-array` -> `calcit.js/js-array` via `js-ffi-namespace-v1`.
  let preview = run_calcit(&snapshot, &["fix", "--rule", "js-ffi-namespace-v1", "--format", "json"]);
  assert_success(&preview, "preview js-ffi-namespace-v1 on cross-target native snapshot");
  let preview_json: serde_json::Value = serde_json::from_slice(&preview.stdout).expect("parse fix preview json");
  let revision = preview_json["revision"].as_str().expect("fix revision").to_owned();
  assert_eq!(preview_json["data"]["suggestions"].as_array().unwrap().len(), 1);

  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "fix",
        "--rule",
        "js-ffi-namespace-v1",
        "--apply",
        "--allow-no-vcs",
        "--expect-revision",
        &revision,
        "--format",
        "json",
      ],
    ),
    "apply js-ffi-namespace-v1 on cross-target native snapshot",
  );
  let migrated_source = fs::read_to_string(&snapshot).expect("read migrated snapshot");
  assert!(migrated_source.contains("calcit.js/js-array"), "{migrated_source}");

  // 2. Post-migration: `--check-only --all-defs`, `--check-only --ns repro.core`, `--check-only`, and native run ALL succeed.
  let all_defs_ok = run_calcit(&snapshot, &["--check-only", "--all-defs", "--format", "json"]);
  assert_success(&all_defs_ok, "--check-only --all-defs must succeed after js-ffi-namespace-v1");
  let all_defs_report: serde_json::Value = serde_json::from_slice(&all_defs_ok.stdout).expect("parse all-defs json");
  assert_eq!(all_defs_report["data"]["status"], "passed", "{all_defs_report}");
  assert!(
    all_defs_report["data"]["definitions"]
      .as_array()
      .unwrap()
      .iter()
      .any(|row| row["definition"] == "repro.core/to-js" && row["status"] == "passed"),
    "repro.core/to-js must be checked and marked passed: {all_defs_report}"
  );

  let ns_ok = run_calcit(&snapshot, &["--check-only", "--ns", "repro.core", "--format", "json"]);
  assert_success(&ns_ok, "--check-only --ns repro.core must succeed after js-ffi-namespace-v1");
  let ns_report: serde_json::Value = serde_json::from_slice(&ns_ok.stdout).expect("parse ns check json");
  assert_eq!(ns_report["data"]["summary"]["passed"], true, "{ns_report}");
  assert!(
    ns_report["data"]["definitions"]
      .as_array()
      .unwrap()
      .iter()
      .any(|row| row["id"] == "repro.core/to-js" && row["status"] == "passed"),
    "repro.core/to-js must pass in public check: {ns_report}"
  );

  assert_success(&run_calcit(&snapshot, &["--check-only"]), "reachable --check-only must succeed");
  let native_run = run_calcit(&snapshot, &[]);
  assert_success(&native_run, "native execution must succeed when :js-ffi helper is unreachable");
  assert!(String::from_utf8_lossy(&native_run.stdout).contains('2'));

  // Dual-entry (:default :native + :js :browser) also passes `--check-only --all-defs` on the default :native entry.
  let dual_entry_snapshot = directory.0.join("dual-native-js.cirru");
  let dual_entry_source = migrated_source
    .replace(
      ":entries $ {} $ :default\n    {} (:init-fn 'repro.main/main!) (:mode :native) (:reload-fn 'repro.main/reload!) (:target :native)",
      ":entries $ {}\n    :default $ {} (:init-fn 'repro.main/main!) (:mode :native) (:reload-fn 'repro.main/reload!) (:target :native)",
    )
    .replace(
      "      :modules $ []\n  :files",
      "      :modules $ []\n    :js $ {} (:init-fn 'repro.main/main!) (:mode :js) (:reload-fn 'repro.main/reload!) (:target :browser)\n      :modules $ []\n  :files",
    );
  assert!(
    dual_entry_source.contains(":js $ {}"),
    "dual-entry replacement must insert :js entry:\n{dual_entry_source}"
  );
  fs::write(&dual_entry_snapshot, dual_entry_source).expect("write dual native+js snapshot");
  assert_success(
    &run_calcit(&dual_entry_snapshot, &["--check-only", "--all-defs", "--format", "json"]),
    "dual-entry native+browser --all-defs must succeed on default :native entry",
  );

  // 3. Type errors and `calcit.js/*` arity errors inside `to-js` are STILL caught by both `--all-defs` and `--ns`!
  let bad_return_snapshot = directory.0.join("bad-return.cirru");
  fs::copy(&snapshot, &bad_return_snapshot).expect("copy migrated snapshot for bad-return check");
  assert_success(
    &run_calcit(
      &bad_return_snapshot,
      &[
        "edit",
        "def",
        "repro.core/to-js",
        "--overwrite",
        "--input-format",
        "cirru",
        "--code",
        "quote $ defn to-js (x) (let ((_ (calcit.js/js-array x))) x)",
      ],
    ),
    "inject Number return mismatch into repro.core/to-js",
  );
  let bad_return_all_defs = run_calcit(&bad_return_snapshot, &["--check-only", "--all-defs", "--format", "json"]);
  assert!(
    !bad_return_all_defs.status.success(),
    "type error inside isolated :js-ffi helper must fail --all-defs"
  );
  let bad_return_all_stdout = String::from_utf8_lossy(&bad_return_all_defs.stdout);
  assert!(
    bad_return_all_stdout.contains("E_FN_RETURN_TYPE_MISMATCH"),
    "{bad_return_all_stdout}"
  );
  let bad_return_ns = run_calcit(&bad_return_snapshot, &["--check-only", "--ns", "repro.core", "--format", "json"]);
  assert!(
    !bad_return_ns.status.success(),
    "type error inside isolated :js-ffi helper must fail --ns"
  );
  let bad_return_ns_stdout = String::from_utf8_lossy(&bad_return_ns.stdout);
  assert!(bad_return_ns_stdout.contains("E_FN_RETURN_TYPE_MISMATCH"), "{bad_return_ns_stdout}");

  let bad_nullish_snapshot = directory.0.join("bad-js-nullish.cirru");
  fs::copy(&snapshot, &bad_nullish_snapshot).expect("copy migrated snapshot for nullish return check");
  assert_success(
    &run_calcit(
      &bad_nullish_snapshot,
      &[
        "edit",
        "def",
        "repro.core/to-js",
        "--overwrite",
        "--input-format",
        "cirru",
        "--code",
        "quote $ defn to-js (x) (calcit.js/aget (calcit.js/js-array x) x)",
      ],
    ),
    "inject JsNullish return mismatch from calcit.js/js-get into repro.core/to-js",
  );
  let bad_nullish_all = run_calcit(&bad_nullish_snapshot, &["--check-only", "--all-defs", "--format", "json"]);
  assert!(
    !bad_nullish_all.status.success(),
    "JsNullish return from calcit.js/js-get must fail --all-defs when declared -> JsObject"
  );
  let bad_nullish_all_json: serde_json::Value = serde_json::from_slice(&bad_nullish_all.stdout).expect("parse nullish all-defs json");
  let bad_nullish_all_str = String::from_utf8_lossy(&bad_nullish_all.stdout);
  assert!(!bad_nullish_all_str.contains("E_TARGET_MISMATCH"), "{bad_nullish_all_str}");
  let to_js_all_row = bad_nullish_all_json["data"]["definitions"]
    .as_array()
    .unwrap()
    .iter()
    .find(|row| row["definition"] == "repro.core/to-js")
    .expect("repro.core/to-js row");
  assert_eq!(to_js_all_row["status"], "failed", "{bad_nullish_all_json}");
  assert!(
    to_js_all_row["diagnostics"].as_array().unwrap().iter().any(|diag| {
      diag["code"]
        .as_str()
        .is_some_and(|code| code == "E_FN_RETURN_TYPE_MISMATCH" || code == "E_JS_NULLISH_ESCAPE" || code == "E_FN_RETURN_UNPROVEN")
    }),
    "expected return/nullish type diagnostic on repro.core/to-js: {bad_nullish_all_json}"
  );

  let bad_nullish_ns = run_calcit(&bad_nullish_snapshot, &["--check-only", "--ns", "repro.core", "--format", "json"]);
  assert!(
    !bad_nullish_ns.status.success(),
    "JsNullish return from calcit.js/js-get must fail --ns when declared -> JsObject"
  );
  let bad_nullish_ns_json: serde_json::Value = serde_json::from_slice(&bad_nullish_ns.stdout).expect("parse nullish ns json");
  let bad_nullish_ns_str = String::from_utf8_lossy(&bad_nullish_ns.stdout);
  assert!(!bad_nullish_ns_str.contains("E_TARGET_MISMATCH"), "{bad_nullish_ns_str}");
  assert!(
    bad_nullish_ns_json["diagnostics"].as_array().unwrap().iter().any(|diag| {
      (diag["definition"] == "repro.core/to-js" || diag["location"]["def"] == "to-js")
        && diag["code"]
          .as_str()
          .is_some_and(|code| code == "E_FN_RETURN_TYPE_MISMATCH" || code == "E_JS_NULLISH_ESCAPE" || code == "E_FN_RETURN_UNPROVEN")
    }),
    "expected return/nullish type diagnostic on repro.core/to-js: {bad_nullish_ns_json}"
  );

  let bad_cast_arity_snapshot = directory.0.join("bad-js-cast-arity.cirru");
  fs::copy(&snapshot, &bad_cast_arity_snapshot).expect("copy migrated snapshot for try-js-cast arity check");
  assert_success(
    &run_calcit(
      &bad_cast_arity_snapshot,
      &[
        "edit",
        "def",
        "repro.core/to-js",
        "--overwrite",
        "--input-format",
        "cirru",
        "--code",
        "quote $ defn to-js (x) (let ((_ (try-js-cast (calcit.js/js-array x)))) (calcit.js/js-array x))",
      ],
    ),
    "inject wrong try-js-cast arity into repro.core/to-js",
  );
  let bad_cast_all = run_calcit(&bad_cast_arity_snapshot, &["--check-only", "--all-defs", "--format", "json"]);
  assert!(
    !bad_cast_all.status.success(),
    "wrong try-js-cast arity inside isolated :js-ffi helper must fail --all-defs"
  );
  assert!(String::from_utf8_lossy(&bad_cast_all.stdout).contains("E_JS_FFI_CONTRACT"));
  let bad_cast_ns = run_calcit(
    &bad_cast_arity_snapshot,
    &["--check-only", "--ns", "repro.core", "--format", "json"],
  );
  assert!(
    !bad_cast_ns.status.success(),
    "wrong try-js-cast arity inside isolated :js-ffi helper must fail --ns"
  );
  assert!(String::from_utf8_lossy(&bad_cast_ns.stdout).contains("E_JS_FFI_CONTRACT"));

  // 4. Negative guard (a): calling `to-js` from `:native` `main!` fails `--check-only`, `--all-defs`, and `--ns`.
  let reachable_violation = directory.0.join("reachable-from-native.cirru");
  fs::write(
    &reachable_violation,
    migrated_source
      .replace(
        ":require $ repro.core :refer $ add-one",
        ":require $ repro.core :refer $ add-one to-js",
      )
      .replace("println $ add-one 1", "let ((_ $ to-js 1)) (println $ add-one 1)"),
  )
  .expect("write reachable violation snapshot");
  let reachable_plain = run_calcit(&reachable_violation, &["--check-only"]);
  assert!(
    !reachable_plain.status.success(),
    "native main! calling to-js must fail --check-only"
  );
  let reachable_plain_out = format!(
    "{}\n{}",
    String::from_utf8_lossy(&reachable_plain.stdout),
    String::from_utf8_lossy(&reachable_plain.stderr)
  );
  assert!(reachable_plain_out.contains("E_TARGET_MISMATCH"), "{reachable_plain_out}");

  let reachable_all_defs = run_calcit(&reachable_violation, &["--check-only", "--all-defs", "--format", "json"]);
  assert!(
    !reachable_all_defs.status.success(),
    "native main! calling to-js must fail --check-only --all-defs"
  );
  let reachable_all_stdout = String::from_utf8_lossy(&reachable_all_defs.stdout);
  assert!(reachable_all_stdout.contains("E_TARGET_MISMATCH"), "{reachable_all_stdout}");

  let reachable_ns = run_calcit(&reachable_violation, &["--check-only", "--ns", "repro.core", "--format", "json"]);
  assert!(
    !reachable_ns.status.success(),
    "to-js reachable from native main! must also fail --check-only --ns repro.core"
  );
  let reachable_ns_stdout = String::from_utf8_lossy(&reachable_ns.stdout);
  assert!(reachable_ns_stdout.contains("E_TARGET_MISMATCH"), "{reachable_ns_stdout}");

  // 5. Negative guard (b): unreachable function calling `calcit.js/js-array` WITHOUT `(:features :js-ffi)` fails `--all-defs` and `--ns`.
  let missing_feature = directory.0.join("missing-js-ffi-feature.cirru");
  fs::copy(&snapshot, &missing_feature).expect("copy migrated snapshot for missing feature guard");
  assert_success(
    &run_calcit(
      &missing_feature,
      &[
        "edit",
        "def",
        "repro.core/unannotated-js",
        "--input-format",
        "cirru",
        "--code",
        "quote $ defn unannotated-js (x) (calcit.js/js-array x)",
      ],
    ),
    "add unreachable calcit.js/js-array caller without :features :js-ffi",
  );
  assert_success(
    &run_calcit(
      &missing_feature,
      &[
        "edit",
        "schema",
        "repro.core/unannotated-js",
        "--input-format",
        "cirru",
        "--code",
        "quote $ Fn Number (-> JsObject)",
      ],
    ),
    "set non-js-ffi schema on unannotated-js",
  );
  let missing_all_defs = run_calcit(&missing_feature, &["--check-only", "--all-defs", "--format", "json"]);
  assert!(
    !missing_all_defs.status.success(),
    "unreachable calcit.js/* without (:features :js-ffi) must fail --all-defs"
  );
  let missing_all_stdout = String::from_utf8_lossy(&missing_all_defs.stdout);
  assert!(missing_all_stdout.contains("E_TARGET_MISMATCH"), "{missing_all_stdout}");

  let missing_ns = run_calcit(&missing_feature, &["--check-only", "--ns", "repro.core", "--format", "json"]);
  assert!(
    !missing_ns.status.success(),
    "unreachable calcit.js/* without (:features :js-ffi) must fail --ns"
  );
  let missing_ns_stdout = String::from_utf8_lossy(&missing_ns.stdout);
  assert!(missing_ns_stdout.contains("E_TARGET_MISMATCH"), "{missing_ns_stdout}");

  // 6. Negative guard (c): `--static-core` STILL rejects `to-js` in both `--all-defs` and `--ns`!
  let static_core_all_defs = run_calcit(&snapshot, &["--static-core", "--check-only", "--all-defs", "--format", "json"]);
  assert!(
    !static_core_all_defs.status.success(),
    "--static-core --check-only --all-defs must reject :js-ffi helper"
  );
  let static_core_all_stdout = String::from_utf8_lossy(&static_core_all_defs.stdout);
  assert!(
    static_core_all_stdout.contains("E_STATIC_CORE_BOUNDARY"),
    "{static_core_all_stdout}"
  );

  let static_core_ns = run_calcit(
    &snapshot,
    &["--static-core", "--check-only", "--ns", "repro.core", "--format", "json"],
  );
  assert!(
    !static_core_ns.status.success(),
    "--static-core --check-only --ns must reject :js-ffi helper"
  );
  let static_core_ns_stdout = String::from_utf8_lossy(&static_core_ns.stdout);
  assert!(static_core_ns_stdout.contains("E_STATIC_CORE_BOUNDARY"), "{static_core_ns_stdout}");

  // 7. Proof audit still runs inside isolated `:js-ffi` helpers (unproven Dynamic -> JsObject return fails).
  let unproven_snapshot = directory.0.join("unproven-js-return.cirru");
  fs::copy(&snapshot, &unproven_snapshot).expect("copy migrated snapshot for proof audit check");
  assert_success(
    &run_calcit(
      &unproven_snapshot,
      &[
        "edit",
        "schema",
        "repro.core/to-js",
        "--input-format",
        "cirru",
        "--code",
        "quote $ Fn Dynamic (-> JsObject) (:features :js-ffi)",
      ],
    ),
    "set Dynamic -> JsObject schema on to-js",
  );
  assert_success(
    &run_calcit(
      &unproven_snapshot,
      &[
        "edit",
        "def",
        "repro.core/to-js",
        "--overwrite",
        "--input-format",
        "cirru",
        "--code",
        "quote $ defn to-js (x) (let ((_ (calcit.js/js-array 1))) x)",
      ],
    ),
    "return unproven Dynamic from to-js",
  );
  let unproven_all = run_calcit(&unproven_snapshot, &["--check-only", "--all-defs", "--format", "json"]);
  assert!(!unproven_all.status.success(), "unproven Dynamic return must fail --all-defs");
  assert!(String::from_utf8_lossy(&unproven_all.stdout).contains("E_FN_RETURN_UNPROVEN"));
  let unproven_ns = run_calcit(&unproven_snapshot, &["--check-only", "--ns", "repro.core", "--format", "json"]);
  assert!(!unproven_ns.status.success(), "unproven Dynamic return must fail --ns");
  assert!(String::from_utf8_lossy(&unproven_ns.stdout).contains("E_FN_RETURN_UNPROVEN"));

  // 8. Alphabetically earlier pure caller (`a-wrap-js`, without `:features :js-ffi`) calling `to-js` succeeds,
  //    and `:target :wasm` obeys the same reachability + isolation rules.
  let caller_and_wasm = directory.0.join("caller-and-wasm.cirru");
  fs::write(&caller_and_wasm, migrated_source.replace("(:target :native)", "(:target :wasm)")).expect("write wasm target snapshot");
  assert_success(
    &run_calcit(
      &caller_and_wasm,
      &[
        "edit",
        "def",
        "repro.core/a-wrap-js",
        "--input-format",
        "cirru",
        "--code",
        "quote $ defn a-wrap-js (x) (to-js (add-one x))",
      ],
    ),
    "add alphabetically earlier caller of to-js",
  );
  assert_success(
    &run_calcit(
      &caller_and_wasm,
      &[
        "edit",
        "schema",
        "repro.core/a-wrap-js",
        "--input-format",
        "cirru",
        "--code",
        "quote $ Fn Number (-> JsObject)",
      ],
    ),
    "set typed schema on a-wrap-js",
  );
  assert_success(
    &run_calcit(&caller_and_wasm, &["--check-only", "--all-defs", "--format", "json"]),
    ":target :wasm --all-defs must accept unreachable isolated :js-ffi helper and its typed caller",
  );
  assert_success(
    &run_calcit(&caller_and_wasm, &["--check-only", "--ns", "repro.core", "--format", "json"]),
    ":target :wasm --ns must accept unreachable isolated :js-ffi helper and its typed caller",
  );

  // 9. Unreachable `:js-ffi` adapter declaring `:ffi {:target :node}` passes `--all-defs` and `--ns`
  //    under a `:native` entry AND under a dual `:browser` + `:native` project with no `:node` entry,
  //    while a `:browser` adapter calling that `:node` adapter still fails with `E_TARGET_MISMATCH`!
  let node_ffi_snapshot = directory.0.join("node-ffi-isolated.cirru");
  fs::write(
    &node_ffi_snapshot,
    r#"{}
  :about "|isolated :ffi :target :node adapter under native and browser+native entries"
  :package |repro
  :entries $ {}
    :default $ {} (:description |) (:init-fn 'repro.main/main!) (:mode :native) (:reload-fn 'repro.main/reload!) (:target :native)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'repro.core $ %{} 'FileEntry
      :defs $ {}
        'add-one $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn add-one (x) (+ x 1)
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'a-node-js $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn a-node-js (x) (calcit.js/js-array x)
          :examples $ []
          :ffi $ {} (:target :node)
          :schema $ quote $ Fn Number (-> JsObject) (:features :js-ffi)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns repro.core
    'repro.main $ %{} 'FileEntry
      :defs $ {}
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () (println $ add-one 1)
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io)
        'reload! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn reload! () (println |reloaded)
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns repro.main
          :require $ repro.core :refer $ add-one
"#,
  )
  .expect("write node-ffi-isolated snapshot");
  assert_success(
    &run_calcit(&node_ffi_snapshot, &["--check-only", "--all-defs", "--format", "json"]),
    "isolated :ffi :target :node adapter must pass --all-defs under :native entry",
  );
  assert_success(
    &run_calcit(&node_ffi_snapshot, &["--check-only", "--ns", "repro.core", "--format", "json"]),
    "isolated :ffi :target :node adapter must pass --ns under :native entry",
  );

  let browser_and_native_no_node = directory.0.join("browser-and-native-no-node.cirru");
  let node_ffi_source = fs::read_to_string(&node_ffi_snapshot).unwrap();
  fs::write(
    &browser_and_native_no_node,
    node_ffi_source.replace(
      "    :default $ {} (:description |) (:init-fn 'repro.main/main!) (:mode :native) (:reload-fn 'repro.main/reload!) (:target :native)\n      :feature-policy $ {}\n      :modules $ []\n      :type-slots $ {}",
      "    :default $ {} (:description |) (:init-fn 'repro.main/main!) (:mode :js) (:reload-fn 'repro.main/reload!) (:target :browser)\n      :feature-policy $ {}\n      :modules $ []\n      :type-slots $ {}\n    :cli $ {} (:description |) (:init-fn 'repro.main/main!) (:mode :native) (:reload-fn 'repro.main/reload!) (:target :native)\n      :feature-policy $ {}\n      :modules $ []\n      :type-slots $ {}",
    ),
  )
  .expect("write browser+native snapshot without :node entry");
  assert_success(
    &run_calcit(&browser_and_native_no_node, &["--check-only", "--all-defs", "--format", "json"]),
    "isolated :ffi :target :node adapter must not be misassigned to :browser entry when :native entry exists",
  );

  // Browser adapter (`:ffi {:target :browser}`) calling already-compiled `a-node-js` must fail with `E_TARGET_MISMATCH`!
  let cross_js_mismatch = directory.0.join("browser-calls-cached-node.cirru");
  fs::write(
    &cross_js_mismatch,
    node_ffi_source.replace(
      "      :ns $ %{} 'NsEntry (:doc |)\n        :code $ quote $ ns repro.core",
      "        'z-browser-caller $ %{} 'CodeEntry (:doc |)\n          :code $ quote $ defn z-browser-caller (x) (a-node-js x)\n          :examples $ []\n          :ffi $ {} (:target :browser)\n          :schema $ quote $ Fn Number (-> JsObject) (:features :js-ffi)\n      :ns $ %{} 'NsEntry (:doc |)\n        :code $ quote $ ns repro.core",
    ),
  )
  .expect("write browser-calls-cached-node snapshot");
  let cross_js_all = run_calcit(&cross_js_mismatch, &["--check-only", "--all-defs", "--format", "json"]);
  assert!(
    !cross_js_all.status.success(),
    "browser adapter calling cached node adapter must fail --all-defs"
  );
  assert!(String::from_utf8_lossy(&cross_js_all.stdout).contains("E_TARGET_MISMATCH"));
  let cross_js_ns = run_calcit(&cross_js_mismatch, &["--check-only", "--ns", "repro.core", "--format", "json"]);
  assert!(
    !cross_js_ns.status.success(),
    "browser adapter calling cached node adapter must fail --ns"
  );
  assert!(String::from_utf8_lossy(&cross_js_ns.stdout).contains("E_TARGET_MISMATCH"));

  // 10. `--init-fn` CLI override, macro-expanded call from `:native`, and alternate `:native` entry `:modules`
  //     all prevent false isolation on `--check-only --ns` and `--all-defs`!
  let init_override_snapshot = directory.0.join("init-fn-override.cirru");
  let init_override_source = migrated_source
    .replace(
      ":require $ repro.core :refer $ add-one",
      ":require $ repro.core :refer $ add-one to-js",
    )
    .replace(
      "'reload! $ %{} 'CodeEntry",
      "'alt-main! $ %{} 'CodeEntry\n          :code $ quote $ defn alt-main! () (let ((_ $ to-js 1)) &unit)\n          :schema $ quote $ Fn (-> Unit)\n        'reload! $ %{} 'CodeEntry",
    );
  assert!(
    init_override_source.contains("'alt-main!"),
    "init-override replacement must insert alt-main!:\n{init_override_source}"
  );
  fs::write(&init_override_snapshot, init_override_source).expect("write init-fn override snapshot");
  assert_success(
    &run_calcit(&init_override_snapshot, &["--check-only", "--ns", "repro.core", "--format", "json"]),
    "without --init-fn override, unreachable to-js passes --ns",
  );
  let init_override_ns = run_calcit(
    &init_override_snapshot,
    &[
      "--init-fn",
      "repro.main/alt-main!",
      "--check-only",
      "--ns",
      "repro.core",
      "--format",
      "json",
    ],
  );
  assert!(
    !init_override_ns.status.success(),
    "--init-fn override reaching to-js must fail --ns"
  );
  assert!(String::from_utf8_lossy(&init_override_ns.stdout).contains("E_TARGET_MISMATCH"));

  let macro_reach_snapshot = directory.0.join("macro-reach-native.cirru");
  fs::copy(&snapshot, &macro_reach_snapshot).expect("copy migrated snapshot for macro reachability");
  assert_success(
    &run_calcit(
      &macro_reach_snapshot,
      &[
        "edit",
        "def",
        "repro.main/emit-to-js",
        "--input-format",
        "cirru",
        "--code",
        "quote $ defmacro emit-to-js (x) $ let ((head (turn-symbol (str \"|repro.core/\" \"|to-js\")))) $ quasiquote (~head ~x)",
      ],
    ),
    "add emit-to-js macro",
  );
  assert_success(
    &run_calcit(
      &macro_reach_snapshot,
      &[
        "edit",
        "def",
        "repro.main/main!",
        "--overwrite",
        "--input-format",
        "cirru",
        "--code",
        "quote $ defn main! () (let ((_ (emit-to-js 1))) (println (add-one 1)))",
      ],
    ),
    "call emit-to-js macro from native main!",
  );
  for args in [
    &["--check-only", "--all-defs", "--format", "json"][..],
    &["--check-only", "--ns", "repro.core", "--format", "json"][..],
  ] {
    let macro_out = run_calcit(&macro_reach_snapshot, args);
    assert!(
      !macro_out.status.success(),
      "macro-expanded call from :native entry must fail {args:?}"
    );
    let combined = format!(
      "{}\n{}",
      String::from_utf8_lossy(&macro_out.stdout),
      String::from_utf8_lossy(&macro_out.stderr)
    );
    assert!(combined.contains("E_TARGET_MISMATCH"), "{args:?}:\n{combined}");
  }

  let alt_mod_file = directory.0.join("alt-entry-mod.cirru");
  fs::write(
    &alt_mod_file,
    r#"{}
  :package |alt-mod
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'alt.mod/main!) (:mode :native) (:reload-fn 'alt.mod/reload!) (:target :native)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'alt.mod $ %{} 'FileEntry
      :defs $ {}
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () (let ((_ $ repro.core/to-js 1)) &unit)
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'reload! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns alt.mod
          :require $ repro.core :as repro.core
"#,
  )
  .expect("write alt-entry-mod.cirru");
  let alt_entry_snapshot = directory.0.join("alt-entry-with-mod.cirru");
  let alt_entry_source = migrated_source
    .replace(
      ":entries $ {} $ :default\n    {} (:init-fn 'repro.main/main!) (:mode :native) (:reload-fn 'repro.main/reload!) (:target :native)",
      ":entries $ {}\n    :default $ {} (:init-fn 'repro.main/main!) (:mode :native) (:reload-fn 'repro.main/reload!) (:target :native)",
    )
    .replace(
      "      :modules $ []\n  :files",
      "      :modules $ []\n    :alt $ {} (:init-fn 'alt.mod/main!) (:mode :native) (:reload-fn 'alt.mod/reload!) (:target :native)\n      :modules $ [] |./alt-entry-mod.cirru\n  :files",
    );
  assert!(
    alt_entry_source.contains(":alt $ {}"),
    "alt-entry replacement must insert :alt entry:\n{alt_entry_source}"
  );
  fs::write(&alt_entry_snapshot, alt_entry_source).expect("write alt-entry-with-mod.cirru");
  let alt_entry_ns = run_calcit(&alt_entry_snapshot, &["--check-only", "--ns", "repro.core", "--format", "json"]);
  assert!(
    !alt_entry_ns.status.success(),
    "alternate :native entry reaching to-js via its own :modules must fail --ns"
  );
  let alt_entry_json: serde_json::Value = serde_json::from_slice(&alt_entry_ns.stdout).expect("parse alt-entry ns json");
  assert_eq!(alt_entry_json["data"]["summary"]["definitions_selected"], 2, "{alt_entry_json}");
  assert!(String::from_utf8_lossy(&alt_entry_ns.stdout).contains("E_TARGET_MISMATCH"));

  // 11. Incomplete non-JS entry scan (earlier hard error before macro call `(emit-to-js 1)`)
  //     must conservatively decline JS isolation rather than trusting a partial reachability set.
  let incomplete_scan_snapshot = directory.0.join("incomplete-native-scan.cirru");
  fs::copy(&macro_reach_snapshot, &incomplete_scan_snapshot).expect("copy macro_reach_snapshot");
  assert_success(
    &run_calcit(
      &incomplete_scan_snapshot,
      &[
        "edit",
        "def",
        "repro.main/main!",
        "--overwrite",
        "--input-format",
        "cirru",
        "--code",
        "quote $ defn main! () (let ((_ (calcit.js/js-array 1)) (_ (emit-to-js 1))) (println (add-one 1)))",
      ],
    ),
    "insert earlier hard error before emit-to-js in native main!",
  );
  let incomplete_scan_ns = run_calcit(
    &incomplete_scan_snapshot,
    &["--check-only", "--ns", "repro.core", "--format", "json"],
  );
  assert!(
    !incomplete_scan_ns.status.success(),
    "incomplete native reachability scan must decline JS isolation for --ns repro.core"
  );
  assert!(String::from_utf8_lossy(&incomplete_scan_ns.stdout).contains("E_TARGET_MISMATCH"));

  // 12. Per-entry macro-discovered roots in multi-entry `--all-defs` stay on the entry that reached them
  //     (`:wasm` allows `:dbg`, `:default` `:native` forbids `:dbg`).
  let multi_entry_macro_snapshot = directory.0.join("multi-entry-per-entry-macro.cirru");
  fs::write(
    &multi_entry_macro_snapshot,
    r#"{}
  :package |repro
  :entries $ {}
    :default $ {} (:description |) (:init-fn 'repro.main/main!) (:mode :native) (:reload-fn 'repro.main/reload!) (:target :native)
      :feature-policy $ {} (:dbg :error)
      :modules $ []
      :type-slots $ {}
    :wasm $ {} (:description |) (:init-fn 'repro.wasm/main!) (:mode :native) (:reload-fn 'repro.wasm/reload!) (:target :wasm)
      :feature-policy $ {} (:dbg :allow)
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'repro.core $ %{} 'FileEntry
      :defs $ {}
        'add-one $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn add-one (x) (+ x 1)
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'to-js $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn to-js (x) (calcit.js/js-array x)
          :examples $ []
          :schema $ quote $ Fn Number (-> JsObject) (:features :js-ffi)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns repro.core
    'repro.wasm-only $ %{} 'FileEntry
      :defs $ {}
        'trace-id $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn trace-id (x) (let ((_ (dbg x))) x)
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns repro.wasm-only
    'repro.wasm $ %{} 'FileEntry
      :defs $ {}
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'reload! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns repro.wasm
    'repro.main $ %{} 'FileEntry
      :defs $ {}
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () (let ((_ (repro.core/add-one 1))) &unit)
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'reload! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns repro.main
          :require $ repro.core :as repro.core
"#,
  )
  .expect("write multi-entry per-entry macro snapshot");
  assert_success(
    &run_calcit(
      &multi_entry_macro_snapshot,
      &[
        "edit",
        "def",
        "repro.wasm/emit-trace",
        "--input-format",
        "cirru",
        "--code",
        "quote $ defmacro emit-trace (x) $ let ((head (turn-symbol (str \"|repro.wasm-only/\" \"|trace-id\")))) $ quasiquote (~head ~x)",
      ],
    ),
    "add emit-trace macro to repro.wasm",
  );
  assert_success(
    &run_calcit(
      &multi_entry_macro_snapshot,
      &[
        "edit",
        "def",
        "repro.wasm/main!",
        "--overwrite",
        "--input-format",
        "cirru",
        "--code",
        "quote $ defn main! () (let ((_ (emit-trace 1))) &unit)",
      ],
    ),
    "call emit-trace from repro.wasm/main!",
  );
  let multi_macro_out = run_calcit(&multi_entry_macro_snapshot, &["--check-only", "--all-defs", "--format", "json"]);
  assert_success(
    &multi_macro_out,
    "wasm-only macro-reached helper must be checked under :wasm policy, not :default :native policy",
  );
  let multi_macro_json: serde_json::Value = serde_json::from_slice(&multi_macro_out.stdout).expect("parse multi-entry macro json");
  let multi_defs = multi_macro_json["data"]["definitions"].as_array().expect("definitions array");
  assert!(
    multi_defs
      .iter()
      .any(|row| row["definition"] == "repro.wasm-only/trace-id" && row["status"] == "passed"),
    "{multi_macro_json}"
  );
  assert!(
    multi_defs
      .iter()
      .any(|row| row["definition"] == "repro.core/to-js" && row["status"] == "passed"),
    "{multi_macro_json}"
  );

  // 13. Shadowed `:refer` import of `to-js` in `:native` `main!` does NOT mark `repro.core/to-js` non-JS-reachable!
  let shadowed_native_snapshot = directory.0.join("shadowed-native-import.cirru");
  fs::write(
    &shadowed_native_snapshot,
    migrated_source
      .replace(
        ":require $ repro.core :refer $ add-one",
        ":require $ repro.core :refer $ add-one to-js",
      )
      .replace(
        "defn main! () $ println (add-one 1)",
        "defn main! () $ let ((to-js 1)) $ println (add-one to-js)",
      ),
  )
  .expect("write shadowed native import snapshot");
  assert_success(
    &run_calcit(
      &shadowed_native_snapshot,
      &["--check-only", "--ns", "repro.core", "--format", "json"],
    ),
    "shadowed to-js import in native main! must not block --ns repro.core isolation",
  );
  assert_success(
    &run_calcit(&shadowed_native_snapshot, &["--check-only", "--all-defs", "--format", "json"]),
    "shadowed to-js import in native main! must not block --all-defs isolation",
  );

  // 14. Shadowed `:refer` import of an unselected broken `:js-ffi` adapter in `--check-only --ns repro.wrap`
  //     must NOT compile the unused unselected adapter!
  let shadowed_unselected_snapshot = directory.0.join("shadowed-unselected-adapter.cirru");
  fs::copy(&snapshot, &shadowed_unselected_snapshot).expect("copy snapshot for shadowed unselected adapter");
  assert_success(
    &run_calcit(
      &shadowed_unselected_snapshot,
      &[
        "edit",
        "def",
        "repro.core/broken-to-js",
        "--input-format",
        "cirru",
        "--code",
        "quote $ defn broken-to-js (x) (calcit.js/js-get (calcit.js/js-array x) |0)",
      ],
    ),
    "add broken unselected :js-ffi adapter",
  );
  assert_success(
    &run_calcit(
      &shadowed_unselected_snapshot,
      &[
        "edit",
        "schema",
        "repro.core/broken-to-js",
        "--input-format",
        "cirru",
        "--code",
        "quote $ Fn Number (-> JsObject) (:features :js-ffi)",
      ],
    ),
    "set :js-ffi schema on broken-to-js",
  );
  assert_success(
    &run_calcit(&shadowed_unselected_snapshot, &["edit", "add-ns", "repro.wrap"]),
    "add repro.wrap namespace",
  );
  assert_success(
    &run_calcit(
      &shadowed_unselected_snapshot,
      &[
        "edit",
        "add-import",
        "repro.wrap",
        "--code",
        "quote $ repro.core :refer $ add-one broken-to-js",
      ],
    ),
    "add repro.core import in repro.wrap",
  );
  assert_success(
    &run_calcit(
      &shadowed_unselected_snapshot,
      &[
        "edit",
        "def",
        "repro.wrap/use-shadowed",
        "--input-format",
        "cirru",
        "--code",
        "quote $ defn use-shadowed (x) (let ((broken-to-js x)) (add-one broken-to-js))",
      ],
    ),
    "add use-shadowed shadowing broken-to-js",
  );
  assert_success(
    &run_calcit(
      &shadowed_unselected_snapshot,
      &[
        "edit",
        "schema",
        "repro.wrap/use-shadowed",
        "--input-format",
        "cirru",
        "--code",
        "quote $ Fn Number (-> Number)",
      ],
    ),
    "set schema on use-shadowed",
  );
  assert_success(
    &run_calcit(
      &shadowed_unselected_snapshot,
      &["--check-only", "--ns", "repro.wrap", "--format", "json"],
    ),
    "shadowed import of broken unselected :js-ffi adapter must not fail --ns repro.wrap",
  );

  // 15. Selected wrapper in `repro.wrap` reaching unselected `repro.core/to-js` ONLY via macro expansion
  //     must still check `repro.core/to-js` under JS capability semantics in `--check-only --ns repro.wrap`!
  let macro_unselected_snapshot = directory.0.join("macro-unselected-adapter.cirru");
  fs::copy(&snapshot, &macro_unselected_snapshot).expect("copy snapshot for macro unselected adapter");
  assert_success(
    &run_calcit(&macro_unselected_snapshot, &["edit", "add-ns", "repro.wrap"]),
    "add repro.wrap namespace",
  );
  assert_success(
    &run_calcit(
      &macro_unselected_snapshot,
      &[
        "edit",
        "def",
        "repro.wrap/emit-core-to-js",
        "--input-format",
        "cirru",
        "--code",
        "quote $ defmacro emit-core-to-js (x) $ let ((head (turn-symbol (str \"|repro.core/\" \"|to-js\")))) $ quasiquote (~head ~x)",
      ],
    ),
    "add emit-core-to-js macro in repro.wrap",
  );
  assert_success(
    &run_calcit(
      &macro_unselected_snapshot,
      &[
        "edit",
        "def",
        "repro.wrap/wrap-via-macro",
        "--input-format",
        "cirru",
        "--code",
        "quote $ defn wrap-via-macro (x) (emit-core-to-js x)",
      ],
    ),
    "add wrap-via-macro calling emit-core-to-js",
  );
  assert_success(
    &run_calcit(
      &macro_unselected_snapshot,
      &[
        "edit",
        "schema",
        "repro.wrap/wrap-via-macro",
        "--input-format",
        "cirru",
        "--code",
        "quote $ Fn Number (-> JsObject)",
      ],
    ),
    "set schema on wrap-via-macro",
  );
  assert_success(
    &run_calcit(
      &macro_unselected_snapshot,
      &["--check-only", "--ns", "repro.wrap", "--format", "json"],
    ),
    "macro-constructed call to unselected isolated :js-ffi adapter must pass --ns repro.wrap",
  );
  assert_success(
    &run_calcit(
      &macro_unselected_snapshot,
      &[
        "edit",
        "def",
        "repro.core/to-js",
        "--overwrite",
        "--input-format",
        "cirru",
        "--code",
        "quote $ defn to-js (x) (calcit.js/js-get (calcit.js/js-array x) |0)",
      ],
    ),
    "inject JS FFI error into unselected macro-reached to-js",
  );
  let macro_unselected_bad = run_calcit(
    &macro_unselected_snapshot,
    &["--check-only", "--ns", "repro.wrap", "--format", "json"],
  );
  assert!(
    !macro_unselected_bad.status.success(),
    "error inside unselected macro-reached :js-ffi adapter must fail --ns repro.wrap"
  );
  assert!(String::from_utf8_lossy(&macro_unselected_bad.stdout).contains("E_JS_FFI_CONTRACT"));
}

#[test]
fn dynamic_policy_catches_unisolated_open_calls_and_unhinted_local_lambdas() {
  let directory = TestDirectory::create();
  let snapshot = directory.snapshot();

  let build_snapshot = |policy_cirru: &str| {
    format!(
      r#"{{}} (:package |app)
  :entries $ {{}}
    :default $ {{}} (:description |) (:init-fn 'app.main/main!) (:mode :js) (:reload-fn 'app.main/main!) (:target :node)
      :feature-policy $ {policy_cirru}
      :modules $ []
      :type-slots $ {{}}
  :files $ {{}}
    'app.main $ %{{}} 'FileEntry
      :ns $ %{{}} 'NsEntry (:doc |)
        :code $ quote $ ns app.main
      :defs $ {{}}
        'open-wire-reader $ %{{}} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn open-wire-reader (raw)
            &get-def-schema raw
          :schema $ quote $ Fn String (-> Dynamic) (:open :reflect)
        'bad-def-schema $ %{{}} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn bad-def-schema (raw)
            let
                _schema $ &get-def-schema raw
              , 0
          :schema $ quote $ Fn String (-> Number)
        'bad-open-call $ %{{}} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn bad-open-call (raw)
            let
                _v $ open-wire-reader raw
              , 0
          :schema $ quote $ Fn String (-> Number)
        'bad-local-fn $ %{{}} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn bad-local-fn ()
            let
                fmt $ fn (x) (str x)
                _a $ fmt 41
                _b $ fmt |ok
              , 0
          :schema $ quote $ Fn (-> Number)
        'ok-isolated-open $ %{{}} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn ok-isolated-open (raw)
            let
                _schema $ &get-def-schema raw
              , 1
          :schema $ quote $ Fn String (-> Number) (:open :reflect)
        'main! $ %{{}} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn main! ()
            let
                *acc $ ref 10
                bump $ fn (n)
                  fn-type $ Fn Number (-> Number)
                  + n 1
                items $ map ([] 1 2) $ fn (x) (+ x 5)
                _ $ swap! *acc $ fn (cur) (+ cur (count items))
              match (json:parse "|{{\"ok\":true}}")
                (:ok _j)
                  match (edn:parse "|{{}} (:a 1)")
                    (:ok _e)
                      let
                          _ $ assert= 13 $ bump (deref *acc)
                        , &unit
                    (:err msg) (raise msg)
                (:err msg) (raise msg)
          :schema $ quote $ Fn (-> Unit)
"#
    )
  };

  // 1. `:dynamic :warn` stays non-blocking while surfacing W_DYNAMIC_BOUNDARY_REQUIRED on each leaky def.
  fs::write(&snapshot, build_snapshot("{} (:dynamic :warn)")).expect("write warn snapshot");
  let warn_out = run_calcit(&snapshot, &["--check-only", "--all-defs", "--keep-going", "--format", "json"]);
  assert_success(&warn_out, ":dynamic :warn should remain non-blocking");
  let warn_json: serde_json::Value = serde_json::from_slice(&warn_out.stdout).expect("parse warn json");
  let warn_advisories = warn_json["data"]["advisories"].as_array().expect("warn advisories");
  for (def_id, expected_hint) in [
    ("app.main/bad-def-schema", "any:box"),
    ("app.main/bad-open-call", "open-wire-reader"),
    ("app.main/bad-local-fn", "fn-type"),
  ] {
    assert!(
      warn_advisories.iter().any(|d| {
        d["definition"] == def_id
          && d["code"] == "W_DYNAMIC_BOUNDARY_REQUIRED"
          && d["message"].as_str().is_some_and(|m| m.contains(expected_hint))
      }),
      "expected W_DYNAMIC_BOUNDARY_REQUIRED with `{expected_hint}` for {def_id} in {warn_advisories:?}"
    );
  }
  for clean_id in ["app.main/open-wire-reader", "app.main/ok-isolated-open", "app.main/main!"] {
    assert!(
      !warn_advisories.iter().any(|d| d["definition"] == clean_id),
      "unexpected warning on {clean_id}: {warn_advisories:?}"
    );
  }

  // 2. `:dynamic :error` blocks `--check-only --all-defs` on those leaky defs while clean `main!` passes both `--check-only` and `js --check-only`.
  fs::write(&snapshot, build_snapshot("{} (:dynamic :error)")).expect("write error snapshot");
  assert_success(
    &run_calcit(&snapshot, &["--check-only"]),
    "clean entry main! must pass --check-only under :dynamic :error",
  );
  assert_success(
    &run_calcit(&snapshot, &["js", "--check-only"]),
    "clean entry main! must pass js --check-only under :dynamic :error",
  );

  let err_all = run_calcit(&snapshot, &["--check-only", "--all-defs", "--keep-going", "--format", "json"]);
  assert_eq!(err_all.status.code(), Some(1), ":dynamic :error must fail --all-defs");
  let err_json: serde_json::Value = serde_json::from_slice(&err_all.stdout).expect("parse err json");
  let defs = err_json["data"]["definitions"].as_array().expect("definitions array");
  for (def_id, expected_hint) in [
    ("app.main/bad-def-schema", "any:box"),
    ("app.main/bad-open-call", "open-wire-reader"),
    ("app.main/bad-local-fn", "fn-type"),
  ] {
    let row = defs.iter().find(|r| r["definition"] == def_id).expect("row exists");
    assert_eq!(row["status"], "failed", "{def_id} must fail under :dynamic :error: {row}");
    let diags = row["diagnostics"].as_array().expect("row diagnostics");
    assert!(
      diags
        .iter()
        .any(|d| d["code"] == "E_DYNAMIC_BOUNDARY_REQUIRED" && d["message"].as_str().is_some_and(|m| m.contains(expected_hint))),
      "expected E_DYNAMIC_BOUNDARY_REQUIRED with `{expected_hint}` for {def_id}: {diags:?}"
    );
  }
  for clean_id in ["app.main/open-wire-reader", "app.main/ok-isolated-open", "app.main/main!"] {
    let row = defs.iter().find(|r| r["definition"] == clean_id).expect("clean row exists");
    assert_eq!(row["status"], "passed", "{clean_id} must pass under :dynamic :error: {row}");
  }
}

#[test]
fn retired_062_core_apis_and_deprecated_call_audit() {
  let directory = TestDirectory::create();
  let snapshot = directory.snapshot();

  // 1. All 7 deleted reflection & open-EDN helpers emit E_REMOVED_CORE_FUNCTION with migration hints.
  for (call_expr, expected_hint) in [
    ("&methods-of 1", "calcit query"),
    ("&inspect-methods 1", "calcit query"),
    ("data-view 1", "Any"),
    ("edn:from-dynamic 1", "edn:parse"),
    ("edn:distinct $ [] 1", "edn:parse"),
    ("edn:sort $ [] 1", "edn:parse"),
    ("tagging-edn $ {} (:a 1)", "EdnValue"),
  ] {
    fs::write(
      &snapshot,
      format!(
        r#"
{{}} (:package |app)
  :entries $ {{}}
    :default $ {{}} (:description |) (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/main!) (:target :native)
      :feature-policy $ {{}}
      :modules $ []
      :type-slots $ {{}}
  :files $ {{}}
    |app.main $ %{{}} :FileEntry
      :ns $ %{{}} :NsEntry (:doc |) (:code $ quote $ ns app.main)
      :defs $ {{}}
        |main! $ %{{}} :CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn main! () ({call_expr}) &unit
          :schema $ quote $ Fn (-> Unit)
"#
      ),
    )
    .expect("write deleted-api snapshot");
    let check = run_calcit(&snapshot, &["--check-only"]);
    assert!(!check.status.success(), "{call_expr} must fail check-only");
    let combined = format!(
      "{}{}",
      String::from_utf8_lossy(&check.stdout),
      String::from_utf8_lossy(&check.stderr)
    );
    assert!(
      combined.contains("E_REMOVED_CORE_FUNCTION") && combined.contains(expected_hint),
      "{call_expr}: expected E_REMOVED_CORE_FUNCTION with `{expected_hint}`, got:\n{combined}"
    );
  }

  // 2. Bare JS syntax procs report E_REMOVED_CORE_FUNCTION pointing to `calcit.js/<name>`, while `calcit.js/<name>` passes.
  for (name, call_expr) in [
    ("js-await", "calcit.js/js-await"),
    ("to-js-data", "calcit.js/to-js-data"),
    ("js-array", "calcit.js/js-array"),
  ] {
    let bare = call_expr.strip_prefix("calcit.js/").unwrap();
    let make_js_snap = |expr: &str| {
      format!(
        r#"
{{}} (:package |app)
  :entries $ {{}}
    :default $ {{}} (:description |) (:init-fn 'app.main/main!) (:mode :js) (:reload-fn 'app.main/main!) (:target :node)
      :feature-policy $ {{}} (:dynamic :allow)
      :modules $ []
      :type-slots $ {{}}
  :files $ {{}}
    |app.main $ %{{}} :FileEntry
      :ns $ %{{}} :NsEntry (:doc |) (:code $ quote $ ns app.main)
      :defs $ {{}}
        |main! $ %{{}} :CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn main! ()
            fn-type Async
            {expr}
            , &unit
          :schema $ quote $ Fn (-> Unit) (:features :js-ffi) (:async)
"#
      )
    };
    let bare_expr = match bare {
      "js-await" => "js-await (calcit.js/new js/Promise (fn (r _j) (r 1)))",
      "to-js-data" => "to-js-data $ [] 1 2",
      _ => "js-array 1 2",
    };
    fs::write(&snapshot, make_js_snap(bare_expr)).expect("write bare js snapshot");
    let bare_res = run_calcit(&snapshot, &["--check-only"]);
    assert!(!bare_res.status.success(), "bare {name} must fail check-only");
    let bare_out = format!(
      "{}{}",
      String::from_utf8_lossy(&bare_res.stdout),
      String::from_utf8_lossy(&bare_res.stderr)
    );
    assert!(
      bare_out.contains("E_REMOVED_CORE_FUNCTION") && bare_out.contains(call_expr) && bare_out.contains("js-ffi-namespace-v1"),
      "bare {name}: expected E_REMOVED_CORE_FUNCTION -> `{call_expr}`:\n{bare_out}"
    );

    let qual_expr = match bare {
      "js-await" => "calcit.js/js-await (calcit.js/new js/Promise (fn (r _j) (r 1)))",
      "to-js-data" => "calcit.js/to-js-data $ [] 1 2",
      _ => "calcit.js/js-array 1 2",
    };
    fs::write(&snapshot, make_js_snap(qual_expr)).expect("write qualified js snapshot");
    assert_success(
      &run_calcit(&snapshot, &["--check-only"]),
      &format!("qualified `{call_expr}` must pass js check-only"),
    );
  }

  // 3. Stage 3.2: the 7 previously deprecated open APIs are physically removed and report E_REMOVED_CORE_FUNCTION.
  for (name, call_expr, expected_hint) in [
    ("json-parse", "json-parse \"|1\"", "json:parse"),
    ("try-parse-json", "try-parse-json \"|1\"", "json:parse"),
    ("parse-cirru-edn", "parse-cirru-edn \"|1\"", "edn:parse"),
    ("try-parse-cirru-edn", "try-parse-cirru-edn \"|1\"", "edn:parse"),
    ("type-of", "type-of 1", "any:downcast"),
    ("struct?", "struct? 1", "try-struct->map"),
    ("turn-tag", "turn-tag |ok", "to-tag"),
  ] {
    fs::write(
      &snapshot,
      format!(
        r#"
{{}} (:package |app)
  :entries $ {{}}
    :default $ {{}} (:description |) (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/main!) (:target :native)
      :feature-policy $ {{}} (:dynamic :allow)
      :modules $ []
      :type-slots $ {{}}
  :files $ {{}}
    |app.main $ %{{}} :FileEntry
      :ns $ %{{}} :NsEntry (:doc |) (:code $ quote $ ns app.main)
      :defs $ {{}}
        |main! $ %{{}} :CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn main! ()
            let ((_v $ {call_expr}))
              , &unit
          :schema $ quote $ Fn (-> Unit)
"#
      ),
    )
    .expect("write retired stage 3.2 snapshot");
    let res = run_calcit(&snapshot, &["--check-only"]);
    assert!(!res.status.success(), "retired Stage 3.2 API `{name}` must fail check-only");
    let out = format!("{}{}", String::from_utf8_lossy(&res.stdout), String::from_utf8_lossy(&res.stderr));
    assert!(
      out.contains("E_REMOVED_CORE_FUNCTION") && out.contains(expected_hint),
      "retired `{name}`: expected E_REMOVED_CORE_FUNCTION + `{expected_hint}`:\n{out}"
    );
  }

  // 4. `analyze weak-types --only deprecated-call` still surfaces `try` syntax.
  fs::write(
    &snapshot,
    r#"
{} (:package |app)
  :entries $ {}
    :default $ {} (:description |) (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/main!) (:target :native)
      :feature-policy $ {} (:dynamic :allow)
      :modules $ []
      :type-slots $ {}
  :files $ {}
    |app.main $ %{} :FileEntry
      :ns $ %{} :NsEntry (:doc |) (:code $ quote $ ns app.main)
      :defs $ {}
        |main! $ %{} :CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn main! ()
            let
                _e $ try 1 (fn (_err) 0)
              , &unit
          :schema $ quote $ Fn (-> Unit)
"#,
  )
  .expect("write deprecated-call snapshot");
  let audit = run_calcit(
    &snapshot,
    &["analyze", "weak-types", "--only", "deprecated-call", "--format", "json"],
  );
  assert_success(&audit, "analyze deprecated-call");
  let report: serde_json::Value = serde_json::from_slice(&audit.stdout).expect("parse deprecated-call json");
  let json_text = report.to_string();
  assert!(
    json_text.contains("\"calcit.core/try\""),
    "expected deprecated API `calcit.core/try` in report: {json_text}"
  );
}

#[test]
fn retired_anonymous_enum_reports_e_removed_anonymous_enum() {
  for (label, schema) in [
    ("AnyEnum param", "Fn AnyEnum (-> Unit) (:open :reflect)"),
    ("bare Enum param", "Fn Enum (-> Unit)"),
    ("AnyEnum where bound", "Fn T (-> T) (:generics T) (:where (T AnyEnum))"),
  ] {
    let source = format!(
      r#"
{{}} (:package |app)
  :entries $ {{}}
    :default $ {{}} (:description |) (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/main!) (:target :native)
      :feature-policy $ {{}} (:dynamic :allow)
      :modules $ []
      :type-slots $ {{}}
  :files $ {{}}
    |app.main $ %{{}} :FileEntry
      :ns $ %{{}} :NsEntry (:doc |) (:code $ quote $ ns app.main)
      :defs $ {{}}
        |bad $ %{{}} :CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn bad (x) x
          :schema $ quote $ {schema}
        |main! $ %{{}} :CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn main! () &unit
          :schema $ quote $ Fn (-> Unit)
"#
    );
    let result = calcit::test_support::check_snapshot_edn(&source, &calcit::test_support::CheckOptions::new().with_all_defs(true));
    let out = match result {
      Ok(outcome) => {
        assert!(!outcome.is_ok(), "{label} must fail check-only");
        format_check_diagnostics(&outcome)
      }
      Err(err) => err,
    };
    assert!(out.contains("E_REMOVED_SYNTAX"), "{label}: expected E_REMOVED_SYNTAX:\n{out}");
  }
}

#[test]
fn retired_try_apply_and_user_variadic_fail_with_compile_time_errors() {
  let directory = TestDirectory::create();
  let snapshot = directory.snapshot();

  fs::write(
    &snapshot,
    r#"
{} (:package |app)
  :entries $ {}
    :default $ {} (:description |) (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/main!) (:target :native)
      :feature-policy $ {} (:dynamic :allow)
      :modules $ []
      :type-slots $ {}
  :files $ {}
    |app.main $ %{} :FileEntry
      :ns $ %{} :NsEntry (:doc |) (:code $ quote $ ns app.main)
      :defs $ {}
        |my-macro $ %{} :CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defmacro my-macro (& body)
            quasiquote $ do ~@body
          :schema $ quote $ Macro (& (Expr Number)) (-> (Expr Number))
        |opt-ok $ %{} :CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn opt-ok (x y)
            + x $ .unwrap-or y 0
          :schema $ quote $ Fn Number (Option Number) (-> Number)
        |var-defn $ %{} :CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn var-defn (head & more)
            + head $ count more
          :schema $ quote $ Fn Number (& Number) (-> Number)
        |use-var-fn $ %{} :CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn use-var-fn ()
            let
                f $ fn (a & xs)
                  fn-type $ Fn Number (& Number) (-> Number)
                  + a $ count xs
              f 1 2 3
          :schema $ quote $ Fn (-> Number)
        |use-apply $ %{} :CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn use-apply (xs)
            let
                a $ apply + ([] 1 2)
                b $ apply + xs
              + a 1
          :schema $ quote $ Fn (List Number) (-> Number) (:open :reflect)
        |use-try $ %{} :CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn use-try ()
            try (+ 1 2)
              fn (_err) 0
          :schema $ quote $ Fn (-> Number)
        |main! $ %{} :CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn main! ()
            let
                _a $ my-macro 1 2
                _b $ opt-ok 1
              , &unit
          :schema $ quote $ Fn (-> Unit)
"#,
  )
  .expect("write retired 0.65.0 features snapshot");

  let check = run_calcit(&snapshot, &["--check-only", "--all-defs", "--keep-going", "--format", "json"]);
  assert!(
    !check.status.success(),
    "retired try, apply, and user variadics must fail check-only"
  );
  let report: serde_json::Value = serde_json::from_slice(&check.stdout).expect("parse check-only json");
  let definitions = report["data"]["definitions"].as_array().expect("definitions array");

  let has_diag = |def: &str, code: &str, needle: &str| {
    definitions.iter().any(|row| {
      row["definition"].as_str() == Some(def)
        && row["status"].as_str() == Some("failed")
        && row["diagnostics"].as_array().is_some_and(|diags| {
          diags
            .iter()
            .any(|item| item["code"].as_str() == Some(code) && item["message"].as_str().is_some_and(|msg| msg.contains(needle)))
        })
    })
  };

  assert!(
    has_diag("app.main/var-defn", "E_REMOVED_SYNTAX", "var-defn"),
    "expected E_REMOVED_SYNTAX on app.main/var-defn, got: {definitions:#?}"
  );
  assert!(
    has_diag("app.main/use-var-fn", "E_REMOVED_SYNTAX", "& args"),
    "expected E_REMOVED_SYNTAX on app.main/use-var-fn, got: {definitions:#?}"
  );
  assert!(
    has_diag("app.main/use-apply", "E_REMOVED_CORE_FUNCTION", "apply"),
    "expected E_REMOVED_CORE_FUNCTION on app.main/use-apply, got: {definitions:#?}"
  );
  assert!(
    has_diag("app.main/use-try", "E_REMOVED_SYNTAX", "Result<T, E>"),
    "expected E_REMOVED_SYNTAX on app.main/use-try, got: {definitions:#?}"
  );
  for ok_def in ["app.main/my-macro", "app.main/opt-ok", "app.main/main!"] {
    let row = definitions
      .iter()
      .find(|row| row["definition"].as_str() == Some(ok_def))
      .unwrap_or_else(|| panic!("missing definition row for {ok_def}"));
    assert_eq!(row["status"].as_str(), Some("passed"), "{ok_def} must remain passing: {row:#?}");
  }
}

#[test]
fn check_only_unifies_typed_ir_and_core_lint_with_js_and_static_core_targets() {
  let directory = TestDirectory::create();
  let snapshot = directory.snapshot();

  // 1. A `:mode :js` Static-Core snapshot calling a JS-unsupported proc (`&get-os`)
  // passes frontend preprocessing, so previously `calcit --check-only` passed while
  // `calcit js` failed. Now `calcit --check-only` catches it directly, matching `calcit js`.
  fs::write(
    &snapshot,
    r#"{} (:package |demo)
  :entries $ {}
    :default $ {} (:description |) (:init-fn 'demo.main/main!) (:mode :js) (:reload-fn 'demo.main/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'demo.main $ %{} 'FileEntry
      :defs $ {}
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let ((os (&get-os)))
              do
                &str:concat "|os=" (to-string os)
                , &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.main
"#,
  )
  .expect("write js-unsupported snapshot");

  let check_only = run_calcit(&snapshot, &["--check-only"]);
  assert!(
    !check_only.status.success(),
    "`calcit --check-only` on :mode :js must reject JS-unsupported proc instead of passing:\nstdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&check_only.stdout),
    String::from_utf8_lossy(&check_only.stderr),
  );
  let check_stderr = String::from_utf8_lossy(&check_only.stderr);
  assert!(
    check_stderr.contains("JavaScript target check failed") && check_stderr.contains("&get-os"),
    "expected JS target check error mentioning &get-os, got:\n{check_stderr}"
  );

  let js_check_only = run_calcit(&snapshot, &["js", "--check-only"]);
  assert!(!js_check_only.status.success(), "`calcit js --check-only` must also reject &get-os");
  let js_stderr = String::from_utf8_lossy(&js_check_only.stderr);
  assert!(
    js_stderr.contains("JavaScript target check failed") && js_stderr.contains("&get-os"),
    "expected matching `calcit js --check-only` diagnostic, got:\n{js_stderr}"
  );

  // 2. A `:mode :js` Static-Core snapshot with a clean body passes both `--check-only` and `js --check-only`.
  fs::write(
    &snapshot,
    r#"{} (:package |demo)
  :entries $ {}
    :default $ {} (:description |) (:init-fn 'demo.main/main!) (:mode :js) (:reload-fn 'demo.main/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'demo.main $ %{} 'FileEntry
      :defs $ {}
        'Point $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Point (:x Number) (:y Number)
          :examples $ []
          :schema nil
        'add-coords $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn add-coords (p)
            &+ (:x p) (:y p)
          :examples $ []
          :schema $ quote $ Fn Point (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let ((p (Point :x 3 :y 4)))
              let ((_sum (add-coords p)))
                , &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.main
"#,
  )
  .expect("write clean js static-core snapshot");

  assert_success(&run_calcit(&snapshot, &["--check-only"]), "clean JS static-core --check-only");
  assert_success(
    &run_calcit(&snapshot, &["js", "--check-only"]),
    "clean JS static-core js --check-only",
  );
  assert_success(
    &run_calcit(&snapshot, &["--check-only", "--static-core"]),
    "clean portable static-core --check-only --static-core",
  );

  // 3. A native Static-Core snapshot with a `CoreLint`-detectable mismatch (e.g. a `defimpl`
  // whose method arity diverges from its `deftrait` method) is caught directly by `--check-only`
  // and `--check-only --static-core`, matching `--strict-typed-ir`.
  fs::write(
    &snapshot,
    r#"{} (:package |demo)
  :entries $ {}
    :default $ {} (:description |) (:init-fn 'demo.main/main!) (:mode :native) (:reload-fn 'demo.main/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'demo.main $ %{} 'FileEntry
      :defs $ {}
        'Measure $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait Measure
            .measure $ Fn Self (-> Number)
          :examples $ []
          :schema nil
        'Box $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Box (:v Number) (:impls Measure)
          :examples $ []
          :schema nil
        'BoxMeasure $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl Box Measure
            .measure $ fn (self extra)
              fn-type $ Fn Box Number (-> Number)
              &+ (:v self) extra
          :examples $ []
          :schema nil
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let ((b (Box :v 1)))
              let ((_v (:v b)) (_impl BoxMeasure))
                , &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.main
"#,
  )
  .expect("write native core-lint mismatch snapshot");

  let native_check = run_calcit(&snapshot, &["--check-only"]);
  assert!(
    !native_check.status.success(),
    "`calcit --check-only` on Static-Core native entry must catch CoreLint error:\nstdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&native_check.stdout),
    String::from_utf8_lossy(&native_check.stderr),
  );
  let native_stderr = String::from_utf8_lossy(&native_check.stderr);
  assert!(
    native_stderr.contains("Core Lint") && native_stderr.contains("arity-mismatch"),
    "expected Core Lint arity-mismatch error in native --check-only, got:\n{native_stderr}"
  );

  let static_core_check = run_calcit(&snapshot, &["--check-only", "--static-core"]);
  assert!(
    !static_core_check.status.success(),
    "`calcit --check-only --static-core` must also reject the CoreLint error"
  );
}

#[test]
fn symmetric_never_join_accepts_complementary_multi_param_generics_and_rejects_conflicts() {
  let directory = TestDirectory::create();
  let snapshot = directory.snapshot();

  // Positive: Result<Never, String> vs Result<Number, Never> and custom 2-param Either<A, B>
  // unify symmetrically in both orders under strict check and static-core CoreLint.
  let pos_source = r#"{} (:package |demo)
  :entries $ {}
    :default $ {} (:description |) (:init-fn 'demo.main/main!) (:mode :native) (:reload-fn 'demo.main/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'demo.main $ %{} 'FileEntry
      :defs $ {}
        'Either $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum Either (:generics A B) (:left A) (:right B)
          :examples $ []
          :schema nil
        'pick-second $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn pick-second (a b) b
          :examples $ []
          :schema $ quote $ Fn T T (-> T) (:generics T)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            do
              assert= false $ = (Result :err |bad) (Result :ok 1)
              assert= false $ = (Result :ok 1) (Result :err |bad)
              assert= false $ = (Either :left 1) (Either :right |str)
              assert= false $ = (Either :right |str) (Either :left 1)
              let
                  r1 $ pick-second (Result :err |bad) (Result :ok 1)
                  r2 $ pick-second (Result :ok 1) (Result :err |bad)
                  e1 $ pick-second (Either :left 1) (Either :right |str)
                  e2 $ pick-second (Either :right |str) (Either :left 1)
                assert-type r1 $ Result Number String
                assert-type r2 $ Result Number String
                assert-type e1 $ Either Number String
                assert-type e2 $ Either Number String
                , &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.main
"#;
  fs::write(&snapshot, pos_source).expect("write symmetric never join positive snapshot");

  assert_success(
    &run_calcit(&snapshot, &["--check-only", "--static-core"]),
    "complementary multi-param generics must pass strict check and CoreLint",
  );
  let eval = eval_default_edn(pos_source);
  assert!(
    eval.is_ok(),
    "complementary multi-param generics must execute cleanly:\n{}",
    format_eval_diagnostics(&eval)
  );

  // Negative: conflicting concrete slots in Ok, Err, variadic 3rd arg, or custom Either
  // must still fail strictly with E_FN_ARG_TYPE_MISMATCH.
  for (label, body) in [
    ("conflicting-ok", "= (Result :ok 1) (Result :ok |str)"),
    ("conflicting-err", "= (Result :err 1) (Result :err |str)"),
    (
      "conflicting-variadic-third",
      "= (Result :ok 1) (Result :err |bad) (Result :ok |oops)",
    ),
    ("conflicting-custom-either", "= (Either :left 1) (Either :left |str)"),
  ] {
    let neg_source = format!(
      r#"{{}} (:package |demo)
  :entries $ {{}}
    :default $ {{}} (:description |) (:init-fn 'demo.main/main!) (:mode :native) (:reload-fn 'demo.main/main!)
      :feature-policy $ {{}}
      :modules $ []
      :type-slots $ {{}}
  :files $ {{}}
    'demo.main $ %{{}} 'FileEntry
      :defs $ {{}}
        'Either $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defenum Either (:generics A B) (:left A) (:right B)
          :examples $ []
          :schema nil
        'main! $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () ({body})
          :examples $ []
          :schema $ quote $ Fn (-> Bool)
      :ns $ %{{}} 'NsEntry (:doc |)
        :code $ quote $ ns demo.main
"#
    );
    let outcome = check_default_edn(&neg_source);
    let combined = format_check_diagnostics(&outcome);
    assert!(!outcome.is_ok(), "{label} must fail strict checking:\n{combined}");
    assert!(
      combined.contains("E_FN_ARG_TYPE_MISMATCH"),
      "{label} expected E_FN_ARG_TYPE_MISMATCH, got:\n{combined}"
    );
  }
}

#[test]
fn union_match_foldl_empty_map_assoc_does_not_leak_recursive_input_slot() {
  let pos_source = r#"{} (:package |demo)
  :entries $ {}
    :default $ {} (:description |) (:init-fn 'demo.main/main!) (:mode :native) (:reload-fn 'demo.main/main!) (:target :native)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'demo.main $ %{} 'FileEntry
      :defs $ {}
        'Node $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defunion Node String (List Node)
          :examples $ []
          :schema nil
        'parse-pairs $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn parse-pairs (entries)
            let
                parsed $ foldl entries ({})
                  fn (acc entry)
                    match entry
                      (String _) (raise |expected-pair)
                      (List pair)
                        if
                          not= (count pair) 2
                          raise |expected-pair
                          match
                            .unwrap $ get pair 0
                            (List _) (raise |expected-string-key)
                            (String key)
                              if (contains? acc key)
                                raise |duplicate-key
                                assoc acc key $ .unwrap $ get pair 1
              assert-type parsed $ Map String Node
              , parsed
          :examples $ []
          :schema $ quote $ Fn (List Node) (-> (Map String Node))
        'leaf $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn leaf (s) s
          :examples $ []
          :schema $ quote $ Fn String (-> Node)
        'branch $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn branch (xs) xs
          :examples $ []
          :schema $ quote $ Fn (List Node) (-> Node)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                entries $ []
                  branch $ [] (leaf |a) (leaf |hello)
                  branch $ [] (leaf |b) (branch $ [] (leaf |nested))
                parsed $ parse-pairs entries
                trimmed $ dissoc parsed |b
              assert= (count parsed) 2
              assert= (count trimmed) 1
              assert= (get trimmed |a) (Some (leaf |hello))
              , &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.main
"#;

  let all_defs_ok = check_all_defs_edn(pos_source);
  assert!(
    all_defs_ok.is_ok(),
    "foldl empty map + assoc inside recursive defunion match must pass --check-only --ns:\n{}",
    format_check_diagnostics(&all_defs_ok)
  );
  let default_ok = check_default_edn(pos_source);
  assert!(
    default_ok.is_ok(),
    "foldl empty map + assoc inside recursive defunion match must pass --check-only:\n{}",
    format_check_diagnostics(&default_ok)
  );
  let eval = eval_default_edn(pos_source);
  assert!(
    eval.is_ok(),
    "foldl empty map + assoc inside recursive defunion match must execute cleanly:\n{}",
    format_eval_diagnostics(&eval)
  );

  // Soundness: concrete Map String Number must still reject a Number key in assoc.
  let concrete_mismatch = r#"{} (:package |demo)
  :entries $ {}
    :default $ {} (:description |) (:init-fn 'demo.main/main!) (:mode :native) (:reload-fn 'demo.main/main!) (:target :native)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'demo.main $ %{} 'FileEntry
      :defs $ {}
        'bad-assoc $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn bad-assoc (m)
            assoc m 1 2
          :examples $ []
          :schema $ quote $ Fn (Map String Number) (-> (Map String Number))
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            bad-assoc $ {} (|a 1)
            , &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.main
"#;
  let outcome = check_all_defs_edn(concrete_mismatch);
  let combined = format_check_diagnostics(&outcome);
  assert!(
    !outcome.is_ok(),
    "assoc with Number key on Map String Number must fail:\n{combined}"
  );
  assert!(
    !combined.contains("@calcit:recursive-input/"),
    "diagnostic must never leak internal recursive-input placeholder, got:\n{combined}"
  );

  // Soundness: conflicting key types across branches of a union match inside foldl must still fail
  // without leaking internal recursive-input slot placeholders.
  let conflicting_foldl = r#"{} (:package |demo)
  :entries $ {}
    :default $ {} (:description |) (:init-fn 'demo.main/main!) (:mode :native) (:reload-fn 'demo.main/main!) (:target :native)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'demo.main $ %{} 'FileEntry
      :defs $ {}
        'Item $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defunion Item String Number
          :examples $ []
          :schema nil
        'bad-fold $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn bad-fold (items)
            foldl items ({})
              fn (acc item)
                match item
                  (String s) (assoc acc s 1)
                  (Number n) (assoc acc n 2)
          :examples $ []
          :schema $ quote $ Fn (List Item) (-> (Map String Number))
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            bad-fold $ [] |a 1
            , &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.main
"#;
  let outcome = check_all_defs_edn(conflicting_foldl);
  let combined = format_check_diagnostics(&outcome);
  assert!(
    !outcome.is_ok(),
    "conflicting key types in union match foldl assoc must fail:\n{combined}"
  );
  assert!(
    !combined.contains("@calcit:recursive-input/"),
    "conflicting foldl diagnostic must never leak internal recursive-input placeholder, got:\n{combined}"
  );
}

#[test]
fn fn_type_and_retired_hint_fn_rejection_and_format_migration() {
  let directory = TestDirectory::create();
  let snapshot = directory.snapshot();
  let source = r#"{} (:package |demo)
  :entries $ {}
    :default $ {} (:description |) (:init-fn 'demo.main/main!) (:mode :native) (:reload-fn 'demo.main/main!) (:target :native)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'demo.main $ %{} 'FileEntry
      :defs $ {}
        'async-worker $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn async-worker ()
            fn-type Async
            , 1
          :examples $ []
          :schema $ quote $ Fn (-> Number) (:async)
        'canonical-fn $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn canonical-fn (x)
            let
                inc-n $ fn (n)
                  fn-type $ Fn Number (-> Number)
                  + n 1
              inc-n x
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            canonical-fn 3
            , &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.main
"#;
  fs::write(&snapshot, source).expect("write canonical fn-type snapshot");

  let check_canonical = run_calcit(&snapshot, &["--check-only", "--all-defs"]);
  assert_success(&check_canonical, "canonical fn-type must pass strict check");
  let canonical_diag = format!(
    "{}\n{}",
    String::from_utf8_lossy(&check_canonical.stdout),
    String::from_utf8_lossy(&check_canonical.stderr)
  );
  assert!(
    !canonical_diag.contains("W_LEGACY_SYNTAX") && !canonical_diag.contains("E_REMOVED_SYNTAX"),
    "canonical fn-type must not emit legacy or removed syntax diagnostics:\n{canonical_diag}"
  );

  let legacy_source = source
    .replace("fn-type $ Fn Number (-> Number)", "hint-fn $ Fn Number (-> Number)")
    .replace("fn-type Async", "hint-fn Async")
    .replace(
      "canonical-fn 3",
      "let\n                kept-quote $ quote (hint-fn $ Fn Number (-> Number))\n              canonical-fn 3",
    );
  fs::write(&snapshot, legacy_source).expect("write legacy hint-fn snapshot");

  let check_legacy = run_calcit(&snapshot, &["--check-only", "--all-defs"]);
  assert!(
    !check_legacy.status.success(),
    "retired hint-fn must be rejected during preprocessing"
  );
  let legacy_diag = format!(
    "{}\n{}",
    String::from_utf8_lossy(&check_legacy.stdout),
    String::from_utf8_lossy(&check_legacy.stderr)
  );
  assert!(
    legacy_diag.contains("E_REMOVED_SYNTAX")
      && legacy_diag.contains("hint-fn")
      && legacy_diag.contains("0.69.0")
      && legacy_diag.contains("fn-type")
      && legacy_diag.contains("calcit edit format"),
    "retired hint-fn must emit E_REMOVED_SYNTAX guiding migration to fn-type / calcit edit format:\n{legacy_diag}"
  );

  let fmt = run_calcit(&snapshot, &["edit", "format"]);
  assert_success(&fmt, "calcit edit format should migrate hint-fn to fn-type");
  let fmt_out = format!("{}\n{}", String::from_utf8_lossy(&fmt.stdout), String::from_utf8_lossy(&fmt.stderr));
  assert!(fmt_out.contains("Rewrote 2 legacy `hint-fn` form(s) to `fn-type`"), "{fmt_out}");
  let after_fmt = fs::read_to_string(&snapshot).expect("read formatted snapshot");
  assert!(
    after_fmt.contains("kept-quote $ quote $ hint-fn"),
    "quoted form must stay untouched:\n{after_fmt}"
  );

  let recheck = run_calcit(&snapshot, &["--check-only", "--all-defs"]);
  assert_success(&recheck, "formatted fn-type passes clean check");
  let recheck_diag = format!(
    "{}\n{}",
    String::from_utf8_lossy(&recheck.stdout),
    String::from_utf8_lossy(&recheck.stderr)
  );
  assert!(
    !recheck_diag.contains("E_REMOVED_SYNTAX") && !recheck_diag.contains("W_LEGACY_SYNTAX"),
    "E_REMOVED_SYNTAX must disappear after calcit edit format:\n{recheck_diag}"
  );
}

#[test]
fn human_check_only_renders_cirru_context_snippet_while_structured_formats_stay_clean() {
  let (_directory, snapshot) = prepare_project();

  // 1. Default human `--check-only --keep-going` includes a fenced Cirru snippet with `<--`.
  let human = run_calcit(&snapshot, &["--check-only", "--keep-going"]);
  assert!(!human.status.success());
  let human_stdout = String::from_utf8_lossy(&human.stdout);
  assert!(
    human_stdout.contains("```cirru\n") && human_stdout.contains("<--"),
    "human strict check should include a Cirru context snippet with pointer:\n{human_stdout}"
  );

  // 2. Fail-fast `--check-only` includes the Cirru context snippet with `<--` on stderr.
  let fail_fast = run_calcit(&snapshot, &["--check-only"]);
  assert!(!fail_fast.status.success());
  let fail_fast_stderr = String::from_utf8_lossy(&fail_fast.stderr);
  assert!(
    fail_fast_stderr.contains("<--"),
    "fail-fast human check should include a Cirru context snippet with pointer:\n{fail_fast_stderr}"
  );

  // 3. `--format json` remains one strictly valid JSON document without human snippet blocks.
  let json = run_calcit(&snapshot, &["--check-only", "--keep-going", "--format", "json"]);
  assert!(!json.status.success());
  let json_stdout = String::from_utf8(json.stdout).expect("JSON stdout should be UTF-8");
  assert!(
    !json_stdout.contains("```cirru"),
    "JSON output must not contain Markdown snippet fences:\n{json_stdout}"
  );
  let parsed_json: serde_json::Value = serde_json::from_str(&json_stdout).expect("stdout must be a single valid JSON document");
  assert_eq!(parsed_json["command"], "check-only");

  // 4. `--format edn` remains one strictly valid Cirru EDN document without human snippet blocks.
  let edn = run_calcit(&snapshot, &["--check-only", "--keep-going", "--format", "edn"]);
  assert!(!edn.status.success());
  let edn_stdout = String::from_utf8(edn.stdout).expect("EDN stdout should be UTF-8");
  assert!(
    !edn_stdout.contains("```cirru"),
    "EDN output must not contain Markdown snippet fences:\n{edn_stdout}"
  );
  let parsed_edn = cirru_edn::parse(&edn_stdout).expect("stdout must be a single valid Cirru EDN document");
  let cirru_edn::Edn::Map(root) = parsed_edn else {
    panic!("EDN envelope should be a map");
  };
  assert_eq!(root.get(&cirru_edn::Edn::tag("command")), Some(&cirru_edn::Edn::str("check-only")));
}
