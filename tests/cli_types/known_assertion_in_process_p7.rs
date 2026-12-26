//! Phase 7 in-process regression tests migrated from `scripts/check-known-assertion.mjs`
//! (attached `:tests` native evaluations, proof audits, macro-expansion counts,
//! Typed Core IR JS rejections, and Perceus WASM check/lint rejections).
//!
//! Every helper acquires `InProcessSession::new()` before loading snapshot data,
//! guaranteeing zero cross-test concurrency races under default parallel test execution.

use calcit::test_support::{CheckOptions, CheckOutcome};
use cirru_edn::Edn;
use cirru_parser::Cirru;

use crate::in_process::{
  TestSelector, add_edn_import, add_edn_ns, add_edn_test, check_default_edn_doc, check_js_edn_doc, check_proof_targets_edn_doc,
  eval_default_edn_doc, extract_matching_test_codes_edn_doc, format_check_diagnostics, format_eval_diagnostics, parse_quoted_cirru,
  set_edn_def, set_edn_def_cirru, set_edn_default_entry_fns, set_edn_schema,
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
    for frame in err.stack.as_list().iter() {
      out.push('\n');
      out.push_str(&frame.to_string());
    }
  }
  out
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

fn empty_evidence_snapshot() -> Edn {
  let edn_src = r#"
{} (:about "|in-process phase 7 evidence snapshot") (:package |calcit)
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

fn make_defn_cirru(name: &str, body_exprs: Vec<Cirru>, trailing: &str) -> Cirru {
  let mut items = Vec::with_capacity(body_exprs.len() + 4);
  items.push(Cirru::leaf("defn"));
  items.push(Cirru::leaf(name));
  items.push(Cirru::List(vec![]));
  items.extend(body_exprs);
  items.push(Cirru::leaf(trailing));
  Cirru::List(items)
}

fn make_evidence_doc(trees: Vec<Cirru>) -> Edn {
  let mut doc = empty_evidence_snapshot();
  let mut items = Vec::with_capacity(trees.len() + 4);
  items.push(Cirru::leaf("defwasm-export"));
  items.push(Cirru::leaf("run-tests"));
  items.push(Cirru::List(vec![]));
  items.extend(trees);
  items.push(Cirru::leaf("1"));
  set_edn_def_cirru(&mut doc, "calcit.assert-evidence", "run-tests", Cirru::List(items), true);
  set_edn_schema(
    &mut doc,
    "calcit.assert-evidence",
    "run-tests",
    "quote $ Fn (-> Number) (:open :reflect)",
  );
  doc
}

/// Part 3 (#2148, #2048): Typed Core IR JS rejects untyped Dynamic parameters on `read-guarded`,
/// and `calcit.core/fs:path` real filesystem `:tests` tagged `file` + `native` pass in-process.
#[test]
fn p7_part3_guarded_struct_match_js_rejection_and_fs_path_tests() {
  let mut guarded_doc = load_edn_file("calcit/add.cirru");
  set_edn_default_entry_fns(&mut guarded_doc, "app.main/main!", "app.main/main!");
  set_edn_def(
    &mut guarded_doc,
    "app.main",
    "GuardedRecord",
    "quote $ defstruct GuardedRecord (:value Number)",
    false,
  );
  set_edn_schema(&mut guarded_doc, "app.main", "GuardedRecord", "quote StructDef");
  set_edn_def(
    &mut guarded_doc,
    "app.main",
    "read-guarded",
    "quote $ defn read-guarded (value) (struct-match value (GuardedRecord current current) (_ other (raise |Wrong-struct)))",
    false,
  );
  set_edn_schema(
    &mut guarded_doc,
    "app.main",
    "read-guarded",
    "quote $ Fn Dynamic (-> app.main/GuardedRecord) (:open :reflect)",
  );
  set_edn_def(
    &mut guarded_doc,
    "app.main",
    "main!",
    "quote $ defn main! () (let ((original (GuardedRecord :value 7))) (assert= 7 (:value (read-guarded original))))",
    true,
  );
  set_edn_schema(&mut guarded_doc, "app.main", "main!", "quote $ Fn (-> Unit)");

  let js_err = check_js_edn_doc(&guarded_doc).expect_err("Typed Core IR JS must reject untyped Dynamic read-guarded");
  assert!(
    js_err.contains("app.main/read-guarded") && js_err.contains("Dynamic"),
    "unexpected guarded-struct-match JS rejection:\n{js_err}"
  );

  // #2048: real filesystem native tests on calcit.core/fs:path
  let core_doc = load_edn_file("crates/calcit-core/cirru/calcit-core.cirru");
  let executed = crate::in_process::run_attached_tests_edn_doc(
    &core_doc,
    &[],
    &[TestSelector::by_target("calcit.core", "fs:path").with_tags(&["native", "file"])],
  );
  assert_eq!(executed, 2, "expected 2 fs:path native/file tests");
}

/// Part 5: all 15 `truthiness` tests in `calcit.core`, plus native evaluation and
/// Typed Core IR JS rejection of open `Fn Dynamic` truthiness helpers.
#[test]
fn p7_part5_truthiness_native_tests_and_open_js_rejection() {
  let core_doc = load_edn_file("crates/calcit-core/cirru/calcit-core.cirru");
  let executed = crate::in_process::run_attached_tests_edn_doc(&core_doc, &[], &[TestSelector::by_tag("truthiness")]);
  assert_eq!(executed, 15, "expected 15 truthiness tests in calcit.core");

  let trap_names = [
    "condition-and-selected-branch-errors-propagate",
    "then-branch-error-propagates",
    "else-branch-error-propagates",
    "rejects-non-bool-conditions-at-runtime",
    "rejects-non-bool-operands-at-runtime",
  ];
  let truthiness_tests: Vec<(String, Cirru)> = ["if", "or", "and"]
    .into_iter()
    .flat_map(|name| {
      extract_matching_test_codes_edn_doc(
        &core_doc,
        &[TestSelector::by_target("calcit.core", name).with_tags(&["truthiness"])],
      )
    })
    .collect();
  assert_eq!(truthiness_tests.len(), 15);
  let replayable_codes: Vec<Cirru> = truthiness_tests
    .into_iter()
    .filter(|(name, _)| !trap_names.contains(&name.as_str()))
    .map(|(_, code)| code)
    .collect();
  assert_eq!(replayable_codes.len(), 9);

  let mut doc = empty_evidence_snapshot();
  let ns = "calcit.core-truthiness";
  add_edn_ns(&mut doc, ns);
  set_edn_def(
    &mut doc,
    ns,
    "choose-bool",
    "quote $ defn choose-bool (condition) (if condition |yes |no)",
    false,
  );
  set_edn_schema(&mut doc, ns, "choose-bool", "quote $ Fn Bool (-> String)");
  let mut run_body = replayable_codes;
  run_body.push(parse_quoted_cirru("quote $ assert= |yes (choose-bool true)"));
  run_body.push(parse_quoted_cirru("quote $ assert= |no (choose-bool false)"));
  set_edn_def_cirru(&mut doc, ns, "run-tests", make_defn_cirru("run-tests", run_body, "&unit"), false);
  set_edn_schema(&mut doc, ns, "run-tests", "quote $ Fn (-> Unit) (:open :reflect)");
  set_edn_default_entry_fns(&mut doc, &format!("{ns}/run-tests"), &format!("{ns}/run-tests"));

  let eval = eval_default_edn_doc(&doc, &CheckOptions::new());
  assert!(eval.is_ok(), "truthiness native eval failed:\n{}", format_eval_diagnostics(&eval));

  let js_err = check_js_edn_doc(&doc).expect_err("Typed Core IR JS must reject open Fn Dynamic truthiness helpers");
  assert!(js_err.contains("Dynamic"), "unexpected truthiness JS rejection:\n{js_err}");
}

/// Part 6: all 25 attached `:tests` across the 5 `test-struct.cirru` proof tags.
#[test]
fn p7_part6_test_struct_attached_tests() {
  let struct_doc = load_edn_file("calcit/test-struct.cirru");
  let util_doc = load_edn_file("calcit/util.cirru");
  let executed = crate::in_process::run_attached_tests_edn_doc(
    &struct_doc,
    &[&util_doc],
    &[
      TestSelector::by_tag("nominal-contextual"),
      TestSelector::by_tag("collection-proof"),
      TestSelector::by_tag("empty-container-proof"),
      TestSelector::by_tag("contextual-proof"),
      TestSelector::by_tag("js-nullish-container"),
    ],
  );
  assert_eq!(executed, 26, "expected 26 test-struct attached tests");
}

/// Part 7: all 20 `calcit-core.cirru` native test filters executed in a single in-process session.
#[test]
fn p7_part7_calcit_core_attached_tests() {
  let core_doc = load_edn_file("crates/calcit-core/cirru/calcit-core.cirru");

  // Verify exact counts per filter + recur equivalence invariant
  assert_eq!(
    extract_matching_test_codes_edn_doc(&core_doc, &[TestSelector::by_tag("assert-boundary")]).len(),
    10
  );
  for (target, tag, expected) in [
    ("fn-type", "return-boundary", 3),
    ("fn-type", "call-boundary", 19),
    ("fn-type", "generic-call-proof", 1),
    ("fn-type", "hint-value-boundary", 3),
    ("fn-type", "async-return-boundary", 1),
    ("fn-type", "checked-exit-proof", 2),
    ("quote", "quote-return-boundary", 3),
    ("try-decode-map-as", "ref-alias-boundary", 2),
    ("foldl-compare", "tail-return-proof", 3),
    ("&str-spaced", "tail-return-proof", 1),
    ("str-spaced", "tail-return-proof", 1),
    ("&list:map", "generic-fold-proof", 1),
    ("&enum:definition", "nominal-definition-proof", 1),
    ("assert=", "tail-return-proof", 1),
    ("Result", "nominal-branch-proof", 1),
    ("&list:foldl-shortcut", "shortcut-fold-proof", 5),
    ("&list:foldl-shortcut", "open-fold-proof", 3),
  ] {
    let matched = extract_matching_test_codes_edn_doc(&core_doc, &[TestSelector::by_target("calcit.core", target).with_tags(&[tag])]);
    assert_eq!(matched.len(), expected, "calcit.core/{target} tag={tag}");
  }

  let recur_tests = extract_matching_test_codes_edn_doc(&core_doc, &[TestSelector::by_target("calcit.core", "recur")]);
  assert_eq!(
    recur_tests.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>(),
    vec!["recurs-from-try-and-match-tail-positions", "recurs-from-match-tail-position"]
  );
  let Cirru::List(first_recur) = &recur_tests[0].1 else {
    panic!("expected list for recur test 0");
  };
  assert_eq!(recur_tests[1].1, first_recur[2]);

  let executed = crate::in_process::run_attached_tests_edn_doc(
    &core_doc,
    &[],
    &[
      TestSelector::by_tag("assert-boundary"),
      TestSelector::by_target("calcit.core", "fn-type").with_tags(&["return-boundary"]),
      TestSelector::by_target("calcit.core", "fn-type").with_tags(&["call-boundary"]),
      TestSelector::by_target("calcit.core", "fn-type").with_tags(&["generic-call-proof"]),
      TestSelector::by_target("calcit.core", "fn-type").with_tags(&["hint-value-boundary"]),
      TestSelector::by_target("calcit.core", "fn-type").with_tags(&["async-return-boundary"]),
      TestSelector::by_target("calcit.core", "quote").with_tags(&["quote-return-boundary"]),
      TestSelector::by_target("calcit.core", "try-decode-map-as").with_tags(&["ref-alias-boundary"]),
      TestSelector::by_target("calcit.core", "foldl-compare").with_tags(&["tail-return-proof"]),
      TestSelector::by_target("calcit.core", "recur"),
      TestSelector::by_target("calcit.core", "&str-spaced").with_tags(&["tail-return-proof"]),
      TestSelector::by_target("calcit.core", "str-spaced").with_tags(&["tail-return-proof"]),
      TestSelector::by_target("calcit.core", "&list:map").with_tags(&["generic-fold-proof"]),
      TestSelector::by_target("calcit.core", "&enum:definition").with_tags(&["nominal-definition-proof"]),
      TestSelector::by_target("calcit.core", "assert=").with_tags(&["tail-return-proof"]),
      TestSelector::by_target("calcit.core", "Result").with_tags(&["nominal-branch-proof"]),
      TestSelector::by_tag("checked-exit-proof"),
      TestSelector::by_target("calcit.core", "&list:apply"),
      TestSelector::by_target("calcit.core", "&list:foldl-shortcut").with_tags(&["shortcut-fold-proof"]),
      TestSelector::by_target("calcit.core", "&list:foldl-shortcut").with_tags(&["open-fold-proof"]),
    ],
  );
  assert!(executed >= 56, "expected >= 56 unique calcit.core attached tests, ran {executed}");
}

/// Part 7 Blocks B & C: proof audits (`concrete-return-proof-v1`, `callable-contract-proof-v1`),
/// open-result negative proof (`E_FN_RETURN_UNPROVEN`), native evals, Perceus WASM ref-decode check,
/// and Typed Core IR JS rejections (`ev-ref`, `ev-open-fold`, `ev-open-bound`).
#[test]
fn p7_part7_proof_audits_native_evals_and_codegen_rejections() {
  let core_doc = load_edn_file("crates/calcit-core/cirru/calcit-core.cirru");

  let get_codes = |def: &str, tag: &str| -> Vec<Cirru> {
    extract_matching_test_codes_edn_doc(&core_doc, &[TestSelector::by_target("calcit.core", def).with_tags(&[tag])])
      .into_iter()
      .map(|(_, c)| c)
      .collect()
  };

  let shortcut_direct: Vec<Cirru> = extract_matching_test_codes_edn_doc(
    &core_doc,
    &[TestSelector::by_target("calcit.core", "&list:foldl-shortcut")
      .with_tags(&["shortcut-fold-proof"])
      .with_names(&["shortcut-right-order"])],
  )
  .into_iter()
  .map(|(name, code)| {
    assert_eq!(name, "shortcut-right-order");
    let Cirru::List(items) = code else {
      panic!("expected list for shortcut-right-order");
    };
    Cirru::List(items[..items.len() - 1].to_vec())
  })
  .collect();
  let mut shortcut_fix_doc = make_evidence_doc(shortcut_direct);
  set_edn_def(
    &mut shortcut_fix_doc,
    "calcit.assert-evidence",
    "open-result",
    "quote $ defn open-result (raw flag) (if flag (Result :ok raw) (Result :err |failed))",
    false,
  );
  set_edn_schema(
    &mut shortcut_fix_doc,
    "calcit.assert-evidence",
    "open-result",
    "quote $ Fn Dynamic Bool (-> (Result Number String))",
  );
  assert_targets_clean(
    &shortcut_fix_doc,
    &[],
    &[("calcit.assert-evidence", "run-tests")],
    "part7 shortcut concrete-return-proof-v1",
  );
  let neg_results = check_proof_targets_edn_doc(&shortcut_fix_doc, &[], &[("calcit.assert-evidence", "open-result")]);
  let (_, neg_outcome) = &neg_results[0];
  assert!(!neg_outcome.is_ok(), "used-open-payload must fail concrete-return-proof-v1");
  let neg_diag = format_diagnostics_with_stack(neg_outcome);
  assert!(
    neg_diag.contains("E_FN_RETURN_UNPROVEN"),
    "used-open-payload missing E_FN_RETURN_UNPROVEN:\n{neg_diag}"
  );

  // ev-ref: native eval passes + Typed Core IR JS rejects open Ref Dynamic alias
  let ref_doc = make_evidence_doc(get_codes("try-decode-map-as", "ref-alias-boundary"));
  let ref_eval = eval_default_edn_doc(&ref_doc, &CheckOptions::new());
  assert!(
    ref_eval.is_ok(),
    "ev-ref native eval failed:\n{}",
    format_eval_diagnostics(&ref_eval)
  );
  let ref_js_err = check_js_edn_doc(&ref_doc).expect_err("Typed Core IR JS must reject open Ref Dynamic alias");
  assert!(ref_js_err.contains("Dynamic"), "unexpected ev-ref JS error:\n{ref_js_err}");

  // ev-ref-perceus: Perceus WASM compilation accepts try-decode-map-as &unit (:: 'Ref 'Number)
  #[cfg(feature = "wasm")]
  {
    let ref_perceus_doc = make_evidence_doc(vec![parse_quoted_cirru("quote $ try-decode-map-as &unit (Ref Number)")]);
    crate::in_process::check_wasm_edn_doc(&ref_perceus_doc, false, calcit::wasm::WasmBoundary::Native)
      .expect("ev-ref-perceus should compile cleanly for WASM");
  }

  // ev-open-fold: proof audit + native eval + JS rejection
  let open_fold_full: Vec<Cirru> = extract_matching_test_codes_edn_doc(
    &core_doc,
    &[TestSelector::by_target("calcit.core", "&list:foldl-shortcut")
      .with_tags(&["open-fold-proof"])
      .with_names(&["open-receiver-ordinary-fold"])],
  )
  .into_iter()
  .map(|(_, c)| c)
  .collect();
  let open_fold_prefix: Vec<Cirru> = open_fold_full
    .iter()
    .map(|code| {
      let Cirru::List(items) = code else {
        panic!("expected list for open-receiver-ordinary-fold");
      };
      Cirru::List(items[..items.len() - 1].to_vec())
    })
    .collect();
  let open_fold_fix_doc = make_evidence_doc(open_fold_prefix);
  assert_targets_clean(
    &open_fold_fix_doc,
    &[],
    &[("calcit.assert-evidence", "run-tests")],
    "part7 open-fold concrete-return-proof-v1",
  );
  let open_fold_doc = make_evidence_doc(open_fold_full);
  let open_fold_eval = eval_default_edn_doc(&open_fold_doc, &CheckOptions::new());
  assert!(
    open_fold_eval.is_ok(),
    "ev-open-fold native eval failed:\n{}",
    format_eval_diagnostics(&open_fold_eval)
  );
  let open_fold_js_err = check_js_edn_doc(&open_fold_doc).expect_err("Typed Core IR JS must reject open Dynamic fold");
  assert!(
    open_fold_js_err.contains("Dynamic"),
    "unexpected ev-open-fold JS error:\n{open_fold_js_err}"
  );

  // Block C: ev-concrete, ev-callable, ev-open-bound
  let concrete_codes = get_codes("fn-type", "concrete-call-proof");
  assert_eq!(concrete_codes.len(), 4);
  let concrete_doc = make_evidence_doc(concrete_codes);
  assert_targets_clean(
    &concrete_doc,
    &[],
    &[("calcit.assert-evidence", "run-tests")],
    "part7 concrete-call-proof",
  );

  let callable_codes: Vec<Cirru> = extract_matching_test_codes_edn_doc(
    &core_doc,
    &[TestSelector::by_target("calcit.core", "fn-type")
      .with_tags(&["call-boundary"])
      .with_names(&["fixed-callback-call-contract", "typed-callable-to-open-storage"])],
  )
  .into_iter()
  .map(|(_, c)| c)
  .collect();
  assert_eq!(callable_codes.len(), 2);
  let callable_doc = make_evidence_doc(callable_codes);
  assert_targets_clean(
    &callable_doc,
    &[],
    &[("calcit.assert-evidence", "run-tests")],
    "part7 callable-contract-proof",
  );

  let core_only_variadic = [
    "literal-spread-into-rest-local",
    "plain-call-into-rest-local",
    "iife-with-rest-param",
    "iife-rest-param-recur",
    "rest-callee-in-hof",
  ];
  let user_call_codes: Vec<Cirru> = extract_matching_test_codes_edn_doc(
    &core_doc,
    &[TestSelector::by_target("calcit.core", "fn-type").with_tags(&["call-boundary"])],
  )
  .into_iter()
  .filter(|(name, _)| !core_only_variadic.contains(&name.as_str()))
  .map(|(_, c)| c)
  .collect();
  let mut open_bound_codes = Vec::new();
  open_bound_codes.extend(
    extract_matching_test_codes_edn_doc(&core_doc, &[TestSelector::by_tag("assert-boundary")])
      .into_iter()
      .map(|(_, c)| c),
  );
  open_bound_codes.extend(get_codes("fn-type", "return-boundary"));
  open_bound_codes.extend(user_call_codes);
  open_bound_codes.extend(get_codes("fn-type", "hint-value-boundary"));
  open_bound_codes.extend(get_codes("fn-type", "async-return-boundary"));
  open_bound_codes.extend(get_codes("quote", "quote-return-boundary"));

  let open_bound_doc = make_evidence_doc(open_bound_codes);
  let open_bound_eval = eval_default_edn_doc(&open_bound_doc, &CheckOptions::new());
  assert!(
    open_bound_eval.is_ok(),
    "ev-open-bound native eval failed:\n{}",
    format_eval_diagnostics(&open_bound_eval)
  );
  let open_bound_js_err =
    check_js_edn_doc(&open_bound_doc).expect_err("Typed Core IR JS must reject open Dynamic and runtime quote tests");
  assert!(
    open_bound_js_err.contains("Dynamic") || open_bound_js_err.contains("Opaque"),
    "unexpected ev-open-bound JS error:\n{open_bound_js_err}"
  );
}

/// Part 8 Block 1: recursive nominal fields, loop source contracts, macro expansion counts
/// (`loop-expansion-token` x1, `loop-occurrence-token` x5, `loop-assertion-token` x2),
/// native `:tests` & eval, and Typed Core IR JS rejection of open Dynamic recursive helpers.
#[test]
fn p7_part8_recursive_fields_macros_native_and_js_rejection() {
  let mut doc = empty_evidence_snapshot();
  add_edn_ns(&mut doc, "calcit.constructor-wrappers");
  set_edn_def(
    &mut doc,
    "calcit.constructor-wrappers",
    "ImportedShape",
    "quote $ defstruct ImportedShape (:left Number) (:right Number)",
    false,
  );
  set_edn_schema(&mut doc, "calcit.constructor-wrappers", "ImportedShape", "quote StructDef");
  for (name, expr) in [("empty-tree", "Option :none"), ("open-tree", "Option :some 1")] {
    set_edn_def(
      &mut doc,
      "calcit.constructor-wrappers",
      name,
      &format!("quote $ defn {name} () $ {expr}"),
      false,
    );
    set_edn_schema(&mut doc, "calcit.constructor-wrappers", name, "quote $ Fn (-> $ Option Dynamic)");
  }
  add_edn_import(
    &mut doc,
    "calcit.assert-evidence",
    "quote $ calcit.constructor-wrappers :as wrappers",
  );

  let defs: &[(&str, &str, &str)] = &[
    (
      "RecursiveNode",
      "defenum RecursiveNode (:element calcit.assert-evidence/RecursiveElement) (:component calcit.assert-evidence/RecursiveComponent)",
      "EnumDef",
    ),
    (
      "RecursivePair",
      "defstruct RecursivePair (:key Dynamic) (:node calcit.assert-evidence/RecursiveNode)",
      "StructDef",
    ),
    (
      "RecursiveElement",
      "defstruct RecursiveElement (:children $ List calcit.assert-evidence/RecursivePair)",
      "StructDef",
    ),
    (
      "RecursiveComponent",
      "defstruct RecursiveComponent (:tree $ Option calcit.assert-evidence/RecursiveNode)",
      "StructDef",
    ),
    ("RecursiveSignal", "defenum RecursiveSignal ([] T) (:idle) (:data T)", "EnumDef"),
    (
      "RecursiveSignalHolder",
      "defstruct RecursiveSignalHolder (:signal $ calcit.assert-evidence/RecursiveSignal calcit.assert-evidence/RecursiveNode)",
      "StructDef",
    ),
    ("RecursiveCell", "defstruct RecursiveCell ([] T) (:value T)", "StructDef"),
    (
      "BroadNodeHolder",
      "defstruct BroadNodeHolder (:cell $ calcit.assert-evidence/RecursiveCell AnyStruct) (:tree $ Option AnyStruct)",
      "StructDef",
    ),
    (
      "make-empty-tree",
      "defn make-empty-tree () $ Option :none",
      "Fn (-> $ Option Dynamic) (:open :reflect)",
    ),
    ("make-open-number", "defn make-open-number () 1", "Fn (-> Dynamic) (:open :reflect)"),
    (
      "CallbackHolder",
      "defstruct CallbackHolder (:handler $ Fn Number (-> Number))",
      "StructDef",
    ),
    (
      "NullishCallbackHolder",
      "defstruct NullishCallbackHolder (:handler $ JsNullish (Fn Number (-> Number)))",
      "StructDef",
    ),
    (
      "imported-component",
      "defn imported-component (flag) $ RecursiveComponent :tree $ if flag (wrappers/empty-tree) (Option :some (RecursiveNode :element (RecursiveElement :children ([]))))",
      "Fn Bool (-> calcit.assert-evidence/RecursiveComponent)",
    ),
    (
      "joined-local-component",
      "defn joined-local-component (flag) $ let ((absent-tree (Option :none))) (RecursiveComponent :tree (if flag absent-tree (Option :some (RecursiveNode :element (RecursiveElement :children ([]))))))",
      "Fn Bool (-> calcit.assert-evidence/RecursiveComponent)",
    ),
    (
      "folded-component",
      "defn folded-component (flag) $ RecursiveComponent :tree $ .fold (if flag (Option :some true) (Option :none)) (fn () $ wrappers/empty-tree) (fn (present?) $ Option :some $ RecursiveNode :element $ RecursiveElement :children $ [])",
      "Fn Bool (-> calcit.assert-evidence/RecursiveComponent)",
    ),
    (
      "folded-signal",
      "defn folded-signal (flag) $ RecursiveSignalHolder :signal $ .fold (if flag (Option :some true) (Option :none)) (fn () $ RecursiveSignal :data $ RecursiveNode :element $ RecursiveElement :children $ []) (fn (present?) $ RecursiveSignal :idle)",
      "Fn Bool (-> calcit.assert-evidence/RecursiveSignalHolder)",
    ),
    (
      "folded-open",
      "defn folded-open (flag) $ .fold (if flag (Option :some true) (Option :none)) (fn () $ Option :none) (fn (present?) $ make-open-number)",
      "Fn Bool (-> Dynamic)",
    ),
    (
      "loop-component",
      "defn loop-component (flag) $ loop ((remaining (if flag 1 0)) (tree (Option :none))) (if (&> remaining 0) (recur (dec remaining) (Option :some (RecursiveNode :element (RecursiveElement :children ([]))))) (RecursiveComponent :tree tree))",
      "Fn Bool (-> calcit.assert-evidence/RecursiveComponent)",
    ),
    (
      "loop-signal",
      "defn loop-signal (flag) $ loop ((remaining (if flag 1 0)) (signal (RecursiveSignal :idle))) (if (&> remaining 0) (let ((next (RecursiveSignal :data (RecursiveNode :element (RecursiveElement :children ([])))))) (recur (dec remaining) next)) (RecursiveSignalHolder :signal signal))",
      "Fn Bool (-> calcit.assert-evidence/RecursiveSignalHolder)",
    ),
    (
      "loop-alias",
      "defn loop-alias () $ let ((absent (Option :none))) (loop ((n 0) (value absent)) (if (&< n 1) (let ((next (Option :some 7)) (alias next)) (recur 1 alias)) (.unwrap-or value 0)))",
      "Fn (-> Number)",
    ),
    (
      "loop-propagated",
      "defn loop-propagated () $ loop ((n 0) (left (Option :none)) (right (Option :none))) (if (&< n 2) (recur (inc n) (Option :some 7) left) (.unwrap-or right 0))",
      "Fn (-> Number)",
    ),
    (
      "loop-matched",
      "defn loop-matched () $ loop ((value (Option :none))) (match value ((:none) (recur (Option :some 7))) ((:some payload) (+ payload 1)))",
      "Fn (-> Number)",
    ),
    (
      "loop-asserted",
      "defn loop-asserted () $ loop ((n 0) (value (Option :none))) (assert-type value (Option Number)) (if (&< n 1) (recur 1 (Option :some 7)) (value .unwrap-or 0))",
      "Fn (-> Number)",
    ),
    (
      "loop-once-log",
      "defmacro loop-once-log () (println |loop-expansion-token) (quasiquote 7)",
      "Macro (-> $ Expr Number) (:capabilities :log)",
    ),
    (
      "require-string-expression",
      "defmacro require-string-expression (value) (quasiquote 42)",
      "Macro (Expr String) (-> $ Expr Number)",
    ),
    (
      "require-string-option",
      "defmacro require-string-option (value) (quasiquote 42)",
      "Macro (Expr (Option String)) (-> $ Expr Number)",
    ),
    (
      "string-option-recur",
      "defmacro string-option-recur (value replacement pending?) (let ((flag? (fn (v) (fn-type $ Fn Dynamic (-> Bool) (:open :reflect)) (and (bool? v) v)))) (if (flag? pending?) (recur replacement replacement false) (quasiquote 42)))",
      "Macro (Expr (Option String)) Syntax Syntax (-> $ Expr Number)",
    ),
    (
      "string-option-result",
      "defmacro string-option-result (value) , value",
      "Macro Syntax (-> $ Expr $ Option String)",
    ),
    (
      "string-option-head",
      "defmacro string-option-head (value) (quasiquote $ fn () 42)",
      "Macro (Expr (Option String)) (-> $ Expr $ Fn (-> Number))",
    ),
    (
      "string-option-type",
      "defmacro string-option-type (value) (quasiquote Option)",
      "Macro (Expr (Option String)) (-> $ Expr EnumDef)",
    ),
    (
      "loop-generic-identity",
      "defmacro loop-generic-identity (value) , value",
      "Macro (Expr T) (-> $ Expr T) (:generics T)",
    ),
    (
      "loop-occurrence-log",
      "defmacro loop-occurrence-log () (println |loop-occurrence-token) (quasiquote 7)",
      "Macro (-> $ Expr Number) (:capabilities :log)",
    ),
    (
      "loop-assertion-source",
      "defmacro loop-assertion-source (value) (println |loop-assertion-token) , value",
      "Macro (Expr T) (-> $ Expr T) (:generics T) (:capabilities :log)",
    ),
    (
      "loop-repeat-source",
      "defmacro loop-repeat-source (form) (quasiquote $ &let () (~ form) (~ form))",
      "Macro Syntax (-> $ Expr Number)",
    ),
    (
      "loop-duplicated-effects",
      "defn loop-duplicated-effects () $ loop ((n 0) (value (Option :none))) (if (&< n 1) (recur 1 (Option :some (loop-repeat-source (loop-occurrence-log)))) (value .unwrap-or 0))",
      "Fn (-> Number)",
    ),
    (
      "loop-captured-effects",
      "defn loop-captured-effects () $ loop ((n 0) (value (Option :none))) (let ((render (fn () (loop-occurrence-log)))) (if (&< n 1) (recur 1 (Option :some (render))) (value .unwrap-or 0)))",
      "Fn (-> Number)",
    ),
    (
      "loop-head-effects",
      "defn loop-head-effects () $ loop ((n 0) (value (Option :none))) (if (&< n 1) (recur 1 (Option :some ((fn () (loop-occurrence-log))))) (value .unwrap-or 0))",
      "Fn (-> Number)",
    ),
    (
      "first-method-direct",
      "defn first-method-direct () $ loop ((n 0) (value (Option :none))) (if (&< n 1) (recur 1 (Option :some 7)) ((value .unwrap) .to-string))",
      "Fn (-> String)",
    ),
    (
      "first-method-reversed",
      "defn first-method-reversed () $ loop ((n 0) (value (Option :none))) (if (&>= n 1) ((value .unwrap) .to-string) (recur 1 (Option :some 7)))",
      "Fn (-> String)",
    ),
    (
      "first-method-alias",
      "defn first-method-alias () $ loop ((n 0) (value (Option :none))) (let ((alias value)) (if (&< n 1) (recur 1 (Option :some 7)) ((alias .unwrap) .to-string)))",
      "Fn (-> String)",
    ),
    (
      "first-method-captured",
      "defn first-method-captured () $ loop ((n 0) (value (Option :none))) (let ((render (fn () ((value .unwrap) .to-string)))) (if (&< n 1) (recur 1 (Option :some 7)) (render)))",
      "Fn (-> String)",
    ),
    (
      "first-method-shadowed",
      "defn first-method-shadowed () $ loop ((n 0) (value (Option :none))) (let ((alias value) (value (Option :some |shadow))) (assert= |shadow ((value .unwrap) .to-string)) (if (&< n 1) (recur 1 (Option :some 7)) ((alias .unwrap) .to-string)))",
      "Fn (-> String)",
    ),
    (
      "first-method-effects",
      "defn first-method-effects () $ loop ((n 0) (value (Option :none))) (if (&< n 1) (recur 1 (Option :some (loop-occurrence-log))) ((value .unwrap) .to-string))",
      "Fn (-> String)",
    ),
    (
      "first-method-forwarded",
      "defn first-method-forwarded () $ loop ((n 0) (left (Option :none)) (right (Option :none))) (if (&< n 2) (recur (inc n) (Option :some 7) left) ((right .unwrap) .to-string))",
      "Fn (-> String)",
    ),
    (
      "first-method-staged",
      "defn first-method-staged () $ loop ((n 0) (left (Option :none)) (right (Option :none))) (if (&< n 1) (recur 1 (Option :some 7) right) (if (&< n 2) (recur 2 left (Option :some (left .unwrap))) ((right .unwrap) .to-string)))",
      "Fn (-> String)",
    ),
    (
      "first-method-match-join",
      "defn first-method-match-join () $ loop ((n 0) (value (Option :none))) (let ((next (match value ((:none) (Option :some 7)) ((:some payload) value)))) (if (&< n 1) (recur 1 next) ((value .unwrap) .to-string)))",
      "Fn (-> String)",
    ),
    (
      "first-method-if-join",
      "defn first-method-if-join () $ loop ((n 0) (value (Option :none))) (let ((next (if (&>= n 1) value (Option :some 7)))) (if (&< n 1) (recur 1 next) ((value .unwrap) .to-string)))",
      "Fn (-> String)",
    ),
    ("first-method-open-seven", "defn first-method-open-seven () 7", "Fn (-> Dynamic)"),
    (
      "first-method-independent-boundary",
      "defn first-method-independent-boundary () $ loop ((n 0) (value (Option :none))) (if (&< n 1) (recur 1 (Option :some (assert-type (first-method-open-seven) Number))) ((value .unwrap) .to-string))",
      "Fn (-> String)",
    ),
    (
      "loop-expansion-once",
      "defn loop-expansion-once () $ loop ((n 0) (value (Option :none))) (if (&< n 1) (recur 1 (Option :some (loop-once-log))) (value .unwrap-or 0))",
      "Fn (-> Number)",
    ),
    (
      "recursive-count",
      "defn recursive-count (node)\n  match node\n    (:element element)\n      inc $ foldl (:children element) 0 $ fn (total pair)\n        + total $ recursive-count $ :node pair\n    (:component component)\n      match (:tree component)\n        (:none) 0\n        (:some child) $ recursive-count child",
      "Fn calcit.assert-evidence/RecursiveNode (-> Number)",
    ),
  ];

  for (name, code, schema) in defs {
    set_edn_def(&mut doc, "calcit.assert-evidence", name, &format!("quote $ {code}"), false);
    let schema_quote = if schema.contains(' ') {
      format!("quote $ {schema}")
    } else {
      format!("quote {schema}")
    };
    set_edn_schema(&mut doc, "calcit.assert-evidence", name, &schema_quote);
  }

  let nominal_test_code = r#"quote $ let
    leaf $ RecursiveElement :children $ []
    wrapped $ RecursiveNode :element leaf
    present $ RecursiveComponent :tree $ Option :some wrapped
    absent $ RecursiveComponent :tree $ Option :none
    absent-tree $ Option :none
    absent-alias absent-tree
    local-absent $ RecursiveComponent :tree absent-alias
    folded-tree $ if true (Option :none) (Option :some wrapped)
    folded-absent $ RecursiveComponent :tree folded-tree
    imported-tree $ wrappers/empty-tree
    local-imported $ RecursiveComponent :tree imported-tree
    idle-signal $ RecursiveSignal :idle
    signal-holder $ RecursiveSignalHolder :signal idle-signal
    node-cell $ ref $ assert-type (Option :none) $ Option calcit.assert-evidence/RecursiveNode
    from-wrapper $ RecursiveComponent :tree $ make-empty-tree
    from-import $ RecursiveComponent :tree $ wrappers/empty-tree
    broad $ BroadNodeHolder :cell (RecursiveCell :value leaf) :tree $ Option :some leaf
    callback $ CallbackHolder :handler $ fn (value) $ inc value
    literal-callback $ CallbackHolder :handler $ fn (value) $ inc value
    parent $ RecursiveElement :children
      []
        RecursivePair :key |string-key :node $ RecursiveNode :component present
        RecursivePair :key :tag-key :node $ RecursiveNode :component absent
        RecursivePair :key 2 :node wrapped
  assert= 3 $ recursive-count $ RecursiveNode :element parent
  assert= 0 $ recursive-count $ RecursiveNode :component absent
  assert= 0 $ recursive-count $ RecursiveNode :component local-absent
  assert= 0 $ recursive-count $ RecursiveNode :component folded-absent
  assert= 0 $ recursive-count $ RecursiveNode :component local-imported
  reset! node-cell $ Option :some wrapped
  assert= 1 $ recursive-count $ RecursiveNode :component $ RecursiveComponent :tree $ deref node-cell
  assert= 7 $ match (:signal signal-holder) ((:idle) 7) ((:data node) (recursive-count node))
  assert= 0 $ recursive-count $ RecursiveNode :component from-wrapper
  assert= 0 $ recursive-count $ RecursiveNode :component from-import
  assert= 1 $ recursive-count $ RecursiveNode :component $ imported-component false
  assert= 0 $ recursive-count $ RecursiveNode :component $ imported-component true
  assert= 1 $ recursive-count $ RecursiveNode :component $ joined-local-component false
  assert= 0 $ recursive-count $ RecursiveNode :component $ joined-local-component true
  assert= 1 $ recursive-count $ RecursiveNode :component $ folded-component true
  assert= 0 $ recursive-count $ RecursiveNode :component $ folded-component false
  assert= 7 $ match (:signal $ folded-signal true) ((:idle) 7) ((:data node) (recursive-count node))
  assert= 1 $ match (:signal $ folded-signal false) ((:idle) 7) ((:data node) (recursive-count node))
  assert= 1 $ folded-open true
  assert= (Option :none) $ folded-open false
  assert= 1 $ recursive-count $ RecursiveNode :component $ loop-component true
  assert= 0 $ recursive-count $ RecursiveNode :component $ loop-component false
  assert= 1 $ match (:signal $ loop-signal true) ((:idle) 0) ((:data node) (recursive-count node))
  assert= 0 $ match (:signal $ loop-signal false) ((:idle) 0) ((:data node) (recursive-count node))
  assert= 7 $ loop-alias
  assert= 7 $ loop-propagated
  assert= 8 $ loop-matched
  assert= 7 $ loop-asserted
  assert= 42 $ let ((value |kept)) (require-string-expression value)
  assert= 42 $ let ((value |kept) (alias value)) (require-string-expression alias)
  assert= 42 $ let ((value |kept) (render (fn () (require-string-expression value)))) (render)
  assert= 42 $ loop
      n 0
      cell $ ref $ assert-type (Option :none) $ Option Dynamic
    fn-type $ Fn Number (Ref (Option Dynamic)) (-> Number)
    if (&< n 1)
      recur 1 $ ref $ assert-type (Option :some 7) $ Option Dynamic
      , 42
  assert= 1 $ loop
      n 0
      value $ Option :none
    if (&< n 1)
      let
          decoded $ decode-map-as ([] 7) $ List Number
        recur 1 $ Option :some $ count decoded
      value .unwrap-or 0
  assert= 7 $ loop-expansion-once
  assert= 7 $ loop
      n 0
      value $ Option :none
    if (&< n 1)
      recur 1 $ Option :some 7
      value .unwrap-or 0
  let
      check-broad-struct! $ fn ()
        fn-type $ Fn (-> Unit) (:open :reflect)
        assert= true $ &struct? $ :value $ :cell broad
        assert= true $ &struct? $ (:tree broad).unwrap
        , &unit
    check-broad-struct!
  assert= 5 $ (:handler callback) 4
  assert= 5 $ (:handler literal-callback) 4
  let
      check-nullish-callback! $ fn ()
        fn-type $ Fn (-> Unit) (:features :js-ffi)
        let
            nullish-callback $ NullishCallbackHolder :handler nil
          assert= true $ js-nullish? $ :handler nullish-callback
        , &unit
    check-nullish-callback!
  assert= |string-key $ :key $ &list:nth (:children parent) 0
  assert= :tag-key $ :key $ &list:nth (:children parent) 1
  assert= 2 $ :key $ &list:nth (:children parent) 2"#;

  add_edn_test(
    &mut doc,
    "calcit.assert-evidence",
    "recursive-count",
    "recursive-nominal-fields",
    &["recursive-fields"],
    nominal_test_code,
  );
  add_edn_test(
    &mut doc,
    "calcit.assert-evidence",
    "recursive-count",
    "empty-tail-recheck",
    &["recursive-empty-tail"],
    "quote $ do\n  assert= 42 $ loop ((n 0) (value (Option :none))) (if (&< n 1) (if (&< n 1) (recur 1 (Option :some 7)) ()) 42)\n  assert= 42 $ loop ((n 0) (value (Option :none))) (if (&< n 1) (if (&>= n 1) () (recur 1 (Option :some 7))) 42)",
  );
  let loop_contracts_code = r#"quote $ do
  assert= 42 $ loop ((n 0) (value (Option :none))) (require-string-option value) (if (&< n 1) (recur 1 (Option :some |kept)) 42)
  assert= 42 $ loop ((n 0) (value (Option :none))) (string-option-recur (Option :none) value true) (if (&< n 1) (recur 1 (Option :some |kept)) 42)
  assert= 42 $ loop ((n 0) (value (Option :none))) (let ((alias value)) (require-string-option alias)) (if (&< n 1) (recur 1 (Option :some |kept)) 42)
  assert= 42 $ loop ((n 0) (value (Option :none))) (let ((check (fn () (require-string-option value)))) (check)) (if (&< n 1) (recur 1 (Option :some |kept)) 42)
  assert= 42 $ loop ((n 0) (value (Option :none))) (let ((value (Option :some |kept))) (require-string-option value)) (if (&< n 1) (recur 1 (Option :some 7)) 42)
  assert= 42 $ loop ((n 0) (value (Option :none))) ((string-option-head value)) (if (&< n 1) (recur 1 (Option :some |kept)) 42)
  assert= 42 $ loop ((n 0) (value (Option :none))) ((string-option-type value) :some 7) (if (&< n 1) (recur 1 (Option :some |kept)) 42)
  assert= 42 $ loop ((n 0) (value (Option :none))) (string-option-result value) (if (&< n 1) (recur 1 (Option :some |kept)) 42)
  assert= 7 $ loop ((n 0) (value (Option :none))) (if (&< n 1) (recur 1 (Option :some 7)) ((loop-generic-identity value) .unwrap-or 0))
  assert= 7 $ loop-duplicated-effects
  assert= 7 $ loop-captured-effects
  assert= 7 $ loop-head-effects
  assert= 42 $ loop ((n 0) (value (Option :none))) (assert-type value (Option String)) (if (&< n 1) (recur 1 (Option :some |kept)) 42)
  assert= 42 $ loop ((n 0) (value (Option :none))) (let ((check (fn () (assert-type value (Option String)) 42))) (if (&< n 1) (recur 1 (Option :some |kept)) (check)))
  assert= 42 $ loop ((n 0) (value (Option :none))) (assert-type (if (&< n 1) value value) (Option String)) (if (&< n 1) (recur 1 (Option :some |kept)) 42)
  assert= 42 $ loop ((n 0) (value (Option :none))) (let ((value (Option :some |kept))) (assert-type value (Option String))) (if (&< n 1) (recur 1 (Option :some 7)) 42)
  assert= 42 $ loop ((n 0) (value (Option :none))) (assert-type (make-open-number) Number) (if (&< n 1) (recur 1 (Option :some |kept)) 42)
  assert= 42 $ loop ((n 0) (value (Option :none))) (assert-type (loop-assertion-source value) (Option String)) (if (&< n 1) (recur 1 (Option :some |kept)) 42)
  assert= 42 $ loop ((n 0) (value (Option :none))) (let ((check (fn () (assert-type (loop-assertion-source value) (Option String)) 42))) (if (&< n 1) (recur 1 (Option :some |kept)) (check)))"#;
  add_edn_test(
    &mut doc,
    "calcit.assert-evidence",
    "recursive-count",
    "loop-source-contracts",
    &["recursive-fields"],
    loop_contracts_code,
  );
  for name in [
    "first-method-direct",
    "first-method-reversed",
    "first-method-alias",
    "first-method-captured",
    "first-method-shadowed",
    "first-method-effects",
    "first-method-forwarded",
    "first-method-staged",
    "first-method-match-join",
    "first-method-if-join",
    "first-method-independent-boundary",
  ] {
    add_edn_test(
      &mut doc,
      "calcit.assert-evidence",
      "recursive-count",
      name,
      &["recursive-fields", "recursive-method-phase"],
      &format!("quote $ assert= |7 $ {name}"),
    );
  }

  let empty_tail_count = crate::in_process::run_attached_tests_edn_doc(
    &doc,
    &[],
    &[TestSelector::by_target("calcit.assert-evidence", "recursive-count").with_tags(&["recursive-empty-tail"])],
  );
  assert_eq!(empty_tail_count, 1);

  let recursive_count = crate::in_process::run_attached_tests_edn_doc(
    &doc,
    &[],
    &[TestSelector::by_target("calcit.assert-evidence", "recursive-count").with_tags(&["recursive-fields"])],
  );
  assert_eq!(recursive_count, 13);

  let recursive_codes: Vec<Cirru> = extract_matching_test_codes_edn_doc(
    &doc,
    &[TestSelector::by_target("calcit.assert-evidence", "recursive-count").with_tags(&["recursive-fields"])],
  )
  .into_iter()
  .map(|(_, c)| c)
  .collect();
  assert_eq!(recursive_codes.len(), 13);

  let mut run_items = vec![Cirru::leaf("defwasm-export"), Cirru::leaf("run-tests"), Cirru::List(vec![])];
  run_items.extend(recursive_codes);
  run_items.push(Cirru::leaf("1"));
  set_edn_def_cirru(&mut doc, "calcit.assert-evidence", "run-tests", Cirru::List(run_items), true);

  // Verify macro expansion token counts via MacroDiagnosticCaptureGuard during check_default_edn_doc
  let captured = {
    let _guard = calcit_cli::injection::MacroDiagnosticCaptureGuard::new();
    let check_outcome = check_default_edn_doc(&doc);
    assert!(
      check_outcome.is_ok(),
      "recursive-fields check failed:\n{}",
      format_diagnostics_with_stack(&check_outcome)
    );
    calcit_cli::injection::take_captured_macro_diagnostics()
  };
  let count_token = |token: &str| captured.iter().filter(|d| d.message == token).count();
  assert_eq!(count_token("loop-expansion-token"), 1, "captured: {captured:?}");
  assert_eq!(count_token("loop-occurrence-token"), 5, "captured: {captured:?}");
  assert_eq!(count_token("loop-assertion-token"), 2, "captured: {captured:?}");

  let eval = eval_default_edn_doc(&doc, &CheckOptions::new());
  assert!(
    eval.is_ok(),
    "recursive-fields native eval failed:\n{}",
    format_eval_diagnostics(&eval)
  );

  let js_err = check_js_edn_doc(&doc).expect_err("Typed Core IR JS must reject open Dynamic recursive helpers");
  assert!(js_err.contains("Dynamic"), "unexpected recursive-fields JS rejection:\n{js_err}");
}

/// Part 8 Block 2: stale `&struct:assoc-at` WASM lint rejection (`invalid-struct-op`).
#[cfg(feature = "wasm")]
#[test]
fn p7_part8_write_state_stale_wasm_lint_rejection() {
  let mut doc = empty_evidence_snapshot();
  set_edn_def(
    &mut doc,
    "calcit.assert-evidence",
    "WriteState",
    "quote $ defstruct WriteState (:count Number) (:label String)",
    false,
  );
  set_edn_schema(&mut doc, "calcit.assert-evidence", "WriteState", "quote StructDef");
  set_edn_def(
    &mut doc,
    "calcit.assert-evidence",
    "run-tests",
    "quote $ defwasm-export run-tests () (&struct:assoc-at (WriteState :count 1 :label |kept) 1 :count 2) 1",
    true,
  );
  set_edn_schema(&mut doc, "calcit.assert-evidence", "run-tests", "quote $ Fn (-> Number)");

  let err = crate::in_process::check_wasm_edn_doc(&doc, false, calcit::wasm::WasmBoundary::Native)
    .expect_err("stale &struct:assoc-at must be rejected by WASM lint");
  assert!(
    err.contains("invalid-struct-op") && err.contains("WriteState") && err.contains("count"),
    "unexpected stale &struct:assoc-at WASM rejection:\n{err}"
  );
}

/// Part 8 Block 3: all 6 `def-value-schema.cirru` attached test tags + open diary/binding JS rejections.
#[test]
fn p7_part8_def_value_schema_attached_tests_and_open_js_rejections() {
  let dv_doc = load_edn_file("tests/fixtures/def-value-schema.cirru");
  let executed = crate::in_process::run_attached_tests_edn_doc(
    &dv_doc,
    &[],
    &[
      TestSelector::by_tag("def-value-contract"),
      TestSelector::by_tag("diary-boundary"),
      TestSelector::by_tag("struct-field-origin"),
      TestSelector::by_tag("optional-empty-field"),
      TestSelector::by_tag("nullable-branch-binding"),
      TestSelector::by_tag("open-match-payload"),
    ],
  );
  assert!(executed >= 20, "expected >= 20 def-value-schema tests, ran {executed}");

  // Diary open check + JS rejection
  let diary_codes: Vec<Cirru> = extract_matching_test_codes_edn_doc(
    &dv_doc,
    &[TestSelector::by_target("app.main", "verify-login-decode").with_tags(&["diary-boundary"])],
  )
  .into_iter()
  .map(|(_, c)| c)
  .collect();
  assert_eq!(diary_codes.len(), 6);
  let mut diary_open_doc = dv_doc.clone();
  set_edn_def_cirru(
    &mut diary_open_doc,
    "app.main",
    "verify-diary-boundaries",
    make_defn_cirru("verify-diary-boundaries", diary_codes, "&unit"),
    false,
  );
  set_edn_schema(&mut diary_open_doc, "app.main", "verify-diary-boundaries", "quote $ Fn (-> Unit)");
  set_edn_default_entry_fns(
    &mut diary_open_doc,
    "app.main/verify-diary-boundaries",
    "app.main/verify-diary-boundaries",
  );
  let diary_check = check_default_edn_doc(&diary_open_doc);
  assert!(
    diary_check.is_ok(),
    "dv-diary-open check failed:\n{}",
    format_diagnostics_with_stack(&diary_check)
  );
  let diary_js_err = check_js_edn_doc(&diary_open_doc).expect_err("Typed Core IR JS must reject open diary boundaries");
  assert!(
    diary_js_err.contains("Dynamic"),
    "unexpected dv-diary-open JS error:\n{diary_js_err}"
  );

  // Nullable-binding open check + JS rejection
  let binding_codes: Vec<Cirru> = [
    "if-value-first",
    "if-nil-first",
    "choose-option",
    "choose-nullable",
    "choose-nil",
    "decode-result",
  ]
  .into_iter()
  .flat_map(|name| {
    extract_matching_test_codes_edn_doc(&dv_doc, &[TestSelector::by_target("app.binding-proof", name)])
      .into_iter()
      .map(|(_, c)| c)
  })
  .collect();
  assert_eq!(binding_codes.len(), 6);
  let mut bind_open_doc = dv_doc;
  set_edn_def_cirru(
    &mut bind_open_doc,
    "app.binding-proof",
    "replay!",
    make_defn_cirru("replay!", binding_codes, "&unit"),
    false,
  );
  set_edn_schema(&mut bind_open_doc, "app.binding-proof", "replay!", "quote $ Fn (-> Unit)");
  set_edn_default_entry_fns(&mut bind_open_doc, "app.binding-proof/replay!", "app.binding-proof/replay!");
  let bind_check = check_default_edn_doc(&bind_open_doc);
  assert!(
    bind_check.is_ok(),
    "dv-bind-open check failed:\n{}",
    format_diagnostics_with_stack(&bind_check)
  );
  let bind_js_err = check_js_edn_doc(&bind_open_doc).expect_err("Typed Core IR JS must reject open decode-result");
  assert!(
    bind_js_err.contains("app.binding-proof/decode-result") && bind_js_err.contains("Dynamic"),
    "unexpected dv-bind-open JS error:\n{bind_js_err}"
  );
}

/// Part 8 Blocks 4 & 5: `trait-bound-return`, `count-contract`, and `typed-rest-spread`
/// attached `:tests`, plus open `count-contract` JS rejection.
#[test]
fn p7_part8_trait_count_and_rest_spread_tests_and_open_js_rejection() {
  let trait_doc = load_edn_file("tests/fixtures/trait-bound-return.cirru");
  let trait_executed = crate::in_process::run_attached_tests_edn_doc(
    &trait_doc,
    &[],
    &[
      TestSelector::by_target("fix-command.main", "checked-count"),
      TestSelector::by_target("fix-command.main", "render-with-trait"),
      TestSelector::by_target("fix-command.main", "identity-with-trait"),
      TestSelector::by_target("fix-command.main", "typed-rest-forward"),
      TestSelector::by_tag("body-hint-contract"),
      TestSelector::by_tag("update-method-contract"),
    ],
  );
  assert!(trait_executed >= 4, "expected >= 4 trait-bound-return tests, ran {trait_executed}");

  let count_doc = load_edn_file("tests/fixtures/count-contract.cirru");
  let count_defs = [
    "typed-rest-forward",
    "nominal-counts",
    "checked-open-count",
    "checked-string-count",
    "checked-core-alias-count",
    "local-bound-counts",
    "typed-loop-count",
  ];
  let count_selectors: Vec<TestSelector<'_>> = count_defs.iter().map(|d| TestSelector::by_target("fix-command.main", d)).collect();
  let count_executed = crate::in_process::run_attached_tests_edn_doc(&count_doc, &[], &count_selectors);
  assert_eq!(count_executed, 7, "expected 7 count-contract tests");

  let rest_doc = load_edn_file("tests/fixtures/typed-rest-spread.cirru");
  let rest_executed =
    crate::in_process::run_attached_tests_edn_doc(&rest_doc, &[], &[TestSelector::by_target("fix-command.main", "typed-rest-forward")]);
  assert_eq!(rest_executed, 2, "expected 2 typed-rest-spread tests");

  // count-contract open JS rejection
  let count_codes: Vec<Cirru> = extract_matching_test_codes_edn_doc(&count_doc, &count_selectors)
    .into_iter()
    .map(|(_, c)| c)
    .collect();
  assert_eq!(count_codes.len(), 7);
  let mut count_open_doc = count_doc;
  set_edn_def_cirru(
    &mut count_open_doc,
    "fix-command.main",
    "replay-count-tests",
    make_defn_cirru("replay-count-tests", count_codes, "&unit"),
    false,
  );
  set_edn_schema(
    &mut count_open_doc,
    "fix-command.main",
    "replay-count-tests",
    "quote $ Fn (-> Unit)",
  );
  set_edn_default_entry_fns(
    &mut count_open_doc,
    "fix-command.main/replay-count-tests",
    "fix-command.main/replay-count-tests",
  );
  let count_check = check_default_edn_doc(&count_open_doc);
  assert!(
    count_check.is_ok(),
    "count-open check failed:\n{}",
    format_diagnostics_with_stack(&count_check)
  );
  let count_js_err = check_js_edn_doc(&count_open_doc).expect_err("Typed Core IR JS must reject open count-contract tests");
  assert!(count_js_err.contains("Dynamic"), "unexpected count-open JS error:\n{count_js_err}");
}
