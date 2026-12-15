#![cfg(feature = "wasm")]

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use tempfile::TempDir;
use wasmtime::component::{Component, HasSelf, Linker, Resource};
use wasmtime::{Config, Engine, Store};

const WIT_SOURCE: &str = r#"package demo:kv@0.1.0;

interface store {
  resource bucket {
    constructor(name: string);
    name: func() -> string;
    get: func(key: string) -> option<string>;
    set: func(key: string, value: string);
    delete: func(key: string) -> bool;
  }

  open: func(name: string) -> result<bucket, string>;
  inspect: func(b: borrow<bucket>) -> string;
  consume: func(b: own<bucket>) -> u32;
}

world kv-client {
  import store;
  use store.{bucket};

  export roundtrip-crud: func(name: string, key: string, val: string) -> option<string>;
  export open-and-read: func(name: string, key: string) -> result<option<string>, string>;
  export open-and-consume: func(name: string) -> u32;
  export use-after-move: func(name: string) -> string;
  export inspect-borrowed: func(b: borrow<bucket>, key: string) -> option<string>;
  export take-owned: func(b: own<bucket>) -> string;
  export steal-borrowed: func(b: borrow<bucket>) -> u32;
  export make-bucket: func(name: string, key: string, val: string) -> bucket;
}
"#;

pub struct BucketRep;

wasmtime::component::bindgen!({
  inline: r#"
    package demo:kv@0.1.0;

    interface store {
      resource bucket {
        constructor(name: string);
        name: func() -> string;
        get: func(key: string) -> option<string>;
        set: func(key: string, value: string);
        delete: func(key: string) -> bool;
      }

      open: func(name: string) -> result<bucket, string>;
      inspect: func(b: borrow<bucket>) -> string;
      consume: func(b: own<bucket>) -> u32;
    }

    world kv-client {
      import store;
      use store.{bucket};

      export roundtrip-crud: func(name: string, key: string, val: string) -> option<string>;
      export open-and-read: func(name: string, key: string) -> result<option<string>, string>;
      export open-and-consume: func(name: string) -> u32;
      export use-after-move: func(name: string) -> string;
      export inspect-borrowed: func(b: borrow<bucket>, key: string) -> option<string>;
      export take-owned: func(b: own<bucket>) -> string;
      export steal-borrowed: func(b: borrow<bucket>) -> u32;
      export make-bucket: func(name: string, key: string, val: string) -> bucket;
    }
  "#,
  world: "kv-client",
  with: {
    "demo:kv/store.bucket": BucketRep,
  },
});

struct BucketData {
  name: String,
  entries: HashMap<String, String>,
}

#[derive(Default)]
struct HostState {
  next_id: u32,
  buckets: HashMap<u32, BucketData>,
  created: usize,
  dropped: usize,
}

impl HostState {
  fn alloc_bucket(&mut self, name: String) -> Resource<BucketRep> {
    self.next_id += 1;
    let id = self.next_id;
    self.buckets.insert(
      id,
      BucketData {
        name,
        entries: HashMap::new(),
      },
    );
    self.created += 1;
    Resource::new_own(id)
  }

  fn live_count(&self) -> usize {
    self.buckets.len()
  }
}

impl demo::kv::store::HostBucket for HostState {
  fn new(&mut self, name: String) -> Resource<BucketRep> {
    self.alloc_bucket(name)
  }

  fn name(&mut self, self_: Resource<BucketRep>) -> String {
    self.buckets.get(&self_.rep()).expect("live bucket for name").name.clone()
  }

  fn get(&mut self, self_: Resource<BucketRep>, key: String) -> Option<String> {
    self
      .buckets
      .get(&self_.rep())
      .expect("live bucket for get")
      .entries
      .get(&key)
      .cloned()
  }

  fn set(&mut self, self_: Resource<BucketRep>, key: String, value: String) {
    self
      .buckets
      .get_mut(&self_.rep())
      .expect("live bucket for set")
      .entries
      .insert(key, value);
  }

  fn delete(&mut self, self_: Resource<BucketRep>, key: String) -> bool {
    self
      .buckets
      .get_mut(&self_.rep())
      .expect("live bucket for delete")
      .entries
      .remove(&key)
      .is_some()
  }

  fn drop(&mut self, rep: Resource<BucketRep>) -> wasmtime::Result<()> {
    let removed = self.buckets.remove(&rep.rep());
    assert!(removed.is_some(), "double-drop or unknown bucket handle {}", rep.rep());
    self.dropped += 1;
    Ok(())
  }
}

impl demo::kv::store::Host for HostState {
  fn open(&mut self, name: String) -> Result<Resource<BucketRep>, String> {
    if name == "denied" {
      return Err("permission denied".to_owned());
    }
    let res = self.alloc_bucket(name);
    self
      .buckets
      .get_mut(&res.rep())
      .expect("fresh bucket")
      .entries
      .insert("seed".to_owned(), "initial-value".to_owned());
    Ok(res)
  }

  fn inspect(&mut self, b: Resource<BucketRep>) -> String {
    let data = self.buckets.get(&b.rep()).expect("live bucket for inspect");
    format!("{}:{}", data.name, data.entries.len())
  }

  fn consume(&mut self, b: Resource<BucketRep>) -> u32 {
    let data = self.buckets.remove(&b.rep()).expect("consume expects live owned bucket");
    self.dropped += 1;
    data.entries.len() as u32
  }
}

fn find_wasm_tools_cli() -> Option<PathBuf> {
  if let Ok(path) = std::env::var("WASM_TOOLS_CLI") {
    let path = PathBuf::from(path);
    if path.is_file() {
      return Some(path);
    }
  }
  let path_var = std::env::var_os("PATH")?;
  for dir in std::env::split_paths(&path_var) {
    let candidate = dir.join("wasm-tools");
    if candidate.is_file() {
      return Some(candidate);
    }
  }
  None
}

fn assert_success(output: &Output, context: &str) {
  assert!(
    output.status.success(),
    "{context} failed\nstdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&output.stdout),
    String::from_utf8_lossy(&output.stderr)
  );
}

fn calcit_cmd(args: &[&str]) -> Output {
  Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("NO_COLOR", "1")
    .arg("--tips-level")
    .arg("none")
    .args(args)
    .output()
    .expect("run calcit CLI")
}

fn write_resource_snapshot(path: &Path) {
  let snapshot = r#"
{}
  :about "|Machine-generated snapshot for Component Canonical ABI WIT resource handle verification."
  :package |kv-client
  :entries $ {}
    :default $ {} (:description "|WIT resource handle component boundary fixture.") (:init-fn 'kv-client.main/main!) (:mode :native) (:reload-fn 'kv-client.main/reload!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'kv-client.main $ %{} 'FileEntry
      :defs $ {}
        'Bucket $ %{} 'CodeEntry (:doc "|Opaque WIT resource handle for demo:kv/store.bucket")
          :code $ quote $ defstruct Bucket
          :examples $ []
          :ffi $ {} (:wasm $ {} (:interface |demo:kv/store@0.1.0) (:resource |bucket))
          :schema $ quote StructDef
        'bucket-new $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-import bucket-new (name) |demo:kv/store@0.1.0 |[constructor]bucket
          :examples $ []
          :schema $ quote $ Fn String (-> kv-client.main/Bucket)
        'bucket-name $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-import bucket-name (b) |demo:kv/store@0.1.0 |[method]bucket.name
          :examples $ []
          :schema $ quote $ Fn kv-client.main/Bucket (-> String)
        'bucket-get $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-import bucket-get (b key) |demo:kv/store@0.1.0 |[method]bucket.get
          :examples $ []
          :schema $ quote $ Fn kv-client.main/Bucket String (-> (Option String))
        'bucket-set $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-import bucket-set (b key val) |demo:kv/store@0.1.0 |[method]bucket.set
          :examples $ []
          :schema $ quote $ Fn kv-client.main/Bucket String String (-> Unit)
        'bucket-delete $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-import bucket-delete (b key) |demo:kv/store@0.1.0 |[method]bucket.delete
          :examples $ []
          :schema $ quote $ Fn kv-client.main/Bucket String (-> Bool)
        'store-open $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-import store-open (name) |demo:kv/store@0.1.0 |open
          :examples $ []
          :schema $ quote $ Fn String (-> (Result kv-client.main/Bucket String))
        'store-inspect $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-import store-inspect (b) |demo:kv/store@0.1.0 |inspect
          :examples $ []
          :schema $ quote $ Fn kv-client.main/Bucket (-> String)
        'store-consume $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-import store-consume (b) |demo:kv/store@0.1.0 |consume
          :examples $ []
          :ffi $ {} (:wasm $ {} (:own-params $ [] 0))
          :schema $ quote $ Fn kv-client.main/Bucket (-> UInt32)
        'roundtrip-crud $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export roundtrip-crud (name key val)
            let
                b (bucket-new name)
              bucket-set b key val
              let
                  found (bucket-get b key)
                  deleted (bucket-delete b key)
                  after (bucket-get b key)
                if deleted
                  match after
                    (:none) found
                    (:some _) (Option :none)
                  Option :none
          :examples $ []
          :schema $ quote $ Fn String String String (-> (Option String))
        'open-and-read $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export open-and-read (name key)
            match (store-open name)
              (:ok b)
                Result :ok (bucket-get b key)
              (:err e) (Result :err e)
          :examples $ []
          :schema $ quote $ Fn String String (-> (Result (Option String) String))
        'open-and-consume $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export open-and-consume (name)
            let
                b (bucket-new name)
              bucket-set b |k1 |v1
              bucket-set b |k2 |v2
              store-consume b
          :examples $ []
          :schema $ quote $ Fn String (-> UInt32)
        'use-after-move $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export use-after-move (name)
            let
                b (bucket-new name)
              let
                  _ (store-consume b)
                bucket-name b
          :examples $ []
          :schema $ quote $ Fn String (-> String)
        'inspect-borrowed $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export inspect-borrowed (b key)
            let
                _ (store-inspect b)
              bucket-get b key
          :examples $ []
          :schema $ quote $ Fn kv-client.main/Bucket String (-> (Option String))
        'take-owned $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export take-owned (b)
            bucket-name b
          :examples $ []
          :ffi $ {} (:wasm $ {} (:own-params $ [] 0))
          :schema $ quote $ Fn kv-client.main/Bucket (-> String)
        'steal-borrowed $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export steal-borrowed (b)
            store-consume b
          :examples $ []
          :schema $ quote $ Fn kv-client.main/Bucket (-> UInt32)
        'make-bucket $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export make-bucket (name key val)
            let
                b (bucket-new name)
              bucket-set b key val
              , b
          :examples $ []
          :schema $ quote $ Fn String String String (-> kv-client.main/Bucket)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'reload! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'CodeEntry (:doc |)
        :code $ quote $ ns kv-client.main
        :examples $ []
        :schema $ quote Dynamic
"#;
  fs::write(path, snapshot.trim_start()).expect("write snapshot");
}

#[test]
fn component_canonical_abi_wit_resource_roundtrip_via_wasmtime() {
  let tmp = TempDir::new().expect("tempdir");
  let snapshot = tmp.path().join("calcit.cirru");
  write_resource_snapshot(&snapshot);
  let wit_dir = tmp.path().join("wit");
  fs::create_dir_all(&wit_dir).expect("create wit dir");
  fs::write(wit_dir.join("kv.wit"), WIT_SOURCE).expect("write wit");

  let snapshot_str = snapshot.to_str().expect("utf8 snapshot path");

  // 1. Emit Component core WASM module.
  let wasm_out = tmp.path().join("component-core");
  let emit_str = wasm_out.to_str().expect("utf8 emit path");
  let wasm_compile = calcit_cmd(&[snapshot_str, "wasm", "--boundary", "component", "--emit-path", emit_str]);
  assert_success(&wasm_compile, "calcit wasm --boundary component");
  let core_wasm = wasm_out.join("program.wasm");
  assert!(core_wasm.is_file(), "expected core module at {}", core_wasm.display());

  // 2. Embed WIT, wrap Component, and validate with wasm-tools.
  let require_live_tools = std::env::var("CALCIT_WASI_REQUIRE_LIVE_TOOLS").ok().as_deref() == Some("1");
  let Some(wasm_tools) = find_wasm_tools_cli() else {
    if require_live_tools {
      panic!("CALCIT_WASI_REQUIRE_LIVE_TOOLS=1 requires `wasm-tools` CLI to be available");
    }
    return;
  };

  let embedded_wasm = tmp.path().join("embedded.wasm");
  let embed_out = Command::new(&wasm_tools)
    .args([
      "component",
      "embed",
      wit_dir.to_str().expect("wit dir"),
      "--world",
      "kv-client",
      core_wasm.to_str().expect("core wasm"),
      "-o",
      embedded_wasm.to_str().expect("embedded wasm"),
    ])
    .output()
    .expect("run wasm-tools component embed");
  assert_success(&embed_out, "wasm-tools component embed");

  let component_wasm = tmp.path().join("kv-client.component.wasm");
  let new_out = Command::new(&wasm_tools)
    .args([
      "component",
      "new",
      embedded_wasm.to_str().expect("embedded wasm"),
      "-o",
      component_wasm.to_str().expect("component wasm"),
    ])
    .output()
    .expect("run wasm-tools component new");
  assert_success(&new_out, "wasm-tools component new");

  let validate_out = Command::new(&wasm_tools)
    .args(["validate", "--features", "all", component_wasm.to_str().expect("component wasm")])
    .output()
    .expect("run wasm-tools validate");
  assert_success(&validate_out, "wasm-tools validate");

  // 3. Instantiate in Wasmtime and verify full resource ownership & borrow semantics!
  let mut config = Config::new();
  config.wasm_component_model(true);
  let engine = Engine::new(&config).expect("wasmtime engine");
  let component = Component::from_file(&engine, &component_wasm).expect("load component");
  let mut linker: Linker<HostState> = Linker::new(&engine);
  KvClient::add_to_linker::<_, HasSelf<_>>(&mut linker, |state| state).expect("link demo:kv/store");

  let mut store = Store::new(&engine, HostState::default());
  let bindings = KvClient::instantiate(&mut store, &component, &linker).expect("instantiate kv-client");

  // 3a. Constructor + methods + automatic Perceus `[resource-drop]bucket` (zero leaks!).
  let got = bindings
    .call_roundtrip_crud(&mut store, "users", "alice", "admin")
    .expect("roundtrip-crud");
  assert_eq!(got.as_deref(), Some("admin"));
  assert_eq!(store.data().live_count(), 0, "bucket must be dropped deterministically by Perceus");
  assert_eq!(store.data().created, 1);
  assert_eq!(store.data().dropped, 1);

  // 3b. `open` returning `result<own<bucket>, string>` — both ok & err paths!
  let ok_read = bindings.call_open_and_read(&mut store, "seeded", "seed").expect("open-and-read ok");
  assert_eq!(ok_read, Ok(Some("initial-value".to_owned())));
  assert_eq!(store.data().live_count(), 0, "opened bucket must be dropped after match");
  assert_eq!(store.data().created, 2);
  assert_eq!(store.data().dropped, 2);

  let err_read = bindings
    .call_open_and_read(&mut store, "denied", "seed")
    .expect("open-and-read err");
  assert_eq!(err_read, Err("permission denied".to_owned()));
  assert_eq!(store.data().live_count(), 0);
  assert_eq!(store.data().created, 2);
  assert_eq!(store.data().dropped, 2);

  // 3c. Explicit `own<bucket>` transfer (`consume(b)`) — host takes ownership, guest does NOT double-drop!
  let consumed_entries = bindings.call_open_and_consume(&mut store, "ephemeral").expect("open-and-consume");
  assert_eq!(consumed_entries, 2);
  assert_eq!(store.data().live_count(), 0);
  assert_eq!(store.data().created, 3);
  assert_eq!(store.data().dropped, 3);

  // 3d. Borrowed handle passed into export (`borrow<bucket>`): guest uses it, does NOT drop host's handle!
  let host_handle = store.data_mut().alloc_bucket("shared".to_owned());
  store
    .data_mut()
    .buckets
    .get_mut(&host_handle.rep())
    .unwrap()
    .entries
    .insert("k".to_owned(), "v".to_owned());
  let borrowed = Resource::new_borrow(host_handle.rep());
  let inspected = bindings.call_inspect_borrowed(&mut store, borrowed, "k").expect("inspect-borrowed");
  assert_eq!(inspected.as_deref(), Some("v"));
  assert_eq!(store.data().live_count(), 1, "borrowed export must NOT drop host handle");

  // 3e. Owned handle passed into export (`own<bucket>`): guest takes ownership and Perceus drops it!
  let owned_name = bindings.call_take_owned(&mut store, host_handle).expect("take-owned");
  assert_eq!(owned_name, "shared");
  assert_eq!(
    store.data().live_count(),
    0,
    "owned export parameter must be dropped by guest Perceus"
  );

  // 3f. Export returning `own<bucket>`: guest creates & populates bucket, transfers ownership to host!
  let returned_bucket = bindings
    .call_make_bucket(&mut store, "returned", "greeting", "hello")
    .expect("make-bucket");
  assert_eq!(store.data().live_count(), 1, "returned bucket must remain alive for host");
  let returned_val = store
    .data()
    .buckets
    .get(&returned_bucket.rep())
    .expect("returned bucket exists")
    .entries
    .get("greeting")
    .cloned();
  assert_eq!(returned_val.as_deref(), Some("hello"));
  // Host cleans up its owned handle.
  demo::kv::store::HostBucket::drop(store.data_mut(), returned_bucket).expect("host drop returned bucket");
  assert_eq!(store.data().live_count(), 0);

  // 3g. Use-after-move traps cleanly (tested in fresh store since trap poisons component instance).
  {
    let mut trap_store = Store::new(&engine, HostState::default());
    let trap_bindings = KvClient::instantiate(&mut trap_store, &component, &linker).expect("instantiate for use-after-move");
    let err = trap_bindings
      .call_use_after_move(&mut trap_store, "moved")
      .expect_err("use-after-move must trap");
    assert_eq!(
      err.downcast_ref::<wasmtime::Trap>(),
      Some(&wasmtime::Trap::UnreachableCodeReached),
      "expected UnreachableCodeReached trap on use-after-move, got: {err:?}"
    );
  }

  // 3h. Attempting to move a `borrow<bucket>` export parameter into `own<bucket>` traps cleanly!
  {
    let mut trap_store = Store::new(&engine, HostState::default());
    let trap_bindings = KvClient::instantiate(&mut trap_store, &component, &linker).expect("instantiate for steal-borrowed");
    let h = trap_store.data_mut().alloc_bucket("borrowed-only".to_owned());
    let b = Resource::new_borrow(h.rep());
    let err = trap_bindings
      .call_steal_borrowed(&mut trap_store, b)
      .expect_err("moving a borrowed handle into own<T> must trap");
    assert_eq!(
      err.downcast_ref::<wasmtime::Trap>(),
      Some(&wasmtime::Trap::UnreachableCodeReached),
      "expected UnreachableCodeReached trap on steal-borrowed, got: {err:?}"
    );
  }
}

#[test]
fn wit_resource_wasi_command_emit_core_and_negative_guards() {
  let tmp = TempDir::new().expect("tempdir");

  // 1. `calcit wasi --world command --emit-core` accepts WIT resource imports cleanly.
  let cmd_snap = tmp.path().join("cmd.cirru");
  let cmd_src = r#"
{}
  :about "|WASI command --emit-core with WIT resource."
  :package |cmd-kv
  :entries $ {}
    :default $ {} (:description "|cmd kv") (:init-fn 'cmd-kv.main/main!) (:mode :native) (:reload-fn 'cmd-kv.main/reload!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'cmd-kv.main $ %{} 'FileEntry
      :defs $ {}
        'Bucket $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Bucket
          :examples $ []
          :ffi $ {} (:wasm $ {} (:interface |demo:kv/store@0.1.0) (:resource |bucket))
          :schema $ quote StructDef
        'bucket-new $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-import bucket-new (name) |demo:kv/store@0.1.0 |[constructor]bucket
          :examples $ []
          :schema $ quote $ Fn String (-> cmd-kv.main/Bucket)
        'bucket-name $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-import bucket-name (b) |demo:kv/store@0.1.0 |[method]bucket.name
          :examples $ []
          :schema $ quote $ Fn cmd-kv.main/Bucket (-> String)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                b (bucket-new |cli-bucket)
                _ (bucket-name b)
              , &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'reload! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'CodeEntry (:doc |)
        :code $ quote $ ns cmd-kv.main
        :examples $ []
        :schema $ quote Dynamic
"#;
  fs::write(&cmd_snap, cmd_src.trim_start()).expect("write cmd snap");
  let cmd_out_dir = tmp.path().join("cmd-out");
  let cmd_res = calcit_cmd(&[
    cmd_snap.to_str().unwrap(),
    "wasi",
    "--world",
    "command",
    "--emit-core",
    "--emit-path",
    cmd_out_dir.to_str().unwrap(),
  ]);
  assert_success(&cmd_res, "calcit wasi --world command --emit-core with WIT resource");
  let cmd_wasm = fs::read(cmd_out_dir.join("program.wasm")).expect("read cmd core wasm");
  let mut validator = wasmparser::Validator::new_with_features(wasmparser::WasmFeatures::all());
  validator
    .validate_all(&cmd_wasm)
    .expect("wasi --emit-core with WIT resource must validate");

  // 2. Direct construction `(Bucket)` is rejected with E_OPAQUE_COMPONENT_HANDLE_CONSTRUCTION.
  let bad_construct = tmp.path().join("bad-construct.cirru");
  let bad_construct_src = r#"
{}
  :about "|Reject direct construction of opaque WIT resource."
  :package |bad-construct
  :entries $ {}
    :default $ {} (:description "|bad") (:init-fn 'bad-construct.main/main!) (:mode :native) (:reload-fn 'bad-construct.main/reload!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'bad-construct.main $ %{} 'FileEntry
      :defs $ {}
        'Bucket $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Bucket
          :examples $ []
          :ffi $ {} (:wasm $ {} (:interface |demo:kv/store@0.1.0) (:resource |bucket))
          :schema $ quote StructDef
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                _ (Bucket)
              , nil
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'reload! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'CodeEntry (:doc |)
        :code $ quote $ ns bad-construct.main
        :examples $ []
        :schema $ quote Dynamic
"#;
  fs::write(&bad_construct, bad_construct_src.trim_start()).expect("write bad construct");
  let bad_construct_res = calcit_cmd(&[bad_construct.to_str().unwrap(), "wasm", "--boundary", "component", "--check-only"]);
  assert!(!bad_construct_res.status.success(), "direct construction of WIT resource must fail");
  let stderr = String::from_utf8_lossy(&bad_construct_res.stderr);
  assert!(
    stderr.contains("E_OPAQUE_COMPONENT_HANDLE_CONSTRUCTION") || stderr.contains("opaque WIT resource handle"),
    "unexpected stderr for direct resource construction:\n{stderr}"
  );

  // 3. WIT resource struct with fields is rejected with E_WASM_RESOURCE_FIELDS.
  let bad_fields = tmp.path().join("bad-fields.cirru");
  let bad_fields_src = r#"
{}
  :about "|Reject WIT resource struct with fields."
  :package |bad-fields
  :entries $ {}
    :default $ {} (:description "|bad") (:init-fn 'bad-fields.main/main!) (:mode :native) (:reload-fn 'bad-fields.main/reload!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'bad-fields.main $ %{} 'FileEntry
      :defs $ {}
        'Bucket $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Bucket (:raw Int32)
          :examples $ []
          :ffi $ {} (:wasm $ {} (:interface |demo:kv/store@0.1.0) (:resource |bucket))
          :schema $ quote StructDef
        'bucket-new $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-import bucket-new () |demo:kv/store@0.1.0 |[constructor]bucket
          :examples $ []
          :schema $ quote $ Fn (-> bad-fields.main/Bucket)
        'run $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export run ()
            let ((_ (bucket-new)))
              , 1
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'reload! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'CodeEntry (:doc |)
        :code $ quote $ ns bad-fields.main
        :examples $ []
        :schema $ quote Dynamic
"#;
  fs::write(&bad_fields, bad_fields_src.trim_start()).expect("write bad fields");
  let bad_fields_res = calcit_cmd(&[bad_fields.to_str().unwrap(), "wasm", "--boundary", "component", "--check-only"]);
  assert!(!bad_fields_res.status.success(), "resource struct with fields must fail");
  let stderr = String::from_utf8_lossy(&bad_fields_res.stderr);
  assert!(
    stderr.contains("E_WASM_RESOURCE_FIELDS"),
    "expected E_WASM_RESOURCE_FIELDS, got:\n{stderr}"
  );

  // 4. Marking `[method]` receiver param 0 in `:own-params` is rejected with E_WASM_RESOURCE_OWN_PARAM.
  let bad_method_own = tmp.path().join("bad-method-own.cirru");
  let bad_method_own_src = r#"
{}
  :about "|Reject own-params 0 on [method] import."
  :package |bad-method
  :entries $ {}
    :default $ {} (:description "|bad") (:init-fn 'bad-method.main/main!) (:mode :native) (:reload-fn 'bad-method.main/reload!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'bad-method.main $ %{} 'FileEntry
      :defs $ {}
        'Bucket $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Bucket
          :examples $ []
          :ffi $ {} (:wasm $ {} (:interface |demo:kv/store@0.1.0) (:resource |bucket))
          :schema $ quote StructDef
        'bucket-name $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-import bucket-name (b) |demo:kv/store@0.1.0 |[method]bucket.name
          :examples $ []
          :ffi $ {} (:wasm $ {} (:own-params $ [] 0))
          :schema $ quote $ Fn bad-method.main/Bucket (-> String)
        'run $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export run (b) (bucket-name b)
          :examples $ []
          :schema $ quote $ Fn bad-method.main/Bucket (-> String)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'reload! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'CodeEntry (:doc |)
        :code $ quote $ ns bad-method.main
        :examples $ []
        :schema $ quote Dynamic
"#;
  fs::write(&bad_method_own, bad_method_own_src.trim_start()).expect("write bad method own");
  let bad_method_res = calcit_cmd(&[bad_method_own.to_str().unwrap(), "wasm", "--boundary", "component", "--check-only"]);
  assert!(!bad_method_res.status.success(), "marking [method] self as own must fail");
  let stderr = String::from_utf8_lossy(&bad_method_res.stderr);
  assert!(
    stderr.contains("E_WASM_RESOURCE_OWN_PARAM"),
    "expected E_WASM_RESOURCE_OWN_PARAM, got:\n{stderr}"
  );
}
