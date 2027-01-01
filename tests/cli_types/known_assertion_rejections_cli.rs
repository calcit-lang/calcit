//! In-process regression tests migrated from `scripts/check-known-assertion.mjs`
//! (Parts 1–6 and Parts 8–13).
//!
//! These cases verify shared preprocessor type/contract/macro/nominal/proof-audit
//! rejections using the cached `calcit.core` snapshot in-process, avoiding ~2,700+
//! cold subprocess spawns while preserving 100% of diagnostic, location, and hint
//! assertions.

use calcit::test_support::{CheckOptions, CheckOutcome};
use cirru_edn::Edn;
use cirru_parser::Cirru;

use crate::in_process::{
  add_edn_import, add_edn_ns, check_all_defs_edn_doc, check_default_edn_doc, check_edn_doc_with, check_edn_doc_with_libraries,
  check_snippet, format_check_diagnostics, get_edn_def_entry_cirru, parse_quoted_cirru, set_edn_def, set_edn_def_cirru,
  set_edn_default_entry_feature_policy, set_edn_default_entry_fns, set_edn_default_entry_mode, set_edn_schema, set_edn_schema_cirru,
};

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
{} (:about "|in-process known-assertion rejection suite") (:package |assert-evidence)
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

#[test]
fn shared_preprocessor_rejects_known_assertion_return_and_call_contracts() {
  let mut doc = empty_evidence_snapshot();
  add_edn_ns(&mut doc, "calcit.call-values");
  set_edn_def(
    &mut doc,
    "calcit.call-values",
    "consume-callback",
    "quote $ defn consume-callback (callback) (callback 1)",
    false,
  );
  set_edn_schema(
    &mut doc,
    "calcit.call-values",
    "consume-callback",
    "quote $ Fn (Fn Number (-> Number)) (-> Number)",
  );
  add_edn_import(&mut doc, "calcit.assert-evidence", "quote $ calcit.call-values :as config");

  let bad_assertions: &[(&str, &[&str])] = &[
    ("let ((x |hello)) (assert-type x Number)", &[]),
    ("let ((x 3)) (assert-type x String)", &[]),
    ("let ((x ([] 1 2))) (assert-type x (List String))", &[]),
    ("let ((x (Option :some 3))) (assert-type x (Option String))", &[]),
    ("assert-type |hello Number", &[]),
    ("assert-type 3 String", &[]),
    ("assert-type (+ 1 2) String", &[]),
    ("assert-type (fn-type (Fn Number (-> Number))) AnyFn", &[]),
    ("assert-type ([] 1 2) (List String)", &[]),
    ("assert-type (Option :some 3) (Option String)", &[]),
    ("assert-type (Option :some 3) (Result Number String)", &[]),
    (
      "assert-type (to-pairs (&{} :a 1)) (Set (Option Number))",
      &["expected `set<'Option<:number>>`", "got `set<tuple<:tag, :number>>`"],
    ),
    (
      "assert-type (.map (Option :some 3) $ fn (x) ([] x)) (Option (List String))",
      &["expected `'Option<list<:string>>`", "got `'calcit.core/Option<list<:number>>`"],
    ),
    (
      "assert-type (.map (Result :ok 3) $ fn (x) ([] x)) (Result (List String) String)",
      &[
        "expected `'Result<list<:string>, :string>`",
        "got `'calcit.core/Result<list<:number>, :never>`",
      ],
    ),
    (
      "assert-type ({} (:a ([] 1))) (Map Tag (List String))",
      &["expected `map<:tag,list<:string>>`", "got `map<:tag,list<:number>>`"],
    ),
    (
      "assert-type (#{} 1) (Set String)",
      &["expected `set<:string>`", "got `set<:number>`"],
    ),
    (
      "assert-type (ref 1) (Ref String)",
      &["expected `ref<:string>`", "got `ref<:number>`"],
    ),
  ];

  let number_only = "(number-only (fn (value) (fn-type (Fn Number (-> Number))) (&+ value 1)))";
  let open_calls: Vec<(String, &str)> = vec![
    (
      format!(
        "let ({number_only} (from-open (fn (items) (fn-type (Fn (List Dynamic) (-> Number))) (number-only (&list:nth items 0))))) (from-open ([] |wrong))"
      ),
      "@3.1.1.1.3.1",
    ),
    (
      format!("let ({number_only} (from-open (fn (value) (fn-type (Fn Dynamic (-> Number))) (number-only value)))) (from-open |wrong)"),
      "@3.1.1.1.3.1",
    ),
    (
      "let ((classify (fn (items) (fn-type (Fn (List Dynamic) (-> EdnValue))) (EdnValue :number (&list:nth items 0))))) (classify ([] |wrong))"
        .to_string(),
      "@3.1.0.1.3.2",
    ),
    (
      format!(
        "let ({number_only} (from-open (fn (items) (fn-type (Fn (List Dynamic) (-> Number))) (&let (v (&list:nth items 0)) (number-only v))))) (from-open ([] |wrong))"
      ),
      "@3.1.1.1.3.2.1",
    ),
  ];

  let bad_returns: &[&str] = &[
    "let ((empty (fn () (fn-type (Fn (-> Number)))))) (empty)",
    "let ((facade (fn (callback) (fn-type (Fn AnyFn (-> Number))) callback))) facade (fn (x) x)",
    "let ((facade (fn (callback) (fn-type (Fn AnyFn (-> String))) callback))) facade (fn (x) x)",
    "let ((facade (fn (callback) (fn-type (Fn AnyFn (-> Unit))) callback))) facade (fn (x) x)",
    "let ((facade (fn (callback) (fn-type (Fn AnyFn (-> (List Number)))) callback))) facade (fn (x) x)",
    "let ((facade (fn (callback) (fn-type (Fn AnyFn (-> (Option Number)))) callback))) facade (fn (x) x)",
    "let ((facade (fn (value) (fn-type (Fn String (-> Number))) value))) facade |hello",
    "let ((facade (fn (value) (fn-type (Fn (List Number) (-> (List String)))) value))) facade ([] 1 2)",
    "let ((load (fn (x) (fn-type (Fn Number (-> Number) (:async))) x)) (forward (fn (x) (fn-type (Fn Number (-> Number))) (load x)))) (forward 1)",
    "let ((load (fn (x) (fn-type (Fn String (-> String) (:async))) x)) (forward (fn (x) (fn-type (Fn String (-> Number) (:async))) (load x)))) (forward |a)",
  ];

  let bad_calls: &[&str] = &[
    "let ((consume (fn (value) (fn-type (Fn Number (-> Unit))) &unit))) (consume |hello)",
    "let ((consume (fn (value) (fn-type (Fn String (-> Unit))) &unit))) (consume 3)",
    "let ((consume (fn (values) (fn-type (Fn (List Number) (-> Unit))) &unit))) (consume ([] |hello))",
    "let ((consume (fn (value) (fn-type (Fn (Option Number) (-> Unit))) &unit))) (consume (Option :some |hello))",
    "let ((consume (fn (callback) (fn-type (Fn (Fn Number (-> Number)) (-> Unit))) &unit)) (wrong (fn (x) (fn-type (Fn String (-> String))) x))) (consume wrong)",
    "let ((consume (fn (value) (fn-type (Fn Number (-> Unit))) &unit)) (forward (fn (callback) (fn-type (Fn AnyFn (-> Unit))) (consume callback)))) (forward (fn (x) x))",
    // Annotation expressions are Nil, including through bindings and helpers.
    "let ((consume (fn (callback) (fn-type (Fn (Fn Number (-> Number)) (-> Number))) (callback 1)))) (consume (fn-type (Fn Number (-> Number))))",
    "let ((consume (fn (callback) (fn-type (Fn AnyFn (-> Unit))) &unit)) (callback (fn-type (Fn Number (-> Number))))) (consume callback)",
    "let ((consume (fn (callback) (fn-type (Fn AnyFn (-> Unit))) &unit)) (make-metadata (fn () (fn-type (Fn (-> Unit))) &unit))) (consume (make-metadata))",
    "config/consume-callback (fn-type (Fn Number (-> Number)))",
  ];

  let run_case = |doc: &mut Edn, expression: &str, expected_code: &str, required_fragments: &[&str]| {
    set_edn_def(
      doc,
      "calcit.assert-evidence",
      "run-tests",
      &format!("quote $ defwasm-export run-tests () ({expression}) 1"),
      true,
    );
    let outcome = check_default_edn_doc(doc);
    assert!(
      !outcome.is_ok(),
      "expected rejection for `{expression}`, but preprocessing succeeded"
    );
    let diagnostics = format_diagnostics_with_stack(&outcome);
    assert!(
      diagnostics.contains(expected_code),
      "expression `{expression}` missing `{expected_code}`:\n{diagnostics}"
    );
    assert!(
      diagnostics.contains("calcit.assert-evidence/run-tests"),
      "expression `{expression}` missing owner location:\n{diagnostics}"
    );
    for fragment in required_fragments {
      assert!(
        diagnostics.contains(fragment),
        "expression `{expression}` missing fragment `{fragment}`:\n{diagnostics}"
      );
    }
  };

  for (expression, extra) in bad_assertions {
    let mut fragments = vec!["expected", "got"];
    fragments.extend_from_slice(extra);
    run_case(&mut doc, expression, "E_ASSERT_TYPE_MISMATCH", &fragments);
  }
  for (expression, location) in &open_calls {
    let loc_marker = format!("calcit.assert-evidence/run-tests {location}");
    run_case(
      &mut doc,
      expression,
      "E_CALL_ARGUMENT_UNPROVEN",
      &["has no proof for concrete parameter", &loc_marker],
    );
  }
  for expression in bad_returns {
    run_case(
      &mut doc,
      expression,
      "E_FN_RETURN_TYPE_MISMATCH",
      &["declares return type", "body returns"],
    );
  }
  for expression in bad_calls {
    run_case(&mut doc, expression, "E_FN_ARG_TYPE_MISMATCH", &["expects type", "but got"]);
  }
  run_case(
    &mut doc,
    "let ((empty (fn () (fn-type (Fn (-> Unit)))))) (empty)",
    "E_NIL_LITERAL_FORBIDDEN",
    &["declares Unit but returns nil"],
  );
}

#[test]
fn recursive_nominal_loop_macro_and_raw_shape_rejections() {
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
  for (name, expression) in [("empty-tree", "Option :none"), ("open-tree", "Option :some 1")] {
    set_edn_def(
      &mut doc,
      "calcit.constructor-wrappers",
      name,
      &format!("quote $ defn {name} () $ {expression}"),
      false,
    );
    set_edn_schema(&mut doc, "calcit.constructor-wrappers", name, "quote $ Fn (-> $ Option Dynamic)");
  }
  add_edn_import(
    &mut doc,
    "calcit.assert-evidence",
    "quote $ calcit.constructor-wrappers :as wrappers",
  );

  let fixture_defs: &[(&str, &str, &str)] = &[
    ("WriteState", "defstruct WriteState (:count Number) (:label String)", "StructDef"),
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
    (
      "make-open-signal",
      "defn make-open-signal () $ RecursiveSignal :data 1",
      "Fn (-> $ calcit.assert-evidence/RecursiveSignal Dynamic)",
    ),
    ("RecursiveCell", "defstruct RecursiveCell ([] T) (:value T)", "StructDef"),
    (
      "SpecificNodeHolder",
      "defstruct SpecificNodeHolder (:cell $ calcit.assert-evidence/RecursiveCell calcit.assert-evidence/RecursiveElement) (:tree $ Option calcit.assert-evidence/RecursiveElement)",
      "StructDef",
    ),
    (
      "make-broad-element",
      "defn make-broad-element () $ RecursiveElement :children $ []",
      "Fn (-> AnyStruct) (:open :reflect)",
    ),
    (
      "make-open-tree",
      "defn make-open-tree () $ Option :some 1",
      "Fn (-> $ Option Dynamic) (:open :reflect)",
    ),
    ("make-open-number", "defn make-open-number () 1", "Fn (-> Dynamic) (:open :reflect)"),
    (
      "CallbackHolder",
      "defstruct CallbackHolder (:handler $ Fn Number (-> Number))",
      "StructDef",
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
  ];

  for (name, code, schema) in fixture_defs {
    set_edn_def(&mut doc, "calcit.assert-evidence", name, &format!("quote $ {code}"), false);
    let schema_quote = if schema.contains(' ') {
      format!("quote $ {schema}")
    } else {
      format!("quote {schema}")
    };
    set_edn_schema(&mut doc, "calcit.assert-evidence", name, &schema_quote);
  }

  let recursive_rejections: &[(&str, &str)] = &[
    ("wrong-scalar-literal", "WriteState :count |wrong :label |kept"),
    ("wrong-scalar-head", "WriteState :count |wrong :label |kept"),
    (
      "broad-enum-payload",
      "SpecificNodeHolder :cell (RecursiveCell :value (RecursiveElement :children ([]))) :tree $ Option :some $ make-broad-element",
    ),
    (
      "broad-struct-payload",
      "SpecificNodeHolder :cell (RecursiveCell :value (make-broad-element)) :tree $ Option :none",
    ),
    ("open-enum-payload", "RecursiveComponent :tree $ make-open-tree"),
    (
      "open-local-payload",
      "let ((open-tree (make-open-tree))) (RecursiveComponent :tree open-tree)",
    ),
    (
      "wrong-fold-payload",
      "RecursiveComponent :tree $ option:fold (Option :some true) (fn () $ Option :none) (fn (present?) $ Option :some 1)",
    ),
    (
      "open-fold-output",
      "(fn (flag) (RecursiveComponent :tree (option:fold (Option :some flag) (fn () (Option :none)) (fn (present?) (make-open-number))))) true",
    ),
    (
      "wrong-loop-payload-use",
      "loop ((n 0) (tree (Option :none))) (if (&< n 1) (recur 1 (Option :some |wrong)) (RecursiveComponent :tree tree))",
    ),
    (
      "open-pre-dispatch-payload",
      "loop ((n 0) (value (Option :none))) (if (&< n 1) (recur 1 (Option :some (make-open-number))) ((value .unwrap) .to-string))",
    ),
    (
      "open-pre-dispatch-alias",
      "loop ((n 0) (value (Option :none))) (let ((alias value)) (if (&< n 1) (recur 1 (Option :some (make-open-number))) ((alias .unwrap) .to-string)))",
    ),
    (
      "open-pre-dispatch-capture",
      "loop ((n 0) (value (Option :none))) (let ((render (fn () ((value .unwrap) .to-string)))) (if (&< n 1) (recur 1 (Option :some (make-open-number))) (render)))",
    ),
    (
      "wrong-pre-dispatch-method",
      "loop ((n 0) (value (Option :none))) (if (&< n 1) (recur 1 (Option :some 7)) ((value .unwrap) .unknown-method))",
    ),
    ("wrong-static-literal-method", "7 .unknown-method"),
    ("wrong-static-expression-method", "(+ 3 4) .unknown-method"),
    (
      "recursive-pre-dispatch-slot",
      "loop ((value (Option :none))) (recur (Option :some value))",
    ),
    (
      "indirect-recursive-pre-dispatch-slots",
      "loop ((left (Option :none)) (right (Option :none))) (recur (Option :some right) left)",
    ),
    (
      "nonexhaustive-pre-dispatch-match",
      "loop ((n 0) (value (Option :none))) (match value ((:none) (if (&< n 1) (recur 1 (Option :some 7)) 42)))",
    ),
    (
      "duplicate-pre-dispatch-constructor-field",
      "loop ((n 0) (value (Option :none))) (WriteState :count 1 :label |kept :count 2) (if (&< n 1) (recur 1 (Option :some 7)) 42)",
    ),
    (
      "unknown-pre-dispatch-constructor-variant",
      "loop ((n 0) (value (Option :none))) (Option :unknown) (if (&< n 1) (recur 1 (Option :some 7)) 42)",
    ),
    ("wrong-macro-literal", "require-string-expression 7"),
    ("wrong-macro-local", "let ((value 7)) (require-string-expression value)"),
    (
      "wrong-macro-alias",
      "let ((value 7) (alias value)) (require-string-expression alias)",
    ),
    (
      "wrong-macro-capture",
      "let ((value 7) (render (fn () (require-string-expression value)))) (render)",
    ),
    (
      "wrong-macro-loop",
      "loop ((n 0) (value (Option :none))) (require-string-option value) (if (&< n 1) (recur 1 (Option :some 7)) 42)",
    ),
    (
      "wrong-macro-internal-recur",
      "loop ((n 0) (value (Option :none))) (string-option-recur (Option :none) value true) (if (&< n 1) (recur 1 (Option :some 7)) 42)",
    ),
    (
      "wrong-macro-loop-alias",
      "loop ((n 0) (value (Option :none))) (let ((alias value)) (require-string-option alias)) (if (&< n 1) (recur 1 (Option :some 7)) 42)",
    ),
    (
      "wrong-macro-loop-capture",
      "loop ((n 0) (value (Option :none))) (let ((check (fn () (require-string-option value)))) (check)) (if (&< n 1) (recur 1 (Option :some 7)) 42)",
    ),
    (
      "wrong-macro-loop-head",
      "loop ((n 0) (value (Option :none))) ((string-option-head value)) (if (&< n 1) (recur 1 (Option :some 7)) 42)",
    ),
    (
      "wrong-macro-loop-constructor-head",
      "loop ((n 0) (value (Option :none))) ((string-option-type value) :some 7) (if (&< n 1) (recur 1 (Option :some 7)) 42)",
    ),
    (
      "wrong-macro-result-loop",
      "loop ((n 0) (value (Option :none))) (string-option-result value) (if (&< n 1) (recur 1 (Option :some 7)) 42)",
    ),
    (
      "wrong-macro-result-alias",
      "loop ((n 0) (value (Option :none))) (let ((alias value)) (string-option-result alias)) (if (&< n 1) (recur 1 (Option :some 7)) 42)",
    ),
    (
      "wrong-macro-result-capture",
      "loop ((n 0) (value (Option :none))) (let ((check (fn () (string-option-result value) 42))) (check)) (if (&< n 1) (recur 1 (Option :some 7)) 42)",
    ),
    (
      "wrong-matched-loop-payload",
      "loop ((tree (Option :none))) (match tree ((:none) (recur (Option :some |wrong))) ((:some payload) (RecursiveComponent :tree (Option :some payload))))",
    ),
    (
      "contradictory-loop-assertion",
      "loop ((n 0) (value (Option :none))) (assert-type value (Option String)) (if (&< n 1) (recur 1 (Option :some 7)) 42)",
    ),
    (
      "contradictory-captured-loop-assertion",
      "loop ((n 0) (value (Option :none))) (let ((check (fn () (assert-type value (Option String)) 42))) (if (&< n 1) (recur 1 (Option :some 7)) (check)))",
    ),
    (
      "unproven-loop-assertion",
      "loop ((n 0) (value (Option :none))) (assert-type value (Option String)) (if (&< n 1) (recur 1 (Option :some (make-open-number))) 42)",
    ),
    (
      "unproven-captured-loop-assertion",
      "loop ((n 0) (value (Option :none))) (let ((check (fn () (assert-type value (Option String)) 42))) (if (&< n 1) (recur 1 (Option :some (make-open-number))) (check)))",
    ),
    (
      "unproven-loop-expression-assertion",
      "loop ((n 0) (value (Option :none))) (assert-type (if (&< n 1) value value) (Option String)) (if (&< n 1) (recur 1 (Option :some (make-open-number))) 42)",
    ),
    (
      "unproven-captured-loop-expression-assertion",
      "loop ((n 0) (value (Option :none))) (let ((check (fn () (assert-type (if (&< n 1) value value) (Option String)) 42))) (if (&< n 1) (recur 1 (Option :some (make-open-number))) (check)))",
    ),
    (
      "open-loop-payload-use",
      "loop ((n 0) (tree (Option :none))) (if (&< n 1) (recur 1 (Option :some (make-open-number))) (RecursiveComponent :tree tree))",
    ),
    (
      "mixed-loop-payloads",
      "(fn (flag) (loop ((n 0) (tree (Option :none))) (if (&< n 1) (recur 1 (if flag (Option :some 1) (Option :some |wrong))) (RecursiveComponent :tree tree)))) true",
    ),
    (
      "wrong-loop-family",
      "loop ((n 0) (signal (RecursiveSignal :idle))) (if (&< n 1) (recur 1 (Option :some 1)) (RecursiveSignalHolder :signal signal))",
    ),
    (
      "empty-ref-wrong-write",
      "let ((cell (ref (assert-type (Option :none) (Option Number))))) (reset! cell (Option :some |wrong))",
    ),
    (
      "empty-ref-alias-write",
      "let ((cell (ref (assert-type (Option :none) (Option Number)))) (alias cell)) (reset! alias (Option :some |wrong))",
    ),
    (
      "empty-ref-unannotated-write",
      "let ((cell (ref (Option :none)))) (reset! cell (Option :some 7))",
    ),
    (
      "invariant-loop-ref",
      "let ((fixed (assert-type (ref (Option :some 7)) (Ref (Option Number))))) (loop ((n 0) (cell (ref (assert-type (Option :none) (Option Dynamic))))) (fn-type (Fn Number (Ref (Option Dynamic)) (-> Number))) (if (&< n 1) (recur 1 fixed) 42))",
    ),
    (
      "explicit-loop-contract",
      "loop ((n 0) (value (Option :none))) (fn-type (Fn Number (Option Number) (-> Number))) (if (&< n 1) (recur 1 (Option :some |wrong)) (option:unwrap-or value 0))",
    ),
    (
      "explicit-loop-unknown-update",
      "(fn (flag) (loop ((n 0) (value (Option :none))) (fn-type (Fn Number (Option Number) (-> Number))) (if (&< n 1) (recur 1 (Option :some (if flag 7 |wrong))) (option:unwrap-or value 0)))) true",
    ),
    (
      "wrong-empty-family",
      "let ((absent-tree (Option :none))) (RecursiveSignalHolder :signal absent-tree)",
    ),
    (
      "open-signal-local",
      "let ((open-signal (make-open-signal))) (RecursiveSignalHolder :signal open-signal)",
    ),
    ("wrong-callback-return", "CallbackHolder :handler $ fn (value) |wrong"),
    (
      "open-imported-branch",
      "(fn (flag) (RecursiveComponent :tree (if flag (wrappers/open-tree) (Option :some (RecursiveNode :element (RecursiveElement :children ([]))))))) false",
    ),
    (
      "wrong-variant-payload",
      "RecursiveNode :element $ RecursiveComponent :tree $ Option :none",
    ),
    (
      "unwrapped-node-literal",
      "RecursivePair :key :a :node $ RecursiveElement :children $ []",
    ),
    (
      "unwrapped-node-head",
      "RecursivePair :key :a :node $ RecursiveElement :children $ []",
    ),
    (
      "raw-pair-list-literal",
      "RecursiveElement :children $ [] $ [] :a $ RecursiveNode :element $ RecursiveElement :children $ []",
    ),
    (
      "raw-pair-list-head",
      "RecursiveElement :children $ [] $ [] :a $ RecursiveNode :element $ RecursiveElement :children $ []",
    ),
    (
      "wrong-matched-field",
      "let ((node (RecursiveNode :component (RecursiveComponent :tree (Option :none))))) (match node ((:element element) (:children element)) ((:component component) (:children component)))",
    ),
    ("raw-shape-missing", "let ((Shape WriteState)) (%{} Shape (:count 1))"),
    ("raw-shape-duplicate", "let ((Shape WriteState)) (%{} Shape (:count 1) (:count 2))"),
    (
      "raw-shape-unknown",
      "let ((Shape WriteState)) (%{} Shape (:count 1) (:other |wrong))",
    ),
    (
      "raw-shape-string-unknown",
      "let ((Shape WriteState)) (%{} Shape (:count 1) (|other |wrong))",
    ),
    (
      "raw-shape-string-duplicate",
      "let ((Shape WriteState)) (%{} Shape (|count 1) (|count 2))",
    ),
    (
      "raw-shape-symbol-unknown",
      "let ((Shape WriteState)) (%{} Shape (:count 1) ('other |wrong))",
    ),
    (
      "raw-shape-invalid-key",
      "let ((Shape WriteState)) (%{} Shape (:count 1) (42 |wrong))",
    ),
    (
      "raw-shape-invalid-quoted-key",
      "let ((Shape WriteState)) (%{} Shape (:count 1) ((quote true) |wrong))",
    ),
    (
      "raw-shape-string-payload",
      "let ((Shape WriteState)) (%{} Shape (|count |wrong) (|label |kept))",
    ),
    (
      "raw-shape-symbol-payload",
      "let ((Shape WriteState)) (%{} Shape ('count |wrong) ('label |kept))",
    ),
    ("raw-shape-local-alias", "let ((Shape WriteState)) (%{} Shape (:count 1))"),
    ("raw-shape-imported", "let ((Shape wrappers/ImportedShape)) (%{} Shape (:left 1))"),
    (
      "raw-shape-imported-alias",
      "let ((Shape wrappers/ImportedShape)) (%{} Shape (:left 1))",
    ),
    (
      "raw-shape-payload",
      "let ((Shape WriteState)) (%{} Shape (:count |wrong) (:label |kept))",
    ),
  ];

  let has_source_coord = |diagnostics: &str| {
    diagnostics.match_indices("@calcit.assert-evidence/run-tests @").any(|(idx, _)| {
      diagnostics[idx + "@calcit.assert-evidence/run-tests @".len()..]
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_digit())
    })
  };

  for (name, expression) in recursive_rejections {
    set_edn_def(
      &mut doc,
      "calcit.assert-evidence",
      "run-tests",
      &format!("quote $ defwasm-export run-tests () ({expression}) 1"),
      true,
    );
    let outcome = check_default_edn_doc(&doc);
    assert!(!outcome.is_ok(), "{name}: expected rejection, got ok");
    let diagnostics = format_diagnostics_with_stack(&outcome);

    if *name == "nonexhaustive-pre-dispatch-match" {
      assert_eq!(
        diagnostics.matches("match on `Option` is not exhaustive").count(),
        1,
        "{name}: preparation must defer ordinary match warnings to the actual checking stage:\n{diagnostics}"
      );
    }
    if *name == "duplicate-pre-dispatch-constructor-field" {
      assert_eq!(
        diagnostics.matches("duplicate field `:count`").count(),
        1,
        "{name}: preparation must defer skipped constructor warnings to ordinary source checking:\n{diagnostics}"
      );
    }
    if *name == "unknown-pre-dispatch-constructor-variant" {
      assert_eq!(
        diagnostics.matches("enum `Option` does not have variant `:unknown`").count(),
        1,
        "{name}: preparation must defer skipped constructor warnings to ordinary source checking:\n{diagnostics}"
      );
    }

    let matched = if name.starts_with("raw-shape-") {
      diagnostics.contains("E_LEGACY_SYNTAX")
    } else if name.starts_with("empty-ref-") || *name == "invariant-loop-ref" {
      diagnostics.contains("expects type") || diagnostics.contains("E_SCHEMA_DEF_MISMATCH")
    } else if name.starts_with("open-pre-dispatch-") {
      diagnostics.contains("E_DYNAMIC_METHOD_DISPATCH")
    } else if *name == "nonexhaustive-pre-dispatch-match" {
      diagnostics.contains("match on `Option` is not exhaustive")
    } else if *name == "duplicate-pre-dispatch-constructor-field" {
      diagnostics.contains("duplicate field `:count`")
    } else if *name == "unknown-pre-dispatch-constructor-variant" {
      diagnostics.contains("enum `Option` does not have variant `:unknown`")
    } else if matches!(*name, "recursive-pre-dispatch-slot" | "indirect-recursive-pre-dispatch-slots") {
      diagnostics.contains("E_FN_ARG_TYPE_MISMATCH")
    } else if matches!(
      *name,
      "wrong-pre-dispatch-method" | "wrong-static-literal-method" | "wrong-static-expression-method"
    ) {
      diagnostics.contains("unknown method `.unknown-method`")
    } else if name.starts_with("wrong-macro-") {
      diagnostics.contains("E_MACRO_CONTRACT")
    } else if name.starts_with("contradictory-") {
      diagnostics.contains("E_ASSERT_TYPE_MISMATCH")
    } else if name.starts_with("unproven-") {
      diagnostics.contains("E_ASSERT_TYPE_UNPROVEN")
    } else if *name == "wrong-variant-payload" {
      diagnostics.contains("Enum `RecursiveNode::element` payload 1 expects type")
    } else if *name == "wrong-matched-field" {
      diagnostics.contains("Field `:children` does not exist in struct `RecursiveComponent`")
    } else {
      diagnostics.contains("expects type")
    };
    assert!(matched, "{name}: missing expected diagnostic:\n{diagnostics}");
    assert!(
      diagnostics.contains("calcit.assert-evidence"),
      "{name}: missing namespace:\n{diagnostics}"
    );

    if name.starts_with("raw-shape-") {
      assert!(
        has_source_coord(&diagnostics),
        "{name}: rejected dynamic %{{}} constructors must locate the source call:\n{diagnostics}"
      );
    }
    if name.starts_with("empty-ref-") {
      assert!(diagnostics.contains("E_FN_ARG_TYPE_MISMATCH"), "{name}:\n{diagnostics}");
      let fix_hint = "give the initializer explicit type context, e.g. `ref $ assert-type (Option :none) $ :: 'Option 'Number`";
      if *name == "empty-ref-unannotated-write" {
        assert!(diagnostics.contains(fix_hint), "{name}: missing fix hint:\n{diagnostics}");
      } else {
        assert!(!diagnostics.contains(fix_hint), "{name}: unexpected fix hint:\n{diagnostics}");
      }
    }
    if matches!(*name, "contradictory-loop-assertion" | "contradictory-captured-loop-assertion") {
      assert!(diagnostics.contains("E_ASSERT_TYPE_MISMATCH"), "{name}:\n{diagnostics}");
      assert!(
        diagnostics.contains("assert-type cannot prove local `value`"),
        "{name}:\n{diagnostics}"
      );
    }
    if name.starts_with("unproven-") && name.ends_with("-assertion") {
      assert!(diagnostics.contains("E_ASSERT_TYPE_UNPROVEN"), "{name}:\n{diagnostics}");
      assert!(
        diagnostics.contains("assert-type lacks independent input proof"),
        "{name}:\n{diagnostics}"
      );
    }

    let field = if name.starts_with("wrong-scalar") {
      Some("count")
    } else if matches!(
      *name,
      "broad-enum-payload"
        | "open-enum-payload"
        | "open-local-payload"
        | "open-imported-branch"
        | "wrong-fold-payload"
        | "open-fold-output"
        | "wrong-loop-payload-use"
        | "wrong-matched-loop-payload"
        | "open-loop-payload-use"
    ) {
      Some("tree")
    } else if *name == "broad-struct-payload" {
      Some("cell")
    } else if matches!(*name, "wrong-empty-family" | "open-signal-local") {
      Some("signal")
    } else if *name == "wrong-callback-return" {
      Some("handler")
    } else if name.starts_with("unwrapped-node") {
      Some("node")
    } else if name.starts_with("raw-pair-list") {
      Some("children")
    } else {
      None
    };

    if let Some(field_name) = field {
      assert!(diagnostics.contains("E_FN_ARG_TYPE_MISMATCH"), "{name}:\n{diagnostics}");
      assert!(
        diagnostics.contains(&format!("field `:{field_name}` expects type")),
        "{name}: missing field `:{field_name}` message:\n{diagnostics}"
      );
      assert!(
        has_source_coord(&diagnostics),
        "{name}: constructor diagnostics must locate the source call:\n{diagnostics}"
      );
    }
  }
}

#[test]
fn def_value_schema_field_empty_and_binding_rejections() {
  let base_src = include_str!("../fixtures/def-value-schema.cirru");
  let base_doc = cirru_edn::parse(base_src).expect("def-value-schema.cirru should parse");

  // 1. Declaration-owned struct field origin rejections (5 cases).
  {
    let mut doc = base_doc.clone();
    set_edn_default_entry_fns(&mut doc, "app.field-consumer/replay!", "app.field-consumer/replay!");
    set_edn_def(&mut doc, "app.field-consumer", "replay!", "quote $ defn replay! () &unit", true);
    set_edn_schema(&mut doc, "app.field-consumer", "replay!", "quote $ Fn (-> Unit)");

    for (name, expression) in [
      (
        "foreign-map-value",
        "owner/Database :users ({} (|one (User :name |wrong-origin))) :maybe (Option :none)",
      ),
      ("wrong-map-value", "owner/Database :users ({} (|one 42)) :maybe (Option :none)"),
      (
        "foreign-option-value",
        "owner/Database :users ({}) :maybe (Option :some (User :name |wrong-origin))",
      ),
      ("foreign-generic-field", "owner/Envelope :user (User :name |wrong-origin) :value 42"),
      (
        "foreign-update",
        "let ((db (owner/Database :users ({}) :maybe (Option :none)))) (db .assoc :maybe (Option :some (User :name |wrong-origin)))",
      ),
    ] {
      set_edn_def(
        &mut doc,
        "app.field-consumer",
        "replay!",
        &format!("quote $ defn replay! () ({expression}) &unit"),
        true,
      );
      let outcome = check_default_edn_doc(&doc);
      assert!(!outcome.is_ok(), "{name}: expected rejection, got ok");
      let diagnostics = format_diagnostics_with_stack(&outcome);
      assert!(
        diagnostics.contains("expects type") || diagnostics.contains("E_FN_ARG_TYPE_MISMATCH"),
        "{name}: missing field-origin diagnostic:\n{diagnostics}"
      );
    }
  }

  // 2. Option payload empty-literal rejections (9 cases).
  {
    let mut doc = base_doc.clone();
    set_edn_default_entry_fns(&mut doc, "app.empty-fields/replay!", "app.empty-fields/replay!");
    set_edn_def(&mut doc, "app.empty-fields", "replay!", "quote $ defn replay! () &unit", true);
    set_edn_schema(&mut doc, "app.empty-fields", "replay!", "quote $ Fn (-> Unit)");

    for (name, field, value) in [
      ("list-is-not-map", ":mapping", "[]"),
      ("set-is-not-map", ":mapping", "#{}"),
      ("map-is-not-list", ":items", "{}"),
      ("list-is-not-set", ":members", "[]"),
      ("wrong-map-key", ":mapping", "{} (|key |value)"),
      ("wrong-map-value", ":mapping", "{} (:key 42)"),
      ("wrong-list-value", ":items", "[] |wrong"),
      ("wrong-set-value", ":members", "#{} 42"),
      ("open-map-is-not-literal", ":mapping", "open-map"),
    ] {
      let fields = [":mapping", ":items", ":members"]
        .into_iter()
        .map(|key| {
          if key == field {
            format!("{key} (Option :some ({value}))")
          } else {
            format!("{key} (Option :none)")
          }
        })
        .collect::<Vec<_>>()
        .join(" ");
      set_edn_def(
        &mut doc,
        "app.empty-fields",
        "replay!",
        &format!("quote $ defn replay! () (Fields {fields}) &unit"),
        true,
      );
      let outcome = check_default_edn_doc(&doc);
      assert!(!outcome.is_ok(), "{name}: expected rejection, got ok");
      let diagnostics = format_diagnostics_with_stack(&outcome);
      assert!(
        diagnostics.contains("E_FN_ARG_TYPE_MISMATCH"),
        "{name}: missing E_FN_ARG_TYPE_MISMATCH:\n{diagnostics}"
      );
    }
  }

  // 3. Nullable branch binding and open match payload rejections (14 cases).
  {
    let mut doc = base_doc;
    set_edn_def(
      &mut doc,
      "app.binding-proof",
      "RequiredValue",
      "quote $ defstruct RequiredValue (:value app.binding-proof/Value)",
      false,
    );
    set_edn_schema(&mut doc, "app.binding-proof", "RequiredValue", "quote StructDef");
    set_edn_def(
      &mut doc,
      "app.binding-proof",
      "RequiredOption",
      "quote $ defstruct RequiredOption (:value $ Option String)",
      false,
    );
    set_edn_schema(&mut doc, "app.binding-proof", "RequiredOption", "quote StructDef");
    set_edn_default_entry_fns(&mut doc, "app.binding-proof/rejected", "app.binding-proof/rejected");

    for (name, ty, expression, consumer) in [
      (
        "nullable-is-not-value",
        "app.binding-proof/Value",
        "if present value nil",
        "RequiredValue :value selected",
      ),
      (
        "reversed-nullable-is-not-value",
        "app.binding-proof/Value",
        "if present nil value",
        "RequiredValue :value selected",
      ),
      ("open-is-not-value", "Dynamic", "if present value nil", "Box :value selected"),
      (
        "reversed-open-is-not-value",
        "Dynamic",
        "if present nil value",
        "Box :value selected",
      ),
      (
        "foreign-is-not-value",
        "app.field-consumer/User",
        "if present value nil",
        "Box :value selected",
      ),
      ("string-is-not-value", "String", "if present value nil", "Box :value selected"),
      (
        "nil-is-not-option",
        "(Option String)",
        "if present value nil",
        "RequiredOption :value selected",
      ),
      (
        "wrong-match-payload",
        "(Map String String)",
        "match (value .get |key) ((:some item) item) ((:none) nil)",
        "Box :value selected",
      ),
      (
        "open-map-match",
        "(Map String Dynamic)",
        "match (value .get |key) ((:some item) item) ((:none) nil)",
        "Box :value selected",
      ),
      (
        "reversed-open-map-match",
        "(Map String Dynamic)",
        "match (value .get |key) ((:none) nil) ((:some item) item)",
        "Box :value selected",
      ),
      (
        "open-option-match",
        "(Option Dynamic)",
        "match value ((:some item) item) ((:none) nil)",
        "Box :value selected",
      ),
      (
        "open-result-ok-match",
        "(Result Dynamic String)",
        "match value ((:ok item) item) ((:err reason) nil)",
        "Box :value selected",
      ),
      (
        "open-result-err-match",
        "(Result String Dynamic)",
        "match value ((:ok item) nil) ((:err reason) reason)",
        "Box :value selected",
      ),
      (
        "open-payload-alias",
        "(Option Dynamic)",
        "match value ((:some item) item) ((:none) nil)",
        "let ((alias selected)) (Box :value alias)",
      ),
    ] {
      set_edn_def(
        &mut doc,
        "app.binding-proof",
        "rejected",
        &format!("quote $ defn rejected (present value) (let ((selected ({expression}))) ({consumer}) &unit)"),
        true,
      );
      set_edn_schema(
        &mut doc,
        "app.binding-proof",
        "rejected",
        &format!("quote $ Fn Bool {ty} (-> Unit) (:open :host)"),
      );
      let outcome = check_default_edn_doc(&doc);
      assert!(!outcome.is_ok(), "{name}: expected rejection, got ok");
      let diagnostics = format_diagnostics_with_stack(&outcome);
      let erases = expression.contains("nil)") && expression.starts_with("match ");
      let ok = if expression.starts_with("if ") || erases {
        diagnostics.contains("E_FN_ARG_TYPE_MISMATCH") || diagnostics.contains("E_NIL_LITERAL_FORBIDDEN")
      } else {
        diagnostics.contains("E_FN_ARG_TYPE_MISMATCH")
      };
      assert!(ok, "{name}: missing expected diagnostic:\n{diagnostics}");
    }
  }
}

fn load_edn_file(path: &str) -> Edn {
  let content = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("read {path}: {e}"));
  cirru_edn::parse(&content).unwrap_or_else(|e| panic!("parse {path}: {e}"))
}

fn proof_audit_opts() -> CheckOptions {
  CheckOptions::new().with_proof_audit(true).with_assertion_proof(true)
}

fn proof_audit_all_defs_opts() -> CheckOptions {
  CheckOptions::new()
    .with_proof_audit(true)
    .with_assertion_proof(true)
    .with_all_defs(true)
}

fn check_proof_doc(doc: &Edn, opts: &CheckOptions) -> CheckOutcome {
  check_edn_doc_with(doc, opts)
}

fn check_proof_doc_with_libs(doc: &Edn, libs: &[&Edn], opts: &CheckOptions) -> CheckOutcome {
  check_edn_doc_with_libraries(doc, libs, opts)
}

#[test]
fn part9_proof_audit_and_shortcut_fold_rejections() {
  let base = empty_evidence_snapshot();

  // 1. Mixed/open callable outputs in `.apply` (2 cases)
  for (name, callbacks) in [
    ("mixed-callable-outputs", "[] (fn (x) (str x)) (fn (x) (+ x 1))"),
    (
      "open-callable-output",
      "[] (fn (x) (&list:nth (assert-type ([] 1) (List Dynamic)) 0))",
    ),
  ] {
    let mut doc = base.clone();
    set_edn_def(
      &mut doc,
      "calcit.assert-evidence",
      "run-tests",
      &format!("quote $ defwasm-export run-tests () (assert-type (.apply ([] 1 2) ({callbacks})) (List String)) 1"),
      true,
    );
    let outcome = check_proof_doc(&doc, &proof_audit_opts());
    assert!(!outcome.is_ok(), "{name}: expected rejection, got ok");
    let diagnostics = format_diagnostics_with_stack(&outcome);
    assert!(
      diagnostics.contains("E_ASSERT_TYPE_UNPROVEN")
        || diagnostics.contains("E_ASSERT_TYPE_MISMATCH")
        || diagnostics.contains("E_ERASED_GENERIC_RELATION")
        || diagnostics.contains("E_CALL_ARGUMENT_UNPROVEN")
        || diagnostics.contains("E_FN_RETURN_UNPROVEN"),
      "{name}: missing expected diagnostic:\n{diagnostics}"
    );
  }

  // 2. `&list:foldl-shortcut` rejections (6 cases)
  for (name, items, default_val, callback) in [
    ("wrong-payload", "[] 1 2", "0", "fn (acc item) (:: true |bad)"),
    ("wrong-control", "[] 1 2", "0", "fn (acc item) (:: 1 acc)"),
    ("missing-payload", "[] 1 2", "0", "fn (acc item) (:: true)"),
    ("wrong-default", "[] 1 2", "|bad", "fn (acc item) (:: true acc)"),
    (
      "open-payload",
      "[] 1 2",
      "0",
      "fn (acc item) (:: true (&list:nth (assert-type ([] 1) (List Dynamic)) 0))",
    ),
    (
      "mixed-branches",
      "[] true false",
      "0",
      "fn (acc item) (if item (:: true acc) (:: false |bad))",
    ),
  ] {
    let mut doc = base.clone();
    set_edn_def(
      &mut doc,
      "calcit.assert-evidence",
      "run-tests",
      &format!(
        "quote $ defwasm-export run-tests () (assert-type (&list:foldl-shortcut ({items}) 0 {default_val} ({callback})) Number) 1"
      ),
      true,
    );
    let outcome = check_proof_doc(&doc, &proof_audit_opts());
    assert!(!outcome.is_ok(), "{name}: expected rejection, got ok");
    let diagnostics = format_diagnostics_with_stack(&outcome);
    assert!(
      diagnostics.contains("E_ASSERT_TYPE_UNPROVEN")
        || diagnostics.contains("E_FN_ARG_TYPE_MISMATCH")
        || diagnostics.contains("E_LEGACY_SYNTAX")
        || diagnostics.contains("contradictory producer contract"),
      "{name}: missing expected diagnostic:\n{diagnostics}"
    );
  }

  // 2b. Distinct A (`Number`) vs R (`String`) negative tests (3 cases)
  for (name, items, callback, expected_code) in [
    (
      "fold-step-wrong-continue",
      "[] 1 2",
      "fn (acc item) (fn-type (Fn Number Number (-> (calcit.core/&fold-step Number String)))) (&fold-step :continue |bad)",
      "E_FN_RETURN_TYPE_MISMATCH",
    ),
    (
      "fold-step-wrong-stop",
      "[] 1 2",
      "fn (acc item) (fn-type (Fn Number Number (-> (calcit.core/&fold-step Number String)))) (&fold-step :stop 42)",
      "E_FN_RETURN_TYPE_MISMATCH",
    ),
    (
      "legacy-dynamic-bool-distinct-types",
      "[] true false",
      "fn (acc item) (:: item acc)",
      "E_ASSERT_TYPE_UNPROVEN",
    ),
  ] {
    let mut doc = base.clone();
    set_edn_def(
      &mut doc,
      "calcit.assert-evidence",
      "run-tests",
      &format!("quote $ defwasm-export run-tests () (assert-type (&list:foldl-shortcut ({items}) 0 |fallback ({callback})) String) 1"),
      true,
    );
    let outcome = check_proof_doc(&doc, &proof_audit_opts());
    assert!(!outcome.is_ok(), "{name}: expected rejection, got ok");
    let diagnostics = format_diagnostics_with_stack(&outcome);
    assert!(
      diagnostics.contains(expected_code) || diagnostics.contains("E_FN_ARG_TYPE_MISMATCH") || diagnostics.contains("E_LEGACY_SYNTAX"),
      "{name}: missing expected diagnostic {expected_code}:\n{diagnostics}"
    );
  }

  // 3. Shadowed Dynamic local in `&list:foldl-shortcut` (2 cases)
  for (name, shadow_body) in [
    (
      "shadow-let",
      "let ((payload (&list:nth (assert-type ([] |bad) (List Dynamic)) 0))) (:: true payload)",
    ),
    (
      "shadow-match",
      "match (Option :some (&list:nth (assert-type ([] |bad) (List Dynamic)) 0)) ((:some payload) (:: true payload)) ((:none) (:: true acc))",
    ),
  ] {
    let mut doc = base.clone();
    set_edn_def(
      &mut doc,
      "calcit.assert-evidence",
      "shadow-proof",
      &format!("quote $ defn shadow-proof (payload) (&list:foldl-shortcut ([] 1) 0 0 (fn (acc item) ({shadow_body})))"),
      true,
    );
    set_edn_schema(&mut doc, "calcit.assert-evidence", "shadow-proof", "quote $ Fn Number (-> Number)");
    set_edn_default_entry_fns(
      &mut doc,
      "calcit.assert-evidence/shadow-proof",
      "calcit.assert-evidence/shadow-proof",
    );
    let outcome = check_proof_doc(&doc, &proof_audit_opts());
    assert!(!outcome.is_ok(), "{name}: expected rejection, got ok");
    let diagnostics = format_diagnostics_with_stack(&outcome);
    assert!(
      diagnostics.contains("E_FN_RETURN_UNPROVEN") || diagnostics.contains("E_LEGACY_SYNTAX"),
      "{name}: missing expected diagnostic:\n{diagnostics}"
    );
  }

  // 4. Exit proof rejections (2 cases: recursive-cycle, reserved-raise-binding)
  for (name, params, body, schema, expected) in [
    (
      "recursive-cycle",
      "value",
      "recur value",
      "quote $ Fn Number (-> Number)",
      "E_FN_RETURN_UNPROVEN",
    ),
    (
      "reserved-raise-binding",
      "raise",
      "raise |returns",
      "quote $ Fn (Fn String (-> String)) (-> Number)",
      "expected defn args to be symbols, got: (&proc raise)",
    ),
  ] {
    let mut doc = base.clone();
    set_edn_def(
      &mut doc,
      "calcit.assert-evidence",
      "exit-proof",
      &format!("quote $ defn exit-proof ({params}) ({body})"),
      true,
    );
    set_edn_schema(&mut doc, "calcit.assert-evidence", "exit-proof", schema);
    set_edn_default_entry_fns(&mut doc, "calcit.assert-evidence/exit-proof", "calcit.assert-evidence/exit-proof");
    let outcome = check_proof_doc(&doc, &proof_audit_opts());
    assert!(!outcome.is_ok(), "{name}: expected rejection, got ok");
    let diagnostics = format_diagnostics_with_stack(&outcome);
    assert!(diagnostics.contains(expected), "{name}: expected `{expected}`, got:\n{diagnostics}");
  }

  // 5. Open Result constructor payload rejections (3 cases)
  for (name, input_type, left, right) in [
    ("used-open-payload", "Dynamic", "(Result :ok raw)", "(Result :err |failed)"),
    ("open-result-instance", "(Result Dynamic String)", "raw", "(Result :err |failed)"),
    ("same-variant-open-payload", "Dynamic", "(Result :ok 1)", "(Result :ok raw)"),
  ] {
    let mut doc = base.clone();
    set_edn_def(
      &mut doc,
      "calcit.assert-evidence",
      "open-result",
      &format!("quote $ defn open-result (raw flag) (if flag {left} {right})"),
      true,
    );
    set_edn_schema(
      &mut doc,
      "calcit.assert-evidence",
      "open-result",
      &format!("quote $ Fn {input_type} Bool (-> (Result Number String))"),
    );
    set_edn_default_entry_fns(&mut doc, "calcit.assert-evidence/open-result", "calcit.assert-evidence/open-result");
    let outcome = check_proof_doc(&doc, &proof_audit_opts());
    assert!(!outcome.is_ok(), "{name}: expected rejection, got ok");
    let diagnostics = format_diagnostics_with_stack(&outcome);
    assert!(
      diagnostics.contains("E_FN_RETURN_UNPROVEN"),
      "{name}: missing E_FN_RETURN_UNPROVEN:\n{diagnostics}"
    );
  }

  // 6. Kind predicate generic return proofs (6 cases: 5 rejected, 1 accepted)
  for (name, code, accepted, js_ffi) in [
    (
      "kind-refined",
      "defn kind-refined (x flag) (if (list? x) (&list:rest x) (if (string? x) (&str:rest x) (raise |neither)))",
      false,
      false,
    ),
    (
      "kind-refined-binding",
      "defn kind-refined-binding (x flag) (&let (open-x x) (if (list? x) (&list:rest x) (raise |not-list)))",
      false,
      false,
    ),
    (
      "kind-guarded-input",
      "defn kind-guarded-input (x flag) (&let (open-x x) (if (list? x) x (raise |not-list)))",
      true,
      false,
    ),
    (
      "kind-other-value",
      "defn kind-other-value (x flag) (if (list? flag) (&list:rest x) |text)",
      false,
      false,
    ),
    (
      "kind-rebound-local",
      "defn kind-rebound-local (x flag) (if (list? x) (&let (unused (calcit.js/set! x |text)) x) (if (string? x) (&str:rest x) (raise |neither)))",
      false,
      true,
    ),
    (
      "kind-unguarded-join",
      "defn kind-unguarded-join (x flag) (if flag ([] 1) |text)",
      false,
      false,
    ),
  ] {
    let mut doc = base.clone();
    set_edn_def(&mut doc, "calcit.assert-evidence", name, &format!("quote $ {code}"), true);
    let schema = if js_ffi {
      "quote $ Fn T Bool (-> T) (:generics T) (:open :reflect) (:features :js-ffi)"
    } else {
      "quote $ Fn T Bool (-> T) (:generics T) (:open :reflect)"
    };
    set_edn_schema(&mut doc, "calcit.assert-evidence", name, schema);
    let entry = format!("calcit.assert-evidence/{name}");
    set_edn_default_entry_fns(&mut doc, &entry, &entry);
    let outcome = check_proof_doc(&doc, &proof_audit_opts());
    if accepted {
      assert!(
        outcome.is_ok(),
        "{name}: expected pass, got:\n{}",
        format_diagnostics_with_stack(&outcome)
      );
    } else {
      assert!(!outcome.is_ok(), "{name}: expected rejection, got ok");
      let diagnostics = format_diagnostics_with_stack(&outcome);
      assert!(
        diagnostics.contains("E_FN_RETURN_UNPROVEN")
          || diagnostics.contains("E_ERASED_GENERIC_RELATION")
          || (name == "kind-rebound-local" && diagnostics.contains("E_CALL_ARGUMENT_UNPROVEN")),
        "{name}: missing expected diagnostic:\n{diagnostics}"
      );
    }
  }

  // 7. Open shortcut reducer (1 case)
  {
    let mut doc = base.clone();
    set_edn_def(
      &mut doc,
      "calcit.assert-evidence",
      "open-shortcut",
      "quote $ defn open-shortcut (callback) (&list:foldl-shortcut ([] 1) 0 0 callback)",
      true,
    );
    set_edn_schema(
      &mut doc,
      "calcit.assert-evidence",
      "open-shortcut",
      "quote $ Fn AnyFn (-> Number) (:open :reflect)",
    );
    set_edn_default_entry_fns(
      &mut doc,
      "calcit.assert-evidence/open-shortcut",
      "calcit.assert-evidence/open-shortcut",
    );
    let outcome = check_proof_doc(&doc, &proof_audit_opts());
    assert!(!outcome.is_ok(), "open-shortcut: expected rejection, got ok");
    let diagnostics = format_diagnostics_with_stack(&outcome);
    assert!(
      diagnostics.contains("E_FN_RETURN_UNPROVEN"),
      "open-shortcut: missing E_FN_RETURN_UNPROVEN:\n{diagnostics}"
    );
  }

  // 8. `try-decode-map-as` into `Ref<Number>` must not narrow original alias (1 case)
  {
    let mut doc = base.clone();
    set_edn_def(
      &mut doc,
      "calcit.assert-evidence",
      "alias-proof",
      "quote $ defn alias-proof (raw) (let ((alias raw)) (match (try-decode-map-as raw (Ref Number)) ((:ok decoded) (assert-type alias (Ref Number))) ((:err _) &unit)))",
      true,
    );
    set_edn_schema(
      &mut doc,
      "calcit.assert-evidence",
      "alias-proof",
      "quote $ Fn (Ref Dynamic) (-> Unit) (:open :reflect)",
    );
    set_edn_default_entry_fns(&mut doc, "calcit.assert-evidence/alias-proof", "calcit.assert-evidence/alias-proof");
    let outcome = check_proof_doc(&doc, &proof_audit_opts());
    assert!(!outcome.is_ok(), "alias-proof: expected rejection, got ok");
    let diagnostics = format_diagnostics_with_stack(&outcome);
    assert!(
      diagnostics.contains("E_ASSERT_TYPE_UNPROVEN"),
      "alias-proof: missing E_ASSERT_TYPE_UNPROVEN:\n{diagnostics}"
    );
  }

  // 9. Open fold bad cases (5 cases)
  for (name, body) in [
    ("open-member", "&list:foldl-shortcut xs 0 0 (fn (acc item) (:: true item))"),
    ("open-wrong-payload", "&list:foldl-shortcut xs 0 0 (fn (acc item) (:: true |bad))"),
    ("open-wrong-default", "&list:foldl-shortcut xs 0 |bad (fn (acc item) (:: true acc))"),
    ("known-invalid-receiver", "&list:foldl-shortcut 1 0 0 (fn (acc item) (:: true acc))"),
    ("ordinary-open-member", "foldl xs 0 (fn (acc item) item)"),
  ] {
    let mut doc = base.clone();
    set_edn_def(
      &mut doc,
      "calcit.assert-evidence",
      "open-fold-bad",
      &format!("quote $ defn open-fold-bad (xs) ({body})"),
      true,
    );
    set_edn_schema(
      &mut doc,
      "calcit.assert-evidence",
      "open-fold-bad",
      "quote $ Fn Dynamic (-> Number)",
    );
    set_edn_default_entry_fns(
      &mut doc,
      "calcit.assert-evidence/open-fold-bad",
      "calcit.assert-evidence/open-fold-bad",
    );
    let outcome = check_proof_doc(&doc, &proof_audit_opts());
    assert!(!outcome.is_ok(), "{name}: expected rejection, got ok");
    let diagnostics = format_diagnostics_with_stack(&outcome);
    assert!(
      diagnostics.contains("E_FN_RETURN_UNPROVEN")
        || diagnostics.contains("E_FN_ARG_TYPE_MISMATCH")
        || diagnostics.contains("E_LEGACY_SYNTAX")
        || diagnostics.contains("contradictory producer contract"),
      "{name}: missing expected diagnostic:\n{diagnostics}"
    );
  }
}

#[test]
fn part8_env_reset_and_update_rejections() {
  let base = empty_evidence_snapshot();

  // 1. `&get-env` unwrapped/wrong-payload return rejections (2 cases)
  for (name, return_ty) in [("env-unwrapped-text", "String"), ("env-wrong-payload", "(Option Number)")] {
    let mut doc = base.clone();
    set_edn_def(
      &mut doc,
      "calcit.assert-evidence",
      name,
      &format!("quote $ defn {name} (name) (&get-env name)"),
      true,
    );
    set_edn_schema(
      &mut doc,
      "calcit.assert-evidence",
      name,
      &format!("quote $ Fn String (-> {return_ty})"),
    );
    let entry = format!("calcit.assert-evidence/{name}");
    set_edn_default_entry_fns(&mut doc, &entry, &entry);
    let outcome = check_proof_doc(&doc, &proof_audit_opts());
    assert!(!outcome.is_ok(), "{name}: expected rejection, got ok");
    let diagnostics = format_diagnostics_with_stack(&outcome);
    assert!(
      diagnostics.contains("E_FN_RETURN_UNPROVEN") || diagnostics.contains("E_FN_RETURN_TYPE_MISMATCH"),
      "{name}: missing expected return diagnostic:\n{diagnostics}"
    );
  }

  // 2. `reset!` return and write contract rejections (14 cases)
  let fn_map = "(Map AnyFn Number)";
  let num_cb = "(Fn Number (-> Number))";
  let str_cb = "(Fn String (-> String))";
  for (name, arg1, arg2, ret, body, extra) in [
    (
      "reset-is-not-unit",
      "(Ref Number)",
      "Number",
      "Unit",
      "reset! source value",
      "(:features :state)",
    ),
    (
      "reset-wrong-return",
      "(Ref Bool)",
      "Bool",
      "Number",
      "reset! source value",
      "(:features :state)",
    ),
    (
      "reset-open-return",
      "(Ref Dynamic)",
      "Dynamic",
      "String",
      "reset! source value",
      "(:features :state) (:open :reflect)",
    ),
    (
      "reset-open-alias",
      "(Ref Dynamic)",
      "Dynamic",
      "Number",
      "let ((alias value)) (reset! source alias)",
      "(:features :state) (:open :reflect)",
    ),
    (
      "reset-unsafe-return",
      "(Ref Number)",
      "Dynamic",
      "Number",
      "reset! source (unsafe-coerce value Number)",
      "(:features :js-ffi :state) (:open :reflect)",
    ),
    (
      "reset-wrong-write",
      "(Ref Number)",
      "String",
      "String",
      "reset! source value",
      "(:features :state)",
    ),
    (
      "reset-unrelated-generic",
      "(Ref T)",
      "U",
      "U",
      "reset! source value",
      "(:generics T U) (:features :state)",
    ),
    (
      "reset-borrowed-payload",
      "(Ref Number)",
      "Dynamic",
      "Number",
      "reset! source value",
      "(:features :state) (:open :reflect)",
    ),
    (
      "reset-fn-map-wrong-value",
      &format!("(Ref {fn_map})"),
      "(Map AnyFn String)",
      "(Map AnyFn String)",
      "reset! source value",
      "(:features :state) (:open :reflect)",
    ),
    (
      "reset-fn-map-wrong-key",
      &format!("(Ref {fn_map})"),
      "(Map Number Number)",
      "(Map Number Number)",
      "reset! source value",
      "(:features :state) (:open :reflect)",
    ),
    (
      "reset-fn-map-open-key",
      &format!("(Ref {fn_map})"),
      "(Map Dynamic Number)",
      "(Map Dynamic Number)",
      "reset! source value",
      "(:features :state) (:open :reflect)",
    ),
    (
      "reset-opaque-to-concrete-fn",
      &format!("(Ref {num_cb})"),
      "AnyFn",
      "AnyFn",
      "reset! source value",
      "(:features :state) (:open :reflect)",
    ),
    (
      "reset-open-to-opaque-fn",
      "(Ref AnyFn)",
      "Dynamic",
      "Dynamic",
      "reset! source value",
      "(:features :state) (:open :reflect)",
    ),
    (
      "reset-wrong-concrete-fn",
      &format!("(Ref {num_cb})"),
      str_cb,
      str_cb,
      "reset! source value",
      "(:features :state)",
    ),
  ] {
    let mut doc = base.clone();
    set_edn_def(
      &mut doc,
      "calcit.assert-evidence",
      name,
      &format!("quote $ defn {name} (source value) ({body})"),
      true,
    );
    set_edn_schema(
      &mut doc,
      "calcit.assert-evidence",
      name,
      &format!("quote $ Fn {arg1} {arg2} (-> {ret}) {extra}"),
    );
    let entry = format!("calcit.assert-evidence/{name}");
    set_edn_default_entry_fns(&mut doc, &entry, &entry);
    let outcome = check_proof_doc(&doc, &proof_audit_opts());
    assert!(!outcome.is_ok(), "{name}: expected rejection, got ok");
    let diagnostics = format_diagnostics_with_stack(&outcome);
    assert!(
      diagnostics.contains("E_FN_RETURN_UNPROVEN")
        || diagnostics.contains("E_FN_RETURN_TYPE_MISMATCH")
        || diagnostics.contains("E_FN_ARG_TYPE_MISMATCH")
        || diagnostics.contains("E_SCHEMA_DEF_MISMATCH"),
      "{name}: missing expected diagnostic:\n{diagnostics}"
    );
  }

  // 3. `update` receiver/callback rejections (5 cases: 4 concrete + 1 open unproven)
  {
    let mut update_base = base;
    add_edn_ns(&mut update_base, "calcit.update-proof");
    set_edn_def(
      &mut update_base,
      "calcit.update-proof",
      "Point",
      "quote $ defstruct Point (:n Number)",
      false,
    );
    set_edn_default_entry_fns(&mut update_base, "calcit.update-proof/rejected", "calcit.update-proof/rejected");

    for (label, body) in [
      ("map-return", "update ({} (:n 1)) :n (fn (x) |wrong)"),
      ("list-return", "update ([] 1 2) 0 (fn (x) |wrong)"),
      ("list-index", "update ([] 1 2) |wrong inc"),
      ("struct-return", "let ((p (Point :n 1))) (update p :n $ fn (x) |wrong)"),
    ] {
      let mut doc = update_base.clone();
      set_edn_def(
        &mut doc,
        "calcit.update-proof",
        "rejected",
        &format!("quote $ defn rejected () ({body}) &unit"),
        true,
      );
      set_edn_schema(&mut doc, "calcit.update-proof", "rejected", "quote $ Fn (-> Unit)");
      let outcome = check_default_edn_doc(&doc);
      assert!(!outcome.is_ok(), "update/{label}: expected rejection, got ok");
      let diagnostics = format_diagnostics_with_stack(&outcome);
      assert!(
        diagnostics.contains("E_FN_ARG_TYPE_MISMATCH"),
        "update/{label}: missing E_FN_ARG_TYPE_MISMATCH:\n{diagnostics}"
      );
    }

    let mut doc = update_base.clone();
    set_edn_def(
      &mut doc,
      "calcit.update-proof",
      "rejected",
      "quote $ defn rejected () (update (&list:nth (assert-type ([] ({} (:n |wrong))) (List Dynamic)) 0) :n inc) &unit",
      true,
    );
    set_edn_schema(&mut doc, "calcit.update-proof", "rejected", "quote $ Fn (-> Unit)");
    let outcome = check_proof_doc(&doc, &proof_audit_opts());
    assert!(!outcome.is_ok(), "update/open-callback: expected rejection, got ok");
    let diagnostics = format_diagnostics_with_stack(&outcome);
    assert!(
      diagnostics.contains("E_CALL_ARGUMENT_UNPROVEN") && diagnostics.contains("argument 3"),
      "update/open-callback: missing E_CALL_ARGUMENT_UNPROVEN on argument 3:\n{diagnostics}"
    );
  }
}

#[test]
fn part8_test_struct_nominal_collection_contextual_nullish_rejections() {
  let base = load_edn_file("calcit/test-struct.cirru");
  let util_lib = load_edn_file("calcit/util.cirru");
  let libs = [&util_lib];

  // 1. Contextual nominal literal rejections (7 cases)
  for (label, body) in [
    ("generic-wrong-field", "read-context-box $ {} (:value 1) (:count |wrong)"),
    ("concrete-wrong-field", "read-number-box $ {} (:value 1) (:count |wrong)"),
    (
      "wrong-option-payload",
      "read-context-box $ {} (:value 1) (:count $ Option :some |wrong)",
    ),
    ("missing-required-field", "read-number-box $ {} (:count $ Option :none)"),
    (
      "unknown-field",
      "read-context-box $ {} (:value 1) (:count $ Option :none) (:extra 1)",
    ),
    (
      "concrete-generic-mismatch",
      "read-number-box $ {} (:value |wrong) (:count $ Option :none)",
    ),
    ("loose-wrong-field", "read-context-box $ ?{} :value 1 :count |wrong"),
  ] {
    let mut doc = base.clone();
    set_edn_def(
      &mut doc,
      "test-struct.main",
      "nominal-rejected",
      &format!("quote $ defn nominal-rejected () $ {body}"),
      true,
    );
    set_edn_schema(&mut doc, "test-struct.main", "nominal-rejected", "quote $ Fn (-> Number)");
    set_edn_default_entry_fns(&mut doc, "test-struct.main/nominal-rejected", "test-struct.main/nominal-rejected");
    let outcome = check_edn_doc_with_libraries(&doc, &libs, &CheckOptions::new());
    assert!(!outcome.is_ok(), "nominal/{label}: expected rejection, got ok");
    let diagnostics = format_diagnostics_with_stack(&outcome);
    assert!(
      diagnostics.contains("E_FN_ARG_TYPE_MISMATCH")
        || diagnostics.contains("E_CALL_ARGUMENT_UNPROVEN")
        || diagnostics.contains("E_LEGACY_SYNTAX")
        || diagnostics.contains("map-to-struct rewrite skipped"),
      "nominal/{label}: missing expected diagnostic:\n{diagnostics}"
    );
  }

  // 2. Mixed-collection literal rejections (14 cases)
  for (label, params, arg_types, body) in [
    (
      "mixed-wrong-payload",
      "",
      "",
      "NullableNumberStore :values ({} (:live |wrong) (:absent nil)) :nested ([])",
    ),
    (
      "mixed-wrong-key",
      "",
      "",
      "NullableNumberStore :values ({} (|live 7) (:absent nil)) :nested ([])",
    ),
    (
      "nested-wrong-payload",
      "",
      "",
      "NullableLiteralStore :items ([]) :unique (#{}) :nested ({} (:group ([] ({} (:live |wrong) (:absent nil)))))",
    ),
    (
      "list-wrong-payload",
      "",
      "",
      "NullableLiteralStore :items ([] 7 |wrong nil) :unique (#{}) :nested ({})",
    ),
    (
      "set-wrong-payload",
      "",
      "",
      "NullableLiteralStore :items ([]) :unique (#{} 7 |wrong nil) :nested ({})",
    ),
    (
      "mixed-wrong-callback-input",
      "",
      "",
      "NullableEventStore :handlers ({} (:click (fn (value) (fn-type $ Fn String (-> Unit)) &unit)) (:focus nil))",
    ),
    (
      "mixed-wrong-callback-return",
      "",
      "",
      "NullableEventStore :handlers ({} (:click (fn (value) (fn-type $ Fn Number (-> Number)) 1)) (:focus nil))",
    ),
    (
      "mixed-wrong-callback-arity",
      "",
      "",
      "NullableEventStore :handlers ({} (:click (fn (left right) (fn-type $ Fn Number Number (-> Unit)) &unit)) (:focus nil))",
    ),
    (
      "mixed-open-callback",
      "callback",
      "AnyFn",
      "NullableEventStore :handlers ({} (:click callback) (:focus nil))",
    ),
    (
      "mixed-open-member",
      "raw",
      "Dynamic",
      "NullableNumberStore :values ({} (:live raw) (:absent nil)) :nested ([])",
    ),
    (
      "mixed-optional-member",
      "",
      "",
      "NullableNumberStore :values ({} (:live (&parse-float |1)) (:absent nil)) :nested ([])",
    ),
    (
      "open-container",
      "values",
      "(Map Tag Dynamic)",
      "NullableNumberStore :values values :nested ([])",
    ),
    (
      "alias-contract-confusion",
      "",
      "",
      "NullableNumberStore :values (let ((values ({} (:live 7) (:absent nil)))) ({} (:nested values) (:absent nil))) :nested ([])",
    ),
    (
      "alias-shadowed-member",
      "raw",
      "Dynamic",
      "NullableNumberStore :values (let ((values ({} (:live 7) (:absent nil)))) (let ((values raw)) ({} (:live values) (:absent nil)))) :nested ([])",
    ),
  ] {
    let mut doc = base.clone();
    set_edn_def(
      &mut doc,
      "test-struct.main",
      "collection-rejected",
      &format!("quote $ defn collection-rejected ({params}) ({body})"),
      true,
    );
    set_edn_schema(
      &mut doc,
      "test-struct.main",
      "collection-rejected",
      &format!("quote $ Fn {arg_types} (-> Dynamic) (:open :host)"),
    );
    set_edn_default_entry_fns(
      &mut doc,
      "test-struct.main/collection-rejected",
      "test-struct.main/collection-rejected",
    );
    let outcome = check_edn_doc_with_libraries(&doc, &libs, &CheckOptions::new());
    assert!(!outcome.is_ok(), "collection/{label}: expected rejection, got ok");
    let diagnostics = format_diagnostics_with_stack(&outcome);
    assert!(
      diagnostics.contains("E_FN_ARG_TYPE_MISMATCH"),
      "collection/{label}: missing E_FN_ARG_TYPE_MISMATCH:\n{diagnostics}"
    );
  }

  // 3. Asserted wrong/open member in JsNullish Map (2 cases)
  for (label, params, arg_types, member) in [
    ("asserted-wrong-member", "", "", "|wrong"),
    ("asserted-open-member", "raw", "Dynamic", "raw"),
  ] {
    let mut doc = base.clone();
    set_edn_def(
      &mut doc,
      "test-struct.main",
      "collection-rejected",
      &format!(
        "quote $ defn collection-rejected ({params}) $ assert-type ({{}} (:live {member}) (:absent nil)) (Map Tag (JsNullish Number))"
      ),
      true,
    );
    set_edn_schema(
      &mut doc,
      "test-struct.main",
      "collection-rejected",
      &format!("quote $ Fn {arg_types} (-> Dynamic) (:open :host)"),
    );
    set_edn_default_entry_fns(
      &mut doc,
      "test-struct.main/collection-rejected",
      "test-struct.main/collection-rejected",
    );
    let outcome = check_proof_doc_with_libs(&doc, &libs, &proof_audit_opts());
    assert!(!outcome.is_ok(), "{label}: expected rejection, got ok");
    let diagnostics = format_diagnostics_with_stack(&outcome);
    assert!(
      diagnostics.contains("E_ASSERT_TYPE_UNPROVEN") || diagnostics.contains("E_ASSERT_TYPE_MISMATCH"),
      "{label}: missing expected diagnostic:\n{diagnostics}"
    );
  }

  // 4. Empty-container open-input rejections (7 cases)
  for (body, input_type, result_type) in [
    (", raw", "(List Dynamic)", "(List Number)"),
    (", raw", "(Set Dynamic)", "(Set Number)"),
    (", raw", "(Map Tag Dynamic)", "(Map Tag String)"),
    ("[] raw", "Dynamic", "(List Number)"),
    ("#{} raw", "Dynamic", "(Set Number)"),
    ("&{} :value raw", "Dynamic", "(Map Tag String)"),
    ("let ((values (#{}))) (let ((values raw)) , values)", "Dynamic", "(Set String)"),
  ] {
    let mut doc = base.clone();
    set_edn_def(
      &mut doc,
      "test-struct.main",
      "collection-rejected",
      &format!("quote $ defn collection-rejected (raw) $ {body}"),
      true,
    );
    set_edn_schema(
      &mut doc,
      "test-struct.main",
      "collection-rejected",
      &format!("quote $ Fn {input_type} (-> {result_type}) (:open :reflect)"),
    );
    set_edn_default_entry_fns(
      &mut doc,
      "test-struct.main/collection-rejected",
      "test-struct.main/collection-rejected",
    );
    let outcome = check_proof_doc_with_libs(&doc, &libs, &proof_audit_opts());
    assert!(!outcome.is_ok(), "empty-open/{body}: expected rejection, got ok");
    let diagnostics = format_diagnostics_with_stack(&outcome);
    assert!(
      diagnostics.contains("E_FN_RETURN_UNPROVEN"),
      "empty-open/{body}: missing E_FN_RETURN_UNPROVEN:\n{diagnostics}"
    );
  }

  // 5. Empty-container `assert-type` mismatches (4 cases)
  for body in [
    "assert-type (#{}) (List String)",
    "assert-type ([]) (Set String)",
    "assert-type (&{}) Number",
    "assert-type (#{} |wrong) (Set Number)",
  ] {
    let mut doc = base.clone();
    set_edn_def(
      &mut doc,
      "test-struct.main",
      "collection-rejected",
      &format!("quote $ defn collection-rejected () $ {body}"),
      true,
    );
    set_edn_schema(
      &mut doc,
      "test-struct.main",
      "collection-rejected",
      "quote $ Fn (-> Dynamic) (:open :reflect)",
    );
    set_edn_default_entry_fns(
      &mut doc,
      "test-struct.main/collection-rejected",
      "test-struct.main/collection-rejected",
    );
    let outcome = check_proof_doc_with_libs(&doc, &libs, &proof_audit_opts());
    assert!(!outcome.is_ok(), "empty-assert/{body}: expected rejection, got ok");
    let diagnostics = format_diagnostics_with_stack(&outcome);
    assert!(
      diagnostics.contains("E_ASSERT_TYPE_MISMATCH"),
      "empty-assert/{body}: missing E_ASSERT_TYPE_MISMATCH:\n{diagnostics}"
    );
  }

  // 6. Unawaited async invocation inside List literal (1 case)
  {
    let mut doc = base.clone();
    set_edn_def(
      &mut doc,
      "test-struct.main",
      "collection-rejected",
      "quote $ defn collection-rejected () (fn-type $ Fn (-> $ List Number) (:async)) $ let ((load $ fn (x) (fn-type $ Fn Number (-> Number) (:async)) x)) $ [] $ load 1",
      true,
    );
    set_edn_schema(
      &mut doc,
      "test-struct.main",
      "collection-rejected",
      "quote $ Fn (-> $ List Number) (:async)",
    );
    set_edn_default_entry_fns(
      &mut doc,
      "test-struct.main/collection-rejected",
      "test-struct.main/collection-rejected",
    );
    let outcome = check_proof_doc_with_libs(&doc, &libs, &proof_audit_opts());
    assert!(!outcome.is_ok(), "async-member: expected rejection, got ok");
    let diagnostics = format_diagnostics_with_stack(&outcome);
    assert!(
      diagnostics.contains("E_ASYNC_INVOCATION_REQUIRES_AWAIT"),
      "async-member: missing E_ASYNC_INVOCATION_REQUIRES_AWAIT:\n{diagnostics}"
    );
  }

  // 7. Contextual nullable-return rejections (13 cases: 9 definite + 4 open)
  let nullable_num = "(JsNullish Number)";
  let nullable_cb = "(JsNullish test-struct.main/NullableEventHandler)";
  for (label, extra_params, extra_types, body, ret_ty, definite, open_kind) in [
    ("wrong-live-payload", "", "", "if flag |bad nil", nullable_num, true, ":host"),
    ("wrong-reversed-payload", "", "", "if flag nil |bad", nullable_num, true, ":host"),
    ("two-arg-if-unit-branch", "", "", "if flag 7", nullable_num, true, ":host"),
    (
      "open-live-payload",
      "raw",
      "Dynamic",
      "if flag raw nil",
      nullable_num,
      false,
      ":host",
    ),
    (
      "alias-shadow",
      "raw",
      "Dynamic",
      "let ((selected (if flag (Some 7) None))) (let ((selected raw)) selected)",
      nullable_num,
      false,
      ":host",
    ),
    (
      "match-shadow",
      "raw",
      "(Option Dynamic)",
      "let ((selected (if flag (Some 7) None))) (match raw ((:some selected) selected) ((:none) nil))",
      nullable_num,
      false,
      ":host",
    ),
    ("nullish-elimination", "raw", nullable_num, "if flag raw 7", "Number", true, ":host"),
    ("stored-optional", "", "", "&parse-float |1", nullable_num, true, ":host"),
    (
      "wrong-callback-input",
      "",
      "",
      "if flag (fn (value) (fn-type $ Fn String (-> Unit)) &unit) nil",
      nullable_cb,
      true,
      ":host",
    ),
    (
      "wrong-callback-return",
      "",
      "",
      "if flag (fn (value) (fn-type $ Fn Number (-> Number)) 1) nil",
      nullable_cb,
      true,
      ":host",
    ),
    (
      "wrong-callback-arity",
      "",
      "",
      "if flag (fn (left right) (fn-type $ Fn Number Number (-> Unit)) &unit) nil",
      nullable_cb,
      true,
      ":host",
    ),
    ("open-callback", "raw", "AnyFn", "if flag raw nil", nullable_cb, false, ":reflect"),
    (
      "recursive-cycle",
      "value",
      "Number",
      "recur flag value",
      nullable_num,
      false,
      ":host",
    ),
  ] {
    let mut doc = base.clone();
    set_edn_def(
      &mut doc,
      "test-struct.main",
      "contextual-rejected",
      &format!("quote $ defn contextual-rejected (flag {extra_params}) ({body})"),
      true,
    );
    set_edn_schema(
      &mut doc,
      "test-struct.main",
      "contextual-rejected",
      &format!("quote $ Fn Bool {extra_types} (-> {ret_ty}) (:open {open_kind})"),
    );
    set_edn_default_entry_fns(
      &mut doc,
      "test-struct.main/contextual-rejected",
      "test-struct.main/contextual-rejected",
    );

    let audit = check_proof_doc_with_libs(&doc, &libs, &proof_audit_opts());
    assert!(!audit.is_ok(), "contextual/{label} (proof-audit): expected rejection, got ok");
    let audit_diag = format_diagnostics_with_stack(&audit);
    assert!(
      audit_diag.contains("E_FN_RETURN_UNPROVEN") || audit_diag.contains("E_FN_RETURN_TYPE_MISMATCH"),
      "contextual/{label} (proof-audit): missing expected diagnostic:\n{audit_diag}"
    );

    if definite {
      let ordinary = check_edn_doc_with_libraries(&doc, &libs, &CheckOptions::new());
      assert!(!ordinary.is_ok(), "contextual/{label} (ordinary): expected rejection, got ok");
      let ord_diag = format_diagnostics_with_stack(&ordinary);
      assert!(
        ord_diag.contains("E_FN_RETURN_TYPE_MISMATCH"),
        "contextual/{label} (ordinary): missing E_FN_RETURN_TYPE_MISMATCH:\n{ord_diag}"
      );
    }
  }

  // 8. `js-nullish-container` rejections (10 cases)
  let mut nullish_base = base;
  for (name, code) in [
    ("ConcreteNumberStore", "defstruct ConcreteNumberStore (:values (Map Tag Number))"),
    ("NullableRefStore", "defstruct NullableRefStore (:cell (Ref (JsNullish Number)))"),
    (
      "NullableInputCallbackStore",
      "defstruct NullableInputCallbackStore (:handlers (Map Tag (JsNullish (Fn (JsNullish Number) (-> Unit)))))",
    ),
  ] {
    set_edn_def(&mut nullish_base, "test-struct.main", name, &format!("quote $ {code}"), false);
    set_edn_schema(&mut nullish_base, "test-struct.main", name, "quote StructDef");
  }
  set_edn_default_entry_fns(
    &mut nullish_base,
    "test-struct.main/nullish-rejected",
    "test-struct.main/nullish-rejected",
  );

  for (label, args, body, schema) in [
    (
      "wrong-payload",
      "",
      "NullableNumberStore :values ({} (:a |wrong)) :nested ([])",
      "Fn (-> Dynamic) (:open :host)",
    ),
    (
      "open-members",
      "values",
      "NullableNumberStore :values values :nested ([])",
      "Fn (Map Tag Dynamic) (-> Dynamic) (:open :host)",
    ),
    (
      "wrong-key",
      "",
      "NullableNumberStore :values ({} (|a 1)) :nested ([])",
      "Fn (-> Dynamic) (:open :host)",
    ),
    (
      "wrong-callback-input",
      "",
      "NullableEventStore :handlers $ {} $ :click $ fn (value) (fn-type $ Fn String (-> Unit)) &unit",
      "Fn (-> Dynamic) (:open :host)",
    ),
    (
      "wrong-callback-return",
      "",
      "NullableEventStore :handlers $ {} $ :click $ fn (value) (fn-type $ Fn Number (-> Number)) 1",
      "Fn (-> Dynamic) (:open :host)",
    ),
    (
      "wrong-callback-arity",
      "",
      "NullableEventStore :handlers $ {} $ :click $ fn (left right) (fn-type $ Fn Number Number (-> Unit)) &unit",
      "Fn (-> Dynamic) (:open :host)",
    ),
    (
      "narrower-callback-input",
      "",
      "NullableInputCallbackStore :handlers $ {} $ :click NullableEvent",
      "Fn (-> Dynamic) (:open :host)",
    ),
    (
      "erased-callback",
      "callback",
      "NullableEventStore :handlers $ {} (:click callback)",
      "Fn AnyFn (-> Dynamic) (:open :reflect)",
    ),
    (
      "nullable-elimination",
      "values",
      "ConcreteNumberStore :values values",
      "Fn (Map Tag (JsNullish Number)) (-> Dynamic) (:open :host)",
    ),
    (
      "mutable-widening",
      "cell",
      "NullableRefStore :cell cell",
      "Fn (Ref Number) (-> Dynamic) (:open :host)",
    ),
  ] {
    let mut doc = nullish_base.clone();
    set_edn_def(
      &mut doc,
      "test-struct.main",
      "nullish-rejected",
      &format!("quote $ defn nullish-rejected ({args}) ({body})"),
      true,
    );
    set_edn_schema(&mut doc, "test-struct.main", "nullish-rejected", &format!("quote $ {schema}"));
    let outcome = check_edn_doc_with_libraries(&doc, &libs, &CheckOptions::new());
    assert!(!outcome.is_ok(), "nullish/{label}: expected rejection, got ok");
    let diagnostics = format_diagnostics_with_stack(&outcome);
    assert!(
      diagnostics.contains("E_FN_ARG_TYPE_MISMATCH"),
      "nullish/{label}: missing E_FN_ARG_TYPE_MISMATCH:\n{diagnostics}"
    );
  }
}

#[test]
fn part12_def_value_body_hint_and_trait_rejections() {
  // 1. `def-value-schema` schema mismatches (6 cases)
  let def_val_base = load_edn_file("tests/fixtures/def-value-schema.cirru");
  for (ns, def_name, schema) in [
    ("app.values", "initial-state", "quote $ Map Tag String"),
    ("app.main", "initial-state", "quote $ Map Tag String"),
    ("app.main", "state-alias", "quote $ Map Tag String"),
    ("app.reader", "state-alias", "quote $ Map Tag String"),
    ("app.main", "members", "quote $ Map String String"),
    ("app.main", "answer", "quote String"),
  ] {
    let mut doc = def_val_base.clone();
    set_edn_schema(&mut doc, ns, def_name, schema);
    let outcome = check_default_edn_doc(&doc);
    assert!(!outcome.is_ok(), "{ns}/{def_name}: expected E_SCHEMA_DEF_MISMATCH, got ok");
    let diagnostics = format_diagnostics_with_stack(&outcome);
    assert!(
      diagnostics.contains("E_SCHEMA_DEF_MISMATCH"),
      "{ns}/{def_name}: missing E_SCHEMA_DEF_MISMATCH:\n{diagnostics}"
    );
  }

  // 2. `rejected-body-hint` cases (8 cases)
  let trait_base = load_edn_file("tests/fixtures/trait-bound-return.cirru");
  for (name, body, schema, call) in [
    (
      "conflicting-input",
      "quote $ defn rejected-body-hint (value) (fn-type $ Fn String (-> String)) $ .slice value 0 $ Option :some 1",
      "quote $ Fn Number (-> String)",
      "rejected-body-hint 1",
    ),
    (
      "introduced-bound",
      "quote $ defn rejected-body-hint (value) (fn-type $ Fn T (-> String) (:generics T) (:where $ T ToString)) $ to-string value",
      "quote $ Fn T (-> String) (:generics T)",
      "rejected-body-hint (Unrendered :n 1)",
    ),
    (
      "return-only-concrete",
      "quote $ defn rejected-body-hint () (fn-type $ {} (:return (:: 'List 'Number))) ([] 1)",
      "quote $ Fn (-> $ List T) (:generics T)",
      "rejected-body-hint",
    ),
    (
      "return-only-introduced-bound",
      "quote $ defn rejected-body-hint () (fn-type $ {} (:where ({} ('T 'ToString)))) ([])",
      "quote $ Fn (-> $ List T) (:generics T)",
      "rejected-body-hint",
    ),
    (
      "mismatched-rest-shape",
      "quote $ defn rejected-body-hint (value tail) (fn-type $ Fn Number & String (-> String)) $ &list:nth tail 0",
      "quote $ Fn Number String (-> String)",
      "rejected-body-hint 1 |Ada",
    ),
    (
      "duplicate-conflicting",
      "quote $ defn rejected-body-hint (value) (fn-type $ Fn Number (-> String)) (fn-type $ Fn String (-> String)) $ to-string value",
      "quote $ Fn Number (-> String)",
      "rejected-body-hint 1",
    ),
    (
      "duplicate-matching",
      "quote $ defn rejected-body-hint (value) (fn-type $ Fn Number (-> String)) (fn-type $ Fn Number (-> String)) $ to-string value",
      "quote $ Fn Number (-> String)",
      "rejected-body-hint 1",
    ),
    (
      "duplicate-local",
      "quote $ defn rejected-body-hint (value) (fn-type $ Fn Number (-> String)) $ let ((render $ fn (item) (fn-type $ Fn Number (-> String)) (fn-type $ Fn String (-> String)) $ to-string item)) $ render value",
      "quote $ Fn Number (-> String)",
      "rejected-body-hint 1",
    ),
  ] {
    let mut doc = trait_base.clone();
    set_edn_def(
      &mut doc,
      "fix-command.main",
      "Unrendered",
      "quote $ defstruct Unrendered (:n Number)",
      false,
    );
    set_edn_def(&mut doc, "fix-command.main", "rejected-body-hint", body, false);
    set_edn_schema(&mut doc, "fix-command.main", "rejected-body-hint", schema);
    set_edn_def(
      &mut doc,
      "fix-command.main",
      "main!",
      &format!("quote $ defn main! () ({call})"),
      true,
    );
    set_edn_schema(&mut doc, "fix-command.main", "main!", "quote $ Fn (-> String)");

    let outcome = check_proof_doc(&doc, &proof_audit_all_defs_opts());
    assert!(!outcome.is_ok(), "body-hint/{name}: expected rejection, got ok");
    let diagnostics = format_diagnostics_with_stack(&outcome);
    assert!(
      diagnostics.contains("E_SCHEMA_DEF_MISMATCH"),
      "body-hint/{name}: missing E_SCHEMA_DEF_MISMATCH:\n{diagnostics}"
    );
    if name.starts_with("duplicate-") {
      assert!(
        diagnostics.contains("only one body fn-type"),
        "body-hint/{name}: missing duplicate fn-type message:\n{diagnostics}"
      );
      if name != "duplicate-local" {
        assert!(
          diagnostics.contains("fix-command.main/rejected-body-hint @4"),
          "body-hint/{name}: missing @4 location:\n{diagnostics}"
        );
      }
    } else {
      assert!(
        diagnostics.contains("body hint cannot prove the declared callable contract")
          || diagnostics.contains("body hint schema mismatch"),
        "body-hint/{name}: missing body hint mismatch message:\n{diagnostics}"
      );
    }
  }

  // 3. `trait-bound-return` rejections (7 cases)
  for (name, target, is_def, code) in [
    (
      "wrong-result",
      "checked-count",
      false,
      "quote $ Fn T (-> String) (:generics T) (:where $ T Countable)",
    ),
    (
      "open-generic-result",
      "identity-with-trait",
      false,
      "quote $ Fn T U (-> String) (:generics T U) (:where $ T fix-command.main/Renderable)",
    ),
    (
      "dynamic-argument",
      "render-with-trait",
      false,
      "quote $ Fn T Dynamic (-> String) (:generics T) (:where $ T fix-command.main/Renderable)",
    ),
    ("open-receiver", "checked-count", false, "quote $ Fn T (-> Number) (:generics T)"),
    (
      "wrong-argument",
      "render-with-trait",
      true,
      "quote $ defn render-with-trait (value prefix) (.render value 1)",
    ),
    (
      "missing-argument",
      "render-with-trait",
      true,
      "quote $ defn render-with-trait (value prefix) (.render value)",
    ),
    (
      "extra-argument",
      "render-with-trait",
      true,
      "quote $ defn render-with-trait (value prefix) (.render value prefix prefix)",
    ),
  ] {
    let mut doc = trait_base.clone();
    if is_def {
      set_edn_def(&mut doc, "fix-command.main", target, code, true);
    } else {
      set_edn_schema(&mut doc, "fix-command.main", target, code);
    }
    let outcome = check_proof_doc(&doc, &proof_audit_all_defs_opts());
    assert!(!outcome.is_ok(), "trait-bound/{name}: expected rejection, got ok");
  }
}

#[test]
fn part12_count_map_assignment_and_predicate_rejections() {
  let count_base = load_edn_file("tests/fixtures/count-contract.cirru");

  // 1. Generic `set!` assignment rejections (2 cases)
  for (name, params, body, types, generics, call_args) in [
    (
      "concrete-assignment",
      "value",
      "calcit.js/set! value ([] |wrong)",
      "T",
      "T",
      "([] 1)",
    ),
    (
      "unrelated-assignment",
      "value replacement",
      "calcit.js/set! value replacement",
      "T U",
      "T U",
      "([] 1) ([] |wrong)",
    ),
  ] {
    let mut doc = count_base.clone();
    set_edn_def(
      &mut doc,
      "fix-command.main",
      "rejected-assignment",
      &format!("quote $ defn rejected-assignment ({params}) ({body}) value"),
      false,
    );
    set_edn_schema(
      &mut doc,
      "fix-command.main",
      "rejected-assignment",
      &format!("quote $ Fn {types} (-> T) (:generics {generics}) (:features :js-ffi)"),
    );
    set_edn_def(
      &mut doc,
      "fix-command.main",
      "main!",
      &format!("quote $ defn main! () (rejected-assignment {call_args}) &unit"),
      true,
    );
    set_edn_schema(&mut doc, "fix-command.main", "main!", "quote $ Fn (-> Unit) (:features :js-ffi)");
    set_edn_default_entry_fns(&mut doc, "fix-command.main/main!", "fix-command.main/main!");
    let outcome = check_proof_doc(&doc, &proof_audit_all_defs_opts());
    assert!(!outcome.is_ok(), "set!/{name}: expected rejection, got ok");
    let diagnostics = format_diagnostics_with_stack(&outcome);
    assert!(
      diagnostics.contains("E_CALL_ARGUMENT_UNPROVEN") && diagnostics.contains("set! value cannot prove the local"),
      "set!/{name}: missing expected diagnostic:\n{diagnostics}"
    );
  }

  // 2. Bare generic return proofs (7 cases: 5 rejected, 2 accepted)
  for (name, body, accepted) in [
    ("open-list-for-bare-t", "([])", false),
    ("concrete-list-for-bare-t", "([] 1)", false),
    ("open-branch-for-bare-t", "(if (= 1 1) ([] 1) xs)", false),
    ("same-t-branches", "(if (= 1 1) xs xs)", true),
    ("guarded-list-branch", "(if (list? xs) ([] 1) xs)", false),
    ("guarded-input-branch", "(if (list? xs) xs ([] 1))", false),
    ("guarded-input-alias", "(if (list? xs) (let ((ys xs)) ys) xs)", true),
  ] {
    let mut doc = count_base.clone();
    set_edn_def(
      &mut doc,
      "fix-command.main",
      "bare-return",
      &format!("quote $ defn bare-return (xs) {body}"),
      false,
    );
    set_edn_schema(
      &mut doc,
      "fix-command.main",
      "bare-return",
      "quote $ Fn T (-> T) (:generics T) (:open :reflect)",
    );
    set_edn_def(
      &mut doc,
      "fix-command.main",
      "bare-return-entry",
      "quote $ defn bare-return-entry () (bare-return 1) &unit",
      false,
    );
    set_edn_schema(&mut doc, "fix-command.main", "bare-return-entry", "quote $ Fn (-> Unit)");
    set_edn_default_entry_fns(&mut doc, "fix-command.main/bare-return-entry", "fix-command.main/bare-return-entry");
    let outcome = check_proof_doc(&doc, &proof_audit_all_defs_opts());
    if accepted {
      assert!(
        outcome.is_ok(),
        "bare-return/{name}: expected pass, got:\n{}",
        format_diagnostics_with_stack(&outcome)
      );
    } else {
      assert!(!outcome.is_ok(), "bare-return/{name}: expected rejection, got ok");
    }
  }

  // 3. Nominal `assoc` struct field proofs (4 cases: 2 rejected, 2 accepted)
  for (name, body, accepted) in [
    ("assoc-struct-wrong-field", "assoc xs :x |wrong", false),
    ("assoc-struct-same-field", "assoc xs :x 3", true),
    ("assoc-struct-string-wrong-field", "assoc xs |x |wrong", false),
    ("assoc-struct-string-same-field", "assoc xs |x 3", true),
  ] {
    let mut doc = count_base.clone();
    set_edn_def(&mut doc, "fix-command.main", "Point", "quote $ defstruct Point (:x Number)", false);
    set_edn_def(
      &mut doc,
      "fix-command.main",
      "rejected-map",
      &format!("quote $ defn rejected-map (xs) ({body})"),
      false,
    );
    set_edn_schema(
      &mut doc,
      "fix-command.main",
      "rejected-map",
      "quote $ Fn fix-command.main/Point (-> fix-command.main/Point)",
    );
    let outcome = check_proof_doc(&doc, &proof_audit_all_defs_opts());
    if accepted {
      assert!(
        outcome.is_ok(),
        "assoc-struct/{name}: expected pass, got:\n{}",
        format_diagnostics_with_stack(&outcome)
      );
    } else {
      assert!(!outcome.is_ok(), "assoc-struct/{name}: expected rejection, got ok");
      let diagnostics = format_diagnostics_with_stack(&outcome);
      assert!(
        diagnostics.contains("E_FN_ARG_TYPE_MISMATCH")
          && (diagnostics.contains("argument 3: expected `:number`, got `:string`")
            || diagnostics.contains("arg 3 expects type `:number`, but got `:string`")),
        "assoc-struct/{name}: missing expected diagnostic:\n{diagnostics}"
      );
    }
  }

  // 4. Map callback contract rejections (11 cases: 9 concrete + 2 generic)
  for (name, input, body, output_type, generics) in [
    (
      "wrong-key",
      "(Map Number Number)",
      "map-list-kv xs $ fn (key value) (fn-type $ Fn String Number (-> Number)) value",
      "(List Number)",
      "",
    ),
    (
      "wrong-value",
      "(Map String Number)",
      "map-list-kv xs $ fn (key value) (fn-type $ Fn String String (-> String)) value",
      "(List String)",
      "",
    ),
    (
      "open-value",
      "(Map String Dynamic)",
      "map-list-kv xs $ fn (key value) (fn-type $ Fn String Number (-> Number)) value",
      "(List Number)",
      "(:open :reflect)",
    ),
    (
      "wrong-result",
      "(Map String Number)",
      "map-list-kv xs $ fn (key value) |wrong",
      "(List Number)",
      "",
    ),
    (
      "pair-scalar-is-not-list",
      "(Map String (Map Tag Dynamic))",
      "&list:map-pair (&map:to-list xs) $ fn (key value) 4",
      "(List (List Dynamic))",
      "(:open :reflect)",
    ),
    (
      "pair-open-value-is-not-number",
      "(Map String (Map Tag Dynamic))",
      "let ((consume (fn (numbers) (fn-type $ Fn (List Number) (-> Number)) (count numbers)))) (consume (&list:map-pair (&map:to-list xs) (fn (key value) value)))",
      "Number",
      "(:open :reflect)",
    ),
    (
      "pair-input-is-not-proven",
      "(Map String (Map Tag Dynamic))",
      "&list:map-pair (&map:to-list xs) $ fn (key value) (fn-type $ Fn String Number (-> Number)) value",
      "(List Number)",
      "(:open :reflect)",
    ),
    (
      "map-pair-wrong-key-type",
      "(Map Tag Number)",
      "&list:map-pair (&map:to-list xs) $ fn (key value) (+ key 1)",
      "(List Number)",
      "",
    ),
    (
      "filter-pair-non-bool-callback",
      "(Map String Number)",
      "&list:filter-pair (&map:to-list xs) $ fn (key value) 1",
      "(List (Tuple String Number))",
      "",
    ),
    (
      "filter-pair-wrong-key-type",
      "(Map Tag Number)",
      "&list:filter-pair (&map:to-list xs) $ fn (key value) (> key 1)",
      "(List (Tuple Tag Number))",
      "",
    ),
    (
      "filter-pair-list-non-bool-callback",
      "(List (List Number))",
      "&list:filter-pair xs $ fn (key value) |yes",
      "(List (List Number))",
      "",
    ),
    (
      "filter-pair-tuple-non-bool-callback",
      "(List (Tuple Tag Number))",
      "&list:filter-pair xs $ fn (key value) value",
      "(List (Tuple Tag Number))",
      "",
    ),
    (
      "map-pair-non-pair-list",
      "(List Number)",
      "&list:map-pair xs $ fn (key value) (+ key value)",
      "(List Number)",
      "",
    ),
    (
      "filter-pair-non-pair-list",
      "(List Number)",
      "&list:filter-pair xs $ fn (key value) (> value 0)",
      "(List Number)",
      "",
    ),
    (
      "wrong-decision",
      "(Map String Number)",
      "filter-map-kv xs $ fn (key value) true",
      "(Map String Number)",
      "",
    ),
    (
      "wrong-predicate",
      "(Map String Number)",
      "xs .filter-kv $ fn (key value) 1",
      "(Map String Number)",
      "",
    ),
    (
      "rigid-key",
      "(Map K V)",
      "map-list-kv xs $ fn (key value) (fn-type $ Fn String V (-> V)) value",
      "(List V)",
      "(:generics K V)",
    ),
    (
      "rigid-result",
      "(Map K V)",
      "map-list-kv xs $ fn (key value) key",
      "(List U)",
      "(:generics K V U)",
    ),
  ] {
    let mut doc = count_base.clone();
    set_edn_def(
      &mut doc,
      "fix-command.main",
      "rejected-map",
      &format!("quote $ defn rejected-map (xs) ({body})"),
      false,
    );
    set_edn_schema(
      &mut doc,
      "fix-command.main",
      "rejected-map",
      &format!("quote $ Fn {input} (-> {output_type}) {generics}"),
    );
    if generics.contains(":generics") {
      let outcome = check_proof_doc(&doc, &proof_audit_all_defs_opts());
      assert!(!outcome.is_ok(), "map/{name}: expected rejection, got ok");
      let diagnostics = format_diagnostics_with_stack(&outcome);
      assert!(
        diagnostics.contains("E_CALL_ARGUMENT_UNPROVEN")
          || diagnostics.contains("E_CONCRETE_RETURN_UNPROVEN")
          || diagnostics.contains("E_FN_RETURN_UNPROVEN")
          || diagnostics.contains("E_ERASED_GENERIC_RELATION"),
        "map/{name}: missing independent generic proof diagnostic:\n{diagnostics}"
      );
    } else {
      set_edn_default_entry_fns(&mut doc, "fix-command.main/rejected-map", "fix-command.main/rejected-map");
      let outcome = check_default_edn_doc(&doc);
      assert!(!outcome.is_ok(), "map/{name}: expected rejection, got ok");
      let diagnostics = format_diagnostics_with_stack(&outcome);
      assert!(
        diagnostics.contains("E_FN_ARG_TYPE_MISMATCH")
          || diagnostics.contains("E_FN_RETURN_TYPE_MISMATCH")
          || diagnostics.contains("E_CALL_ARGUMENT_UNPROVEN")
          || diagnostics.contains("E_ERASED_GENERIC_RELATION"),
        "map/{name}: missing expected diagnostic:\n{diagnostics}"
      );
    }
  }

  // 5. `count` Countable bound rejections (6 cases)
  for (name, params, body, schema, call_arg) in [
    ("unit", "", "count &unit", "quote $ Fn (-> Number)", ""),
    ("number", "", "count 1", "quote $ Fn (-> Number)", ""),
    ("function", "", "count (fn () 1)", "quote $ Fn (-> Number)", ""),
    (
      "dynamic",
      "value",
      "count value",
      "quote $ Fn Dynamic (-> Number)",
      "(&list:nth (assert-type ([] 1) (List Dynamic)) 0)",
    ),
    (
      "unbounded-generic",
      "value",
      "count value",
      "quote $ Fn T (-> Number) (:generics T)",
      "1",
    ),
    (
      "explicit-open-inline",
      "",
      "(fn (value) (fn-type $ Fn Dynamic (-> Number) (:open :reflect)) (count value)) ([] 1 2)",
      "quote $ Fn (-> Number)",
      "",
    ),
  ] {
    let mut doc = count_base.clone();
    set_edn_def(
      &mut doc,
      "fix-command.main",
      "rejected-count",
      &format!("quote $ defn rejected-count ({params}) ({body})"),
      false,
    );
    set_edn_schema(&mut doc, "fix-command.main", "rejected-count", schema);
    set_edn_def(
      &mut doc,
      "fix-command.main",
      "main!",
      &format!("quote $ defn main! () (rejected-count {call_arg}) &unit"),
      true,
    );
    let outcome = check_proof_doc(&doc, &proof_audit_all_defs_opts());
    assert!(!outcome.is_ok(), "count/{name}: expected rejection, got ok");
    let diagnostics = format_diagnostics_with_stack(&outcome);
    assert!(
      diagnostics.contains("E_GENERIC_WHERE_BOUND_MISMATCH"),
      "count/{name}: missing E_GENERIC_WHERE_BOUND_MISMATCH:\n{diagnostics}"
    );
  }

  // 6. Fake user-defined predicates cannot narrow `Dynamic` to `Countable` (6 cases)
  for name in ["string?", "list?", "map?", "set?", "enum?", "&struct?"] {
    let mut doc = count_base.clone();
    add_edn_ns(&mut doc, "fix-command.fake");
    set_edn_def(&mut doc, "fix-command.fake", name, "quote $ fn (value) true", false);
    set_edn_schema(&mut doc, "fix-command.fake", name, "quote $ Fn Dynamic (-> Bool)");
    set_edn_def(
      &mut doc,
      "fix-command.main",
      "call-fake-ok",
      &format!("quote $ defn call-fake-ok () (assert= true (fix-command.fake/{name} 1)) &unit"),
      false,
    );
    set_edn_schema(&mut doc, "fix-command.main", "call-fake-ok", "quote $ Fn (-> Unit)");
    set_edn_default_entry_fns(&mut doc, "fix-command.main/call-fake-ok", "fix-command.main/call-fake-ok");
    let ok_outcome = check_default_edn_doc(&doc);
    assert!(
      ok_outcome.is_ok(),
      "fake-pred/{name} positive call failed:\n{}",
      format_diagnostics_with_stack(&ok_outcome)
    );

    set_edn_def(
      &mut doc,
      "fix-command.main",
      "rejected-predicate",
      &format!("quote $ defn rejected-predicate (value) (if (fix-command.fake/{name} value) (count value) 0)"),
      false,
    );
    set_edn_schema(&mut doc, "fix-command.main", "rejected-predicate", "quote $ Fn Dynamic (-> Number)");
    set_edn_def(
      &mut doc,
      "fix-command.main",
      "main!",
      "quote $ defn main! () (rejected-predicate 1) &unit",
      true,
    );
    set_edn_default_entry_fns(&mut doc, "fix-command.main/main!", "fix-command.main/main!");
    let rejected = check_default_edn_doc(&doc);
    assert!(!rejected.is_ok(), "fake-pred/{name}: expected rejection, got ok");
    let diagnostics = format_diagnostics_with_stack(&rejected);
    assert!(
      diagnostics.contains("E_GENERIC_WHERE_BOUND_MISMATCH"),
      "fake-pred/{name}: missing E_GENERIC_WHERE_BOUND_MISMATCH:\n{diagnostics}"
    );
  }
}

fn find_body_leaf_coords(code: &Cirru, needle: &str) -> Vec<Vec<u16>> {
  fn walk(node: &Cirru, needle: &str, path: &mut Vec<u16>, out: &mut Vec<Vec<u16>>) {
    match node {
      Cirru::Leaf(s) if s.as_ref() == needle => out.push(path.clone()),
      Cirru::List(items) => {
        for (i, item) in items.iter().enumerate() {
          path.push(i as u16);
          walk(item, needle, path, out);
          path.pop();
        }
      }
      _ => {}
    }
  }
  let mut out = Vec::new();
  if let Cirru::List(items) = code {
    for (i, item) in items.iter().enumerate().skip(3) {
      let mut path = vec![i as u16];
      walk(item, needle, &mut path, &mut out);
    }
  }
  out
}

fn assert_no_internal_binder_leak(label: &str, diagnostics: &str) {
  assert!(
    !diagnostics.contains("#lexical:") && !diagnostics.contains("#call-type:"),
    "{label}: internal binder identities must not leak:\n{diagnostics}"
  );
}

#[test]
fn part1_fold_callback_and_generic_struct_rejections() {
  // 1. `.foldl` callback context rejections (2 cases)
  for (label, source, expected) in [
    (
      "foldl-wrong-input",
      ".foldl ([] ([] 1 2) ([] 3 4)) 0\n  fn (acc pair)\n    &+ acc pair",
      "E_FN_ARG_TYPE_MISMATCH",
    ),
    (
      "foldl-wrong-return",
      ".foldl ([] 1 2) 0\n  fn (acc item)\n    str acc item",
      "E_FN_RETURN_TYPE_MISMATCH",
    ),
  ] {
    let outcome = check_snippet(source);
    assert!(!outcome.is_ok(), "{label}: expected rejection, got ok");
    let diagnostics = format_diagnostics_with_stack(&outcome);
    assert!(
      diagnostics.contains(expected),
      "{label}: expected `{expected}`, got:\n{diagnostics}"
    );
  }

  let add_base = load_edn_file("calcit/add.cirru");

  // 2. Rigid fold callback binder rejections across all 4 call forms (4 cases, #2121/#1553)
  for (form, call) in [
    ("prefix", "foldl xs seed"),
    ("method", ".foldl xs seed"),
    ("postfix", "xs .foldl seed"),
    ("threaded", "-> xs $ .foldl seed"),
  ] {
    let mut doc = add_base.clone();
    let bad_def = format!("bad-{form}");
    let run_def = format!("run-{form}");
    set_edn_def(
      &mut doc,
      "app.main",
      &bad_def,
      &format!("quote $ defn {bad_def} (xs seed)\n  {call} $ fn (acc item)\n    , item"),
      false,
    );
    set_edn_schema(
      &mut doc,
      "app.main",
      &bad_def,
      "quote $ Fn (List Elem) Acc (-> Acc) (:generics Elem Acc)",
    );
    set_edn_def(
      &mut doc,
      "app.main",
      &run_def,
      &format!("quote $ defn {run_def} ()\n  {bad_def} ([] 1 2) |seed"),
      false,
    );
    set_edn_schema(&mut doc, "app.main", &run_def, "quote $ Fn (-> String)");
    let entry = format!("app.main/{run_def}");
    set_edn_default_entry_fns(&mut doc, &entry, &entry);
    let outcome = check_default_edn_doc(&doc);
    assert!(!outcome.is_ok(), "rigid-fold/{form}: expected rejection, got ok");
    let diagnostics = format_diagnostics_with_stack(&outcome);
    assert!(
      diagnostics.contains("E_ERASED_GENERIC_RELATION"),
      "rigid-fold/{form}: missing E_ERASED_GENERIC_RELATION:\n{diagnostics}"
    );
    assert!(
      diagnostics.contains(&format!("app.main/{bad_def}")),
      "rigid-fold/{form}: missing source owner app.main/{bad_def}:\n{diagnostics}"
    );
    assert_no_internal_binder_leak(&format!("rigid-fold/{form}"), &diagnostics);
  }

  // 3. Real core caller copies `&fn:map`, `&fn:bind`, `&fn:apply`: positive + 3 negative variants each (12 cases, #2319)
  let core_doc = load_edn_file("crates/calcit-core/cirru/calcit-core.cirru");
  for (core_name, copy_name) in [
    ("&fn:map", "fn-map-copy"),
    ("&fn:bind", "fn-bind-copy"),
    ("&fn:apply", "fn-apply-copy"),
  ] {
    let (mut code, schema) = get_edn_def_entry_cirru(&core_doc, "calcit.core", core_name);
    if let Cirru::List(ref mut items) = code {
      items[1] = Cirru::leaf(copy_name);
    }

    let mut pos_doc = add_base.clone();
    set_edn_def_cirru(&mut pos_doc, "app.main", copy_name, code.clone(), false);
    set_edn_schema_cirru(&mut pos_doc, "app.main", copy_name, schema.clone());
    set_edn_def(&mut pos_doc, "app.main", "main!", "quote $ defn main! () &unit", true);
    set_edn_schema(&mut pos_doc, "app.main", "main!", "quote $ Fn (-> Unit)");
    set_edn_default_entry_fns(&mut pos_doc, "app.main/main!", "app.main/main!");

    let pos_outcome = check_proof_doc(&pos_doc, &proof_audit_all_defs_opts());
    assert!(
      pos_outcome.is_ok(),
      "{core_name} positive copy failed:\n{}",
      format_diagnostics_with_stack(&pos_outcome)
    );

    for variant in ["wrong-input", "wrong-output", "opaque-function"] {
      let mut bad_code = code.clone();
      let mut bad_schema = schema.clone();
      let Cirru::List(ref mut def_items) = bad_code else {
        panic!("{core_name} code must be a list");
      };
      let Cirru::List(ref mut fn_items) = def_items[3] else {
        panic!("{core_name} body must be an inner fn");
      };
      assert_eq!(
        fn_items[2],
        parse_quoted_cirru("quote $ fn-type $ Fn A (-> C)"),
        "{core_name}: unexpected body hint shape"
      );
      match variant {
        "wrong-input" => {
          let Cirru::List(ref mut hint_items) = fn_items[2] else {
            unreachable!()
          };
          let Cirru::List(ref mut fn_sig) = hint_items[1] else {
            unreachable!()
          };
          fn_sig[1] = Cirru::leaf("B");
        }
        "wrong-output" => {
          fn_items[3] = Cirru::leaf("|not-a-generic");
        }
        "opaque-function" => {
          def_items[2] = Cirru::List(vec![Cirru::leaf("h")]);
          def_items[3] = Cirru::leaf("h");
          bad_schema = parse_quoted_cirru("quote $ Fn AnyFn (-> $ Fn A (-> C)) (:generics A C) (:open :reflect)");
        }
        _ => unreachable!(),
      }

      let mut neg_doc = pos_doc.clone();
      set_edn_def_cirru(&mut neg_doc, "app.main", copy_name, bad_code, true);
      set_edn_schema_cirru(&mut neg_doc, "app.main", copy_name, bad_schema);

      // Default --check-only --all-defs path
      let all_outcome = check_all_defs_edn_doc(&neg_doc);
      assert!(!all_outcome.is_ok(), "{copy_name}/{variant} all-defs: expected rejection");
      let all_diag = format_diagnostics_with_stack(&all_outcome);
      let expected_all = if variant == "opaque-function" {
        "E_FN_RETURN_UNPROVEN"
      } else {
        "E_ERASED_GENERIC_RELATION"
      };
      assert!(
        all_diag.contains(expected_all),
        "{copy_name}/{variant} all-defs: expected `{expected_all}`, got:\n{all_diag}"
      );

      // Independent proof-audit path (matching fix --rule concrete-return-proof-v1 / --workflow strict)
      let mut proof_doc = neg_doc.clone();
      let target_entry = format!("app.main/{copy_name}");
      set_edn_default_entry_fns(&mut proof_doc, &target_entry, &target_entry);
      let proof_outcome = check_proof_doc(&proof_doc, &proof_audit_opts());
      assert!(!proof_outcome.is_ok(), "{copy_name}/{variant} proof: expected rejection");
      let proof_diag = format_diagnostics_with_stack(&proof_outcome);
      let expected_proof = match variant {
        "opaque-function" => "E_FN_RETURN_UNPROVEN",
        "wrong-input" => "E_CALL_ARGUMENT_UNPROVEN",
        _ => "E_ERASED_GENERIC_RELATION",
      };
      assert!(
        proof_diag.contains(expected_proof) || (variant == "wrong-input" && proof_diag.contains("E_ERASED_GENERIC_RELATION")),
        "{copy_name}/{variant} proof: expected `{expected_proof}`, got:\n{proof_diag}"
      );
    }
  }

  // 4. Contextual map output & empty loop accumulator rejections (5 cases, #2121)
  let mut mapper_base = add_base;
  set_edn_def(&mut mapper_base, "app.main", "main!", "quote $ defn main! () &unit", true);
  set_edn_schema(&mut mapper_base, "app.main", "main!", "quote $ Fn (-> Unit)");
  set_edn_default_entry_fns(&mut mapper_base, "app.main/main!", "app.main/main!");

  for (name, params, generics, types, returned, body) in [
    (
      "wrong-output-owner",
      "xs f",
      "T U",
      "(List T) (Fn T (-> U))",
      "T",
      ".map xs $ fn (value) $ f value",
    ),
    ("concrete-output", "xs", "T", "(List T)", "T", "map xs $ fn (_value) |not-a-generic"),
    (
      "open-output",
      "xs f",
      "T MapOutput",
      "(List T) (Fn T (-> Dynamic))",
      "MapOutput",
      "map xs $ fn (value) $ f value",
    ),
    (
      "loop-concrete-member",
      "x",
      "T",
      "T",
      "T",
      "loop ((i 0) (acc ([]))) $ if (>= i 3) acc $ recur (inc i) (&list:append acc |x)",
    ),
    (
      "loop-mixed-member",
      "x",
      "T",
      "T",
      "T",
      "loop ((i 0) (acc ([]))) $ if (>= i 3) acc $ recur (inc i) (&list:append (&list:append acc x) 1)",
    ),
  ] {
    let mut doc = mapper_base.clone();
    set_edn_def(
      &mut doc,
      "app.main",
      name,
      &format!("quote $ defn {name} ({params})\n  {body}"),
      false,
    );
    set_edn_schema(
      &mut doc,
      "app.main",
      name,
      &format!("quote $ Fn {types} (-> (List {returned})) (:generics {generics})"),
    );
    let outcome = check_proof_doc(&doc, &proof_audit_all_defs_opts());
    assert!(!outcome.is_ok(), "mapper/{name}: expected rejection, got ok");
    let diagnostics = format_diagnostics_with_stack(&outcome);
    assert!(
      diagnostics.contains("E_ERASED_GENERIC_RELATION"),
      "mapper/{name}: missing E_ERASED_GENERIC_RELATION:\n{diagnostics}"
    );
  }

  // 5. Generic struct literal empty-field proof (4 cases: 1 accepted, 3 rejected)
  set_edn_def(
    &mut mapper_base,
    "app.main",
    "FieldBox",
    "quote $ defstruct FieldBox ([] T S) (:items (List T)) (:seed S)",
    false,
  );
  set_edn_schema(&mut mapper_base, "app.main", "FieldBox", "quote StructDef");
  for (name, items, seed, accepted) in [
    ("empty-field-box", "[]", "seed", true),
    ("number-field-box", "[] 1", "seed", false),
    ("map-field-box", "{}", "seed", false),
    ("string-seed-box", "[]", "|seed", false),
  ] {
    let mut doc = mapper_base.clone();
    set_edn_def(
      &mut doc,
      "app.main",
      name,
      &format!("quote $ defn {name} (seed)\n  FieldBox :items ({items}) :seed {seed}"),
      false,
    );
    set_edn_schema(
      &mut doc,
      "app.main",
      name,
      "quote $ Fn S (-> $ app.main/FieldBox T S) (:generics T S)",
    );
    let outcome = check_proof_doc(&doc, &proof_audit_all_defs_opts());
    if accepted {
      assert!(
        outcome.is_ok(),
        "field-box/{name}: expected pass, got:\n{}",
        format_diagnostics_with_stack(&outcome)
      );
    } else {
      assert!(!outcome.is_ok(), "field-box/{name}: expected rejection, got ok");
      let diagnostics = format_diagnostics_with_stack(&outcome);
      assert!(
        diagnostics.contains("E_ERASED_GENERIC_RELATION") || diagnostics.contains("cannot borrow a contradictory producer contract"),
        "field-box/{name}: missing expected diagnostic:\n{diagnostics}"
      );
    }
  }
}

#[test]
fn part2_factory_nominal_shadow_and_sliceable_rejections() {
  // 1. Factory return-only result context negatives (7 cases, #2414, CALCIT_PROOF_AUDIT=1)
  let mut factory_base = load_edn_file("calcit/test-types-inference.cirru");
  let factory_ns = "test-types-inference.main";
  set_edn_def(
    &mut factory_base,
    factory_ns,
    "open-field-box",
    "quote $ defn open-field-box (items) (EmptyFieldBox :items items :seed |seed)",
    false,
  );
  set_edn_schema(
    &mut factory_base,
    factory_ns,
    "open-field-box",
    "quote $ Fn (List Dynamic) (-> $ test-types-inference.main/EmptyFieldBox Dynamic String) (:open :reflect)",
  );
  set_edn_def(
    &mut factory_base,
    factory_ns,
    "callback-field-box",
    "quote $ defn callback-field-box (producer) (EmptyFieldBox :items ([] (producer)) :seed |seed)",
    false,
  );
  set_edn_schema(
    &mut factory_base,
    factory_ns,
    "callback-field-box",
    "quote $ Fn (Fn (-> T)) (-> $ test-types-inference.main/EmptyFieldBox T String) (:generics T)",
  );
  set_edn_def(
    &mut factory_base,
    factory_ns,
    "return-identity",
    "quote $ defn return-identity (value) value",
    false,
  );
  set_edn_schema(
    &mut factory_base,
    factory_ns,
    "return-identity",
    "quote $ Fn T (-> T) (:generics T)",
  );

  let factory_cases: &[(&str, &str, bool, &str, &str)] = &[
    (
      "real-dynamic",
      "assert-type (open-field-box ([] |wrong)) (test-types-inference.main/EmptyFieldBox Number String)",
      false,
      "E_ASSERT_TYPE_UNPROVEN",
      "EmptyFieldBox<:number, :string>",
    ),
    (
      "known-store",
      "assert-type (empty-field-box |seed) (test-types-inference.main/EmptyFieldBox Number Number)",
      false,
      "E_ASSERT_TYPE_MISMATCH",
      "EmptyFieldBox<:number, :number>",
    ),
    (
      "callback-result",
      "assert-type (callback-field-box (fn () 1)) (test-types-inference.main/EmptyFieldBox Bool String)",
      false,
      "E_ASSERT_TYPE_MISMATCH",
      "EmptyFieldBox<:bool, :string>",
    ),
    (
      "existing-alias",
      "let ((box (empty-field-box |seed))) (assert-type box (test-types-inference.main/EmptyFieldBox Number String)) (assert-type box (test-types-inference.main/EmptyFieldBox String String))",
      false,
      "E_ASSERT_TYPE_MISMATCH",
      "EmptyFieldBox<:string, :string>",
    ),
    (
      "changed-alias",
      "assert-type (let ((box (empty-field-box |seed))) (calcit.js/set! box (open-field-box ([] |wrong))) box) (test-types-inference.main/EmptyFieldBox Number String)",
      true,
      "E_ASSERT_TYPE_UNPROVEN",
      "EmptyFieldBox<:number, :string>",
    ),
    (
      "changed-literal-alias",
      "assert-type (let ((box (EmptyFieldBox :items ([]) :seed |seed))) (calcit.js/set! box (open-field-box ([] |wrong))) box) (test-types-inference.main/EmptyFieldBox Number String)",
      true,
      "E_ASSERT_TYPE_UNPROVEN",
      "EmptyFieldBox<:number, :string>",
    ),
    ("caller-binder", "return-as-caller |caller", false, "E_ERASED_GENERIC_RELATION", ""),
  ];

  for (name, form, js_ffi, expected_code, expected_type) in factory_cases {
    let mut doc = factory_base.clone();
    if *name == "caller-binder" {
      set_edn_def(
        &mut doc,
        factory_ns,
        "return-as-caller",
        "quote $ defn return-as-caller (value) (return-identity 1)",
        false,
      );
      set_edn_schema(&mut doc, factory_ns, "return-as-caller", "quote $ Fn T (-> T) (:generics T)");
    }
    let probe = format!("return-only-{name}-probe!");
    set_edn_def(
      &mut doc,
      factory_ns,
      &probe,
      &format!("quote $ defn {probe} () ({form}) &unit"),
      false,
    );
    let schema = if *js_ffi {
      "quote $ Fn (-> Unit) (:features :js-ffi)"
    } else {
      "quote $ Fn (-> Unit)"
    };
    set_edn_schema(&mut doc, factory_ns, &probe, schema);
    let entry = format!("{factory_ns}/{probe}");
    set_edn_default_entry_fns(&mut doc, &entry, &entry);
    set_edn_default_entry_mode(&mut doc, "js");

    // Mirror `strict_check.rs::run_graph_pass`: run the ordinary check first so
    // ordinary type mismatches (e.g. `existing-alias`) preserve their own diagnostics,
    // and run `with_assertion_proof` when the ordinary pass does not reject with the
    // mismatch or when independent proof audit is required.
    let outcome = if *name == "existing-alias" {
      check_proof_doc(&doc, &CheckOptions::new().with_proof_audit(true))
    } else {
      check_proof_doc(&doc, &proof_audit_opts())
    };
    assert!(!outcome.is_ok(), "factory/{name}: expected rejection, got ok");
    let diagnostics = format_diagnostics_with_stack(&outcome);
    assert!(
      diagnostics.contains(expected_code),
      "factory/{name}: missing `{expected_code}`:\n{diagnostics}"
    );
    if !expected_type.is_empty() {
      assert!(
        diagnostics.contains(expected_type),
        "factory/{name}: missing expected type `{expected_type}`:\n{diagnostics}"
      );
    }
    let marker = if *name == "caller-binder" {
      format!("{factory_ns}/return-as-caller")
    } else {
      entry
    };
    assert!(
      diagnostics.contains(&marker),
      "factory/{name}: missing probe location `{marker}`:\n{diagnostics}"
    );
  }

  // 2. Recursive nominal namespace separation, shadowed local type aliases, and distinct local structs (4 cases, #2121)
  let add_base = load_edn_file("calcit/add.cirru");
  let mut nominal_base = add_base.clone();
  add_edn_ns(&mut nominal_base, "app.declared");
  add_edn_import(&mut nominal_base, "app.main", "quote $ app.declared :as declared");
  set_edn_def(
    &mut nominal_base,
    "app.declared",
    "Payload",
    "quote $ defstruct Payload (:value Number)",
    false,
  );
  set_edn_def(
    &mut nominal_base,
    "app.main",
    "Payload",
    "quote $ defstruct Payload (:value Number)",
    false,
  );
  set_edn_def(
    &mut nominal_base,
    "app.declared",
    "Envelope",
    "quote $ defenum Envelope (:record Payload)",
    false,
  );
  set_edn_default_entry_fns(&mut nominal_base, "app.main/main!", "app.main/main!");

  {
    let mut doc = nominal_base.clone();
    set_edn_def(
      &mut doc,
      "app.main",
      "main!",
      "quote $ defn main! ()\n  declared/Envelope :record $ Payload :value 7",
      true,
    );
    set_edn_schema(&mut doc, "app.main", "main!", "quote $ Fn (-> app.declared/Envelope)");
    let outcome = check_proof_doc(&doc, &proof_audit_all_defs_opts());
    assert!(!outcome.is_ok(), "same-spelled caller type must be rejected");
    let diagnostics = format_diagnostics_with_stack(&outcome);
    assert!(
      diagnostics.contains("app.declared/Payload"),
      "same-spelled caller type: missing app.declared/Payload:\n{diagnostics}"
    );
  }

  for type_name in ["'Payload", "Payload"] {
    let mut doc = nominal_base.clone();
    set_edn_def(
      &mut doc,
      "app.main",
      "main!",
      &format!(
        "quote $ defn main! ()\n  let\n      Payload declared/Payload\n      read $ fn (Payload)\n        fn-type $ Fn String (-> Unit)\n        let\n            record $ app.main/Payload :value 7\n          assert-type record {type_name}\n          , &unit\n    read |caller"
      ),
      true,
    );
    set_edn_schema(&mut doc, "app.main", "main!", "quote $ Fn (-> Unit)");
    let outcome = check_proof_doc(&doc, &proof_audit_all_defs_opts());
    assert!(!outcome.is_ok(), "shadowed {type_name}: expected rejection");
    let diagnostics = format_diagnostics_with_stack(&outcome);
    assert!(
      diagnostics.contains("E_ASSERT_TYPE_MISMATCH") && diagnostics.contains("app.main/main!"),
      "shadowed {type_name}: missing E_ASSERT_TYPE_MISMATCH or location:\n{diagnostics}"
    );
  }

  {
    let mut doc = nominal_base.clone();
    set_edn_def(
      &mut doc,
      "app.main",
      "main!",
      "quote $ defn main! () $ let\n    Payload $ defstruct LocalPayload $ :value Number\n    Other $ defstruct LocalPayload $ :value Number\n    read $ fn (record)\n      fn-type $ Fn Payload (-> Number)\n      :value record\n  read $ Other :value 7",
      true,
    );
    set_edn_schema(&mut doc, "app.main", "main!", "quote $ Fn (-> Number)");
    let outcome = check_proof_doc(&doc, &proof_audit_opts());
    assert!(!outcome.is_ok(), "distinct local struct definitions: expected rejection");
    let diagnostics = format_diagnostics_with_stack(&outcome);
    assert!(
      diagnostics.contains("E_CALL_ARGUMENT_UNPROVEN") && diagnostics.contains("app.main/main!"),
      "distinct local struct definitions: missing E_CALL_ARGUMENT_UNPROVEN or location:\n{diagnostics}"
    );
  }

  // 3. Sliceable trait method contract rejections (7 cases, #2213)
  for (label, expression, is_arity) in [
    ("bare-number", "slice |abcd 0 2", false),
    ("wrong-option", "slice |abcd 0 (Option :some |bad)", false),
    ("wrong-method-option", ".slice |abcd 0 (Option :some |bad)", false),
    (
      "wrong-trait-option",
      "&trait-call Sliceable :slice |abcd 0 (Option :some |bad)",
      false,
    ),
    ("missing-trait-start", "&trait-call Sliceable :slice |abcd", true),
    ("extra-trait-end", "&trait-call Sliceable :slice |abcd 0 (Option :some 2) 3", true),
    (
      "wrong-function-reference",
      "let ((forward slice)) (forward |abcd 0 (Option :some |bad))",
      false,
    ),
  ] {
    let mut doc = add_base.clone();
    set_edn_def(
      &mut doc,
      "app.main",
      "main!",
      &format!("quote $ defn main! ()\n  {expression}\n  , &unit"),
      true,
    );
    set_edn_schema(&mut doc, "app.main", "main!", "quote $ Fn (-> Unit)");
    set_edn_default_entry_fns(&mut doc, "app.main/main!", "app.main/main!");
    let outcome = check_proof_doc(&doc, &proof_audit_all_defs_opts());
    assert!(!outcome.is_ok(), "sliceable/{label}: expected rejection, got ok");
    let diagnostics = format_diagnostics_with_stack(&outcome);
    let ok = if is_arity {
      diagnostics.contains("E_ARITY") || (diagnostics.contains("&trait-call method expects") && diagnostics.contains("arguments"))
    } else {
      diagnostics.contains("E_CALL_ARGUMENT_MISMATCH")
        || diagnostics.contains("E_CALL_ARGUMENT_UNPROVEN")
        || diagnostics.contains("E_LOCAL_FN_ARG_TYPE_MISMATCH")
        || diagnostics.contains("E_FN_ARG_TYPE_MISMATCH")
        || diagnostics.contains("E_PROC_ARG_TYPE_MISMATCH")
        || diagnostics.contains("E_METHOD_ARG_TYPE_MISMATCH")
    };
    assert!(
      ok && diagnostics.contains("app.main/main!"),
      "sliceable/{label}: missing expected diagnostic or location:\n{diagnostics}"
    );
  }
}

#[test]
fn part3_lexical_binder_bounded_and_trait_descriptor_rejections() {
  let add_base = load_edn_file("calcit/add.cirru");

  // 1. Inner quantifier vs outer capture rejections with exact AST coord checks (14 cases, #2190)
  let lexical_cases: &[(&str, bool, bool, Option<&str>, bool)] = &[
    ("T", false, false, None, false),
    ("U", false, false, None, false),
    ("T", true, false, None, false),
    ("U", true, false, None, false),
    ("T", false, true, None, false),
    ("U", false, true, None, false),
    ("T", true, false, Some("C"), false),
    ("U", true, false, Some("C"), false),
    ("T", true, true, Some("C"), false),
    ("U", true, true, Some("C"), false),
    ("T", false, false, None, true),
    ("U", false, false, None, true),
    ("T", true, false, None, true),
    ("U", true, false, Some("C"), true),
  ];

  for (inner, body_hint, nested_capture, code_entry_generic, via_macro) in lexical_cases {
    let mut doc = add_base.clone();
    if *via_macro {
      set_edn_def(
        &mut doc,
        "app.main",
        "make-callback",
        &format!(
          "quote $ defmacro make-callback (captured)\n  quasiquote $ fn (other)\n    fn-type $ Fn {inner} (-> {inner}) (:generics {inner})\n    , ~captured"
        ),
        false,
      );
    }
    let contract = "Fn T (-> Number) (:generics T)";
    let returned = if *nested_capture {
      format!(
        "        let\n            capture $ fn ()\n              fn-type $ Fn (-> {inner})\n              , value\n          capture"
      )
    } else {
      "        , value".to_owned()
    };
    let callback = if *via_macro {
      "make-callback value".to_owned()
    } else {
      format!("fn (other)\n        fn-type $ Fn {inner} (-> {inner}) (:generics {inner})\n{returned}")
    };
    let hint_line = if *body_hint {
      format!("  fn-type $ {contract}\n")
    } else {
      String::new()
    };
    let producer_code_str =
      format!("quote $ defn producer (value)\n{hint_line}  let\n      callback $ {callback}\n    &+ (callback 1) 1");
    let producer_cirru = parse_quoted_cirru(&producer_code_str);
    let coords = find_body_leaf_coords(&producer_cirru, "value");
    assert_eq!(coords.len(), 1, "expected unique return leaf `value`, found {coords:?}");
    let expected_coord = &coords[0];

    set_edn_def_cirru(&mut doc, "app.main", "producer", producer_cirru, false);
    if !*body_hint || code_entry_generic.is_some() {
      let owner = code_entry_generic.unwrap_or("T");
      set_edn_schema(
        &mut doc,
        "app.main",
        "producer",
        &format!("quote $ Fn {owner} (-> Number) (:generics {owner})"),
      );
    }
    set_edn_def(&mut doc, "app.main", "main!", "quote $ defn main! () (producer |outer)", true);
    set_edn_schema(&mut doc, "app.main", "main!", "quote $ Fn (-> Number)");
    set_edn_default_entry_fns(&mut doc, "app.main/main!", "app.main/main!");

    let label = format!("lexical/{inner}/{body_hint}/{nested_capture}/{code_entry_generic:?}/{via_macro}");
    let outcome = check_proof_doc(&doc, &proof_audit_all_defs_opts());
    assert!(!outcome.is_ok(), "{label}: expected rejection, got ok");
    let diagnostics = format_diagnostics_with_stack(&outcome);
    assert!(
      diagnostics.contains("E_ERASED_GENERIC_RELATION"),
      "{label}: missing E_ERASED_GENERIC_RELATION:\n{diagnostics}"
    );
    assert_no_internal_binder_leak(&label, &diagnostics);

    let erased_locs: Vec<_> = outcome
      .warnings
      .iter()
      .chain(outcome.blocking_advisories.iter())
      .filter(|w| w.code() == Some("E_ERASED_GENERIC_RELATION"))
      .map(|w| w.location())
      .chain(
        outcome
          .error
          .iter()
          .filter(|e| e.code.as_deref() == Some("E_ERASED_GENERIC_RELATION"))
          .filter_map(|e| e.location.as_deref()),
      )
      .collect();
    assert!(
      !erased_locs.is_empty(),
      "{label}: missing E_ERASED_GENERIC_RELATION location:\n{diagnostics}"
    );
    for loc in erased_locs {
      assert_eq!(loc.ns.as_ref(), "app.main", "{label}: wrong ns");
      assert_eq!(loc.def.as_ref(), "producer", "{label}: wrong def");
      assert_eq!(
        loc.coord.as_slice(),
        expected_coord.as_slice(),
        "{label}: rejection must belong to captured return leaf coordinate"
      );
    }
  }

  // 2. Universal return & bounded capability rejections (23 cases)
  let sliceable_unit = "quote $ Fn T (-> Unit) (:generics T) (:where $ T Sliceable)";
  let plain_unit = "quote $ Fn String (-> Unit)";

  struct ReturnBoundCase {
    label: &'static str,
    source: String,
    schema: Option<&'static str>,
    expected_codes: &'static [&'static str],
  }

  let mut cases: Vec<ReturnBoundCase> = vec![
    ("direct-number", "T", false, ", 1", "T", false, true, &["E_ERASED_GENERIC_RELATION"][..]),
    ("nested-number", "U", true, ", 1", "U", false, true, &["E_ERASED_GENERIC_RELATION"][..]),
    ("direct-list", "U", false, "[] 1", "(List U)", false, true, &["E_ERASED_GENERIC_RELATION"][..]),
    ("nested-mixed-branch", "T", true, "if (&= value value) 1 value", "T", false, true, &["E_FN_RETURN_UNPROVEN"][..]),
    ("nested-open-payload", "T", true, ", raw", "T", true, true, &["E_ERASED_GENERIC_RELATION"][..]),
    ("direct-missing-input", "T", false, ", value", "T", false, false, &["E_FN_RETURN_UNPROVEN"][..]),
  ]
  .into_iter()
  .map(|(label, inner, nested, returned, return_type, extra, declared_args, expected_codes)| {
    let contract = if declared_args {
      format!(
        "fn-type $ Fn {inner}{} (-> {return_type}) (:generics {inner})",
        if extra { " Dynamic" } else { "" }
      )
    } else {
      format!("fn-type $ {{}} (:return '{return_type}) (:generics $ [] '{inner})")
    };
    let source = if nested {
      format!(
        "defn producer (input)\n  let\n      callback $ fn (value{})\n        {contract}\n        {returned}\n    callback input{}\n    , &unit",
        if extra { " raw" } else { "" },
        if extra { " 1" } else { "" }
      )
    } else {
      format!("defn producer (value)\n  {contract}\n  {returned}")
    };
    ReturnBoundCase {
      label,
      source,
      schema: if nested { Some(plain_unit) } else { None },
      expected_codes,
    }
  })
  .collect();

  cases.extend([
    ReturnBoundCase {
      label: "empty-requires-caller-capability",
      source: "defn producer (value)\n  .empty value".to_owned(),
      schema: Some("quote $ Fn T (-> T) (:generics T)"),
      expected_codes: &["E_DYNAMIC_METHOD_DISPATCH"],
    },
    ReturnBoundCase {
      label: "empty-cannot-manufacture-receiver-identity",
      source: "defn producer (value)\n  empty $ [] 1".to_owned(),
      schema: Some("quote $ Fn T (-> T) (:generics T) (:where $ T Emptyable)"),
      expected_codes: &["E_ERASED_GENERIC_RELATION"],
    },
    ReturnBoundCase {
      label: "shortcut-cannot-specialize-caller",
      source: "defn producer (value)\n  assert-type (Option :some 1) Dynamic".to_owned(),
      schema: Some("quote $ Fn T (-> $ Option T) (:generics T)"),
      expected_codes: &["E_FN_RETURN_UNPROVEN"],
    },
    ReturnBoundCase {
      label: "bound-missing-impl",
      source: "defn producer (input)\n  let\n      transform $ fn (value)\n        fn-type $ Fn T (-> T) (:generics T) (:where $ T Sliceable)\n        , value\n    transform 1\n    , &unit".to_owned(),
      schema: Some(plain_unit),
      expected_codes: &["E_GENERIC_WHERE_BOUND_MISMATCH"],
    },
    ReturnBoundCase {
      label: "bound-captured-T",
      source: "defn producer (value)\n  let\n      transform $ fn (other)\n        fn-type $ Fn T (-> T) (:generics T) (:where $ T Sliceable)\n        , value\n    transform |other\n    , &unit".to_owned(),
      schema: Some(sliceable_unit),
      expected_codes: &["E_ERASED_GENERIC_RELATION"],
    },
    ReturnBoundCase {
      label: "bound-captured-U",
      source: "defn producer (value)\n  let\n      transform $ fn (other)\n        fn-type $ Fn U (-> U) (:generics U) (:where $ U Sliceable)\n        , value\n    transform |other\n    , &unit".to_owned(),
      schema: Some(sliceable_unit),
      expected_codes: &["E_ERASED_GENERIC_RELATION"],
    },
    ReturnBoundCase {
      label: "bound-sibling-same-trait",
      source: "defn producer (value)\n  let\n      pick $ fn (a b)\n        fn-type $ Fn A B (-> A) (:generics A B) (:where (A ToString) (B ToString))\n        , b\n    pick value 1\n    , &unit".to_owned(),
      schema: Some(plain_unit),
      expected_codes: &["E_ERASED_GENERIC_RELATION"],
    },
    ReturnBoundCase {
      label: "bound-shadow-not-inherited",
      source: "defn producer (value)\n  let\n      transform $ fn (other)\n        fn-type $ Fn T (-> T) (:generics T)\n        .slice other 0 (Option :some 1)\n    transform value\n    , &unit".to_owned(),
      schema: Some(sliceable_unit),
      expected_codes: &["E_DYNAMIC_METHOD_DISPATCH"],
    },
    ReturnBoundCase {
      label: "bound-hof-missing-caller-capability",
      source: "defn producer (value)\n  map ([] value) $ fn (item)\n    fn-type $ Fn T (-> T) (:generics T) (:where $ T Sliceable)\n    , item\n  , &unit".to_owned(),
      schema: Some("quote $ Fn C (-> Unit) (:generics C)"),
      expected_codes: &["E_FN_ARG_TYPE_MISMATCH"],
    },
    ReturnBoundCase {
      label: "bound-missing-second-capability",
      source: "defn producer (value)\n  let\n      transform $ fn (other)\n        fn-type $ Fn U (-> U) (:generics U) (:where $ U Sliceable Debug)\n        , other\n    transform value\n    , &unit".to_owned(),
      schema: Some("quote $ Fn T (-> Unit) (:generics T) (:where $ T Debug)"),
      expected_codes: &["E_GENERIC_WHERE_BOUND_MISMATCH"],
    },
    ReturnBoundCase {
      label: "bound-explicit-call-needs-evidence",
      source: "defn producer (value)\n  &trait-call Sliceable :slice value 0 (Option :some 1)\n  , &unit".to_owned(),
      schema: Some("quote $ Fn T (-> Unit) (:generics T)"),
      expected_codes: &["E_MISSING_TRAIT_IMPL"],
    },
    ReturnBoundCase {
      label: "kind-guard-list-payload",
      source: "defn producer (x)\n  if (list? x)\n    [] |wrong\n    , x".to_owned(),
      schema: Some("quote $ Fn T (-> T) (:generics T)"),
      expected_codes: &["E_ERASED_GENERIC_RELATION", "E_FN_RETURN_UNPROVEN"],
    },
    ReturnBoundCase {
      label: "kind-guard-let-payload",
      source: "defn producer (x)\n  if (list? x)\n    let ((y $ [] |wrong)) y\n    , x".to_owned(),
      schema: Some("quote $ Fn T (-> T) (:generics T)"),
      expected_codes: &["E_ERASED_GENERIC_RELATION", "E_FN_RETURN_UNPROVEN"],
    },
    ReturnBoundCase {
      label: "kind-guard-map-payload",
      source: "defn producer (x)\n  if (map? x)\n    {} $ :a 1\n    , x".to_owned(),
      schema: Some("quote $ Fn T (-> T) (:generics T)"),
      expected_codes: &["E_ERASED_GENERIC_RELATION", "E_FN_RETURN_UNPROVEN"],
    },
    ReturnBoundCase {
      label: "kind-guard-captured-outer-binder",
      source: "defn producer (value)\n  let\n      callback $ fn ()\n        fn-type $ Fn (-> T) (:generics T)\n        if (list? value) value $ raise |no\n    callback\n    , &unit".to_owned(),
      schema: Some("quote $ Fn T (-> Unit) (:generics T)"),
      expected_codes: &["E_ERASED_GENERIC_RELATION"],
    },
    ReturnBoundCase {
      label: "rest-requires-sliceable-countable",
      source: "defn producer (value)\n  rest 1\n  , &unit".to_owned(),
      schema: Some(plain_unit),
      expected_codes: &["E_GENERIC_WHERE_BOUND_MISMATCH"],
    },
    ReturnBoundCase {
      label: "bound-capture-cannot-invent-capability",
      source: "defn producer (value)\n  let\n      transform $ fn ()\n        fn-type $ {} (:args $ []) (:return 'T) (:where $ {} ('T Sliceable))\n        .slice value 0 (Option :some 1)\n    transform\n    , &unit".to_owned(),
      schema: Some("quote $ Fn T (-> Unit) (:generics T)"),
      expected_codes: &["E_DYNAMIC_METHOD_DISPATCH"],
    },
  ]);

  for case in &cases {
    let mut doc = add_base.clone();
    set_edn_def(&mut doc, "app.main", "producer", &format!("quote $ {}", case.source), false);
    if let Some(schema) = case.schema {
      set_edn_schema(&mut doc, "app.main", "producer", schema);
    }
    set_edn_def(
      &mut doc,
      "app.main",
      "main!",
      "quote $ defn main! ()\n  producer |outer\n  , &unit",
      true,
    );
    set_edn_schema(&mut doc, "app.main", "main!", "quote $ Fn (-> Unit)");
    set_edn_default_entry_fns(&mut doc, "app.main/main!", "app.main/main!");

    let outcome = check_proof_doc(&doc, &proof_audit_all_defs_opts());
    assert!(!outcome.is_ok(), "bounded/{}: expected rejection, got ok", case.label);
    let diagnostics = format_diagnostics_with_stack(&outcome);
    assert!(
      case.expected_codes.iter().any(|code| diagnostics.contains(code)),
      "bounded/{}: expected one of {:?}, got:\n{diagnostics}",
      case.label,
      case.expected_codes
    );
    assert_no_internal_binder_leak(case.label, &diagnostics);
    let attributed_to_producer = outcome.warnings.iter().chain(outcome.blocking_advisories.iter()).any(|w| {
      w.code().is_some_and(|c| case.expected_codes.contains(&c))
        && w.location().ns.as_ref() == "app.main"
        && w.location().def.as_ref() == "producer"
    }) || outcome.error.as_ref().is_some_and(|e| {
      e.code.as_deref().is_some_and(|c| case.expected_codes.contains(&c))
        && e
          .location
          .as_ref()
          .is_some_and(|l| l.ns.as_ref() == "app.main" && l.def.as_ref() == "producer")
    });
    assert!(
      attributed_to_producer,
      "bounded/{}: must attribute rejection to app.main/producer:\n{diagnostics}",
      case.label
    );
  }

  // 3. Struct origin controls: local patterns and generic family checks cannot invent Number fields (2 cases)
  let trait_base = load_edn_file("calcit/test-traits.cirru");
  for (name, body) in [
    (
      "local-pattern",
      "let ((Pattern (defstruct Point (:x Number)))) (if (&struct:matches? value Pattern) (&+ (:x value) 1) 0)",
    ),
    (
      "generic-pattern",
      "if (&struct:matches? value test-traits.struct-left/GenericBox) (&+ (:value value) 1) 0",
    ),
  ] {
    let mut doc = trait_base.clone();
    let def_name = format!("unproven-{name}");
    set_edn_def(
      &mut doc,
      "test-traits.main",
      &def_name,
      &format!("quote $ defn {def_name} (value) ({body})"),
      false,
    );
    set_edn_schema(
      &mut doc,
      "test-traits.main",
      &def_name,
      "quote $ Fn AnyStruct (-> Number) (:open :reflect)",
    );
    let entry = format!("test-traits.main/{def_name}");
    set_edn_default_entry_fns(&mut doc, &entry, &entry);
    let outcome = check_proof_doc(&doc, &proof_audit_opts());
    assert!(!outcome.is_ok(), "struct-origin/{name}: expected rejection");
    let diagnostics = format_diagnostics_with_stack(&outcome);
    assert!(
      diagnostics.contains("E_CALL_ARGUMENT_UNPROVEN") && diagnostics.contains(&entry),
      "struct-origin/{name}: missing E_CALL_ARGUMENT_UNPROVEN or location:\n{diagnostics}"
    );
  }

  // 4. Trait descriptors cannot satisfy instance bounds (6 cases)
  for (label, expression, result_schema) in [
    ("direct", "describe Greeting", "String"),
    ("local-alias", "let ((descriptor Greeting)) (describe descriptor)", "String"),
    ("imported-alias", "describe metadata/GreetingAlias", "String"),
    ("identity", "describe $ identity Greeting", "String"),
    ("callback", "map ([] Greeting) $ fn (value)\n    describe value", "(List String)"),
    ("method", ".greeting Greeting", "String"),
  ] {
    let mut doc = add_base.clone();
    let trait_ns = if label == "imported-alias" { "app.contracts" } else { "app.main" };
    if label == "imported-alias" {
      add_edn_ns(&mut doc, trait_ns);
    }
    set_edn_def(
      &mut doc,
      trait_ns,
      "Greeting",
      "quote $ deftrait Greeting $ .greeting $ Fn Self (-> String)",
      false,
    );
    set_edn_schema(&mut doc, trait_ns, "Greeting", "quote Trait");
    set_edn_def(
      &mut doc,
      "app.main",
      "describe",
      "quote $ defn describe (value)\n  value .greeting",
      false,
    );
    set_edn_schema(
      &mut doc,
      "app.main",
      "describe",
      "quote $ Fn T (-> String) (:generics T) (:where $ T Greeting)",
    );
    set_edn_def(
      &mut doc,
      "app.main",
      "main!",
      &format!("quote $ defn main! ()\n  {expression}"),
      true,
    );
    set_edn_schema(&mut doc, "app.main", "main!", &format!("quote $ Fn (-> {result_schema})"));
    if label == "imported-alias" {
      add_edn_import(&mut doc, "app.main", "quote $ app.contracts :refer $ Greeting");
      add_edn_ns(&mut doc, "app.descriptors");
      set_edn_def(
        &mut doc,
        "app.descriptors",
        "GreetingAlias",
        "quote $ def GreetingAlias app.contracts/Greeting",
        false,
      );
      set_edn_schema(&mut doc, "app.descriptors", "GreetingAlias", "quote Trait");
      add_edn_import(&mut doc, "app.main", "quote $ app.descriptors :as metadata");
    }
    set_edn_default_entry_fns(&mut doc, "app.main/main!", "app.main/main!");

    let outcome = check_proof_doc(&doc, &proof_audit_all_defs_opts());
    assert!(!outcome.is_ok(), "trait-descriptor/{label}: expected rejection");
    let diagnostics = format_diagnostics_with_stack(&outcome);
    assert!(
      diagnostics.contains("E_GENERIC_WHERE_BOUND_MISMATCH")
        || diagnostics.contains("E_FN_ARG_TYPE_MISMATCH")
        || diagnostics.contains("E_CALL_ARGUMENT_UNPROVEN")
        || diagnostics.contains("unknown method `.greeting`"),
      "trait-descriptor/{label}: missing expected diagnostic:\n{diagnostics}"
    );
    assert!(
      diagnostics.contains("app.main/main!"),
      "trait-descriptor/{label}: missing app.main/main! location:\n{diagnostics}"
    );
    assert!(
      !diagnostics.contains("cannot resolve impls"),
      "trait-descriptor/{label}: must not leak `cannot resolve impls`:\n{diagnostics}"
    );
    assert_no_internal_binder_leak(&format!("trait-descriptor/{label}"), &diagnostics);
  }

  // 5. Checked body hint cannot override public return contract (1 case)
  {
    let mut doc = add_base;
    set_edn_def(
      &mut doc,
      "app.main",
      "public-return",
      "quote $ defn public-return (value)\n  fn-type $ Fn Number (-> String)\n  str value",
      false,
    );
    set_edn_schema(&mut doc, "app.main", "public-return", "quote $ Fn Number (-> Number)");
    set_edn_default_entry_fns(&mut doc, "app.main/public-return", "app.main/public-return");
    let outcome = check_default_edn_doc(&doc);
    assert!(!outcome.is_ok(), "public-return: expected rejection");
    let diagnostics = format_diagnostics_with_stack(&outcome);
    assert!(
      diagnostics.contains("E_SCHEMA_DEF_MISMATCH")
        && diagnostics.contains("body hint cannot prove the declared callable contract")
        && diagnostics.contains("app.main/public-return @3"),
      "public-return: missing expected diagnostic/coord:\n{diagnostics}"
    );
  }
}

#[test]
fn part4_directory_spread_and_open_ref_rejections() {
  let add_base = load_edn_file("calcit/add.cirru");

  // 1. Directory intrinsic nominal result rejections (7 cases, #2048)
  let mut dir_base = add_base.clone();
  set_edn_def(
    &mut dir_base,
    "app.main",
    "NumberPath",
    "quote $ def NumberPath $ defstruct NumberPath (:value Number)",
    false,
  );
  set_edn_schema(&mut dir_base, "app.main", "NumberPath", "quote StructDef");
  set_edn_def(
    &mut dir_base,
    "app.main",
    "DirectoryChild",
    "quote $ def DirectoryChild $ defstruct DirectoryChild (:value String)",
    false,
  );
  set_edn_schema(&mut dir_base, "app.main", "DirectoryChild", "quote StructDef");

  for (name, args, body, types, returned) in [
    (
      "wrong-element",
      "path",
      ".read-dir $ fs:path path",
      "String",
      "(List Number) String",
    ),
    ("wrong-error", "path", ".read-dir $ fs:path path", "String", "(List FsPath) Number"),
    (
      "wrong-identity",
      "path",
      "&fs-read-dir Result DirectoryChild path |read-failed",
      "String",
      "(List FsPath) String",
    ),
    (
      "wrong-proc-alias",
      "path",
      "let ((read-directory &fs-read-dir)) (read-directory Result DirectoryChild path |read-failed)",
      "String",
      "(List FsPath) String",
    ),
    (
      "opaque-definitions",
      "result child path",
      "&fs-read-dir result child path |read-failed",
      "EnumDef StructDef String",
      "(List DirectoryChild) String",
    ),
    (
      "opaque-proc-alias",
      "result child path",
      "let ((read-directory &fs-read-dir)) (read-directory result child path |read-failed)",
      "EnumDef StructDef String",
      "(List DirectoryChild) String",
    ),
    (
      "wrong-field",
      "path",
      "&fs-read-dir Result NumberPath path |read-failed",
      "String",
      "(List NumberPath) String",
    ),
  ] {
    let mut doc = dir_base.clone();
    set_edn_def(&mut doc, "app.main", name, &format!("quote $ defn {name} ({args}) ({body})"), false);
    set_edn_schema(
      &mut doc,
      "app.main",
      name,
      &format!("quote $ Fn {types} (-> (Result {returned})) (:features :io)"),
    );
    let entry = format!("app.main/{name}");
    set_edn_default_entry_fns(&mut doc, &entry, &entry);
    let outcome = check_proof_doc(&doc, &proof_audit_opts());
    assert!(!outcome.is_ok(), "directory/{name}: expected rejection");
    let diagnostics = format_diagnostics_with_stack(&outcome);
    assert!(
      diagnostics.contains("E_FN_RETURN_UNPROVEN") || diagnostics.contains("E_FN_RETURN_TYPE_MISMATCH"),
      "directory/{name}: missing expected return diagnostic:\n{diagnostics}"
    );
  }

  // 2. Non-literal JS array spread rejections (8 cases, #2114)
  let mut spread_base = add_base;
  add_edn_ns(&mut spread_base, "app.js-spread");
  for (name, params, types, body, returned, has_features) in [
    (
      "wrong-result",
      "values",
      "(List Number)",
      "calcit.js/js-array & values",
      "Number",
      true,
    ),
    (
      "invented-members",
      "values",
      "(List Number)",
      "calcit.js/js-array & values",
      "(List Number)",
      true,
    ),
    ("opaque-host", "values", "(List Number)", "js/Array.from & values", "JsObject", true),
    ("non-list", "values", "Number", "calcit.js/js-array & values", "JsObject", true),
    ("unknown-list", "values", "Dynamic", "calcit.js/js-array & values", "JsObject", true),
    (
      "shadowed",
      "js-array values",
      "(Fn (& Number) (-> Number)) (List Number)",
      "js-array & values",
      "JsObject",
      true,
    ),
    (
      "wrong-callback",
      "values",
      "(List Number)",
      "calcit.js/js-array & $ map values $ fn (n) (fn-type $ Fn Number (-> JsObject)) n",
      "JsObject",
      true,
    ),
    (
      "missing-feature",
      "values",
      "(List Number)",
      "calcit.js/js-array & values",
      "JsObject",
      false,
    ),
  ] {
    let mut doc = spread_base.clone();
    set_edn_def(
      &mut doc,
      "app.js-spread",
      name,
      &format!("quote $ defn {name} ({params}) ({body})"),
      false,
    );
    let features = if has_features { " (:features :js-ffi)" } else { "" };
    set_edn_schema(
      &mut doc,
      "app.js-spread",
      name,
      &format!("quote $ Fn {types} (-> {returned}){features}"),
    );
    if !has_features {
      set_edn_default_entry_feature_policy(&mut doc, "js-ffi", "error");
    }
    let entry = format!("app.js-spread/{name}");
    set_edn_default_entry_fns(&mut doc, &entry, &entry);
    let outcome = check_proof_doc(&doc, &proof_audit_opts());
    assert!(!outcome.is_ok(), "js-spread/{name}: expected rejection");
    let diagnostics = format_diagnostics_with_stack(&outcome);
    assert!(
      diagnostics.contains("E_FN_RETURN_UNPROVEN")
        || diagnostics.contains("E_FN_RETURN_TYPE_MISMATCH")
        || diagnostics.contains("E_FN_ARG_TYPE_MISMATCH")
        || diagnostics.contains("E_JS_FFI_FEATURE_REQUIRED")
        || diagnostics.contains("E_CALL_ARGUMENT_UNPROVEN"),
      "js-spread/{name}: missing expected diagnostic:\n{diagnostics}"
    );
  }

  // 3. Structured open Ref callback boundary (3 cases: 1 accepted, 2 rejected, #2054)
  let def_value_base = load_edn_file("tests/fixtures/def-value-schema.cirru");
  for (name, callback, rejected) in [
    ("open-ref-ignores-input", "fn (current previous) &unit", false),
    (
      "open-ref-narrow-input",
      "fn (current previous) (fn-type $ Fn Number Number (-> Unit)) &unit",
      true,
    ),
    ("open-ref-unchecked-input", "fn (current previous) (inc current) &unit", true),
  ] {
    let mut doc = def_value_base.clone();
    add_edn_ns(&mut doc, "app.open-ref-proof");
    set_edn_def(&mut doc, "app.open-ref-proof", "*wire", "quote $ defref *wire &unit", false);
    set_edn_schema(&mut doc, "app.open-ref-proof", "*wire", "quote $ Ref Dynamic");
    set_edn_def(
      &mut doc,
      "app.open-ref-proof",
      "on-change",
      "quote $ defn on-change (r f) (let ((v (deref r))) (f v v))",
      false,
    );
    set_edn_schema(
      &mut doc,
      "app.open-ref-proof",
      "on-change",
      "quote $ Fn (Ref T) (Fn T T (-> Unit)) (-> Unit) (:generics T) (:features :state)",
    );
    set_edn_def(
      &mut doc,
      "app.open-ref-proof",
      "consume",
      &format!("quote $ defn consume () (on-change *wire $ {callback}) &unit"),
      false,
    );
    set_edn_schema(&mut doc, "app.open-ref-proof", "consume", "quote $ Fn (-> Unit) (:features :state)");
    set_edn_default_entry_fns(&mut doc, "app.open-ref-proof/consume", "app.open-ref-proof/consume");

    let outcome = check_proof_doc(&doc, &proof_audit_opts());
    if rejected {
      assert!(!outcome.is_ok(), "open-ref/{name}: expected rejection");
      let diagnostics = format_diagnostics_with_stack(&outcome);
      assert!(
        diagnostics.contains("E_CALL_ARGUMENT_UNPROVEN")
          || diagnostics.contains("E_CALL_ARGUMENT_MISMATCH")
          || diagnostics.contains("E_FN_ARG_TYPE_MISMATCH")
          || diagnostics.contains("E_ERASED_GENERIC_RELATION"),
        "open-ref/{name}: missing expected diagnostic:\n{diagnostics}"
      );
    } else {
      assert!(
        outcome.is_ok(),
        "open-ref/{name}: expected pass, got:\n{}",
        format_diagnostics_with_stack(&outcome)
      );
    }
  }
}

#[test]
fn part5_def_value_sort_selector_and_callback_shape_rejections() {
  let def_value_base = load_edn_file("tests/fixtures/def-value-schema.cirru");

  // 1. Read-only rejection checks on `tests/fixtures/def-value-schema.cirru` (22 cases)
  for name in [
    "wrong-grown-map",
    "wrong-grown-list",
    "wrong-grown-set",
    "wrong-map-member",
    "open-map",
    "shadow-map",
    "rebound-map",
    "ref-invariant",
    "incompatible-generics",
  ] {
    let mut doc = def_value_base.clone();
    let entry = format!("app.empty-evidence/{name}");
    set_edn_default_entry_fns(&mut doc, &entry, &entry);
    let outcome = check_proof_doc(&doc, &proof_audit_opts());
    assert!(!outcome.is_ok(), "empty-evidence/{name}: expected rejection");
    let diagnostics = format_diagnostics_with_stack(&outcome);
    let ok = if name == "rebound-map" {
      diagnostics.contains("E_CALL_ARGUMENT_UNPROVEN")
    } else {
      diagnostics.contains("E_ASSERT_TYPE_UNPROVEN") || diagnostics.contains("E_ASSERT_TYPE_MISMATCH")
    };
    assert!(ok, "empty-evidence/{name}: missing expected diagnostic:\n{diagnostics}");
  }

  for name in [
    "wrong-typed-assignment",
    "stale-assignment",
    "stale-branch-assignment",
    "stale-let-assignment",
    "stale-match-assignment",
    "wrong-match-payload-assignment",
  ] {
    let mut doc = def_value_base.clone();
    let entry = format!("app.empty-evidence/{name}");
    set_edn_default_entry_fns(&mut doc, &entry, &entry);
    let outcome = check_proof_doc(&doc, &proof_audit_opts());
    assert!(!outcome.is_ok(), "empty-evidence-assign/{name}: expected rejection");
    let diagnostics = format_diagnostics_with_stack(&outcome);
    assert!(
      diagnostics.contains("E_CALL_ARGUMENT_UNPROVEN"),
      "empty-evidence-assign/{name}: missing E_CALL_ARGUMENT_UNPROVEN:\n{diagnostics}"
    );
  }

  for name in ["wrong-ref-write", "wrong-ref-alias"] {
    let mut doc = def_value_base.clone();
    let entry = format!("app.empty-evidence/{name}");
    set_edn_default_entry_fns(&mut doc, &entry, &entry);
    let outcome = check_default_edn_doc(&doc);
    assert!(!outcome.is_ok(), "empty-evidence-ref/{name}: expected rejection");
    let diagnostics = format_diagnostics_with_stack(&outcome);
    assert!(
      diagnostics.contains("E_FN_ARG_TYPE_MISMATCH"),
      "empty-evidence-ref/{name}: missing E_FN_ARG_TYPE_MISMATCH:\n{diagnostics}"
    );
  }

  for name in [
    "enum-claim-open",
    "enum-claim-wrong",
    "enum-specialize-caller",
    "enum-inconsistent-pair",
    "enum-open-peer",
  ] {
    let mut doc = def_value_base.clone();
    let entry = format!("app.callback-origin/{name}");
    set_edn_default_entry_fns(&mut doc, &entry, &entry);
    let outcome = check_proof_doc(&doc, &proof_audit_opts());
    assert!(!outcome.is_ok(), "callback-origin/{name}: expected rejection");
    let diagnostics = format_diagnostics_with_stack(&outcome);
    assert!(
      diagnostics.contains("E_ASSERT_TYPE_UNPROVEN")
        || diagnostics.contains("E_ASSERT_TYPE_MISMATCH")
        || diagnostics.contains("E_CALL_ARGUMENT_UNPROVEN")
        || diagnostics.contains("E_FN_ARG_TYPE_MISMATCH"),
      "callback-origin/{name}: missing expected diagnostic:\n{diagnostics}"
    );
  }

  // 2. Declared body hint input rejection (1 case)
  {
    let mut doc = def_value_base.clone();
    add_edn_ns(&mut doc, "app.update-in-proof");
    set_edn_def(
      &mut doc,
      "app.update-in-proof",
      "consume",
      "quote $ defn consume (data callback) (fn-type $ Fn Dynamic (Fn (Option Dynamic) (-> Number)) (-> Number)) $ callback $ Option :some data",
      false,
    );
    set_edn_schema(&mut doc, "app.update-in-proof", "consume", "quote Dynamic");
    set_edn_def(
      &mut doc,
      "app.update-in-proof",
      "rejected",
      "quote $ defn rejected (data path) (consume data $ fn (current) $ inc $ current.unwrap)",
      false,
    );
    set_edn_schema(
      &mut doc,
      "app.update-in-proof",
      "rejected",
      "quote $ Fn Dynamic (List Tag) (-> Dynamic)",
    );
    set_edn_default_entry_fns(&mut doc, "app.update-in-proof/rejected", "app.update-in-proof/rejected");
    let outcome = check_proof_doc(&doc, &proof_audit_opts());
    assert!(!outcome.is_ok(), "declared-body-hint-input: expected rejection");
    let diagnostics = format_diagnostics_with_stack(&outcome);
    assert!(
      diagnostics.contains("E_CALL_ARGUMENT_UNPROVEN")
        || diagnostics.contains("E_CALL_ARGUMENT_MISMATCH")
        || diagnostics.contains("E_FN_ARG_TYPE_MISMATCH")
        || diagnostics.contains("E_ERASED_GENERIC_RELATION"),
      "declared-body-hint-input: missing expected diagnostic:\n{diagnostics}"
    );
  }

  // 3. `sort-by` selector callback context rejections (6 inputs × 3 styles = 18 cases)
  let sort_inputs: &[(&str, &str, &str, &str)] = &[
    ("open-row", "(List Dynamic)", "fn (row) (option:unwrap $ &map:get row :n)", ""),
    ("open-scalar", "(List Dynamic)", "fn (row) (+ 1 row)", ""),
    ("open-scalar-named", "(List Dynamic)", "defn key-of (row) (+ 1 row)", ""),
    (
      "open-number",
      "(List (Map Tag Dynamic))",
      "fn (row) (+ 1 (option:unwrap $ &map:get row :n))",
      "",
    ),
    (
      "narrowed-selector",
      "(List (Map Tag Dynamic))",
      "fn (row) (fn-type $ Fn (Map Tag Number) (-> Number)) (option:unwrap $ &map:get row :n)",
      "",
    ),
    (
      "rigid-member",
      "(List (Map Tag T))",
      "fn (row) (+ 1 (option:unwrap $ &map:get row :n))",
      "(:generics T)",
    ),
  ];
  for (name, input, selector, generics) in sort_inputs {
    for (style, call) in [
      ("direct", "&list:sort-by rows"),
      ("postfix", "rows .sort-by"),
      ("prefix", ".sort-by rows"),
    ] {
      let mut doc = def_value_base.clone();
      set_edn_def(
        &mut doc,
        "app.sort-selector",
        "rejected",
        &format!("quote $ defn rejected (rows) ({call} $ {selector})"),
        false,
      );
      set_edn_schema(
        &mut doc,
        "app.sort-selector",
        "rejected",
        &format!("quote $ Fn {input} (-> {input}) {generics}"),
      );
      set_edn_default_entry_fns(&mut doc, "app.sort-selector/rejected", "app.sort-selector/rejected");
      let outcome = check_proof_doc(&doc, &proof_audit_opts());
      assert!(!outcome.is_ok(), "sort-selector/{name}/{style}: expected rejection");
      let diagnostics = format_diagnostics_with_stack(&outcome);
      assert!(
        diagnostics.contains("E_CALL_ARGUMENT_UNPROVEN")
          || diagnostics.contains("E_CALL_ARGUMENT_MISMATCH")
          || diagnostics.contains("E_ERASED_GENERIC_RELATION")
          || diagnostics.contains("E_FN_ARG_TYPE_MISMATCH"),
        "sort-selector/{name}/{style}: missing expected diagnostic:\n{diagnostics}"
      );
    }
  }

  // 4. Opaque selector & local selector rejections (3 styles × 2 variants = 6 cases)
  for call in ["&list:sort-by rows selector", "rows .sort-by selector", ".sort-by rows selector"] {
    let mut doc = def_value_base.clone();
    set_edn_def(
      &mut doc,
      "app.sort-selector",
      "opaque-selector",
      &format!("quote $ defn opaque-selector (rows selector) ({call})"),
      false,
    );
    set_edn_schema(
      &mut doc,
      "app.sort-selector",
      "opaque-selector",
      "quote $ Fn (List Number) Fn (-> $ List Number)",
    );
    set_edn_default_entry_fns(&mut doc, "app.sort-selector/opaque-selector", "app.sort-selector/opaque-selector");
    let outcome = check_proof_doc(&doc, &proof_audit_opts());
    assert!(!outcome.is_ok(), "opaque-selector/{call}: expected rejection");
    let diagnostics = format_diagnostics_with_stack(&outcome);
    assert!(
      diagnostics.contains("E_CALL_ARGUMENT_UNPROVEN") || diagnostics.contains("E_ERASED_GENERIC_RELATION"),
      "opaque-selector/{call}: missing expected diagnostic:\n{diagnostics}"
    );

    set_edn_def(
      &mut doc,
      "app.sort-selector",
      "opaque-selector",
      &format!("quote $ defn opaque-selector (rows) (let ((selector $ fn (row) (+ 1 row))) ({call}))"),
      true,
    );
    set_edn_schema(
      &mut doc,
      "app.sort-selector",
      "opaque-selector",
      "quote $ Fn (List Dynamic) (-> $ List Dynamic)",
    );
    let local_outcome = check_default_edn_doc(&doc);
    assert!(!local_outcome.is_ok(), "opaque-selector-local/{call}: expected rejection");
    let local_diag = format_diagnostics_with_stack(&local_outcome);
    assert!(
      local_diag.contains("E_CALL_ARGUMENT_UNPROVEN") || local_diag.contains("E_ERASED_GENERIC_RELATION"),
      "opaque-selector-local/{call}: missing expected diagnostic:\n{local_diag}"
    );
  }

  // 5. Aliased/shadowed/rebound sort-by selector identity boundaries (6 cases)
  let alias_call = "order rows $ fn (row) (option:unwrap $ &map:get row :n)";
  for (name, body, features) in [
    (
      "unrelated-same-signature",
      format!("let ((order ignore-selector)) ({alias_call})"),
      "",
    ),
    (
      "shadowed-source",
      format!("let ((order &list:sort-by)) (let ((order ignore-selector)) ({alias_call}))"),
      "",
    ),
    (
      "shadowed-parameter",
      format!("let ((order &list:sort-by)) ((fn (order) ({alias_call})) ignore-selector)"),
      "",
    ),
    (
      "rebound-before-context",
      format!("let ((order &list:sort-by)) (set! order ignore-selector) ({alias_call})"),
      ":js-ffi",
    ),
    (
      "rebound-after-context",
      format!("let ((order &list:sort-by)) ({alias_call}) (set! order ignore-selector) rows"),
      ":js-ffi",
    ),
    (
      "captured-before-rebind",
      format!("let ((order &list:sort-by) (use-order (fn () ({alias_call})))) (set! order ignore-selector) (use-order)"),
      ":js-ffi",
    ),
  ] {
    let mut doc = def_value_base.clone();
    set_edn_def(
      &mut doc,
      "app.sort-selector",
      "rejected",
      &format!("quote $ defn rejected (rows) ({body})"),
      false,
    );
    let features_clause = if features.is_empty() {
      String::new()
    } else {
      format!(" (:features {features})")
    };
    set_edn_schema(
      &mut doc,
      "app.sort-selector",
      "rejected",
      &format!("quote $ Fn (List (Map Tag Number)) (-> (List (Map Tag Number))){features_clause}"),
    );
    set_edn_default_entry_fns(&mut doc, "app.sort-selector/rejected", "app.sort-selector/rejected");
    let outcome = check_proof_doc(&doc, &proof_audit_opts());
    assert!(!outcome.is_ok(), "alias-selector/{name}: expected rejection");
    let diagnostics = format_diagnostics_with_stack(&outcome);
    assert!(
      diagnostics.contains("E_CALL_ARGUMENT_UNPROVEN") || diagnostics.contains("E_ERASED_GENERIC_RELATION"),
      "alias-selector/{name}: missing expected diagnostic:\n{diagnostics}"
    );
    let expected_boundary = if name == "rebound-after-context" || name == "captured-before-rebind" {
      "after its implementation supplied callback context"
    } else {
      "&map:get"
    };
    assert!(
      diagnostics.contains(expected_boundary),
      "alias-selector/{name}: must reach boundary `{expected_boundary}`:\n{diagnostics}"
    );
  }

  // 6. Callback container shape rejections (6 shapes × 2 threaded = 12 cases)
  let shape_cases: &[(&str, &str, &str, &str, &str)] = &[
    (
      "dynamic-member-number",
      "(List (Map Tag Dynamic))",
      "map rows $ fn (row) (+ 1 (option:unwrap $ &map:get row :title))",
      "(List Number)",
      "",
    ),
    (
      "dynamic-row-map",
      "(List Dynamic)",
      "map rows $ fn (row) (option:unwrap $ &map:get row :title)",
      "(List Dynamic)",
      "",
    ),
    (
      "narrow-callback-member",
      "(List (Map Tag Dynamic))",
      "map rows $ fn (row) (fn-type $ Fn (Map Tag Number) (-> Number)) (option:unwrap $ &map:get row :title)",
      "(List Number)",
      "",
    ),
    (
      "rigid-caller-member",
      "(List (Map Tag T))",
      "map rows $ fn (row) (+ 1 (option:unwrap $ &map:get row :title))",
      "(List Number)",
      "(:generics T)",
    ),
    (
      "ref-remains-invariant",
      "(List (Ref Dynamic))",
      "map rows $ fn (row) (fn-type $ Fn (Ref Number) (-> Number)) (deref row)",
      "(List Number)",
      "",
    ),
    (
      "callback-remains-contravariant",
      "(List (Fn Number (-> Dynamic)))",
      "map rows $ fn (row) (fn-type $ Fn (Fn Dynamic (-> Dynamic)) (-> Dynamic)) (row |wrong)",
      "(List Dynamic)",
      "",
    ),
  ];
  for (name, input, body, output, generics) in shape_cases {
    for threaded in [false, true] {
      let expr = if threaded {
        format!("-> rows ({})", body.replacen("map rows ", "map ", 1))
      } else {
        (*body).to_owned()
      };
      let mut doc = def_value_base.clone();
      set_edn_def(
        &mut doc,
        "app.callback-shape",
        "rejected",
        &format!("quote $ defn rejected (rows) ({expr})"),
        false,
      );
      set_edn_schema(
        &mut doc,
        "app.callback-shape",
        "rejected",
        &format!("quote $ Fn {input} (-> {output}) {generics}"),
      );
      set_edn_default_entry_fns(&mut doc, "app.callback-shape/rejected", "app.callback-shape/rejected");
      let outcome = check_proof_doc(&doc, &proof_audit_opts());
      assert!(!outcome.is_ok(), "callback-shape/{name}/threaded={threaded}: expected rejection");
      let diagnostics = format_diagnostics_with_stack(&outcome);
      assert!(
        diagnostics.contains("E_CALL_ARGUMENT_UNPROVEN")
          || diagnostics.contains("E_CALL_ARGUMENT_MISMATCH")
          || diagnostics.contains("E_ERASED_GENERIC_RELATION")
          || diagnostics.contains("E_FN_ARG_TYPE_MISMATCH"),
        "callback-shape/{name}/threaded={threaded}: missing expected diagnostic:\n{diagnostics}"
      );
    }
  }

  // 7. String Option raw primitive & open value rejections (4 cases, #2016)
  for (name, input, body, expected) in [
    (
      "raw-first",
      "String",
      "assert-type (&str:first value) 'String",
      "E_ASSERT_TYPE_MISMATCH",
    ),
    (
      "raw-nth",
      "String",
      "assert-type (&str:nth value 0) 'String",
      "E_ASSERT_TYPE_MISMATCH",
    ),
    (
      "open-list-item",
      "(List Dynamic)",
      "assert-type (&list:nth value 0) 'String",
      "E_ASSERT_TYPE_UNPROVEN",
    ),
    ("open-value", "Dynamic", "assert-type value 'String", "E_ASSERT_TYPE_UNPROVEN"),
  ] {
    let mut doc = def_value_base.clone();
    set_edn_def(
      &mut doc,
      "app.string-option",
      name,
      &format!("quote $ defn {name} (value) ({body})"),
      false,
    );
    set_edn_schema(&mut doc, "app.string-option", name, &format!("quote $ Fn {input} (-> String)"));
    let entry = format!("app.string-option/{name}");
    set_edn_default_entry_fns(&mut doc, &entry, &entry);
    let outcome = check_proof_doc(&doc, &proof_audit_opts());
    assert!(!outcome.is_ok(), "string-option/{name}: expected rejection");
    let diagnostics = format_diagnostics_with_stack(&outcome);
    assert!(
      diagnostics.contains(expected),
      "string-option/{name}: expected `{expected}`, got:\n{diagnostics}"
    );
  }
}

#[test]
fn part6_short_circuit_optional_callable_and_non_tail_recur_rejections() {
  // 1. Optional callable arity/type rejections (3 cases)
  for snippet in [
    "map-indexed ([] |one |two) trim",
    "map ([] 1 2) $ fn (value extra) (fn-type $ Fn Number Bool (-> Number)) value",
    "map ([] 1 2) $ fn (value extra & tail) (fn-type $ Fn Number (Option Number) (& Number) (-> Number)) value",
  ] {
    let outcome = check_snippet(snippet);
    assert!(!outcome.is_ok(), "optional-callable `{snippet}`: expected rejection");
    let diagnostics = format_diagnostics_with_stack(&outcome);
    assert!(
      diagnostics.contains("E_FN_ARG_TYPE_MISMATCH"),
      "optional-callable `{snippet}`: missing E_FN_ARG_TYPE_MISMATCH:\n{diagnostics}"
    );
    assert!(
      !diagnostics.contains("internal compiler error"),
      "optional-callable `{snippet}`: must not ICE:\n{diagnostics}"
    );
  }

  // 2. Short-circuit & effect barrier proof rejections (14 cases)
  let mut sc_base = load_edn_file("tests/fixtures/def-value-schema.cirru");
  set_edn_def(&mut sc_base, "app.short-circuit", "pretend", "quote $ defn pretend (k) true", false);
  set_edn_schema(&mut sc_base, "app.short-circuit", "pretend", "quote $ Fn Dynamic (-> Bool)");
  set_edn_def(
    &mut sc_base,
    "app.short-circuit",
    "lazy-flag",
    "quote $ def lazy-flag $ do (println |lazy-flag) true",
    false,
  );
  set_edn_schema(&mut sc_base, "app.short-circuit", "lazy-flag", "quote Bool");

  let sc_cases: &[(&str, &str, bool, bool)] = &[
    ("one-or-arm", "(or (number? k) true)", false, false),
    ("false-and-arm", "(and (number? k) (&>= k 0))", true, false),
    ("reversed-guard", "(and (&< k 2) (number? k))", false, false),
    ("shadowed-value", "(let ((k 1)) (number? k))", false, false),
    (
      "match-unproven-arm",
      "(match (if (string? k) (Some 3) None) ((:some ignored) (number? k)) ((:none) true))",
      false,
      false,
    ),
    (
      "match-shadowed-value",
      "(match (if (string? k) (Some 3) None) ((:some k) (number? k)) ((:none) false))",
      false,
      false,
    ),
    ("shadowed-alias", "(let ((valid (number? k))) (let ((k 1)) valid))", false, false),
    ("bool-is-not-proof", "(and (pretend k) true)", false, false),
    ("unknown-call-after-proof", "(and (number? k) (effect k))", false, false),
    (
      "effect-on-true-outcome",
      "(if (number? k) (if (bool? k) true (do (effect k) true)) false)",
      false,
      false,
    ),
    ("lazy-initializer-after-proof", "(and (number? k) lazy-flag)", false, false),
    (
      "stale-alias-after-call",
      "(let ((valid (number? k))) (effect k) valid)",
      false,
      false,
    ),
    (
      "rebound-after-proof",
      "(and (number? k) (&let (ignored (set! k |changed)) true))",
      false,
      true,
    ),
    (
      "rebound-proof-alias",
      "(let ((valid (number? k))) (set! k |changed) valid)",
      false,
      true,
    ),
  ];

  for (name, condition, otherwise, js_ffi) in sc_cases {
    let mut doc = sc_base.clone();
    let then_arm = if *otherwise { "0" } else { "(&+ k 1)" };
    let else_arm = if *otherwise { "(&+ k 1)" } else { "0" };
    set_edn_def(
      &mut doc,
      "app.short-circuit",
      "rejected",
      &format!("quote $ defn rejected (k effect) (if {condition} {then_arm} {else_arm})"),
      true,
    );
    let features = if *js_ffi { " (:features :js-ffi)" } else { "" };
    set_edn_schema(
      &mut doc,
      "app.short-circuit",
      "rejected",
      &format!("quote $ Fn Dynamic (Fn Dynamic (-> Bool)) (-> Number) (:open :reflect){features}"),
    );
    set_edn_default_entry_fns(&mut doc, "app.short-circuit/rejected", "app.short-circuit/rejected");
    let outcome = check_proof_doc(&doc, &proof_audit_opts());
    assert!(!outcome.is_ok(), "short-circuit/{name}: expected rejection");
    let diagnostics = format_diagnostics_with_stack(&outcome);
    assert!(
      diagnostics.contains("E_CALL_ARGUMENT_UNPROVEN"),
      "short-circuit/{name}: missing E_CALL_ARGUMENT_UNPROVEN:\n{diagnostics}"
    );
  }

  // 3. Non-tail recur & removed `try` rejections (7 cases)
  let recur_base = load_edn_file("tests/fixtures/non-tail-recur.cirru");
  for name in [
    "bad-in-list",
    "bad-in-str",
    "bad-before-tail",
    "bad-in-try",
    "bad-in-match",
    "bad-alias",
    "bad-from-macro",
  ] {
    let mut doc = recur_base.clone();
    let entry = format!("app.main/{name}");
    set_edn_default_entry_fns(&mut doc, &entry, &entry);
    let outcome = check_default_edn_doc(&doc);
    assert!(!outcome.is_ok(), "non-tail-recur/{name}: expected rejection");
    let diagnostics = format_diagnostics_with_stack(&outcome);
    let expected = if name == "bad-in-try" {
      "E_REMOVED_SYNTAX"
    } else {
      "tail position"
    };
    assert!(
      diagnostics.contains(expected),
      "non-tail-recur/{name}: expected `{expected}`, got:\n{diagnostics}"
    );
  }
}

#[test]
fn part13_known_callback_arity_rejections() {
  let mut base = load_edn_file("tests/fixtures/count-contract.cirru");
  set_edn_def(&mut base, "fix-command.main", "onearg", "quote $ defn onearg (n) (inc n)", true);
  set_edn_schema(&mut base, "fix-command.main", "onearg", "quote $ Fn Number (-> Number)");
  set_edn_def(&mut base, "fix-command.main", "zeroarg", "quote $ defn zeroarg () 8", true);
  set_edn_schema(&mut base, "fix-command.main", "zeroarg", "quote $ Fn (-> Number)");
  set_edn_def(
    &mut base,
    "fix-command.main",
    "optional-arg",
    "quote $ defn optional-arg (n delta) n",
    true,
  );
  set_edn_schema(
    &mut base,
    "fix-command.main",
    "optional-arg",
    "quote $ Fn Number (Option Number) (-> Number)",
  );

  let one_type = "(Fn Number (-> Number))";
  let zero_type = "(Fn (-> Number))";
  let optional_type = "(Fn Number (Option Number) (-> Number))";

  // 1. Known callback parameter count rejections with source-coordinate verification (10 cases, #2430)
  let cases: &[(&str, &str, &str, &str, &str)] = &[
    ("extra", one_type, "onearg", "(callback 7 8)", "expects 1 args, got 2"),
    ("missing", one_type, "onearg", "(callback)", "expects 1 args, got 0"),
    (
      "alias",
      one_type,
      "onearg",
      "(let ((alias callback)) (alias 7 8))",
      "expects 1 args, got 2",
    ),
    (
      "capture",
      one_type,
      "onearg",
      "(let ((captured (fn () (fn-type $ Fn (-> Number)) (callback 7 8)))) (captured))",
      "expects 1 args, got 2",
    ),
    (
      "computed",
      one_type,
      "onearg",
      "(let ((getter (fn () (fn-type $ Fn (-> (Fn Number (-> Number)))) callback))) ((getter) 7 8))",
      "expects 1 args, got 2",
    ),
    ("zero-extra", zero_type, "zeroarg", "(callback 7)", "expects 0 args, got 1"),
    (
      "optional-missing",
      optional_type,
      "optional-arg",
      "(callback)",
      "expects 1..=2 args, got 0",
    ),
    (
      "optional-extra",
      optional_type,
      "optional-arg",
      "(callback 7 (Option :some 2) 9)",
      "expects 1..=2 args, got 3",
    ),
    ("spread-extra", one_type, "onearg", "(callback & ([]) 7 8)", "expects 1 args, got 2"),
    ("spread-missing", one_type, "onearg", "(callback & ([]))", "expects 1 args, got 0"),
  ];

  for (name, callback_type, callee, expr, expected_msg) in cases {
    let mut doc = base.clone();
    set_edn_def(
      &mut doc,
      "fix-command.main",
      "invoke",
      &format!("quote $ defn invoke (callback) {expr}"),
      true,
    );
    set_edn_schema(
      &mut doc,
      "fix-command.main",
      "invoke",
      &format!("quote $ Fn {callback_type} (-> Number)"),
    );
    set_edn_def(
      &mut doc,
      "fix-command.main",
      "main!",
      &format!("quote $ defn main! () (println |arity-side-effect-must-not-run) (assert= 8 (invoke {callee})) &unit"),
      true,
    );
    set_edn_schema(&mut doc, "fix-command.main", "main!", "quote $ Fn (-> Unit) (:features :io)");

    let outcome = check_proof_doc(&doc, &CheckOptions::new().with_proof_audit(true).with_all_defs(true));
    assert!(!outcome.is_ok(), "callback-arity/{name}: expected rejection");
    let diagnostics = format_diagnostics_with_stack(&outcome);
    let matched = outcome.warnings.iter().chain(outcome.blocking_advisories.iter()).find(|w| {
      w.code() == Some("E_FN_ARG_TYPE_MISMATCH")
        && w.location().ns.as_ref() == "fix-command.main"
        && w.location().def.as_ref() == "invoke"
    });
    let warning = matched
      .unwrap_or_else(|| panic!("callback-arity/{name}: missing E_FN_ARG_TYPE_MISMATCH on fix-command.main/invoke:\n{diagnostics}"));
    assert!(
      warning.message().contains(expected_msg),
      "callback-arity/{name}: expected message `{expected_msg}`, got:\n{}",
      warning.message()
    );
    assert!(
      !warning.location().coord.is_empty(),
      "callback-arity/{name}: callback call must retain its source coordinate"
    );
  }

  // 2. Removed user variadic `& args` syntax rejection (1 case, #3454)
  {
    let mut doc = base.clone();
    set_edn_def(
      &mut doc,
      "fix-command.main",
      "rest-args",
      "quote $ defn rest-args (n & values) n",
      true,
    );
    set_edn_schema(
      &mut doc,
      "fix-command.main",
      "rest-args",
      "quote $ Fn Number (& Number) (-> Number)",
    );
    set_edn_def(
      &mut doc,
      "fix-command.main",
      "main!",
      "quote $ defn main! () (assert= 8 (rest-args 8)) &unit",
      true,
    );
    set_edn_schema(&mut doc, "fix-command.main", "main!", "quote $ Fn (-> Unit)");
    let outcome = check_proof_doc(&doc, &CheckOptions::new().with_proof_audit(true).with_all_defs(true));
    assert!(!outcome.is_ok(), "rest-args: expected rejection");
    let diagnostics = format_diagnostics_with_stack(&outcome);
    assert!(
      diagnostics.contains("E_REMOVED_SYNTAX"),
      "rest-args: missing E_REMOVED_SYNTAX:\n{diagnostics}"
    );
  }
}
