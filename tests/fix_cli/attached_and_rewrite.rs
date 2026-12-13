use super::*;

#[test]
fn absence_fix_guards_source_and_attached_transactions() {
  // Rust owns preview/revision/write protection. The fixture's unchanged
  // Calcit assertions own values, variants, effects and lazy fallbacks.
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/absence-migration.cirru", &snapshot).unwrap();
  let before = fs::read(&snapshot).unwrap();
  let base = [
    "fix",
    "--rule",
    "core-absence-to-public-v1",
    "--ns",
    "app.migration",
    "--include-attached",
    "--format",
    "json",
  ];
  let preview = run_calcit(&snapshot, &base);
  assert_success(&preview, "preview legacy absence migration");
  let report = parse_stdout(&preview);
  let suggestions = report["data"]["suggestions"].as_array().unwrap();
  assert_eq!(
    suggestions.len(),
    36,
    "all thirteen primitive families and attached source: {report}"
  );
  assert!(
    suggestions
      .iter()
      .all(|suggestion| suggestion["applicability"] == "machine-applicable")
  );
  let nil_replacement = &suggestions
    .iter()
    .find(|suggestion| suggestion["definition"] == "app.migration/map-nil" && suggestion["path"] == "code@3")
    .expect("the direct nil consumer must be in the plan")["replacement"];
  assert!(
    nil_replacement.to_string().contains("\"calcit.core/nil?\""),
    "generated predicates keep their core origin: {nil_replacement}"
  );
  assert_eq!(report["data"]["validation"]["status"], "passed");
  assert_eq!(fs::read(&snapshot).unwrap(), before, "preview is read-only");
  let repeated_preview = run_calcit(&snapshot, &base);
  assert_success(&repeated_preview, "repeat read-only preview");
  assert_eq!(parse_stdout(&repeated_preview), report, "the plan and revision are deterministic");

  let mut stale = base.to_vec();
  stale.extend([
    "--apply",
    "--allow-no-vcs",
    "--expect-revision",
    "md5:00000000000000000000000000000000",
  ]);
  let stale_output = run_calcit(&snapshot, &stale);
  assert!(!stale_output.status.success(), "a stale revision must reject the transaction");
  assert!(String::from_utf8_lossy(&stale_output.stderr).contains("revision mismatch"));
  assert_eq!(fs::read(&snapshot).unwrap(), before);

  let mut apply = base.to_vec();
  apply.extend([
    "--apply",
    "--allow-no-vcs",
    "--expect-revision",
    report["revision"].as_str().unwrap(),
  ]);
  assert_success(&run_calcit(&snapshot, &apply), "apply guarded absence migration");
  assert_success(
    &run_calcit(&snapshot, &["test", "--tag", "absence-migration", "--require-match"]),
    "Calcit legacy behavior survives migration",
  );
  let repeated = run_calcit(&snapshot, &base);
  assert_success(&repeated, "repeat applied absence migration");
  assert!(parse_stdout(&repeated)["data"]["suggestions"].as_array().unwrap().is_empty());
}

#[test]
fn absence_fix_keeps_unproven_calls_for_review_and_rejects_partial_invalid_writes() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/deep-recursion.cirru", &snapshot).unwrap();
  assert_success(
    &run_calcit(&snapshot, &["query", "config", "--format", "json"]),
    "inspect refusal fixture",
  );
  assert_success(
    &run_calcit(&snapshot, &["edit", "add-ns", "app.review"]),
    "create refusal namespace",
  );
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "def",
        "app.review/peek",
        "--input-format",
        "cirru",
        "--code",
        "quote $ defmacro peek (form)\n  quasiquote $ quote ~form",
      ],
    ),
    "create a macro that observes its argument source",
  );
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "def",
        "app.review/Box",
        "--input-format",
        "cirru",
        "--code",
        "quote $ defstruct Box (:value 'Number)",
      ],
    ),
    "create a Struct traversal boundary",
  );
  for (name, body) in [
    ("negative", "nil? $ &str:nth |abc -1"),
    ("invalid", "nil? $ &map:get |abc 0"),
    ("indirect", "let ((value $ &map:get (&{} :k 1) :k)) (nil? value)"),
    ("callable", ", &map:get"),
    ("old-env", "either (&get-env |HOME |fallback) |other"),
    ("template", "quasiquote $ nil? $ &map:get (&{} :k nil) :k"),
    ("shadowed", "let ((match 1)) (nil? $ &map:get (&{} :k nil) :k)"),
    ("opaque", "peek $ nil? $ &map:get (&{} :k nil) :k"),
    ("quoted", "quote $ nil? $ &map:get (&{} :k nil) :k"),
    ("traversal-struct", "nil? $ &get-in (Box :value 1) ([] :value)"),
    (
      "traversal-nested-struct",
      "nil? $ &get-in (&{} :box (Box :value 1)) ([] :box :value)",
    ),
    ("traversal-fractional", "nil? $ &get-in ([] 1) ([] 0.5)"),
    ("traversal-negative-string", "nil? $ &get-in |abc ([] -1)"),
  ] {
    assert_success(
      &run_calcit(
        &snapshot,
        &[
          "edit",
          "def",
          &format!("app.review/{name}"),
          "--input-format",
          "cirru",
          "--code",
          &format!("quote $ defn {name} ()\n  {body}"),
        ],
      ),
      "create an unproven source call",
    );
  }
  for (name, parameter, body, argument_schema) in [
    (
      "traversal-open-hop",
      "base",
      "nil? $ &get-in base ([] :box :value)",
      "Map Tag Dynamic",
    ),
    (
      "traversal-open-path",
      "path",
      "nil? $ &get-in (&{} :box (Box :value 1)) path",
      "List Tag",
    ),
  ] {
    let target = format!("app.review/{name}");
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
          &format!("quote $ defn {name} ({parameter})\n  {body}"),
        ],
      ),
      "create an open traversal proof boundary",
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
          &format!("quote $ Fn ({argument_schema}) (-> Bool)"),
        ],
      ),
      "declare the traversal receiver/path evidence without specializing it",
    );
  }
  let before = fs::read(&snapshot).unwrap();
  let base = [
    "fix",
    "--rule",
    "core-absence-to-public-v1",
    "--ns",
    "app.review",
    "--format",
    "json",
  ];
  let preview = run_calcit(&snapshot, &base);
  assert_success(&preview, "retain unproven calls without attempting a write");
  let report = parse_stdout(&preview);
  let suggestions = report["data"]["suggestions"].as_array().unwrap();
  assert_eq!(suggestions.len(), 14, "quoted data is not migration code: {report}");
  assert!(
    suggestions
      .iter()
      .all(|suggestion| suggestion["applicability"] == "requires-review" && suggestion["replacement"].is_null()),
    "unproven calls never get an automatic replacement: {report}"
  );
  let mut review_apply = base.to_vec();
  review_apply.extend([
    "--apply",
    "--allow-no-vcs",
    "--expect-revision",
    report["revision"].as_str().unwrap(),
  ]);
  assert_success(&run_calcit(&snapshot, &review_apply), "review-only application is a no-op");
  assert_eq!(fs::read(&snapshot).unwrap(), before);

  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "def",
        "app.review/proven",
        "--input-format",
        "cirru",
        "--code",
        "quote $ defn proven ()\n  nil? $ &map:get (&{} :k nil) :k",
      ],
    ),
    "add a proven call next to invalid source",
  );
  let before = fs::read(&snapshot).unwrap();
  let mut invalid_apply = base.to_vec();
  invalid_apply.extend(["--apply", "--allow-no-vcs"]);
  let failure = run_calcit(&snapshot, &invalid_apply);
  assert!(
    !failure.status.success(),
    "strict staged validation must reject remaining invalid source"
  );
  assert!(String::from_utf8_lossy(&failure.stderr).contains("Staged fixes failed preprocessing"));
  assert_eq!(
    fs::read(&snapshot).unwrap(),
    before,
    "a valid replacement cannot partially publish an invalid scope"
  );
}

fn structural_rewrite_fixture() -> (TestDirectory, PathBuf) {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/deep-recursion.cirru", &snapshot).unwrap();
  assert_success(
    &run_calcit(&snapshot, &["query", "config", "--format", "json"]),
    "inspect rewrite fixture configuration",
  );
  for (name, code, overwrite) in [
    ("main!", "quote $ defn main! () &unit", true),
    ("legacy", "quote $ defn legacy (n) (&+ n 1)", false),
    ("preferred", "quote $ defn preferred (n) (&+ n 1)", false),
    ("wrapper", "quote $ defn wrapper () (legacy $ legacy 1)", false),
    ("quoted", "quote $ defn quoted () (quote $ legacy 1) &unit", false),
  ] {
    let target = format!("app.main/{name}");
    let mut args = vec!["edit", "def", &target, "--input-format", "cirru", "--code", code];
    if overwrite {
      args.push("--overwrite");
    }
    assert_success(&run_calcit(&snapshot, &args), "create structural rewrite source");
  }
  for name in ["legacy", "preferred"] {
    assert_success(
      &run_calcit(
        &snapshot,
        &[
          "edit",
          "schema",
          &format!("app.main/{name}"),
          "--input-format",
          "cirru",
          "--code",
          "quote $ Fn Number (-> Number)",
        ],
      ),
      "declare helper contract",
    );
  }
  assert_success(&run_calcit(&snapshot, &["edit", "add-ns", "app.extra"]), "add second namespace");
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "add-import",
        "app.extra",
        "--input-format",
        "cirru",
        "--code",
        "quote $ app.main :refer $ legacy preferred",
      ],
    ),
    "import reviewed helpers",
  );
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "def",
        "app.extra/second",
        "--input-format",
        "cirru",
        "--code",
        "quote $ defn second () (legacy 3)",
      ],
    ),
    "create cross-namespace call",
  );
  for (target, returns) in [
    ("app.main/main!", "Unit"),
    ("app.main/quoted", "Unit"),
    ("app.main/wrapper", "Number"),
    ("app.extra/second", "Number"),
  ] {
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
          &format!("quote $ Fn (-> {returns})"),
        ],
      ),
      "declare zero-argument source contract",
    );
  }
  for (name, code) in [
    ("direct", "quote $ assert= 2 $ legacy 1"),
    ("nested", "quote $ assert= 3 $ wrapper"),
    ("quoted-data", "quote $ assert= (quote $ legacy 1) (quote $ legacy 1)"),
  ] {
    assert_success(
      &run_calcit(
        &snapshot,
        &[
          "edit",
          "add-test",
          "app.main/main!",
          name,
          "--tags",
          "unit,structural",
          "--input-format",
          "cirru",
          "--code",
          code,
        ],
      ),
      "attach Calcit semantics",
    );
  }
  assert_success(
    &run_calcit(
      &snapshot,
      &["edit", "meta", "app.main/main!", "--examples", "--code", "quote $ legacy 2"],
    ),
    "attach example",
  );
  (directory, snapshot)
}

#[test]
fn structural_rewrite_previews_and_applies_reviewed_source_and_attached_regions() {
  // Rust checks the transaction protocol; unchanged Calcit assertions own the observable values.
  let (_directory, snapshot) = structural_rewrite_fixture();
  let original = fs::read(&snapshot).unwrap();
  let quoted_ancestor = run_fix(
    &snapshot,
    &[
      "--pattern",
      "defn quoted ?args (quote (legacy 1)) ?result",
      "--replace",
      "defn quoted ?args (quote (preferred 1)) ?result",
      "--ns",
      "app.main",
      "--def",
      "quoted",
      "--format",
      "json",
    ],
  );
  assert_success(&quoted_ancestor, "preserve quoted data against an ancestor template");
  assert!(parse_stdout(&quoted_ancestor)["data"]["suggestions"].as_array().unwrap().is_empty());
  assert_eq!(fs::read(&snapshot).unwrap(), original);
  let args = [
    "--pattern",
    "legacy ?n",
    "--replace",
    "preferred ?n",
    "--include-attached",
    "--format",
    "json",
  ];
  let preview = run_fix(&snapshot, &args);
  assert_success(&preview, "preview all structural matches");
  let report = parse_stdout(&preview);
  let suggestions = report["data"]["suggestions"].as_array().unwrap();
  assert_eq!(suggestions.len(), 5, "nested calls, second namespace, test and example: {report}");
  assert!(
    suggestions
      .iter()
      .all(|item| item["applicability"] == "requires-review" && item.get("diagnostic_code").is_none())
  );
  assert!(suggestions.iter().any(|item| item["definition"] == "app.extra/second"));
  assert!(
    suggestions
      .iter()
      .filter(|item| item["path"].as_str().unwrap().starts_with("code"))
      .count()
      >= 3
  );
  assert!(suggestions.iter().any(|item| item["path"] == "tests.direct@2"));
  assert!(!suggestions.iter().any(|item| item["definition"] == "app.main/quoted"));
  assert_eq!(report["data"]["changed"], false);
  assert_eq!(fs::read(&snapshot).unwrap(), original);
  let revision = report["revision"].as_str().unwrap();
  for (extra, expected) in [
    (vec!["--apply", "--allow-no-vcs"], "requires --expect-revision"),
    (
      vec!["--apply", "--expect-revision", "md5:stale", "--allow-no-vcs"],
      "revision mismatch",
    ),
    (vec!["--apply", "--expect-revision", revision], "not inside a Git worktree"),
  ] {
    let output = run_fix(&snapshot, &[args.as_slice(), &extra].concat());
    assert!(!output.status.success());
    assert!(
      String::from_utf8_lossy(&output.stderr).contains(expected),
      "{}",
      String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(fs::read(&snapshot).unwrap(), original);
  }
  let applied = run_fix(
    &snapshot,
    &[args.as_slice(), &["--apply", "--expect-revision", revision, "--allow-no-vcs"]].concat(),
  );
  assert_success(&applied, "apply reviewed transaction");
  let applied = parse_stdout(&applied);
  assert_eq!(applied["data"]["changed"], true);
  assert_eq!(applied["data"]["validation"]["status"], "passed");
  let tests = run_calcit(&snapshot, &["test", "app.main/main!", "--require-match", "--format", "json"]);
  assert_success(&tests, "replay original Calcit assertions");
  assert_eq!(parse_stdout(&tests)["passed"], 3);
  let replay = run_fix(&snapshot, &args);
  assert_success(&replay, "replay idempotent helper rename");
  assert!(parse_stdout(&replay)["data"]["suggestions"].as_array().unwrap().is_empty());
  let edn = run_fix(&snapshot, &[args[..args.len() - 1].as_ref(), &["edn"]].concat());
  assert_success(&edn, "native structured replay");
  cirru_edn::parse(&String::from_utf8_lossy(&edn.stdout)).unwrap();
}

#[test]
fn structural_rewrite_rejects_unsafe_templates_and_rolls_back_new_type_errors() {
  let (_directory, snapshot) = structural_rewrite_fixture();
  let original = fs::read(&snapshot).unwrap();
  for (pattern, replacement, expected) in [
    ("legacy ?n", "preferred ?unknown", "not bound"),
    ("legacy ?n", "preferred 1", "from 1 to 0"),
    ("legacy ?n", "preferred ?n ?n", "from 1 to 2"),
    ("missing ?n", "preferred ?unknown", "not bound"),
  ] {
    let output = run_fix(&snapshot, &["--pattern", pattern, "--replace", replacement, "--format", "json"]);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains(expected));
    assert_eq!(fs::read(&snapshot).unwrap(), original);
  }
  for scope in [Vec::new(), vec!["--ns", "app.main", "--def", "main!"]] {
    let args = [
      "--pattern",
      "legacy ?n",
      "--replace",
      "&+ ?n |invalid",
      "--include-attached",
      "--format",
      "json",
    ];
    let preview = run_fix(&snapshot, &[args.as_slice(), &scope].concat());
    assert_success(&preview, "inspect syntactic rewrite before type validation");
    let report = parse_stdout(&preview);
    assert!(!report["data"]["suggestions"].as_array().unwrap().is_empty());
    let revision = report["revision"].as_str().unwrap();
    let output = run_fix(
      &snapshot,
      &[
        args.as_slice(),
        &scope,
        &["--apply", "--expect-revision", revision, "--allow-no-vcs"],
      ]
      .concat(),
    );
    assert!(!output.status.success());
    assert!(
      String::from_utf8_lossy(&output.stderr).contains("no changes were written"),
      "{}",
      String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
      fs::read(&snapshot).unwrap(),
      original,
      "code and attached-only errors must roll back together"
    );
  }
}

#[test]
fn structural_rewrite_can_repair_an_invalid_legacy_call_only_after_strict_staged_validation() {
  let (_directory, snapshot) = structural_rewrite_fixture();
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "def",
        "app.main/wrapper",
        "--overwrite",
        "--input-format",
        "cirru",
        "--code",
        "quote $ defn wrapper () (removed-helper 1)",
      ],
    ),
    "install an invalid legacy call",
  );
  let original = fs::read(&snapshot).unwrap();
  let args = [
    "--pattern",
    "removed-helper ?n",
    "--replace",
    "preferred ?n",
    "--ns",
    "app.main",
    "--def",
    "wrapper",
    "--format",
    "json",
  ];
  let preview = run_fix(&snapshot, &args);
  assert_success(&preview, "preview legacy syntax without granting type proof");
  let report = parse_stdout(&preview);
  assert_eq!(report["data"]["suggestions"][0]["applicability"], "requires-review");
  assert_eq!(fs::read(&snapshot).unwrap(), original);
  let revision = report["revision"].as_str().unwrap();
  let apply = run_fix(
    &snapshot,
    &[args.as_slice(), &["--apply", "--expect-revision", revision, "--allow-no-vcs"]].concat(),
  );
  assert_success(&apply, "publish only the strictly valid repaired candidate");
  assert_eq!(parse_stdout(&apply)["data"]["validation"]["status"], "passed");
}

#[test]
fn deprecation_report_keeps_declared_macro_logs_off_stdout() {
  // Rust checks output-channel purity; the repository macro supplies the declared logging boundary.
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("calcit/test-hygienic.cirru", &snapshot).unwrap();
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "def",
        "test-hygienic.main/old-count",
        "--input-format",
        "cirru",
        "--code",
        "quote $ defn old-count (xs) (count xs)",
      ],
    ),
    "create deprecated definition",
  );
  assert_success(
    &run_calcit(&snapshot, &["edit", "meta", "test-hygienic.main/old-count", "--tags", "deprecated"]),
    "tag deprecated definition",
  );
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "def",
        "test-hygienic.main/legacy-with-macro",
        "--input-format",
        "cirru",
        "--code",
        "quote $ defn legacy-with-macro () $ old-count $ [] $ test-hygienic.lib/add-11 1 2",
      ],
    ),
    "create legacy call with a declared logging macro",
  );
  let before = fs::read(&snapshot).unwrap();
  {
    let args = [
      "analyze",
      "weak-types",
      "--only",
      "deprecated-call",
      "--ns",
      "test-hygienic.main",
      "--format",
      "json",
    ];
    let output = run_calcit(&snapshot, &args);
    assert_success(&output, "report deprecation with macro logs");
    let report = parse_stdout(&output);
    assert_eq!(report["command"], "analyze.deprecated");
    assert!(
      String::from_utf8_lossy(&output.stderr).contains("internal c:"),
      "macro logs must remain observable on stderr"
    );
    assert!(!String::from_utf8_lossy(&output.stdout).contains("internal c:"));
    assert_eq!(fs::read(&snapshot).unwrap(), before, "reports must preserve source");
  }
}

/// Add `app.compat` with two definitions tagged `:deprecated`, imported into `app.main`
/// both through the `compat` alias and by `:refer`.
fn add_deprecated_compat_namespace(snapshot: &Path) {
  assert_success(&run_calcit(snapshot, &["edit", "add-ns", "app.compat"]), "create compat namespace");
  for (target, code, doc) in [
    (
      "app.compat/old-text",
      "quote $ defn old-text (x) (to-string x)",
      "Deprecated: use to-string.",
    ),
    (
      "app.compat/old-watch",
      "quote $ defn old-watch () &unit",
      "Deprecated: use remove-watch!.",
    ),
  ] {
    assert_success(
      &run_calcit(snapshot, &["edit", "def", target, "--input-format", "cirru", "--code", code]),
      "create deprecated definition",
    );
    assert_success(
      &run_calcit(snapshot, &["edit", "meta", target, "--doc", doc, "--tags", "deprecated"]),
      "document and tag deprecated definition",
    );
  }
  assert_success(
    &run_calcit(
      snapshot,
      &[
        "edit",
        "imports",
        "app.main",
        "--input-format",
        "cirru",
        "--code",
        "quote $ [] (app.compat :as compat) (app.compat :refer $ old-text old-watch)",
      ],
    ),
    "import deprecated definitions",
  );
}

#[test]
fn deprecation_report_shares_definition_metadata_and_excludes_local_and_quoted_calls() {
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
    "create deprecation protocol entry",
  );
  add_deprecated_compat_namespace(&snapshot);
  for (target, code) in [
    (
      "app.main/legacy",
      "quote $ defn legacy ()\n  compat/old-text 3\n  old-text 2\n  old-text 1\n  old-watch",
    ),
    ("app.main/local", "quote $ defn local (old-text)\n  old-text 1"),
    ("app.main/quoted", "quote $ defn quoted ()\n  quote $ old-text 1"),
    ("app.main/alias-only", "quote $ defn alias-only ()\n  compat/old-text 4"),
    (
      "app.main/noisy",
      "quote $ defmacro noisy ()\n  println |metadata-query-must-not-expand-unrelated-macro\n  quote 1",
    ),
    ("app.main/unrelated", "quote $ defn unrelated ()\n  noisy"),
    (
      "app.main/preferred",
      "quote $ defn preferred ()\n  nil->option nil\n  non-nil? 1\n  .join-string ([] |a |b) |-\n  .intersperse ([] 1 2) 0\n  .distinct-values $ {} (:a 1)\n  monotonic-time-ms",
    ),
  ] {
    assert_success(
      &run_calcit(&snapshot, &["edit", "def", target, "--input-format", "cirru", "--code", code]),
      "create deprecation protocol fixture",
    );
  }
  let output = run_calcit(
    &snapshot,
    &[
      "analyze",
      "weak-types",
      "--only",
      "deprecated-call",
      "--ns",
      "app.main",
      "--format",
      "json",
    ],
  );
  assert_success(&output, "report deprecated calls");
  let report = parse_stdout(&output);
  let rows = report["data"]["definitions"].as_array().unwrap();
  assert_eq!(rows.len(), 2, "{report}");
  let legacy = rows.iter().find(|row| row["name"] == "legacy").unwrap();
  assert_eq!(report["data"]["summary"]["calls"], 5, "{report}");
  assert!(!String::from_utf8_lossy(&output.stdout).contains("metadata-query-must-not-expand-unrelated-macro"));
  for (target, preferred) in [("app.compat/old-text", "to-string"), ("app.compat/old-watch", "remove-watch!")] {
    let usage = legacy["uses"]
      .as_array()
      .unwrap()
      .iter()
      .find(|usage| usage["target"] == target)
      .unwrap_or_else(|| panic!("{target}: {report}"));
    assert!(usage["documentation"].as_str().unwrap().contains(preferred), "{target}: {report}");
    let context = run_calcit(&snapshot, &["query", "context", target, "--format", "json"]);
    assert_success(&context, "query shared migration metadata");
    let context = parse_stdout(&context);
    assert!(context.to_string().contains(preferred), "{target}: {context}");
    assert!(context.to_string().contains("deprecated"), "{target}: {context}");
  }
}

#[test]
fn deprecation_paths_address_snapshot_source_with_comments() {
  // The reader drops comments, so reported paths must be mapped back to the Snapshot AST.
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/deep-recursion.cirru", &snapshot).unwrap();
  add_deprecated_compat_namespace(&snapshot);
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "def",
        "app.main/legacy",
        "--input-format",
        "cirru",
        "--code",
        "quote $ defn legacy ()\n  ; leading note\n  old-text 1\n  let ((x 1))\n    ; nested note\n    old-text x\n    , x\n  old-watch\n  quote $ old-text 1",
      ],
    ),
    "create commented deprecated calls",
  );
  let output = run_calcit(
    &snapshot,
    &[
      "analyze",
      "weak-types",
      "--only",
      "deprecated-call",
      "--ns",
      "app.main",
      "--format",
      "json",
    ],
  );
  assert_success(&output, "report deprecated calls");
  let report = parse_stdout(&output);
  let legacy = report["data"]["definitions"]
    .as_array()
    .unwrap()
    .iter()
    .find(|row| row["name"] == "legacy")
    .unwrap_or_else(|| panic!("{report}"));
  let mut found = legacy["uses"]
    .as_array()
    .unwrap()
    .iter()
    .map(|usage| {
      (
        usage["path"].as_str().unwrap().to_owned(),
        usage["target"].as_str().unwrap().to_owned(),
      )
    })
    .collect::<Vec<_>>();
  found.sort();
  assert_eq!(
    found,
    vec![
      ("code@4".to_owned(), "app.compat/old-text".to_owned()),
      ("code@5.3".to_owned(), "app.compat/old-text".to_owned()),
      ("code@6".to_owned(), "app.compat/old-watch".to_owned()),
    ],
    "{report}"
  );

  let query = run_calcit(&snapshot, &["query", "def", "app.main/legacy", "--format", "json"]);
  assert_success(&query, "query legacy source");
  let code = parse_stdout(&query)["data"]["code"].clone();
  for (path, target) in found {
    let mut node = &code;
    for index in path.trim_start_matches("code@").split('.') {
      node = &node[index.parse::<usize>().unwrap()];
    }
    let name = target.rsplit('/').next().unwrap();
    assert_eq!(node[0], name, "{path} should address the {target} call in {code}");
  }
}

#[test]
fn attached_surface_presets_compose_diagnostics_and_nested_constructors() {
  // Rust verifies the guarded transaction; the unchanged Calcit assertion verifies the migrated program.
  for selector in ["removed-data-api-v1", "surface-latest-v1", "surface-latest-v2"] {
    let directory = TestDirectory::create();
    let snapshot = directory.path().join("calcit.cirru");
    fs::copy("tests/fixtures/deep-recursion.cirru", &snapshot).unwrap();
    for (target, code, overwrite) in [
      ("app.main/main!", "quote $ defn main! ()\n  , &unit", true),
      ("app.main/Choice", "quote $ defenum Choice (:none)", false),
    ] {
      let mut args = vec!["edit", "def", target, "--input-format", "cirru", "--code", code];
      if overwrite {
        args.push("--overwrite");
      }
      assert_success(&run_calcit(&snapshot, &args), "create attached surface fixture");
    }
    let code = "quote $ do $ assert= (Option :some Choice) $ &tuple:enum $ %:: Choice :none";
    assert_success(
      &run_calcit(
        &snapshot,
        &[
          "edit",
          "add-test",
          "app.main/main!",
          "migration",
          "--tags",
          "unit,upgrade",
          "--input-format",
          "cirru",
          "--code",
          code,
        ],
      ),
      "attach removed API assertion",
    );
    assert_success(
      &run_calcit(
        &snapshot,
        &[
          "edit",
          "meta",
          "app.main/main!",
          "--add-example",
          "--input-format",
          "cirru",
          "--code",
          code,
        ],
      ),
      "attach removed API example",
    );
    let original = fs::read(&snapshot).unwrap();
    let args = [
      "fix",
      "--ns",
      "app.main",
      "--def",
      "main!",
      if selector.starts_with("surface-") { "--preset" } else { "--rule" },
      selector,
      "--include-attached",
      "--format",
      "json",
    ];
    let preview = run_calcit(&snapshot, &args);
    assert_success(&preview, "attached surface preview");
    let report = parse_stdout(&preview);
    let suggestions = report["data"]["suggestions"].as_array().unwrap();
    assert_eq!(suggestions.len(), 2, "{selector}: {report}");
    assert!(
      suggestions
        .iter()
        .all(|suggestion| suggestion["applicability"] == "machine-applicable"),
      "{selector}: {report}"
    );
    assert_eq!(fs::read(&snapshot).unwrap(), original);
    let mut apply = args.to_vec();
    apply.extend([
      "--apply",
      "--allow-no-vcs",
      "--expect-revision",
      report["revision"].as_str().unwrap(),
    ]);
    assert_success(&run_calcit(&snapshot, &apply), "apply attached surface migration");
    if selector == "removed-data-api-v1" {
      // `removed-data-api-v1` alone intentionally leaves `%::` un-migrated until
      // `named-enum-constructor-v1` also runs.
      let partial_test = run_calcit(&snapshot, &["test", "app.main/main!", "--require-match"]);
      assert!(!partial_test.status.success());
      assert!(
        String::from_utf8_lossy(&partial_test.stderr).contains("E_REMOVED_CORE_FUNCTION"),
        "{}",
        String::from_utf8_lossy(&partial_test.stderr)
      );
      let enum_preview = run_calcit(
        &snapshot,
        &[
          "fix",
          "--ns",
          "app.main",
          "--def",
          "main!",
          "--rule",
          "named-enum-constructor-v1",
          "--include-attached",
          "--format",
          "json",
        ],
      );
      assert_success(&enum_preview, "follow-up enum preview");
      let enum_report = parse_stdout(&enum_preview);
      assert_success(
        &run_calcit(
          &snapshot,
          &[
            "fix",
            "--ns",
            "app.main",
            "--def",
            "main!",
            "--rule",
            "named-enum-constructor-v1",
            "--include-attached",
            "--apply",
            "--allow-no-vcs",
            "--expect-revision",
            enum_report["revision"].as_str().unwrap(),
          ],
        ),
        "follow-up enum apply",
      );
    }
    assert_success(
      &run_calcit(&snapshot, &["test", "app.main/main!", "--require-match"]),
      "unchanged migrated assertion",
    );
    let repeated = run_calcit(&snapshot, &args);
    assert_success(&repeated, "attached surface migration idempotence");
    assert!(parse_stdout(&repeated)["data"]["suggestions"].as_array().unwrap().is_empty());
  }
}

#[test]
fn attached_removed_data_diagnostics_preserve_opaque_regions() {
  for selector in ["removed-data-api-v1", "surface-latest-v2"] {
    let directory = TestDirectory::create();
    let snapshot = directory.path().join("calcit.cirru");
    fs::copy("tests/fixtures/deep-recursion.cirru", &snapshot).unwrap();
    for (target, code, overwrite) in [
      ("app.main/main!", "quote $ defn main! ()\n  , &unit", true),
      ("app.main/opaque", "quote $ defmacro opaque (x)\n  , x", false),
    ] {
      let mut args = vec!["edit", "def", target, "--input-format", "cirru", "--code", code];
      if overwrite {
        args.push("--overwrite");
      }
      assert_success(&run_calcit(&snapshot, &args), "create removed API boundary fixture");
    }
    for (name, code) in [
      (
        "opaque",
        "quote $ do (&tuple:enum $ Option :some 1) (opaque $ &tuple:enum $ Option :some 2)",
      ),
      ("quoted", "quote $ assert= (quote $ &tuple:enum 1) (quote $ &tuple:enum 1)"),
    ] {
      assert_success(
        &run_calcit(
          &snapshot,
          &[
            "edit",
            "add-test",
            "app.main/main!",
            name,
            "--tags",
            "unit,upgrade",
            "--input-format",
            "cirru",
            "--code",
            code,
          ],
        ),
        "attach removed API boundary",
      );
    }
    let original = fs::read(&snapshot).unwrap();
    let args = [
      "fix",
      "--ns",
      "app.main",
      "--def",
      "main!",
      if selector.starts_with("surface-") { "--preset" } else { "--rule" },
      selector,
      "--include-attached",
      "--format",
      "json",
    ];
    let preview = run_calcit(&snapshot, &args);
    assert_success(&preview, "removed API boundary preview");
    let report = parse_stdout(&preview);
    let suggestions = report["data"]["suggestions"].as_array().unwrap();
    assert_eq!(suggestions.len(), 1, "{selector}: {report}");
    assert!(
      suggestions
        .iter()
        .all(|suggestion| suggestion["applicability"] == "requires-review"),
      "{selector}: {report}"
    );
    assert!(!suggestions.iter().any(|suggestion| suggestion["path"] == "tests.quoted"));
    let mut apply = args.to_vec();
    apply.extend([
      "--apply",
      "--allow-no-vcs",
      "--expect-revision",
      report["revision"].as_str().unwrap(),
    ]);
    assert_success(&run_calcit(&snapshot, &apply), "retain unresolved removed API regions");
    assert_eq!(fs::read(&snapshot).unwrap(), original);
  }
}

#[test]
fn attached_conversion_and_collection_rules_preserve_opaque_and_quoted_source() {
  // Calcit assertions retain the semantic contract; Rust checks the non-writing review transaction.
  for (rule, expected, call) in [("core-identity-conversion-v1", ":a", "&turn-tag |a")] {
    let directory = TestDirectory::create();
    let snapshot = directory.path().join("calcit.cirru");
    fs::copy("tests/fixtures/deep-recursion.cirru", &snapshot).unwrap();
    assert_success(&run_calcit(&snapshot, &["query", "config"]), "inspect remaining rule fixture");
    for (target, code, overwrite) in [
      ("app.main/main!", "quote $ defn main! ()\n  , &unit", true),
      ("app.main/opaque", "quote $ defmacro opaque (x)\n  , x", false),
    ] {
      let mut args = vec!["edit", "def", target, "--input-format", "cirru", "--code", code];
      if overwrite {
        args.push("--overwrite");
      }
      assert_success(&run_calcit(&snapshot, &args), "create remaining rule boundary fixture");
    }
    for (name, code) in [
      ("opaque", format!("quote $ assert= {expected} $ opaque $ {call}")),
      ("quoted-data", format!("quote $ assert= (quote $ {call}) (quote $ {call})")),
    ] {
      assert_success(
        &run_calcit(
          &snapshot,
          &[
            "edit",
            "add-test",
            "app.main/main!",
            name,
            "--tags",
            "unit,upgrade",
            "--input-format",
            "cirru",
            "--code",
            &code,
          ],
        ),
        "attach remaining rule boundary assertion",
      );
    }
    assert_success(
      &run_calcit(&snapshot, &["test", "app.main/main!", "--require-match"]),
      "original remaining rule boundaries",
    );
    let original = fs::read(&snapshot).unwrap();
    let args = [
      "fix",
      "--ns",
      "app.main",
      "--def",
      "main!",
      "--rule",
      rule,
      "--include-attached",
      "--format",
      "json",
    ];
    let preview = run_calcit(&snapshot, &args);
    assert_success(&preview, "remaining rule boundary preview");
    let report: serde_json::Value = serde_json::from_slice(&preview.stdout).unwrap();
    let suggestions = report["data"]["suggestions"].as_array().unwrap();
    assert_eq!(suggestions.len(), 1, "{rule}: {report}");
    assert_eq!(suggestions[0]["path"], "tests.opaque", "{rule}: {report}");
    assert_eq!(suggestions[0]["applicability"], "requires-review", "{rule}: {report}");
    let mut apply = args.to_vec();
    apply.extend([
      "--apply",
      "--allow-no-vcs",
      "--expect-revision",
      report["revision"].as_str().unwrap(),
    ]);
    assert_success(&run_calcit(&snapshot, &apply), "retain remaining rule boundaries");
    assert_eq!(fs::read(&snapshot).unwrap(), original);
    assert_success(
      &run_calcit(&snapshot, &["test", "app.main/main!", "--require-match"]),
      "unchanged remaining rule boundaries",
    );
  }
}

#[test]
fn attached_nominal_methods_preserve_identity_shadowing_and_opaque_source() {
  // The CLI protocol is checked here; unchanged Calcit assertions define the semantic boundaries.
  for (rule, helper, constructor) in [
    ("core-option-method-v1", "option:some?", "Option :some 1"),
    ("core-result-method-v1", "result:ok?", "Result :ok 1"),
  ] {
    let directory = TestDirectory::create();
    let snapshot = directory.path().join("calcit.cirru");
    fs::copy("tests/fixtures/deep-recursion.cirru", &snapshot).unwrap();
    assert_success(&run_calcit(&snapshot, &["query", "config"]), "inspect nominal method fixture");
    for (target, code, overwrite) in [
      ("app.main/main!", "quote $ defn main! ()\n  , &unit", true),
      ("app.main/opaque", "quote $ defmacro opaque (x)\n  , x", false),
    ] {
      let mut args = vec!["edit", "def", target, "--input-format", "cirru", "--code", code];
      if overwrite {
        args.push("--overwrite");
      }
      assert_success(&run_calcit(&snapshot, &args), "create nominal method boundary fixture");
    }
    for (name, code) in [
      ("opaque", format!("quote $ assert= true $ opaque $ {helper} $ {constructor}")),
      ("identity", format!("quote $ assert= {helper} {helper}")),
      (
        "shadow",
        format!("quote $ let (({helper} (fn (value) , false))) (assert= false $ {helper} $ {constructor})"),
      ),
      (
        "quoted-data",
        format!("quote $ assert= (quote $ {helper} $ {constructor}) (quote $ {helper} $ {constructor})"),
      ),
    ] {
      assert_success(
        &run_calcit(
          &snapshot,
          &[
            "edit",
            "add-test",
            "app.main/main!",
            name,
            "--tags",
            // A written `option:*` call warns since 0.41.0 (#2653) and the
            // runner blocks on warnings, so the opaque Option call is run apart.
            if name == "shadow" {
              "unit,upgrade,shadow"
            } else if name == "opaque" && helper.starts_with("option:") {
              "unit,upgrade,helper-call"
            } else {
              "unit,upgrade"
            },
            "--input-format",
            "cirru",
            "--code",
            &code,
          ],
        ),
        "attach nominal method boundary assertion",
      );
    }
    assert_success(
      &run_calcit(
        &snapshot,
        &[
          "test",
          "app.main/main!",
          "--exclude-tag",
          "shadow",
          "--exclude-tag",
          "helper-call",
          "--require-match",
        ],
      ),
      "original method boundaries",
    );
    if helper.starts_with("option:") {
      let helper_call = run_calcit(&snapshot, &["test", "app.main/main!", "--tag", "helper-call", "--require-match"]);
      assert!(!helper_call.status.success());
      let output = format!(
        "{}{}",
        String::from_utf8_lossy(&helper_call.stdout),
        String::from_utf8_lossy(&helper_call.stderr)
      );
      assert!(output.contains("E_OPTION_HELPER_CALL"), "{output}");
    }
    let shadow_before = run_calcit(&snapshot, &["test", "app.main/main!", "--name", "shadow", "--require-match"]);
    assert!(!shadow_before.status.success());
    assert!(String::from_utf8_lossy(&shadow_before.stderr).contains(&format!("shadowed `calcit.core/{helper}`")));
    let original = fs::read(&snapshot).unwrap();
    let args = [
      "fix",
      "--ns",
      "app.main",
      "--def",
      "main!",
      "--rule",
      rule,
      "--include-attached",
      "--format",
      "json",
    ];
    let preview = run_calcit(&snapshot, &args);
    assert_success(&preview, "nominal method boundary preview");
    let report: serde_json::Value = serde_json::from_slice(&preview.stdout).unwrap();
    let suggestions = report["data"]["suggestions"].as_array().unwrap();
    assert_eq!(suggestions.len(), 2, "{rule}: {report}");
    assert!(
      suggestions.iter().all(|item| item["applicability"] == "requires-review"),
      "{rule}: {report}"
    );
    for name in ["opaque", "identity"] {
      assert!(
        suggestions.iter().any(|item| item["path"] == format!("tests.{name}")),
        "{rule}: {report}"
      );
    }
    let mut apply = args.to_vec();
    apply.extend([
      "--apply",
      "--allow-no-vcs",
      "--expect-revision",
      report["revision"].as_str().unwrap(),
    ]);
    assert_success(&run_calcit(&snapshot, &apply), "retain method boundaries");
    assert_eq!(fs::read(&snapshot).unwrap(), original);
    assert_success(
      &run_calcit(
        &snapshot,
        &[
          "test",
          "app.main/main!",
          "--exclude-tag",
          "shadow",
          "--exclude-tag",
          "helper-call",
          "--require-match",
        ],
      ),
      "unchanged method boundaries",
    );
    let shadow_after = run_calcit(&snapshot, &["test", "app.main/main!", "--name", "shadow", "--require-match"]);
    assert!(!shadow_after.status.success());
    assert!(String::from_utf8_lossy(&shadow_after.stderr).contains(&format!("shadowed `calcit.core/{helper}`")));
  }
}

#[test]
fn attached_named_constructors_preserve_unknown_macro_regions() {
  for (rule, constructor) in [
    ("named-enum-constructor-v1", "%:: Choice :none"),
    ("named-struct-constructor-v1", "%{} Person (:name |Ada) (:age 1)"),
  ] {
    let directory = TestDirectory::create();
    let snapshot = directory.path().join("calcit.cirru");
    fs::copy("tests/fixtures/deep-recursion.cirru", &snapshot).unwrap();
    assert_success(&run_calcit(&snapshot, &["query", "config"]), "inspect named constructor fixture");
    for (target, code, overwrite) in [
      ("app.main/main!", "quote $ defn main! ()\n  , &unit", true),
      ("app.main/Person", "quote $ defstruct Person (:name 'String) (:age 'Number)", false),
      (
        "app.main/Choice",
        "quote $ defenum Choice (:none) (:person 'app.main/Person)",
        false,
      ),
      ("app.main/opaque", "quote $ defmacro opaque (x)\n  , x", false),
    ] {
      let mut args = vec!["edit", "def", target, "--input-format", "cirru", "--code", code];
      if overwrite {
        args.push("--overwrite");
      }
      assert_success(&run_calcit(&snapshot, &args), "create named constructor fixture");
    }
    for (name, code) in [
      ("opaque", format!("quote $ assert= ({constructor}) $ opaque $ {constructor}")),
      (
        "quoted-data",
        format!("quote $ assert= (quote $ {constructor}) (quote $ {constructor})"),
      ),
    ] {
      assert_success(
        &run_calcit(
          &snapshot,
          &[
            "edit",
            "add-test",
            "app.main/main!",
            name,
            "--tags",
            "unit,upgrade",
            "--input-format",
            "cirru",
            "--code",
            &code,
          ],
        ),
        "attach nominal boundary assertion",
      );
    }
    let before_test = run_calcit(&snapshot, &["test", "app.main/main!", "--require-match"]);
    if rule == "named-enum-constructor-v1" {
      assert!(
        !before_test.status.success() && String::from_utf8_lossy(&before_test.stderr).contains("E_REMOVED_CORE_FUNCTION"),
        "original `%::` named boundaries must fail with E_REMOVED_CORE_FUNCTION before fix:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&before_test.stdout),
        String::from_utf8_lossy(&before_test.stderr)
      );
    } else {
      assert_success(&before_test, "original named boundaries");
    }
    let before = fs::read(&snapshot).unwrap();
    let args = [
      "fix",
      "--ns",
      "app.main",
      "--def",
      "main!",
      "--rule",
      rule,
      "--include-attached",
      "--format",
      "json",
    ];
    let preview = run_calcit(&snapshot, &args);
    assert_success(&preview, rule);
    let report: serde_json::Value = serde_json::from_slice(&preview.stdout).unwrap();
    let suggestions = report["data"]["suggestions"].as_array().unwrap();
    assert_eq!(suggestions.len(), 1, "{rule}: {report}");
    assert_eq!(suggestions[0]["path"], "tests.opaque");
    assert_eq!(suggestions[0]["applicability"], "requires-review");
    let mut apply = args.to_vec();
    apply.extend([
      "--apply",
      "--allow-no-vcs",
      "--expect-revision",
      report["revision"].as_str().unwrap(),
    ]);
    assert_success(&run_calcit(&snapshot, &apply), "retain opaque nominal region");
    assert_eq!(fs::read(&snapshot).unwrap(), before);
  }
}

#[test]
fn named_constructor_fix_migrates_qualified_quasiquote_templates() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/deep-recursion.cirru", &snapshot).unwrap();
  assert_success(&run_calcit(&snapshot, &["query", "config"]), "inspect template constructor fixture");
  for (target, code, overwrite) in [
    (
      "app.main/main!",
      "quote $ defn main! ()\n  assert= |Ada $ :name $ make-person |Ada\n  assert= (Choice :none) (make-choice)\n  let ((proto Person))\n    assert= |Cy $ :name $ make-dynamic proto |Cy\n  , &unit",
      true,
    ),
    ("app.main/Person", "quote $ defstruct Person (:name 'String) (:age 'Number)", false),
    (
      "app.main/Choice",
      "quote $ defenum Choice (:none) (:person 'app.main/Person)",
      false,
    ),
    (
      "app.main/make-person",
      "quote $ defmacro make-person (name)\n  quasiquote $ %{} app.main/Person (:name ~name)\n    :age $ ~ $ &+ 1 2",
      false,
    ),
    (
      "app.main/make-choice",
      "quote $ defmacro make-choice ()\n  quasiquote $ %:: app.main/Choice :none",
      false,
    ),
    (
      "app.main/make-local",
      "quote $ defmacro make-local (name)\n  quasiquote $ %{} Person (:name ~name) (:age 1)",
      false,
    ),
    (
      "app.main/make-dynamic",
      "quote $ defmacro make-dynamic (proto name)\n  quasiquote $ %{} ~proto (:name ~name) (:age 1)",
      false,
    ),
    (
      "app.main/quoted-template",
      "quote $ defmacro quoted-template ()\n  quote $ %{} app.main/Person (:name |Di) (:age 1)",
      false,
    ),
  ] {
    let mut args = vec!["edit", "def", target, "--input-format", "cirru", "--code", code];
    if overwrite {
      args.push("--overwrite");
    }
    assert_success(&run_calcit(&snapshot, &args), "create template constructor fixture");
  }
  let before_run = run_calcit(&snapshot, &[]);
  assert!(
    !before_run.status.success() && String::from_utf8_lossy(&before_run.stderr).contains("E_REMOVED_CORE_FUNCTION"),
    "original template `%::` must fail with E_REMOVED_CORE_FUNCTION before fix:\nstdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&before_run.stdout),
    String::from_utf8_lossy(&before_run.stderr)
  );
  let preview = |rule: &str| {
    let output = run_calcit(&snapshot, &["fix", "--ns", "app.main", "--rule", rule, "--format", "json"]);
    assert_success(&output, rule);
    parse_stdout(&output)
  };
  let suggestions_of = |report: &serde_json::Value, definition: &str| {
    report["data"]["suggestions"]
      .as_array()
      .unwrap()
      .iter()
      .filter(|suggestion| suggestion["definition"] == format!("app.main/{definition}"))
      .cloned()
      .collect::<Vec<_>>()
  };
  let apply = |rule: &str, report: &serde_json::Value| {
    let revision = report["revision"].as_str().unwrap();
    let args = [
      "fix",
      "--ns",
      "app.main",
      "--rule",
      rule,
      "--apply",
      "--allow-no-vcs",
      "--expect-revision",
      revision,
    ];
    assert_success(&run_calcit(&snapshot, &args), rule);
  };

  let report = preview("named-struct-constructor-v1");
  let person = suggestions_of(&report, "make-person");
  assert_eq!(person.len(), 1, "{report}");
  assert_eq!(person[0]["applicability"], "machine-applicable", "{report}");
  assert_eq!(person[0]["path"], "code@3.1", "{report}");
  let local = suggestions_of(&report, "make-local");
  assert_eq!(local.len(), 1, "{report}");
  assert_eq!(local[0]["applicability"], "requires-review");
  assert!(local[0]["message"].as_str().unwrap().contains("expansion site"), "{report}");
  assert!(suggestions_of(&report, "make-dynamic").is_empty(), "{report}");
  assert!(suggestions_of(&report, "quoted-template").is_empty(), "{report}");
  apply("named-struct-constructor-v1", &report);

  let report = preview("named-enum-constructor-v1");
  let choice = suggestions_of(&report, "make-choice");
  assert_eq!(choice.len(), 1, "{report}");
  assert_eq!(choice[0]["applicability"], "machine-applicable", "{report}");
  apply("named-enum-constructor-v1", &report);

  let query = |definition: &str| {
    let output = run_calcit(&snapshot, &["query", "def", &format!("app.main/{definition}"), "--format", "json"]);
    assert_success(&output, definition);
    parse_stdout(&output)["data"]["code"].to_string()
  };
  assert!(
    query("make-person").contains(r#"["quasiquote",["app.main/Person",":name","~name",":age""#),
    "{}",
    query("make-person")
  );
  assert!(
    query("make-choice").contains(r#"["quasiquote",["app.main/Choice",":none"]]"#),
    "{}",
    query("make-choice")
  );
  assert!(query("make-local").contains(r#"["%{}","Person""#), "{}", query("make-local"));
  assert!(query("make-dynamic").contains(r#"["%{}","~proto""#), "{}", query("make-dynamic"));
  assert!(
    query("quoted-template").contains(r#"["%{}","app.main/Person""#),
    "{}",
    query("quoted-template")
  );
  assert_success(&run_calcit(&snapshot, &[]), "migrated template constructors");

  let report = preview("named-struct-constructor-v1");
  let remaining = report["data"]["suggestions"].as_array().unwrap();
  assert_eq!(remaining.len(), 1, "{report}");
  assert_eq!(remaining[0]["definition"], "app.main/make-local");
}

#[test]
fn named_enum_constructor_fix_migrates_unshadowed_core_enums() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/deep-recursion.cirru", &snapshot).unwrap();
  assert_success(&run_calcit(&snapshot, &["query", "config"]), "inspect core enum fixture");
  assert_success(
    &run_calcit(&snapshot, &["config", "set", "feature-policy.dynamic", "allow"]),
    "allow open loop accumulator in constructor migration fixture",
  );
  for (target, code, overwrite) in [
    (
      "app.main/main!",
      "quote $ defn main! ()\n  assert= (Option :some 1) (wrap 1)\n  assert= 3 $ count-down 3\n  , &unit",
      true,
    ),
    ("app.main/wrap", "quote $ defn wrap (x) (%:: Option :some x)", false),
    (
      "app.main/count-down",
      "quote $ defn count-down (n)\n  loop\n      i n\n      found $ %:: Option :none\n    if (&= i 0)\n      &list:count $ [] (%:: MapEntryDecision :drop) found 1\n      recur (&- i 1) (%:: Option :some i)",
      false,
    ),
  ] {
    let mut args = vec!["edit", "def", target, "--input-format", "cirru", "--code", code];
    if overwrite {
      args.push("--overwrite");
    }
    assert_success(&run_calcit(&snapshot, &args), "create core enum fixture");
  }
  for (target, schema) in [
    ("app.main/wrap", "quote $ Fn Number (-> $ Option Number)"),
    ("app.main/count-down", "quote $ Fn Number (-> Number)"),
  ] {
    assert_success(
      &run_calcit(&snapshot, &["edit", "schema", target, "--input-format", "cirru", "--code", schema]),
      "declare core enum fixture schema",
    );
  }
  let before_run = run_calcit(&snapshot, &[]);
  assert!(
    !before_run.status.success() && String::from_utf8_lossy(&before_run.stderr).contains("E_REMOVED_CORE_FUNCTION"),
    "original core enum `%::` must fail with E_REMOVED_CORE_FUNCTION before fix:\nstdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&before_run.stdout),
    String::from_utf8_lossy(&before_run.stderr)
  );
  // A namespace definition named like a core enum shadows it, so its `%::` stays.
  assert_success(
    &run_calcit(&snapshot, &["edit", "add-ns", "app.shadow"]),
    "create shadowing namespace",
  );
  for (target, code) in [
    ("app.shadow/Option", "quote $ def Option 1"),
    ("app.shadow/shadowed", "quote $ defn shadowed () (%:: Option :none)"),
  ] {
    assert_success(
      &run_calcit(&snapshot, &["edit", "def", target, "--input-format", "cirru", "--code", code]),
      "create shadowing definition",
    );
  }
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "schema",
        "app.shadow/shadowed",
        "--input-format",
        "cirru",
        "--code",
        "quote $ Fn (-> Dynamic)",
      ],
    ),
    "declare shadowing fixture schema",
  );
  let shadow_preview = run_calcit(
    &snapshot,
    &[
      "fix",
      "--ns",
      "app.shadow",
      "--rule",
      "named-enum-constructor-v1",
      "--format",
      "json",
    ],
  );
  assert_success(&shadow_preview, "shadowed core enum preview");
  let shadow_report = parse_stdout(&shadow_preview);
  assert_eq!(shadow_report["data"]["suggestions"], serde_json::json!([]), "{shadow_report}");
  let args = ["fix", "--ns", "app.main", "--rule", "named-enum-constructor-v1", "--format", "json"];
  let preview = run_calcit(&snapshot, &args);
  assert_success(&preview, "core enum preview");
  let report = parse_stdout(&preview);
  let suggestions = report["data"]["suggestions"].as_array().unwrap();
  let applicable = |definition: &str| {
    suggestions
      .iter()
      .filter(|suggestion| {
        suggestion["definition"] == format!("app.main/{definition}") && suggestion["applicability"] == "machine-applicable"
      })
      .count()
  };
  assert_eq!(applicable("wrap"), 1, "{report}");
  assert_eq!(applicable("count-down"), 3, "{report}");

  let mut apply = args.to_vec();
  apply.extend([
    "--apply",
    "--allow-no-vcs",
    "--expect-revision",
    report["revision"].as_str().unwrap(),
  ]);
  assert_success(&run_calcit(&snapshot, &apply), "apply core enum constructors");
  let query = |definition: &str| {
    let output = run_calcit(&snapshot, &["query", "def", &format!("app.main/{definition}"), "--format", "json"]);
    assert_success(&output, definition);
    parse_stdout(&output)["data"]["code"].to_string()
  };
  assert!(query("wrap").contains(r#"["Option",":some","x"]"#), "{}", query("wrap"));
  let count_down = query("count-down");
  assert!(!count_down.contains("%::"), "{count_down}");
  assert!(count_down.contains(r#"["MapEntryDecision",":drop"]"#), "{count_down}");
  assert_success(&run_calcit(&snapshot, &[]), "migrated core enum constructors");
}

#[test]
fn attached_do_rules_preserve_root_sequence_and_macro_data() {
  for rule in ["redundant-do-v1", "single-expression-do-v1"] {
    let directory = TestDirectory::create();
    let snapshot = directory.path().join("calcit.cirru");
    fs::copy("tests/fixtures/deep-recursion.cirru", &snapshot).unwrap();
    assert_success(&run_calcit(&snapshot, &["query", "config"]), "inspect do fixture config");
    for (target, code, overwrite) in [
      ("app.main/main!", "quote $ defn main! ()\n  , &unit", true),
      ("app.main/opaque", "quote $ defmacro opaque (x)\n  , x", false),
    ] {
      let mut args = vec!["edit", "def", target, "--input-format", "cirru", "--code", code];
      if overwrite {
        args.push("--overwrite");
      }
      assert_success(&run_calcit(&snapshot, &args), "create do boundary fixture");
    }
    for (name, code) in [
      ("root-sequence", "quote $ do (assert= 1 1) (assert= 2 2)"),
      ("quoted-data", "quote $ assert= (quote $ do 1) (quote $ do 1)"),
      ("opaque", "quote $ assert= 2 $ opaque $ let ((x 1)) (do (+ x 1))"),
    ] {
      assert_success(
        &run_calcit(
          &snapshot,
          &[
            "edit",
            "add-test",
            "app.main/main!",
            name,
            "--tags",
            "unit,upgrade",
            "--input-format",
            "cirru",
            "--code",
            code,
          ],
        ),
        "attach do boundary assertion",
      );
    }
    assert_success(
      &run_calcit(&snapshot, &["test", "app.main/main!", "--require-match"]),
      "original do boundaries",
    );
    let before = fs::read(&snapshot).unwrap();
    let preview = run_calcit(
      &snapshot,
      &[
        "fix",
        "--ns",
        "app.main",
        "--def",
        "main!",
        "--rule",
        rule,
        "--include-attached",
        "--format",
        "json",
      ],
    );
    assert_success(&preview, rule);
    let report: serde_json::Value = serde_json::from_slice(&preview.stdout).unwrap();
    let suggestions = report["data"]["suggestions"].as_array().unwrap();
    assert_eq!(suggestions.len(), 1, "{rule}: {report}");
    assert_eq!(suggestions[0]["path"], "tests.opaque");
    assert_eq!(suggestions[0]["applicability"], "requires-review");
    let mut apply = vec![
      "fix",
      "--ns",
      "app.main",
      "--def",
      "main!",
      "--rule",
      rule,
      "--include-attached",
      "--apply",
      "--allow-no-vcs",
      "--expect-revision",
    ];
    apply.push(report["revision"].as_str().unwrap());
    assert_success(&run_calcit(&snapshot, &apply), "retain unproven do regions");
    assert_eq!(fs::read(&snapshot).unwrap(), before);
  }
}
