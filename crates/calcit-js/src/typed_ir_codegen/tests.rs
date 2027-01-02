use super::defs::emit_function_def;
use super::expr::qualify_js_global;
use super::init_order::topo_sort_module_value_defs_checked;
use super::*;
use std::cell::RefCell;
use std::collections::HashSet;
use std::process::Command;

use calcit_core::calcit::{Calcit, CalcitProc, CalcitTypeAnnotation, RawCodeType};
use calcit_core::call_stack::CallStackList;
use calcit_core::program;
use calcit_core::runner::preprocess;
use calcit_core::typed_ir::{
  TypedDef, TypedEffects, TypedExportKind, TypedExpr, TypedExprKind, TypedFn, TypedJsHostOp, TypedLiteral, TypedModule, TypedParam,
  TypedTypeValue, audit_typed_js_target_ir, lower_compiled_program,
};

/// Helper to load a snapshot string, preprocess the requested definitions in `ns`,
/// and lower that namespace into [`TypedProgram`].
fn compile_and_lower_snapshot(snapshot_text: &str, ns: &str, defs: &[&str]) -> TypedProgram {
  let edn = cirru_edn::parse(snapshot_text).expect("parse snapshot");
  let mut snap = calcit_core::snapshot::load_snapshot_data(&edn, "calcit.cirru").expect("load snapshot");
  let core = calcit_core::load_core_snapshot().expect("load core snapshot");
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
    calcit_core::calcit::CORE_NS,
    calcit_core::calcit::BUILTIN_IMPLS_ENTRY,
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

/// Run emitted ES module source in Node.js (when `node` is installed in PATH)
/// with a small driver snippet appended and return trimmed stdout.
fn run_in_node(module_js: &str, driver_js: &str) -> Option<String> {
  use std::io::Write;
  use std::process::Stdio;

  let check = Command::new("node").arg("--version").output().ok()?;
  if !check.status.success() {
    return None;
  }
  let combined = format!("{module_js}\n{driver_js}\n");
  let mut child = Command::new("node")
    .args(["--input-type=module", "-"])
    .stdin(Stdio::piped())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .spawn()
    .expect("spawn node");
  child
    .stdin
    .take()
    .expect("node stdin")
    .write_all(combined.as_bytes())
    .expect("write JS module to node stdin");
  let output = child.wait_with_output().expect("wait for node");
  assert!(
    output.status.success(),
    "node execution failed:\n--- stdout ---\n{}\n--- stderr ---\n{}\n--- js ---\n{}",
    String::from_utf8_lossy(&output.stdout),
    String::from_utf8_lossy(&output.stderr),
    combined
  );
  Some(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

#[test]
fn emits_and_executes_nominal_structs_enums_match_and_collections() {
  let _guard = program::lock_program_test_state();
  let snapshot_text = r#"{} (:package |typed-ir-js-nominal)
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
                s1 $ Shape :circle (:x p2)
                s2 $ Shape :rect (:x p2) (:y p2)
              &+ (&+ (shape-area s1) (shape-area s2)) (make-collections)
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
  let js = emit_typed_program_to_js(&ir).expect("emit typed JS");

  assert!(js.contains("export const Point = Object.freeze("));
  assert!(js.contains("export const Shape = Object.freeze("));
  assert!(js.contains("export function move_point("));
  assert!(js.contains("export function shape_area("));
  assert!(js.contains("switch ("));
  assert!(js.contains("case \"circle\":"));
  assert!(js.contains("case \"rect\":"));
  assert!(js.contains("new Set(["));
  assert!(js.contains("new Map(["));

  // Expected runtime result:
  // p = (1, 2) -> p2 = (4, 3)
  // shape-area(:circle 4) = 16
  // shape-area(:rect 4 3) = 12
  // make-collections() = 3 + 0 + 2 + 2 = 7
  // total = 16 + 12 + 7 = 35
  if let Some(stdout) = run_in_node(&js, "console.log(JSON.stringify(main$bang()));") {
    assert_eq!(stdout, "35");
  }
}

#[test]
fn emits_and_executes_let_if_recur_and_refs() {
  let _guard = program::lock_program_test_state();
  let snapshot_text = r#"{} (:package |typed-ir-js-recur)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.recur/main!) (:mode :native) (:reload-fn 'demo.recur/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.recur
    %{} 'FileEntry
      :defs $ {}
        '*acc $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defref *acc 10
          :examples $ []
          :schema $ quote $ Ref Number
        'sum-to $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn sum-to (n acc)
            if (&< n 1) acc
              let
                  next-n $ &- n 1
                  next-acc $ &+ acc n
                recur next-n next-acc
          :examples $ []
          :schema $ quote $ Fn Number Number (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                total $ sum-to 5 0
                prev $ &atom:deref *acc
              reset! *acc (&+ prev total)
              &atom:deref *acc
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.recur
"#;

  let ir = compile_and_lower_snapshot(snapshot_text, "demo.recur", &["*acc", "sum-to", "main!"]);
  let js = emit_typed_program_to_js(&ir).expect("emit typed JS");

  assert!(js.contains("export function sum_to(n, acc)"));
  assert!(js.contains("while (true)"));
  assert!(!js.contains("[n, acc] ="), "recur should avoid array destructuring:\n{js}");
  assert!(js.contains("= next_n;") && js.contains("= next_acc;"));
  assert!(js.contains("continue;"));
  assert!(js.contains("$resetRef("));

  // Expected: 10 + (5 + 4 + 3 + 2 + 1) = 25
  if let Some(stdout) = run_in_node(&js, "console.log(JSON.stringify(main$bang()));") {
    assert_eq!(stdout, "25");
  }
}

#[test]
fn emits_and_executes_traits_dyn_box_and_any_box_downcast() {
  let _guard = program::lock_program_test_state();
  let snapshot_text = r#"{} (:package |typed-ir-js-traits)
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
        'box-and-downcast-hit $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn box-and-downcast-hit (n)
            let
                boxed $ any:box n
                unboxed $ any:downcast boxed Number
              match unboxed
                (:some v) v
                (:none) 0
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'box-and-downcast-miss $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn box-and-downcast-miss (n)
            let
                boxed $ any:box n
                unboxed $ any:downcast boxed String
              match unboxed
                (:some s) (&str:count s)
                (:none) 99
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                item $ Item :label |hello
                dyn-obj $ dyn:box item Describable
                text $ describe-dyn dyn-obj
              &+ (&+ (&str:count text) (box-and-downcast-hit 7)) (box-and-downcast-miss 7)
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
      "box-and-downcast-hit",
      "box-and-downcast-miss",
      "main!",
    ],
  );
  let js = emit_typed_program_to_js(&ir).expect("emit typed JS");

  assert!(js.contains("$registerImpl("));
  assert!(js.contains("$dynBox("));
  assert!(js.contains("$traitCall("));
  assert!(js.contains("$callMethod("));
  assert!(js.contains("$anyBox("));
  assert!(js.contains("$anyDowncast("));

  // Expected: len("hellohello") = 10, hit = 7, miss = 99 => 116
  if let Some(stdout) = run_in_node(&js, "console.log(JSON.stringify(main$bang()));") {
    assert_eq!(stdout, "116");
  }
}

#[test]
fn rejects_opaque_and_unsupported_procs_with_clear_errors() {
  let mut defs = BTreeMap::new();
  defs.insert(
    Arc::from("bad-opaque"),
    TypedDef {
      ns: Arc::from("demo.err"),
      name: Arc::from("bad-opaque"),
      schema: Arc::new(CalcitTypeAnnotation::Number),
      effects: TypedEffects::default(),
      kind: TypedDefKind::Const(TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::Number),
        kind: TypedExprKind::Opaque(Calcit::RawCode(RawCodeType::Js, Arc::from("1 + 1"))),
        location: None,
      }),
    },
  );
  defs.insert(
    Arc::from("bad-proc"),
    TypedDef {
      ns: Arc::from("demo.err"),
      name: Arc::from("bad-proc"),
      schema: Arc::new(CalcitTypeAnnotation::String),
      effects: TypedEffects::default(),
      kind: TypedDefKind::Const(TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::String),
        kind: TypedExprKind::CallProc {
          proc: CalcitProc::NativeGetOs,
          args: vec![],
        },
        location: None,
      }),
    },
  );

  let mut modules = BTreeMap::new();
  modules.insert(
    Arc::from("demo.err"),
    TypedModule {
      namespace: Arc::from("demo.err"),
      defs,
    },
  );
  let program = TypedProgram {
    modules,
    ..Default::default()
  };

  // Strict mode catches Opaque during audit.
  let strict_err = emit_typed_program_to_js(&program).expect_err("expected strict audit error");
  assert!(
    strict_err.iter().any(|e| e.contains("demo.err/bad-opaque") && e.contains("Opaque")),
    "unexpected strict errors: {strict_err:?}"
  );

  // Even with strict_audit disabled, Opaque and unsupported procs must return explicit errors.
  let relaxed_err = emit_typed_program_to_js_with_options(
    &program,
    &TypedJsEmitOptions {
      strict_audit: false,
      include_runtime_preamble: true,
      reload_fn: None,
    },
  )
  .expect_err("expected emitter errors for Opaque and unsupported proc");
  assert!(
    relaxed_err
      .iter()
      .any(|e| e.contains("demo.err/bad-opaque") && e.contains("Opaque")),
    "missing Opaque error: {relaxed_err:?}"
  );
  assert!(
    relaxed_err
      .iter()
      .any(|e| e.contains("demo.err/bad-proc") && e.contains("unsupported proc")),
    "missing unsupported proc error: {relaxed_err:?}"
  );
}

#[test]
fn emits_per_namespace_modules_with_cross_module_imports() {
  let mut mod_a_defs = BTreeMap::new();
  mod_a_defs.insert(
    Arc::from("helper"),
    TypedDef {
      ns: Arc::from("demo.a"),
      name: Arc::from("helper"),
      schema: Arc::new(CalcitTypeAnnotation::Number),
      effects: TypedEffects::default(),
      kind: TypedDefKind::Const(TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::Number),
        kind: TypedExprKind::Literal(TypedLiteral::Number(41.0)),
        location: None,
      }),
    },
  );
  let mut mod_b_defs = BTreeMap::new();
  mod_b_defs.insert(
    Arc::from("answer"),
    TypedDef {
      ns: Arc::from("demo.b"),
      name: Arc::from("answer"),
      schema: Arc::new(CalcitTypeAnnotation::Number),
      effects: TypedEffects::default(),
      kind: TypedDefKind::Const(TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::Number),
        kind: TypedExprKind::CallProc {
          proc: CalcitProc::NativeAdd,
          args: vec![
            TypedExpr {
              ty: Arc::new(CalcitTypeAnnotation::Number),
              kind: TypedExprKind::GlobalRef {
                ns: Arc::from("demo.a"),
                def: Arc::from("helper"),
                def_id: None,
              },
              location: None,
            },
            TypedExpr {
              ty: Arc::new(CalcitTypeAnnotation::Number),
              kind: TypedExprKind::Literal(TypedLiteral::Number(1.0)),
              location: None,
            },
          ],
        },
        location: None,
      }),
    },
  );

  let mut modules = BTreeMap::new();
  modules.insert(
    Arc::from("demo.a"),
    TypedModule {
      namespace: Arc::from("demo.a"),
      defs: mod_a_defs,
    },
  );
  modules.insert(
    Arc::from("demo.b"),
    TypedModule {
      namespace: Arc::from("demo.b"),
      defs: mod_b_defs,
    },
  );
  let program = TypedProgram {
    modules,
    ..Default::default()
  };

  let per_module = emit_typed_modules_to_js(&program, &TypedJsEmitOptions::default()).expect("emit per-module JS");
  assert_eq!(per_module.len(), 2);
  assert!(per_module["demo.a"].contains("export const helper = 41;"));
  assert!(
    per_module["demo.a"].contains("function $builtinTraitVtable") && !per_module["demo.a"].contains("./$runtime.mjs"),
    "public emit_typed_modules_to_js wrapper must stay self-contained without requiring ./$runtime.mjs"
  );
  assert!(
    per_module["demo.b"].contains("import { helper as demo$dot_a__helper }")
      || per_module["demo.b"].contains("import { helper as demo$dota__helper }")
  );
  assert!(per_module["demo.b"].contains("from \"./demo.a.mjs\";"));

  // Also test single-bundle multi-module emission and execution in Node.
  let bundled = emit_typed_program_to_js(&program).expect("emit bundled multi-module JS");
  if let Some(stdout) = run_in_node(&bundled, "console.log(JSON.stringify(demo$dotb__answer));") {
    assert_eq!(stdout, "42");
  }
}

#[test]
fn handles_shadowed_let_bindings_without_tdz_errors() {
  let _guard = program::lock_program_test_state();
  let snapshot_text = r#"{} (:package |typed-ir-js-shadow)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.shadow/main!) (:mode :native) (:reload-fn 'demo.shadow/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.shadow
    %{} 'FileEntry
      :defs $ {}
        'bump $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn bump (x)
            let
                x $ &+ x 10
                x $ &* x 2
              , x
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            bump 5
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.shadow
"#;

  let ir = compile_and_lower_snapshot(snapshot_text, "demo.shadow", &["bump", "main!"]);
  let js = emit_typed_program_to_js(&ir).expect("emit typed JS");

  // (5 + 10) * 2 = 30
  if let Some(stdout) = run_in_node(&js, "console.log(JSON.stringify(main$bang()));") {
    assert_eq!(stdout, "30");
  }
}

#[test]
fn mangles_reserved_words_and_special_characters_deterministically() {
  assert_eq!(mangle_ident("default"), "_default");
  assert_eq!(mangle_ident("class"), "_class");
  assert_eq!(mangle_ident("main!"), "main$bang");
  assert_eq!(mangle_ident("empty?"), "empty$q");
  assert_eq!(mangle_ident("*counter"), "_$starcounter");
  assert_eq!(mangle_ident("1st"), "_1st");
}

#[test]
fn qualifies_js_globals_and_avoids_runtime_global_local_shadowing() {
  assert_eq!(qualify_js_global("document"), "globalThis.document");
  assert_eq!(qualify_js_global("document.createElement"), "globalThis.document.createElement");
  assert_eq!(qualify_js_global("Math.floor"), "globalThis.Math.floor");
  assert_eq!(qualify_js_global("NaN"), "globalThis.NaN");
  assert_eq!(qualify_js_global("Infinity"), "globalThis.Infinity");
  assert_eq!(qualify_js_global("globalThis"), "globalThis");
  assert_eq!(qualify_js_global("globalThis.document"), "globalThis.document");
  assert_eq!(qualify_js_global("this"), "this");
  assert_eq!(qualify_js_global("arguments"), "arguments");
  assert_eq!(qualify_js_global("true"), "true");
  assert_eq!(qualify_js_global("false"), "false");
  assert_eq!(qualify_js_global("null"), "null");
  assert_eq!(qualify_js_global("undefined"), "undefined");
  assert_eq!(qualify_js_global("import.meta"), "import.meta");

  assert_eq!(mangle_local_sym("globalThis"), "$local_globalThis");
  assert_eq!(mangle_local_sym("Math"), "$local_Math");
  assert_eq!(mangle_local_sym("_Math"), "_Math");
  assert_eq!(mangle_local_sym("Object"), "$local_Object");
  assert_eq!(mangle_local_sym("Array"), "$local_Array");
  assert_eq!(mangle_local_sym("Map"), "$local_Map");
  assert_eq!(mangle_local_sym("Set"), "$local_Set");
  assert_eq!(mangle_local_sym("document"), "document");
}

#[test]
fn evaluates_proc_arguments_once_for_helper_routed_procs() {
  let _guard = program::lock_program_test_state();
  let snapshot_text = r#"{} (:package |typed-ir-js-single-eval)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.evalonce/main!) (:mode :native) (:reload-fn 'demo.evalonce/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.evalonce
    %{} 'FileEntry
      :defs $ {}
        '*calls $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defref *calls 0
          :examples $ []
          :schema $ quote $ Ref Number
        'next-idx! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn next-idx! ()
            let
                c $ &atom:deref *calls
              reset! *calls (&+ c 1)
              , c
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                _a $ &number:fract (&+ (next-idx!) 0.5)
                _b $ &str:contains? |abc (next-idx!)
                _c $ &list:contains? ([] 10 20 30) (next-idx!)
              &atom:deref *calls
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.evalonce
"#;

  let ir = compile_and_lower_snapshot(snapshot_text, "demo.evalonce", &["*calls", "next-idx!", "main!"]);
  let js = emit_typed_program_to_js(&ir).expect("emit typed JS");
  assert!(js.contains("$fract("));
  assert!(js.contains("$strContains("));
  assert!(js.contains("$listContains("));

  // Each of the 3 procs must evaluate `next-idx!()` exactly once => total 3 calls.
  if let Some(stdout) = run_in_node(&js, "console.log(JSON.stringify(main$bang()));") {
    assert_eq!(stdout, "3");
  }
}

#[test]
fn emits_and_executes_stdlib_hofs_deref_slice_and_strings() {
  let _guard = program::lock_program_test_state();
  let snapshot_text = r#"{} (:package |typed-ir-js-stdlib)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.stdlib/main!) (:mode :native) (:reload-fn 'demo.stdlib/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.stdlib
    %{} 'FileEntry
      :defs $ {}
        '*state $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defref *state 5
          :examples $ []
          :schema $ quote $ Ref Number
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                init-val $ deref *state
                _ $ reset! *state (+ init-val 10)
                cur-val $ .deref *state
                nums $ concat ([] 1 2) ([] 3 4 5)
                mapped $ map nums $ fn (x) (* x 2)
                filtered $ filter mapped $ fn (x) (> x 4)
                sliced $ slice filtered 0 (Some 2)
                summed $ reduce sliced 0 +
                tag-set $ map (#{} 1 2 3) $ fn (x) (+ x 10)
                kept-set $ filter tag-set $ fn (x) (>= x 12)
                text $ slice (trim "|__hello-world__" "|_") 0 (Some 5)
                joined $ join-string ([] text |ok) |:
                all-pos $ if (and (every? sliced (fn (x) (> x 0))) (any? sliced (fn (x) (= x 8)))) 1 0
              + cur-val summed (count kept-set) (count joined) all-pos
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.stdlib
"#;

  let ir = compile_and_lower_snapshot(snapshot_text, "demo.stdlib", &["*state", "main!"]);
  let js = emit_typed_program_to_js(&ir).expect("emit stdlib typed JS");

  // Expected calculation:
  // cur-val = 5 + 10 = 15
  // nums = [1, 2, 3, 4, 5] -> mapped = [2, 4, 6, 8, 10] -> filtered = [6, 8, 10]
  // sliced = [6, 8] -> summed = 14
  // tag-set = #{11, 12, 13} -> kept-set = #{12, 13} -> count = 2
  // text = "hello", joined = "hello:ok" -> count = 8
  // all-pos = 1
  // total = 15 + 14 + 2 + 8 + 1 = 40
  if let Some(stdout) = run_in_node(&js, "console.log(JSON.stringify(main$bang()));") {
    assert_eq!(stdout, "40");
  }
}

#[test]
fn emits_and_executes_js_host_boundaries_and_enforces_js_cast_checks() {
  let _guard = program::lock_program_test_state();
  let snapshot_text = r#"{} (:package |typed-ir-js-ffi-unit)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.ffi/main!) (:mode :js) (:reload-fn 'demo.ffi/main!) (:target :node)
      :feature-policy $ {} (:js-ffi :error)
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.ffi
    %{} 'FileEntry
      :defs $ {}
        'BoxHost $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defexternal BoxHost (:target :node)
            :names $ {} (:invoke-cb! |invokeCb)
            :tag-name 'String
            .invoke-cb! $ Fn BoxHost JsCallable (-> Number)
          :examples $ []
          :schema $ quote Trait
        'new-box-host $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn new-box-host (tag-name) (raise |host-only)
          :examples $ []
          :ffi $ {} (:target :node)
            :js $ {} (:inline "|(tagName) => ({ tagName, invokeCb(cb) { return cb(6); } })")
          :schema $ quote $ Fn String (-> JsObject) (:features :js-ffi)
        'new-cb $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn new-cb () (raise |host-only)
          :examples $ []
          :ffi $ {} (:target :node)
            :js $ {} (:inline "|() => (x) => x * 7")
          :schema $ quote $ Fn (-> JsObject) (:features :js-ffi)
        'cast-box $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn cast-box (raw)
            js-cast raw BoxHost
          :examples $ []
          :schema $ quote $ Fn JsObject (-> BoxHost) (:features :js-ffi)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                box-host $ cast-box (new-box-host |ab-cd)
                cb $ js-callable (new-cb)
                n1 $ .invoke-cb! box-host cb
                upper $ .to-upper-case (js-string (.-tag-name box-host))
                rep $ .replace (js-string upper) |- |:
                c0 $ match (.char-code-at (js-string rep) 0)
                  (:some c) c
                  (:none) 0
                c-oob $ match (.char-code-at (js-string rep) 99)
                  (:some c) c
                  (:none) 3
                typeof-bonus $ if (= (js/typeof cb) |function) 5 0
              + n1 c0 c-oob (count rep) typeof-bonus
          :examples $ []
          :schema $ quote $ Fn (-> Number) (:features :js-ffi)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.ffi
"#;

  let ir = compile_and_lower_snapshot(
    snapshot_text,
    "demo.ffi",
    &["BoxHost", "new-box-host", "new-cb", "cast-box", "main!"],
  );
  assert!(
    !calcit_core::typed_ir::audit_static_core_ir(&ir).is_clean_static_core(),
    "pure static-core audit must reject :js-ffi boundaries"
  );
  assert!(
    audit_typed_js_target_ir(&ir).is_clean_static_core(),
    "typed JS target audit must accept authorized :js-ffi boundaries"
  );

  let js = emit_typed_program_to_js(&ir).expect("emit :js-ffi typed JS");
  // n1 = 42, upper = "AB-CD", rep = "AB:CD" (len 5), c0 = 65 ('A'), c-oob = 3, typeof-bonus = 5
  // total = 42 + 65 + 3 + 5 + 5 = 120
  let driver = r#"
const result = main$bang();
let rejectedUint8 = false;
try { cast_box(new Uint8Array([1, 2])); } catch (e) { rejectedUint8 = /Buffer\/Uint8Array/.test(String(e)); }
let rejectedMissing = false;
try { cast_box({ tagName: "x" }); } catch (e) { rejectedMissing = /invokeCb/.test(String(e)); }
console.log(JSON.stringify({ result, rejectedUint8, rejectedMissing }));
"#;
  if let Some(stdout) = run_in_node(&js, driver) {
    assert_eq!(stdout, r#"{"result":120,"rejectedUint8":true,"rejectedMissing":true}"#);
  }
}

#[test]
fn emits_reactive_defref_watches_and_index_mjs_lifecycle_bundle() {
  let _guard = program::lock_program_test_state();
  let snapshot_text = r#"{} (:package |typed-ir-js-lifecycle-watch)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.store/main!) (:mode :js) (:reload-fn 'demo.store/reload!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.store
    %{} 'FileEntry
      :defs $ {}
        '*count $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defref *count 10
          :examples $ []
          :schema $ quote $ Ref Number
        '*deltas $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defref *deltas ([])
          :examples $ []
          :schema $ quote $ Ref (List Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                p0 $ deref *count
                v1 $ swap! *count + 5
                _ $ reset! *deltas (append (deref *deltas) (- v1 p0))
                v2 $ swap! *count * 2
                _ $ reset! *deltas (append (deref *deltas) (- v2 v1))
              + v1 v2 (reduce (.deref *deltas) 0 +)
          :examples $ []
          :schema $ quote $ Fn (-> Number) (:features :state)
        'reload! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn reload! ()
            let
                v3 $ swap! *count + 7
              + v3 (reduce (.deref *deltas) 0 +)
          :examples $ []
          :schema $ quote $ Fn (-> Number) (:features :state)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.store
"#;

  let ir = compile_and_lower_snapshot(snapshot_text, "demo.store", &["*count", "*deltas", "main!", "reload!"]);
  let out_dir = tempfile::tempdir().expect("create temp emit dir");
  let written = emit_typed_js_to_dir(&ir, "demo.store", "main!", out_dir.path(), &TypedJsEmitOptions::default())
    .expect("emit_typed_js_to_dir should succeed");

  let index_mjs = out_dir.path().join("index.mjs");
  let main_mjs = out_dir.path().join("main.mjs");
  assert!(written.contains(&index_mjs), "expected index.mjs in {written:?}");
  assert!(written.contains(&main_mjs), "expected main.mjs in {written:?}");

  let index_src = std::fs::read_to_string(&index_mjs).expect("read index.mjs");
  assert!(index_src.contains("export function main_$x_"), "got:\n{index_src}");
  assert!(index_src.contains("export function reload_$x_"), "got:\n{index_src}");
  assert!(
    !index_src.contains("await ") && !index_src.contains("import(") && !index_src.contains("node:"),
    "index.mjs must be a synchronous ES module with zero top-level await and zero node:* imports:\n{index_src}"
  );

  let check = Command::new("node").arg("--version").output();
  if check.is_ok_and(|o| o.status.success()) {
    // 1. Direct execution `node index.mjs`:
    // *count: 10 -> 15 (delta 5) -> 30 (delta 15), deltas = [5, 15] (sum 20)
    // v1 + v2 + sum(deltas) = 15 + 30 + 20 = 65
    let direct = Command::new("node").arg(&index_mjs).output().expect("run node index.mjs");
    assert!(
      direct.status.success(),
      "node index.mjs failed:\nstdout:\n{}\nstderr:\n{}",
      String::from_utf8_lossy(&direct.stdout),
      String::from_utf8_lossy(&direct.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&direct.stdout).trim(), "65");

    // 2. Lifecycle ESM import (`main_$x_` then `reload_$x_`) without double-executing on import:
    // After `main_$x_()`: *count = 30, *deltas = [5, 15] => 65
    // `reload_$x_()` swaps *count + 7 => 37, *deltas stays [5, 15] (sum 20) => 57
    let driver_path = out_dir.path().join("driver.mjs");
    std::fs::write(
      &driver_path,
      r#"import { main_$x_, reload_$x_ } from "./index.mjs";
import { _$starcount } from "./demo.store.mjs";
const beforeMain = _$starcount.value;
const initRes = main_$x_();
const reloadRes = reload_$x_();
console.log(JSON.stringify({ beforeMain, initRes, reloadRes }));
"#,
    )
    .expect("write driver.mjs");
    let lifecycle = Command::new("node").arg(&driver_path).output().expect("run driver.mjs");
    assert!(
      lifecycle.status.success(),
      "node driver.mjs failed:\nstdout:\n{}\nstderr:\n{}",
      String::from_utf8_lossy(&lifecycle.stdout),
      String::from_utf8_lossy(&lifecycle.stderr)
    );
    assert_eq!(
      String::from_utf8_lossy(&lifecycle.stdout).trim(),
      r#"{"beforeMain":10,"initRes":65,"reloadRes":57}"#
    );
  }

  // 3. Explicit missing `options.reload_fn` returns a clear error.
  let bad_reload = emit_typed_js_to_dir(
    &ir,
    "demo.store",
    "main!",
    out_dir.path(),
    &TypedJsEmitOptions {
      reload_fn: Some("demo.store/does-not-exist!".to_owned()),
      ..TypedJsEmitOptions::default()
    },
  )
  .expect_err("missing reload_fn must error");
  assert!(
    bad_reload.iter().any(|e| e.contains("demo.store/does-not-exist!")),
    "got: {bad_reload:?}"
  );
}

#[test]
fn emits_single_eval_helpers_and_anonymous_tuple_and_try_parse_float() {
  let _guard = program::lock_program_test_state();
  let snapshot_text = r#"{} (:package |typed-ir-js-helpers-unit)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.helpers/main!) (:mode :native) (:reload-fn 'demo.helpers/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.helpers
    %{} 'FileEntry
      :defs $ {}
        '*evals $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defref *evals 0
          :examples $ []
          :schema $ quote $ Ref Number
        'bump! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn bump! ()
            swap! *evals inc
          :examples $ []
          :schema $ quote $ Fn (-> Number) (:features :state)
        'make-adder! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn make-adder! ()
            let
                k $ bump!
              fn (x) (+ x k)
          :examples $ []
          :schema $ quote $ Fn (-> (Fn Number (-> Number))) (:features :state)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                mapped $ &list:map ([] 10 20 30) (make-adder!)
                has-target $ if (&list:includes? ([] 1 2 3 4) (bump!)) 1 0
                folded $ foldl ([] 1 2 3) 0 $ let ((_ (bump!))) +
                f1 $ match (&parse-float |12.5)
                  (:some v) v
                  (:none) 0
                f2 $ match (&parse-float |12abc)
                  (:some _v) 999
                  (:none) 4
                f3 $ match (parse-float |-3.5)
                  (:ok v) v
                  (:err _e) 0
              + (reduce mapped 0 +) has-target folded f1 f2 f3 (.deref *evals)
          :examples $ []
          :schema $ quote $ Fn (-> Number) (:features :state)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.helpers
"#;

  let ir = compile_and_lower_snapshot(snapshot_text, "demo.helpers", &["*evals", "bump!", "make-adder!", "main!"]);
  let js = emit_typed_program_to_js(&ir).expect("emit helpers typed JS");
  // Expected:
  // 1. make-adder!() evaluated ONCE -> *evals = 1, mapped = [11, 21, 31] (sum = 63)
  // 2. &list:includes? target bump!() evaluated ONCE -> *evals = 2, 2 in [1,2,3,4] => has-target = 1
  // 3. foldl callback evaluated ONCE -> *evals = 3, folded = 6
  // 4. f1 = 12.5, f2 = 4 ("12abc" rejected!), f3 = -3.5, *evals = 3
  // total = 63 + 1 + 6 + 12.5 + 4 + (-3.5) + 3 = 86
  if let Some(stdout) = run_in_node(&js, "console.log(JSON.stringify(main$bang()));") {
    assert_eq!(stdout, "86");
  }
}

#[test]
fn runtime_helpers_preserve_native_get_in_proto_safety_and_generate_id_bounds() {
  let driver = r#"
      const m = new Map([[Symbol.for(":a"), new Map([[Symbol.for(":b"), 42]])]]);
      const nOk = $nativeGetIn(m, [Symbol.for(":a"), Symbol.for(":b")]);
      const nMiss = $nativeGetIn(m, [Symbol.for(":a"), Symbol.for(":nope")]);
      const protoMap = new Map([["__proto__", new Map([["injected", 1]])]]);
      const plainJson = $toJsonPlain(protoMap);
      const plainJs = $toJsDataInner(protoMap, false);
      let nanThrew = false;
      try { $generateId(NaN); } catch { nanThrew = true; }
      let infThrew = false;
      try { $generateId(Infinity); } catch { infThrew = true; }
      let ffiEncErr = "";
      try { $encodeWithNode(123, 0, [{ k: "ffi_resource" }]); } catch (err) { ffiEncErr = String(err); }
      console.log(JSON.stringify({
        nOk: nOk.__enum === "calcit.core/Option" && nOk.tag === "some" && nOk.fields[0] === 42,
        nMiss: nMiss.__enum === "calcit.core/Option" && nMiss.tag === "none",
        jsonProtoSafe: Object.prototype.hasOwnProperty.call(plainJson, "__proto__") && plainJson.injected === undefined,
        jsProtoSafe: Object.prototype.hasOwnProperty.call(plainJs, "__proto__") && plainJs.injected === undefined,
        nanThrew,
        infThrew,
        ffiEncOk: ffiEncErr.includes("encode-map-as: expected FfiResource") && !ffiEncErr.includes("ReferenceError"),
      }));
    "#;
  if let Some(stdout) = run_in_node(RUNTIME_PREAMBLE, driver) {
    assert_eq!(
      stdout,
      r#"{"nOk":true,"nMiss":true,"jsonProtoSafe":true,"jsProtoSafe":true,"nanThrew":true,"infThrew":true,"ffiEncOk":true}"#
    );
  }
}

#[test]
fn literal_impl_type_value_emits_callable_methods() {
  use calcit_core::calcit::{Calcit, CalcitImpl, CalcitImport, CalcitTypeAnnotation, ImportInfo};
  use calcit_core::typed_ir::{TypedDef, TypedDefKind, TypedEffects, TypedExportKind, TypedFn, TypedModule, TypedProgram};
  use cirru_edn::EdnTag;

  let imp = Arc::new(CalcitImpl {
    name: EdnTag::new("Runner"),
    origin: None,
    fields: Arc::new(vec![EdnTag::new("run")]),
    values: Arc::new(vec![Calcit::Import(CalcitImport {
      ns: Arc::from("calcit.core"),
      def: Arc::from("inc"),
      info: Arc::new(ImportInfo::SameFile {
        at_def: Arc::from("run-impl"),
      }),
      def_id: None,
    })]),
    associated_types: Arc::new(vec![]),
  });
  let impl_expr = TypedExpr {
    ty: Arc::new(CalcitTypeAnnotation::OpenFamily(calcit_core::OpenTypeFamily::ImplDef)),
    kind: TypedExprKind::TypeValue(TypedTypeValue::Impl(imp)),
    location: None,
  };
  let get_expr = TypedExpr {
    ty: Arc::new(CalcitTypeAnnotation::Dynamic),
    kind: TypedExprKind::CallProc {
      proc: CalcitProc::NativeImplGet,
      args: vec![
        impl_expr,
        TypedExpr {
          ty: Arc::new(CalcitTypeAnnotation::Tag),
          kind: TypedExprKind::Literal(TypedLiteral::Tag(EdnTag::new("run"))),
          location: None,
        },
      ],
    },
    location: None,
  };
  let call_expr = TypedExpr {
    ty: Arc::new(CalcitTypeAnnotation::Number),
    kind: TypedExprKind::CallDynamic {
      callee: Box::new(get_expr),
      args: vec![TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::Number),
        kind: TypedExprKind::Literal(TypedLiteral::Number(41.0)),
        location: None,
      }],
    },
    location: None,
  };
  let mut defs = BTreeMap::new();
  defs.insert(
    Arc::from("run-impl"),
    TypedDef {
      ns: Arc::from("demo.imp"),
      name: Arc::from("run-impl"),
      schema: Arc::new(CalcitTypeAnnotation::Dynamic),
      effects: TypedEffects::default(),
      kind: TypedDefKind::Function(TypedFn {
        params: vec![],
        rest_param: None,
        return_ty: Arc::new(CalcitTypeAnnotation::Number),
        body: vec![call_expr],
        export_kind: TypedExportKind::Normal,
        is_async: false,
      }),
    },
  );
  let mut modules = BTreeMap::new();
  modules.insert(
    Arc::from("demo.imp"),
    TypedModule {
      namespace: Arc::from("demo.imp"),
      defs,
    },
  );
  let prog = TypedProgram {
    modules,
    ..Default::default()
  };
  let mut ctx = EmitContext::new(&prog, false, None);
  let mut out = String::new();
  out.push_str(RUNTIME_PREAMBLE);
  let def = &ctx.program.modules["demo.imp"].defs["run-impl"];
  if let TypedDefKind::Function(f) = &def.kind {
    emit_function_def(def, "run_impl", f, &mut ctx, &mut out);
  }
  assert!(ctx.errors.is_empty(), "unexpected codegen errors: {:?}", ctx.errors);
  if let Some(stdout) = run_in_node(&out, "console.log(JSON.stringify(run_impl()));") {
    assert_eq!(stdout, "42");
  }
}

#[test]
fn topo_sort_module_values_orders_transitive_ref_reads_and_ignores_deferred_lambdas() {
  let ns: Arc<str> = Arc::from("demo.init");
  let dyn_ty = Arc::new(CalcitTypeAnnotation::Dynamic);

  // Scenario 1: `(def a (fn () b))` then `(def b a)` -> `a` must initialize before `b`.
  let def_a = TypedDef {
    ns: ns.clone(),
    name: Arc::from("a"),
    schema: dyn_ty.clone(),
    effects: TypedEffects::default(),
    kind: TypedDefKind::Const(TypedExpr {
      ty: dyn_ty.clone(),
      kind: TypedExprKind::Lambda(TypedFn {
        params: vec![],
        rest_param: None,
        return_ty: dyn_ty.clone(),
        export_kind: TypedExportKind::Normal,
        is_async: false,
        body: vec![TypedExpr {
          ty: dyn_ty.clone(),
          kind: TypedExprKind::GlobalRef {
            ns: ns.clone(),
            def: Arc::from("b"),
            def_id: None,
          },
          location: None,
        }],
      }),
      location: None,
    }),
  };
  let def_b = TypedDef {
    ns: ns.clone(),
    name: Arc::from("b"),
    schema: dyn_ty.clone(),
    effects: TypedEffects::default(),
    kind: TypedDefKind::Const(TypedExpr {
      ty: dyn_ty.clone(),
      kind: TypedExprKind::GlobalRef {
        ns: ns.clone(),
        def: Arc::from("a"),
        def_id: None,
      },
      location: None,
    }),
  };

  // Scenario 2: `(def init-seed 7)`, `(defref r init-seed)`, `(defn read-r () (deref r))`, `(def snapshot (read-r))`
  // -> `init-seed` before `r`, and `r` before `snapshot`.
  let def_seed = TypedDef {
    ns: ns.clone(),
    name: Arc::from("init-seed"),
    schema: dyn_ty.clone(),
    effects: TypedEffects::default(),
    kind: TypedDefKind::Const(TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::Number),
      kind: TypedExprKind::Literal(TypedLiteral::Number(7.0)),
      location: None,
    }),
  };
  let def_r = TypedDef {
    ns: ns.clone(),
    name: Arc::from("r"),
    schema: dyn_ty.clone(),
    effects: TypedEffects::default(),
    kind: TypedDefKind::GlobalRef {
      value_ty: dyn_ty.clone(),
      init: Box::new(TypedExpr {
        ty: dyn_ty.clone(),
        kind: TypedExprKind::GlobalRef {
          ns: ns.clone(),
          def: Arc::from("init-seed"),
          def_id: None,
        },
        location: None,
      }),
    },
  };
  let def_read_r = TypedDef {
    ns: ns.clone(),
    name: Arc::from("read-r"),
    schema: dyn_ty.clone(),
    effects: TypedEffects::default(),
    kind: TypedDefKind::Function(TypedFn {
      params: vec![],
      rest_param: None,
      return_ty: dyn_ty.clone(),
      export_kind: TypedExportKind::Normal,
      is_async: false,
      body: vec![TypedExpr {
        ty: dyn_ty.clone(),
        kind: TypedExprKind::CallProc {
          proc: CalcitProc::AtomDeref,
          args: vec![TypedExpr {
            ty: dyn_ty.clone(),
            kind: TypedExprKind::GlobalRef {
              ns: ns.clone(),
              def: Arc::from("r"),
              def_id: None,
            },
            location: None,
          }],
        },
        location: None,
      }],
    }),
  };
  let def_snapshot = TypedDef {
    ns: ns.clone(),
    name: Arc::from("snapshot"),
    schema: dyn_ty.clone(),
    effects: TypedEffects::default(),
    kind: TypedDefKind::Const(TypedExpr {
      ty: dyn_ty,
      kind: TypedExprKind::CallDirect {
        callee_ns: ns.clone(),
        callee_def: Arc::from("read-r"),
        args: vec![],
      },
      location: None,
    }),
  };

  let mut module_defs = BTreeMap::new();
  for d in [def_a, def_b, def_seed, def_r, def_read_r, def_snapshot] {
    module_defs.insert(d.name.clone(), d);
  }
  let module = TypedModule {
    namespace: ns.clone(),
    defs: module_defs,
  };
  let mut program_modules = BTreeMap::new();
  program_modules.insert(ns.clone(), module);
  let program = TypedProgram {
    modules: program_modules,
    ..Default::default()
  };
  let mut ctx = EmitContext::new(&program, false, Some(ns.clone()));
  let mut out = String::new();
  emit_module_definitions(&program.modules[&ns], &mut ctx, &mut out);
  assert!(ctx.errors.is_empty(), "unexpected errors: {:?}", ctx.errors);

  let pos_a = out.find("export const a =").expect("emitted a");
  let pos_b = out.find("export const b =").expect("emitted b");
  let pos_seed = out.find("export const init_seed =").expect("emitted init_seed");
  let pos_r = out.find("export const r =").expect("emitted r");
  let pos_snapshot = out.find("export const snapshot =").expect("emitted snapshot");
  assert!(pos_a < pos_b, "deferred lambda `a` must emit before eager alias `b`:\n{out}");
  assert!(pos_seed < pos_r, "`init_seed` must emit before `r`:\n{out}");
  assert!(pos_r < pos_snapshot, "`r` must emit before `snapshot = (read-r)`:\n{out}");
}

#[test]
fn core_shim_exports_dedup_compat_aliases_and_preserve_variadic_list_and_enum_semantics() {
  let mut emitted = HashSet::new();
  emitted.insert(Arc::from("option:none?"));
  emitted.insert(Arc::from("reset!"));
  let mut out = String::new();
  append_filtered_core_shim_exports(&emitted, &mut out);
  assert!(!out.contains("export const option$colonnone$q ="));
  assert!(!out.contains("export const option_$o_none_$q_ ="));
  assert!(!out.contains("export const reset$bang ="));
  assert!(!out.contains("export const reset_$x_ ="));

  let mut full_shim = String::new();
  full_shim.push_str(RUNTIME_PREAMBLE);
  full_shim.push('\n');
  append_filtered_core_shim_exports(&HashSet::new(), &mut full_shim);
  let non_export_shim = full_shim.replace("export const ", "const ");
  let probe = r#"
      const xs = _$L_(1, 2, 3);
      const anon1 = _PCT__$o__$o_(null, ":hit", 9);
      const anon2 = new CalcitEnumValue(":hit", [9]);
      const anonNum = new CalcitEnumValue(42, [9]);
      const anonStr = new CalcitEnumValue("ready", [9]);
      const anonDirectStr = _$o__$o_("ready", 9);
      const unprefixedSome = new CalcitEnumValue("some", [42], Option);
      const unownedDef = Object.freeze({ __kind: "enum-def", name: "Choice", shortName: "Choice", hasOwner: false, variants: [["a", []], ["b", []]] });
      const unownedVal = new CalcitEnumValue("a", [], unownedDef);
      const reflectedDef = $enumDefinition(unownedVal);
      const someTag = _$n_enum_$o_nth($some(42), 0);
      const somePayload = _$n_enum_$o_nth($some(42), 1);
      const anon2Head = _$n_enum_$o_nth(anon2, 0);
      const anonNumHead = _$n_enum_$o_nth(anonNum, 0);
      const anonStrHead = _$n_enum_$o_nth(anonStr, 0);
      const unprefixedHead = _$n_enum_$o_nth(unprefixedSome, 0);
      const anonType = $typeOf(anon1);
      let oddMapRejected = false;
      try { _$n__$M_(Symbol.for(":id")); } catch { oddMapRejected = true; }
      const okMap = _$n__$M_(turn_tag(":id"), 7);
      console.log(JSON.stringify([
        xs,
        anon1.__enum,
        anon2.__enum,
        Symbol.keyFor(someTag),
        somePayload,
        Symbol.keyFor(anon2Head),
        anonNumHead,
        anonStrHead,
        $eq(anonStr, anonDirectStr),
        Symbol.keyFor(unprefixedHead),
        $eq(unprefixedSome, $some(42)),
        reflectedDef.fields[0] === unownedDef,
        Symbol.keyFor(anonType),
        Symbol.keyFor(turn_tag(":id")),
        Symbol.keyFor(newTag(":id")),
        oddMapRejected,
        $mapGet(okMap, Symbol.for("::id")).fields[0],
      ]));
    "#;
  if let Some(stdout) = run_in_node(&non_export_shim, probe) {
    assert_eq!(
      stdout,
      r#"[[1,2,3],"AnonymousEnum","AnonymousEnum",":some",42,":hit",42,"ready",true,":some",true,true,":enum","::id",":id",true,7]"#
    );
  }
}

#[test]
fn topo_sort_module_value_defs_does_not_reverse_definite_dep_on_untaken_fn_branch() {
  let ns: Arc<str> = Arc::from("demo.init");
  let num_ty = Arc::new(CalcitTypeAnnotation::Number);
  let bool_ty = Arc::new(CalcitTypeAnnotation::Bool);

  // defn choose(flag) = if flag b 7
  let choose_fn = TypedFn {
    params: vec![TypedParam {
      sym: Arc::from("flag"),
      idx: 0,
      ty: bool_ty.clone(),
    }],
    rest_param: None,
    return_ty: num_ty.clone(),
    body: vec![TypedExpr {
      ty: num_ty.clone(),
      kind: TypedExprKind::If {
        cond: Box::new(TypedExpr {
          ty: bool_ty.clone(),
          kind: TypedExprKind::Local {
            sym: Arc::from("flag"),
            idx: 0,
          },
          location: None,
        }),
        then_branch: Box::new(TypedExpr {
          ty: num_ty.clone(),
          kind: TypedExprKind::GlobalRef {
            ns: ns.clone(),
            def: Arc::from("b"),
            def_id: None,
          },
          location: None,
        }),
        else_branch: Box::new(TypedExpr {
          ty: num_ty.clone(),
          kind: TypedExprKind::Literal(TypedLiteral::Number(7.0)),
          location: None,
        }),
      },
      location: None,
    }],
    export_kind: TypedExportKind::Normal,
    is_async: false,
  };
  let choose_def = TypedDef {
    ns: ns.clone(),
    name: Arc::from("choose"),
    schema: num_ty.clone(),
    effects: calcit_core::typed_ir::TypedEffects::default(),
    kind: TypedDefKind::Function(choose_fn),
  };
  // def a = choose(false)
  let a_def = TypedDef {
    ns: ns.clone(),
    name: Arc::from("a"),
    schema: num_ty.clone(),
    effects: calcit_core::typed_ir::TypedEffects::default(),
    kind: TypedDefKind::Const(TypedExpr {
      ty: num_ty.clone(),
      kind: TypedExprKind::CallDirect {
        callee_ns: ns.clone(),
        callee_def: Arc::from("choose"),
        args: vec![TypedExpr {
          ty: bool_ty,
          kind: TypedExprKind::Literal(TypedLiteral::Bool(false)),
          location: None,
        }],
      },
      location: None,
    }),
  };
  // def b = a
  let b_def = TypedDef {
    ns: ns.clone(),
    name: Arc::from("b"),
    schema: num_ty.clone(),
    effects: calcit_core::typed_ir::TypedEffects::default(),
    kind: TypedDefKind::Const(TypedExpr {
      ty: num_ty,
      kind: TypedExprKind::GlobalRef {
        ns: ns.clone(),
        def: Arc::from("a"),
        def_id: None,
      },
      location: None,
    }),
  };

  let mut module_defs = BTreeMap::new();
  module_defs.insert(Arc::from("choose"), choose_def);
  module_defs.insert(Arc::from("a"), a_def.clone());
  module_defs.insert(Arc::from("b"), b_def.clone());

  let sorted = topo_sort_module_value_defs(&ns, &module_defs, vec![&a_def, &b_def]);
  let names: Vec<&str> = sorted.iter().map(|d| d.name.as_ref()).collect();
  assert_eq!(names, vec!["a", "b"], "definite dependency `b -> a` must not be inverted");

  // Round-3 regression: `a = read-c()`, `b = choose-c(@flag-src)` (`if flag c 7`), `c = read-b()`
  // must preserve unconditional transitive read `c -> b` and emit `[flag-src, b, c, a]` regardless of order.
  let num_ty2 = Arc::new(CalcitTypeAnnotation::Number);
  let bool_ty2 = Arc::new(CalcitTypeAnnotation::Bool);
  let make_reader_fn = |name: &str, target: &str| TypedDef {
    ns: ns.clone(),
    name: Arc::from(name),
    schema: num_ty2.clone(),
    effects: calcit_core::typed_ir::TypedEffects::default(),
    kind: TypedDefKind::Function(TypedFn {
      params: vec![],
      rest_param: None,
      return_ty: num_ty2.clone(),
      body: vec![TypedExpr {
        ty: num_ty2.clone(),
        kind: TypedExprKind::GlobalRef {
          ns: ns.clone(),
          def: Arc::from(target),
          def_id: None,
        },
        location: None,
      }],
      export_kind: TypedExportKind::Normal,
      is_async: false,
    }),
  };
  let choose_c_def = TypedDef {
    ns: ns.clone(),
    name: Arc::from("choose-c"),
    schema: num_ty2.clone(),
    effects: calcit_core::typed_ir::TypedEffects::default(),
    kind: TypedDefKind::Function(TypedFn {
      params: vec![TypedParam {
        sym: Arc::from("flag"),
        idx: 0,
        ty: bool_ty2.clone(),
      }],
      rest_param: None,
      return_ty: num_ty2.clone(),
      body: vec![TypedExpr {
        ty: num_ty2.clone(),
        kind: TypedExprKind::If {
          cond: Box::new(TypedExpr {
            ty: bool_ty2.clone(),
            kind: TypedExprKind::Local {
              sym: Arc::from("flag"),
              idx: 0,
            },
            location: None,
          }),
          then_branch: Box::new(TypedExpr {
            ty: num_ty2.clone(),
            kind: TypedExprKind::GlobalRef {
              ns: ns.clone(),
              def: Arc::from("c"),
              def_id: None,
            },
            location: None,
          }),
          else_branch: Box::new(TypedExpr {
            ty: num_ty2.clone(),
            kind: TypedExprKind::Literal(TypedLiteral::Number(7.0)),
            location: None,
          }),
        },
        location: None,
      }],
      export_kind: TypedExportKind::Normal,
      is_async: false,
    }),
  };
  let flag_src = TypedDef {
    ns: ns.clone(),
    name: Arc::from("flag-src"),
    schema: bool_ty2.clone(),
    effects: calcit_core::typed_ir::TypedEffects::default(),
    kind: TypedDefKind::GlobalRef {
      init: Box::new(TypedExpr {
        ty: bool_ty2.clone(),
        kind: TypedExprKind::Literal(TypedLiteral::Bool(false)),
        location: None,
      }),
      value_ty: bool_ty2.clone(),
    },
  };
  let a3 = TypedDef {
    ns: ns.clone(),
    name: Arc::from("a"),
    schema: num_ty2.clone(),
    effects: calcit_core::typed_ir::TypedEffects::default(),
    kind: TypedDefKind::Const(TypedExpr {
      ty: num_ty2.clone(),
      kind: TypedExprKind::CallDirect {
        callee_ns: ns.clone(),
        callee_def: Arc::from("read-c"),
        args: vec![],
      },
      location: None,
    }),
  };
  let ref_bool_ty2 = Arc::new(CalcitTypeAnnotation::Ref(bool_ty2.clone(), Default::default()));
  let b3 = TypedDef {
    ns: ns.clone(),
    name: Arc::from("b"),
    schema: num_ty2.clone(),
    effects: calcit_core::typed_ir::TypedEffects::default(),
    kind: TypedDefKind::Const(TypedExpr {
      ty: num_ty2.clone(),
      kind: TypedExprKind::CallDirect {
        callee_ns: ns.clone(),
        callee_def: Arc::from("choose-c"),
        args: vec![TypedExpr {
          ty: bool_ty2,
          kind: TypedExprKind::CallProc {
            proc: CalcitProc::AtomDeref,
            args: vec![TypedExpr {
              ty: ref_bool_ty2,
              kind: TypedExprKind::GlobalRef {
                ns: ns.clone(),
                def: Arc::from("flag-src"),
                def_id: None,
              },
              location: None,
            }],
          },
          location: None,
        }],
      },
      location: None,
    }),
  };
  let c3 = TypedDef {
    ns: ns.clone(),
    name: Arc::from("c"),
    schema: num_ty2.clone(),
    effects: calcit_core::typed_ir::TypedEffects::default(),
    kind: TypedDefKind::Const(TypedExpr {
      ty: num_ty2.clone(),
      kind: TypedExprKind::CallDirect {
        callee_ns: ns.clone(),
        callee_def: Arc::from("read-b"),
        args: vec![],
      },
      location: None,
    }),
  };
  let mut defs3 = BTreeMap::new();
  defs3.insert(Arc::from("read-c"), make_reader_fn("read-c", "c"));
  defs3.insert(Arc::from("read-b"), make_reader_fn("read-b", "b"));
  defs3.insert(Arc::from("choose-c"), choose_c_def);
  defs3.insert(Arc::from("flag-src"), flag_src.clone());
  defs3.insert(Arc::from("a"), a3.clone());
  defs3.insert(Arc::from("b"), b3.clone());
  defs3.insert(Arc::from("c"), c3.clone());

  let sorted3 = topo_sort_module_value_defs(&ns, &defs3, vec![&a3, &b3, &c3, &flag_src]);
  let names3: Vec<&str> = sorted3.iter().map(|d| d.name.as_ref()).collect();
  assert_eq!(names3, vec!["flag-src", "b", "c", "a"]);

  let mut program_modules3 = BTreeMap::new();
  program_modules3.insert(
    ns.clone(),
    TypedModule {
      namespace: ns.clone(),
      defs: defs3,
    },
  );
  let program3 = TypedProgram {
    modules: program_modules3,
    ..Default::default()
  };
  let mut ctx3 = EmitContext::new(&program3, false, Some(ns.clone()));
  let mut mod_js3 = String::new();
  emit_module_definitions(&program3.modules[&ns], &mut ctx3, &mut mod_js3);
  assert!(ctx3.errors.is_empty(), "unexpected errors: {:?}", ctx3.errors);
  let runnable3 = format!(
    "{RUNTIME_PREAMBLE}\n{}\nconsole.log(JSON.stringify([b, c, a]));",
    mod_js3.replace("export const ", "const ").replace("export function ", "function ")
  );
  if let Some(stdout) = run_in_node(&runnable3, "") {
    assert_eq!(stdout, "[7,7,7]");
  }
}

#[test]
fn topo_sort_module_value_defs_handles_try_catch_abruptness_memo_and_call_guards() {
  let ns: Arc<str> = Arc::from("demo.round4");
  let num_ty = Arc::new(CalcitTypeAnnotation::Number);
  let bool_ty = Arc::new(CalcitTypeAnnotation::Bool);
  let str_ty = Arc::new(CalcitTypeAnnotation::String);
  let ref_num_ty = Arc::new(CalcitTypeAnnotation::Ref(num_ty.clone(), Default::default()));

  // 1. 4835719508 & 4835719515:
  //    r1 = try(do(fail(), snapshot1), handler1), snapshot1 = deref(r1)
  //    r2 = try(7, h2), h2 = make_handler(deref(r2))
  let fail_def = TypedDef {
    ns: ns.clone(),
    name: Arc::from("fail"),
    schema: num_ty.clone(),
    effects: TypedEffects::default(),
    kind: TypedDefKind::Function(TypedFn {
      params: vec![],
      rest_param: None,
      return_ty: num_ty.clone(),
      body: vec![TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::Never),
        kind: TypedExprKind::CallProc {
          proc: CalcitProc::Raise,
          args: vec![TypedExpr {
            ty: str_ty.clone(),
            kind: TypedExprKind::Literal(TypedLiteral::Str(Arc::from("boom"))),
            location: None,
          }],
        },
        location: None,
      }],
      export_kind: TypedExportKind::Normal,
      is_async: false,
    }),
  };
  let r1_def = TypedDef {
    ns: ns.clone(),
    name: Arc::from("r1"),
    schema: ref_num_ty.clone(),
    effects: TypedEffects::default(),
    kind: TypedDefKind::GlobalRef {
      value_ty: num_ty.clone(),
      init: Box::new(TypedExpr {
        ty: num_ty.clone(),
        kind: TypedExprKind::CallDirect {
          callee_ns: Arc::from(CORE_NS),
          callee_def: Arc::from("&try-catch"),
          args: vec![
            TypedExpr {
              ty: num_ty.clone(),
              kind: TypedExprKind::Lambda(TypedFn {
                params: vec![],
                rest_param: None,
                return_ty: num_ty.clone(),
                body: vec![TypedExpr {
                  ty: num_ty.clone(),
                  kind: TypedExprKind::Do(vec![
                    TypedExpr {
                      ty: num_ty.clone(),
                      kind: TypedExprKind::CallDirect {
                        callee_ns: ns.clone(),
                        callee_def: Arc::from("fail"),
                        args: vec![],
                      },
                      location: None,
                    },
                    TypedExpr {
                      ty: num_ty.clone(),
                      kind: TypedExprKind::GlobalRef {
                        ns: ns.clone(),
                        def: Arc::from("snapshot1"),
                        def_id: None,
                      },
                      location: None,
                    },
                  ]),
                  location: None,
                }],
                export_kind: TypedExportKind::Normal,
                is_async: false,
              }),
              location: None,
            },
            TypedExpr {
              ty: num_ty.clone(),
              kind: TypedExprKind::Lambda(TypedFn {
                params: vec![TypedParam {
                  sym: Arc::from("err"),
                  idx: 0,
                  ty: str_ty.clone(),
                }],
                rest_param: None,
                return_ty: num_ty.clone(),
                body: vec![TypedExpr {
                  ty: num_ty.clone(),
                  kind: TypedExprKind::Literal(TypedLiteral::Number(7.0)),
                  location: None,
                }],
                export_kind: TypedExportKind::Normal,
                is_async: false,
              }),
              location: None,
            },
          ],
        },
        location: None,
      }),
    },
  };
  let snapshot1_def = TypedDef {
    ns: ns.clone(),
    name: Arc::from("snapshot1"),
    schema: num_ty.clone(),
    effects: TypedEffects::default(),
    kind: TypedDefKind::Const(TypedExpr {
      ty: num_ty.clone(),
      kind: TypedExprKind::CallProc {
        proc: CalcitProc::AtomDeref,
        args: vec![TypedExpr {
          ty: ref_num_ty.clone(),
          kind: TypedExprKind::GlobalRef {
            ns: ns.clone(),
            def: Arc::from("r1"),
            def_id: None,
          },
          location: None,
        }],
      },
      location: None,
    }),
  };
  let r2_def = TypedDef {
    ns: ns.clone(),
    name: Arc::from("r2"),
    schema: ref_num_ty.clone(),
    effects: TypedEffects::default(),
    kind: TypedDefKind::GlobalRef {
      value_ty: num_ty.clone(),
      init: Box::new(TypedExpr {
        ty: num_ty.clone(),
        kind: TypedExprKind::CallDirect {
          callee_ns: Arc::from(CORE_NS),
          callee_def: Arc::from("&try-catch"),
          args: vec![
            TypedExpr {
              ty: num_ty.clone(),
              kind: TypedExprKind::Lambda(TypedFn {
                params: vec![],
                rest_param: None,
                return_ty: num_ty.clone(),
                body: vec![TypedExpr {
                  ty: num_ty.clone(),
                  kind: TypedExprKind::Literal(TypedLiteral::Number(7.0)),
                  location: None,
                }],
                export_kind: TypedExportKind::Normal,
                is_async: false,
              }),
              location: None,
            },
            TypedExpr {
              ty: num_ty.clone(),
              kind: TypedExprKind::GlobalRef {
                ns: ns.clone(),
                def: Arc::from("h2"),
                def_id: None,
              },
              location: None,
            },
          ],
        },
        location: None,
      }),
    },
  };
  let h2_def = TypedDef {
    ns: ns.clone(),
    name: Arc::from("h2"),
    schema: num_ty.clone(),
    effects: TypedEffects::default(),
    kind: TypedDefKind::Const(TypedExpr {
      ty: num_ty.clone(),
      kind: TypedExprKind::Let {
        binding: TypedParam {
          sym: Arc::from("seed"),
          idx: 0,
          ty: num_ty.clone(),
        },
        init: Box::new(TypedExpr {
          ty: num_ty.clone(),
          kind: TypedExprKind::CallProc {
            proc: CalcitProc::AtomDeref,
            args: vec![TypedExpr {
              ty: ref_num_ty.clone(),
              kind: TypedExprKind::GlobalRef {
                ns: ns.clone(),
                def: Arc::from("r2"),
                def_id: None,
              },
              location: None,
            }],
          },
          location: None,
        }),
        body: vec![TypedExpr {
          ty: num_ty.clone(),
          kind: TypedExprKind::Lambda(TypedFn {
            params: vec![TypedParam {
              sym: Arc::from("_err"),
              idx: 1,
              ty: str_ty,
            }],
            rest_param: None,
            return_ty: num_ty.clone(),
            body: vec![TypedExpr {
              ty: num_ty.clone(),
              kind: TypedExprKind::Local {
                sym: Arc::from("seed"),
                idx: 0,
              },
              location: None,
            }],
            export_kind: TypedExportKind::Normal,
            is_async: false,
          }),
          location: None,
        }],
      },
      location: None,
    }),
  };

  let mut try_defs = BTreeMap::new();
  for d in [fail_def, r1_def, snapshot1_def, r2_def, h2_def] {
    try_defs.insert(d.name.clone(), d);
  }
  let mut try_modules = BTreeMap::new();
  try_modules.insert(
    ns.clone(),
    TypedModule {
      namespace: ns.clone(),
      defs: try_defs,
    },
  );
  let try_prog = TypedProgram {
    modules: try_modules,
    ..Default::default()
  };
  let mut try_ctx = EmitContext::new(&try_prog, false, Some(ns.clone()));
  let mut try_js = String::new();
  emit_module_definitions(&try_prog.modules[&ns], &mut try_ctx, &mut try_js);
  assert!(try_ctx.errors.is_empty(), "unexpected errors: {:?}", try_ctx.errors);
  let runnable_try = format!(
    "{RUNTIME_PREAMBLE}\n{}\nconsole.log(JSON.stringify([snapshot1, h2(\"e\")]));",
    try_js.replace("export const ", "const ").replace("export function ", "function ")
  );
  if let Some(stdout) = run_in_node(&runnable_try, "") {
    assert_eq!(stdout, "[7,7]");
  }

  // 2. 4835719527: off() -> false, on() -> true across all 6 input permutations of [a-trigger, b-cell, snapshot]
  let mk_bool_fn = |name: &str, val: bool| TypedDef {
    ns: ns.clone(),
    name: Arc::from(name),
    schema: bool_ty.clone(),
    effects: TypedEffects::default(),
    kind: TypedDefKind::Function(TypedFn {
      params: vec![],
      rest_param: None,
      return_ty: bool_ty.clone(),
      body: vec![TypedExpr {
        ty: bool_ty.clone(),
        kind: TypedExprKind::Literal(TypedLiteral::Bool(val)),
        location: None,
      }],
      export_kind: TypedExportKind::Normal,
      is_async: false,
    }),
  };
  let mk_guarded_ref = |name: &str, else_val: f64| TypedDef {
    ns: ns.clone(),
    name: Arc::from(name),
    schema: ref_num_ty.clone(),
    effects: TypedEffects::default(),
    kind: TypedDefKind::GlobalRef {
      value_ty: num_ty.clone(),
      init: Box::new(TypedExpr {
        ty: num_ty.clone(),
        kind: TypedExprKind::If {
          cond: Box::new(TypedExpr {
            ty: bool_ty.clone(),
            kind: TypedExprKind::CallDirect {
              callee_ns: ns.clone(),
              callee_def: Arc::from("off"),
              args: vec![],
            },
            location: None,
          }),
          then_branch: Box::new(TypedExpr {
            ty: num_ty.clone(),
            kind: TypedExprKind::GlobalRef {
              ns: ns.clone(),
              def: Arc::from("snapshot"),
              def_id: None,
            },
            location: None,
          }),
          else_branch: Box::new(TypedExpr {
            ty: num_ty.clone(),
            kind: TypedExprKind::Literal(TypedLiteral::Number(else_val)),
            location: None,
          }),
        },
        location: None,
      }),
    },
  };
  let a_trigger = mk_guarded_ref("a-trigger", 0.0);
  let b_cell = mk_guarded_ref("b-cell", 7.0);
  let snapshot_def = TypedDef {
    ns: ns.clone(),
    name: Arc::from("snapshot"),
    schema: num_ty.clone(),
    effects: TypedEffects::default(),
    kind: TypedDefKind::Const(TypedExpr {
      ty: num_ty.clone(),
      kind: TypedExprKind::If {
        cond: Box::new(TypedExpr {
          ty: bool_ty.clone(),
          kind: TypedExprKind::CallDirect {
            callee_ns: ns.clone(),
            callee_def: Arc::from("on"),
            args: vec![],
          },
          location: None,
        }),
        then_branch: Box::new(TypedExpr {
          ty: num_ty.clone(),
          kind: TypedExprKind::CallProc {
            proc: CalcitProc::AtomDeref,
            args: vec![TypedExpr {
              ty: ref_num_ty.clone(),
              kind: TypedExprKind::GlobalRef {
                ns: ns.clone(),
                def: Arc::from("b-cell"),
                def_id: None,
              },
              location: None,
            }],
          },
          location: None,
        }),
        else_branch: Box::new(TypedExpr {
          ty: num_ty.clone(),
          kind: TypedExprKind::Literal(TypedLiteral::Number(0.0)),
          location: None,
        }),
      },
      location: None,
    }),
  };
  let mut guard_defs = BTreeMap::new();
  for d in [
    mk_bool_fn("off", false),
    mk_bool_fn("on", true),
    a_trigger.clone(),
    b_cell.clone(),
    snapshot_def.clone(),
  ] {
    guard_defs.insert(d.name.clone(), d);
  }
  for perm in [
    vec![&a_trigger, &b_cell, &snapshot_def],
    vec![&a_trigger, &snapshot_def, &b_cell],
    vec![&b_cell, &a_trigger, &snapshot_def],
    vec![&b_cell, &snapshot_def, &a_trigger],
    vec![&snapshot_def, &a_trigger, &b_cell],
    vec![&snapshot_def, &b_cell, &a_trigger],
  ] {
    let (sorted, cycles) = topo_sort_module_value_defs_checked(&ns, &guard_defs, perm);
    assert!(cycles.is_empty(), "expected no unresolved cycles, got {cycles:?}");
    let names: Vec<&str> = sorted.iter().map(|d| d.name.as_ref()).collect();
    let pos_b = names.iter().position(|n| *n == "b-cell").unwrap();
    let pos_s = names.iter().position(|n| *n == "snapshot").unwrap();
    assert!(pos_b < pos_s, "b-cell must precede snapshot in {names:?}");
  }
  let mut guard_modules = BTreeMap::new();
  guard_modules.insert(
    ns.clone(),
    TypedModule {
      namespace: ns.clone(),
      defs: guard_defs,
    },
  );
  let guard_prog = TypedProgram {
    modules: guard_modules,
    ..Default::default()
  };
  let mut guard_ctx = EmitContext::new(&guard_prog, false, Some(ns.clone()));
  let mut guard_js = String::new();
  emit_module_definitions(&guard_prog.modules[&ns], &mut guard_ctx, &mut guard_js);
  assert!(guard_ctx.errors.is_empty(), "unexpected errors: {:?}", guard_ctx.errors);
  let runnable_guard = format!(
    "{RUNTIME_PREAMBLE}\n{}\nconsole.log(JSON.stringify([snapshot]));",
    guard_js.replace("export const ", "const ").replace("export function ", "function ")
  );
  if let Some(stdout) = run_in_node(&runnable_guard, "") {
    assert_eq!(stdout, "[7]");
  }

  // Also verify unresolvable dynamic mutual `may` cycle reports an ambiguity diagnostic instead of silently misordering.
  let mut opaque_defs = BTreeMap::new();
  for name in ["off", "on"] {
    opaque_defs.insert(
      Arc::from(name),
      TypedDef {
        ns: ns.clone(),
        name: Arc::from(name),
        schema: bool_ty.clone(),
        effects: TypedEffects::default(),
        kind: TypedDefKind::Function(TypedFn {
          params: vec![],
          rest_param: None,
          return_ty: bool_ty.clone(),
          body: vec![TypedExpr {
            ty: bool_ty.clone(),
            kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::GlobalCall {
              name: Arc::from("externalBool"),
              args: vec![],
            }),
            location: None,
          }],
          export_kind: TypedExportKind::Normal,
          is_async: false,
        }),
      },
    );
  }
  opaque_defs.insert(a_trigger.name.clone(), a_trigger);
  opaque_defs.insert(b_cell.name.clone(), b_cell);
  opaque_defs.insert(snapshot_def.name.clone(), snapshot_def);
  let mut opaque_modules = BTreeMap::new();
  opaque_modules.insert(
    ns.clone(),
    TypedModule {
      namespace: ns.clone(),
      defs: opaque_defs,
    },
  );
  let opaque_prog = TypedProgram {
    modules: opaque_modules,
    ..Default::default()
  };
  let mut opaque_ctx = EmitContext::new(&opaque_prog, false, Some(ns.clone()));
  let mut opaque_js = String::new();
  emit_module_definitions(&opaque_prog.modules[&ns], &mut opaque_ctx, &mut opaque_js);
  assert!(
    opaque_ctx
      .errors
      .iter()
      .any(|e| e.contains("ambiguous or cyclic module value initialization")),
    "expected ambiguity diagnostic, got {:?}",
    opaque_ctx.errors
  );

  // 3. 4835719521: 32-level doubled literal specialization chain completes linearly (< 1s, not 2^32 visits).
  let mut chain_defs = BTreeMap::new();
  let target_def = TypedDef {
    ns: ns.clone(),
    name: Arc::from("z-target"),
    schema: num_ty.clone(),
    effects: TypedEffects::default(),
    kind: TypedDefKind::Const(TypedExpr {
      ty: num_ty.clone(),
      kind: TypedExprKind::Literal(TypedLiteral::Number(1.0)),
      location: None,
    }),
  };
  chain_defs.insert(target_def.name.clone(), target_def.clone());
  let depth_n = 32_usize;
  for i in (0..=depth_n).rev() {
    let fn_name: Arc<str> = Arc::from(format!("f{i}"));
    let body_expr = if i == depth_n {
      TypedExpr {
        ty: num_ty.clone(),
        kind: TypedExprKind::If {
          cond: Box::new(TypedExpr {
            ty: bool_ty.clone(),
            kind: TypedExprKind::Local {
              sym: Arc::from("flag"),
              idx: 0,
            },
            location: None,
          }),
          then_branch: Box::new(TypedExpr {
            ty: num_ty.clone(),
            kind: TypedExprKind::GlobalRef {
              ns: ns.clone(),
              def: Arc::from("z-target"),
              def_id: None,
            },
            location: None,
          }),
          else_branch: Box::new(TypedExpr {
            ty: num_ty.clone(),
            kind: TypedExprKind::Literal(TypedLiteral::Number(0.0)),
            location: None,
          }),
        },
        location: None,
      }
    } else {
      let next_fn: Arc<str> = Arc::from(format!("f{}", i + 1));
      let mk_call = || TypedExpr {
        ty: num_ty.clone(),
        kind: TypedExprKind::CallDirect {
          callee_ns: ns.clone(),
          callee_def: next_fn.clone(),
          args: vec![TypedExpr {
            ty: bool_ty.clone(),
            kind: TypedExprKind::Local {
              sym: Arc::from("flag"),
              idx: 0,
            },
            location: None,
          }],
        },
        location: None,
      };
      TypedExpr {
        ty: num_ty.clone(),
        kind: TypedExprKind::CallProc {
          proc: CalcitProc::NativeAdd,
          args: vec![mk_call(), mk_call()],
        },
        location: None,
      }
    };
    chain_defs.insert(
      fn_name.clone(),
      TypedDef {
        ns: ns.clone(),
        name: fn_name,
        schema: num_ty.clone(),
        effects: TypedEffects::default(),
        kind: TypedDefKind::Function(TypedFn {
          params: vec![TypedParam {
            sym: Arc::from("flag"),
            idx: 0,
            ty: bool_ty.clone(),
          }],
          rest_param: None,
          return_ty: num_ty.clone(),
          body: vec![body_expr],
          export_kind: TypedExportKind::Normal,
          is_async: false,
        }),
      },
    );
  }
  let entry_val = TypedDef {
    ns: ns.clone(),
    name: Arc::from("a-entry"),
    schema: num_ty.clone(),
    effects: TypedEffects::default(),
    kind: TypedDefKind::Const(TypedExpr {
      ty: num_ty,
      kind: TypedExprKind::CallDirect {
        callee_ns: ns.clone(),
        callee_def: Arc::from("f0"),
        args: vec![TypedExpr {
          ty: bool_ty,
          kind: TypedExprKind::Literal(TypedLiteral::Bool(true)),
          location: None,
        }],
      },
      location: None,
    }),
  };
  chain_defs.insert(entry_val.name.clone(), entry_val.clone());
  let sorted_chain = topo_sort_module_value_defs(&ns, &chain_defs, vec![&entry_val, &target_def]);
  let chain_names: Vec<&str> = sorted_chain.iter().map(|d| d.name.as_ref()).collect();
  assert_eq!(chain_names, vec!["z-target", "a-entry"]);
}

#[test]
fn try_struct_assoc_and_try_with_runtime_js() {
  let _guard = calcit_core::program::lock_program_test_state();
  let snapshot_text = r#"
{} (:about |) (:package |demo.trystruct) (:version |0.1.0)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.trystruct/main!) (:mode :js) (:reload-fn 'demo.trystruct/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.trystruct
    %{} 'FileEntry
      :defs $ {}
        'Person $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Person (:name String) (:age Number)
          :examples $ []
          :schema $ quote StructDef
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                p $ Person :name |Ada :age 20
                ok-age $ match (try-struct-assoc p :age 21)
                  (:ok next) (:age next)
                  (:err _) -1
                ok-name $ match (try-struct-assoc p |name |Grace)
                  (:ok next) (if (&= (:name next) |Grace) 1 0)
                  (:err _) 0
                err-missing $ if (.err? (try-struct-assoc p :unknown 1)) 1 0
                err-type $ if (.err? (try-struct-assoc p :age |wrong)) 1 0
                err-key $ if (.err? (try-struct-assoc p 0 |bad)) 1 0
                err-recv $ if (.err? (try-struct-assoc 42 :age 1)) 1 0
                ok-multi $ match (&struct:try-with p :name |Lin :age 30)
                  (:ok next) (if (and (&= (:name next) |Lin) (&= (:age next) 30)) 1 0)
                  (:err _) 0
                err-multi $ if (.err? (&struct:try-with p :name |Lin :age |bad)) 1 0
              &+ ok-age (&+ ok-name (&+ err-missing (&+ err-type (&+ err-key (&+ err-recv (&+ ok-multi err-multi))))))
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.trystruct
"#;
  let ir = compile_and_lower_snapshot(snapshot_text, "demo.trystruct", &["Person", "main!"]);
  let js = emit_typed_program_to_js(&ir).expect("emit try-struct-assoc typed JS");
  if let Some(stdout) = run_in_node(&js, "console.log(JSON.stringify(main$bang()));") {
    // 21 + 1 + 1 + 1 + 1 + 1 + 1 + 1 = 28
    assert_eq!(stdout, "28");
  }
}

#[test]
fn generic_external_host_method_returning_ref_preserves_type_relationship_in_typed_js() {
  let _guard = calcit_core::program::lock_program_test_state();
  let snapshot_text = r#"
{} (:about |) (:package |demo.hooks) (:version |0.1.0)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.hooks/use-atom) (:mode :js) (:reload-fn 'demo.hooks/use-atom) (:target :browser)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.hooks
    %{} 'FileEntry
      :defs $ {}
        'ReactHooksHost $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defexternal ReactHooksHost (:target :browser)
            .use-cell $ Fn ReactHooksHost T (-> T) (:generics T)
            .use-ref-cell $ Fn ReactHooksHost (Ref Cell) (-> (Ref Cell)) (:generics Cell)
          :examples $ []
          :schema $ quote Trait
        'AtomState $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct AtomState (T)
            :cell $ Ref T
          :examples $ []
          :schema $ quote StructDef
        'use-atom $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn use-atom (hooks value)
            let
                host $ js-cast hooks ReactHooksHost
                cell $ .use-cell host $ ref value
                cell2 $ .use-ref-cell host cell
              AtomState :cell cell2
          :examples $ []
          :schema $ quote $ Fn JsObject T (-> (AtomState T)) (:generics T) (:features :js-ffi)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.hooks
"#;
  let ir = compile_and_lower_snapshot(snapshot_text, "demo.hooks", &["ReactHooksHost", "AtomState", "use-atom"]);
  calcit_core::typed_ir::validate_reachable_typed_js_target(&ir, &[("demo.hooks", "use-atom")])
    .unwrap_or_else(|err| panic!("generic external host method returning Ref must pass JS-target validation, got: {err:#?}"));
  let js = emit_typed_program_to_js(&ir).expect("emit generic external host method typed JS");
  if let Some(stdout) = run_in_node(
    &js,
    "const host = { useCell: (x) => x, useRefCell: (x) => x }; const state = use_atom(host, 42); console.log(JSON.stringify(state.cell.value));",
  ) {
    assert_eq!(stdout, "42");
  }
}

#[test]
fn nested_unqualified_named_type_and_union_key_roundtrip_in_typed_js() {
  let _guard = calcit_core::program::lock_program_test_state();
  let snapshot_text = r#"
{} (:about |) (:package |app.types) (:version |0.1.0)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'app.types/main!) (:mode :js) (:reload-fn 'app.types/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'app.types
    %{} 'FileEntry
      :defs $ {}
        'Store $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Store (:count Number)
          :examples $ []
          :schema $ quote StructDef
        'CoordKey $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defunion CoordKey Tag String
          :examples $ []
          :schema $ quote UnionDef
        'as-key $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn as-key (k) k
          :examples $ []
          :schema $ quote $ Fn CoordKey (-> CoordKey)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                opt-ok $ match (try-parse-cirru-edn-as "|%:: :Option :some (%{} :Store (:count 7))" (Option Store))
                  (:ok opt)
                    match opt
                      (:some s) (:count s)
                      (:none) -1
                  (:err _) -2
                res-ok $ match (try-parse-cirru-edn-as "|%:: :Result :ok (%{} :Store (:count 5))" (Result Store String))
                  (:ok inner)
                    match inner
                      (:ok s) (:count s)
                      (:err _) -1
                  (:err _) -2
                map-raw $ format-cirru-edn ({} ((as-key :tag-a) 1) ((as-key |code-a) 2))
                union-map-ok $ match (try-parse-cirru-edn-as map-raw (Map CoordKey Number))
                  (:ok m)
                    let
                        v-tag $ match (get m (as-key :tag-a))
                          (:some n) n
                          (:none) 0
                        v-str $ match (get m (as-key |code-a))
                          (:some n) n
                          (:none) 0
                        v-wrong-tag $ match (get m (as-key :code-a))
                          (:some _) 100
                          (:none) 0
                      &+ v-tag (&+ v-str v-wrong-tag)
                  (:err _) -10
                strict-tag-err $ if (.err? (try-parse-cirru-edn-as "|do |code-a" Tag)) 1 0
                strict-sym-err $ if (.err? (try-parse-cirru-edn-as "|do |code-a" Symbol)) 1 0
              &+ opt-ok (&+ res-ok (&+ union-map-ok (&+ strict-tag-err strict-sym-err)))
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.types
"#;
  let ir = compile_and_lower_snapshot(snapshot_text, "app.types", &["Store", "CoordKey", "as-key", "main!"]);
  let js = emit_typed_program_to_js(&ir).expect("emit nested decoder + union key typed JS");
  if let Some(stdout) = run_in_node(&js, "console.log(JSON.stringify(main$bang()));") {
    // 7 + 5 + (1 + 2 + 0) + 1 + 1 = 17
    assert_eq!(stdout, "17");
  }
}

#[test]
fn first_class_core_max_min_and_comparison_refs_in_typed_js() {
  let _guard = calcit_core::program::lock_program_test_state();
  let snapshot_text = r#"
{} (:about |) (:package |demo.firstclass) (:version |0.1.0)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.firstclass/main!) (:mode :js) (:reload-fn 'demo.firstclass/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.firstclass
    %{} 'FileEntry
      :defs $ {}
        'apply2 $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn apply2 (f a b) (f a b)
          :examples $ []
          :schema $ quote $ Fn (Fn Number Number (-> Number)) Number Number (-> Number)
        'apply2-cmp $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn apply2-cmp (f a b) (f a b)
          :examples $ []
          :schema $ quote $ Fn (Fn Number Number (-> Bool)) Number Number (-> Bool)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                hi $ .foldl ([] 1 9 3) 0 &max
                lo $ .foldl ([] 5 2 8) 10 &min
                hi2 $ apply2 &max 4 6
                lo2 $ apply2 &min 4 6
                lt-ok $ if (apply2-cmp < 1 2) 1 0
                le-ok $ if (apply2-cmp <= 2 2) 1 0
                gt-ok $ if (apply2-cmp > 3 2) 1 0
                ge-ok $ if (apply2-cmp >= 2 2) 1 0
                blank-count $ .len (.filter ([] |a "|  " |b "|") blank?)
              &+ hi (&+ lo (&+ hi2 (&+ lo2 (&+ lt-ok (&+ le-ok (&+ gt-ok (&+ ge-ok blank-count)))))))
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.firstclass
"#;
  let ir = compile_and_lower_snapshot(snapshot_text, "demo.firstclass", &["apply2", "apply2-cmp", "main!"]);
  let js = emit_typed_program_to_js(&ir).expect("emit first-class core refs typed JS");
  if let Some(stdout) = run_in_node(&js, "console.log(JSON.stringify(main$bang()));") {
    // 9 + 2 + 6 + 4 + 1 + 1 + 1 + 1 + 2 = 27
    assert_eq!(stdout, "27");
  }
}

#[test]
fn recursive_union_decoder_and_nullable_union_subtype_in_typed_js() {
  let _guard = calcit_core::program::lock_program_test_state();
  let snapshot_text = r#"
{} (:about |) (:package |demo.rec_union_js) (:version |0.1.0)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.rec_union_js/main!) (:mode :js) (:reload-fn 'demo.rec_union_js/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.rec_union_js
    %{} 'FileEntry
      :defs $ {}
        'StateKey $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defunion StateKey Tag String Number
          :examples $ []
          :schema $ quote UnionDef
        'StateValue $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defunion StateValue Bool Number String Tag (List (JsNullish StateValue)) (Map StateKey (JsNullish StateValue))
          :examples $ []
          :schema $ quote UnionDef
        'StateMap $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftype StateMap (Map StateKey (JsNullish StateValue))
          :examples $ []
          :schema $ quote (Map StateKey (JsNullish StateValue))
        'SceneStateNode $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defunion SceneStateNode Tag Number String Bool (List SceneStateNode) (Map Tag SceneStateNode)
          :examples $ []
          :schema $ quote UnionDef
        'count-state-map $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn count-state-map (m) (.len m)
          :examples $ []
          :schema $ quote $ Fn StateMap (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                raw $ {} (:a 1) (:b ({} (:c |hi) (:d ([] 2 true ({} (:e :leaf))))))
                decoded $ decode-map-as raw (Map Tag SceneStateNode)
                len-ok $ count-state-map decoded
                try-ok $ if (.ok? (try-decode-map-as raw SceneStateNode)) 1 0
                edn-ok $ if (.ok? (try-parse-cirru-edn-as "|{} (:x 1) (:y ([] :k ({} (:z |ok))))" SceneStateNode)) 1 0
                bad-map $ if (.err? (try-decode-map-as ({} (|bad-key 1)) SceneStateNode)) 1 0
                bad-edn $ if (.err? (try-parse-cirru-edn-as "|{} (|bad-key 1)" SceneStateNode)) 1 0
              &+ len-ok (&+ try-ok (&+ edn-ok (&+ bad-map bad-edn)))
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.rec_union_js
"#;
  let ir = compile_and_lower_snapshot(
    snapshot_text,
    "demo.rec_union_js",
    &["StateKey", "StateValue", "StateMap", "SceneStateNode", "count-state-map", "main!"],
  );
  calcit_core::typed_ir::validate_reachable_typed_js_target(&ir, &[("demo.rec_union_js", "main!")])
    .unwrap_or_else(|err| panic!("recursive union decoder + JsNullish subtype must pass JS-target validation, got: {err:#?}"));
  let js = emit_typed_program_to_js(&ir).expect("emit recursive union decoder typed JS");
  if let Some(stdout) = run_in_node(&js, "console.log(JSON.stringify(main$bang()));") {
    // len-ok(2) + try-ok(1) + edn-ok(1) + bad-map(1) + bad-edn(1) = 6
    assert_eq!(stdout, "6");
  }
}

#[test]
fn check_and_emit_skips_unreachable_defs_referencing_omitted_ffi_exports() {
  let _guard = program::lock_program_test_state();
  let num_ty = Arc::new(CalcitTypeAnnotation::Number);
  let fn0_num_schema = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(calcit_core::calcit::CalcitFnTypeAnnotation {
    open_reason: Default::default(),
    cases: Default::default(),
    guard: None,
    runtime_arity: None,
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    arg_types: vec![],
    return_type: num_ty.clone(),
    fn_kind: calcit_core::calcit::SchemaKind::Fn,
    rest_type: None,
    features: Arc::new(HashSet::new()),
  })));

  let make_num_fn = |ns: &str, name: &str, body: TypedExpr, export_kind: TypedExportKind| TypedDef {
    ns: Arc::from(ns),
    name: Arc::from(name),
    schema: fn0_num_schema.clone(),
    effects: Default::default(),
    kind: TypedDefKind::Function(TypedFn {
      params: vec![],
      rest_param: None,
      return_ty: num_ty.clone(),
      body: vec![body],
      is_async: false,
      export_kind,
    }),
  };

  let mut ffi_defs = BTreeMap::new();
  ffi_defs.insert(
    Arc::from("missing-file-ffi"),
    make_num_fn(
      "demo.ffi",
      "missing-file-ffi",
      TypedExpr::new(num_ty.clone(), TypedExprKind::Literal(TypedLiteral::Number(0.0))),
      TypedExportKind::JsFfi {
        source: calcit_core::js_ffi_source::JsFfiSource::File {
          path: "nonexistent-dir/missing-path-join.js".to_owned(),
        },
        modules: vec![],
        target: None,
      },
    ),
  );
  ffi_defs.insert(
    Arc::from("inline-ok"),
    make_num_fn(
      "demo.ffi",
      "inline-ok",
      TypedExpr::new(num_ty.clone(), TypedExprKind::Literal(TypedLiteral::Number(42.0))),
      TypedExportKind::Normal,
    ),
  );

  let mut main_defs = BTreeMap::new();
  main_defs.insert(
    Arc::from("entry"),
    make_num_fn(
      "demo.main",
      "entry",
      TypedExpr::new(num_ty.clone(), TypedExprKind::Literal(TypedLiteral::Number(1.0))),
      TypedExportKind::Normal,
    ),
  );
  main_defs.insert(
    Arc::from("reload!"),
    make_num_fn(
      "demo.main",
      "reload!",
      TypedExpr::new(num_ty.clone(), TypedExprKind::Literal(TypedLiteral::Number(2.0))),
      TypedExportKind::Normal,
    ),
  );
  main_defs.insert(
    Arc::from("unused-caller"),
    make_num_fn(
      "demo.main",
      "unused-caller",
      TypedExpr::new(
        num_ty.clone(),
        TypedExprKind::CallDirect {
          callee_ns: Arc::from("demo.ffi"),
          callee_def: Arc::from("missing-file-ffi"),
          args: vec![],
        },
      ),
      TypedExportKind::Normal,
    ),
  );
  main_defs.insert(
    Arc::from("unused-outer"),
    make_num_fn(
      "demo.main",
      "unused-outer",
      TypedExpr::new(
        num_ty.clone(),
        TypedExprKind::CallDirect {
          callee_ns: Arc::from("demo.main"),
          callee_def: Arc::from("unused-caller"),
          args: vec![],
        },
      ),
      TypedExportKind::Normal,
    ),
  );
  main_defs.insert(
    Arc::from("valid-helper"),
    make_num_fn(
      "demo.main",
      "valid-helper",
      TypedExpr::new(
        num_ty.clone(),
        TypedExprKind::CallDirect {
          callee_ns: Arc::from("demo.ffi"),
          callee_def: Arc::from("inline-ok"),
          args: vec![],
        },
      ),
      TypedExportKind::Normal,
    ),
  );

  let mut modules = BTreeMap::new();
  modules.insert(
    Arc::from("demo.ffi"),
    TypedModule {
      namespace: Arc::from("demo.ffi"),
      defs: ffi_defs,
    },
  );
  modules.insert(
    Arc::from("demo.main"),
    TypedModule {
      namespace: Arc::from("demo.main"),
      defs: main_defs,
    },
  );
  let program = TypedProgram {
    modules,
    external_schemas: BTreeMap::new(),
  };

  check_typed_js_emission(&program, "demo.main", "entry", &TypedJsEmitOptions::default())
    .expect("unreachable defs referencing omitted unreachable FFI exports must not fail check_typed_js_emission");

  let out_dir = tempfile::tempdir().expect("create temp emit dir");
  emit_typed_js_to_dir(&program, "demo.main", "entry", out_dir.path(), &TypedJsEmitOptions::default())
    .expect("emit_typed_js_to_dir should succeed without dangling imports");

  let main_js = std::fs::read_to_string(out_dir.path().join("demo.main.mjs")).expect("read demo.main.mjs");
  assert!(main_js.contains("export function entry("), "expected entry export:\n{main_js}");
  assert!(
    main_js.contains("export function valid_helper("),
    "expected unrelated valid unreachable export to be preserved:\n{main_js}"
  );
  assert!(
    !main_js.contains("missing_file_ffi"),
    "demo.main.mjs must not import omitted missing-file-ffi:\n{main_js}"
  );
  assert!(
    !main_js.contains("unused_caller") && !main_js.contains("unused_outer"),
    "demo.main.mjs must omit unreachable defs depending on omitted FFI exports:\n{main_js}"
  );

  let ffi_js = std::fs::read_to_string(out_dir.path().join("demo.ffi.mjs")).expect("read demo.ffi.mjs");
  assert!(
    ffi_js.contains("export function inline_ok("),
    "expected valid FFI module export to be preserved:\n{ffi_js}"
  );
  assert!(
    !ffi_js.contains("missing_file_ffi"),
    "expected missing-file-ffi to remain omitted:\n{ffi_js}"
  );
}

#[test]
fn check_typed_js_emission_still_rejects_reachable_def_importing_omitted_ffi_export() {
  struct TargetResetGuard(Option<calcit_core::snapshot::SnapshotTarget>);
  impl Drop for TargetResetGuard {
    fn drop(&mut self) {
      program::configure_entry_target(self.0);
    }
  }

  let _guard = program::lock_program_test_state();
  let _target_guard = TargetResetGuard(program::active_entry_target());
  program::configure_entry_target(Some(calcit_core::snapshot::SnapshotTarget::Node));

  let num_ty = Arc::new(CalcitTypeAnnotation::Number);
  let fn0_num_schema = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(calcit_core::calcit::CalcitFnTypeAnnotation {
    open_reason: Default::default(),
    cases: Default::default(),
    guard: None,
    runtime_arity: None,
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    arg_types: vec![],
    return_type: num_ty.clone(),
    fn_kind: calcit_core::calcit::SchemaKind::Fn,
    rest_type: None,
    features: Arc::new(HashSet::new()),
  })));

  let mut ffi_defs = BTreeMap::new();
  ffi_defs.insert(
    Arc::from("browser-only"),
    TypedDef {
      ns: Arc::from("demo.ffi"),
      name: Arc::from("browser-only"),
      schema: fn0_num_schema.clone(),
      effects: Default::default(),
      kind: TypedDefKind::Function(TypedFn {
        params: vec![],
        rest_param: None,
        return_ty: num_ty.clone(),
        body: vec![TypedExpr::new(num_ty.clone(), TypedExprKind::Literal(TypedLiteral::Number(7.0)))],
        is_async: false,
        export_kind: TypedExportKind::JsFfi {
          source: calcit_core::js_ffi_source::JsFfiSource::Inline("() => 7".to_owned()),
          modules: vec![],
          target: Some(calcit_core::snapshot::SnapshotTarget::Browser),
        },
      }),
    },
  );

  let mut main_defs = BTreeMap::new();
  main_defs.insert(
    Arc::from("main!"),
    TypedDef {
      ns: Arc::from("demo.main"),
      name: Arc::from("main!"),
      schema: fn0_num_schema,
      effects: Default::default(),
      kind: TypedDefKind::Function(TypedFn {
        params: vec![],
        rest_param: None,
        return_ty: num_ty.clone(),
        body: vec![TypedExpr::new(
          num_ty,
          TypedExprKind::CallDirect {
            callee_ns: Arc::from("demo.ffi"),
            callee_def: Arc::from("browser-only"),
            args: vec![],
          },
        )],
        is_async: false,
        export_kind: TypedExportKind::Normal,
      }),
    },
  );

  let mut modules = BTreeMap::new();
  modules.insert(
    Arc::from("demo.ffi"),
    TypedModule {
      namespace: Arc::from("demo.ffi"),
      defs: ffi_defs,
    },
  );
  modules.insert(
    Arc::from("demo.main"),
    TypedModule {
      namespace: Arc::from("demo.main"),
      defs: main_defs,
    },
  );
  let program = TypedProgram {
    modules,
    external_schemas: BTreeMap::new(),
  };

  let errs = check_typed_js_emission(&program, "demo.main", "main!", &TypedJsEmitOptions::default())
    .expect_err("reachable def importing omitted target-mismatched FFI export must still fail");
  assert!(
    errs
      .iter()
      .any(|e| e.contains("demo.main: imports `demo.ffi/browser-only` which was omitted by JavaScript target validation")),
    "unexpected errors: {errs:?}"
  );
}

#[test]
fn edn_value_wire_and_map_decode_roundtrip_and_rejections_in_typed_js() {
  let _guard = calcit_core::program::lock_program_test_state();
  let snapshot_text = r#"
{} (:about |) (:package |app.states) (:version |0.1.0)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'app.states/main!) (:mode :js) (:reload-fn 'app.states/main!)
  :files $ {}
    |app.states $ %{} 'FileEntry
      :defs $ {}
        'CoordKey $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defunion CoordKey Tag String
          :examples $ []
          :schema $ quote UnionDef
        'Store $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Store (:states (Map CoordKey EdnValue))
          :examples $ []
          :schema $ quote StructDef
        'Other $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Other (:x Number)
          :examples $ []
          :schema $ quote StructDef
        'OtherEnum $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum OtherEnum (:a Number)
          :examples $ []
          :schema $ quote EnumDef
        'as-key $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn as-key (k) k
          :examples $ []
          :schema $ quote $ Fn CoordKey (-> CoordKey)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                plain-wire "|%{} :Store (:states ({} (:root ({} (:nil nil) (:flag true) (:num 42) (:text |hi) (:tag :ok) (:sym 'alpha) (:items ([] 1 |two :three)) (:uniq (#{} :a :b)))) (|str-key false)))"
                plain-ok $ match (try-parse-cirru-edn-as plain-wire Store)
                  (:ok s0)
                    let
                        formatted $ format-cirru-edn s0
                        rt-edn-ok $ match (try-parse-cirru-edn-as formatted Store)
                          (:ok s1) (if (= s0 s1) 1 0)
                          (:err _) 0
                        encoded-map $ encode-map-as s0 Store
                        rt-map-ok $ match (try-decode-map-as encoded-map Store)
                          (:ok s2) (if (= s0 s2) 2 0)
                          (:err _) 0
                      &+ rt-edn-ok rt-map-ok
                  (:err _) 0
                explicit-ok $ match (try-parse-cirru-edn-as "|%{} :Store (:states ({} (:k (%:: :EdnValue :list ([] (%:: :EdnValue :number 7))))))" Store)
                  (:ok s3)
                    match (get (:states s3) (as-key :k))
                      (:some ev) (if (= ev (EdnValue :list ([] (EdnValue :number 7)))) 4 0)
                      (:none) 0
                  (:err _) 0
                plain-map-ok $ match (try-decode-map-as ({} (:states ({} ((as-key :root) ({} (:a 1) (:b true) (:c ([] |x :y 'z))))))) Store)
                  (:ok s4)
                    match (get (:states s4) (as-key :root))
                      (:some _) 8
                      (:none) 0
                  (:err _) 0
                bad-struct $ if (.err? (try-parse-cirru-edn-as "|%{} :Store (:states ({} (:k (%{} :Other (:x 1)))))" Store)) 16 0
                bad-enum $ if (.err? (try-parse-cirru-edn-as "|%{} :Store (:states ({} (:k (%:: :OtherEnum :a 1))))" Store)) 32 0
                bad-anon $ if (.err? (try-parse-cirru-edn-as "|%{} :Store (:states ({} (:k (:: :a 1))))" Store)) 64 0
              &+ plain-ok (&+ explicit-ok (&+ plain-map-ok (&+ bad-struct (&+ bad-enum bad-anon))))
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.states
"#;
  let ir = compile_and_lower_snapshot(
    snapshot_text,
    "app.states",
    &["CoordKey", "Store", "Other", "OtherEnum", "as-key", "main!"],
  );
  let js = emit_typed_program_to_js(&ir).expect("emit EdnValue wire decode typed JS");
  if let Some(stdout) = run_in_node(&js, "console.log(JSON.stringify(main$bang()));") {
    // 1 + 2 + 4 + 8 + 16 + 32 + 64 = 127
    assert_eq!(stdout, "127");
  }
}

#[test]
fn typed_json_codecs_roundtrip_and_errors_in_js() {
  let _guard = calcit_core::program::lock_program_test_state();
  let snapshot_text = r#"
{} (:about |) (:package |app.json) (:version |0.1.0)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'app.json/main!) (:mode :js) (:reload-fn 'app.json/main!)
  :files $ {}
    |app.json $ %{} 'FileEntry
      :defs $ {}
        'Status $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum Status (:idle) (:running Number) (:failed String Number)
          :examples $ []
          :schema $ quote EnumDef
        'Job $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Job (:id String) (:status Status) (:note (Option String)) (:tags (Set Tag)) (:scores (Map String Number))
          :examples $ []
          :schema $ quote StructDef
        'ScalarUnion $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defunion ScalarUnion Number String
          :examples $ []
          :schema $ quote UnionDef
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                j1 $ Job :id |j1 :status (Status :running 3) :note (Some |ok) :tags (#{} :fast :v2) :scores ({} (|a 10))
                j2 $ Job :id |j2 :status (Status :idle) :note None :tags (#{} :cold) :scores ({})
                j3 $ Job :id |j3 :status (Status :failed |io 500) :note None :tags (#{}) :scores ({})
                w1 $ format-json-as j1 Job
                w2 $ format-json-as j2 Job
                w3 $ format-json-as j3 Job
                ok1 $ if (= (Result :ok j1) (try-parse-json-as w1 Job)) 1 0
                ok2 $ if (= (Result :ok j2) (try-parse-json-as w2 Job)) 2 0
                ok3 $ if (= (Result :ok j3) (try-parse-json-as w3 Job)) 4 0
                ok-omit $ if (= (Result :ok j2) (try-parse-json-as "|{\"id\":\"j2\",\"status\":\"idle\",\"tags\":[\"cold\"],\"scores\":{}}" Job)) 8 0
                u-str $ format-json-as |hi ScalarUnion
                ok-union $ if (= (Result :ok |hi) (try-parse-json-as u-str ScalarUnion)) 16 0
                err-syn $ if (.err? (try-parse-json-as "|{bad" Job)) 32 0
                err-miss $ if (.err? (try-parse-json-as "|{\"status\":\"idle\",\"tags\":[],\"scores\":{}}" Job)) 64 0
                err-extra $ if (.err? (try-parse-json-as "|{\"id\":\"j2\",\"status\":\"idle\",\"tags\":[],\"scores\":{},\"x\":1}" Job)) 128 0
                err-arity $ if (.err? (try-parse-json-as "|[\"running\",1,2]" Status)) 256 0
                err-tag $ if (.err? (try-parse-json-as "|\"nope\"" Status)) 512 0
                err-dup $ if (.err? (try-parse-json-as "|[1,1]" (Set Number))) 1024 0
              &+ ok1 (&+ ok2 (&+ ok3 (&+ ok-omit (&+ ok-union (&+ err-syn (&+ err-miss (&+ err-extra (&+ err-arity (&+ err-tag err-dup)))))))))
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.json
"#;
  let ir = compile_and_lower_snapshot(snapshot_text, "app.json", &["Status", "Job", "ScalarUnion", "main!"]);
  let js = emit_typed_program_to_js(&ir).expect("emit typed JSON codecs JS");
  if let Some(stdout) = run_in_node(&js, "console.log(JSON.stringify(main$bang()));") {
    // 1 + 2 + 4 + 8 + 16 + 32 + 64 + 128 + 256 + 512 + 1024 = 2047
    assert_eq!(stdout, "2047");
  }
}

#[test]
fn typed_js_codegen_schema_directed_format_cirru_edn_as_and_compact_buf_parity() {
  let _guard = program::lock_program_test_state();
  let snapshot_text = r#"
{} (:about |) (:package |app.edn) (:version |0.1.0)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'app.edn/main!) (:mode :js) (:reload-fn 'app.edn/main!)
  :files $ {}
    |app.edn $ %{} 'FileEntry
      :defs $ {}
        'Status $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum Status (:idle) (:running Number) (:failed String Number)
          :examples $ []
          :schema $ quote EnumDef
        'Packet $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Packet (:id String) (:status Status) (:note (Option String)) (:payload Buffer)
          :examples $ []
          :schema $ quote StructDef
        'ItemUnion $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defunion ItemUnion Number Status
          :examples $ []
          :schema $ quote UnionDef
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                p1 $ Packet :id |pkt-1 :status (Status :running 3) :note None :payload (&buffer 0xca 0xfe 0x01)
                p2 $ Packet :id |pkt-2 :status (Status :idle) :note (Some |ok) :payload (&buffer)
                w1 $ format-cirru-edn-as p1 Packet
                w2 $ format-cirru-edn-as p2 Packet
                c1 $ if (= w1 "|{} (:id |pkt-1) (:payload (buf cafe01)) (:status (:: :running 3))") 1 0
                c2 $ if (= w2 "|{} (:id |pkt-2) (:note |ok) (:payload (buf)) (:status :idle)") 2 0
                c3 $ if (= (Result :ok p1) (try-parse-cirru-edn-as w1 Packet)) 4 0
                c4 $ if (= (Result :ok p2) (try-parse-cirru-edn-as w2 Packet)) 8 0
                c5 $ if (= (Result :ok (&buffer 0xca 0xfe 0x01)) (try-parse-cirru-edn-as "|buf ca fe 01" Buffer)) 16 0
                c6 $ if (= (Result :ok (&buffer 0xca 0xfe 0x01)) (try-parse-cirru-edn-as "|buf |cafe01" Buffer)) 32 0
                c7 $ if (= (Result :ok (Status :failed |io 500)) (try-parse-cirru-edn-as "|[] :failed |io 500" Status)) 64 0
                u1 $ format-cirru-edn-as (Status :idle) ItemUnion
                u2 $ format-cirru-edn-as (Status :running 9) ItemUnion
                c8 $ if (and (= u1 "|do :idle") (= (Result :ok (Status :idle)) (try-parse-cirru-edn-as u1 ItemUnion))) 128 0
                c9 $ if (and (= u2 "|:: :running 9") (= (Result :ok (Status :running 9)) (try-parse-cirru-edn-as u2 ItemUnion))) 256 0
                c10 $ match (edn:parse "|[] :running 5")
                  (:ok doc) (if (= (Result :ok (Status :running 5)) (try-decode-map-as doc Status)) 512 0)
                  (:err _) 0
                c11 $ if (= "|buf cafe01" (trim (format-cirru-edn (&buffer 0xca 0xfe 0x01)))) 1024 0
              &+ c1 (&+ c2 (&+ c3 (&+ c4 (&+ c5 (&+ c6 (&+ c7 (&+ c8 (&+ c9 (&+ c10 c11)))))))))
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.edn
"#;
  let ir = compile_and_lower_snapshot(snapshot_text, "app.edn", &["Status", "Packet", "ItemUnion", "main!"]);
  let js = emit_typed_program_to_js(&ir).expect("emit typed static EDN codecs JS");
  if let Some(stdout) = run_in_node(&js, "console.log(JSON.stringify(main$bang()));") {
    assert_eq!(stdout, "2047");
  }
}

fn run_native_zero_arg_fn(ns: &str, def: &str) -> Calcit {
  let stack = CallStackList::default();
  let val = calcit_core::runner::evaluate_symbol_from_program(def, ns, None, &stack)
    .unwrap_or_else(|e| panic!("native lookup `{ns}/{def}` failed: {e}"));
  match val {
    Calcit::Fn { info, .. } => {
      calcit_core::runner::run_fn(&[], &info, &stack).unwrap_or_else(|e| panic!("native run `{ns}/{def}` failed: {e}"))
    }
    other => panic!("expected Fn for `{ns}/{def}`, got {other:?}"),
  }
}

fn extract_js_function_block<'a>(js: &'a str, fn_header_prefix: &str) -> &'a str {
  let start = js
    .find(fn_header_prefix)
    .unwrap_or_else(|| panic!("missing `{fn_header_prefix}` in emitted JS"));
  let rest = &js[start..];
  let end = rest.find("\n}\n").map(|i| i + 3).unwrap_or(rest.len());
  &rest[..end]
}

#[test]
fn devirtualizes_concrete_trait_and_method_calls_while_preserving_dyn_and_native_parity() {
  let _guard = program::lock_program_test_state();
  let snapshot_text = r#"{} (:package |typed-ir-js-devirt)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.devirt/main!) (:mode :native) (:reload-fn 'demo.devirt/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.devirt
    %{} 'FileEntry
      :defs $ {}
        'Greeter $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait Greeter
            .greet $ Fn Self String (-> String)
          :examples $ []
          :schema nil
        'Sizer $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait Sizer
            .size $ Fn Self (-> Number)
          :examples $ []
          :schema nil
        'Person $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Person (:name String) (:impls Greeter Sizer)
          :examples $ []
          :schema nil
        'Shape $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum Shape (:circle Number) (:rect Number Number) (:impls Sizer)
          :examples $ []
          :schema nil
        'person-size $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn person-size (p)
            &str:count (:name p)
          :examples $ []
          :schema $ quote $ Fn Person (-> Number)
        'Person:Greeter $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl Person Greeter
            .greet $ fn (self suffix)
              fn-type $ Fn Person String (-> String)
              &str:concat (:name self) suffix
          :examples $ []
          :schema nil
        'Person:Sizer $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl Person Sizer
            .size person-size
          :examples $ []
          :schema nil
        'Shape:Sizer $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl Shape Sizer
            .size $ fn (self)
              fn-type $ Fn Shape (-> Number)
              match self
                (:circle r) (&* r r)
                (:rect w h) (&* w h)
          :examples $ []
          :schema nil
        'greet-concrete $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn greet-concrete (p)
            &str:concat (&trait-call Greeter :greet p |!) (.greet p |?)
          :examples $ []
          :schema $ quote $ Fn Person (-> String)
        'size-concrete $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn size-concrete (p s)
            &+ (&trait-call Sizer :size p) (&trait-call Sizer :size s)
          :examples $ []
          :schema $ quote $ Fn Person Shape (-> Number)
        'greet-dyn $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn greet-dyn (obj)
            &str:concat (&trait-call Greeter :greet obj |!) (.greet obj |?)
          :examples $ []
          :schema $ quote $ Fn (Dyn Greeter) (-> String)
        'unwrap-opt $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn unwrap-opt (opt)
            if (.some? opt) (.unwrap-or opt 0) 99
          :examples $ []
          :schema $ quote $ Fn (Option Number) (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                p $ Person :name |Ada
                s $ Shape :rect 3 4
                dyn-p $ dyn:box p Greeter
                g1 $ greet-concrete p
                g2 $ greet-dyn dyn-p
                sz $ size-concrete p s
                opt-sum $ &+ (unwrap-opt (Some 5)) (unwrap-opt None)
              &+ (&+ (&str:count g1) (&str:count g2)) (&+ sz opt-sum)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.devirt
"#;

  let ir = compile_and_lower_snapshot(
    snapshot_text,
    "demo.devirt",
    &[
      "Greeter",
      "Sizer",
      "Person",
      "Shape",
      "person-size",
      "Person:Greeter",
      "Person:Sizer",
      "Shape:Sizer",
      "greet-concrete",
      "size-concrete",
      "greet-dyn",
      "unwrap-opt",
      "main!",
    ],
  );
  let js = emit_typed_program_to_js(&ir).expect("emit devirtualized typed JS");

  // Concrete nominal trait & method calls bypass `$traitCall` and `$callMethod`
  // and call the resolved `defimpl` target function directly.
  let greet_concrete_js = extract_js_function_block(&js, "export function greet_concrete(");
  assert!(
    !greet_concrete_js.contains("$traitCall(") && !greet_concrete_js.contains("$callMethod("),
    "unexpected dynamic dispatch in greet_concrete:\n{greet_concrete_js}"
  );
  assert!(
    greet_concrete_js.contains("(p, \"!\")") && greet_concrete_js.contains("(p, \"?\")"),
    "expected direct devirtualized calls in greet_concrete:\n{greet_concrete_js}"
  );

  // `GlobalRef` impl method (`person-size`) and enum impl (`Shape:Sizer`) devirtualize directly.
  let size_concrete_js = extract_js_function_block(&js, "export function size_concrete(");
  assert!(
    size_concrete_js.contains("person_size(p)"),
    "expected direct `person_size(p)` call in size_concrete:\n{size_concrete_js}"
  );
  assert!(
    !size_concrete_js.contains("$traitCall(") && !size_concrete_js.contains("$callMethod("),
    "unexpected dynamic dispatch in size_concrete:\n{size_concrete_js}"
  );

  // `Dyn Greeter` MUST keep dynamic `$traitCall` dispatch (never devirtualized).
  let greet_dyn_js = extract_js_function_block(&js, "export function greet_dyn(");
  assert!(
    greet_dyn_js.contains("$traitCall(\"demo.devirt/Greeter\", \"greet\", obj, \"!\")")
      && greet_dyn_js.contains("$traitCall(\"demo.devirt/Greeter\", \"greet\", obj, \"?\")"),
    "expected dynamic dispatch preserved for Dyn trait in greet_dyn:\n{greet_dyn_js}"
  );

  // Concrete `Option` dot-methods bypass `$callMethod` and inline directly without `$optionUnwrapOr`.
  let unwrap_opt_js = extract_js_function_block(&js, "export function unwrap_opt(");
  assert!(
    !unwrap_opt_js.contains("$callMethod(") && !unwrap_opt_js.contains("$optionUnwrapOr(") && !unwrap_opt_js.contains("$assertBool("),
    "unexpected generic helper in unwrap_opt:\n{unwrap_opt_js}"
  );
  assert!(
    unwrap_opt_js.contains(".tag === \"some\"") && unwrap_opt_js.contains("(opt).$0"),
    "expected direct Option fast paths in unwrap_opt:\n{unwrap_opt_js}"
  );

  // Native vs JS runtime parity:
  // g1 = "Ada!Ada?" (8), g2 = "Ada!Ada?" (8), sz = 3 + 12 = 15, opt-sum = 5 + 99 = 104 => 135
  let native_res = run_native_zero_arg_fn("demo.devirt", "main!");
  assert_eq!(native_res, Calcit::Number(135.0));
  if let Some(stdout) = run_in_node(&js, "console.log(JSON.stringify(main$bang()));") {
    assert_eq!(stdout, "135");
  }
}

#[test]
fn devirtualizes_cross_module_trait_calls_in_per_namespace_js_modules() {
  let _guard = program::lock_program_test_state();
  let snapshot_text = r#"{} (:package |typed-ir-js-xmod-devirt)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.app/main!) (:mode :native) (:reload-fn 'demo.app/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'demo.types $ %{} 'FileEntry
      :defs $ {}
        'Labelled $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait Labelled
            .label $ Fn Self (-> String)
          :examples $ []
          :schema nil
        'Box $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Box (:tag String) (:impls Labelled)
          :examples $ []
          :schema nil
        'Box:Labelled $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl Box Labelled
            .label $ fn (self)
              fn-type $ Fn Box (-> String)
              &str:concat |box: (:tag self)
          :examples $ []
          :schema nil
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.types
    'demo.app $ %{} 'FileEntry
      :defs $ {}
        'read-box $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn read-box (b)
            &str:concat (&trait-call Labelled :label b) (.label b)
          :examples $ []
          :schema $ quote $ Fn Box (-> String)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            &str:count (read-box (Box :tag |ok))
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.app
          :require
            demo.types :refer $ Labelled Box
"#;

  let edn = cirru_edn::parse(snapshot_text).expect("parse snapshot");
  let mut snap = calcit_core::snapshot::load_snapshot_data(&edn, "calcit.cirru").expect("load snapshot");
  let core = calcit_core::load_core_snapshot().expect("load core snapshot");
  for (core_ns, file) in core.files {
    snap.files.entry(core_ns).or_insert(file);
  }
  let project_ns: HashSet<String> = HashSet::from(["demo.types".to_owned(), "demo.app".to_owned()]);
  preprocess::set_project_namespaces(&project_ns);
  {
    let mut data = program::PROGRAM_CODE_DATA.write().expect("write program data");
    *data = program::extract_program_data(&snap).expect("extract program data");
  }
  let warnings = RefCell::new(vec![]);
  preprocess::ensure_ns_def_compiled(
    calcit_core::calcit::CORE_NS,
    calcit_core::calcit::BUILTIN_IMPLS_ENTRY,
    &warnings,
    &CallStackList::default(),
  )
  .expect("bootstrap core impls");
  for (ns, def) in [
    ("demo.types", "Labelled"),
    ("demo.types", "Box"),
    ("demo.types", "Box:Labelled"),
    ("demo.app", "read-box"),
    ("demo.app", "main!"),
  ] {
    preprocess::ensure_ns_def_compiled(ns, def, &warnings, &CallStackList::default())
      .unwrap_or_else(|e| panic!("preprocess {ns}/{def} failed: {e}"));
  }
  let compiled = program::clone_compiled_program_snapshot().expect("clone compiled");
  let ir = lower_compiled_program(&compiled, Some(&project_ns)).expect("lower to Typed Core IR");

  let tmp = tempfile::tempdir().expect("tempdir");
  let emit_res =
    emit_typed_js_to_dir(&ir, "demo.app", "main!", tmp.path(), &TypedJsEmitOptions::default()).expect("emit cross-module typed JS dir");
  let app_mjs = std::fs::read_to_string(tmp.path().join("demo.app.mjs")).expect("read demo.app.mjs");

  assert!(
    app_mjs.contains("from \"./demo.types.mjs\""),
    "expected cross-module impl function import in demo.app.mjs:\n{app_mjs}"
  );
  let read_box_js = extract_js_function_block(&app_mjs, "export function read_box(");
  assert!(
    read_box_js.contains("demo$dottypes__") && read_box_js.contains("(b)"),
    "expected cross-module devirtualized call in read_box:\n{read_box_js}"
  );
  assert!(
    !read_box_js.contains("$traitCall(") && !read_box_js.contains("$callMethod("),
    "unexpected dynamic dispatch in read_box:\n{read_box_js}"
  );

  // Native vs multi-file JS execution parity: "box:okbox:ok".len() == 12
  let native_res = run_native_zero_arg_fn("demo.app", "main!");
  assert_eq!(native_res, Calcit::Number(12.0));

  if Command::new("node").arg("--version").output().is_ok_and(|o| o.status.success()) {
    let app_path = tmp.path().join("demo.app.mjs");
    let script = format!(
      "import {{ main$bang }} from {:?}; console.log(JSON.stringify(main$bang()));",
      app_path.to_string_lossy()
    );
    let output = Command::new("node")
      .args(["--input-type=module", "-e", &script])
      .output()
      .expect("run node on multi-module output");
    assert!(
      output.status.success(),
      "node multi-module execution failed:\n{}\n{}",
      String::from_utf8_lossy(&output.stdout),
      String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "12");
    let _ = emit_res;
  }
}

#[test]
fn emits_monomorphic_struct_field_reads_and_updates_matching_native_semantics() {
  let _guard = program::lock_program_test_state();
  let snapshot_text = r#"{} (:package |typed-ir-js-struct-opt)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.structopt/main!) (:mode :native) (:reload-fn 'demo.structopt/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.structopt
    %{} 'FileEntry
      :defs $ {}
        'Point $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Point (:x Number) (:y Number) (:z Number)
          :examples $ []
          :schema nil
        '*seq $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defref *seq 0
          :examples $ []
          :schema $ quote $ Ref Number
        'next-seq! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn next-seq! ()
            let
                n $ &+ @*seq 1
              reset! *seq n
              , n
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'make-point $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn make-point (x y z)
            Point :x x :y y :z z
          :examples $ []
          :schema $ quote $ Fn Number Number Number (-> Point)
        'bump-x $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn bump-x (p dx)
            &struct:assoc p :x (&+ (:x p) dx)
          :examples $ []
          :schema $ quote $ Fn Point Number (-> Point)
        'bump-ordered $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn bump-ordered (p dx dy)
            &struct:with p :x (&+ (:x p) dx) :y (&+ (:y p) dy)
          :examples $ []
          :schema $ quote $ Fn Point Number Number (-> Point)
        'bump-reordered! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn bump-reordered! (p)
            &struct:with p :z (next-seq!) :x (next-seq!)
          :examples $ []
          :schema $ quote $ Fn Point (-> Point)
        'bump-expr-target $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn bump-expr-target (dx)
            &struct:assoc (make-point 1 2 3) :x dx
          :examples $ []
          :schema $ quote $ Fn Number (-> Point)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            reset! *seq 0
            let
                p0 $ Point :x 10 :y 20 :z 30
                p1 $ bump-x p0 5
                p2 $ bump-ordered p1 2 3
                p3 $ bump-reordered! p2
                p4 $ bump-expr-target 7
                order-check $ &+ (&* (:z p3) 100) (&* (:x p3) 10)
              &+ (&+ order-check (:y p3)) (&+ (:x p4) (&+ (:y p4) (:z p4)))
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.structopt
"#;

  let ir = compile_and_lower_snapshot(
    snapshot_text,
    "demo.structopt",
    &[
      "Point",
      "*seq",
      "next-seq!",
      "make-point",
      "bump-x",
      "bump-ordered",
      "bump-reordered!",
      "bump-expr-target",
      "main!",
    ],
  );
  let js = emit_typed_program_to_js(&ir).expect("emit struct-optimized typed JS");

  // Single-field update on local emits monomorphic `({ __struct: ..., x: ..., y: (p).y, z: (p).z })` without `Object.freeze`.
  let bump_x_js = extract_js_function_block(&js, "export function bump_x(");
  assert!(
    bump_x_js.contains("({ __struct: \"demo.structopt/Point\","),
    "expected monomorphic struct literal in bump_x:\n{bump_x_js}"
  );
  assert!(
    !bump_x_js.contains("Object.freeze("),
    "unexpected Object.freeze on runtime struct literal in bump_x:\n{bump_x_js}"
  );
  assert!(
    !bump_x_js.contains("$cloneStruct(") && !bump_x_js.contains("$structAssoc(") && !bump_x_js.contains("$structGet("),
    "unexpected generic struct helper in bump_x:\n{bump_x_js}"
  );

  // Ordered multi-field update on local emits monomorphic literal.
  let bump_ordered_js = extract_js_function_block(&js, "export function bump_ordered(");
  assert!(
    bump_ordered_js.contains("({ __struct: \"demo.structopt/Point\","),
    "expected monomorphic struct literal in bump_ordered:\n{bump_ordered_js}"
  );
  assert!(
    !bump_ordered_js.contains("$cloneStruct(") && !bump_ordered_js.contains("$structWith("),
    "unexpected generic struct helper in bump_ordered:\n{bump_ordered_js}"
  );

  // Out-of-order multi-field update preserves exact left-to-right evaluation order via inline spread.
  let bump_reordered_js = extract_js_function_block(&js, "export function bump_reordered$bang(");
  assert!(
    bump_reordered_js.contains("({ ...p, z: next_seq$bang(), x: next_seq$bang() })"),
    "expected order-preserving inline spread in bump_reordered!:\n{bump_reordered_js}"
  );
  assert!(
    !bump_reordered_js.contains("$cloneStruct("),
    "unexpected $cloneStruct in bump_reordered!:\n{bump_reordered_js}"
  );

  // Non-local expression target evaluates target once via inline spread without `$cloneStruct`.
  let bump_expr_js = extract_js_function_block(&js, "export function bump_expr_target(");
  assert!(
    bump_expr_js.contains("({ ...(make_point(1, 2, 3)), x: dx })"),
    "expected single-eval inline spread in bump_expr_target:\n{bump_expr_js}"
  );
  assert!(
    !bump_expr_js.contains("$cloneStruct("),
    "unexpected $cloneStruct in bump_expr_target:\n{bump_expr_js}"
  );

  // Native vs JS runtime parity:
  // order-check = 1*100 + 2*10 = 120; y = 23; p4 sum = 7 + 2 + 3 = 12 => 155
  let native_res = run_native_zero_arg_fn("demo.structopt", "main!");
  assert_eq!(native_res, Calcit::Number(155.0));
  if let Some(stdout) = run_in_node(&js, "console.log(JSON.stringify(main$bang()));") {
    assert_eq!(stdout, "155");
  }
}

#[test]
fn optimizes_local_non_escaping_option_and_result_fast_paths_with_native_parity() {
  let _guard = program::lock_program_test_state();
  let snapshot_text = r#"
{} (:about |Wave 2 Option/Result fast-path test) (:package |demo)
  :entries $ {}
    :default $ {} (:init-fn |demo.optfast/main!) (:reload-fn |demo.optfast/main!) (:mode :native) (:version |0.0.1) (:modules $ [])
  :files $ {}
    |demo.optfast $ %{} 'FileEntry
      :defs $ {}
        '*calls $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defref *calls 0
          :examples $ []
          :schema $ quote $ Ref Number
        'bump! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn bump! ()
            let
                n $ &+ @*calls 1
              reset! *calls n
              , n
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'opt-match-direct $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn opt-match-direct (opt d)
            match opt
              (:some v) (&+ v 10)
              (:none) d
          :examples $ []
          :schema $ quote $ Fn (Option Number) Number (-> Number)
        'res-match-direct $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn res-match-direct (res d)
            match res
              (:ok v) (&+ v 1)
              (:err _e) d
          :examples $ []
          :schema $ quote $ Fn (Result Number String) Number (-> Number)
        'map-lookup-match $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn map-lookup-match (m k d)
            match (&map:get m k)
              (:some v) (&+ v 2)
              (:none) d
          :examples $ []
          :schema $ quote $ Fn (Map Tag Number) Tag Number (-> Number)
        'map-lookup-unwrap $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn map-lookup-unwrap (m k d)
            .unwrap-or (&map:get m k) d
          :examples $ []
          :schema $ quote $ Fn (Map Tag Number) Tag Number (-> Number)
        'list-first-inline $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn list-first-inline (xs d)
            let
                h $ match (.first xs)
                  (:some v) v
                  (:none) d
                t $ match (.last xs)
                  (:some v) v
                  (:none) d
              &+ h t
          :examples $ []
          :schema $ quote $ Fn (List Number) Number (-> Number)
        'opt-chained-combinators $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn opt-chained-combinators (opt d)
            .unwrap-or-else (.map opt (fn (x) (&* x 3))) (fn () d)
          :examples $ []
          :schema $ quote $ Fn (Option Number) Number (-> Number)
        'res-fold-inline $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn res-fold-inline (res)
            .fold res (fn (_e) 0) (fn (v) (&+ v 5))
          :examples $ []
          :schema $ quote $ Fn (Result Number String) (-> Number)
        'eager-fallback-unwrap $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn eager-fallback-unwrap (opt)
            .unwrap-or opt (bump!)
          :examples $ []
          :schema $ quote $ Fn (Option Number) (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            reset! *calls 0
            let
                m $ {} (:a 4) (:b 8)
                xs $ [] 3 9
                empty-xs $ []
                a $ opt-match-direct (Option :some 5) 0
                b $ opt-match-direct (Option :none) 7
                c $ res-match-direct (Result :ok 6) 0
                d $ res-match-direct (Result :err |bad) 2
                e $ map-lookup-match m :a 0
                f $ map-lookup-match m :missing 3
                g $ map-lookup-unwrap m :b 1
                h $ list-first-inline xs 0
                i $ list-first-inline empty-xs 1
                j $ opt-chained-combinators (Option :some 4) 0
                k $ opt-chained-combinators (Option :none) 5
                l $ res-fold-inline (Result :ok 10)
                n $ eager-fallback-unwrap (Option :some 20)
                calls @*calls
              &+ a (&+ b (&+ c (&+ d (&+ e (&+ f (&+ g (&+ h (&+ i (&+ j (&+ k (&+ l (&+ n calls))))))))))))
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.optfast
"#;

  let ir = compile_and_lower_snapshot(
    snapshot_text,
    "demo.optfast",
    &[
      "*calls",
      "bump!",
      "opt-match-direct",
      "res-match-direct",
      "map-lookup-match",
      "map-lookup-unwrap",
      "list-first-inline",
      "opt-chained-combinators",
      "res-fold-inline",
      "eager-fallback-unwrap",
      "main!",
    ],
  );
  let js = emit_typed_program_to_js(&ir).expect("emit Option/Result optimized typed JS");

  // Exhaustive Option/Result match emits direct `if/else` without `switch` or `fields.length`.
  let opt_match_js = extract_js_function_block(&js, "export function opt_match_direct(");
  assert!(
    opt_match_js.contains("if ((opt).tag === \"some\")")
      && !opt_match_js.contains("switch (")
      && !opt_match_js.contains(".fields.length"),
    "expected direct Option if/else in opt_match_direct:\n{opt_match_js}"
  );
  let res_match_js = extract_js_function_block(&js, "export function res_match_direct(");
  assert!(
    res_match_js.contains("if ((res).tag === \"ok\")")
      && !res_match_js.contains("switch (")
      && !res_match_js.contains(".fields.length"),
    "expected direct Result if/else in res_match_direct:\n{res_match_js}"
  );

  // Non-escaping map:get match & unwrap-or on Map<Tag, Number> use single `.get(k)` lookup without `.has(k)` or `$mapGet`.
  let map_match_js = extract_js_function_block(&js, "export function map_lookup_match(");
  assert!(
    map_match_js.contains("(m).get(k)")
      && map_match_js.contains("!== undefined")
      && !map_match_js.contains(".has(")
      && !map_match_js.contains("$mapGet"),
    "expected single-lookup fused map match in map_lookup_match:\n{map_match_js}"
  );
  let map_unwrap_js = extract_js_function_block(&js, "export function map_lookup_unwrap(");
  assert!(
    map_unwrap_js.contains("(m).get(k)")
      && map_unwrap_js.contains("!== undefined")
      && !map_unwrap_js.contains(".has(")
      && !map_unwrap_js.contains("$mapGet")
      && !map_unwrap_js.contains("$optionUnwrapOr"),
    "expected single-lookup fused map unwrap-or in map_lookup_unwrap:\n{map_unwrap_js}"
  );

  // Non-escaping list .first / .last inline match avoids IIFE and `$listFirst`/`$listLast`.
  let list_first_js = extract_js_function_block(&js, "export function list_first_inline(");
  assert!(
    list_first_js.contains("(xs).length > 0 ? (xs)[0]")
      && list_first_js.contains("(xs)[(xs).length - 1]")
      && !list_first_js.contains("$listFirst")
      && !list_first_js.contains("$listLast")
      && !list_first_js.contains("(() =>"),
    "expected inline list first/last without IIFE in list_first_inline:\n{list_first_js}"
  );

  // Chained Option `.map` + `.unwrap-or-else` and Result `.fold` eliminate closures and helpers.
  let chained_js = extract_js_function_block(&js, "export function opt_chained_combinators(");
  assert!(
    chained_js.contains("if ((opt).tag === \"some\")")
      && !chained_js.contains("$optionMap")
      && !chained_js.contains("$optionUnwrapOrElse")
      && !chained_js.contains("=>"),
    "expected fused Option combinators without closures in opt_chained_combinators:\n{chained_js}"
  );
  let res_fold_js = extract_js_function_block(&js, "export function res_fold_inline(");
  assert!(
    res_fold_js.contains("if ((res).tag === \"ok\")") && !res_fold_js.contains("$resultFold") && !res_fold_js.contains("=>"),
    "expected inline Result fold in res_fold_inline:\n{res_fold_js}"
  );

  // Side-effectful fallback in `.unwrap-or` MUST remain eager (`$optionUnwrapOr`) so `bump!` still runs.
  let eager_js = extract_js_function_block(&js, "export function eager_fallback_unwrap(");
  assert!(
    eager_js.contains("$optionUnwrapOr(opt, bump$bang())"),
    "expected eager evaluation preserved for side-effectful fallback:\n{eager_js}"
  );

  // Native vs JS runtime parity:
  // a=15, b=7, c=7, d=2, e=6, f=3, g=8, h=12, i=2, j=12, k=5, l=15, n=20, calls=1 => 115
  let native_res = run_native_zero_arg_fn("demo.optfast", "main!");
  assert_eq!(native_res, Calcit::Number(115.0));
  if let Some(stdout) = run_in_node(&js, "console.log(JSON.stringify(main$bang()));") {
    assert_eq!(stdout, "115");
  }
}

#[test]
fn optimizes_scalar_and_collection_hot_paths_while_preserving_nan_and_structural_keys() {
  let _guard = program::lock_program_test_state();
  let snapshot_text = r#"
{} (:about |Wave 2 scalar and collection fast-path test) (:package |demo)
  :entries $ {}
    :default $ {} (:init-fn |demo.scalaropt/main!) (:reload-fn |demo.scalaropt/main!) (:mode :native) (:version |0.0.1) (:modules $ [])
  :files $ {}
    |demo.scalaropt $ %{} 'FileEntry
      :defs $ {}
        'scalar-hot $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn scalar-hot (s t n)
            let
                c1 $ if (&= s |ok) 1 0
                c2 $ if (&= t :ready) 2 0
                c3 $ if (&= n 0) 4 0
                joined $ &str:concat s |!
                c4 $ if (.empty? joined) 0 8
              &+ c1 (&+ c2 (&+ c3 c4))
          :examples $ []
          :schema $ quote $ Fn String Tag Number (-> Number)
        'nan-eq-check $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn nan-eq-check (a b)
            &= a b
          :examples $ []
          :schema $ quote $ Fn Number Number (-> Bool)
        'prim-coll-hot $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn prim-coll-hot (xs m st)
            let
                n1 $ .len xs
                n2 $ if (.includes? xs 3) 10 0
                n3 $ if (&map:contains? m :k) 20 0
                m2 $ &map:assoc m :z 99
                m3 $ &map:dissoc m2 :k
                n4 $ if (.includes? st 7) 30 0
                n5 $ .len m3
              &+ n1 (&+ n2 (&+ n3 (&+ n4 n5)))
          :examples $ []
          :schema $ quote $ Fn (List Number) (Map Tag Number) (Set Number) (-> Number)
        'struct-key-map $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn struct-key-map (m k)
            if (&map:contains? m k) 1 0
          :examples $ []
          :schema $ quote $ Fn (Map (List Number) Number) (List Number) (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                s-res $ scalar-hot |ok :ready 0
                nan-val $ &/ 0 0
                nan-same $ if (nan-eq-check nan-val nan-val) 100 0
                zero-same $ if (nan-eq-check -0 0) 200 0
                c-res $ prim-coll-hot ([] 1 2 3) ({} (:k 5)) (#{} 7 8)
                sk-map $ &map:assoc ({}) ([] 1 2) 42
                sk-res $ struct-key-map sk-map ([] 1 2)
              &+ s-res (&+ nan-same (&+ zero-same (&+ c-res sk-res)))
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.scalaropt
"#;

  let ir = compile_and_lower_snapshot(
    snapshot_text,
    "demo.scalaropt",
    &["scalar-hot", "nan-eq-check", "prim-coll-hot", "struct-key-map", "main!"],
  );
  let js = emit_typed_program_to_js(&ir).expect("emit scalar/collection optimized typed JS");

  // Typed scalar equality & string concat emit `===` and `+`, with no `$eq` / `$strConcat2` / `$assertBool`.
  let scalar_js = extract_js_function_block(&js, "export function scalar_hot(");
  assert!(
    scalar_js.contains("((s) === (\"ok\"))")
      && scalar_js.contains("((t) === (Symbol.for(\":ready\")))")
      && scalar_js.contains("((n) === (0))")
      && scalar_js.contains("((s) + (\"!\"))")
      && !scalar_js.contains("$eq(")
      && !scalar_js.contains("$strConcat2(")
      && !scalar_js.contains("$callMethod(")
      && !scalar_js.contains("$assertBool("),
    "expected scalar fast paths in scalar_hot:\n{scalar_js}"
  );

  // Two arbitrary Numbers preserve `$eq` so `(= NaN NaN)` stays `true`.
  let nan_js = extract_js_function_block(&js, "export function nan_eq_check(");
  assert!(
    nan_js.contains("$eq(a, b)"),
    "expected $eq preserved for general Number == Number in nan_eq_check:\n{nan_js}"
  );

  // Primitive-key collection hot paths bypass `$callMethod`, `$listIncludes`, `$mapHas`, `$mapAssoc`, `$mapDissoc`, `$setHas`.
  let coll_js = extract_js_function_block(&js, "export function prim_coll_hot(");
  assert!(
    coll_js.contains("(xs).length")
      && coll_js.contains("(xs).includes(3)")
      && coll_js.contains("(m).has(Symbol.for(\":k\"))")
      && coll_js.contains("$mapAssocPrim(")
      && coll_js.contains("$mapDissocPrim(")
      && coll_js.contains("(st).has(7)")
      && coll_js.contains("(m3).size")
      && !coll_js.contains("$callMethod(")
      && !coll_js.contains("$listIncludes(")
      && !coll_js.contains("$mapHas(")
      && !coll_js.contains("$setHas("),
    "expected primitive collection fast paths in prim_coll_hot:\n{coll_js}"
  );

  // Non-primitive structural map keys MUST keep `$mapHas` so structural equality works.
  let sk_js = extract_js_function_block(&js, "export function struct_key_map(");
  assert!(
    sk_js.contains("$mapHas(m, k)"),
    "expected structural key fallback $mapHas in struct_key_map:\n{sk_js}"
  );

  // Native vs JS runtime parity:
  // s-res=15, nan-same=100, zero-same=200, c-res=3+10+20+30+1=64, sk-res=1 => 380
  let native_res = run_native_zero_arg_fn("demo.scalaropt", "main!");
  assert_eq!(native_res, Calcit::Number(380.0));
  if let Some(stdout) = run_in_node(&js, "console.log(JSON.stringify(main$bang()));") {
    assert_eq!(stdout, "380");
  }
}

#[test]
fn js_promise_defexternal_await_executes_async_in_node() {
  let _guard = program::lock_program_test_state();
  struct TargetGuard(Option<calcit_core::snapshot::SnapshotTarget>);
  impl Drop for TargetGuard {
    fn drop(&mut self) {
      program::configure_entry_target(self.0);
    }
  }
  let _target = TargetGuard(program::active_entry_target());
  program::configure_entry_target(Some(calcit_core::snapshot::SnapshotTarget::Node));

  let snapshot_text = r#"{} (:package |typed-ir-js-promise)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.promise/main!) (:mode :js) (:reload-fn 'demo.promise/main!) (:target :node)
      :feature-policy $ {} (:dynamic :error) (:js-ffi :error)
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.promise
    %{} 'FileEntry
      :defs $ {}
        'AdapterHost $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defexternal AdapterHost (:target :node)
            :name String
          :examples $ []
          :schema nil
        'GpuHost $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defexternal GpuHost (:target :node)
            :names $ {} (:request-adapter |requestAdapter)
            .request-adapter $ Fn GpuHost Bool (-> (JsPromise (JsNullish AdapterHost)))
          :examples $ []
          :schema nil
        'make-gpu $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn make-gpu ()
            unsafe-coerce (calcit.js/&raw-code "|null") GpuHost
          :examples $ []
          :ffi $ {} (:target :node)
            :js $ {} (:inline "|() => ({ requestAdapter: async (ok) => (ok ? { name: 'webgpu-ok' } : null) })")
          :schema $ quote $ Fn (-> GpuHost) (:features :js-ffi)
        'make-count $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn make-count ()
            unsafe-coerce (calcit.js/&raw-code "|Promise.resolve(41)") (JsPromise Number)
          :examples $ []
          :ffi $ {} (:target :node)
            :js $ {} (:inline "|() => Promise.resolve(41)")
          :schema $ quote $ Fn (-> (JsPromise Number)) (:features :js-ffi)
        'describe-adapter $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn describe-adapter (gpu ok)
            let
                raw $ calcit.js/js-await $ .request-adapter gpu ok
              match (js-nullish->option raw)
                (:some adapter) (adapter :name)
                (:none) |missing
          :examples $ []
          :schema $ quote $ Fn GpuHost Bool (-> String) (:async) (:features :js-ffi)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                gpu $ make-gpu
                present $ calcit.js/js-await $ describe-adapter gpu true
                absent $ calcit.js/js-await $ describe-adapter gpu false
                n $ calcit.js/js-await $ make-count
              &str:concat (&str:concat present |:) (&str:concat (&str:concat absent |:) (.to-string (+ n 1)))
          :examples $ []
          :schema $ quote $ Fn (-> String) (:async) (:features :js-ffi)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.promise
"#;

  let typed = compile_and_lower_snapshot(snapshot_text, "demo.promise", &["main!"]);
  let (_report, js_errs) = calcit_core::typed_ir_lint::lint_typed_program_for_js(&typed);
  assert!(js_errs.is_empty(), "expected zero JS CoreLint errors, got: {js_errs:?}");
  let js = emit_typed_program_to_js(&typed).expect("emit JS for JsPromise test");
  if let Some(stdout) = run_in_node(&js, "main$bang().then((res) => console.log(res));") {
    assert_eq!(stdout, "webgpu-ok:missing:42");
  }
}

#[test]
fn emits_and_executes_to_js_dict_with_omitted_none_nested_structs_lists_externals_and_scalars() {
  let _guard = program::lock_program_test_state();
  let snapshot_text = r#"{} (:package |typed-ir-to-js-dict-unit)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.dict/main!) (:mode :js) (:reload-fn 'demo.dict/main!) (:target :node)
      :feature-policy $ {} (:dynamic :error) (:js-ffi :error)
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.dict
    %{} 'FileEntry
      :defs $ {}
        'GpuDeviceHost $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defexternal GpuDeviceHost (:target :node)
            :id String
          :examples $ []
          :schema $ quote Trait
        'make-device $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn make-device () (raise |host-only)
          :examples $ []
          :ffi $ {} (:target :node)
            :js $ {} (:inline "|() => ({ id: 'gpu-0' })")
          :schema $ quote $ Fn (-> JsObject) (:features :js-ffi)
        'make-cb $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn make-cb () (raise |host-only)
          :examples $ []
          :ffi $ {} (:target :node)
            :js $ {} (:inline "|() => ((n) => n + 1)")
          :schema $ quote $ Fn (-> JsObject) (:features :js-ffi)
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
            :extra-sizes $ List Extent3D
            :device GpuDeviceHost
            :on-ready JsCallable
          :examples $ []
          :schema $ quote StructDef
        'TreeNode $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct TreeNode
            :node-name String
            :next-node $ Option TreeNode
          :examples $ []
          :schema $ quote StructDef
        'build-dicts $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn build-dicts ()
            let
                raw-dev $ make-device
                dev $ js-cast raw-dev GpuDeviceHost
                cb $ js-callable (make-cb)
                ext $ Extent3D :width 256 :height 128 :depth-or-array-layers 2
                d1 $ TextureDesc :label None :size ext :mip-level-count (Some 4) :format (TextureFormat :rgba8unorm) :usage (TextureUsage :bits 16) :view-formats ([] (TextureFormat :rgba8unorm) (TextureFormat :bgra8unorm)) :extra-sizes ([] ext) :device dev :on-ready cb
                d2 $ TextureDesc :label (Some |albedo) :size ext :mip-level-count None :format (TextureFormat :bgra8unorm) :usage (TextureUsage :bits 20) :view-formats ([] (TextureFormat :bgra8unorm)) :extra-sizes ([]) :device dev :on-ready cb
                tree $ TreeNode :node-name |root :next-node (Some (TreeNode :node-name |leaf :next-node None))
              calcit.js/&js-object :d1 (to-js-dict d1) :d2 (to-js-dict d2) :tree (to-js-dict tree) :rawDev raw-dev :cb cb
          :examples $ []
          :schema $ quote $ Fn (-> JsObject) (:features :js-ffi)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            build-dicts
          :examples $ []
          :schema $ quote $ Fn (-> JsObject) (:features :js-ffi)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.dict
"#;

  let ir = compile_and_lower_snapshot(
    snapshot_text,
    "demo.dict",
    &[
      "GpuDeviceHost",
      "make-device",
      "make-cb",
      "TextureUsage",
      "TextureUsageScalar",
      "TextureFormat",
      "TextureFormatScalar",
      "Extent3D",
      "TextureDesc",
      "TreeNode",
      "build-dicts",
      "main!",
    ],
  );
  assert!(
    !calcit_core::typed_ir::audit_static_core_ir(&ir).is_clean_static_core(),
    "static-core audit must reject to-js-dict"
  );
  assert!(
    audit_typed_js_target_ir(&ir).is_clean_static_core(),
    "typed JS target audit must accept authorized to-js-dict"
  );

  let js = emit_typed_program_to_js(&ir).expect("emit to-js-dict typed JS");
  let build_fn_js = extract_js_function_block(&js, "export function build_dicts(");
  assert!(
    !build_fn_js.contains("$toJsData"),
    "to-js-dict must emit monomorphic inline object construction, never $toJsData:\n{build_fn_js}"
  );
  assert!(
    build_fn_js.contains("depthOrArrayLayers") && build_fn_js.contains("mipLevelCount") && build_fn_js.contains("viewFormats"),
    "expected camelCase keys in generated JS:\n{build_fn_js}"
  );

  let driver = r#"
const out = main$bang();
const { d1, d2, tree, rawDev, cb } = out;
if ("label" in d1) throw new Error("expected label key omitted on None");
if (Object.prototype.hasOwnProperty.call(d1, "label")) throw new Error("expected no own label property");
if (d1.mipLevelCount !== 4) throw new Error("expected mipLevelCount === 4");
if (d1.size.width !== 256 || d1.size.height !== 128 || d1.size.depthOrArrayLayers !== 2) {
  throw new Error("unexpected nested size: " + JSON.stringify(d1.size));
}
if (d1.format !== "rgba8unorm") throw new Error("expected wire enum string rgba8unorm");
if (d1.usage !== 16) throw new Error("expected bitflags scalar 16");
if (!Array.isArray(d1.viewFormats) || d1.viewFormats.join(",") !== "rgba8unorm,bgra8unorm") {
  throw new Error("unexpected viewFormats: " + JSON.stringify(d1.viewFormats));
}
if (!Array.isArray(d1.extraSizes) || d1.extraSizes.length !== 1 || d1.extraSizes[0].depthOrArrayLayers !== 2) {
  throw new Error("unexpected extraSizes: " + JSON.stringify(d1.extraSizes));
}
if (d1.device !== rawDev) throw new Error("expected defexternal zero-copy passthrough");
if (d1.onReady !== cb || d1.onReady(41) !== 42) throw new Error("expected JsCallable zero-copy passthrough");
if (d2.label !== "albedo") throw new Error("expected d2.label === albedo");
if ("mipLevelCount" in d2) throw new Error("expected d2.mipLevelCount omitted on None");
if (tree.nodeName !== "root" || tree.nextNode.nodeName !== "leaf" || "nextNode" in tree.nextNode) {
  throw new Error("unexpected recursive tree: " + JSON.stringify(tree));
}
console.log("OK");
"#;
  let stdout = run_in_node(&js, driver).expect("node must be available to verify to-js-dict runtime");
  assert_eq!(stdout, "OK");
}

#[test]
fn emits_and_executes_to_js_dict_cross_ns_refer_as_and_host_scalar_union() {
  let _guard = program::lock_program_test_state();
  let snapshot_text = r#"{} (:package |typed-ir-to-js-dict-cross-ns)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.app/main!) (:mode :js) (:reload-fn 'demo.app/main!) (:target :node)
      :feature-policy $ {} (:js-ffi :error)
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'demo.wgpu $ %{} 'FileEntry
      :defs $ {}
        'BufferUsage $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct BufferUsage (:impls JsDictScalar) (:bits Number)
          :examples $ []
          :schema $ quote StructDef
        'BufferUsageScalar $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl BufferUsage JsDictScalar
            .to-js-scalar $ fn (self)
              fn-type $ Fn BufferUsage (-> Number)
              :bits self
          :examples $ []
          :schema $ quote ImplDef
        'GpuDevice $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defexternal GpuDevice (:target :node)
            :label String
          :examples $ []
          :schema $ quote Trait
        'GpuPipelineLayout $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defexternal GpuPipelineLayout (:target :node)
            :label String
          :examples $ []
          :schema $ quote Trait
        'GpuBuffer $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defexternal GpuBuffer (:target :node)
            :size Number
          :examples $ []
          :schema $ quote Trait
        'GpuSampler $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defexternal GpuSampler (:target :node)
            :label String
          :examples $ []
          :schema $ quote Trait
        'BindingResource $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defexternal-union BindingResource (:target :node)
            GpuBuffer GpuSampler
          :examples $ []
          :schema $ quote UnionDef
        'PipelineLayoutOption $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defunion PipelineLayoutOption GpuPipelineLayout String
          :examples $ []
          :schema $ quote UnionDef
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.wgpu
    'demo.app $ %{} 'FileEntry
      :defs $ {}
        'make-device $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn make-device () (raise |host)
          :examples $ []
          :ffi $ {} (:target :node)
            :js $ {} (:inline "|() => ({ label: 'gpu-dev-0' })")
          :schema $ quote $ Fn (-> JsObject) (:features :js-ffi)
        'make-layout $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn make-layout () (raise |host)
          :examples $ []
          :ffi $ {} (:target :node)
            :js $ {} (:inline "|() => ({ label: 'custom-layout' })")
          :schema $ quote $ Fn (-> JsObject) (:features :js-ffi)
        'make-buffer $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn make-buffer () (raise |host)
          :examples $ []
          :ffi $ {} (:target :node)
            :js $ {} (:inline "|() => ({ size: 1024 })")
          :schema $ quote $ Fn (-> JsObject) (:features :js-ffi)
        'PipelineDesc $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct PipelineDesc
            :usage BufferUsage
            :opt-usage $ Option BufferUsage
            :device wgpu/GpuDevice
            :devices $ List wgpu/GpuDevice
            :resource BindingResource
            :layout PipelineLayoutOption
          :examples $ []
          :schema $ quote StructDef
        'encode-desc $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn encode-desc (desc)
            fn-type $ Fn PipelineDesc (-> JsObject) (:features :js-ffi)
            to-js-dict desc
          :examples $ []
          :schema $ quote $ Fn PipelineDesc (-> JsObject) (:features :js-ffi)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                raw-dev $ make-device
                raw-layout $ make-layout
                raw-buf $ make-buffer
                dev $ js-cast raw-dev wgpu/GpuDevice
                layout-host $ js-cast raw-layout wgpu/GpuPipelineLayout
                buf $ js-cast raw-buf wgpu/GpuBuffer
                d-auto $ PipelineDesc :usage (BufferUsage :bits 64) :opt-usage (Some (BufferUsage :bits 128)) :device dev :devices ([] dev) :resource buf :layout |auto
                d-host $ PipelineDesc :usage (BufferUsage :bits 16) :opt-usage None :device dev :devices ([]) :resource buf :layout layout-host
              calcit.js/&js-object :dAuto (encode-desc d-auto) :dHost (encode-desc d-host) :rawDev raw-dev :rawLayout raw-layout :rawBuf raw-buf
          :examples $ []
          :schema $ quote $ Fn (-> JsObject) (:features :js-ffi)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.app
          :require
            demo.wgpu :refer $ BufferUsage BindingResource PipelineLayoutOption
            demo.wgpu :as wgpu
"#;

  let edn = cirru_edn::parse(snapshot_text).expect("parse cross-ns snapshot");
  let mut snap = calcit_core::snapshot::load_snapshot_data(&edn, "calcit.cirru").expect("load cross-ns snapshot");
  let core = calcit_core::load_core_snapshot().expect("load core snapshot");
  for (core_ns, file) in core.files {
    snap.files.entry(core_ns).or_insert(file);
  }
  let project_ns: HashSet<String> = HashSet::from(["demo.wgpu".to_owned(), "demo.app".to_owned()]);
  preprocess::set_project_namespaces(&project_ns);
  {
    let mut data = program::PROGRAM_CODE_DATA.write().expect("write program data");
    *data = program::extract_program_data(&snap).expect("extract program data");
  }
  let core_warnings = RefCell::new(vec![]);
  preprocess::ensure_ns_def_compiled(
    calcit_core::calcit::CORE_NS,
    calcit_core::calcit::BUILTIN_IMPLS_ENTRY,
    &core_warnings,
    &CallStackList::default(),
  )
  .expect("bootstrap core impls");
  let warnings = RefCell::new(vec![]);
  for (ns, defs) in [
    (
      "demo.wgpu",
      &[
        "BufferUsage",
        "BufferUsageScalar",
        "GpuDevice",
        "GpuPipelineLayout",
        "GpuBuffer",
        "GpuSampler",
        "BindingResource",
        "PipelineLayoutOption",
      ][..],
    ),
    (
      "demo.app",
      &["make-device", "make-layout", "make-buffer", "PipelineDesc", "encode-desc", "main!"][..],
    ),
  ] {
    for def in defs {
      preprocess::ensure_ns_def_compiled(ns, def, &warnings, &CallStackList::default())
        .unwrap_or_else(|e| panic!("preprocess {ns}/{def} failed: {e}"));
    }
  }
  let project_warnings: Vec<_> = warnings
    .borrow()
    .iter()
    .filter(|w| project_ns.contains(w.location().ns.as_ref()))
    .cloned()
    .collect();
  assert!(project_warnings.is_empty(), "unexpected preprocess warnings: {project_warnings:?}");

  let compiled = program::clone_compiled_program_snapshot().expect("clone compiled snapshot");
  let ir = lower_compiled_program(&compiled, Some(&project_ns)).expect("lower cross-ns to Typed Core IR");
  assert!(
    audit_typed_js_target_ir(&ir).is_clean_static_core(),
    "typed JS target audit must accept cross-ns to-js-dict and host-or-scalar defunion"
  );

  let js = emit_typed_program_to_js(&ir).expect("emit cross-ns to-js-dict typed JS");
  let encode_ident = super::mangle_qualified_ident("demo.app", "encode-desc");
  let main_ident = super::mangle_qualified_ident("demo.app", "main!");
  let encode_fn_js = extract_js_function_block(&js, &format!("export function {encode_ident}("));
  assert!(
    !encode_fn_js.contains("$toJsData"),
    "to-js-dict must not fall back to $toJsData:\n{encode_fn_js}"
  );

  let driver = format!(
    r#"
const {{ dAuto, dHost, rawDev, rawLayout, rawBuf }} = {main_ident}();
if (dAuto.usage !== 64) throw new Error("expected dAuto.usage === 64, got " + dAuto.usage);
if (dAuto.optUsage !== 128) throw new Error("expected dAuto.optUsage === 128, got " + dAuto.optUsage);
if (dAuto.device !== rawDev) throw new Error("expected dAuto.device passthrough");
if (!Array.isArray(dAuto.devices) || dAuto.devices.length !== 1 || dAuto.devices[0] !== rawDev) {{
  throw new Error("expected dAuto.devices passthrough");
}}
if (dAuto.resource !== rawBuf) throw new Error("expected dAuto.resource passthrough");
if (dAuto.layout !== "auto") throw new Error("expected dAuto.layout === 'auto', got " + dAuto.layout);
if (dHost.usage !== 16) throw new Error("expected dHost.usage === 16, got " + dHost.usage);
if ("optUsage" in dHost) throw new Error("expected optUsage omitted on None");
if (dHost.layout !== rawLayout) throw new Error("expected dHost.layout host object passthrough");
console.log("OK");
"#
  );
  let stdout = run_in_node(&js, &driver).expect("node must be available to verify cross-ns to-js-dict runtime");
  assert_eq!(stdout, "OK");
}

#[test]
fn emits_and_executes_defexternal_union_zero_copy_passthrough() {
  let _guard = program::lock_program_test_state();
  let snapshot_text = r#"{} (:package |typed-ir-defexternal-union-unit)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.gpu/main!) (:mode :js) (:reload-fn 'demo.gpu/main!) (:target :node)
      :feature-policy $ {} (:js-ffi :error)
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.gpu
    %{} 'FileEntry
      :defs $ {}
        'ArrayBufferHost $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defexternal ArrayBufferHost (:target :node)
            :names $ {} (:byte-length |byteLength)
            :byte-length Number
          :examples $ []
          :schema $ quote Trait
        'Float32ArrayHost $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defexternal Float32ArrayHost (:target :node)
            :names $ {} (:byte-length |byteLength)
            :byte-length Number
          :examples $ []
          :schema $ quote Trait
        'DataViewHost $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defexternal DataViewHost (:target :node)
            :names $ {} (:byte-length |byteLength)
            :byte-length Number
          :examples $ []
          :schema $ quote Trait
        'BufferSource $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defexternal-union BufferSource (:target :node)
            ArrayBufferHost Float32ArrayHost
          :examples $ []
          :schema $ quote UnionDef
        'ExtendedSource $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defexternal-union ExtendedSource (:target :node)
            BufferSource DataViewHost
          :examples $ []
          :schema $ quote UnionDef
        'BindGroupEntry $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct BindGroupEntry
            :binding Number
            :resource BufferSource
          :examples $ []
          :schema $ quote StructDef
        'QueueHost $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defexternal QueueHost (:target :node)
            :names $ {} (:write-buffer! |writeBuffer)
            .write-buffer! $ Fn QueueHost Number ExtendedSource (-> Number)
          :examples $ []
          :schema $ quote Trait
        'measure-source $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn measure-source (src) (raise |host-only)
          :examples $ []
          :ffi $ {} (:target :node)
            :js $ {} (:inline "|(src) => src.byteLength")
          :schema $ quote $ Fn BufferSource (-> Number) (:features :js-ffi)
        'make-bind-entry $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn make-bind-entry (binding src)
            to-js-dict $ BindGroupEntry :binding binding :resource src
          :examples $ []
          :schema $ quote $ Fn Number BufferSource (-> JsObject) (:features :js-ffi)
        'forward-buffer $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn forward-buffer (queue offset src)
            .write-buffer! queue offset src
          :examples $ []
          :schema $ quote $ Fn QueueHost Number BufferSource (-> Number) (:features :js-ffi)
        'make-queue $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn make-queue () (raise |host-only)
          :examples $ []
          :ffi $ {} (:target :node)
            :js $ {} (:inline "|() => ({ last: null, writeBuffer(offset, src) { this.last = src; return offset + src.byteLength; } })")
          :schema $ quote $ Fn (-> QueueHost) (:features :js-ffi)
        'make-ab $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn make-ab () (raise |host-only)
          :examples $ []
          :ffi $ {} (:target :node)
            :js $ {} (:inline "|() => new ArrayBuffer(16)")
          :schema $ quote $ Fn (-> ArrayBufferHost) (:features :js-ffi)
        'make-f32 $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn make-f32 () (raise |host-only)
          :examples $ []
          :ffi $ {} (:target :node)
            :js $ {} (:inline "|() => new Float32Array(3)")
          :schema $ quote $ Fn (-> Float32ArrayHost) (:features :js-ffi)
        'make-dv $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn make-dv () (raise |host-only)
          :examples $ []
          :ffi $ {} (:target :node)
            :js $ {} (:inline "|() => new DataView(new ArrayBuffer(8))")
          :schema $ quote $ Fn (-> DataViewHost) (:features :js-ffi)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                q $ make-queue
                ab $ make-ab
                f32 $ make-f32
                dv $ make-dv
                a $ forward-buffer q 10 ab
                b $ forward-buffer q 20 f32
                c $ .write-buffer! q 30 dv
                d $ measure-source ab
                e $ measure-source f32
              + a b c d e
          :examples $ []
          :schema $ quote $ Fn (-> Number) (:features :js-ffi)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.gpu
"#;

  let ir = compile_and_lower_snapshot(
    snapshot_text,
    "demo.gpu",
    &[
      "ArrayBufferHost",
      "Float32ArrayHost",
      "DataViewHost",
      "BufferSource",
      "ExtendedSource",
      "BindGroupEntry",
      "QueueHost",
      "measure-source",
      "make-bind-entry",
      "forward-buffer",
      "make-queue",
      "make-ab",
      "make-f32",
      "make-dv",
      "main!",
    ],
  );
  assert!(
    !calcit_core::typed_ir::audit_static_core_ir(&ir).is_clean_static_core(),
    "pure static-core audit must reject :js-ffi defexternal-union boundaries"
  );
  assert!(
    audit_typed_js_target_ir(&ir).is_clean_static_core(),
    "typed JS target audit must accept authorized defexternal-union boundaries"
  );

  let js = emit_typed_program_to_js(&ir).expect("emit defexternal-union typed JS");
  // Verify zero-wrapper, zero-copy passthrough in emitted JS and real Node.js execution
  // for defexternal methods, :ffi :js functions, AND to-js-dict descriptor fields:
  // a = 10 + 16 = 26, b = 20 + 12 = 32, c = 30 + 8 = 38, d = 16, e = 12 => total = 124
  let driver = r#"
const total = main$bang();
const q = make_queue();
const ab = new ArrayBuffer(4);
forward_buffer(q, 0, ab);
const sameRef = q.last === ab;
const entry = make_bind_entry(2, ab);
const dictSameRef = entry.binding === 2 && entry.resource === ab;
console.log(JSON.stringify({ total, sameRef, dictSameRef }));
"#;
  if let Some(stdout) = run_in_node(&js, driver) {
    assert_eq!(stdout, r#"{"total":124,"sameRef":true,"dictSameRef":true}"#);
  }
}

#[test]
fn linear_loop_cow_specializes_non_escaping_accumulators_and_preserves_escaping_ones() {
  let _guard = program::lock_program_test_state();
  let snapshot_text = r#"{} (:package |demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.cow/main!) (:mode :js) (:reload-fn 'demo.cow/main!) (:target :node)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.cow
    %{} 'FileEntry
      :defs $ {}
        'grow-list $ %{} 'CodeEntry (:doc |)
          :code $ quote
            defn grow-list (base n)
              loop ((i 0) (acc base))
                if (>= i n) acc
                  recur (+ i 1) (.append acc i)
          :examples $ []
          :schema $ quote $ Fn (List Number) Number (-> (List Number))
        'escape-history $ %{} 'CodeEntry (:doc |)
          :code $ quote
            defn escape-history (n)
              let
                  init-a $ []
                  init-h $ []
                loop ((i 0) (acc init-a) (hist init-h))
                  if (>= i n) hist
                    recur (+ i 1) (.append acc i) (.append hist acc)
          :examples $ []
          :schema $ quote $ Fn Number (-> (List (List Number)))
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote
            defn main! ()
              let
                  base ([] 99)
                  grown (grow-list base 3)
                  hist (escape-history 3)
                + (.len base) (.len grown) (.len hist)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.cow
"#;

  let ir = compile_and_lower_snapshot(snapshot_text, "demo.cow", &["grow-list", "escape-history", "main!"]);
  let js = emit_typed_program_to_js(&ir).expect("emit linear loop COW typed JS");

  // `grow_list` has a linear non-escaping `acc` parameter -> must emit COW `.slice()` + `.push(...)`
  let grow_start = js.find("export function grow_list").expect("grow_list emitted");
  let grow_end = js[grow_start..].find("\n}\n").expect("grow_list end") + grow_start;
  let grow_fn_js = &js[grow_start..grow_end];
  assert!(
    grow_fn_js.contains(".slice()") && grow_fn_js.contains(".push("),
    "expected COW .slice() + .push() in grow_list:\n{grow_fn_js}"
  );

  // `escape_history` escapes `acc` into `hist` -> `acc` must fall back to spread `[...(acc), ...]`,
  // while `hist` itself stays linear and uses `.push(...)`!
  let esc_start = js.find("export function escape_history").expect("escape_history emitted");
  let esc_end = js[esc_start..].find("\n}\n").expect("escape_history end") + esc_start;
  let esc_fn_js = &js[esc_start..esc_end];
  assert!(
    esc_fn_js.contains("[...(acc),") && esc_fn_js.contains("hist.push("),
    "expected escaping `acc` to use spread copy while linear `hist` uses COW .push():\n{esc_fn_js}"
  );

  let driver = r#"
const orig = [99];
const grown = grow_list(orig, 3);
const hist = escape_history(3);
console.log(JSON.stringify({ orig, grown, hist }));
"#;
  if let Some(stdout) = run_in_node(&js, driver) {
    assert_eq!(stdout, r#"{"orig":[99],"grown":[99,0,1,2],"hist":[[],[0],[0,1]]}"#);
  }
}

#[test]
fn linear_loop_cow_specializes_list_assoc_and_map_merge() {
  let _guard = program::lock_program_test_state();
  let snapshot_text = r#"{} (:package |demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.cow2/main!) (:mode :js) (:reload-fn 'demo.cow2/main!) (:target :node)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.cow2
    %{} 'FileEntry
      :defs $ {}
        'patch-list $ %{} 'CodeEntry (:doc |)
          :code $ quote
            defn patch-list (base)
              loop ((i 0) (acc base))
                if (>= i (.len acc)) acc
                  recur (+ i 1) (.assoc acc i (* (+ i 1) 10))
          :examples $ []
          :schema $ quote $ Fn (List Number) (-> (List Number))
        'merge-batches $ %{} 'CodeEntry (:doc |)
          :code $ quote
            defn merge-batches (base n)
              loop ((i 0) (acc base))
                if (>= i n) acc
                  recur (+ i 1) (.merge acc ({} (i (.rem (* i 7) 5))))
          :examples $ []
          :schema $ quote $ Fn (Map Number Number) Number (-> (Map Number Number))
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote
            defn main! ()
              let
                  xs (patch-list ([] 1 2 3))
                  m (merge-batches ({} (0 99)) 4)
                + (.len xs) (.len m)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.cow2
"#;

  let ir = compile_and_lower_snapshot(snapshot_text, "demo.cow2", &["patch-list", "merge-batches", "main!"]);
  let js = emit_typed_program_to_js(&ir).expect("emit list assoc & map merge COW typed JS");

  assert!(
    js.contains("$listAssocCow("),
    "expected `$listAssocCow` specialization in patch_list:\n{js}"
  );
  assert!(
    js.contains("$mapMergePrimCow("),
    "expected `$mapMergePrimCow` specialization in merge_batches:\n{js}"
  );
  assert!(
    js.contains("$numberRemConst("),
    "expected `$numberRemConst` specialization for constant safe-integer divisor:\n{js}"
  );

  let driver = r#"
const origList = [1, 2, 3];
const patched = patch_list(origList);
const origMap = new Map([[0, 99]]);
const merged = merge_batches(origMap, 4);
console.log(JSON.stringify({
  origList,
  patched,
  origMap0: origMap.get(0),
  origMapSize: origMap.size,
  mergedEntries: Array.from(merged.entries()),
}));
"#;
  if let Some(stdout) = run_in_node(&js, driver) {
    assert_eq!(
      stdout,
      r#"{"origList":[1,2,3],"patched":[10,20,30],"origMap0":99,"origMapSize":1,"mergedEntries":[[0,0],[1,2],[2,4],[3,1]]}"#
    );
  }
}

#[test]
fn tail_loop_iife_inlines_without_closure_and_preserves_shadowing_and_struct_immutability() {
  let _guard = program::lock_program_test_state();
  let snapshot_text = r#"{} (:package |demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.hotloop/main!) (:mode :js) (:reload-fn 'demo.hotloop/main!) (:target :node)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.hotloop
    %{} 'FileEntry
      :defs $ {}
        'Point $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Point (:x Number) (:y Number)
          :examples $ []
          :schema nil
        'shadow-sum $ %{} 'CodeEntry (:doc |)
          :code $ quote
            defn shadow-sum (n)
              loop ((n n) (acc 0))
                if (<= n 0) acc
                  recur (- n 1) (+ acc n)
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'step-points $ %{} 'CodeEntry (:doc |)
          :code $ quote
            defn step-points (start steps)
              loop ((i 0) (p start))
                if (>= i steps) p
                  recur (+ i 1) (assoc (assoc p :x (+ (:x p) 2)) :y (+ (:y p) 3))
          :examples $ []
          :schema $ quote $ Fn Point Number (-> Point)
        'nested-grid-sum $ %{} 'CodeEntry (:doc |)
          :code $ quote
            defn nested-grid-sum (rows cols)
              loop ((r 0) (total 0))
                if (>= r rows) total
                  let
                      row-sum $ loop ((c 0) (acc 0))
                        if (>= c cols) acc
                          recur (+ c 1) (+ acc (* (+ r 1) (+ c 1)))
                    recur (+ r 1) (+ total row-sum)
          :examples $ []
          :schema $ quote $ Fn Number Number (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote
            defn main! ()
              let
                  p0 $ Point :x 10 :y 20
                  p1 $ step-points p0 5
                + (shadow-sum 10) (:x p0) (:y p0) (:x p1) (:y p1) (nested-grid-sum 3 4)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.hotloop
"#;

  let ir = compile_and_lower_snapshot(
    snapshot_text,
    "demo.hotloop",
    &["Point", "shadow-sum", "step-points", "nested-grid-sum", "main!"],
  );
  let js = emit_typed_program_to_js(&ir).expect("emit hotloop typed JS");

  let shadow_fn = extract_js_function_block(&js, "export function shadow_sum(");
  assert!(
    shadow_fn.contains("while (true)") && !shadow_fn.contains("=>") && !shadow_fn.contains("function("),
    "tail-position `loop` in shadow_sum must inline directly into `while (true)` without an IIFE closure:\n{shadow_fn}"
  );
  assert!(
    !shadow_fn.contains("] = ["),
    "multi-param `recur` must use scalar temporary locals rather than temporary array destructuring:\n{shadow_fn}"
  );

  let step_fn = extract_js_function_block(&js, "export function step_points(");
  assert!(
    step_fn.contains("while (true)") && !step_fn.contains("Object.freeze("),
    "struct field update inside tail `loop` must avoid `Object.freeze` per iteration:\n{step_fn}"
  );

  let driver = r#"
const p0 = { __struct: Point, x: 10, y: 20 };
const p1 = step_points(p0, 5);
console.log(JSON.stringify({
  shadow: shadow_sum(10),
  p0x: p0.x,
  p0y: p0.y,
  p1x: p1.x,
  p1y: p1.y,
  grid: nested_grid_sum(3, 4),
  total: main$bang(),
}));
"#;
  if let Some(stdout) = run_in_node(&js, driver) {
    assert_eq!(stdout, r#"{"shadow":55,"p0x":10,"p0y":20,"p1x":20,"p1y":35,"grid":60,"total":200}"#);
  }
}

#[test]
fn js_ffi_buffer_passes_uint8array_zero_copy_and_validates_returns() {
  let _guard = program::lock_program_test_state();
  let snapshot_text = r#"{} (:package |demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.buf/main!) (:mode :js) (:reload-fn 'demo.buf/main!) (:target :node)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.buf
    %{} 'FileEntry
      :defs $ {}
        'is-uint8array $ %{} 'CodeEntry (:doc |)
          :code $ quote
            defn is-uint8array (buf) false
          :examples $ []
          :ffi $ {} (:target :node)
            :js $ {} (:inline "|(buf) => buf instanceof Uint8Array")
          :schema $ quote $ Fn Buffer (-> Bool) (:features :js-ffi)
        'identity-buf $ %{} 'CodeEntry (:doc |)
          :code $ quote
            defn identity-buf (buf) buf
          :examples $ []
          :ffi $ {} (:target :node)
            :js $ {} (:inline "|(buf) => buf")
          :schema $ quote $ Fn Buffer (-> Buffer) (:features :js-ffi)
        'xor-buf $ %{} 'CodeEntry (:doc |)
          :code $ quote
            defn xor-buf (buf key) buf
          :examples $ []
          :ffi $ {} (:target :node)
            :js $ {} (:inline "|(buf, key) => { const out = new Uint8Array(buf.length); for (let i = 0; i < buf.length; i++) out[i] = buf[i] ^ key; return out; }")
          :schema $ quote $ Fn Buffer Number (-> Buffer) (:features :js-ffi)
        'maybe-buf $ %{} 'CodeEntry (:doc |)
          :code $ quote
            defn maybe-buf (flag) nil
          :examples $ []
          :ffi $ {} (:target :node)
            :js $ {} (:inline "|(flag) => (flag ? new Uint8Array([7, 8]) : null)")
          :schema $ quote $ Fn Bool (-> (JsNullish Buffer)) (:features :js-ffi)
        'bad-buf $ %{} 'CodeEntry (:doc |)
          :code $ quote
            defn bad-buf (kind) (&buffer)
          :examples $ []
          :ffi $ {} (:target :node)
            :js $ {} (:inline "|(kind) => kind === 0 ? [1, 2, 3] : kind === 1 ? new ArrayBuffer(4) : kind === 2 ? new Float32Array(2) : kind === 3 ? 'not-a-buf' : null")
          :schema $ quote $ Fn Number (-> Buffer) (:features :js-ffi)
        'bad-nullable-buf $ %{} 'CodeEntry (:doc |)
          :code $ quote
            defn bad-nullable-buf () nil
          :examples $ []
          :ffi $ {} (:target :node)
            :js $ {} (:inline "|() => 'invalid'")
          :schema $ quote $ Fn (-> (JsNullish Buffer)) (:features :js-ffi)
        'async-buf $ %{} 'CodeEntry (:doc |)
          :code $ quote
            defn async-buf (ok) (unsafe-coerce nil (JsPromise Buffer))
          :examples $ []
          :ffi $ {} (:target :node)
            :js $ {} (:inline "|(ok) => Promise.resolve(ok ? new Uint8Array([9, 10]) : 'bad')")
          :schema $ quote $ Fn Bool (-> (JsPromise Buffer)) (:features :js-ffi)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote
            defn main! ()
              let
                  src $ &buffer 1 2 3
                  ok $ is-uint8array src
                  same $ identity-buf src
                  xored $ xor-buf src 255
                if ok (+ (&buffer:count same) (&buffer:count xored)) 0
          :examples $ []
          :schema $ quote $ Fn (-> Number) (:features :js-ffi)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.buf
"#;

  let ir = compile_and_lower_snapshot(
    snapshot_text,
    "demo.buf",
    &[
      "is-uint8array",
      "identity-buf",
      "xor-buf",
      "maybe-buf",
      "bad-buf",
      "bad-nullable-buf",
      "async-buf",
      "main!",
    ],
  );
  assert!(
    audit_typed_js_target_ir(&ir).is_clean_static_core(),
    "typed JS target audit must accept Buffer at :ffi :js boundaries"
  );

  let js = emit_typed_program_to_js(&ir).expect("emit Buffer JS FFI typed JS");
  assert!(
    js.contains("$assertBuffer("),
    "Buffer-returning :ffi :js wrappers must emit $assertBuffer runtime checks:\n{js}"
  );

  let driver = r#"
(async () => {
  const input = new Uint8Array([10, 20, 30]);
  const echoed = identity_buf(input);
  const sameRef = echoed === input;
  const xored = xor_buf(input, 0xff);
  const maybeSome = maybe_buf(true);
  const maybeNull = maybe_buf(false);

  const rejects = [];
  for (const kind of [0, 1, 2, 3, 4]) {
    try {
      bad_buf(kind);
      rejects.push(false);
    } catch (e) {
      rejects.push(e instanceof TypeError && e.message.includes("demo.buf/bad-buf") && e.message.includes("expected a Buffer (Uint8Array)"));
    }
  }
  let nullableReject = false;
  try {
    bad_nullable_buf();
  } catch (e) {
    nullableReject = e instanceof TypeError && e.message.includes("demo.buf/bad-nullable-buf");
  }

  const asyncOk = await async_buf(true);
  let asyncReject = false;
  try {
    await async_buf(false);
  } catch (e) {
    asyncReject = e instanceof TypeError && e.message.includes("demo.buf/async-buf");
  }

  console.log(JSON.stringify({
    main: main$bang(),
    isU8: is_uint8array(input),
    sameRef,
    xored: Array.from(xored),
    maybeSome: Array.from(maybeSome),
    maybeNull,
    rejects,
    nullableReject,
    asyncOk: Array.from(asyncOk),
    asyncReject,
  }));
})();
"#;
  if let Some(stdout) = run_in_node(&js, driver) {
    assert_eq!(
      stdout,
      r#"{"main":6,"isU8":true,"sameRef":true,"xored":[245,235,225],"maybeSome":[7,8],"maybeNull":null,"rejects":[true,true,true,true,true],"nullableReject":true,"asyncOk":[9,10],"asyncReject":true}"#
    );
  }
}

#[test]
fn single_map_lookup_for_non_undefined_values_and_has_guard_for_unit_js_value_dynamic() {
  let _guard = program::lock_program_test_state();
  let snapshot_text = r#"{} (:package |demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.mapget/main!) (:mode :js) (:reload-fn 'demo.mapget/main!) (:target :node)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.mapget
    %{} 'FileEntry
      :defs $ {}
        'Point $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Point (:x Number) (:y Number)
          :examples $ []
          :schema nil
        '*trace $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defref *trace ([])
          :examples $ []
          :schema $ quote $ Ref (List String)
        'log! $ %{} 'CodeEntry (:doc |)
          :code $ quote
            defn log! (tag)
              reset! *trace (.append @*trace tag)
              , &unit
          :examples $ []
          :schema $ quote $ Fn String (-> Unit)
        'make-num-map! $ %{} 'CodeEntry (:doc |)
          :code $ quote
            defn make-num-map! ()
              log! |map
              {} (|zero 0) (|ten 10)
          :examples $ []
          :schema $ quote $ Fn (-> (Map String Number))
        'make-key! $ %{} 'CodeEntry (:doc |)
          :code $ quote
            defn make-key! (k)
              log! (str |key: k)
              , k
          :examples $ []
          :schema $ quote $ Fn String (-> String)
        'make-fb! $ %{} 'CodeEntry (:doc |)
          :code $ quote
            defn make-fb! (v)
              log! |fb
              , v
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'read-num $ %{} 'CodeEntry (:doc |)
          :code $ quote
            defn read-num (m k)
              .unwrap-or (.get m k) 99
          :examples $ []
          :schema $ quote $ Fn (Map String Number) String (-> Number)
        'read-bool $ %{} 'CodeEntry (:doc |)
          :code $ quote
            defn read-bool (m k)
              .unwrap-or (.get m k) true
          :examples $ []
          :schema $ quote $ Fn (Map String Bool) String (-> Bool)
        'read-str $ %{} 'CodeEntry (:doc |)
          :code $ quote
            defn read-str (m k)
              .unwrap-or (.get m k) |fallback
          :examples $ []
          :schema $ quote $ Fn (Map String String) String (-> String)
        'read-struct-map $ %{} 'CodeEntry (:doc |)
          :code $ quote
            defn read-struct-map (m k)
              :x (.unwrap-or (.get m k) (Point :x -1 :y -1))
          :examples $ []
          :schema $ quote $ Fn (Map String Point) String (-> Number)
        'read-side-effects-pure-fb $ %{} 'CodeEntry (:doc |)
          :code $ quote
            defn read-side-effects-pure-fb (k)
              .unwrap-or (.get (make-num-map!) (make-key! k)) 77
          :examples $ []
          :schema $ quote $ Fn String (-> Number)
        'read-side-effects-eager-fb $ %{} 'CodeEntry (:doc |)
          :code $ quote
            defn read-side-effects-eager-fb (k)
              .unwrap-or (.get (make-num-map!) (make-key! k)) (make-fb! 88)
          :examples $ []
          :schema $ quote $ Fn String (-> Number)
        'check-unit-map $ %{} 'CodeEntry (:doc |)
          :code $ quote
            defn check-unit-map (m k)
              .unwrap-or-else (.get m k)
                fn ()
                  log! (str |unit-miss: k)
                  , &unit
          :examples $ []
          :schema $ quote $ Fn (Map String Unit) String (-> Unit)
        'match-unit-map $ %{} 'CodeEntry (:doc |)
          :code $ quote
            defn match-unit-map (m k)
              match (.get m k)
                (:some _) |hit
                (:none) |miss
          :examples $ []
          :schema $ quote $ Fn (Map String Unit) String (-> String)
        'read-js-value-map $ %{} 'CodeEntry (:doc |)
          :code $ quote
            defn read-js-value-map (m k fb)
              .unwrap-or (.get m k) fb
          :examples $ []
          :schema $ quote $ Fn (Map String JsValue) String JsValue (-> JsValue)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote
            defn main! ()
              read-num ({} (|a 1)) |a
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.mapget
"#;

  let ir = compile_and_lower_snapshot(
    snapshot_text,
    "demo.mapget",
    &[
      "Point",
      "*trace",
      "log!",
      "make-num-map!",
      "make-key!",
      "make-fb!",
      "read-num",
      "read-bool",
      "read-str",
      "read-struct-map",
      "read-side-effects-pure-fb",
      "read-side-effects-eager-fb",
      "check-unit-map",
      "match-unit-map",
      "read-js-value-map",
      "main!",
    ],
  );
  let js = emit_typed_program_to_js(&ir).expect("emit mapget typed JS");

  for fn_sig in [
    "export function read_num(",
    "export function read_bool(",
    "export function read_str(",
    "export function read_struct_map(",
    "export function read_side_effects_pure_fb(",
    "export function read_side_effects_eager_fb(",
  ] {
    let block = extract_js_function_block(&js, fn_sig);
    assert!(
      !block.contains(".has(") && !block.contains("$mapGetPrim(") && !block.contains("$optionUnwrapOr("),
      "expected single Map.get lookup without `.has` or `$some` allocation in `{fn_sig}`:\n{block}"
    );
  }

  // `Map<String, Unit>` and `Map<String, JsValue>` MAY hold JS `undefined`, so `.has(` MUST be preserved!
  for fn_sig in [
    "export function check_unit_map(",
    "export function match_unit_map(",
    "export function read_js_value_map(",
  ] {
    let block = extract_js_function_block(&js, fn_sig);
    assert!(
      block.contains(".has("),
      "expected `.has(` guard preserved when map value type may be JS `undefined` in `{fn_sig}`:\n{block}"
    );
  }

  // Also test `Map<String, Dynamic>` directly on TypedIR (with `strict_audit: false`) to verify `.has(` is preserved!
  {
    use std::collections::BTreeMap;
    let dyn_map_ty = Arc::new(CalcitTypeAnnotation::Map(
      Arc::new(CalcitTypeAnnotation::String),
      calcit_core::calcit::DYNAMIC_TYPE.clone(),
    ));
    let str_ty = Arc::new(CalcitTypeAnnotation::String);
    let dyn_ty = calcit_core::calcit::DYNAMIC_TYPE.clone();
    let m_param = TypedParam {
      sym: Arc::from("m"),
      idx: 0,
      ty: dyn_map_ty.clone(),
    };
    let k_param = TypedParam {
      sym: Arc::from("k"),
      idx: 1,
      ty: str_ty.clone(),
    };
    let fb_param = TypedParam {
      sym: Arc::from("fb"),
      idx: 2,
      ty: dyn_ty.clone(),
    };
    let get_expr = TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::TypeRef(
        Arc::from("calcit.core/Option"),
        Arc::new(vec![dyn_ty.clone()]),
      )),
      kind: TypedExprKind::CallProc {
        proc: CalcitProc::NativeMapGet,
        args: vec![
          TypedExpr {
            ty: dyn_map_ty,
            kind: TypedExprKind::Local {
              sym: Arc::from("m"),
              idx: 0,
            },
            location: None,
          },
          TypedExpr {
            ty: str_ty,
            kind: TypedExprKind::Local {
              sym: Arc::from("k"),
              idx: 1,
            },
            location: None,
          },
        ],
      },
      location: None,
    };
    let unwrap_expr = TypedExpr {
      ty: dyn_ty.clone(),
      kind: TypedExprKind::CallMethod {
        receiver: Box::new(get_expr),
        method: Arc::from("unwrap-or"),
        args: vec![TypedExpr {
          ty: dyn_ty.clone(),
          kind: TypedExprKind::Local {
            sym: Arc::from("fb"),
            idx: 2,
          },
          location: None,
        }],
      },
      location: None,
    };
    let mut defs = BTreeMap::new();
    defs.insert(
      Arc::from("read-dyn-map"),
      TypedDef {
        ns: Arc::from("demo.dynmap"),
        name: Arc::from("read-dyn-map"),
        schema: dyn_ty.clone(),
        effects: TypedEffects::default(),
        kind: TypedDefKind::Function(TypedFn {
          params: vec![m_param, k_param, fb_param],
          rest_param: None,
          return_ty: dyn_ty,
          is_async: false,
          export_kind: TypedExportKind::Normal,
          body: vec![unwrap_expr],
        }),
      },
    );
    let mut modules = BTreeMap::new();
    modules.insert(
      Arc::from("demo.dynmap"),
      TypedModule {
        namespace: Arc::from("demo.dynmap"),
        defs,
      },
    );
    let dyn_prog = TypedProgram {
      modules,
      external_schemas: BTreeMap::new(),
    };
    let dyn_js = emit_typed_program_to_js_with_options(
      &dyn_prog,
      &TypedJsEmitOptions {
        strict_audit: false,
        include_runtime_preamble: true,
        reload_fn: None,
      },
    )
    .expect("emit dyn map JS");
    let dyn_block = extract_js_function_block(&dyn_js, "export function read_dyn_map(");
    assert!(
      dyn_block.contains(".has("),
      "Map<String, Dynamic> MUST preserve `.has(` so stored `undefined` is not treated as missing:\n{dyn_block}"
    );
    let dyn_driver = r#"
const m = new Map([["present_undef", undefined], ["present_val", 42]]);
console.log(JSON.stringify({
  presentUndefIsUndef: read_dyn_map(m, "present_undef", "fallback") === undefined,
  presentVal: read_dyn_map(m, "present_val", "fallback"),
  missing: read_dyn_map(m, "missing", "fallback"),
}));
"#;
    if let Some(stdout) = run_in_node(&dyn_js, dyn_driver) {
      assert_eq!(stdout, r#"{"presentUndefIsUndef":true,"presentVal":42,"missing":"fallback"}"#);
    }

    // Also verify `Map<String, Nil>` on TypedIR: never `undefined`, but `null` (`Nil`) must NOT trigger `??` fallback!
    let nil_ty = Arc::new(CalcitTypeAnnotation::Nil);
    let nil_map_ty = Arc::new(CalcitTypeAnnotation::Map(Arc::new(CalcitTypeAnnotation::String), nil_ty.clone()));
    let str_ty = Arc::new(CalcitTypeAnnotation::String);
    let get_nil_expr = TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::TypeRef(
        Arc::from("calcit.core/Option"),
        Arc::new(vec![nil_ty.clone()]),
      )),
      kind: TypedExprKind::CallProc {
        proc: CalcitProc::NativeMapGet,
        args: vec![
          TypedExpr {
            ty: nil_map_ty.clone(),
            kind: TypedExprKind::Local {
              sym: Arc::from("m"),
              idx: 0,
            },
            location: None,
          },
          TypedExpr {
            ty: str_ty.clone(),
            kind: TypedExprKind::Local {
              sym: Arc::from("k"),
              idx: 1,
            },
            location: None,
          },
        ],
      },
      location: None,
    };
    let unwrap_nil_expr = TypedExpr {
      ty: nil_ty.clone(),
      kind: TypedExprKind::CallMethod {
        receiver: Box::new(get_nil_expr),
        method: Arc::from("unwrap-or"),
        args: vec![TypedExpr {
          ty: nil_ty.clone(),
          kind: TypedExprKind::Local {
            sym: Arc::from("fb"),
            idx: 2,
          },
          location: None,
        }],
      },
      location: None,
    };
    let mut nil_defs = BTreeMap::new();
    nil_defs.insert(
      Arc::from("read-nil-map"),
      TypedDef {
        ns: Arc::from("demo.nilmap"),
        name: Arc::from("read-nil-map"),
        schema: nil_ty.clone(),
        effects: TypedEffects::default(),
        kind: TypedDefKind::Function(TypedFn {
          params: vec![
            TypedParam {
              sym: Arc::from("m"),
              idx: 0,
              ty: nil_map_ty,
            },
            TypedParam {
              sym: Arc::from("k"),
              idx: 1,
              ty: str_ty,
            },
            TypedParam {
              sym: Arc::from("fb"),
              idx: 2,
              ty: nil_ty.clone(),
            },
          ],
          rest_param: None,
          return_ty: nil_ty,
          is_async: false,
          export_kind: TypedExportKind::Normal,
          body: vec![unwrap_nil_expr],
        }),
      },
    );
    let mut nil_modules = BTreeMap::new();
    nil_modules.insert(
      Arc::from("demo.nilmap"),
      TypedModule {
        namespace: Arc::from("demo.nilmap"),
        defs: nil_defs,
      },
    );
    let nil_prog = TypedProgram {
      modules: nil_modules,
      external_schemas: BTreeMap::new(),
    };
    let nil_js = emit_typed_program_to_js(&nil_prog).expect("emit nil map JS");
    let nil_block = extract_js_function_block(&nil_js, "export function read_nil_map(");
    assert!(
      !nil_block.contains(".has(") && !nil_block.contains("??"),
      "Map<String, Nil> must use single `.get` with `!== undefined` (not `.has` and not `??`):\n{nil_block}"
    );
    if let Some(stdout) = run_in_node(
      &nil_js,
      r#"const m = new Map([["a", null]]); console.log(JSON.stringify([read_nil_map(m, "a", "fb"), read_nil_map(m, "b", "fb")]));"#,
    ) {
      assert_eq!(stdout, r#"[null,"fb"]"#);
    }
  }

  let driver = r#"
const numMap = new Map([["zero", 0], ["negzero", -0], ["five", 5]]);
const boolMap = new Map([["f", false], ["t", true]]);
const strMap = new Map([["empty", ""], ["hi", "hello"]]);
const structMap = new Map([["pt", { __struct: "demo.mapget/Point", x: 42, y: 7 }]]);
const unitMap = new Map([["present_unit", undefined]]);
const jsvMap = new Map([["present_undef", undefined], ["present_null", null], ["present_str", "ok"]]);

$resetRef(_$startrace, []);
const seHit = read_side_effects_pure_fb("zero");
const seMiss = read_side_effects_pure_fb("absent");
const seEagerHit = read_side_effects_eager_fb("ten");
check_unit_map(unitMap, "present_unit");
check_unit_map(unitMap, "absent_unit");
const trace = $deref(_$startrace);

console.log(JSON.stringify({
  numZero: read_num(numMap, "zero"),
  numMiss: read_num(numMap, "nope"),
  boolFalse: read_bool(boolMap, "f"),
  boolMiss: read_bool(boolMap, "nope"),
  strEmpty: read_str(strMap, "empty"),
  strMiss: read_str(strMap, "nope"),
  structHit: read_struct_map(structMap, "pt"),
  structMiss: read_struct_map(structMap, "nope"),
  seHit,
  seMiss,
  seEagerHit,
  unitMatchHit: match_unit_map(unitMap, "present_unit"),
  unitMatchMiss: match_unit_map(unitMap, "absent_unit"),
  jsvUndefIsUndef: read_js_value_map(jsvMap, "present_undef", "fallback") === undefined,
  jsvNull: read_js_value_map(jsvMap, "present_null", "fallback"),
  jsvStr: read_js_value_map(jsvMap, "present_str", "fallback"),
  jsvMiss: read_js_value_map(jsvMap, "missing", "fallback"),
  trace,
}));
"#;
  if let Some(stdout) = run_in_node(&js, driver) {
    assert_eq!(
      stdout,
      r#"{"numZero":0,"numMiss":99,"boolFalse":false,"boolMiss":true,"strEmpty":"","strMiss":"fallback","structHit":42,"structMiss":-1,"seHit":0,"seMiss":77,"seEagerHit":10,"unitMatchHit":"hit","unitMatchMiss":"miss","jsvUndefIsUndef":true,"jsvNull":null,"jsvStr":"ok","jsvMiss":"fallback","trace":["map","key:zero","map","key:absent","map","key:ten","fb","unit-miss:absent_unit"]}"#
    );
  }
}

#[test]
fn let_bound_loop_unwraps_into_labeled_block_with_cow_nested_loops_and_inner_lambdas() {
  let _guard = program::lock_program_test_state();
  let snapshot_text = r#"{} (:package |demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.letloop/main!) (:mode :js) (:reload-fn 'demo.letloop/main!) (:target :node)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.letloop
    %{} 'FileEntry
      :defs $ {}
        'aggregate-map $ %{} 'CodeEntry (:doc |)
          :code $ quote
            defn aggregate-map (base n)
              let
                  table $ loop ((i 0) (acc base))
                    if (>= i n) acc
                      let
                          prev $ .unwrap-or (.get acc i) 0
                        recur (+ i 1) (.assoc acc i (+ prev (* i 10)))
                  sum $ loop ((k 0) (total 0))
                    if (>= k n) total
                      recur (+ k 1) (+ total (.unwrap-or (.get table k) 0))
                + sum (.len table)
          :examples $ []
          :schema $ quote $ Fn (Map Number Number) Number (-> Number)
        'nested-let-loops-and-shadowing $ %{} 'CodeEntry (:doc |)
          :code $ quote
            defn nested-let-loops-and-shadowing (rows cols)
              let
                  x 5
                  x $ loop ((i 0) (acc x))
                    if (>= i rows)
                      loop ((j 0) (s acc))
                        if (>= j 2) s
                          recur (+ j 1) (+ s 1)
                      let
                          row $ loop ((i 0) (acc 0))
                            if (>= i cols) acc
                              recur (+ i 1) (+ acc i 1)
                        recur (+ i 1) (+ acc row)
                , x
          :examples $ []
          :schema $ quote $ Fn Number Number (-> Number)
        'loop-with-inner-lambda $ %{} 'CodeEntry (:doc |)
          :code $ quote
            defn loop-with-inner-lambda (n)
              let
                  res $ loop ((i 0) (acc 0))
                    if (>= i n) acc
                      let
                          f $ fn (x)
                            if (> x 2) (* x 10) (+ x 1)
                        recur (+ i 1) (+ acc (f i))
                + res 100
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote
            defn main! ()
              + (aggregate-map ({} (0 3)) 4) (nested-let-loops-and-shadowing 3 4) (loop-with-inner-lambda 5)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.letloop
"#;

  let ir = compile_and_lower_snapshot(
    snapshot_text,
    "demo.letloop",
    &["aggregate-map", "nested-let-loops-and-shadowing", "loop-with-inner-lambda", "main!"],
  );
  let js = emit_typed_program_to_js(&ir).expect("emit letloop typed JS");

  let agg_fn = extract_js_function_block(&js, "export function aggregate_map(");
  assert!(
    agg_fn.contains("$loop_")
      && agg_fn.contains("break $loop_")
      && agg_fn.contains("let $own_")
      && !agg_fn.contains("=>")
      && !agg_fn.contains("function(")
      && !agg_fn.contains(".has("),
    "expected let-bound COW loop to lower to labeled block without IIFE closure or double map lookup:\n{agg_fn}"
  );

  let nested_fn = extract_js_function_block(&js, "export function nested_let_loops_and_shadowing(");
  assert!(
    nested_fn.contains("$loop_") && !nested_fn.contains("=>") && !nested_fn.contains("function("),
    "expected nested let-bound loops to lower without any IIFE closures:\n{nested_fn}"
  );

  // Inner `fn` lambda MUST keep its own `return` statements rather than being rewritten to `res = ...; break $loop_N;`.
  let lambda_fn = extract_js_function_block(&js, "export function loop_with_inner_lambda(");
  assert!(
    lambda_fn.contains("$loop_")
      && lambda_fn.contains("break $loop_")
      && lambda_fn.contains("function demo_letloop__loop_with_inner_lambda$fn_0(")
      && lambda_fn.contains("return (x * 10);")
      && lambda_fn.contains("return (x + 1);")
      && lambda_fn.contains("return (res + 100);"),
    "expected inner lambda `return` preserved while outer let-loop uses `break $loop_`:\n{lambda_fn}"
  );

  let driver = r#"
const origBase = new Map([[0, 3]]);
const agg = aggregate_map(origBase, 4);
console.log(JSON.stringify({
  origSize: origBase.size,
  orig0: origBase.get(0),
  agg,
  nested: nested_let_loops_and_shadowing(3, 4),
  innerLambda: loop_with_inner_lambda(5),
  main: main$bang(),
}));
"#;
  if let Some(stdout) = run_in_node(&js, driver) {
    // aggregate_map({0: 3}, 4):
    // i=0: prev=3, acc[0]=3
    // i=1: prev=0, acc[1]=10
    // i=2: prev=0, acc[2]=20
    // i=3: prev=0, acc[3]=30
    // sum=63, len=4 => 67; origBase unchanged ({0: 3}).
    // nested(3, 4): x_init=5, 3 rows * (1+2+3+4=10) = 35, exit inner loop +2 => 37.
    // loop_with_inner_lambda(5): f(0)=1, f(1)=2, f(2)=3, f(3)=30, f(4)=40 => res=76 + 100 => 176.
    assert_eq!(
      stdout,
      r#"{"origSize":1,"orig0":3,"agg":67,"nested":37,"innerLambda":176,"main":280}"#
    );
  }
}

#[test]
fn statement_level_list_filter_map_fold_inline_to_for_loops_with_hygiene_and_nesting() {
  let _guard = program::lock_program_test_state();
  let snapshot_text = r#"{} (:package |demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.listhof/main!) (:mode :js) (:reload-fn 'demo.listhof/main!) (:target :node)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.listhof
    %{} 'FileEntry
      :defs $ {}
        'Item $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum Item (:val Number) (:pair Number Number) (:skip)
          :examples $ []
          :schema nil
        '*events $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defref *events ([])
          :examples $ []
          :schema $ quote $ Ref (List String)
        'record! $ %{} 'CodeEntry (:doc |)
          :code $ quote
            defn record! (e)
              reset! *events (.append @*events e)
              , &unit
          :examples $ []
          :schema $ quote $ Fn String (-> Unit)
        'make-list! $ %{} 'CodeEntry (:doc |)
          :code $ quote
            defn make-list! (xs)
              record! |list
              , xs
          :examples $ []
          :schema $ quote $ Fn (List Number) (-> (List Number))
        'make-init! $ %{} 'CodeEntry (:doc |)
          :code $ quote
            defn make-init! (v)
              record! |init
              , v
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'pipeline $ %{} 'CodeEntry (:doc |)
          :code $ quote
            defn pipeline (xs)
              let
                  evens $ .filter xs $ fn (x)
                    = (.rem x 2) 0
                  mapped $ .map evens $ fn (x)
                    + (* x 3) 1
                .fold mapped 0 $ fn (acc x)
                  + acc x
          :examples $ []
          :schema $ quote $ Fn (List Number) (-> Number)
        'multi-use-pipeline $ %{} 'CodeEntry (:doc |)
          :code $ quote
            defn multi-use-pipeline (xs)
              let
                  evens $ .filter xs $ fn (x)
                    = (.rem x 2) 0
                  mapped $ .map evens $ fn (x)
                    + (* x 3) 1
                  folded $ .fold mapped 0 $ fn (acc x)
                    + acc x
                + (count evens) (count mapped) folded
          :examples $ []
          :schema $ quote $ Fn (List Number) (-> Number)
        'chained-pipeline $ %{} 'CodeEntry (:doc |)
          :code $ quote
            defn chained-pipeline (xs)
              .foldl
                .map
                  .filter xs $ fn (x) (> x 0)
                  fn (x) (* x 2)
                , 10
                fn (acc x) (+ acc x)
          :examples $ []
          :schema $ quote $ Fn (List Number) (-> Number)
        'nested-matrix-and-match $ %{} 'CodeEntry (:doc |)
          :code $ quote
            defn nested-matrix-and-match (rows items)
              let
                  x 100
                  row-sums $ .map rows $ fn (x)
                    .fold x 0 $ fn (acc x) (+ acc x)
                  decoded $ .map items $ fn (it)
                    match it
                      (:val v) v
                      (:pair a b) (+ a b)
                      (:skip) 0
                  kept $ .filter decoded $ fn (n)
                    let
                        doubled (* n 2)
                      > doubled 5
                  s1 $ .fold row-sums 0 $ fn (a b) (+ a b)
                  s2 $ .fold kept 0 $ fn (a b) (+ a b)
                + x s1 s2
          :examples $ []
          :schema $ quote $ Fn (List (List Number)) (List Item) (-> Number)
        'eval-order-and-empty $ %{} 'CodeEntry (:doc |)
          :code $ quote
            defn eval-order-and-empty (xs)
              .fold (make-list! xs) (make-init! 5) $ fn (acc x)
                record! (str |item: x)
                + acc x
          :examples $ []
          :schema $ quote $ Fn (List Number) (-> Number)
        'build-adders $ %{} 'CodeEntry (:doc |)
          :code $ quote
            defn build-adders (xs)
              .map xs $ fn (x)
                fn () (+ x 10)
          :examples $ []
          :schema $ quote $ Fn (List Number) (-> (List (Fn (-> Number))))
        'capture-closures $ %{} 'CodeEntry (:doc |)
          :code $ quote
            defn capture-closures (xs)
              let
                  adders $ build-adders xs
                .fold adders 0 $ fn (acc f)
                  + acc (f)
          :examples $ []
          :schema $ quote $ Fn (List Number) (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote
            defn main! ()
              pipeline ([] 0 1 2 3 4 5)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.listhof
"#;

  let ir = compile_and_lower_snapshot(
    snapshot_text,
    "demo.listhof",
    &[
      "Item",
      "*events",
      "record!",
      "make-list!",
      "make-init!",
      "pipeline",
      "multi-use-pipeline",
      "chained-pipeline",
      "nested-matrix-and-match",
      "eval-order-and-empty",
      "build-adders",
      "capture-closures",
      "main!",
    ],
  );
  let js = emit_typed_program_to_js(&ir).expect("emit listhof typed JS");

  for fn_sig in ["export function multi_use_pipeline(", "export function nested_matrix_and_match("] {
    let block = extract_js_function_block(&js, fn_sig);
    assert!(
      block.contains("for (let $i_")
        && block.contains("new Array($len_")
        && !block.contains("$listFilter(")
        && !block.contains("$listMap(")
        && !block.contains("$listFoldl(")
        && !block.contains("=>"),
      "expected inline `for` loops without closures or `$list*` runtime helpers in `{fn_sig}`:\n{block}"
    );
  }
  for fn_sig in ["export function pipeline(", "export function chained_pipeline("] {
    let fused_block = extract_js_function_block(&js, fn_sig);
    assert!(
      fused_block.matches("for (let $i_").count() == 1
        && !fused_block.contains("new Array(")
        && !fused_block.contains("$listFilter(")
        && !fused_block.contains("$listMap(")
        && !fused_block.contains("$listFoldl(")
        && !fused_block.contains("=>"),
      "expected stream-fused `{fn_sig}` to lower to a single zero-allocation `for` loop:\n{fused_block}"
    );
  }

  let driver = r#"
$resetRef(_$starevents, []);
const emptyFold = eval_order_and_empty([]);
const emptyTrace = $deref(_$starevents);

$resetRef(_$starevents, []);
const nonEmptyFold = eval_order_and_empty([2, 3]);
const nonEmptyTrace = $deref(_$starevents);

const items = [
  new $Enum1("demo.listhof/Item", "val", 2),
  new $Enum2("demo.listhof/Item", "pair", 3, 4),
  new $Enum0("demo.listhof/Item", "skip"),
  new $Enum1("demo.listhof/Item", "val", 10),
];

console.log(JSON.stringify({
  pipeEmpty: pipeline([]),
  pipe6: pipeline([0, 1, 2, 3, 4, 5]),
  multiUse6: multi_use_pipeline([0, 1, 2, 3, 4, 5]),
  chained: chained_pipeline([-2, 0, 1, 3]),
  matrixAndMatch: nested_matrix_and_match([[1, 2], [], [3, 4, 5]], items),
  emptyFold,
  emptyTrace,
  nonEmptyFold,
  nonEmptyTrace,
  captured: capture_closures([1, 2, 3]),
}));
"#;
  if let Some(stdout) = run_in_node(&js, driver) {
    // pipeline([0,1,2,3,4,5]): evens=[0,2,4], mapped=[1,7,13], sum=21
    // chained([-2,0,1,3]): >0 -> [1,3], *2 -> [2,6], fold(10) -> 18
    // nested_matrix_and_match: x=100, row_sums=[3,0,12]->15, decoded=[2,7,0,10], kept(>5 after *2 => >2.5)=[7,10]->17 => 100+15+17=132
    // capture_closures([1,2,3]): (1+10)+(2+10)+(3+10) = 36
    assert_eq!(
      stdout,
      r#"{"pipeEmpty":0,"pipe6":21,"multiUse6":27,"chained":18,"matrixAndMatch":132,"emptyFold":5,"emptyTrace":["list","init"],"nonEmptyFold":10,"nonEmptyTrace":["list","init","item:2","item:3"],"captured":36}"#
    );
  }
}

#[test]
fn debuggability_callsites_and_defimpl_const_ref_sourcemaps() {
  use base64::Engine as _;
  let _guard = program::lock_program_test_state();

  let snap = r#"{} (:package |demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.dbg/main!) (:mode :js) (:reload-fn 'demo.dbg/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'demo.dbg $ %{} 'FileEntry
      :defs $ {}
        'ShowBox $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait ShowBox
            .render-box $ Fn Self (-> String)
          :examples $ []
          :schema nil
        'Box $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Box (:v Number) (:impls ShowBox)
          :examples $ []
          :schema nil
        'Box:ShowBox $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl Box ShowBox
            .render-box $ fn (self)
              fn-type $ Fn Box (-> String)
              if (< (:v self) 0)
                raise |neg-box
                to-string (:v self)
          :examples $ []
          :schema nil
        '*count $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defref *count 10
          :examples $ []
          :schema $ quote $ Ref Number
        'style-token $ %{} 'CodeEntry (:doc |)
          :code $ quote $ def style-token (str |tok- (to-string 7))
          :examples $ []
          :schema $ quote String
        'boom! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn boom! ()
            raise |plain-boom
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                b $ Box :v 5
              str (.render-box b) style-token (to-string (deref *count))
          :examples $ []
          :schema $ quote $ Fn (-> String)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.dbg
"#;
  let prog = compile_and_lower_snapshot(
    snap,
    "demo.dbg",
    &["ShowBox", "Box", "Box:ShowBox", "*count", "style-token", "boom!", "main!"],
  );
  let modules = emit_typed_modules_to_js(&prog, &TypedJsEmitOptions::default()).expect("emit modules");
  let mod_js = modules.get("demo.dbg").expect("demo.dbg module");

  let map_b64 = mod_js
    .rsplit_once("sourceMappingURL=data:application/json;base64,")
    .map(|(_, b64)| b64.trim())
    .expect("expected inline sourceMappingURL");
  let map_bytes = base64::engine::general_purpose::STANDARD
    .decode(map_b64)
    .expect("decode base64 source map");
  let map_val: serde_json::Value = serde_json::from_slice(&map_bytes).expect("parse source map json");
  let names: Vec<&str> = map_val["names"]
    .as_array()
    .expect("names array")
    .iter()
    .filter_map(|v| v.as_str())
    .collect();
  assert!(
    names.contains(&"demo.dbg/Box:ShowBox#.render-box"),
    "expected defimpl method symbol in source map names, got: {names:?}"
  );
  assert!(
    names.contains(&"demo.dbg/style-token"),
    "expected top-level Const symbol in source map names, got: {names:?}"
  );
  assert!(
    names.contains(&"demo.dbg/*count"),
    "expected top-level GlobalRef symbol in source map names, got: {names:?}"
  );

  let driver = r#"
let boomMsg = "";
let boomSite = "";
try {
  boom$bang();
} catch (e) {
  boomMsg = e.message;
  boomSite = e.calcitSite || "";
}
let implMsg = "";
let implSite = "";
try {
  $callMethod({ __struct: "demo.dbg/Box", v: -1 }, "render-box");
} catch (e) {
  implMsg = e.message;
  implSite = e.calcitSite || "";
}
let boolMsg = "";
try {
  $assertBool(42, "demo.dbg/cond");
} catch (e) {
  boolMsg = e.message;
}
let castMsg = "";
let castSite = "";
try {
  $jsCast(null, "demo.dbg/Host", ["x"], [], "demo.dbg/cast-here");
} catch (e) {
  castMsg = e.message;
  castSite = e.calcitSite || "";
}
console.log(JSON.stringify({ boomMsg, boomSite, implMsg, implSite, boolMsg, castSite, hasCastAt: castMsg.endsWith(" at demo.dbg/cast-here") }));
"#;
  if let Some(stdout) = run_in_node(mod_js, driver) {
    assert_eq!(
      stdout,
      r#"{"boomMsg":"plain-boom","boomSite":"demo.dbg/boom!","implMsg":"neg-box","implSite":"demo.dbg/Box:ShowBox#.render-box","boolMsg":"if condition expects a Bool at demo.dbg/cond, got number","castSite":"demo.dbg/cast-here","hasCastAt":true}"#
    );
  }
}

#[test]
fn named_lambda_function_expressions_improve_stack_traces_and_preserve_lexical_this() {
  let _guard = program::lock_program_test_state();

  let snap = r#"{} (:package |demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.stack/make-nested) (:mode :js) (:reload-fn 'demo.stack/make-nested)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'demo.stack $ %{} 'FileEntry
      :defs $ {}
        'make-nested $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn make-nested (base)
            let
                outer $ fn (x)
                  let
                      inner $ fn (y)
                        if (< y 0)
                          raise |negative-y
                          + base (+ x y)
                    inner x
                sibling $ fn (z)
                  * z 2
              outer (sibling base)
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'make-async-handler $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn make-async-handler ()
            fn (x)
              fn-type $ Fn Number (-> Number) (:async)
              if (< x 0)
                raise |async-neg
                + x 1
          :examples $ []
          :schema $ quote $ Fn (-> (Fn Number (-> Number) (:async)))
        'other-def $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn other-def ()
            fn (n)
              + n 10
          :examples $ []
          :schema $ quote $ Fn (-> (Fn Number (-> Number)))
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.stack
"#;
  let prog = compile_and_lower_snapshot(snap, "demo.stack", &["make-nested", "make-async-handler", "other-def"]);
  let js = emit_typed_program_to_js(&prog).expect("emit js");

  let nested_js = extract_js_function_block(&js, "export function make_nested(");
  assert!(
    nested_js.contains("(function demo_stack__make_nested$fn_0(x)"),
    "expected outer lambda named $fn_0:\n{nested_js}"
  );
  assert!(
    nested_js.contains("(function demo_stack__make_nested$fn_1(y)"),
    "expected inner lambda named $fn_1:\n{nested_js}"
  );
  assert!(
    nested_js.contains("(function demo_stack__make_nested$fn_2(z)"),
    "expected sibling lambda named $fn_2:\n{nested_js}"
  );

  let async_js = extract_js_function_block(&js, "export function make_async_handler(");
  assert!(
    async_js.contains("(async function demo_stack__make_async_handler$fn_0(x)"),
    "expected async named function expression with per-def counter reset to 0:\n{async_js}"
  );

  let other_js = extract_js_function_block(&js, "export function other_def(");
  assert!(
    other_js.contains("(function demo_stack__other_def$fn_0(n)"),
    "expected per-def lambda counter reset to 0:\n{other_js}"
  );

  // Verify `this`-referencing lambda falls back to arrow function rather than rebinding `this`.
  let this_lambda = TypedFn {
    params: vec![],
    rest_param: None,
    return_ty: Arc::new(CalcitTypeAnnotation::Number),
    body: vec![TypedExpr {
      kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::Global { name: "this.val".into() }),
      ty: Arc::new(CalcitTypeAnnotation::Number),
      location: None,
    }],
    is_async: false,
    export_kind: TypedExportKind::Normal,
  };
  let mut synth_prog = prog;
  synth_prog.modules.get_mut("demo.stack").expect("demo.stack").defs.insert(
    Arc::from("this-reader"),
    TypedDef {
      ns: Arc::from("demo.stack"),
      name: Arc::from("this-reader"),
      schema: Arc::new(CalcitTypeAnnotation::Dynamic),
      effects: calcit_core::typed_ir::TypedEffects::default(),
      kind: TypedDefKind::Function(TypedFn {
        params: vec![],
        rest_param: None,
        return_ty: Arc::new(CalcitTypeAnnotation::Dynamic),
        body: vec![TypedExpr {
          kind: TypedExprKind::Lambda(this_lambda),
          ty: Arc::new(CalcitTypeAnnotation::Dynamic),
          location: None,
        }],
        is_async: false,
        export_kind: TypedExportKind::Normal,
      }),
    },
  );
  let synth_js = emit_typed_program_to_js_with_options(
    &synth_prog,
    &TypedJsEmitOptions {
      strict_audit: false,
      ..TypedJsEmitOptions::default()
    },
  )
  .expect("emit synth js");
  let this_reader_js = extract_js_function_block(&synth_js, "export function this_reader(");
  assert!(
    this_reader_js.contains("(() => {") && !this_reader_js.contains("function demo_stack__this_reader$fn_"),
    "expected lambda referencing `this` to remain an arrow function:\n{this_reader_js}"
  );

  let driver = r#"
const okVal = make_nested(3);
let syncStack = "";
try {
  make_nested(-2);
} catch (e) {
  syncStack = String(e.stack || "");
}
const asyncFn = make_async_handler();
const thisBoundVal = this_reader.call({ val: 77 })();
asyncFn(-1).catch((e) => {
  const asyncStack = String(e.stack || "");
  console.log(JSON.stringify({
    okVal,
    hasOuterFrame: syncStack.includes("demo_stack__make_nested$fn_0"),
    hasInnerFrame: syncStack.includes("demo_stack__make_nested$fn_1"),
    hasAsyncFrame: asyncStack.includes("demo_stack__make_async_handler$fn_0"),
    otherVal: other_def()(5),
    thisBoundVal,
  }));
});
"#;
  if let Some(stdout) = run_in_node(&synth_js, driver) {
    assert_eq!(
      stdout,
      r#"{"okVal":15,"hasOuterFrame":true,"hasInnerFrame":true,"hasAsyncFrame":true,"otherVal":15,"thisBoundVal":77}"#
    );
  }
}

#[test]
fn statement_hoisting_eliminates_iifes_for_let_do_match_and_preserves_shadowing() {
  let _guard = program::lock_program_test_state();

  let snap = r#"{} (:package |demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.hoist/run-all) (:mode :js) (:reload-fn 'demo.hoist/run-all)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'demo.hoist $ %{} 'FileEntry
      :defs $ {}
        'Shape $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum Shape
            :circle Number
            :rect Number Number
            :empty
          :examples $ []
          :schema nil
        'hoist-bindings $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn hoist-bindings (s flag)
            let
                a $ let
                    a 10
                    b 5
                  + a b
                c $ do
                  let ((tmp 1)) (+ tmp 2)
                  + a 3
                d $ match s
                  (:circle r) (* r r)
                  (:rect w h) (* w h)
                  (:empty) 0
                e $ if flag
                  let ((e 20)) (+ e 1)
                  match s
                    (:circle e) (+ e 2)
                    (:rect w _) w
                    (:empty) 9
              let
                  _ $ match s
                    (:circle r) (+ r 1)
                    (:rect w h) (+ w h)
                    (:empty) 0
                + (+ a c) (+ d e)
          :examples $ []
          :schema $ quote $ Fn Shape Bool (-> Number)
        'run-all $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn run-all ()
            let
                r1 $ hoist-bindings (Shape :circle 4) true
                r2 $ hoist-bindings (Shape :circle 4) false
                r3 $ hoist-bindings (Shape :rect 3 5) false
                r4 $ hoist-bindings (Shape :empty) false
              [] r1 r2 r3 r4
          :examples $ []
          :schema $ quote $ Fn (-> (List Number))
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.hoist
"#;
  let prog = compile_and_lower_snapshot(snap, "demo.hoist", &["Shape", "hoist-bindings", "run-all"]);
  let js = emit_typed_program_to_js(&prog).expect("emit js");

  let hoist_js = extract_js_function_block(&js, "export function hoist_bindings(");
  assert!(
    !hoist_js.contains("(() =>"),
    "expected zero anonymous IIFEs in hoist_bindings:\n{hoist_js}"
  );

  // r1: a=15, c=18, d=16, e=21 => 70
  // r2: a=15, c=18, d=16, e=6 => 55
  // r3: a=15, c=18, d=15, e=3 => 51
  // r4: a=15, c=18, d=0, e=9 => 42
  if let Some(stdout) = run_in_node(&js, "console.log(JSON.stringify(run_all()));") {
    assert_eq!(stdout, "[70,55,51,42]");
  }
}

#[test]
fn dependency_aware_recur_elides_temps_and_preserves_swap_semantics() {
  let _guard = program::lock_program_test_state();
  let snap = r#"{} (:package |demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.recur_dep/run-all) (:mode :js) (:reload-fn 'demo.recur_dep/run-all)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'demo.recur_dep $ %{} 'FileEntry
      :defs $ {}
        'swap-loop $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn swap-loop (n a b)
            loop ((k n) (x a) (y b))
              if (<= k 0)
                [] x y
                recur (- k 1) y x
          :examples $ []
          :schema $ quote $ Fn Number Number Number (-> (List Number))
        'sum-with-const-step $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn sum-with-const-step (n step)
            loop ((i 0) (s step) (acc 0))
              if (>= i n)
                , acc
                recur (+ i 1) s (+ acc s)
          :examples $ []
          :schema $ quote $ Fn Number Number (-> Number)
        'sum-reading-prev-index $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn sum-reading-prev-index (n)
            loop ((i 0) (acc 0))
              if (>= i n)
                , acc
                recur (+ i 1) (+ acc i)
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'run-all $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn run-all ()
            []
              swap-loop 1 10 20
              swap-loop 2 10 20
              swap-loop 3 10 20
              [] (sum-with-const-step 5 3) (sum-reading-prev-index 5)
          :examples $ []
          :schema $ quote $ Fn (-> (List (List Number)))
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.recur_dep
"#;
  let prog = compile_and_lower_snapshot(
    snap,
    "demo.recur_dep",
    &["swap-loop", "sum-with-const-step", "sum-reading-prev-index", "run-all"],
  );
  let js = emit_typed_program_to_js(&prog).expect("emit js");

  let no_temp_js = extract_js_function_block(&js, "export function sum_with_const_step(");
  assert!(
    !no_temp_js.contains("$rn_"),
    "expected zero `$rn_` temps when unchanged slot is dropped and no read-after-write hazard exists:\n{no_temp_js}"
  );
  assert!(
    !no_temp_js.contains("s = s;"),
    "expected unchanged identity slot `s` to be omitted from recur:\n{no_temp_js}"
  );

  let swap_js = extract_js_function_block(&js, "export function swap_loop(");
  assert!(
    swap_js.contains("$rn_"),
    "expected `$rn_` temporary to preserve swap semantics in swap_loop:\n{swap_js}"
  );

  if let Some(stdout) = run_in_node(&js, "console.log(JSON.stringify(run_all()));") {
    assert_eq!(stdout, "[[20,10],[10,20],[20,10],[15,10]]");
  }
}

#[test]
fn nominal_enum_switch_omits_fields_length_and_reuses_local_scrutinee() {
  let _guard = program::lock_program_test_state();
  let snap = r#"{} (:package |demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.enumsw/run-all) (:mode :js) (:reload-fn 'demo.enumsw/run-all)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'demo.enumsw $ %{} 'FileEntry
      :defs $ {}
        'Shape $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum Shape
            :circle Number
            :rect Number Number
            :empty
          :examples $ []
          :schema nil
        'area $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn area (s)
            match s
              (:circle r) (* r r)
              (:rect w h) (* w h)
              (:empty) 0
          :examples $ []
          :schema $ quote $ Fn Shape (-> Number)
        'area-shadowed $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn area-shadowed (s)
            match s
              (:circle s) (+ s 1)
              (:rect w h) (+ w h)
              (:empty) 0
          :examples $ []
          :schema $ quote $ Fn Shape (-> Number)
        'run-all $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn run-all ()
            []
              area (Shape :circle 4)
              area (Shape :rect 3 5)
              area (Shape :empty)
              area-shadowed (Shape :circle 9)
              area-shadowed (Shape :rect 2 6)
          :examples $ []
          :schema $ quote $ Fn (-> (List Number))
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.enumsw
"#;
  let prog = compile_and_lower_snapshot(snap, "demo.enumsw", &["Shape", "area", "area-shadowed", "run-all"]);
  let js = emit_typed_program_to_js(&prog).expect("emit js");

  let area_js = extract_js_function_block(&js, "export function area(");
  assert!(
    area_js.contains("switch (s.tag)"),
    "expected local scrutinee `s` reused directly in switch:\n{area_js}"
  );
  assert!(
    !area_js.contains("$match_"),
    "expected no `$match_` temporary when local scrutinee is not shadowed:\n{area_js}"
  );
  assert!(
    !area_js.contains(".fields.length"),
    "expected redundant `.fields.length` checks omitted for resolved nominal enum:\n{area_js}"
  );

  let shadowed_js = extract_js_function_block(&js, "export function area_shadowed(");
  assert!(
    shadowed_js.contains("$match_"),
    "expected `$match_` temporary preserved when variant binding shadows scrutinee `s`:\n{shadowed_js}"
  );
  assert!(
    !shadowed_js.contains(".fields.length"),
    "expected `.fields.length` omitted even when scrutinee temp is needed:\n{shadowed_js}"
  );

  if let Some(stdout) = run_in_node(&js, "console.log(JSON.stringify(run_all()));") {
    assert_eq!(stdout, "[16,15,0,10,8]");
  }
}

#[test]
fn list_each_effect_foldl_filter_zero_alias_and_option_foldl_inline() {
  let _guard = program::lock_program_test_state();
  let snap = r#"{} (:package |demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.hof_inline/run-all) (:mode :js) (:reload-fn 'demo.hof_inline/run-all)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'demo.hof_inline $ %{} 'FileEntry
      :defs $ {}
        '*log $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defref *log ([])
          :examples $ []
          :schema $ quote $ Ref (List Number)
        'run-each-and-effect-foldl $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn run-each-and-effect-foldl (xs)
            .each xs
              fn (item)
                reset! *log (.append @*log (* item 2))
            .foldl xs 0
              fn (acc n)
                reset! *log (.append @*log (+ acc n))
                + acc n
            , @*log
          :examples $ []
          :schema $ quote $ Fn (List Number) (-> (List Number))
        'filter-evens $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn filter-evens (xs)
            .filter xs
              fn (pair)
                = (.rem pair 2) 0
          :examples $ []
          :schema $ quote $ Fn (List Number) (-> (List Number))
        'opt-foldl-methods $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn opt-foldl-methods (opt base)
            let
                a $ .foldl opt base
                  fn (acc x) (+ acc (* x 10))
                b $ .foldl opt 100
                  fn (base x) (+ base x)
              [] a b
          :examples $ []
          :schema $ quote $ Fn (Option Number) Number (-> (List Number))
        'map-get-or-check $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn map-get-or-check (m k)
            .get-or m k 42
          :examples $ []
          :schema $ quote $ Fn (Map String Number) String (-> Number)
        'run-all $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn run-all ()
            reset! *log ([])
            let
                logged $ run-each-and-effect-foldl ([] 1 2 3)
                evens $ filter-evens ([] 1 2 3 4 5 6)
                some-res $ opt-foldl-methods (Some 7) 5
                none-res $ opt-foldl-methods (Option :none) 5
                got-hit $ map-get-or-check ({} (|a 9)) |a
                got-miss $ map-get-or-check ({} (|a 9)) |b
              [] logged evens some-res none-res ([] got-hit got-miss)
          :examples $ []
          :schema $ quote $ Fn (-> (List (List Number)))
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.hof_inline
"#;
  let prog = compile_and_lower_snapshot(
    snap,
    "demo.hof_inline",
    &[
      "*log",
      "run-each-and-effect-foldl",
      "filter-evens",
      "opt-foldl-methods",
      "map-get-or-check",
      "run-all",
    ],
  );
  let js = emit_typed_program_to_js(&prog).expect("emit js");

  let each_js = extract_js_function_block(&js, "export function run_each_and_effect_foldl(");
  assert!(
    !each_js.contains("$each(") && !each_js.contains("$listFoldl(") && each_js.contains("for (let "),
    "expected `.each` and effect-position `.foldl` inlined to flat `for` loops:\n{each_js}"
  );

  let filter_js = extract_js_function_block(&js, "export function filter_evens(");
  assert!(
    !filter_js.contains("$listFilter(") && !filter_js.contains("$el_") && filter_js.contains(".push(pair)"),
    "expected `.filter` to bind `pair` directly without `$el_` alias:\n{filter_js}"
  );

  let opt_js = extract_js_function_block(&js, "export function opt_foldl_methods(");
  assert!(
    !opt_js.contains("$callMethod(") && !opt_js.contains("(() =>") && opt_js.contains(".tag === \"some\""),
    "expected `Option` `.foldl` inlined to `if (opt.tag === \"some\")` without closure/IIFE:\n{opt_js}"
  );

  if let Some(stdout) = run_in_node(&js, "console.log(JSON.stringify(run_all()));") {
    assert_eq!(stdout, "[[2,4,6,1,3,6],[2,4,6],[75,107],[5,100],[9,42]]");
  }
}

#[test]
fn typed_bitwise_numeric_eq_proven_convert_and_prim_map_get_or() {
  let _guard = program::lock_program_test_state();
  let snap = r#"{} (:package |demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.typed_fast/run-all) (:mode :js) (:reload-fn 'demo.typed_fast/run-all)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'demo.typed_fast $ %{} 'FileEntry
      :defs $ {}
        'bit-ops-i32 $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn bit-ops-i32 (a b u)
            let
                z $ bit-shl (bit-shr (bit-or (bit-and a b) (bit-xor a 15)) 1) 2
                w $ + (bit-ushr u 1) (+ (bit-imul a b) (bit-not a))
              + z w
          :examples $ []
          :schema $ quote $ Fn Int32 Int32 UInt32 (-> Number)
        'bit-ops-plain $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn bit-ops-plain (a b c)
            + (bit-and a b) (+ (bit-or c 3) (bit-not a))
          :examples $ []
          :schema $ quote $ Fn Number Number Int64 (-> Number)
        'eq-refined-i32 $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn eq-refined-i32 (a b)
            and (= a b) (.eq? a b)
          :examples $ []
          :schema $ quote $ Fn Int32 Int32 (-> Bool)
        'eq-float64 $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn eq-float64 (a b)
            and (= a b) (.eq? a b)
          :examples $ []
          :schema $ quote $ Fn Float64 Float64 (-> Bool)
        'proven-to-i32 $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn proven-to-i32 (x y)
            + (result:unwrap-or (number->int32 x) -1) (result:unwrap-or (number->int32 y) -1)
          :examples $ []
          :schema $ quote $ Fn Int16 Int32 (-> Number)
        'checked-to-i32 $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn checked-to-i32 (x)
            result:unwrap-or (number->int32 x) -1
          :examples $ []
          :schema $ quote $ Fn Int64 (-> Number)
        'prim-map-get-or $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn prim-map-get-or (m k)
            + (map:get-or m k 100) (.get-or m k 200)
          :examples $ []
          :schema $ quote $ Fn (Map String Number) String (-> Number)
        'unit-map-get-or $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn unit-map-get-or (m k fallback)
            = (.get-or m k fallback) (map:get-or m k fallback)
          :examples $ []
          :schema $ quote $ Fn (Map String Unit) String Unit (-> Bool)
        'run-all $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn run-all ()
            let
                b1 $ bit-ops-i32 (result:unwrap (number->int32 12)) (result:unwrap (number->int32 7)) (result:unwrap (number->uint32 20))
                b2 $ bit-ops-plain 12 7 (result:unwrap (number->int64 8))
                e1 $ if (eq-refined-i32 (result:unwrap (number->int32 9)) (result:unwrap (number->int32 9))) 1 0
                f64-val $ result:unwrap (number->float64 3.5)
                e2 $ if (eq-float64 f64-val f64-val) 1 0
                c1 $ proven-to-i32 (result:unwrap (number->int16 30)) (result:unwrap (number->int32 12))
                c2 $ checked-to-i32 (result:unwrap (number->int64 55))
                m1 $ prim-map-get-or ({} (|hit 5)) |hit
                m2 $ prim-map-get-or ({} (|hit 5)) |miss
                u1 $ if (unit-map-get-or ({} (|u &unit)) |u &unit) 1 0
              [] b1 b2 e1 e2 c1 c2 m1 m2 u1
          :examples $ []
          :schema $ quote $ Fn (-> (List Number))
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.typed_fast
"#;
  let prog = compile_and_lower_snapshot(
    snap,
    "demo.typed_fast",
    &[
      "bit-ops-i32",
      "bit-ops-plain",
      "eq-refined-i32",
      "eq-float64",
      "proven-to-i32",
      "checked-to-i32",
      "prim-map-get-or",
      "unit-map-get-or",
      "run-all",
    ],
  );
  let js = emit_typed_program_to_js(&prog).expect("emit js");

  let bit_i32_js = extract_js_function_block(&js, "export function bit_ops_i32(");
  assert!(
    !bit_i32_js.contains("$bitOp(")
      && !bit_i32_js.contains("$bitNot(")
      && bit_i32_js.contains("Math.imul(")
      && bit_i32_js.contains(">>>"),
    "expected 32-bit refined bitwise ops to emit unboxed JS operators without `$bitOp`/`$bitNot`:\n{bit_i32_js}"
  );

  let bit_plain_js = extract_js_function_block(&js, "export function bit_ops_plain(");
  assert!(
    bit_plain_js.contains("$bitOp(") && bit_plain_js.contains("$bitNot("),
    "expected plain `Number` and `Int64` bitwise ops to retain `$bitOp`/`$bitNot` checks:\n{bit_plain_js}"
  );

  let eq_i32_js = extract_js_function_block(&js, "export function eq_refined_i32(");
  assert!(
    !eq_i32_js.contains("$eq(") && eq_i32_js.contains("==="),
    "expected non-NaN refined numeric equality to emit `===` without `$eq`:\n{eq_i32_js}"
  );

  let eq_f64_js = extract_js_function_block(&js, "export function eq_float64(");
  assert!(
    eq_f64_js.contains("$eq("),
    "expected `Float64` equality to keep `$eq` for `(= NaN NaN)` semantics:\n{eq_f64_js}"
  );

  let proven_i32_js = extract_js_function_block(&js, "export function proven_to_i32(");
  assert!(
    !proven_i32_js.contains("$numberConvert(") && proven_i32_js.contains("$ok("),
    "expected proven `Int16`/`Int32` -> `number->int32` to emit `$ok(n)` without `$numberConvert`:\n{proven_i32_js}"
  );

  let checked_i32_js = extract_js_function_block(&js, "export function checked_to_i32(");
  assert!(
    checked_i32_js.contains("$numberConvert("),
    "expected `Int64` -> `number->int32` to retain `$numberConvert` range check:\n{checked_i32_js}"
  );

  let map_get_or_js = extract_js_function_block(&js, "export function prim_map_get_or(");
  assert!(
    !map_get_or_js.contains("$mapGetOr(") && map_get_or_js.matches("$mapGetPrimOr(").count() == 2,
    "expected primitive-key `map:get-or` and `.get-or` to emit `$mapGetPrimOr`:\n{map_get_or_js}"
  );

  let unit_map_get_or_js = extract_js_function_block(&js, "export function unit_map_get_or(");
  assert!(
    !unit_map_get_or_js.contains("$mapGetOr(") && unit_map_get_or_js.matches("$mapGetPrimOr(").count() == 2,
    "expected `Map String Unit` `.get-or` and `map:get-or` to emit `$mapGetPrimOr`:\n{unit_map_get_or_js}"
  );

  if let Some(stdout) = run_in_node(&js, "console.log(JSON.stringify([run_all(), eq_float64(NaN, NaN)]));") {
    assert_eq!(stdout, "[[93,2,1,1,42,55,10,300,1],true]");
  }
}

#[test]
fn stream_fused_filter_map_foldl_lowers_to_single_flat_js_for_loop() {
  let _guard = program::lock_program_test_state();
  let snap = r#"{} (:package |demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.fused_pipe/run-all) (:mode :js) (:reload-fn 'demo.fused_pipe/run-all)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'demo.fused_pipe $ %{} 'FileEntry
      :defs $ {}
        'pipeline-sum $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn pipeline-sum (xs init)
            -> xs
              .filter $ fn (x) (> x 2)
              .map $ fn (x) (* x 10)
              .foldl init $ fn (acc y) (+ acc y)
          :examples $ []
          :schema $ quote $ Fn (List Number) Number (-> Number)
        'run-all $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn run-all ()
            pipeline-sum ([] 1 2 3 4 5) 7
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.fused_pipe
"#;
  let prog = compile_and_lower_snapshot(snap, "demo.fused_pipe", &["pipeline-sum", "run-all"]);
  let js = emit_typed_program_to_js(&prog).expect("emit js");

  let pipe_js = extract_js_function_block(&js, "export function pipeline_sum(");
  assert!(
    !pipe_js.contains("$listFilter(")
      && !pipe_js.contains("$listMap(")
      && !pipe_js.contains("$listFoldl(")
      && !pipe_js.contains("$foldableFoldl(")
      && pipe_js.matches("for (let ").count() == 1,
    "expected `(-> xs (.filter p) (.map f) (.foldl init g))` to lower to a single flat JS `for` loop:\n{pipe_js}"
  );

  if let Some(stdout) = run_in_node(&js, "console.log(JSON.stringify(run_all()));") {
    assert_eq!(stdout, "127");
  }
}

#[test]
fn linear_loop_cow_supports_conditional_if_chained_list_updates_and_trait_call_reads() {
  let _guard = program::lock_program_test_state();
  let snapshot_text = r#"{} (:package |demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.cow_adv/main!) (:mode :js) (:reload-fn 'demo.cow_adv/main!) (:target :node)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.cow_adv
    %{} 'FileEntry
      :defs $ {}
        'sieve-mark $ %{} 'CodeEntry (:doc |)
          :code $ quote
            defn sieve-mark (flags p limit)
              loop ((j (* p p)) (f flags))
                if (>= j limit) f
                  recur (+ j p)
                    if (.unwrap-or (.get f j) false)
                      .assoc f j false
                      , f
          :examples $ []
          :schema $ quote $ Fn (List Bool) Number Number (-> (List Bool))
        'flip-prefix $ %{} 'CodeEntry (:doc |)
          :code $ quote
            defn flip-prefix (xs k)
              loop ((i 0) (j (- k 1)) (p xs))
                if (>= i j) p
                  let
                      vi (.get-or p i 0)
                      vj (.get-or p j 0)
                    recur (+ i 1) (- j 1)
                      .assoc (.assoc p i vj) j vi
          :examples $ []
          :schema $ quote $ Fn (List Number) Number (-> (List Number))
        'push-pairs $ %{} 'CodeEntry (:doc |)
          :code $ quote
            defn push-pairs (base n)
              loop ((i 0) (acc base))
                if (>= i n) acc
                  recur (+ i 1) (.append (.append acc i) (* i 10))
          :examples $ []
          :schema $ quote $ Fn (List Number) Number (-> (List Number))
        'bf-step-tape $ %{} 'CodeEntry (:doc |)
          :code $ quote
            defn bf-step-tape (tape steps)
              loop ((i 0) (dp 0) (t tape))
                if (>= i steps) t
                  let
                      cur (.unwrap-or (.get t dp) 0)
                      next-dp (.rem (+ dp 1) (.len t))
                    recur (+ i 1) next-dp (.assoc t dp (+ cur 1))
          :examples $ []
          :schema $ quote $ Fn (List Number) Number (-> (List Number))
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote
            defn main! ()
              let
                  flags (sieve-mark ([] true true true true true true true true true true) 2 10)
                  flipped (flip-prefix ([] 10 20 30 40 50) 4)
                  pairs (push-pairs ([]) 3)
                  tape (bf-step-tape ([] 0 0 0) 5)
                + (.len flags) (.len flipped) (.len pairs) (.len tape)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.cow_adv
"#;

  let ir = compile_and_lower_snapshot(
    snapshot_text,
    "demo.cow_adv",
    &["sieve-mark", "flip-prefix", "push-pairs", "bf-step-tape", "main!"],
  );
  let js = emit_typed_program_to_js(&ir).expect("emit advanced linear loop COW typed JS");

  let sieve_js = extract_js_function_block(&js, "export function sieve_mark(");
  assert!(
    sieve_js.contains("$listAssocCow(") && sieve_js.contains("$own"),
    "expected sieve_mark conditional If recur to use COW `$listAssocCow` and `$own`:\n{sieve_js}"
  );
  assert!(
    !sieve_js.contains("$nth(") && !sieve_js.contains("$optionUnwrapOr("),
    "expected sieve_mark `(.unwrap-or (.get f j) false)` to inline without `$nth`/`$optionUnwrapOr`:\n{sieve_js}"
  );

  let flip_js = extract_js_function_block(&js, "export function flip_prefix(");
  assert!(
    flip_js.matches("$listAssocCow(").count() == 2 && flip_js.contains("$own"),
    "expected flip_prefix chained `.assoc` to emit two `$listAssocCow` calls with `$own`:\n{flip_js}"
  );

  let push_js = extract_js_function_block(&js, "export function push_pairs(");
  assert!(
    push_js.matches(".push(").count() == 2 && push_js.contains("$own"),
    "expected push_pairs chained `.append` to emit two `.push(` calls with `$own`:\n{push_js}"
  );

  let bf_js = extract_js_function_block(&js, "export function bf_step_tape(");
  assert!(
    bf_js.contains("$listAssocCow(") && bf_js.contains("$own"),
    "expected bf_step_tape loop to use COW `$listAssocCow` and `$own`:\n{bf_js}"
  );

  let driver = r#"
const origFlags = [true, true, true, true, true, true, true, true, true, true];
const sieved = sieve_mark(origFlags, 2, 10);
const origFlip = [10, 20, 30, 40, 50];
const flipped = flip_prefix(origFlip, 4);
const origPairs = [99];
const pairs = push_pairs(origPairs, 3);
const origTape = [0, 0, 0];
const tape = bf_step_tape(origTape, 5);
console.log(JSON.stringify({
  origFlags4: origFlags[4],
  sieved,
  origFlip,
  flipped,
  origPairs,
  pairs,
  origTape,
  tape,
}));
"#;
  if let Some(stdout) = run_in_node(&js, driver) {
    assert_eq!(
      stdout,
      r#"{"origFlags4":true,"sieved":[true,true,true,true,false,true,false,true,false,true],"origFlip":[10,20,30,40,50],"flipped":[40,30,20,10,50],"origPairs":[99],"pairs":[99,0,0,1,10,2,20],"origTape":[0,0,0],"tape":[2,2,1]}"#
    );
  }

  // Directly verify TypedExprKind::TraitCall `.get` read + `.assoc` update in a COW loop on TypedIR.
  {
    use std::collections::BTreeMap;
    let num_ty = Arc::new(CalcitTypeAnnotation::Number);
    let list_num_ty = Arc::new(CalcitTypeAnnotation::List(num_ty.clone()));
    let opt_num_ty = Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from("calcit.core/Option"),
      Arc::new(vec![num_ty.clone()]),
    ));
    let bool_ty = Arc::new(CalcitTypeAnnotation::Bool);
    let dyn_ty = calcit_core::calcit::DYNAMIC_TYPE.clone();

    let p_i = TypedParam {
      sym: Arc::from("i"),
      idx: 0,
      ty: num_ty.clone(),
    };
    let p_tape = TypedParam {
      sym: Arc::from("tape"),
      idx: 1,
      ty: list_num_ty.clone(),
    };
    let local_i = TypedExpr {
      ty: num_ty.clone(),
      kind: TypedExprKind::Local {
        sym: Arc::from("i"),
        idx: 0,
      },
      location: None,
    };
    let local_tape = TypedExpr {
      ty: list_num_ty.clone(),
      kind: TypedExprKind::Local {
        sym: Arc::from("tape"),
        idx: 1,
      },
      location: None,
    };
    let trait_ref = TypedExpr {
      ty: dyn_ty.clone(),
      kind: TypedExprKind::GlobalRef {
        ns: Arc::from("calcit.core"),
        def: Arc::from("Indexable"),
        def_id: None,
      },
      location: None,
    };
    let trait_get = TypedExpr {
      ty: opt_num_ty,
      kind: TypedExprKind::TraitCall {
        trait_def: None,
        trait_ref: Box::new(trait_ref.clone()),
        method: cirru_edn::EdnTag::new(".get"),
        receiver: Box::new(local_tape.clone()),
        args: vec![local_i.clone()],
      },
      location: None,
    };
    let cur_val = TypedExpr {
      ty: num_ty.clone(),
      kind: TypedExprKind::CallMethod {
        receiver: Box::new(trait_get),
        method: Arc::from("unwrap-or"),
        args: vec![TypedExpr {
          ty: num_ty.clone(),
          kind: TypedExprKind::Literal(calcit_core::typed_ir::TypedLiteral::Number(0.0)),
          location: None,
        }],
      },
      location: None,
    };
    let next_val = TypedExpr {
      ty: num_ty.clone(),
      kind: TypedExprKind::CallProc {
        proc: CalcitProc::NativeAdd,
        args: vec![
          cur_val,
          TypedExpr {
            ty: num_ty.clone(),
            kind: TypedExprKind::Literal(calcit_core::typed_ir::TypedLiteral::Number(1.0)),
            location: None,
          },
        ],
      },
      location: None,
    };
    let trait_assoc = TypedExpr {
      ty: list_num_ty.clone(),
      kind: TypedExprKind::TraitCall {
        trait_def: None,
        trait_ref: Box::new(trait_ref),
        method: cirru_edn::EdnTag::new(".assoc"),
        receiver: Box::new(local_tape.clone()),
        args: vec![local_i.clone(), next_val],
      },
      location: None,
    };
    let cond = TypedExpr {
      ty: bool_ty,
      kind: TypedExprKind::CallProc {
        proc: CalcitProc::NativeGreaterThan,
        args: vec![
          local_i.clone(),
          TypedExpr {
            ty: num_ty.clone(),
            kind: TypedExprKind::Literal(calcit_core::typed_ir::TypedLiteral::Number(2.0)),
            location: None,
          },
        ],
      },
      location: None,
    };
    let next_i = TypedExpr {
      ty: num_ty.clone(),
      kind: TypedExprKind::CallProc {
        proc: CalcitProc::NativeAdd,
        args: vec![
          local_i,
          TypedExpr {
            ty: num_ty,
            kind: TypedExprKind::Literal(calcit_core::typed_ir::TypedLiteral::Number(1.0)),
            location: None,
          },
        ],
      },
      location: None,
    };
    let body_if = TypedExpr {
      ty: list_num_ty.clone(),
      kind: TypedExprKind::If {
        cond: Box::new(cond),
        then_branch: Box::new(local_tape),
        else_branch: Box::new(TypedExpr {
          ty: list_num_ty.clone(),
          kind: TypedExprKind::Recur(vec![next_i, trait_assoc]),
          location: None,
        }),
      },
      location: None,
    };

    let mut defs = BTreeMap::new();
    defs.insert(
      Arc::from("trait-cow-loop"),
      TypedDef {
        ns: Arc::from("demo.traitcow"),
        name: Arc::from("trait-cow-loop"),
        schema: dyn_ty,
        effects: TypedEffects::default(),
        kind: TypedDefKind::Function(TypedFn {
          params: vec![p_i, p_tape],
          rest_param: None,
          return_ty: list_num_ty,
          is_async: false,
          export_kind: TypedExportKind::Normal,
          body: vec![body_if],
        }),
      },
    );
    let mut modules = BTreeMap::new();
    modules.insert(
      Arc::from("demo.traitcow"),
      TypedModule {
        namespace: Arc::from("demo.traitcow"),
        defs,
      },
    );
    let prog = TypedProgram {
      modules,
      external_schemas: BTreeMap::new(),
    };
    let trait_js = emit_typed_program_to_js_with_options(
      &prog,
      &TypedJsEmitOptions {
        strict_audit: false,
        include_runtime_preamble: true,
        reload_fn: None,
      },
    )
    .expect("emit trait COW loop JS");
    let fn_js = extract_js_function_block(&trait_js, "export function trait_cow_loop(");
    assert!(
      fn_js.contains("$listAssocCow(")
        && fn_js.contains("$own")
        && fn_js.contains("Number.isInteger(")
        && !fn_js.contains("$nth(")
        && !fn_js.contains("$optionUnwrapOr("),
      "expected TraitCall `.get` + `.assoc` loop to specialize to `$listAssocCow` and inline `Number.isInteger`:\n{fn_js}"
    );
    if let Some(stdout) = run_in_node(
      &trait_js,
      "const t = [10, 20, 30]; const out = trait_cow_loop(0, t); console.log(JSON.stringify({ t, out }));",
    ) {
      assert_eq!(stdout, r#"{"t":[10,20,30],"out":[11,21,31]}"#);
    }
  }
}

#[test]
fn inline_list_and_buffer_get_or_and_unwrap_or_fast_paths_preserve_edge_semantics() {
  let _guard = program::lock_program_test_state();
  let snapshot_text = r#"{} (:package |demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.getor/main!) (:mode :js) (:reload-fn 'demo.getor/main!) (:target :node)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.getor
    %{} 'FileEntry
      :defs $ {}
        'list-get-or-direct $ %{} 'CodeEntry (:doc |)
          :code $ quote
            defn list-get-or-direct (xs i d)
              .get-or xs i d
          :examples $ []
          :schema $ quote $ Fn (List Number) Number Number (-> Number)
        'list-unwrap-or-get $ %{} 'CodeEntry (:doc |)
          :code $ quote
            defn list-unwrap-or-get (xs i d)
              .unwrap-or (.get xs i) d
          :examples $ []
          :schema $ quote $ Fn (List Number) Number Number (-> Number)
        'buf-get-or-direct $ %{} 'CodeEntry (:doc |)
          :code $ quote
            defn buf-get-or-direct (b i d)
              .get-or b i d
          :examples $ []
          :schema $ quote $ Fn Buffer Number Number (-> Number)
        'buf-unwrap-or-get $ %{} 'CodeEntry (:doc |)
          :code $ quote
            defn buf-unwrap-or-get (b i d)
              .unwrap-or (.get b i) d
          :examples $ []
          :schema $ quote $ Fn Buffer Number Number (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote
            defn main! ()
              let
                  xs ([] 10 20 30)
                  b (&buffer 7 8 9)
                + (list-get-or-direct xs 1 -1) (list-unwrap-or-get xs 9 -1) (buf-get-or-direct b 2 -1) (buf-unwrap-or-get b 9 -1)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.getor
"#;

  let ir = compile_and_lower_snapshot(
    snapshot_text,
    "demo.getor",
    &[
      "list-get-or-direct",
      "list-unwrap-or-get",
      "buf-get-or-direct",
      "buf-unwrap-or-get",
      "main!",
    ],
  );
  let js = emit_typed_program_to_js(&ir).expect("emit inline get-or typed JS");

  let list_unwrap_js = extract_js_function_block(&js, "export function list_unwrap_or_get(");
  assert!(
    list_unwrap_js.contains("Number.isInteger(") && !list_unwrap_js.contains("$nth(") && !list_unwrap_js.contains("$optionUnwrapOr("),
    "expected inline `Number.isInteger` fast path without `$nth`/`$optionUnwrapOr` in `list_unwrap_or_get`:\n{list_unwrap_js}"
  );

  let buf_unwrap_js = extract_js_function_block(&js, "export function buf_unwrap_or_get(");
  assert!(
    buf_unwrap_js.contains("Number.isInteger(")
      && !buf_unwrap_js.contains("$bufferGet(")
      && !buf_unwrap_js.contains("$bufferGetOr(")
      && !buf_unwrap_js.contains("$optionUnwrapOr("),
    "expected inline `Number.isInteger` fast path without `$bufferGet`/`$bufferGetOr`/`$optionUnwrapOr` in `buf_unwrap_or_get`:\n{buf_unwrap_js}"
  );

  let driver = r#"
const xs = [10, 20, 30];
const buf = new Uint8Array([7, 8, 9]);
let listDirectFracThrew = false;
try { list_get_or_direct(xs, 0.5, -1); } catch (e) { listDirectFracThrew = true; }
let listUnwrapFracThrew = false;
try { list_unwrap_or_get(xs, 0.5, -1); } catch (e) { listUnwrapFracThrew = true; }
console.log(JSON.stringify({
  listHit: list_get_or_direct(xs, 1, -1),
  listNeg: list_get_or_direct(xs, -1, -1),
  listOob: list_get_or_direct(xs, 3, -1),
  listDirectFracThrew,
  listUnwrapHit: list_unwrap_or_get(xs, 2, -1),
  listUnwrapOob: list_unwrap_or_get(xs, 5, -1),
  listUnwrapFracThrew,
  bufHit: buf_get_or_direct(buf, 1, -1),
  bufNeg: buf_get_or_direct(buf, -1, -1),
  bufOob: buf_get_or_direct(buf, 3, -1),
  bufFrac: buf_get_or_direct(buf, 0.5, -1),
  bufUnwrapHit: buf_unwrap_or_get(buf, 2, -1),
  bufUnwrapFrac: buf_unwrap_or_get(buf, 0.5, -1),
}));
"#;
  if let Some(stdout) = run_in_node(&js, driver) {
    assert_eq!(
      stdout,
      r#"{"listHit":20,"listNeg":-1,"listOob":-1,"listDirectFracThrew":true,"listUnwrapHit":30,"listUnwrapOob":-1,"listUnwrapFracThrew":true,"bufHit":8,"bufNeg":-1,"bufOob":-1,"bufFrac":-1,"bufUnwrapHit":9,"bufUnwrapFrac":-1}"#
    );
  }

  // Directly test `CallMethod { method: "get-or" }` on `List<Number>` and `Buffer`
  // (emitted after `calcit-core` desugars `list:get-or`/`buffer:get-or` to `.get-or`).
  {
    use std::collections::BTreeMap;
    let num_ty = Arc::new(CalcitTypeAnnotation::Number);
    let list_num_ty = Arc::new(CalcitTypeAnnotation::List(num_ty.clone()));
    let buf_ty = Arc::new(CalcitTypeAnnotation::Buffer);
    let dyn_ty = calcit_core::calcit::DYNAMIC_TYPE.clone();

    let make_get_or_def = |name: &str, recv_ty: Arc<CalcitTypeAnnotation>| TypedDef {
      ns: Arc::from("demo.getor_ir"),
      name: Arc::from(name),
      schema: dyn_ty.clone(),
      effects: TypedEffects::default(),
      kind: TypedDefKind::Function(TypedFn {
        params: vec![
          TypedParam {
            sym: Arc::from("c"),
            idx: 0,
            ty: recv_ty.clone(),
          },
          TypedParam {
            sym: Arc::from("i"),
            idx: 1,
            ty: num_ty.clone(),
          },
          TypedParam {
            sym: Arc::from("d"),
            idx: 2,
            ty: num_ty.clone(),
          },
        ],
        rest_param: None,
        return_ty: num_ty.clone(),
        is_async: false,
        export_kind: TypedExportKind::Normal,
        body: vec![TypedExpr {
          ty: num_ty.clone(),
          kind: TypedExprKind::CallMethod {
            receiver: Box::new(TypedExpr {
              ty: recv_ty,
              kind: TypedExprKind::Local {
                sym: Arc::from("c"),
                idx: 0,
              },
              location: None,
            }),
            method: Arc::from("get-or"),
            args: vec![
              TypedExpr {
                ty: num_ty.clone(),
                kind: TypedExprKind::Local {
                  sym: Arc::from("i"),
                  idx: 1,
                },
                location: None,
              },
              TypedExpr {
                ty: num_ty.clone(),
                kind: TypedExprKind::Local {
                  sym: Arc::from("d"),
                  idx: 2,
                },
                location: None,
              },
            ],
          },
          location: None,
        }],
      }),
    };

    let mut defs = BTreeMap::new();
    defs.insert(Arc::from("list-method-get-or"), make_get_or_def("list-method-get-or", list_num_ty));
    defs.insert(Arc::from("buf-method-get-or"), make_get_or_def("buf-method-get-or", buf_ty));
    let mut modules = BTreeMap::new();
    modules.insert(
      Arc::from("demo.getor_ir"),
      TypedModule {
        namespace: Arc::from("demo.getor_ir"),
        defs,
      },
    );
    let ir_prog = TypedProgram {
      modules,
      external_schemas: BTreeMap::new(),
    };
    let ir_js = emit_typed_program_to_js_with_options(
      &ir_prog,
      &TypedJsEmitOptions {
        strict_audit: false,
        include_runtime_preamble: true,
        reload_fn: None,
      },
    )
    .expect("emit method get-or JS");

    let list_m_js = extract_js_function_block(&ir_js, "export function list_method_get_or(");
    assert!(
      list_m_js.contains("Number.isInteger(") && !list_m_js.contains("$nth(") && !list_m_js.contains("$optionUnwrapOr("),
      "expected inline `Number.isInteger` fast path for List `.get-or`:\n{list_m_js}"
    );
    let buf_m_js = extract_js_function_block(&ir_js, "export function buf_method_get_or(");
    assert!(
      buf_m_js.contains("Number.isInteger(") && !buf_m_js.contains("$bufferGetOr(") && !buf_m_js.contains("$optionUnwrapOr("),
      "expected inline `Number.isInteger` fast path for Buffer `.get-or`:\n{buf_m_js}"
    );

    let ir_driver = r#"
const xs = [10, 20, 30];
const buf = new Uint8Array([7, 8, 9]);
let listFracThrew = false;
try { list_method_get_or(xs, 0.5, -1); } catch (e) { listFracThrew = true; }
console.log(JSON.stringify({
  lHit: list_method_get_or(xs, 1, -1),
  lNeg: list_method_get_or(xs, -1, -1),
  lOob: list_method_get_or(xs, 3, -1),
  listFracThrew,
  bHit: buf_method_get_or(buf, 1, -1),
  bNeg: buf_method_get_or(buf, -1, -1),
  bOob: buf_method_get_or(buf, 3, -1),
  bFrac: buf_method_get_or(buf, 0.5, -1),
}));
"#;
    if let Some(stdout) = run_in_node(&ir_js, ir_driver) {
      assert_eq!(
        stdout,
        r#"{"lHit":20,"lNeg":-1,"lOob":-1,"listFracThrew":true,"bHit":8,"bNeg":-1,"bOob":-1,"bFrac":-1}"#
      );
    }
  }
}

#[test]
fn nested_linear_cow_loops_hand_off_ownership_and_guard_aliases() {
  let _guard = program::lock_program_test_state();
  let snapshot_text = r#"{} (:package |demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.nested_cow/main!) (:mode :js) (:reload-fn 'demo.nested_cow/main!) (:target :node)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.nested_cow
    %{} 'FileEntry
      :defs $ {}
        'sieve-let $ %{} 'CodeEntry (:doc |)
          :code $ quote
            defn sieve-let (init-flags limit)
              loop ((p 2) (flags init-flags))
                if (> (* p p) limit) flags
                  if (.unwrap-or (.get flags p) false)
                    let
                        next-flags
                          loop ((j (* p p)) (f flags))
                            if (>= j limit) f
                              recur (+ j p)
                                if (.unwrap-or (.get f j) false)
                                  .assoc f j false
                                  , f
                      recur (+ p 1) next-flags
                    recur (+ p 1) flags
          :examples $ []
          :schema $ quote $ Fn (List Bool) Number (-> (List Bool))
        'sieve-direct-recur $ %{} 'CodeEntry (:doc |)
          :code $ quote
            defn sieve-direct-recur (init-flags limit)
              loop ((p 2) (flags init-flags))
                if (> (* p p) limit) flags
                  if (.unwrap-or (.get flags p) false)
                    recur (+ p 1)
                      loop ((j (* p p)) (f flags))
                        if (>= j limit) f
                          recur (+ j p) (.assoc f j false)
                    recur (+ p 1) flags
          :examples $ []
          :schema $ quote $ Fn (List Bool) Number (-> (List Bool))
        'aliased-after-inner $ %{} 'CodeEntry (:doc |)
          :code $ quote
            defn aliased-after-inner (init-flags limit)
              loop ((p 2) (flags init-flags) (old-hits 0))
                if (> (* p p) limit) (+ old-hits (if (.unwrap-or (.get flags 4) false) 100 0))
                  if (.unwrap-or (.get flags p) false)
                    let
                        next-flags
                          loop ((j (* p p)) (f flags))
                            if (>= j limit) f
                              recur (+ j p) (.assoc f j false)
                        still-true (if (.unwrap-or (.get flags (* p p)) false) 1 0)
                      recur (+ p 1) next-flags (+ old-hits still-true)
                    recur (+ p 1) flags old-hits
          :examples $ []
          :schema $ quote $ Fn (List Bool) Number (-> Number)
        'captured-by-closure $ %{} 'CodeEntry (:doc |)
          :code $ quote
            defn captured-by-closure (init-flags limit)
              loop ((p 2) (flags init-flags) (acc 0))
                if (> (* p p) limit) acc
                  let
                      reader (fn () (if (.unwrap-or (.get flags 4) false) 1 0))
                      next-flags
                        loop ((j (* p p)) (f flags))
                          if (>= j limit) f
                            recur (+ j p) (.assoc f j false)
                      hit (reader)
                    recur (+ p 1) next-flags (+ acc hit)
          :examples $ []
          :schema $ quote $ Fn (List Bool) Number (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote
            defn main! ()
              let
                  init (loop ((i 0) (acc ([]))) (if (>= i 20) acc (recur (+ i 1) (.append acc true))))
                  s1 (sieve-let init 20)
                  s2 (sieve-direct-recur init 20)
                  a1 (aliased-after-inner init 20)
                  c1 (captured-by-closure init 20)
                + (.len s1) (.len s2) a1 c1
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.nested_cow
"#;

  let ir = compile_and_lower_snapshot(
    snapshot_text,
    "demo.nested_cow",
    &[
      "sieve-let",
      "sieve-direct-recur",
      "aliased-after-inner",
      "captured-by-closure",
      "main!",
    ],
  );
  let js = emit_typed_program_to_js(&ir).expect("emit nested COW handoff JS");

  // 1. `sieve_let` must hand off ownership into the inner loop (`let $own_inner = $own_outer;`)
  //    and propagate it back (`$own_outer = $own_inner;`).
  let sieve_let_js = extract_js_function_block(&js, "export function sieve_let(");
  assert!(
    sieve_let_js.contains("let $own_")
      && sieve_let_js.lines().any(|l| {
        let t = l.trim();
        t.starts_with("let $own_") && t.contains("= $own_") && !t.ends_with("false;")
      })
      && sieve_let_js.lines().any(|l| {
        let t = l.trim();
        t.starts_with("$own_") && t.contains("= $own_")
      }),
    "expected sieve_let to hand off and back-propagate COW ownership across nested loops:\n{sieve_let_js}"
  );

  // 2. `sieve_direct_recur` must also hand off and back-propagate COW ownership.
  let sieve_direct_js = extract_js_function_block(&js, "export function sieve_direct_recur(");
  assert!(
    sieve_direct_js.lines().any(|l| {
      let t = l.trim();
      t.starts_with("let $own_") && t.contains("= $own_") && !t.ends_with("false;")
    }) && sieve_direct_js.lines().any(|l| {
      let t = l.trim();
      t.starts_with("$own_") && t.contains("= $own_")
    }),
    "expected sieve_direct_recur to hand off and back-propagate COW ownership:\n{sieve_direct_js}"
  );

  // 3. `aliased_after_inner` reads `flags` after the inner loop -> MUST NOT hand off ownership.
  let aliased_js = extract_js_function_block(&js, "export function aliased_after_inner(");
  assert!(
    !aliased_js.lines().any(|l| {
      let t = l.trim();
      t.starts_with("let $own_") && t.contains("= $own_")
    }),
    "expected aliased_after_inner to refuse ownership handoff when outer `flags` is read after inner loop:\n{aliased_js}"
  );

  // 4. `captured_by_closure` captures `flags` in a closure -> MUST NOT hand off ownership.
  let captured_js = extract_js_function_block(&js, "export function captured_by_closure(");
  assert!(
    !captured_js.lines().any(|l| {
      let t = l.trim();
      t.starts_with("let $own_") && t.contains("= $own_")
    }),
    "expected captured_by_closure to refuse ownership handoff when outer `flags` is captured by closure:\n{captured_js}"
  );

  // Node.js runtime parity + clone count verification:
  // Instrument Array.prototype.slice to prove `sieve_let(orig, 200)` and `sieve_direct_recur(orig, 200)`
  // each clone the array AT MOST ONCE (exactly 1 clone total across all primes <= sqrt(200)),
  // while leaving `orig` completely unmodified and preserving immutability in aliased/captured cases.
  let driver = r#"
const origSlice = Array.prototype.slice;
let sliceCount = 0;
Array.prototype.slice = function (...args) {
  sliceCount += 1;
  return origSlice.apply(this, args);
};

const orig1 = Array.from({ length: 200 }, () => true);
sliceCount = 0;
const res1 = sieve_let(orig1, 200);
const clonesLet = sliceCount;

const orig2 = Array.from({ length: 200 }, () => true);
sliceCount = 0;
const res2 = sieve_direct_recur(orig2, 200);
const clonesDirect = sliceCount;

const orig3 = Array.from({ length: 20 }, () => true);
const aliasedRes = aliased_after_inner(orig3, 20);
const capturedRes = captured_by_closure(orig3, 20);

Array.prototype.slice = origSlice;

let primes1 = 0;
let primes2 = 0;
for (let i = 2; i < 200; i++) {
  if (res1[i]) primes1++;
  if (res2[i]) primes2++;
}

console.log(JSON.stringify({
  clonesLet,
  clonesDirect,
  primes1,
  primes2,
  orig1Untouched: orig1[4] === true && orig1[9] === true && orig1[196] === true,
  orig2Untouched: orig2[4] === true && orig2[9] === true && orig2[196] === true,
  orig3Untouched: orig3[4] === true && orig3[9] === true,
  aliasedRes,
  capturedRes,
}));
"#;
  if let Some(stdout) = run_in_node(&js, driver) {
    // Primes < 200 = 46; aliasedRes: p=2 (flags[4]==true -> +1), p=3 (flags[9]==true -> +1), p=4 skipped -> total 2.
    // capturedRes: p=2 (flags[4]==true -> +1), p=3 (flags[4]==false -> +0), p=4 (flags[4]==false -> +0) -> total 1.
    assert_eq!(
      stdout,
      r#"{"clonesLet":1,"clonesDirect":1,"primes1":46,"primes2":46,"orig1Untouched":true,"orig2Untouched":true,"orig3Untouched":true,"aliasedRes":2,"capturedRes":1}"#
    );
  }
}

#[test]
fn pre_emit_small_helper_inlining_and_tail_loop_struct_sroa() {
  let _guard = program::lock_program_test_state();
  let snapshot_text = r#"{} (:package |demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.sroa/main!) (:mode :js) (:reload-fn 'demo.sroa/main!) (:target :node)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.sroa
    %{} 'FileEntry
      :defs $ {}
        'Particle $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Particle (:x Number) (:y Number) (:z Number) (:vx Number) (:vy Number) (:vz Number)
          :examples $ []
          :schema $ quote StructDef
        'Point $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Point (:x Number) (:y Number)
          :examples $ []
          :schema $ quote StructDef
        'step-particle $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn step-particle (p i)
            let
                nx $ .rem (+ (:x p) (:vx p) i) 1000000007
                ny $ .rem (+ (:y p) (:vy p) (* i 2)) 1000000007
                nz $ .rem (+ (:z p) (:vz p) (* i 3)) 1000000007
                nvx $ .rem (+ (:vx p) 1) 97
                nvy $ .rem (+ (:vy p) 3) 89
                nvz $ .rem (+ (:vz p) 5) 83
              Particle :x nx :y ny :z nz :vx nvx :vy nvy :vz nvz
          :examples $ []
          :schema $ quote $ Fn Particle Number (-> Particle)
        'struct-update $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn struct-update (n)
            let
                init $ Particle :x 1 :y 2 :z 3 :vx 4 :vy 5 :vz 6
              loop ((i 0) (p init))
                if (>= i n)
                  .rem (+ (:x p) (:y p) (:z p)) 1000000007
                  recur (+ i 1) (step-particle p i)
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'walk-point-with-exit $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn walk-point-with-exit (start n)
            loop ((i 0) (pt start))
              if (>= i n) pt
                recur (+ i 1)
                  if (= (.rem i 2) 0)
                    &struct:with pt :x (+ (:x pt) i)
                    &struct:with pt :y (+ (:y pt) i)
          :examples $ []
          :schema $ quote $ Fn Point Number (-> Point)
        'top-level-recur-point $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn top-level-recur-point (i pt)
            if (<= i 0) pt
              recur (- i 1) (&struct:with pt :x (+ (:x pt) 1) :y (+ (:y pt) 2))
          :examples $ []
          :schema $ quote $ Fn Number Point (-> Point)
        'bump-shadow-helper $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn bump-shadow-helper (pt delta)
            let
                nx (+ (:x pt) delta)
                ny (+ (:y pt) (* delta 2))
              Point :x nx :y ny
          :examples $ []
          :schema $ quote $ Fn Point Number (-> Point)
        'alpha-rename-loop $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn alpha-rename-loop (n)
            let
                nx 100
                ny 200
              loop ((i 0) (pt (Point :x 1 :y 2)))
                if (>= i n) (+ (:x pt) (:y pt) nx ny)
                  recur (+ i 1) (bump-shadow-helper pt 3)
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'escaping-point-history $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn escaping-point-history (n)
            loop ((i 0) (pt (Point :x 0 :y 0)) (hist ([])))
              if (>= i n) hist
                recur (+ i 1) (&struct:with pt :x (+ (:x pt) 1)) (.append hist pt)
          :examples $ []
          :schema $ quote $ Fn Number (-> (List Point))
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            struct-update 1000
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.sroa
"#;

  let ir = compile_and_lower_snapshot(
    snapshot_text,
    "demo.sroa",
    &[
      "Particle",
      "Point",
      "step-particle",
      "struct-update",
      "walk-point-with-exit",
      "top-level-recur-point",
      "bump-shadow-helper",
      "alpha-rename-loop",
      "escaping-point-history",
      "main!",
    ],
  );
  let js = emit_typed_program_to_js(&ir).expect("emit SROA + inlining JS");

  // 1. `struct_update` must inline `step_particle` AND completely scalarize `Particle`,
  //    eliminating all `{ __struct: ... }` allocations inside the `while (true)` loop.
  let struct_update_js = extract_js_function_block(&js, "export function struct_update(");
  assert!(
    !struct_update_js.contains("step_particle("),
    "expected `step_particle` to be inlined into `struct_update`:\n{struct_update_js}"
  );
  let while_pos = struct_update_js.find("while (true)").expect("while loop in struct_update");
  let loop_body_js = &struct_update_js[while_pos..];
  assert!(
    !loop_body_js.contains("__struct"),
    "expected zero struct object allocations inside `struct_update` loop after SROA:\n{struct_update_js}"
  );
  assert!(
    !struct_update_js.contains("$numberRemConst("),
    "expected proven-int loop accumulators in `struct_update` to emit inline `%` with zero `$numberRemConst`:\n{struct_update_js}"
  );

  // 2. `walk_point_with_exit` must allocate `{ __struct: ... }` ONLY on loop exit (exactly 1 occurrence),
  //    not on either `if` branch of `recur`.
  let walk_js = extract_js_function_block(&js, "export function walk_point_with_exit(");
  assert_eq!(
    walk_js.matches("__struct").count(),
    1,
    "expected `walk_point_with_exit` to reconstruct struct only once on loop exit:\n{walk_js}"
  );

  // 3. `top_level_recur_point` must scalarize inside the loop and reconstruct only once on exit.
  let top_js = extract_js_function_block(&js, "export function top_level_recur_point(");
  assert_eq!(
    top_js.matches("__struct").count(),
    1,
    "expected `top_level_recur_point` to reconstruct struct only once on loop exit:\n{top_js}"
  );

  // 4. `alpha_rename_loop` must inline `bump_shadow_helper` and eliminate all struct allocations
  //    without capturing outer `nx = 100, ny = 200`.
  let alpha_js = extract_js_function_block(&js, "export function alpha_rename_loop(");
  assert!(
    !alpha_js.contains("bump_shadow_helper(") && !alpha_js.contains("__struct"),
    "expected `alpha_rename_loop` to inline `bump_shadow_helper` and eliminate all struct allocations:\n{alpha_js}"
  );

  // Node.js runtime parity verification across all cases.
  let driver = r#"
const startPt = { __struct: "demo.sroa/Point", x: 10, y: 20 };
const walked = walk_point_with_exit(startPt, 5);
const topRes = top_level_recur_point(4, startPt);
const hist = escaping_point_history(3);
console.log(JSON.stringify({
  structUpdate1000: struct_update(1000),
  startUntouched: startPt.x === 10 && startPt.y === 20,
  walkedX: walked.x,
  walkedY: walked.y,
  walkedStruct: walked.__struct,
  topX: topRes.x,
  topY: topRes.y,
  alphaRes: alpha_rename_loop(4),
  histXs: hist.map((p) => p.x),
}));
"#;
  if let Some(stdout) = run_in_node(&js, driver) {
    // struct_update(1000) == 3128822 (bench-suite checksum)
    // walk_point_with_exit((10, 20), 5): even i=0,2,4 -> x += 6 => 16; odd i=1,3 -> y += 4 => 24
    // top_level_recur_point(4, (10, 20)): x=14, y=28
    // alpha_rename_loop(4): x = 1 + 12 = 13, y = 2 + 24 = 26, + nx(100) + ny(200) = 339
    // escaping_point_history(3): [0, 1, 2]
    assert_eq!(
      stdout,
      r#"{"structUpdate1000":3128822,"startUntouched":true,"walkedX":16,"walkedY":24,"walkedStruct":"demo.sroa/Point","topX":14,"topY":28,"alphaRes":339,"histXs":[0,1,2]}"#
    );
  }
}

#[test]
fn anf_let_floating_eliminates_iifes_and_preserves_ltr_eval_order() {
  let _guard = program::lock_program_test_state();
  let snapshot_text = r#"{} (:package |demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.anf/main!) (:mode :js) (:reload-fn 'demo.anf/main!) (:target :node)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.anf
    %{} 'FileEntry
      :defs $ {}
        'eval-a $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn eval-a (i j)
            let
                ij $ + i j
              / 1.0 (+ (/ (* ij (+ ij 1)) 2.0) i 1.0)
          :examples $ []
          :schema $ quote $ Fn Number Number (-> Number)
        'eval-a-times-u $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn eval-a-times-u (u i)
            let
                n $ count u
              loop ((j 0) (sum 0.0))
                if (>= j n)
                  , sum
                  recur (+ j 1) (+ sum (* (eval-a i j) (.unwrap-or (.get u j) 0.0)))
          :examples $ []
          :schema $ quote $ Fn (List Number) Number (-> Number)
        '*log $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defref *log ([] 0)
          :examples $ []
          :schema $ quote $ Ref (List Number)
        'record-step! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn record-step! (v)
            swap! *log (fn (xs) (.append xs v))
            , v
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'combine4 $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn combine4 (a b c d)
            + (* a 1000) (* b 100) (* c 10) d
          :examples $ []
          :schema $ quote $ Fn Number Number Number Number (-> Number)
        'ltr-eval-order $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn ltr-eval-order ()
            reset! *log ([] 0)
            let
                x 10
                res $ combine4
                  record-step! (+ x 1)
                  let
                      x $ record-step! 2
                    + x 20
                  record-step! (+ x 3)
                  let
                      y $ record-step! 4
                    + x y
              .append (deref *log) res
          :examples $ []
          :schema $ quote $ Fn (-> (List Number))
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            eval-a-times-u ([] 1.0 1.0 1.0) 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.anf
"#;

  let ir = compile_and_lower_snapshot(
    snapshot_text,
    "demo.anf",
    &[
      "*log",
      "eval-a",
      "eval-a-times-u",
      "record-step!",
      "combine4",
      "ltr-eval-order",
      "main!",
    ],
  );
  let js = emit_typed_program_to_js(&ir).expect("emit ANF JS");

  let eval_u_js = extract_js_function_block(&js, "export function eval_a_times_u(");
  assert!(
    !eval_u_js.contains("eval_a("),
    "expected `eval_a` to be inlined into `eval_a_times_u`:\n{eval_u_js}"
  );
  assert!(
    !eval_u_js.contains("(() =>"),
    "expected ANF Let-floating to eliminate arrow IIFEs in `eval_a_times_u`:\n{eval_u_js}"
  );
  assert!(
    !eval_u_js.contains("$nth(") && !eval_u_js.contains("$optionUnwrapOr(") && !eval_u_js.contains("Number.isInteger("),
    "expected zero-allocation proven-int list indexing in `eval_a_times_u`:\n{eval_u_js}"
  );

  let ltr_js = extract_js_function_block(&js, "export function ltr_eval_order(");
  assert!(
    !ltr_js.contains("(() =>"),
    "expected ANF Let-floating to eliminate arrow IIFEs in `ltr_eval_order`:\n{ltr_js}"
  );

  let driver = r#"
const aSum = eval_a_times_u([1, 1, 1, 1], 0);
const out = ltr_eval_order();
const res = out[out.length - 1];
const log = out.slice(0, -1);
console.log(JSON.stringify({
  aSum: Number(aSum.toFixed(6)),
  res,
  log,
}));
"#;
  if let Some(stdout) = run_in_node(&js, driver) {
    // eval_a(0, 0..3) = 1/1 + 1/2 + 1/4 + 1/7 = 1.892857...
    // combine4(11, 22, 13, 14) = 11000 + 2200 + 130 + 14 = 13344
    // log = [0, 11, 2, 13, 4] (strict left-to-right; arg 1's `x` does NOT shadow arg 0, arg 2, or arg 3!)
    assert_eq!(stdout, r#"{"aSum":1.892857,"res":13344,"log":[0,11,2,13,4]}"#);
  }
}

#[test]
fn compound_index_list_buffer_unwrap_or_and_int_bool_proofs() {
  let _guard = program::lock_program_test_state();
  let snapshot_text = r#"{} (:package |demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.opt4/main!) (:mode :js) (:reload-fn 'demo.opt4/main!) (:target :node)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.opt4
    %{} 'FileEntry
      :defs $ {}
        'flip-prefix $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn flip-prefix (perm k)
            loop ((i 0) (p perm))
              if (>= (* i 2) k)
                , p
                let
                    a $ .unwrap-or (.get p i) 0
                    b $ .unwrap-or (.get p (- k i)) 0
                    p1 $ assoc p i b
                    p2 $ assoc p1 (- k i) a
                  recur (+ i 1) p2
          :examples $ []
          :schema $ quote $ Fn (List Number) Number (-> (List Number))
        'rotate-left $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn rotate-left (perm r)
            let
                first-v $ .unwrap-or (.get perm 0) 0
              loop ((i 0) (p perm))
                if (>= i r)
                  assoc p r first-v
                  recur (+ i 1) (assoc p i (.unwrap-or (.get p (+ i 1)) 0))
          :examples $ []
          :schema $ quote $ Fn (List Number) Number (-> (List Number))
        'buf-compound-sum $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn buf-compound-sum (buf)
            let
                n $ .len buf
              loop ((i 0) (acc 0))
                if (>= i n)
                  , acc
                  recur (+ i 1) (+ acc (.unwrap-or (.get buf (- (- n 1) i)) 0))
          :examples $ []
          :schema $ quote $ Fn Buffer (-> Number)
        'proven-int-rem-and-eq $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn proven-int-rem-and-eq (n target)
            loop ((i 0) (acc 0) (hits 0))
              if (>= i n)
                + acc hits
                let
                    next-acc $ &number:rem (+ (* acc 31) i) 1000000007
                    hit $ if (= i target) 1 0
                  recur (+ i 1) next-acc (+ hits hit)
          :examples $ []
          :schema $ quote $ Fn Number Number (-> Number)
        'sieve-and-bool-cond $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn sieve-and-bool-cond (flags)
            let
                n $ count flags
              loop ((i 0) (pairs 0))
                if (>= (+ i 1) n)
                  , pairs
                  let
                      both $ and (.unwrap-or (.get flags i) false) (.unwrap-or (.get flags (+ i 1)) false)
                    recur (+ i 1) (if both (+ pairs 1) pairs)
          :examples $ []
          :schema $ quote $ Fn (List Bool) (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            proven-int-rem-and-eq 10 3
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.opt4
"#;

  let ir = compile_and_lower_snapshot(
    snapshot_text,
    "demo.opt4",
    &[
      "flip-prefix",
      "rotate-left",
      "buf-compound-sum",
      "proven-int-rem-and-eq",
      "sieve-and-bool-cond",
      "main!",
    ],
  );
  let js = emit_typed_program_to_js(&ir).expect("emit opt4 JS");

  // 1. Compound-index `List.get` + `.unwrap-or` in statement (`flip_prefix`) and expression (`rotate_left`) positions.
  let flip_js = extract_js_function_block(&js, "export function flip_prefix(");
  assert!(
    !flip_js.contains("$nth(") && !flip_js.contains("$optionUnwrapOr("),
    "expected zero `$nth`/`$optionUnwrapOr` in `flip_prefix`:\n{flip_js}"
  );
  let rot_js = extract_js_function_block(&js, "export function rotate_left(");
  assert!(
    !rot_js.contains("$nth(") && !rot_js.contains("$optionUnwrapOr(") && !rot_js.contains("Number.isInteger("),
    "expected zero `$nth`/`$optionUnwrapOr`/`Number.isInteger` in `rotate_left`:\n{rot_js}"
  );

  // 2. Compound-index `Buffer.get` + `.unwrap-or` with proven-int index `(- (- n 1) i)`.
  let buf_js = extract_js_function_block(&js, "export function buf_compound_sum(");
  assert!(
    !buf_js.contains("$bufferGet(") && !buf_js.contains("$optionUnwrapOr(") && !buf_js.contains("Number.isInteger("),
    "expected zero `$bufferGet`/`$optionUnwrapOr`/`Number.isInteger` in `buf_compound_sum`:\n{buf_js}"
  );

  // 3. Proven-int `&number:rem` emits inline `%` and concrete `Number` equality `=` emits `===`.
  let rem_eq_js = extract_js_function_block(&js, "export function proven_int_rem_and_eq(");
  assert!(
    !rem_eq_js.contains("$numberRemConst(") && !rem_eq_js.contains("$eq("),
    "expected inline `%` and `===` in `proven_int_rem_and_eq`:\n{rem_eq_js}"
  );

  // 4. Recursive guaranteed-boolean proof for `and` over `List<Bool>` `.get` + `.unwrap-or` and `let`-bound bool.
  let bool_js = extract_js_function_block(&js, "export function sieve_and_bool_cond(");
  assert!(
    !bool_js.contains("$assertBool(")
      && !bool_js.contains("$nth(")
      && !bool_js.contains("$optionUnwrapOr(")
      && !bool_js.contains("Number.isInteger("),
    "expected zero `$assertBool`/`$nth`/`$optionUnwrapOr`/`Number.isInteger` in `sieve_and_bool_cond`:\n{bool_js}"
  );

  let driver = r#"
const flipped = flip_prefix([10, 20, 30, 40, 50], 3);
const rotated = rotate_left([10, 20, 30, 40, 50], 3);
const bufSum = buf_compound_sum(new Uint8Array([3, 5, 7, 11]));
const remEq = proven_int_rem_and_eq(10, 3);
const remEqNan = proven_int_rem_and_eq(10, NaN);
const boolPairs = sieve_and_bool_cond([true, true, false, true, true, true]);
console.log(JSON.stringify({
  flipped,
  rotated,
  bufSum,
  remEq,
  remEqNan,
  boolPairs,
}));
"#;
  if let Some(stdout) = run_in_node(&js, driver) {
    // flipped([10,20,30,40,50], 3) => [40,30,20,10,50]
    // rotated([10,20,30,40,50], 3) => [20,30,40,10,50]
    // bufSum([3,5,7,11]) => 26
    // proven_int_rem_and_eq(10, 3): acc = sum_{i=0..9} i * 31^(9-i) mod 1e9+7; hits = 1
    // proven_int_rem_and_eq(10, NaN): same acc, hits = 0
    // boolPairs([T,T,F,T,T,T]) => 3
    let mut expected_acc: i64 = 0;
    for i in 0..10_i64 {
      expected_acc = (expected_acc * 31 + i) % 1_000_000_007;
    }
    let expected = format!(
      r#"{{"flipped":[40,30,20,10,50],"rotated":[20,30,40,10,50],"bufSum":26,"remEq":{},"remEqNan":{},"boolPairs":3}}"#,
      expected_acc + 1,
      expected_acc
    );
    assert_eq!(stdout, expected);
  }
}

#[test]
fn opt5_nested_int_proof_floor_inline_cow_assoc_and_tail_exit_reuse() {
  let _guard = program::lock_program_test_state();
  let snapshot_text = r#"{} (:package |demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.opt5/main!) (:mode :js) (:reload-fn 'demo.opt5/main!) (:target :node)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.opt5
    %{} 'FileEntry
      :defs $ {}
        'nbody-pair-sum $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn nbody-pair-sum (xs)
            let
                n $ .len xs
              loop ((i 0) (acc 0))
                if (>= i n)
                  , acc
                  let
                      xi $ .unwrap-or (.get xs i) 0
                      next-acc $ loop ((j (+ i 1)) (s acc))
                        if (>= j n)
                          , s
                          recur (+ j 1) (+ s (* xi (.unwrap-or (.get xs j) 0)))
                    recur (+ i 1) next-acc
          :examples $ []
          :schema $ quote $ Fn (List Number) (-> Number)
        'flip-prefix-floor $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn flip-prefix-floor (xs)
            let
                k $ - (.len xs) 1
                k2 $ floor (/ (+ k 1) 2)
              loop ((i 0) (p xs))
                if (>= i k2)
                  , p
                  let
                      j $ - k i
                      a $ .unwrap-or (.get p i) 0
                      b $ .unwrap-or (.get p j) 0
                    recur (+ i 1) (.assoc (.assoc p i b) j a)
          :examples $ []
          :schema $ quote $ Fn (List Number) (-> (List Number))
        'cow-assoc-oob $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn cow-assoc-oob (xs steps)
            loop ((i 0) (p xs))
              if (>= i steps)
                , p
                recur (+ i 1) (.assoc p i (+ i 100))
          :examples $ []
          :schema $ quote $ Fn (List Number) Number (-> (List Number))
        'cow-assoc-neg-oob $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn cow-assoc-neg-oob (xs)
            loop ((i -1) (p xs))
              if (>= i 0)
                , p
                recur (+ i 1) (.assoc p i 99)
          :examples $ []
          :schema $ quote $ Fn (List Number) (-> (List Number))
        'rotate-left-cow $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn rotate-left-cow (xs r v)
            loop ((i 0) (p xs))
              if (>= i r)
                .assoc p r v
                recur (+ i 1) (.assoc p i (.unwrap-or (.get p (+ i 1)) 0))
          :examples $ []
          :schema $ quote $ Fn (List Number) Number Number (-> (List Number))
        'rotate-left-chained-exit $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn rotate-left-chained-exit (xs r v)
            loop ((i 0) (p xs))
              if (>= i r)
                .assoc (.assoc p 0 88) r v
                recur (+ i 1) (.assoc p i (.unwrap-or (.get p (+ i 1)) 0))
          :examples $ []
          :schema $ quote $ Fn (List Number) Number Number (-> (List Number))
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            nbody-pair-sum ([] 1 2 3 4)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.opt5
"#;

  let ir = compile_and_lower_snapshot(
    snapshot_text,
    "demo.opt5",
    &[
      "nbody-pair-sum",
      "flip-prefix-floor",
      "cow-assoc-oob",
      "cow-assoc-neg-oob",
      "rotate-left-cow",
      "rotate-left-chained-exit",
      "main!",
    ],
  );
  let js = emit_typed_program_to_js(&ir).expect("emit opt5 JS");

  // 1. Nested loop `j = i + 1` inherits proven-integer status (no `Number.isInteger` / `$listGetOr`).
  let nbody_js = extract_js_function_block(&js, "export function nbody_pair_sum(");
  assert!(
    !nbody_js.contains("Number.isInteger(") && !nbody_js.contains("$listGetOr(") && !nbody_js.contains("$nth("),
    "expected nested loop `j = i + 1` to drop `Number.isInteger`/`$listGetOr`:\n{nbody_js}"
  );

  // 2. `floor((k + 1) / 2)` is proven integer and chained `.assoc` uses inline fast-elements store
  //    while keeping `$listAssocCow(` in the cold OOB guard.
  let flip_js = extract_js_function_block(&js, "export function flip_prefix_floor(");
  assert!(
    !flip_js.contains("Number.isInteger(") && !flip_js.contains("$listGetOr("),
    "expected `flip_prefix_floor` to drop `Number.isInteger`/`$listGetOr`:\n{flip_js}"
  );
  assert!(
    flip_js.matches("$listAssocCow(").count() == 2 && flip_js.contains("] = ") && flip_js.contains("$listAssocCow(p, true,"),
    "expected inline fast-elements store + cold `$listAssocCow` OOB guards in `flip_prefix_floor`:\n{flip_js}"
  );

  // 3. Inline COW store in `cow_assoc_oob`.
  let oob_js = extract_js_function_block(&js, "export function cow_assoc_oob(");
  assert!(
    oob_js.contains("$listAssocCow(") && oob_js.contains("else { if (!") && oob_js.contains("] = "),
    "expected inline COW fast-elements store in `cow_assoc_oob`:\n{oob_js}"
  );

  // 4. Tail-exit `.assoc` reuses `$own` without unconditional `$listAssoc(`.
  let rot_js = extract_js_function_block(&js, "export function rotate_left_cow(");
  assert!(
    !rot_js.contains("$listAssoc(") && rot_js.contains("$listAssocCow(") && rot_js.contains("$own"),
    "expected `rotate_left_cow` tail-exit `.assoc` to reuse `$own` via `$listAssocCow`:\n{rot_js}"
  );
  let rot_chain_js = extract_js_function_block(&js, "export function rotate_left_chained_exit(");
  assert!(
    !rot_chain_js.contains("$listAssoc(") && rot_chain_js.contains("$listAssocCow(") && rot_chain_js.contains("$own"),
    "expected `rotate_left_chained_exit` tail-exit chained `.assoc` to reuse `$own`:\n{rot_chain_js}"
  );

  let driver = r#"
const origSlice = Array.prototype.slice;
let sliceCount = 0;
Array.prototype.slice = function (...args) {
  sliceCount += 1;
  return origSlice.apply(this, args);
};

const nbody = nbody_pair_sum([1, 2, 3, 4]);

const origFlip = [10, 20, 30, 40, 50];
sliceCount = 0;
const flipped = flip_prefix_floor(origFlip);
const flipSlices = sliceCount;

const origCow = [1, 2, 3];
sliceCount = 0;
const cowOk = cow_assoc_oob(origCow, 3);
const cowOkSlices = sliceCount;

let oobErr = "";
try {
  cow_assoc_oob([1, 2], 3);
} catch (e) {
  oobErr = `${e.name}:${e.message}`;
}

let negOobErr = "";
try {
  cow_assoc_neg_oob([1, 2]);
} catch (e) {
  negOobErr = `${e.name}:${e.message}`;
}

const origRot = [10, 20, 30, 40, 50];
sliceCount = 0;
const rot3 = rotate_left_cow(origRot, 3, 999);
const rot3Slices = sliceCount;

const origRot0 = [10, 20, 30];
sliceCount = 0;
const rot0 = rotate_left_cow(origRot0, 0, 999);
const rot0Slices = sliceCount;

const origChain = [10, 20, 30, 40];
sliceCount = 0;
const chain2 = rotate_left_chained_exit(origChain, 2, 777);
const chain2Slices = sliceCount;

const origChain0 = [10, 20, 30];
sliceCount = 0;
const chain0 = rotate_left_chained_exit(origChain0, 0, 777);
const chain0Slices = sliceCount;

Array.prototype.slice = origSlice;
console.log(JSON.stringify({
  nbody,
  origFlip,
  flipped,
  flipSlices,
  origCow,
  cowOk,
  cowOkSlices,
  oobErr,
  negOobErr,
  origRot,
  rot3,
  rot3Slices,
  origRot0,
  rot0,
  rot0Slices,
  origChain,
  chain2,
  chain2Slices,
  origChain0,
  chain0,
  chain0Slices,
}));
"#;
  if let Some(stdout) = run_in_node(&js, driver) {
    assert_eq!(
      stdout,
      r#"{"nbody":35,"origFlip":[10,20,30,40,50],"flipped":[50,40,30,20,10],"flipSlices":1,"origCow":[1,2,3],"cowOk":[100,101,102],"cowOkSlices":1,"oobErr":"RangeError:&list:assoc index 2 out of bounds for length 2","negOobErr":"RangeError:&list:assoc index -1 out of bounds for length 2","origRot":[10,20,30,40,50],"rot3":[20,30,40,999,50],"rot3Slices":1,"origRot0":[10,20,30],"rot0":[999,20,30],"rot0Slices":1,"origChain":[10,20,30,40],"chain2":[88,30,777,40],"chain2Slices":1,"origChain0":[10,20,30],"chain0":[777,20,30],"chain0Slices":1}"#
    );
  }
}

#[test]
fn flat_enums_singletons_debug_inspect_interproc_cow_and_unboxed_typed_arrays() {
  let _guard = program::lock_program_test_state();
  let snap = r#"{} (:package |demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.opt6/run-all) (:mode :js) (:reload-fn 'demo.opt6/run-all)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'demo.opt6 $ %{} 'FileEntry
      :defs $ {}
        'Node $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum Node
            :empty
            :leaf Number
            :pair Number Number
          :examples $ []
          :schema nil
        'make-empty $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn make-empty () (Node :empty)
          :examples $ []
          :schema $ quote $ Fn (-> Node)
        'make-pair $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn make-pair (a b) (Node :pair a b)
          :examples $ []
          :schema $ quote $ Fn Number Number (-> Node)
        'step-helper $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn step-helper (xs limit)
            loop
                i 0
                a xs
              if (>= i limit) a $ recur (+ i 1) (.assoc a i (+ (.unwrap-or (.get a i) 0) 1))
          :examples $ []
          :schema $ quote $ Fn (List Number) Number (-> (List Number))
        'outer-cow-driver $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn outer-cow-driver (base rounds limit)
            loop
                r 0
                cur base
              if (>= r rounds) cur $ recur (+ r 1) (step-helper cur limit)
          :examples $ []
          :schema $ quote $ Fn (List Number) Number Number (-> (List Number))
        'sieve-bool $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn sieve-bool (n)
            let
                init-flags $ loop
                    i 0
                    acc $ []
                  if (> i n) acc $ recur (+ i 1) (.append acc (>= i 2))
                final-flags $ loop
                    p 2
                    flags init-flags
                  if (> (* p p) n) flags
                    if (.unwrap-or (.get flags p) false)
                      let
                          next-flags $ loop
                              j (* p p)
                              f flags
                            if (> j n) f $ recur (+ j p)
                              if (.unwrap-or (.get f j) false) (.assoc f j false) f
                        recur (+ p 1) next-flags
                      recur (+ p 1) flags
              loop
                  i 2
                  cnt 0
                if (> i n) cnt $ recur (+ i 1)
                  if (.unwrap-or (.get final-flags i) false) (+ cnt 1) cnt
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'unboxed-f64-oob $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn unboxed-f64-oob (n bad-idx)
            let
                arr $ loop
                    i 0
                    acc $ []
                  if (>= i n) acc $ recur (+ i 1) (.append acc 0)
                updated $ loop
                    i 0
                    a arr
                  if (>= i 1) a $ recur (+ i 1) (.assoc a bad-idx 99)
              .unwrap-or (.get updated 0) -1
          :examples $ []
          :schema $ quote $ Fn Number Number (-> Number)
        'run-all $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn run-all ()
            sieve-bool 30
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.opt6
"#;
  let prog = compile_and_lower_snapshot(
    snap,
    "demo.opt6",
    &[
      "Node",
      "make-empty",
      "make-pair",
      "step-helper",
      "outer-cow-driver",
      "sieve-bool",
      "unboxed-f64-oob",
      "run-all",
    ],
  );
  let js = emit_typed_program_to_js(&prog).expect("emit js");

  // 1. Flat prototype-backed enum + 0-arity singleton + `$debugInspect`.
  assert!(
    js.contains("Node$v_empty") && js.contains("new $Enum2(") && js.contains("$debugInspect"),
    "expected flat enum constructor, 0-arity singleton, and $debugInspect in emitted JS"
  );
  // 2. Interprocedural `$cow` companion emitted for `step_helper`.
  assert!(
    js.contains("function step_helper$cow("),
    "expected interprocedural $cow companion for step_helper:\n{js}"
  );
  // 3. Non-escaping homogeneous scalar lists specialized to Uint8Array / Float64Array.
  let sieve_js = extract_js_function_block(&js, "export function sieve_bool(");
  assert!(
    sieve_js.contains("new Uint8Array("),
    "expected non-escaping List Bool in sieve_bool lowered to Uint8Array:\n{sieve_js}"
  );
  let oob_js = extract_js_function_block(&js, "export function unboxed_f64_oob(");
  assert!(
    oob_js.contains("new Float64Array("),
    "expected non-escaping List Number in unboxed_f64_oob lowered to Float64Array:\n{oob_js}"
  );

  // 4. Inspect helper reports applied optimizations & JS source.
  let insp = super::inspect_typed_js_def(&prog, "demo.opt6", "sieve-bool").expect("inspect sieve-bool");
  assert_eq!(insp.js_ident, "sieve_bool");
  assert!(insp.js_code.contains("Uint8Array"));

  let driver = r#"
const e1 = make_empty();
const e2 = make_empty();
const p = make_pair(3, 4);
const inspectFn = globalThis[Symbol.for("calcit.typed_ir.inspect")];
const base = [10, 20, 30];
const zeroIter = outer_cow_driver(base, 1, 0);
const threeRounds = outer_cow_driver(base, 3, 3);
let oobName = "";
try {
  unboxed_f64_oob(4, 10);
} catch (err) {
  oobName = err.name;
}
console.log(JSON.stringify({
  singletonSame: e1 === e2,
  legacyFields: p.fields,
  inspectedPair: inspectFn(p),
  baseUntouched: base,
  zeroIter,
  threeRounds,
  sieve30: sieve_bool(30),
  oobName,
}));
"#;
  if let Some(stdout) = run_in_node(&js, driver) {
    assert_eq!(
      stdout,
      r#"{"singletonSame":true,"legacyFields":[3,4],"inspectedPair":{"kind":"enum","type":"demo.opt6/Node","tag":"pair","arity":2,"fields":[3,4],"display":"(%:: 'Node :pair 3 4)"},"baseUntouched":[10,20,30],"zeroIter":[10,20,30],"threeRounds":[13,23,33],"sieve30":10,"oobName":"RangeError"}"#
    );
  }
}

#[test]
fn post_sroa_and_inline_pass_core_lint_cleanly_with_exact_fn_type_and_per_def_local_indices() {
  let _guard = program::lock_program_test_state();

  let snap = r#"{} (:package |demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.sroa_lint/run) (:mode :js) (:reload-fn 'demo.sroa_lint/run)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'demo.sroa_lint $ %{} 'FileEntry
      :defs $ {}
        'Acc $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Acc (:sum Number) (:count Number)
          :examples $ []
          :schema nil
        'step-val $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn step-val (acc n)
            Acc :sum (&+ (:sum acc) n) :count (&+ (:count acc) 1)
          :examples $ []
          :schema $ quote $ Fn Acc Number (-> Acc)
        'sum-top-sroa $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn sum-top-sroa (n acc)
            if (&<= n 0) (:sum acc)
              recur (&- n 1) (step-val acc n)
          :examples $ []
          :schema $ quote $ Fn Number Acc (-> Number)
        'sum-iife-sroa $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn sum-iife-sroa (n)
            let
                loop-fn $ fn (k acc)
                  if (&<= k 0) (:sum acc)
                    recur (&- k 1) (Acc :sum (&+ (:sum acc) k) :count (&+ (:count acc) 1))
              loop-fn n (Acc :sum 0 :count 0)
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'run $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn run ()
            &+ (sum-top-sroa 5 (Acc :sum 0 :count 0)) (sum-iife-sroa 5)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.sroa_lint
"#;

  let mut prog = compile_and_lower_snapshot(snap, "demo.sroa_lint", &["Acc", "step-val", "sum-top-sroa", "sum-iife-sroa", "run"]);
  let _ = calcit_core::typed_ir_opt::optimize_typed_program(&mut prog);
  let opt_flags = super::opt_sroa::optimize_typed_program_for_js(&mut prog);

  // Post-optimization CoreLint must pass with zero errors.
  let (_report, lint_errors) = calcit_core::typed_ir_lint::lint_typed_program_for_js(&prog);
  assert!(
    lint_errors.is_empty(),
    "expected post-SROA CoreLint to pass cleanly, got: {lint_errors:?}"
  );

  // Verify SROA + inlining actually fired on `sum-top-sroa`.
  let top_flags = opt_flags
    .get(&(Arc::from("demo.sroa_lint"), Arc::from("sum-top-sroa")))
    .expect("expected opt flags on sum-top-sroa");
  assert!(top_flags.contains(&super::JsOptFlag::StructLoopSroa));
  assert!(top_flags.contains(&super::JsOptFlag::HelperInlining));

  // Verify synthesized SROA Lambda has exact Fn type (not Dynamic) and low per-def local indices (< 10_000).
  let top_def = prog
    .modules
    .get("demo.sroa_lint")
    .and_then(|m| m.defs.get("sum-top-sroa"))
    .expect("sum-top-sroa def");
  let TypedDefKind::Function(top_fn) = &top_def.kind else {
    panic!("expected Function");
  };
  let TypedExprKind::CallDynamic { callee, args } = &top_fn.body[0].kind else {
    panic!("expected SROA wrapper CallDynamic");
  };
  match callee.ty.as_ref() {
    calcit_core::calcit::CalcitTypeAnnotation::Fn(sig) => {
      assert_eq!(sig.arg_types.len(), args.len());
    }
    other => panic!("expected exact CalcitTypeAnnotation::Fn on SROA lambda, got: {other:?}"),
  }
  if let TypedExprKind::Lambda(inner) = &callee.kind {
    for p in &inner.params {
      assert!(p.idx < 10_000, "expected per-def local idx < 10_000, got {} for {}", p.idx, p.sym);
    }
  } else {
    panic!("expected inner SROA Lambda");
  }

  // Full emission with strict_audit: true (running post-opt CoreLint) must succeed and execute correctly.
  let js = emit_typed_program_to_js(&prog).expect("strict emit with post-opt CoreLint");
  if let Some(stdout) = run_in_node(&js, "console.log(run());") {
    assert_eq!(stdout, "30");
  }
}

#[test]
fn structured_inspect_typed_js_def_reports_exact_flags_and_spans_without_substring_heuristics() {
  let _guard = program::lock_program_test_state();

  let snap = r#"{} (:package |demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.meta/decoy) (:mode :js) (:reload-fn 'demo.meta/decoy)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'demo.meta $ %{} 'FileEntry
      :defs $ {}
        'decoy $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn decoy ()
            , "|new $Enum $v_ let $own_ = true; $cow( _sroa _inl new Uint8Array("
          :examples $ []
          :schema $ quote $ Fn (-> String)
        'Box $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Box (:v Number)
          :examples $ []
          :schema nil
        'inc1 $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn inc1 (b)
            Box :v (&+ (:v b) 1)
          :examples $ []
          :schema $ quote $ Fn Box (-> Box)
        'sroa-loop $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn sroa-loop (n b)
            if (&<= n 0) (:v b)
              recur (&- n 1) (inc1 b)
          :examples $ []
          :schema $ quote $ Fn Number Box (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.meta
"#;

  let prog = compile_and_lower_snapshot(snap, "demo.meta", &["decoy", "Box", "inc1", "sroa-loop"]);

  // Decoy string containing every legacy substring heuristic must report ZERO optimizations.
  let decoy_insp = super::inspect_typed_js_def(&prog, "demo.meta", "decoy").expect("inspect decoy");
  assert!(
    decoy_insp.optimizations.is_empty(),
    "decoy string literal should not trigger substring-based opt tags, got: {:?}",
    decoy_insp.optimizations
  );
  assert!(decoy_insp.span.byte_start < decoy_insp.span.byte_end);
  assert!(decoy_insp.span.line_start < decoy_insp.span.line_end);

  // SROA + helper inlining def reports exact structured tags and valid span.
  let sroa_insp = super::inspect_typed_js_def(&prog, "demo.meta", "sroa-loop").expect("inspect sroa-loop");
  assert!(sroa_insp.optimizations.contains(&"struct-loop-sroa".to_owned()));
  assert!(sroa_insp.optimizations.contains(&"helper-inlining".to_owned()));
  assert!(sroa_insp.js_code.starts_with("export function sroa_loop("));
  assert!(sroa_insp.span.byte_start < sroa_insp.span.byte_end);
}

#[test]
fn emit_typed_js_to_dir_writes_external_source_map_url_and_expression_level_mappings() {
  let _guard = program::lock_program_test_state();

  let snap = r#"{} (:package |demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.smap/main!) (:mode :js) (:reload-fn 'demo.smap/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'demo.smap $ %{} 'FileEntry
      :defs $ {}
        'Pair $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Pair (:a Number) (:b Number)
          :examples $ []
          :schema nil
        'accumulate $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn accumulate (n p)
            if (&<= n 0)
              &+ (:a p) (:b p)
              let
                  next-a $ &+ (:a p) n
                  next-b $ &+ (:b p) 1
                recur (&- n 1) (Pair :a next-a :b next-b)
          :examples $ []
          :schema $ quote $ Fn Number Pair (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            accumulate 5 (Pair :a 0 :b 0)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.smap
"#;

  let prog = compile_and_lower_snapshot(snap, "demo.smap", &["Pair", "accumulate", "main!"]);
  let tmp = tempfile::tempdir().expect("tempdir");
  super::emit_typed_js_to_dir(&prog, "demo.smap", "main!", tmp.path(), &TypedJsEmitOptions::default()).expect("emit_typed_js_to_dir");

  let mjs_path = tmp.path().join("demo.smap.mjs");
  let map_path = tmp.path().join("demo.smap.mjs.map");
  let mjs_content = std::fs::read_to_string(&mjs_path).expect("read demo.smap.mjs");
  let map_content = std::fs::read_to_string(&map_path).expect("read demo.smap.mjs.map");

  // External source map URL is emitted instead of duplicating inline base64.
  assert!(
    mjs_content.contains("//# sourceMappingURL=demo.smap.mjs.map"),
    "expected external sourceMappingURL in demo.smap.mjs"
  );
  assert!(
    !mjs_content.contains("sourceMappingURL=data:application/json;base64,"),
    "disk-emitted .mjs must not duplicate inline base64 source map"
  );

  // Parse .mjs.map and verify valid v3 JSON + expression-level mappings for `accumulate`.
  let map_val: serde_json::Value = serde_json::from_str(&map_content).expect("parse .mjs.map JSON");
  assert_eq!(map_val["version"], 3);
  assert_eq!(map_val["file"], "demo.smap.mjs");
  let names: Vec<&str> = map_val["names"]
    .as_array()
    .expect("names")
    .iter()
    .filter_map(|v| v.as_str())
    .collect();
  assert!(names.contains(&"demo.smap/accumulate"));
  assert!(names.contains(&"demo.smap/main!"));
  let mappings = map_val["mappings"].as_str().expect("mappings string");
  assert!(!mappings.is_empty());

  // Decode VLQ mappings for the `accumulate` source and ensure multiple original lines are mapped
  // (not clamped solely to line 0 or the final line of the defn).
  fn decode_vlq_group(segment: &str) -> Vec<i64> {
    const DIGITS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut vals = Vec::new();
    let mut acc: u64 = 0;
    let mut shift = 0;
    for b in segment.bytes() {
      let d = DIGITS.iter().position(|&c| c == b).expect("valid base64") as u64;
      acc |= (d & 31) << shift;
      if (d & 32) == 0 {
        let neg = (acc & 1) != 0;
        let mag = (acc >> 1) as i64;
        vals.push(if neg { -mag } else { mag });
        acc = 0;
        shift = 0;
      } else {
        shift += 5;
      }
    }
    vals
  }

  let acc_src_idx = map_val["sources"]
    .as_array()
    .expect("sources")
    .iter()
    .position(|s| s.as_str().is_some_and(|u| u.contains("/accumulate/")))
    .expect("accumulate source entry") as i64;
  let mut src = 0_i64;
  let mut orig_line = 0_i64;
  let mut orig_col = 0_i64;
  let mut acc_orig_lines = BTreeSet::new();
  for line_seg in mappings.split(';') {
    for seg in line_seg.split(',').filter(|s| !s.is_empty()) {
      let fields = decode_vlq_group(seg);
      if fields.len() >= 4 {
        src += fields[1];
        orig_line += fields[2];
        orig_col += fields[3];
        let _ = orig_col;
        if src == acc_src_idx {
          acc_orig_lines.insert(orig_line);
        }
      }
    }
  }
  assert!(
    acc_orig_lines.len() >= 3,
    "expected expression-level mappings across >=3 Cirru lines of `accumulate`, got: {acc_orig_lines:?}"
  );
}

#[test]
fn runtime_host_enum_helpers_create_is_and_fields_without_freezing_payload_enums() {
  let _guard = program::lock_program_test_state();

  // Verify `$runtime.mjs` exports `$createEnum`, `$isEnum`, and `$enumFields`.
  let runtime_mjs = super::preamble::shared_runtime_mjs();
  let export_line = runtime_mjs
    .lines()
    .rev()
    .find(|l| l.starts_with("export {"))
    .expect("export line in $runtime.mjs");
  assert!(export_line.contains("$createEnum"), "missing $createEnum export");
  assert!(export_line.contains("$isEnum"), "missing $isEnum export");
  assert!(export_line.contains("$enumFields"), "missing $enumFields export");

  let snap = r#"{} (:package |demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.host_enum/describe) (:mode :js) (:reload-fn 'demo.host_enum/describe)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'demo.host_enum $ %{} 'FileEntry
      :defs $ {}
        'Shape $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum Shape (:empty) (:circle Number) (:rect Number Number)
          :examples $ []
          :schema nil
        'describe $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn describe (s)
            match s
              (:empty) |empty
              (:circle r) (str "|circle:" r)
              (:rect w h) (str "|rect:" w |x h)
          :examples $ []
          :schema $ quote $ Fn Shape (-> String)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.host_enum
"#;

  let prog = compile_and_lower_snapshot(snap, "demo.host_enum", &["Shape", "describe"]);
  let js = emit_typed_program_to_js(&prog).expect("emit js");
  let driver = r#"
const e0 = $createEnum("demo.host_enum/Shape", "empty");
const e1 = $createEnum("demo.host_enum/Shape", "circle", 5);
const e2 = $createEnum("demo.host_enum/Shape", "rect", 3, 4);
const e5 = $createEnum("demo.host_enum/Big", "five", 1, 2, 3, 4, 5);
console.log(JSON.stringify({
  e0Frozen: Object.isFrozen(e0),
  e1Frozen: Object.isFrozen(e1),
  e2Frozen: Object.isFrozen(e2),
  e5Frozen: Object.isFrozen(e5),
  isE0: $isEnum(e0) && $isEnum(e0, "empty") && !$isEnum(e0, "circle"),
  isE1: $isEnum(e1, "circle"),
  isNonEnum: $isEnum(null) || $isEnum(undefined) || $isEnum(42) || $isEnum({}),
  f0: $enumFields(e0),
  f1: $enumFields(e1),
  f2: $enumFields(e2),
  f5: $enumFields(e5),
  fNull: $enumFields(null),
  match0: describe(e0),
  match1: describe(e1),
  match2: describe(e2),
}));
"#;
  if let Some(stdout) = run_in_node(&js, driver) {
    assert_eq!(
      stdout,
      r#"{"e0Frozen":true,"e1Frozen":false,"e2Frozen":false,"e5Frozen":false,"isE0":true,"isE1":true,"isNonEnum":false,"f0":[],"f1":[5],"f2":[3,4],"f5":[1,2,3,4,5],"fNull":[],"match0":"empty","match1":"circle:5","match2":"rect:3x4"}"#
    );
  }
}

#[test]
fn emit_typed_js_source_map_handles_unicode_literals_before_arg_match_and_let() {
  let _guard = program::lock_program_test_state();

  let snap = r#"{} (:package |demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.smap_utf8/main!) (:mode :js) (:reload-fn 'demo.smap_utf8/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'demo.smap_utf8 $ %{} 'FileEntry
      :defs $ {}
        'Choice $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum Choice (:a String) (:b String) (:c String)
          :examples $ []
          :schema nil
        'combine $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn combine (prefix a b)
            &str:concat prefix (&str:concat a b)
          :examples $ []
          :schema $ quote $ Fn String String String (-> String)
        'format-choice $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn format-choice (c)
            let
                banner |你好世界🚀中文字符边界测试
              combine banner
                match c
                  (:a v) (&str:concat |甲: v)
                  (:b v) (&str:concat |乙: v)
                  (:c v) (&str:concat |丙: v)
                let
                    mid |中间结果🎉
                  &str:concat mid |结束
          :examples $ []
          :schema $ quote $ Fn Choice (-> String)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            format-choice (Choice :b |测试)
          :examples $ []
          :schema $ quote $ Fn (-> String)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.smap_utf8
"#;

  let prog = compile_and_lower_snapshot(snap, "demo.smap_utf8", &["Choice", "combine", "format-choice", "main!"]);
  let tmp = tempfile::tempdir().expect("tempdir");
  super::emit_typed_js_to_dir(&prog, "demo.smap_utf8", "main!", tmp.path(), &TypedJsEmitOptions::default())
    .expect("emit_typed_js_to_dir with Unicode literals before call-arg match/let must not panic");

  let mjs_content = std::fs::read_to_string(tmp.path().join("demo.smap_utf8.mjs")).expect("read .mjs");
  let map_content = std::fs::read_to_string(tmp.path().join("demo.smap_utf8.mjs.map")).expect("read .mjs.map");
  let map_val: serde_json::Value = serde_json::from_str(&map_content).expect("valid v3 source map JSON");
  assert_eq!(map_val["version"], 3);
  assert!(mjs_content.contains("你好世界"));
}

#[test]
fn cross_namespace_cow_companion_handoff_and_zero_overhead_uncalled_root() {
  let _guard = program::lock_program_test_state();
  let snapshot_text = r#"{} (:package |demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.driver/main!) (:mode :js) (:reload-fn 'demo.driver/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'demo.helper $ %{} 'FileEntry
      :defs $ {}
        'step-helper $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn step-helper (xs n)
            loop
                i 0
                acc xs
              if (>= i n) acc
                recur (+ i 1) (.assoc acc i (+ (.get-or acc i 0) 1))
          :examples $ []
          :schema $ quote $ Fn (List Number) Number (-> (List Number))
        'uncalled-helper $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn uncalled-helper (xs n)
            loop
                i 0
                acc xs
              if (>= i n) acc
                recur (+ i 1) (.assoc acc i (+ (.get-or acc i 0) 2))
          :examples $ []
          :schema $ quote $ Fn (List Number) Number (-> (List Number))
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.helper
    'demo.driver $ %{} 'FileEntry
      :defs $ {}
        'outer-driver $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn outer-driver (xs n rounds)
            loop
                r 0
                cur xs
              if (>= r rounds) cur
                recur (+ r 1) (step-helper cur n)
          :examples $ []
          :schema $ quote $ Fn (List Number) Number Number (-> (List Number))
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                base $ [] 10 20 30
                res $ outer-driver base 3 3
              + (.get-or base 0 0) (.get-or res 0 0) (.get-or res 1 0) (.get-or res 2 0)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.driver
          :require
            demo.helper :refer $ step-helper
"#;

  let edn = cirru_edn::parse(snapshot_text).expect("parse snapshot");
  let mut snap = calcit_core::snapshot::load_snapshot_data(&edn, "calcit.cirru").expect("load snapshot");
  let core = calcit_core::load_core_snapshot().expect("load core snapshot");
  for (core_ns, file) in core.files {
    snap.files.entry(core_ns).or_insert(file);
  }
  let project_ns: HashSet<String> = HashSet::from(["demo.helper".to_owned(), "demo.driver".to_owned()]);
  preprocess::set_project_namespaces(&project_ns);
  {
    let mut data = program::PROGRAM_CODE_DATA.write().expect("write program data");
    *data = program::extract_program_data(&snap).expect("extract program data");
  }
  let warnings = RefCell::new(vec![]);
  preprocess::ensure_ns_def_compiled(
    CORE_NS,
    calcit_core::calcit::BUILTIN_IMPLS_ENTRY,
    &warnings,
    &CallStackList::default(),
  )
  .expect("bootstrap core impls");
  for (ns, def) in [
    ("demo.helper", "step-helper"),
    ("demo.helper", "uncalled-helper"),
    ("demo.driver", "outer-driver"),
    ("demo.driver", "main!"),
  ] {
    preprocess::ensure_ns_def_compiled(ns, def, &warnings, &CallStackList::default())
      .unwrap_or_else(|e| panic!("preprocess {ns}/{def} failed: {e}"));
  }
  let compiled = program::clone_compiled_program_snapshot().expect("clone compiled");
  let ir = lower_compiled_program(&compiled, Some(&project_ns)).expect("lower to Typed Core IR");

  let tmp = tempfile::tempdir().expect("tempdir");
  emit_typed_js_to_dir(&ir, "demo.driver", "main!", tmp.path(), &TypedJsEmitOptions::default()).expect("emit cross-ns $cow dir");

  let helper_mjs = std::fs::read_to_string(tmp.path().join("demo.helper.mjs")).expect("read demo.helper.mjs");
  let driver_mjs = std::fs::read_to_string(tmp.path().join("demo.driver.mjs")).expect("read demo.driver.mjs");

  assert!(
    helper_mjs.contains("export function step_helper$cow("),
    "expected exported $cow companion in demo.helper.mjs:\n{helper_mjs}"
  );
  assert!(
    !helper_mjs.contains("uncalled_helper$cow("),
    "uncalled root must not emit $cow companion:\n{helper_mjs}"
  );
  assert!(
    driver_mjs.contains("step_helper$cow as demo$dothelper__step_helper$cow") && driver_mjs.contains("from \"./demo.helper.mjs\""),
    "expected cross-module $cow import in demo.driver.mjs:\n{driver_mjs}"
  );
  assert!(
    driver_mjs.contains("demo$dothelper__step_helper$cow(") && driver_mjs.contains("$cowState.own"),
    "expected cross-module $cow call and $cowState.own handoff in demo.driver.mjs:\n{driver_mjs}"
  );

  if Command::new("node").arg("--version").output().is_ok_and(|o| o.status.success()) {
    let driver_script = tmp.path().join("verify_cow.mjs");
    std::fs::write(
      &driver_script,
      r#"import { outer_driver, main$bang } from "./demo.driver.mjs";
const base = [10, 20, 30];
const zeroIter = outer_driver(base, 3, 0);
const threeRounds = outer_driver(base, 3, 3);
console.log(JSON.stringify({
  baseUntouched: base,
  zeroIter,
  threeRounds,
  mainSum: main$bang(),
}));
"#,
    )
    .expect("write verify_cow.mjs");
    let out = Command::new("node").arg(&driver_script).output().expect("run node verify_cow.mjs");
    assert!(
      out.status.success(),
      "node verify_cow.mjs failed:\nstdout:\n{}\nstderr:\n{}",
      String::from_utf8_lossy(&out.stdout),
      String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
      String::from_utf8_lossy(&out.stdout).trim(),
      r#"{"baseUntouched":[10,20,30],"zeroIter":[10,20,30],"threeRounds":[13,23,33],"mainSum":79}"#
    );
  }
}

#[test]
fn unboxed_typed_array_supports_get_or_method_and_core_list_get_or() {
  let _guard = program::lock_program_test_state();
  let snap = r#"{} (:package |demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.ub_get_or/main!) (:mode :js) (:reload-fn 'demo.ub_get_or/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'demo.ub_get_or $ %{} 'FileEntry
      :defs $ {}
        'sieve-get-or $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn sieve-get-or (n)
            let
                init-flags $ loop
                    i 0
                    acc $ []
                  if (> i n) acc $ recur (+ i 1) (.append acc (>= i 2))
                final-flags $ loop
                    p 2
                    flags init-flags
                  if (> (* p p) n) flags
                    if (.get-or flags p false)
                      let
                          next-flags $ loop
                              j (* p p)
                              f flags
                            if (> j n) f $ recur (+ j p)
                              if (.get-or f j false) (.assoc f j false) f
                        recur (+ p 1) next-flags
                      recur (+ p 1) flags
              loop
                  i 2
                  cnt 0
                if (> i n) cnt $ recur (+ i 1)
                  if (.get-or final-flags i false) (+ cnt 1) cnt
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'sum-f64-get-or $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn sum-f64-get-or (n)
            let
                arr $ loop
                    i 0
                    acc $ []
                  if (>= i n) acc $ recur (+ i 1) (.append acc (+ i 1))
                updated $ loop
                    i 0
                    a arr
                  if (>= i n) a
                    recur (+ i 1) (.assoc a i (+ (.get-or a i 0) (.get-or a (+ i 1) 10)))
              loop
                  i 0
                  total 0
                if (>= i n) total
                  recur (+ i 1) (+ total (.get-or updated i 0))
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            + (sieve-get-or 30) (sum-f64-get-or 4)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.ub_get_or
"#;

  let prog = compile_and_lower_snapshot(snap, "demo.ub_get_or", &["sieve-get-or", "sum-f64-get-or", "main!"]);
  let js = emit_typed_program_to_js(&prog).expect("emit js");

  let sieve_js = extract_js_function_block(&js, "export function sieve_get_or(");
  assert!(
    sieve_js.contains("new Uint8Array("),
    "expected `.get-or` on List Bool to stay unboxed on Uint8Array:\n{sieve_js}"
  );
  assert!(
    !sieve_js.contains("$listGetOr("),
    "unboxed Uint8Array `.get-or` must not fall back to $listGetOr:\n{sieve_js}"
  );
  assert!(
    sieve_js.contains("!== 0"),
    "unboxed BoolU8 `.get-or` must decode byte to JS boolean:\n{sieve_js}"
  );

  let sum_js = extract_js_function_block(&js, "export function sum_f64_get_or(");
  assert!(
    sum_js.contains("new Float64Array("),
    "expected `.get-or` on List Number to stay unboxed on Float64Array:\n{sum_js}"
  );
  assert!(
    !sum_js.contains("$listGetOr("),
    "unboxed Float64Array `.get-or` with complex index must not fall back to $listGetOr:\n{sum_js}"
  );

  // Also verify direct `CallDirect("calcit.core", "list:get-or")` (pre-desugar form) stays unboxed.
  let list_num_ty = Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Number)));
  let num_ty = Arc::new(CalcitTypeAnnotation::Number);
  let bool_ty = Arc::new(CalcitTypeAnnotation::Bool);
  let i_param = TypedParam {
    sym: Arc::from("i"),
    idx: 0,
    ty: num_ty.clone(),
  };
  let acc_param = TypedParam {
    sym: Arc::from("acc"),
    idx: 1,
    ty: list_num_ty.clone(),
  };
  let arr_binding = TypedParam {
    sym: Arc::from("arr"),
    idx: 2,
    ty: list_num_ty.clone(),
  };
  let builder_loop = TypedExpr::new(
    list_num_ty.clone(),
    TypedExprKind::CallDynamic {
      callee: Box::new(TypedExpr::new(
        Arc::new(CalcitTypeAnnotation::Dynamic),
        TypedExprKind::Lambda(TypedFn {
          params: vec![i_param, acc_param],
          rest_param: None,
          return_ty: list_num_ty.clone(),
          is_async: false,
          export_kind: TypedExportKind::Normal,
          body: vec![TypedExpr::new(
            list_num_ty.clone(),
            TypedExprKind::If {
              cond: Box::new(TypedExpr::new(
                bool_ty,
                TypedExprKind::CallProc {
                  proc: CalcitProc::NativeGreaterThan,
                  args: vec![
                    TypedExpr::new(
                      num_ty.clone(),
                      TypedExprKind::Local {
                        sym: Arc::from("i"),
                        idx: 0,
                      },
                    ),
                    TypedExpr::new(num_ty.clone(), TypedExprKind::Literal(TypedLiteral::Number(3.0))),
                  ],
                },
              )),
              then_branch: Box::new(TypedExpr::new(
                list_num_ty.clone(),
                TypedExprKind::Local {
                  sym: Arc::from("acc"),
                  idx: 1,
                },
              )),
              else_branch: Box::new(TypedExpr::new(
                list_num_ty.clone(),
                TypedExprKind::Recur(vec![
                  TypedExpr::new(
                    num_ty.clone(),
                    TypedExprKind::CallProc {
                      proc: CalcitProc::NativeAdd,
                      args: vec![
                        TypedExpr::new(
                          num_ty.clone(),
                          TypedExprKind::Local {
                            sym: Arc::from("i"),
                            idx: 0,
                          },
                        ),
                        TypedExpr::new(num_ty.clone(), TypedExprKind::Literal(TypedLiteral::Number(1.0))),
                      ],
                    },
                  ),
                  TypedExpr::new(
                    list_num_ty.clone(),
                    TypedExprKind::CallProc {
                      proc: CalcitProc::NativeListAppend,
                      args: vec![
                        TypedExpr::new(
                          list_num_ty.clone(),
                          TypedExprKind::Local {
                            sym: Arc::from("acc"),
                            idx: 1,
                          },
                        ),
                        TypedExpr::new(
                          num_ty.clone(),
                          TypedExprKind::Local {
                            sym: Arc::from("i"),
                            idx: 0,
                          },
                        ),
                      ],
                    },
                  ),
                ]),
              )),
            },
          )],
        }),
      )),
      args: vec![
        TypedExpr::new(num_ty.clone(), TypedExprKind::Literal(TypedLiteral::Number(0.0))),
        TypedExpr::new(
          list_num_ty.clone(),
          TypedExprKind::ListLiteral {
            elements: vec![],
            elem_ty: num_ty.clone(),
          },
        ),
      ],
    },
  );
  let direct_get_or = TypedExpr::new(
    num_ty.clone(),
    TypedExprKind::CallDirect {
      callee_ns: Arc::from(CORE_NS),
      callee_def: Arc::from("list:get-or"),
      args: vec![
        TypedExpr::new(
          list_num_ty,
          TypedExprKind::Local {
            sym: Arc::from("arr"),
            idx: 2,
          },
        ),
        TypedExpr::new(num_ty.clone(), TypedExprKind::Literal(TypedLiteral::Number(2.0))),
        TypedExpr::new(num_ty.clone(), TypedExprKind::Literal(TypedLiteral::Number(-1.0))),
      ],
    },
  );
  let mut direct_defs = BTreeMap::new();
  direct_defs.insert(
    Arc::from("read-direct"),
    TypedDef {
      ns: Arc::from("demo.direct_get_or"),
      name: Arc::from("read-direct"),
      schema: Arc::new(CalcitTypeAnnotation::Dynamic),
      kind: TypedDefKind::Function(TypedFn {
        params: vec![],
        rest_param: None,
        return_ty: num_ty.clone(),
        is_async: false,
        export_kind: TypedExportKind::Normal,
        body: vec![TypedExpr::new(
          num_ty,
          TypedExprKind::Let {
            binding: arr_binding,
            init: Box::new(builder_loop),
            body: vec![direct_get_or],
          },
        )],
      }),
      effects: TypedEffects::default(),
    },
  );
  let mut direct_modules = BTreeMap::new();
  direct_modules.insert(
    Arc::from("demo.direct_get_or"),
    TypedModule {
      namespace: Arc::from("demo.direct_get_or"),
      defs: direct_defs,
    },
  );
  let direct_prog = TypedProgram {
    modules: direct_modules,
    external_schemas: BTreeMap::new(),
  };
  let direct_js = emit_typed_program_to_js_with_options(
    &direct_prog,
    &TypedJsEmitOptions {
      strict_audit: false,
      include_runtime_preamble: false,
      ..TypedJsEmitOptions::default()
    },
  )
  .expect("emit direct list:get-or JS");
  assert!(
    direct_js.contains("new Float64Array(") && !direct_js.contains("$listGetOr("),
    "expected CallDirect(calcit.core/list:get-or) to stay unboxed on Float64Array:\n{direct_js}"
  );

  // Runtime parity check:
  // sieve-get-or(30) = 10 primes (2,3,5,7,11,13,17,19,23,29)
  // sum-f64-get-or(4): arr=[1,2,3,4] -> [1+2, 2+3, 3+4, 4+10] = [3,5,7,14] -> sum=29
  // total = 39
  let driver = r#"
console.log(JSON.stringify({
  sieve30: sieve_get_or(30),
  sum4: sum_f64_get_or(4),
  main: main$bang(),
}));
"#;
  if let Some(stdout) = run_in_node(&js, driver) {
    assert_eq!(stdout, r#"{"sieve30":10,"sum4":29,"main":39}"#);
  }
}

#[test]
fn emit_typed_js_to_dir_side_effects_safety_and_defimpl_dependency_order() {
  let _guard = program::lock_program_test_state();
  // `demo.a_ext` sorts alphabetically BEFORE `demo.z_base`, but depends on `demo.z_base/Item`.
  // `index.mjs` must emit `import "./demo.z_base.mjs";` before `import "./demo.a_ext.mjs";`,
  // and `emit_typed_js_to_dir` must write a `package.json` with `"sideEffects": true` so
  // bundlers with an ancestor `"sideEffects": false` never tree-shake `defimpl` registrations.
  let snapshot_text = r#"{} (:package |demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.app/main!) (:mode :js) (:reload-fn 'demo.app/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'demo.z_base $ %{} 'FileEntry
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
              str "|item:" (:label self)
          :examples $ []
          :schema nil
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.z_base
    'demo.a_ext $ %{} 'FileEntry
      :defs $ {}
        'Tagged $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait Tagged
            .tag-text $ Fn Self (-> String)
          :examples $ []
          :schema nil
        'Wrapper $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Wrapper (:item Item) (:impls Tagged)
          :examples $ []
          :schema nil
        'Wrapper:Tagged $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl Wrapper Tagged
            .tag-text $ fn (self)
              fn-type $ Fn Wrapper (-> String)
              str "|tag:" (:label (:item self))
          :examples $ []
          :schema nil
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.a_ext
          :require
            demo.z_base :refer $ Item
    'demo.app $ %{} 'FileEntry
      :defs $ {}
        'render-dyn $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn render-dyn (d t)
            str (.describe d) |; (.tag-text t)
          :examples $ []
          :schema $ quote $ Fn (Dyn Describable) (Dyn Tagged) (-> String)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                it $ Item :label |ok
                w $ Wrapper :item it
              render-dyn (dyn:box it Describable) (dyn:box w Tagged)
          :examples $ []
          :schema $ quote $ Fn (-> String)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.app
          :require
            demo.z_base :refer $ Item Describable
            demo.a_ext :refer $ Wrapper Tagged
"#;

  let edn = cirru_edn::parse(snapshot_text).expect("parse snapshot");
  let mut snap = calcit_core::snapshot::load_snapshot_data(&edn, "calcit.cirru").expect("load snapshot");
  let core = calcit_core::load_core_snapshot().expect("load core snapshot");
  for (core_ns, file) in core.files {
    snap.files.entry(core_ns).or_insert(file);
  }
  let project_ns: HashSet<String> = HashSet::from(["demo.z_base".to_owned(), "demo.a_ext".to_owned(), "demo.app".to_owned()]);
  preprocess::set_project_namespaces(&project_ns);
  {
    let mut data = program::PROGRAM_CODE_DATA.write().expect("write program data");
    *data = program::extract_program_data(&snap).expect("extract program data");
  }
  let warnings = RefCell::new(vec![]);
  preprocess::ensure_ns_def_compiled(
    CORE_NS,
    calcit_core::calcit::BUILTIN_IMPLS_ENTRY,
    &warnings,
    &CallStackList::default(),
  )
  .expect("bootstrap core impls");
  for (ns, def) in [
    ("demo.z_base", "Describable"),
    ("demo.z_base", "Item"),
    ("demo.z_base", "Item:Describable"),
    ("demo.a_ext", "Tagged"),
    ("demo.a_ext", "Wrapper"),
    ("demo.a_ext", "Wrapper:Tagged"),
    ("demo.app", "render-dyn"),
    ("demo.app", "main!"),
  ] {
    preprocess::ensure_ns_def_compiled(ns, def, &warnings, &CallStackList::default())
      .unwrap_or_else(|e| panic!("preprocess {ns}/{def} failed: {e}"));
  }
  let compiled = program::clone_compiled_program_snapshot().expect("clone compiled");
  let ir = lower_compiled_program(&compiled, Some(&project_ns)).expect("lower to Typed Core IR");

  let tmp = tempfile::tempdir().expect("tempdir");
  emit_typed_js_to_dir(&ir, "demo.app", "main!", tmp.path(), &TypedJsEmitOptions::default()).expect("emit cross-module defimpl dir");

  let pkg_json = std::fs::read_to_string(tmp.path().join("package.json")).expect("read js-out package.json");
  assert!(
    pkg_json.contains("\"sideEffects\": true") && pkg_json.contains("\"type\": \"module\""),
    "expected js-out package.json with sideEffects: true and type: module, got:\n{pkg_json}"
  );

  let index_mjs = std::fs::read_to_string(tmp.path().join("index.mjs")).expect("read index.mjs");
  let base_pos = index_mjs
    .find("import \"./demo.z_base.mjs\";")
    .unwrap_or_else(|| panic!("expected bare side-effect import for demo.z_base in index.mjs:\n{index_mjs}"));
  let ext_pos = index_mjs
    .find("import \"./demo.a_ext.mjs\";")
    .unwrap_or_else(|| panic!("expected bare side-effect import for demo.a_ext in index.mjs:\n{index_mjs}"));
  assert!(
    base_pos < ext_pos,
    "expected demo.z_base side-effect import before dependent demo.a_ext:\n{index_mjs}"
  );

  if Command::new("node").arg("--version").output().is_ok_and(|o| o.status.success()) {
    let out = Command::new("node")
      .arg(tmp.path().join("index.mjs"))
      .output()
      .expect("run node index.mjs");
    assert!(
      out.status.success(),
      "node index.mjs failed:\nstdout:\n{}\nstderr:\n{}",
      String::from_utf8_lossy(&out.stdout),
      String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "item:ok;tag:ok");
  }

  // Verify a pre-existing user `package.json` is never overwritten.
  let user_dir = tempfile::tempdir().expect("user tempdir");
  let custom_pkg = "{\"name\":\"custom-user-pkg\",\"sideEffects\":[\"*.mjs\"]}\n";
  std::fs::write(user_dir.path().join("package.json"), custom_pkg).expect("write user package.json");
  emit_typed_js_to_dir(&ir, "demo.app", "main!", user_dir.path(), &TypedJsEmitOptions::default())
    .expect("emit into dir with user package.json");
  let after_pkg = std::fs::read_to_string(user_dir.path().join("package.json")).expect("read user package.json");
  assert_eq!(after_pkg, custom_pkg, "must not overwrite user-provided package.json");
}
