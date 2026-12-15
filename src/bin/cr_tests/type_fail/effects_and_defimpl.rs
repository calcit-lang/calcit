use super::super::*;
use super::*;

/// Effect boundaries (#2710): undeclared `:state` / `:io` follow the entry
/// policy, propagate through calls and references, and leave local Refs,
/// assertion failure output, featured lambdas and `dbg` alone.
#[test]
fn effect_features_follow_entry_policy() {
  run_with_large_stack(|| {
    let path = "calcit/type-fail/effect-features.cirru";
    let ns = "type-fail-effect-features.main";
    let expected = [
      ("read-store", "STATE_FEATURE"),
      ("calls-log", "IO_FEATURE"),
      ("passes-log", "IO_FEATURE"),
      ("call-cb", "IO_FEATURE"),
      ("reads-env", "IO_FEATURE"),
      ("uses-dbg", "DBG_IN_ENTRY"),
      ("calls-inline-io", "IO_FEATURE"),
      ("shadow-ref", "STATE_FEATURE"),
      ("passes-inline-io", "IO_FEATURE"),
      ("passes-local-io", "IO_FEATURE"),
      ("passes-sort-by-io", "IO_FEATURE"),
      ("passes-user-pass", "IO_FEATURE"),
    ];
    let collect_with = |policies: HashMap<String, snapshot::FeaturePolicy>| {
      let entries = load_fixture_entries(path);
      program::configure_entry_feature_policy(&policies);
      let _ = runner::preprocess::take_advisories();
      let warnings = RefCell::new(vec![]);
      let result =
        runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default());
      let advisories = runner::preprocess::take_advisories();
      program::configure_entry_feature_policy(&HashMap::new());
      result.expect("effect diagnostics are advisories, not compile errors");
      let mut found = advisories
        .iter()
        .filter_map(|advisory| {
          let code = advisory.code()?;
          let kind = code.strip_prefix("W_").or_else(|| code.strip_prefix("E_"))?;
          let kind = kind.strip_suffix("_REQUIRED").unwrap_or(kind);
          matches!(kind, "STATE_FEATURE" | "IO_FEATURE" | "DBG_IN_ENTRY").then(|| {
            let def = advisory.message().split_whitespace().nth(1).unwrap_or_default().to_owned();
            (def, code.to_owned(), runner::preprocess::is_blocking_advisory(advisory))
          })
        })
        .collect::<Vec<_>>();
      found.sort();
      found
    };
    let collect = |policy: snapshot::FeaturePolicy| {
      collect_with(HashMap::from([
        ("state".to_owned(), policy),
        ("io".to_owned(), policy),
        ("dbg".to_owned(), policy),
      ]))
    };

    for (policy, prefix, blocking) in [
      (snapshot::FeaturePolicy::Warn, "W_", false),
      (snapshot::FeaturePolicy::Error, "E_", true),
    ] {
      let found = collect(policy);
      let mut wanted = expected
        .iter()
        .map(|(def, kind)| {
          let suffix = if *kind == "DBG_IN_ENTRY" { "" } else { "_REQUIRED" };
          (format!("{ns}/{def}"), format!("{prefix}{kind}{suffix}"), blocking)
        })
        .collect::<Vec<_>>();
      wanted.sort();
      assert_eq!(found, wanted, "effect diagnostics under {policy:?}");
    }

    assert!(collect(snapshot::FeaturePolicy::Allow).is_empty(), ":allow reports nothing");

    // Without `:feature-policy`, `:state` / `:io` fail the check (#2726) and
    // `dbg` stays allowed.
    let mut wanted = expected
      .iter()
      .filter(|(_, kind)| *kind != "DBG_IN_ENTRY")
      .map(|(def, kind)| (format!("{ns}/{def}"), format!("E_{kind}_REQUIRED"), true))
      .collect::<Vec<_>>();
    wanted.sort();
    assert_eq!(collect_with(HashMap::new()), wanted, "effect diagnostics without an entry policy");
  });
}

#[test]
fn effect_features_track_aliases_spread_and_trait_methods() {
  run_with_large_stack(|| {
    injection::inject_platform_apis();
    let _strict = StrictTypesReset::enabled();
    builtins::effects::init_effects_states();
    let snippet = r#"defref *counter 0

deftrait Store
  .save! $ Fn Self (-> Unit) (:features :io)

deftrait InlineStore
  .persist! $ Fn Self (-> Unit) (:features :io)

deftrait Foldable
  .each-item $ Fn Self (Fn Number (-> Unit) (:features :pass)) (-> Unit)

deftrait CustomDeref
  .deref $ Fn Self (-> Number)

deftype IoCallback (Fn Number (-> Unit) (:features :io))

deftype PureCallback (Fn Number (-> Unit))

defstruct Disk (:id Number) (:impls Store InlineStore Foldable)

defstruct Box (:v Number) (:impls CustomDeref)

defenum Choice
  :pure $ Fn Number (-> Unit)

defn save-disk (d)
  println d

defimpl Disk Store
  .save! save-disk

defimpl Disk InlineStore
  .persist! $ fn (d) (println d)

defimpl Disk Foldable
  .each-item $ fn (d cb)
    hint-fn $ Fn Disk (Fn Number (-> Unit) (:features :pass)) (-> Unit)
    cb 1

defimpl Box CustomDeref
  .deref $ fn (b) (:v b)

defn log-line (x) (println x)

defn pure-now (x) &unit

defn alias-hof (xs)
  let ((run each))
    run xs $ fn (y)
      hint-fn $ Fn Number (-> Unit) (:features :io)
      println y

defn sort-shadow-alias (xs)
  let
      run &list:sort-by
      run run
    run xs $ fn (y)
      hint-fn $ Fn Number (-> Number) (:features :io)
      println y
      , y

defn alias-param-call (cb)
  cb 1

defn alias-param-pass (xs cb)
  each xs cb

defn alias-pure-pass (xs cb)
  each xs cb

defn make-logger ()
  fn (y)
    hint-fn $ Fn Number (-> Unit) (:features :io)
    println y

defn make-pure-cb ()
  fn (y) &unit

defn call-ret-pass-direct (xs)
  each xs $ make-logger

defn call-ret-pass-if (flag xs)
  each xs $ if flag (make-logger) pure-now

defn call-ret-pass-pure (xs)
  each xs $ make-pure-cb

defn param-pass-hof (xs runner)
  runner xs $ fn (y)
    hint-fn $ Fn Number (-> Unit) (:features :io)
    println y

defn inline-pass-lambda ()
  (fn (cb) (hint-fn $ Fn (Fn Number (-> Unit) (:features :pass)) (-> Unit)) (cb 1))
    fn (y)
      hint-fn $ Fn Number (-> Unit) (:features :io)
      println y

defn compound-if-pass-cb (flag xs)
  each xs $ if flag
    fn (y)
      hint-fn $ Fn Number (-> Unit) (:features :io)
      println y
    fn (y) &unit

defn compound-let-pass-cb (xs)
  each xs $ let
      cb $ fn (y)
        hint-fn $ Fn Number (-> Unit) (:features :io)
        println y
    , cb

defn spread-local-call (cb xs)
  cb & xs

defn trait-where-io (s)
  .save! s

defn impl-inline-io (d)
  &trait-call InlineStore :persist! d

defn impl-method-inline-io (d)
  .persist! d

defn impl-method-inline-pass (d)
  .each-item d $ fn (n)
    hint-fn $ Fn Number (-> Unit) (:features :io)
    println n

defn explicit-trait-call-io (d)
  &trait-call Store :save! d

defn trait-where-pass (c)
  .each-item c $ fn (n)
    hint-fn $ Fn Number (-> Unit) (:features :io)
    println n

defn deref-global-method ()
  .deref *counter

defn deref-local-method ()
  let ((r (ref 1)))
    .deref r

defn deref-custom-method (b)
  .deref b

defn match-shadow-pure (cb c)
  match c
    (:pure cb) (cb 1)

defn main! ()
  alias-hof $ [] 1
  sort-shadow-alias $ [] 1
  alias-param-call log-line
  alias-param-pass ([] 1) log-line
  alias-pure-pass ([] 1) pure-now
  call-ret-pass-direct $ [] 1
  call-ret-pass-if true $ [] 1
  call-ret-pass-pure $ [] 1
  param-pass-hof ([] 1) each
  inline-pass-lambda
  compound-if-pass-cb true $ [] 1
  compound-let-pass-cb $ [] 1
  spread-local-call log-line $ [] 1
  trait-where-io $ Disk :id 1
  impl-inline-io $ Disk :id 2
  impl-method-inline-io $ Disk :id 4
  impl-method-inline-pass $ Disk :id 5
  explicit-trait-call-io $ Disk :id 3
  deref-global-method
  deref-local-method
  deref-custom-method $ Box :v 1
  match-shadow-pure log-line $ Choice :pure pure-now
  , &unit
"#;
    let mut snapshot = snapshot::Snapshot::default();
    let mut file = snapshot::create_file_from_snippet(snippet).expect("effect tracking fixture should parse");
    let schemas = [
      ("save-disk", "Fn Disk (-> Unit) (:features :io)"),
      ("log-line", "Fn Number (-> Unit) (:features :io)"),
      ("pure-now", "Fn Number (-> Unit)"),
      ("alias-hof", "Fn (List Number) (-> Unit)"),
      ("sort-shadow-alias", "Fn (List Number) (-> (List Number))"),
      ("alias-param-call", "Fn IoCallback (-> Unit)"),
      ("alias-param-pass", "Fn (List Number) IoCallback (-> Unit)"),
      ("alias-pure-pass", "Fn (List Number) PureCallback (-> Unit)"),
      ("make-logger", "Fn (-> (Fn Number (-> Unit) (:features :io)))"),
      ("make-pure-cb", "Fn (-> (Fn Number (-> Unit)))"),
      ("call-ret-pass-direct", "Fn (List Number) (-> Unit)"),
      ("call-ret-pass-if", "Fn Bool (List Number) (-> Unit)"),
      ("call-ret-pass-pure", "Fn (List Number) (-> Unit)"),
      (
        "param-pass-hof",
        "Fn (List Number) (Fn (List Number) (Fn Number (-> Unit) (:features :pass)) (-> Unit)) (-> Unit)",
      ),
      ("inline-pass-lambda", "Fn (-> Unit)"),
      ("compound-if-pass-cb", "Fn Bool (List Number) (-> Unit)"),
      ("compound-let-pass-cb", "Fn (List Number) (-> Unit)"),
      (
        "spread-local-call",
        "Fn (Fn (Variadic Number) (-> Unit) (:features :io)) (List Number) (-> Unit)",
      ),
      ("trait-where-io", "Fn T (-> Unit) (:generics T) (:where (T Store))"),
      ("impl-inline-io", "Fn Disk (-> Unit)"),
      ("impl-method-inline-io", "Fn Disk (-> Unit)"),
      ("impl-method-inline-pass", "Fn Disk (-> Unit)"),
      ("explicit-trait-call-io", "Fn Disk (-> Unit)"),
      ("trait-where-pass", "Fn T (-> Unit) (:generics T) (:where (T Foldable))"),
      ("deref-global-method", "Fn (-> Number)"),
      ("deref-local-method", "Fn (-> Number)"),
      ("deref-custom-method", "Fn Box (-> Number)"),
      ("match-shadow-pure", "Fn (Fn Number (-> Unit) (:features :io)) Choice (-> Unit)"),
      ("main!", "Fn (-> Unit) (:features :io :state)"),
    ];
    for (name, schema_src) in schemas {
      let schema = cirru_parser::parse(schema_src)
        .unwrap_or_else(|e| panic!("parse schema for {name}: {e}"))
        .remove(0);
      file.defs.get_mut(name).unwrap_or_else(|| panic!("missing def {name}")).schema =
        snapshot::parse_schema_annotation_for_write(&schema).unwrap_or_else(|e| panic!("parse annotation for {name}: {e}"));
    }
    snapshot.files.insert("app.main".to_owned(), file);
    let entries = prepare_snapshot_entries(snapshot);

    program::configure_entry_feature_policy(&HashMap::from([
      ("state".to_owned(), snapshot::FeaturePolicy::Error),
      ("io".to_owned(), snapshot::FeaturePolicy::Error),
      ("dbg".to_owned(), snapshot::FeaturePolicy::Error),
    ]));
    let _ = runner::preprocess::take_advisories();
    let warnings = RefCell::new(vec![]);
    let targets = [
      "main!",
      "alias-hof",
      "sort-shadow-alias",
      "alias-param-call",
      "alias-param-pass",
      "alias-pure-pass",
      "call-ret-pass-direct",
      "call-ret-pass-if",
      "call-ret-pass-pure",
      "param-pass-hof",
      "inline-pass-lambda",
      "compound-if-pass-cb",
      "compound-let-pass-cb",
      "spread-local-call",
      "trait-where-io",
      "impl-inline-io",
      "impl-method-inline-io",
      "impl-method-inline-pass",
      "explicit-trait-call-io",
      "trait-where-pass",
      "deref-global-method",
      "deref-local-method",
      "deref-custom-method",
      "match-shadow-pure",
    ];
    for target in targets {
      runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, target, &warnings, &CallStackList::default())
        .unwrap_or_else(|err| panic!("preprocess failed for {target}: {err}"));
    }
    let advisories = runner::preprocess::take_advisories();
    program::configure_entry_feature_policy(&HashMap::new());

    let mut found = advisories
      .iter()
      .filter_map(|advisory| {
        let code = advisory.code()?;
        matches!(code, "E_STATE_FEATURE_REQUIRED" | "E_IO_FEATURE_REQUIRED").then(|| {
          let def = advisory.message().split_whitespace().nth(1).unwrap_or_default().to_owned();
          (def, code.to_owned())
        })
      })
      .collect::<Vec<_>>();
    found.sort();

    let mut wanted = vec![
      ("app.main/alias-hof".to_owned(), "E_IO_FEATURE_REQUIRED".to_owned()),
      ("app.main/sort-shadow-alias".to_owned(), "E_IO_FEATURE_REQUIRED".to_owned()),
      ("app.main/alias-param-call".to_owned(), "E_IO_FEATURE_REQUIRED".to_owned()),
      ("app.main/alias-param-pass".to_owned(), "E_IO_FEATURE_REQUIRED".to_owned()),
      ("app.main/call-ret-pass-direct".to_owned(), "E_IO_FEATURE_REQUIRED".to_owned()),
      ("app.main/call-ret-pass-if".to_owned(), "E_IO_FEATURE_REQUIRED".to_owned()),
      ("app.main/param-pass-hof".to_owned(), "E_IO_FEATURE_REQUIRED".to_owned()),
      ("app.main/inline-pass-lambda".to_owned(), "E_IO_FEATURE_REQUIRED".to_owned()),
      ("app.main/compound-if-pass-cb".to_owned(), "E_IO_FEATURE_REQUIRED".to_owned()),
      ("app.main/compound-let-pass-cb".to_owned(), "E_IO_FEATURE_REQUIRED".to_owned()),
      ("app.main/spread-local-call".to_owned(), "E_IO_FEATURE_REQUIRED".to_owned()),
      ("app.main/trait-where-io".to_owned(), "E_IO_FEATURE_REQUIRED".to_owned()),
      ("app.main/impl-inline-io".to_owned(), "E_IO_FEATURE_REQUIRED".to_owned()),
      ("app.main/impl-method-inline-io".to_owned(), "E_IO_FEATURE_REQUIRED".to_owned()),
      ("app.main/impl-method-inline-pass".to_owned(), "E_IO_FEATURE_REQUIRED".to_owned()),
      ("app.main/explicit-trait-call-io".to_owned(), "E_IO_FEATURE_REQUIRED".to_owned()),
      ("app.main/trait-where-pass".to_owned(), "E_IO_FEATURE_REQUIRED".to_owned()),
      ("app.main/deref-global-method".to_owned(), "E_STATE_FEATURE_REQUIRED".to_owned()),
    ];
    wanted.sort();
    assert_eq!(
      found, wanted,
      "all aliased/spread/trait/method effect edges should match: {warnings:?}"
    );
  });
}

#[test]
fn effect_features_track_computed_callees() {
  run_with_large_stack(|| {
    injection::inject_platform_apis();
    let snippet = r#"defn make-logger ()
  fn (x)
    hint-fn $ Fn Number (-> Unit) (:features :io)
    println x
defn make-logger-factory ()
  , make-logger
defn make-hof ()
  fn (cb) (cb 1)
defn computed-call-io ()
  (make-logger) 1
defn computed-nested-io ()
  ((make-logger-factory)) 1
defn computed-spread-io ()
  let ((args ([] 1)))
    (make-logger) & args
defn computed-hof-io ()
  (make-hof) (fn (x) (hint-fn $ Fn Number (-> Unit) (:features :io)) (println x))
defn computed-hof-pure ()
  (make-hof) (fn (x) (do x &unit))
defn main! ()
  computed-call-io
  computed-nested-io
  computed-spread-io
  computed-hof-io
  computed-hof-pure
  , &unit"#;

    builtins::effects::init_effects_states();
    let mut snapshot = snapshot::Snapshot::default();
    let mut file = snapshot::create_file_from_snippet(snippet).expect("test snippet should parse");
    for (name, schema_src) in [
      ("make-logger", "Fn (-> (Fn Number (-> Unit) (:features :io)))"),
      ("make-logger-factory", "Fn (-> (Fn (-> (Fn Number (-> Unit) (:features :io)))))"),
      ("make-hof", "Fn (-> (Fn (Fn Number (-> Unit) (:features :pass)) (-> Unit)))"),
      ("computed-call-io", "Fn (-> Unit)"),
      ("computed-nested-io", "Fn (-> Unit)"),
      ("computed-spread-io", "Fn (-> Unit)"),
      ("computed-hof-io", "Fn (-> Unit)"),
      ("computed-hof-pure", "Fn (-> Unit)"),
      ("main!", "Fn (-> Unit) (:features :io)"),
    ] {
      let schema = cirru_parser::parse(schema_src)
        .unwrap_or_else(|e| panic!("parse schema for {name}: {e}"))
        .remove(0);
      file.defs.get_mut(name).unwrap_or_else(|| panic!("missing def {name}")).schema =
        snapshot::parse_schema_annotation_for_write(&schema).unwrap_or_else(|e| panic!("parse annotation for {name}: {e}"));
    }
    snapshot.files.insert("app.main".to_owned(), file);
    let entries = prepare_snapshot_entries(snapshot);

    program::configure_entry_feature_policy(&HashMap::from([
      ("state".to_owned(), snapshot::FeaturePolicy::Error),
      ("io".to_owned(), snapshot::FeaturePolicy::Error),
      ("dbg".to_owned(), snapshot::FeaturePolicy::Error),
    ]));
    let _ = runner::preprocess::take_advisories();
    let warnings = RefCell::new(vec![]);
    for target in [
      "computed-call-io",
      "computed-nested-io",
      "computed-spread-io",
      "computed-hof-io",
      "computed-hof-pure",
    ] {
      runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, target, &warnings, &CallStackList::default())
        .unwrap_or_else(|err| panic!("preprocess failed for {target}: {err}"));
    }
    let advisories = runner::preprocess::take_advisories();
    program::configure_entry_feature_policy(&HashMap::new());

    let mut found = advisories
      .iter()
      .filter_map(|advisory| {
        let code = advisory.code()?;
        matches!(code, "E_STATE_FEATURE_REQUIRED" | "E_IO_FEATURE_REQUIRED").then(|| {
          let def = advisory.message().split_whitespace().nth(1).unwrap_or_default().to_owned();
          (def, code.to_owned())
        })
      })
      .collect::<Vec<_>>();
    found.sort();

    let mut wanted = vec![
      ("app.main/computed-call-io".to_owned(), "E_IO_FEATURE_REQUIRED".to_owned()),
      ("app.main/computed-nested-io".to_owned(), "E_IO_FEATURE_REQUIRED".to_owned()),
      ("app.main/computed-spread-io".to_owned(), "E_IO_FEATURE_REQUIRED".to_owned()),
      ("app.main/computed-hof-io".to_owned(), "E_IO_FEATURE_REQUIRED".to_owned()),
    ];
    wanted.sort();
    assert_eq!(
      found, wanted,
      "computed callees should charge returned and :pass callback effects: {warnings:?}"
    );
  });
}

/// A `deftype` alias applied to the wrong number of type arguments fails
/// with `E_TYPE_ALIAS_ARITY`; a value that breaks the aliased shape is an
/// ordinary argument mismatch (#2725).
#[test]
fn strict_type_fail_deftype_alias_checks_arity_and_shape() {
  run_with_large_stack(|| {
    let _strict = StrictTypesReset::enabled();
    let entries = load_fixture_entries("calcit/type-fail/deftype-arity.cirru");
    let err = run_check_only(&entries).expect_err("deftype arity");
    assert!(err.contains("E_TYPE_ALIAS_ARITY"), "{err}");
    assert!(err.contains("`(Pair A B)`"), "{err}");

    let entries = load_fixture_entries("calcit/type-fail/deftype-shape-mismatch.cirru");
    run_check_only(&entries).expect_err("a two-slot alias rejects a String slot");
  });
}

#[test]
fn strict_type_fail_deftrait_self_receiver_and_self_reference() {
  run_with_large_stack(|| {
    let _strict = StrictTypesReset::enabled();
    let entries = load_fixture_entries("calcit/type-fail/trait-self-receiver.cirru");
    let err = run_check_only(&entries).expect_err("a Self trait method must take Self first");
    assert!(err.contains("E_TRAIT_SELF_RECEIVER"), "{err}");
    assert!(err.contains("`.make`"), "{err}");

    let entries = load_fixture_entries("calcit/type-fail/trait-names-itself.cirru");
    let err = run_check_only(&entries).expect_err("a trait signature cannot name the trait itself");
    assert!(err.contains("E_TRAIT_AS_TYPE"), "{err}");
    assert!(err.contains("write `Self`"), "{err}");
  });
}

#[test]
fn strict_type_fail_defimpl_infers_self_and_rejects_mismatch() {
  run_with_large_stack(|| {
    let _strict = StrictTypesReset::enabled();
    let entries = load_fixture_entries("calcit/type-fail/defimpl-self-mismatch.cirru");
    let warnings = RefCell::new(vec![]);
    runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default())
      .expect("defimpl return mismatch should report a warning diagnostic");
    assert!(
      warnings.borrow().iter().any(|warning| {
        warning.code() == Some("E_FN_RETURN_TYPE_MISMATCH")
          && warning
            .message()
            .contains("declares return type `:number`, but body returns `:string`")
      }),
      "expected E_FN_RETURN_TYPE_MISMATCH for defimpl inline lambda return mismatch, got: {:?}",
      warnings.borrow()
    );
    run_check_only(&entries).expect_err("defimpl inline lambda must infer Self signature and reject return type mismatch");
  });
}

#[test]
fn strict_type_fail_nominal_method_shares_receiver_payload_type() {
  run_with_large_stack(|| {
    let _strict = StrictTypesReset::enabled();
    injection::inject_platform_apis();
    for (replacement, should_reject) in [("2", false), ("|wrong-payload", true)] {
      let entries = load_snippet_entries(&format!(
        "deftrait ReplaceOps\n  .replace $ Fn Self Self $ -> Self\n\ndefstruct GenericBox (:generics T) (:value T) (:impls ReplaceOps)\n\ndefimpl GenericBox ReplaceOps\n  .replace $ fn (self other) other\n\ndefn main! ()\n  hint-fn $ Fn $ -> Unit\n  let\n      receiver $ GenericBox :value 1\n      other $ GenericBox :value {replacement}\n    .replace receiver other\n  , &unit"
      ));
      // Compile directly so the ordinary argument checker must reject the bad call.
      let warnings = RefCell::new(vec![]);
      let result =
        runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default());
      let warnings = warnings.into_inner();
      let mismatch = matches!(&result, Err(err) if err.code.as_deref() == Some("E_METHOD_ARG_TYPE_MISMATCH"))
        || warnings.iter().any(|warning| warning.code() == Some("E_METHOD_ARG_TYPE_MISMATCH"));
      if should_reject {
        assert!(
          mismatch,
          "expected a receiver-bound argument mismatch, got {result:?}, {warnings:?}"
        );
      } else {
        assert!(
          result.is_ok() && warnings.is_empty(),
          "same-payload call should compile, got {result:?}, {warnings:?}"
        );
      }
    }
  });
}

#[test]
fn strict_type_fail_nominal_method_keeps_callback_generics_independent() {
  run_with_large_stack(|| {
    let _strict = StrictTypesReset::enabled();
    injection::inject_platform_apis();
    for (callback_schema, should_reject) in [
      ("Fn T (-> T) (:generics T)", false),
      ("Fn Number (-> Number)", true),
      ("Fn U (-> Number) (:generics U)", true),
    ] {
      let entries = load_snippet_entries(&format!(
        "deftrait CallbackOps\n  .use-callback $ Fn Self (Fn T (-> T) (:generics T)) (-> Unit)\n\ndefstruct GenericBox (:generics T) (:value T) (:impls CallbackOps)\n\ndefimpl GenericBox CallbackOps\n  .use-callback $ fn (self callback) &unit\n\ndefn main! ()\n  hint-fn $ Fn $ -> Unit\n  let\n      receiver $ GenericBox :value 1\n      callback $ fn (x)\n        hint-fn $ {callback_schema}\n        , x\n    .use-callback receiver callback"
      ));
      let warnings = RefCell::new(vec![]);
      let result =
        runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default());
      let warnings = warnings.into_inner();
      if should_reject {
        assert!(
          matches!(&result, Err(err) if err.code.as_deref() == Some("E_METHOD_ARG_TYPE_MISMATCH"))
            || warnings.iter().any(|warning| warning.code() == Some("E_METHOD_ARG_TYPE_MISMATCH")),
          "expected the method to reject a monomorphic callback, got {result:?}, {warnings:?}"
        );
      } else {
        assert!(
          result.is_ok() && warnings.is_empty(),
          "polymorphic callback should compile, got {result:?}, {warnings:?}"
        );
      }
    }
  });
}

#[test]
fn strict_type_fail_defimpl_alias_generic_and_local_nominal_contracts() {
  run_with_large_stack(|| {
    let _strict = StrictTypesReset::enabled();
    injection::inject_platform_apis();

    // 1. #2838: `defimpl` referencing a trait through an `:as` namespace alias must infer Self and reject return mismatch.
    let alias_entries = load_snippet_entries_with_library(
      "lib.gauge",
      "def Gauge $ deftrait Gauge\n  .reading $ Fn Self $ -> Number",
      "ns app.main $ :require $ lib.gauge :as g\n\ndefstruct Meter $ :v Number\n\ndef MeterImpl $ defimpl Meter g/Gauge\n  .reading $ fn (self) |bad-reading\n\ndefn main! () &unit",
    );
    let alias_warnings = RefCell::new(vec![]);
    runner::preprocess::ensure_ns_def_compiled(&alias_entries.init_ns, "MeterImpl", &alias_warnings, &CallStackList::default())
      .expect("aliased defimpl return mismatch should report a warning diagnostic");
    assert!(
      alias_warnings.borrow().iter().any(|warning| {
        warning.code() == Some("E_FN_RETURN_TYPE_MISMATCH")
          && warning
            .message()
            .contains("declares return type `:number`, but body returns `:string`")
      }),
      "expected E_FN_RETURN_TYPE_MISMATCH for :as aliased trait in defimpl, got: {:?}",
      alias_warnings.borrow()
    );

    // 2. #2840: Generic `defimpl` with `Self` return must reject an unhinted lambda returning a non-Self value.
    let generic_entries = load_snippet_entries(
      "def BoxOps $ deftrait BoxOps\n  .clone-box $ Fn Self $ -> Self\n\ndefstruct GenericBox (:generics T) (:value T)\n\ndef GenericBoxImpl $ defimpl GenericBox BoxOps\n  .clone-box $ fn (self) true\n\ndefn main! () &unit",
    );
    let generic_warnings = RefCell::new(vec![]);
    let generic_res = runner::preprocess::ensure_ns_def_compiled(
      &generic_entries.init_ns,
      "GenericBoxImpl",
      &generic_warnings,
      &CallStackList::default(),
    );
    assert!(
      matches!(&generic_res, Err(err) if err.code.as_deref() == Some("E_FN_RETURN_TYPE_MISMATCH"))
        || generic_warnings
          .borrow()
          .iter()
          .any(|warning| warning.code() == Some("E_FN_RETURN_TYPE_MISMATCH")),
      "expected generic defimpl Self return mismatch to fail, got res={generic_res:?}, warnings={:?}",
      generic_warnings.borrow()
    );

    // 3. #2839: Top-level nominal Struct with `(:impls …)` must enforce method argument types and return types.
    let nominal_arg_entries = load_snippet_entries(
      "deftrait StepOps\n  .step $ Fn Self Number $ -> Number\n\ndefstruct StepCounter (:v Number) (:impls StepOps)\n\ndefimpl StepCounter StepOps\n  .step $ fn (self delta) (+ (:v self) delta)\n\ndefn main! ()\n  hint-fn $ Fn $ -> Number\n  let\n      c $ StepCounter :v 1\n    .step c |wrong-arg",
    );
    let local_arg_warnings = RefCell::new(vec![]);
    let local_arg_res = runner::preprocess::ensure_ns_def_compiled(
      &nominal_arg_entries.init_ns,
      &nominal_arg_entries.init_def,
      &local_arg_warnings,
      &CallStackList::default(),
    );
    assert!(
      matches!(&local_arg_res, Err(err) if matches!(err.code.as_deref(), Some("E_METHOD_ARG_TYPE_MISMATCH" | "E_LOCAL_FN_ARG_TYPE_MISMATCH")))
        || local_arg_warnings
          .borrow()
          .iter()
          .any(|warning| matches!(warning.code(), Some("E_METHOD_ARG_TYPE_MISMATCH" | "E_LOCAL_FN_ARG_TYPE_MISMATCH"))),
      "expected nominal trait method call with wrong argument type to fail, got res={local_arg_res:?}, warnings={:?}",
      local_arg_warnings.borrow()
    );

    // 4. Contextual check_contextual_return: dynamic contextual return still refines to concrete Child, and explicit Number contract is preserved.
    let child_refine_entries = load_snippet_entries(
      "defstruct Child (:value Number)\n\ndeftrait ExplicitOps\n  .val $ Fn Self $ -> Number\n\ndefstruct Parent (:v Number) (:impls ExplicitOps)\n\ndefimpl Parent ExplicitOps\n  .val $ fn (self) (:v self)\n\ndefn run-open (cb)\n  hint-fn $ Fn (Fn (-> Dynamic)) (-> Unit)\n  cb\n  , &unit\n\ndefn read-open ()\n  hint-fn $ Fn $ -> Unit\n  run-open $ fn () (Child :value 1)\n\ndefn read-explicit ()\n  hint-fn $ Fn $ -> Number\n  let\n      p $ Parent :v 2\n    + 1 (.val p)\n\ndefn main! () &unit",
    );
    for target in ["read-open", "read-explicit"] {
      let warnings = RefCell::new(vec![]);
      let res = runner::preprocess::ensure_ns_def_compiled(&child_refine_entries.init_ns, target, &warnings, &CallStackList::default());
      assert!(res.is_ok(), "expected {target} to compile cleanly, got {res:?}");
      let app_warnings: Vec<_> = warnings
        .borrow()
        .iter()
        .filter(|w| !w.message().contains("eprintln"))
        .cloned()
        .collect();
      assert!(
        app_warnings.is_empty(),
        "expected {target} to have no warnings, got {app_warnings:?}"
      );
    }

    // 5. Method generic `T` colliding with implementing type's `T` must stay distinct.
    let collision_entries = load_snippet_entries(
      "deftrait SwapOps\n  .take $ Fn Self T (-> T) (:generics T)\n\ndefstruct GenericHolder (:generics T) (:value T) (:impls SwapOps)\n\ndefimpl GenericHolder SwapOps\n  .take $ fn (self other) (:value self)\n\ndefn main! ()\n  hint-fn $ Fn $ -> Number\n  let\n      h $ GenericHolder :value 1\n    .take h 2",
    );
    let collision_err = run_check_only(&collision_entries)
      .expect_err("expected colliding method generic T vs impl generic T to reject returning (:value self)");
    assert!(
      collision_err.contains("E_ERASED_GENERIC_RELATION") || collision_err.contains("E_FN_RETURN_TYPE_MISMATCH"),
      "unexpected error for colliding method generic T vs impl generic T: {collision_err}"
    );
  });
}

#[test]
fn strict_bool_conditions_reject_non_bool_statically_and_at_runtime() {
  run_with_large_stack(|| {
    let _strict = StrictTypesReset::enabled();

    // 1. Static rejections across Dynamic, Nil, Unit, and Nullable(Number) for all control forms.
    let nullable_lib = |body: &str| -> ProgramEntries {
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
      let mut library = snapshot::create_file_from_snippet("ns lib.nullable\n\ndefn make-nullable () 7")
        .expect("nullable library snippet should parse");
      library.ns.code = vec!["ns", "lib.nullable"].into();
      library.defs.get_mut("make-nullable").expect("make-nullable").schema = fn_schema(
        vec![],
        CalcitTypeAnnotation::Nullable(Arc::new(CalcitTypeAnnotation::Number), calcit::calcit::NullableOrigin::Inferred),
      );
      let app_snippet = format!(
        "ns app.main\n  :require\n    lib.nullable :refer $ make-nullable\n\ndefn main! ()\n  let ((maybe (make-nullable)))\n    {body}"
      );
      let file = snapshot::create_file_from_snippet(&app_snippet).expect("nullable caller snippet should parse");
      let mut snapshot = snapshot::Snapshot::default();
      snapshot.files.insert("app.main".to_owned(), file);
      prepare_snapshot_entries_with_libraries(snapshot, vec![("lib.nullable".to_owned(), library)])
    };

    let static_cases = [
      (
        "if Dynamic",
        "defn probe (x)\n  hint-fn $ Fn Dynamic (-> Number)\n  if x 1 2\n\ndefn main! () (probe nil)",
      ),
      (
        "when Dynamic",
        "defn probe (x)\n  hint-fn $ Fn Dynamic (-> Unit)\n  when x 1\n\ndefn main! () (probe nil)",
      ),
      (
        "when-not Dynamic",
        "defn probe (x)\n  hint-fn $ Fn Dynamic (-> Unit)\n  when-not x 1\n\ndefn main! () (probe nil)",
      ),
      (
        "if-not Dynamic",
        "defn probe (x)\n  hint-fn $ Fn Dynamic (-> Number)\n  if-not x 1 2\n\ndefn main! () (probe nil)",
      ),
      (
        "and Dynamic",
        "defn probe (x)\n  hint-fn $ Fn Dynamic (-> Bool)\n  and x true\n\ndefn main! () (probe nil)",
      ),
      (
        "or Dynamic",
        "defn probe (x)\n  hint-fn $ Fn Dynamic (-> Bool)\n  or false x\n\ndefn main! () (probe nil)",
      ),
      ("if Nil", "if nil 1 2"),
      ("when Nil", "when nil 1"),
      ("when-not Nil", "when-not nil 1"),
      ("if-not Nil", "if-not nil 1 2"),
      ("and Nil", "and nil true"),
      ("or Nil", "or false nil"),
      ("if Unit", "if &unit 1 2"),
      ("when Unit", "when &unit 1"),
      ("when-not Unit", "when-not &unit 1"),
      ("if-not Unit", "if-not &unit 1 2"),
      ("and Unit", "and &unit true"),
      ("or Unit", "or false &unit"),
    ];
    for (label, snippet) in static_cases {
      let entries = load_snippet_entries(snippet);
      let warnings = RefCell::new(vec![]);
      let target = if snippet.contains("defn probe") {
        "probe"
      } else {
        &entries.init_def
      };
      runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, target, &warnings, &CallStackList::default())
        .unwrap_or_else(|err| panic!("{label} should diagnose in check_warnings rather than hard-fail: {err}"));
      assert!(
        warnings.borrow().iter().any(|w| w.code() == Some("E_NON_BOOL_CONDITION")),
        "{label} should report E_NON_BOOL_CONDITION, got {:?}",
        warnings.borrow()
      );
    }
    for (label, body) in [
      ("if Nullable", "(if maybe 1 2)"),
      ("when Nullable", "(when maybe 1)"),
      ("when-not Nullable", "(when-not maybe 1)"),
      ("if-not Nullable", "(if-not maybe 1 2)"),
      ("and Nullable", "(and maybe true)"),
      ("or Nullable", "(or false maybe)"),
    ] {
      let entries = nullable_lib(body);
      let warnings = RefCell::new(vec![]);
      runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default())
        .unwrap_or_else(|err| panic!("{label} should diagnose in check_warnings rather than hard-fail: {err}"));
      assert!(
        warnings.borrow().iter().any(|w| w.code() == Some("E_NON_BOOL_CONDITION")),
        "{label} should report E_NON_BOOL_CONDITION, got {:?}",
        warnings.borrow()
      );
    }

    // 2. `not` rejects non-Bool inputs statically via callable contract diagnostics.
    for (label, snippet, expected_code) in [
      ("not Nil", "not nil", "E_PROC_ARG_TYPE_MISMATCH"),
      ("not Unit", "not &unit", "E_PROC_ARG_TYPE_MISMATCH"),
      (
        "not Dynamic",
        "defn probe (x)\n  hint-fn $ Fn Dynamic (-> Bool)\n  not x\n\ndefn main! () (probe nil)",
        "E_CALL_ARGUMENT_UNPROVEN",
      ),
    ] {
      let entries = load_snippet_entries(snippet);
      let warnings = RefCell::new(vec![]);
      let target = if snippet.contains("defn probe") {
        "probe"
      } else {
        &entries.init_def
      };
      let compiled = runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, target, &warnings, &CallStackList::default());
      let matched_err = matches!(&compiled, Err(err) if err.code.as_deref() == Some(expected_code));
      let matched_warning = warnings.borrow().iter().any(|w| w.code() == Some(expected_code));
      assert!(
        matched_err || matched_warning,
        "{label} expected {expected_code}, got res={compiled:?}, warnings={:?}",
        warnings.borrow()
      );
    }
    {
      let entries = nullable_lib("(not maybe)");
      let warnings = RefCell::new(vec![]);
      runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default())
        .unwrap_or_else(|err| panic!("not Nullable should preprocess with warning: {err}"));
      assert!(
        warnings.borrow().iter().any(|w| w.code() == Some("E_PROC_ARG_TYPE_MISMATCH")),
        "not Nullable expected E_PROC_ARG_TYPE_MISMATCH, got {:?}",
        warnings.borrow()
      );
    }

    // 3. Native runtime rejects coerced non-Bool values on `if` and `not`.
    for (label, expr, expected_msg) in [
      ("runtime if nil", "if (as-bool nil) |yes |no", "if condition expects a Bool"),
      ("runtime if 0", "if (as-bool 0) |yes |no", "if condition expects a Bool"),
      ("runtime if unit", "if (as-bool &unit) |yes |no", "if condition expects a Bool"),
      ("runtime not nil", "not (as-bool nil)", "not requires a Bool argument"),
      ("runtime not 0", "not (as-bool 0)", "not requires a Bool argument"),
      ("runtime not unit", "not (as-bool &unit)", "not requires a Bool argument"),
    ] {
      let snippet = format!(
        "defn main! ()\n  hint-fn $ Fn (-> Dynamic) (:open :host)\n  let\n      as-bool $ fn (v)\n        hint-fn $ Fn Dynamic (-> Bool) (:features :js-ffi)\n        unsafe-coerce v Bool\n    {expr}"
      );
      let entries = load_snippet_entries(&snippet);
      let warnings = RefCell::new(vec![]);
      runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default())
        .unwrap_or_else(|err| panic!("{label} should preprocess cleanly: {err}"));
      assert!(warnings.borrow().is_empty(), "{label} unexpected warnings: {:?}", warnings.borrow());
      let runtime_err =
        calcit::run_program(entries.init_ns, entries.init_def, &[]).expect_err(&format!("{label} must fail at runtime"));
      assert!(
        runtime_err.msg.contains(expected_msg),
        "{label} expected runtime error containing `{expected_msg}`, got `{}`",
        runtime_err.msg
      );
    }
  });
}

#[test]
fn strict_typed_get_in_string_non_number_key_keeps_runtime_error() {
  run_with_large_stack(|| {
    let _strict = StrictTypesReset::enabled();
    let snippet = "defn main! ()\n  do\n    &get-in |abc ([] :missing)\n    , &unit";
    let entries = load_snippet_entries(snippet);
    let warnings = RefCell::new(vec![]);
    runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default())
      .unwrap_or_else(|err| panic!("&get-in string tag key should preprocess cleanly: {err}"));
    assert!(warnings.borrow().is_empty(), "unexpected warnings: {:?}", warnings.borrow());
    let runtime_err =
      calcit::run_program(entries.init_ns, entries.init_def, &[]).expect_err("&get-in |abc ([] :missing) must fail at runtime");
    assert!(
      runtime_err.msg.contains("&get-raw expected a Number index for string"),
      "expected runtime error containing `&get-raw expected a Number index for string`, got `{}`",
      runtime_err.msg
    );
  });
}

#[test]
fn wasm_boundary_defs_reject_dynamic_schema_and_allow_zero_arg_unannotated_export() {
  run_with_large_stack(|| {
    let _strict = StrictTypesReset::enabled();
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

    let mut file = snapshot::create_file_from_snippet(concat!(
      "deftype OpenItems (List Dynamic)\n\n",
      "deftype ConcreteItems (List Number)\n\n",
      "defwasm-export export-hint-param (x)\n  hint-fn $ Fn Dynamic (-> Number)\n  1\n\n",
      "defwasm-export export-hint-ret (x)\n  hint-fn $ Fn Number (-> Dynamic)\n  x\n\n",
      "defwasm-export export-schema-param (x) 1\n\n",
      "defwasm-import import-schema-param (x) |host |read\n\n",
      "defwasm-import import-schema-ret (x) |host |get\n\n",
      "defwasm-export export-partial-hint (x)\n  hint-fn $ {} (:args ([] Number))\n  , x\n\n",
      "defwasm-export export-partial-hint-dyn-arg (x)\n  hint-fn $ {} (:args ([] Dynamic))\n  , 1\n\n",
      "defwasm-export export-alias-dyn (xs) 1\n\n",
      "defwasm-import import-alias-dyn (xs) |host |read\n\n",
      "defwasm-export export-alias-ok (xs) 1\n\n",
      "defwasm-export zero-typed ()\n  hint-fn $ Fn (-> Number)\n  , 42\n\n",
      "defwasm-export zero-unhinted-project () 42\n\n",
      "defn main! () &unit",
    ))
    .expect("wasm boundary snippet should parse");
    file.defs.get_mut("export-schema-param").expect("export-schema-param").schema =
      fn_schema(vec![calcit::calcit::DYNAMIC_TYPE.clone()], CalcitTypeAnnotation::Number);
    file.defs.get_mut("import-schema-param").expect("import-schema-param").schema =
      fn_schema(vec![calcit::calcit::DYNAMIC_TYPE.clone()], CalcitTypeAnnotation::Number);
    file.defs.get_mut("import-schema-ret").expect("import-schema-ret").schema =
      fn_schema(vec![Arc::new(CalcitTypeAnnotation::Number)], CalcitTypeAnnotation::Dynamic);
    file.defs.get_mut("export-partial-hint").expect("export-partial-hint").schema =
      fn_schema(vec![Arc::new(CalcitTypeAnnotation::Number)], CalcitTypeAnnotation::Number);
    file
      .defs
      .get_mut("export-partial-hint-dyn-arg")
      .expect("export-partial-hint-dyn-arg")
      .schema = fn_schema(vec![Arc::new(CalcitTypeAnnotation::Number)], CalcitTypeAnnotation::Number);
    file.defs.get_mut("export-alias-dyn").expect("export-alias-dyn").schema = fn_schema(
      vec![Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("OpenItems"), Arc::new(vec![])))],
      CalcitTypeAnnotation::Number,
    );
    file.defs.get_mut("import-alias-dyn").expect("import-alias-dyn").schema = fn_schema(
      vec![Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("OpenItems"), Arc::new(vec![])))],
      CalcitTypeAnnotation::Number,
    );
    file.defs.get_mut("export-alias-ok").expect("export-alias-ok").schema = fn_schema(
      vec![Arc::new(CalcitTypeAnnotation::TypeRef(
        Arc::from("ConcreteItems"),
        Arc::new(vec![]),
      ))],
      CalcitTypeAnnotation::Number,
    );

    let mut lib_wasm =
      snapshot::create_file_from_snippet("ns lib.wasm\n\ndefwasm-export zero-unhinted () 42").expect("lib.wasm snippet should parse");
    lib_wasm.ns.code = vec!["ns", "lib.wasm"].into();

    let mut snapshot = snapshot::Snapshot::default();
    snapshot.files.insert("app.main".to_owned(), file);
    let entries = prepare_snapshot_entries_with_libraries(snapshot, vec![("lib.wasm".to_owned(), lib_wasm)]);

    for bad_def in [
      "export-hint-param",
      "export-hint-ret",
      "export-schema-param",
      "import-schema-param",
      "import-schema-ret",
      "export-partial-hint-dyn-arg",
      "export-alias-dyn",
      "import-alias-dyn",
    ] {
      let warnings = RefCell::new(vec![]);
      let err = runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, bad_def, &warnings, &CallStackList::default())
        .expect_err(&format!("{bad_def} must be rejected by E_WASM_BOUNDARY_DYNAMIC"));
      assert_eq!(
        err.code.as_deref(),
        Some("E_WASM_BOUNDARY_DYNAMIC"),
        "expected E_WASM_BOUNDARY_DYNAMIC for {bad_def}, got {err}"
      );
    }

    let project_zero_warnings = RefCell::new(vec![]);
    let project_zero_err = runner::preprocess::ensure_ns_def_compiled(
      &entries.init_ns,
      "zero-unhinted-project",
      &project_zero_warnings,
      &CallStackList::default(),
    )
    .expect_err("schema-less zero-arg defwasm-export in project ns must still require a schema");
    assert_eq!(
      project_zero_err.code.as_deref(),
      Some("E_WHOLE_DYNAMIC_PUBLIC_SCHEMA"),
      "expected E_WHOLE_DYNAMIC_PUBLIC_SCHEMA for zero-unhinted-project, got {project_zero_err}"
    );

    for ok_def in ["zero-typed", "export-partial-hint", "export-alias-ok"] {
      let ok_warnings = RefCell::new(vec![]);
      runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, ok_def, &ok_warnings, &CallStackList::default())
        .unwrap_or_else(|err| panic!("{ok_def} must be allowed: {err}"));
      assert!(
        ok_warnings.borrow().is_empty(),
        "{ok_def} unexpected warnings: {:?}",
        ok_warnings.borrow()
      );
    }

    let lib_warnings = RefCell::new(vec![]);
    runner::preprocess::ensure_ns_def_compiled("lib.wasm", "zero-unhinted", &lib_warnings, &CallStackList::default())
      .expect("schema-less zero-arg defwasm-export must remain allowed");
    assert!(
      lib_warnings.borrow().iter().all(|w| w.code() != Some("E_WASM_BOUNDARY_DYNAMIC")),
      "unexpected E_WASM_BOUNDARY_DYNAMIC warning: {:?}",
      lib_warnings.borrow()
    );
  });
}

#[test]
fn stage1_open_dynamic_return_requires_proof_under_no_proof_audit() {
  run_with_large_stack(|| {
    let _strict = StrictTypesReset::enabled();
    let _no_audit = ProofAuditReset::disabled();

    let fn_schema =
      |arg_types: Vec<Arc<CalcitTypeAnnotation>>, return_type: CalcitTypeAnnotation, open_reason: calcit::calcit::FnOpenReasonNote| {
        Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
          open_reason,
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

    let build_entries = |main_body: &str| {
      builtins::effects::init_effects_states();
      let mut library = snapshot::create_file_from_snippet(concat!(
        "ns lib.dynamic\n",
        "defn make-open () 1\n\n",
        "defn make-open-arg (x) x\n\n",
        "defn make-intrinsic () 1",
      ))
      .expect("library snippet should parse");
      library.ns.code = vec!["ns", "lib.dynamic"].into();
      let mut fn_head_entry = library.defs.get("make-open").expect("make-open").clone();
      fn_head_entry.code = cirru_parser::parse("fn ()\n  hint-fn $ Fn (-> Dynamic)\n  , 1")
        .expect("fn-headed helper should parse")
        .into_iter()
        .next()
        .expect("single fn expression");
      library.defs.insert("make-open-fn-head".to_owned(), fn_head_entry);
      library.defs.get_mut("make-open").expect("make-open").schema =
        fn_schema(vec![], CalcitTypeAnnotation::Dynamic, Default::default());
      library.defs.get_mut("make-open-arg").expect("make-open-arg").schema = fn_schema(
        vec![Arc::new(CalcitTypeAnnotation::Number)],
        CalcitTypeAnnotation::Dynamic,
        Default::default(),
      );
      library.defs.get_mut("make-intrinsic").expect("make-intrinsic").schema = fn_schema(
        vec![],
        CalcitTypeAnnotation::Dynamic,
        calcit::calcit::FnOpenReasonNote(Some(calcit::calcit::FnOpenReason::Intrinsic)),
      );

      let app_snippet = format!(
        "ns app.main\n  :require\n    lib.dynamic :refer $ make-open make-open-arg make-open-fn-head make-intrinsic\n\ndefn take-num (x) x\n\ndefn main! ()\n  {main_body}\n\ndefn reload! () &unit"
      );
      let mut app = snapshot::create_file_from_snippet(&app_snippet).expect("app snippet should parse");
      app.defs.get_mut("take-num").expect("take-num").schema = fn_schema(
        vec![Arc::new(CalcitTypeAnnotation::Number)],
        CalcitTypeAnnotation::Number,
        Default::default(),
      );

      let mut snapshot = snapshot::Snapshot::default();
      snapshot.files.insert("app.main".to_owned(), app);
      prepare_snapshot_entries_with_libraries(snapshot, vec![("lib.dynamic".to_owned(), library)])
    };

    // Unproven explicit-open calls fail even when CALCIT_PROOF_AUDIT=0 (no default proof audit).
    for (label, body) in [
      ("direct defn arg", "take-num (make-open)"),
      ("let-bound defn arg", "let ((v (make-open))) (take-num v)"),
      (
        "shadowing let-bound call",
        "let ((fetch (fn () (hint-fn $ Fn (-> Dynamic)) (make-open)))) (let ((fetch (fetch))) (&+ fetch 1))",
      ),
      ("direct spread call", "&+ (make-open-arg & ([] 1)) 1"),
      ("let-bound spread call", "let ((v (make-open-arg & ([] 1)))) (&+ v 1)"),
      ("if branch open call", "&+ (if true (make-open) (make-open)) 1"),
      ("if mixed branch open call", "&+ (if false 1 (make-open)) 1"),
      ("do tail open call", "&+ (do 1 (make-open)) 1"),
      ("let tail open call", "&+ (let ((x 1)) (make-open)) 1"),
      ("let bound open tail", "&+ (let ((v (make-open))) v) 1"),
      ("fn-headed hinted open call", "&+ (make-open-fn-head) 1"),
      ("direct proc &+ arg", "&+ (make-open) 1"),
      ("let-bound proc &+ arg", "let ((v (make-open))) (&+ v 1)"),
      ("direct not arg", "not (make-open)"),
      ("let-bound not arg", "let ((v (make-open))) (not v)"),
    ] {
      let entries = build_entries(body);
      let err = run_check_only_with_output(&entries, false)
        .expect_err(&format!("{label} must fail E_CALL_ARGUMENT_UNPROVEN even without proof audit"));
      assert!(
        err.contains("E_CALL_ARGUMENT_UNPROVEN"),
        "{label} expected E_CALL_ARGUMENT_UNPROVEN, got: {err}"
      );
    }

    // `:open :intrinsic` results, decoded results, and discarded open side-effects pass when proof audit is disabled.
    for (label, body) in [
      ("intrinsic into defn", "take-num (make-intrinsic)"),
      ("intrinsic into proc &+", "&+ (make-intrinsic) 1"),
      ("if decoded concrete result", "&+ (if true (decode-map-as (make-open) 'Number) 1) 1"),
      ("do discarded open before concrete", "&+ (do (make-open) 1) 1"),
      ("do discarded open before intrinsic", "&+ (do (make-open) (make-intrinsic)) 1"),
    ] {
      let entries = build_entries(body);
      run_check_only_with_output(&entries, false)
        .unwrap_or_else(|err| panic!("{label} should pass when proof audit is disabled: {err}"));
    }

    for (label, body) in [
      ("narrowed number?", "let ((v (make-open))) (if (number? v) (&+ v 1) 0)"),
      ("narrowed bool?", "let ((v (make-open))) (if (bool? v) (not v) false)"),
    ] {
      let unannotated = build_entries(body);
      let err = run_check_only_with_output(&unannotated, false)
        .expect_err(&format!("{label} must fail E_RUNTIME_TYPE_PREDICATE outside (:open :reflect)"));
      assert!(err.contains("E_RUNTIME_TYPE_PREDICATE"), "{label}: {err}");

      let open_body = format!("hint-fn $ Fn (-> Dynamic) (:open :reflect)\n  {body}");
      let open_entries = build_entries(&open_body);
      run_check_only_with_output(&open_entries, false)
        .unwrap_or_else(|err| panic!("{label} inside (:open :reflect) should pass when proof audit is disabled: {err}"));
    }
  });
}
