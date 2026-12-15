use super::super::*;
use super::*;

#[test]
fn type_fail_type_slot_enum_invalid_variant() {
  run_with_large_stack(|| {
    let entries = load_fixture_entries("calcit/type-fail/type-slot-enum-invalid-variant.cirru");
    let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);

    runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default())
      .expect("type-slot enum variant fixture should preprocess with warnings, not hard errors");

    let warnings = warnings.borrow();
    let matched: Vec<&LocatedWarning> = warnings
      .iter()
      .filter(|w| w.message().contains("does not have variant `:nonexistent`"))
      .collect();
    assert_eq!(matched.len(), 1, "expected exactly one invalid-variant warning, got: {warnings:?}");
    assert!(
      matched[0].message().contains("Enum `Action`"),
      "warning should mention enum name, got: {}",
      matched[0].message()
    );
  });
}

#[test]
fn data_definition_rejects_extra_parentheses_around_indented_forms() {
  run_with_large_stack(|| {
    let entries = load_snippet_entries("defn main! ()\n  defenum BadShownMaybe ('T)\n    ({} ('T Debug))\n    (:some 'T)\n    (:none)");
    let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);

    let err = runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default())
      .expect_err("extra parentheses around indentation-generated forms should fail");
    let message = err.to_string();
    assert!(
      message.contains("remove the extra outer parentheses"),
      "unexpected data definition syntax error: {message}"
    );
  });
}

fn contains_with_type_slot(value: &Calcit) -> bool {
  match value {
    Calcit::Proc(CalcitProc::WithTypeSlot) => true,
    Calcit::List(items) => items.iter().any(contains_with_type_slot),
    Calcit::Fn { info, .. } => info.body.iter().any(contains_with_type_slot),
    Calcit::Macro { info, .. } => info.body.iter().any(contains_with_type_slot),
    _ => false,
  }
}

#[test]
fn with_type_slot_multi_body_is_erased_before_runtime() {
  run_with_large_stack(|| {
    let entries = load_fixture_entries("calcit/type-fail/type-slot-enum-invalid-variant.cirru");
    let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);
    let ns = entries.init_ns.as_ref();
    let def = "legacy-main!";

    runner::preprocess::ensure_ns_def_compiled(ns, def, &warnings, &CallStackList::default())
      .expect("legacy with-type-slot fixture should preprocess");
    let compiled = program::lookup_compiled_def(ns, def).expect("legacy fixture should have compiled output");
    assert!(
      !contains_with_type_slot(&compiled.preprocessed_code),
      "with-type-slot must not escape preprocessing: {}",
      compiled.preprocessed_code
    );

    let result = calcit::run_program(Arc::from(ns), Arc::from(def), &[]).expect("legacy fixture should run");
    assert_eq!(result, Calcit::Number(2.0));
  });
}

#[test]
fn type_fail_type_slot_fixture_is_repeatable_across_program_loads() {
  run_with_large_stack(|| {
    for _ in 0..2 {
      let entries = load_fixture_entries("calcit/type-fail/type-slot-record-call-arg-type-mismatch.cirru");
      let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);

      runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default())
        .expect("type-slot fixture should preprocess with warnings on repeated loads");

      let warning_count = warnings
        .borrow()
        .iter()
        .filter(|warning| warning.code() == Some("E_FN_ARG_TYPE_MISMATCH"))
        .count();
      assert_eq!(warning_count, 1);
    }
  });
}

#[test]
fn type_slot_bindings_are_scoped_to_selected_entry() {
  run_with_large_stack(|| {
    for selected_entry in [None, Some("server")] {
      let entries = load_fixture_entries_with_entry("calcit/type-fail/type-slot-entry-scope.cirru", selected_entry);
      let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);

      runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default())
        .expect("entry-scoped with-type-slot fixture should preprocess without duplicate slot errors");
    }
  });
}

#[test]
fn struct_callback_unbound_slot_reports_the_binding_and_field_location() {
  run_with_large_stack(|| {
    injection::inject_platform_apis();
    for strict in [false, true] {
      for bound in [false, true] {
        let _strict = if strict {
          StrictTypesReset::enabled()
        } else {
          StrictTypesReset::disabled()
        };
        builtins::effects::init_effects_states();
        let mut snapshot = snapshot::Snapshot::default();
        let mut file = snapshot::create_file_from_snippet(
          "def slot $ deftype-slot :op\n\ndef Handler $ fn (d!) &unit\n\ndefenum Op $ :inc\n\ndefstruct Props $ :on-click $ quote (JsNullish app.main/Handler)\n\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  , slot\n    Props :on-click $ fn (d!)\n      d! $ Op :inc\n    , &unit",
        )
        .expect("callback fixture should parse");
        // A named callback alias gets its contract from CodeEntry metadata,
        // exactly as the published Respo event-handler definitions do.
        let schema = cirru_parser::parse("Fn\n  Fn *op $ -> Unit\n  -> Unit").unwrap().remove(0);
        file.defs.get_mut("Handler").unwrap().schema = snapshot::parse_schema_annotation_for_write(&schema).unwrap();
        snapshot.files.insert("app.main".to_owned(), file);
        if bound {
          snapshot
            .entries
            .get_mut("default")
            .unwrap()
            .type_slots
            .insert("op".to_owned(), "app.main/Op".to_owned());
        }
        let entries = prepare_snapshot_entries(snapshot);
        let warnings = RefCell::new(vec![]);
        let result =
          runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default());
        if bound {
          result.expect("a concrete entry binding should retain the callback contract");
          assert!(warnings.borrow().is_empty(), "{warnings:?}");
          run_check_only(&entries).expect("the same callback with a concrete nominal slot should pass");
        } else {
          let error = result.expect_err("an already-rejected unbound-slot callback should identify its actual cause");
          assert_eq!(error.code.as_deref(), Some("E_UNBOUND_TYPE_SLOT"));
          assert!(error.msg.contains("*op"), "{error}");
          assert!(error.msg.contains("on-click"), "{error}");
          assert!(
            error.msg.contains("calcit config set-type-slot :op namespace/definition"),
            "{error}"
          );
          let location = error.location.expect("callback failure should retain source coordinates");
          assert_eq!(location.ns.as_ref(), "app.main");
          assert_eq!(location.def.as_ref(), "main!");
          assert!(!location.coord.is_empty());
        }
      }
    }
  });
}

#[test]
fn struct_callback_unbound_slot_location_respects_macro_source_origins() {
  run_with_large_stack(|| {
    injection::inject_platform_apis();
    for generated in [false, true] {
      // Compatibility mode reaches the constructor rather than rejecting the
      // source-written callback hint first; both paths share the renderer.
      let _strict = StrictTypesReset::disabled();
      builtins::effects::init_effects_states();
      let (macro_code, body, expected_coord) = if generated {
        (
          "defmacro into-props () $ quasiquote $ let\n    handler $ fn (d!)\n      hint-fn $ Fn\n        Fn *op $ -> Unit\n        -> Unit\n      , &unit\n  Props :on-click handler",
          "  into-props",
          vec![5, 0],
        )
      } else {
        (
          "defmacro into-props (handler)\n  quasiquote $ Props :on-click ~handler",
          "  let\n      handler $ fn (d!)\n        hint-fn $ Fn (Fn *op (-> Unit)) (-> Unit)\n        , &unit\n    into-props handler",
          vec![5, 2, 1],
        )
      };
      let snippet = format!(
        "def slot $ deftype-slot :op\ndefstruct Props\n  :on-click $ quote $ Fn (Fn *op (-> Unit)) (-> Unit)\n{macro_code}\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  , slot\n{body}\n  , &unit"
      );
      let mut file = snapshot::create_file_from_snippet(&snippet).expect("macro callback fixture should parse");
      annotate_snippet_macros(&mut file);
      let mut snapshot = snapshot::Snapshot::default();
      snapshot.files.insert("app.main".to_owned(), file);
      let entries = prepare_snapshot_entries(snapshot);
      let warnings = RefCell::new(vec![]);
      let result =
        runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default());
      assert!(
        result.is_err(),
        "generated callback: {generated}; expected the slot diagnostic, warnings: {warnings:?}"
      );
      let error = result.expect_err("the missing slot must still reject a macro-wrapped callback");
      assert_eq!(error.code.as_deref(), Some("E_UNBOUND_TYPE_SLOT"), "{error}");
      let location = error.location.expect("the slot error should retain a source origin");
      assert_eq!(location.ns.as_ref(), "app.main");
      assert_eq!(location.def.as_ref(), "main!");
      assert_eq!(*location.coord, expected_coord, "generated callback: {generated}");
    }
  });
}

#[test]
fn run_check_only_surfaces_schema_error_code() {
  run_with_large_stack(|| {
    let entries = load_fixture_entries("calcit/type-fail/schema-required-arity.cirru");
    let err = run_check_only(&entries).expect_err("check-only should fail on schema mismatch fixture");

    assert!(
      err.contains("E_SCHEMA_DEF_MISMATCH"),
      "check-only error should contain code, got: {err}"
    );
  });
}

#[test]
fn calling_a_dynamic_value_requires_fn_narrowing() {
  run_with_large_stack(|| {
    let entries = load_snippet_entries(
      "let\n    call-open $ fn (x)\n      hint-fn $ Fn Dynamic (-> Dynamic)\n      x 1\n    call-narrowed $ fn (x)\n      hint-fn $ Fn Dynamic (-> Dynamic)\n      if (fn? x) (x 1) nil\n    call-typed $ fn (g)\n      hint-fn $ Fn\n        Fn Number $ -> Number\n        -> Number\n      g 1\n    call-computed $ fn (x)\n      hint-fn $ Fn Dynamic (-> Dynamic)\n      (identity x) 1\n    call-threaded $ fn (x)\n      hint-fn $ Fn Dynamic (-> Dynamic)\n      -> 1 x\n  [] call-open call-narrowed call-typed call-computed call-threaded",
    );
    let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);

    runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default())
      .expect("a Dynamic call head should preprocess with a warning");

    let warnings = warnings.borrow();
    let dynamic_calls = warnings
      .iter()
      .filter(|warning| warning.code() == Some("E_DYNAMIC_CALL"))
      .collect::<Vec<_>>();
    // The unnarrowed variable, the computed head and the caller-written head
    // that `->` moves into place report; `fn?` and an Fn schema prove the head.
    assert_eq!(dynamic_calls.len(), 3, "{warnings:?}");
    assert!(
      dynamic_calls[0].message().contains("variable `x`") && dynamic_calls[0].message().contains("`(if (fn? f)"),
      "{dynamic_calls:?}"
    );
  });
}

#[test]
fn literal_equality_narrows_only_the_true_branch() {
  run_with_large_stack(|| {
    let probe = |params: &str, schema: &str, body: &str| {
      format!("let\n    probe $ fn ({params})\n      hint-fn $ {schema}\n      {body}\n  , probe")
    };
    for (label, snippet, passes) in [
      ("tag", probe("x", "Fn Dynamic (-> Tag)", "if (&= x :a) x :b"), true),
      ("tag-literal-first", probe("x", "Fn Dynamic (-> Tag)", "if (&= :a x) x :b"), true),
      (
        "string",
        probe("x", "Fn Dynamic (-> Number)", "if (&= x |a) (&str:count x) 0"),
        true,
      ),
      (
        "number-native",
        probe("x", "Fn Dynamic (-> Number)", "if (&= x 1) (&+ x 1) 0"),
        true,
      ),
      ("bool", probe("x", "Fn Dynamic (-> Bool)", "if (&= x true) x false"), true),
      ("cond", probe("x", "Fn Dynamic (-> Tag)", "cond ((&= x :a) x) (true :b)"), true),
      ("false-branch", probe("x", "Fn Dynamic (-> Tag)", "if (&= x :a) :b x"), false),
      ("two-locals", probe("x y", "Fn Dynamic Dynamic (-> Tag)", "if (&= x y) x :b"), false),
      ("nil-literal", probe("x", "Fn Dynamic (-> Tag)", "if (&= x nil) x :b"), false),
    ] {
      assert_strict_snippet(&snippet, passes, label);
    }
  });
}

/// #1554: a value-position use of a branch without an else (or an explicit nil
/// join) is a strict `E_IMPLICIT_NIL_BRANCH` at a call argument or a concrete
/// return, an advisory at a `let` binding, and a `W_IMPLICIT_NIL_BRANCH` warning
/// in non-strict mode; statement position, an explicit else and an `Option`
/// result stay silent.
#[test]
fn value_position_nil_branch_is_a_strict_error() {
  run_with_large_stack(|| {
    let number_fn = |body: &str, ret: &str| format!("fn (x) (hint-fn $ Fn Number (-> {ret})) {body}");
    let compile = |function: String| {
      let entries = load_snippet_entries(&format!("let\n    probe $ {function}\n  probe 1"));
      let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);
      let _ = runner::preprocess::take_advisories();
      let result =
        runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default());
      let warnings = warnings.into_inner();
      (result, warnings, runner::preprocess::take_advisories())
    };
    let is_implicit = |code: Option<&str>| code.is_some_and(|code| code.ends_with("_IMPLICIT_NIL_BRANCH"));

    let strict = StrictTypesReset::enabled();
    for (label, function, missing_else) in [
      ("call-arg", number_fn("(str (if (> x 0) x))", "String"), true),
      ("call-arg-nil-join", number_fn("(str (if (> x 0) x nil))", "String"), false),
      ("typed-return", number_fn("(if (> x 0) x)", "Number"), true),
      ("unit-return-missing-else", number_fn("(if (> x 0) x)", "Unit"), true),
      (
        "nil-option-missing-else",
        number_fn("(nil->option (if (> x 0) x))", "Dynamic"),
        true,
      ),
      (
        "nil-option-let-missing-else",
        number_fn("(nil->option (let ((y x)) (if (> y 0) y)))", "Dynamic"),
        true,
      ),
    ] {
      let (result, _, _) = compile(function);
      let err = result.expect_err(&format!("{label}: a value-position nil branch is a strict error"));
      assert_eq!(err.code.as_deref(), Some("E_IMPLICIT_NIL_BRANCH"), "{label}: {err:?}");
      assert!(
        err.msg.contains("Option :some value") && err.msg.contains("nil->option"),
        "{label}: {err:?}"
      );
      let reason = if missing_else { "without an else" } else { "`nil` while another" };
      assert!(err.msg.contains(reason), "{label}: {err:?}");
      // `case` / `cond` without a default raise on no match, so they never yield nil.
      assert!(!err.msg.contains("`case`"), "{label}: {err:?}");
    }
    // `when` always returns Unit in both branches under strict Bool, so returning
    // it from a typed Number function is diagnosed as a return-type mismatch.
    let (when_res, when_warnings, _) = compile(number_fn("(when (> x 0) x)", "Number"));
    assert!(
      when_res.is_ok(),
      "typed-return-when should preprocess with return mismatch warning: {when_res:?}"
    );
    assert!(
      when_warnings
        .iter()
        .any(|warning| warning.code() == Some("E_FN_RETURN_TYPE_MISMATCH") && warning.expected() == Some(":number")),
      "typed-return-when expected E_FN_RETURN_TYPE_MISMATCH, got {when_warnings:?}"
    );

    // Since `Optional<T>` was removed (#2233) a nil join has no Calcit type,
    // so binding one is a value use like any other.
    for (label, function) in [
      ("let-binding", number_fn("(let ((y (if (> x 0) x))) y)", "Dynamic")),
      ("let-nil-join", number_fn("(let ((y (if (> x 0) x nil))) y)", "Dynamic")),
      // Literal branches carry no coordinate; the location comes from the condition.
      ("let-literal-branches", number_fn("(let ((y (if (> x 0) nil 1))) y)", "Dynamic")),
      ("let-cond", number_fn("(let ((y (cond ((> x 0) nil) (true 1)))) y)", "Dynamic")),
      ("let-all-literals", number_fn("(let ((y (if (> 2 1) nil 1))) y)", "Dynamic")),
    ] {
      let (result, _, _) = compile(function);
      let err = result.expect_err(&format!("{label}: a `let` nil branch is a strict error"));
      assert_eq!(err.code.as_deref(), Some("E_IMPLICIT_NIL_BRANCH"), "{label}: {err:?}");
      assert!(err.msg.contains("let binding"), "{label}: {err:?}");
    }

    for (label, function) in [
      ("statement", number_fn("(do (if (> x 0) (println |hit)) x)", "Number")),
      ("explicit-else", number_fn("(let ((y (if (> x 0) x 0))) y)", "Number")),
      (
        "option-result",
        number_fn("(let ((y (if (> x 0) (Option :some x) (Option :none)))) y)", "Dynamic"),
      ),
      ("nil-option-nil-join", number_fn("(nil->option (if (> x 0) x nil))", "Dynamic")),
      ("unit-return-side-effect", number_fn("(if (> x 0) (println x))", "Unit")),
      ("unit-return-diverge", number_fn("(if (> x 0) (raise |boom))", "Unit")),
    ] {
      let (result, warnings, advisories) = compile(function);
      assert!(result.is_ok(), "{label}: {result:?}");
      assert!(warnings.iter().all(|w| !is_implicit(w.code())), "{label}: {warnings:?}");
      assert!(advisories.iter().all(|a| !is_implicit(a.code())), "{label}: {advisories:?}");
    }
    drop(strict);

    let _compat = StrictTypesReset::disabled();
    let (result, warnings, advisories) = compile(number_fn("(str (if (> x 0) x))", "String"));
    assert!(result.is_ok(), "compat mode does not block: {result:?}");
    assert!(warnings.iter().all(|w| !is_implicit(w.code())), "{warnings:?}");
    assert!(
      advisories.iter().any(|a| a.code() == Some("W_IMPLICIT_NIL_BRANCH")),
      "compat mode keeps the warning: {advisories:?}"
    );
    // Compatibility mode binds a nil join as an open value, not a nullable `T`.
    let (result, warnings, advisories) = compile(number_fn("(let ((y (if (> x 0) x))) (&+ y 1))", "Dynamic"));
    assert!(result.is_ok(), "compat mode does not block a let nil branch: {result:?}");
    assert!(
      warnings
        .iter()
        .all(|w| !w.code().is_some_and(|code| code.ends_with("TYPE_MISMATCH"))),
      "an open binding is not checked as a nullable Number: {warnings:?}"
    );
    assert!(
      advisories.iter().any(|a| a.code() == Some("W_IMPLICIT_NIL_BRANCH")),
      "compat mode notes the let nil branch: {advisories:?}"
    );
  });
}

/// #1554: a branch written wholly by a library macro is skipped, but a library
/// macro that wraps the caller's form in an else-less `if` is reported at the
/// caller; `nil->option` around the macro call, then an Option helper, is the fix.
#[test]
fn library_macro_wrapping_caller_form_reports_implicit_nil_at_the_caller() {
  run_with_large_stack(|| {
    let library = "defmacro maybe (c x)\n  quasiquote $ if ~c ~x\n\ndefmacro maybe-nil (c x)\n  quasiquote $ if ~c ~x nil\n\ndefmacro quiet ()\n  quasiquote $ if (> 1 0) |a";
    let compile = |body: &str| {
      let snippet = format!(
        "ns app.main $ :require $ lib.core :refer (maybe maybe-nil quiet)\n\nlet\n    probe $ fn (flag)\n      hint-fn $ Fn Bool (-> String)\n      , {body}\n  probe true"
      );
      let entries = load_snippet_entries_with_library("lib.core", library, &snippet);
      let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);
      let _ = runner::preprocess::take_advisories();
      let result =
        runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default());
      (result, warnings.into_inner(), runner::preprocess::take_advisories())
    };
    let is_implicit = |code: Option<&str>| code.is_some_and(|code| code.ends_with("_IMPLICIT_NIL_BRANCH"));
    let _strict = StrictTypesReset::enabled();

    let (result, _, _) = compile("(str |x (maybe flag |b))");
    let err = result.expect_err("a library macro wrapping the caller's form in an else-less `if` is reported");
    assert_eq!(err.code.as_deref(), Some("E_IMPLICIT_NIL_BRANCH"), "{err:?}");
    let location = err.location.as_ref().expect("the error points at the caller");
    assert_eq!(location.ns.as_ref(), "app.main", "{err:?}");

    for (label, body) in [
      ("nil-option-fix", "(str |x (.unwrap-or (nil->option (maybe-nil flag |b)) |))"),
      ("wholly-generated", "(str |x (quiet))"),
    ] {
      let (result, warnings, advisories) = compile(body);
      assert!(result.is_ok(), "{label}: {result:?}");
      assert!(warnings.iter().all(|w| !is_implicit(w.code())), "{label}: {warnings:?}");
      assert!(advisories.iter().all(|a| !is_implicit(a.code())), "{label}: {advisories:?}");
    }
  });
}

/// #1554: a live payload that contradicts the nullable contract it flows into is
/// still a mismatch (return, call argument, `let` binding), while a matching
/// payload stays accepted.
#[test]
fn nil_branch_live_payload_still_checks_against_the_contract() {
  run_with_large_stack(|| {
    let nullable_return = |body: &str| format!("fn (flag) (hint-fn $ Fn Bool (-> $ JsNullish Number)) {body}");
    let cases = [
      ("wrong-live-payload", false, nullable_return("(if flag |bad nil)"), Some("E_FN_RETURN_TYPE_MISMATCH")),
      ("wrong-reversed-payload", false, nullable_return("(if flag nil |bad)"), Some("E_FN_RETURN_TYPE_MISMATCH")),
      // 2-arg `if` false branch yields Unit, so in strict mode branches (String, Unit) mismatch JsNullish<Number>.
      ("missing-else-payload", true, nullable_return("(if flag |bad)"), Some("E_BRANCH_TYPE_MISMATCH")),
      ("matching-payload", false, nullable_return("(if flag 7 nil)"), None),
      (
        "wrong-argument-payload",
        false,
        "fn (flag) (hint-fn $ Fn Bool (-> Unit)) $ let ((take $ fn (v) (hint-fn $ Fn (JsNullish Number) (-> Unit)) &unit)) $ take $ if flag |bad nil".to_owned(),
        Some("E_LOCAL_FN_ARG_TYPE_MISMATCH"),
      ),
    ];
    for (label, strict, function, expected_code) in cases {
      let _strict_guard = if strict { Some(StrictTypesReset::enabled()) } else { None };
      let snippet = format!("let\n    probe $ {function}\n  probe true");
      let entries = load_snippet_entries(&snippet);
      let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);
      let result =
        runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default());
      let warnings = warnings.borrow();
      let mut codes = warnings.iter().filter_map(LocatedWarning::code).collect::<Vec<_>>();
      if let Err(err) = &result
        && let Some(code) = err.code.as_deref()
      {
        codes.push(code);
      }
      match expected_code {
        Some(code) => assert!(
          codes.contains(&code),
          "{label}: expected {code}, got result={result:?}, warnings={warnings:?}"
        ),
        None => assert!(
          result.is_ok() && !codes.iter().any(|code| code.ends_with("TYPE_MISMATCH")),
          "{label}: a matching payload should be accepted, got result={result:?}, warnings={warnings:?}"
        ),
      }
    }
  });
}

/// #1554 regression set: every case is one definition in
/// `tests/fixtures/nil-branch-contracts.cirru`. A nil-yielding branch keeps its
/// inferred nullable evidence for every contract check (returns, function /
/// local / proc / method arguments, struct fields, `assert-type`, callbacks,
/// `let` / `do` / nested bodies and `.?-field`), so `E_IMPLICIT_NIL_BRANCH` may
/// reject more programs than main but must never accept one that main rejected.
/// Columns: case, rejected on main, rejected now, the `IMPLICIT_NIL_BRANCH` code
/// reported (`E_` as the error, `W_` as an advisory), or `None` when the case
/// keeps another diagnostic or none.
const NIL_BRANCH_CONTRACT_CASES: &[(&str, bool, bool, Option<&str>)] = &[
  ("ret-if-noelse", true, true, Some("E_IMPLICIT_NIL_BRANCH")),
  ("ret-if-niljoin", true, true, Some("E_IMPLICIT_NIL_BRANCH")),
  ("ret-when", true, true, None),
  ("ret-cond", true, true, None),
  ("ret-case", true, true, None),
  ("ret-nested-if", false, true, Some("E_IMPLICIT_NIL_BRANCH")),
  ("ret-nested-if-else-nil", false, true, Some("E_IMPLICIT_NIL_BRANCH")),
  ("ret-let-body", true, true, Some("E_IMPLICIT_NIL_BRANCH")),
  ("ret-do-body", true, true, Some("E_IMPLICIT_NIL_BRANCH")),
  ("ret-ok-match", true, true, Some("E_IMPLICIT_NIL_BRANCH")),
  ("ret-option", true, true, Some("E_IMPLICIT_NIL_BRANCH")),
  ("ret-option-bad", true, true, Some("E_IMPLICIT_NIL_BRANCH")),
  ("arg-local", true, true, Some("E_IMPLICIT_NIL_BRANCH")),
  ("arg-defn", true, true, Some("E_IMPLICIT_NIL_BRANCH")),
  ("arg-defn-niljoin", true, true, Some("E_IMPLICIT_NIL_BRANCH")),
  ("arg-defn-when", true, true, None),
  ("arg-defn-nested", false, true, Some("E_IMPLICIT_NIL_BRANCH")),
  ("arg-proc-add", true, true, Some("E_IMPLICIT_NIL_BRANCH")),
  ("arg-proc-plus", true, true, Some("E_IMPLICIT_NIL_BRANCH")),
  ("arg-proc-strcount", true, true, Some("E_IMPLICIT_NIL_BRANCH")),
  ("arg-method-slice", true, true, Some("E_IMPLICIT_NIL_BRANCH")),
  ("arg-method-slice-recv", true, true, Some("E_IMPLICIT_NIL_BRANCH")),
  ("arg-method-count", true, true, Some("E_IMPLICIT_NIL_BRANCH")),
  ("struct-field", true, true, Some("E_IMPLICIT_NIL_BRANCH")),
  ("struct-field-pct", true, true, Some("E_IMPLICIT_NIL_BRANCH")),
  ("list-literal", false, true, Some("E_IMPLICIT_NIL_BRANCH")),
  ("map-callback", true, true, Some("E_IMPLICIT_NIL_BRANCH")),
  ("hof-typed-fn-arg", true, true, Some("E_IMPLICIT_NIL_BRANCH")),
  ("assert-type", true, true, Some("E_IMPLICIT_NIL_BRANCH")),
  ("let-bound-ret", true, true, Some("E_IMPLICIT_NIL_BRANCH")),
  ("let-bound-arg-defn", true, true, Some("E_IMPLICIT_NIL_BRANCH")),
  ("let-bound-ok-arg", true, true, Some("E_IMPLICIT_NIL_BRANCH")),
  ("let-bound-fn-literal", true, true, Some("E_IMPLICIT_NIL_BRANCH")),
  ("let-bound-list", true, true, Some("E_IMPLICIT_NIL_BRANCH")),
  ("let-cross-def", false, true, Some("E_IMPLICIT_NIL_BRANCH")),
  ("let-cross-def2", false, true, None),
  ("direct-cross-def", false, true, Some("E_IMPLICIT_NIL_BRANCH")),
  ("let-bound-nilq", false, true, Some("E_IMPLICIT_NIL_BRANCH")),
  ("let-bound-plus", true, true, Some("E_IMPLICIT_NIL_BRANCH")),
  ("ret-bool-ok", true, true, Some("E_IMPLICIT_NIL_BRANCH")),
  ("ret-string-niljoin-ok", true, true, Some("E_IMPLICIT_NIL_BRANCH")),
  ("ret-cond2", true, true, None),
  ("arg-defn-ok", true, true, Some("E_IMPLICIT_NIL_BRANCH")),
  ("arg-defn-niljoin-ok", true, true, Some("E_IMPLICIT_NIL_BRANCH")),
  ("arg-local-ok", true, true, Some("E_IMPLICIT_NIL_BRANCH")),
  ("arg-method-ok", true, true, Some("E_IMPLICIT_NIL_BRANCH")),
  ("struct-ctor-bad", true, true, Some("E_IMPLICIT_NIL_BRANCH")),
  ("struct-ctor-nil", true, true, Some("E_IMPLICIT_NIL_BRANCH")),
  ("struct-pct-nil", true, true, Some("E_IMPLICIT_NIL_BRANCH")),
  ("list-ret-ok", false, true, Some("E_IMPLICIT_NIL_BRANCH")),
  ("list-arg", false, true, Some("E_IMPLICIT_NIL_BRANCH")),
  ("tuple-arg", true, true, Some("E_IMPLICIT_NIL_BRANCH")),
  // 2-arg `if` yields `&unit` (not `nil`), so it cannot fill `List (JsNullish Number)`.
  ("list-arg-nullable", false, true, Some("E_IMPLICIT_NIL_BRANCH")),
  ("map-callback-ok", true, true, Some("E_IMPLICIT_NIL_BRANCH")),
  ("hof-ok", true, true, Some("E_IMPLICIT_NIL_BRANCH")),
  ("qfield-nilq", false, false, None),
  ("qfield-take-str", true, true, None),
  ("qfield-let-take-str", true, true, None),
  ("qfield-nil-option", false, false, None),
  ("qfield-js-present", true, true, None),
  ("qfield-js-nullish-option", true, true, None),
  ("qfield-str-concat", false, false, None),
  ("m-slice-ok", true, true, Some("E_IMPLICIT_NIL_BRANCH")),
  ("m-slice-bad", true, true, Some("E_IMPLICIT_NIL_BRANCH")),
  ("m-slice-ok2", true, true, Some("E_IMPLICIT_NIL_BRANCH")),
  ("local-ok", true, true, Some("E_IMPLICIT_NIL_BRANCH")),
  ("local-ret-typed-fn-literal", true, true, Some("E_IMPLICIT_NIL_BRANCH")),
  // 2-arg `if` false branch yields Unit (not nil), so it neither satisfies
  // JsNullish<Number> nor can be bridged via `nil->option`.
  ("n3-jsnullish-ret", false, true, None),
  ("n3-jsnullish-ret-join", false, false, None),
  ("n3-jsnullish-arg", false, true, Some("E_IMPLICIT_NIL_BRANCH")),
  ("n3-dynamic-ret", false, true, Some("E_IMPLICIT_NIL_BRANCH")),
  ("n3-let-value", false, true, Some("E_IMPLICIT_NIL_BRANCH")),
  ("n3-statement", false, false, None),
  ("n3-nil-option", false, true, Some("E_IMPLICIT_NIL_BRANCH")),
];

#[test]
fn nil_branch_contracts_keep_every_main_rejection() {
  run_with_large_stack(|| {
    let _strict = StrictTypesReset::enabled();
    let entries = load_fixture_entries("tests/fixtures/nil-branch-contracts.cirru");
    let mut mismatches = vec![];
    for (label, rejected_on_main, rejected, code) in NIL_BRANCH_CONTRACT_CASES {
      assert!(!rejected_on_main || *rejected, "{label}: a main rejection must stay rejected");
      let def = format!("case-{label}");
      let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);
      let _ = runner::preprocess::take_advisories();
      let result = runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &def, &warnings, &CallStackList::default());
      let actual_rejected = result.is_err() || !warnings.borrow().is_empty();
      let error_code = result.as_ref().err().and_then(|err| err.code.clone());
      let advisory = runner::preprocess::take_advisories()
        .iter()
        .find(|note| note.code() == Some("W_IMPLICIT_NIL_BRANCH"))
        .map(|note| note.code().unwrap_or_default().to_owned());
      let implicit_error = error_code.filter(|code| matches!(code.as_str(), "E_IMPLICIT_NIL_BRANCH" | "E_NIL_LITERAL_FORBIDDEN"));
      let actual_code = implicit_error.or(advisory);
      let code_matches = actual_code.as_deref() == *code
        || (*code == Some("E_IMPLICIT_NIL_BRANCH") && actual_code.as_deref() == Some("E_NIL_LITERAL_FORBIDDEN"));
      if actual_rejected != *rejected || !code_matches {
        mismatches.push(format!(
          "{label}: rejected={actual_rejected} (expected {rejected}), code={actual_code:?} (expected {code:?}), result={result:?}, warnings={:?}",
          warnings.borrow()
        ));
      }
    }
    assert!(mismatches.is_empty(), "{}", mismatches.join("\n"));
  });
}

#[test]
fn nil_option_rejects_missing_else_and_allows_nil_join() {
  run_with_large_stack(|| {
    let _strict = StrictTypesReset::enabled();
    for (label, snippet) in [
      (
        "direct-missing-else",
        "let\n    probe $ fn (flag)\n      hint-fn $ Fn Bool (-> (Option Number))\n      nil->option $ if flag 1\n  probe false",
      ),
      (
        "do-missing-else",
        "let\n    probe $ fn (flag)\n      hint-fn $ Fn Bool (-> (Option Number))\n      nil->option $ do (echo |a) (if flag 1)\n  probe false",
      ),
      (
        "let-missing-else",
        "let\n    probe $ fn (flag x)\n      hint-fn $ Fn Bool Dynamic (-> (Option Number))\n      nil->option $ let ((y x)) (if flag y)\n  probe false 42",
      ),
      (
        "nested-missing-else-in-nil-join",
        "let\n    probe $ fn (flag1 flag2)\n      hint-fn $ Fn Bool Bool (-> (Option Number))\n      nil->option $ if flag1 (if flag2 1) nil\n  probe true false",
      ),
      (
        "true-nil-join-false-missing-else",
        "let\n    probe $ fn (a b c)\n      hint-fn $ Fn Bool Bool Bool (-> (Option Number))\n      nil->option $ if a (if b 1 nil) (if c 2)\n  probe false false false",
      ),
      (
        "outer-missing-else-wrapping-nil-join",
        "let\n    probe $ fn (a b)\n      hint-fn $ Fn Bool Bool (-> (Option Number))\n      nil->option $ if a (if b 1 nil)\n  probe false true",
      ),
      (
        "match-nil-join-then-missing-else",
        "let\n    probe $ fn (opt b c)\n      hint-fn $ Fn (Option Number) Bool Bool (-> (Option Number))\n      nil->option\n        match opt\n          (:some v) (if b v nil)\n          (:none) (if c 2)\n  probe None false false",
      ),
      (
        "nullable-arg-inside-missing-else",
        "let\n    probe $ fn (a nullable-val)\n      hint-fn $ Fn Bool (JsNullish Number) (-> (Option Number))\n      nil->option $ if a nullable-val\n  probe false nil",
      ),
      (
        "nil-inside-missing-else",
        "let\n    probe $ fn (flag)\n      hint-fn $ Fn Bool (-> (Option Number))\n      nil->option $ if flag nil\n  probe false",
      ),
    ] {
      let entries = load_snippet_entries(snippet);
      let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);
      let err = runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default())
        .expect_err(&format!("{label}: missing-else `if` yields &unit and must not pass nil->option"));
      assert_eq!(err.code.as_deref(), Some("E_IMPLICIT_NIL_BRANCH"), "{label}: {err:?}");
      assert!(err.msg.contains("&unit") && err.msg.contains("nil->option"), "{label}: {err:?}");
    }

    {
      let _no_audit = ProofAuditReset::disabled();
      let unresolved_entries = load_snippet_entries(
        "let\n    probe $ fn (outer inner)\n      hint-fn $ Fn Bool Bool (-> (Option Dynamic))\n      nil->option $ if outer (if inner 1 :other)\n  probe false true",
      );
      let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);
      let err = runner::preprocess::ensure_ns_def_compiled(
        &unresolved_entries.init_ns,
        &unresolved_entries.init_def,
        &warnings,
        &CallStackList::default(),
      )
      .expect_err("unresolved taken branch in 2-arg `if` under nil->option must fail even with proof audit disabled");
      assert_eq!(err.code.as_deref(), Some("E_IMPLICIT_NIL_BRANCH"), "{err:?}");
    }

    let both_nil_entries = load_snippet_entries(
      "let\n    probe $ fn (flag)\n      hint-fn $ Fn Bool (-> (Option Number))\n      nil->option $ if flag nil nil\n  [] (probe true) (probe false)",
    );
    let both_nil_warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);
    runner::preprocess::ensure_ns_def_compiled(
      &both_nil_entries.init_ns,
      &both_nil_entries.init_def,
      &both_nil_warnings,
      &CallStackList::default(),
    )
    .expect("explicit two-branch nil through nil->option should preprocess");
    assert!(both_nil_warnings.borrow().is_empty(), "{:?}", both_nil_warnings.borrow());
    let both_nil_value =
      calcit::run_program(both_nil_entries.init_ns, both_nil_entries.init_def, &[]).expect("explicit two-branch nil should run");
    assert_eq!(both_nil_value.to_string(), "([] (%:: 'Option :none) (%:: 'Option :none))");

    for (label, snippet) in [
      (
        "direct-nil-join",
        "let\n    probe $ fn (flag)\n      hint-fn $ Fn Bool (-> (Option Number))\n      nil->option $ if flag 1 nil\n  [] (probe true) (probe false)",
      ),
      (
        "nested-if-both-nil-joins",
        "let\n    probe $ fn (a b c)\n      hint-fn $ Fn Bool Bool Bool (-> (Option Number))\n      nil->option $ if a (if b 1 nil) (if c 2 nil)\n  [] (probe true true false) (probe false false false)",
      ),
      (
        "match-all-nil-joins",
        "let\n    probe $ fn (opt b c)\n      hint-fn $ Fn (Option Number) Bool Bool (-> (Option Number))\n      nil->option\n        match opt\n          (:some v) (if b v nil)\n          (:none) (if c 2 nil)\n  [] (probe (Some 1) true false) (probe None false false)",
      ),
    ] {
      let ok_entries = load_snippet_entries(snippet);
      let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);
      runner::preprocess::ensure_ns_def_compiled(&ok_entries.init_ns, &ok_entries.init_def, &warnings, &CallStackList::default())
        .unwrap_or_else(|err| panic!("{label}: explicit nil join through nil->option should preprocess: {err:?}"));
      assert!(warnings.borrow().is_empty(), "{label}: {:?}", warnings.borrow());
      let value = calcit::run_program(ok_entries.init_ns, ok_entries.init_def, &[])
        .unwrap_or_else(|err| panic!("{label}: explicit nil join program should run: {err:?}"));
      assert!(
        value.to_string().contains(":some 1") && value.to_string().contains(":none"),
        "{label}: {value}"
      );
    }
  });
}

#[test]
fn dynamic_returns_and_top_level_defs_reject_two_arg_if_while_allowing_unit_and_nil_join() {
  run_with_large_stack(|| {
    injection::inject_platform_apis();
    let _strict = StrictTypesReset::enabled();
    for (label, snippet, target_def) in [
      (
        "dynamic-return-missing-else",
        "defn probe (flag)\n  hint-fn $ Fn Bool (-> Dynamic)\n  if flag 1\n\ndefn main! () (probe true)",
        "probe",
      ),
      (
        "def-initializer-missing-else",
        "def bad-val $ if (> 2 1) 1\n\ndefn main! () bad-val",
        "bad-val",
      ),
    ] {
      let entries = load_snippet_entries(snippet);
      let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);
      let err = runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, target_def, &warnings, &CallStackList::default())
        .expect_err(&format!("{label} must reject 2-arg if in value position"));
      assert_eq!(err.code.as_deref(), Some("E_IMPLICIT_NIL_BRANCH"), "{label}: {err:?}");
    }

    for (label, snippet, target_def) in [
      (
        "dynamic-return-explicit-nil-join",
        "defn probe (flag)\n  hint-fn $ Fn Bool (-> Dynamic) (:open :host)\n  if flag 1 nil\n\ndefn main! () (probe true)",
        "probe",
      ),
      (
        "dynamic-return-unit-only-if",
        "defn probe (flag)\n  hint-fn $ Fn Bool (-> Dynamic)\n  if flag $ println |ok\n\ndefn main! () (probe true)",
        "probe",
      ),
      (
        "def-initializer-explicit-else",
        "def ok-val $ if (> 2 1) 1 0\n\ndefn main! () ok-val",
        "ok-val",
      ),
      (
        "def-initializer-unit-when",
        "def ok-unit $ when (> 2 1) (println |ok)\n\ndefn main! () ok-unit",
        "ok-unit",
      ),
    ] {
      let entries = load_snippet_entries(snippet);
      let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);
      runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, target_def, &warnings, &CallStackList::default())
        .unwrap_or_else(|err| panic!("{label} should remain valid: {err:?}"));
      assert!(warnings.borrow().is_empty(), "{label}: {:?}", warnings.borrow());
    }

    // `deftype` aliases for `JsNullish` and `Dynamic` must select the same nil policy as
    // their inline expansions, while keeping the original alias in schema proof diagnostics.
    {
      let mut snapshot = snapshot::Snapshot::default();
      let mut file = snapshot::create_file_from_snippet(
        "deftype MaybeNumber $ JsNullish Number\ndeftype DynAlias Dynamic\ndef good-maybe $ if (> 1 2) 7 nil\ndef bad-maybe-payload $ if (> 1 2) |bad nil\ndef good-dyn $ if (> 1 2) 7 nil\ndef bad-dyn $ if (> 1 2) 7\n\ndefn main! () good-maybe",
      )
      .expect("deftype MaybeNumber snippet should parse");
      let maybe_schema = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("MaybeNumber"), Arc::new(vec![])));
      let dyn_schema = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("DynAlias"), Arc::new(vec![])));
      file.defs.get_mut("good-maybe").expect("good-maybe").schema = maybe_schema.clone();
      file.defs.get_mut("bad-maybe-payload").expect("bad-maybe-payload").schema = maybe_schema;
      file.defs.get_mut("good-dyn").expect("good-dyn").schema = dyn_schema.clone();
      file.defs.get_mut("bad-dyn").expect("bad-dyn").schema = dyn_schema;
      file.defs.get_mut("main!").expect("main!").schema = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
        open_reason: Default::default(),
        cases: Default::default(),
        guard: None,
        runtime_arity: None,
        generics: Arc::new(vec![]),
        where_bounds: Arc::new(vec![]),
        arg_types: vec![],
        return_type: Arc::new(CalcitTypeAnnotation::Dynamic),
        fn_kind: calcit::calcit::SchemaKind::Fn,
        rest_type: None,
        features: Arc::new(HashSet::new()),
      })));
      snapshot.files.insert("app.main".to_owned(), file);
      let entries = prepare_snapshot_entries(snapshot);

      let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);
      let maybe_err = runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, "good-maybe", &warnings, &CallStackList::default())
        .expect_err("top-level def with bare nil must fail E_NIL_LITERAL_FORBIDDEN in 0.64.0");
      assert_eq!(maybe_err.code.as_deref(), Some("E_NIL_LITERAL_FORBIDDEN"), "{maybe_err:?}");

      let bad_maybe_err =
        runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, "bad-maybe-payload", &warnings, &CallStackList::default())
          .expect_err("top-level def with bare nil must fail E_NIL_LITERAL_FORBIDDEN in 0.64.0");
      assert_eq!(bad_maybe_err.code.as_deref(), Some("E_NIL_LITERAL_FORBIDDEN"), "{bad_maybe_err:?}");

      let dyn_err = runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, "good-dyn", &warnings, &CallStackList::default())
        .expect_err("top-level def with bare nil must fail E_NIL_LITERAL_FORBIDDEN in 0.64.0");
      assert_eq!(dyn_err.code.as_deref(), Some("E_NIL_LITERAL_FORBIDDEN"), "{dyn_err:?}");

      let dyn_err = runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, "bad-dyn", &warnings, &CallStackList::default())
        .expect_err("deftype DynAlias def must reject missing-else 2-arg if");
      assert_eq!(dyn_err.code.as_deref(), Some("E_IMPLICIT_NIL_BRANCH"), "{dyn_err:?}");
    }
  });
}

#[test]
fn unit_return_rejects_value_if_branches_even_without_proof_audit() {
  run_with_large_stack(|| {
    let _strict = StrictTypesReset::enabled();
    let _no_audit = ProofAuditReset::disabled();
    for (label, snippet) in [
      (
        "dynamic-missing-else",
        "let\n    probe-dyn $ fn (flag x)\n      hint-fn $ Fn Bool Dynamic (-> Unit)\n      if flag x\n  probe-dyn true 42",
      ),
      (
        "generic-missing-else",
        "let\n    probe-generic $ fn (flag x)\n      hint-fn $ Fn Bool T (-> Unit) (:generics T)\n      if flag x\n  probe-generic true 42",
      ),
      (
        "let-bound-dynamic-missing-else",
        "let\n    probe-let $ fn (flag x)\n      hint-fn $ Fn Bool Dynamic (-> Unit)\n      let ((y x)) (if flag y)\n  probe-let true 42",
      ),
      (
        "do-tail-missing-else",
        "let\n    probe-do $ fn (flag x)\n      hint-fn $ Fn Bool Dynamic (-> Unit)\n      do (echo |ok) (if flag x)\n  probe-do true 42",
      ),
      (
        "match-branch-missing-else",
        "let\n    probe-match $ fn (opt x)\n      hint-fn $ Fn (Option Number) Dynamic (-> Unit)\n      match opt\n        (:some v) (if (> v 0) x)\n        (:none) &unit\n  probe-match (Some 1) 42",
      ),
      (
        "try-body-missing-else",
        "let\n    probe-try $ fn (flag x)\n      hint-fn $ Fn Bool Dynamic (-> Unit)\n      try (if flag x) (fn (_e) &unit)\n  probe-try true 42",
      ),
      (
        "nil-missing-else-unit-return",
        "let\n    probe-nil $ fn (flag)\n      hint-fn $ Fn Bool (-> Unit)\n      if flag nil\n  probe-nil true",
      ),
      (
        "unresolved-branch-missing-else-unit-return",
        "let\n    probe-unresolved $ fn (outer inner)\n      hint-fn $ Fn Bool Bool (-> Unit)\n      if outer (if inner 1 :other)\n  probe-unresolved true true",
      ),
    ] {
      let entries = load_snippet_entries(snippet);
      let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);
      let err = runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default())
        .expect_err(&format!("{label}: value-producing if branch must not return from -> Unit"));
      assert_eq!(err.code.as_deref(), Some("E_IMPLICIT_NIL_BRANCH"), "{label}: {err:?}");
    }

    for (label, snippet) in [
      (
        "if-unit-call",
        "let\n    emit! $ fn (m) (hint-fn $ Fn String (-> Unit)) &unit\n    probe $ fn (flag)\n      hint-fn $ Fn Bool (-> Unit)\n      if flag (emit! |ok)\n  probe false",
      ),
      (
        "when-unit-call",
        "let\n    emit! $ fn (m) (hint-fn $ Fn String (-> Unit)) &unit\n    probe $ fn (flag)\n      hint-fn $ Fn Bool (-> Unit)\n      when flag (emit! |ok)\n  probe false",
      ),
      (
        "when-not-unit-call",
        "let\n    emit! $ fn (m) (hint-fn $ Fn String (-> Unit)) &unit\n    probe $ fn (flag)\n      hint-fn $ Fn Bool (-> Unit)\n      when-not flag (emit! |ok)\n  probe true",
      ),
      (
        "if-not-unit-call",
        "let\n    emit! $ fn (m) (hint-fn $ Fn String (-> Unit)) &unit\n    probe $ fn (flag)\n      hint-fn $ Fn Bool (-> Unit)\n      if-not flag (emit! |ok)\n  probe true",
      ),
      (
        "if-diverge",
        "let\n    probe $ fn (flag)\n      hint-fn $ Fn Bool (-> Unit)\n      if flag (raise |boom)\n  probe false",
      ),
      (
        "statement-before-unit",
        "let\n    probe $ fn (flag)\n      hint-fn $ Fn Bool (-> Unit)\n      do (if flag 42) &unit\n  probe true",
      ),
      (
        "tail-recur-unit",
        "let\n    emit! $ fn (n) (hint-fn $ Fn Number (-> Unit)) &unit\n    loop! $ fn (i)\n      hint-fn $ Fn Number (-> Unit)\n      if (< i 3) $ do (emit! i) (recur (+ i 1))\n  loop! 0",
      ),
    ] {
      let entries = load_snippet_entries(snippet);
      let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);
      runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default())
        .unwrap_or_else(|err| panic!("{label}: valid statement-position / Unit if should pass: {err:?}"));
      assert!(warnings.borrow().is_empty(), "{label}: {:?}", warnings.borrow());
    }
  });
}

#[test]
fn unwrap_or_nil_on_an_open_option_reports_the_erasure() {
  run_with_large_stack(|| {
    let entries = load_snippet_entries(
      "let\n    erase-method $ fn (m)\n      hint-fn $ Fn (Map Tag Dynamic) (-> Dynamic)\n      .unwrap-or (get m :a) nil\n    erase-postfix $ fn (m)\n      hint-fn $ Fn (Map Tag Dynamic) (-> Dynamic)\n      let\n          a $ get m :a\n        a .unwrap-or nil\n    erase-call $ fn (m)\n      hint-fn $ Fn (Map Tag Dynamic) (-> Dynamic)\n      option:unwrap-or (get m :a) nil\n    erase-match $ fn (m)\n      hint-fn $ Fn (Map Tag Dynamic) (-> Dynamic)\n      match (get m :a)\n        (:some v) v\n        (:none) nil\n    keep-match $ fn (m)\n      hint-fn $ Fn (Map Tag Dynamic) (-> Dynamic)\n      match (get m :a)\n        (:some v) v\n        (:none) 0\n    to-host $ fn (m)\n      hint-fn $ Fn (Map Tag Dynamic)\n        -> $ JsNullish Dynamic\n      .unwrap-or (get m :a) nil\n    keep-option $ fn (m)\n      hint-fn $ Fn (Map Tag Dynamic) (-> Dynamic)\n      get m :a\n    with-default $ fn (m)\n      hint-fn $ Fn (Map Tag Dynamic) (-> Dynamic)\n      .unwrap-or (get m :a) 0\n  [] erase-method erase-postfix erase-call erase-match keep-match to-host keep-option with-default",
    );
    let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);
    let _ = runner::preprocess::take_advisories();

    runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default())
      .expect("erasing an Option to nil should preprocess");

    // The erasure is not a preprocess warning: it is collected with the
    // advisories, and the check splits it out as a blocking error (#2124).
    let warnings = warnings.borrow();
    assert!(
      warnings.iter().all(|warning| warning.code() != Some("E_OPTION_ERASED_TO_NIL")),
      "{warnings:?}"
    );
    let advisories = runner::preprocess::take_advisories();
    let erased = advisories
      .iter()
      .filter(|advisory| advisory.code() == Some("E_OPTION_ERASED_TO_NIL"))
      .collect::<Vec<_>>();
    // The method in both call forms, the direct call and the `(:none) nil` branch report; keeping
    // the Option, choosing a concrete default or declaring a `JsNullish`
    // return for a host does not.
    assert_eq!(erased.len(), 4, "{advisories:?}");
    assert!(erased[0].message().contains("back into nil"), "{erased:?}");
  });
}

#[test]
fn percent_struct_literal_on_a_named_defstruct_is_an_advisory() {
  run_with_large_stack(|| {
    let entries = load_snippet_entries(
      "defstruct Point (:x Number) (:y Number)\ndefstruct LocalBox (:z Number)\ndefn main! ()\n  let\n      a $ %{} Point (:x 1) (:y 2)\n      b $ Point :x 1 :y 2\n      L LocalBox\n      c $ %{} L (:z 1)\n      d $ %{} _ (:z 1)\n    [] a b c d",
    );
    let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);
    let _ = runner::preprocess::take_advisories();

    runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default())
      .expect("`%{}` on a known Struct should still preprocess");

    let advisories = runner::preprocess::take_advisories();
    let notes = advisories
      .iter()
      .filter(|advisory| advisory.code() == Some("E_LEGACY_DYNAMIC_STYLE"))
      .map(|advisory| advisory.message().to_owned())
      .collect::<Vec<_>>();
    // All three written `%{}` forms (`%{} Point`, dynamic `%{} L`, and `%{} _`)
    // report `E_LEGACY_DYNAMIC_STYLE`, while the direct constructor `Point :x 1 :y 2`
    // (which lowers internally through `%{}`) is not noted.
    assert_eq!(notes.len(), 3, "{advisories:?}");
    assert!(
      notes
        .iter()
        .any(|note| note.contains("`Point :x … :y …`") && note.contains("named-struct-constructor-v1")),
      "{notes:?}"
    );
    assert!(notes.iter().any(|note| note.contains("dynamic `%{}`")), "{notes:?}");
    assert!(notes.iter().any(|note| note.contains("`%{} _`")), "{notes:?}");
    assert!(
      warnings
        .borrow()
        .iter()
        .all(|warning| warning.code() != Some("E_LEGACY_DYNAMIC_STYLE")),
      "the advisory belongs to the post-preprocess advisory partition"
    );
    let (blocking, _) = runner::preprocess::split_blocking_advisories(advisories);
    assert!(
      blocking.iter().any(|advisory| advisory.code() == Some("E_LEGACY_DYNAMIC_STYLE")),
      "known-struct `%{{}}` must block strict checks: {blocking:?}"
    );
  });
}

#[test]
fn bare_enum_and_loose_struct_are_banned_in_user_code() {
  run_with_large_stack(|| {
    for (label, snippet, expected_fragment) in [
      ("bare-enum", "defn main! ()\n  :: :ok 1", "bare `::`"),
      ("loose-struct", "defn main! ()\n  ?{} :x 1", "`?{}`"),
      (
        "dynamic-percent-struct",
        "defstruct Box (:x Number)\ndefn main! ()\n  let ((proto Box))\n    %{} proto (:x 1)",
        "dynamic `%{}`",
      ),
    ] {
      let entries = load_snippet_entries(snippet);
      let err = run_check_only(&entries).expect_err(&format!("{label} must be rejected in user code"));
      assert!(err.contains("E_LEGACY_DYNAMIC_STYLE"), "{label}: {err}");
      assert!(
        err.contains(expected_fragment) || err.contains("E_LEGACY_DYNAMIC_STYLE"),
        "{label}: {err}"
      );
    }
  });
}

#[test]
fn legacy_decoder_target_type_blocks_checks() {
  run_with_large_stack(|| {
    let entries = load_snippet_entries(
      "let\n    xs $ decode-map-as ([] 1 2) $ :: 'List 'Number\n    n $ parse-cirru-edn-as |1 :number\n    ys $ decode-map-as ([] 1 2) $ quote $ List Number\n  [] xs n ys",
    );
    let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);
    let _ = runner::preprocess::take_advisories();

    runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default())
      .expect("a legacy decoder target type still preprocesses so diagnostics can report");

    let advisories = runner::preprocess::take_advisories();
    let legacy = advisories
      .iter()
      .filter(|advisory| advisory.code() == Some("E_LEGACY_TYPE_SYNTAX"))
      .map(|advisory| advisory.message().to_owned())
      .collect::<Vec<_>>();
    // The compact `quote $ List Number` target is already canonical.
    assert_eq!(legacy.len(), 2, "{advisories:?}");
    assert!(legacy[0].contains("quote $ List Number"), "{legacy:?}");
    assert!(legacy[1].contains("'Number"), "{legacy:?}");
    let (blocking, _) = runner::preprocess::split_blocking_advisories(advisories);
    assert_eq!(
      blocking
        .iter()
        .filter(|advisory| advisory.code() == Some("E_LEGACY_TYPE_SYNTAX"))
        .count(),
      2,
      "legacy decoder target types must block checks: {blocking:?}"
    );
  });
}

#[test]
fn legacy_quoted_declaration_types_are_rejected() {
  let mut file = snapshot::create_file_from_snippet(
    "defstruct Point (:x 'Number) (:y Number)\n\ndefenum Shape (:circle 'Number) (:none)\n\ndefunion Input 'String Number\n\ndefstruct Box (:items $ quote $ List Number)\n\ndefunion Pair String $ quote $ List Number\n\ndefn main! () $ let\n    Local $ defstruct Local (:v 'String)\n  , Local",
  )
  .expect("test snippet should parse");
  file.defs.get_mut("main!").expect("main! def").tests.push(snapshot::TestEntry {
    name: "legacy".into(),
    code: cirru_parser::parse("do $ defunion T 'String Number").expect("test code")[0].to_owned(),
    tags: HashSet::new(),
    expect_trap: None,
  });
  let mut snapshot = snapshot::Snapshot::default();
  snapshot.files.insert("app.main".to_owned(), file);
  let namespaces = HashSet::from(["app.main".to_owned()]);

  let hits = snapshot::collect_legacy_quoted_declaration_hits(&snapshot, &namespaces);
  let messages = hits.iter().map(|hit| hit.message()).collect::<Vec<_>>();
  // Bare names and compound `quote $ List Number` types are already canonical.
  assert_eq!(hits.len(), 5, "{messages:?}");
  let rewritten = hits.iter().map(|hit| hit.rewritten.as_str()).collect::<Vec<_>>();
  assert_eq!(
    rewritten,
    [
      "defunion Input String Number",
      "defstruct Point (:x Number) (:y Number)",
      "defenum Shape (:circle Number) (:none)",
      "defstruct Local (:v String)",
      "defunion T String Number",
    ],
    "{messages:?}"
  );
  assert!(
    hits[..3].iter().all(|hit| hit.coord.is_empty()),
    "top-level declarations sit at the root of their own CodeEntry"
  );
  assert!(
    hits[3..].iter().all(|hit| !hit.coord.is_empty()),
    "nested declarations point inside their enclosing form"
  );
  assert!(
    messages
      .iter()
      .all(|message| message.contains("E_LEGACY_TYPE_SYNTAX") && message.contains("calcit <snapshot> edit format")),
    "{messages:?}"
  );

  // `edit format` rewrites all of them, tests included.
  snapshot::canonicalize_snapshot_type_syntax(&mut snapshot);
  let left = snapshot::collect_legacy_quoted_declaration_hits(&snapshot, &namespaces);
  assert!(left.is_empty(), "{left:?}");
}

#[test]
fn option_erased_to_nil_is_exempt_only_as_a_direct_host_argument() {
  run_with_large_stack(|| {
    let entries = load_fixture_entries("calcit/type-fail/option-nil-host-position.cirru");
    let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);
    let _ = runner::preprocess::take_advisories();

    runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default())
      .expect("host-position fixture should preprocess");

    let advisories = runner::preprocess::take_advisories();
    let mut erased = advisories
      .iter()
      .filter(|advisory| advisory.code() == Some("E_OPTION_ERASED_TO_NIL"))
      .map(|advisory| advisory.location().def.to_string())
      .collect::<Vec<_>>();
    erased.sort();
    // A `js/` call, native and external-object method calls (prefix and
    // postfix), a host-property `set!`, an argument for a `JsNullish`
    // parameter and a `(:none) nil` branch that is the host argument stay
    // quiet, and so does a host argument reached through an `if` branch, a
    // `let` tail or a macro expansion (#2565); the `:js-ffi` feature alone
    // does not exempt a nil tested by business code, bound to a local,
    // `set!` on a local, passed to an ordinary parameter or consumed by an
    // ordinary call before the host sees it. A local function named `do` is
    // such an ordinary call; a postfix receiver is a host value like an argument.
    assert_eq!(
      erased,
      [
        "bound-in-ffi",
        "business-in-ffi",
        "local-do-before-host",
        "local-set-in-ffi",
        "to-plain-param",
        "wrapped-before-host"
      ],
      "{advisories:?}"
    );
  });
}

/// #2565: a consumer that only tests the erased value gets an exact
/// `match` rewrite in the hint; any other consumer keeps the general advice.
#[test]
fn option_erased_to_nil_suggests_rewrites_that_keep_results() {
  run_with_large_stack(|| {
    let entries = load_snippet_entries(
      "let\n    with-or $ fn (m)\n      hint-fn $ Fn (Map Tag Dynamic) (-> Dynamic)\n      or (.unwrap-or (get m :a) nil) 1\n    with-if $ fn (m)\n      hint-fn $ Fn (Map Tag Dynamic) (-> String)\n      if (.unwrap-or (get m :a) nil) |yes |no\n    with-nil $ fn (m)\n      hint-fn $ Fn (Map Tag Dynamic) (-> Bool)\n      nil? $ (get m :a) .unwrap-or nil\n    with-match $ fn (m d)\n      hint-fn $ Fn (Map Tag Dynamic) String (-> Dynamic)\n      or\n        match (get m :a)\n          (:some x) (str x)\n          (:none) nil\n        , d\n    with-capture $ fn (m v)\n      hint-fn $ Fn (Map Tag Dynamic) Dynamic (-> Dynamic)\n      or (.unwrap-or (get m :a) nil) v |z\n    shadowed $ fn (m x)\n      hint-fn $ Fn (Map Tag Dynamic) String (-> Dynamic)\n      or\n        match (get m :a)\n          (:some x) (str x)\n          (:none) nil\n        , x\n    with-str $ fn (m)\n      hint-fn $ Fn (Map Tag Dynamic) (-> String)\n      str $ .unwrap-or (get m :a) nil\n  [] with-or with-if with-nil with-match with-capture shadowed with-str",
    );
    let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);
    let _ = runner::preprocess::take_advisories();

    runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default())
      .expect("erasing an Option to nil should preprocess");

    let advisories = runner::preprocess::take_advisories();
    let hints = advisories
      .iter()
      .filter(|advisory| advisory.code() == Some("E_OPTION_ERASED_TO_NIL"))
      .map(|advisory| advisory.hint().map(str::to_owned))
      .collect::<Vec<_>>();
    assert_eq!(
      hints,
      [
        // Under strict Bool, `if` / `or` cannot consume arbitrary Dynamic payloads,
        // so Option erasure rewrite hints stay limited to predicate consumers (`nil?` / `non-nil?`).
        None,
        None,
        Some("rewrite `nil? $ (get m :a) .unwrap-or nil` as `match (get m :a) ((:some v) (nil? v)) $ (:none) true`".to_owned()),
        None,
        None,
        None,
        // `str` turns nil into text, so no rewrite keeps its result.
        None,
      ],
      "{advisories:?}"
    );
  });
}

/// #2565: the rewrite reads `or` as the core macro; a local `or` gets none,
/// and so does an `if` without an else branch, whose rewrite would keep a
/// `(:none) nil` branch.
#[test]
fn option_erased_to_nil_rewrites_only_core_consumers() {
  run_with_large_stack(|| {
    let entries = load_snippet_entries(
      "let\n    or $ fn (a b)\n      hint-fn $ Fn Dynamic Dynamic (-> Dynamic)\n      , b\n    local-or $ fn (m)\n      hint-fn $ Fn (Map Tag Dynamic) (-> Dynamic)\n      or (.unwrap-or (get m :a) nil) 1\n    bare-if $ fn (m)\n      hint-fn $ Fn (Map Tag Dynamic) (-> Dynamic)\n      if (.unwrap-or (get m :a) nil) |yes\n  [] local-or bare-if",
    );
    let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);
    let _ = runner::preprocess::take_advisories();

    runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default())
      .expect("erasing an Option to nil should preprocess");

    let advisories = runner::preprocess::take_advisories();
    let hints = advisories
      .iter()
      .filter(|advisory| advisory.code() == Some("E_OPTION_ERASED_TO_NIL"))
      .map(|advisory| advisory.hint().map(str::to_owned))
      .collect::<Vec<_>>();
    assert_eq!(hints, [None, None], "{advisories:?}");
  });
}

#[test]
fn option_erased_in_a_js_nullish_function_initializer_is_not_exempt() {
  run_with_large_stack(|| {
    let entries = load_snippet_entries(
      "let\n    to-host-let $ fn (m)\n      hint-fn $ Fn (Map Tag Dynamic)\n        -> $ JsNullish Dynamic\n      let\n          x 1\n        .unwrap-or (get m :a) nil\n    to-host-do $ fn (m)\n      hint-fn $ Fn (Map Tag Dynamic)\n        -> $ JsNullish Dynamic\n      do 1 $ .unwrap-or (get m :a) nil\n    to-host-match $ fn (m)\n      hint-fn $ Fn (Map Tag Dynamic)\n        -> $ JsNullish Dynamic\n      match (get m :a)\n        (:some v) v\n        (:none) nil\n    business-in-nullish $ fn (m)\n      hint-fn $ Fn (Map Tag Dynamic)\n        -> $ JsNullish Dynamic\n      let\n          ignored $ .unwrap-or (get m :a) nil\n        , nil\n  [] to-host-let to-host-do to-host-match business-in-nullish",
    );
    let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);
    let _ = runner::preprocess::take_advisories();

    runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default())
      .expect("an Option erasure inside a nullish-returning function should preprocess");

    let advisories = runner::preprocess::take_advisories();
    let erased = advisories
      .iter()
      .filter(|advisory| advisory.code() == Some("E_OPTION_ERASED_TO_NIL"))
      .collect::<Vec<_>>();
    assert_eq!(erased.len(), 1, "{advisories:?}");
    assert_eq!(erased[0].location().def.as_ref(), "main!", "{advisories:?}");
    // The sole advisory must point inside `business-in-nullish`'s let
    // initializer. This also proves that the three other tail-return forms
    // (let, do, and match) remain exempt.
    assert_eq!(
      erased[0].location().coord.as_ref(),
      &vec![3, 1, 3, 1, 3, 1, 0, 1, 1, 1],
      "{advisories:?}"
    );
  });
}

/// #2233: legacy `Optional<T>` was removed in 0.33.0. Loading a Snapshot that
/// still spells it fails once with `E_LEGACY_OPTIONAL_TYPE`, listing every
/// position (struct fields, enum payloads, a `def` value schema, a local
/// `hint-fn`, `assert-type` and a decoder target) while the `Option<T>` forms
/// stay unlisted.
#[test]
fn legacy_optional_is_rejected_when_loading() {
  let path = "tests/fixtures/legacy-optional-advisory.cirru";
  let content = fs::read_to_string(path).expect("read fixture");
  let data = cirru_edn::parse(&content).expect("parse fixture");
  let error = snapshot::load_snapshot_data(&data, path).expect_err("legacy Optional must fail the load");
  assert!(
    error.contains("[E_LEGACY_OPTIONAL_TYPE]") && error.contains("removed in 0.33.0"),
    "{error}"
  );
  for listed in [
    "legacy-optional-advisory.main/Box `Optional Number`",
    "legacy-optional-advisory.main/Choice `Optional String`",
    "legacy-optional-advisory.main/fallback :schema `Optional Number`",
    "legacy-optional-advisory.main/use-assert-type `Optional Number`",
    "legacy-optional-advisory.main/use-decoder `:: 'Optional 'Number`",
    "legacy-optional-advisory.main/use-hint-fn `Optional Number`",
  ] {
    assert!(error.contains(listed), "missing `{listed}`: {error}");
  }
  assert!(!error.contains("OptionBox") && !error.contains("use-option-hint"), "{error}");
}

#[test]
fn constant_truthy_conditions_report_with_replacement_guidance() {
  run_with_large_stack(|| {
    let entries = load_snippet_entries(
      "let\n    xs $ [] 1 2\n    s |text\n    n? $ = 1 1\n  [] (if (count xs) |non-empty |empty) (if s |yes |no) (when (count xs) |some) (and (count xs) n?) (or s |fallback) (if (empty? xs) |a |b) (if (> (count xs) 0) |a |b) (and n? (count xs)) (if n? |a |b) (if s s false)",
    );
    let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);

    runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default())
      .expect("constant-truthy conditions should preprocess with warnings");

    let warnings = warnings.borrow();
    let truthy = warnings
      .iter()
      .filter(|warning| warning.code() == Some("E_CONSTANT_TRUTHY_CONDITION"))
      .collect::<Vec<_>>();
    // Every constant-truthy operand across `if`, `when`, `and`, and `or`
    // (including value-looking fallbacks like `|fallback` and tail `(count xs)`)
    // reports `E_CONSTANT_TRUTHY_CONDITION`; only the Bool tests stay quiet.
    assert_eq!(truthy.len(), 8, "expected eight constant-truthy conditions, got: {warnings:?}");
    assert_eq!(
      truthy.iter().filter(|warning| warning.message().contains("type Number")).count(),
      4,
      "{truthy:?}"
    );
    assert_eq!(
      truthy
        .iter()
        .filter(|warning| warning.message().contains("type String") && warning.message().contains("`blank?`"))
        .count(),
      4,
      "{truthy:?}"
    );
    assert_eq!(
      truthy.iter().filter(|warning| warning.message().contains("always taken")).count(),
      4,
      "{truthy:?}"
    );
    assert_eq!(
      truthy
        .iter()
        .filter(|warning| warning.message().contains("`and` operand has type"))
        .count(),
      2,
      "{truthy:?}"
    );
    assert_eq!(
      truthy
        .iter()
        .filter(|warning| warning.message().contains("`or` operand has type"))
        .count(),
      2,
      "{truthy:?}"
    );
  });
}

/// `&enum:nth` accepts nominal enum receivers without warnings (#2181).
#[test]
fn strict_type_fail_enum_primitives_accept_nominal_enum_receivers() {
  run_with_large_stack(|| {
    let _strict = StrictTypesReset::enabled();
    for source in ["&enum:nth (Option :some 1) 1", "&enum:nth (Result :ok 1) 1"] {
      let accepted = load_snippet_entries(source);
      let warnings = RefCell::new(vec![]);
      runner::preprocess::ensure_ns_def_compiled(&accepted.init_ns, &accepted.init_def, &warnings, &CallStackList::default())
        .expect("a nominal enum receiver should preprocess");
      assert!(
        warnings.borrow().is_empty(),
        "`{source}` should stay clean: {:?}",
        warnings.borrow()
      );
    }
  });
}

#[test]
fn generic_return_kind_guard_cannot_forge_payload_type() {
  run_with_large_stack(|| {
    let _strict = StrictTypesReset::enabled();
    let forge = |branch: &str| {
      format!(
        "let\n    forge $ fn (x)\n      hint-fn $ Fn T (-> T) (:generics T)\n      if (list? x) {branch} $ raise |expected-list\n  , &unit"
      )
    };
    // A kind guard on `x: T` says nothing about the members `T` was bound to.
    for branch in ["([] |wrong)", "(let ((y ([] |wrong))) y)"] {
      let entries = load_snippet_entries(&forge(branch));
      let error = runner::preprocess::ensure_ns_def_compiled(
        &entries.init_ns,
        &entries.init_def,
        &RefCell::new(vec![]),
        &CallStackList::default(),
      )
      .expect_err("a forged List payload must not prove the generic return");
      assert!(
        matches!(error.code.as_deref(), Some("E_FN_RETURN_UNPROVEN" | "E_ERASED_GENERIC_RELATION")),
        "{branch}: {error}"
      );
      let location = error
        .location
        .as_ref()
        .expect("the producer diagnostic must keep its source location");
      assert_eq!(location.ns.as_ref(), "app.main", "{error}");
      assert_eq!(location.def.as_ref(), "main!", "{error}");
    }
    // Returning the guarded input itself, or a local alias of it, keeps `T`.
    for branch in ["x", "(let ((y x)) y)"] {
      let entries = load_snippet_entries(&forge(branch));
      let warnings = RefCell::new(vec![]);
      runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default())
        .unwrap_or_else(|error| panic!("{branch}: the guarded input still proves T: {error}"));
    }
  });
}

/// Compact quote type expressions report grammar errors instead of falling
/// back to a List value type (#2433).
#[test]
fn type_fail_compact_type_expr_reports_syntax_errors() {
  run_with_large_stack(|| {
    for (code, expected) in [
      ("assert-type 1 $ quote $ Fn Number -> Number", "bare `->`"),
      ("assert-type ([] 1) $ quote $ List number", "`number` is not a type name"),
      ("assert-type ([] 1) $ quote $ list Number", "`list` is not a type name"),
      ("assert-type 1 $ quote $ Fn Number", "needs a return clause"),
      // A bare type application is read as a compact type, with the same grammar checks.
      ("assert-type ([] 1) $ List number", "`number` is not a type name"),
    ] {
      let entries = load_snippet_entries(code);
      let warnings = RefCell::new(vec![]);
      let error = runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default())
        .expect_err(code);
      let message = error.to_string();
      assert!(message.contains("E_TYPE_EXPR_SYNTAX"), "{code}: unexpected error {message}");
      assert!(message.contains(expected), "{code}: expected `{expected}` in {message}");
    }

    let entries = load_snippet_entries("assert-type ([] |a) $ quote $ List Number");
    let warnings = RefCell::new(vec![]);
    let error = runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default())
      .expect_err("a compact List type keeps its element type");
    assert!(error.to_string().contains("E_ASSERT_TYPE_MISMATCH"), "unexpected error: {error}");

    // Without its quote the type keeps the same element check (#2581).
    let entries = load_snippet_entries("assert-type ([] |a) $ List Number");
    let warnings = RefCell::new(vec![]);
    let error = runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default())
      .expect_err("a bare List type keeps its element type");
    assert!(error.to_string().contains("E_ASSERT_TYPE_MISMATCH"), "unexpected error: {error}");
  });
}

#[test]
fn type_fail_tuple_reads_and_list_operations_report_tuple_diagnostics() {
  run_with_large_stack(|| {
    let _strict = StrictTypesReset::enabled();
    let tuple = "assert-type ([] 1 |a) (quote $ Tuple Number String)";
    for (body, expected) in [
      ("nth t 2", "index 2 is out of range"),
      ("let ((i 0)) (nth t i)", "must be a literal number"),
    ] {
      let entries = load_snippet_entries(&format!("let ((t ({tuple}))) ({body})"));
      let error = runner::preprocess::ensure_ns_def_compiled(
        &entries.init_ns,
        &entries.init_def,
        &RefCell::new(vec![]),
        &CallStackList::default(),
      )
      .expect_err("an unproven tuple position must be rejected");
      assert_eq!(error.code.as_deref(), Some("E_TUPLE_INDEX"), "{body}: {error}");
      assert!(error.msg.contains(expected), "{body}: {error}");
    }

    for (body, code) in [
      // `let[]` expands to `&list:nth`, which checks the same literal index.
      ("let[] (a b c) t a", "E_TUPLE_INDEX"),
      // A heterogeneous tuple has no element type, so it is never a List.
      ("conj t 1", "E_FN_ARG_TYPE_MISMATCH"),
      // Shape-rebuilding traits need the value used as `List T` first.
      ("rest t", "E_GENERIC_WHERE_BOUND_MISMATCH"),
      // A tuple read still goes through the ordinary proc arity check.
      ("&list:nth t 0 1", "E_PROC_ARG_TYPE_MISMATCH"),
      // Only a Number index reads a homogeneous tuple as `List T`.
      (
        "let ((h (assert-type ([] 1 2) (quote $ Tuple Number Number)))) (&list:nth h :bad)",
        "E_TUPLE_INDEX",
      ),
    ] {
      let entries = load_snippet_entries(&format!("let ((t ({tuple}))) ({body})"));
      let warnings = RefCell::new(vec![]);
      let _ = runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default());
      let warnings = warnings.borrow();
      assert!(
        warnings.iter().any(|warning| warning.code() == Some(code)),
        "{body} should report {code}, got: {warnings:?}"
      );
    }

    let entries = load_snippet_entries("let ((t (assert-type ([] |a 1) (quote $ Tuple Number String)))) t");
    let error = runner::preprocess::ensure_ns_def_compiled(
      &entries.init_ns,
      &entries.init_def,
      &RefCell::new(vec![]),
      &CallStackList::default(),
    )
    .expect_err("a literal is checked position by position");
    assert_eq!(error.code.as_deref(), Some("E_ASSERT_TYPE_MISMATCH"), "{error}");
  });
}

/// A type name that resolves to nothing fails the check in a schema, a
/// `hint-fn` and an `assert-type`, and the error names the nearest real
/// type (#2691).
#[test]
fn strict_type_fail_unknown_type_name_suggests_candidates() {
  run_with_large_stack(|| {
    let cases = [
      (
        "calcit/type-fail/unknown-type-name-schema.cirru",
        "`Nubmer` in schema at schema.args.0.item",
        "`Number`",
      ),
      (
        "calcit/type-fail/unknown-type-name-alias.cirru",
        "`lib/Pointt` in schema at schema.args.0",
        "`lib/Point`",
      ),
      (
        "calcit/type-fail/unknown-type-name-def.cirru",
        "`Nubmer` in schema at schema",
        "`Number`",
      ),
      (
        "calcit/type-fail/unknown-type-name-hint-fn.cirru",
        "`Nubmer` in hint-fn",
        "`Number`",
      ),
      (
        "calcit/type-fail/unknown-type-name-assert-type.cirru",
        "`Strnig` in assert-type",
        "`String`",
      ),
    ];
    let _strict = StrictTypesReset::enabled();
    for (fixture, place, candidate) in cases {
      let entries = load_fixture_entries(fixture);
      let err = run_check_only(&entries).expect_err(fixture);
      assert!(
        err.contains("E_UNKNOWN_TYPE_NAME"),
        "{fixture} should report E_UNKNOWN_TYPE_NAME: {err}"
      );
      assert!(err.contains(place), "{fixture} should point at {place}: {err}");
      assert!(
        err.contains(&format!("did you mean {candidate}")),
        "{fixture} should suggest {candidate}: {err}"
      );
    }
  });
}

/// `Self` is the receiver type only in a `deftrait` signature or a `defimpl`
/// method hint; an ordinary `defn` hint still reports an unknown type name
/// (#2727).
#[test]
fn strict_type_fail_self_outside_defimpl_hint() {
  run_with_large_stack(|| {
    let _strict = StrictTypesReset::enabled();
    let entries = load_fixture_entries("calcit/type-fail/self-outside-defimpl-hint-fn.cirru");
    let err = run_check_only(&entries).expect_err("a plain defn hint must reject Self");
    assert!(err.contains("E_UNKNOWN_TYPE_NAME"), "{err}");
    assert!(err.contains("`Self` in hint-fn"), "{err}");
  });
}

/// A plain trait in a type position is rejected with `E_TRAIT_AS_TYPE` and
/// points to the `:where` bound (or `assert-traits`) that states the capability.
#[test]
fn strict_type_fail_trait_as_type_points_to_where_bound() {
  run_with_large_stack(|| {
    let cases = [
      (
        "calcit/type-fail/trait-as-type-schema.cirru",
        "`lib/Labeled` as a type in schema at schema.args.0.item",
        "(:where $ T lib/Labeled)",
      ),
      (
        "calcit/type-fail/trait-as-type-value-schema.cirru",
        "`lib/Labeled` as a type in schema at schema.item",
        "(:where $ T lib/Labeled)",
      ),
      (
        "calcit/type-fail/trait-as-type-hint-fn.cirru",
        "`lib/Labeled` as a type in hint-fn at hint-fn.args.0",
        "(:where $ T lib/Labeled)",
      ),
      (
        "calcit/type-fail/trait-as-type-assert-type.cirru",
        "as a type in assert-type",
        "assert-traits x app.lib/Labeled",
      ),
    ];
    let _strict = StrictTypesReset::enabled();
    for (fixture, place, hint) in cases {
      let entries = load_fixture_entries(fixture);
      let err = run_check_only(&entries).expect_err(fixture);
      assert!(err.contains("E_TRAIT_AS_TYPE"), "{fixture} should report E_TRAIT_AS_TYPE: {err}");
      assert!(err.contains(place), "{fixture} should point at {place}: {err}");
      assert!(err.contains(hint), "{fixture} should suggest {hint}: {err}");
    }
  });
}

/// Each `defunion` rule rejects its fixture with a stable code: member
/// restrictions, exhaustive type-pattern `match`, no predicate or literal
/// narrowing, no methods or stringification, no Dynamic into a union, and
/// no inline `Union` in schemas.
#[test]
fn strict_type_fail_union_rules_report_stable_codes() {
  run_with_large_stack(|| {
    let cases = [
      ("calcit/type-fail/union-not-exhaustive.cirru", "E_UNION_MATCH_NOT_EXHAUSTIVE"),
      ("calcit/type-fail/union-unknown-member.cirru", "E_UNION_MATCH_PATTERN"),
      ("calcit/type-fail/union-tag-pattern.cirru", "E_UNION_MATCH_PATTERN"),
      ("calcit/type-fail/union-type-pattern-on-dynamic.cirru", "E_UNION_MATCH_PATTERN"),
      ("calcit/type-fail/union-predicate.cirru", "E_UNION_PREDICATE"),
      ("calcit/type-fail/union-literal-eq.cirru", "E_UNION_LITERAL_EQ"),
      ("calcit/type-fail/union-str.cirru", "E_UNION_REQUIRES_MATCH"),
      ("calcit/type-fail/union-method.cirru", "E_UNION_REQUIRES_MATCH"),
      ("calcit/type-fail/union-postfix-method.cirru", "E_UNION_REQUIRES_MATCH"),
      ("calcit/type-fail/union-to-string.cirru", "E_FN_ARG_TYPE_MISMATCH"),
      ("calcit/type-fail/union-member-not-in-union.cirru", "E_FN_ARG_TYPE_MISMATCH"),
      ("calcit/type-fail/union-dynamic-to-union.cirru", "E_CALL_ARGUMENT_UNPROVEN"),
      ("calcit/type-fail/union-member-dynamic.cirru", "E_UNION_MEMBER_INVALID"),
      ("calcit/type-fail/union-member-result.cirru", "E_UNION_MEMBER_INVALID"),
      ("calcit/type-fail/union-option-nil.cirru", "E_NIL_LITERAL_FORBIDDEN"),
      ("calcit/type-fail/union-js-nullish-other.cirru", "E_FN_ARG_TYPE_MISMATCH"),
      ("calcit/type-fail/union-self-member.cirru", "E_UNION_MEMBER_INVALID"),
      ("calcit/type-fail/union-member-dup-kind.cirru", "E_UNION_MEMBER_INVALID"),
      ("calcit/type-fail/union-dup-pattern-name.cirru", "E_UNION_MEMBER_INVALID"),
      ("calcit/type-fail/union-unused-invalid.cirru", "E_UNION_MEMBER_INVALID"),
      ("calcit/type-fail/union-inline.cirru", "E_UNION_INLINE"),
      ("calcit/type-fail/union-where-bound.cirru", "E_GENERIC_WHERE_BOUND_MISMATCH"),
    ];
    let _strict = StrictTypesReset::enabled();
    for (fixture, code) in cases {
      let entries = load_fixture_entries(fixture);
      // Collected diagnostics (named `W_` before 0.42.0, #2699) fail the check
      // with a count only, so their codes are read from the collected list.
      if matches!(code, "E_FN_ARG_TYPE_MISMATCH" | "E_GENERIC_WHERE_BOUND_MISMATCH") {
        let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);
        let _ = runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default());
        let warnings = warnings.borrow();
        assert!(
          warnings.iter().any(|warning| warning.code() == Some(code)),
          "{fixture} should report {code}: {warnings:?}"
        );
      } else {
        let err = run_check_only(&entries).expect_err(fixture);
        assert!(err.contains(code), "{fixture} should report {code}: {err}");
      }
    }
  });
}

#[test]
fn proof_dissoc_in_keeps_known_map_root() {
  run_with_large_stack(|| {
    let _strict = StrictTypesReset::enabled();
    // #2506 + bounded mixed path lowering: literal paths through Map/List
    // containers preserve the declared Map root.
    let kept = load_fixture_entries("calcit/type-fail/dissoc-in-map-root.cirru");
    run_check_only(&kept).expect("dissoc-in on a known Map root proves the declared Map return");

    let list_kept = load_fixture_entries("calcit/type-fail/dissoc-in-list-payload.cirru");
    run_check_only(&list_kept).expect("dissoc-in over literal Map+List path proves the declared Map return");

    // A dynamic path remains unexpanded and keeps the open public contract.
    let mut open_file = snapshot::create_file_from_snippet(
      "defn remove-dyn (data path)\n  dissoc-in data path\n\ndefn main! ()\n  remove-dyn ({} (:groups ([] 1 2))) ([] :groups :sub)\n  , &unit\n\ndefn reload! () &unit",
    )
    .expect("dynamic dissoc-in snippet should parse");
    let fn_schema = |arg_types: Vec<Arc<CalcitTypeAnnotation>>, return_type: CalcitTypeAnnotation| {
      Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
        open_reason: Default::default(),
        cases: Default::default(),
        guard: None,
        runtime_arity: None,
        generics: Arc::new(vec![]),
        where_bounds: Arc::new(vec![]),
        arg_types,
        return_type: Arc::new(return_type),
        fn_kind: SchemaKind::Fn,
        rest_type: None,
        features: Arc::new(HashSet::new()),
      })))
    };
    let map_list_type = CalcitTypeAnnotation::Map(
      Arc::new(CalcitTypeAnnotation::Tag),
      Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Number))),
    );
    open_file.defs.get_mut("remove-dyn").expect("remove-dyn").schema = fn_schema(
      vec![
        Arc::new(map_list_type.clone()),
        Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Tag))),
      ],
      map_list_type,
    );
    open_file.defs.get_mut("main!").expect("main!").schema = fn_schema(vec![], CalcitTypeAnnotation::Unit);
    open_file.defs.get_mut("reload!").expect("reload!").schema = fn_schema(vec![], CalcitTypeAnnotation::Unit);
    let mut snapshot = snapshot::Snapshot::default();
    snapshot.files.insert("app.main".to_owned(), open_file);
    let open = prepare_snapshot_entries(snapshot);
    let err = run_check_only(&open).expect_err("a dynamic path must not be claimed by the typed path rule");
    assert!(err.contains("E_FN_RETURN_UNPROVEN"), "unexpected dissoc-in proof error: {err}");
  });
}

/// #2566: a bare `Enum` / `Struct` schema slot names the type every checked
/// call passes, lists several types, and stays unchanged without calls.
#[test]
fn broad_type_notes_name_the_type_checked_calls_pass() {
  run_with_large_stack(|| {
    let path = "tests/fixtures/broad-type-candidates.cirru";
    let content = fs::read_to_string(path).expect("read fixture");
    let data = cirru_edn::parse(&content).expect("parse fixture");
    let snapshot = snapshot::load_snapshot_data(&data, path).expect("load fixture");
    let namespaces = HashSet::from(["broad-type-candidates.main".to_owned()]);
    let _ = runner::preprocess::take_advisories();
    super::push_broad_type_advisories(&snapshot, &namespaces);
    let entries = prepare_snapshot_entries(snapshot);
    let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);
    runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default())
      .expect("fixture should preprocess");
    // The fixture itself adds no blocking warnings; the test harness does
    // not register host effects such as `eprintln` used by core macros.
    let blocking = warnings
      .borrow()
      .iter()
      .filter(|warning| warning.location().ns.as_ref() == "broad-type-candidates.main")
      .map(LocatedWarning::to_string)
      .collect::<Vec<_>>();
    assert!(blocking.is_empty(), "{blocking:?}");

    let notes = runner::preprocess::take_advisories()
      .into_iter()
      .filter(|advisory| advisory.code() == Some("E_BROAD_TYPE"))
      .map(|advisory| (advisory.location().def.to_string(), advisory.hint().map(str::to_owned)))
      .collect::<Vec<_>>();
    // A `hint-fn` inside a body adds its own note without a slot; the
    // schema's note is the one that can carry a candidate.
    let hint = |def: &str| {
      let mut own = notes.iter().filter(|(name, _)| name == def).peekable();
      assert!(own.peek().is_some(), "no note for {def}: {notes:?}");
      own.find_map(|(_, hint)| hint.clone())
    };
    let unique = |def: &str, place: &str, name: &str| {
      let hint = hint(def).unwrap_or_else(|| panic!("no hint for {def}: {notes:?}"));
      assert!(
        hint.starts_with(&format!(
          "write `broad-type-candidates.main/{name}` at {place} of `broad-type-candidates.main/{def}`"
        )),
        "{hint}"
      );
    };
    unique("dispatch!", "arg 1", "Op");
    unique("show-point", "arg 1", "Point");
    // Calls of the `d!` parameter inside the body; passing `dispatch!`, which
    // itself accepts any enum, neither names nor rules out a type.
    unique("on-click", "arg 1 → arg 1", "Op");
    // A `let` that rebinds `d!` to another function of the same type is not the parameter.
    unique("on-shadowed", "arg 1 → arg 1", "Op");
    // A Respo-style `defcomp` keeps the `defn` parameter list.
    unique("comp-button", "arg 1 → arg 1", "Op");
    let mixed = hint("mixed!").expect("mixed! lists its types");
    assert!(
      mixed.contains("`broad-type-candidates.main/Msg`, `broad-type-candidates.main/Op`") && mixed.contains(":generics"),
      "{mixed}"
    );
    assert_eq!(hint("unused!"), None, "{notes:?}");
    // One call passes `Op`, another an anonymous `::` value: no candidate.
    assert_eq!(hint("partly-anonymous!"), None, "{notes:?}");
    // A spread the check cannot expand fills the slot with unknown values.
    assert_eq!(hint("spread-op!"), None, "{notes:?}");
  });
}

#[test]
fn strict_nil_compression_0_64_rejects_nil_types_literals_and_nil_to_option() {
  run_with_large_stack(|| {
    let _strict = StrictTypesReset::enabled();

    // 1. `Nil` / `:nil` in user type positions must fail with E_NIL_TYPE_FORBIDDEN.
    for (label, snippet) in [
      ("assert-type Nil", "defn main! () (assert-type &unit Nil)"),
      ("assert-type :nil", "defn main! () (assert-type &unit :nil)"),
      ("hint-fn Nil return", "defn main! ()\n  hint-fn $ Fn (-> Nil)\n  , &unit"),
      ("defstruct field Nil", "defstruct Box (:v Nil)\ndefn main! () (Box :v &unit)"),
      ("defenum payload Nil", "defenum E (:a Nil)\ndefn main! () (E :a &unit)"),
    ] {
      let entries = load_snippet_entries(snippet);
      let err = run_check_only(&entries).expect_err(&format!("{label} must reject Nil type"));
      assert!(
        err.contains(snapshot::NIL_TYPE_FORBIDDEN_ERROR),
        "{label}: expected E_NIL_TYPE_FORBIDDEN, got: {err}"
      );
    }

    // `deftype` and `defunion` with `Nil` are rejected when compiled directly (and on Snapshot load).
    for (label, def_name, snippet) in [
      ("deftype Nil", "MyNil", "deftype MyNil Nil\ndefn main! () &unit"),
      ("defunion member Nil", "U", "defunion U Number Nil\ndefn main! () &unit"),
    ] {
      let entries = load_snippet_entries(snippet);
      let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);
      let err = runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, def_name, &warnings, &CallStackList::default())
        .expect_err(&format!("{label} must reject Nil type"));
      assert_eq!(err.code.as_deref(), Some(snapshot::NIL_TYPE_FORBIDDEN_ERROR), "{label}: {err:?}");
    }

    // `:nil` as a data Tag literal or defenum variant name remains allowed.
    let valid_tag_and_variant =
      "defenum RecList (:nil) (:cons Number)\ndefn main! ()\n  hint-fn $ Fn (-> Tag)\n  let ((_r (RecList :nil))) :nil";
    let entries = load_snippet_entries(valid_tag_and_variant);
    run_check_only(&entries).expect(":nil tag and defenum variant name must remain valid");

    // 2. Bare `nil` literals in user expressions must fail with E_NIL_LITERAL_FORBIDDEN.
    for (label, snippet) in [
      ("let binding nil", "defn main! ()\n  let ((x nil)) &unit"),
      ("if branch nil", "defn main! ()\n  if true 1 nil"),
      ("return nil", "defn main! () nil"),
      ("list arg nil", "defn main! () ([] 1 nil)"),
    ] {
      let entries = load_snippet_entries(snippet);
      let err = run_check_only(&entries).expect_err(&format!("{label} must reject bare nil literal"));
      assert!(
        err.contains(snapshot::NIL_LITERAL_FORBIDDEN_ERROR),
        "{label}: expected E_NIL_LITERAL_FORBIDDEN, got: {err}"
      );
    }

    // Bare `nil` remains allowed inside explicit `:features :js-ffi` and `(:open :host)` boundaries.
    for (label, snippet) in [
      (
        "js-ffi boundary",
        "defn make-nullish (flag)\n  hint-fn $ Fn Bool (-> (JsNullish Number)) (:features :js-ffi)\n  if flag 1 nil\ndefn main! ()\n  hint-fn $ Fn (-> Unit) (:features :js-ffi)\n  let ((_v (make-nullish false))) &unit",
      ),
      (
        "open host boundary",
        "defn main! ()\n  hint-fn $ Fn (-> Dynamic) (:open :host)\n  if true 1 nil",
      ),
    ] {
      let entries = load_snippet_entries(snippet);
      run_check_only(&entries).unwrap_or_else(|err| panic!("{label} should allow bare nil: {err}"));
    }

    // 3. `nil->option` in ordinary user code must fail with E_LEGACY_NIL_USAGE,
    //    while explicit `:open :host` / `:open :decode` / `:features :js-ffi` boundaries remain allowed.
    let ordinary_bridge = "defn main! ()\n  hint-fn $ Fn (-> (Option Number))\n  nil->option 1";
    let entries = load_snippet_entries(ordinary_bridge);
    let err = run_check_only(&entries).expect_err("ordinary nil->option must fail E_LEGACY_NIL_USAGE");
    assert!(
      err.contains(snapshot::LEGACY_NIL_USAGE_ERROR),
      "expected E_LEGACY_NIL_USAGE, got: {err}"
    );

    let aliased_bridge = "defn main! ()\n  hint-fn $ Fn (-> (Option Number))\n  let ((f nil->option))\n    f 1";
    let entries = load_snippet_entries(aliased_bridge);
    let err = run_check_only(&entries).expect_err("aliased nil->option must fail E_LEGACY_NIL_USAGE");
    assert!(
      err.contains(snapshot::LEGACY_NIL_USAGE_ERROR),
      "expected E_LEGACY_NIL_USAGE for aliased nil->option, got: {err}"
    );

    let host_bridge = "defn main! ()\n  hint-fn $ Fn (-> (Option Number)) (:open :host)\n  nil->option (if true 1 nil)";
    let entries = load_snippet_entries(host_bridge);
    run_check_only(&entries).expect("nil->option inside (:open :host) should remain valid");
  });
}
