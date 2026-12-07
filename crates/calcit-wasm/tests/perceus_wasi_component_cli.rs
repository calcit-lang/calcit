use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::sync::Arc;

use calcit_core::call_stack::CallStackList;
use calcit_core::program;
use calcit_core::runner::preprocess;
use calcit_core::typed_ir::{TypedProgram, lower_compiled_program};
use calcit_wasm::{PerceusWasmOptions, WasiWorld, WasmBoundary, emit_perceus_wasm_module};
use wasmtime::{Caller, Engine, Instance, Linker, Module, Store};

fn compile_snapshot_text_to_typed_program(
  snapshot_text: &str,
  ns: &str,
  defs: &[&str],
) -> (TypedProgram, program::ProgramTestStateGuard) {
  let guard = program::lock_program_test_state();
  calcit_core::codegen::set_codegen_mode(true);
  let edn = cirru_edn::parse(snapshot_text).expect("parse snapshot");
  let mut snap = calcit_core::snapshot::load_snapshot_data(&edn, "calcit.cirru").expect("load snapshot");
  let core = calcit_core::load_core_snapshot().expect("load core snapshot");
  for (core_ns, file) in core.files {
    snap.files.entry(core_ns).or_insert(file);
  }
  let project_ns: HashSet<String> = HashSet::from([ns.to_owned()]);
  preprocess::set_project_namespaces(&project_ns);
  drop(preprocess::take_advisories());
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
  let (blocking, _) = preprocess::split_blocking_advisories(preprocess::take_advisories());
  warnings.borrow_mut().extend(blocking);
  let project_warnings: Vec<_> = warnings
    .into_inner()
    .into_iter()
    .filter(|w| w.location().ns.as_ref() != calcit_core::calcit::CORE_NS)
    .collect();
  assert!(project_warnings.is_empty(), "unexpected preprocess warnings: {project_warnings:?}");
  let compiled = program::clone_compiled_program_snapshot().expect("clone compiled snapshot");
  let typed = lower_compiled_program(&compiled, Some(&project_ns)).expect("lower to TypedProgram");
  (typed, guard)
}

#[test]
fn cabi_realloc_and_canonical_abi_share_perceus_heap_with_zero_leaks() {
  let snapshot = r#"{} (:package |cabi-test)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'app.main
    %{} 'FileEntry
      :defs $ {}
        'Badge $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Badge (:zebra String) (:alpha Int32) (:active Bool)
          :examples $ []
          :schema $ quote StructDef
        'host-echo $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-import host-echo (s) |env |host-echo
          :examples $ []
          :schema $ quote $ Fn String (-> String)
        'transform-badge $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export transform-badge (badge items)
            let
                echoed $ host-echo (:zebra badge)
                total $ assert-type (+ (:alpha badge) (count items)) Int32
              if (:active badge)
                Result :ok $ Badge :zebra (str echoed |!) :alpha total :active true
                Result :err |inactive-badge
          :examples $ []
          :schema $ quote $ Fn app.main/Badge (List String)
            -> $ Result app.main/Badge String
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.main
"#;

  let (typed, _prog_guard) =
    compile_snapshot_text_to_typed_program(snapshot, "app.main", &["Badge", "host-echo", "transform-badge", "main!"]);
  let wasm_bytes = emit_perceus_wasm_module(
    &typed,
    &PerceusWasmOptions {
      entry: Some(("app.main".to_owned(), "main!".to_owned())),
      wasi: false,
      boundary: WasmBoundary::Component,
      world: WasiWorld::Command,
      emit_core: true,
      initial_memory_pages: None,
    },
  )
  .expect("emit Perceus Component core module");

  let engine = Engine::default();
  let module = Module::new(&engine, &wasm_bytes).expect("compile module in Wasmtime");
  let mut linker = Linker::new(&engine);
  linker
    .func_wrap(
      "env",
      "host-echo",
      |mut caller: Caller<'_, ()>, s_ptr: i32, s_len: i32, retptr: i32| {
        let mem = caller.get_export("memory").and_then(|e| e.into_memory()).expect("memory");
        let realloc = caller
          .get_export("cabi_realloc")
          .and_then(|e| e.into_func())
          .expect("cabi_realloc")
          .typed::<(i32, i32, i32, i32), i32>(&caller)
          .expect("typed cabi_realloc");
        let input = mem.data(&caller)[(s_ptr as usize)..((s_ptr + s_len) as usize)].to_vec();
        let mut out = b"host:".to_vec();
        out.extend_from_slice(&input);
        let dst = realloc.call(&mut caller, (0, 0, 1, out.len() as i32)).expect("host cabi_realloc");
        mem.data_mut(&mut caller)[(dst as usize)..((dst as usize) + out.len())].copy_from_slice(&out);
        let rp = retptr as usize;
        mem.data_mut(&mut caller)[rp..rp + 4].copy_from_slice(&dst.to_le_bytes());
        mem.data_mut(&mut caller)[rp + 4..rp + 8].copy_from_slice(&(out.len() as i32).to_le_bytes());
      },
    )
    .expect("link host-echo");

  let mut store = Store::new(&engine, ());
  let instance = linker.instantiate(&mut store, &module).expect("instantiate");
  let memory = instance.get_memory(&mut store, "memory").expect("memory");
  let cabi_realloc = instance
    .get_typed_func::<(i32, i32, i32, i32), i32>(&mut store, "cabi_realloc")
    .expect("cabi_realloc");
  let live_allocs = instance
    .get_typed_func::<(), i32>(&mut store, "__perceus_live_allocs")
    .expect("__perceus_live_allocs");
  let total_allocs = instance
    .get_typed_func::<(), i32>(&mut store, "__perceus_total_allocs")
    .expect("__perceus_total_allocs");
  let heap_ptr = instance
    .get_typed_func::<(), i32>(&mut store, "__perceus_heap_ptr")
    .expect("__perceus_heap_ptr");
  let transform = instance
    .get_typed_func::<(i32, i32, i32, i32, i32, i32), i32>(&mut store, "transform-badge")
    .expect("transform-badge");
  let post_transform = instance
    .get_typed_func::<i32, ()>(&mut store, "cabi_post_transform-badge")
    .expect("cabi_post_transform-badge");

  assert_eq!(live_allocs.call(&mut store, ()).unwrap(), 0);

  // 1. Exercise `cabi_realloc` across small (<1024), large (>=1024), resize, and over-aligned (`align = 64`) blocks!
  let p_small = cabi_realloc.call(&mut store, (0, 0, 4, 48)).unwrap();
  memory.data_mut(&mut store)[(p_small as usize)..(p_small as usize + 5)].copy_from_slice(b"hello");
  assert_eq!(live_allocs.call(&mut store, ()).unwrap(), 1);

  let p_grown = cabi_realloc.call(&mut store, (p_small, 48, 8, 8192)).unwrap();
  assert_eq!(&memory.data(&store)[(p_grown as usize)..(p_grown as usize + 5)], b"hello");
  assert_eq!(live_allocs.call(&mut store, ()).unwrap(), 1);
  // Shrink to zero frees the block and returns sentinel `align`.
  let sentinel = cabi_realloc.call(&mut store, (p_grown, 8192, 8, 0)).unwrap();
  assert_eq!(sentinel, 8);
  assert_eq!(live_allocs.call(&mut store, ()).unwrap(), 0);

  // Over-aligned allocation (`align = 64`).
  let p_aligned = cabi_realloc.call(&mut store, (0, 0, 64, 256)).unwrap();
  assert_eq!(p_aligned % 64, 0, "cabi_realloc must honor align=64");
  assert_eq!(live_allocs.call(&mut store, ()).unwrap(), 1);
  let _ = cabi_realloc.call(&mut store, (p_aligned, 256, 64, 0)).unwrap();
  assert_eq!(live_allocs.call(&mut store, ()).unwrap(), 0);

  // 2. Invoke Canonical ABI export `transform-badge` + `cabi_post_transform-badge` in a loop and verify zero leaks + free-list reuse!
  let mut heap_after_warmup = 0i32;
  for i in 0..50 {
    let zebra = format!("user-{i:02}");
    let z_ptr = cabi_realloc.call(&mut store, (0, 0, 1, zebra.len() as i32)).unwrap();
    memory.data_mut(&mut store)[(z_ptr as usize)..(z_ptr as usize + zebra.len())].copy_from_slice(zebra.as_bytes());

    let item0 = b"one";
    let item1 = b"two";
    let i0_ptr = cabi_realloc.call(&mut store, (0, 0, 1, item0.len() as i32)).unwrap();
    memory.data_mut(&mut store)[(i0_ptr as usize)..(i0_ptr as usize + item0.len())].copy_from_slice(item0);
    let i1_ptr = cabi_realloc.call(&mut store, (0, 0, 1, item1.len() as i32)).unwrap();
    memory.data_mut(&mut store)[(i1_ptr as usize)..(i1_ptr as usize + item1.len())].copy_from_slice(item1);
    let list_ptr = cabi_realloc.call(&mut store, (0, 0, 4, 16)).unwrap();
    let lp = list_ptr as usize;
    memory.data_mut(&mut store)[lp..lp + 4].copy_from_slice(&i0_ptr.to_le_bytes());
    memory.data_mut(&mut store)[lp + 4..lp + 8].copy_from_slice(&(item0.len() as i32).to_le_bytes());
    memory.data_mut(&mut store)[lp + 8..lp + 12].copy_from_slice(&i1_ptr.to_le_bytes());
    memory.data_mut(&mut store)[lp + 12..lp + 16].copy_from_slice(&(item1.len() as i32).to_le_bytes());

    // Badge WIT declaration order: (:zebra String, :alpha Int32, :active Bool) -> flat (z_ptr, z_len, alpha, active)
    let retptr = transform
      .call(&mut store, (z_ptr, zebra.len() as i32, 40, 1, list_ptr, 2))
      .expect("call transform-badge");
    let rp = retptr as usize;
    let disc = memory.data(&store)[rp];
    assert_eq!(disc, 0, "expected Result :ok");
    let out_z_ptr = i32::from_le_bytes(memory.data(&store)[rp + 4..rp + 8].try_into().unwrap()) as usize;
    let out_z_len = i32::from_le_bytes(memory.data(&store)[rp + 8..rp + 12].try_into().unwrap()) as usize;
    let out_alpha = i32::from_le_bytes(memory.data(&store)[rp + 12..rp + 16].try_into().unwrap());
    let out_active = memory.data(&store)[rp + 16];
    let out_zebra = std::str::from_utf8(&memory.data(&store)[out_z_ptr..out_z_ptr + out_z_len]).unwrap();
    assert_eq!(out_zebra, format!("host:user-{i:02}!"));
    assert_eq!(out_alpha, 42);
    assert_eq!(out_active, 1);

    post_transform.call(&mut store, retptr).expect("cabi_post_transform-badge");
    assert_eq!(
      live_allocs.call(&mut store, ()).unwrap(),
      0,
      "iteration {i} leaked Perceus/CABI allocations"
    );
    if i == 1 {
      heap_after_warmup = heap_ptr.call(&mut store, ()).unwrap();
    } else if i > 1 {
      assert_eq!(
        heap_ptr.call(&mut store, ()).unwrap(),
        heap_after_warmup,
        "Perceus free-list must recycle CABI + guest blocks without advancing heap_ptr"
      );
    }
  }
  assert!(
    total_allocs.call(&mut store, ()).unwrap() > 250,
    "expected > 250 Perceus + CABI allocations recycled through free lists"
  );
}

#[test]
fn perceus_json_cirru_edn_and_datashape_codecs_roundtrip_with_zero_leaks() {
  let snapshot = r#"{} (:package |codecs-test)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'app.main
    %{} 'FileEntry
      :defs $ {}
        'Item $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Item (:title String) (:qty Number) (:note (Option String))
          :examples $ []
          :schema $ quote StructDef
        'Order $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Order (:id String) (:paid Bool) (:rev Int32) (:items (List app.main/Item))
          :examples $ []
          :schema $ quote StructDef
        'decode-siblings $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export decode-siblings ()
            match (try-parse-cirru-edn-as "|EDN_SIBLING_SOURCE" (List (List Number)))
              (:ok rows) (count rows)
              (:err _) -1
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'invalid-json $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export invalid-json (n)
            .len $ json-stringify $ [] 42 n
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                o0 $ Order :id |ord-1 :paid true :rev (assert-type 7 Int32) :items
                  []
                    Item :title |键盘😀 :qty 2 :note $ Option :some |urgent
                    Item :title |线缆 :qty 5 :note $ Option :none
                edn-str $ format-cirru-edn o0
                parsed-ok $ match (try-parse-cirru-edn-as edn-str 'Order)
                  (:ok o1)
                    let
                        items $ :items o1
                        first-ok $ match (.get items 0)
                          (:some item)
                            and (= (:title item) |键盘😀) (= (:qty item) 2)
                              match (:note item)
                                (:some note) (= note |urgent)
                                (:none) false
                          (:none) false
                        second-ok $ match (.get items 1)
                          (:some item)
                            and (= (:title item) |线缆) (= (:qty item) 5)
                              match (:note item)
                                (:some _) false
                                (:none) true
                          (:none) false
                      if
                        and (= (:id o1) |ord-1) (:paid o1) (= (:rev o1) 7) (= (count items) 2) first-ok second-ok
                        , 1 0
                  (:err _e) 0
                parsed-bad $ match (try-parse-cirru-edn-as "|%{} 'Order (:id 123)" 'Order)
                  (:ok _o) 0
                  (:err _e) 2
                jv-res $ json:parse "|{\"b\":2,\"a\":[true,null,\"hi\\u0021\"]}"
                json-ok $ match jv-res
                  (:ok jv)
                    let
                        compact $ .to-json jv
                        pretty $ .to-json-pretty jv
                      if
                        and (.includes? compact "|\"a\":[true,null,\"hi!\"]") (.includes? pretty "|\n  \"a\":")
                        , 4 0
                  (:err _e) 0
                json-tiny $ match (json:parse |1e-309)
                  (:ok jv)
                    match jv
                      (:number value) (if (and (> value 1e-310) (< value 1e-308)) 64 0)
                      _ 0
                  (:err _) 0
                json-roundtrip $ let
                    n $ + 1 $ / 1 134217728
                    text $ json:stringify $ JsonValue :number n
                  if (= text |1.0000000074505806)
                    match (json:parse text)
                      (:ok result)
                        match result
                          (:number decoded) (if (= decoded n) 256 0)
                          _ 0
                      (:err _) 0
                    , 0
                json-compensating-exponent $ match (json:parse |JSON_LONG_SIGNIFICAND)
                  (:ok result)
                    match result
                      (:number decoded) (if (= decoded 1) 512 0)
                      _ 0
                  (:err _) 0
                json-zero $ match (json:parse |0e400)
                  (:ok jv)
                    match jv
                      (:number value) (if (= value 0) 128 0)
                      _ 0
                  (:err _) 0
                json-bad $ match (json:parse "|{\"unterminated\": [1, 2")
                  (:ok _jv) 0
                  (:err _e) 8
                raw-map $ {} (|title (any:box |鼠标)) (|qty (any:box 3))
                map-dec-ok $ match (try-decode-map-as raw-map 'Item)
                  (:ok it)
                    if (and (= (:title it) |鼠标) (= (:qty it) 3)) 16 0
                  (:err _e) 0
                map-dec-bad $ match (try-decode-map-as ({} (|title (any:box |bad))) 'Item)
                  (:ok _it) 0
                  (:err _e) 32
              + parsed-ok $ + parsed-bad $ + json-ok $ + json-bad $ + map-dec-ok $ + map-dec-bad $ + json-tiny $ + json-zero $ + json-roundtrip json-compensating-exponent
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.main
"#;

  let sibling_count = 8_000;
  let snapshot = snapshot
    .replace("EDN_SIBLING_SOURCE", &format!("[]\\n{}", "  [] 1\\n".repeat(sibling_count)))
    .replace("JSON_LONG_SIGNIFICAND", &format!("1{}e-309", "0".repeat(309)));
  let (typed, _prog_guard) = compile_snapshot_text_to_typed_program(
    &snapshot,
    "app.main",
    &["Item", "Order", "invalid-json", "decode-siblings", "main!"],
  );
  let wasm_bytes = emit_perceus_wasm_module(
    &typed,
    &PerceusWasmOptions {
      entry: Some(("app.main".to_owned(), "main!".to_owned())),
      ..Default::default()
    },
  )
  .expect("emit Perceus codec test module");

  let engine = Engine::default();
  let module = Module::new(&engine, &wasm_bytes).expect("compile codec module");
  let mut store = Store::new(&engine, ());
  let instance = Instance::new(&mut store, &module, &[]).expect("instantiate");
  let main_fn = instance.get_typed_func::<(), f64>(&mut store, "main").expect("main");
  let live_allocs = instance
    .get_typed_func::<(), i32>(&mut store, "__perceus_live_allocs")
    .expect("__perceus_live_allocs");

  let score = main_fn.call(&mut store, ()).expect("run main");
  assert_eq!(score, 1023.0, "all 10 codec checks must pass");
  assert_eq!(
    live_allocs.call(&mut store, ()).expect("live_allocs"),
    0,
    "JSON, Cirru EDN, and DataShape codecs must leave 0 live Perceus allocations on both :ok and :err paths"
  );

  let decode_siblings = instance
    .get_typed_func::<(), f64>(&mut store, "decode-siblings")
    .expect("decode-siblings export");
  assert_eq!(
    decode_siblings.call(&mut store, ()).expect("decode all siblings"),
    sibling_count as f64
  );
  assert_eq!(live_allocs.call(&mut store, ()).unwrap(), 0);
  let memory = instance.get_memory(&mut store, "memory").expect("memory export");
  assert!(memory.size(&store) <= 64, "8,000 nested siblings must fit in 4 MiB");

  let invalid_json = instance
    .get_typed_func::<f64, f64>(&mut store, "invalid-json")
    .expect("invalid-json export");
  assert!(invalid_json.call(&mut store, 1.0).expect("serialize a finite list") > 0.0);
  for input in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
    assert!(invalid_json.call(&mut store, input).is_err());
    assert_eq!(
      live_allocs.call(&mut store, ()).unwrap(),
      0,
      "failed JSON formatting releases its input and builder"
    );
  }
}

#[derive(Default)]
struct MockHttpHostState {
  next_handle: i32,
  live_handles: HashSet<i32>,
  req_method: u8,
  req_path: String,
  req_headers: Vec<(String, String)>,
  req_body: Vec<u8>,
  body_read_offset: usize,
  out_fields: HashMap<i32, Vec<(String, String)>>,
  out_responses: HashMap<i32, (u16, Vec<(String, String)>)>,
  last_status: u16,
  last_headers: Vec<(String, String)>,
  last_body: Vec<u8>,
}

impl MockHttpHostState {
  fn alloc_handle(&mut self) -> i32 {
    self.next_handle += 1;
    let h = self.next_handle;
    self.live_handles.insert(h);
    h
  }

  fn drop_handle(&mut self, h: i32, kind: &str) {
    assert!(self.live_handles.remove(&h), "double-drop or invalid handle {h} for {kind}");
  }
}

#[test]
fn wasi_http_handler_1000_requests_zero_leaks_and_flat_memory() {
  let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
  let repo_root = manifest_dir.parent().and_then(Path::parent).expect("repo root");
  let http_example_path = repo_root.join("examples/wasmcloud-http/calcit.cirru");
  let snapshot_text = fs::read_to_string(&http_example_path).expect("read examples/wasmcloud-http/calcit.cirru");

  let (typed, _prog_guard) = compile_snapshot_text_to_typed_program(
    &snapshot_text,
    "app.main",
    &[
      "HealthStatus",
      "Route",
      "handle",
      "health->json",
      "json-response",
      "match-route",
      "method-name",
      "method-not-allowed",
      "reload!",
      "text-response",
    ],
  );
  let core_bytes = emit_perceus_wasm_module(
    &typed,
    &PerceusWasmOptions {
      entry: Some(("app.main".to_owned(), "handle".to_owned())),
      wasi: true,
      boundary: WasmBoundary::Component,
      world: WasiWorld::Http,
      emit_core: true,
      initial_memory_pages: None,
    },
  )
  .expect("emit Perceus HTTP handler core module");

  let mut cfg = wasmtime::Config::new();
  cfg.consume_fuel(true);
  let engine = Engine::new(&cfg).expect("fuel engine");
  let module = Module::new(&engine, &core_bytes).expect("compile HTTP core module");
  let mut linker = Linker::<MockHttpHostState>::new(&engine);

  let ht = "wasi:http/types@0.2.12";
  let io_s = "wasi:io/streams@0.2.12";
  let io_e = "wasi:io/error@0.2.12";

  let cabi_alloc = |caller: &mut Caller<'_, MockHttpHostState>, align: i32, size: i32| -> i32 {
    if size == 0 {
      return align;
    }
    let f = caller
      .get_export("cabi_realloc")
      .and_then(|e| e.into_func())
      .expect("cabi_realloc")
      .typed::<(i32, i32, i32, i32), i32>(&*caller)
      .expect("typed cabi_realloc");
    f.call(caller, (0, 0, align, size)).expect("call cabi_realloc")
  };

  linker
    .func_wrap(
      ht,
      "[resource-drop]incoming-request",
      |mut c: Caller<'_, MockHttpHostState>, h: i32| {
        c.data_mut().drop_handle(h, "incoming-request");
      },
    )
    .unwrap();
  linker
    .func_wrap(
      ht,
      "[method]incoming-request.method",
      |mut c: Caller<'_, MockHttpHostState>, _h: i32, retptr: i32| {
        let m = c.data().req_method;
        let mem = c.get_export("memory").and_then(|e| e.into_memory()).unwrap();
        mem.data_mut(&mut c)[retptr as usize] = m;
      },
    )
    .unwrap();
  linker
    .func_wrap(
      ht,
      "[method]incoming-request.path-with-query",
      move |mut c: Caller<'_, MockHttpHostState>, _h: i32, retptr: i32| {
        let p = c.data().req_path.as_bytes().to_vec();
        let ptr = cabi_alloc(&mut c, 1, p.len() as i32);
        let mem = c.get_export("memory").and_then(|e| e.into_memory()).unwrap();
        if !p.is_empty() {
          mem.data_mut(&mut c)[(ptr as usize)..(ptr as usize + p.len())].copy_from_slice(&p);
        }
        let rp = retptr as usize;
        mem.data_mut(&mut c)[rp] = 1;
        mem.data_mut(&mut c)[rp + 4..rp + 8].copy_from_slice(&ptr.to_le_bytes());
        mem.data_mut(&mut c)[rp + 8..rp + 12].copy_from_slice(&(p.len() as i32).to_le_bytes());
      },
    )
    .unwrap();
  linker
    .func_wrap(
      ht,
      "[method]incoming-request.headers",
      |mut c: Caller<'_, MockHttpHostState>, _h: i32| -> i32 { c.data_mut().alloc_handle() },
    )
    .unwrap();
  linker
    .func_wrap(
      ht,
      "[method]incoming-request.consume",
      |mut c: Caller<'_, MockHttpHostState>, _h: i32, retptr: i32| {
        let bh = c.data_mut().alloc_handle();
        let mem = c.get_export("memory").and_then(|e| e.into_memory()).unwrap();
        let rp = retptr as usize;
        mem.data_mut(&mut c)[rp] = 0;
        mem.data_mut(&mut c)[rp + 4..rp + 8].copy_from_slice(&bh.to_le_bytes());
      },
    )
    .unwrap();
  linker
    .func_wrap(
      ht,
      "[resource-drop]incoming-body",
      |mut c: Caller<'_, MockHttpHostState>, h: i32| {
        c.data_mut().drop_handle(h, "incoming-body");
      },
    )
    .unwrap();
  linker
    .func_wrap(
      ht,
      "[method]incoming-body.stream",
      |mut c: Caller<'_, MockHttpHostState>, _h: i32, retptr: i32| {
        let sh = c.data_mut().alloc_handle();
        let mem = c.get_export("memory").and_then(|e| e.into_memory()).unwrap();
        let rp = retptr as usize;
        mem.data_mut(&mut c)[rp] = 0;
        mem.data_mut(&mut c)[rp + 4..rp + 8].copy_from_slice(&sh.to_le_bytes());
      },
    )
    .unwrap();
  linker
    .func_wrap(ht, "[constructor]fields", |mut c: Caller<'_, MockHttpHostState>| -> i32 {
      let h = c.data_mut().alloc_handle();
      c.data_mut().out_fields.insert(h, Vec::new());
      h
    })
    .unwrap();
  linker
    .func_wrap(ht, "[resource-drop]fields", |mut c: Caller<'_, MockHttpHostState>, h: i32| {
      c.data_mut().out_fields.remove(&h);
      c.data_mut().drop_handle(h, "fields");
    })
    .unwrap();
  linker
    .func_wrap(
      ht,
      "[method]fields.entries",
      move |mut c: Caller<'_, MockHttpHostState>, _h: i32, retptr: i32| {
        let hdrs = c.data().req_headers.clone();
        let count = hdrs.len() as i32;
        let arr_ptr = cabi_alloc(&mut c, 4, count * 16);
        for (i, (k, v)) in hdrs.iter().enumerate() {
          let kp = cabi_alloc(&mut c, 1, k.len() as i32);
          let vp = cabi_alloc(&mut c, 1, v.len() as i32);
          let mem = c.get_export("memory").and_then(|e| e.into_memory()).unwrap();
          mem.data_mut(&mut c)[(kp as usize)..(kp as usize + k.len())].copy_from_slice(k.as_bytes());
          mem.data_mut(&mut c)[(vp as usize)..(vp as usize + v.len())].copy_from_slice(v.as_bytes());
          let base = (arr_ptr as usize) + i * 16;
          mem.data_mut(&mut c)[base..base + 4].copy_from_slice(&kp.to_le_bytes());
          mem.data_mut(&mut c)[base + 4..base + 8].copy_from_slice(&(k.len() as i32).to_le_bytes());
          mem.data_mut(&mut c)[base + 8..base + 12].copy_from_slice(&vp.to_le_bytes());
          mem.data_mut(&mut c)[base + 12..base + 16].copy_from_slice(&(v.len() as i32).to_le_bytes());
        }
        let mem = c.get_export("memory").and_then(|e| e.into_memory()).unwrap();
        let rp = retptr as usize;
        mem.data_mut(&mut c)[rp..rp + 4].copy_from_slice(&arr_ptr.to_le_bytes());
        mem.data_mut(&mut c)[rp + 4..rp + 8].copy_from_slice(&count.to_le_bytes());
      },
    )
    .unwrap();
  linker
    .func_wrap(
      ht,
      "[method]fields.append",
      |mut c: Caller<'_, MockHttpHostState>, fh: i32, kp: i32, kl: i32, vp: i32, vl: i32, retptr: i32| {
        let mem = c.get_export("memory").and_then(|e| e.into_memory()).unwrap();
        let k = std::str::from_utf8(&mem.data(&c)[(kp as usize)..((kp + kl) as usize)])
          .unwrap()
          .to_owned();
        let v = std::str::from_utf8(&mem.data(&c)[(vp as usize)..((vp + vl) as usize)])
          .unwrap()
          .to_owned();
        mem.data_mut(&mut c)[retptr as usize] = 0;
        c.data_mut().out_fields.get_mut(&fh).unwrap().push((k, v));
      },
    )
    .unwrap();
  linker
    .func_wrap(
      ht,
      "[constructor]outgoing-response",
      |mut c: Caller<'_, MockHttpHostState>, fh: i32| -> i32 {
        let hdrs = c.data_mut().out_fields.remove(&fh).unwrap_or_default();
        c.data_mut().drop_handle(fh, "fields(consumed by outgoing-response)");
        let rh = c.data_mut().alloc_handle();
        c.data_mut().out_responses.insert(rh, (200, hdrs));
        rh
      },
    )
    .unwrap();
  linker
    .func_wrap(
      ht,
      "[resource-drop]outgoing-response",
      |mut c: Caller<'_, MockHttpHostState>, rh: i32| {
        c.data_mut().out_responses.remove(&rh);
        c.data_mut().drop_handle(rh, "outgoing-response");
      },
    )
    .unwrap();
  linker
    .func_wrap(
      ht,
      "[method]outgoing-response.set-status-code",
      |mut c: Caller<'_, MockHttpHostState>, rh: i32, code: i32| -> i32 {
        c.data_mut().out_responses.get_mut(&rh).unwrap().0 = code as u16;
        0
      },
    )
    .unwrap();
  linker
    .func_wrap(
      ht,
      "[method]outgoing-response.body",
      |mut c: Caller<'_, MockHttpHostState>, _rh: i32, retptr: i32| {
        let bh = c.data_mut().alloc_handle();
        let mem = c.get_export("memory").and_then(|e| e.into_memory()).unwrap();
        let rp = retptr as usize;
        mem.data_mut(&mut c)[rp] = 0;
        mem.data_mut(&mut c)[rp + 4..rp + 8].copy_from_slice(&bh.to_le_bytes());
      },
    )
    .unwrap();
  linker
    .func_wrap(
      ht,
      "[resource-drop]outgoing-body",
      |mut c: Caller<'_, MockHttpHostState>, bh: i32| {
        c.data_mut().drop_handle(bh, "outgoing-body");
      },
    )
    .unwrap();
  linker
    .func_wrap(
      ht,
      "[method]outgoing-body.write",
      |mut c: Caller<'_, MockHttpHostState>, _bh: i32, retptr: i32| {
        let sh = c.data_mut().alloc_handle();
        let mem = c.get_export("memory").and_then(|e| e.into_memory()).unwrap();
        let rp = retptr as usize;
        mem.data_mut(&mut c)[rp] = 0;
        mem.data_mut(&mut c)[rp + 4..rp + 8].copy_from_slice(&sh.to_le_bytes());
      },
    )
    .unwrap();
  linker
    .func_wrap(
      ht,
      "[static]outgoing-body.finish",
      move |mut c: Caller<'_, MockHttpHostState>, bh: i32, _has_tr: i32, _tr: i32, retptr: i32| {
        c.data_mut().drop_handle(bh, "outgoing-body(finish)");
        let mem = c.get_export("memory").and_then(|e| e.into_memory()).unwrap();
        let retptr = retptr as usize;
        if c.data().req_path.starts_with("/missing/") {
          let msg = b"transport closed";
          let ptr = cabi_alloc(&mut c, 1, msg.len() as i32);
          let data = mem.data_mut(&mut c);
          data[ptr as usize..ptr as usize + msg.len()].copy_from_slice(msg);
          data[retptr] = 1;
          data[retptr + 8] = 38; // error-code::internal-error
          data[retptr + 16] = 1; // Some(string)
          data[retptr + 20..retptr + 24].copy_from_slice(&ptr.to_le_bytes());
          data[retptr + 24..retptr + 28].copy_from_slice(&(msg.len() as i32).to_le_bytes());
        } else {
          mem.data_mut(&mut c)[retptr] = 0;
        }
      },
    )
    .unwrap();
  linker
    .func_wrap(
      ht,
      "[static]response-outparam.set",
      |mut c: Caller<'_, MockHttpHostState>,
       out_h: i32,
       disc: i32,
       resp_h: i32,
       _p3: i32,
       _p4: i64,
       _p5: i32,
       _p6: i32,
       _p7: i32,
       _p8: i32| {
        c.data_mut().drop_handle(out_h, "response-outparam");
        assert_eq!(disc, 0);
        let (status, hdrs) = c.data_mut().out_responses.remove(&resp_h).unwrap();
        c.data_mut().drop_handle(resp_h, "outgoing-response(consumed by outparam)");
        c.data_mut().last_status = status;
        c.data_mut().last_headers = hdrs;
        c.data_mut().last_body.clear();
      },
    )
    .unwrap();
  linker
    .func_wrap(
      io_s,
      "[method]input-stream.blocking-read",
      move |mut c: Caller<'_, MockHttpHostState>, _sh: i32, max_len: i64, retptr: i32| {
        let off = c.data().body_read_offset;
        let total = c.data().req_body.len();
        let mem = c.get_export("memory").and_then(|e| e.into_memory()).unwrap();
        let rp = retptr as usize;
        if off >= total {
          mem.data_mut(&mut c)[rp] = 1;
          mem.data_mut(&mut c)[rp + 4] = 1; // closed
          return;
        }
        let n = (total - off).min(max_len as usize).min(4096);
        let slice = c.data().req_body[off..off + n].to_vec();
        c.data_mut().body_read_offset += n;
        let ptr = cabi_alloc(&mut c, 1, n as i32);
        let mem = c.get_export("memory").and_then(|e| e.into_memory()).unwrap();
        mem.data_mut(&mut c)[(ptr as usize)..(ptr as usize + n)].copy_from_slice(&slice);
        mem.data_mut(&mut c)[rp] = 0;
        mem.data_mut(&mut c)[rp + 4..rp + 8].copy_from_slice(&ptr.to_le_bytes());
        mem.data_mut(&mut c)[rp + 8..rp + 12].copy_from_slice(&(n as i32).to_le_bytes());
      },
    )
    .unwrap();
  linker
    .func_wrap(
      io_s,
      "[resource-drop]input-stream",
      |mut c: Caller<'_, MockHttpHostState>, sh: i32| {
        c.data_mut().drop_handle(sh, "input-stream");
      },
    )
    .unwrap();
  linker
    .func_wrap(
      io_s,
      "[method]output-stream.blocking-write-and-flush",
      |mut c: Caller<'_, MockHttpHostState>, _sh: i32, ptr: i32, len: i32, retptr: i32| {
        let mem = c.get_export("memory").and_then(|e| e.into_memory()).unwrap();
        let bytes = mem.data(&c)[(ptr as usize)..((ptr + len) as usize)].to_vec();
        mem.data_mut(&mut c)[retptr as usize] = 0;
        c.data_mut().last_body.extend_from_slice(&bytes);
      },
    )
    .unwrap();
  linker
    .func_wrap(
      io_s,
      "[resource-drop]output-stream",
      |mut c: Caller<'_, MockHttpHostState>, sh: i32| {
        c.data_mut().drop_handle(sh, "output-stream");
      },
    )
    .unwrap();
  linker
    .func_wrap(io_e, "[resource-drop]error", |mut c: Caller<'_, MockHttpHostState>, eh: i32| {
      c.data_mut().drop_handle(eh, "io-error");
    })
    .unwrap();

  let mut store = Store::new(&engine, MockHttpHostState::default());
  store.set_fuel(500_000_000).expect("set initial fuel");
  let instance = linker.instantiate(&mut store, &module).expect("instantiate HTTP core module");
  let memory = instance.get_memory(&mut store, "memory").expect("memory");
  let handle_fn = instance
    .get_typed_func::<(i32, i32), ()>(&mut store, "wasi:http/incoming-handler@0.2.12#handle")
    .expect("incoming-handler#handle");
  let live_allocs = instance
    .get_typed_func::<(), i32>(&mut store, "__perceus_live_allocs")
    .expect("__perceus_live_allocs");
  let total_allocs = instance
    .get_typed_func::<(), i32>(&mut store, "__perceus_total_allocs")
    .expect("__perceus_total_allocs");
  let heap_ptr = instance
    .get_typed_func::<(), i32>(&mut store, "__perceus_heap_ptr")
    .expect("__perceus_heap_ptr");

  let baseline_pages = memory.size(&store);
  let mut pages_after_warmup = baseline_pages;
  let mut heap_ptr_after_warmup = heap_ptr.call(&mut store, ()).unwrap();

  // Execute 1,000 varied HTTP requests (GET /, GET /health, POST /health with 16 KiB body, GET /missing?i=N).
  for i in 0..1000usize {
    {
      let st = store.data_mut();
      st.body_read_offset = 0;
      st.req_headers = vec![
        ("user-agent".to_owned(), format!("calcit-stress/{i}")),
        ("x-request-id".to_owned(), format!("req-{i:04}")),
      ];
      match i % 4 {
        0 => {
          st.req_method = 0; // GET
          st.req_path = "/".to_owned();
          st.req_body.clear();
        }
        1 => {
          st.req_method = 0; // GET
          st.req_path = "/health?probe=1".to_owned();
          st.req_body.clear();
        }
        2 => {
          st.req_method = 2; // POST
          st.req_path = "/health".to_owned();
          // Exercise large-block (>= 1024) coalescing allocator on request body!
          st.req_body = vec![b'x'; 16 * 1024];
        }
        _ => {
          st.req_method = 0; // GET
          st.req_path = format!("/missing/item-{i}?q=test");
          st.req_body.clear();
        }
      }
    }
    store.set_fuel(10_000_000).expect("set per-request fuel");
    let req_h = store.data_mut().alloc_handle();
    let out_h = store.data_mut().alloc_handle();
    handle_fn
      .call(&mut store, (req_h, out_h))
      .unwrap_or_else(|e| panic!("handle HTTP request {i} failed: {e:?}"));

    assert!(
      store.data().live_handles.is_empty(),
      "request {i} leaked WASI HTTP/IO handles: {:?}",
      store.data().live_handles
    );
    assert_eq!(
      live_allocs.call(&mut store, ()).unwrap(),
      0,
      "request {i} leaked Perceus/CABI heap allocations"
    );

    let body_text = std::str::from_utf8(&store.data().last_body).expect("utf8 response body");
    match i % 4 {
      0 => {
        assert_eq!(store.data().last_status, 200);
        assert_eq!(body_text, "Hello from Calcit on wasmCloud!");
      }
      1 => {
        assert_eq!(store.data().last_status, 200);
        assert_eq!(body_text, r#"{"ok":true,"service":"wasmcloud-http","stateless":true}"#);
      }
      2 => {
        assert_eq!(store.data().last_status, 405);
        assert_eq!(body_text, "Method Not Allowed");
        assert_eq!(
          store.data().body_read_offset,
          store.data().req_body.len(),
          "request {i} did not consume the full POST body"
        );
      }
      _ => {
        assert_eq!(store.data().last_status, 404);
        assert_eq!(body_text, format!("Not Found: /missing/item-{i}?q=test"));
      }
    }

    if i == 4 {
      pages_after_warmup = memory.size(&store);
      heap_ptr_after_warmup = heap_ptr.call(&mut store, ()).unwrap();
    } else if i > 4 {
      assert_eq!(
        memory.size(&store),
        pages_after_warmup,
        "linear memory grew on request {i} ({} -> {} pages)",
        pages_after_warmup,
        memory.size(&store)
      );
      assert_eq!(
        heap_ptr.call(&mut store, ()).unwrap(),
        heap_ptr_after_warmup,
        "Perceus bump heap_ptr advanced after warmup on request {i} (free-list failed to recycle!)"
      );
    }
  }

  assert_eq!(memory.size(&store), baseline_pages);
  assert!(
    total_allocs.call(&mut store, ()).unwrap() > 10_000,
    "expected > 10,000 Perceus small + large heap allocations recycled across 1,000 HTTP requests"
  );
  let _ = Arc::new(());
}
