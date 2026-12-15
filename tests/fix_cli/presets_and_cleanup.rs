use super::*;

#[test]
fn surface_latest_preset_migrates_named_enum_and_struct_constructors() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/fix-command.cirru", &snapshot).expect("fixture should copy");

  let enum_preview = run_fix(
    &snapshot,
    &[
      "--ns",
      "fix-command.main",
      "--def",
      "legacy-enum",
      "--preset",
      "surface-latest-v1",
      "--format",
      "json",
    ],
  );
  assert!(
    enum_preview.status.success(),
    "stderr:\n{}",
    String::from_utf8_lossy(&enum_preview.stderr)
  );
  let report = parse_stdout(&enum_preview);
  assert_eq!(report["data"]["filters"]["preset_id"], "surface-latest-v1");
  assert_eq!(report["data"]["filters"]["expanded_rule_ids"].as_array().map(Vec::len), Some(4));
  assert_eq!(report["data"]["filters"]["expanded_rules"].as_array().map(Vec::len), Some(4));
  assert!(
    report["data"]["filters"]["expanded_rules"]
      .as_array()
      .expect("expanded rule metadata should be an array")
      .iter()
      .all(|rule| rule["lifecycle"] == "current-semantics" && rule["source_version_required"] == false)
  );
  assert_eq!(
    report["data"]["filters"]["expanded_rules"][0]["evidence_source"],
    "current-diagnostic"
  );
  assert_eq!(report["data"]["suggestions"][0]["rule_id"], "named-enum-constructor-v1");

  let enum_applied = run_fix(
    &snapshot,
    &[
      "--ns",
      "fix-command.main",
      "--def",
      "legacy-enum",
      "--preset",
      "surface-latest-v1",
      "--apply",
      "--allow-no-vcs",
      "--format",
      "json",
    ],
  );
  assert!(
    enum_applied.status.success(),
    "stderr:\n{}",
    String::from_utf8_lossy(&enum_applied.stderr)
  );

  let struct_preview = run_fix(
    &snapshot,
    &[
      "--ns",
      "fix-command.main",
      "--def",
      "legacy-struct",
      "--preset",
      "surface-latest-v1",
      "--format",
      "json",
    ],
  );
  assert!(
    struct_preview.status.success(),
    "stderr:\n{}",
    String::from_utf8_lossy(&struct_preview.stderr)
  );
  assert_eq!(
    parse_stdout(&struct_preview)["data"]["suggestions"][0]["rule_id"],
    "named-struct-constructor-v1"
  );
  let struct_applied = run_fix(
    &snapshot,
    &[
      "--ns",
      "fix-command.main",
      "--def",
      "legacy-struct",
      "--preset",
      "surface-latest-v1",
      "--apply",
      "--allow-no-vcs",
      "--format",
      "json",
    ],
  );
  assert!(
    struct_applied.status.success(),
    "stderr:\n{}",
    String::from_utf8_lossy(&struct_applied.stderr)
  );

  let nested_applied = run_fix(
    &snapshot,
    &[
      "--ns",
      "fix-command.main",
      "--def",
      "legacy-nested",
      "--preset",
      "surface-latest-v1",
      "--apply",
      "--allow-no-vcs",
      "--format",
      "json",
    ],
  );
  assert!(
    nested_applied.status.success(),
    "stderr:\n{}",
    String::from_utf8_lossy(&nested_applied.stderr)
  );
  for definition in ["legacy-enum-overlap", "legacy-struct-overlap"] {
    let applied = run_fix(
      &snapshot,
      &[
        "--ns",
        "fix-command.main",
        "--def",
        definition,
        "--preset",
        "surface-latest-v1",
        "--apply",
        "--allow-no-vcs",
        "--format",
        "json",
      ],
    );
    assert!(
      applied.status.success(),
      "overlap migration failed for {definition}:\n{}",
      String::from_utf8_lossy(&applied.stderr)
    );
  }
  let updated = fs::read_to_string(&snapshot).expect("updated fixture should read");
  assert!(updated.contains("defn legacy-enum () (FixPersonChoice :none)"));
  assert!(updated.contains("defn legacy-struct () (FixPerson :name |Ada :age 1)"));
  assert!(updated.contains("FixPersonChoice :person $ FixPerson :name |Ada :age 1"));

  for definition in [
    "legacy-enum",
    "legacy-struct",
    "legacy-nested",
    "legacy-enum-overlap",
    "legacy-struct-overlap",
  ] {
    let target = format!("fix-command.main/{definition}");
    let calcit_test = run_calcit(&snapshot, &["test", target.as_str(), "--require-match"]);
    assert!(
      calcit_test.status.success(),
      "Calcit definition test failed for {definition}:\nstdout:\n{}\nstderr:\n{}",
      String::from_utf8_lossy(&calcit_test.stdout),
      String::from_utf8_lossy(&calcit_test.stderr)
    );
  }

  for definition in [
    "legacy-enum",
    "legacy-struct",
    "legacy-nested",
    "legacy-enum-overlap",
    "legacy-struct-overlap",
  ] {
    let repeated = run_fix(
      &snapshot,
      &[
        "--ns",
        "fix-command.main",
        "--def",
        definition,
        "--preset",
        "surface-latest-v1",
        "--format",
        "json",
      ],
    );
    assert!(repeated.status.success(), "stderr:\n{}", String::from_utf8_lossy(&repeated.stderr));
    assert_eq!(parse_stdout(&repeated)["data"]["changed"], false);
  }
}

#[test]
fn surface_latest_v2_unwraps_single_expression_do_without_changing_v1() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/fix-command.cirru", &snapshot).expect("fixture should copy");

  let v1_preview = run_fix(
    &snapshot,
    &[
      "--ns",
      "fix-command.main",
      "--def",
      "single-do-positions",
      "--preset",
      "surface-latest-v1",
      "--format",
      "json",
    ],
  );
  assert!(
    v1_preview.status.success(),
    "stderr:\n{}",
    String::from_utf8_lossy(&v1_preview.stderr)
  );
  let v1_report = parse_stdout(&v1_preview);
  assert_eq!(v1_report["data"]["changed"], false);
  assert_eq!(
    v1_report["data"]["filters"]["expanded_rule_ids"],
    serde_json::json!([
      "removed-data-api-v1",
      "named-enum-constructor-v1",
      "named-struct-constructor-v1",
      "redundant-do-v1"
    ])
  );

  let preview = run_fix(
    &snapshot,
    &[
      "--ns",
      "fix-command.main",
      "--def",
      "single-do-positions",
      "--preset",
      "surface-latest-v2",
      "--format",
      "json",
    ],
  );
  assert!(preview.status.success(), "stderr:\n{}", String::from_utf8_lossy(&preview.stderr));
  let report = parse_stdout(&preview);
  assert_eq!(report["data"]["filters"]["preset_id"], "surface-latest-v2");
  assert_eq!(
    report["data"]["filters"]["expanded_rule_ids"],
    serde_json::json!([
      "removed-data-api-v1",
      "named-enum-constructor-v1",
      "named-struct-constructor-v1",
      "redundant-do-v1",
      "single-expression-do-v1"
    ])
  );
  assert_eq!(report["data"]["suggestions"].as_array().map(Vec::len), Some(4));
  assert!(
    report["data"]["suggestions"]
      .as_array()
      .expect("suggestions should be an array")
      .iter()
      .all(|suggestion| suggestion["rule_id"] == "single-expression-do-v1")
  );

  let applied = run_fix(
    &snapshot,
    &[
      "--ns",
      "fix-command.main",
      "--def",
      "single-do-positions",
      "--preset",
      "surface-latest-v2",
      "--apply",
      "--allow-no-vcs",
      "--format",
      "json",
    ],
  );
  assert!(applied.status.success(), "stderr:\n{}", String::from_utf8_lossy(&applied.stderr));
  let updated = fs::read_to_string(&snapshot).expect("updated fixture should read");
  assert!(updated.contains("'single-do-positions"));
  assert!(updated.contains("chosen value"));
  assert!(updated.contains("if true (+ chosen 1) 0"));

  let calcit_test = run_calcit(&snapshot, &["test", "fix-command.main/single-do-positions", "--require-match"]);
  assert!(
    calcit_test.status.success(),
    "Calcit definition test failed:\nstdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&calcit_test.stdout),
    String::from_utf8_lossy(&calcit_test.stderr)
  );

  let repeated = run_fix(
    &snapshot,
    &[
      "--ns",
      "fix-command.main",
      "--def",
      "single-do-positions",
      "--preset",
      "surface-latest-v2",
      "--format",
      "json",
    ],
  );
  assert!(repeated.status.success(), "stderr:\n{}", String::from_utf8_lossy(&repeated.stderr));
  assert_eq!(parse_stdout(&repeated)["data"]["suggestions"].as_array().map(Vec::len), Some(0));

  let overlap = run_fix(
    &snapshot,
    &[
      "--ns",
      "fix-command.main",
      "--def",
      "legacy-enum-overlap",
      "--preset",
      "surface-latest-v2",
      "--apply",
      "--allow-no-vcs",
      "--format",
      "json",
    ],
  );
  assert!(overlap.status.success(), "stderr:\n{}", String::from_utf8_lossy(&overlap.stderr));
  let overlap_test = run_calcit(&snapshot, &["test", "fix-command.main/legacy-enum-overlap", "--require-match"]);
  assert!(
    overlap_test.status.success(),
    "Calcit overlap test failed:\nstdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&overlap_test.stdout),
    String::from_utf8_lossy(&overlap_test.stderr)
  );

  for definition in ["quoted-single-do", "single-do-macro"] {
    let preview = run_fix(
      &snapshot,
      &[
        "--ns",
        "fix-command.main",
        "--def",
        definition,
        "--preset",
        "surface-latest-v2",
        "--format",
        "json",
      ],
    );
    assert!(preview.status.success(), "stderr:\n{}", String::from_utf8_lossy(&preview.stderr));
    assert_eq!(parse_stdout(&preview)["data"]["suggestions"].as_array().map(Vec::len), Some(0));
    let target = format!("fix-command.main/{definition}");
    let calcit_test = run_calcit(&snapshot, &["test", target.as_str(), "--require-match"]);
    assert!(
      calcit_test.status.success(),
      "Calcit definition test failed for {definition}:\nstdout:\n{}\nstderr:\n{}",
      String::from_utf8_lossy(&calcit_test.stdout),
      String::from_utf8_lossy(&calcit_test.stderr)
    );
  }
}

#[test]
fn core_api_028_preset_composes_nested_leaf_renames_and_is_idempotent() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/fix-command.cirru", &snapshot).expect("fixture should copy");
  let target = "fix-command.main/api-alias-summary";
  for args in [
    vec![
      "edit",
      "def",
      "fix-command.main/api-summary-label",
      "--input-format",
      "cirru",
      "--code",
      "quote $ defn api-summary-label (text)\n  , text",
    ],
    vec![
      "edit",
      "schema",
      "fix-command.main/api-summary-label",
      "--input-format",
      "cirru",
      "--code",
      "quote $ Fn String (-> String)",
    ],
    vec![
      "edit",
      "def",
      target,
      "--input-format",
      "cirru",
      "--code",
      "quote $ defn api-alias-summary (xs)\n  api-summary-label $ to-string $ &turn-tag $ to-string $ turn-symbol $ &str:concat |n $ to-string $ &list:count $ &list:append xs 3",
    ],
    vec![
      "edit",
      "schema",
      target,
      "--input-format",
      "cirru",
      "--code",
      "quote $ Fn (List Number) (-> String)",
    ],
    vec![
      "edit",
      "add-test",
      target,
      "nested-alias-semantics",
      "--tags",
      "unit",
      "--input-format",
      "cirru",
      "--code",
      "quote $ do\n  assert= |n4 $ api-alias-summary ([] 1 2 3)\n  assert= |n1 $ api-alias-summary ([])",
    ],
  ] {
    assert_success(&run_calcit(&snapshot, &args), "install nested API fixture through Calcit CLI");
  }
  assert_success(
    &run_calcit(&snapshot, &["test", target, "--require-match"]),
    "original Calcit semantics",
  );
  let original = fs::read(&snapshot).expect("original snapshot");
  let old = run_fix(
    &snapshot,
    &[
      "--preset",
      "surface-latest-v2",
      "--ns",
      "fix-command.main",
      "--def",
      "api-alias-summary",
      "--format",
      "json",
    ],
  );
  assert_success(&old, "frozen surface preset");
  assert_eq!(parse_stdout(&old)["data"]["suggestions"], serde_json::json!([]));

  let selectors = [
    "--preset",
    "core-api-0.28-v1",
    "--ns",
    "fix-command.main",
    "--def",
    "api-alias-summary",
    "--format",
    "json",
  ];
  let preview = run_fix(&snapshot, &selectors);
  assert_success(&preview, "composed API preview");
  assert_eq!(fs::read(&snapshot).unwrap(), original, "preview must preserve source");
  let report = parse_stdout(&preview);
  assert_eq!(report["data"]["filters"]["preset_id"], "core-api-0.28-v1");
  assert_eq!(
    report["data"]["filters"]["source_coverage"]["scanned_regions"],
    serde_json::json!(["code"])
  );
  assert_eq!(
    report["data"]["filters"]["source_coverage"]["manual_review_regions"],
    serde_json::json!(["tests", "examples"])
  );
  assert_eq!(report["data"]["filters"]["expanded_rule_ids"].as_array().unwrap().len(), 1);
  let suggestions = report["data"]["suggestions"].as_array().expect("suggestions");
  assert_eq!(suggestions.len(), 2, "nested aliases must all compose: {report}");
  assert!(
    suggestions
      .iter()
      .all(|suggestion| suggestion["applicability"] == "machine-applicable"),
    "{report}"
  );
  let mut apply = selectors.to_vec();
  apply.extend([
    "--apply",
    "--allow-no-vcs",
    "--expect-revision",
    report["revision"].as_str().unwrap(),
  ]);
  assert_success(&run_fix(&snapshot, &apply), "guarded API apply");
  assert_success(
    &run_calcit(&snapshot, &["test", target, "--require-match"]),
    "migrated Calcit semantics",
  );
  let repeated = run_fix(&snapshot, &selectors);
  assert_success(&repeated, "repeated API preview");
  assert_eq!(parse_stdout(&repeated)["data"]["suggestions"], serde_json::json!([]));
}

#[test]
fn preset_and_rule_selection_conflict() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/fix-command.cirru", &snapshot).expect("fixture should copy");
  let output = run_fix(
    &snapshot,
    &["--preset", "surface-latest-v1", "--rule", "redundant-do-v1", "--format", "json"],
  );
  assert!(!output.status.success());
  assert!(String::from_utf8_lossy(&output.stderr).contains("conflicts with `--preset`"));
}

#[test]
fn rename_module_definitions_to_public_file_names_preserves_attached_tests() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/fix-command.cirru", &snapshot).expect("fixture should copy");
  for (old, new) in [("legacy-file-reader", "read-file"), ("legacy-dir-reader", "read-dir")] {
    let target = format!("fix-command.main/{old}");
    let code = format!("quote $ defn {old} (path) $ &str:concat path |!");
    let test = format!("quote $ if (&= |example! $ {old} |example) &unit $ raise |module-reader-contract-failed");
    for args in [
      vec!["edit", "def", &target, "--input-format", "cirru", "--code", &code],
      vec![
        "edit",
        "schema",
        &target,
        "--input-format",
        "cirru",
        "--code",
        "quote $ Fn String (-> String)",
      ],
      vec![
        "edit",
        "add-test",
        &target,
        "preserves-module-reader",
        "--input-format",
        "cirru",
        "--code",
        &test,
      ],
    ] {
      assert_success(&run_calcit(&snapshot, &args), "install module definition through Calcit CLI");
    }
    let selectors = [
      "--rule",
      "rename-definition-v1",
      "--ns",
      "fix-command.main",
      "--def",
      old,
      "--to",
      new,
      "--format",
      "json",
    ];
    let preview = run_fix(&snapshot, &selectors);
    assert_success(&preview, "public file name rename preview");
    let report = parse_stdout(&preview);
    let mut apply = selectors.to_vec();
    apply.extend([
      "--apply",
      "--allow-no-vcs",
      "--expect-revision",
      report["revision"].as_str().unwrap(),
    ]);
    assert_success(&run_fix(&snapshot, &apply), "public file name rename apply");
    let renamed = format!("fix-command.main/{new}");
    assert_success(
      &run_calcit(&snapshot, &["test", &renamed, "--require-match"]),
      "renamed module definition attached semantics",
    );
    let repeated = run_fix(&snapshot, &selectors);
    assert_success(&repeated, "rename repeat");
    assert_eq!(parse_stdout(&repeated)["data"]["suggestions"], serde_json::json!([]));
  }
}

#[test]
fn named_constructor_preset_preserves_quoted_data() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/fix-command.cirru", &snapshot).expect("fixture should copy");
  let preview = run_fix(
    &snapshot,
    &[
      "--ns",
      "fix-command.main",
      "--def",
      "quoted-legacy-constructor",
      "--preset",
      "surface-latest-v1",
      "--format",
      "json",
    ],
  );
  assert!(preview.status.success(), "stderr:\n{}", String::from_utf8_lossy(&preview.stderr));
  let report = parse_stdout(&preview);
  assert_eq!(report["data"]["changed"], false);
  assert_eq!(report["data"]["suggestions"].as_array().map(Vec::len), Some(0));

  let target = "fix-command.main/quoted-legacy-constructor";
  let calcit_test = run_calcit(&snapshot, &["test", target, "--require-match"]);
  assert!(
    calcit_test.status.success(),
    "Calcit definition test failed:\nstdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&calcit_test.stdout),
    String::from_utf8_lossy(&calcit_test.stderr)
  );
}

const FFI_BOUNDARY_FIXTURE: &str = r#"
{}
  :package |ffi-boundary
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'ffi-boundary.main/main!) (:mode :native) (:reload-fn 'ffi-boundary.main/reload!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'ffi-boundary.main
    %{} 'FileEntry
      :defs $ {}
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'raw-read! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn raw-read! (element) (.-length element)
          :examples $ []
          :schema $ quote $ Fn JsObject (-> Dynamic) (:features :js-ffi)
        'reload! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns ffi-boundary.main
"#;

#[test]
fn strict_workflow_surfaces_ffi_boundary_defexternal_skeletons() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::write(&snapshot, FFI_BOUNDARY_FIXTURE).expect("ffi boundary fixture should write");

  let preview = run_fix(&snapshot, &["--workflow", "strict", "--format", "json"]);
  assert!(!preview.status.success(), "untyped field access must remain a compiler error");
  let report = parse_stdout(&preview);
  assert!(
    report["diagnostics"]
      .as_array()
      .unwrap()
      .iter()
      .any(|item| item["code"] == "E_UNTYPED_JS_OBJECT_ACCESS")
  );
  let boundaries = report["data"]["workflow"]["review_required"]["ffi_boundaries"]
    .as_array()
    .expect("ffi boundaries should be an array");
  let candidate = boundaries
    .iter()
    .find(|boundary| boundary["definition"] == "ffi-boundary.main/raw-read!")
    .and_then(|boundary| boundary["trait_candidates"].as_array())
    .and_then(|candidates| candidates.iter().find(|candidate| candidate["suggested_name"] == "RawReadHost"))
    .expect("a trait candidate should be reported for the bare field read");
  assert_eq!(candidate["contract_status"], "review-required");
  assert_eq!(candidate["defexternal_skeleton"], "defexternal RawReadHost\n  :length 'Dynamic");
}

#[test]
fn core_api_preset_labels_attached_regions_by_contributing_rule() {
  // Rust checks the CLI planner's suggestion labels; the rewritten Calcit semantics are covered
  // by the per-rule fixtures and core `:tests`.
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/deep-recursion.cirru", &snapshot).unwrap();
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
        "quote $ defn main! ()\n  , &unit",
      ],
    ),
    "define attached-label fixture",
  );
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "add-test",
        "app.main/main!",
        "conversion-only",
        "--input-format",
        "cirru",
        "--code",
        "quote $ assert= :a $ &turn-tag |a",
      ],
    ),
    "attach labelled test",
  );

  let preview = run_calcit(
    &snapshot,
    &["fix", "--preset", "core-api-0.29-v1", "--include-attached", "--format", "json"],
  );
  assert_success(&preview, "0.29 preset attached preview");
  let report = parse_stdout(&preview);
  let suggestions = report["data"]["suggestions"].as_array().expect("suggestions");
  {
    let (path, rule_id, diagnostic_code) = (
      "tests.conversion-only",
      "core-identity-conversion-v1",
      "FIX_CORE_IDENTITY_CONVERSION",
    );
    let suggestion = suggestions
      .iter()
      .find(|suggestion| suggestion["definition"] == "app.main/main!" && suggestion["path"] == path)
      .unwrap_or_else(|| panic!("missing {path}: {report}"));
    assert_eq!(suggestion["rule_id"], rule_id, "{path}: {report}");
    assert_eq!(suggestion["diagnostic_code"], diagnostic_code, "{path}: {report}");
    assert_eq!(suggestion["applicability"], "machine-applicable", "{path}: {report}");
    assert!(
      suggestion["origin_chain"]
        .as_array()
        .unwrap()
        .iter()
        .any(|origin| origin["rule_id"] == rule_id),
      "{path}: {report}"
    );
  }
}

#[test]
fn rename_local_rewrites_one_binding_and_its_uses_only() {
  // Rust covers the guarded transaction; the renamed program keeps its behavior under the strict check.
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/deep-recursion.cirru", &snapshot).unwrap();
  for (target, code) in [
    (
      "app.main/locals",
      "quote $ defn locals (a b)\n  let\n      x $ &+ a 1\n      y $ &* x 2\n    println x y\n    let\n        x 10\n      println x\n    &+ x b",
    ),
    (
      "app.main/quoted-local",
      "quote $ defn quoted-local (v)\n  println $ quote v\n  &+ v 1",
    ),
    (
      "app.main/macro-local",
      "quote $ defn macro-local (v)\n  when (&> v 0) (println v)\n  &+ v 1",
    ),
    ("app.main/binder-local", "quote $ defn binder-local (v)\n  ->% v (&+ % 1)"),
  ] {
    assert_success(
      &run_calcit(&snapshot, &["edit", "def", target, "--input-format", "cirru", "--code", code]),
      "create local rename fixture",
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
          if !target.ends_with("app.main/locals") {
            "quote $ Fn Number (-> Number)"
          } else {
            "quote $ Fn Number Number (-> Number)"
          },
        ],
      ),
      "type local rename fixture",
    );
  }
  let rename = |definition: &str, at: &str, to: &str, extra: &[&str]| {
    let mut args = vec![
      "--rule",
      "rename-local-v1",
      "--ns",
      "app.main",
      "--def",
      definition,
      "--at",
      at,
      "--to",
      to,
      "--format",
      "json",
    ];
    args.extend_from_slice(extra);
    run_fix(&snapshot, &args)
  };
  let paths = |output: &Output| -> Vec<String> {
    parse_stdout(output)["data"]["suggestions"]
      .as_array()
      .unwrap()
      .iter()
      .map(|suggestion| suggestion["path"].as_str().unwrap().to_owned())
      .collect()
  };
  let original = fs::read(&snapshot).unwrap();

  // A let binding renames its later bindings and body, but not the inner shadowing `x`.
  let preview = rename("locals", "3.1.0.0", "total", &[]);
  assert_success(&preview, "preview let binding rename");
  assert_eq!(paths(&preview), ["code@3.1.0.0", "code@3.1.1.1.1", "code@3.2.1", "code@3.4.1"]);
  assert_eq!(fs::read(&snapshot).unwrap(), original, "preview must not write");

  // A fn parameter renames uses inside nested lets.
  let parameter = rename("locals", "2.0", "base", &[]);
  assert_success(&parameter, "preview parameter rename");
  assert_eq!(paths(&parameter), ["code@2.0", "code@3.1.0.1.1"]);

  // The inner shadowing binding only covers its own body.
  let inner = rename("locals", "3.3.1.0.0", "ten", &[]);
  assert_success(&inner, "preview inner binding rename");
  assert_eq!(paths(&inner), ["code@3.3.1.0.0", "code@3.3.2.1"]);

  // Non-binding core macros such as `when` keep their arguments in the enclosing scope.
  let through_macro = rename("macro-local", "2.0", "value", &[]);
  assert_success(&through_macro, "preview rename through when");
  assert_eq!(paths(&through_macro), ["code@2.0", "code@3.1.1", "code@3.2.1", "code@4.1"]);

  // Conflicts, quoted occurrences and arguments of binding macros are rejected with locations.
  for (definition, at, to, expected) in [
    ("locals", "3.1.0.0", "y", "code@3.1.1.0"),
    ("locals", "3.1.0.0", "b", "code@3.4.2"),
    ("quoted-local", "2.0", "w", "code@3.1.1"),
    ("binder-local", "2.0", "w", "code@3.1"),
    ("locals", "3.2.1", "z", "not a `defn`/`fn` parameter"),
  ] {
    let output = rename(definition, at, to, &[]);
    assert!(!output.status.success(), "{definition} {at} -> {to} must be rejected");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains(expected), "{definition} {at} -> {to}: {stderr}");
    assert_eq!(fs::read(&snapshot).unwrap(), original, "rejected rename must not write");
  }

  let revision = parse_stdout(&preview)["revision"].as_str().unwrap().to_owned();
  let applied = rename(
    "locals",
    "3.1.0.0",
    "total",
    &["--apply", "--expect-revision", &revision, "--allow-no-vcs"],
  );
  assert_success(&applied, "apply let binding rename");
  let code = parse_stdout(&run_calcit(&snapshot, &["query", "def", "app.main/locals", "--format", "json"]))["data"]["code"].clone();
  assert_eq!(code[3][1][0][0], "total");
  assert_eq!(code[3][3][1][0][0], "x", "inner shadowing binding stays");
  assert_eq!(code[3][3][2][1], "x");
  assert_success(&run_calcit(&snapshot, &["--check-only"]), "strict check after local rename");

  let repeated = rename("locals", "3.1.0.0", "total", &[]);
  assert_success(&repeated, "second preview");
  assert_eq!(parse_stdout(&repeated)["data"]["changed"], false);

  // #2049: an old binding name now read as a builtin cannot preprocess before the
  // rename, so the planner proves the renamed definition instead.
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "def",
        "app.main/builtin-local",
        "--input-format",
        "cirru",
        "--code",
        "quote $ defn builtin-local (v)\n  let\n      ref $ &+ v 1\n    &* ref ref",
      ],
    ),
    "create builtin-named local fixture",
  );
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "schema",
        "app.main/builtin-local",
        "--input-format",
        "cirru",
        "--code",
        "quote $ Fn Number (-> Number)",
      ],
    ),
    "type builtin-named local fixture",
  );
  let builtin = rename("builtin-local", "3.1.0.0", "next", &[]);
  assert_success(&builtin, "preview rename of a builtin-named local");
  assert_eq!(paths(&builtin), ["code@3.1.0.0", "code@3.2.1", "code@3.2.2"]);
  let revision = parse_stdout(&builtin)["revision"].as_str().unwrap().to_owned();
  assert_success(
    &rename(
      "builtin-local",
      "3.1.0.0",
      "next",
      &["--apply", "--expect-revision", &revision, "--allow-no-vcs"],
    ),
    "apply rename of a builtin-named local",
  );
  assert_success(
    &run_calcit(&snapshot, &["--check-only"]),
    "strict check after builtin-named local rename",
  );
  let captured = rename("locals", "3.1.0.0", "b", &[]);
  assert!(!captured.status.success(), "capture checks still apply after staging");
}

#[test]
fn effect_features_rule_adds_missing_features_through_callers() {
  // `--check-only` only reports the first layer (step-a, read-store); the
  // fix solves propagation to a fixpoint so one apply leaves no notes (#2710).
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/effect-features-fix.cirru", &snapshot).unwrap();
  let before = fs::read(&snapshot).unwrap();

  let base = ["fix", "--rule", "effect-features-v1", "--format", "json"];
  let preview = run_calcit(&snapshot, &base);
  assert_success(&preview, "preview effect feature fixes");
  let report = parse_stdout(&preview);
  let mut planned: Vec<(String, String)> = report["data"]["suggestions"]
    .as_array()
    .unwrap()
    .iter()
    .map(|suggestion| {
      assert_eq!(suggestion["applicability"], "machine-applicable");
      assert_eq!(suggestion["path"], "schema");
      let features = suggestion["replacement"]["value"].to_string();
      (suggestion["definition"].as_str().unwrap().to_owned(), features)
    })
    .collect();
  planned.sort();
  let names: Vec<&str> = planned.iter().map(|(definition, _)| definition.as_str()).collect();
  assert_eq!(
    names,
    [
      "effect-features-fix.main/both",
      "effect-features-fix.main/main!",
      "effect-features-fix.main/read-store",
      "effect-features-fix.main/step-a",
      "effect-features-fix.main/step-b",
    ],
    "{report}"
  );
  assert_eq!(report["data"]["validation"]["status"], "passed");
  assert_eq!(fs::read(&snapshot).unwrap(), before, "preview is read-only");

  let mut apply = base.to_vec();
  apply.extend([
    "--apply",
    "--allow-no-vcs",
    "--expect-revision",
    report["revision"].as_str().unwrap(),
  ]);
  assert_success(&run_calcit(&snapshot, &apply), "apply effect feature fixes");
  let after = fs::read_to_string(&snapshot).unwrap();
  assert_eq!(after.matches("(:features :io :state)").count(), 2, "both and main!:\n{after}");
  assert_eq!(after.matches("(:features :io)").count(), 3, "log-line, step-a, step-b:\n{after}");
  assert!(after.contains("Fn (-> Number) (:features :state)"), "{after}");
  assert!(after.contains("Fn Number (-> Number)\n"), "pure stays unchanged:\n{after}");

  let recheck = run_calcit(&snapshot, &["--check-only"]);
  assert_success(&recheck, "fixed project checks");
  assert!(!String::from_utf8_lossy(&recheck.stderr).contains("FEATURE_REQUIRED"));
}

#[test]
fn effect_features_rule_reports_the_code_the_entry_policy_produces() {
  // With `:state :allow` and `:io :warn`, a definition missing both is
  // reported by the checker as W_IO_FEATURE_REQUIRED, so the suggestion
  // carries that code; the 0.43 default reports E_ codes (#2726).
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/effect-features-fix.cirru", &snapshot).unwrap();
  let codes = |snapshot: &std::path::Path| -> Vec<(String, String)> {
    let preview = run_calcit(snapshot, &["fix", "--rule", "effect-features-v1", "--format", "json"]);
    assert_success(&preview, "preview effect feature fixes");
    let report = parse_stdout(&preview);
    let mut codes: Vec<(String, String)> = report["data"]["suggestions"]
      .as_array()
      .unwrap()
      .iter()
      .map(|suggestion| {
        (
          suggestion["definition"].as_str().unwrap().to_owned(),
          suggestion["diagnostic_code"].as_str().unwrap().to_owned(),
        )
      })
      .collect();
    codes.sort();
    codes
  };
  let both = |codes: &[(String, String)]| {
    codes
      .iter()
      .find(|(definition, _)| definition == "effect-features-fix.main/both")
      .map(|(_, code)| code.clone())
      .unwrap()
  };
  assert_eq!(both(&codes(&snapshot)), "E_STATE_FEATURE_REQUIRED");

  for (key, value) in [("feature-policy.state", "allow"), ("feature-policy.io", "warn")] {
    assert_success(&run_calcit(&snapshot, &["config", "set", key, value]), "set feature policy");
  }
  assert_eq!(both(&codes(&snapshot)), "W_IO_FEATURE_REQUIRED");
}

#[test]
fn redundant_hint_fn_rule_reports_and_removes_only_hints_the_context_repeats() {
  // Hints on lambdas passed straight to a typed callback slot, returned as a
  // declared `Fn` result, or bound once by `let` (#2637) repeat the signature
  // inference already gives, as does a lambda passed as a typed enum payload
  // (#2644) or `each` with its polymorphic `Iterable` callback result.
  // The narrower `Fn Dynamic` hint stays.
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/redundant-hint-fn.cirru", &snapshot).unwrap();
  let before = fs::read(&snapshot).unwrap();

  let check = run_calcit(&snapshot, &["--check-only"]);
  assert_success(&check, "redundant hints are advisory");
  let check_text = String::from_utf8_lossy(&check.stderr);
  assert!(
    check_text.contains("[W_REDUNDANT_HINT_FN] 7 `hint-fn`"),
    "summary counts the seven repeated hints:\n{check_text}"
  );

  let base = ["fix", "--rule", "redundant-hint-fn-v1", "--format", "json"];
  let preview = run_calcit(&snapshot, &base);
  assert_success(&preview, "preview redundant hint removal");
  let report = parse_stdout(&preview);
  let mut sites: Vec<&str> = report["data"]["suggestions"]
    .as_array()
    .unwrap()
    .iter()
    .map(|suggestion| {
      assert_eq!(suggestion["applicability"], "machine-applicable");
      suggestion["definition"].as_str().unwrap()
    })
    .collect();
  sites.sort_unstable();
  assert_eq!(
    sites,
    [
      "demo.main/h1-user-fn",
      "demo.main/h2-filter",
      "demo.main/h3-map",
      "demo.main/h5-tail",
      "demo.main/h6-bound-once",
      "demo.main/h7-each",
      "demo.main/h8-enum-payload"
    ],
    "{report}"
  );
  assert_eq!(report["data"]["validation"]["status"], "passed");
  assert_eq!(fs::read(&snapshot).unwrap(), before, "preview is read-only");

  let mut apply = base.to_vec();
  apply.extend([
    "--apply",
    "--allow-no-vcs",
    "--expect-revision",
    report["revision"].as_str().unwrap(),
  ]);
  assert_success(&run_calcit(&snapshot, &apply), "apply redundant hint removal");
  let after = fs::read_to_string(&snapshot).unwrap();
  assert_eq!(after.matches("hint-fn").count(), 1, "only the narrower hint remains:\n{after}");
  assert!(after.contains("hint-fn $ Fn Dynamic $ -> Number"), "{after}");

  let recheck = run_calcit(&snapshot, &["--check-only"]);
  assert_success(&recheck, "inferred callbacks still check");
  assert!(!String::from_utf8_lossy(&recheck.stderr).contains("W_REDUNDANT_HINT_FN"));
}

#[test]
fn legacy_comment_nil_rule_rewrites_only_proven_empty_sites_to_unit() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::write(
    &snapshot,
    r#"
{} (:package |demo)
  :entries $ {}
    :default $ {} (:init-fn 'demo.clean/main!) (:mode :native) (:reload-fn 'demo.clean/main!) (:modules $ []) (:type-slots $ {})
  :files $ {}
    |demo.clean $ %{} :FileEntry
      :ns $ %{} :CodeEntry (:doc |) (:schema nil) (:code $ quote (ns demo.clean))
      :defs $ {}
        |effect! $ %{} :CodeEntry (:doc |) (:schema $ quote (Fn (-> Unit)))
          :code $ quote
            defn effect! ()
              ;nil
        |main! $ %{} :CodeEntry (:doc |) (:schema $ quote (Fn (-> Unit)))
          :code $ quote
            defn main! ()
              ;nil
              when true
                ;nil
              if-let (x None)
                ;nil
              effect!
    |demo.review $ %{} :FileEntry
      :ns $ %{} :CodeEntry (:doc |) (:schema nil) (:code $ quote (ns demo.review))
      :defs $ {}
        |capture $ %{} :CodeEntry (:doc |) (:schema $ quote (Macro Syntax (-> (Expr Dynamic))))
          :code $ quote
            defmacro capture (form)
              quasiquote $ quote ~form
        |keep-review $ %{} :CodeEntry (:doc |) (:schema $ quote (Fn (-> Dynamic)))
          :code $ quote
            defn keep-review ()
              ;nil |keep-comment
              quote (;nil)
              cirru-quote (do (;nil) 1)
              if true
                ;nil
              ;nil
        |review-two-arg-if $ %{} :CodeEntry (:doc |) (:schema $ quote (Fn (-> Dynamic)))
          :code $ quote
            defn review-two-arg-if ()
              if true
                ;nil
        |trailing-comment $ %{} :CodeEntry (:doc |) (:schema $ quote (Fn (-> Dynamic)))
          :code $ quote
            defn trailing-comment ()
              ;nil
              ; trailing-comment
        |macro-arg $ %{} :CodeEntry (:doc |) (:schema $ quote (Fn (-> Dynamic)))
          :code $ quote
            defn macro-arg ()
              capture (do (;nil) 1)
    |demo.mixed $ %{} :FileEntry
      :ns $ %{} :CodeEntry (:doc |) (:schema nil) (:code $ quote (ns demo.mixed))
      :defs $ {}
        |partial! $ %{} :CodeEntry (:doc |) (:schema $ quote (Fn (-> Number)))
          :code $ quote
            defn partial! ()
              ;nil
              ;nil |keep-comment
              , 1
"#,
  )
  .expect("write legacy-comment-nil snapshot");
  let before = fs::read(&snapshot).unwrap();

  // In demo.review: `keep-review` has discarded `if true (;nil)` (1 machine-applicable) while
  // `;nil |keep-comment`, tail `;nil`, `review-two-arg-if`, `trailing-comment` before `; trailing-comment`,
  // and `macro-arg` stay requires-review; `quote` and `cirru-quote` are skipped.
  let review_preview = run_calcit(
    &snapshot,
    &["fix", "--rule", "legacy-comment-nil-v1", "--ns", "demo.review", "--format", "json"],
  );
  assert_success(&review_preview, "preview review-only comment nil");
  let review_report = parse_stdout(&review_preview);
  let review_suggestions = review_report["data"]["suggestions"].as_array().unwrap();
  assert_eq!(review_suggestions.len(), 6, "{review_report}");
  let keep_if = review_suggestions
    .iter()
    .find(|item| item["definition"] == "demo.review/keep-review" && item["path"] == "code@6.2")
    .expect("2-arg if in discarded statement position");
  assert_eq!(keep_if["applicability"], "machine-applicable");
  assert_eq!(
    review_suggestions
      .iter()
      .filter(|item| item["applicability"] == "requires-review" && item["replacement"].is_null())
      .count(),
    5,
    "keep-comment, tail `;nil`, 2-arg `if` in Value tail, trailing-comment tail, and macro arg stay requires-review: {review_report}"
  );

  // Mixed namespace rewrites only the proven empty discarded `;nil`, leaving `;nil |keep-comment`.
  let mixed_preview = run_calcit(
    &snapshot,
    &["fix", "--rule", "legacy-comment-nil-v1", "--ns", "demo.mixed", "--format", "json"],
  );
  assert_success(&mixed_preview, "preview mixed comment nil");
  let mixed_report = parse_stdout(&mixed_preview);
  let mixed_suggestions = mixed_report["data"]["suggestions"].as_array().unwrap();
  assert_eq!(mixed_suggestions.len(), 2, "{mixed_report}");
  assert_eq!(
    mixed_suggestions
      .iter()
      .filter(|item| item["applicability"] == "machine-applicable")
      .count(),
    1
  );
  assert_eq!(
    mixed_suggestions
      .iter()
      .filter(|item| item["applicability"] == "requires-review")
      .count(),
    1
  );
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "fix",
        "--rule",
        "legacy-comment-nil-v1",
        "--ns",
        "demo.mixed",
        "--apply",
        "--allow-no-vcs",
        "--expect-revision",
        mixed_report["revision"].as_str().unwrap(),
      ],
    ),
    "apply mixed namespace partial fix",
  );
  let after_mixed = fs::read_to_string(&snapshot).unwrap();
  assert!(after_mixed.contains(";nil |keep-comment"), "{after_mixed}");

  // Clean namespace dry-run EDN/JSON parity before apply.
  let clean_base = ["fix", "--rule", "legacy-comment-nil-v1", "--ns", "demo.clean"];
  let clean_json = run_calcit(&snapshot, &[&clean_base[..], &["--format", "json"]].concat());
  assert_success(&clean_json, "preview clean JSON");
  let clean_report = parse_stdout(&clean_json);
  let clean_edn = run_calcit(&snapshot, &[&clean_base[..], &["--format", "edn"]].concat());
  assert_success(&clean_edn, "preview clean EDN");
  let edn_text = String::from_utf8_lossy(&clean_edn.stdout);
  cirru_edn::parse(&edn_text).expect("valid EDN report");
  assert!(edn_text.contains("|legacy-comment-nil-v1"), "{edn_text}");
  assert!(edn_text.contains("|&unit"), "{edn_text}");

  let clean_suggestions = clean_report["data"]["suggestions"].as_array().unwrap();
  assert_eq!(clean_suggestions.len(), 4, "{clean_report}");
  assert!(
    clean_suggestions
      .iter()
      .all(|item| item["applicability"] == "machine-applicable" && item["replacement"]["value"] == "&unit")
  );
  assert_ne!(before, fs::read(&snapshot).unwrap());

  // Apply clean fixes with revision guard, verify idempotent and strict `--check-only` passes.
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "fix",
        "--rule",
        "legacy-comment-nil-v1",
        "--ns",
        "demo.clean",
        "--apply",
        "--allow-no-vcs",
        "--expect-revision",
        clean_report["revision"].as_str().unwrap(),
      ],
    ),
    "apply clean comment nil fixes",
  );
  let repeat_clean = run_calcit(&snapshot, &[&clean_base[..], &["--format", "json"]].concat());
  assert_success(&repeat_clean, "repeat clean fix check");
  assert!(parse_stdout(&repeat_clean)["data"]["suggestions"].as_array().unwrap().is_empty());

  assert_success(&run_calcit(&snapshot, &["--check-only"]), "demo.clean passes strict check-only");
}
