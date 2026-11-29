use super::super::*;
use super::*;

#[test]
fn type_fail_struct_update_after_option_match_rejects_invalid_fields_and_values() {
  run_with_large_stack(|| {
    let _strict = StrictTypesReset::enabled();
    for (update, diagnostic) in [
      ("assoc draft :ready? |wrong", "expects type `:bool`, but got `:string`"),
      ("assoc draft :missing true", "Field `:missing` does not exist"),
      (
        "assoc draft :maybe $ Option :some |wrong",
        "expects type `'calcit.core/Option<:number>`, but got `enum Option<:string>`",
      ),
    ] {
      let snippet = format!(
        "let\n    Draft $ defstruct Draft (:ready? Bool) (:maybe $ :: Option 'Number)\n    drafts $ {{}} $ |a $ Draft :ready? false :maybe (Option :some 1)\n  match (get drafts |a)\n    (:some draft) $ {update}\n    (:none) &unit"
      );
      let entries = load_snippet_entries(&snippet);
      let warnings = RefCell::new(vec![]);
      runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default())
        .expect("invalid updates should produce type diagnostics, not unrelated preprocessing failures");
      assert!(
        warnings.borrow().iter().any(|warning| warning.message().contains(diagnostic)),
        "expected {diagnostic}: {:?}",
        warnings.borrow()
      );
      assert!(
        warnings
          .borrow()
          .iter()
          .all(|warning| warning.code() != Some("E_NOMINAL_ENUM_LEGACY_USE")),
        "stored values must use ordinary field diagnostics, not nullable-receiver warnings"
      );
    }
  });
}

/// Comparing a nominal `Option` value with `nil` is a type mismatch; Option values are consumed with methods or `match` (#1554).
#[test]
fn type_fail_nominal_option_compared_with_nil_reports_arg_type_mismatch() {
  run_with_large_stack(|| {
    let _strict = StrictTypesReset::enabled();
    let entries = load_snippet_entries("let ((value (Option :some 1)))\n  = value nil");
    let warnings = RefCell::new(vec![]);
    runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default())
      .expect("nil comparison should produce a type diagnostic, not a preprocessing failure");
    let warnings = warnings.borrow();
    assert!(
      warnings.iter().any(|warning| warning.code() == Some("E_FN_ARG_TYPE_MISMATCH")
        && warning.message().contains("enum Option<:number>")
        && warning.message().contains(":nil")),
      "expected E_FN_ARG_TYPE_MISMATCH for Option vs nil: {warnings:?}"
    );
  });
}

// Pins the contract that `nil->option` rejects `JsNullish<T>` arguments: a Rust
// type-fail test is required because `:tests` run only after a clean check and
// cannot express an expected preprocessing diagnostic (#1554).
#[test]
fn strict_type_fail_nil_to_option_rejects_js_nullish_argument() {
  run_with_large_stack(|| {
    let _strict = StrictTypesReset::enabled();
    let entries = load_snippet_entries(
      "let\n    f $ fn (x)\n      hint-fn $ Fn (JsNullish Number)\n        -> $ Option Dynamic\n      nil->option x\n  f 1",
    );
    let warnings = RefCell::new(vec![]);
    runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default())
      .expect("nil->option with JsNullish should produce a type diagnostic, not a preprocessing failure");
    let warnings = warnings.borrow();
    assert!(
      warnings.iter().any(|warning| warning.code() == Some("E_FN_ARG_TYPE_MISMATCH")
        && warning.message().contains("calcit.core/nil->option")
        && warning.message().contains("js-nullish<:number>")),
      "nil->option must keep rejecting JsNullish arguments: {warnings:?}"
    );

    // Ordinary values, nil and an inferred nil join stay warning-free.
    for source in [
      "nil->option nil",
      "let ((value (Option :some 1)))\n  nil->option value",
      // A nil join goes straight into the bridge; binding it first is a strict error.
      "nil->option (if (> 1 0) 1 nil)",
    ] {
      let accepted = load_snippet_entries(source);
      let warnings = RefCell::new(vec![]);
      runner::preprocess::ensure_ns_def_compiled(&accepted.init_ns, &accepted.init_def, &warnings, &CallStackList::default())
        .expect("nil->option of an accepted value should preprocess");
      assert!(
        warnings.borrow().is_empty(),
        "`{source}` should stay clean: {:?}",
        warnings.borrow()
      );
    }
  });
}

// `map xs nil->option` is accepted when the list element type is known, including
// a literal whose elements infer an internal nil join.
#[test]
fn strict_type_fail_nil_to_option_as_map_callback_uses_element_types() {
  run_with_large_stack(|| {
    let _strict = StrictTypesReset::enabled();
    let typed = load_snippet_entries("let ((xs $ assert-type ([] 1 2) $ quote $ List Number)) $ map xs nil->option");
    let warnings = RefCell::new(vec![]);
    runner::preprocess::ensure_ns_def_compiled(&typed.init_ns, &typed.init_def, &warnings, &CallStackList::default())
      .expect("a typed list should accept nil->option as a callback");
    assert!(
      warnings.borrow().is_empty(),
      "typed callback use stays clean: {:?}",
      warnings.borrow()
    );

    // A literal that mixes values with nil infers an internal nil join, which
    // is exactly the argument nil->option accepts.
    let joined = load_snippet_entries("map ([] 1 nil 2) nil->option");
    let warnings = RefCell::new(vec![]);
    runner::preprocess::ensure_ns_def_compiled(&joined.init_ns, &joined.init_def, &warnings, &CallStackList::default())
      .expect("a nil-joined list literal should accept nil->option as a callback");
    assert!(
      warnings.borrow().is_empty(),
      "nil-joined callback use stays clean: {:?}",
      warnings.borrow()
    );
  });
}

// The bridge drops every inferred nil layer, also when nested nil-join
// branches stack them or when it is passed to `map` by name, so the result
// satisfies a declared `Option<Number>` payload.
#[test]
fn strict_type_fail_nil_to_option_flattens_nil_joins() {
  run_with_large_stack(|| {
    let _strict = StrictTypesReset::enabled();
    for source in [
      "let\n    f $ fn (a b)\n      hint-fn $ Fn Bool Bool (-> $ Option Number)\n      nil->option $ if a (if b 1 nil) nil\n  f true false",
      "let\n    f $ fn ()\n      hint-fn $ Fn (-> $ List $ Option Number)\n      map ([] 1 nil 2) nil->option\n  f",
      "let\n    f $ fn (c xs)\n      hint-fn $ Fn Bool (List Number) (-> $ List $ Option Number)\n      map (map xs $ fn (x) (if c x nil)) nil->option\n  f true ([] 1 2)",
    ] {
      let entries = load_snippet_entries(source);
      let warnings = RefCell::new(vec![]);
      runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default())
        .expect("nil->option over a nil join should preprocess");
      assert!(
        warnings.borrow().is_empty(),
        "`{source}` should prove an Option<Number> payload: {:?}",
        warnings.borrow()
      );
    }
  });
}

/// `value.:field` must report the same strict diagnostics as `(:field value)` (#1988).
#[test]
fn type_fail_tag_access_shorthand_matches_tag_call_diagnostics() {
  run_with_large_stack(|| {
    let _strict = StrictTypesReset::enabled();
    let collect = |access: &str| -> Vec<(Option<String>, String)> {
      let snippet = format!("let\n    Ev $ defstruct Ev (:type Tag)\n    ev $ Ev :type :create\n  {access}");
      let entries = load_snippet_entries(&snippet);
      let warnings = RefCell::new(vec![]);
      runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default())
        .expect("field access diagnostics should be warnings, not preprocessing failures");
      let diagnostics: Vec<(Option<String>, String)> = warnings
        .borrow()
        .iter()
        .map(|w| (w.code().map(str::to_owned), w.message().to_string()))
        // The snippet harness leaks unrelated `eprintln` lookups from core macros; ignore them.
        .filter(|(_, m)| !m.contains("eprintln"))
        .collect();
      diagnostics
    };
    let shorthand = collect("ev.:missing");
    let call = collect(":missing ev");
    assert_eq!(shorthand, call, "shorthand and tag call must report identical diagnostics");
    assert!(
      shorthand.iter().any(|(code, _)| code.as_deref() == Some("E_UNKNOWN_STRUCT_FIELD")),
      "unknown field must be reported with E_UNKNOWN_STRUCT_FIELD: {shorthand:?}"
    );
  });
}

/// Ensures nested external methods reject explicit arguments during preprocessing.
#[test]
fn nested_external_method_rejects_explicit_extra_argument() {
  run_with_large_stack(|| {
    let entries = load_fixture_entries("calcit/test-js.cirru");
    let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);
    runner::preprocess::ensure_ns_def_compiled(
      &entries.init_ns,
      "test-nested-external-arity-fail",
      &warnings,
      &CallStackList::default(),
    )
    .expect("negative external-method fixture should preprocess with an arity diagnostic");

    let warnings = warnings.borrow();
    assert!(
      warnings.iter().any(|warning| warning
        .message()
        .contains("Method `.upper` expects 1 args (including receiver), got 2")),
      "expected explicit-argument arity diagnostic for nested external method: {warnings:?}"
    );
  });
}

#[test]
fn result_generic_declaration_order_preserves_ok_and_err_payload_types() {
  run_with_large_stack(|| {
    let entries = load_snippet_entries(
      "do\n  match (parse-float |41)\n    (:ok value) (+ value 1)\n    (:err error) (str error |!)\n  match (parse-float |bad)\n    (:ok value) (+ value 1)\n    (:err error) (starts-with? error |b)",
    );
    run_check_only(&entries).expect("Result<Number,String> must bind ok to Number and err to String");
    for snippet in [
      "match (parse-float |41)\n  (:ok value) (starts-with? value |4)\n  (:err _) false",
      "match (parse-float |bad)\n  (:ok _) 0\n  (:err error) (+ error 1)",
    ] {
      let entries = load_snippet_entries(snippet);
      run_check_only(&entries).expect_err("Result payloads must not accept operations for the opposite type");
    }
  });
}

#[test]
fn strict_fs_path_core_methods_bind_result_map_callback_payloads() {
  run_with_large_stack(|| {
    let main_schema = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
      open_reason: Default::default(),
      cases: Default::default(),
      guard: None,
      runtime_arity: None,
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      arg_types: vec![],
      return_type: Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/FsPath"), Arc::new(vec![]))),
      fn_kind: SchemaKind::Fn,
      rest_type: None,
      features: Arc::new(HashSet::new()),
    })));
    let _strict = StrictTypesReset::enabled();
    injection::inject_platform_apis();
    let entries = load_snippet_entries_with_main_schema("fs:path |.", Some(main_schema));

    run_check_only(&entries).expect("reachable FsPath methods should bind result:map callbacks without core warnings");
  });
}

#[test]
fn removed_map_kv_method_points_to_filter_map_kv() {
  run_with_large_stack(|| {
    let _restore = StrictTypesReset {
      previous: runner::preprocess::is_strict_types_enabled(),
    };
    for strict in [false, true] {
      runner::preprocess::set_strict_types(strict);
      // A callback written for the old method must not fail before the retirement.
      for snippet in [
        "({} (:a 1)) .map-kv $ fn (k v) ([] k (+ v 10))",
        ".map-kv ({} (:a 1)) $ fn (k v) ([] k (+ v 10))",
      ] {
        let entries = load_snippet_entries(snippet);
        let err = run_check_only(&entries).expect_err(&format!(
          "the removed `.map-kv` method must not resolve (strict={strict}): {snippet}"
        ));
        assert!(err.contains("E_RETIRED_METHOD"), "missing retirement diagnostic: {err}");
        assert!(err.contains("`.filter-map-kv`"), "missing replacement spelling: {err}");
      }
    }
  });
}

#[test]
fn local_method_sharing_a_retired_core_name_still_dispatches() {
  run_with_large_stack(|| {
    injection::inject_platform_apis();
    let _restore = StrictTypesReset {
      previous: runner::preprocess::is_strict_types_enabled(),
    };
    for strict in [false, true] {
      runner::preprocess::set_strict_types(strict);
      // A local struct's own `.write-text` is not the retired core FsPath alias, in either call form.
      let entries = load_fixture_entries("calcit/type-fail/local-retired-name-method.cirru");
      run_check_only(&entries).unwrap_or_else(|err| panic!("local `.write-text` must dispatch (strict={strict}): {err}"));
      // The core FsPath alias stays retired in both call forms.
      for snippet in [
        ".write-text (fs:path |/calcit-retired-method-does-not-exist/file) |content",
        "(fs:path |/calcit-retired-method-does-not-exist/file) .write-text |content",
      ] {
        let entries = load_snippet_entries(snippet);
        let err = run_check_only(&entries).expect_err(&format!("core `.write-text` must stay retired (strict={strict}): {snippet}"));
        assert!(err.contains("E_RETIRED_METHOD"), "missing retirement diagnostic: {err}");
        assert!(err.contains("`.write-text!`"), "missing replacement spelling: {err}");
      }
    }
  });
}

#[test]
fn strict_map_list_kv_preserves_key_value_and_result_types() {
  run_with_large_stack(|| {
    let main_schema = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
      open_reason: Default::default(),
      cases: Default::default(),
      guard: None,
      runtime_arity: None,
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      arg_types: vec![],
      return_type: Arc::new(CalcitTypeAnnotation::Unit),
      fn_kind: SchemaKind::Fn,
      rest_type: None,
      features: Arc::new(HashSet::new()),
    })));
    let _strict = StrictTypesReset::enabled();

    let entries = load_snippet_entries_with_main_schema(
      "let\n    output $ map-list-kv\n      {} $ :a |x\n      fn (key value) (starts-with? value |x)\n  assert-type output $ quote $ List Bool\n  , &unit",
      Some(main_schema.clone()),
    );
    run_check_only(&entries).expect("map-list-kv should preserve K, V, and callback result U in strict mode");

    let entries = load_snippet_entries_with_main_schema(
      "let\n    output $ map-list-kv\n      {} $ :a |x\n      fn (key value) (+ value 1)\n  assert-type output $ quote $ List Number\n  , &unit",
      Some(main_schema),
    );
    run_check_only(&entries).expect_err("map-list-kv callback values must keep the Map value type");
  });
}

#[test]
fn self_referential_enum_type_ref_validation_is_finite() {
  run_with_large_stack(|| {
    let entries = load_snippet_entries("defenum Tree (:leaf Number) (:branch Tree)\ndefn main! ()\n  Tree :branch $ Tree :leaf 1");

    run_check_only(&entries).expect("self-referential enum payload validation must not recurse while rebuilding Tree");
  });
}

#[test]
fn strict_rejects_bare_zero_argument_enum_constructor_value_positions() {
  run_with_large_stack(|| {
    let option_number = Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from("calcit.core/Option"),
      Arc::new(vec![Arc::new(CalcitTypeAnnotation::Number)]),
    ));
    let main_schema = |return_type| {
      Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
        open_reason: Default::default(),
        cases: Default::default(),
        guard: None,
        runtime_arity: None,
        generics: Arc::new(vec![]),
        where_bounds: Arc::new(vec![]),
        arg_types: vec![],
        return_type,
        fn_kind: SchemaKind::Fn,
        rest_type: None,
        features: Arc::new(HashSet::new()),
      })))
    };
    let _strict = StrictTypesReset::enabled();

    // Core no longer defines `%none`; a project-defined zero-argument `%name`
    // constructor keeps the source convention that this diagnostic protects.
    let constructor = "defn %none ()\n  Option :none\n\n";
    for body in [
      "let\n      _ &unit\n    , %none",
      "if true %none (%none)",
      "match (Option :some 1)\n    (:some _) %none\n    (:none) (%none)",
    ] {
      let snippet = format!("{constructor}defn main! ()\n  {body}");
      let entries = load_snippet_entries_with_main_schema(&snippet, Some(main_schema(option_number.clone())));
      let error = run_check_only(&entries).expect_err("bare %none must not satisfy an Option return or branch type");
      assert!(error.contains("E_BARE_ENUM_CONSTRUCTOR_VALUE"), "unexpected error: {error}");
      assert!(
        error.contains("(%none)"),
        "diagnostic must suggest invoking the constructor: {error}"
      );
    }

    let entries = load_snippet_entries_with_main_schema(
      &format!("{constructor}defn main! ()\n  = %none %none"),
      Some(main_schema(Arc::new(CalcitTypeAnnotation::Bool))),
    );
    let error = run_check_only(&entries).expect_err("comparing the same bare constructor must not mask the missing invocation");
    assert!(error.contains("E_BARE_ENUM_CONSTRUCTOR_VALUE"), "unexpected error: {error}");
    assert!(
      error.contains("mask the missing invocation"),
      "comparison diagnostic must explain the trap: {error}"
    );

    let entries = load_snippet_entries_with_main_schema(
      &format!("{constructor}defn main! ()\n  option:none? %none"),
      Some(main_schema(Arc::new(CalcitTypeAnnotation::Bool))),
    );
    let error = run_check_only(&entries).expect_err("bare %none must not satisfy an Option-valued call argument");
    assert!(error.contains("E_BARE_ENUM_CONSTRUCTOR_VALUE"), "unexpected error: {error}");
  });
}

#[test]
fn strict_accepts_invoked_enum_constructor_and_intentional_constructor_function() {
  run_with_large_stack(|| {
    let option_number = Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from("calcit.core/Option"),
      Arc::new(vec![Arc::new(CalcitTypeAnnotation::Number)]),
    ));
    let main_schema = |return_type| {
      Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
        open_reason: Default::default(),
        cases: Default::default(),
        guard: None,
        runtime_arity: None,
        generics: Arc::new(vec![]),
        where_bounds: Arc::new(vec![]),
        arg_types: vec![],
        return_type,
        fn_kind: SchemaKind::Fn,
        rest_type: None,
        features: Arc::new(HashSet::new()),
      })))
    };
    let _strict = StrictTypesReset::enabled();

    // A single Cirru line is a call, so this snippet body is `(%none)`.
    let constructor = "defn %none ()\n  Option :none\n\n";
    let invoked = load_snippet_entries_with_main_schema(
      &format!("{constructor}defn main! ()\n  %none"),
      Some(main_schema(option_number.clone())),
    );
    run_check_only(&invoked).expect("(%none) must remain a valid Option value");

    let constructor_type = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
      open_reason: Default::default(),
      cases: Default::default(),
      guard: None,
      runtime_arity: None,
      generics: Arc::new(vec![Arc::from("T")]),
      where_bounds: Arc::new(vec![]),
      arg_types: vec![],
      return_type: option_number,
      fn_kind: SchemaKind::Fn,
      rest_type: None,
      features: Arc::new(HashSet::new()),
    })));
    let function_value = load_snippet_entries_with_main_schema(
      &format!("{constructor}defn main! ()\n  let\n      _ &unit\n    , %none"),
      Some(main_schema(constructor_type)),
    );
    run_check_only(&function_value).expect("bare %none must remain valid when a constructor function is expected");
  });
}

#[test]
fn reset_diagnostic_renders_the_call_head_once() {
  run_with_large_stack(|| {
    let entries = load_snippet_entries("let ((state $ ref 1)) (reset! state |wrong)");
    let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);
    runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default())
      .expect("mismatched reset should produce a warning");
    let warnings = warnings.borrow();
    let matched: Vec<_> = warnings
      .iter()
      .filter(|warning| warning.code() == Some("E_RESET_ARG_TYPE_MISMATCH"))
      .collect();
    assert_eq!(matched.len(), 1, "{warnings:?}");
    let message = matched[0].message();
    assert!(message.contains("arg 2 expects type `:number`, but got `:string`"), "{message}");
    let expression = message.split("Expression: ").nth(1).expect("diagnostic includes expression");
    assert_eq!(expression.matches("reset!").count(), 1, "{expression}");
  });
}

#[test]
fn strict_public_dissoc_keeps_a_known_collection_contract() {
  run_with_large_stack(|| {
    // Removing an entry from a typed Map keeps the Map contract, while a key
    // of the wrong type is still rejected by the Map key check.
    for (key_type, value, passes) in [
      ("String", "dissoc (deref state) key", true),
      ("String", "dissoc (deref state) key key", true),
      ("Number", "dissoc (deref state) key", false),
    ] {
      let snippet = format!(
        "hint-fn $ Fn (-> Unit)\n\nlet\n    write $ fn (state key)\n      hint-fn $ Fn\n        Ref $ Map String Number\n        , {key_type} (-> Unit) (:features :state)\n      reset! state $ {value}\n      , &unit\n  , &unit"
      );
      assert_strict_snippet(&snippet, passes, &format!("key={key_type}, value={value}"));
    }
    // A List receiver keeps List<T> only when its single index is a proven Number.
    for (index_type, passes) in [("Number", true), ("Dynamic", false)] {
      let snippet = format!(
        "hint-fn $ Fn (-> Unit)\n\nlet\n    write $ fn (state index)\n      hint-fn $ Fn\n        Ref $ List String\n        , {index_type} (-> Unit) (:features :state)\n      reset! state $ dissoc (deref state) index\n      , &unit\n  , &unit"
      );
      assert_strict_snippet(&snippet, passes, &format!("list index={index_type}"));
    }
  });
}

#[test]
fn reset_rejects_incompatible_inferred_reference_payloads() {
  run_with_large_stack(|| {
    for snippet in [
      "let ((state $ ref 1)) (reset! state |wrong)",
      "let ((state $ ref $ {} $ :states $ {} $ :cursor $ [])) (reset! state $ {} $ :states $ {} $ :login $ {} (:data 1))",
      "reset! 1 2",
      "fn (state value)\n  hint-fn $ Fn (Ref T) T (-> Unit) (:features :state) (:generics T)\n  reset! state |wrong\n  , &unit",
      "fn (state value)\n  hint-fn $ Fn (Ref Number) T (-> Unit) (:features :state) (:generics T)\n  reset! state value\n  , &unit",
      "fn (state value)\n  hint-fn $ Fn\n    Ref $ List T\n    List U\n    -> Unit\n    :generics T U\n    :features :state\n  reset! state value\n  , &unit",
      "fn (state)\n  hint-fn $ Fn (Ref Number) (-> Unit) (:features :state)\n  reset! state |wrong\n  , &unit",
    ] {
      let entries = load_snippet_entries(snippet);
      run_check_only(&entries).expect_err("incompatible reset! must fail before typed reads can use stale evidence");
    }
    for snippet in [
      "let ((state $ ref 1)) (reset! state 2) (+ @state 1)",
      "fn (state value)\n  hint-fn $ Fn (Ref T) T (-> Unit) (:features :state) (:generics T)\n  reset! state value\n  , &unit",
      "fn (state value)\n  hint-fn $ Fn\n    Ref $ List T\n    List T\n    -> Unit\n    :generics T\n    :features :state\n  reset! state value\n  , &unit",
      "let ((state $ ref $ {} (:count 1))) (reset! state $ {} (:count 2)) (get-in @state $ [] :count)",
      "fn (state)\n  hint-fn $ Fn (Ref Number) (-> Unit) (:features :state)\n  reset! state 2\n  , &unit",
      "fn (state)\n  hint-fn $ Fn (Ref Dynamic) (-> Unit) (:features :state)\n  reset! state |open-boundary\n  , &unit",
    ] {
      let entries = load_snippet_entries(snippet);
      run_check_only(&entries).expect("compatible reference writes should retain their payload types");
    }
  });
}

#[test]
fn strict_reset_requires_known_outer_payload_or_explicit_open_reference() {
  run_with_large_stack(|| {
    for (payload, passes) in [("Number", false), ("(List Dynamic)", false), ("T", false), ("Dynamic", true)] {
      let snippet = format!(
        "hint-fn $ Fn (-> Unit)\n\nlet\n    write $ fn (state value)\n      hint-fn $ Fn (Ref {payload}) Dynamic (-> Unit) (:features :state) (:generics T)\n      reset! state value\n      , &unit\n  , &unit"
      );
      let mut entries = load_snippet_entries(&snippet);
      // Both entries use the explicitly hinted function, so a missing schema
      // on the synthetic reload stub cannot masquerade as write rejection.
      entries.reload_fn = entries.init_fn.clone();
      entries.reload_ns = entries.init_ns.clone();
      entries.reload_def = entries.init_def.clone();
      let _strict = StrictTypesReset::enabled();
      let result = run_check_only(&entries);
      if passes {
        result.expect("Ref<Dynamic> intentionally accepts an unknown payload");
      } else {
        result.expect_err("strict reset! must not write whole Dynamic into a constrained reference");
      }
    }
  });
}

#[test]
fn strict_reset_checks_nested_unknowns_and_literal_empty_values() {
  run_with_large_stack(|| {
    for (payload, input, value, passes) in [
      ("(List Number)", "(List Dynamic)", "value", false),
      ("(Map Tag Number)", "(Map Tag Dynamic)", "value", false),
      ("(Option Number)", "(Option Dynamic)", "value", false),
      ("(List Dynamic)", "(List Dynamic)", "value", true),
      ("(List Number)", "Number", "([])", true),
      ("(Set Number)", "Number", "(#{})", true),
      ("(Map Tag Number)", "Number", "({})", true),
      ("(List $ List Number)", "Number", "([] $ [])", true),
      ("(Option Number)", "Number", "(Option :none)", true),
      ("(List Number)", "Dynamic", "([] value)", false),
    ] {
      let snippet = format!(
        "hint-fn $ Fn (-> Unit)\n\nlet\n    write $ fn (state value)\n      hint-fn $ Fn (Ref {payload}) {input} (-> Unit) (:features :state)\n      reset! state {value}\n      , &unit\n  , &unit"
      );
      let mut entries = load_snippet_entries(&snippet);
      entries.reload_fn = entries.init_fn.clone();
      entries.reload_ns = entries.init_ns.clone();
      entries.reload_def = entries.init_def.clone();
      let _strict = StrictTypesReset::enabled();
      let result = run_check_only(&entries);
      assert_eq!(
        result.is_ok(),
        passes,
        "payload={payload}, input={input}, value={value}: {result:?}"
      );
    }
  });
}

#[test]
fn type_fail_schema_mismatch_fixtures_report_error_code() {
  run_with_large_stack(|| {
    let fixtures = [
      (
        "calcit/type-fail/schema-required-arity.cirru",
        "schema has 2 required arg(s) but code has 1",
      ),
      (
        "calcit/type-fail/schema-rest-missing.cirru",
        "code has & rest param but schema has no :rest",
      ),
      (
        "calcit/type-fail/schema-rest-unexpected.cirru",
        "schema has :rest but code has no & param",
      ),
    ];

    for (path, expected_msg) in fixtures {
      let entries = load_fixture_entries(path);
      let err = run_check_only(&entries).expect_err("fixture should fail during check-only");

      assert!(
        err.contains("E_SCHEMA_DEF_MISMATCH"),
        "fixture {path} should surface schema error code, got: {err}"
      );
      assert!(err.contains(expected_msg), "fixture {path} msg was: {err}");
    }
  });
}

#[test]
fn hint_fn_rejects_two_arguments_before_reading_either() {
  run_with_large_stack(|| {
    for (source, expected_coord) in [
      ("type-of $ hint-fn ({} (:args ([])) (:return (quote Number))) (:: fn () 1)", None),
      ("let ((f $ fn () 1)) (hint-fn f (:: fn () 1))", Some(vec![3, 2, 1])),
    ] {
      let entries = load_snippet_entries(source);
      let error = runner::preprocess::ensure_ns_def_compiled(
        &entries.init_ns,
        &entries.init_def,
        &RefCell::new(vec![]),
        &CallStackList::default(),
      )
      .expect_err("the two-argument form was removed in 0.32.0");
      assert_eq!(error.code.as_deref(), Some("E_LEGACY_HINT_FN_TARGET"), "{error}");
      let location = error.location.as_ref().expect("the removal diagnostic has a source location");
      assert_eq!(location.ns.as_ref(), "app.main", "{error}");
      assert_eq!(location.def.as_ref(), "main!", "{error}");
      if let Some(expected_coord) = expected_coord {
        assert_eq!(*location.coord, expected_coord, "{error}");
      }
    }
  });
}

#[test]
fn hint_fn_rejects_malformed_forms_instead_of_ignoring_them() {
  run_with_large_stack(|| {
    let cases = [
      (
        "hint-fn",
        "hint-fn expects one function type such as `hint-fn $ Fn Number (-> String)`; got 0 arguments",
      ),
      (
        "let ((target $ fn () 1)) (hint-fn target ({} (:args ([])) (:return 'Number)) :extra)",
        "hint-fn expects one function type such as `hint-fn $ Fn Number (-> String)`; got 3 arguments",
      ),
      (
        "fn (value)\n  hint-fn $ :: 'Fn $ {} (:args $ [] 'String) (:return 'String)\n  , value",
        "hint-fn expects a function type",
      ),
      (
        "let ((target 7))\n  hint-fn target $ {} (:args $ []) (:return 'Number)\n  , target",
        "two-argument `hint-fn target schema` was removed in 0.32.0",
      ),
    ];

    for (source, expected) in cases {
      let entries = load_snippet_entries(source);
      let error = runner::preprocess::ensure_ns_def_compiled(
        &entries.init_ns,
        &entries.init_def,
        &RefCell::new(vec![]),
        &CallStackList::default(),
      )
      .expect_err("malformed hint-fn source must fail preprocessing");
      assert!(
        error.msg.contains(expected),
        "hint-fn diagnostic should mention {expected:?}, got: {error}"
      );
      let location = error.location.as_ref().expect("hint-fn diagnostics must retain source location");
      assert_eq!(location.ns.as_ref(), "app.main", "{error}");
      assert_eq!(location.def.as_ref(), "main!", "{error}");
    }
  });
}

/// #2378: the two-argument `(hint-fn f schema)` form was removed in 0.32.0.
/// Signed and unsigned targets are both rejected at the target with a
/// migration hint, while a body hint keeps compiling.
#[test]
fn two_argument_hint_fn_is_rejected() {
  run_with_large_stack(|| {
    for target in ["signed", "unsigned"] {
      let entries = load_snippet_entries(&format!(
        "let
    signed $ fn (x)
      hint-fn $ Fn Dynamic (-> Number)
      , 1
    unsigned $ fn (x) x
  hint-fn {target} $ Fn Number (-> Number)
  {target} 1"
      ));
      let error = runner::preprocess::ensure_ns_def_compiled(
        &entries.init_ns,
        &entries.init_def,
        &RefCell::new(vec![]),
        &CallStackList::default(),
      )
      .expect_err("the two-argument form must fail preprocessing");
      assert!(
        error.msg.contains("E_LEGACY_HINT_FN_TARGET") || error.code.as_deref() == Some("E_LEGACY_HINT_FN_TARGET"),
        "{error}"
      );
      assert!(
        error.msg.contains(&format!("hint-fn {target} schema"))
          && error.msg.contains("removed in 0.32.0")
          && error.msg.contains("into the body of the function"),
        "{error}"
      );
      let location = error.location.as_ref().expect("the diagnostic points at the target");
      assert_eq!(location.ns.as_ref(), "app.main", "{error}");
      assert_eq!(location.def.as_ref(), "main!", "{error}");
    }

    let entries = load_snippet_entries(
      "let
    body $ fn (x)
      hint-fn $ Fn Number (-> Number)
      , x
  body 3",
    );
    runner::preprocess::ensure_ns_def_compiled(
      &entries.init_ns,
      &entries.init_def,
      &RefCell::new(vec![]),
      &CallStackList::default(),
    )
    .expect("a body hint keeps compiling");
  });
}

#[test]
fn contextual_callback_return_does_not_merge_unrelated_generic_binders() {
  run_with_large_stack(|| {
    let _strict = StrictTypesReset::enabled();
    for (name, snippet) in [(
      "callback returning unrelated binder B must not satisfy A",
      "let\n    accept $ fn (expected callback)\n      hint-fn $ Fn A\n        Fn $ -> A\n        -> Unit\n        :generics A\n      , &unit\n    caller $ fn (expected other)\n      hint-fn $ Fn A B (-> Unit) (:generics A B)\n      accept expected $ fn () other\n      , &unit\n  caller 1 |wrong",
    )] {
      let entries = load_snippet_entries(snippet);
      let warnings = RefCell::new(vec![]);
      if let Err(error) =
        runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default())
      {
        assert!(
          matches!(
            error.code.as_deref(),
            Some("E_FN_RETURN_UNPROVEN" | "E_ERASED_GENERIC_RELATION" | "E_FN_ARG_TYPE_MISMATCH")
          ),
          "{name}: expected a typed callback error, got: {} [{:?}]",
          error.msg,
          error.code
        );
        continue;
      }
      let warnings = warnings.borrow();
      assert!(
        warnings.iter().any(|warning| {
          warning.code() == Some("E_LOCAL_FN_ARG_TYPE_MISMATCH") || warning.code() == Some("E_FN_RETURN_TYPE_MISMATCH")
        }),
        "{name}: invalid callback passed without a typed diagnostic: {warnings:?}"
      );
    }
  });
}

/// #1655: a `&let`-bound lambda literal has no contextual signature, so each
/// call re-checks its body with the call's argument types.
#[test]
fn let_bound_lambda_body_is_checked_per_call() {
  run_with_large_stack(|| {
    let _strict = StrictTypesReset::enabled();
    let f = "    f $ fn (x)\n      hint-fn $ Fn Number (-> Number)\n      - x 1\n";
    let diagnostics = |body: &str| {
      let entries = load_snippet_entries(&format!("let\n{f}{body}"));
      let warnings = RefCell::new(vec![]);
      let result =
        runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default());
      let mut found: Vec<String> = warnings
        .borrow()
        .iter()
        .map(|warning| format!("{:?}: {}", warning.code(), warning.message()))
        .collect();
      if let Err(error) = result {
        found.push(format!("{:?}: {}", error.code, error.msg));
      }
      found
    };

    for (label, body) in [
      ("pass through", "    g $ fn (h x) (h x)\n  g f |abc"),
      ("fixed argument", "    apply1 $ fn (h) (h |abc)\n  apply1 f"),
      ("call a Number", "    g $ fn (h x) (h x)\n  g 1 3"),
      (
        "captured callee shadowed at the call",
        "    h f\n    g $ fn (y) (h y)\n  let\n      h $ fn (s) (str s)\n    g |abc",
      ),
    ] {
      let found = diagnostics(body);
      assert!(
        found.iter().any(|item| item.contains("with the argument types of the call to `")),
        "{label}: the call should re-check the lambda body: {found:?}"
      );
    }

    for (label, body) in [
      ("matching argument", "    g $ fn (h x) (h x)\n  g f 3"),
      ("unknown argument", "    g $ fn (h x) (h x)\n  fn (y) (g f y)"),
      ("shadowed name", "    g $ fn (h x) (h x)\n    use $ fn (g) (g f |abc)\n  , use"),
      (
        "caller shadows a captured callee",
        "    h $ fn (s) (str s)\n    g $ fn (y) (h y)\n  let\n      h f\n    g |abc",
      ),
      (
        "captured callee reassigned before the call",
        "    h $ fn (x) (+ x 1)\n    g $ fn (y) (h y)\n  set! h $ fn (s) (str s)\n  g |abc",
      ),
    ] {
      let found = diagnostics(body);
      assert!(
        !found.iter().any(|item| item.contains("with the argument types of the call to `")),
        "{label}: no diagnostic should come from re-checking: {found:?}"
      );
    }

    // Each call reports its own argument types, even at the same body location.
    let found = diagnostics("    g $ fn (h x) (h x)\n  g f |abc\n  g f :tag");
    let rechecked = found
      .iter()
      .filter(|item| item.contains("with the argument types of the call to `g`"))
      .count();
    assert_eq!(rechecked, 2, "both calls should be reported: {found:?}");
  });
}

#[test]
fn contextual_callback_output_does_not_bind_output_only_generic() {
  run_with_large_stack(|| {
    let _strict = StrictTypesReset::enabled();
    let entries = load_snippet_entries(
      "let\n    consume $ fn (callback expected)\n      hint-fn $ Fn (Fn (-> T)) T (-> T) (:generics T)\n      callback\n  consume (fn () |wrong) 17",
    );
    let warnings = RefCell::new(vec![]);
    let result = runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default());
    let warnings = warnings.borrow();
    assert!(
      result.is_ok(),
      "the invalid callback result should be diagnosed without breaking call preprocessing: {result:?}"
    );
    assert!(
      warnings.iter().any(|warning| {
        warning.code() == Some("E_FN_RETURN_TYPE_MISMATCH")
          && warning
            .message()
            .contains("declares return type `:number`, but body returns `:string`")
      }),
      "the later Number argument should determine T, then the callback's String result should be diagnosed: {warnings:?}"
    );
    assert!(
      !warnings.iter().any(|warning| {
        warning.code() == Some("E_LOCAL_FN_ARG_TYPE_MISMATCH") && warning.message().contains("arg 2 expects type `:string`")
      }),
      "the callback result must not specialize T before the later ordinary argument: {warnings:?}"
    );
  });
}

#[test]
fn contextual_callback_without_input_keeps_output_slot_open() {
  run_with_large_stack(|| {
    let _strict = StrictTypesReset::enabled();
    builtins::effects::init_effects_states();
    let check_with_main_return = |main_return: CalcitTypeAnnotation| {
      let mut snapshot = snapshot::Snapshot::default();
      let mut file = snapshot::create_file_from_snippet(
        "defn invoke (callback) $ callback\n\ndefn main! () $ invoke $ fn () 1\n\ndefn reload! () &unit",
      )
      .expect("generic callback snippet should parse");
      let output = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")));
      let callback = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
        open_reason: Default::default(),
        cases: Default::default(),
        guard: None,
        runtime_arity: None,
        generics: Arc::new(vec![]),
        where_bounds: Arc::new(vec![]),
        arg_types: vec![],
        return_type: output.clone(),
        fn_kind: SchemaKind::Fn,
        rest_type: None,
        features: Arc::new(HashSet::new()),
      })));
      file.defs.get_mut("invoke").expect("invoke definition").schema =
        Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
          open_reason: Default::default(),
          cases: Default::default(),
          guard: None,
          runtime_arity: None,
          generics: Arc::new(vec![Arc::from("T")]),
          where_bounds: Arc::new(vec![]),
          arg_types: vec![callback],
          return_type: output,
          fn_kind: SchemaKind::Fn,
          rest_type: None,
          features: Arc::new(HashSet::new()),
        })));
      for name in ["main!", "reload!"] {
        file.defs.get_mut(name).expect("entry definition").schema =
          Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
            open_reason: Default::default(),
            cases: Default::default(),
            guard: None,
            runtime_arity: None,
            generics: Arc::new(vec![]),
            where_bounds: Arc::new(vec![]),
            arg_types: vec![],
            return_type: Arc::new(if name == "main!" {
              main_return.clone()
            } else {
              CalcitTypeAnnotation::Unit
            }),
            fn_kind: SchemaKind::Fn,
            rest_type: None,
            features: Arc::new(HashSet::new()),
          })));
      }
      snapshot.files.insert("app.main".to_owned(), file);
      let entries = prepare_snapshot_entries(snapshot);
      let warnings = RefCell::new(vec![]);
      let result =
        runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default());
      (result, warnings.into_inner())
    };

    let (ok_res, ok_warnings) = check_with_main_return(CalcitTypeAnnotation::Number);
    assert!(ok_res.is_ok(), "matching return contract should succeed: {ok_res:?}");
    assert!(
      ok_warnings.is_empty(),
      "an unbound output slot stays open during callback checking and resolves to Number: {ok_warnings:?}"
    );

    let (mismatch_res, mismatch_warnings) = check_with_main_return(CalcitTypeAnnotation::String);
    assert!(
      mismatch_res.is_ok(),
      "mismatch should surface as a return warning: {mismatch_res:?}"
    );
    assert!(
      mismatch_warnings.iter().any(|warning| {
        warning.code() == Some("E_FN_RETURN_TYPE_MISMATCH")
          && warning
            .message()
            .contains("declares return type `:string`, but body returns `:number`")
      }),
      "single zero-arg callback return must not erase T to Dynamic: {mismatch_warnings:?}"
    );
  });
}

#[test]
fn contextual_callback_indirect_callable_keeps_output_slot_open() {
  run_with_large_stack(|| {
    let _strict = StrictTypesReset::enabled();
    let entries = load_snippet_entries(
      "let\n    invoke $ fn (callback)\n      hint-fn $ Fn (Fn (-> T)) (-> T) (:generics T)\n      callback\n  invoke $ fn () 1",
    );
    let warnings = RefCell::new(vec![]);
    let result = runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default());
    assert!(
      result.is_ok(),
      "an indirect generic callback output slot must remain open: {result:?}"
    );
    assert!(
      warnings.borrow().is_empty(),
      "an indirect unbound output slot must not report a false return mismatch"
    );
  });
}

#[test]
fn contextual_callback_method_owned_output_generic_is_open() {
  run_with_large_stack(|| {
    let _strict = StrictTypesReset::enabled();
    let entries = load_snippet_entries(
      "let\n    present $ Option :some 3\n    chained $ present .and-then $ fn (value)\n      Option :some $ str value\n  assert-type chained $ quote $ Option String",
    );
    let warnings = RefCell::new(vec![]);
    let result = runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default());
    assert!(
      result.is_ok(),
      "a method-owned output generic should be inferred from its inline callback: {result:?}"
    );
    let warnings = warnings.borrow();
    assert!(
      !warnings.iter().any(|warning| {
        matches!(
          warning.code(),
          Some("E_METHOD_ARG_TYPE_MISMATCH" | "E_FN_RETURN_TYPE_MISMATCH" | "E_LOCAL_FN_ARG_TYPE_MISMATCH")
        )
      }),
      "a valid callback result must not produce a method type diagnostic: {warnings:?}"
    );
  });
}

#[test]
fn contextual_callback_does_not_erase_captured_lexical_output_binder() {
  run_with_large_stack(|| {
    let _strict = StrictTypesReset::enabled();
    let entries = load_snippet_entries(
      "let\n    outer $ fn (value)\n      hint-fn $ Fn T (-> Unit) (:generics T)\n      let\n          invoke $ fn (callback)\n            hint-fn $ Fn (Fn (-> T)) (-> Unit)\n            , &unit\n        invoke $ fn () 1\n      , &unit\n  outer 2",
    );
    let warnings = RefCell::new(vec![]);
    let result = runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default());
    if let Err(error) = result {
      assert!(
        matches!(
          error.code.as_deref(),
          Some("E_FN_RETURN_UNPROVEN" | "E_ERASED_GENERIC_RELATION" | "E_FN_ARG_TYPE_MISMATCH")
        ),
        "expected a typed callback error, got: {} [{:?}]",
        error.msg,
        error.code
      );
      return;
    }
    let warnings = warnings.borrow();
    assert!(
      warnings.iter().any(|warning| {
        warning.code() == Some("E_LOCAL_FN_ARG_TYPE_MISMATCH") || warning.code() == Some("E_FN_RETURN_TYPE_MISMATCH")
      }),
      "a concrete callback result must not satisfy a captured lexical generic without a typed diagnostic: {warnings:?}"
    );
  });
}

#[test]
fn contextual_callback_preserves_proven_parts_of_composite_output() {
  run_with_large_stack(|| {
    let _strict = StrictTypesReset::enabled();
    let entries = load_snippet_entries(
      "let\n    check $ fn (key callback)\n      hint-fn $ Fn K (Fn (-> $ Map K V)) (-> Unit) (:generics K V)\n      , &unit\n    bad $ fn ()\n      hint-fn $ Fn\n        -> $ Map String Bool\n      {} $ |wrong true\n  check 1 bad",
    );
    let warnings = RefCell::new(vec![]);
    let result = runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default());
    let warnings = warnings.borrow();
    assert!(
      result.is_ok(),
      "the callback mismatch should be reported without aborting preprocessing: {result:?}"
    );
    assert!(
      warnings
        .iter()
        .any(|warning| warning.message().contains("map<:number") && warning.message().contains("map<:string")),
      "the proven Number key constraint must reject the callback's String-keyed map: {warnings:?}"
    );
  });
}

#[test]
fn contextual_callback_nested_zero_arg_return_preserves_generic_map_and_diagnostics() {
  run_with_large_stack(|| {
    let _strict = StrictTypesReset::enabled();

    // 1. Exact #2864 reproduction plus same-function nested call pass cleanly with zero warnings.
    for (label, snippet) in [
      (
        "direct #2864 reproduction",
        "let\n    frame $ fn (build)\n      hint-fn $ Fn (Fn (-> Value)) (-> Value) (:generics Value)\n      build\n    build $ fn ()\n      hint-fn $ Fn (-> (Map Tag Number))\n      {} (:a 1)\n    use-map $ fn (x)\n      hint-fn $ Fn (Map Tag V) (-> Unit) (:generics V)\n      , &unit\n  use-map $ frame build",
      ),
      (
        "same-function nested zero-arg generic call",
        "let\n    frame $ fn (build)\n      hint-fn $ Fn (Fn (-> Value)) (-> Value) (:generics Value)\n      build\n    build $ fn ()\n      hint-fn $ Fn (-> (Map Tag Number))\n      {} (:a 1)\n    use-map $ fn (x)\n      hint-fn $ Fn (Map Tag V) (-> Unit) (:generics V)\n      , &unit\n  use-map $ frame $ fn () (frame build)",
      ),
    ] {
      let entries = load_snippet_entries(snippet);
      let warnings = RefCell::new(vec![]);
      let result =
        runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default());
      assert!(result.is_ok(), "{label} should preprocess cleanly: {result:?}");
      assert!(
        warnings.borrow().is_empty(),
        "{label} should produce no warnings: {:?}",
        warnings.borrow()
      );
    }

    // 2. Concrete map assertion still rejects mismatched value type (not widened to Dynamic).
    {
      let entries = load_snippet_entries(
        "let\n    frame $ fn (build)\n      hint-fn $ Fn (Fn (-> Value)) (-> Value) (:generics Value)\n      build\n    build $ fn ()\n      hint-fn $ Fn (-> (Map Tag Number))\n      {} (:a 1)\n    m $ frame build\n  assert-type m (Map Tag String)\n  , &unit",
      );
      let warnings = RefCell::new(vec![]);
      let err = runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default())
        .expect_err("assert-type mismatch must fail preprocessing with E_ASSERT_TYPE_MISMATCH");
      assert_eq!(err.code.as_deref(), Some("E_ASSERT_TYPE_MISMATCH"), "{err}");
      assert!(
        err.msg.contains("map<:tag,:number>") && err.msg.contains("map<:tag,:string>"),
        "assert-type must see the preserved Map<Tag, Number>, got: {err}"
      );
    }

    // 3. Explicit Fn (-> Dynamic) still reports E_ERASED_GENERIC_RELATION into Map<Tag, V>.
    {
      let entries = load_snippet_entries(
        "let\n    frame $ fn (build)\n      hint-fn $ Fn (Fn (-> Value)) (-> Value) (:generics Value)\n      build\n    dyn-build $ fn ()\n      hint-fn $ Fn (-> Dynamic)\n      {} (:a 1)\n    use-map $ fn (x)\n      hint-fn $ Fn (Map Tag V) (-> Unit) (:generics V)\n      , &unit\n  use-map $ frame dyn-build",
      );
      let warnings = RefCell::new(vec![]);
      let err = runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default())
        .expect_err("explicit Dynamic callback must still fail E_ERASED_GENERIC_RELATION");
      assert_eq!(err.code.as_deref(), Some("E_ERASED_GENERIC_RELATION"), "{err}");
    }

    // 4. Named 1-arg callback contradicting ordinary argument reports arg 1 mismatch, not arg 2.
    {
      let entries = load_snippet_entries(
        "let\n    consume1 $ fn (cb expected)\n      hint-fn $ Fn (Fn Number (-> T)) T (-> T) (:generics T)\n      cb 1\n    bad $ fn (n)\n      hint-fn $ Fn Number (-> String)\n      , |wrong\n  consume1 bad 17",
      );
      let warnings = RefCell::new(vec![]);
      let result =
        runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default());
      assert!(result.is_ok(), "mismatch should surface cleanly: {result:?}");
      let warnings = warnings.borrow();
      assert!(
        warnings
          .iter()
          .any(|w| { w.code() == Some("E_LOCAL_FN_ARG_TYPE_MISMATCH") && w.message().contains("arg 1") }),
        "expected arg 1 mismatch on bad callback, got: {warnings:?}"
      );
      assert!(
        !warnings.iter().any(|w| w.message().contains("arg 2")),
        "ordinary argument 2 must win over deferred callback return: {warnings:?}"
      );
    }

    // 5. Named conflicting sibling zero-arg callbacks must not mask each other.
    {
      let entries = load_snippet_entries(
        "let\n    pick $ fn (flag a b)\n      hint-fn $ Fn Bool (Fn (-> Value)) (Fn (-> Value)) (-> Value) (:generics Value)\n      if flag (a) (b)\n    a $ fn ()\n      hint-fn $ Fn (-> Number)\n      , 1\n    b $ fn ()\n      hint-fn $ Fn (-> String)\n      , |bad\n  pick true a b",
      );
      let warnings = RefCell::new(vec![]);
      let result =
        runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default());
      assert!(result.is_ok(), "mismatch should surface cleanly: {result:?}");
      assert!(
        warnings.borrow().iter().any(|w| w.code() == Some("E_LOCAL_FN_ARG_TYPE_MISMATCH")),
        "conflicting sibling zero-arg callbacks must report E_LOCAL_FN_ARG_TYPE_MISMATCH, got: {:?}",
        warnings.borrow()
      );
    }

    // 6. Conflicting sibling callbacks with shared Map<K, V> keep strict V conflict check.
    {
      let entries = load_snippet_entries(
        "let\n    check2 $ fn (key left right)\n      hint-fn $ Fn K (Fn (-> $ Map K V)) (Fn (-> $ Map K V)) (-> Unit) (:generics K V)\n      , &unit\n    good $ fn ()\n      hint-fn $ Fn (-> $ Map Number Bool)\n      {} (1 true)\n    bad $ fn ()\n      hint-fn $ Fn (-> $ Map Number String)\n      {} (1 |bad)\n  check2 1 good bad",
      );
      let warnings = RefCell::new(vec![]);
      let result =
        runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default());
      assert!(result.is_ok(), "mismatch should surface cleanly: {result:?}");
      assert!(
        warnings.borrow().iter().any(|w| w.code() == Some("E_LOCAL_FN_ARG_TYPE_MISMATCH")),
        "sibling callback map conflict must report E_LOCAL_FN_ARG_TYPE_MISMATCH, got: {:?}",
        warnings.borrow()
      );
    }

    // 7. Zero-arg callback satisfies or fails a :where trait bound on its return generic.
    {
      let entries = load_snippet_entries(
        "let\n    need-countable $ fn (build)\n      hint-fn $ Fn (Fn (-> Value)) (-> Unit) (:generics Value) (:where $ Value Countable)\n      , &unit\n    make-map $ fn ()\n      hint-fn $ Fn (-> (Map Tag Number))\n      {} (:a 1)\n  need-countable make-map",
      );
      let warnings = RefCell::new(vec![]);
      let result =
        runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default());
      assert!(result.is_ok(), "valid trait-bounded callback should succeed: {result:?}");
      assert!(
        warnings.borrow().is_empty(),
        "Map<Tag, Number> satisfies Countable without warnings: {:?}",
        warnings.borrow()
      );
    }
    {
      let entries = load_snippet_entries(
        "let\n    need-countable $ fn (build)\n      hint-fn $ Fn (Fn (-> Value)) (-> Unit) (:generics Value) (:where $ Value Countable)\n      , &unit\n    make-number $ fn ()\n      hint-fn $ Fn (-> Number)\n      , 1\n  need-countable make-number",
      );
      let warnings = RefCell::new(vec![]);
      let result =
        runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default());
      assert!(result.is_ok(), "where bound failure reports as a warning: {result:?}");
      assert!(
        warnings.borrow().iter().any(|w| w.code() == Some("E_GENERIC_WHERE_BOUND_MISMATCH")),
        "Number return from zero-arg callback must fail Countable bound: {:?}",
        warnings.borrow()
      );
    }
  });
}

#[test]
fn strict_type_fail_reachable_unbound_slot_reports_stable_error_code() {
  run_with_large_stack(|| {
    let entries = load_fixture_entries("calcit/type-fail/type-slot-unbound-strict.cirru");
    let _strict = StrictTypesReset::enabled();
    let err = run_check_only(&entries).expect_err("reachable unbound type slot should fail strict check-only");

    assert!(err.contains("E_UNBOUND_TYPE_SLOT"), "unexpected strict type-slot error: {err}");
    assert!(err.contains("*payload"), "slot name should be actionable: {err}");
    assert!(
      err.contains("schema.args.0"),
      "schema path should identify the unresolved slot: {err}"
    );
  });
}

#[test]
fn strict_type_fail_reachable_whole_dynamic_schema_reports_stable_error_code() {
  run_with_large_stack(|| {
    let entries = load_fixture_entries("calcit/type-fail/whole-dynamic-schema-strict.cirru");
    let _strict = StrictTypesReset::enabled();
    let err = run_check_only(&entries).expect_err("reachable whole-Dynamic schema should fail strict check-only");

    assert!(
      err.contains("E_WHOLE_DYNAMIC_PUBLIC_SCHEMA"),
      "unexpected strict whole-Dynamic error: {err}"
    );
    assert!(
      err.contains("whole-Dynamic function schema"),
      "schema intent should be explicit: {err}"
    );
    assert!(err.contains("at schema"), "schema root path should be actionable: {err}");
    assert!(
      err.contains("structured `Fn` schema"),
      "replacement contract should be named: {err}"
    );
  });
}

#[test]
fn strict_mode_accepts_macro_generated_closures_without_public_schemas() {
  run_with_large_stack(|| {
    let main_schema = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
      open_reason: Default::default(),
      cases: Default::default(),
      guard: None,
      runtime_arity: None,
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      arg_types: vec![],
      return_type: Arc::new(CalcitTypeAnnotation::Number),
      fn_kind: SchemaKind::Fn,
      rest_type: None,
      features: Arc::new(HashSet::new()),
    })));
    let entries = load_snippet_entries_with_main_schema("defn main! ()\n  if-let (x $ Option :some 1) x 0", Some(main_schema));
    let _strict = StrictTypesReset::enabled();

    run_check_only(&entries).expect("strict mode should accept the internal closure generated by if-let");
  });
}

#[test]
fn strict_mode_rejects_source_definition_reached_from_macro_expansion_without_public_schema() {
  run_with_large_stack(|| {
    let main_schema = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
      open_reason: Default::default(),
      cases: Default::default(),
      guard: None,
      runtime_arity: None,
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      arg_types: vec![],
      return_type: Arc::new(CalcitTypeAnnotation::Number),
      fn_kind: SchemaKind::Fn,
      rest_type: None,
      features: Arc::new(HashSet::new()),
    })));
    let entries = load_snippet_entries_with_main_schema(
      "defn independent-source (x) x\n\ndefmacro call-independent ()\n  quasiquote $ independent-source 1\n\ndefn main! ()\n  call-independent",
      Some(main_schema),
    );
    let _strict = StrictTypesReset::enabled();

    let err =
      run_check_only(&entries).expect_err("a source definition reached through a macro expansion must still declare a public schema");
    assert!(err.contains("E_WHOLE_DYNAMIC_PUBLIC_SCHEMA"), "unexpected strict error: {err}");
    assert!(err.contains("independent-source"), "error should name the source definition: {err}");
  });
}

#[test]
fn strict_mode_keeps_source_optional_parameter_validation_under_macro_ancestry() {
  run_with_large_stack(|| {
    let main_schema = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
      open_reason: Default::default(),
      cases: Default::default(),
      guard: None,
      runtime_arity: None,
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      arg_types: vec![],
      return_type: Arc::new(CalcitTypeAnnotation::Number),
      fn_kind: SchemaKind::Fn,
      rest_type: None,
      features: Arc::new(HashSet::new()),
    })));
    let entries = load_snippet_entries_with_main_schema(
      "defn independent-source (x ? y) x\n\ndefmacro call-independent ()\n  quasiquote $ independent-source 1\n\ndefn main! ()\n  call-independent",
      Some(main_schema),
    );
    let _strict = StrictTypesReset::enabled();

    let err = run_check_only(&entries).expect_err("source-owned optional parameters must stay invalid under macro ancestry");
    assert!(err.contains("E_LEGACY_OPTIONAL_PARAM"), "unexpected strict error: {err}");
  });
}

#[test]
fn if_join_preserves_option_payload_for_arithmetic_checks() {
  run_with_large_stack(|| {
    let entries =
      load_snippet_entries("defn bad () :number\n  let\n      x $ if (> 1 2) 0 (min ([] 1 2))\n    * 10 x\n\ndefn main! ()\n  bad\n");

    let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);
    runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, "bad", &warnings, &CallStackList::default())
      .expect("the Option-tainted arithmetic body should preprocess without a hard failure");
    assert!(
      warnings
        .borrow()
        .iter()
        .any(|warning| warning.code() == Some("E_FN_ARG_TYPE_MISMATCH") && warning.message().contains("Option")),
      "expected an Option payload mismatch diagnostic: {:?}",
      warnings.borrow()
    );
  });
}

#[test]
fn non_diverging_if_branch_still_cannot_enter_an_option_contract() {
  run_with_large_stack(|| {
    let entries =
      load_snippet_entries("defn main! ()\n  let\n      value $ if (> 1 0) (Option :some 1) |wrong\n    option:unwrap value");
    let _strict = StrictTypesReset::enabled();
    let error = run_check_only(&entries).expect_err("a returning String branch must not be treated like raise");
    assert!(error.contains("E_DYNAMIC_NOMINAL_ARGUMENT"), "unexpected error: {error}");
  });
}

#[test]
fn defimpl_rejects_legacy_tag_arguments() {
  run_with_large_stack(|| {
    let entries = load_snippet_entries("defn main! ()\n  defimpl :LegacyImpl :LegacyTrait\n    .dummy $ fn (x) x");

    let err = run_check_only(&entries).expect_err("legacy tag defimpl must be rejected");
    assert!(err.contains("E_LEGACY_DEFIMPL_TAG"), "unexpected error: {err}");
  });
}

#[test]
fn defimpl_rejects_impl_name_as_first_argument() {
  run_with_large_stack(|| {
    let entries = load_snippet_entries(
      "def Sized $ deftrait Sized $ .size $ Fn Self (-> Number)\ndefstruct Box (:n Number)\ndef BoxSizedImpl $ defimpl BoxSizedImpl Sized\n  .size $ fn (self) 1\ndefn main! () (Box :n 1)",
    );

    let warnings = RefCell::new(vec![]);
    let err = runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, "BoxSizedImpl", &warnings, &CallStackList::default())
      .expect_err("defimpl naming an impl instead of a type must be rejected");
    assert!(err.to_string().contains("E_LEGACY_DEFIMPL_NAME"), "unexpected error: {err}");
  });
}

#[test]
fn top_level_impl_traits_is_rejected() {
  run_with_large_stack(|| {
    let entries = load_snippet_entries(
      "def Sized $ deftrait Sized $ .size $ Fn Self (-> Number)\ndefstruct Box0 (:n Number)\ndef SizedImpl $ defimpl Box0 Sized\n  .size $ fn (self) 1\ndef Box $ impl-traits Box0 SizedImpl\ndefn main! () (Box :n 1)",
    );

    let warnings = RefCell::new(vec![]);
    let result = runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, "Box", &warnings, &CallStackList::default());
    let collected = warnings
      .borrow()
      .iter()
      .map(|warning| warning.to_string())
      .collect::<Vec<_>>()
      .join("\n");
    assert!(
      result.is_err() || collected.contains("E_REMOVED_CORE_FUNCTION"),
      "top-level impl-traits must be rejected: {result:?}\n{collected}"
    );
    assert!(
      collected.contains("E_REMOVED_CORE_FUNCTION"),
      "expected E_REMOVED_CORE_FUNCTION:\n{collected}"
    );
  });
}

#[test]
fn top_level_qualified_impl_traits_is_rejected() {
  run_with_large_stack(|| {
    let entries = load_snippet_entries(
      "def Sized $ deftrait Sized $ .size $ Fn Self (-> Number)\ndefstruct Box0 (:n Number)\ndef SizedImpl $ defimpl Box0 Sized\n  .size $ fn (self) 1\ndef Box $ calcit.core/impl-traits Box0 SizedImpl\ndefn main! () (Box :n 1)",
    );

    let warnings = RefCell::new(vec![]);
    let result = runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, "Box", &warnings, &CallStackList::default());
    let collected = warnings
      .borrow()
      .iter()
      .map(|warning| warning.to_string())
      .collect::<Vec<_>>()
      .join("\n");
    assert!(
      result.is_err() || collected.contains("E_REMOVED_CORE_FUNCTION"),
      "top-level qualified impl-traits must be rejected: {result:?}\n{collected}"
    );
    assert!(
      collected.contains("E_REMOVED_CORE_FUNCTION"),
      "expected E_REMOVED_CORE_FUNCTION:\n{collected}"
    );
  });
}

#[test]
fn public_check_reaches_unused_definitions_without_changing_entry_check_semantics() {
  run_with_large_stack(|| {
    builtins::effects::init_effects_states();
    let mut snapshot = snapshot::Snapshot::default();
    snapshot
      .entries
      .get_mut(snapshot::DEFAULT_ENTRY_NAME)
      .expect("default entry")
      .target = Some(snapshot::SnapshotTarget::Node);
    let mut file = snapshot::create_file_from_snippet(concat!(
      "defn main! () &unit\n\n",
      "defn reload! () &unit\n\n",
      "defn unused-bad ()\n  + 1 |bad",
    ))
    .expect("public-check snippet should parse");
    let fn_schema = |return_type| {
      Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
        open_reason: Default::default(),
        cases: Default::default(),
        guard: None,
        runtime_arity: None,
        generics: Arc::new(vec![]),
        where_bounds: Arc::new(vec![]),
        arg_types: vec![],
        return_type: Arc::new(return_type),
        fn_kind: SchemaKind::Fn,
        rest_type: None,
        features: Arc::new(HashSet::new()),
      })))
    };
    file.defs.get_mut("main!").expect("main entry").schema = fn_schema(CalcitTypeAnnotation::Unit);
    file.defs.get_mut("reload!").expect("reload entry").schema = fn_schema(CalcitTypeAnnotation::Unit);
    file.defs.get_mut("unused-bad").expect("unused entry").schema = fn_schema(CalcitTypeAnnotation::Number);
    snapshot.files.insert("app.main".to_owned(), file);

    let project_namespaces = HashSet::from(["app.main".to_owned()]);
    let entries = prepare_snapshot_entries(snapshot.clone());
    let _strict = StrictTypesReset::enabled();
    run_check_only(&entries).expect("ordinary entry check must retain reachability semantics");

    let error = public_api_check::run(
      &calcit::cli_args::CheckPublicCommand {
        ns: vec!["app.main".to_owned()],
        format: "json".to_owned(),
        deps: false,
        summary_only: false,
      },
      &snapshot,
      &project_namespaces,
      None,
    )
    .expect_err("public check must preprocess an unused invalid definition");
    assert!(error.contains("2 passed"), "unexpected public-check outcome: {error}");
  });
}

#[test]
fn public_check_runs_default_proof_audit_after_ordinary_check() {
  run_with_large_stack(|| {
    builtins::effects::init_effects_states();
    let mut snapshot = snapshot::Snapshot::default();
    snapshot
      .entries
      .get_mut(snapshot::DEFAULT_ENTRY_NAME)
      .expect("default entry")
      .target = Some(snapshot::SnapshotTarget::Node);
    let mut file = snapshot::create_file_from_snippet(concat!(
      "defn main! () &unit\n\n",
      "defn reload! () &unit\n\n",
      "defn as-number (x) x",
    ))
    .expect("public-check snippet should parse");
    let fn_schema = |arg_types, return_type| {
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
    file.defs.get_mut("main!").expect("main entry").schema = fn_schema(vec![], CalcitTypeAnnotation::Unit);
    file.defs.get_mut("reload!").expect("reload entry").schema = fn_schema(vec![], CalcitTypeAnnotation::Unit);
    file.defs.get_mut("as-number").expect("unproven entry").schema =
      fn_schema(vec![calcit::calcit::DYNAMIC_TYPE.clone()], CalcitTypeAnnotation::Number);
    snapshot.files.insert("app.main".to_owned(), file);

    // #2506: the ordinary pass accepts the declared return; the default proof
    // audit, as in plain `--check-only`, rejects it for the selected definition.
    let project_namespaces = HashSet::from(["app.main".to_owned()]);
    let entries = prepare_snapshot_entries(snapshot.clone());
    let _strict = StrictTypesReset::enabled();
    // The ordinary pass alone accepts the definition, so a public-check
    // failure below can only come from the proof audit.
    let warnings = RefCell::new(vec![]);
    runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, "as-number", &warnings, &CallStackList::default())
      .expect("the ordinary pass accepts a declared return");
    assert!(
      warnings.borrow().is_empty(),
      "unexpected ordinary warnings: {:?}",
      warnings.borrow()
    );
    let error = public_api_check::run(
      &calcit::cli_args::CheckPublicCommand {
        ns: vec!["app.main".to_owned()],
        format: "json".to_owned(),
        deps: false,
        summary_only: false,
      },
      &snapshot,
      &project_namespaces,
      None,
    )
    .expect_err("public check must run the default proof audit");
    assert!(error.contains("2 passed"), "unexpected public-check outcome: {error}");
  });
}

#[test]
fn strict_mode_runs_definition_tests_with_generated_function_schemas() {
  run_with_large_stack(|| {
    builtins::effects::init_effects_states();
    injection::inject_platform_apis();
    let namespace = format!("app.strict-definition-test-{}", std::process::id());
    let mut project = snapshot::Snapshot::default();
    let mut file = snapshot::create_file_from_snippet(&format!(
      "ns {namespace}\n  :require\n    calcit.test :refer $ is=\n\ndefn checked () true"
    ))
    .expect("test project should parse");
    let checked = file.defs.get_mut("checked").expect("checked should exist");
    checked.schema = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
      open_reason: Default::default(),
      cases: Default::default(),
      guard: None,
      runtime_arity: None,
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      arg_types: vec![],
      return_type: Arc::new(CalcitTypeAnnotation::Bool),
      fn_kind: SchemaKind::Fn,
      rest_type: None,
      features: Arc::new(HashSet::new()),
    })));
    checked.tests.push(snapshot::TestEntry {
      name: "core-assert-equality".to_owned(),
      code: Cirru::List(vec![Cirru::leaf("is="), Cirru::leaf("1"), Cirru::leaf("1")]),
      tags: HashSet::new(),
    });
    project.files.insert(namespace.clone(), file);
    for (core_ns, core_file) in &cached_core_snapshot().files {
      project.files.insert(core_ns.clone(), core_file.clone());
    }
    let project_namespaces = HashSet::from([namespace]);
    runner::preprocess::set_project_namespaces(&project_namespaces);
    let options = TestCommand {
      target: None,
      name: None,
      tag: vec![],
      exclude_tag: vec![],
      affected: vec![],
      list: false,
      fail_fast: false,
      require_match: false,
      summary_only: false,
      format: "human".to_owned(),
    };
    let _strict = StrictTypesReset::enabled();

    run_tests(&options, &project, &project_namespaces).expect(
      "strict mode should preserve trusted core macro provenance while executing a definition test through a typed synthetic wrapper",
    );
  });
}
