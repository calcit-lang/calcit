use super::*;
use crate::calcit::{Calcit, CalcitErr, CalcitFn, CalcitTypeAnnotation};
use crate::call_stack::CallStackList;
use crate::snapshot::CodeEntry;
use crate::{load_core_snapshot, program, runner, snapshot};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

pub(super) fn build_test_snapshot_with_ns(app_ns: &str, ns_decl: &str, defs: &[(&str, &str)]) -> snapshot::Snapshot {
  let mut snap = load_core_snapshot().expect("embedded core snapshot should load");
  let ns_code = cirru_parser::parse(ns_decl)
    .expect("ns parses")
    .into_iter()
    .next()
    .expect("ns node");
  let mut def_map = HashMap::new();
  for (name, code_str) in defs {
    let mut parsed = cirru_parser::parse(code_str).unwrap_or_else(|e| panic!("def `{name}` parse error: {e}"));
    assert_eq!(parsed.len(), 1, "expected 1 form for def `{name}`");
    let code = parsed.pop().unwrap();
    let entry = CodeEntry::from_code(code);
    def_map.insert((*name).to_owned(), entry);
  }
  snap.files.insert(
    app_ns.to_owned(),
    snapshot::FileInSnapShot {
      ns: snapshot::NsEntry {
        doc: String::new(),
        code: ns_code,
      },
      defs: def_map,
    },
  );
  snap
}

pub(super) fn build_test_snapshot(app_ns: &str, defs: &[(&str, &str)]) -> snapshot::Snapshot {
  build_test_snapshot_with_ns(app_ns, &format!("ns {app_ns}"), defs)
}

pub(super) fn load_test_app_with_ns_and_check(ns_decl: &str, defs_to_check: &[&str], defs: &[(&str, &str)]) -> Result<(), CalcitErr> {
  let _program_guard = program::lock_program_test_state();
  let app_ns = "app.static_core_test";
  let snap = build_test_snapshot_with_ns(app_ns, ns_decl, defs);
  let defs: Vec<String> = defs_to_check.iter().map(|s| (*s).to_owned()).collect();
  std::thread::spawn(move || {
    runner::preprocess::set_project_namespaces(&HashSet::from([app_ns.to_owned()]));
    {
      let mut prgm = program::PROGRAM_CODE_DATA.write().expect("program write lock");
      *prgm = program::extract_program_data(&snap).expect("extract program data");
    }
    program::clear_runtime_caches_for_reload(app_ns.into(), app_ns.into(), true).expect("clear runtime caches");

    let _guard = StaticCoreModeGuard::enabled();
    let warnings: RefCell<Vec<crate::LocatedWarning>> = RefCell::new(vec![]);
    let call_stack = CallStackList::default();
    for def in &defs {
      runner::preprocess::ensure_ns_def_compiled(app_ns, def, &warnings, &call_stack)?;
    }
    Ok(())
  })
  .join()
  .expect("static core test thread should not panic")
}

pub(super) fn load_test_app_and_check(defs_to_check: &[&str], defs: &[(&str, &str)]) -> Result<(), CalcitErr> {
  load_test_app_with_ns_and_check("ns app.static_core_test", defs_to_check, defs)
}

#[test]
fn classifies_all_explicit_architectural_layers() {
  let app_ns = "app.static_core_classify";
  let snap = build_test_snapshot(
    app_ns,
    &[
      ("pure-add", "defn pure-add (a b)\n  fn-type $ Fn Number Number (-> Number)\n  + a b"),
      (
        "pure-string-literal",
        "defn pure-string-literal ()\n  fn-type $ Fn (-> String)\n  , |hello.!",
      ),
      ("double-expr", "defmacro double-expr (x)\n  quasiquote $ + ~x ~x"),
      ("use-js", "defn use-js (x)\n  fn-type $ Fn JsObject (-> Unit)\n  .!log js/console x"),
      (
        "use-wasi",
        "defn use-wasi (x)\n  fn-type $ Fn ReadableByteStream (-> ReadableByteStream)\n  , x",
      ),
      (
        "use-native",
        "defn use-native (x)\n  fn-type $ Fn FfiResource (-> FfiResource)\n  , x",
      ),
      ("use-dyn", "defn use-dyn (x)\n  fn-type $ Fn Dynamic (-> String)\n  , |dyn"),
      (
        "use-open-decode",
        "defn use-open-decode (x)\n  fn-type $ Fn Dynamic (-> String) (:open :decode)\n  , |ok",
      ),
      (
        "use-coerce",
        "defn use-coerce (x)\n  fn-type $ Fn Number (-> String)\n  unsafe-coerce x String",
      ),
      ("use-anon-enum", "defn use-anon-enum ()\n  :: :ok 1"),
      ("use-any-box", "defn use-any-box (x)\n  fn-type $ Fn Number (-> Any)\n  any:box x"),
      (
        "use-js-with-dyn",
        "defn use-js-with-dyn (obj)\n  fn-type $ Fn JsObject (-> Dynamic) (:features :js-ffi)\n  , obj",
      ),
    ],
  );
  let file = snap.files.get(app_ns).expect("app file");
  assert_eq!(
    classify_code_entry(app_ns, "pure-add", file.defs.get("pure-add").unwrap()),
    ApiLayer::StaticCore
  );
  assert_eq!(
    classify_code_entry(app_ns, "pure-string-literal", file.defs.get("pure-string-literal").unwrap()),
    ApiLayer::StaticCore
  );
  assert_eq!(
    classify_code_entry(app_ns, "use-any-box", file.defs.get("use-any-box").unwrap()),
    ApiLayer::StaticCore
  );
  assert_eq!(
    classify_code_entry(app_ns, "double-expr", file.defs.get("double-expr").unwrap()),
    ApiLayer::CompileTimeMacro
  );
  assert_eq!(
    classify_code_entry(app_ns, "use-js", file.defs.get("use-js").unwrap()),
    ApiLayer::JsFfiBoundary
  );
  assert_eq!(
    classify_code_entry(app_ns, "use-js-with-dyn", file.defs.get("use-js-with-dyn").unwrap()),
    ApiLayer::JsFfiBoundary
  );
  assert_eq!(
    classify_code_entry(app_ns, "use-wasi", file.defs.get("use-wasi").unwrap()),
    ApiLayer::WasiHostBoundary
  );
  assert_eq!(
    classify_code_entry(app_ns, "use-native", file.defs.get("use-native").unwrap()),
    ApiLayer::NativeFfiBoundary
  );
  for name in ["use-dyn", "use-open-decode", "use-coerce", "use-anon-enum"] {
    assert_eq!(
      classify_code_entry(app_ns, name, file.defs.get(name).unwrap()),
      ApiLayer::DynamicBoundary,
      "{name} should classify as dynamic-boundary"
    );
  }

  assert_eq!(
    classify_special_builtin("calcit.core", "to-js-data", &["js-ffi"]),
    ApiLayer::JsFfiBoundary
  );
  assert_eq!(
    classify_special_builtin("calcit.core", "defstruct", &["macro", "data"]),
    ApiLayer::CompileTimeMacro
  );
  assert_eq!(
    classify_special_builtin("calcit.core", "read-stdin-text", &["wasi", "io"]),
    ApiLayer::WasiHostBoundary
  );
  assert_eq!(
    classify_special_builtin("calcit.core", "ffi:task", &["ffi", "native"]),
    ApiLayer::NativeFfiBoundary
  );
  assert_eq!(classify_special_builtin("calcit.core", "range", &["list"]), ApiLayer::StaticCore);
  for dyn_name in ["&get-def-schema", "unsafe-coerce", "&type-of", "::"] {
    assert_eq!(
      classify_special_builtin("calcit.core", dyn_name, &[]),
      ApiLayer::DynamicBoundary,
      "calcit.core/{dyn_name} should classify as dynamic-boundary"
    );
  }
  assert_eq!(
    core_builtin_layer("try-decode-map-as"),
    None,
    "closed DataShapeGraph codec remains static-core"
  );
  assert_eq!(core_builtin_layer("map"), None, "calcit.core/map remains static-core");
}

#[test]
fn classifies_unannotated_defref_as_dynamic_boundary() {
  let app_ns = "app.static_core_alias_classify";
  let snap = build_test_snapshot_with_ns(
    app_ns,
    "ns app.static_core_alias_classify\n  :require\n    calcit.core :as c",
    &[
      (
        "aliased-list?",
        "defn aliased-list? (xs)\n  fn-type $ Fn (List Number) (-> Bool)\n  c/list? xs",
      ),
      (
        "qualified-list?",
        "defn qualified-list? (xs)\n  fn-type $ Fn (List Number) (-> Bool)\n  calcit.core/list? xs",
      ),
      (
        "aliased-map",
        "defn aliased-map (xs)\n  fn-type $ Fn (List Number) (-> (List Number))\n  c/map xs inc",
      ),
      ("*unannotated", "defref *unannotated $ {}"),
      ("*closed", "defref *closed 0"),
    ],
  );
  let file = snap.files.get(app_ns).expect("app file");
  let mut closed = file.defs.get("*closed").unwrap().clone();
  closed.schema =
    snapshot::parse_schema_annotation_for_write(&cirru_parser::parse("Ref Number").unwrap().pop().unwrap()).expect("valid schema");
  assert_eq!(
    classify_code_entry(app_ns, "qualified-list?", file.defs.get("qualified-list?").unwrap()),
    ApiLayer::DynamicBoundary,
    "qualified reflective builtin"
  );
  assert_eq!(
    classify_code_entry(app_ns, "aliased-map", file.defs.get("aliased-map").unwrap()),
    ApiLayer::StaticCore,
    "closed builtins stay static-core"
  );
  assert_eq!(
    classify_code_entry(app_ns, "*unannotated", file.defs.get("*unannotated").unwrap()),
    ApiLayer::DynamicBoundary,
    "unannotated defref falls back to Dynamic"
  );
  assert_eq!(
    classify_code_entry(app_ns, "*closed", &closed),
    ApiLayer::StaticCore,
    "an explicit closed Ref schema stays static-core"
  );
}

#[test]
fn static_core_accepts_closed_nominal_types_unions_traits_and_macros() {
  let res = load_test_app_and_check(
    &[
      "Point",
      "Color",
      "Value",
      "Renderable",
      "Point-Renderable",
      "id-alias",
      "render-point",
      "render-value",
      "twice-inc",
    ],
    &[
      ("Point", "defstruct Point (:x Number) (:y Number) (:impls Renderable)"),
      ("Color", "defenum Color (:red) (:rgb Number Number Number)"),
      ("Value", "defunion Value Number String Point"),
      ("NumAlias", "deftype NumAlias 'Number"),
      ("Renderable", "deftrait Renderable (.render $ Fn Self (-> String))"),
      (
        "Point-Renderable",
        "defimpl Point Renderable\n  .render $ fn (s)\n    fn-type $ Fn Point (-> String)\n    to-string (:x s)",
      ),
      ("twice-inc", "defmacro twice-inc (x)\n  quasiquote $ + ~x ~x"),
      ("id-alias", "defn id-alias (v)\n  fn-type $ Fn NumAlias (-> Number)\n  twice-inc v"),
      (
        "render-point",
        "defn render-point (p)\n  fn-type $ Fn Point (-> String)\n  .render p",
      ),
      (
        "render-value",
        "defn render-value (v)\n  fn-type $ Fn Value (-> String)\n  match v\n    (Number n) (to-string n)\n    (String s) s\n    (Point p) (.render p)",
      ),
    ],
  );
  assert!(res.is_ok(), "pure Static Core nominal/union/trait/macro program failed: {res:?}");
}

#[test]
fn static_core_rejects_host_boundaries_reflection_and_unproven_dynamic() {
  let cases = [
    (
      "js global and method",
      "bad-js",
      "defn bad-js (x)\n  fn-type $ Fn String (-> Unit)\n  .!log js/console x",
    ),
    (
      "js-cast",
      "bad-cast",
      "defn bad-cast (x)\n  fn-type $ Fn String (-> JsObject)\n  js-cast x JsObject",
    ),
    (
      "try-js-cast",
      "bad-try-cast",
      "defn bad-try-cast (x)\n  fn-type $ Fn String (-> (Option JsObject))\n  try-js-cast x JsObject",
    ),
    (
      "js-ffi feature tag",
      "bad-feature",
      "defn bad-feature (x)\n  fn-type $ Fn String (-> String) (:features :js-ffi)\n  , x",
    ),
    (
      "to-js-data core boundary helper",
      "bad-to-js",
      "defn bad-to-js (x)\n  fn-type $ Fn String (-> Dynamic)\n  to-js-data x",
    ),
    (
      "wasi FsPath boundary",
      "bad-wasi",
      "defn bad-wasi ()\n  fn-type $ Fn (-> String)\n  let ((p $ FsPath :value |foo.txt))\n    match (.read-text p)\n      (:ok s) s\n      (:err e) e",
    ),
    (
      "native FfiResource type",
      "bad-native",
      "defn bad-native (x)\n  fn-type $ Fn FfiResource (-> FfiResource)\n  , x",
    ),
    (
      "unproven Dynamic schema",
      "bad-dynamic",
      "defn bad-dynamic (x)\n  fn-type $ Fn Dynamic (-> String)\n  , |nope",
    ),
    (
      "runtime reflection even with (:open :reflect)",
      "bad-reflect",
      "defn bad-reflect (x)\n  fn-type $ Fn (List Number) (-> Bool) (:open :reflect)\n  list? x",
    ),
    (
      "unsafe-coerce",
      "bad-coerce",
      "defn bad-coerce (x)\n  fn-type $ Fn Number (-> String)\n  unsafe-coerce x String",
    ),
    (
      "try exception handling",
      "bad-try",
      "defn bad-try ()\n  fn-type $ Fn (-> Number)\n  try\n    + 1 2\n    fn (_e) 0",
    ),
    (
      "runtime eval",
      "bad-eval",
      "defn bad-eval ()\n  fn-type $ Fn (-> Number)\n  eval $ quote 1",
    ),
    (
      "bare nil literal",
      "bad-nil-lit",
      "defn bad-nil-lit ()\n  fn-type $ Fn (-> Unit)\n  let ((_x nil))\n    , &unit",
    ),
    (
      "legacy Nil type annotation",
      "bad-nil-type",
      "defn bad-nil-type (x)\n  fn-type $ Fn Nil (-> Unit)\n  , &unit",
    ),
    (
      "anonymous untyped enum constructor ::",
      "bad-anon-enum",
      "defn bad-anon-enum ()\n  fn-type $ Fn (-> Number)\n  let ((e $ :: :ok 1))\n    , 1",
    ),
    (
      "&turn-tag runtime interning",
      "bad-turn-tag",
      "defn bad-turn-tag (s)\n  fn-type $ Fn String (-> Tag)\n  &turn-tag s",
    ),
    (
      "&try-parse-cirru open parser",
      "bad-parse-cirru",
      "defn bad-parse-cirru ()\n  fn-type $ Fn (-> String)\n  &try-parse-cirru Result \"|a b\"\n  , |done",
    ),
    ("unannotated defref", "*bad-unannotated-ref", "defref *bad-unannotated-ref $ {}"),
  ];

  for (label, def, code) in cases {
    let err = match load_test_app_and_check(&[def], &[(def, code)]) {
      Ok(()) => panic!("{label} unexpectedly passed under Static Core"),
      Err(err) => err,
    };
    let expected_code = match def {
      "bad-eval" => "E_REMOVED_SYNTAX",
      "bad-nil-lit" => crate::snapshot::NIL_LITERAL_FORBIDDEN_ERROR,
      "bad-nil-type" => crate::snapshot::NIL_TYPE_FORBIDDEN_ERROR,
      _ => STATIC_CORE_BOUNDARY_ERROR,
    };
    assert_eq!(
      err.code.as_deref(),
      Some(expected_code),
      "{label} returned wrong error code: {err:?}"
    );
  }

  // The nil case keeps a closed signature, so only the literal can fail it.
  let nil_err = load_test_app_and_check(
    &["bad-nil-lit"],
    &[(
      "bad-nil-lit",
      "defn bad-nil-lit ()\n  fn-type $ Fn (-> Unit)\n  let ((_x nil))\n    , &unit",
    )],
  )
  .expect_err("bare nil literal must fail");
  assert!(
    format!("{nil_err:?}").contains("bare `nil` literal"),
    "expected the literal-specific reason: {nil_err:?}"
  );
  let unit_ok = load_test_app_and_check(
    &["ok-unit-let"],
    &[(
      "ok-unit-let",
      "defn ok-unit-let ()\n  fn-type $ Fn (-> Unit)\n  let ((_x &unit))\n    , &unit",
    )],
  );
  assert!(unit_ok.is_ok(), "&unit binding must pass Static Core: {unit_ok:?}");
}

#[test]
fn static_core_allows_defunion_match_on_buffer_ref_and_cirru_quote_but_rejects_user_calls() {
  let ok_res = load_test_app_and_check(
    &["BufOrNum", "RefOrNum", "QuoteOrNum", "read-buf", "read-ref", "read-quote"],
    &[
      ("BufOrNum", "defunion BufOrNum Number Buffer"),
      ("RefOrNum", "defunion RefOrNum Number (Ref Number)"),
      ("QuoteOrNum", "defunion QuoteOrNum Number CirruQuote"),
      (
        "read-buf",
        "defn read-buf (v)\n  fn-type $ Fn BufOrNum (-> Number)\n  match v\n    (Number n) n\n    (Buffer b) 0",
      ),
      (
        "read-ref",
        "defn read-ref (v)\n  fn-type $ Fn RefOrNum (-> Number)\n  match v\n    (Number n) n\n    (Ref r) @r",
      ),
      (
        "read-quote",
        "defn read-quote (v)\n  fn-type $ Fn QuoteOrNum (-> Number)\n  match v\n    (Number n) n\n    (CirruQuote _q) 1",
      ),
    ],
  );
  assert!(ok_res.is_ok(), "defunion match on Buffer/Ref/CirruQuote failed: {ok_res:?}");

  for (label, def, code) in [
    (
      "explicit buffer? call",
      "bad-buf-pred",
      "defn bad-buf-pred (x)\n  fn-type $ Fn Buffer (-> Bool)\n  buffer? x",
    ),
    (
      "explicit qualified ref? call",
      "bad-ref-pred",
      "defn bad-ref-pred (x)\n  fn-type $ Fn (Ref Number) (-> Bool)\n  calcit.core/ref? x",
    ),
    (
      "explicit cirru-quote? call",
      "bad-quote-pred",
      "defn bad-quote-pred (x)\n  fn-type $ Fn CirruQuote (-> Bool)\n  cirru-quote? x",
    ),
  ] {
    let err = load_test_app_and_check(&[def], &[(def, code)]).expect_err(label);
    assert_eq!(err.code.as_deref(), Some(STATIC_CORE_BOUNDARY_ERROR), "{label}: {err:?}");
  }

  let err = load_test_app_and_check(
    &["RefOrNum", "bad-match-arm-pred"],
    &[
      ("RefOrNum", "defunion RefOrNum Number (Ref Number)"),
      (
        "bad-match-arm-pred",
        "defn bad-match-arm-pred (v)\n  fn-type $ Fn RefOrNum (-> Bool)\n  match v\n    (Number _n) false\n    (Ref r) (ref? r)",
      ),
    ],
  )
  .expect_err("explicit ref? inside defunion match arm body");
  assert_eq!(err.code.as_deref(), Some(STATIC_CORE_BOUNDARY_ERROR), "{err:?}");
}

#[test]
fn static_core_rejects_nested_hint_fn_calcit_fn_contracts_unix_time_qualified_procs_and_js_imports() {
  let nested_ok = load_test_app_and_check(
    &["nested-good"],
    &[(
      "nested-good",
      "defn nested-good ()\n  fn-type $ Fn (-> Number)\n  let ((f $ fn (x)\n      fn-type $ Fn Number (-> Number)\n      + x 1))\n    f 2",
    )],
  );
  assert!(nested_ok.is_ok(), "valid closed nested fn failed: {nested_ok:?}");

  let bad_cases = [
    (
      "nested fn fn-type with Dynamic",
      "ns app.static_core_test",
      "bad-nested-dyn",
      "defn bad-nested-dyn ()\n  fn-type $ Fn (-> Unit)\n  let ((f $ fn (x)\n      fn-type $ Fn Dynamic (-> String)\n      , |ok))\n    , &unit",
    ),
    (
      "nested fn fn-type with :features :js-ffi",
      "ns app.static_core_test",
      "bad-nested-js-ffi",
      "defn bad-nested-js-ffi ()\n  fn-type $ Fn (-> Unit)\n  let ((f $ fn (x)\n      fn-type $ Fn String (-> String) (:features :js-ffi)\n      , x))\n    , &unit",
    ),
    (
      "unix-time-ms proc",
      "ns app.static_core_test",
      "bad-unix-time",
      "defn bad-unix-time ()\n  fn-type $ Fn (-> Number)\n  unix-time-ms",
    ),
    (
      "qualified calcit.core/list? proc",
      "ns app.static_core_test",
      "bad-qualified-listq",
      "defn bad-qualified-listq (xs)\n  fn-type $ Fn (List Number) (-> Bool)\n  calcit.core/list? xs",
    ),
    (
      "aliased calcit.core :as c list? proc",
      "ns app.static_core_test\n  :require\n    calcit.core :as c",
      "bad-aliased-listq",
      "defn bad-aliased-listq (xs)\n  fn-type $ Fn (List Number) (-> Bool)\n  c/list? xs",
    ),
    (
      "plain JS module import call (|fs :as fs)",
      "ns app.static_core_test\n  :require\n    |fs :as fs",
      "bad-js-module-as",
      "defn bad-js-module-as (p)\n  fn-type $ Fn String (-> Bool)\n  fs/existsSync p",
    ),
    (
      "plain JS module import call (|node:fs :as fs)",
      "ns app.static_core_test\n  :require\n    |node:fs :as fs",
      "bad-js-module-node-as",
      "defn bad-js-module-node-as (p)\n  fn-type $ Fn String (-> Bool)\n  fs/existsSync p",
    ),
    (
      "plain JS module import call (\"\\\"fs\" :as fs)",
      "ns app.static_core_test\n  :require\n    \"\\\"fs\" :as fs",
      "bad-js-module-quoted",
      "defn bad-js-module-quoted (p)\n  fn-type $ Fn String (-> Bool)\n  fs/existsSync p",
    ),
    (
      "plain JS module refer import (|fs :refer (existsSync))",
      "ns app.static_core_test\n  :require\n    |fs :refer $ existsSync",
      "bad-js-module-refer",
      "defn bad-js-module-refer (p)\n  fn-type $ Fn String (-> Bool)\n  existsSync p",
    ),
    (
      "plain JS module default import (|fs :default fs)",
      "ns app.static_core_test\n  :require\n    |fs :default fs",
      "bad-js-module-default",
      "defn bad-js-module-default (p)\n  fn-type $ Fn String (-> Bool)\n  fs p",
    ),
  ];

  for (label, ns_decl, def, code) in bad_cases {
    let err = load_test_app_with_ns_and_check(ns_decl, &[def], &[(def, code)]).expect_err(label);
    assert_eq!(err.code.as_deref(), Some(STATIC_CORE_BOUNDARY_ERROR), "{label}: {err:?}");
  }
}

#[test]
fn static_core_checks_structural_open_families_and_calcit_fn_types() {
  let fresh_dyn_fn = Arc::new(CalcitTypeAnnotation::DynFn);
  assert_eq!(fresh_dyn_fn.open_family_name(), None);
  assert!(
    find_non_static_core_type_reason(&fresh_dyn_fn, &mut HashSet::new()).is_some(),
    "structural DynFn must be rejected"
  );

  let fresh_any_struct = Arc::new(CalcitTypeAnnotation::OpenFamily(crate::calcit::OpenTypeFamily::Struct));
  assert_eq!(fresh_any_struct.open_family_name(), None);
  assert!(
    find_non_static_core_type_reason(&fresh_any_struct, &mut HashSet::new()).is_some(),
    "structural Custom(:struct) must be rejected"
  );

  let base_fn = CalcitFn {
    name: Arc::from("inner"),
    def_ns: Arc::from("app.test"),
    def_ref: None,
    usage: Default::default(),
    scope: Arc::new(crate::calcit::CalcitScope::default()),
    args: Arc::new(crate::calcit::CalcitFnArgs::Args(vec![])),
    call_shape: crate::calcit::CalcitFnCallShape::fixed(0),
    body: vec![Calcit::Unit],
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    return_type: Arc::new(CalcitTypeAnnotation::Unit),
    arg_types: vec![],
    rest_type: None,
  };

  let mut bad_arg_fn = base_fn.clone();
  bad_arg_fn.arg_types = vec![fresh_dyn_fn];
  assert!(find_non_static_core_fn_reason(&bad_arg_fn, "app.test", "outer", None).is_some());

  let mut bad_rest_fn = base_fn.clone();
  bad_rest_fn.rest_type = Some(Arc::new(CalcitTypeAnnotation::Dynamic));
  assert!(find_non_static_core_fn_reason(&bad_rest_fn, "app.test", "outer", None).is_some());

  let mut bad_ret_fn = base_fn;
  bad_ret_fn.return_type = fresh_any_struct;
  assert!(find_non_static_core_fn_reason(&bad_ret_fn, "app.test", "outer", None).is_some());
}

#[test]
fn static_core_mode_guard_restores_mode_only_when_last_guard_drops() {
  let _program_guard = program::lock_program_test_state();
  assert!(!static_core_mode());
  let g1 = StaticCoreModeGuard::enabled();
  assert!(static_core_mode());
  let g2 = StaticCoreModeGuard::enabled();
  assert!(static_core_mode());
  drop(g1);
  assert!(static_core_mode(), "mode must remain enabled while g2 is still live");
  drop(g2);
  assert!(!static_core_mode(), "mode must be restored once last guard drops");
}

#[test]
fn classifies_wasi_native_trait_methods_and_shadowed_bindings_accurately() {
  let app_ns = "app.static_core_layers";
  let snap = build_test_snapshot(
    app_ns,
    &[
      (
        "use-fspath",
        "defn use-fspath ()\n  fn-type $ Fn (-> String)\n  let ((p $ FsPath :value |a.txt))\n    , |a.txt",
      ),
      (
        "use-fspath-ctor",
        "defn use-fspath-ctor ()\n  fn-type $ Fn (-> String)\n  .to-string (fs:path |a.txt)",
      ),
      (
        "use-fspath-fn",
        "defn use-fspath-fn (p)\n  fn-type $ Fn String (-> String)\n  fs-path:to-string (calcit.core/fs:path p)",
      ),
      ("use-stdin", "defn use-stdin ()\n  fn-type $ Fn (-> Dynamic)\n  read-stdin-text"),
      (
        "use-args",
        "defn use-args ()\n  fn-type $ Fn (-> (List String))\n  calcit.core/get-args",
      ),
      (
        "use-env",
        "defn use-env (k)\n  fn-type $ Fn String (-> (Option String))\n  get-env k",
      ),
      ("use-wait", "defn use-wait ()\n  fn-type $ Fn (-> Unit)\n  wait-ms 10"),
      ("use-rand", "defn use-rand ()\n  fn-type $ Fn (-> Dynamic)\n  secure-random-bytes 4"),
      ("use-mono", "defn use-mono ()\n  fn-type $ Fn (-> Number)\n  &monotonic-time-ms"),
      (
        "use-ffi-task",
        "defn use-ffi-task (t)\n  fn-type $ Fn String (-> Unit)\n  ffi-task:cancel t",
      ),
      (
        "use-ffi-resp",
        "defn use-ffi-resp (r)\n  fn-type $ Fn String (-> Unit)\n  calcit.core/ffi-response:resolve r |ok",
      ),
      (
        "shadowed-exists",
        "defn shadowed-exists (exists?)\n  fn-type $ Fn Bool (-> Bool)\n  , exists?",
      ),
      (
        "local-let-exists",
        "defn local-let-exists ()\n  fn-type $ Fn Bool\n  let ((exists? true))\n    , exists?",
      ),
      (
        "real-js-exists",
        "defn real-js-exists ()\n  fn-type $ Fn (-> Bool)\n  exists? js/window",
      ),
      ("JsTrait", "deftrait JsTrait (.log $ Fn Self JsObject (-> Unit))"),
    ],
  );
  let file = snap.files.get(app_ns).expect("app file");
  for name in [
    "use-fspath",
    "use-fspath-ctor",
    "use-fspath-fn",
    "use-stdin",
    "use-args",
    "use-env",
    "use-wait",
    "use-rand",
    "use-mono",
  ] {
    assert_eq!(
      classify_code_entry(app_ns, name, file.defs.get(name).unwrap()),
      ApiLayer::WasiHostBoundary,
      "{name} should classify as wasi-host-boundary"
    );
  }
  for name in ["use-ffi-task", "use-ffi-resp"] {
    assert_eq!(
      classify_code_entry(app_ns, name, file.defs.get(name).unwrap()),
      ApiLayer::NativeFfiBoundary,
      "{name} should classify as native-ffi-boundary"
    );
  }
  assert_eq!(
    classify_code_entry(app_ns, "shadowed-exists", file.defs.get("shadowed-exists").unwrap()),
    ApiLayer::StaticCore
  );
  assert_eq!(
    classify_code_entry(app_ns, "local-let-exists", file.defs.get("local-let-exists").unwrap()),
    ApiLayer::StaticCore
  );
  assert_eq!(
    classify_code_entry(app_ns, "real-js-exists", file.defs.get("real-js-exists").unwrap()),
    ApiLayer::JsFfiBoundary
  );
  assert_eq!(
    classify_code_entry(app_ns, "JsTrait", file.defs.get("JsTrait").unwrap()),
    ApiLayer::JsFfiBoundary
  );

  for core_name in ["read-file", "&read-file", "write-file", "read-dir", "&read-dir", "try-read-dir"] {
    assert_eq!(
      core_builtin_layer(core_name),
      Some(ApiLayer::WasiHostBoundary),
      "{core_name} should be wasi-host-boundary"
    );
  }

  let js_trait = Arc::new(crate::calcit::CalcitTrait {
    runtime_id: None,
    name: cirru_edn::EdnTag::from("HostTrait"),
    definition_ref: Some(Arc::from("app.test/HostTrait")),
    associated_types: Arc::new(vec![]),
    methods: Arc::new(vec![cirru_edn::EdnTag::from("send")]),
    method_types: Arc::new(vec![Arc::new(CalcitTypeAnnotation::Fn(Arc::new(
      crate::calcit::CalcitFnTypeAnnotation {
        open_reason: Default::default(),
        cases: Default::default(),
        guard: None,
        runtime_arity: None,
        generics: Arc::new(vec![]),
        where_bounds: Arc::new(vec![]),
        arg_types: vec![Arc::new(CalcitTypeAnnotation::JsObject)],
        return_type: Arc::new(CalcitTypeAnnotation::Unit),
        fn_kind: crate::calcit::SchemaKind::Fn,
        rest_type: None,
        features: Arc::new(HashSet::new()),
      },
    )))]),
    member_kinds: Arc::new(vec![crate::calcit::CalcitTraitMemberKind::Method]),
    requires: Arc::new(vec![]),
    defaults: Arc::new(vec![None]),
  });
  assert_eq!(
    classify_schema_boundary(&CalcitTypeAnnotation::trait_bound(js_trait.clone()), &mut HashSet::new(), true),
    Some(ApiLayer::JsFfiBoundary)
  );
  assert_eq!(
    classify_schema_boundary(&CalcitTypeAnnotation::DynTrait(js_trait), &mut HashSet::new(), true),
    Some(ApiLayer::JsFfiBoundary)
  );
}

#[test]
fn retired_open_parse_primitives_report_removed_core_function() {
  let _program_guard = program::lock_program_test_state();
  let app_ns = "app.static_core_removed_open_parse_test";
  let snap = build_test_snapshot(
    app_ns,
    &[
      (
        "bad-edn-prim",
        "defn bad-edn-prim ()\n  fn-type $ Fn (-> String)\n  &try-parse-cirru-edn Result \"|do 1\"\n  , |done",
      ),
      (
        "bad-json-prim",
        "defn bad-json-prim ()\n  fn-type $ Fn (-> String)\n  &try-parse-json Result \"|1\"\n  , |done",
      ),
    ],
  );
  runner::preprocess::set_project_namespaces(&HashSet::from([app_ns.to_owned()]));
  {
    let mut prgm = program::PROGRAM_CODE_DATA.write().expect("program write lock");
    *prgm = program::extract_program_data(&snap).expect("extract program data");
  }
  program::clear_runtime_caches_for_reload(app_ns.into(), app_ns.into(), true).expect("clear runtime caches");

  for (name, def, expected_hint) in [
    ("&try-parse-cirru-edn", "bad-edn-prim", "edn:parse"),
    ("&try-parse-json", "bad-json-prim", "json:parse"),
  ] {
    let warnings: RefCell<Vec<crate::LocatedWarning>> = RefCell::new(vec![]);
    let call_stack = CallStackList::default();
    let res = runner::preprocess::ensure_ns_def_compiled(app_ns, def, &warnings, &call_stack);
    let warning_list = warnings.borrow();
    let found = match &res {
      Err(err) => err.code.as_deref() == Some("E_REMOVED_CORE_FUNCTION") && err.msg.contains(expected_hint),
      Ok(()) => warning_list
        .iter()
        .any(|w| w.code() == Some("E_REMOVED_CORE_FUNCTION") && w.message().contains(expected_hint)),
    };
    assert!(
      found,
      "{name} must report E_REMOVED_CORE_FUNCTION suggesting `{expected_hint}`; res={res:?}, warnings={warning_list:?}"
    );
  }
}
