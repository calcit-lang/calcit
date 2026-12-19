use super::super::*;
use super::*;

#[test]
fn option_truthiness_is_an_error_except_as_the_last_and_operand() {
  run_with_large_stack(|| {
    // `get` lowers to a call without a coordinate; the error still points at
    // the written condition. The last `and` operand is a returned value.
    let entries = load_snippet_entries("let\n    m $ {} (:a 1)\n  [] (if (get m :a) 1 2) (and true (get m :a))");
    let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);
    runner::preprocess::take_advisories();
    runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default())
      .expect("Option conditions preprocess into blocking advisories");
    let nil_checks = runner::preprocess::take_advisories()
      .into_iter()
      .filter(|advisory| advisory.code() == Some(snapshot::OPTION_NIL_CHECK_ERROR))
      .collect::<Vec<_>>();
    assert_eq!(nil_checks.len(), 2, "both `if` and `and` conditions fail: {nil_checks:?}");
    assert_ne!(nil_checks[0].location().def.as_ref(), calcit::calcit::GENERATED_DEF);
  });
}

#[test]
fn nil_tests_on_option_literals_are_errors() {
  run_with_large_stack(|| {
    // `nil?` resolves to a builtin proc whose head carries no coordinate, and
    // inside `let` the call has none either; the error falls back to the
    // enclosing source form instead of degrading to a warning.
    let entries = load_snippet_entries(
      "let\n    a $ nil? None\n    b $ nil? (Some 1)\n    c $ non-nil? None\n    d $ non-nil? (Some 1)\n  [] a b c d",
    );
    let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);
    runner::preprocess::take_advisories();
    runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default())
      .expect("nil tests on Option literals preprocess into blocking advisories");
    let nil_checks = runner::preprocess::take_advisories()
      .into_iter()
      .filter(|advisory| advisory.code() == Some(snapshot::OPTION_NIL_CHECK_ERROR))
      .collect::<Vec<_>>();
    assert_eq!(nil_checks.len(), 4, "every literal nil test fails: {nil_checks:?}");
    for check in &nil_checks {
      assert_ne!(check.location().def.as_ref(), calcit::calcit::GENERATED_DEF);
      assert!(!check.message().contains("/??"), "names the def: {}", check.message());
    }
    assert!(
      !warnings.borrow().iter().any(|warning| warning.code() == Some("E_ENUM_CONTRACT")),
      "no leftover warning: {:?}",
      warnings.borrow()
    );
  });
}

#[test]
fn option_none_arm_on_an_option_is_not_a_nil_check() {
  run_with_large_stack(|| {
    // Only the user-written `nil? x` is an E_NIL_LITERAL_FORBIDDEN error; matching `(:none)` is not.
    let entries =
      load_snippet_entries("let\n    m $ {} (:a 1)\n    x $ get m :a\n  [] (nil? x)\n    match x\n      (:none) 1\n      (:some _) 2");
    let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);
    runner::preprocess::take_advisories();
    runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default())
      .expect("option match preprocesses");
    let nil_checks = runner::preprocess::take_advisories()
      .into_iter()
      .filter(|advisory| advisory.code() == Some(snapshot::OPTION_NIL_CHECK_ERROR))
      .collect::<Vec<_>>();
    assert_eq!(nil_checks.len(), 1, "`nil? x` fails, the match guard does not: {nil_checks:?}");
    assert!(
      nil_checks.iter().all(|check| !check.message().contains("match_v")),
      "{nil_checks:?}"
    );
  });
}

#[test]
fn direct_option_helper_calls_warn_but_core_macro_expansions_do_not() {
  run_with_large_stack(|| {
    // `if-let` expands to `option:fold`, and `f` is a local alias of a helper;
    // only the helper calls written by name warn (#2653).
    let entries = load_snippet_entries(
      "let\n    m $ {} (:a 1)\n    x $ get m :a\n  [] (option:unwrap-or x 0) (option:map x inc) (if-let (v x) v 0) (.unwrap-or x 0)\n    let\n        f option:unwrap\n      f x",
    );
    let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);
    runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default())
      .expect("helper calls preprocess with warnings");
    let helper_calls = warnings
      .borrow()
      .iter()
      .filter(|warning| warning.code() == Some("E_OPTION_HELPER_CALL"))
      .map(|warning| warning.message().to_owned())
      .collect::<Vec<_>>();
    assert_eq!(helper_calls.len(), 2, "{helper_calls:?}");
    assert!(helper_calls[0].contains("`.unwrap-or`"), "{helper_calls:?}");
    assert!(helper_calls[1].contains("`.map`"), "{helper_calls:?}");
  });
}

#[test]
fn option_migration_source_calls_fail_during_preprocessing() {
  run_with_large_stack(|| {
    let entries = load_snippet_entries(
      "do\n  = |dev $ get-env |mode\n  let\n      x $ get-env |mode\n    non-nil? x\n  assoc (get ({} (:a ({}))) :a) :b 1\n  let\n      op $ :: :session/connect\n      tag-name $ nth op 0\n    starts-with? tag-name :session/",
    );
    let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);

    runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default())
      .expect("Option migration examples should preprocess with warnings, not reach runtime");

    let warnings = warnings.borrow();
    // `non-nil?` on an Option is blocking since 0.41.0 (#2653).
    let advisories = runner::preprocess::take_advisories();
    assert!(
      advisories.iter().any(|advisory| {
        advisory.code() == Some(snapshot::OPTION_NIL_CHECK_ERROR) && advisory.message().contains("`non-nil?` on Option value")
      }),
      "`non-nil?` on an Option should be an error, got: {advisories:?}"
    );
    for operation in ["=", "assoc"] {
      assert!(
        warnings.iter().any(|warning| {
          warning.code() == Some("E_ENUM_CONTRACT")
            && warning.message().contains(&format!("`{operation}` consumes nominal enum `Option`"))
        }),
        "ordinary source call `{operation}` should report an Option migration warning, got: {warnings:?}"
      );
    }
    assert!(
      warnings.iter().any(|warning| {
        warning.code() == Some("E_FN_ARG_TYPE_MISMATCH")
          && warning.message().contains("Proc `starts-with?` arg 1 expects type `:string`")
          && warning.message().contains("Option")
      }),
      "starts-with? should reject an Option argument during preprocessing, got: {warnings:?}"
    );
  });
}

#[test]
fn buffer_list_procs_reject_tag_receivers() {
  run_with_large_stack(|| {
    for (operation, source) in [
      ("&buf-list:push", "&buf-list:push :buf-list 1"),
      ("&buf-list:concat", "&buf-list:concat :buf-list ([] 1)"),
      ("&buf-list:count", "&buf-list:count :buf-list"),
      ("&buf-list:to-list", "&buf-list:to-list :buf-list"),
    ] {
      let entries = load_snippet_entries(source);
      let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);
      runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default())
        .expect("invalid buffer-list input should produce a type diagnostic before runtime");

      let warnings = warnings.borrow();
      assert!(
        warnings.iter().any(|warning| {
          warning.code() == Some("E_FN_ARG_TYPE_MISMATCH")
            && warning
              .message()
              .contains(&format!("Proc `{operation}` arg 1 expects type `:buf-list`"))
            && warning.message().contains("got `:tag`")
        }),
        "{operation} should reject a Tag receiver during preprocessing, got: {warnings:?}"
      );
    }
  });
}

#[test]
fn enum_definition_constructor_requires_an_entry() {
  run_with_large_stack(|| {
    let entries = load_snippet_entries("def BadEnum $ &enum-def:new :Empty\ndefn main! () BadEnum");
    let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);
    runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, "BadEnum", &warnings, &CallStackList::default())
      .expect("missing EnumDef entry should be diagnosed during preprocessing");

    let warnings = warnings.borrow();
    assert!(
      warnings.iter().any(|warning| {
        warning.code() == Some("E_ARITY") && warning.message().contains("Proc `&enum-def:new` expects at least 2 args, got 1")
      }),
      "expected an arity diagnostic for an EnumDef without entries, got: {warnings:?}"
    );
  });
}

#[test]
fn union_definition_requires_two_member_forms_with_a_local_name() {
  run_with_large_stack(|| {
    let entries = load_snippet_entries("let ((name :CssValue)) (&union-def:new name (quote Number))");
    let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);
    let err = runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default())
      .expect_err("local &union-def:new should also be rejected as non-top-level");
    assert_eq!(err.code.as_deref(), Some("E_STATIC_CORE_BOUNDARY"));
    let warnings = warnings.borrow();
    assert!(
      warnings.iter().any(|warning| {
        warning.code() == Some("E_ARITY") && warning.message().contains("Proc `&union-def:new` expects at least 3 args, got 2")
      }),
      "expected a UnionDef arity diagnostic, got: {warnings:?}"
    );
  });
}

#[test]
fn cirru_format_and_parse_procs_reject_number_inputs_before_runtime() {
  run_with_large_stack(|| {
    for (source, proc_name, expected_type) in [
      ("parse-cirru-list 1", "parse-cirru-list", ":string"),
      ("format-cirru 1", "format-cirru", "list<type calcit.core/CirruNode>"),
      (
        "format-cirru-one-liner 1",
        "format-cirru-one-liner",
        "list<type calcit.core/CirruNode>",
      ),
    ] {
      let (res, warnings) = preprocess_snippet(source);
      res.expect("invalid cirru proc input should produce a type warning before runtime");
      assert_has_warning(
        &warnings,
        "E_FN_ARG_TYPE_MISMATCH",
        &[&format!("Proc `{proc_name}` arg 1 expects type `{expected_type}`"), "got `:number`"],
        proc_name,
      );
    }
  });
}

#[test]
fn strict_mode_rejects_implicit_option_and_result_stringification() {
  run_with_large_stack(|| {
    let _strict = StrictTypesReset::enabled();
    let main_schema = simple_fn_schema(vec![], Arc::new(CalcitTypeAnnotation::String));
    for (source, operation, nominal) in [
      ("defn main! ()\n  str $ Option :some :remove", "str", "Option"),
      ("defn main! ()\n  &turn-string $ Result :err |failed", "&turn-string", "Result"),
    ] {
      let entries = load_snippet_entries_with_main_schema(source, Some(main_schema.clone()));
      let (res, _) = preprocess_entries(&entries);
      let error = res.expect_err("strict stringification should fail during preprocessing");
      assert_eq!(error.code.as_deref(), Some("E_ENUM_CONTRACT"));
      assert!(error.msg.contains(&format!("`{operation}`")), "unexpected error: {error:?}");
      assert!(error.msg.contains(nominal), "unexpected error: {error:?}");
      assert!(error.msg.contains("to-lispy-string"), "unexpected error: {error:?}");
    }
  });
}

#[test]
fn strict_mode_keeps_explicit_enum_representation_and_plain_stringification() {
  run_with_large_stack(|| {
    let _strict = StrictTypesReset::enabled();
    let main_schema = simple_fn_schema(vec![], Arc::new(CalcitTypeAnnotation::String));
    let entries = load_snippet_entries_with_main_schema(
      "defn main! ()\n  str |prefix 1 $ to-lispy-string $ Option :some :remove",
      Some(main_schema),
    );
    preprocess_entries(&entries)
      .0
      .expect("strict code should accept ordinary values and an explicit Option representation");
  });
}

#[test]
fn turn_string_accepts_only_five_builtin_scalars_at_compile_time() {
  run_with_large_stack(|| {
    let _strict = StrictTypesReset::enabled();
    let main_schema = simple_fn_schema(vec![], Arc::new(CalcitTypeAnnotation::String));
    for expr in [
      "&turn-string true",
      "&turn-string 42",
      "&turn-string |hello",
      "&turn-string :ready",
      "&turn-string $ quote sym",
    ] {
      let source = format!("defn main! ()\n  {expr}");
      let entries = load_snippet_entries_with_main_schema(&source, Some(main_schema.clone()));
      let (res, warnings) = preprocess_entries(&entries);
      res.unwrap_or_else(|err| panic!("expected `{expr}` to pass preprocessing, got: {err:?}"));
      assert!(warnings.is_empty(), "expected `{expr}` to produce no warnings, got: {warnings:?}");
    }

    for (expr, actual_fragment) in [
      ("&turn-string $ [] 1 2", "list<number>"),
      ("&turn-string &unit", ":unit"),
      ("&turn-string $ &{} :a 1", "map<"),
      ("&turn-string $ #{} 1", "set<number>"),
    ] {
      let source = format!("defn main! ()\n  {expr}");
      let entries = load_snippet_entries_with_main_schema(&source, Some(main_schema.clone()));
      let (res, warnings) = preprocess_entries(&entries);
      assert!(res.is_ok(), "proc argument mismatch should be reported as warning for `{expr}`");
      assert_has_warning(
        &warnings,
        "E_FN_ARG_TYPE_MISMATCH",
        &["Proc `&turn-string` arg 1 expects type `:string`", actual_fragment],
        expr,
      );
    }

    let nil_entries = load_snippet_entries_with_main_schema("defn main! ()\n  &turn-string nil", Some(main_schema));
    let (nil_res, nil_warnings) = preprocess_entries(&nil_entries);
    assert!(
      nil_res.is_err() || !nil_warnings.is_empty(),
      "`&turn-string nil` must be rejected at compile time"
    );
  });
}

#[test]
fn tightened_descriptor_and_syntax_contracts_3615() {
  run_with_large_stack(|| {
    let _strict = StrictTypesReset::enabled();
    let unit_schema = simple_fn_schema(vec![], Arc::new(CalcitTypeAnnotation::Unit));
    let string_schema = simple_fn_schema(vec![], Arc::new(CalcitTypeAnnotation::String));

    for (expr, schema) in [
      ("format-cirru $ parse-cirru-list \"|a (b c)\"", string_schema.clone()),
      ("format-cirru-one-liner $ [] |+ |1 |2", string_schema.clone()),
      ("&inspect-type 42", unit_schema.clone()),
      ("&inspect-type 42 :fail-on-dynamic", unit_schema.clone()),
      (
        "do\n    &trait::new :DemoRequires ([] ([] :ping :fn)) ([] Eq)\n    , &unit",
        unit_schema.clone(),
      ),
    ] {
      let source = format!("defn main! ()\n  {expr}");
      let entries = load_snippet_entries_with_main_schema(&source, Some(schema));
      let (res, warnings) = preprocess_entries(&entries);
      res.unwrap_or_else(|err| panic!("expected `{expr}` to pass preprocessing, got: {err:?}"));
      assert!(warnings.is_empty(), "expected `{expr}` to produce no warnings, got: {warnings:?}");
    }

    for (expr, schema, expected_proc, actual_fragment) in [
      (
        "format-cirru $ [] $ [] 1 2",
        string_schema.clone(),
        "Proc `format-cirru` arg 1 expects type `list<type calcit.core/CirruNode>`",
        "list<list<number>>",
      ),
      (
        "format-cirru-one-liner $ [] 1 2",
        string_schema,
        "Proc `format-cirru-one-liner` arg 1 expects type `list<type calcit.core/CirruNode>`",
        "list<number>",
      ),
      (
        "let\n      xs $ [] 1\n    &trait::new :BadRequires ([]) xs\n    , &unit",
        unit_schema.clone(),
        "Proc `&trait::new` arg 3 expects type `list<trait>`",
        "list<number>",
      ),
      (
        "register-calcit-builtin-impls |bad",
        unit_schema,
        "Proc `register-calcit-builtin-impls` arg 1 expects type `:js-object`",
        ":string",
      ),
    ] {
      let source = format!("defn main! ()\n  {expr}");
      let entries = load_snippet_entries_with_main_schema(&source, Some(schema));
      let (res, warnings) = preprocess_entries(&entries);
      assert!(res.is_ok(), "proc argument mismatch should be reported as warning for `{expr}`");
      assert_has_warning(&warnings, "E_FN_ARG_TYPE_MISMATCH", &[expected_proc, actual_fragment], expr);
    }
  });
}

#[test]
fn dynamic_option_method_receiver_fails_during_preprocessing() {
  run_with_large_stack(|| {
    let entries =
      load_snippet_entries("defn consume-dynamic (value)\n  value .unwrap-or 0\n\ndefn main! ()\n  consume-dynamic (Option :some 1)");
    let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);

    runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default())
      .expect("Dynamic Option method misuse should report before runtime");

    let warnings = warnings.borrow();
    let matched = warnings
      .iter()
      .filter(|warning| warning.code() == Some("E_DYNAMIC_METHOD_DISPATCH"))
      .collect::<Vec<_>>();
    assert_eq!(matched.len(), 1, "expected one Dynamic Option-method warning, got: {warnings:?}");
    assert!(matched[0].message().contains("`.unwrap-or`"));
    assert!(matched[0].message().contains("`option:*` or `result:*`"));
  });
}

#[test]
fn option_fold_callbacks_share_return_type_during_preprocessing() {
  run_with_large_stack(|| {
    let snippets = [
      "option:fold (Option :some 1) (fn () |wrong) identity",
      "option:fold (Option :some 1) (fn () |wrong) (fn (x) 1)",
      "defmacro fold-or (base fallback)\n  quasiquote $ option:fold\n    , ~base\n    fn () ~fallback\n    , identity\n\ndefn main! () $ fold-or (Option :some 1) |wrong",
    ];

    for snippet in snippets {
      let entries = load_snippet_entries(snippet);
      let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);
      runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default())
        .expect("option:fold mismatch should surface as a preprocessing warning");
      let warnings = warnings.borrow();
      assert!(
        warnings
          .iter()
          .any(|warning| { warning.code() == Some("E_FN_ARG_TYPE_MISMATCH") && warning.message().contains("calcit.core/option:fold") }),
        "option:fold callback mismatch should be reported for {snippet:?}, got: {warnings:?}"
      );
    }
  });
}

#[test]
fn option_returning_api_type_mismatches_include_unwrap_and_match_help() {
  run_with_large_stack(|| {
    let entries = load_snippet_entries("do\n  &+ (find-index ([] 1 2) $ fn (x) = x 2) 1\n  starts-with? (get-env |HOME) |/");
    let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);

    runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default())
      .expect("Option-returning API examples should preprocess with migration warnings");

    let warnings = warnings.borrow();
    for inferred in ["Option<:number>", "Option<:string>"] {
      let warning = warnings
        .iter()
        .find(|warning| warning.code() == Some("E_FN_ARG_TYPE_MISMATCH") && warning.message().contains(inferred))
        .unwrap_or_else(|| panic!("missing mismatch for {inferred}; warnings: {warnings:?}"));
      assert!(warning.message().contains("inferred type"), "warning: {warning:?}");
      assert!(
        warning.message().contains("typed `*-or` query helper when available"),
        "warning: {warning:?}"
      );
      assert!(warning.message().contains(".unwrap-or"), "warning: {warning:?}");
      assert!(warning.message().contains("native `match`"), "warning: {warning:?}");
    }
  });
}

#[test]
fn required_struct_field_access_inside_local_fn_keeps_its_diagnostic() {
  run_with_large_stack(|| {
    // Expanding the `{}` receiver drops symbol locations; inside the `fn` macro body the
    // access must still count as source code, with or without a return hint (#1748).
    for hint in ["", "\n        hint-fn $ Fn (-> String)"] {
      let entries = load_snippet_entries(&format!(
        "let\n    read $ fn (){hint}\n        decode-map-as (:file ({{}} (:file |a))) 'String\n  read"
      ));
      let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);
      let _ = runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default());
      let warnings = warnings.borrow();
      assert!(
        warnings.iter().any(|warning| warning.code() == Some("E_STRUCT_CONTRACT")),
        "hint {hint:?} must keep the required field diagnostic, got: {warnings:?}"
      );
    }
  });
}

#[test]
fn required_struct_field_access_does_not_fall_back_to_option_lookup() {
  run_with_large_stack(|| {
    let entries = load_snippet_entries(
      "do\n  let\n      record $ {} (:name |Ada)\n      name $ :name record\n    , name\n  let\n      Person $ defstruct Person (:name 'String)\n      person $ %{} Person (:name |Ada)\n      name $ :name person\n    assert-type name 'String\n  let\n      Person $ defstruct Person (:name 'String)\n      person $ %{} Person (:name |Ada)\n    :missing person\n  let\n      Person $ defstruct Person (:name 'String)\n      person $ %{} Person (:name |Ada)\n    get person :name",
    );
    let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);

    let error = runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default())
      .expect_err("a statically known Struct must reject optional `get` lookup");
    assert_eq!(error.code.as_deref(), Some("E_STRUCT_CONTRACT"));
    assert!(error.msg.contains("use `(:field value)`"));
    assert!(error.location.is_some(), "the current source location must remain available");
    assert!(
      !error.msg.contains("0.14.15"),
      "current Struct errors must not require a historical CLI"
    );
    assert!(!error.msg.contains("required-struct-field-v1"));

    let warnings = warnings.borrow();
    let required_warnings = warnings
      .iter()
      .filter(|warning| warning.code() == Some("E_STRUCT_CONTRACT") && warning.message().contains("required field access"))
      .collect::<Vec<_>>();
    assert_eq!(
      required_warnings.len(),
      1,
      "only the Map-backed field syntax should require a Struct declaration, got: {warnings:?}"
    );
    assert!(
      required_warnings[0]
        .message()
        .contains("use `(get value :name)` only when absence is intentional")
    );

    let unknown_field_warnings = warnings
      .iter()
      .filter(|warning| warning.code() == Some("E_STRUCT_CONTRACT") && warning.message().contains("does not exist in struct"))
      .collect::<Vec<_>>();
    assert_eq!(
      unknown_field_warnings.len(),
      1,
      "a missing declared Struct field should fail before runtime, got: {warnings:?}"
    );
    assert!(
      unknown_field_warnings[0]
        .message()
        .contains("Field `:missing` does not exist in struct `Person`")
    );
  });
}

/// `let{}` binds Struct fields by name; misspelt fields and non-Struct receivers
/// must be reported at check time whether the data is a symbol or an expression (#2697).
#[test]
fn let_struct_destructure_reports_field_and_receiver_errors() {
  run_with_large_stack(|| {
    let codes = |body: &str| -> Vec<(Option<String>, String)> {
      let entries = load_snippet_entries(&format!(
        "let\n    Task $ defstruct Task (:id Number) (:text String)\n    task $ Task :id 1 :text |a\n  {body}"
      ));
      let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);
      let _ = runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default());
      warnings
        .borrow()
        .iter()
        .map(|w| (w.code().map(str::to_owned), w.message().to_string()))
        .filter(|(_, m)| !m.contains("eprintln"))
        .collect()
    };
    let has = |diagnostics: &[(Option<String>, String)], code: &str, text: &str| {
      diagnostics.iter().any(|(c, m)| c.as_deref() == Some(code) && m.contains(text))
    };

    let ok = codes("let{} (id text) task $ + id $ .len text");
    assert!(ok.is_empty(), "declared fields should check cleanly: {ok:?}");

    for body in ["let{} (id txt) task id", "let{} (id txt) (do task) id"] {
      let diagnostics = codes(body);
      assert!(
        has(&diagnostics, "E_STRUCT_CONTRACT", "Field `:txt` does not exist in struct `Task`"),
        "`{body}` must report the misspelt field: {diagnostics:?}"
      );
    }

    let mismatch = codes("let{} (text) task $ + text 1");
    assert!(
      mismatch.iter().any(|(c, _)| c.as_deref() == Some("E_FN_ARG_TYPE_MISMATCH")),
      "bindings must keep the declared field type: {mismatch:?}"
    );

    for body in ["let{} (id) ({} (:id 1)) id", "let{} (id) (identity $ {} (:id 1)) id"] {
      let diagnostics = codes(body);
      assert!(
        has(&diagnostics, "E_STRUCT_CONTRACT", "required field access `(:id value)`"),
        "`{body}` must reject a non-Struct receiver: {diagnostics:?}"
      );
    }
  });
}

#[test]
fn removed_tag_match_reports_the_published_migration_path() {
  run_with_large_stack(|| {
    let entries = load_snippet_entries("tag-match (Option :some 1)\n  (:some x) x\n  (:none) 0");
    let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);

    let error = runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default())
      .expect_err("removed tag-match must fail during preprocessing");
    assert_eq!(error.code.as_deref(), Some("E_REMOVED_SYNTAX"));
    assert!(error.msg.contains("use native `match`"));
    assert!(error.msg.contains("Calcit 0.14.15 `calcit fix --rule tag-match-to-match-v1`"));
    assert!(
      error.msg.contains("before upgrading to 0.14.16 or later"),
      "unexpected migration message: {}",
      error.msg
    );

    let shadow_entries = load_snippet_entries("let\n    tag-match $ fn (x) x\n  tag-match 1");
    let shadow_warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);
    runner::preprocess::ensure_ns_def_compiled(
      &shadow_entries.init_ns,
      &shadow_entries.init_def,
      &shadow_warnings,
      &CallStackList::default(),
    )
    .expect("a lexical binding named tag-match must remain ordinary user code");
  });
}

#[test]
fn retired_collection_path_operations_report_removal_errors() {
  run_with_large_stack(|| {
    let entries = load_snippet_entries(
      "defstruct Person (:name String)\ndefn main! ()\n  let\n      person $ Person :name |Ada\n      people $ {} (:current person)\n    do\n      get-in person ([] :name)\n      get-in people ([] :current :name)\n      contains-in? person ([] :name)\n      assoc-in person ([] :name) |Grace\n      update-in person ([] :name) $ fn (current) (, current)\n      dissoc-in person ([] :name)",
    );
    let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);

    runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default())
      .expect("retired path operations should preprocess far enough to report every removal diagnostic");

    let warnings = warnings.borrow();
    let removed_warnings = warnings
      .iter()
      .filter(|warning| warning.code() == Some("E_REMOVED_CORE_FUNCTION"))
      .collect::<Vec<_>>();
    assert_eq!(
      removed_warnings.len(),
      6,
      "every retired collection path operation should be rejected with E_REMOVED_CORE_FUNCTION, got: {warnings:?}"
    );
    for operation in ["get-in", "contains-in?", "assoc-in", "update-in", "dissoc-in"] {
      assert!(
        removed_warnings
          .iter()
          .any(|warning| warning.message().contains(&format!("`{operation}`")) && warning.message().contains("0.65.0")),
        "missing 0.65.0 removal diagnostic for `{operation}`, got: {warnings:?}"
      );
    }
  });
}

#[test]
fn type_fail_trait_method_generic_receiver_fixture_reports_warning_code() {
  run_with_large_stack(|| {
    let entries = load_fixture_entries("calcit/type-fail/trait-method-generic-receiver-mismatch.cirru");
    let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);

    runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default())
      .expect("trait method fixture should preprocess with warnings, not hard errors");

    let warnings = warnings.borrow();
    let matched: Vec<&LocatedWarning> = warnings
      .iter()
      .filter(|warning| warning.code() == Some("E_FN_ARG_TYPE_MISMATCH"))
      .collect();
    assert_eq!(matched.len(), 1, "expected one method argument warning, got: {warnings:?}");
    assert!(
      matched[0].message().contains(".unwrap-or") && matched[0].message().contains("expects type `:string`, but got `:number`"),
      "warning message was: {}",
      matched[0].message()
    );

    let callback_warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);
    runner::preprocess::ensure_ns_def_compiled(
      "type-fail-trait-method-generic-receiver.main",
      "invalid-result-callback",
      &callback_warnings,
      &CallStackList::default(),
    )
    .expect("method callback fixture should preprocess with warnings, not hard errors");
    let callback_warnings = callback_warnings.borrow();
    let return_warnings: Vec<&LocatedWarning> = callback_warnings
      .iter()
      .filter(|warning| warning.code() == Some("E_FN_RETURN_TYPE_MISMATCH"))
      .collect();
    assert_eq!(
      return_warnings.len(),
      1,
      "expected one callback return warning, got: {callback_warnings:?}"
    );
    assert!(
      return_warnings[0].message().contains("Result") && return_warnings[0].message().contains("number"),
      "warning message was: {}",
      return_warnings[0].message()
    );
  });
}

#[test]
fn type_fail_where_bound_fixtures_report_warning_code() {
  run_with_large_stack(|| {
    for (fixture, lookup_ns, lookup_def, expected) in [
      (
        "calcit/type-fail/generic-where-bound-mismatch.cirru",
        "type-fail-generic-where-bound.main",
        "require-mappable",
        &["`:number`", "Mappable", "require-mappable 1"][..],
      ),
      (
        "calcit/type-fail/core-map-where-bound-mismatch.cirru",
        "calcit.core",
        "map",
        &["`:number`", "Mappable", "calcit.core/map", "calcit.core/inc"][..],
      ),
      (
        "calcit/type-fail/slice-receiver-trait-mismatch.cirru",
        "calcit.core",
        "slice",
        &["`:number`", "Sliceable", "calcit.core/slice"][..],
      ),
    ] {
      let entries = load_fixture_entries(fixture);
      let schema = program::lookup_def_schema(lookup_ns, lookup_def);
      let CalcitTypeAnnotation::Fn(fn_annot) = schema.as_ref() else {
        panic!("{lookup_ns}/{lookup_def} schema should load as fn, got {schema:?}");
      };
      assert_eq!(
        fn_annot.where_bounds.len(),
        1,
        "{lookup_ns}/{lookup_def} should carry one where-bound"
      );

      let (res, warnings) = preprocess_entries(&entries);
      res.unwrap_or_else(|e| panic!("{fixture} should preprocess with a warning: {e}"));
      assert_warning_count(&warnings, "E_GENERIC_WHERE_BOUND_MISMATCH", &[], 1, fixture);
      assert_has_warning(&warnings, "E_GENERIC_WHERE_BOUND_MISMATCH", expected, fixture);
    }
  });
}

#[test]
fn type_fail_update_collection_contract_fixture_reports_warning_codes() {
  run_with_large_stack(|| {
    let entries = load_fixture_entries("calcit/type-fail/update-collection-contract-mismatch.cirru");
    let (res, warnings) = preprocess_entries(&entries);
    res.expect("collection update mismatches should preprocess with warnings");

    assert_warning_count(&warnings, "E_FN_ARG_TYPE_MISMATCH", &["calcit.core/update"], 3, "update count");
    for (needles, label) in [
      (
        &["calcit.core/update", "arg 2 expects type `:number`", "got `:tag`"][..],
        "List update should require a Number index",
      ),
      (
        &[
          "calcit.core/update",
          "arg 3 expects type `fn(:number) -> :number (:features :pass)`",
          "got `fn(:string) -> :string`",
        ][..],
        "Map update should bind the updater to its value type",
      ),
      (
        &[
          "calcit.core/update",
          "arg 3 expects type `fn(:number) -> :number (:features :pass)`",
          "got `fn(:number) -> :string`",
        ][..],
        "inline update callbacks should receive the bound member type before validating their return type",
      ),
    ] {
      assert_has_warning(&warnings, "E_FN_ARG_TYPE_MISMATCH", needles, label);
    }
  });
}

#[test]
fn type_fail_collection_member_contract_fixture_reports_warning_codes() {
  run_with_large_stack(|| {
    let entries = load_fixture_entries("calcit/type-fail/collection-member-contract-mismatch.cirru");
    let (res, warnings) = preprocess_entries(&entries);
    res.expect("collection member mismatches should preprocess with warnings");

    let count_matching = |ops: &[&str]| -> usize {
      warnings
        .iter()
        .filter(|w| w.code() == Some("E_FN_ARG_TYPE_MISMATCH") && ops.iter().any(|op| w.message().contains(op)))
        .count()
    };

    assert_eq!(
      count_matching(&[
        "calcit.core/get",
        "calcit.core/includes?",
        "calcit.core/contains?",
        "calcit.core/assoc",
        "calcit.core/dissoc",
      ]),
      17,
      "expected lookup, membership, key, association, and dissociation warnings, got: {warnings:?}"
    );
    assert_eq!(
      count_matching(&["Proc `&map:dissoc`", "Proc `&list:concat`", "Proc `&merge`"]),
      3,
      "typed native collection rests should be validated: {warnings:?}"
    );
    assert_eq!(
      count_matching(&["calcit.core/filter"]),
      5,
      "collection filters should validate predicate contracts: {warnings:?}"
    );
    assert_eq!(
      count_matching(&["calcit.core/any?", "calcit.core/every?", "calcit.core/each"]),
      3,
      "collection iteration callbacks should preserve member or pair contracts: {warnings:?}"
    );
    assert_eq!(
      count_matching(&["calcit.core/map"]),
      3,
      "collection maps should validate mapper contracts: {warnings:?}"
    );
    assert_eq!(
      count_matching(&["Proc `foldl`", "calcit.core/reduce"]),
      4,
      "collection folds should validate accumulator/member reducer contracts: {warnings:?}"
    );
    assert_eq!(
      count_matching(&["Proc `sort`", "Proc `&list:sort`"]),
      3,
      "collection sorts should validate comparator contracts: {warnings:?}"
    );

    let count_checks: &[(&[&str], usize, &str)] = &[
      (&["calcit.core/get", "arg 2 expects type `:number`", "got `:tag`"], 1, "List lookup"),
      (&["calcit.core/get", "arg 2 expects type `:tag`", "got `:number`"], 1, "Map lookup"),
      (
        &["calcit.core/includes?", "arg 2 expects type `:number`", "got `:tag`"],
        2,
        "Set/Map includes?",
      ),
      (
        &["calcit.core/includes?", "arg 2 expects type `:string`", "got `:number`"],
        1,
        "String includes?",
      ),
      (
        &["calcit.core/contains?", "arg 2 expects type `:number`", "got `:tag`"],
        3,
        "List/Enum/Set contains?",
      ),
      (
        &["calcit.core/contains?", "arg 2 expects type `:tag`", "got `:number`"],
        1,
        "Map contains?",
      ),
      (
        &["calcit.core/assoc", "arg 2 expects type `:number`", "got `:tag`"],
        2,
        "List/Enum assoc key",
      ),
      (
        &["calcit.core/assoc", "arg 3 expects type `:number`", "got `:tag`"],
        2,
        "List/Map assoc val",
      ),
      (
        &["calcit.core/assoc", "arg 2 expects type `:tag`", "got `:number`"],
        1,
        "Map assoc key",
      ),
      (
        &["calcit.core/dissoc", "arg 2 expects type `:number`", "got `:tag`"],
        1,
        "List dissoc",
      ),
      (
        &["calcit.core/dissoc", "expects type `:tag`", "got `:number`"],
        2,
        "Map dissoc rest keys",
      ),
      (
        &["Proc `&map:dissoc`", "arg 3 expects type `:tag`", "got `:number`"],
        1,
        "native map dissoc",
      ),
      (
        &["Proc `&list:concat`", "arg 3 expects type `list<number>`", "got `list<tag>`"],
        1,
        "native list concat",
      ),
      (
        &["Proc `&merge`", "arg 3 expects type `map<tag, number>`", "got `map<tag, tag>`"],
        1,
        "native map merge",
      ),
      (
        &[
          "calcit.core/filter",
          "arg 2 expects type `fn(:number) -> :bool (:features :pass)`",
          "got `fn(:number) -> :number`",
        ],
        3,
        "List/Set filter",
      ),
      (
        &[
          "calcit.core/filter",
          "arg 2 expects type `fn(tuple<:tag, :number>) -> :bool (:features :pass)`",
          "got `fn(:number) -> :number`",
        ],
        1,
        "Map filter",
      ),
      (
        &["calcit.core/filter", "got `fn(:number) -> :number`", "([] (&syntax defn)"],
        1,
        "inline filter",
      ),
      (&["calcit.core/filter", "got `fn<'T>('T) -> 'T`"], 1, "generic filter"),
      (
        &[
          "calcit.core/any?",
          "expects type `fn(:number) -> :bool (:features :pass)`",
          "got `fn(:number) -> :number`",
        ],
        1,
        "any?",
      ),
      (
        &[
          "calcit.core/every?",
          "expects type `fn(tuple<:tag, :number>) -> :bool (:features :pass)`",
          "got `fn(:number) -> :number`",
        ],
        1,
        "every?",
      ),
      (
        &[
          "calcit.core/each",
          "expects type `fn(:string) -> 'R (:features :pass)`",
          "got `fn(:number) -> :number`",
        ],
        1,
        "each",
      ),
      (
        &[
          "calcit.core/map",
          "arg 2 expects type `fn(:string) -> 'B (:features :pass)`",
          "got `fn(:number) -> :number`",
        ],
        2,
        "List/Set map",
      ),
      (
        &[
          "calcit.core/map",
          "arg 2 expects type `fn(tuple<:tag, :number>) -> tuple<'K2, 'V2> (:features :pass)`",
          "got `fn(:number) -> :number`",
        ],
        1,
        "Map map",
      ),
      (
        &[
          "expects type `fn(:number, :string) -> :number (:features :pass)`",
          "got `fn(:number, & :number) -> :number`",
        ],
        3,
        "List/Set foldl/reduce",
      ),
      (
        &[
          "Proc `foldl`",
          "expects type `fn(:number, tuple<:tag, :number>) -> :number (:features :pass)`",
          "got `fn(:number, & :number) -> :number`",
        ],
        1,
        "Map foldl",
      ),
      (
        &[
          "expects type `fn(:string, :string) -> :number (:features :pass)`",
          "got `fn(:number, & :number) -> :number`",
        ],
        2,
        "sort comparator type",
      ),
      (
        &[
          "expects type `fn(:string, :string) -> :number (:features :pass)`",
          "got `fn(:number) -> :number`",
        ],
        1,
        "sort comparator arity",
      ),
      (
        &[
          "calcit.core/&list:sort-by",
          "expects type `fn(:string) -> 'K (:features :pass)`",
          "got `fn(:number) -> :number`",
        ],
        1,
        "sort-by",
      ),
      (
        &[
          "calcit.core/&list:apply",
          "arg 2 expects type `list<fn(string) -> 'U>`",
          "got `list<fn(number) -> number>`",
          "Normalize the input/functions to T -> U, or split heterogeneous transformations into separate calls",
        ],
        1,
        "&list:apply",
      ),
      (
        &[
          "Method `.apply`",
          "arg 2 expects type `list<fn(string) -> 'U>`",
          "got `list<fn(number) -> number>`",
          "Normalize the input/functions to T -> U, or split heterogeneous transformations into separate calls",
        ],
        1,
        "List.apply",
      ),
      (
        &[
          "calcit.core/interleave",
          "arg 2 expects type `list<number>`, but got `list<tag>`",
          "Normalize both lists to the same type, or declare List<Dynamic> explicitly",
        ],
        1,
        "interleave",
      ),
      (
        &[
          "type-fail-collection-member-contract.main/partial-generic-check",
          "arg 1 expects type `map<'T, number>`",
          "got `map<tag, string>`",
        ],
        1,
        "partial generic binding",
      ),
      (
        &[
          "type-fail-collection-member-contract.main/partial-variadic-check",
          "arg 1 expects type `map<'T, number>`",
          "got `map<tag, string>`",
        ],
        1,
        "partial variadic binding",
      ),
      (
        &[
          "Method `.merge` variadic",
          "expects type `map<tag, number>`, but got `map<tag, tag>`",
        ],
        1,
        "variadic method .merge",
      ),
    ];
    for (needles, expected_count, label) in count_checks {
      assert_warning_count(&warnings, "E_FN_ARG_TYPE_MISMATCH", needles, *expected_count, label);
    }
  });
}
