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
      &["0.48.0", "Option<T>", "docs/run/upgrade.md"],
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
fn core_nominal_previews_skip_unrelated_type_slot_declarations() {
  let (_directory, snapshot) = copy_fixture("tests/fixtures/fix-command.cirru");
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "def",
        "fix-command.main/declare-dispatch-slot",
        "--code",
        "quote $ deftype-slot :dispatch-op",
      ],
    ),
    "install type-slot declaration",
  );
  let api_report = run_fix_json(
    &snapshot,
    &["--preset", "core-api-0.28-v1", "--ns", "fix-command.main", "--format", "json"],
    "whole-namespace API preview with unrelated type slot",
  );
  assert_eq!(api_report["data"]["suggestions"], serde_json::json!([]));
  let before = fs::read(&snapshot).expect("snapshot should read");
  for rule in ["core-option-method-v1", "core-result-method-v1"] {
    let report = run_fix_json(
      &snapshot,
      &["--rule", rule, "--include-attached", "--format", "json"],
      "project-wide nominal method preview with unrelated type slot",
    );
    assert_eq!(report["diagnostics"], serde_json::json!([]));
    assert_eq!(report["data"]["suggestions"], serde_json::json!([]));
    assert_eq!(fs::read(&snapshot).expect("snapshot should read"), before);
  }
  apply_edit_transaction(
    &snapshot,
    &[
      &[
        "edit",
        "def",
        "fix-command.main/option-candidate",
        "--code",
        "quote $ defn option-candidate () $ calcit.core/option:some? $ Option :some 1",
      ],
      &[
        "edit",
        "def",
        "fix-command.main/result-candidate",
        "--code",
        "quote $ defn result-candidate () $ calcit.core/result:ok? $ Result :ok 1",
      ],
    ],
    "install real candidates",
  );
  let before = fs::read(&snapshot).expect("snapshot should read");
  for (rule, definition, short_name) in [
    ("core-option-method-v1", "fix-command.main/option-candidate", "option-candidate"),
    ("core-result-method-v1", "fix-command.main/result-candidate", "result-candidate"),
  ] {
    let report = run_fix_json(
      &snapshot,
      &[
        "--rule",
        rule,
        "--ns",
        "fix-command.main",
        "--def",
        short_name,
        "--include-attached",
        "--format",
        "json",
      ],
      "qualified candidate preview with unrelated type slot",
    );
    let suggestions = report["data"]["suggestions"].as_array().expect("suggestions should be an array");
    assert_eq!(suggestions.len(), 1, "report: {report}");
    assert_eq!(suggestions[0]["definition"], definition);
    assert_eq!(suggestions[0]["applicability"], "machine-applicable");
    assert_eq!(report["data"]["validation"]["status"], "passed");
    assert_eq!(fs::read(&snapshot).expect("snapshot should read"), before);
  }
}

#[test]
fn core_option_method_rule_uses_proven_receiver_and_is_idempotent() {
  let (_directory, snapshot) = copy_fixture("tests/fixtures/fix-command.cirru");
  apply_edit_transaction(
    &snapshot,
    &[
      &[
        "edit",
        "def",
        "fix-command.main/option-methods",
        "--code",
        "quote $ defn option-methods (opt) (+ (option:unwrap opt) (option:unwrap-or opt 0))",
      ],
      &[
        "edit",
        "schema",
        "fix-command.main/option-methods",
        "--code",
        "quote $ Fn (Option Number) (-> Number)",
      ],
      &[
        "edit",
        "add-test",
        "fix-command.main/option-methods",
        "typed-option-result",
        "--code",
        "quote $ assert= 4 $ option-methods $ Option :some 2",
      ],
    ],
    "install Option helper fixture",
  );

  let args = [
    "--rule",
    "core-option-method-v1",
    "--ns",
    "fix-command.main",
    "--def",
    "option-methods",
    "--format",
    "json",
  ];
  let report = run_fix_json(&snapshot, &args, "Option method preview");
  let suggestions = report["data"]["suggestions"].as_array().expect("suggestions should be an array");
  assert_eq!(suggestions.len(), 2, "report: {report}");
  assert!(
    suggestions.iter().all(|s| s["applicability"] == "machine-applicable"),
    "report: {report}"
  );
  assert_eq!(report["data"]["validation"]["status"], "passed");

  let stale = run_fix(
    &snapshot,
    &[
      "--rule",
      "core-option-method-v1",
      "--ns",
      "fix-command.main",
      "--def",
      "option-methods",
      "--apply",
      "--allow-no-vcs",
      "--expect-revision",
      "md5:stale",
      "--format",
      "json",
    ],
  );
  assert!(!stale.status.success());
  assert!(String::from_utf8_lossy(&stale.stderr).contains("Snapshot revision mismatch"));

  let revision = report["revision"].as_str().expect("preview should return revision");
  apply_fix_json(&snapshot, &args, revision, "Option method apply");
  let updated = fs::read_to_string(&snapshot).expect("updated fixture should read");
  assert!(updated.contains("opt .unwrap"), "snapshot: {updated}");
  assert!(updated.contains("opt .unwrap-or 0"), "snapshot: {updated}");
  assert_eq!(
    run_fix_json(&snapshot, &args, "Option method idempotence")["data"]["suggestions"],
    serde_json::json!([])
  );
  assert_success(
    &run_calcit(&snapshot, &["test", "fix-command.main/option-methods", "--require-match"]),
    "Calcit attached test after Option migration",
  );
}

/// `calcit/test-types-inference.cirru` itself calls the Option methods since
/// 0.41.0 (#2653); restore the helper spelling the migration tests start from.
fn copy_with_legacy_option_helpers(target: &Path) {
  let source = fs::read_to_string("calcit/test-types-inference.cirru").expect("read type inference Snapshot");
  let legacy = source
    .replace(".unwrap-or None 7", "option:unwrap-or (Option :none) 7")
    .replace(".none? $ Some 1", "option:none? $ Option :some 1")
    .replace(".some? $ Some 1", "option:some? $ Option :some 1");
  assert_ne!(legacy, source, "legacy Option helper fixtures should be restored");
  fs::write(target, legacy).expect("write legacy Option Snapshot");
}

#[test]
fn core_option_method_rule_migrates_callback_helpers() {
  // `option:map` / `and-then` / `or-else` / `fold` join the 0.41.0 migration (#2653).
  let (_directory, snapshot) = copy_fixture("tests/fixtures/fix-command.cirru");
  apply_edit_transaction(
    &snapshot,
    &[
      &[
        "edit",
        "def",
        "fix-command.main/option-callbacks",
        "--code",
        "quote $ defn option-callbacks (opt) $ let\n    a $ option:map opt inc\n    b $ option:and-then a $ fn (x) (Some x)\n    c $ option:or-else b $ fn () (Some 0)\n  option:fold c (fn () 0) (fn (x) x)",
      ],
      &[
        "edit",
        "schema",
        "fix-command.main/option-callbacks",
        "--code",
        "quote $ Fn (Option Number) (-> Number)",
      ],
      &[
        "edit",
        "add-test",
        "fix-command.main/option-callbacks",
        "callback-result",
        "--code",
        "quote $ assert= 3 $ option-callbacks $ Some 2",
      ],
    ],
    "install Option callback fixture",
  );

  let args = [
    "--rule",
    "core-option-method-v1",
    "--ns",
    "fix-command.main",
    "--def",
    "option-callbacks",
    "--format",
    "json",
  ];
  let report = run_fix_json(&snapshot, &args, "Option callback preview");
  let suggestions = report["data"]["suggestions"].as_array().expect("suggestions should be an array");
  assert_eq!(suggestions.len(), 4, "report: {report}");
  assert!(
    suggestions.iter().all(|s| s["applicability"] == "machine-applicable"),
    "report: {report}"
  );

  apply_fix_json(&snapshot, &args, report["revision"].as_str().unwrap(), "Option callback apply");
  let updated = fs::read_to_string(&snapshot).expect("updated fixture should read");
  for method in [".map inc", ".and-then", ".or-else", ".fold"] {
    assert!(updated.contains(method), "missing {method}: {updated}");
  }
  assert!(!updated.contains("option:fold c"), "snapshot: {updated}");
  assert_eq!(
    run_fix_json(&snapshot, &args, "Option callback idempotence")["data"]["suggestions"],
    serde_json::json!([])
  );
  assert_success(
    &run_calcit(&snapshot, &["test", "fix-command.main/option-callbacks", "--require-match"]),
    "Calcit attached test after Option callback migration",
  );
}

#[test]
fn core_option_method_rule_migrates_proven_empty_option_with_typed_fallback() {
  let (directory, snapshot) = copy_fixture("calcit/test-wasm.cirru");
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "tree",
        "replace",
        "test-wasm.main/test-option-unwrap-or",
        "--path",
        "@3",
        "--input-format",
        "cirru",
        "--expect",
        "quote $ None .unwrap-or 7",
        "--code",
        "quote $ option:unwrap-or (Option :none) 7",
      ],
    ),
    "restore legacy empty Option helper",
  );
  let args = [
    "--rule",
    "core-option-method-v1",
    "--ns",
    "test-wasm.main",
    "--def",
    "test-option-unwrap-or",
    "--format",
    "json",
  ];
  let report = run_fix_json(&snapshot, &args, "empty Option migration preview");
  assert_eq!(report["data"]["suggestions"][0]["applicability"], "machine-applicable", "{report}");
  assert_eq!(report["data"]["validation"]["status"], "passed", "{report}");
  apply_fix_json(
    &snapshot,
    &args,
    report["revision"].as_str().unwrap(),
    "empty Option migration apply",
  );
  assert_eq!(
    run_fix_json(&snapshot, &args, "empty Option idempotence")["data"]["suggestions"],
    serde_json::json!([])
  );

  let named_snapshot = directory.path().join("named-option.cirru");
  copy_with_legacy_option_helpers(&named_snapshot);
  let named_args = [
    "--rule",
    "core-option-method-v1",
    "--ns",
    "test-types-inference.main",
    "--def",
    "infer-named-none-fallback",
    "--format",
    "json",
  ];
  let named_report = run_fix_json(&named_snapshot, &named_args, "named empty Option migration preview");
  assert_eq!(
    named_report["data"]["suggestions"][0]["applicability"], "machine-applicable",
    "{named_report}"
  );
  assert_eq!(named_report["data"]["validation"]["status"], "passed", "{named_report}");
  apply_fix_json(
    &named_snapshot,
    &named_args,
    named_report["revision"].as_str().unwrap(),
    "named empty Option migration apply",
  );
  assert_eq!(
    run_fix_json(&named_snapshot, &named_args, "named empty Option idempotence")["data"]["suggestions"],
    serde_json::json!([])
  );
  assert_success(
    &run_calcit(
      &named_snapshot,
      &["test", "test-types-inference.main/infer-named-none-fallback", "--require-match"],
    ),
    "named empty Option behavior after method migration",
  );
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
fn core_result_method_rule_migrates_proven_error_with_typed_fallback() {
  let (directory, snapshot) = copy_fixture("calcit/test-wasm.cirru");
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "tree",
        "replace",
        "test-wasm.main/test-result-unwrap-or",
        "--path",
        "@3",
        "--input-format",
        "cirru",
        "--expect",
        "quote $ (Result :err 3) .unwrap-or 7",
        "--code",
        "quote $ result:unwrap-or (Result :err 3) 7",
      ],
    ),
    "restore legacy Result helper",
  );
  let args = [
    "--rule",
    "core-result-method-v1",
    "--ns",
    "test-wasm.main",
    "--def",
    "test-result-unwrap-or",
    "--format",
    "json",
  ];
  let report = run_fix_json(&snapshot, &args, "Result method preview");
  assert_eq!(report["data"]["suggestions"][0]["applicability"], "machine-applicable", "{report}");
  assert_eq!(report["data"]["validation"]["status"], "passed", "{report}");
  let stale = run_fix(
    &snapshot,
    &[
      "--rule",
      "core-result-method-v1",
      "--ns",
      "test-wasm.main",
      "--def",
      "test-result-unwrap-or",
      "--apply",
      "--allow-no-vcs",
      "--expect-revision",
      "md5:stale",
      "--format",
      "json",
    ],
  );
  assert!(!stale.status.success());
  assert!(String::from_utf8_lossy(&stale.stderr).contains("Snapshot revision mismatch"));
  apply_fix_json(&snapshot, &args, report["revision"].as_str().unwrap(), "Result method apply");
  assert_eq!(
    run_fix_json(&snapshot, &args, "Result method idempotence")["data"]["suggestions"],
    serde_json::json!([])
  );

  let named_snapshot = directory.path().join("named-result.cirru");
  fs::copy("calcit/test-types-inference.cirru", &named_snapshot).expect("copy named Result Snapshot");
  let named_args = [
    "--rule",
    "core-result-method-v1",
    "--ns",
    "test-types-inference.main",
    "--def",
    "infer-named-result-err-fallback",
    "--format",
    "json",
  ];
  let named_report = run_fix_json(&named_snapshot, &named_args, "named Result method preview");
  assert_eq!(
    named_report["data"]["suggestions"][0]["applicability"], "machine-applicable",
    "{named_report}"
  );
  assert_eq!(named_report["data"]["validation"]["status"], "passed", "{named_report}");
  apply_fix_json(
    &named_snapshot,
    &named_args,
    named_report["revision"].as_str().unwrap(),
    "named Result method apply",
  );
  assert_eq!(
    run_fix_json(&named_snapshot, &named_args, "named Result idempotence")["data"]["suggestions"],
    serde_json::json!([])
  );
  assert_success(
    &run_calcit(
      &named_snapshot,
      &[
        "test",
        "test-types-inference.main/infer-named-result-err-fallback",
        "--require-match",
      ],
    ),
    "named Result behavior after method migration",
  );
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
fn result_method_fix_uses_concrete_success_evidence_but_not_dynamic_fallback() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  copy_with_legacy_option_helpers(&snapshot);
  let args = [
    "--rule",
    "core-result-method-v1",
    "--ns",
    "test-types-inference.main",
    "--def",
    "infer-result-ok-concrete",
    "--format",
    "json",
  ];
  let report = run_fix_json(&snapshot, &args, "concrete Result success method preview");
  assert_eq!(report["data"]["suggestions"][0]["applicability"], "machine-applicable", "{report}");
  apply_fix_json(
    &snapshot,
    &args,
    report["revision"].as_str().unwrap(),
    "concrete Result success method apply",
  );
  assert_eq!(
    run_fix_json(&snapshot, &args, "concrete Result idempotence")["data"]["suggestions"],
    serde_json::json!([])
  );

  let open_report = run_fix_json(
    &snapshot,
    &[
      "--rule",
      "core-result-method-v1",
      "--ns",
      "test-types-inference.main",
      "--def",
      "infer-result-ok-open",
      "--format",
      "json",
    ],
    "dynamic Result success method preview",
  );
  assert_eq!(
    open_report["data"]["suggestions"][0]["applicability"], "requires-review",
    "{open_report}"
  );
}

#[test]
fn core_nominal_predicate_rules_migrate_proven_calls_idempotently() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("proven-predicates.cirru");
  copy_with_legacy_option_helpers(&snapshot);
  for (definition, rule) in [
    ("infer-option-some-predicate", "core-option-method-v1"),
    ("infer-option-none-predicate", "core-option-method-v1"),
    ("infer-result-ok-predicate", "core-result-method-v1"),
    ("infer-result-err-predicate", "core-result-method-v1"),
  ] {
    let args = [
      "--rule",
      rule,
      "--ns",
      "test-types-inference.main",
      "--def",
      definition,
      "--format",
      "json",
    ];
    let report = run_fix_json(&snapshot, &args, "nominal predicate preview");
    assert_eq!(report["data"]["suggestions"][0]["applicability"], "machine-applicable", "{report}");
    assert_eq!(report["data"]["validation"]["status"], "passed", "{report}");
    apply_fix_json(&snapshot, &args, report["revision"].as_str().unwrap(), "nominal predicate apply");
    assert_eq!(
      run_fix_json(&snapshot, &args, "nominal predicate idempotence")["data"]["suggestions"],
      serde_json::json!([])
    );
    let target = format!("test-types-inference.main/{definition}");
    assert_success(
      &run_calcit(&snapshot, &["test", &target, "--require-match"]),
      "nominal predicate behavior",
    );
  }

  let (_open_dir, open_snapshot) = copy_fixture("calcit/test-types-inference.cirru");
  apply_edit_transaction(
    &open_snapshot,
    &[
      &[
        "edit",
        "def",
        "test-types-inference.main/open-option-predicate",
        "--input-format",
        "cirru",
        "--code",
        "quote $ defn open-option-predicate (value) (option:some? value)",
      ],
      &[
        "edit",
        "schema",
        "test-types-inference.main/open-option-predicate",
        "--input-format",
        "cirru",
        "--code",
        "quote $ Fn Dynamic (-> Bool)",
      ],
      &[
        "edit",
        "def",
        "test-types-inference.main/open-result-predicate",
        "--input-format",
        "cirru",
        "--code",
        "quote $ defn open-result-predicate (value) (result:ok? value)",
      ],
      &[
        "edit",
        "schema",
        "test-types-inference.main/open-result-predicate",
        "--input-format",
        "cirru",
        "--code",
        "quote $ Fn Dynamic (-> Bool)",
      ],
    ],
    "install open predicate definitions",
  );
  for (definition, rule) in [
    ("open-option-predicate", "core-option-method-v1"),
    ("open-result-predicate", "core-result-method-v1"),
  ] {
    let preview = run_fix(
      &open_snapshot,
      &[
        "--rule",
        rule,
        "--ns",
        "test-types-inference.main",
        "--def",
        definition,
        "--format",
        "json",
      ],
    );
    assert!(
      !preview.status.success(),
      "a raw Dynamic receiver must not produce an automatic rewrite"
    );
    let diagnostic = String::from_utf8_lossy(&preview.stderr);
    assert!(diagnostic.contains("E_CALL_ARGUMENT_UNPROVEN"), "{diagnostic}");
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
fn core_result_method_rule_keeps_open_and_shadowed_receivers_for_review() {
  let (_directory, snapshot) = copy_fixture("tests/fixtures/fix-command.cirru");
  apply_edit_transaction(
    &snapshot,
    &[
      &[
        "edit",
        "def",
        "fix-command.main/open-result",
        "--code",
        "quote $ defn open-result (value) (result:unwrap-or value 7)",
      ],
      &[
        "edit",
        "schema",
        "fix-command.main/open-result",
        "--code",
        "quote $ Fn (Result Dynamic Number) (-> Dynamic)",
      ],
      &[
        "edit",
        "def",
        "fix-command.main/open-ok-result",
        "--code",
        "quote $ defn open-ok-result (value) (result:unwrap-or (Result :ok value) 7)",
      ],
      &[
        "edit",
        "schema",
        "fix-command.main/open-ok-result",
        "--code",
        "quote $ Fn Dynamic (-> Dynamic)",
      ],
    ],
    "install open Result helper calls",
  );
  for name in ["open-result", "open-ok-result"] {
    let report = run_fix_json(
      &snapshot,
      &[
        "--rule",
        "core-result-method-v1",
        "--ns",
        "fix-command.main",
        "--def",
        name,
        "--format",
        "json",
      ],
      "open Result preview",
    );
    assert_eq!(report["data"]["suggestions"][0]["applicability"], "requires-review", "{report}");
  }

  let (_shadow_dir, shadow_snapshot) = copy_fixture("tests/fixtures/fix-command.cirru");
  apply_edit_transaction(
    &shadow_snapshot,
    &[
      &[
        "edit",
        "def",
        "fix-command.main/Result",
        "--code",
        "quote $ defenum Result ([] T E) (:ok T) (:err E)",
      ],
      &["edit", "schema", "fix-command.main/Result", "--code", "quote EnumDef"],
      &[
        "edit",
        "def",
        "fix-command.main/shadowed-result",
        "--code",
        "quote $ defn shadowed-result () (result:unwrap-or (Result :err 3) 7)",
      ],
      &[
        "edit",
        "schema",
        "fix-command.main/shadowed-result",
        "--code",
        "quote $ Fn (-> Number)",
      ],
    ],
    "install shadowed Result fixture",
  );
  let report = run_fix_json(
    &shadow_snapshot,
    &[
      "--rule",
      "core-result-method-v1",
      "--ns",
      "fix-command.main",
      "--def",
      "shadowed-result",
      "--format",
      "json",
    ],
    "shadowed Result preview",
  );
  assert_eq!(report["data"]["suggestions"][0]["applicability"], "requires-review", "{report}");
}

#[test]
fn core_option_method_rule_requires_review_without_proven_receiver() {
  let (_directory, snapshot) = copy_fixture("tests/fixtures/fix-command.cirru");
  apply_edit_transaction(
    &snapshot,
    &[
      &[
        "edit",
        "def",
        "fix-command.main/open-option",
        "--code",
        "quote $ defn open-option (opt) option:unwrap-or opt 0",
      ],
      &[
        "edit",
        "schema",
        "fix-command.main/open-option",
        "--code",
        "quote $ Fn (Option Dynamic) (-> Dynamic)",
      ],
      &[
        "edit",
        "def",
        "fix-command.main/option-helper-value",
        "--code",
        "quote $ defn option-helper-value () option:unwrap",
      ],
      &[
        "edit",
        "schema",
        "fix-command.main/option-helper-value",
        "--code",
        "quote $ Fn (-> Dynamic)",
      ],
    ],
    "install unproven Option fixtures",
  );
  for name in ["open-option", "option-helper-value"] {
    let report = run_fix_json(
      &snapshot,
      &[
        "--rule",
        "core-option-method-v1",
        "--ns",
        "fix-command.main",
        "--def",
        name,
        "--format",
        "json",
      ],
      "unproven Option preview",
    );
    assert_eq!(
      report["data"]["suggestions"][0]["applicability"], "requires-review",
      "report: {report}"
    );
    assert_eq!(report["data"]["suggestions"][0]["replacement"], serde_json::Value::Null);
    assert_eq!(report["data"]["validation"]["checked_operations"], 0);
  }
}

#[test]
fn core_option_method_rule_uses_source_receiver_type_evidence() {
  let (_directory, snapshot) = copy_fixture("tests/fixtures/fix-command.cirru");
  let target = "fix-command.main/nth-or";
  apply_edit_transaction(
    &snapshot,
    &[
      &[
        "edit",
        "def",
        "fix-command.main/env-or",
        "--code",
        "quote $ defn env-or () $ option:unwrap-or (get-env |CALCIT_TEST_ENV) |missing",
      ],
      &["edit", "schema", "fix-command.main/env-or", "--code", "quote $ Fn (-> String)"],
      &[
        "edit",
        "def",
        target,
        "--input-format",
        "cirru",
        "--code",
        "quote $ defn nth-or (tails calls) $ option:unwrap-or (nth (do (swap! calls inc) tails) 0) 9",
      ],
      &[
        "edit",
        "schema",
        target,
        "--input-format",
        "cirru",
        "--code",
        "quote $ Fn (List Number) (Ref Number) (-> Number)",
      ],
      &[
        "edit",
        "add-test",
        target,
        "preserves-value-fallback-and-evaluation",
        "--tags",
        "unit",
        "--input-format",
        "cirru",
        "--code",
        "quote $ let\n    calls $ ref 0\n  assert= 2 $ nth-or ([] 2) calls\n  assert= 1 $ deref calls\n  assert= 9 $ nth-or ([]) calls\n  assert= 2 $ deref calls",
      ],
    ],
    "install source receiver fixtures",
  );

  let env_args = [
    "--rule",
    "core-option-method-v1",
    "--ns",
    "fix-command.main",
    "--def",
    "env-or",
    "--format",
    "json",
  ];
  let env_report = run_fix_json(&snapshot, &env_args, "get-env Option method preview");
  assert_eq!(
    env_report["data"]["suggestions"][0]["applicability"], "machine-applicable",
    "{env_report}"
  );
  assert_eq!(env_report["data"]["validation"]["status"], "passed");
  apply_fix_json(
    &snapshot,
    &env_args,
    env_report["revision"].as_str().unwrap(),
    "get-env Option method apply",
  );
  let updated = fs::read_to_string(&snapshot).expect("updated fixture should read");
  assert!(
    updated.contains("get-env |CALCIT_TEST_ENV") && updated.contains(".unwrap-or |missing"),
    "snapshot: {updated}"
  );

  // Typed nth lowering gives an inner List node the original call coordinates.
  let original = run_calcit(&snapshot, &["test", target, "--require-match"]);
  assert!(
    String::from_utf8_lossy(&original.stdout).contains("E_OPTION_HELPER_CALL")
      || String::from_utf8_lossy(&original.stderr).contains("E_OPTION_HELPER_CALL"),
    "the helper call should warn before migration"
  );
  let queried = run_calcit(&snapshot, &["query", "type-at", target, "--path", "3.1", "--format", "json"]);
  assert_success(&queried, "query original nth result");
  let evidence = parse_stdout(&queried);
  assert_eq!(evidence["data"]["confidence"], "exact", "{evidence}");
  assert_eq!(evidence["data"]["inferred_type"], "calcit.core/Option Number", "{evidence}");

  let selector = [
    "--rule",
    "core-option-method-v1",
    "--ns",
    "fix-command.main",
    "--def",
    "nth-or",
    "--format",
    "json",
  ];
  let before = fs::read(&snapshot).expect("source bytes");
  let report = run_fix_json(&snapshot, &selector, "preview lowered receiver migration");
  assert_eq!(fs::read(&snapshot).expect("source bytes"), before);
  assert_eq!(report["data"]["suggestions"].as_array().unwrap().len(), 1, "{report}");
  assert_eq!(report["data"]["suggestions"][0]["applicability"], "machine-applicable", "{report}");
  apply_fix_json(
    &snapshot,
    &selector,
    report["revision"].as_str().unwrap(),
    "apply proven source receiver migration",
  );
  assert_success(
    &run_calcit(&snapshot, &["test", target, "--require-match"]),
    "migrated receiver semantics",
  );
  assert_eq!(
    run_fix_json(&snapshot, &selector, "repeat lowered receiver migration")["data"]["suggestions"],
    serde_json::json!([])
  );
}

#[test]
fn core_option_method_rule_accepts_single_use_core_macro_wrappers() {
  let (_directory, snapshot) = copy_fixture("tests/fixtures/fix-command.cirru");
  apply_edit_transaction(
    &snapshot,
    &[
      &[
        "edit",
        "def",
        "fix-command.main/asserted-option",
        "--code",
        "quote $ defn asserted-option (opt) $ assert= 2 $ do $ option:unwrap-or opt 0",
      ],
      &[
        "edit",
        "schema",
        "fix-command.main/asserted-option",
        "--code",
        "quote $ Fn (Option Number) (-> Unit)",
      ],
      &[
        "edit",
        "add-test",
        "fix-command.main/asserted-option",
        "preserves-result",
        "--code",
        "quote $ asserted-option $ Option :some 2",
      ],
      &[
        "edit",
        "def",
        "fix-command.main/closure-option",
        "--code",
        "quote $ defn closure-option (opt) $ let ((f $ fn () $ option:unwrap-or opt 0)) (f)",
      ],
      &[
        "edit",
        "schema",
        "fix-command.main/closure-option",
        "--code",
        "quote $ Fn (Option Number) (-> Number)",
      ],
      &[
        "edit",
        "add-test",
        "fix-command.main/closure-option",
        "preserves-result",
        "--code",
        "quote $ assert= 2 $ closure-option $ Option :some 2",
      ],
      &[
        "edit",
        "def",
        "fix-command.main/gated-option",
        "--code",
        "quote $ defn gated-option (opt) $ if-not false (option:unwrap-or opt 0) 0",
      ],
      &[
        "edit",
        "schema",
        "fix-command.main/gated-option",
        "--code",
        "quote $ Fn (Option Number) (-> Number)",
      ],
    ],
    "install macro wrapper fixtures",
  );
  for definition in ["asserted-option", "closure-option"] {
    let args = [
      "--rule",
      "core-option-method-v1",
      "--ns",
      "fix-command.main",
      "--def",
      definition,
      "--format",
      "json",
    ];
    let report = run_fix_json(&snapshot, &args, "macro-wrapped Option method preview");
    assert_eq!(report["data"]["suggestions"][0]["applicability"], "machine-applicable", "{report}");
    assert_eq!(report["data"]["validation"]["status"], "passed", "{report}");
    apply_fix_json(
      &snapshot,
      &args,
      report["revision"].as_str().unwrap(),
      "macro-wrapped Option method apply",
    );
    assert_eq!(
      run_fix_json(&snapshot, &args, "macro-wrapped Option idempotence")["data"]["suggestions"],
      serde_json::json!([])
    );
    let target = format!("fix-command.main/{definition}");
    assert_success(
      &run_calcit(&snapshot, &["test", &target, "--require-match"]),
      "Calcit behavior test",
    );
  }
  let report = run_fix_json(
    &snapshot,
    &[
      "--rule",
      "core-option-method-v1",
      "--ns",
      "fix-command.main",
      "--def",
      "gated-option",
      "--format",
      "json",
    ],
    "unapproved macro preview",
  );
  assert_eq!(report["data"]["suggestions"][0]["applicability"], "requires-review", "{report}");
  assert_eq!(report["data"]["suggestions"][0]["replacement"], serde_json::Value::Null);
}

#[test]
fn core_option_method_rule_resolves_short_option_name_in_source_namespace() {
  let (_directory, snapshot) = copy_fixture("calcit/test-types-inference.cirru");
  apply_edit_transaction(
    &snapshot,
    &[
      &[
        "tree",
        "replace",
        "test-types-inference.main/infer-raise-left",
        "--path",
        "@3.2",
        "--input-format",
        "cirru",
        "--expect",
        "quote $ value .unwrap",
        "--code",
        "quote $ option:unwrap value",
      ],
      &[
        "tree",
        "replace",
        "test-types-inference.main/infer-raise-right",
        "--path",
        "@3.2",
        "--input-format",
        "cirru",
        "--expect",
        "quote $ value .unwrap",
        "--code",
        "quote $ option:unwrap value",
      ],
    ],
    "restore legacy source calls",
  );
  for definition in ["infer-raise-left", "infer-raise-right"] {
    let args = [
      "--rule",
      "core-option-method-v1",
      "--ns",
      "test-types-inference.main",
      "--def",
      definition,
      "--format",
      "json",
    ];
    let report = run_fix_json(&snapshot, &args, "short core Option preview");
    assert_eq!(report["data"]["suggestions"][0]["applicability"], "machine-applicable", "{report}");
    assert_eq!(report["data"]["validation"]["status"], "passed", "{report}");
    apply_fix_json(&snapshot, &args, report["revision"].as_str().unwrap(), "short core Option apply");
    assert_eq!(
      run_fix_json(&snapshot, &args, "short core Option idempotence")["data"]["suggestions"],
      serde_json::json!([])
    );
    let target = format!("test-types-inference.main/{definition}");
    assert_success(
      &run_calcit(&snapshot, &["test", &target, "--require-match"]),
      "Calcit Option/raise behavior test",
    );
  }
}

#[test]
fn scoped_fix_preserves_unselected_short_schema_surface() {
  let (_directory, snapshot) = copy_fixture("calcit/test-types-inference.cirru");
  apply_edit_transaction(
    &snapshot,
    &[
      &[
        "tree",
        "replace",
        "test-types-inference.main/infer-raise-left",
        "--path",
        "@3.2",
        "--input-format",
        "cirru",
        "--expect",
        "quote $ value .unwrap",
        "--code",
        "quote $ option:unwrap value",
      ],
      &[
        "edit",
        "schema",
        "test-types-inference.main/dynamic-last-compat",
        "--code",
        "quote $ Fn Dynamic (-> $ Option Dynamic)",
      ],
    ],
    "prepare scoped Option fixture",
  );
  let before = fs::read_to_string(&snapshot).expect("read baseline Snapshot");
  assert!(before.contains("-> $ Option Dynamic"));
  assert_eq!(before.matches("option:unwrap value").count(), 1);

  let args = [
    "--rule",
    "core-option-method-v1",
    "--ns",
    "test-types-inference.main",
    "--def",
    "infer-raise-left",
    "--format",
    "json",
  ];
  let report = run_fix_json(&snapshot, &args, "preview scoped Option migration");
  assert_eq!(report["data"]["suggestions"].as_array().map(Vec::len), Some(1));
  assert_eq!(fs::read_to_string(&snapshot).expect("read after preview"), before);
  let applied = apply_fix_json(
    &snapshot,
    &args,
    report["revision"].as_str().unwrap(),
    "apply scoped Option migration",
  );
  assert_eq!(applied["data"]["new_revision"], report["data"]["new_revision"]);
  let after = fs::read_to_string(&snapshot).expect("read applied Snapshot");
  assert_eq!(after, before.replacen("option:unwrap value", "value .unwrap", 1));
  assert_eq!(
    run_fix_json(&snapshot, &args, "repeat scoped Option migration")["data"]["suggestions"],
    serde_json::json!([])
  );
}

#[test]
fn core_option_method_rule_does_not_assume_shadowed_short_option_is_core() {
  let (_directory, snapshot) = copy_fixture("tests/fixtures/fix-command.cirru");
  apply_edit_transaction(
    &snapshot,
    &[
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
        "fix-command.main/shadowed-option",
        "--code",
        "quote $ defn shadowed-option () $ option:unwrap $ Option :some 2",
      ],
      &[
        "edit",
        "schema",
        "fix-command.main/shadowed-option",
        "--code",
        "quote $ Fn (-> Number)",
      ],
    ],
    "install shadowed short Option fixture",
  );
  let report = run_fix_json(
    &snapshot,
    &[
      "--rule",
      "core-option-method-v1",
      "--ns",
      "fix-command.main",
      "--def",
      "shadowed-option",
      "--format",
      "json",
    ],
    "shadowed short Option preview",
  );
  assert_eq!(report["data"]["suggestions"][0]["applicability"], "requires-review", "{report}");
  assert_eq!(report["data"]["suggestions"][0]["replacement"], serde_json::Value::Null);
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
        "quote $ defn make-option-hinted () (hint-fn $ Fn (-> $ Option Number)) $ Option :some 3",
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
