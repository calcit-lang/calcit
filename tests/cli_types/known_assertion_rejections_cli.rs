//! In-process regression tests migrated from `scripts/check-known-assertion.mjs`
//! (Parts 10, 11, and 12).
//!
//! These cases verify shared preprocessor type/contract/macro/nominal rejections
//! using the cached `calcit.core` snapshot in-process, avoiding ~1,150 cold
//! subprocess spawns while preserving 100% of diagnostic, location, and hint
//! assertions.

use calcit::test_support::CheckOutcome;
use cirru_edn::Edn;

use crate::in_process::{
  add_edn_import, add_edn_ns, check_default_edn_doc, format_check_diagnostics, set_edn_def, set_edn_default_entry_fns, set_edn_schema,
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
