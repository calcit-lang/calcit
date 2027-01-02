use super::core_scan::{lambda_declared_effects, signature_slot_type};
use super::policies::is_pass_slot;
use super::*;
use crate::calcit::{CalcitFnTypeAnnotation, CalcitLocal, CalcitTypeAnnotation, SchemaKind};
use crate::call_stack::CallStackList;
use std::cell::RefCell;

struct SummaryGuard;

impl Drop for SummaryGuard {
  fn drop(&mut self) {
    let _ = take_effect_summaries();
  }
}

fn load_test_snapshot(snapshot_cirru: &str) -> crate::program::ProgramTestStateGuard {
  let guard = crate::program::lock_program_test_state();
  let _ = super::super::take_advisories();
  let core = crate::load_core_snapshot().expect("embedded core");
  let edn = cirru_edn::parse(snapshot_cirru).expect("snapshot EDN should parse");
  let snap = crate::snapshot::load_snapshot_data(&edn, "<effect-test>").expect("snapshot should load");
  let mut data = crate::program::extract_program_data(&core).expect("core source");
  data.extend(crate::program::extract_program_data(&snap).expect("test source"));
  *crate::program::PROGRAM_CODE_DATA.write().expect("program code lock") = data;
  guard
}

fn compile_def_warnings(ns: &str, def: &str) -> Vec<LocatedWarning> {
  let _ = super::super::take_advisories();
  let warnings = RefCell::new(vec![]);
  let stack = CallStackList::default();
  super::super::ensure_ns_def_compiled(ns, def, &warnings, &stack).expect("definition should compile");
  let _ = super::super::take_advisories();
  let compiled = crate::program::lookup_compiled_def(ns, def).expect("compiled def");
  check_definition(ns, def, &compiled.preprocessed_code)
}

fn warning_codes(warnings: &[LocatedWarning]) -> Vec<String> {
  warnings.iter().filter_map(|w| w.code().map(str::to_owned)).collect()
}

#[test]
fn signature_slot_type_unwraps_variadic_and_extends_trailing_slots() {
  let pass_fn = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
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
    features: Arc::new(HashSet::from([cirru_edn::EdnTag::from("pass")])),
  })));
  let sig = CalcitFnTypeAnnotation {
    open_reason: Default::default(),
    cases: Default::default(),
    guard: None,
    runtime_arity: None,
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    arg_types: vec![
      Arc::new(CalcitTypeAnnotation::Number),
      Arc::new(CalcitTypeAnnotation::Variadic(pass_fn.clone())),
    ],
    return_type: Arc::new(CalcitTypeAnnotation::Unit),
    fn_kind: SchemaKind::Fn,
    rest_type: None,
    features: Arc::new(HashSet::new()),
  };

  assert_eq!(signature_slot_type(&sig, 0), Some(&CalcitTypeAnnotation::Number));
  assert!(!is_pass_slot(signature_slot_type(&sig, 0).unwrap()));
  assert_eq!(signature_slot_type(&sig, 1), Some(pass_fn.as_ref()));
  assert!(is_pass_slot(signature_slot_type(&sig, 1).unwrap()));
  assert_eq!(signature_slot_type(&sig, 2), Some(pass_fn.as_ref()));
  assert!(is_pass_slot(signature_slot_type(&sig, 2).unwrap()));
}

#[test]
fn variadic_pass_slot_charges_first_and_subsequent_callbacks() {
  let snapshot = r#"
{}
  :about "|variadic pass test"
  :package |demo
  :entries $ {} $ :default
    {} (:init-fn 'demo.variadic/main!) (:reload-fn 'demo.variadic/main!) (:mode :native) (:modules $ [])
  :files $ {} $ 'demo.variadic
    %{} 'FileEntry
      :defs $ {}
        '*g $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defref *g 0
          :schema $ quote $ Ref Number
        'run-many $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn run-many (n & fns)
            each fns $ fn (f) (f)
          :schema $ quote $ Fn Number (& (Fn (-> Unit) (:features :pass))) (-> Unit)
        'call-first-io $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn call-first-io ()
            run-many 1 $ fn ()
              fn-type $ Fn (-> Unit) (:features :io)
              get-args
              , &unit
          :schema $ quote $ Fn (-> Unit)
        'call-second-state $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn call-second-state ()
            run-many 1
              fn () &unit
              fn ()
                fn-type $ Fn (-> Unit) (:features :state)
                deref *g
                , &unit
          :schema $ quote $ Fn (-> Unit)
        'main! $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn main! () &unit
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.variadic
"#;
  let _guard = load_test_snapshot(snapshot);
  let first_codes = warning_codes(&compile_def_warnings("demo.variadic", "call-first-io"));
  assert_eq!(first_codes, vec![IO_FEATURE_ERROR], "first variadic callback should charge :io");
  let second_codes = warning_codes(&compile_def_warnings("demo.variadic", "call-second-state"));
  assert_eq!(
    second_codes,
    vec![STATE_FEATURE_ERROR],
    "subsequent variadic callback should charge :state"
  );
}

#[test]
fn cases_overload_selects_case_pass_slots_and_case_effects() {
  let snapshot = r#"
{}
  :about "|cases overload test"
  :package |demo
  :entries $ {} $ :default
    {} (:init-fn 'demo.cases/main!) (:reload-fn 'demo.cases/main!) (:mode :native) (:modules $ [])
  :files $ {} $ 'demo.cases
    %{} 'FileEntry
      :defs $ {}
        '*g $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defref *g 0
          :schema $ quote $ Ref Number
        'poly-hof $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn poly-hof (x cb)
            cond
              (number? x) (cb)
              true &unit
          :schema $ quote $ Fn Dynamic (Fn (-> Unit)) (-> Unit) (:open :reflect)
            :cases
              Fn Number (Fn (-> Unit) (:features :pass)) (-> Unit)
              Fn String (Fn (-> Unit)) (-> Unit)
        'poly-effect $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn poly-effect (x)
            cond
              (number? x) 1
              true 2
          :schema $ quote $ Fn Dynamic (-> Number) (:open :reflect)
            :cases
              Fn Number (-> Number)
              Fn String (-> Number) (:features :io)
        'uses-pass-case-io $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn uses-pass-case-io ()
            poly-hof 1 $ fn ()
              fn-type $ Fn (-> Unit) (:features :io)
              get-args
              , &unit
          :schema $ quote $ Fn (-> Unit)
        'uses-pass-case-state $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn uses-pass-case-state ()
            poly-hof 1 $ fn ()
              fn-type $ Fn (-> Unit) (:features :state)
              deref *g
              , &unit
          :schema $ quote $ Fn (-> Unit)
        'uses-non-pass-case $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn uses-non-pass-case ()
            poly-hof |ok $ fn () &unit
          :schema $ quote $ Fn (-> Unit)
        'calls-pure-case $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn calls-pure-case ()
            poly-effect 1
          :schema $ quote $ Fn (-> Number)
        'calls-io-case $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn calls-io-case ()
            poly-effect |hi
          :schema $ quote $ Fn (-> Number)
        'main! $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn main! () &unit
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.cases
"#;
  let _guard = load_test_snapshot(snapshot);
  assert_eq!(
    warning_codes(&compile_def_warnings("demo.cases", "uses-pass-case-io")),
    vec![IO_FEATURE_ERROR]
  );
  assert_eq!(
    warning_codes(&compile_def_warnings("demo.cases", "uses-pass-case-state")),
    vec![STATE_FEATURE_ERROR]
  );
  assert!(
    compile_def_warnings("demo.cases", "uses-non-pass-case").is_empty(),
    "non-pass overload must stay unaffected"
  );
  assert!(
    compile_def_warnings("demo.cases", "calls-pure-case").is_empty(),
    "pure overload must stay pure"
  );

  start_effect_summaries();
  let _summary_guard = SummaryGuard;
  let io_case_codes = warning_codes(&compile_def_warnings("demo.cases", "calls-io-case"));
  assert_eq!(io_case_codes, vec![IO_FEATURE_ERROR]);
  let summaries = take_effect_summaries();
  let summary = summaries
    .get(&(Arc::from("demo.cases"), Arc::from("calls-io-case")))
    .expect("summary recorded for calls-io-case");
  assert!(
    summary.io && !summary.state,
    "extra selected-case effect must record direct summary.io for fixpoint: {summary:?}"
  );
}

#[test]
fn match_callback_effects_charge_arms_and_respect_pattern_shadowing() {
  let snapshot = r#"
{}
  :about "|match callback effects test"
  :package |demo
  :entries $ {} $ :default
    {} (:init-fn 'demo.match/main!) (:reload-fn 'demo.match/main!) (:mode :native) (:modules $ [])
  :files $ {} $ 'demo.match
    %{} 'FileEntry
      :defs $ {}
        '*g $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defref *g 0
          :schema $ quote $ Ref Number
        'pass-mixed-match $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn pass-mixed-match (opt)
            each ([] 1) $ fn (_)
              let
                  cb $ match opt
                    (:some _) $ fn ()
                      fn-type $ Fn (-> Unit) (:features :state)
                      deref *g
                      , &unit
                    (:none) $ fn ()
                      fn-type $ Fn (-> Unit) (:features :io)
                      get-args
                      , &unit
                (cb)
          :schema $ quote $ Fn (Option Number) (-> Unit)
        'pass-direct-match-to-each $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn pass-direct-match-to-each (opt)
            each ([] 1) $ match opt
              (:some _) $ fn (n)
                fn-type $ Fn Number (-> Unit) (:features :state)
                deref *g
                , &unit
              (:none) $ fn (n)
                fn-type $ Fn Number (-> Unit) (:features :io)
                get-args
                , &unit
          :schema $ quote $ Fn (Option Number) (-> Unit)
        'invoke-match-directly $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn invoke-match-directly (opt)
            (match opt
              (:some _) $ fn ()
                fn-type $ Fn (-> Unit) (:features :state)
                deref *g
                , &unit
              (:none) $ fn ()
                fn-type $ Fn (-> Unit) (:features :io)
                get-args
                , &unit)
          :schema $ quote $ Fn (Option Number) (-> Unit)
        'shadowed-pattern-stays-pure $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn shadowed-pattern-stays-pure (opt)
            let
                cb $ fn (n)
                  fn-type $ Fn Number (-> Unit) (:features :io)
                  get-args
                  , &unit
              each ([] 1) $ match opt
                (:some cb) cb
                (:none) $ fn (n) &unit
          :schema $ quote $ Fn (Option (Fn Number (-> Unit))) (-> Unit)
        'unshadowed-outer-cb-charges $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn unshadowed-outer-cb-charges (opt)
            let
                cb $ fn (n)
                  fn-type $ Fn Number (-> Unit) (:features :io)
                  get-args
                  , &unit
              each ([] 1) $ match opt
                (:some _) cb
                (:none) $ fn (n) &unit
          :schema $ quote $ Fn (Option Number) (-> Unit)
        'main! $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn main! () &unit
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.match
"#;
  let _guard = load_test_snapshot(snapshot);
  let direct_each = warning_codes(&compile_def_warnings("demo.match", "pass-direct-match-to-each"));
  assert!(
    direct_each.contains(&STATE_FEATURE_ERROR.to_owned()) && direct_each.contains(&IO_FEATURE_ERROR.to_owned()),
    "expected both :state and :io from indexed match passed to each, got {direct_each:?}"
  );
  let invoke_match = warning_codes(&compile_def_warnings("demo.match", "invoke-match-directly"));
  assert!(
    invoke_match.contains(&STATE_FEATURE_ERROR.to_owned()) && invoke_match.contains(&IO_FEATURE_ERROR.to_owned()),
    "expected both :state and :io from immediately invoked match, got {invoke_match:?}"
  );
  let pass_mixed = warning_codes(&compile_def_warnings("demo.match", "pass-mixed-match"));
  assert!(
    pass_mixed.contains(&STATE_FEATURE_ERROR.to_owned()) && pass_mixed.contains(&IO_FEATURE_ERROR.to_owned()),
    "expected both :state and :io from match bound in let and called, got {pass_mixed:?}"
  );
  assert!(
    compile_def_warnings("demo.match", "shadowed-pattern-stays-pure").is_empty(),
    "pattern variable `cb` must shadow outer `cb` in match arm"
  );
  assert_eq!(
    warning_codes(&compile_def_warnings("demo.match", "unshadowed-outer-cb-charges")),
    vec![IO_FEATURE_ERROR]
  );
}

#[test]
fn let_bound_callback_effects_and_set_rebinding_track_usage_precisely() {
  let snapshot = r#"
{}
  :about "|let and set! callback effects test"
  :package |demo
  :entries $ {} $ :default
    {} (:init-fn 'demo.let-set/main!) (:reload-fn 'demo.let-set/main!) (:mode :native) (:modules $ [])
  :files $ {} $ 'demo.let-set
    %{} 'FileEntry
      :defs $ {}
        '*g $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defref *g 0
          :schema $ quote $ Ref Number
        'call-joined-let $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn call-joined-let (flag)
            let
                cb $ if flag
                  fn ()
                    fn-type $ Fn (-> Unit) (:features :state)
                    deref *g
                    , &unit
                  fn ()
                    fn-type $ Fn (-> Unit) (:features :io)
                    get-args
                    , &unit
              (cb)
          :schema $ quote $ Fn Bool (-> Unit)
        'pass-joined-let $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn pass-joined-let (flag)
            let
                cb $ if flag
                  fn (n)
                    fn-type $ Fn Number (-> Unit) (:features :state)
                    deref *g
                    , &unit
                  fn (n)
                    fn-type $ Fn Number (-> Unit) (:features :io)
                    get-args
                    , &unit
              each ([] 1) cb
          :schema $ quote $ Fn Bool (-> Unit)
        'return-unused-let $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn return-unused-let (flag)
            let
                cb $ if flag
                  fn ()
                    fn-type $ Fn (-> Unit) (:features :io)
                    get-args
                    , &unit
                  fn ()
                    fn-type $ Fn (-> Unit) (:features :io)
                    get-args
                    , &unit
              , cb
          :schema $ quote $ Fn Bool (-> (Fn (-> Unit) (:features :io)))
        'self-shadowing-let $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn self-shadowing-let (flag)
            let
                f $ fn ()
                  fn-type $ Fn (-> Unit) (:features :io)
                  get-args
                  , &unit
              let
                  f $ if flag f (fn () &unit)
                (f)
          :schema $ quote $ Fn Bool (-> Unit)
        'shadowed-pure-let $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn shadowed-pure-let ()
            let
                f $ fn ()
                  fn-type $ Fn (-> Unit) (:features :io)
                  get-args
                  , &unit
              let
                  f $ fn () &unit
                (f)
          :schema $ quote $ Fn (-> Unit)
        'set-rebinds-io $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn set-rebinds-io ()
            let
                cb $ assert-type (fn () &unit) Dynamic
              set! cb $ fn ()
                fn-type $ Fn (-> Unit) (:features :io)
                get-args
                , &unit
              (cb)
          :schema $ quote $ Fn (-> Unit)
        'set-rebinds-unused $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn set-rebinds-unused ()
            let
                cb $ assert-type (fn () &unit) Dynamic
              set! cb $ fn ()
                fn-type $ Fn (-> Unit) (:features :io)
                get-args
                , &unit
              , cb
          :schema $ quote $ Fn (-> (Fn (-> Unit) (:features :io)))
        'main! $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn main! () &unit
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.let-set
"#;
  let _guard = load_test_snapshot(snapshot);
  let call_joined = warning_codes(&compile_def_warnings("demo.let-set", "call-joined-let"));
  assert!(
    call_joined.contains(&STATE_FEATURE_ERROR.to_owned()) && call_joined.contains(&IO_FEATURE_ERROR.to_owned()),
    "calling let-joined callback must charge :state and :io, got {call_joined:?}"
  );
  let pass_joined = warning_codes(&compile_def_warnings("demo.let-set", "pass-joined-let"));
  assert!(
    pass_joined.contains(&STATE_FEATURE_ERROR.to_owned()) && pass_joined.contains(&IO_FEATURE_ERROR.to_owned()),
    "passing let-joined callback to :pass must charge :state and :io, got {pass_joined:?}"
  );
  assert!(
    compile_def_warnings("demo.let-set", "return-unused-let").is_empty(),
    "unused/returned effectful callback must not charge enclosing fn"
  );
  assert_eq!(
    warning_codes(&compile_def_warnings("demo.let-set", "self-shadowing-let")),
    vec![IO_FEATURE_ERROR],
    "self-shadowing let init must read outer f before shadowing"
  );
  assert!(
    compile_def_warnings("demo.let-set", "shadowed-pure-let").is_empty(),
    "pure inner let binding must shadow outer effectful f"
  );
  assert_eq!(
    warning_codes(&compile_def_warnings("demo.let-set", "set-rebinds-io")),
    vec![IO_FEATURE_ERROR],
    "calling callback after set! rebinding must charge :io"
  );
  assert!(
    compile_def_warnings("demo.let-set", "set-rebinds-unused").is_empty(),
    "set! without calling or passing callback must not charge enclosing fn"
  );
}

#[test]
fn set_in_match_arm_inner_let_and_non_tail_do_propagates_without_leaking_shadows() {
  let snapshot = r#"
{}
  :about "|nested set! propagation test"
  :package |demo
  :entries $ {} $ :default
    {} (:init-fn 'demo.nested-set/main!) (:reload-fn 'demo.nested-set/main!) (:mode :native) (:modules $ [])
  :files $ {} $ 'demo.nested-set
    %{} 'FileEntry
      :defs $ {}
        'set-in-match-arm $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn set-in-match-arm (opt)
            let
                cb $ assert-type (fn () &unit) Dynamic
              match opt
                (:some _)
                  calcit.js/set! cb $ fn ()
                    fn-type $ Fn (-> Unit) (:features :io)
                    get-args
                    , &unit
                (:none) &unit
              (cb)
          :schema $ quote $ Fn (Option Number) (-> Unit)
        'set-in-inner-let $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn set-in-inner-let ()
            let
                cb $ assert-type (fn () &unit) Dynamic
              let ((x 1))
                calcit.js/set! cb $ fn ()
                  fn-type $ Fn (-> Unit) (:features :io)
                  get-args
                  , &unit
              (cb)
          :schema $ quote $ Fn (-> Unit)
        'set-in-non-tail-do $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn set-in-non-tail-do ()
            let
                cb $ assert-type (fn () &unit) Dynamic
              each ([] 1) $ do
                calcit.js/set! cb $ fn (n)
                  fn-type $ Fn Number (-> Unit) (:features :io)
                  get-args
                  , &unit
                , cb
          :schema $ quote $ Fn (-> Unit)
        'set-in-non-tail-core-let $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn set-in-non-tail-core-let ()
            let
                cb $ assert-type (fn () &unit) Dynamic
              each ([] 1) $ let ((x 1))
                calcit.js/set! cb $ fn (n)
                  fn-type $ Fn Number (-> Unit) (:features :io)
                  get-args
                  , &unit
                , cb
          :schema $ quote $ Fn (-> Unit)
        'shadowed-set-in-match-stays-pure $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn shadowed-set-in-match-stays-pure (opt)
            let
                cb $ assert-type (fn () &unit) Dynamic
              match opt
                (:some cb)
                  calcit.js/set! cb $ fn ()
                    fn-type $ Fn (-> Unit) (:features :io)
                    get-args
                    , &unit
                (:none) &unit
              (cb)
          :schema $ quote $ Fn (Option Dynamic) (-> Unit)
        'shadowed-set-in-inner-let-stays-pure $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn shadowed-set-in-inner-let-stays-pure ()
            let
                cb $ assert-type (fn () &unit) Dynamic
              let
                  cb $ assert-type (fn () &unit) Dynamic
                calcit.js/set! cb $ fn ()
                  fn-type $ Fn (-> Unit) (:features :io)
                  get-args
                  , &unit
                , &unit
              (cb)
          :schema $ quote $ Fn (-> Unit)
        'main! $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn main! () &unit
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.nested-set
"#;
  let _guard = load_test_snapshot(snapshot);
  assert_eq!(
    warning_codes(&compile_def_warnings("demo.nested-set", "set-in-match-arm")),
    vec![IO_FEATURE_ERROR],
    "calcit.js/set! on outer local inside match arm must charge subsequent call"
  );
  assert_eq!(
    warning_codes(&compile_def_warnings("demo.nested-set", "set-in-inner-let")),
    vec![IO_FEATURE_ERROR],
    "calcit.js/set! on outer local inside inner let must charge subsequent call"
  );
  assert_eq!(
    warning_codes(&compile_def_warnings("demo.nested-set", "set-in-non-tail-do")),
    vec![IO_FEATURE_ERROR],
    "calcit.js/set! in non-tail do statement must charge :pass callback"
  );
  assert_eq!(
    warning_codes(&compile_def_warnings("demo.nested-set", "set-in-non-tail-core-let")),
    vec![IO_FEATURE_ERROR],
    "calcit.js/set! in non-tail let body statement must charge :pass callback"
  );
  assert!(
    compile_def_warnings("demo.nested-set", "shadowed-set-in-match-stays-pure").is_empty(),
    "calcit.js/set! on pattern-shadowed cb inside match arm must not leak to outer cb"
  );
  assert!(
    compile_def_warnings("demo.nested-set", "shadowed-set-in-inner-let-stays-pure").is_empty(),
    "calcit.js/set! on let-shadowed cb inside inner let must not leak to outer cb"
  );
}

#[test]
fn variadic_arg_types_union_and_dynamic_pattern_shadowing_hold() {
  let snapshot = r#"
{}
  :about "|extra edge cases"
  :package |demo
  :entries $ {} $ :default
    {} (:init-fn 'demo.extra/main!) (:reload-fn 'demo.extra/main!) (:mode :native) (:modules $ [])
  :files $ {} $ 'demo.extra
    %{} 'FileEntry
      :defs $ {}
        'dynamic-match-shadows-outer-scope $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn dynamic-match-shadows-outer-scope (opt)
            let
                cb $ fn (n)
                  fn-type $ Fn Number (-> Unit) (:features :io)
                  get-args
                  , &unit
              each ([] 1) $ match opt
                (:some cb) cb
                (:none) $ fn (n) &unit
          :schema $ quote $ Fn (Option Dynamic) (-> Unit)
        'main! $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn main! () &unit
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.extra
"#;
  let _guard = load_test_snapshot(snapshot);
  assert!(
    compile_def_warnings("demo.extra", "dynamic-match-shadows-outer-scope").is_empty(),
    "Dynamic pattern binding `cb` must shadow outer `cb` in both let_effects and scope_types"
  );

  let pass_fn = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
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
    features: Arc::new(HashSet::from([cirru_edn::EdnTag::from("pass")])),
  })));
  let io_fn_ty = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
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
    features: Arc::new(HashSet::from([cirru_edn::EdnTag::from("io")])),
  })));
  let variadic_sig = CalcitFnTypeAnnotation {
    open_reason: Default::default(),
    cases: Default::default(),
    guard: None,
    runtime_arity: None,
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    arg_types: vec![
      Arc::new(CalcitTypeAnnotation::Number),
      Arc::new(CalcitTypeAnnotation::Variadic(pass_fn)),
    ],
    return_type: Arc::new(CalcitTypeAnnotation::Unit),
    fn_kind: SchemaKind::Fn,
    rest_type: None,
    features: Arc::new(HashSet::new()),
  };
  let pure_arg = Calcit::Number(0.0);
  let mut checker = Checker {
    ns: "demo.extra",
    def: "main!",
    local_refs: HashSet::new(),
    local_open_callback_slots: HashMap::new(),
    local_callback_effects: HashMap::new(),
    local_callback_coords: HashMap::new(),
    slot_constraints: HashMap::new(),
    scope_types: super::super::ScopeTypes::new(),
    reported: HashSet::new(),
    dbg_reported: false,
    global_state_reported: false,
    trap_reported: false,
    ambient_io_reported: false,
    only_entry_policies: false,
    failure_report: false,
    advisories: vec![],
    summary: None,
    via_dependency: false,
  };
  let scope = Scope {
    owner: String::from("demo.extra/main!"),
    declared: HashSet::new(),
    target: super::ScopeTarget::Top,
  };
  let lambda_from_compiled = match crate::program::lookup_compiled_def("demo.extra", "dynamic-match-shadows-outer-scope") {
    Some(def) => {
      fn find_hinted_defn(node: &Calcit) -> Option<Calcit> {
        match node {
          Calcit::List(xs)
            if matches!(xs.first(), Some(Calcit::Syntax(CalcitSyntax::Defn, _))) && !lambda_declared_effects(xs).is_empty() =>
          {
            Some(node.clone())
          }
          Calcit::List(xs) => xs.iter().find_map(find_hinted_defn),
          _ => None,
        }
      }
      find_hinted_defn(&def.preprocessed_code).expect("hinted lambda")
    }
    None => unreachable!(),
  };
  let arg_num = Calcit::Number(1.0);
  checker.charge_pass_signature_callbacks(
    Some(&variadic_sig),
    &[],
    &[&arg_num, &pure_arg, &lambda_from_compiled],
    &scope,
    None,
  );
  assert_eq!(warning_codes(&checker.advisories), vec![IO_FEATURE_ERROR]);

  // Verify union of `local_schema_effects` (:io) and `local_callback_effects` (:state)
  // in both `check_local_call` and `collect_callback_effects`.
  let sym: Arc<str> = Arc::from("cb");
  let local = CalcitLocal {
    idx: CalcitLocal::track_sym(&sym),
    sym: sym.clone(),
    info: Arc::new(crate::calcit::CalcitSymbolInfo {
      at_ns: Arc::from("demo.extra"),
      at_def: Arc::from("main!"),
    }),
    location: None,
    type_info: io_fn_ty,
  };
  checker.advisories.clear();
  checker.reported.clear();
  checker.local_callback_effects.insert(
    (local.sym.clone(), local.idx),
    vec![(Effect::State, String::from("an inline lambda"))],
  );
  checker.check_local_call(&local, &scope, None);
  let call_codes = warning_codes(&checker.advisories);
  assert!(
    call_codes.contains(&STATE_FEATURE_ERROR.to_owned()) && call_codes.contains(&IO_FEATURE_ERROR.to_owned()),
    "check_local_call must union schema and bound callback effects: {call_codes:?}"
  );
  let mut collected = Vec::new();
  checker.collect_callback_effects(
    &Calcit::Local(local),
    &checker.local_callback_effects,
    &checker.scope_types,
    &mut collected,
  );
  let collected_effects: HashSet<Effect> = collected.into_iter().map(|(e, _)| e).collect();
  assert_eq!(collected_effects, HashSet::from([Effect::State, Effect::Io]));
}

#[test]
fn global_state_policy_checks_defref_untyped_defn_top_level_def_and_allows_local_ref() {
  let _guard = load_test_snapshot(
    r#"{} (:package |demo)
  :entries $ {}
    :default $ {} (:mode :native) (:init-fn |demo.stateless/read-typed) (:reload-fn |demo.stateless/read-typed)
  :files $ {}
    |demo.stateless $ %{} :FileEntry
      :ns $ %{} :CodeEntry (:doc |)
        :code $ quote $ ns demo.stateless
      :defs $ {}
        |*counter $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Ref Number
          :code $ quote $ defref *counter 0
        |read-typed $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn (-> Number) (:features :state)
          :code $ quote $ defn read-typed () (deref *counter)
        |write-untyped $ %{} :CodeEntry (:doc |)
          :code $ quote $ defn write-untyped () (reset! *counter 1)
        |snapshot-val $ %{} :CodeEntry (:doc |)
          :code $ quote $ def snapshot-val (deref *counter)
        |id-macro $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Macro (-> (Expr Number))
          :code $ quote $ defmacro id-macro () (gensym) 1
        |local-only $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn (-> Number)
          :code $ quote $ defn local-only ()
            let
                r $ ref 1
              reset! r 2
              deref r
"#,
  );

  // Default (`:allow`): no global-state diagnostics.
  program::configure_entry_feature_policy(&HashMap::new());
  assert!(compile_def_warnings("demo.stateless", "*counter").is_empty());
  assert!(compile_def_warnings("demo.stateless", "read-typed").is_empty());
  assert!(compile_def_warnings("demo.stateless", "write-untyped").is_empty());
  assert!(compile_def_warnings("demo.stateless", "snapshot-val").is_empty());
  assert!(compile_def_warnings("demo.stateless", "local-only").is_empty());

  // `:warn` -> W_GLOBAL_STATE_POLICY (non-blocking) for top-level defref, typed/untyped defn, and top-level def; local ref stays allowed.
  program::configure_entry_feature_policy(&HashMap::from([(GLOBAL_STATE_POLICY.to_owned(), FeaturePolicy::Warn)]));
  assert_eq!(
    warning_codes(&compile_def_warnings("demo.stateless", "*counter")),
    vec![GLOBAL_STATE_WARNING]
  );
  assert_eq!(
    warning_codes(&compile_def_warnings("demo.stateless", "read-typed")),
    vec![GLOBAL_STATE_WARNING]
  );
  assert_eq!(
    warning_codes(&compile_def_warnings("demo.stateless", "write-untyped")),
    vec![GLOBAL_STATE_WARNING]
  );
  assert_eq!(
    warning_codes(&compile_def_warnings("demo.stateless", "snapshot-val")),
    vec![GLOBAL_STATE_WARNING]
  );
  assert!(compile_def_warnings("demo.stateless", "local-only").is_empty());

  // `:error` -> E_GLOBAL_STATE_POLICY (blocking) for all global-state forms; local ref stays allowed.
  program::configure_entry_feature_policy(&HashMap::from([(GLOBAL_STATE_POLICY.to_owned(), FeaturePolicy::Error)]));
  assert_eq!(
    warning_codes(&compile_def_warnings("demo.stateless", "*counter")),
    vec![GLOBAL_STATE_ERROR]
  );
  assert_eq!(
    warning_codes(&compile_def_warnings("demo.stateless", "read-typed")),
    vec![GLOBAL_STATE_ERROR]
  );
  assert_eq!(
    warning_codes(&compile_def_warnings("demo.stateless", "write-untyped")),
    vec![GLOBAL_STATE_ERROR]
  );
  assert_eq!(
    warning_codes(&compile_def_warnings("demo.stateless", "snapshot-val")),
    vec![GLOBAL_STATE_ERROR]
  );
  assert!(compile_def_warnings("demo.stateless", "id-macro").is_empty());
  assert!(compile_def_warnings("demo.stateless", "local-only").is_empty());

  program::configure_entry_feature_policy(&HashMap::new());
}

#[test]
fn effect_polymorphic_collection_callbacks_propagate_and_preserve_types() {
  let snapshot = r#"
{}
  :about "|effect-polymorphic collection callbacks (#3179 item 4)"
  :package |demo
  :entries $ {} $ :default
    {} (:init-fn 'demo.poly/main!) (:reload-fn 'demo.poly/main!) (:mode :native) (:modules $ [])
  :files $ {} $ 'demo.poly
    %{} 'FileEntry
      :defs $ {}
        '*counter $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defref *counter 0
          :schema $ quote $ Ref Number
        'my-fold $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn my-fold (xs init f)
            foldl xs init f
          :schema $ quote $ Fn (List T) U (Fn U T (-> U) (:features :pass)) (-> U) (:generics T U)
        'my-map-rows $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn my-map-rows (matrix f)
            map matrix $ fn (row)
              map-indexed row f
          :schema $ quote $ Fn (List (List T)) (Fn Number T (-> U) (:features :pass)) (-> (List (List U))) (:generics T U)
        'permitted-io-collections $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn permitted-io-collections (xs)
            let
                a $ map xs $ fn (x)
                  fn-type $ Fn Number (-> Number) (:features :io)
                  get-args
                  + x 1
                b $ map-indexed xs $ fn (i x)
                  fn-type $ Fn Number Number (-> Number) (:features :io)
                  get-args
                  + i x
                c $ filter xs $ fn (x)
                  fn-type $ Fn Number (-> Bool) (:features :io)
                  get-args
                  > x 0
                d $ foldl xs 0 $ fn (acc x)
                  fn-type $ Fn Number Number (-> Number) (:features :io)
                  get-args
                  + acc x
                e $ my-fold xs 0 $ fn (acc x)
                  fn-type $ Fn Number Number (-> Number) (:features :io)
                  get-args
                  + acc x
                _ $ each xs $ fn (x)
                  fn-type $ Fn Number (-> Unit) (:features :io)
                  get-args
                  , &unit
                nested $ map ([] xs) $ fn (row)
                  map-indexed row $ fn (i x)
                    fn-type $ Fn Number Number (-> Number) (:features :io)
                    get-args
                    + i x
              + (count a) (count b) (count c) d e (count nested)
          :schema $ quote $ Fn (List Number) (-> Number) (:features :io)
        'permitted-state-collections $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn permitted-state-collections (xs)
            let
                a $ map-indexed xs $ fn (i x)
                  fn-type $ Fn Number Number (-> Number) (:features :state)
                  reset! *counter (+ (deref *counter) x)
                  + i x
                b $ foldl xs 0 $ fn (acc x)
                  fn-type $ Fn Number Number (-> Number) (:features :state)
                  reset! *counter (+ (deref *counter) 1)
                  + acc x
                nested $ my-map-rows ([] xs) $ fn (i x)
                  fn-type $ Fn Number Number (-> Number) (:features :state)
                  reset! *counter (+ (deref *counter) i)
                  + i x
              + (count a) b (count nested)
          :schema $ quote $ Fn (List Number) (-> Number) (:features :state)
        'pure-map-indexed-io $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn pure-map-indexed-io (xs)
            map-indexed xs $ fn (i x)
              fn-type $ Fn Number Number (-> Number) (:features :io)
              get-args
              + i x
          :schema $ quote $ Fn (List Number) (-> (List Number))
        'pure-foldl-state $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn pure-foldl-state (xs)
            foldl xs 0 $ fn (acc x)
              fn-type $ Fn Number Number (-> Number) (:features :state)
              reset! *counter (+ (deref *counter) x)
              + acc x
          :schema $ quote $ Fn (List Number) (-> Number)
        'pure-nested-hof-io $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn pure-nested-hof-io (matrix)
            map matrix $ fn (row)
              map-indexed row $ fn (i x)
                fn-type $ Fn Number Number (-> Number) (:features :io)
                get-args
                + i x
          :schema $ quote $ Fn (List (List Number)) (-> (List (List Number)))
        'pure-user-wrapper-io $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn pure-user-wrapper-io (matrix)
            my-map-rows matrix $ fn (i x)
              fn-type $ Fn Number Number (-> Number) (:features :io)
              get-args
              + i x
          :schema $ quote $ Fn (List (List Number)) (-> (List (List Number)))
        'pure-try-handler-io $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn pure-try-handler-io ()
            try 1 $ fn (err)
              fn-type $ Fn String (-> Number) (:features :io)
              get-args
              , 0
          :schema $ quote $ Fn (-> Number)
        'main! $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn main! () &unit
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.poly
"#;
  let _guard = load_test_snapshot(snapshot);
  program::configure_entry_feature_policy(&HashMap::new());

  // Positive: callers permitting :io / :state pass cleanly and preserve concrete foldl return types.
  assert!(
    compile_def_warnings("demo.poly", "permitted-io-collections").is_empty(),
    "effect-permitting :io caller should accept :io callbacks in map/map-indexed/filter/foldl/each/nested HOFs"
  );
  assert!(
    compile_def_warnings("demo.poly", "permitted-state-collections").is_empty(),
    "effect-permitting :state caller should accept :state callbacks in map-indexed/foldl/user :pass wrappers"
  );

  // Negative: pure callers MUST still fail with the exact undeclared-effect error.
  assert_eq!(
    warning_codes(&compile_def_warnings("demo.poly", "pure-map-indexed-io")),
    vec![IO_FEATURE_ERROR]
  );
  assert_eq!(
    warning_codes(&compile_def_warnings("demo.poly", "pure-foldl-state")),
    vec![STATE_FEATURE_ERROR]
  );
  assert_eq!(
    warning_codes(&compile_def_warnings("demo.poly", "pure-nested-hof-io")),
    vec![IO_FEATURE_ERROR]
  );
  assert_eq!(
    warning_codes(&compile_def_warnings("demo.poly", "pure-user-wrapper-io")),
    vec![IO_FEATURE_ERROR]
  );
  assert_eq!(
    warning_codes(&compile_def_warnings("demo.poly", "pure-try-handler-io")),
    vec![IO_FEATURE_ERROR]
  );

  // Negative under restricted :global-state policy: even a :state caller is blocked when :global-state is :error.
  program::configure_entry_feature_policy(&HashMap::from([(GLOBAL_STATE_POLICY.to_owned(), FeaturePolicy::Error)]));
  assert_eq!(
    warning_codes(&compile_def_warnings("demo.poly", "permitted-state-collections")),
    vec![GLOBAL_STATE_ERROR]
  );
  program::configure_entry_feature_policy(&HashMap::new());
}

#[test]
fn js_ffi_collection_callbacks_inherit_lexical_capability_and_reject_unauthorized_callers() {
  let snapshot = r#"
{}
  :about "|js-ffi collection callbacks (#3179 item 4)"
  :package |demo
  :entries $ {} $ :default
    {} (:init-fn 'demo.js-poly/main!) (:reload-fn 'demo.js-poly/main!) (:mode :js) (:modules $ [])
      :feature-policy $ {} (:js-ffi :error)
  :files $ {} $ 'demo.js-poly
    %{} 'FileEntry
      :defs $ {}
        'MyHost $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :ffi $ {} (:backend :js) (:kind :external-object)
          :code $ quote $ deftrait MyHost
            .x $ Fn MyHost (-> Number)
          :schema $ quote Trait
        'allowed-inline-defn $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn allowed-inline-defn (xs)
            map-indexed xs $ defn %step (idx item)
              try-js-cast item MyHost
              , idx
          :schema $ quote $ Fn (List JsObject) (-> (List Number)) (:features :js-ffi)
        'allowed-fn-callback $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn allowed-fn-callback (xs)
            map-indexed xs $ fn (idx item)
              try-js-cast item MyHost
              , idx
          :schema $ quote $ Fn (List JsObject) (-> (List Number)) (:features :js-ffi)
        'rejected-pure-inline-defn $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn rejected-pure-inline-defn (xs)
            map-indexed xs $ defn %step (idx item)
              try-js-cast item MyHost
              , idx
          :schema $ quote $ Fn (List JsObject) (-> (List Number))
        'rejected-pure-fn-callback $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn rejected-pure-fn-callback (xs)
            map-indexed xs $ fn (idx item)
              try-js-cast item MyHost
              , idx
          :schema $ quote $ Fn (List JsObject) (-> (List Number))
        'main! $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn main! () &unit
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.js-poly
"#;
  let _guard = load_test_snapshot(snapshot);
  struct TargetAndPolicyGuard(Option<crate::snapshot::SnapshotTarget>);
  impl Drop for TargetAndPolicyGuard {
    fn drop(&mut self) {
      program::configure_entry_feature_policy(&HashMap::new());
      program::configure_entry_target(self.0);
    }
  }
  let _restore = TargetAndPolicyGuard(None);
  program::configure_entry_target(Some(crate::snapshot::SnapshotTarget::Browser));
  program::configure_entry_feature_policy(&HashMap::from([("js-ffi".to_owned(), FeaturePolicy::Error)]));

  let compile_result = |def: &str| {
    let warnings = RefCell::new(vec![]);
    let stack = CallStackList::default();
    super::super::ensure_ns_def_compiled("demo.js-poly", def, &warnings, &stack)
  };

  assert!(
    compile_result("allowed-inline-defn").is_ok(),
    "inline defn callback inside :js-ffi caller must inherit lexical :js-ffi capability"
  );
  assert!(
    compile_result("allowed-fn-callback").is_ok(),
    "fn callback inside :js-ffi caller must inherit lexical :js-ffi capability"
  );
  let pure_defn_err = compile_result("rejected-pure-inline-defn").expect_err("pure caller with inline defn js-ffi must fail");
  assert_eq!(pure_defn_err.code.as_deref(), Some("E_JS_FFI_FEATURE_REQUIRED"));
  let pure_fn_err = compile_result("rejected-pure-fn-callback").expect_err("pure caller with fn js-ffi must fail");
  assert_eq!(pure_fn_err.code.as_deref(), Some("E_JS_FFI_FEATURE_REQUIRED"));
}

#[test]
fn trap_policy_checks_raise_unwrap_raw_index_and_allows_total_functions() {
  let snapshot = r#"
{}
  :package |demo
  :entries $ {} $ :default
    {} (:init-fn 'demo.trap/main!) (:reload-fn 'demo.trap/main!) (:mode :native) (:modules $ [])
  :files $ {} $ 'demo.trap
    %{} 'FileEntry
      :defs $ {}
        'uses-raise $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn uses-raise (x)
            if (< x 0) (raise |negative) x
          :schema $ quote $ Fn Number (-> Number)
        'uses-unreachable $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn uses-unreachable (x)
            if (= x 0) (unreachable! |zero) x
          :schema $ quote $ Fn Number (-> Number)
        'uses-option-unwrap $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn uses-option-unwrap (opt)
            opt .unwrap
          :schema $ quote $ Fn (Option Number) (-> Number)
        'uses-result-unwrap $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn uses-result-unwrap (res)
            res .unwrap
          :schema $ quote $ Fn (Result Number String) (-> Number)
        'uses-raw-list-nth $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn uses-raw-list-nth (xs)
            &list:nth xs 0
          :schema $ quote $ Fn (List Number) (-> Number)
        'wasm-export-raise $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defwasm-export wasm-export-raise (x)
            if (< x 0) (raise |bad) x
          :schema $ quote $ Fn Number (-> Number)
        'total-safe-fn $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn total-safe-fn (opt xs)
            let
                a $ opt .unwrap-or 0
                b $ match (xs .get 0)
                  (:some n) n
                  (:none) 0
              + a b
          :schema $ quote $ Fn (Option Number) (List Number) (-> Number)
        'compile-time-macro $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defmacro compile-time-macro (x)
            if (list? x) x (raise |expected-list)
          :schema $ quote $ Macro Syntax (-> (Expr Number))
        'main! $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn main! () &unit
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.trap
"#;
  let _guard = load_test_snapshot(snapshot);

  let trap_defs = [
    "uses-raise",
    "uses-unreachable",
    "uses-option-unwrap",
    "uses-result-unwrap",
    "uses-raw-list-nth",
    "wasm-export-raise",
  ];
  let safe_defs = ["total-safe-fn", "compile-time-macro", "main!"];

  let collect_codes = |policy: FeaturePolicy, def: &str| -> Vec<String> {
    program::configure_entry_feature_policy(&HashMap::from([(TRAP_POLICY.to_owned(), policy)]));
    let warnings = compile_def_warnings("demo.trap", def);
    program::configure_entry_feature_policy(&HashMap::new());
    warnings.into_iter().filter_map(|w| w.code().map(str::to_owned)).collect()
  };

  // Default (`:allow`): no trap diagnostics.
  for def in trap_defs.iter().chain(safe_defs.iter()) {
    assert!(
      collect_codes(FeaturePolicy::Allow, def).is_empty(),
      "expected no trap diagnostics under :allow for {def}"
    );
  }

  // `:warn` -> TRAP_POLICY_WARNING (non-blocking) for trap defs, empty for safe defs.
  for def in trap_defs {
    let codes = collect_codes(FeaturePolicy::Warn, def);
    assert_eq!(codes, vec![TRAP_POLICY_WARNING.to_owned()], "expected warning for {def}");
    assert!(!is_blocking_code(TRAP_POLICY_WARNING));
  }
  for def in safe_defs {
    assert!(
      collect_codes(FeaturePolicy::Warn, def).is_empty(),
      "expected no warning under :warn for safe def {def}"
    );
  }

  // `:error` -> TRAP_POLICY_ERROR (blocking) for trap defs, empty for safe defs.
  for def in trap_defs {
    let codes = collect_codes(FeaturePolicy::Error, def);
    assert_eq!(codes, vec![TRAP_POLICY_ERROR.to_owned()], "expected error for {def}");
    assert!(is_blocking_code(TRAP_POLICY_ERROR));
  }
  for def in safe_defs {
    assert!(
      collect_codes(FeaturePolicy::Error, def).is_empty(),
      "expected no error under :error for safe def {def}"
    );
  }
}

#[test]
fn ambient_io_policy_blocks_core_host_io_and_allows_capability_imports() {
  if !crate::builtins::is_registered_proc("println") {
    crate::builtins::register_import_proc("println", |_args, _call_stack| Ok(Calcit::Nil));
  }
  let snapshot = r#"
{}
  :package |demo
  :entries $ {}
    :default $ {}
      :description |
      :init-fn 'demo.ambient/main!
      :mode :native
      :reload-fn 'demo.ambient/main!
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'demo.ambient $ %{} 'FileEntry
      :defs $ {}
        'host-log $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defwasm-import host-log (ctx msg) |wasi:logging/logging |log
          :schema $ quote $ Fn String String (-> Unit) (:features :io)
        'uses-capability-import $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn uses-capability-import (msg)
            host-log |app msg
          :schema $ quote $ Fn String (-> Unit) (:features :io)
        'uses-println $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn uses-println (msg)
            println msg
          :schema $ quote $ Fn String (-> Unit) (:features :io)
        'uses-get-env $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn uses-get-env (k)
            get-env k |fallback
          :schema $ quote $ Fn String (-> String) (:features :io)
        'uses-unix-time $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn uses-unix-time ()
            unix-time-ms
          :schema $ quote $ Fn (-> Number) (:features :io)
        'uses-fspath-read $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn uses-fspath-read (p)
            let
                path $ FsPath :value p
              .read-text path
          :schema $ quote $ Fn String (-> (Result String String)) (:features :io)
        'wasm-export-println $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defwasm-export wasm-export-println (msg)
            println msg
          :schema $ quote $ Fn String (-> Unit)
        'pure-fn $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn pure-fn (x)
            + x 1
          :schema $ quote $ Fn Number (-> Number)
        'main! $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn main! () &unit
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.ambient
"#;
  let _guard = load_test_snapshot(snapshot);

  let ambient_defs = [
    "uses-println",
    "uses-get-env",
    "uses-unix-time",
    "uses-fspath-read",
    "wasm-export-println",
  ];
  let allowed_defs = ["host-log", "uses-capability-import", "pure-fn", "main!"];

  let collect_codes = |policy: FeaturePolicy, def: &str| -> Vec<String> {
    program::configure_entry_feature_policy(&HashMap::from([(AMBIENT_IO_POLICY.to_owned(), policy)]));
    let warnings = compile_def_warnings("demo.ambient", def);
    program::configure_entry_feature_policy(&HashMap::new());
    warnings.into_iter().filter_map(|w| w.code().map(str::to_owned)).collect()
  };

  // Default (`:allow`): no ambient-io diagnostics.
  for def in ambient_defs.iter().chain(allowed_defs.iter()) {
    assert!(
      collect_codes(FeaturePolicy::Allow, def).is_empty(),
      "expected no ambient-io diagnostics under :allow for {def}"
    );
  }

  // `:warn` -> AMBIENT_IO_POLICY_WARNING (non-blocking) for ambient IO defs, empty for capability/pure defs.
  for def in ambient_defs {
    let codes = collect_codes(FeaturePolicy::Warn, def);
    assert_eq!(codes, vec![AMBIENT_IO_POLICY_WARNING.to_owned()], "expected warning for {def}");
    assert!(!is_blocking_code(AMBIENT_IO_POLICY_WARNING));
  }
  for def in allowed_defs {
    assert!(
      collect_codes(FeaturePolicy::Warn, def).is_empty(),
      "expected no warning under :warn for capability/pure def {def}"
    );
  }

  // `:error` -> AMBIENT_IO_POLICY_ERROR (blocking) for ambient IO defs, empty for capability/pure defs.
  for def in ambient_defs {
    let codes = collect_codes(FeaturePolicy::Error, def);
    assert_eq!(codes, vec![AMBIENT_IO_POLICY_ERROR.to_owned()], "expected error for {def}");
    assert!(is_blocking_code(AMBIENT_IO_POLICY_ERROR));
  }
  for def in allowed_defs {
    assert!(
      collect_codes(FeaturePolicy::Error, def).is_empty(),
      "expected no error under :error for capability/pure def {def}"
    );
  }
}

#[test]
fn effect_feature_diagnostics_include_callee_and_schema_snippet_hint() {
  if !crate::builtins::is_registered_proc("println") {
    crate::builtins::register_import_proc("println", |_args, _call_stack| Ok(Calcit::Nil));
  }
  let snapshot = r#"
{}
  :package |demo
  :entries $ {}
    :default $ {}
      :description |
      :init-fn 'demo.hints/main!
      :mode :native
      :reload-fn 'demo.hints/main!
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'demo.hints $ %{} 'FileEntry
      :defs $ {}
        'counter $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defref counter 0
          :schema $ quote $ Ref Number
        'log-it $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn log-it (msg)
            println msg
          :schema $ quote $ Fn String (-> Unit)
        'with-local-cb $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn with-local-cb ()
            let
                f $ fn ()
                  fn-type $ Fn (-> Number) (:features :io)
                  deref counter
              , f
          :schema $ quote $ Fn (-> (Fn (-> Number) (:features :io)))
        'main! $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn main! () &unit
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.hints
"#;
  let _guard = load_test_snapshot(snapshot);

  let io_warnings = compile_def_warnings("demo.hints", "log-it");
  let io_diag = io_warnings
    .iter()
    .find(|w| w.code() == Some(IO_FEATURE_ERROR))
    .expect("expected E_IO_FEATURE_REQUIRED for log-it");
  assert!(
    io_diag.message().contains("println"),
    "message should name the offending IO callee: {}",
    io_diag.message()
  );
  let io_hint = io_diag.hint().expect("IO diagnostic should carry a fix hint");
  assert!(
    io_hint.contains("add `(:features :io)` to `demo.hints/log-it` schema"),
    "hint should show exact (:features :io) schema snippet: {io_hint}"
  );

  let state_warnings = compile_def_warnings("demo.hints", "with-local-cb");
  let state_diag = state_warnings
    .iter()
    .find(|w| w.code() == Some(STATE_FEATURE_ERROR))
    .expect("expected E_STATE_FEATURE_REQUIRED for local fn-type");
  let state_hint = state_diag.hint().expect("state diagnostic should carry a fix hint");
  assert!(
    state_hint.contains("add `(:features :state)` to the local `fn-type`"),
    "hint should show exact (:features :state) snippet for local fn-type: {state_hint}"
  );
}

#[test]
fn bidirectional_inline_fn_effect_and_contract_boundaries() {
  let snapshot = r#"
{}
  :package |demo
  :entries $ {}
    :default $ {}
      :description |
      :init-fn 'demo.bidir/main!
      :mode :native
      :reload-fn 'demo.bidir/main!
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'demo.bidir $ %{} 'FileEntry
      :defs $ {}
        '*counter $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defref *counter 0
          :schema $ quote $ Ref Number
        'Event $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defstruct Event (:value String)
          :schema $ quote StructDef
        'Dispatch $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ deftype Dispatch (Fn String (-> Unit) (:features :io :state))
        'DomProps $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defstruct DomProps
            :on-click $ Option (Fn Event Dispatch (-> Unit) (:features :io :state))
          :schema $ quote StructDef
        'register-io-state $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn register-io-state (f) &unit
          :schema $ quote $ Fn (Fn Number String (-> Unit) (:features :io :state)) (-> Unit)
        'register-io-only $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn register-io-only (f) &unit
          :schema $ quote $ Fn (Fn Number (-> Unit) (:features :io)) (-> Unit)
        'ok-hof-effects $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn ok-hof-effects ()
            register-io-state $ fn (n s)
              let ((_args (get-args)) (_len (.len s)))
                reset! *counter n
                , &unit
          :schema $ quote $ Fn (-> Unit)
        'ok-struct-some $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn ok-struct-some ()
            DomProps :on-click $ Some $ fn (e d!)
              d! (:value e)
          :schema $ quote $ Fn (-> DomProps)
        'ok-return-factory $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn ok-return-factory ()
            fn (n)
              let ((_args (get-args)) (_m (+ n 1)))
                , &unit
          :schema $ quote $ Fn (-> (Fn Number (-> Unit) (:features :io)))
        'bad-disallowed-state-in-io-slot $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn bad-disallowed-state-in-io-slot ()
            register-io-only $ fn (n)
              reset! *counter n
              , &unit
          :schema $ quote $ Fn (-> Unit)
        'bad-pass-slot-io-in-pure-caller $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn bad-pass-slot-io-in-pure-caller (xs)
            map xs $ fn (x)
              let ((_args (get-args)))
                + x 1
          :schema $ quote $ Fn (List Number) (-> (List Number))
        'bad-wrong-return-type $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn bad-wrong-return-type ()
            register-io-only $ fn (n)
              + n 1
          :schema $ quote $ Fn (-> Unit)
        'bad-explicit-fn-type-disallowed-effect $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn bad-explicit-fn-type-disallowed-effect ()
            register-io-only $ fn (n)
              fn-type $ Fn Number (-> Unit) (:features :io :state)
              reset! *counter n
              , &unit
          :schema $ quote $ Fn (-> Unit)
        'main! $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn main! () &unit
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.bidir
"#;
  let _guard = load_test_snapshot(snapshot);
  program::configure_entry_feature_policy(&HashMap::new());

  let compile_all = |def: &str| -> (Vec<LocatedWarning>, Vec<LocatedWarning>) {
    let _ = super::super::take_advisories();
    let preprocess_warnings = RefCell::new(vec![]);
    let stack = CallStackList::default();
    super::super::ensure_ns_def_compiled("demo.bidir", def, &preprocess_warnings, &stack).expect("definition should compile");
    let _ = super::super::take_advisories();
    let compiled = crate::program::lookup_compiled_def("demo.bidir", def).expect("compiled def");
    let effect_warnings = check_definition("demo.bidir", def, &compiled.preprocessed_code);
    let demo_prep: Vec<LocatedWarning> = preprocess_warnings
      .into_inner()
      .into_iter()
      .filter(|w| w.location().ns.as_ref() == "demo.bidir" && !w.message().contains("calcit.core/"))
      .collect();
    (demo_prep, effect_warnings)
  };

  for ok_def in ["ok-hof-effects", "ok-struct-some", "ok-return-factory"] {
    let (prep, eff) = compile_all(ok_def);
    assert!(
      prep.is_empty() && eff.is_empty(),
      "{ok_def} should compile cleanly with propagated types and effects, got prep={prep:?} eff={eff:?}"
    );
  }

  let (_prep, state_eff) = compile_all("bad-disallowed-state-in-io-slot");
  let state_err_codes = warning_codes(&state_eff);
  assert!(
    state_err_codes.iter().any(|code| code == STATE_FEATURE_ERROR),
    "unannotated callback in :io-only slot using :state must fail with E_STATE_FEATURE_REQUIRED, got: {state_err_codes:?}"
  );

  let (_prep, pass_eff) = compile_all("bad-pass-slot-io-in-pure-caller");
  let pass_err_codes = warning_codes(&pass_eff);
  assert!(
    pass_err_codes.iter().any(|code| code == IO_FEATURE_ERROR),
    "unannotated callback in :pass slot (map) inside pure caller must still fail with E_IO_FEATURE_REQUIRED, got: {pass_err_codes:?}, code={:?}",
    crate::program::lookup_compiled_def("demo.bidir", "bad-pass-slot-io-in-pure-caller").map(|c| c.preprocessed_code.to_string())
  );

  let (wrong_ret_prep, _eff) = compile_all("bad-wrong-return-type");
  assert!(
    !wrong_ret_prep.is_empty(),
    "unannotated callback returning Number instead of Unit must still be rejected strictly"
  );

  let (explicit_hint_prep, _eff) = compile_all("bad-explicit-fn-type-disallowed-effect");
  assert!(
    !explicit_hint_prep.is_empty(),
    "explicit fn-type declaring :state for an :io-only slot must still be rejected strictly"
  );
}

#[test]
fn the_fn_wrapper_records_slot_constraints_and_local_deps() {
  let snapshot = r#"
{}
  :package |demo
  :entries $ {}
    :default $ {}
      :description |
      :init-fn 'demo.the_cb/main!
      :mode :native
      :reload-fn 'demo.the_cb/main!
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'demo.the_cb $ %{} 'FileEntry
      :defs $ {}
        'counter $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defref counter 0
          :schema $ quote $ Ref Number
        'run-pure $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn run-pure (f) (f 1)
          :schema $ quote $ Fn (Fn Number (-> Number)) (-> Number)
        'with-slot-restricted-the $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn with-slot-restricted-the ()
            run-pure $ the (Fn Number (-> Number)) $ fn (x) (&+ x (deref counter))
          :schema $ quote $ Fn (-> Number)
        'with-local-the-call $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn with-local-the-call ()
            let
                cb $ the (Fn Number (-> Number) (:features :io)) $ fn (x) (&+ x (deref counter))
              cb 1
          :schema $ quote $ Fn (-> Number)
        'with-pass-the-cb $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn with-pass-the-cb ()
            map ([] 1 2) $ the (Fn Number (-> Number) (:features :io)) $ fn (x) (&+ x (deref counter))
          :schema $ quote $ Fn (-> (List Number))
        'main! $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn main! () &unit
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.the_cb
"#;
  let _guard = load_test_snapshot(snapshot);
  program::configure_entry_feature_policy(&HashMap::new());

  let summarize = |def: &str| {
    let warnings = RefCell::new(vec![]);
    super::super::ensure_ns_def_compiled("demo.the_cb", def, &warnings, &CallStackList::default()).expect("compile def");
    let compiled = crate::program::lookup_compiled_def("demo.the_cb", def).expect("compiled def");
    super::start_effect_summaries();
    let _eff_warnings = check_definition("demo.the_cb", def, &compiled.preprocessed_code);
    let summaries = super::take_effect_summaries();
    summaries
      .get(&(Arc::from("demo.the_cb"), Arc::from(def)))
      .cloned()
      .unwrap_or_else(|| panic!("expected effect summary for demo.the_cb/{def}"))
  };

  let slot_summary = summarize("with-slot-restricted-the");
  assert_eq!(
    slot_summary.local_fn_types.len(),
    1,
    "expected 1 local_fn_type for `(the (Fn ...) $ fn ...)` wrapper, got: {:?}",
    slot_summary.local_fn_types
  );
  let (_, slot_entry) = slot_summary.local_fn_types.iter().next().unwrap();
  assert_eq!(slot_entry.slot_allows_state, Some(false), "pure slot must disallow :state");
  assert_eq!(slot_entry.slot_allows_io, Some(false), "pure slot must disallow :io");

  let local_summary = summarize("with-local-the-call");
  assert_eq!(
    local_summary.local_fn_types.len(),
    1,
    "expected 1 local_fn_type for let-bound `(the (Fn ...) $ fn ...)`, got: {:?}",
    local_summary.local_fn_types
  );
  let (local_coord, _) = local_summary.local_fn_types.iter().next().unwrap();
  assert!(
    local_summary.local_deps.contains(local_coord),
    "calling let-bound `(the (Fn ...) $ fn ...)` must record local_deps edge to {local_coord:?}, got: {:?}",
    local_summary.local_deps
  );

  let pass_summary = summarize("with-pass-the-cb");
  assert_eq!(
    pass_summary.local_fn_types.len(),
    1,
    "expected 1 local_fn_type for `:pass` `(the (Fn ...) $ fn ...)`, got: {:?}",
    pass_summary.local_fn_types
  );
  let (pass_coord, _) = pass_summary.local_fn_types.iter().next().unwrap();
  assert!(
    pass_summary.local_deps.contains(pass_coord),
    "passing `(the (Fn ...) $ fn ...)` to `:pass` slot must record local_deps edge to {pass_coord:?}, got: {:?}",
    pass_summary.local_deps
  );
}
