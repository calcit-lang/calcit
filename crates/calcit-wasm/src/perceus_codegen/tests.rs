use super::*;
use calcit_core::call_stack::CallStackList;
use calcit_core::perceus_rc::{lower_perceus_program, verify_perceus_program};
use calcit_core::program;
use calcit_core::runner::preprocess;
use calcit_core::typed_ir::lower_compiled_program;
use wasmtime::{Engine, Instance, Module as WasmModule, Store};

struct RunMetrics {
  result: f64,
  live_allocs: i32,
  total_allocs: i32,
  reuse_hits: i32,
  initial_heap_ptr: i32,
  heap_ptr: i32,
}

fn compile_snapshot_to_perceus(snapshot_text: &str, ns: &str, defs: &[&str]) -> PerceusProgram {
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
  let typed = lower_compiled_program(&compiled, Some(&project_ns)).expect("lower to Typed Core IR");
  let perceus = lower_perceus_program(&typed);
  verify_perceus_program(&perceus).expect("Perceus IR verification must succeed");
  perceus
}

fn compile_snapshot_to_full_perceus_wasm(snapshot_text: &str, ns: &str, defs: &[&str]) -> Vec<u8> {
  let _guard = program::lock_program_test_state();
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
  let typed = lower_compiled_program(&compiled, Some(&project_ns)).expect("lower to Typed Core IR");
  emit_perceus_wasm_module(
    &typed,
    &PerceusWasmOptions {
      entry: Some((ns.to_owned(), "main!".to_owned())),
      ..Default::default()
    },
  )
  .expect("emit full perceus wasm module")
}

fn run_wasm_main_f64(wasm_bytes: &[u8]) -> RunMetrics {
  let engine = Engine::default();
  let module = WasmModule::new(&engine, wasm_bytes).expect("compile wasm module in wasmtime");
  let mut store = Store::new(&engine, ());
  let instance = Instance::new(&mut store, &module, &[]).expect("instantiate wasm module");

  let initial_heap_ptr = instance
    .get_typed_func::<(), i32>(&mut store, "__perceus_heap_ptr")
    .expect("get __perceus_heap_ptr")
    .call(&mut store, ())
    .expect("call __perceus_heap_ptr");

  let main_fn = instance
    .get_typed_func::<(), f64>(&mut store, "main")
    .expect("get exported main () -> f64");
  let result = main_fn.call(&mut store, ()).expect("execute main");

  let live_allocs = instance
    .get_typed_func::<(), i32>(&mut store, "__perceus_live_allocs")
    .expect("get __perceus_live_allocs")
    .call(&mut store, ())
    .expect("call __perceus_live_allocs");
  let total_allocs = instance
    .get_typed_func::<(), i32>(&mut store, "__perceus_total_allocs")
    .expect("get __perceus_total_allocs")
    .call(&mut store, ())
    .expect("call __perceus_total_allocs");
  let reuse_hits = instance
    .get_typed_func::<(), i32>(&mut store, "__perceus_reuse_hits")
    .expect("get __perceus_reuse_hits")
    .call(&mut store, ())
    .expect("call __perceus_reuse_hits");
  let heap_ptr = instance
    .get_typed_func::<(), i32>(&mut store, "__perceus_heap_ptr")
    .expect("get __perceus_heap_ptr")
    .call(&mut store, ())
    .expect("call __perceus_heap_ptr");

  RunMetrics {
    result,
    live_allocs,
    total_allocs,
    reuse_hits,
    initial_heap_ptr,
    heap_ptr,
  }
}

#[test]
fn scalar_arithmetic_and_recur_loop_zero_allocs() {
  let _guard = program::lock_program_test_state();
  let snapshot = r#"{} (:package |wasm-perceus-scalar)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.scalar/main!) (:mode :native) (:reload-fn 'demo.scalar/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.scalar
    %{} 'FileEntry
      :defs $ {}
        'sum-to $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn sum-to (n acc)
            if (&<= n 0) acc
              recur (&- n 1) (&+ acc n)
          :examples $ []
          :schema $ quote $ Fn Number Number (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            sum-to 1000 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.scalar
"#;
  let perceus = compile_snapshot_to_perceus(snapshot, "demo.scalar", &["sum-to", "main!"]);
  let wasm = emit_perceus_program_to_wasm(
    &perceus,
    &PerceusWasmOptions {
      entry: Some(("demo.scalar".to_owned(), "main!".to_owned())),
      ..Default::default()
    },
  )
  .expect("emit scalar wasm");

  let metrics = run_wasm_main_f64(&wasm);
  assert_eq!(metrics.result, 500_500.0);
  assert_eq!(metrics.total_allocs, 0);
  assert_eq!(metrics.live_allocs, 0);
  assert_eq!(metrics.reuse_hits, 0);
}

#[test]
fn struct_update_recur_loop_100k_proves_o1_inplace_reuse_and_zero_leaks() {
  let _guard = program::lock_program_test_state();
  let snapshot = r#"{} (:package |wasm-perceus-struct-loop)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.loop/main!) (:mode :native) (:reload-fn 'demo.loop/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.loop
    %{} 'FileEntry
      :defs $ {}
        'Point $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Point (:x Number) (:y Number)
          :examples $ []
          :schema nil
        'step-point $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn step-point (n p)
            if (&<= n 0) p
              recur (&- n 1) (&struct:assoc p :x (&+ (:x p) 1))
          :examples $ []
          :schema $ quote $ Fn Number Point (-> Point)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                p $ Point :x 0 :y 1
                final-p $ step-point 100000 p
              :x final-p
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.loop
"#;
  let perceus = compile_snapshot_to_perceus(snapshot, "demo.loop", &["Point", "step-point", "main!"]);
  let wasm = emit_perceus_program_to_wasm(
    &perceus,
    &PerceusWasmOptions {
      entry: Some(("demo.loop".to_owned(), "main!".to_owned())),
      ..Default::default()
    },
  )
  .expect("emit struct loop wasm");

  let metrics = run_wasm_main_f64(&wasm);
  assert_eq!(metrics.result, 100_000.0);
  assert!(
    metrics.reuse_hits >= 99_999,
    "expected >= 99999 in-place reuse hits, got {}",
    metrics.reuse_hits
  );
  assert!(
    metrics.total_allocs <= 2,
    "expected O(1) total allocations (<= 2), got {}",
    metrics.total_allocs
  );
  assert_eq!(metrics.live_allocs, 0, "expected zero leaked allocations after drop");
}

#[test]
fn shared_aliased_struct_update_allocates_fresh_copy_and_drops_cleanly() {
  let _guard = program::lock_program_test_state();
  let snapshot = r#"{} (:package |wasm-perceus-shared)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.shared/main!) (:mode :native) (:reload-fn 'demo.shared/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.shared
    %{} 'FileEntry
      :defs $ {}
        'Point $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Point (:x Number) (:y Number)
          :examples $ []
          :schema nil
        'bump-x $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn bump-x (p dx)
            &struct:assoc p :x (&+ (:x p) dx)
          :examples $ []
          :schema $ quote $ Fn Point Number (-> Point)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                p1 $ Point :x 10 :y 5
                p2 $ bump-x p1 32
                p3 $ &struct:assoc p1 :y 100
              &+ (&+ (:x p1) (:x p2)) (&+ (:y p1) (:y p3))
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.shared
"#;
  let perceus = compile_snapshot_to_perceus(snapshot, "demo.shared", &["Point", "bump-x", "main!"]);
  let wasm = emit_perceus_program_to_wasm(
    &perceus,
    &PerceusWasmOptions {
      entry: Some(("demo.shared".to_owned(), "main!".to_owned())),
      ..Default::default()
    },
  )
  .expect("emit shared struct wasm");

  let metrics = run_wasm_main_f64(&wasm);
  // p1 = (10, 5), p2 = (42, 5), p3 = (10, 100) => (10 + 42) + (5 + 100) = 157
  assert_eq!(metrics.result, 157.0);
  assert_eq!(metrics.total_allocs, 3, "p1, p2 (rc>1 copy in bump-x), and p3 must each allocate");
  assert_eq!(metrics.reuse_hits, 0, "aliased p1 must never be mutated in place");
  assert_eq!(metrics.live_allocs, 0, "all three structs must be freed with zero leaks");
}

#[test]
fn nominal_enum_match_destructuring_and_last_use_reuse_zero_leaks() {
  let _guard = program::lock_program_test_state();
  let snapshot = r#"{} (:package |wasm-perceus-enum)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.enum/main!) (:mode :native) (:reload-fn 'demo.enum/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.enum
    %{} 'FileEntry
      :defs $ {}
        'Shape $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum Shape (:circle Number) (:rect Number Number)
          :examples $ []
          :schema nil
        'evolve $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn evolve (n s)
            if (&<= n 0) s
              let
                  next-s $ match s
                    (:circle r) (Shape :rect r (&+ r 1))
                    (:rect w h) (Shape :circle (&+ w h))
                recur (&- n 1) next-s
          :examples $ []
          :schema $ quote $ Fn Number Shape (-> Shape)
        'area-score $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn area-score (s)
            match s
              (:circle r) (&* r 10)
              (:rect w h) (&+ w h)
          :examples $ []
          :schema $ quote $ Fn Shape (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                s0 $ Shape :circle 1
                s1 $ evolve 10 s0
              area-score s1
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.enum
"#;
  let perceus = compile_snapshot_to_perceus(snapshot, "demo.enum", &["Shape", "evolve", "area-score", "main!"]);
  let wasm = emit_perceus_program_to_wasm(
    &perceus,
    &PerceusWasmOptions {
      entry: Some(("demo.enum".to_owned(), "main!".to_owned())),
      ..Default::default()
    },
  )
  .expect("emit enum wasm");

  let metrics = run_wasm_main_f64(&wasm);
  // Trace:
  // n=10: circle(1) -> rect(1, 2)
  // n=9:  rect(1, 2) -> circle(3)
  // n=8:  circle(3) -> rect(3, 4)
  // n=7:  rect(3, 4) -> circle(7)
  // n=6:  circle(7) -> rect(7, 8)
  // n=5:  rect(7, 8) -> circle(15)
  // n=4:  circle(15) -> rect(15, 16)
  // n=3:  rect(15, 16) -> circle(31)
  // n=2:  circle(31) -> rect(31, 32)
  // n=1:  rect(31, 32) -> circle(63)
  // area-score(circle(63)) = 630
  assert_eq!(metrics.result, 630.0);
  assert_eq!(metrics.total_allocs, 1, "single Shape cell reused across all 10 enum transitions");
  assert_eq!(
    metrics.reuse_hits, 10,
    "every match-arm enum reconstruction should hit in-place reuse"
  );
  assert_eq!(metrics.live_allocs, 0, "expected zero leaked enum allocations");
}

#[test]
fn nested_heap_struct_recursive_drop_and_freelist_reclamation() {
  let _guard = program::lock_program_test_state();
  let snapshot = r#"{} (:package |wasm-perceus-nested)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.nested/main!) (:mode :native) (:reload-fn 'demo.nested/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.nested
    %{} 'FileEntry
      :defs $ {}
        'Point $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Point (:x Number) (:y Number)
          :examples $ []
          :schema nil
        'Segment $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Segment (:a Point) (:b Point)
          :examples $ []
          :schema nil
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                p1 $ Point :x 2 :y 3
                p2 $ Point :x 10 :y 20
                seg $ Segment :a p1 :b p2
                seg2 $ &struct:assoc seg :a (Point :x 5 :y 6)
              &+ (:x (:a seg2)) (:y (:b seg2))
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.nested
"#;
  let perceus = compile_snapshot_to_perceus(snapshot, "demo.nested", &["Point", "Segment", "main!"]);
  let wasm = emit_perceus_program_to_wasm(
    &perceus,
    &PerceusWasmOptions {
      entry: Some(("demo.nested".to_owned(), "main!".to_owned())),
      ..Default::default()
    },
  )
  .expect("emit nested struct wasm");

  let metrics = run_wasm_main_f64(&wasm);
  // seg2.a.x (5) + seg2.b.y (20) = 25
  assert_eq!(metrics.result, 25.0);
  assert_eq!(metrics.reuse_hits, 1, "seg should be reused in place while dropping old child p1");
  assert_eq!(metrics.live_allocs, 0, "recursive drop must reclaim Segment and both child Points");
}

#[test]
fn unsupported_expr_returns_structured_error() {
  let _guard = program::lock_program_test_state();
  let snapshot = r#"{} (:package |wasm-perceus-unsupported)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.unsup/main!) (:mode :native) (:reload-fn 'demo.unsup/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.unsup
    %{} 'FileEntry
      :defs $ {}
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            if (&= (&get-os) :macos) 1 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.unsup
"#;
  let perceus = compile_snapshot_to_perceus(snapshot, "demo.unsup", &["main!"]);
  let err =
    emit_perceus_program_to_wasm(&perceus, &PerceusWasmOptions::default()).expect_err("expected structured error for unsupported proc");
  assert!(
    err.context.contains("demo.unsup/main!"),
    "error context should name the failing function: {err}"
  );
}

#[test]
fn freelist_reclamation_keeps_heap_ptr_bounded_over_10k_fresh_allocs() {
  let _guard = program::lock_program_test_state();
  let snapshot = r#"{} (:package |wasm-perceus-freelist)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.freelist/main!) (:mode :native) (:reload-fn 'demo.freelist/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.freelist
    %{} 'FileEntry
      :defs $ {}
        'Point $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Point (:x Number) (:y Number)
          :examples $ []
          :schema nil
        'alloc-and-sum $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn alloc-and-sum (n acc)
            if (&<= n 0) acc
              let
                  p $ Point :x n :y 1
                recur (&- n 1) (&+ acc (:x p))
          :examples $ []
          :schema $ quote $ Fn Number Number (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            alloc-and-sum 10000 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.freelist
"#;
  let perceus = compile_snapshot_to_perceus(snapshot, "demo.freelist", &["Point", "alloc-and-sum", "main!"]);
  let wasm = emit_perceus_program_to_wasm(
    &perceus,
    &PerceusWasmOptions {
      entry: Some(("demo.freelist".to_owned(), "main!".to_owned())),
      ..Default::default()
    },
  )
  .expect("emit freelist wasm");

  let metrics = run_wasm_main_f64(&wasm);
  assert_eq!(metrics.result, 50_005_000.0);
  assert_eq!(metrics.total_allocs, 10_000);
  assert_eq!(metrics.live_allocs, 0);
  // Only a single 24-byte cell should ever be bump-allocated; the other 9,999
  // allocations recycle that exact cell via the size-class free list!
  assert_eq!(
    metrics.heap_ptr,
    metrics.initial_heap_ptr + 24,
    "free-list recycling must keep bump heap_ptr at exactly 1 cell (24 bytes)"
  );
}

#[test]
fn enum_with_heap_payload_drops_children_on_reuse_and_final_drop() {
  let _guard = program::lock_program_test_state();
  let snapshot = r#"{} (:package |wasm-perceus-enum-heap)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.enumheap/main!) (:mode :native) (:reload-fn 'demo.enumheap/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.enumheap
    %{} 'FileEntry
      :defs $ {}
        'Point $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Point (:x Number) (:y Number)
          :examples $ []
          :schema nil
        'MaybePoint $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum MaybePoint (:none) (:some Point)
          :examples $ []
          :schema nil
        'replace-point $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn replace-point (m)
            match m
              (:some p) (MaybePoint :some (Point :x (&+ (:x p) 10) :y (:y p)))
              (:none) (MaybePoint :none)
          :examples $ []
          :schema $ quote $ Fn MaybePoint (-> MaybePoint)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                m1 $ MaybePoint :some (Point :x 5 :y 7)
                m2 $ replace-point m1
              match m2
                (:some p) (&+ (:x p) (:y p))
                (:none) 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.enumheap
"#;
  let perceus = compile_snapshot_to_perceus(snapshot, "demo.enumheap", &["Point", "MaybePoint", "replace-point", "main!"]);
  let wasm = emit_perceus_program_to_wasm(
    &perceus,
    &PerceusWasmOptions {
      entry: Some(("demo.enumheap".to_owned(), "main!".to_owned())),
      ..Default::default()
    },
  )
  .expect("emit enum heap payload wasm");

  let metrics = run_wasm_main_f64(&wasm);
  // (5 + 10) + 7 = 22
  assert_eq!(metrics.result, 22.0);
  assert_eq!(metrics.reuse_hits, 1, "MaybePoint cell should be reused in place");
  assert_eq!(
    metrics.live_allocs, 0,
    "both Point payloads and MaybePoint must be freed with zero leaks"
  );
}

#[test]
fn utf8_string_concat_equals_count_empty_and_freelist_loop_zero_leaks() {
  let _guard = program::lock_program_test_state();
  let snapshot = r#"{} (:package |wasm-perceus-strings)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.str/main!) (:mode :native) (:reload-fn 'demo.str/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.str
    %{} 'FileEntry
      :defs $ {}
        'concat-check-loop $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn concat-check-loop (n hits)
            if (&<= n 0) hits
              let
                  s1 $ &str:concat |item- |ok
                  s2 $ &str:concat |item $ &str:concat |- |ok
                  matched $ if (= s1 s2) 1 0
                recur (&- n 1) (&+ hits matched)
          :examples $ []
          :schema $ quote $ Fn Number Number (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                loop-hits $ concat-check-loop 2000 0
                unicode $ &str:concat "|A😀" "|𠮷"
                u-chars $ count unicode
                empty-ok $ if (empty? |) 10 0
                non-empty-ok $ if (empty? |x) 0 20
              &+ loop-hits (&+ u-chars (&+ empty-ok non-empty-ok))
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.str
"#;
  let perceus = compile_snapshot_to_perceus(snapshot, "demo.str", &["concat-check-loop", "main!"]);
  let wasm = emit_perceus_program_to_wasm(
    &perceus,
    &PerceusWasmOptions {
      entry: Some(("demo.str".to_owned(), "main!".to_owned())),
      ..Default::default()
    },
  )
  .expect("emit string Perceus wasm");

  let metrics = run_wasm_main_f64(&wasm);
  // 2000 loop matches + 3 Unicode scalar chars ("A😀𠮷") + 10 + 20 = 2033
  assert_eq!(metrics.result, 2033.0);
  // Static string literals live in rodata (0 heap allocations); only dynamic `&str:concat`
  // results allocate (3 per iteration * 2000 + 1 for `"A😀" + "𠮷"` = 6001).
  assert_eq!(
    metrics.total_allocs, 6_001,
    "static string literals must not heap-allocate; only dynamic concat results allocate"
  );
  assert!(
    metrics.heap_ptr < metrics.initial_heap_ptr + 512,
    "free-list recycling must keep string bump heap_ptr bounded (< {} bytes), got {}",
    metrics.initial_heap_ptr + 512,
    metrics.heap_ptr
  );
  assert_eq!(metrics.live_allocs, 0, "all dynamic and literal strings must be freed");
}

#[test]
fn list_of_points_and_strings_count_nth_option_and_recursive_drop_zero_leaks() {
  let _guard = program::lock_program_test_state();
  let snapshot = r#"{} (:package |wasm-perceus-lists)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.list/main!) (:mode :native) (:reload-fn 'demo.list/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.list
    %{} 'FileEntry
      :defs $ {}
        'Point $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Point (:x Number) (:y Number)
          :examples $ []
          :schema nil
        'score-point-opt $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn score-point-opt (opt)
            match opt
              (:some p) (&+ (:x p) (:y p))
              (:none) -1
          :examples $ []
          :schema $ quote $ Fn (Option Point) (-> Number)
        'score-str-opt $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn score-str-opt (opt)
            match opt
              (:some s) (if (= s "|β🚀") (count s) 0)
              (:none) 5
          :examples $ []
          :schema $ quote $ Fn (Option String) (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                pts $ [] (Point :x 3 :y 4) (Point :x 10 :y 20)
                words $ [] |alpha "|β🚀" |gamma
                empty-pts $ assert-type ([]) (List Point)
                c1 $ count pts
                c2 $ &list:count words
                e-score $ if (empty? empty-pts) (if (empty? words) 0 100) 0
                p-hit $ score-point-opt (nth pts 1)
                p-miss $ score-point-opt (nth pts 9)
                s-hit $ score-str-opt (nth words 1)
                s-miss $ score-str-opt (nth words 5)
                raw-p0 $ :x (&list:nth pts 0)
              &+ (&+ c1 c2) (&+ e-score (&+ (&+ p-hit p-miss) (&+ (&+ s-hit s-miss) raw-p0)))
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.list
"#;
  let perceus = compile_snapshot_to_perceus(snapshot, "demo.list", &["Point", "score-point-opt", "score-str-opt", "main!"]);
  let wasm = emit_perceus_program_to_wasm(
    &perceus,
    &PerceusWasmOptions {
      entry: Some(("demo.list".to_owned(), "main!".to_owned())),
      ..Default::default()
    },
  )
  .expect("emit list Perceus wasm");

  let metrics = run_wasm_main_f64(&wasm);
  // c1 (2) + c2 (3) + e-score (100) + p-hit (30) + p-miss (-1) + s-hit (2) + s-miss (5) + raw-p0 (3) = 144
  assert_eq!(metrics.result, 144.0);
  assert_eq!(
    metrics.live_allocs, 0,
    "List<Point>, List<String>, Option wrappers, and all nested heap children must drop to 0"
  );
}

#[test]
fn list_prepend_append_inplace_reuse_and_shared_aliasing_zero_leaks() {
  let _guard = program::lock_program_test_state();
  let snapshot = r#"{} (:package |wasm-perceus-list-reuse)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.listreuse/main!) (:mode :native) (:reload-fn 'demo.listreuse/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.listreuse
    %{} 'FileEntry
      :defs $ {}
        'Point $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Point (:x Number) (:y Number)
          :examples $ []
          :schema nil
        'build-words $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn build-words (n xs)
            if (&<= n 0) xs
              let
                  xs1 $ append xs (&str:concat |w |!)
                  xs2 $ prepend xs1 |head
                recur (&- n 1) xs2
          :examples $ []
          :schema $ quote $ Fn Number (List String) (-> (List String))
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                words $ build-words 20 ([] |seed)
                w-len $ count words
                base $ [] (Point :x 1 :y 2)
                left $ prepend base (Point :x 10 :y 20)
                right $ append base (Point :x 30 :y 40)
                shared-sum $ &+ (:x (&list:nth base 0)) (&+ (:x (&list:nth left 0)) (:x (&list:nth right 1)))
              &+ w-len shared-sum
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.listreuse
"#;
  let perceus = compile_snapshot_to_perceus(snapshot, "demo.listreuse", &["Point", "build-words", "main!"]);
  let wasm = emit_perceus_program_to_wasm(
    &perceus,
    &PerceusWasmOptions {
      entry: Some(("demo.listreuse".to_owned(), "main!".to_owned())),
      ..Default::default()
    },
  )
  .expect("emit list reuse Perceus wasm");

  let metrics = run_wasm_main_f64(&wasm);
  // w-len = 1 + 20 * 2 = 41; shared-sum = 1 + 10 + 30 = 41; total = 82
  assert_eq!(metrics.result, 82.0);
  assert!(
    metrics.reuse_hits >= 30,
    "uniquely owned List<String> growth should hit rc==1 in-place append/prepend reuse, got {}",
    metrics.reuse_hits
  );
  assert_eq!(
    metrics.live_allocs, 0,
    "all grown and shared List<String>/List<Point> buffers and elements must drop to 0"
  );
}

#[test]
fn result_and_option_let_question_pipelines_drop_ok_and_err_payloads_zero_leaks() {
  let _guard = program::lock_program_test_state();
  let snapshot = r#"{} (:package |wasm-perceus-result-pipeline)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.result/main!) (:mode :native) (:reload-fn 'demo.result/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.result
    %{} 'FileEntry
      :defs $ {}
        'Point $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Point (:x Number) (:y Number)
          :examples $ []
          :schema nil
        'parse-point $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn parse-point (v)
            if (&< v 0)
              Result :err |negative-coord
              Result :ok (Point :x v :y (&* v 2))
          :examples $ []
          :schema $ quote $ Fn Number (-> (Result Point String))
        'shift-checked $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn shift-checked (p limit)
            if (&> (:x p) limit)
              Result :err (&str:concat |exceeded- |limit)
              Result :ok (&struct:assoc p :x (&+ (:x p) 5))
          :examples $ []
          :schema $ quote $ Fn Point Number (-> (Result Point String))
        'run-pipeline $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn run-pipeline (v limit)
            let?
                p1 $ parse-point v
                p2 $ shift-checked p1 limit
              Result :ok (&struct:assoc p2 :y (&+ (:y p2) 1))
          :examples $ []
          :schema $ quote $ Fn Number Number (-> (Result Point String))
        'eval-result $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn eval-result (res)
            match res
              (:ok p) (&+ (:x p) (:y p))
              (:err msg)
                if (= msg |negative-coord) -10
                  if (= msg |exceeded-limit) (&- 0 (count msg)) -999
          :examples $ []
          :schema $ quote $ Fn (Result Point String) (-> Number)
        'opt-chain $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn opt-chain (flag)
            let-some?
                a $ if flag (Some 12) None
                label $ if flag (Some |ok!) None
              Some (&+ a (count label))
          :examples $ []
          :schema $ quote $ Fn Bool (-> (Option Number))
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                r-ok $ eval-result (run-pipeline 10 50)
                r-err1 $ eval-result (run-pipeline -4 50)
                r-err2 $ eval-result (run-pipeline 80 50)
                o1 $ match (opt-chain true)
                  (:some n) n
                  (:none) 0
                o2 $ match (opt-chain false)
                  (:some n) n
                  (:none) 7
              &+ (&+ r-ok (&+ r-err1 r-err2)) (&+ o1 o2)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.result
"#;
  let perceus = compile_snapshot_to_perceus(
    snapshot,
    "demo.result",
    &[
      "Point",
      "parse-point",
      "shift-checked",
      "run-pipeline",
      "eval-result",
      "opt-chain",
      "main!",
    ],
  );
  let wasm = emit_perceus_program_to_wasm(
    &perceus,
    &PerceusWasmOptions {
      entry: Some(("demo.result".to_owned(), "main!".to_owned())),
      ..Default::default()
    },
  )
  .expect("emit Result/Option pipeline Perceus wasm");

  let metrics = run_wasm_main_f64(&wasm);
  // r-ok: (10 + 5) + (20 + 1) = 36
  // r-err1: -10 ("negative-coord")
  // r-err2: -14 (-count("exceeded-limit"))
  // o1: 12 + 3 = 15
  // o2: 7
  // total = 36 - 10 - 14 + 15 + 7 = 34
  assert_eq!(metrics.result, 34.0);
  assert!(
    metrics.reuse_hits > 0,
    "expected in-place Struct/Enum cell reuse across Result/Point pipeline"
  );
  assert_eq!(
    metrics.live_allocs, 0,
    "both :ok Point payloads and :err String payloads must be dropped with zero leaks"
  );
}

#[test]
fn structural_equals_and_methods_on_nested_string_list_option_result_zero_leaks() {
  let _guard = program::lock_program_test_state();
  let snapshot = r#"{} (:package |wasm-perceus-methods-eq)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.methods/main!) (:mode :native) (:reload-fn 'demo.methods/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.methods
    %{} 'FileEntry
      :defs $ {}
        'User $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct User (:name String) (:score Number)
          :examples $ []
          :schema nil
        'fallible-user $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn fallible-user (ok?)
            if ok?
              Result :ok $ User :name (&str:concat |ada |-ok) :score 5
              Result :err (&str:concat |bad |-user)
          :examples $ []
          :schema $ quote $ Fn Bool (-> (Result User String))
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                u1 $ User :name (&str:concat |ada |-1) :score 10
                u2 $ &struct:assoc u1 :name (&str:concat |ada |-2)
                u-eq $ if (= u2 (User :name |ada-2 :score 10)) 1 0
                xs $ [] |a |b |c
                tail-xs $ rest xs
                tail-ok $ if (= tail-xs ([] |b |c)) 2 0
                first-ok $ if (= (.unwrap-or (&list:first tail-xs) |none) |b) 4 0
                last-ok $ if (= (.unwrap-or (&list:last tail-xs) |none) |c) 8 0
                opt-eq $ if (= (Some |hi) (Some (&str:concat |h |i))) 16 0
                opt-ne $ if (= (Some |hi) (assert-type None (Option String))) 0 32
                num-opt $ .unwrap (if false None (Some 64))
                str-opt-ok $ if (= (.unwrap (if false None (Some (&str:concat |z |!)))) |z!) 128 0
                dyn-xs $ if false ([]) ([] (&str:concat |a |1) (&str:concat |b |2))
                dyn-nth-ok $ if (= (.unwrap-or (nth dyn-xs 1) |none) |b2) 256 0
                dyn-rest-ok $ if (= (rest dyn-xs) ([] |b2)) 512 0
                res-err-eq $ if
                  =
                    let? ((u (fallible-user false))) (Result :ok u)
                    let? ((u (fallible-user false))) (Result :ok u)
                  , 1024 0
              &+
                &+ (&+ u-eq tail-ok) (&+ first-ok last-ok)
                &+
                  &+ (&+ opt-eq opt-ne) (&+ num-opt str-opt-ok)
                  &+ (&+ dyn-nth-ok dyn-rest-ok) res-err-eq
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.methods
"#;
  let perceus = compile_snapshot_to_perceus(snapshot, "demo.methods", &["User", "fallible-user", "main!"]);
  let wasm = emit_perceus_program_to_wasm(
    &perceus,
    &PerceusWasmOptions {
      entry: Some(("demo.methods".to_owned(), "main!".to_owned())),
      ..Default::default()
    },
  )
  .expect("emit structural equals & methods Perceus wasm");

  let metrics = run_wasm_main_f64(&wasm);
  // 1 + 2 + 4 + 8 + 16 + 32 + 64 + 128 + 256 + 512 + 1024 = 2047
  assert_eq!(metrics.result, 2047.0);
  assert!(metrics.reuse_hits >= 1, "expected User struct in-place reuse");
  assert_eq!(metrics.live_allocs, 0, "expected zero leaked heap allocations");
}

#[test]
fn capturing_closures_nested_envs_and_higher_order_list_ops_zero_leaks() {
  let _guard = program::lock_program_test_state();
  let snapshot = r#"{} (:package |wasm-perceus-closures)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.closures/main!) (:mode :native) (:reload-fn 'demo.closures/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.closures
    %{} 'FileEntry
      :defs $ {}
        'User $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct User (:name String) (:score Number)
          :examples $ []
          :schema nil
        'bonus-for $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn bonus-for (n) (&* n 2)
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'apply-fn $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn apply-fn (f x) (f x)
          :examples $ []
          :schema $ quote $ Fn (Fn Number (-> Number)) Number (-> Number)
        'make-nested-scorer $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn make-nested-scorer (prefix base-user tags)
            fn (scale)
              fn-type $ Fn Number (-> (Fn User (-> Number)))
              fn (u)
                fn-type $ Fn User (-> Number)
                let
                    full $ &str:concat prefix (:name u)
                  &+
                    &* scale (&+ (:score u) (:score base-user))
                    &+ (&str:count full) (count tags)
          :examples $ []
          :schema $ quote $ Fn String User (List String) (-> (Fn Number (-> (Fn User (-> Number)))))
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                prefix $ &str:concat |vip |-
                base-user $ User :name (&str:concat |ro |ot) :score 10
                tags $ [] (&str:concat |t |1) (&str:concat |t |2)
                outer $ make-nested-scorer prefix base-user tags
                scorer2 $ outer 2
                _unused-inner $ outer 5
                c1 $ scorer2 (User :name |ada :score 5)
                c2 $ scorer2 (User :name |bo :score 3)
                users $ []
                  User :name |ada :score 10
                  User :name |bob :score 3
                  User :name |cy :score 8
                suffix $ &str:concat |- |ok
                mapped $ map users $ fn (u)
                  fn-type $ Fn User (-> User)
                  &struct:assoc
                    &struct:assoc u :name (&str:concat (:name u) suffix)
                    , :score (&+ (:score u) (count suffix))
                min-score 10
                filtered $ filter mapped $ fn (u)
                  fn-type $ Fn User (-> Bool)
                  &>= (:score u) min-score
                reduced $ reduce filtered 0 $ fn (acc u)
                  fn-type $ Fn Number User (-> Number)
                  &+ acc (&+ (:score u) (&str:count (:name u)))
                top-val $ apply-fn bonus-for 6
              &+ (&+ c1 c2) (&+ reduced top-val)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.closures
"#;
  let perceus = compile_snapshot_to_perceus(
    snapshot,
    "demo.closures",
    &["User", "bonus-for", "apply-fn", "make-nested-scorer", "main!"],
  );
  let wasm = emit_perceus_program_to_wasm(
    &perceus,
    &PerceusWasmOptions {
      entry: Some(("demo.closures".to_owned(), "main!".to_owned())),
      ..Default::default()
    },
  )
  .expect("emit capturing closures + map/filter/reduce Perceus wasm");

  let metrics = run_wasm_main_f64(&wasm);
  // c1 = 2*(5+10) + (7+2) = 39
  // c2 = 2*(3+10) + (6+2) = 34
  // reduced = (13+6) + (11+5) = 35
  // top-val = 12
  // total = 39 + 34 + 35 + 12 = 120
  assert_eq!(metrics.result, 120.0);
  assert_eq!(
    metrics.live_allocs, 0,
    "all closure capture environments (called, shared, and uncalled) must drop to zero leaks"
  );
}

#[test]
fn map_string_user_rc1_inplace_updates_and_shared_persistence_zero_leaks() {
  let _guard = program::lock_program_test_state();
  let snapshot = r#"{} (:package |wasm-perceus-map)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.map/main!) (:mode :native) (:reload-fn 'demo.map/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.map
    %{} 'FileEntry
      :defs $ {}
        'User $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct User (:name String) (:score Number)
          :examples $ []
          :schema nil
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                k-ada $ &str:concat |ad |a
                k-bob $ &str:concat |bo |b
                k-cy $ &str:concat |c |y
                m-init $ {}
                  k-ada $ User :name |Ada :score 10
                  k-bob $ User :name |Bob :score 20
                u0 $ &{}
                u1 $ assoc u0 |a (User :name |A1 :score 1)
                u2 $ .assoc (.assoc u1 |b (User :name |B1 :score 2)) |c (User :name |C1 :score 3)
                u3 $ assoc u2 |b (User :name |B2 :score 22)
                u4 $ .dissoc u3 |a
                m-shared-1 $ .assoc (assoc m-init |ada (User :name |Ada-New :score 99)) k-cy (User :name |Cy :score 30)
                m-shared-2 $ dissoc m-init |bob
                orig-ada $ match (.get m-init (&str:concat |ad |a))
                  (:some u) (:score u)
                  (:none) -100
                orig-has-bob $ if (contains? m-init |bob) 5 0
                new-ada $ match (get m-shared-1 |ada)
                  (:some u) (:score u)
                  (:none) -100
                new-cy $ match (&map:get m-shared-1 |cy)
                  (:some u) (:score u)
                  (:none) -100
                s2-no-bob $ if (.contains-key? m-shared-2 |bob) -100 7
                s2-len $ .len m-shared-2
                u4-reordered $ {}
                  |c $ User :name (&str:concat |C |1) :score 3
                  |b $ User :name (&str:concat |B |2) :score 22
                eq-ok $ if (= u4 u4-reordered) 11 0
                empty-ok $ if (and (empty? (&{})) (not (.empty? u4))) 13 0
                tm $ {} (:x 40) (:y 2)
                tag-val $ .unwrap-or (get tm :x) 0
              &+
                &+
                  &+ (count u4) orig-ada
                  &+ orig-has-bob (&+ new-ada new-cy)
                &+
                  &+ (&+ s2-no-bob s2-len) (&+ eq-ok empty-ok)
                  , tag-val
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.map
"#;
  let perceus = compile_snapshot_to_perceus(snapshot, "demo.map", &["User", "main!"]);
  let wasm = emit_perceus_program_to_wasm(
    &perceus,
    &PerceusWasmOptions {
      entry: Some(("demo.map".to_owned(), "main!".to_owned())),
      ..Default::default()
    },
  )
  .expect("emit Map<String, User> Perceus wasm");

  let metrics = run_wasm_main_f64(&wasm);
  // 2 + 10 + 5 + 99 + 30 + 7 + 1 + 11 + 13 + 40 = 218
  assert_eq!(metrics.result, 218.0);
  assert!(
    metrics.reuse_hits >= 4,
    "expected rc == 1 Map insert/overwrite/dissoc reuse hits, got {}",
    metrics.reuse_hits
  );
  assert_eq!(metrics.live_allocs, 0, "all Map keys and User values must drop with zero leaks");
}

#[test]
fn set_string_rc1_inplace_updates_sharing_and_order_independent_equals_zero_leaks() {
  let _guard = program::lock_program_test_state();
  let snapshot = r#"{} (:package |wasm-perceus-set)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.set/main!) (:mode :native) (:reload-fn 'demo.set/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.set
    %{} 'FileEntry
      :defs $ {}
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                s-lit $ #{} (&str:concat |al |pha) (&str:concat |be |ta) (&str:concat |al |pha)
                s0 $ #{}
                s1 $ include s0 (&str:concat |k |1)
                s2 $ .include (.include (.include s1 (&str:concat |k |2)) (&str:concat |k |3)) (&str:concat |k |2)
                s3 $ exclude s2 (&str:concat |k |1)
                s-add $ include s-lit |gamma
                s-rem $ .exclude s-lit |alpha
                orig-ok $ if (and (contains? s-lit (&str:concat |al |pha)) (not (includes? s-lit |gamma))) 10 0
                rem-ok $ if (and (.includes? s-rem |beta) (not (contains? s-rem |alpha))) 20 0
                s3-rev $ #{} (&str:concat |k |3) (&str:concat |k |2)
                eq-ok $ if (= s3 s3-rev) 30 0
                ne-ok $ if (= s3 s-lit) 0 40
                empty-ok $ if (and (empty? (#{})) (not (.empty? s3))) 50 0
              &+
                &+ (&+ (count s-lit) (.len s3)) (&+ (count s-add) (.len s-rem))
                &+ (&+ orig-ok rem-ok) (&+ eq-ok (&+ ne-ok empty-ok))
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.set
"#;
  let perceus = compile_snapshot_to_perceus(snapshot, "demo.set", &["main!"]);
  let wasm = emit_perceus_program_to_wasm(
    &perceus,
    &PerceusWasmOptions {
      entry: Some(("demo.set".to_owned(), "main!".to_owned())),
      ..Default::default()
    },
  )
  .expect("emit Set<String> Perceus wasm");

  let metrics = run_wasm_main_f64(&wasm);
  // 2 + 2 + 3 + 1 + 10 + 20 + 30 + 40 + 50 = 158
  assert_eq!(metrics.result, 158.0);
  assert!(
    metrics.reuse_hits >= 2,
    "expected rc == 1 Set include/exclude reuse hits, got {}",
    metrics.reuse_hits
  );
  assert_eq!(metrics.live_allocs, 0, "all Set<String> elements must drop with zero leaks");
}

#[test]
fn deftype_aliases_over_heap_map_set_list_and_scalars_drop_with_zero_leaks() {
  let _guard = program::lock_program_test_state();
  let snapshot = r#"{} (:package |wasm-perceus-deftype-aliases)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.aliases/main!) (:mode :native) (:reload-fn 'demo.aliases/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.aliases
    %{} 'FileEntry
      :defs $ {}
        'Score $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftype Score Number
          :examples $ []
          :schema nil
        'User $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct User (:name String) (:score Score)
          :examples $ []
          :schema nil
        'UserMap $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftype UserMap (Map String User)
          :examples $ []
          :schema nil
        'TagSet $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftype TagSet (Set String)
          :examples $ []
          :schema nil
        'UserList $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftype UserList (List User)
          :examples $ []
          :schema nil
        'summarize $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn summarize (users tags roster)
            let
                ada-score $ match (.get users |ada)
                  (:some u) (:score u)
                  (:none) 0
                has-core $ if (.includes? tags |core) 5 0
                roster-sum $ reduce roster 0 $ fn (acc u)
                  fn-type $ Fn Number User (-> Number)
                  &+ acc (:score u)
              &+ (&+ ada-score has-core) roster-sum
          :examples $ []
          :schema $ quote $ Fn UserMap TagSet UserList (-> Score)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                m $ {} ((&str:concat |ad |a) (User :name |Ada :score 20))
                s $ #{} (&str:concat |co |re) (&str:concat |wa |sm)
                xs $ [] (User :name |Bo :score 17)
              summarize m s xs
          :examples $ []
          :schema $ quote $ Fn (-> Score)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.aliases
"#;
  let perceus = compile_snapshot_to_perceus(
    snapshot,
    "demo.aliases",
    &["Score", "User", "UserMap", "TagSet", "UserList", "summarize", "main!"],
  );
  let wasm = emit_perceus_program_to_wasm(
    &perceus,
    &PerceusWasmOptions {
      entry: Some(("demo.aliases".to_owned(), "main!".to_owned())),
      ..Default::default()
    },
  )
  .expect("emit deftype alias Perceus wasm");

  let metrics = run_wasm_main_f64(&wasm);
  // 20 + 5 + 17 = 42
  assert_eq!(metrics.result, 42.0);
  assert_eq!(
    metrics.live_allocs, 0,
    "heap Map/Set/List behind deftype aliases must register drop descriptors and leave zero live_allocs"
  );
}

#[test]
fn any_box_downcast_aliases_heap_payloads_and_structural_equality_zero_leaks() {
  let _guard = program::lock_program_test_state();
  let snapshot = r#"{} (:package |wasm-perceus-any)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.any/main!) (:mode :native) (:reload-fn 'demo.any/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.any
    %{} 'FileEntry
      :defs $ {}
        'Score $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftype Score Number
          :examples $ []
          :schema nil
        'Item $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Item (:label String) (:qty Score)
          :examples $ []
          :schema nil
        'box-as-score $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn box-as-score (s)
            any:box s
          :examples $ []
          :schema $ quote $ Fn Score (-> Any)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                b-num $ box-as-score 25
                b-str $ any:box (&str:concat |hel |lo)
                b-item $ any:box (Item :label (&str:concat |ca |rd) :qty 12)
                b-item-2 $ any:box (Item :label |card :qty 12)
                b-item-diff $ any:box (Item :label |other :qty 12)
                hit-num $ match (any:downcast b-num Number)
                  (:some n) n
                  (:none) -100
                miss-num $ match (any:downcast b-str Number)
                  (:some n) n
                  (:none) 5
                hit-str $ match (any:downcast b-str String)
                  (:some s) (&str:count s)
                  (:none) -100
                miss-item $ match (any:downcast b-item String)
                  (:some s) (&str:count s)
                  (:none) 3
                hit-item $ match (any:downcast b-item Item)
                  (:some it) (&+ (:qty it) (&str:count (:label it)))
                  (:none) -100
                eq-same $ if (&= b-item b-item-2) 7 0
                eq-diff $ if (not (&= b-item-2 b-item-diff)) 2 0
                eq-cross $ if (not (&= b-num b-str)) 1 0
              &+ hit-num
                &+ miss-num
                  &+ hit-str
                    &+ miss-item
                      &+ hit-item
                        &+ eq-same (&+ eq-diff eq-cross)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.any
"#;
  let perceus = compile_snapshot_to_perceus(snapshot, "demo.any", &["Score", "Item", "box-as-score", "main!"]);
  let wasm = emit_perceus_program_to_wasm(
    &perceus,
    &PerceusWasmOptions {
      entry: Some(("demo.any".to_owned(), "main!".to_owned())),
      ..Default::default()
    },
  )
  .expect("emit AnyBox/AnyDowncast Perceus wasm");

  let metrics = run_wasm_main_f64(&wasm);
  // 25 + 5 + 5 + 3 + (12 + 4) + 7 + 2 + 1 = 64
  assert_eq!(metrics.result, 64.0);
  assert_eq!(metrics.live_allocs, 0, "Any boxes and heap payloads must drop to 0 live_allocs");
}

#[test]
fn dyn_trait_vtable_trampolines_and_heterogeneous_list_dispatch_zero_leaks() {
  let _guard = program::lock_program_test_state();
  let snapshot = r#"{} (:package |wasm-perceus-dyn)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.dyn/main!) (:mode :native) (:reload-fn 'demo.dyn/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.dyn
    %{} 'FileEntry
      :defs $ {}
        'Scorer $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait Scorer
            .score $ Fn Self Number (-> Number)
            .tag-len $ Fn Self (-> Number)
          :examples $ []
          :schema nil
        'Card $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Card (:title String) (:pts Number) (:impls Scorer)
          :examples $ []
          :schema nil
        'Card:Scorer $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl Card Scorer
            .score $ fn (self scale)
              fn-type $ Fn Card Number (-> Number)
              &* (:pts self) scale
            .tag-len $ fn (self)
              fn-type $ Fn Card (-> Number)
              &str:count (:title self)
          :examples $ []
          :schema nil
        'Badge $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum Badge (:gold String) (:flat Number) (:impls Scorer)
          :examples $ []
          :schema nil
        'Badge:Scorer $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl Badge Scorer
            .score $ fn (self scale)
              fn-type $ Fn Badge Number (-> Number)
              match self
                (:gold label) (&+ (&str:count label) scale)
                (:flat v) (&+ v scale)
            .tag-len $ fn (self)
              fn-type $ Fn Badge (-> Number)
              match self
                (:gold label) (&str:count label)
                (:flat _) 1
          :examples $ []
          :schema nil
        'sum-scorers $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn sum-scorers (items)
            foldl items 0 $ fn (acc item)
              fn-type $ Fn Number (Dyn Scorer) (-> Number)
              &+ acc (&+ (.score item 2) (&trait-call Scorer :tag-len item))
          :examples $ []
          :schema $ quote $ Fn (List (Dyn Scorer)) (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                c $ Card :title (&str:concat |ac |e) :pts 10
                b1 $ Badge :gold (&str:concat |st |ar)
                b2 $ Badge :flat 7
                d1 $ dyn:box c Scorer
                d1-copy $ dyn:box (Card :title |ace :pts 10) Scorer
                eq-ok $ if (&= d1 d1-copy) 5 0
                items $ [] d1 (dyn:box b1 Scorer) (dyn:box b2 Scorer)
              &+ (sum-scorers items) eq-ok
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.dyn
"#;
  let perceus = compile_snapshot_to_perceus(
    snapshot,
    "demo.dyn",
    &["Scorer", "Card", "Card:Scorer", "Badge", "Badge:Scorer", "sum-scorers", "main!"],
  );
  let wasm = emit_perceus_program_to_wasm(
    &perceus,
    &PerceusWasmOptions {
      entry: Some(("demo.dyn".to_owned(), "main!".to_owned())),
      ..Default::default()
    },
  )
  .expect("emit DynTrait Perceus wasm");

  let metrics = run_wasm_main_f64(&wasm);
  // d1: 10*2 + 3 = 23; b1: (4+2) + 4 = 10; b2: (7+2) + 1 = 10; eq-ok: 5 => 48
  assert_eq!(metrics.result, 48.0);
  assert_eq!(
    metrics.live_allocs, 0,
    "heterogeneous List<dyn Trait> and heap inner structs/enums must drop to 0 live_allocs"
  );
}

#[test]
fn wasi_start_println_eprintln_and_str_execute_with_zero_leaks() {
  use std::sync::Mutex;
  use wasmtime::{Caller, Linker};

  let _guard = program::lock_program_test_state();
  {
    use calcit_core::builtins::{self, RegisteredProcDescriptor};
    use calcit_core::calcit::{Calcit, CalcitErr, DYNAMIC_TYPE, ProcTypeSignature};

    fn noop_log(_xs: Vec<Calcit>, _call_stack: &CallStackList) -> Result<Calcit, CalcitErr> {
      Ok(Calcit::Unit)
    }

    let log_sig = ProcTypeSignature {
      arg_types: vec![Arc::new(CalcitTypeAnnotation::Variadic(DYNAMIC_TYPE.clone()))],
      return_type: Arc::new(CalcitTypeAnnotation::Unit),
    };
    for name in ["echo", "println", "eprintln"] {
      if !builtins::is_registered_proc(name) {
        builtins::register_import_proc_with_descriptor(
          name,
          noop_log,
          RegisteredProcDescriptor {
            type_signature: Some(log_sig.clone()),
            ..Default::default()
          },
        );
      }
    }
  }
  let snapshot = r#"{} (:package |wasm-perceus-wasi-stdio)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.wasi/main!) (:mode :native) (:reload-fn 'demo.wasi/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.wasi
    %{} 'FileEntry
      :defs $ {}
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                msg $ str |sum= (&+ 20 22) |- true |- :ok
              do
                println msg 7
                eprintln |warn-line false
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.wasi
"#;
  let perceus = compile_snapshot_to_perceus(snapshot, "demo.wasi", &["main!"]);
  let wasm = emit_perceus_program_to_wasm(
    &perceus,
    &PerceusWasmOptions {
      entry: Some(("demo.wasi".to_owned(), "main!".to_owned())),
      wasi: true,
      ..Default::default()
    },
  )
  .expect("emit WASI Perceus wasm");

  let stdout_buf: Arc<Mutex<Vec<u8>>> = Arc::new(Mutex::new(Vec::new()));
  let stderr_buf: Arc<Mutex<Vec<u8>>> = Arc::new(Mutex::new(Vec::new()));
  let out_cap = stdout_buf.clone();
  let err_cap = stderr_buf.clone();

  let engine = Engine::default();
  let module = WasmModule::new(&engine, &wasm).expect("compile WASI Perceus wasm");
  let mut linker = Linker::new(&engine);
  linker
    .func_wrap(
      "wasi_snapshot_preview1",
      "fd_write",
      move |mut caller: Caller<'_, ()>, fd: i32, iovs_ptr: i32, iovs_len: i32, nwritten_ptr: i32| -> i32 {
        let mem = caller.get_export("memory").and_then(|e| e.into_memory()).expect("memory");
        let mut total = 0u32;
        for i in 0..(iovs_len as usize) {
          let base = (iovs_ptr as usize) + i * 8;
          let data = mem.data(&caller);
          let ptr = u32::from_le_bytes(data[base..base + 4].try_into().unwrap()) as usize;
          let len = u32::from_le_bytes(data[base + 4..base + 8].try_into().unwrap()) as usize;
          let slice = data[ptr..ptr + len].to_vec();
          if fd == 1 {
            out_cap.lock().unwrap().extend_from_slice(&slice);
          } else if fd == 2 {
            err_cap.lock().unwrap().extend_from_slice(&slice);
          }
          total += len as u32;
        }
        mem.data_mut(&mut caller)[nwritten_ptr as usize..(nwritten_ptr as usize) + 4].copy_from_slice(&total.to_le_bytes());
        0
      },
    )
    .expect("bind fd_write");

  let mut store = Store::new(&engine, ());
  let instance = linker.instantiate(&mut store, &module).expect("instantiate WASI Perceus module");
  instance
    .get_typed_func::<(), ()>(&mut store, "_start")
    .expect("exported _start")
    .call(&mut store, ())
    .expect("call _start");
  let live_allocs = instance
    .get_typed_func::<(), i32>(&mut store, "__perceus_live_allocs")
    .expect("__perceus_live_allocs")
    .call(&mut store, ())
    .expect("read live_allocs");

  assert_eq!(String::from_utf8_lossy(&stdout_buf.lock().unwrap()), "sum=42-true-:ok 7\n");
  assert_eq!(String::from_utf8_lossy(&stderr_buf.lock().unwrap()), "warn-line false\n");
  assert_eq!(live_allocs, 0, "WASI _start stdio run must leave zero live_allocs");
}

#[test]
fn list_heap_dissoc_inplace_and_shared_plus_fractional_index_trap() {
  let _guard = program::lock_program_test_state();
  let snapshot = r#"{} (:package |wasm-perceus-list-dissoc-rc)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.dissoc/main!) (:mode :native) (:reload-fn 'demo.dissoc/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.dissoc
    %{} 'FileEntry
      :defs $ {}
        'bad-frac! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn bad-frac! ()
            let
                xs $ [] (&str:concat |a |1) (&str:concat |b |2)
                ys $ &list:dissoc xs 0.5
              &list:count ys
          :examples $ []
          :schema $ quote $ Fn (-> Number)
          :export $ quote $ defwasm-export bad_frac
        'bad-neg! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn bad-neg! ()
            let
                xs $ [] (&str:concat |a |1) (&str:concat |b |2)
                ys $ &list:assoc xs -1 (&str:concat |z |9)
              &list:count ys
          :examples $ []
          :schema $ quote $ Fn (-> Number)
          :export $ quote $ defwasm-export bad_neg
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                unique-xs $ [] (&str:concat |al |pha) (&str:concat |be |ta) (&str:concat |ga |mma)
                after-unique $ &list:dissoc unique-xs 1
                shared-xs $ [] (&str:concat |on |e) (&str:concat |tw |o) (&str:concat |th |ree)
                after-shared $ &list:dissoc shared-xs 0
                u0 $ &str:count (&list:nth after-unique 0)
                u1 $ &str:count (&list:nth after-unique 1)
                s0 $ &str:count (&list:nth after-shared 0)
                orig0 $ &str:count (&list:nth shared-xs 0)
              &+ u0 (&+ u1 (&+ s0 orig0))
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.dissoc
"#;
  let perceus = compile_snapshot_to_perceus(snapshot, "demo.dissoc", &["bad-frac!", "bad-neg!", "main!"]);
  let wasm = emit_perceus_program_to_wasm(
    &perceus,
    &PerceusWasmOptions {
      entry: Some(("demo.dissoc".to_owned(), "main!".to_owned())),
      ..Default::default()
    },
  )
  .expect("emit list dissoc Perceus wasm");

  let metrics = run_wasm_main_f64(&wasm);
  // alpha (5) + gamma (5) + two (3) + one (3) = 16
  assert_eq!(metrics.result, 16.0);
  assert!(
    metrics.reuse_hits >= 1,
    "expected in-place reuse hit on rc == 1 List<String> dissoc"
  );
  assert_eq!(
    metrics.live_allocs, 0,
    "unique and shared List<String> dissoc must leave 0 live_allocs"
  );

  let engine = Engine::default();
  let module = WasmModule::new(&engine, &wasm).expect("compile wasm");
  for export in ["demo.dissoc/bad-frac!", "demo.dissoc/bad-neg!"] {
    let mut store = Store::new(&engine, ());
    let instance = Instance::new(&mut store, &module, &[]).expect("instantiate wasm");
    let f = instance.get_typed_func::<(), f64>(&mut store, export).expect("get bad index fn");
    assert!(f.call(&mut store, ()).is_err(), "expected `{export}` to trap on invalid index");
  }
}

#[test]
fn trait_impl_lambda_supertrait_dyn_dispatch_and_merge_lambda_zero_leaks() {
  let _guard = program::lock_program_test_state();
  let snapshot = r#"{} (:package |wasm-perceus-supertrait-lambda)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.super/main!) (:mode :native) (:reload-fn 'demo.super/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.super
    %{} 'FileEntry
      :defs $ {}
        'BaseScore $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait BaseScore
            .base-pts $ Fn Self (-> Number)
          :examples $ []
          :schema $ quote Trait
        'RichScore $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait RichScore (requires BaseScore)
            .scaled-pts $ Fn Self Number (-> Number)
          :examples $ []
          :schema $ quote Trait
        'OtherTrait $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait OtherTrait
            .base-pts $ Fn Self (-> Number)
          :examples $ []
          :schema $ quote Trait
        'Token $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Token (:label String) (:weight Number) (:impls BaseScore OtherTrait RichScore)
          :examples $ []
          :schema nil
        'Token:BaseScore $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl Token BaseScore
            .base-pts $ fn (self)
              fn-type $ Fn Token (-> Number)
              &+ (:weight self) (&str:count (:label self))
          :examples $ []
          :schema nil
        'Token:OtherTrait $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl Token OtherTrait
            .base-pts $ fn (self)
              fn-type $ Fn Token (-> Number)
              , 9999
          :examples $ []
          :schema nil
        'Token:RichScore $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl Token RichScore
            .scaled-pts $ fn (self factor)
              fn-type $ Fn Token Number (-> Number)
              let
                  tag-str $ :label self
                  compute $ fn (k)
                    fn-type $ Fn Number (-> Number)
                    &+ (&* (:weight self) k) (&str:count tag-str)
                compute factor
          :examples $ []
          :schema nil
        'eval-rich $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn eval-rich (d)
            &+ (.base-pts d) (.scaled-pts d 3)
          :examples $ []
          :schema $ quote $ Fn (Dyn RichScore) (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                tok $ Token :label (&str:concat |ru |by) :weight 10
                boxed $ dyn:box tok RichScore
                m $ &merge
                  &{} :f (fn (x) (fn-type $ Fn Number (-> Number)) (&+ x 5))
                  &{} :g (fn (x) (fn-type $ Fn Number (-> Number)) (&* x 2))
                from-map $ match (&map:get m :g)
                  (:some g) (g 6)
                  (:none) -100
              &+ (eval-rich boxed) from-map
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.super
"#;
  let perceus = compile_snapshot_to_perceus(
    snapshot,
    "demo.super",
    &[
      "BaseScore",
      "RichScore",
      "OtherTrait",
      "Token",
      "Token:BaseScore",
      "Token:OtherTrait",
      "Token:RichScore",
      "eval-rich",
      "main!",
    ],
  );
  let wasm = emit_perceus_program_to_wasm(
    &perceus,
    &PerceusWasmOptions {
      entry: Some(("demo.super".to_owned(), "main!".to_owned())),
      ..Default::default()
    },
  )
  .expect("emit supertrait + impl lambda + merge lambda wasm");

  let metrics = run_wasm_main_f64(&wasm);
  // base-pts (from BaseScore, NOT OtherTrait's 9999): 10 + 4 = 14
  // scaled-pts (via capturing closure inside defimpl): 10*3 + 4 = 34
  // map merge closure g(6): 12 => 14 + 34 + 12 = 60
  assert_eq!(metrics.result, 60.0);
  assert_eq!(
    metrics.live_allocs, 0,
    "capturing lambda in trait impl, inherited dyn Trait dispatch, and &merge closures must leave 0 live_allocs"
  );
}

#[test]
fn recursive_list_of_any_equality_and_callable_any_downcast_distinction() {
  let reg = TypeRegistry::default();
  let num = Arc::new(CalcitTypeAnnotation::Number);
  let plain_fn = CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    arg_types: vec![],
    return_type: num.clone(),
    fn_kind: calcit_core::calcit::SchemaKind::Fn,
    rest_type: None,
    features: Arc::new(HashSet::new()),
    runtime_arity: None,
    open_reason: Default::default(),
    guard: None,
    cases: Arc::new(vec![]),
  }));
  let variadic_fn = CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    arg_types: vec![],
    return_type: num.clone(),
    fn_kind: calcit_core::calcit::SchemaKind::Fn,
    rest_type: Some(num.clone()),
    features: Arc::new(HashSet::new()),
    runtime_arity: None,
    open_reason: Default::default(),
    guard: None,
    cases: Arc::new(vec![]),
  }));
  let io_fn = CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    arg_types: vec![],
    return_type: num,
    fn_kind: calcit_core::calcit::SchemaKind::Fn,
    rest_type: None,
    features: Arc::new(HashSet::from([EdnTag::new("io")])),
    runtime_arity: None,
    open_reason: Default::default(),
    guard: None,
    cases: Arc::new(vec![]),
  }));
  let k_plain = reg.monomorphized_type_key(&plain_fn, 0).expect("plain fn key");
  let k_var = reg.monomorphized_type_key(&variadic_fn, 0).expect("variadic fn key");
  let k_io = reg.monomorphized_type_key(&io_fn, 0).expect("io fn key");
  assert_ne!(k_plain, k_var, "Fn (-> Number) and Fn (& Number) (-> Number) must not collide");
  assert_ne!(k_plain, k_io, "effectful Fn (:features :io) must not collide with pure Fn");

  let _guard = program::lock_program_test_state();
  let snapshot = r#"{} (:package |wasm-perceus-recursive-any-eq)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.anyrec/main!) (:mode :native) (:reload-fn 'demo.anyrec/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.anyrec
    %{} 'FileEntry
      :defs $ {}
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                xs1 $ assert-type ([] (any:box 7) (any:box (&str:concat |ok |!))) (List Any)
                xs2 $ assert-type ([] (any:box 7) (any:box |ok!)) (List Any)
                xs3 $ assert-type ([] (any:box 8) (any:box |ok!)) (List Any)
                outer1 $ any:box xs1
                outer2 $ any:box xs2
                outer3 $ any:box xs3
                f-box $ any:box (fn () (fn-type $ Fn (-> Number)) 21)
                fn-miss $ match (any:downcast f-box (Fn (& Number) (-> Number)))
                  (:some _) -100
                  (:none) 10
                fn-hit $ match (any:downcast f-box (Fn (-> Number)))
                  (:some f) (f)
                  (:none) -100
                eq1 $ if (&= outer1 outer2) 5 0
                eq2 $ if (not (&= outer2 outer3)) 6 0
              &+ fn-miss (&+ fn-hit (&+ eq1 eq2))
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.anyrec
"#;
  let perceus = compile_snapshot_to_perceus(snapshot, "demo.anyrec", &["main!"]);
  let wasm = emit_perceus_program_to_wasm(
    &perceus,
    &PerceusWasmOptions {
      entry: Some(("demo.anyrec".to_owned(), "main!".to_owned())),
      ..Default::default()
    },
  )
  .expect("emit recursive List<Any> equality Perceus wasm");

  let metrics = run_wasm_main_f64(&wasm);
  // 10 + 21 + 5 + 6 = 42
  assert_eq!(metrics.result, 42.0);
  assert_eq!(metrics.live_allocs, 0, "recursive Any<List<Any>> equality must leave 0 live_allocs");
}

#[test]
fn str_replace_linear_unicode_trim_f64_scientific_and_general_pow_zero_leaks() {
  let _guard = program::lock_program_test_state();
  let snapshot = "{}\n  :package |wasm-perceus-str-math\n  :entries $ {} $ :default\n    {} (:description |) (:init-fn 'demo.sm/main!) (:mode :native) (:reload-fn 'demo.sm/main!)\n      :feature-policy $ {}\n      :modules $ []\n      :type-slots $ {}\n  :files $ {} $ 'demo.sm\n    %{} 'FileEntry\n      :defs $ {}\n        'main! $ %{} 'CodeEntry (:doc |)\n          :code $ quote $ defn main! ()\n            let\n                replaced $ &str:replace |a--b--c--d |-- |+\n                untouched $ &str:replace (&str:concat |he |llo) |zzz |!\n                trimmed $ trim \"|\u{3000}\u{00A0}\u{2003}core\u{202F}\u{3000}\\n\"\n                big-s $ &str 100000000000000000000.0\n                tiny-s $ &str 0.0000000001\n                root4 $ pow 16 0.25\n                cube-rt $ round (pow 27 (/ 1 3))\n                huge-pow $ pow 2 100000000000000000000.0\n                s-ok $ if (and (&= replaced |a+b+c+d) (and (&= untouched |hello) (&= trimmed |core))) 10 0\n                fmt-ok $ if (and (&= big-s |100000000000000000000) (&= tiny-s |0.0000000001)) 20 0\n                inf-ok $ if (&= (&str huge-pow) |inf) 7 0\n              &+ root4 (&+ cube-rt (&+ s-ok (&+ fmt-ok inf-ok)))\n          :examples $ []\n          :schema $ quote $ Fn (-> Number)\n      :ns $ %{} 'NsEntry (:doc |)\n        :code $ quote $ ns demo.sm\n";
  let perceus = compile_snapshot_to_perceus(snapshot, "demo.sm", &["main!"]);
  let wasm = emit_perceus_program_to_wasm(
    &perceus,
    &PerceusWasmOptions {
      entry: Some(("demo.sm".to_owned(), "main!".to_owned())),
      ..Default::default()
    },
  )
  .expect("emit str/math Perceus wasm");

  let metrics = run_wasm_main_f64(&wasm);
  // 2 + 3 + 10 + 20 + 7 = 42
  assert_eq!(metrics.result, 42.0);
  assert_eq!(
    metrics.live_allocs, 0,
    "replace, Unicode trim, &str, and pow must leave 0 live_allocs"
  );
}

#[test]
fn alloc_reuse_runtime_guard_rejects_undersized_cell_without_memory_corruption() {
  let _guard = program::lock_program_test_state();
  // Compile SmallMsg (16B) and BigMsg (40B), then rewrite `upgrade` in Perceus IR to
  // force `DropReuse(SmallMsg) -> ReuseAlloc(BigMsg)` so `$alloc_reuse`'s runtime
  // byte-capacity guard (`16 != 40` -> `$free(reuse_ptr)` + `$alloc(40)`) is exercised directly!
  let snapshot = r#"{} (:package |wasm-perceus-reuse-guard)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.guard/main!) (:mode :native) (:reload-fn 'demo.guard/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.guard
    %{} 'FileEntry
      :defs $ {}
        'SmallMsg $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum SmallMsg (:ping)
          :examples $ []
          :schema nil
        'BigMsg $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum BigMsg (:triple Number Number Number)
          :examples $ []
          :schema nil
        'upgrade $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export upgrade (s)
            BigMsg :triple 10 20 12
          :examples $ []
          :schema $ quote $ Fn SmallMsg (-> BigMsg)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                s $ SmallMsg :ping
                sentinel $ SmallMsg :ping
                b $ upgrade s
                sentinel-ok $ match sentinel
                  (:ping) 0
              match b
                (:triple x y z) (&+ sentinel-ok (&+ x (&+ y z)))
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.guard
"#;
  let mut perceus = compile_snapshot_to_perceus(snapshot, "demo.guard", &["SmallMsg", "BigMsg", "upgrade", "main!"]);
  {
    let upg_def = perceus
      .modules
      .get_mut("demo.guard")
      .and_then(|m| m.defs.get_mut("upgrade"))
      .expect("upgrade def");
    let PerceusDefKind::Function(upg_fn) = &mut upg_def.kind else {
      panic!("expected Function");
    };
    let s_param = upg_fn.params[0].clone();
    // Replace `Drop(s, EnumConstruct(BigMsg::triple(...)))` with `DropReuse(s, tok0, ReuseAlloc(tok0, BigMsg::triple(...)))`.
    let orig = upg_fn.body.pop().expect("upgrade body");
    let PerceusExprKind::Drop { body: inner, .. } = orig.kind else {
      panic!("expected entry Drop on unused `s`, got {:?}", orig.kind);
    };
    let big_ty = inner.ty.clone();
    let PerceusExprKind::EnumConstruct {
      enum_def,
      variant,
      variant_index,
      payloads,
    } = inner.kind
    else {
      panic!("expected EnumConstruct");
    };
    let tok = ReuseToken(0);
    let forced_reuse = PerceusExpr {
      ty: big_ty.clone(),
      ownership: RcOwnershipClass::HeapManaged,
      borrowed: false,
      kind: PerceusExprKind::DropReuse {
        local: s_param.local(),
        ty: s_param.ty,
        token: tok,
        body: Box::new(PerceusExpr {
          ty: big_ty.clone(),
          ownership: RcOwnershipClass::HeapManaged,
          borrowed: false,
          kind: PerceusExprKind::ReuseAlloc {
            token: tok,
            layout: ReuseLayout::Enum {
              enum_def: enum_def.clone(),
              variant: variant.clone(),
              variant_index,
              ty: big_ty,
            },
            kind: ReuseAllocKind::EnumConstruct {
              enum_def,
              variant,
              variant_index,
              payloads,
            },
          },
        }),
      },
    };
    upg_fn.body.push(forced_reuse);
  }
  verify_perceus_program(&perceus).expect("forced DropReuse -> ReuseAlloc program must still pass Perceus ownership verifier");

  let wasm = emit_perceus_program_to_wasm(
    &perceus,
    &PerceusWasmOptions {
      entry: Some(("demo.guard".to_owned(), "main!".to_owned())),
      ..Default::default()
    },
  )
  .expect("emit forced reuse guard wasm");

  let metrics = run_wasm_main_f64(&wasm);
  assert_eq!(
    metrics.result, 42.0,
    "sentinel adjacent to 16B cell must remain uncorrupted when BigMsg allocates 40B"
  );
  assert_eq!(metrics.reuse_hits, 0, "mismatched 16B -> 40B reuse must NOT record a reuse hit");
  assert_eq!(
    metrics.live_allocs, 0,
    "mismatched 16B shell must be freed cleanly without leaking live_allocs"
  );
}

#[test]
fn defref_and_local_ref_reset_swap_deref_execute_with_zero_leaks() {
  let _guard = program::lock_program_test_state();
  let snapshot_text = r#"{} (:package |perceus-ref-e2e)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.ref/main!) (:mode :native) (:reload-fn 'demo.ref/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.ref
    %{} 'FileEntry
      :defs $ {}
        'Boxed $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Boxed (:label String) (:count Number)
          :examples $ []
          :schema $ quote StructDef
        '*counter $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defref *counter 10
          :examples $ []
          :schema $ quote $ Ref Number
        '*label $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defref *label |seed
          :examples $ []
          :schema $ quote $ Ref String
        '*box $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defref *box (Boxed :label |init :count 1)
          :examples $ []
          :schema $ quote $ Ref demo.ref/Boxed
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                _ $ reset! *counter (&+ @*counter 5)
                _ $ swap! *counter $ fn (n)
                  fn-type $ Fn Number (-> Number)
                  &+ n 7
                old-s @*label
                _ $ reset! *label (&str:concat |step- (to-string 2))
                _ $ swap! *label $ fn (s)
                  fn-type $ Fn String (-> String)
                  &str:concat s |-ok
                _ $ swap! *box $ fn (b)
                  fn-type $ Fn Boxed (-> Boxed)
                  Boxed :label (&str:concat (:label b) |!) :count (&+ (:count b) 3)
                local-num $ ref 100
                _ $ reset! local-num (&+ (.deref local-num) 23)
                local-str $ ref (&str:concat |lo |cal)
                _ $ swap! local-str $ fn (s)
                  fn-type $ Fn String (-> String)
                  &str:concat s |-done
                combined $ &str:concat old-s (&str:concat |: (&str:concat @*label (&str:concat |: @local-str)))
              &+ @*counter
                &+ (:count @*box)
                  &+ (deref local-num) (&str:count combined)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.ref
"#;
  let perceus = compile_snapshot_to_perceus(snapshot_text, "demo.ref", &["Boxed", "*counter", "*label", "*box", "main!"]);
  verify_perceus_program(&perceus).expect("defref + local ref program must pass Perceus verifier");
  let wasm = emit_perceus_program_to_wasm(
    &perceus,
    &PerceusWasmOptions {
      entry: Some(("demo.ref".to_owned(), "main!".to_owned())),
      ..Default::default()
    },
  )
  .expect("emit defref + local ref wasm");

  let engine = Engine::default();
  let module = WasmModule::new(&engine, &wasm).expect("compile wasm");
  let mut store = Store::new(&engine, ());
  let instance = Instance::new(&mut store, &module, &[]).expect("instantiate wasm");
  let main_fn = instance.get_typed_func::<(), f64>(&mut store, "main").expect("main export");
  let live_fn = instance
    .get_typed_func::<(), i32>(&mut store, "__perceus_live_allocs")
    .expect("__perceus_live_allocs");
  let drop_globals_fn = instance
    .get_typed_func::<(), ()>(&mut store, "__perceus_drop_globals")
    .expect("__perceus_drop_globals");

  // Initial heap defrefs: *label ("seed" = 0, static rodata) + *box (Boxed = 1, "init" = 0) => 1 live root alloc.
  let baseline = live_fn.call(&mut store, ()).expect("baseline live_allocs");
  assert_eq!(baseline, 1, "initial heap defrefs should hold only the Boxed struct allocation");

  // *counter = 10 + 5 + 7 = 22
  // *box.count = 1 + 3 = 4
  // local-num = 100 + 23 = 123
  // combined = "seed:step-2-ok:local-done" (len = 4 + 1 + 9 + 1 + 10 = 25)
  // total = 22 + 4 + 123 + 25 = 174
  let result = main_fn.call(&mut store, ()).expect("call main");
  assert_eq!(result, 174.0);
  // After main!: *label holds dynamic "step-2-ok" (1) + *box holds Boxed (1) and dynamic "init!" (1) => 3 live root allocs.
  assert_eq!(
    live_fn.call(&mut store, ()).expect("post-main live_allocs"),
    3,
    "all temporary and local Ref<T> allocations must be freed at return"
  );

  drop_globals_fn.call(&mut store, ()).expect("drop global refs");
  assert_eq!(
    live_fn.call(&mut store, ()).expect("post-drop-globals live_allocs"),
    0,
    "dropping module defref roots must bring live_allocs to 0"
  );
}

#[test]
fn borrow_inference_aliasing_scc_recur_closure_trampoline_and_zero_leak_stress() {
  let snapshot = r#"
{} (:about |) (:package |demo.borrow) (:version |0.1.0)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.borrow/main!) (:mode :native) (:reload-fn 'demo.borrow/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.borrow
    %{} 'FileEntry
      :defs $ {}
        'Point $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Point (:x Number) (:y Number)
          :examples $ []
          :schema nil
        'sneaky $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn sneaky (borrowed-p owned-p)
            let
                updated $ &struct:assoc owned-p :x 999
              &+ (&* (:x borrowed-p) 1000) (:x updated)
          :examples $ []
          :schema $ quote $ Fn Point Point (-> Number)
        'sneaky-rev $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn sneaky-rev (owned-p borrowed-p)
            let
                updated $ &struct:assoc owned-p :x 999
              &+ (&* (:x borrowed-p) 1000) (:x updated)
          :examples $ []
          :schema $ quote $ Fn Point Point (-> Number)
        'read-pair $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn read-pair (a b)
            &+ (:x a) (:y b)
          :examples $ []
          :schema $ quote $ Fn Point Point (-> Number)
        'str-len-borrowed $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn str-len-borrowed (s)
            &str:count s
          :examples $ []
          :schema $ quote $ Fn String (-> Number)
        'apply-str-fn $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn apply-str-fn (f s)
            f s
          :examples $ []
          :schema $ quote $ Fn (Fn String (-> Number)) String (-> Number)
        'swap-read $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn swap-read (n a b acc)
            if (&<= n 0) acc
              recur (&- n 1) b a (&+ acc (&+ (&str:count a) (&str:utf8-byte-count b)))
          :examples $ []
          :schema $ quote $ Fn Number String String Number (-> Number)
        'repeat-str $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn repeat-str (n acc suffix)
            if (&<= n 0) (&str:count acc)
              recur (&- n 1) (&str:concat acc suffix) suffix
          :examples $ []
          :schema $ quote $ Fn Number String String (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                p1 $ Point :x 10 :y 20
                r1 $ sneaky p1 p1
                p2 $ Point :x 11 :y 22
                r2 $ sneaky-rev p2 p2
                r3 $ read-pair (Point :x 3 :y 4) (Point :x 5 :y 6)
                r4 $ apply-str-fn str-len-borrowed |hello-trampoline
                r5 $ swap-read 1000 |ab |xyz 0
                r6 $ repeat-str 200 | |xy
              &+ r1 (&+ r2 (&+ r3 (&+ r4 (&+ r5 r6))))
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.borrow
"#;
  let perceus = compile_snapshot_to_perceus(
    snapshot,
    "demo.borrow",
    &[
      "Point",
      "sneaky",
      "sneaky-rev",
      "read-pair",
      "str-len-borrowed",
      "apply-str-fn",
      "swap-read",
      "repeat-str",
      "main!",
    ],
  );
  assert!(
    perceus.stats.borrowed_params >= 7,
    "expected >= 7 inferred borrowed params, got {}",
    perceus.stats.borrowed_params
  );

  let wasm = emit_perceus_program_to_wasm(
    &perceus,
    &PerceusWasmOptions {
      entry: Some(("demo.borrow".to_owned(), "main!".to_owned())),
      ..Default::default()
    },
  )
  .expect("emit borrow wasm");
  let metrics = run_wasm_main_f64(&wasm);
  // r1 = 10*1000 + 999 = 10999 (proves borrowed-p was NOT overwritten by DropReuse on owned-p!)
  // r2 = 11*1000 + 999 = 11999
  // r3 = 3 + 6 = 9
  // r4 = 16 ("hello-trampoline")
  // r5 = 1000 * (2 + 3) = 5000
  // r6 = 200 * 2 = 400
  // total = 10999 + 11999 + 9 + 16 + 5000 + 400 = 28423
  assert_eq!(metrics.result, 28423.0);
  assert_eq!(
    metrics.live_allocs, 0,
    "zero leaks across borrowed aliasing, trampolines, and recur loops"
  );
}

#[test]
fn container_rc1_inplace_list_assoc_and_loop_foldl_reuse_zero_leaks() {
  let snapshot = r#"
{} (:about |) (:package |demo.inplace) (:version |0.1.0)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.inplace/main!) (:mode :native) (:reload-fn 'demo.inplace/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.inplace
    %{} 'FileEntry
      :defs $ {}
        'assoc-loop $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn assoc-loop (n xs)
            if (&<= n 0) xs
              recur (&- n 1) (&list:assoc xs 1 (&str:concat |v |x))
          :examples $ []
          :schema $ quote $ Fn Number (List String) (-> (List String))
        'append-loop $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn append-loop (n xs)
            if (&<= n 0) xs
              recur (&- n 1) (append xs n)
          :examples $ []
          :schema $ quote $ Fn Number (List Number) (-> (List Number))
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                unique-xs $ assoc-loop 500 ([] |a |b |c)
                shared-base $ [] |orig0 |orig1
                shared-next $ &list:assoc shared-base 1 |mutated
                built $ append-loop 100 ([] 0)
                folded $ foldl ([] 1 2 3 4 5) ([] 0)
                  fn (acc x) (append acc x)
                ok-shared $ if (&= (nth shared-base 1) (Option :some |orig1)) 1 0
                ok-next $ if (&= (nth shared-next 1) (Option :some |mutated)) 1 0
              &+ (&list:count unique-xs)
                &+ (&list:count built)
                  &+ (&list:count folded) (&+ ok-shared ok-next)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.inplace
"#;
  let perceus = compile_snapshot_to_perceus(snapshot, "demo.inplace", &["assoc-loop", "append-loop", "main!"]);
  let wasm = emit_perceus_program_to_wasm(
    &perceus,
    &PerceusWasmOptions {
      entry: Some(("demo.inplace".to_owned(), "main!".to_owned())),
      ..Default::default()
    },
  )
  .expect("emit inplace wasm");
  let metrics = run_wasm_main_f64(&wasm);
  // unique-xs len = 3, built len = 101, folded len = 6, ok-shared = 1, ok-next = 1 => 112
  assert_eq!(metrics.result, 112.0);
  assert_eq!(metrics.live_allocs, 0, "zero leaks across rc==1 &list:assoc, append, and foldl");
  assert!(
    metrics.reuse_hits >= 550,
    "expected >= 550 rc==1 container in-place reuse hits (500 assoc + append/foldl), got {}",
    metrics.reuse_hits
  );
}

#[test]
fn try_struct_assoc_and_try_with_zero_leaks() {
  let _guard = calcit_core::program::lock_program_test_state();
  let snapshot = r#"
{} (:about |) (:package |demo.trystruct) (:version |0.1.0)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.trystruct/main!) (:mode :native) (:reload-fn 'demo.trystruct/main!)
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
                p $ Person :name (&str:concat |Ad |a) :age 20
                ok-age $ match (try-struct-assoc p :age 21)
                  (:ok next) (:age next)
                  (:err _) -1
                ok-name $ match (try-struct-assoc p (&str:concat |na |me) (&str:concat |Gra |ce))
                  (:ok next) (if (&= (:name next) |Grace) 1 0)
                  (:err _) 0
                err-missing $ if (.err? (try-struct-assoc p :unknown 1)) 1 0
                err-type $ if (.err? (try-struct-assoc p :age (&str:concat |wr |ong))) 1 0
                err-key $ if (.err? (try-struct-assoc p 0 |bad)) 1 0
                err-recv $ if (.err? (try-struct-assoc 42 :age 1)) 1 0
                ok-multi $ match (&struct:try-with p :name (&str:concat |Li |n) :age 30)
                  (:ok next) (if (and (&= (:name next) |Lin) (&= (:age next) 30)) 1 0)
                  (:err _) 0
                err-multi $ if (.err? (&struct:try-with p :name (&str:concat |Li |n) :age |bad)) 1 0
              &+ ok-age (&+ ok-name (&+ err-missing (&+ err-type (&+ err-key (&+ err-recv (&+ ok-multi err-multi))))))
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.trystruct
"#;
  let perceus = compile_snapshot_to_perceus(snapshot, "demo.trystruct", &["Person", "main!"]);
  let wasm = emit_perceus_program_to_wasm(
    &perceus,
    &PerceusWasmOptions {
      entry: Some(("demo.trystruct".to_owned(), "main!".to_owned())),
      ..Default::default()
    },
  )
  .expect("emit try-struct-assoc wasm");
  let metrics = run_wasm_main_f64(&wasm);
  // 21 + 1 + 1 + 1 + 1 + 1 + 1 + 1 = 28
  assert_eq!(metrics.result, 28.0);
  assert_eq!(
    metrics.live_allocs, 0,
    "zero RC leaks across try-struct-assoc / &struct:try-with ok and err paths"
  );
}

#[test]
fn builtin_core_templates_load_from_calcit_core_snapshot() {
  for (name, expected_fields) in [
    ("FsPath", vec!["value"]),
    ("HttpHeader", vec!["name", "value"]),
    ("HttpRequest", vec!["body", "headers", "method", "path"]),
    ("HttpResponse", vec!["body", "headers", "status"]),
    ("HttpStreamWriter", vec!["_id"]),
  ] {
    let qualified = format!("calcit.core/{name}");
    let from_short = StructTemplate::builtin_core_struct(name).expect("short struct template");
    let from_qual = StructTemplate::builtin_core_struct(&qualified).expect("qualified struct template");
    assert_eq!(from_short.base_key, qualified);
    assert_eq!(from_qual.base_key, qualified);
    let field_names: Vec<&str> = from_qual.fields.iter().map(|f| f.tag.ref_str()).collect();
    assert_eq!(field_names, expected_fields, "struct {name} fields drifted");
  }

  for (name, expected_variants) in [
    ("Option", vec!["none", "some"]),
    ("Result", vec!["err", "ok"]),
    ("JsonValue", vec!["array", "bool", "null", "number", "object", "string"]),
    (
      "EdnValue",
      vec!["bool", "list", "map", "nil", "number", "set", "string", "symbol", "tag"],
    ),
    (
      "HttpMethod",
      vec![
        "connect", "delete", "get", "head", "options", "other", "patch", "post", "put", "trace",
      ],
    ),
    ("HttpBody", vec!["bytes", "empty", "text"]),
  ] {
    let qualified = format!("calcit.core/{name}");
    let from_short = EnumTemplate::builtin_core_enum(name).expect("short enum template");
    let from_qual = EnumTemplate::builtin_core_enum(&qualified).expect("qualified enum template");
    assert_eq!(from_short.base_key, qualified);
    assert_eq!(from_qual.base_key, qualified);
    let variant_names: Vec<&str> = from_qual.variants.iter().map(|v| v.tag.ref_str()).collect();
    assert_eq!(variant_names, expected_variants, "enum {name} variants drifted");
  }
}

#[test]
fn core_intrinsic_table_matches_lowering_and_excludes_dead_non_intrinsics() {
  // Non-intrinsic type/macro defs and surface calls desugared into `CalcitProc` / Core IR
  // before backend codegen must not be listed in `is_perceus_core_intrinsic`.
  for stale in [
    "Option",
    "Result",
    "do",
    "apply",
    "nil->option",
    "try-struct-assoc",
    "inc",
    "dec",
    "not=",
    "non-nil?",
    "reset!",
    "identity",
    "option:map",
    "option:ok-or",
    "result:or-else",
    "and-then",
    "union",
    "difference",
    "intersection",
    "merge",
    "reduce",
    "reverse",
    "&list:empty",
    "&str:empty",
    "&number:empty",
    "&list:max",
    "&set:min",
    "get-args",
    "get-env",
    "quit!",
    "monotonic-time-ms",
    "unix-time-ms",
  ] {
    assert!(!is_perceus_core_intrinsic(stale), "`{stale}` should not be a core intrinsic");
  }
  // Previously drifted handlers across core, codec, and WASI lowering must all be recognized.
  for handled in [
    "&call-spread",
    "number->uint64",
    "contains?",
    "json:stringify",
    "edn:parse",
    "try-read-dir",
    "consume-readable-byte-stream",
    "http-stream-response!",
    "http-stream-write!",
    "http-stream-write-bytes!",
  ] {
    assert!(
      is_perceus_core_intrinsic(handled),
      "`{handled}` must be recognized as a core intrinsic"
    );
  }
  // Surface facades desugared to `CallMethod` / `CallProc` / `StructConstruct` in Core IR must no longer live in the intrinsic table.
  for desugared in [
    "to-string",
    "fs:path",
    "wait-ms",
    "secure-random-bytes",
    "buffer->utf8",
    "count",
    "assoc",
    "dissoc",
    "update",
    "includes?",
    "contains-index?",
    "map",
    "&list:map",
    "filter",
    "every?",
    "any?",
    "each",
    "read-stdin-text",
    "empty?",
    "first",
    "last",
    "rest",
    "slice",
    "get",
    "strip-prefix",
    "strip-suffix",
    "str-find-index",
    "parse-float",
    "mapcat",
    "find",
    "find-index",
    "map-indexed",
    "&list:sort-by",
    "filter-map-kv",
    "buffer:to-utf8",
    "fs-path:read-text",
    "fs-path:write-text!",
    "fs-path:write-bytes!",
  ] {
    assert!(
      !is_perceus_core_intrinsic(desugared),
      "`{desugared}` should be desugared in Core IR rather than handled as a WASM core intrinsic"
    );
  }
}

#[test]
fn core_eta_expansion_eligibility_derives_from_signature_metadata() {
  use calcit_core::calcit::{CalcitFnTypeAnnotation, SchemaKind};

  let fixed_sig = CalcitFnTypeAnnotation {
    generics: Arc::new(Vec::new()),
    where_bounds: Arc::new(Vec::new()),
    arg_types: vec![Arc::new(CalcitTypeAnnotation::Number)],
    return_type: Arc::new(CalcitTypeAnnotation::Number),
    fn_kind: SchemaKind::Fn,
    rest_type: None,
    features: Default::default(),
    runtime_arity: None,
    open_reason: Default::default(),
    guard: None,
    cases: Arc::new(Vec::new()),
  };
  let empty_non_fixed: HashSet<Arc<str>> = HashSet::new();

  assert!(is_core_def_eta_expandable("inc", &fixed_sig, &empty_non_fixed));
  assert!(!is_core_def_eta_expandable("$eta$inc$Number_Number", &fixed_sig, &empty_non_fixed));

  let mut macro_sig = fixed_sig.clone();
  macro_sig.fn_kind = SchemaKind::Macro;
  assert!(!is_core_def_eta_expandable("inc", &macro_sig, &empty_non_fixed));

  let mut variadic_sig = fixed_sig.clone();
  variadic_sig.rest_type = Some(Arc::new(CalcitTypeAnnotation::Number));
  assert!(!is_core_def_eta_expandable("inc", &variadic_sig, &empty_non_fixed));

  let mut overloaded_sig = fixed_sig.clone();
  overloaded_sig.cases = Arc::new(vec![Arc::new(fixed_sig.clone())]);
  assert!(!is_core_def_eta_expandable("inc", &overloaded_sig, &empty_non_fixed));

  let mut non_fixed_defs: HashSet<Arc<str>> = HashSet::new();
  non_fixed_defs.insert(Arc::from("custom-variadic"));
  assert!(!is_core_def_eta_expandable("custom-variadic", &fixed_sig, &non_fixed_defs));
}

#[test]
fn native_numeric_lowering_emits_i32_i64_f32_instructions_and_preserves_i64_precision() {
  let _guard = calcit_core::program::lock_program_test_state();
  let snapshot = r#"
{} (:about |) (:package |demo.numnative) (:version |0.1.0)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.numnative/main!) (:mode :native) (:reload-fn 'demo.numnative/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.numnative
    %{} 'FileEntry
      :defs $ {}
        'sum-i32-loop $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn sum-i32-loop (n acc)
            if (&< n 1)
              , acc
              recur (assert-type (&- n 1) Int32) (assert-type (&+ acc n) Int32)
          :examples $ []
          :schema $ quote $ Fn Int32 Int32 (-> Int32)
        'ops-i32 $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn ops-i32 (a b)
            let
                prod $ assert-type (&* a b) Int32
                quot $ assert-type (&/ prod b) Int32
                r $ assert-type (&number:rem a b) Int32
              assert-type (&+ quot r) Int32
          :examples $ []
          :schema $ quote $ Fn Int32 Int32 (-> Int32)
        'ops-u32 $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn ops-u32 (a b)
            let
                ok $ if (&< b a) (assert-type 1 UInt32) (assert-type 0 UInt32)
                q $ assert-type (&/ a b) UInt32
                r $ assert-type (&number:rem a b) UInt32
              assert-type (&+ ok (&+ q r)) UInt32
          :examples $ []
          :schema $ quote $ Fn UInt32 UInt32 (-> UInt32)
        'i64-high-precision $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn i64-high-precision (base delta)
            let
                sq $ assert-type (&* base base) Int64
                hi1 $ assert-type (&+ sq delta) Int64
                hi2 $ assert-type (&+ sq (assert-type (&+ delta 1) Int64)) Int64
                is-diff $ if (&= hi1 hi2) (assert-type 0 Int64) (assert-type 1 Int64)
                ordered $ if (&< hi1 hi2) (assert-type 1 Int64) (assert-type 0 Int64)
                half $ assert-type (&/ hi1 (assert-type 2 Int64)) Int64
                half-base $ assert-type (&/ sq (assert-type 2 Int64)) Int64
                half-diff $ assert-type (&- half half-base) Int64
                rem-v $ assert-type (&number:rem hi1 (assert-type 10 Int64)) Int64
                exact-delta $ assert-type (&- hi1 sq) Int64
              assert-type (&+ exact-delta (&+ half-diff (&+ rem-v (&+ is-diff ordered)))) Int64
          :examples $ []
          :schema $ quote $ Fn Int64 Int64 (-> Int64)
        'i64-past-2p53-loop $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn i64-past-2p53-loop (steps cur start)
            if (&< steps 1)
              assert-type (&- cur start) Int64
              recur (assert-type (&- steps 1) Int64) (assert-type (&+ cur 1) Int64) start
          :examples $ []
          :schema $ quote $ Fn Int64 Int64 Int64 (-> Int64)
        'ops-u64 $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn ops-u64 (a b)
            let
                ok $ if (&< b a) (assert-type 1 UInt64) (assert-type 0 UInt64)
                q $ assert-type (&/ a b) UInt64
                r $ assert-type (&number:rem a b) UInt64
              assert-type (&+ ok (&+ q r)) UInt64
          :examples $ []
          :schema $ quote $ Fn UInt64 UInt64 (-> UInt64)
        'ops-f32 $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn ops-f32 (a b)
            let
                s $ assert-type (&+ a b) Float32
                d $ assert-type (&- a b) Float32
                p $ assert-type (&* s d) Float32
                q $ assert-type (&/ p b) Float32
                lt $ if (&< b a) (assert-type 1.0 Float32) (assert-type 0.0 Float32)
              assert-type (&+ q lt) Float32
          :examples $ []
          :schema $ quote $ Fn Float32 Float32 (-> Float32)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                r1 $ sum-i32-loop (assert-type 10 Int32) (assert-type 0 Int32)
                r2 $ ops-i32 (assert-type 40 Int32) (assert-type 12 Int32)
                r3 $ ops-u32 (assert-type 3000000001 UInt32) (assert-type 1000000000 UInt32)
                r4 $ i64-high-precision (assert-type 1000000000 Int64) (assert-type 42 Int64)
                r5 $ i64-past-2p53-loop (assert-type 10 Int64) (assert-type 9007199254740990 Int64) (assert-type 9007199254740990 Int64)
                r6 $ ops-u64 (assert-type 5000000000007 UInt64) (assert-type 1000000000000 UInt64)
                r7 $ ops-f32 (assert-type 1.5 Float32) (assert-type 0.5 Float32)
              &+ r1 (&+ r2 (&+ r3 (&+ r4 (&+ r5 (&+ r6 r7)))))
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.numnative
"#;
  let perceus = compile_snapshot_to_perceus(
    snapshot,
    "demo.numnative",
    &[
      "sum-i32-loop",
      "ops-i32",
      "ops-u32",
      "i64-high-precision",
      "i64-past-2p53-loop",
      "ops-u64",
      "ops-f32",
      "main!",
    ],
  );
  let wasm = emit_perceus_program_to_wasm(
    &perceus,
    &PerceusWasmOptions {
      entry: Some(("demo.numnative".to_owned(), "main!".to_owned())),
      ..Default::default()
    },
  )
  .expect("emit native numeric wasm");

  // Inspect emitted WASM bytecode using wasmparser to verify native i32/i64/f32 instructions.
  let mut seen: HashSet<&'static str> = HashSet::new();
  let mut func_bodies_seen = 0usize;
  let mut total_funcs = 0usize;
  for payload in wasmparser::Parser::new(0).parse_all(&wasm) {
    match payload.expect("valid wasm payload") {
      wasmparser::Payload::FunctionSection(reader) => {
        total_funcs = reader.count() as usize;
      }
      wasmparser::Payload::CodeSectionEntry(body) => {
        // User functions are emitted at the end of the code section; inspect user functions only.
        let is_user_fn = func_bodies_seen + 8 >= total_funcs;
        func_bodies_seen += 1;
        if !is_user_fn {
          continue;
        }
        let mut ops = body.get_operators_reader().expect("ops reader");
        while !ops.eof() {
          match ops.read().expect("valid wasm op") {
            wasmparser::Operator::I32Add => {
              seen.insert("i32.add");
            }
            wasmparser::Operator::I32Sub => {
              seen.insert("i32.sub");
            }
            wasmparser::Operator::I32Mul => {
              seen.insert("i32.mul");
            }
            wasmparser::Operator::I32DivS => {
              seen.insert("i32.div_s");
            }
            wasmparser::Operator::I32DivU => {
              seen.insert("i32.div_u");
            }
            wasmparser::Operator::I32RemS => {
              seen.insert("i32.rem_s");
            }
            wasmparser::Operator::I32RemU => {
              seen.insert("i32.rem_u");
            }
            wasmparser::Operator::I32LtS => {
              seen.insert("i32.lt_s");
            }
            wasmparser::Operator::I32LtU => {
              seen.insert("i32.lt_u");
            }
            wasmparser::Operator::I64Add => {
              seen.insert("i64.add");
            }
            wasmparser::Operator::I64Sub => {
              seen.insert("i64.sub");
            }
            wasmparser::Operator::I64Mul => {
              seen.insert("i64.mul");
            }
            wasmparser::Operator::I64DivS => {
              seen.insert("i64.div_s");
            }
            wasmparser::Operator::I64DivU => {
              seen.insert("i64.div_u");
            }
            wasmparser::Operator::I64RemS => {
              seen.insert("i64.rem_s");
            }
            wasmparser::Operator::I64RemU => {
              seen.insert("i64.rem_u");
            }
            wasmparser::Operator::I64LtS => {
              seen.insert("i64.lt_s");
            }
            wasmparser::Operator::I64LtU => {
              seen.insert("i64.lt_u");
            }
            wasmparser::Operator::I64Eq => {
              seen.insert("i64.eq");
            }
            wasmparser::Operator::F32Add => {
              seen.insert("f32.add");
            }
            wasmparser::Operator::F32Sub => {
              seen.insert("f32.sub");
            }
            wasmparser::Operator::F32Mul => {
              seen.insert("f32.mul");
            }
            wasmparser::Operator::F32Div => {
              seen.insert("f32.div");
            }
            wasmparser::Operator::F32Lt => {
              seen.insert("f32.lt");
            }
            _ => {}
          }
        }
      }
      _ => {}
    }
  }

  for expected in [
    "i32.add",
    "i32.sub",
    "i32.mul",
    "i32.div_s",
    "i32.div_u",
    "i32.rem_s",
    "i32.rem_u",
    "i32.lt_s",
    "i32.lt_u",
    "i64.add",
    "i64.sub",
    "i64.mul",
    "i64.div_s",
    "i64.div_u",
    "i64.rem_s",
    "i64.rem_u",
    "i64.lt_s",
    "i64.lt_u",
    "i64.eq",
    "f32.add",
    "f32.sub",
    "f32.mul",
    "f32.div",
    "f32.lt",
  ] {
    assert!(
      seen.contains(expected),
      "expected native WASM instruction `{expected}` in user functions; saw: {seen:?}"
    );
  }

  let metrics = run_wasm_main_f64(&wasm);
  // r1 = 55
  // r2 = 40 + 4 = 44
  // r3 = 1 + 3 + 1 = 5
  // r4 = 42 + 21 + 2 + 1 + 1 = 67 (10^18 + 42 exact in i64!)
  // r5 = 10 (loop crosses 2^53 = 9007199254740992 without losing precision!)
  // r6 = 1 + 5 + 7 = 13
  // r7 = ((2.0 * 1.0) / 0.5) + 1.0 = 5.0
  // total = 55 + 44 + 5 + 67 + 10 + 13 + 5 = 199.0
  assert_eq!(metrics.result, 199.0);
  assert_eq!(metrics.live_allocs, 0, "zero leaks");
  assert_eq!(metrics.total_allocs, 0, "zero heap allocations for native scalar numeric paths");
}

#[test]
fn perceus_buffer_byte_mixed_scalar_heap_union_zero_leak() {
  let snapshot_cirru = r#"
{} (:about "|BufferByte mixed scalar/heap union test") (:package |demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.unionbox/main!) (:mode :native) (:reload-fn 'demo.unionbox/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.unionbox
    %{} 'FileEntry
      :defs $ {}
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                describe $ fn (x)
                  fn-type $ Fn BufferByte $ -> String
                  match x
                    (Number n) (str |num: n)
                    (String s) (str |hex: s)
                a $ describe 10
                b $ describe |ff
              if (and (&= a |num:10) (&= b |hex:ff)) 1 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.unionbox
"#;
  let perceus = compile_snapshot_to_perceus(snapshot_cirru, "demo.unionbox", &["main!"]);
  let wasm = emit_perceus_program_to_wasm(
    &perceus,
    &PerceusWasmOptions {
      entry: Some(("demo.unionbox".to_owned(), "main!".to_owned())),
      ..Default::default()
    },
  )
  .expect("emit BufferByte union wasm");
  let metrics = run_wasm_main_f64(&wasm);
  assert_eq!(metrics.result, 1.0);
  assert_eq!(metrics.live_allocs, 0, "zero leaks for boxed union scalars and heap strings");
}

#[test]
fn perceus_parse_cirru_list_and_cirru_node_zero_leak() {
  let snapshot_cirru = r#"
{} (:about "|parse-cirru-list and CirruNode codec parity test") (:package |demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.cirrulist/main!) (:mode :native) (:reload-fn 'demo.cirrulist/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.cirrulist
    %{} 'FileEntry
      :defs $ {}
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                r1 $ &= ([] ([] |a |b)) (parse-cirru-list "|a b")
                r2 $ &= ([] ([] |a ([] |b |c) ([]))) (decode-map-as (parse-cirru-list "|a (b c) ()") (List CirruNode))
                r3 $ not (result:ok? (try-decode-map-as ([] |a 1) (List CirruNode)))
                r4 $ &= (Result :ok ([])) (| .parse-cirru-list)
                r5 $ &= (Result :ok ([] ([] |a "||quoted ) $ ,"))) ((str "|a " (char-from-code 34) "||quoted ) $ ," (char-from-code 34)) .parse-cirru-list)
                r6 $ &= (Result :ok ([] ([] |a ([] |b |c)))) ("|a $ b c" .parse-cirru-list)
                r7 $ &= (Result :ok ([] ([] |a ([] |b) |c))) ("|a\n  b\n  , c" .parse-cirru-list)
                r8 $ result:err? ("|a (b" .parse-cirru-list)
                r9 $ result:err? ((char-from-code 41) .parse-cirru-list)
                r10 $ &= ([] ([] |; |comment ([] |child)) ([] |a |b)) (parse-cirru-list "|; comment\n  child\na b")
              if (and r1 (and r2 (and r3 (and r4 (and r5 (and r6 (and r7 (and r8 (and r9 r10))))))))) 1 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.cirrulist
"#;
  let perceus = compile_snapshot_to_perceus(snapshot_cirru, "demo.cirrulist", &["main!"]);
  let wasm = emit_perceus_program_to_wasm(
    &perceus,
    &PerceusWasmOptions {
      entry: Some(("demo.cirrulist".to_owned(), "main!".to_owned())),
      ..Default::default()
    },
  )
  .expect("emit parse-cirru-list wasm");
  let metrics = run_wasm_main_f64(&wasm);
  assert_eq!(metrics.result, 1.0);
  assert_eq!(metrics.live_allocs, 0, "zero leaks on both :ok and :err parse-cirru-list paths");
}

#[test]
fn perceus_symbol_ref_debug_and_format_cirru_zero_leak() {
  let snapshot_cirru = r#"
{} (:about "|Wave 3 Symbol, Ref.debug, format-cirru, and format-cirru-one-liner zero-leak test") (:package |demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.wave3/main!) (:mode :native) (:reload-fn 'demo.wave3/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.wave3
    %{} 'FileEntry
      :defs $ {}
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                s1 $ to-symbol |ready
                s2 $ turn-symbol (str |al |pha)
                r1 $ ref 1
                tree $ assert-type ([] ([] |a ([] |b |c) ([] |d |e))) (List CirruNode)
                c1 $ &= |ready (to-string s1)
                c2 $ &= |'alpha (.debug s2)
                c3 $ &= -1 (.compare s2 'beta)
                c4 $ &= (hash 'alpha) (.hash s2)
                c5 $ &= "|do 'alpha" (trim (format-cirru-edn s2))
                c6 $ .starts-with? (.debug r1) "|(&ref "
                c7 $ &= "|\na (b c)\n  d e\n" (format-cirru tree)
                c8 $ &= "|\na (b c) (d e)\n" (format-cirru tree true)
                c9 $ &= "|defn (add (a b)) $ + a b" (format-cirru-one-liner ([] |defn ([] |add ([] |a |b)) ([] |+ |a |b)))
              if (and c1 (and c2 (and c3 (and c4 (and c5 (and c6 (and c7 (and c8 c9)))))))) 1 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.wave3
"#;
  let perceus = compile_snapshot_to_perceus(snapshot_cirru, "demo.wave3", &["main!"]);
  let wasm = emit_perceus_program_to_wasm(
    &perceus,
    &PerceusWasmOptions {
      entry: Some(("demo.wave3".to_owned(), "main!".to_owned())),
      ..Default::default()
    },
  )
  .expect("emit wave 3 wasm");
  let metrics = run_wasm_main_f64(&wasm);
  assert_eq!(metrics.result, 1.0);
  assert_eq!(
    metrics.live_allocs, 0,
    "zero leaks for Symbol, Ref.debug, format-cirru, and format-cirru-one-liner"
  );
}

#[test]
fn perceus_try_decode_map_as_wire_extra_keys_tag_priority_and_plain_map_parity_zero_leak() {
  let snapshot_cirru = r#"
{} (:about "|try-decode-map-as wire extra keys, tag priority, and plain Map parity") (:package |demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.decmap/main!) (:mode :native) (:reload-fn 'demo.decmap/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.decmap
    %{} 'FileEntry
      :defs $ {}
        'Status $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum Status (:idle) (:running Number)
          :examples $ []
          :schema $ quote EnumDef
        'Point $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Point (:x Number) (:y Number)
          :examples $ []
          :schema $ quote StructDef
        'Wrapper $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Wrapper (:pt Point)
          :examples $ []
          :schema $ quote StructDef
        'Record $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Record
            :name String
            :note $ Option String
            :status Status
            :tags $ Set Tag
            :pair $ Tuple String Number
            :scores $ Map String Number
          :examples $ []
          :schema $ quote StructDef
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                _t1 $ identical? :alpha :alpha
                _t2 $ identical? :beta :beta
                ; 1. JsonValue :object ignores unknown extra keys, handles Option/Enum/Set/Tuple/Map
                j-ok $ match (json:parse "|{\"name\":\"ada\",\"extra\":123,\"ignored\":{\"nested\":true},\"status\":[\"running\",7],\"tags\":[\"alpha\",\"beta\"],\"pair\":[\"k\",9],\"scores\":{\"m\":4}}")
                  (:ok doc)
                    match (try-decode-map-as doc demo.decmap/Record)
                      (:ok rec)
                        and
                          &= (:name rec) |ada
                          .none? (:note rec)
                          &= (:status rec) (Status :running 7)
                          &= (count (:tags rec)) 2
                          &= (&list:nth (:pair rec) 1) 9
                          &= (get (:scores rec) |m) (Option :some 4)
                      (:err _) false
                  (:err _) false
                ; 2. JsonValue :object rejects missing required field and wrong type
                j-missing $ match (json:parse "|{\"extra\":1}")
                  (:ok doc) (result:err? (try-decode-map-as doc demo.decmap/Point))
                  (:err _) false
                j-bad-type $ match (json:parse "|{\"x\":\"bad\",\"y\":2}")
                  (:ok doc) (result:err? (try-decode-map-as doc demo.decmap/Point))
                  (:err _) false
                ; 3. EdnValue :map ignores unknown extra keys (tag, string, and non-tag/string)
                e-extra $ match (edn:parse "|{} (:x 3) (:y 4) (:unknown 99) (|extra |skip) (123 |numkey)")
                  (:ok doc)
                    match (try-decode-map-as doc demo.decmap/Point)
                      (:ok pt) (and (&= (:x pt) 3) (&= (:y pt) 4))
                      (:err _) false
                  (:err _) false
                ; 4. EdnValue :map prefers :tag key over |string key regardless of entry order
                e-prio-1 $ EdnValue :map
                  {}
                    (EdnValue :tag |x) (EdnValue :number 10)
                    (EdnValue :string |x) (EdnValue :number 99)
                    (EdnValue :tag |y) (EdnValue :number 20)
                e-prio-2 $ EdnValue :map
                  {}
                    (EdnValue :string |x) (EdnValue :number 99)
                    (EdnValue :tag |x) (EdnValue :number 10)
                    (EdnValue :string |y) (EdnValue :number 20)
                e-prio-ok $ and
                  match (try-decode-map-as e-prio-1 demo.decmap/Point)
                    (:ok pt) (and (&= (:x pt) 10) (&= (:y pt) 20))
                    (:err _) false
                  match (try-decode-map-as e-prio-2 demo.decmap/Point)
                    (:ok pt) (and (&= (:x pt) 10) (&= (:y pt) 20))
                    (:err _) false
                ; 5. Symbol decoding from EdnValue :symbol succeeds; EdnValue :string / JsonValue :string fail
                sym-ok $ and
                  match (try-decode-map-as (EdnValue :symbol |ready) Symbol)
                    (:ok s) (&= s 'ready)
                    (:err _) false
                  result:err? (try-decode-map-as (EdnValue :string |ready) Symbol)
                  result:err? (try-decode-map-as (JsonValue :string |ready) Symbol)
                ; 6. Plain runtime Map -> Struct accepts exact fields, rejects undeclared extra keys, rejects missing required
                pm-ok $ match (try-decode-map-as ({} (:x 5) (:y 6)) demo.decmap/Point)
                  (:ok pt) (and (&= (:x pt) 5) (&= (:y pt) 6))
                  (:err _) false
                pm-extra-err $ result:err? (try-decode-map-as ({} (:x 5) (:y 6) (:z 7)) demo.decmap/Point)
                pm-missing-err $ result:err? (try-decode-map-as ({} (:x 5)) demo.decmap/Point)
                pm-wrong-ty-err $ result:err? (try-decode-map-as ({} (:x |bad) (:y |nope)) demo.decmap/Point)
                ; 7. Empty map {} -> Map Tag Number and nested plain Map -> Struct
                empty-map-ok $ match (try-decode-map-as ({}) (Map Tag Number))
                  (:ok m) (&= (count m) 0)
                  (:err _) false
                nested-pm-ok $ match (try-decode-map-as ({} (:pt ({} (:x 11) (:y 22)))) demo.decmap/Wrapper)
                  (:ok w) (and (&= (:x (:pt w)) 11) (&= (:y (:pt w)) 22))
                  (:err _) false
              &+ (if j-ok 1 0)
                &+ (if (and j-missing j-bad-type) 2 0)
                  &+ (if e-extra 4 0)
                    &+ (if e-prio-ok 8 0)
                      &+ (if sym-ok 16 0)
                        &+ (if (and pm-ok pm-extra-err pm-missing-err pm-wrong-ty-err) 32 0)
                          &+ (if (and empty-map-ok nested-pm-ok) 64 0) 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.decmap
"#;
  let perceus = compile_snapshot_to_perceus(snapshot_cirru, "demo.decmap", &["Status", "Point", "Wrapper", "Record", "main!"]);
  let wasm = emit_perceus_program_to_wasm(
    &perceus,
    &PerceusWasmOptions {
      entry: Some(("demo.decmap".to_owned(), "main!".to_owned())),
      ..Default::default()
    },
  )
  .expect("emit try-decode-map-as parity wasm");
  let metrics = run_wasm_main_f64(&wasm);
  assert_eq!(metrics.result, 127.0, "all 7 try-decode-map-as parity checks must pass");
  assert_eq!(metrics.live_allocs, 0, "zero leaks across all try-decode-map-as paths");
}

#[test]
fn perceus_union_and_recursive_datashape_codecs_zero_leak() {
  let snapshot_cirru = r#"
{} (:about "|Union and recursive DataShapeGraph codecs on WASM") (:package |demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.shapes/main!) (:mode :native) (:reload-fn 'demo.shapes/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.shapes
    %{} 'FileEntry
      :defs $ {}
        'Point $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Point (:x Number)
          :examples $ []
          :schema $ quote StructDef
        'ScalarOrList $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defunion ScalarOrList Number String (List Number)
          :examples $ []
          :schema $ quote UnionDef
        'StructOrMap $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defunion StructOrMap Point (Map Tag Number)
          :examples $ []
          :schema $ quote UnionDef
        'Holder $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Holder (:v ScalarOrList)
          :examples $ []
          :schema $ quote StructDef
        'Expr $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum Expr (:lit Number) (:add Expr Expr) (:list (List Expr))
          :examples $ []
          :schema $ quote EnumDef
        'Chain $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Chain (:head Number) (:tail (Option Chain))
          :examples $ []
          :schema $ quote StructDef
        'TreeVal $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defunion TreeVal String (List TreeVal)
          :examples $ []
          :schema $ quote UnionDef
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                _t $ identical? :a :a
                ; 1. Union via try-parse-cirru-edn-as (scalar, string, list, err, struct-vs-map)
                u-edn-num $ match (try-parse-cirru-edn-as "|42" demo.shapes/ScalarOrList)
                  (:ok v)
                    match v
                      (Number n) (&= n 42)
                      _ false
                  (:err _) false
                u-edn-str $ match (try-parse-cirru-edn-as "||hello" demo.shapes/ScalarOrList)
                  (:ok v)
                    match v
                      (String s) (&= s |hello)
                      _ false
                  (:err _) false
                u-edn-list $ match (try-parse-cirru-edn-as "|[] 1 2 3" demo.shapes/ScalarOrList)
                  (:ok v)
                    match v
                      (List xs) (&= xs ([] 1 2 3))
                      _ false
                  (:err _) false
                u-edn-err $ result:err? (try-parse-cirru-edn-as "|true" demo.shapes/ScalarOrList)
                u-edn-struct $ match (try-parse-cirru-edn-as "|%{} :Point (:x 10)" demo.shapes/StructOrMap)
                  (:ok v)
                    match v
                      (Point p) (&= (:x p) 10)
                      _ false
                  (:err _) false
                u-edn-map $ match (try-parse-cirru-edn-as "|{} (:a 7)" demo.shapes/StructOrMap)
                  (:ok v)
                    match v
                      (Map m) (&= (get m :a) (Option :some 7))
                      _ false
                  (:err _) false
                ; 2. Union via try-decode-map-as (JsonValue, EdnValue, plain Map, static scalar, inside Struct)
                u-jv-ok $ and
                  match (try-decode-map-as (JsonValue :number 9) demo.shapes/ScalarOrList)
                    (:ok v)
                      match v
                        (Number n) (&= n 9)
                        _ false
                    (:err _) false
                  match (try-decode-map-as (JsonValue :string |ok) demo.shapes/ScalarOrList)
                    (:ok v)
                      match v
                        (String s) (&= s |ok)
                        _ false
                    (:err _) false
                  result:err? (try-decode-map-as (JsonValue :bool true) demo.shapes/ScalarOrList)
                u-ev-ok $ match (try-decode-map-as (EdnValue :list ([] (EdnValue :number 4) (EdnValue :number 5))) demo.shapes/ScalarOrList)
                  (:ok v)
                    match v
                      (List xs) (&= xs ([] 4 5))
                      _ false
                  (:err _) false
                u-pm-ok $ and
                  match (try-decode-map-as ({} (:x 12)) demo.shapes/StructOrMap)
                    (:ok v)
                      match v
                        (Point p) (&= (:x p) 12)
                        _ false
                    (:err _) false
                  match (try-decode-map-as ({} (:a 8)) demo.shapes/StructOrMap)
                    (:ok v)
                      match v
                        (Map m) (&= (get m :a) (Option :some 8))
                        _ false
                    (:err _) false
                u-static-ok $ match (try-decode-map-as 77 demo.shapes/ScalarOrList)
                  (:ok v)
                    match v
                      (Number n) (&= n 77)
                      _ false
                  (:err _) false
                u-holder-ok $ match (json:parse "|{\"v\":\"wrapped\",\"extra\":1}")
                  (:ok doc)
                    match (try-decode-map-as doc demo.shapes/Holder)
                      (:ok h)
                        match (:v h)
                          (String s) (&= s |wrapped)
                          _ false
                      (:err _) false
                  (:err _) false
                ; 3. Union via encode-map-as -> EdnValue -> try-decode-map-as round-trip
                u-rt-ok $ and
                  match (try-decode-map-as 55 demo.shapes/ScalarOrList)
                    (:ok u-val-num)
                      let
                          u-enc-num $ assert-type (encode-map-as u-val-num demo.shapes/ScalarOrList) EdnValue
                        match (try-decode-map-as u-enc-num demo.shapes/ScalarOrList)
                          (:ok v)
                            match v
                              (Number n) (&= n 55)
                              _ false
                          (:err _) false
                    (:err _) false
                  match (try-decode-map-as |hi demo.shapes/ScalarOrList)
                    (:ok u-val-str)
                      let
                          u-enc-str $ assert-type (encode-map-as u-val-str demo.shapes/ScalarOrList) EdnValue
                        match (try-decode-map-as u-enc-str demo.shapes/ScalarOrList)
                          (:ok v)
                            match v
                              (String s) (&= s |hi)
                              _ false
                          (:err _) false
                    (:err _) false
                ; 4. Recursive Enum: try-parse-cirru-edn-as + try-decode-map-as + encode-map-as round-trip
                e0 $ Expr :add (Expr :lit 1) (Expr :list ([] (Expr :lit 2) (Expr :lit 3)))
                rec-enum-edn $ match (try-parse-cirru-edn-as "|%:: :Expr :add (%:: :Expr :lit 1) (%:: :Expr :list ([] (%:: :Expr :lit 2) (%:: :Expr :lit 3)))" demo.shapes/Expr)
                  (:ok e) (&= e e0)
                  (:err _) false
                rec-enum-jv $ match (json:parse "|[\"add\",[\"lit\",1],[\"list\",[[\"lit\",2],[\"lit\",3]]]]")
                  (:ok doc)
                    match (try-decode-map-as doc demo.shapes/Expr)
                      (:ok e) (&= e e0)
                      (:err _) false
                  (:err _) false
                rec-enum-enc $ assert-type (encode-map-as e0 demo.shapes/Expr) EdnValue
                rec-enum-rt $ match (try-decode-map-as rec-enum-enc demo.shapes/Expr)
                  (:ok e) (&= e e0)
                  (:err _) false
                ; 5. Recursive Struct: try-parse-cirru-edn-as + JsonValue with extra keys + encode-map-as round-trip
                c0 $ Chain :head 1 :tail (Option :some (Chain :head 2 :tail (Option :none)))
                rec-struct-edn $ match (try-parse-cirru-edn-as "|%{} :Chain (:head 1) (:tail (%:: :Option :some (%{} :Chain (:head 2) (:tail (%:: :Option :none)))))" demo.shapes/Chain)
                  (:ok c) (&= c c0)
                  (:err _) false
                rec-struct-jv $ match (json:parse "|{\"head\":1,\"extra\":true,\"tail\":{\"head\":2}}")
                  (:ok doc)
                    match (try-decode-map-as doc demo.shapes/Chain)
                      (:ok c) (&= c c0)
                      (:err _) false
                  (:err _) false
                rec-struct-enc $ encode-map-as c0 demo.shapes/Chain
                rec-struct-rt $ match (try-decode-map-as rec-struct-enc demo.shapes/Chain)
                  (:ok c) (&= c c0)
                  (:err _) false
                ; 6. Recursive Union: try-parse-cirru-edn-as + try-decode-map-as (JsonValue)
                rec-union-edn $ match (try-parse-cirru-edn-as "|[] |a ([] |b |c)" demo.shapes/TreeVal)
                  (:ok t)
                    match t
                      (List xs) (&= (count xs) 2)
                      _ false
                  (:err _) false
                rec-union-jv $ match (json:parse "|[\"a\",[\"b\",\"c\"]]")
                  (:ok doc)
                    match (try-decode-map-as doc demo.shapes/TreeVal)
                      (:ok t)
                        match t
                          (List xs) (&= (count xs) 2)
                          _ false
                      (:err _) false
                  (:err _) false
              &+ (if u-edn-num 1 0)
                &+ (if u-edn-str 2 0)
                  &+ (if u-edn-list 4 0)
                    &+ (if u-edn-err 8 0)
                      &+ (if u-edn-struct 16 0)
                        &+ (if u-edn-map 32 0)
                          &+ (if u-jv-ok 64 0)
                            &+ (if u-ev-ok 128 0)
                              &+ (if u-pm-ok 256 0)
                                &+ (if u-static-ok 512 0)
                                  &+ (if u-holder-ok 1024 0)
                                    &+ (if u-rt-ok 2048 0)
                                      &+ (if (and rec-enum-edn rec-enum-jv rec-enum-rt) 4096 0)
                                        &+ (if rec-struct-edn 8192 0)
                                          &+ (if rec-struct-jv 16384 0)
                                            &+ (if rec-struct-rt 32768 0)
                                              &+ (if (and rec-union-edn rec-union-jv) 65536 0) 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.shapes
"#;
  let perceus = compile_snapshot_to_perceus(
    snapshot_cirru,
    "demo.shapes",
    &[
      "Point",
      "ScalarOrList",
      "StructOrMap",
      "Holder",
      "Expr",
      "Chain",
      "TreeVal",
      "main!",
    ],
  );
  let wasm = emit_perceus_program_to_wasm(
    &perceus,
    &PerceusWasmOptions {
      entry: Some(("demo.shapes".to_owned(), "main!".to_owned())),
      ..Default::default()
    },
  )
  .expect("emit union and recursive datashape wasm");
  let metrics = run_wasm_main_f64(&wasm);
  assert_eq!(metrics.result, 131071.0, "all 17 union & recursive codec checks must pass");
  assert_eq!(
    metrics.live_allocs, 0,
    "zero leaks across union and recursive DataShapeGraph codecs"
  );
}

#[test]
fn perceus_nominal_struct_update_and_variadic_hof_zero_leak() {
  let snapshot_cirru = r#"
{} (:about "|Nominal struct update (present + missing field) and variadic HOF callbacks on WASM") (:package |demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.parity/main!) (:mode :native) (:reload-fn 'demo.parity/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.parity
    %{} 'FileEntry
      :defs $ {}
        'BoxedLabel $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct BoxedLabel (:label String) (:count Number)
          :examples $ []
          :schema $ quote StructDef
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                item $ BoxedLabel :label |hello :count 3
                updated-label $ update item :label (fn (s) (&str:concat s |!))
                updated-count $ update item :count (fn (n) (&+ n 4))
                skipped $ update item :missing (fn (s) (raise |should-not-run))
                sum-plus $ foldl ([] 1 2 3) 0 +
                mapped-plus $ map ([] 4 5) +
                folded-conj $ foldl ([] 1 2) ([]) conj
                folded-concat $ foldl ([] ([] 1) ([] 2)) ([]) concat
                mapped-str $ map ([] |a |b) str
              &+
                if (&= (:label updated-label) |hello!) 1 0
                &+
                  if (&= (:count updated-count) 7) 2 0
                  &+
                    if (&= (:label skipped) |hello) 4 0
                    &+
                      if (&= sum-plus 6) 8 0
                      &+
                        if (&= mapped-plus ([] 4 5)) 16 0
                        &+
                          if (&= folded-conj ([] 1 2)) 32 0
                          &+
                            if (&= folded-concat ([] 1 2)) 64 0
                            if (&= mapped-str ([] |a |b)) 128 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.parity
"#;
  let edn = cirru_edn::parse(snapshot_cirru).expect("parse snapshot");
  let mut snap = calcit_core::snapshot::load_snapshot_data(&edn, "calcit.cirru").expect("load snapshot");
  let core = calcit_core::load_core_snapshot().expect("load core snapshot");
  for (core_ns, file) in core.files {
    snap.files.entry(core_ns).or_insert(file);
  }
  let project_ns: HashSet<String> = HashSet::from(["demo.parity".to_owned()]);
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
  for def in ["BoxedLabel", "main!"] {
    preprocess::ensure_ns_def_compiled("demo.parity", def, &warnings, &CallStackList::default())
      .unwrap_or_else(|e| panic!("preprocess demo.parity/{def} failed: {e}"));
  }
  let compiled = program::clone_compiled_program_snapshot().expect("clone compiled snapshot");
  let typed = lower_compiled_program(&compiled, Some(&project_ns)).expect("lower to Typed Core IR");
  let prepared = prepare_typed_program_for_perceus(&typed).expect("prepare typed program for perceus");
  let perceus = lower_perceus_program(&prepared);
  verify_perceus_program(&perceus).expect("Perceus IR verification must succeed");
  let wasm = emit_perceus_program_to_wasm(
    &perceus,
    &PerceusWasmOptions {
      entry: Some(("demo.parity".to_owned(), "main!".to_owned())),
      ..Default::default()
    },
  )
  .expect("emit nominal struct update and variadic hof wasm");
  let metrics = run_wasm_main_f64(&wasm);
  assert_eq!(
    metrics.result, 255.0,
    "all 8 nominal struct update and variadic HOF checks must pass"
  );
  assert_eq!(
    metrics.live_allocs, 0,
    "zero leaks across nominal struct update and variadic HOF callbacks"
  );
}

#[test]
fn perceus_heterogeneous_union_map_parity_zero_leak() {
  let snapshot_cirru = r#"
{} (:about "|Heterogeneous Map<Tag, Union(BranchJoin ...)> boxing, get, formatting, decode-map-as, and encode-map-as parity on WASM") (:package |demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.union_map/main!) (:mode :native) (:reload-fn 'demo.union_map/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.union_map
    %{} 'FileEntry
      :defs $ {}
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                m $ assert-type ({} (:a 1) (:b |x)) (Map Tag Dynamic)
                got-a $ get m :a
                got-miss $ get m :missing
                decoded $ decode-map-as
                  {} (:code 200) (:message |ok) (:body ({} (:kind :json)))
                  RuntimeMapResponse (Map Tag Tag)
                nested $ decode-map-as
                  {} (:code 202) (:meta ({} (:kind :nested))) (:body ({} (:kind :json)))
                  RuntimeMapResponse (Map Tag Tag)
                full $ RuntimeMapResponse :code 202 :message (Some |ok) :body ({} (:kind :json)) :meta (Some (RuntimeMapMeta :kind :nested))
                encoded $ encode-map-as full (RuntimeMapResponse (Map Tag Tag))
                expected-map $ {} (:code 202) (:message |ok) (:body ({} (:kind :json))) (:meta ({} (:kind :nested)))
                roundtrip $ decode-map-as encoded (RuntimeMapResponse (Map Tag Tag))
                fmt-opt $ str got-a
                fmt-map $ str expected-map
              &+
                if (&= (Some 1) got-a) 1 0
                &+
                  if (&= None got-miss) 2 0
                  &+
                    if (and (&= 200 (:code decoded)) (&= (Some |ok) (:message decoded))) 4 0
                    &+
                      if (&= (Some (RuntimeMapMeta :kind :nested)) (:meta nested)) 8 0
                      &+
                        if (&= expected-map encoded) 16 0
                        &+
                          if (&= full roundtrip) 32 0
                          &+
                            if (&= fmt-opt "|(%:: 'Option 'some 1)") 64 0
                            if (&= fmt-map "|({} (:body ({} (:kind :json))) (:code 202) (:message |ok) (:meta ({} (:kind :nested))))") 128 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.union_map
"#;
  let perceus = compile_snapshot_to_perceus(snapshot_cirru, "demo.union_map", &["main!"]);
  let wasm = emit_perceus_program_to_wasm(
    &perceus,
    &PerceusWasmOptions {
      entry: Some(("demo.union_map".to_owned(), "main!".to_owned())),
      ..Default::default()
    },
  )
  .expect("emit heterogeneous union map parity wasm");
  let metrics = run_wasm_main_f64(&wasm);
  assert_eq!(
    metrics.result, 255.0,
    "all 8 heterogeneous union-map boxing, get, decode-map-as, encode-map-as, and formatting checks must pass"
  );
  assert_eq!(
    metrics.live_allocs, 0,
    "zero leaks across heterogeneous union-map boxing, codecs, equality, and formatting"
  );
}

#[test]
fn perceus_cirru_quote_lisp_format_and_turn_tag_zero_leaks() {
  let snapshot_cirru = r#"
{} (:about "|Perceus CirruQuote, format-to-lisp/to-lispy-string, and runtime to-tag parity") (:package |demo)
  :entries $ {} $ :default
    {} (:init-fn 'demo.wave4/main!) (:mode :native) (:modules $ []) (:reload-fn 'demo.wave4/main!)
      :type-slots $ {}
  :files $ {} $ 'demo.wave4
    %{} 'FileEntry
      :defs $ {}
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                q-leaf $ cirru-quote x
                q-list $ cirru-quote (a (b c))
                parsed $ parse-cirru "|a :b"
                line $ &cirru-nth parsed 0
                tok $ &cirru-nth line 1
                err-res $ (char-from-code 41) .parse-cirru
                ok-list $ .to-list line
                lisp-str $ format-to-lisp "|中文/😀"
                lisp-list $ format-to-lisp ([] 1 |a)
                lispy-list $ to-lispy-string ([] 1 |a)
                lispy-quote $ to-lispy-string (quote (+ 1 2))
                t-static $ to-tag |ready
                t-bmp $ &turn-tag (char-from-code 57344)
                t-astral $ &turn-tag |😀
                t-astral-2 $ &turn-tag |😀
                t-dyn-str $ to-string (&turn-tag |dyn-tag-x)
              +
                if (and (&= (Some |x) (.leaf-text q-leaf)) (.leaf? q-leaf) (not (.list? q-leaf))) 1 0
                if (and (.list? q-list) (&= None (.leaf-text q-list)) (&= :cirru-quote (&type-of parsed))) 2 0
                if (&= (Some |:b) (.leaf-text tok)) 4 0
                if (match ok-list ((:some rows) (&= 2 (count rows))) ((:none) false)) 8 0
                if (result:err? err-res) 16 0
                if (and (&= lisp-str "|\"|中文/\\u{1f600}\"") (&= lisp-list "|(1 |a)")) 32 0
                if (and (&= lispy-list "|([] 1 |a)") (&= lispy-quote "|([] '+ 1 2)")) 64 0
                if (and (&= :ready t-static) (&= t-astral t-astral-2) (&= -1 (&compare t-bmp t-astral)) (&= 1 (&compare t-astral t-bmp)) (&= 0 (&compare t-astral t-astral-2)) (&= t-dyn-str |dyn-tag-x)) 128 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.wave4
"#;
  let edn = cirru_edn::parse(snapshot_cirru).expect("parse snapshot");
  let mut snap = calcit_core::snapshot::load_snapshot_data(&edn, "calcit.cirru").expect("load snapshot");
  let core = calcit_core::load_core_snapshot().expect("load core snapshot");
  for (core_ns, file) in core.files {
    snap.files.entry(core_ns).or_insert(file);
  }
  let project_ns: HashSet<String> = HashSet::from(["demo.wave4".to_owned()]);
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
  preprocess::ensure_ns_def_compiled("demo.wave4", "main!", &warnings, &CallStackList::default()).expect("preprocess demo.wave4/main!");
  let compiled = program::clone_compiled_program_snapshot().expect("clone compiled snapshot");
  let typed = lower_compiled_program(&compiled, Some(&project_ns)).expect("lower to Typed Core IR");
  let prepared = prepare_typed_program_for_perceus(&typed).expect("prepare typed program for perceus");
  let perceus = lower_perceus_program(&prepared);
  verify_perceus_program(&perceus).expect("Perceus IR verification must succeed");
  let wasm = emit_perceus_program_to_wasm(
    &perceus,
    &PerceusWasmOptions {
      entry: Some(("demo.wave4".to_owned(), "main!".to_owned())),
      ..Default::default()
    },
  )
  .expect("emit wave4 parity wasm");
  let metrics = run_wasm_main_f64(&wasm);
  assert_eq!(
    metrics.result, 255.0,
    "all 8 CirruQuote, format-to-lisp, to-lispy-string, and runtime to-tag checks must pass"
  );
  assert_eq!(
    metrics.live_allocs, 0,
    "zero leaks across CirruQuote, format-to-lisp/to-lispy-string, and dynamic tag interning"
  );
}

#[test]
fn perceus_large_map_and_set_hash_index_cow_and_zero_leak() {
  let snapshot_cirru = r#"
{} (:about "|Large Map and Set open-addressed hash trailer + fused get/unwrap-or") (:package |demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.hashcoll/main!) (:mode :native) (:reload-fn 'demo.hashcoll/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.hashcoll
    %{} 'FileEntry
      :defs $ {}
        'build-num-map $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn build-num-map (n)
            loop ((i 0) (acc ({})))
              if (>= i n) acc
                recur (+ i 1) (.assoc acc (* i 64) (+ i 10))
          :examples $ []
          :schema $ quote $ Fn Number (-> (Map Number Number))
        'build-str-set $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn build-str-set (n)
            loop ((i 0) (acc (#{})))
              if (>= i n) acc
                recur (+ i 1) (.include acc (str |k- i))
          :examples $ []
          :schema $ quote $ Fn Number (-> (Set String))
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                ; 120 keys spaced by *64 to exercise bucket collisions across mask=255
                m0 $ build-num-map 120
                ; Shared persistent fork (`rc > 1`) + overwrite + dissoc + re-insert
                m1 $ .assoc (.dissoc m0 (* 15 64) (* 77 64)) (* 15 64) 9999 (* 30 64) 8888
                orig-ok $ and
                  &= (.unwrap-or (.get m0 (* 15 64)) -1) 25
                  &= (.unwrap-or (.get m0 (* 77 64)) -1) 87
                  &= (.unwrap-or (.get m0 (* 30 64)) -1) 40
                  &= (.unwrap-or (.get m0 999999) -1) -1
                fork-ok $ and
                  &= (.unwrap-or (.get m1 (* 15 64)) -1) 9999
                  &= (.unwrap-or (.get m1 (* 77 64)) -1) -1
                  &= (.unwrap-or (.get m1 (* 30 64)) -1) 8888
                  &= (.unwrap-or (.get m1 (* 119 64)) -1) 129
                  &= (count m0) 120
                  &= (count m1) 119
                s0 $ build-str-set 90
                s1 $ .include (.exclude s0 |k-18 |k-65) |k-18 |k-extra
                set-ok $ and
                  .includes? s0 |k-18
                  .includes? s0 |k-65
                  not (.includes? s0 |k-extra)
                  .includes? s1 |k-18
                  not (.includes? s1 |k-65)
                  .includes? s1 |k-extra
                  &= (count s0) 90
                  &= (count s1) 90
              +
                if orig-ok 1 0
                if fork-ok 2 0
                if set-ok 4 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.hashcoll
"#;
  let perceus = compile_snapshot_to_perceus(snapshot_cirru, "demo.hashcoll", &["build-num-map", "build-str-set", "main!"]);
  let wasm = emit_perceus_program_to_wasm(
    &perceus,
    &PerceusWasmOptions {
      entry: Some(("demo.hashcoll".to_owned(), "main!".to_owned())),
      ..Default::default()
    },
  )
  .expect("emit large hash collection wasm");
  let metrics = run_wasm_main_f64(&wasm);
  assert_eq!(
    metrics.result, 7.0,
    "large Map & Set hash index, collisions, dissoc, and rc>1 COW must pass"
  );
  assert_eq!(metrics.live_allocs, 0, "zero leaks across large Map & Set hash index operations");
  assert!(metrics.reuse_hits > 100, "in-place capacity reuse must trigger across loop builds");
}

#[test]
fn perceus_decode_map_as_static_incompatible_traps_and_zero_leaks() {
  let _guard = program::lock_program_test_state();
  let snapshot_cirru = r#"
{} (:about "|Perceus decode-map-as and try-decode-map-as runtime parity on statically incompatible inputs") (:package |demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.decparity/main!) (:mode :native) (:reload-fn 'demo.decparity/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.decparity
    %{} 'FileEntry
      :defs $ {}
        '*effects $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defref *effects 0
          :examples $ []
          :schema $ quote $ Ref Number
        'bump! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn bump! ()
            reset! *effects (&+ (deref *effects) 1)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'read-effects $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export read-effects () (deref *effects)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'trap-num-to-unit $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export trap-num-to-unit ()
            decode-map-as (bump!) 'Unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'trap-str-to-unit $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export trap-str-to-unit ()
            decode-map-as (do (bump!) (str |wrong- |unit)) 'Unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'trap-str-to-num $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export trap-str-to-num ()
            decode-map-as (do (bump!) (str |wrong- |num)) 'Number
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'trap-tuple-to-list $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export trap-tuple-to-list ()
            count $ decode-map-as ([] (bump!) (str |wrong- |elem)) (List Number)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'trap-num-overflow-int8 $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export trap-num-overflow-int8 ()
            decode-map-as (do (bump!) 200) 'Int8
          :examples $ []
          :schema $ quote $ Fn (-> Int8)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                e1 $ try-decode-map-as (bump!) 'Unit
                e2 $ try-decode-map-as (do (bump!) (str |wrong- |unit)) 'Unit
                e3 $ try-decode-map-as (do (bump!) (str |wrong- |num)) 'Number
                e4 $ try-decode-map-as ([] (bump!) (str |wrong- |elem)) (List Number)
                ok-opt $ decode-map-as (Some 9) (Option Number)
                ok-wrap $ decode-map-as 9 (Option Number)
                ok-i8 $ decode-map-as 42 'Int8
              +
                if (&= e1 (Result :err "|decode-map-as failed at $: expected &unit, got number")) 1 0
                if (&= e2 (Result :err "|decode-map-as failed at $: expected &unit, got string")) 2 0
                if (&= e3 (Result :err "|decode-map-as failed at $: expected number, got string")) 4 0
                if (&= e4 (Result :err "|decode-map-as failed at $[1]: expected number, got string")) 8 0
                if (and (&= ok-opt (Some 9)) (&= ok-wrap (Some 9)) (&= ok-i8 42)) 16 0
                if (&= (deref *effects) 4) 32 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.decparity
"#;
  let perceus = compile_snapshot_to_perceus(
    snapshot_cirru,
    "demo.decparity",
    &[
      "*effects",
      "bump!",
      "read-effects",
      "trap-num-to-unit",
      "trap-str-to-unit",
      "trap-str-to-num",
      "trap-tuple-to-list",
      "trap-num-overflow-int8",
      "main!",
    ],
  );
  let wasm = emit_perceus_program_to_wasm(
    &perceus,
    &PerceusWasmOptions {
      entry: Some(("demo.decparity".to_owned(), "main!".to_owned())),
      ..Default::default()
    },
  )
  .expect("emit decode-map-as static incompatible parity wasm");

  let engine = Engine::default();
  let module = WasmModule::new(&engine, &wasm).expect("compile wasm module in wasmtime");
  let mut store = Store::new(&engine, ());
  let instance = Instance::new(&mut store, &module, &[]).expect("instantiate wasm module");

  let main_res = instance
    .get_typed_func::<(), f64>(&mut store, "main")
    .expect("get main")
    .call(&mut store, ())
    .expect("run main");
  assert_eq!(main_res, 63.0, "all try-decode-map-as & valid decode-map-as checks must pass");

  let mut expected_effects = 4.0;
  for (export_name, is_i32_ret) in [
    ("trap-num-to-unit", true),
    ("trap-str-to-unit", true),
    ("trap-str-to-num", false),
    ("trap-tuple-to-list", false),
    ("trap-num-overflow-int8", false),
  ] {
    if is_i32_ret {
      instance
        .get_typed_func::<(), i32>(&mut store, export_name)
        .unwrap_or_else(|e| panic!("get {export_name}: {e}"))
        .call(&mut store, ())
        .expect_err(&format!("{export_name} must trap at runtime"));
    } else {
      instance
        .get_typed_func::<(), f64>(&mut store, export_name)
        .unwrap_or_else(|e| panic!("get {export_name}: {e}"))
        .call(&mut store, ())
        .expect_err(&format!("{export_name} must trap at runtime"));
    }
    expected_effects += 1.0;
    let effects = instance
      .get_typed_func::<(), f64>(&mut store, "read-effects")
      .expect("get read-effects")
      .call(&mut store, ())
      .expect("call read-effects");
    assert_eq!(
      effects, expected_effects,
      "{export_name} must evaluate its input expression before trapping"
    );
  }

  let live_allocs = instance
    .get_typed_func::<(), i32>(&mut store, "__perceus_live_allocs")
    .expect("get __perceus_live_allocs")
    .call(&mut store, ())
    .expect("call __perceus_live_allocs");
  // Only the global `*effects` Ref cell remains allocated in module globals (0 heap payload leaks).
  assert!(
    live_allocs <= 1,
    "trapping and non-trapping decode-map-as calls must drop temporary heap inputs before trapping, got live_allocs={live_allocs}"
  );
}

#[test]
fn perceus_loop_lift_and_bounded_i64_fast_loop_parity_and_fallbacks() {
  let snapshot_cirru = r#"
{} (:about "|Lifted loop IIFEs + bounded I64S fast-loop parity and f64 fallbacks") (:package |demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.looplift/main!) (:mode :native) (:reload-fn 'demo.looplift/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.looplift
    %{} 'FileEntry
      :defs $ {}
        'sum-mod $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn sum-mod (n)
            loop ((i 0) (acc 0))
              if (>= i n) acc
                recur (+ i 1) (.rem (+ acc (* i 3) 1) 1000000007)
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'echo-acc $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn echo-acc (n init-acc)
            loop ((i 0) (acc init-acc))
              if (>= i n) acc
                recur (+ i 1) (+ acc 1)
          :examples $ []
          :schema $ quote $ Fn Number Number (-> Number)
        'countdown-span $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn countdown-span (hi lo)
            loop ((cur hi) (steps 0))
              if (<= cur lo) steps
                recur (- cur 1) (+ steps 1)
          :examples $ []
          :schema $ quote $ Fn Number Number (-> Number)
        'sum-captured-list $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn sum-captured-list (xs scale)
            loop ((i 0) (acc 0))
              if (>= i (count xs)) acc
                recur (+ i 1) (+ acc (* (count xs) scale))
          :examples $ []
          :schema $ quote $ Fn (List Number) Number (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                ok-int $ &= (sum-mod 1000) 1499500
                ok-zero-neg $ and (&= (sum-mod 0) 0) (&= (sum-mod -5) 0)
                neg-z $ echo-acc 0 (- 0.0)
                ok-neg-zero $ < (/ 1.0 neg-z) 0.0
                ok-frac $ &= (sum-mod 3.5) 22
                ok-large $ &= (countdown-span 33554440 33554435) 5
                xs $ [] 10 20 30 40
                ok-cap $ and (&= (sum-captured-list xs 3) 48) (&= (count xs) 4)
              +
                if ok-int 1 0
                if ok-zero-neg 2 0
                if ok-neg-zero 4 0
                if ok-frac 8 0
                if ok-large 16 0
                if ok-cap 32 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.looplift
"#;
  let wasm = compile_snapshot_to_full_perceus_wasm(
    snapshot_cirru,
    "demo.looplift",
    &["sum-mod", "echo-acc", "countdown-span", "sum-captured-list", "main!"],
  );
  let metrics = run_wasm_main_f64(&wasm);
  assert_eq!(
    metrics.result, 63.0,
    "integer fast-path, zero/negative, -0.0 preservation, fractional bound, >2^25 fallback, and borrowed-capture loop lift must all pass"
  );
  assert_eq!(metrics.live_allocs, 0, "zero leaks across lifted loops");
  assert_eq!(
    metrics.total_allocs, 1,
    "lifted loops must allocate zero heap closures (only the 1 test list `xs` may allocate)"
  );
}

#[test]
fn perceus_inline_small_struct_reuse_unique_and_shared_alias_zero_leaks() {
  let snapshot_cirru = r#"
{} (:about "|Inline small-struct DropReuse/ReuseAlloc for scalar & heap fields under rc==1 and rc>1") (:package |demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.reuse_inline/main!) (:mode :native) (:reload-fn 'demo.reuse_inline/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.reuse_inline
    %{} 'FileEntry
      :defs $ {}
        'Vec3 $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Vec3 (:x Number) (:y Number) (:z Number)
          :examples $ []
          :schema nil
        'LabeledBox $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct LabeledBox
            :label String
            :items $ List Number
            :score Number
          :examples $ []
          :schema nil
        'step-vec $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn step-vec (v delta)
            Vec3 :x (+ (:x v) delta) :y (+ (:y v) (* delta 2)) :z (+ (:z v) 1)
          :examples $ []
          :schema $ quote $ Fn Vec3 Number (-> Vec3)
        'rebuild-box $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn rebuild-box (b next-label next-score)
            let
                prev-n $ count (:items b)
              LabeledBox :label next-label :items ([] next-score (+ next-score prev-n)) :score next-score
          :examples $ []
          :schema $ quote $ Fn LabeledBox String Number (-> LabeledBox)
        'bump-box-score $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn bump-box-score (b delta)
            let
                next-sc $ + (:score b) delta
                next-lbl $ str (:label b) |!
              assoc (assoc b :score next-sc) :label next-lbl
          :examples $ []
          :schema $ quote $ Fn LabeledBox Number (-> LabeledBox)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                ; 1. Unique rc==1 loop reuse on scalar struct
                v-loop $ loop ((i 0) (v (Vec3 :x 1 :y 2 :z 3)))
                  if (>= i 20) v
                    recur (+ i 1) (step-vec v 5)
                ok-v-loop $ and (&= (:x v-loop) 101) (&= (:y v-loop) 202) (&= (:z v-loop) 23)
                ; 2. Shared rc>1 alias on scalar struct must NOT mutate v-orig
                v-orig $ Vec3 :x 10 :y 20 :z 30
                v-next $ step-vec v-orig 7
                ok-v-shared $ and (&= (:x v-orig) 10) (&= (:y v-orig) 20) (&= (:z v-orig) 30) (&= (:x v-next) 17) (&= (:y v-next) 34) (&= (:z v-next) 31)
                ; 3. Unique rc==1 loop reuse on heap-bearing struct (both StructConstruct and StructUpdate)
                b-loop $ loop ((i 0) (b (LabeledBox :label (str |seed- 0) :items ([] 1 2 3) :score 0)))
                  if (>= i 8) b
                    recur (+ i 1) (bump-box-score (rebuild-box b (str |iter- i) (* i 10)) 1)
                ok-b-loop $ and (&= (:label b-loop) |iter-7!) (&= (:score b-loop) 71) (&= (count (:items b-loop)) 2)
                ; 4. Shared rc>1 alias on heap-bearing struct must keep original heap fields intact
                b-orig $ LabeledBox :label (str |orig-box) :items ([] 9 8 7) :score 42
                b-rebuilt $ rebuild-box b-orig (str |cloned-box) 99
                b-bumped $ bump-box-score b-orig 8
                ok-b-shared $ and
                  &= (:label b-orig) |orig-box
                  &= (count (:items b-orig)) 3
                  &= (:score b-orig) 42
                  &= (:label b-rebuilt) |cloned-box
                  &= (:score b-rebuilt) 99
                  &= (:label b-bumped) |orig-box!
                  &= (count (:items b-bumped)) 3
                  &= (:score b-bumped) 50
              +
                if ok-v-loop 1 0
                if ok-v-shared 2 0
                if ok-b-loop 4 0
                if ok-b-shared 8 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.reuse_inline
"#;
  let wasm = compile_snapshot_to_full_perceus_wasm(
    snapshot_cirru,
    "demo.reuse_inline",
    &["Vec3", "LabeledBox", "step-vec", "rebuild-box", "bump-box-score", "main!"],
  );
  let metrics = run_wasm_main_f64(&wasm);
  assert_eq!(
    metrics.result, 15.0,
    "scalar and heap-field struct reuse under both rc==1 and shared rc>1 aliases must preserve values"
  );
  assert_eq!(
    metrics.live_allocs, 0,
    "zero leaks when overwriting heap fields in place (rc==1) and cloning unchanged heap fields (rc>1)"
  );
  assert!(
    metrics.reuse_hits >= 16,
    "expected >= 16 in-place heap-bearing small-struct reuse hits (with scalar Vec3 loop unboxed into registers via SROA), got {}",
    metrics.reuse_hits
  );
}

#[test]
fn perceus_list_filter_map_fold_inline_lambda_pipeline_unique_and_shared() {
  let snapshot_cirru = r#"
{} (:about "|Inline non-capturing lambdas in List .filter / .map / .fold under rc==1 and rc>1") (:package |demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.hof_inline/main!) (:mode :native) (:reload-fn 'demo.hof_inline/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.hof_inline
    %{} 'FileEntry
      :defs $ {}
        'run-pipeline $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn run-pipeline (xs)
            let
                evens $ .filter xs $ fn (x) (&= (.rem x 2) 0)
                mapped $ .map evens $ fn (x) (+ (* x 3) 1)
              .fold mapped 0 $ fn (acc x) (+ acc x)
          :examples $ []
          :schema $ quote $ Fn (List Number) (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                ; Unique rc==1 input list
                r1 $ run-pipeline ([] 0 1 2 3 4 5)
                ; Shared rc>1 input list (retained and inspected afterwards)
                shared $ [] 2 3 4 5 6
                r2 $ run-pipeline shared
                still-ok $ and (&= (count shared) 5) (&= (.unwrap-or (.get shared 0) -1) 2) (&= (.unwrap-or (.get shared 4) -1) 6)
              +
                if (&= r1 21) 1 0
                if (&= r2 39) 2 0
                if still-ok 4 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.hof_inline
"#;
  let wasm = compile_snapshot_to_full_perceus_wasm(snapshot_cirru, "demo.hof_inline", &["run-pipeline", "main!"]);
  let metrics = run_wasm_main_f64(&wasm);
  assert_eq!(
    metrics.result, 7.0,
    "inline .filter/.map/.fold pipeline must match on unique and shared lists"
  );
  assert_eq!(metrics.live_allocs, 0, "zero leaks across inline .filter/.map/.fold pipeline");
}

#[test]
fn perceus_inlined_helper_struct_sroa_zero_alloc_and_aliased_caller_immutability() {
  let snapshot_cirru = r#"
{} (:about "|Inlined helper + loop struct SROA + chained rc==1 reuse vs rc>1 aliased immutability") (:package |demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.sroa_struct/main!) (:mode :native) (:reload-fn 'demo.sroa_struct/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.sroa_struct
    %{} 'FileEntry
      :defs $ {}
        'Particle $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Particle (:x Number) (:y Number) (:z Number) (:vx Number) (:vy Number) (:vz Number)
          :examples $ []
          :schema nil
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
        'advance-from-base $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn advance-from-base (base n)
            loop ((i 0) (p base))
              if (>= i n) p
                recur (+ i 1) (step-particle p i)
          :examples $ []
          :schema $ quote $ Fn Particle Number (-> Particle)
        'step-chain-three $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn step-chain-three (p)
            let
                p1 $ step-particle p 0
                p2 $ step-particle p1 1
              step-particle p2 2
          :examples $ []
          :schema $ quote $ Fn Particle (-> Particle)
        'map-single-lookup-from-base $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn map-single-lookup-from-base (base n)
            loop ((i 0) (acc base))
              if (>= i n) acc
                let
                    k $ .rem (* i 17) 32
                    prev $ .unwrap-or (.get acc k) 0
                    next-v $ .rem (+ prev i 1) 1000000007
                  recur (+ i 1) (.assoc acc k next-v)
          :examples $ []
          :schema $ quote $ Fn (Map Number Number) Number (-> (Map Number Number))
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                ; 1. Pure scalarized loop checksum (0 heap allocations across 1,000 steps!)
                chk $ struct-update 1000
                ok-chk $ &= chk 3128822
                ; 2. Aliased struct passed into SROA loop (both n=0 and n=5) must preserve caller struct
                orig $ Particle :x 10 :y 20 :z 30 :vx 1 :vy 2 :vz 3
                zero-step $ advance-from-base orig 0
                five-step $ advance-from-base orig 5
                ok-orig-intact $ and
                  &= (:x orig) 10
                  &= (:y orig) 20
                  &= (:z orig) 30
                  &= (:vx orig) 1
                  &= (:x zero-step) 10
                  &= (:x five-step) 35
                ; 3. Non-loop chained helper calls: unique rc==1 reuses in-place; shared rc>1 preserves orig
                unique-res $ step-chain-three (Particle :x 1 :y 2 :z 3 :vx 4 :vy 5 :vz 6)
                shared-res $ step-chain-three orig
                ok-chain $ and
                  &= (:x orig) 10
                  &= (:y orig) 20
                  &= (:x unique-res) 19
                  &= (:x shared-res) 19
                ; 4. Dominated map single-lookup cache preserves aliased base map immutability
                m-orig $ {} (0 500)
                m-next $ map-single-lookup-from-base m-orig 64
                ok-map $ and
                  &= (.unwrap-or (.get m-orig 0) -1) 500
                  &= (.unwrap-or (.get m-orig 17) -1) -1
                  &= (.unwrap-or (.get m-next 0) -1) 534
                  &= (.unwrap-or (.get m-next 17) -1) 36
              +
                if ok-chk 1 0
                if ok-orig-intact 2 0
                if ok-chain 4 0
                if ok-map 8 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.sroa_struct
"#;
  let wasm = compile_snapshot_to_full_perceus_wasm(
    snapshot_cirru,
    "demo.sroa_struct",
    &[
      "Particle",
      "step-particle",
      "struct-update",
      "advance-from-base",
      "step-chain-three",
      "map-single-lookup-from-base",
      "main!",
    ],
  );

  // Verify `struct-update` alone runs with literal 0 heap allocations and 0 leaks.
  {
    let engine = Engine::default();
    let module = WasmModule::new(&engine, &wasm).expect("compile wasm");
    let mut store = Store::new(&engine, ());
    let instance = Instance::new(&mut store, &module, &[]).expect("instantiate");
    let struct_update_fn = instance
      .get_typed_func::<f64, f64>(&mut store, "demo.sroa_struct/struct-update")
      .expect("get struct-update");
    let total_fn = instance
      .get_typed_func::<(), i32>(&mut store, "__perceus_total_allocs")
      .expect("get total_allocs");
    let live_fn = instance
      .get_typed_func::<(), i32>(&mut store, "__perceus_live_allocs")
      .expect("get live_allocs");

    let res = struct_update_fn.call(&mut store, 1000.0).expect("call struct-update");
    assert_eq!(res, 3_128_822.0);
    assert_eq!(live_fn.call(&mut store, ()).unwrap(), 0, "zero leaks in struct-update");
    assert_eq!(
      total_fn.call(&mut store, ()).unwrap(),
      0,
      "SROA scalarized struct-update(1000) must perform 0 heap allocations"
    );
    // Fractional iteration count falls back cleanly to f64 loop path without losing parity (3 steps: 19 + 32 + 45 = 96).
    let res_frac = struct_update_fn.call(&mut store, 2.5).expect("call struct-update fractional");
    assert_eq!(res_frac, 96.0);
    assert_eq!(live_fn.call(&mut store, ()).unwrap(), 0);
  }

  let metrics = run_wasm_main_f64(&wasm);
  assert_eq!(metrics.result, 15.0, "all SROA, chained reuse, and aliased caller checks must pass");
  assert_eq!(metrics.live_allocs, 0, "zero leaks across unique and aliased struct/map paths");
  assert!(
    metrics.reuse_hits >= 5,
    "chained non-loop step-chain-three must hit in-place struct reuse when rc==1, got {}",
    metrics.reuse_hits
  );
}

#[test]
fn perceus_safe_int_rem_fast_paths_preserve_exact_traps_on_invalid_f64_inputs() {
  let snapshot_cirru = r#"
{} (:about "|Safe-int .rem fast paths preserve traps on fractional, NaN, Inf, 0 divisor, and > MAX_SAFE_INTEGER") (:package |demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.rem_traps/main!) (:mode :native) (:reload-fn 'demo.rem_traps/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.rem_traps
    %{} 'FileEntry
      :defs $ {}
        'rem-const $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn rem-const (x)
            .rem x 1000000007
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'rem-dyn $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn rem-dyn (x y)
            .rem x y
          :examples $ []
          :schema $ quote $ Fn Number Number (-> Number)
        'rem-eq-zero $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn rem-eq-zero (x)
            if (&= (.rem x 2) 0) 1 0
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'rem-chained-overflow $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn rem-chained-overflow (x y)
            let
                a $ .rem x 1000000007
                b $ .rem y 1000000007
              ; Product of two ~10^9 remainders (~10^18) exceeds MAX_SAFE_INTEGER (2^53 - 1) and MUST trap!
              .rem (* a b) 1000000007
          :examples $ []
          :schema $ quote $ Fn Number Number (-> Number)
        'rem-chained-safe $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn rem-chained-safe (x y)
            let
                a $ .rem x 1000000007
                b $ .rem y 1000000007
              .rem (+ a b 5) 1000000007
          :examples $ []
          :schema $ quote $ Fn Number Number (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            rem-chained-safe 1000000000 1000000000
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.rem_traps
"#;
  let wasm = compile_snapshot_to_full_perceus_wasm(
    snapshot_cirru,
    "demo.rem_traps",
    &[
      "rem-const",
      "rem-dyn",
      "rem-eq-zero",
      "rem-chained-overflow",
      "rem-chained-safe",
      "main!",
    ],
  );

  let engine = Engine::default();
  let module = WasmModule::new(&engine, &wasm).expect("compile wasm");
  let mut store = Store::new(&engine, ());
  let instance = Instance::new(&mut store, &module, &[]).expect("instantiate");
  let rem_const = instance
    .get_typed_func::<f64, f64>(&mut store, "demo.rem_traps/rem-const")
    .expect("rem-const");
  let rem_dyn = instance
    .get_typed_func::<(f64, f64), f64>(&mut store, "demo.rem_traps/rem-dyn")
    .expect("rem-dyn");
  let rem_eq_zero = instance
    .get_typed_func::<f64, f64>(&mut store, "demo.rem_traps/rem-eq-zero")
    .expect("rem-eq-zero");
  let rem_chained_overflow = instance
    .get_typed_func::<(f64, f64), f64>(&mut store, "demo.rem_traps/rem-chained-overflow")
    .expect("rem-chained-overflow");
  let rem_chained_safe = instance
    .get_typed_func::<(f64, f64), f64>(&mut store, "demo.rem_traps/rem-chained-safe")
    .expect("rem-chained-safe");

  // Exact safe integer boundaries (`±(2^53 - 1)`) and `-0.0` must succeed:
  assert_eq!(rem_const.call(&mut store, 9_007_199_254_740_991.0).unwrap(), 191_690_598.0);
  assert_eq!(rem_const.call(&mut store, -9_007_199_254_740_991.0).unwrap(), -191_690_598.0);
  assert_eq!(rem_const.call(&mut store, -0.0).unwrap(), 0.0);
  assert_eq!(rem_eq_zero.call(&mut store, 42.0).unwrap(), 1.0);
  assert_eq!(rem_eq_zero.call(&mut store, -43.0).unwrap(), 0.0);
  assert_eq!(
    rem_chained_safe.call(&mut store, (1_000_000_000.0, 1_000_000_000.0)).unwrap(),
    999_999_998.0
  );

  // Fractional, NaN, ±Infinity, and > MAX_SAFE_INTEGER (`±2^53`) MUST trap across all fast paths:
  for bad in [
    1.5,
    -1.5,
    f64::NAN,
    f64::INFINITY,
    f64::NEG_INFINITY,
    9_007_199_254_740_992.0,
    -9_007_199_254_740_992.0,
    1e20,
  ] {
    assert!(rem_const.call(&mut store, bad).is_err(), "rem-const must trap on {bad}");
    assert!(rem_dyn.call(&mut store, (bad, 7.0)).is_err(), "rem-dyn dividend must trap on {bad}");
    assert!(rem_dyn.call(&mut store, (7.0, bad)).is_err(), "rem-dyn divisor must trap on {bad}");
    assert!(rem_eq_zero.call(&mut store, bad).is_err(), "rem-eq-zero must trap on {bad}");
  }
  assert!(rem_dyn.call(&mut store, (7.0, 0.0)).is_err(), "rem-dyn must trap on zero divisor");
  assert!(rem_dyn.call(&mut store, (7.0, -0.0)).is_err(), "rem-dyn must trap on -0.0 divisor");
  assert!(
    rem_chained_overflow.call(&mut store, (1_000_000_000.0, 1_000_000_000.0)).is_err(),
    "rem-chained-overflow must trap when product of proven safe-int remainders exceeds MAX_SAFE_INTEGER"
  );
}

#[test]
fn name_section_populates_all_functions_in_ascending_order_and_produces_readable_wasmtime_backtraces() {
  let snapshot_cirru = r#"
{} (:package |demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.trace/main!) (:mode :native) (:reload-fn 'demo.trace/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.trace
    %{} 'FileEntry
      :defs $ {}
        'inner-boom! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn inner-boom! (x)
            if (> x 1)
              inner-boom! (- x 1)
              if (= x 1)
                raise |intentional-trap
                , 0
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'oob-probe $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn oob-probe (idx)
            &list:nth ([] 10 20) idx
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'outer-caller $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn outer-caller (n)
            let
                run-cb $ fn (v)
                  fn-type $ Fn Number (-> Number)
                  inner-boom! (+ v n)
              run-cb 1
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.trace
"#;
  let wasm =
    compile_snapshot_to_full_perceus_wasm(snapshot_cirru, "demo.trace", &["inner-boom!", "oob-probe", "outer-caller", "main!"]);

  // 1. Validate with `wasmparser::Validator` and inspect `name` custom section.
  wasmparser::Validator::new()
    .validate_all(&wasm)
    .expect("wasmparser must validate complete NameSection");

  let mut total_funcs: u32 = 0;
  let mut fn_names: Vec<(u32, String)> = Vec::new();
  for payload in wasmparser::Parser::new(0).parse_all(&wasm) {
    match payload.expect("parse payload") {
      wasmparser::Payload::ImportSection(reader) => {
        for imp in reader.into_imports() {
          if matches!(imp.expect("import").ty, wasmparser::TypeRef::Func(_)) {
            total_funcs += 1;
          }
        }
      }
      wasmparser::Payload::FunctionSection(reader) => {
        total_funcs += reader.count();
      }
      wasmparser::Payload::CustomSection(sec) if sec.name() == "name" => {
        let name_reader = wasmparser::NameSectionReader::new(wasmparser::BinaryReader::new(sec.data(), sec.data_offset()));
        for sub in name_reader {
          if let wasmparser::Name::Function(map) = sub.expect("name subsection") {
            let mut prev_idx: Option<u32> = None;
            for naming in map {
              let naming = naming.expect("naming entry");
              if let Some(prev) = prev_idx {
                assert!(
                  naming.index > prev,
                  "NameSection function indices must be strictly ascending: {} <= {}",
                  naming.index,
                  prev
                );
              }
              prev_idx = Some(naming.index);
              fn_names.push((naming.index, naming.name.to_owned()));
            }
          }
        }
      }
      _ => {}
    }
  }

  assert_eq!(
    fn_names.len() as u32,
    total_funcs,
    "every function in the module must have a NameSection entry"
  );
  let names_only: Vec<&str> = fn_names.iter().map(|(_, n)| n.as_str()).collect();
  assert!(
    names_only.contains(&"demo.trace/inner-boom!"),
    "missing inner-boom!: {names_only:?}"
  );
  assert!(
    names_only.contains(&"demo.trace/outer-caller"),
    "missing outer-caller: {names_only:?}"
  );
  assert!(
    names_only.iter().any(|n| n.starts_with("demo.trace/outer-caller$closure_")),
    "missing lifted closure name: {names_only:?}"
  );
  assert!(
    names_only.contains(&"&list:nth: index out of bounds"),
    "must preserve FN_LIST_BOUNDS_TRAP name: {names_only:?}"
  );

  // 2. Verify Wasmtime trap backtraces include readable `<ns>/<def>` names AND `&list:nth: index out of bounds`!
  let mut config = wasmtime::Config::new();
  config.wasm_backtrace_details(wasmtime::WasmBacktraceDetails::Enable);
  let engine = Engine::new(&config).expect("engine with backtraces");
  let module = WasmModule::new(&engine, &wasm).expect("compile wasm");
  let mut store = Store::new(&engine, ());
  let instance = Instance::new(&mut store, &module, &[]).expect("instantiate");

  let outer = instance
    .get_typed_func::<f64, f64>(&mut store, "demo.trace/outer-caller")
    .expect("outer-caller");
  let err = outer.call(&mut store, 5.0).expect_err("outer-caller must trap");
  let bt = format!("{err:?}");
  assert!(
    bt.contains("demo.trace/inner-boom!") && bt.contains("demo.trace/outer-caller"),
    "expected readable `<ns>/<def>` frames in Wasmtime trap backtrace, got:\n{bt}"
  );

  let oob = instance
    .get_typed_func::<f64, f64>(&mut store, "demo.trace/oob-probe")
    .expect("oob-probe");
  let oob_err = oob.call(&mut store, 99.0).expect_err("oob-probe must trap");
  let oob_bt = format!("{oob_err:?}");
  assert!(
    oob_bt.contains("&list:nth: index out of bounds") && oob_bt.contains("demo.trace/oob-probe"),
    "expected both bounds trap helper name and caller `<ns>/<def>` in Wasmtime backtrace, got:\n{oob_bt}"
  );
}

#[test]
fn perceus_bitwise_chain_unboxing_and_bitwise_bounded_recur_loop() {
  let snapshot_cirru = r#"
{} (:about "|Chained bitwise unboxing and bitwise-bounded recur loop promotion") (:package |demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.bitloop/main!) (:mode :native) (:reload-fn 'demo.bitloop/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.bitloop
    %{} 'FileEntry
      :defs $ {}
        'mix-loop $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn mix-loop (i n state)
            if (< i n)
              let
                  a $ bit-xor state i
                  b $ bit-imul a 2246822519
                  c $ bit-xor b (bit-ushr b 13)
                  d $ bit-ushr (bit-imul c 3266489917) 0
                recur (+ i 1) n d
              , state
          :examples $ []
          :schema $ quote $ Fn Number Number Number (-> Number)
        'chain-ops $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn chain-ops (x)
            bit-ushr
              bit-xor
                bit-or (bit-shl x 5) (bit-shr x 3)
                bit-and (bit-not x) 2863311530
              , 0
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            mix-loop 0 256 2166136261
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.bitloop
"#;

  let wasm = compile_snapshot_to_full_perceus_wasm(snapshot_cirru, "demo.bitloop", &["mix-loop", "chain-ops", "main!"]);

  // Verify the compiled WASM module uses the widened `i64.trunc_sat_f64_s` entry guard
  // for `mix-loop`'s bitwise-bounded `state` parameter.
  let mut saw_i64_trunc_sat = false;
  for payload in wasmparser::Parser::new(0).parse_all(&wasm) {
    if let Ok(wasmparser::Payload::CodeSectionEntry(body)) = payload {
      let mut reader = body.get_operators_reader().expect("ops reader");
      while !reader.eof() {
        if let Ok(wasmparser::Operator::I64TruncSatF64S) = reader.read() {
          saw_i64_trunc_sat = true;
        }
      }
    }
  }
  assert!(
    saw_i64_trunc_sat,
    "expected widened I64TruncSatF64S entry guard for bitwise-bounded recur parameter"
  );

  // Reference computation in Rust u32/i32 arithmetic.
  let ref_mix = |n: u32, init: u32| -> f64 {
    let mut state = init;
    for i in 0..n {
      let a = (state as i32) ^ (i as i32);
      let b = a.wrapping_mul(2246822519_u32 as i32);
      let c = b ^ (((b as u32) >> 13) as i32);
      let d = (c.wrapping_mul(3266489917_u32 as i32)) as u32;
      state = d;
    }
    f64::from(state)
  };
  let ref_chain = |x: i32| -> f64 {
    let lhs = (x.wrapping_shl(5)) | (x.wrapping_shr(3));
    let rhs = (!x) & (2863311530_u32 as i32);
    f64::from((lhs ^ rhs) as u32)
  };

  let engine = Engine::default();
  let module = WasmModule::new(&engine, &wasm).expect("compile wasm");
  let mut store = Store::new(&engine, ());
  let instance = Instance::new(&mut store, &module, &[]).expect("instantiate");

  let mix_fn = instance
    .get_typed_func::<(f64, f64, f64), f64>(&mut store, "demo.bitloop/mix-loop")
    .expect("mix-loop");
  // Seed > 2^25 (FNV-1a offset basis 2166136261), u32::MAX, i32::MIN, 0, and -0.0 preservation.
  assert_eq!(
    mix_fn.call(&mut store, (0.0, 256.0, 2166136261.0)).unwrap(),
    ref_mix(256, 2166136261)
  );
  assert_eq!(
    mix_fn.call(&mut store, (0.0, 64.0, f64::from(u32::MAX))).unwrap(),
    ref_mix(64, u32::MAX)
  );
  assert_eq!(
    mix_fn.call(&mut store, (0.0, 64.0, f64::from(i32::MIN))).unwrap(),
    ref_mix(64, i32::MIN as u32)
  );
  let neg_zero_res = mix_fn.call(&mut store, (0.0, 0.0, -0.0)).unwrap();
  assert!(
    neg_zero_res == 0.0 && neg_zero_res.is_sign_negative(),
    "-0.0 must fall back to generic f64 loop and preserve sign"
  );
  // Out-of-range seed (> u32::MAX) must trap on bitwise op.
  assert!(
    mix_fn.call(&mut store, (0.0, 1.0, f64::from(u32::MAX) + 1.0)).is_err(),
    "out-of-range bitwise operand > u32::MAX must trap"
  );

  let chain_fn = instance
    .get_typed_func::<f64, f64>(&mut store, "demo.bitloop/chain-ops")
    .expect("chain-ops");
  for &v in &[0_i32, 1, -1, 42, i32::MIN, i32::MAX] {
    assert_eq!(chain_fn.call(&mut store, f64::from(v)).unwrap(), ref_chain(v));
  }
  assert_eq!(chain_fn.call(&mut store, f64::from(u32::MAX)).unwrap(), ref_chain(u32::MAX as i32));
  assert!(chain_fn.call(&mut store, 1.5).is_err(), "non-integer bitwise operand must trap");
  assert!(
    chain_fn.call(&mut store, f64::from(i32::MIN) - 1.0).is_err(),
    "out-of-range bitwise operand < i32::MIN must trap"
  );
}

#[test]
fn perceus_eq_guarded_mix_loop_and_u32_add_i32_wrap_unboxing() {
  let snapshot_cirru = r#"
{} (:about "|Equality-guarded mix/run loop with u32-add i32 modular wrap, inverted fallback, and boundary checks") (:package |demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.mix_eq/main!) (:mode :native) (:reload-fn 'demo.mix_eq/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.mix_eq
    %{} 'FileEntry
      :defs $ {}
        'mix-run $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn mix-run (i steps x)
            if (= i steps)
              , x
              let
                  a $ bit-imul (bit-xor x i) 2246822519
                  b $ bit-xor a (bit-ushr a 13)
                  c $ bit-imul b 3266489917
                  next-x $ let
                      s (+ c 1013904223)
                    if (>= s 2147483648)
                      - s 4294967296
                      if (< s -2147483648)
                        + s 4294967296
                        , s
                recur (+ i 1) steps next-x
          :examples $ []
          :schema $ quote $ Fn Number Number Number (-> Number)
        'wrap-sum-loop $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn wrap-sum-loop (i steps a b acc)
            if (= i steps)
              , acc
              let
                  s (+ a b)
                  w $ if (>= s 2147483648)
                    - s 4294967296
                    if (< s -2147483648)
                      + s 4294967296
                      , s
                recur (+ i 1) steps a b w
          :examples $ []
          :schema $ quote $ Fn Number Number Number Number Number (-> Number)
        'eq-inverted-inc $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn eq-inverted-inc (i steps acc)
            if (= i steps)
              , acc
              if (= i 100)
                , -999
                recur (+ i 1) steps (+ acc 1)
          :examples $ []
          :schema $ quote $ Fn Number Number Number (-> Number)
        'eq-countdown $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn eq-countdown (i acc)
            if (= i 0)
              , acc
              if (= i -5)
                , -777
                recur (- i 1) (+ acc i)
          :examples $ []
          :schema $ quote $ Fn Number Number (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            mix-run 0 128 2166136261
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.mix_eq
"#;

  let wasm = compile_snapshot_to_full_perceus_wasm(
    snapshot_cirru,
    "demo.mix_eq",
    &["mix-run", "wrap-sum-loop", "eq-inverted-inc", "eq-countdown", "main!"],
  );

  // Inspect emitted operators for `mix-run` and `eq-countdown`:
  // - `I64LeS` for `(= i steps)` ascending entry order guard
  // - `I64GeS` for `(= i 0)` descending entry order guard
  // - `I64TruncSatF64S` for widened bitwise/i32-bounded `x` entry guard
  // - `I32WrapI64` + `I64ExtendI32S` for collapsed `u32-add` modular wrap
  let mut saw_i64_le_s = false;
  let mut saw_i64_ge_s = false;
  let mut saw_i64_trunc_sat = false;
  let mut saw_i32_wrap_extend_pair = false;
  for payload in wasmparser::Parser::new(0).parse_all(&wasm) {
    if let Ok(wasmparser::Payload::CodeSectionEntry(body)) = payload {
      let mut reader = body.get_operators_reader().expect("ops reader");
      let mut prev_was_wrap = false;
      while !reader.eof() {
        match reader.read().expect("op") {
          wasmparser::Operator::I64LeS => {
            saw_i64_le_s = true;
            prev_was_wrap = false;
          }
          wasmparser::Operator::I64GeS => {
            saw_i64_ge_s = true;
            prev_was_wrap = false;
          }
          wasmparser::Operator::I64TruncSatF64S => {
            saw_i64_trunc_sat = true;
            prev_was_wrap = false;
          }
          wasmparser::Operator::I32WrapI64 => {
            prev_was_wrap = true;
          }
          wasmparser::Operator::I64ExtendI32S => {
            if prev_was_wrap {
              saw_i32_wrap_extend_pair = true;
            }
            prev_was_wrap = false;
          }
          _ => {
            prev_was_wrap = false;
          }
        }
      }
    }
  }
  assert!(saw_i64_le_s, "expected I64LeS entry order check for `(= i steps)` loop");
  assert!(saw_i64_ge_s, "expected I64GeS entry order check for `(= i 0)` countdown loop");
  assert!(
    saw_i64_trunc_sat,
    "expected widened I64TruncSatF64S entry guard for u32-add/bitwise-bounded state `x`"
  );
  assert!(
    saw_i32_wrap_extend_pair,
    "expected `u32-add` modular wrap to lower directly to `i32.wrap_i64; i64.extend_i32_s`"
  );

  let ref_mix = |steps: i32, init: i64| -> f64 {
    let mut x = init;
    for i in 0..steps {
      let a = ((x as i32) ^ i).wrapping_mul(2246822519_u32 as i32);
      let b = a ^ (((a as u32) >> 13) as i32);
      let c = b.wrapping_mul(3266489917_u32 as i32);
      let s = i64::from(c) + 1_013_904_223;
      x = i64::from(s as i32);
    }
    x as f64
  };

  let engine = Engine::default();
  let module = WasmModule::new(&engine, &wasm).expect("compile wasm");
  let mut store = Store::new(&engine, ());
  let instance = Instance::new(&mut store, &module, &[]).expect("instantiate");

  let mix_run = instance
    .get_typed_func::<(f64, f64, f64), f64>(&mut store, "demo.mix_eq/mix-run")
    .expect("mix-run");
  for &(steps, seed) in &[
    (0, 0_i64),
    (1, 42),
    (128, 2_166_136_261),
    (64, i64::from(i32::MIN)),
    (64, i64::from(i32::MAX)),
    (64, i64::from(u32::MAX)),
  ] {
    assert_eq!(
      mix_run.call(&mut store, (0.0, f64::from(steps), seed as f64)).unwrap(),
      ref_mix(steps, seed),
      "mix-run mismatch for steps={steps}, seed={seed}"
    );
  }
  let neg_zero = mix_run.call(&mut store, (0.0, 0.0, -0.0)).unwrap();
  assert!(
    neg_zero == 0.0 && neg_zero.is_sign_negative(),
    "-0.0 must fall back to f64 loop and preserve sign"
  );

  // Boundary wrap values for `u32-add`: `±2147483648`, `±4294967296`, `2147483647`, `-2147483649`.
  let wrap_sum = instance
    .get_typed_func::<(f64, f64, f64, f64, f64), f64>(&mut store, "demo.mix_eq/wrap-sum-loop")
    .expect("wrap-sum-loop");
  for &(a, b, expected) in &[
    (2_147_483_647.0, 0.0, 2_147_483_647.0),
    (2_147_483_647.0, 1.0, -2_147_483_648.0),  // s = +2147483648 -> -2147483648
    (-2_147_483_648.0, 0.0, -2_147_483_648.0), // s = -2147483648 -> -2147483648
    (-2_147_483_648.0, -1.0, 2_147_483_647.0), // s = -2147483649 -> +2147483647
    (2_147_483_648.0, 2_147_483_648.0, 0.0),   // s = +4294967296 -> 0
    (-2_147_483_648.0, -2_147_483_648.0, 0.0), // s = -4294967296 -> 0
    (2_147_483_647.0, 2_147_483_647.0, -2.0),  // s = +4294967294 -> -2
    (-2_147_483_648.0, -2_147_483_647.0, 1.0), // s = -4294967295 -> +1
  ] {
    assert_eq!(
      wrap_sum.call(&mut store, (0.0, 1.0, a, b, 0.0)).unwrap(),
      expected,
      "u32-add wrap mismatch for a={a}, b={b}"
    );
  }

  // Inverted `i > steps` must cleanly fall back to the `f64` loop and hit the secondary exit `(= i 100)`.
  let inv_inc = instance
    .get_typed_func::<(f64, f64, f64), f64>(&mut store, "demo.mix_eq/eq-inverted-inc")
    .expect("eq-inverted-inc");
  assert_eq!(inv_inc.call(&mut store, (0.0, 10.0, 0.0)).unwrap(), 10.0);
  assert_eq!(inv_inc.call(&mut store, (95.0, 50.0, 0.0)).unwrap(), -999.0);

  // Decrementing `(= i 0)` fast path (`i >= 0`) and inverted fallback (`i < 0`).
  let countdown = instance
    .get_typed_func::<(f64, f64), f64>(&mut store, "demo.mix_eq/eq-countdown")
    .expect("eq-countdown");
  assert_eq!(countdown.call(&mut store, (10.0, 0.0)).unwrap(), 55.0);
  assert_eq!(countdown.call(&mut store, (0.0, 7.0)).unwrap(), 7.0);
  assert_eq!(countdown.call(&mut store, (-2.0, 0.0)).unwrap(), -777.0);
}

#[test]
fn perceus_eq_guarded_matrix_dot_mixed_i64_counter_f64_accum_loop() {
  let snapshot_cirru = r#"
{} (:about "|Equality-guarded matrix/dot mixed loop: unboxed i64 counter k/n + f64 accumulator acc") (:package |demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.mat_dot/main!) (:mode :native) (:reload-fn 'demo.mat_dot/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.mat_dot
    %{} 'FileEntry
      :defs $ {}
        'dot-loop $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn dot-loop (a b k n acc)
            if (= k n)
              , acc
              let
                  av $ &list:nth a k
                  bv $ &list:nth b k
                recur a b (+ k 1) n (+ acc (* av bv))
          :examples $ []
          :schema $ quote $ Fn (List Number) (List Number) Number Number Number (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                a $ [] 1.5 -2.25 3.0 4.5
                b $ [] 2.0 4.0 -1.5 0.5
              dot-loop a b 0 4 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'empty-dot! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn empty-dot! ()
            let
                a $ [] 1.0 2.0
                b $ [] 3.0 4.0
              dot-loop a b 2 2 12.5
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.mat_dot
"#;

  let wasm = compile_snapshot_to_full_perceus_wasm(snapshot_cirru, "demo.mat_dot", &["dot-loop", "main!", "empty-dot!"]);

  // Verify `dot-loop` promoted `k` and `n` to unboxed `i64` with `I64LeS` entry order check
  // while keeping `acc` in native `f64` (`F64Mul` + `F64Add`).
  let mut saw_i64_le_s = false;
  let mut saw_i64_eq = false;
  let mut saw_i64_add = false;
  let mut saw_f64_mul = false;
  for payload in wasmparser::Parser::new(0).parse_all(&wasm) {
    if let Ok(wasmparser::Payload::CodeSectionEntry(body)) = payload {
      let mut reader = body.get_operators_reader().expect("ops reader");
      while !reader.eof() {
        match reader.read().expect("op") {
          wasmparser::Operator::I64LeS => saw_i64_le_s = true,
          wasmparser::Operator::I64Eq => saw_i64_eq = true,
          wasmparser::Operator::I64Add => saw_i64_add = true,
          wasmparser::Operator::F64Mul => saw_f64_mul = true,
          _ => {}
        }
      }
    }
  }
  assert!(saw_i64_le_s, "expected I64LeS entry order check for `(= k n)` in matrix/dot");
  assert!(saw_i64_eq, "expected unboxed I64Eq loop termination check in matrix/dot");
  assert!(saw_i64_add, "expected unboxed I64Add counter increment in matrix/dot");
  assert!(saw_f64_mul, "expected F64Mul float accumulator product in matrix/dot");

  // 1.5*2.0 + (-2.25)*4.0 + 3.0*(-1.5) + 4.5*0.5 = 3.0 - 9.0 - 4.5 + 2.25 = -8.25
  let metrics = run_wasm_main_f64(&wasm);
  assert_eq!(metrics.result, -8.25, "matrix/dot must compute exact f64 inner product");
  assert_eq!(metrics.live_allocs, 0, "matrix/dot must have zero heap leaks");

  let engine = Engine::default();
  let module = WasmModule::new(&engine, &wasm).expect("compile wasm");
  let mut store = Store::new(&engine, ());
  let instance = Instance::new(&mut store, &module, &[]).expect("instantiate");
  let empty_dot = instance
    .get_typed_func::<(), f64>(&mut store, "demo.mat_dot/empty-dot!")
    .expect("empty-dot!");
  assert_eq!(empty_dot.call(&mut store, ()).unwrap(), 12.5);
}

#[test]
fn perceus_rem_safe_int_bound_propagation_elides_trap_guard() {
  let snapshot_cirru = r#"
{} (:about "|Safe-integer bound propagation for .rem across Match and user fn return summaries") (:package |demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.rem_bound/main!) (:mode :native) (:reload-fn 'demo.rem_bound/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.rem_bound
    %{} 'FileEntry
      :defs $ {}
        'Expr $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum Expr (:lit Number) (:add Expr Expr) (:sub Expr Expr)
          :examples $ []
          :schema nil
        'eval-expr $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn eval-expr (e)
            match e
              (:lit n) (.rem n 1000000007)
              (:add a b) (.rem (+ (eval-expr a) (eval-expr b)) 1000000007)
              (:sub a b) (.rem (- (eval-expr a) (eval-expr b)) 1000000007)
          :examples $ []
          :schema $ quote $ Fn Expr (-> Number)
        'add-rem-bounded $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn add-rem-bounded (a b)
            .rem (+ (eval-expr a) (eval-expr b)) 1000000007
          :examples $ []
          :schema $ quote $ Fn Expr Expr (-> Number)
        'small-rem-mul $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn small-rem-mul (x y)
            let
                a $ .rem x 10000
                b $ .rem y 10000
              .rem (* a b) 10000
          :examples $ []
          :schema $ quote $ Fn Number Number (-> Number)
        'unchecked-rem $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn unchecked-rem (x)
            .rem x 1000000007
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                e1 $ Expr :add (Expr :lit 900000000) (Expr :lit 900000000)
                e2 $ Expr :sub (Expr :lit -900000000) (Expr :lit 900000000)
              add-rem-bounded e1 e2
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.rem_bound
"#;

  let wasm = compile_snapshot_to_full_perceus_wasm(
    snapshot_cirru,
    "demo.rem_bound",
    &["eval-expr", "add-rem-bounded", "small-rem-mul", "unchecked-rem", "main!"],
  );

  // Locate `add-rem-bounded` in the NameSection and verify it has zero `Unreachable`
  // trap guards and uses direct `I64Add` + `I64RemS` + `F64ConvertI64S`.
  let mut add_rem_func_idx: Option<u32> = None;
  let mut fn_bodies: Vec<(u32, Vec<wasmparser::Operator<'_>>)> = Vec::new();
  let mut next_defined_idx: u32 = 0;
  for payload in wasmparser::Parser::new(0).parse_all(&wasm) {
    match payload.expect("wasm payload") {
      wasmparser::Payload::ImportSection(reader) => {
        for imp in reader.into_imports() {
          if matches!(imp.expect("imp").ty, wasmparser::TypeRef::Func(_)) {
            next_defined_idx += 1;
          }
        }
      }
      wasmparser::Payload::CodeSectionEntry(body) => {
        let mut ops = Vec::new();
        let mut reader = body.get_operators_reader().expect("ops");
        while !reader.eof() {
          ops.push(reader.read().expect("op"));
        }
        fn_bodies.push((next_defined_idx, ops));
        next_defined_idx += 1;
      }
      wasmparser::Payload::CustomSection(sec) if sec.name() == "name" => {
        let reader = wasmparser::NameSectionReader::new(wasmparser::BinaryReader::new(sec.data(), sec.data_offset()));
        for name in reader {
          if let Ok(wasmparser::Name::Function(map)) = name {
            for naming in map {
              let naming = naming.expect("naming");
              if naming.name == "demo.rem_bound/add-rem-bounded" {
                add_rem_func_idx = Some(naming.index);
              }
            }
          }
        }
      }
      _ => {}
    }
  }
  let target_idx = add_rem_func_idx.expect("add-rem-bounded in NameSection");
  let (_, ops) = fn_bodies.iter().find(|(idx, _)| *idx == target_idx).expect("add-rem-bounded body");
  assert!(
    !ops.iter().any(|op| matches!(op, wasmparser::Operator::Unreachable)),
    "add-rem-bounded should elide safe-int trap guard via fn return bound summary"
  );
  assert!(
    ops.iter().any(|op| matches!(op, wasmparser::Operator::I64Add)),
    "add-rem-bounded should emit direct i64.add"
  );
  assert!(
    ops.iter().any(|op| matches!(op, wasmparser::Operator::I64RemS)),
    "add-rem-bounded should emit direct i64.rem_s"
  );

  // Run and verify exact results + zero leaks.
  // e1 = (900_000_000 + 900_000_000) % 1_000_000_007 = 799_999_993
  // e2 = (-900_000_000 - 900_000_000) % 1_000_000_007 = -799_999_993
  // add-rem-bounded(e1, e2) = (799_999_993 + -799_999_993) % 1_000_000_007 = 0
  let metrics = run_wasm_main_f64(&wasm);
  assert_eq!(metrics.result, 0.0);
  assert_eq!(metrics.live_allocs, 0);

  let engine = Engine::default();
  let module = WasmModule::new(&engine, &wasm).expect("compile wasm");
  let mut store = Store::new(&engine, ());
  let instance = Instance::new(&mut store, &module, &[]).expect("instantiate");

  let small_rem_mul = instance
    .get_typed_func::<(f64, f64), f64>(&mut store, "demo.rem_bound/small-rem-mul")
    .expect("small-rem-mul");
  assert_eq!(small_rem_mul.call(&mut store, (9999.0, 9999.0)).unwrap(), 1.0);
  assert_eq!(small_rem_mul.call(&mut store, (-7.0, 13.0)).unwrap(), -91.0);
  let zero_res = small_rem_mul.call(&mut store, (-0.0, 5.0)).unwrap();
  assert!(zero_res == 0.0 && !zero_res.is_sign_negative());

  // Unchecked rem must still trap on fractional inputs.
  let unchecked_rem = instance
    .get_typed_func::<f64, f64>(&mut store, "demo.rem_bound/unchecked-rem")
    .expect("unchecked-rem");
  assert_eq!(unchecked_rem.call(&mut store, -7.0).unwrap(), -7.0);
  assert!(unchecked_rem.call(&mut store, 5.5).is_err(), "fractional rem must trap");
}

#[test]
fn perceus_i64_recursive_worker_fib_and_mod_parity() {
  let snapshot_cirru = r#"
{} (:about "|Companion $f$i64 unboxed i64 worker for pure self-recursive scalar functions") (:package |demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.rec_i64/main!) (:mode :native) (:reload-fn 'demo.rec_i64/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.rec_i64
    %{} 'FileEntry
      :defs $ {}
        'fib $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn fib (n)
            if (< n 2) n
              + (fib (- n 1)) (fib (- n 2))
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'fib-eq $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn fib-eq (n)
            if (= n 0) 0
              if (= n 1) 1
                + (fib-eq (- n 1)) (fib-eq (- n 2))
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'fib-mod $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn fib-mod (n)
            if (<= n 1) n
              .rem (+ (fib-mod (- n 1)) (fib-mod (- n 2))) 1000000007
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'fib-let $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn fib-let (n)
            if (< n 2) n
              let
                  a $ fib-let (- n 1)
                  b $ fib-let (- n 2)
                + a b
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            fib 20
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.rec_i64
"#;

  let wasm = compile_snapshot_to_full_perceus_wasm(snapshot_cirru, "demo.rec_i64", &["fib", "fib-eq", "fib-mod", "fib-let", "main!"]);

  let mut worker_indices: Vec<(String, u32)> = Vec::new();
  let mut fn_bodies: Vec<(u32, Vec<wasmparser::Operator<'_>>)> = Vec::new();
  let mut next_defined_idx: u32 = 0;
  for payload in wasmparser::Parser::new(0).parse_all(&wasm) {
    match payload.expect("wasm payload") {
      wasmparser::Payload::ImportSection(reader) => {
        for imp in reader.into_imports() {
          if matches!(imp.expect("imp").ty, wasmparser::TypeRef::Func(_)) {
            next_defined_idx += 1;
          }
        }
      }
      wasmparser::Payload::CodeSectionEntry(body) => {
        let mut ops = Vec::new();
        let mut reader = body.get_operators_reader().expect("ops");
        while !reader.eof() {
          ops.push(reader.read().expect("op"));
        }
        fn_bodies.push((next_defined_idx, ops));
        next_defined_idx += 1;
      }
      wasmparser::Payload::CustomSection(sec) if sec.name() == "name" => {
        let reader = wasmparser::NameSectionReader::new(wasmparser::BinaryReader::new(sec.data(), sec.data_offset()));
        for name in reader {
          if let Ok(wasmparser::Name::Function(map)) = name {
            for naming in map {
              let naming = naming.expect("naming");
              if naming.name.ends_with("$i64") {
                worker_indices.push((naming.name.to_owned(), naming.index));
              }
            }
          }
        }
      }
      _ => {}
    }
  }
  for expected_name in [
    "demo.rec_i64/fib$i64",
    "demo.rec_i64/fib-eq$i64",
    "demo.rec_i64/fib-mod$i64",
    "demo.rec_i64/fib-let$i64",
  ] {
    assert!(
      worker_indices.iter().any(|(n, _)| n == expected_name),
      "expected NameSection to contain companion worker `{expected_name}`, found {worker_indices:?}"
    );
  }
  assert_eq!(worker_indices.len(), 4, "expected 4 companion $i64 workers");
  for (name, idx) in &worker_indices {
    let (_, ops) = fn_bodies.iter().find(|(i, _)| i == idx).expect("worker body");
    assert!(
      !ops.iter().any(|op| matches!(
        op,
        wasmparser::Operator::F64Add
          | wasmparser::Operator::F64Sub
          | wasmparser::Operator::F64Lt
          | wasmparser::Operator::F64Le
          | wasmparser::Operator::F64Eq
      )),
      "companion worker `{name}` must not contain f64 arithmetic/comparisons"
    );
    assert!(
      ops.iter().any(|op| matches!(op, wasmparser::Operator::I64Add)),
      "companion worker `{name}` must use i64.add"
    );
  }

  fn ref_fib_f64(n: f64) -> f64 {
    if n < 2.0 { n } else { ref_fib_f64(n - 1.0) + ref_fib_f64(n - 2.0) }
  }

  let engine = Engine::default();
  let module = WasmModule::new(&engine, &wasm).expect("compile wasm");
  let mut store = Store::new(&engine, ());
  let instance = Instance::new(&mut store, &module, &[]).expect("instantiate");

  let fib = instance.get_typed_func::<f64, f64>(&mut store, "demo.rec_i64/fib").expect("fib");
  let fib_eq = instance
    .get_typed_func::<f64, f64>(&mut store, "demo.rec_i64/fib-eq")
    .expect("fib-eq");
  let fib_mod = instance
    .get_typed_func::<f64, f64>(&mut store, "demo.rec_i64/fib-mod")
    .expect("fib-mod");
  let fib_let = instance
    .get_typed_func::<f64, f64>(&mut store, "demo.rec_i64/fib-let")
    .expect("fib-let");

  let mut a: i64 = 0;
  let mut b: i64 = 1;
  for n in 0..=32 {
    let expected = a as f64;
    assert_eq!(fib.call(&mut store, f64::from(n)).unwrap(), expected, "fib({n})");
    assert_eq!(
      fib_mod.call(&mut store, f64::from(n)).unwrap(),
      (a % 1_000_000_007) as f64,
      "fib-mod({n})"
    );
    if n <= 25 {
      assert_eq!(fib_eq.call(&mut store, f64::from(n)).unwrap(), expected, "fib-eq({n})");
      assert_eq!(fib_let.call(&mut store, f64::from(n)).unwrap(), expected, "fib-let({n})");
    }
    let next = a + b;
    a = b;
    b = next;
  }

  // Negative inputs (both inside fast range and outside fast range).
  for &neg in &[-1.0, -5.0, -42.0, -1_000_000.0, -2_000_000.0] {
    assert_eq!(fib.call(&mut store, neg).unwrap(), neg, "fib({neg})");
    assert_eq!(fib_mod.call(&mut store, neg).unwrap(), neg, "fib-mod({neg})");
  }

  // Fractional inputs must fall back to the f64 body for exact parity.
  for &frac in &[0.5, 1.5, 2.5, 5.5, 8.25] {
    assert_eq!(fib.call(&mut store, frac).unwrap(), ref_fib_f64(frac), "fib({frac})");
  }

  // `-0.0` must fall back to the f64 body and preserve negative zero sign.
  let neg_zero_fib = fib.call(&mut store, -0.0).unwrap();
  assert!(
    neg_zero_fib == 0.0 && neg_zero_fib.is_sign_negative(),
    "fib(-0.0) must preserve -0.0"
  );
  let neg_zero_mod = fib_mod.call(&mut store, -0.0).unwrap();
  assert!(
    neg_zero_mod == 0.0 && neg_zero_mod.is_sign_negative(),
    "fib-mod(-0.0) must preserve -0.0"
  );
}

#[test]
fn list_get_or_lazy_heap_default_zero_rc_on_inbounds() {
  let snapshot_cirru = r#"
{} (:about "|Lazy heap default in list get-or / nth unwrap-or") (:package |demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.list_get_or/main!) (:mode :native) (:reload-fn 'demo.list_get_or/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    |demo.list_get_or $ %{} 'FileEntry
      :defs $ {}
        'Body $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Body (:x Number) (:y Number)
          :examples $ []
          :schema nil
        'sum-bodies $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn sum-bodies (xs zero-body i n acc)
            if (>= i n) acc
              let
                  b1 $ .unwrap-or (.get xs i) zero-body
                  b2 $ .unwrap-or (.get xs (- (- n 1) i)) zero-body
                recur xs zero-body (+ i 1) n (+ acc (+ (:x b1) (:y b2)))
          :examples $ []
          :schema $ quote $ Fn (List Body) Body Number Number Number (-> Number)
        'oob-read $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn oob-read (xs zero-body idx)
            let
                b $ .unwrap-or (.get xs idx) zero-body
              + (:x b) (:y zero-body)
          :examples $ []
          :schema $ quote $ Fn (List Body) Body Number (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                xs $ []
                  Body :x 1 :y 10
                  Body :x 2 :y 20
                  Body :x 3 :y 30
                zero-body $ Body :x 100 :y 200
                in-sum $ sum-bodies xs zero-body 0 3 0
                oob-sum $ oob-read xs zero-body 99
              + in-sum oob-sum
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.list_get_or
"#;

  let wasm = compile_snapshot_to_full_perceus_wasm(snapshot_cirru, "demo.list_get_or", &["Body", "sum-bodies", "oob-read", "main!"]);

  // Inspect `sum-bodies` WASM instructions: must have zero `FN_ALLOC` calls,
  // and must NOT call `FN_RC_DUP` or `FN_RC_DROP` for `zero-body` on the in-bounds path.
  let mut sum_bodies_idx: Option<u32> = None;
  let mut fn_bodies: Vec<(u32, Vec<wasmparser::Operator<'_>>)> = Vec::new();
  let mut next_defined_idx: u32 = 0;
  for payload in wasmparser::Parser::new(0).parse_all(&wasm) {
    match payload.expect("wasm payload") {
      wasmparser::Payload::ImportSection(reader) => {
        for imp in reader.into_imports() {
          if matches!(imp.expect("imp").ty, wasmparser::TypeRef::Func(_)) {
            next_defined_idx += 1;
          }
        }
      }
      wasmparser::Payload::CodeSectionEntry(body) => {
        let mut ops = Vec::new();
        let mut reader = body.get_operators_reader().expect("ops");
        while !reader.eof() {
          ops.push(reader.read().expect("op"));
        }
        fn_bodies.push((next_defined_idx, ops));
        next_defined_idx += 1;
      }
      wasmparser::Payload::CustomSection(sec) if sec.name() == "name" => {
        let reader = wasmparser::NameSectionReader::new(wasmparser::BinaryReader::new(sec.data(), sec.data_offset()));
        for name in reader {
          if let Ok(wasmparser::Name::Function(map)) = name {
            for naming in map {
              let naming = naming.expect("naming");
              if naming.name == "demo.list_get_or/sum-bodies" {
                sum_bodies_idx = Some(naming.index);
              }
            }
          }
        }
      }
      _ => {}
    }
  }

  let idx = sum_bodies_idx.expect("sum-bodies function in NameSection");
  let (_, ops) = fn_bodies.iter().find(|(i, _)| *i == idx).expect("sum-bodies body");
  assert!(
    !ops
      .iter()
      .any(|op| matches!(op, wasmparser::Operator::Call { function_index } if *function_index == FN_ALLOC)),
    "sum-bodies must emit zero $$alloc calls"
  );
  // In the i64 fast-loop branch, each `emit_list_get_or` has an `If` on `i64.lt_u`:
  // in the `Then` branch (in-bounds), only the loaded element `b1`/`b2` is dup'd (1 dup, 0 drops before `Else`),
  // never `zero-body`!
  let mut i = 0;
  let mut checked_inbounds_branches = 0;
  while i + 1 < ops.len() {
    if matches!(ops[i], wasmparser::Operator::I64LtU) && matches!(ops[i + 1], wasmparser::Operator::If { .. }) {
      let mut depth = 1usize;
      let mut dups_in_then = 0usize;
      let mut drops_in_then = 0usize;
      let mut j = i + 2;
      while j < ops.len() && depth > 0 {
        match ops[j] {
          wasmparser::Operator::If { .. } | wasmparser::Operator::Block { .. } | wasmparser::Operator::Loop { .. } => {
            depth += 1;
          }
          wasmparser::Operator::Else if depth == 1 => break,
          wasmparser::Operator::End => depth -= 1,
          wasmparser::Operator::Call { function_index } if function_index == FN_RC_DUP => dups_in_then += 1,
          wasmparser::Operator::Call { function_index } if function_index == FN_RC_DROP => drops_in_then += 1,
          _ => {}
        }
        j += 1;
      }
      assert_eq!(
        dups_in_then, 0,
        "in-bounds Then branch should elide element rc_dup via borrowed Let elision"
      );
      assert_eq!(drops_in_then, 0, "in-bounds Then branch must not rc_drop zero-body");
      checked_inbounds_branches += 1;
    }
    i += 1;
  }
  assert!(
    checked_inbounds_branches >= 2,
    "expected both `.get` and `nth` `.unwrap-or` fusions to use native i64 bounds checks, found {checked_inbounds_branches}"
  );

  let metrics = run_wasm_main_f64(&wasm);
  // in-sum = (1+10) + (2+20) + (3+30) = 66, oob-sum = 100 + 200 = 300
  assert_eq!(metrics.result, 366.0);
  assert_eq!(metrics.live_allocs, 0, "must have zero live allocations after main!");
  // Only 1 list + 3 Body elements + 1 zero-body = 5 allocations total.
  assert_eq!(metrics.total_allocs, 5, "zero allocations inside sum-bodies/oob-read");
}

#[test]
fn list_assoc_native_i64_index_in_promoted_loop() {
  let snapshot_cirru = r#"
{} (:about "|Native i64 index in emit_list_assoc inside promoted loop") (:package |demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.list_assoc_i64/main!) (:mode :native) (:reload-fn 'demo.list_assoc_i64/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    |demo.list_assoc_i64 $ %{} 'FileEntry
      :defs $ {}
        'fill-list $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn fill-list (xs i n)
            if (>= i n) xs
              recur (assoc xs i (* i 3)) (+ i 1) n
          :examples $ []
          :schema $ quote $ Fn (List Number) Number Number (-> (List Number))
        'sum-list $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn sum-list (xs i n acc)
            if (>= i n) acc
              recur xs (+ i 1) n (+ acc (.unwrap-or (.get xs i) 0))
          :examples $ []
          :schema $ quote $ Fn (List Number) Number Number Number (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                xs0 $ [] 0 0 0 0 0
                xs1 $ fill-list xs0 0 5
              sum-list xs1 0 5 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.list_assoc_i64
"#;

  let wasm = compile_snapshot_to_full_perceus_wasm(snapshot_cirru, "demo.list_assoc_i64", &["fill-list", "sum-list", "main!"]);

  let mut fill_list_idx: Option<u32> = None;
  let mut fn_bodies: Vec<(u32, Vec<wasmparser::Operator<'_>>)> = Vec::new();
  let mut next_defined_idx: u32 = 0;
  for payload in wasmparser::Parser::new(0).parse_all(&wasm) {
    match payload.expect("wasm payload") {
      wasmparser::Payload::ImportSection(reader) => {
        for imp in reader.into_imports() {
          if matches!(imp.expect("imp").ty, wasmparser::TypeRef::Func(_)) {
            next_defined_idx += 1;
          }
        }
      }
      wasmparser::Payload::CodeSectionEntry(body) => {
        let mut ops = Vec::new();
        let mut reader = body.get_operators_reader().expect("ops");
        while !reader.eof() {
          ops.push(reader.read().expect("op"));
        }
        fn_bodies.push((next_defined_idx, ops));
        next_defined_idx += 1;
      }
      wasmparser::Payload::CustomSection(sec) if sec.name() == "name" => {
        let reader = wasmparser::NameSectionReader::new(wasmparser::BinaryReader::new(sec.data(), sec.data_offset()));
        for name in reader {
          if let Ok(wasmparser::Name::Function(map)) = name {
            for naming in map {
              let naming = naming.expect("naming");
              if naming.name == "demo.list_assoc_i64/fill-list" {
                fill_list_idx = Some(naming.index);
              }
            }
          }
        }
      }
      _ => {}
    }
  }

  let idx = fill_list_idx.expect("fill-list in NameSection");
  let (_, ops) = fn_bodies.iter().find(|(i, _)| *i == idx).expect("fill-list body");
  // Extract the first `If` (the i64-promoted fast loop) up to its matching `Else`.
  let fast_if_pos = ops
    .iter()
    .position(|op| matches!(op, wasmparser::Operator::If { .. }))
    .expect("fill-list must have guarded i64 fast loop");
  let mut fast_ops = Vec::new();
  let mut depth = 1usize;
  for op in &ops[fast_if_pos + 1..] {
    match op {
      wasmparser::Operator::If { .. } | wasmparser::Operator::Block { .. } | wasmparser::Operator::Loop { .. } => {
        depth += 1;
      }
      wasmparser::Operator::Else if depth == 1 => break,
      wasmparser::Operator::End => {
        depth -= 1;
        if depth == 0 {
          break;
        }
      }
      _ => {}
    }
    fast_ops.push(op);
  }
  assert!(
    fast_ops.iter().any(|op| matches!(op, wasmparser::Operator::I64LtU)),
    "fill-list fast path must use i64.lt_u for native i64 list assoc bounds check"
  );
  assert!(
    !fast_ops.iter().any(|op| matches!(op, wasmparser::Operator::F64Trunc)),
    "fill-list fast path must not emit f64.trunc for assoc index"
  );

  let metrics = run_wasm_main_f64(&wasm);
  // 0*3 + 1*3 + 2*3 + 3*3 + 4*3 = 30
  assert_eq!(metrics.result, 30.0);
  assert_eq!(metrics.live_allocs, 0);
}

#[test]
fn sieve_invariant_param_step_i64_promotion_and_fallback() {
  let snapshot_cirru = r#"
{} (:about "|Sieve-style invariant-parameter step i64 promotion and f64 fallback") (:package |demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.sieve_step/main!) (:mode :native) (:reload-fn 'demo.sieve_step/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    |demo.sieve_step $ %{} 'FileEntry
      :defs $ {}
        'mark-multiples $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn mark-multiples (flags j p limit)
            if (> j limit) flags
              recur (assoc flags j false) (+ j p) p limit
          :examples $ []
          :schema $ quote $ Fn (List Bool) Number Number Number (-> (List Bool))
        'count-true $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn count-true (flags i limit acc)
            if (> i limit) acc
              recur flags (+ i 1) limit
                if (.unwrap-or (.get flags i) false) (+ acc 1) acc
          :examples $ []
          :schema $ quote $ Fn (List Bool) Number Number Number (-> Number)
        'sum-stepped $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn sum-stepped (j p limit acc)
            if (> j limit) acc
              if (< j 1) acc
                recur (+ j p) p limit (+ acc j)
          :examples $ []
          :schema $ quote $ Fn Number Number Number Number (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                f0 $ [] false false true true true true true true true true true
                f1 $ mark-multiples f0 4 2 10
                f2 $ mark-multiples f1 9 3 10
              count-true f2 2 10 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.sieve_step
"#;

  let wasm = compile_snapshot_to_full_perceus_wasm(
    snapshot_cirru,
    "demo.sieve_step",
    &["mark-multiples", "count-true", "sum-stepped", "main!"],
  );

  let mut mark_idx: Option<u32> = None;
  let mut sum_idx: Option<u32> = None;
  let mut fn_bodies: Vec<(u32, Vec<wasmparser::Operator<'_>>)> = Vec::new();
  let mut next_defined_idx: u32 = 0;
  for payload in wasmparser::Parser::new(0).parse_all(&wasm) {
    match payload.expect("wasm payload") {
      wasmparser::Payload::ImportSection(reader) => {
        for imp in reader.into_imports() {
          if matches!(imp.expect("imp").ty, wasmparser::TypeRef::Func(_)) {
            next_defined_idx += 1;
          }
        }
      }
      wasmparser::Payload::CodeSectionEntry(body) => {
        let mut ops = Vec::new();
        let mut reader = body.get_operators_reader().expect("ops");
        while !reader.eof() {
          ops.push(reader.read().expect("op"));
        }
        fn_bodies.push((next_defined_idx, ops));
        next_defined_idx += 1;
      }
      wasmparser::Payload::CustomSection(sec) if sec.name() == "name" => {
        let reader = wasmparser::NameSectionReader::new(wasmparser::BinaryReader::new(sec.data(), sec.data_offset()));
        for name in reader {
          if let Ok(wasmparser::Name::Function(map)) = name {
            for naming in map {
              let naming = naming.expect("naming");
              if naming.name == "demo.sieve_step/mark-multiples" {
                mark_idx = Some(naming.index);
              } else if naming.name == "demo.sieve_step/sum-stepped" {
                sum_idx = Some(naming.index);
              }
            }
          }
        }
      }
      _ => {}
    }
  }

  for (label, idx_opt) in [("mark-multiples", mark_idx), ("sum-stepped", sum_idx)] {
    let idx = idx_opt.unwrap_or_else(|| panic!("{label} must exist in NameSection"));
    let (_, ops) = fn_bodies.iter().find(|(i, _)| *i == idx).expect("fn body");
    assert!(
      ops.iter().any(|op| matches!(op, wasmparser::Operator::I64Add)),
      "{label} must promote invariant-param step loop to i64.add"
    );
    assert!(
      ops.iter().any(|op| matches!(op, wasmparser::Operator::I64GeS)),
      "{label} must emit i64.ge_s entry guard for positive invariant step parameter"
    );
  }
  let (_, mark_ops) = fn_bodies
    .iter()
    .find(|(i, _)| *i == mark_idx.unwrap())
    .expect("mark-multiples body");
  assert!(
    mark_ops.iter().any(|op| matches!(op, wasmparser::Operator::I64LtU)),
    "mark-multiples must use native i64.lt_u for list assoc"
  );

  let metrics = run_wasm_main_f64(&wasm);
  // Primes in 2..=10: 2, 3, 5, 7 -> 4 primes
  assert_eq!(metrics.result, 4.0);
  assert_eq!(metrics.live_allocs, 0);

  // Verify exact parity for p = 2, 3 (fast i64 path) and p = 0, -1, 1.5 (f64 fallback).
  let engine = Engine::default();
  let module = WasmModule::new(&engine, &wasm).expect("compile wasm");
  let mut store = Store::new(&engine, ());
  let instance = Instance::new(&mut store, &module, &[]).expect("instantiate");
  let sum_stepped = instance
    .get_typed_func::<(f64, f64, f64, f64), f64>(&mut store, "demo.sieve_step/sum-stepped")
    .expect("sum-stepped");

  assert_eq!(sum_stepped.call(&mut store, (2.0, 2.0, 10.0, 0.0)).unwrap(), 30.0, "p=2");
  assert_eq!(sum_stepped.call(&mut store, (3.0, 3.0, 10.0, 0.0)).unwrap(), 18.0, "p=3");
  assert_eq!(sum_stepped.call(&mut store, (12.0, 0.0, 10.0, 7.0)).unwrap(), 7.0, "p=0 fallback");
  assert_eq!(sum_stepped.call(&mut store, (3.0, -1.0, 10.0, 0.0)).unwrap(), 6.0, "p=-1 fallback");
  assert_eq!(sum_stepped.call(&mut store, (1.0, 1.5, 5.0, 0.0)).unwrap(), 7.5, "p=1.5 fallback");
}

#[test]
fn list_update_unique_reuse_cow_oob_and_callbacks() {
  let snapshot_cirru = r#"
{} (:about "|List.update unique reuse, COW, OOB, inline struct-with, and indirect callback") (:package |demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.list_update_opt/main!) (:mode :native) (:reload-fn 'demo.list_update_opt/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    |demo.list_update_opt $ %{} 'FileEntry
      :defs $ {}
        'Body $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Body (:x Number) (:y Number)
          :examples $ []
          :schema nil
        'update-scalar-loop $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn update-scalar-loop (xs i n)
            if (>= i n) xs
              let
                  next-xs $ update xs i
                    fn (v) (+ v 10)
                recur next-xs (+ i 1) n
          :examples $ []
          :schema $ quote $ Fn (List Number) Number Number (-> (List Number))
        'update-bodies-loop $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn update-bodies-loop (xs i n)
            if (>= i n) xs
              let
                  next-xs $ update xs i
                    fn (b)
                      struct-with b (:x (+ (:x b) 1))
                recur next-xs (+ i 1) n
          :examples $ []
          :schema $ quote $ Fn (List Body) Number Number (-> (List Body))
        'update-shared-bodies $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn update-shared-bodies (xs)
            let
                ys $ update xs 1
                  fn (b)
                    struct-with b (:x (+ (:x b) 100))
                zero $ Body :x 0 :y 0
                orig-x $ :x (.unwrap-or (.get xs 1) zero)
                new-x $ :x (.unwrap-or (.get ys 1) zero)
              + orig-x (* 1000 new-x)
          :examples $ []
          :schema $ quote $ Fn (List Body) (-> Number)
        'update-oob-bodies $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn update-oob-bodies (xs)
            let
                a $ update xs -1
                  fn (b) (struct-with b (:x 999))
                b $ update a 99
                  fn (b) (struct-with b (:x 999))
                c $ update b 1.5
                  fn (b) (struct-with b (:x 999))
                zero $ Body :x 0 :y 0
              :x (.unwrap-or (.get c 0) zero)
          :examples $ []
          :schema $ quote $ Fn (List Body) (-> Number)
        'update-indirect $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn update-indirect (xs f)
            let
                ys $ update xs 1 f
                zs $ update ys 99 f
              .unwrap-or (.get zs 1) 0
          :examples $ []
          :schema $ quote $ Fn (List Number) (Fn Number (-> Number)) (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                s0 $ [] 1 2 3 4
                s1 $ update-scalar-loop s0 0 4
                s-val $ .unwrap-or (.get s1 2) 0
                b0 $ []
                  Body :x 10 :y 1
                  Body :x 20 :y 2
                  Body :x 30 :y 3
                b1 $ update-bodies-loop b0 0 3
                shared-val $ update-shared-bodies b1
                oob-val $ update-oob-bodies b1
                ind-val $ update-indirect ([] 5 6 7)
                  fn (v) (* v 3)
              + s-val (+ shared-val (+ oob-val ind-val))
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.list_update_opt
"#;

  let wasm = compile_snapshot_to_full_perceus_wasm(
    snapshot_cirru,
    "demo.list_update_opt",
    &[
      "Body",
      "update-scalar-loop",
      "update-bodies-loop",
      "update-shared-bodies",
      "update-oob-bodies",
      "update-indirect",
      "main!",
    ],
  );

  // Verify `update-bodies-loop` inlined the lambda (no CallIndirect) and used native i64 index check.
  let mut bodies_loop_idx: Option<u32> = None;
  let mut fn_bodies: Vec<(u32, Vec<wasmparser::Operator<'_>>)> = Vec::new();
  let mut next_defined_idx: u32 = 0;
  for payload in wasmparser::Parser::new(0).parse_all(&wasm) {
    match payload.expect("wasm payload") {
      wasmparser::Payload::ImportSection(reader) => {
        for imp in reader.into_imports() {
          if matches!(imp.expect("imp").ty, wasmparser::TypeRef::Func(_)) {
            next_defined_idx += 1;
          }
        }
      }
      wasmparser::Payload::CodeSectionEntry(body) => {
        let mut ops = Vec::new();
        let mut reader = body.get_operators_reader().expect("ops");
        while !reader.eof() {
          ops.push(reader.read().expect("op"));
        }
        fn_bodies.push((next_defined_idx, ops));
        next_defined_idx += 1;
      }
      wasmparser::Payload::CustomSection(sec) if sec.name() == "name" => {
        let reader = wasmparser::NameSectionReader::new(wasmparser::BinaryReader::new(sec.data(), sec.data_offset()));
        for name in reader {
          if let Ok(wasmparser::Name::Function(map)) = name {
            for naming in map {
              let naming = naming.expect("naming");
              if naming.name == "demo.list_update_opt/update-bodies-loop" {
                bodies_loop_idx = Some(naming.index);
              }
            }
          }
        }
      }
      _ => {}
    }
  }

  let idx = bodies_loop_idx.expect("update-bodies-loop must exist in NameSection");
  let (_, ops) = fn_bodies.iter().find(|(i, _)| *i == idx).expect("fn body");
  assert!(
    !ops.iter().any(|op| matches!(op, wasmparser::Operator::CallIndirect { .. })),
    "update-bodies-loop must inline the struct-with lambda without CallIndirect"
  );
  assert!(
    ops.iter().any(|op| matches!(op, wasmparser::Operator::I64LtU)),
    "update-bodies-loop must use native i64.lt_u bounds check"
  );

  let metrics = run_wasm_main_f64(&wasm);
  // s-val = 3 + 10 = 13
  // b1 has x = [11, 21, 31]
  // shared-val = orig-x (21) + 1000 * new-x (121) = 121021 (original b1 unchanged!)
  // oob-val = b1[0].x = 11
  // ind-val = 6 * 3 = 18
  // total = 13 + 121021 + 11 + 18 = 121063
  assert_eq!(metrics.result, 121063.0);
  assert_eq!(metrics.live_allocs, 0, "List.update must have zero RC leaks");
  // At least 4 scalar loop list reuses + 3 body loop list reuses + 3 in-place Body struct reuses + 1 indirect list reuse
  assert!(
    metrics.reuse_hits >= 10,
    "expected at least 10 in-place reuse hits (list + nested struct), got {}",
    metrics.reuse_hits
  );
}

#[test]
fn inline_const_bucket_freelist_struct_and_enum_construct() {
  let snapshot_cirru = r#"
{} (:about "|Inline constant-bucket free-list pop for EnumConstruct and StructConstruct") (:package |demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.inline_freelist/main!) (:mode :native) (:reload-fn 'demo.inline_freelist/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    |demo.inline_freelist $ %{} 'FileEntry
      :defs $ {}
        'Pair $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Pair (:a Number) (:b Number)
          :examples $ []
          :schema nil
        'Token $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum Token (:empty) (:val Number) (:pair Pair)
          :examples $ []
          :schema nil
        'make-pair $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn make-pair (x)
            Pair :a x :b (+ x 1)
          :examples $ []
          :schema $ quote $ Fn Number (-> Pair)
        'make-token $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn make-token (x)
            if (= (&number:rem x 2) 0)
              Token :val (* x 2)
              Token :pair (make-pair x)
          :examples $ []
          :schema $ quote $ Fn Number (-> Token)
        'churn $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn churn (i n acc)
            if (>= i n) acc
              let
                  t $ make-token i
                  v $ match t
                    (:empty) 0
                    (:val x) x
                    (:pair p) (+ (:a p) (:b p))
                recur (+ i 1) n (+ acc v)
          :examples $ []
          :schema $ quote $ Fn Number Number Number (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            churn 0 1000 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.inline_freelist
"#;

  let wasm = compile_snapshot_to_full_perceus_wasm(
    snapshot_cirru,
    "demo.inline_freelist",
    &["Pair", "Token", "make-pair", "make-token", "churn", "main!"],
  );

  // Verify `make-pair` and `make-token` emit inline free-list head loads at static addresses
  // in `[FREE_LIST_TABLE_BASE, FREE_LIST_TABLE_BASE + FREE_LIST_BUCKETS * 4)`.
  let mut make_pair_idx: Option<u32> = None;
  let mut make_token_idx: Option<u32> = None;
  let mut fn_bodies: Vec<(u32, Vec<wasmparser::Operator<'_>>)> = Vec::new();
  let mut next_defined_idx: u32 = 0;
  for payload in wasmparser::Parser::new(0).parse_all(&wasm) {
    match payload.expect("wasm payload") {
      wasmparser::Payload::ImportSection(reader) => {
        for imp in reader.into_imports() {
          if matches!(imp.expect("imp").ty, wasmparser::TypeRef::Func(_)) {
            next_defined_idx += 1;
          }
        }
      }
      wasmparser::Payload::CodeSectionEntry(body) => {
        let mut ops = Vec::new();
        let mut reader = body.get_operators_reader().expect("ops");
        while !reader.eof() {
          ops.push(reader.read().expect("op"));
        }
        fn_bodies.push((next_defined_idx, ops));
        next_defined_idx += 1;
      }
      wasmparser::Payload::CustomSection(sec) if sec.name() == "name" => {
        let reader = wasmparser::NameSectionReader::new(wasmparser::BinaryReader::new(sec.data(), sec.data_offset()));
        for name in reader {
          if let Ok(wasmparser::Name::Function(map)) = name {
            for naming in map {
              let naming = naming.expect("naming");
              if naming.name == "demo.inline_freelist/make-pair" {
                make_pair_idx = Some(naming.index);
              } else if naming.name == "demo.inline_freelist/make-token" {
                make_token_idx = Some(naming.index);
              }
            }
          }
        }
      }
      _ => {}
    }
  }

  let table_end = FREE_LIST_TABLE_BASE + FREE_LIST_BUCKETS * 4;
  for (label, idx_opt) in [("make-pair", make_pair_idx), ("make-token", make_token_idx)] {
    let idx = idx_opt.unwrap_or_else(|| panic!("{label} must exist in NameSection"));
    let (_, ops) = fn_bodies.iter().find(|(i, _)| *i == idx).expect("fn body");
    let has_inline_freelist_pop = ops.windows(2).any(|w| {
      matches!(
        w,
        [
          wasmparser::Operator::I32Const { value },
          wasmparser::Operator::I32Load { .. }
        ] if *value >= FREE_LIST_TABLE_BASE && *value < table_end
      )
    });
    assert!(
      has_inline_freelist_pop,
      "{label} must emit inline constant-bucket free-list head load"
    );
  }

  let metrics = run_wasm_main_f64(&wasm);
  // For i in 0..1000:
  // even i -> 2*i; odd i -> i + (i + 1) = 2*i + 1
  // sum_{i=0}^{999} 2*i + 500 = 999 * 1000 + 500 = 999500
  assert_eq!(metrics.result, 999500.0);
  assert_eq!(metrics.live_allocs, 0, "inline free-list alloc must not leak RC");
  assert!(
    metrics.total_allocs >= 1500,
    "expected at least 1500 total allocs (1000 Token + 500 Pair), got {}",
    metrics.total_allocs
  );
  let heap_growth = metrics.heap_ptr - metrics.initial_heap_ptr;
  assert!(
    heap_growth < 512,
    "expected O(1) heap growth via inline free-list reuse across 1000 iterations, got {heap_growth} bytes"
  );
}

#[test]
fn flat_struct_enum_inline_drop_and_scalar_list_direct_free_zero_leaks() {
  let snapshot_cirru = r#"
{} (:about "|Type-directed flat struct/enum inline drop, scalar list direct $free, and empty $rc_drop_children") (:package |demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.flat_drop/main!) (:mode :native) (:reload-fn 'demo.flat_drop/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    |demo.flat_drop $ %{} 'FileEntry
      :defs $ {}
        'Point $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Point (:x Number) (:y Number)
          :examples $ []
          :schema nil
        'Color $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum Color (:rgb Number Number Number) (:gray Number)
          :examples $ []
          :schema nil
        'use-flat $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn use-flat (x)
            let
                p $ Point :x x :y (+ x 1)
                p-shared p
                c $ if (= (&number:rem x 2) 0)
                  Color :rgb x (+ x 1) (+ x 2)
                  Color :gray (* x 3)
                c-shared c
                cv1 $ match c
                  (:rgb r g b) (+ r (+ g b))
                  (:gray v) v
                cv2 $ match c-shared
                  (:rgb r g b) (+ r (+ g b))
                  (:gray v) v
                xs $ [] x (+ x 1) (+ x 2)
                s $ + (.unwrap-or (.get xs 0) 0) (.unwrap-or (.get xs 2) 0)
              + (+ (:x p) (:y p-shared)) (+ (+ cv1 cv2) s)
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'churn $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn churn (i n acc)
            if (>= i n) acc
              recur (+ i 1) n (+ acc (use-flat i))
          :examples $ []
          :schema $ quote $ Fn Number Number Number (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            churn 0 200 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.flat_drop
"#;

  let wasm = compile_snapshot_to_full_perceus_wasm(snapshot_cirru, "demo.flat_drop", &["Point", "Color", "use-flat", "churn", "main!"]);

  let mut use_flat_idx: Option<u32> = None;
  let mut fn_bodies: Vec<(u32, Vec<wasmparser::Operator<'_>>)> = Vec::new();
  let mut next_defined_idx: u32 = 0;
  for payload in wasmparser::Parser::new(0).parse_all(&wasm) {
    match payload.expect("wasm payload") {
      wasmparser::Payload::ImportSection(reader) => {
        for imp in reader.into_imports() {
          if matches!(imp.expect("imp").ty, wasmparser::TypeRef::Func(_)) {
            next_defined_idx += 1;
          }
        }
      }
      wasmparser::Payload::CodeSectionEntry(body) => {
        let mut ops = Vec::new();
        let mut reader = body.get_operators_reader().expect("ops");
        while !reader.eof() {
          ops.push(reader.read().expect("op"));
        }
        fn_bodies.push((next_defined_idx, ops));
        next_defined_idx += 1;
      }
      wasmparser::Payload::CustomSection(sec) if sec.name() == "name" => {
        let reader = wasmparser::NameSectionReader::new(wasmparser::BinaryReader::new(sec.data(), sec.data_offset()));
        for name in reader {
          if let Ok(wasmparser::Name::Function(map)) = name {
            for naming in map {
              let naming = naming.expect("naming");
              if naming.name == "demo.flat_drop/use-flat" {
                use_flat_idx = Some(naming.index);
              }
            }
          }
        }
      }
      _ => {}
    }
  }

  // Because no heap-child types or CirruQuote exist in this module, `$rc_drop_children` must be a 1-op no-op (`End`).
  let (_, drop_children_ops) = fn_bodies
    .iter()
    .find(|(i, _)| *i == FN_RC_DROP_CHILDREN)
    .expect("$rc_drop_children body");
  assert_eq!(
    drop_children_ops.len(),
    1,
    "module without heap children or CirruQuote must emit an empty no-op $rc_drop_children"
  );

  let idx = use_flat_idx.expect("use-flat in NameSection");
  let (_, ops) = fn_bodies.iter().find(|(i, _)| *i == idx).expect("use-flat body");
  // Flat Point & Color drops push directly to free-list (zero `$rc_drop` calls), and `List<Number>` calls `$free` directly.
  assert!(
    !ops
      .iter()
      .any(|op| matches!(op, wasmparser::Operator::Call { function_index } if *function_index == FN_RC_DROP)),
    "use-flat must emit zero $rc_drop calls (flat struct/enum inline free-list push + scalar list direct $free)"
  );
  assert!(
    !ops
      .iter()
      .any(|op| matches!(op, wasmparser::Operator::Call { function_index } if *function_index == FN_RC_DUP)),
    "use-flat must inline rc_dup without calling $rc_dup"
  );
  assert!(
    ops
      .iter()
      .any(|op| matches!(op, wasmparser::Operator::Call { function_index } if *function_index == FN_FREE)),
    "use-flat must call $free directly for childless List<Number>"
  );
  let table_end = FREE_LIST_TABLE_BASE + FREE_LIST_BUCKETS * 4;
  let has_inline_freelist_push = ops.windows(3).any(|w| {
    matches!(
      w,
      [
        wasmparser::Operator::I32Const { value },
        wasmparser::Operator::LocalGet { .. },
        wasmparser::Operator::I32Store { .. }
      ] if *value >= FREE_LIST_TABLE_BASE && *value < table_end
    )
  });
  assert!(
    has_inline_freelist_push,
    "use-flat must emit inline constant-bucket free-list head push for flat Point/Color drops"
  );

  let metrics = run_wasm_main_f64(&wasm);
  // For each i in 0..200:
  // p.x + p.y = 2*i + 1
  // s = i + (i + 2) = 2*i + 2
  // cv1 + cv2 = if i even { 2*(3*i + 3) = 6*i + 6 } else { 2*(3*i) = 6*i }
  // total per i: 10*i + 3 + (if even { 6 } else { 0 })
  // sum_{i=0}^{199} (10*i + 3) + 100 * 6 = 10 * (199*200/2) + 600 + 600 = 199000 + 1200 = 200200
  assert_eq!(metrics.result, 200200.0);
  assert_eq!(metrics.live_allocs, 0, "flat struct/enum + scalar list churn must have zero leaks");
}

#[test]
fn borrowed_let_elision_nbody_list_heap_read_and_oob_zero_leaks() {
  let snapshot_cirru = r#"
{} (:about "|Borrowed Let elision for nbody-style List<Body> indexed reads, .assoc updates, .unwrap, and OOB fallback") (:package |demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.nbody_borrow/main!) (:mode :native) (:reload-fn 'demo.nbody_borrow/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    |demo.nbody_borrow $ %{} 'FileEntry
      :defs $ {}
        'Body $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Body (:x Number) (:y Number) (:vx Number) (:vy Number) (:mass Number)
          :examples $ []
          :schema nil
        'advance-pair-loop $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn advance-pair-loop (bodies zero-body i j n dt)
            if (>= i n) bodies
              if (>= j n)
                recur bodies zero-body (+ i 1) (+ i 2) n dt
                let
                    bi $ .unwrap-or (.get bodies i) zero-body
                    bj $ .unwrap-or (.get bodies j) zero-body
                    dx $ - (:x bi) (:x bj)
                    dy $ - (:y bi) (:y bj)
                    mag $ * dt (+ (* dx dx) (* dy dy))
                    bi2 $ Body :x (:x bi) :y (:y bi) :vx (- (:vx bi) (* dx (* (:mass bj) mag))) :vy (- (:vy bi) (* dy (* (:mass bj) mag))) :mass (:mass bi)
                    bj2 $ Body :x (:x bj) :y (:y bj) :vx (+ (:vx bj) (* dx (* (:mass bi) mag))) :vy (+ (:vy bj) (* dy (* (:mass bi) mag))) :mass (:mass bj)
                    bodies1 $ assoc bodies i bi2
                    bodies2 $ assoc bodies1 j bj2
                  recur bodies2 zero-body i (+ j 1) n dt
          :examples $ []
          :schema $ quote $ Fn (List Body) Body Number Number Number Number (-> (List Body))
        'sum-unwrap $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn sum-unwrap (bodies i n acc)
            if (>= i n) acc
              let
                  b $ .unwrap (.get bodies i)
                recur bodies (+ i 1) n (+ acc (+ (:vx b) (:vy b)))
          :examples $ []
          :schema $ quote $ Fn (List Body) Number Number Number (-> Number)
        'oob-fallback $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn oob-fallback (bodies zero-body idx)
            let
                b $ .unwrap-or (.get bodies idx) zero-body
              + (:x b) (:mass zero-body)
          :examples $ []
          :schema $ quote $ Fn (List Body) Body Number (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                b0 $ []
                  Body :x 0 :y 0 :vx 1 :vy 2 :mass 3
                  Body :x 1 :y 2 :vx 4 :vy 5 :mass 6
                  Body :x 3 :y 1 :vx 7 :vy 8 :mass 9
                zero $ Body :x 100 :y 200 :vx 0 :vy 0 :mass 50
                b1 $ advance-pair-loop b0 zero 0 1 3 0.5
                s $ sum-unwrap b1 0 3 0
                oob $ oob-fallback b1 zero 99
              + s oob
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.nbody_borrow
"#;

  let wasm = compile_snapshot_to_full_perceus_wasm(
    snapshot_cirru,
    "demo.nbody_borrow",
    &["Body", "advance-pair-loop", "sum-unwrap", "oob-fallback", "main!"],
  );

  let mut pair_idx: Option<u32> = None;
  let mut unwrap_idx: Option<u32> = None;
  let mut fn_bodies: Vec<(u32, Vec<wasmparser::Operator<'_>>)> = Vec::new();
  let mut next_defined_idx: u32 = 0;
  for payload in wasmparser::Parser::new(0).parse_all(&wasm) {
    match payload.expect("wasm payload") {
      wasmparser::Payload::ImportSection(reader) => {
        for imp in reader.into_imports() {
          if matches!(imp.expect("imp").ty, wasmparser::TypeRef::Func(_)) {
            next_defined_idx += 1;
          }
        }
      }
      wasmparser::Payload::CodeSectionEntry(body) => {
        let mut ops = Vec::new();
        let mut reader = body.get_operators_reader().expect("ops");
        while !reader.eof() {
          ops.push(reader.read().expect("op"));
        }
        fn_bodies.push((next_defined_idx, ops));
        next_defined_idx += 1;
      }
      wasmparser::Payload::CustomSection(sec) if sec.name() == "name" => {
        let reader = wasmparser::NameSectionReader::new(wasmparser::BinaryReader::new(sec.data(), sec.data_offset()));
        for name in reader {
          if let Ok(wasmparser::Name::Function(map)) = name {
            for naming in map {
              let naming = naming.expect("naming");
              if naming.name == "demo.nbody_borrow/advance-pair-loop" {
                pair_idx = Some(naming.index);
              } else if naming.name == "demo.nbody_borrow/sum-unwrap" {
                unwrap_idx = Some(naming.index);
              }
            }
          }
        }
      }
      _ => {}
    }
  }

  // Verify both `advance-pair-loop` (`bi` `.unwrap-or` lookup; `bj` uses `DropReuse` for `bj2` and must
  // remain owned) and `sum-unwrap` (`.unwrap` lookup) emit zero RC ops in their borrowed `I64LtU` `If` branches.
  for (label, idx_opt, min_lookups) in [("advance-pair-loop", pair_idx, 1usize), ("sum-unwrap", unwrap_idx, 1usize)] {
    let idx = idx_opt.unwrap_or_else(|| panic!("{label} in NameSection"));
    let (_, ops) = fn_bodies.iter().find(|(i, _)| *i == idx).expect("fn body");
    let mut i = 0;
    let mut checked_lookups = 0usize;
    while i + 1 < ops.len() {
      if matches!(ops[i], wasmparser::Operator::I64LtU) && matches!(ops[i + 1], wasmparser::Operator::If { .. }) {
        let mut depth = 1usize;
        let mut rc_calls_in_then = 0usize;
        let mut stores_in_then = 0usize;
        let mut j = i + 2;
        while j < ops.len() && depth > 0 {
          match ops[j] {
            wasmparser::Operator::If { .. } | wasmparser::Operator::Block { .. } | wasmparser::Operator::Loop { .. } => {
              depth += 1;
            }
            wasmparser::Operator::Else if depth == 1 => break,
            wasmparser::Operator::End => depth -= 1,
            wasmparser::Operator::Call { function_index } if function_index == FN_RC_DUP || function_index == FN_RC_DROP => {
              rc_calls_in_then += 1;
            }
            wasmparser::Operator::I32Store { .. } => stores_in_then += 1,
            _ => {}
          }
          j += 1;
        }
        assert_eq!(
          rc_calls_in_then, 0,
          "{label}: borrowed lookup must emit zero $rc_dup/$rc_drop calls"
        );
        assert_eq!(
          stores_in_then, 0,
          "{label}: borrowed lookup must emit zero inline rc_dup memory stores"
        );
        checked_lookups += 1;
      }
      i += 1;
    }
    assert!(
      checked_lookups >= min_lookups,
      "{label}: expected at least {min_lookups} borrowed lookups, found {checked_lookups}"
    );
  }

  // Also verify `advance-pair-loop` uses inline free-list push for flat `Body` drop in unique `assoc`.
  let (_, pair_ops) = fn_bodies.iter().find(|(i, _)| *i == pair_idx.unwrap()).expect("pair body");
  let table_end = FREE_LIST_TABLE_BASE + FREE_LIST_BUCKETS * 4;
  let has_inline_freelist_push = pair_ops.windows(3).any(|w| {
    matches!(
      w,
      [
        wasmparser::Operator::I32Const { value },
        wasmparser::Operator::LocalGet { .. },
        wasmparser::Operator::I32Store { .. }
      ] if *value >= FREE_LIST_TABLE_BASE && *value < table_end
    )
  });
  assert!(
    has_inline_freelist_push,
    "advance-pair-loop must emit inline free-list push for flat Body drop in unique assoc"
  );

  let metrics = run_wasm_main_f64(&wasm);
  // Pair (0,1): dx=-1, dy=-2, mag=0.5*5=2.5
  //   b0.vx = 1 - (-1)*6*2.5 = 16, b0.vy = 2 - (-2)*6*2.5 = 32
  //   b1.vx = 4 + (-1)*3*2.5 = -3.5, b1.vy = 5 + (-2)*3*2.5 = -10
  // Pair (0,2): dx=-3, dy=-1, mag=0.5*10=5
  //   b0.vx = 16 - (-3)*9*5 = 151, b0.vy = 32 - (-1)*9*5 = 77
  //   b2.vx = 7 + (-3)*3*5 = -38, b2.vy = 8 + (-1)*3*5 = -7
  // Pair (1,2): dx=-2, dy=1, mag=0.5*5=2.5
  //   b1.vx = -3.5 - (-2)*9*2.5 = 41.5, b1.vy = -10 - (1)*9*2.5 = -32.5
  //   b2.vx = -38 + (-2)*6*2.5 = -68, b2.vy = -7 + (1)*6*2.5 = 8
  // sum(vx + vy) = (151+77) + (41.5-32.5) + (-68+8) = 228 + 9 - 60 = 177
  // oob = 100 + 50 = 150
  // total = 327
  assert_eq!(metrics.result, 327.0);
  assert_eq!(
    metrics.live_allocs, 0,
    "borrowed Let nbody loop + OOB fallback must have zero RC leaks"
  );
}

#[test]
fn inline_dynamic_freelist_pop_push_small_and_large_cow_assoc_zero_leaks() {
  let snapshot_cirru = r#"
{} (:about "|Inline dynamic small-block free-list pop & push for small and large COW List .assoc cycles") (:package |demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.dyn_freelist/main!) (:mode :native) (:reload-fn 'demo.dyn_freelist/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    |demo.dyn_freelist $ %{} 'FileEntry
      :defs $ {}
        'make-bools $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn make-bools (i n acc)
            if (>= i n) acc
              recur (+ i 1) n (append acc true)
          :examples $ []
          :schema $ quote $ Fn Number Number (List Bool) (-> (List Bool))
        'make-nums $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn make-nums (i n acc)
            if (>= i n) acc
              recur (+ i 1) n (append acc i)
          :examples $ []
          :schema $ quote $ Fn Number Number (List Number) (-> (List Number))
        'churn-bool $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn churn-bool (base i n acc)
            if (>= i n) acc
              let
                  idx $ &number:rem i 16
                  next $ assoc base idx false
                  v $ .unwrap-or (.get next idx) true
                recur base (+ i 1) n (+ acc (if v 0 1))
          :examples $ []
          :schema $ quote $ Fn (List Bool) Number Number Number (-> Number)
        'churn-small-num $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn churn-small-num (base i n acc)
            if (>= i n) acc
              let
                  idx $ &number:rem i 10
                  next $ assoc base idx (+ i 1)
                  v $ .unwrap-or (.get next idx) 0
                recur base (+ i 1) n (+ acc v)
          :examples $ []
          :schema $ quote $ Fn (List Number) Number Number Number (-> Number)
        'churn-large-num $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn churn-large-num (base i n acc)
            if (>= i n) acc
              let
                  idx $ &number:rem i 200
                  next $ assoc base idx (+ i 2)
                  v $ .unwrap-or (.get next idx) 0
                recur base (+ i 1) n (+ acc v)
          :examples $ []
          :schema $ quote $ Fn (List Number) Number Number Number (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                empty-b $ assert-type ([]) (List Bool)
                empty-n $ assert-type ([]) (List Number)
                b $ make-bools 0 16 empty-b
                s $ make-nums 0 10 empty-n
                l $ make-nums 0 200 empty-n
                r1 $ churn-bool b 0 1000 0
                r2 $ churn-small-num s 0 1000 0
                r3 $ churn-large-num l 0 1000 0
              + r1 (+ r2 r3)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.dyn_freelist
"#;

  let wasm = compile_snapshot_to_full_perceus_wasm(
    snapshot_cirru,
    "demo.dyn_freelist",
    &[
      "make-bools",
      "make-nums",
      "churn-bool",
      "churn-small-num",
      "churn-large-num",
      "main!",
    ],
  );

  let mut churn_bool_idx: Option<u32> = None;
  let mut churn_small_idx: Option<u32> = None;
  let mut churn_large_idx: Option<u32> = None;
  let mut fn_bodies: Vec<(u32, Vec<wasmparser::Operator<'_>>)> = Vec::new();
  let mut next_defined_idx: u32 = 0;
  for payload in wasmparser::Parser::new(0).parse_all(&wasm) {
    match payload.expect("wasm payload") {
      wasmparser::Payload::ImportSection(reader) => {
        for imp in reader.into_imports() {
          if matches!(imp.expect("imp").ty, wasmparser::TypeRef::Func(_)) {
            next_defined_idx += 1;
          }
        }
      }
      wasmparser::Payload::CodeSectionEntry(body) => {
        let mut ops = Vec::new();
        let mut reader = body.get_operators_reader().expect("ops");
        while !reader.eof() {
          ops.push(reader.read().expect("op"));
        }
        fn_bodies.push((next_defined_idx, ops));
        next_defined_idx += 1;
      }
      wasmparser::Payload::CustomSection(sec) if sec.name() == "name" => {
        let reader = wasmparser::NameSectionReader::new(wasmparser::BinaryReader::new(sec.data(), sec.data_offset()));
        for name in reader {
          if let Ok(wasmparser::Name::Function(map)) = name {
            for naming in map {
              let naming = naming.expect("naming");
              if naming.name == "demo.dyn_freelist/churn-bool" {
                churn_bool_idx = Some(naming.index);
              } else if naming.name == "demo.dyn_freelist/churn-small-num" {
                churn_small_idx = Some(naming.index);
              } else if naming.name == "demo.dyn_freelist/churn-large-num" {
                churn_large_idx = Some(naming.index);
              }
            }
          }
        }
      }
      _ => {}
    }
  }

  // Verify each churn function emits inline dynamic free-list bucket address computation
  // (`FREE_LIST_TABLE_BASE + (bytes >> 1)`) for both pop (COW alloc) and push (childless drop),
  // and emits zero `$rc_drop` calls.
  for (label, idx_opt) in [
    ("churn-bool", churn_bool_idx),
    ("churn-small-num", churn_small_idx),
    ("churn-large-num", churn_large_idx),
  ] {
    let idx = idx_opt.unwrap_or_else(|| panic!("{label} must exist in NameSection"));
    let (_, ops) = fn_bodies.iter().find(|(i, _)| *i == idx).expect("fn body");
    let dyn_freelist_sites = ops
      .windows(5)
      .filter(|w| {
        matches!(
          w,
          [
            wasmparser::Operator::I32Const { value: base },
            wasmparser::Operator::LocalGet { .. },
            wasmparser::Operator::I32Const { value: 1 },
            wasmparser::Operator::I32ShrU,
            wasmparser::Operator::I32Add
          ] if *base == FREE_LIST_TABLE_BASE
        )
      })
      .count();
    assert!(
      dyn_freelist_sites >= 2,
      "{label} must emit inline dynamic free-list pop and push sites (found {dyn_freelist_sites})"
    );
    assert!(
      !ops
        .iter()
        .any(|op| matches!(op, wasmparser::Operator::Call { function_index } if *function_index == FN_RC_DROP)),
      "{label} must emit zero $rc_drop calls for childless scalar lists"
    );
  }

  let metrics = run_wasm_main_f64(&wasm);
  // r1 = 1000
  // r2 = sum_{i=0}^{999} (i + 1) = 500500
  // r3 = sum_{i=0}^{999} (i + 2) = 501500
  // total = 1003000
  assert_eq!(metrics.result, 1003000.0);
  assert_eq!(metrics.live_allocs, 0, "small and large COW .assoc churn must have zero RC leaks");
  assert!(
    metrics.total_allocs >= 3000,
    "expected at least 3000 total allocs across 1000 small bool + 1000 small num + 1000 large num COW .assoc cycles, got {}",
    metrics.total_allocs
  );
  let heap_growth = metrics.heap_ptr - metrics.initial_heap_ptr;
  assert!(
    heap_growth < 16384,
    "expected O(1) heap growth via inline small-block & coalescing large-block free-list reuse across 1000 iterations, got {heap_growth} bytes"
  );
}

#[test]
fn perceus_flat_struct_list_assoc_in_place_and_shared_elem_safety() {
  let snap = r#"{} (:package |demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.flat_assoc/main!) (:mode :native) (:reload-fn 'demo.flat_assoc/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'demo.flat_assoc $ %{} 'FileEntry
      :defs $ {}
        'Body $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Body (:x Number) (:y Number)
          :examples $ []
          :schema nil
        'step-unique $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn step-unique (n)
            let
                init $ [] (Body :x 1 :y 2) (Body :x 3 :y 4)
                final $ loop
                    i 0
                    bs init
                  if (>= i n) bs $ let
                      b0 $ .unwrap-or (.get bs 0) (Body :x 0 :y 0)
                      next-b0 $ Body :x (+ (:x b0) 1) :y (+ (:y b0) 2)
                    recur (+ i 1) (.assoc bs 0 next-b0)
                b0 $ .unwrap-or (.get final 0) (Body :x 0 :y 0)
                b1 $ .unwrap-or (.get final 1) (Body :x 0 :y 0)
              + (:x b0) (:y b0) (:x b1) (:y b1)
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'shared-elem-safety $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn shared-elem-safety ()
            let
                b0 $ Body :x 10 :y 20
                bs $ [] b0 b0
                bs2 $ .assoc bs 0 (Body :x 99 :y 88)
                a $ .unwrap-or (.get bs2 0) (Body :x 0 :y 0)
                b $ .unwrap-or (.get bs2 1) (Body :x 0 :y 0)
              + (* (:x a) 1000) (:x b)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            + (step-unique 500) (shared-elem-safety)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.flat_assoc
"#;
  let wasm = compile_snapshot_to_full_perceus_wasm(snap, "demo.flat_assoc", &["Body", "step-unique", "shared-elem-safety", "main!"]);
  let metrics = run_wasm_main_f64(&wasm);
  // step-unique(500): x0 = 501, y0 = 1002, x1 = 3, y1 = 4 -> 1510
  // shared-elem-safety(): a.x = 99, b.x = 10 (NOT mutated!) -> 99010
  assert_eq!(metrics.result, 1510.0 + 99010.0);
  assert_eq!(metrics.live_allocs, 0, "flat-struct in-place assoc must have zero RC leaks");
  // In-place overwrite should avoid allocating 500 Body structs in step-unique.
  assert!(
    metrics.total_allocs < 50,
    "expected O(1) allocations for 500 in-place List<FlatStruct> .assoc iterations, got {}",
    metrics.total_allocs
  );
}

#[test]
fn perceus_counted_list_builder_and_packed_bool_buffer_sieve() {
  let snap = r#"{} (:package |demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.packed_bool/main!) (:mode :native) (:reload-fn 'demo.packed_bool/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'demo.packed_bool $ %{} 'FileEntry
      :defs $ {}
        'make-nums $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn make-nums (n)
            loop
                i 0
                acc $ []
              if (>= i n) acc $ recur (+ i 1) (.append acc (* i 2))
          :examples $ []
          :schema $ quote $ Fn Number (-> (List Number))
        'sieve $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn sieve (n)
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
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                nums $ make-nums 200
                empty-nums $ make-nums 0
                primes $ sieve 1000
                empty-primes $ sieve -5
              + primes empty-primes (count empty-nums) (.unwrap-or (.get nums 199) 0)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.packed_bool
"#;
  let wasm = compile_snapshot_to_full_perceus_wasm(snap, "demo.packed_bool", &["make-nums", "sieve", "main!"]);
  let metrics = run_wasm_main_f64(&wasm);
  // primes(1000) = 168, empty-primes(-5) = 0, count(empty-nums) = 0, nums[199] = 398
  assert_eq!(metrics.result, 168.0 + 398.0);
  assert_eq!(
    metrics.live_allocs, 0,
    "counted builder & packed bool DESC_BUFFER must have zero RC leaks"
  );
  // Pre-allocation avoids ~15 geometric reallocations for make-nums(200) + sieve(1000).
  assert!(
    metrics.total_allocs < 20,
    "expected pre-allocated single-shot allocations for make-nums + sieve, got {}",
    metrics.total_allocs
  );
}

#[test]
fn static_immortal_string_literals_and_str_concat_fast_paths() {
  let _guard = program::lock_program_test_state();
  let snapshot = r#"{} (:package |wasm-perceus-static-str)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.static_str/main!) (:mode :native) (:reload-fn 'demo.static_str/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    |demo.static_str $ %{} 'FileEntry
      :defs $ {}
        'literal-loop $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn literal-loop (n acc)
            if (&<= n 0) acc
              let
                  c $ &str:concat |hello |
                  d $ &str:concat | |hello
                  ok $ if (= c |hello) (if (= d |hello) 1 0) 0
                recur (&- n 1) (&+ acc ok)
          :examples $ []
          :schema $ quote $ Fn Number Number (-> Number)
        'inplace-append-check $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn inplace-append-check ()
            let
                s1 $ &str:concat |a |b
                s2 $ &str:concat s1 |cd
                s3 $ &str:concat s2 |
                shared $ &str:concat |x |y
                branched $ &str:concat shared |z
                ok1 $ if (= s3 |abcd) 10 0
                ok2 $ if (= shared |xy) 20 0
                ok3 $ if (= branched |xyz) 30 0
              &+ ok1 (&+ ok2 ok3)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                lit-score $ literal-loop 500 0
                inplace-score $ inplace-append-check
              &+ lit-score inplace-score
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.static_str
"#;
  let perceus = compile_snapshot_to_perceus(snapshot, "demo.static_str", &["literal-loop", "inplace-append-check", "main!"]);
  let wasm = emit_perceus_program_to_wasm(
    &perceus,
    &PerceusWasmOptions {
      entry: Some(("demo.static_str".to_owned(), "main!".to_owned())),
      ..Default::default()
    },
  )
  .expect("emit static string Perceus wasm");

  let metrics = run_wasm_main_f64(&wasm);
  // 500 literal-loop + 10 + 20 + 30 = 560
  assert_eq!(metrics.result, 560.0);
  assert_eq!(metrics.live_allocs, 0, "all strings must be freed cleanly");
  // literal-loop: 0 allocs; inplace-append-check: s1 (1) + shared (1) + branched (1) = 3 allocs total!
  assert_eq!(
    metrics.total_allocs, 3,
    "static literals, empty-string concat, and in-place append must avoid heap allocation"
  );
  assert!(
    metrics.reuse_hits >= 1,
    "expected at least 1 in-place string append reuse hit, got {}",
    metrics.reuse_hits
  );
}

#[test]
fn static_immortal_zero_capture_closures_zero_allocs_and_zero_leaks() {
  let _guard = program::lock_program_test_state();
  let snapshot = r#"{} (:package |wasm-perceus-static-closures)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.static_closures/main!) (:mode :native) (:reload-fn 'demo.static_closures/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    |demo.static_closures $ %{} 'FileEntry
      :defs $ {}
        'add1 $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn add1 (x) (&+ x 1)
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'apply-fn $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn apply-fn (f x) (f x)
          :examples $ []
          :schema $ quote $ Fn (Fn Number (-> Number)) Number (-> Number)
        'closure-loop $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn closure-loop (n acc)
            if (&<= n 0) acc
              let
                  f add1
                  g $ fn (x)
                    fn-type $ Fn Number (-> Number)
                    &+ x 2
                  a $ apply-fn f (apply-fn f 10)
                  b $ apply-fn g (apply-fn g 10)
                recur (&- n 1) (&+ acc (&+ a b))
          :examples $ []
          :schema $ quote $ Fn Number Number (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            closure-loop 500 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.static_closures
"#;
  let perceus = compile_snapshot_to_perceus(snapshot, "demo.static_closures", &["add1", "apply-fn", "closure-loop", "main!"]);
  let wasm = emit_perceus_program_to_wasm(
    &perceus,
    &PerceusWasmOptions {
      entry: Some(("demo.static_closures".to_owned(), "main!".to_owned())),
      ..Default::default()
    },
  )
  .expect("emit static 0-capture closure Perceus wasm");

  let metrics = run_wasm_main_f64(&wasm);
  // 500 * ((10 + 1 + 1) + (10 + 2 + 2)) = 500 * 26 = 13000
  assert_eq!(metrics.result, 13_000.0);
  assert_eq!(
    metrics.total_allocs, 0,
    "0-capture GlobalRef and lambda closures must perform 0 heap allocations, got {}",
    metrics.total_allocs
  );
  assert_eq!(metrics.live_allocs, 0, "expected $live_allocs == 0");
}

#[test]
fn map_and_set_rc1_dissoc_assoc_steady_state_zero_allocs_and_reuse_hits() {
  let run_steady = |dissoc_cycles: u32, overwrite_cycles: u32| -> RunMetrics {
    let _guard = program::lock_program_test_state();
    let snapshot = format!(
      r#"{{}} (:package |wasm-perceus-map-set-steady)
  :entries $ {{}} $ :default
    {{}} (:description |) (:init-fn 'demo.map_set_steady/main!) (:mode :native) (:reload-fn 'demo.map_set_steady/main!)
      :feature-policy $ {{}}
      :modules $ []
      :type-slots $ {{}}
  :files $ {{}}
    |demo.map_set_steady $ %{{}} 'FileEntry
      :defs $ {{}}
        'build-map $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defn build-map (i n acc)
            if (&>= i n) acc
              recur (&+ i 1) n (assoc acc i (&* i 2))
          :examples $ []
          :schema $ quote $ Fn Number Number (Map Number Number) (-> (Map Number Number))
        'cycle-map $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defn cycle-map (k m)
            if (&<= k 0) m
              let
                  m1 $ dissoc m 10
                  m2 $ assoc m1 10 (&+ 100 k)
                recur (&- k 1) m2
          :examples $ []
          :schema $ quote $ Fn Number (Map Number Number) (-> (Map Number Number))
        'overwrite-map $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defn overwrite-map (k m)
            if (&<= k 0) m
              recur (&- k 1) (assoc m 10 (&+ 500 k))
          :examples $ []
          :schema $ quote $ Fn Number (Map Number Number) (-> (Map Number Number))
        'build-set $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defn build-set (i n acc)
            if (&>= i n) acc
              recur (&+ i 1) n (include acc i)
          :examples $ []
          :schema $ quote $ Fn Number Number (Set Number) (-> (Set Number))
        'cycle-set $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defn cycle-set (k s)
            if (&<= k 0) s
              let
                  s1 $ exclude s 10
                  s2 $ include s1 10
                recur (&- k 1) s2
          :examples $ []
          :schema $ quote $ Fn Number (Set Number) (-> (Set Number))
        'main! $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                m0 $ build-map 0 24 ({{}})
                m1 $ cycle-map {dissoc_cycles} m0
                m2 $ overwrite-map {overwrite_cycles} m1
                v10 $ .unwrap-or (.get m2 10) -1
                mc $ count m2
                s0 $ build-set 0 24 (#{{}})
                s1 $ cycle-set {dissoc_cycles} s0
                has10 $ if (includes? s1 10) 1 0
                sc $ count s1
              &+ mc (&+ sc (&+ v10 has10))
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{{}} 'NsEntry (:doc |)
        :code $ quote $ ns demo.map_set_steady
"#
    );
    let perceus = compile_snapshot_to_perceus(
      &snapshot,
      "demo.map_set_steady",
      &["build-map", "cycle-map", "overwrite-map", "build-set", "cycle-set", "main!"],
    );
    let wasm = emit_perceus_program_to_wasm(
      &perceus,
      &PerceusWasmOptions {
        entry: Some(("demo.map_set_steady".to_owned(), "main!".to_owned())),
        ..Default::default()
      },
    )
    .expect("emit Map/Set steady-state reuse Perceus wasm");
    run_wasm_main_f64(&wasm)
  };

  let metrics_base = run_steady(1, 1);
  let metrics_churn = run_steady(300, 1);
  let metrics_overwrite = run_steady(1, 300);

  // mc(24) + sc(24) + v10(501) + has10(1) = 550
  assert_eq!(metrics_base.result, 550.0);
  assert_eq!(metrics_churn.result, 550.0);
  assert_eq!(metrics_overwrite.result, 550.0);
  assert_eq!(metrics_base.live_allocs, 0);
  assert_eq!(metrics_churn.live_allocs, 0, "expected zero leaked Map/Set allocations");
  assert_eq!(metrics_overwrite.live_allocs, 0, "expected zero leaked Map/Set allocations");

  // Compressed HAMT node resizes during steady-state dissoc+assoc / exclude+include recycle freed
  // nodes through exact segregated free-list buckets, yielding 0 bytes of linear-memory bump growth.
  assert_eq!(
    metrics_churn.heap_ptr, metrics_base.heap_ptr,
    "expected 0 bytes of linear-memory bump growth across 299 extra dissoc+assoc & exclude+include cycles (base={}, churn={})",
    metrics_base.heap_ptr, metrics_churn.heap_ptr
  );
  assert!(
    metrics_churn.reuse_hits >= 1_200,
    "expected >= 1200 in-place reuse hits across 600 dissoc/assoc & exclude/include cycles, got {}",
    metrics_churn.reuse_hits
  );

  // Existing-key rc == 1 HAMT value overwrites mutate the compressed leaf entry in place with 0 $alloc calls.
  assert_eq!(
    metrics_overwrite.total_allocs, metrics_base.total_allocs,
    "expected 0 $alloc calls across 299 extra rc == 1 existing-key assoc overwrites (base={}, overwrite={})",
    metrics_base.total_allocs, metrics_overwrite.total_allocs
  );
  assert!(
    metrics_overwrite.reuse_hits >= metrics_base.reuse_hits + 299,
    "expected in-place HAMT leaf reuse hits on every existing-key overwrite (base={}, overwrite={})",
    metrics_base.reuse_hits,
    metrics_overwrite.reuse_hits
  );
}

#[test]
fn map_and_set_geometric_growth_250_entries_log_allocs() {
  let _guard = program::lock_program_test_state();
  let snapshot = r#"{} (:package |wasm-perceus-map-set-growth)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.map_set_growth/main!) (:mode :native) (:reload-fn 'demo.map_set_growth/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    |demo.map_set_growth $ %{} 'FileEntry
      :defs $ {}
        'build-map $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn build-map (i n acc)
            if (&>= i n) acc
              recur (&+ i 1) n (assoc acc i (&* i 3))
          :examples $ []
          :schema $ quote $ Fn Number Number (Map Number Number) (-> (Map Number Number))
        'build-set $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn build-set (i n acc)
            if (&>= i n) acc
              recur (&+ i 1) n (include acc i)
          :examples $ []
          :schema $ quote $ Fn Number Number (Set Number) (-> (Set Number))
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                m $ build-map 0 250 ({})
                v0 $ .unwrap-or (.get m 0) -1
                v17 $ .unwrap-or (.get m 17) -1
                v249 $ .unwrap-or (.get m 249) -1
                mc $ count m
                s $ build-set 0 250 (#{})
                s-ok $ if (includes? s 249) 1 0
                sc $ count s
              &+ mc (&+ sc (&+ v0 (&+ v17 (&+ v249 s-ok))))
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.map_set_growth
"#;
  let perceus = compile_snapshot_to_perceus(snapshot, "demo.map_set_growth", &["build-map", "build-set", "main!"]);
  let wasm = emit_perceus_program_to_wasm(
    &perceus,
    &PerceusWasmOptions {
      entry: Some(("demo.map_set_growth".to_owned(), "main!".to_owned())),
      ..Default::default()
    },
  )
  .expect("emit 250-entry Map/Set HAMT growth Perceus wasm");

  let metrics = run_wasm_main_f64(&wasm);
  // mc(250) + sc(250) + v0(0) + v17(51) + v249(747) + s-ok(1) = 1299
  assert_eq!(metrics.result, 1_299.0);
  assert_eq!(
    metrics.live_allocs, 0,
    "expected zero leaked allocations after 250-entry HAMT Map/Set growth"
  );
  let heap_used = metrics.heap_ptr - metrics.initial_heap_ptr;
  assert!(
    heap_used <= 32_768,
    "expected bounded linear-memory usage (<= 32 KB) for 250-entry HAMT Map + Set with free-list recycling, got {heap_used} bytes"
  );
  assert!(
    metrics.reuse_hits >= 480,
    "expected >= 480 in-place root/node reuse hits across 500 HAMT inserts, got {}",
    metrics.reuse_hits
  );
}

fn wasm_string_fnv1a_hash(s: &str) -> u32 {
  let mut h = (DESC_STRING as u32) ^ 0x811C_9DC5;
  for &b in s.as_bytes() {
    h ^= u32::from(b);
    h = h.wrapping_mul(0x0100_0193);
  }
  h
}

///Deterministically constructs `wanted` distinct 6-character ASCII strings that all produce the
///exact same 32-bit FNV-1a hash (`target_hash`) under `$dispatch_hash_borrow`, forcing 32-way
///HAMT traversal through all 7 5-bit levels (`shift = 0..=30`) into a depth-7 `DESC_HAMT_COLL_*`
///hash-collision leaf bucket (`shift == 35`).
fn find_fnv1a_colliding_strings(target_hash: u32, wanted: usize) -> Vec<String> {
  const ALPHABET: &[u8; 64] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz_-";
  const PRIME: u32 = 0x0100_0193;
  // Modular inverse of PRIME mod 2^32 via 5 Newton-Raphson iterations.
  let mut prime_inv = 1u32;
  for _ in 0..5 {
    prime_inv = prime_inv.wrapping_mul(2u32.wrapping_sub(PRIME.wrapping_mul(prime_inv)));
  }
  assert_eq!(PRIME.wrapping_mul(prime_inv), 1);

  const TABLE_LEN: usize = 1 << 19;
  const TABLE_MASK: usize = TABLE_LEN - 1;
  let mut keys = vec![u32::MAX; TABLE_LEN];
  let mut vals = vec![0u32; TABLE_LEN];
  let seed = (DESC_STRING as u32) ^ 0x811C_9DC5;

  for idx in 0..(64u32 * 64 * 64) {
    let b0 = ALPHABET[(idx & 63) as usize];
    let b1 = ALPHABET[((idx >> 6) & 63) as usize];
    let b2 = ALPHABET[((idx >> 12) & 63) as usize];
    let h0 = (seed ^ u32::from(b0)).wrapping_mul(PRIME);
    let h1 = (h0 ^ u32::from(b1)).wrapping_mul(PRIME);
    let h2 = (h1 ^ u32::from(b2)).wrapping_mul(PRIME);
    if h2 == u32::MAX {
      continue;
    }
    let mut slot = (h2 as usize) & TABLE_MASK;
    while keys[slot] != u32::MAX && keys[slot] != h2 {
      slot = (slot + 1) & TABLE_MASK;
    }
    if keys[slot] == u32::MAX {
      keys[slot] = h2;
      vals[slot] = idx;
    }
  }

  let mut out = Vec::with_capacity(wanted);
  for sfx in 0..(64u32 * 64 * 64) {
    let b3 = ALPHABET[(sfx & 63) as usize];
    let b4 = ALPHABET[((sfx >> 6) & 63) as usize];
    let b5 = ALPHABET[((sfx >> 12) & 63) as usize];
    // Invert FNV-1a backwards from target_hash across b5, b4, b3:
    let h5_pre = target_hash.wrapping_mul(prime_inv) ^ u32::from(b5);
    let h4_pre = h5_pre.wrapping_mul(prime_inv) ^ u32::from(b4);
    let h3_pre = h4_pre.wrapping_mul(prime_inv) ^ u32::from(b3);
    if h3_pre == u32::MAX {
      continue;
    }
    let mut slot = (h3_pre as usize) & TABLE_MASK;
    while keys[slot] != u32::MAX {
      if keys[slot] == h3_pre {
        let pfx = vals[slot];
        let bytes = [
          ALPHABET[(pfx & 63) as usize],
          ALPHABET[((pfx >> 6) & 63) as usize],
          ALPHABET[((pfx >> 12) & 63) as usize],
          b3,
          b4,
          b5,
        ];
        let candidate = String::from_utf8(bytes.to_vec()).expect("valid ASCII collision key");
        assert_eq!(wasm_string_fnv1a_hash(&candidate), target_hash);
        if !out.contains(&candidate) {
          out.push(candidate);
          if out.len() == wanted {
            return out;
          }
        }
        break;
      }
      slot = (slot + 1) & TABLE_MASK;
    }
  }
  panic!("expected at least {wanted} colliding strings for hash {target_hash:#x}");
}

#[test]
fn hamt_persistent_snapshots_rc_gt_1_structural_sharing_and_rc_1_inplace_zero_leaks() {
  let _guard = program::lock_program_test_state();
  let snapshot = r#"{} (:package |wasm-perceus-hamt-snapshots)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.hamt_snap/main!) (:mode :native) (:reload-fn 'demo.hamt_snap/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    |demo.hamt_snap $ %{} 'FileEntry
      :defs $ {}
        'Entry $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Entry (:id Number) (:tag String)
          :examples $ []
          :schema nil
        'build-heap-map $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn build-heap-map (i n acc)
            if (&>= i n) acc
              recur (&+ i 1) n
                assoc acc (str |key- i) (Entry :id (&* i 10) :tag (str |val- i))
          :examples $ []
          :schema $ quote $ Fn Number Number (Map String Entry) (-> (Map String Entry))
        'linear-bump $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn linear-bump (i n m)
            if (&>= i n) m
              recur (&+ i 1) n
                assoc m (str |key- i) (Entry :id (&+ (&* i 10) 1) :tag (str |up- i))
          :examples $ []
          :schema $ quote $ Fn Number Number (Map String Entry) (-> (Map String Entry))
        'entry-id-or $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn entry-id-or (m k fallback)
            match (.get m k)
              (:some e) (:id e)
              (:none) fallback
          :examples $ []
          :schema $ quote $ Fn (Map String Entry) String Number (-> Number)
        'build-heap-set $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn build-heap-set (i n acc)
            if (&>= i n) acc
              recur (&+ i 1) n (include acc (str |elem- i))
          :examples $ []
          :schema $ quote $ Fn Number Number (Set String) (-> (Set String))
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                snap0 $ build-heap-map 0 150 ({})
                branch1 $ .assoc (.dissoc snap0 |key-5 |key-77 |key-149) |key-5 (Entry :id 5555 :tag |override) |key-extra (Entry :id 9999 :tag |added)
                branch2 $ linear-bump 0 40 branch1
                snap-ok $ and
                  &= (count snap0) 150
                  &= (entry-id-or snap0 |key-0 -1) 0
                  &= (entry-id-or snap0 |key-5 -1) 50
                  &= (entry-id-or snap0 |key-39 -1) 390
                  &= (entry-id-or snap0 |key-77 -1) 770
                  &= (entry-id-or snap0 |key-149 -1) 1490
                  not (contains? snap0 |key-extra)
                branch-ok $ and
                  &= (count branch2) 149
                  &= (entry-id-or branch2 |key-0 -1) 1
                  &= (entry-id-or branch2 |key-5 -1) 51
                  &= (entry-id-or branch2 |key-39 -1) 391
                  &= (entry-id-or branch2 |key-40 -1) 400
                  &= (entry-id-or branch2 |key-77 -1) -1
                  &= (entry-id-or branch2 |key-149 -1) -1
                  &= (entry-id-or branch2 |key-extra -1) 9999
                s-snap $ build-heap-set 0 150 (#{})
                s-branch $ .include (.exclude s-snap |elem-12 |elem-88 |elem-140) |elem-12 |elem-new-1 |elem-new-2
                set-ok $ and
                  &= (count s-snap) 150
                  includes? s-snap |elem-12
                  includes? s-snap |elem-88
                  includes? s-snap |elem-140
                  not (includes? s-snap |elem-new-1)
                  &= (count s-branch) 150
                  includes? s-branch |elem-12
                  not (includes? s-branch |elem-88)
                  not (includes? s-branch |elem-140)
                  includes? s-branch |elem-new-1
                  includes? s-branch |elem-new-2
              +
                if snap-ok 1 0
                if branch-ok 2 0
                if set-ok 4 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.hamt_snap
"#;
  let perceus = compile_snapshot_to_perceus(
    snapshot,
    "demo.hamt_snap",
    &["Entry", "build-heap-map", "linear-bump", "entry-id-or", "build-heap-set", "main!"],
  );
  let wasm = emit_perceus_program_to_wasm(
    &perceus,
    &PerceusWasmOptions {
      entry: Some(("demo.hamt_snap".to_owned(), "main!".to_owned())),
      ..Default::default()
    },
  )
  .expect("emit HAMT persistent snapshot + rc==1 linear update wasm");

  let metrics = run_wasm_main_f64(&wasm);
  assert_eq!(
    metrics.result, 7.0,
    "all persistent snapshot and rc==1 linear branch checks must pass"
  );
  assert_eq!(
    metrics.live_allocs, 0,
    "expected $live_allocs == 0 across shared & linear heap HAMTs"
  );
  assert!(
    metrics.reuse_hits >= 300,
    "expected >= 300 rc == 1 HAMT reuse hits across initial builds and linear overwrites, got {}",
    metrics.reuse_hits
  );
}

#[test]
fn hamt_depth7_hash_collision_leaf_buckets_map_and_set_zero_leaks() {
  let _guard = program::lock_program_test_state();
  let colliding = find_fnv1a_colliding_strings(0x1234_5678, 4);
  let (k0, k1, k2, k3) = (&colliding[0], &colliding[1], &colliding[2], &colliding[3]);
  assert_ne!(k0, k1);
  assert_ne!(k1, k2);
  assert_ne!(k2, k3);

  let snapshot = format!(
    r#"{{}} (:package |wasm-perceus-hamt-collisions)
  :entries $ {{}} $ :default
    {{}} (:description |) (:init-fn 'demo.hamt_coll/main!) (:mode :native) (:reload-fn 'demo.hamt_coll/main!)
      :feature-policy $ {{}}
      :modules $ []
      :type-slots $ {{}}
  :files $ {{}}
    |demo.hamt_coll $ %{{}} 'FileEntry
      :defs $ {{}}
        'main! $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                k0 |{k0}
                k1 |{k1}
                k2 |{k2}
                k3 |{k3}
                same-hash $ and
                  &= (&hash k0) (&hash k1)
                  &= (&hash k1) (&hash k2)
                  &= (&hash k2) (&hash k3)
                m0 $ .assoc ({{}}) k0 |v0 k1 |v1 k2 |v2 k3 |v3 |other-a |va |other-b |vb
                lookup-ok $ and
                  &= (count m0) 6
                  &= (.unwrap-or (.get m0 k0) |miss) |v0
                  &= (.unwrap-or (.get m0 k1) |miss) |v1
                  &= (.unwrap-or (.get m0 k2) |miss) |v2
                  &= (.unwrap-or (.get m0 k3) |miss) |v3
                  &= (.unwrap-or (.get m0 |other-a) |miss) |va
                  &= (.unwrap-or (.get m0 |other-b) |miss) |vb
                  &= (.unwrap-or (.get m0 |absent) |miss) |miss
                ; Persistent snapshot rc > 1 vs path-copied collision leaf overwrite + linear overwrite
                m-up-1 $ assoc m0 k2 |v2-tmp
                m-up $ assoc m-up-1 k2 |v2-new
                cow-ok $ and
                  &= (.unwrap-or (.get m0 k2) |miss) |v2
                  &= (.unwrap-or (.get m-up k2) |miss) |v2-new
                  &= (.unwrap-or (.get m-up k0) |miss) |v0
                  &= (.unwrap-or (.get m-up k1) |miss) |v1
                  &= (.unwrap-or (.get m-up k3) |miss) |v3
                  &= (count m-up) 6
                ; Dissoc compaction 4 -> 3 -> 2 -> 1 (collapses collision leaf up 7 levels) -> 0
                d3 $ dissoc m0 k1
                d2 $ dissoc d3 k3
                d1 $ dissoc d2 k0
                d0 $ dissoc d1 k2
                dissoc-ok $ and
                  &= (count d3) 5
                  not (contains? d3 k1)
                  &= (.unwrap-or (.get d3 k2) |miss) |v2
                  &= (count d2) 4
                  &= (count d1) 3
                  &= (.unwrap-or (.get d1 k2) |miss) |v2
                  &= (.unwrap-or (.get d1 |other-a) |miss) |va
                  &= (count d0) 2
                  = d0 (.assoc ({{}}) |other-b |vb |other-a |va)
                ; Permuted insertion order into collision leaf must compare = and produce identical &hash
                m-rev $ .assoc ({{}}) k3 |v3 |other-b |vb k1 |v1 k0 |v0 |other-a |va k2 |v2
                eq-hash-ok $ and
                  = m0 m-rev
                  &= (&hash m0) (&hash m-rev)
                  not (= m0 m-up)
                ; Set<String> depth-7 collision leaf + compaction + order-independent = and &hash
                s0 $ .include (#{{}}) k0 k1 k2 k3 |other-a
                s-rev $ .include (#{{}}) |other-a k3 k1 k0 k2
                s-collapsed $ exclude (exclude (exclude s0 k1) k2) k0
                s-empty-coll $ exclude s-collapsed k3
                set-ok $ and
                  &= (count s0) 5
                  includes? s0 k0
                  includes? s0 k1
                  includes? s0 k2
                  includes? s0 k3
                  = s0 s-rev
                  &= (&hash s0) (&hash s-rev)
                  &= (count s-collapsed) 2
                  includes? s-collapsed k3
                  includes? s-collapsed |other-a
                  = s-empty-coll (#{{}} |other-a)
                ; Iteration, keys, to-list, and EDN formatting over collision buckets
                iter-count $ foldl m0 0 (fn (acc _pair) (&+ acc 1))
                iter-ok $ and
                  &= iter-count 6
                  &= (count (keys m0)) 6
                  &= (count (&map:to-list m0)) 6
                  &= (count (&set:to-list s0)) 5
                  &> (&str:count (format-cirru-edn m0)) 10
              +
                if same-hash 1 0
                if lookup-ok 2 0
                if cow-ok 4 0
                if dissoc-ok 8 0
                if eq-hash-ok 16 0
                if set-ok 32 0
                if iter-ok 64 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{{}} 'NsEntry (:doc |)
        :code $ quote $ ns demo.hamt_coll
"#
  );

  let perceus = compile_snapshot_to_perceus(&snapshot, "demo.hamt_coll", &["main!"]);
  let wasm = emit_perceus_program_to_wasm(
    &perceus,
    &PerceusWasmOptions {
      entry: Some(("demo.hamt_coll".to_owned(), "main!".to_owned())),
      ..Default::default()
    },
  )
  .expect("emit depth-7 HAMT collision leaf Perceus wasm");

  let metrics = run_wasm_main_f64(&wasm);
  assert_eq!(
    metrics.result, 127.0,
    "all 7 depth-7 HAMT hash-collision bucket checks must pass (got bitmask {})",
    metrics.result as u32
  );
  assert_eq!(
    metrics.live_allocs, 0,
    "expected $live_allocs == 0 across depth-7 HAMT collision buckets"
  );
}

#[test]
fn hamt_order_independent_eq_and_hash_after_mixed_assoc_dissoc_churn() {
  let _guard = program::lock_program_test_state();
  let snapshot = r#"{} (:package |wasm-perceus-hamt-eq-hash)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.hamt_eq/main!) (:mode :native) (:reload-fn 'demo.hamt_eq/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    |demo.hamt_eq $ %{} 'FileEntry
      :defs $ {}
        'map-asc $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn map-asc (i n acc)
            if (&>= i n) acc
              recur (&+ i 1) n (assoc acc i (&+ (&* i 7) 3))
          :examples $ []
          :schema $ quote $ Fn Number Number (Map Number Number) (-> (Map Number Number))
        'map-desc-extra $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn map-desc-extra (i acc)
            if (&< i -40) acc
              recur (&- i 1) (assoc acc i (&* i 100))
          :examples $ []
          :schema $ quote $ Fn Number (Map Number Number) (-> (Map Number Number))
        'map-prune-fix $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn map-prune-fix (i acc)
            if (&>= i 140) acc
              if (&< i 0)
                recur (&+ i 1) (dissoc acc i)
                if (&>= i 90)
                  recur (&+ i 1) (dissoc acc i)
                  recur (&+ i 1) (assoc acc i (&+ (&* i 7) 3))
          :examples $ []
          :schema $ quote $ Fn Number (Map Number Number) (-> (Map Number Number))
        'set-asc $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn set-asc (i n acc)
            if (&>= i n) acc
              recur (&+ i 1) n (include acc i)
          :examples $ []
          :schema $ quote $ Fn Number Number (Set Number) (-> (Set Number))
        'set-desc-churn $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn set-desc-churn (i acc)
            if (&< i 0) acc
              recur (&- i 1) (include acc i)
          :examples $ []
          :schema $ quote $ Fn Number (Set Number) (-> (Set Number))
        'set-prune $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn set-prune (i n acc)
            if (&>= i n) acc
              recur (&+ i 1) n (exclude acc i)
          :examples $ []
          :schema $ quote $ Fn Number Number (Set Number) (-> (Set Number))
        'smap-asc $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn smap-asc (i n acc)
            if (&>= i n) acc
              recur (&+ i 1) n (assoc acc (str |s- i) (&* i 5))
          :examples $ []
          :schema $ quote $ Fn Number Number (Map String Number) (-> (Map String Number))
        'smap-churn $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn smap-churn (i acc)
            if (&< i 0) acc
              let
                  m1 $ assoc acc (str |tmp- i) i
                  m2 $ assoc m1 (str |s- i) (&* i 5)
                recur (&- i 1) (dissoc m2 (str |tmp- i))
          :examples $ []
          :schema $ quote $ Fn Number (Map String Number) (-> (Map String Number))
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                ma $ map-asc 0 90 ({})
                mb $ map-prune-fix -40 (map-desc-extra 139 ({}))
                sa $ set-asc 0 90 (#{})
                sb $ set-prune 90 140 (set-desc-churn 139 (#{}))
                sma $ smap-asc 0 60 ({})
                smb $ smap-churn 59 ({})
              +
                if (= ma mb) 1 0
                if (&= (&hash ma) (&hash mb)) 2 0
                if (not (= ma (assoc mb 45 -999))) 4 0
                if (= sa sb) 8 0
                if (&= (&hash sa) (&hash sb)) 16 0
                if (and (= sma smb) (&= (&hash sma) (&hash smb))) 32 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.hamt_eq
"#;
  let perceus = compile_snapshot_to_perceus(
    snapshot,
    "demo.hamt_eq",
    &[
      "map-asc",
      "map-desc-extra",
      "map-prune-fix",
      "set-asc",
      "set-desc-churn",
      "set-prune",
      "smap-asc",
      "smap-churn",
      "main!",
    ],
  );
  let wasm = emit_perceus_program_to_wasm(
    &perceus,
    &PerceusWasmOptions {
      entry: Some(("demo.hamt_eq".to_owned(), "main!".to_owned())),
      ..Default::default()
    },
  )
  .expect("emit HAMT order-independent eq & hash Perceus wasm");

  let metrics = run_wasm_main_f64(&wasm);
  assert_eq!(
    metrics.result, 63.0,
    "order-independent HAMT equality and hashing after mixed assoc/dissoc churn must pass (got bitmask {})",
    metrics.result as u32
  );
  assert_eq!(metrics.live_allocs, 0, "expected $live_allocs == 0");
}

#[test]
fn hamt_all_operations_hofs_destruct_and_codecs_parity_zero_leaks() {
  let snapshot = r#"{} (:package |wasm-perceus-hamt-ops)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.hamt_ops/main!) (:mode :native) (:reload-fn 'demo.hamt_ops/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    |demo.hamt_ops $ %{} 'FileEntry
      :defs $ {}
        'drain-map-sum $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn drain-map-sum (m acc)
            match (&map:destruct m)
              (:some _k v rest-m) (recur rest-m (&+ acc v))
              (:none) acc
          :examples $ []
          :schema $ quote $ Fn (Map String Number) Number (-> Number)
        'drain-set-sum $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn drain-set-sum (s acc)
            match (&set:destruct s)
              (:some elem rest-s) (recur rest-s (&+ acc elem))
              (:none) acc
          :examples $ []
          :schema $ quote $ Fn (Set Number) Number (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                m1 $ {} (|a 10) (|b 20) (|c 30)
                m2 $ {} (|b 25) (|d 40)
                merged $ merge m1 m2
                merge-ok $ and
                  &= (count merged) 4
                  &= (.unwrap-or (.get merged |a) -1) 10
                  &= (.unwrap-or (.get merged |b) -1) 25
                  &= (.unwrap-or (.get merged |c) -1) 30
                  &= (.unwrap-or (.get merged |d) -1) 40
                ks $ keys merged
                vs $ &map:vals merged
                pairs $ &map:to-list merged
                destruct-sum $ drain-map-sum merged 0
                fold-sum $ foldl merged 0 (fn (acc pair) (&+ acc (&list:nth pair 1)))
                mapped-list $ .map-list merged (fn (pair) (&* (&list:nth pair 1) 2))
                mapped-vals $ .map-values merged (fn (v) (&+ v 1))
                mapped-keys $ .map-keys merged (fn (k) (&str:concat |k- k))
                filtered-map $ filter merged (fn (pair) (&>= (&list:nth pair 1) 25))
                fmkv-map $ filter-map-kv merged
                  fn (k v)
                    if (&>= v 25)
                      MapEntryDecision :keep k (&* v 10)
                      MapEntryDecision :drop
                map-ops-ok $ and
                  = ks (#{} |a |b |c |d)
                  &= (count vs) 4
                  &= (count pairs) 4
                  &= destruct-sum 105
                  &= fold-sum 105
                  &= (foldl mapped-list 0 (fn (a x) (&+ a x))) 210
                  &= (.unwrap-or (.get mapped-vals |b) -1) 26
                  &= (.unwrap-or (.get mapped-keys |k-b) -1) 25
                  = filtered-map ({} (|b 25) (|c 30) (|d 40))
                  = fmkv-map ({} (|b 250) (|c 300) (|d 400))
                s1 $ #{} 1 2 3 4
                s2 $ #{} 3 4 5 6
                su $ union s1 s2
                sd $ difference s1 s2
                si $ intersection s1 s2
                s-destruct-sum $ drain-set-sum su 0
                s-fold-sum $ foldl su 0 (fn (acc x) (&+ acc x))
                s-filtered $ filter su (fn (x) (&> x 3))
                s-mapped $ .map sd (fn (x) (&* x 10))
                set-ops-ok $ and
                  = su (#{} 1 2 3 4 5 6)
                  = sd (#{} 1 2)
                  = si (#{} 3 4)
                  &= (count (&set:to-list su)) 6
                  &= s-destruct-sum 21
                  &= s-fold-sum 21
                  = s-filtered (#{} 4 5 6)
                  = s-mapped (#{} 10 20)
                edn-str $ format-cirru-edn merged
                jdoc $ JsonValue :object
                  {}
                    |a $ JsonValue :number 10
                    |b $ JsonValue :number 25
                    |c $ JsonValue :number 30
                    |d $ JsonValue :number 40
                json-str $ json:stringify jdoc
                json-roundtrip-ok $ match (json:parse json-str)
                  (:ok parsed) (= parsed jdoc)
                  (:err _) false
                codecs-ok $ and
                  &> (&str:count (str merged)) 5
                  &> (&str:count edn-str) 10
                  &= json-str "|{\"a\":10,\"b\":25,\"c\":30,\"d\":40}"
                  , json-roundtrip-ok
              +
                if merge-ok 1 0
                if map-ops-ok 2 0
                if set-ops-ok 4 0
                if codecs-ok 8 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.hamt_ops
"#;
  let wasm = compile_snapshot_to_full_perceus_wasm(snapshot, "demo.hamt_ops", &["drain-map-sum", "drain-set-sum", "main!"]);

  let metrics = run_wasm_main_f64(&wasm);
  assert_eq!(
    metrics.result, 15.0,
    "all HAMT Map/Set ops, HOFs, destruct, and EDN/JSON serialization checks must pass (got bitmask {})",
    metrics.result as u32
  );
  assert_eq!(
    metrics.live_allocs, 0,
    "expected $live_allocs == 0 across all HAMT operations & codecs"
  );
}

#[test]
fn hamt_lru_1000_entries_25000_ops_sub_50ms_and_bounded_memory() {
  let _guard = program::lock_program_test_state();
  let snapshot = r#"{} (:package |wasm-perceus-hamt-lru)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.hamt_lru/main!) (:mode :native) (:reload-fn 'demo.hamt_lru/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    |demo.hamt_lru $ %{} 'FileEntry
      :defs $ {}
        'seed-lru $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn seed-lru (i n acc)
            if (&>= i n) acc
              recur (&+ i 1) n (assoc acc i (&* i 2))
          :examples $ []
          :schema $ quote $ Fn Number Number (Map Number Number) (-> (Map Number Number))
        'churn-lru $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn churn-lru (step limit window m)
            if (&>= step limit) m
              let
                  m1 $ dissoc m step
                  new-k $ &+ step window
                recur (&+ step 1) limit window (assoc m1 new-k (&* new-k 2))
          :examples $ []
          :schema $ quote $ Fn Number Number Number (Map Number Number) (-> (Map Number Number))
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                m0 $ seed-lru 0 1000 ({})
                m-final $ churn-lru 0 50000 1000 m0
                c $ count m-final
                evicted-gone $ if (or (contains? m-final 0) (contains? m-final 49999)) -100000 0
                first-live $ .unwrap-or (.get m-final 50000) -1
                last-live $ .unwrap-or (.get m-final 50999) -1
              &+ c (&+ evicted-gone (&+ first-live last-live))
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.hamt_lru
"#;
  let perceus = compile_snapshot_to_perceus(snapshot, "demo.hamt_lru", &["seed-lru", "churn-lru", "main!"]);
  let wasm = emit_perceus_program_to_wasm(
    &perceus,
    &PerceusWasmOptions {
      entry: Some(("demo.hamt_lru".to_owned(), "main!".to_owned())),
      ..Default::default()
    },
  )
  .expect("emit 1000-entry 50000-step HAMT LRU Perceus wasm");

  let engine = Engine::default();
  let module = WasmModule::new(&engine, &wasm).expect("compile HAMT LRU wasm in wasmtime");
  let mut store = Store::new(&engine, ());
  let instance = Instance::new(&mut store, &module, &[]).expect("instantiate HAMT LRU wasm");

  let initial_heap_ptr = instance
    .get_typed_func::<(), i32>(&mut store, "__perceus_heap_ptr")
    .expect("get __perceus_heap_ptr")
    .call(&mut store, ())
    .expect("call __perceus_heap_ptr");

  let main_fn = instance
    .get_typed_func::<(), f64>(&mut store, "main")
    .expect("get exported main () -> f64");

  let start = std::time::Instant::now();
  let result = main_fn.call(&mut store, ()).expect("execute HAMT LRU main");
  let elapsed = start.elapsed();

  let live_allocs = instance
    .get_typed_func::<(), i32>(&mut store, "__perceus_live_allocs")
    .expect("get __perceus_live_allocs")
    .call(&mut store, ())
    .expect("call __perceus_live_allocs");
  let heap_ptr = instance
    .get_typed_func::<(), i32>(&mut store, "__perceus_heap_ptr")
    .expect("get __perceus_heap_ptr")
    .call(&mut store, ())
    .expect("call __perceus_heap_ptr");
  let heap_used = heap_ptr - initial_heap_ptr;

  // c(1000) + evicted-gone(0) + first-live(100000) + last-live(101998) = 202998
  eprintln!(
    "[hamt-lru-bench] 1000 entries x 50000 steps (100000 HAMT ops): elapsed={elapsed:?}, heap_used={heap_used} bytes, live_allocs={live_allocs}"
  );
  assert_eq!(result, 202_998.0);
  assert_eq!(live_allocs, 0, "expected $live_allocs == 0 after 100,000 HAMT LRU ops");
  assert!(
    heap_used <= 262_144,
    "expected bounded linear memory (<= 256 KB) across 1,000-entry x 50,000-step HAMT LRU churn, got {heap_used} bytes"
  );
  if std::env::var_os("CALCIT_BENCH_ASSERT").is_some() {
    assert!(
      elapsed.as_millis() < 50,
      "expected 1,000-entry x 50,000-step (100,000 HAMT ops) LRU execution < 50 ms, took {elapsed:?}"
    );
  }
}

#[test]
fn hamt_scalar_set_and_map_inside_decoded_struct_and_enum_drops_zero_leaks() {
  // Module 1: Decode and immediately drop a nominal struct & enum containing `Set<Number>`,
  // `Set<Tag>`, and `Map<Number, Number>` without projecting the Set/Map fields or using any
  // Set/Map expressions elsewhere in the module.
  {
    let _guard = program::lock_program_test_state();
    let snapshot = r#"{} (:package |wasm-perceus-hamt-scalar-nominal-drop)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.hamt_nom_drop/main!) (:mode :native) (:reload-fn 'demo.hamt_nom_drop/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    |demo.hamt_nom_drop $ %{} 'FileEntry
      :defs $ {}
        'ScalarBag $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct ScalarBag
            :tags $ Set Number
            :scores $ Map Number Number
          :examples $ []
          :schema $ quote StructDef
        'ScalarWrap $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum ScalarWrap
            :bag ScalarBag
            :raw $ Set Number
          :examples $ []
          :schema $ quote EnumDef
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                ok-bag $ match (try-parse-cirru-edn-as "|%{} :ScalarBag (:tags (#{} 1 2 3 4)) (:scores ({} (10 20) (30 40)))" demo.hamt_nom_drop/ScalarBag)
                  (:ok _s) 1
                  (:err _) 0
                ok-wrap $ match (try-parse-cirru-edn-as "|%:: :ScalarWrap :raw (#{} 5 6 7)" demo.hamt_nom_drop/ScalarWrap)
                  (:ok _w) 2
                  (:err _) 0
              &+ ok-bag ok-wrap
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.hamt_nom_drop
"#;
    let perceus = compile_snapshot_to_perceus(snapshot, "demo.hamt_nom_drop", &["ScalarBag", "ScalarWrap", "main!"]);
    let wasm = emit_perceus_program_to_wasm(
      &perceus,
      &PerceusWasmOptions {
        entry: Some(("demo.hamt_nom_drop".to_owned(), "main!".to_owned())),
        ..Default::default()
      },
    )
    .expect("emit decoded scalar Set/Map struct/enum drop Perceus wasm");

    let metrics = run_wasm_main_f64(&wasm);
    assert_eq!(metrics.result, 3.0);
    assert_eq!(
      metrics.live_allocs, 0,
      "dropping decoded struct/enum containing Set<Scalar> and Map<Scalar, Scalar> must free inner HAMT root_ptr nodes"
    );
  }

  // Module 2: `encode-map-as` producing `Map<Tag, Number>` from a flat scalar struct in a module
  // with no other Map expressions, immediately dropped after encoding.
  {
    let _guard = program::lock_program_test_state();
    let snapshot = r#"{} (:package |wasm-perceus-hamt-scalar-encode-drop)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.hamt_enc_drop/main!) (:mode :native) (:reload-fn 'demo.hamt_enc_drop/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    |demo.hamt_enc_drop $ %{} 'FileEntry
      :defs $ {}
        'FlatScores $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct FlatScores (:a Number) (:b Number) (:c Number)
          :examples $ []
          :schema $ quote StructDef
        'consume-encoded $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn consume-encoded (fs)
            let
                _m $ assert-type
                  encode-map-as fs demo.hamt_enc_drop/FlatScores
                  Map Tag Number
              , 42
          :examples $ []
          :schema $ quote $ Fn FlatScores (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            consume-encoded (FlatScores :a 1 :b 2 :c 3)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.hamt_enc_drop
"#;
    let perceus = compile_snapshot_to_perceus(snapshot, "demo.hamt_enc_drop", &["FlatScores", "consume-encoded", "main!"]);
    let wasm = emit_perceus_program_to_wasm(
      &perceus,
      &PerceusWasmOptions {
        entry: Some(("demo.hamt_enc_drop".to_owned(), "main!".to_owned())),
        ..Default::default()
      },
    )
    .expect("emit encode-map-as Map<Tag, Number> drop Perceus wasm");

    let metrics = run_wasm_main_f64(&wasm);
    assert_eq!(metrics.result, 42.0);
    assert_eq!(
      metrics.live_allocs, 0,
      "dropping Map<Tag, Number> produced by encode-map-as must free inner HAMT root_ptr nodes"
    );
  }
}

#[test]
fn edn_value_struct_map_decode_prefers_tag_over_incompatible_string_regardless_of_hamt_order() {
  let _guard = program::lock_program_test_state();
  let snapshot = r#"{} (:package |wasm-perceus-edn-struct-tag-order)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.edn_tag_order/main!) (:mode :native) (:reload-fn 'demo.edn_tag_order/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    |demo.edn_tag_order $ %{} 'FileEntry
      :defs $ {}
        'OrderBox $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct OrderBox
            :a Number
            :b Number
            :c Number
            :e Number
            :i Number
            :q Number
            :title String
          :examples $ []
          :schema $ quote StructDef
        'decode-suite $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn decode-suite ()
            let
                both-keys $ EdnValue :map
                  {}
                    (EdnValue :string |a) (EdnValue :string |bad-a)
                    (EdnValue :tag |a) (EdnValue :number 10)
                    (EdnValue :tag |b) (EdnValue :number 20)
                    (EdnValue :string |b) (EdnValue :string |bad-b)
                    (EdnValue :string |c) (EdnValue :string |bad-c)
                    (EdnValue :tag |c) (EdnValue :number 30)
                    (EdnValue :tag |e) (EdnValue :number 40)
                    (EdnValue :string |e) (EdnValue :string |bad-e)
                    (EdnValue :string |i) (EdnValue :string |bad-i)
                    (EdnValue :tag |i) (EdnValue :number 50)
                    (EdnValue :tag |q) (EdnValue :number 60)
                    (EdnValue :string |q) (EdnValue :string |bad-q)
                    (EdnValue :string |title) (EdnValue :number 999)
                    (EdnValue :tag |title) (EdnValue :string (&str:concat |o |k))
                both-ok $ match (try-decode-map-as both-keys demo.edn_tag_order/OrderBox)
                  (:ok box)
                    and
                      &= (&+ (:a box) (&+ (:b box) (&+ (:c box) (&+ (:e box) (&+ (:i box) (:q box)))))) 210
                      &= (:title box) |ok
                  (:err _) false
                str-only $ EdnValue :map
                  {}
                    (EdnValue :string |a) (EdnValue :number 1)
                    (EdnValue :string |b) (EdnValue :number 2)
                    (EdnValue :string |c) (EdnValue :number 3)
                    (EdnValue :string |e) (EdnValue :number 4)
                    (EdnValue :string |i) (EdnValue :number 5)
                    (EdnValue :string |q) (EdnValue :number 6)
                    (EdnValue :string |title) (EdnValue :string |fallback)
                str-only-ok $ match (try-decode-map-as str-only demo.edn_tag_order/OrderBox)
                  (:ok box) (and (&= (:q box) 6) (&= (:title box) |fallback))
                  (:err _) false
                str-bad-cleanup $ EdnValue :map
                  {}
                    (EdnValue :tag |title) (EdnValue :string (&str:concat |heap- |title))
                    (EdnValue :tag |a) (EdnValue :number 1)
                    (EdnValue :tag |b) (EdnValue :number 2)
                    (EdnValue :tag |c) (EdnValue :number 3)
                    (EdnValue :tag |e) (EdnValue :number 4)
                    (EdnValue :tag |i) (EdnValue :number 5)
                    (EdnValue :string |q) (EdnValue :string |bad-fallback)
                str-bad-err $ result:err? (try-decode-map-as str-bad-cleanup demo.edn_tag_order/OrderBox)
                tag-bad-no-fallback $ EdnValue :map
                  {}
                    (EdnValue :tag |a) (EdnValue :string |bad-tag)
                    (EdnValue :string |a) (EdnValue :number 10)
                    (EdnValue :tag |b) (EdnValue :number 20)
                    (EdnValue :tag |c) (EdnValue :number 30)
                    (EdnValue :tag |e) (EdnValue :number 40)
                    (EdnValue :tag |i) (EdnValue :number 50)
                    (EdnValue :tag |q) (EdnValue :number 60)
                    (EdnValue :tag |title) (EdnValue :string |ok)
                tag-bad-err $ result:err? (try-decode-map-as tag-bad-no-fallback demo.edn_tag_order/OrderBox)
              &+ (if both-ok 1 0)
                &+ (if str-only-ok 2 0)
                  &+ (if str-bad-err 4 0)
                    if tag-bad-err 8 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'hamt-root-slot $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn hamt-root-slot (ev)
            bit-and (&hash ev) 31
          :examples $ []
          :schema $ quote $ Fn EdnValue (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                field-names $ [] |a |b |c |e |i |q
                has-str-before-tag $ any? field-names
                  fn (k)
                    fn-type $ Fn String (-> Bool)
                    &< (hamt-root-slot (EdnValue :string k)) (hamt-root-slot (EdnValue :tag k))
                has-tag-before-str $ any? field-names
                  fn (k)
                    fn-type $ Fn String (-> Bool)
                    &< (hamt-root-slot (EdnValue :tag k)) (hamt-root-slot (EdnValue :string k))
              &+ (decode-suite)
                &+ (if has-str-before-tag 16 0)
                  if has-tag-before-str 32 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.edn_tag_order
"#;
  let perceus = compile_snapshot_to_perceus(
    snapshot,
    "demo.edn_tag_order",
    &["OrderBox", "decode-suite", "hamt-root-slot", "main!"],
  );
  let native_suite =
    calcit_core::run_program(Arc::from("demo.edn_tag_order"), Arc::from("decode-suite"), &[]).expect("run decode-suite on Native");
  assert_eq!(native_suite, calcit_core::calcit::Calcit::Number(15.0));

  let wasm = emit_perceus_program_to_wasm(
    &perceus,
    &PerceusWasmOptions {
      entry: Some(("demo.edn_tag_order".to_owned(), "main!".to_owned())),
      ..Default::default()
    },
  )
  .expect("emit EdnValue struct tag-order Perceus wasm");

  let metrics = run_wasm_main_f64(&wasm);
  // 15 (decode-suite parity with Native) + 16 (str hashes before tag) + 32 (tag hashes before str) = 63
  assert_eq!(metrics.result, 63.0);
  assert_eq!(
    metrics.live_allocs, 0,
    "EdnValue struct-map decoding must drop all intermediate heap allocations on both ok and err paths"
  );
}

#[test]
fn hamt_nan_list_number_key_value_and_set_equality_and_lookup() {
  let _guard = program::lock_program_test_state();
  let snapshot = r#"{} (:package |wasm-perceus-hamt-nan-list)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.hamt_nan_list/main!) (:mode :native) (:reload-fn 'demo.hamt_nan_list/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    |demo.hamt_nan_list $ %{} 'FileEntry
      :defs $ {}
        'mk-nan-list $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn mk-nan-list (seed)
            let
                nan-v $ &/ (&- seed seed) 0
              [] 1 nan-v 3
          :examples $ []
          :schema $ quote $ Fn Number (-> (List Number))
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                xs1 $ mk-nan-list 7
                xs2 $ mk-nan-list 99
                xs-num $ [] 1 2 3
                m-key $ {} (xs1 (&str:concat |found- |nan))
                key-get-ok $ match (&map:get m-key xs2)
                  (:some v) (&= v |found-nan)
                  (:none) false
                key-contains-ok $ and (contains? m-key xs2) (not (contains? m-key xs-num))
                key-overwrite-ok $ &= (count (assoc m-key xs2 |updated)) 1
                val-eq-ok $ and
                  &= ({} (:k (mk-nan-list 1))) ({} (:k (mk-nan-list 2)))
                  not (&= ({} (:k (mk-nan-list 1))) ({} (:k xs-num)))
                s $ include (#{} (mk-nan-list 3)) (mk-nan-list 4)
                set-ok $ and
                  &= (count s) 1
                  contains? s (mk-nan-list 5)
                  not (contains? s xs-num)
                  &= (#{} (mk-nan-list 6)) (#{} (mk-nan-list 7))
              &+ (if key-get-ok 1 0)
                &+ (if key-contains-ok 2 0)
                  &+ (if key-overwrite-ok 4 0)
                    &+ (if val-eq-ok 8 0)
                      if set-ok 16 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.hamt_nan_list
"#;
  let perceus = compile_snapshot_to_perceus(snapshot, "demo.hamt_nan_list", &["mk-nan-list", "main!"]);
  let wasm = emit_perceus_program_to_wasm(
    &perceus,
    &PerceusWasmOptions {
      entry: Some(("demo.hamt_nan_list".to_owned(), "main!".to_owned())),
      ..Default::default()
    },
  )
  .expect("emit NaN List<Number> HAMT Perceus wasm");

  let metrics = run_wasm_main_f64(&wasm);
  assert_eq!(metrics.result, 31.0);
  assert_eq!(metrics.live_allocs, 0);
}

#[test]
fn hamt_val_eq_distinguishes_string_symbol_and_buffer_descriptors() {
  let _guard = program::lock_program_test_state();
  let snapshot = r#"{} (:package |wasm-perceus-hamt-str-sym-buf)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.hamt_str_sym/main!) (:mode :native) (:reload-fn 'demo.hamt_str_sym/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    |demo.hamt_str_sym $ %{} 'FileEntry
      :defs $ {}
        'StrSymBuf $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defunion StrSymBuf String Symbol Buffer
          :examples $ []
          :schema nil
        'mk-union-map $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn mk-union-map (v)
            {} (1 v)
          :examples $ []
          :schema $ quote $ Fn StrSymBuf (-> (Map Number StrSymBuf))
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                b-x $ &buffer:from-utf8 |x
                m-str-1 $ {} (1 (&str:concat |x |))
                m-str-2 $ {} (1 |x)
                m-sym $ {} (1 'x)
                m-buf $ {} (1 b-x)
                any-str-sym-neq $ not (&= (any:box m-str-1) (any:box m-sym))
                any-str-buf-neq $ not (&= (any:box m-str-1) (any:box m-buf))
                any-sym-buf-neq $ not (&= (any:box m-sym) (any:box m-buf))
                any-str-str-eq $ &= (any:box m-str-1) (any:box m-str-2)
                direct-map-neq $ and
                  not (&= m-str-1 m-sym)
                  not (&= m-str-1 m-buf)
                  not (&= m-sym m-buf)
                u-str $ mk-union-map |x
                u-sym $ mk-union-map 'x
                u-buf $ mk-union-map (&buffer:from-utf8 |x)
                union-neq $ and
                  not (&= u-str u-sym)
                  not (&= u-str u-buf)
                  not (&= u-sym u-buf)
                  &= u-str (mk-union-map (&str:concat |x |))
                key-any-neq $ and
                  not (&= (any:box ({} (|x 1))) (any:box ({} ('x 1))))
                  not (&= (any:box (#{} |x)) (any:box (#{} 'x)))
                  not (&= (#{} |x) (#{} 'x))
              &+ (if (and any-str-sym-neq any-str-buf-neq any-sym-buf-neq any-str-str-eq direct-map-neq) 1 0)
                &+ (if union-neq 2 0)
                  if key-any-neq 4 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.hamt_str_sym
"#;
  let perceus = compile_snapshot_to_perceus(snapshot, "demo.hamt_str_sym", &["StrSymBuf", "mk-union-map", "main!"]);
  let wasm = emit_perceus_program_to_wasm(
    &perceus,
    &PerceusWasmOptions {
      entry: Some(("demo.hamt_str_sym".to_owned(), "main!".to_owned())),
      ..Default::default()
    },
  )
  .expect("emit String vs Symbol vs Buffer HAMT Perceus wasm");

  let metrics = run_wasm_main_f64(&wasm);
  assert_eq!(metrics.result, 7.0);
  assert_eq!(metrics.live_allocs, 0);
}

#[test]
fn hamt_dyn_box_trait_objects_as_set_elements_and_map_keys_and_values() {
  let _guard = program::lock_program_test_state();
  let snapshot = r#"{} (:package |wasm-perceus-hamt-dyn-trait)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.hamt_dyn/main!) (:mode :native) (:reload-fn 'demo.hamt_dyn/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    |demo.hamt_dyn $ %{} 'FileEntry
      :defs $ {}
        'Scorer $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait Scorer
            .score $ Fn Self (-> Number)
          :examples $ []
          :schema nil
        'AltMetric $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait AltMetric
            .metric $ Fn Self (-> Number)
          :examples $ []
          :schema nil
        'Card $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Card (:title String) (:pts Number) (:impls Scorer AltMetric)
          :examples $ []
          :schema nil
        'Card:Scorer $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl Card Scorer
            .score $ fn (self)
              fn-type $ Fn Card (-> Number)
              &+ (:pts self) (&str:count (:title self))
          :examples $ []
          :schema nil
        'Card:AltMetric $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl Card AltMetric
            .metric $ fn (self)
              fn-type $ Fn Card (-> Number)
              &* (:pts self) 10
          :examples $ []
          :schema nil
        'Badge $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum Badge (:gold String) (:flat Number) (:impls Scorer AltMetric)
          :examples $ []
          :schema nil
        'Badge:Scorer $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl Badge Scorer
            .score $ fn (self)
              fn-type $ Fn Badge (-> Number)
              match self
                (:gold s) (&str:count s)
                (:flat v) , v
          :examples $ []
          :schema nil
        'Badge:AltMetric $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl Badge AltMetric
            .metric $ fn (self)
              fn-type $ Fn Badge (-> Number)
              match self
                (:gold s) (&+ 100 (&str:count s))
                (:flat v) (&+ 100 v)
          :examples $ []
          :schema nil
        'mk-card-dyn $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn mk-card-dyn (prefix suffix pts)
            dyn:box (Card :title (&str:concat prefix suffix) :pts pts) Scorer
          :examples $ []
          :schema $ quote $ Fn String String Number (-> (Dyn Scorer))
        'mk-num-hash $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn mk-num-hash (x)
            dyn:box x Hash
          :examples $ []
          :schema $ quote $ Fn Number (-> (Dyn Hash))
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                c1 $ mk-card-dyn |ac |e 10
                c1-dup $ mk-card-dyn |a |ce 10
                c2 $ mk-card-dyn |ac |e 99
                b1 $ dyn:box (Badge :flat 42) Scorer
                b1-dup $ dyn:box (Badge :flat (&+ 40 2)) Scorer
                n1 $ mk-num-hash 42
                n1-dup $ mk-num-hash (&+ 40 2)
                n2 $ mk-num-hash 43
                nan1 $ mk-num-hash (&/ 0 0)
                nan2 $ mk-num-hash (&- (&/ 1 0) (&/ 1 0))
                bool-t $ dyn:box true Hash
                tag-k $ dyn:box :ready Hash
                str-h1 $ dyn:box (&str:concat |he |llo) Hash
                str-h2 $ dyn:box |hello Hash
                alt-card $ dyn:box (Card :title |ace :pts 10) AltMetric
                alt-badge $ dyn:box (Badge :flat 42) AltMetric
                num-tostr $ dyn:box 42 ToString
                eq-hash-ok $ and
                  &= c1 c1-dup
                  not (&= c1 c2)
                  &= b1 b1-dup
                  not (&= c1 b1)
                  &= n1 n1-dup
                  not (&= n1 n2)
                  &= nan1 nan2
                  not (&= n1 bool-t)
                  not (&= bool-t tag-k)
                  &= str-h1 str-h2
                  &= (&hash c1) (&hash c1-dup)
                  &= (&hash b1) (&hash b1-dup)
                  &= (&hash n1) (&hash n1-dup)
                  &= (&hash nan1) (&hash nan2)
                  &= (&hash str-h1) (&hash str-h2)
                  not (&= (any:box (mk-num-hash 42)) (any:box num-tostr))
                  &= (&+ (.metric alt-card) (.metric alt-badge)) 242
                s-user $ include (include (include (#{} (mk-card-dyn |ac |e 10)) (mk-card-dyn |a |ce 10)) (dyn:box (Badge :flat 42) Scorer)) (dyn:box (Badge :flat 42) Scorer)
                s-scalar $ include (include (include (include (include (#{} (mk-num-hash 42)) (mk-num-hash 42)) (mk-num-hash (&/ 0 0))) (mk-num-hash (&- (&/ 1 0) (&/ 1 0)))) (dyn:box true Hash)) (dyn:box (&str:concat |ok |!) Hash)
                set-ok $ and
                  &= (count s-user) 2
                  contains? s-user (mk-card-dyn |ace | 10)
                  contains? s-user (dyn:box (Badge :flat 42) Scorer)
                  not (contains? s-user (mk-card-dyn |ace | 99))
                  &= (count s-scalar) 4
                  contains? s-scalar (mk-num-hash 42)
                  contains? s-scalar (mk-num-hash (&/ 0 0))
                  contains? s-scalar (dyn:box true Hash)
                  contains? s-scalar (dyn:box |ok! Hash)
                  not (contains? s-scalar (dyn:box false Hash))
                  &= (#{} (mk-card-dyn |ac |e 10) (dyn:box (Badge :flat 7) Scorer)) (#{} (dyn:box (Badge :flat 7) Scorer) (mk-card-dyn |a |ce 10))
                m-keys $ {}
                  (mk-num-hash 42) |num-hit
                  (mk-num-hash (&/ 0 0)) |nan-hit
                  (dyn:box (&str:concat |ac |e) Hash) |str-hit
                  (dyn:box :ready Hash) |tag-hit
                m-user-keys $ {}
                  (mk-card-dyn |ac |e 10) |card-hit
                  (dyn:box (Badge :gold (&str:concat |st |ar)) Scorer) |badge-hit
                map-key-ok $ and
                  &= (count (assoc m-keys (mk-num-hash 42) |num-hit)) 4
                  &= (count (assoc m-user-keys (mk-card-dyn |a |ce 10) |card-hit)) 2
                  match (&map:get m-keys (mk-num-hash 42))
                    (:some v) (&= v |num-hit)
                    (:none) false
                  match (&map:get m-keys (mk-num-hash (&- (&/ 1 0) (&/ 1 0))))
                    (:some v) (&= v |nan-hit)
                    (:none) false
                  match (&map:get m-keys (dyn:box |ace Hash))
                    (:some v) (&= v |str-hit)
                    (:none) false
                  match (&map:get m-keys (dyn:box :ready Hash))
                    (:some v) (&= v |tag-hit)
                    (:none) false
                  match (&map:get m-user-keys (mk-card-dyn |ace | 10))
                    (:some v) (&= v |card-hit)
                    (:none) false
                  match (&map:get m-user-keys (dyn:box (Badge :gold |star) Scorer))
                    (:some v) (&= v |badge-hit)
                    (:none) false
                  match (&map:get m-user-keys (mk-card-dyn |ace | 99))
                    (:some _) false
                    (:none) true
                map-val-ok $ and
                  &=
                    {} (:a (mk-num-hash 42)) (:b (mk-num-hash (&/ 0 0))) (:c (dyn:box (&str:concat |ac |e) Hash))
                    {} (:a (mk-num-hash (&+ 40 2))) (:b (mk-num-hash (&- (&/ 1 0) (&/ 1 0)))) (:c (dyn:box |ace Hash))
                  &=
                    {} (:a (mk-card-dyn |ac |e 10))
                    {} (:a (mk-card-dyn |a |ce 10))
                  not
                    &=
                      {} (:a (mk-card-dyn |ac |e 10))
                      {} (:a (mk-card-dyn |ac |e 99))
              &+ (if eq-hash-ok 1 0)
                &+ (if set-ok 2 0)
                  &+ (if map-key-ok 4 0)
                    if map-val-ok 8 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.hamt_dyn
"#;
  let perceus = compile_snapshot_to_perceus(
    snapshot,
    "demo.hamt_dyn",
    &[
      "Scorer",
      "AltMetric",
      "Card",
      "Card:Scorer",
      "Card:AltMetric",
      "Badge",
      "Badge:Scorer",
      "Badge:AltMetric",
      "mk-card-dyn",
      "mk-num-hash",
      "main!",
    ],
  );
  let wasm = emit_perceus_program_to_wasm(
    &perceus,
    &PerceusWasmOptions {
      entry: Some(("demo.hamt_dyn".to_owned(), "main!".to_owned())),
      ..Default::default()
    },
  )
  .expect("emit dyn:box HAMT Set/Map Perceus wasm");

  let metrics = run_wasm_main_f64(&wasm);
  assert_eq!(metrics.result, 15.0);
  assert_eq!(
    metrics.live_allocs, 0,
    "dyn:box trait objects in Set, Map keys, and Map values must drop to 0 live_allocs"
  );
}

#[test]
fn hamt_decoded_bool_and_tag_list_and_tuple_keys_match_typed_lookup_and_repeat() {
  let _guard = program::lock_program_test_state();
  let snapshot = r#"{} (:package |wasm-perceus-hamt-scalar-list-hash)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.scalar_list_hash/main!) (:mode :native) (:reload-fn 'demo.scalar_list_hash/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    |demo.scalar_list_hash $ %{} 'FileEntry
      :defs $ {}
        'BoolListMapHolder $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct BoolListMapHolder
            :bools $ Map (List Bool) Number
            :tags $ Map (List Tag) Number
            :bset $ Set (List Bool)
            :tset $ Set (Tuple Bool Tag)
          :examples $ []
          :schema $ quote StructDef
        'dirty-freelist! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn dirty-freelist! ()
            let
                _a $ [] 3.141592653589793
                _b $ [] 2.718281828459045 1.4142135623730951
              , 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                _d1 $ dirty-freelist!
                raw "|%{} :BoolListMapHolder (:bools ({} (([] false) 10) (([] true false) 20))) (:tags ({} (([] :alpha) 30) (([] :beta :alpha) 40))) (:bset (#{} ([] false))) (:tset (#{} ([] false :alpha)))"
                codec-ok $ match (try-parse-cirru-edn-as raw demo.scalar_list_hash/BoolListMapHolder)
                  (:ok h)
                    let
                        _d2 $ dirty-freelist!
                        rep-false $ repeat false 1
                        lit-false $ [] false
                        lit-tf $ [] true false
                        rep-alpha $ repeat :alpha 1
                        lit-ba $ [] :beta :alpha
                        tup-fa $ assert-type ([] false :alpha) (Tuple Bool Tag)
                      and
                        &= (&hash rep-false) (&hash lit-false)
                        &= (&hash rep-alpha) (&hash ([] :alpha))
                        match (&map:get (:bools h) lit-false)
                          (:some v) (&= v 10)
                          (:none) false
                        match (&map:get (:bools h) rep-false)
                          (:some v) (&= v 10)
                          (:none) false
                        match (&map:get (:bools h) lit-tf)
                          (:some v) (&= v 20)
                          (:none) false
                        match (&map:get (:tags h) rep-alpha)
                          (:some v) (&= v 30)
                          (:none) false
                        match (&map:get (:tags h) lit-ba)
                          (:some v) (&= v 40)
                          (:none) false
                        contains? (:bset h) rep-false
                        contains? (:tset h) tup-fa
                        &= (:bset h) (#{} rep-false)
                  (:err _) false
                refined-dyn-ok $ and
                  &= (dyn:box 1 ToString) (dyn:box (assert-type 1 Int32) ToString)
                  &= (&hash (dyn:box 1 ToString)) (&hash (dyn:box (assert-type 1 Int32) ToString))
              &+ (if codec-ok 1 0) (if refined-dyn-ok 2 0)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.scalar_list_hash
"#;
  let perceus = compile_snapshot_to_perceus(
    snapshot,
    "demo.scalar_list_hash",
    &["BoolListMapHolder", "dirty-freelist!", "main!"],
  );
  let wasm = emit_perceus_program_to_wasm(
    &perceus,
    &PerceusWasmOptions {
      entry: Some(("demo.scalar_list_hash".to_owned(), "main!".to_owned())),
      ..Default::default()
    },
  )
  .expect("emit List<Bool|Tag> codec vs typed HAMT lookup Perceus wasm");

  let metrics = run_wasm_main_f64(&wasm);
  assert_eq!(metrics.result, 3.0);
  assert_eq!(metrics.live_allocs, 0);
}
