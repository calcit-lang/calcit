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
      !warnings
        .borrow()
        .iter()
        .any(|warning| warning.code() == Some("E_NOMINAL_ENUM_LEGACY_USE")),
      "no leftover warning: {:?}",
      warnings.borrow()
    );
  });
}

#[test]
fn data_view_nil_arm_on_an_option_is_not_a_nil_check() {
  run_with_large_stack(|| {
    // The lowered `:nil` arm tests a generated local with `nil?`; only the
    // user-written `nil? x` is an error.
    let entries = load_snippet_entries(
      "let\n    m $ {} (:a 1)\n    x $ get m :a\n  [] (nil? x)\n    match (data-view x)\n      (:nil) 1\n      _ 2",
    );
    let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);
    runner::preprocess::take_advisories();
    runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default())
      .expect("data-view match preprocesses");
    let nil_checks = runner::preprocess::take_advisories()
      .into_iter()
      .filter(|advisory| advisory.code() == Some(snapshot::OPTION_NIL_CHECK_ERROR))
      .collect::<Vec<_>>();
    assert_eq!(nil_checks.len(), 1, "`nil? x` fails, the data-view guard does not: {nil_checks:?}");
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
      "do\n  = |dev $ get-env |mode\n  let\n      x $ get-env |mode\n    non-nil? x\n  update-in ({} (:a ({}))) ([] :a) $ fn (x) do (assoc x :b 1)\n  let\n      op $ :: :session/connect\n      tag-name $ nth op 0\n    starts-with? tag-name :session/",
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
          warning.code() == Some("E_NOMINAL_ENUM_LEGACY_USE")
            && warning.message().contains(&format!("`{operation}` consumes nominal enum `Option`"))
        }),
        "ordinary source call `{operation}` should report an Option migration warning, got: {warnings:?}"
      );
    }
    assert!(
      warnings.iter().any(|warning| {
        warning.code() == Some("E_PROC_ARG_TYPE_MISMATCH")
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
          warning.code() == Some("E_PROC_ARG_TYPE_MISMATCH")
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
    let entries = load_snippet_entries("&enum-def:new :Empty");
    let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);
    runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default())
      .expect("missing EnumDef entry should be diagnosed during preprocessing");

    let warnings = warnings.borrow();
    assert!(
      warnings.iter().any(|warning| {
        warning.code() == Some("E_PROC_ARITY") && warning.message().contains("Proc `&enum-def:new` expects at least 2 args, got 1")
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
    runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default())
      .expect("the primitive arity check should diagnose the missing member without resolving the name");
    let warnings = warnings.borrow();
    assert!(
      warnings.iter().any(|warning| {
        warning.code() == Some("E_PROC_ARITY") && warning.message().contains("Proc `&union-def:new` expects at least 3 args, got 2")
      }),
      "expected a UnionDef arity diagnostic, got: {warnings:?}"
    );
  });
}

#[test]
fn parse_cirru_list_rejects_non_string_before_runtime() {
  run_with_large_stack(|| {
    let entries = load_snippet_entries("parse-cirru-list 1");
    let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);
    runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default())
      .expect("invalid parser input should produce a type warning before runtime");
    assert!(
      warnings.borrow().iter().any(|warning| {
        warning.code() == Some("E_PROC_ARG_TYPE_MISMATCH")
          && warning.message().contains("Proc `parse-cirru-list` arg 1 expects type `:string`")
          && warning.message().contains("got `:number`")
      }),
      "parse-cirru-list should reject a Number argument during preprocessing: {:?}",
      warnings.borrow()
    );
  });
}

#[test]
fn format_cirru_rejects_non_list_before_runtime() {
  run_with_large_stack(|| {
    let entries = load_snippet_entries("format-cirru 1");
    let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);
    runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default())
      .expect("invalid formatter input should produce a type warning before runtime");
    assert!(
      warnings.borrow().iter().any(|warning| {
        warning.code() == Some("E_PROC_ARG_TYPE_MISMATCH")
          && warning.message().contains("Proc `format-cirru` arg 1 expects type `list`")
          && warning.message().contains("got `:number`")
      }),
      "format-cirru should reject a Number argument during preprocessing: {:?}",
      warnings.borrow()
    );
  });
}

#[test]
fn format_cirru_one_liner_rejects_non_list_before_runtime() {
  run_with_large_stack(|| {
    let entries = load_snippet_entries("format-cirru-one-liner 1");
    let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);
    runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default())
      .expect("invalid one-line formatter input should produce a type warning before runtime");
    assert!(
      warnings.borrow().iter().any(|warning| {
        warning.code() == Some("E_PROC_ARG_TYPE_MISMATCH")
          && warning
            .message()
            .contains("Proc `format-cirru-one-liner` arg 1 expects type `list`")
          && warning.message().contains("got `:number`")
      }),
      "format-cirru-one-liner should reject a Number argument during preprocessing: {:?}",
      warnings.borrow()
    );
  });
}

#[test]
fn strict_mode_rejects_implicit_option_and_result_stringification() {
  run_with_large_stack(|| {
    let _strict = StrictTypesReset::enabled();
    let main_schema = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
      open_reason: Default::default(),
      cases: Default::default(),
      guard: None,
      runtime_arity: None,
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      arg_types: vec![],
      return_type: Arc::new(CalcitTypeAnnotation::String),
      fn_kind: SchemaKind::Fn,
      rest_type: None,
      features: Arc::new(HashSet::new()),
    })));
    for (source, operation, nominal) in [
      ("defn main! ()\n  str $ Option :some :remove", "str", "Option"),
      ("defn main! ()\n  &turn-string $ Result :err |failed", "&turn-string", "Result"),
    ] {
      let entries = load_snippet_entries_with_main_schema(source, Some(main_schema.clone()));
      let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);
      let error = runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default())
        .expect_err("strict stringification should fail during preprocessing");
      assert_eq!(error.code.as_deref(), Some("E_NOMINAL_ENUM_STRINGIFICATION"));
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
    let main_schema = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
      open_reason: Default::default(),
      cases: Default::default(),
      guard: None,
      runtime_arity: None,
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      arg_types: vec![],
      return_type: Arc::new(CalcitTypeAnnotation::String),
      fn_kind: SchemaKind::Fn,
      rest_type: None,
      features: Arc::new(HashSet::new()),
    })));
    let entries = load_snippet_entries_with_main_schema(
      "defn main! ()\n  str |prefix 1 $ to-lispy-string $ Option :some :remove",
      Some(main_schema),
    );
    let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);
    runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default())
      .expect("strict code should accept ordinary values and an explicit Option representation");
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
      .filter(|warning| warning.code() == Some("E_DYNAMIC_NOMINAL_METHOD_RECEIVER"))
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
        .find(|warning| warning.code() == Some("E_PROC_ARG_TYPE_MISMATCH") && warning.message().contains(inferred))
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
        warnings
          .iter()
          .any(|warning| warning.code() == Some("E_REQUIRED_STRUCT_FIELD_TYPE")),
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
    assert_eq!(error.code.as_deref(), Some("E_STRUCT_FIELD_OPTIONAL_LOOKUP"));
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
      .filter(|warning| warning.code() == Some("E_REQUIRED_STRUCT_FIELD_TYPE"))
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
      .filter(|warning| warning.code() == Some("E_UNKNOWN_STRUCT_FIELD"))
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
        has(
          &diagnostics,
          "E_UNKNOWN_STRUCT_FIELD",
          "Field `:txt` does not exist in struct `Task`"
        ),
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
        has(&diagnostics, "E_REQUIRED_STRUCT_FIELD_TYPE", "required field access `(:id value)`"),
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
    assert_eq!(error.code.as_deref(), Some("E_REMOVED_TAG_MATCH"));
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
fn collection_path_operations_do_not_traverse_struct_fields() {
  run_with_large_stack(|| {
    let entries = load_snippet_entries(
      "do\n  let\n      Person $ defstruct Person (:name 'String)\n      person $ %{} Person (:name |Ada)\n      people $ {} (:current person)\n    do\n      get-in person ([] :name)\n      get-in people ([] :current :name)\n      contains-in? person ([] :name)\n      assoc-in person ([] :name) |Grace\n      update-in person ([] :name) $ fn (current) (, current)\n      dissoc-in person ([] :name)",
    );
    let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);

    runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default())
      .expect("Struct path misuse should preprocess far enough to report every operation");

    let warnings = warnings.borrow();
    let path_warnings = warnings
      .iter()
      .filter(|warning| warning.code() == Some("E_STRUCT_PATH_OPERATION"))
      .collect::<Vec<_>>();
    assert_eq!(
      path_warnings.len(),
      6,
      "every collection path operation that reaches a Struct should be rejected, got: {warnings:?}"
    );
    for operation in ["get-in", "contains-in?", "assoc-in", "update-in", "dissoc-in"] {
      assert!(
        path_warnings
          .iter()
          .any(|warning| warning.message().contains(&format!("`{operation}`"))),
        "missing Struct path diagnostic for `{operation}`, got: {warnings:?}"
      );
    }
    assert!(
      path_warnings
        .iter()
        .all(|warning| warning.message().contains("use `(:field value)` for reads or `assoc`/`update`")),
      "Struct path diagnostics should point AI edits back to typed field operations, got: {warnings:?}"
    );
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
      .filter(|warning| warning.code() == Some("E_METHOD_ARG_TYPE_MISMATCH"))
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
fn type_fail_generic_where_bound_fixture_reports_warning_code() {
  run_with_large_stack(|| {
    let entries = load_fixture_entries("calcit/type-fail/generic-where-bound-mismatch.cirru");
    let require_schema = program::lookup_def_schema("type-fail-generic-where-bound.main", "require-mappable");
    let CalcitTypeAnnotation::Fn(require_fn_annot) = require_schema.as_ref() else {
      panic!("require-mappable schema should load as fn, got {require_schema:?}");
    };
    assert_eq!(
      require_fn_annot.where_bounds.len(),
      1,
      "require-mappable should carry one where-bound, got {require_schema:?}"
    );
    let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);

    runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default())
      .expect("generic where-bound fixture should preprocess with warnings, not hard errors");

    let warnings = warnings.borrow();
    let matched: Vec<&LocatedWarning> = warnings
      .iter()
      .filter(|warning| warning.code() == Some("E_GENERIC_WHERE_BOUND_MISMATCH"))
      .collect();
    assert_eq!(
      matched.len(),
      1,
      "expected exactly one generic where-bound warning, got: {warnings:?}"
    );
    let warning = matched[0];
    assert_eq!(warning.code(), Some("E_GENERIC_WHERE_BOUND_MISMATCH"));
    assert!(
      warning.message().contains("`:number`")
        && warning.message().contains("Mappable")
        && warning.message().contains("require-mappable 1"),
      "warning message was: {}",
      warning.message()
    );
  });
}

#[test]
fn type_fail_core_map_where_bound_fixture_reports_warning_code() {
  run_with_large_stack(|| {
    let entries = load_fixture_entries("calcit/type-fail/core-map-where-bound-mismatch.cirru");
    let map_schema = program::lookup_def_schema("calcit.core", "map");
    let CalcitTypeAnnotation::Fn(map_fn_annot) = map_schema.as_ref() else {
      panic!("core map schema should load as fn, got {map_schema:?}");
    };
    assert_eq!(
      map_fn_annot.where_bounds.len(),
      1,
      "core map should carry one where-bound, got {map_schema:?}"
    );
    let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);

    runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default())
      .expect("core map where-bound fixture should preprocess with warnings, not hard errors");

    let warnings = warnings.borrow();
    let matched: Vec<&LocatedWarning> = warnings
      .iter()
      .filter(|warning| warning.code() == Some("E_GENERIC_WHERE_BOUND_MISMATCH"))
      .collect();
    assert_eq!(
      matched.len(),
      1,
      "expected exactly one generic where-bound warning, got: {warnings:?}"
    );
    let warning = matched[0];
    assert_eq!(warning.code(), Some("E_GENERIC_WHERE_BOUND_MISMATCH"));
    assert!(
      warning.message().contains("`:number`")
        && warning.message().contains("Mappable")
        && warning.message().contains("calcit.core/map")
        && warning.message().contains("calcit.core/inc"),
      "warning message was: {}",
      warning.message()
    );
  });
}

#[test]
fn type_fail_slice_receiver_trait_fixture_reports_warning_code() {
  run_with_large_stack(|| {
    let entries = load_fixture_entries("calcit/type-fail/slice-receiver-trait-mismatch.cirru");
    let slice_schema = program::lookup_def_schema("calcit.core", "slice");
    let CalcitTypeAnnotation::Fn(slice_fn_annot) = slice_schema.as_ref() else {
      panic!("core slice schema should load as fn, got {slice_schema:?}");
    };
    assert_eq!(slice_fn_annot.where_bounds.len(), 1, "core slice should carry one where-bound");
    let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);

    runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default())
      .expect("slice receiver mismatch should preprocess with a warning");

    let warnings = warnings.borrow();
    let matched: Vec<&LocatedWarning> = warnings
      .iter()
      .filter(|warning| warning.code() == Some("E_GENERIC_WHERE_BOUND_MISMATCH"))
      .collect();
    assert_eq!(
      matched.len(),
      1,
      "expected exactly one slice where-bound warning, got: {warnings:?}"
    );
    let warning = matched[0];
    assert!(
      warning.message().contains("`:number`")
        && warning.message().contains("Sliceable")
        && warning.message().contains("calcit.core/slice"),
      "warning message was: {}",
      warning.message()
    );
  });
}

#[test]
fn type_fail_update_collection_contract_fixture_reports_warning_codes() {
  run_with_large_stack(|| {
    let entries = load_fixture_entries("calcit/type-fail/update-collection-contract-mismatch.cirru");
    let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);

    runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default())
      .expect("collection update mismatches should preprocess with warnings");

    let warnings = warnings.borrow();
    let matched: Vec<&LocatedWarning> = warnings
      .iter()
      .filter(|warning| warning.code() == Some("E_FN_ARG_TYPE_MISMATCH") && warning.message().contains("calcit.core/update"))
      .collect();
    assert_eq!(matched.len(), 3, "expected update key and callback warnings, got: {warnings:?}");
    assert!(
      matched
        .iter()
        .any(|warning| { warning.message().contains("arg 2 expects type `:number`") && warning.message().contains("got `:tag`") }),
      "List update should require a Number index: {matched:?}"
    );
    assert!(
      matched.iter().any(|warning| {
        warning
          .message()
          .contains("arg 3 expects type `fn(:number) -> :number (:features :pass)`")
          && warning.message().contains("got `fn(:string) -> :string`")
      }),
      "Map update should bind the updater to its value type: {matched:?}"
    );
    assert!(
      matched.iter().any(|warning| {
        warning
          .message()
          .contains("arg 3 expects type `fn(:number) -> :number (:features :pass)`")
          && warning.message().contains("got `fn(:number) -> :string`")
      }),
      "inline update callbacks should receive the bound member type before validating their return type: {matched:?}"
    );
  });
}

#[test]
fn type_fail_collection_member_contract_fixture_reports_warning_codes() {
  run_with_large_stack(|| {
    let entries = load_fixture_entries("calcit/type-fail/collection-member-contract-mismatch.cirru");
    let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);

    runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default())
      .expect("collection member mismatches should preprocess with warnings");

    let warnings = warnings.borrow();
    let matched: Vec<&LocatedWarning> = warnings
      .iter()
      .filter(|warning| {
        warning.code() == Some("E_FN_ARG_TYPE_MISMATCH")
          && (warning.message().contains("calcit.core/get")
            || warning.message().contains("calcit.core/includes?")
            || warning.message().contains("calcit.core/contains?")
            || warning.message().contains("calcit.core/assoc")
            || warning.message().contains("calcit.core/dissoc"))
      })
      .collect();
    assert_eq!(
      matched.len(),
      17,
      "expected lookup, membership, key, association, and dissociation warnings, got: {warnings:?}"
    );
    assert!(
      matched.iter().any(|warning| {
        warning.message().contains("calcit.core/get")
          && warning.message().contains("arg 2 expects type `:number`")
          && warning.message().contains("got `:tag`")
      }),
      "List lookup should require a Number index: {matched:?}"
    );
    assert!(
      matched.iter().any(|warning| {
        warning.message().contains("calcit.core/get")
          && warning.message().contains("arg 2 expects type `:tag`")
          && warning.message().contains("got `:number`")
      }),
      "Map lookup should require its key type: {matched:?}"
    );
    assert_eq!(
      matched
        .iter()
        .filter(|warning| {
          warning.message().contains("calcit.core/includes?")
            && warning.message().contains("arg 2 expects type `:number`")
            && warning.message().contains("got `:tag`")
        })
        .count(),
      2,
      "Set members and Map values should both preserve their Number type: {matched:?}"
    );
    assert!(
      matched.iter().any(|warning| {
        warning.message().contains("calcit.core/includes?")
          && warning.message().contains("arg 2 expects type `:string`")
          && warning.message().contains("got `:number`")
      }),
      "String membership should require a String substring: {matched:?}"
    );
    assert_eq!(
      matched
        .iter()
        .filter(|warning| {
          warning.message().contains("calcit.core/contains?")
            && warning.message().contains("arg 2 expects type `:number`")
            && warning.message().contains("got `:tag`")
        })
        .count(),
      3,
      "List and Enum indices plus Set members should preserve their Number contract: {matched:?}"
    );
    assert!(
      matched.iter().any(|warning| {
        warning.message().contains("calcit.core/contains?")
          && warning.message().contains("arg 2 expects type `:tag`")
          && warning.message().contains("got `:number`")
      }),
      "Map containment should require its key type: {matched:?}"
    );
    assert_eq!(
      matched
        .iter()
        .filter(|warning| {
          warning.message().contains("calcit.core/assoc")
            && warning.message().contains("arg 2 expects type `:number`")
            && warning.message().contains("got `:tag`")
        })
        .count(),
      2,
      "List and Enum association should require a Number index: {matched:?}"
    );
    assert_eq!(
      matched
        .iter()
        .filter(|warning| {
          warning.message().contains("calcit.core/assoc")
            && warning.message().contains("arg 3 expects type `:number`")
            && warning.message().contains("got `:tag`")
        })
        .count(),
      2,
      "List and Map association should preserve their Number member/value type: {matched:?}"
    );
    assert!(
      matched.iter().any(|warning| {
        warning.message().contains("calcit.core/assoc")
          && warning.message().contains("arg 2 expects type `:tag`")
          && warning.message().contains("got `:number`")
      }),
      "Map association should require its key type: {matched:?}"
    );
    assert!(
      matched.iter().any(|warning| {
        warning.message().contains("calcit.core/assoc")
          && warning.message().contains("arg 3 expects type `:number`")
          && warning.message().contains("got `:tag`")
      }),
      "Map association should require its value type: {matched:?}"
    );
    assert!(
      matched.iter().any(|warning| {
        warning.message().contains("calcit.core/dissoc")
          && warning.message().contains("arg 2 expects type `:number`")
          && warning.message().contains("got `:tag`")
      }),
      "List dissociation should require a Number index: {matched:?}"
    );
    assert_eq!(
      matched
        .iter()
        .filter(|warning| {
          warning.message().contains("calcit.core/dissoc")
            && warning.message().contains("expects type `:tag`")
            && warning.message().contains("got `:number`")
        })
        .count(),
      2,
      "Map dissociation should validate both the first and later rest keys: {matched:?}"
    );
    let proc_warnings = warnings
      .iter()
      .filter(|warning| {
        warning.code() == Some("E_PROC_ARG_TYPE_MISMATCH")
          && ["&map:dissoc", "&list:concat", "&merge"]
            .iter()
            .any(|proc| warning.message().contains(&format!("Proc `{proc}`")))
      })
      .collect::<Vec<_>>();
    assert_eq!(
      proc_warnings.len(),
      3,
      "typed native collection rests should be validated: {warnings:?}"
    );
    assert!(
      proc_warnings.iter().any(|warning| {
        warning.message().contains("Proc `&map:dissoc`")
          && warning.message().contains("arg 3 expects type `:tag`")
          && warning.message().contains("got `:number`")
      }),
      "native map dissoc should retain the map key binding for later keys: {proc_warnings:?}"
    );
    assert!(
      proc_warnings.iter().any(|warning| {
        warning.message().contains("Proc `&list:concat`")
          && warning.message().contains("arg 3 expects type `list<number>`")
          && warning.message().contains("got `list<tag>`")
      }),
      "native list concat should preserve its first list item type: {proc_warnings:?}"
    );
    assert!(
      proc_warnings.iter().any(|warning| {
        warning.message().contains("Proc `&merge`")
          && warning.message().contains("arg 3 expects type `map<tag, number>`")
          && warning.message().contains("got `map<tag, tag>`")
      }),
      "native map merge should preserve its first map key/value types: {proc_warnings:?}"
    );
    let filter_warnings = warnings
      .iter()
      .filter(|warning| warning.code() == Some("E_FN_ARG_TYPE_MISMATCH") && warning.message().contains("calcit.core/filter"))
      .collect::<Vec<_>>();
    assert_eq!(
      filter_warnings.len(),
      5,
      "collection filters should validate predicate contracts: {warnings:?}"
    );
    assert_eq!(
      filter_warnings
        .iter()
        .filter(|warning| {
          warning
            .message()
            .contains("arg 2 expects type `fn(:number) -> :bool (:features :pass)`")
            && warning.message().contains("got `fn(:number) -> :number`")
        })
        .count(),
      3,
      "named and inline List/Set filters should pass their Number member type to a Bool predicate: {filter_warnings:?}"
    );
    assert!(
      filter_warnings.iter().any(|warning| {
        warning
          .message()
          .contains("arg 2 expects type `fn(tuple<:tag, :number>) -> :bool (:features :pass)`")
          && warning.message().contains("got `fn(:number) -> :number`")
      }),
      "Map filters should pass each entry as a `Tuple K V` predicate argument (#2561): {filter_warnings:?}"
    );
    assert!(
      filter_warnings.iter().any(|warning| {
        warning.message().contains("got `fn(:number) -> :number`") && warning.message().contains("([] (&syntax defn)")
      }),
      "inline filter callbacks should receive the bound member type and retain their inferred return: {filter_warnings:?}"
    );
    assert!(
      filter_warnings
        .iter()
        .any(|warning| warning.message().contains("got `fn<'T>('T) -> 'T`")),
      "generic filter callbacks must not use the expected Bool output to prove an unknown payload: {filter_warnings:?}"
    );
    let iteration_warnings = warnings
      .iter()
      .filter(|warning| {
        warning.code() == Some("E_FN_ARG_TYPE_MISMATCH")
          && ["calcit.core/any?", "calcit.core/every?", "calcit.core/each"]
            .iter()
            .any(|name| warning.message().contains(name))
      })
      .collect::<Vec<_>>();
    assert_eq!(
      iteration_warnings.len(),
      3,
      "collection iteration callbacks should preserve member or pair contracts: {warnings:?}"
    );
    assert!(
      iteration_warnings.iter().any(|warning| {
        warning.message().contains("calcit.core/any?")
          && warning.message().contains("expects type `fn(:number) -> :bool (:features :pass)`")
          && warning.message().contains("got `fn(:number) -> :number`")
      }),
      "any? should require a Bool predicate over the List member type: {iteration_warnings:?}"
    );
    assert!(
      iteration_warnings.iter().any(|warning| {
        warning.message().contains("calcit.core/every?")
          && warning
            .message()
            .contains("expects type `fn(tuple<:tag, :number>) -> :bool (:features :pass)`")
          && warning.message().contains("got `fn(:number) -> :number`")
      }),
      "every? should expose Map entries as typed Tuple pairs: {iteration_warnings:?}"
    );
    assert!(
      iteration_warnings.iter().any(|warning| {
        warning.message().contains("calcit.core/each")
          && warning
            .message()
            .contains("expects type `fn(:string) -> dynamic (:features :pass)`")
          && warning.message().contains("got `fn(:number) -> :number`")
      }),
      "each should constrain callback input while allowing any return type: {iteration_warnings:?}"
    );
    let map_warnings = warnings
      .iter()
      .filter(|warning| warning.code() == Some("E_FN_ARG_TYPE_MISMATCH") && warning.message().contains("calcit.core/map"))
      .collect::<Vec<_>>();
    assert_eq!(
      map_warnings.len(),
      3,
      "collection maps should validate mapper contracts: {warnings:?}"
    );
    assert_eq!(
      map_warnings
        .iter()
        .filter(|warning| {
          warning
            .message()
            .contains("arg 2 expects type `fn(:string) -> :number (:features :pass)`")
            && warning.message().contains("got `fn(:number) -> :number`")
        })
        .count(),
      2,
      "List and Set maps should pass their String member type to the mapper: {map_warnings:?}"
    );
    assert!(
      map_warnings.iter().any(|warning| {
        warning
          .message()
          .contains("arg 2 expects type `fn(tuple<:tag, :number>) -> tuple<'K2, 'V2> (:features :pass)`")
          && warning.message().contains("got `fn(:number) -> :number`")
      }),
      "Map mappers should consume a `Tuple K V` entry and return a `Tuple K2 V2` pair (#2561): {map_warnings:?}"
    );
    let fold_warnings = warnings
      .iter()
      .filter(|warning| {
        matches!(warning.code(), Some("E_PROC_ARG_TYPE_MISMATCH") | Some("E_FN_ARG_TYPE_MISMATCH"))
          && (warning.message().contains("Proc `foldl`") || warning.message().contains("calcit.core/reduce"))
      })
      .collect::<Vec<_>>();
    assert_eq!(
      fold_warnings.len(),
      4,
      "collection folds should validate accumulator/member reducer contracts: {warnings:?}"
    );
    assert_eq!(
      fold_warnings
        .iter()
        .filter(|warning| {
          warning
            .message()
            .contains("expects type `fn(:number, :string) -> :number (:features :pass)`")
            && warning.message().contains("got `fn(:number, & :number) -> :number`")
        })
        .count(),
      3,
      "List/Set foldl and Set reduce should preserve String member types: {fold_warnings:?}"
    );
    assert!(
      fold_warnings.iter().any(|warning| {
        warning.message().contains("Proc `foldl`")
          && warning
            .message()
            .contains("expects type `fn(:number, tuple<:tag, :number>) -> :number (:features :pass)`")
          && warning.message().contains("got `fn(:number, & :number) -> :number`")
      }),
      "Map foldl should expose the key and value types of each entry: {fold_warnings:?}"
    );
    let sort_warnings = warnings
      .iter()
      .filter(|warning| {
        warning.code() == Some("E_PROC_ARG_TYPE_MISMATCH")
          && (warning.message().contains("Proc `sort`") || warning.message().contains("Proc `&list:sort`"))
      })
      .collect::<Vec<_>>();
    assert_eq!(
      sort_warnings.len(),
      3,
      "collection sorts should validate comparator contracts: {warnings:?}"
    );
    assert!(
      sort_warnings.iter().all(|warning| warning
        .message()
        .contains("expects type `fn(:string, :string) -> :number (:features :pass)`")),
      "sort comparators should receive the concrete List member type and return Number: {sort_warnings:?}"
    );
    assert_eq!(
      sort_warnings
        .iter()
        .filter(|warning| warning.message().contains("got `fn(:number, & :number) -> :number`"))
        .count(),
      2,
      "sort and native list sort should both reject a comparator over the wrong member type: {sort_warnings:?}"
    );
    assert!(
      sort_warnings
        .iter()
        .any(|warning| warning.message().contains("got `fn(:number) -> :number`")),
      "sort should reject a comparator with the wrong arity: {sort_warnings:?}"
    );
    let sort_by_warnings = warnings
      .iter()
      .filter(|warning| warning.code() == Some("E_FN_ARG_TYPE_MISMATCH") && warning.message().contains("calcit.core/&list:sort-by"))
      .collect::<Vec<_>>();
    assert_eq!(
      sort_by_warnings.len(),
      1,
      "list sort-by should validate function selectors against the member type: {warnings:?}"
    );
    assert!(
      sort_by_warnings[0]
        .message()
        .contains("expects type `fn(:string) -> 'K (:features :pass)`")
        && sort_by_warnings[0].message().contains("got `fn(:number) -> :number`"),
      "sort-by should preserve the String member type while leaving its key type generic: {sort_by_warnings:?}"
    );
    let list_apply_warnings = warnings
      .iter()
      .filter(|warning| warning.code() == Some("E_FN_ARG_TYPE_MISMATCH") && warning.message().contains("calcit.core/&list:apply"))
      .collect::<Vec<_>>();
    assert_eq!(
      list_apply_warnings.len(),
      1,
      "list apply should validate every function against the shared input/output contract: {warnings:?}"
    );
    assert!(
      list_apply_warnings[0]
        .message()
        .contains("arg 2 expects type `list<fn(string) -> 'ListApplyOutput>`")
        && list_apply_warnings[0].message().contains("got `list<fn(number) -> number>`"),
      "list apply should reject functions whose input disagrees with the List item type: {list_apply_warnings:?}"
    );
    assert!(
      list_apply_warnings[0]
        .message()
        .contains("Normalize the input/functions to T -> U, or split heterogeneous transformations into separate calls"),
      "list apply warnings should provide an executable migration direction: {list_apply_warnings:?}"
    );
    let list_apply_method_warnings = warnings
      .iter()
      .filter(|warning| warning.code() == Some("E_METHOD_ARG_TYPE_MISMATCH") && warning.message().contains("Method `.apply`"))
      .collect::<Vec<_>>();
    assert_eq!(
      list_apply_method_warnings.len(),
      1,
      "the public List.apply method should preserve its receiver binding: {warnings:?}"
    );
    assert!(
      list_apply_method_warnings[0]
        .message()
        .contains("arg 2 expects type `list<fn(string) -> 'U>`")
        && list_apply_method_warnings[0].message().contains("got `list<fn(number) -> number>`"),
      "List.apply should reject functions that disagree with the receiver item type: {list_apply_method_warnings:?}"
    );
    assert!(
      list_apply_method_warnings[0]
        .message()
        .contains("Normalize the input/functions to T -> U, or split heterogeneous transformations into separate calls"),
      "List.apply method warnings should provide an executable migration direction: {list_apply_method_warnings:?}"
    );
    let interleave_warnings = warnings
      .iter()
      .filter(|warning| warning.code() == Some("E_FN_ARG_TYPE_MISMATCH") && warning.message().contains("calcit.core/interleave"))
      .collect::<Vec<_>>();
    assert_eq!(
      interleave_warnings.len(),
      1,
      "interleave should reject lists with different member types: {warnings:?}"
    );
    assert!(
      interleave_warnings[0]
        .message()
        .contains("arg 2 expects type `list<number>`, but got `list<tag>`"),
      "interleave should report the member type bound by its first input: {interleave_warnings:?}"
    );
    assert!(
      interleave_warnings[0]
        .message()
        .contains("Normalize both lists to the same type, or declare List<Dynamic> explicitly"),
      "interleave should provide an executable homogeneous/open-boundary migration: {interleave_warnings:?}"
    );
    let partial_binding_warnings = warnings
      .iter()
      .filter(|warning| {
        warning.code() == Some("E_FN_ARG_TYPE_MISMATCH")
          && warning
            .message()
            .contains("type-fail-collection-member-contract.main/partial-generic-check")
      })
      .collect::<Vec<_>>();
    assert_eq!(
      partial_binding_warnings.len(),
      1,
      "a failed nested generic match must not leak bindings into later arguments: {partial_binding_warnings:?}"
    );
    assert!(
      partial_binding_warnings[0]
        .message()
        .contains("arg 1 expects type `map<'T, number>`")
        && partial_binding_warnings[0].message().contains("got `map<tag, string>`"),
      "the original mismatching generic container should remain actionable: {partial_binding_warnings:?}"
    );
    let partial_variadic_binding_warnings = warnings
      .iter()
      .filter(|warning| {
        warning.code() == Some("E_FN_ARG_TYPE_MISMATCH")
          && warning
            .message()
            .contains("type-fail-collection-member-contract.main/partial-variadic-check")
      })
      .collect::<Vec<_>>();
    assert_eq!(
      partial_variadic_binding_warnings.len(),
      1,
      "a rejected variadic generic argument must not leak bindings into later rest arguments: {partial_variadic_binding_warnings:?}"
    );
    assert!(
      partial_variadic_binding_warnings[0]
        .message()
        .contains("arg 1 expects type `map<'T, number>`")
        && partial_variadic_binding_warnings[0].message().contains("got `map<tag, string>`"),
      "the original mismatching variadic generic container should remain actionable: {partial_variadic_binding_warnings:?}"
    );
    // `add-watch!` and `remove-watch!` are the watcher procs themselves.
    let watch_warnings = warnings
      .iter()
      .filter(|warning| {
        warning.code() == Some("E_PROC_ARG_TYPE_MISMATCH")
          && (warning.message().contains("Proc `add-watch!`") || warning.message().contains("Proc `remove-watch!`"))
      })
      .collect::<Vec<_>>();
    assert_eq!(
      watch_warnings.len(),
      3,
      "Ref watcher calls should validate keys and callbacks: {warnings:?}"
    );
    assert!(
      watch_warnings.iter().any(|warning| {
        warning.message().contains("Proc `add-watch!` arg 2 expects type `:tag`") && warning.message().contains("got `:string`")
      }),
      "add-watch! should require a Tag key: {watch_warnings:?}"
    );
    assert!(
      watch_warnings.iter().any(|warning| {
        warning
          .message()
          .contains("Proc `add-watch!` arg 3 expects type `fn(:string, :string) -> :unit (:features :state :io)`")
          && warning.message().contains("got `fn(:number) -> :number`")
      }),
      "add-watch! should bind both callback inputs to the Ref payload and require Unit: {watch_warnings:?}"
    );
    assert!(
      watch_warnings.iter().any(|warning| {
        warning.message().contains("Proc `remove-watch!` arg 2 expects type `:tag`") && warning.message().contains("got `:string`")
      }),
      "remove-watch! should require a Tag key: {watch_warnings:?}"
    );
    let variadic_method_warnings = warnings
      .iter()
      .filter(|warning| warning.code() == Some("E_METHOD_ARG_TYPE_MISMATCH") && warning.message().contains("Method `.merge` variadic"))
      .collect::<Vec<_>>();
    assert_eq!(
      variadic_method_warnings.len(),
      1,
      "variadic methods should validate every argument against receiver-bound generics: {warnings:?}"
    );
    assert!(
      variadic_method_warnings[0]
        .message()
        .contains("expects type `map<tag, number>`, but got `map<tag, tag>`"),
      "variadic method diagnostics should render substituted full container types: {variadic_method_warnings:?}"
    );
  });
}
