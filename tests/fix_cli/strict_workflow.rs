use super::*;

#[test]
fn optional_parameters_rule_was_retired_in_048() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/fix-command.cirru", &snapshot).expect("fixture should copy");
  let output = run_fix(
    &snapshot,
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
  );
  assert!(!output.status.success(), "retired rule must fail");
  let stderr = String::from_utf8_lossy(&output.stderr);
  assert!(stderr.contains("0.48.0"), "{stderr}");
  assert!(stderr.contains("Option<T>"), "{stderr}");
  assert!(stderr.contains("docs/run/upgrade.md"), "{stderr}");
}

#[test]
fn strict_workflow_verifies_typed_macro_without_compatibility_recompilation() {
  // Rust owns workflow orchestration and read-only failure reporting. The
  // macro exercises the typed callback contract used by Geometry Book (#2199).
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/wasi-command-03-exit.cirru", &snapshot).unwrap();
  let mut operations = Vec::new();
  for (name, code) in [
    ("Doc", "quote $ defstruct Doc (:queue $ quote $ Option $ List String)"),
    (
      "validate-docs",
      "quote $ defn validate-docs (documents)\n  mapcat documents $ fn (doc)\n    filter ((:queue doc) .unwrap-or $ []) $ fn (id) (= id |missing)",
    ),
    (
      "load-docs",
      "quote $ defmacro load-docs ()\n  let ((values $ validate-docs $ [] $ Doc :queue $ Option :none))\n    quasiquote $ [] ~@values",
    ),
    ("values", "quote $ def values $ load-docs"),
    ("main!", "quote $ defn main! ()\n  assert= ([]) values\n  , &unit"),
  ] {
    let mut args = vec![
      "edit".to_owned(),
      "def".to_owned(),
      format!("app.main/{name}"),
      "--input-format".to_owned(),
      "cirru".to_owned(),
      "--code".to_owned(),
      code.to_owned(),
    ];
    if name == "main!" {
      args.push("--overwrite".to_owned());
    }
    operations.push(args);
  }
  for (name, schema) in [
    ("validate-docs", "quote $ Fn (List app.main/Doc) (-> $ List String)"),
    ("load-docs", "quote $ Macro (-> $ Expr $ List String)"),
  ] {
    operations.push(vec![
      "edit".to_owned(),
      "schema".to_owned(),
      format!("app.main/{name}"),
      "--input-format".to_owned(),
      "cirru".to_owned(),
      "--code".to_owned(),
      schema.to_owned(),
    ]);
  }
  let code = serde_json::to_string(&operations).unwrap();
  let dry_run = run_calcit(
    &snapshot,
    &["edit", "transaction", "--dry-run", "--code", &code, "--format", "json"],
  );
  assert_success(&dry_run, "preview typed macro fixture transaction");
  let plan = parse_stdout(&dry_run);
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "transaction",
        "--code",
        &code,
        "--expect-revision",
        plan["scoped_revision"].as_str().unwrap(),
        "--format",
        "json",
      ],
    ),
    "install typed macro workflow fixture atomically",
  );
  let before = fs::read(&snapshot).unwrap();
  assert_success(
    &run_calcit(&snapshot, &["--check-only", "--all-defs", "--format", "json"]),
    "ordinary strict checking accepts the macro",
  );
  assert_success(&run_calcit(&snapshot, &[]), "execute the typed macro result");
  let verified = run_fix(&snapshot, &["--workflow", "strict", "--verify", "--format", "json"]);
  assert_success(&verified, "strict verification must not substitute compatibility inference");
  assert_eq!(parse_stdout(&verified)["diagnostics"], serde_json::json!([]));
  assert_eq!(fs::read(&snapshot).unwrap(), before, "verification must remain read-only");
}

#[test]
fn strict_workflow_keeps_declared_macro_logs_out_of_structured_reports() {
  // Rust owns CLI stream/envelope and exit-status checks, not macro semantics.
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/wasi-command-03-exit.cirru", &snapshot).unwrap();
  for args in [
    vec![
      "edit",
      "def",
      "app.main/noisy",
      "--input-format",
      "cirru",
      "--code",
      "quote $ defmacro noisy ()\n  println |workflow-macro-log\n  quote &unit",
    ],
    vec![
      "edit",
      "schema",
      "app.main/noisy",
      "--input-format",
      "cirru",
      "--code",
      "quote $ Macro (-> $ Expr Unit) (:capabilities :log)",
    ],
    vec![
      "edit",
      "def",
      "app.main/main!",
      "--overwrite",
      "--input-format",
      "cirru",
      "--code",
      "quote $ defn main! ()\n  noisy\n  , &unit",
    ],
  ] {
    assert_success(&run_calcit(&snapshot, &args), "install declared logging macro");
  }
  let before = fs::read(&snapshot).unwrap();
  for format in ["json", "edn"] {
    for args in [
      vec!["--check-only", "--all-defs", "--format", format],
      vec!["fix", "--workflow", "strict", "--verify", "--format", format],
    ] {
      let output = run_calcit(&snapshot, &args);
      assert_success(&output, "declared macro logs must not invalidate structured verification");
      assert!(!String::from_utf8_lossy(&output.stdout).contains("workflow-macro-log"));
      assert!(String::from_utf8_lossy(&output.stderr).contains("workflow-macro-log"));
      if format == "json" {
        let report = parse_stdout(&output);
        if args[0] == "fix" {
          assert_eq!(report["data"]["workflow"]["status"], "passed");
          assert_eq!(report["data"]["validation"]["status"], "not-needed");
          for result in report["data"]["workflow"]["verification"]["results"].as_array().unwrap() {
            assert_eq!(result["status"], "passed");
            assert_eq!(result["report"]["data"]["status"], "passed");
            assert_eq!(result["report"]["diagnostics"], serde_json::json!([]));
          }
        }
      } else {
        cirru_edn::parse(&String::from_utf8_lossy(&output.stdout)).expect("one native EDN report, without macro logs");
      }
      assert_eq!(fs::read(&snapshot).unwrap(), before, "verification is read-only");
    }
  }
  for format in ["json", "edn"] {
    let output = run_fix(
      &snapshot,
      &["--workflow", "strict", "--verify", "--summary-only", "--format", format],
    );
    assert_success(&output, "compact workflow keeps verification semantics");
    assert!(!String::from_utf8_lossy(&output.stderr).contains("workflow-macro-log"));
    if format == "json" {
      let report = parse_stdout(&output);
      let workflow = &report["data"]["workflow"];
      assert_eq!(workflow["status"], "passed");
      assert!(workflow.get("review_required").is_none());
      let scopes = workflow["verification"]["results"].as_array().unwrap();
      assert!(!scopes.is_empty());
      assert!(scopes.iter().all(|row| row["status"] == "passed" && row.get("report").is_none()));
    } else {
      cirru_edn::parse(&String::from_utf8_lossy(&output.stdout)).expect("one compact EDN report");
    }
  }
}

#[test]
fn strict_workflow_reports_a_spread_definition_that_fails_preprocessing() {
  // #2121: a type error inside a definition with a spread call must stay a
  // located workflow diagnostic instead of aborting the plan without a report.
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/wasi-command-03-exit.cirru", &snapshot).unwrap();
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "def",
        "app.main/spread-open",
        "--input-format",
        "cirru",
        "--code",
        "quote $ defn spread-open (x) (* x (+ & ([] 1 2)))",
      ],
    ),
    "add spread definition",
  );
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "schema",
        "app.main/spread-open",
        "--input-format",
        "cirru",
        "--code",
        "quote $ Fn Dynamic (-> Number)",
      ],
    ),
    "declare spread definition contract",
  );
  let before = fs::read(&snapshot).unwrap();
  let output = run_fix(&snapshot, &["--workflow", "strict", "--verify", "--format", "json"]);
  assert!(!output.status.success(), "the open argument must stay rejected");
  let report = parse_stdout(&output);
  assert!(
    report["diagnostics"]
      .as_array()
      .unwrap()
      .iter()
      .any(|diagnostic| { diagnostic["code"] == "E_CALL_ARGUMENT_UNPROVEN" && diagnostic["definition"] == "app.main/spread-open" }),
    "{report}"
  );
  let compact = run_fix(
    &snapshot,
    &["--workflow", "strict", "--verify", "--summary-only", "--format", "json"],
  );
  assert_eq!(compact.status.code(), output.status.code());
  assert_eq!(parse_stdout(&compact)["diagnostics"], report["diagnostics"]);
  let spread = report["data"]["suggestions"]
    .as_array()
    .unwrap()
    .iter()
    .find(|suggestion| suggestion["rule_id"] == "spread-call-proof-v1")
    .expect("the spread call remains for review");
  assert_eq!(spread["definition"], "app.main/spread-open");
  assert_eq!(spread["applicability"], "requires-review");
  assert!(spread["replacement"].is_null());
  assert_eq!(fs::read(&snapshot).unwrap(), before, "verification is read-only");
}

#[test]
fn strict_workflow_accepts_map_contains_and_rejects_a_tag_list_index() {
  // #1717: the Map branch of core `contains?` must not inherit the List index
  // requirement, while a Tag index on a known List stays rejected.
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/wasi-command-03-exit.cirru", &snapshot).unwrap();
  let set_main = |body: &str| {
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
          &format!("quote $ defn main! () {body} (, &unit)"),
        ],
      ),
      body,
    );
  };
  set_main("(assert= true $ contains? ({} (:known 1)) :known)");
  let verified = run_fix(&snapshot, &["--workflow", "strict", "--verify", "--format", "json"]);
  assert_success(&verified, "Map contains? passes the strict workflow");
  assert!(parse_stdout(&verified)["diagnostics"].as_array().unwrap().is_empty());

  set_main("(println $ contains? ([] 1 2) :x)");
  let rejected = run_fix(&snapshot, &["--workflow", "strict", "--verify", "--format", "json"]);
  assert!(!rejected.status.success(), "a Tag index on a List must stay rejected");
}

#[test]
fn strict_workflow_preserves_generic_metadata_path_contracts() {
  // Calcit :tests own value semantics. Rust checks the CLI proof envelope and
  // read-only verification, including generated-call evidence after lowering (#1553).
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/wasi-command-03-exit.cirru", &snapshot).unwrap();
  for args in [
    vec![
      "edit",
      "def",
      "app.main/read-state-metadata",
      "--input-format",
      "cirru",
      "--code",
      "quote $ defn read-state-metadata (states) $ get-in states $ [] :data",
    ],
    vec![
      "edit",
      "schema",
      "app.main/read-state-metadata",
      "--input-format",
      "cirru",
      "--code",
      "quote $ Fn (Map K V) (-> $ Result V PathError) (:generics K V)",
    ],
    vec![
      "edit",
      "def",
      "app.main/main!",
      "--overwrite",
      "--input-format",
      "cirru",
      "--code",
      "quote $ defn main! () (read-state-metadata $ {} (:data 0)) (read-state-metadata $ {} (1 |value)) (, &unit)",
    ],
  ] {
    assert_success(&run_calcit(&snapshot, &args), "install generic metadata proof fixture");
  }
  let before = fs::read(&snapshot).unwrap();
  for args in [
    vec![
      "--rule",
      "callable-contract-proof-v1",
      "--ns",
      "app.main",
      "--def",
      "read-state-metadata",
      "--format",
      "json",
    ],
    vec!["--workflow", "strict", "--verify", "--format", "json"],
  ] {
    let output = run_fix(&snapshot, &args);
    assert_success(&output, "generic metadata read retains its independent path contract");
    let report = parse_stdout(&output);
    assert_eq!(report["diagnostics"], serde_json::json!([]));
    if args[0] == "--workflow" {
      assert_eq!(report["data"]["workflow"]["status"], "passed");
      let results = report["data"]["workflow"]["verification"]["results"].as_array().unwrap();
      assert!(!results.is_empty());
      for result in results {
        assert_eq!(result["status"], "passed");
        assert_eq!(result["report"]["data"]["status"], "passed");
        assert_eq!(result["report"]["diagnostics"], serde_json::json!([]));
      }
    }
    assert_eq!(
      fs::read(&snapshot).unwrap(),
      before,
      "proof and verification leave source unchanged"
    );
  }
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "def",
        "app.main/read-state-metadata",
        "--overwrite",
        "--input-format",
        "cirru",
        "--code",
        "quote $ defn read-state-metadata (states) $ get states :data",
      ],
    ),
    "replace the path query with a direct, key-constrained lookup",
  );
  let direct = run_fix(
    &snapshot,
    &[
      "--rule",
      "callable-contract-proof-v1",
      "--ns",
      "app.main",
      "--def",
      "read-state-metadata",
      "--format",
      "json",
    ],
  );
  assert!(!direct.status.success(), "direct get must still reject an unproven generic key");
  let report = parse_stdout(&direct);
  assert!(
    report["diagnostics"]
      .as_array()
      .unwrap()
      .iter()
      .any(|diagnostic| diagnostic["code"] == "E_CALL_ARGUMENT_UNPROVEN")
  );
}

/// #2086: an inline callback over a `map?`-narrowed open value must not keep the
/// callee's raw generic names as its parameter types. Covers core `tagging-edn`
/// and a user-written identity callback through the same strict workflow.
#[test]
fn strict_workflow_accepts_open_map_callbacks_through_generic_contracts() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/wasi-command-03-exit.cirru", &snapshot).unwrap();
  let edit = |args: &[&str]| assert_success(&run_calcit(&snapshot, args), &args.join(" "));
  edit(&[
    "edit",
    "def",
    "app.main/keep-open",
    "--input-format",
    "cirru",
    "--code",
    "quote $ defn keep-open (data) $ if (map? data) (filter-map-kv data $ fn (k v) $ MapEntryDecision :keep k v) data",
  ]);
  edit(&[
    "edit",
    "schema",
    "app.main/keep-open",
    "--input-format",
    "cirru",
    "--code",
    "quote $ Fn Dynamic (-> Dynamic) (:open :reflect)",
  ]);
  edit(&[
    "edit",
    "def",
    "app.main/main!",
    "--overwrite",
    "--input-format",
    "cirru",
    "--code",
    "quote $ defn main! () (assert= ({} (1 2)) (keep-open $ {} (1 2))) (, &unit)",
  ]);
  edit(&[
    "edit",
    "schema",
    "app.main/main!",
    "--input-format",
    "cirru",
    "--code",
    "quote $ Fn (-> Unit) (:open :reflect)",
  ]);
  let verified = run_fix(&snapshot, &["--workflow", "strict", "--verify", "--format", "json"]);
  assert_success(&verified, "open map callbacks pass the strict workflow");
  assert!(parse_stdout(&verified)["diagnostics"].as_array().unwrap().is_empty());
}

/// #2027: a nested nominal name in a callee's Fn schema is written in the callee's
/// namespace, so an inline callback in another namespace must see it qualified.
#[test]
fn nested_fn_schema_nominal_names_resolve_in_declaration_namespace() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/nested-nominal-ns.cirru", &snapshot).unwrap();
  let verified = run_fix(&snapshot, &["--workflow", "strict", "--verify", "--format", "json"]);
  assert_success(&verified, "short nested nominal name passes the strict workflow");
  assert!(parse_stdout(&verified)["diagnostics"].as_array().unwrap().is_empty());
  // read-field: the caller namespace also defines a different `State`, so the callback
  // receiver must resolve to the callee's. read-generic: the callee also defines a struct
  // `T`, which must not capture the generic type variable `'T`. read-list: nested `List<State>`.
  for name in ["read-field", "read-generic", "read-list"] {
    assert_success(
      &run_calcit(&snapshot, &["test", &format!("quatrefoil.repro/{name}"), "--require-match"]),
      name,
    );
  }

  // Positive control: the same program with the nested name written qualified.
  let source = fs::read_to_string(&snapshot).unwrap();
  let qualified = source.replace("Fn State $ -> Number", "Fn quatrefoil.types/State $ -> Number");
  assert_ne!(source, qualified);
  let control = directory.path().join("control.cirru");
  fs::write(&control, qualified).unwrap();
  assert_success(
    &run_fix(&control, &["--workflow", "strict", "--verify", "--format", "json"]),
    "qualified nested nominal name passes the strict workflow",
  );
}

#[test]
fn strict_workflow_checks_proofs_and_resumes_without_fabricating_repairs() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/wasi-command-03-exit.cirru", &snapshot).unwrap();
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
        "quote $ defn main! () &unit",
      ],
    ),
    "use a side-effect-free entry",
  );
  for (name, body, returns) in [
    ("store-open", "([] value)", "(List Dynamic)"),
    ("unproven", "(assert-type value Number) value", "Number"),
  ] {
    let target = format!("app.main/{name}");
    assert_success(
      &run_calcit(
        &snapshot,
        &[
          "edit",
          "def",
          &target,
          "--input-format",
          "cirru",
          "--code",
          &format!("quote $ defn {name} (value) {body}"),
        ],
      ),
      "create proof fixture",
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
          &format!("quote $ Fn Dynamic (-> {returns})"),
        ],
      ),
      "declare fixture boundary",
    );
  }
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "add-test",
        "app.main/store-open",
        "transports-open-values",
        "--tags",
        "unit",
        "--input-format",
        "cirru",
        "--code",
        "quote $ assert= ([] 1) $ store-open 1",
      ],
    ),
    "attach open-storage behavior",
  );
  assert_success(
    &run_calcit(&snapshot, &["test", "app.main/store-open", "--require-match"]),
    "run storage behavior",
  );
  let before = fs::read(&snapshot).unwrap();
  let preview = run_fix(&snapshot, &["--workflow", "strict", "--format", "json"]);
  assert!(!preview.status.success());
  let report = parse_stdout(&preview);
  assert_eq!(report["data"]["workflow"]["status"], "requires-review");
  assert_eq!(report["diagnostics"].as_array().unwrap().len(), 1);
  assert_eq!(report["diagnostics"][0]["code"], "E_ASSERT_TYPE_UNPROVEN");
  assert_eq!(report["data"]["suggestions"][0]["rule_id"], "assert-type-proof-v1");
  assert!(report["data"]["suggestions"][0]["replacement"].is_null());
  let revision = report["revision"].as_str().unwrap();
  for mode in ["--apply", "--verify"] {
    let mut args = vec!["--workflow", "strict", mode, "--expect-revision", revision, "--format", "json"];
    if mode == "--apply" {
      args.push("--allow-no-vcs");
    }
    let output = run_fix(&snapshot, &args);
    assert!(!output.status.success());
    let result = parse_stdout(&output);
    assert_eq!(result["diagnostics"][0]["code"], "E_ASSERT_TYPE_UNPROVEN");
    assert_eq!(
      result["data"]["workflow"]["status"],
      if mode == "--verify" { "failed" } else { "requires-review" }
    );
    assert_eq!(fs::read(&snapshot).unwrap(), before);
  }
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "def",
        "app.main/unproven",
        "--overwrite",
        "--input-format",
        "cirru",
        "--code",
        "quote $ defn unproven (value) (assert-type |wrong Number) 1",
      ],
    ),
    "introduce a contradiction rejected even during legacy evidence collection",
  );
  let contradictory_bytes = fs::read(&snapshot).unwrap();
  for format in ["edn", "json"] {
    let output = run_fix(&snapshot, &["--workflow", "strict", "--format", format]);
    assert!(!output.status.success());
    if format == "edn" {
      cirru_edn::parse(&String::from_utf8_lossy(&output.stdout)).expect("contradictions must preserve the EDN manifest");
      assert!(String::from_utf8_lossy(&output.stdout).contains("E_ASSERT_TYPE_MISMATCH"));
    } else {
      let report = parse_stdout(&output);
      assert_eq!(report["data"]["workflow"]["status"], "requires-review");
      let diagnostics = report["diagnostics"].as_array().unwrap();
      assert_eq!(diagnostics.len(), 1);
      assert_eq!(diagnostics[0]["code"], "E_ASSERT_TYPE_MISMATCH");
      assert_eq!(diagnostics[0]["definition"], "app.main/unproven");
      assert!(report["data"]["suggestions"][0]["replacement"].is_null());
    }
    assert_eq!(fs::read(&snapshot).unwrap(), contradictory_bytes);
  }
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "def",
        "app.main/unproven",
        "--overwrite",
        "--input-format",
        "cirru",
        "--code",
        "quote $ defn unproven (value) 1",
      ],
    ),
    "independently prove return without narrowing open input",
  );
  let proven = run_fix(&snapshot, &["--workflow", "strict", "--verify", "--format", "edn"]);
  assert_success(&proven, "verify repaired proof and retained open storage");
  cirru_edn::parse(&String::from_utf8_lossy(&proven.stdout)).expect("one native workflow report");

  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "schema",
        "app.main/store-open",
        "--input-format",
        "cirru",
        "--code",
        "quote $ Fn Dynamic (-> $ List Number)",
      ],
    ),
    "request a concrete storage contract",
  );
  let concrete = run_fix(&snapshot, &["--workflow", "strict", "--format", "json"]);
  assert!(!concrete.status.success());
  assert!(
    parse_stdout(&concrete)["diagnostics"]
      .as_array()
      .unwrap()
      .iter()
      .any(|item| item["code"] == "E_FN_RETURN_UNPROVEN")
  );
}

#[test]
fn strict_workflow_composes_a_resumable_project_manifest() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/fix-command.cirru", &snapshot).expect("fixture should copy");

  let preview = run_fix(&snapshot, &["--workflow", "strict", "--format", "json"]);
  assert!(!preview.status.success(), "project migration contracts still need review");
  let report = parse_stdout(&preview);
  let workflow = &report["data"]["workflow"];
  assert_eq!(workflow["workflow"], "strict-v1");
  assert_eq!(workflow["mode"], "preview");
  assert_eq!(workflow["status"], "requires-review");
  assert_migration_fixture_contract_diagnostics(&report, false);
  assert_eq!(workflow["safe_fixes"]["preset"], "surface-latest-v2");
  assert!(workflow["safe_fixes"]["suggestions"].as_u64().is_some_and(|count| count > 0));
  assert_eq!(workflow["entries"][0]["name"], "default");
  assert_eq!(workflow["preflight"]["status"], "passed");
  assert!(workflow["preflight"]["tools"].as_array().is_some_and(|tools| !tools.is_empty()));
  assert_eq!(workflow["verification"]["commands"][0][0], "calcit");
  assert_eq!(workflow["verification"]["external_commands"], serde_json::json!([]));
  assert!(
    workflow["review_required"]["type_findings"]
      .as_array()
      .expect("review-required type findings should be an array")
      .iter()
      .all(|finding| matches!(
        finding["intent"].as_str(),
        Some("unresolved" | "declared-optional" | "explicit-unsafe")
      ))
  );
  assert!(
    workflow["retained_type_boundaries"]
      .as_array()
      .expect("retained type boundaries should be an array")
      .iter()
      .all(|finding| matches!(
        finding["intent"].as_str(),
        Some("intentional-js-ffi" | "intentional-type-slot-dynamic" | "intentional-open")
      ))
  );
  assert!(
    workflow["retained_type_boundaries"]
      .as_array()
      .expect("retained type boundaries should be an array")
      .iter()
      .any(|finding| {
        finding["definition"] == "fix-command.main/fixable"
          && finding["kind"] == "schema-open"
          && finding["intent"] == "intentional-open"
      })
  );
  assert_eq!(workflow["resume"]["revision"], report["revision"]);
  assert_eq!(workflow["resume"]["apply_command"][3], "--workflow");
  assert_eq!(workflow["resume"]["apply_command"][4], "strict");

  let conflict = run_fix(
    &snapshot,
    &["--workflow", "strict", "--preset", "surface-latest-v2", "--format", "json"],
  );
  assert!(!conflict.status.success());
  assert!(String::from_utf8_lossy(&conflict.stderr).contains("project-scoped"));

  let unbound_apply = run_fix(
    &snapshot,
    &["--workflow", "strict", "--apply", "--allow-no-vcs", "--format", "json"],
  );
  assert!(!unbound_apply.status.success());
  assert!(String::from_utf8_lossy(&unbound_apply.stderr).contains("requires `--expect-revision`"));
}

#[test]
fn strict_workflow_plans_cross_namespace_macro_generated_ffi() {
  // A macro imported from another namespace generates a closure that performs a
  // typed external-object call. Strict `--check-only` inherits the macro
  // capability scope, but lenient migration planning used to drop that
  // inheritance because it is gated on strict typing. The planner then rejected
  // the project before it could produce any plan.
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/fix-cross-ns-macro-ffi.cirru", &snapshot).expect("fixture should copy");

  let check = run_calcit(&snapshot, &["--check-only"]);
  assert_success(&check, "cross-namespace macro FFI check-only");

  let preview = run_fix(&snapshot, &["--workflow", "strict", "--format", "json"]);
  assert!(!preview.status.success(), "untyped generated helpers still require evidence");
  let report = parse_stdout(&preview);
  assert_eq!(report["data"]["workflow"]["status"], "requires-review");
  assert!(
    report["diagnostics"]
      .as_array()
      .unwrap()
      .iter()
      .any(|item| { item["code"] == "E_CALL_ARGUMENT_UNPROVEN" && item["definition"] == "defprobe.main/gen%" })
  );
}

#[test]
fn fix_preview_reports_malformed_external_object_trait_without_macro_capability_noise() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("calcit/util.cirru", &snapshot).expect("fixture should copy");

  for (args, context) in [
    (
      vec!["edit", "def", "util.core/Host", "--code", "quote $ deftrait Host (:icons 'Dynamic)"],
      "valid external-object trait creation",
    ),
    (
      vec!["edit", "schema", "util.core/Host", "--code", "quote Trait"],
      "external-object trait schema",
    ),
    (
      vec![
        "edit",
        "ffi",
        "util.core/Host",
        "--code",
        "{} (:backend :js) (:kind :external-object)",
      ],
      "external-object trait FFI metadata",
    ),
  ] {
    assert_success(&run_calcit(&snapshot, &args), context);
  }

  let valid_snapshot = fs::read(&snapshot).expect("valid snapshot should read");
  let valid_preview = run_fix(&snapshot, &["--preset", "surface-latest-v2", "--format", "json"]);
  assert_success(&valid_preview, "whole-project preview with valid external-object trait");
  assert_eq!(fs::read(&snapshot).expect("valid snapshot should remain readable"), valid_snapshot);

  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "def",
        "util.core/Host",
        "--overwrite",
        "--code",
        "quote $ deftrait Host ((:icons 'Dynamic))",
      ],
    ),
    "malformed external-object trait setup",
  );
  let invalid_snapshot = fs::read(&snapshot).expect("invalid snapshot should read");
  let invalid_preview = run_fix(&snapshot, &["--preset", "surface-latest-v2", "--format", "json"]);
  assert!(!invalid_preview.status.success(), "malformed trait preview must fail");
  let diagnostic = String::from_utf8_lossy(&invalid_preview.stderr);
  assert!(
    diagnostic.contains("util.core/Host"),
    "diagnostic must locate the source definition: {diagnostic}"
  );
  assert!(
    diagnostic.contains("deftrait expects each method as (method type)"),
    "diagnostic must describe the bad shape: {diagnostic}"
  );
  assert!(
    diagnostic.contains("((:icons (quote Dynamic)))"),
    "diagnostic must include the offending nested method entry: {diagnostic}"
  );
  assert!(
    !diagnostic.contains("capability :log"),
    "diagnostic must not expose an unrelated macro capability: {diagnostic}"
  );
  assert_eq!(
    fs::read(&snapshot).expect("invalid snapshot should remain readable"),
    invalid_snapshot
  );
}

#[test]
fn whole_project_fix_loads_modules_from_all_entries_and_reports_missing_dependencies() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("calcit/fibo.cirru", &snapshot).expect("multi-entry fixture should copy");
  fs::copy("calcit/util.cirru", directory.path().join("util.cirru")).expect("module fixture should copy");

  assert_success(
    &run_calcit(&snapshot, &["config", "add-module", "--entry", "prime", "./missing.cirru"]),
    "unrelated entry module declaration",
  );
  assert_success(
    &run_calcit(&snapshot, &["--check-only"]),
    "entry-only check ignores the missing prime module",
  );
  let missing_module = run_calcit(&snapshot, &["--check-only", "--all-defs"]);
  assert!(!missing_module.status.success());
  assert!(String::from_utf8_lossy(&missing_module.stderr).contains("missing.cirru"));
  assert_success(
    &run_fix(
      &snapshot,
      &["--ns", "app.main", "--preset", "surface-latest-v2", "--format", "json"],
    ),
    "scoped fix must not load an unrelated missing module",
  );
  assert_success(
    &run_calcit(&snapshot, &["config", "rm-module", "--entry", "prime", "./missing.cirru"]),
    "remove unrelated entry module declaration",
  );

  for (args, context) in [
    (
      vec!["config", "add-module", "--entry", "prime", "./util.cirru"],
      "prime entry module declaration",
    ),
    (
      vec![
        "edit",
        "add-import",
        "app.main",
        "--code",
        "quote $ util.core :refer $ make-reel-for-tag-access",
      ],
      "project import of prime-only module",
    ),
    (
      vec![
        "edit",
        "def",
        "app.main/use-prime-module",
        "--code",
        "quote $ defn use-prime-module () $ make-reel-for-tag-access",
      ],
      "definition outside the default entry closure",
    ),
    (
      vec![
        "edit",
        "schema",
        "app.main/use-prime-module",
        "--code",
        "quote $ Fn (-> $ Map Tag Number)",
      ],
      "project definition schema",
    ),
  ] {
    assert_success(&run_calcit(&snapshot, &args), context);
  }

  assert_success(&run_calcit(&snapshot, &["--check-only"]), "default entry strict check");
  assert_success(
    &run_calcit(&snapshot, &["--entry", "prime", "--check-only"]),
    "prime entry strict check",
  );

  for entry in ["default", "prime"] {
    let all_defs = run_calcit(&snapshot, &["--entry", entry, "--check-only", "--all-defs", "--format", "json"]);
    let report = parse_stdout(&all_defs);
    let definitions = report["data"]["definitions"].as_array().unwrap();
    assert!(
      definitions
        .iter()
        .any(|row| row["definition"] == "app.main/use-prime-module" && row["status"] == "passed"),
      "{report}"
    );
  }

  let source = fs::read(&snapshot).expect("source snapshot should read");
  let preview = run_fix(&snapshot, &["--preset", "surface-latest-v2", "--format", "json"]);
  assert_success(&preview, "whole-project fix with prime-only module");
  let report = parse_stdout(&preview);
  assert_eq!(report["data"]["validation"]["status"], "passed");
  assert_eq!(fs::read(&snapshot).expect("source snapshot should remain readable"), source);

  assert_success(
    &run_calcit(&snapshot, &["config", "rm-module", "--entry", "prime", "./util.cirru"]),
    "remove intentionally missing dependency",
  );
  let missing_source = fs::read(&snapshot).expect("missing-dependency snapshot should read");
  let missing = run_fix(&snapshot, &["--preset", "surface-latest-v2", "--format", "json"]);
  assert!(!missing.status.success(), "truly missing module must fail");
  let diagnostic = String::from_utf8_lossy(&missing.stderr);
  assert!(
    diagnostic.contains("app.main/use-prime-module"),
    "diagnostic must locate the caller: {diagnostic}"
  );
  assert!(
    diagnostic.contains("util.core/make-reel-for-tag-access"),
    "diagnostic must name the missing definition: {diagnostic}"
  );
  assert!(
    diagnostic.contains("config modules --entry"),
    "diagnostic must provide a repair action: {diagnostic}"
  );
  assert_eq!(
    fs::read(&snapshot).expect("missing-dependency snapshot should remain readable"),
    missing_source
  );
}

#[test]
fn whole_project_fix_previews_node_only_definitions_without_weakening_entry_checks() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  let fixture = fs::read_to_string("calcit/fibo.cirru").expect("fixture should read");
  let fixture = fixture.replace(
    "(:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/reload!)",
    "(:init-fn 'app.main/main!) (:mode :js) (:reload-fn 'app.main/reload!) (:target :browser)",
  );
  let fixture = fixture.replace(
    "(:init-fn 'app.main/try-prime) (:mode :native) (:reload-fn 'app.main/try-prime)",
    "(:init-fn 'app.main/try-prime) (:mode :js) (:reload-fn 'app.main/try-prime) (:target :node)",
  );
  let fixture = fixture.replace(
    "        'reload! $ %{} 'CodeEntry",
    "        'NodeClock $ %{} 'CodeEntry (:doc |)\n          :code $ quote $ deftrait NodeClock\n            .get-date $ Fn app.main/NodeClock (-> Number)\n          :examples $ []\n          :ffi $ {} (:backend :js) (:kind :external-object) (:target :node)\n            :names $ {} (:get-date |getDate)\n          :schema $ quote Trait\n        'node-date $ %{} 'CodeEntry (:doc |)\n          :code $ quote $ defn node-date ()\n            do $ let\n                date $ unsafe-coerce (calcit.js/new js/Date) NodeClock\n              date .get-date\n          :examples $ []\n          :ffi $ {} (:backend :js) (:target :node)\n          :schema $ quote $ Fn (-> Number) (:features :js-ffi)\n        'reload! $ %{} 'CodeEntry",
  );
  fs::write(&snapshot, &fixture).expect("multi-target fixture should write");

  let source = fs::read(&snapshot).expect("source snapshot should read");
  let preview = run_fix(&snapshot, &["--preset", "surface-latest-v2", "--format", "json"]);
  assert_success(&preview, "whole-project multi-target fix preview");
  let report = parse_stdout(&preview);
  assert_eq!(report["command"], "fix");
  assert!(
    report["data"]["suggestions"].as_array().is_some_and(|suggestions| suggestions
      .iter()
      .any(|suggestion| { suggestion["definition"] == "app.main/node-date" && suggestion["rule_id"] == "redundant-do-v1" })),
    "whole-project preview must visit the Node-only definition: {report}"
  );
  assert_eq!(fs::read(&snapshot).expect("source snapshot should remain readable"), source);

  let browser_scope = run_fix(&snapshot, &["--ns", "app.main", "--def", "node-date", "--format", "json"]);
  assert!(!browser_scope.status.success(), "browser-scoped node-only definition must fail");
  assert!(String::from_utf8_lossy(&browser_scope.stderr).contains("selected entry targets `browser`"));

  let server_scope = run_fix_with_entry(&snapshot, "prime", &["--ns", "app.main", "--def", "node-date", "--format", "json"]);
  assert_success(&server_scope, "server-scoped node-only definition");
}

#[test]
fn nominal_constructor_context_rejects_wrong_inline_dispatch_input() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/deep-recursion.cirru", &snapshot).unwrap();
  let definitions = [
    ("Op", "defenum Op (:clear)", "EnumDef"),
    (
      "Props",
      "defstruct Props ([] T)\n  :callback $ quote $ Fn\n    Fn T $ -> Unit\n    -> Unit",
      "StructDef",
    ),
    (
      "OtherProps",
      "defstruct OtherProps $ :callback $ quote\n  Fn\n    Fn Number $ -> Unit\n    -> Unit",
      "StructDef",
    ),
    (
      "Wrapper",
      "defstruct Wrapper ([] T)\n  :props $ quote $ app.main/Props T",
      "StructDef",
    ),
    (
      "notify-wrapper",
      "defn notify-wrapper (dispatch! wrapper)\n  notify dispatch! (:props wrapper)",
      "Fn\n  Fn T $ -> Unit\n  app.main/Wrapper T\n  -> Unit\n  :generics T",
    ),
    (
      "notify",
      "defn notify (dispatch! props)\n  (:callback props) dispatch!",
      "Fn\n  Fn T $ -> Unit\n  app.main/Props T\n  -> Unit\n  :generics T",
    ),
    ("reload!", "defn reload! () &unit", "Fn (-> Unit)"),
  ];
  for (name, code, schema) in definitions {
    let target = format!("app.main/{name}");
    let code = format!("quote $ {code}");
    let mut args = vec!["edit", "def", &target, "--input-format", "cirru", "--code", &code];
    if name == "reload!" {
      args.push("--overwrite");
    }
    assert_success(&run_calcit(&snapshot, &args), "install nominal callback fixture");
    let schema = if schema.contains(char::is_whitespace) {
      format!("quote $ {schema}")
    } else {
      format!("quote {schema}")
    };
    assert_success(
      &run_calcit(
        &snapshot,
        &["edit", "schema", &target, "--input-format", "cirru", "--code", &schema],
      ),
      "declare nominal callback fixture",
    );
  }
  let positive = "quote $ defn main! ()\n  notify\n    fn (op)\n      hint-fn $ Fn app.main/Op (-> Unit)\n      assert= (Op :clear) op\n      , &unit\n    Props :callback $ fn (d!)\n      d! $ Op :clear\n      , &unit\n  , &unit";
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
        positive,
      ],
    ),
    "install valid nominal callback",
  );
  let before = fs::read(&snapshot).unwrap();
  assert_success(
    &run_calcit(&snapshot, &["--check-only"]),
    "concrete Op context accepts its own variant",
  );
  assert_eq!(fs::read(&snapshot).unwrap(), before);
  let wrong = positive.replace("d! $ Op :clear", "d! 42");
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
        &wrong,
      ],
    ),
    "install wrong nominal callback input",
  );
  let before = fs::read(&snapshot).unwrap();
  let rejected = run_calcit(&snapshot, &["--check-only"]);
  assert!(
    !rejected.status.success(),
    "outer generic Op must constrain the constructor field callback"
  );
  assert!(String::from_utf8_lossy(&rejected.stderr).contains("calling `d!` arg 1"));
  assert_eq!(fs::read(&snapshot).unwrap(), before);
  let nested = positive
    .replace("  notify\n", "  notify-wrapper\n")
    .replace("    Props :callback", "    Wrapper :props $ Props :callback");
  for (code, accepts) in [(&nested, true), (&nested.replace("d! $ Op :clear", "d! 42"), false)] {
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
          code,
        ],
      ),
      "install nested nominal callback",
    );
    let before = fs::read(&snapshot).unwrap();
    let checked = run_calcit(&snapshot, &["--check-only"]);
    assert_eq!(
      checked.status.success(),
      accepts,
      "nested constructor must retain concrete Op context"
    );
    if !accepts {
      assert!(String::from_utf8_lossy(&checked.stderr).contains("calling `d!` arg 1"));
    }
    assert_eq!(fs::read(&snapshot).unwrap(), before);
  }
  for (label, code) in [
    (
      "wrong dispatch return",
      positive
        .replace("(:return 'Unit)", "(:return 'String)")
        .replace("assert= (Op :clear) op\n      , &unit", "|wrong-return"),
    ),
    (
      "wrong callback return",
      positive.replace("d! $ Op :clear\n      , &unit", "d! $ Op :clear\n      , |wrong-return"),
    ),
    (
      "unrelated nominal constructor",
      positive
        .replace("Props :callback", "OtherProps :callback")
        .replace("d! $ Op :clear", "d! 42"),
    ),
  ] {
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
          &code,
        ],
      ),
      label,
    );
    let before = fs::read(&snapshot).unwrap();
    let rejected = run_calcit(&snapshot, &["--check-only"]);
    assert!(!rejected.status.success(), "context must not accept {label}");
    if label == "unrelated nominal constructor" {
      let stderr = String::from_utf8_lossy(&rejected.stderr);
      assert!(stderr.contains("notify"));
      assert!(
        !stderr.contains("calling `d!` arg 1"),
        "another constructor must retain its own Number contract"
      );
    }
    assert_eq!(fs::read(&snapshot).unwrap(), before);
  }
}

#[test]
fn strict_workflow_preserves_inline_map_callback_contracts() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/deep-recursion.cirru", &snapshot).unwrap();
  for (name, code) in [
    (
      "consume",
      "quote $ defn consume (events)\n  match (get events :click)\n    (:none) 0\n    (:some callback) (callback 7)",
    ),
    (
      "main!",
      "quote $ defn main! ()\n  assert= 8 $ consume $ &{} :click $ fn (n) (&+ n 1)\n  , &unit",
    ),
    ("reload!", "quote $ defn reload! () &unit"),
  ] {
    let target = format!("app.main/{name}");
    let mut args = vec!["edit", "def", &target, "--input-format", "cirru", "--code", code];
    if name != "consume" {
      args.push("--overwrite");
    }
    assert_success(&run_calcit(&snapshot, &args), "install map callback fixture");
  }
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "schema",
        "app.main/consume",
        "--input-format",
        "cirru",
        "--code",
        "quote $ Fn\n  Map Tag $ Fn Number $ -> Number\n  -> Number",
      ],
    ),
    "declare map callback contract",
  );
  let before = fs::read(&snapshot).unwrap();
  let positive = run_fix(&snapshot, &["--workflow", "strict", "--verify", "--format", "json"]);
  assert_success(&positive, "inline callback must independently satisfy the map contract");
  assert_eq!(fs::read(&snapshot).unwrap(), before);
  assert_success(&run_calcit(&snapshot, &[]), "execute callback through the typed map");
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
        "quote $ defn main! ()\n  consume $ &{} :click $ fn (n) |wrong-return\n  , &unit",
      ],
    ),
    "install wrong callback return",
  );
  let rejected = run_fix(&snapshot, &["--workflow", "strict", "--verify", "--format", "json"]);
  assert!(!rejected.status.success(), "context must not manufacture a Number return proof");
  assert!(!parse_stdout(&rejected)["diagnostics"].as_array().unwrap().is_empty());
}

#[test]
fn strict_workflow_replays_type_slot_declarations_without_hiding_duplicates() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/deep-recursion.cirru", &snapshot).unwrap();
  for name in ["main!", "reload!"] {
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
          &format!("quote $ defn {name} () &unit"),
        ],
      ),
      "declare independently proven entry return",
    );
  }
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "def",
        "app.main/slot",
        "--input-format",
        "cirru",
        "--code",
        "quote $ deftype-slot :dispatch-op",
      ],
    ),
    "install slot declaration",
  );
  let before = fs::read(&snapshot).unwrap();
  let verified = run_fix(&snapshot, &["--workflow", "strict", "--verify", "--format", "json"]);
  assert_success(&verified, "complete workflow must replay one declaration");
  assert_eq!(parse_stdout(&verified)["diagnostics"], serde_json::json!([]));
  assert_eq!(fs::read(&snapshot).unwrap(), before);
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "def",
        "app.main/duplicate",
        "--input-format",
        "cirru",
        "--code",
        "quote $ deftype-slot :dispatch-op",
      ],
    ),
    "install distinct conflicting declaration",
  );
  let rejected = run_fix(&snapshot, &["--workflow", "strict", "--verify", "--format", "json"]);
  assert!(!rejected.status.success());
  assert!(parse_stdout(&rejected)["diagnostics"].as_array().unwrap().iter().any(|diagnostic| {
    diagnostic["message"]
      .as_str()
      .is_some_and(|message| message.contains("type slot already declared: dispatch-op"))
  }));
}

const ENTRY_TYPE_SLOTS_FIXTURE: &str = r#"
{}
  :package |app
  :entries $ {}
    :default $ {} (:description |) (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/reload!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {} $ :dispatch-op 'app.main/Op
    :downloader $ {} (:description |) (:init-fn 'app.dl/main!) (:mode :native) (:reload-fn 'app.dl/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {} $ :job-op 'app.dl.jobs/Job
  :files $ {}
    'app.dl $ %{} 'FileEntry
      :defs $ {}
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            jobs/run-job! $ jobs/Job :fetch
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.dl
          :require $ app.dl.jobs :as jobs
    'app.dl.jobs $ %{} 'FileEntry
      :defs $ {}
        'Job $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum Job (:fetch)
          :examples $ []
          :schema $ quote EnumDef
        'job-slot $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftype-slot :job-op
          :examples $ []
        'run-job! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn run-job! (job) &unit
          :examples $ []
          :schema $ quote $ Fn *job-op (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.dl.jobs
    'app.main $ %{} 'FileEntry
      :defs $ {}
        'Op $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum Op (:inc) (:dec)
          :examples $ []
          :schema $ quote EnumDef
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            send! $ Op :inc
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'reload! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'send! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn send! (op) &unit
          :examples $ []
          :schema $ quote $ Fn *dispatch-op (-> Unit)
        'slot $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftype-slot :dispatch-op
          :examples $ []
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.main
"#;

#[test]
fn strict_workflow_checks_each_definition_with_its_entry_type_slots() {
  // #2452: whole-project diagnostics must not depend on the outer `--entry`.
  // Each entry binds a slot the other lacks; every definition must be checked
  // with the slots of the entry that reaches it, including through `:as`.
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::write(&snapshot, ENTRY_TYPE_SLOTS_FIXTURE).expect("entry type-slot fixture should write");

  let args = ["--workflow", "strict", "--verify", "--format", "json"];
  let reports = [
    run_fix(&snapshot, &args),
    run_fix_with_entry(&snapshot, "default", &args),
    run_fix_with_entry(&snapshot, "downloader", &args),
  ];
  for output in &reports {
    assert_success(output, "whole-project workflow under any outer entry");
    let report = parse_stdout(output);
    assert_eq!(report["diagnostics"], serde_json::json!([]));
    assert_eq!(report["data"]["workflow"]["status"], "passed");
    let results = report["data"]["workflow"]["verification"]["results"]
      .as_array()
      .expect("verification results should be an array");
    assert_eq!(results.len(), 2);
    assert!(results.iter().all(|result| result["status"] == "passed"));
  }
}

#[test]
fn strict_workflow_uses_unique_dependency_entry_for_unowned_alias() {
  // #3104: the alias is not reachable from either entry, but its nominal
  // definition and implementation are reachable only from downloader.
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/fix-entry-unowned.cirru", &snapshot).unwrap();
  let before = fs::read(&snapshot).unwrap();
  let args = ["--workflow", "strict", "--verify", "--format", "json"];
  for entry in ["default", "downloader"] {
    let output = run_fix_with_entry(&snapshot, entry, &args);
    assert_success(&output, "unowned alias must use its unique dependency entry");
    let report = parse_stdout(&output);
    assert_eq!(report["data"]["workflow"]["status"], "passed");
    assert_eq!(report["diagnostics"], serde_json::json!([]));
  }
  assert_eq!(fs::read(&snapshot).unwrap(), before, "verification must stay read-only");
}

#[test]
fn strict_workflow_still_rejects_invalid_callback_in_inferred_entry() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/fix-entry-unowned.cirru", &snapshot).unwrap();
  let edit = run_calcit(
    &snapshot,
    &[
      "tree",
      "replace",
      "app.dl.jobs/HandlerImpl",
      "--path",
      "3.1.3.2.1.1",
      "--input-format",
      "cirru",
      "--expect",
      "quote callback",
      "--code",
      "quote true",
    ],
  );
  assert_success(&edit, "install invalid callback fixture");
  let output = run_fix(&snapshot, &["--workflow", "strict", "--verify", "--format", "json"]);
  assert!(!output.status.success(), "real callable mismatch must remain rejected");
  let report = parse_stdout(&output);
  assert!(
    report["diagnostics"]
      .as_array()
      .unwrap()
      .iter()
      .any(|diagnostic| diagnostic["code"] == "E_CALL_ARGUMENT_MISMATCH"),
    "{report}"
  );
}

#[test]
fn strict_workflow_ignores_shared_dependencies_when_inferring_an_entry() {
  // Both entries call `shared`, while only downloader reaches Handler. The
  // unowned alias references both and must retain the downloader context.
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/fix-entry-unowned.cirru", &snapshot).unwrap();
  #[rustfmt::skip]
  let edits = serde_json::json!([
    ["edit", "def", "app.dl.jobs/shared", "--input-format", "cirru", "--code", "quote $ defn shared () &unit"],
    ["edit", "schema", "app.dl.jobs/shared", "--input-format", "cirru", "--code", "quote $ Fn (-> Unit)"],
    ["edit", "add-import", "app.main", "--input-format", "cirru", "--code", "quote $ app.dl.jobs :as jobs"],
    ["edit", "def", "app.main/main!", "--overwrite", "--input-format", "cirru", "--code", "quote $ defn main! () (send! $ Op :inc) (jobs/shared) &unit"],
    ["edit", "def", "app.dl/main!", "--overwrite", "--input-format", "cirru", "--code", "quote $ defn main! () (jobs/run-job! (jobs/Job :fetch)) (jobs/shared) jobs/Handler &unit"],
    ["edit", "def", "app.dl.jobs/HandlerAlias", "--overwrite", "--input-format", "cirru", "--code", "quote $ def HandlerAlias $ let ((_ $ shared)) Handler"]
  ]).to_string();
  assert_success(
    &run_calcit(&snapshot, &["edit", "transaction", "--code", &edits]),
    "install shared dependency fixture",
  );
  let output = run_fix(&snapshot, &["--workflow", "strict", "--verify", "--format", "json"]);
  assert_success(&output, "a shared dependency must not obscure the unique context");
  let report = parse_stdout(&output);
  assert_eq!(report["data"]["workflow"]["status"], "passed");
  assert_eq!(report["diagnostics"], serde_json::json!([]));

  // A different unowned definition depends only on the shared function, so
  // it has no unique entry; an unbound slot must still be rejected.
  let ambiguous = serde_json::json!([
    [
      "edit",
      "def",
      "app.dl.jobs/unknown-context",
      "--input-format",
      "cirru",
      "--code",
      "quote $ defn unknown-context (job) (shared) &unit"
    ],
    [
      "edit",
      "schema",
      "app.dl.jobs/unknown-context",
      "--input-format",
      "cirru",
      "--code",
      "quote $ Fn *job-op (-> Unit)"
    ]
  ])
  .to_string();
  assert_success(
    &run_calcit(&snapshot, &["edit", "transaction", "--code", &ambiguous]),
    "install ambiguous fixture",
  );
  let rejected = run_fix(&snapshot, &["--workflow", "strict", "--verify", "--format", "json"]);
  assert!(!rejected.status.success(), "an ambiguous unbound slot must remain rejected");
  let rejected_report = parse_stdout(&rejected);
  assert!(
    rejected_report["diagnostics"]
      .as_array()
      .unwrap()
      .iter()
      .any(|d| d["code"] == "E_UNBOUND_TYPE_SLOT")
  );
}

#[test]
fn strict_workflow_keeps_conflicting_dependency_contexts_conservative() {
  // This unowned alias depends on definitions exclusive to different
  // entries. Choosing either context as a proof would discard contrary
  // evidence; it must not turn the workflow green.
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/fix-entry-unowned.cirru", &snapshot).unwrap();
  #[rustfmt::skip]
  let edits = serde_json::json!([
    ["edit", "add-import", "app.dl.jobs", "--input-format", "cirru", "--code", "quote $ app.main :as main"],
    ["edit", "def", "app.dl.jobs/ConflictingAlias", "--input-format", "cirru", "--code", "quote $ def ConflictingAlias $ let ((_ $ main/send! $ main/Op :inc)) Handler"],
    ["edit", "schema", "app.dl.jobs/ConflictingAlias", "--input-format", "cirru", "--code", "quote EnumDef"]
  ]).to_string();
  assert_success(
    &run_calcit(&snapshot, &["edit", "transaction", "--code", &edits]),
    "install conflicting dependency fixture",
  );
  let output = run_fix(&snapshot, &["--workflow", "strict", "--verify", "--format", "json"]);
  assert!(!output.status.success(), "conflicting entry contexts must not pass");
  let report = parse_stdout(&output);
  assert_eq!(report["data"]["workflow"]["status"], "failed");
  assert!(
    report["diagnostics"]
      .as_array()
      .unwrap()
      .iter()
      .any(|diagnostic| { diagnostic["code"] == "E_CALL_ARGUMENT_UNPROVEN" && diagnostic["definition"] == "app.dl.jobs/HandlerImpl" })
  );
}

#[test]
fn strict_workflow_handles_unowned_dependency_cycles() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/fix-entry-unowned.cirru", &snapshot).unwrap();
  #[rustfmt::skip]
  let edits = serde_json::json!([
    ["edit", "def", "app.dl.jobs/cycle-a", "--input-format", "cirru", "--code", "quote $ defn cycle-a () (cycle-b) &unit"],
    ["edit", "schema", "app.dl.jobs/cycle-a", "--input-format", "cirru", "--code", "quote $ Fn (-> Unit)"],
    ["edit", "def", "app.dl.jobs/cycle-b", "--input-format", "cirru", "--code", "quote $ defn cycle-b () (cycle-a) Handler &unit"],
    ["edit", "schema", "app.dl.jobs/cycle-b", "--input-format", "cirru", "--code", "quote $ Fn (-> Unit)"]
  ]).to_string();
  assert_success(
    &run_calcit(&snapshot, &["edit", "transaction", "--code", &edits]),
    "install recursive fixture",
  );
  let output = run_fix(&snapshot, &["--workflow", "strict", "--verify", "--format", "json"]);
  assert_success(&output, "dependency cycles must terminate and use their unique context");
  assert_eq!(parse_stdout(&output)["data"]["workflow"]["status"], "passed");

  // A cycle with no exclusive entry dependencies (nor conflicting ones) must
  // terminate and remain on the conservative default context.
  #[rustfmt::skip]
  let conservative_cycle = serde_json::json!([
    ["edit", "def", "app.dl.jobs/unbound-cycle-a", "--input-format", "cirru", "--code", "quote $ defn unbound-cycle-a (job) (unbound-cycle-b job) &unit"],
    ["edit", "schema", "app.dl.jobs/unbound-cycle-a", "--input-format", "cirru", "--code", "quote $ Fn *job-op (-> Unit)"],
    ["edit", "def", "app.dl.jobs/unbound-cycle-b", "--input-format", "cirru", "--code", "quote $ defn unbound-cycle-b (job) (unbound-cycle-a job) &unit"],
    ["edit", "schema", "app.dl.jobs/unbound-cycle-b", "--input-format", "cirru", "--code", "quote $ Fn *job-op (-> Unit)"]
  ]).to_string();
  assert_success(
    &run_calcit(&snapshot, &["edit", "transaction", "--code", &conservative_cycle]),
    "install conservative recursive fixture",
  );
  let rejected = run_fix(&snapshot, &["--workflow", "strict", "--verify", "--format", "json"]);
  assert!(
    !rejected.status.success(),
    "ambiguous unowned cycle must stay on the conservative default context"
  );
  let rejected_report = parse_stdout(&rejected);
  assert!(
    rejected_report["diagnostics"]
      .as_array()
      .unwrap()
      .iter()
      .any(|d| d["code"] == "E_UNBOUND_TYPE_SLOT"),
    "{rejected_report}"
  );
}

#[test]
fn strict_workflow_infers_entry_across_transitive_unowned_chain() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/fix-entry-unowned.cirru", &snapshot).unwrap();
  #[rustfmt::skip]
  let edits = serde_json::json!([
    ["edit", "def", "app.dl.jobs/OuterHandlerAlias", "--input-format", "cirru", "--code", "quote $ def OuterHandlerAlias HandlerAlias"],
    ["edit", "schema", "app.dl.jobs/OuterHandlerAlias", "--input-format", "cirru", "--code", "quote EnumDef"]
  ]).to_string();
  assert_success(
    &run_calcit(&snapshot, &["edit", "transaction", "--code", &edits]),
    "install transitive unowned alias fixture",
  );
  let output = run_fix(&snapshot, &["--workflow", "strict", "--verify", "--format", "json"]);
  assert_success(&output, "transitive unowned alias chain must adopt its unique dependency entry");
  let report = parse_stdout(&output);
  assert_eq!(report["data"]["workflow"]["status"], "passed");
  assert_eq!(report["diagnostics"], serde_json::json!([]));
}

#[test]
fn strict_workflow_applies_safe_fixes_without_claiming_unproven_contracts() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/fix-command.cirru", &snapshot).expect("fixture should copy");

  let preview = run_fix(&snapshot, &["--workflow", "strict", "--format", "json"]);
  assert!(!preview.status.success());
  let preview_report = parse_stdout(&preview);
  let revision = preview_report["revision"].as_str().expect("workflow revision should be text");

  let applied = run_fix(
    &snapshot,
    &[
      "--workflow",
      "strict",
      "--apply",
      "--expect-revision",
      revision,
      "--allow-no-vcs",
      "--format",
      "json",
    ],
  );
  assert!(
    !applied.status.success(),
    "safe migrations do not discharge unrelated proof obligations"
  );
  let applied_report = parse_stdout(&applied);
  assert_eq!(applied_report["data"]["workflow"]["status"], "requires-review");
  assert_eq!(applied_report["data"]["workflow"]["safe_fixes"]["status"], "applied");

  let verification = run_fix(&snapshot, &["--workflow", "strict", "--verify", "--format", "json"]);
  assert!(!verification.status.success());
  let verification_report = parse_stdout(&verification);
  assert_eq!(verification_report["data"]["workflow"]["status"], "failed");
  assert_migration_fixture_contract_diagnostics(&verification_report, true);
  assert_eq!(verification_report["data"]["workflow"]["safe_fixes"]["status"], "clear");
  assert!(
    verification_report["data"]["workflow"]["verification"]["results"]
      .as_array()
      .is_some_and(|results| !results.is_empty() && results.iter().all(|result| result["status"] == "passed"))
  );
}

#[test]
fn staged_fix_validation_preserves_the_selected_browser_entry() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  let fixture = fs::read_to_string("tests/fixtures/fix-command.cirru").expect("fixture should read");
  let fixture = fixture.replace(":entries $ {} $ :default\n    {}", ":entries $ {}\n    :default $ {}");
  let fixture = fixture.replace(
    "      :type-slots $ {}\n  :files $ {} $ 'fix-command.main",
    "      :type-slots $ {}\n    :browser $ {} (:description |Browser) (:init-fn 'fix-command.main/main!) (:mode :js) (:reload-fn 'fix-command.main/reload!) (:target :browser)\n      :feature-policy $ {} (:js-ffi :error)\n      :modules $ []\n      :type-slots $ {}\n  :files $ {} $ 'fix-command.main",
  );
  let fixture = fixture.replace(
    "        'main! $ %{} 'CodeEntry",
    "        'BrowserElement $ %{} 'CodeEntry (:doc |)\n          :code $ quote $ deftrait BrowserElement\n            .focus! $ Fn fix-command.main/BrowserElement (-> Unit)\n          :examples $ []\n          :ffi $ {} (:backend :js) (:kind :external-object) (:target :browser)\n            :names $ {} (:focus! |focus)\n          :schema $ quote Trait\n        'browser-focus! $ %{} 'CodeEntry (:doc |)\n          :code $ quote $ defn browser-focus! (element)\n            do (element .focus!) &unit\n          :examples $ []\n          :ffi $ {} (:backend :js) (:target :browser)\n          :schema $ quote $ Fn fix-command.main/BrowserElement (-> Unit) (:features :js-ffi)\n        'main! $ %{} 'CodeEntry",
  );
  fs::write(&snapshot, fixture).expect("entry fixture should write");

  let preview = run_fix_with_entry(
    &snapshot,
    "browser",
    &[
      "--preset",
      "surface-latest-v2",
      "--ns",
      "fix-command.main",
      "--def",
      "browser-focus!",
      "--format",
      "json",
    ],
  );

  assert_success(&preview, "browser-entry fix preview");
  let report = parse_stdout(&preview);
  assert_eq!(report["data"]["changed"], true);
  assert_eq!(report["data"]["validation"]["status"], "passed");
  assert_eq!(report["data"]["suggestions"][0]["rule_id"], "redundant-do-v1");
}

fn parse_macro_metrics_from_stderr(stderr: &str) -> serde_json::Value {
  let line = stderr
    .lines()
    .find_map(|line| line.strip_prefix("macro-expansion-metrics: "))
    .unwrap_or_else(|| panic!("expected macro-expansion-metrics line in stderr:\n{stderr}"));
  serde_json::from_str(line).unwrap_or_else(|error| panic!("invalid macro-expansion-metrics JSON: {error}\nline: {line}"))
}

fn install_macro_diagnostic_fixture(snapshot: &Path, include_failure: bool) {
  let mut operations = vec![
    vec![
      "edit".to_owned(),
      "def".to_owned(),
      "app.main/emit-twice".to_owned(),
      "--input-format".to_owned(),
      "cirru".to_owned(),
      "--code".to_owned(),
      "quote $ defmacro emit-twice (msg)\n  println msg\n  eprintln msg\n  quote &unit".to_owned(),
    ],
    vec![
      "edit".to_owned(),
      "schema".to_owned(),
      "app.main/emit-twice".to_owned(),
      "--input-format".to_owned(),
      "cirru".to_owned(),
      "--code".to_owned(),
      "quote $ Macro Syntax (-> $ Expr Unit) (:capabilities :log)".to_owned(),
    ],
    vec![
      "edit".to_owned(),
      "def".to_owned(),
      "app.main/other-emitter".to_owned(),
      "--input-format".to_owned(),
      "cirru".to_owned(),
      "--code".to_owned(),
      "quote $ defmacro other-emitter (msg)\n  echo msg\n  quote &unit".to_owned(),
    ],
    vec![
      "edit".to_owned(),
      "schema".to_owned(),
      "app.main/other-emitter".to_owned(),
      "--input-format".to_owned(),
      "cirru".to_owned(),
      "--code".to_owned(),
      "quote $ Macro Syntax (-> $ Expr Unit) (:capabilities :log)".to_owned(),
    ],
    vec![
      "edit".to_owned(),
      "def".to_owned(),
      "app.main/caller-a".to_owned(),
      "--input-format".to_owned(),
      "cirru".to_owned(),
      "--code".to_owned(),
      "quote $ defn caller-a ()\n  emit-twice |shared-warning\n  emit-twice |unique-a\n  other-emitter |shared-warning\n  , &unit"
        .to_owned(),
    ],
    vec![
      "edit".to_owned(),
      "def".to_owned(),
      "app.main/caller-b".to_owned(),
      "--input-format".to_owned(),
      "cirru".to_owned(),
      "--code".to_owned(),
      "quote $ defn caller-b ()\n  emit-twice |shared-warning\n  , &unit".to_owned(),
    ],
    vec![
      "edit".to_owned(),
      "def".to_owned(),
      "app.main/main!".to_owned(),
      "--overwrite".to_owned(),
      "--input-format".to_owned(),
      "cirru".to_owned(),
      "--code".to_owned(),
      "quote $ defn main! ()\n  caller-a\n  caller-b\n  , &unit".to_owned(),
    ],
  ];
  if include_failure {
    operations.push(vec![
      "edit".to_owned(),
      "def".to_owned(),
      "app.main/broken".to_owned(),
      "--input-format".to_owned(),
      "cirru".to_owned(),
      "--code".to_owned(),
      "quote $ defn broken (x) (* x (+ & ([] 1 2)))".to_owned(),
    ]);
    operations.push(vec![
      "edit".to_owned(),
      "schema".to_owned(),
      "app.main/broken".to_owned(),
      "--input-format".to_owned(),
      "cirru".to_owned(),
      "--code".to_owned(),
      "quote $ Fn Dynamic (-> Number)".to_owned(),
    ]);
  }
  let code = serde_json::to_string(&operations).unwrap();
  let dry_run = run_calcit(snapshot, &["edit", "transaction", "--dry-run", "--code", &code, "--format", "json"]);
  assert_success(&dry_run, "preview macro diagnostic fixture transaction");
  let plan = parse_stdout(&dry_run);
  assert_success(
    &run_calcit(
      snapshot,
      &[
        "edit",
        "transaction",
        "--code",
        &code,
        "--expect-revision",
        plan["scoped_revision"].as_str().unwrap(),
        "--format",
        "json",
      ],
    ),
    "install macro diagnostic fixture atomically",
  );
}

#[test]
fn strict_workflow_summary_deduplicates_macro_diagnostics_preserving_counts_sources_and_metrics() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/wasi-command-03-exit.cirru", &snapshot).unwrap();
  install_macro_diagnostic_fixture(&snapshot, false);

  let full = run_calcit(
    &snapshot,
    &["--macro-metrics", "fix", "--workflow", "strict", "--verify", "--format", "json"],
  );
  assert_success(&full, "non-summary strict workflow verification should pass");
  let full_report = parse_stdout(&full);
  assert!(
    full_report["data"]["workflow"].get("macro_diagnostics").is_none(),
    "non-summary workflow report should remain unchanged"
  );
  let full_stderr = String::from_utf8_lossy(&full.stderr);
  let full_shared_lines = full_stderr.lines().filter(|line| *line == "shared-warning").count();
  let full_unique_lines = full_stderr.lines().filter(|line| *line == "unique-a").count();
  assert!(full_shared_lines > 0 && full_unique_lines > 0, "stderr:\n{full_stderr}");
  let full_metrics = parse_macro_metrics_from_stderr(&full_stderr);

  let compact_json = run_calcit(
    &snapshot,
    &[
      "--macro-metrics",
      "fix",
      "--workflow",
      "strict",
      "--verify",
      "--summary-only",
      "--format",
      "json",
    ],
  );
  assert_success(&compact_json, "summary-only strict workflow verification should pass");
  let compact_stderr = String::from_utf8_lossy(&compact_json.stderr);
  assert!(!compact_stderr.contains("shared-warning"), "stderr:\n{compact_stderr}");
  assert!(!compact_stderr.contains("unique-a"), "stderr:\n{compact_stderr}");
  let compact_metrics = parse_macro_metrics_from_stderr(&compact_stderr);
  // Non-summary mode also runs `strict_workflow_type_findings` after verification
  // (one extra pass per call site); `--summary-only` skips that detailed report
  // step, while all executed passes keep running every macro uncached.
  assert_eq!(full_metrics["macros"]["app.main/emit-twice"]["expansions"], 12);
  assert_eq!(full_metrics["macros"]["app.main/other-emitter"]["expansions"], 4);
  assert_eq!(compact_metrics["macros"]["app.main/emit-twice"]["expansions"], 9);
  assert_eq!(compact_metrics["macros"]["app.main/other-emitter"]["expansions"], 3);
  for macro_name in ["app.main/emit-twice", "app.main/other-emitter"] {
    assert_eq!(full_metrics["macros"][macro_name]["cacheHits"], 0);
    assert_eq!(compact_metrics["macros"][macro_name]["cacheHits"], 0);
    assert_eq!(
      compact_metrics["macros"][macro_name]["cacheBypasses"]["declared-capabilities"],
      compact_metrics["macros"][macro_name]["expansions"],
      "summary-only must keep declared-capabilities bypasses uncached for {macro_name}"
    );
  }

  let compact_report = parse_stdout(&compact_json);
  assert_eq!(compact_report["data"]["workflow"]["status"], "passed");
  let entries = compact_report["data"]["workflow"]["macro_diagnostics"]
    .as_array()
    .expect("macro_diagnostics array in summary-only workflow");
  assert_eq!(entries.len(), 4, "distinct sources and texts must stay separate: {entries:?}");

  let emit_twice_expansions = compact_metrics["macros"]["app.main/emit-twice"]["expansions"].as_u64().unwrap() as usize;
  let other_expansions = compact_metrics["macros"]["app.main/other-emitter"]["expansions"].as_u64().unwrap() as usize;
  // `emit-twice` is called at 3 source sites and logs twice per expansion (println + eprintln).
  assert_eq!(emit_twice_expansions % 3, 0);
  let per_site_emit_twice = (emit_twice_expansions / 3) * 2;

  let find_entry = |macro_name: &str, definition: &str, message: &str| {
    entries
      .iter()
      .find(|entry| entry["macro"] == macro_name && entry["definition"] == definition && entry["message"] == message)
      .unwrap_or_else(|| panic!("missing entry ({macro_name}, {definition}, {message}) in {entries:?}"))
  };
  let caller_a_shared = find_entry("app.main/emit-twice", "app.main/caller-a", "shared-warning");
  let caller_a_unique = find_entry("app.main/emit-twice", "app.main/caller-a", "unique-a");
  let caller_a_other = find_entry("app.main/other-emitter", "app.main/caller-a", "shared-warning");
  let caller_b_shared = find_entry("app.main/emit-twice", "app.main/caller-b", "shared-warning");

  assert_eq!(caller_a_shared["count"], per_site_emit_twice);
  assert_eq!(caller_a_unique["count"], per_site_emit_twice);
  assert_eq!(caller_a_other["count"], other_expansions);
  assert_eq!(caller_b_shared["count"], per_site_emit_twice);
  assert_ne!(caller_a_shared["path"], caller_a_unique["path"]);
  assert_ne!(caller_a_shared["path"], caller_a_other["path"]);
  assert_eq!(caller_a_shared["location"]["ns"], "app.main");
  assert_eq!(caller_a_shared["location"]["def"], "caller-a");
  assert_eq!(caller_b_shared["location"]["def"], "caller-b");

  let summary_shared_total: usize = entries
    .iter()
    .filter(|entry| entry["message"] == "shared-warning")
    .map(|entry| entry["count"].as_u64().unwrap() as usize)
    .sum();
  let summary_unique_total: usize = entries
    .iter()
    .filter(|entry| entry["message"] == "unique-a")
    .map(|entry| entry["count"].as_u64().unwrap() as usize)
    .sum();
  assert_eq!(summary_shared_total, per_site_emit_twice * 2 + other_expansions);
  assert_eq!(summary_unique_total, per_site_emit_twice);
  assert_eq!(full_shared_lines, (12 / 3) * 2 * 2 + 4);
  assert_eq!(full_unique_lines, (12 / 3) * 2);

  // Verify `--format edn` parity with `--format json`.
  let compact_edn = run_fix(
    &snapshot,
    &["--workflow", "strict", "--verify", "--summary-only", "--format", "edn"],
  );
  assert_success(&compact_edn, "summary-only EDN workflow verification should pass");
  assert!(!String::from_utf8_lossy(&compact_edn.stderr).contains("shared-warning"));
  let parsed_edn = run_calcit(&snapshot, &["cirru", "parse-edn", &String::from_utf8_lossy(&compact_edn.stdout)]);
  assert_success(&parsed_edn, "EDN summary report must parse as one value");
  let edn_as_json = parse_stdout(&parsed_edn);
  fn normalize_edn_json(value: &serde_json::Value) -> serde_json::Value {
    match value {
      serde_json::Value::Number(num) => {
        if let Some(f) = num.as_f64()
          && f >= 0.0
          && f.fract() == 0.0
          && f <= u64::MAX as f64
        {
          return serde_json::Value::Number((f as u64).into());
        }
        serde_json::Value::Number(num.clone())
      }
      serde_json::Value::Array(items) => serde_json::Value::Array(items.iter().map(normalize_edn_json).collect()),
      serde_json::Value::Object(map) => serde_json::Value::Object(
        map
          .iter()
          .map(|(k, v)| (k.strip_prefix(':').unwrap_or(k).to_owned(), normalize_edn_json(v)))
          .collect(),
      ),
      other => other.clone(),
    }
  }
  assert_eq!(
    normalize_edn_json(&edn_as_json[":data"][":workflow"][":macro-diagnostics"]),
    compact_report["data"]["workflow"]["macro_diagnostics"]
  );
}

#[test]
fn strict_workflow_summary_keeps_failures_and_macro_diagnostics_visible() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/wasi-command-03-exit.cirru", &snapshot).unwrap();
  install_macro_diagnostic_fixture(&snapshot, true);

  let full = run_fix(&snapshot, &["--workflow", "strict", "--verify", "--format", "json"]);
  assert!(!full.status.success(), "failing strict run must exit non-zero");
  let full_report = parse_stdout(&full);

  let compact = run_fix(
    &snapshot,
    &["--workflow", "strict", "--verify", "--summary-only", "--format", "json"],
  );
  assert_eq!(compact.status.code(), full.status.code(), "exit status must stay identical");
  assert!(!String::from_utf8_lossy(&compact.stderr).contains("shared-warning"));
  let compact_report = parse_stdout(&compact);
  assert_eq!(compact_report["data"]["workflow"]["status"], "failed");
  assert_eq!(compact_report["diagnostics"], full_report["diagnostics"]);
  assert!(
    compact_report["diagnostics"]
      .as_array()
      .unwrap()
      .iter()
      .any(|diagnostic| diagnostic["code"] == "E_CALL_ARGUMENT_UNPROVEN" && diagnostic["definition"] == "app.main/broken"),
    "{compact_report}"
  );
  let macro_diags = compact_report["data"]["workflow"]["macro_diagnostics"]
    .as_array()
    .expect("macro_diagnostics must stay visible on failing runs");
  assert_eq!(macro_diags.len(), 4, "{macro_diags:?}");
}
