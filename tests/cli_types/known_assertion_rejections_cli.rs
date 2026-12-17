//! In-process regression tests migrated from `scripts/check-known-assertion.mjs`
//! (Parts 8, 9, 10, 11, and 12).
//!
//! These cases verify shared preprocessor type/contract/macro/nominal/proof-audit
//! rejections using the cached `calcit.core` snapshot in-process, avoiding ~1,800+
//! cold subprocess spawns while preserving 100% of diagnostic, location, and hint
//! assertions.

use calcit::test_support::{CheckOptions, CheckOutcome};
use cirru_edn::Edn;

use crate::in_process::{
  add_edn_import, add_edn_ns, check_default_edn_doc, check_edn_doc_with, check_edn_doc_with_libraries, format_check_diagnostics,
  set_edn_def, set_edn_default_entry_fns, set_edn_schema,
};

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
    ("assert-type (hint-fn (Fn Number (-> Number))) AnyFn", &[]),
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

  let number_only = "(number-only (fn (value) (hint-fn (Fn Number (-> Number))) (&+ value 1)))";
  let open_calls: Vec<(String, &str)> = vec![
    (
      format!(
        "let ({number_only} (from-open (fn (items) (hint-fn (Fn (List Dynamic) (-> Number))) (number-only (&list:nth items 0))))) (from-open ([] |wrong))"
      ),
      "@3.1.1.1.3.1",
    ),
    (
      format!("let ({number_only} (from-open (fn (value) (hint-fn (Fn Dynamic (-> Number))) (number-only value)))) (from-open |wrong)"),
      "@3.1.1.1.3.1",
    ),
    (
      "let ((classify (fn (items) (hint-fn (Fn (List Dynamic) (-> Data))) (Data :number (&list:nth items 0))))) (classify ([] |wrong))"
        .to_string(),
      "@3.1.0.1.3.2",
    ),
    (
      format!(
        "let ({number_only} (from-open (fn (items) (hint-fn (Fn (List Dynamic) (-> Number))) (&let (v (&list:nth items 0)) (number-only v))))) (from-open ([] |wrong))"
      ),
      "@3.1.1.1.3.2.1",
    ),
  ];

  let bad_returns: &[&str] = &[
    "let ((empty (fn () (hint-fn (Fn (-> Number)))))) (empty)",
    "let ((facade (fn (callback) (hint-fn (Fn AnyFn (-> Number))) callback))) facade (fn (x) x)",
    "let ((facade (fn (callback) (hint-fn (Fn AnyFn (-> String))) callback))) facade (fn (x) x)",
    "let ((facade (fn (callback) (hint-fn (Fn AnyFn (-> Unit))) callback))) facade (fn (x) x)",
    "let ((facade (fn (callback) (hint-fn (Fn AnyFn (-> (List Number)))) callback))) facade (fn (x) x)",
    "let ((facade (fn (callback) (hint-fn (Fn AnyFn (-> (Option Number)))) callback))) facade (fn (x) x)",
    "let ((facade (fn (value) (hint-fn (Fn String (-> Number))) value))) facade |hello",
    "let ((facade (fn (value) (hint-fn (Fn (List Number) (-> (List String)))) value))) facade ([] 1 2)",
    "let ((load (fn (x) (hint-fn (Fn Number (-> Number) (:async))) x)) (forward (fn (x) (hint-fn (Fn Number (-> Number))) (load x)))) (forward 1)",
    "let ((load (fn (x) (hint-fn (Fn String (-> String) (:async))) x)) (forward (fn (x) (hint-fn (Fn String (-> Number) (:async))) (load x)))) (forward |a)",
  ];

  let bad_calls: &[&str] = &[
    "let ((consume (fn (value) (hint-fn (Fn Number (-> Unit))) &unit))) (consume |hello)",
    "let ((consume (fn (value) (hint-fn (Fn String (-> Unit))) &unit))) (consume 3)",
    "let ((consume (fn (values) (hint-fn (Fn (List Number) (-> Unit))) &unit))) (consume ([] |hello))",
    "let ((consume (fn (value) (hint-fn (Fn (Option Number) (-> Unit))) &unit))) (consume (Option :some |hello))",
    "let ((consume (fn (callback) (hint-fn (Fn (Fn Number (-> Number)) (-> Unit))) &unit)) (wrong (fn (x) (hint-fn (Fn String (-> String))) x))) (consume wrong)",
    "let ((consume (fn (value) (hint-fn (Fn Number (-> Unit))) &unit)) (forward (fn (callback) (hint-fn (Fn AnyFn (-> Unit))) (consume callback)))) (forward (fn (x) x))",
    // Annotation expressions are Nil, including through bindings and helpers.
    "let ((consume (fn (callback) (hint-fn (Fn (Fn Number (-> Number)) (-> Number))) (callback 1)))) (consume (hint-fn (Fn Number (-> Number))))",
    "let ((consume (fn (callback) (hint-fn (Fn AnyFn (-> Unit))) &unit)) (callback (hint-fn (Fn Number (-> Number))))) (consume callback)",
    "let ((consume (fn (callback) (hint-fn (Fn AnyFn (-> Unit))) &unit)) (make-metadata (fn () (hint-fn (Fn (-> Unit))) &unit))) (consume (make-metadata))",
    "config/consume-callback (hint-fn (Fn Number (-> Number)))",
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
    "let ((empty (fn () (hint-fn (Fn (-> Unit)))))) (empty)",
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
      "defmacro string-option-recur (value replacement pending?) (let ((flag? (fn (v) (hint-fn $ Fn Dynamic (-> Bool) (:open :reflect)) (and (bool? v) v)))) (if (flag? pending?) (recur replacement replacement false) (quasiquote 42)))",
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
      "let ((fixed (assert-type (ref (Option :some 7)) (Ref (Option Number))))) (loop ((n 0) (cell (ref (assert-type (Option :none) (Option Dynamic))))) (hint-fn (Fn Number (Ref (Option Dynamic)) (-> Number))) (if (&< n 1) (recur 1 fixed) 42))",
    ),
    (
      "explicit-loop-contract",
      "loop ((n 0) (value (Option :none))) (hint-fn (Fn Number (Option Number) (-> Number))) (if (&< n 1) (recur 1 (Option :some |wrong)) (option:unwrap-or value 0))",
    ),
    (
      "explicit-loop-unknown-update",
      "(fn (flag) (loop ((n 0) (value (Option :none))) (hint-fn (Fn Number (Option Number) (-> Number))) (if (&< n 1) (recur 1 (Option :some (if flag 7 |wrong))) (option:unwrap-or value 0)))) true",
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
    ("open-callable-output", "[] (fn (x) (.unwrap (&try-parse-cirru-edn Result |1)))"),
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
        || diagnostics.contains("E_CALL_ARGUMENT_UNPROVEN"),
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
      "fn (acc item) (:: true (.unwrap (&try-parse-cirru-edn Result \"|do 1\")))",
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

  // 3. Shadowed Dynamic local in `&list:foldl-shortcut` (2 cases)
  for (name, shadow_body) in [
    (
      "shadow-let",
      "let ((payload (.unwrap (&try-parse-cirru-edn Result \"|do |bad\")))) (:: true payload)",
    ),
    (
      "shadow-match",
      "match (Option :some (.unwrap (&try-parse-cirru-edn Result \"|do |bad\"))) ((:some payload) (:: true payload)) ((:none) (:: true acc))",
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
      "quote $ defn rejected () (update (.unwrap (&try-parse-cirru-edn Result \"|{} (:n |wrong)\")) :n inc) &unit",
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
      "NullableEventStore :handlers ({} (:click (fn (value) (hint-fn $ Fn String (-> Unit)) &unit)) (:focus nil))",
    ),
    (
      "mixed-wrong-callback-return",
      "",
      "",
      "NullableEventStore :handlers ({} (:click (fn (value) (hint-fn $ Fn Number (-> Number)) 1)) (:focus nil))",
    ),
    (
      "mixed-wrong-callback-arity",
      "",
      "",
      "NullableEventStore :handlers ({} (:click (fn (left right) (hint-fn $ Fn Number Number (-> Unit)) &unit)) (:focus nil))",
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
      "quote $ defn collection-rejected () (hint-fn $ Fn (-> $ List Number) (:async)) $ let ((load $ fn (x) (hint-fn $ Fn Number (-> Number) (:async)) x)) $ [] $ load 1",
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
      "if flag (fn (value) (hint-fn $ Fn String (-> Unit)) &unit) nil",
      nullable_cb,
      true,
      ":host",
    ),
    (
      "wrong-callback-return",
      "",
      "",
      "if flag (fn (value) (hint-fn $ Fn Number (-> Number)) 1) nil",
      nullable_cb,
      true,
      ":host",
    ),
    (
      "wrong-callback-arity",
      "",
      "",
      "if flag (fn (left right) (hint-fn $ Fn Number Number (-> Unit)) &unit) nil",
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
      "NullableEventStore :handlers $ {} $ :click $ fn (value) (hint-fn $ Fn String (-> Unit)) &unit",
      "Fn (-> Dynamic) (:open :host)",
    ),
    (
      "wrong-callback-return",
      "",
      "NullableEventStore :handlers $ {} $ :click $ fn (value) (hint-fn $ Fn Number (-> Number)) 1",
      "Fn (-> Dynamic) (:open :host)",
    ),
    (
      "wrong-callback-arity",
      "",
      "NullableEventStore :handlers $ {} $ :click $ fn (left right) (hint-fn $ Fn Number Number (-> Unit)) &unit",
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
      "quote $ defn rejected-body-hint (value) (hint-fn $ Fn String (-> String)) $ .slice value 0 $ Option :some 1",
      "quote $ Fn Number (-> String)",
      "rejected-body-hint 1",
    ),
    (
      "introduced-bound",
      "quote $ defn rejected-body-hint (value) (hint-fn $ Fn T (-> String) (:generics T) (:where $ T ToString)) $ to-string value",
      "quote $ Fn T (-> String) (:generics T)",
      "rejected-body-hint (Unrendered :n 1)",
    ),
    (
      "return-only-concrete",
      "quote $ defn rejected-body-hint () (hint-fn $ {} (:return (:: 'List 'Number))) ([] 1)",
      "quote $ Fn (-> $ List T) (:generics T)",
      "rejected-body-hint",
    ),
    (
      "return-only-introduced-bound",
      "quote $ defn rejected-body-hint () (hint-fn $ {} (:where ({} ('T 'ToString)))) ([])",
      "quote $ Fn (-> $ List T) (:generics T)",
      "rejected-body-hint",
    ),
    (
      "mismatched-rest-shape",
      "quote $ defn rejected-body-hint (value tail) (hint-fn $ Fn Number & String (-> String)) $ &list:nth tail 0",
      "quote $ Fn Number String (-> String)",
      "rejected-body-hint 1 |Ada",
    ),
    (
      "duplicate-conflicting",
      "quote $ defn rejected-body-hint (value) (hint-fn $ Fn Number (-> String)) (hint-fn $ Fn String (-> String)) $ to-string value",
      "quote $ Fn Number (-> String)",
      "rejected-body-hint 1",
    ),
    (
      "duplicate-matching",
      "quote $ defn rejected-body-hint (value) (hint-fn $ Fn Number (-> String)) (hint-fn $ Fn Number (-> String)) $ to-string value",
      "quote $ Fn Number (-> String)",
      "rejected-body-hint 1",
    ),
    (
      "duplicate-local",
      "quote $ defn rejected-body-hint (value) (hint-fn $ Fn Number (-> String)) $ let ((render $ fn (item) (hint-fn $ Fn Number (-> String)) (hint-fn $ Fn String (-> String)) $ to-string item)) $ render value",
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
        diagnostics.contains("only one body hint-fn Map"),
        "body-hint/{name}: missing duplicate hint-fn message:\n{diagnostics}"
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
      "map-list-kv xs $ fn (key value) (hint-fn $ Fn String Number (-> Number)) value",
      "(List Number)",
      "",
    ),
    (
      "wrong-value",
      "(Map String Number)",
      "map-list-kv xs $ fn (key value) (hint-fn $ Fn String String (-> String)) value",
      "(List String)",
      "",
    ),
    (
      "open-value",
      "(Map String Dynamic)",
      "map-list-kv xs $ fn (key value) (hint-fn $ Fn String Number (-> Number)) value",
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
      "let ((consume (fn (numbers) (hint-fn $ Fn (List Number) (-> Number)) (count numbers)))) (consume (&list:map-pair (&map:to-list xs) (fn (key value) value)))",
      "Number",
      "(:open :reflect)",
    ),
    (
      "pair-input-is-not-proven",
      "(Map String (Map Tag Dynamic))",
      "&list:map-pair (&map:to-list xs) $ fn (key value) (hint-fn $ Fn String Number (-> Number)) value",
      "(List Number)",
      "(:open :reflect)",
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
      "map-list-kv xs $ fn (key value) (hint-fn $ Fn String V (-> V)) value",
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
      "(.unwrap (&try-parse-cirru-edn Result |1))",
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
      "(fn (value) (hint-fn $ Fn Dynamic (-> Number) (:open :reflect)) (count value)) ([] 1 2)",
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
