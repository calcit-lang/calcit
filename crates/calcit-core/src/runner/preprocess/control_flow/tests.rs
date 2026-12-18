use super::super::LocatedWarning;
use crate::{CalcitErr, builtins, calcit::CalcitTypeAnnotation, call_stack::CallStackList, program, runner, snapshot};
use std::{cell::RefCell, collections::HashSet, sync::Arc};

fn run_control_flow_case<F>(app_code: &str, inject_data_view: bool, body: F)
where
  F: FnOnce(&str) + Send + 'static,
{
  let app_code = app_code.to_owned();
  std::thread::Builder::new()
    .stack_size(32 * 1024 * 1024)
    .spawn(move || {
      let _prog_lock = program::lock_program_test_state();
      builtins::effects::init_effects_states();

      let app_ns = "tests.control_flow_match";
      let mut snap = crate::load_core_snapshot().expect("embedded core");
      if inject_data_view {
        let dv_file = snapshot::create_file_from_snippet(
          r#"ns calcit.core

defn data-view (x)
  :: :other x
"#,
        )
        .expect("data-view stub parses");
        if let Some(core_file) = snap.files.get_mut(crate::calcit::CORE_NS)
          && let Some(mut dv_entry) = dv_file.defs.get("data-view").cloned()
        {
          dv_entry.schema = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(crate::calcit::CalcitFnTypeAnnotation {
            open_reason: Default::default(),
            cases: Default::default(),
            guard: None,
            runtime_arity: None,
            generics: Arc::new(vec![]),
            where_bounds: Arc::new(vec![]),
            arg_types: vec![crate::calcit::DYNAMIC_TYPE.clone()],
            return_type: Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/Data"), Arc::new(vec![]))),
            fn_kind: crate::calcit::SchemaKind::Fn,
            rest_type: None,
            features: Arc::new(HashSet::new()),
          })));
          core_file.defs.insert("data-view".to_owned(), dv_entry);
        }
      }
      let mut app_file = snapshot::create_file_from_snippet(&app_code).expect("app snippet parses");
      for entry in app_file.defs.values_mut() {
        if let cirru_parser::Cirru::List(items) = &entry.code
          && matches!(items.first(), Some(cirru_parser::Cirru::Leaf(head)) if head.as_ref() == "defenum")
        {
          entry.schema = Arc::new(crate::calcit::CalcitTypeAnnotation::EnumDef(Arc::new(
            crate::calcit::CalcitEnumDef::from_struct(crate::calcit::CalcitStructValue {
              struct_ref: Arc::new(crate::calcit::CalcitStructDef::from_fields(cirru_edn::EdnTag::new("Stub"), vec![])),
              values: Arc::from([]),
            })
            .expect("empty stub enum"),
          )));
        }
      }
      snap.files.insert(app_ns.to_owned(), app_file);
      runner::preprocess::set_project_namespaces(&HashSet::from([app_ns.to_owned()]));
      {
        let mut prgm = program::PROGRAM_CODE_DATA.write().expect("program lock");
        *prgm = program::extract_program_data(&snap).expect("extract program");
      }
      program::clear_runtime_caches_for_reload(app_ns.into(), app_ns.into(), true).expect("clear caches");
      body(app_ns);
    })
    .expect("spawn control_flow test thread")
    .join()
    .expect("control_flow test thread should not panic");
}

fn compile_def(ns: &str, def: &str) -> Result<Vec<LocatedWarning>, CalcitErr> {
  let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);
  runner::preprocess::ensure_ns_def_compiled(ns, def, &warnings, &CallStackList::default())?;
  Ok(warnings.into_inner())
}

#[test]
fn nominal_enum_match_duplicate_variant_emits_e_match_duplicate_pattern() {
  let code = r#"
ns tests.control_flow_match

defenum Status (:ok Number) (:err String)

defn check-dup (s)
  hint-fn $ Fn Status (-> Number)
  match s
    (:ok n) n
    (:ok m) m
    (:err _e) 0
"#;
  run_control_flow_case(code, false, |ns| {
    compile_def(ns, "Status").expect("Status compiles");
    let warnings = compile_def(ns, "check-dup").expect("check-dup preprocesses with warnings");
    assert!(
      warnings.iter().any(|w| w.code() == Some("E_MATCH_SHAPE")),
      "expected E_MATCH_SHAPE, got: {warnings:?}"
    );
  });
}

#[test]
fn non_trailing_and_duplicate_wildcard_emit_e_match_wildcard_not_last() {
  let nominal_non_trailing = r#"
ns tests.control_flow_match

defenum Status (:ok Number) (:err String)

defn bad-nominal (s)
  hint-fn $ Fn Status (-> Number)
  match s
    _ 0
    (:ok n) n
"#;
  run_control_flow_case(nominal_non_trailing, false, |ns| {
    compile_def(ns, "Status").expect("Status compiles");
    let err = compile_def(ns, "bad-nominal").expect_err("non-trailing wildcard on nominal enum must fail");
    assert_eq!(err.code.as_deref(), Some("E_MATCH_SHAPE"), "got: {err:?}");
  });

  let open_non_trailing = r#"
ns tests.control_flow_match

defn bad-open (x)
  hint-fn $ Fn Dynamic (-> Number)
  match x
    _ 0
    (:dyn v) 1
"#;
  run_control_flow_case(open_non_trailing, false, |ns| {
    let err = compile_def(ns, "bad-open").expect_err("non-trailing wildcard on open enum must fail");
    assert_eq!(err.code.as_deref(), Some("E_MATCH_SHAPE"), "got: {err:?}");
  });

  let duplicate_wildcard = r#"
ns tests.control_flow_match

defenum Status (:ok Number) (:err String)

defn bad-dup-wildcard (s)
  hint-fn $ Fn Status (-> Number)
  match s
    (:ok n) n
    _ 0
    _ 1
"#;
  run_control_flow_case(duplicate_wildcard, false, |ns| {
    compile_def(ns, "Status").expect("Status compiles");
    let err = compile_def(ns, "bad-dup-wildcard").expect_err("duplicate wildcard must fail");
    assert_eq!(err.code.as_deref(), Some("E_MATCH_SHAPE"), "got: {err:?}");
  });
}

#[test]
fn data_view_match_fallback_reports_duplicate_and_non_trailing_wildcard() {
  let dup_code = r#"
ns tests.control_flow_match

defn dv-dup (x)
  hint-fn $ Fn Dynamic (-> Number)
  match (data-view x)
    (:nil) 0
    (:nil) 1
    _ 2
"#;
  run_control_flow_case(dup_code, true, |ns| {
    let warnings = compile_def(ns, "dv-dup").expect("data-view fallback collects check warnings");
    assert!(
      warnings.iter().any(|w| w.code() == Some("E_MATCH_SHAPE")),
      "expected E_MATCH_SHAPE from data-view fallback, got: {warnings:?}"
    );
  });

  let wildcard_code = r#"
ns tests.control_flow_match

defn dv-wildcard (x)
  hint-fn $ Fn Dynamic (-> Number)
  match (data-view x)
    _ 0
    (:nil) 1
"#;
  run_control_flow_case(wildcard_code, true, |ns| {
    let err = compile_def(ns, "dv-wildcard").expect_err("data-view fallback with non-trailing wildcard must fail");
    assert_eq!(err.code.as_deref(), Some("E_MATCH_SHAPE"), "got: {err:?}");
  });
}

#[test]
fn exhaustive_nominal_match_with_trailing_wildcard_succeeds_cleanly() {
  let code = r#"
ns tests.control_flow_match

defenum Status (:ok Number) (:err String)

defn describe (s)
  hint-fn $ Fn Status (-> String)
  match s
    (:ok n) (str n)
    (:err msg) msg
    _ $ unreachable! |covered
"#;
  run_control_flow_case(code, false, |ns| {
    compile_def(ns, "Status").expect("Status compiles");
    let warnings = compile_def(ns, "describe").expect("exhaustive match + trailing wildcard should compile");
    assert!(warnings.is_empty(), "expected 0 warnings, got: {warnings:?}");
  });
}

#[test]
fn anonymous_enum_match_same_tag_different_arities_succeeds_cleanly() {
  let code = r#"
ns tests.control_flow_match

defn try-size (x)
  hint-fn $ Fn Dynamic (-> Number)
  match x
    (:dyn) 1
    (:dyn a) 2
    (:dyn a b) 3
    _ 0
"#;
  run_control_flow_case(code, false, |ns| {
    let warnings = compile_def(ns, "try-size").expect("anonymous enum multi-arity match should compile");
    assert!(warnings.is_empty(), "expected 0 warnings, got: {warnings:?}");
  });
}

#[test]
fn parameterized_deftype_over_generic_enum_preserves_payload_specialization() {
  let code = r#"
ns tests.control_flow_match

deftype NumResult (Result Number String)

defn read-num (r)
  hint-fn $ Fn NumResult (-> Number)
  match r
    (:ok n) (&+ n 1)
    (:err msg) (count msg)

defn bad-payload (r)
  hint-fn $ Fn NumResult (-> Number)
  match r
    (:ok n) (count n)
    (:err _msg) 0

defn read-slot (v)
  hint-fn $ Fn *slot-res (-> Number)
  match v
    (:ok n) (&+ n 1)
    (:err msg) (count msg)
"#;
  run_control_flow_case(code, false, |ns| {
    let warnings = compile_def(ns, "read-num").expect("read-num should compile");
    assert!(
      warnings.is_empty(),
      "expected 0 warnings for specialized NumResult, got: {warnings:?}"
    );

    let bad_warnings = compile_def(ns, "bad-payload").expect("bad-payload preprocesses with warnings");
    assert!(
      !bad_warnings.is_empty(),
      "expected specialized Number payload `n` passed to `count` to emit a type mismatch warning"
    );

    let _ = compile_def(ns, "NumResult");
    crate::calcit::register_type_slot(Arc::from("slot-res")).ok();
    let mut slot_bindings = std::collections::HashMap::new();
    slot_bindings.insert("slot-res".to_owned(), format!("{ns}/NumResult"));
    crate::calcit::configure_entry_type_slots(&slot_bindings).expect("configure slot-res");
    let slot_warnings = compile_def(ns, "read-slot").expect("read-slot should compile");
    crate::calcit::configure_entry_type_slots(&Default::default()).ok();
    assert!(
      slot_warnings.is_empty(),
      "expected 0 warnings for TypeSlot over parameterized deftype, got: {slot_warnings:?}"
    );
  });
}

#[test]
fn never_scrutinee_avoids_false_not_exhaustive_while_validating_branch_bodies() {
  let code = r#"
ns tests.control_flow_match

defn diverge-ok ()
  hint-fn $ Fn (-> Number)
  match (raise |boom)
    (:ok v) 1

defn diverge-unreachable-ok ()
  hint-fn $ Fn (-> Number)
  match (unreachable! |dead)
    (:only x) 42

defn diverge-bad-body ()
  hint-fn $ Fn (-> Number)
  match (raise |boom)
    (:ok _v) (&+ 1 |bad)

defn diverge-bad-wildcard ()
  hint-fn $ Fn (-> Number)
  match (raise |boom)
    _ 0
    (:ok _v) 1
"#;
  run_control_flow_case(code, false, |ns| {
    let w1 = compile_def(ns, "diverge-ok").expect("diverge-ok compiles");
    assert!(
      w1.iter().all(|w| w.code() != Some("E_MATCH_NOT_EXHAUSTIVE")),
      "Never scrutinee must not emit E_MATCH_NOT_EXHAUSTIVE: {w1:?}"
    );
    assert!(w1.is_empty(), "unexpected warnings for diverge-ok: {w1:?}");

    let w2 = compile_def(ns, "diverge-unreachable-ok").expect("diverge-unreachable-ok compiles");
    assert!(w2.is_empty(), "unexpected warnings for diverge-unreachable-ok: {w2:?}");

    let w3 = compile_def(ns, "diverge-bad-body").expect("diverge-bad-body preprocesses with warning");
    assert!(
      w3.iter().all(|w| w.code() != Some("E_MATCH_NOT_EXHAUSTIVE")),
      "Never scrutinee must not emit E_MATCH_NOT_EXHAUSTIVE: {w3:?}"
    );
    assert!(!w3.is_empty(), "expected branch body type error to still be caught");

    let err = compile_def(ns, "diverge-bad-wildcard").expect_err("non-trailing wildcard on Never scrutinee must fail");
    assert_eq!(err.code.as_deref(), Some("E_MATCH_SHAPE"), "got: {err:?}");
  });
}

#[test]
fn literal_and_data_view_match_preserve_prepare_phase_for_loop_empty_accumulator() {
  let lit_code = r#"
ns tests.control_flow_match

defn loop-lit (n tag)
  hint-fn $ Fn Number Tag (-> (List Number))
  loop
      i n
      acc $ []
    if (&<= i 0)
      , acc
      let
          next-acc $ match tag
            :a (conj acc 1)
            :b (conj acc 2)
            _ acc
        recur (&- i 1) next-acc
"#;
  run_control_flow_case(lit_code, false, |ns| {
    let _ = compile_def(crate::calcit::CORE_NS, "loop");
    let warnings = compile_def(ns, "loop-lit").expect("loop-lit should compile");
    assert!(
      warnings.is_empty(),
      "expected 0 warnings when loop accumulator flows through literal match, got: {warnings:?}"
    );
  });

  let dv_code = r#"
ns tests.control_flow_match

defn loop-dv (n x)
  hint-fn $ Fn Number Dynamic (-> (List Number))
  loop
      i n
      acc $ []
    if (&<= i 0)
      , acc
      let
          next-acc $ match (data-view x)
            (:number v) (conj acc v)
            _ acc
        recur (&- i 1) next-acc
"#;
  run_control_flow_case(dv_code, true, |ns| {
    let _ = compile_def(crate::calcit::CORE_NS, "loop");
    let warnings = compile_def(ns, "loop-dv").expect("loop-dv should compile");
    assert!(
      warnings.is_empty(),
      "expected 0 warnings when loop accumulator flows through data-view match, got: {warnings:?}"
    );
  });
}

#[test]
fn if_propagates_expected_type_through_nested_match_to_empty_containers_in_strict_mode() {
  let code = r#"
ns tests.control_flow_match

defenum Color (:red) (:green)
defunion Item Number String

defn if-match-empty-containers (flag opt item)
  hint-fn $ Fn Bool (Option Number) Item (-> (Map String Number))
  if flag
    match opt
      (:some n) ({} (|k n))
      (:none) ({})
    match item
      (Number n) ({} (|n n))
      (String _s) ({})

defn if-match-empty-list-and-set (flag opt)
  hint-fn $ Fn Bool (Option Number) (-> (Tuple (List Number) (Set Number)))
  []
    if flag
      match opt
        (:some n) ([] n)
        (:none) ([])
      []
    if flag
      match opt
        (:some n) (#{} n)
        (:none) (#{})
      #{}

defn if-match-bare-tags (flag opt)
  hint-fn $ Fn Bool (Option Number) (-> Color)
  if flag
    match opt
      (:some _n) :red
      (:none) :green
    , :green
"#;
  run_control_flow_case(code, false, |ns| {
    super::super::set_strict_types(true);
    let _ = compile_def(ns, "Color");
    let _ = compile_def(ns, "Item");
    for def in ["if-match-empty-containers", "if-match-empty-list-and-set", "if-match-bare-tags"] {
      let warnings = compile_def(ns, def).unwrap_or_else(|err| panic!("{def} failed under strict mode: {err:?}"));
      assert!(warnings.is_empty(), "{def} produced unexpected warnings: {warnings:?}");
    }
    super::super::set_strict_types(false);
  });
}

#[test]
fn if_propagates_expected_callback_context_symmetrically_to_both_branches() {
  let code = r#"
ns tests.control_flow_match

defenum Event (:click)
defstruct Button (:on-click (Option (Fn Event (-> Unit) (:features :io))))

defn apply-op (f x)
  hint-fn $ Fn (Fn Number (-> Number)) Number (-> Number)
  f x

defn return-fn-branches (flag)
  hint-fn $ Fn Bool (-> (Fn Number (-> Number)))
  if flag
    fn (x) (&+ x 1)
    fn (x) (&+ x 2)

defn call-arg-fn-branches (flag)
  hint-fn $ Fn Bool (-> Number)
  apply-op
    if flag
      fn (x) (&+ x 10)
      fn (x) (&+ x 20)
    , 5

defn log-event! (e)
  hint-fn $ Fn Event (-> Unit) (:features :io)
  , &unit

defn struct-callback-branches (flag)
  hint-fn $ Fn Bool (-> Button) (:features :io)
  Button :on-click $ if flag
    fn (e) (log-event! e)
    fn (e) (log-event! e)
"#;
  run_control_flow_case(code, false, |ns| {
    super::super::set_strict_types(true);
    let _ = compile_def(ns, "Event");
    let _ = compile_def(ns, "Button");
    let _ = compile_def(ns, "log-event!");
    for def in ["return-fn-branches", "call-arg-fn-branches", "struct-callback-branches"] {
      let warnings = compile_def(ns, def).unwrap_or_else(|err| panic!("{def} failed under strict mode: {err:?}"));
      assert!(warnings.is_empty(), "{def} produced unexpected warnings: {warnings:?}");
    }
    super::super::set_strict_types(false);
  });
}
