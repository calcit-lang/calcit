use super::*;

#[test]
fn literal_spread_fix_is_guarded_atomic_and_idempotent() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/fix-command.cirru", &snapshot).expect("copy fixture");
  let target = "fix-command.main/literal-spread";
  let source = "quote $ defn literal-spread () $ let\n    *counter $ ref 0\n    f $ fn (a b)\n      hint-fn $ Fn Number Number (-> Number)\n      + (* a 10) b\n  f & $ []\n    do\n      reset! *counter $ + @*counter 1\n      , @*counter\n    do\n      reset! *counter $ + @*counter 1\n      , @*counter";
  assert_success(
    &run_calcit(&snapshot, &["edit", "def", target, "--input-format", "cirru", "--code", source]),
    "add spread source",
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
        "quote $ Fn (-> Number)",
      ],
    ),
    "add spread schema",
  );
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "add-test",
        target,
        "result",
        "--tags",
        "unit",
        "--input-format",
        "cirru",
        "--code",
        "quote $ assert= 12 $ literal-spread",
      ],
    ),
    "attach semantic test",
  );
  let selector = [
    "--rule",
    "spread-call-proof-v1",
    "--ns",
    "fix-command.main",
    "--def",
    "literal-spread",
    "--format",
    "json",
  ];
  let original = fs::read(&snapshot).expect("read original");
  let preview = run_fix(&snapshot, &selector);
  assert_success(&preview, "spread preview");
  let report = parse_stdout(&preview);
  let suggestions = report["data"]["suggestions"].as_array().expect("suggestions");
  assert_eq!(suggestions.len(), 1, "{report}");
  assert_eq!(suggestions[0]["applicability"], "machine-applicable", "{report}");
  assert_eq!(fs::read(&snapshot).unwrap(), original);
  let mut stale = selector.to_vec();
  stale.extend(["--apply", "--allow-no-vcs", "--expect-revision", "stale"]);
  assert!(!run_fix(&snapshot, &stale).status.success());
  assert_eq!(fs::read(&snapshot).unwrap(), original);
  let mut apply = selector.to_vec();
  apply.extend([
    "--apply",
    "--allow-no-vcs",
    "--expect-revision",
    report["revision"].as_str().unwrap(),
  ]);
  assert_success(&run_fix(&snapshot, &apply), "apply spread");
  assert_success(
    &run_calcit(&snapshot, &["test", target, "--require-match"]),
    "replay preserved semantic test",
  );
  let applied = fs::read(&snapshot).unwrap();
  let second = run_fix(&snapshot, &selector);
  assert_success(&second, "second preview");
  assert!(parse_stdout(&second)["data"]["suggestions"].as_array().unwrap().is_empty());
  assert_eq!(fs::read(&snapshot).unwrap(), applied);
}

#[test]
fn spread_fix_never_writes_unproved_calls() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/fix-command.cirru", &snapshot).expect("copy fixture");
  let cases = [
    ("unknown-length", "(xs)", "f & xs", "(List Number)"),
    ("wrong-item", "()", "f & ([] 1 |two)", ""),
    ("wrong-length", "()", "f & ([] 1)", ""),
    ("multiple-spreads", "()", "f & ([] 1) & ([] 2)", ""),
    ("open-item", "(x)", "f & ([] 1 x)", "Dynamic"),
  ];
  for (name, parameters, call, arguments) in cases {
    let target = format!("fix-command.main/{name}");
    let source = format!(
      "quote $ defn {name} {parameters} $ let\n    f $ fn (a b)\n      hint-fn $ Fn Number Number (-> Number)\n      + a b\n  {call}"
    );
    assert_success(
      &run_calcit(&snapshot, &["edit", "def", &target, "--input-format", "cirru", "--code", &source]),
      "add review case",
    );
    let schema = format!("quote $ Fn {arguments} (-> Number)");
    assert_success(
      &run_calcit(
        &snapshot,
        &["edit", "schema", &target, "--input-format", "cirru", "--code", &schema],
      ),
      "add review schema",
    );
    let original = fs::read(&snapshot).unwrap();
    let result = run_fix(
      &snapshot,
      &[
        "--rule",
        "spread-call-proof-v1",
        "--ns",
        "fix-command.main",
        "--def",
        name,
        "--format",
        "json",
        "--apply",
        "--allow-no-vcs",
      ],
    );
    if name == "open-item" {
      // Concrete use of Dynamic is now rejected before any rewrite can be planned.
      // Keep the original no-write contract and assert the stronger source error.
      assert!(!result.status.success());
      let stderr = String::from_utf8_lossy(&result.stderr);
      assert!(stderr.contains("E_CALL_ARGUMENT_UNPROVEN"), "{stderr}");
      assert!(stderr.contains("passes open `dynamic` at argument 2"), "{stderr}");
      assert!(stderr.contains("at fix-command.main/open-item @3.2.2.2"), "{stderr}");
      assert_eq!(fs::read(&snapshot).unwrap(), original);
      let checked = run_calcit(&snapshot, &["--init-fn", &target, "--check-only"]);
      assert!(!checked.status.success());
      assert!(String::from_utf8_lossy(&checked.stderr).contains("E_CALL_ARGUMENT_UNPROVEN"));
      continue;
    }
    assert_success(&result, name);
    let report = parse_stdout(&result);
    let suggestions = report["data"]["suggestions"].as_array().unwrap();
    assert_eq!(suggestions.len(), 1, "{name}: {report}");
    assert_eq!(suggestions[0]["applicability"], "requires-review", "{name}: {report}");
    assert!(suggestions[0]["replacement"].is_null(), "{report}");
    assert_eq!(fs::read(&snapshot).unwrap(), original, "{name}");
  }
}

#[test]
fn spread_fix_preserves_rest_and_unknown_macro_boundaries() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/fix-command.cirru", &snapshot).expect("copy fixture");
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "def",
        "fix-command.main/spread-wrapper",
        "--input-format",
        "cirru",
        "--code",
        "quote $ defmacro spread-wrapper (x) x",
      ],
    ),
    "add unknown macro",
  );
  for (name, source) in [
    (
      "fixed-sum",
      "quote $ defn fixed-sum (a b)\n  hint-fn $ Fn Number Number (-> Number)\n  + a b",
    ),
    (
      "spread-syntax",
      "quote $ defmacro spread-syntax (marker literal)\n  quasiquote $ fixed-sum & ~literal",
    ),
  ] {
    assert_success(
      &run_calcit(
        &snapshot,
        &[
          "edit",
          "def",
          &format!("fix-command.main/{name}"),
          "--input-format",
          "cirru",
          "--code",
          source,
        ],
      ),
      "add macro-headed spread fixture",
    );
  }
  let cases = [
    (
      "rest-spread",
      "quote $ defn rest-spread () $ let\n    f $ fn (& xs)\n      hint-fn $ Fn & Number (-> Number)\n      , 1\n  f & $ [] 1 2",
    ),
    (
      "macro-spread",
      "quote $ defn macro-spread () $ let\n    f $ fn (a b)\n      hint-fn $ Fn Number Number (-> Number)\n      + a b\n  spread-wrapper $ f & $ [] 1 2",
    ),
    (
      "macro-headed-spread",
      "quote $ defn macro-headed-spread ()\n  spread-syntax & $ [] 1 2",
    ),
    (
      "qualified-macro-headed-spread",
      "quote $ defn qualified-macro-headed-spread ()\n  fix-command.main/spread-syntax & $ [] 1 2",
    ),
  ];
  for (name, source) in cases {
    let target = format!("fix-command.main/{name}");
    assert_success(
      &run_calcit(&snapshot, &["edit", "def", &target, "--input-format", "cirru", "--code", source]),
      "add boundary source",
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
          "quote $ Fn (-> Number)",
        ],
      ),
      "add boundary schema",
    );
    if name.ends_with("macro-headed-spread") {
      let assertion = format!("quote $ assert= 3 $ {name}");
      assert_success(
        &run_calcit(
          &snapshot,
          &[
            "edit",
            "add-test",
            &target,
            "result",
            "--tags",
            "unit",
            "--input-format",
            "cirru",
            "--code",
            &assertion,
          ],
        ),
        "attach macro syntax semantic test",
      );
      assert_success(
        &run_calcit(&snapshot, &["test", &target, "--require-match"]),
        "run original macro syntax",
      );
    }
    let before = fs::read(&snapshot).unwrap();
    let result = run_fix(
      &snapshot,
      &[
        "--rule",
        "spread-call-proof-v1",
        "--ns",
        "fix-command.main",
        "--def",
        name,
        "--format",
        "json",
        "--apply",
        "--allow-no-vcs",
      ],
    );
    assert_success(&result, name);
    let report = parse_stdout(&result);
    let suggestions = report["data"]["suggestions"].as_array().unwrap();
    if name == "rest-spread" {
      assert!(suggestions.is_empty(), "a proven rest call needs no rewrite/review: {report}");
    } else {
      assert_eq!(suggestions.len(), 1, "{name}: {report}");
      assert_eq!(suggestions[0]["applicability"], "requires-review", "{report}");
      assert!(suggestions[0]["replacement"].is_null(), "{report}");
    }
    assert_eq!(fs::read(&snapshot).unwrap(), before);
    if name.ends_with("macro-headed-spread") {
      assert_success(
        &run_calcit(&snapshot, &["test", &target, "--require-match"]),
        "replay retained macro syntax",
      );
    }
  }
}

#[test]
fn diary_core_rest_and_cancel_boundaries_have_independent_proof() {
  // CLI audit regression for Diary #69; runtime semantics remain in core :tests.
  let snapshot = Path::new("crates/calcit-core/cirru/calcit-core.cirru");
  let before = fs::read(snapshot).unwrap();
  for (rule, definition) in [
    ("callable-contract-proof-v1", "concat"),
    ("callable-contract-proof-v1", "str"),
    ("concrete-return-proof-v1", "ffi-task:cancel"),
    ("callable-contract-proof-v1", "ffi-task:cancel"),
    ("concrete-return-proof-v1", "ffi-task:cancel-with"),
    ("callable-contract-proof-v1", "ffi-task:cancel-with"),
  ] {
    let output = run_fix(
      snapshot,
      &["--rule", rule, "--ns", "calcit.core", "--def", definition, "--format", "json"],
    );
    assert_success(&output, definition);
    let report = parse_stdout(&output);
    assert!(report["diagnostics"].as_array().unwrap().is_empty(), "{definition}: {report}");
    assert!(
      report["data"]["suggestions"].as_array().unwrap().is_empty(),
      "{definition}: {report}"
    );
  }
  assert_eq!(fs::read(snapshot).unwrap(), before, "proof queries must not edit core source");
}

#[test]
fn typed_map_helpers_have_independent_key_value_and_return_proof() {
  // CLI protocol coverage; ordinary callback/effect semantics remain in core :tests.
  let snapshot = Path::new("crates/calcit-core/cirru/calcit-core.cirru");
  let before = fs::read(snapshot).unwrap();
  for definition in ["map-list-kv", "filter-map-kv", "&map:filter-kv", "map-entries"] {
    for rule in ["callable-contract-proof-v1", "concrete-return-proof-v1"] {
      let output = run_fix(
        snapshot,
        &["--rule", rule, "--ns", "calcit.core", "--def", definition, "--format", "json"],
      );
      assert_success(&output, definition);
      let report = parse_stdout(&output);
      assert!(report["diagnostics"].as_array().unwrap().is_empty(), "{definition}: {report}");
      assert!(
        report["data"]["suggestions"].as_array().unwrap().is_empty(),
        "{definition}: {report}"
      );
      assert_eq!(fs::read(snapshot).unwrap(), before, "a proof audit must not change source");
    }
  }
}

#[test]
fn typed_rest_spread_is_already_valid_and_remains_unmodified() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/typed-rest-spread.cirru", &snapshot).expect("copy fixture");
  let target = "fix-command.main/typed-rest-forward";
  let before = fs::read(&snapshot).unwrap();
  for _ in 0..2 {
    let result = run_fix(
      &snapshot,
      &[
        "--rule",
        "spread-call-proof-v1",
        "--ns",
        "fix-command.main",
        "--def",
        "typed-rest-forward",
        "--format",
        "json",
        "--apply",
        "--allow-no-vcs",
      ],
    );
    assert_success(&result, "typed rest is not a migration candidate");
    let report = parse_stdout(&result);
    assert!(report["data"]["suggestions"].as_array().unwrap().is_empty(), "{report}");
    assert_eq!(
      fs::read(&snapshot).unwrap(),
      before,
      "do not expand or replace the variable-length call"
    );
  }
  assert_success(
    &run_calcit(&snapshot, &["test", target, "--require-match"]),
    "run attached rest semantics",
  );
  for (name, input, call) in [
    ("wrong-rest", "(List String)", "sink |numbers & xs"),
    ("wrong-fixed", "(List Number)", "sink 1 & xs"),
    ("wrong-explicit-rest", "(List Number)", "sink |numbers |bad & xs"),
    ("wrong-prefixed-rest", "(List String)", "sink |numbers 1 & xs"),
    ("open-prefixed-rest", "(List Dynamic)", "sink |numbers 1 & xs"),
    ("open-rest", "Dynamic", "sink |numbers & xs"),
    ("missing-fixed", "(List Number)", "sink & xs"),
  ] {
    let target = format!("fix-command.main/{name}");
    let source = format!(
      "quote $ defn {name} (xs)\n  let\n      sink $ fn (label & values)\n        hint-fn $ Fn String & Number (-> Number)\n        values .len\n    {call}"
    );
    assert_success(
      &run_calcit(&snapshot, &["edit", "def", &target, "--input-format", "cirru", "--code", &source]),
      "add unproved rest boundary",
    );
    let schema = format!("quote $ Fn {input} (-> Number)");
    assert_success(
      &run_calcit(
        &snapshot,
        &["edit", "schema", &target, "--input-format", "cirru", "--code", &schema],
      ),
      "add unproved rest schema",
    );
    let before = fs::read(&snapshot).unwrap();
    let result = run_fix(
      &snapshot,
      &[
        "--rule",
        "spread-call-proof-v1",
        "--ns",
        "fix-command.main",
        "--def",
        name,
        "--format",
        "json",
      ],
    );
    if name.starts_with("open-") {
      assert!(!result.status.success());
      let stderr = String::from_utf8_lossy(&result.stderr);
      assert!(stderr.contains("E_CALL_ARGUMENT_UNPROVEN"), "{stderr}");
      let coord = if name == "open-prefixed-rest" { "3.2.4" } else { "3.2.3" };
      assert!(stderr.contains(&format!("at {target} @{coord}")), "{stderr}");
      assert!(stderr.contains("no proof for concrete parameter `list<:number>`"), "{stderr}");
      assert_eq!(fs::read(&snapshot).unwrap(), before);
      let checked = run_calcit(&snapshot, &["--init-fn", &target, "--check-only"]);
      assert!(!checked.status.success());
      assert!(String::from_utf8_lossy(&checked.stderr).contains("E_CALL_ARGUMENT_UNPROVEN"));
      continue;
    }
    assert_success(&result, "retain the rest call for review");
    let report = parse_stdout(&result);
    let suggestions = report["data"]["suggestions"].as_array().unwrap();
    assert_eq!(suggestions.len(), 1, "{name}: {report}");
    assert_eq!(suggestions[0]["applicability"], "requires-review", "{report}");
    assert!(suggestions[0]["replacement"].is_null());
    assert_eq!(fs::read(&snapshot).unwrap(), before);
  }
}

#[test]
fn selected_trait_rest_contract_survives_explicit_spread() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("calcit/test-traits.cirru", &snapshot).expect("copy trait fixture");
  for rule in ["callable-contract-proof-v1", "concrete-return-proof-v1", "spread-call-proof-v1"] {
    let result = run_fix(
      &snapshot,
      &[
        "--rule",
        rule,
        "--ns",
        "test-traits.main",
        "--def",
        "explicit-rest-sum",
        "--format",
        "json",
      ],
    );
    assert_success(&result, "selected method arguments and result remain proven");
    let report = parse_stdout(&result);
    assert!(report["diagnostics"].as_array().unwrap().is_empty(), "{report}");
    if rule == "spread-call-proof-v1" {
      // The explicit primitive still lacks a unique source-call mapping;
      // a successful type proof must not fabricate source rewrite identity.
      let suggestions = report["data"]["suggestions"].as_array().unwrap();
      assert_eq!(suggestions.len(), 1, "{report}");
      assert_eq!(suggestions[0]["applicability"], "requires-review", "{report}");
      assert!(suggestions[0]["replacement"].is_null(), "{report}");
    } else {
      assert!(report["data"]["suggestions"].as_array().unwrap().is_empty(), "{report}");
    }
  }
  for (name, call, element, diagnostic) in [
    (
      "wrong-explicit-rest",
      "&trait-call RestBoxOps :sum box |numbers & items",
      "String",
      "E_METHOD_ARG_TYPE_MISMATCH",
    ),
    (
      "wrong-method-rest",
      ".sum box |numbers & items",
      "String",
      "E_METHOD_ARG_TYPE_MISMATCH",
    ),
    (
      "wrong-explicit-prefix",
      "&trait-call RestBoxOps :sum box 1 & items",
      "Number",
      "E_METHOD_ARG_TYPE_MISMATCH",
    ),
    (
      "unproven-method-spread",
      "&trait-call RestBoxOps :sum box |numbers & items & items",
      "Number",
      "E_CALL_ARGUMENT_UNPROVEN",
    ),
    (
      "missing-method-prefix",
      "&trait-call RestBoxOps :sum box",
      "Number",
      "E_TRAIT_CALL_ARITY",
    ),
  ] {
    let target = format!("test-traits.main/{name}");
    let ops = serde_json::json!([
      [
        "edit",
        "def",
        target,
        "--input-format",
        "cirru",
        "--code",
        format!("quote $ defn {name} (box items) ({call})")
      ],
      [
        "edit",
        "schema",
        target,
        "--input-format",
        "cirru",
        "--code",
        format!("quote $ Fn test-traits.main/RestBox (List {element}) (-> Number)")
      ]
    ])
    .to_string();
    let preview = run_calcit(&snapshot, &["edit", "transaction", "--code", &ops, "--dry-run", "--format", "json"]);
    assert_success(&preview, "preview rejected trait call fixture");
    let revision = parse_stdout(&preview)["scoped_revision"].as_str().unwrap().to_owned();
    assert_success(
      &run_calcit(&snapshot, &["edit", "transaction", "--code", &ops, "--expect-revision", &revision]),
      "add rejected trait call fixture",
    );
    let before = fs::read(&snapshot).unwrap();
    let checked = run_calcit(&snapshot, &["--init-fn", &target, "--check-only"]);
    assert!(!checked.status.success(), "{name} must fail before runtime");
    let stderr = String::from_utf8_lossy(&checked.stderr);
    assert!(stderr.contains(diagnostic), "{name}: {stderr}");
    assert!(stderr.contains(&target), "{stderr}");
    assert!(
      !stderr.contains("E_TRAIT_CALL_IMPL_MISSING"),
      "type errors are not missing implementations: {stderr}"
    );
    assert_eq!(fs::read(&snapshot).unwrap(), before);
  }
}

#[test]
fn registered_variadic_ffi_spread_is_already_valid_and_unproven_forms_remain_reviewable() {
  // `&call-dylib-edn` is a registered native proc: arity 2.. with no element
  // contract, so the fixed-arity call needs no item proof and neither does a
  // List spread after both fixed arguments. Nothing is loaded at plan time.
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/typed-rest-spread.cirru", &snapshot).expect("copy fixture");
  let define = |name: &str, code: &str, schema: Option<&str>| {
    let target = format!("fix-command.main/{name}");
    assert_success(
      &run_calcit(&snapshot, &["edit", "def", &target, "--input-format", "cirru", "--code", code]),
      "add registered spread definition",
    );
    if let Some(schema) = schema {
      assert_success(
        &run_calcit(&snapshot, &["edit", "schema", &target, "--input-format", "cirru", "--code", schema]),
        "add registered spread schema",
      );
    }
  };
  let rest_strings = "quote $ Fn & String (-> Dynamic)";
  define("pass-through", "quote $ defmacro pass-through (raw)\n  quasiquote ~raw", None);
  define("twice", "quote $ defmacro twice (raw)\n  quasiquote $ [] ~raw ~raw", None);
  define(
    "native-join",
    "quote $ defn native-join (& xs)\n  &call-dylib-edn |lib |join & xs",
    Some(rest_strings),
  );
  define(
    "wrapped-native-join",
    "quote $ defn wrapped-native-join (& xs)\n  pass-through $ &call-dylib-edn |lib |join & xs",
    Some(rest_strings),
  );
  for name in ["native-join", "wrapped-native-join"] {
    let before = fs::read(&snapshot).unwrap();
    let result = run_fix(
      &snapshot,
      &[
        "--rule",
        "spread-call-proof-v1",
        "--ns",
        "fix-command.main",
        "--def",
        name,
        "--format",
        "json",
        "--apply",
        "--allow-no-vcs",
      ],
    );
    assert_success(&result, "registered variadic spread is not a migration candidate");
    let report = parse_stdout(&result);
    assert!(report["data"]["suggestions"].as_array().unwrap().is_empty(), "{name}: {report}");
    assert_eq!(fs::read(&snapshot).unwrap(), before, "{name}: keep the variable-length call");
  }
  for (name, code, schema) in [
    (
      "missing-fixed-native",
      "quote $ defn missing-fixed-native (& xs)\n  &call-dylib-edn |lib & xs",
      rest_strings,
    ),
    (
      "open-operand-native",
      "quote $ defn open-operand-native (x)\n  &call-dylib-edn |lib |join & x",
      "quote $ Fn Dynamic (-> Dynamic)",
    ),
    (
      "duplicated-native",
      "quote $ defn duplicated-native (& xs)\n  twice $ &call-dylib-edn |lib |join & xs",
      "quote $ Fn & String (-> $ List Dynamic)",
    ),
  ] {
    define(name, code, Some(schema));
    let before = fs::read(&snapshot).unwrap();
    let result = run_fix(
      &snapshot,
      &[
        "--rule",
        "spread-call-proof-v1",
        "--ns",
        "fix-command.main",
        "--def",
        name,
        "--format",
        "json",
      ],
    );
    assert_success(&result, "retain the unproven registered spread for review");
    let report = parse_stdout(&result);
    let suggestions = report["data"]["suggestions"].as_array().unwrap();
    assert_eq!(suggestions.len(), 1, "{name}: {report}");
    assert_eq!(suggestions[0]["applicability"], "requires-review", "{name}: {report}");
    assert!(suggestions[0]["replacement"].is_null());
    assert_eq!(fs::read(&snapshot).unwrap(), before);
  }
}
