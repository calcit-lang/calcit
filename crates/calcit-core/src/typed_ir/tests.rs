use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use cirru_edn::EdnTag;

use crate::calcit::data_shape::{DataShapeGraph, DataShapeNode};
use crate::calcit::{
  CORE_NS, Calcit, CalcitFnTypeAnnotation, CalcitList, CalcitLocal, CalcitStructDef, CalcitSyntax, CalcitTrait, CalcitTypeAnnotation,
  DYNAMIC_TYPE,
};
use crate::call_stack::CallStackList;
use crate::program;
use crate::runner::preprocess;

use super::ast::extract_expr_location;
use super::audit::is_dynamic_expr_type;
use super::data_shape::infer_encoded_map_return_type;
use super::hof_specialize::{
  branch_join_member_to_calcit, compose_fn_map_signature, extend_branch_join_member_forms, specialize_fn_map_left_callback,
};
use super::js_ffi::js_nullish_host_type;
use super::lower_expr::lower_expr;
use super::lower_nominal::{
  coerce_expr_to_expected_type, coerce_non_tail_statements_to_unit, infer_map_val_type, lookup_trait_method_return_type_with_args,
  try_coerce_map_literal_to_union,
};
use super::*;

/// Helper to load a snapshot string, preprocess the requested definitions in `ns`,
/// and lower that namespace into [`TypedProgram`].
fn compile_and_lower_snapshot(snapshot_text: &str, ns: &str, defs: &[&str]) -> TypedProgram {
  let edn = cirru_edn::parse(snapshot_text).expect("parse snapshot");
  let mut snap = crate::snapshot::load_snapshot_data(&edn, "calcit.cirru").expect("load snapshot");
  let core = crate::load_core_snapshot().expect("load core snapshot");
  for (core_ns, file) in core.files {
    snap.files.entry(core_ns).or_insert(file);
  }
  let project_ns: HashSet<String> = HashSet::from([ns.to_owned()]);
  preprocess::set_project_namespaces(&project_ns);
  {
    let mut data = program::PROGRAM_CODE_DATA.write().expect("write program data");
    *data = program::extract_program_data(&snap).expect("extract program data");
  }
  let core_warnings = RefCell::new(vec![]);
  preprocess::ensure_ns_def_compiled(
    crate::calcit::CORE_NS,
    crate::calcit::BUILTIN_IMPLS_ENTRY,
    &core_warnings,
    &CallStackList::default(),
  )
  .expect("bootstrap core impls");
  let warnings = RefCell::new(vec![]);
  for def in defs {
    preprocess::ensure_ns_def_compiled(ns, def, &warnings, &CallStackList::default())
      .unwrap_or_else(|e| panic!("preprocess {ns}/{def} failed: {e}"));
  }
  let project_warnings: Vec<_> = warnings
    .borrow()
    .iter()
    .filter(|w| w.location().ns.as_ref() == ns)
    .cloned()
    .collect();
  assert!(
    project_warnings.is_empty(),
    "unexpected preprocess warnings in {ns}: {project_warnings:?}"
  );

  let compiled = program::clone_compiled_program_snapshot().expect("clone compiled snapshot");
  lower_compiled_program(&compiled, Some(&project_ns)).expect("lower to Typed Core IR")
}

fn expr_contains(expr: &TypedExpr, pred: &dyn Fn(&TypedExpr) -> bool) -> bool {
  if pred(expr) {
    return true;
  }
  match &expr.kind {
    TypedExprKind::Literal(_)
    | TypedExprKind::Local { .. }
    | TypedExprKind::GlobalRef { .. }
    | TypedExprKind::TypeValue(_)
    | TypedExprKind::Opaque(_) => false,
    TypedExprKind::Let { init, body, .. } => expr_contains(init, pred) || body.iter().any(|e| expr_contains(e, pred)),
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => expr_contains(cond, pred) || expr_contains(then_branch, pred) || expr_contains(else_branch, pred),
    TypedExprKind::Recur(args) | TypedExprKind::Do(args) => args.iter().any(|e| expr_contains(e, pred)),
    TypedExprKind::CallDirect { args, .. } | TypedExprKind::CallProc { args, .. } => args.iter().any(|e| expr_contains(e, pred)),
    TypedExprKind::CallDynamic { callee, args } => expr_contains(callee, pred) || args.iter().any(|e| expr_contains(e, pred)),
    TypedExprKind::CallMethod { receiver, args, .. } => expr_contains(receiver, pred) || args.iter().any(|e| expr_contains(e, pred)),
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => expr_contains(trait_ref, pred) || expr_contains(receiver, pred) || args.iter().any(|e| expr_contains(e, pred)),
    TypedExprKind::StructConstruct { fields, .. } => fields.iter().any(|(_, v)| expr_contains(v, pred)),
    TypedExprKind::StructFieldGet { target, .. } => expr_contains(target, pred),
    TypedExprKind::StructFieldUpdate { target, updates } => {
      expr_contains(target, pred) || updates.iter().any(|u| expr_contains(&u.value, pred))
    }
    TypedExprKind::EnumConstruct { payloads, .. } => payloads.iter().any(|p| expr_contains(p, pred)),
    TypedExprKind::Match { scrutinee, arms, .. } => expr_contains(scrutinee, pred) || arms.iter().any(|a| expr_contains(&a.body, pred)),
    TypedExprKind::ListLiteral { elements, .. }
    | TypedExprKind::TupleLiteral { elements }
    | TypedExprKind::SetLiteral { elements, .. } => elements.iter().any(|e| expr_contains(e, pred)),
    TypedExprKind::TupleNth { tuple, .. } => expr_contains(tuple, pred),
    TypedExprKind::MapLiteral { entries, .. } => entries.iter().any(|(k, v)| expr_contains(k, pred) || expr_contains(v, pred)),
    TypedExprKind::DynBox { value, .. } | TypedExprKind::AnyBox { value, .. } => expr_contains(value, pred),
    TypedExprKind::AnyDowncast { boxed, .. } => expr_contains(boxed, pred),
    TypedExprKind::Lambda(f) => f.body.iter().any(|e| expr_contains(e, pred)),
    TypedExprKind::ResetRef { target, value } => expr_contains(target, pred) || expr_contains(value, pred),
    TypedExprKind::JsHostBoundary(op) => {
      let mut hit = false;
      op.for_each_child(|child| {
        if !hit && expr_contains(child, pred) {
          hit = true;
        }
      });
      hit
    }
  }
}

#[test]
fn lowers_static_core_functions_refs_and_named_wasm_exports_with_zero_dynamic_or_opaque() {
  let _guard = program::lock_program_test_state();
  let snapshot_text = r#"{} (:package |typed-ir-demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.main/main!) (:mode :native) (:reload-fn 'demo.main/reload!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.main
    %{} 'FileEntry
      :defs $ {}
        '*counter $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defref *counter 0
          :examples $ []
          :schema $ quote $ Ref Number
        'add-one $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn add-one (x)
            let
                next $ &+ x 1
              if (&> next 10) next (&+ next 2)
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'handle-msg $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export handle-msg (text)
            &str:concat |ok: text
          :examples $ []
          :ffi $ {}
            :wasm $ {}
              :interface |demo:messaging/handler@0.1.0
              :symbol |handle
          :schema $ quote $ Fn String (-> String)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            add-one 5
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'reload! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.main
"#;
  let ir = compile_and_lower_snapshot(
    snapshot_text,
    "demo.main",
    &["*counter", "add-one", "handle-msg", "main!", "reload!"],
  );
  let audit = audit_static_core_ir(&ir);
  assert!(
    audit.is_clean_static_core(),
    "expected zero Dynamic and zero Opaque nodes in static-core IR, got: {audit:?}"
  );
  assert_eq!(audit.definitions, 5);

  let module = &ir.modules["demo.main"];
  match &module.defs["handle-msg"].kind {
    TypedDefKind::Function(f) => {
      assert_eq!(
        f.export_kind,
        TypedExportKind::WasmExport {
          interface: Some("demo:messaging/handler@0.1.0".to_owned()),
          symbol: "handle".to_owned(),
        }
      );
      assert_eq!(f.return_ty.as_ref(), &CalcitTypeAnnotation::String);
    }
    other => panic!("expected Function for handle-msg, got {other:?}"),
  }
  match &module.defs["*counter"].kind {
    TypedDefKind::GlobalRef { value_ty, .. } => {
      assert_eq!(value_ty.as_ref(), &CalcitTypeAnnotation::Number);
    }
    other => panic!("expected GlobalRef for *counter, got {other:?}"),
  }
}

#[test]
fn lowers_nominal_structs_enums_matching_and_collections_cleanly() {
  let _guard = program::lock_program_test_state();
  let snapshot_text = r#"{} (:package |typed-ir-nominal)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.nominal/main!) (:mode :native) (:reload-fn 'demo.nominal/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.nominal
    %{} 'FileEntry
      :defs $ {}
        'Point $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Point (:x Number) (:y Number)
          :examples $ []
          :schema nil
        'Shape $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum Shape (:circle Number) (:rect Number Number)
          :examples $ []
          :schema nil
        'move-point $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn move-point (p dx)
            let
                next-x $ &+ (:x p) dx
                moved $ &struct:assoc p :x next-x
              &struct:with moved :y (&+ (:y moved) 1)
          :examples $ []
          :schema $ quote $ Fn Point Number (-> Point)
        'shape-area $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn shape-area (s)
            match s
              (:circle r) (&* r r)
              (:rect w h) (&* w h)
          :examples $ []
          :schema $ quote $ Fn Shape (-> Number)
        'make-collections $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn make-collections ()
            let
                nums $ [] 1 2 3
                empty-list $ []
                tags $ #{} :a :b
                scores $ &{} :x 10 :y 20
              &+ (&+ (&list:count nums) (&list:count empty-list)) (&+ (&set:count tags) (&map:count scores))
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                p $ Point :x 1 :y 2
                p2 $ move-point p 3
                s $ Shape :circle (:x p2)
              &+ (shape-area s) (make-collections)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.nominal
"#;
  let ir = compile_and_lower_snapshot(
    snapshot_text,
    "demo.nominal",
    &["Point", "Shape", "move-point", "shape-area", "make-collections", "main!"],
  );
  let audit = audit_static_core_ir(&ir);
  assert!(
    audit.is_clean_static_core(),
    "expected clean static-core IR for nominal structs/enums/collections, got: {audit:?}"
  );

  let module = &ir.modules["demo.nominal"];
  assert!(matches!(module.defs["Point"].kind, TypedDefKind::StructDef(_)));
  assert!(matches!(module.defs["Shape"].kind, TypedDefKind::EnumDef(_)));

  let TypedDefKind::Function(move_fn) = &module.defs["move-point"].kind else {
    panic!("expected Function for move-point");
  };
  assert!(
    move_fn
      .body
      .iter()
      .any(|e| expr_contains(e, &|node| matches!(node.kind, TypedExprKind::StructFieldGet { .. }))),
    "expected StructFieldGet in move-point"
  );
  assert!(
    move_fn
      .body
      .iter()
      .any(|e| expr_contains(e, &|node| matches!(node.kind, TypedExprKind::StructFieldUpdate { .. }))),
    "expected StructFieldUpdate in move-point"
  );

  let TypedDefKind::Function(area_fn) = &module.defs["shape-area"].kind else {
    panic!("expected Function for shape-area");
  };
  assert!(
    area_fn.body.iter().any(|e| expr_contains(
      e,
      &|node| matches!(&node.kind, TypedExprKind::Match { arms, .. } if arms.len() == 2)
    )),
    "expected Match with 2 arms in shape-area"
  );

  let TypedDefKind::Function(colls_fn) = &module.defs["make-collections"].kind else {
    panic!("expected Function for make-collections");
  };
  assert!(colls_fn.body.iter().any(|e| expr_contains(
      e,
      &|node| matches!(&node.kind, TypedExprKind::ListLiteral { elem_ty, elements } if elem_ty.as_ref() == &CalcitTypeAnnotation::Number && elements.len() == 3)
    )));
  assert!(colls_fn.body.iter().any(|e| expr_contains(
      e,
      &|node| matches!(&node.kind, TypedExprKind::ListLiteral { elem_ty, elements } if elem_ty.as_ref() == &CalcitTypeAnnotation::Never && elements.is_empty())
    )));
  assert!(colls_fn.body.iter().any(|e| expr_contains(
      e,
      &|node| matches!(&node.kind, TypedExprKind::SetLiteral { elem_ty, elements } if elem_ty.as_ref() == &CalcitTypeAnnotation::Tag && elements.len() == 2)
    )));
  assert!(colls_fn.body.iter().any(|e| expr_contains(
      e,
      &|node| matches!(&node.kind, TypedExprKind::MapLiteral { key_ty, val_ty, entries } if key_ty.as_ref() == &CalcitTypeAnnotation::Tag && val_ty.as_ref() == &CalcitTypeAnnotation::Number && entries.len() == 2)
    )));

  let TypedDefKind::Function(main_fn) = &module.defs["main!"].kind else {
    panic!("expected Function for main!");
  };
  assert!(
    main_fn
      .body
      .iter()
      .any(|e| expr_contains(e, &|node| matches!(node.kind, TypedExprKind::StructConstruct { .. }))),
    "expected StructConstruct in main!"
  );
  assert!(
    main_fn
      .body
      .iter()
      .any(|e| expr_contains(e, &|node| matches!(node.kind, TypedExprKind::EnumConstruct { .. }))),
    "expected EnumConstruct in main!"
  );
}

#[test]
fn lowers_traits_dyn_box_and_closed_any_cleanly() {
  let _guard = program::lock_program_test_state();
  let snapshot_text = r#"{} (:package |typed-ir-traits)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.traits/main!) (:mode :native) (:reload-fn 'demo.traits/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.traits
    %{} 'FileEntry
      :defs $ {}
        'Describable $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait Describable
            .describe $ Fn Self (-> String)
          :examples $ []
          :schema nil
        'Item $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Item (:label String) (:impls Describable)
          :examples $ []
          :schema nil
        'Item:Describable $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl Item Describable
            .describe $ fn (self)
              fn-type $ Fn Item (-> String)
              :label self
          :examples $ []
          :schema nil
        'describe-dyn $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn describe-dyn (obj)
            &str:concat (&trait-call Describable :describe obj) (.describe obj)
          :examples $ []
          :schema $ quote $ Fn (Dyn Describable) (-> String)
        'box-and-downcast $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn box-and-downcast (n)
            let
                boxed $ any:box n
                unboxed $ any:downcast boxed Number
              match unboxed
                (:some v) v
                (:none) 0
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                item $ Item :label |hello
                dyn-obj $ dyn:box item Describable
                text $ describe-dyn dyn-obj
              &+ (&str:count text) (box-and-downcast 7)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.traits
"#;
  let ir = compile_and_lower_snapshot(
    snapshot_text,
    "demo.traits",
    &[
      "Describable",
      "Item",
      "Item:Describable",
      "describe-dyn",
      "box-and-downcast",
      "main!",
    ],
  );
  let audit = audit_static_core_ir(&ir);
  assert!(
    audit.is_clean_static_core(),
    "expected clean static-core IR for traits, dyn:box, and any:box/any:downcast, got: {audit:?}"
  );

  let module = &ir.modules["demo.traits"];
  assert!(matches!(module.defs["Describable"].kind, TypedDefKind::TraitDef(_)));
  assert!(matches!(module.defs["Item:Describable"].kind, TypedDefKind::ImplDef(_)));

  let TypedDefKind::Function(describe_fn) = &module.defs["describe-dyn"].kind else {
    panic!("expected Function for describe-dyn");
  };
  assert!(describe_fn.body.iter().any(|e| expr_contains(
    e,
    &|node| matches!(&node.kind, TypedExprKind::TraitCall { method, .. } if method.ref_str() == "describe")
      && node.ty.as_ref() == &CalcitTypeAnnotation::String
  )));

  let TypedDefKind::Function(any_fn) = &module.defs["box-and-downcast"].kind else {
    panic!("expected Function for box-and-downcast");
  };
  assert!(any_fn.body.iter().any(|e| expr_contains(
    e,
    &|node| matches!(&node.kind, TypedExprKind::AnyBox { type_key, .. } if !type_key.is_empty())
      && node.ty.as_ref() == &CalcitTypeAnnotation::Any
  )));
  assert!(any_fn.body.iter().any(|e| expr_contains(
    e,
    &|node| matches!(&node.kind, TypedExprKind::AnyDowncast { target_ty, .. } if target_ty.as_ref() == &CalcitTypeAnnotation::Number)
  )));

  let TypedDefKind::Function(main_fn) = &module.defs["main!"].kind else {
    panic!("expected Function for main!");
  };
  assert!(
    main_fn
      .body
      .iter()
      .any(|e| expr_contains(e, &|node| matches!(&node.kind, TypedExprKind::DynBox { .. })
        && matches!(node.ty.as_ref(), CalcitTypeAnnotation::DynTrait(_))))
  );
}

#[test]
fn audit_flags_dynamic_and_opaque_expressions() {
  let mut defs = BTreeMap::new();
  defs.insert(
    Arc::from("bad-dyn"),
    TypedDef {
      ns: Arc::from("demo.bad"),
      name: Arc::from("bad-dyn"),
      schema: DYNAMIC_TYPE.clone(),
      effects: TypedEffects::default(),
      kind: TypedDefKind::Const(TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::List(DYNAMIC_TYPE.clone())),
        kind: TypedExprKind::ListLiteral {
          elem_ty: DYNAMIC_TYPE.clone(),
          elements: vec![
            TypedExpr {
              ty: Arc::new(CalcitTypeAnnotation::Number),
              kind: TypedExprKind::Literal(TypedLiteral::Number(1.0)),
              location: None,
            },
            TypedExpr {
              ty: Arc::new(CalcitTypeAnnotation::String),
              kind: TypedExprKind::Literal(TypedLiteral::Str(Arc::from("x"))),
              location: None,
            },
          ],
        },
        location: None,
      }),
    },
  );
  defs.insert(
    Arc::from("bad-opaque"),
    TypedDef {
      ns: Arc::from("demo.bad"),
      name: Arc::from("bad-opaque"),
      schema: DYNAMIC_TYPE.clone(),
      effects: TypedEffects::default(),
      kind: TypedDefKind::Const(TypedExpr {
        ty: DYNAMIC_TYPE.clone(),
        kind: TypedExprKind::Opaque(Calcit::RawCode(crate::calcit::RawCodeType::Js, Arc::from("1 + 1"))),
        location: None,
      }),
    },
  );
  let mut modules = BTreeMap::new();
  modules.insert(
    Arc::from("demo.bad"),
    TypedModule {
      namespace: Arc::from("demo.bad"),
      defs,
    },
  );
  let program = TypedProgram {
    modules,
    ..Default::default()
  };
  let audit = audit_static_core_ir(&program);
  assert!(!audit.is_clean_static_core());
  assert!(audit.dynamic_expressions.iter().any(|o| o.starts_with("demo.bad/bad-dyn")));
  assert!(audit.dynamic_expressions.iter().any(|o| o.starts_with("demo.bad/bad-opaque")));
  assert_eq!(audit.opaque_expressions, vec!["demo.bad/bad-opaque".to_owned()]);
}

#[test]
fn lowers_js_host_boundaries_and_separates_static_core_vs_js_target_audits() {
  let _guard = program::lock_program_test_state();
  let snapshot_text = r#"{} (:package |typed-ir-js-boundary)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.ffi/main!) (:mode :js) (:reload-fn 'demo.ffi/main!) (:target :node)
      :feature-policy $ {} (:js-ffi :error)
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.ffi
    %{} 'FileEntry
      :defs $ {}
        'PluginHost $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defexternal PluginHost (:target :node)
            :names $ {} (:apply-fn! |applyFn)
            :label 'String
            .apply-fn! $ Fn PluginHost JsCallable (-> Number)
          :examples $ []
          :schema $ quote Trait
        'make-raw-host $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn make-raw-host (tag-str) (raise |host-only)
          :examples $ []
          :ffi $ {} (:target :node)
            :js $ {} (:inline "|(tagStr) => ({ label: tagStr, applyFn(fn) { return fn(7); } })")
          :schema $ quote $ Fn String (-> JsObject) (:features :js-ffi)
        'run-adapter $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn run-adapter (raw-host raw-fn)
            let
                host $ js-cast raw-host PluginHost
                cb $ js-callable raw-fn
                upper $ .to-upper-case (js-string (.-label host))
                code-opt $ .char-code-at (js-string upper) 0
                code-num $ match code-opt
                  (:some n) n
                  (:none) 0
              &+ (.apply-fn! host cb) (&+ (&str:count upper) code-num)
          :examples $ []
          :schema $ quote $ Fn JsObject JsObject (-> Number) (:features :js-ffi)
        'pure-domain $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn pure-domain (xs)
            let
                mapped $ map xs $ fn (n) (&+ n 1)
                filtered $ filter mapped $ fn (n) (&> n 2)
              count filtered
          :examples $ []
          :schema $ quote $ Fn (List Number) (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            pure-domain ([] 1 2 3)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.ffi
"#;

  let ir = compile_and_lower_snapshot(
    snapshot_text,
    "demo.ffi",
    &["PluginHost", "make-raw-host", "run-adapter", "pure-domain", "main!"],
  );

  // Pure Static Core audit MUST reject `:js-ffi` definitions (`make-raw-host` and `run-adapter`).
  let static_audit = audit_static_core_ir(&ir);
  assert!(!static_audit.is_clean_static_core());
  assert!(static_audit.dynamic_expressions.is_empty(), "got: {static_audit:?}");
  assert!(static_audit.opaque_expressions.is_empty(), "got: {static_audit:?}");
  assert!(
    static_audit
      .js_host_boundary_expressions
      .iter()
      .any(|o| o == "demo.ffi/make-raw-host"),
    "expected make-raw-host in static audit findings, got: {static_audit:?}"
  );
  assert!(
    static_audit
      .js_host_boundary_expressions
      .iter()
      .any(|o| o == "demo.ffi/run-adapter"),
    "expected run-adapter in static audit findings, got: {static_audit:?}"
  );

  // Typed JS target audit MUST accept authorized `:js-ffi` adapters with zero Dynamic/Opaque.
  let js_audit = audit_typed_js_target_ir(&ir);
  assert!(
    js_audit.is_clean_static_core(),
    "expected clean typed JS target audit, got: {js_audit:?}"
  );

  // Verify an unauthorized `JsHostBoundary` inside a non-`:js-ffi` function is rejected by `audit_typed_js_target_ir`.
  let mut unauthorized = ir;
  let module = unauthorized.modules.get_mut("demo.ffi").expect("demo.ffi module");
  let pure_def = module.defs.get_mut("pure-domain").expect("pure-domain def");
  assert!(!pure_def.effects.js_ffi);
  pure_def.kind = TypedDefKind::Const(TypedExpr {
    ty: js_nullish_host_type(),
    kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::Global {
      name: Arc::from("Math.PI"),
    }),
    location: None,
  });
  let bad_js_audit = audit_typed_js_target_ir(&unauthorized);
  assert!(!bad_js_audit.is_clean_static_core());
  assert_eq!(bad_js_audit.js_host_boundary_expressions, vec!["demo.ffi/pure-domain".to_owned()]);
}

#[test]
fn lowers_defref_watches_heterogeneous_tuples_buffers_and_collections_cleanly() {
  let _guard = program::lock_program_test_state();
  let snapshot_text = r#"{} (:package |typed-ir-ref-collections)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.store/main!) (:mode :native) (:reload-fn 'demo.store/reload!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.store
    %{} 'FileEntry
      :defs $ {}
        'Coord $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Coord (:x Number) (:y Number)
          :examples $ []
          :schema nil
        '*store $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defref *store 0
          :examples $ []
          :schema nil
        '*history $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defref *history ([])
          :examples $ []
          :schema $ quote $ Ref (List Number)
        'make-entry $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn make-entry (tag-id score)
            [] tag-id score
          :examples $ []
          :schema $ quote $ Fn Tag Number (-> (Tuple Tag Number))
        'exercise! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn exercise! ()
            let
                prev $ deref *store
                v1 $ swap! *store + 5
                _ $ reset! *history (append (deref *history) (+ v1 prev))
                v2 $ swap! *store inc
                tup $ make-entry :ok v2
                tup-num $ nth tup 1
                grid $ &{} (Coord :x 1 :y 2) 10 (Coord :x 3 :y 4) 20
                hit $ match (.get grid (Coord :x 1 :y 2))
                  (:some n) n
                  (:none) 0
                utf8-buf $ .to-utf8-bytes |hi
                decoded-len $ match (.to-utf8 utf8-buf)
                  (:ok s) (.len s)
                  (:err _e) 0
                parsed $ match (&parse-float |3.5)
                  (:some f) (round f)
                  (:none) 0
              + v1 tup-num hit (.len (.keys grid)) decoded-len parsed (.len (.deref *history))
          :examples $ []
          :schema $ quote $ Fn (-> Number) (:features :state)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () (exercise!)
          :examples $ []
          :schema $ quote $ Fn (-> Number) (:features :state)
        'reload! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.store
"#;

  let ir = compile_and_lower_snapshot(
    snapshot_text,
    "demo.store",
    &["Coord", "*store", "*history", "make-entry", "exercise!", "main!", "reload!"],
  );
  let audit = audit_static_core_ir(&ir);
  assert!(
    audit.is_clean_static_core(),
    "expected clean static-core IR for defref/watches/tuples/buffers/collections, got: {audit:?}"
  );
  let lint = crate::typed_ir_lint::verify_typed_program(&ir);
  assert!(lint.is_ok(), "expected Core Lint to pass cleanly, got: {lint:?}");

  let module = &ir.modules["demo.store"];
  let TypedDefKind::Function(make_entry_fn) = &module.defs["make-entry"].kind else {
    panic!("expected Function for make-entry");
  };
  assert!(
    make_entry_fn
      .body
      .iter()
      .any(|e| matches!(e.kind, TypedExprKind::TupleLiteral { .. })),
    "expected TupleLiteral in make-entry"
  );
}

#[test]
fn function_composition_preserves_lexical_type_variables() {
  let identity = |name: &str, polymorphic: bool| {
    let variable: Arc<str> = Arc::from(name);
    let ty = Arc::new(CalcitTypeAnnotation::TypeVar(variable.clone()));
    CalcitFnTypeAnnotation {
      open_reason: Default::default(),
      cases: Default::default(),
      guard: None,
      runtime_arity: None,
      generics: Arc::new(if polymorphic { vec![variable] } else { vec![] }),
      where_bounds: Arc::new(vec![]),
      arg_types: vec![ty.clone()],
      return_type: ty,
      fn_kind: crate::calcit::SchemaKind::Fn,
      rest_type: None,
      features: Arc::new(HashSet::new()),
    }
  };
  let rigid = identity("T", false);
  let poly = identity("U", true);
  let joined = compose_fn_map_signature(&rigid, &poly).resolve_to_fn().unwrap();
  assert_eq!(joined.arg_types, rigid.arg_types);
  assert_eq!(joined.return_type, rigid.return_type);
  assert!(joined.generics.is_empty());
  let polymorphic = compose_fn_map_signature(&identity("V", true), &poly).resolve_to_fn().unwrap();
  assert_eq!(polymorphic.arg_types, poly.arg_types);
  assert_eq!(polymorphic.return_type, poly.return_type);
  assert_eq!(polymorphic.generics, poly.generics);
}

#[test]
fn coderabbit_pr3290_lowering_regressions() {
  let _guard = program::lock_program_test_state();
  let snapshot_text = r#"{} (:package |demo-cr3290)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.cr3290/main!) (:mode :native) (:reload-fn 'demo.cr3290/reload!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.cr3290
    %{} 'FileEntry
      :defs $ {}
        'Point $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Point (:x Number)
          :examples $ []
          :schema $ quote StructDef
        'Wrapper $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum Wrapper (:pts (List Point))
          :examples $ []
          :schema $ quote EnumDef
        'GenWrapper $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum GenWrapper (:generics T) (:point Point) (:other T)
          :examples $ []
          :schema $ quote EnumDef
        'WireRec $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct WireRec (:id Number)
          :examples $ []
          :schema $ quote StructDef
        'pick-second $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn pick-second (a b) b
          :examples $ []
          :schema $ quote $ Fn A B (-> B) (:generics A B)
        'make-id $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn make-id () (fn (x) x)
          :examples $ []
          :schema $ quote Dynamic
        'spread-unproved $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn spread-unproved (xs) (pick-second & xs)
          :examples $ []
          :schema $ quote $ Fn (List Number) (-> Dynamic) (:open :reflect)
        'encode-wrapper $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn encode-wrapper (w) (encode-map-as w Wrapper)
          :examples $ []
          :schema $ quote $ Fn Wrapper (-> Dynamic) (:open :decode)
        'encode-gen-wrapper $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn encode-gen-wrapper (w) (encode-map-as w (GenWrapper Number))
          :examples $ []
          :schema $ quote $ Fn (GenWrapper Number) (-> Dynamic) (:open :decode)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'reload! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.cr3290
"#;

  let ir = compile_and_lower_snapshot(
    snapshot_text,
    "demo.cr3290",
    &[
      "Point",
      "Wrapper",
      "GenWrapper",
      "WireRec",
      "pick-second",
      "make-id",
      "spread-unproved",
      "encode-wrapper",
      "encode-gen-wrapper",
      "main!",
      "reload!",
    ],
  );
  let module = &ir.modules["demo.cr3290"];

  // 1. Escaping `(fn (x) x)` must not publish `Fn(Unit) -> Unit`.
  let TypedDefKind::Function(make_id_fn) = &module.defs["make-id"].kind else {
    panic!("expected Function for make-id");
  };
  let TypedExprKind::Lambda(id_lambda) = &make_id_fn.body[0].kind else {
    panic!("expected Lambda in make-id");
  };
  assert!(
    !matches!(id_lambda.params[0].ty.as_ref(), CalcitTypeAnnotation::Unit),
    "escaping identity lambda parameter must not be Unit: {:?}",
    id_lambda.params[0].ty
  );
  assert!(
    !matches!(id_lambda.return_ty.as_ref(), CalcitTypeAnnotation::Unit),
    "escaping identity lambda return must not be Unit: {:?}",
    id_lambda.return_ty
  );

  // 2. `&call-spread` with unproved fixed arity must stay Dynamic rather than Never.
  let TypedDefKind::Function(spread_fn) = &module.defs["spread-unproved"].kind else {
    panic!("expected Function for spread-unproved");
  };
  assert!(
    matches!(spread_fn.body[0].ty.as_ref(), CalcitTypeAnnotation::Dynamic),
    "expected Dynamic for unproved fixed-arity spread call, got: {:?}",
    spread_fn.body[0].ty
  );

  // 3. `encode-map-as` on enum with `List<Point>` payload must not retain stale `Enum(Wrapper, [])`.
  let TypedDefKind::Function(enc_fn) = &module.defs["encode-wrapper"].kind else {
    panic!("expected Function for encode-wrapper");
  };
  assert!(
    !matches!(enc_fn.body[0].ty.as_ref(), CalcitTypeAnnotation::Enum(_, _)),
    "transformed enum payload List<Point> must not retain nominal Enum(Wrapper): {:?}",
    enc_fn.body[0].ty
  );

  // 5. Generic enum `GenWrapper<Number>` with fixed transformed `:point Point` payload must NOT retain `Enum(GenWrapper, [Number])`.
  let TypedDefKind::Function(enc_gen_fn) = &module.defs["encode-gen-wrapper"].kind else {
    panic!("expected Function for encode-gen-wrapper");
  };
  assert!(
    !matches!(enc_gen_fn.body[0].ty.as_ref(), CalcitTypeAnnotation::Enum(_, _)),
    "generic enum with fixed transformed struct payload must not retain nominal Enum(GenWrapper, ...): {:?}",
    enc_gen_fn.body[0].ty
  );

  // 7. 32 nested eligible single-use `let` callables ending in `Dynamic` must complete in bounded linear time (not 2^32).
  let mut nested = Calcit::Local(CalcitLocal {
    idx: 999,
    sym: Arc::from("dyn_tail"),
    info: Arc::new(crate::calcit::CalcitSymbolInfo {
      at_ns: Arc::from("demo.cr3290"),
      at_def: Arc::from("deep"),
    }),
    location: None,
    type_info: DYNAMIC_TYPE.clone(),
  });
  for depth in (0..32u16).rev() {
    let f_sym: Arc<str> = Arc::from(format!("f_{depth}"));
    let x_sym: Arc<str> = Arc::from(format!("x_{depth}"));
    let f_local = Calcit::Local(CalcitLocal {
      idx: 100 + depth,
      sym: f_sym,
      info: Arc::new(crate::calcit::CalcitSymbolInfo {
        at_ns: Arc::from("demo.cr3290"),
        at_def: Arc::from("deep"),
      }),
      location: None,
      type_info: DYNAMIC_TYPE.clone(),
    });
    let x_local = Calcit::Local(CalcitLocal {
      idx: 200 + depth,
      sym: x_sym.clone(),
      info: Arc::new(crate::calcit::CalcitSymbolInfo {
        at_ns: Arc::from("demo.cr3290"),
        at_def: Arc::from("deep"),
      }),
      location: None,
      type_info: DYNAMIC_TYPE.clone(),
    });
    let fn_form = Calcit::from(vec![
      Calcit::Syntax(CalcitSyntax::Defn, Arc::from("demo.cr3290")),
      Calcit::Symbol {
        sym: x_sym,
        info: Arc::new(crate::calcit::CalcitSymbolInfo {
          at_ns: Arc::from("demo.cr3290"),
          at_def: Arc::from("deep"),
        }),
        location: None,
      },
      Calcit::from(vec![x_local.clone()]),
      x_local,
    ]);
    let call_form = Calcit::from(vec![f_local.clone(), Calcit::Number(depth as f64)]);
    nested = Calcit::from(vec![
      Calcit::Syntax(CalcitSyntax::CoreLet, Arc::from("demo.cr3290")),
      Calcit::from(vec![f_local, fn_form]),
      call_form,
      nested,
    ]);
  }
  let start = std::time::Instant::now();
  let _guard_ns = LoweringNsGuard::enter(&Arc::from("demo.cr3290"));
  let empty_compiled = program::CompiledProgram::default();
  let mut scope = HashMap::new();
  let lowered_deep = lower_expr(&nested, &mut scope, &empty_compiled);
  assert!(
    matches!(lowered_deep.ty.as_ref(), CalcitTypeAnnotation::Dynamic),
    "expected Dynamic tail type"
  );
  assert!(
    start.elapsed() < std::time::Duration::from_secs(2),
    "32 nested rejected speculative lets took {:?} (expected bounded non-exponential time)",
    start.elapsed()
  );

  // 9. 25-level shared `DataShapeGraph` DAG (`S0..S25`) must memoize acyclic nodes instead of traversing 2^25 times.
  let mut dag_nodes = vec![DataShapeNode::Number];
  for level in 1..=25usize {
    let prev = level - 1;
    let nom = Arc::new(CalcitStructDef {
      definition_ref: Some(Arc::from(format!("demo.cr3290/S{level}"))),
      name: EdnTag::from(format!("S{level}").as_str()),
      fields: Arc::new(vec![EdnTag::new("a"), EdnTag::new("b")]),
      declaration_fields: None,
      field_types: Arc::new(vec![Arc::new(CalcitTypeAnnotation::Number), Arc::new(CalcitTypeAnnotation::Number)]),
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      field_defaults: Arc::new(vec![]),
      impls: vec![],
    });
    dag_nodes.push(DataShapeNode::Struct {
      nominal: nom,
      nominal_path: Some((Arc::from("demo.cr3290"), Arc::from(format!("S{level}")))),
      type_args: Arc::from([]),
      fields: vec![(EdnTag::new("a"), prev), (EdnTag::new("b"), prev)],
    });
  }
  let dag_graph = DataShapeGraph::from_nodes(25, dag_nodes).expect("valid S25 DAG");
  let dag_start = std::time::Instant::now();
  let dag_ret = infer_encoded_map_return_type(&dag_graph);
  assert!(
    matches!(dag_ret.as_ref(), CalcitTypeAnnotation::Map(_, _)),
    "expected Map return type for S25 DAG, got: {dag_ret:?}"
  );
  assert!(
    dag_start.elapsed() < std::time::Duration::from_millis(500),
    "S25 shared shape DAG took {:?} (expected memoized O(N) time)",
    dag_start.elapsed()
  );

  // 10. Nested initializer previews must remain bounded whether the locals are used or unused.
  for used in [false, true] {
    let mut nested_init = Calcit::from(vec![
      Calcit::Syntax(CalcitSyntax::Defn, Arc::from("demo.cr3290")),
      Calcit::Symbol {
        sym: Arc::from("leaf_fn"),
        info: Arc::new(crate::calcit::CalcitSymbolInfo {
          at_ns: Arc::from("demo.cr3290"),
          at_def: Arc::from("deep_init"),
        }),
        location: None,
      },
      Calcit::from(vec![]),
      Calcit::Number(0.0),
    ]);
    for depth in (0..32u16).rev() {
      let g_local = Calcit::Local(CalcitLocal {
        idx: 300 + depth,
        sym: Arc::from(format!("unused_g_{depth}")),
        info: Arc::new(crate::calcit::CalcitSymbolInfo {
          at_ns: Arc::from("demo.cr3290"),
          at_def: Arc::from("deep_init"),
        }),
        location: None,
        type_info: DYNAMIC_TYPE.clone(),
      });
      let p_local = Calcit::Local(CalcitLocal {
        idx: 400 + depth,
        sym: Arc::from(format!("p_{depth}")),
        info: Arc::new(crate::calcit::CalcitSymbolInfo {
          at_ns: Arc::from("demo.cr3290"),
          at_def: Arc::from("deep_init"),
        }),
        location: None,
        type_info: DYNAMIC_TYPE.clone(),
      });
      let let_inside_lambda = Calcit::from(vec![
        Calcit::Syntax(CalcitSyntax::CoreLet, Arc::from("demo.cr3290")),
        Calcit::from(vec![g_local.clone(), nested_init]),
        if used { Calcit::from(vec![g_local]) } else { p_local.clone() },
      ]);
      nested_init = Calcit::from(vec![
        Calcit::Syntax(CalcitSyntax::Defn, Arc::from("demo.cr3290")),
        Calcit::Symbol {
          sym: Arc::from(format!("lam_{depth}")),
          info: Arc::new(crate::calcit::CalcitSymbolInfo {
            at_ns: Arc::from("demo.cr3290"),
            at_def: Arc::from("deep_init"),
          }),
          location: None,
        },
        Calcit::from(if used { vec![] } else { vec![p_local] }),
        let_inside_lambda,
      ]);
    }
    let outer_binding = Calcit::Local(CalcitLocal {
      idx: 500,
      sym: Arc::from("top"),
      info: Arc::new(crate::calcit::CalcitSymbolInfo {
        at_ns: Arc::from("demo.cr3290"),
        at_def: Arc::from("deep_init"),
      }),
      location: None,
      type_info: DYNAMIC_TYPE.clone(),
    });
    let outer_let = Calcit::from(vec![
      Calcit::Syntax(CalcitSyntax::CoreLet, Arc::from("demo.cr3290")),
      Calcit::from(vec![outer_binding.clone(), nested_init]),
      if used {
        Calcit::from(vec![outer_binding])
      } else {
        Calcit::Number(42.0)
      },
    ]);
    let _fresh_guard = LoweringNsGuard::enter(&Arc::from("demo.cr3290.unused"));
    let init_start = std::time::Instant::now();
    let mut init_scope = HashMap::new();
    let _ = lower_expr(&outer_let, &mut init_scope, &empty_compiled);
    assert!(
      init_start.elapsed() < std::time::Duration::from_secs(2),
      "32 nested initializer lets (used={used}) took {:?}",
      init_start.elapsed()
    );
  }

  // 11. Shared `DataShapeGraph` DAG with nested `Tuple([S(i+1), S(i+1)])` fields must check `is_dynamic_expr_type` in O(N).
  let mut tuple_dag_nodes = Vec::new();
  for i in 0..25usize {
    let child_struct = 2 * i + 2;
    let tup_node = 2 * i + 1;
    let s_def = Arc::new(CalcitStructDef {
      definition_ref: Some(Arc::from(format!("demo.cr3290/TupDagS{i}"))),
      name: EdnTag::from(format!("TupDagS{i}").as_str()),
      fields: Arc::new(vec![EdnTag::new("pair")]),
      declaration_fields: None,
      field_types: Arc::new(vec![DYNAMIC_TYPE.clone()]),
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      field_defaults: Arc::new(vec![]),
      impls: vec![],
    });
    tuple_dag_nodes.push(DataShapeNode::Struct {
      nominal: s_def,
      nominal_path: Some((Arc::from("demo.cr3290"), Arc::from(format!("TupDagS{i}")))),
      type_args: Arc::from([]),
      fields: vec![(EdnTag::new("pair"), tup_node)],
    });
    tuple_dag_nodes.push(DataShapeNode::Tuple(vec![child_struct, child_struct]));
  }
  let leaf_def = Arc::new(CalcitStructDef {
    definition_ref: Some(Arc::from("demo.cr3290/TupDagLeaf")),
    name: EdnTag::new("TupDagLeaf"),
    fields: Arc::new(vec![EdnTag::new("n")]),
    declaration_fields: None,
    field_types: Arc::new(vec![Arc::new(CalcitTypeAnnotation::Number)]),
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    field_defaults: Arc::new(vec![]),
    impls: vec![],
  });
  let num_leaf_idx = tuple_dag_nodes.len() + 1;
  tuple_dag_nodes.push(DataShapeNode::Struct {
    nominal: leaf_def,
    nominal_path: Some((Arc::from("demo.cr3290"), Arc::from("TupDagLeaf"))),
    type_args: Arc::from([]),
    fields: vec![(EdnTag::new("n"), num_leaf_idx)],
  });
  tuple_dag_nodes.push(DataShapeNode::Number);
  let tuple_dag_graph = DataShapeGraph::from_nodes(0, tuple_dag_nodes).expect("valid TupDagS25 DAG");
  let tuple_dag_start = std::time::Instant::now();
  let tuple_dag_ty = infer_encoded_map_return_type(&tuple_dag_graph);
  assert!(
    tuple_dag_start.elapsed() < std::time::Duration::from_secs(1),
    "25-level shared Tuple DataShapeGraph DAG took {:?}",
    tuple_dag_start.elapsed()
  );
  assert!(!is_dynamic_expr_type(&tuple_dag_ty));

  // 12. Lexical `f: Fn('T) -> 'T` composed with generic `identity: Fn<'T>('T) -> 'T` must NOT generalize enclosing `'T`.
  let _gen_guard = LoweringGenericsGuard::enter(&[Arc::from("T")]);
  let lex_f_ty = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
    open_reason: Default::default(),
    cases: Default::default(),
    guard: None,
    runtime_arity: None,
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    arg_types: vec![Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")))],
    return_type: Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T"))),
    fn_kind: crate::calcit::SchemaKind::Fn,
    rest_type: None,
    features: Arc::new(HashSet::new()),
  })));
  let id_sig = CalcitFnTypeAnnotation {
    open_reason: Default::default(),
    cases: Default::default(),
    guard: None,
    runtime_arity: None,
    generics: Arc::new(vec![Arc::from("T")]),
    where_bounds: Arc::new(vec![]),
    arg_types: vec![Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")))],
    return_type: Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T"))),
    fn_kind: crate::calcit::SchemaKind::Fn,
    rest_type: None,
    features: Arc::new(HashSet::new()),
  };
  let raw_lex_f = Calcit::Local(CalcitLocal {
    idx: 11,
    sym: Arc::from("f"),
    info: Arc::new(crate::calcit::CalcitSymbolInfo {
      at_ns: Arc::from("demo.cr3290"),
      at_def: Arc::from("comp"),
    }),
    location: None,
    type_info: lex_f_ty.clone(),
  });
  let mut f_expr = TypedExpr {
    ty: lex_f_ty.clone(),
    kind: TypedExprKind::Local {
      sym: Arc::from("f"),
      idx: 11,
    },
    location: None,
  };
  let mut comp_scope = HashMap::new();
  comp_scope.insert((Arc::from("f"), 11), lex_f_ty);
  specialize_fn_map_left_callback(&raw_lex_f, &mut f_expr, &id_sig, None, &mut comp_scope, &empty_compiled);
  let CalcitTypeAnnotation::Fn(after_f_sig) = f_expr.ty.as_ref() else {
    panic!("expected Fn type for lexical f");
  };
  assert!(
    after_f_sig.generics.is_empty(),
    "enclosing rigid `'T` on lexical `f` must not be quantified by right-hand `identity`: {:?}",
    after_f_sig.generics
  );
}

#[test]
fn try_coerce_map_literal_to_union_rejects_mismatched_nested_list_elements() {
  let list_num = Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Number)));
  let map_member = Arc::new(CalcitTypeAnnotation::Map(Arc::new(CalcitTypeAnnotation::Tag), list_num));
  let union_def = Arc::new(crate::calcit::CalcitUnionDef::new(
    EdnTag::new("Payload"),
    vec![branch_join_member_to_calcit(&map_member), Calcit::tag("string")],
  ));
  let union_ty = Arc::new(CalcitTypeAnnotation::Union(union_def));

  let bad_inner_list = TypedExpr {
    ty: Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::String))),
    kind: TypedExprKind::ListLiteral {
      elem_ty: Arc::new(CalcitTypeAnnotation::String),
      elements: vec![TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::String),
        kind: TypedExprKind::Literal(TypedLiteral::Str(Arc::from("x"))),
        location: None,
      }],
    },
    location: None,
  };
  let mut bad_map = TypedExpr {
    ty: Arc::new(CalcitTypeAnnotation::Map(
      Arc::new(CalcitTypeAnnotation::Tag),
      Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::String))),
    )),
    kind: TypedExprKind::MapLiteral {
      key_ty: Arc::new(CalcitTypeAnnotation::Tag),
      val_ty: Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::String))),
      entries: vec![(
        TypedExpr {
          ty: Arc::new(CalcitTypeAnnotation::Tag),
          kind: TypedExprKind::Literal(TypedLiteral::Tag(EdnTag::new("items"))),
          location: None,
        },
        bad_inner_list,
      )],
    },
    location: None,
  };
  try_coerce_map_literal_to_union(&mut bad_map, &union_ty);
  assert_eq!(
    bad_map.ty,
    Arc::new(CalcitTypeAnnotation::Map(
      Arc::new(CalcitTypeAnnotation::Tag),
      Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::String))),
    )),
    "unsound inner string list must not be coerced to Map Tag (List Number)"
  );

  let empty_inner_list = TypedExpr {
    ty: Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Never))),
    kind: TypedExprKind::ListLiteral {
      elem_ty: Arc::new(CalcitTypeAnnotation::Never),
      elements: vec![],
    },
    location: None,
  };
  let mut valid_map = TypedExpr {
    ty: Arc::new(CalcitTypeAnnotation::Map(
      Arc::new(CalcitTypeAnnotation::Tag),
      Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Never))),
    )),
    kind: TypedExprKind::MapLiteral {
      key_ty: Arc::new(CalcitTypeAnnotation::Tag),
      val_ty: Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Never))),
      entries: vec![(
        TypedExpr {
          ty: Arc::new(CalcitTypeAnnotation::Tag),
          kind: TypedExprKind::Literal(TypedLiteral::Tag(EdnTag::new("items"))),
          location: None,
        },
        empty_inner_list,
      )],
    },
    location: None,
  };
  try_coerce_map_literal_to_union(&mut valid_map, &union_ty);
  assert_eq!(valid_map.ty, map_member);
}

#[test]
fn infer_map_val_type_preserves_struct_def_entries_via_family_marker() {
  let struct_def = Arc::new(CalcitStructDef::from_fields(EdnTag::new("Widget"), vec![]).with_definition_ref("demo", "Widget"));
  let entries = vec![
    (
      TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::Tag),
        kind: TypedExprKind::Literal(TypedLiteral::Tag(EdnTag::new("type"))),
        location: None,
      },
      TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::StructDef(struct_def.clone())),
        kind: TypedExprKind::TypeValue(TypedTypeValue::StructDef(struct_def)),
        location: None,
      },
    ),
    (
      TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::Tag),
        kind: TypedExprKind::Literal(TypedLiteral::Tag(EdnTag::new("id"))),
        location: None,
      },
      TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::Number),
        kind: TypedExprKind::Literal(TypedLiteral::Number(1.0)),
        location: None,
      },
    ),
  ];
  let inferred = infer_map_val_type(&entries, &Arc::new(CalcitTypeAnnotation::Tag));
  let CalcitTypeAnnotation::Union(u) = inferred.as_ref() else {
    panic!("expected BranchJoin union, got {inferred:?}");
  };
  let members = u.members();
  assert!(
    entries[0].1.ty.as_ref().is_proven_for(members[0].as_ref()),
    "StructDef entry must remain proven for reparsed union member {members:?}"
  );
}

#[test]
fn lookup_trait_method_return_type_binds_receiver_payload_before_empty_list_fallback() {
  let opt_param = Arc::new(CalcitTypeAnnotation::TypeRef(
    Arc::from("calcit.core/Option"),
    Arc::new(vec![Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")))]),
  ));
  let fn_sig = CalcitFnTypeAnnotation {
    generics: Arc::new(vec![Arc::from("T")]),
    arg_types: vec![opt_param, Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")))],
    return_type: Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T"))),
    fn_kind: crate::calcit::SchemaKind::Fn,
    rest_type: None,
    where_bounds: Arc::new(vec![]),
    open_reason: Default::default(),
    guard: None,
    runtime_arity: None,
    cases: Default::default(),
    features: Arc::new(HashSet::new()),
  };
  let trait_def = CalcitTrait::new(
    EdnTag::new("OptionOps"),
    vec![EdnTag::new("unwrap-or")],
    vec![Arc::new(CalcitTypeAnnotation::Fn(Arc::new(fn_sig)))],
  )
  .with_definition_ref("calcit.core", "OptionOps");

  let list_num = Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Number)));
  let recv_ty = Arc::new(CalcitTypeAnnotation::TypeRef(
    Arc::from("calcit.core/Option"),
    Arc::new(vec![list_num.clone()]),
  ));
  let empty_list_arg = TypedExpr {
    ty: Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Never))),
    kind: TypedExprKind::ListLiteral {
      elem_ty: Arc::new(CalcitTypeAnnotation::Never),
      elements: vec![],
    },
    location: None,
  };
  let ret = lookup_trait_method_return_type_with_args(&trait_def, "unwrap-or", &recv_ty, &[empty_list_arg])
    .expect("inferred unwrap-or return type");
  assert_eq!(ret, list_num);

  let none_recv_ty = Arc::new(CalcitTypeAnnotation::TypeRef(
    Arc::from("calcit.core/Option"),
    Arc::new(vec![Arc::new(CalcitTypeAnnotation::Never)]),
  ));
  let fallback_num_arg = TypedExpr {
    ty: Arc::new(CalcitTypeAnnotation::Number),
    kind: TypedExprKind::Literal(TypedLiteral::Number(1.0)),
    location: None,
  };
  let none_ret = lookup_trait_method_return_type_with_args(&trait_def, "unwrap-or", &none_recv_ty, &[fallback_num_arg])
    .expect("inferred unwrap-or return type from fallback arg");
  assert_eq!(none_ret, Arc::new(CalcitTypeAnnotation::Number));
}

#[test]
fn branch_join_preserves_named_union_member_alternatives() {
  let map_member = Arc::new(CalcitTypeAnnotation::Map(
    Arc::new(CalcitTypeAnnotation::Tag),
    Arc::new(CalcitTypeAnnotation::Number),
  ));
  let named_union = Arc::new(
    crate::calcit::CalcitUnionDef::new(
      EdnTag::new("Payload"),
      vec![branch_join_member_to_calcit(&map_member), Calcit::tag("string")],
    )
    .with_definition_ref("demo", "Payload"),
  );
  let named_union_ty = Arc::new(CalcitTypeAnnotation::Union(named_union));
  let handler_ty = Arc::new(CalcitTypeAnnotation::Number);

  let mut join_forms = Vec::new();
  extend_branch_join_member_forms(&named_union_ty, &mut join_forms);
  extend_branch_join_member_forms(&handler_ty, &mut join_forms);
  let joined_union = crate::calcit::CalcitUnionDef::new(EdnTag::new("BranchJoin"), join_forms);
  let members = joined_union.members();
  assert_eq!(members.len(), 3);
  assert!(members.iter().any(|m| map_member.as_ref().is_proven_for(m.as_ref())));
  assert!(members.iter().any(|m| CalcitTypeAnnotation::String.is_proven_for(m.as_ref())));
  assert!(members.iter().any(|m| CalcitTypeAnnotation::Number.is_proven_for(m.as_ref())));

  let nested_form = branch_join_member_to_calcit(&named_union_ty);
  let reparsed_nested = CalcitTypeAnnotation::parse_type_annotation_form_with_generics(&nested_form, &[]);
  assert_eq!(
    reparsed_nested,
    Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("demo/Payload"), Arc::new(vec![])))
  );
}

#[test]
fn statement_position_coerces_heterogeneous_branches_but_tail_unit_keeps_mismatch() {
  let make_heterogeneous_if = || TypedExpr {
    ty: DYNAMIC_TYPE.clone(),
    kind: TypedExprKind::If {
      cond: Box::new(TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::Bool),
        kind: TypedExprKind::Literal(TypedLiteral::Bool(true)),
        location: None,
      }),
      then_branch: Box::new(TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::Number),
        kind: TypedExprKind::Literal(TypedLiteral::Number(1.0)),
        location: None,
      }),
      else_branch: Box::new(TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::String),
        kind: TypedExprKind::Literal(TypedLiteral::Str(Arc::from("hi"))),
        location: None,
      }),
    },
    location: None,
  };

  // Non-tail statement-position heterogeneous `if` in a body sequence coerces to `Unit`.
  let mut stmts = vec![
    make_heterogeneous_if(),
    TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::Number),
      kind: TypedExprKind::Literal(TypedLiteral::Number(42.0)),
      location: None,
    },
  ];
  coerce_non_tail_statements_to_unit(&mut stmts);
  assert_eq!(stmts[0].ty.as_ref(), &CalcitTypeAnnotation::Unit);
  if let TypedExprKind::If {
    then_branch, else_branch, ..
  } = &stmts[0].kind
  {
    assert_eq!(then_branch.ty.as_ref(), &CalcitTypeAnnotation::Unit);
    assert_eq!(else_branch.ty.as_ref(), &CalcitTypeAnnotation::Unit);
  } else {
    panic!("expected coerced If statement");
  }

  // Nested discarded `If` whose children both coerce from identical non-Unit types to `Unit`
  // must refresh the enclosing `If` type to `Unit`.
  let make_wrapped_list_if = || TypedExpr {
    ty: Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Number))),
    kind: TypedExprKind::If {
      cond: Box::new(TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::Bool),
        kind: TypedExprKind::Literal(TypedLiteral::Bool(true)),
        location: None,
      }),
      then_branch: Box::new(TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::Number),
        kind: TypedExprKind::Literal(TypedLiteral::Number(1.0)),
        location: None,
      }),
      else_branch: Box::new(TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::String),
        kind: TypedExprKind::Literal(TypedLiteral::Str(Arc::from("x"))),
        location: None,
      }),
    },
    location: None,
  };
  let mut nested_stmts = vec![
    TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Number))),
      kind: TypedExprKind::If {
        cond: Box::new(TypedExpr {
          ty: Arc::new(CalcitTypeAnnotation::Bool),
          kind: TypedExprKind::Literal(TypedLiteral::Bool(false)),
          location: None,
        }),
        then_branch: Box::new(make_wrapped_list_if()),
        else_branch: Box::new(make_wrapped_list_if()),
      },
      location: None,
    },
    TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::Number),
      kind: TypedExprKind::Literal(TypedLiteral::Number(9.0)),
      location: None,
    },
  ];
  coerce_non_tail_statements_to_unit(&mut nested_stmts);
  assert_eq!(nested_stmts[0].ty.as_ref(), &CalcitTypeAnnotation::Unit);

  // Tail-position heterogeneous `if` expected to return `Unit` must NOT be silently coerced to `Unit`.
  let mut tail_if = make_heterogeneous_if();
  coerce_expr_to_expected_type(&mut tail_if, &Arc::new(CalcitTypeAnnotation::Unit));
  assert!(
    matches!(tail_if.ty.as_ref(), CalcitTypeAnnotation::Dynamic),
    "tail-position heterogeneous `if` must remain uncoerced so CoreLint rejects it, got {:?}",
    tail_if.ty
  );

  // Specialized `map` callback with a non-tail discarded heterogeneous `if` must coerce cleanly and pass CoreLint.
  let cb_snapshot = r#"{} (:package |cb-stmt-coerce)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.main/main!) (:mode :native) (:reload-fn 'demo.main/main!) (:target :wasm)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.main
    %{} 'FileEntry
      :defs $ {}
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                xs $ assert-type ([] 1 2 3) (List Number)
              map xs $ fn (n)
                if (> n 1) 10 |s
                &+ n 1
          :examples $ []
          :schema $ quote $ Fn (-> (List Number))
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.main
"#;
  let _guard = crate::program::lock_program_test_state();
  let edn = cirru_edn::parse(cb_snapshot).expect("parse callback snapshot");
  let mut snap = crate::snapshot::load_snapshot_data(&edn, "calcit.cirru").expect("load callback snapshot");
  let core = crate::load_core_snapshot().expect("load core snapshot");
  for (core_ns, file) in core.files {
    snap.files.entry(core_ns).or_insert(file);
  }
  let prev = crate::program::PROGRAM_CODE_DATA.read().expect("read program").clone();
  {
    let mut prgm = crate::program::PROGRAM_CODE_DATA.write().expect("write program");
    *prgm = crate::program::extract_program_data(&snap).expect("extract program");
  }
  let warnings = std::cell::RefCell::new(vec![]);
  let call_stack = crate::call_stack::CallStackList::default();
  let res = {
    crate::runner::preprocess::ensure_ns_def_compiled("demo.main", "main!", &warnings, &call_stack).expect("compile main!");
    let compiled = crate::program::clone_compiled_program_snapshot().expect("clone compiled");
    let ns_set = HashSet::from(["demo.main".to_owned()]);
    let typed = lower_compiled_program(&compiled, Some(&ns_set)).expect("lower typed");
    crate::typed_ir_lint::verify_typed_program(&typed)
  };
  *crate::program::PROGRAM_CODE_DATA.write().expect("restore program") = prev;
  let lint_report = res.expect("specialized map callback with discarded heterogeneous if must verify cleanly");
  assert!(lint_report.functions_checked >= 1);
}

#[test]
fn lowers_try_js_sync_and_async_with_result_type() {
  let snapshot = r#"{} (:package |try-js-typed-ir)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.main/main!) (:mode :js) (:reload-fn 'demo.main/main!) (:target :node)
      :feature-policy $ {} (:dynamic :error) (:js-ffi :error)
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.main
    %{} 'FileEntry
      :defs $ {}
        'make-promise $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn make-promise ()
            unsafe-coerce (calcit.js/&raw-code "|Promise.resolve(7)") JsObject
          :examples $ []
          :ffi $ {} (:target :node)
            :js $ {} (:inline "|() => Promise.resolve(7)")
          :schema $ quote $ Fn (-> JsObject) (:features :js-ffi)
        'sync-read $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn sync-read ()
            try-js 42
          :examples $ []
          :schema $ quote $ Fn (-> (Result Number String)) (:features :js-ffi)
        'async-read $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn async-read ()
            try-js
              calcit.js/js-await $ make-promise
          :examples $ []
          :schema $ quote $ Fn (-> (Result JsObject String)) (:async) (:features :js-ffi)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                _ sync-read
                _ async-read
              , &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.main
"#;
  let _guard = crate::program::lock_program_test_state();
  let edn = cirru_edn::parse(snapshot).expect("parse try-js snapshot");
  let mut snap = crate::snapshot::load_snapshot_data(&edn, "calcit.cirru").expect("load try-js snapshot");
  let core = crate::load_core_snapshot().expect("load core snapshot");
  for (core_ns, file) in core.files {
    snap.files.entry(core_ns).or_insert(file);
  }
  let prev = crate::program::PROGRAM_CODE_DATA.read().expect("read program").clone();
  {
    let mut prgm = crate::program::PROGRAM_CODE_DATA.write().expect("write program");
    *prgm = crate::program::extract_program_data(&snap).expect("extract program");
  }
  let warnings = std::cell::RefCell::new(vec![]);
  let call_stack = crate::call_stack::CallStackList::default();
  let typed_result = (|| -> Result<TypedProgram, String> {
    crate::runner::preprocess::ensure_ns_def_compiled("demo.main", "main!", &warnings, &call_stack).map_err(|err| err.msg)?;
    let compiled = crate::program::clone_compiled_program_snapshot().expect("clone compiled");
    let ns_set = HashSet::from(["demo.main".to_owned()]);
    lower_compiled_program(&compiled, Some(&ns_set))
  })();
  *crate::program::PROGRAM_CODE_DATA.write().expect("restore program") = prev;

  let typed = typed_result.expect("lower try-js typed program");
  let demo = typed.modules.get("demo.main").expect("demo.main module");
  let sync_def = demo.defs.get("sync-read").expect("sync-read def");
  let TypedDefKind::Function(sync_fn) = &sync_def.kind else {
    panic!("expected function def");
  };
  assert!(!sync_fn.is_async);
  assert!(matches!(
    &sync_fn.body[0].kind,
    TypedExprKind::JsHostBoundary(TypedJsHostOp::TryJs { is_async: false, .. })
  ));

  let async_def = demo.defs.get("async-read").expect("async-read def");
  let TypedDefKind::Function(async_fn) = &async_def.kind else {
    panic!("expected function def");
  };
  assert!(async_fn.is_async);
  assert!(matches!(
    &async_fn.body[0].kind,
    TypedExprKind::JsHostBoundary(TypedJsHostOp::TryJs { is_async: true, .. })
  ));

  let (_lint_report, js_errs) = crate::typed_ir_lint::lint_typed_program_for_js(&typed);
  assert!(
    js_errs.is_empty(),
    "JS target CoreLint must accept sync and async try-js, got: {js_errs:?}"
  );
}

#[test]
fn audit_and_validate_report_exact_coords_specific_labels_and_multiple_errors() {
  let snapshot = r#"{} (:package |diag-coords-unit)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.diag/main!) (:mode :js) (:reload-fn 'demo.diag/main!) (:target :node)
      :feature-policy $ {} (:io :error) (:js-ffi :error)
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'demo.diag $ %{} 'FileEntry
      :defs $ {}
        'multi-dyn $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn multi-dyn (flag text)
            let
                chosen $ if flag (js/JSON.stringify text) |fallback
                mixed $ &{} (if flag :a :b) (ref 1) :c :two
              if (<= (&map:count mixed) 2) &unit &unit
          :examples $ []
          :schema $ quote $ Fn Bool String (-> Unit) (:features :io :js-ffi)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            multi-dyn true |hello
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io :js-ffi)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.diag
"#;
  let _guard = crate::program::lock_program_test_state();
  let edn = cirru_edn::parse(snapshot).expect("parse diag snapshot");
  let mut snap = crate::snapshot::load_snapshot_data(&edn, "calcit.cirru").expect("load diag snapshot");
  let core = crate::load_core_snapshot().expect("load core snapshot");
  for (core_ns, file) in core.files {
    snap.files.entry(core_ns).or_insert(file);
  }
  let prev = crate::program::PROGRAM_CODE_DATA.read().expect("read program").clone();
  {
    let mut prgm = crate::program::PROGRAM_CODE_DATA.write().expect("write program");
    *prgm = crate::program::extract_program_data(&snap).expect("extract program");
  }
  let warnings = std::cell::RefCell::new(vec![]);
  let call_stack = crate::call_stack::CallStackList::default();
  let typed_result = (|| -> Result<TypedProgram, String> {
    crate::runner::preprocess::ensure_ns_def_compiled("demo.diag", "main!", &warnings, &call_stack).map_err(|err| err.msg)?;
    let compiled = crate::program::clone_compiled_program_snapshot().expect("clone compiled");
    let ns_set = HashSet::from(["demo.diag".to_owned()]);
    lower_compiled_program(&compiled, Some(&ns_set))
  })();
  *crate::program::PROGRAM_CODE_DATA.write().expect("restore program") = prev;

  let mut typed = typed_result.expect("lower diag typed program");
  let demo = typed.modules.get("demo.diag").expect("demo.diag module");
  let multi_def = demo.defs.get("multi-dyn").expect("multi-dyn def");

  let errs = audit_typed_def_for_js(multi_def, false).expect_err("multi-dyn must report dynamic errors");
  assert_eq!(
    errs.len(),
    3,
    "expected 3 distinct dynamic sites (without outer let wrapper): {errs:?}"
  );
  for err in &errs {
    assert!(err.contains(" @"), "expected @coord in audit error: {err}");
    assert!(!err.contains("[expr `dynamic`]"), "unexpected generic [expr `dynamic`] in: {err}");
    assert!(!err.contains("[let "), "unexpected outer let wrapper duplicate in: {err}");
  }
  assert!(
    errs.iter().any(|e| e.contains("if (then:")),
    "expected specific `if` label in errors: {errs:?}"
  );
  assert!(
    errs.iter().any(|e| e.contains("map (2 entries")),
    "expected specific `map` label in errors: {errs:?}"
  );

  // Inject an independent reachable CoreLint TypeMismatch on `main!` alongside `multi-dyn`
  // and verify `validate_reachable_typed_js_target` surfaces BOTH without short-circuiting.
  let mut injected_loc = crate::calcit::NodeLocation::new(Arc::from("demo.diag"), Arc::from("main!"), Arc::from(vec![3, 1]));
  let bad_call = TypedExpr {
    ty: Arc::new(CalcitTypeAnnotation::Number),
    kind: TypedExprKind::CallDirect {
      callee_ns: Arc::from("demo.diag"),
      callee_def: Arc::from("multi-dyn"),
      args: vec![
        TypedExpr::new(
          Arc::new(CalcitTypeAnnotation::Number),
          TypedExprKind::Literal(TypedLiteral::Number(1.0)),
        ),
        TypedExpr::new(
          Arc::new(CalcitTypeAnnotation::String),
          TypedExprKind::Literal(TypedLiteral::Str(Arc::from("hi"))),
        ),
      ],
    },
    location: Some(Arc::new(injected_loc.clone())),
  };
  let main_def = typed.modules.get_mut("demo.diag").unwrap().defs.get_mut("main!").unwrap();
  if let TypedDefKind::Function(ref mut f) = main_def.kind {
    f.body = vec![bad_call];
  }
  injected_loc.coord = Arc::from(vec![3, 1]);
  let combined_errs = validate_reachable_typed_js_target(&typed, &[("demo.diag", "main!")])
    .expect_err("must report both audit dynamic errors and independent CoreLint error");
  assert!(
    combined_errs.iter().any(|e| e.contains("demo.diag/multi-dyn") && e.contains(" @")),
    "missing dynamic audit error with coord: {combined_errs:?}"
  );
  assert!(
    combined_errs.iter().any(|e| e.contains("demo.diag/main! @3.1 [type-mismatch]")),
    "missing CoreLint TypeMismatch error with @3.1 coord in same pass: {combined_errs:?}"
  );
}

#[test]
fn extract_expr_location_falls_back_to_arguments_when_method_receiver_is_unlocated() {
  let call_node = Calcit::List(Arc::new(CalcitList::from(
    &[
      Calcit::Method(Arc::from("append"), crate::calcit::MethodKind::Invoke(DYNAMIC_TYPE.clone())),
      Calcit::Number(1.0),
      Calcit::Local(CalcitLocal {
        idx: 0,
        sym: Arc::from("x"),
        info: Arc::new(crate::calcit::CalcitSymbolInfo {
          at_ns: Arc::from("demo.loc"),
          at_def: Arc::from("f"),
        }),
        location: Some(Arc::new(vec![2, 1, 2])),
        type_info: Arc::new(CalcitTypeAnnotation::Number),
      }),
    ][..],
  )));
  let loc = extract_expr_location(&call_node).expect("should fall back to located argument at index 2");
  assert_eq!(loc.coord.as_ref(), &[2, 1]);
}

#[test]
fn audit_ignores_empty_coord_location_when_inheriting_nearest_ancestor() {
  let outer_loc = Arc::new(crate::calcit::NodeLocation::new(
    Arc::from("demo.empty"),
    Arc::from("f"),
    Arc::from(vec![1, 2]),
  ));
  let empty_loc = Arc::new(crate::calcit::NodeLocation::new(
    Arc::from("demo.empty"),
    Arc::from("f"),
    Arc::from(vec![]),
  ));
  let unlocated_dyn = TypedExpr {
    ty: DYNAMIC_TYPE.clone(),
    kind: TypedExprKind::Local {
      sym: Arc::from("raw"),
      idx: 0,
    },
    location: None,
  };
  let inner_do = TypedExpr {
    ty: DYNAMIC_TYPE.clone(),
    kind: TypedExprKind::Do(vec![unlocated_dyn]),
    location: Some(empty_loc),
  };
  let outer_do = TypedExpr {
    ty: DYNAMIC_TYPE.clone(),
    kind: TypedExprKind::Do(vec![inner_do]),
    location: Some(outer_loc),
  };
  let program = TypedProgram {
    modules: BTreeMap::from([(
      Arc::from("demo.empty"),
      TypedModule {
        namespace: Arc::from("demo.empty"),
        defs: BTreeMap::from([(
          Arc::from("f"),
          TypedDef {
            ns: Arc::from("demo.empty"),
            name: Arc::from("f"),
            effects: TypedEffects::default(),
            schema: Arc::new(CalcitTypeAnnotation::Fn(Arc::new(crate::calcit::CalcitFnTypeAnnotation {
              open_reason: Default::default(),
              cases: Default::default(),
              guard: None,
              runtime_arity: None,
              generics: Arc::new(vec![]),
              where_bounds: Arc::new(vec![]),
              arg_types: vec![Arc::new(CalcitTypeAnnotation::Number)],
              return_type: Arc::new(CalcitTypeAnnotation::Number),
              fn_kind: crate::calcit::SchemaKind::Fn,
              rest_type: None,
              features: Default::default(),
            }))),
            kind: TypedDefKind::Function(TypedFn {
              params: vec![TypedParam {
                sym: Arc::from("raw"),
                idx: 0,
                ty: Arc::new(CalcitTypeAnnotation::Number),
              }],
              rest_param: None,
              return_ty: Arc::new(CalcitTypeAnnotation::Number),
              is_async: false,
              export_kind: TypedExportKind::Normal,
              body: vec![outer_do],
            }),
          },
        )]),
      },
    )]),
    external_schemas: BTreeMap::new(),
  };

  let audit = audit_typed_js_target_ir(&program);
  assert!(
    audit.dynamic_expressions.iter().any(|s| s.contains(" (near @1.2) ")),
    "expected empty inner coord not to erase outer (near @1.2): {:?}",
    audit.dynamic_expressions
  );
  assert!(
    audit.dynamic_expressions.iter().all(|s| !s.contains("~@")),
    "audit diagnostics must not leak synthetic ~@ prefix: {:?}",
    audit.dynamic_expressions
  );
}

#[test]
fn validate_reachable_js_target_dedups_lambda_dynamic_leakage_while_keeping_type_mismatch() {
  let lambda_expr = TypedExpr {
    ty: Arc::new(CalcitTypeAnnotation::Fn(Arc::new(crate::calcit::CalcitFnTypeAnnotation {
      open_reason: Default::default(),
      cases: Default::default(),
      guard: None,
      runtime_arity: None,
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      arg_types: vec![Arc::new(CalcitTypeAnnotation::Number)],
      return_type: Arc::new(CalcitTypeAnnotation::Number),
      fn_kind: crate::calcit::SchemaKind::Fn,
      rest_type: None,
      features: Default::default(),
    }))),
    kind: TypedExprKind::Lambda(TypedFn {
      params: vec![TypedParam {
        sym: Arc::from("x"),
        idx: 0,
        ty: Arc::new(CalcitTypeAnnotation::Number),
      }],
      rest_param: None,
      return_ty: Arc::new(CalcitTypeAnnotation::Number),
      is_async: false,
      export_kind: TypedExportKind::Normal,
      body: vec![TypedExpr {
        ty: DYNAMIC_TYPE.clone(),
        kind: TypedExprKind::Literal(TypedLiteral::Str(Arc::from("wrong-and-dyn"))),
        location: Some(Arc::new(crate::calcit::NodeLocation::new(
          Arc::from("demo.dedup"),
          Arc::from("main!"),
          Arc::from(vec![2, 1]),
        ))),
      }],
    }),
    location: None,
  };
  let bad_ret_call = TypedExpr {
    ty: Arc::new(CalcitTypeAnnotation::String),
    kind: TypedExprKind::Literal(TypedLiteral::Str(Arc::from("not-a-number"))),
    location: Some(Arc::new(crate::calcit::NodeLocation::new(
      Arc::from("demo.dedup"),
      Arc::from("main!"),
      Arc::from(vec![3]),
    ))),
  };
  let fn_schema = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(crate::calcit::CalcitFnTypeAnnotation {
    open_reason: Default::default(),
    cases: Default::default(),
    guard: None,
    runtime_arity: None,
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    arg_types: vec![],
    return_type: Arc::new(CalcitTypeAnnotation::Number),
    fn_kind: crate::calcit::SchemaKind::Fn,
    rest_type: None,
    features: Default::default(),
  })));
  let program = TypedProgram {
    modules: BTreeMap::from([(
      Arc::from("demo.dedup"),
      TypedModule {
        namespace: Arc::from("demo.dedup"),
        defs: BTreeMap::from([(
          Arc::from("main!"),
          TypedDef {
            ns: Arc::from("demo.dedup"),
            name: Arc::from("main!"),
            effects: TypedEffects::default(),
            schema: fn_schema,
            kind: TypedDefKind::Function(TypedFn {
              params: vec![],
              rest_param: None,
              return_ty: Arc::new(CalcitTypeAnnotation::Number),
              is_async: false,
              export_kind: TypedExportKind::Normal,
              body: vec![lambda_expr, bad_ret_call],
            }),
          },
        )]),
      },
    )]),
    external_schemas: BTreeMap::new(),
  };

  let errs = validate_reachable_typed_js_target(&program, &[("demo.dedup", "main!")])
    .expect_err("must report audit error and independent TypeMismatch");
  assert!(
    errs
      .iter()
      .any(|e| e.contains("static-core audit rejected expression with Dynamic type")),
    "missing dynamic audit error: {errs:?}"
  );
  assert!(
    !errs.iter().any(|e| e.contains("[dynamic-leakage]")),
    "nested `<lambda>` dynamic-leakage duplicate should be suppressed: {errs:?}"
  );
  assert!(
    errs.iter().any(|e| e.contains("[type-mismatch]")),
    "independent TypeMismatch error must still be preserved: {errs:?}"
  );
}

#[test]
fn if_with_equal_map_branches_keeps_the_branch_type_under_a_declared_nested_union() {
  let _guard = program::lock_program_test_state();
  let snapshot_text = r#"{} (:package |demo-equal-branch)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.eq/main!) (:mode :native) (:reload-fn 'demo.eq/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.eq
    %{} 'FileEntry
      :defs $ {}
        'ReplyField $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defunion ReplyField Number String (Map String String)
          :examples $ []
          :schema $ quote UnionDef
        'Reply $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defunion Reply (Map Tag demo.eq/ReplyField) String
          :examples $ []
          :schema $ quote UnionDef
        'pick $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn pick (ok)
            if ok
              {} (:code 200) (:body |ok)
              {} (:code 200) (:body |ok)
          :examples $ []
          :schema $ quote $ Fn Bool (-> demo.eq/Reply)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () (pick true) &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.eq
"#;
  let ir = compile_and_lower_snapshot(snapshot_text, "demo.eq", &["ReplyField", "Reply", "pick", "main!"]);
  let TypedDefKind::Function(pick_fn) = &ir.modules["demo.eq"].defs["pick"].kind else {
    panic!("expected Function for pick");
  };
  let TypedExprKind::If {
    then_branch, else_branch, ..
  } = &pick_fn.body[0].kind
  else {
    panic!("expected If as the body of pick, got {:?}", pick_fn.body[0].kind);
  };
  assert_eq!(then_branch.ty, else_branch.ty, "the two literal branches synthesize the same type");
  assert_eq!(
    pick_fn.body[0].ty, then_branch.ty,
    "equal branches must keep their own type rather than being widened to the declared union"
  );
}

#[test]
fn bidirectional_hof_loop_and_union_narrowing_lower_to_closed_typed_ir() {
  let _guard = program::lock_program_test_state();
  let snapshot_text = r#"{} (:package |demo-bidir)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.bidir/main!) (:mode :native) (:reload-fn 'demo.bidir/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.bidir
    %{} 'FileEntry
      :defs $ {}
        'Cells $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defunion Cells String (List Number)
          :examples $ []
          :schema $ quote UnionDef
        'pipeline-map $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn pipeline-map ()
            -> ({} (:a 1) (:b 2) (:c 3))
              filter $ fn (pair) (> (nth pair 1) 1)
              map $ fn (pair) ([] (nth pair 0) (* (nth pair 1) 10))
              foldl 0 $ fn (acc pair) (+ acc (nth pair 1))
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'fold-empty-seeds $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn fold-empty-seeds ()
            let
                xs $ foldl ([] 1 2 3) ([]) (fn (acc x) (conj acc (* x 2)))
                mp $ foldl ([] :a :b) ({}) (fn (acc k) (assoc acc k 1))
                st $ foldl ([] 1 2) (#{}) (fn (acc x) (include acc x))
                opt $ foldl ([] 1 2) (Option :none) (fn (_acc x) (Option :some x))
              + (+ (count xs) (count mp)) (+ (count st) (match opt ((:some v) v) ((:none) 0)))
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'loop-empty-accumulators $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn loop-empty-accumulators ()
            let
                xs $ loop ((i 0) (acc ([])))
                  if (>= i 3) acc
                    let ((sum (foldl acc 0 (fn (s x) (+ s x)))))
                      recur (+ i 1) (conj acc (+ i sum))
                st $ loop ((i 0) (acc (#{})))
                  if (>= i 3) acc
                    recur (+ i 1) (include acc i)
                opt $ loop ((i 0) (found (Option :none)))
                  if (>= i 3) found
                    recur (+ i 1) (Option :some i)
              + (+ (count xs) (count st)) (match opt ((:some v) v) ((:none) 0))
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'union-scrutinee-narrowing $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn union-scrutinee-narrowing (x)
            match x
              (String) (count x)
              _ $ foldl x 0 (fn (a b) (+ a b))
          :examples $ []
          :schema $ quote $ Fn demo.bidir/Cells (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            pipeline-map
            fold-empty-seeds
            loop-empty-accumulators
            union-scrutinee-narrowing ([] 1 2 3)
            , &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.bidir
"#;
  let defs = [
    "Cells",
    "pipeline-map",
    "fold-empty-seeds",
    "loop-empty-accumulators",
    "union-scrutinee-narrowing",
    "main!",
  ];
  let ir = compile_and_lower_snapshot(snapshot_text, "demo.bidir", &defs);
  let audit = audit_static_core_ir(&ir);
  assert!(
    audit.dynamic_expressions.is_empty() && audit.opaque_expressions.is_empty(),
    "bidirectional HOF, loop empty-accumulator, and defunion narrowing defs must lower with zero Dynamic/Opaque issues, got dynamic={:?} opaque={:?}",
    audit.dynamic_expressions,
    audit.opaque_expressions
  );
}

#[test]
fn map_generic_tuple_pair_callback_infers_tuple_not_list_dynamic() {
  let _guard = program::lock_program_test_state();
  let snapshot_text = r#"{} (:package |demo-map-tuple)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.mt/main!) (:mode :js) (:reload-fn 'demo.mt/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.mt
    %{} 'FileEntry
      :defs $ {}
        'key->str $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn key->str (k) |k
          :examples $ []
          :schema $ quote $ Fn Key (-> String) (:generics Key)
        'consume-pairs $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn consume-pairs (xs) (count xs)
          :examples $ []
          :schema $ quote $ Fn (List Pair) (-> Number) (:generics Pair)
        'remap-pairs $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn remap-pairs (child-pairs)
            consume-pairs $ map child-pairs $ fn (pair)
              let[] (key child) pair $ [] (key->str key) child
          :examples $ []
          :schema $ quote $ Fn (List (Tuple Key Child)) (-> Number) (:generics Key Child)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            remap-pairs $ assert-type ([] ([] :a 1) ([] :b 2)) (List (Tuple Tag Number))
            , &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.mt
"#;
  let defs = ["key->str", "consume-pairs", "remap-pairs", "main!"];
  let ir = compile_and_lower_snapshot(snapshot_text, "demo.mt", &defs);
  let audit = audit_static_core_ir(&ir);
  assert!(
    audit.dynamic_expressions.is_empty() && audit.opaque_expressions.is_empty(),
    "generic tuple-pair map callback must infer Tuple<String, 'Child> without GeneratedFnHint List<Dynamic> downgrade, got dynamic={:?} opaque={:?}",
    audit.dynamic_expressions,
    audit.opaque_expressions
  );
}

#[test]
fn pads_omitted_trailing_option_args_in_direct_and_dynamic_calls() {
  let snapshot_text = r#"
{} (:about "|trailing option padding test") (:package |demo)
  :entries $ {}
    :default $ {} (:init-fn |demo.opt/main!) (:mode :native) (:reload-fn |demo.opt/main!) (:version |0.0.1) (:modules $ [])
  :files $ {}
    |demo.opt $ %{} 'FileEntry
      :defs $ {}
        'sum-opt $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn sum-opt (n acc)
            if (&<= n 0) (acc.unwrap-or 0)
              recur (dec n) (Some (&+ (acc.unwrap-or 0) n))
          :examples $ []
          :schema $ quote $ Fn Number (Option Number) (-> Number)
        'call-direct $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn call-direct ()
            sum-opt 3
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'call-alias $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn call-alias ()
            let
                f sum-opt
              f 3
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            &+ (call-direct) (call-alias)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.opt
"#;
  let defs = ["sum-opt", "call-direct", "call-alias", "main!"];
  let ir = compile_and_lower_snapshot(snapshot_text, "demo.opt", &defs);
  let module = ir.modules.get("demo.opt").expect("demo.opt module");
  let direct_def = module.defs.get("call-direct").expect("call-direct def");
  let TypedDefKind::Function(direct_fn) = &direct_def.kind else {
    panic!("expected Function for call-direct");
  };
  assert!(
      direct_fn.body.iter().any(|e| expr_contains(e, &|node| {
        matches!(
          &node.kind,
          TypedExprKind::CallDirect { callee_def, args, .. }
            if callee_def.as_ref() == "sum-opt"
              && args.len() == 2
              && matches!(&args[1].kind, TypedExprKind::EnumConstruct { variant, payloads, .. } if variant.ref_str() == "none" && payloads.is_empty())
        )
      })),
      "expected direct call `sum-opt 3` to be padded with explicit Option :none"
    );
  let alias_def = module.defs.get("call-alias").expect("call-alias def");
  let TypedDefKind::Function(alias_fn) = &alias_def.kind else {
    panic!("expected Function for call-alias");
  };
  assert!(
      alias_fn.body.iter().any(|e| expr_contains(e, &|node| {
        matches!(
          &node.kind,
          TypedExprKind::CallDynamic { args, .. }
            if args.len() == 2
              && matches!(&args[1].kind, TypedExprKind::EnumConstruct { variant, payloads, .. } if variant.ref_str() == "none" && payloads.is_empty())
        )
      })),
      "expected aliased call `f 3` to be padded with explicit Option :none"
    );
}

#[test]
fn dynamic_collection_procs_and_narrowed_filter_map_kv_preserve_types_without_never_collapse() {
  let snapshot_text = r#"
{} (:about "|dynamic collection proc and narrowed HOF regression test") (:package |demo)
  :entries $ {}
    :default $ {} (:init-fn |demo.dyn/main!) (:mode :native) (:reload-fn |demo.dyn/main!) (:version |0.0.1) (:modules $ [])
  :files $ {}
    |demo.dyn $ %{} 'FileEntry
      :defs $ {}
        'map-entries $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn map-entries (rules)
            let
                entries $ if (map? rules) (&map:to-list rules) (raise |expected-map)
              &list:count entries
          :examples $ []
          :schema $ quote $ Fn Dynamic (-> Number) (:open :decode)
        'struct-field-get $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn struct-field-get (state k)
            match (try-struct->map state)
              (:none) false
              (:some fields-map)
                match (&map:get fields-map k)
                  (:none) false
                  (:some _prev) true
          :examples $ []
          :schema $ quote $ Fn Dynamic Tag (-> Bool) (:open :decode)
        'check-open-collections $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn check-open-collections (v)
            if (set? v)
              every? (&set:to-list v)
                fn (item) (string? item)
              if (map? v)
                every? (&map:to-list v)
                  fn (pair)
                    if (list? pair)
                      &= (&list:count pair) 2
                      , false
                , false
          :examples $ []
          :schema $ quote $ Fn Dynamic (-> Bool) (:open :decode)
        'narrowed-filter-map-kv $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn narrowed-filter-map-kv (value)
            if (map? value)
              let
                  kept $ filter-map-kv value
                    fn (k v) (MapEntryDecision :keep k v)
                &map:count kept
              , 0
          :examples $ []
          :schema $ quote $ Fn Dynamic (-> Number) (:open :decode)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            do
              map-entries $ {} (:a 1)
              struct-field-get ({} (:a 1)) :a
              check-open-collections $ {} (:a |x)
              , &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.dyn
"#;
  let defs = [
    "map-entries",
    "struct-field-get",
    "check-open-collections",
    "narrowed-filter-map-kv",
    "main!",
  ];
  let ir = compile_and_lower_snapshot(snapshot_text, "demo.dyn", &defs);
  let (_report, errors) = crate::typed_ir_lint::lint_typed_program_for_js(&ir);
  assert!(
    errors.is_empty(),
    "Typed Core IR with dynamic collections and narrowed filter-map-kv must pass JS Core Lint, got: {errors:?}"
  );

  // Also verify empty collections still infer Never for generic procs while Dynamic stays Dynamic.
  let empty_map = TypedExpr {
    ty: Arc::new(CalcitTypeAnnotation::Map(
      Arc::new(CalcitTypeAnnotation::Never),
      Arc::new(CalcitTypeAnnotation::Never),
    )),
    kind: TypedExprKind::MapLiteral {
      key_ty: Arc::new(CalcitTypeAnnotation::Never),
      val_ty: Arc::new(CalcitTypeAnnotation::Never),
      entries: vec![],
    },
    location: None,
  };
  let dyn_map = TypedExpr {
    ty: Arc::new(CalcitTypeAnnotation::Map(DYNAMIC_TYPE.clone(), DYNAMIC_TYPE.clone())),
    kind: TypedExprKind::Local {
      sym: Arc::from("m"),
      idx: 0,
    },
    location: None,
  };
  assert_eq!(
    call_inference::infer_proc_return_type(crate::CalcitProc::NativeMapToList, std::slice::from_ref(&empty_map)),
    Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![
      Arc::new(CalcitTypeAnnotation::Never),
      Arc::new(CalcitTypeAnnotation::Never),
    ])))))
  );
  assert_eq!(
    call_inference::infer_proc_return_type(crate::CalcitProc::NativeMapToList, std::slice::from_ref(&dyn_map)),
    Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![
      DYNAMIC_TYPE.clone(),
      DYNAMIC_TYPE.clone()
    ])))))
  );
}

fn type_contains_any_type_slot(ty: &CalcitTypeAnnotation, depth: usize) -> bool {
  if depth > 64 {
    return false;
  }
  match ty {
    CalcitTypeAnnotation::TypeSlot(_) => true,
    CalcitTypeAnnotation::List(inner)
    | CalcitTypeAnnotation::Set(inner)
    | CalcitTypeAnnotation::Ref(inner, _)
    | CalcitTypeAnnotation::Variadic(inner)
    | CalcitTypeAnnotation::Nullable(inner) => type_contains_any_type_slot(inner, depth + 1),
    CalcitTypeAnnotation::Map(k, v) => type_contains_any_type_slot(k, depth + 1) || type_contains_any_type_slot(v, depth + 1),
    CalcitTypeAnnotation::Tuple(items) | CalcitTypeAnnotation::TypeRef(_, items) => {
      items.iter().any(|item| type_contains_any_type_slot(item, depth + 1))
    }
    CalcitTypeAnnotation::Struct(s, items) => {
      s.field_types.iter().any(|ft| type_contains_any_type_slot(ft, depth + 1))
        || items.iter().any(|item| type_contains_any_type_slot(item, depth + 1))
    }
    CalcitTypeAnnotation::Enum(e, items) => {
      e.variants()
        .iter()
        .any(|v| v.payload_types().iter().any(|pt| type_contains_any_type_slot(pt, depth + 1)))
        || items.iter().any(|item| type_contains_any_type_slot(item, depth + 1))
    }
    CalcitTypeAnnotation::StructDef(s) => s.field_types.iter().any(|ft| type_contains_any_type_slot(ft, depth + 1)),
    CalcitTypeAnnotation::EnumDef(e) => e
      .variants()
      .iter()
      .any(|v| v.payload_types().iter().any(|pt| type_contains_any_type_slot(pt, depth + 1))),
    CalcitTypeAnnotation::DynTrait(t) => t.method_types.iter().any(|mt| type_contains_any_type_slot(mt, depth + 1)),
    CalcitTypeAnnotation::TraitSet(ts) => ts
      .iter()
      .any(|t| t.method_types.iter().any(|mt| type_contains_any_type_slot(mt, depth + 1))),
    CalcitTypeAnnotation::Fn(sig) => {
      sig.arg_types.iter().any(|a| type_contains_any_type_slot(a, depth + 1))
        || sig.rest_type.as_deref().is_some_and(|r| type_contains_any_type_slot(r, depth + 1))
        || type_contains_any_type_slot(&sig.return_type, depth + 1)
        || sig
          .cases
          .iter()
          .any(|c| type_contains_any_type_slot(&CalcitTypeAnnotation::Fn(c.clone()), depth + 1))
    }
    CalcitTypeAnnotation::AssocType(base, _, args) => {
      type_contains_any_type_slot(base, depth + 1) || args.iter().any(|a| type_contains_any_type_slot(a, depth + 1))
    }
    _ => false,
  }
}

fn expr_contains_any_type_slot(expr: &TypedExpr) -> bool {
  if type_contains_any_type_slot(&expr.ty, 0) {
    return true;
  }
  let own_hit = match &expr.kind {
    TypedExprKind::Let { binding, .. } => type_contains_any_type_slot(&binding.ty, 0),
    TypedExprKind::TraitCall { trait_def, .. } => trait_def
      .as_ref()
      .is_some_and(|t| t.method_types.iter().any(|mt| type_contains_any_type_slot(mt, 0))),
    TypedExprKind::StructConstruct { struct_def, .. } => struct_def
      .as_ref()
      .is_some_and(|s| s.field_types.iter().any(|ft| type_contains_any_type_slot(ft, 0))),
    TypedExprKind::EnumConstruct { enum_def, .. } => enum_def.as_ref().is_some_and(|e| {
      e.variants()
        .iter()
        .any(|v| v.payload_types().iter().any(|pt| type_contains_any_type_slot(pt, 0)))
    }),
    TypedExprKind::Match { enum_def, arms, .. } => {
      enum_def.as_ref().is_some_and(|e| {
        e.variants()
          .iter()
          .any(|v| v.payload_types().iter().any(|pt| type_contains_any_type_slot(pt, 0)))
      }) || arms.iter().any(|arm| match &arm.pattern {
        TypedMatchPattern::Variant { bindings, .. } => bindings.iter().any(|b| type_contains_any_type_slot(&b.ty, 0)),
        TypedMatchPattern::Wildcard => false,
      })
    }
    TypedExprKind::ListLiteral { elem_ty, .. } | TypedExprKind::SetLiteral { elem_ty, .. } => type_contains_any_type_slot(elem_ty, 0),
    TypedExprKind::MapLiteral { key_ty, val_ty, .. } => {
      type_contains_any_type_slot(key_ty, 0) || type_contains_any_type_slot(val_ty, 0)
    }
    TypedExprKind::TypeValue(tv) => match tv {
      TypedTypeValue::StructDef(s) => s.field_types.iter().any(|ft| type_contains_any_type_slot(ft, 0)),
      TypedTypeValue::EnumDef(e) => e
        .variants()
        .iter()
        .any(|v| v.payload_types().iter().any(|pt| type_contains_any_type_slot(pt, 0))),
      TypedTypeValue::Trait(t) => t.method_types.iter().any(|mt| type_contains_any_type_slot(mt, 0)),
      TypedTypeValue::Impl(i) => {
        i.origin
          .as_ref()
          .is_some_and(|t| t.method_types.iter().any(|mt| type_contains_any_type_slot(mt, 0)))
          || i.associated_types.iter().any(|b| type_contains_any_type_slot(&b.ty, 0))
      }
    },
    TypedExprKind::DynBox { trait_def, .. } => trait_def.method_types.iter().any(|mt| type_contains_any_type_slot(mt, 0)),
    TypedExprKind::AnyDowncast { target_ty, .. } => type_contains_any_type_slot(target_ty, 0),
    TypedExprKind::Lambda(f) => {
      f.params.iter().any(|p| type_contains_any_type_slot(&p.ty, 0))
        || f.rest_param.as_ref().is_some_and(|rp| type_contains_any_type_slot(&rp.ty, 0))
        || type_contains_any_type_slot(&f.return_ty, 0)
    }
    TypedExprKind::JsHostBoundary(op) => match op {
      TypedJsHostOp::JsCast { trait_def, .. } | TypedJsHostOp::TryJsCast { trait_def, .. } => {
        trait_def.method_types.iter().any(|mt| type_contains_any_type_slot(mt, 0))
      }
      TypedJsHostOp::JsCastFn { fn_sig, .. } => type_contains_any_type_slot(&CalcitTypeAnnotation::Fn(fn_sig.clone()), 0),
      _ => false,
    },
    _ => false,
  };
  if own_hit {
    return true;
  }
  let mut child_hit = false;
  expr.for_each_child(|child| {
    if !child_hit && expr_contains_any_type_slot(child) {
      child_hit = true;
    }
  });
  child_hit
}

fn program_contains_any_type_slot(program: &TypedProgram) -> bool {
  for ext_ty in program.external_schemas.values() {
    if type_contains_any_type_slot(ext_ty, 0) {
      return true;
    }
  }
  for module in program.modules.values() {
    for def in module.defs.values() {
      if type_contains_any_type_slot(&def.schema, 0) {
        return true;
      }
      let kind_hit = match &def.kind {
        TypedDefKind::Function(f) => {
          f.params.iter().any(|p| type_contains_any_type_slot(&p.ty, 0))
            || f.rest_param.as_ref().is_some_and(|rp| type_contains_any_type_slot(&rp.ty, 0))
            || type_contains_any_type_slot(&f.return_ty, 0)
        }
        TypedDefKind::GlobalRef { value_ty, .. } => type_contains_any_type_slot(value_ty, 0),
        TypedDefKind::StructDef(s) => s.field_types.iter().any(|ft| type_contains_any_type_slot(ft, 0)),
        TypedDefKind::EnumDef(e) => e
          .variants()
          .iter()
          .any(|v| v.payload_types().iter().any(|pt| type_contains_any_type_slot(pt, 0))),
        TypedDefKind::TraitDef(t) => t.method_types.iter().any(|mt| type_contains_any_type_slot(mt, 0)),
        TypedDefKind::ImplDef(imp) => imp
          .origin
          .as_ref()
          .is_some_and(|t| t.method_types.iter().any(|mt| type_contains_any_type_slot(mt, 0))),
        TypedDefKind::Const(_) => false,
      };
      if kind_hit {
        return true;
      }
      let mut expr_hit = false;
      def.for_each_root_expr(|expr| {
        if !expr_hit && expr_contains_any_type_slot(expr) {
          expr_hit = true;
        }
      });
      if expr_hit {
        return true;
      }
    }
  }
  false
}

#[test]
fn eager_type_slot_resolution_eliminates_bound_slots_from_typed_program() {
  let _guard = program::lock_program_test_state();
  crate::calcit::clear_type_slots();

  let snapshot = r#"{} (:package |slot-eager-test)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.slot/main!) (:mode :native) (:reload-fn 'demo.slot/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
        :dispatch-op 'demo.slot/AppOp
  :files $ {} $ 'demo.slot
    %{} 'FileEntry
      :defs $ {}
        '*dispatch-op $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftype-slot :dispatch-op
          :examples $ []
          :schema $ quote Dynamic
        'AppOp $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct AppOp (:kind Tag) (:amount Number)
          :examples $ []
          :schema $ quote StructDef
        'Envelope $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Envelope (:op *dispatch-op) (:history (List *dispatch-op))
          :examples $ []
          :schema $ quote StructDef
        'Event $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum Event (:dispatch *dispatch-op) (:idle)
          :examples $ []
          :schema $ quote EnumDef
        'OpPair $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftype OpPair (Tuple *dispatch-op Number)
          :examples $ []
          :schema $ quote Dynamic
        'handle-op $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn handle-op (ev)
            match ev
              (:dispatch op) (:amount op)
              (:idle) 0
          :examples $ []
          :schema $ quote $ Fn Event (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                op $ AppOp :kind :inc :amount 42
                env $ Envelope :op op :history ([] op)
                ev $ Event :dispatch (:op env)
              handle-op ev
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'CodeEntry (:doc |)
        :code $ quote $ ns demo.slot
        :examples $ []
        :schema $ quote Dynamic
"#;

  let edn = cirru_edn::parse(snapshot).expect("parse snapshot");
  let mut snap = crate::snapshot::load_snapshot_data(&edn, "calcit.cirru").expect("load snapshot");
  crate::program::configure_active_entry_type_slots(&snap).expect("configure entry type slots");
  let core = crate::load_core_snapshot().expect("load core snapshot");
  for (core_ns, file) in core.files {
    snap.files.entry(core_ns).or_insert(file);
  }
  let project_ns: HashSet<String> = HashSet::from(["demo.slot".to_owned()]);
  preprocess::set_project_namespaces(&project_ns);
  {
    let mut data = program::PROGRAM_CODE_DATA.write().expect("write program data");
    *data = program::extract_program_data(&snap).expect("extract program data");
  }
  let core_warnings = RefCell::new(vec![]);
  preprocess::ensure_ns_def_compiled(
    crate::calcit::CORE_NS,
    crate::calcit::BUILTIN_IMPLS_ENTRY,
    &core_warnings,
    &CallStackList::default(),
  )
  .expect("bootstrap core impls");
  let warnings = RefCell::new(vec![]);
  for def in ["*dispatch-op", "AppOp", "Envelope", "Event", "OpPair", "handle-op", "main!"] {
    preprocess::ensure_ns_def_compiled("demo.slot", def, &warnings, &CallStackList::default())
      .unwrap_or_else(|e| panic!("preprocess demo.slot/{def} failed: {e}"));
  }
  let compiled = program::clone_compiled_program_snapshot().expect("clone compiled snapshot");
  let lowered = lower_compiled_program(&compiled, Some(&project_ns)).expect("lower to TypedProgram");

  // Clear global slot table immediately after lowering to prove TypedProgram is self-contained.
  crate::calcit::clear_type_slots();

  assert!(
    !program_contains_any_type_slot(&lowered),
    "lowered TypedProgram must contain zero CalcitTypeAnnotation::TypeSlot nodes when all slots are bound"
  );
  assert!(
    !lowered.external_schemas.keys().any(|(ns, _)| ns.as_ref() == "#type-slot"),
    "TypedProgram.external_schemas must not carry legacy #type-slot side-table entries"
  );
  assert!(
    !crate::typed_ir_eval::program_has_unresolved_type_slot(&lowered),
    "bound TypedProgram must report zero unresolved type slots"
  );
  crate::typed_ir_lint::verify_typed_program(&lowered).unwrap_or_else(|errs| {
    panic!("CoreLint must pass after clear_type_slots(): {errs:#?}");
  });

  // Verify cycle safety and unbound slot preservation in `resolve_bound_type_slots_in_type`.
  let unbound = Arc::new(CalcitTypeAnnotation::TypeSlot(Arc::from("unbound-slot")));
  assert_eq!(resolve_bound_type_slots_in_type(&unbound), unbound);

  crate::calcit::install_entry_type_slots(HashMap::from([
    (Arc::from("cycle-a"), Arc::new(CalcitTypeAnnotation::TypeSlot(Arc::from("cycle-b")))),
    (Arc::from("cycle-b"), Arc::new(CalcitTypeAnnotation::TypeSlot(Arc::from("cycle-a")))),
  ]));
  let cyclic = Arc::new(CalcitTypeAnnotation::TypeSlot(Arc::from("cycle-a")));
  let resolved_cyclic = resolve_bound_type_slots_in_type(&cyclic);
  assert!(
    matches!(resolved_cyclic.as_ref(), CalcitTypeAnnotation::TypeSlot(_)),
    "cyclic slot binding must terminate safely without infinite recursion"
  );
  crate::calcit::clear_type_slots();
}

#[test]
fn generic_filterable_lambda_calling_filter_preserves_static_return_type() {
  let _guard = program::lock_program_test_state();
  let snapshot = r#"{} (:package |demo-filterable)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.filt/main!) (:mode :native) (:reload-fn 'demo.filt/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.filt
    %{} 'FileEntry
      :defs $ {}
        'filter-with-tag $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn filter-with-tag (coll pred extra)
            [] (filter coll pred) extra
          :examples $ []
          :schema $ quote $ Fn T
            Fn T::Item (-> Bool) (:features :pass)
            , U
            -> $ Tuple T::Output U
            :generics T U
            :where $ T Filterable
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                keep-matching $ fn (coll pred)
                  fn-type $ Fn T
                    Fn T::Item (-> Bool) (:features :pass)
                    -> T::Output
                    :generics T
                    :where $ T Filterable
                  filter coll pred
                keep-tagged $ fn (coll pred)
                  fn-type $ Fn U
                    Fn U::Item (-> Bool) (:features :pass)
                    -> $ Tuple U::Output Number
                    :generics U
                    :where $ U Filterable
                  filter-with-tag coll pred 42
                nums $ [] 1 2 3 4
                tags $ #{} :a :b :c
                scores $ {} (:alice 90) (:bob 60)
                kept-nums $ keep-matching nums $ fn (n)
                  = 0 $ .rem n 2
                kept-tags $ keep-matching tags $ fn (t) (= t :b)
                kept-scores $ keep-matching scores $ fn (entry)
                  let[] (k v) entry $ > v 80
                tagged-nums $ keep-tagged nums $ fn (n) (> n 2)
              + (count kept-nums) (count kept-tags) (count kept-scores) (nth tagged-nums 1)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'CodeEntry (:doc |)
        :code $ quote $ ns demo.filt
        :examples $ []
        :schema $ quote Dynamic
"#;

  let edn = cirru_edn::parse(snapshot).expect("parse snapshot");
  let mut snap = crate::snapshot::load_snapshot_data(&edn, "calcit.cirru").expect("load snapshot");
  let core = crate::load_core_snapshot().expect("load core snapshot");
  for (core_ns, file) in core.files {
    snap.files.entry(core_ns).or_insert(file);
  }
  let project_ns: HashSet<String> = HashSet::from(["demo.filt".to_owned()]);
  preprocess::set_project_namespaces(&project_ns);
  {
    let mut data = program::PROGRAM_CODE_DATA.write().expect("write program data");
    *data = program::extract_program_data(&snap).expect("extract program data");
  }
  let core_warnings = RefCell::new(vec![]);
  preprocess::ensure_ns_def_compiled(
    crate::calcit::CORE_NS,
    crate::calcit::BUILTIN_IMPLS_ENTRY,
    &core_warnings,
    &CallStackList::default(),
  )
  .expect("bootstrap core impls");
  let warnings = RefCell::new(vec![]);
  for def in ["filter-with-tag", "main!"] {
    preprocess::ensure_ns_def_compiled("demo.filt", def, &warnings, &CallStackList::default())
      .unwrap_or_else(|e| panic!("preprocess demo.filt/{def} failed: {e}"));
  }
  let compiled = program::clone_compiled_program_snapshot().expect("clone compiled snapshot");
  let mut lowered = lower_compiled_program(&compiled, Some(&project_ns)).expect("lower to TypedProgram");
  desugar_typed_program(&mut lowered);

  // Verify no raw `#lexical:` binder leaked inside `AssocType` in lowered `main!`.
  let main_def = lowered.modules.get("demo.filt").unwrap().defs.get("main!").unwrap();
  let main_debug = format!("{main_def:?}");
  assert!(
    !main_debug.contains("#lexical:"),
    "lowered TypedDef must normalize lexical type vars inside AssocType: {main_debug}"
  );

  crate::typed_ir_lint::verify_typed_program(&lowered).unwrap_or_else(|errs| {
    panic!("CoreLint failed on generic Filterable lambda: {errs:#?}");
  });
  validate_reachable_typed_js_target(&lowered, &[("demo.filt", "main!")]).unwrap_or_else(|errs| {
    panic!("JS target audit failed on generic Filterable lambda: {errs:#?}");
  });
}

#[test]
fn collect_type_var_bindings_assoc_type_preserves_caller_vars_and_tick_variants() {
  let mut bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();
  let t_var = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")));
  let u_var = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("U")));
  let u_ticked = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("'U")));
  let item_tag = cirru_edn::EdnTag::new("Item");

  // Bind T -> U, then match template T::Item against actual 'U::Item.
  // Neither U nor T should be polluted or widened to Dynamic.
  super::lower_nominal::collect_type_var_bindings(&t_var, &u_var, &mut bindings);
  let tmpl_assoc = CalcitTypeAnnotation::AssocType(t_var.clone(), item_tag.clone(), Arc::new(vec![]));
  let act_assoc = Arc::new(CalcitTypeAnnotation::AssocType(u_ticked, item_tag, Arc::new(vec![])));
  super::lower_nominal::collect_type_var_bindings(&tmpl_assoc, &act_assoc, &mut bindings);

  assert_eq!(bindings.get("T"), Some(&u_var));
  assert!(
    !bindings.contains_key("U"),
    "matching unprojected AssocType(T, Item) must not bind caller variable U: {bindings:?}"
  );

  // A subsequent callee generic U can now bind cleanly to Number without conflicting with caller U.
  let num = Arc::new(CalcitTypeAnnotation::Number);
  super::lower_nominal::collect_type_var_bindings(&u_var, &num, &mut bindings);
  assert_eq!(bindings.get("U"), Some(&num));
}

#[test]
fn sanitize_diagnostic_local_name_and_audit_strip_synthetic_gensyms_and_coords() {
  // Gensym / macro hygiene / lowering temporary patterns
  assert_eq!(sanitize_diagnostic_local_name("vb__2"), "vb");
  assert_eq!(sanitize_diagnostic_local_name("arg__0"), "arg");
  assert_eq!(sanitize_diagnostic_local_name("G__1"), "<anonymous>");
  assert_eq!(sanitize_diagnostic_local_name("___3"), "_");
  assert_eq!(sanitize_diagnostic_local_name("%calcit$hyg$v__4"), "v");
  assert_eq!(sanitize_diagnostic_local_name("%calcit$hyg$G__1"), "<anonymous>");
  assert_eq!(sanitize_diagnostic_local_name("$0"), "<anonymous>");
  assert_eq!(sanitize_diagnostic_local_name("$tmp__2"), "tmp");
  assert_eq!(sanitize_diagnostic_local_name("__cb_arg_0"), "<callback arg #0>");
  assert_eq!(sanitize_diagnostic_local_name("__proc_arg_1"), "<arg #1>");
  assert_eq!(sanitize_diagnostic_local_name("#arg_ord_2"), "<arg #2>");
  assert_eq!(sanitize_diagnostic_local_name("#tup_lit_0_1"), "<tuple element>");
  assert_eq!(sanitize_diagnostic_local_name("#tup_spread_1"), "<spread arg #1>");
  assert_eq!(sanitize_diagnostic_local_name("match_v__2"), "<match value>");
  assert_eq!(sanitize_diagnostic_local_name("typed_get_receiver__1"), "<receiver>");

  // Ordinary source identifiers stay untouched
  assert_eq!(sanitize_diagnostic_local_name("x"), "x");
  assert_eq!(sanitize_diagnostic_local_name("user-id"), "user-id");
  assert_eq!(sanitize_diagnostic_local_name("foo__bar"), "foo__bar");

  // Audit output sanitizes synthetic let/local names and uses `(near @coord)` instead of `~@coord`
  let dyn_ty = Arc::new(CalcitTypeAnnotation::Dynamic);
  let num_ty = Arc::new(CalcitTypeAnnotation::Number);
  let outer_loc = Arc::new(crate::calcit::NodeLocation::new(
    Arc::from("demo.san"),
    Arc::from("check"),
    Arc::from(vec![3, 1]),
  ));
  let let_expr = TypedExpr {
    ty: dyn_ty.clone(),
    location: Some(outer_loc.clone()),
    kind: TypedExprKind::Let {
      binding: TypedParam {
        sym: Arc::from("vb__2"),
        idx: 1,
        ty: dyn_ty.clone(),
      },
      init: Box::new(TypedExpr {
        ty: num_ty.clone(),
        location: None,
        kind: TypedExprKind::Literal(TypedLiteral::Number(1.0)),
      }),
      body: vec![TypedExpr {
        ty: num_ty.clone(),
        location: None,
        kind: TypedExprKind::Literal(TypedLiteral::Number(2.0)),
      }],
    },
  };
  let local_in_do = TypedExpr {
    ty: num_ty.clone(),
    location: Some(outer_loc),
    kind: TypedExprKind::Do(vec![TypedExpr {
      ty: dyn_ty.clone(),
      location: None,
      kind: TypedExprKind::Local {
        sym: Arc::from("G__1"),
        idx: 0,
      },
    }]),
  };
  let program = TypedProgram {
    modules: BTreeMap::from([(
      Arc::from("demo.san"),
      TypedModule {
        namespace: Arc::from("demo.san"),
        defs: BTreeMap::from([(
          Arc::from("check"),
          TypedDef {
            ns: Arc::from("demo.san"),
            name: Arc::from("check"),
            effects: TypedEffects::default(),
            schema: Arc::new(CalcitTypeAnnotation::Fn(Arc::new(crate::calcit::CalcitFnTypeAnnotation {
              open_reason: Default::default(),
              cases: Default::default(),
              guard: None,
              runtime_arity: None,
              generics: Arc::new(vec![]),
              where_bounds: Arc::new(vec![]),
              arg_types: vec![dyn_ty.clone()],
              return_type: num_ty.clone(),
              fn_kind: crate::calcit::SchemaKind::Fn,
              rest_type: None,
              features: Default::default(),
            }))),
            kind: TypedDefKind::Function(TypedFn {
              params: vec![TypedParam {
                sym: Arc::from("G__1"),
                idx: 0,
                ty: dyn_ty,
              }],
              rest_param: None,
              return_ty: num_ty,
              is_async: false,
              export_kind: TypedExportKind::Normal,
              body: vec![let_expr, local_in_do],
            }),
          },
        )]),
      },
    )]),
    external_schemas: BTreeMap::new(),
  };

  let audit = audit_typed_js_target_ir(&program);
  assert!(
    audit.dynamic_expressions.iter().any(|s| s.contains("let `vb`")),
    "expected sanitized let binding name `vb`: {:?}",
    audit.dynamic_expressions
  );
  assert!(
    audit
      .dynamic_expressions
      .iter()
      .any(|s| s.contains("(near @3.1)") && s.contains("local `<anonymous>`")),
    "expected `(near @3.1)` and `<anonymous>` in audit output: {:?}",
    audit.dynamic_expressions
  );
  assert!(
    audit
      .dynamic_expressions
      .iter()
      .all(|s| !s.contains("vb__2") && !s.contains("G__1") && !s.contains("~@")),
    "audit output must not leak synthetic names or ~@ markers: {:?}",
    audit.dynamic_expressions
  );
  for site in &audit.dynamic_expressions {
    assert_eq!(extract_audit_owner(site), "demo.san/check");
  }
}

#[test]
fn known_nominal_codec_calls_lower_to_clean_typed_ir_without_dynamic() {
  let _guard = program::lock_program_test_state();
  let snapshot_text = r#"{} (:package |demo-codec3614)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.codec3614/main!) (:mode :native) (:reload-fn 'demo.codec3614/reload!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.codec3614
    %{} 'FileEntry
      :defs $ {}
        'Meta $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Meta (:kind Tag)
          :examples $ []
          :schema $ quote StructDef
        'parse-meta $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn parse-meta (raw)
            try-parse-cirru-edn-as raw Meta
          :examples $ []
          :schema $ quote $ Fn String (-> (Result Meta String))
        'decode-json-meta $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn decode-json-meta (jv)
            try-decode-map-as jv Meta
          :examples $ []
          :schema $ quote $ Fn JsonValue (-> (Result Meta String))
        'decode-json-meta! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn decode-json-meta! (jv)
            decode-map-as jv Meta
          :examples $ []
          :schema $ quote $ Fn JsonValue (-> Meta)
        'encode-meta $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn encode-meta (m)
            encode-map-as m Meta
          :examples $ []
          :schema $ quote $ Fn Meta (-> (Map Tag Tag))
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'reload! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.codec3614
"#;

  let ir = compile_and_lower_snapshot(
    snapshot_text,
    "demo.codec3614",
    &[
      "Meta",
      "parse-meta",
      "decode-json-meta",
      "decode-json-meta!",
      "encode-meta",
      "main!",
      "reload!",
    ],
  );
  let module = &ir.modules["demo.codec3614"];

  for (def_name, expected_callee) in [
    ("parse-meta", "try-parse-cirru-edn-as"),
    ("decode-json-meta", "try-decode-map-as"),
    ("decode-json-meta!", "decode-map-as"),
    ("encode-meta", "encode-map-as"),
  ] {
    let TypedDefKind::Function(f) = &module.defs[def_name].kind else {
      panic!("expected Function for {def_name}");
    };
    let expr = &f.body[0];
    assert!(
      !expr.ty.contains_dynamic(),
      "{def_name} lowered TypedExpr must not contain Dynamic: {:?}",
      expr.ty
    );
    let TypedExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } = &expr.kind
    else {
      panic!("expected CallDirect for {def_name}, got {:?}", expr.kind);
    };
    assert_eq!(callee_ns.as_ref(), "calcit.core");
    assert_eq!(callee_def.as_ref(), expected_callee);
    assert_eq!(args.len(), 2, "{def_name} should pass [input, static_shape_json]");
    assert!(
      matches!(&args[1].kind, TypedExprKind::Literal(TypedLiteral::Str(s)) if s.contains("\"k\":\"struct\"")),
      "{def_name} should emit static DataShape JSON literal, got {:?}",
      args[1].kind
    );
  }
}

#[test]
fn lowers_generic_unsafe_coerce_targeting_type_var_and_parameterized_generics() {
  let snapshot_text = r#"{} (:package |generic-unsafe-coerce-unit)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.cache/main!) (:mode :js) (:reload-fn 'demo.cache/reload!) (:target :node)
      :feature-policy $ {} (:dynamic :error)
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'demo.cache $ %{} 'FileEntry
      :defs $ {}
        'StateValue $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct StateValue (:tag String)
          :examples $ []
          :schema $ quote Struct
        'restore-value $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn restore-value (raw)
            unsafe-coerce raw Value
          :examples $ []
          :schema $ quote $ Fn StateValue (-> Value) (:generics Value) (:features :erased-cache)
        'restore-quoted $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn restore-quoted (raw)
            unsafe-coerce raw 'Value
          :examples $ []
          :schema $ quote $ Fn StateValue (-> Value) (:generics Value) (:features :erased-cache)
        'restore-list $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn restore-list (raw)
            unsafe-coerce raw (List Value)
          :examples $ []
          :schema $ quote $ Fn StateValue (-> (List Value)) (:generics Value) (:features :erased-cache)
        'restore-option $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn restore-option (raw)
            unsafe-coerce raw (Option Value)
          :examples $ []
          :schema $ quote $ Fn StateValue (-> (Option Value)) (:generics Value) (:features :erased-cache)
        'restore-branch $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn restore-branch (flag raw fallback)
            if flag
              unsafe-coerce raw Value
              , fallback
          :examples $ []
          :schema $ quote $ Fn Bool StateValue Value (-> Value) (:generics Value) (:features :erased-cache)
        'restore-open $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn restore-open (raw)
            unsafe-coerce raw Value
          :examples $ []
          :schema $ quote $ Fn Dynamic (-> Value) (:generics Value) (:features :erased-cache) (:open :decode)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                raw $ StateValue :tag |ok
                _a $ assert-type (restore-value raw) Number
                _b $ assert-type (restore-quoted raw) String
                _c $ assert-type (restore-list raw) (List Number)
                _d $ assert-type (restore-option raw) (Option Number)
                _e $ restore-branch true raw 42
                _f $ assert-type (restore-open raw) Number
              , &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'reload! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.cache
"#;

  let ir = compile_and_lower_snapshot(
    snapshot_text,
    "demo.cache",
    &[
      "StateValue",
      "restore-value",
      "restore-quoted",
      "restore-list",
      "restore-option",
      "restore-branch",
      "restore-open",
      "main!",
      "reload!",
    ],
  );
  let module = &ir.modules["demo.cache"];

  for def_name in ["restore-value", "restore-quoted", "restore-open"] {
    let TypedDefKind::Function(f) = &module.defs[def_name].kind else {
      panic!("expected Function for {def_name}");
    };
    let expr = &f.body[0];
    assert!(
      matches!(&expr.kind, TypedExprKind::JsHostBoundary(TypedJsHostOp::UnsafeCoerce(_))),
      "{def_name} should lower to UnsafeCoerce, got {:?}",
      expr.kind
    );
    assert!(
      matches!(expr.ty.as_ref(), CalcitTypeAnnotation::TypeVar(name) if name.as_ref() == "Value"),
      "{def_name} should preserve TypeVar(\"Value\"), got {:?}",
      expr.ty
    );
  }

  let TypedDefKind::Function(list_fn) = &module.defs["restore-list"].kind else {
    panic!("expected Function for restore-list");
  };
  assert!(matches!(
    &list_fn.body[0].kind,
    TypedExprKind::JsHostBoundary(TypedJsHostOp::UnsafeCoerce(_))
  ));
  assert!(
    matches!(
      list_fn.body[0].ty.as_ref(),
      CalcitTypeAnnotation::List(inner) if matches!(inner.as_ref(), CalcitTypeAnnotation::TypeVar(name) if name.as_ref() == "Value")
    ),
    "restore-list should preserve List<Value>, got {:?}",
    list_fn.body[0].ty
  );

  let TypedDefKind::Function(opt_fn) = &module.defs["restore-option"].kind else {
    panic!("expected Function for restore-option");
  };
  assert!(matches!(
    &opt_fn.body[0].kind,
    TypedExprKind::JsHostBoundary(TypedJsHostOp::UnsafeCoerce(_))
  ));
  assert!(
    opt_fn.body[0].ty.contains_type_var(),
    "restore-option should preserve Option<Value> with TypeVar, got {:?}",
    opt_fn.body[0].ty
  );

  let (_report, js_errs) = crate::typed_ir_lint::lint_typed_program_for_js(&ir);
  assert!(
    js_errs.is_empty(),
    "JS target CoreLint must accept generic unsafe-coerce targets, got: {js_errs:?}"
  );
  let js_audit = audit_typed_js_target_ir(&ir);
  assert!(
    js_audit.is_clean_static_core(),
    "JS target audit must be clean for generic unsafe-coerce, got: {js_audit:?}"
  );
}

#[test]
fn generic_unsafe_coerce_rejects_mismatched_and_undeclared_targets() {
  let empty_compiled = program::CompiledProgram::default();
  let mut scope = HashMap::new();
  let raw_local = Calcit::Local(CalcitLocal {
    idx: 0,
    sym: Arc::from("raw"),
    info: Arc::new(crate::calcit::CalcitSymbolInfo {
      at_ns: Arc::from("demo.bad"),
      at_def: Arc::from("f"),
    }),
    location: None,
    type_info: Arc::new(CalcitTypeAnnotation::String),
  });
  let make_coerce = |target: Calcit| {
    Calcit::from(vec![
      Calcit::Syntax(CalcitSyntax::UnsafeCoerce, Arc::from("calcit.core")),
      raw_local.clone(),
      target,
    ])
  };
  let sym = |name: &str| Calcit::Symbol {
    sym: Arc::from(name),
    info: Arc::new(crate::calcit::CalcitSymbolInfo {
      at_ns: Arc::from("demo.bad"),
      at_def: Arc::from("f"),
    }),
    location: None,
  };

  // Non-generic context: neither `Value` nor `'Value` resolves to a TypeVar.
  let non_gen_bare = lower_expr(&make_coerce(sym("Value")), &mut scope, &empty_compiled);
  assert!(
    matches!(non_gen_bare.ty.as_ref(), CalcitTypeAnnotation::TypeRef(name, args) if name.as_ref() == "Value" && args.is_empty()),
    "non-generic unsafe-coerce must not invent TypeVar, got {:?}",
    non_gen_bare.ty
  );
  let non_gen_quoted = lower_expr(&make_coerce(sym("'Value")), &mut scope, &empty_compiled);
  assert!(
    matches!(non_gen_quoted.ty.as_ref(), CalcitTypeAnnotation::TypeRef(name, args) if name.as_ref() == "Value" && args.is_empty()),
    "non-generic quoted unsafe-coerce must not invent TypeVar, got {:?}",
    non_gen_quoted.ty
  );

  // Generic context `(:generics Value)`: `Other` / `'Other` stay TypeRef, not TypeVar;
  // `B` inside `(:generics A B)` lowers to TypeVar("B") and fails CoreLint against return type `A`.
  let (undeclared_in_generic, wrong_var_body) = {
    let _guard = LoweringGenericsGuard::enter(&[Arc::from("Value")]);
    let undeclared = lower_expr(&make_coerce(sym("Other")), &mut scope, &empty_compiled);
    assert!(
      matches!(undeclared.ty.as_ref(), CalcitTypeAnnotation::TypeRef(name, args) if name.as_ref() == "Other" && args.is_empty()),
      "undeclared target in generic fn must stay TypeRef, got {:?}",
      undeclared.ty
    );
    drop(_guard);

    let _ab_guard = LoweringGenericsGuard::enter(&[Arc::from("A"), Arc::from("B")]);
    let wrong_var = lower_expr(&make_coerce(sym("B")), &mut scope, &empty_compiled);
    assert!(
      matches!(wrong_var.ty.as_ref(), CalcitTypeAnnotation::TypeVar(name) if name.as_ref() == "B"),
      "expected TypeVar(\"B\"), got {:?}",
      wrong_var.ty
    );
    (undeclared, wrong_var)
  };

  let make_fn_def = |name: &str, generics: Vec<&str>, ret: CalcitTypeAnnotation, body_expr: TypedExpr| {
    let ret = Arc::new(ret);
    let schema = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
      open_reason: Default::default(),
      cases: Default::default(),
      guard: None,
      runtime_arity: None,
      generics: Arc::new(generics.into_iter().map(Arc::from).collect()),
      where_bounds: Arc::new(vec![]),
      arg_types: vec![Arc::new(CalcitTypeAnnotation::String)],
      return_type: ret.clone(),
      fn_kind: crate::calcit::SchemaKind::Fn,
      rest_type: None,
      features: Arc::new(HashSet::from([EdnTag::new("erased-cache")])),
    })));
    (
      Arc::from(name),
      TypedDef {
        ns: Arc::from("demo.bad"),
        name: Arc::from(name),
        schema,
        effects: TypedEffects::default(),
        kind: TypedDefKind::Function(TypedFn {
          params: vec![TypedParam {
            sym: Arc::from("raw"),
            idx: 0,
            ty: Arc::new(CalcitTypeAnnotation::String),
          }],
          rest_param: None,
          return_ty: ret,
          body: vec![body_expr],
          export_kind: TypedExportKind::Normal,
          is_async: false,
        }),
      },
    )
  };

  let mut defs = std::collections::BTreeMap::new();
  defs.extend([
    make_fn_def("undeclared-non-generic", vec![], CalcitTypeAnnotation::Number, non_gen_bare),
    make_fn_def(
      "undeclared-in-generic",
      vec!["Value"],
      CalcitTypeAnnotation::TypeVar(Arc::from("Value")),
      undeclared_in_generic,
    ),
    make_fn_def(
      "wrong-generic-var",
      vec!["A", "B"],
      CalcitTypeAnnotation::TypeVar(Arc::from("A")),
      wrong_var_body,
    ),
  ]);
  let mut modules = std::collections::BTreeMap::new();
  modules.insert(
    Arc::from("demo.bad"),
    TypedModule {
      namespace: Arc::from("demo.bad"),
      defs,
    },
  );
  let bad_prog = TypedProgram {
    modules,
    ..Default::default()
  };
  let (_report, js_errs) = crate::typed_ir_lint::lint_typed_program_for_js(&bad_prog);
  for bad_def in [
    "demo.bad/undeclared-non-generic",
    "demo.bad/undeclared-in-generic",
    "demo.bad/wrong-generic-var",
  ] {
    assert!(
      js_errs
        .iter()
        .any(|err| err.owner == bad_def && err.kind == crate::typed_ir_lint::CoreLintErrorKind::TypeMismatch),
      "expected TypeMismatch for {bad_def}, got: {js_errs:?}"
    );
  }
}

#[test]
fn js_promise_preserves_resolved_type_through_defexternal_js_await_and_nullish_match() {
  let snapshot = r#"{} (:package |js-promise-typed-ir)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.main/main!) (:mode :js) (:reload-fn 'demo.main/main!) (:target :browser)
      :feature-policy $ {} (:dynamic :error) (:js-ffi :error)
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.main
    %{} 'FileEntry
      :defs $ {}
        'AdapterHost $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defexternal AdapterHost (:target :browser)
            :name String
          :examples $ []
          :schema nil
        'GpuHost $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defexternal GpuHost (:target :browser)
            :names $ {} (:request-adapter |requestAdapter)
            .request-adapter $ Fn GpuHost (-> (JsPromise (JsNullish AdapterHost)))
          :examples $ []
          :schema nil
        'make-num-promise $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn make-num-promise ()
            unsafe-coerce (calcit.js/&raw-code "|Promise.resolve(41)") (JsPromise Number)
          :examples $ []
          :ffi $ {} (:target :browser)
            :js $ {} (:inline "|() => Promise.resolve(41)")
          :schema $ quote $ Fn (-> (JsPromise Number)) (:features :js-ffi)
        'make-unit-promise $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn make-unit-promise ()
            unsafe-coerce (calcit.js/&raw-code "|Promise.resolve(undefined)") (JsPromise Unit)
          :examples $ []
          :ffi $ {} (:target :browser)
            :js $ {} (:inline "|() => Promise.resolve(undefined)")
          :schema $ quote $ Fn (-> (JsPromise Unit)) (:features :js-ffi)
        'probe-adapter $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn probe-adapter (gpu)
            let
                raw $ calcit.js/js-await $ .request-adapter gpu
              match (js-nullish->option raw)
                (:some adapter) (adapter :name)
                (:none) |missing
          :examples $ []
          :schema $ quote $ Fn GpuHost (-> String) (:async) (:features :js-ffi)
        'probe-num $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn probe-num ()
            let
                _ $ calcit.js/js-await $ make-unit-promise
                n $ calcit.js/js-await $ make-num-promise
              + n 1
          :examples $ []
          :schema $ quote $ Fn (-> Number) (:async) (:features :js-ffi)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                _ probe-adapter
                _ probe-num
              , &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.main
"#;
  let _guard = crate::program::lock_program_test_state();
  let edn = cirru_edn::parse(snapshot).expect("parse js-promise snapshot");
  let mut snap = crate::snapshot::load_snapshot_data(&edn, "calcit.cirru").expect("load js-promise snapshot");
  let core = crate::load_core_snapshot().expect("load core snapshot");
  for (core_ns, file) in core.files {
    snap.files.entry(core_ns).or_insert(file);
  }
  let prev = crate::program::PROGRAM_CODE_DATA.read().expect("read program").clone();
  let prev_target = crate::program::active_entry_target();
  let prev_policy: HashMap<_, _> = crate::program::active_feature_policy_snapshot().into_iter().collect();
  {
    let mut prgm = crate::program::PROGRAM_CODE_DATA.write().expect("write program");
    *prgm = crate::program::extract_program_data(&snap).expect("extract program");
  }
  crate::program::configure_entry_target(Some(crate::snapshot::SnapshotTarget::Browser));
  let warnings = std::cell::RefCell::new(vec![]);
  let call_stack = crate::call_stack::CallStackList::default();
  let typed_result = (|| -> Result<TypedProgram, String> {
    crate::runner::preprocess::ensure_ns_def_compiled("demo.main", "main!", &warnings, &call_stack).map_err(|err| err.msg)?;
    let compiled = crate::program::clone_compiled_program_snapshot().expect("clone compiled");
    let ns_set = HashSet::from(["demo.main".to_owned()]);
    lower_compiled_program(&compiled, Some(&ns_set))
  })();
  crate::program::configure_entry_target(prev_target);
  crate::program::configure_entry_feature_policy(&prev_policy);
  *crate::program::PROGRAM_CODE_DATA.write().expect("restore program") = prev;

  let demo_warnings: Vec<_> = warnings
    .borrow()
    .iter()
    .filter(|w| w.location().ns.as_ref() == "demo.main")
    .cloned()
    .collect();
  assert!(demo_warnings.is_empty(), "unexpected demo.main warnings: {demo_warnings:?}");
  let typed = typed_result.expect("lower js-promise typed program");
  let (_report, js_errs) = crate::typed_ir_lint::lint_typed_program_for_js(&typed);
  assert!(js_errs.is_empty(), "expected zero JS CoreLint errors, got: {js_errs:?}");

  let demo = typed.modules.get("demo.main").expect("demo.main module");
  let probe_def = demo.defs.get("probe-adapter").expect("probe-adapter def");
  let TypedDefKind::Function(probe_fn) = &probe_def.kind else {
    panic!("expected function def");
  };
  let mut await_tys = Vec::new();
  fn collect_awaits(expr: &TypedExpr, out: &mut Vec<Arc<CalcitTypeAnnotation>>) {
    if matches!(expr.kind, TypedExprKind::JsHostBoundary(TypedJsHostOp::Await(_))) {
      out.push(expr.ty.clone());
    }
    expr.for_each_child(|child| collect_awaits(child, out));
  }
  for expr in &probe_fn.body {
    collect_awaits(expr, &mut await_tys);
  }
  assert_eq!(await_tys.len(), 1, "expected 1 js-await in probe-adapter");
  assert!(
    matches!(await_tys[0].as_ref(), CalcitTypeAnnotation::Nullable(_)),
    "expected js-await on JsPromise (JsNullish AdapterHost) to preserve JsNullish<AdapterHost>, got {:?}",
    await_tys[0]
  );

  let probe_num_def = demo.defs.get("probe-num").expect("probe-num def");
  let TypedDefKind::Function(probe_num_fn) = &probe_num_def.kind else {
    panic!("expected function def");
  };
  let mut num_awaits = Vec::new();
  for expr in &probe_num_fn.body {
    collect_awaits(expr, &mut num_awaits);
  }
  assert_eq!(num_awaits.len(), 2, "expected 2 js-awaits in probe-num");
  assert_eq!(num_awaits[0].as_ref(), &CalcitTypeAnnotation::Unit);
  assert_eq!(num_awaits[1].as_ref(), &CalcitTypeAnnotation::Number);
}

#[test]
fn js_promise_rejects_wrong_awaited_type_static_core_and_native_target() {
  // 1. Static Core rejects JsPromise<T> in schemas
  let promise_num = CalcitTypeAnnotation::JsPromise(Arc::new(CalcitTypeAnnotation::Number));
  let reason = crate::runner::preprocess::static_core::find_non_static_core_type_reason(&promise_num, &mut HashSet::new())
    .expect("JsPromise must be rejected in static-core");
  assert!(reason.contains("JsPromise"), "unexpected reason: {reason}");

  // 2. Wrong resolved type from js-await fails type check
  let bad_await_snapshot = r#"{} (:package |js-promise-bad-await)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.bad/main!) (:mode :js) (:reload-fn 'demo.bad/main!) (:target :node)
      :feature-policy $ {} (:dynamic :error) (:js-ffi :error)
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.bad
    %{} 'FileEntry
      :defs $ {}
        'make-num-promise $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn make-num-promise ()
            unsafe-coerce (calcit.js/&raw-code "|Promise.resolve(1)") (JsPromise Number)
          :examples $ []
          :ffi $ {} (:target :node)
            :js $ {} (:inline "|() => Promise.resolve(1)")
          :schema $ quote $ Fn (-> (JsPromise Number)) (:features :js-ffi)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            calcit.js/js-await $ make-num-promise
          :examples $ []
          :schema $ quote $ Fn (-> String) (:async) (:features :js-ffi)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.bad
"#;
  let _guard = crate::program::lock_program_test_state();
  let edn = cirru_edn::parse(bad_await_snapshot).expect("parse bad await snapshot");
  let mut snap = crate::snapshot::load_snapshot_data(&edn, "calcit.cirru").expect("load bad await snapshot");
  let core = crate::load_core_snapshot().expect("load core snapshot");
  for (core_ns, file) in core.files {
    snap.files.entry(core_ns).or_insert(file);
  }
  let prev = crate::program::PROGRAM_CODE_DATA.read().expect("read program").clone();
  let prev_target = crate::program::active_entry_target();
  let prev_policy: HashMap<_, _> = crate::program::active_feature_policy_snapshot().into_iter().collect();
  {
    let mut prgm = crate::program::PROGRAM_CODE_DATA.write().expect("write program");
    *prgm = crate::program::extract_program_data(&snap).expect("extract program");
  }
  crate::program::configure_entry_target(Some(crate::snapshot::SnapshotTarget::Node));
  let warnings = std::cell::RefCell::new(vec![]);
  let call_stack = crate::call_stack::CallStackList::default();
  let compile_res = crate::runner::preprocess::ensure_ns_def_compiled("demo.bad", "main!", &warnings, &call_stack);
  assert!(
    compile_res.is_err() || !warnings.borrow().is_empty(),
    "expected type mismatch when awaiting JsPromise Number as String"
  );

  // 3. Native entry target rejects JsPromise in definition schema
  crate::program::configure_entry_target(Some(crate::snapshot::SnapshotTarget::Native));
  let native_warnings = std::cell::RefCell::new(vec![]);
  let native_err = crate::runner::preprocess::ensure_ns_def_compiled("demo.bad", "make-num-promise", &native_warnings, &call_stack)
    .expect_err("JsPromise schema must be rejected on Native entry target");
  assert_eq!(native_err.code(), Some("E_TARGET_MISMATCH"));

  crate::program::configure_entry_target(prev_target);
  crate::program::configure_entry_feature_policy(&prev_policy);
  *crate::program::PROGRAM_CODE_DATA.write().expect("restore program") = prev;
}

#[test]
fn to_js_dict_lowers_to_typed_js_dict_encode_and_passes_js_core_lint() {
  use crate::calcit::js_dict_plan::JsDictEncodeNode;

  let snapshot = r#"{} (:package |to-js-dict-typed-ir)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.gpu/main!) (:mode :js) (:reload-fn 'demo.gpu/main!) (:target :node)
      :feature-policy $ {} (:dynamic :error) (:js-ffi :error)
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.gpu
    %{} 'FileEntry
      :defs $ {}
        'GpuDeviceHost $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defexternal GpuDeviceHost (:target :node)
            :label String
          :examples $ []
          :schema $ quote Trait
        'TextureUsage $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct TextureUsage (:bits Number)
          :examples $ []
          :schema $ quote StructDef
        'TextureUsageScalar $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl TextureUsage JsDictScalar
            .to-js-scalar $ fn (self)
              fn-type $ Fn TextureUsage (-> Number)
              :bits self
          :examples $ []
          :schema $ quote Impl
        'TextureFormat $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum TextureFormat (:rgba8unorm) (:bgra8unorm)
          :examples $ []
          :schema $ quote EnumDef
        'TextureFormatScalar $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl TextureFormat JsDictScalar
            .to-js-scalar $ fn (self)
              fn-type $ Fn TextureFormat (-> String)
              match self
                (:rgba8unorm) |rgba8unorm
                (:bgra8unorm) |bgra8unorm
          :examples $ []
          :schema $ quote Impl
        'Extent3D $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Extent3D
            :width Number
            :height Number
            :depth-or-array-layers Number
          :examples $ []
          :schema $ quote StructDef
        'TextureDesc $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct TextureDesc
            :label $ Option String
            :size Extent3D
            :mip-level-count $ Option Number
            :format TextureFormat
            :usage TextureUsage
            :view-formats $ List TextureFormat
            :device GpuDeviceHost
            :raw-extra JsObject
            :on-ready JsCallable
          :examples $ []
          :schema $ quote StructDef
        'encode-desc $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn encode-desc (desc)
            to-js-dict desc
          :examples $ []
          :schema $ quote $ Fn TextureDesc (-> JsObject) (:features :js-ffi)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                _ encode-desc
              , &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.gpu
"#;
  let _guard = crate::program::lock_program_test_state();
  let edn = cirru_edn::parse(snapshot).expect("parse to-js-dict snapshot");
  let mut snap = crate::snapshot::load_snapshot_data(&edn, "calcit.cirru").expect("load to-js-dict snapshot");
  let core = crate::load_core_snapshot().expect("load core snapshot");
  for (core_ns, file) in core.files {
    snap.files.entry(core_ns).or_insert(file);
  }
  let prev = crate::program::PROGRAM_CODE_DATA.read().expect("read program").clone();
  {
    let mut prgm = crate::program::PROGRAM_CODE_DATA.write().expect("write program");
    *prgm = crate::program::extract_program_data(&snap).expect("extract program");
  }
  let warnings = std::cell::RefCell::new(vec![]);
  let call_stack = crate::call_stack::CallStackList::default();
  let typed_result = (|| -> Result<TypedProgram, String> {
    crate::runner::preprocess::ensure_ns_def_compiled("demo.gpu", "main!", &warnings, &call_stack).map_err(|err| err.msg)?;
    let compiled = crate::program::clone_compiled_program_snapshot().expect("clone compiled");
    let ns_set = HashSet::from(["demo.gpu".to_owned()]);
    lower_compiled_program(&compiled, Some(&ns_set))
  })();
  *crate::program::PROGRAM_CODE_DATA.write().expect("restore program") = prev;

  let typed = typed_result.expect("lower to-js-dict typed program");
  let demo = typed.modules.get("demo.gpu").expect("demo.gpu module");
  let enc_def = demo.defs.get("encode-desc").expect("encode-desc def");
  let TypedDefKind::Function(enc_fn) = &enc_def.kind else {
    panic!("expected function def");
  };
  let TypedExprKind::JsHostBoundary(TypedJsHostOp::JsDictEncode { plan, .. }) = &enc_fn.body[0].kind else {
    panic!("expected TypedJsHostOp::JsDictEncode, got: {:?}", enc_fn.body[0].kind);
  };
  let JsDictEncodeNode::Struct { fields, .. } = &plan.nodes[plan.root] else {
    panic!("expected Struct root node");
  };
  let js_keys: Vec<&str> = fields.iter().map(|f| f.js_key.as_ref()).collect();
  assert_eq!(
    js_keys,
    vec![
      "device",
      "format",
      "label",
      "mipLevelCount",
      "onReady",
      "rawExtra",
      "size",
      "usage",
      "viewFormats"
    ]
  );
  let field_node = |key: &str| {
    let f = fields.iter().find(|f| f.js_key.as_ref() == key).expect("field present");
    &plan.nodes[f.value_node]
  };
  assert!(matches!(field_node("label"), JsDictEncodeNode::Option { .. }));
  assert!(matches!(field_node("size"), JsDictEncodeNode::Struct { .. }));
  assert!(matches!(field_node("format"), JsDictEncodeNode::ScalarTrait { .. }));
  assert!(matches!(field_node("usage"), JsDictEncodeNode::ScalarTrait { .. }));
  assert!(matches!(field_node("viewFormats"), JsDictEncodeNode::List { .. }));
  assert!(matches!(field_node("device"), JsDictEncodeNode::Passthrough));
  assert!(matches!(field_node("rawExtra"), JsDictEncodeNode::Passthrough));
  assert!(matches!(field_node("onReady"), JsDictEncodeNode::Passthrough));

  // Pure static-core audit and portable CoreLint must reject JsDictEncode.
  assert!(
    !audit_static_core_ir(&typed).is_clean_static_core(),
    "static-core audit must reject to-js-dict"
  );
  let portable_errs = crate::typed_ir_lint::verify_typed_program(&typed).expect_err("portable CoreLint must reject to-js-dict");
  assert!(
    portable_errs
      .iter()
      .any(|e| e.owner == "demo.gpu/encode-desc" && e.kind == crate::typed_ir_lint::CoreLintErrorKind::JsHostBoundary),
    "expected JsHostBoundary error on encode-desc, got: {portable_errs:?}"
  );

  // Authorized JS-target audit and CoreLint must accept JsDictEncode.
  assert!(
    audit_typed_js_target_ir(&typed).is_clean_static_core(),
    "JS target audit must accept authorized to-js-dict"
  );
  let (_lint_report, js_errs) = crate::typed_ir_lint::lint_typed_program_for_js(&typed);
  assert!(js_errs.is_empty(), "JS target CoreLint must accept to-js-dict, got: {js_errs:?}");
}

#[test]
fn to_js_dict_rejects_missing_js_ffi_and_invalid_field_types() {
  fn compile_case(def_snippet: &str, target: &str) -> Result<(), crate::calcit::CalcitErr> {
    let snapshot = format!(
      r#"{{}} (:package |to-js-dict-reject)
  :entries $ {{}} $ :default
    {{}} (:description |) (:init-fn 'demo.bad/probe) (:mode :js) (:reload-fn 'demo.bad/probe) (:target {target})
      :feature-policy $ {{}} (:dynamic :allow) (:js-ffi :error)
      :modules $ []
      :type-slots $ {{}}
  :files $ {{}} $ 'demo.bad
    %{{}} 'FileEntry
      :defs $ {{}}
        'PlainEnum $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defenum PlainEnum (:a) (:b)
          :examples $ []
          :schema $ quote EnumDef
        'OkStruct $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defstruct OkStruct (:x Number)
          :examples $ []
          :schema $ quote StructDef
        'BadDyn $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defstruct BadDyn (:payload Dynamic)
          :examples $ []
          :schema $ quote StructDef
        'BadFn $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defstruct BadFn (:cb (Fn Number (-> Number)))
          :examples $ []
          :schema $ quote StructDef
        'BadMap $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defstruct BadMap (:m (Map String Number))
          :examples $ []
          :schema $ quote StructDef
        'BadSet $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defstruct BadSet (:s (Set String))
          :examples $ []
          :schema $ quote StructDef
        'BadEnum $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defstruct BadEnum (:e PlainEnum)
          :examples $ []
          :schema $ quote StructDef
        'DupKeys $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defstruct DupKeys (:foo-bar Number) (:fooBar Number)
          :examples $ []
          :schema $ quote StructDef
        'BadListUnion $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defunion BadListUnion String (List Number)
          :examples $ []
          :schema $ quote UnionDef
        'BadMapUnion $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defunion BadMapUnion String (Map String Number)
          :examples $ []
          :schema $ quote UnionDef
        'BadFnUnion $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defunion BadFnUnion String (Fn Number (-> Number))
          :examples $ []
          :schema $ quote UnionDef
        'BadStructUnion $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defunion BadStructUnion String OkStruct
          :examples $ []
          :schema $ quote UnionDef
        'BadEnumUnion $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defunion BadEnumUnion String PlainEnum
          :examples $ []
          :schema $ quote UnionDef
        'WithBadListUnion $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defstruct WithBadListUnion (:v BadListUnion)
          :examples $ []
          :schema $ quote StructDef
        'WithBadMapUnion $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defstruct WithBadMapUnion (:v BadMapUnion)
          :examples $ []
          :schema $ quote StructDef
        'WithBadFnUnion $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defstruct WithBadFnUnion (:v BadFnUnion)
          :examples $ []
          :schema $ quote StructDef
        'WithBadStructUnion $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defstruct WithBadStructUnion (:v BadStructUnion)
          :examples $ []
          :schema $ quote StructDef
        'WithBadEnumUnion $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defstruct WithBadEnumUnion (:v BadEnumUnion)
          :examples $ []
          :schema $ quote StructDef
{def_snippet}
      :ns $ %{{}} 'NsEntry (:doc |)
        :code $ quote $ ns demo.bad
"#
    );
    let _guard = crate::program::lock_program_test_state();
    let edn = cirru_edn::parse(&snapshot).expect("parse reject snapshot");
    let mut snap = crate::snapshot::load_snapshot_data(&edn, "calcit.cirru").expect("load reject snapshot");
    let core = crate::load_core_snapshot().expect("load core snapshot");
    for (core_ns, file) in core.files {
      snap.files.entry(core_ns).or_insert(file);
    }
    let prev = crate::program::PROGRAM_CODE_DATA.read().expect("read program").clone();
    let prev_target = crate::program::active_entry_target();
    {
      let mut prgm = crate::program::PROGRAM_CODE_DATA.write().expect("write program");
      *prgm = crate::program::extract_program_data(&snap).expect("extract program");
    }
    let entry_target = match target {
      ":node" => Some(crate::snapshot::SnapshotTarget::Node),
      ":native" => Some(crate::snapshot::SnapshotTarget::Native),
      ":wasm" => Some(crate::snapshot::SnapshotTarget::Wasm),
      _ => None,
    };
    crate::program::configure_entry_target(entry_target);
    let warnings = std::cell::RefCell::new(vec![]);
    let call_stack = crate::call_stack::CallStackList::default();
    let res = crate::runner::preprocess::ensure_ns_def_compiled("demo.bad", "probe", &warnings, &call_stack).map(|_| ());
    crate::program::configure_entry_target(prev_target);
    *crate::program::PROGRAM_CODE_DATA.write().expect("restore program") = prev;
    res
  }

  // 1. Missing :features :js-ffi
  let err = compile_case(
    r#"        'probe $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn probe (x) (to-js-dict x)
          :examples $ []
          :schema $ quote $ Fn OkStruct (-> JsObject)"#,
    ":node",
  )
  .expect_err("missing :js-ffi must fail");
  assert_eq!(err.code.as_deref(), Some("E_JS_FFI_FEATURE_REQUIRED"), "got: {err:?}");

  // 2. Non-JS target (:native and :wasm)
  for target in [":native", ":wasm"] {
    let err = compile_case(
      r#"        'probe $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn probe (x) (to-js-dict x)
          :examples $ []
          :schema $ quote $ Fn OkStruct (-> JsObject) (:features :js-ffi)"#,
      target,
    )
    .expect_err("non-JS target must fail");
    assert_eq!(err.code.as_deref(), Some("E_TARGET_MISMATCH"), "target {target} got: {err:?}");
  }

  // 3. Invalid field types & top-level non-struct & duplicate camelCase keys
  let bad_cases = [
    ("BadDyn", "dynamic"),
    ("BadFn", "fn"),
    ("BadMap", "map"),
    ("BadSet", "set"),
    ("BadEnum", "JsDictScalar"),
    ("DupKeys", "fooBar"),
    ("Number", "defstruct"),
    ("WithBadListUnion", "unsupported member"),
    ("WithBadMapUnion", "unsupported member"),
    ("WithBadFnUnion", "unsupported member"),
    ("WithBadStructUnion", "unsupported member"),
    ("WithBadEnumUnion", "unsupported member"),
  ];
  for (param_ty, expected_substr) in bad_cases {
    let snippet = format!(
      r#"        'probe $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defn probe (x) (to-js-dict x)
          :examples $ []
          :schema $ quote $ Fn {param_ty} (-> JsObject) (:features :js-ffi)"#
    );
    let err = compile_case(&snippet, ":node").expect_err(&format!("to-js-dict must reject {param_ty}"));
    assert_eq!(
      err.code.as_deref(),
      Some("E_JS_FFI_CONTRACT"),
      "expected E_JS_FFI_CONTRACT for {param_ty}, got: {err:?}"
    );
    assert!(
      err.msg.contains(expected_substr),
      "expected `{expected_substr}` in diagnostic for {param_ty}, got: {}",
      err.msg
    );
  }
}

#[test]
fn cross_namespace_external_trait_method_and_field_types_qualify_in_typed_ir() {
  let _guard = crate::program::lock_program_test_state();
  let src = r#"
{} (:package |demo) (:about |)
  :entries $ {}
    :default $ {} (:init-fn |consumer.gpu/main!) (:reload-fn |consumer.gpu/main!) (:mode :js) (:target :browser) (:modules $ [])
  :files $ {}
    |webgpu.types $ %{} 'FileEntry
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns webgpu.types
      :defs $ {}
        |GpuTexture $ %{} 'CodeEntry (:doc |)
          :code $ quote
            defexternal GpuTexture (:target :browser)
              .destroy! $ Fn GpuTexture (-> Unit)
          :examples $ []
        |GpuQueue $ %{} 'CodeEntry (:doc |)
          :code $ quote
            defexternal GpuQueue (:target :browser)
              .on-submitted-work-done $ Fn GpuQueue (-> (JsPromise Unit))
          :examples $ []
        |GpuCanvasContext $ %{} 'CodeEntry (:doc |)
          :code $ quote
            defexternal GpuCanvasContext (:target :browser)
              .get-current-texture $ Fn GpuCanvasContext (-> GpuTexture)
          :examples $ []
        |GpuDevice $ %{} 'CodeEntry (:doc |)
          :code $ quote
            defexternal GpuDevice (:target :browser)
              :queue GpuQueue
              .create-texture $ Fn GpuDevice JsObject (-> GpuTexture)
          :examples $ []
    |consumer.gpu $ %{} 'FileEntry
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote
          ns consumer.gpu
            :require
              webgpu.types :as wgpu
      :defs $ {}
        |clear-canvas! $ %{} 'CodeEntry (:doc |)
          :code $ quote
            defn clear-canvas! (ctx dev desc)
              let
                  tex (.get-current-texture ctx)
                  tex2 (.create-texture dev desc)
                  q (.-queue dev)
                .destroy! tex
                .destroy! tex2
                let ((_ (.on-submitted-work-done q))) &unit
          :examples $ []
          :schema $ quote $ Fn wgpu/GpuCanvasContext wgpu/GpuDevice JsObject (-> Unit) (:features :js-ffi)
        |main! $ %{} 'CodeEntry (:doc |)
          :code $ quote
            defn main! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
"#;
  let edn = cirru_edn::parse(src).expect("parse edn");
  let mut snap = crate::snapshot::load_snapshot_data(&edn, "cross_ns_ext.cirru").expect("load snap");
  let core = crate::load_core_snapshot().expect("load core snapshot");
  for (core_ns, file) in core.files {
    snap.files.entry(core_ns).or_insert(file);
  }
  let prev = crate::program::PROGRAM_CODE_DATA.read().expect("read program").clone();
  let prev_target = crate::program::active_entry_target();
  {
    let mut prgm = crate::program::PROGRAM_CODE_DATA.write().expect("write program");
    *prgm = crate::program::extract_program_data(&snap).expect("extract program");
  }
  crate::program::configure_entry_target(Some(crate::snapshot::SnapshotTarget::Browser));
  let warnings = std::cell::RefCell::new(vec![]);
  let call_stack = crate::call_stack::CallStackList::default();
  let project_ns: HashSet<String> = HashSet::from(["webgpu.types".to_owned(), "consumer.gpu".to_owned()]);
  let ir_result = (|| -> Result<TypedProgram, String> {
    crate::runner::preprocess::ensure_ns_def_compiled("consumer.gpu", "clear-canvas!", &warnings, &call_stack)
      .map_err(|err| err.msg)?;
    let compiled = crate::program::clone_compiled_program_snapshot().expect("clone compiled");
    lower_compiled_program(&compiled, Some(&project_ns))
  })();
  crate::program::configure_entry_target(prev_target);
  *crate::program::PROGRAM_CODE_DATA.write().expect("restore program") = prev;

  let ir = ir_result.expect("lower cross-ns external trait caller to Typed Core IR");
  let (_report, errors) = crate::typed_ir_lint::lint_typed_program_for_js(&ir);
  assert!(
    errors.is_empty(),
    "CoreLint must accept cross-namespace external trait method/field return types, got: {errors:#?}"
  );
}

#[test]
fn trait_callable_field_preserves_lexical_generics_while_qualifying_nominal_refs() {
  let _guard = crate::program::lock_program_test_state();
  let src = r#"
{} (:package |demo) (:about |)
  :entries $ {}
    :default $ {} (:init-fn |demo.callable/main!) (:reload-fn |demo.callable/main!) (:mode :js) (:target :browser) (:modules $ [])
  :files $ {}
    |demo.callable $ %{} 'FileEntry
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.callable
      :defs $ {}
        |T $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct T (:x Number)
          :examples $ []
        |Item $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Item (:id String)
          :examples $ []
        |Host $ %{} 'CodeEntry (:doc |)
          :code $ quote
            defexternal Host (:target :browser)
              :map-fn $ :: 'Fn $ {} (:generics $ [] 'T) (:args $ [] T Item) (:return T)
          :examples $ []
        |main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
"#;
  let edn = cirru_edn::parse(src).expect("parse edn");
  let mut snap = crate::snapshot::load_snapshot_data(&edn, "callable_field_generics.cirru").expect("load snap");
  let core = crate::load_core_snapshot().expect("load core snapshot");
  for (core_ns, file) in core.files {
    snap.files.entry(core_ns).or_insert(file);
  }
  let prev = crate::program::PROGRAM_CODE_DATA.read().expect("read program").clone();
  {
    let mut prgm = crate::program::PROGRAM_CODE_DATA.write().expect("write program");
    *prgm = crate::program::extract_program_data(&snap).expect("extract program");
  }
  let trait_def = crate::runner::preprocess::lookup_source_backed_trait_def("demo.callable", "Host");
  *crate::program::PROGRAM_CODE_DATA.write().expect("restore program") = prev;

  let trait_def = trait_def.expect("Host trait should parse from source");
  let field_idx = trait_def.field_index("map-fn").expect("Host should declare :map-fn field");
  let field_ty = &trait_def.method_types[field_idx];
  let CalcitTypeAnnotation::Fn(sig) = field_ty.as_ref() else {
    panic!("expected Fn field schema, got: {field_ty:?}");
  };
  assert!(
    matches!(sig.arg_types.first().map(AsRef::as_ref), Some(CalcitTypeAnnotation::TypeVar(v)) if v.as_ref() == "T"),
    "generic arg T must remain TypeVar(T), got: {:?}",
    sig.arg_types.first()
  );
  assert!(
    matches!(sig.arg_types.get(1).map(AsRef::as_ref), Some(CalcitTypeAnnotation::Struct(s, _)) if s.definition_ref.as_deref() == Some("demo.callable/Item")),
    "nominal arg Item must resolve to demo.callable/Item, got: {:?}",
    sig.arg_types.get(1)
  );
  assert!(
    matches!(sig.return_type.as_ref(), CalcitTypeAnnotation::TypeVar(v) if v.as_ref() == "T"),
    "generic return T must remain TypeVar(T), got: {:?}",
    sig.return_type
  );
}

#[test]
fn bidirectional_inline_fn_lowers_concrete_types_in_typed_ir() {
  let snapshot = r#"{} (:package |bidir-typed-ir)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.bidir/main!) (:mode :js) (:reload-fn 'demo.bidir/main!) (:target :browser)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.bidir
    %{} 'FileEntry
      :defs $ {}
        '*counter $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defref *counter 0
          :schema $ quote $ Ref Number
        'Event $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defstruct Event (:value String)
          :schema $ quote StructDef
        'WebOp $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defenum WebOp (:states (List String) String) (:noop)
          :schema $ quote EnumDef
        'Dispatch $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ deftype Dispatch (Fn WebOp (-> Unit) (:features :io :state))
        'DomProps $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defstruct DomProps
            :on-click $ Option (Fn Event Dispatch (-> Unit) (:features :io :state))
          :schema $ quote StructDef
        'register-handler $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn register-handler (f) &unit
          :schema $ quote $ Fn (Fn Number String (-> Unit) (:features :io :state)) (-> Unit)
        'bind-state-op $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn bind-state-op (state mk)
            mk ([] |a) state
          :schema $ quote $ Fn S (Fn (List String) S (-> O)) (-> O) (:generics S O)
        'build-click $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn build-click ()
            DomProps :on-click $ Some $ fn (e d!)
              d! $ WebOp :states ([] |a) (:value e)
          :schema $ quote $ Fn (-> DomProps)
        'build-hof $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn build-hof ()
            register-handler $ fn (n s)
              let ((_args (get-args)) (_len (.len s)))
                reset! *counter n
                , &unit
          :schema $ quote $ Fn (-> Unit)
        'build-generic $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn build-generic ()
            bind-state-op |hello $ fn (cursor next-state)
              WebOp :states cursor next-state
          :schema $ quote $ Fn (-> WebOp)
        'main! $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn main! ()
            let
                _ $ build-click
                _ $ build-hof
                _ $ build-generic
              , &unit
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.bidir
"#;
  let _guard = crate::program::lock_program_test_state();
  let edn = cirru_edn::parse(snapshot).expect("parse bidir snapshot");
  let mut snap = crate::snapshot::load_snapshot_data(&edn, "calcit.cirru").expect("load bidir snapshot");
  let core = crate::load_core_snapshot().expect("load core snapshot");
  for (core_ns, file) in core.files {
    snap.files.entry(core_ns).or_insert(file);
  }
  let prev = crate::program::PROGRAM_CODE_DATA.read().expect("read program").clone();
  {
    let mut prgm = crate::program::PROGRAM_CODE_DATA.write().expect("write program");
    *prgm = crate::program::extract_program_data(&snap).expect("extract program");
  }
  let warnings = std::cell::RefCell::new(vec![]);
  let call_stack = crate::call_stack::CallStackList::default();
  let typed_result = (|| -> Result<TypedProgram, String> {
    crate::runner::preprocess::ensure_ns_def_compiled("demo.bidir", "main!", &warnings, &call_stack).map_err(|err| err.msg)?;
    let compiled = crate::program::clone_compiled_program_snapshot().expect("clone compiled");
    let ns_set = HashSet::from(["demo.bidir".to_owned()]);
    lower_compiled_program(&compiled, Some(&ns_set))
  })();
  *crate::program::PROGRAM_CODE_DATA.write().expect("restore program") = prev;

  let demo_warnings: Vec<_> = warnings
    .borrow()
    .iter()
    .filter(|w| w.location().ns.as_ref() == "demo.bidir")
    .cloned()
    .collect();
  assert!(
    demo_warnings.is_empty(),
    "expected 0 demo.bidir preprocess warnings, got: {demo_warnings:?}"
  );
  let typed = typed_result.expect("lower bidir typed program");
  let audit = audit_static_core_ir(&typed);
  assert!(
    audit.is_clean_static_core(),
    "unannotated inline callbacks must not erase to Dynamic in typed-ir, got: {audit:?}"
  );
  let (_lint_report, js_errs) = crate::typed_ir_lint::lint_typed_program_for_js(&typed);
  assert!(
    js_errs.is_empty(),
    "JS target CoreLint must accept bidirectional inline callbacks, got: {js_errs:?}"
  );
}

#[test]
fn desugars_list_foldable_trait_call_and_direct_foldl_to_native_list_foldl() {
  use crate::calcit::{CORE_NS, CalcitProc};
  let num_ty = Arc::new(CalcitTypeAnnotation::Number);
  let list_num_ty = Arc::new(CalcitTypeAnnotation::List(num_ty.clone()));
  let set_num_ty = Arc::new(CalcitTypeAnnotation::Set(num_ty.clone()));
  let fn_ty = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    arg_types: vec![num_ty.clone(), num_ty.clone()],
    rest_type: None,
    return_type: num_ty.clone(),
    fn_kind: crate::calcit::SchemaKind::Fn,
    features: Arc::new(HashSet::new()),
    runtime_arity: None,
    open_reason: Default::default(),
    guard: None,
    cases: Arc::new(vec![]),
  })));
  let make_cb = || {
    TypedExpr::new(
      fn_ty.clone(),
      TypedExprKind::Lambda(TypedFn {
        params: vec![
          TypedParam {
            sym: Arc::from("acc"),
            idx: 1,
            ty: num_ty.clone(),
          },
          TypedParam {
            sym: Arc::from("x"),
            idx: 2,
            ty: num_ty.clone(),
          },
        ],
        rest_param: None,
        return_ty: num_ty.clone(),
        body: vec![TypedExpr::new(
          num_ty.clone(),
          TypedExprKind::CallProc {
            proc: CalcitProc::NativeAdd,
            args: vec![
              TypedExpr::new(
                num_ty.clone(),
                TypedExprKind::Local {
                  sym: Arc::from("acc"),
                  idx: 1,
                },
              ),
              TypedExpr::new(
                num_ty.clone(),
                TypedExprKind::Local {
                  sym: Arc::from("x"),
                  idx: 2,
                },
              ),
            ],
          },
        )],
        is_async: false,
        export_kind: TypedExportKind::Normal,
      }),
    )
  };
  let xs_list = TypedExpr::new(
    list_num_ty,
    TypedExprKind::Local {
      sym: Arc::from("xs"),
      idx: 0,
    },
  );
  let xs_set = TypedExpr::new(
    set_num_ty,
    TypedExprKind::Local {
      sym: Arc::from("s"),
      idx: 0,
    },
  );
  let zero = TypedExpr::new(num_ty.clone(), TypedExprKind::Literal(TypedLiteral::Number(0.0)));
  let trait_ref = TypedExpr::new(
    Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/Foldable"), Arc::new(vec![]))),
    TypedExprKind::GlobalRef {
      ns: Arc::from(CORE_NS),
      def: Arc::from("Foldable"),
      def_id: None,
    },
  );

  let core_foldable = Arc::new(crate::calcit::CalcitTrait::new_reference("calcit.core/Foldable"));
  let custom_foldable = Arc::new(crate::calcit::CalcitTrait::new_reference("app.custom/Foldable"));

  // 1. TraitCall(.foldl) and TraitCall(.fold) on List<Number> with resolved calcit.core/Foldable lower to NativeListFoldl.
  for method in ["foldl", "fold"] {
    let mut expr = TypedExpr::new(
      num_ty.clone(),
      TypedExprKind::TraitCall {
        trait_ref: Box::new(trait_ref.clone()),
        trait_def: Some(core_foldable.clone()),
        method: EdnTag::new(method),
        receiver: Box::new(xs_list.clone()),
        args: vec![zero.clone(), make_cb()],
      },
    );
    desugar::desugar_typed_expr(&mut expr);
    assert!(
      matches!(
        &expr.kind,
        TypedExprKind::CallProc {
          proc: CalcitProc::NativeListFoldl,
          args,
        } if args.len() == 3
      ),
      "TraitCall(.{method}) on List<T> with calcit.core/Foldable must lower to NativeListFoldl, got: {:?}",
      expr.kind
    );
  }

  // 1b. Missing / custom user trait or computed trait_ref (`trait_def: None` or side-effecting trait_ref) must NOT shortcut.
  let mut custom_trait_call = TypedExpr::new(
    num_ty.clone(),
    TypedExprKind::TraitCall {
      trait_ref: Box::new(trait_ref.clone()),
      trait_def: Some(custom_foldable),
      method: EdnTag::new("foldl"),
      receiver: Box::new(xs_list.clone()),
      args: vec![zero.clone(), make_cb()],
    },
  );
  desugar::desugar_typed_expr(&mut custom_trait_call);
  assert!(
    matches!(custom_trait_call.kind, TypedExprKind::TraitCall { .. }),
    "TraitCall(.foldl) on custom non-core trait must remain TraitCall, got: {:?}",
    custom_trait_call.kind
  );

  let computed_trait_ref = TypedExpr::new(
    Arc::new(CalcitTypeAnnotation::Dynamic),
    TypedExprKind::CallDirect {
      callee_ns: Arc::from("app.custom"),
      callee_def: Arc::from("get-trait-with-effect!"),
      args: vec![],
    },
  );
  let mut computed_trait_call = TypedExpr::new(
    num_ty.clone(),
    TypedExprKind::TraitCall {
      trait_ref: Box::new(computed_trait_ref.clone()),
      trait_def: None,
      method: EdnTag::new("foldl"),
      receiver: Box::new(xs_list.clone()),
      args: vec![zero.clone(), make_cb()],
    },
  );
  desugar::desugar_typed_expr(&mut computed_trait_call);
  assert!(
    matches!(computed_trait_call.kind, TypedExprKind::TraitCall { .. }),
    "TraitCall(.foldl) with trait_def: None must remain TraitCall so trait_ref evaluates, got: {:?}",
    computed_trait_call.kind
  );

  let mut effectful_core_trait_call = TypedExpr::new(
    num_ty.clone(),
    TypedExprKind::TraitCall {
      trait_ref: Box::new(computed_trait_ref),
      trait_def: Some(core_foldable),
      method: EdnTag::new("foldl"),
      receiver: Box::new(xs_list.clone()),
      args: vec![zero.clone(), make_cb()],
    },
  );
  desugar::desugar_typed_expr(&mut effectful_core_trait_call);
  assert!(
    matches!(effectful_core_trait_call.kind, TypedExprKind::TraitCall { .. }),
    "TraitCall(.foldl) with side-effecting trait_ref must remain TraitCall, got: {:?}",
    effectful_core_trait_call.kind
  );

  // 1c. CallProc(Foldl) on concrete non-List receiver (Option/Enum, Set) lowers to CallMethod(..., "foldl", ...),
  //     while List<Number> and Dynamic still canonicalize to NativeListFoldl.
  let opt_enum_def = Arc::new(
    crate::calcit::CalcitEnumDef::from_struct(crate::calcit::CalcitStructValue::from_values(
      Arc::new(crate::calcit::CalcitStructDef::from_fields(
        EdnTag::new("Option"),
        vec![EdnTag::new("some"), EdnTag::new("none")],
      )),
      vec![
        crate::calcit::Calcit::from(vec![crate::calcit::Calcit::tag("dynamic")]),
        crate::calcit::Calcit::Nil,
      ],
    ))
    .expect("valid Option enum"),
  );
  let opt_val = TypedExpr::new(
    Arc::new(CalcitTypeAnnotation::Enum(opt_enum_def, Arc::new(vec![num_ty.clone()]))),
    TypedExprKind::Local {
      sym: Arc::from("opt"),
      idx: 4,
    },
  );
  let mut opt_foldl = TypedExpr::new(
    num_ty.clone(),
    TypedExprKind::CallProc {
      proc: CalcitProc::Foldl,
      args: vec![opt_val, zero.clone(), make_cb()],
    },
  );
  desugar::desugar_typed_expr(&mut opt_foldl);
  assert!(
    matches!(
      &opt_foldl.kind,
      TypedExprKind::CallMethod { method, args, .. } if method.as_ref() == "foldl" && args.len() == 2
    ),
    "CallProc(Foldl) on Option<Number> must lower to CallMethod(.foldl), got: {:?}",
    opt_foldl.kind
  );

  // Symbolic `TypeRef` such as `'Option<:number>` (produced by `(the (Option Number) None)`)
  // must also lower `CallProc(Foldl)` and `CallDirect(calcit.core/foldl)` to `CallMethod(.foldl)`.
  let opt_typeref_val = TypedExpr::new(
    Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("Option"), Arc::new(vec![num_ty.clone()]))),
    TypedExprKind::Local {
      sym: Arc::from("opt_none"),
      idx: 6,
    },
  );
  let mut opt_typeref_foldl = TypedExpr::new(
    num_ty.clone(),
    TypedExprKind::CallProc {
      proc: CalcitProc::Foldl,
      args: vec![opt_typeref_val.clone(), zero.clone(), make_cb()],
    },
  );
  desugar::desugar_typed_expr(&mut opt_typeref_foldl);
  assert!(
    matches!(
      &opt_typeref_foldl.kind,
      TypedExprKind::CallMethod { method, args, .. } if method.as_ref() == "foldl" && args.len() == 2
    ),
    "CallProc(Foldl) on TypeRef('Option<:number>) must lower to CallMethod(.foldl), got: {:?}",
    opt_typeref_foldl.kind
  );

  let mut opt_direct_foldl = TypedExpr::new(
    num_ty.clone(),
    TypedExprKind::CallDirect {
      callee_ns: Arc::from(CORE_NS),
      callee_def: Arc::from("foldl"),
      args: vec![opt_typeref_val, zero.clone(), make_cb()],
    },
  );
  desugar::desugar_typed_expr(&mut opt_direct_foldl);
  assert!(
    matches!(
      &opt_direct_foldl.kind,
      TypedExprKind::CallMethod { method, args, .. } if method.as_ref() == "foldl" && args.len() == 2
    ),
    "CallDirect(calcit.core/foldl) on TypeRef('Option<:number>) must lower to CallMethod(.foldl), got: {:?}",
    opt_direct_foldl.kind
  );

  let mut set_proc_foldl = TypedExpr::new(
    num_ty.clone(),
    TypedExprKind::CallProc {
      proc: CalcitProc::Foldl,
      args: vec![xs_set.clone(), zero.clone(), make_cb()],
    },
  );
  desugar::desugar_typed_expr(&mut set_proc_foldl);
  assert!(
    matches!(
      &set_proc_foldl.kind,
      TypedExprKind::CallMethod { method, args, .. } if method.as_ref() == "foldl" && args.len() == 2
    ),
    "CallProc(Foldl) on Set<Number> must lower to CallMethod(.foldl), got: {:?}",
    set_proc_foldl.kind
  );

  let mut list_proc_foldl = TypedExpr::new(
    num_ty.clone(),
    TypedExprKind::CallProc {
      proc: CalcitProc::Foldl,
      args: vec![xs_list.clone(), zero.clone(), make_cb()],
    },
  );
  desugar::desugar_typed_expr(&mut list_proc_foldl);
  assert!(
    matches!(
      &list_proc_foldl.kind,
      TypedExprKind::CallProc {
        proc: CalcitProc::NativeListFoldl,
        args,
      } if args.len() == 3
    ),
    "CallProc(Foldl) on List<Number> must canonicalize to NativeListFoldl, got: {:?}",
    list_proc_foldl.kind
  );

  let dyn_val = TypedExpr::new(
    Arc::new(CalcitTypeAnnotation::Dynamic),
    TypedExprKind::Local {
      sym: Arc::from("dyn_xs"),
      idx: 5,
    },
  );
  let mut dyn_proc_foldl = TypedExpr::new(
    num_ty.clone(),
    TypedExprKind::CallProc {
      proc: CalcitProc::Foldl,
      args: vec![dyn_val, zero.clone(), make_cb()],
    },
  );
  desugar::desugar_typed_expr(&mut dyn_proc_foldl);
  assert!(
    matches!(
      &dyn_proc_foldl.kind,
      TypedExprKind::CallProc {
        proc: CalcitProc::NativeListFoldl,
        args,
      } if args.len() == 3
    ),
    "CallProc(Foldl) on Dynamic must canonicalize to NativeListFoldl, got: {:?}",
    dyn_proc_foldl.kind
  );

  // 2. CallDirect("calcit.core", "foldl" | "fold", 3) on List<Number> lowers to NativeListFoldl.
  for def_name in ["foldl", "fold"] {
    let mut expr = TypedExpr::new(
      num_ty.clone(),
      TypedExprKind::CallDirect {
        callee_ns: Arc::from(CORE_NS),
        callee_def: Arc::from(def_name),
        args: vec![xs_list.clone(), zero.clone(), make_cb()],
      },
    );
    desugar::desugar_typed_expr(&mut expr);
    assert!(
      matches!(
        &expr.kind,
        TypedExprKind::CallProc {
          proc: CalcitProc::NativeListFoldl,
          args,
        } if args.len() == 3
      ),
      "CallDirect(calcit.core/{def_name}) on List<T> must lower to NativeListFoldl, got: {:?}",
      expr.kind
    );
  }

  // 3. Non-List receivers (Set<Number>) must NOT be lowered to NativeListFoldl.
  let mut set_trait_call = TypedExpr::new(
    num_ty.clone(),
    TypedExprKind::TraitCall {
      trait_ref: Box::new(trait_ref),
      trait_def: None,
      method: EdnTag::new("foldl"),
      receiver: Box::new(xs_set.clone()),
      args: vec![zero.clone(), make_cb()],
    },
  );
  desugar::desugar_typed_expr(&mut set_trait_call);
  assert!(
    matches!(set_trait_call.kind, TypedExprKind::TraitCall { .. }),
    "TraitCall(.foldl) on Set<T> must remain TraitCall"
  );

  let mut set_direct_call = TypedExpr::new(
    num_ty.clone(),
    TypedExprKind::CallDirect {
      callee_ns: Arc::from(CORE_NS),
      callee_def: Arc::from("fold"),
      args: vec![xs_set, zero, make_cb()],
    },
  );
  desugar::desugar_typed_expr(&mut set_direct_call);
  assert!(
    matches!(set_direct_call.kind, TypedExprKind::CallDirect { .. }),
    "CallDirect(calcit.core/fold) on Set<T> must remain CallDirect, got: {:?}",
    set_direct_call.kind
  );
}

#[test]
fn fresh_local_alloc_starts_above_max_and_never_wraps() {
  let num_ty = Arc::new(CalcitTypeAnnotation::Number);
  let def = TypedDef {
    ns: Arc::from("demo"),
    name: Arc::from("f"),
    schema: num_ty.clone(),
    effects: TypedEffects::default(),
    kind: TypedDefKind::Function(TypedFn {
      params: vec![TypedParam {
        sym: Arc::from("a"),
        idx: 52_000,
        ty: num_ty.clone(),
      }],
      rest_param: None,
      return_ty: num_ty.clone(),
      body: vec![TypedExpr::new(
        num_ty.clone(),
        TypedExprKind::Let {
          binding: TypedParam {
            sym: Arc::from("b"),
            idx: 52_010,
            ty: num_ty.clone(),
          },
          init: Box::new(TypedExpr::new(num_ty.clone(), TypedExprKind::Literal(TypedLiteral::Number(1.0)))),
          body: vec![TypedExpr::new(
            num_ty.clone(),
            TypedExprKind::Local {
              sym: Arc::from("b"),
              idx: 52_010,
            },
          )],
        },
      )],
      is_async: false,
      export_kind: TypedExportKind::Normal,
    }),
  };

  let mut alloc = FreshLocalAlloc::for_def(&def);
  assert!(alloc.has_capacity(10));
  assert_eq!(alloc.alloc(), Some(52_011));
  assert_eq!(alloc.alloc(), Some(52_012));

  // Verify checked overflow at u16::MAX (never wraps to 0).
  let max_expr = TypedExpr::new(
    num_ty,
    TypedExprKind::Local {
      sym: Arc::from("hi"),
      idx: u16::MAX,
    },
  );
  let mut exhausted = FreshLocalAlloc::for_expr(&max_expr);
  assert!(!exhausted.has_capacity(1));
  assert!(exhausted.has_capacity(0));
  assert_eq!(exhausted.alloc(), None);
}

#[test]
fn desugar_to_list_on_static_list_and_alias_is_zero_cost_identity() {
  let num_ty = Arc::new(CalcitTypeAnnotation::Number);
  let list_num_ty = Arc::new(CalcitTypeAnnotation::List(num_ty.clone()));
  let set_num_ty = Arc::new(CalcitTypeAnnotation::Set(num_ty.clone()));
  let map_ty = Arc::new(CalcitTypeAnnotation::Map(Arc::new(CalcitTypeAnnotation::Tag), num_ty.clone()));
  let tuple_ty = Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![
    num_ty.clone(),
    Arc::new(CalcitTypeAnnotation::String),
  ])));

  let xs_list = TypedExpr::new(
    list_num_ty.clone(),
    TypedExprKind::Local {
      sym: Arc::from("xs"),
      idx: 0,
    },
  );
  let mut method_call = TypedExpr::new(
    list_num_ty.clone(),
    TypedExprKind::CallMethod {
      receiver: Box::new(xs_list.clone()),
      method: Arc::from("to-list"),
      args: vec![],
    },
  );
  desugar::desugar_typed_expr(&mut method_call);
  assert!(
    matches!(&method_call.kind, TypedExprKind::Local { sym, idx: 0 } if sym.as_ref() == "xs"),
    "CallMethod(.to-list) on List<T> must lower to *receiver, got: {:?}",
    method_call.kind
  );

  let mut trait_call = TypedExpr::new(
    list_num_ty.clone(),
    TypedExprKind::TraitCall {
      trait_ref: Box::new(TypedExpr::new(
        DYNAMIC_TYPE.clone(),
        TypedExprKind::GlobalRef {
          ns: Arc::from(CORE_NS),
          def: Arc::from("ToList"),
          def_id: None,
        },
      )),
      trait_def: None,
      receiver: Box::new(xs_list.clone()),
      method: EdnTag::new("to-list"),
      args: vec![],
    },
  );
  desugar::desugar_typed_expr(&mut trait_call);
  assert!(
    matches!(&trait_call.kind, TypedExprKind::Local { sym, idx: 0 } if sym.as_ref() == "xs"),
    "TraitCall(.to-list) on List<T> must lower to *receiver, got: {:?}",
    trait_call.kind
  );

  // Extra argument on `.to-list` must NOT be lowered to identity.
  let mut extra_arg_call = TypedExpr::new(
    list_num_ty.clone(),
    TypedExprKind::CallMethod {
      receiver: Box::new(xs_list),
      method: Arc::from("to-list"),
      args: vec![TypedExpr::new(num_ty.clone(), TypedExprKind::Literal(TypedLiteral::Number(1.0)))],
    },
  );
  desugar::desugar_typed_expr(&mut extra_arg_call);
  assert!(
    matches!(extra_arg_call.kind, TypedExprKind::CallMethod { .. }),
    "CallMethod(.to-list) with extra args must stay CallMethod, got: {:?}",
    extra_arg_call.kind
  );

  // Non-list receivers (`Set`, `Map`, `Tuple`, `Dynamic`) must remain CallMethod / TraitCall.
  for non_list_ty in [set_num_ty.clone(), map_ty, tuple_ty, DYNAMIC_TYPE.clone()] {
    let recv = TypedExpr::new(
      non_list_ty.clone(),
      TypedExprKind::Local {
        sym: Arc::from("coll"),
        idx: 1,
      },
    );
    let mut call = TypedExpr::new(
      list_num_ty.clone(),
      TypedExprKind::CallMethod {
        receiver: Box::new(recv),
        method: Arc::from("to-list"),
        args: vec![],
      },
    );
    desugar::desugar_typed_expr(&mut call);
    assert!(
      matches!(call.kind, TypedExprKind::CallMethod { .. }),
      "CallMethod(.to-list) on {non_list_ty:?} must remain CallMethod, got: {:?}",
      call.kind
    );
  }

  let mut set_trait_call = TypedExpr::new(
    list_num_ty.clone(),
    TypedExprKind::TraitCall {
      trait_ref: Box::new(TypedExpr::new(
        DYNAMIC_TYPE.clone(),
        TypedExprKind::GlobalRef {
          ns: Arc::from(CORE_NS),
          def: Arc::from("ToList"),
          def_id: None,
        },
      )),
      trait_def: None,
      receiver: Box::new(TypedExpr::new(
        set_num_ty,
        TypedExprKind::Local {
          sym: Arc::from("s"),
          idx: 2,
        },
      )),
      method: EdnTag::new("to-list"),
      args: vec![],
    },
  );
  desugar::desugar_typed_expr(&mut set_trait_call);
  assert!(
    matches!(set_trait_call.kind, TypedExprKind::TraitCall { .. }),
    "TraitCall(.to-list) on Set<T> must remain TraitCall, got: {:?}",
    set_trait_call.kind
  );

  // Schema alias (`deftype NumList (List Number)`) expanding to `List<Number>` must also lower
  // `.to-list` to `*receiver` after `expand_schema_alias`.
  let _guard = program::lock_program_test_state();
  let alias_snap = r#"{} (:package |demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.to-list/use-alias) (:mode :native) (:reload-fn 'demo.to-list/use-alias)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.to-list
    %{} 'FileEntry
      :defs $ {}
        'NumList $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftype NumList $ List Number
          :examples $ []
          :schema nil
        'use-alias $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn use-alias (xs)
            .to-list xs
          :examples $ []
          :schema $ quote $ Fn NumList (-> (List Number))
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.to-list
"#;
  let mut alias_prog = compile_and_lower_snapshot(alias_snap, "demo.to-list", &["NumList", "use-alias"]);
  desugar_typed_program(&mut alias_prog);
  let use_alias_def = &alias_prog.modules["demo.to-list"].defs["use-alias"];
  let TypedDefKind::Function(use_alias_fn) = &use_alias_def.kind else {
    panic!("expected Function for demo.to-list/use-alias");
  };
  assert!(
    !use_alias_fn.body.iter().any(|e| {
      expr_contains(e, &|node| {
        matches!(node.kind, TypedExprKind::CallMethod { .. } | TypedExprKind::TraitCall { .. })
      })
    }),
    "desugared `(.to-list xs)` on NumList alias must not retain CallMethod/TraitCall, got: {:?}",
    use_alias_fn.body
  );
  assert!(
    matches!(
      use_alias_fn.body.last().map(|e| &e.kind),
      Some(TypedExprKind::Local { sym, .. }) if sym.as_ref() == "xs"
    ),
    "desugared `(.to-list xs)` on NumList alias must lower directly to Local(xs), got: {:?}",
    use_alias_fn.body
  );
}

#[test]
fn unified_reachability_collector_preserves_mode_semantics() {
  let num_ty = Arc::new(CalcitTypeAnnotation::Number);
  let make_fn_def = |ns: &str, name: &str, body: Vec<TypedExpr>| TypedDef {
    ns: Arc::from(ns),
    name: Arc::from(name),
    schema: num_ty.clone(),
    effects: TypedEffects::default(),
    kind: TypedDefKind::Function(TypedFn {
      params: vec![],
      rest_param: None,
      return_ty: num_ty.clone(),
      body,
      is_async: false,
      export_kind: TypedExportKind::Normal,
    }),
  };
  let call_direct = |ns: &str, def: &str| {
    TypedExpr::new(
      num_ty.clone(),
      TypedExprKind::CallDirect {
        callee_ns: Arc::from(ns),
        callee_def: Arc::from(def),
        args: vec![],
      },
    )
  };

  let point_struct = Arc::new(CalcitStructDef {
    name: EdnTag::new("Point"),
    fields: Arc::new(vec![EdnTag::new("x")]),
    declaration_fields: None,
    field_types: Arc::new(vec![num_ty.clone()]),
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    field_defaults: Arc::new(vec![]),
    impls: vec![],
    definition_ref: Some(Arc::from("app.main/Point")),
  });

  let mut app_defs = BTreeMap::new();
  app_defs.insert(
    Arc::from("entry"),
    make_fn_def(
      "app.main",
      "entry",
      vec![
        TypedExpr::new(
          Arc::new(CalcitTypeAnnotation::Struct(point_struct.clone(), Arc::new(vec![]))),
          TypedExprKind::StructConstruct {
            struct_def: Some(point_struct.clone()),
            fields: vec![(
              EdnTag::new("x"),
              TypedExpr::new(num_ty.clone(), TypedExprKind::Literal(TypedLiteral::Number(1.0))),
            )],
          },
        ),
        call_direct("app.main", "helper"),
      ],
    ),
  );
  app_defs.insert(
    Arc::from("helper"),
    make_fn_def(
      "app.main",
      "helper",
      vec![call_direct(CORE_NS, "map"), call_direct(CORE_NS, "List:impl-foo")],
    ),
  );
  app_defs.insert(
    Arc::from("unused"),
    make_fn_def(
      "app.main",
      "unused",
      vec![TypedExpr::new(num_ty.clone(), TypedExprKind::Literal(TypedLiteral::Number(0.0)))],
    ),
  );
  app_defs.insert(
    Arc::from("Point"),
    TypedDef {
      ns: Arc::from("app.main"),
      name: Arc::from("Point"),
      schema: Arc::new(CalcitTypeAnnotation::StructDef(point_struct.clone())),
      effects: TypedEffects::default(),
      kind: TypedDefKind::StructDef(point_struct),
    },
  );
  app_defs.insert(
    Arc::from("PointImpl"),
    TypedDef {
      ns: Arc::from("app.main"),
      name: Arc::from("PointImpl"),
      schema: DYNAMIC_TYPE.clone(),
      effects: TypedEffects::default(),
      kind: TypedDefKind::ImplDef(TypedImplDef {
        name: EdnTag::new("PointImpl"),
        origin: None,
        methods: vec![(EdnTag::new("run"), call_direct("app.main", "impl-dep"))],
      }),
    },
  );
  app_defs.insert(
    Arc::from("impl-dep"),
    make_fn_def(
      "app.main",
      "impl-dep",
      vec![TypedExpr::new(num_ty.clone(), TypedExprKind::Literal(TypedLiteral::Number(7.0)))],
    ),
  );

  let mut core_defs = BTreeMap::new();
  core_defs.insert(
    Arc::from("&calcit:test:0"),
    make_fn_def(
      CORE_NS,
      "&calcit:test:0",
      vec![
        call_direct(CORE_NS, "map"),
        call_direct(CORE_NS, "List:impl-foo"),
        call_direct("app.main", "helper"),
      ],
    ),
  );
  core_defs.insert(
    Arc::from("map"),
    make_fn_def(
      CORE_NS,
      "map",
      vec![TypedExpr::new(num_ty.clone(), TypedExprKind::Literal(TypedLiteral::Number(2.0)))],
    ),
  );
  core_defs.insert(
    Arc::from("List:impl-foo"),
    make_fn_def(
      CORE_NS,
      "List:impl-foo",
      vec![TypedExpr::new(num_ty.clone(), TypedExprKind::Literal(TypedLiteral::Number(3.0)))],
    ),
  );
  core_defs.insert(
    Arc::from("CoreImpl"),
    TypedDef {
      ns: Arc::from(CORE_NS),
      name: Arc::from("CoreImpl"),
      schema: DYNAMIC_TYPE.clone(),
      effects: TypedEffects::default(),
      kind: TypedDefKind::ImplDef(TypedImplDef {
        name: EdnTag::new("CoreImpl"),
        origin: None,
        methods: vec![],
      }),
    },
  );

  let mut modules = BTreeMap::new();
  modules.insert(
    Arc::from("app.main"),
    TypedModule {
      namespace: Arc::from("app.main"),
      defs: app_defs,
    },
  );
  modules.insert(
    Arc::from(CORE_NS),
    TypedModule {
      namespace: Arc::from(CORE_NS),
      defs: core_defs,
    },
  );
  let program = TypedProgram {
    modules,
    external_schemas: BTreeMap::new(),
  };

  let key = |ns: &str, def: &str| (Arc::<str>::from(ns), Arc::<str>::from(def));

  // 1. NominalAndTargetImpls (default)
  let nominal = collect_reachable_typed_defs(&program, &[("app.main", "entry")]);
  assert!(nominal.contains(&key("app.main", "entry")));
  assert!(nominal.contains(&key("app.main", "helper")));
  assert!(nominal.contains(&key("app.main", "Point")));
  assert!(nominal.contains(&key("app.main", "PointImpl")));
  assert!(nominal.contains(&key("app.main", "impl-dep")));
  assert!(nominal.contains(&key(CORE_NS, "map")));
  assert!(nominal.contains(&key(CORE_NS, "List:impl-foo")));
  assert!(!nominal.contains(&key("app.main", "unused")));

  // 2. ReachedNonCoreNominalsAndImpls (native entry pruning)
  let native = collect_reachable_typed_defs_with_options(
    &program,
    &[("app.main", "entry")],
    ReachabilityOptions::reached_non_core_nominals_and_impls(),
  );
  assert!(native.contains(&key("app.main", "entry")));
  assert!(native.contains(&key("app.main", "helper")));
  assert!(native.contains(&key("app.main", "Point")));
  assert!(native.contains(&key("app.main", "PointImpl")));
  assert!(native.contains(&key("app.main", "impl-dep")));
  assert!(native.contains(&key(CORE_NS, "map")));
  assert!(native.contains(&key(CORE_NS, "List:impl-foo")));
  assert!(!native.contains(&key("app.main", "unused")));
  assert!(
    !native.contains(&key(CORE_NS, "CoreImpl")),
    "native reachability must not pull unrelated bundled core impls"
  );

  // 3. CoreSyntheticTest (bundled-core :tests wrapper)
  let core_test =
    collect_reachable_typed_defs_with_options(&program, &[(CORE_NS, "&calcit:test:0")], ReachabilityOptions::core_synthetic_test());
  assert!(core_test.contains(&key(CORE_NS, "&calcit:test:0")));
  assert!(core_test.contains(&key(CORE_NS, "List:impl-foo")));
  assert!(core_test.contains(&key("app.main", "helper")));
  assert!(
    !core_test.contains(&key(CORE_NS, "map")),
    "core synthetic test reachability must exclude ordinary bundled core defs"
  );
  assert!(!core_test.contains(&key(CORE_NS, "CoreImpl")));
}
