use super::*;

#[test]
fn nominal_write_proof_checks_method_value_without_rewriting_source() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/fix-command.cirru", &snapshot).unwrap();
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "def",
        "fix-command.main/WriteState",
        "--input-format",
        "cirru",
        "--code",
        "quote $ defstruct WriteState (:count 'Number) (:payload 'Dynamic)",
      ],
    ),
    "create nominal state",
  );
  for (name, input, body) in [
    ("write-known", "Number", "state .assoc :count incoming"),
    ("write-storage", "Dynamic", "state .assoc :payload incoming"),
    ("write-open", "Dynamic", "state .assoc :count incoming"),
    ("write-prefix", "Dynamic", ".assoc state :count incoming"),
    ("write-wrong", "String", "state .assoc :count incoming"),
    ("write-missing", "Number", "state .assoc :missing incoming"),
  ] {
    let target = format!("fix-command.main/{name}");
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
          &format!("quote $ defn {name} (state incoming)\n  {body}"),
        ],
      ),
      "create method write",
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
          &format!("quote $ Fn WriteState {input} (-> WriteState)"),
        ],
      ),
      "declare method contract",
    );
  }
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "add-test",
        "fix-command.main/write-known",
        "retains-nominal-value",
        "--tags",
        "unit",
        "--input-format",
        "cirru",
        "--code",
        "quote $ assert= 2 $ :count $ write-known (WriteState :count 1 :payload nil) 2",
      ],
    ),
    "attach method semantics",
  );
  assert_success(
    &run_calcit(&snapshot, &["test", "fix-command.main/write-known", "--require-match"]),
    "run method semantics",
  );
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "add-test",
        "fix-command.main/write-storage",
        "preserves-open-storage",
        "--tags",
        "unit",
        "--input-format",
        "cirru",
        "--code",
        "quote $ assert= ([] 1 2) $ :payload $ write-storage (WriteState :count 1 :payload nil) ([] 1 2)",
      ],
    ),
    "attach explicitly open storage semantics",
  );
  assert_success(
    &run_calcit(&snapshot, &["test", "fix-command.main/write-storage", "--require-match"]),
    "run explicitly open storage semantics",
  );
  let original = fs::read(&snapshot).unwrap();
  for name in ["write-known", "write-storage", "write-open", "write-prefix"] {
    let output = run_fix(
      &snapshot,
      &[
        "--rule",
        "nominal-write-proof-v1",
        "--ns",
        "fix-command.main",
        "--def",
        name,
        "--format",
        "json",
      ],
    );
    let report = parse_stdout(&output);
    let suggestions = report["data"]["suggestions"].as_array().unwrap();
    if matches!(name, "write-known" | "write-storage") {
      assert_success(&output, "accept proven nominal write");
      assert!(suggestions.is_empty());
    } else {
      assert!(!output.status.success());
      assert_eq!(suggestions.len(), 1);
      assert_eq!(suggestions[0]["diagnostic_code"], "E_CALL_ARGUMENT_UNPROVEN");
      assert_eq!(suggestions[0]["path"], "code@3.3");
      assert!(suggestions[0]["replacement"].is_null());
      assert_eq!(suggestions[0]["applicability"], "requires-review");
      assert!(
        suggestions[0]["origin_chain"][0]["diagnostic"]["hint"]
          .as_str()
          .unwrap()
          .contains(":count")
      );
      let edn = run_fix(
        &snapshot,
        &[
          "--rule",
          "nominal-write-proof-v1",
          "--ns",
          "fix-command.main",
          "--def",
          name,
          "--format",
          "edn",
        ],
      );
      assert!(!edn.status.success());
      cirru_edn::parse(&String::from_utf8_lossy(&edn.stdout)).expect("one native nominal-write report");
      let applied = run_fix(
        &snapshot,
        &[
          "--rule",
          "nominal-write-proof-v1",
          "--ns",
          "fix-command.main",
          "--def",
          name,
          "--apply",
          "--format",
          "json",
        ],
      );
      assert!(!applied.status.success());
      assert!(parse_stdout(&applied)["data"]["suggestions"][0]["replacement"].is_null());
    }
    assert_eq!(fs::read(&snapshot).unwrap(), original);
  }
  for name in ["write-wrong", "write-missing"] {
    let output = run_fix(
      &snapshot,
      &[
        "--rule",
        "nominal-write-proof-v1",
        "--ns",
        "fix-command.main",
        "--def",
        name,
        "--format",
        "edn",
      ],
    );
    assert!(!output.status.success());
    assert!(
      String::from_utf8_lossy(&output.stderr).contains("E_CALL_ARGUMENT_MISMATCH"),
      "{}",
      String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(fs::read(&snapshot).unwrap(), original);
  }
}

#[test]
fn callable_contract_proof_preserves_open_storage_and_reviews_concrete_use() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/fix-command.cirru", &snapshot).unwrap();
  let callback = "(Fn Number (-> Number))";
  let rest_callback = "(Fn Number & Number (-> Number))";
  let feature_callback = "(Fn Number (-> Number) (:features :js-ffi))";
  let async_callback = "(Fn Number (-> Number) (:async))";
  for (name, argument, returns, body) in [
    ("consume", callback, "Number", "callback 1"),
    ("erased", "Fn", "Number", "consume callback"),
    ("open-input", "Dynamic", "Number", "consume callback"),
    ("closed", callback, "Number", "consume callback"),
    ("generic-closed", callback, "Number", "generic-consume 1 callback"),
    ("generic-erased", "Fn", "Number", "generic-consume 1 callback"),
    (
      "generic-nested",
      "Fn",
      "Number",
      "(if true generic-consume generic-consume) 1 (fn (n) (&+ n 1))",
    ),
    (
      "generic-inline",
      "Fn",
      "Number",
      "let ((apply-one generic-consume)) (apply-one 1 (fn (n) (&+ n 1)))",
    ),
    ("storage", "Fn", "Fn", ", callback"),
    (
      "watch-context",
      "Fn",
      "Number",
      "let ((watched (ref 1)) (observed (ref 0))) (add-watch! watched :proof (fn (current previous) (reset! observed (&+ current previous)) &unit)) (reset! watched 2) (remove-watch! watched :proof) (deref observed)",
    ),
    (
      "owned-feature",
      "Fn",
      "Number",
      "consume-feature (fn (n) (hint-fn (Fn Number (-> Number) (:features :js-ffi))) (unsafe-coerce n 'Number))",
    ),
    ("consume-async", async_callback, "Number", ", 1"),
    ("erased-async", "Fn", "Number", "consume-async callback"),
    ("sync-for-async", "Fn", "Number", "consume-async (fn (n) (&+ n 1))"),
    ("consume-rest", rest_callback, "Number", "callback 1 2"),
    ("erased-rest", "Fn", "Number", "consume-rest callback"),
    ("closed-rest", rest_callback, "Number", "consume-rest callback"),
    ("consume-feature", feature_callback, "Number", "callback 1"),
    ("erased-feature", "Fn", "Number", "consume-feature callback"),
    ("closed-feature", feature_callback, "Number", "consume-feature callback"),
    ("wrong-signature", "(Fn String (-> String))", "Number", "consume callback"),
    ("unknown-invocation", "Fn", "Number", "callback 1"),
    ("foreign-owner", "Fn", "Number", "erased callback"),
    ("unscoped", "Fn", "Number", "unsafe-coerce callback 'Number"),
    (
      "borrowed-feature",
      "Fn",
      "Number",
      "consume-feature (fn (n) (unsafe-coerce n 'Number))",
    ),
  ] {
    let target = format!("fix-command.main/{name}");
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
          &format!("quote $ defn {name} (callback)\n  {body}"),
        ],
      ),
      "install callable source",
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
          &format!("quote $ Fn {argument} (-> {returns})"),
        ],
      ),
      "declare callable contract",
    );
  }
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "def",
        "fix-command.main/generic-consume",
        "--input-format",
        "cirru",
        "--code",
        "quote $ defn generic-consume (value callback)\n  callback value",
      ],
    ),
    "install generic callable source",
  );
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "schema",
        "fix-command.main/generic-consume",
        "--input-format",
        "cirru",
        "--code",
        "quote $ Fn T (Fn T (-> T)) (-> T) (:generics T)",
      ],
    ),
    "declare generic callable contract",
  );
  for (name, code) in [
    ("closed", "quote $ assert= 2 $ closed $ fn (n) (&+ n 1)"),
    ("storage", "quote $ assert= true $ fn? $ storage $ fn (n) (&+ n 1)"),
    ("watch-context", "quote $ assert= 3 $ watch-context $ fn (n) (&+ n 1)"),
    ("generic-closed", "quote $ assert= 2 $ generic-closed $ fn (n) (&+ n 1)"),
    ("generic-inline", "quote $ assert= 2 $ generic-inline $ fn (n) (&+ n 1)"),
    ("generic-nested", "quote $ assert= 2 $ generic-nested $ fn (n) (&+ n 1)"),
  ] {
    let target = format!("fix-command.main/{name}");
    assert_success(
      &run_calcit(
        &snapshot,
        &[
          "edit",
          "add-test",
          &target,
          "callable-contract",
          "--tags",
          "unit",
          "--input-format",
          "cirru",
          "--code",
          code,
        ],
      ),
      "attach callable semantics",
    );
    assert_success(
      &run_calcit(&snapshot, &["test", &target, "--require-match"]),
      "replay callable definition tests",
    );
  }
  let original = fs::read(&snapshot).unwrap();
  for (name, rejected) in [
    ("erased", true),
    ("open-input", true),
    ("closed", false),
    ("storage", false),
    ("erased-rest", true),
    ("closed-rest", false),
    ("erased-feature", true),
    ("closed-feature", false),
    ("owned-feature", false),
    ("watch-context", false),
    ("generic-closed", false),
    ("generic-inline", false),
    ("generic-nested", false),
    ("generic-erased", true),
    ("erased-async", true),
  ] {
    let selectors = [
      "--rule",
      "callable-contract-proof-v1",
      "--ns",
      "fix-command.main",
      "--def",
      name,
      "--format",
      "json",
    ];
    let output = run_fix(&snapshot, &selectors);
    assert_eq!(output.status.success(), !rejected, "{}", String::from_utf8_lossy(&output.stderr));
    let report = parse_stdout(&output);
    let suggestions = report["data"]["suggestions"].as_array().unwrap();
    assert_eq!(suggestions.len(), usize::from(rejected));
    if rejected {
      let suggestion = &suggestions[0];
      assert_eq!(suggestion["diagnostic_code"], "E_CALL_ARGUMENT_UNPROVEN");
      assert_eq!(suggestion["applicability"], "requires-review");
      assert!(suggestion["replacement"].is_null());
      assert_eq!(suggestion["path"], if name == "generic-erased" { "code@3.2" } else { "code@3.1" });
      assert!(
        suggestion["message"]
          .as_str()
          .unwrap()
          .contains(if name == "generic-erased" { "-> 'T" } else { "-> :number" }),
        "{suggestion}"
      );
      let hint = suggestion["origin_chain"][0]["diagnostic"]["hint"].as_str().unwrap();
      assert!(hint.contains(if name == "erased-rest" { "rest: :number" } else { "rest: none" }));
      assert!(
        hint.contains(if name == "erased-feature" {
          "declared features: [js-ffi]"
        } else {
          "declared features: []"
        }),
        "{name}: {hint}"
      );
      assert!(hint.contains("not just fn?"));
      assert!(!hint.contains("$async-invocation"));
      if name == "erased-async" {
        assert!(hint.contains("async fn(:number) -> :number"));
      }
      let applied = run_fix(&snapshot, &[selectors.as_slice(), &["--apply"]].concat());
      assert!(!applied.status.success(), "unknown callback must never acquire a guessed schema");
      let mut edn_selectors = selectors;
      edn_selectors[7] = "edn";
      let edn = run_fix(&snapshot, &edn_selectors);
      assert!(!edn.status.success());
      cirru_edn::parse(&String::from_utf8_lossy(&edn.stdout)).expect("one native EDN review document");
    }
    assert_eq!(fs::read(&snapshot).unwrap(), original, "proof audit must preserve source bytes");
  }
  for (name, expected_error) in [
    ("wrong-signature", "E_CALL_ARGUMENT_MISMATCH"),
    ("unknown-invocation", "E_FN_RETURN_UNPROVEN"),
    ("foreign-owner", "outside the selected project scope"),
    ("unscoped", "E_UNSCOPED_UNSAFE_COERCE"),
    ("borrowed-feature", "E_UNSCOPED_UNSAFE_COERCE"),
    ("sync-for-async", "E_CALL_ARGUMENT_MISMATCH"),
  ] {
    let output = run_fix(
      &snapshot,
      &[
        "--rule",
        "callable-contract-proof-v1",
        "--ns",
        "fix-command.main",
        "--def",
        name,
        "--apply",
        "--format",
        "edn",
      ],
    );
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains(expected_error), "{name}: {stderr}");
    assert_eq!(fs::read(&snapshot).unwrap(), original, "a failed boundary audit must not write");
  }
}

#[test]
fn strict_workflow_reports_every_proof_error_in_a_definition() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/fix-command.cirru", &snapshot).unwrap();
  for (name, args, body, schema) in [
    (
      "consume",
      "callback",
      "callback 1",
      "quote $ Fn (Fn Number (-> Number)) (-> Number)",
    ),
    (
      "multi",
      "a b c",
      "&+ (consume a) (&+ (consume b) (consume c))",
      "quote $ Fn Fn Fn Fn (-> Number)",
    ),
  ] {
    let target = format!("fix-command.main/{name}");
    let code = format!("quote $ defn {name} ({args}) ({body})");
    assert_success(
      &run_calcit(&snapshot, &["edit", "def", &target, "--input-format", "cirru", "--code", &code]),
      "install proof source",
    );
    assert_success(
      &run_calcit(&snapshot, &["edit", "schema", &target, "--input-format", "cirru", "--code", schema]),
      "declare proof contract",
    );
  }
  let single = run_fix(
    &snapshot,
    &[
      "--rule",
      "callable-contract-proof-v1",
      "--ns",
      "fix-command.main",
      "--def",
      "multi",
      "--format",
      "json",
    ],
  );
  let single = parse_stdout(&single);
  assert_eq!(
    single["diagnostics"].as_array().unwrap().len(),
    1,
    "a single-rule review fails fast: {single}"
  );
  let review = run_fix(&snapshot, &["--workflow", "strict", "--verify", "--format", "json"]);
  assert!(!review.status.success(), "unproven calls must still fail the workflow");
  let report = parse_stdout(&review);
  let coords = report["diagnostics"]
    .as_array()
    .unwrap()
    .iter()
    .filter(|diagnostic| diagnostic["definition"] == "fix-command.main/multi")
    .map(|diagnostic| {
      assert_eq!(diagnostic["code"], "E_CALL_ARGUMENT_UNPROVEN", "{report}");
      diagnostic["location"]["coord"].clone()
    })
    .collect::<Vec<_>>();
  // Each independent call site is reported once, in source order.
  assert_eq!(
    coords,
    vec![
      serde_json::json!([3, 1, 1]),
      serde_json::json!([3, 2, 1, 1]),
      serde_json::json!([3, 2, 2, 1])
    ],
    "{report}"
  );
  let suggestions = report["data"]["suggestions"].as_array().unwrap();
  let multi = suggestions
    .iter()
    .filter(|suggestion| suggestion["definition"] == "fix-command.main/multi");
  assert_eq!(multi.count(), 3, "{report}");
}

#[test]
fn concrete_return_proof_navigates_the_implementation_without_writing() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/fix-command.cirru", &snapshot).expect("copy return proof fixture");
  assert_success(
    &run_calcit(&snapshot, &["edit", "add-ns", "fix-command.returns"]),
    "add return proof owners",
  );
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "def",
        "fix-command.returns/sink",
        "--input-format",
        "cirru",
        "--code",
        "quote $ defn sink (n) , n",
      ],
    ),
    "add closed sink implementation",
  );
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "schema",
        "fix-command.returns/sink",
        "--input-format",
        "cirru",
        "--code",
        "quote $ Fn Number (-> Number)",
      ],
    ),
    "declare closed sink",
  );
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "def",
        "fix-command.returns/rest-sink",
        "--input-format",
        "cirru",
        "--code",
        "quote $ defn rest-sink (x & items)\n  , x",
      ],
    ),
    "add rest sink",
  );
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "schema",
        "fix-command.returns/rest-sink",
        "--input-format",
        "cirru",
        "--code",
        "quote $ Fn Number & Number (-> Number)",
      ],
    ),
    "declare closed rest sink",
  );
  for (name, code, schema) in [
    (
      "identity-list",
      "quote $ defn identity-list (xs)\n  , xs",
      "quote $ Fn (List T) (-> $ List T) (:generics T)",
    ),
    (
      "choose-first",
      "quote $ defn choose-first (x y)\n  , x",
      "quote $ Fn T T (-> T) (:generics T)",
    ),
    (
      "choose-map",
      "quote $ defn choose-map (left right) right",
      "quote $ Fn (Map Tag T) (Map Tag T) (-> $ Map Tag T) (:generics T)",
    ),
  ] {
    let target = format!("fix-command.returns/{name}");
    assert_success(
      &run_calcit(&snapshot, &["edit", "def", &target, "--input-format", "cirru", "--code", code]),
      "add generic helper",
    );
    assert_success(
      &run_calcit(&snapshot, &["edit", "schema", &target, "--input-format", "cirru", "--code", schema]),
      "declare generic helper",
    );
  }
  for (name, argument, returns, body, rejected) in [
    // Rejection and query evidence are CLI boundaries; value semantics are
    // replayed by the shared Calcit definition tests rather than duplicated here.
    (
      "late-open-map-call",
      "Map Tag Dynamic",
      "Bool",
      ".unwrap-or (get (merge ({} (:done? false)) x) :time) false",
      true,
    ),
    (
      "early-open-map-call",
      "Map Tag Dynamic",
      "Bool",
      ".unwrap-or (get (merge x ({} (:done? false))) :time) false",
      true,
    ),
    (
      "late-open-map-helper",
      "Map Tag Dynamic",
      "Bool",
      ".unwrap-or (get (choose-map ({} (:done? false)) x) :time) false",
      true,
    ),
    (
      "early-open-map-helper",
      "Map Tag Dynamic",
      "Bool",
      ".unwrap-or (get (choose-map x ({} (:done? false))) :time) false",
      true,
    ),
    (
      "open-map-call-storage",
      "Map Tag Dynamic",
      "Map Tag Dynamic",
      "merge ({} (:done? false)) x",
      false,
    ),
    (
      "open-map-helper-storage",
      "Map Tag Dynamic",
      "Map Tag Dynamic",
      "choose-map ({} (:done? false)) x",
      false,
    ),
    (
      "open-map-method-storage",
      "Map Tag Dynamic",
      "Map Tag Dynamic",
      ".merge ({} (:done? false)) x",
      false,
    ),
    ("closed", "Number", "Number", ", x", false),
    ("closed-tail", "Number", "Number", "if (&< x 1) 0 (recur (&- x 1))", false),
    (
      "closed-tail-let",
      "Number",
      "Number",
      "let ((next (&- x 1))) (if (&< x 1) 0 (recur next))",
      false,
    ),
    (
      "closed-tail-do",
      "Number",
      "Number",
      "if (&< x 1) 0 (do (&+ x 0) (recur (&- x 1)))",
      false,
    ),
    ("recursive-only", "Number", "Number", "recur x", true),
    (
      "nested-tail-owner",
      "Number",
      "Number",
      "if (&< x 1) 0 (let ((step (fn (y) (recur x)))) (step x))",
      true,
    ),
    ("wrong-tail-arity", "Number", "Number", "if (&< x 1) 0 (recur x x)", true),
    ("wrong-tail-argument", "Number", "Number", "if (&< x 1) 0 (recur |invalid)", true),
    ("open-tail-result", "Dynamic", "Number", "if true x (recur x)", true),
    ("generic", "T", "T", ", x", false),
    ("generic-tail", "T", "T", "if (identical? x x) x (recur x)", false),
    ("changed-generic-tail", "T", "T", "if (identical? x x) x (recur |invalid)", true),
    ("nested-generic-call", "List (List T)", "List (List T)", "identity-list x", false),
    ("rigid-generic-call", "T", "T", "choose-first x |invalid", true),
    ("late-open-generic-call", "Dynamic", "Number", "choose-first 1 x", true),
    ("early-open-generic-call", "Dynamic", "Number", "choose-first x 1", true),
    ("open-storage", "Dynamic", "Dynamic", ", x", false),
    ("open-result", "Dynamic", "Number", ", x", true),
    ("wrapped-result", "Dynamic", "Number", "open-result x", true),
    ("closed-call", "Number", "Number", "sink x", false),
    ("open-call", "Dynamic", "Number", "sink x", true),
    ("local-call", "Dynamic", "Number", "let ((f sink)) (f x)", true),
    ("proc-call", "Dynamic", "Number", "&+ x 1", true),
    ("method-call", "Dynamic", "Number", ".rem 3 x", true),
    ("postfix-call", "Dynamic", "Number", "3 .rem x", true),
    ("closed-method-call", "Number", "Number", ".rem 3 x", false),
    ("closed-postfix-call", "Number", "Number", "3 .rem x", false),
    ("cond-call", "Bool", "Number", "cond (x 1) (true 2)", false),
    ("spread-call", "Dynamic", "Number", "sink & ([] x)", true),
    ("closed-spread-call", "Number", "Number", "sink & ([] x)", false),
    ("unknown-spread-call", "Dynamic", "Number", "sink & x", true),
    ("typed-rest-spread", "List Number", "Number", "rest-sink 1 & x", false),
    ("prefixed-rest-spread", "List Number", "Number", "rest-sink 1 2 3 & x", false),
    ("wrong-rest-spread", "List String", "Number", "rest-sink 1 & x", true),
    ("open-rest-spread", "List Dynamic", "Number", "rest-sink 1 & x", true),
    ("unknown-rest-spread", "Dynamic", "Number", "rest-sink 1 & x", true),
    ("missing-fixed-rest-spread", "List Number", "Number", "rest-sink & x", true),
    ("typed-fixed-spread", "List Number", "Number", "sink & x", true),
    ("local-spread-call", "Dynamic", "Number", "let ((f sink)) (f & ([] x))", true),
    ("proc-spread-call", "Dynamic", "Number", "&+ 1 & ([] x)", true),
    ("core-spread-call", "Dynamic", "Number", "&call-spread sink & ([] x)", true),
    ("closed-core-spread-call", "Number", "Number", "&call-spread sink & ([] x)", false),
    (
      "checked-call",
      "Dynamic",
      "Number",
      "match (try-decode-map-as x 'Number)\n    (:ok n) (sink n)\n    (:err reason) (raise reason)",
      false,
    ),
  ] {
    let target = format!("fix-command.returns/{name}");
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
          &format!("quote $ defn {name} (x)\n  {body}"),
        ],
      ),
      "add return implementation",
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
          &format!(
            "quote $ Fn {} (-> {}){}",
            if argument.contains(' ') {
              format!("({argument})")
            } else {
              argument.to_owned()
            },
            if returns.contains(' ') {
              format!("({returns})")
            } else {
              returns.to_owned()
            },
            if argument == "T" || argument.split_whitespace().any(|item| item.trim_matches(['(', ')']) == "T") {
              " (:generics T)"
            } else {
              ""
            }
          ),
        ],
      ),
      "declare return contract",
    );
    let original = fs::read(&snapshot).unwrap();
    let selectors = [
      "--rule",
      "concrete-return-proof-v1",
      "--ns",
      "fix-command.returns",
      "--format",
      "json",
    ];
    let output = run_fix(&snapshot, &[selectors.as_slice(), &["--def", name]].concat());
    assert_eq!(
      output.status.success(),
      !rejected,
      "{name}: {}\n{}",
      String::from_utf8_lossy(&output.stderr),
      String::from_utf8_lossy(&output.stdout)
    );
    if name == "wrong-rest-spread" {
      // A definite contradiction is a hard compiler error, not a migration suggestion.
      let stderr = String::from_utf8_lossy(&output.stderr);
      assert!(stderr.contains("E_CALL_ARGUMENT_MISMATCH"), "{stderr}");
      assert!(stderr.contains("wrong-rest-spread @3.3"), "{stderr}");
      assert!(output.stdout.is_empty());
      assert_eq!(fs::read(&snapshot).unwrap(), original);
      continue;
    }
    let report = if name == "wrapped-result" {
      assert!(String::from_utf8_lossy(&output.stderr).contains("outside the selected project scope"));
      serde_json::Value::Null
    } else {
      parse_stdout(&output)
    };
    if rejected {
      // A wrapper declaration cannot hide the upstream implementation debt.
      // Single-owner selection refuses navigation outside its explicit scope.
      if name == "wrapped-result" {
        // Select both owners to make the source debt navigable.
        let scoped = run_fix(&snapshot, &selectors);
        assert!(!scoped.status.success());
        let scoped_report = parse_stdout(&scoped);
        assert!(
          scoped_report["data"]["suggestions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|suggestion| suggestion["definition"] == "fix-command.returns/open-result")
        );
      } else {
        assert_eq!(
          report["diagnostics"][0]["code"],
          if [
            "open-call",
            "local-call",
            "proc-call",
            "method-call",
            "postfix-call",
            "spread-call",
            "unknown-spread-call",
            "typed-fixed-spread",
            "missing-fixed-rest-spread",
            "open-rest-spread",
            "unknown-rest-spread",
            "rigid-generic-call",
            "local-spread-call",
            "proc-spread-call",
            "core-spread-call"
          ]
          .contains(&name)
          {
            "E_CALL_ARGUMENT_UNPROVEN"
          } else {
            "E_FN_RETURN_UNPROVEN"
          },
          "{name}: {report}"
        );
        let suggestion = &report["data"]["suggestions"][0];
        assert_eq!(suggestion["rule_id"], "concrete-return-proof-v1");
        assert_eq!(suggestion["definition"], target);
        if matches!(
          name,
          "open-result" | "open-call" | "local-call" | "proc-call" | "method-call" | "postfix-call"
        ) {
          let evidence = report["diagnostics"][0]["provenance"]
            .as_array()
            .expect("shared relation provenance");
          assert!(!evidence.is_empty(), "{name}: {report}");
          assert!(evidence.iter().any(|item| item["definition"] == target), "{name}: {report}");
        }
        assert_eq!(suggestion["applicability"], "requires-review");
        assert!(suggestion["replacement"].is_null());
        let edn = run_fix(
          &snapshot,
          &[
            "--rule",
            "concrete-return-proof-v1",
            "--ns",
            "fix-command.returns",
            "--def",
            name,
            "--format",
            "edn",
          ],
        );
        assert!(!edn.status.success());
        cirru_edn::parse(&String::from_utf8_lossy(&edn.stdout)).expect("one Cirru EDN return-proof report");
        let applied = run_fix(
          &snapshot,
          &[
            selectors.as_slice(),
            &["--def", name, "--apply", "--expect-revision", report["revision"].as_str().unwrap()],
          ]
          .concat(),
        );
        assert!(!applied.status.success());
        assert_eq!(parse_stdout(&applied)["data"]["changed"], false);
      }
    } else {
      assert!(report["data"]["suggestions"].as_array().unwrap().is_empty());
      if name.starts_with("open-map-") && name.ends_with("-storage") {
        let inferred = run_calcit(&snapshot, &["query", "type-at", &target, "--path", "@3", "--format", "json"]);
        assert_success(&inferred, "inspect the actual generic result, not its declared return");
        let inferred = parse_stdout(&inferred);
        assert_eq!(inferred["data"]["inferred_type"], "Map Tag Dynamic", "{name}: {inferred}");
      }
    }
    assert_eq!(fs::read(&snapshot).unwrap(), original);
  }
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "schema",
        "fix-command.returns/closed-call",
        "--input-format",
        "cirru",
        "--code",
        "quote $ Fn String (-> Number)",
      ],
    ),
    "create a definite call contradiction",
  );
  let original = fs::read(&snapshot).unwrap();
  let mismatch = run_fix(
    &snapshot,
    &[
      "--rule",
      "concrete-return-proof-v1",
      "--ns",
      "fix-command.returns",
      "--def",
      "closed-call",
      "--format",
      "edn",
    ],
  );
  assert!(!mismatch.status.success());
  assert!(String::from_utf8_lossy(&mismatch.stderr).contains("E_CALL_ARGUMENT_MISMATCH"));
  assert_eq!(fs::read(&snapshot).unwrap(), original);
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "def",
        "fix-command.returns/closed-call",
        "--overwrite",
        "--input-format",
        "cirru",
        "--code",
        "quote $ defn closed-call (x) $ cond (true (sink x))",
      ],
    ),
    "retain runtime contradictions after macro expansion",
  );
  let original = fs::read(&snapshot).unwrap();
  let mismatch = run_fix(
    &snapshot,
    &[
      "--rule",
      "concrete-return-proof-v1",
      "--ns",
      "fix-command.returns",
      "--def",
      "closed-call",
      "--format",
      "edn",
    ],
  );
  assert!(!mismatch.status.success());
  assert!(String::from_utf8_lossy(&mismatch.stderr).contains("E_CALL_ARGUMENT_MISMATCH"));
  assert_eq!(fs::read(&snapshot).unwrap(), original);
}

#[test]
fn concrete_return_proof_rejects_a_known_spread_argument_contradiction() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/fix-command.cirru", &snapshot).unwrap();
  assert_success(
    &run_calcit(&snapshot, &["edit", "add-ns", "fix-command.spread"]),
    "add spread owner",
  );
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "def",
        "fix-command.spread/bad",
        "--input-format",
        "cirru",
        "--code",
        "quote $ defn bad () $ &+ 1 & ([] |wrong)",
      ],
    ),
    "add contradictory spread",
  );
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "schema",
        "fix-command.spread/bad",
        "--input-format",
        "cirru",
        "--code",
        "quote $ Fn (-> Number)",
      ],
    ),
    "declare spread return",
  );
  let original = fs::read(&snapshot).unwrap();
  let output = run_fix(
    &snapshot,
    &[
      "--rule",
      "concrete-return-proof-v1",
      "--ns",
      "fix-command.spread",
      "--def",
      "bad",
      "--format",
      "edn",
    ],
  );
  assert!(!output.status.success());
  assert!(String::from_utf8_lossy(&output.stderr).contains("E_PROC_ARG_TYPE_MISMATCH"));
  assert_eq!(fs::read(&snapshot).unwrap(), original);
}

#[test]
fn assertion_proof_error_does_not_grant_ffi_to_the_next_definition() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/fix-command.cirru", &snapshot).expect("copy feature isolation fixture");
  assert_success(
    &run_calcit(&snapshot, &["edit", "add-ns", "fix-command.features"]),
    "add isolated source owners",
  );
  for (target, source, schema) in [
    (
      "fix-command.features/a-return",
      "quote $ defn a-return (x) , x",
      "quote $ Fn Dynamic (-> Number) (:features :js-ffi)",
    ),
    (
      "fix-command.features/b-unscoped",
      "quote $ def b-unscoped $ unsafe-coerce 1 'Number",
      "quote 'Number",
    ),
  ] {
    assert_success(
      &run_calcit(&snapshot, &["edit", "def", target, "--input-format", "cirru", "--code", source]),
      "add permission isolation source",
    );
    assert_success(
      &run_calcit(&snapshot, &["edit", "schema", target, "--input-format", "cirru", "--code", schema]),
      "declare each definition's lexical permissions",
    );
  }
  let original = fs::read(&snapshot).unwrap();
  let output = run_fix(
    &snapshot,
    &["--rule", "assert-type-proof-v1", "--ns", "fix-command.features", "--format", "edn"],
  );
  assert!(!output.status.success());
  let error = String::from_utf8_lossy(&output.stderr);
  assert!(error.contains("E_UNSCOPED_UNSAFE_COERCE"), "{error}");
  assert!(error.contains("fix-command.features/b-unscoped"), "{error}");
  assert_eq!(fs::read(&snapshot).unwrap(), original);
}

#[test]
fn assertion_proof_fix_reports_original_evidence_without_writing() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/fix-command.cirru", &snapshot).expect("copy fixture");
  for (name, body) in [
    ("source", ", x"),
    ("helper", "source x"),
    ("recursive-helper", "let ((alias $ recursive-helper x)) , alias"),
  ] {
    let target = format!("fix-command.main/{name}");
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
          &format!("quote $ defn {name} (x)\n  {body}"),
        ],
      ),
      "add provenance helper",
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
          "quote $ Fn Dynamic (-> Dynamic)",
        ],
      ),
      "declare open helper contract",
    );
  }
  for (name, source, argument, diagnostic) in [
    ("open", "assert-type x Number", "Dynamic", "E_ASSERT_TYPE_UNPROVEN"),
    ("generic", "assert-type x Number", "T", "E_ASSERT_TYPE_UNPROVEN"),
    (
      "erased-callable",
      "assert-type x $ :: Fn $ {} (:args $ [] Number) (:return Number)",
      "Fn",
      "E_ASSERT_TYPE_UNPROVEN",
    ),
    ("contradiction", "assert-type x Number", "String", "E_ASSERT_TYPE_MISMATCH"),
    (
      "circular",
      "assert-type (assert-type x Number) Number",
      "Dynamic",
      "E_ASSERT_TYPE_UNPROVEN",
    ),
    (
      "helper-chain",
      "let ((result $ helper x)) (assert-type result Number)",
      "Dynamic",
      "E_ASSERT_TYPE_UNPROVEN",
    ),
    (
      "shadow-chain",
      "let ((x $ helper 1)) (assert-type x Number)",
      "Number",
      "E_ASSERT_TYPE_UNPROVEN",
    ),
    (
      "restored-scope",
      "do (let ((x 1)) , x) (assert-type x Number)",
      "Dynamic",
      "E_ASSERT_TYPE_UNPROVEN",
    ),
    (
      "recursive-chain",
      "assert-type (recursive-helper x) Number",
      "Dynamic",
      "E_ASSERT_TYPE_UNPROVEN",
    ),
  ] {
    let target = format!("fix-command.main/{name}");
    let generics = if argument == "T" { " (:generics T)" } else { "" };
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
          &format!("quote $ defn {name} (x)\n  {source}"),
        ],
      ),
      "add assertion source",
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
          &format!("quote $ Fn {argument} (-> Number){generics}"),
        ],
      ),
      "add assertion contract",
    );
    let original = fs::read(&snapshot).unwrap();
    let args = [
      "--rule",
      "assert-type-proof-v1",
      "--ns",
      "fix-command.main",
      "--def",
      name,
      "--format",
      "json",
    ];
    let preview = run_fix(&snapshot, &args);
    assert!(!preview.status.success());
    let report = parse_stdout(&preview);
    assert_eq!(report["diagnostics"][0]["code"], diagnostic, "{report}");
    let suggestion = &report["data"]["suggestions"][0];
    assert_eq!(suggestion["rule_id"], "assert-type-proof-v1");
    assert_eq!(suggestion["diagnostic_code"], diagnostic);
    assert_eq!(suggestion["definition"], target);
    assert_eq!(suggestion["applicability"], "requires-review");
    assert!(suggestion["replacement"].is_null());
    assert!(suggestion["fingerprint"].is_string());
    if diagnostic == "E_ASSERT_TYPE_UNPROVEN" {
      let evidence = report["diagnostics"][0]["provenance"].as_array().expect("bounded proof evidence");
      assert!(!evidence.is_empty(), "{name}: {report}");
      assert!(evidence.len() <= 16, "{name}: {report}");
      if matches!(name, "helper-chain" | "shadow-chain") {
        for owner in ["fix-command.main/helper", "fix-command.main/source"] {
          assert!(
            evidence
              .iter()
              .any(|item| item["operation"] == owner && item["kind"] == "resolved-producer"),
            "{name}: {report}"
          );
        }
      }
      if name == "restored-scope" {
        assert!(
          evidence.iter().all(|item| item["type"] != ":number"),
          "inner binding must not leak: {report}"
        );
      }
      assert_eq!(
        suggestion["origin_chain"][0]["diagnostic"]["provenance"],
        report["diagnostics"][0]["provenance"]
      );
    }
    let mut apply = args.to_vec();
    apply.extend(["--apply", "--expect-revision", report["revision"].as_str().unwrap()]);
    let applied = run_fix(&snapshot, &apply);
    assert!(!applied.status.success());
    assert_eq!(parse_stdout(&applied)["data"]["changed"], false);
    assert_eq!(fs::read(&snapshot).unwrap(), original);
    let mut edn = args;
    edn[7] = "edn";
    let output = run_fix(&snapshot, &edn);
    assert!(!output.status.success());
    cirru_edn::parse(&String::from_utf8_lossy(&output.stdout)).expect("one EDN review report");
  }
}

#[test]
fn assertion_proof_fix_does_not_borrow_a_producers_declared_return() {
  for (producer_body, return_type, asserted_type, expected_path) in [
    (", x", "Number", "Number", "code@3"),
    ("&{} :value x", "(Map Tag String)", "(:: Map Tag String)", "code"),
  ] {
    let directory = TestDirectory::create();
    let snapshot = directory.path().join("calcit.cirru");
    fs::copy("tests/fixtures/fix-command.cirru", &snapshot).expect("copy fixture");
    assert_success(
      &run_calcit(&snapshot, &["edit", "add-ns", "fix-command.proof"]),
      "add isolated proof owner",
    );
    for (name, body) in [
      ("open-producer", producer_body.to_owned()),
      ("assert-consumer", format!("assert-type (open-producer x) {asserted_type}")),
    ] {
      let target = format!("fix-command.proof/{name}");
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
            &format!("quote $ defn {name} (x)\n  {body}"),
          ],
        ),
        "add independent producer proof fixture",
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
            &format!("quote $ Fn Dynamic (-> {return_type})"),
          ],
        ),
        "declare unproven producer and consumer",
      );
    }
    let original = fs::read(&snapshot).unwrap();
    let preview = run_fix(
      &snapshot,
      &["--rule", "assert-type-proof-v1", "--ns", "fix-command.proof", "--format", "json"],
    );
    assert!(
      !preview.status.success(),
      "a producer declaration is not proof of its implementation"
    );
    let report = parse_stdout(&preview);
    assert_eq!(report["diagnostics"][0]["code"], "E_FN_RETURN_UNPROVEN", "{report}");
    assert_eq!(
      report["data"]["suggestions"][0]["definition"], "fix-command.proof/open-producer",
      "{report}"
    );
    assert_eq!(report["data"]["suggestions"][0]["path"], expected_path, "{report}");
    let navigation = run_calcit(
      &snapshot,
      &[
        "query",
        "type-at",
        "fix-command.proof/open-producer",
        "--path",
        expected_path,
        "--format",
        "json",
      ],
    );
    assert_success(&navigation, "navigate to the reported lowered-tail source owner");
    assert_eq!(parse_stdout(&navigation)["data"]["path"], expected_path);
    assert!(report["data"]["suggestions"][0]["replacement"].is_null());
    assert_eq!(fs::read(&snapshot).unwrap(), original);
    assert_success(
      &run_calcit(
        &snapshot,
        &[
          "edit",
          "def",
          "fix-command.main/main!",
          "--input-format",
          "cirru",
          "--code",
          "quote $ defn main! () (fix-command.proof/assert-consumer 3) &unit",
          "--overwrite",
        ],
      ),
      "make strict entry preflight warm the producer cache",
    );
    let cached_source = fs::read(&snapshot).unwrap();
    let cached = run_calcit(
      &snapshot,
      &[
        "--strict-types",
        "fix",
        "--rule",
        "assert-type-proof-v1",
        "--ns",
        "fix-command.proof",
        "--def",
        "assert-consumer",
        "--format",
        "json",
      ],
    );
    assert!(!cached.status.success(), "a cached producer cannot yield a clear audit");
    assert!(String::from_utf8_lossy(&cached.stderr).contains("E_FN_RETURN_UNPROVEN"));
    assert_eq!(fs::read(&snapshot).unwrap(), cached_source);
    assert_success(
      &run_calcit(
        &snapshot,
        &[
          "edit",
          "def",
          "fix-command.proof/open-producer",
          "--input-format",
          "cirru",
          "--code",
          "quote $ defn open-producer (x)\n  , |wrong",
          "--overwrite",
        ],
      ),
      "make the producer implementation contradict its declaration",
    );
    let contradictory_source = fs::read(&snapshot).unwrap();
    for rule in ["assert-type-proof-v1", "concrete-return-proof-v1"] {
      let rejected = run_fix(&snapshot, &["--rule", rule, "--ns", "fix-command.proof", "--format", "json"]);
      assert!(!rejected.status.success(), "a contradictory producer cannot yield a clear audit");
      assert!(String::from_utf8_lossy(&rejected.stderr).contains("E_FN_RETURN_TYPE_MISMATCH"));
      assert_eq!(fs::read(&snapshot).unwrap(), contradictory_source);
    }
  }
}

#[test]
fn assertion_proof_fix_accepts_independently_proven_values() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/fix-command.cirru", &snapshot).expect("copy fixture");
  let target = "fix-command.main/proven-assertion";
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
        "quote $ defn proven-assertion (x)\n  assert-type x Number",
      ],
    ),
    "add proven source",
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
        "quote $ Fn Number (-> Number)",
      ],
    ),
    "add proven contract",
  );
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "add-test",
        target,
        "identity",
        "--tags",
        "unit",
        "--input-format",
        "cirru",
        "--code",
        "quote $ assert= 3 $ proven-assertion 3",
      ],
    ),
    "attach Calcit identity semantics",
  );
  let original = fs::read(&snapshot).unwrap();
  let output = run_fix(
    &snapshot,
    &[
      "--rule",
      "assert-type-proof-v1",
      "--ns",
      "fix-command.main",
      "--def",
      "proven-assertion",
      "--format",
      "json",
    ],
  );
  assert_success(&output, "independent Number evidence");
  assert_eq!(parse_stdout(&output)["data"]["suggestions"], serde_json::json!([]));
  assert_success(
    &run_calcit(&snapshot, &["test", target, "--require-match"]),
    "Calcit assertion semantics",
  );
  assert_eq!(fs::read(&snapshot).unwrap(), original);
  for (name, annotation, generics) in [("generic-identity", "T", " (:generics T)"), ("open-identity", "Dynamic", "")] {
    let target = format!("fix-command.main/{name}");
    let asserted_type = if annotation == "T" { "'T" } else { annotation };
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
          &format!("quote $ defn {name} (x)\n  assert-type x {asserted_type}"),
        ],
      ),
      "add identity assertion",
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
          &format!("quote $ Fn {annotation} (-> {annotation}){generics}"),
        ],
      ),
      "add identity signature",
    );
    assert_success(
      &run_calcit(
        &snapshot,
        &[
          "edit",
          "add-test",
          &target,
          "identity",
          "--tags",
          "unit",
          "--input-format",
          "cirru",
          "--code",
          &format!("quote $ assert= 3 $ {name} 3"),
        ],
      ),
      "attach generic/open Calcit semantics",
    );
    let original = fs::read(&snapshot).unwrap();
    let output = run_fix(
      &snapshot,
      &[
        "--rule",
        "assert-type-proof-v1",
        "--ns",
        "fix-command.main",
        "--def",
        name,
        "--format",
        "json",
      ],
    );
    assert_success(&output, "a legitimate identity must not require narrowing");
    assert_eq!(parse_stdout(&output)["data"]["suggestions"], serde_json::json!([]));
    assert_success(
      &run_calcit(&snapshot, &["test", &target, "--require-match"]),
      "identity semantic replay",
    );
    assert_eq!(fs::read(&snapshot).unwrap(), original);
  }
}

#[test]
fn type_at_next_navigation_executes_at_root_and_nested_paths() {
  let directory = TestDirectory::create();
  let snapshot_directory = directory.path().join("snapshot with ' quote");
  fs::create_dir(&snapshot_directory).expect("quoted project directory");
  let snapshot = snapshot_directory.join("calcit.cirru");
  fs::copy("tests/fixtures/fix-command.cirru", &snapshot).expect("copy fixture");
  let original = fs::read(&snapshot).unwrap();
  for path in ["code", "code@2", "code@3"] {
    let query = run_calcit(
      &snapshot,
      &["query", "type-at", "fix-command.main/main!", "--path", path, "--format", "json"],
    );
    assert_success(&query, "query source navigation");
    let report = parse_stdout(&query);
    assert_eq!(report["data"]["path"], path);
    let command = report["next"][0].as_str().unwrap();
    if path == "code" {
      assert!(!command.contains("--path"), "{command}");
    } else {
      assert!(
        command.contains(&format!("--path '{}'", path.strip_prefix("code").unwrap())),
        "{command}"
      );
    }
    let binary_directory = Path::new(env!("CARGO_BIN_EXE_calcit")).parent().unwrap();
    let navigation = Command::new("sh")
      .args(["-c", &format!("{command} --format json --raw --depth 0")])
      .current_dir(directory.path())
      .env(
        "PATH",
        format!("{}:{}", binary_directory.display(), std::env::var("PATH").unwrap_or_default()),
      )
      .output()
      .expect("execute the actual suggested command without splitting shell quoting");
    assert_success(&navigation, "execute query next command from another working directory");
    let shown: serde_json::Value = serde_json::from_slice(&navigation.stdout).expect("tree show should print one JSON document");
    assert_eq!(shown["command"], "tree.show");
    assert_eq!(shown["tree"], report["data"]["tree"]);
    assert_eq!(fs::read(&snapshot).unwrap(), original);
    let edn = run_calcit(
      &snapshot,
      &["query", "type-at", "fix-command.main/main!", "--path", path, "--format", "edn"],
    );
    assert_success(&edn, "EDN navigation contract");
    let cirru_edn::Edn::Map(envelope) = cirru_edn::parse(&String::from_utf8_lossy(&edn.stdout)).unwrap() else {
      panic!("EDN query envelope");
    };
    let expected_next = cirru_edn::Edn::List(cirru_edn::EdnListView(
      report["next"]
        .as_array()
        .unwrap()
        .iter()
        .map(|command| cirru_edn::Edn::str(command.as_str().unwrap()))
        .collect(),
    ));
    assert_eq!(envelope.get(&cirru_edn::Edn::tag("next")), Some(&expected_next));
    let human = run_calcit(&snapshot, &["query", "type-at", "fix-command.main/main!", "--path", path]);
    assert_success(&human, "human navigation contract");
    assert!(String::from_utf8_lossy(&human.stdout).contains(command));
  }
  let invalid = run_calcit(
    &snapshot,
    &[
      "query",
      "type-at",
      "fix-command.main/main!",
      "--path",
      "code@999",
      "--format",
      "edn",
    ],
  );
  assert!(!invalid.status.success());
  assert_eq!(fs::read(&snapshot).unwrap(), original);
}

#[test]
fn unsafe_boundary_fix_preserves_compiler_rejection_and_source_bytes() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/fix-command.cirru", &snapshot).expect("copy fixture");
  for (name, source, features) in [
    ("unscoped", "quote $ defn unscoped (x)\n  unsafe-coerce x 'Number", ""),
    (
      "nested",
      "quote $ defn nested (x)\n  let\n      f $ fn (y)\n        unsafe-coerce y 'Number\n    f x",
      "",
    ),
  ] {
    let target = format!("fix-command.main/{name}");
    assert_success(
      &run_calcit(&snapshot, &["edit", "def", &target, "--input-format", "cirru", "--code", source]),
      "add boundary source",
    );
    let schema = format!("quote $ Fn Number (-> Number) {features}");
    assert_success(
      &run_calcit(
        &snapshot,
        &["edit", "schema", &target, "--input-format", "cirru", "--code", &schema],
      ),
      "add boundary schema",
    );
    let original = fs::read(&snapshot).unwrap();
    let selector = [
      "--rule",
      "unsafe-coerce-boundary-v1",
      "--ns",
      "fix-command.main",
      "--def",
      name,
      "--format",
      "json",
    ];
    let preview = run_fix(&snapshot, &selector);
    assert!(!preview.status.success(), "a plan must not downgrade the compiler error");
    let report = parse_stdout(&preview);
    assert_eq!(report["data"]["validation"]["status"], "requires-review", "{report}");
    assert_eq!(report["diagnostics"][0]["code"], "E_UNSCOPED_UNSAFE_COERCE", "{report}");
    assert_eq!(report["diagnostics"][0]["severity"], "error");
    let suggestions = report["data"]["suggestions"].as_array().unwrap();
    assert_eq!(suggestions.len(), 1, "{report}");
    assert_eq!(suggestions[0]["definition"], target);
    assert_eq!(suggestions[0]["applicability"], "requires-review");
    assert!(suggestions[0]["replacement"].is_null());
    assert!(suggestions[0]["path"].as_str().unwrap().starts_with("code@3"), "{report}");
    assert!(
      suggestions[0]["message"]
        .as_str()
        .unwrap()
        .contains("only the first error per definition")
    );
    assert!(suggestions[0]["origin_chain"][0]["lexical_source_path"].is_string());
    let mut edn_selector = selector;
    edn_selector[7] = "edn";
    let edn = run_fix(&snapshot, &edn_selector);
    assert!(!edn.status.success());
    cirru_edn::parse(&String::from_utf8_lossy(&edn.stdout)).expect("one EDN error plan");
    let mut human_selector = selector;
    human_selector[7] = "human";
    let human = run_fix(&snapshot, &human_selector);
    assert!(!human.status.success());
    let human_text = String::from_utf8_lossy(&human.stdout);
    assert!(human_text.contains("# Compiler-guided source fixes"));
    assert!(human_text.contains("requires-review"));
    let mut apply = selector.to_vec();
    apply.extend(["--apply", "--expect-revision", report["revision"].as_str().unwrap()]);
    let applied = run_fix(&snapshot, &apply);
    assert!(!applied.status.success());
    assert_eq!(parse_stdout(&applied)["data"]["changed"], false);
    assert_eq!(fs::read(&snapshot).unwrap(), original);
    assert_eq!(parse_stdout(&run_fix(&snapshot, &selector))["revision"], report["revision"]);
    let mut stale = selector.to_vec();
    stale.extend(["--apply", "--expect-revision", "stale"]);
    assert!(!run_fix(&snapshot, &stale).status.success());
    assert_eq!(fs::read(&snapshot).unwrap(), original);
  }
}

#[test]
fn unsafe_boundary_fix_accepts_explicit_adapters_and_rejects_unrelated_errors() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/fix-command.cirru", &snapshot).expect("copy fixture");
  let target = "fix-command.main/adapter";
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
        "quote $ defn adapter (x)\n  unsafe-coerce x 'Number",
      ],
    ),
    "add explicit adapter",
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
        "quote $ Fn Number (-> Number) (:features :js-ffi)",
      ],
    ),
    "mark lexical adapter",
  );
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "add-test",
        target,
        "identity",
        "--tags",
        "unit",
        "--input-format",
        "cirru",
        "--code",
        "quote $ assert= 3 $ adapter 3",
      ],
    ),
    "attach adapter semantics",
  );
  let original = fs::read(&snapshot).unwrap();
  let selector = [
    "--rule",
    "unsafe-coerce-boundary-v1",
    "--ns",
    "fix-command.main",
    "--def",
    "adapter",
    "--format",
    "json",
  ];
  let preview = run_fix(&snapshot, &selector);
  assert_success(&preview, "proven lexical adapter");
  assert_eq!(parse_stdout(&preview)["data"]["suggestions"], serde_json::json!([]));
  assert_success(
    &run_calcit(&snapshot, &["test", target, "--require-match"]),
    "adapter semantic replay",
  );
  assert_eq!(fs::read(&snapshot).unwrap(), original);

  assert_success(
    &run_calcit(&snapshot, &["edit", "add-ns", "fix-command.boundary"]),
    "add independent owner",
  );
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "def",
        "fix-command.boundary/raw",
        "--input-format",
        "cirru",
        "--code",
        "quote $ defn raw (x)\n  unsafe-coerce x 'Number",
      ],
    ),
    "add unscoped independent definition",
  );
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "schema",
        "fix-command.boundary/raw",
        "--input-format",
        "cirru",
        "--code",
        "quote $ Fn Number (-> Number)",
      ],
    ),
    "add independent schema",
  );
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
        "--code",
        "quote $ defn adapter (x)\n  fix-command.boundary/raw x",
      ],
    ),
    "reference independent owner from privileged adapter",
  );
  let original = fs::read(&snapshot).unwrap();
  let outside = run_fix(&snapshot, &selector);
  assert!(!outside.status.success());
  assert!(String::from_utf8_lossy(&outside.stderr).contains("outside the selected project scope"));
  assert!(outside.stdout.is_empty());
  assert_eq!(fs::read(&snapshot).unwrap(), original);
  let owned = run_fix(
    &snapshot,
    &[
      "--rule",
      "unsafe-coerce-boundary-v1",
      "--ns",
      "fix-command.boundary",
      "--def",
      "raw",
      "--format",
      "json",
    ],
  );
  assert!(!owned.status.success());
  assert_eq!(
    parse_stdout(&owned)["data"]["suggestions"][0]["definition"],
    "fix-command.boundary/raw"
  );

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
        "quote $ defn adapter (x)\n  assert-type 1 String",
        "--overwrite",
      ],
    ),
    "add unrelated compiler contradiction",
  );
  let original = fs::read(&snapshot).unwrap();
  let unrelated = run_fix(&snapshot, &selector);
  assert!(!unrelated.status.success());
  assert!(String::from_utf8_lossy(&unrelated.stderr).contains("E_ASSERT_TYPE_MISMATCH"));
  assert!(
    unrelated.stdout.is_empty(),
    "unrelated errors cannot become an empty successful plan"
  );
  assert_eq!(fs::read(&snapshot).unwrap(), original);
}
