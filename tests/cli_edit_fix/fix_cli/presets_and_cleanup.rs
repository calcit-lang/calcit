use super::*;

#[test]
fn surface_latest_preset_migrates_named_enum_and_struct_constructors() {
  let (_directory, snapshot) = copy_fixture("tests/fixtures/fix-command.cirru");

  let enum_args = [
    "--ns",
    "fix-command.main",
    "--def",
    "legacy-enum",
    "--preset",
    "surface-latest-v1",
    "--format",
    "json",
  ];
  let report = run_fix_json(&snapshot, &enum_args, "enum preview");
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
  apply_fix_json(&snapshot, &enum_args, report["revision"].as_str().unwrap(), "enum apply");

  let struct_args = [
    "--ns",
    "fix-command.main",
    "--def",
    "legacy-struct",
    "--preset",
    "surface-latest-v1",
    "--format",
    "json",
  ];
  let struct_report = run_fix_json(&snapshot, &struct_args, "struct preview");
  assert_eq!(struct_report["data"]["suggestions"][0]["rule_id"], "named-struct-constructor-v1");
  apply_fix_json(&snapshot, &struct_args, struct_report["revision"].as_str().unwrap(), "struct apply");

  for definition in ["legacy-nested", "legacy-enum-overlap", "legacy-struct-overlap"] {
    let args = [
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
    ];
    assert_success(&run_fix(&snapshot, &args), definition);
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
    assert_success(&run_calcit(&snapshot, &["test", &target, "--require-match"]), definition);
    let repeated = run_fix_json(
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
      definition,
    );
    assert_eq!(repeated["data"]["changed"], false);
  }
}

#[test]
fn surface_latest_v2_unwraps_single_expression_do_without_changing_v1() {
  let (_directory, snapshot) = copy_fixture("tests/fixtures/fix-command.cirru");

  let v1_report = run_fix_json(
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
    "v1 preview",
  );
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

  let v2_args = [
    "--ns",
    "fix-command.main",
    "--def",
    "single-do-positions",
    "--preset",
    "surface-latest-v2",
    "--format",
    "json",
  ];
  let report = run_fix_json(&snapshot, &v2_args, "v2 preview");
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
  let suggestions = report["data"]["suggestions"].as_array().expect("suggestions should be an array");
  assert_eq!(suggestions.len(), 4);
  assert!(suggestions.iter().all(|s| s["rule_id"] == "single-expression-do-v1"));

  apply_fix_json(&snapshot, &v2_args, report["revision"].as_str().unwrap(), "v2 apply");
  let updated = fs::read_to_string(&snapshot).expect("updated fixture should read");
  assert!(updated.contains("'single-do-positions") && updated.contains("chosen value") && updated.contains("if true (+ chosen 1) 0"));
  assert_success(
    &run_calcit(&snapshot, &["test", "fix-command.main/single-do-positions", "--require-match"]),
    "v2 test",
  );
  assert_eq!(
    run_fix_json(&snapshot, &v2_args, "v2 repeat")["data"]["suggestions"]
      .as_array()
      .map(Vec::len),
    Some(0)
  );

  assert_success(
    &run_fix(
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
    ),
    "v2 overlap apply",
  );
  assert_success(
    &run_calcit(&snapshot, &["test", "fix-command.main/legacy-enum-overlap", "--require-match"]),
    "v2 overlap test",
  );

  for definition in ["quoted-single-do", "single-do-macro"] {
    let preview = run_fix_json(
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
      definition,
    );
    assert_eq!(preview["data"]["suggestions"].as_array().map(Vec::len), Some(0));
    let target = format!("fix-command.main/{definition}");
    assert_success(&run_calcit(&snapshot, &["test", &target, "--require-match"]), definition);
  }
}

#[test]
fn core_api_028_preset_composes_nested_leaf_renames_and_is_idempotent() {
  let (_directory, snapshot) = copy_fixture("tests/fixtures/fix-command.cirru");
  let target = "fix-command.main/api-alias-summary";
  apply_edit_transaction(
    &snapshot,
    &[
      &[
        "edit",
        "def",
        "fix-command.main/api-summary-label",
        "--input-format",
        "cirru",
        "--code",
        "quote $ defn api-summary-label (text)\n  , text",
      ],
      &[
        "edit",
        "schema",
        "fix-command.main/api-summary-label",
        "--input-format",
        "cirru",
        "--code",
        "quote $ Fn String (-> String)",
      ],
      &[
        "edit",
        "def",
        target,
        "--input-format",
        "cirru",
        "--code",
        "quote $ defn api-alias-summary (xs)\n  api-summary-label $ to-string $ &turn-tag $ to-string $ turn-symbol $ &str:concat |n $ to-string $ &list:count $ &list:append xs 3",
      ],
      &[
        "edit",
        "schema",
        target,
        "--input-format",
        "cirru",
        "--code",
        "quote $ Fn (List Number) (-> String)",
      ],
      &[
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
    ],
    "install nested API fixture",
  );
  assert_success(
    &run_calcit(&snapshot, &["test", target, "--require-match"]),
    "original Calcit semantics",
  );
  let original = fs::read(&snapshot).expect("original snapshot");
  assert_eq!(
    run_fix_json(
      &snapshot,
      &[
        "--preset",
        "surface-latest-v2",
        "--ns",
        "fix-command.main",
        "--def",
        "api-alias-summary",
        "--format",
        "json"
      ],
      "frozen surface preset",
    )["data"]["suggestions"],
    serde_json::json!([])
  );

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
  let report = run_fix_json(&snapshot, &selectors, "composed API preview");
  assert_eq!(fs::read(&snapshot).unwrap(), original, "preview must preserve source");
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
  assert!(suggestions.iter().all(|s| s["applicability"] == "machine-applicable"), "{report}");

  apply_fix_json(&snapshot, &selectors, report["revision"].as_str().unwrap(), "guarded API apply");
  assert_success(
    &run_calcit(&snapshot, &["test", target, "--require-match"]),
    "migrated Calcit semantics",
  );
  assert_eq!(
    run_fix_json(&snapshot, &selectors, "repeated API preview")["data"]["suggestions"],
    serde_json::json!([])
  );
}

#[test]
fn preset_and_rule_selection_conflict() {
  let (_directory, snapshot) = copy_fixture("tests/fixtures/fix-command.cirru");
  let output = run_fix(
    &snapshot,
    &["--preset", "surface-latest-v1", "--rule", "redundant-do-v1", "--format", "json"],
  );
  assert!(!output.status.success());
  assert!(String::from_utf8_lossy(&output.stderr).contains("conflicts with `--preset`"));
}

#[test]
fn rename_module_definitions_to_public_file_names_preserves_attached_tests() {
  let (_directory, snapshot) = copy_fixture("tests/fixtures/fix-command.cirru");
  let target = "fix-command.main/legacy-file-reader";
  apply_edit_transaction(
    &snapshot,
    &[
      &[
        "edit",
        "def",
        target,
        "--input-format",
        "cirru",
        "--code",
        "quote $ defn legacy-file-reader (path) $ &str:concat path |!",
      ],
      &[
        "edit",
        "schema",
        target,
        "--input-format",
        "cirru",
        "--code",
        "quote $ Fn String (-> String)",
      ],
      &[
        "edit",
        "add-test",
        target,
        "preserves-module-reader",
        "--input-format",
        "cirru",
        "--code",
        "quote $ if (&= |example! $ legacy-file-reader |example) &unit $ raise |module-reader-contract-failed",
      ],
    ],
    "install module definition fixture",
  );
  let selectors = [
    "--rule",
    "rename-definition-v1",
    "--ns",
    "fix-command.main",
    "--def",
    "legacy-file-reader",
    "--to",
    "read-file",
    "--format",
    "json",
  ];
  let report = run_fix_json(&snapshot, &selectors, "public file name rename preview");
  apply_fix_json(
    &snapshot,
    &selectors,
    report["revision"].as_str().unwrap(),
    "public file name rename apply",
  );
  assert_success(
    &run_calcit(&snapshot, &["test", "fix-command.main/read-file", "--require-match"]),
    "renamed module definition attached semantics",
  );
  assert_eq!(
    run_fix_json(&snapshot, &selectors, "rename repeat")["data"]["suggestions"],
    serde_json::json!([])
  );
}

#[test]
fn named_constructor_preset_preserves_quoted_data() {
  let (_directory, snapshot) = copy_fixture("tests/fixtures/fix-command.cirru");
  let report = run_fix_json(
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
    "quoted legacy constructor preview",
  );
  assert_eq!(report["data"]["changed"], false);
  assert_eq!(report["data"]["suggestions"].as_array().map(Vec::len), Some(0));
  assert_success(
    &run_calcit(
      &snapshot,
      &["test", "fix-command.main/quoted-legacy-constructor", "--require-match"],
    ),
    "quoted test",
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
  let (_directory, snapshot) = write_snapshot(FFI_BOUNDARY_FIXTURE);
  let preview = run_fix(&snapshot, &["--workflow", "strict", "--format", "json"]);
  assert!(!preview.status.success(), "untyped field access must remain a compiler error");
  let report = parse_stdout(&preview);
  assert!(
    report["diagnostics"]
      .as_array()
      .unwrap()
      .iter()
      .any(|item| item["code"] == "E_JS_FFI_CONTRACT")
  );
  let candidate = report["data"]["workflow"]["review_required"]["ffi_boundaries"]
    .as_array()
    .expect("ffi boundaries should be an array")
    .iter()
    .find(|b| b["definition"] == "ffi-boundary.main/raw-read!")
    .and_then(|b| b["trait_candidates"].as_array())
    .and_then(|cs| cs.iter().find(|c| c["suggested_name"] == "RawReadHost"))
    .expect("a trait candidate should be reported for the bare field read");
  assert_eq!(candidate["contract_status"], "review-required");
  assert_eq!(candidate["defexternal_skeleton"], "defexternal RawReadHost\n  :length 'Dynamic");
}

#[test]
fn core_api_preset_labels_attached_regions_by_contributing_rule() {
  let (_directory, snapshot) = copy_fixture("tests/fixtures/deep-recursion.cirru");
  apply_edit_transaction(
    &snapshot,
    &[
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
    ],
    "install attached-label fixture",
  );

  let report = run_fix_json(
    &snapshot,
    &["--preset", "core-api-0.29-v1", "--include-attached", "--format", "json"],
    "0.29 preset attached preview",
  );
  let suggestion = report["data"]["suggestions"]
    .as_array()
    .expect("suggestions")
    .iter()
    .find(|s| s["definition"] == "app.main/main!" && s["path"] == "tests.conversion-only")
    .unwrap_or_else(|| panic!("missing tests.conversion-only: {report}"));
  assert_eq!(suggestion["rule_id"], "core-identity-conversion-v1");
  assert_eq!(suggestion["diagnostic_code"], "FIX_CORE_IDENTITY_CONVERSION");
  assert_eq!(suggestion["applicability"], "machine-applicable");
  assert!(
    suggestion["origin_chain"]
      .as_array()
      .unwrap()
      .iter()
      .any(|origin| origin["rule_id"] == "core-identity-conversion-v1")
  );
}

#[test]
fn rename_local_rewrites_one_binding_and_its_uses_only() {
  let (_directory, snapshot) = copy_fixture("tests/fixtures/deep-recursion.cirru");
  apply_edit_transaction(
    &snapshot,
    &[
      &[
        "edit",
        "def",
        "app.main/locals",
        "--input-format",
        "cirru",
        "--code",
        "quote $ defn locals (a b)\n  let\n      x $ &+ a 1\n      y $ &* x 2\n    println x y\n    let\n        x 10\n      println x\n    &+ x b",
      ],
      &[
        "edit",
        "schema",
        "app.main/locals",
        "--input-format",
        "cirru",
        "--code",
        "quote $ Fn Number Number (-> Number)",
      ],
      &[
        "edit",
        "def",
        "app.main/quoted-local",
        "--input-format",
        "cirru",
        "--code",
        "quote $ defn quoted-local (v)\n  println $ quote v\n  &+ v 1",
      ],
      &[
        "edit",
        "schema",
        "app.main/quoted-local",
        "--input-format",
        "cirru",
        "--code",
        "quote $ Fn Number (-> Number)",
      ],
      &[
        "edit",
        "def",
        "app.main/macro-local",
        "--input-format",
        "cirru",
        "--code",
        "quote $ defn macro-local (v)\n  when (&> v 0) (println v)\n  &+ v 1",
      ],
      &[
        "edit",
        "schema",
        "app.main/macro-local",
        "--input-format",
        "cirru",
        "--code",
        "quote $ Fn Number (-> Number)",
      ],
      &[
        "edit",
        "def",
        "app.main/binder-local",
        "--input-format",
        "cirru",
        "--code",
        "quote $ defn binder-local (v)\n  ->% v (&+ % 1)",
      ],
      &[
        "edit",
        "schema",
        "app.main/binder-local",
        "--input-format",
        "cirru",
        "--code",
        "quote $ Fn Number (-> Number)",
      ],
    ],
    "install local rename fixtures",
  );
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
      .map(|s| s["path"].as_str().unwrap().to_owned())
      .collect()
  };
  let original = fs::read(&snapshot).unwrap();

  let preview = rename("locals", "3.1.0.0", "total", &[]);
  assert_success(&preview, "preview let binding rename");
  assert_eq!(paths(&preview), ["code@3.1.0.0", "code@3.1.1.1.1", "code@3.2.1", "code@3.4.1"]);
  assert_eq!(fs::read(&snapshot).unwrap(), original, "preview must not write");

  let parameter = rename("locals", "2.0", "base", &[]);
  assert_success(&parameter, "preview parameter rename");
  assert_eq!(paths(&parameter), ["code@2.0", "code@3.1.0.1.1"]);

  let inner = rename("locals", "3.3.1.0.0", "ten", &[]);
  assert_success(&inner, "preview inner binding rename");
  assert_eq!(paths(&inner), ["code@3.3.1.0.0", "code@3.3.2.1"]);

  let through_macro = rename("macro-local", "2.0", "value", &[]);
  assert_success(&through_macro, "preview rename through when");
  assert_eq!(paths(&through_macro), ["code@2.0", "code@3.1.1", "code@3.2.1", "code@4.1"]);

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
  assert_success(
    &rename(
      "locals",
      "3.1.0.0",
      "total",
      &["--apply", "--expect-revision", &revision, "--allow-no-vcs"],
    ),
    "apply let rename",
  );
  let code = parse_stdout(&run_calcit(&snapshot, &["query", "def", "app.main/locals", "--format", "json"]))["data"]["code"].clone();
  assert_eq!(code[3][1][0][0], "total");
  assert_eq!(code[3][3][1][0][0], "x", "inner shadowing binding stays");
  assert_eq!(code[3][3][2][1], "x");
  assert_success(&run_calcit(&snapshot, &["--check-only"]), "strict check after local rename");
  assert_eq!(parse_stdout(&rename("locals", "3.1.0.0", "total", &[]))["data"]["changed"], false);

  // #2049: an old binding name now read as a builtin cannot preprocess before the rename.
  apply_edit_transaction(
    &snapshot,
    &[
      &[
        "edit",
        "def",
        "app.main/builtin-local",
        "--input-format",
        "cirru",
        "--code",
        "quote $ defn builtin-local (v)\n  let\n      ref $ &+ v 1\n    &* ref ref",
      ],
      &[
        "edit",
        "schema",
        "app.main/builtin-local",
        "--input-format",
        "cirru",
        "--code",
        "quote $ Fn Number (-> Number)",
      ],
    ],
    "install builtin-named local fixture",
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
  assert!(
    !rename("locals", "3.1.0.0", "b", &[]).status.success(),
    "capture checks still apply after staging"
  );
}

#[test]
fn effect_features_rule_adds_missing_features_through_callers() {
  let (_directory, snapshot) = copy_fixture("tests/fixtures/effect-features-fix.cirru");
  let before = fs::read(&snapshot).unwrap();

  let base = ["--rule", "effect-features-v1", "--format", "json"];
  let report = run_fix_json(&snapshot, &base, "preview effect feature fixes");
  let mut names: Vec<&str> = report["data"]["suggestions"]
    .as_array()
    .unwrap()
    .iter()
    .map(|s| {
      assert_eq!(s["applicability"], "machine-applicable");
      assert_eq!(s["path"], "schema");
      s["definition"].as_str().unwrap()
    })
    .collect();
  names.sort_unstable();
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

  apply_fix_json(&snapshot, &base, report["revision"].as_str().unwrap(), "apply effect feature fixes");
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
  let (_directory, snapshot) = copy_fixture("tests/fixtures/effect-features-fix.cirru");
  let both_code = |snapshot: &Path| -> String {
    let report = run_fix_json(
      snapshot,
      &["--rule", "effect-features-v1", "--format", "json"],
      "effect feature preview",
    );
    report["data"]["suggestions"]
      .as_array()
      .unwrap()
      .iter()
      .find(|s| s["definition"] == "effect-features-fix.main/both")
      .map(|s| s["diagnostic_code"].as_str().unwrap().to_owned())
      .unwrap()
  };
  assert_eq!(both_code(&snapshot), "E_STATE_FEATURE_REQUIRED");
  for (key, value) in [("feature-policy.state", "allow"), ("feature-policy.io", "warn")] {
    assert_success(&run_calcit(&snapshot, &["config", "set", key, value]), "set feature policy");
  }
  assert_eq!(both_code(&snapshot), "W_IO_FEATURE_REQUIRED");
}

#[test]
fn redundant_hint_fn_rule_reports_and_removes_only_hints_the_context_repeats() {
  let (_directory, snapshot) = copy_fixture("tests/fixtures/redundant-hint-fn.cirru");
  let before = fs::read(&snapshot).unwrap();

  let check = run_calcit(&snapshot, &["--check-only"]);
  assert_success(&check, "redundant hints are advisory");
  assert!(String::from_utf8_lossy(&check.stderr).contains("[W_REDUNDANT_HINT_FN] 7 `fn-type`"));

  let base = ["--rule", "redundant-hint-fn-v1", "--format", "json"];
  let report = run_fix_json(&snapshot, &base, "preview redundant hint removal");
  let mut sites: Vec<&str> = report["data"]["suggestions"]
    .as_array()
    .unwrap()
    .iter()
    .map(|s| {
      assert_eq!(s["applicability"], "machine-applicable");
      s["definition"].as_str().unwrap()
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

  apply_fix_json(
    &snapshot,
    &base,
    report["revision"].as_str().unwrap(),
    "apply redundant hint removal",
  );
  let after = fs::read_to_string(&snapshot).unwrap();
  assert_eq!(after.matches("fn-type").count(), 1, "only the narrower hint remains:\n{after}");
  assert!(after.contains("fn-type $ Fn Dynamic $ -> Number"), "{after}");

  let recheck = run_calcit(&snapshot, &["--check-only"]);
  assert_success(&recheck, "inferred callbacks still check");
  assert!(!String::from_utf8_lossy(&recheck.stderr).contains("W_REDUNDANT_HINT_FN"));

  // Also verify redundant-hint-fn-v1 works identically after `edit format` rewrites `hint-fn` to `fn-type`.
  let (_dir2, formatted_snapshot) = copy_fixture("tests/fixtures/redundant-hint-fn.cirru");
  let fmt_out = run_calcit(&formatted_snapshot, &["edit", "format"]);
  assert_success(&fmt_out, "edit format succeeds");
  let fmt_report = run_fix_json(&formatted_snapshot, &base, "preview redundant fn-type removal");
  assert_eq!(fmt_report["data"]["suggestions"].as_array().unwrap().len(), 7);
  apply_fix_json(
    &formatted_snapshot,
    &base,
    fmt_report["revision"].as_str().unwrap(),
    "apply redundant fn-type removal",
  );
  let formatted_after = fs::read_to_string(&formatted_snapshot).unwrap();
  assert_eq!(formatted_after.matches("fn-type").count(), 1, "{formatted_after}");
  assert!(formatted_after.contains("fn-type $ Fn Dynamic $ -> Number"), "{formatted_after}");
}

#[test]
fn redundant_hint_fn_rule_preserves_effectful_async_and_empty_container_hints_and_staged_validation_checks_effects() {
  let (_directory, snapshot) = write_snapshot(
    r#"
{} (:package |demo)
  :entries $ {}
    :default $ {} (:init-fn 'demo.main/main!) (:mode :js) (:reload-fn 'demo.main/main!) (:target :browser) (:modules $ []) (:type-slots $ {})
  :files $ {}
    |demo.main $ %{} :FileEntry
      :ns $ %{} :NsEntry (:doc |) (:code $ quote (ns demo.main))
      :defs $ {}
        |wrap-open $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn (Fn Number (-> R)) (-> (Option R)) (:generics R)
          :code $ quote
            defn wrap-open (f)
              Some $ f 1
        |run-async $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn (Fn Number (-> Number) (:async)) (-> Unit)
          :code $ quote
            defn run-async (f)
              , &unit
        |as-prompt-task $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn (Fn String (-> Unit) (:features :io :state)) (-> (Fn String (-> Unit) (:features :io :state)))
          :code $ quote
            defn as-prompt-task (f)
              fn (text)
                fn-type $ Fn String (-> Unit) (:features :io :state)
                f text
                , &unit
        |async-callback $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn (-> Unit)
          :code $ quote
            defn async-callback ()
              run-async $ fn (n)
                fn-type $ Fn Number (-> Number) (:async)
                , n
        |fold-empty-result-map $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn (List String) (-> (Result (Map String Number) String))
          :code $ quote
            defn fold-empty-result-map (entries)
              let
                  init $ Result :ok ({})
                foldl entries init $ fn (acc item)
                  fn-type $ Fn (Result (Map String Number) String) String (-> (Result (Map String Number) String))
                  match acc
                    (:err e) (Result :err e)
                    (:ok m) (Result :ok $ &map:assoc m item 1)
        |open-empty-result $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn (-> (Option (Result (Map String Number) String)))
          :code $ quote
            defn open-empty-result ()
              wrap-open $ fn (n)
                fn-type $ Fn Number (-> (Result (Map String Number) String))
                Result :ok ({})
        |pure-redundant $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn (List Number) (-> (List Number))
          :code $ quote
            defn pure-redundant (xs)
              .map xs $ fn (n)
                fn-type $ Fn Number (-> Number)
                &+ n 1
        |main! $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn (-> Unit) (:features :io :state)
          :code $ quote
            defn main! ()
              let
                  task $ as-prompt-task $ fn (s)
                    fn-type $ Fn String (-> Unit) (:features :io :state)
                    println s
                task |hi
                async-callback
                fold-empty-result-map $ [] |a
                open-empty-result
                pure-redundant $ [] 1 2
                , &unit
"#,
  );

  assert_success(
    &run_calcit(&snapshot, &["--check-only", "--all-defs"]),
    "baseline check-only passes",
  );

  let base = ["--rule", "redundant-hint-fn-v1", "--format", "json"];
  let report = run_fix_json(&snapshot, &base, "preview soundness cases");
  let suggestions = report["data"]["suggestions"].as_array().unwrap();
  assert_eq!(suggestions.len(), 1, "only pure-redundant should be flagged: {report}");
  assert_eq!(suggestions[0]["definition"], "demo.main/pure-redundant");
  assert_eq!(report["data"]["validation"]["status"], "passed");

  apply_fix_json(&snapshot, &base, report["revision"].as_str().unwrap(), "apply pure redundant hint");
  assert_success(
    &run_calcit(&snapshot, &["--check-only", "--all-defs"]),
    "check-only passes after applying redundant-hint-fn-v1",
  );

  // Verify staged validation (CALCIT_FIX_VALIDATE_ONLY=1) catches effect errors
  // and proof-audit errors if an unannotated lambda ever broke them.
  let (_bad_dir, bad_snapshot) = write_snapshot(
    r#"
{} (:package |demo)
  :entries $ {}
    :default $ {} (:init-fn 'demo.bad/main!) (:mode :js) (:reload-fn 'demo.bad/main!) (:target :browser) (:modules $ []) (:type-slots $ {})
  :files $ {}
    |demo.bad $ %{} :FileEntry
      :ns $ %{} :NsEntry (:doc |) (:code $ quote (ns demo.bad))
      :defs $ {}
        |main! $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn (-> Unit)
          :code $ quote
            defn main! ()
              println |missing-io
              , &unit
"#,
  );
  let validate = std::process::Command::new(env!("CARGO_BIN_EXE_calcit"))
    .args([bad_snapshot.to_str().unwrap(), "fix", "--rule", "redundant-hint-fn-v1"])
    .env("CALCIT_FIX_VALIDATE_ONLY", "1")
    .output()
    .expect("run staged validation");
  assert!(!validate.status.success(), "staged validation must reject E_IO_FEATURE_REQUIRED");
  let stderr = String::from_utf8_lossy(&validate.stderr);
  assert!(
    stderr.contains("E_IO_FEATURE_REQUIRED"),
    "expected E_IO_FEATURE_REQUIRED, got: {stderr}"
  );

  let (_unproven_dir, unproven_snapshot) = write_snapshot(
    r#"
{} (:package |demo)
  :entries $ {}
    :default $ {} (:init-fn 'demo.unproven/main!) (:mode :js) (:reload-fn 'demo.unproven/main!) (:target :browser) (:modules $ []) (:type-slots $ {})
  :files $ {}
    |demo.unproven $ %{} :FileEntry
      :ns $ %{} :NsEntry (:doc |) (:code $ quote (ns demo.unproven))
      :defs $ {}
        |need-num-map $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn (Map String Number) (-> Unit)
          :code $ quote
            defn need-num-map (m)
              , &unit
        |pass-dyn $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn Dynamic (-> Unit) (:open :host)
          :code $ quote
            defn pass-dyn (d)
              need-num-map d
              , &unit
        |main! $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn (-> Unit)
          :code $ quote
            defn main! ()
              , &unit
"#,
  );
  let validate_unproven = std::process::Command::new(env!("CARGO_BIN_EXE_calcit"))
    .args([unproven_snapshot.to_str().unwrap(), "fix", "--rule", "redundant-hint-fn-v1"])
    .env("CALCIT_FIX_VALIDATE_ONLY", "1")
    .env_remove("CALCIT_PROOF_AUDIT")
    .output()
    .expect("run staged proof validation");
  assert!(
    !validate_unproven.status.success(),
    "staged validation must reject proof-audit failure"
  );
  let unproven_stderr = String::from_utf8_lossy(&validate_unproven.stderr);
  assert!(
    unproven_stderr.contains("E_CALL_ARGUMENT_UNPROVEN"),
    "expected E_CALL_ARGUMENT_UNPROVEN, got: {unproven_stderr}"
  );
}

#[test]
fn legacy_comment_nil_rule_rewrites_only_proven_empty_sites_to_unit() {
  let (_directory, snapshot) = write_snapshot(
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
  );
  let before = fs::read(&snapshot).unwrap();

  let review_report = run_fix_json(
    &snapshot,
    &["--rule", "legacy-comment-nil-v1", "--ns", "demo.review", "--format", "json"],
    "preview review-only comment nil",
  );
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
    5
  );

  let mixed_args = ["--rule", "legacy-comment-nil-v1", "--ns", "demo.mixed", "--format", "json"];
  let mixed_report = run_fix_json(&snapshot, &mixed_args, "preview mixed comment nil");
  let mixed_suggestions = mixed_report["data"]["suggestions"].as_array().unwrap();
  assert_eq!(mixed_suggestions.len(), 2, "{mixed_report}");
  assert_eq!(
    mixed_suggestions
      .iter()
      .filter(|i| i["applicability"] == "machine-applicable")
      .count(),
    1
  );
  assert_eq!(
    mixed_suggestions.iter().filter(|i| i["applicability"] == "requires-review").count(),
    1
  );
  apply_fix_json(
    &snapshot,
    &mixed_args,
    mixed_report["revision"].as_str().unwrap(),
    "apply mixed partial fix",
  );
  assert!(fs::read_to_string(&snapshot).unwrap().contains(";nil |keep-comment"));

  let clean_args = ["--rule", "legacy-comment-nil-v1", "--ns", "demo.clean", "--format", "json"];
  let clean_report = run_fix_json(&snapshot, &clean_args, "preview clean JSON");
  let clean_edn = run_fix(
    &snapshot,
    &["--rule", "legacy-comment-nil-v1", "--ns", "demo.clean", "--format", "edn"],
  );
  assert_success(&clean_edn, "preview clean EDN");
  let edn_text = String::from_utf8_lossy(&clean_edn.stdout);
  cirru_edn::parse(&edn_text).expect("valid EDN report");
  assert!(
    edn_text.contains("|legacy-comment-nil-v1") && edn_text.contains("|&unit"),
    "{edn_text}"
  );

  let clean_suggestions = clean_report["data"]["suggestions"].as_array().unwrap();
  assert_eq!(clean_suggestions.len(), 4, "{clean_report}");
  assert!(
    clean_suggestions
      .iter()
      .all(|i| i["applicability"] == "machine-applicable" && i["replacement"]["value"] == "&unit")
  );
  assert_ne!(before, fs::read(&snapshot).unwrap());

  apply_fix_json(
    &snapshot,
    &clean_args,
    clean_report["revision"].as_str().unwrap(),
    "apply clean comment nil fixes",
  );
  assert!(
    run_fix_json(&snapshot, &clean_args, "repeat clean fix")["data"]["suggestions"]
      .as_array()
      .unwrap()
      .is_empty()
  );
  assert_success(&run_calcit(&snapshot, &["--check-only"]), "demo.clean passes strict check-only");
}
