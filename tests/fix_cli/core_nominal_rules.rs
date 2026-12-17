use super::*;

#[test]
fn fix_preview_apply_and_repeat_are_revision_safe() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/fix-command.cirru", &snapshot).expect("fixture should copy");
  let original = fs::read(&snapshot).expect("fixture should read");

  let human = run_fix(&snapshot, &["--ns", "fix-command.main", "--def", "fixable"]);
  assert!(human.status.success(), "stderr:\n{}", String::from_utf8_lossy(&human.stderr));
  let human_stdout = String::from_utf8_lossy(&human.stdout);
  assert!(human_stdout.starts_with("# Compiler-guided source fixes\n"));
  assert!(human_stdout.contains("## Suggestion 1\n"));
  assert!(human_stdout.contains("### Before\n\n- node kind: `leaf`\n\n```cirru\n"));
  assert!(human_stdout.contains("### After\n\n- node kind: `leaf`\n\n```cirru\n"));
  assert_eq!(fs::read(&snapshot).expect("human preview should not write"), original);

  let edn = run_fix(&snapshot, &["--ns", "fix-command.main", "--def", "fixable", "--format", "edn"]);
  assert!(edn.status.success(), "stderr:\n{}", String::from_utf8_lossy(&edn.stderr));
  let edn_value = cirru_edn::parse(&String::from_utf8_lossy(&edn.stdout)).expect("fix EDN should parse");
  let cirru_edn::Edn::Map(edn_map) = edn_value else {
    panic!("fix EDN should be a map");
  };
  assert_eq!(edn_map.get(&cirru_edn::Edn::tag("command")), Some(&cirru_edn::Edn::str("fix")));
  assert_eq!(fs::read(&snapshot).expect("EDN preview should not write"), original);

  let preview = run_fix(&snapshot, &["--ns", "fix-command.main", "--def", "fixable", "--format", "json"]);
  assert!(preview.status.success(), "stderr:\n{}", String::from_utf8_lossy(&preview.stderr));
  let preview_json = parse_stdout(&preview);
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

  let applied = run_fix(
    &snapshot,
    &[
      "--ns",
      "fix-command.main",
      "--def",
      "fixable",
      "--apply",
      "--allow-no-vcs",
      "--expect-revision",
      revision,
      "--format",
      "json",
    ],
  );
  assert!(applied.status.success(), "stderr:\n{}", String::from_utf8_lossy(&applied.stderr));
  let applied_json = parse_stdout(&applied);
  assert_eq!(applied_json["data"]["mode"], "apply");
  assert_eq!(applied_json["data"]["changed"], true);
  let updated = fs::read_to_string(&snapshot).expect("updated fixture should read");
  assert!(updated.contains("&enum:definition value"));
  assert!(!updated.contains("defn fixable (value) (&tuple:enum value)"));
  assert!(updated.contains("defn shadowed (&tuple:enum value) (&tuple:enum value)"));
  let calcit_test = run_calcit(&snapshot, &["test", "fix-command.main/fixable", "--require-match"]);
  assert!(
    calcit_test.status.success(),
    "Calcit definition test failed:\nstdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&calcit_test.stdout),
    String::from_utf8_lossy(&calcit_test.stderr)
  );

  let repeated = run_fix(&snapshot, &["--ns", "fix-command.main", "--def", "fixable", "--format", "json"]);
  assert!(repeated.status.success(), "stderr:\n{}", String::from_utf8_lossy(&repeated.stderr));
  let repeated_json = parse_stdout(&repeated);
  assert_eq!(repeated_json["data"]["changed"], false);
  assert_eq!(repeated_json["data"]["validation"]["status"], "not-needed");
  assert_eq!(repeated_json["data"]["validation"]["staged_scope_preprocess"], false);
  assert_eq!(repeated_json["data"]["validation"]["checked_operations"], 0);
  assert_eq!(repeated_json["data"]["suggestions"].as_array().map(Vec::len), Some(0));
}

#[test]
fn local_binding_with_a_removed_core_name_is_not_rewritten() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/fix-command.cirru", &snapshot).expect("fixture should copy");

  let preview = run_fix(&snapshot, &["--ns", "fix-command.main", "--def", "shadowed", "--format", "json"]);
  assert!(preview.status.success(), "stderr:\n{}", String::from_utf8_lossy(&preview.stderr));
  let report = parse_stdout(&preview);
  assert_eq!(report["data"]["changed"], false);
  assert_eq!(report["data"]["suggestions"].as_array().map(Vec::len), Some(0));
}

#[test]
fn staged_fix_rejects_a_new_compiler_warning_without_writing() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/fix-command.cirru", &snapshot).expect("fixture should copy");
  let incompatible_schema = run_calcit(
    &snapshot,
    &[
      "edit",
      "schema",
      "fix-command.main/fixable",
      "--code",
      "quote $ Fn (Option Number) (-> $ Option Tag)",
    ],
  );
  assert!(
    incompatible_schema.status.success(),
    "schema setup failed: {}",
    String::from_utf8_lossy(&incompatible_schema.stderr)
  );
  let before = fs::read(&snapshot).expect("fixture should read before rejected preview");

  let preview = run_fix(&snapshot, &["--ns", "fix-command.main", "--def", "fixable", "--format", "json"]);
  assert!(!preview.status.success());
  assert!(String::from_utf8_lossy(&preview.stderr).contains("E_FN_RETURN_TYPE_MISMATCH"));
  assert_eq!(fs::read(&snapshot).expect("rejected fixture should read"), before);
}

#[test]
fn rules_retired_in_earlier_releases_are_unknown_and_point_to_upgrade_docs() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/fix-command.cirru", &snapshot).expect("fixture should copy");
  let before = fs::read(&snapshot).expect("fixture should read");
  for rule in ["tag-match-to-match-v1", "core-list-fold-v1", "case-default-to-match-v1"] {
    for extra in [&[][..], &["--include-attached"][..]] {
      let mut args = vec!["--rule", rule, "--format", "json"];
      args.extend_from_slice(extra);
      let output = run_fix(&snapshot, &args);
      assert!(!output.status.success(), "{rule} {extra:?} must be rejected");
      let stderr = String::from_utf8_lossy(&output.stderr);
      assert!(
        stderr.contains(&format!("Unknown fix rule `{rule}`")),
        "{rule} {extra:?} stderr: {stderr}"
      );
      assert!(stderr.contains("docs/run/upgrade-history.md"), "{rule} {extra:?} stderr: {stderr}");
      assert_eq!(fs::read(&snapshot).expect("fixture should remain readable"), before);
    }
  }
}

#[test]
fn core_nominal_previews_skip_unrelated_type_slot_declarations() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/fix-command.cirru", &snapshot).expect("fixture should copy");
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
  let api_preview = run_fix(
    &snapshot,
    &["--preset", "core-api-0.28-v1", "--ns", "fix-command.main", "--format", "json"],
  );
  assert_success(&api_preview, "whole-namespace API preview with unrelated type slot");
  assert_eq!(parse_stdout(&api_preview)["data"]["suggestions"], serde_json::json!([]));
  let before = fs::read(&snapshot).expect("snapshot should read");
  for rule in ["core-option-method-v1", "core-result-method-v1"] {
    for attached in [false, true] {
      let mut arguments = vec!["--rule", rule, "--format", "json"];
      if attached {
        arguments.push("--include-attached");
      }
      let preview = run_fix(&snapshot, &arguments);
      assert_success(&preview, "project-wide nominal method preview with unrelated type slot");
      let report = parse_stdout(&preview);
      assert_eq!(report["diagnostics"], serde_json::json!([]));
      assert_eq!(report["data"]["suggestions"], serde_json::json!([]));
      assert_eq!(fs::read(&snapshot).expect("snapshot should read"), before);
    }
  }
  for (rule, definition, code) in [
    (
      "core-option-method-v1",
      "fix-command.main/option-candidate",
      "quote $ defn option-candidate () $ calcit.core/option:some? $ Option :some 1",
    ),
    (
      "core-result-method-v1",
      "fix-command.main/result-candidate",
      "quote $ defn result-candidate () $ calcit.core/result:ok? $ Result :ok 1",
    ),
  ] {
    assert_success(
      &run_calcit(&snapshot, &["edit", "def", definition, "--code", code]),
      "install real candidate",
    );
    let before = fs::read(&snapshot).expect("snapshot should read");
    let preview = run_fix(
      &snapshot,
      &[
        "--rule",
        rule,
        "--ns",
        "fix-command.main",
        "--def",
        definition.rsplit_once('/').expect("qualified definition").1,
        "--include-attached",
        "--format",
        "json",
      ],
    );
    assert_success(&preview, "qualified candidate preview with unrelated type slot");
    let report = parse_stdout(&preview);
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
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/fix-command.cirru", &snapshot).expect("fixture should copy");
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "def",
        "fix-command.main/option-methods",
        "--code",
        "quote $ defn option-methods (opt) (+ (option:unwrap opt) (option:unwrap-or opt 0))",
      ],
    ),
    "install Option helper calls",
  );
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "schema",
        "fix-command.main/option-methods",
        "--code",
        "quote $ Fn (Option Number) (-> Number)",
      ],
    ),
    "declare Option receiver schema",
  );
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "add-test",
        "fix-command.main/option-methods",
        "typed-option-result",
        "--code",
        "quote $ assert= 4 $ option-methods $ Option :some 2",
      ],
    ),
    "attach Calcit behavior test",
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
  let preview = run_fix(&snapshot, &args);
  assert_success(&preview, "Option method preview");
  let report = parse_stdout(&preview);
  let suggestions = report["data"]["suggestions"].as_array().expect("suggestions should be an array");
  assert_eq!(suggestions.len(), 2, "report: {report}");
  assert!(
    suggestions
      .iter()
      .all(|suggestion| suggestion["applicability"] == "machine-applicable"),
    "report: {report}"
  );
  assert_eq!(report["data"]["validation"]["status"], "passed");
  let revision = report["revision"].as_str().expect("preview should return revision");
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
  let applied = run_fix(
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
      revision,
      "--format",
      "json",
    ],
  );
  assert_success(&applied, "Option method apply");
  let updated = fs::read_to_string(&snapshot).expect("updated fixture should read");
  assert!(updated.contains("opt .unwrap"), "snapshot: {updated}");
  assert!(updated.contains("opt .unwrap-or 0"), "snapshot: {updated}");
  let repeated = run_fix(&snapshot, &args);
  assert_success(&repeated, "Option method idempotence preview");
  assert_eq!(parse_stdout(&repeated)["data"]["suggestions"], serde_json::json!([]));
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
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/fix-command.cirru", &snapshot).expect("fixture should copy");
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "def",
        "fix-command.main/option-callbacks",
        "--code",
        "quote $ defn option-callbacks (opt) $ let\n    a $ option:map opt inc\n    b $ option:and-then a $ fn (x) (Some x)\n    c $ option:or-else b $ fn () (Some 0)\n  option:fold c (fn () 0) (fn (x) x)",
      ],
    ),
    "install Option callback helper calls",
  );
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "schema",
        "fix-command.main/option-callbacks",
        "--code",
        "quote $ Fn (Option Number) (-> Number)",
      ],
    ),
    "declare Option receiver schema",
  );
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "add-test",
        "fix-command.main/option-callbacks",
        "callback-result",
        "--code",
        "quote $ assert= 3 $ option-callbacks $ Some 2",
      ],
    ),
    "attach Calcit behavior test",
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
  let preview = run_fix(&snapshot, &args);
  assert_success(&preview, "Option callback preview");
  let report = parse_stdout(&preview);
  let suggestions = report["data"]["suggestions"].as_array().expect("suggestions should be an array");
  assert_eq!(suggestions.len(), 4, "report: {report}");
  assert!(
    suggestions
      .iter()
      .all(|suggestion| suggestion["applicability"] == "machine-applicable"),
    "report: {report}"
  );
  let revision = report["revision"].as_str().expect("preview should return revision");
  let applied = run_fix(
    &snapshot,
    &[
      "--rule",
      "core-option-method-v1",
      "--ns",
      "fix-command.main",
      "--def",
      "option-callbacks",
      "--apply",
      "--allow-no-vcs",
      "--expect-revision",
      revision,
      "--format",
      "json",
    ],
  );
  assert_success(&applied, "Option callback apply");
  let updated = fs::read_to_string(&snapshot).expect("updated fixture should read");
  for method in [".map inc", ".and-then", ".or-else", ".fold"] {
    assert!(updated.contains(method), "missing {method}: {updated}");
  }
  assert!(!updated.contains("option:fold c"), "snapshot: {updated}");
  let repeated = run_fix(&snapshot, &args);
  assert_success(&repeated, "Option callback idempotence preview");
  assert_eq!(parse_stdout(&repeated)["data"]["suggestions"], serde_json::json!([]));
  assert_success(
    &run_calcit(&snapshot, &["test", "fix-command.main/option-callbacks", "--require-match"]),
    "Calcit attached test after Option callback migration",
  );
}

#[test]
fn core_option_method_rule_migrates_proven_empty_option_with_typed_fallback() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("calcit/test-wasm.cirru", &snapshot).expect("copy WASM Snapshot");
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
  let preview = run_fix(&snapshot, &args);
  assert_success(&preview, "empty Option migration preview");
  let report = parse_stdout(&preview);
  assert_eq!(report["data"]["suggestions"][0]["applicability"], "machine-applicable", "{report}");
  assert_eq!(report["data"]["validation"]["status"], "passed", "{report}");
  let applied = run_fix(
    &snapshot,
    &[
      "--rule",
      "core-option-method-v1",
      "--ns",
      "test-wasm.main",
      "--def",
      "test-option-unwrap-or",
      "--apply",
      "--allow-no-vcs",
      "--expect-revision",
      report["revision"].as_str().expect("preview revision"),
      "--format",
      "json",
    ],
  );
  assert_success(&applied, "empty Option migration apply");
  let repeated = run_fix(&snapshot, &args);
  assert_success(&repeated, "empty Option idempotence preview");
  assert_eq!(parse_stdout(&repeated)["data"]["suggestions"], serde_json::json!([]));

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
  let named_preview = run_fix(&named_snapshot, &named_args);
  assert_success(&named_preview, "named empty Option migration preview");
  let named_report = parse_stdout(&named_preview);
  assert_eq!(
    named_report["data"]["suggestions"][0]["applicability"], "machine-applicable",
    "{named_report}"
  );
  assert_eq!(named_report["data"]["validation"]["status"], "passed", "{named_report}");
  let named_applied = run_fix(
    &named_snapshot,
    &[
      "--rule",
      "core-option-method-v1",
      "--ns",
      "test-types-inference.main",
      "--def",
      "infer-named-none-fallback",
      "--apply",
      "--allow-no-vcs",
      "--expect-revision",
      named_report["revision"].as_str().expect("named preview revision"),
      "--format",
      "json",
    ],
  );
  assert_success(&named_applied, "named empty Option migration apply");
  let named_repeated = run_fix(&named_snapshot, &named_args);
  assert_success(&named_repeated, "named empty Option idempotence preview");
  assert_eq!(parse_stdout(&named_repeated)["data"]["suggestions"], serde_json::json!([]));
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
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("calcit/test-wasm.cirru", &snapshot).expect("copy WASM Snapshot");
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
  let preview = run_fix(&snapshot, &args);
  assert_success(&preview, "Result method preview");
  let report = parse_stdout(&preview);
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
  let applied = run_fix(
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
      report["revision"].as_str().expect("preview revision"),
      "--format",
      "json",
    ],
  );
  assert_success(&applied, "Result method apply");
  let repeated = run_fix(&snapshot, &args);
  assert_success(&repeated, "Result method idempotence preview");
  assert_eq!(parse_stdout(&repeated)["data"]["suggestions"], serde_json::json!([]));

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
  let named_preview = run_fix(&named_snapshot, &named_args);
  assert_success(&named_preview, "named Result method preview");
  let named_report = parse_stdout(&named_preview);
  assert_eq!(
    named_report["data"]["suggestions"][0]["applicability"], "machine-applicable",
    "{named_report}"
  );
  assert_eq!(named_report["data"]["validation"]["status"], "passed", "{named_report}");
  let named_applied = run_fix(
    &named_snapshot,
    &[
      "--rule",
      "core-result-method-v1",
      "--ns",
      "test-types-inference.main",
      "--def",
      "infer-named-result-err-fallback",
      "--apply",
      "--allow-no-vcs",
      "--expect-revision",
      named_report["revision"].as_str().expect("named preview revision"),
      "--format",
      "json",
    ],
  );
  assert_success(&named_applied, "named Result method apply");
  let named_repeated = run_fix(&named_snapshot, &named_args);
  assert_success(&named_repeated, "named Result idempotence preview");
  assert_eq!(parse_stdout(&named_repeated)["data"]["suggestions"], serde_json::json!([]));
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
fn result_error_helpers_infer_fallback_without_erasing_error_payload() {
  for definition in ["infer-result-err-fallback", "infer-named-result-err-fallback"] {
    let target = format!("test-types-inference.main/{definition}");
    let result = run_calcit(
      Path::new("calcit/test-types-inference.cirru"),
      &["query", "type-at", &target, "--path", "@3", "--format", "json"],
    );
    assert_success(&result, "Result fallback type query");
    let report = parse_stdout(&result);
    assert_eq!(report["data"]["inferred_type"], "Number", "{report}");
    assert_eq!(report["data"]["confidence"], "exact", "{report}");
  }
  let receiver = run_calcit(
    Path::new("calcit/test-types-inference.cirru"),
    &[
      "query",
      "type-at",
      "test-types-inference.main/infer-result-err-fallback",
      "--path",
      "@3.1",
      "--format",
      "json",
    ],
  );
  assert_success(&receiver, "Result error payload type query");
  assert_eq!(parse_stdout(&receiver)["data"]["inferred_type"], "calcit.core/Result Never Number");
}

#[test]
fn result_success_with_dynamic_payload_stays_open_across_fallback() {
  for (definition, expected_type, expected_confidence) in [
    ("infer-later-dynamic-generic", "Dynamic", "unknown"),
    ("infer-result-ok-open", "Dynamic", "unknown"),
    ("infer-named-result-ok-open", "Dynamic", "unknown"),
    ("infer-result-ok-concrete", "Number", "exact"),
    ("infer-named-result-ok-concrete", "Number", "exact"),
    ("infer-result-err-fallback", "Number", "exact"),
    ("infer-named-result-err-fallback", "Number", "exact"),
  ] {
    let target = format!("test-types-inference.main/{definition}");
    let result = run_calcit(
      Path::new("calcit/test-types-inference.cirru"),
      &["query", "type-at", &target, "--path", "@3", "--format", "json"],
    );
    assert_success(&result, "Result success and fallback type query");
    let report = parse_stdout(&result);
    assert_eq!(report["data"]["inferred_type"], expected_type, "{target}: {report}");
    assert_eq!(report["data"]["confidence"], expected_confidence, "{target}: {report}");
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
  let preview = run_fix(&snapshot, &args);
  assert_success(&preview, "concrete Result success method preview");
  let report = parse_stdout(&preview);
  assert_eq!(report["data"]["suggestions"][0]["applicability"], "machine-applicable", "{report}");
  let applied = run_fix(
    &snapshot,
    &[
      "--rule",
      "core-result-method-v1",
      "--ns",
      "test-types-inference.main",
      "--def",
      "infer-result-ok-concrete",
      "--apply",
      "--allow-no-vcs",
      "--expect-revision",
      report["revision"].as_str().expect("preview revision"),
      "--format",
      "json",
    ],
  );
  assert_success(&applied, "concrete Result success method apply");
  let repeated = run_fix(&snapshot, &args);
  assert_success(&repeated, "concrete Result success method idempotence preview");
  assert_eq!(parse_stdout(&repeated)["data"]["suggestions"], serde_json::json!([]));

  let open = run_fix(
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
  );
  assert_success(&open, "dynamic Result success method preview");
  let open_report = parse_stdout(&open);
  assert_eq!(
    open_report["data"]["suggestions"][0]["applicability"], "requires-review",
    "{open_report}"
  );
}

#[test]
fn core_nominal_predicate_rules_migrate_proven_calls_idempotently() {
  let directory = TestDirectory::create();
  for (definition, rule) in [
    ("infer-option-some-predicate", "core-option-method-v1"),
    ("infer-option-none-predicate", "core-option-method-v1"),
    ("infer-result-ok-predicate", "core-result-method-v1"),
    ("infer-result-err-predicate", "core-result-method-v1"),
  ] {
    let snapshot = directory.path().join(format!("{definition}.cirru"));
    copy_with_legacy_option_helpers(&snapshot);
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
    let preview = run_fix(&snapshot, &args);
    assert_success(&preview, "nominal predicate preview");
    let report = parse_stdout(&preview);
    assert_eq!(report["data"]["suggestions"][0]["applicability"], "machine-applicable", "{report}");
    assert_eq!(report["data"]["validation"]["status"], "passed", "{report}");

    let applied = run_fix(
      &snapshot,
      &[
        "--rule",
        rule,
        "--ns",
        "test-types-inference.main",
        "--def",
        definition,
        "--apply",
        "--allow-no-vcs",
        "--expect-revision",
        report["revision"].as_str().expect("preview revision"),
        "--format",
        "json",
      ],
    );
    assert_success(&applied, "nominal predicate apply");
    let repeated = run_fix(&snapshot, &args);
    assert_success(&repeated, "nominal predicate idempotence preview");
    assert_eq!(parse_stdout(&repeated)["data"]["suggestions"], serde_json::json!([]));
    let target = format!("test-types-inference.main/{definition}");
    assert_success(
      &run_calcit(&snapshot, &["test", &target, "--require-match"]),
      "nominal predicate behavior after migration",
    );
  }

  for (definition, helper, rule) in [
    ("open-option-predicate", "option:some?", "core-option-method-v1"),
    ("open-result-predicate", "result:ok?", "core-result-method-v1"),
  ] {
    let snapshot = directory.path().join(format!("{definition}.cirru"));
    fs::copy("calcit/test-types-inference.cirru", &snapshot).expect("copy open predicate Snapshot");
    let target = format!("test-types-inference.main/{definition}");
    let code = format!("quote $ defn {definition} (value) ({helper} value)");
    assert_success(
      &run_calcit(&snapshot, &["edit", "def", &target, "--input-format", "cirru", "--code", &code]),
      "install open predicate source",
    );
    assert_success(
      &run_calcit(
        &snapshot,
        &[
          "edit",
          "schema",
          &target,
          "--input-format",
          "cirru",
          "--code",
          "quote $ Fn Dynamic (-> Bool)",
        ],
      ),
      "declare open predicate source",
    );
    let preview = run_fix(
      &snapshot,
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
    assert!(diagnostic.contains("E_DYNAMIC_NOMINAL_ARGUMENT"), "{diagnostic}");
  }
}

#[test]
fn strict_result_success_consumption_rejects_dynamic_payload() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  copy_with_legacy_option_helpers(&snapshot);
  let target = "test-types-inference.main/consume-open-result";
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
        "quote $ defn consume-open-result (value) ((result:unwrap-or (Result :ok value) 7) .add 1)",
      ],
    ),
    "install open Result consumer",
  );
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
        "quote $ Fn Dynamic (-> Number)",
      ],
    ),
    "declare open Result consumer",
  );
  let checked = run_calcit(&snapshot, &["--check-only", "--init-fn", target]);
  assert!(
    !checked.status.success(),
    "Dynamic success payload must not become a statically callable Number"
  );
  let diagnostic = String::from_utf8_lossy(&checked.stderr);
  assert!(
    diagnostic.contains("E_DYNAMIC_METHOD_DISPATCH") && diagnostic.contains(".add"),
    "{diagnostic}"
  );
}

#[test]
fn core_result_method_rule_keeps_open_and_shadowed_receivers_for_review() {
  let directory = TestDirectory::create();
  for (name, code, schema) in [
    (
      "open-result",
      "quote $ defn open-result (value) (result:unwrap-or value 7)",
      "quote $ Fn (Result Dynamic Number) (-> Dynamic)",
    ),
    (
      "open-ok-result",
      "quote $ defn open-ok-result (value) (result:unwrap-or (Result :ok value) 7)",
      "quote $ Fn Dynamic (-> Dynamic)",
    ),
  ] {
    let snapshot = directory.path().join(format!("{name}.cirru"));
    fs::copy("tests/fixtures/fix-command.cirru", &snapshot).expect("copy fix fixture");
    let target = format!("fix-command.main/{name}");
    assert_success(
      &run_calcit(&snapshot, &["edit", "def", &target, "--code", code]),
      "install Result helper call",
    );
    assert_success(
      &run_calcit(&snapshot, &["edit", "schema", &target, "--code", schema]),
      "declare Result schema",
    );
    let preview = run_fix(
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
    );
    assert_success(&preview, "open Result preview");
    let report = parse_stdout(&preview);
    assert_eq!(report["data"]["suggestions"][0]["applicability"], "requires-review", "{report}");
  }

  let snapshot = directory.path().join("shadowed-result.cirru");
  fs::copy("tests/fixtures/fix-command.cirru", &snapshot).expect("copy shadowing fixture");
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "def",
        "fix-command.main/Result",
        "--code",
        "quote $ defenum Result ([] T E) (:ok T) (:err E)",
      ],
    ),
    "install local Result enum",
  );
  assert_success(
    &run_calcit(&snapshot, &["edit", "schema", "fix-command.main/Result", "--code", "quote EnumDef"]),
    "declare local Result enum",
  );
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "def",
        "fix-command.main/shadowed-result",
        "--code",
        "quote $ defn shadowed-result () (result:unwrap-or (Result :err 3) 7)",
      ],
    ),
    "install core helper with local Result constructor",
  );
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "schema",
        "fix-command.main/shadowed-result",
        "--code",
        "quote $ Fn (-> Number)",
      ],
    ),
    "declare shadowed helper schema",
  );
  let preview = run_fix(
    &snapshot,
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
  );
  assert_success(&preview, "shadowed Result preview");
  let report = parse_stdout(&preview);
  assert_eq!(report["data"]["suggestions"][0]["applicability"], "requires-review", "{report}");
}

#[test]
fn core_option_method_rule_requires_review_without_proven_receiver() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/fix-command.cirru", &snapshot).expect("fixture should copy");
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "def",
        "fix-command.main/open-option",
        "--code",
        "quote $ defn open-option (opt) option:unwrap-or opt 0",
      ],
    ),
    "install open Option helper call",
  );
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "schema",
        "fix-command.main/open-option",
        "--code",
        "quote $ Fn (Option Dynamic) (-> Dynamic)",
      ],
    ),
    "declare open Option receiver schema",
  );
  let preview = run_fix(
    &snapshot,
    &[
      "--rule",
      "core-option-method-v1",
      "--ns",
      "fix-command.main",
      "--def",
      "open-option",
      "--format",
      "json",
    ],
  );
  assert_success(&preview, "open Option preview");
  let report = parse_stdout(&preview);
  assert_eq!(
    report["data"]["suggestions"][0]["applicability"], "requires-review",
    "report: {report}"
  );
  assert_eq!(report["data"]["suggestions"][0]["replacement"], serde_json::Value::Null);
  assert_eq!(report["data"]["validation"]["checked_operations"], 0);

  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "def",
        "fix-command.main/option-helper-value",
        "--code",
        "quote $ defn option-helper-value () option:unwrap",
      ],
    ),
    "install Option helper as a function value",
  );
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "schema",
        "fix-command.main/option-helper-value",
        "--code",
        "quote $ Fn (-> Dynamic)",
      ],
    ),
    "declare helper-value schema",
  );
  let value = run_fix(
    &snapshot,
    &[
      "--rule",
      "core-option-method-v1",
      "--ns",
      "fix-command.main",
      "--def",
      "option-helper-value",
      "--format",
      "json",
    ],
  );
  assert_success(&value, "Option helper function-value preview");
  let report = parse_stdout(&value);
  assert_eq!(
    report["data"]["suggestions"][0]["applicability"], "requires-review",
    "report: {report}"
  );
  assert_eq!(report["data"]["suggestions"][0]["replacement"], serde_json::Value::Null);
}

#[test]
fn core_option_method_rule_uses_source_receiver_type_evidence() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/fix-command.cirru", &snapshot).expect("fixture should copy");
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "def",
        "fix-command.main/env-or",
        "--code",
        "quote $ defn env-or () $ option:unwrap-or (get-env |CALCIT_TEST_ENV) |missing",
      ],
    ),
    "install direct get-env helper call",
  );
  assert_success(
    &run_calcit(
      &snapshot,
      &["edit", "schema", "fix-command.main/env-or", "--code", "quote $ Fn (-> String)"],
    ),
    "declare env-or schema",
  );
  let args = [
    "--rule",
    "core-option-method-v1",
    "--ns",
    "fix-command.main",
    "--def",
    "env-or",
    "--format",
    "json",
  ];
  let preview = run_fix(&snapshot, &args);
  assert_success(&preview, "get-env Option method preview");
  let report = parse_stdout(&preview);
  assert_eq!(report["data"]["suggestions"][0]["applicability"], "machine-applicable", "{report}");
  assert_eq!(report["data"]["validation"]["status"], "passed");
  let revision = report["revision"].as_str().expect("preview revision");
  let applied = run_fix(
    &snapshot,
    &[
      "--rule",
      "core-option-method-v1",
      "--ns",
      "fix-command.main",
      "--def",
      "env-or",
      "--apply",
      "--allow-no-vcs",
      "--expect-revision",
      revision,
      "--format",
      "json",
    ],
  );
  assert_success(&applied, "get-env Option method apply");
  let updated = fs::read_to_string(&snapshot).expect("updated fixture should read");
  assert!(updated.contains("get-env |CALCIT_TEST_ENV"), "snapshot: {updated}");
  assert!(updated.contains(".unwrap-or |missing"), "snapshot: {updated}");

  // Typed nth lowering gives an inner List node the original call coordinates.
  let target = "fix-command.main/nth-or";
  for args in [
    vec![
      "edit",
      "def",
      target,
      "--input-format",
      "cirru",
      "--code",
      "quote $ defn nth-or (tails calls) $ option:unwrap-or (nth (do (swap! calls inc) tails) 0) 9",
    ],
    vec![
      "edit",
      "schema",
      target,
      "--input-format",
      "cirru",
      "--code",
      "quote $ Fn (List Number) (Ref Number) (-> Number)",
    ],
    vec![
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
  ] {
    assert_success(&run_calcit(&snapshot, &args), "install lowered receiver contract");
  }
  // The helper call itself now warns (E_OPTION_HELPER_CALL, #2653), and the
  // test runner blocks on warnings; the migrated call is run below.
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
  let preview = run_fix(&snapshot, &selector);
  assert_success(&preview, "preview lowered receiver migration");
  let report = parse_stdout(&preview);
  assert_eq!(fs::read(&snapshot).expect("source bytes"), before);
  assert_eq!(report["data"]["suggestions"].as_array().unwrap().len(), 1, "{report}");
  assert_eq!(report["data"]["suggestions"][0]["applicability"], "machine-applicable", "{report}");
  let mut apply = selector.to_vec();
  apply.extend([
    "--apply",
    "--allow-no-vcs",
    "--expect-revision",
    report["revision"].as_str().unwrap(),
  ]);
  assert_success(&run_fix(&snapshot, &apply), "apply proven source receiver migration");
  assert_success(
    &run_calcit(&snapshot, &["test", target, "--require-match"]),
    "migrated receiver semantics",
  );
  let repeated = run_fix(&snapshot, &selector);
  assert_success(&repeated, "repeat lowered receiver migration");
  assert_eq!(parse_stdout(&repeated)["data"]["suggestions"], serde_json::json!([]));
}

#[test]
fn core_option_method_rule_accepts_single_use_core_macro_wrappers() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/fix-command.cirru", &snapshot).expect("fixture should copy");
  for (definition, code, return_type) in [
    (
      "asserted-option",
      "quote $ defn asserted-option (opt) $ assert= 2 $ do $ option:unwrap-or opt 0",
      "Unit",
    ),
    (
      "closure-option",
      "quote $ defn closure-option (opt) $ let ((f $ fn () $ option:unwrap-or opt 0)) (f)",
      "Number",
    ),
  ] {
    let target = format!("fix-command.main/{definition}");
    assert_success(
      &run_calcit(&snapshot, &["edit", "def", &target, "--code", code]),
      "install macro-wrapped helper call",
    );
    let schema = format!("quote $ Fn (Option Number) (-> {return_type})");
    assert_success(
      &run_calcit(&snapshot, &["edit", "schema", &target, "--code", &schema]),
      "declare Option receiver schema",
    );
    let behavior = if definition == "asserted-option" {
      "quote $ asserted-option $ Option :some 2"
    } else {
      "quote $ assert= 2 $ closure-option $ Option :some 2"
    };
    assert_success(
      &run_calcit(&snapshot, &["edit", "add-test", &target, "preserves-result", "--code", behavior]),
      "attach Calcit behavior test",
    );
    let preview = run_fix(
      &snapshot,
      &[
        "--rule",
        "core-option-method-v1",
        "--ns",
        "fix-command.main",
        "--def",
        definition,
        "--format",
        "json",
      ],
    );
    assert_success(&preview, "macro-wrapped Option method preview");
    let report = parse_stdout(&preview);
    assert_eq!(report["data"]["suggestions"][0]["applicability"], "machine-applicable", "{report}");
    assert_eq!(report["data"]["validation"]["status"], "passed", "{report}");
    let applied = run_fix(
      &snapshot,
      &[
        "--rule",
        "core-option-method-v1",
        "--ns",
        "fix-command.main",
        "--def",
        definition,
        "--apply",
        "--allow-no-vcs",
        "--expect-revision",
        report["revision"].as_str().expect("preview revision"),
        "--format",
        "json",
      ],
    );
    assert_success(&applied, "macro-wrapped Option method apply");
    let repeated = run_fix(
      &snapshot,
      &[
        "--rule",
        "core-option-method-v1",
        "--ns",
        "fix-command.main",
        "--def",
        definition,
        "--format",
        "json",
      ],
    );
    assert_success(&repeated, "macro-wrapped Option method idempotence");
    assert_eq!(parse_stdout(&repeated)["data"]["suggestions"], serde_json::json!([]));
    assert_success(
      &run_calcit(&snapshot, &["test", &target, "--require-match"]),
      "Calcit behavior test after macro-wrapped migration",
    );
  }
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "def",
        "fix-command.main/gated-option",
        "--code",
        "quote $ defn gated-option (opt) $ if-not false (option:unwrap-or opt 0) 0",
      ],
    ),
    "install unapproved macro wrapper",
  );
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "schema",
        "fix-command.main/gated-option",
        "--code",
        "quote $ Fn (Option Number) (-> Number)",
      ],
    ),
    "declare gated Option schema",
  );
  let unknown_macro = run_fix(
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
  );
  assert_success(&unknown_macro, "unapproved macro preview");
  let report = parse_stdout(&unknown_macro);
  assert_eq!(report["data"]["suggestions"][0]["applicability"], "requires-review", "{report}");
  assert_eq!(report["data"]["suggestions"][0]["replacement"], serde_json::Value::Null);
}

#[test]
fn core_option_method_rule_resolves_short_option_name_in_source_namespace() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("calcit/test-types-inference.cirru", &snapshot).expect("copy Calcit inference Snapshot");
  for definition in ["infer-raise-left", "infer-raise-right"] {
    let target = format!("test-types-inference.main/{definition}");
    assert_success(
      &run_calcit(
        &snapshot,
        &[
          "tree",
          "replace",
          &target,
          "--path",
          "@3.2",
          "--input-format",
          "cirru",
          "--expect",
          "quote $ value .unwrap",
          "--code",
          "quote $ option:unwrap value",
        ],
      ),
      "restore legacy source call in temporary Snapshot",
    );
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
    let preview = run_fix(&snapshot, &args);
    assert_success(&preview, "short core Option preview");
    let report = parse_stdout(&preview);
    assert_eq!(report["data"]["suggestions"][0]["applicability"], "machine-applicable", "{report}");
    assert_eq!(report["data"]["validation"]["status"], "passed", "{report}");
    let applied = run_fix(
      &snapshot,
      &[
        "--rule",
        "core-option-method-v1",
        "--ns",
        "test-types-inference.main",
        "--def",
        definition,
        "--apply",
        "--allow-no-vcs",
        "--expect-revision",
        report["revision"].as_str().expect("preview revision"),
        "--format",
        "json",
      ],
    );
    assert_success(&applied, "short core Option apply");
    let repeated = run_fix(&snapshot, &args);
    assert_success(&repeated, "short core Option idempotence");
    assert_eq!(parse_stdout(&repeated)["data"]["suggestions"], serde_json::json!([]));
    assert_success(
      &run_calcit(&snapshot, &["test", &target, "--require-match"]),
      "Calcit Option/raise behavior test",
    );
  }
}

#[test]
fn scoped_fix_preserves_unselected_short_schema_surface() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("calcit/test-types-inference.cirru", &snapshot).expect("copy Calcit inference Snapshot");
  assert_success(
    &run_calcit(
      &snapshot,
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
    ),
    "restore legacy helper in a temporary Snapshot",
  );
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "schema",
        "test-types-inference.main/dynamic-last-compat",
        "--code",
        "quote $ Fn Dynamic (-> $ Option Dynamic)",
      ],
    ),
    "restore the unrelated short Option schema",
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
  let preview = run_fix(&snapshot, &args);
  assert_success(&preview, "preview scoped Option migration");
  let report = parse_stdout(&preview);
  assert_eq!(report["data"]["suggestions"].as_array().map(Vec::len), Some(1));
  assert_eq!(fs::read_to_string(&snapshot).expect("read after preview"), before);
  let applied = run_fix(
    &snapshot,
    &[
      "--rule",
      "core-option-method-v1",
      "--ns",
      "test-types-inference.main",
      "--def",
      "infer-raise-left",
      "--apply",
      "--allow-no-vcs",
      "--expect-revision",
      report["revision"].as_str().expect("preview revision"),
      "--format",
      "json",
    ],
  );
  assert_success(&applied, "apply scoped Option migration");
  assert_eq!(parse_stdout(&applied)["data"]["new_revision"], report["data"]["new_revision"]);
  let after = fs::read_to_string(&snapshot).expect("read applied Snapshot");
  assert_eq!(after, before.replacen("option:unwrap value", "value .unwrap", 1));
  let repeated = run_fix(&snapshot, &args);
  assert_success(&repeated, "repeat scoped Option migration");
  assert_eq!(parse_stdout(&repeated)["data"]["suggestions"], serde_json::json!([]));
}

#[test]
fn core_option_method_rule_does_not_assume_shadowed_short_option_is_core() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/fix-command.cirru", &snapshot).expect("fixture should copy");
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "def",
        "fix-command.main/Option",
        "--code",
        "quote $ defenum Option ([] 'T) (:some 'T) (:none)",
      ],
    ),
    "install local Option enum",
  );
  assert_success(
    &run_calcit(&snapshot, &["edit", "schema", "fix-command.main/Option", "--code", "quote EnumDef"]),
    "declare local Option enum",
  );
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "def",
        "fix-command.main/shadowed-option",
        "--code",
        "quote $ defn shadowed-option () $ option:unwrap $ Option :some 2",
      ],
    ),
    "install core helper call with local Option constructor",
  );
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "schema",
        "fix-command.main/shadowed-option",
        "--code",
        "quote $ Fn (-> Number)",
      ],
    ),
    "declare helper schema",
  );
  let preview = run_fix(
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
  );
  assert_success(&preview, "shadowed short Option preview");
  let report = parse_stdout(&preview);
  assert_eq!(report["data"]["suggestions"][0]["applicability"], "requires-review", "{report}");
  assert_eq!(report["data"]["suggestions"][0]["replacement"], serde_json::Value::Null);
}

#[test]
fn imported_callable_return_keeps_its_declaration_namespace() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/fix-command.cirru", &snapshot).expect("fixture should copy");
  assert_success(
    &run_calcit(&snapshot, &["edit", "add-ns", "fix-command.foreign"]),
    "add foreign namespace",
  );
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "def",
        "fix-command.foreign/Option",
        "--code",
        "quote $ defenum Option ([] 'T) (:some 'T) (:none)",
      ],
    ),
    "install foreign Option enum",
  );
  assert_success(
    &run_calcit(
      &snapshot,
      &["edit", "schema", "fix-command.foreign/Option", "--code", "quote EnumDef"],
    ),
    "declare foreign Option enum",
  );
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "def",
        "fix-command.foreign/make-option",
        "--code",
        "quote $ defn make-option () $ Option :some 2",
      ],
    ),
    "install foreign Option constructor",
  );
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "schema",
        "fix-command.foreign/make-option",
        "--code",
        "quote $ Fn (-> $ Option Number)",
      ],
    ),
    "declare short foreign Option return",
  );
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "def",
        "fix-command.main/foreign-value",
        "--code",
        "quote $ defn foreign-value () $ fix-command.foreign/make-option",
      ],
    ),
    "install cross-namespace caller",
  );
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "schema",
        "fix-command.main/foreign-value",
        "--code",
        "quote $ Fn (-> $ fix-command.foreign/Option Number)",
      ],
    ),
    "declare qualified consumer return",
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

  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "def",
        "fix-command.foreign/make-option-hinted",
        "--code",
        "quote $ defn make-option-hinted () (hint-fn $ Fn (-> $ Option Number)) $ Option :some 3",
      ],
    ),
    "install hint-only foreign callable",
  );
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "def",
        "fix-command.main/foreign-hinted-value",
        "--code",
        "quote $ defn foreign-hinted-value () $ fix-command.foreign/make-option-hinted",
      ],
    ),
    "install caller of hint-only foreign callable",
  );
  let hinted = run_calcit(
    &snapshot,
    &[
      "query",
      "type-at",
      "fix-command.main/foreign-hinted-value",
      "--path",
      "@3",
      "--format",
      "json",
    ],
  );
  assert_success(&hinted, "query hint-only imported return type");
  let report = parse_stdout(&hinted);
  assert_eq!(report["data"]["inferred_type"], "fix-command.foreign/Option Number", "{report}");

  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "def",
        "fix-command.foreign/pass-through",
        "--code",
        "quote $ defn pass-through (value) value",
      ],
    ),
    "install cross-namespace generic helper",
  );
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "schema",
        "fix-command.foreign/pass-through",
        "--code",
        "quote $ Fn T (-> T) (:generics T)",
      ],
    ),
    "declare generic identity contract",
  );
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "def",
        "fix-command.main/Option",
        "--code",
        "quote $ defenum Option ([] 'T) (:some 'T) (:none)",
      ],
    ),
    "install caller-owned Option enum",
  );
  assert_success(
    &run_calcit(&snapshot, &["edit", "schema", "fix-command.main/Option", "--code", "quote EnumDef"]),
    "declare caller-owned Option enum",
  );
  let foreign_again = run_calcit(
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
  assert_success(&foreign_again, "query foreign return after caller shadowing");
  let foreign_again_report = parse_stdout(&foreign_again);
  assert_eq!(
    foreign_again_report["data"]["inferred_type"], "fix-command.foreign/Option Number",
    "{foreign_again_report}"
  );
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "def",
        "fix-command.main/passed-option",
        "--code",
        "quote $ defn passed-option () $ fix-command.foreign/pass-through $ assert-type (fix-command.main/Option :some 4) $ quote $ fix-command.main/Option Number",
      ],
    ),
    "install generic caller",
  );
  let passed = run_calcit(
    &snapshot,
    &[
      "query",
      "type-at",
      "fix-command.main/passed-option",
      "--path",
      "@3",
      "--format",
      "json",
    ],
  );
  assert_success(&passed, "query generic caller-owned return type");
  let report = parse_stdout(&passed);
  assert_eq!(report["data"]["inferred_type"], "fix-command.main/Option Number", "{report}");
}
