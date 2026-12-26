//! Phase 8 in-process regression tests migrated from `scripts/check-known-assertion.mjs`
//! (`str-spaced` zero-arg multi-backend rejection, `enum-key` native trap/pass matrix,
//! `named-do` & `nominal-write` proof/native eval, `truthiness-effects` native eval,
//! `reset-result` native eval, and `logging-unit` proof audit).
//!
//! Every helper acquires `InProcessSession::new()` before loading snapshot data,
//! guaranteeing zero cross-test concurrency races under default parallel test execution.

use calcit::test_support::{CheckOptions, CheckOutcome};
use cirru_edn::Edn;
use cirru_parser::Cirru;

use crate::in_process::{
  TestSelector, add_edn_import, add_edn_ns, check_default_edn_doc, check_js_edn_doc, check_proof_targets_edn_doc, eval_default_edn_doc,
  extract_matching_test_codes_edn_doc, format_check_diagnostics, format_eval_diagnostics, get_edn_def_entry_cirru, parse_quoted_cirru,
  remove_edn_def, set_edn_def, set_edn_def_cirru, set_edn_default_entry_fns, set_edn_schema, set_edn_schema_cirru,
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

fn empty_evidence_snapshot() -> Edn {
  let edn_src = r#"
{} (:about "|in-process phase 8 evidence snapshot") (:package |calcit)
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

/// `str-spaced` called with zero arguments must be rejected across check-only, native eval,
/// Typed Core IR JS, and WASM/WASI compilation with `lack of args in str-spaced`.
#[test]
fn p8_str_spaced_zero_args_rejected_across_backends() {
  let doc = make_evidence_doc(vec![parse_quoted_cirru("quote $ str-spaced")]);

  let check = check_default_edn_doc(&doc);
  assert!(!check.is_ok(), "str-spaced zero args must fail check");
  let check_diag = format_diagnostics_with_stack(&check);
  assert!(
    check_diag.contains("lack of args in str-spaced"),
    "missing expected diagnostic in check:\n{check_diag}"
  );

  let eval = eval_default_edn_doc(&doc, &CheckOptions::new());
  assert!(!eval.is_ok(), "str-spaced zero args must fail native eval");
  let eval_diag = format_eval_diagnostics(&eval);
  assert!(
    eval_diag.contains("lack of args in str-spaced"),
    "missing expected diagnostic in eval:\n{eval_diag}"
  );

  let js_err = check_js_edn_doc(&doc).expect_err("str-spaced zero args must fail JS codegen");
  assert!(
    js_err.contains("lack of args in str-spaced"),
    "missing expected diagnostic in JS:\n{js_err}"
  );

  #[cfg(feature = "wasm")]
  {
    let wasm_err = crate::in_process::check_wasm_edn_doc(&doc, false, calcit::wasm::WasmBoundary::Native)
      .expect_err("str-spaced zero args must fail WASM");
    assert!(
      wasm_err.contains("lack of args in str-spaced"),
      "missing expected diagnostic in WASM:\n{wasm_err}"
    );
    let wasi_err = crate::in_process::check_wasm_edn_doc(&doc, true, calcit::wasm::WasmBoundary::Native)
      .expect_err("str-spaced zero args must fail WASI");
    assert!(
      wasi_err.contains("lack of args in str-spaced"),
      "missing expected diagnostic in WASI:\n{wasi_err}"
    );
  }
}

/// Native evaluation matrix for `Enum .contains?` across 8 key kinds (`0`, `-0`, `1.5` pass;
/// `&unit`, `false`, `true`, `|0`, `:zero` fail with `Enum .contains? expected a Number index`).
#[test]
fn p8_enum_key_contains_native_eval_matrix() {
  let cases: &[(&str, &str, bool)] = &[
    ("zero", "0", true),
    ("negative-zero", "-0", true),
    ("fraction", "1.5", true),
    ("unit", "&unit", false),
    ("false", "false", false),
    ("true", "true", false),
    ("string", "|0", false),
    ("tag", ":zero", false),
  ];

  let mut doc = empty_evidence_snapshot();
  set_edn_def(
    &mut doc,
    "calcit.assert-evidence",
    "enum-key",
    "quote $ defn enum-key (value key) (.contains? value key)",
    false,
  );
  set_edn_schema(
    &mut doc,
    "calcit.assert-evidence",
    "enum-key",
    "quote $ Fn T K (-> Bool) (:generics T K) (:where $ T Contains)",
  );
  for (name, key, _) in cases {
    let def_name = format!("enum-key-{name}");
    set_edn_def(
      &mut doc,
      "calcit.assert-evidence",
      &def_name,
      &format!("quote $ defwasm-export {def_name} () (enum-key (Option :some 1) {key})"),
      false,
    );
    set_edn_schema(&mut doc, "calcit.assert-evidence", &def_name, "quote $ Fn (-> Bool)");
  }

  for (name, _, valid) in cases {
    let target = format!("calcit.assert-evidence/enum-key-{name}");
    set_edn_default_entry_fns(&mut doc, &target, &target);
    let outcome = eval_default_edn_doc(&doc, &CheckOptions::new());
    if *valid {
      assert!(
        outcome.is_ok(),
        "{target} should succeed natively, got:\n{}",
        format_eval_diagnostics(&outcome)
      );
      assert_eq!(
        outcome.value.as_ref().expect("valid enum-key result"),
        &calcit::Calcit::Bool(true),
        "{target} should evaluate to true"
      );
    } else {
      assert!(!outcome.is_ok(), "{target} should fail natively");
      let diag = format_eval_diagnostics(&outcome);
      assert!(
        diag.contains("Enum .contains? expected a Number index"),
        "{target}: unexpected native error:\n{diag}"
      );
    }
  }
}

/// Native eval of `helper/do` callback (`p10-named-do`) and `nominal-write-proof-v1` proof audit
/// plus native eval of `WriteState` / `write-count` (`p10-nominal`).
#[test]
fn p8_named_do_and_nominal_write_proof_and_native_eval() {
  let mut named_do_doc = make_evidence_doc(vec![parse_quoted_cirru(
    "quote $ assert= 42 (let ((callback helper/do)) (callback))",
  )]);
  add_edn_ns(&mut named_do_doc, "calcit.placeholder-helper");
  set_edn_def(&mut named_do_doc, "calcit.placeholder-helper", "do", "quote $ defn do () 42", false);
  set_edn_schema(&mut named_do_doc, "calcit.placeholder-helper", "do", "quote $ Fn (-> Number)");
  add_edn_import(
    &mut named_do_doc,
    "calcit.assert-evidence",
    "quote $ calcit.placeholder-helper :as helper",
  );
  let named_do_eval = eval_default_edn_doc(&named_do_doc, &CheckOptions::new());
  assert!(
    named_do_eval.is_ok(),
    "p10-named-do native eval failed:\n{}",
    format_eval_diagnostics(&named_do_eval)
  );

  let mut nominal_doc = make_evidence_doc(vec![parse_quoted_cirru(
    "quote $ let ((original (WriteState :count 1 :label |kept)) (updated (write-count original 2))) (assert= 1 (:count original)) (assert= 2 (:count updated)) (assert= |kept (:label updated)) (assert |updated-keeps-WriteState-definition (= (Option :some WriteState) (&struct:definition updated)))",
  )]);
  set_edn_def(
    &mut nominal_doc,
    "calcit.assert-evidence",
    "WriteState",
    "quote $ defstruct WriteState (:count Number) (:label String)",
    false,
  );
  set_edn_schema(&mut nominal_doc, "calcit.assert-evidence", "WriteState", "quote StructDef");
  set_edn_def(
    &mut nominal_doc,
    "calcit.assert-evidence",
    "write-count",
    "quote $ defn write-count (state incoming) (state .assoc :count incoming)",
    false,
  );
  set_edn_schema(
    &mut nominal_doc,
    "calcit.assert-evidence",
    "write-count",
    "quote $ Fn WriteState Number (-> WriteState)",
  );

  let proof_results = check_proof_targets_edn_doc(&nominal_doc, &[], &[("calcit.assert-evidence", "write-count")]);
  assert!(
    proof_results[0].1.is_ok(),
    "nominal-write-proof-v1 failed:\n{}",
    format_diagnostics_with_stack(&proof_results[0].1)
  );
  let nominal_eval = eval_default_edn_doc(&nominal_doc, &CheckOptions::new());
  assert!(
    nominal_eval.is_ok(),
    "p10-nominal native eval failed:\n{}",
    format_eval_diagnostics(&nominal_eval)
  );
}

/// Native eval of single-evaluation condition semantics (`truthiness-effects`).
#[test]
fn p8_truthiness_effects_native_eval() {
  let mut doc = empty_evidence_snapshot();
  let ns = "calcit.core-truthiness-effects";
  add_edn_ns(&mut doc, ns);
  set_edn_def(&mut doc, ns, "truthiness-count", "quote $ defref truthiness-count 0", false);
  set_edn_schema(&mut doc, ns, "truthiness-count", "quote $ Ref Number");
  set_edn_def(
    &mut doc,
    ns,
    "truthiness-bool-once",
    "quote $ defn truthiness-bool-once (value) (if (let () (reset! truthiness-count (inc (deref truthiness-count))) value) (let () (reset! truthiness-count (inc (deref truthiness-count))) 1) (let () (reset! truthiness-count (inc (deref truthiness-count))) 2))",
    false,
  );
  set_edn_schema(
    &mut doc,
    ns,
    "truthiness-bool-once",
    "quote $ Fn Bool (-> Number) (:features :state)",
  );
  set_edn_def(
    &mut doc,
    ns,
    "run-tests",
    "quote $ defwasm-export run-tests () (do (reset! truthiness-count 0) (assert= 1 (truthiness-bool-once true)) (assert= 2 (deref truthiness-count)) (reset! truthiness-count 0) (assert= 2 (truthiness-bool-once false)) (assert= 2 (deref truthiness-count))) &unit",
    false,
  );
  set_edn_schema(&mut doc, ns, "run-tests", "quote $ Fn (-> Unit) (:features :state)");
  set_edn_default_entry_fns(&mut doc, &format!("{ns}/run-tests"), &format!("{ns}/run-tests"));

  let eval = eval_default_edn_doc(&doc, &CheckOptions::new());
  assert!(
    eval.is_ok(),
    "truthiness-effects native eval failed:\n{}",
    format_eval_diagnostics(&eval)
  );
}

/// Native eval of `reset-result` workflow (struct `reset-proof` + portable `calcit.core` `reset!`/`swap!` tests).
#[test]
fn p8_reset_result_native_eval() {
  let struct_doc = load_edn_file("calcit/test-struct.cirru");
  let core_doc = load_edn_file("crates/calcit-core/cirru/calcit-core.cirru");
  let mut doc = load_edn_file("tests/fixtures/deep-recursion.cirru");
  remove_edn_def(&mut doc, "app.main", "f");

  let reset_owners = [
    "assign-number",
    "assign-alias",
    "assign-option",
    "assign-open",
    "reset-proof-count",
    "assign-global",
  ];
  for name in reset_owners {
    let (code, schema) = get_edn_def_entry_cirru(&struct_doc, "test-struct.main", name);
    set_edn_def_cirru(&mut doc, "app.main", name, code, false);
    set_edn_schema_cirru(&mut doc, "app.main", name, schema);
  }

  let reset_tests: Vec<Cirru> = extract_matching_test_codes_edn_doc(&struct_doc, &[TestSelector::by_tag("reset-proof")])
    .into_iter()
    .map(|(_, code)| code)
    .collect();
  assert_eq!(reset_tests.len(), 4);

  let non_portable = ["function-map-keys-survive-writes", "opaque-function-storage-is-reflexive"];
  let portable_core_tests: Vec<Cirru> = ["reset!", "swap!"]
    .into_iter()
    .flat_map(|name| {
      extract_matching_test_codes_edn_doc(
        &core_doc,
        &[TestSelector::by_target("calcit.core", name).with_tags(&["reset-proof"])],
      )
    })
    .filter(|(name, _)| !non_portable.contains(&name.as_str()))
    .map(|(_, code)| code)
    .collect();
  assert_eq!(portable_core_tests.len(), 5);

  let mut main_body = Vec::with_capacity(reset_tests.len() + portable_core_tests.len() + 4);
  main_body.push(Cirru::leaf("defn"));
  main_body.push(Cirru::leaf("main!"));
  main_body.push(Cirru::List(vec![]));
  main_body.extend(reset_tests);
  main_body.extend(portable_core_tests);
  main_body.push(Cirru::leaf("&unit"));
  set_edn_def_cirru(&mut doc, "app.main", "main!", Cirru::List(main_body), true);
  set_edn_schema(
    &mut doc,
    "app.main",
    "main!",
    "quote $ Fn (-> Unit) (:features :state) (:open :reflect)",
  );
  set_edn_def(&mut doc, "app.main", "reload!", "quote $ defn reload! () &unit", true);

  let eval = eval_default_edn_doc(&doc, &CheckOptions::new());
  assert!(eval.is_ok(), "reset-result native eval failed:\n{}", format_eval_diagnostics(&eval));
}

/// Proof audit (`concrete-return-proof-v1`) for `app.main/log-unit` (`println` returning `Unit`).
#[test]
fn p8_logging_unit_concrete_return_proof() {
  let mut doc = load_edn_file("calcit/add.cirru");
  set_edn_def(
    &mut doc,
    "app.main",
    "log-unit",
    "quote $ defn log-unit (value) (println value)",
    false,
  );
  set_edn_schema(&mut doc, "app.main", "log-unit", "quote $ Fn String (-> Unit) (:features :io)");
  let results = check_proof_targets_edn_doc(&doc, &[], &[("app.main", "log-unit")]);
  assert!(
    results[0].1.is_ok(),
    "log-unit concrete-return-proof-v1 failed:\n{}",
    format_diagnostics_with_stack(&results[0].1)
  );
}
