use super::*;

#[test]
fn schema_synthesis_never_uses_an_unproven_assertion_as_machine_evidence() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/fix-command.cirru", &snapshot).expect("copy synthesis proof fixture");
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "def",
        "fix-command.main/asserted-number",
        "--input-format",
        "cirru",
        "--code",
        "quote $ defn asserted-number ()\n  let\n      value $ .unwrap (&try-parse-cirru-edn Result \"|do nil\")\n    assert-type value 'Number\n    , value",
      ],
    ),
    "create independent source evidence regression",
  );
  let original = fs::read(&snapshot).expect("read original source bytes");
  let arguments = [
    "--rule",
    "synthesize-schema-v1",
    "--ns",
    "fix-command.main",
    "--def",
    "asserted-number",
    "--format",
    "json",
  ];
  let preview = run_fix(&snapshot, &arguments);
  assert_eq!(fs::read(&snapshot).unwrap(), original, "preview must be read-only");
  assert_success(&preview, "preview unproven candidate as review evidence");
  let report = parse_stdout(&preview);
  let suggestion = &report["data"]["suggestions"][0];
  assert_eq!(suggestion["applicability"], "needs-review", "{report}");
  assert!(
    suggestion["origin_chain"].as_array().unwrap().iter().any(|evidence| {
      evidence["kind"] == "compiler-diagnostic"
        && evidence["diagnostic"]["code"] == "E_ASSERT_TYPE_UNPROVEN"
        && evidence["diagnostic"]["location"]["ns"] == "fix-command.main"
        && evidence["diagnostic"]["location"]["def"] == "asserted-number"
        && evidence["diagnostic"]["location"]["coord"] == serde_json::json!([3, 2, 1])
    }),
    "review must locate the actual assertion, not an unrelated audit failure: {report}"
  );
  let mut apply_arguments = arguments.to_vec();
  apply_arguments.extend(["--apply", "--allow-no-vcs"]);
  let applied = run_fix(&snapshot, &apply_arguments);
  assert_success(&applied, "apply retains review-only source");
  let after_apply = fs::read(&snapshot).unwrap();
  assert_eq!(
    after_apply, original,
    "apply must not write a concrete return schema using unproven assertion metadata"
  );
}

#[test]
fn schema_synthesis_requires_independent_producer_and_coercion_evidence() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/fix-command.cirru", &snapshot).expect("copy producer proof fixture");
  for (name, source, schema) in [
    (
      "unproven-producer",
      "quote $ defn unproven-producer ()\n  .unwrap (&try-parse-cirru-edn Result \"|do nil\")",
      Some("quote $ Fn (-> Number)"),
    ),
    ("producer-consumer", "quote $ defn producer-consumer ()\n  unproven-producer", None),
    (
      "coerced-number",
      "quote $ defn coerced-number ()\n  unsafe-coerce (.unwrap (&try-parse-cirru-edn Result \"|do nil\")) 'Number",
      Some("quote $ Fn (-> Dynamic) (:features :js-ffi)"),
    ),
    ("argument-proof", "quote $ defn argument-proof (value)\n  , 3", None),
    (
      "coerced-caller",
      "quote $ defn coerced-caller ()\n  argument-proof $ unsafe-coerce (.unwrap (&try-parse-cirru-edn Result \"|do nil\")) 'Number",
      Some("quote $ Fn (-> Number) (:features :js-ffi)"),
    ),
    ("owner-proof", "quote $ defn owner-proof (value)\n  , 3", None),
    (
      "proven-owner",
      "quote $ defn proven-owner ()\n  owner-proof 3",
      Some("quote $ Fn (-> Number)"),
    ),
    (
      "unproven-owner",
      "quote $ defn unproven-owner ()\n  owner-proof 3\n  let\n      value $ .unwrap (&try-parse-cirru-edn Result \"|do nil\")\n    assert-type value 'Number\n    , value",
      Some("quote $ Fn (-> Number)"),
    ),
    (
      "zz-proven-owner",
      "quote $ defn zz-proven-owner ()\n  owner-proof 3",
      Some("quote $ Fn (-> Number)"),
    ),
  ] {
    let target = format!("fix-command.main/{name}");
    assert_success(
      &run_calcit(&snapshot, &["edit", "def", &target, "--input-format", "cirru", "--code", source]),
      "create proof chain source",
    );
    if let Some(schema) = schema {
      assert_success(
        &run_calcit(&snapshot, &["edit", "schema", &target, "--input-format", "cirru", "--code", schema]),
        "declare the original producer or explicit trusted boundary",
      );
    }
  }
  for name in ["producer-consumer", "coerced-number", "argument-proof", "owner-proof"] {
    let original = fs::read(&snapshot).unwrap();
    let arguments = [
      "--rule",
      "synthesize-schema-v1",
      "--ns",
      "fix-command.main",
      "--def",
      name,
      "--format",
      "json",
    ];
    let preview = run_fix(&snapshot, &arguments);
    assert_success(&preview, "review unproven producer or trusted coercion");
    let report = parse_stdout(&preview);
    assert_eq!(
      report["data"]["suggestions"][0]["applicability"], "needs-review",
      "{name}: {report}"
    );
    if name == "owner-proof" {
      assert!(
        report["data"]["suggestions"][0]["origin_chain"]
          .as_array()
          .unwrap()
          .iter()
          .any(|evidence| {
            evidence["kind"] == "compiler-diagnostic"
              && evidence["diagnostic"]["code"] == "E_ASSERT_TYPE_UNPROVEN"
              && evidence["diagnostic"]["location"]["def"] == "unproven-owner"
              && evidence["diagnostic"]["location"]["coord"] == serde_json::json!([4, 2, 1])
          }),
        "the audit must recheck a warmed call-site owner, rather than reuse trusted compiled metadata: {report}"
      );
      let evidence = report["data"]["suggestions"][0]["origin_chain"].as_array().unwrap();
      assert!(
        evidence.iter().any(|item| {
          item["kind"] == "unavailable-callsite-owners" && item["definitions"] == serde_json::json!(["fix-command.main/unproven-owner"])
        }),
        "a failed owner must not poison independently proven owners in the same audit checkpoint: {report}"
      );
      for owner in ["proven-owner", "zz-proven-owner"] {
        assert!(
          evidence.iter().any(|item| item["calls"].as_array().is_some_and(|calls| {
            calls.iter().any(|call| {
              call
                .as_str()
                .is_some_and(|path| path.starts_with(&format!("fix-command.main/{owner}@")))
            })
          })),
          "retain argument evidence before and after the rejected owner: {report}"
        );
      }
    }
    let mut apply_arguments = arguments.to_vec();
    apply_arguments.extend(["--apply", "--allow-no-vcs"]);
    assert_success(&run_fix(&snapshot, &apply_arguments), "do not write unproven schema");
    assert_eq!(fs::read(&snapshot).unwrap(), original, "{name} must retain source bytes");
  }

  // A shared ordinary-reference inventory must not cache the caller proof:
  // the warmed unproven owner still blocks every affected candidate.
  for name in ["argument-proof", "owner-proof"] {
    assert_success(
      &run_calcit(
        &snapshot,
        &[
          "edit",
          "schema",
          &format!("fix-command.main/{name}"),
          "--input-format",
          "cirru",
          "--code",
          "quote $ Fn Dynamic (-> Dynamic)",
        ],
      ),
      "expose the original open contract to bulk schema evidence",
    );
  }
  let original = fs::read(&snapshot).unwrap();
  let bulk = run_calcit(&snapshot, &["analyze", "weak-types", "--schema-evidence", "--format", "json"]);
  assert_success(&bulk, "collect shared ordinary inventory with unproven callers");
  let bulk = parse_stdout(&bulk);
  for name in ["argument-proof", "owner-proof"] {
    let single = run_fix(
      &snapshot,
      &[
        "--rule",
        "synthesize-schema-v1",
        "--ns",
        "fix-command.main",
        "--def",
        name,
        "--format",
        "json",
      ],
    );
    assert_success(&single, "retain independent single-target review");
    let single = parse_stdout(&single);
    let candidate = bulk["data"]["evidence"]["schema_candidates"]
      .as_array()
      .unwrap()
      .iter()
      .find(|candidate| candidate["definition"] == format!("fix-command.main/{name}"))
      .expect("open target should retain a bulk candidate");
    assert_eq!(candidate["confidence"], "boundary-unknown", "{candidate}");
    assert_eq!(candidate["evidence"], single["data"]["suggestions"][0]["origin_chain"]);
    assert_eq!(candidate["candidate"], single["data"]["suggestions"][0]["replacement"]);
    assert_eq!(single["data"]["suggestions"][0]["applicability"], "needs-review");
  }
  assert_eq!(fs::read(&snapshot).unwrap(), original, "both evidence paths remain read-only");
}

#[test]
fn schema_synthesis_audits_callbacks_with_the_strict_contextual_types() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/fix-command.cirru", &snapshot).expect("copy contextual callback fixture");
  for (name, source, schema) in [
    ("Tr", "quote $ defstruct Tr (:name 'Tag) (:v 'Number)", None),
    (
      "trs",
      "quote $ def trs $ [] (Tr :name :a :v 1) (Tr :name :b :v 2)",
      Some("quote $ List fix-command.main/Tr"),
    ),
    (
      "pairs",
      "quote $ defn pairs (xs) $ -> xs (map-indexed $ fn (idx x) ([] idx x)) (&list:to-map)",
      Some("quote $ Fn (List Dynamic) (-> Dynamic)"),
    ),
    (
      "lines",
      "quote $ defn lines (x) $ mapcat trs $ fn (info) $ [] (&+ x $ :v info)",
      Some("quote $ Fn Number (-> $ List Number)"),
    ),
    (
      "bump",
      "quote $ defn bump (xs) $ map xs $ fn (x) (+ x 1)",
      Some("quote $ Fn (List Dynamic) (-> $ List Number)"),
    ),
    (
      "typed-make",
      "quote $ defn typed-make (props & children) $ {} (:props props) (:pairs $ pairs children) (:lines $ lines 1)",
      Some("quote $ Fn Dynamic & Dynamic (-> Dynamic)"),
    ),
    (
      "open-make",
      "quote $ defn open-make (props & children) $ {} (:props props) (:bumped $ bump children)",
      Some("quote $ Fn Dynamic & Dynamic (-> Dynamic)"),
    ),
    (
      "use-typed-make",
      "quote $ defn use-typed-make () $ typed-make 1 2 3",
      Some("quote $ Fn (-> Dynamic)"),
    ),
    (
      "use-open-make",
      "quote $ defn use-open-make () $ open-make 1 2 3",
      Some("quote $ Fn (-> Dynamic)"),
    ),
  ] {
    let target = format!("fix-command.main/{name}");
    assert_success(
      &run_calcit(&snapshot, &["edit", "def", &target, "--input-format", "cirru", "--code", source]),
      "create contextual callback source",
    );
    if let Some(schema) = schema {
      assert_success(
        &run_calcit(&snapshot, &["edit", "schema", &target, "--input-format", "cirru", "--code", schema]),
        "declare contextual callback contract",
      );
    }
  }
  let audit_errors = |definition: &str| {
    let preview = run_fix(
      &snapshot,
      &[
        "--rule",
        "synthesize-schema-v1",
        "--ns",
        "fix-command.main",
        "--def",
        definition,
        "--format",
        "json",
      ],
    );
    assert_success(&preview, "review schema candidate");
    let report = parse_stdout(&preview);
    report["data"]["suggestions"][0]["origin_chain"]
      .as_array()
      .unwrap()
      .iter()
      .filter(|evidence| evidence["kind"] == "compiler-diagnostic")
      .map(|evidence| evidence["diagnostic"]["code"].as_str().unwrap().to_owned())
      .collect::<Vec<_>>()
  };
  // map-indexed binds its output variable from the callback, and mapcat binds
  // the callback input from the typed receiver, exactly as the strict audit.
  assert_eq!(audit_errors("typed-make"), Vec::<String>::new());
  // Contextual typing does not prove an open payload for a concrete use.
  assert!(
    audit_errors("open-make").iter().any(|code| code == "E_CALL_ARGUMENT_UNPROVEN"),
    "a Dynamic list element must still need narrowing before arithmetic"
  );
}

#[test]
fn schema_synthesis_keeps_proven_assertions_decoders_and_discarded_coercions() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/fix-command.cirru", &snapshot).expect("copy independent positive fixture");
  for (name, source, trusted) in [
    (
      "literal-proof",
      "quote $ defn literal-proof ()\n  let\n      value 3\n    assert-type value 'Number\n    , value",
      false,
    ),
    (
      "decoded-proof",
      "quote $ defn decoded-proof ()\n  parse-cirru-edn-as \"|do 3\" 'Number",
      false,
    ),
    (
      "discarded-coercion",
      "quote $ defn discarded-coercion ()\n  unsafe-coerce (.unwrap (&try-parse-cirru-edn Result \"|do nil\")) 'Number\n  , 3",
      true,
    ),
  ] {
    let target = format!("fix-command.main/{name}");
    assert_success(
      &run_calcit(&snapshot, &["edit", "def", &target, "--input-format", "cirru", "--code", source]),
      "create independently proven implementation",
    );
    if trusted {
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
            "quote $ Fn (-> Dynamic) (:features :js-ffi)",
          ],
        ),
        "keep the explicitly reviewed boundary unchanged",
      );
    }
    assert_success(
      &run_calcit(
        &snapshot,
        &[
          "edit",
          "add-test",
          &target,
          "returns-independent-number",
          "--tags",
          "unit",
          "--input-format",
          "cirru",
          "--code",
          &format!("quote $ assert= 3 $ {name}"),
        ],
      ),
      "attach user-visible Calcit contract",
    );
    let preview = run_fix(
      &snapshot,
      &[
        "--rule",
        "synthesize-schema-v1",
        "--ns",
        "fix-command.main",
        "--def",
        name,
        "--format",
        "json",
      ],
    );
    assert_success(&preview, "preview independent implementation");
    let report = parse_stdout(&preview);
    assert_eq!(
      report["data"]["suggestions"][0]["applicability"], "machine-applicable",
      "{name}: {report}"
    );
    assert_success(
      &run_fix(
        &snapshot,
        &[
          "--rule",
          "synthesize-schema-v1",
          "--ns",
          "fix-command.main",
          "--def",
          name,
          "--apply",
          "--allow-no-vcs",
          "--format",
          "json",
        ],
      ),
      "apply independent schema",
    );
    assert_success(
      &run_calcit(&snapshot, &["test", &target, "--require-match"]),
      "run attached language contract",
    );
  }
}

#[test]
fn schema_synthesis_applies_exact_compiler_evidence_and_is_target_stable() {
  let directory = TestDirectory::create();
  let native_snapshot = directory.path().join("native.cirru");
  let js_snapshot = directory.path().join("js.cirru");
  fs::copy("tests/fixtures/fix-command.cirru", &native_snapshot).expect("fixture should copy");
  let native_source = fs::read_to_string(&native_snapshot).expect("native fixture should read");
  fs::write(&js_snapshot, native_source.replace("(:mode :native)", "(:mode :js)")).expect("JS fixture should write");

  for snapshot in [&native_snapshot, &js_snapshot] {
    assert_success(
      &run_calcit(
        snapshot,
        &[
          "edit",
          "def",
          "fix-command.main/inferred-number",
          "--code",
          "quote $ defn inferred-number () + 1 2",
        ],
      ),
      "create untyped zero-argument function",
    );
    assert_success(
      &run_calcit(
        snapshot,
        &[
          "edit",
          "def",
          "fix-command.main/inferred-add-one",
          "--code",
          "quote $ defn inferred-add-one (x) + x 1",
        ],
      ),
      "create untyped one-argument function",
    );
    assert_success(
      &run_calcit(
        snapshot,
        &[
          "edit",
          "def",
          "fix-command.main/use-inferred-add-one",
          "--code",
          "quote $ defn use-inferred-add-one () (inferred-add-one 2)",
        ],
      ),
      "create typed callsite",
    );
    assert_success(
      &run_calcit(
        snapshot,
        &[
          "edit",
          "schema",
          "fix-command.main/use-inferred-add-one",
          "--code",
          "quote $ Fn (-> Number)",
        ],
      ),
      "type callsite owner",
    );
  }

  let args = [
    "--rule",
    "synthesize-schema-v1",
    "--ns",
    "fix-command.main",
    "--def",
    "inferred-number",
    "--format",
    "json",
  ];
  let native_preview = run_fix(&native_snapshot, &args);
  let js_preview = run_fix(&js_snapshot, &args);
  assert_success(&native_preview, "native schema preview");
  assert_success(&js_preview, "JS schema preview");
  let native_report = parse_stdout(&native_preview);
  let js_report = parse_stdout(&js_preview);
  assert_eq!(
    native_report["data"]["suggestions"][0]["replacement"],
    js_report["data"]["suggestions"][0]["replacement"]
  );
  assert_eq!(native_report["data"]["suggestions"][0]["applicability"], "machine-applicable");

  let argument_args = [
    "--rule",
    "synthesize-schema-v1",
    "--ns",
    "fix-command.main",
    "--def",
    "inferred-add-one",
    "--format",
    "json",
  ];
  let native_argument_preview = run_fix(&native_snapshot, &argument_args);
  let js_argument_preview = run_fix(&js_snapshot, &argument_args);
  assert_success(&native_argument_preview, "native argument schema preview");
  assert_success(&js_argument_preview, "JS argument schema preview");
  let native_argument_report = parse_stdout(&native_argument_preview);
  let js_argument_report = parse_stdout(&js_argument_preview);
  assert_eq!(
    native_argument_report["data"]["suggestions"][0]["replacement"],
    js_argument_report["data"]["suggestions"][0]["replacement"]
  );
  assert!(
    native_argument_report["data"]["suggestions"][0]["origin_chain"]
      .as_array()
      .expect("origin chain should be an array")
      .iter()
      .any(|evidence| evidence["kind"] == "resolved-callsite-arguments" && evidence["slot"] == "schema.args.0"),
    "call-site proof evidence: {native_argument_report}"
  );
  assert_eq!(
    native_argument_report["data"]["suggestions"][0]["replacement"]["value"],
    serde_json::json!(["::", "'Fn", ["{}", [":return", "'Number"], [":args", ["[]", "'Number"]]]])
  );

  let applied = run_fix(
    &native_snapshot,
    &[
      "--rule",
      "synthesize-schema-v1",
      "--ns",
      "fix-command.main",
      "--def",
      "inferred-number",
      "--apply",
      "--allow-no-vcs",
      "--format",
      "json",
    ],
  );
  assert_success(&applied, "apply inferred schema");
  let argument_applied = run_fix(
    &native_snapshot,
    &[
      "--rule",
      "synthesize-schema-v1",
      "--ns",
      "fix-command.main",
      "--def",
      "inferred-add-one",
      "--apply",
      "--allow-no-vcs",
      "--format",
      "json",
    ],
  );
  assert_success(&argument_applied, "apply callsite-backed schema");
  let updated = fs::read_to_string(&native_snapshot).expect("updated snapshot should read");
  assert!(
    updated.contains("Fn (-> Number)") && updated.contains("Fn Number (-> Number)"),
    "snapshot:\n{updated}"
  );
  assert!(updated.contains("defn inferred-add-one (x) + x 1"));
  assert_success(
    &run_calcit(&native_snapshot, &["--check-only"]),
    "strict check after schema synthesis",
  );

  let repeated = run_fix(&native_snapshot, &args);
  assert_success(&repeated, "repeat schema synthesis");
  assert_eq!(parse_stdout(&repeated)["data"]["suggestions"].as_array().map(Vec::len), Some(0));
}

#[test]
fn schema_evidence_does_not_promote_nil_placeholders_or_type_slots() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/fix-command.cirru", &snapshot).expect("fixture should copy");

  for (target, source, schema) in [
    (
      "fix-command.main/evidence-pending",
      "quote $ def evidence-pending nil",
      Some("quote Dynamic"),
    ),
    (
      "fix-command.main/*evidence-cache",
      "quote $ defref *evidence-cache nil",
      Some("quote $ Ref Dynamic"),
    ),
    ("fix-command.main/*evidence-op", "quote $ deftype-slot :evidence-op", None),
  ] {
    assert_success(
      &run_calcit(&snapshot, &["edit", "def", target, "--input-format", "cirru", "--code", source]),
      "create placeholder definition",
    );
    if let Some(schema) = schema {
      assert_success(
        &run_calcit(&snapshot, &["edit", "schema", target, "--input-format", "cirru", "--code", schema]),
        "declare an open schema",
      );
    }
  }

  let output = run_calcit(&snapshot, &["analyze", "weak-types", "--schema-evidence", "--format", "json"]);
  assert_success(&output, "schema evidence report");
  let report = parse_stdout(&output);
  let candidates = report["data"]["evidence"]["schema_candidates"]
    .as_array()
    .expect("schema candidates should be an array");
  let candidate = |name: &str| {
    candidates
      .iter()
      .find(|candidate| candidate["definition"] == format!("fix-command.main/{name}"))
  };
  // A nil initializer is replaced later, so it never counts as exact evidence.
  for (name, slot) in [("evidence-pending", "schema"), ("*evidence-cache", "schema.item")] {
    let found = candidate(name).unwrap_or_else(|| panic!("{name} should have schema evidence"));
    assert_eq!(found["confidence"], "boundary-unknown", "{name}");
    assert!(
      found["evidence"].as_array().is_some_and(|items| {
        items
          .iter()
          .any(|item| (item["kind"] == "nil-placeholder" && item["slot"] == slot) || item["kind"] == "compiled-type-unavailable")
      }),
      "{name}: {found}"
    );
  }
  // A type slot declaration is not a value, so it gets no candidate.
  assert!(candidate("*evidence-op").is_none(), "{report}");
}

#[test]
fn schema_evidence_types_a_map_literal_definition_as_the_whole_map() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/fix-command.cirru", &snapshot).expect("fixture should copy");

  for (target, source) in [
    (
      "fix-command.main/evidence-site",
      "quote $ def evidence-site $ {} (:port 5021) (:title |Calcium)",
    ),
    (
      "fix-command.main/evidence-limits",
      "quote $ def evidence-limits $ {} (:min 1) (:max 9)",
    ),
  ] {
    assert_success(
      &run_calcit(&snapshot, &["edit", "def", target, "--input-format", "cirru", "--code", source]),
      "create map literal definition",
    );
    assert_success(
      &run_calcit(
        &snapshot,
        &["edit", "schema", target, "--input-format", "cirru", "--code", "quote Dynamic"],
      ),
      "declare an open schema",
    );
  }

  let output = run_calcit(&snapshot, &["analyze", "weak-types", "--schema-evidence", "--format", "json"]);
  assert_success(&output, "schema evidence report");
  let report = parse_stdout(&output);
  let candidates = report["data"]["evidence"]["schema_candidates"]
    .as_array()
    .expect("schema candidates should be an array");
  let inferred = |name: &str| {
    candidates
      .iter()
      .find(|candidate| candidate["definition"] == format!("fix-command.main/{name}"))
      .unwrap_or_else(|| panic!("{name} should have schema evidence"))["evidence"][0]["inferred"]
      .clone()
  };
  // The candidate describes the map, never the type of its last value.
  assert_eq!(inferred("evidence-site"), "map<:tag,dynamic>");
  assert_eq!(inferred("evidence-limits"), "map<:tag,:number>");
}

#[test]
fn schema_synthesis_types_side_effect_returns_and_literal_definitions() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/fix-command.cirru", &snapshot).expect("fixture should copy");

  for (target, source, schema) in [
    (
      "fix-command.main/evidence-log!",
      "quote $ defn evidence-log! () (println |log)",
      "quote $ Fn (-> Dynamic)",
    ),
    (
      "fix-command.main/evidence-done!",
      "quote $ defn evidence-done! () (println |done) &unit",
      "quote $ Fn (-> Dynamic)",
    ),
    (
      "fix-command.main/evidence-reset!",
      "quote $ defn evidence-reset! () (reset! *fix-person-calls 1)",
      "quote $ Fn (-> Dynamic)",
    ),
    (
      "fix-command.main/evidence-swap!",
      "quote $ defn evidence-swap! () (swap! *fix-person-calls inc)",
      "quote $ Fn (-> Dynamic)",
    ),
    (
      "fix-command.main/evidence-ratio",
      "quote $ def evidence-ratio 0.0174",
      "quote Dynamic",
    ),
    (
      "fix-command.main/evidence-label",
      "quote $ def evidence-label |label",
      "quote Dynamic",
    ),
    (
      "fix-command.main/evidence-steps",
      "quote $ def evidence-steps $ [] 1 2 3",
      "quote Dynamic",
    ),
    (
      "fix-command.main/evidence-names",
      "quote $ def evidence-names $ {} (:a |x) (:b |y)",
      "quote Dynamic",
    ),
  ] {
    assert_success(
      &run_calcit(&snapshot, &["edit", "def", target, "--input-format", "cirru", "--code", source]),
      "create evidence target",
    );
    assert_success(
      &run_calcit(&snapshot, &["edit", "schema", target, "--input-format", "cirru", "--code", schema]),
      "declare an open schema",
    );
  }

  let output = run_calcit(&snapshot, &["analyze", "weak-types", "--schema-evidence", "--format", "json"]);
  assert_success(&output, "schema evidence report");
  let report = parse_stdout(&output);
  let candidates = report["data"]["evidence"]["schema_candidates"]
    .as_array()
    .expect("schema candidates should be an array");
  let candidate = |name: &str| {
    candidates
      .iter()
      .find(|candidate| candidate["definition"] == format!("fix-command.main/{name}"))
      .unwrap_or_else(|| panic!("{name} should have schema evidence: {report}"))
  };
  let zero_arg_fn = |ret: &str| serde_json::json!(["::", "'Fn", ["{}", [":return", ret], [":args", ["[]"]]]]);
  // `println` and `&unit` end in Unit. Ref writes return the written value,
  // so `reset!`/`swap!` tails are typed by that value rather than Unit.
  for (name, expected) in [
    ("evidence-log!", zero_arg_fn("'Unit")),
    ("evidence-done!", zero_arg_fn("'Unit")),
    ("evidence-reset!", zero_arg_fn("'Number")),
    ("evidence-swap!", zero_arg_fn("'Number")),
    ("evidence-ratio", serde_json::json!(["::", "'Number"])),
    ("evidence-label", serde_json::json!(["::", "'String"])),
    ("evidence-steps", serde_json::json!(["::", "'List", "'Number"])),
    ("evidence-names", serde_json::json!(["::", "'Map", "'Tag", "'String"])),
  ] {
    let found = candidate(name);
    assert_eq!(found["confidence"], "exact", "{name}: {found}");
    assert_eq!(found["candidate"]["value"], expected, "{name}: {found}");
  }

  for name in ["evidence-log!", "evidence-reset!", "evidence-names"] {
    let applied = run_fix(
      &snapshot,
      &[
        "--rule",
        "synthesize-schema-v1",
        "--ns",
        "fix-command.main",
        "--def",
        name,
        "--apply",
        "--allow-no-vcs",
        "--format",
        "json",
      ],
    );
    assert_success(&applied, "apply synthesized schema");
  }
  let updated = fs::read_to_string(&snapshot).expect("updated snapshot should read");
  assert!(
    updated.contains("Fn (-> Unit)") && updated.contains("Fn (-> Number)") && updated.contains("Map Tag String"),
    "snapshot:\n{updated}"
  );
  assert_success(&run_calcit(&snapshot, &["--check-only"]), "strict check after schema synthesis");
}

#[test]
fn schema_evidence_reuses_schema_synthesis_and_reports_structural_candidates() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/fix-command.cirru", &snapshot).expect("fixture should copy");

  for (args, context) in [
    (
      vec![
        "edit",
        "def",
        "fix-command.main/evidence-number",
        "--code",
        "quote $ defn evidence-number () + 1 2",
      ],
      "create exact evidence target",
    ),
    (
      vec![
        "edit",
        "schema",
        "fix-command.main/evidence-number",
        "--code",
        "quote $ Fn (-> Dynamic)",
      ],
      "structure exact evidence schema",
    ),
    (
      vec![
        "edit",
        "def",
        "fix-command.main/evidence-add-one",
        "--code",
        "quote $ defn evidence-add-one (x) + x 1",
      ],
      "create usage-derived evidence target",
    ),
    (
      vec![
        "edit",
        "schema",
        "fix-command.main/evidence-add-one",
        "--code",
        "quote $ Fn Dynamic (-> Dynamic)",
      ],
      "structure usage-derived evidence schema",
    ),
    (
      vec![
        "edit",
        "def",
        "fix-command.main/use-evidence-add-one",
        "--code",
        "quote $ defn use-evidence-add-one () (evidence-add-one 2)",
      ],
      "create schema evidence callsite",
    ),
    (
      vec![
        "edit",
        "schema",
        "fix-command.main/use-evidence-add-one",
        "--code",
        "quote $ Fn (-> Number)",
      ],
      "type schema evidence callsite",
    ),
    (
      vec![
        "edit",
        "def",
        "fix-command.main/conflicting-evidence",
        "--code",
        "quote $ defn conflicting-evidence (x) 1",
      ],
      "create conflicting evidence target",
    ),
    (
      vec![
        "edit",
        "schema",
        "fix-command.main/conflicting-evidence",
        "--code",
        "quote $ Fn Dynamic (-> Dynamic)",
      ],
      "structure conflicting evidence schema",
    ),
    (
      vec![
        "edit",
        "def",
        "fix-command.main/use-conflicting-number",
        "--code",
        "quote $ defn use-conflicting-number () (conflicting-evidence 1)",
      ],
      "create numeric conflicting callsite",
    ),
    (
      vec![
        "edit",
        "schema",
        "fix-command.main/use-conflicting-number",
        "--code",
        "quote $ Fn (-> Number)",
      ],
      "type numeric conflicting callsite",
    ),
    (
      vec![
        "edit",
        "def",
        "fix-command.main/use-conflicting-string",
        "--code",
        "quote $ defn use-conflicting-string () (conflicting-evidence |x)",
      ],
      "create string conflicting callsite",
    ),
    (
      vec![
        "edit",
        "schema",
        "fix-command.main/use-conflicting-string",
        "--code",
        "quote $ Fn (-> Number)",
      ],
      "type string conflicting callsite",
    ),
    (
      vec![
        "edit",
        "def",
        "fix-command.main/person-a",
        "--code",
        "quote $ defn person-a () ({} (:name |Ada) (:age 1))",
      ],
      "create first repeated map shape",
    ),
    (
      vec![
        "edit",
        "schema",
        "fix-command.main/person-a",
        "--code",
        "quote $ Fn (-> $ Map Tag Dynamic)",
      ],
      "type first repeated map shape",
    ),
    (
      vec![
        "edit",
        "def",
        "fix-command.main/person-b",
        "--code",
        "quote $ defn person-b () ({} (:name |Bob) (:age 2))",
      ],
      "create second repeated map shape",
    ),
    (
      vec![
        "edit",
        "schema",
        "fix-command.main/person-b",
        "--code",
        "quote $ Fn (-> $ Map Tag Dynamic)",
      ],
      "type second repeated map shape",
    ),
    (
      vec![
        "edit",
        "def",
        "fix-command.main/summarize-evidence",
        "--code",
        "quote $ defn summarize-evidence (x)\n  match x\n    (:ok value) value\n    (:err message) message",
      ],
      "create dispatch evidence",
    ),
    (
      vec![
        "edit",
        "schema",
        "fix-command.main/summarize-evidence",
        "--code",
        "quote $ Fn Dynamic (-> Dynamic)",
      ],
      "structure dispatch evidence schema",
    ),
  ] {
    assert_success(&run_calcit(&snapshot, &args), context);
  }

  for (target, source, schema) in [
    (
      "fix-command.main/macro-observed",
      "quote $ defn macro-observed (x) 1",
      Some("quote $ Fn Dynamic (-> Dynamic)"),
    ),
    (
      "fix-command.main/use-macro-observed",
      "quote $ defn use-macro-observed () (macro-observed 2)",
      Some("quote $ Fn (-> Number)"),
    ),
    (
      "fix-command.main/expand-macro-observed",
      "quote $ defmacro expand-macro-observed () macro-observed 3",
      None,
    ),
  ] {
    assert_success(
      &run_calcit(&snapshot, &["edit", "def", target, "--input-format", "cirru", "--code", source]),
      "create shared-inventory macro boundary",
    );
    if let Some(schema) = schema {
      assert_success(
        &run_calcit(&snapshot, &["edit", "schema", target, "--input-format", "cirru", "--code", schema]),
        "declare the existing open macro-observed contract",
      );
    }
  }
  let original = fs::read(&snapshot).unwrap();
  let output = run_calcit(&snapshot, &["analyze", "weak-types", "--schema-evidence", "--format", "json"]);
  assert_success(&output, "schema evidence report");
  let report = parse_stdout(&output);
  assert_eq!(report["schema_version"], 9);
  assert_eq!(report["data"]["filters"]["schema_evidence"], true);
  let schemas = report["data"]["evidence"]["schema_candidates"]
    .as_array()
    .expect("schema candidates should be an array");
  for name in ["evidence-number", "evidence-add-one", "conflicting-evidence", "macro-observed"] {
    let single = run_fix(
      &snapshot,
      &[
        "--rule",
        "synthesize-schema-v1",
        "--ns",
        "fix-command.main",
        "--def",
        name,
        "--format",
        "json",
      ],
    );
    assert_success(&single, "compare bulk inventory to fresh single-target evidence");
    let single = parse_stdout(&single);
    let candidate = schemas
      .iter()
      .find(|candidate| candidate["definition"] == format!("fix-command.main/{name}"))
      .expect("each open schema should retain its bulk evidence");
    assert_eq!(candidate["evidence"], single["data"]["suggestions"][0]["origin_chain"]);
    assert_eq!(candidate["candidate"], single["data"]["suggestions"][0]["replacement"]);
    if name == "macro-observed" {
      assert_eq!(candidate["confidence"], "boundary-unknown");
      assert_eq!(single["data"]["suggestions"][0]["applicability"], "needs-review");
    }
  }
  assert_eq!(fs::read(&snapshot).unwrap(), original, "inventory reuse must not write source");
  assert!(
    schemas
      .iter()
      .any(|candidate| { candidate["definition"] == "fix-command.main/evidence-number" && candidate["confidence"] == "exact" })
  );
  assert!(
    schemas.iter().any(|candidate| {
      candidate["definition"] == "fix-command.main/conflicting-evidence"
        && candidate["confidence"] == "conflict"
        && candidate["evidence"]
          .as_array()
          .is_some_and(|evidence| evidence.iter().any(|item| item["kind"] == "conflicting-callsite-arguments"))
    }),
    "schema candidates: {schemas:?}"
  );
  assert!(schemas.iter().any(|candidate| {
    candidate["definition"] == "fix-command.main/evidence-add-one"
      && candidate["confidence"] == "usage-derived"
      && candidate["affected_usages"].as_array().is_some_and(|usages| {
        usages
          .iter()
          .any(|usage| usage.as_str().is_some_and(|path| path.contains("use-evidence-add-one")))
      })
  }));
  assert!(
    report["data"]["evidence"]["map_shapes"].as_array().is_some_and(|candidates| {
      candidates.iter().any(|candidate| {
        candidate["fields"]
          .as_array()
          .is_some_and(|fields| fields.iter().any(|field| field["name"] == ":name"))
          && candidate["evidence_paths"].as_array().is_some_and(|paths| paths.len() >= 2)
      })
    }),
    "map shape evidence: {}",
    report["data"]["evidence"]["map_shapes"]
  );
  assert!(
    report["data"]["evidence"]["dispatch"].as_array().is_some_and(|candidates| {
      candidates
        .iter()
        .any(|candidate| candidate["variants"] == serde_json::json!([":err", ":ok"]))
    }),
    "dispatch evidence: {}",
    report["data"]["evidence"]["dispatch"]
  );

  let summary = run_calcit(
    &snapshot,
    &["analyze", "weak-types", "--schema-evidence", "--summary-only", "--format", "json"],
  );
  assert_success(&summary, "schema evidence summary");
  let summary = parse_stdout(&summary);
  assert!(
    summary["data"]["summary"]["schema_candidates"]
      .as_u64()
      .is_some_and(|count| count > 0)
  );
  assert_eq!(summary["data"]["evidence"]["schema_candidates"], serde_json::json!([]));
  assert_eq!(summary["data"]["evidence"]["map_shapes"], serde_json::json!([]));
  assert_eq!(summary["data"]["evidence"]["dispatch"], serde_json::json!([]));

  let edn = run_calcit(
    &snapshot,
    &["analyze", "weak-types", "--schema-evidence", "--summary-only", "--format", "edn"],
  );
  assert_success(&edn, "schema evidence Cirru EDN summary");
  assert!(matches!(
    cirru_edn::parse(String::from_utf8_lossy(&edn.stdout).as_ref()),
    Ok(cirru_edn::Edn::Map(_))
  ));

  let workflow = run_fix(&snapshot, &["--workflow", "strict", "--format", "json"]);
  assert!(
    !workflow.status.success(),
    "schema candidates do not discharge existing compiler obligations"
  );
  let workflow = parse_stdout(&workflow);
  assert_eq!(workflow["data"]["workflow"]["status"], "requires-review");
  assert_migration_fixture_contract_diagnostics(&workflow, false);
  assert!(
    workflow["data"]["workflow"]["review_required"]["schema_candidates"]
      .as_array()
      .is_some_and(|candidates| !candidates.is_empty())
  );
  assert!(
    workflow["data"]["workflow"]["review_required"]["structural_candidates"]["map_shapes"]
      .as_array()
      .is_some_and(|candidates| !candidates.is_empty())
  );
}

#[test]
fn schema_synthesis_does_not_treat_sample_namespaces_as_argument_proof() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/fix-command.cirru", &snapshot).expect("fixture should copy");

  for (args, context) in [
    (
      vec![
        "edit",
        "def",
        "fix-command.main/sample-observed",
        "--code",
        "quote $ defn sample-observed (x) 1",
      ],
      "create schema target",
    ),
    (vec!["edit", "add-ns", "fix-command.test"], "create test namespace"),
    (
      vec![
        "edit",
        "def",
        "fix-command.test/use-sample-observed",
        "--code",
        "quote $ defn use-sample-observed () (fix-command.main/sample-observed 2)",
      ],
      "create test-only callsite",
    ),
    (vec!["edit", "add-ns", "fix-command.examples"], "create example namespace"),
    (
      vec![
        "edit",
        "def",
        "fix-command.examples/show-sample-observed",
        "--code",
        "quote $ defn show-sample-observed () (fix-command.main/sample-observed 3)",
      ],
      "create example-only callsite",
    ),
  ] {
    assert_success(&run_calcit(&snapshot, &args), context);
  }

  let preview = run_fix(
    &snapshot,
    &[
      "--rule",
      "synthesize-schema-v1",
      "--ns",
      "fix-command.main",
      "--def",
      "sample-observed",
      "--format",
      "json",
    ],
  );
  assert_success(&preview, "sample-only schema preview");
  let report = parse_stdout(&preview);
  assert_eq!(report["data"]["suggestions"][0]["applicability"], "needs-review");
  assert_eq!(
    report["data"]["suggestions"][0]["origin_chain"][0]["unresolved_slots"],
    serde_json::json!(["schema.args.0"])
  );
  assert!(
    report["data"]["suggestions"][0]["origin_chain"]
      .as_array()
      .expect("origin chain should be an array")
      .iter()
      .all(|evidence| evidence["kind"] != "resolved-callsite-arguments")
  );
}

#[test]
fn schema_synthesis_does_not_invent_a_wasm_import_return_type() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/fix-command.cirru", &snapshot).expect("fixture should copy");

  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "def",
        "fix-command.main/imported-value",
        "--code",
        "quote $ defwasm-import imported-value (x) |host |read-value",
      ],
    ),
    "create untyped WASM import",
  );
  let preview = run_fix(
    &snapshot,
    &[
      "--rule",
      "synthesize-schema-v1",
      "--ns",
      "fix-command.main",
      "--def",
      "imported-value",
      "--format",
      "json",
    ],
  );
  assert!(!preview.status.success());
  assert!(
    String::from_utf8_lossy(&preview.stderr).contains("could not recover static implementation evidence"),
    "stderr:\n{}",
    String::from_utf8_lossy(&preview.stderr)
  );
}

#[test]
fn schema_synthesis_preserves_precise_ref_shape_and_partial_holes() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::copy("tests/fixtures/fix-command.cirru", &snapshot).expect("fixture should copy");

  // This test explicitly requests a migration from an open declaration;
  // ordinary consumers in the shared fixture use its precise Ref contract.
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "schema",
        "fix-command.main/*fix-person-calls",
        "--input-format",
        "cirru",
        "--code",
        "quote Dynamic",
      ],
    ),
    "prepare explicit Dynamic ref for schema synthesis",
  );

  let atom_preview = run_fix(
    &snapshot,
    &[
      "--rule",
      "synthesize-schema-v1",
      "--ns",
      "fix-command.main",
      "--def",
      "*fix-person-calls",
      "--format",
      "json",
    ],
  );
  assert_success(&atom_preview, "atom schema preview");
  let atom_report = parse_stdout(&atom_preview);
  assert_eq!(
    atom_report["data"]["suggestions"][0]["replacement"]["value"],
    serde_json::json!(["::", "'Ref", "'Number"])
  );

  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "def",
        "fix-command.main/option-struct-slot",
        "--code",
        "quote $ defn option-struct-slot (person) (get person 0)",
      ],
    ),
    "create option-struct-slot fixture",
  );
  assert_success(
    &run_calcit(
      &snapshot,
      &[
        "edit",
        "schema",
        "fix-command.main/option-struct-slot",
        "--code",
        "quote $ Fn (calcit.core/Option fix-command.main/FixPerson) (-> Dynamic)",
      ],
    ),
    "set option-struct-slot schema",
  );
  let before = fs::read(&snapshot).expect("fixture bytes should read");
  let partial = run_fix(
    &snapshot,
    &[
      "--rule",
      "synthesize-schema-v1",
      "--ns",
      "fix-command.main",
      "--def",
      "option-struct-slot",
      "--apply",
      "--allow-no-vcs",
      "--format",
      "json",
    ],
  );
  assert_success(&partial, "partial schema preview");
  let partial_report = parse_stdout(&partial);
  assert_eq!(partial_report["data"]["changed"], false);
  assert_eq!(partial_report["data"]["suggestions"][0]["applicability"], "needs-review");
  assert_eq!(
    partial_report["data"]["suggestions"][0]["origin_chain"][0]["unresolved_slots"],
    serde_json::json!(["schema.return.type-args.0"])
  );
  assert_eq!(fs::read(&snapshot).expect("fixture bytes should reread"), before);

  for (target, code) in [
    ("fix-command.main/inferred-identity", "quote $ defn inferred-identity (x) 1"),
    (
      "fix-command.main/use-identity-number",
      "quote $ defn use-identity-number () (inferred-identity 1)",
    ),
    (
      "fix-command.main/use-identity-string",
      "quote $ defn use-identity-string () (inferred-identity |x)",
    ),
  ] {
    assert_success(
      &run_calcit(&snapshot, &["edit", "def", target, "--code", code]),
      "create conflicting callsite fixture",
    );
  }
  let conflicting = run_fix(
    &snapshot,
    &[
      "--rule",
      "synthesize-schema-v1",
      "--ns",
      "fix-command.main",
      "--def",
      "inferred-identity",
      "--format",
      "json",
    ],
  );
  assert_success(&conflicting, "conflicting callsite schema preview");
  let conflicting_report = parse_stdout(&conflicting);
  assert_eq!(conflicting_report["data"]["changed"], false);
  assert_eq!(conflicting_report["data"]["suggestions"][0]["applicability"], "needs-review");
  assert_eq!(
    conflicting_report["data"]["suggestions"][0]["origin_chain"][0]["unresolved_slots"],
    serde_json::json!(["schema.args.0"])
  );

  for (target, code) in [
    ("fix-command.main/macro-observed", "quote $ defn macro-observed (x) 1"),
    (
      "fix-command.main/use-macro-observed",
      "quote $ defn use-macro-observed () (macro-observed 2)",
    ),
    (
      "fix-command.main/expand-macro-observed",
      "quote $ defmacro expand-macro-observed () macro-observed 3",
    ),
  ] {
    assert_success(
      &run_calcit(&snapshot, &["edit", "def", target, "--code", code]),
      "create macro-boundary schema fixture",
    );
  }
  let macro_boundary = run_fix(
    &snapshot,
    &[
      "--rule",
      "synthesize-schema-v1",
      "--ns",
      "fix-command.main",
      "--def",
      "macro-observed",
      "--format",
      "json",
    ],
  );
  assert_success(&macro_boundary, "macro-boundary schema preview");
  let macro_report = parse_stdout(&macro_boundary);
  assert_eq!(macro_report["data"]["suggestions"][0]["applicability"], "needs-review");
  assert_eq!(
    macro_report["data"]["suggestions"][0]["origin_chain"][0]["unresolved_slots"],
    serde_json::json!(["schema.args.0"])
  );

  for (args, context) in [
    (
      vec![
        "edit",
        "def",
        "fix-command.main/attached-observed",
        "--code",
        "quote $ defn attached-observed (x) 1",
      ],
      "create attached-source schema target",
    ),
    (
      vec![
        "edit",
        "def",
        "fix-command.main/use-attached-observed",
        "--code",
        "quote $ defn use-attached-observed () (attached-observed 2)",
      ],
      "create ordinary attached-source callsite",
    ),
    (
      vec![
        "edit",
        "add-test",
        "fix-command.main/use-attached-observed",
        "rejects-string",
        "--code",
        "quote $ = (attached-observed |x) 1",
      ],
      "create conflicting attached test",
    ),
  ] {
    assert_success(&run_calcit(&snapshot, &args), context);
  }
  let attached_conflict = run_fix(
    &snapshot,
    &[
      "--rule",
      "synthesize-schema-v1",
      "--ns",
      "fix-command.main",
      "--def",
      "attached-observed",
      "--format",
      "json",
    ],
  );
  assert!(!attached_conflict.status.success());
  assert!(String::from_utf8_lossy(&attached_conflict.stderr).contains("test `rejects-string`"));
}
