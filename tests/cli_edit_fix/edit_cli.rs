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
    let path = std::env::temp_dir().join(format!("calcit-edit-cli-{}-{nonce}-{counter}", std::process::id()));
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

fn query_definition(snapshot: &Path, target: &str) -> serde_json::Value {
  let output = run_calcit(snapshot, &["query", "def", target, "--format", "json"]);
  assert_success(&output, "query def");
  serde_json::from_slice(&output.stdout).expect("query def stdout should contain one JSON value")
}

#[test]
fn concurrent_snapshot_writes_keep_successful_edits_or_report_conflicts() {
  // This is a process/filesystem invariant, not a Calcit language semantic test.
  let directory = TestDirectory::create();
  let snapshot = directory.snapshot();
  fs::copy("calcit/test-wasm.cirru", &snapshot).expect("copy isolated concurrency fixture");
  let targets = ["test-wasm.main/main!", "test-wasm.helper/add-and-double"];
  let mut successful_writes = 0;
  for round in 0..20 {
    let start = std::sync::Barrier::new(2);
    let results = std::thread::scope(|scope| {
      let handles: Vec<_> = targets
        .iter()
        .enumerate()
        .map(|(writer, target)| {
          let snapshot = &snapshot;
          let start = &start;
          scope.spawn(move || {
            let doc = format!("writer-{writer}-round-{round}");
            start.wait();
            let output = run_calcit(snapshot, &["edit", "meta", target, "--doc", &doc]);
            (*target, doc, output)
          })
        })
        .collect();
      handles
        .into_iter()
        .map(|handle| handle.join().expect("writer thread should finish"))
        .collect::<Vec<_>>()
    });
    let content = fs::read_to_string(&snapshot).expect("snapshot remains readable after concurrent writes");
    let data = cirru_edn::parse(&content).expect("snapshot remains valid Cirru EDN");
    let parsed = calcit::snapshot::load_snapshot_data(&data, snapshot.to_str().unwrap()).expect("snapshot remains loadable");
    for (target, expected_doc, output) in results {
      if output.status.success() {
        successful_writes += 1;
        let (ns, name) = target.split_once('/').unwrap();
        assert_eq!(
          parsed.files[ns].defs[name].doc, expected_doc,
          "round {round}: successful edit of {target} must not be silently overwritten"
        );
      } else {
        let diagnostic = String::from_utf8_lossy(&output.stderr);
        assert!(
          diagnostic.contains("Snapshot revision mismatch") || diagnostic.contains("writer lock"),
          "failed writer must report a recoverable conflict, not an unrelated failure: {diagnostic}"
        );
      }
    }
  }
  assert!(successful_writes > 0, "write protection must permit progress");
}

#[test]
fn snapshot_mutation_entrypoints_respect_a_live_old_writer_lock() {
  let directory = TestDirectory::create();
  let snapshot = directory.snapshot();
  fs::copy("calcit/test-wasm.cirru", &snapshot).unwrap();
  let original = fs::read(&snapshot).unwrap();
  let guard = calcit::util::atomic_write::SnapshotWriteGuard::acquire(&snapshot).unwrap();
  // Age must not override ownership. Only this isolated fixture is modified.
  fs::write(directory.0.join(".calcit/calcit.cirru.lock"), "pid=123 acquired-at=1\n").unwrap();
  let commands: Vec<Vec<&str>> = vec![
    vec!["edit", "meta", "test-wasm.main/main!", "--doc", "blocked"],
    vec!["edit", "format"],
    vec!["edit", "schema", "test-wasm.main/main!", "--clear"],
    vec![
      "edit",
      "transaction",
      "--code",
      "[[\"edit\",\"meta\",\"test-wasm.main/main!\",\"--doc\",\"blocked\"]]",
    ],
    vec!["config", "set", "init-fn", "test-wasm.main/main!"],
    vec!["config", "set", "package", "test-wasm"],
    vec![
      "tree",
      "replace",
      "test-wasm.main/main!",
      "--path",
      "3",
      "--input-format",
      "cirru",
      "--code",
      "quote 42",
    ],
    vec!["cursor", "apply", "delete"],
    vec!["fix", "--apply", "--rule", "unnecessary-do-v1"],
  ];
  std::thread::scope(|scope| {
    let handles: Vec<_> = commands
      .iter()
      .map(|args| {
        let snapshot = &snapshot;
        scope.spawn(move || (args, run_calcit(snapshot, args)))
      })
      .collect();
    for handle in handles {
      let (args, output) = handle.join().unwrap();
      assert!(!output.status.success(), "active writer should block {args:?}");
      assert!(
        String::from_utf8_lossy(&output.stderr).contains("writer lock"),
        "{args:?}: {output:?}"
      );
    }
  });
  assert_eq!(fs::read(&snapshot).unwrap(), original);
  drop(guard);
  assert_success(
    &run_calcit(&snapshot, &["edit", "meta", "test-wasm.main/main!", "--doc", "after release"]),
    "write after release",
  );
}

#[test]
fn interrupted_cli_writer_releases_ownership_and_reports_recovery() {
  let directory = TestDirectory::create();
  let snapshot = directory.snapshot();
  fs::copy("calcit/test-wasm.cirru", &snapshot).unwrap();
  let original = fs::read(&snapshot).unwrap();
  let mut child = Command::new(env!("CARGO_BIN_EXE_calcit"))
    .arg(&snapshot)
    .args(["edit", "def", "test-wasm.main/main!", "--overwrite", "--input-format", "cirru"])
    .stdin(std::process::Stdio::piped())
    .stdout(std::process::Stdio::null())
    .stderr(std::process::Stdio::null())
    .spawn()
    .unwrap();
  let lock = directory.0.join(".calcit/calcit.cirru.lock");
  let started = std::time::Instant::now();
  while !fs::read_to_string(&lock).is_ok_and(|content| content.contains(&format!("pid={}", child.id()))) {
    if started.elapsed() > std::time::Duration::from_secs(5) {
      let _ = child.kill();
      let _ = child.wait();
      panic!("child did not acquire the writer lock");
    }
    std::thread::sleep(std::time::Duration::from_millis(10));
  }
  child.kill().unwrap();
  child.wait().unwrap();
  assert_eq!(fs::read(&snapshot).unwrap(), original);
  let retry = run_calcit(&snapshot, &["edit", "meta", "test-wasm.main/main!", "--doc", "recovered"]);
  assert_success(&retry, "write after interrupted process");
  assert!(String::from_utf8_lossy(&retry.stderr).contains("Recovered writer lock"));
  assert_eq!(query_definition(&snapshot, "test-wasm.main/main!")["data"]["doc"], "recovered");
}

/// `query def` and `query schema`, human and JSON, agree on whether a schema was written.
fn assert_query_schema_views(snapshot: &Path, target: &str, expected: Option<&str>) {
  let text = |args: &[&str]| {
    let output = run_calcit(snapshot, args);
    assert_success(&output, &args.join(" "));
    String::from_utf8_lossy(&output.stdout).into_owned()
  };
  let json = |args: &[&str]| serde_json::from_str::<serde_json::Value>(&text(args)).expect("query output should be JSON");

  let def = text(&["query", "def", target]);
  let schema = text(&["query", "schema", target]);
  let def_json = json(&["query", "def", target, "--format", "json"]);
  let schema_json = json(&["query", "schema", target, "--format", "json"]);
  match expected {
    Some(written) => {
      for output in [&def, &schema] {
        assert!(!output.contains("_No explicit schema._"), "{output}");
        assert!(output.contains(written), "{output}");
      }
      assert_eq!(def_json["data"]["schema"], written);
      assert_eq!(schema_json["data"]["canonical_schema"], written);
    }
    None => {
      for output in [&def, &schema] {
        assert!(output.contains("_No explicit schema._"), "{output}");
      }
      assert_eq!(def_json.pointer("/data/schema"), Some(&serde_json::Value::Null), "{def_json}");
      assert_eq!(
        schema_json.pointer("/data/canonical_schema"),
        Some(&serde_json::Value::Null),
        "{schema_json}"
      );
    }
  }
}

#[test]
fn schema_clear_and_structural_edits_preserve_missing_intent() {
  let directory = TestDirectory::create();
  let snapshot = prepare_minimal_snapshot(&directory);
  let target = "app.main/helper";
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "def",
        target,
        "--input-format",
        "cirru",
        "--code",
        "quote $ defn helper (x) x",
      ],
    ),
    "create unannotated helper",
  );
  let read_entry = || {
    let source = fs::read_to_string(&snapshot).unwrap();
    let data = cirru_edn::parse(&source).unwrap();
    let parsed = calcit::snapshot::load_snapshot_data(&data, snapshot.to_str().unwrap()).unwrap();
    parsed.files["app.main"].defs["helper"].clone()
  };
  let missing = read_entry();
  assert!(calcit::snapshot::schema_annotation_is_missing(&missing.schema));

  assert_success(
    &run_calcit(
      &snapshot,
      &["edit", "schema", target, "--input-format", "cirru", "--code", "quote Dynamic"],
    ),
    "explicit Dynamic remains a declaration",
  );
  assert_success(&run_calcit(&snapshot, &["edit", "format"]), "format explicit schema");
  let explicit = read_entry();
  assert!(!calcit::snapshot::schema_annotation_is_missing(&explicit.schema));
  // #2486: query views show a written Dynamic instead of "no schema".
  assert_query_schema_views(&snapshot, target, Some("Dynamic"));
  assert_ne!(
    calcit::snapshot::definition_revision(&missing).unwrap(),
    calcit::snapshot::definition_revision(&explicit).unwrap()
  );

  assert_success(&run_calcit(&snapshot, &["edit", "schema", target, "--clear"]), "remove schema");
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "def",
        "app.main/unrelated",
        "--input-format",
        "cirru",
        "--code",
        "quote $ defn unrelated () 2",
      ],
    ),
    "edit unrelated definition",
  );
  assert_success(&run_calcit(&snapshot, &["edit", "format"]), "format missing schema");
  let cleared = read_entry();
  assert!(calcit::snapshot::schema_annotation_is_missing(&cleared.schema));
  assert_query_schema_views(&snapshot, target, None);
  assert_eq!(
    calcit::snapshot::definition_revision(&missing).unwrap(),
    calcit::snapshot::definition_revision(&cleared).unwrap()
  );
  let failure = run_calcit(&snapshot, &["--init-fn", target, "--check-only"]);
  assert!(!failure.status.success(), "clearing must not bypass strict validation");
  assert!(String::from_utf8_lossy(&failure.stderr).contains("has no declared function schema"));
}

#[test]
fn schema_edit_rejects_the_core_only_intrinsic_reason() {
  let directory = TestDirectory::create();
  let snapshot = prepare_minimal_snapshot(&directory);
  let target = "app.main/helper";
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "def",
        target,
        "--input-format",
        "cirru",
        "--code",
        "quote $ defn helper (x) x",
      ],
    ),
    "create helper",
  );
  let before = fs::read(&snapshot).unwrap();
  let rejected = run_calcit(
    &snapshot,
    &[
      "edit",
      "schema",
      target,
      "--input-format",
      "cirru",
      "--code",
      "quote $ Fn Dynamic (-> Dynamic) (:open :intrinsic)",
    ],
  );
  assert!(!rejected.status.success(), "project schemas cannot use :intrinsic");
  let stderr = String::from_utf8_lossy(&rejected.stderr);
  assert!(stderr.contains("E_BROAD_TYPE") && stderr.contains("reserved"), "{stderr}");
  assert_eq!(fs::read(&snapshot).unwrap(), before, "a rejected schema is not written");
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "schema",
        target,
        "--input-format",
        "cirru",
        "--code",
        "quote $ Fn Dynamic (-> Dynamic) (:open :reflect)",
      ],
    ),
    "other reasons stay writable",
  );
}

#[test]
fn value_schema_accepts_a_bare_local_type_name_and_rejects_an_unknown_one() {
  let directory = TestDirectory::create();
  let snapshot = prepare_minimal_snapshot(&directory);
  let edit = |args: &[&str]| run_calcit(&snapshot, args);
  assert_success(
    &edit(&[
      "edit",
      "def",
      "app.main/Point",
      "--input-format",
      "cirru",
      "--code",
      "quote $ defstruct Point (:x Number)",
    ]),
    "create Point",
  );
  assert_success(
    &edit(&[
      "edit",
      "def",
      "app.main/origin",
      "--input-format",
      "cirru",
      "--code",
      "quote $ def origin $ Point :x 0",
    ]),
    "create origin",
  );
  // #2677: the short name resolves in the definition's namespace.
  assert_success(
    &edit(&[
      "edit",
      "schema",
      "app.main/origin",
      "--input-format",
      "cirru",
      "--code",
      "quote Point",
    ]),
    "bare local type name",
  );
  let stored = fs::read_to_string(&snapshot).unwrap();
  assert!(stored.contains(":schema $ quote Point"), "the short spelling is stored as written");

  let before = fs::read(&snapshot).unwrap();
  let rejected = edit(&[
    "edit",
    "schema",
    "app.main/origin",
    "--input-format",
    "cirru",
    "--code",
    "quote Pointt",
  ]);
  assert!(!rejected.status.success(), "a name that does not resolve is rejected");
  let stderr = String::from_utf8_lossy(&rejected.stderr);
  assert!(
    stderr.contains("`Pointt` is not defined in `app.main`") && stderr.contains(":refer"),
    "{stderr}"
  );
  assert_eq!(fs::read(&snapshot).unwrap(), before, "a rejected schema is not written");

  // `edit format` shortens qualified schema names that resolve the same way.
  assert_success(
    &edit(&[
      "edit",
      "def",
      "app.main/keep",
      "--input-format",
      "cirru",
      "--code",
      "quote $ defn keep (p) p",
    ]),
    "create keep",
  );
  assert_success(
    &edit(&[
      "edit",
      "schema",
      "app.main/keep",
      "--input-format",
      "cirru",
      "--code",
      "quote $ Fn app.main/Point (-> (calcit.core/Option Number))",
    ]),
    "qualified schema",
  );
  let formatted = edit(&["edit", "format"]);
  assert_success(&formatted, "format shortens");
  assert!(String::from_utf8_lossy(&formatted.stdout).contains("Shortened 2"), "{formatted:?}");
  let stored = fs::read_to_string(&snapshot).unwrap();
  assert!(stored.contains("Fn Point") && stored.contains("Option Number"), "{stored}");
  assert!(
    !stored.contains("app.main/Point") && !stored.contains("calcit.core/Option"),
    "{stored}"
  );
  let again = edit(&["edit", "format"]);
  assert_success(&again, "second format");
  assert!(
    !String::from_utf8_lossy(&again.stdout).contains("Shortened"),
    "a second format is a no-op"
  );
}

#[test]
fn formatted_schema_alias_preserves_cross_namespace_callback_type() {
  let directory = TestDirectory::create();
  let snapshot = directory.snapshot();
  fs::write(
    &snapshot,
    r#"{}
  :package |app
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/main!) (:target :native)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'app.lib $ %{} 'FileEntry
      :defs $ {}
        'Handler $ %{} 'CodeEntry (:doc |)
          :code $ quote $ def Handler
            fn (_packet) &unit
          :examples $ []
          :schema $ quote $ Fn app.lib/Packet (-> Unit)
        'Node $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Node
            :handlers $ Map Tag app.lib/Handler
          :examples $ []
          :schema $ quote StructDef
        'Packet $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Packet (:value Number)
          :examples $ []
          :schema $ quote StructDef
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.lib
    'app.main $ %{} 'FileEntry
      :defs $ {} $ 'main!
        %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                node $ lib/Node :handlers $ {} (:go lib/Handler)
                handler $ .unwrap $ get (:handlers node) :go
              handler $ lib/Packet :value 1
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.main
          :require $ app.lib :as lib
"#,
  )
  .expect("write the callback fixture");

  assert_success(&run_calcit(&snapshot, &["--check-only"]), "qualified callback schema");
  assert_success(&run_calcit(&snapshot, &["edit", "format"]), "format callback schema");
  let formatted = fs::read_to_string(&snapshot).expect("read formatted fixture");
  assert!(formatted.contains("Fn Packet (-> Unit)"), "{formatted}");
  assert_success(&run_calcit(&snapshot, &["--check-only"]), "short callback schema");
}

#[test]
fn formatted_macro_contracts_resolve_aliases_from_the_declaring_namespace() {
  let directory = TestDirectory::create();
  let snapshot = directory.snapshot();
  fs::write(
    &snapshot,
    r#"{}
  :package |app
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/main!) (:target :native)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'app.macros $ %{} 'FileEntry
      :defs $ {}
        'make-story $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defmacro make-story ()
            quasiquote $ app.model/Story :title |demo
          :examples $ []
          :schema $ quote $ Macro
            -> $ Expr app.model/Story
        'retitle $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defmacro retitle (story)
            quasiquote $ assoc ~story :title |again
          :examples $ []
          :schema $ quote $ Macro (Expr app.model/Story)
            -> $ Expr app.model/Story
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.macros
          :require $ app.model :as model
    'app.main $ %{} 'FileEntry
      :defs $ {} $ 'main!
        %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            &let
              story $ retitle $ make-story
              , &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.main
          :require $ app.macros :refer $ make-story retitle
    'app.model $ %{} 'FileEntry
      :defs $ {} $ 'Story
        %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Story (:title String)
          :examples $ []
          :schema $ quote StructDef
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.model
"#,
  )
  .expect("write the macro contract fixture");

  assert_success(&run_calcit(&snapshot, &["--check-only"]), "qualified macro contracts");
  assert_success(&run_calcit(&snapshot, &["edit", "format"]), "format macro contracts");
  let formatted = fs::read_to_string(&snapshot).expect("read formatted fixture");
  assert!(formatted.contains("Expr model/Story"), "{formatted}");
  assert_success(&run_calcit(&snapshot, &["--check-only"]), "aliased macro contracts");
}

#[test]
fn schema_feature_edit_preserves_contract_and_works_in_guarded_transaction() {
  let directory = TestDirectory::create();
  let snapshot = prepare_minimal_snapshot(&directory);
  let target = "app.main/main!";
  let before = query_definition(&snapshot, target);
  let original = fs::read(&snapshot).expect("snapshot should read");
  let operation = "[] $ [] |edit |schema |app.main/main! |--add-feature |js-ffi";

  let stale = run_calcit(
    &snapshot,
    &[
      "edit",
      "transaction",
      "--code",
      operation,
      "--expect-revision",
      "md5:stale",
      "--format",
      "json",
    ],
  );
  assert!(!stale.status.success());
  assert!(String::from_utf8_lossy(&stale.stderr).contains("Snapshot revision mismatch"));
  assert_eq!(fs::read(&snapshot).expect("snapshot should remain"), original);

  let preview = run_calcit(
    &snapshot,
    &["edit", "transaction", "--code", operation, "--dry-run", "--format", "json"],
  );
  assert_success(&preview, "preview schema feature change");
  for output in [&stale, &preview] {
    let stderr = String::from_utf8_lossy(&output.stderr);
    let echo = stderr.lines().find(|line| line.contains("Command:")).expect("command summary");
    assert!(echo.contains(&format!("--code=<{} bytes>", operation.len())), "{echo}");
    assert!(!echo.contains(operation), "{echo}");
  }
  let preview_value: serde_json::Value = serde_json::from_slice(&preview.stdout).expect("preview JSON should parse");
  assert_eq!(preview_value["changed"], true);
  assert_eq!(fs::read(&snapshot).expect("preview must not write"), original);

  let original_revision = preview_value["original_revision"].as_str().expect("transaction revision");
  let apply = run_calcit(
    &snapshot,
    &[
      "edit",
      "transaction",
      "--code",
      operation,
      "--expect-revision",
      original_revision,
      "--format",
      "json",
    ],
  );
  assert_success(&apply, "apply schema feature change");
  let after = query_definition(&snapshot, target);
  assert_eq!(after["data"]["code"], before["data"]["code"]);
  assert_eq!(after["data"]["doc"], before["data"]["doc"]);
  assert_eq!(after["data"]["ffi"], before["data"]["ffi"]);
  let schema = after["data"]["schema"].to_string();
  assert!(schema.contains(":return") && schema.contains("'Number"), "schema: {schema}");
  assert!(schema.contains(":features"), "schema: {schema}");
  assert!(schema.contains(":js-ffi"), "schema: {schema}");

  let first_apply = fs::read(&snapshot).expect("updated snapshot should read");
  let repeat = run_calcit(&snapshot, &["edit", "schema", target, "--add-feature", "js-ffi"]);
  assert_success(&repeat, "repeat feature add should be idempotent");
  assert_eq!(fs::read(&snapshot).expect("idempotent snapshot should read"), first_apply);

  let unsupported = run_calcit(&snapshot, &["edit", "schema", target, "--add-feature", "unknown"]);
  assert!(!unsupported.status.success());
  assert!(String::from_utf8_lossy(&unsupported.stderr).contains("Unsupported schema feature"));
  assert_eq!(fs::read(&snapshot).expect("rejected snapshot should remain"), first_apply);
}

#[test]
fn ffi_metadata_edit_commits_with_schema_and_rolls_back_on_failure() {
  let directory = TestDirectory::create();
  let snapshot = prepare_minimal_snapshot(&directory);
  let target = "app.main/main!";
  let original = fs::read(&snapshot).expect("snapshot should read");
  let operations = serde_json::json!([
    ["edit", "schema", target, "--add-feature", "js-ffi"],
    ["edit", "ffi", target, "--code", "{} (:backend :js) (:target :browser)"]
  ])
  .to_string();

  let preview = run_calcit(
    &snapshot,
    &["edit", "transaction", "--code", &operations, "--dry-run", "--format", "json"],
  );
  assert_success(&preview, "preview schema and FFI metadata together");
  let preview_value: serde_json::Value = serde_json::from_slice(&preview.stdout).expect("preview JSON should parse");
  assert_eq!(preview_value["changed"], true);
  assert_eq!(fs::read(&snapshot).expect("preview should not write"), original);

  let stale = run_calcit(
    &snapshot,
    &["edit", "transaction", "--code", &operations, "--expect-revision", "md5:stale"],
  );
  assert!(!stale.status.success());
  assert!(String::from_utf8_lossy(&stale.stderr).contains("Snapshot revision mismatch"));
  assert_eq!(fs::read(&snapshot).expect("stale transaction should not write"), original);

  let rollback_operations = serde_json::json!([
    ["edit", "ffi", target, "--code", "{} (:backend :js)"],
    ["edit", "schema", target, "--code", "not-a-schema"]
  ])
  .to_string();
  let rollback = run_calcit(&snapshot, &["edit", "transaction", "--code", &rollback_operations]);
  assert!(!rollback.status.success());
  assert!(String::from_utf8_lossy(&rollback.stderr).contains("Transaction operation 2 failed"));
  assert_eq!(fs::read(&snapshot).expect("failed transaction should not write"), original);

  let invalid_metadata = serde_json::json!([["edit", "ffi", target, "--code", "[]"]]).to_string();
  let invalid = run_calcit(&snapshot, &["edit", "transaction", "--code", &invalid_metadata]);
  assert!(!invalid.status.success());
  assert!(String::from_utf8_lossy(&invalid.stderr).contains("FFI metadata must be an EDN map"));
  assert_eq!(fs::read(&snapshot).expect("invalid FFI should not write"), original);

  let revision = preview_value["original_revision"].as_str().expect("preview revision");
  let apply = run_calcit(
    &snapshot,
    &["edit", "transaction", "--code", &operations, "--expect-revision", revision],
  );
  assert_success(&apply, "apply schema and FFI metadata together");
  let after = query_definition(&snapshot, target);
  assert!(after["data"]["schema"].to_string().contains(":js-ffi"));
  assert!(after["data"]["ffi"].to_string().contains(":backend"));
}

/// JS FFI metadata and filesystem rollback are editor boundaries, not runtime semantics.
#[test]
fn js_ffi_edits_validate_contracts_before_writing() {
  let directory = TestDirectory::create();
  let snapshot = prepare_minimal_snapshot(&directory);
  let target = "app.main/main!";
  assert_success(
    &run_calcit(&snapshot, &["edit", "schema", target, "--add-feature", "js-ffi"]),
    "prepare the existing explicit JS FFI feature",
  );
  assert_success(
    &run_calcit(&snapshot, &["cursor", "set", target, "--path", "@0"]),
    "exercise post-edit cursor maintenance as well as Snapshot writing",
  );
  let original = fs::read(&snapshot).unwrap();
  let valid_inline = r#"{} (:target :node) (:js $ {} $ :inline "|()=>42")"#;
  let operations = |ffi: &str| {
    serde_json::json!([
      ["edit", "meta", "app.main/reload!", "--doc", "staged documentation must roll back"],
      ["edit", "ffi", target, "--code", ffi]
    ])
    .to_string()
  };
  let valid_operations = operations(valid_inline);
  let revision = transaction_scope(&snapshot, &valid_operations);
  for (ffi, expected) in [
    (
      "{} (:target :node) (:js $ {} $ :modules $ {} (:dayjs |dayjs))",
      "requires exactly one of nonempty",
    ),
    (
      r#"{} $ :js $ {} $ :inline "|()=>42""#,
      "requires an explicit browser or node target",
    ),
    (
      "{} (:target :node) (:js $ {} $ :file |../escape.mjs)",
      "must be a module-root-relative",
    ),
    (
      r#"{} (:target :browser) (:js $ {} (:inline "|()=>42") (:modules $ {} (:fs |node:fs)))"#,
      "node: imports require the node target",
    ),
  ] {
    let transaction = operations(ffi);
    for args in [
      vec!["edit", "ffi", target, "--code", ffi],
      vec!["edit", "transaction", "--code", &transaction, "--dry-run", "--format", "json"],
      vec!["edit", "transaction", "--code", &transaction, "--expect-revision", &revision],
    ] {
      let output = run_calcit(&snapshot, &args);
      let diagnostic = String::from_utf8_lossy(&output.stderr);
      assert!(!output.status.success(), "invalid JS FFI must fail: {args:?}");
      assert!(diagnostic.contains(expected), "expected {expected:?}: {diagnostic}");
      assert_eq!(fs::read(&snapshot).unwrap(), original, "failed {args:?} changed Snapshot bytes");
    }
  }

  assert_success(
    &run_calcit(
      &snapshot,
      &["edit", "transaction", "--code", &valid_operations, "--expect-revision", &revision],
    ),
    "a complete JS FFI contract still commits with its original scoped revision",
  );
  let valid_snapshot = fs::read(&snapshot).unwrap();
  let queried = query_definition(&snapshot, target);
  assert_eq!(
    query_definition(&snapshot, "app.main/reload!")["data"]["doc"],
    "staged documentation must roll back"
  );
  assert_eq!(queried["data"]["js_ffi"]["source_kind"], "inline");
  assert!(queried["data"]["js_ffi"]["metadata_error"].is_null());
  for schema in ["quote $ Fn (-> Number)", "quote $ Fn (-> Dynamic) (:features :js-ffi)"] {
    let output = run_calcit(&snapshot, &["edit", "schema", target, "--code", schema]);
    assert!(!output.status.success(), "an incompatible schema must not invalidate JS FFI");
    assert_eq!(
      fs::read(&snapshot).unwrap(),
      valid_snapshot,
      "failed schema edit changed Snapshot bytes"
    );
  }
  let clear_schema = run_calcit(&snapshot, &["edit", "schema", target, "--clear"]);
  assert!(!clear_schema.status.success(), "JS FFI requires its explicit Fn schema");
  assert_eq!(fs::read(&snapshot).unwrap(), valid_snapshot);
  let invalid_declaration = run_calcit(
    &snapshot,
    &[
      "edit",
      "def",
      target,
      "--overwrite",
      "--input-format",
      "cirru",
      "--code",
      "quote $ def main! 42",
    ],
  );
  assert!(
    !invalid_declaration.status.success(),
    "JS FFI retains the existing defn requirement"
  );
  assert!(String::from_utf8_lossy(&invalid_declaration.stderr).contains("requires a `defn` declaration"));
  assert_eq!(fs::read(&snapshot).unwrap(), valid_snapshot);
  assert_success(
    &run_calcit(&snapshot, &["cursor", "show", "--format", "json"]),
    "failed edits preserve a valid cursor",
  );

  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "ffi",
        target,
        "--code",
        "{} (:target :browser) (:js $ {} $ :file |js/handler.mjs)",
      ],
    ),
    "valid file metadata does not require reading or executing the external asset",
  );
  assert_eq!(query_definition(&snapshot, target)["data"]["js_ffi"]["source_kind"], "file");
  assert_success(
    &run_calcit(&snapshot, &["edit", "ffi", target, "--clear"]),
    "clear a valid JS FFI contract",
  );
  assert_success(
    &run_calcit(&snapshot, &["edit", "schema", target, "--clear"]),
    "clearing metadata permits the existing schema-clear workflow",
  );
}

fn prepare_minimal_snapshot(directory: &TestDirectory) -> PathBuf {
  let snapshot = directory.snapshot();
  // The fixture already declares structured `main!` / `reload!` contracts and passes strict checks.
  fs::copy("calcit/add.cirru", &snapshot).expect("minimal snapshot fixture should copy");
  assert_success(
    &run_calcit(&snapshot, &["--check-only", "--all-defs"]),
    "minimal snapshot fixture passes strict checks",
  );
  snapshot
}

#[test]
fn format_and_weak_types_distinguish_member_names_from_legacy_type_aliases() {
  // This verifies CLI diagnostics and no-write/idempotence, not a runtime trait operation.
  let directory = TestDirectory::create();
  let snapshot = prepare_minimal_snapshot(&directory);
  let target = "app.main/MobileInfo";
  let write_trait = |code| {
    assert_success(
      &run_calcit(
        &snapshot,
        &["edit", "def", target, "--overwrite", "--input-format", "cirru", "--code", code],
      ),
      "write trait through the public editor",
    );
  };
  write_trait("quote $ deftrait MobileInfo (:any $ Fn (-> Bool))");
  assert_success(&run_calcit(&snapshot, &["--check-only", "--all-defs"]), "strict trait fixture");
  assert_success(&run_calcit(&snapshot, &["edit", "format"]), "canonicalize trait fixture");
  let original = fs::read(&snapshot).unwrap();
  let weak_args = ["analyze", "weak-types", "--only", "schema-dynamic,code-dynamic", "--format", "json"];
  let clean = run_calcit(&snapshot, &weak_args);
  assert_success(&clean, "read shared weak-type report");
  let report: serde_json::Value = serde_json::from_slice(&clean.stdout).unwrap();
  assert_eq!(report["data"]["definitions"], serde_json::json!([]), "{report}");
  let formatted = run_calcit(&snapshot, &["edit", "format"]);
  assert_success(&formatted, "format legal trait member");
  let messages = format!(
    "{}{}",
    String::from_utf8_lossy(&formatted.stdout),
    String::from_utf8_lossy(&formatted.stderr)
  );
  for code in ["W_LEGACY_ANY", "W_DYNAMIC_TYPE_DEBT"] {
    assert!(!messages.contains(code), "legal member name must not trigger {code}: {messages}");
  }
  assert_eq!(
    fs::read(&snapshot).unwrap(),
    original,
    "analysis/format must preserve canonical source"
  );

  // The editor rejects the retired `:any` tag, so plant it in the file the way
  // an older Snapshot carries it; strict load and `edit format` both reject it.
  let source = fs::read_to_string(&snapshot).unwrap();
  assert!(source.contains(":any $ Fn $ -> Bool"), "{source}");
  fs::write(&snapshot, source.replacen(":any $ Fn $ -> Bool", ":any :any", 1)).unwrap();
  let rejected = run_calcit(&snapshot, &weak_args);
  assert!(!rejected.status.success(), "strict load must reject the retired tag");
  assert!(String::from_utf8_lossy(&rejected.stderr).contains("E_LEGACY_SYNTAX"));
  let format_rejected = run_calcit(&snapshot, &["edit", "format"]);
  assert!(
    !format_rejected.status.success(),
    "edit format must also reject the retired :any type alias"
  );
  assert!(String::from_utf8_lossy(&format_rejected.stderr).contains("E_LEGACY_SYNTAX"));
}

#[test]
fn schema_metadata_validation_does_not_inspect_business_source_fields() {
  // Rust owns the guarded write/round-trip checks; the attached Calcit test
  // exercises ordinary Map construction and declared Struct field access.
  let directory = TestDirectory::create();
  let snapshot = prepare_minimal_snapshot(&directory);
  let target = "app.main/schema-probe";
  let schema = "quote $ Fn String (-> $ Map Tag String)";
  let semantic_check = "quote $ let\n    entry $ Entry :schema |Ada\n  assert= |Ada $ :schema entry\n  assert= (Some |Ada) $ get (schema-probe |Ada) :schema";
  let operations = serde_json::json!([
    [
      "edit",
      "def",
      "app.main/Entry",
      "--input-format",
      "cirru",
      "--code",
      "quote $ defstruct Entry (:schema String)"
    ],
    [
      "edit",
      "def",
      target,
      "--input-format",
      "cirru",
      "--code",
      "quote $ defn schema-probe (text) $ {} $ :schema $ str text"
    ],
    ["edit", "schema", target, "--input-format", "cirru", "--code", schema],
    [
      "edit",
      "add-test",
      target,
      "business-schema-field",
      "--input-format",
      "cirru",
      "--code",
      semantic_check
    ],
    [
      "edit",
      "meta",
      target,
      "--add-example",
      "--input-format",
      "cirru",
      "--code",
      semantic_check
    ]
  ])
  .to_string();
  let before = fs::read(&snapshot).unwrap();
  let revision = transaction_scope(&snapshot, &operations);
  assert_eq!(fs::read(&snapshot).unwrap(), before, "preview must not write");
  assert_success(
    &run_calcit(
      &snapshot,
      &["edit", "transaction", "--code", &operations, "--expect-revision", &revision],
    ),
    "commit source containing business schema fields",
  );
  let definition = query_definition(&snapshot, target)["data"].clone();
  assert_success(&run_calcit(&snapshot, &["edit", "format"]), "format business schema fields");
  assert_eq!(
    query_definition(&snapshot, target)["data"],
    definition,
    "format must preserve all metadata and source"
  );
  assert_success(&run_calcit(&snapshot, &["--check-only", "--all-defs"]), "strict public definitions");
  assert_success(
    &run_calcit(&snapshot, &["test", target, "--require-match"]),
    "attached Calcit field assertions",
  );
  assert_success(
    &run_calcit(
      &snapshot,
      &["analyze", "check-examples", "--ns", "app.main", "--def", "schema-probe"],
    ),
    "business schema fields in examples",
  );

  let before_invalid = fs::read(&snapshot).unwrap();
  let invalid_schema = "quote $ Fn String (-> $ str text)";
  let direct = run_calcit(
    &snapshot,
    &["edit", "schema", target, "--input-format", "cirru", "--code", invalid_schema],
  );
  assert!(!direct.status.success(), "actual invalid schema metadata must still fail");
  assert_eq!(fs::read(&snapshot).unwrap(), before_invalid);
  let invalid_operations = serde_json::json!([
    ["edit", "meta", target, "--doc", "must roll back"],
    ["edit", "schema", target, "--input-format", "cirru", "--code", invalid_schema]
  ])
  .to_string();
  for preview in [true, false] {
    let mut args = vec!["edit", "transaction", "--code", &invalid_operations];
    if preview {
      args.push("--dry-run");
    }
    let rejected = run_calcit(&snapshot, &args);
    assert!(!rejected.status.success(), "invalid metadata must reject the entire transaction");
    assert_eq!(
      fs::read(&snapshot).unwrap(),
      before_invalid,
      "invalid metadata must not leave a staged doc write"
    );
  }
}

#[test]
fn edit_def_creates_exact_names_beside_shell_sensitive_variants() {
  let directory = TestDirectory::create();
  let snapshot = prepare_minimal_snapshot(&directory);
  for (name, suffix, overwrite) in [("example", "!", false), ("ready", "?", false), ("convert", "->", true)] {
    let variant = format!("app.main/{name}{suffix}");
    let variant_code = format!("quote $ defn {name}{suffix} () 1");
    assert_success(
      &run_calcit(
        &snapshot,
        &["edit", "def", &variant, "--input-format", "cirru", "--code", &variant_code],
      ),
      "create shell-sensitive variant",
    );
    let variant_before = query_definition(&snapshot, &variant)["data"].clone();
    let target = format!("app.main/{name}");
    let alias_code = format!("quote $ def {name} {variant}");
    let mut args = vec!["edit", "def", &target, "--input-format", "cirru", "--code", &alias_code];
    if overwrite {
      args.push("--overwrite");
    }
    assert_success(&run_calcit(&snapshot, &args), "create exact intentional name");
    let alias = query_definition(&snapshot, &target)["data"].clone();
    assert_ne!(alias["code"], variant_before["code"]);
    assert_eq!(query_definition(&snapshot, &variant)["data"], variant_before);

    let before_refusal = fs::read(&snapshot).unwrap();
    let replacement = format!("quote $ defn {name} () 2");
    let refused = run_calcit(
      &snapshot,
      &["edit", "def", &target, "--input-format", "cirru", "--code", &replacement],
    );
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("already exists"));
    assert_eq!(fs::read(&snapshot).unwrap(), before_refusal);
    assert_success(
      &run_calcit(
        &snapshot,
        &[
          "edit",
          "def",
          &target,
          "--overwrite",
          "--input-format",
          "cirru",
          "--code",
          &replacement,
        ],
      ),
      "overwrite only the exact name",
    );
    assert_eq!(query_definition(&snapshot, &variant)["data"], variant_before);
    assert_ne!(query_definition(&snapshot, &target)["data"]["code"], alias["code"]);
  }
}

#[test]
fn intentional_creation_keeps_missing_lookup_hints_and_write_guards() {
  let directory = TestDirectory::create();
  let snapshot = prepare_minimal_snapshot(&directory);
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "def",
        "app.main/example!",
        "--input-format",
        "cirru",
        "--code",
        "quote $ defn example! () 1",
      ],
    ),
    "create effect-style name",
  );
  let original = fs::read(&snapshot).unwrap();
  let query = run_calcit(&snapshot, &["query", "def", "app.main/example", "--format", "json"]);
  assert_success(&query, "read-only lookup keeps its correction");
  let queried: serde_json::Value = serde_json::from_slice(&query.stdout).expect("single JSON document");
  assert_eq!(queried["data"], query_definition(&snapshot, "app.main/example!")["data"]);
  assert!(String::from_utf8_lossy(&query.stderr).contains("Auto-correcting"));
  assert_eq!(fs::read(&snapshot).unwrap(), original);

  let update = run_calcit(
    &snapshot,
    &["edit", "meta", "app.main/example", "--doc", "|must not change example!"],
  );
  assert!(!update.status.success());
  assert!(String::from_utf8_lossy(&update.stderr).contains("likely intended definition"));
  assert_eq!(fs::read(&snapshot).unwrap(), original);
  let mismatch = run_calcit(
    &snapshot,
    &[
      "edit",
      "def",
      "app.main/example",
      "--overwrite",
      "--input-format",
      "cirru",
      "--code",
      "quote $ defn example! () 2",
    ],
  );
  assert!(!mismatch.status.success());
  assert!(String::from_utf8_lossy(&mismatch.stderr).contains("Definition name mismatch"));
  assert_eq!(fs::read(&snapshot).unwrap(), original);
}

#[test]
fn guarded_transaction_renames_then_recreates_the_old_name() {
  let directory = TestDirectory::create();
  let snapshot = prepare_minimal_snapshot(&directory);
  assert_success(
    &run_calcit(&snapshot, &["config", "set", "target", "native"]),
    "set migration target",
  );
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "def",
        "app.main/example",
        "--input-format",
        "cirru",
        "--code",
        "quote $ defn example () 1",
      ],
    ),
    "create original definition",
  );
  let schema = "quote $ Fn (-> Number)";
  assert_success(
    &run_calcit(
      &snapshot,
      &["edit", "schema", "app.main/example", "--input-format", "cirru", "--code", schema],
    ),
    "declare original contract",
  );
  let original_schema = query_definition(&snapshot, "app.main/example")["data"]["schema"].clone();
  let operations = serde_json::json!([
    ["edit", "rename", "app.main/example", "example!"],
    [
      "edit",
      "def",
      "app.main/example",
      "--input-format",
      "cirru",
      "--code",
      "quote $ def example app.main/example!"
    ],
    ["edit", "schema", "app.main/example", "--input-format", "cirru", "--code", schema]
  ]);
  let encoded = operations.to_string();
  let original = fs::read(&snapshot).unwrap();
  let revision = transaction_scope(&snapshot, &encoded);
  assert_eq!(fs::read(&snapshot).unwrap(), original);

  let mut invalid = operations;
  invalid.as_array_mut().unwrap().push(serde_json::json!([
    "edit",
    "def",
    "app.main/broken",
    "--input-format",
    "cirru",
    "--code",
    "quote $ defn mismatched () 2"
  ]));
  let failed = run_calcit(&snapshot, &["edit", "transaction", "--code", &invalid.to_string()]);
  assert!(!failed.status.success());
  assert_eq!(fs::read(&snapshot).unwrap(), original);

  assert_success(
    &run_calcit(&snapshot, &["edit", "meta", "app.main/example", "--doc", "|concurrent change"]),
    "change the guarded source",
  );
  let concurrent = fs::read(&snapshot).unwrap();
  let stale = run_calcit(
    &snapshot,
    &["edit", "transaction", "--code", &encoded, "--expect-revision", &revision],
  );
  assert!(!stale.status.success());
  assert_eq!(fs::read(&snapshot).unwrap(), concurrent);
  let refreshed = transaction_scope(&snapshot, &encoded);
  assert_success(
    &run_calcit(
      &snapshot,
      &["edit", "transaction", "--code", &encoded, "--expect-revision", &refreshed],
    ),
    "apply intentional rename and alias creation",
  );
  let renamed = query_definition(&snapshot, "app.main/example!")["data"].clone();
  let alias = query_definition(&snapshot, "app.main/example")["data"].clone();
  assert_eq!(renamed["schema"], original_schema);
  assert_eq!(alias["schema"], original_schema);
  assert_ne!(renamed["code"], alias["code"]);
  assert!(renamed["doc"].to_string().contains("concurrent change"));
  assert_success(
    &run_calcit(&snapshot, &["--check-only", "--ns", "app.main"]),
    "strict check migrated namespace",
  );
}

#[test]
fn edit_def_rejects_invalid_named_shapes_without_writing() {
  let directory = TestDirectory::create();
  let snapshot = prepare_minimal_snapshot(&directory);
  let original = fs::read(&snapshot).expect("snapshot before invalid writes");
  for code in [
    "quote 42",
    "quote $ hello world",
    "quote $ defn bar (x) x",
    "quote $ ### app.main/foo",
    "quote $ fn foo 1",
    "quote $ fn ()",
    "quote $ deftype-slot other",
    "quote $ deftype-slot :slot :extra",
  ] {
    let output = run_calcit(
      &snapshot,
      &["edit", "def", "app.main/foo", "--input-format", "cirru", "--code", code],
    );
    assert!(!output.status.success(), "invalid definition must fail: {code}");
    assert_eq!(fs::read(&snapshot).unwrap(), original, "invalid definition must not write: {code}");
    if code.contains("defn bar") {
      let error = String::from_utf8_lossy(&output.stderr);
      assert!(
        error.contains("foo") && error.contains("bar"),
        "name mismatch must show both names: {error}"
      );
    }
  }
  let operations = serde_json::json!([
    [
      "edit",
      "def",
      "app.main/valid",
      "--input-format",
      "cirru",
      "--code",
      "quote $ defn valid () 1"
    ],
    [
      "edit",
      "def",
      "app.main/foo",
      "--input-format",
      "cirru",
      "--code",
      "quote $ defn bar () 2"
    ]
  ]);
  let output = run_calcit(&snapshot, &["edit", "transaction", "--code", &operations.to_string()]);
  assert!(!output.status.success(), "invalid definition must abort the transaction");
  assert_eq!(fs::read(&snapshot).unwrap(), original, "failed transaction must not write");
  assert_success(
    &run_calcit(
      &snapshot,
      &["edit", "def", "app.main/*slot", "--code", "quote $ deftype-slot :slot"],
    ),
    "type-slot declarations use slot names, not definition keys",
  );
}

#[test]
fn edit_def_preserves_unchanged_historical_names_but_rejects_changed_mismatches() {
  let directory = TestDirectory::create();
  let snapshot = directory.snapshot();
  fs::copy("calcit/test-doc-smoke.cirru", &snapshot).unwrap();
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "def",
        "test-doc-smoke.main/DocEnum0",
        "--overwrite",
        "--input-format",
        "cirru",
        "--code",
        "quote $ defenum DocEnum (:ok String)",
      ],
    ),
    "unchanged nominal type must round-trip without renaming",
  );
  let original = fs::read(&snapshot).unwrap();
  for flags in [vec![], vec!["--allow-unknown-head"]] {
    let mut args = vec![
      "edit",
      "def",
      "test-doc-smoke.main/DocEnum0",
      "--overwrite",
      "--input-format",
      "cirru",
      "--code",
      "quote $ defenum DocEnum (:ok Number)",
    ];
    args.extend(flags);
    let output = run_calcit(&snapshot, &args);
    assert!(!output.status.success(), "changed mismatch must be rejected");
    assert_eq!(fs::read(&snapshot).unwrap(), original, "changed mismatch must not write");
  }
}

#[test]
fn edit_def_round_trips_repository_program_definitions() {
  fn syntax_json(node: &cirru_parser::Cirru) -> serde_json::Value {
    match node {
      cirru_parser::Cirru::Leaf(leaf) => serde_json::Value::String(leaf.to_string()),
      cirru_parser::Cirru::List(items) => serde_json::Value::Array(items.iter().map(syntax_json).collect()),
    }
  }
  let mut programs = fs::read_dir("calcit")
    .unwrap()
    .map(|entry| entry.unwrap().path())
    .filter(|path| path.extension().is_some_and(|extension| extension == "cirru"))
    .collect::<Vec<_>>();
  programs.sort();
  // Allow the same filesystem-boundary regression to replay a real consumer
  // snapshot locally without checking ecosystem source into this repository.
  if let Some(consumer) = std::env::var_os("CALCIT_EDIT_ROUNDTRIP_SNAPSHOT") {
    programs.push(PathBuf::from(consumer));
  }
  let mut definitions = 0;
  let mut anonymous_functions = 0;
  for program in programs {
    let directory = TestDirectory::create();
    let snapshot = directory.snapshot();
    fs::copy(&program, &snapshot).unwrap();
    let source = fs::read_to_string(&snapshot).unwrap();
    let data = cirru_edn::parse(&source).unwrap();
    let original = calcit::snapshot::load_snapshot_data(&data, snapshot.to_str().unwrap()).unwrap();
    let mut expected_keys: std::collections::HashMap<(String, String), String> = std::collections::HashMap::new();
    for (namespace, file) in &original.files {
      // Path metadata is synthesized by the loader, not persisted program code.
      if namespace == &format!("{}.$meta", original.package) {
        continue;
      }
      let mut evolving_defs = file.defs.clone();
      for (name, entry) in &file.defs {
        let target = format!("{namespace}/{name}");
        let code = syntax_json(&entry.code).to_string();
        assert_success(
          &run_calcit(
            &snapshot,
            &["edit", "def", &target, "--overwrite", "--input-format", "json-ast", "--code", &code],
          ),
          &format!("round-trip {} {target}", program.display()),
        );
        let stored_name = if calcit::snapshot::is_opaque_defimpl_key(name)
          && !calcit::snapshot::snapshot_references_def_key(&original, namespace, name)
          && let Some((raw_type, raw_trait)) = calcit::snapshot::defimpl_type_and_trait_symbols(&entry.code)
        {
          let canonical = calcit::snapshot::canonical_defimpl_key_for_defs(&evolving_defs, Some(name), raw_type, raw_trait);
          if canonical != *name
            && let Some(moved) = evolving_defs.remove(name)
          {
            evolving_defs.insert(canonical.clone(), moved);
          }
          canonical
        } else {
          name.clone()
        };
        expected_keys.insert((namespace.clone(), name.clone()), stored_name);
        definitions += 1;
        if matches!(&entry.code, cirru_parser::Cirru::List(items) if items.first().is_some_and(|head| head.eq_leaf("fn"))) {
          anonymous_functions += 1;
        }
      }
    }
    let rewritten = cirru_edn::parse(&fs::read_to_string(&snapshot).unwrap()).unwrap();
    let loaded = calcit::snapshot::load_snapshot_data(&rewritten, snapshot.to_str().unwrap()).unwrap();
    for (namespace, file) in &original.files {
      for (name, entry) in &file.defs {
        let stored_name = expected_keys
          .get(&(namespace.clone(), name.clone()))
          .map(String::as_str)
          .unwrap_or(name.as_str());
        let loaded_entry = loaded.files[namespace].defs.get(stored_name).unwrap_or_else(|| {
          panic!(
            "missing round-tripped definition: {} {namespace}/{name} (expected {stored_name})",
            program.display()
          )
        });
        assert_eq!(
          calcit::snapshot::definition_revision(entry).unwrap(),
          calcit::snapshot::definition_revision(loaded_entry).unwrap(),
          "round-trip must retain all definition metadata: {} {namespace}/{name}",
          program.display()
        );
      }
    }
  }
  assert!(definitions > 0, "repository corpus must not be empty");
  assert!(anonymous_functions > 0, "anonymous function compatibility must be exercised");
}

#[test]
fn edit_def_accepts_source_macros_and_bounds_the_unknown_head_override() {
  let directory = TestDirectory::create();
  let snapshot = prepare_minimal_snapshot(&directory);
  assert_success(
    &run_calcit(&snapshot, &["edit", "add-ns", "app.macros"]),
    "create local macro namespace",
  );
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "def",
        "app.macros/defview",
        "--input-format",
        "cirru",
        "--code",
        "quote $ defmacro defview (name) $ quasiquote $ defn (~ name) () 1",
      ],
    ),
    "declare source macro",
  );
  assert_success(
    &run_calcit(
      &snapshot,
      &["edit", "add-import", "app.main", "--code", "quote $ app.macros :as macros"],
    ),
    "import local macro namespace",
  );
  assert_success(
    &run_calcit(
      &snapshot,
      &["edit", "def", "app.main/view", "--code", "quote $ macros/defview view"],
    ),
    "accept qualified source macro",
  );
  let modules = directory.0.join(".calcit/modules/ui");
  fs::create_dir_all(&modules).unwrap();
  let module = modules.join("calcit.cirru");
  fs::copy("calcit/test-wasm.cirru", &module).unwrap();
  assert_success(&run_calcit(&module, &["edit", "add-ns", "test-wasm.ui"]), "create module namespace");
  assert_success(
    &run_calcit(
      &module,
      &[
        "edit",
        "def",
        "test-wasm.ui/defwidget",
        "--code",
        "quote $ defmacro defwidget (name) $ quasiquote $ defn (~ name) () 1",
      ],
    ),
    "declare dependency macro",
  );
  assert_success(&run_calcit(&snapshot, &["config", "add-module", "ui/"]), "configure module");
  assert_success(
    &run_calcit(&snapshot, &["config", "add-module", "missing/"]),
    "configure unavailable module for lookup diagnostics",
  );
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "add-import",
        "app.main",
        "--code",
        "quote $ test-wasm.ui :refer $ defwidget",
      ],
    ),
    "import dependency macro",
  );
  assert_success(
    &run_calcit(&snapshot, &["edit", "def", "app.main/widget", "--code", "quote $ defwidget widget"]),
    "accept source-declared dependency macro",
  );
  assert_success(
    &run_calcit(
      &snapshot,
      &["edit", "add-import", "app.main", "--code", "quote $ unavailable.ui :as broken"],
    ),
    "import unavailable dependency namespace",
  );
  let original = fs::read(&snapshot).unwrap();
  let broken = run_calcit(
    &snapshot,
    &[
      "edit",
      "def",
      "app.main/missing-widget",
      "--code",
      "quote $ broken/defwidget missing-widget",
    ],
  );
  assert!(!broken.status.success(), "unavailable source must not validate a macro");
  let error = String::from_utf8_lossy(&broken.stderr);
  assert!(
    error.contains("missing/") && error.contains("load"),
    "module failure must remain visible: {error}"
  );
  assert!(
    !error.contains("Use --allow-unknown-head"),
    "dependency failures must not recommend bypassing validation: {error}"
  );
  assert_eq!(fs::read(&snapshot).unwrap(), original, "failed macro resolution must not write");
  let unknown = run_calcit(&snapshot, &["edit", "def", "app.main/custom", "--code", "quote $ special custom 1"]);
  assert!(!unknown.status.success());
  let error = String::from_utf8_lossy(&unknown.stderr);
  assert!(
    error.contains("Unrecognized definition head") && error.contains("--allow-unknown-head"),
    "{error}"
  );
  assert_eq!(fs::read(&snapshot).unwrap(), original);
  for code in ["quote 42", "quote $ special other 1"] {
    let output = run_calcit(
      &snapshot,
      &["edit", "def", "app.main/custom", "--allow-unknown-head", "--code", code],
    );
    assert!(!output.status.success(), "override must retain shape/name checks");
    assert_eq!(fs::read(&snapshot).unwrap(), original);
  }
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "def",
        "app.main/custom",
        "--allow-unknown-head",
        "--code",
        "quote $ special custom 1",
      ],
    ),
    "explicitly allow an intentional custom head",
  );
}

#[test]
fn import_edits_reject_legacy_list_prefixed_rules_and_migrate_via_format() {
  let directory = TestDirectory::create();
  let snapshot = prepare_minimal_snapshot(&directory);
  let legacy_imports = "quote $ [] ([] calcit.core :refer $ [] inc) ([] app.other :as other) (app.keep :as keep)";
  let rejected = run_calcit(
    &snapshot,
    &["edit", "imports", "app.main", "--input-format", "cirru", "--code", legacy_imports],
  );
  assert!(!rejected.status.success(), "edit imports must reject legacy `[]` markers");
  assert!(
    String::from_utf8_lossy(&rejected.stderr).contains("E_LEGACY_SYNTAX"),
    "{}",
    String::from_utf8_lossy(&rejected.stderr)
  );

  let canonical_imports = "quote $ [] (calcit.core :refer $ inc) (app.other :as other) (app.keep :as keep)";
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
        canonical_imports,
      ],
    ),
    "install canonical imports",
  );
  let read_ns = || {
    let source = fs::read_to_string(&snapshot).unwrap();
    let data = cirru_edn::parse(&source).unwrap();
    let parsed = calcit::snapshot::load_snapshot_data(&data, snapshot.to_str().unwrap()).unwrap();
    parsed.files["app.main"].ns.code.clone()
  };
  let original = read_ns();
  assert_success(
    &run_calcit(&snapshot, &["edit", "rm-import", "app.main", "calcit.core"]),
    "remove refer import",
  );
  let mut expected = original;
  let cirru_parser::Cirru::List(ns) = &mut expected else {
    panic!("namespace expression")
  };
  let cirru_parser::Cirru::List(require) = &mut ns[2] else {
    panic!("require expression")
  };
  require.remove(1);
  assert_eq!(read_ns(), expected, "unrelated rules must retain their exact AST");

  let before_missing = fs::read(&snapshot).unwrap();
  let missing = run_calcit(&snapshot, &["edit", "rm-import", "app.main", "app.missing"]);
  assert!(!missing.status.success());
  assert_eq!(fs::read(&snapshot).unwrap(), before_missing, "missing imports must not write");

  let rejected_add = run_calcit(
    &snapshot,
    &[
      "edit",
      "add-import",
      "app.main",
      "--overwrite",
      "--input-format",
      "cirru",
      "--code",
      "quote $ [] app.other :as renamed",
    ],
  );
  assert!(!rejected_add.status.success(), "add-import must reject legacy `[]` prefix");
  assert!(
    String::from_utf8_lossy(&rejected_add.stderr).contains("E_LEGACY_SYNTAX"),
    "{}",
    String::from_utf8_lossy(&rejected_add.stderr)
  );

  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "add-import",
        "app.main",
        "--overwrite",
        "--input-format",
        "cirru",
        "--code",
        "quote $ app.other :as renamed",
      ],
    ),
    "overwrite an existing alias with canonical syntax",
  );
  let rendered = read_ns().to_string();
  assert_eq!(rendered.matches("app.other").count(), 1);
  assert!(rendered.contains("renamed"));
  assert_success(
    &run_calcit(&snapshot, &["edit", "rm-import", "app.main", "app.keep"]),
    "remove alias import",
  );

  // Inject legacy `[]` directly on disk and verify `edit format` strips it cleanly.
  let disk_text = fs::read_to_string(&snapshot).unwrap();
  let injected = disk_text.replace("app.other :as renamed", "[] app.other :as renamed");
  assert_ne!(injected, disk_text, "snapshot should contain app.other alias:\n{disk_text}");
  fs::write(&snapshot, injected).unwrap();
  assert_success(&run_calcit(&snapshot, &["edit", "format"]), "edit format strips legacy `[]`");
  assert!(!read_ns().to_string().contains("[]"), "ns:\n{}", read_ns());
}

fn create_macro(snapshot: &Path, name: &str, code: &str) {
  let target = format!("app.main/{name}");
  let output = run_calcit(snapshot, &["edit", "def", &target, "--code", code]);
  assert_success(&output, "edit defmacro");
}

#[test]
fn explicit_syntax_input_formats_preserve_ambiguous_node_shapes() {
  let directory = TestDirectory::create();
  let snapshot = prepare_minimal_snapshot(&directory);

  for (input_format, code, expected_kind) in [
    ("json-ast", r#""[]""#, "leaf"),
    ("json-ast", "[]", "empty-list"),
    ("json-ast", r#"["inc","1"]"#, "expression"),
    ("cirru", "quote $ []", "expression"),
  ] {
    let output = run_calcit(
      &snapshot,
      &[
        "--verbose",
        "edit",
        "meta",
        "app.main/main!",
        "--add-example",
        "--input-format",
        input_format,
        "--code",
        code,
      ],
    );
    assert_success(&output, "add explicitly decoded example");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains(&format!("- input format: `{input_format}`")), "stdout:\n{stdout}");
    assert!(stdout.contains(&format!("- node kind: `{expected_kind}`")), "stdout:\n{stdout}");
    assert!(stdout.contains("## Canonical Cirru syntax\n"), "stdout:\n{stdout}");
    assert!(stdout.contains("```cirru\n"), "stdout:\n{stdout}");
    if input_format == "json-ast" {
      assert!(stdout.contains("## Canonical JSON AST\n"), "stdout:\n{stdout}");
      assert!(stdout.contains("```json\n"), "stdout:\n{stdout}");
    } else {
      assert!(!stdout.contains("## Canonical JSON AST\n"), "stdout:\n{stdout}");
    }
  }

  let definition = query_definition(&snapshot, "app.main/main!");
  assert_eq!(definition["data"]["examples"], serde_json::json!(["[]", [], ["inc", "1"], ["[]"]]));

  // Without --verbose the decoded-input echo stays out of the default output.
  let quiet = run_calcit(
    &snapshot,
    &[
      "edit",
      "meta",
      "app.main/main!",
      "--add-example",
      "--input-format",
      "cirru",
      "--code",
      "quote $ inc 2",
    ],
  );
  assert_success(&quiet, "add example without verbose output");
  let stdout = String::from_utf8_lossy(&quiet.stdout);
  assert!(!stdout.contains("Decoded syntax input"), "stdout:\n{stdout}");

  let invalid = run_calcit(
    &snapshot,
    &[
      "edit",
      "meta",
      "app.main/main!",
      "--add-example",
      "--input-format",
      "json-ast",
      "--code",
      r#"{"node":[]}"#,
    ],
  );
  assert!(!invalid.status.success(), "object-shaped JSON AST must fail");
  let stderr = String::from_utf8_lossy(&invalid.stderr);
  assert!(stderr.contains("format `json-ast`"), "stderr:\n{stderr}");
  assert!(stderr.contains("expected node kind `string leaf or array`"), "stderr:\n{stderr}");
  assert!(stderr.contains("received node kind `object`"), "stderr:\n{stderr}");
}

#[test]
fn bulk_imports_use_explicit_syntax_transport_and_keep_legacy_auto_compatibility() {
  let directory = TestDirectory::create();
  let snapshot = prepare_minimal_snapshot(&directory);

  let explicit = run_calcit(
    &snapshot,
    &[
      "--verbose",
      "edit",
      "imports",
      "app.main",
      "--input-format",
      "json-ast",
      "--code",
      r#"["[]",["calcit.core",":refer",["inc"]]]"#,
    ],
  );
  assert_success(&explicit, "explicit JSON AST imports");
  let stdout = String::from_utf8_lossy(&explicit.stdout);
  assert!(stdout.contains("- input format: `json-ast`"), "stdout:\n{stdout}");
  assert!(stdout.contains("Updated imports for namespace 'app.main'"), "stdout:\n{stdout}");

  let legacy = run_calcit(
    &snapshot,
    &["edit", "imports", "app.main", "--code", r#"[["calcit.core",":refer",["dec"]]]"#],
  );
  assert_success(&legacy, "legacy auto imports");

  let invalid_explicit = run_calcit(
    &snapshot,
    &[
      "edit",
      "imports",
      "app.main",
      "--input-format",
      "json-ast",
      "--code",
      r#"[["calcit.core",":refer",["inc"]]]"#,
    ],
  );
  assert!(!invalid_explicit.status.success(), "legacy shape should fail in explicit mode");
  let stderr = String::from_utf8_lossy(&invalid_explicit.stderr);
  assert!(
    stderr.contains("expected an imports vector node headed by `[]`"),
    "stderr:\n{stderr}"
  );
}

#[test]
fn structural_code_and_ffi_metadata_report_distinct_expected_inputs() {
  let directory = TestDirectory::create();
  let snapshot = prepare_minimal_snapshot(&directory);

  let ffi_with_code = run_calcit(&snapshot, &["edit", "ffi", "app.main/main!", "--code", "quote $ []"]);
  assert!(
    !ffi_with_code.status.success(),
    "quoted code should not be accepted as FFI metadata"
  );
  let ffi_error = String::from_utf8_lossy(&ffi_with_code.stderr);
  assert!(ffi_error.contains("FFI metadata must be an EDN map"), "stderr:\n{ffi_error}");

  let syntax_with_metadata = run_calcit(
    &snapshot,
    &[
      "edit",
      "meta",
      "app.main/main!",
      "--add-example",
      "--input-format",
      "cirru",
      "--code",
      "{} (:backend :js)",
    ],
  );
  assert!(
    !syntax_with_metadata.status.success(),
    "FFI metadata should not be accepted as syntax"
  );
  let syntax_error = String::from_utf8_lossy(&syntax_with_metadata.stderr);
  assert!(
    syntax_error.contains("expected node kind `quoted syntax`"),
    "stderr:\n{syntax_error}"
  );
}

#[test]
fn edit_defmacro_keeps_required_and_rest_macros_loadable() {
  let directory = TestDirectory::create();
  let snapshot = prepare_minimal_snapshot(&directory);

  create_macro(&snapshot, "required-id", "quote $ defmacro required-id (value) value");
  create_macro(&snapshot, "rest-id", "quote $ defmacro rest-id (value & ignored) value");

  let rejected_optional = run_calcit(
    &snapshot,
    &[
      "edit",
      "def",
      "app.main/optional-id",
      "--code",
      "quote $ defmacro optional-id (value ? ignored) value",
    ],
  );
  assert!(!rejected_optional.status.success(), "legacy `?` defmacro must fail");
  let rejected_stderr = String::from_utf8_lossy(&rejected_optional.stderr);
  assert!(
    rejected_stderr.contains("legacy `?` optional parameter marker was removed in 0.48.0"),
    "stderr:\n{rejected_stderr}"
  );

  for (name, expected_schema) in [
    (
      "required-id",
      serde_json::json!([
        "::",
        "'Macro",
        [
          "{}",
          [":capabilities", ["#{}"]],
          [":expansion", ["::", "'Expr", "'Dynamic"]],
          [":required", ["[]", "'Syntax"]]
        ]
      ]),
    ),
    (
      "rest-id",
      serde_json::json!([
        "::",
        "'Macro",
        [
          "{}",
          [":rest", "'Syntax"],
          [":capabilities", ["#{}"]],
          [":expansion", ["::", "'Expr", "'Dynamic"]],
          [":required", ["[]", "'Syntax"]]
        ]
      ]),
    ),
  ] {
    let definition = query_definition(&snapshot, &format!("app.main/{name}"));
    assert_eq!(definition["data"]["schema"], expected_schema, "schema for {name}");
  }

  let metadata = run_calcit(
    &snapshot,
    &["edit", "meta", "app.main/required-id", "--doc", "|Created through edit def"],
  );
  assert_success(&metadata, "edit macro metadata");
  let schema_edit = run_calcit(
    &snapshot,
    &[
      "edit",
      "schema",
      "app.main/required-id",
      "--code",
      "quote $ Macro Syntax (-> $ Expr Dynamic)",
    ],
  );
  assert_success(&schema_edit, "edit macro schema");
  assert_success(&run_calcit(&snapshot, &["--check-only"]), "strict check after macro edits");
}

#[test]
fn definition_attached_calcit_tests_cover_created_macro_expansion() {
  let snapshot = Path::new("calcit/test-edit-defmacro.cirru");
  let strict = run_calcit(snapshot, &["test", "app.main/main!", "--tag", "macro-edit", "--require-match"]);
  assert_success(&strict, "definition-attached strict macro tests");
}

#[test]
fn edit_transaction_and_format_share_the_canonical_macro_schema() {
  let directory = TestDirectory::create();
  let snapshot = prepare_minimal_snapshot(&directory);

  create_macro(
    &snapshot,
    "direct-shape",
    "quote $ defmacro direct-shape (required & rest) required",
  );
  let preview_edn = run_calcit(
    &snapshot,
    &[
      "edit",
      "transaction",
      "--code",
      r#"[["edit","def","app.main/preview-only","--code","quote $ defn preview-only () 1"]]"#,
      "--dry-run",
      "--format",
      "edn",
    ],
  );
  assert_success(&preview_edn, "Cirru EDN transaction preview");
  let preview_value = cirru_edn::parse(&String::from_utf8_lossy(&preview_edn.stdout)).expect("transaction EDN should parse");
  let cirru_edn::Edn::Map(preview_map) = preview_value else {
    panic!("transaction EDN should be a map");
  };
  assert_eq!(preview_map.get(&cirru_edn::Edn::tag("changed")), Some(&cirru_edn::Edn::Bool(true)));

  let preview_human = run_calcit(
    &snapshot,
    &[
      "edit",
      "transaction",
      "--code",
      r#"[["edit","def","app.main/preview-only","--code","quote $ defn preview-only () 1"]]"#,
      "--dry-run",
    ],
  );
  assert_success(&preview_human, "human transaction preview");
  let preview_stdout = String::from_utf8_lossy(&preview_human.stdout);
  assert!(preview_stdout.starts_with("# Edit transaction\n"), "stdout:\n{preview_stdout}");
  assert!(preview_stdout.contains("## Operation 1\n\n```text\n"), "stdout:\n{preview_stdout}");
  let transaction = run_calcit(
    &snapshot,
    &[
      "edit",
      "transaction",
      "--code",
      r#"[["edit","def","app.main/transaction-shape","--code","quote $ defmacro transaction-shape (required & rest) required"]]"#,
      "--format",
      "json",
    ],
  );
  assert_success(&transaction, "transactional edit defmacro");

  let direct_schema = query_definition(&snapshot, "app.main/direct-shape")["data"]["schema"].clone();
  let transaction_schema = query_definition(&snapshot, "app.main/transaction-shape")["data"]["schema"].clone();
  assert_eq!(transaction_schema, direct_schema);

  assert_success(&run_calcit(&snapshot, &["edit", "format"]), "edit format");
  assert_eq!(
    query_definition(&snapshot, "app.main/direct-shape")["data"]["schema"],
    direct_schema
  );
  assert_eq!(
    query_definition(&snapshot, "app.main/transaction-shape")["data"]["schema"],
    direct_schema
  );
  assert_success(&run_calcit(&snapshot, &["--check-only"]), "strict check after format");
}

#[test]
fn overwrite_converts_non_macro_schema_but_preserves_a_strict_macro_contract() {
  let directory = TestDirectory::create();
  let snapshot = prepare_minimal_snapshot(&directory);

  let ordinary = run_calcit(
    &snapshot,
    &[
      "edit",
      "def",
      "app.main/convert-me",
      "--code",
      "quote $ defn convert-me (value) value",
    ],
  );
  assert_success(&ordinary, "create ordinary definition");
  let ordinary_schema = run_calcit(
    &snapshot,
    &["edit", "schema", "app.main/convert-me", "--code", "quote $ Fn Number (-> Number)"],
  );
  assert_success(&ordinary_schema, "set ordinary definition schema");

  let convert = run_calcit(
    &snapshot,
    &[
      "edit",
      "def",
      "app.main/convert-me",
      "--overwrite",
      "--code",
      "quote $ defmacro convert-me (value) value",
    ],
  );
  assert_success(&convert, "convert ordinary definition to macro");
  let generated = query_definition(&snapshot, "app.main/convert-me")["data"]["schema"].clone();
  assert!(generated.to_string().contains("'Macro"));

  let refined = run_calcit(
    &snapshot,
    &[
      "edit",
      "schema",
      "app.main/convert-me",
      "--code",
      "quote $ Macro Syntax (-> $ Expr Number)",
    ],
  );
  assert_success(&refined, "refine macro schema");
  let refined_schema = query_definition(&snapshot, "app.main/convert-me")["data"]["schema"].clone();

  let overwrite = run_calcit(
    &snapshot,
    &[
      "edit",
      "def",
      "app.main/convert-me",
      "--overwrite",
      "--code",
      "quote $ defmacro convert-me (next-value) next-value",
    ],
  );
  assert_success(&overwrite, "overwrite macro implementation");
  assert_eq!(query_definition(&snapshot, "app.main/convert-me")["data"]["schema"], refined_schema);
  assert_success(&run_calcit(&snapshot, &["--check-only"]), "strict check after macro overwrite");
}

#[test]
fn malformed_defmacro_is_rejected_without_changing_the_snapshot() {
  let directory = TestDirectory::create();
  let snapshot = prepare_minimal_snapshot(&directory);
  let original = fs::read(&snapshot).expect("minimal snapshot should read");

  for code in [
    "quote $ defmacro broken not-a-list not-a-list",
    "quote $ defmacro broken (value & rest extra) value",
    "quote $ defmacro broken (value & ? optional) value",
    "quote $ defmacro broken (value & rest ? optional) value",
  ] {
    let output = run_calcit(&snapshot, &["edit", "def", "app.main/broken", "--code", code]);
    assert!(!output.status.success(), "malformed macro must fail: {code}");
    assert!(
      String::from_utf8_lossy(&output.stderr).contains("cannot derive a strict `defmacro` schema"),
      "stderr:\n{}",
      String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
      fs::read(&snapshot).expect("snapshot should remain readable"),
      original,
      "failed edit changed the Snapshot: {code}"
    );
  }
  assert_success(&run_calcit(&snapshot, &["--check-only"]), "strict check after rejected edit");
}

#[test]
fn unloadable_macro_schema_edits_are_rejected_without_changing_the_snapshot() {
  let directory = TestDirectory::create();
  let snapshot = prepare_minimal_snapshot(&directory);
  create_macro(&snapshot, "echo-source", "quote $ defmacro echo-source (value) , value");
  let original = fs::read(&snapshot).expect("snapshot should read");

  let invalid_expansion = "quote $ Macro Syntax (-> Syntax)";
  let rejected = [
    vec![
      "edit",
      "schema",
      "app.main/echo-source",
      "--input-format",
      "cirru",
      "--code",
      invalid_expansion,
    ],
    vec![
      "edit",
      "schema",
      "app.main/echo-source",
      "--input-format",
      "cirru",
      "--code",
      "quote $ Fn Syntax (-> Dynamic)",
    ],
    vec!["edit", "schema", "app.main/echo-source", "--clear"],
  ];
  for args in &rejected {
    let output = run_calcit(&snapshot, args);
    assert!(!output.status.success(), "unloadable schema edit must fail: {args:?}");
    assert!(
      String::from_utf8_lossy(&output.stderr).contains("Schema validation failed"),
      "stderr:\n{}",
      String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
      fs::read(&snapshot).expect("snapshot should read"),
      original,
      "failed edit changed the Snapshot: {args:?}"
    );
  }

  let transaction_code = format!(
    r#"[["edit","schema","app.main/echo-source","--input-format","cirru","--code",{}]]"#,
    serde_json::to_string(invalid_expansion).expect("code should encode")
  );
  let transaction = run_calcit(&snapshot, &["edit", "transaction", "--code", &transaction_code]);
  assert!(!transaction.status.success(), "transaction with an unloadable schema must fail");
  assert_eq!(
    fs::read(&snapshot).expect("snapshot should read"),
    original,
    "failed transaction changed the Snapshot"
  );

  query_definition(&snapshot, "app.main/echo-source");
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "schema",
        "app.main/echo-source",
        "--input-format",
        "cirru",
        "--code",
        "quote $ Macro Syntax (-> $ Expr Dynamic)",
      ],
    ),
    "valid macro schema edit",
  );
  query_definition(&snapshot, "app.main/echo-source");
}

#[test]
fn overwriting_with_defexternal_drops_retained_ffi_metadata() {
  let directory = TestDirectory::create();
  let snapshot = prepare_minimal_snapshot(&directory);

  assert_success(
    &run_calcit(
      &snapshot,
      &["edit", "def", "app.main/Host", "--code", "quote $ deftrait Host (:value 'String)"],
    ),
    "create external trait",
  );
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "ffi",
        "app.main/Host",
        "--code",
        "{} (:backend :js) (:kind :external-object) (:target :node) (:names $ {} (:value |nodeValue))",
      ],
    ),
    "set explicit ffi metadata",
  );

  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "def",
        "app.main/Host",
        "--overwrite",
        "--code",
        "quote $ defexternal Host (:target :browser) (:value 'String)",
      ],
    ),
    "overwrite with defexternal shorthand",
  );

  // Writing `defexternal` alongside retained `:ffi` would fail the next load.
  assert_success(&run_calcit(&snapshot, &["--check-only"]), "reload after shorthand overwrite");

  let report = query_definition(&snapshot, "app.main/Host");
  assert_eq!(report["data"]["schema"], "'Trait");
  assert_eq!(report["data"]["ffi"][":target"]["__edn_tag"], "browser");
  // The overwrite replaced the previous metadata, so the old `:names` override is gone.
  assert!(report["data"]["ffi"][":names"].is_null());
}

/// Diagnostic serialization is a CLI/artifact boundary, not a language semantic test.
#[test]
fn diagnostic_ir_preserves_loaded_external_trait_declarations() {
  use cirru_edn::Edn;

  fn member(value: &Edn, key: Edn) -> &Edn {
    let Edn::Map(map) = value else { panic!("expected a map: {value}") };
    map.get(&key).unwrap_or_else(|| panic!("missing {key}: {value}"))
  }

  fn find_trait<'a>(value: &'a Edn, name: &str) -> Option<&'a Edn> {
    match value {
      Edn::Map(map)
        if map.get(&Edn::tag("kind")) == Some(&Edn::tag("trait")) && map.get(&Edn::tag("name")) == Some(&Edn::str(name)) =>
      {
        Some(value)
      }
      Edn::Map(map) => map.0.iter().find_map(|(_, item)| find_trait(item, name)),
      Edn::List(items) => items.iter().find_map(|item| find_trait(item, name)),
      _ => None,
    }
  }

  let directory = TestDirectory::create();
  let snapshot = directory.snapshot();
  fs::copy("calcit/add.cirru", &snapshot).expect("minimal source should copy");
  assert_success(
    &run_calcit(&snapshot, &["config", "show", "--format", "json"]),
    "read fixture config",
  );
  query_definition(&snapshot, "app.main/main!");
  let operations = serde_json::json!([
    ["edit", "add-ns", "app.host"],
    ["edit", "def", "app.host/LabelHost", "--input-format", "cirru", "--code",
      "quote $ defexternal LabelHost (:target :node) (:label 'String)"],
    ["edit", "def", "app.host/WidgetHost", "--input-format", "cirru", "--code",
      "quote $ deftrait WidgetHost (requires LabelHost) (:id 'String)\n  .refresh! $ quote $ Fn WidgetHost (-> Unit)"],
    ["edit", "schema", "app.host/WidgetHost", "--input-format", "cirru", "--code", "quote Trait"],
    ["edit", "ffi", "app.host/WidgetHost", "--code",
      "{} (:backend :js) (:kind :external-object) (:target :node) (:names $ {} (:id |nodeId) (:refresh! |refresh)) (:writable $ #{} :id)"],
    ["edit", "def", "app.main/identity-host", "--input-format", "cirru", "--code",
      "quote $ defn identity-host (host) (, host)"],
    ["edit", "schema", "app.main/identity-host", "--input-format", "cirru", "--code",
      "quote $ Fn app.host/WidgetHost (-> app.host/WidgetHost)"],
    ["edit", "def", "app.host/cast-host", "--input-format", "cirru", "--code",
      "quote $ defn cast-host (raw) (js-cast raw WidgetHost)"],
    ["edit", "schema", "app.host/cast-host", "--input-format", "cirru", "--code",
      "quote $ Fn JsObject (-> app.host/WidgetHost) (:features :js-ffi)"],
    ["edit", "def", "app.main/main!", "--overwrite", "--input-format", "cirru", "--code",
      "quote $ defn main! () (assert= identity-host identity-host) (assert= app.host/cast-host app.host/cast-host) &unit"],
    ["edit", "schema", "app.main/main!", "--input-format", "cirru", "--code",
      "quote $ Fn (-> Unit)"]
  ]).to_string();
  let revision = transaction_scope(&snapshot, &operations);
  assert_success(
    &run_calcit(
      &snapshot,
      &["edit", "transaction", "--code", &operations, "--expect-revision", &revision],
    ),
    "create guarded external trait fixture",
  );
  assert_success(&run_calcit(&snapshot, &["--check-only"]), "strict external trait preprocessing");
  assert_success(&run_calcit(&snapshot, &[]), "ordinary native entry");
  let emit_path = directory.0.join("artifacts");
  let emit = emit_path.to_str().expect("UTF-8 artifact path");
  assert_success(&run_calcit(&snapshot, &["--emit-path", emit, "js"]), "ordinary JS generation");
  assert_success(&run_calcit(&snapshot, &["--emit-path", emit, "ir"]), "diagnostic IR generation");

  let ir = cirru_edn::parse(&fs::read_to_string(emit_path.join("program-ir.cirru")).expect("IR artifact"))
    .expect("IR should remain valid Cirru EDN");
  let files = member(&ir, Edn::tag("files"));
  let defs = member(member(files, Edn::str("app.host")), Edn::tag("defs"));
  let host = find_trait(member(defs, Edn::str("cast-host")), "WidgetHost").expect("resolved trait in cast IR");
  assert_eq!(member(host, Edn::tag("kind")), &Edn::tag("trait"));
  assert_eq!(member(host, Edn::tag("name")), &Edn::str("WidgetHost"));
  assert_eq!(member(host, Edn::tag("definition-ref")), &Edn::str("app.host/WidgetHost"));
  let Edn::List(requires) = member(host, Edn::tag("requires")) else {
    panic!("trait requirements should be a list")
  };
  assert_eq!(requires.len(), 1);
  let ffi = member(host, Edn::tag("ffi"));
  assert_eq!(member(ffi, Edn::tag("kind")), &Edn::tag("external-object"));
  assert_eq!(member(ffi, Edn::tag("target")), &Edn::tag("node"));
  let names = member(ffi, Edn::tag("names"));
  assert_eq!(member(names, Edn::tag("id")), &Edn::str("nodeId"));
  assert_eq!(member(names, Edn::tag("refresh!")), &Edn::str("refresh"));
  assert_eq!(
    member(ffi, Edn::tag("writable")),
    &Edn::Set(cirru_edn::EdnSetView([Edn::tag("id")].into()))
  );
  let Edn::List(members) = member(host, Edn::tag("members")) else {
    panic!("trait members should be a list")
  };
  assert_eq!(members.len(), 2);
  for (item, name, kind, expected_type) in [
    (members.get(0).unwrap(), "id", "field", Edn::sym("String")),
    (
      members.get(1).unwrap(),
      "refresh!",
      "method",
      Edn::enum_value(
        "Fn",
        vec![Edn::map_from_iter([
          (Edn::tag("args"), Edn::from(vec![Edn::sym("WidgetHost")])),
          (Edn::tag("return"), Edn::sym("Unit")),
        ])],
      ),
    ),
  ] {
    assert_eq!(member(item, Edn::tag("name")), &Edn::str(name));
    assert_eq!(member(item, Edn::tag("kind")), &Edn::tag(kind));
    assert_eq!(member(item, Edn::tag("type")), &expected_type);
    assert_eq!(member(item, Edn::tag("default")), &Edn::Nil);
  }
  let parent = requires.get(0).unwrap();
  assert_eq!(member(parent, Edn::tag("name")), &Edn::str("LabelHost"));
  assert_eq!(member(parent, Edn::tag("definition-ref")), &Edn::str("app.host/LabelHost"));
  let Edn::List(parent_members) = member(parent, Edn::tag("members")) else {
    panic!("parent members should be a list")
  };
  assert_eq!(parent_members.len(), 1);
  assert_eq!(member(parent_members.get(0).unwrap(), Edn::tag("type")), &Edn::sym("String"));
}

/// Default output of common agent commands stays compact; details need explicit flags.
#[test]
fn agent_commands_print_compact_default_output() {
  let directory = TestDirectory::create();
  let snapshot = directory.snapshot();
  fs::copy("calcit/test.cirru", &snapshot).unwrap();

  // A one-leaf replacement reports operation, location and inline before/after only.
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "def",
        "app.main/compact-sample",
        "--input-format",
        "cirru",
        "--code",
        "quote $ defn compact-sample () (println |old-text)",
      ],
    ),
    "create compact sample",
  );
  let replaced = run_calcit(
    &snapshot,
    &[
      "tree",
      "search-replace",
      "app.main/compact-sample",
      "--pattern",
      "|old-text",
      "--input-format",
      "cirru",
      "--code",
      "quote |new-text",
    ],
  );
  assert_success(&replaced, "search-replace");
  let stdout = String::from_utf8_lossy(&replaced.stdout);
  assert!(stdout.contains("# Tree mutation `search-replace` at `@3.1`"), "stdout:\n{stdout}");
  assert!(
    stdout.contains("- before: `|old-text`") && stdout.contains("- after: `|new-text`"),
    "stdout:\n{stdout}"
  );
  assert!(!stdout.contains("Decoded syntax input"), "stdout:\n{stdout}");

  // Docs are stored verbatim, so a Cirru string prefix earns a warning.
  let doc = run_calcit(&snapshot, &["edit", "meta", "app.main/compact-sample", "--doc", "|Prints text"]);
  assert_success(&doc, "edit meta --doc");
  assert!(String::from_utf8_lossy(&doc.stderr).contains("stored verbatim"));
  let plain_doc = run_calcit(&snapshot, &["edit", "meta", "app.main/compact-sample", "--doc", "Prints text"]);
  assert!(!String::from_utf8_lossy(&plain_doc.stderr).contains("stored verbatim"));

  // Short definitions are shown whole even above the node trigger.
  let short = run_calcit(&snapshot, &["query", "def", "app.main/main!"]);
  assert_success(&short, "query short definition");
  let stdout = String::from_utf8_lossy(&short.stdout);
  assert!(stdout.contains("## Cirru\n") && !stdout.contains("Chunked"), "stdout:\n{stdout}");
  let forced = run_calcit(
    &snapshot,
    &[
      "query",
      "def",
      "app.main/main!",
      "--chunk-trigger-bytes",
      "0",
      "--chunk-trigger-nodes",
      "10",
      "--chunk-target-nodes",
      "8",
      "--chunk-max-nodes",
      "12",
    ],
  );
  assert!(String::from_utf8_lossy(&forced.stdout).contains("## Chunked Cirru"));

  // Context leaves out core syntax/macros and generic Fn methods unless asked.
  let context = |extra: &[&str]| -> serde_json::Value {
    let mut args = vec![
      "query",
      "context",
      "app.main/test-fn",
      "--format",
      "json",
      "--dependency-limit",
      "200",
    ];
    args.extend_from_slice(extra);
    let output = run_calcit(&snapshot, &args);
    assert_success(&output, "query context");
    serde_json::from_slice(&output.stdout).unwrap()
  };
  let ids = |value: &serde_json::Value, key: &str, field: &str| -> Vec<String> {
    value["data"][key]["items"]
      .as_array()
      .map(|items| {
        items
          .iter()
          .map(|item| item[field].as_str().unwrap_or_default().to_owned())
          .collect()
      })
      .unwrap_or_default()
  };
  let compact = context(&[]);
  let full = context(&["--include-core"]);
  for core in ["calcit.core/defn", "calcit.core/let", "calcit.core/fn"] {
    let in_full = ids(&full, "dependencies", "id").iter().any(|id| id == core);
    if in_full {
      assert!(
        !ids(&compact, "dependencies", "id").iter().any(|id| id == core),
        "{core}: {compact}"
      );
    }
  }
  assert!(
    ids(&full, "dependencies", "id").len() > ids(&compact, "dependencies", "id").len(),
    "{full}"
  );
  assert!(ids(&full, "static_methods", "name").iter().any(|name| name == ".apply"), "{full}");
  assert!(
    !ids(&compact, "static_methods", "name").iter().any(|name| name == ".apply"),
    "{compact}"
  );
}

/// `query def --format cirru` output is accepted by `edit def --overwrite` and leaves the Snapshot unchanged.
#[test]
fn query_def_cirru_view_writes_back_byte_identically() {
  let directory = TestDirectory::create();
  let snapshot = directory.snapshot();
  fs::copy("calcit/test.cirru", &snapshot).unwrap();
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "def",
        "app.main/view-sample",
        "--input-format",
        "json-ast",
        "--code",
        r#"["defn","view-sample",["x"],[";","keep","this","note"],["println","|a b $ c","|",["str","|(x)","|"]],["let",[["y",["[]","1","2"]]],[",","y"]]]"#,
      ],
    ),
    "create definition with comments and tricky leaves",
  );
  let original = fs::read(&snapshot).unwrap();
  for target in ["app.main/view-sample", "app.main/main!", "app.main/test-fn"] {
    let view = run_calcit(&snapshot, &["query", "def", target, "--format", "cirru"]);
    assert_success(&view, &format!("cirru view of {target}"));
    let text = String::from_utf8(view.stdout).unwrap();
    assert!(text.starts_with("quote $ "), "{target} view must be a quoted definition:\n{text}");
    let file = directory.0.join("view.cirru");
    fs::write(&file, &text).unwrap();
    assert_success(
      &run_calcit(
        &snapshot,
        &[
          "edit",
          "def",
          target,
          "--overwrite",
          "--input-format",
          "cirru",
          "--file",
          file.to_str().unwrap(),
        ],
      ),
      &format!("write back {target}"),
    );
    assert_eq!(fs::read(&snapshot).unwrap(), original, "writing back {target} changed the Snapshot");
  }
  let missing = run_calcit(&snapshot, &["query", "def", "app.main/no-such-definition", "--format", "cirru"]);
  assert!(!missing.status.success());
  assert!(missing.stdout.is_empty(), "failed view must not print partial source");
}

/// `query def --only examples --format cirru` output is accepted by `edit meta --examples` and preserves Snapshot bytes.
#[test]
fn query_examples_cirru_view_writes_back_byte_identically() {
  let directory = TestDirectory::create();
  let snapshot = directory.snapshot();
  fs::copy("calcit/test.cirru", &snapshot).unwrap();
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "meta",
        "app.main/main!",
        "--examples",
        "--code",
        "quote $ + 1 2\nquote CounterOps\nquote $ println |hello",
      ],
    ),
    "seed multiple examples including leaf",
  );
  let original = fs::read(&snapshot).unwrap();
  let view = run_calcit(
    &snapshot,
    &["query", "def", "app.main/main!", "--only", "examples", "--format", "cirru"],
  );
  assert_success(&view, "cirru examples view");
  let text = String::from_utf8(view.stdout).unwrap();
  assert!(!text.contains("JSON AST"), "{text}");
  assert!(!text.contains("```"), "{text}");
  assert!(text.contains("quote "), "{text}");

  let examples_file = directory.0.join("examples.cirru");
  fs::write(&examples_file, &text).unwrap();
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "meta",
        "app.main/main!",
        "--examples",
        "--file",
        examples_file.to_str().unwrap(),
      ],
    ),
    "write back cirru examples",
  );
  assert_eq!(fs::read(&snapshot).unwrap(), original, "writing back examples changed Snapshot");

  assert_success(
    &run_calcit(&snapshot, &["edit", "meta", "app.main/main!", "--clear-examples"]),
    "clear examples",
  );
  let empty_view = run_calcit(
    &snapshot,
    &["query", "def", "app.main/main!", "--only", "examples", "--format", "cirru"],
  );
  assert_success(&empty_view, "empty cirru examples view");
  assert!(empty_view.stdout.is_empty(), "empty examples should print nothing");
}

fn query_ns_view(snapshot: &Path, namespace: &str) -> String {
  let output = run_calcit(snapshot, &["query", "ns", namespace, "--format", "cirru"]);
  assert_success(&output, &format!("FileEntry data of namespace {namespace}"));
  String::from_utf8(output.stdout).unwrap()
}

fn edit_ns_json(snapshot: &Path, namespace: &str, view: &Path, extra: &[&str]) -> Output {
  let mut args = vec!["edit", "ns", namespace, "--file", view.to_str().unwrap(), "--format", "json"];
  args.extend_from_slice(extra);
  run_calcit(snapshot, &args)
}

#[test]
fn edit_ns_transaction_preserves_metadata_and_commits_namespaces_atomically() {
  // Namespace views and filesystem rollback are CLI contracts, not language semantics.
  let directory = TestDirectory::create();
  let snapshot = prepare_minimal_snapshot(&directory);
  assert_success(&run_calcit(&snapshot, &["edit", "add-ns", "app.extra"]), "add second namespace");
  assert_success(
    &run_calcit(&snapshot, &["edit", "def", "app.extra/value", "--code", "quote $ def value 1"]),
    "add second namespace definition",
  );
  // Modern mutation commands cannot create this retained legacy root field.
  let mut legacy = cirru_edn::parse(&fs::read_to_string(&snapshot).unwrap()).unwrap();
  let cirru_edn::Edn::Map(root) = &mut legacy else {
    panic!("Snapshot fixture must be a map");
  };
  root.insert_key("version", cirru_edn::Edn::Str("0.0.1".into()));
  fs::write(&snapshot, format!("\n{}", cirru_edn::format(&legacy, true).unwrap())).unwrap();
  let before = fs::read(&snapshot).unwrap();
  let namespaces = ["app.main", "app.extra"];
  let operations_for = |source: &Path| {
    serde_json::Value::Array(
      namespaces
        .iter()
        .map(|namespace| serde_json::json!(["edit", "ns", namespace, "--code", query_ns_view(source, namespace)]))
        .collect(),
    )
    .to_string()
  };
  let unchanged = run_calcit(
    &snapshot,
    &["edit", "transaction", "--code", &operations_for(&snapshot), "--format", "json"],
  );
  assert_success(&unchanged, "unchanged namespace transaction");
  let unchanged_report: serde_json::Value = serde_json::from_slice(&unchanged.stdout).unwrap();
  assert_eq!(unchanged_report["changed"], false);
  assert_eq!(fs::read(&snapshot).unwrap(), before);

  assert_success(
    &run_calcit(&snapshot, &["edit", "transaction", "--code", r#"[["edit","format"]]"#]),
    "an explicit format transaction still canonicalizes retained legacy source",
  );
  assert_ne!(fs::read(&snapshot).unwrap(), before);
  let before = fs::read(&snapshot).unwrap();

  let reference = directory.0.join("reference.cirru");
  fs::copy(&snapshot, &reference).unwrap();
  for args in [
    vec!["edit", "meta", "app.main/main!", "--doc", "updated namespace metadata"],
    vec!["edit", "schema", "app.main/main!", "--add-feature", "js-ffi"],
    vec!["edit", "ffi", "app.main/main!", "--code", "{} (:backend :js) (:target :node)"],
    vec!["edit", "meta", "app.main/main!", "--tags", "public"],
    vec!["edit", "add-test", "app.main/main!", "smoke", "--code", "quote $ assert= 2 2"],
    vec!["edit", "meta", "app.main/main!", "--add-example", "--code", "quote $ main!"],
    vec!["edit", "def", "app.extra/value", "--overwrite", "--code", "quote $ def value 2"],
  ] {
    assert_success(
      &run_calcit(&reference, &args),
      "prepare changed namespace data through public editors",
    );
  }
  let operations = operations_for(&reference);
  let revision = transaction_scope(&snapshot, &operations);
  assert_eq!(fs::read(&snapshot).unwrap(), before, "namespace dry-run must not write");
  let mut invalid: serde_json::Value = serde_json::from_str(&operations).unwrap();
  invalid[1][4] = serde_json::json!("{}");
  let failed = run_calcit(&snapshot, &["edit", "transaction", "--code", &invalid.to_string()]);
  assert!(!failed.status.success());
  assert!(String::from_utf8_lossy(&failed.stderr).contains("Transaction operation 2 failed"));
  assert_eq!(
    fs::read(&snapshot).unwrap(),
    before,
    "later invalid namespace must roll back the first"
  );

  assert_success(
    &run_calcit(&snapshot, &["edit", "meta", "app.main/main!", "--doc", "external change"]),
    "change a previewed definition",
  );
  let external = fs::read(&snapshot).unwrap();
  let stale = run_calcit(
    &snapshot,
    &["edit", "transaction", "--code", &operations, "--expect-revision", &revision],
  );
  assert!(!stale.status.success());
  assert!(String::from_utf8_lossy(&stale.stderr).contains("Definition conflict"));
  assert_eq!(
    fs::read(&snapshot).unwrap(),
    external,
    "stale namespace views must preserve external edits"
  );

  let refreshed = transaction_scope(&snapshot, &operations);
  assert_success(
    &run_calcit(
      &snapshot,
      &["edit", "transaction", "--code", &operations, "--expect-revision", &refreshed],
    ),
    "commit both namespace views",
  );
  for namespace in namespaces {
    assert_eq!(query_ns_view(&snapshot, namespace), query_ns_view(&reference, namespace));
  }
}

fn definition_statuses(report: &serde_json::Value) -> std::collections::BTreeMap<String, String> {
  report["definitions"]
    .as_array()
    .unwrap()
    .iter()
    .map(|item| {
      (
        item["name"].as_str().unwrap().to_owned(),
        item["status"].as_str().unwrap().to_owned(),
      )
    })
    .collect()
}

fn definition_fields(report: &serde_json::Value, name: &str) -> serde_json::Value {
  report["definitions"]
    .as_array()
    .unwrap()
    .iter()
    .find(|item| item["name"] == name)
    .unwrap_or_else(|| panic!("no report entry for {name}: {report}"))["fields"]
    .clone()
}

fn replace_once(text: &str, from: &str, to: &str) -> String {
  assert_eq!(text.matches(from).count(), 1, "expected exactly one `{from}` in:\n{text}");
  text.replacen(from, to, 1)
}

/// Drop one `'name $ %{} 'CodeEntry ...` entry from the `:defs` map of a FileEntry view.
fn remove_definition_entry(view: &str, name: &str) -> String {
  let lines = view.lines().collect::<Vec<_>>();
  let start = lines
    .iter()
    .position(|line| line.starts_with(&format!("    '{name} $ ")))
    .unwrap_or_else(|| panic!("no entry for {name}"));
  let end = lines[start + 1..]
    .iter()
    .position(|line| !line.starts_with("     "))
    .map(|offset| start + 1 + offset)
    .unwrap_or(lines.len());
  let mut kept = lines[..start].to_vec();
  kept.extend_from_slice(&lines[end..]);
  format!("{}\n", kept.join("\n"))
}

/// `query ns --format cirru` prints the stored FileEntry data; writing it back leaves each Snapshot byte-identical.
#[test]
fn query_ns_file_entry_data_writes_back_byte_identically() {
  for (source, namespace) in [
    ("calcit/test.cirru", "app.main"),
    ("calcit/test-def-meta.cirru", "test-def-meta.main"),
    ("calcit/test-types.cirru", "test-types.main"),
    ("calcit/test-struct.cirru", "test-struct.main"),
    // Its stored `ns` form names `test-algebra`; unchanged data is accepted.
    ("calcit/test-algebra.cirru", "test-algebra.main"),
    ("crates/calcit-core/cirru/calcit-core.cirru", "calcit.core"),
  ] {
    let directory = TestDirectory::create();
    let snapshot = directory.snapshot();
    fs::copy(source, &snapshot).unwrap();
    let original = fs::read(&snapshot).unwrap();
    let text = query_ns_view(&snapshot, namespace);
    assert!(
      text.starts_with("%{} 'FileEntry\n"),
      "{namespace} data must be a FileEntry:\n{text}"
    );
    let view = directory.0.join("view.cirru");
    fs::write(&view, &text).unwrap();
    let output = edit_ns_json(&snapshot, namespace, &view, &[]);
    assert_success(&output, &format!("write back {namespace}"));
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["changed"], false, "{namespace}: {report}");
    assert!(
      definition_statuses(&report).values().all(|status| status == "unchanged"),
      "{namespace}: {report}"
    );
    assert_eq!(
      fs::read(&snapshot).unwrap(),
      original,
      "writing back {namespace} changed the Snapshot"
    );
  }

  // For a canonically formatted Snapshot the data is exactly the namespace's slice of the file.
  let formatted_dir = TestDirectory::create();
  let formatted_snapshot = formatted_dir.snapshot();
  fs::copy("calcit/test-def-meta.cirru", &formatted_snapshot).unwrap();
  assert_success(&run_calcit(&formatted_snapshot, &["edit", "format"]), "format test-def-meta.cirru");
  let file = fs::read_to_string(&formatted_snapshot).unwrap();
  let text = query_ns_view(&formatted_snapshot, "test-def-meta.main");
  let indented = text.lines().map(|line| format!("    {line}\n")).collect::<String>();
  assert!(file.contains(&indented), "data is not a slice of the Snapshot:\n{text}");
}

#[test]
fn edit_ns_writes_only_changed_definitions() {
  let directory = TestDirectory::create();
  let snapshot = directory.snapshot();
  fs::copy("calcit/test-def-meta.cirru", &snapshot).unwrap();
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "add-test",
        "test-def-meta.main/reload!",
        "smoke",
        "--input-format",
        "cirru",
        "--code",
        "quote $ assert= 1 1",
      ],
    ),
    "attach a definition test",
  );
  let before = fs::read(&snapshot).unwrap();
  let namespace = "test-def-meta.main";
  let text = query_ns_view(&snapshot, namespace);
  assert!(text.contains("assert= 1 1"), "tests are part of the data:\n{text}");

  // One changed definition: the result equals `edit def --overwrite` of just that definition.
  let edited = replace_once(
    &text,
    ":code $ quote $ defn reload! () &unit",
    ":code $ quote $ defn reload! () (println |reloaded) &unit",
  );
  let view = directory.0.join("view.cirru");
  fs::write(&view, &edited).unwrap();
  let preview = edit_ns_json(&snapshot, namespace, &view, &["--dry-run"]);
  assert_success(&preview, "preview one changed definition");
  let report: serde_json::Value = serde_json::from_slice(&preview.stdout).unwrap();
  assert_eq!(report["changed"], true);
  let statuses = definition_statuses(&report);
  assert_eq!(statuses["reload!"], "changed");
  assert_eq!(definition_fields(&report, "reload!"), serde_json::json!(["code"]));
  assert_eq!(statuses.values().filter(|status| *status != "unchanged").count(), 1, "{report}");
  assert_eq!(fs::read(&snapshot).unwrap(), before, "dry-run must not write");

  let reference = directory.0.join("reference.cirru");
  fs::copy(&snapshot, &reference).unwrap();
  assert_success(
    &run_calcit(
      &reference,
      &[
        "edit",
        "def",
        "test-def-meta.main/reload!",
        "--overwrite",
        "--input-format",
        "cirru",
        "--code",
        "quote $ defn reload! () (println |reloaded) &unit",
      ],
    ),
    "reference single-definition edit",
  );
  let scoped = report["scoped_revision"].as_str().unwrap().to_owned();
  assert!(scoped.starts_with("scope:def:test-def-meta.main/reload!@"), "{scoped}");
  assert_success(
    &edit_ns_json(&snapshot, namespace, &view, &["--expect-revision", &scoped]),
    "apply one changed definition",
  );
  assert_eq!(fs::read(&snapshot).unwrap(), fs::read(&reference).unwrap());
  let reload = query_definition(&snapshot, "test-def-meta.main/reload!");
  assert_eq!(reload["data"]["tests"].as_array().map(Vec::len), Some(1), "{reload}");

  // Every field in the data is authoritative: a doc edit and a new definition.
  let text = query_ns_view(&snapshot, namespace);
  let edited = replace_once(
    &text,
    "(:doc \"|Sample definition for def metadata lookup tests\")",
    "(:doc \"|Updated through namespace data\")",
  );
  let edited = replace_once(
    &edited,
    "  :defs $ {}\n",
    "  :defs $ {}\n    'added-fn $ %{} 'CodeEntry (:doc \"|Added through namespace data\")\n      :code $ quote $ defn added-fn (x) x\n      :examples $ []\n",
  );
  fs::write(&view, &edited).unwrap();
  let output = edit_ns_json(&snapshot, namespace, &view, &[]);
  assert_success(&output, "apply doc change and new definition");
  let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
  let statuses = definition_statuses(&report);
  assert_eq!(statuses["MetaSample"], "changed");
  assert_eq!(definition_fields(&report, "MetaSample"), serde_json::json!(["doc"]));
  assert_eq!(statuses["added-fn"], "added");
  assert_eq!(statuses["main!"], "unchanged");
  let sample = query_definition(&snapshot, "test-def-meta.main/MetaSample");
  assert_eq!(sample["data"]["doc"], "Updated through namespace data");
  let added = query_definition(&snapshot, "test-def-meta.main/added-fn");
  assert_eq!(added["data"]["doc"], "Added through namespace data");
}

#[test]
fn edit_ns_rejects_removal_without_flag_stale_revisions_and_malformed_data() {
  let directory = TestDirectory::create();
  let snapshot = directory.snapshot();
  fs::copy("calcit/test-def-meta.cirru", &snapshot).unwrap();
  let namespace = "test-def-meta.main";
  let before = fs::read(&snapshot).unwrap();
  let text = query_ns_view(&snapshot, namespace);
  let view = directory.0.join("view.cirru");

  let without = remove_definition_entry(&text, "test-missing-doc");
  fs::write(&view, &without).unwrap();
  for extra in [&[][..], &["--dry-run"][..]] {
    let rejected = edit_ns_json(&snapshot, namespace, &view, extra);
    assert!(!rejected.status.success(), "removal without --allow-remove must fail");
    assert!(String::from_utf8_lossy(&rejected.stderr).contains("--allow-remove"));
    assert_eq!(fs::read(&snapshot).unwrap(), before);
  }

  fs::write(&view, &text).unwrap();
  let stale = edit_ns_json(
    &snapshot,
    namespace,
    &view,
    &["--expect-revision", "md5:00000000000000000000000000000000"],
  );
  assert!(!stale.status.success(), "unchanged data still checks the revision");
  let changed = replace_once(
    &text,
    ":code $ quote $ defn reload! () &unit",
    ":code $ quote $ defn reload! () (println |stale) &unit",
  );
  fs::write(&view, &changed).unwrap();
  let stale = edit_ns_json(
    &snapshot,
    namespace,
    &view,
    &["--expect-revision", "md5:00000000000000000000000000000000"],
  );
  assert!(!stale.status.success(), "a stale revision must reject the write");
  assert!(String::from_utf8_lossy(&stale.stderr).contains("revision mismatch"));
  assert_eq!(fs::read(&snapshot).unwrap(), before);

  // Malformed data is rejected before anything is written.
  for (label, data, expected) in [
    ("unparsable EDN", "%{} 'FileEntry (:defs".to_owned(), "Failed to parse"),
    (
      "missing :code",
      replace_once(&changed, ":code $ quote $ defn reload! () (println |stale) &unit\n", ""),
      "reload!",
    ),
    (
      "definition shape",
      replace_once(&changed, "defn reload! () (println |stale)", "defn other-name () (println |stale)"),
      "name mismatch",
    ),
    (
      "renamed ns form",
      replace_once(&changed, "ns test-def-meta.main", "ns test-def-meta.other"),
      "Namespace name mismatch",
    ),
    // The loader ignores unknown fields and collapses duplicate keys; edit ns must not lose data that way.
    (
      "misspelled :tests",
      replace_once(
        &text,
        ":code $ quote $ defn reload! () &unit\n",
        ":code $ quote $ defn reload! () &unit\n      :test $ []\n",
      ),
      "Unknown key `:test` in definition 'test-def-meta.main/reload!'",
    ),
    (
      "misspelled :doc",
      replace_once(&text, "(:doc \"|Reload handler\")", "(:dco \"|Reload handler\")"),
      "Unknown key `:dco` in definition 'test-def-meta.main/reload!'",
    ),
    (
      "duplicate CodeEntry key",
      replace_once(
        &text,
        ":code $ quote $ defn reload! () &unit\n",
        ":code $ quote $ defn reload! () &unit\n      :doc |again\n",
      ),
      "Duplicate key `:doc` in definition 'test-def-meta.main/reload!'",
    ),
    (
      "duplicate definition",
      replace_once(
        &text,
        "  :defs $ {}\n",
        "  :defs $ {}\n    'reload! $ %{} 'CodeEntry (:doc |)\n      :code $ quote $ defn reload! () &unit\n",
      ),
      "Definition 'test-def-meta.main/reload!' appears more than once",
    ),
    (
      "unknown FileEntry key",
      replace_once(&text, "  :defs $ {}\n", "  :def $ {}\n"),
      "Unknown key `:def` in the FileEntry",
    ),
  ] {
    fs::write(&view, &data).unwrap();
    let rejected = edit_ns_json(&snapshot, namespace, &view, &[]);
    assert!(!rejected.status.success(), "{label} must be rejected");
    let stderr = String::from_utf8_lossy(&rejected.stderr);
    assert!(stderr.contains(expected), "{label}: expected `{expected}` in\n{stderr}");
    assert_eq!(fs::read(&snapshot).unwrap(), before, "{label} wrote to the Snapshot");
  }

  fs::write(&view, &without).unwrap();
  let output = edit_ns_json(&snapshot, namespace, &view, &["--allow-remove"]);
  assert_success(&output, "remove with --allow-remove");
  let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
  assert_eq!(definition_statuses(&report)["test-missing-doc"], "removed");
  let removed = run_calcit(
    &snapshot,
    &["query", "def", "test-def-meta.main/test-missing-doc", "--format", "cirru"],
  );
  assert!(!removed.status.success());
}

/// A macro added in the same data is a valid definition head for the other definitions in it.
#[test]
fn edit_ns_accepts_definition_heads_from_macros_in_the_same_data() {
  let directory = TestDirectory::create();
  let snapshot = directory.snapshot();
  fs::copy("calcit/test-def-meta.cirru", &snapshot).unwrap();
  let namespace = "test-def-meta.things";
  assert_success(&run_calcit(&snapshot, &["edit", "add-ns", namespace]), "create empty namespace");
  let entries = "    'defthing $ %{} 'CodeEntry (:doc |)\n      :code $ quote $ defmacro defthing (name value) (quasiquote (def ~name ~value))\n      :examples $ []\n      :schema $ quote $ Macro Syntax Syntax (-> $ Expr Dynamic)\n    'my-thing $ %{} 'CodeEntry (:doc |)\n      :code $ quote $ defthing my-thing 1\n      :examples $ []\n";
  let data = |extra: &str| {
    format!(
      "%{{}} 'FileEntry\n  :defs $ {{}}\n{entries}{extra}  :ns $ %{{}} 'NsEntry (:doc |)\n    :code $ quote $ ns test-def-meta.things\n"
    )
  };
  let view = directory.0.join("view.cirru");
  fs::write(&view, data("")).unwrap();
  let output = edit_ns_json(&snapshot, namespace, &view, &[]);
  assert_success(&output, "write data whose definition uses a macro from the same data");
  let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
  let statuses = definition_statuses(&report);
  assert_eq!(statuses["defthing"], "added");
  assert_eq!(statuses["my-thing"], "added");

  // The same-data lookup does not hide a name mismatch.
  fs::write(
    &view,
    data("    'other-thing $ %{} 'CodeEntry (:doc |)\n      :code $ quote $ defthing wrong-name 2\n      :examples $ []\n"),
  )
  .unwrap();
  let mismatch = edit_ns_json(&snapshot, namespace, &view, &[]);
  assert!(!mismatch.status.success());
  assert!(String::from_utf8_lossy(&mismatch.stderr).contains("name mismatch"));
}

#[test]
fn config_unset_entry_rejects_verification_profile_references_without_writing() {
  let directory = TestDirectory::create();
  let snapshot = prepare_minimal_snapshot(&directory);
  for name in ["used", "unused"] {
    assert_success(
      &run_calcit(&snapshot, &["config", "add-entry", name, "--from", "default"]),
      "create a named verification entry",
    );
  }
  let deletion = "[] $ [] |config |unset |entry |--entry |used";
  let preview = run_calcit(
    &snapshot,
    &["edit", "transaction", "--code", deletion, "--dry-run", "--format", "edn"],
  );
  assert_success(&preview, "preview removal before any profile refers to the entry");
  let cirru_edn::Edn::Map(preview) = cirru_edn::parse(&String::from_utf8(preview.stdout).unwrap()).unwrap() else {
    panic!("transaction preview must be an EDN envelope")
  };
  let cirru_edn::Edn::Str(revision) = preview.get_or_nil("scoped-revision") else {
    panic!("transaction preview must have a scoped revision")
  };
  let data = cirru_edn::parse(&fs::read_to_string(&snapshot).unwrap()).unwrap();
  let mut project = calcit::snapshot::load_snapshot_data(&data, snapshot.to_str().unwrap()).unwrap();
  // There is no profile mutation CLI. Set up only typed host metadata through
  // the real serializer; keep the fixture's source, schemas and tests intact.
  for (name, entries) in [
    ("z-last", vec!["used"]),
    ("a-first", vec!["default", "used"]),
    ("unrelated", vec!["default"]),
  ] {
    project.verification.profiles.insert(
      name.to_owned(),
      calcit::snapshot::VerificationProfile {
        entries: entries.into_iter().map(str::to_owned).collect(),
        checks: vec![calcit::snapshot::VerificationCheckKind::Strict],
        on_failure: calcit::snapshot::VerificationFailurePolicy::Stop,
      },
    );
  }
  calcit::snapshot::save_snapshot_to_file(&snapshot, &project).expect("serialize valid verification metadata");
  let before = fs::read(&snapshot).unwrap();
  assert_success(
    &run_calcit(&snapshot, &["config", "show", "--format", "edn"]),
    "load the profile fixture",
  );
  let operations = "[]\n  [] |config |set |--entry |unused |description |staged-change\n  [] |config |unset |entry |--entry |used";
  for args in [
    vec!["config", "unset", "entry", "--entry", "used"],
    vec!["edit", "transaction", "--code", operations, "--dry-run", "--format", "edn"],
    vec!["edit", "transaction", "--code", operations, "--format", "edn"],
    vec![
      "edit",
      "transaction",
      "--code",
      deletion,
      "--expect-revision",
      &revision,
      "--format",
      "edn",
    ],
  ] {
    let rejected = run_calcit(&snapshot, &args);
    assert!(!rejected.status.success(), "a referenced entry must remain: {args:?}");
    let diagnostic = format!(
      "{}\n{}",
      String::from_utf8_lossy(&rejected.stdout),
      String::from_utf8_lossy(&rejected.stderr)
    );
    assert!(diagnostic.contains("Cannot remove entry 'used'"), "{diagnostic}");
    assert!(
      diagnostic.contains("a-first, z-last"),
      "all referencing profile names must be sorted: {diagnostic}"
    );
    assert_eq!(
      fs::read(&snapshot).unwrap(),
      before,
      "the direct or staged rejection must not write"
    );
    assert_success(
      &run_calcit(&snapshot, &["config", "show", "--format", "edn"]),
      "ordinary CLI recovery must remain available after rejection",
    );
  }
  assert_success(
    &run_calcit(&snapshot, &["config", "unset", "entry", "--entry", "unused"]),
    "profiles referring to other entries must not block removal",
  );
  let after = cirru_edn::parse(&fs::read_to_string(&snapshot).unwrap()).unwrap();
  let after = calcit::snapshot::load_snapshot_data(&after, snapshot.to_str().unwrap()).unwrap();
  assert!(!after.entries.contains_key("unused"));
  assert_eq!(after.entries["used"], project.entries["used"]);
  assert_eq!(after.verification, project.verification, "profiles must not be silently rewritten");
}

#[test]
fn config_unset_entry_is_guarded_atomic_and_preserves_surviving_entries() {
  // Configuration/revision/filesystem behavior needs the existing CLI harness.
  let directory = TestDirectory::create();
  let snapshot = prepare_minimal_snapshot(&directory);
  for name in ["obsolete", "live"] {
    assert_success(
      &run_calcit(&snapshot, &["config", "add-entry", name, "--from", "default"]),
      "create named entry",
    );
  }
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "def",
        "app.main/EntryOp",
        "--input-format",
        "cirru",
        "--code",
        "quote $ defenum EntryOp (:ready)",
      ],
    ),
    "declare a concrete slot binding",
  );
  for name in ["obsolete", "live"] {
    for (feature, policy) in [("js-ffi", "warn"), ("fs", "error")] {
      assert_success(
        &run_calcit(
          &snapshot,
          &["config", "set", "--entry", name, &format!("feature-policy.{feature}"), policy],
        ),
        "populate entry policies",
      );
    }
    for slot in [":op", ":event"] {
      assert_success(
        &run_calcit(&snapshot, &["config", "set-type-slot", "--entry", name, slot, "app.main/EntryOp"]),
        "populate concrete slot metadata",
      );
    }
  }
  assert_success(
    &run_calcit(&snapshot, &["config", "add-module", "--entry", "obsolete", "missing-test-module/"]),
    "retain an unavailable historical dependency",
  );
  let before = fs::read(&snapshot).unwrap();
  let strict_before = run_calcit(&snapshot, &["fix", "--workflow", "strict", "--verify", "--format", "json"]);
  assert!(
    !strict_before.status.success(),
    "the historical module must still block complete strict verification"
  );
  assert!(
    String::from_utf8_lossy(&strict_before.stderr).contains("missing-test-module"),
    "{strict_before:?}"
  );
  assert_eq!(fs::read(&snapshot).unwrap(), before, "strict verification must not mutate source");
  for (args, diagnostic) in [
    (vec!["config", "unset", "entry"], "requires an explicit --entry <name>"),
    (
      vec!["config", "unset", "entry", "--entry", "default"],
      "default entry cannot be removed",
    ),
    (vec!["config", "unset", "entry", "--entry", "missing"], "Entry 'missing' not found"),
  ] {
    let rejected = run_calcit(&snapshot, &args);
    assert!(!rejected.status.success(), "unsafe/missing removal must fail: {args:?}");
    assert!(String::from_utf8_lossy(&rejected.stderr).contains(diagnostic), "{rejected:?}");
    assert_eq!(fs::read(&snapshot).unwrap(), before, "rejected removal wrote: {args:?}");
  }

  let operations = "[] $ [] |config |unset |entry |--entry |obsolete";
  let preview = run_calcit(
    &snapshot,
    &["edit", "transaction", "--code", operations, "--dry-run", "--format", "json"],
  );
  assert_success(&preview, "preview obsolete entry removal without loading its missing module");
  let report: serde_json::Value = serde_json::from_slice(&preview.stdout).unwrap();
  let stale_revision = report["scoped_revision"].as_str().unwrap();
  assert!(stale_revision.starts_with("scope:entry:obsolete@md5:"), "{report}");
  assert!(!stale_revision.contains(','), "only the removed entry should be guarded: {report}");
  for _ in 0..3 {
    let repeat = run_calcit(
      &snapshot,
      &["edit", "transaction", "--code", operations, "--dry-run", "--format", "json"],
    );
    assert_success(&repeat, "repeat the preview in a separate process");
    let repeated: serde_json::Value = serde_json::from_slice(&repeat.stdout).unwrap();
    assert_eq!(
      repeated["scoped_revision"], stale_revision,
      "unchanged metadata must have one stable guard"
    );
  }
  assert_eq!(fs::read(&snapshot).unwrap(), before, "dry-run must not write");

  assert_success(
    &run_calcit(
      &snapshot,
      &["config", "set", "--entry", "obsolete", "description", "changed since preview"],
    ),
    "change the entry after preview",
  );
  let before_stale = fs::read(&snapshot).unwrap();
  let stale = run_calcit(
    &snapshot,
    &["edit", "transaction", "--code", operations, "--expect-revision", stale_revision],
  );
  assert!(!stale.status.success());
  assert!(String::from_utf8_lossy(&stale.stderr).contains("Definition conflict"));
  assert_eq!(fs::read(&snapshot).unwrap(), before_stale);

  let rollback = r#"[["config","unset","entry","--entry","obsolete"],["config","set","--entry","missing","description","invalid"]]"#;
  let failed = run_calcit(&snapshot, &["edit", "transaction", "--code", rollback]);
  assert!(!failed.status.success());
  assert!(String::from_utf8_lossy(&failed.stderr).contains("Entry 'missing' not found"));
  assert_eq!(
    fs::read(&snapshot).unwrap(),
    before_stale,
    "a later failure must restore the removed entry"
  );

  let preview = run_calcit(
    &snapshot,
    &["edit", "transaction", "--code", operations, "--dry-run", "--format", "json"],
  );
  assert_success(&preview, "refresh removal guard");
  let report: serde_json::Value = serde_json::from_slice(&preview.stdout).unwrap();
  let revision = report["scoped_revision"].as_str().unwrap();
  assert_success(
    &run_calcit(
      &snapshot,
      &["config", "set", "--entry", "live", "description", "preserve this unrelated update"],
    ),
    "change a surviving entry",
  );
  let config_before = run_calcit(&snapshot, &["config", "show", "--format", "json"]);
  assert_success(&config_before, "query entries before removal");
  let before: serde_json::Value = serde_json::from_slice(&config_before.stdout).unwrap();
  let surviving = before["data"]["entries"]
    .as_array()
    .unwrap()
    .iter()
    .filter(|entry| entry["name"] != "obsolete")
    .cloned()
    .collect::<Vec<_>>();
  let definition = query_definition(&snapshot, "app.main/main!");
  let enum_definition = query_definition(&snapshot, "app.main/EntryOp");
  assert_success(
    &run_calcit(
      &snapshot,
      &["edit", "transaction", "--code", operations, "--expect-revision", revision],
    ),
    "remove only the guarded entry after an unrelated update",
  );
  let config_after = run_calcit(&snapshot, &["config", "show", "--format", "json"]);
  assert_success(&config_after, "query surviving entries");
  let after: serde_json::Value = serde_json::from_slice(&config_after.stdout).unwrap();
  assert_eq!(after["data"]["entries"], serde_json::json!(surviving));
  assert_eq!(query_definition(&snapshot, "app.main/main!"), definition);
  assert_eq!(query_definition(&snapshot, "app.main/EntryOp"), enum_definition);
  assert_success(&run_calcit(&snapshot, &["--check-only"]), "the default entry still checks");
  assert_success(
    &run_calcit(&snapshot, &["fix", "--workflow", "strict", "--verify", "--format", "json"]),
    "complete strict verification passes with the obsolete entry removed, without changing source tests or types",
  );

  assert_success(
    &run_calcit(&snapshot, &["config", "unset", "entry", "--entry", "live"]),
    "direct removal uses the same safe entry operation",
  );
  let before_repeat = fs::read(&snapshot).unwrap();
  let repeated = run_calcit(&snapshot, &["config", "unset", "entry", "--entry", "live"]);
  assert!(!repeated.status.success());
  assert!(String::from_utf8_lossy(&repeated.stderr).contains("Entry 'live' not found"));
  assert_eq!(fs::read(&snapshot).unwrap(), before_repeat);
}

#[test]
fn config_add_entry_creates_complete_named_entries_through_guarded_transactions() {
  let directory = TestDirectory::create();
  let snapshot = prepare_minimal_snapshot(&directory);
  let original = fs::read(&snapshot).expect("snapshot should read");

  // Invalid creations fail before writing.
  for args in [
    vec!["config", "add-entry", "default", "--from", "default"],
    vec!["config", "add-entry", "demo", "--mode", "js"],
    vec!["config", "add-entry", "demo", "--from", "missing"],
    vec![
      "config",
      "add-entry",
      "demo",
      "--mode",
      "js",
      "--init-fn",
      "app.main/missing",
      "--reload-fn",
      "app.main/reload!",
    ],
    vec![
      "config",
      "add-entry",
      "demo",
      "--mode",
      "lua",
      "--init-fn",
      "app.main/main!",
      "--reload-fn",
      "app.main/reload!",
    ],
  ] {
    let output = run_calcit(&snapshot, &args);
    assert!(!output.status.success(), "invalid add-entry must fail: {args:?}");
    assert_eq!(
      fs::read(&snapshot).expect("snapshot should read"),
      original,
      "failed add-entry wrote: {args:?}"
    );
  }

  let operations = r#"[["config","add-entry","demo","--mode","js","--target","browser","--init-fn","app.main/main!","--reload-fn","app.main/reload!","--description","Demo page"],["config","add-module","--entry","demo","calcit-test/"],["config","set","--entry","demo","feature-policy.js-ffi","warn"]]"#;
  let dry_run = run_calcit(
    &snapshot,
    &["edit", "transaction", "--code", operations, "--dry-run", "--format", "json"],
  );
  assert_success(&dry_run, "dry-run entry creation");
  let report: serde_json::Value = serde_json::from_slice(&dry_run.stdout).expect("transaction JSON");
  assert_eq!(fs::read(&snapshot).expect("snapshot should read"), original, "dry run wrote");
  let revision = report["original_revision"].as_str().expect("revision").to_owned();

  let stale = run_calcit(
    &snapshot,
    &["edit", "transaction", "--code", operations, "--expect-revision", "md5:stale"],
  );
  assert!(!stale.status.success(), "stale revision must be rejected");
  assert_eq!(
    fs::read(&snapshot).expect("snapshot should read"),
    original,
    "stale transaction wrote"
  );

  assert_success(
    &run_calcit(
      &snapshot,
      &["edit", "transaction", "--code", operations, "--expect-revision", &revision],
    ),
    "apply entry creation",
  );
  let show = run_calcit(&snapshot, &["config", "show", "--entry", "demo", "--format", "json"]);
  assert_success(&show, "show new entry");
  let shown: serde_json::Value = serde_json::from_slice(&show.stdout).expect("config JSON");
  let entry = &shown["data"]["entries"][0];
  assert_eq!(entry["name"], "demo");
  assert_eq!(entry["mode"], "js");
  assert_eq!(entry["target"], "browser");
  assert_eq!(entry["init_fn"], "app.main/main!");
  assert_eq!(entry["reload_fn"], "app.main/reload!");
  assert_eq!(entry["description"], "Demo page");
  assert_eq!(entry["modules"], serde_json::json!(["calcit-test/"]));
  assert_eq!(entry["feature_policy"]["dynamic"], "error");
  assert_eq!(entry["feature_policy"]["js-ffi"], "warn");

  assert_success(
    &run_calcit(
      &snapshot,
      &["config", "add-entry", "demo-copy", "--from", "demo", "--mode", "native"],
    ),
    "clone entry",
  );
  let copy = run_calcit(&snapshot, &["config", "show", "--entry", "demo-copy", "--format", "json"]);
  assert_success(&copy, "show cloned entry");
  let copied: serde_json::Value = serde_json::from_slice(&copy.stdout).expect("config JSON");
  assert_eq!(copied["data"]["entries"][0]["mode"], "native");
  assert_eq!(copied["data"]["entries"][0]["modules"], serde_json::json!(["calcit-test/"]));
  assert_eq!(copied["data"]["entries"][0]["feature_policy"]["dynamic"], "error");
  assert_success(
    &run_calcit(
      &snapshot,
      &["config", "add-entry", "plain", "--from", "default", "--description", "Plain copy"],
    ),
    "clone default entry",
  );
  let plain = run_calcit(&snapshot, &["config", "show", "--entry", "plain", "--format", "json"]);
  assert_success(&plain, "show cloned default entry");
  let plain_json: serde_json::Value = serde_json::from_slice(&plain.stdout).expect("config JSON");
  assert!(
    plain_json["data"]["entries"][0]["feature_policy"]["dynamic"].is_null(),
    "cloning an entry without :dynamic should preserve its policy: {plain_json}"
  );
  assert_success(
    &run_calcit(&snapshot, &["--entry", "plain", "--check-only"]),
    "cloned entry runs strict checks",
  );
}

#[test]
fn config_add_entry_defaults_to_dynamic_error_and_blocks_implicit_dynamic() {
  let directory = TestDirectory::create();
  let snapshot = directory.0.join("calcit.cirru");
  let source = r#"{} (:package |app)
  :entries $ {}
    :default $ {} (:mode :native) (:init-fn 'app.clean/main!) (:reload-fn 'app.clean/reload!)
      :modules $ []
  :files $ {}
    |app.clean $ %{} :FileEntry
      :defs $ {}
        |add-one $ %{} :CodeEntry (:doc |) (:examples $ []) (:schema $ quote $ Fn Number (-> Number))
          :code $ quote
            defn add-one (n) (+ n 1)
        |main! $ %{} :CodeEntry (:doc |) (:examples $ []) (:schema $ quote $ Fn (-> Number))
          :code $ quote
            defn main! () (add-one 41)
        |reload! $ %{} :CodeEntry (:doc |) (:examples $ []) (:schema $ quote $ Fn (-> Unit))
          :code $ quote
            defn reload! () &unit
      :ns $ %{} :CodeEntry (:code $ quote $ ns app.clean) (:doc |) (:examples $ []) (:schema nil)
    |app.leaky $ %{} :FileEntry
      :defs $ {}
        |pass-through $ %{} :CodeEntry (:doc |) (:examples $ []) (:schema $ quote $ Fn Dynamic (-> Dynamic))
          :code $ quote
            defn pass-through (x) x
        |main! $ %{} :CodeEntry (:doc |) (:examples $ []) (:schema $ quote $ Fn (-> Dynamic))
          :code $ quote
            defn main! () (pass-through 1)
        |reload! $ %{} :CodeEntry (:doc |) (:examples $ []) (:schema $ quote $ Fn (-> Unit))
          :code $ quote
            defn reload! () &unit
      :ns $ %{} :CodeEntry (:code $ quote $ ns app.leaky) (:doc |) (:examples $ []) (:schema nil)
"#;
  fs::write(&snapshot, source).expect("write snapshot");

  // 1. Fresh entry pointing at clean typed code gets `:feature-policy (:dynamic :error)`
  //    and passes both `--check-only` and `--check-only --static-core`.
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "config",
        "add-entry",
        "strict-clean",
        "--mode",
        "native",
        "--init-fn",
        "app.clean/main!",
        "--reload-fn",
        "app.clean/reload!",
      ],
    ),
    "add fresh clean entry",
  );
  let snapshot_text = fs::read_to_string(&snapshot).expect("read updated snapshot");
  cirru_edn::parse(&snapshot_text).expect("updated snapshot must be valid Cirru EDN");
  let show_clean = run_calcit(&snapshot, &["config", "show", "--entry", "strict-clean", "--format", "json"]);
  assert_success(&show_clean, "show fresh clean entry");
  let clean_json: serde_json::Value = serde_json::from_slice(&show_clean.stdout).expect("config JSON");
  assert_eq!(clean_json["data"]["entries"][0]["feature_policy"]["dynamic"], "error");
  assert_success(
    &run_calcit(&snapshot, &["--entry", "strict-clean", "--check-only"]),
    "clean typed entry should pass default :dynamic :error",
  );
  assert_success(
    &run_calcit(&snapshot, &["--entry", "strict-clean", "--check-only", "--static-core"]),
    "clean typed entry should pass --static-core",
  );

  // 2. Fresh entry pointing at unisolated Dynamic fails with E_DYNAMIC_BOUNDARY_REQUIRED.
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "config",
        "add-entry",
        "strict-leaky",
        "--mode",
        "native",
        "--init-fn",
        "app.leaky/main!",
        "--reload-fn",
        "app.leaky/reload!",
      ],
    ),
    "add fresh leaky entry",
  );
  let leaky_check = run_calcit(&snapshot, &["--entry", "strict-leaky", "--check-only"]);
  assert!(
    !leaky_check.status.success(),
    "fresh entry with unisolated Dynamic must fail under default :dynamic :error"
  );
  let leaky_stderr = String::from_utf8_lossy(&leaky_check.stderr);
  assert!(
    leaky_stderr.contains("E_DYNAMIC_BOUNDARY_REQUIRED"),
    "expected E_DYNAMIC_BOUNDARY_REQUIRED in stderr:\n{leaky_stderr}"
  );

  // 3. Explicitly relaxing the entry policy to `:warn` allows `--check-only` to pass.
  assert_success(
    &run_calcit(
      &snapshot,
      &["config", "set", "--entry", "strict-leaky", "feature-policy.dynamic", "warn"],
    ),
    "relax leaky entry dynamic policy to warn",
  );
  let warn_check = run_calcit(&snapshot, &["--entry", "strict-leaky", "--check-only"]);
  assert_success(&warn_check, "entry relaxed to :dynamic :warn should pass");
}

#[test]
fn config_package_repairs_local_ownership_through_a_guarded_metadata_transaction() {
  // This exercises the CLI/filesystem boundary, not language semantics.
  let directory = TestDirectory::create();
  let snapshot = prepare_minimal_snapshot(&directory);
  let definition = query_definition(&snapshot, "app.main/main!");
  assert_success(
    &run_calcit(&snapshot, &["config", "set", "package", "legacy"]),
    "legacy package fixture",
  );
  let original = fs::read(&snapshot).unwrap();

  let blocked = run_calcit(&snapshot, &["edit", "meta", "app.main/main!", "--doc", "local"]);
  assert!(!blocked.status.success());
  assert!(String::from_utf8_lossy(&blocked.stderr).contains("only namespaces under package 'legacy'"));
  for args in [
    vec!["config", "set", "package", ""],
    vec!["config", "set", "package", "app..main"],
    vec!["config", "set", "package", "app/main"],
    vec!["config", "set", "package", "app main"],
    vec!["config", "set", "--entry", "default", "package", "app"],
  ] {
    assert!(!run_calcit(&snapshot, &args).status.success(), "invalid package: {args:?}");
    assert_eq!(fs::read(&snapshot).unwrap(), original);
  }

  let operations = r#"[["config","set","package","app"]]"#;
  let dry_run = run_calcit(
    &snapshot,
    &["edit", "transaction", "--code", operations, "--dry-run", "--format", "json"],
  );
  assert_success(&dry_run, "preview package repair");
  assert_eq!(fs::read(&snapshot).unwrap(), original);
  let report: serde_json::Value = serde_json::from_slice(&dry_run.stdout).unwrap();
  let revision = report["scoped_revision"].as_str().unwrap();
  assert!(revision.starts_with("scope:project@md5:"), "{revision}");
  assert_success(
    &run_calcit(
      &snapshot,
      &["edit", "transaction", "--code", operations, "--expect-revision", revision],
    ),
    "commit package repair",
  );
  let repaired = query_definition(&snapshot, "app.main/main!");
  assert_eq!(repaired["data"], definition["data"], "metadata repair must not rewrite definitions");
  assert_success(
    &run_calcit(&snapshot, &["edit", "meta", "app.main/main!", "--doc", "local"]),
    "edit recovered local source",
  );
  let dependency = run_calcit(&snapshot, &["edit", "meta", "calcit.core/identity", "--doc", "forbidden"]);
  assert!(!dependency.status.success(), "dependency ownership must remain protected");
  assert!(String::from_utf8_lossy(&dependency.stderr).contains("only namespaces under package 'app'"));
  let stale = run_calcit(
    &snapshot,
    &["edit", "transaction", "--code", operations, "--expect-revision", revision],
  );
  assert!(!stale.status.success(), "old project revision must be rejected");

  let before_rollback = fs::read(&snapshot).unwrap();
  let rollback = run_calcit(
    &snapshot,
    &[
      "edit",
      "transaction",
      "--code",
      r#"[["config","set","package","other"],["config","set","package","bad/name"]]"#,
    ],
  );
  assert!(!rollback.status.success());
  assert_eq!(
    fs::read(&snapshot).unwrap(),
    before_rollback,
    "failed transaction must not commit package changes"
  );
}

#[test]
fn package_metadata_preserves_legacy_file_forms_directly_and_in_transactions() {
  let directory = TestDirectory::create();
  let snapshot = directory.snapshot();
  let source = r#"#! /usr/bin/env calcit
{} (:package |legacy)
  :entries $ {}
    :default $ {} (:mode :native) (:init-fn |app.main/main!) (:reload-fn |app.main/main!)
      :modules $ []
  :files $ {}
    |app.main $ %{} :FileEntry
      :defs $ {}
        |main! $ %{} :CodeEntry
          :code $ quote $ defn main! () &unit
          :schema $ quote $ Fn (-> Dynamic)
      :ns $ %{} :CodeEntry (:code $ quote $ ns app.main)
"#;
  let parse = |content: &str| cirru_edn::parse(content.strip_prefix("#! /usr/bin/env calcit\n").unwrap()).unwrap();
  let original = parse(source);
  for args in [
    vec!["config", "set", "package", "app"],
    vec!["edit", "transaction", "--code", r#"[["config","set","package","app"]]"#],
  ] {
    fs::write(&snapshot, source).unwrap();
    assert_success(&run_calcit(&snapshot, &args), "preserve legacy package fixture");
    let output = fs::read_to_string(&snapshot).unwrap();
    let cirru_edn::Edn::Map(after) = parse(&output) else {
      panic!("root map")
    };
    let cirru_edn::Edn::Map(before) = &original else {
      panic!("root map")
    };
    assert_eq!(after.get_or_nil("files"), before.get_or_nil("files"));
    assert_eq!(after.get_or_nil("package"), cirru_edn::Edn::Str("app".into()));
  }
}

/// Legacy parsing and failure-without-write are CLI host boundaries, not language semantics.
#[test]
fn format_drops_reviewed_fields_across_entries_without_writing_on_failure() {
  let directory = TestDirectory::create();
  let snapshot = directory.snapshot();
  let source = r#"{} (:package |app)
  :configs $ {} (:init-fn |app.main/main!) (:reload-fn |app.main/main!) (:modules $ [])
  :entries $ {}
    |server.prod $ {} (:init-fn |app.main/main!) (:reload-fn |app.main/main!) ('port 6001) (|:port 6002)
    |worker $ {} (:init-fn |app.main/main!) (:reload-fn |app.main/main!) (:storage-key |worker.cirru)
  :files $ {}
"#;
  fs::write(&snapshot, source).unwrap();
  let rejected = run_calcit(&snapshot, &["edit", "format"]);
  assert!(!rejected.status.success());
  let error = String::from_utf8_lossy(&rejected.stderr);
  for diagnostic in [
    "entries.server.prod: unknown field `:port`",
    "entries.worker: unknown field `:storage-key`",
  ] {
    assert!(error.contains(diagnostic), "{error}");
  }
  assert!(
    error.contains(
      "`calcit <snapshot> edit format --drop-legacy-entry-field server.prod.port --drop-legacy-entry-field worker.storage-key`"
    ),
    "{error}"
  );
  assert_eq!(fs::read_to_string(&snapshot).unwrap(), source);
  for (flags, reason) in [
    (vec!["server.prod.port"], "entries.worker: unknown field `:storage-key`"),
    (vec!["server.prod.port", "worker.missing"], "entry `worker` has no `:missing` field"),
    (vec!["server.prod.:mode"], "is a current entry field"),
    (vec![".port"], "neither part may be empty"),
    (vec!["server.prod."], "neither part may be empty"),
  ] {
    let mut args = vec!["edit", "format"];
    for flag in flags {
      args.extend(["--drop-legacy-entry-field", flag]);
    }
    let rejected = run_calcit(&snapshot, &args);
    assert!(!rejected.status.success(), "{args:?}");
    let diagnostic = String::from_utf8_lossy(&rejected.stderr);
    assert!(diagnostic.contains(reason), "{args:?}: expected {reason}; got {diagnostic}");
    assert_eq!(
      fs::read_to_string(&snapshot).unwrap(),
      source,
      "{args:?}: preserve every original byte"
    );
  }
  let formatted = run_calcit(
    &snapshot,
    &[
      "edit",
      "format",
      "--drop-legacy-entry-field",
      "server.prod.port",
      "--drop-legacy-entry-field",
      "worker.storage-key",
    ],
  );
  assert_success(&formatted, "format every reviewed field");
  let report = String::from_utf8_lossy(&formatted.stdout);
  let mut reported = report
    .lines()
    .filter_map(|line| line.split_once("Dropped legacy entry field ").map(|(_, field_value)| field_value))
    .collect::<Vec<_>>();
  reported.sort();
  assert_eq!(
    reported,
    vec![
      "`server.prod.port`: do 6001",
      "`server.prod.port`: do 6002",
      "`worker.storage-key`: do |worker.cirru",
    ],
    "every original value must remain associated with its field"
  );
  let parsed = cirru_edn::parse(&fs::read_to_string(&snapshot).unwrap()).unwrap();
  let loaded = calcit::snapshot::load_snapshot_data(&parsed, snapshot.to_str().unwrap()).unwrap();
  for entry in ["default", "server.prod", "worker"] {
    assert_eq!(loaded.entries[entry].init_fn, "app.main/main!");
  }
  let before = fs::read(&snapshot).unwrap();
  assert_success(&run_calcit(&snapshot, &["edit", "format"]), "idempotent canonical format");
  assert_eq!(fs::read(&snapshot).unwrap(), before);
}

/// Source repair and atomic persistence are CLI host boundaries, not language tests.
#[test]
fn legacy_macro_schema_repair_keeps_namespace_and_runtime_guards() {
  let directory = TestDirectory::create();
  let snapshot = directory.snapshot();
  let source = r#"{} (:package |legacy)
  :entries $ {}
    :default $ {} (:mode :native) (:init-fn |app.main/main!) (:reload-fn |app.main/main!)
      :modules $ []
  :files $ {}
    |app.main $ %{} :FileEntry
      :defs $ {}
        |main! $ %{} :CodeEntry
          :code $ quote $ defn main! () (forty-two)
          :schema $ quote $ Fn (-> Number)
        |forty-two $ %{} :CodeEntry
          :code $ quote $ defmacro forty-two () (quote 42)
          :schema $ quote $ Fn (-> Dynamic)
      :ns $ %{} :CodeEntry (:code $ quote $ ns app.main)
"#;
  fs::write(&snapshot, source).unwrap();
  let contract = "quote $ Macro (-> $ Expr Number)";
  let denied = run_calcit(&snapshot, &["edit", "schema", "app.main/forty-two", "--code", contract]);
  assert!(!denied.status.success());
  assert!(String::from_utf8_lossy(&denied.stderr).contains("only namespaces under package"));
  assert_eq!(fs::read_to_string(&snapshot).unwrap(), source);
  assert!(!run_calcit(&snapshot, &["--check-only"]).status.success());

  let operations = serde_json::to_string(&vec![
    vec!["config", "set", "package", "app"],
    vec!["edit", "schema", "app.main/forty-two", "--code", contract],
  ])
  .unwrap();
  let scope = transaction_scope(&snapshot, &operations);
  assert_eq!(fs::read_to_string(&snapshot).unwrap(), source, "preview must not write");
  assert_success(
    &run_calcit(
      &snapshot,
      &["edit", "transaction", "--expect-revision", &scope, "--code", &operations],
    ),
    "guarded macro/package repair",
  );
  let after = fs::read_to_string(&snapshot).unwrap();
  let before_edn = cirru_edn::parse(source).unwrap();
  let after_edn = cirru_edn::parse(&after).unwrap();
  let original = calcit::snapshot::load_snapshot_data_for_metadata(&before_edn, snapshot.to_str().unwrap(), None).unwrap();
  let repaired = calcit::snapshot::load_snapshot_data(&after_edn, snapshot.to_str().unwrap()).unwrap();
  assert_eq!(original.files["app.main"].defs["main!"], repaired.files["app.main"].defs["main!"]);
  assert_eq!(
    original.files["app.main"].defs["forty-two"].code,
    repaired.files["app.main"].defs["forty-two"].code
  );
  assert_success(&run_calcit(&snapshot, &["--check-only"]), "repaired macro runtime gate");

  let invalid = run_calcit(&snapshot, &["edit", "schema", "app.main/forty-two", "--clear"]);
  assert!(!invalid.status.success(), "explicit macro edits must not remove its contract");
  assert_eq!(fs::read_to_string(&snapshot).unwrap(), after);
  fs::write(&snapshot, source).unwrap();
  let incomplete = run_calcit(
    &snapshot,
    &["edit", "transaction", "--code", r#"[["config","set","package","app"]]"#],
  );
  assert!(!incomplete.status.success(), "a transaction must finish with valid macro contracts");
  assert_eq!(fs::read_to_string(&snapshot).unwrap(), source);
}

fn transaction_scope(snapshot: &Path, operations: &str) -> String {
  let dry_run = run_calcit(
    snapshot,
    &["edit", "transaction", "--dry-run", "--format", "json", "--code", operations],
  );
  assert_success(&dry_run, "transaction dry-run");
  let report: serde_json::Value = serde_json::from_slice(&dry_run.stdout).expect("transaction JSON");
  report["scoped_revision"].as_str().expect("scoped revision").to_owned()
}

#[test]
fn union_alias_patterns_reject_other_definitions_and_duplicate_members() {
  // Rejected programs cannot execute attached tests. Keep the positive
  // Struct/Enum alias contract in test-union.cirru for native/JS replay.
  let directory = TestDirectory::create();
  let snapshot = prepare_minimal_snapshot(&directory);
  let operations = serde_json::json!([
    ["config", "set", "target", "native"],
    ["edit", "add-ns", "app.real"],
    ["edit", "add-ns", "app.imported"],
    ["edit", "def", "app.real/Other", "--code", "quote $ defstruct Other (:value String)"],
    [
      "edit",
      "def",
      "app.imported/Other",
      "--code",
      "quote $ defstruct Other (:value String)"
    ],
    [
      "edit",
      "add-import",
      "app.main",
      "--input-format",
      "cirru",
      "--code",
      "quote $ app.imported :as app.real"
    ],
    [
      "edit",
      "def",
      "app.main/QualifiedInput",
      "--code",
      "quote $ defunion QualifiedInput String app.real/Other"
    ],
    [
      "edit",
      "def",
      "app.main/read-qualified",
      "--code",
      "quote $ defn read-qualified (value) $ match value ((String text) text) ((app.real/Other item) (:value item))"
    ],
    [
      "edit",
      "schema",
      "app.main/read-qualified",
      "--code",
      "quote $ Fn app.main/QualifiedInput (-> String)"
    ],
    ["edit", "def", "app.main/Base", "--code", "quote $ defstruct Base (:value String)"],
    ["edit", "def", "app.main/String", "--code", "quote $ def String Base"],
    ["edit", "def", "app.main/Other", "--code", "quote $ defstruct Other (:value String)"],
    ["edit", "def", "app.main/Alias", "--code", "quote $ def Alias Base"],
    ["edit", "def", "app.main/OtherAlias", "--code", "quote $ def OtherAlias Other"],
    ["edit", "def", "app.main/Input", "--code", "quote $ defunion Input Base String"],
    [
      "edit",
      "def",
      "app.main/read-input",
      "--code",
      "quote $ defn read-input (value) $ match value ((String text) text) ((Alias item) (:value item))"
    ],
    [
      "edit",
      "schema",
      "app.main/read-input",
      "--code",
      "quote $ Fn app.main/Input (-> String)"
    ]
  ])
  .to_string();
  let revision = transaction_scope(&snapshot, &operations);
  assert_success(
    &run_calcit(
      &snapshot,
      &["edit", "transaction", "--code", &operations, "--expect-revision", &revision],
    ),
    "prepare nominal alias fixture",
  );
  assert_success(
    &run_calcit(&snapshot, &["--check-only", "--ns", "app.main"]),
    "the actual member alias must check",
  );
  for (target, body, expected) in [
    (
      "app.main/read-input",
      "quote $ match value ((String text) text) ((OtherAlias item) (:value item))",
      "not a member",
    ),
    (
      "app.main/read-input",
      "quote $ match value ((String text) text) ((Base item) (:value item)) ((Alias item) (:value item))",
      "duplicate branch",
    ),
    (
      "app.main/read-qualified",
      "quote $ match value ((String text) text) ((app.imported/Other item) (:value item))",
      "not a member",
    ),
  ] {
    assert_success(
      &run_calcit(&snapshot, &["tree", "replace", target, "--path", "@3", "--code", body]),
      "replace only the rejected match body",
    );
    let output = run_calcit(&snapshot, &["--check-only", "--ns", "app.main", "--format", "json"]);
    assert!(!output.status.success(), "invalid nominal pattern must be rejected");
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).expect("public check JSON");
    assert!(
      report["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .any(|diagnostic| { diagnostic["code"] == "E_MATCH_SHAPE" && diagnostic["message"].as_str().unwrap().contains(expected) }),
      "expected nominal-pattern diagnostic: {report}"
    );
  }
}

/// Transactions on different definitions commit in either order with scoped revisions.
#[test]
fn scoped_revisions_let_transactions_on_different_definitions_commit_independently() {
  let directory = TestDirectory::create();
  let snapshot = prepare_minimal_snapshot(&directory);
  let edit = |name: &str, value: &str| {
    format!(r#"[["edit","def","app.main/{name}","--overwrite","--input-format","cirru","--code","quote $ defn {name} () {value}"]]"#)
  };
  for name in ["first", "second"] {
    assert_success(
      &run_calcit(
        &snapshot,
        &[
          "edit",
          "def",
          &format!("app.main/{name}"),
          "--input-format",
          "cirru",
          "--code",
          &format!("quote $ defn {name} () 0"),
        ],
      ),
      "create definition",
    );
  }
  let first = transaction_scope(&snapshot, &edit("first", "1"));
  let second = transaction_scope(&snapshot, &edit("second", "2"));
  assert_eq!(first.matches('@').count(), 1, "scope covers only the touched definition: {first}");
  assert!(first.starts_with("scope:def:app.main/first@md5:"), "{first}");

  assert_success(
    &run_calcit(
      &snapshot,
      &["edit", "transaction", "--expect-revision", &second, "--code", &edit("second", "2")],
    ),
    "commit second",
  );
  assert_success(
    &run_calcit(
      &snapshot,
      &["edit", "transaction", "--expect-revision", &first, "--code", &edit("first", "1")],
    ),
    "commit first after an unrelated commit",
  );

  // The same definition changed since the preview: the later commit gets a conflict naming it.
  let stale = run_calcit(
    &snapshot,
    &["edit", "transaction", "--expect-revision", &first, "--code", &edit("first", "3")],
  );
  assert!(!stale.status.success());
  let stderr = String::from_utf8_lossy(&stale.stderr);
  assert!(stderr.contains("Definition conflict: def:app.main/first"), "{stderr}");

  // A scope cannot be widened by different operations.
  let widened = run_calcit(
    &snapshot,
    &[
      "edit",
      "transaction",
      "--expect-revision",
      &transaction_scope(&snapshot, &edit("first", "4")),
      "--code",
      &edit("second", "4"),
    ],
  );
  assert!(!widened.status.success());
  assert!(String::from_utf8_lossy(&widened.stderr).contains("def:app.main/second"));

  // Whole-Snapshot revisions keep working.
  let dry_run = run_calcit(
    &snapshot,
    &[
      "edit",
      "transaction",
      "--dry-run",
      "--format",
      "json",
      "--code",
      &edit("first", "5"),
    ],
  );
  let report: serde_json::Value = serde_json::from_slice(&dry_run.stdout).unwrap();
  let revision = report["original_revision"].as_str().unwrap();
  assert_success(
    &run_calcit(
      &snapshot,
      &["edit", "transaction", "--expect-revision", revision, "--code", &edit("first", "5")],
    ),
    "full revision",
  );
}

fn git(directory: &Path, args: &[&str]) -> Output {
  Command::new("git")
    .arg("-C")
    .arg(directory)
    .args(["-c", "user.name=calcit", "-c", "user.email=calcit@example.com"])
    .args(args)
    .output()
    .expect("git should run")
}

/// The Git merge driver merges per definition and reports same-definition conflicts.
#[test]
fn merge_driver_merges_definitions_and_reports_same_definition_conflicts() {
  let directory = TestDirectory::create();
  let snapshot = prepare_minimal_snapshot(&directory);
  assert_success(&run_calcit(&snapshot, &["edit", "format"]), "canonical base");
  let canonical = fs::read(&snapshot).unwrap();

  // Merging identical versions keeps the canonical bytes.
  let copy = directory.0.join("copy.cirru");
  fs::copy(&snapshot, &copy).unwrap();
  let copy_arg = copy.to_str().unwrap();
  assert_success(
    &run_calcit(&snapshot, &["edit", "merge", "--base", copy_arg, "--theirs", copy_arg]),
    "no-op merge",
  );
  assert_eq!(fs::read(&snapshot).unwrap(), canonical, "no-op merge must keep the Snapshot bytes");

  let root = &directory.0;
  assert!(git(root, &["init", "-q", "-b", "main"]).status.success());
  fs::write(root.join(".gitattributes"), "calcit.cirru merge=calcit\n").unwrap();
  let driver = format!(
    "{} --tips-level none %A edit merge --base %O --theirs %B",
    env!("CARGO_BIN_EXE_calcit")
  );
  assert!(git(root, &["config", "merge.calcit.driver", &driver]).status.success());
  assert!(git(root, &["add", "calcit.cirru", ".gitattributes"]).status.success());
  assert!(git(root, &["commit", "-qm", "base"]).status.success());

  let add = |name: &str, value: &str| {
    assert_success(
      &run_calcit(
        &snapshot,
        &[
          "edit",
          "def",
          &format!("app.main/{name}"),
          "--overwrite",
          "--input-format",
          "cirru",
          "--code",
          &format!("quote $ defn {name} () {value}"),
        ],
      ),
      "edit definition",
    );
  };
  // Both branches add a definition at the same text position, which plain Git reports as a conflict.
  assert!(git(root, &["switch", "-qc", "other"]).status.success());
  add("added-b", "2");
  assert!(git(root, &["commit", "-qam", "other"]).status.success());
  assert!(git(root, &["switch", "-q", "main"]).status.success());
  add("added-a", "1");
  assert!(git(root, &["commit", "-qam", "mine"]).status.success());
  let merged = git(root, &["merge", "--no-edit", "other"]);
  assert!(merged.status.success(), "{}", String::from_utf8_lossy(&merged.stderr));
  for name in ["added-a", "added-b"] {
    query_definition(&snapshot, &format!("app.main/{name}"));
  }
  assert_success(&run_calcit(&snapshot, &["edit", "format"]), "merged result is canonical");

  // Both branches change the same definition: Git stops with a definition-level conflict.
  assert!(git(root, &["switch", "-qc", "conflict"]).status.success());
  add("added-a", "30");
  assert!(git(root, &["commit", "-qam", "theirs"]).status.success());
  assert!(git(root, &["switch", "-q", "main"]).status.success());
  add("added-a", "10");
  assert!(git(root, &["commit", "-qam", "ours"]).status.success());
  let conflict = git(root, &["merge", "--no-edit", "conflict"]);
  assert!(!conflict.status.success(), "same-definition edits must conflict");
  let report = format!(
    "{}{}",
    String::from_utf8_lossy(&conflict.stdout),
    String::from_utf8_lossy(&conflict.stderr)
  );
  assert!(report.contains("def:app.main/added-a"), "{report}");
  let code = query_definition(&snapshot, "app.main/added-a")["data"]["code"].clone();
  assert_eq!(code[3], "10", "the conflicted file keeps our version");
}

/// A namespace deletion conflicts with surviving definitions, but an unchanged namespace can be removed.
#[test]
fn merge_driver_reports_namespace_deletion_conflicts() {
  for change in ["added", "changed", "unchanged"] {
    let directory = TestDirectory::create();
    let snapshot = prepare_minimal_snapshot(&directory);
    assert_success(&run_calcit(&snapshot, &["edit", "add-ns", "app.extra"]), "add namespace");
    let define = |target: &str, code: &str| {
      assert_success(
        &run_calcit(
          &snapshot,
          &["edit", "def", target, "--overwrite", "--input-format", "cirru", "--code", code],
        ),
        "edit definition",
      );
    };
    define("app.extra/original", "quote $ defn original () 1");
    let root = &directory.0;
    assert!(git(root, &["init", "-q", "-b", "main"]).status.success());
    fs::write(root.join(".gitattributes"), "calcit.cirru merge=calcit\n").unwrap();
    let driver = format!(
      "{} --tips-level none %A edit merge --base %O --theirs %B",
      env!("CARGO_BIN_EXE_calcit")
    );
    assert!(git(root, &["config", "merge.calcit.driver", &driver]).status.success());
    assert!(git(root, &["add", "calcit.cirru", ".gitattributes"]).status.success());
    assert!(git(root, &["commit", "-qm", "base"]).status.success());
    assert!(git(root, &["switch", "-qc", "delete-namespace"]).status.success());
    assert_success(&run_calcit(&snapshot, &["edit", "rm-ns", "app.extra"]), "delete namespace");
    assert!(git(root, &["commit", "-qam", "remove namespace"]).status.success());
    assert!(git(root, &["switch", "-q", "main"]).status.success());
    // Make both branches diverge even when this namespace is unchanged.
    define("app.main/independent", "quote $ defn independent () 3");
    match change {
      "added" => define("app.extra/added", "quote $ defn added () 2"),
      "changed" => define("app.extra/original", "quote $ defn original () 2"),
      _ => {}
    }
    assert!(git(root, &["commit", "-qam", "ours"]).status.success());
    let merged = git(root, &["merge", "--no-edit", "delete-namespace"]);
    let report = format!(
      "{}{}",
      String::from_utf8_lossy(&merged.stdout),
      String::from_utf8_lossy(&merged.stderr)
    );
    query_definition(&snapshot, "app.main/independent");
    if change == "unchanged" {
      assert!(merged.status.success(), "unchanged namespace must be removable: {report}");
      assert!(!run_calcit(&snapshot, &["query", "ns", "app.extra"]).status.success());
    } else {
      assert!(
        !merged.status.success(),
        "namespace deletion must conflict with {change} definitions: {report}"
      );
      assert!(report.contains("ns:app.extra"), "namespace conflict must be reported: {report}");
      let target = if change == "added" {
        "app.extra/added"
      } else {
        "app.extra/original"
      };
      assert_eq!(query_definition(&snapshot, target)["data"]["code"][3], "2");
      if change == "changed" {
        assert!(
          report.contains("def:app.extra/original"),
          "definition conflict must remain visible: {report}"
        );
      }
      let unmerged = git(root, &["diff", "--name-only", "--diff-filter=U"]);
      assert_eq!(String::from_utf8_lossy(&unmerged.stdout).trim(), "calcit.cirru");
    }
  }
}

/// Positional `calcit edit merge <base> <ours> <theirs> [--output <path>] [--format edn|json]`
/// supports clean merges, `--output`, fail-closed conflict reporting, and historical baselines.
#[test]
fn edit_merge_positional_output_formats_fail_closed_and_historical_baseline() {
  let directory = TestDirectory::create();
  let base = directory.0.join("base.cirru");
  let ours = directory.0.join("ours.cirru");
  let theirs = directory.0.join("theirs.cirru");
  let merged_out = directory.0.join("merged.cirru");

  let seed = prepare_minimal_snapshot(&directory);
  assert_success(&run_calcit(&seed, &["edit", "format"]), "format seed");
  fs::copy(&seed, &base).unwrap();
  fs::copy(&seed, &ours).unwrap();
  fs::copy(&seed, &theirs).unwrap();

  // Add disjoint definitions and disjoint `:require` rules on each side.
  assert_success(&run_calcit(&ours, &["edit", "add-ns", "app.alpha"]), "add app.alpha");
  assert_success(
    &run_calcit(
      &ours,
      &[
        "edit",
        "add-import",
        "app.main",
        "--input-format",
        "cirru",
        "--code",
        "quote $ app.alpha :as alpha",
      ],
    ),
    "add ours import",
  );
  assert_success(
    &run_calcit(
      &ours,
      &[
        "edit",
        "def",
        "app.main/from-ours",
        "--overwrite",
        "--input-format",
        "cirru",
        "--code",
        "quote $ defn from-ours () 1",
      ],
    ),
    "add ours def",
  );

  assert_success(&run_calcit(&theirs, &["edit", "add-ns", "app.beta"]), "add app.beta");
  assert_success(
    &run_calcit(
      &theirs,
      &[
        "edit",
        "add-import",
        "app.main",
        "--input-format",
        "cirru",
        "--code",
        "quote $ app.beta :as beta",
      ],
    ),
    "add theirs import",
  );
  assert_success(
    &run_calcit(
      &theirs,
      &[
        "edit",
        "def",
        "app.main/from-theirs",
        "--overwrite",
        "--input-format",
        "cirru",
        "--code",
        "quote $ defn from-theirs () 2",
      ],
    ),
    "add theirs def",
  );

  let ours_before = fs::read(&ours).unwrap();
  let run_positional = |args: &[&str]| {
    Command::new(env!("CARGO_BIN_EXE_calcit"))
      .current_dir(&directory.0)
      .arg("--tips-level")
      .arg("none")
      .args(args)
      .output()
      .expect("calcit edit merge should run")
  };

  // Merge to explicit `--output` leaving `<ours>` untouched.
  let out_res = run_positional(&[
    "edit",
    "merge",
    base.to_str().unwrap(),
    ours.to_str().unwrap(),
    theirs.to_str().unwrap(),
    "--output",
    merged_out.to_str().unwrap(),
    "--format",
    "json",
  ]);
  assert_success(&out_res, "positional merge with --output");
  assert_eq!(fs::read(&ours).unwrap(), ours_before, "`--output` must not touch `<ours>`");
  let report: serde_json::Value =
    serde_json::from_slice(&out_res.stdout).expect("merge --format json must emit a single JSON document");
  assert_eq!(report["ok"], true);
  assert_eq!(report["status"], "merged");
  assert_eq!(report["written"], true);
  assert_eq!(report["conflict_count"], 0);
  query_definition(&merged_out, "app.main/from-ours");
  query_definition(&merged_out, "app.main/from-theirs");
  let merged_text = fs::read_to_string(&merged_out).unwrap();
  assert!(merged_text.contains("app.alpha :as alpha"), "{merged_text}");
  assert!(merged_text.contains("app.beta :as beta"), "{merged_text}");

  // Conflict must be fail-closed: `<ours>` stays byte-for-byte intact and `--format edn` / `--format json` report exact conflict.
  assert_success(
    &run_calcit(
      &ours,
      &[
        "edit",
        "def",
        "app.main/main!",
        "--overwrite",
        "--input-format",
        "cirru",
        "--code",
        "quote $ defn main! () (println |ours)",
      ],
    ),
    "edit main! in ours",
  );
  assert_success(
    &run_calcit(
      &theirs,
      &[
        "edit",
        "def",
        "app.main/main!",
        "--overwrite",
        "--input-format",
        "cirru",
        "--code",
        "quote $ defn main! () (println |theirs)",
      ],
    ),
    "edit main! in theirs",
  );
  let ours_before_conflict = fs::read(&ours).unwrap();
  let conflict_json = run_positional(&[
    "edit",
    "merge",
    base.to_str().unwrap(),
    ours.to_str().unwrap(),
    theirs.to_str().unwrap(),
    "--format",
    "json",
  ]);
  assert!(!conflict_json.status.success(), "conflicting merge must exit non-zero");
  assert_eq!(
    fs::read(&ours).unwrap(),
    ours_before_conflict,
    "fail-closed conflict must leave `<ours>` untouched"
  );
  assert!(
    !String::from_utf8_lossy(&ours_before_conflict).contains("<<<<<<<"),
    "no text conflict markers may ever be written"
  );
  let conflict_payload: serde_json::Value =
    serde_json::from_slice(&conflict_json.stdout).expect("conflict --format json must be valid JSON");
  assert_eq!(conflict_payload["ok"], false);
  assert_eq!(conflict_payload["status"], "conflict");
  assert_eq!(conflict_payload["written"], false);
  assert_eq!(conflict_payload["conflict_count"], 1);
  assert_eq!(conflict_payload["conflicts"][0]["unit"], "def:app.main/main!");

  let conflict_edn = run_positional(&[
    "edit",
    "merge",
    base.to_str().unwrap(),
    ours.to_str().unwrap(),
    theirs.to_str().unwrap(),
    "--format",
    "edn",
  ]);
  assert!(!conflict_edn.status.success(), "conflicting merge --format edn must exit non-zero");
  let edn_stdout = String::from_utf8_lossy(&conflict_edn.stdout);
  let parsed_edn = cirru_edn::parse(&edn_stdout).expect("conflict --format edn must be a single parseable EDN document");
  assert!(edn_stdout.contains("def:app.main/main!"), "{parsed_edn:?}");

  // Historical baseline with legacy `[]` `:require` syntax merges cleanly with canonical branches.
  let legacy_base = directory.0.join("legacy-base.cirru");
  let legacy_content = fs::read_to_string(&base)
    .unwrap()
    .replace("(ns app.main)", "(ns app.main (:require ([] app.util :refer ([] u1))))");
  fs::write(&legacy_base, &legacy_content).unwrap();
  let canon_ours = directory.0.join("canon-ours.cirru");
  let canon_theirs = directory.0.join("canon-theirs.cirru");
  let canon_base_content = fs::read_to_string(&base)
    .unwrap()
    .replace("(ns app.main)", "(ns app.main (:require (app.util :refer (u1))))");
  fs::write(&canon_ours, &canon_base_content).unwrap();
  fs::write(&canon_theirs, &canon_base_content).unwrap();
  assert_success(
    &run_calcit(
      &canon_ours,
      &[
        "edit",
        "def",
        "app.main/only-ours",
        "--overwrite",
        "--input-format",
        "cirru",
        "--code",
        "quote $ defn only-ours () 7",
      ],
    ),
    "add only-ours",
  );
  assert_success(
    &run_calcit(
      &canon_theirs,
      &[
        "edit",
        "def",
        "app.main/only-theirs",
        "--overwrite",
        "--input-format",
        "cirru",
        "--code",
        "quote $ defn only-theirs () 8",
      ],
    ),
    "add only-theirs",
  );
  let hist_merge = run_positional(&[
    "edit",
    "merge",
    legacy_base.to_str().unwrap(),
    canon_ours.to_str().unwrap(),
    canon_theirs.to_str().unwrap(),
  ]);
  assert_success(&hist_merge, "historical legacy-require baseline must merge cleanly");
  query_definition(&canon_ours, "app.main/only-ours");
  query_definition(&canon_ours, "app.main/only-theirs");
}

/// `calcit edit merge --setup-git` configures repo-local `.git/config` and `.gitattributes`
/// idempotently without touching global Git config, and enables automatic Git 3-way AST merges.
#[test]
fn edit_merge_setup_git_configures_repo_local_driver_and_merges() {
  let directory = TestDirectory::create();
  let root = &directory.0;
  let snapshot = prepare_minimal_snapshot(&directory);
  assert_success(&run_calcit(&snapshot, &["edit", "format"]), "format base");

  assert!(git(root, &["init", "-q", "-b", "main"]).status.success());

  let setup1 = Command::new(env!("CARGO_BIN_EXE_calcit"))
    .current_dir(root)
    .args(["--tips-level", "none", "edit", "merge", "--setup-git", "--format", "json"])
    .output()
    .expect("setup-git should run");
  assert_success(&setup1, "first --setup-git");
  let payload1: serde_json::Value = serde_json::from_slice(&setup1.stdout).expect("setup-git JSON");
  assert_eq!(payload1["ok"], true);
  assert_eq!(payload1["driver_name"], "calcit-snapshot");
  assert_eq!(payload1["driver_command"], "calcit edit merge %O %A %B");
  assert_eq!(payload1["git_config_scope"], "local");
  assert_eq!(payload1["gitattributes_status"], "created");

  let attrs = fs::read_to_string(root.join(".gitattributes")).unwrap();
  assert_eq!(attrs, "calcit.cirru merge=calcit-snapshot\n");
  let driver_cfg = git(root, &["config", "--local", "--get", "merge.calcit-snapshot.driver"]);
  assert!(driver_cfg.status.success());
  assert_eq!(String::from_utf8_lossy(&driver_cfg.stdout).trim(), "calcit edit merge %O %A %B");

  // Re-running is idempotent.
  let setup2 = Command::new(env!("CARGO_BIN_EXE_calcit"))
    .current_dir(root)
    .args(["--tips-level", "none", "edit", "merge", "--setup-git", "--format", "json"])
    .output()
    .expect("second setup-git should run");
  assert_success(&setup2, "second --setup-git");
  let payload2: serde_json::Value = serde_json::from_slice(&setup2.stdout).expect("second setup-git JSON");
  assert_eq!(payload2["gitattributes_status"], "unchanged");

  // Override driver path to the test binary (since `calcit` may not be in PATH during `cargo test`)
  // while keeping the exact positional `%O %A %B` invocation contract.
  let test_driver = format!("{} --tips-level none edit merge %O %A %B", env!("CARGO_BIN_EXE_calcit"));
  assert!(
    git(root, &["config", "--local", "merge.calcit-snapshot.driver", &test_driver])
      .status
      .success()
  );

  assert!(git(root, &["add", "calcit.cirru", ".gitattributes"]).status.success());
  assert!(git(root, &["commit", "-qm", "base"]).status.success());

  assert!(git(root, &["switch", "-qc", "branch-b"]).status.success());
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "def",
        "app.main/from-b",
        "--overwrite",
        "--input-format",
        "cirru",
        "--code",
        "quote $ defn from-b () 20",
      ],
    ),
    "add from-b",
  );
  assert!(git(root, &["commit", "-qam", "branch-b"]).status.success());

  assert!(git(root, &["switch", "-q", "main"]).status.success());
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "def",
        "app.main/from-a",
        "--overwrite",
        "--input-format",
        "cirru",
        "--code",
        "quote $ defn from-a () 10",
      ],
    ),
    "add from-a",
  );
  assert!(git(root, &["commit", "-qam", "branch-a"]).status.success());

  let merged = git(root, &["merge", "--no-edit", "branch-b"]);
  assert!(merged.status.success(), "{}", String::from_utf8_lossy(&merged.stderr));
  query_definition(&snapshot, "app.main/from-a");
  query_definition(&snapshot, "app.main/from-b");
}

#[test]
fn edit_meta_updates_doc_tags_examples_and_tests_with_guards_and_formats() {
  let directory = TestDirectory::create();
  let snapshot = prepare_minimal_snapshot(&directory);

  assert_success(
    &run_calcit(
      &snapshot,
      &["edit", "add-test", "app.main/main!", "smoke", "--code", "quote $ assert= 1 1"],
    ),
    "seed test for edit meta",
  );
  let before = fs::read(&snapshot).unwrap();

  let preview = run_calcit(
    &snapshot,
    &[
      "edit",
      "meta",
      "app.main/main!",
      "--doc",
      "Preview doc",
      "--tags",
      "public,macro",
      "--add-example",
      "--code",
      "quote $ main!",
      "--dry-run",
      "--format",
      "json",
    ],
  );
  assert_success(&preview, "preview edit meta");
  assert_eq!(fs::read(&snapshot).unwrap(), before, "dry-run must not write snapshot");
  let preview_json: serde_json::Value = serde_json::from_slice(&preview.stdout).expect("preview JSON");
  assert_eq!(preview_json["command"], "edit.meta");
  assert_eq!(preview_json["dry_run"], true);
  let revision = preview_json["revision"].as_str().expect("pre-write revision");

  let applied = run_calcit(
    &snapshot,
    &[
      "edit",
      "meta",
      "app.main/main!",
      "--doc",
      "Applied doc",
      "--tags",
      "public,macro",
      "--add-example",
      "--at",
      "0",
      "--code",
      "quote $ main!",
      "--rm-test",
      "smoke",
      "--expect-revision",
      revision,
      "--format",
      "json",
    ],
  );
  assert_success(&applied, "apply edit meta");
  let applied_json: serde_json::Value = serde_json::from_slice(&applied.stdout).expect("applied JSON");
  assert_eq!(applied_json["tags"], serde_json::json!([":macro", ":public"]));
  assert_eq!(applied_json["examples_count"], 1);
  assert_eq!(applied_json["tests_count"], 0);
  assert_eq!(applied_json["removed_tests"], serde_json::json!(["smoke"]));

  let stale = run_calcit(
    &snapshot,
    &[
      "edit",
      "meta",
      "app.main/main!",
      "--add-tag",
      ":unit",
      "--expect-revision",
      revision,
    ],
  );
  assert!(!stale.status.success(), "stale revision must fail");
  assert!(String::from_utf8_lossy(&stale.stderr).contains("revision mismatch"));

  let delta_edn = run_calcit(
    &snapshot,
    &[
      "edit",
      "meta",
      "app.main/main!",
      "--add-tag",
      ":unit",
      "--rm-tag",
      "macro",
      "--format",
      "edn",
    ],
  );
  assert_success(&delta_edn, "delta tag edit with EDN output");
  let edn_text = String::from_utf8_lossy(&delta_edn.stdout);
  assert!(edn_text.contains(":command |edit.meta"), "stdout:\n{edn_text}");
  assert!(edn_text.contains(":unit") && edn_text.contains(":public"), "stdout:\n{edn_text}");

  let def = query_definition(&snapshot, "app.main/main!");
  assert_eq!(def["data"]["doc"], "Applied doc");
  assert_eq!(def["data"]["tags"], serde_json::json!(["public", "unit"]));
  assert_eq!(def["data"]["examples"], serde_json::json!([["main!"]]));
  assert_eq!(def["data"]["tests"], serde_json::json!([]));

  assert_success(
    &run_calcit(&snapshot, &["edit", "meta", "app.main/main!", "--clear-tags", "--clear-examples"]),
    "clear tags and examples",
  );
  let cleared = query_definition(&snapshot, "app.main/main!");
  assert_eq!(cleared["data"]["tags"], serde_json::json!([]));
  assert_eq!(cleared["data"]["examples"], serde_json::json!([]));

  let conflict = run_calcit(
    &snapshot,
    &["edit", "meta", "app.main/main!", "--tags", "public", "--add-tag", "unit"],
  );
  assert!(!conflict.status.success(), "conflicting tag flags must fail");
}

#[test]
fn edit_meta_rejects_uncovered_scoped_revision_and_keeps_verbose_structured_stdout_clean() {
  let directory = TestDirectory::create();
  let snapshot = prepare_minimal_snapshot(&directory);

  let preview = run_calcit(
    &snapshot,
    &[
      "edit",
      "transaction",
      "--dry-run",
      "--format",
      "json",
      "--code",
      r#"[["edit","meta","app.main/main!","--doc","Previewed"]]"#,
    ],
  );
  assert_success(&preview, "preview transaction for main!");
  let preview_json: serde_json::Value = serde_json::from_slice(&preview.stdout).expect("preview JSON");
  let scoped = preview_json["scoped_revision"].as_str().expect("scoped_revision should be present");

  let rejected = run_calcit(
    &snapshot,
    &[
      "edit",
      "meta",
      "app.main/reload!",
      "--doc",
      "Outside scope",
      "--expect-revision",
      scoped,
    ],
  );
  assert!(!rejected.status.success(), "edit meta targeting uncovered unit must fail");
  let stderr = String::from_utf8_lossy(&rejected.stderr);
  assert!(
    stderr.contains("def:app.main/reload!") && stderr.contains("scoped revision does not cover"),
    "stderr:\n{stderr}"
  );
  let reload = query_definition(&snapshot, "app.main/reload!");
  assert_ne!(
    reload["data"]["doc"], "Outside scope",
    "rejected edit meta must not mutate snapshot"
  );

  for format in ["json", "edn"] {
    let verbose_structured = run_calcit(
      &snapshot,
      &[
        "--verbose",
        "edit",
        "meta",
        "app.main/main!",
        "--add-example",
        "--input-format",
        "cirru",
        "--code",
        "quote $ inc 1",
        "--format",
        format,
      ],
    );
    assert_success(&verbose_structured, "verbose structured edit meta");
    let stdout = String::from_utf8_lossy(&verbose_structured.stdout);
    assert!(!stdout.contains("Decoded syntax input"), "stdout:\n{stdout}");
    if format == "json" {
      let parsed: serde_json::Value = serde_json::from_str(&stdout).expect("stdout must be single JSON document");
      assert_eq!(parsed["command"], "edit.meta");
    } else {
      cirru_edn::parse(&stdout).unwrap_or_else(|error| panic!("stdout must be single EDN document: {error}\n{stdout}"));
      assert!(stdout.contains(":command |edit.meta"), "stdout:\n{stdout}");
    }
  }
}

#[test]
fn edit_apply_verify_passes_writes_disk_and_reports_summary() {
  let directory = TestDirectory::create();
  let snapshot = prepare_minimal_snapshot(&directory);
  let before_bytes = fs::read(&snapshot).expect("read snapshot before apply");

  let batch_edn = r#"
[]
  {}
    :op :set-def
    :target |app.main/double-num
    :code $ quote $ defn double-num (x) (+ x x)
  {}
    :op :set-schema
    :target |app.main/double-num
    :schema $ quote $ Fn Number (-> Number)
"#;

  let output = run_calcit(&snapshot, &["edit", "apply", "--ops", batch_edn, "--verify", "--format", "json"]);
  assert_success(&output, "edit apply --verify (pass)");
  let payload: serde_json::Value = serde_json::from_slice(&output.stdout).expect("stdout must be a single JSON document");
  assert_eq!(payload["command"], "edit.apply");
  assert_eq!(payload["dry_run"], false);
  assert_eq!(payload["changed"], true);
  assert_eq!(payload["applied_count"], 2);
  assert_eq!(payload["verification"]["status"], "passed");
  assert_eq!(payload["verification"]["mode"], "check");
  assert_eq!(payload["verification"]["error_count"], 0);
  assert_eq!(payload["verification"]["warning_count"], 0);
  assert!(
    payload["verification"]["checked_targets"]
      .as_array()
      .is_some_and(|targets| targets.iter().any(|t| t == "app.main/double-num")),
    "checked_targets should include touched def: {payload}"
  );

  let after_bytes = fs::read(&snapshot).expect("read snapshot after apply");
  assert_ne!(after_bytes, before_bytes, "passing --verify must persist snapshot to disk");
  let def_json = query_definition(&snapshot, "app.main/double-num");
  assert!(def_json["data"]["code"].is_string() || def_json["data"]["code"].is_array());
}

#[test]
fn edit_apply_verify_rolls_back_on_type_error_in_edn_and_json() {
  let directory = TestDirectory::create();
  let snapshot = prepare_minimal_snapshot(&directory);
  let before_bytes = fs::read(&snapshot).expect("read snapshot before failing apply");

  let bad_batch_edn = r#"
[]
  {}
    :op :set-def
    :target |app.main/broken-fn
    :code $ quote $ defn broken-fn (x) (+ x |not-a-number)
  {}
    :op :set-schema
    :target |app.main/broken-fn
    :schema $ quote $ Fn Number (-> Number)
"#;

  // Verify JSON failure envelope + byte-for-byte rollback.
  let json_out = run_calcit(
    &snapshot,
    &["edit", "apply", "--ops", bad_batch_edn, "--verify", "--format", "json"],
  );
  assert!(!json_out.status.success(), "edit apply --verify with type error must exit non-zero");
  let json_payload: serde_json::Value =
    serde_json::from_slice(&json_out.stdout).expect("failed --verify JSON stdout must be a single JSON document");
  assert_eq!(json_payload["ok"], false);
  assert_eq!(json_payload["code"], "E_APPLY_VERIFY_FAILED");
  assert_eq!(json_payload["rolled_back"], true);
  assert_eq!(json_payload["dry_run"], false);
  assert_eq!(json_payload["verification"]["status"], "failed");
  assert!(
    json_payload["diagnostics"].as_array().is_some_and(|d| !d.is_empty()),
    "diagnostics should be non-empty: {json_payload}"
  );
  assert_eq!(
    fs::read(&snapshot).expect("read snapshot after JSON rollback"),
    before_bytes,
    "failed --verify must leave calcit.cirru byte-for-byte unchanged"
  );

  // Verify Cirru EDN failure envelope + byte-for-byte rollback.
  let edn_out = run_calcit(&snapshot, &["edit", "apply", "--ops", bad_batch_edn, "--verify", "--format", "edn"]);
  assert!(
    !edn_out.status.success(),
    "edit apply --verify with type error must exit non-zero in EDN mode"
  );
  let edn_stdout = String::from_utf8_lossy(&edn_out.stdout);
  let edn_parsed = cirru_edn::parse(&edn_stdout)
    .unwrap_or_else(|err| panic!("failed --verify EDN stdout must be a single EDN document: {err}\n{edn_stdout}"));
  let cirru_edn::Edn::Map(map) = edn_parsed else {
    panic!("EDN error payload must be a map: {edn_stdout}");
  };
  assert_eq!(map.get(&cirru_edn::Edn::tag("ok")), Some(&cirru_edn::Edn::Bool(false)));
  assert_eq!(
    map.get(&cirru_edn::Edn::tag("code")),
    Some(&cirru_edn::Edn::str("E_APPLY_VERIFY_FAILED"))
  );
  assert_eq!(map.get(&cirru_edn::Edn::tag("rolled-back")), Some(&cirru_edn::Edn::Bool(true)));
  assert_eq!(
    fs::read(&snapshot).expect("read snapshot after EDN rollback"),
    before_bytes,
    "failed --verify (EDN) must leave calcit.cirru byte-for-byte unchanged"
  );
}

#[test]
fn edit_apply_dry_run_verify_composes_with_expected_revision_without_touching_disk() {
  let directory = TestDirectory::create();
  let snapshot = prepare_minimal_snapshot(&directory);
  let before_bytes = fs::read(&snapshot).expect("read snapshot before dry-run");

  let valid_batch = r#"
[]
  {}
    :op :set-def
    :target |app.main/inc-num
    :code $ quote $ defn inc-num (x) (+ x 1)
  {}
    :op :set-schema
    :target |app.main/inc-num
    :schema $ quote $ Fn Number (-> Number)
"#;

  // 1. Passing --dry-run --verify leaves disk untouched and returns projected revisions.
  let preview = run_calcit(
    &snapshot,
    &["edit", "apply", "--ops", valid_batch, "--dry-run", "--verify", "--format", "json"],
  );
  assert_success(&preview, "edit apply --dry-run --verify (pass)");
  let preview_json: serde_json::Value = serde_json::from_slice(&preview.stdout).expect("dry-run JSON");
  assert_eq!(preview_json["dry_run"], true);
  assert_eq!(preview_json["changed"], true);
  assert_eq!(preview_json["verification"]["status"], "passed");
  let prev_rev = preview_json["previous_revision"].as_str().expect("previous_revision");
  let projected_rev = preview_json["new_revision"].as_str().expect("new_revision");
  assert_eq!(
    fs::read(&snapshot).expect("read snapshot after passing dry-run"),
    before_bytes,
    "--dry-run --verify must not modify disk"
  );

  // 2. Failing --dry-run --verify exits non-zero with rolled_back: true and leaves disk untouched.
  let invalid_batch = r#"
[]
  {}
    :op :set-def
    :target |app.main/bad-inc
    :code $ quote $ defn bad-inc (x) (+ x |oops)
  {}
    :op :set-schema
    :target |app.main/bad-inc
    :schema $ quote $ Fn Number (-> Number)
"#;
  let bad_preview = run_calcit(
    &snapshot,
    &[
      "edit",
      "apply",
      "--ops",
      invalid_batch,
      "--dry-run",
      "--verify",
      "--expected-revision",
      prev_rev,
      "--format",
      "json",
    ],
  );
  assert!(!bad_preview.status.success(), "failing --dry-run --verify must exit non-zero");
  let bad_json: serde_json::Value = serde_json::from_slice(&bad_preview.stdout).expect("failing dry-run JSON");
  assert_eq!(bad_json["code"], "E_APPLY_VERIFY_FAILED");
  assert_eq!(bad_json["rolled_back"], true);
  assert_eq!(bad_json["dry_run"], true);
  assert_eq!(fs::read(&snapshot).expect("read snapshot after failing dry-run"), before_bytes);

  // 3. Committing the valid batch with --expected-revision + --verify succeeds and matches projected revision.
  let commit = run_calcit(
    &snapshot,
    &[
      "edit",
      "apply",
      "--ops",
      valid_batch,
      "--expected-revision",
      prev_rev,
      "--verify",
      "--format",
      "json",
    ],
  );
  assert_success(&commit, "edit apply --expected-revision --verify");
  let commit_json: serde_json::Value = serde_json::from_slice(&commit.stdout).expect("commit JSON");
  assert_eq!(commit_json["new_revision"], projected_rev);
  assert_eq!(commit_json["verification"]["status"], "passed");
}

#[test]
fn edit_apply_verify_tests_passes_and_rolls_back_on_test_failure() {
  let directory = TestDirectory::create();
  let snapshot = prepare_minimal_snapshot(&directory);

  // Add a typed helper and attach a `:tests` case to it.
  let setup_batch = r#"
[]
  {}
    :op :set-def
    :target |app.main/add-ten
    :code $ quote $ defn add-ten (x) (+ x 10)
  {}
    :op :set-schema
    :target |app.main/add-ten
    :schema $ quote $ Fn Number (-> Number)
"#;
  let setup = run_calcit(&snapshot, &["edit", "apply", "--ops", setup_batch, "--verify"]);
  assert_success(&setup, "setup add-ten");

  let add_test = run_calcit(
    &snapshot,
    &[
      "edit",
      "add-test",
      "app.main/add-ten",
      "basic",
      "--input-format",
      "cirru",
      "--code",
      "quote $ assert= (add-ten 5) 15",
    ],
  );
  assert_success(&add_test, "attach :tests case to app.main/add-ten");

  // 1. Passing edit: refactor `(+ x 10)` -> `(+ 10 x)` and verify with `--verify-tests`.
  let pass_batch = r#"
[]
  {}
    :op :set-def
    :target |app.main/add-ten
    :code $ quote $ defn add-ten (x) (+ 10 x)
"#;
  let pass_out = run_calcit(
    &snapshot,
    &["edit", "apply", "--ops", pass_batch, "--verify-tests", "--format", "json"],
  );
  assert_success(&pass_out, "edit apply --verify-tests (pass)");
  let pass_json: serde_json::Value = serde_json::from_slice(&pass_out.stdout).expect("pass JSON");
  assert_eq!(pass_json["verification"]["status"], "passed");
  assert_eq!(pass_json["verification"]["mode"], "check+tests");
  assert_eq!(pass_json["verification"]["tests"]["selected"], 1);
  assert_eq!(pass_json["verification"]["tests"]["executed"], 1);
  assert_eq!(pass_json["verification"]["tests"]["passed"], 1);
  assert_eq!(pass_json["verification"]["tests"]["failed"], 0);

  let before_fail_bytes = fs::read(&snapshot).expect("read snapshot before failing test edit");

  // 2. Failing edit: break the logic (`+ 99 x`) while keeping types valid -> `--verify-tests` rolls back!
  let fail_batch = r#"
[]
  {}
    :op :set-def
    :target |app.main/add-ten
    :code $ quote $ defn add-ten (x) (+ 99 x)
"#;
  let fail_out = run_calcit(
    &snapshot,
    &["edit", "apply", "--ops", fail_batch, "--verify-tests", "--format", "json"],
  );
  assert!(
    !fail_out.status.success(),
    "edit apply --verify-tests must fail when an affected test fails"
  );
  let fail_json: serde_json::Value = serde_json::from_slice(&fail_out.stdout).expect("fail JSON");
  assert_eq!(fail_json["ok"], false);
  assert_eq!(fail_json["code"], "E_APPLY_VERIFY_FAILED");
  assert_eq!(fail_json["rolled_back"], true);
  assert_eq!(fail_json["verification"]["status"], "failed");
  assert_eq!(fail_json["verification"]["mode"], "check+tests");
  assert_eq!(fail_json["verification"]["tests"]["failed"], 1);
  assert!(
    fail_json["diagnostics"].as_array().is_some_and(|diags| diags
      .iter()
      .any(|d| d["code"] == "E_APPLY_VERIFY_TEST_FAILED" && d["phase"] == "test")),
    "expected E_APPLY_VERIFY_TEST_FAILED diagnostic: {fail_json}"
  );
  assert_eq!(
    fs::read(&snapshot).expect("read snapshot after test failure rollback"),
    before_fail_bytes,
    "failed --verify-tests must leave calcit.cirru byte-for-byte unchanged"
  );
}

fn query_def_cirru(snapshot: &Path, target: &str) -> String {
  let out = run_calcit(snapshot, &["query", "def", target, "--format", "cirru"]);
  assert_success(&out, &format!("query def {target} --format cirru"));
  String::from_utf8(out.stdout).expect("UTF-8 cirru")
}

#[test]
fn edit_rename_definition_cross_ns_with_refer_shadowing_and_tests() {
  let directory = TestDirectory::create();
  let snapshot = prepare_minimal_snapshot(&directory);

  assert_success(&run_calcit(&snapshot, &["edit", "add-ns", "app.math"]), "add app.math");
  assert_success(&run_calcit(&snapshot, &["edit", "add-ns", "app.other"]), "add app.other");

  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "add-import",
        "app.main",
        "--input-format",
        "cirru",
        "--code",
        "quote $ app.math :refer $ compute",
      ],
    ),
    "add refer import to app.main",
  );

  let setup_batch = r#"
[]
  {}
    :op :set-def
    :target |app.math/compute
    :code $ quote $ defn compute (x) (+ x 1)
  {}
    :op :set-schema
    :target |app.math/compute
    :schema $ quote $ Fn Number (-> Number)
  {}
    :op :set-examples
    :target |app.math/compute
    :examples $ [] (quote $ compute 41)
  {}
    :op :set-def
    :target |app.main/use-refer
    :code $ quote $ defn use-refer (n)
      let ((compute 99))
        + compute (app.math/compute n)
  {}
    :op :set-schema
    :target |app.main/use-refer
    :schema $ quote $ Fn Number (-> Number)
  {}
    :op :set-def
    :target |app.main/use-bare
    :code $ quote $ defn use-bare (n) (compute n)
  {}
    :op :set-schema
    :target |app.main/use-bare
    :schema $ quote $ Fn Number (-> Number)
  {}
    :op :set-def
    :target |app.other/compute
    :code $ quote $ defn compute (x) (* x 2)
  {}
    :op :set-schema
    :target |app.other/compute
    :schema $ quote $ Fn Number (-> Number)
  {}
    :op :set-def
    :target |app.other/call-both
    :code $ quote $ defn call-both (x) (+ (compute x) (app.math/compute x))
  {}
    :op :set-schema
    :target |app.other/call-both
    :schema $ quote $ Fn Number (-> Number)
"#;
  assert_success(
    &run_calcit(&snapshot, &["edit", "apply", "--ops", setup_batch, "--verify"]),
    "setup cross-ns definitions",
  );
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "add-test",
        "app.math/compute",
        "basic",
        "--input-format",
        "cirru",
        "--code",
        "quote $ assert= (compute 4) 5",
      ],
    ),
    "attach test to app.math/compute",
  );

  let rename = run_calcit(
    &snapshot,
    &[
      "edit",
      "rename",
      "app.math/compute",
      "--to",
      "calculate",
      "--verify-tests",
      "--format",
      "json",
    ],
  );
  assert_success(&rename, "edit rename app.math/compute --to calculate --verify-tests");
  let json: serde_json::Value = serde_json::from_slice(&rename.stdout).expect("rename JSON");
  assert_eq!(json["command"], "edit.rename");
  assert_eq!(json["from"], "app.math/compute");
  assert_eq!(json["to"], "app.math/calculate");
  assert_eq!(json["verification"]["status"], "passed");
  assert_eq!(json["verification"]["tests"]["passed"], 1);

  // Verify app.math/calculate exists and app.math/compute is gone
  let renamed_code = query_def_cirru(&snapshot, "app.math/calculate");
  assert!(renamed_code.contains("defn calculate"), "{renamed_code}");
  assert!(
    !run_calcit(&snapshot, &["query", "def", "app.math/compute", "--format", "json"])
      .status
      .success()
  );

  // Verify app.main :refer was updated, bare call updated, and shadowed local `compute` untouched
  let main_ns = run_calcit(&snapshot, &["query", "ns", "app.main"]);
  assert_success(&main_ns, "query app.main ns");
  let main_ns_text = String::from_utf8_lossy(&main_ns.stdout);
  assert!(main_ns_text.contains("calculate"), "expected :refer calculate in {main_ns_text}");

  let use_refer_code = query_def_cirru(&snapshot, "app.main/use-refer");
  assert!(
    use_refer_code.contains("compute 99") && use_refer_code.contains("+ compute") && use_refer_code.contains("app.math/calculate n"),
    "shadowed local must stay `compute` while qualified call becomes `app.math/calculate`: {use_refer_code}"
  );

  let use_bare_code = query_def_cirru(&snapshot, "app.main/use-bare");
  assert!(
    use_bare_code.contains("calculate n"),
    "bare referred call must become `calculate`: {use_bare_code}"
  );

  // Verify app.other homonym `compute` untouched while qualified call updated
  let other_compute_code = query_def_cirru(&snapshot, "app.other/compute");
  assert!(other_compute_code.contains("defn compute"), "{other_compute_code}");
  let other_call_code = query_def_cirru(&snapshot, "app.other/call-both");
  assert!(
    other_call_code.contains("(compute x)") && other_call_code.contains("(app.math/calculate x)"),
    "homonym in app.other must stay `compute` while qualified call becomes `app.math/calculate`: {other_call_code}"
  );
}

#[test]
fn edit_rename_nominal_type_updates_declarations_schemas_and_constructors() {
  let directory = TestDirectory::create();
  let snapshot = prepare_minimal_snapshot(&directory);

  assert_success(&run_calcit(&snapshot, &["edit", "add-ns", "app.model"]), "add app.model");
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "add-import",
        "app.main",
        "--input-format",
        "cirru",
        "--code",
        "quote $ app.model :refer $ User",
      ],
    ),
    "add User refer to app.main",
  );

  let setup_batch = r#"
[]
  {}
    :op :set-def
    :target |app.model/User
    :code $ quote $ defstruct User (:name String)
  {}
    :op :set-def
    :target |app.main/make-user
    :code $ quote $ defn make-user (n) (User :name n)
  {}
    :op :set-schema
    :target |app.main/make-user
    :schema $ quote $ Fn String (-> app.model/User)
  {}
    :op :set-def
    :target |app.main/greet-user
    :code $ quote $ defn greet-user (u)
      assert-type u User
      :name u
  {}
    :op :set-schema
    :target |app.main/greet-user
    :schema $ quote $ Fn app.model/User (-> String)
"#;
  assert_success(
    &run_calcit(&snapshot, &["edit", "apply", "--ops", setup_batch, "--verify"]),
    "setup nominal User type",
  );

  let rename = run_calcit(
    &snapshot,
    &[
      "edit",
      "rename",
      "app.model/User",
      "--to",
      "Account",
      "--verify",
      "--format",
      "json",
    ],
  );
  assert_success(&rename, "edit rename app.model/User --to Account --verify");
  let json: serde_json::Value = serde_json::from_slice(&rename.stdout).expect("rename JSON");
  assert_eq!(json["target_kind"], "struct");
  assert_eq!(json["from"], "app.model/User");
  assert_eq!(json["to"], "app.model/Account");
  assert_eq!(json["verification"]["status"], "passed");

  let account_code = query_def_cirru(&snapshot, "app.model/Account");
  assert!(account_code.contains("defstruct Account"), "{account_code}");

  let make_user_code = query_def_cirru(&snapshot, "app.main/make-user");
  assert!(make_user_code.contains("Account :name n"), "{make_user_code}");
  let make_user = query_definition(&snapshot, "app.main/make-user");
  assert!(
    make_user["data"]["schema"].to_string().contains("Account"),
    "schema should reference Account: {}",
    make_user["data"]["schema"]
  );

  let greet_user_code = query_def_cirru(&snapshot, "app.main/greet-user");
  assert!(greet_user_code.contains("assert-type u Account"), "{greet_user_code}");
}

#[test]
fn edit_rename_struct_field_preserves_homonym_tags_and_other_structs() {
  let directory = TestDirectory::create();
  let snapshot = prepare_minimal_snapshot(&directory);

  assert_success(&run_calcit(&snapshot, &["edit", "add-ns", "app.model"]), "add app.model");
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "add-import",
        "app.main",
        "--input-format",
        "cirru",
        "--code",
        "quote $ app.model :refer $ User Other",
      ],
    ),
    "add User Other refer",
  );

  let setup_batch = r#"
[]
  {}
    :op :set-def
    :target |app.model/User
    :code $ quote $ defstruct User (:name String) (:email String)
  {}
    :op :set-def
    :target |app.model/Other
    :code $ quote $ defstruct Other (:email String)
  {}
    :op :set-def
    :target |app.main/use-user
    :code $ quote $ defn use-user ()
      let
          u $ User :name |Ada :email |a@b.c
          u2 $ assoc u :email |x@y.z
          u3 $ u2 .assoc :email |z@w.v
          o $ Other :email |keep
          m $ {} (:email |map-val)
        assert= (:email u) |a@b.c
        assert= (:email u3) |z@w.v
        assert= (:email o) |keep
        assert= (get m :email) |map-val
        , :email
  {}
    :op :set-schema
    :target |app.main/use-user
    :schema $ quote $ Fn (-> Tag)
"#;
  assert_success(
    &run_calcit(&snapshot, &["edit", "apply", "--ops", setup_batch, "--verify"]),
    "setup structs and homonym tags",
  );

  let rename = run_calcit(
    &snapshot,
    &[
      "edit",
      "rename",
      "app.model/User:email",
      "--to",
      "contact-email",
      "--verify",
      "--format",
      "json",
    ],
  );
  assert_success(&rename, "edit rename User:email --to contact-email --verify");
  let json: serde_json::Value = serde_json::from_slice(&rename.stdout).expect("rename JSON");
  assert_eq!(json["target_kind"], "struct-field");
  assert_eq!(json["from"], "app.model/User:email");
  assert_eq!(json["to"], "app.model/User:contact-email");
  assert_eq!(json["verification"]["status"], "passed");

  let user_decl = query_def_cirru(&snapshot, "app.model/User");
  assert!(user_decl.contains(":contact-email String"), "{user_decl}");

  let other_decl = query_def_cirru(&snapshot, "app.model/Other");
  assert!(
    other_decl.contains(":email String"),
    "unrelated struct Other must keep :email: {other_decl}"
  );

  let code = query_def_cirru(&snapshot, "app.main/use-user");
  assert!(code.contains("User :name |Ada :contact-email |a@b.c"), "{code}");
  assert!(code.contains("assoc u :contact-email |x@y.z"), "{code}");
  assert!(code.contains("u2 .assoc :contact-email |z@w.v"), "{code}");
  assert!(code.contains(":contact-email u"), "{code}");
  assert!(code.contains(":contact-email u3"), "{code}");
  // Homonyms must remain untouched:
  assert!(code.contains("Other :email |keep"), "Other constructor must stay :email: {code}");
  assert!(code.contains(":email o"), "Other access must stay :email: {code}");
  assert!(code.contains(":email |map-val"), "map literal must stay :email: {code}");
  assert!(code.contains("get m :email"), "map get must stay :email: {code}");
  assert!(code.trim_end().ends_with(":email"), "bare tag literal must stay :email: {code}");
}

#[test]
fn edit_rename_enum_variant_updates_construct_and_match_without_touching_unrelated_tags() {
  let directory = TestDirectory::create();
  let snapshot = prepare_minimal_snapshot(&directory);

  assert_success(&run_calcit(&snapshot, &["edit", "add-ns", "app.model"]), "add app.model");
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "add-import",
        "app.main",
        "--input-format",
        "cirru",
        "--code",
        "quote $ app.model :refer $ Action OtherEvent",
      ],
    ),
    "add Action OtherEvent refer",
  );

  let setup_batch = r#"
[]
  {}
    :op :set-def
    :target |app.model/Action
    :code $ quote $ defenum Action (:submit String) (:cancel)
  {}
    :op :set-def
    :target |app.model/OtherEvent
    :code $ quote $ defenum OtherEvent (:submit Number)
  {}
    :op :set-def
    :target |app.main/handle-action
    :code $ quote $ defn handle-action (a)
      match a
        (:submit s) s
        (:cancel) |cancelled
  {}
    :op :set-schema
    :target |app.main/handle-action
    :schema $ quote $ Fn app.model/Action (-> String)
  {}
    :op :set-def
    :target |app.main/demo
    :code $ quote $ defn demo ()
      let
          a $ Action :submit |go
          e $ OtherEvent :submit 1
          n $ match e
            (:submit v) v
        assert= (handle-action a) |go
        assert= n 1
        , :submit
  {}
    :op :set-schema
    :target |app.main/demo
    :schema $ quote $ Fn (-> Tag)
"#;
  assert_success(
    &run_calcit(&snapshot, &["edit", "apply", "--ops", setup_batch, "--verify"]),
    "setup enums and homonym tags",
  );

  let rename = run_calcit(
    &snapshot,
    &[
      "edit",
      "rename",
      "app.model/Action",
      "--variant",
      "submit",
      "--to",
      "dispatch",
      "--verify",
      "--format",
      "json",
    ],
  );
  assert_success(&rename, "edit rename Action --variant submit --to dispatch --verify");
  let json: serde_json::Value = serde_json::from_slice(&rename.stdout).expect("rename JSON");
  assert_eq!(json["target_kind"], "enum-variant");
  assert_eq!(json["from"], "app.model/Action:submit");
  assert_eq!(json["to"], "app.model/Action:dispatch");
  assert_eq!(json["verification"]["status"], "passed");

  let action_decl = query_def_cirru(&snapshot, "app.model/Action");
  assert!(action_decl.contains(":dispatch String"), "{action_decl}");

  let other_decl = query_def_cirru(&snapshot, "app.model/OtherEvent");
  assert!(
    other_decl.contains(":submit Number"),
    "unrelated enum OtherEvent must keep :submit: {other_decl}"
  );

  let handle_code = query_def_cirru(&snapshot, "app.main/handle-action");
  assert!(
    handle_code.contains(":dispatch s"),
    "match branch must rename to :dispatch: {handle_code}"
  );

  let demo_code = query_def_cirru(&snapshot, "app.main/demo");
  assert!(
    demo_code.contains("Action :dispatch |go"),
    "Action constructor must rename: {demo_code}"
  );
  assert!(
    demo_code.contains("OtherEvent :submit 1"),
    "OtherEvent constructor must stay :submit: {demo_code}"
  );
  assert!(
    demo_code.contains(":submit v"),
    "OtherEvent match branch must stay :submit: {demo_code}"
  );
  assert!(
    demo_code.trim_end().ends_with(":submit"),
    "bare tag literal must stay :submit: {demo_code}"
  );
}

#[test]
fn edit_rename_rejects_collisions_and_supports_dry_run_revision_guard_and_edn_json_parity() {
  let directory = TestDirectory::create();
  let snapshot = prepare_minimal_snapshot(&directory);

  let setup_batch = r#"
[]
  {}
    :op :set-def
    :target |app.main/alpha
    :code $ quote $ defn alpha () 1
  {}
    :op :set-schema
    :target |app.main/alpha
    :schema $ quote $ Fn (-> Number)
  {}
    :op :set-def
    :target |app.main/beta
    :code $ quote $ defn beta () (alpha)
  {}
    :op :set-schema
    :target |app.main/beta
    :schema $ quote $ Fn (-> Number)
  {}
    :op :set-def
    :target |app.main/Pair
    :code $ quote $ defstruct Pair (:left Number) (:right Number)
  {}
    :op :set-def
    :target |app.main/Choice
    :code $ quote $ defenum Choice (:yes) (:no)
"#;
  assert_success(
    &run_calcit(&snapshot, &["edit", "apply", "--ops", setup_batch, "--verify"]),
    "setup collision and dry-run fixtures",
  );

  let before_bytes = fs::read(&snapshot).expect("read snapshot before collision tests");

  // 1. Definition collision
  let def_collision = run_calcit(&snapshot, &["edit", "rename", "app.main/alpha", "--to", "beta", "--format", "json"]);
  assert!(!def_collision.status.success());
  let def_col_json: serde_json::Value = serde_json::from_slice(&def_collision.stdout).expect("def collision JSON");
  assert_eq!(def_col_json["code"], "E_RENAME_COLLISION");
  assert_eq!(def_col_json["rolled_back"], true);
  assert_eq!(fs::read(&snapshot).unwrap(), before_bytes);

  // 2. Struct field collision
  let field_collision = run_calcit(
    &snapshot,
    &[
      "edit",
      "rename",
      "app.main/Pair",
      "--field",
      "left",
      "--to",
      "right",
      "--format",
      "json",
    ],
  );
  assert!(!field_collision.status.success());
  let field_col_json: serde_json::Value = serde_json::from_slice(&field_collision.stdout).expect("field collision JSON");
  assert_eq!(field_col_json["code"], "E_RENAME_COLLISION");
  assert_eq!(fs::read(&snapshot).unwrap(), before_bytes);

  // 3. Enum variant collision
  let variant_collision = run_calcit(
    &snapshot,
    &["edit", "rename", "app.main/Choice:yes", "--to", "no", "--format", "json"],
  );
  assert!(!variant_collision.status.success());
  let var_col_json: serde_json::Value = serde_json::from_slice(&variant_collision.stdout).expect("variant collision JSON");
  assert_eq!(var_col_json["code"], "E_RENAME_COLLISION");
  assert_eq!(fs::read(&snapshot).unwrap(), before_bytes);

  // 4. Dry-run EDN vs JSON single-document envelope parity
  let dry_json_out = run_calcit(
    &snapshot,
    &["edit", "rename", "app.main/alpha", "--to", "gamma", "--dry-run", "--format", "json"],
  );
  assert_success(&dry_json_out, "dry-run JSON");
  let dry_json: serde_json::Value = serde_json::from_slice(&dry_json_out.stdout).expect("dry-run JSON");

  let dry_edn_out = run_calcit(
    &snapshot,
    &["edit", "rename", "app.main/alpha", "--to", "gamma", "--dry-run", "--format", "edn"],
  );
  assert_success(&dry_edn_out, "dry-run EDN");
  let dry_edn_text = String::from_utf8(dry_edn_out.stdout).expect("UTF-8 EDN");
  let dry_edn = cirru_edn::parse(&dry_edn_text).expect("single valid Cirru EDN document");
  let cirru_edn::Edn::Map(edn_map) = dry_edn else {
    panic!("expected EDN map, got: {dry_edn}");
  };
  assert_eq!(
    edn_map.get(&cirru_edn::Edn::tag("command")),
    Some(&cirru_edn::Edn::str("edit.rename"))
  );
  assert_eq!(edn_map.get(&cirru_edn::Edn::tag("dry-run")), Some(&cirru_edn::Edn::Bool(true)));
  assert_eq!(
    edn_map.get(&cirru_edn::Edn::tag("previous-revision")),
    Some(&cirru_edn::Edn::str(dry_json["previous_revision"].as_str().unwrap()))
  );
  assert_eq!(
    edn_map.get(&cirru_edn::Edn::tag("new-revision")),
    Some(&cirru_edn::Edn::str(dry_json["new_revision"].as_str().unwrap()))
  );
  assert_eq!(fs::read(&snapshot).unwrap(), before_bytes, "dry-run must not modify file");

  // 5. Revision mismatch rejection
  let mismatch = run_calcit(
    &snapshot,
    &[
      "edit",
      "rename",
      "app.main/alpha",
      "--to",
      "gamma",
      "--expected-revision",
      "md5:00000000000000000000000000000000",
      "--format",
      "json",
    ],
  );
  assert!(!mismatch.status.success());
  let mismatch_json: serde_json::Value = serde_json::from_slice(&mismatch.stdout).expect("mismatch JSON");
  assert_eq!(mismatch_json["code"], "E_REVISION_MISMATCH");
  assert_eq!(fs::read(&snapshot).unwrap(), before_bytes);

  // 6. Commit with matching --expected-revision produces exact projected revision
  let prev_rev = dry_json["previous_revision"].as_str().unwrap();
  let projected_rev = dry_json["new_revision"].as_str().unwrap();
  let commit = run_calcit(
    &snapshot,
    &[
      "edit",
      "rename",
      "app.main/alpha",
      "--to",
      "gamma",
      "--expected-revision",
      prev_rev,
      "--verify",
      "--format",
      "json",
    ],
  );
  assert_success(&commit, "commit with expected revision and --verify");
  let commit_json: serde_json::Value = serde_json::from_slice(&commit.stdout).expect("commit JSON");
  assert_eq!(commit_json["new_revision"], projected_rev);
  assert_eq!(commit_json["verification"]["status"], "passed");
}

#[test]
fn edit_format_converges_mode_and_deps_modules_and_passes_check_and_test() {
  let directory = TestDirectory::create();
  let root = &directory.0;

  // Materialize external modules under `.calcit/modules/` and a local module beside `calcit.cirru`.
  let write_dep = |rel_path: &str, pkg: &str, ns: &str, def_name: &str, value: i64| {
    let full = root.join(rel_path);
    if let Some(parent) = full.parent() {
      fs::create_dir_all(parent).expect("create module parent dir");
    }
    let body = format!(
      r#"{{}} (:package |{pkg})
  :entries $ {{}}
    :default $ {{}} (:init-fn '{ns}/{def_name}) (:mode :native) (:reload-fn '{ns}/{def_name})
      :modules $ []
  :files $ {{}}
    '{ns} $ %{{}} 'FileEntry
      :defs $ {{}}
        '{def_name} $ %{{}} 'CodeEntry
          :code $ quote $ defn {def_name} () {value}
          :schema $ quote $ Fn (-> Number)
      :ns $ %{{}} 'NsEntry
        :code $ quote $ ns {ns}
"#
    );
    fs::write(full, body).expect("write module snapshot");
  };

  write_dep(".calcit/modules/dep-a/calcit.cirru", "dep-a", "dep-a.core", "val-a", 10);
  write_dep(".calcit/modules/dep-a/sub.cirru", "dep-a-sub", "dep-a.sub", "val-sub", 20);
  write_dep(
    ".calcit/modules/dev-helper/calcit.cirru",
    "dev-helper",
    "dev-helper.core",
    "val-dev",
    30,
  );
  write_dep("local.cirru", "local", "local.core", "val-local", 40);

  fs::write(
    root.join("deps.cirru"),
    "{} (:version |0.1.0)\n  :dependencies $ {} (|org/dep-a |0.1.0)\n  :dev-dependencies $ {} (|org/dev-helper |0.1.0)\n",
  )
  .expect("write sibling deps.cirru");

  let snapshot = root.join("calcit.cirru");
  let raw_snapshot = r#"{} (:package |demo)
  :entries $ {}
    :default $ {} (:init-fn 'demo.main/main!) (:mode :native) (:reload-fn 'demo.main/main!) (:target :native)
      :modules $ [] |./local.cirru |dep-a/ |dep-a/sub.cirru |dev-helper/
  :files $ {}
    'demo.main $ %{} 'FileEntry
      :defs $ {}
        'total $ %{} 'CodeEntry
          :code $ quote $ defn total ()
            + (val-a) (val-sub) (val-dev) (val-local)
          :schema $ quote $ Fn (-> Number)
          :tests $ []
            %{} 'TestEntry (:name |sums-all-modules)
              :code $ quote $ assert= 100 (total)
        'main! $ %{} 'CodeEntry
          :code $ quote $ defn main! () (println (total))
          :schema $ quote $ Fn (-> Unit) (:features :io)
      :ns $ %{} 'NsEntry
        :code $ quote $ ns demo.main
          :require
            dep-a.core :refer $ val-a
            dep-a.sub :refer $ val-sub
            dev-helper.core :refer $ val-dev
            local.core :refer $ val-local
"#;
  fs::write(&snapshot, raw_snapshot).expect("write demo snapshot");

  // 1. Run `calcit edit format`
  let fmt = run_calcit(&snapshot, &["edit", "format"]);
  assert_success(&fmt, "calcit edit format should succeed");

  let formatted = fs::read_to_string(&snapshot).expect("read formatted snapshot");
  assert!(
    !formatted.contains(":mode :native"),
    "redundant :mode :native derivable from :target :native should be omitted:\n{formatted}"
  );
  assert!(formatted.contains(":target :native"), "expected :target :native:\n{formatted}");
  assert!(
    !formatted.contains("|dep-a/\"") && !formatted.contains("|dep-a/ ") && !formatted.contains("|dep-a/\n"),
    "dep-a/ covered by deps.cirru :dependencies should be pruned:\n{formatted}"
  );
  assert!(formatted.contains("|./local.cirru"), "local module preserved:\n{formatted}");
  assert!(formatted.contains("|dep-a/sub.cirru"), "custom sub-entry preserved:\n{formatted}");
  assert!(
    formatted.contains("|dev-helper/"),
    "dev-dependencies-only module preserved in :modules:\n{formatted}"
  );

  // 2. Formatting again is idempotent.
  let fmt2 = run_calcit(&snapshot, &["edit", "format"]);
  assert_success(&fmt2, "second calcit edit format should succeed");
  assert_eq!(
    fs::read_to_string(&snapshot).expect("read snapshot after second format"),
    formatted,
    "calcit edit format must be idempotent"
  );

  // 3. `--check-only` and `test --require-match` both pass on the converged snapshot.
  assert_success(
    &run_calcit(&snapshot, &["--check-only"]),
    "calcit --check-only should pass after edit format",
  );
  assert_success(
    &run_calcit(&snapshot, &["test", "--require-match"]),
    "calcit test --require-match should pass after edit format",
  );
}
