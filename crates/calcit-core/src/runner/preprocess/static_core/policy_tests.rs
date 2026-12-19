use super::super::ScopeTypes;
use super::tests::{build_test_snapshot, build_test_snapshot_with_ns, load_test_app_with_ns_and_check};
use super::*;
use crate::calcit::{self, LocatedWarning};
use crate::call_stack::CallStackList;
use crate::snapshot::FeaturePolicy;
use crate::{load_core_snapshot, program, runner, snapshot};
use std::cell::RefCell;
use std::collections::HashMap;

#[test]
fn dynamic_boundary_policy_isolates_weak_types_to_ffi_and_open_boundaries() {
  let _program_guard = program::lock_program_test_state();
  let app_ns = "app.dynamic_policy_test";
  let mut snap = build_test_snapshot(
    app_ns,
    &[
      ("BadRec", "defstruct BadRec (:x Dynamic)"),
      ("*unannotated", "defref *unannotated $ {}"),
      ("*cache", "defref *cache $ {}"),
      ("bad-fn", "defn bad-fn (x)\n  , |dyn"),
      ("open-fn", "defn open-fn (x)\n  , |ok"),
      ("ffi-fn", "defn ffi-fn (x)\n  , x"),
      ("closed-any", "defn closed-any (x)\n  any:box x"),
      ("bad-coerce", "defn bad-coerce (x)\n  unsafe-coerce x String"),
      (
        "bad-nested-sig",
        "defn bad-nested-sig ()\n  let\n      f $ fn (x)\n        hint-fn $ Fn Dynamic (-> String)\n        , |ok\n    , |done",
      ),
      (
        "open-nested-sig",
        "defn open-nested-sig ()\n  let\n      f $ fn (x)\n        hint-fn $ Fn Dynamic (-> String) (:open :decode)\n        , |ok\n    , |done",
      ),
      ("bad-callback-dyn", "defn bad-callback-dyn (cb x)\n  , |ok"),
      ("ok-callback", "defn ok-callback (cb x)\n  , |ok"),
      ("BoxA", "defstruct BoxA (:x Number) (:impls Renderable)"),
      ("BoxB", "defstruct BoxB (:x Number) (:impls Renderable)"),
      ("Renderable", "deftrait Renderable (.render $ Fn Self (-> String))"),
      ("OkAlias", "deftype OkAlias $ Tuple Number Number Number"),
      ("OkGenericAlias", "deftype OkGenericAlias (:generics T) $ List T"),
      ("BadAlias", "deftype BadAlias $ List Dynamic"),
      (
        "BoxA-Renderable",
        "defimpl BoxA Renderable\n  .render $ fn (s)\n    hint-fn $ Fn BoxA (-> String)\n    unsafe-coerce (:x s) String",
      ),
      (
        "BoxB-Renderable",
        "defimpl BoxB Renderable\n  .render $ fn (s)\n    hint-fn $ Fn BoxB (-> String)\n    to-string (:x s)",
      ),
    ],
  );
  let defs = &mut snap.files.get_mut(app_ns).expect("app file").defs;
  let parse_schema = |src: &str| {
    let parsed = cirru_parser::parse(src).expect("schema parses").pop().expect("form");
    snapshot::parse_schema_annotation_for_write(&parsed).expect("valid schema")
  };
  defs.get_mut("*cache").unwrap().schema = parse_schema("Ref Dynamic (:open :host)");
  defs.get_mut("bad-fn").unwrap().schema = parse_schema("Fn Dynamic (-> String)");
  defs.get_mut("open-fn").unwrap().schema = parse_schema("Fn Dynamic (-> String) (:open :decode)");
  defs.get_mut("ffi-fn").unwrap().schema = parse_schema("Fn JsObject (-> Dynamic) (:features :js-ffi)");
  defs.get_mut("closed-any").unwrap().schema = parse_schema("Fn Number (-> Any)");
  defs.get_mut("bad-coerce").unwrap().schema = parse_schema("Fn Number (-> String)");
  defs.get_mut("bad-nested-sig").unwrap().schema = parse_schema("Fn (-> String)");
  defs.get_mut("open-nested-sig").unwrap().schema = parse_schema("Fn (-> String)");
  defs.get_mut("bad-callback-dyn").unwrap().schema = parse_schema("Fn (Fn JsObject (-> Unit) (:features :js-ffi)) Dynamic (-> String)");
  defs.get_mut("ok-callback").unwrap().schema = parse_schema("Fn (Fn JsObject (-> Unit) (:features :js-ffi)) Number (-> String)");

  {
    let mut prgm = program::PROGRAM_CODE_DATA.write().expect("program write lock");
    *prgm = program::extract_program_data(&snap).expect("extract program data");
  }
  program::clear_runtime_caches_for_reload(app_ns.into(), app_ns.into(), true).expect("clear runtime caches");

  let run_checks = |policy_map: HashMap<String, FeaturePolicy>| -> HashMap<&'static str, Vec<LocatedWarning>> {
    program::configure_entry_feature_policy(&policy_map);
    program::clear_runtime_caches_for_reload(app_ns.into(), app_ns.into(), true).expect("clear runtime caches");
    let warnings = RefCell::new(vec![]);
    let call_stack = CallStackList::default();
    let mut out = HashMap::new();
    for name in [
      "BadRec",
      "*unannotated",
      "*cache",
      "bad-fn",
      "open-fn",
      "ffi-fn",
      "closed-any",
      "bad-coerce",
      "bad-nested-sig",
      "open-nested-sig",
      "bad-callback-dyn",
      "ok-callback",
      "BoxA",
      "BoxB",
      "Renderable",
      "OkAlias",
      "OkGenericAlias",
      "BadAlias",
      "BoxA-Renderable",
      "BoxB-Renderable",
    ] {
      let source = program::lookup_def_code(app_ns, name).expect("program def source");
      let _ = runner::preprocess::ensure_ns_def_compiled(app_ns, name, &warnings, &call_stack);
      let direct_resolved = program::lookup_compiled_def(app_ns, name)
        .map(|compiled| compiled.preprocessed_code)
        .unwrap_or_else(|| source.clone());
      out.insert(name, check_dynamic_boundary_policy(app_ns, name, &source, &direct_resolved));
    }
    out
  };

  let allow_res = run_checks(HashMap::from([(DYNAMIC_POLICY.to_owned(), FeaturePolicy::Allow)]));
  for (name, list) in &allow_res {
    assert!(list.is_empty(), "explicit allow should emit nothing for {name}: {list:?}");
  }

  let warn_res = run_checks(HashMap::from([(DYNAMIC_POLICY.to_owned(), FeaturePolicy::Warn)]));
  for bad in [
    "BadRec",
    "*unannotated",
    "bad-fn",
    "bad-coerce",
    "bad-nested-sig",
    "bad-callback-dyn",
    "BoxA-Renderable",
    "BadAlias",
  ] {
    assert_eq!(warn_res[bad].len(), 1, "{bad} should warn once under :warn");
    assert_eq!(warn_res[bad][0].code(), Some(DYNAMIC_BOUNDARY_WARNING));
  }
  for ok in [
    "*cache",
    "open-fn",
    "ffi-fn",
    "closed-any",
    "open-nested-sig",
    "ok-callback",
    "BoxB-Renderable",
    "OkAlias",
    "OkGenericAlias",
  ] {
    assert!(warn_res[ok].is_empty(), "{ok} should pass cleanly under :warn: {:?}", warn_res[ok]);
  }

  struct StrictGuard(bool);
  impl Drop for StrictGuard {
    fn drop(&mut self) {
      runner::preprocess::set_strict_types(self.0);
    }
  }
  let _strict_guard = StrictGuard(runner::preprocess::is_strict_types_enabled());
  runner::preprocess::set_strict_types(true);

  for (label, policy) in [
    ("default omitted policy", HashMap::new()),
    (
      "explicit :error",
      HashMap::from([(DYNAMIC_POLICY.to_owned(), FeaturePolicy::Error)]),
    ),
  ] {
    let err_res = run_checks(policy);
    for bad in [
      "BadRec",
      "*unannotated",
      "bad-fn",
      "bad-coerce",
      "bad-nested-sig",
      "bad-callback-dyn",
      "BoxA-Renderable",
      "BadAlias",
    ] {
      assert_eq!(err_res[bad].len(), 1, "{bad} should error once under {label}");
      assert_eq!(err_res[bad][0].code(), Some(DYNAMIC_BOUNDARY_ERROR));
    }
    for ok in [
      "*cache",
      "open-fn",
      "ffi-fn",
      "closed-any",
      "open-nested-sig",
      "ok-callback",
      "BoxB-Renderable",
      "OkAlias",
      "OkGenericAlias",
    ] {
      assert!(err_res[ok].is_empty(), "{ok} should pass cleanly under {label}: {:?}", err_res[ok]);
    }
  }

  // A definition compiled under `:allow` is reused under `:error` and must still report.
  program::configure_entry_feature_policy(&HashMap::from([(DYNAMIC_POLICY.to_owned(), FeaturePolicy::Allow)]));
  program::clear_runtime_caches_for_reload(app_ns.into(), app_ns.into(), true).expect("clear runtime caches");
  let warnings = RefCell::new(vec![]);
  let call_stack = CallStackList::default();
  runner::preprocess::ensure_ns_def_compiled(app_ns, "bad-fn", &warnings, &call_stack).expect("compile under allow");
  let _ = runner::preprocess::take_advisories();
  program::configure_entry_feature_policy(&HashMap::from([(DYNAMIC_POLICY.to_owned(), FeaturePolicy::Error)]));
  runner::preprocess::ensure_ns_def_compiled(app_ns, "bad-fn", &warnings, &call_stack).expect("reuse under error");
  let reused = runner::preprocess::take_advisories();
  assert!(
    reused.iter().any(|advisory| advisory.code() == Some(DYNAMIC_BOUNDARY_ERROR)),
    "reused definition must report the active :dynamic policy: {reused:?}"
  );

  program::configure_entry_feature_policy(&HashMap::new());
}

#[test]
fn static_core_rejects_legacy_js_aliases_watches_and_dynamic_constructors_with_migration_hints() {
  let app_ns = "app.static_core_legacy_classify";
  let snap = build_test_snapshot(
    app_ns,
    &[
      ("make-js-obj", "defn make-js-obj ()\n  js-object (:a 1)"),
      ("legacy-struct", "defn legacy-struct (p)\n  %{} p (:x 1)"),
    ],
  );
  let file = snap.files.get(app_ns).expect("app file");
  assert_eq!(
    classify_code_entry(app_ns, "make-js-obj", file.defs.get("make-js-obj").unwrap()),
    ApiLayer::JsFfiBoundary,
    "caller of calcit.core/js-object must classify as js-ffi-boundary"
  );
  assert_eq!(
    classify_code_entry(app_ns, "legacy-struct", file.defs.get("legacy-struct").unwrap()),
    ApiLayer::DynamicBoundary,
    "caller of calcit.core/%{{}} must classify as dynamic-boundary"
  );
  assert_eq!(core_builtin_layer("js-object"), Some(ApiLayer::JsFfiBoundary));
  assert_eq!(core_builtin_layer("%{}"), Some(ApiLayer::DynamicBoundary));

  let legacy_cases: &[(&str, &str, &str, &str, &str)] = &[
    (
      "bare js-get",
      "ns app.static_core_test",
      "bad-js-get",
      "defn bad-js-get (x)\n  hint-fn $ Fn String (-> String)\n  js-get x :k\n  , x",
      "calcit.js/js-get",
    ),
    (
      "bare js-set",
      "ns app.static_core_test",
      "bad-js-set",
      "defn bad-js-set (x)\n  hint-fn $ Fn String (-> Unit)\n  js-set x :k 1\n  , &unit",
      "calcit.js/js-set",
    ),
    (
      "bare js-delete",
      "ns app.static_core_test",
      "bad-js-delete",
      "defn bad-js-delete (x)\n  hint-fn $ Fn String (-> Bool)\n  js-delete x :k",
      "calcit.js/js-delete",
    ),
    (
      "bare js-array",
      "ns app.static_core_test",
      "bad-js-array",
      "defn bad-js-array ()\n  hint-fn $ Fn (-> Unit)\n  js-array 1 2\n  , &unit",
      "calcit.js/js-array",
    ),
    (
      "bare js-object macro",
      "ns app.static_core_test",
      "bad-js-object",
      "defn bad-js-object ()\n  hint-fn $ Fn (-> Unit)\n  js-object (:a 1)\n  , &unit",
      "external-object",
    ),
    (
      "bare &js-object",
      "ns app.static_core_test",
      "bad-raw-js-object",
      "defn bad-raw-js-object ()\n  hint-fn $ Fn (-> Unit)\n  &js-object :a 1\n  , &unit",
      "calcit.js/&js-object",
    ),
    (
      "bare js-await",
      "ns app.static_core_test",
      "bad-js-await",
      "defn bad-js-await (x)\n  hint-fn $ Fn String (-> Unit)\n  js-await x\n  , &unit",
      "calcit.js/js-await",
    ),
    (
      "bare js-for-await",
      "ns app.static_core_test",
      "bad-js-for-await",
      "defn bad-js-for-await (x)\n  hint-fn $ Fn String (-> Unit)\n  js-for-await x\n  , &unit",
      "calcit.js/js-for-await",
    ),
    (
      "bare to-js-data",
      "ns app.static_core_test",
      "bad-to-js-data",
      "defn bad-to-js-data (x)\n  hint-fn $ Fn String (-> Unit)\n  to-js-data x\n  , &unit",
      "calcit.js/to-js-data",
    ),
    (
      "bare to-calcit-data",
      "ns app.static_core_test",
      "bad-to-calcit-data",
      "defn bad-to-calcit-data (x)\n  hint-fn $ Fn String (-> Unit)\n  to-calcit-data x\n  , &unit",
      "calcit.js/to-calcit-data",
    ),
    (
      "qualified calcit.core/js-get",
      "ns app.static_core_test",
      "bad-core-js-get",
      "defn bad-core-js-get (x)\n  hint-fn $ Fn String (-> Unit)\n  calcit.core/js-get x :k\n  , &unit",
      "calcit.js/js-get",
    ),
    (
      "aliased calcit.core :as c to-js-data",
      "ns app.static_core_test\n  :require\n    calcit.core :as c",
      "bad-aliased-to-js",
      "defn bad-aliased-to-js (x)\n  hint-fn $ Fn String (-> Unit)\n  c/to-js-data x\n  , &unit",
      "calcit.js/to-js-data",
    ),
    (
      "qualified calcit.js/js-array",
      "ns app.static_core_test",
      "bad-calcit-js-array",
      "defn bad-calcit-js-array ()\n  hint-fn $ Fn (-> Unit)\n  calcit.js/js-array 1 2\n  , &unit",
      "calcit.js/js-array",
    ),
    (
      "try",
      "ns app.static_core_test",
      "bad-try-form",
      "defn bad-try-form ()\n  hint-fn $ Fn (-> Number)\n  try\n    + 1 2\n    fn (_e) 0",
      "Result<T, E>",
    ),
    (
      "anonymous loose struct ?{}",
      "ns app.static_core_test",
      "bad-loose-struct",
      "defn bad-loose-struct ()\n  hint-fn $ Fn (-> Unit)\n  let ((_s $ ?{} :x 1))\n    , &unit",
      "defstruct",
    ),
    (
      "legacy %{} _ macro",
      "ns app.static_core_test",
      "bad-legacy-struct-macro",
      "defn bad-legacy-struct-macro ()\n  hint-fn $ Fn (-> Unit)\n  let ((_s $ %{} _ (:x 1)))\n    , &unit",
      "defstruct",
    ),
    (
      "dynamic &%{} without static StructDef",
      "ns app.static_core_test",
      "bad-dyn-native-struct",
      "defn bad-dyn-native-struct (proto)\n  hint-fn $ Fn StructDef (-> Unit)\n  let ((_s $ &%{} proto :x 1))\n    , &unit",
      "direct nominal constructor",
    ),
    (
      "anonymous enum ::",
      "ns app.static_core_test",
      "bad-anon-enum-hint",
      "defn bad-anon-enum-hint ()\n  hint-fn $ Fn (-> Unit)\n  let ((_e $ :: :ok 1))\n    , &unit",
      "defenum",
    ),
  ];

  for &(label, ns_decl, def, code, expected_hint) in legacy_cases {
    let err = load_test_app_with_ns_and_check(ns_decl, &[def], &[(def, code)]).expect_err(label);
    assert_eq!(err.code.as_deref(), Some(STATIC_CORE_BOUNDARY_ERROR), "{label}: {err:?}");
    assert!(
      err.msg.contains(expected_hint),
      "{label} expected migration hint `{expected_hint}` in message: {}",
      err.msg
    );
  }
}

#[test]
fn dynamic_boundary_policy_flags_unisolated_anonymous_enum_and_loose_struct() {
  let _program_guard = program::lock_program_test_state();
  let app_ns = "app.dynamic_policy_anon_test";
  let mut snap = build_test_snapshot(
    app_ns,
    &[
      ("Point", "defstruct Point (:x Number)"),
      ("Status", "defenum Status (:ok Number)"),
      ("bad-anon-enum", "defn bad-anon-enum ()\n  let ((_e $ :: :ok 1))\n    , &unit"),
      (
        "bad-loose-struct",
        "defn bad-loose-struct ()\n  let ((_s $ %{} _ (:x 1)))\n    , &unit",
      ),
      ("open-anon-enum", "defn open-anon-enum ()\n  let ((_e $ :: :ok 1))\n    , &unit"),
      (
        "open-loose-struct",
        "defn open-loose-struct ()\n  let ((_s $ ?{} :x 1))\n    , &unit",
      ),
      (
        "ok-nominal",
        "defn ok-nominal ()\n  let ((_p $ Point :x 1) (_s $ Status :ok 1))\n    , &unit",
      ),
    ],
  );
  let defs = &mut snap.files.get_mut(app_ns).expect("app file").defs;
  let parse_schema = |src: &str| {
    let parsed = cirru_parser::parse(src).expect("schema parses").pop().expect("form");
    snapshot::parse_schema_annotation_for_write(&parsed).expect("valid schema")
  };
  defs.get_mut("bad-anon-enum").unwrap().schema = parse_schema("Fn (-> Unit)");
  defs.get_mut("bad-loose-struct").unwrap().schema = parse_schema("Fn (-> Unit)");
  defs.get_mut("open-anon-enum").unwrap().schema = parse_schema("Fn (-> Unit) (:open :reflect)");
  defs.get_mut("open-loose-struct").unwrap().schema = parse_schema("Fn (-> Unit) (:open :reflect)");
  defs.get_mut("ok-nominal").unwrap().schema = parse_schema("Fn (-> Unit)");

  {
    let mut prgm = program::PROGRAM_CODE_DATA.write().expect("program write lock");
    *prgm = program::extract_program_data(&snap).expect("extract program data");
  }
  program::configure_entry_feature_policy(&HashMap::from([(DYNAMIC_POLICY.to_owned(), FeaturePolicy::Error)]));
  program::clear_runtime_caches_for_reload(app_ns.into(), app_ns.into(), true).expect("clear runtime caches");

  let warnings = RefCell::new(vec![]);
  let call_stack = CallStackList::default();
  for (name, expected_hint) in [("bad-anon-enum", "defenum"), ("bad-loose-struct", "defstruct")] {
    let source = program::lookup_def_code(app_ns, name).expect("program def source");
    let _ = runner::preprocess::ensure_ns_def_compiled(app_ns, name, &warnings, &call_stack);
    let resolved = program::lookup_compiled_def(app_ns, name)
      .map(|compiled| compiled.preprocessed_code)
      .unwrap_or_else(|| source.clone());
    let advisories = check_dynamic_boundary_policy(app_ns, name, &source, &resolved);
    assert_eq!(advisories.len(), 1, "{name} should report 1 error under :dynamic :error");
    assert_eq!(advisories[0].code(), Some(DYNAMIC_BOUNDARY_ERROR));
    assert!(
      advisories[0].message().contains(expected_hint),
      "{name} expected `{expected_hint}` in {}",
      advisories[0].message()
    );
  }

  for ok_name in ["open-anon-enum", "open-loose-struct", "ok-nominal"] {
    let source = program::lookup_def_code(app_ns, ok_name).expect("program def source");
    let _ = runner::preprocess::ensure_ns_def_compiled(app_ns, ok_name, &warnings, &call_stack);
    let resolved = program::lookup_compiled_def(app_ns, ok_name)
      .map(|compiled| compiled.preprocessed_code)
      .unwrap_or_else(|| source.clone());
    let advisories = check_dynamic_boundary_policy(app_ns, ok_name, &source, &resolved);
    assert!(
      advisories.is_empty(),
      "{ok_name} should pass cleanly under :dynamic :error: {advisories:?}"
    );
  }

  program::configure_entry_feature_policy(&HashMap::new());
}

#[test]
fn dynamic_boundary_policy_flags_unisolated_open_calls_and_unhinted_local_lambdas() {
  let _program_guard = program::lock_program_test_state();
  let app_ns = "app.dynamic_policy_expr_test";
  let mut snap = build_test_snapshot(
    app_ns,
    &[
      ("open-helper", "defn open-helper (s)\n  &try-parse-cirru-edn Result s"),
      (
        "bad-json-parse",
        "defn bad-json-parse (s)\n  let ((_v $ &try-parse-json Result s))\n    , 0",
      ),
      (
        "bad-edn-parse",
        "defn bad-edn-parse (s)\n  match (&try-parse-cirru-edn Result s)\n    (:ok _v) 1\n    (:err _e) 0",
      ),
      ("bad-open-callee", "defn bad-open-callee (s)\n  let ((_v $ open-helper s))\n    , 0"),
      (
        "bad-unhinted-lambda",
        "defn bad-unhinted-lambda ()\n  let\n      f $ fn (x) (str x)\n    + (count (f 41)) (count (f |ok))",
      ),
      (
        "open-json-parse",
        "defn open-json-parse (s)\n  let ((_v $ &try-parse-json Result s))\n    , 0",
      ),
      (
        "ok-closed-exprs",
        "defn ok-closed-exprs (s)\n  let\n      *acc $ ref 0\n      empty $ assert-type ([]) (List String)\n      bump $ fn (n)\n        hint-fn $ Fn Number (-> Number)\n        + n 1\n      mapped $ map ([] 1 2) $ fn (item) (+ item 10)\n      _ $ swap! *acc $ fn (cur) (+ cur (count mapped))\n    match (json:parse s)\n      (:ok _v) (+ (count empty) (bump (deref *acc)))\n      (:err _e) 0",
      ),
    ],
  );
  let defs = &mut snap.files.get_mut(app_ns).expect("app file").defs;
  let parse_schema = |src: &str| {
    let parsed = cirru_parser::parse(src).expect("schema parses").pop().expect("form");
    snapshot::parse_schema_annotation_for_write(&parsed).expect("valid schema")
  };
  defs.get_mut("open-helper").unwrap().schema = parse_schema("Fn String (-> Dynamic) (:open :decode)");
  defs.get_mut("bad-json-parse").unwrap().schema = parse_schema("Fn String (-> Number)");
  defs.get_mut("bad-edn-parse").unwrap().schema = parse_schema("Fn String (-> Number)");
  defs.get_mut("bad-open-callee").unwrap().schema = parse_schema("Fn String (-> Number)");
  defs.get_mut("bad-unhinted-lambda").unwrap().schema = parse_schema("Fn (-> Number)");
  defs.get_mut("open-json-parse").unwrap().schema = parse_schema("Fn String (-> Number) (:open :decode)");
  defs.get_mut("ok-closed-exprs").unwrap().schema = parse_schema("Fn String (-> Number)");

  {
    let mut prgm = program::PROGRAM_CODE_DATA.write().expect("program write lock");
    *prgm = program::extract_program_data(&snap).expect("extract program data");
  }

  for (policy, expected_code) in [
    (FeaturePolicy::Warn, DYNAMIC_BOUNDARY_WARNING),
    (FeaturePolicy::Error, DYNAMIC_BOUNDARY_ERROR),
  ] {
    program::configure_entry_feature_policy(&HashMap::from([(DYNAMIC_POLICY.to_owned(), policy)]));
    program::clear_runtime_caches_for_reload(app_ns.into(), app_ns.into(), true).expect("clear runtime caches");

    let warnings = RefCell::new(vec![]);
    let call_stack = CallStackList::default();
    for (name, expected_hint) in [
      ("bad-json-parse", "json:parse"),
      ("bad-edn-parse", "edn:parse"),
      ("bad-open-callee", "open-helper"),
      ("bad-unhinted-lambda", "fn-type"),
    ] {
      let source = program::lookup_def_code(app_ns, name).expect("program def source");
      let _ = runner::preprocess::ensure_ns_def_compiled(app_ns, name, &warnings, &call_stack);
      let resolved = program::lookup_compiled_def(app_ns, name)
        .map(|compiled| compiled.preprocessed_code)
        .unwrap_or_else(|| source.clone());
      let advisories = check_dynamic_boundary_policy(app_ns, name, &source, &resolved);
      assert_eq!(
        advisories.len(),
        1,
        "{name} should report 1 advisory under {policy:?}: {advisories:?}"
      );
      assert_eq!(advisories[0].code(), Some(expected_code));
      assert!(
        advisories[0].message().contains(expected_hint),
        "{name} expected `{expected_hint}` in {}",
        advisories[0].message()
      );
    }

    for ok_name in ["open-helper", "open-json-parse", "ok-closed-exprs"] {
      let source = program::lookup_def_code(app_ns, ok_name).expect("program def source");
      let _ = runner::preprocess::ensure_ns_def_compiled(app_ns, ok_name, &warnings, &call_stack);
      let resolved = program::lookup_compiled_def(app_ns, ok_name)
        .map(|compiled| compiled.preprocessed_code)
        .unwrap_or_else(|| source.clone());
      let advisories = check_dynamic_boundary_policy(app_ns, ok_name, &source, &resolved);
      assert!(
        advisories.is_empty(),
        "{ok_name} should pass cleanly under {policy:?}: {advisories:?}"
      );
    }
  }

  program::configure_entry_feature_policy(&HashMap::new());
}

#[test]
fn async_marker_hint_on_closed_fn_passes_under_error_policy_while_dynamic_hint_fails() {
  let _program_guard = program::lock_program_test_state();
  let app_ns = "tests.static-core-async-marker";
  let mut snap = build_test_snapshot(
    app_ns,
    &[
      ("ok-async", "fn () (hint-fn Async) 7"),
      ("bad-dynamic-hint", "fn () (hint-fn $ Fn (-> Dynamic)) 7"),
      ("bad-async-unhinted", "fn () (fn (x) (hint-fn Async) x)"),
    ],
  );
  let parse_schema = |schema_src: &str| {
    let parsed = cirru_parser::parse(schema_src).expect("schema parses").pop().expect("form");
    snapshot::parse_schema_annotation_for_write(&parsed).expect("valid schema")
  };
  let defs = &mut snap.files.get_mut(app_ns).expect("ns").defs;
  defs.get_mut("ok-async").unwrap().schema = parse_schema("Fn (-> Number)");
  defs.get_mut("bad-dynamic-hint").unwrap().schema = parse_schema("Fn (-> Number)");
  defs.get_mut("bad-async-unhinted").unwrap().schema = parse_schema("Fn (-> $ Fn Dynamic (-> Dynamic))");

  {
    let mut prgm = program::PROGRAM_CODE_DATA.write().expect("program write lock");
    *prgm = program::extract_program_data(&snap).expect("extract program data");
  }

  program::configure_entry_feature_policy(&HashMap::from([(DYNAMIC_POLICY.to_owned(), FeaturePolicy::Error)]));
  program::clear_runtime_caches_for_reload(app_ns.into(), app_ns.into(), true).expect("clear runtime caches");

  let warnings = RefCell::new(vec![]);
  let call_stack = CallStackList::default();

  let ok_source = program::lookup_def_code(app_ns, "ok-async").expect("ok-async source");
  let _ = runner::preprocess::ensure_ns_def_compiled(app_ns, "ok-async", &warnings, &call_stack);
  let ok_resolved = program::lookup_compiled_def(app_ns, "ok-async")
    .map(|compiled| compiled.preprocessed_code)
    .unwrap_or_else(|| ok_source.clone());
  let ok_advisories = check_dynamic_boundary_policy(app_ns, "ok-async", &ok_source, &ok_resolved);
  assert!(
    ok_advisories.is_empty(),
    "async marker hint on closed fn must not fail dynamic boundary policy: {ok_advisories:?}; ok_resolved={ok_resolved:?}"
  );

  let bad_source = program::lookup_def_code(app_ns, "bad-dynamic-hint").expect("bad-dynamic-hint source");
  let _ = runner::preprocess::ensure_ns_def_compiled(app_ns, "bad-dynamic-hint", &warnings, &call_stack);
  let bad_resolved = program::lookup_compiled_def(app_ns, "bad-dynamic-hint")
    .map(|compiled| compiled.preprocessed_code)
    .unwrap_or_else(|| bad_source.clone());
  let bad_advisories = check_dynamic_boundary_policy(app_ns, "bad-dynamic-hint", &bad_source, &bad_resolved);
  assert_eq!(bad_advisories.len(), 1);
  assert_eq!(bad_advisories[0].code(), Some(DYNAMIC_BOUNDARY_ERROR));

  let unhinted_source = program::lookup_def_code(app_ns, "bad-async-unhinted").expect("bad-async-unhinted source");
  let _ = runner::preprocess::ensure_ns_def_compiled(app_ns, "bad-async-unhinted", &warnings, &call_stack);
  let unhinted_resolved = program::lookup_compiled_def(app_ns, "bad-async-unhinted")
    .map(|compiled| compiled.preprocessed_code)
    .unwrap_or_else(|| unhinted_source.clone());
  let unhinted_advisories = check_dynamic_boundary_policy(app_ns, "bad-async-unhinted", &unhinted_source, &unhinted_resolved);
  assert_eq!(unhinted_advisories.len(), 1);
  assert_eq!(unhinted_advisories[0].code(), Some(DYNAMIC_BOUNDARY_ERROR));

  program::configure_entry_feature_policy(&HashMap::new());
}

#[test]
fn core_metadata_index_reads_layers_and_forbidden_tags_from_core_snapshot() {
  // Boundary layers derived directly from `calcit-core.cirru` CodeEntry tags.
  assert_eq!(core_builtin_layer("js-object"), Some(ApiLayer::JsFfiBoundary));
  assert_eq!(core_builtin_layer("JsString"), Some(ApiLayer::JsFfiBoundary));
  assert_eq!(core_builtin_layer("fs:path"), Some(ApiLayer::WasiHostBoundary));
  assert_eq!(core_builtin_layer("FsPath"), Some(ApiLayer::WasiHostBoundary));
  assert_eq!(core_builtin_layer("ffi:task"), Some(ApiLayer::NativeFfiBoundary));
  assert_eq!(core_builtin_layer("FfiResponse"), Some(ApiLayer::NativeFfiBoundary));
  assert_eq!(core_builtin_layer("NativeAsyncCapability"), Some(ApiLayer::NativeFfiBoundary));
  assert_eq!(core_builtin_layer("defmacro"), Some(ApiLayer::CompileTimeMacro));
  assert_eq!(core_builtin_layer("&cirru-type"), Some(ApiLayer::CompileTimeMacro));
  assert_eq!(core_builtin_layer("%{}"), Some(ApiLayer::DynamicBoundary));
  assert_eq!(core_builtin_layer("list?"), Some(ApiLayer::DynamicBoundary));
  assert_eq!(core_builtin_layer("map"), None);

  // Type-ref layers only include data/trait core types, not ordinary functions.
  assert_eq!(classify_type_ref_name("JsString"), Some(ApiLayer::JsFfiBoundary));
  assert_eq!(classify_type_ref_name("calcit.core/JsStringOps"), Some(ApiLayer::JsFfiBoundary));
  assert_eq!(classify_type_ref_name("FsPath"), Some(ApiLayer::WasiHostBoundary));
  assert_eq!(
    classify_type_ref_name("calcit.core/ReadableByteStream"),
    Some(ApiLayer::WasiHostBoundary)
  );
  assert_eq!(classify_type_ref_name("FfiTaskOps"), Some(ApiLayer::NativeFfiBoundary));
  assert_eq!(
    classify_type_ref_name("calcit.core/NativeAsyncCapability"),
    Some(ApiLayer::NativeFfiBoundary)
  );
  assert_eq!(classify_type_ref_name("read-file"), None);

  // Forbidden reflection/open/host-divergent names derived from `:dynamic` and `:non-static-core` tags.
  assert!(is_forbidden_core_reflection_or_open_name("list?"));
  assert!(is_forbidden_core_reflection_or_open_name("%{}"));
  assert!(is_forbidden_core_reflection_or_open_name("&cirru-type"));
  assert!(is_forbidden_core_reflection_or_open_name("data-definition-clause?"));
  assert!(is_forbidden_core_reflection_or_open_name("&get-os"));
  assert!(is_forbidden_core_reflection_or_open_name("format-cirru"));
  assert!(!is_forbidden_core_reflection_or_open_name("&%{}"));
  assert!(!is_forbidden_core_reflection_or_open_name("map"));
}

#[test]
fn deprecated_try_advisory_warns_in_default_mode_and_rejects_in_static_core() {
  let _guard = program::lock_program_test_state();
  let app_ns = "app.try-tighten-test";
  let snapshot = build_test_snapshot_with_ns(
    app_ns,
    "ns app.try-tighten-test",
    &[
      (
        "safe-div",
        "defn safe-div (x)\n  hint-fn $ {} (:args $ [] Number) (:return Number)\n  try\n    do x\n    fn (e) 0",
      ),
      ("unquoted-try", "defn unquoted-try ()\n  quasiquote $ ~ $ try 1 (fn (e) 0)"),
      ("quoted-try", "defn quoted-try ()\n  quasiquote $ try 1 (fn (e) 0)"),
    ],
  );
  let core = load_core_snapshot().expect("load core snapshot");
  let mut data = program::extract_program_data(&core).expect("extract core program");
  data.extend(program::extract_program_data(&snapshot).expect("extract test program"));
  *program::PROGRAM_CODE_DATA.write().expect("program code lock") = data;

  let warnings = RefCell::new(Vec::new());
  let call_stack = CallStackList::default();
  let _ = runner::preprocess::take_advisories();

  // Default mode: emits blocking E_REMOVED_SYNTAX compile-time error.
  runner::preprocess::ensure_ns_def_compiled(app_ns, "safe-div", &warnings, &call_stack)
    .expect("preprocess collects E_REMOVED_SYNTAX as blocking advisory");
  let source = program::lookup_def_code(app_ns, "safe-div").expect("safe-div source");
  let resolved = program::lookup_compiled_def(app_ns, "safe-div")
    .expect("safe-div compiled")
    .preprocessed_code;
  let advisories = check_removed_try_error(app_ns, "safe-div", &source, &resolved);
  assert_eq!(advisories.len(), 1);
  assert_eq!(advisories[0].code(), Some(REMOVED_TRY_ERROR));
  assert!(runner::preprocess::is_blocking_advisory(&advisories[0]));
  assert!(advisories[0].message().contains("Result<T, E>"));
  assert!(advisories[0].message().contains("try-js"));
  assert!(advisories[0].message().contains(":expect-trap"));

  // Core namespaces and synthetic `:tests` wrappers are exempt.
  assert!(check_removed_try_error(calcit::CORE_NS, "safe-div", &source, &resolved).is_empty());
  assert!(check_removed_try_error("calcit.test", "safe-div", &source, &resolved).is_empty());
  assert!(check_removed_try_error(app_ns, "&calcit:test:0", &source, &resolved).is_empty());

  // Executable unquote inside `quasiquote` triggers E_REMOVED_SYNTAX, while template data stays exempt.
  runner::preprocess::ensure_ns_def_compiled(app_ns, "unquoted-try", &warnings, &call_stack).expect("unquoted-try should compile");
  let unquoted_source = program::lookup_def_code(app_ns, "unquoted-try").expect("unquoted-try source");
  let unquoted_resolved = program::lookup_compiled_def(app_ns, "unquoted-try")
    .expect("unquoted-try compiled")
    .preprocessed_code;
  let unquoted_advisories = check_removed_try_error(app_ns, "unquoted-try", &unquoted_source, &unquoted_resolved);
  assert_eq!(unquoted_advisories.len(), 1);
  assert_eq!(unquoted_advisories[0].code(), Some(REMOVED_TRY_ERROR));

  runner::preprocess::ensure_ns_def_compiled(app_ns, "quoted-try", &warnings, &call_stack).expect("quoted-try should compile");
  let quoted_source = program::lookup_def_code(app_ns, "quoted-try").expect("quoted-try source");
  let quoted_resolved = program::lookup_compiled_def(app_ns, "quoted-try")
    .expect("quoted-try compiled")
    .preprocessed_code;
  assert!(check_removed_try_error(app_ns, "quoted-try", &quoted_source, &quoted_resolved).is_empty());

  // Static Core mode: rejects `try` at compile time with E_STATIC_CORE_BOUNDARY.
  let _static_core = StaticCoreModeGuard::enabled();
  let err = validate_definition(app_ns, "safe-div", &source, &resolved, &ScopeTypes::new(), &call_stack)
    .expect_err("static core should reject try");
  assert_eq!(err.code.as_deref(), Some(STATIC_CORE_BOUNDARY_ERROR));
  assert!(err.msg.contains("Result<T, E>"), "unexpected message: {}", err.msg);
  assert!(err.msg.contains("let?"), "unexpected message: {}", err.msg);
  assert!(err.msg.contains(":expect-trap"), "unexpected message: {}", err.msg);
}
