//! Phase 6 in-process regression tests migrated from `scripts/check-known-assertion.mjs`
//! (Parts 1–12 positive proof audits, WASM/WASI scalar & codegen rejection matrices,
//! core-caller contracts, and source-core predicate override checks).
//!
//! Every helper acquires `InProcessSession::new()` before loading snapshot data,
//! guaranteeing zero cross-test concurrency races under default parallel test execution.

use calcit::test_support::{CheckOptions, CheckOutcome};
use cirru_edn::Edn;
use cirru_parser::Cirru;

use crate::in_process::{
  add_edn_import, add_edn_ns, check_all_defs_edn_doc, check_default_edn_doc, check_edn_doc_with, check_proof_targets_edn_doc,
  eval_default_edn_doc, format_check_diagnostics, format_eval_diagnostics, get_edn_def_entry_cirru, parse_quoted_cirru, set_edn_def,
  set_edn_def_cirru, set_edn_default_entry_fns, set_edn_schema, set_edn_schema_cirru,
};

fn load_edn_file(path: &str) -> Edn {
  let content = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("failed to read `{path}`: {e}"));
  cirru_edn::parse(&content).unwrap_or_else(|e| panic!("failed to parse EDN `{path}`: {e}"))
}

fn format_diagnostics_with_stack(outcome: &CheckOutcome) -> String {
  let mut out = format_check_diagnostics(outcome);
  if let Some(err) = &outcome.error {
    for warning in err.warnings.iter() {
      out.push('\n');
      out.push_str(&warning.to_string());
    }
    for frame in err.stack.0.iter() {
      out.push('\n');
      out.push_str(&frame.to_string());
    }
  }
  out
}

fn proof_all_defs_opts() -> CheckOptions {
  CheckOptions::new()
    .with_proof_audit(true)
    .with_assertion_proof(true)
    .with_all_defs(true)
}

fn assert_targets_clean(doc: &Edn, libs: &[&Edn], targets: &[(&str, &str)], context: &str) {
  let results = check_proof_targets_edn_doc(doc, libs, targets);
  for (id, outcome) in results {
    assert!(
      outcome.is_ok(),
      "{context}: expected `{id}` to pass proof audit, got:\n{}",
      format_diagnostics_with_stack(&outcome)
    );
  }
}

/// Check that all warnings/errors in `outcome` outside `calcit.core` macros are clean.
fn assert_project_outcome_ok(outcome: &CheckOutcome, context: &str) {
  assert!(
    outcome.error.is_none(),
    "{context}: unexpected error:\n{}",
    format_diagnostics_with_stack(outcome)
  );
  let user_warnings: Vec<String> = outcome
    .warnings
    .iter()
    .chain(outcome.blocking_advisories.iter())
    .filter(|w| w.location().ns.as_ref() != calcit::calcit::CORE_NS)
    .map(ToString::to_string)
    .collect();
  assert!(
    user_warnings.is_empty(),
    "{context}: unexpected project diagnostics:\n{}",
    user_warnings.join("\n")
  );
}

fn rename_defn_cirru(code: &Cirru, new_name: &str) -> Cirru {
  let Cirru::List(mut items) = code.clone() else {
    panic!("expected defn list, got {code:?}");
  };
  assert!(items.len() >= 2, "expected defn with name, got {items:?}");
  items[1] = Cirru::leaf(new_name);
  Cirru::List(items)
}

fn empty_evidence_snapshot() -> Edn {
  let edn_src = r#"
{} (:about "|in-process phase 6 evidence snapshot") (:package |calcit)
  :entries $ {}
    :default $ {}
      :init-fn |calcit.assert-evidence/run-tests
      :mode :native
      :reload-fn |calcit.assert-evidence/run-tests
      :version |0.0.1
  :files $ {}
    |calcit.assert-evidence $ %{} :FileEntry
      :defs $ {}
        |run-tests $ %{} :CodeEntry
          :doc |
          :code $ quote
            defwasm-export run-tests () 1
          :examples $ []
          :schema $ quote
            Fn (-> Number) (:open :reflect)
      :ns $ %{} :NsEntry
        :doc |
        :code $ quote
          ns calcit.assert-evidence
"#;
  cirru_edn::parse(edn_src).expect("base evidence snapshot EDN should parse")
}

/// Part 1 (#2310, #2319, #2121): real core callers (`&list:find-last-index`, `&fn:map`, `&list:apply`),
/// contextual mapper definitions, `FieldBox`, and their negative proof contracts.
#[test]
fn p6_part1_core_caller_and_contextual_mapper_proofs() {
  let core_doc = load_edn_file("crates/calcit-core/cirru/calcit-core.cirru");
  let inference_doc = load_edn_file("calcit/test-types-inference.cirru");
  let add_doc = load_edn_file("calcit/add.cirru");

  // 1. #2310 & #2319: reverse-index (`&list:find-last-index`) and fn-map-copy (`&fn:map`)
  let (rev_code, rev_schema) = get_edn_def_entry_cirru(&core_doc, "calcit.core", "&list:find-last-index");
  let (fn_map_code, fn_map_schema) = get_edn_def_entry_cirru(&core_doc, "calcit.core", "&fn:map");

  let mut reverse_doc = add_doc.clone();
  set_edn_def_cirru(
    &mut reverse_doc,
    "app.main",
    "reverse-index",
    rename_defn_cirru(&rev_code, "reverse-index"),
    true,
  );
  set_edn_schema_cirru(&mut reverse_doc, "app.main", "reverse-index", rev_schema);
  set_edn_def_cirru(
    &mut reverse_doc,
    "app.main",
    "fn-map-copy",
    rename_defn_cirru(&fn_map_code, "fn-map-copy"),
    true,
  );
  set_edn_schema_cirru(&mut reverse_doc, "app.main", "fn-map-copy", fn_map_schema);
  set_edn_def(
    &mut reverse_doc,
    "app.main",
    "main!",
    "quote $ defn main! ()\n  assert= (Option :some 2) $ reverse-index ([] 1 2 3) $ fn (value) $ > value 1\n  , &unit",
    true,
  );
  set_edn_schema(&mut reverse_doc, "app.main", "main!", "quote $ Fn (-> Unit)");
  set_edn_default_entry_fns(&mut reverse_doc, "app.main/main!", "app.main/main!");

  let outcome = check_edn_doc_with(&reverse_doc, &proof_all_defs_opts());
  assert_project_outcome_ok(&outcome, "core caller positive proof");
  assert_targets_clean(
    &reverse_doc,
    &[],
    &[("app.main", "reverse-index"), ("app.main", "fn-map-copy")],
    "part1 core callers",
  );
  let eval = eval_default_edn_doc(&reverse_doc, &CheckOptions::new());
  assert!(
    eval.is_ok(),
    "reverse-index native eval failed:\n{}",
    format_eval_diagnostics(&eval)
  );

  // Negative: opaque-function must fail with E_FN_RETURN_UNPROVEN
  let mut opaque_doc = reverse_doc.clone();
  set_edn_def(&mut opaque_doc, "app.main", "fn-map-copy", "quote $ defn fn-map-copy (h) h", true);
  set_edn_schema(
    &mut opaque_doc,
    "app.main",
    "fn-map-copy",
    "quote $ Fn AnyFn (-> (Fn A (-> C))) (:generics A C) (:open :reflect)",
  );
  let opaque_outcome = check_edn_doc_with(&opaque_doc, &proof_all_defs_opts());
  assert!(!opaque_outcome.is_ok(), "opaque-function must be rejected");
  let opaque_diag = format_diagnostics_with_stack(&opaque_outcome);
  assert!(
    opaque_diag.contains("E_FN_RETURN_UNPROVEN"),
    "opaque-function missing E_FN_RETURN_UNPROVEN:\n{opaque_diag}"
  );

  // 2. #2121: contextual-map-output (`map-through-callback`, `map-through-method`, `apply-list`) & `FieldBox`
  let mut mapper_doc = add_doc;
  for (src_doc, src_ns, src_def, target) in [
    (
      &inference_doc,
      "test-types-inference.main",
      "map-through-callback",
      "map-through-callback",
    ),
    (
      &inference_doc,
      "test-types-inference.main",
      "map-through-method",
      "map-through-method",
    ),
    (&core_doc, "calcit.core", "&list:apply", "apply-list"),
  ] {
    let (code, schema) = get_edn_def_entry_cirru(src_doc, src_ns, src_def);
    set_edn_def_cirru(&mut mapper_doc, "app.main", target, rename_defn_cirru(&code, target), true);
    set_edn_schema_cirru(&mut mapper_doc, "app.main", target, schema);
  }
  set_edn_def(
    &mut mapper_doc,
    "app.main",
    "FieldBox",
    "quote $ defstruct FieldBox ([] T S) (:items $ List T) (:seed S)",
    true,
  );
  set_edn_schema(&mut mapper_doc, "app.main", "FieldBox", "quote StructDef");
  set_edn_def(
    &mut mapper_doc,
    "app.main",
    "empty-field-box",
    "quote $ defn empty-field-box (seed)\n  FieldBox :items ([]) :seed seed",
    true,
  );
  set_edn_schema(
    &mut mapper_doc,
    "app.main",
    "empty-field-box",
    "quote $ Fn S (-> $ app.main/FieldBox T S) (:generics T S)",
  );
  set_edn_def(&mut mapper_doc, "app.main", "main!", "quote $ defn main! ()\n  , &unit", true);
  set_edn_schema(&mut mapper_doc, "app.main", "main!", "quote $ Fn (-> Unit)");
  set_edn_default_entry_fns(&mut mapper_doc, "app.main/main!", "app.main/main!");

  let mapper_outcome = check_edn_doc_with(&mapper_doc, &proof_all_defs_opts());
  assert_project_outcome_ok(&mapper_outcome, "contextual-map-output positive proof");
  assert_targets_clean(
    &mapper_doc,
    &[],
    &[
      ("app.main", "map-through-callback"),
      ("app.main", "map-through-method"),
      ("app.main", "apply-list"),
      ("app.main", "empty-field-box"),
    ],
    "part1 contextual mapper",
  );

  // Negative: wrong-output-owner must fail with E_ERASED_GENERIC_RELATION
  set_edn_def(
    &mut mapper_doc,
    "app.main",
    "wrong-output-owner",
    "quote $ defn wrong-output-owner (xs f)\n  .map xs $ fn (value) $ f value",
    true,
  );
  set_edn_schema(
    &mut mapper_doc,
    "app.main",
    "wrong-output-owner",
    "quote $ Fn (List T) (Fn T (-> U)) (-> (List T)) (:generics T U)",
  );
  let wrong_owner = check_edn_doc_with(&mapper_doc, &proof_all_defs_opts());
  assert!(!wrong_owner.is_ok(), "wrong-output-owner must be rejected");
  let wrong_diag = format_diagnostics_with_stack(&wrong_owner);
  assert!(
    wrong_diag.contains("E_ERASED_GENERIC_RELATION"),
    "wrong-output-owner missing E_ERASED_GENERIC_RELATION:\n{wrong_diag}"
  );
}

/// Parts 2 & 3: positive proof audits for `test-enum.cirru` (7 defs), `test-traits.cirru` (8 defs),
/// and `test-types-inference.cirru` bounded-identity definitions (14 defs + strict copy check).
#[test]
fn p6_part2_and_part3_positive_proof_audits() {
  // Part 2: 7 test-enum.main definitions
  let enum_doc = load_edn_file("calcit/test-enum.cirru");
  assert_targets_clean(
    &enum_doc,
    &[],
    &[
      ("test-enum.main", "render-short-recursive"),
      ("test-enum.main", "read-declared-payload"),
      ("test-enum.main", "unwrap-recursive-envelope"),
      ("test-enum.main", "read-caller-payload"),
      ("test-enum.main", "read-local-type"),
      ("test-enum.main", "read-local-shadow"),
      ("test-enum.main", "read-shadowed-local-type"),
    ],
    "part2 test-enum concrete-return-proof-v1",
  );

  // Part 3: 8 test-traits definitions
  let traits_doc = load_edn_file("calcit/test-traits.cirru");
  assert_targets_clean(
    &traits_doc,
    &[],
    &[
      ("test-traits.main", "describe-greeting"),
      ("test-traits.main", "test-deftrait"),
      ("test-traits.main", "test-debug-trait"),
      ("test-traits.main", "test-impl-precedence-order"),
      ("test-traits.main", "GreetingImpl"),
      ("test-traits.main", "LabeledImpl"),
      ("test-traits.struct-left", "read-origin-point"),
      ("test-traits.main", "retain-trait-metadata"),
    ],
    "part3 test-traits concrete-return-proof-v1",
  );

  // Part 3: 14 bounded-identity definitions in test-types-inference.cirru + strict copy check
  let inference_doc = load_edn_file("calcit/test-types-inference.cirru");
  let bounded_defs = [
    "bounded-identity",
    "bounded-slice",
    "bounded-forward",
    "bounded-local-map",
    "bounded-multiple",
    "bounded-shadow-capture",
    "bounded-map",
    "renamed-option-payload",
    "renamed-captured-option-payload",
    "renamed-inherited-count",
    "same-named-inherited-count",
    "crossed-binder-first",
    "inherited-rest-binders",
    "renamed-inherited-empty",
  ];
  let targets: Vec<(&str, &str)> = bounded_defs.iter().map(|def| ("test-types-inference.main", *def)).collect();
  assert_targets_clean(&inference_doc, &[], &targets, "part3 bounded-identity");

  let mut strict_doc = load_edn_file("calcit/add.cirru");
  for def in bounded_defs {
    let (code, schema) = get_edn_def_entry_cirru(&inference_doc, "test-types-inference.main", def);
    set_edn_def_cirru(&mut strict_doc, "app.main", def, code, true);
    set_edn_schema_cirru(&mut strict_doc, "app.main", def, schema);
  }
  set_edn_def(
    &mut strict_doc,
    "app.main",
    "main!",
    "quote $ defn main! ()\n  bounded-map $ [] 1 2\n  , &unit",
    true,
  );
  set_edn_schema(&mut strict_doc, "app.main", "main!", "quote $ Fn (-> Unit)");
  set_edn_default_entry_fns(&mut strict_doc, "app.main/main!", "app.main/main!");

  let strict_outcome = check_edn_doc_with(&strict_doc, &proof_all_defs_opts());
  assert_project_outcome_ok(&strict_outcome, "part3 bounded-strict copy");
}

/// Part 4: native capability Unit signatures, #2048 directory positive wrappers, #2148 guarded-struct-match
/// (native eval + strict proof + caught-match rejection), and #2114 js-array-spread positive/negative proofs.
#[test]
fn p6_part4_native_capability_directory_guarded_match_and_js_spread_proofs() {
  let def_value_doc = load_edn_file("tests/fixtures/def-value-schema.cirru");
  let add_doc = load_edn_file("calcit/add.cirru");

  // 1. Native capability wrapper signatures (4 defs returning Unit)
  {
    let mut doc = def_value_doc.clone();
    add_edn_ns(&mut doc, "app.native-contract");
    for (name, params, body, schema) in [
      (
        "resolve-unit",
        "response value",
        ".resolve! response value",
        "quote $ Fn FfiResponse T (-> Unit) (:generics T)",
      ),
      (
        "reject-unit",
        "response value",
        ".reject! response value",
        "quote $ Fn FfiResponse T (-> Unit) (:generics T)",
      ),
      ("cancel-unit", "task", ".cancel! task", "quote $ Fn FfiTask (-> Unit)"),
      (
        "cancel-reason-unit",
        "task reason",
        ".cancel-with! task reason",
        "quote $ Fn FfiTask T (-> Unit) (:generics T)",
      ),
    ] {
      set_edn_def(
        &mut doc,
        "app.native-contract",
        name,
        &format!("quote $ defn {name} ({params}) ({body})"),
        false,
      );
      set_edn_schema(&mut doc, "app.native-contract", name, schema);
    }
    assert_targets_clean(
      &doc,
      &[],
      &[
        ("app.native-contract", "resolve-unit"),
        ("app.native-contract", "reject-unit"),
        ("app.native-contract", "cancel-unit"),
        ("app.native-contract", "cancel-reason-unit"),
      ],
      "part4 native capability signatures",
    );
  }

  // 2. #2048 directory-result positive wrappers + wrong-element negative
  {
    let mut doc = add_doc.clone();
    set_edn_default_entry_fns(&mut doc, "app.main/main!", "app.main/main!");
    set_edn_def(
      &mut doc,
      "app.main",
      "main!",
      "quote $ defn main! () (.read-dir $ fs:path |unused)",
      true,
    );
    set_edn_schema(
      &mut doc,
      "app.main",
      "main!",
      "quote $ Fn (-> (Result (List FsPath) String)) (:features :io)",
    );
    set_edn_def(
      &mut doc,
      "app.main",
      "NumberPath",
      "quote $ def NumberPath $ defstruct NumberPath (:value Number)",
      false,
    );
    set_edn_schema(&mut doc, "app.main", "NumberPath", "quote StructDef");
    set_edn_def(
      &mut doc,
      "app.main",
      "DirectoryChild",
      "quote $ def DirectoryChild $ defstruct DirectoryChild (:value String)",
      false,
    );
    set_edn_schema(&mut doc, "app.main", "DirectoryChild", "quote StructDef");
    for (name, args, body, schema) in [
      (
        "method",
        "path",
        ".read-dir $ fs:path path",
        "quote $ Fn String (-> (Result (List FsPath) String)) (:features :io)",
      ),
      (
        "typed-receiver",
        "path",
        ".read-dir path",
        "quote $ Fn FsPath (-> (Result (List FsPath) String)) (:features :io)",
      ),
      (
        "direct",
        "path",
        "&fs-read-dir Result DirectoryChild path |read-failed",
        "quote $ Fn String (-> (Result (List DirectoryChild) String)) (:features :io)",
      ),
      (
        "aliased",
        "path",
        "let ((result Result) (child DirectoryChild)) (&fs-read-dir result child path |read-failed)",
        "quote $ Fn String (-> (Result (List DirectoryChild) String)) (:features :io)",
      ),
    ] {
      set_edn_def(&mut doc, "app.main", name, &format!("quote $ defn {name} ({args}) ({body})"), false);
      set_edn_schema(&mut doc, "app.main", name, schema);
    }
    let dir_outcome = check_edn_doc_with(&doc, &proof_all_defs_opts());
    assert_project_outcome_ok(&dir_outcome, "directory positive proof");
    assert_targets_clean(
      &doc,
      &[],
      &[
        ("app.main", "method"),
        ("app.main", "typed-receiver"),
        ("app.main", "direct"),
        ("app.main", "aliased"),
      ],
      "part4 directory wrappers",
    );

    set_edn_def(
      &mut doc,
      "app.main",
      "wrong-element",
      "quote $ defn wrong-element (path) (.read-dir $ fs:path path)",
      false,
    );
    set_edn_schema(
      &mut doc,
      "app.main",
      "wrong-element",
      "quote $ Fn String (-> (Result (List Number) String)) (:features :io)",
    );
    let results = check_proof_targets_edn_doc(&doc, &[], &[("app.main", "wrong-element")]);
    let (_, neg) = &results[0];
    assert!(!neg.is_ok(), "wrong-element must fail proof audit");
    let diag = format_diagnostics_with_stack(neg);
    assert!(
      diag.contains("E_FN_RETURN_UNPROVEN") || diag.contains("E_FN_RETURN_TYPE_MISMATCH"),
      "wrong-element unexpected diagnostic:\n{diag}"
    );
  }

  // 3. #2148 guarded-struct-match positive + native eval + caught-match negative
  {
    let mut doc = add_doc.clone();
    set_edn_default_entry_fns(&mut doc, "app.main/main!", "app.main/main!");
    set_edn_def(
      &mut doc,
      "app.main",
      "GuardedRecord",
      "quote $ defstruct GuardedRecord (:value Number)",
      false,
    );
    set_edn_schema(&mut doc, "app.main", "GuardedRecord", "quote StructDef");
    set_edn_def(
      &mut doc,
      "app.main",
      "read-guarded",
      "quote $ defn read-guarded (value) (struct-match value (GuardedRecord current current) (_ other (raise |Wrong-struct)))",
      false,
    );
    set_edn_schema(
      &mut doc,
      "app.main",
      "read-guarded",
      "quote $ Fn Dynamic (-> app.main/GuardedRecord) (:open :reflect)",
    );
    set_edn_def(
      &mut doc,
      "app.main",
      "main!",
      "quote $ defn main! () (let ((original (GuardedRecord :value 7))) (assert= true (identical? original (read-guarded original))) (assert= 7 (:value (read-guarded original))))",
      true,
    );
    set_edn_schema(&mut doc, "app.main", "main!", "quote $ Fn (-> Unit)");

    let pos_outcome = check_edn_doc_with(&doc, &proof_all_defs_opts());
    assert_project_outcome_ok(&pos_outcome, "guarded-struct-match positive");
    let eval = eval_default_edn_doc(&doc, &CheckOptions::new());
    assert!(
      eval.is_ok(),
      "guarded-struct-match native eval failed:\n{}",
      format_eval_diagnostics(&eval)
    );

    // Caught match cannot prove the original open value after failure
    set_edn_def(
      &mut doc,
      "app.main",
      "read-guarded",
      "quote $ defn read-guarded (value) (try (struct-match value (GuardedRecord current current) (_ other (raise |Wrong-struct))) (fn (message) &unit)) value",
      true,
    );
    let neg_outcome = check_edn_doc_with(&doc, &proof_all_defs_opts());
    assert!(!neg_outcome.is_ok(), "caught match must be rejected");
    let neg_diag = format_diagnostics_with_stack(&neg_outcome);
    assert!(
      neg_diag.contains("E_FN_RETURN_UNPROVEN") || neg_diag.contains("E_REMOVED_SYNTAX"),
      "caught match unexpected diagnostic:\n{neg_diag}"
    );
  }

  // 4. #2114 js-array-spread positive proofs + wrong-result negative
  {
    let (make_code, make_schema) = get_edn_def_entry_cirru(&def_value_doc, "app.js-spread", "make-arrays");
    let mut doc = add_doc;
    add_edn_ns(&mut doc, "app.js-spread");
    set_edn_def_cirru(&mut doc, "app.js-spread", "make-arrays", make_code, false);
    set_edn_schema_cirru(&mut doc, "app.js-spread", "make-arrays", make_schema);
    set_edn_def(
      &mut doc,
      "app.main",
      "main!",
      "quote $ defn main! () (app.js-spread/make-arrays 3) &unit",
      true,
    );
    set_edn_schema(&mut doc, "app.main", "main!", "quote $ Fn (-> Unit) (:features :js-ffi)");
    set_edn_default_entry_fns(&mut doc, "app.main/main!", "app.main/main!");

    for (name, params, schema, body) in [
      (
        "literal",
        "",
        "quote $ Fn (-> JsObject) (:features :js-ffi)",
        "calcit.js/js-array & ([] 1 2)",
      ),
      (
        "open-elements",
        "values",
        "quote $ Fn (List Dynamic) (-> JsObject) (:features :js-ffi)",
        "calcit.js/js-array & values",
      ),
      (
        "prefix",
        "values",
        "quote $ Fn (List Number) (-> JsObject) (:features :js-ffi)",
        "calcit.js/js-array |prefix & values",
      ),
      (
        "explicit-core",
        "values",
        "quote $ Fn (List Number) (-> JsObject) (:features :js-ffi)",
        "&call-spread calcit.js/js-array & values",
      ),
      (
        "aliased-result",
        "n",
        "quote $ Fn Number (-> JsObject) (:features :js-ffi)",
        "let ((result (make-arrays n))) result",
      ),
    ] {
      set_edn_def(
        &mut doc,
        "app.js-spread",
        name,
        &format!("quote $ defn {name} ({params}) ({body})"),
        false,
      );
      set_edn_schema(&mut doc, "app.js-spread", name, schema);
    }

    let spread_outcome = check_edn_doc_with(&doc, &proof_all_defs_opts());
    assert_project_outcome_ok(&spread_outcome, "js-array-spread positive");
    assert_targets_clean(
      &doc,
      &[],
      &[
        ("app.js-spread", "make-arrays"),
        ("app.js-spread", "literal"),
        ("app.js-spread", "open-elements"),
        ("app.js-spread", "prefix"),
        ("app.js-spread", "explicit-core"),
        ("app.js-spread", "aliased-result"),
      ],
      "part4 js-array-spread",
    );

    set_edn_def(
      &mut doc,
      "app.js-spread",
      "wrong-result",
      "quote $ defn wrong-result (values) (calcit.js/js-array & values)",
      false,
    );
    set_edn_schema(
      &mut doc,
      "app.js-spread",
      "wrong-result",
      "quote $ Fn (List Number) (-> Number) (:features :js-ffi)",
    );
    let results = check_proof_targets_edn_doc(&doc, &[], &[("app.js-spread", "wrong-result")]);
    let (_, neg) = &results[0];
    assert!(!neg.is_ok(), "js-array-spread wrong-result must fail");
    let diag = format_diagnostics_with_stack(neg);
    assert!(
      diag.contains("E_FN_RETURN_UNPROVEN")
        || diag.contains("E_FN_RETURN_TYPE_MISMATCH")
        || diag.contains("E_FN_ARG_TYPE_MISMATCH")
        || diag.contains("E_JS_FFI_FEATURE_REQUIRED")
        || diag.contains("E_CALL_ARGUMENT_UNPROVEN"),
      "js-array-spread wrong-result unexpected diagnostic:\n{diag}"
    );
  }
}

/// Parts 5 & 6: full positive proof audit matrix (60+ defs) and negative proof rejections
/// over unmodified `tests/fixtures/def-value-schema.cirru`, plus non-Bool `if` condition rejections.
#[test]
fn p6_part5_and_part6_def_value_schema_proof_audits_and_rejections() {
  let doc = load_edn_file("tests/fixtures/def-value-schema.cirru");

  let positive_targets: &[(&str, &str)] = &[
    // Part 5: app.sort-selector (12)
    ("app.sort-selector", "direct"),
    ("app.sort-selector", "threaded"),
    ("app.sort-selector", "method"),
    ("app.sort-selector", "prefix-method"),
    ("app.sort-selector", "named-selector"),
    ("app.sort-selector", "alias"),
    ("app.sort-selector", "alias-chain"),
    ("app.sort-selector", "restored-alias"),
    ("app.sort-selector", "mutable-tag-alias"),
    ("app.sort-selector", "copied-alias-survives-write"),
    ("app.sort-selector", "checked-open-selector"),
    ("app.sort-selector", "constant-selector"),
    // Part 5: app.callback-shape (4)
    ("app.callback-shape", "group-open-rows"),
    ("app.callback-shape", "group-open-rows-arrow"),
    ("app.callback-shape", "group-open-rows-alias"),
    ("app.callback-shape", "read-open-members"),
    // Part 5: app.empty-evidence (19)
    ("app.empty-evidence", "map-alias"),
    ("app.empty-evidence", "list-alias"),
    ("app.empty-evidence", "set-alias"),
    ("app.empty-evidence", "result-seed"),
    ("app.empty-evidence", "nested-empty"),
    ("app.empty-evidence", "grow-map"),
    ("app.empty-evidence", "grow-list"),
    ("app.empty-evidence", "grow-set"),
    ("app.empty-evidence", "empty-lookup"),
    ("app.empty-evidence", "accumulate"),
    ("app.empty-evidence", "accumulate-receiver-first"),
    ("app.empty-evidence", "fold-counts"),
    ("app.empty-evidence", "typed-ref"),
    ("app.empty-evidence", "narrowed-assignment"),
    ("app.empty-evidence", "aliased-assignment"),
    ("app.empty-evidence", "shadowed-assignment"),
    ("app.empty-evidence", "dead-branch-assignment"),
    ("app.empty-evidence", "match-peer-assignment"),
    ("app.empty-evidence", "shadowed-match-assignment"),
    // Part 5: app.string-option (6)
    ("app.string-option", "first-text"),
    ("app.string-option", "last-text"),
    ("app.string-option", "nth-text"),
    ("app.string-option", "get-text"),
    ("app.string-option", "sort-date-strings"),
    ("app.string-option", "list-first"),
    // Part 5 + Part 6: app.callback-origin (12)
    ("app.callback-origin", "wrap-generic-map"),
    ("app.callback-origin", "wrap-renamed-map"),
    ("app.callback-origin", "wrap-generic-value"),
    ("app.callback-origin", "wrap-generic-error"),
    ("app.callback-origin", "wrap-generic-pair"),
    ("app.callback-origin", "nested-literal-spread"),
    ("app.callback-origin", "empty-generic-list"),
    ("app.callback-origin", "empty-generic-map"),
    ("app.callback-origin", "empty-generic-set"),
    ("app.callback-origin", "fold-generic-list"),
    ("app.callback-origin", "branch-empty-generic-list"),
    ("app.callback-origin", "choose"),
    // Part 6: app.branch-call (2)
    ("app.branch-call", "style-count"),
    ("app.branch-call", "rest-count"),
    // Part 6: app.short-circuit (positive defs)
    ("app.short-circuit", "false-path"),
    ("app.short-circuit", "two-values"),
    ("app.short-circuit", "lexical-guard"),
    ("app.short-circuit", "common-or"),
    ("app.short-circuit", "compound"),
    ("app.short-circuit", "nested"),
  ];
  assert_targets_clean(&doc, &[], positive_targets, "parts 5-6 def-value-schema positives");

  // Part 6 negative targets on unmodified def-value-schema.cirru
  let negative_cases: &[(&str, &str, &[&str])] = &[
    (
      "app.callback-origin",
      "nested-open-spread",
      &["E_CALL_ARGUMENT_UNPROVEN", "E_FN_ARG_TYPE_MISMATCH"],
    ),
    ("app.callback-origin", "nested-wrong-member", &["E_FN_ARG_TYPE_MISMATCH"]),
    ("app.callback-origin", "nonempty-generic-list", &["E_ASSERT_TYPE_UNPROVEN"]),
    ("app.callback-origin", "open-generic-list", &["E_ASSERT_TYPE_UNPROVEN"]),
    ("app.callback-origin", "branch-nonempty-generic-list", &["E_ASSERT_TYPE_UNPROVEN"]),
    ("app.callback-origin", "branch-open-generic-list", &["E_ASSERT_TYPE_UNPROVEN"]),
    ("app.callback-origin", "wrong-controller-call", &["E_FN_ARG_TYPE_MISMATCH"]),
    ("app.callback-origin", "wrong-controller-write", &["E_FN_ARG_TYPE_MISMATCH"]),
    (
      "app.callback-origin",
      "mixed-origin",
      &["E_FN_ARG_TYPE_MISMATCH", "E_FN_RETURN_TYPE_MISMATCH", "E_CALL_ARGUMENT_UNPROVEN"],
    ),
    (
      "app.branch-call",
      "open-style",
      &["E_CALL_ARGUMENT_UNPROVEN", "E_CALL_ARGUMENT_MISMATCH", "E_FN_ARG_TYPE_MISMATCH"],
    ),
    (
      "app.branch-call",
      "wrong-style",
      &["E_CALL_ARGUMENT_UNPROVEN", "E_CALL_ARGUMENT_MISMATCH", "E_FN_ARG_TYPE_MISMATCH"],
    ),
    (
      "app.branch-call",
      "rebound-style",
      &["E_CALL_ARGUMENT_UNPROVEN", "E_CALL_ARGUMENT_MISMATCH", "E_FN_ARG_TYPE_MISMATCH"],
    ),
  ];
  let neg_targets: Vec<(&str, &str)> = negative_cases.iter().map(|(ns, def, _)| (*ns, *def)).collect();
  let neg_results = check_proof_targets_edn_doc(&doc, &[], &neg_targets);
  for ((id, outcome), (_, _, expected_codes)) in neg_results.into_iter().zip(negative_cases.iter()) {
    assert!(!outcome.is_ok(), "part6 negative `{id}` unexpectedly passed");
    let diag = format_diagnostics_with_stack(&outcome);
    assert!(
      expected_codes.iter().any(|code| diag.contains(code)),
      "part6 negative `{id}` missing one of {expected_codes:?}:\n{diag}"
    );
  }

  // Part 6 (#2881): non-Bool `if` conditions (Dynamic and Number) statically rejected with E_NON_BOOL_CONDITION
  for (label, param_type, call_arg) in [("dynamic-if-cond", "Dynamic", "true"), ("number-if-cond", "Number", "1")] {
    let mut cond_doc = empty_evidence_snapshot();
    set_edn_def(
      &mut cond_doc,
      "calcit.assert-evidence",
      "choose-bad",
      "quote $ defn choose-bad (condition) (if condition |yes |no)",
      true,
    );
    set_edn_schema(
      &mut cond_doc,
      "calcit.assert-evidence",
      "choose-bad",
      &format!("quote $ Fn {param_type} (-> String)"),
    );
    set_edn_def(
      &mut cond_doc,
      "calcit.assert-evidence",
      "run-tests",
      &format!("quote $ defwasm-export run-tests () (choose-bad {call_arg}) 1"),
      true,
    );
    let outcome = check_default_edn_doc(&cond_doc);
    assert!(!outcome.is_ok(), "{label}: expected E_NON_BOOL_CONDITION");
    let diag = format_diagnostics_with_stack(&outcome);
    assert!(
      diag.contains("E_NON_BOOL_CONDITION"),
      "{label}: missing E_NON_BOOL_CONDITION:\n{diag}"
    );
  }
}

/// Part 7: all 14 WASM/WASI scalar truthiness rejection cases verified in-process on both
/// `wasm` and `wasi --boundary native`.
#[cfg(feature = "wasm")]
#[test]
fn p6_part7_wasm_and_wasi_scalar_truthiness_rejections() {
  use crate::in_process::check_wasm_edn_doc;
  use calcit::wasm::WasmBoundary;

  let mut base = empty_evidence_snapshot();
  let scalar_ns = "calcit.core-truthiness-scalars";
  add_edn_ns(&mut base, scalar_ns);
  set_edn_def(&mut base, scalar_ns, "main!", "quote $ defn main! () &unit", false);
  set_edn_schema(&mut base, scalar_ns, "main!", "quote $ Fn (-> Unit)");
  set_edn_def(
    &mut base,
    scalar_ns,
    "choose-bool",
    "quote $ defwasm-export choose-bool (value) (if value 1 2)",
    false,
  );
  set_edn_schema(&mut base, scalar_ns, "choose-bool", "quote $ Fn Bool (-> Number)");
  set_edn_def(&mut base, scalar_ns, "empty-text", "quote $ defwasm-export empty-text () |", false);
  set_edn_schema(&mut base, scalar_ns, "empty-text", "quote $ Fn (-> String)");
  set_edn_def(
    &mut base,
    scalar_ns,
    "a-first-function",
    "quote $ defwasm-export a-first-function () 0",
    false,
  );
  set_edn_schema(&mut base, scalar_ns, "a-first-function", "quote $ Fn (-> Number)");
  set_edn_default_entry_fns(&mut base, &format!("{scalar_ns}/main!"), &format!("{scalar_ns}/main!"));

  let cases: &[(&str, &str, &str, &str, &[&str])] = &[
    (
      "choose-number",
      "value",
      "quote $ Fn Number (-> Number)",
      "(if value 1 2)",
      &["E_NON_BOOL_CONDITION"],
    ),
    (
      "choose-alias",
      "value",
      "quote $ Fn Number (-> Number)",
      "(let ((alias value)) (if alias 1 2))",
      &["E_NON_BOOL_CONDITION"],
    ),
    (
      "choose-function",
      "",
      "quote $ Fn (-> Number)",
      "(if a-first-function 1 2)",
      &["E_NON_BOOL_CONDITION"],
    ),
    (
      "choose-nullable-bool",
      "flag",
      "quote $ Fn Bool (-> Number)",
      "(let ((value (if flag true nil))) (if value 1 2))",
      &["E_NON_BOOL_CONDITION", "E_NIL_LITERAL_FORBIDDEN"],
    ),
    (
      "choose-nullable-text",
      "flag",
      "quote $ Fn Bool (-> Number)",
      "(let ((value (if flag | nil))) (if value 1 2))",
      &["E_NON_BOOL_CONDITION", "E_NIL_LITERAL_FORBIDDEN"],
    ),
    (
      "open",
      "value",
      "quote $ Fn Dynamic (-> Number)",
      "(if value 1 2)",
      &["E_WASM_TARGET", "E_NON_BOOL_CONDITION"],
    ),
    (
      "nullable-number",
      "flag",
      "quote $ Fn Bool (-> Number)",
      "(let ((value (if flag 0 nil))) (if value 1 2))",
      &["E_NON_BOOL_CONDITION", "E_NIL_LITERAL_FORBIDDEN"],
    ),
    (
      "nullable-function",
      "flag",
      "quote $ Fn Bool (-> Number)",
      "(let ((value (if flag a-first-function nil))) (if value 1 2))",
      &["E_NON_BOOL_CONDITION", "E_NIL_LITERAL_FORBIDDEN"],
    ),
    (
      "unsafe-direct",
      "",
      "quote $ Fn (-> Number) (:features :js-ffi)",
      "(if (unsafe-coerce 0 'Bool) 1 2)",
      &["E_WASM_TARGET", "[js-host-boundary]"],
    ),
    (
      "unsafe-alias",
      "",
      "quote $ Fn (-> Number) (:features :js-ffi)",
      "(let ((flag (unsafe-coerce 0 'Bool))) (if flag 1 2))",
      &["E_WASM_TARGET", "[js-host-boundary]"],
    ),
    (
      "unsafe-producer",
      "",
      "quote $ Fn (-> Number) (:features :js-ffi)",
      "(let ((as-bool (fn () (hint-fn $ Fn (-> Bool) (:features :js-ffi)) (unsafe-coerce 0 'Bool)))) (if (as-bool) 1 2))",
      &["E_WASM_TARGET", "[js-host-boundary]"],
    ),
    (
      "unsafe-nil",
      "",
      "quote $ Fn (-> Number) (:features :js-ffi)",
      "(if (unsafe-coerce nil 'Number) 1 2)",
      &["E_NON_BOOL_CONDITION"],
    ),
    (
      "unsafe-unit",
      "",
      "quote $ Fn (-> Number) (:features :js-ffi)",
      "(if (unsafe-coerce &unit 'Number) 1 2)",
      &["E_NON_BOOL_CONDITION"],
    ),
    (
      "unsafe-refinement",
      "value",
      "quote $ Fn Number (-> Number) (:features :js-ffi)",
      "(let ((refined (unsafe-coerce value 'UInt32))) (if refined 1 2))",
      &["E_NON_BOOL_CONDITION"],
    ),
  ];

  for (label, params, schema, body, expected_patterns) in cases {
    let mut doc = base.clone();
    let def_name = format!("reject-{label}");
    set_edn_def(
      &mut doc,
      scalar_ns,
      &def_name,
      &format!("quote $ defwasm-export {def_name} ({params}) {body}"),
      false,
    );
    set_edn_schema(&mut doc, scalar_ns, &def_name, schema);

    for (target_label, is_wasi) in [("wasm", false), ("wasi", true)] {
      let err = check_wasm_edn_doc(&doc, is_wasi, WasmBoundary::Native)
        .expect_err(&format!("part7 {label}/{target_label}: expected rejection"));
      assert!(
        expected_patterns.iter().any(|p| err.contains(p)),
        "part7 {label}/{target_label}: expected one of {expected_patterns:?}, got:\n{err}"
      );
    }
  }
}

/// Part 8: positive proof audits for all 14 `test-struct.main` definitions (replacing 22 CLI `fix` calls)
/// and user-code `try` removal (`E_REMOVED_SYNTAX`).
#[test]
fn p6_part8_test_struct_positive_proofs_and_try_removal() {
  let struct_doc = load_edn_file("calcit/test-struct.cirru");
  let util_doc = load_edn_file("calcit/util.cirru");

  assert_targets_clean(
    &struct_doc,
    &[&util_doc],
    &[
      ("test-struct.main", "nullable-literal-return"),
      ("test-struct.main", "nullish-literal-list"),
      ("test-struct.main", "checked-literal-alias"),
      ("test-struct.main", "empty-list-proof"),
      ("test-struct.main", "empty-set-proof"),
      ("test-struct.main", "empty-map-proof"),
      ("test-struct.main", "collect-unique-proof"),
      ("test-struct.main", "nullable-choice"),
      ("test-struct.main", "nullable-reversed-choice"),
      ("test-struct.main", "nullable-match"),
      ("test-struct.main", "nullable-let-choice"),
      ("test-struct.main", "nullable-shadow-choice"),
      ("test-struct.main", "nullable-callback-choice"),
      ("test-struct.main", "nullable-raised-choice"),
    ],
    "part8 test-struct positives",
  );

  let mut try_doc = struct_doc;
  set_edn_def(
    &mut try_doc,
    "test-struct.main",
    "try-rejected",
    "quote $ defn try-rejected () $ try 7 $ fn (message) 0",
    true,
  );
  set_edn_schema(&mut try_doc, "test-struct.main", "try-rejected", "quote $ Fn (-> Number)");
  set_edn_default_entry_fns(&mut try_doc, "test-struct.main/try-rejected", "test-struct.main/try-rejected");
  let outcome = crate::in_process::check_edn_doc_with_libraries(&try_doc, &[&util_doc], &CheckOptions::new());
  assert!(!outcome.is_ok(), "user-code `try` must be rejected");
  let diag = format_diagnostics_with_stack(&outcome);
  assert!(diag.contains("E_REMOVED_SYNTAX"), "try-rejected missing E_REMOVED_SYNTAX:\n{diag}");
}

/// Parts 9 & 10: core `every?`/`foldl-compare` proof audits, all 11 WASM unsupported runtime-data
/// rejections + helper/imported-quote/parameter-format WASM rejections, and non-callable map rejections.
#[cfg(feature = "wasm")]
#[test]
fn p6_part9_core_proofs_and_part10_wasm_codegen_rejections() {
  use crate::in_process::check_wasm_edn_doc;
  use calcit::wasm::WasmBoundary;

  // Part 9: core concrete-return-proof-v1 on calcit.core/every? and calcit.core/foldl-compare
  let core_doc = load_edn_file("crates/calcit-core/cirru/calcit-core.cirru");
  assert_targets_clean(
    &core_doc,
    &[],
    &[("calcit.core", "every?"), ("calcit.core", "foldl-compare")],
    "part9 calcit.core proof audits",
  );

  // Part 10: 11 unsupported runtime-data WASM rejection cases (native succeeds, WASM rejects)
  let wasm_rejected_cases: &[(&str, &str, &str)] = &[
    ("runtime-quote", "quote (+ 1 2)", "unsupported runtime quote value in WASM"),
    (
      "runtime-quasiquote",
      "quasiquote (+ 1 2)",
      "unsupported runtime quasiquote value in WASM",
    ),
    ("runtime-format", "format-to-lisp 42", "unsupported runtime format-to-lisp in WASM"),
    (
      "value-print",
      "to-lispy-string 42",
      "unsupported CalcitProc `to-lispy-string` in Perceus RC WASM",
    ),
    ("host-os", "&get-os", "unsupported proc in WASM: &get-os"),
    (
      "runtime-backend",
      "&get-calcit-backend",
      "unsupported proc in WASM: &get-calcit-backend",
    ),
    (
      "runtime-enum-validation",
      "&enum:validate (Option :some 3) :some",
      "runtime enum validation is not supported in WASM",
    ),
    (
      "runtime-builtin-registration",
      "fn (obj) (fn-type $ Fn JsObject (-> Unit)) (register-calcit-builtin-impls obj)",
      "runtime builtin impl registration must be eliminated before WASM codegen",
    ),
    (
      "definition-doc",
      "&get-def-doc |calcit.core/inc",
      "unsupported proc in WASM: &get-def-doc",
    ),
    (
      "definition-schema",
      "&get-def-schema |calcit.core/inc",
      "unsupported proc in WASM: &get-def-schema",
    ),
    (
      "branch-format",
      "if true (format-to-lisp 42) |fallback",
      "unsupported runtime format-to-lisp in WASM",
    ),
  ];

  let mut all_native_doc = empty_evidence_snapshot();
  let mut native_body = vec![Cirru::leaf("defwasm-export"), Cirru::leaf("run-tests"), Cirru::List(vec![])];
  for (_, expr, _) in wasm_rejected_cases {
    native_body.push(parse_quoted_cirru(&format!("quote $ {expr}")));
  }
  native_body.push(Cirru::leaf("1"));
  set_edn_def_cirru(
    &mut all_native_doc,
    "calcit.assert-evidence",
    "run-tests",
    Cirru::List(native_body),
    true,
  );
  let native_eval = eval_default_edn_doc(&all_native_doc, &CheckOptions::new());
  assert!(
    native_eval.is_ok(),
    "part10 all 11 expressions should evaluate natively:\n{}",
    format_eval_diagnostics(&native_eval)
  );

  let base = empty_evidence_snapshot();
  for (name, expr, expected_diag) in wasm_rejected_cases {
    let mut doc = base.clone();
    set_edn_def(
      &mut doc,
      "calcit.assert-evidence",
      "run-tests",
      &format!("quote $ defwasm-export run-tests () ({expr}) 1"),
      true,
    );
    let err =
      check_wasm_edn_doc(&doc, false, WasmBoundary::Native).expect_err(&format!("part10 {name}: expected WASM codegen rejection"));
    assert!(
      err.contains(expected_diag),
      "part10 {name}: expected `{expected_diag}`, got:\n{err}"
    );
    assert!(
      err.contains("calcit.assert-evidence/run-tests"),
      "part10 {name}: missing owner location:\n{err}"
    );
  }

  // Helper-format, indirect-helper-format, imported-quote, and parameter-format
  let mut helper_doc = base.clone();
  add_edn_ns(&mut helper_doc, "calcit.placeholder-helper");
  set_edn_def(
    &mut helper_doc,
    "calcit.placeholder-helper",
    "format-value",
    "quote $ defn format-value () $ format-to-lisp 42",
    false,
  );
  set_edn_schema(
    &mut helper_doc,
    "calcit.placeholder-helper",
    "format-value",
    "quote $ Fn (-> String)",
  );
  set_edn_def(
    &mut helper_doc,
    "calcit.placeholder-helper",
    "stored-quote",
    "quote $ def stored-quote $ quote $ + 1 2",
    false,
  );
  add_edn_import(
    &mut helper_doc,
    "calcit.assert-evidence",
    "quote $ calcit.placeholder-helper :refer $ format-value",
  );
  add_edn_import(
    &mut helper_doc,
    "calcit.assert-evidence",
    "quote $ calcit.placeholder-helper :as helper",
  );

  for (name, expr, expected_frags) in [
    (
      "helper-format",
      "(format-value)",
      &[
        "reachable `calcit.placeholder-helper/format-value` cannot compile",
        "unsupported runtime format-to-lisp in WASM",
      ][..],
    ),
    (
      "indirect-helper-format",
      "(let ((callback format-value)) (callback))",
      &[
        "reachable `calcit.placeholder-helper/format-value` cannot compile",
        "unsupported runtime format-to-lisp in WASM",
      ][..],
    ),
    (
      "imported-quote",
      "helper/stored-quote",
      &[
        "unsupported runtime quote value in WASM",
        "imported value `calcit.placeholder-helper/stored-quote`",
      ][..],
    ),
  ] {
    let mut doc = helper_doc.clone();
    set_edn_def(
      &mut doc,
      "calcit.assert-evidence",
      "run-tests",
      &format!("quote $ defwasm-export run-tests () {expr} 1"),
      true,
    );
    let native_ok = eval_default_edn_doc(&doc, &CheckOptions::new());
    assert!(
      native_ok.is_ok(),
      "part10 {name} native eval failed:\n{}",
      format_eval_diagnostics(&native_ok)
    );
    let err = check_wasm_edn_doc(&doc, false, WasmBoundary::Native).expect_err(&format!("part10 {name}: expected WASM rejection"));
    for frag in expected_frags {
      assert!(err.contains(frag), "part10 {name}: missing `{frag}`:\n{err}");
    }
  }

  // Parameter-format
  {
    let mut doc = base.clone();
    set_edn_def(
      &mut doc,
      "calcit.assert-evidence",
      "run-tests",
      "quote $ defwasm-export run-tests (flag) $ if flag (format-to-lisp 42) |fallback",
      true,
    );
    set_edn_schema(&mut doc, "calcit.assert-evidence", "run-tests", "quote $ Fn Bool (-> String)");
    let err = check_wasm_edn_doc(&doc, false, WasmBoundary::Native).expect_err("parameter-format must reject in WASM");
    assert!(
      err.contains("unsupported runtime format-to-lisp in WASM"),
      "parameter-format unexpected error:\n{err}"
    );
  }

  // Non-callable imported map rejections (2 cases)
  {
    let mut map_doc = base;
    add_edn_ns(&mut map_doc, "calcit.call-values");
    set_edn_def(
      &mut map_doc,
      "calcit.call-values",
      "site",
      "quote $ def site $ {} (:storage-key |proto-shuangpin)",
      false,
    );
    set_edn_schema(&mut map_doc, "calcit.call-values", "site", "quote $ Map Tag String");
    add_edn_import(&mut map_doc, "calcit.assert-evidence", "quote $ calcit.call-values :as config");

    for expr in ["config/site :storage-key", "let ((value config/site)) (value :storage-key)"] {
      let mut doc = map_doc.clone();
      set_edn_def(
        &mut doc,
        "calcit.assert-evidence",
        "run-tests",
        &format!("quote $ defwasm-export run-tests () ({expr}) 1"),
        true,
      );
      let outcome = check_default_edn_doc(&doc);
      assert!(!outcome.is_ok(), "non-callable `{expr}` must be rejected");
      let diag = format_diagnostics_with_stack(&outcome);
      assert!(
        diag.contains("non-function") && diag.contains("map<") && diag.contains("calcit.assert-evidence/run-tests"),
        "non-callable `{expr}` unexpected diagnostic:\n{diag}"
      );
    }
  }
}

/// Part 12: `app.binding-proof/*` erasing-bindings `E_NIL_LITERAL_FORBIDDEN` set check, plus
/// all 3 source-defined `calcit.core` predicate override checks (`js-present?`, `js-nullish?`, `struct-def?`)
/// without copying the 2.5 MB `calcit-core.cirru` file on disk.
#[test]
fn p6_part12_source_core_predicate_overrides_and_erasing_bindings() {
  // 1. Exact 4 app.binding-proof definitions report E_NIL_LITERAL_FORBIDDEN
  let def_value_doc = load_edn_file("tests/fixtures/def-value-schema.cirru");
  let all_defs = check_all_defs_edn_doc(&def_value_doc);
  assert!(!all_defs.is_ok(), "def-value-schema --all-defs must report erasing bindings");
  let mut erased: Vec<String> = all_defs
    .warnings
    .iter()
    .chain(all_defs.blocking_advisories.iter())
    .filter(|w| w.code() == Some("E_NIL_LITERAL_FORBIDDEN") && w.location().ns.as_ref() == "app.binding-proof")
    .map(|w| format!("{}/{}", w.location().ns, w.location().def))
    .collect();
  erased.sort();
  erased.dedup();
  assert_eq!(
    erased,
    vec![
      "app.binding-proof/decode-lookup",
      "app.binding-proof/decode-option",
      "app.binding-proof/lookup-local",
      "app.binding-proof/retain-open",
    ]
  );

  // 2. Source-defined `calcit.core` predicate overrides (parsed ONCE in memory)
  let core_base = load_edn_file("crates/calcit-core/cirru/calcit-core.cirru");

  for (name, answer, guarded_branch) in [("js-present?", "true", 1usize), ("js-nullish?", "false", 2usize)] {
    let mut doc = core_base.clone();
    set_edn_def(
      &mut doc,
      "calcit.core",
      name,
      &format!("quote $ defn {name} (value) {answer}"),
      true,
    );
    add_edn_ns(&mut doc, "calcit.predicate-origin");
    set_edn_def(
      &mut doc,
      "calcit.predicate-origin",
      "consume-present",
      "quote $ defn consume-present (value) &unit",
      false,
    );
    set_edn_schema(
      &mut doc,
      "calcit.predicate-origin",
      "consume-present",
      "quote $ Fn JsObject (-> Unit)",
    );
    let (then_b, else_b) = if guarded_branch == 1 {
      ("(consume-present value)", "&unit")
    } else {
      ("&unit", "(consume-present value)")
    };
    set_edn_def(
      &mut doc,
      "calcit.predicate-origin",
      "rejected-guard",
      &format!(
        "quote $ defn rejected-guard (value) (hint-fn $ Fn (JsNullish JsObject) (-> Unit) (:features :js-ffi)) (if ({name} value) {then_b} {else_b})"
      ),
      false,
    );
    set_edn_schema(
      &mut doc,
      "calcit.predicate-origin",
      "rejected-guard",
      "quote $ Fn (JsNullish JsObject) (-> Unit) (:features :js-ffi)",
    );
    set_edn_def(
      &mut doc,
      "calcit.predicate-origin",
      "main!",
      "quote $ defn main! () (hint-fn $ Fn (-> Unit) (:features :js-ffi)) (rejected-guard (unsafe-coerce &unit (JsNullish JsObject))) &unit",
      false,
    );
    set_edn_schema(
      &mut doc,
      "calcit.predicate-origin",
      "main!",
      "quote $ Fn (-> Unit) (:features :js-ffi)",
    );
    set_edn_default_entry_fns(&mut doc, "calcit.predicate-origin/main!", "calcit.predicate-origin/main!");

    let outcome = check_default_edn_doc(&doc);
    assert!(!outcome.is_ok(), "source-core override `{name}` must be rejected");
    let diag = format_diagnostics_with_stack(&outcome);
    assert!(
      diag.contains("E_FN_ARG_TYPE_MISMATCH"),
      "source-core override `{name}` missing E_FN_ARG_TYPE_MISMATCH:\n{diag}"
    );
  }

  // 3. `calcit.core/struct-def?` overridden to `true` still fails guard proof
  {
    let mut doc = core_base;
    add_edn_ns(&mut doc, "calcit.predicate-origin");
    set_edn_def(
      &mut doc,
      "calcit.core",
      "struct-def?",
      "quote $ defn struct-def? (value) true",
      true,
    );
    set_edn_def(
      &mut doc,
      "calcit.predicate-origin",
      "main!",
      "quote $ defn main! () (struct-def? 1) &unit",
      false,
    );
    set_edn_schema(&mut doc, "calcit.predicate-origin", "main!", "quote $ Fn (-> Unit)");
    set_edn_default_entry_fns(&mut doc, "calcit.predicate-origin/main!", "calcit.predicate-origin/main!");
    let outcome = check_default_edn_doc(&doc);
    assert!(!outcome.is_ok(), "false struct-def? guard must be rejected");
    let diag = format_diagnostics_with_stack(&outcome);
    assert!(
      diag.contains("struct-def?: the true result does not prove the declared type"),
      "false struct-def? guard unexpected diagnostic:\n{diag}"
    );
  }
}
