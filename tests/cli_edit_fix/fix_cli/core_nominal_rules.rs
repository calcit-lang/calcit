use calcit::test_support::{CheckOptions, InProcessSession};

use super::*;

#[test]
fn fix_preview_apply_and_repeat_are_revision_safe() {
  let (_directory, snapshot) = copy_fixture("tests/fixtures/fix-command.cirru");
  let original = fs::read(&snapshot).expect("fixture should read");

  let human = run_fix(&snapshot, &["--ns", "fix-command.main", "--def", "fixable"]);
  assert_success(&human, "human preview");
  let human_stdout = String::from_utf8_lossy(&human.stdout);
  assert!(human_stdout.starts_with("# Compiler-guided source fixes\n"));
  assert!(human_stdout.contains("## Suggestion 1\n"));
  assert!(human_stdout.contains("### Before\n\n- node kind: `leaf`\n\n```cirru\n"));
  assert!(human_stdout.contains("### After\n\n- node kind: `leaf`\n\n```cirru\n"));
  assert_eq!(fs::read(&snapshot).expect("human preview should not write"), original);

  let edn = run_fix(&snapshot, &["--ns", "fix-command.main", "--def", "fixable", "--format", "edn"]);
  assert_success(&edn, "EDN preview");
  let edn_value = cirru_edn::parse(&String::from_utf8_lossy(&edn.stdout)).expect("fix EDN should parse");
  let cirru_edn::Edn::Map(edn_map) = edn_value else {
    panic!("fix EDN should be a map");
  };
  assert_eq!(edn_map.get(&cirru_edn::Edn::tag("command")), Some(&cirru_edn::Edn::str("fix")));
  assert_eq!(fs::read(&snapshot).expect("EDN preview should not write"), original);

  let args = ["--ns", "fix-command.main", "--def", "fixable", "--format", "json"];
  let preview_json = run_fix_json(&snapshot, &args, "JSON preview");
  assert_eq!(preview_json["command"], "fix");
  assert_eq!(preview_json["data"]["mode"], "preview");
  assert_eq!(preview_json["data"]["changed"], true);
  assert_eq!(preview_json["data"]["suggestions"][0]["rule_id"], "removed-data-api-v1");
  assert_eq!(
    preview_json["data"]["suggestions"][0]["source_file"],
    snapshot.to_string_lossy().as_ref()
  );
  assert_eq!(preview_json["data"]["suggestions"][0]["replacement"]["value"], "&enum:definition");
  assert_eq!(preview_json["data"]["validation"]["status"], "passed");
  assert_eq!(preview_json["data"]["validation"]["staged_scope_preprocess"], true);
  assert_eq!(preview_json["data"]["validation"]["checked_operations"], 1);
  assert_eq!(fs::read(&snapshot).expect("preview fixture should read"), original);

  let revision = preview_json["revision"].as_str().expect("preview revision should be a string");
  let no_vcs = run_fix(
    &snapshot,
    &[
      "--ns",
      "fix-command.main",
      "--def",
      "fixable",
      "--apply",
      "--expect-revision",
      revision,
      "--format",
      "json",
    ],
  );
  assert!(!no_vcs.status.success());
  assert!(String::from_utf8_lossy(&no_vcs.stderr).contains("--allow-no-vcs"));
  assert_eq!(fs::read(&snapshot).expect("no-vcs fixture should read"), original);

  let stale = run_fix(
    &snapshot,
    &[
      "--ns",
      "fix-command.main",
      "--def",
      "fixable",
      "--apply",
      "--allow-no-vcs",
      "--expect-revision",
      "md5:stale",
      "--format",
      "json",
    ],
  );
  assert!(!stale.status.success());
  assert_eq!(fs::read(&snapshot).expect("stale fixture should read"), original);

  let applied_json = apply_fix_json(&snapshot, &args, revision, "apply fixable");
  assert_eq!(applied_json["data"]["mode"], "apply");
  assert_eq!(applied_json["data"]["changed"], true);
  let updated = fs::read_to_string(&snapshot).expect("updated fixture should read");
  assert!(updated.contains("&enum:definition value"));
  assert!(!updated.contains("defn fixable (value) (&tuple:enum value)"));
  assert!(updated.contains("defn shadowed (&tuple:enum value) (&tuple:enum value)"));
  assert_success(
    &run_calcit(&snapshot, &["test", "fix-command.main/fixable", "--require-match"]),
    "Calcit definition test",
  );

  let repeated_json = run_fix_json(&snapshot, &args, "repeat fixable");
  assert_eq!(repeated_json["data"]["changed"], false);
  assert_eq!(repeated_json["data"]["validation"]["status"], "not-needed");
  assert_eq!(repeated_json["data"]["validation"]["staged_scope_preprocess"], false);
  assert_eq!(repeated_json["data"]["validation"]["checked_operations"], 0);
  assert_eq!(repeated_json["data"]["suggestions"].as_array().map(Vec::len), Some(0));
}

#[test]
fn local_binding_with_a_removed_core_name_is_not_rewritten() {
  let (_directory, snapshot) = copy_fixture("tests/fixtures/fix-command.cirru");
  let report = run_fix_json(
    &snapshot,
    &["--ns", "fix-command.main", "--def", "shadowed", "--format", "json"],
    "shadowed preview",
  );
  assert_eq!(report["data"]["changed"], false);
  assert_eq!(report["data"]["suggestions"].as_array().map(Vec::len), Some(0));
}

#[test]
fn staged_fix_rejects_a_new_compiler_warning_without_writing() {
  let (_directory, snapshot) = copy_fixture("tests/fixtures/fix-command.cirru");
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "schema",
        "fix-command.main/fixable",
        "--code",
        "quote $ Fn (Option Number) (-> $ Option Tag)",
      ],
    ),
    "schema setup",
  );
  let before = fs::read(&snapshot).expect("fixture should read before rejected preview");

  let preview = run_fix(&snapshot, &["--ns", "fix-command.main", "--def", "fixable", "--format", "json"]);
  assert!(!preview.status.success());
  assert!(String::from_utf8_lossy(&preview.stderr).contains("E_FN_RETURN_TYPE_MISMATCH"));
  assert_eq!(fs::read(&snapshot).expect("rejected fixture should read"), before);
}

#[test]
fn retired_fix_rules_are_rejected_and_point_to_upgrade_docs() {
  let (_directory, snapshot) = copy_fixture("tests/fixtures/fix-command.cirru");
  let before = fs::read(&snapshot).expect("fixture should read");
  let cases: &[(&[&str], &[&str])] = &[
    (
      &["--rule", "tag-match-to-match-v1", "--format", "json"],
      &["Unknown fix rule `tag-match-to-match-v1`", "docs/run/upgrade-history.md"],
    ),
    (
      &["--rule", "core-list-fold-v1", "--include-attached", "--format", "json"],
      &["Unknown fix rule `core-list-fold-v1`", "docs/run/upgrade-history.md"],
    ),
    (
      &[
        "--rule",
        "optional-parameters-v1",
        "--ns",
        "fix-command.main",
        "--def",
        "ambiguous",
        "--format",
        "json",
      ],
      &["Unknown fix rule `optional-parameters-v1`", "docs/run/upgrade-history.md"],
    ),
    (
      &["--rule", "core-option-method-v1", "--format", "json"],
      &["0.79.0", "0.78.x", "docs/run/upgrade.md"],
    ),
    (
      &["--rule", "core-result-method-v1", "--format", "json"],
      &["0.79.0", "0.78.x", "docs/run/upgrade.md"],
    ),
    (
      &["--rule", "core-identity-conversion-v1", "--format", "json"],
      &["0.79.0", "0.78.x", "docs/run/upgrade.md"],
    ),
    (
      &["--rule", "js-ffi-namespace-v1", "--format", "json"],
      &["0.79.0", "0.78.x", "docs/run/upgrade.md"],
    ),
    (
      &["--rule", "legacy-comment-nil-v1", "--format", "json"],
      &["0.79.0", "0.78.x", "docs/run/upgrade.md"],
    ),
    (
      &["--preset", "core-api-0.28-v1", "--format", "json"],
      &["0.79.0", "0.78.x", "docs/run/upgrade.md"],
    ),
    (
      &["--preset", "core-api-0.29-v1", "--format", "json"],
      &["0.79.0", "0.78.x", "docs/run/upgrade.md"],
    ),
  ];
  for (args, expected_snippets) in cases {
    let output = run_fix(&snapshot, args);
    assert!(!output.status.success(), "{args:?} must be rejected");
    let stderr = String::from_utf8_lossy(&output.stderr);
    for snippet in *expected_snippets {
      assert!(stderr.contains(snippet), "{args:?} missing `{snippet}` in stderr: {stderr}");
    }
  }
  assert_eq!(fs::read(&snapshot).expect("fixture should remain readable"), before);
}

#[test]
fn empty_option_helpers_infer_fallback_type_for_both_constructor_spellings() {
  for definition in ["infer-none-fallback", "infer-named-none-fallback"] {
    let target = format!("test-types-inference.main/{definition}");
    let result = run_calcit(
      Path::new("calcit/test-types-inference.cirru"),
      &["query", "type-at", &target, "--path", "@3", "--format", "json"],
    );
    assert_success(&result, "empty Option fallback type query");
    let report = parse_stdout(&result);
    assert_eq!(report["data"]["inferred_type"], "Number", "{report}");
    assert_eq!(report["data"]["confidence"], "exact", "{report}");
  }
}

#[test]
fn result_success_with_dynamic_payload_stays_open_across_fallback() {
  for (definition, path, expected_type, expected_confidence) in [
    ("infer-later-dynamic-generic", "@3", "Dynamic", Some("unknown")),
    ("infer-result-ok-open", "@3", "Dynamic", Some("unknown")),
    ("infer-named-result-ok-open", "@3", "Dynamic", Some("unknown")),
    ("infer-result-ok-concrete", "@3", "Number", Some("exact")),
    ("infer-named-result-ok-concrete", "@3", "Number", Some("exact")),
    ("infer-result-err-fallback", "@3", "Number", Some("exact")),
    ("infer-named-result-err-fallback", "@3", "Number", Some("exact")),
    ("infer-result-err-fallback", "@3.1", "calcit.core/Result Never Number", None),
  ] {
    let target = format!("test-types-inference.main/{definition}");
    let result = run_calcit(
      Path::new("calcit/test-types-inference.cirru"),
      &["query", "type-at", &target, "--path", path, "--format", "json"],
    );
    assert_success(&result, "Result success and fallback type query");
    let report = parse_stdout(&result);
    assert_eq!(report["data"]["inferred_type"], expected_type, "{target} {path}: {report}");
    if let Some(confidence) = expected_confidence {
      assert_eq!(report["data"]["confidence"], confidence, "{target} {path}: {report}");
    }
  }
}

#[test]
fn strict_result_success_consumption_rejects_dynamic_payload() {
  let mut session = InProcessSession::new();
  let outcome = session
    .check_snapshot_edn(
      r#"
{} (:package |app)
  :entries $ {}
    :default $ {} (:init-fn 'app.main/consume-open-result) (:mode :native) (:reload-fn 'app.main/consume-open-result) (:modules $ []) (:type-slots $ {})
  :files $ {}
    |app.main $ %{} :FileEntry
      :ns $ %{} :CodeEntry (:doc |) (:schema nil) (:code $ quote (ns app.main))
      :defs $ {}
        |consume-open-result $ %{} :CodeEntry (:doc |) (:schema $ quote (Fn Dynamic (-> Number)))
          :code $ quote $ defn consume-open-result (value) ((result:unwrap-or (Result :ok value) 7) .add 1)
"#,
      &CheckOptions::new(),
    )
    .expect("snapshot EDN should parse");
  assert!(
    !outcome.is_ok() && outcome.has_diagnostic_code("E_DYNAMIC_METHOD_DISPATCH") && outcome.has_message_containing(".add"),
    "Dynamic success payload must not become a statically callable Number: {:?}",
    outcome.all_diagnostics()
  );
}

#[test]
fn imported_callable_return_keeps_its_declaration_namespace() {
  let (_directory, snapshot) = copy_fixture("tests/fixtures/fix-command.cirru");
  apply_edit_transaction(
    &snapshot,
    &[
      &["edit", "add-ns", "fix-command.foreign"],
      &[
        "edit",
        "def",
        "fix-command.foreign/Option",
        "--code",
        "quote $ defenum Option ([] 'T) (:some 'T) (:none)",
      ],
      &["edit", "schema", "fix-command.foreign/Option", "--code", "quote EnumDef"],
      &[
        "edit",
        "def",
        "fix-command.foreign/make-option",
        "--code",
        "quote $ defn make-option () $ Option :some 2",
      ],
      &[
        "edit",
        "schema",
        "fix-command.foreign/make-option",
        "--code",
        "quote $ Fn (-> $ Option Number)",
      ],
      &[
        "edit",
        "def",
        "fix-command.main/foreign-value",
        "--code",
        "quote $ defn foreign-value () $ fix-command.foreign/make-option",
      ],
      &[
        "edit",
        "schema",
        "fix-command.main/foreign-value",
        "--code",
        "quote $ Fn (-> $ fix-command.foreign/Option Number)",
      ],
      &[
        "edit",
        "def",
        "fix-command.foreign/make-option-hinted",
        "--code",
        "quote $ defn make-option-hinted () (fn-type $ Fn (-> $ Option Number)) $ Option :some 3",
      ],
      &[
        "edit",
        "def",
        "fix-command.main/foreign-hinted-value",
        "--code",
        "quote $ defn foreign-hinted-value () $ fix-command.foreign/make-option-hinted",
      ],
      &[
        "edit",
        "def",
        "fix-command.foreign/pass-through",
        "--code",
        "quote $ defn pass-through (value) value",
      ],
      &[
        "edit",
        "schema",
        "fix-command.foreign/pass-through",
        "--code",
        "quote $ Fn T (-> T) (:generics T)",
      ],
      &[
        "edit",
        "def",
        "fix-command.main/Option",
        "--code",
        "quote $ defenum Option ([] 'T) (:some 'T) (:none)",
      ],
      &["edit", "schema", "fix-command.main/Option", "--code", "quote EnumDef"],
      &[
        "edit",
        "def",
        "fix-command.main/passed-option",
        "--code",
        "quote $ defn passed-option () $ fix-command.foreign/pass-through $ assert-type (fix-command.main/Option :some 4) $ quote $ fix-command.main/Option Number",
      ],
    ],
    "install cross-namespace callable fixture",
  );

  let query = run_calcit(
    &snapshot,
    &[
      "query",
      "type-at",
      "fix-command.main/foreign-value",
      "--path",
      "@3",
      "--format",
      "json",
    ],
  );
  assert_success(&query, "query imported callable return type");
  let report = parse_stdout(&query);
  assert_eq!(report["data"]["inferred_type"], "fix-command.foreign/Option Number", "{report}");
  assert!(
    report["data"]["static_methods"].as_array().is_none_or(|methods| !methods
      .iter()
      .any(|method| method["name"] == ".unwrap" && method["status"] == "proven")),
    "foreign Option must not inherit core methods: {report}"
  );

  for (target, expected) in [
    ("fix-command.main/foreign-hinted-value", "fix-command.foreign/Option Number"),
    ("fix-command.main/passed-option", "fix-command.main/Option Number"),
  ] {
    let out = run_calcit(&snapshot, &["query", "type-at", target, "--path", "@3", "--format", "json"]);
    assert_success(&out, target);
    assert_eq!(parse_stdout(&out)["data"]["inferred_type"], expected);
  }
}
