use super::*;

#[test]
fn semantic_rename_updates_only_compiler_resolved_usages_atomically() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/fix-command.cirru", &snapshot).expect("fixture should copy");

  for (args, context) in [
    (
      vec![
        "edit",
        "def",
        "fix-command.main/rename-old",
        "--code",
        "quote $ defn rename-old (x) + x 1",
      ],
      "create rename source",
    ),
    (
      vec![
        "edit",
        "schema",
        "fix-command.main/rename-old",
        "--code",
        "quote $ Fn Number (-> Number)",
      ],
      "type rename source",
    ),
    (vec!["edit", "add-ns", "fix-command.other"], "create consumer namespace"),
    (
      vec![
        "edit",
        "imports",
        "fix-command.other",
        "--code",
        "quote $ [] (fix-command.main :refer $ [] rename-old) (fix-command.main :as m)",
      ],
      "create consumer imports",
    ),
    (
      vec![
        "edit",
        "def",
        "fix-command.other/caller",
        "--code",
        "quote $ defn caller () [] (rename-old 1) (m/rename-old 2)",
      ],
      "create consumer",
    ),
    (
      vec![
        "edit",
        "schema",
        "fix-command.other/caller",
        "--code",
        "quote $ Fn (-> $ List Number)",
      ],
      "type consumer",
    ),
    (
      vec![
        "edit",
        "def",
        "fix-command.main/rename-shadow",
        "--code",
        "quote $ defn rename-shadow (rename-old) , rename-old",
      ],
      "create shadowed local",
    ),
    (
      vec![
        "edit",
        "schema",
        "fix-command.main/rename-shadow",
        "--code",
        "quote $ Fn Dynamic (-> Dynamic)",
      ],
      "type shadowed local",
    ),
  ] {
    assert_success(&run_calcit(&snapshot, &args), context);
  }

  let preview = run_fix(
    &snapshot,
    &[
      "--rule",
      "rename-definition-v1",
      "--ns",
      "fix-command.main",
      "--def",
      "rename-old",
      "--to",
      "rename-new",
      "--format",
      "json",
    ],
  );
  assert_success(&preview, "semantic rename preview");
  let preview_report = parse_stdout(&preview);
  assert_eq!(preview_report["data"]["changed"], true);
  assert_eq!(preview_report["data"]["validation"]["checked_operations"], 4);
  assert_eq!(preview_report["data"]["suggestions"].as_array().map(Vec::len), Some(4));

  let applied = run_fix(
    &snapshot,
    &[
      "--rule",
      "rename-definition-v1",
      "--ns",
      "fix-command.main",
      "--def",
      "rename-old",
      "--to",
      "rename-new",
      "--apply",
      "--allow-no-vcs",
      "--format",
      "json",
    ],
  );
  assert_success(&applied, "semantic rename apply");
  let updated = fs::read_to_string(&snapshot).expect("updated snapshot should read");
  assert!(updated.contains("'rename-new $ %{} 'CodeEntry"));
  assert!(updated.contains("defn rename-new (x) + x 1"));
  assert!(updated.contains("fix-command.main/rename-new 1"));
  assert!(updated.contains("m/rename-new 2"));
  assert!(updated.contains("defn rename-shadow (rename-old) rename-old"));
  assert!(!updated.contains("fix-command.main :refer"));
  assert_success(&run_calcit(&snapshot, &["--check-only"]), "strict check after semantic rename");

  let repeated = run_fix(
    &snapshot,
    &[
      "--rule",
      "rename-definition-v1",
      "--ns",
      "fix-command.main",
      "--def",
      "rename-old",
      "--to",
      "rename-new",
      "--format",
      "json",
    ],
  );
  assert_success(&repeated, "semantic rename repeat");
  assert_eq!(parse_stdout(&repeated)["data"]["changed"], false);
}

#[test]
fn semantic_rename_updates_attached_tests_and_examples_atomically() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/fix-command.cirru", &snapshot).expect("fixture should copy");
  for (args, context) in [
    (
      vec![
        "edit",
        "def",
        "fix-command.main/rename-old",
        "--code",
        "quote $ defn rename-old (x) + x 1",
      ],
      "create rename source",
    ),
    (
      vec![
        "edit",
        "schema",
        "fix-command.main/rename-old",
        "--code",
        "quote $ Fn Number (-> Number)",
      ],
      "type rename source",
    ),
    (
      vec![
        "edit",
        "def",
        "fix-command.main/caller",
        "--code",
        "quote $ defn caller () rename-old 1",
      ],
      "create caller",
    ),
    (
      vec!["edit", "schema", "fix-command.main/caller", "--code", "quote $ Fn (-> Number)"],
      "type caller",
    ),
    (
      vec![
        "edit",
        "add-test",
        "fix-command.main/caller",
        "calls-old",
        "--tags",
        "fast,semantic",
        "--code",
        "quote $ = (rename-old 1) 2",
      ],
      "attach target-using test",
    ),
    (
      vec![
        "edit",
        "meta",
        "fix-command.main/caller",
        "--add-example",
        "--code",
        "quote $ = (rename-old 2) 3",
      ],
      "attach target-using example",
    ),
    (
      vec![
        "edit",
        "add-test",
        "fix-command.main/caller",
        "shadows-old",
        "--code",
        "quote $ let\n    rename-old 1\n  = rename-old 1",
      ],
      "attach locally shadowed test",
    ),
  ] {
    assert_success(&run_calcit(&snapshot, &args), context);
  }
  let preview = run_fix(
    &snapshot,
    &[
      "--rule",
      "rename-definition-v1",
      "--ns",
      "fix-command.main",
      "--def",
      "rename-old",
      "--to",
      "rename-new",
      "--format",
      "json",
    ],
  );
  assert_success(&preview, "attached-source semantic rename preview");
  let preview_report = parse_stdout(&preview);
  assert_eq!(preview_report["data"]["validation"]["checked_operations"], 4);
  let paths = preview_report["data"]["suggestions"]
    .as_array()
    .expect("suggestions should be an array")
    .iter()
    .filter_map(|suggestion| suggestion["path"].as_str())
    .collect::<Vec<_>>();
  assert!(paths.contains(&"tests.calls-old"), "paths: {paths:?}");
  assert!(paths.contains(&"examples"), "paths: {paths:?}");

  let applied = run_fix(
    &snapshot,
    &[
      "--rule",
      "rename-definition-v1",
      "--ns",
      "fix-command.main",
      "--def",
      "rename-old",
      "--to",
      "rename-new",
      "--apply",
      "--allow-no-vcs",
      "--format",
      "json",
    ],
  );
  assert_success(&applied, "attached-source semantic rename apply");
  let updated = fs::read_to_string(&snapshot).expect("updated snapshot should read");
  assert!(updated.contains("fix-command.main/rename-new 1"), "snapshot:\n{updated}");
  assert!(updated.contains("fix-command.main/rename-new 2"), "snapshot:\n{updated}");
  assert!(updated.contains("= rename-old 1"), "snapshot:\n{updated}");
  assert!(updated.contains(":tags $ #{} :fast :semantic"), "snapshot:\n{updated}");
  assert_success(
    &run_calcit(&snapshot, &["test", "fix-command.main/caller", "--require-match"]),
    "renamed attached test",
  );
  assert_success(
    &run_calcit(
      &snapshot,
      &["analyze", "check-examples", "--ns", "fix-command.main", "--def", "caller"],
    ),
    "renamed attached example",
  );
}

#[test]
fn semantic_rename_rejects_quoted_attached_source_without_partial_writes() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/fix-command.cirru", &snapshot).expect("fixture should copy");
  for (args, context) in [
    (
      vec![
        "edit",
        "def",
        "fix-command.main/rename-old",
        "--code",
        "quote $ defn rename-old (x) + x 1",
      ],
      "create quoted-boundary rename source",
    ),
    (
      vec![
        "edit",
        "schema",
        "fix-command.main/rename-old",
        "--code",
        "quote $ Fn Number (-> Number)",
      ],
      "type quoted-boundary rename source",
    ),
    (
      vec![
        "edit",
        "add-test",
        "fix-command.main/rename-old",
        "quoted-old-name",
        "--code",
        "quote $ quote rename-old",
      ],
      "attach quoted target name",
    ),
  ] {
    assert_success(&run_calcit(&snapshot, &args), context);
  }
  let before = fs::read(&snapshot).expect("snapshot should read before rejected rename");
  let rejected = run_fix(
    &snapshot,
    &[
      "--rule",
      "rename-definition-v1",
      "--ns",
      "fix-command.main",
      "--def",
      "rename-old",
      "--to",
      "rename-new",
      "--apply",
      "--allow-no-vcs",
      "--format",
      "json",
    ],
  );
  assert!(!rejected.status.success());
  let stderr = String::from_utf8_lossy(&rejected.stderr);
  assert!(stderr.contains("quoted-old-name"), "stderr: {stderr}");
  assert!(stderr.contains("quoted source contains"), "stderr: {stderr}");
  assert_eq!(fs::read(&snapshot).expect("rejected snapshot should read"), before);
}

#[test]
fn semantic_rename_updates_schema_type_refs_atomically() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/fix-command.cirru", &snapshot).expect("fixture should copy");
  for (args, context) in [
    (
      vec![
        "edit",
        "def",
        "fix-command.main/RenameType",
        "--code",
        "quote $ defstruct RenameType",
      ],
      "create rename type",
    ),
    (
      vec![
        "edit",
        "def",
        "fix-command.main/typed-value",
        "--code",
        "quote $ defn typed-value (value) , 1",
      ],
      "create typed value",
    ),
    (
      vec![
        "edit",
        "schema",
        "fix-command.main/typed-value",
        "--code",
        "quote $ Fn RenameType (-> Number)",
      ],
      "reference rename type from schema",
    ),
  ] {
    assert_success(&run_calcit(&snapshot, &args), context);
  }

  let preview = run_fix(
    &snapshot,
    &[
      "--rule",
      "rename-definition-v1",
      "--ns",
      "fix-command.main",
      "--def",
      "RenameType",
      "--to",
      "RenamedType",
      "--format",
      "json",
    ],
  );
  assert_success(&preview, "schema semantic rename preview");
  let preview_report = parse_stdout(&preview);
  assert_eq!(preview_report["data"]["validation"]["checked_operations"], 2);
  let schema_suggestion = preview_report["data"]["suggestions"]
    .as_array()
    .and_then(|suggestions| suggestions.iter().find(|suggestion| suggestion["path"] == "schema"))
    .expect("schema rewrite should be included");
  assert_eq!(schema_suggestion["origin_chain"][0]["kind"], "resolved-schema-type");
  assert_eq!(schema_suggestion["origin_chain"][0]["occurrences"], 1);

  let applied = run_fix(
    &snapshot,
    &[
      "--rule",
      "rename-definition-v1",
      "--ns",
      "fix-command.main",
      "--def",
      "RenameType",
      "--to",
      "RenamedType",
      "--apply",
      "--allow-no-vcs",
      "--format",
      "json",
    ],
  );
  assert_success(&applied, "schema semantic rename apply");
  let updated = fs::read_to_string(&snapshot).expect("updated snapshot should read");
  assert!(updated.contains("defstruct RenamedType"), "snapshot:\n{updated}");
  assert!(updated.contains("fix-command.main/RenamedType"), "snapshot:\n{updated}");
  assert!(!updated.contains("'RenameType"), "snapshot:\n{updated}");
  assert_success(&run_calcit(&snapshot, &["--check-only"]), "strict check after schema rename");
}

#[test]
fn semantic_rename_updates_schema_trait_bounds_atomically() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/fix-command.cirru", &snapshot).expect("fixture should copy");
  for (args, context) in [
    (
      vec![
        "edit",
        "def",
        "fix-command.main/RenameTrait",
        "--code",
        "quote $ deftrait RenameTrait (.show AnyFn)",
      ],
      "create rename trait",
    ),
    (
      vec![
        "edit",
        "def",
        "fix-command.main/trait-bound-value",
        "--code",
        "quote $ defn trait-bound-value (value) value",
      ],
      "create trait-bound value",
    ),
    (
      vec![
        "edit",
        "schema",
        "fix-command.main/trait-bound-value",
        "--code",
        "quote $ Fn T (-> T) (:generics T) (:where $ T RenameTrait)",
      ],
      "reference rename trait from schema bound",
    ),
  ] {
    assert_success(&run_calcit(&snapshot, &args), context);
  }

  let applied = run_fix(
    &snapshot,
    &[
      "--rule",
      "rename-definition-v1",
      "--ns",
      "fix-command.main",
      "--def",
      "RenameTrait",
      "--to",
      "RenamedTrait",
      "--apply",
      "--allow-no-vcs",
      "--format",
      "json",
    ],
  );
  assert_success(&applied, "trait-bound semantic rename apply");
  let applied_report = parse_stdout(&applied);
  assert_eq!(applied_report["data"]["validation"]["checked_operations"], 2);
  let updated = fs::read_to_string(&snapshot).expect("updated snapshot should read");
  assert!(updated.contains("deftrait RenamedTrait"), "snapshot:\n{updated}");
  assert!(updated.contains(":where $ T RenamedTrait"), "snapshot:\n{updated}");
  assert!(!updated.contains("T RenameTrait"), "snapshot:\n{updated}");
  assert_success(&run_calcit(&snapshot, &["--check-only"]), "strict check after trait-bound rename");
}

#[test]
fn value_to_zero_arg_fn_updates_resolved_reads_atomically() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/fix-command.cirru", &snapshot).expect("fixture should copy");
  for (args, context) in [
    (
      vec![
        "edit",
        "def",
        "fix-command.main/deferred-number",
        "--code",
        "quote $ def deferred-number 41",
      ],
      "create value definition",
    ),
    (
      vec!["edit", "schema", "fix-command.main/deferred-number", "--code", "quote 'Number"],
      "type value definition",
    ),
    (
      vec![
        "edit",
        "def",
        "fix-command.main/main!",
        "--code",
        "quote $ defn main! () deferred-number",
        "--overwrite",
      ],
      "make the native and JavaScript entry read the value",
    ),
    (
      vec!["edit", "schema", "fix-command.main/main!", "--code", "quote $ Fn (-> Number)"],
      "type the value-reading entry",
    ),
    (
      vec![
        "edit",
        "def",
        "fix-command.main/read-deferred-number",
        "--code",
        "quote $ defn read-deferred-number () + deferred-number 1",
      ],
      "create value reader",
    ),
    (
      vec![
        "edit",
        "schema",
        "fix-command.main/read-deferred-number",
        "--code",
        "quote $ Fn (-> Number)",
      ],
      "type value reader",
    ),
    (
      vec![
        "edit",
        "add-test",
        "fix-command.main/read-deferred-number",
        "reads-converted-value",
        "--code",
        "quote $ = deferred-number 41",
        "--tags",
        "semantic,fast",
      ],
      "attach direct value-read test",
    ),
    (
      vec![
        "edit",
        "meta",
        "fix-command.main/read-deferred-number",
        "--examples",
        "--code",
        "quote $ + deferred-number 2",
      ],
      "attach direct value-read example",
    ),
  ] {
    assert_success(&run_calcit(&snapshot, &args), context);
  }

  let preview = run_fix(
    &snapshot,
    &[
      "--rule",
      "value-to-zero-arg-fn-v1",
      "--ns",
      "fix-command.main",
      "--def",
      "deferred-number",
      "--format",
      "json",
    ],
  );
  assert_success(&preview, "value-to-function preview");
  let report = parse_stdout(&preview);
  assert_eq!(report["data"]["changed"], true);
  assert!(
    report["data"]["suggestions"]
      .as_array()
      .is_some_and(|items| items.iter().any(|item| item["origin_chain"][0]["kind"] == "resolved-value-read"))
  );

  let applied = run_fix(
    &snapshot,
    &[
      "--rule",
      "value-to-zero-arg-fn-v1",
      "--ns",
      "fix-command.main",
      "--def",
      "deferred-number",
      "--apply",
      "--allow-no-vcs",
      "--format",
      "json",
    ],
  );
  assert_success(&applied, "value-to-function apply");
  let updated = fs::read_to_string(&snapshot).expect("updated snapshot should read");
  assert!(updated.contains("defn deferred-number () 41"), "snapshot:\n{updated}");
  assert!(updated.contains("+ (deferred-number) 1"), "snapshot:\n{updated}");
  assert!(updated.contains(":tags $ #{} :fast :semantic"), "snapshot:\n{updated}");
  assert_success(
    &run_calcit(&snapshot, &["test", "fix-command.main/read-deferred-number", "--require-match"]),
    "converted attached test",
  );
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "analyze",
        "check-examples",
        "--ns",
        "fix-command.main",
        "--def",
        "read-deferred-number",
      ],
    ),
    "converted attached example",
  );
  assert_success(&run_calcit(&snapshot, &[]), "converted native entry");
  let js_output = directory.path().join("js-out");
  assert_success(
    &run_calcit_with_emit_path(&snapshot, &js_output, &["js"]),
    "converted JavaScript entry codegen",
  );
  assert!(js_output.join("fix-command.main.mjs").is_file());

  let repeated = run_fix(
    &snapshot,
    &[
      "--rule",
      "value-to-zero-arg-fn-v1",
      "--ns",
      "fix-command.main",
      "--def",
      "deferred-number",
      "--format",
      "json",
    ],
  );
  assert_success(&repeated, "idempotent value-to-function preview");
  assert_eq!(parse_stdout(&repeated)["data"]["changed"], false);
}

#[test]
fn value_to_zero_arg_fn_rejects_quoted_references_without_writing() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/fix-command.cirru", &snapshot).expect("fixture should copy");
  for (args, context) in [
    (
      vec![
        "edit",
        "def",
        "fix-command.main/deferred-data",
        "--code",
        "quote $ def deferred-data 1",
      ],
      "create quoted-boundary value",
    ),
    (
      vec![
        "edit",
        "def",
        "fix-command.main/quoted-deferred-data",
        "--code",
        "quote $ def quoted-deferred-data $ quote deferred-data",
      ],
      "create quoted target name",
    ),
  ] {
    assert_success(&run_calcit(&snapshot, &args), context);
  }
  let before = fs::read(&snapshot).expect("snapshot should read before rejected refactor");
  let rejected = run_fix(
    &snapshot,
    &[
      "--rule",
      "value-to-zero-arg-fn-v1",
      "--ns",
      "fix-command.main",
      "--def",
      "deferred-data",
      "--apply",
      "--allow-no-vcs",
      "--format",
      "json",
    ],
  );
  assert!(!rejected.status.success());
  assert!(String::from_utf8_lossy(&rejected.stderr).contains("quoted source contains"));
  assert_eq!(fs::read(&snapshot).expect("rejected snapshot should read"), before);
}

#[test]
fn value_to_zero_arg_fn_rejects_direct_macro_references_without_writing() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/fix-command.cirru", &snapshot).expect("fixture should copy");
  for (args, context) in [
    (
      vec![
        "edit",
        "def",
        "fix-command.main/deferred-syntax-value",
        "--code",
        "quote $ def deferred-syntax-value 1",
      ],
      "create macro-referenced value",
    ),
    (
      vec![
        "edit",
        "def",
        "fix-command.main/read-deferred-syntax",
        "--code",
        "quote $ defmacro read-deferred-syntax () deferred-syntax-value",
      ],
      "create direct macro reference",
    ),
  ] {
    assert_success(&run_calcit(&snapshot, &args), context);
  }
  let before = fs::read(&snapshot).expect("snapshot should read before rejected refactor");
  let rejected = run_fix(
    &snapshot,
    &[
      "--rule",
      "value-to-zero-arg-fn-v1",
      "--ns",
      "fix-command.main",
      "--def",
      "deferred-syntax-value",
      "--apply",
      "--allow-no-vcs",
      "--format",
      "json",
    ],
  );
  assert!(!rejected.status.success());
  assert!(String::from_utf8_lossy(&rejected.stderr).contains("macro source may produce"));
  assert_eq!(fs::read(&snapshot).expect("rejected snapshot should read"), before);
}

#[test]
fn value_to_zero_arg_fn_wraps_reads_used_as_callees() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/fix-command.cirru", &snapshot).expect("fixture should copy");
  for (args, context) in [
    (
      vec![
        "edit",
        "def",
        "fix-command.main/stored-adder",
        "--code",
        "quote $ def stored-adder $ fn (x) + x 1",
      ],
      "create function-valued definition",
    ),
    (
      vec![
        "edit",
        "schema",
        "fix-command.main/stored-adder",
        "--code",
        "quote $ Fn Number (-> Number)",
      ],
      "type function-valued definition",
    ),
    (
      vec![
        "edit",
        "def",
        "fix-command.main/call-stored-adder",
        "--code",
        "quote $ defn call-stored-adder () stored-adder 1",
      ],
      "create stored function caller",
    ),
    (
      vec![
        "edit",
        "schema",
        "fix-command.main/call-stored-adder",
        "--code",
        "quote $ Fn (-> Number)",
      ],
      "type stored function caller",
    ),
    (
      vec![
        "edit",
        "add-test",
        "fix-command.main/call-stored-adder",
        "calls-wrapped-callee",
        "--code",
        "quote $ = (call-stored-adder) 2",
      ],
      "attach caller behavior test",
    ),
  ] {
    assert_success(&run_calcit(&snapshot, &args), context);
  }

  let applied = run_fix(
    &snapshot,
    &[
      "--rule",
      "value-to-zero-arg-fn-v1",
      "--ns",
      "fix-command.main",
      "--def",
      "stored-adder",
      "--apply",
      "--allow-no-vcs",
      "--format",
      "json",
    ],
  );
  assert_success(&applied, "callee-position value-to-function apply");
  let updated = fs::read_to_string(&snapshot).expect("updated snapshot should read");
  assert!(updated.contains("defn stored-adder ()"), "snapshot:\n{updated}");
  assert!(updated.contains("(stored-adder) 1"), "snapshot:\n{updated}");
  assert_success(
    &run_calcit(&snapshot, &["test", "fix-command.main/call-stored-adder", "--require-match"]),
    "wrapped callee behavior",
  );
}
