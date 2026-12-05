use super::super::*;
use super::*;

#[test]
fn strict_type_fail_dynamic_nominal_argument_reports_decoder_migration() {
  run_with_large_stack(|| {
    builtins::effects::init_effects_states();
    let mut snapshot = snapshot::Snapshot::default();
    let mut file = snapshot::create_file_from_snippet(concat!(
      "defstruct Person $ :name 'String\n\n",
      "defn open-value () $ {} (:name |Ada)\n\n",
      "defn consume-person (person)\n  :name person\n\n",
      "defn main! ()\n  consume-person\n    open-value\n\n",
      "defn reload! () $ identity &unit",
    ))
    .expect("dynamic nominal boundary snippet should parse");
    let person = Arc::new(calcit::calcit::CalcitStructDef {
      field_defaults: Default::default(),
      definition_ref: None,
      name: cirru_edn::EdnTag::new("Person"),
      fields: Arc::new(vec![cirru_edn::EdnTag::new("name")]),
      declaration_fields: None,
      field_types: Arc::new(vec![Arc::new(CalcitTypeAnnotation::String)]),
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      impls: vec![],
    });
    let fn_schema = |args, return_type| {
      Arc::new(CalcitTypeAnnotation::Fn(Arc::new(calcit::calcit::CalcitFnTypeAnnotation {
        open_reason: Default::default(),
        cases: Default::default(),
        guard: None,
        runtime_arity: None,
        generics: Arc::new(vec![]),
        where_bounds: Arc::new(vec![]),
        arg_types: args,
        return_type,
        fn_kind: calcit::calcit::SchemaKind::Fn,
        rest_type: None,
        features: Arc::new(HashSet::new()),
      })))
    };
    file.defs.get_mut("open-value").expect("open-value entry").schema = fn_schema(vec![], Arc::new(CalcitTypeAnnotation::Dynamic));
    file.defs.get_mut("consume-person").expect("consume-person entry").schema = fn_schema(
      vec![Arc::new(CalcitTypeAnnotation::Struct(person, Arc::new(vec![])))],
      Arc::new(CalcitTypeAnnotation::String),
    );
    file.defs.get_mut("main!").expect("main entry").schema = fn_schema(vec![], Arc::new(CalcitTypeAnnotation::String));
    file.defs.get_mut("reload!").expect("reload entry").schema = fn_schema(vec![], Arc::new(CalcitTypeAnnotation::Unit));
    snapshot.files.insert("app.main".to_owned(), file);
    let entries = prepare_snapshot_entries(snapshot);
    let _strict = StrictTypesReset::enabled();
    let err = run_check_only(&entries).expect_err("Dynamic data must not enter a closed nominal argument in strict mode");

    assert!(
      err.contains("E_DYNAMIC_NOMINAL_ARGUMENT"),
      "unexpected strict boundary error: {err}"
    );
    assert!(err.contains("argument 1"), "argument position should be actionable: {err}");
    assert!(err.contains("struct Person"), "closed nominal target should be explicit: {err}");
    assert!(err.contains("parse-cirru-edn-as"), "text decoder migration should be named: {err}");
    assert!(
      err.contains("decode-map-as"),
      "evaluated-value decoder migration should be named: {err}"
    );
  });
}

#[test]
fn strict_type_fail_dynamic_nominal_method_reports_stable_error_code() {
  run_with_large_stack(|| {
    let entries = load_fixture_entries("calcit/type-fail/dynamic-nominal-method-strict.cirru");
    let _strict = StrictTypesReset::enabled();
    let err = run_check_only(&entries).expect_err("Dynamic nominal method dispatch should fail strict check-only");

    assert!(err.contains("E_DYNAMIC_POSTFIX_METHOD"), "unexpected strict dispatch error: {err}");
    assert!(err.contains("`.unwrap-or`"), "method should be explicit: {err}");
    assert!(
      err.contains("statically known Option or Result schema"),
      "receiver migration should be actionable: {err}"
    );
    assert!(
      err.contains("`option:*` or `result:*`"),
      "explicit-boundary alternative should be named: {err}"
    );
  });
}

#[test]
fn strict_type_fail_general_dynamic_method_reports_receiver_source() {
  run_with_large_stack(|| {
    let fixture = "calcit/type-fail/dynamic-method-dispatch-strict.cirru";
    let _strict = StrictTypesReset::enabled();
    let entries = load_fixture_entries(fixture);
    let err = run_check_only(&entries).expect_err("ordinary method dispatch on Dynamic must fail strict check-only");

    assert!(err.contains("E_DYNAMIC_POSTFIX_METHOD"), "unexpected strict dispatch error: {err}");
    assert!(err.contains("`.custom`"), "method should be explicit: {err}");
    assert!(
      err.contains("receiver schema that resolves to Dynamic"),
      "receiver source should be classified: {err}"
    );
    assert!(
      err.contains("narrow or validate the receiver"),
      "migration should be actionable: {err}"
    );
  });
}

#[test]
fn strict_type_fail_raw_primitive_reports_stable_error_code() {
  run_with_large_stack(|| {
    let fixture = "calcit/type-fail/raw-primitive-strict.cirru";
    let _strict = StrictTypesReset::enabled();
    let entries = load_fixture_entries(fixture);
    let err = run_check_only(&entries).expect_err("hand-written raw primitive must fail strict check-only");

    assert!(err.contains("E_RAW_PRIMITIVE_IN_TYPED_CODE"), "unexpected strict raw error: {err}");
    assert!(err.contains("`&get-raw`"), "primitive should be explicit: {err}");
    assert!(
      err.contains("typed collection lookup returning Option<T>"),
      "migration should point to the typed public API: {err}"
    );
  });
}

#[test]
fn strict_type_fail_unsupported_indexed_receiver_reports_stable_error_code() {
  run_with_large_stack(|| {
    builtins::effects::init_effects_states();
    let mut snapshot = snapshot::Snapshot::default();
    let mut file = snapshot::create_file_from_snippet(concat!(
      "defn read-first (value)\n  first value\n\n",
      "defn main! ()\n  read-first 1\n\n",
      "defn reload! () $ identity &unit",
    ))
    .expect("unsupported indexed receiver snippet should parse");
    let fn_schema = |args, return_type| {
      Arc::new(CalcitTypeAnnotation::Fn(Arc::new(calcit::calcit::CalcitFnTypeAnnotation {
        open_reason: Default::default(),
        cases: Default::default(),
        guard: None,
        runtime_arity: None,
        generics: Arc::new(vec![]),
        where_bounds: Arc::new(vec![]),
        arg_types: args,
        return_type,
        fn_kind: calcit::calcit::SchemaKind::Fn,
        rest_type: None,
        features: Arc::new(HashSet::new()),
      })))
    };
    file.defs.get_mut("read-first").expect("read-first entry").schema =
      fn_schema(vec![Arc::new(CalcitTypeAnnotation::Number)], calcit::calcit::DYNAMIC_TYPE.clone());
    file.defs.get_mut("main!").expect("main entry").schema = fn_schema(vec![], calcit::calcit::DYNAMIC_TYPE.clone());
    file.defs.get_mut("reload!").expect("reload entry").schema = fn_schema(vec![], Arc::new(CalcitTypeAnnotation::Unit));
    snapshot.files.insert("app.main".to_owned(), file);

    let entries = prepare_snapshot_entries(snapshot);
    let _strict = StrictTypesReset::enabled();
    let err = run_check_only(&entries).expect_err("Number receiver must fail strict indexed access during full preprocessing");

    assert!(
      err.contains("E_UNSUPPORTED_INDEXED_RECEIVER"),
      "unexpected strict indexed receiver error: {err}"
    );
    assert!(err.contains("`first`"), "operation should be explicit: {err}");
    assert!(err.contains("`:number`"), "resolved receiver type should be explicit: {err}");
    assert!(
      err.contains("List<T>, String, or Enum"),
      "supported receivers should be named: {err}"
    );
  });
}

#[test]
fn strict_type_fail_untyped_js_object_access_reports_stable_error_code() {
  run_with_large_stack(|| {
    let fixture = "calcit/type-fail/untyped-js-object-access-strict.cirru";
    let _strict = StrictTypesReset::enabled();
    let entries = load_fixture_entries(fixture);
    let err = run_check_only(&entries).expect_err("literal access on a bare JsObject must fail strict check-only");

    assert!(
      err.contains("E_UNTYPED_JS_OBJECT_ACCESS"),
      "unexpected strict JS object access error: {err}"
    );
    assert!(err.contains(".-length"), "operation should be explicit: {err}");
    assert!(err.contains("inferred `JsObject`"), "receiver evidence should be explicit: {err}");
    assert!(err.contains("external-object trait"), "migration should be actionable: {err}");
  });
}

#[test]
fn strict_type_fail_unbound_trait_field_tag_key_reports_stable_error_code() {
  run_with_large_stack(|| {
    let fixture = "calcit/type-fail/unbound-trait-field-tag-key-strict.cirru";
    let _strict = StrictTypesReset::enabled();
    let entries = load_fixture_entries(fixture);
    let err = run_check_only(&entries).expect_err("a Tag key on a type-variable receiver must fail strict check-only");

    assert!(
      err.contains("E_UNTYPED_JS_OBJECT_ACCESS"),
      "unexpected strict type-variable host key error: {err}"
    );
    assert!(err.contains("`js-set`"), "operation should be explicit: {err}");
    assert!(
      err.contains("type variable `MissingStyle`"),
      "receiver evidence should be explicit: {err}"
    );
  });
}

#[test]
fn strict_type_fail_js_nullish_dereference_reports_stable_error_code() {
  run_with_large_stack(|| {
    let fixture = "calcit/type-fail/js-nullish-dereference-strict.cirru";
    let _strict = StrictTypesReset::enabled();
    let entries = load_fixture_entries(fixture);
    let err = run_check_only(&entries).expect_err("direct dereference of a JsNullish host value must fail strict check-only");

    assert!(
      err.contains("E_JS_FFI_NULLABLE_DEREF"),
      "unexpected nullable dereference error: {err}"
    );
    assert!(err.contains(".-length"), "operation should be explicit: {err}");
    assert!(err.contains("js-present?"), "narrowing migration should be actionable: {err}");
  });
}

#[test]
fn strict_type_fail_js_nullish_predicate_reports_stable_error_code() {
  run_with_large_stack(|| {
    let fixture = "calcit/type-fail/js-nullish-predicate-strict.cirru";
    let _strict = StrictTypesReset::enabled();
    let entries = load_fixture_entries(fixture);
    let err = run_check_only(&entries).expect_err("legacy nil? on a JsNullish host value must fail strict check-only");

    assert!(
      err.contains("E_JS_FFI_NULLABLE_PREDICATE"),
      "unexpected nullable predicate error: {err}"
    );
    assert!(err.contains("`nil?`"), "legacy predicate should be explicit: {err}");
    assert!(err.contains("js-nullish?"), "predicate migration should be actionable: {err}");
  });
}

#[test]
fn strict_type_fail_host_value_equality_reports_stable_warning_code() {
  run_with_large_stack(|| {
    let _strict = StrictTypesReset::enabled();
    let entries = load_fixture_entries("calcit/type-fail/host-value-equality-strict.cirru");
    let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);
    runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default())
      .expect("host equality misuse should preprocess with warnings");
    let warnings = warnings.borrow();
    let host_warnings = warnings
      .iter()
      .filter(|warning| warning.code() == Some("E_HOST_VALUE_EQUALITY"))
      .map(|warning| warning.message().to_owned())
      .collect::<Vec<_>>();
    for (definition, position) in [
      ("same-counter?", "compares arg 1 by value"),
      ("same-counter?", "compares arg 2 by value"),
      ("host-member", "hashes arg 1 as a Set member"),
      ("counter-key", "hashes arg 1 as a Map key"),
    ] {
      assert!(
        host_warnings
          .iter()
          .any(|message| message.contains(position) && message.contains(&format!("main/{definition}"))),
        "missing `{position}` diagnostic for {definition}: {host_warnings:?}"
      );
    }
    assert_eq!(
      host_warnings.len(),
      4,
      "plain JsObject and explicit identity must stay accepted: {host_warnings:?}"
    );
    assert!(
      host_warnings.iter().all(|message| message.contains("identical?")),
      "identity migration should be actionable: {host_warnings:?}"
    );
  });
}

#[test]
fn strict_type_fail_trait_requires_reports_declaration_and_attachment_codes() {
  run_with_large_stack(|| {
    let _strict = StrictTypesReset::enabled();
    for (fixture, code, detail) in [
      ("trait-requires-cycle-strict", "E_TRAIT_REQUIRES", "trait requires cycle"),
      (
        "trait-requires-member-conflict-strict",
        "E_TRAIT_REQUIRES",
        "member `label` is declared by both",
      ),
      (
        "trait-requires-not-trait-strict",
        "E_TRAIT_REQUIRES",
        "which is not a trait definition",
      ),
      (
        "trait-requires-kind-mismatch-strict",
        "E_TRAIT_REQUIRES",
        "is an external-object trait but requires",
      ),
      (
        "impl-missing-required-trait-strict",
        "E_IMPL_MISSING_REQUIRED_TRAIT",
        "requires an impl of trait",
      ),
    ] {
      let entries = load_fixture_entries(&format!("calcit/type-fail/{fixture}.cirru"));
      let err = run_check_only(&entries).expect_err(&format!("{fixture} must fail strict check-only"));
      assert!(err.contains(code), "{fixture} should report {code}: {err}");
      assert!(err.contains(detail), "{fixture} should explain `{detail}`: {err}");
    }
  });
}

#[test]
fn strict_type_fail_trait_coherence_duplicate_and_local_requires() {
  run_with_large_stack(|| {
    injection::inject_platform_apis();
    let _strict = StrictTypesReset::enabled();
    for (name, snippet, code, detail) in [
      (
        "duplicate-top-level-struct-defimpl",
        "def ShowT $ deftrait ShowT $ .show $ Fn Self (-> String)\ndefstruct Box (:n Number) (:impls ShowT)\ndefimpl Box ShowT $ .show $ fn (x) |a\ndefimpl Box ShowT $ .show $ fn (x) |b\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  let ((_b (Box :n 1))) &unit",
        "E_DUPLICATE_TRAIT_IMPL",
        "implements app.main/ShowT twice",
      ),
      (
        "duplicate-top-level-enum-defimpl",
        "def ShowT $ deftrait ShowT $ .show $ Fn Self (-> String)\ndefenum Choice (:n Number) (:impls ShowT)\ndefimpl Choice ShowT $ .show $ fn (x) |a\ndefimpl Choice ShowT $ .show $ fn (x) |b\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  let ((_c (Choice :n 1))) &unit",
        "E_DUPLICATE_TRAIT_IMPL",
        "implements app.main/ShowT twice",
      ),
    ] {
      let mut snapshot = snapshot::Snapshot::default();
      let mut file = snapshot::create_file_from_snippet(snippet).expect("test snippet should parse");
      annotate_snippet_macros(&mut file);
      snapshot.files.insert("app.main".to_owned(), file);
      for (k, v) in &cached_core_snapshot().files {
        snapshot.files.insert(k.to_owned(), v.to_owned());
      }
      let err = program::extract_program_data(&snapshot).expect_err(&format!("{name} must fail extract_program_data"));
      assert!(err.contains(code), "{name} should report {code}: {err}");
      assert!(err.contains(detail), "{name} should explain `{detail}`: {err}");
    }
    for (name, snippet, code, detail) in [
      (
        "imported-parent-alias-member-conflict",
        "def ParentT $ deftrait ParentT $ .label $ Fn Self (-> String)\ndef ParentAlias ParentT\ndef ChildT $ deftrait ChildT (requires ParentAlias) $ .label $ Fn Self (-> String)\ndefn main! () (do ChildT &unit)",
        "E_TRAIT_REQUIRES",
        "member `label` is declared by both",
      ),
      (
        "local-deftrait-member-conflict",
        "defn main! ()\n  hint-fn $ Fn (-> Unit)\n  let\n      LocalParent $ deftrait LocalParent $ .label $ Fn Self (-> String)\n      LocalChild $ deftrait LocalChild (requires LocalParent) $ .label $ Fn Self (-> String)\n    , &unit",
        "E_TRAIT_REQUIRES",
        "member `label` is declared by both",
      ),
    ] {
      let entries = load_snippet_entries(snippet);
      let err = run_check_only(&entries).expect_err(&format!("{name} must fail strict check-only"));
      assert!(err.contains(code), "{name} should report {code}: {err}");
      assert!(err.contains(detail), "{name} should explain `{detail}`: {err}");
    }
  });
}

#[test]
fn strict_type_check_allows_trait_parent_alias_on_top_level_nominal() {
  run_with_large_stack(|| {
    injection::inject_platform_apis();
    let _strict = StrictTypesReset::enabled();
    let snippet = "def ParentT $ deftrait ParentT $ .label $ Fn Self (-> String)\ndef ParentAlias ParentT\ndef ChildT $ deftrait ChildT (requires ParentAlias) $ .greet $ Fn Self (-> String)\ndefstruct Widget (:n Number) (:impls ParentT ChildT)\ndefimpl Widget ParentT $ .label $ fn (x) |ok\ndefimpl Widget ChildT $ .greet $ fn (x) |hi\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  let ((_w (Widget :n 1))) &unit";
    let entries = load_snippet_entries(snippet);
    run_check_only(&entries).unwrap_or_else(|err| panic!("parent-alias-satisfied must pass strict check-only: {err}"));
  });
}

#[test]
fn strict_type_fail_pass_callback_cannot_escape_non_pass_slot() {
  run_with_large_stack(|| {
    injection::inject_platform_apis();
    let _strict = StrictTypesReset::enabled();
    for (name, snippet, target_def, expected_code) in [
      (
        "store-pass-into-pure-field",
        "defstruct Handler (:on-click $ Fn Number (-> Unit))\ndefn keep (cb)\n  hint-fn $ Fn (Fn Number (-> Unit) (:features :pass)) (-> Handler)\n  Handler :on-click cb\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  let ((h (keep (fn (n) &unit)))) &unit",
        "keep",
        "E_FN_ARG_TYPE_MISMATCH",
      ),
      (
        "store-pass-into-io-field",
        "defstruct Handler (:on-click $ Fn Number (-> Unit) (:features :io))\ndefn keep (cb)\n  hint-fn $ Fn (Fn Number (-> Unit) (:features :pass)) (-> Handler)\n  Handler :on-click cb\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  let ((h (keep (fn (n) &unit)))) &unit",
        "keep",
        "E_FN_ARG_TYPE_MISMATCH",
      ),
      (
        "return-pass-as-pure-fn",
        "defn escape-ret (cb)\n  hint-fn $ Fn (Fn Number (-> Unit) (:features :pass)) (-> (Fn Number (-> Unit)))\n  , cb\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  let ((f (escape-ret (fn (n) &unit)))) &unit",
        "escape-ret",
        "E_FN_RETURN_TYPE_MISMATCH",
      ),
      (
        "return-pass-as-anyfn",
        "defn escape-anyfn-ret (cb)\n  hint-fn $ Fn (Fn Number (-> Unit) (:features :pass)) (-> AnyFn)\n  , cb\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  let ((f (escape-anyfn-ret (fn (n) &unit)))) &unit",
        "escape-anyfn-ret",
        "E_FN_RETURN_TYPE_MISMATCH",
      ),
      (
        "pass-into-pure-hof-param",
        "defn consume-pure (cb)\n  hint-fn $ Fn (Fn Number (-> Unit)) (-> Unit)\n  cb 1\ndefn forward-bad (cb)\n  hint-fn $ Fn (Fn Number (-> Unit) (:features :pass)) (-> Unit)\n  consume-pure cb\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  forward-bad (fn (n) &unit)",
        "forward-bad",
        "E_FN_ARG_TYPE_MISMATCH",
      ),
    ] {
      let entries = load_snippet_entries(snippet);
      let warnings = RefCell::new(vec![]);
      runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, target_def, &warnings, &CallStackList::default())
        .unwrap_or_else(|err| panic!("{name} should report warning during preprocess: {err}"));
      assert!(
        warnings.borrow().iter().any(|warning| warning.code() == Some(expected_code)),
        "{name} should report {expected_code}: {:?}",
        warnings.borrow()
      );
      let entries = load_snippet_entries(snippet);
      run_check_only(&entries).expect_err(&format!("{name} must fail strict check-only"));
    }

    for (name, snippet, target_def, expected_code) in [
      (
        "escape-pass-via-captured-closure-fn",
        "defn retain (cb)\n  hint-fn $ Fn (Fn Number (-> Unit) (:features :pass)) (-> (Fn Number (-> Unit)))\n  fn (x) (cb x)\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  let ((_f (retain (fn (n) &unit)))) &unit",
        "retain",
        "E_FN_RETURN_TYPE_MISMATCH",
      ),
      (
        "escape-pass-via-captured-closure-dyn",
        "defn retain (cb)\n  hint-fn $ Fn (Fn Number (-> Unit) (:features :pass)) (-> AnyFn)\n  fn (x) (cb x)\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  let ((_f (retain (fn (n) &unit)))) &unit",
        "retain",
        "E_FN_RETURN_TYPE_MISMATCH",
      ),
      (
        "escape-pass-via-let-wrapped-closure",
        "defn retain (cb)\n  hint-fn $ Fn (Fn Number (-> Unit) (:features :pass)) (-> (Fn Number (-> Unit)))\n  let ((wrapped (fn (x) (cb x))))\n    , wrapped\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  let ((_f (retain (fn (n) &unit)))) &unit",
        "retain",
        "E_FN_RETURN_TYPE_MISMATCH",
      ),
      (
        "escape-pass-via-hinted-captured-closure",
        "defn retain (cb)\n  hint-fn $ Fn (Fn Number (-> Unit) (:features :pass)) (-> (Fn Number (-> Unit)))\n  fn (x)\n    hint-fn $ Fn Number (-> Unit)\n    cb x\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  let ((_f (retain (fn (n) &unit)))) &unit",
        "retain",
        "E_FN_RETURN_TYPE_MISMATCH",
      ),
      (
        "escape-pass-via-captured-closure-in-struct-fn",
        "defstruct Holder (:f (Fn Number (-> Unit)))\ndefn stash (cb)\n  hint-fn $ Fn (Fn Number (-> Unit) (:features :pass)) (-> Holder)\n  Holder :f (fn (x) (cb x))\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  let ((_h (stash (fn (n) &unit)))) &unit",
        "stash",
        "E_FN_ARG_TYPE_MISMATCH",
      ),
      (
        "escape-pass-via-captured-closure-in-struct-anyfn",
        "defstruct Holder (:f AnyFn)\ndefn stash (cb)\n  hint-fn $ Fn (Fn Number (-> Unit) (:features :pass)) (-> Holder)\n  Holder :f (fn (x) (cb x))\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  let ((_h (stash (fn (n) &unit)))) &unit",
        "stash",
        "E_FN_ARG_TYPE_MISMATCH",
      ),
      (
        "escape-pass-via-captured-closure-non-pass-arg",
        "defn register (f)\n  hint-fn $ Fn (Fn Number (-> Unit)) (-> Unit)\n  , &unit\ndefn relay (cb)\n  hint-fn $ Fn (Fn Number (-> Unit) (:features :pass)) (-> Unit)\n  register (fn (x) (cb x))\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  relay (fn (n) &unit)",
        "relay",
        "E_FN_ARG_TYPE_MISMATCH",
      ),
    ] {
      let entries = load_snippet_entries(snippet);
      let warnings = RefCell::new(vec![]);
      runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, target_def, &warnings, &CallStackList::default())
        .unwrap_or_else(|err| panic!("{name} should preprocess with warning/error: {err}"));
      assert!(
        warnings.borrow().iter().any(|warning| warning.code() == Some(expected_code)),
        "{name} should report {expected_code}: {:?}",
        warnings.borrow()
      );
      let entries = load_snippet_entries(snippet);
      run_check_only(&entries).expect_err(&format!("{name} must fail strict check-only"));
    }

    let ok_snippet = "defn run-now (cb)\n  hint-fn $ Fn (Fn Number (-> Unit) (:features :pass)) (-> Unit)\n  cb 1\ndefn forward-ok (xs cb)\n  hint-fn $ Fn (List Number) (Fn Number (-> Unit) (:features :pass)) (-> Unit)\n  run-now cb\n  run-now (fn (x) (cb (+ x 1)))\n  each xs (fn (x) (cb (+ x 1)))\n  let ((wrapped (fn (x) (hint-fn $ Fn Number (-> Unit)) (cb x))))\n    wrapped 1\n  , &unit\ndefn shadow-ok (cb)\n  hint-fn $ Fn (Fn Number (-> Unit) (:features :pass)) (-> (Fn Number (-> Number)))\n  fn (cb) (+ cb 1)\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  forward-ok ([] 1 2) (fn (n) &unit)\n  let ((_s (shadow-ok (fn (n) &unit)))) &unit";
    let entries = load_snippet_entries(ok_snippet);
    run_check_only(&entries).unwrap_or_else(|err| panic!("forwarding :pass callback to :pass slots must pass: {err}"));
  });
}

#[test]
fn strict_type_fail_retired_methods_report_migration_guidance() {
  run_with_large_stack(|| {
    let _strict = StrictTypesReset::enabled();
    for (entry, method, replacement) in [
      ("join-list", ".join", ".intersperse"),
      ("values-map", ".values", ".distinct-values"),
      ("contains-list", ".contains?", ".contains-index?"),
      ("contains-string", ".contains?", ".contains-index?"),
    ] {
      let entries = load_fixture_entries_with_entry("calcit/type-fail/retired-method-strict.cirru", Some(entry));
      let err = run_check_only(&entries).expect_err(&format!("retired {method} ({entry}) must fail strict check-only"));
      assert!(err.contains("E_RETIRED_METHOD"), "{entry} should report E_RETIRED_METHOD: {err}");
      assert!(err.contains(&format!("method `{method}`")), "{entry} should name {method}: {err}");
      assert!(err.contains(replacement), "{entry} should suggest {replacement}: {err}");
    }
  });
}

#[test]
fn strict_type_fail_retired_alias_methods_report_preferred_spelling() {
  run_with_large_stack(|| {
    let _strict = StrictTypesReset::enabled();
    for (snippet, method, replacement) in [
      ("let\n    x 1.5\n  .round? x", ".round?", ".integer?"),
      (
        ".write-text (fs:path |/calcit-retired-method-does-not-exist/file) |content",
        ".write-text",
        ".write-text!",
      ),
      ("let\n    r $ FfiResponse :raw nil\n  .resolve r 1", ".resolve", ".resolve!"),
      ("let\n    r $ FfiResponse :raw nil\n  .reject r |failed", ".reject", ".reject!"),
      (".reduce ([] 1 2) 0 &+", ".reduce", ".fold"),
      (".bind ([] 1 2) $ fn (x) ([] x)", ".bind", ".flat-map"),
      (".join-str ([] |a |b) |-", ".join-str", ".join-string"),
      (".nth ([] 1 2) 0", ".nth", ".get"),
      (".mappend (&{} :a 1) (&{} :b 2)", ".mappend", ".merge"),
      (".add (&{} :a 1) ([] :b 2)", ".add", ".assoc"),
      (".add (#{} 1) 2", ".add", ".include"),
      (".mappend (#{} 1) (#{} 2)", ".mappend", ".union"),
      (".contains? (&{} :a 1) :a", ".contains?", ".contains-key?"),
      (".includes? (&{} :a 1) 1", ".includes?", ".contains-value?"),
      (".contains? (#{} 1) 1", ".contains?", ".includes?"),
      (".count |abc", ".count", ".len"),
    ] {
      let entries = load_snippet_entries(snippet);
      let err = run_check_only(&entries).expect_err(&format!("retired {method} must fail strict check-only"));
      assert!(err.contains("E_RETIRED_METHOD"), "{method} should report E_RETIRED_METHOD: {err}");
      assert!(err.contains(&format!("method `{method}`")), "{method} should be named: {err}");
      assert!(
        err.contains(&format!("`{replacement}`")),
        "{method} should suggest {replacement}: {err}"
      );
    }
  });
}

#[test]
fn retired_string_count_rejects_prefix_and_postfix_in_both_modes() {
  run_with_large_stack(|| {
    let _restore = StrictTypesReset {
      previous: runner::preprocess::is_strict_types_enabled(),
    };
    for strict in [false, true] {
      runner::preprocess::set_strict_types(strict);
      for snippet in [
        ".count |abc",
        "|abc .count",
        "let\n    text |abc\n  text .count",
        "(&str:concat |a |bc) .count",
      ] {
        let entries = load_snippet_entries(snippet);
        let err = run_check_only(&entries).expect_err(&format!("String .count must remain retired (strict={strict}): {snippet}"));
        assert!(err.contains("E_RETIRED_METHOD"), "missing retirement diagnostic: {err}");
        assert!(err.contains("`.len`"), "missing replacement spelling: {err}");
      }
    }
  });
}

#[test]
fn retired_core_functions_report_preferred_spelling() {
  run_with_large_stack(|| {
    for (snippet, name, replacement, version) in [
      ("some? 1", "some?", "non-nil?", "0.29.0"),
      ("join-str ([] 1 2) |-", "join-str", "join-string", "0.29.0"),
      (
        "add-watch (ref 0) :k $ fn (current previous) &unit",
        "add-watch",
        "add-watch!",
        "0.29.0",
      ),
      ("cpu-time", "cpu-time", "monotonic-time-ms", "0.29.0"),
      ("join ([] 1 2) 0", "join", "intersperse", "0.31.0"),
      ("section-by ([] 1 2 3) 2", "section-by", "chunks", "0.31.0"),
      ("turn-str 1", "turn-str", "to-string", "0.31.0"),
      ("some-in? ({} (:a 1)) ([] :a)", "some-in?", ".ok? $ get-in x path", "0.31.0"),
      ("round? 1", "round?", "integer?", "0.31.0"),
      ("map-kv ({} (:a 1)) $ fn (k v) ([] k v)", "map-kv", "filter-map-kv", "0.41.0"),
      (
        "foldl-shortcut ([] 1) 0 0 $ fn (acc x) (:: false acc)",
        "foldl-shortcut",
        "fold-while",
        "0.31.0",
      ),
      ("case-default 1 0 (1 :a)", "case-default", "match", "0.31.0"),
      ("%some 1", "%some", "Option :some value", "0.31.0"),
      ("%none", "%none", "Option :none", "0.31.0"),
      ("atom 0", "atom", "ref", "0.31.0"),
      ("vals ({} (:a 1))", "vals", "distinct-values", "0.31.0"),
      ("w-log 1", "w-log", "dbg", "0.31.0"),
      ("wo-log 1", "wo-log", "x", "0.31.0"),
      ("flipped &- 1 2", "flipped", "(f b a)", "0.31.0"),
      (
        "list-match ([] 1) (() 0) ((h t) h)",
        "list-match",
        "match (destruct-list xs) ((:none) ...) ((:some head tail) ...)",
        "0.31.0",
      ),
      ("let-sugar ((a 1)) a", "let-sugar", "let[]", "0.31.0"),
      ("apply-args (1) (fn (x) x)", "apply-args", "loop ((param value) ...) body", "0.31.0"),
      ("&format-ternary-tree $ [] 1", "&format-ternary-tree", "to-lispy-string", "0.33.0"),
      (";nil", ";nil", "&unit", "0.48.0"),
      ("either nil 1", "either", "Option<T>", "0.48.0"),
      ("non-nil! 1", "non-nil!", "Option<T>", "0.48.0"),
      ("keys-non-nil ({} (:a 1))", "keys-non-nil", "Option<V>", "0.48.0"),
      ("merge-non-nil ({} (:a 1)) ({})", "merge-non-nil", "Option<V>", "0.48.0"),
      ("&merge-non-nil ({} (:a 1)) ({})", "&merge-non-nil", "Option<V>", "0.48.0"),
      ("impl-traits 1 2", "impl-traits", "defimpl", "0.48.0"),
      ("&struct:impl-traits 1 2", "&struct:impl-traits", "defimpl", "0.48.0"),
      ("&enum:impl-traits 1 2", "&enum:impl-traits", "defimpl", "0.48.0"),
      ("&struct-def:impl-traits 1 2", "&struct-def:impl-traits", "defimpl", "0.48.0"),
      ("&enum-def:impl-traits 1 2", "&enum-def:impl-traits", "defimpl", "0.48.0"),
      ("%:: :none :ok", "%::", "Enum :variant", "0.48.0"),
    ] {
      for source in [
        snippet.to_owned(),
        format!("ns app.main\n  :require\n    calcit.core :refer $ {name}\n\n{snippet}"),
        format!(
          "ns app.main\n  :require\n    calcit.core :as core\n\n{}",
          snippet.replacen(name, &format!("core/{name}"), 1)
        ),
        snippet.replacen(name, &format!("calcit.core/{name}"), 1),
      ] {
        let entries = load_snippet_entries(&source);
        let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);
        let _ = runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default());
        let warnings = warnings.borrow();
        assert!(
          warnings.iter().any(|warning| {
            warning.message().contains(&format!("unknown `{name}`"))
              && warning.message().contains(&format!("removed from calcit.core in {version}"))
              && warning.message().contains(&format!("`{replacement}`"))
          }),
          "retired `{name}` should point to `{replacement}` in {source}: {warnings:?}"
        );
      }
    }

    let mut snapshot = snapshot::Snapshot::default();
    snapshot.files.insert(
      "app.main".to_owned(),
      snapshot::create_file_from_snippet("ns app.main\n  :require\n    app.helper :refer $ join\n\njoin")
        .expect("custom import fixture should parse"),
    );
    snapshot.files.insert(
      "app.helper".to_owned(),
      snapshot::create_file_from_snippet("defn join () 1").expect("custom definition should parse"),
    );
    let entries = prepare_snapshot_entries(snapshot);
    let warnings = RefCell::new(vec![]);
    runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default())
      .expect("a same-spelling function from another namespace remains available");
    assert!(
      warnings.borrow().is_empty(),
      "custom imports are not retired core names: {:?}",
      warnings.borrow()
    );
  });
}

#[test]
fn assert_type_expands_qualified_function_alias_at_runtime() {
  run_with_large_stack(|| {
    let _strict = StrictTypesReset::enabled();
    let mut snapshot = snapshot::Snapshot::default();
    let mut main =
      snapshot::create_file_from_snippet("ns app.main\n  :require\n    app.lib :as lib\n\ndo (assert-type handler lib/Identity) &unit")
        .expect("main fixture should parse");
    let handler = snapshot::create_file_from_snippet("defn handler (x)\n  hint-fn $ Fn String (-> String)\n  , x")
      .expect("handler fixture should parse");
    main.defs.extend(handler.defs.into_iter().filter(|(name, _)| name == "handler"));
    snapshot.files.insert("app.main".to_owned(), main);
    snapshot.files.insert(
      "app.lib".to_owned(),
      snapshot::create_file_from_snippet("deftype Identity $ Fn String (-> String)").expect("alias fixture should parse"),
    );
    let entries = prepare_snapshot_entries(snapshot);
    let warnings = RefCell::new(vec![]);
    runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default())
      .expect("qualified function alias must pass static checking");
    let alias = CalcitTypeAnnotation::TypeRef(Arc::from("app.lib/Identity"), Arc::new(vec![]));
    assert!(
      !calcit::calcit::value_matches_type_annotation(&Calcit::Number(1.0), &alias),
      "a non-function must not pass the qualified function alias"
    );
    let mut other = calcit::calcit::CalcitStructDef::from_fields(cirru_edn::EdnTag::new("Identity"), vec![]);
    other.definition_ref = Some(Arc::from("app.other/Identity"));
    let same_name = Calcit::Struct(calcit::calcit::CalcitStructValue::from_values(Arc::new(other), vec![]));
    assert!(
      !calcit::calcit::value_matches_type_annotation(&same_name, &alias),
      "an unrelated same-named struct must not pass the function alias"
    );
    calcit::run_program(entries.init_ns, entries.init_def, &[]).expect("the same assertion must pass at runtime (#2913)");
  });
}

#[test]
fn assert_type_resolves_struct_through_as_alias() {
  run_with_large_stack(|| {
    let _strict = StrictTypesReset::enabled();
    let build = |target: &str| {
      let mut snapshot = snapshot::Snapshot::default();
      snapshot.files.insert(
        "app.main".to_owned(),
        snapshot::create_file_from_snippet(&format!(
          "ns app.main\n  :require\n    app.lib :as lib\n\nlet ((t (lib/Task :n 1))) (assert-type t {target}) t"
        ))
        .expect("alias fixture should parse"),
      );
      snapshot.files.insert(
        "app.lib".to_owned(),
        snapshot::create_file_from_snippet("defstruct Task (:n Number)").expect("struct fixture should parse"),
      );
      prepare_snapshot_entries(snapshot)
    };

    let entries = build("lib/Task");
    let warnings = RefCell::new(vec![]);
    runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default())
      .expect("`assert-type t lib/Task` should resolve the `:as` alias (#2682)");
    let app_warnings: Vec<_> = warnings
      .borrow()
      .iter()
      .filter(|warning| !warning.message().contains(" in calcit.core/"))
      .map(|warning| warning.message().to_owned())
      .collect();
    assert!(app_warnings.is_empty(), "unexpected warnings: {app_warnings:?}");

    let entries = build("lib/Nope");
    let warnings = RefCell::new(vec![]);
    let result = runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default());
    assert!(
      result.is_err()
        || warnings
          .borrow()
          .iter()
          .any(|warning| !warning.message().contains(" in calcit.core/")),
      "an unknown alias target must still be reported"
    );
  });
}

#[test]
fn assert_type_qualifies_same_namespace_union_in_type_forms() {
  run_with_large_stack(|| {
    let _strict = StrictTypesReset::enabled();
    for (value, target, passes) in [
      ("([] |a)", "$ List app.main/V", true),
      ("([] |a)", "$ List V", true),
      ("|a", "V", true),
      ("([] :k)", "$ List V", false),
      (":k", "V", false),
    ] {
      let mut snapshot = snapshot::Snapshot::default();
      let mut file = snapshot::create_file_from_snippet(&format!("let ((t {value})) (assert-type t {target}) t")).expect("parse");
      let extra = snapshot::create_file_from_snippet("def V $ defunion V String Number").expect("parse");
      file.defs.extend(extra.defs.into_iter().filter(|(k, _)| k == "V"));
      snapshot.files.insert("app.main".to_owned(), file);
      let entries = prepare_snapshot_entries(snapshot);
      let warnings = RefCell::new(vec![]);
      let r = runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default());
      if passes {
        assert!(
          r.is_ok(),
          "`assert-type t {target}` on {value} should pass (#2682): {:?}",
          r.err().map(|e| e.msg)
        );
        let ran = calcit::run_program(entries.init_ns.clone(), entries.init_def, &[]);
        assert!(
          ran.is_ok(),
          "`assert-type t {target}` on {value} should hold at runtime: {:?}",
          ran.err()
        );
      } else {
        assert!(r.is_err(), "`assert-type t {target}` on {value} must be rejected");
      }
    }
  });
}

#[test]
fn assert_type_resolves_short_names_in_type_forms() {
  run_with_large_stack(|| {
    let _strict = StrictTypesReset::enabled();
    for (value, target) in [
      ("(lib/Task :n 1)", "'app.lib/Task"),
      ("|a", "lib/U"),
      ("|a", "'app.lib/U"),
      ("([] (lib/Task :n 1))", "$ List lib/Task"),
      ("([] (lib/Task :n 1))", "$ List app.lib/Task"),
      ("|a", "U"),
      ("([] (lib/Task :n 1))", "$ List Task"),
      ("([] |a)", "$ List U"),
      ("([] |a)", "$ List lib/U"),
      ("(lib/Task :n 1)", "Task"),
    ] {
      let mut snapshot = snapshot::Snapshot::default();
      snapshot.files.insert(
        "app.main".to_owned(),
        snapshot::create_file_from_snippet(&format!(
          "ns app.main\n  :require\n    app.lib :as lib\n    app.lib :refer $ Task U\n\nlet ((t {value})) (assert-type t {target}) t"
        ))
        .expect("parse"),
      );
      snapshot.files.insert(
        "app.lib".to_owned(),
        snapshot::create_file_from_snippet("defstruct Task (:n Number)\n\ndef U $ defunion U String Number").expect("parse"),
      );
      let entries = prepare_snapshot_entries(snapshot);
      let warnings = RefCell::new(vec![]);
      let r = runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default());
      let w: Vec<_> = warnings
        .borrow()
        .iter()
        .filter(|w| !w.message().contains(" in calcit.core/"))
        .map(|w| w.message().to_owned())
        .collect();
      assert!(r.is_ok(), "`assert-type t {target}` on {value} should pass (#2682): {:?}", r.err());
      assert!(w.is_empty(), "unexpected warnings for `{target}`: {w:?}");
      let ran = calcit::run_program(entries.init_ns.clone(), entries.init_def, &[]);
      assert!(
        ran.is_ok(),
        "`assert-type t {target}` on {value} should also hold at runtime: {:?}",
        ran.err()
      );
    }
  });
}

#[test]
fn strict_type_fail_unsafe_coerce_requires_lexical_ffi_scope() {
  run_with_large_stack(|| {
    let _strict = StrictTypesReset::enabled();
    let unscoped = load_fixture_entries("calcit/type-fail/unsafe-coerce-unscoped-strict.cirru");
    let err = run_check_only(&unscoped).expect_err("unscoped unsafe-coerce must fail strict check-only");
    assert!(err.contains("E_UNSCOPED_UNSAFE_COERCE"), "unexpected strict FFI error: {err}");
    assert!(
      err.contains("`:js-ffi` or `:erased-cache` boundary"),
      "missing lexical-boundary guidance: {err}"
    );

    let scoped = load_fixture_entries("calcit/type-fail/unsafe-coerce-scoped-strict.cirru");
    // A non-host coercion target is not proof evidence, so the default
    // preflight (#2121) rejects the adapter's return; the ordinary pass
    // still accepts the scoped coercion without leaking capability.
    let err = run_check_only(&scoped).expect_err("a non-host coercion target does not prove the adapter return");
    assert!(err.contains("E_FN_RETURN_UNPROVEN"), "unexpected scoped proof error: {err}");
    let warnings = RefCell::new(vec![]);
    runner::preprocess::ensure_ns_def_compiled(&scoped.init_ns, &scoped.init_def, &warnings, &CallStackList::default())
      .expect("a marked adapter may contain unsafe-coerce without leaking capability to its caller");

    let global_leak = load_fixture_entries("calcit/type-fail/unsafe-coerce-global-leak-strict.cirru");
    let err = run_check_only(&global_leak).expect_err("a marked caller must not authorize a referenced top-level value");
    assert!(
      err.contains("E_UNSCOPED_UNSAFE_COERCE"),
      "unexpected global capability error: {err}"
    );
  });
}

#[test]
fn strict_type_fail_erased_cache_feature_scopes_typed_cache_restore() {
  run_with_large_stack(|| {
    let _strict = StrictTypesReset::enabled();
    let path = "calcit/type-fail/unsafe-coerce-erased-cache-strict.cirru";
    let ns = "type-fail-unsafe-coerce-erased-cache-strict.main";
    let content = fs::read_to_string(path).expect("read erased-cache fixture");
    let with_feature = |feature: &str| {
      let edited = content.replace(":features :erased-cache", feature);
      assert_ne!(edited, content, "fixture should declare the erased-cache feature");
      let data = cirru_edn::parse(&edited).expect("parse edited fixture");
      prepare_snapshot_entries(snapshot::load_snapshot_data(&data, path).expect("load edited fixture"))
    };
    // The strict workflow audit re-preprocesses each definition without
    // trusting coercion contracts; the adapter must still prove its return.
    let audit_restore = || {
      let warnings = RefCell::new(vec![]);
      runner::preprocess::with_assertion_proof(|| {
        runner::preprocess::trace_definition_source_expressions(ns, "restore-cached", &warnings, &CallStackList::default()).map(|_| ())
      })
    };

    run_check_only(&load_fixture_entries(path)).expect("an :erased-cache adapter may contain unsafe-coerce");
    audit_restore().expect("an :erased-cache adapter proves its generic return through the restore");

    let err = run_check_only(&with_feature("")).expect_err("an unmarked cache restore must fail strict check-only");
    assert!(err.contains("E_UNSCOPED_UNSAFE_COERCE"), "unexpected unscoped error: {err}");
    assert!(err.contains("--add-feature erased-cache"), "missing erased-cache guidance: {err}");

    // `:js-ffi` scopes the coercion, but only host handle targets count as
    // evidence there, so a Calcit generic return keeps its proof obligation.
    // The default preflight carries the same proof (#2121), so check-only
    // rejects the js-ffi restore too.
    let err = run_check_only(&with_feature(":features :js-ffi")).expect_err("js-ffi scopes but does not prove the restore");
    assert!(err.contains("E_ERASED_GENERIC_RELATION"), "unexpected js-ffi check error: {err}");
    let err = audit_restore().expect_err("js-ffi must not prove a Calcit cache restore");
    assert_eq!(
      err.code.as_deref(),
      Some("E_ERASED_GENERIC_RELATION"),
      "unexpected js-ffi restore error: {err:?}"
    );
  });
}

#[test]
fn assertion_proof_keeps_assert_equal_option_erasure_quiet() {
  run_with_large_stack(|| {
    let _strict = StrictTypesReset::enabled();
    let path = "calcit/type-fail/assert-equal-option-proof.cirru";
    let ns = "type-fail-assert-equal-option-proof.main";
    injection::inject_platform_apis();
    run_check_only(&load_fixture_entries(path)).expect("ordinary check accepts assert= on Option values");
    // The audit ignores the `unsafe-coerce ... 'Dynamic` contract inside
    // assert=, but an explicit erasure is still not a nullable-API use.
    let warnings = RefCell::new(vec![]);
    runner::preprocess::with_assertion_proof(|| {
      runner::preprocess::trace_definition_source_expressions(ns, "main!", &warnings, &CallStackList::default()).map(|_| ())
    })
    .expect("assertion proof accepts assert= on Option values");
    let codes = warnings
      .borrow()
      .iter()
      .filter_map(|warning| warning.code().map(str::to_owned))
      .collect::<Vec<_>>();
    assert!(
      !codes.iter().any(|code| code == "E_NOMINAL_ENUM_LEGACY_USE"),
      "explicit Dynamic erasure must not warn as a nullable use: {codes:?}"
    );
  });
}

/// #2121: the default preflight proves directional Dynamic flows, while
/// the internal non-strict mode keeps accepting them.
#[test]
fn default_proof_rejects_directional_dynamic_flows() {
  let cases = [
    ("p03", "E_FN_RETURN_UNPROVEN"),
    ("p12", "E_FN_RETURN_UNPROVEN"),
    ("p21", "E_CALL_ARGUMENT_UNPROVEN"),
    // `and a b` expands to branches that return `false`; with every branch
    // typed, the report names them instead of an unknown join (#2651).
    ("p30", "E_BRANCH_TYPE_MISMATCH"),
    ("p31", "E_CALL_ARGUMENT_UNPROVEN"),
  ];
  for (case, code) in cases {
    run_with_large_stack(move || {
      let path = format!("calcit/type-fail/directional-default-{case}.cirru");
      injection::inject_platform_apis();
      {
        let _strict = StrictTypesReset::enabled();
        let err = run_check_only(&load_fixture_entries(&path)).expect_err("default proof must reject the directional flow");
        assert!(err.contains(code), "{case}: expected {code}, got: {err}");
        if case == "p30" {
          assert!(
            err.contains(": `:number`, branch 2: `:bool` (does not satisfy the return type)"),
            "p30 must name each branch type: {err}"
          );
        }
      }
      let _compat = StrictTypesReset::disabled();
      run_check_only(&load_fixture_entries(&path)).expect("non-strict mode keeps the old behavior");
    });
  }
}

#[test]
fn default_proof_accepts_explicit_dynamic_schemas() {
  run_with_large_stack(|| {
    let _strict = StrictTypesReset::enabled();
    injection::inject_platform_apis();
    run_check_only(&load_fixture_entries("calcit/type-fail/directional-default-explicit-dynamic.cirru"))
      .expect("values declared Dynamic stay accepted under the default proof");
  });
}

/// #2499: callback parameters are contravariant at the strict Dynamic/nominal
/// boundary, including rest parameters. A callback accepting Dynamic (fixed or
/// rest) fits a slot that only passes FsPath; the reverse directions, a rest-only
/// FsPath callback in a fixed Dynamic slot, a Dynamic result and a wrong arity
/// stay rejected.
#[test]
fn strict_callback_parameters_are_contravariant_at_the_nominal_boundary() {
  run_with_large_stack(|| {
    let fixture = "calcit/type-fail/callback-contravariance-strict.cirru";
    let _strict = StrictTypesReset::enabled();
    injection::inject_platform_apis();
    run_check_only(&load_fixture_entries(fixture)).expect("open fixed and rest callbacks must satisfy FsPath callback slots");
    for (entry, detail) in [
      ("reverse", "`fn(dynamic) -> unit`"),
      ("result", "-> dynamic` data"),
      ("reverse-rest", "`fn(& dynamic) -> unit`"),
      ("rest-for-fixed", "`fn(& type calcit.core/FsPath) -> unit` data"),
    ] {
      let err = run_check_only(&load_fixture_entries_with_entry(fixture, Some(entry)))
        .expect_err(&format!("{entry} must fail strict check-only"));
      assert!(err.contains("E_DYNAMIC_NOMINAL_ARGUMENT"), "{entry}: unexpected error: {err}");
      assert!(err.contains(detail), "{entry} should mention `{detail}`: {err}");
    }

    let entries = load_fixture_entries_with_entry(fixture, Some("arity"));
    let warnings = RefCell::new(vec![]);
    runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default())
      .expect("a wrong callback arity is reported as a diagnostic");
    assert!(
      warnings
        .borrow()
        .iter()
        .any(|warning| warning.code() == Some("E_FN_ARG_TYPE_MISMATCH") && warning.message().contains("fn(dynamic, dynamic)")),
      "open parameters must not excuse a wrong arity: {:?}",
      warnings.borrow()
    );
  });
}

/// #2612: a fixed-arity callable fills a variadic callback slot when it takes every fixed
/// value and each extra parameter accepts the rest element. Element mismatches, too few
/// parameters and a nominal parameter behind a Dynamic rest stay rejected.
#[test]
fn strict_fixed_arity_callbacks_fill_variadic_slots() {
  run_with_large_stack(|| {
    let fixture = "calcit/type-fail/variadic-fixed-arity-strict.cirru";
    let _strict = StrictTypesReset::enabled();
    injection::inject_platform_apis();
    run_check_only(&load_fixture_entries(fixture)).expect("fixed-arity callbacks must satisfy variadic slots");

    let err = run_check_only(&load_fixture_entries_with_entry(fixture, Some("nominal-extra")))
      .expect_err("a FsPath parameter must not take Dynamic rest values");
    assert!(err.contains("E_DYNAMIC_NOMINAL_ARGUMENT"), "unexpected error: {err}");

    for (entry, detail) in [
      ("wrong-element", "fn(:string, :string) -> :string"),
      ("too-few", "fn(:number) -> :number"),
    ] {
      let entries = load_fixture_entries_with_entry(fixture, Some(entry));
      let warnings = RefCell::new(vec![]);
      runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default())
        .expect("a mismatching callback is reported as a diagnostic");
      assert!(
        warnings
          .borrow()
          .iter()
          .any(|warning| warning.code() == Some("E_FN_ARG_TYPE_MISMATCH") && warning.message().contains(detail)),
        "{entry} should be rejected: {:?}",
        warnings.borrow()
      );
    }
  });
}

#[test]
fn strict_family_bounds_admit_named_members_only() {
  run_with_large_stack(|| {
    let fixture = "calcit/type-fail/family-bound-generics.cirru";
    let _strict = StrictTypesReset::enabled();
    injection::inject_platform_apis();
    run_check_only(&load_fixture_entries(fixture)).expect("named enums and structs satisfy family bounds");
    for (entry, family) in [
      ("dynamic", "AnyEnum"),
      ("family", "AnyEnum"),
      ("number", "AnyEnum"),
      ("struct-for-enum", "AnyEnum"),
      ("enum-for-struct", "AnyStruct"),
    ] {
      let entries = load_fixture_entries_with_entry(fixture, Some(entry));
      let warnings = RefCell::new(vec![]);
      let _ = runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default());
      let expected = format!("family bound `{family}`");
      assert!(
        warnings
          .borrow()
          .iter()
          .any(|warning| warning.code() == Some("E_GENERIC_WHERE_BOUND_MISMATCH") && warning.message().contains(&expected)),
        "{entry} must report a family bound mismatch: {:?}",
        warnings.borrow()
      );
    }
  });
}

#[test]
fn strict_type_fail_erased_generic_relation_reports_stable_error_code() {
  run_with_large_stack(|| {
    let fixture = "calcit/type-fail/erased-generic-relation-strict.cirru";
    let _strict = StrictTypesReset::enabled();
    let strict_entries = load_fixture_entries(fixture);
    let err = run_check_only(&strict_entries).expect_err("an open generic binding must not be narrowed by a concrete callback");

    assert!(
      err.contains("E_ERASED_GENERIC_RELATION"),
      "unexpected strict generic-relation error: {err}"
    );
    assert!(err.contains("/compare-open`"), "callee should be explicit: {err}");
    assert!(err.contains("argument 2"), "narrowing argument should be identified: {err}");
    assert!(
      err.contains("passes `fn(:number) -> :number`"),
      "actual type should be rendered: {err}"
    );
    assert!(
      err.contains("required by `fn('T) -> 'T`"),
      "expected type should be rendered: {err}"
    );
    assert!(err.contains("generic relation `'T`"), "generic relation should be named: {err}");
    assert!(err.contains("decode or narrow the value"), "migration should be actionable: {err}");
  });
}

#[test]
fn strict_type_fail_generic_callback_output_keeps_map_value_type() {
  run_with_large_stack(|| {
    let _strict = StrictTypesReset::enabled();
    let entries = load_fixture_entries("calcit/type-fail/generic-callback-map-output-strict.cirru");
    let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);
    runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default())
      .expect("invalid map update should preprocess with a warning");
    let warnings = warnings.borrow();
    assert!(
      warnings
        .iter()
        .any(|warning| warning.code() == Some("E_PROC_ARG_TYPE_MISMATCH") && warning.message().contains("&map:assoc")),
      "generic callback output must retain its value type: {warnings:?}"
    );
  });
}

#[test]
fn strict_explicit_trait_call_rejects_unproven_dispatch_before_runtime() {
  run_with_large_stack(|| {
    let _strict = StrictTypesReset::enabled();
    for (snippet, code) in [
      ("&trait-call calcit.core/Countable :count 1", "E_TRAIT_CALL_IMPL_MISSING"),
      ("&trait-call calcit.core/Countable :unknown $ [] 1", "E_TRAIT_CALL_METHOD_MISSING"),
      ("&trait-call calcit.core/Countable :count ([] 1) 2", "E_TRAIT_CALL_ARITY"),
      ("&trait-call 1 :count $ [] 1", "E_UNPROVEN_TRAIT_CALL"),
    ] {
      let entries = load_snippet_entries(snippet);
      let err = run_check_only(&entries).expect_err("invalid explicit trait call must fail during preprocessing");
      assert!(err.contains(code), "expected {code} for `{snippet}`, got: {err}");
    }
  });
}

#[test]
fn strict_explicit_trait_call_reports_missing_impl_for_nominal_dyn_generic_and_union_receivers() {
  run_with_large_stack(|| {
    let _strict = StrictTypesReset::enabled();
    let cases = [
      (
        "top-level struct parameter without impl",
        r#"ns app.main
deftrait Render
  .render $ Fn Self (-> String)
defstruct Card (:title String)
defn show-card (c)
  hint-fn $ Fn Card (-> String)
  &trait-call Render :render c
defn main! ()
  hint-fn $ Fn (-> Unit)
  let ((_s (show-card (Card :title |hi))))
    , &unit
"#,
        &["app.main/Render", ".render", "Implemented traits:", "calcit.core/Debug"][..],
      ),
      (
        "local struct value without impl",
        r#"ns app.main
deftrait Render
  .render $ Fn Self (-> String)
defstruct Card (:title String)
defn main! ()
  hint-fn $ Fn (-> String)
  let ((c (Card :title |hi)))
    &trait-call Render :render c
"#,
        &["app.main/Render", ".render", "Implemented traits:", "calcit.core/Debug"][..],
      ),
      (
        "top-level enum parameter without impl",
        r#"ns app.main
deftrait Render
  .render $ Fn Self (-> String)
defenum Status (:ok) (:err String)
defn show-status (s)
  hint-fn $ Fn Status (-> String)
  &trait-call Render :render s
defn main! ()
  hint-fn $ Fn (-> Unit)
  let ((_s (show-status (Status :ok))))
    , &unit
"#,
        &["app.main/Render", ".render", "Implemented traits:", "calcit.core/Debug"][..],
      ),
      (
        "DynTrait receiver calling unimplemented trait",
        r#"ns app.main
deftrait TraitA
  .a $ Fn Self (-> String)
deftrait TraitB
  .b $ Fn Self (-> String)
defn call-b (d)
  hint-fn $ Fn (Dyn TraitA) (-> String)
  &trait-call TraitB :b d
defn main! ()
  hint-fn $ Fn (-> Unit)
  , call-b
  , &unit
"#,
        &["app.main/TraitB", ".b", "Implemented traits:", "app.main/TraitA"][..],
      ),
      (
        "bounded generic receiver calling unimplemented trait",
        r#"ns app.main
deftrait TraitA
  .a $ Fn Self (-> String)
deftrait TraitB
  .b $ Fn Self (-> String)
defn call-b (x)
  hint-fn $ Fn T (-> String) (:generics T) (:where $ T TraitA)
  &trait-call TraitB :b x
defn main! ()
  hint-fn $ Fn (-> Unit)
  , call-b
  , &unit
"#,
        &["app.main/TraitB", ".b", "Implemented traits:", "app.main/TraitA"][..],
      ),
      (
        "closed union with member lacking impl",
        r#"ns app.main
defunion TextOrNum String Number
defn count-it (v)
  hint-fn $ Fn TextOrNum (-> Number)
  &trait-call calcit.core/Countable :count v
defn main! ()
  hint-fn $ Fn (-> Unit)
  let ((_n (count-it |hi)))
    , &unit
"#,
        &["calcit.core/Countable", ".count", "Union members without impl:", "number"][..],
      ),
    ];

    for (label, source, expected_fragments) in cases {
      builtins::effects::init_effects_states();
      let mut snap = snapshot::Snapshot::default();
      snap.files.insert(
        "app.main".to_owned(),
        snapshot::create_file_from_snippet(source).expect("app code should parse"),
      );
      let entries = prepare_snapshot_entries(snap);
      let err = run_check_only(&entries).expect_err(&format!("{label} must fail check-only"));
      assert!(
        err.contains("E_TRAIT_CALL_IMPL_MISSING"),
        "{label}: expected E_TRAIT_CALL_IMPL_MISSING, got: {err}"
      );
      assert!(
        !err.contains("E_FN_RETURN_UNPROVEN"),
        "{label}: must not misreport E_FN_RETURN_UNPROVEN, got: {err}"
      );
      for fragment in expected_fragments {
        assert!(
          err.contains(fragment),
          "{label}: expected diagnostic fragment `{fragment}`, got: {err}"
        );
      }
    }
  });
}

#[test]
fn strict_specialized_map_contracts_reject_concrete_callbacks_for_open_payload() {
  run_with_large_stack(|| {
    let main_schema = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
      open_reason: Default::default(),
      cases: Default::default(),
      guard: None,
      runtime_arity: None,
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      arg_types: vec![],
      return_type: Arc::new(CalcitTypeAnnotation::Dynamic),
      fn_kind: SchemaKind::Fn,
      rest_type: None,
      features: Arc::new(HashSet::new()),
    })));
    let _strict = StrictTypesReset::enabled();
    let entries = load_snippet_entries_with_main_schema(
      "let\n    consume $ fn (xs)\n      hint-fn $ Fn (List Dynamic) (-> Dynamic)\n      map xs $ fn (value)\n        hint-fn $ Fn Number (-> Number)\n        + value 1\n  consume $ [] 1",
      Some(main_schema.clone()),
    );
    let error = run_check_only(&entries).expect_err("a Number-only callback must not narrow List<Dynamic> through core map");

    assert!(error.contains("E_ERASED_GENERIC_RELATION"), "unexpected strict map error: {error}");
    assert!(error.contains("calcit.core/map"), "callee should be explicit: {error}");
    assert!(error.contains("argument 2"), "callback position should be explicit: {error}");
    assert!(
      error.contains("fn(:number) -> :number"),
      "actual callback type should be explicit: {error}"
    );
    assert!(
      error.contains("fn(dynamic)"),
      "specialized callback contract should expose the open payload: {error}"
    );
    assert!(
      error.contains("decode or narrow the payload"),
      "migration should be actionable: {error}"
    );

    let option_entries = load_snippet_entries_with_main_schema(
      "let\n    consume $ fn (value)\n      hint-fn $ Fn (Option Dynamic) (-> Dynamic)\n      value .map $ fn (item)\n        hint-fn $ Fn Number (-> Number)\n        + item 1\n  consume $ Option :some 1",
      Some(main_schema),
    );
    let option_error = run_check_only(&option_entries).expect_err("Option<Dynamic>.map must reject a Number-only callback");
    assert!(
      option_error.contains("E_ERASED_GENERIC_RELATION"),
      "unexpected strict Option.map error: {option_error}"
    );
    assert!(option_error.contains("`.map"), "method should be explicit: {option_error}");
    assert!(
      option_error.contains("argument 2"),
      "method callback position should include the receiver: {option_error}"
    );
  });
}

#[test]
fn type_fail_typed_rest_spread_checks_the_list_element_contract() {
  run_with_large_stack(|| {
    let _strict = StrictTypesReset::enabled();
    for (parameters, fixed_types, call, expected, actual) in [
      ("label & values", "String", "accept |prefix & items", "list<string>", "list<number>"),
      ("label tail & values", "String String", "accept 1 & items", ":string", ":number"),
      ("label & values", "String", "accept 1 & items & items", ":string", ":number"),
    ] {
      for named in [false, true] {
        for explicit in [false, true] {
          let call = if explicit {
            call.replacen("accept", "&call-spread accept", 1)
          } else {
            call.to_owned()
          };
          let snippet = if named {
            format!(
              "defn accept ({parameters})\n  hint-fn $ Fn {fixed_types} & String (-> Unit)\n  , &unit\n\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  let\n      items $ [] 1\n    {call}"
            )
          } else {
            format!(
              "let\n    accept $ fn ({parameters})\n      hint-fn $ Fn {fixed_types} & String (-> Unit)\n      , &unit\n    items $ [] 1\n  {call}"
            )
          };
          let entries = load_snippet_entries(&snippet);
          let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);
          runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default())
            .expect("ordinary checking should record the argument mismatch");
          let warnings = warnings.borrow();
          let mismatches = warnings
            .iter()
            .filter(|warning| matches!(warning.code(), Some("E_FN_ARG_TYPE_MISMATCH" | "E_LOCAL_FN_ARG_TYPE_MISMATCH")))
            .collect::<Vec<_>>();
          assert_eq!(mismatches.len(), 1, "a Number spread cannot satisfy rest String: {warnings:?}");
          assert_eq!(mismatches[0].expected(), Some(expected));
          assert_eq!(mismatches[0].actual(), Some(actual));
          assert_eq!(mismatches[0].location().def, entries.init_def);
        }
      }
    }
  });
}

#[test]
fn type_fail_call_arg_fixture_reports_warning_code() {
  run_with_large_stack(|| {
    let fixtures = [
      (
        "calcit/type-fail/schema-call-arg-type-mismatch.cirru",
        "expects type `:number`, but got `:string`",
      ),
      (
        "calcit/type-fail/type-slot-record-call-arg-type-mismatch.cirru",
        "expects type `type-slot(payload)`, but got `:number`",
      ),
    ];

    for (path, expected_msg) in fixtures {
      let entries = load_fixture_entries(path);
      let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);

      runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default())
        .expect("call-arg fixture should preprocess with warnings, not hard errors");

      let warnings = warnings.borrow();
      let matched: Vec<&LocatedWarning> = warnings
        .iter()
        .filter(|warning| warning.code() == Some("E_FN_ARG_TYPE_MISMATCH"))
        .collect();
      assert_eq!(
        matched.len(),
        1,
        "expected exactly one arg-type warning for {path}, got: {warnings:?}"
      );
      let warning = matched[0];
      assert_eq!(warning.code(), Some("E_FN_ARG_TYPE_MISMATCH"));
      assert!(
        warning.message().contains(expected_msg),
        "warning message for {path} was: {}",
        warning.message()
      );
    }
  });
}

#[test]
fn named_callback_schema_rejects_wrong_arguments_and_non_callable_aliases() {
  run_with_large_stack(|| {
    let fn_schema = |args: Vec<Arc<CalcitTypeAnnotation>>, return_type: CalcitTypeAnnotation| {
      Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
        open_reason: Default::default(),
        cases: Default::default(),
        guard: None,
        runtime_arity: None,
        generics: Arc::new(vec![]),
        where_bounds: Arc::new(vec![]),
        arg_types: args,
        return_type: Arc::new(return_type),
        fn_kind: SchemaKind::Fn,
        rest_type: None,
        features: Arc::new(HashSet::new()),
      })))
    };

    for (alias_def, applied_args, expected_message) in [
      (
        "deftype NamedCallback $ Fn String (-> Number)",
        vec![],
        "calling `callback` arg 1 expects type",
      ),
      (
        "deftype NamedCallback (:generics T) $ Fn T (-> T)",
        vec![Arc::new(CalcitTypeAnnotation::String)],
        "calling `callback` arg 1 expects type",
      ),
      ("deftype NamedCallback Number", vec![], "non-function type"),
      ("deftype NamedCallback app.main/NamedCallback", vec![], "non-function type"),
    ] {
      builtins::effects::init_effects_states();
      let mut snapshot = snapshot::Snapshot::default();
      let generic_case = !applied_args.is_empty();
      let snippet = if generic_case {
        format!(
          "{alias_def}\n\ndefn invoke (callback) (callback 42)\n\ndefn main! () $ invoke $ fn (text) text\n\ndefn reload! () &unit"
        )
      } else {
        format!(
          "{alias_def}\n\ndefn invoke (callback) (callback 42)\n\ndefn main! () $ invoke $ fn (text) $ count text\n\ndefn reload! () &unit"
        )
      };
      let mut file = snapshot::create_file_from_snippet(&snippet).expect("named callback snippet should parse");
      file.defs.get_mut("invoke").expect("callback definition").schema = fn_schema(
        vec![Arc::new(CalcitTypeAnnotation::TypeRef(
          Arc::from("app.main/NamedCallback"),
          Arc::new(applied_args.clone()),
        ))],
        if generic_case {
          CalcitTypeAnnotation::String
        } else {
          CalcitTypeAnnotation::Number
        },
      );
      file.defs.get_mut("main!").expect("main definition").schema = fn_schema(
        vec![],
        if generic_case {
          CalcitTypeAnnotation::String
        } else {
          CalcitTypeAnnotation::Number
        },
      );
      file.defs.get_mut("reload!").expect("reload definition").schema = fn_schema(vec![], CalcitTypeAnnotation::Unit);
      snapshot.files.insert("app.main".to_owned(), file);
      let entries = prepare_snapshot_entries(snapshot);
      if !applied_args.is_empty() {
        let applied = CalcitTypeAnnotation::TypeRef(Arc::from("app.main/NamedCallback"), Arc::new(applied_args));
        let resolved = applied.resolve_to_fn().expect("applied generic callback should resolve");
        assert_eq!(resolved.arg_types, vec![Arc::new(CalcitTypeAnnotation::String)]);
        assert_eq!(resolved.return_type, Arc::new(CalcitTypeAnnotation::String));
        assert!(resolved.generics.is_empty());
      }
      let _strict = StrictTypesReset::enabled();
      let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);
      runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default())
        .expect("named callback fixture should preprocess with diagnostics");
      let warnings = warnings.borrow();
      assert!(
        warnings.iter().any(|warning| warning.message().contains(expected_message)),
        "expected {expected_message} among diagnostics: {warnings:?}"
      );
    }
  });
}

#[test]
fn schema_alias_definitions_must_inhabit_their_schema_for_all_defs_checks() {
  run_with_large_stack(|| {
    let fn_schema = |args: Vec<Arc<CalcitTypeAnnotation>>, return_type: CalcitTypeAnnotation| {
      Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
        open_reason: Default::default(),
        cases: Default::default(),
        guard: None,
        runtime_arity: None,
        generics: Arc::new(vec![]),
        where_bounds: Arc::new(vec![]),
        arg_types: args,
        return_type: Arc::new(return_type),
        fn_kind: SchemaKind::Fn,
        rest_type: None,
        features: Arc::new(HashSet::new()),
      })))
    };
    let alias_ref = |name: &str| {
      Arc::new(CalcitTypeAnnotation::TypeRef(
        Arc::from(format!("app.main/{name}")),
        Arc::new(vec![]),
      ))
    };
    // Value definitions must inhabit their declared schema under `--all-defs`,
    // while `deftype` declares type aliases without value-alias escapes.
    for (callback_def, items_def, accepted) in [
      ("defn NamedCallback (text) (count text)", "def Items $ [] 1 2", true),
      ("def NamedCallback &unit", "def Items $ [] 1 2", false),
      ("defn NamedCallback (text) (count text)", "def Items &unit", false),
    ] {
      let snippet = format!("{callback_def}\n\n{items_def}\n\ndefn main! () 1\n\ndefn reload! () &unit");
      let mut snapshot = snapshot::Snapshot::default();
      builtins::effects::init_effects_states();
      let mut file = snapshot::create_file_from_snippet(&snippet).expect("alias snippet should parse");
      file.defs.get_mut("NamedCallback").expect("callback def").schema =
        fn_schema(vec![Arc::new(CalcitTypeAnnotation::String)], CalcitTypeAnnotation::Number);
      file.defs.get_mut("Items").expect("list def").schema =
        Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Number)));
      file.defs.get_mut("main!").expect("main").schema = fn_schema(vec![], CalcitTypeAnnotation::Number);
      file.defs.get_mut("reload!").expect("reload").schema = fn_schema(vec![], CalcitTypeAnnotation::Unit);
      snapshot.files.insert("app.main".to_owned(), file);
      let entries = prepare_snapshot_entries(snapshot);
      let _strict = StrictTypesReset::enabled();
      let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);
      runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default())
        .expect("entry-reachable value calls should pass");
      let failures: Vec<String> = ["NamedCallback", "Items"]
        .into_iter()
        .filter_map(|def| {
          runner::preprocess::ensure_ns_def_compiled("app.main", def, &warnings, &CallStackList::default())
            .err()
            .map(|err| format!("{def}: [{}] {}", err.code.as_deref().unwrap_or(""), err.msg))
        })
        .collect();
      if accepted {
        assert!(
          failures.is_empty(),
          "inhabited definitions should pass all-defs checks: {failures:?}"
        );
      } else {
        assert_eq!(failures.len(), 1, "only the placeholder definition should fail: {failures:?}");
        assert!(
          failures[0].contains("E_SCHEMA_DEF_MISMATCH") && failures[0].contains("replace the `&unit` placeholder"),
          "placeholder definition should report a guided schema mismatch: {failures:?}"
        );
      }
    }

    // Referencing a value definition as a type alias in another schema (including `:cases`)
    // is rejected with E_VALUE_TYPE_ALIAS, whereas `deftype` passes cleanly.
    for (alias_decl, should_pass) in [
      ("deftype NamedCallback $ Fn String (-> Number)", true),
      ("defn NamedCallback (text) (count text)", false),
    ] {
      let snippet = format!(
        "{alias_decl}\n\ndefn invoke (callback text) (callback text)\n\ndefn main! () $ invoke (fn (t) (count t)) |abc\n\ndefn reload! () &unit"
      );
      let mut snapshot = snapshot::Snapshot::default();
      builtins::effects::init_effects_states();
      let mut file = snapshot::create_file_from_snippet(&snippet).expect("alias usage snippet should parse");
      if !should_pass {
        file.defs.get_mut("NamedCallback").expect("callback alias").schema =
          fn_schema(vec![Arc::new(CalcitTypeAnnotation::String)], CalcitTypeAnnotation::Number);
      }
      file.defs.get_mut("invoke").expect("invoke").schema = fn_schema(
        vec![alias_ref("NamedCallback"), Arc::new(CalcitTypeAnnotation::String)],
        CalcitTypeAnnotation::Number,
      );
      file.defs.get_mut("main!").expect("main").schema = fn_schema(vec![], CalcitTypeAnnotation::Number);
      file.defs.get_mut("reload!").expect("reload").schema = fn_schema(vec![], CalcitTypeAnnotation::Unit);
      snapshot.files.insert("app.main".to_owned(), file);
      let _entries = prepare_snapshot_entries(snapshot);
      let _strict = StrictTypesReset::enabled();
      let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);
      let result = runner::preprocess::ensure_ns_def_compiled("app.main", "invoke", &warnings, &CallStackList::default());
      if should_pass {
        result.expect("deftype alias should compile cleanly");
        assert!(warnings.borrow().is_empty(), "{:?}", warnings.borrow());
      } else {
        let err = result.expect_err("value-style alias must be rejected");
        assert_eq!(err.code.as_deref(), Some("E_VALUE_TYPE_ALIAS"), "{err:?}");
      }
    }

    for (alias_decl, should_pass) in [("deftype Legacy Number", true), ("def Legacy 0", false)] {
      let snippet = format!("{alias_decl}\n\ndefn overloaded (x) 1\n\ndefn main! () (overloaded 1)\n\ndefn reload! () &unit");
      let mut snapshot = snapshot::Snapshot::default();
      builtins::effects::init_effects_states();
      let mut file = snapshot::create_file_from_snippet(&snippet).expect("cases alias snippet should parse");
      if !should_pass {
        file.defs.get_mut("Legacy").expect("Legacy").schema = Arc::new(CalcitTypeAnnotation::Number);
      }
      let base_case = CalcitFnTypeAnnotation {
        open_reason: Default::default(),
        cases: Default::default(),
        guard: None,
        runtime_arity: None,
        generics: Arc::new(vec![]),
        where_bounds: Arc::new(vec![]),
        arg_types: vec![Arc::new(CalcitTypeAnnotation::Dynamic)],
        return_type: Arc::new(CalcitTypeAnnotation::Number),
        fn_kind: SchemaKind::Fn,
        rest_type: None,
        features: Arc::new(HashSet::new()),
      };
      let case_sig = CalcitFnTypeAnnotation {
        arg_types: vec![alias_ref("Legacy")],
        ..base_case.clone()
      };
      file.defs.get_mut("overloaded").expect("overloaded").schema =
        Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
          cases: Arc::new(vec![Arc::new(case_sig)]),
          ..base_case
        })));
      file.defs.get_mut("main!").expect("main").schema = fn_schema(vec![], CalcitTypeAnnotation::Number);
      file.defs.get_mut("reload!").expect("reload").schema = fn_schema(vec![], CalcitTypeAnnotation::Unit);
      snapshot.files.insert("app.main".to_owned(), file);
      let _entries = prepare_snapshot_entries(snapshot);
      let _strict = StrictTypesReset::enabled();
      let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);
      let result = runner::preprocess::ensure_ns_def_compiled("app.main", "overloaded", &warnings, &CallStackList::default());
      if should_pass {
        result.expect("deftype inside :cases must compile cleanly");
        assert!(warnings.borrow().is_empty(), "{:?}", warnings.borrow());
      } else {
        let err = result.expect_err("value-style alias inside :cases must be rejected");
        assert_eq!(err.code.as_deref(), Some("E_VALUE_TYPE_ALIAS"), "{err:?}");
      }
    }

    // Bare family `AnyStruct` value-style aliases are rejected just like `AnyEnum` (#2762),
    // while nominal struct re-exports (`def PointAlias Point`) continue to pass.
    for (family_name, should_pass) in [("AnyStruct", false), ("AnyEnum", false)] {
      let snippet = "defstruct Wrapper (:value Number)\n\ndef Old $ Wrapper :value 1\n\ndefn consume (x) 1\n\ndefn main! () (consume $ Wrapper :value 1)\n\ndefn reload! () &unit";
      let mut snapshot = snapshot::Snapshot::default();
      builtins::effects::init_effects_states();
      let mut file = snapshot::create_file_from_snippet(snippet).expect("family alias snippet should parse");
      file.defs.get_mut("Old").expect("Old").schema =
        snapshot::parse_schema_annotation_for_write(&cirru_parser::Cirru::Leaf(Arc::from(family_name)))
          .expect("open family schema should parse");
      file.defs.get_mut("consume").expect("consume").schema = fn_schema(vec![alias_ref("Old")], CalcitTypeAnnotation::Number);
      file.defs.get_mut("main!").expect("main").schema = fn_schema(vec![], CalcitTypeAnnotation::Number);
      file.defs.get_mut("reload!").expect("reload").schema = fn_schema(vec![], CalcitTypeAnnotation::Unit);
      snapshot.files.insert("app.main".to_owned(), file);
      let _entries = prepare_snapshot_entries(snapshot);
      let _strict = StrictTypesReset::enabled();
      let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);
      let result = runner::preprocess::ensure_ns_def_compiled("app.main", "consume", &warnings, &CallStackList::default());
      if !should_pass {
        let err = result.expect_err(&format!("value-style {family_name} alias must be rejected"));
        assert_eq!(err.code.as_deref(), Some("E_VALUE_TYPE_ALIAS"), "{err:?}");
        assert!(err.msg.contains(family_name), "{err:?}");
      }
    }

    let nominal_reexport_snippet = "defstruct Point (:x Number) (:y Number)\n\ndef PointAlias Point\n\ndefn read-x (p) 1\n\ndefn main! () (read-x $ Point :x 1 :y 2)\n\ndefn reload! () &unit";
    let mut snapshot = snapshot::Snapshot::default();
    builtins::effects::init_effects_states();
    let mut file = snapshot::create_file_from_snippet(nominal_reexport_snippet).expect("nominal re-export snippet should parse");
    file.defs.get_mut("read-x").expect("read-x").schema = fn_schema(vec![alias_ref("PointAlias")], CalcitTypeAnnotation::Number);
    file.defs.get_mut("main!").expect("main").schema = fn_schema(vec![], CalcitTypeAnnotation::Number);
    file.defs.get_mut("reload!").expect("reload").schema = fn_schema(vec![], CalcitTypeAnnotation::Unit);
    snapshot.files.insert("app.main".to_owned(), file);
    let _entries = prepare_snapshot_entries(snapshot);
    let _strict = StrictTypesReset::enabled();
    let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);
    runner::preprocess::ensure_ns_def_compiled("app.main", "read-x", &warnings, &CallStackList::default())
      .expect("nominal struct re-export must still pass");
  });
}

#[test]
fn mixed_public_equality_reports_guided_type_mismatches() {
  run_with_large_stack(|| {
    let entries = load_snippet_entries("do\n  = 1 |one\n  = 1 1 |one\n  not= 1 |one\n  /= 1 |one");
    let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);

    runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default())
      .expect("mixed public equality should preprocess with migration warnings, not hard errors");

    let warnings = warnings.borrow();
    let equality_warnings = warnings
      .iter()
      .filter(|warning| {
        warning.code() == Some("E_FN_ARG_TYPE_MISMATCH")
          && ["calcit.core/=`", "calcit.core/not=`", "calcit.core//=`"]
            .iter()
            .any(|operation| warning.message().contains(operation))
      })
      .collect::<Vec<_>>();
    assert_eq!(
      equality_warnings.len(),
      4,
      "expected fixed and variadic equality warnings: {warnings:?}"
    );
    assert!(
      equality_warnings.iter().all(|warning| {
        warning
          .message()
          .contains("public equality now requires operands of one static type")
          && warning.message().contains("narrow Dynamic/FFI values")
          && warning.message().contains("type predicate")
          && warning.message().contains("pattern-match nominal values")
      }),
      "every equality mismatch should carry migration guidance: {equality_warnings:?}"
    );
  });
}
