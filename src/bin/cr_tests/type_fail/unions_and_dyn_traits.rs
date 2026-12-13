use super::super::*;
use super::*;

#[test]
fn union_slot_enum_literal_requires_a_unique_variant() {
  run_with_large_stack(|| {
    injection::inject_platform_apis();
    let _strict = StrictTypesReset::enabled();
    for (remote, payload, expected_ok) in [
      ("(:remote String)", "true", true),
      ("(:states (List String) Bool)", "true", false),
      ("(:remote String)", "|wrong", false),
      ("(:remote String)", "true false", false),
      ("(:remote String)", "(source)", false),
    ] {
      builtins::effects::init_effects_states();
      let code = format!(
        "def slot $ deftype-slot :op\n\ndefenum Local $ :states (List String) Bool\n\ndefenum Remote {remote}\n\ndef Ui $ defunion Ui Local Remote\n\ndefn source () true\n\ndef Handler $ fn (d!) &unit\n\ndefstruct Props $ :on-click $ quote (JsNullish app.main/Handler)\n\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  , slot\n    Props :on-click $ fn (d!)\n      d! $ :: :states ([] |a) {payload}\n    , &unit"
      );
      let mut file = snapshot::create_file_from_snippet(&code).expect("fixture should parse");
      let schema = cirru_parser::parse("Fn\n  Fn *op $ -> Unit\n  -> Unit").unwrap().remove(0);
      file.defs.get_mut("Handler").unwrap().schema = snapshot::parse_schema_annotation_for_write(&schema).unwrap();
      let open_schema = cirru_parser::parse("Fn (-> Dynamic) (:open :decode)").unwrap().remove(0);
      file.defs.get_mut("source").unwrap().schema = snapshot::parse_schema_annotation_for_write(&open_schema).unwrap();
      let mut snapshot = snapshot::Snapshot::default();
      snapshot.files.insert("app.main".to_owned(), file);
      snapshot
        .entries
        .get_mut("default")
        .unwrap()
        .type_slots
        .insert("op".to_owned(), "app.main/Ui".to_owned());
      let entries = prepare_snapshot_entries(snapshot);
      let result = run_check_only(&entries);
      assert_eq!(result.is_ok(), expected_ok, "remote={remote}, payload={payload}: {result:?}");
    }
  });
}

#[test]
fn union_argument_literal_checks_payload_for_named_functions() {
  run_with_large_stack(|| {
    injection::inject_platform_apis();
    let _strict = StrictTypesReset::enabled();
    let _no_audit = ProofAuditReset::disabled();
    for (payload, expected_ok) in [("true", true), ("|wrong", false), ("true false", false), ("(source)", false)] {
      builtins::effects::init_effects_states();
      let code = format!(
        "defenum Local (:states Bool)\n\ndefenum Remote (:other String)\n\ndef Ui $ defunion Ui Local Remote\n\ndefn source () true\n\ndefn accept (value) &unit\n\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  accept $ :: :states {payload}\n  , &unit"
      );
      let mut file = snapshot::create_file_from_snippet(&code).expect("fixture should parse");
      let schema = cirru_parser::parse("Fn Ui (-> Unit)").unwrap().remove(0);
      file.defs.get_mut("accept").unwrap().schema = snapshot::parse_schema_annotation_for_write(&schema).unwrap();
      let open_schema = cirru_parser::parse("Fn (-> Dynamic) (:open :decode)").unwrap().remove(0);
      file.defs.get_mut("source").unwrap().schema = snapshot::parse_schema_annotation_for_write(&open_schema).unwrap();
      let mut snapshot = snapshot::Snapshot::default();
      snapshot.files.insert("app.main".to_owned(), file);
      let entries = prepare_snapshot_entries(snapshot);
      let result = run_check_only(&entries);
      assert_eq!(result.is_ok(), expected_ok, "payload={payload}: {result:?}");
    }
  });
}

#[test]
fn union_external_object_trait_accepts_and_narrows() {
  run_with_large_stack(|| {
    injection::inject_platform_apis();
    let _strict = StrictTypesReset::enabled();
    let _no_audit = ProofAuditReset::disabled();

    let host_lib = r#"
defexternal BlobHost
  :target :browser
  :size Number
  :type String

defexternal FileHost
  :target :browser
  requires BlobHost
  :name String
"#;

    let app_code = r#"
ns app.main
  :require
    js-ffi.browser :refer $ BlobHost FileHost

defunion UploadFile String js-ffi.browser/BlobHost

defn describe-upload (file)
  hint-fn $ Fn UploadFile (-> String) (:features :js-ffi)
  match file
    (String path) path
    (BlobHost blob) (blob :type)

defn describe-qualified (file)
  hint-fn $ Fn UploadFile (-> String) (:features :js-ffi)
  match file
    (String path) path
    (js-ffi.browser/BlobHost blob) (blob :type)

defn accept-upload (file)
  hint-fn $ Fn UploadFile (-> String)
  match file
    (String path) path
    (BlobHost _blob) |blob

defn pass-file-host (f)
  hint-fn $ Fn FileHost (-> String)
  accept-upload f

defn main! ()
  hint-fn $ Fn (-> Unit)
  describe-upload |local.txt
  describe-qualified |local.txt
  accept-upload |local.txt
  , pass-file-host
  , &unit
"#;

    let build_snapshot = |target: Option<snapshot::SnapshotTarget>| {
      builtins::effects::init_effects_states();
      let mut snap = snapshot::Snapshot::default();
      snap.files.insert(
        "js-ffi.browser".to_owned(),
        snapshot::create_file_from_snippet(host_lib).expect("host lib should parse"),
      );
      snap.files.insert(
        "app.main".to_owned(),
        snapshot::create_file_from_snippet(app_code).expect("app code should parse"),
      );
      let entry = snap.entries.get_mut("default").expect("default entry");
      entry.mode = snapshot::SnapshotRunMode::Js;
      entry.target = target;
      snap
    };

    struct CodegenModeReset(bool);
    impl Drop for CodegenModeReset {
      fn drop(&mut self) {
        calcit::codegen::set_codegen_mode(self.0);
      }
    }
    let _js_mode = {
      let prev = calcit::codegen::codegen_mode();
      calcit::codegen::set_codegen_mode(true);
      CodegenModeReset(prev)
    };

    // Browser target: full check including browser-targeted external field access passes.
    let browser_entries = prepare_snapshot_entries(build_snapshot(Some(snapshot::SnapshotTarget::Browser)));
    run_check_only(&browser_entries).expect("browser entry should accept defunion with external-object trait and match narrowing");

    // Node target: using UploadFile without invoking browser-only host operations passes (#2903).
    let node_app = r#"
ns app.main
  :require
    js-ffi.browser :refer $ BlobHost FileHost

defunion UploadFile String js-ffi.browser/BlobHost

defn accept-upload (file)
  hint-fn $ Fn UploadFile (-> String)
  match file
    (String path) path
    (BlobHost _blob) |blob

defn pass-file-host (f)
  hint-fn $ Fn FileHost (-> String)
  accept-upload f

defn main! ()
  hint-fn $ Fn (-> Unit)
  accept-upload |local.txt
  , &unit
"#;
    builtins::effects::init_effects_states();
    let mut node_snap = snapshot::Snapshot::default();
    node_snap.files.insert(
      "js-ffi.browser".to_owned(),
      snapshot::create_file_from_snippet(host_lib).expect("host lib should parse"),
    );
    node_snap.files.insert(
      "app.main".to_owned(),
      snapshot::create_file_from_snippet(node_app).expect("node app should parse"),
    );
    let node_entry = node_snap.entries.get_mut("default").expect("default entry");
    node_entry.mode = snapshot::SnapshotRunMode::Js;
    node_entry.target = Some(snapshot::SnapshotTarget::Node);
    let node_entries = prepare_snapshot_entries(node_snap);
    run_check_only(&node_entries).expect("node entry should accept defunion referencing browser external-object trait");
  });
}

#[test]
fn union_external_object_trait_rejects_invalid_and_overlapping() {
  run_with_large_stack(|| {
    injection::inject_platform_apis();
    let _strict = StrictTypesReset::enabled();
    let _no_audit = ProofAuditReset::disabled();

    let host_lib = r#"
defexternal BlobHost
  :size Number
  :type String

defexternal FileHost
  requires BlobHost
  :name String

defexternal OtherHost
  :id String

deftrait OrdinaryTrait
  .label $ Fn Self (-> String)
"#;

    let check_case = |label: &str, app_code: &str, expected_code: &str| {
      builtins::effects::init_effects_states();
      let mut snap = snapshot::Snapshot::default();
      snap.files.insert(
        "js-ffi.browser".to_owned(),
        snapshot::create_file_from_snippet(host_lib).expect("host lib should parse"),
      );
      snap.files.insert(
        "app.main".to_owned(),
        snapshot::create_file_from_snippet(app_code).expect("app code should parse"),
      );
      let entries = prepare_snapshot_entries(snap);
      if matches!(expected_code, "E_FN_ARG_TYPE_MISMATCH" | "E_HOST_VALUE_EQUALITY") {
        let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);
        let _ = runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default());
        let warnings = warnings.borrow();
        assert!(
          warnings.iter().any(|warning| warning.code() == Some(expected_code)),
          "{label} should report {expected_code}: {warnings:?}"
        );
      } else {
        let err = run_check_only(&entries).expect_err(label);
        assert!(err.contains(expected_code), "{label} should report {expected_code}: {err}");
      }
    };

    // 1. Ordinary non-external trait stays rejected.
    check_case(
      "ordinary trait in defunion",
      "ns app.main\n  :require\n    js-ffi.browser :refer $ OrdinaryTrait\n\ndefunion Bad String OrdinaryTrait\n\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  , Bad\n  , &unit",
      "E_UNION_MEMBER_INVALID",
    );

    // 2. Two distinct external-object traits share runtime kind :js-object -> rejected.
    check_case(
      "two external-object traits",
      "ns app.main\n  :require\n    js-ffi.browser :refer $ BlobHost OtherHost\n\ndefunion TwoHosts BlobHost OtherHost\n\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  , TwoHosts\n  , &unit",
      "E_UNION_MEMBER_INVALID",
    );

    // 3. Parent + child external-object traits overlap -> rejected.
    check_case(
      "parent and child external-object traits",
      "ns app.main\n  :require\n    js-ffi.browser :refer $ BlobHost FileHost\n\ndefunion SubHosts BlobHost FileHost\n\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  , SubHosts\n  , &unit",
      "E_UNION_MEMBER_INVALID",
    );

    // 4. Nested union with another external-object trait -> rejected after flattening.
    check_case(
      "nested union overlapping external-object trait",
      "ns app.main\n  :require\n    js-ffi.browser :refer $ BlobHost OtherHost\n\ndefunion UploadFile String BlobHost\n\ndefunion Extended UploadFile OtherHost\n\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  , Extended\n  , &unit",
      "E_UNION_MEMBER_INVALID",
    );

    // 5. Unrelated external-object trait cannot flow into UploadFile.
    check_case(
      "unrelated external-object trait rejected",
      "ns app.main\n  :require\n    js-ffi.browser :refer $ BlobHost OtherHost\n\ndefunion UploadFile String BlobHost\n\ndefn take-upload (u)\n  hint-fn $ Fn UploadFile (-> Unit)\n  , &unit\n\ndefn bad (other)\n  hint-fn $ Fn OtherHost (-> Unit)\n  take-upload other\n\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  , bad\n  , &unit",
      "E_FN_ARG_TYPE_MISMATCH",
    );

    // 6. Bare JsObject cannot flow into UploadFile without js-cast.
    check_case(
      "bare JsObject rejected",
      "ns app.main\n  :require\n    js-ffi.browser :refer $ BlobHost\n\ndefunion UploadFile String BlobHost\n\ndefn take-upload (u)\n  hint-fn $ Fn UploadFile (-> Unit)\n  , &unit\n\ndefn bad (raw)\n  hint-fn $ Fn JsObject (-> Unit)\n  take-upload raw\n\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  , bad\n  , &unit",
      "E_FN_ARG_TYPE_MISMATCH",
    );

    // 7. Value equality on UploadFile is rejected as host value equality.
    check_case(
      "value equality on host union rejected",
      "ns app.main\n  :require\n    js-ffi.browser :refer $ BlobHost\n\ndefunion UploadFile String BlobHost\n\ndefn same? (a b)\n  hint-fn $ Fn UploadFile UploadFile (-> Bool)\n  = a b\n\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  , same?\n  , &unit",
      "E_HOST_VALUE_EQUALITY",
    );

    // 8. `&union-def:new` still validates quoted members when its name is a binding (#2762).
    check_case(
      "dynamic-name &union-def:new overlapping number kinds",
      "ns app.main\n\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  let\n      name :CssValue\n    &union-def:new name (quote Number) (quote Int8)\n  , &unit",
      "E_UNION_MEMBER_INVALID",
    );
    check_case(
      "dynamic-name &union-def:new retired :any member",
      "ns app.main\n\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  let\n      name :CssValue\n    &union-def:new name (quote :any) (quote Number)\n  , &unit",
      "E_LEGACY_TYPE_SYNTAX",
    );
    let ok_entries = load_snippet_entries(
      "ns app.main\n\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  let\n      name :CssValue\n    &union-def:new name (quote String) (quote Number)\n  , &unit",
    );
    run_check_only(&ok_entries).expect("valid dynamic-name &union-def:new should pass");
  });
}

#[test]
fn union_def_new_validates_literal_and_partial_dynamic_members() {
  run_with_large_stack(|| {
    injection::inject_platform_apis();
    let _strict = StrictTypesReset::enabled();
    let _no_audit = ProofAuditReset::disabled();

    for (label, snippet) in [
      (
        "static literal member alongside Int8",
        "ns app.main\n\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  &union-def:new :Bad (quote Number) (quote Int8) 1\n  , &unit",
      ),
      (
        "dynamic member parameter alongside Number and Int8",
        "ns app.main\n\ndefn make-bad (member)\n  hint-fn $ Fn Dynamic (-> Unit) (:open :decode)\n  &union-def:new :Bad member (quote Number) (quote Int8)\n  , &unit\n\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  make-bad (quote String)\n  , &unit",
      ),
      (
        "dynamic member parameter with duplicate static Number members",
        "ns app.main\n\ndefn make-dup (member)\n  hint-fn $ Fn Dynamic (-> Unit) (:open :decode)\n  &union-def:new :Bad member (quote Number) (quote Number)\n  , &unit\n\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  make-dup (quote String)\n  , &unit",
      ),
    ] {
      let entries = load_snippet_entries(snippet);
      let err = run_check_only(&entries).expect_err(label);
      assert!(
        err.contains("E_UNION_MEMBER_INVALID"),
        "{label} should report E_UNION_MEMBER_INVALID: {err}"
      );
    }

    // One dynamic member alongside one valid static member must stay accepted.
    let ok_entries = load_snippet_entries(
      "ns app.main\n\ndefn make-ok (member)\n  hint-fn $ Fn Dynamic (-> Unit) (:open :decode)\n  &union-def:new :Ok member (quote String)\n  , &unit\n\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  make-ok (quote Number)\n  , &unit",
    );
    run_check_only(&ok_entries).expect("partial dynamic &union-def:new with valid static String should pass");
  });
}

#[test]
fn union_ffi_resource_enforces_static_safety_boundaries() {
  run_with_large_stack(|| {
    injection::inject_platform_apis();
    let _strict = StrictTypesReset::enabled();
    let _no_audit = ProofAuditReset::disabled();

    let prepare_app = |app_code: &str| {
      builtins::effects::init_effects_states();
      let mut snap = snapshot::Snapshot::default();
      snap.files.insert(
        "app.main".to_owned(),
        snapshot::create_file_from_snippet(app_code).expect("app code should parse"),
      );
      prepare_snapshot_entries(snap)
    };

    let app_code = r#"
ns app.main

defunion PatternHandle String FfiResource

defn handle-kind (p)
  hint-fn $ Fn PatternHandle (-> String)
  match p
    (FfiResource _h) |ffi
    (String s) (str |str: s)

defn main! ()
  hint-fn $ Fn (-> String)
  handle-kind |abc
"#;
    let entries = prepare_app(app_code);
    run_check_only(&entries).expect("PatternHandle with FfiResource and match narrowing must pass strict check-only");
    let main_fn = runner::evaluate_symbol_from_program(&entries.init_def, &entries.init_ns, None, &CallStackList::default())
      .expect("main! evaluates to fn");
    let Calcit::Fn { info: main_info, .. } = main_fn else {
      panic!("expected fn for main!, got {main_fn:?}");
    };
    let res = runner::run_fn(&[], &main_info, &CallStackList::default()).expect("pass-string runs cleanly");
    assert_eq!(res, Calcit::Str(Arc::from("str:abc")));

    // Duplicate FfiResource member (direct & nested) is rejected with E_UNION_MEMBER_INVALID.
    for dup_code in [
      "ns app.main\ndefunion BadDup FfiResource FfiResource\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  , BadDup\n  , &unit",
      "ns app.main\ndefunion Inner String FfiResource\ndefunion Outer Inner FfiResource\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  , Outer\n  , &unit",
    ] {
      let entries = prepare_app(dup_code);
      let err = run_check_only(&entries).expect_err("duplicate FfiResource union member must fail check-only");
      assert!(err.contains("E_UNION_MEMBER_INVALID"), "got: {err}");
    }

    // Value equality, Set hashing, and Any boxing on PatternHandle are rejected.
    for (label, eq_code, expected) in [
      (
        "= rejects PatternHandle",
        "ns app.main\ndefunion PatternHandle String FfiResource\ndefn same? (a b)\n  hint-fn $ Fn PatternHandle PatternHandle (-> Bool)\n  = a b\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  , same?\n  , &unit",
        "E_HOST_VALUE_EQUALITY",
      ),
      (
        "&= rejects PatternHandle",
        "ns app.main\ndefunion PatternHandle String FfiResource\ndefn same? (a b)\n  hint-fn $ Fn PatternHandle PatternHandle (-> Bool)\n  &= a b\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  , same?\n  , &unit",
        "E_HOST_VALUE_EQUALITY",
      ),
      (
        "Set rejects PatternHandle",
        "ns app.main\ndefunion PatternHandle String FfiResource\ndefn mk (a)\n  hint-fn $ Fn PatternHandle (-> (Set PatternHandle))\n  #{} a\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  , mk\n  , &unit",
        "E_HOST_VALUE_EQUALITY",
      ),
      (
        "any:box rejects PatternHandle",
        "ns app.main\ndefunion PatternHandle String FfiResource\ndefn box-it (a)\n  hint-fn $ Fn PatternHandle (-> Any)\n  any:box a\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  , box-it\n  , &unit",
        "E_CANNOT_BOX_ANY",
      ),
    ] {
      let entries = prepare_app(eq_code);
      let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);
      let preprocess_res =
        runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default());
      let warnings = warnings.borrow();
      let matched = warnings.iter().any(|w| w.code() == Some(expected))
        || preprocess_res
          .as_ref()
          .is_err_and(|e| e.code.as_deref() == Some(expected) || e.msg.contains("portable `Any`"));
      assert!(
        matched,
        "{label}: expected {expected}, preprocess={preprocess_res:?}, warnings={warnings:?}"
      );
    }
  });
}

#[cfg(feature = "wasm")]
#[test]
fn union_external_object_trait_rejected_on_wasm() {
  run_with_large_stack(|| {
    injection::inject_platform_apis();
    let _strict = StrictTypesReset::enabled();
    let _no_audit = ProofAuditReset::disabled();

    let host_lib = r#"
defexternal BlobHost
  :size Number
  :type String
"#;
    let app_code = r#"
ns app.main
  :require
    js-ffi.browser :refer $ BlobHost

defunion UploadFile String BlobHost

defn describe-upload (file)
  hint-fn $ Fn UploadFile (-> String)
  match file
    (String path) path
    (BlobHost _blob) |blob

defn main! ()
  hint-fn $ Fn (-> Unit)
  describe-upload |local.txt
  , &unit
"#;
    builtins::effects::init_effects_states();
    let mut snap = snapshot::Snapshot::default();
    snap.files.insert(
      "js-ffi.browser".to_owned(),
      snapshot::create_file_from_snippet(host_lib).expect("host lib should parse"),
    );
    snap.files.insert(
      "app.main".to_owned(),
      snapshot::create_file_from_snippet(app_code).expect("app code should parse"),
    );
    let entries = prepare_snapshot_entries(snap);
    run_check_only(&entries).expect("snapshot should preprocess cleanly before WASM target validation");

    for target in [calcit::wasm::emit_wasm::WasmTarget::Core, calcit::wasm::emit_wasm::WasmTarget::Wasi] {
      let err = calcit::wasm::emit_wasm::validate_wasm_target(&entries.init_ns, &entries.init_def, target)
        .expect_err("WASM/WASI target must reject union with external-object host trait member");
      assert!(
        err.contains("E_WASM_UNSUPPORTED_JS_FFI"),
        "expected E_WASM_UNSUPPORTED_JS_FFI for {target:?}, got: {err}"
      );
    }
  });
}

#[test]
fn closed_defunion_trait_propagation_and_tightened_bounds() {
  run_with_large_stack(|| {
    injection::inject_platform_apis();
    let _strict = StrictTypesReset::enabled();
    let _no_audit = ProofAuditReset::disabled();

    let prepare_app = |app_code: &str| {
      builtins::effects::init_effects_states();
      let mut snap = snapshot::Snapshot::default();
      snap.files.insert(
        "app.main".to_owned(),
        snapshot::create_file_from_snippet(app_code).expect("app code should parse"),
      );
      prepare_snapshot_entries(snap)
    };
    let run_app = |app_code: &str| {
      let entries = prepare_app(app_code);
      let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);
      let compile_res =
        runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default());
      (compile_res, warnings.into_inner(), entries)
    };

    // Positive: recursive union (CirruNode and custom Tree) propagates Debug/Eq/Hash;
    // union of Compare scalars propagates Compare; String | Ref Number propagates Debug.
    let positive_code = r#"
ns app.main

defunion Tree Number (List Tree)
defunion OrderedScalar Number String Tag Bool Symbol
defunion MixedDebug String (Ref Number)
deftype OrderedAlias OrderedScalar
deftype MixedAlias MixedDebug

defn debug-generic (x)
  hint-fn $ Fn T (-> String) (:generics T) (:where $ T Debug)
  x .debug

defn check-tree (t)
  hint-fn $ Fn Tree (-> Number)
  let
      d $ debug-generic t
      xs $ distinct ([] t)
    assert-type d String
    assert-type xs (List Tree)
    hash t

defn check-cirru (node)
  hint-fn $ Fn CirruNode (-> Number)
  let
      _d $ debug-generic node
      _xs $ distinct ([] node)
      _freq $ frequencies ([] node)
      _grp $ group-by ([] node) (fn (n) n)
      _idx $ index-of ([] node) node
    hash node

defn check-ordered (a b)
  hint-fn $ Fn OrderedScalar OrderedScalar (-> (List OrderedScalar))
  let
      _d $ debug-generic a
      _xs $ distinct ([] a b)
      _h $ hash a
    sort ([] a b) (fn (_x _y) 0)

defn check-mixed-debug (m)
  hint-fn $ Fn MixedDebug (-> String)
  debug-generic m

defn check-ordered-alias (a b)
  hint-fn $ Fn OrderedAlias OrderedAlias (-> (List OrderedAlias))
  let
      _d $ debug-generic a
      _xs $ distinct ([] a b)
      _h $ hash a
    sort ([] a b) (fn (_x _y) 0)

defn check-mixed-alias (m)
  hint-fn $ Fn MixedAlias (-> String)
  debug-generic m

defn main! ()
  hint-fn $ Fn (-> Unit)
  , check-tree check-cirru check-ordered check-mixed-debug check-ordered-alias check-mixed-alias
  , &unit
"#;
    let (res, warnings, entries) = run_app(positive_code);
    assert!(res.is_ok(), "positive closed-defunion test failed: {res:?}");
    assert!(warnings.is_empty(), "unexpected warnings in positive test: {warnings:?}");
    run_check_only(&entries).expect("positive closed-defunion snapshot should pass check-only");

    // Negative cases: CirruNode / Tree / OrderedScalar reject Compare (compare & 1-arg sort);
    // MixedDebug (and deftype aliases to closed unions) reject Eq / Hash / Compare accordingly.
    for (label, bad_code) in [
      (
        "CirruNode rejected by sort Compare",
        "ns app.main\ndefn bad (n)\n  hint-fn $ Fn CirruNode (-> (List CirruNode))\n  sort ([] n)\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  , bad\n  , &unit",
      ),
      (
        "OrderedScalar rejected by compare Compare",
        "ns app.main\ndefunion OrderedScalar Number String Tag Bool Symbol\ndefn bad (a b)\n  hint-fn $ Fn OrderedScalar OrderedScalar (-> Number)\n  compare a b\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  , bad\n  , &unit",
      ),
      (
        "OrderedAlias rejected by compare Compare",
        "ns app.main\ndefunion OrderedScalar Number String Tag Bool Symbol\ndeftype OrderedAlias OrderedScalar\ndefn bad (a b)\n  hint-fn $ Fn OrderedAlias OrderedAlias (-> Number)\n  compare a b\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  , bad\n  , &unit",
      ),
      (
        "OrderedScalar rejected by 1-arg sort Compare",
        "ns app.main\ndefunion OrderedScalar Number String Tag Bool Symbol\ndefn bad (xs)\n  hint-fn $ Fn (List OrderedScalar) (-> (List OrderedScalar))\n  sort xs\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  , bad\n  , &unit",
      ),
      (
        "Tree rejected by compare Compare",
        "ns app.main\ndefunion Tree Number (List Tree)\ndefn bad (a b)\n  hint-fn $ Fn Tree Tree (-> Number)\n  compare a b\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  , bad\n  , &unit",
      ),
      (
        "MixedDebug rejected by hash Hash",
        "ns app.main\ndefunion MixedDebug String (Ref Number)\ndefn bad (m)\n  hint-fn $ Fn MixedDebug (-> Number)\n  hash m\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  , bad\n  , &unit",
      ),
      (
        "MixedAlias rejected by index-of Eq",
        "ns app.main\ndefunion MixedDebug String (Ref Number)\ndeftype MixedAlias MixedDebug\ndefn bad (m)\n  hint-fn $ Fn MixedAlias (-> (Option Number))\n  index-of ([] m) m\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  , bad\n  , &unit",
      ),
      (
        "MixedAlias rejected by hash Hash",
        "ns app.main\ndefunion MixedDebug String (Ref Number)\ndeftype MixedAlias MixedDebug\ndefn bad (m)\n  hint-fn $ Fn MixedAlias (-> Number)\n  hash m\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  , bad\n  , &unit",
      ),
      (
        "MixedDebug rejected by distinct Eq Hash",
        "ns app.main\ndefunion MixedDebug String (Ref Number)\ndefn bad (m)\n  hint-fn $ Fn MixedDebug (-> (List MixedDebug))\n  distinct ([] m)\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  , bad\n  , &unit",
      ),
      (
        "User-defined binary Eq rejected on union",
        "ns app.main\ndeftrait Eq (.eq? $ Fn Self Self (-> Bool))\ndefunion OrderedScalar Number String\ndefn need-user-eq (x)\n  hint-fn $ Fn T (-> Bool) (:generics T) (:where $ T Eq)\n  , true\ndefn bad (v)\n  hint-fn $ Fn OrderedScalar (-> Bool)\n  need-user-eq v\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  , bad\n  , &unit",
      ),
    ] {
      let (_res, warnings, _entries) = run_app(bad_code);
      assert!(
        warnings.iter().any(|w| w.code() == Some("E_GENERIC_WHERE_BOUND_MISMATCH")),
        "{label} should emit E_GENERIC_WHERE_BOUND_MISMATCH, got: {warnings:?}"
      );
      let fresh_entries = prepare_app(bad_code);
      let check_err = run_check_only(&fresh_entries).expect_err(&format!("{label} should fail strict check-only"));
      assert!(
        check_err.contains("E_GENERIC_WHERE_BOUND_MISMATCH") || check_err.contains("Found 1 errors during preprocessing"),
        "{label} check-only error should cite E_GENERIC_WHERE_BOUND_MISMATCH or fail preprocessing: {check_err}"
      );
    }
  });
}

#[test]
fn dyn_trait_object_safety_and_boxing_rejections() {
  run_with_large_stack(|| {
    injection::inject_platform_apis();
    let _strict = StrictTypesReset::enabled();
    let _no_audit = ProofAuditReset::disabled();

    let expect_error = |name: &str, code: &str, expected_code: &str| {
      let entries = load_snippet_entries(code);
      let err = run_check_only(&entries).expect_err(name);
      assert!(err.contains(expected_code), "{name}: expected {expected_code}, got: {err}");
    };

    // Object-safety rejections on built-in and user traits across annotation positions.
    expect_error(
      "Dyn Eq rejected",
      "defn bad (x)\n  hint-fn $ Fn (Dyn Eq) (-> Bool)\n  false\ndefn main! () (do bad &unit)",
      "E_TRAIT_NOT_OBJECT_SAFE",
    );
    expect_error(
      "Dyn Compare rejected",
      "defn bad (x)\n  hint-fn $ Fn (Dyn Compare) (-> Number)\n  0\ndefn main! () (do bad &unit)",
      "E_TRAIT_NOT_OBJECT_SAFE",
    );
    expect_error(
      "Dyn Add rejected",
      "defn bad (x)\n  hint-fn $ Fn (Dyn Add) (-> Unit)\n  &unit\ndefn main! () (do bad &unit)",
      "E_TRAIT_NOT_OBJECT_SAFE",
    );
    expect_error(
      "Dyn Mappable rejected",
      "defn bad (x)\n  hint-fn $ Fn (Dyn Mappable) (-> Unit)\n  &unit\ndefn main! () (do bad &unit)",
      "E_TRAIT_NOT_OBJECT_SAFE",
    );
    expect_error(
      "Dyn Deserialize rejected",
      "defn bad (x)\n  hint-fn $ Fn (Dyn Deserialize) (-> Unit)\n  &unit\ndefn main! () (do bad &unit)",
      "E_TRAIT_NOT_OBJECT_SAFE",
    );
    expect_error(
      "Dyn Self return rejected",
      "def Cloner $ deftrait Cloner $ .dup $ Fn Self (-> Self)\ndefn bad (x)\n  hint-fn $ Fn (Dyn Cloner) (-> Unit)\n  &unit\ndefn main! () (do bad &unit)",
      "E_TRAIT_NOT_OBJECT_SAFE",
    );
    expect_error(
      "Dyn :rest method rejected",
      "def VariadicT $ deftrait VariadicT $ .log $ Fn Self (& Number) (-> Unit)\ndefn bad (x)\n  hint-fn $ Fn (Dyn VariadicT) (-> Unit)\n  &unit\ndefn main! () (do bad &unit)",
      "E_TRAIT_NOT_OBJECT_SAFE",
    );
    expect_error(
      "Dyn DynFn method rejected",
      "def OpenFnT $ deftrait OpenFnT $ .run AnyFn\ndefn bad (x)\n  hint-fn $ Fn (Dyn OpenFnT) (-> Unit)\n  &unit\ndefn main! () (do bad &unit)",
      "E_TRAIT_NOT_OBJECT_SAFE",
    );
    expect_error(
      "Dyn non-Self arg0 rejected",
      "def ListSelfT $ deftrait ListSelfT $ .items $ Fn (List Self) (-> Number)\ndefn bad (x)\n  hint-fn $ Fn (Dyn ListSelfT) (-> Unit)\n  &unit\ndefn main! () (do bad &unit)",
      "E_TRAIT_NOT_OBJECT_SAFE",
    );
    expect_error(
      "Dyn method with extra generic rejected",
      "def GenericMethodT $ deftrait GenericMethodT $ .tag-it $ Fn Self U (-> Number) (:generics U)\ndefn bad (x)\n  hint-fn $ Fn (Dyn GenericMethodT) (-> Unit)\n  &unit\ndefn main! () (do bad &unit)",
      "E_TRAIT_NOT_OBJECT_SAFE",
    );
    expect_error(
      "Dyn external-object :ffi trait rejected",
      "defexternal HostObj\n  :label String\ndefn bad (x)\n  hint-fn $ Fn (Dyn HostObj) (-> Unit)\n  &unit\ndefn main! () (do bad &unit)",
      "E_TRAIT_NOT_OBJECT_SAFE",
    );
    expect_error(
      "Dyn non-trait type rejected",
      "defn bad (x)\n  hint-fn $ Fn (Dyn Number) (-> Unit)\n  &unit\ndefn main! () (do bad &unit)",
      "E_TRAIT_NOT_OBJECT_SAFE",
    );
    expect_error(
      "Dyn in defstruct field rejected",
      "defstruct Holder (:item (Dyn Eq))\ndefn main! () (do Holder &unit)",
      "E_TRAIT_NOT_OBJECT_SAFE",
    );
    expect_error(
      "Dyn in defenum payload rejected",
      "defenum BadEnum (:c (Dyn Eq))\ndefn main! () (do BadEnum &unit)",
      "E_TRAIT_NOT_OBJECT_SAFE",
    );
    expect_error(
      "Dyn in deftrait method signature rejected",
      "deftrait BadTrait\n  .use-it $ Fn Self (Dyn Eq) (-> Unit)\ndefn main! () (do BadTrait &unit)",
      "E_TRAIT_NOT_OBJECT_SAFE",
    );
    {
      let entries = load_snippet_entries("deftype BadAlias (Dyn Eq)\ndefn main! () &unit");
      let warnings = RefCell::new(vec![]);
      let err = runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, "BadAlias", &warnings, &CallStackList::default())
        .expect_err("standalone deftype BadAlias (Dyn Eq) must fail E_TRAIT_NOT_OBJECT_SAFE");
      assert!(
        err.to_string().contains("E_TRAIT_NOT_OBJECT_SAFE"),
        "expected E_TRAIT_NOT_OBJECT_SAFE for deftype declaration, got: {err}"
      );

      let snap_entries = load_snippet_entries("deftype BadSnapshotDyn (Dyn Eq)\ndefn main! () &unit");
      let snap_warnings = RefCell::new(vec![]);
      let snap_err = runner::preprocess::compile_source_def_for_snapshot(
        &snap_entries.init_ns,
        "BadSnapshotDyn",
        &snap_warnings,
        &CallStackList::default(),
      )
      .expect_err("snapshot deftype BadSnapshotDyn (Dyn Eq) must fail E_TRAIT_NOT_OBJECT_SAFE before caching");
      assert!(
        snap_err.to_string().contains("E_TRAIT_NOT_OBJECT_SAFE"),
        "expected E_TRAIT_NOT_OBJECT_SAFE for snapshot deftype, got: {snap_err}"
      );
    }
    expect_error(
      "Dyn in function guard target rejected",
      "defn check-dyn (x)\n  hint-fn $ Fn Dynamic (-> Bool) (:guard (Dyn Eq))\n  false\ndefn main! () (do check-dyn &unit)",
      "E_TRAIT_NOT_OBJECT_SAFE",
    );
    {
      let entries = load_snippet_entries("defn bad-zero (x)\n  hint-fn $ Fn Dyn (-> String)\n  |ok\ndefn main! () (do bad-zero &unit)");
      let err = run_check_only(&entries).expect_err("bare Dyn without trait arg should fail E_TRAIT_NOT_OBJECT_SAFE");
      assert!(
        err.contains("E_TRAIT_NOT_OBJECT_SAFE") && err.contains("expected 1 trait argument, got 0"),
        "expected arity diagnostic on bare Dyn, got: {err}"
      );
    }
    {
      let entries = load_snippet_entries(
        "defn check-local ()\n  let\n      LocalToString ToString\n      render $ fn (x) (hint-fn $ Fn (Dyn LocalToString) (-> String)) (.to-string x)\n    render (dyn:box 42 LocalToString)\ndefn main! () (do (check-local) &unit)",
      );
      run_check_only(&entries).expect("lexical let-bound trait descriptor should resolve in (Dyn LocalToString)");
    }
    expect_error(
      "deftype alias to non-object-safe Dyn rejected in Fn signature",
      "deftype BadAlias (Dyn Eq)\ndefn use-alias (x)\n  hint-fn $ Fn BadAlias (-> Unit)\n  &unit\ndefn main! () (do use-alias &unit)",
      "E_TRAIT_NOT_OBJECT_SAFE",
    );
    expect_error(
      "dyn:box rejects non-object-safe trait",
      "defn bad () (dyn:box 1 Eq)\ndefn main! () (do bad &unit)",
      "E_TRAIT_NOT_OBJECT_SAFE",
    );

    // E_TRAIT_AS_TYPE hint mentions both :where and (Dyn ...).
    {
      let entries = load_snippet_entries("defn bad (x)\n  hint-fn $ Fn Show (-> String)\n  x .show\ndefn main! () (do bad &unit)");
      let err = run_check_only(&entries).expect_err("bare Show should fail E_TRAIT_AS_TYPE");
      assert!(err.contains("E_TRAIT_AS_TYPE"), "{err}");
      assert!(
        err.contains(":where") && err.contains("(Dyn "),
        "expected both :where and Dyn in hint: {err}"
      );
    }

    // E_DYN_BOX_TYPE rejections.
    {
      let entries =
        load_snippet_entries("defn bad (x)\n  hint-fn $ Fn Dynamic (-> (Dyn Show))\n  dyn:box x Show\ndefn main! () (do bad &unit)");
      let err = run_check_only(&entries).expect_err("dyn:box Dynamic should fail E_DYN_BOX_TYPE");
      assert!(
        err.contains("E_DYN_BOX_TYPE") && err.contains("open") && err.contains("Dynamic"),
        "expected open Dynamic reason with E_DYN_BOX_TYPE, got: {err}"
      );
    }
    {
      let entries =
        load_snippet_entries("defstruct Unshown (:n Number)\ndefn bad () (dyn:box (Unshown :n 1) Show)\ndefn main! () (do bad &unit)");
      let err = run_check_only(&entries).expect_err("dyn:box unimplemented struct should fail E_DYN_BOX_TYPE");
      assert!(
        err.contains("E_DYN_BOX_TYPE") && err.contains("does not implement trait"),
        "expected missing trait impl reason with E_DYN_BOX_TYPE, got: {err}"
      );
    }
    {
      let entries = load_snippet_entries(
        "defn bad (x)\n  hint-fn $ Fn (Option Dynamic) (-> (Dyn Countable))\n  dyn:box x Countable\ndefn main! () (do bad &unit)",
      );
      let err = run_check_only(&entries).expect_err("dyn:box Option Dynamic should fail E_DYN_BOX_TYPE");
      assert!(
        err.contains("E_DYN_BOX_TYPE") && err.contains("open") && err.contains("Dynamic"),
        "expected open Option Dynamic reason with E_DYN_BOX_TYPE, got: {err}"
      );
    }
    expect_error(
      "dyn:box rejects non-trait second argument",
      "defn bad () (dyn:box 1 2)\ndefn main! () (do bad &unit)",
      "E_DYN_BOX_TYPE",
    );

    // Nested `Never` inside concrete containers/enums (`[]`, `Result :ok |yes`) stays allowed in `dyn:box`,
    // while top-level `Never` (`None` without expected type? No, `None` is Option<Never>, while `raise` / top-level Never is rejected).
    {
      let entries = load_snippet_entries(
        "defn box-nested-never ()\n  let ((_a (dyn:box ([]) Countable)) (_b (dyn:box (Result :ok |yes) Countable)))\n    , &unit\ndefn main! () (box-nested-never)",
      );
      run_check_only(&entries).expect("dyn:box with nested Never in [] and Result should succeed");
    }

    // Nested open types rejected in dyn:box (Bug 3).
    for (label, code) in [
      (
        "dyn:box DynFn lambda",
        "defn bad () (dyn:box (fn (x) (+ x 1)) Debug)\ndefn main! () (do bad &unit)",
      ),
      (
        "dyn:box AnonymousEnum",
        "defn bad (x)\n  hint-fn $ Fn Enum (-> (Dyn Debug))\n  dyn:box x Debug\ndefn main! () (do bad &unit)",
      ),
      (
        "dyn:box polymorphic Fn",
        "defn bad ()\n  let ((f (fn (x) (hint-fn $ Fn T (-> T) (:generics T)) x)))\n    dyn:box f Debug\ndefn main! () (do bad &unit)",
      ),
      (
        "dyn:box Fn with Dynamic arg",
        "defn bad ()\n  let ((f (fn (x) (hint-fn $ Fn Dynamic (-> Number)) 1)))\n    dyn:box f Debug\ndefn main! () (do bad &unit)",
      ),
      (
        "dyn:box Fn with Dynamic return",
        "defn bad ()\n  let ((f (fn (x) (hint-fn $ Fn Number (-> Dynamic)) x)))\n    dyn:box f Debug\ndefn main! () (do bad &unit)",
      ),
      (
        "dyn:box Fn with Dynamic rest",
        "defn bad ()\n  let ((f (fn (x & ys) (hint-fn $ Fn Number (& Dynamic) (-> Number)) x)))\n    dyn:box f Debug\ndefn main! () (do bad &unit)",
      ),
      (
        "dyn:box open family AnyFn",
        "defn bad (x)\n  hint-fn $ Fn AnyFn (-> (Dyn Debug))\n  dyn:box x Debug\ndefn main! () (do bad &unit)",
      ),
      (
        "dyn:box open family AnyStruct",
        "defn bad (x)\n  hint-fn $ Fn AnyStruct (-> (Dyn Debug))\n  dyn:box x Debug\ndefn main! () (do bad &unit)",
      ),
      (
        "dyn:box open family AnyEnum",
        "defn bad (x)\n  hint-fn $ Fn AnyEnum (-> (Dyn Debug))\n  dyn:box x Debug\ndefn main! () (do bad &unit)",
      ),
      (
        "dyn:box Fn with deftype alias to Dynamic",
        "deftype Open Dynamic\ndefn bad ()\n  let ((f (fn (x) (hint-fn $ Fn Open (-> Number)) 1)))\n    dyn:box f Debug\ndefn main! () (do bad &unit)",
      ),
    ] {
      expect_error(label, code, "E_DYN_BOX_TYPE");
    }

    // Bound TypeSlot inside nested Fn in `dyn:box` resolves to concrete bound type,
    // while cyclic/unbound TypeSlot is rejected.
    {
      let bound_code = "defstruct BoxedInput (:n Number)\ndef *op $ deftype-slot :op\ndefn f (x)\n  hint-fn $ Fn *op (-> Number)\n  , 1\ndefn main! ()\n  let ((_b (dyn:box f Debug)))\n    , &unit";
      builtins::effects::init_effects_states();
      let mut snap = snapshot::Snapshot::default();
      snap.files.insert(
        "app.main".to_owned(),
        snapshot::create_file_from_snippet(bound_code).expect("parse bound TypeSlot snippet"),
      );
      struct SlotResetGuard;
      impl Drop for SlotResetGuard {
        fn drop(&mut self) {
          let _ = calcit::calcit::configure_entry_type_slots(&HashMap::new());
        }
      }
      let entries = prepare_snapshot_entries(snap);
      let _slot_guard = SlotResetGuard;
      let slot_bindings = HashMap::from([(String::from("op"), String::from("app.main/BoxedInput"))]);
      calcit::calcit::configure_entry_type_slots(&slot_bindings).expect("configure concrete slot");
      run_check_only(&entries).expect("dyn:box over Fn with concretely bound TypeSlot should pass");
    }

    // Undefined `(Dyn NonExistent)` rejected in deftype / defstruct / defenum / deftrait (Bug 8),
    // while unloaded external module namespaces remain deferred.
    for (label, code) in [
      (
        "undefined Dyn in defstruct",
        "defstruct Holder (:item (Dyn NonExistent))\ndefn main! () (do Holder &unit)",
      ),
      (
        "undefined Dyn in defenum",
        "defenum Choice (:c (Dyn NonExistent))\ndefn main! () (do Choice &unit)",
      ),
      (
        "undefined Dyn in deftrait",
        "deftrait BadTrait\n  .use-it $ Fn Self (Dyn NonExistent) (-> Unit)\ndefn main! () (do BadTrait &unit)",
      ),
    ] {
      expect_error(label, code, "E_TRAIT_NOT_OBJECT_SAFE");
    }
    {
      let entries = load_snippet_entries("deftype BadDynAlias (Dyn NonExistent)\ndefn main! () &unit");
      let warnings = RefCell::new(vec![]);
      let err = runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, "BadDynAlias", &warnings, &CallStackList::default())
        .expect_err("standalone deftype BadDynAlias (Dyn NonExistent) must fail E_TRAIT_NOT_OBJECT_SAFE");
      assert!(err.to_string().contains("E_TRAIT_NOT_OBJECT_SAFE"), "got: {err}");
    }
    {
      let entries = load_snippet_entries("deftype DeferredDyn (Dyn unloaded.mod/SomeTrait)\ndefn main! () &unit");
      let warnings = RefCell::new(vec![]);
      runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, "DeferredDyn", &warnings, &CallStackList::default())
        .expect("unloaded module Dyn ref in deftype must stay deferred");
    }

    // `any:downcast` inherits enclosing generic names (Bug 7) and rejects unresolved qualified Dyn (Bug 6).
    {
      let entries = load_snippet_entries(
        "defn bad-downcast (b)\n  hint-fn $ Fn Any (-> T) (:generics T)\n  any:downcast b T\ndefn main! () (do bad-downcast &unit)",
      );
      let err = run_check_only(&entries).expect_err("generic T in any:downcast must fail E_ANY_OPEN_TYPE");
      assert!(
        err.contains("E_ANY_OPEN_TYPE") && err.contains("unbound type variable"),
        "expected unbound type variable error for generic T in any:downcast, got: {err}"
      );
    }
    {
      let entries = load_snippet_entries(
        "defn bad-dyn-downcast (b)\n  hint-fn $ Fn Any (-> Any)\n  any:downcast b (Dyn missing.ns/Missing)\ndefn main! () (do bad-dyn-downcast &unit)",
      );
      let err = run_check_only(&entries).expect_err("unresolved qualified Dyn in any:downcast must fail");
      assert!(
        err.contains("E_UNKNOWN_TYPE_NAME") || err.contains("E_ANY_OPEN_TYPE") || err.contains("E_TRAIT_NOT_OBJECT_SAFE"),
        "expected type rejection for unresolved qualified Dyn in any:downcast, got: {err}"
      );
    }
  });
}

#[test]
fn tightened_core_generic_schemas_enforce_bounds_and_cases() {
  run_with_large_stack(|| {
    injection::inject_platform_apis();
    let _strict = StrictTypesReset::enabled();
    let _no_audit = ProofAuditReset::disabled();

    let prepare_app = |app_code: &str| {
      builtins::effects::init_effects_states();
      let mut snap = snapshot::Snapshot::default();
      snap.files.insert(
        "app.main".to_owned(),
        snapshot::create_file_from_snippet(app_code).expect("app code should parse"),
      );
      prepare_snapshot_entries(snap)
    };
    let run_app = |app_code: &str| {
      let entries = prepare_app(app_code);
      let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);
      let compile_res =
        runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default());
      (compile_res, warnings.into_inner(), entries)
    };

    // Positive: empty collections (Never -> TypeVar), Never-then-concrete, Buffer,
    // Option, 2-arg custom sort on Fn values, &list:sort-by with :tag selector,
    // and constrained generic callers all pass cleanly.
    let positive_code = r#"
ns app.main

defstruct Person (:name String)

defn constrained-sort (xs)
  hint-fn $ Fn (List T) (-> (List T)) (:generics T) (:where $ T Compare)
  sort xs

defn take-numbers (ys)
  hint-fn $ Fn (List Number) (-> Number)
  count ys

defn main! ()
  hint-fn $ Fn (-> Unit)
  let
      f1 $ fn (x) (+ x 1)
      f2 $ fn (x) (+ x 2)
      buf $ &buffer 1 2
      _d1 $ distinct ([])
      _d2 $ &list:distinct ([])
      _s1 $ &list:to-set ([])
      _dv $ distinct-values (&{})
      _fr $ frequencies ([])
      _gb $ group-by ([]) (fn (x) x)
      _so $ sort ([])
      _sb $ &list:sort-by ([]) (fn (x) x)
      _sb-method $ .sort-by ([] 3 1 2) (fn (x) (hint-fn $ Fn Number (-> Number)) x)
      _sb-method-id $ .sort-by ([] 3 1 2) identity
      _sb-method-tag $ .sort-by ([] (Person :name |b) (Person :name |a)) :name
      _chained-sort $ let ((xs $ distinct ([]))) (sort xs)
      _chained-freq $ frequencies (distinct ([]))
      _chained-nums $ take-numbers (distinct ([]))
      _chained-method $ .sort (.slice (distinct ([])) 0)
      _chained-method-sb $ .sort-by (distinct ([])) (fn (x) x)
      _ix1 $ index-of ([]) 1
      _ix2 $ &list:index-of-from ([]) 0 1
      _ix3 $ &list:last-index-of ([]) 1
      _buf-d $ distinct ([] buf)
      _opt-f $ frequencies ([] (Some 1) (Some 2))
      _sort-tags $ constrained-sort ([] :b :a)
      _sort-custom $ sort ([] f1 f2) (fn (_a _b) 0)
      _sort-tag-sel $ &list:sort-by ([] (Person :name |b) (Person :name |a)) :name
      _cmp $ compare :a :b
      _h $ hash buf
    , &unit
"#;
    let (res, warnings, entries) = run_app(positive_code);
    assert!(res.is_ok(), "positive tightened generics test failed: {res:?}");
    assert!(
      warnings.is_empty(),
      "unexpected warnings in tightened generics positive test: {warnings:?}"
    );
    run_check_only(&entries).expect("positive tightened generics snapshot should pass check-only");

    // Negative: every un-bounded / non-satisfying call reports E_GENERIC_WHERE_BOUND_MISMATCH.
    for (label, bad_code) in [
      (
        "distinct rejects Fn",
        "ns app.main\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  let ((_x (distinct ([] (fn (x) x)))))\n    , &unit",
      ),
      (
        "&list:distinct rejects Fn",
        "ns app.main\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  let ((_x (&list:distinct ([] (fn (x) x)))))\n    , &unit",
      ),
      (
        "&list:to-set rejects Ref",
        "ns app.main\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  let ((_x (&list:to-set ([] (ref 1)))))\n    , &unit",
      ),
      (
        "distinct-values rejects Fn map values",
        "ns app.main\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  let ((_x (distinct-values ({} (:a (fn (x) x))))))\n    , &unit",
      ),
      (
        "frequencies rejects BufList",
        "ns app.main\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  let ((_x (frequencies ([] (&buf-list:new)))))\n    , &unit",
      ),
      (
        "group-by rejects Fn keys",
        "ns app.main\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  let ((_x (group-by ([] 1 2) (fn (x) (fn () x)))))\n    , &unit",
      ),
      (
        "index-of rejects Fn elements",
        "ns app.main\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  let ((_x (index-of ([] (fn (x) x)) (fn (y) y))))\n    , &unit",
      ),
      (
        "index-of empty list then Fn element rejects Fn",
        "ns app.main\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  let ((_x (index-of ([]) (fn (x) x))))\n    , &unit",
      ),
      (
        "&list:index-of-from rejects Ref",
        "ns app.main\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  let ((_x (&list:index-of-from ([] (ref 1)) (ref 2) 0)))\n    , &unit",
      ),
      (
        "&list:last-index-of rejects BufList",
        "ns app.main\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  let ((_x (&list:last-index-of ([] (&buf-list:new)) (&buf-list:new))))\n    , &unit",
      ),
      (
        "1-arg sort rejects Fn",
        "ns app.main\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  let ((_x (sort ([] (fn (x) x)))))\n    , &unit",
      ),
      (
        "&list:sort-by key-fn rejects Fn keys",
        "ns app.main\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  let ((_x (&list:sort-by ([] 1 2) (fn (x) (fn () x)))))\n    , &unit",
      ),
      (
        ".sort-by method key-fn rejects Fn keys",
        "ns app.main\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  let ((_x (.sort-by ([] 1 2) (fn (x) (hint-fn $ Fn Number (-> (Fn Number (-> Number)))) (fn (y) y)))))\n    , &unit",
      ),
      (
        "hash rejects Ref",
        "ns app.main\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  let ((_x (hash (ref 1))))\n    , &unit",
      ),
      (
        "compare rejects Buffer",
        "ns app.main\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  let ((_x (compare (&buffer 1) (&buffer 2))))\n    , &unit",
      ),
      (
        "unconstrained generic caller distinct rejected",
        "ns app.main\ndefn bad (xs)\n  hint-fn $ Fn (List T) (-> (List T)) (:generics T)\n  distinct xs\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  , bad\n  , &unit",
      ),
      (
        "unconstrained generic caller sort rejected",
        "ns app.main\ndefn bad (xs)\n  hint-fn $ Fn (List T) (-> (List T)) (:generics T)\n  sort xs\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  , bad\n  , &unit",
      ),
      (
        "unconstrained generic caller group-by rejected",
        "ns app.main\ndefn bad (xs)\n  hint-fn $ Fn (List T) (-> Dynamic) (:generics T)\n  group-by xs (fn (x) x)\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  , bad\n  , &unit",
      ),
      (
        "unconstrained generic capture in empty group-by rejected",
        "ns app.main\ndefn bad (y)\n  hint-fn $ Fn T (-> Dynamic) (:generics T)\n  group-by ([]) (fn (_x) y)\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  , bad\n  , &unit",
      ),
      (
        "distinct rejects List Dynamic even under open reflect",
        "ns app.main\ndefn repro-distinct (xs)\n  hint-fn $ Fn (List Dynamic) (-> (List Dynamic)) (:open :reflect)\n  distinct xs\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  , repro-distinct\n  , &unit",
      ),
      (
        "distinct-values rejects Map String Dynamic even under open reflect",
        "ns app.main\ndefn repro-distinct-values (m)\n  hint-fn $ Fn (Map String Dynamic) (-> (Set Dynamic)) (:open :reflect)\n  distinct-values m\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  , repro-distinct-values\n  , &unit",
      ),
      (
        "1-arg sort rejects List Dynamic even under open reflect",
        "ns app.main\ndefn repro-sort (xs)\n  hint-fn $ Fn (List Dynamic) (-> (List Dynamic)) (:open :reflect)\n  sort xs\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  , repro-sort\n  , &unit",
      ),
    ] {
      let (_res, warnings, _entries) = run_app(bad_code);
      assert!(
        warnings.iter().any(|w| w.code() == Some("E_GENERIC_WHERE_BOUND_MISMATCH")),
        "{label} should emit E_GENERIC_WHERE_BOUND_MISMATCH, got: {warnings:?}"
      );
      let fresh_entries = prepare_app(bad_code);
      let check_err = run_check_only(&fresh_entries).expect_err(&format!("{label} should fail strict check-only"));
      assert!(
        check_err.contains("E_GENERIC_WHERE_BOUND_MISMATCH") || check_err.contains("Found 1 errors during preprocessing"),
        "{label} check-only error should cite E_GENERIC_WHERE_BOUND_MISMATCH or fail preprocessing: {check_err}"
      );
    }

    let (trait_err, _trait_warnings, _entries) = run_app(
      "ns app.main\ndeftrait CustomMarker\n  .cmark $ Fn Self (-> Number)\ndefstruct MyBox (:x Number) (:impls CustomMarker)\ndefimpl MyBox CustomMarker\n  .cmark $ fn (self) 9\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  let ((_x (&trait-call CustomMarker :cmark MyBox)))\n    , &unit",
    );
    let trait_err = trait_err.expect_err("StructDef must fail static &trait-call for instance-only trait");
    assert_eq!(trait_err.code(), Some("E_TRAIT_CALL_IMPL_MISSING"), "unexpected: {trait_err:?}");

    // Lowered `&trait-call` and generic-enum methods retain declared method `:where` bounds.
    let method_bound_positive = r#"
ns app.main
deftrait HashProbe
  .probe $ Fn Self U (-> Number) (:generics U) (:where $ U Hash)
defenum Holder (:val Number) (:impls HashProbe)
defimpl Holder HashProbe
  .probe $ fn (self item)
    hint-fn $ Fn Holder U (-> Number) (:generics U) (:where $ U Hash)
    hash item
defn main! ()
  hint-fn $ Fn (-> Unit)
  let
      h $ Holder :val 1
      _a $ h .probe 42
      _b $ &trait-call HashProbe :probe h 42
    , &unit
"#;
    let (res, warnings, _entries) = run_app(method_bound_positive);
    assert!(res.is_ok(), "method bound positive failed: {res:?}");
    assert!(warnings.is_empty(), "method bound positive warnings: {warnings:?}");
    let fresh_entries = prepare_app(method_bound_positive);
    run_check_only(&fresh_entries).expect("method bound positive should pass check-only");

    for (label, bad_code) in [
      (
        "enum method .probe rejects non-Hash fn argument",
        "ns app.main\ndeftrait HashProbe\n  .probe $ Fn Self U (-> Number) (:generics U) (:where $ U Hash)\ndefenum Holder (:val Number) (:impls HashProbe)\ndefimpl Holder HashProbe\n  .probe $ fn (self item)\n    hint-fn $ Fn Holder U (-> Number) (:generics U) (:where $ U Hash)\n    hash item\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  let ((h (Holder :val 1)) (_a (h .probe (fn (x) x))))\n    , &unit",
      ),
      (
        "&trait-call :probe rejects non-Hash fn argument",
        "ns app.main\ndeftrait HashProbe\n  .probe $ Fn Self U (-> Number) (:generics U) (:where $ U Hash)\ndefenum Holder (:val Number) (:impls HashProbe)\ndefimpl Holder HashProbe\n  .probe $ fn (self item)\n    hint-fn $ Fn Holder U (-> Number) (:generics U) (:where $ U Hash)\n    hash item\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  let ((h (Holder :val 1)) (_b (&trait-call HashProbe :probe h (fn (x) x))))\n    , &unit",
      ),
    ] {
      let (_res, warnings, _entries) = run_app(bad_code);
      assert!(
        warnings.iter().any(|w| w.code() == Some("E_GENERIC_WHERE_BOUND_MISMATCH")),
        "{label} should emit E_GENERIC_WHERE_BOUND_MISMATCH, got: {warnings:?}"
      );
      let fresh_entries = prepare_app(bad_code);
      let check_err = run_check_only(&fresh_entries).expect_err(&format!("{label} should fail strict check-only"));
      assert!(
        check_err.contains("E_GENERIC_WHERE_BOUND_MISMATCH") || check_err.contains("Found 1 errors during preprocessing"),
        "{label} check-only error should cite E_GENERIC_WHERE_BOUND_MISMATCH or fail preprocessing: {check_err}"
      );
    }

    let custom_sort_by = r#"
ns app.main
defstruct Rank (:v Number) (:impls Compare)
defimpl Rank Compare
  .compare $ fn (a b) (&compare (:v b) (:v a))
defn main! ()
  hint-fn $ Fn (-> Unit)
  let
      r1 $ Rank :v 1
      r2 $ Rank :v 2
      r3 $ Rank :v 3
      sorted $ sort ([] r1 r3 r2) compare
    assert= ([] r3 r2 r1) sorted
    , &unit
"#;
    let (res, warnings, _entries) = run_app(custom_sort_by);
    assert!(res.is_ok(), "custom Compare 2-arg sort failed: {res:?}");
    assert!(warnings.is_empty(), "custom Compare 2-arg sort warnings: {warnings:?}");
    let fresh_entries = prepare_app(custom_sort_by);
    run_check_only(&fresh_entries).expect("custom Compare 2-arg sort should pass check-only");
  });
}

#[test]
fn dyn_trait_positive_type_check_and_where_satisfaction() {
  run_with_large_stack(|| {
    injection::inject_platform_apis();
    let _strict = StrictTypesReset::enabled();
    let _no_audit = ProofAuditReset::disabled();

    let code = r#"
deftrait BaseNamed
  .base-name $ Fn Self (-> String)

deftrait Plugin (requires BaseNamed)
  .run $ Fn Self Number (-> String)

defstruct Alpha (:id Number) (:impls BaseNamed Plugin)
defimpl Alpha BaseNamed $ .base-name $ fn (self) (hint-fn $ Fn Alpha (-> String)) |alpha
defimpl Alpha Plugin $ .run $ fn (self n) (hint-fn $ Fn Alpha Number (-> String)) (str |alpha: n)

defstruct Beta (:label String) (:impls BaseNamed Plugin)
defimpl Beta BaseNamed $ .base-name $ fn (self) (hint-fn $ Fn Beta (-> String)) (:label self)
defimpl Beta Plugin $ .run $ fn (self n) (hint-fn $ Fn Beta Number (-> String)) (str (:label self) |: n)

defn via-where (x)
  hint-fn $ Fn T (-> String) (:generics T) (:where $ T BaseNamed)
  x .base-name

defn render-all (items)
  hint-fn $ Fn (List (Dyn Plugin)) (-> (List String))
  map items $ fn (item) (str (via-where item) |= (item .run 7))

defn main! ()
  hint-fn $ Fn (-> Unit) (:features :io)
  let
      items $ [] (dyn:box (Alpha :id 1) Plugin) (dyn:box (Beta :label |beta) Plugin)
      out $ render-all items
    println out
"#;
    let entries = load_snippet_entries(code);
    run_check_only(&entries).expect("Dyn Plugin with transitive requires and :where bound should pass strict check");
  });
}

#[cfg(feature = "wasm")]
#[test]
fn dyn_trait_wasm_uses_br_table_without_call_indirect_and_checks_wasi_capabilities() {
  run_with_large_stack(|| {
    injection::inject_platform_apis();
    let _strict = StrictTypesReset::enabled();
    let _no_audit = ProofAuditReset::disabled();

    let valid_code = r#"
deftrait Plugin
  .emit-code $ Fn Self Number (-> Number)

defstruct P1 (:k Number) (:impls Plugin)
defimpl P1 Plugin $ .emit-code $ fn (self n) (hint-fn $ Fn P1 Number (-> Number)) (&+ (:k self) n)

defstruct P2 (:k Number) (:impls Plugin)
defimpl P2 Plugin $ .emit-code $ fn (self n) (hint-fn $ Fn P2 Number (-> Number)) (&* (:k self) n)

defn sum-plugins (items)
  hint-fn $ Fn (List (Dyn Plugin)) (-> Number)
  foldl items 0 $ fn (acc item) (&+ acc (item .emit-code 3))

defn run-dyn-test ()
  hint-fn $ Fn (-> Number)
  let
      items $ [] (dyn:box (P1 :k 10) Plugin) (dyn:box (P2 :k 5) Plugin)
    sum-plugins items

defn main! ()
  hint-fn $ Fn (-> Unit)
  let ((_total (run-dyn-test))) &unit
"#;
    let core_code = format!("{valid_code}\ndefwasm-export run-core-dyn-test ()\n  hint-fn $ Fn (-> Number)\n  run-dyn-test\n");
    let core_entries = load_snippet_entries(&core_code);
    run_check_only(&core_entries).expect("valid Core WASM dyn trait snippet should preprocess");

    let out_dir = tempfile::tempdir().expect("temp dir");
    let emit_str = out_dir.path().to_str().expect("utf8 path");
    calcit::wasm::emit_wasm::emit_wasm_with_world(
      &core_entries.init_ns,
      &core_entries.init_def,
      emit_str,
      calcit::wasm::emit_wasm::WasmTarget::Core,
      calcit::wasm::emit_wasm::WasmBoundary::Native,
      calcit::wasm::emit_wasm::WasiWorld::Command,
    )
    .expect("core WASM emit for Dyn Plugin should succeed");

    let wasm_bytes = fs::read(out_dir.path().join("program.wasm")).expect("program.wasm");
    let mut import_funcs = 0u32;
    let mut call_indirect_count = 0usize;
    let mut table_entries = 0u64;
    let mut exported_run_idx: Option<u32> = None;
    let mut direct_calls: std::collections::HashMap<u32, Vec<u32>> = std::collections::HashMap::new();
    let mut br_table_targets: std::collections::HashMap<u32, Vec<usize>> = std::collections::HashMap::new();
    let mut local_fn_idx = 0u32;
    for payload in wasmparser::Parser::new(0).parse_all(&wasm_bytes) {
      match payload.expect("valid wasm payload") {
        wasmparser::Payload::ImportSection(reader) => {
          for import in reader.into_imports() {
            let import = import.expect("import");
            if matches!(import.ty, wasmparser::TypeRef::Func(_)) {
              import_funcs += 1;
            }
          }
        }
        wasmparser::Payload::ExportSection(reader) => {
          for export in reader {
            let export = export.expect("export");
            if export.kind == wasmparser::ExternalKind::Func && export.name == "run-core-dyn-test" {
              exported_run_idx = Some(export.index);
            }
          }
        }
        wasmparser::Payload::TableSection(reader) => {
          for table in reader {
            let table = table.expect("table entry");
            table_entries += table.ty.initial;
          }
        }
        wasmparser::Payload::CodeSectionEntry(body) => {
          let func_idx = import_funcs + local_fn_idx;
          local_fn_idx += 1;
          let mut ops = body.get_operators_reader().expect("operators");
          while !ops.eof() {
            match ops.read().expect("op") {
              wasmparser::Operator::CallIndirect { .. } => call_indirect_count += 1,
              wasmparser::Operator::Call { function_index } => {
                direct_calls.entry(func_idx).or_default().push(function_index);
              }
              wasmparser::Operator::BrTable { targets } => {
                let target_count = targets.targets().count();
                br_table_targets.entry(func_idx).or_default().push(target_count);
              }
              _ => {}
            }
          }
        }
        _ => {}
      }
    }
    assert_eq!(call_indirect_count, 0, "Dyn Trait WASM dispatch must emit zero CallIndirect");
    assert_eq!(table_entries, 0, "Dyn Trait WASM dispatch must add zero funcref table entries");
    let run_fn_idx = exported_run_idx.expect("run-core-dyn-test export must exist");
    let mut pending = vec![run_fn_idx];
    let mut visited = std::collections::HashSet::new();
    let mut reachable_br_targets = Vec::new();
    while let Some(idx) = pending.pop() {
      if !visited.insert(idx) {
        continue;
      }
      if let Some(counts) = br_table_targets.get(&idx) {
        reachable_br_targets.extend(counts.iter().copied());
      }
      if let Some(callees) = direct_calls.get(&idx) {
        pending.extend(callees.iter().copied());
      }
    }
    assert!(
      reachable_br_targets.contains(&2),
      "Dyn Trait WASM dispatch from run-core-dyn-test must reach a 2-arm BrTable trampoline, got: {reachable_br_targets:?}"
    );
    let dyn_result = call_core_wasm_f64(&wasm_bytes, "run-core-dyn-test");
    assert_eq!(dyn_result, 28.0, "run-core-dyn-test must compute (10+3) + (5*3) = 28");

    let load_wasi_entries = |snippet: &str| {
      builtins::effects::init_effects_states();
      let mut snapshot = snapshot::Snapshot::default();
      let mut file = snapshot::create_file_from_snippet(snippet).expect("test snippet should parse");
      annotate_snippet_macros(&mut file);
      file.defs.get_mut("main!").expect("main! entry").schema = Arc::new(CalcitTypeAnnotation::from_function_parts(
        vec![],
        Arc::new(CalcitTypeAnnotation::Unit),
      ));
      snapshot.files.insert("app.main".to_owned(), file);
      prepare_snapshot_entries(snapshot)
    };

    let entries = load_wasi_entries(valid_code);
    run_check_only(&entries).expect("valid WASI dyn trait snippet should preprocess");
    calcit::wasm::emit_wasm::check_wasi_component(&entries.init_ns, &entries.init_def, calcit::wasm::emit_wasm::WasiWorld::Command)
      .expect("pure Dyn Trait program must pass WASI 0.3 command component check");

    // A boxed concrete impl that invokes a host capability disallowed on Core WASM (`wait-ms`)
    // must be caught through the reachable BrTable trampoline, while an unboxed impl must not poison Core WASM.
    let bad_wasi_code = r#"
deftrait TaskPlugin
  .step $ Fn Self (-> Number)

defstruct GoodWorker (:n Number) (:impls TaskPlugin)
defimpl GoodWorker TaskPlugin $ .step $ fn (self)
  hint-fn $ Fn GoodWorker (-> Number)
  :n self

defstruct BadWorker (:n Number) (:impls TaskPlugin)
defimpl BadWorker TaskPlugin $ .step $ fn (self)
  hint-fn $ Fn BadWorker (-> Number)
  do (wait-ms 1) (:n self)

defn main! ()
  hint-fn $ Fn (-> Unit)
  let
      w $ dyn:box (BadWorker :n 7) TaskPlugin
      _n $ w .step
    , &unit
"#;
    let bad_core_entries = load_wasi_entries(bad_wasi_code);
    run_check_only(&bad_core_entries).expect("snippet preprocesses");
    let core_err = calcit::wasm::emit_wasm::emit_wasm_with_world(
      &bad_core_entries.init_ns,
      &bad_core_entries.init_def,
      emit_str,
      calcit::wasm::emit_wasm::WasmTarget::Core,
      calcit::wasm::emit_wasm::WasmBoundary::Native,
      calcit::wasm::emit_wasm::WasiWorld::Command,
    )
    .expect_err("Core WASM must catch disallowed capability inside reachable Dyn Trait BrTable arm");
    assert!(
      core_err.contains("E_WASM_CAPABILITY") || core_err.contains("E_WASM_TARGET"),
      "expected E_WASM_CAPABILITY/E_WASM_TARGET, got: {core_err}"
    );

    // WASI Native boundary must reject component-only `read-stdin-text` inside a reachable Dyn Trait arm.
    let bad_native_wasi = bad_wasi_code.replace("(wait-ms 1)", "(read-stdin-text)");
    let bad_native_entries = load_wasi_entries(&bad_native_wasi);
    run_check_only(&bad_native_entries).expect("bad WASI native snippet preprocesses");
    let wasi_err = calcit::wasm::emit_wasm::emit_wasm_with_world(
      &bad_native_entries.init_ns,
      &bad_native_entries.init_def,
      emit_str,
      calcit::wasm::emit_wasm::WasmTarget::Wasi,
      calcit::wasm::emit_wasm::WasmBoundary::Native,
      calcit::wasm::emit_wasm::WasiWorld::Command,
    )
    .expect_err("WASI must catch disallowed capability inside reachable Dyn Trait impl");
    assert!(
      wasi_err.contains("E_WASI_COMMAND_CAPABILITY") || wasi_err.contains("E_WASM_TARGET"),
      "expected E_WASI_COMMAND_CAPABILITY, got: {wasi_err}"
    );

    // WASI 0.3 Component check must accept bounded `.walk-dir` on Command, reject it on HTTP/Core,
    // and catch genuinely unsupported WASI Command dependencies inside a reachable Dyn Trait arm.
    let walk_component_wasi = bad_wasi_code.replace("(wait-ms 1)", "(.walk-dir (FsPath :value |.))");
    let walk_component_entries = load_wasi_entries(&walk_component_wasi);
    run_check_only(&walk_component_entries).expect("walk-dir component snippet preprocesses");
    calcit::wasm::emit_wasm::check_wasi_component(
      &walk_component_entries.init_ns,
      &walk_component_entries.init_def,
      calcit::wasm::emit_wasm::WasiWorld::Command,
    )
    .expect("WASI 0.3 command component check should allow bounded .walk-dir inside reachable Dyn Trait impl");

    let walk_core_err = calcit::wasm::emit_wasm::emit_wasm_with_world(
      &walk_component_entries.init_ns,
      &walk_component_entries.init_def,
      emit_str,
      calcit::wasm::emit_wasm::WasmTarget::Core,
      calcit::wasm::emit_wasm::WasmBoundary::Native,
      calcit::wasm::emit_wasm::WasiWorld::Command,
    )
    .expect_err("Core WASM must reject .walk-dir inside reachable Dyn Trait impl");
    assert!(
      walk_core_err.contains("E_WASM_CAPABILITY"),
      "expected E_WASM_CAPABILITY, got: {walk_core_err}"
    );

    let bad_component_wasi = bad_wasi_code.replace(
      "hint-fn $ Fn BadWorker (-> Number)\n  do (wait-ms 1)",
      "hint-fn $ Fn BadWorker (-> Number) (:open :decode)\n  do (&try-parse-cirru-edn Result \"|do 1\")",
    );
    let bad_component_entries = load_wasi_entries(&bad_component_wasi);
    run_check_only(&bad_component_entries).expect("bad component snippet preprocesses");
    let comp_err = calcit::wasm::emit_wasm::check_wasi_component(
      &bad_component_entries.init_ns,
      &bad_component_entries.init_def,
      calcit::wasm::emit_wasm::WasiWorld::Command,
    )
    .expect_err("WASI 0.3 command component check must catch unsupported op inside reachable Dyn Trait impl");
    assert!(
      (comp_err.contains("E_WASI_COMMAND_CAPABILITY") || comp_err.contains("E_WASI_COMMAND_DEPENDENCY"))
        && !comp_err.contains("E_WASI_COMMAND_INDIRECT")
        && comp_err.contains("&try-parse-cirru-edn"),
      "expected WASI component dependency error for &try-parse-cirru-edn, got: {comp_err}"
    );
  });
}

#[cfg(feature = "wasm")]
fn call_core_wasm_f64(wasm_bytes: &[u8], export_name: &str) -> f64 {
  let engine = wasmtime::Engine::default();
  let module = wasmtime::Module::new(&engine, wasm_bytes).expect("valid core wasm module");
  let mut linker = wasmtime::Linker::new(&engine);
  let mut registered = HashSet::new();
  for import in module.imports() {
    let key = (import.module().to_owned(), import.name().to_owned());
    if !registered.insert(key) {
      continue;
    }
    if let wasmtime::ExternType::Func(func_ty) = import.ty() {
      let result_tys: Vec<_> = func_ty.results().collect();
      linker
        .func_new(import.module(), import.name(), func_ty, move |_caller, _params, results| {
          for (idx, ty) in result_tys.iter().enumerate() {
            results[idx] = match ty {
              wasmtime::ValType::I32 => wasmtime::Val::I32(0),
              wasmtime::ValType::I64 => wasmtime::Val::I64(0),
              wasmtime::ValType::F32 => wasmtime::Val::F32(0),
              wasmtime::ValType::F64 => wasmtime::Val::F64(0),
              _ => wasmtime::Val::I32(0),
            };
          }
          Ok(())
        })
        .expect("stub import");
    }
  }
  let mut store = wasmtime::Store::new(&engine, ());
  let instance = linker.instantiate(&mut store, &module).expect("instantiate core wasm");
  let func = instance
    .get_typed_func::<(), f64>(&mut store, export_name)
    .unwrap_or_else(|err| panic!("missing export `{export_name}`: {err}"));
  func
    .call(&mut store, ())
    .unwrap_or_else(|err| panic!("call `{export_name}`: {err}"))
}

#[cfg(feature = "wasm")]
#[test]
fn dyn_trait_wasm_handles_closed_generic_spread_nan_equality_and_json_scalar_hash() {
  run_with_large_stack(|| {
    injection::inject_platform_apis();
    let _strict = StrictTypesReset::enabled();
    let _no_audit = ProofAuditReset::disabled();

    let load_entries = |snippet: &str| {
      builtins::effects::init_effects_states();
      let mut snapshot = snapshot::Snapshot::default();
      let mut file = snapshot::create_file_from_snippet(snippet).expect("test snippet should parse");
      annotate_snippet_macros(&mut file);
      file.defs.get_mut("main!").expect("main! entry").schema = Arc::new(CalcitTypeAnnotation::from_function_parts(
        vec![],
        Arc::new(CalcitTypeAnnotation::Unit),
      ));
      snapshot.files.insert("app.main".to_owned(), file);
      prepare_snapshot_entries(snapshot)
    };

    let code = r#"
deftrait Plugin
  .emit-code $ Fn Self Number (-> Number)

defstruct ItemA (:v Number) (:impls Plugin)
defimpl ItemA Plugin $ .emit-code $ fn (self n) (hint-fn $ Fn ItemA Number (-> Number)) (&+ (:v self) n)

defn box-closed (x)
  hint-fn $ Fn T (-> (Dyn Plugin)) (:generics T)
  dyn:box (ItemA :v 10) Plugin

defn run-closed-spread ()
  hint-fn $ Fn (-> Number)
  let
      f box-closed
      a $ f true
      b $ f & ([] false)
    &+ (.emit-code a 3) (.emit-code b 3)

defwasm-export check-all-dyn-edge-cases ()
  hint-fn $ Fn (-> Number)
  let
      spread-res $ run-closed-spread
      nan-val $ &/ 0.0 0.0
      nan-eq $ &= (dyn:box nan-val ToString) (dyn:box nan-val ToString)
      json-res $ &try-parse-json Result |true
      boxed-bool-hash $ match json-res
        (:ok raw) (&hash (assert-type raw Bool))
        (:err _) 0
      num-hash-ok $ &= (&hash 16392) (&hash (assert-type 16392 Number))
      disjoint-scalars $ and (not (&= (dyn:box false ToString) (dyn:box 0 ToString))) (not (&= (dyn:box true ToString) (dyn:box 1 ToString))) (not (&= (dyn:box nil Debug) (dyn:box 0 Debug)))
      refined-eq $ &= (dyn:box 1 ToString) (dyn:box (assert-type 1 Int32) ToString)
      refined-hash-eq $ &= (&hash (dyn:box 1 ToString)) (&hash (dyn:box (assert-type 1 Int32) ToString))
    if (and (&= spread-res 26) nan-eq num-hash-ok (&= boxed-bool-hash (&hash true)) disjoint-scalars refined-eq refined-hash-eq) 1 0

defn main! ()
  hint-fn $ Fn (-> Unit)
  let ((_ok (check-all-dyn-edge-cases))) , &unit
"#;
    let entries = load_entries(code);
    run_check_only(&entries).expect("edge-case dyn trait snippet should preprocess");

    let out_dir = tempfile::tempdir().expect("temp dir");
    let emit_str = out_dir.path().to_str().expect("utf8 path");
    calcit::wasm::emit_wasm::emit_wasm_with_world(
      &entries.init_ns,
      &entries.init_def,
      emit_str,
      calcit::wasm::emit_wasm::WasmTarget::Core,
      calcit::wasm::emit_wasm::WasmBoundary::Native,
      calcit::wasm::emit_wasm::WasiWorld::Command,
    )
    .expect("Core WASM emit for closed generic dyn:box, NaN eq, and boxed JSON hash must succeed");

    let wasm_bytes = fs::read(out_dir.path().join("program.wasm")).expect("program.wasm");
    assert_eq!(call_core_wasm_f64(&wasm_bytes, "check-all-dyn-edge-cases"), 1.0);
  });
}

#[cfg(feature = "wasm")]
#[test]
fn str_concat_and_multi_arg_str_reject_nil_in_wasm() {
  run_with_large_stack(|| {
    injection::inject_platform_apis();
    let _strict = StrictTypesReset::enabled();
    let _no_audit = ProofAuditReset::disabled();

    for call_expr in ["str prefix nil", "&str:concat prefix nil"] {
      let code = format!(
        r#"
defwasm-export check-nil-str (prefix)
  hint-fn $ Fn String (-> String)
  {call_expr}

defn main! ()
  hint-fn $ Fn (-> Unit)
  let ((_s (check-nil-str |a))) , &unit
"#
      );
      builtins::effects::init_effects_states();
      let mut snapshot = snapshot::Snapshot::default();
      let mut file = snapshot::create_file_from_snippet(&code).expect("test snippet should parse");
      annotate_snippet_macros(&mut file);
      file.defs.get_mut("main!").expect("main! entry").schema = Arc::new(CalcitTypeAnnotation::from_function_parts(
        vec![],
        Arc::new(CalcitTypeAnnotation::Unit),
      ));
      snapshot.files.insert("app.main".to_owned(), file);
      let entries = prepare_snapshot_entries(snapshot);
      run_check_only(&entries).expect("nil str call snippet should preprocess");

      let out_dir = tempfile::tempdir().expect("temp dir");
      let emit_str = out_dir.path().to_str().expect("utf8 path");
      let err = calcit::wasm::emit_wasm::emit_wasm_with_world(
        &entries.init_ns,
        &entries.init_def,
        emit_str,
        calcit::wasm::emit_wasm::WasmTarget::Core,
        calcit::wasm::emit_wasm::WasmBoundary::Native,
        calcit::wasm::emit_wasm::WasiWorld::Command,
      )
      .expect_err("WASM codegen must reject nil operands in str / &str:concat");
      assert!(
        err.contains("&str:concat does not accept nil") && err.contains(".unwrap-or"),
        "unexpected error for {call_expr}: {err}"
      );
    }
  });
}

#[cfg(feature = "wasm")]
#[test]
fn closed_defunion_trait_dispatch_on_wasm_handles_structs_and_rejects_colliding_scalars() {
  run_with_large_stack(|| {
    injection::inject_platform_apis();
    let _strict = StrictTypesReset::enabled();
    let _no_audit = ProofAuditReset::disabled();

    let load_entries = |snippet: &str| {
      builtins::effects::init_effects_states();
      let mut snapshot = snapshot::Snapshot::default();
      let mut file = snapshot::create_file_from_snippet(snippet).expect("test snippet should parse");
      annotate_snippet_macros(&mut file);
      file.defs.get_mut("main!").expect("main! entry").schema = Arc::new(CalcitTypeAnnotation::from_function_parts(
        vec![],
        Arc::new(CalcitTypeAnnotation::Unit),
      ));
      snapshot.files.insert("app.main".to_owned(), file);
      prepare_snapshot_entries(snapshot)
    };

    let code = r#"
defstruct Circle (:r Number)
defstruct Rect (:w Number) (:h Number)

defunion Shape Circle Rect String

defn pick-shape (k)
  hint-fn $ Fn Number (-> Shape)
  if (&= k 0)
    Circle :r 3
    if (&= k 1) (Rect :w 4 :h 5) |hello

defn hash-any (x)
  hint-fn $ Fn T (-> Number) (:generics T) (:where (T Hash))
  .hash x

defwasm-export check-closed-union-dispatch ()
  hint-fn $ Fn (-> Number)
  let
      s0 $ pick-shape 0
      s1 $ pick-shape 1
      s2 $ pick-shape 2
      h0-ok $ &= (hash-any s0) (hash (Circle :r 3))
      h1-raw $ assert-type (&trait-call Hash :hash s1) Number
      h1-ok $ &= h1-raw (hash (Rect :w 4 :h 5))
      h2-ok $ &= (hash-any s2) (hash |hello)
    if (and h0-ok h1-ok h2-ok) 1 0

defn main! ()
  hint-fn $ Fn (-> Unit)
  let ((_ok (check-closed-union-dispatch))) , &unit
"#;
    let entries = load_entries(code);
    run_check_only(&entries).expect("closed union dispatch snippet should preprocess");

    let out_dir = tempfile::tempdir().expect("temp dir");
    let emit_str = out_dir.path().to_str().expect("utf8 path");
    calcit::wasm::emit_wasm::emit_wasm_with_world(
      &entries.init_ns,
      &entries.init_def,
      emit_str,
      calcit::wasm::emit_wasm::WasmTarget::Core,
      calcit::wasm::emit_wasm::WasmBoundary::Native,
      calcit::wasm::emit_wasm::WasiWorld::Command,
    )
    .expect("Core WASM emit for closed defunion trait/method dispatch must succeed");

    let wasm_bytes = fs::read(out_dir.path().join("program.wasm")).expect("program.wasm");
    assert_eq!(call_core_wasm_f64(&wasm_bytes, "check-closed-union-dispatch"), 1.0);

    let colliding_code = r#"
defunion ScalarMix Bool Number

defn pick-mix (flag)
  hint-fn $ Fn Bool (-> ScalarMix)
  if flag true 42

defn hash-any (x)
  hint-fn $ Fn T (-> Number) (:generics T) (:where (T Hash))
  .hash x

defwasm-export check-colliding-scalars ()
  hint-fn $ Fn (-> Number)
  hash-any (pick-mix true)

defn main! ()
  hint-fn $ Fn (-> Unit)
  let ((_ok (check-colliding-scalars))) , &unit
"#;
    let colliding_entries = load_entries(colliding_code);
    run_check_only(&colliding_entries).expect("colliding scalar union snippet should preprocess");

    let colliding_out_dir = tempfile::tempdir().expect("temp dir");
    let colliding_emit_str = colliding_out_dir.path().to_str().expect("utf8 path");
    let err = calcit::wasm::emit_wasm::emit_wasm_with_world(
      &colliding_entries.init_ns,
      &colliding_entries.init_def,
      colliding_emit_str,
      calcit::wasm::emit_wasm::WasmTarget::Core,
      calcit::wasm::emit_wasm::WasmBoundary::Native,
      calcit::wasm::emit_wasm::WasiWorld::Command,
    )
    .expect_err("WASM codegen must reject closed union with colliding scalar representations");
    assert!(
      err.contains("E_WASM_TRAIT_TYPE_EVIDENCE"),
      "unexpected error for colliding scalar union dispatch: {err}"
    );
  });
}

#[test]
fn eq_where_bounds_reject_non_eq_types_and_accept_method() {
  run_with_large_stack(|| {
    injection::inject_platform_apis();
    let _strict = StrictTypesReset::enabled();
    let _no_audit = ProofAuditReset::disabled();

    let prepare_app = |app_code: &str| {
      builtins::effects::init_effects_states();
      let mut snap = snapshot::Snapshot::default();
      snap.files.insert(
        "app.main".to_owned(),
        snapshot::create_file_from_snippet(app_code).expect("app code should parse"),
      );
      prepare_snapshot_entries(snap)
    };
    let run_app = |app_code: &str| {
      let entries = prepare_app(app_code);
      let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);
      let compile_res =
        runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default());
      (compile_res, warnings.into_inner(), entries)
    };

    let positive = r#"
ns app.main
defn main! ()
  hint-fn $ Fn (-> Unit)
  let
      m1 .list?
      m2 .leaf?
      methods $ [] m1 m2
      _a $ = 1 1 1
      _b $ not= |a |b
      _c $ /= :x :y
      _d $ = m1 m1
      _e $ not= m1 m2
      _f $ /= m1 m2
      _g $ &list:includes? methods m1
      _h $ includes? methods m1
      _i $ &list:includes? ([] 1 2) 1
      _j $ includes? ([] 1 2) 1
    , &unit
"#;
    let (res, warnings, _entries) = run_app(positive);
    assert!(res.is_ok(), "eq positive test failed: {res:?}");
    assert!(warnings.is_empty(), "eq positive test warnings: {warnings:?}");
    let fresh_entries = prepare_app(positive);
    run_check_only(&fresh_entries).expect("eq positive test should pass check-only");

    for (label, bad_code) in [
      (
        "= rejects Fn",
        "ns app.main\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  let ((_x (= inc dec)))\n    , &unit",
      ),
      (
        "= rejects Ref",
        "ns app.main\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  let ((a (ref 1)) (b (ref 1)) (_x (= a b)))\n    , &unit",
      ),
      (
        "= rejects JsObject",
        "ns app.main\ndefn check-js (a b)\n  hint-fn $ Fn JsObject JsObject (-> Bool)\n  = a b\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  , check-js\n  , &unit",
      ),
      (
        "= rejects FfiResource",
        "ns app.main\ndefn check-res (a b)\n  hint-fn $ Fn FfiResource FfiResource (-> Bool)\n  = a b\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  , check-res\n  , &unit",
      ),
      (
        "= rejects Any",
        "ns app.main\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  let ((a (any:box 1)) (b (any:box 1)) (_x (= a b)))\n    , &unit",
      ),
      (
        "= rejects DynTrait",
        "ns app.main\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  let ((a (dyn:box 1 ToString)) (b (dyn:box 1 ToString)) (_x (= a b)))\n    , &unit",
      ),
      (
        "= rejects unproven Dynamic",
        "ns app.main\ndefn check-dyn (a b)\n  hint-fn $ Fn Dynamic Dynamic (-> Bool)\n  = a b\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  , check-dyn\n  , &unit",
      ),
      (
        "not= rejects Fn",
        "ns app.main\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  let ((_x (not= inc dec)))\n    , &unit",
      ),
      (
        "/= rejects Ref",
        "ns app.main\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  let ((a (ref 1)) (b (ref 1)) (_x (/= a b)))\n    , &unit",
      ),
      (
        "&list:includes? rejects Fn",
        "ns app.main\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  let ((_x (&list:includes? ([] inc dec) inc)))\n    , &unit",
      ),
      (
        "&list:includes? rejects Dynamic",
        "ns app.main\ndefn check-list (xs item)\n  hint-fn $ Fn (List Dynamic) Dynamic (-> Bool)\n  &list:includes? xs item\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  , check-list\n  , &unit",
      ),
      (
        "includes? on List rejects Fn",
        "ns app.main\ndefn main! ()\n  hint-fn $ Fn (-> Unit)\n  let ((_x (includes? ([] inc dec) inc)))\n    , &unit",
      ),
    ] {
      let (_res, warnings, _entries) = run_app(bad_code);
      assert!(
        warnings.iter().any(|w| w.code() == Some("E_GENERIC_WHERE_BOUND_MISMATCH")),
        "{label} should emit E_GENERIC_WHERE_BOUND_MISMATCH, got: {warnings:?}"
      );
      let fresh_entries = prepare_app(bad_code);
      let check_err = run_check_only(&fresh_entries).expect_err(&format!("{label} should fail strict check-only"));
      assert!(
        check_err.contains("E_GENERIC_WHERE_BOUND_MISMATCH") || check_err.contains("Found 1 errors during preprocessing"),
        "{label} check-only error should cite E_GENERIC_WHERE_BOUND_MISMATCH or fail preprocessing: {check_err}"
      );
    }
  });
}

#[test]
fn macro_expanded_predicate_dispatch_prunes_impossible_branches() {
  run_with_large_stack(|| {
    injection::inject_platform_apis();
    let _strict = StrictTypesReset::enabled();
    let _no_audit = ProofAuditReset::disabled();
    let app = r#"
ns app.main
defstruct Shape (:name String)
defmacro wrap-comp (body)
  quasiquote $ let
      res ~body
    if (&struct? res) (&struct:matches? res Shape)
      if (list? res) (&list:first res)
        if (map? res) (&map:contains? res :a) false
defn check-map ()
  hint-fn $ Fn (-> Dynamic) (:open :reflect)
  wrap-comp $ {} (:a 1)
defn check-list ()
  hint-fn $ Fn (-> Dynamic) (:open :reflect)
  wrap-comp $ [] 1 2
defn check-struct ()
  hint-fn $ Fn (-> Dynamic) (:open :reflect)
  wrap-comp $ Shape :name |ok
defn main! ()
  hint-fn $ Fn (-> Unit)
  , check-map
  , check-list
  , check-struct
  , &unit
"#;
    let entries = load_snippet_entries(app);
    run_check_only(&entries).expect("macro-expanded predicate dispatch must prune impossible branches");

    // Coarse `(struct? m)` on a provably non-struct (`Map`) prunes its true branch (avoiding E_PROC_ARG_TYPE_MISMATCH
    // on `&struct:matches?`), while `(&struct:matches? g Greeter)` inside `defimpl` preserves its runtime guard.
    let guarded_matches_on_map = r#"
ns app.main
defstruct Shape (:name String)
defn main! ()
  hint-fn $ Fn (-> Unit) (:open :reflect)
  let
      m $ {} (:a 1)
    if (&struct? m) (&struct:matches? m Shape) (&map:contains? m :a)
  , &unit
"#;
    let map_entries = load_snippet_entries(guarded_matches_on_map);
    run_check_only(&map_entries).expect("(if (struct? m) ...) on Map must prune impossible true branch");

    // Pruning an impossible branch must still evaluate a non-literal condition so runtime
    // errors in the condition itself are preserved.
    let failing_cond_app = r#"
ns app.main
defn open-map ()
  hint-fn $ Fn (-> Dynamic)
  {} (:a 1)
defn main! ()
  hint-fn $ Fn (-> Unit)
  if (let ((_ (&list:nth (open-map) 0))) true) :reached :never
  , &unit
"#;
    let _non_strict = StrictTypesReset::disabled();
    let failing_cond_entries = load_snippet_entries(failing_cond_app);
    calcit::run_program(failing_cond_entries.init_ns, failing_cond_entries.init_def, &[])
      .expect_err("pruned branch must preserve runtime failure inside condition");
    drop(_non_strict);

    let reachable_error_app = r#"
ns app.main
defn main! ()
  hint-fn $ Fn (-> Unit) (:open :reflect)
  let
      res $ {} (:a 1)
    if (map? res) (&list:first res) false
  , &unit
"#;
    let bad_entries = load_snippet_entries(reachable_error_app);
    let err = run_check_only(&bad_entries).expect_err("reachable mismatch must still fail strict check-only");
    assert!(
      err.contains("E_PROC_ARG_TYPE_MISMATCH") || err.contains("Found 1 errors during preprocessing"),
      "unexpected reachable branch error: {err}"
    );
  });
}

#[test]
fn runtime_type_predicates_and_legacy_styles_block_while_open_boundaries_downgrade() {
  run_with_large_stack(|| {
    let entries = load_snippet_entries(
      "def ShowTrait $ deftrait ShowTrait\n  .show $ Fn Self (-> String)\n\ndefstruct Box (:value Number) (:impls ShowTrait)\n\ndefimpl Box ShowTrait\n  .show $ fn (self) (str (:value self))\n\ndefenum Choice (:some Number) (:none)\n\ndefenum ShadowOption (:some Number) (:none)\n\ndefn legacy-case (raw num text shadowed)\n  hint-fn $ Fn Dynamic Number String ShadowOption (-> Dynamic)\n  let\n      DynBox $ defstruct DynBox (:value Number)\n      dyn-impl $ defimpl DynBox ShowTrait\n        .show $ fn (self) (str (:value self))\n      is-list $ list? raw\n      is-nil $ nil? raw\n      is-lit-nil $ nil? nil\n      is-non-nil $ non-nil? raw\n      is-dead-nil $ nil? num\n      is-dead-non-nil $ non-nil? text\n      is-dead-shadow $ nil? shadowed\n      kind $ &type-of raw\n      lit-kind $ &type-of 1\n      is-struct $ &struct? raw\n      anon $ %{} _ (:x 1)\n    [] is-list is-nil is-lit-nil is-non-nil is-dead-nil is-dead-non-nil is-dead-shadow kind lit-kind is-struct anon\n\ndefn plain-helper (raw)\n  hint-fn $ Fn Dynamic (-> String)\n  &type-of raw\n\ndefn open-legacy-case (raw)\n  hint-fn $ Fn Dynamic (-> Dynamic) (:open :reflect)\n  let\n      callee-kind $ plain-helper raw\n      is-list $ list? raw\n      is-nil $ nil? raw\n      is-lit-nil $ nil? nil\n      is-non-nil $ non-nil? raw\n      kind $ &type-of raw\n      lit-kind $ &type-of 1\n      is-struct $ &struct? raw\n    [] callee-kind is-list is-nil is-lit-nil is-non-nil kind lit-kind is-struct\n\ndefn modern-case (opt)\n  hint-fn $ Fn (Option Number) (-> Number)\n  let\n      b $ Box :value 2\n      c $ Choice :some (:value b)\n    match opt\n      (:some n) (+ n (:value b))\n      (:none) 0\n\ndefn main! ()\n  [] (legacy-case 1 4 |ok (ShadowOption :none)) (open-legacy-case 1) (modern-case (Option :some 3))",
    );

    let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);
    let _ = runner::preprocess::take_advisories();
    runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, "legacy-case", &warnings, &CallStackList::default())
      .expect("legacy patterns should preprocess into advisories");
    let legacy_advisories = runner::preprocess::take_advisories();

    assert!(
      warnings.borrow().iter().all(|warning| !matches!(
        warning.code(),
        Some("E_LEGACY_NIL_USAGE" | "E_RUNTIME_TYPE_PREDICATE" | "W_RUNTIME_TYPE_PREDICATE" | "E_LEGACY_DYNAMIC_STYLE")
      )),
      "migration advisories are reported through advisory channel, got {:?}",
      warnings.borrow()
    );
    let (blocking, notes) = runner::preprocess::split_blocking_advisories(legacy_advisories);
    assert!(
      notes.is_empty(),
      "unannotated legacy-case must not emit downgraded notes: {notes:?}"
    );

    let nil_errors: Vec<_> = blocking
      .iter()
      .filter(|a| a.code() == Some("E_LEGACY_NIL_USAGE"))
      .map(|a| a.message().to_owned())
      .collect();
    // nil? num, non-nil? text, nil? shadowed -> 3 blocking E_LEGACY_NIL_USAGE errors
    assert_eq!(nil_errors.len(), 3, "expected 3 E_LEGACY_NIL_USAGE errors, got {blocking:?}");
    assert!(
      blocking.iter().all(|a| a.code() != Some(snapshot::OPTION_NIL_CHECK_ERROR)),
      "shadowed non-core enum must emit E_LEGACY_NIL_USAGE, not E_OPTION_NIL_CHECK: {blocking:?}"
    );
    assert!(
      nil_errors
        .iter()
        .any(|msg| msg.contains("`nil?` on non-nullable type `:number` is always false")),
      "{nil_errors:?}"
    );
    assert!(
      nil_errors
        .iter()
        .any(|msg| msg.contains("`non-nil?` on non-nullable type `:string` is always true")),
      "{nil_errors:?}"
    );

    let dyn_errors: Vec<_> = blocking
      .iter()
      .filter(|a| a.code() == Some("E_LEGACY_DYNAMIC_STYLE"))
      .map(|a| a.message().to_owned())
      .collect();
    // %{} _ -> 1 blocking E_LEGACY_DYNAMIC_STYLE error
    assert_eq!(dyn_errors.len(), 1, "expected 1 E_LEGACY_DYNAMIC_STYLE error, got {blocking:?}");
    assert!(
      dyn_errors.iter().any(|msg| msg.contains("`%{} _`")),
      "expected E_LEGACY_DYNAMIC_STYLE for `%{{}} _`, got {dyn_errors:?}"
    );

    let pred_errors: Vec<(Vec<u16>, String)> = blocking
      .iter()
      .filter(|a| a.code() == Some("E_RUNTIME_TYPE_PREDICATE"))
      .map(|a| {
        assert_eq!(a.location().def.as_ref(), "legacy-case");
        (a.location().coord.as_ref().to_vec(), a.message().to_owned())
      })
      .collect();
    // list?, nil? raw, nil? nil, non-nil? raw, type-of raw, type-of 1, struct? -> 7 blocking errors
    assert_eq!(
      pred_errors.len(),
      7,
      "expected 7 E_RUNTIME_TYPE_PREDICATE errors, got {pred_errors:?}"
    );
    let expected_pred_sites: [(&[u16], &str); 7] = [
      (&[4, 1, 2, 1], "`list?`"),
      (&[4, 1, 3, 1], "`nil?`"),
      (&[4, 1, 4, 1], "`nil?`"),
      (&[4, 1, 5, 1], "`non-nil?`"),
      (&[4, 1, 9, 1], "`&type-of`"),
      (&[4, 1, 10, 1], "`&type-of`"),
      (&[4, 1, 11, 1], "`&struct?`"),
    ];
    for (expected_coord, expected_name) in expected_pred_sites {
      assert!(
        pred_errors
          .iter()
          .any(|(coord, msg)| coord.as_slice() == expected_coord && msg.contains(expected_name)),
        "expected E_RUNTIME_TYPE_PREDICATE for {expected_name} at {expected_coord:?}, got {pred_errors:?}"
      );
    }

    // Explicit `(:open :reflect)` boundary downgrades the 7 predicates inside its body to
    // `W_RUNTIME_TYPE_PREDICATE` notes, while a separate unannotated callee (`plain-helper`) still blocks.
    let open_warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);
    let _ = runner::preprocess::take_advisories();
    runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, "open-legacy-case", &open_warnings, &CallStackList::default())
      .expect("open boundary with callee should preprocess into advisories");
    let open_advisories = runner::preprocess::take_advisories();
    let (open_blocking, open_notes) = runner::preprocess::split_blocking_advisories(open_advisories);
    assert_eq!(
      open_blocking.len(),
      1,
      "only unannotated callee `plain-helper` should block: {open_blocking:?}"
    );
    assert_eq!(open_blocking[0].code(), Some("E_RUNTIME_TYPE_PREDICATE"));
    assert_eq!(open_blocking[0].location().def.as_ref(), "plain-helper");
    assert_eq!(
      open_notes
        .iter()
        .filter(|a| a.code() == Some("W_RUNTIME_TYPE_PREDICATE") && a.location().def.as_ref() == "open-legacy-case")
        .count(),
      7,
      "expected 7 downgraded W_RUNTIME_TYPE_PREDICATE notes on open-legacy-case: {open_notes:?}"
    );

    let modern_warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);
    let _ = runner::preprocess::take_advisories();
    runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, "modern-case", &modern_warnings, &CallStackList::default())
      .expect("modern Option/nominal match case should preprocess cleanly");
    let modern_advisories = runner::preprocess::take_advisories();
    assert!(
      modern_warnings.borrow().iter().all(|warning| !matches!(
        warning.code(),
        Some("E_LEGACY_NIL_USAGE" | "W_RUNTIME_TYPE_PREDICATE" | "E_LEGACY_DYNAMIC_STYLE")
      )),
      "unexpected migration warnings: {:?}",
      modern_warnings.borrow()
    );
    assert!(
      modern_advisories.iter().all(|a| !matches!(
        a.code(),
        Some("E_LEGACY_NIL_USAGE" | "W_RUNTIME_TYPE_PREDICATE" | "E_LEGACY_DYNAMIC_STYLE")
      )),
      "canonical Box/Choice/Option/match code must not emit legacy migration warnings: {modern_advisories:?}"
    );

    let fresh_entries = load_snippet_entries("defn main! ()\n  [] (nil? 1) (%{} _)");
    let err = run_check_only(&fresh_entries).expect_err("legacy nil and prototype styles must fail run_check_only");
    assert!(err.contains(snapshot::LEGACY_NIL_USAGE_ERROR), "{err}");
    assert!(err.contains(snapshot::LEGACY_DYNAMIC_STYLE_ERROR), "{err}");
    assert!(
      !err.contains(snapshot::OPTION_ERASED_ERROR),
      "must not misreport as E_OPTION_ERASED_TO_NIL: {err}"
    );

    // Diagnostic rechecks of a polymorphic let-bound lambda (`f` called with both `nil` and `1`)
    // must keep body-level W_RUNTIME_TYPE_PREDICATE without publishing E_LEGACY_NIL_USAGE.
    let poly_lambda_entries = load_snippet_entries(
      "defn main! ()\n  hint-fn $ Fn (-> Dynamic) (:open :reflect)\n  let ((f (fn (x) (non-nil? x))))\n    [] (f nil) (f 1)",
    );
    run_check_only(&poly_lambda_entries).expect("polymorphic let lambda with non-nil? must pass check-only");
    let poly_advisories = runner::preprocess::take_advisories();
    assert!(
      poly_advisories.iter().all(|a| a.code() != Some(snapshot::LEGACY_NIL_USAGE_ERROR)),
      "diagnostic recheck must not emit E_LEGACY_NIL_USAGE: {poly_advisories:?}"
    );

    // Literal spreads that expand to a single concrete argument must be rejected like fixed-arity calls,
    // while unknown runtime spreads retain non-blocking W_RUNTIME_TYPE_PREDICATE inside (:open :reflect).
    let literal_spread_entries = load_snippet_entries("defn main! ()\n  [] (nil? & ([] 1)) (non-nil? & ([] |a))");
    let err = run_check_only(&literal_spread_entries).expect_err("literal spread on concrete type must fail with E_LEGACY_NIL_USAGE");
    assert!(err.contains("Found 2 legacy nil usage(s)"), "{err}");

    let runtime_spread_entries = load_snippet_entries(
      "defn main! ()\n  hint-fn $ Fn (-> Dynamic) (:open :reflect)\n  let ((xs (assert-type ([] 1) (List Number))))\n    non-nil? & xs",
    );
    run_check_only(&runtime_spread_entries).expect("runtime spread of unknown length keeps non-blocking advisory");

    // Capture replay when `recur` invalidates an entry-only refinement must roll back
    // first-pass body advisories so a mutable Dynamic capture passes with a note inside (:open :reflect).
    struct CaptureCodegenGuard(bool);
    impl Drop for CaptureCodegenGuard {
      fn drop(&mut self) {
        calcit::codegen::set_codegen_mode(self.0);
      }
    }
    let _capture_js_mode = {
      let prev = calcit::codegen::codegen_mode();
      calcit::codegen::set_codegen_mode(true);
      CaptureCodegenGuard(prev)
    };
    let capture_replay_entries = {
      let mut snapshot = snapshot::Snapshot::default();
      let file = snapshot::create_file_from_snippet(
        "defn main! ()\n  hint-fn $ Fn (-> Unit) (:features :js-ffi) (:open :reflect)\n  let ((x (assert-type 1 Dynamic)))\n    if (number? x)\n      let\n          step $ fn (n)\n            non-nil? x\n            if (> n 0)\n              do (calcit.js/set! x nil) (recur (- n 1))\n              , &unit\n        step 1\n      , &unit",
      )
      .expect("capture replay snippet should parse");
      snapshot.files.insert("app.main".to_owned(), file);
      if let Some(entry) = snapshot.entries.get_mut("default") {
        entry.mode = snapshot::SnapshotRunMode::Js;
        entry.target = Some(snapshot::SnapshotTarget::Node);
      }
      prepare_snapshot_entries(snapshot)
    };
    run_check_only(&capture_replay_entries).expect("capture replay must roll back invalidated E_LEGACY_NIL_USAGE");
    let replay_advisories = runner::preprocess::take_advisories();
    assert!(
      replay_advisories.iter().all(|a| a.code() != Some(snapshot::LEGACY_NIL_USAGE_ERROR)),
      "invalidated first-pass E_LEGACY_NIL_USAGE must not survive capture replay: {replay_advisories:?}"
    );
  });
}

#[test]
fn cases_body_verification_suppresses_branch_only_migration_advisories_and_preserves_called_helper_errors() {
  run_with_large_stack(|| {
    let _strict = StrictTypesReset::enabled();
    let _ = runner::preprocess::take_advisories();

    let case_schema = |arg: CalcitTypeAnnotation| {
      Arc::new(CalcitFnTypeAnnotation {
        open_reason: Default::default(),
        cases: Default::default(),
        guard: None,
        runtime_arity: None,
        generics: Arc::new(vec![]),
        where_bounds: Arc::new(vec![]),
        arg_types: vec![Arc::new(arg)],
        return_type: Arc::new(CalcitTypeAnnotation::Number),
        fn_kind: SchemaKind::Fn,
        rest_type: None,
        features: Arc::new(HashSet::new()),
      })
    };

    let measure_schema = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
      open_reason: calcit::calcit::FnOpenReasonNote(Some(calcit::calcit::FnOpenReason::Reflect)),
      cases: Arc::new(vec![case_schema(CalcitTypeAnnotation::Nil), case_schema(CalcitTypeAnnotation::Tag)]),
      guard: None,
      runtime_arity: None,
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      arg_types: vec![Arc::new(CalcitTypeAnnotation::Dynamic)],
      return_type: Arc::new(CalcitTypeAnnotation::Number),
      fn_kind: SchemaKind::Fn,
      rest_type: None,
      features: Arc::new(HashSet::new()),
    })));

    // 1. Verifying `:cases` must not emit E_LEGACY_NIL_USAGE for `(nil? x)` on narrowed `Tag`,
    //    and must not duplicate W_RUNTIME_TYPE_PREDICATE across every case specialization.
    let mut snapshot = snapshot::Snapshot::default();
    let mut file = snapshot::create_file_from_snippet(
      "defn measure (x)\n  cond\n    (nil? x) 0\n    (tag? x) 7\n    true 1\ndefn main! ()\n  &+ (measure nil) (measure :ok)",
    )
    .expect("snippet parses");
    annotate_snippet_macros(&mut file);
    file.defs.get_mut("measure").expect("measure").schema = measure_schema;
    snapshot.files.insert("app.main".to_owned(), file);
    let entries = prepare_snapshot_entries(snapshot);
    let warnings = RefCell::new(Vec::new());
    let (init_res, reload_res) = compile_entries(&entries, &warnings);
    assert!(
      init_res.is_ok() && reload_res.is_none_or(|res| res.is_ok()),
      "polymorphic :cases with nil? must compile"
    );
    let (blocking, notes) = runner::preprocess::split_blocking_advisories(runner::preprocess::take_advisories());
    assert!(
      blocking.is_empty(),
      ":cases verification must not emit false blocking advisories: {blocking:?}"
    );
    let predicate_count = notes
      .iter()
      .filter(|a| a.code() == Some(snapshot::RUNTIME_TYPE_PREDICATE_WARNING))
      .count();
    assert_eq!(
      predicate_count, 2,
      "expected root pass notes once (nil? and tag?), without per-case duplication: {notes:?}"
    );

    // 2. Compiling an unrelated project helper during a `:cases` branch check still reports its own errors.
    let helper_cases_schema = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
      open_reason: calcit::calcit::FnOpenReasonNote(Some(calcit::calcit::FnOpenReason::Reflect)),
      cases: Arc::new(vec![case_schema(CalcitTypeAnnotation::Tag)]),
      guard: None,
      runtime_arity: None,
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      arg_types: vec![Arc::new(CalcitTypeAnnotation::Dynamic)],
      return_type: Arc::new(CalcitTypeAnnotation::Number),
      fn_kind: SchemaKind::Fn,
      rest_type: None,
      features: Arc::new(HashSet::new()),
    })));
    let mut helper_snapshot = snapshot::Snapshot::default();
    let mut helper_file = snapshot::create_file_from_snippet(
      "defn helper-tag ()\n  if (nil? :a) 1 2\ndefn dispatch (x)\n  cond\n    (tag? x) (helper-tag)\n    true 0\ndefn main! ()\n  dispatch :ok",
    )
    .expect("helper snippet parses");
    annotate_snippet_macros(&mut helper_file);
    helper_file.defs.get_mut("dispatch").expect("dispatch").schema = helper_cases_schema;
    helper_snapshot.files.insert("app.main".to_owned(), helper_file);
    let helper_entries = prepare_snapshot_entries(helper_snapshot);
    let err = run_check_only(&helper_entries).expect_err("called helper compiled during :cases check must still report dead nil?");
    assert!(err.contains(snapshot::LEGACY_NIL_USAGE_ERROR), "{err}");
  });
}
