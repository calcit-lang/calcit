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
      ..Default::default()
    },
  )
  .expect("emit Perceus Component core module");

  let engine = Engine::default();
  let module = Module::new(&engine, &wasm_bytes).expect("compile module in Wasmtime");
  let mut linker = Linker::new(&engine);
  linker
    .func_wrap(
      "wasi_snapshot_preview1",
      "fd_write",
      |_fd: i32, _iovs: i32, _iovs_len: i32, _nwritten: i32| -> i32 { 0 },
    )
    .unwrap();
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

  // Stay within the 4,096-item typed EDN list limit while still exercising bounded arena growth.
  let sibling_count = 4_000;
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
      ..Default::default()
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

#[test]
fn perceus_closures_traits_first_class_and_fixed_spread_zero_leaks() {
  let snapshot = r#"{} (:package |variadic-perceus-test)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'app.main
    %{} 'FileEntry
      :defs $ {}
        'VarFormatter $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait VarFormatter
            .join-tagged $ Fn Self String (List String) (-> String)
          :examples $ []
          :schema nil
        'PrefixBox $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct PrefixBox (:tag String) (:impls VarFormatter)
          :examples $ []
          :schema nil
        'PrefixBox:VarFormatter $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl PrefixBox VarFormatter
            .join-tagged $ fn (self head rest-parts)
              fn-type $ Fn PrefixBox String (List String) (-> String)
              str (:tag self) |: head |# (count rest-parts) |: (.join-string rest-parts |,)
          :examples $ []
          :schema nil
        'join-words $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn join-words (sep words)
            .join-string words sep
          :examples $ []
          :schema $ quote $ Fn String (List String) (-> String)
        'sum2-plus $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn sum2-plus (a b more)
            let
                tail-sum $ foldl more 0 $ fn (acc x)
                  fn-type $ Fn Number Number (-> Number)
                  &+ acc x
              &+ (&* a 100) (&+ (&* b 10) tail-sum)
          :examples $ []
          :schema $ quote $ Fn Number Number (List Number) (-> Number)
        'poly-tail-len $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn poly-tail-len (head tail)
            let
                _keep head
              &+ 1 (count tail)
          :examples $ []
          :schema $ quote $ Fn T (List T) (:generics T) (-> Number)
        'invoke-str-var $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn invoke-str-var (f)
            str (f |- ([] |x |y |z)) || (f |+ (assert-type ([]) (List String)))
          :examples $ []
          :schema $ quote $ Fn
            Fn String (List String) (-> String)
            -> String
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                captured-prefix $ str |cap- |hdr
                closure-join $ fn (sep items)
                  fn-type $ Fn String (List String) (-> String)
                  str captured-prefix |: (.join-string items sep)
                c1 $ if (= (closure-join |/ ([] |a |b |c)) |cap-hdr:a/b/c) 1 0
                c2 $ if (= (closure-join |/ (assert-type ([]) (List String))) |cap-hdr:) 2 0
                c4 $ if (= (invoke-str-var join-words) |x-y-z|) 8 0
                pbox $ PrefixBox :tag (str |box |1)
                c5 $ if (= (.join-tagged pbox |h ([] |p |q)) |box1:h#2:p,q) 16 0
                c6 $ if (= (&trait-call VarFormatter :join-tagged pbox |solo (assert-type ([]) (List String))) |box1:solo#0:) 32 0
                c7 $ if (and (= (poly-tail-len |only (assert-type ([]) (List String))) 1) (= (poly-tail-len |a ([] |b |c)) 3) (= (poly-tail-len 10 ([] 20)) 2)) 64 0
                c8 $ if
                  and (= (sum2-plus 3 4 (assert-type ([]) (List Number))) 340) (= (sum2-plus 3 4 ([] 5 6)) 351)
                  , 128 0
                dyn-fixed $ fn (a b c)
                  fn-type $ Fn String String String (-> String)
                  str a |- b |- c
                c10 $ if (= (&call-spread dyn-fixed |u & ([] |v |w)) |u-v-w) 512 0
              &+ c1 (&+ c2 (&+ c4 (&+ c5 (&+ c6 (&+ c7 (&+ c8 c10))))))
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.main
"#;

  let (typed, _prog_guard) = compile_snapshot_text_to_typed_program(
    snapshot,
    "app.main",
    &[
      "VarFormatter",
      "PrefixBox",
      "PrefixBox:VarFormatter",
      "join-words",
      "sum2-plus",
      "poly-tail-len",
      "invoke-str-var",
      "main!",
    ],
  );
  let wasm_bytes = emit_perceus_wasm_module(
    &typed,
    &PerceusWasmOptions {
      entry: Some(("app.main".to_owned(), "main!".to_owned())),
      ..Default::default()
    },
  )
  .expect("emit Perceus closure/trait/spread test module");

  let engine = Engine::default();
  let module = Module::new(&engine, &wasm_bytes).expect("compile module");
  let mut store = Store::new(&engine, ());
  let instance = Instance::new(&mut store, &module, &[]).expect("instantiate module");
  let main_fn = instance.get_typed_func::<(), f64>(&mut store, "main").expect("main");
  let live_allocs = instance
    .get_typed_func::<(), i32>(&mut store, "__perceus_live_allocs")
    .expect("__perceus_live_allocs");

  let mask = main_fn.call(&mut store, ()).expect("execute checks");
  assert_eq!(
    mask, 763.0,
    "all Perceus closure/trait/first-class/polymorphic/fixed-spread checks must pass (got mask {mask})"
  );
  assert_eq!(
    live_allocs.call(&mut store, ()).expect("live_allocs"),
    0,
    "Perceus closures, trait methods, and fixed spread must leave 0 live allocations"
  );
}

#[test]
fn perceus_variadic_and_enum_float_regressions() {
  let snapshot = r#"{} (:package |variadic-regressions-test)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'app.main
    %{} 'FileEntry
      :defs $ {}
        '*ord-cell $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defref *ord-cell 10
          :examples $ []
          :schema $ quote $ Ref Number
        'VarLenTrait $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait VarLenTrait
            .len $ Fn Self (List Number) (-> Number)
          :examples $ []
          :schema nil
        'DummyBox $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct DummyBox (:v Number) (:impls VarLenTrait)
          :examples $ []
          :schema nil
        'DummyBox:VarLenTrait $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl DummyBox VarLenTrait
            .len $ fn (self xs)
              fn-type $ Fn DummyBox (List Number) (-> Number)
              &+ (:v self) (count xs)
          :examples $ []
          :schema nil
        'unary-inc $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn unary-inc (x) (&+ x 1)
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'call-unary-spread $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn call-unary-spread (xs)
            unary-inc & xs
          :examples $ []
          :schema $ quote $ Fn (List Number) (-> Number)
        'unary-fn-val $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn unary-fn-val () unary-inc
          :examples $ []
          :schema $ quote $ Fn (-> (Fn Number (-> Number)))
        'call-zero-empty $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn call-zero-empty ()
            let
                f $ unary-fn-val
                empty-tail $ []
              &call-spread f 40 & empty-tail
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'add-three $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn add-three (a b c) (&+ a (&+ b c))
          :examples $ []
          :schema $ quote $ Fn Number Number Number (-> Number)
        'call-ord-fixed $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn call-ord-fixed ()
            &call-spread add-three @*ord-cell & (do (swap! *ord-cell inc) ([] 5 6))
          :examples $ []
          :schema $ quote $ Fn (-> Number) (:features :state)
        'LoopState $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum LoopState (:go) (:more) (:done)
          :examples $ []
          :schema $ quote EnumDef
        'anon-match-never-loop $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn anon-match-never-loop (limit)
            loop
                tag $ LoopState :go
                acc 0
              if (= acc limit)
                , acc
                match tag
                  (:go) (recur (LoopState :more) (&+ acc 1))
                  (:more) (recur (LoopState :done) (&+ acc 2))
                  (:done) (recur (LoopState :go) acc)
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'trap-fixed-surplus $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export trap-fixed-surplus ()
            call-unary-spread $ [] 10 20
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'trap-fixed-zero-needed-nonempty $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export trap-fixed-zero-needed-nonempty ()
            let
                f $ unary-fn-val
                tail $ [] 99
              &call-spread f 5 & tail
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                box $ DummyBox :v 1
                _keep-impl $ .len box ([] 2 3)
                xs $ [] 10 20 30
                c-list-len $ if (= (.len xs) 3) 1 0
                s-unary $ call-unary-spread ([] 10)
                s-zero-empty $ call-zero-empty
                c-spread-ok $ if (and (= s-unary 11) (= s-zero-empty 41)) 4 0
                _reset $ reset! *ord-cell 10
                ord-fixed $ call-ord-fixed
                c-order $ if (and (= ord-fixed 21) (= @*ord-cell 11)) 8 0
                fixed-list-fn $ fn (xs)
                  fn-type $ Fn (List Number) (-> Number)
                  foldl xs 0 $ fn (a x)
                    fn-type $ Fn Number Number (-> Number)
                    &+ a x
                boxed-fixed $ any:box fixed-list-fn
                cross-fixed-to-var $ match (any:downcast boxed-fixed (Fn (& Number) (-> Number)))
                  (:some _) false
                  (:none) true
                same-fixed-call $ match (any:downcast boxed-fixed (Fn (List Number) (-> Number)))
                  (:some f) (= (f ([] 10 20 30)) 60)
                  (:none) false
                c-any-fn-tag $ if (and cross-fixed-to-var same-fixed-call) 128 0
                c-anon $ if (= (anon-match-never-loop 3) 3) 32 0
                pos-inf $ &/ 1 0
                nan-v $ &/ 0 0
                f64-ok $ and
                  result:ok? (number->float64 1.25)
                  result:ok? (number->float64 pos-inf)
                  result:ok? (number->float64 nan-v)
                f32-ok $ and
                  result:ok? (number->float32 0.5)
                  result:ok? (number->float32 pos-inf)
                  result:err? (number->float32 0.1)
                  result:err? (number->float32 1e300)
                  result:err? (number->float32 nan-v)
                c-float $ if (and f64-ok f32-ok) 64 0
              &+ c-list-len (&+ c-spread-ok (&+ c-order (&+ c-any-fn-tag (&+ c-anon c-float))))
          :examples $ []
          :schema $ quote $ Fn (-> Number) (:features :state)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.main
"#;

  let (typed, _prog_guard) = compile_snapshot_text_to_typed_program(
    snapshot,
    "app.main",
    &[
      "*ord-cell",
      "VarLenTrait",
      "DummyBox",
      "DummyBox:VarLenTrait",
      "unary-inc",
      "call-unary-spread",
      "unary-fn-val",
      "call-zero-empty",
      "add-three",
      "call-ord-fixed",
      "anon-match-never-loop",
      "trap-fixed-surplus",
      "trap-fixed-zero-needed-nonempty",
      "main!",
    ],
  );
  let wasm_bytes = emit_perceus_wasm_module(
    &typed,
    &PerceusWasmOptions {
      entry: Some(("app.main".to_owned(), "main!".to_owned())),
      ..Default::default()
    },
  )
  .expect("emit Perceus spread/enum/float regression module");

  let engine = Engine::default();
  let module = Module::new(&engine, &wasm_bytes).expect("compile regression module");
  let mut store = Store::new(&engine, ());
  let instance = Instance::new(&mut store, &module, &[]).expect("instantiate regression module");
  let main_fn = instance.get_typed_func::<(), f64>(&mut store, "main").expect("main");
  let mask = main_fn.call(&mut store, ()).expect("execute regression main");
  assert_eq!(mask, 237.0, "expected all 6 regression bits to pass, got {mask}");

  let drop_globals = instance
    .get_typed_func::<(), ()>(&mut store, "__perceus_drop_globals")
    .expect("__perceus_drop_globals");
  let live_allocs = instance
    .get_typed_func::<(), i32>(&mut store, "__perceus_live_allocs")
    .expect("__perceus_live_allocs");
  drop_globals.call(&mut store, ()).expect("drop_globals");
  assert_eq!(live_allocs.call(&mut store, ()).expect("live_allocs"), 0);

  let trap_surplus = instance
    .get_typed_func::<(), f64>(&mut store, "trap-fixed-surplus")
    .expect("trap-fixed-surplus");
  assert!(
    trap_surplus.call(&mut store, ()).is_err(),
    "fixed-callee spread must reject surplus arguments"
  );
  let trap_zero = instance
    .get_typed_func::<(), f64>(&mut store, "trap-fixed-zero-needed-nonempty")
    .expect("trap-fixed-zero-needed-nonempty");
  assert!(
    trap_zero.call(&mut store, ()).is_err(),
    "fixed-callee spread with full prefix must reject non-empty spread list"
  );
}

fn compile_multi_ns_perceus_snapshot(
  snapshot_text: &str,
  project_namespaces: &[&str],
  roots: &[(&str, &str)],
) -> (TypedProgram, program::ProgramTestStateGuard) {
  static INIT_LOG_PROCS: std::sync::Once = std::sync::Once::new();
  let guard = program::lock_program_test_state();
  INIT_LOG_PROCS.call_once(|| {
    let log_sig = calcit_core::calcit::ProcTypeSignature {
      arg_types: vec![Arc::new(calcit_core::calcit::CalcitTypeAnnotation::Variadic(
        calcit_core::calcit::DYNAMIC_TYPE.clone(),
      ))],
      return_type: Arc::new(calcit_core::calcit::CalcitTypeAnnotation::Unit),
    };
    for name in ["echo", "println", "eprintln"] {
      calcit_core::builtins::register_import_proc_with_descriptor(
        name,
        |_xs, _stack| Ok(calcit_core::calcit::Calcit::Unit),
        calcit_core::builtins::RegisteredProcDescriptor {
          type_signature: Some(log_sig.clone()),
          ..Default::default()
        },
      );
    }
  });
  let _ref_safe = preprocess::PerceusRefSafeModeGuard::enabled();
  let edn = cirru_edn::parse(snapshot_text).expect("parse snapshot");
  let mut snap = calcit_core::snapshot::load_snapshot_data(&edn, "calcit.cirru").expect("load snapshot");
  let core = calcit_core::load_core_snapshot().expect("load core snapshot");
  for (core_ns, file) in core.files {
    snap.files.entry(core_ns).or_insert(file);
  }
  let project_ns: HashSet<String> = project_namespaces.iter().map(|s| (*s).to_owned()).collect();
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
  for (ns, def) in roots {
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

fn perceus_realtime_snapshot(case: &str, init_state_body: &str, with_import: bool, extra_export: bool) -> String {
  let ns_types = format!("rt-perceus-{case}.types");
  let ns_main = format!("rt-perceus-{case}.main");
  let import_block = if with_import {
    r#"
        'host-ping $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-import host-ping () |example:host/ping@0.1.0 |ping
          :examples $ []
          :schema $ quote $ Fn (-> Unit)"#
  } else {
    ""
  };
  let extra_export_block = if extra_export {
    r#"
        'extra-export $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export extra-export () |extra
          :examples $ []
          :schema $ quote $ Fn (-> String)"#
  } else {
    ""
  };
  format!(
    r#"{{}} (:package |rt-perceus-{case})
  :entries $ {{}} $ :default
    {{}} (:description |) (:init-fn '{ns_main}/main!) (:mode :native) (:reload-fn '{ns_main}/reload!) (:target :wasm)
      :feature-policy $ {{}}
      :modules $ []
      :type-slots $ {{}}
  :files $ {{}}
    '{ns_types} $ %{{}} 'FileEntry
      :defs $ {{}}
        'OutboundFrame $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defstruct OutboundFrame (:sid UInt32) (:payload String)
          :examples $ []
          :schema $ quote StructDef
        'StepResult $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defstruct StepResult
            :frames $ List {ns_types}/OutboundFrame
            :dirty Bool
            :reel-length UInt32
          :examples $ []
          :schema $ quote StructDef
        'EngineError $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defenum EngineError (:invalid-wire String) (:invalid-snapshot String) (:unknown-op String)
          :examples $ []
          :schema $ quote EnumDef
        'RoomState $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defstruct RoomState
            :seed String
            :seq Number
            :online Number
            :last-op String
          :examples $ []
          :schema $ quote StructDef
      :ns $ %{{}} 'NsEntry (:doc |)
        :code $ quote $ ns {ns_types}
    '{ns_main} $ %{{}} 'FileEntry
      :defs $ {{}}
        '*room $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defref *room $ types/RoomState :seed |boot :seq 0 :online 0 :last-op |none
          :examples $ []
          :schema $ quote $ Ref {ns_types}/RoomState
        'main! $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'reload! $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'to-u32 $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defn to-u32 (n)
            match (number->uint32 n)
              (:ok v) v
              (:err _) $ .unwrap $ number->uint32 0
          :examples $ []
          :schema $ quote $ Fn Number (-> UInt32)
        'init-state $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export init-state (snapshot-edn)
            {init_state_body}
          :examples $ []
          :schema $ quote $ Fn String
            -> $ Result Unit {ns_types}/EngineError
            :features :state
        'on-connect $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export on-connect (sid _now-ms)
            let
                cur @*room
                next-seq $ &+ (:seq cur) 1
                next-online $ &+ (:online cur) 1
              reset! *room $ types/RoomState
                , :seed (:seed cur) :seq next-seq :online next-online :last-op |connect
              Result :ok $ types/StepResult
                , :frames
                  [] $ types/OutboundFrame :sid sid :payload (str |join: sid |: next-online)
                , :dirty false :reel-length (to-u32 next-seq)
          :examples $ []
          :schema $ quote $ Fn UInt32 UInt64
            -> $ Result {ns_types}/StepResult {ns_types}/EngineError
            :features :state
        'on-message $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export on-message (sid payload op-id _now-ms)
            if (= op-id |unknown)
              Result :err $ types/EngineError :unknown-op op-id
              let
                  cur @*room
                  next-seq $ &+ (:seq cur) 1
                reset! *room $ types/RoomState
                  , :seed (:seed cur) :seq next-seq :online (:online cur) :last-op (str op-id |: payload)
                Result :ok $ types/StepResult
                  , :frames
                    [] $ types/OutboundFrame :sid sid :payload (str payload |@ next-seq)
                  , :dirty true :reel-length (to-u32 next-seq)
          :examples $ []
          :schema $ quote $ Fn UInt32 String String UInt64
            -> $ Result {ns_types}/StepResult {ns_types}/EngineError
            :features :state
        'on-disconnect $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export on-disconnect (_sid _now-ms)
            let
                cur @*room
                next-online $ if (> (:online cur) 0) (&- (:online cur) 1) 0
              reset! *room $ types/RoomState
                , :seed (:seed cur) :seq (:seq cur) :online next-online :last-op (:last-op cur)
              Result :ok $ types/StepResult
                , :frames ([]) :dirty false :reel-length (to-u32 (:seq cur))
          :examples $ []
          :schema $ quote $ Fn UInt32 UInt64
            -> $ Result {ns_types}/StepResult {ns_types}/EngineError
            :features :state
        'export-snapshot $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export export-snapshot ()
            let
                cur @*room
              str |seed= (:seed cur) ||seq= (:seq cur) ||online= (:online cur) ||op= (:last-op cur)
          :examples $ []
          :schema $ quote $ Fn (-> String) (:features :state)
{import_block}{extra_export_block}
      :ns $ %{{}} 'NsEntry (:doc |)
        :code $ quote $ ns {ns_main} $ :require ({ns_types} :as types)
"#
  )
}

#[test]
fn perceus_wasi_realtime_component_roundtrip_contracts_and_1000_turn_zero_leak_stress() {
  let init_body = r#"if (= snapshot-edn |bad)
              Result :err $ types/EngineError :invalid-snapshot |bad-snapshot
              do
                reset! *room $ types/RoomState :seed snapshot-edn :seq 10 :online 0 :last-op |init
                Result :ok &unit"#;
  let snap = perceus_realtime_snapshot("ok", init_body, false, false);
  let ns_t = "rt-perceus-ok.types";
  let ns_m = "rt-perceus-ok.main";
  let roots = [
    (ns_t, "OutboundFrame"),
    (ns_t, "StepResult"),
    (ns_t, "EngineError"),
    (ns_t, "RoomState"),
    (ns_m, "*room"),
    (ns_m, "main!"),
    (ns_m, "reload!"),
    (ns_m, "to-u32"),
    (ns_m, "init-state"),
    (ns_m, "on-connect"),
    (ns_m, "on-disconnect"),
    (ns_m, "on-message"),
    (ns_m, "export-snapshot"),
  ];

  // 1. Packaged WASM Component validation & Wasmtime Component stateful lifecycle roundtrip
  let (typed, prog_guard) = compile_multi_ns_perceus_snapshot(&snap, &[ns_t, ns_m], &roots);
  let component_bytes = emit_perceus_wasm_module(
    &typed,
    &PerceusWasmOptions {
      entry: Some((ns_m.to_owned(), "main!".to_owned())),
      wasi: true,
      boundary: WasmBoundary::Component,
      world: WasiWorld::Realtime,
      emit_core: false,
      ..Default::default()
    },
  )
  .expect("emit Perceus WASI realtime component");
  assert!(
    wasmparser::Parser::is_component(&component_bytes),
    "Perceus --world realtime without --emit-core must emit a WebAssembly Component"
  );
  wasmparser::Validator::new_with_features(wasmparser::WasmFeatures::all())
    .validate_all(&component_bytes)
    .expect("Perceus WASI realtime component must validate");

  let mut comp_cfg = wasmtime::Config::new();
  comp_cfg.wasm_component_model(true);
  let comp_engine = Engine::new(&comp_cfg).expect("component engine");
  let component = wasmtime::component::Component::from_binary(&comp_engine, &component_bytes).expect("load component");
  let comp_linker = wasmtime::component::Linker::new(&comp_engine);
  let mut comp_store = Store::new(&comp_engine, ());
  let comp_inst = comp_linker
    .instantiate(&mut comp_store, &component)
    .expect("instantiate realtime component");

  use wasmtime::component::Val;
  let init_fn = comp_inst.get_func(&mut comp_store, "init-state").expect("init-state");
  let mut out = [Val::Bool(false)];
  init_fn
    .call(&mut comp_store, &[Val::String("bad".into())], &mut out)
    .expect("init-state(bad)");
  assert!(matches!(&out[0], Val::Result(Err(Some(_)))), "expected invalid-snapshot err");

  init_fn
    .call(&mut comp_store, &[Val::String("lobby-1".into())], &mut out)
    .expect("init-state(lobby-1)");
  assert!(matches!(&out[0], Val::Result(Ok(_))), "expected ok unit");

  let on_connect = comp_inst.get_func(&mut comp_store, "on-connect").expect("on-connect");
  on_connect
    .call(&mut comp_store, &[Val::U32(7), Val::U64(1000)], &mut out)
    .expect("on-connect");
  let Val::Result(Ok(Some(step_box))) = &out[0] else {
    panic!("expected StepResult, got {:?}", out[0]);
  };
  let Val::Record(fields) = step_box.as_ref() else {
    panic!("expected record");
  };
  assert_eq!(fields[0].0, "frames");
  assert_eq!(fields[1], ("dirty".to_owned(), Val::Bool(false)));
  assert_eq!(fields[2], ("reel-length".to_owned(), Val::U32(11)));

  let on_message = comp_inst.get_func(&mut comp_store, "on-message").expect("on-message");
  on_message
    .call(
      &mut comp_store,
      &[
        Val::U32(7),
        Val::String("move-north".into()),
        Val::String("op-1".into()),
        Val::U64(2000),
      ],
      &mut out,
    )
    .expect("on-message ok");
  let Val::Result(Ok(Some(msg_box))) = &out[0] else {
    panic!("expected StepResult, got {:?}", out[0]);
  };
  let Val::Record(m_fields) = msg_box.as_ref() else {
    panic!("expected record");
  };
  assert_eq!(m_fields[1], ("dirty".to_owned(), Val::Bool(true)));
  assert_eq!(m_fields[2], ("reel-length".to_owned(), Val::U32(12)));

  on_message
    .call(
      &mut comp_store,
      &[
        Val::U32(7),
        Val::String("bad".into()),
        Val::String("unknown".into()),
        Val::U64(2500),
      ],
      &mut out,
    )
    .expect("on-message unknown-op");
  assert!(matches!(&out[0], Val::Result(Err(Some(_)))), "expected unknown-op error");

  let on_disconnect = comp_inst.get_func(&mut comp_store, "on-disconnect").expect("on-disconnect");
  on_disconnect
    .call(&mut comp_store, &[Val::U32(7), Val::U64(3000)], &mut out)
    .expect("on-disconnect");

  let export_snap = comp_inst
    .get_typed_func::<(), (String,)>(&mut comp_store, "export-snapshot")
    .expect("export-snapshot");
  let (snap_text,) = export_snap.call(&mut comp_store, ()).expect("call export-snapshot");
  assert_eq!(snap_text, "seed=lobby-1|seq=12|online=0|op=op-1:move-north");

  // 2. 1,000-turn stateful core-CABI stress test: prove flat linear memory, free-list recycling of replaced `defref` state, and 0 leaks on teardown!
  let core_bytes = emit_perceus_wasm_module(
    &typed,
    &PerceusWasmOptions {
      entry: Some((ns_m.to_owned(), "main!".to_owned())),
      wasi: true,
      boundary: WasmBoundary::Component,
      world: WasiWorld::Realtime,
      emit_core: true,
      ..Default::default()
    },
  )
  .expect("emit Perceus WASI realtime core module");
  drop(prog_guard);

  let core_engine = Engine::default();
  let core_mod = Module::new(&core_engine, &core_bytes).expect("compile core module");
  let mut core_store = Store::new(&core_engine, ());
  let core_inst = Instance::new(&mut core_store, &core_mod, &[]).expect("instantiate core module");
  let mem = core_inst.get_memory(&mut core_store, "memory").expect("memory");
  let cabi_realloc = core_inst
    .get_typed_func::<(i32, i32, i32, i32), i32>(&mut core_store, "cabi_realloc")
    .expect("cabi_realloc");
  let core_init = core_inst
    .get_typed_func::<(i32, i32), i32>(&mut core_store, "init-state")
    .expect("init-state");
  let post_init = core_inst
    .get_typed_func::<i32, ()>(&mut core_store, "cabi_post_init-state")
    .expect("cabi_post_init-state");
  let core_msg = core_inst
    .get_typed_func::<(i32, i32, i32, i32, i32, i64), i32>(&mut core_store, "on-message")
    .expect("on-message");
  let post_msg = core_inst
    .get_typed_func::<i32, ()>(&mut core_store, "cabi_post_on-message")
    .expect("cabi_post_on-message");
  let core_snap = core_inst
    .get_typed_func::<(), i32>(&mut core_store, "export-snapshot")
    .expect("export-snapshot");
  let post_snap = core_inst
    .get_typed_func::<i32, ()>(&mut core_store, "cabi_post_export-snapshot")
    .expect("cabi_post_export-snapshot");
  let drop_globals = core_inst
    .get_typed_func::<(), ()>(&mut core_store, "__perceus_drop_globals")
    .expect("__perceus_drop_globals");
  let live_allocs = core_inst
    .get_typed_func::<(), i32>(&mut core_store, "__perceus_live_allocs")
    .expect("__perceus_live_allocs");
  let total_allocs = core_inst
    .get_typed_func::<(), i32>(&mut core_store, "__perceus_total_allocs")
    .expect("__perceus_total_allocs");
  let heap_ptr = core_inst
    .get_typed_func::<(), i32>(&mut core_store, "__perceus_heap_ptr")
    .expect("__perceus_heap_ptr");

  let seed = b"stress-room";
  let seed_ptr = cabi_realloc.call(&mut core_store, (0, 0, 1, seed.len() as i32)).unwrap();
  mem.data_mut(&mut core_store)[(seed_ptr as usize)..(seed_ptr as usize + seed.len())].copy_from_slice(seed);
  let rp_init = core_init.call(&mut core_store, (seed_ptr, seed.len() as i32)).unwrap();
  assert_eq!(mem.data(&core_store)[rp_init as usize], 0);
  post_init.call(&mut core_store, rp_init).unwrap();

  let mut warmup_pages = mem.size(&core_store);
  let mut warmup_heap_ptr = heap_ptr.call(&mut core_store, ()).unwrap();
  let mut warmup_live = live_allocs.call(&mut core_store, ()).unwrap();

  for turn in 0..1000usize {
    let payload = format!("frame-payload-{turn:04}");
    let op = if turn % 10 == 9 { "unknown" } else { "tick" };
    let p_ptr = cabi_realloc.call(&mut core_store, (0, 0, 1, payload.len() as i32)).unwrap();
    mem.data_mut(&mut core_store)[(p_ptr as usize)..(p_ptr as usize + payload.len())].copy_from_slice(payload.as_bytes());
    let o_ptr = cabi_realloc.call(&mut core_store, (0, 0, 1, op.len() as i32)).unwrap();
    mem.data_mut(&mut core_store)[(o_ptr as usize)..(o_ptr as usize + op.len())].copy_from_slice(op.as_bytes());

    let rp = core_msg
      .call(
        &mut core_store,
        ((turn % 8) as i32, p_ptr, payload.len() as i32, o_ptr, op.len() as i32, turn as i64),
      )
      .unwrap();
    post_msg.call(&mut core_store, rp).unwrap();

    let snap_rp = core_snap.call(&mut core_store, ()).unwrap();
    post_snap.call(&mut core_store, snap_rp).unwrap();

    // Snapshot steady-state baseline after 2-digit -> 3-digit `seq` string size-class warmup (`seq >= 100`).
    if turn == 115 {
      warmup_pages = mem.size(&core_store);
      warmup_heap_ptr = heap_ptr.call(&mut core_store, ()).unwrap();
      warmup_live = live_allocs.call(&mut core_store, ()).unwrap();
    } else if turn > 115 {
      assert_eq!(mem.size(&core_store), warmup_pages, "realtime linear memory grew at turn {turn}");
      assert_eq!(
        heap_ptr.call(&mut core_store, ()).unwrap(),
        warmup_heap_ptr,
        "realtime Perceus bump heap_ptr advanced after warmup at turn {turn}"
      );
      assert_eq!(
        live_allocs.call(&mut core_store, ()).unwrap(),
        warmup_live,
        "realtime live allocations drifted at turn {turn} (state mutation leaked!)"
      );
    }
  }

  assert!(total_allocs.call(&mut core_store, ()).unwrap() > 8_000);
  drop_globals.call(&mut core_store, ()).unwrap();
  assert_eq!(
    live_allocs.call(&mut core_store, ()).unwrap(),
    0,
    "after dropping *room global defref, 0 live Perceus allocations must remain"
  );

  // 3. Negative contract diagnostics parity (`E_WASI_COMMAND`, `E_WASI_REALTIME`, `E_WASI_REALTIME`, `E_WASI_REALTIME`, `E_WASI_REALTIME`, foreign probes)
  let check_realtime_case =
    |case_name: &str, snap_src: &str, extra_ns: Option<&str>, boundary: WasmBoundary, emit_core: bool| -> Result<Vec<u8>, String> {
      let t_ns = format!("rt-perceus-{case_name}.types");
      let m_ns = format!("rt-perceus-{case_name}.main");
      let mut proj = vec![t_ns.as_str(), m_ns.as_str()];
      if let Some(ext) = extra_ns {
        proj.push(ext);
      }
      let mut r = vec![
        (t_ns.as_str(), "OutboundFrame"),
        (t_ns.as_str(), "StepResult"),
        (t_ns.as_str(), "EngineError"),
        (t_ns.as_str(), "RoomState"),
        (m_ns.as_str(), "*room"),
        (m_ns.as_str(), "main!"),
        (m_ns.as_str(), "reload!"),
        (m_ns.as_str(), "to-u32"),
        (m_ns.as_str(), "init-state"),
        (m_ns.as_str(), "on-connect"),
        (m_ns.as_str(), "on-disconnect"),
        (m_ns.as_str(), "on-message"),
      ];
      if snap_src.contains("'export-snapshot") {
        r.push((m_ns.as_str(), "export-snapshot"));
      }
      if snap_src.contains("'host-ping") {
        r.push((m_ns.as_str(), "host-ping"));
      }
      if snap_src.contains("'extra-export") {
        r.push((m_ns.as_str(), "extra-export"));
      }
      let (tp, _g) = compile_multi_ns_perceus_snapshot(snap_src, &proj, &r);
      emit_perceus_wasm_module(
        &tp,
        &PerceusWasmOptions {
          entry: Some((m_ns, "main!".to_owned())),
          wasi: true,
          boundary,
          world: WasiWorld::Realtime,
          emit_core,
          ..Default::default()
        },
      )
      .map_err(|e| e.to_string())
    };

  let err_world = check_realtime_case(
    "native",
    &perceus_realtime_snapshot("native", "Result :ok &unit", false, false),
    None,
    WasmBoundary::Native,
    false,
  )
  .unwrap_err();
  assert!(err_world.contains("E_WASI_COMMAND"), "got: {err_world}");

  let import_snap = perceus_realtime_snapshot("imp", "Result :ok &unit", true, false);
  let err_imp = check_realtime_case("imp", &import_snap, None, WasmBoundary::Component, false).unwrap_err();
  assert!(err_imp.contains("E_WASI_REALTIME"), "got: {err_imp}");
  let core_with_imp = check_realtime_case("imp", &import_snap, None, WasmBoundary::Component, true).expect("emit_core allows import");
  assert!(!wasmparser::Parser::is_component(&core_with_imp));

  let extra_snap = perceus_realtime_snapshot("ext", "Result :ok &unit", false, true);
  let err_ext = check_realtime_case("ext", &extra_snap, None, WasmBoundary::Component, false).unwrap_err();
  assert!(err_ext.contains("E_WASI_REALTIME"), "got: {err_ext}");

  let print_snap = perceus_realtime_snapshot("prt", "do (println |nope) (Result :ok &unit)", false, false);
  let err_prt = check_realtime_case("prt", &print_snap, None, WasmBoundary::Component, false).unwrap_err();
  assert!(err_prt.contains("E_WASI_REALTIME"), "got: {err_prt}");

  let env_snap = perceus_realtime_snapshot("env", "let ((_e (&get-env |HOME))) (Result :ok &unit)", false, false);
  let err_env = check_realtime_case("env", &env_snap, None, WasmBoundary::Component, false).unwrap_err();
  assert!(err_env.contains("E_WASI_REALTIME"), "got: {err_env}");

  let missing_snap = perceus_realtime_snapshot("mis", "Result :ok &unit", false, false)
    .replace("defwasm-export export-snapshot", "defn export-snapshot");
  let err_mis = check_realtime_case("mis", &missing_snap, None, WasmBoundary::Component, false).unwrap_err();
  assert!(
    err_mis.contains("E_WASI_REALTIME") && err_mis.contains("export-snapshot"),
    "got: {err_mis}"
  );

  let bad_order_snap = perceus_realtime_snapshot("ord", "Result :ok &unit", false, false).replace(
    r#"        'StepResult $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct StepResult
            :frames $ List rt-perceus-ord.types/OutboundFrame
            :dirty Bool
            :reel-length UInt32"#,
    r#"        'StepResult $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct StepResult
            :dirty Bool
            :frames $ List rt-perceus-ord.types/OutboundFrame
            :reel-length UInt32"#,
  );
  let err_ord = check_realtime_case("ord", &bad_order_snap, None, WasmBoundary::Component, false).unwrap_err();
  assert!(err_ord.contains("E_WASI_REALTIME"), "got: {err_ord}");

  let foreign_probe = r#"
    'dep-lib.wasm-probe $ %{} 'FileEntry
      :defs $ {}
        'probe-import $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-import probe-import (x) |custom |probe
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'probe-export $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export probe-export () 42
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns dep-lib.wasm-probe
"#;
  let foreign_snap = perceus_realtime_snapshot("for", "Result :ok &unit", false, false)
    .replace("\n    'rt-perceus-for.types", &format!("{foreign_probe}    'rt-perceus-for.types"));
  check_realtime_case("for", &foreign_snap, Some("dep-lib.wasm-probe"), WasmBoundary::Component, false)
    .expect("foreign dependency defwasm-export/import must be ignored in Perceus --world realtime");

  // Retained foreign defimpl calling its own foreign defwasm-export compiles cleanly in realtime,
  // hides the foreign export symbol, and still omits unreferenced foreign exports.
  let foreign_impl_snap = r#"{} (:package |realtime-foreign-impl)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'rt-perceus-fimpl.main/main!) (:mode :native) (:reload-fn 'rt-perceus-fimpl.main/reload!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'dep-lib.impl-probe $ %{} 'FileEntry
      :defs $ {}
        'Bumpable $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait Bumpable
            .bump $ Fn Self (-> Number)
          :examples $ []
          :schema nil
        'ForeignExportedBox $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct ForeignExportedBox (:v Number) (:impls Bumpable)
          :examples $ []
          :schema $ quote StructDef
        'foreign-internal-helper $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export foreign-internal-helper (x) (&+ x 1)
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'ForeignExportedBox:Bumpable $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl ForeignExportedBox Bumpable
            .bump $ fn (self)
              fn-type $ Fn ForeignExportedBox (-> Number)
              foreign-internal-helper (:v self)
          :examples $ []
          :schema nil
        'unreferenced-foreign-export $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export unreferenced-foreign-export () 77
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns dep-lib.impl-probe
    'rt-perceus-fimpl.types $ %{} 'FileEntry
      :defs $ {}
        'OutboundFrame $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct OutboundFrame (:sid UInt32) (:payload String)
          :examples $ []
          :schema $ quote StructDef
        'StepResult $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct StepResult
            :frames $ List rt-perceus-fimpl.types/OutboundFrame
            :dirty Bool
            :reel-length UInt32
          :examples $ []
          :schema $ quote StructDef
        'EngineError $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum EngineError (:invalid-wire String) (:invalid-snapshot String) (:unknown-op String)
          :examples $ []
          :schema $ quote EnumDef
        'RoomState $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct RoomState (:seq UInt32)
          :examples $ []
          :schema $ quote StructDef
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns rt-perceus-fimpl.types
    'rt-perceus-fimpl.main $ %{} 'FileEntry
      :defs $ {}
        '*room $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defref *room $ RoomState :seq (.unwrap (number->uint32 0))
          :examples $ []
          :schema $ quote $ Ref rt-perceus-fimpl.types/RoomState
        'to-u32 $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn to-u32 (n)
            match (number->uint32 n)
              (:ok v) v
              (:err _) (.unwrap (number->uint32 0))
          :examples $ []
          :schema $ quote $ Fn Number (-> UInt32)
        'init-state $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export init-state (_s) (Result :ok &unit)
          :examples $ []
          :schema $ quote $ Fn String (-> (Result Unit rt-perceus-fimpl.types/EngineError))
        'on-connect $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export on-connect (sid _now)
            let
                box $ dep-lib.impl-probe/ForeignExportedBox :v 1
                _ $ .bump box
              Result :ok $ StepResult :frames ([]) :dirty false :reel-length (to-u32 1)
          :examples $ []
          :schema $ quote $ Fn UInt32 UInt64 (-> (Result rt-perceus-fimpl.types/StepResult rt-perceus-fimpl.types/EngineError))
        'on-disconnect $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export on-disconnect (_sid _now)
            Result :ok $ StepResult :frames ([]) :dirty false :reel-length (to-u32 0)
          :examples $ []
          :schema $ quote $ Fn UInt32 UInt64 (-> (Result rt-perceus-fimpl.types/StepResult rt-perceus-fimpl.types/EngineError))
        'on-message $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export on-message (_sid _p _o _n)
            Result :ok $ StepResult :frames ([]) :dirty false :reel-length (to-u32 0)
          :examples $ []
          :schema $ quote $ Fn UInt32 String String UInt64 (-> (Result rt-perceus-fimpl.types/StepResult rt-perceus-fimpl.types/EngineError))
        'export-snapshot $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export export-snapshot () |ok
          :examples $ []
          :schema $ quote $ Fn (-> String)
        'reload! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns rt-perceus-fimpl.main
          :require
            rt-perceus-fimpl.types :refer $ OutboundFrame StepResult EngineError RoomState
"#;
  let (fimpl_tp, fimpl_guard) = compile_multi_ns_perceus_snapshot(
    foreign_impl_snap,
    &["dep-lib.impl-probe", "rt-perceus-fimpl.types", "rt-perceus-fimpl.main"],
    &[
      ("dep-lib.impl-probe", "Bumpable"),
      ("dep-lib.impl-probe", "ForeignExportedBox"),
      ("dep-lib.impl-probe", "foreign-internal-helper"),
      ("dep-lib.impl-probe", "ForeignExportedBox:Bumpable"),
      ("dep-lib.impl-probe", "unreferenced-foreign-export"),
      ("rt-perceus-fimpl.types", "OutboundFrame"),
      ("rt-perceus-fimpl.types", "StepResult"),
      ("rt-perceus-fimpl.types", "EngineError"),
      ("rt-perceus-fimpl.types", "RoomState"),
      ("rt-perceus-fimpl.main", "*room"),
      ("rt-perceus-fimpl.main", "main!"),
      ("rt-perceus-fimpl.main", "reload!"),
      ("rt-perceus-fimpl.main", "to-u32"),
      ("rt-perceus-fimpl.main", "init-state"),
      ("rt-perceus-fimpl.main", "on-connect"),
      ("rt-perceus-fimpl.main", "on-disconnect"),
      ("rt-perceus-fimpl.main", "on-message"),
      ("rt-perceus-fimpl.main", "export-snapshot"),
    ],
  );
  let fimpl_comp = emit_perceus_wasm_module(
    &fimpl_tp,
    &PerceusWasmOptions {
      entry: Some(("rt-perceus-fimpl.main".to_owned(), "main!".to_owned())),
      wasi: true,
      boundary: WasmBoundary::Component,
      world: WasiWorld::Realtime,
      emit_core: false,
      ..Default::default()
    },
  )
  .expect("retained foreign defimpl calling its own foreign defwasm-export must compile in realtime");
  let fimpl_core = emit_perceus_wasm_module(
    &fimpl_tp,
    &PerceusWasmOptions {
      entry: Some(("rt-perceus-fimpl.main".to_owned(), "main!".to_owned())),
      wasi: true,
      boundary: WasmBoundary::Component,
      world: WasiWorld::Realtime,
      emit_core: true,
      ..Default::default()
    },
  )
  .expect("emit core module for realtime foreign-impl scoping check");
  drop(fimpl_guard);
  let mut core_exports: std::collections::HashSet<String> = std::collections::HashSet::new();
  for payload in wasmparser::Parser::new(0).parse_all(&fimpl_core) {
    if let Ok(wasmparser::Payload::ExportSection(reader)) = payload {
      for exp in reader {
        let exp = exp.expect("valid export entry");
        core_exports.insert(exp.name.to_owned());
      }
    }
  }
  assert!(
    !core_exports.contains("dep-lib.impl-probe/unreferenced-foreign-export") && !core_exports.contains("unreferenced-foreign-export"),
    "unreferenced foreign defwasm-export must be pruned from core module exports, got: {core_exports:?}"
  );
  assert!(
    !core_exports.contains("foreign-internal-helper"),
    "reached foreign helper must not emit a bare Canonical ABI export, got: {core_exports:?}"
  );
  let mut fimpl_cfg = wasmtime::Config::new();
  fimpl_cfg.wasm_component_model(true);
  let fimpl_engine = Engine::new(&fimpl_cfg).expect("component engine");
  let fimpl_component =
    wasmtime::component::Component::from_binary(&fimpl_engine, &fimpl_comp).expect("parse realtime foreign-impl component");
  let fimpl_linker = wasmtime::component::Linker::new(&fimpl_engine);
  let mut fimpl_store = Store::new(&fimpl_engine, ());
  let fimpl_inst = fimpl_linker.instantiate(&mut fimpl_store, &fimpl_component).expect("instantiate");
  assert!(fimpl_inst.get_func(&mut fimpl_store, "foreign-internal-helper").is_none());
  assert!(fimpl_inst.get_func(&mut fimpl_store, "unreferenced-foreign-export").is_none());

  // Duplicate realtime adapter export across entry-package namespaces must reject with both owner names.
  let dup_extra = r#"
    'rt-perceus-dup.extra $ %{} 'FileEntry
      :defs $ {}
        'on-connect-dup $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export on-connect-dup (sid now)
            Result :ok $ rt-perceus-dup.types/StepResult :frames ([]) :dirty false :reel-length (rt-perceus-dup.main/to-u32 0)
          :examples $ []
          :ffi $ {}
            :wasm $ {}
              :symbol |on-connect
          :schema $ quote $ Fn UInt32 UInt64 (-> (Result rt-perceus-dup.types/StepResult rt-perceus-dup.types/EngineError))
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns rt-perceus-dup.extra
"#;
  let dup_snap = perceus_realtime_snapshot("dup", "Result :ok &unit", false, false)
    .replace("\n    'rt-perceus-dup.types", &format!("{dup_extra}    'rt-perceus-dup.types"));
  let (dup_tp, dup_guard) = compile_multi_ns_perceus_snapshot(
    &dup_snap,
    &["rt-perceus-dup.extra", "rt-perceus-dup.types", "rt-perceus-dup.main"],
    &[
      ("rt-perceus-dup.types", "OutboundFrame"),
      ("rt-perceus-dup.types", "StepResult"),
      ("rt-perceus-dup.types", "EngineError"),
      ("rt-perceus-dup.types", "RoomState"),
      ("rt-perceus-dup.main", "*room"),
      ("rt-perceus-dup.main", "main!"),
      ("rt-perceus-dup.main", "reload!"),
      ("rt-perceus-dup.main", "to-u32"),
      ("rt-perceus-dup.main", "init-state"),
      ("rt-perceus-dup.main", "on-connect"),
      ("rt-perceus-dup.main", "on-disconnect"),
      ("rt-perceus-dup.main", "on-message"),
      ("rt-perceus-dup.main", "export-snapshot"),
      ("rt-perceus-dup.extra", "on-connect-dup"),
    ],
  );
  let err_dup = emit_perceus_wasm_module(
    &dup_tp,
    &PerceusWasmOptions {
      entry: Some(("rt-perceus-dup.main".to_owned(), "main!".to_owned())),
      wasi: true,
      boundary: WasmBoundary::Component,
      world: WasiWorld::Realtime,
      emit_core: false,
      ..Default::default()
    },
  )
  .unwrap_err()
  .to_string();
  drop(dup_guard);
  assert!(
    err_dup.contains("E_WASI_REALTIME")
      && err_dup.contains("on-connect")
      && err_dup.contains("rt-perceus-dup.main/on-connect")
      && err_dup.contains("rt-perceus-dup.extra/on-connect-dup"),
    "got: {err_dup}"
  );

  // Clocks (`unix-time-ms` and `monotonic-time-ms`) must emit E_WASI_REALTIME in --world realtime,
  // including when read inside a top-level `Const` (`def`).
  for clock_call in ["(unix-time-ms)", "(monotonic-time-ms)"] {
    let clk_snap = perceus_realtime_snapshot("clk", &format!("do {clock_call} (Result :ok &unit)"), false, false);
    let err_clk = check_realtime_case("clk", &clk_snap, None, WasmBoundary::Component, false).unwrap_err();
    assert!(
      err_clk.contains("E_WASI_REALTIME"),
      "expected E_WASI_REALTIME for {clock_call}, got: {err_clk}"
    );
  }
  {
    let const_boot = r#"
        'boot-ms $ %{} 'CodeEntry (:doc |)
          :code $ quote $ def boot-ms (unix-time-ms)
          :examples $ []
          :schema $ quote Number
        'export-snapshot"#;
    let cclk_snap = perceus_realtime_snapshot("cclk", "let ((_n boot-ms)) (Result :ok &unit)", false, false)
      .replace("\n        'export-snapshot", const_boot);
    let (cclk_tp, cclk_guard) = compile_multi_ns_perceus_snapshot(
      &cclk_snap,
      &["rt-perceus-cclk.types", "rt-perceus-cclk.main"],
      &[
        ("rt-perceus-cclk.types", "OutboundFrame"),
        ("rt-perceus-cclk.types", "StepResult"),
        ("rt-perceus-cclk.types", "EngineError"),
        ("rt-perceus-cclk.types", "RoomState"),
        ("rt-perceus-cclk.main", "*room"),
        ("rt-perceus-cclk.main", "boot-ms"),
        ("rt-perceus-cclk.main", "main!"),
        ("rt-perceus-cclk.main", "reload!"),
        ("rt-perceus-cclk.main", "to-u32"),
        ("rt-perceus-cclk.main", "init-state"),
        ("rt-perceus-cclk.main", "on-connect"),
        ("rt-perceus-cclk.main", "on-disconnect"),
        ("rt-perceus-cclk.main", "on-message"),
        ("rt-perceus-cclk.main", "export-snapshot"),
      ],
    );
    let err_cclk = emit_perceus_wasm_module(
      &cclk_tp,
      &PerceusWasmOptions {
        entry: Some(("rt-perceus-cclk.main".to_owned(), "main!".to_owned())),
        wasi: true,
        boundary: WasmBoundary::Component,
        world: WasiWorld::Realtime,
        emit_core: false,
        ..Default::default()
      },
    )
    .unwrap_err()
    .to_string();
    drop(cclk_guard);
    assert!(
      err_cclk.contains("E_WASI_REALTIME"),
      "expected E_WASI_REALTIME for top-level Const clock read, got: {err_cclk}"
    );
  }

  // Extra `--emit-core` defwasm-export colliding with a generated `cabi_post_*` export must reject with `E_WASI_REALTIME`.
  {
    let post_collision_ns = r#"
    'rt-perceus-cabi.aaa $ %{} 'FileEntry
      :defs $ {}
        'hijack-post $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export hijack-post () 42
          :examples $ []
          :ffi $ {}
            :wasm $ {}
              :symbol |cabi_post_on-connect
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns rt-perceus-cabi.aaa
"#;
    let cabi_snap = perceus_realtime_snapshot("cabi", "Result :ok &unit", false, false).replace(
      "\n    'rt-perceus-cabi.types",
      &format!("{post_collision_ns}    'rt-perceus-cabi.types"),
    );
    let (cabi_tp, cabi_guard) = compile_multi_ns_perceus_snapshot(
      &cabi_snap,
      &["rt-perceus-cabi.aaa", "rt-perceus-cabi.types", "rt-perceus-cabi.main"],
      &[
        ("rt-perceus-cabi.types", "OutboundFrame"),
        ("rt-perceus-cabi.types", "StepResult"),
        ("rt-perceus-cabi.types", "EngineError"),
        ("rt-perceus-cabi.types", "RoomState"),
        ("rt-perceus-cabi.aaa", "hijack-post"),
        ("rt-perceus-cabi.main", "*room"),
        ("rt-perceus-cabi.main", "main!"),
        ("rt-perceus-cabi.main", "reload!"),
        ("rt-perceus-cabi.main", "to-u32"),
        ("rt-perceus-cabi.main", "init-state"),
        ("rt-perceus-cabi.main", "on-connect"),
        ("rt-perceus-cabi.main", "on-disconnect"),
        ("rt-perceus-cabi.main", "on-message"),
        ("rt-perceus-cabi.main", "export-snapshot"),
      ],
    );
    let err_cabi = emit_perceus_wasm_module(
      &cabi_tp,
      &PerceusWasmOptions {
        entry: Some(("rt-perceus-cabi.main".to_owned(), "main!".to_owned())),
        wasi: true,
        boundary: WasmBoundary::Component,
        world: WasiWorld::Realtime,
        emit_core: true,
        ..Default::default()
      },
    )
    .unwrap_err()
    .to_string();
    drop(cabi_guard);
    assert!(
      err_cabi.contains("E_WASI_REALTIME")
        && err_cabi.contains("cabi_post_on-connect")
        && err_cabi.contains("rt-perceus-cabi.aaa/hijack-post")
        && err_cabi.contains("rt-perceus-cabi.main/on-connect"),
      "got: {err_cabi}"
    );
  }
}

#[test]
fn perceus_encode_map_as_buffer_format_blank_and_statement_match_zero_leaks() {
  let snapshot = r#"{} (:package |encode-map-as-and-statement-test)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'enc-test.main/main!) (:mode :native) (:reload-fn 'enc-test.main/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'enc-test.types $ %{} 'FileEntry
      :defs $ {}
        'AuthScheme $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum AuthScheme (:bearer) (:hmac)
          :examples $ []
          :schema $ quote EnumDef
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns enc-test.types
    'enc-test.main $ %{} 'FileEntry
      :defs $ {}
        'ItemReply $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct ItemReply
            :id Number
            :ok Bool
            :note $ Option String
            :scheme types/AuthScheme
          :examples $ []
          :schema $ quote StructDef
        'ErrReply $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct ErrReply (:code String) (:msg String)
          :examples $ []
          :schema $ quote StructDef
        'SortBox $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct SortBox
            :z_key Number
            :a_key Number
            :m_key Number
            :b_key Number
            :y_key Number
            :c_key Number
            :x_key Number
            :d_key Number
          :examples $ []
          :schema $ quote StructDef
        'side-effect-match $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn side-effect-match (r flag)
            match (if flag (Option :some 7) (Option :none))
              (:some v) (reset! r v)
              (:none) &unit
            deref r
          :examples $ []
          :schema $ quote $ Fn (Ref Number) Bool (-> Number) (:features :state)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                r $ ref 1
                after $ side-effect-match r true
                item1 $ ItemReply :id 42 :ok true :note (Option :none) :scheme (types/AuthScheme :bearer)
                item2 $ ItemReply :id 9 :ok false :note (Option :some |hi) :scheme (types/AuthScheme :hmac)
                err1 $ ErrReply :code |E_BAD :msg |oops
                sbox $ SortBox :z_key 8 :a_key 1 :m_key 5 :b_key 2 :y_key 7 :c_key 3 :x_key 6 :d_key 4
                enc1 $ encode-map-as item1 enc-test.main/ItemReply
                j1 $ json-stringify enc1
                j2 $ json-stringify $ encode-map-as item2 enc-test.main/ItemReply
                j3 $ json-stringify $ encode-map-as err1 enc-test.main/ErrReply
                jsort $ json-stringify $ encode-map-as sbox enc-test.main/SortBox
                edn_text $ format-cirru-edn enc1
                enc_str_map $ assert-type
                  encode-map-as err1 enc-test.main/ErrReply
                  Map String EdnValue
                js_str_map $ json-stringify enc_str_map
                rt_ok $ match (try-decode-map-as enc1 enc-test.main/ItemReply)
                  (:ok dec) (and (&= (:id dec) 42) (:ok dec))
                  (:err _) false
                b0 $ str (&buffer)
                b2 $ str (&buffer 10 255)
                b10 $ str (&buffer 0 1 2 3 4 5 6 7 8 9)
                stripped $ strip-suffix (strip-prefix |pre:hello.txt |pre:) |.txt
                parts $ split |a,b,c |,
                lines $ split-lines "|row1\nrow2"
                ok_v $ match (option:ok-or (Option :some |yes) |no)
                  (:ok s) s
                  (:err e) e
                err_v $ match (option:ok-or (assert-type (Option :none) (Option String)) |fallback)
                  (:ok s) s
                  (:err e) e
              &+ (if (&= after 7) 1 0)
                &+ (if (&= j1 "|{\"id\":42,\"ok\":true,\"scheme\":\"bearer\"}") 2 0)
                  &+ (if (and (.includes? j2 "|\"id\":9") (.includes? j2 "|\"note\":\"hi\"") (.includes? j2 "|\"ok\":false") (.includes? j2 "|\"scheme\":\"hmac\"")) 4 0)
                    &+ (if (&= j3 "|{\"code\":\"E_BAD\",\"msg\":\"oops\"}") 8 0)
                      &+ (if rt_ok 16 0)
                        &+ (if (&= b0 "|(&buffer)") 32 0)
                          &+ (if (&= b2 "|(&buffer 0a ff)") 64 0)
                            &+ (if (&= b10 "|(&buffer 00 01 02 03 04 05 06 07 ..+2)") 128 0)
                              &+ (if (and (.blank? "|   \t\n ") (not (.blank? |x))) 256 0)
                                &+ (if (&= stripped |hello) 512 0)
                                  &+ (if (and (&= ok_v |yes) (&= err_v |fallback)) 1024 0)
                                    &+ (if (&= jsort "|{\"a_key\":1,\"b_key\":2,\"c_key\":3,\"d_key\":4,\"m_key\":5,\"x_key\":6,\"y_key\":7,\"z_key\":8}") 2048 0)
                                      &+ (if (&= js_str_map "|{\"code\":\"E_BAD\",\"msg\":\"oops\"}") 4096 0)
                                        &+ (if (and (.includes? edn_text |:id) (.includes? edn_text |42)) 8192 0)
                                          &+ (if (and (&= (count parts) 3) (&= (count lines) 2)) 16384 0) 0
          :examples $ []
          :schema $ quote $ Fn (-> Number) (:features :state)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns enc-test.main
          :require
            enc-test.types :as types
"#;
  let (typed, prog_guard) = compile_multi_ns_perceus_snapshot(
    snapshot,
    &["enc-test.types", "enc-test.main"],
    &[
      ("enc-test.types", "AuthScheme"),
      ("enc-test.main", "ItemReply"),
      ("enc-test.main", "ErrReply"),
      ("enc-test.main", "SortBox"),
      ("enc-test.main", "side-effect-match"),
      ("enc-test.main", "main!"),
    ],
  );
  let bytes = emit_perceus_wasm_module(
    &typed,
    &PerceusWasmOptions {
      entry: Some(("enc-test.main".to_owned(), "main!".to_owned())),
      initial_memory_pages: None,
      wasi: false,
      boundary: WasmBoundary::Native,
      world: WasiWorld::Command,
      emit_core: false,
      ..Default::default()
    },
  )
  .expect("emit perceus wasm");
  drop(prog_guard);

  let engine = Engine::default();
  let module = Module::new(&engine, &bytes).expect("valid perceus wasm");
  let mut store = Store::new(&engine, ());
  let instance = Instance::new(&mut store, &module, &[]).expect("instantiate");
  let main_fn = instance.get_typed_func::<(), f64>(&mut store, "main").expect("main");
  let live_fn = instance
    .get_typed_func::<(), i32>(&mut store, "__perceus_live_allocs")
    .expect("__perceus_live_allocs");
  let ret = main_fn.call(&mut store, ()).expect("call main");
  assert_eq!(ret, 32767.0, "expected all 15 bitmask checks (32767) to pass, got {ret}");
  assert_eq!(live_fn.call(&mut store, ()).expect("live allocs"), 0);
}

#[test]
fn perceus_codecs_ref_tuple_nested_map_option_nil_and_split_regressions_zero_leaks() {
  let snapshot = r#"{} (:package |codec-edge-test)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'edge.main/main!) (:mode :native) (:reload-fn 'edge.main/main!) (:target :wasm)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'edge.main
    %{} 'FileEntry
      :defs $ {}
        'Point $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Point (:x Number)
          :examples $ []
          :schema $ quote StructDef
        'TupleHolder $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct TupleHolder
            :pair $ Tuple Number String
            :ok Bool
          :examples $ []
          :schema $ quote StructDef
        'SetHolder $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct SetHolder
            :tags $ Set Tag
          :examples $ []
          :schema $ quote StructDef
        'OptNilHolder $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct OptNilHolder
            :some-nil $ Option Bool
            :none-nil $ Option Bool
          :examples $ []
          :schema $ quote StructDef
        'MixedOptNilHolder $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct MixedOptNilHolder
            :some-nil $ Option Bool
            :none-nil $ Option Bool
            :flag Bool
          :examples $ []
          :schema $ quote StructDef
        'trap-bad-ev-json-key $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export trap-bad-ev-json-key ()
            let
                bad-key-ev $ EdnValue :map
                  {} ((EdnValue :number 1) (EdnValue :string |a)) ((EdnValue :number 2) (EdnValue :string |b))
              json-stringify bad-key-ev
          :examples $ []
          :schema $ quote $ Fn (-> String)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                ; Case 10: split drops empty segments on non-empty separator
                s-parts $ split |a,,b |,
                s-only-sep $ split |,, |,
                ok-split $ and (&= (count s-parts) 2) (&= (count s-only-sep) 0)

                ; Case 11: split-lines drops trailing newline and returns empty list for empty string
                l-trail $ split-lines "|row1\n"
                l-empty $ split-lines |
                l-inner $ split-lines "|a\n\nb\n"
                ok-lines $ and
                  &= (count l-trail) 1
                  &= (count l-empty) 0
                  &= (count l-inner) 3

                ; Case 4: encode-map-as supports Ref shapes
                ref-val $ ref 42
                enc-ref $ assert-type (encode-map-as ref-val (Ref Number)) EdnValue
                ok-ref $ match enc-ref
                  (:number n) (&= n 42)
                  _ false

                ; Case 5: valid empty-string key serializes cleanly
                empty-key-ev $ EdnValue :map
                  {} ((EdnValue :string |) (EdnValue :number 5))
                ok-empty-key $ &= (json-stringify empty-key-ev) "|{\"\":5}"

                ; Case 6: Set decoder rejects distinct wire items that decode to the same Tag value
                dup-set-ev $ EdnValue :map
                  {} ((EdnValue :tag |tags) (EdnValue :list ([] (EdnValue :tag |ready) (EdnValue :string |ready))))
                _register-tag $ identical? :ready :ready
                ok-dup-set $ result:err? (try-decode-map-as dup-set-ev edge.main/SetHolder)

                ; Case 7: Tuple field roundtrip through encode-map-as -> Map Tag EdnValue -> try-decode-map-as
                th $ TupleHolder :pair ([] 7 |ok) :ok true
                enc-th $ encode-map-as th edge.main/TupleHolder
                ok-tuple $ match (try-decode-map-as enc-th edge.main/TupleHolder)
                  (:ok dec) (and (&= (&list:nth (:pair dec) 0) 7) (&= (&list:nth (:pair dec) 1) |ok) (:ok dec))
                  (:err _) false

                ; Case 8: Map<String, Point> encoded to Map<String, Map<Tag, Number>> decodes back via child map decoder
                pt-map $ {} (|origin (Point :x 9))
                enc-pt-map $ assert-type
                  encode-map-as pt-map (Map String edge.main/Point)
                  Map String (Map Tag Number)
                ok-nested-map $ match (try-decode-map-as enc-pt-map (Map String edge.main/Point))
                  (:ok dec)
                    match (get dec |origin)
                      (:some p) (&= (:x p) 9)
                      (:none) false
                  (:err _) false

                ; Case 9: Option<Bool> keeps Some(false) distinct from None across round-trip
                onh $ OptNilHolder :some-nil (Option :some false) :none-nil (Option :none)
                enc-onh $ encode-map-as onh edge.main/OptNilHolder
                ok-opt-nil-struct $ match (try-decode-map-as enc-onh edge.main/OptNilHolder)
                  (:ok dec) (and (.some? (:some-nil dec)) (.none? (:none-nil dec)))
                  (:err _) false
                monh $ MixedOptNilHolder :some-nil (Option :some false) :none-nil (Option :none) :flag true
                enc-monh $ assert-type (encode-map-as monh edge.main/MixedOptNilHolder) (Map Tag EdnValue)
                ok-mixed-opt-nil $ match (try-decode-map-as enc-monh edge.main/MixedOptNilHolder)
                  (:ok dec) (and (.some? (:some-nil dec)) (.none? (:none-nil dec)) (:flag dec))
                  (:err _) false
                standalone-some-nil $ assert-type (Option :some false) (Option Bool)
                enc-standalone-some $ assert-type (encode-map-as standalone-some-nil (Option Bool)) EdnValue
                ok-opt-nil-val $ match (try-decode-map-as enc-standalone-some (Option Bool))
                  (:ok dec) (.some? dec)
                  (:err _) false
                standalone-none-nil $ assert-type (Option :none) (Option Bool)
                enc-standalone-none $ assert-type (encode-map-as standalone-none-nil (Option Bool)) EdnValue
                ok-opt-nil-none $ match (try-decode-map-as enc-standalone-none (Option Bool))
                  (:ok dec) (.none? dec)
                  (:err _) false
              &+ (if ok-split 1 0)
                &+ (if ok-lines 2 0)
                  &+ (if ok-ref 4 0)
                    &+ (if ok-empty-key 8 0)
                      &+ (if ok-dup-set 16 0)
                        &+ (if ok-tuple 32 0)
                          &+ (if ok-nested-map 64 0)
                            &+ (if (and ok-opt-nil-struct ok-mixed-opt-nil ok-opt-nil-val ok-opt-nil-none) 128 0) 0
          :examples $ []
          :schema $ quote $ Fn (-> Number) (:features :state)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns edge.main
"#;
  let (typed, prog_guard) = compile_snapshot_text_to_typed_program(
    snapshot,
    "edge.main",
    &[
      "Point",
      "TupleHolder",
      "SetHolder",
      "OptNilHolder",
      "MixedOptNilHolder",
      "trap-bad-ev-json-key",
      "main!",
    ],
  );
  let bytes = emit_perceus_wasm_module(
    &typed,
    &PerceusWasmOptions {
      entry: Some(("edge.main".to_owned(), "main!".to_owned())),
      ..Default::default()
    },
  )
  .expect("emit codec regression module");
  drop(prog_guard);

  let engine = Engine::default();
  let module = Module::new(&engine, &bytes).expect("compile codec regression module");
  let mut store = Store::new(&engine, ());
  let instance = Instance::new(&mut store, &module, &[]).expect("instantiate");
  let main_fn = instance.get_typed_func::<(), f64>(&mut store, "main").expect("main");
  let live_fn = instance
    .get_typed_func::<(), i32>(&mut store, "__perceus_live_allocs")
    .expect("__perceus_live_allocs");
  let ret = main_fn.call(&mut store, ()).expect("call main");
  assert_eq!(ret, 255.0, "expected all 8 regression bits (255) to pass, got {ret}");
  assert_eq!(live_fn.call(&mut store, ()).expect("live allocs"), 0);

  let trap_bad_key = instance
    .get_typed_func::<(), i32>(&mut store, "trap-bad-ev-json-key")
    .expect("trap-bad-ev-json-key");
  assert!(
    trap_bad_key.call(&mut store, ()).is_err(),
    "json-stringify on unsupported EdnValue numeric map key must reject/trap instead of emitting empty key"
  );
}

#[test]
fn perceus_wasi_preview1_clocks_and_csprng_zero_leaks() {
  let snapshot = r#"{} (:package |wasi-clock-rng-test)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/main!) (:target :wasm)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'app.main
    %{} 'FileEntry
      :defs $ {}
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                t-mono $ monotonic-time-ms
                t-wall $ unix-time-ms
                r-ok0 $ match (secure-random-bytes 0)
                  (:ok buf) (&= (count buf) 0)
                  (:err _) false
                r-ok16 $ match (secure-random-bytes 16)
                  (:ok buf) (and (&= (count buf) 16) (&= (str buf) "|(&buffer 41 41 41 41 41 41 41 41 ..+8)"))
                  (:err _) false
                r-neg $ result:err? (secure-random-bytes -1)
                r-frac $ result:err? (secure-random-bytes 1.5)
                r-big $ result:err? (secure-random-bytes 65537)
              if
                and (&= t-mono 1234.0) (&= t-wall 5678.0) r-ok0 r-ok16 r-neg r-frac r-big
                , &unit
                raise |clock-or-rng-failed
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.main
"#;
  let (typed, prog_guard) = compile_snapshot_text_to_typed_program(snapshot, "app.main", &["main!"]);
  let bytes = emit_perceus_wasm_module(
    &typed,
    &PerceusWasmOptions {
      entry: Some(("app.main".to_owned(), "main!".to_owned())),
      initial_memory_pages: None,
      wasi: true,
      boundary: WasmBoundary::Native,
      world: WasiWorld::Command,
      emit_core: false,
      ..Default::default()
    },
  )
  .expect("emit Preview1 clock/random wasm");
  drop(prog_guard);

  let engine = Engine::default();
  let module = Module::new(&engine, &bytes).expect("valid Preview1 clock/random wasm");
  let mut linker = Linker::new(&engine);
  linker
    .func_wrap(
      "wasi_snapshot_preview1",
      "fd_write",
      |_fd: i32, _iovs: i32, _iovs_len: i32, _nwritten: i32| -> i32 { 0 },
    )
    .unwrap();
  linker
    .func_wrap(
      "wasi_snapshot_preview1",
      "clock_time_get",
      |mut c: Caller<'_, ()>, clock_id: i32, _precision: i64, out_ptr: i32| -> i32 {
        let ns: u64 = if clock_id == 1 { 1_234_000_000 } else { 5_678_000_000 };
        let mem = c.get_export("memory").and_then(|e| e.into_memory()).unwrap();
        mem.data_mut(&mut c)[(out_ptr as usize)..(out_ptr as usize + 8)].copy_from_slice(&ns.to_le_bytes());
        0
      },
    )
    .unwrap();
  linker
    .func_wrap(
      "wasi_snapshot_preview1",
      "random_get",
      |mut c: Caller<'_, ()>, ptr: i32, len: i32| -> i32 {
        let mem = c.get_export("memory").and_then(|e| e.into_memory()).unwrap();
        mem.data_mut(&mut c)[(ptr as usize)..((ptr + len) as usize)].fill(b'A');
        0
      },
    )
    .unwrap();
  let mut store = Store::new(&engine, ());
  let instance = linker.instantiate(&mut store, &module).expect("instantiate Preview1 wasm");
  let start = instance.get_typed_func::<(), ()>(&mut store, "_start").expect("_start");
  start.call(&mut store, ()).expect("execute _start cleanly");
  let live_fn = instance
    .get_typed_func::<(), i32>(&mut store, "__perceus_live_allocs")
    .expect("__perceus_live_allocs");
  assert_eq!(live_fn.call(&mut store, ()).expect("live allocs"), 0);
}

#[test]
fn wasi_http_streaming_5mib_bounded_early_stop_double_consume_and_zero_leaks() {
  let snapshot = r#"
{}
  :about "|WASI HTTP streaming integration fixture"
  :package |app
  :entries $ {} $ :default
    {} (:description "|Streaming HTTP handler") (:init-fn 'app.main/handle) (:mode :native) (:reload-fn 'app.main/reload!) (:target :wasm)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'app.main
    %{} 'FileEntry
      :defs $ {}
        '*bytes $ %{} 'CodeEntry (:doc "|Accumulated bytes in current stream.")
          :code $ quote $ defref *bytes 0
          :examples $ []
          :schema $ quote $ Ref Number
        '*chunks $ %{} 'CodeEntry (:doc "|Accumulated chunk count in current stream.")
          :code $ quote $ defref *chunks 0
          :examples $ []
          :schema $ quote $ Ref Number
        '*first-ok $ %{} 'CodeEntry (:doc "|Tracks whether chunk bytes match expected bytes.")
          :code $ quote $ defref *first-ok 0
          :examples $ []
          :schema $ quote $ Ref Number
        '*hits $ %{} 'CodeEntry (:doc "|Request hit counter.")
          :code $ quote $ defref *hits 0
          :examples $ []
          :schema $ quote $ Ref Number
        'on-chunk $ %{} 'CodeEntry (:doc "|Accumulate chunk stats and continue reading.")
          :code $ quote $ defn on-chunk (chunk)
            reset! *bytes (&+ @*bytes (&buffer:count chunk))
            reset! *chunks (&+ @*chunks 1)
            when (&= chunk (&buffer 1 2 3 4))
              reset! *first-ok 1
            , true
          :examples $ []
          :schema $ quote $ Fn Buffer (-> Bool) (:features :state)
        'plain-response $ %{} 'CodeEntry (:doc "|Plain text HTTP response.")
          :code $ quote $ defn plain-response (status text)
            HttpResponse :status status :headers ([] (HttpHeader :name |content-type :value "|text/plain; charset=utf-8")) :body (HttpBody :text text)
          :examples $ []
          :schema $ quote $ Fn Number String (-> HttpResponse)
        'reset-counters! $ %{} 'CodeEntry (:doc "|Reset per-request streaming accumulators.")
          :code $ quote $ defn reset-counters! ()
            reset! *bytes 0
            reset! *chunks 0
            reset! *first-ok 0
            , &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :state)
        'handle $ %{} 'CodeEntry (:doc "|Streaming WASI HTTP handler.")
          :code $ quote $ defn handle (req body-stream)
            let
                path $ :path req
                empty-req-body? $ match (:body req)
                  (:empty) true
                  _ false
              cond
                (= path |/health)
                  let
                      next-hits $ &+ @*hits 1
                    reset! *hits next-hits
                    Result :ok $ plain-response 200 (str |ok: next-hits |: empty-req-body?)
                (= path |/count)
                  do
                    reset-counters!
                    match (consume-readable-byte-stream body-stream 16 4 on-chunk)
                      (:ok _u)
                        Result :ok $ plain-response 200 (str |bytes= @*bytes |,chunks= @*chunks |,first= @*first-ok)
                      (:err err)
                        match err
                          (:total-limit) (Result :ok (plain-response 413 |total-limit))
                (= path |/stop-early)
                  do
                    reset-counters!
                    let
                        stop-at 5
                      match
                        consume-readable-byte-stream body-stream 64 4
                          fn (chunk)
                            let
                                next $ &+ @*bytes (&buffer:count chunk)
                              reset! *bytes next
                              reset! *chunks (&+ @*chunks 1)
                              < next stop-at
                        (:ok _u)
                          Result :ok $ plain-response 200 (str |stopped-bytes= @*bytes |,chunks= @*chunks)
                        (:err _err)
                          Result :ok $ plain-response 413 |total-limit
                (= path |/large)
                  do
                    reset-counters!
                    match (consume-readable-byte-stream body-stream 6291456 65536 on-chunk)
                      (:ok _u)
                        Result :ok $ plain-response 200 (str |bytes= @*bytes |,chunks= @*chunks)
                      (:err _err)
                        Result :ok $ plain-response 413 |total-limit
                (= path |/double-consume)
                  do
                    reset-counters!
                    let
                        first-res $ consume-readable-byte-stream body-stream 16 4 on-chunk
                        second-res $ consume-readable-byte-stream body-stream 16 4 on-chunk
                      match first-res
                        (:ok _u1)
                          match second-res
                            (:ok _u2)
                              Result :ok $ plain-response 200 (str |bytes= @*bytes |,chunks= @*chunks)
                            (:err _e2)
                              Result :ok $ plain-response 500 |second-err
                        (:err _e1)
                          Result :ok $ plain-response 413 |total-limit
                true
                  Result :ok $ plain-response 404 |not-found
          :examples $ []
          :schema $ quote $ Fn HttpRequest ReadableByteStream (-> (Result HttpResponse String)) (:features :state)
        'reload! $ %{} 'CodeEntry (:doc "|No-op reload.")
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'CodeEntry (:doc "|Streaming HTTP service.")
        :code $ quote $ ns app.main
        :examples $ []
        :schema $ quote Unit
"#;

  let (typed, prog_guard) = compile_snapshot_text_to_typed_program(
    snapshot,
    "app.main",
    &[
      "*bytes",
      "*chunks",
      "*first-ok",
      "*hits",
      "handle",
      "on-chunk",
      "plain-response",
      "reload!",
      "reset-counters!",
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
      ..Default::default()
    },
  )
  .expect("emit Perceus streaming HTTP core module");
  drop(prog_guard);

  struct StreamMockState {
    inner: MockHttpHostState,
    active_in_body: Option<i32>,
    active_in_stream: Option<i32>,
    limits: wasmtime::StoreLimits,
  }

  let engine = Engine::default();
  let module = Module::new(&engine, &core_bytes).expect("compile Perceus streaming HTTP core module");
  let mut linker = Linker::<StreamMockState>::new(&engine);

  let ht = "wasi:http/types@0.2.12";
  let io_s = "wasi:io/streams@0.2.12";
  let io_e = "wasi:io/error@0.2.12";

  let cabi_alloc = |caller: &mut Caller<'_, StreamMockState>, align: i32, size: i32| -> i32 {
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
      |mut c: Caller<'_, StreamMockState>, h: i32| {
        c.data_mut().inner.drop_handle(h, "incoming-request");
      },
    )
    .unwrap();
  linker
    .func_wrap(
      ht,
      "[method]incoming-request.method",
      |mut c: Caller<'_, StreamMockState>, _h: i32, retptr: i32| {
        let m = c.data().inner.req_method;
        let mem = c.get_export("memory").and_then(|e| e.into_memory()).unwrap();
        mem.data_mut(&mut c)[retptr as usize] = m;
      },
    )
    .unwrap();
  linker
    .func_wrap(
      ht,
      "[method]incoming-request.path-with-query",
      move |mut c: Caller<'_, StreamMockState>, _h: i32, retptr: i32| {
        let p = c.data().inner.req_path.as_bytes().to_vec();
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
      |mut c: Caller<'_, StreamMockState>, _h: i32| -> i32 { c.data_mut().inner.alloc_handle() },
    )
    .unwrap();
  linker
    .func_wrap(
      ht,
      "[method]incoming-request.consume",
      |mut c: Caller<'_, StreamMockState>, _h: i32, retptr: i32| {
        let bh = c.data_mut().inner.alloc_handle();
        c.data_mut().active_in_body = Some(bh);
        let mem = c.get_export("memory").and_then(|e| e.into_memory()).unwrap();
        let rp = retptr as usize;
        mem.data_mut(&mut c)[rp] = 0;
        mem.data_mut(&mut c)[rp + 4..rp + 8].copy_from_slice(&bh.to_le_bytes());
      },
    )
    .unwrap();
  linker
    .func_wrap(ht, "[resource-drop]incoming-body", |mut c: Caller<'_, StreamMockState>, h: i32| {
      assert!(
        c.data().active_in_stream.is_none(),
        "WASI 0.2.12 violation: incoming-body dropped while child input-stream is still alive!"
      );
      assert_eq!(c.data_mut().active_in_body.take(), Some(h));
      c.data_mut().inner.drop_handle(h, "incoming-body");
    })
    .unwrap();
  linker
    .func_wrap(
      ht,
      "[method]incoming-body.stream",
      |mut c: Caller<'_, StreamMockState>, _h: i32, retptr: i32| {
        let sh = c.data_mut().inner.alloc_handle();
        c.data_mut().active_in_stream = Some(sh);
        let mem = c.get_export("memory").and_then(|e| e.into_memory()).unwrap();
        let rp = retptr as usize;
        mem.data_mut(&mut c)[rp] = 0;
        mem.data_mut(&mut c)[rp + 4..rp + 8].copy_from_slice(&sh.to_le_bytes());
      },
    )
    .unwrap();
  linker
    .func_wrap(ht, "[constructor]fields", |mut c: Caller<'_, StreamMockState>| -> i32 {
      let h = c.data_mut().inner.alloc_handle();
      c.data_mut().inner.out_fields.insert(h, Vec::new());
      h
    })
    .unwrap();
  linker
    .func_wrap(ht, "[resource-drop]fields", |mut c: Caller<'_, StreamMockState>, h: i32| {
      c.data_mut().inner.out_fields.remove(&h);
      c.data_mut().inner.drop_handle(h, "fields");
    })
    .unwrap();
  linker
    .func_wrap(
      ht,
      "[method]fields.entries",
      move |mut c: Caller<'_, StreamMockState>, _h: i32, retptr: i32| {
        let hdrs = c.data().inner.req_headers.clone();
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
      |mut c: Caller<'_, StreamMockState>, fh: i32, kp: i32, kl: i32, vp: i32, vl: i32, retptr: i32| {
        let mem = c.get_export("memory").and_then(|e| e.into_memory()).unwrap();
        let k = std::str::from_utf8(&mem.data(&c)[(kp as usize)..((kp + kl) as usize)])
          .unwrap()
          .to_owned();
        let v = std::str::from_utf8(&mem.data(&c)[(vp as usize)..((vp + vl) as usize)])
          .unwrap()
          .to_owned();
        mem.data_mut(&mut c)[retptr as usize] = 0;
        c.data_mut().inner.out_fields.get_mut(&fh).unwrap().push((k, v));
      },
    )
    .unwrap();
  linker
    .func_wrap(
      ht,
      "[constructor]outgoing-response",
      |mut c: Caller<'_, StreamMockState>, fh: i32| -> i32 {
        let hdrs = c.data_mut().inner.out_fields.remove(&fh).unwrap_or_default();
        c.data_mut().inner.drop_handle(fh, "fields(consumed by outgoing-response)");
        let rh = c.data_mut().inner.alloc_handle();
        c.data_mut().inner.out_responses.insert(rh, (200, hdrs));
        rh
      },
    )
    .unwrap();
  linker
    .func_wrap(
      ht,
      "[resource-drop]outgoing-response",
      |mut c: Caller<'_, StreamMockState>, rh: i32| {
        c.data_mut().inner.out_responses.remove(&rh);
        c.data_mut().inner.drop_handle(rh, "outgoing-response");
      },
    )
    .unwrap();
  linker
    .func_wrap(
      ht,
      "[method]outgoing-response.set-status-code",
      |mut c: Caller<'_, StreamMockState>, rh: i32, code: i32| -> i32 {
        c.data_mut().inner.out_responses.get_mut(&rh).unwrap().0 = code as u16;
        0
      },
    )
    .unwrap();
  linker
    .func_wrap(
      ht,
      "[method]outgoing-response.body",
      |mut c: Caller<'_, StreamMockState>, _rh: i32, retptr: i32| {
        let bh = c.data_mut().inner.alloc_handle();
        let mem = c.get_export("memory").and_then(|e| e.into_memory()).unwrap();
        let rp = retptr as usize;
        mem.data_mut(&mut c)[rp] = 0;
        mem.data_mut(&mut c)[rp + 4..rp + 8].copy_from_slice(&bh.to_le_bytes());
      },
    )
    .unwrap();
  linker
    .func_wrap(ht, "[resource-drop]outgoing-body", |mut c: Caller<'_, StreamMockState>, bh: i32| {
      c.data_mut().inner.drop_handle(bh, "outgoing-body");
    })
    .unwrap();
  linker
    .func_wrap(
      ht,
      "[method]outgoing-body.write",
      |mut c: Caller<'_, StreamMockState>, _bh: i32, retptr: i32| {
        let sh = c.data_mut().inner.alloc_handle();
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
      |mut c: Caller<'_, StreamMockState>, bh: i32, _has_tr: i32, _tr: i32, retptr: i32| {
        c.data_mut().inner.drop_handle(bh, "outgoing-body(finish)");
        let mem = c.get_export("memory").and_then(|e| e.into_memory()).unwrap();
        mem.data_mut(&mut c)[retptr as usize] = 0;
      },
    )
    .unwrap();
  linker
    .func_wrap(
      ht,
      "[static]response-outparam.set",
      |mut c: Caller<'_, StreamMockState>,
       out_h: i32,
       disc: i32,
       resp_h: i32,
       _p3: i32,
       _p4: i64,
       _p5: i32,
       _p6: i32,
       _p7: i32,
       _p8: i32| {
        c.data_mut().inner.drop_handle(out_h, "response-outparam");
        assert_eq!(disc, 0);
        let (status, hdrs) = c.data_mut().inner.out_responses.remove(&resp_h).unwrap();
        c.data_mut().inner.drop_handle(resp_h, "outgoing-response(consumed by outparam)");
        c.data_mut().inner.last_status = status;
        c.data_mut().inner.last_headers = hdrs;
        c.data_mut().inner.last_body.clear();
      },
    )
    .unwrap();
  linker
    .func_wrap(
      io_s,
      "[method]input-stream.blocking-read",
      move |mut c: Caller<'_, StreamMockState>, sh: i32, max_len: i64, retptr: i32| {
        assert_eq!(
          c.data().active_in_stream,
          Some(sh),
          "blocking-read called on inactive/dropped input-stream"
        );
        let off = c.data().inner.body_read_offset;
        let total = c.data().inner.req_body.len();
        let mem = c.get_export("memory").and_then(|e| e.into_memory()).unwrap();
        let rp = retptr as usize;
        if off >= total {
          mem.data_mut(&mut c)[rp] = 1;
          mem.data_mut(&mut c)[rp + 4] = 1; // stream-error::closed
          return;
        }
        // Serve up to `max_len` bytes (up to 65536 per read, matching Wasmtime HTTP chunks).
        let n = (total - off).min(max_len as usize).min(65536);
        let slice = c.data().inner.req_body[off..off + n].to_vec();
        c.data_mut().inner.body_read_offset += n;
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
      |mut c: Caller<'_, StreamMockState>, sh: i32| {
        assert_eq!(c.data_mut().active_in_stream.take(), Some(sh));
        c.data_mut().inner.drop_handle(sh, "input-stream");
      },
    )
    .unwrap();
  linker
    .func_wrap(
      io_s,
      "[method]output-stream.blocking-write-and-flush",
      |mut c: Caller<'_, StreamMockState>, _sh: i32, ptr: i32, len: i32, retptr: i32| {
        let mem = c.get_export("memory").and_then(|e| e.into_memory()).unwrap();
        let bytes = mem.data(&c)[(ptr as usize)..((ptr + len) as usize)].to_vec();
        mem.data_mut(&mut c)[retptr as usize] = 0;
        c.data_mut().inner.last_body.extend_from_slice(&bytes);
      },
    )
    .unwrap();
  linker
    .func_wrap(
      io_s,
      "[resource-drop]output-stream",
      |mut c: Caller<'_, StreamMockState>, sh: i32| {
        c.data_mut().inner.drop_handle(sh, "output-stream");
      },
    )
    .unwrap();
  linker
    .func_wrap(io_e, "[resource-drop]error", |mut c: Caller<'_, StreamMockState>, eh: i32| {
      c.data_mut().inner.drop_handle(eh, "io-error");
    })
    .unwrap();

  // Enforce strict 8 MiB max linear memory limit (matching `-W max-memory-size=8388608`) while streaming 5 MiB!
  let mut store = Store::new(
    &engine,
    StreamMockState {
      inner: MockHttpHostState::default(),
      active_in_body: None,
      active_in_stream: None,
      limits: wasmtime::StoreLimitsBuilder::new().memory_size(8 * 1024 * 1024).build(),
    },
  );
  store.limiter(|s| &mut s.limits);

  let instance = linker
    .instantiate(&mut store, &module)
    .expect("instantiate streaming HTTP core module");
  let memory = instance.get_memory(&mut store, "memory").expect("memory");
  let handle_fn = instance
    .get_typed_func::<(i32, i32), ()>(&mut store, "wasi:http/incoming-handler@0.2.12#handle")
    .expect("incoming-handler#handle");
  let live_allocs = instance
    .get_typed_func::<(), i32>(&mut store, "__perceus_live_allocs")
    .expect("__perceus_live_allocs");
  let heap_ptr = instance
    .get_typed_func::<(), i32>(&mut store, "__perceus_heap_ptr")
    .expect("__perceus_heap_ptr");

  let call_req = |store: &mut Store<StreamMockState>, method: u8, path: &str, body: Vec<u8>| -> (u16, String, usize) {
    {
      let st = &mut store.data_mut().inner;
      st.req_method = method;
      st.req_path = path.to_owned();
      st.req_headers = vec![("host".to_owned(), "127.0.0.1".to_owned())];
      st.req_body = body;
      st.body_read_offset = 0;
    }
    let req_h = store.data_mut().inner.alloc_handle();
    let out_h = store.data_mut().inner.alloc_handle();
    handle_fn.call(&mut *store, (req_h, out_h)).expect("execute streaming HTTP request");
    assert!(
      store.data().inner.live_handles.is_empty(),
      "host WASI handles leaked on {path}: {:?}",
      store.data().inner.live_handles
    );
    assert!(store.data().active_in_stream.is_none());
    assert!(store.data().active_in_body.is_none());
    let status = store.data().inner.last_status;
    let text = String::from_utf8(store.data().inner.last_body.clone()).expect("UTF-8 response body");
    let read_off = store.data().inner.body_read_offset;
    (status, text, read_off)
  };

  // 1. Unconsumed stream route: skips consume-readable-byte-stream, drops input-stream before incoming-body!
  let (st, body, read_off) = call_req(&mut store, 0, "/health", b"ignored-unconsumed-payload".to_vec());
  assert_eq!((st, body.as_str(), read_off), (200, "ok:1:true", 0));

  // 2. Empty body stream.
  let (st, body, _) = call_req(&mut store, 2, "/count", Vec::new());
  assert_eq!((st, body.as_str()), (200, "bytes=0,chunks=0,first=0"));

  // 3. Exact 16-byte stream across 4 chunks of 4 bytes (first chunk == [1,2,3,4] verified via Buffer `&=`).
  let (st, body, read_off) = call_req(&mut store, 2, "/count", (1u8..=16u8).collect());
  assert_eq!((st, body.as_str(), read_off), (200, "bytes=16,chunks=4,first=1", 16));

  // 4. Overflow by 1 byte (17 > 16) -> StreamConsumeError :total-limit -> 413 without reading remainder!
  let (st, body, read_off) = call_req(&mut store, 2, "/count", vec![b'x'; 64]);
  assert_eq!((st, body.as_str()), (413, "total-limit"));
  assert_eq!(read_off, 17, "total-limit probe must stop immediately at max_total + 1 (17 bytes)");

  // 5. Early stop via inline closure returning false once >= 5 bytes read out of 32 bytes.
  let (st, body, read_off) = call_req(&mut store, 2, "/stop-early", vec![b'a'; 32]);
  assert_eq!((st, body.as_str(), read_off), (200, "stopped-bytes=8,chunks=2", 8));

  // 6. Large 5 MiB (5,242,880 bytes > 4 MiB buffered cap) streamed in 80 x 64 KiB chunks under 8 MiB memory limit!
  let large_len = 5 * 1024 * 1024;
  let (st, body, read_off) = call_req(&mut store, 2, "/large", vec![3u8; large_len]);
  assert_eq!((st, body.as_str(), read_off), (200, "bytes=5242880,chunks=80", large_len));
  assert!(
    memory.data_size(&store) <= 2 * 1024 * 1024,
    "5 MiB chunked stream must reuse >= 1 KiB free-list blocks without growing memory linearly (actual: {} bytes)",
    memory.data_size(&store)
  );

  // 7. Double consume on the same ReadableByteStream is idempotent (no double-drop or trap).
  let (st, body, read_off) = call_req(&mut store, 2, "/double-consume", b"hello".to_vec());
  assert_eq!((st, body.as_str(), read_off), (200, "bytes=5,chunks=2", 5));

  // 8. 50-turn steady-state streaming loop: flat heap_ptr and zero page growth.
  let steady_pages = memory.size(&store);
  let steady_heap = heap_ptr.call(&mut store, ()).unwrap();
  for _ in 0..50 {
    let (st, body, _) = call_req(&mut store, 2, "/large", vec![7u8; 256 * 1024]);
    assert_eq!((st, body.as_str()), (200, "bytes=262144,chunks=4"));
  }
  assert_eq!(
    memory.size(&store),
    steady_pages,
    "zero linear memory growth across 50 streaming turns"
  );
  assert_eq!(
    heap_ptr.call(&mut store, ()).unwrap(),
    steady_heap,
    "flat Perceus heap_ptr across 50 streaming turns"
  );

  // 9. Follow-up /health confirms *hits persisted cleanly; verify only the 4 module-level `defref`s remain live!
  let (st, body, _) = call_req(&mut store, 0, "/health", Vec::new());
  assert_eq!((st, body.as_str()), (200, "ok:2:true"));
  assert_eq!(
    live_allocs.call(&mut store, ()).unwrap(),
    0,
    "module-level scalar defrefs live in WASM globals; __perceus_live_allocs() must be strictly 0!"
  );
}

#[test]
fn entry_bound_type_slot_runs_in_perceus_wasm_without_runtime_slot_table() {
  let _guard = program::lock_program_test_state();
  calcit_core::calcit::clear_type_slots();

  let snapshot = r#"{} (:package |slot-wasm-test)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
        :dispatch-op 'app.main/AppOp
  :files $ {} $ 'app.main
    %{} 'FileEntry
      :defs $ {}
        '*dispatch-op $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftype-slot :dispatch-op
          :examples $ []
          :schema $ quote Dynamic
        'AppOp $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct AppOp (:delta Number)
          :examples $ []
          :schema $ quote StructDef
        'Envelope $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Envelope (:op *dispatch-op) (:bonus Number)
          :examples $ []
          :schema $ quote StructDef
        'run-dispatch $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export run-dispatch (n)
            let
                op $ AppOp :delta n
                env $ Envelope :op op :bonus 7
              + (:delta (:op env)) (:bonus env)
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () (run-dispatch 35)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'CodeEntry (:doc |)
        :code $ quote $ ns app.main
        :examples $ []
        :schema $ quote Dynamic
"#;

  let edn = cirru_edn::parse(snapshot).expect("parse snapshot");
  let mut snap = calcit_core::snapshot::load_snapshot_data(&edn, "calcit.cirru").expect("load snapshot");
  calcit_core::program::configure_active_entry_type_slots(&snap).expect("configure entry type slots");
  let core = calcit_core::load_core_snapshot().expect("load core snapshot");
  for (core_ns, file) in core.files {
    snap.files.entry(core_ns).or_insert(file);
  }
  let project_ns: HashSet<String> = HashSet::from(["app.main".to_owned()]);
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
  for def in ["*dispatch-op", "AppOp", "Envelope", "run-dispatch", "main!"] {
    preprocess::ensure_ns_def_compiled("app.main", def, &warnings, &CallStackList::default())
      .unwrap_or_else(|e| panic!("preprocess app.main/{def} failed: {e}"));
  }
  let compiled = program::clone_compiled_program_snapshot().expect("clone compiled snapshot");
  let typed = lower_compiled_program(&compiled, Some(&project_ns)).expect("lower to TypedProgram");

  // Clear global slot table BEFORE WASM codegen to prove backend needs zero TypeSlot resolution.
  calcit_core::calcit::clear_type_slots();

  let wasm_bytes = emit_perceus_wasm_module(
    &typed,
    &PerceusWasmOptions {
      entry: Some(("app.main".to_owned(), "main!".to_owned())),
      wasi: false,
      boundary: WasmBoundary::Component,
      world: WasiWorld::Command,
      emit_core: true,
      ..Default::default()
    },
  )
  .expect("emit Perceus WASM module with eagerly resolved TypeSlot");

  let engine = Engine::default();
  let module = Module::new(&engine, &wasm_bytes).expect("compile WASM module");
  let mut store = Store::new(&engine, ());
  let linker = Linker::new(&engine);
  let instance = linker.instantiate(&mut store, &module).expect("instantiate WASM module");
  let run_dispatch = instance
    .get_typed_func::<f64, f64>(&mut store, "run-dispatch")
    .expect("get run-dispatch export");
  let live_allocs = instance
    .get_typed_func::<(), i32>(&mut store, "__perceus_live_allocs")
    .expect("get __perceus_live_allocs export");

  assert_eq!(run_dispatch.call(&mut store, 35.0).expect("call run-dispatch"), 42.0);
  assert_eq!(
    live_allocs.call(&mut store, ()).expect("call __perceus_live_allocs"),
    0,
    "zero heap leaks after running entry-bound TypeSlot struct dispatch in WASM"
  );
}

#[test]
fn perceus_wasm_edn_value_field_wire_decode_roundtrip_and_rejections() {
  let _guard = calcit_core::program::lock_program_test_state();
  let snapshot_text = r#"
{} (:about |) (:package |app.states) (:version |0.1.0)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'app.states/main!) (:mode :native) (:reload-fn 'app.states/main!)
  :files $ {}
    |app.states $ %{} 'FileEntry
      :defs $ {}
        'Store $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Store (:states (Map Tag EdnValue))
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
        'run-test $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export run-test ()
            let
                plain-wire "|%{} :Store (:states ({} (:root ({} (:nil nil) (:flag true) (:num 42) (:text |hi) (:tag :ok) (:sym 'alpha) (:items ([] 1 |two :three)) (:uniq (#{} :a :b)))) (:other false)))"
                plain-ok $ match (try-parse-cirru-edn-as plain-wire Store)
                  (:ok s0)
                    let
                        root-ok $ match (get (:states s0) :root)
                          (:some _) true
                          (:none) false
                        other-ok $ match (get (:states s0) :other)
                          (:some ev) (= ev (EdnValue :bool false))
                          (:none) false
                        formatted $ format-cirru-edn s0
                        rt-edn-ok $ match (try-parse-cirru-edn-as formatted Store)
                          (:ok s1) (if (and root-ok other-ok (= s0 s1)) 1 0)
                          (:err _) 0
                        encoded-map $ encode-map-as s0 Store
                        rt-map-ok $ match (try-decode-map-as encoded-map Store)
                          (:ok s2) (if (= s0 s2) 2 0)
                          (:err _) 0
                      &+ rt-edn-ok rt-map-ok
                  (:err _) 0
                explicit-ok $ match (try-parse-cirru-edn-as "|%{} :Store (:states ({} (:k (%:: :EdnValue :list ([] (%:: :EdnValue :number 7))))))" Store)
                  (:ok s3)
                    match (get (:states s3) :k)
                      (:some ev) (if (= ev (EdnValue :list ([] (EdnValue :number 7)))) 4 0)
                      (:none) 0
                  (:err _) 0
                bad-struct $ match (try-parse-cirru-edn-as "|%{} :Store (:states ({} (:k (%{} :Other (:x 1)))))" Store)
                  (:ok _) 0
                  (:err _) 8
                bad-enum $ match (try-parse-cirru-edn-as "|%{} :Store (:states ({} (:k (%:: :OtherEnum :a 1))))" Store)
                  (:ok _) 0
                  (:err _) 16
              &+ plain-ok (&+ explicit-ok (&+ bad-struct bad-enum))
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            do (run-test) &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.states
"#;
  let edn = cirru_edn::parse(snapshot_text).expect("parse snapshot edn");
  let mut snap = calcit_core::snapshot::load_snapshot_data(&edn, "test.cirru").expect("load snapshot");
  let core_snap = calcit_core::load_core_snapshot().expect("load core snapshot");
  for (core_ns, file) in core_snap.files {
    snap.files.entry(core_ns).or_insert(file);
  }
  let project_ns: HashSet<String> = HashSet::from(["app.states".to_owned()]);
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
  for def in ["Store", "Other", "OtherEnum", "run-test", "main!"] {
    preprocess::ensure_ns_def_compiled("app.states", def, &warnings, &CallStackList::default())
      .unwrap_or_else(|e| panic!("preprocess app.states/{def} failed: {e}"));
  }
  let compiled = program::clone_compiled_program_snapshot().expect("clone compiled snapshot");
  let typed = lower_compiled_program(&compiled, Some(&project_ns)).expect("lower to TypedProgram");
  let wasm_bytes = emit_perceus_wasm_module(
    &typed,
    &PerceusWasmOptions {
      entry: Some(("app.states".to_owned(), "main!".to_owned())),
      wasi: false,
      boundary: WasmBoundary::Component,
      world: WasiWorld::Command,
      emit_core: true,
      ..Default::default()
    },
  )
  .expect("emit Perceus WASM module for EdnValue wire decode");

  let engine = Engine::default();
  let module = Module::new(&engine, &wasm_bytes).expect("compile WASM module");
  let mut store = Store::new(&engine, ());
  let linker = Linker::new(&engine);
  let instance = linker.instantiate(&mut store, &module).expect("instantiate WASM module");
  let run_test = instance
    .get_typed_func::<(), f64>(&mut store, "run-test")
    .expect("get run-test export");
  let live_allocs = instance
    .get_typed_func::<(), i32>(&mut store, "__perceus_live_allocs")
    .expect("get __perceus_live_allocs export");

  // 1 + 2 + 4 + 8 + 16 = 31
  assert_eq!(run_test.call(&mut store, ()).expect("call run-test"), 31.0);
  assert_eq!(
    live_allocs.call(&mut store, ()).expect("call __perceus_live_allocs"),
    0,
    "zero heap leaks after EdnValue wire decode roundtrip and rejections in WASM"
  );
}

#[test]
fn perceus_wasm_typed_json_codecs_roundtrip_and_errors() {
  let _guard = calcit_core::program::lock_program_test_state();
  let snapshot_text = r#"
{} (:about |) (:package |app.json) (:version |0.1.0)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'app.json/main!) (:mode :native) (:reload-fn 'app.json/main!)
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
        'run-test $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export run-test ()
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
                res-wire $ format-json-as (Result :ok 42) (Result Number String)
                ok-res $ if (= (Result :ok (Result :ok 42)) (try-parse-json-as res-wire (Result Number String))) 16 0
                err-syn $ if (result:err? (try-parse-json-as "|{bad" Job)) 32 0
                err-miss $ if (result:err? (try-parse-json-as "|{\"status\":\"idle\",\"tags\":[],\"scores\":{}}" Job)) 64 0
                err-extra $ if (result:err? (try-parse-json-as "|{\"id\":\"j2\",\"status\":\"idle\",\"tags\":[],\"scores\":{},\"x\":1}" Job)) 128 0
                err-arity $ if (result:err? (try-parse-json-as "|[\"running\",1,2]" Status)) 256 0
                err-tag $ if (result:err? (try-parse-json-as "|\"nope\"" Status)) 512 0
                err-dup $ if (result:err? (try-parse-json-as "|[1,1]" (Set Number))) 1024 0
              &+ ok1 (&+ ok2 (&+ ok3 (&+ ok-omit (&+ ok-res (&+ err-syn (&+ err-miss (&+ err-extra (&+ err-arity (&+ err-tag err-dup)))))))))
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            do (run-test) &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.json
"#;
  let edn = cirru_edn::parse(snapshot_text).expect("parse snapshot edn");
  let mut snap = calcit_core::snapshot::load_snapshot_data(&edn, "test.cirru").expect("load snapshot");
  let core_snap = calcit_core::load_core_snapshot().expect("load core snapshot");
  for (core_ns, file) in core_snap.files {
    snap.files.entry(core_ns).or_insert(file);
  }
  let project_ns: HashSet<String> = HashSet::from(["app.json".to_owned()]);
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
  for def in ["Status", "Job", "run-test", "main!"] {
    preprocess::ensure_ns_def_compiled("app.json", def, &warnings, &CallStackList::default())
      .unwrap_or_else(|e| panic!("preprocess app.json/{def} failed: {e}"));
  }
  let compiled = program::clone_compiled_program_snapshot().expect("clone compiled snapshot");
  let typed = lower_compiled_program(&compiled, Some(&project_ns)).expect("lower to TypedProgram");
  let wasm_bytes = emit_perceus_wasm_module(
    &typed,
    &PerceusWasmOptions {
      entry: Some(("app.json".to_owned(), "main!".to_owned())),
      wasi: false,
      boundary: WasmBoundary::Component,
      world: WasiWorld::Command,
      emit_core: true,
      ..Default::default()
    },
  )
  .expect("emit Perceus WASM module for typed JSON codecs");

  let engine = Engine::default();
  let module = Module::new(&engine, &wasm_bytes).expect("compile WASM module");
  let mut store = Store::new(&engine, ());
  let linker = Linker::new(&engine);
  let instance = linker.instantiate(&mut store, &module).expect("instantiate WASM module");
  let run_test = instance
    .get_typed_func::<(), f64>(&mut store, "run-test")
    .expect("get run-test export");
  let live_allocs = instance
    .get_typed_func::<(), i32>(&mut store, "__perceus_live_allocs")
    .expect("get __perceus_live_allocs export");

  // 1 + 2 + 4 + 8 + 16 + 32 + 64 + 128 + 256 + 512 + 1024 = 2047
  assert_eq!(run_test.call(&mut store, ()).expect("call run-test"), 2047.0);
  assert_eq!(
    live_allocs.call(&mut store, ()).expect("call __perceus_live_allocs"),
    0,
    "zero heap leaks after typed JSON codec roundtrip and rejections in WASM"
  );
}

#[test]
fn perceus_wasm_defstruct_field_defaults_decoding() {
  let _guard = calcit_core::program::lock_program_test_state();
  let snapshot_text = r#"
{} (:about |) (:package |app.defaults) (:version |0.1.0)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'app.defaults/main!) (:mode :native) (:reload-fn 'app.defaults/main!)
  :files $ {}
    |app.defaults $ %{} 'FileEntry
      :defs $ {}
        'Config $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Config
            :a-label String |default-label
            :count Number 42.5
            :enabled Bool true
            :id String
            :items (List String) ([])
            :meta (Map String Number) ({})
            :mode Tag :auto
            :note (Option String)
            :tags (Set Tag) (#{})
          :examples $ []
          :schema $ quote StructDef
        'run-test $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export run-test ()
            let
                expected-default $ Config :id |c1 :a-label |default-label :count 42.5 :enabled true :mode :auto :items ([]) :meta ({}) :tags (#{}) :note None
                expected-override $ Config :id |c2 :a-label |custom :count 7 :enabled false :mode :manual :items ([] |x) :meta ({} (|k 1)) :tags (#{} :t1) :note (Some |hi)
                edn-omit $ if (= (Result :ok expected-default) (try-parse-cirru-edn-as "|%{} :Config (:id |c1) (:note (%:: :Option :none))" Config)) 1 0
                edn-over $ if (= (Result :ok expected-override) (try-parse-cirru-edn-as (format-cirru-edn expected-override) Config)) 2 0
                edn-bad-type $ if (result:err? (try-parse-cirru-edn-as "|%{} :Config (:id |c1) (:count |bad) (:note (%:: :Option :none))" Config)) 4 0
                edn-bad-nil $ if (result:err? (try-parse-cirru-edn-as "|%{} :Config (:id |c1) (:count nil) (:note (%:: :Option :none))" Config)) 8 0
                edn-miss-req $ if (result:err? (try-parse-cirru-edn-as "|%{} :Config (:note (%:: :Option :none))" Config)) 16 0
                json-omit $ if (= (Result :ok expected-default) (try-parse-json-as "|{\"id\":\"c1\"}" Config)) 32 0
                json-over $ if (= (Result :ok expected-override) (try-parse-json-as (format-json-as expected-override Config) Config)) 64 0
                json-bad-null $ if (result:err? (try-parse-json-as "|{\"id\":\"c1\",\"a-label\":null}" Config)) 128 0
                json-bad-type $ if (result:err? (try-parse-json-as "|{\"id\":\"c1\",\"count\":\"bad\"}" Config)) 256 0
                json-miss-req $ if (result:err? (try-parse-json-as "|{}" Config)) 512 0
                ev-ok $ match (edn:parse "|{} (:id |c1)")
                  (:ok doc) (if (= (Result :ok expected-default) (try-decode-map-as doc Config)) 1024 0)
                  (:err _) 0
                jv-ok $ match (json:parse "|{\"id\":\"c1\"}")
                  (:ok doc) (if (= (Result :ok expected-default) (try-decode-map-as doc Config)) 2048 0)
                  (:err _) 0
                map-ok $ if (= (Result :ok expected-default) (try-decode-map-as ({} (:id |c1)) Config)) 4096 0
                map-miss-req $ if (result:err? (try-decode-map-as ({} (:a-label |only-defaulted)) Config)) 8192 0
              &+ edn-omit
                &+ edn-over
                  &+ edn-bad-type
                    &+ edn-bad-nil
                      &+ edn-miss-req
                        &+ json-omit
                          &+ json-over
                            &+ json-bad-null
                              &+ json-bad-type
                                &+ json-miss-req
                                  &+ ev-ok (&+ jv-ok (&+ map-ok map-miss-req))
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            do (run-test) &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.defaults
"#;
  let edn = cirru_edn::parse(snapshot_text).expect("parse snapshot edn");
  let mut snap = calcit_core::snapshot::load_snapshot_data(&edn, "test.cirru").expect("load snapshot");
  let core_snap = calcit_core::load_core_snapshot().expect("load core snapshot");
  for (core_ns, file) in core_snap.files {
    snap.files.entry(core_ns).or_insert(file);
  }
  let project_ns: HashSet<String> = HashSet::from(["app.defaults".to_owned()]);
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
  for def in ["Config", "run-test", "main!"] {
    preprocess::ensure_ns_def_compiled("app.defaults", def, &warnings, &CallStackList::default())
      .unwrap_or_else(|e| panic!("preprocess app.defaults/{def} failed: {e}"));
  }
  let compiled = program::clone_compiled_program_snapshot().expect("clone compiled snapshot");
  let typed = lower_compiled_program(&compiled, Some(&project_ns)).expect("lower to TypedProgram");
  let wasm_bytes = emit_perceus_wasm_module(
    &typed,
    &PerceusWasmOptions {
      entry: Some(("app.defaults".to_owned(), "main!".to_owned())),
      wasi: false,
      boundary: WasmBoundary::Component,
      world: WasiWorld::Command,
      emit_core: true,
      ..Default::default()
    },
  )
  .expect("emit Perceus WASM module for defstruct field defaults");

  let engine = Engine::default();
  let module = Module::new(&engine, &wasm_bytes).expect("compile WASM module");
  let mut store = Store::new(&engine, ());
  let linker = Linker::new(&engine);
  let instance = linker.instantiate(&mut store, &module).expect("instantiate WASM module");
  let run_test = instance
    .get_typed_func::<(), f64>(&mut store, "run-test")
    .expect("get run-test export");
  let live_allocs = instance
    .get_typed_func::<(), i32>(&mut store, "__perceus_live_allocs")
    .expect("get __perceus_live_allocs export");

  // 1 + 2 + 4 + 8 + 16 + 32 + 64 + 128 + 256 + 512 + 1024 + 2048 + 4096 + 8192 = 16383
  assert_eq!(run_test.call(&mut store, ()).expect("call run-test"), 16383.0);
  assert_eq!(
    live_allocs.call(&mut store, ()).expect("call __perceus_live_allocs"),
    0,
    "zero heap leaks after defstruct default decoding and error cleanup in WASM"
  );
}

#[test]
fn perceus_wasm_schema_directed_format_cirru_edn_as_and_compact_buf_zero_leaks() {
  let _guard = calcit_core::program::lock_program_test_state();
  let snapshot_text = r#"
{} (:about |) (:package |app.static-edn) (:version |0.1.0)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'app.static-edn/main!) (:mode :native) (:reload-fn 'app.static-edn/main!)
  :files $ {}
    |app.static-edn $ %{} 'FileEntry
      :defs $ {}
        'Status $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum Status (:idle) (:running Number) (:failed String Number)
          :examples $ []
          :schema $ quote EnumDef
        'Packet $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Packet
            :id String
            :note (Option String)
            :payload Buffer
            :status Status
          :examples $ []
          :schema $ quote StructDef
        'ItemUnion $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defunion ItemUnion Number Status
          :examples $ []
          :schema $ quote UnionDef
        'StatusOrTag $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defunion StatusOrTag Status Tag
          :examples $ []
          :schema $ quote UnionDef
        'EvOrStr $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defunion EvOrStr EdnValue String
          :examples $ []
          :schema $ quote UnionDef
        'run-test $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export run-test ()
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
                c11 $ if (result:err? (try-parse-cirru-edn-as "|{} (:id |x) (:id |y) (:payload (buf)) (:status :idle)" Packet)) 1024 0
                c12 $ if (= (Result :ok :idle) (try-parse-cirru-edn-as "|do :idle" StatusOrTag)) 2048 0
                c13 $ if (= (Result :ok (Status :idle)) (try-parse-cirru-edn-as "|%:: 'Status 'idle" StatusOrTag)) 4096 0
                c14 $ if (= (Result :ok (Some (EdnValue :nil))) (try-parse-cirru-edn-as "|do nil" (Option EvOrStr))) 8192 0
                c15 $ if (= (Result :ok (Some None)) (try-parse-cirru-edn-as "|%:: 'Option 'some (%:: 'Option 'none)" (Option (Option Number)))) 16384 0
              &+ c1 (&+ c2 (&+ c3 (&+ c4 (&+ c5 (&+ c6 (&+ c7 (&+ c8 (&+ c9 (&+ c10 (&+ c11 (&+ c12 (&+ c13 (&+ c14 c15)))))))))))))
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'trap-inf! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export trap-inf! ()
            let
                bad $ EdnValue :list $ [] $ EdnValue :number (&/ 1 0)
                _ $ format-cirru-edn-as bad EdnValue
              , 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            do (run-test) &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.static-edn
"#;
  let edn = cirru_edn::parse(snapshot_text).expect("parse snapshot edn");
  let mut snap = calcit_core::snapshot::load_snapshot_data(&edn, "test.cirru").expect("load snapshot");
  let core_snap = calcit_core::load_core_snapshot().expect("load core snapshot");
  for (core_ns, file) in core_snap.files {
    snap.files.entry(core_ns).or_insert(file);
  }
  let project_ns: HashSet<String> = HashSet::from(["app.static-edn".to_owned()]);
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
  for def in [
    "Status",
    "Packet",
    "ItemUnion",
    "StatusOrTag",
    "EvOrStr",
    "run-test",
    "trap-inf!",
    "main!",
  ] {
    preprocess::ensure_ns_def_compiled("app.static-edn", def, &warnings, &CallStackList::default())
      .unwrap_or_else(|e| panic!("preprocess app.static-edn/{def} failed: {e}"));
  }
  let compiled = program::clone_compiled_program_snapshot().expect("clone compiled snapshot");
  let typed = lower_compiled_program(&compiled, Some(&project_ns)).expect("lower to TypedProgram");
  let wasm_bytes = emit_perceus_wasm_module(
    &typed,
    &PerceusWasmOptions {
      entry: Some(("app.static-edn".to_owned(), "main!".to_owned())),
      wasi: false,
      boundary: WasmBoundary::Component,
      world: WasiWorld::Command,
      emit_core: true,
      ..Default::default()
    },
  )
  .expect("emit Perceus WASM module for static EDN codecs");

  let engine = Engine::default();
  let module = Module::new(&engine, &wasm_bytes).expect("compile WASM module");
  let mut store = Store::new(&engine, ());
  let linker = Linker::new(&engine);
  let instance = linker.instantiate(&mut store, &module).expect("instantiate WASM module");
  let run_test = instance
    .get_typed_func::<(), f64>(&mut store, "run-test")
    .expect("get run-test export");
  let live_allocs = instance
    .get_typed_func::<(), i32>(&mut store, "__perceus_live_allocs")
    .expect("get __perceus_live_allocs export");

  // 1 + 2 + ... + 16384 = 32767
  assert_eq!(run_test.call(&mut store, ()).expect("call run-test"), 32767.0);
  assert_eq!(
    live_allocs.call(&mut store, ()).expect("call __perceus_live_allocs"),
    0,
    "zero heap leaks after format-cirru-edn-as and wide-read decoding in WASM"
  );
  let trap_inf = instance
    .get_typed_func::<(), f64>(&mut store, "trap-inf!")
    .expect("get trap-inf! export");
  assert!(
    trap_inf.call(&mut store, ()).is_err(),
    "schema-directed format-cirru-edn-as on nested EdnValue Infinity must trap in WASM"
  );
}

#[test]
fn perceus_wasm_edn_fmt_fn_payload_compiles_and_traps_at_runtime() {
  let _guard = calcit_core::program::lock_program_test_state();
  let snapshot_text = r#"
{} (:about |) (:package |app.fn-edn) (:version |0.1.0)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'app.fn-edn/main!) (:mode :native) (:reload-fn 'app.fn-edn/main!)
  :files $ {}
    |app.fn-edn $ %{} 'FileEntry
      :defs $ {}
        'add1 $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :schema $ quote $ Fn Number $ -> Number
          :code $ quote $ defn add1 (x)
            &+ x 1
        'run-none $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :schema $ quote $ Fn $ -> Number
          :code $ quote $ defwasm-export run-none ()
            let
                v $ assert-type None $ Option $ Fn Number $ -> Number
                s $ format-cirru-edn v
              if (> (.len s) 0) 1 0
        'trap-some-fn! $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :schema $ quote $ Fn $ -> Number
          :code $ quote $ defwasm-export trap-some-fn! ()
            let
                v $ assert-type (Some add1) $ Option $ Fn Number $ -> Number
                s $ format-cirru-edn v
              .len s
        'main! $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :schema $ quote $ Fn $ -> Unit
          :code $ quote $ defn main! ()
            do (run-none) &unit
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.fn-edn
"#;

  let edn = cirru_edn::parse(snapshot_text).expect("parse snapshot edn");
  let mut snap = calcit_core::snapshot::load_snapshot_data(&edn, "test.cirru").expect("load snapshot");
  let core_snap = calcit_core::load_core_snapshot().expect("load core snapshot");
  for (core_ns, file) in core_snap.files {
    snap.files.entry(core_ns).or_insert(file);
  }
  let project_ns: HashSet<String> = HashSet::from(["app.fn-edn".to_owned()]);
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
  let warnings = RefCell::new(Vec::new());
  for def in ["add1", "run-none", "trap-some-fn!", "main!"] {
    preprocess::ensure_ns_def_compiled("app.fn-edn", def, &warnings, &CallStackList::default())
      .unwrap_or_else(|e| panic!("preprocess app.fn-edn/{def} failed: {e}"));
  }
  let compiled = program::clone_compiled_program_snapshot().expect("clone compiled snapshot");
  let typed = lower_compiled_program(&compiled, Some(&project_ns)).expect("lower to TypedProgram");
  let wasm_bytes = emit_perceus_wasm_module(
    &typed,
    &PerceusWasmOptions {
      entry: Some(("app.fn-edn".to_owned(), "main!".to_owned())),
      wasi: false,
      boundary: WasmBoundary::Component,
      world: WasiWorld::Command,
      emit_core: true,
      ..Default::default()
    },
  )
  .expect("emit Perceus WASM module for Option (Fn ...) EDN formatting");

  let engine = Engine::default();
  let module = Module::new(&engine, &wasm_bytes).expect("compile WASM module");
  let mut store = Store::new(&engine, ());
  let linker = Linker::new(&engine);
  let instance = linker.instantiate(&mut store, &module).expect("instantiate WASM module");
  let run_none = instance
    .get_typed_func::<(), f64>(&mut store, "run-none")
    .expect("get run-none export");
  let trap_some_fn = instance
    .get_typed_func::<(), f64>(&mut store, "trap-some-fn!")
    .expect("get trap-some-fn! export");

  assert_eq!(run_none.call(&mut store, ()).expect("call run-none"), 1.0);
  assert!(
    trap_some_fn.call(&mut store, ()).is_err(),
    "format-cirru-edn on Some (Fn ...) must trap at runtime in WASM"
  );
}
