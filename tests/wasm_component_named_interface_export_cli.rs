#![cfg(feature = "wasm")]

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use tempfile::TempDir;
use wasmtime::component::{Component, HasSelf, Linker, Resource};
use wasmtime::{Config, Engine, Store};

const CLOUD_WIT_SOURCE: &str = r#"package demo:cloud@0.1.0;

interface store {
  resource bucket {
    constructor(name: string);
    get: func(key: string) -> option<string>;
    set: func(key: string, value: string);
  }
}

interface messaging-consumer {
  record broker-message {
    subject: string,
    reply-to: option<string>,
    body: list<u8>,
  }

  publish: func(msg: broker-message) -> result<_, string>;
}

interface messaging-handler {
  use messaging-consumer.{broker-message};

  handle-message: func(msg: broker-message) -> result<_, string>;
}

interface admin-handler {
  use store.{bucket};

  flags access-flags {
    read,
    write,
    admin,
  }

  variant audit-event {
    ping,
    note(string),
    metric(tuple<u32, f64>),
  }

  record summary {
    label: string,
    perms: access-flags,
    tags: list<string>,
    marker: char,
    event: audit-event,
  }

  handle: func(s: summary) -> result<summary, string>;
  sum-wide: func(
    a0: u32, a1: u32, a2: u32, a3: u32,
    a4: u32, a5: u32, a6: u32, a7: u32,
    a8: u32, a9: u32, a10: u32, a11: u32,
    a12: u32, a13: u32, a14: u32,
    prefix: string,
    items: list<u32>,
  ) -> string;
  inspect-bucket: func(b: borrow<bucket>, key: string) -> option<string>;
  consume-bucket: func(b: own<bucket>, key: string) -> option<string>;
}

interface alt-handler {
  handle: func(payload: string) -> string;
}

world cloud-service {
  import store;
  import messaging-consumer;

  export messaging-handler;
  export admin-handler;
  export alt-handler;
  export ping: func() -> string;
}
"#;

pub struct BucketRep;

wasmtime::component::bindgen!({
  inline: r#"
    package demo:cloud@0.1.0;

    interface store {
      resource bucket {
        constructor(name: string);
        get: func(key: string) -> option<string>;
        set: func(key: string, value: string);
      }
    }

    interface messaging-consumer {
      record broker-message {
        subject: string,
        reply-to: option<string>,
        body: list<u8>,
      }

      publish: func(msg: broker-message) -> result<_, string>;
    }

    interface messaging-handler {
      use messaging-consumer.{broker-message};

      handle-message: func(msg: broker-message) -> result<_, string>;
    }

    interface admin-handler {
      use store.{bucket};

      flags access-flags {
        read,
        write,
        admin,
      }

      variant audit-event {
        ping,
        note(string),
        metric(tuple<u32, f64>),
      }

      record summary {
        label: string,
        perms: access-flags,
        tags: list<string>,
        marker: char,
        event: audit-event,
      }

      handle: func(s: summary) -> result<summary, string>;
      sum-wide: func(
        a0: u32, a1: u32, a2: u32, a3: u32,
        a4: u32, a5: u32, a6: u32, a7: u32,
        a8: u32, a9: u32, a10: u32, a11: u32,
        a12: u32, a13: u32, a14: u32,
        prefix: string,
        items: list<u32>,
      ) -> string;
      inspect-bucket: func(b: borrow<bucket>, key: string) -> option<string>;
      consume-bucket: func(b: own<bucket>, key: string) -> option<string>;
    }

    interface alt-handler {
      handle: func(payload: string) -> string;
    }

    world cloud-service {
      import store;
      import messaging-consumer;

      export messaging-handler;
      export admin-handler;
      export alt-handler;
      export ping: func() -> string;
    }
  "#,
  world: "cloud-service",
  with: {
    "demo:cloud/store.bucket": BucketRep,
  },
});

struct BucketData {
  entries: HashMap<String, String>,
}

#[derive(Default)]
struct CloudHostState {
  next_id: u32,
  buckets: HashMap<u32, BucketData>,
  created: usize,
  dropped: usize,
  published: Vec<demo::cloud::messaging_consumer::BrokerMessage>,
}

impl CloudHostState {
  fn alloc_bucket(&mut self, entries: Vec<(&str, &str)>) -> Resource<BucketRep> {
    self.next_id += 1;
    let id = self.next_id;
    let map = entries.into_iter().map(|(k, v)| (k.to_owned(), v.to_owned())).collect();
    self.buckets.insert(id, BucketData { entries: map });
    self.created += 1;
    Resource::new_own(id)
  }

  fn live_buckets(&self) -> usize {
    self.buckets.len()
  }
}

impl demo::cloud::store::Host for CloudHostState {}

impl demo::cloud::store::HostBucket for CloudHostState {
  fn new(&mut self, _name: String) -> Resource<BucketRep> {
    self.alloc_bucket(vec![])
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

  fn drop(&mut self, rep: Resource<BucketRep>) -> wasmtime::Result<()> {
    let removed = self.buckets.remove(&rep.rep());
    assert!(removed.is_some(), "double-drop or unknown bucket handle {}", rep.rep());
    self.dropped += 1;
    Ok(())
  }
}

impl demo::cloud::messaging_consumer::Host for CloudHostState {
  fn publish(&mut self, msg: demo::cloud::messaging_consumer::BrokerMessage) -> Result<(), String> {
    if msg.subject == "reject.me" {
      return Err("broker rejected subject".to_owned());
    }
    self.published.push(msg);
    Ok(())
  }
}

fn calcit_cmd(args: &[&str]) -> Output {
  Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("NO_COLOR", "1")
    .args(["--tips-level", "none"])
    .args(args)
    .output()
    .expect("execute calcit CLI")
}

fn find_wasm_tools_cli() -> Option<PathBuf> {
  if let Some(cli) = std::env::var_os("WASM_TOOLS_CLI") {
    let path = PathBuf::from(cli);
    if path.is_file() {
      return Some(path);
    }
  }
  let probe = Command::new("wasm-tools").arg("--version").output().ok()?;
  probe.status.success().then(|| PathBuf::from("wasm-tools"))
}

fn find_wash_cli() -> Option<PathBuf> {
  if let Some(cli) = std::env::var_os("WASH_CLI") {
    let path = PathBuf::from(cli);
    if path.is_file() {
      return Some(path);
    }
  }
  if let Ok(probe) = Command::new("wash").arg("--version").output()
    && probe.status.success()
  {
    return Some(PathBuf::from("wash"));
  }
  if let Some(home) = std::env::var_os("HOME") {
    let local = PathBuf::from(home).join(".local/bin/wash");
    if local.is_file()
      && let Ok(probe) = Command::new(&local).arg("--version").output()
      && probe.status.success()
    {
      return Some(local);
    }
  }
  None
}

fn assert_success(out: &Output, label: &str) {
  assert!(
    out.status.success(),
    "{label} failed (status={:?})\nstdout:\n{}\nstderr:\n{}",
    out.status.code(),
    String::from_utf8_lossy(&out.stdout),
    String::from_utf8_lossy(&out.stderr)
  );
}

fn write_file(path: &Path, content: &str) {
  if let Some(parent) = path.parent() {
    fs::create_dir_all(parent).expect("create parent dirs");
  }
  fs::write(path, content).expect("write file");
}

fn cloud_service_snapshot() -> &'static str {
  r#"{} (:package |demo-cloud-service)
  :entries $ {}
    :default $ {}
      :description "|Named WIT interface export end-to-end test"
      :feature-policy $ {}
        :global-state :error
        :dynamic :error
      :init-fn 'app.main/main!
      :mode :native
      :modules $ []
      :reload-fn 'app.main/reload!
      :type-slots $ {}
  :files $ {}
    'app.main $ %{} 'FileEntry
      :defs $ {}
        'Bucket $ %{} 'CodeEntry (:doc "|Opaque WIT resource handle")
          :code $ quote $ defstruct Bucket
          :examples $ []
          :ffi $ {} (:wasm $ {} (:interface |demo:cloud/store@0.1.0) (:resource |bucket))
          :schema $ quote StructDef

        'BrokerMessage $ %{} 'CodeEntry (:doc "|Messaging payload record")
          :code $ quote $ defstruct BrokerMessage (:subject String) (:reply-to (Option String)) (:body Buffer)
          :examples $ []
          :schema $ quote StructDef

        'AuditEvent $ %{} 'CodeEntry (:doc "|Variant with unit, string, and tuple payloads")
          :code $ quote $ defenum AuditEvent (:ping) (:note String) (:metric (Tuple UInt32 Number))
          :examples $ []
          :schema $ quote EnumDef

        'Summary $ %{} 'CodeEntry (:doc "|Composite record with flags, list, char, and variant")
          :code $ quote $ defstruct Summary (:label String) (:perms UInt8) (:tags (List String)) (:marker Char) (:event AuditEvent)
          :examples $ []
          :schema $ quote StructDef

        'bucket-get $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-import bucket-get (b key) |demo:cloud/store@0.1.0 |[method]bucket.get
          :examples $ []
          :schema $ quote $ Fn Bucket String (-> (Option String))

        'bucket-set $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-import bucket-set (b key val) |demo:cloud/store@0.1.0 |[method]bucket.set
          :examples $ []
          :schema $ quote $ Fn Bucket String String (-> Unit)

        'publish-msg $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-import publish-msg (msg) |demo:cloud/messaging-consumer@0.1.0 |publish
          :examples $ []
          :schema $ quote $ Fn BrokerMessage (-> (Result Unit String))

        'handle-message $ %{} 'CodeEntry (:doc "|Exported on demo:cloud/messaging-handler@0.1.0#handle-message")
          :code $ quote $ defwasm-export handle-message (msg)
            let
                subj (:subject msg)
                reply-opt (:reply-to msg)
                body (:body msg)
              match reply-opt
                (:some target)
                  publish-msg $ BrokerMessage :subject target :reply-to (Option :none) :body body
                (:none)
                  if (= subj |fail)
                    Result :err |empty-reply-to
                    Result :ok &unit
          :examples $ []
          :ffi $ {}
            :wasm $ {}
              :interface |demo:cloud/messaging-handler@0.1.0
              :symbol |handle-message
          :schema $ quote $ Fn BrokerMessage (-> (Result Unit String))

        'handle-admin $ %{} 'CodeEntry (:doc "|Exported on demo:cloud/admin-handler@0.1.0#handle")
          :code $ quote $ defwasm-export handle-admin (s)
            let
                lbl (:label s)
              if (= lbl |deny)
                Result :err |access-denied
                let
                    next-perms $ assert-type (bit-or (:perms s) 4) UInt8
                    next-tags $ append (:tags s) |audited
                  Result :ok $ Summary :label (str |ok: lbl) :perms next-perms :tags next-tags :marker (:marker s) :event (:event s)
          :examples $ []
          :ffi $ {}
            :wasm $ {}
              :interface |demo:cloud/admin-handler@0.1.0
              :symbol |handle
          :schema $ quote $ Fn Summary (-> (Result Summary String))

        'sum-wide $ %{} 'CodeEntry (:doc "|18 flat params spilling to Canonical ABI param_ptr on a named interface")
          :code $ quote $ defwasm-export sum-wide (a0 a1 a2 a3 a4 a5 a6 a7 a8 a9 a10 a11 a12 a13 a14 prefix items)
            let
                base (+ a0 a1 a2 a3 a4 a5 a6 a7 a8 a9 a10 a11 a12 a13 a14)
                extra (foldl items 0 (fn (acc x) (+ acc x)))
              str prefix |= (+ base extra)
          :examples $ []
          :ffi $ {}
            :wasm $ {}
              :interface |demo:cloud/admin-handler@0.1.0
              :symbol |sum-wide
          :schema $ quote $ Fn UInt32 UInt32 UInt32 UInt32 UInt32 UInt32 UInt32 UInt32 UInt32 UInt32 UInt32 UInt32 UInt32 UInt32 UInt32 String (List UInt32) (-> String)

        'inspect-bucket $ %{} 'CodeEntry (:doc "|Named interface export borrowing a WIT resource")
          :code $ quote $ defwasm-export inspect-bucket (b key)
            bucket-get b key
          :examples $ []
          :ffi $ {}
            :wasm $ {}
              :interface |demo:cloud/admin-handler@0.1.0
              :symbol |inspect-bucket
          :schema $ quote $ Fn Bucket String (-> (Option String))

        'consume-bucket $ %{} 'CodeEntry (:doc "|Named interface export taking ownership of a WIT resource")
          :code $ quote $ defwasm-export consume-bucket (b key)
            let
                val (bucket-get b key)
              do
                bucket-set b |consumed |yes
                , val
          :examples $ []
          :ffi $ {}
            :wasm $ {}
              :interface |demo:cloud/admin-handler@0.1.0
              :symbol |consume-bucket
              :own-params $ [] 0
          :schema $ quote $ Fn Bucket String (-> (Option String))

        'handle-alt $ %{} 'CodeEntry (:doc "|Exported on demo:cloud/alt-handler@0.1.0#handle (same symbol name as admin-handler)")
          :code $ quote $ defwasm-export handle-alt (payload)
            str |alt: payload
          :examples $ []
          :ffi $ {}
            :wasm $ {}
              :interface |demo:cloud/alt-handler@0.1.0
              :symbol |handle
          :schema $ quote $ Fn String (-> String)

        'ping $ %{} 'CodeEntry (:doc "|World-level bare export alongside named interface exports")
          :code $ quote $ defwasm-export ping () |pong
          :examples $ []
          :schema $ quote $ Fn (-> String)

        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)

        'reload! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.main
"#
}

#[test]
fn wasm_component_named_interface_export_full_abi_and_wasmtime_roundtrip() {
  let tmp = TempDir::new().expect("tempdir");
  let snapshot_path = tmp.path().join("calcit.cirru");
  let wit_dir = tmp.path().join("wit");
  write_file(&snapshot_path, cloud_service_snapshot());
  write_file(&wit_dir.join("cloud.wit"), CLOUD_WIT_SOURCE);

  let snapshot_str = snapshot_path.to_str().expect("utf8 snapshot path");

  // 1. Verify Component Interface IR exports all named interfaces + bare export cleanly.
  let ir_out = calcit_cmd(&[snapshot_str, "ffi", "export", "--boundary", "component", "--format", "json"]);
  assert_success(&ir_out, "calcit ffi export --boundary component");
  let ir_json: serde_json::Value = serde_json::from_slice(&ir_out.stdout).expect("parse component IR JSON");
  assert_eq!(ir_json["data"]["summary"]["diagnostics"], 0, "unexpected IR diagnostics: {ir_json}");
  assert_eq!(
    ir_json["data"]["summary"]["supported"], 10,
    "expected 3 imports + 7 exports: {ir_json}"
  );

  // 2. Compile Component core WASM module using `--output` single-file flag.
  let core_wasm = tmp.path().join("build/cloud-core.wasm");
  let core_str = core_wasm.to_str().expect("utf8 core path");
  let compile_out = calcit_cmd(&[snapshot_str, "wasm", "--boundary", "component", "--output", core_str]);
  assert_success(&compile_out, "calcit wasm --boundary component --output");
  assert!(core_wasm.is_file(), "expected core module at {}", core_wasm.display());

  // 3. Embed WIT, wrap Component, validate, and inspect exported interfaces with wasm-tools.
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
      "cloud-service",
      core_str,
      "-o",
      embedded_wasm.to_str().expect("embedded wasm"),
    ])
    .output()
    .expect("run wasm-tools component embed");
  assert_success(&embed_out, "wasm-tools component embed");

  let component_wasm = tmp.path().join("cloud-service.component.wasm");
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

  let wit_inspect = Command::new(&wasm_tools)
    .args(["component", "wit", component_wasm.to_str().expect("component wasm")])
    .output()
    .expect("run wasm-tools component wit");
  assert_success(&wit_inspect, "wasm-tools component wit");
  let wit_text = String::from_utf8_lossy(&wit_inspect.stdout);
  for expected in [
    "export demo:cloud/messaging-handler@0.1.0;",
    "export demo:cloud/admin-handler@0.1.0;",
    "export demo:cloud/alt-handler@0.1.0;",
    "export ping: func() -> string;",
  ] {
    assert!(wit_text.contains(expected), "missing `{expected}` in component WIT:\n{wit_text}");
  }

  // 4. Instantiate in Wasmtime and execute every named interface export live!
  let mut config = Config::new();
  config.wasm_component_model(true);
  let engine = Engine::new(&config).expect("wasmtime engine");
  let component = Component::from_file(&engine, &component_wasm).expect("load component");
  let mut linker: Linker<CloudHostState> = Linker::new(&engine);
  CloudService::add_to_linker::<_, HasSelf<_>>(&mut linker, |state| state).expect("link cloud-service");

  let mut store = Store::new(&engine, CloudHostState::default());
  let bindings = CloudService::instantiate(&mut store, &component, &linker).expect("instantiate cloud-service");

  // 4a. World-level bare export alongside named interface exports.
  assert_eq!(bindings.call_ping(&mut store).expect("call ping"), "pong");

  // 4b. `demo:cloud/messaging-handler@0.1.0#handle-message` (record + Option + Buffer + Result + host publish import).
  let msg_handler = bindings.demo_cloud_messaging_handler();
  let ok_reply = msg_handler
    .call_handle_message(
      &mut store,
      &demo::cloud::messaging_consumer::BrokerMessage {
        subject: "orders.created".to_owned(),
        reply_to: Some("orders.ack".to_owned()),
        body: vec![0, 1, 2, 255, b'A'],
      },
    )
    .expect("handle-message with reply-to");
  assert_eq!(ok_reply, Ok(()));
  assert_eq!(store.data().published.len(), 1);
  assert_eq!(store.data().published[0].subject, "orders.ack");
  assert_eq!(store.data().published[0].reply_to, None);
  assert_eq!(store.data().published[0].body, vec![0, 1, 2, 255, b'A']);

  let broker_err = msg_handler
    .call_handle_message(
      &mut store,
      &demo::cloud::messaging_consumer::BrokerMessage {
        subject: "orders.created".to_owned(),
        reply_to: Some("reject.me".to_owned()),
        body: b"payload".to_vec(),
      },
    )
    .expect("handle-message broker error");
  assert_eq!(broker_err, Err("broker rejected subject".to_owned()));

  let local_err = msg_handler
    .call_handle_message(
      &mut store,
      &demo::cloud::messaging_consumer::BrokerMessage {
        subject: "fail".to_owned(),
        reply_to: None,
        body: vec![],
      },
    )
    .expect("handle-message local err");
  assert_eq!(local_err, Err("empty-reply-to".to_owned()));

  // 4c. `demo:cloud/admin-handler@0.1.0#handle` (record + flags + list<string> + char + variant + tuple + Result).
  use exports::demo::cloud::admin_handler::{AccessFlags, AuditEvent, Summary};
  let admin = bindings.demo_cloud_admin_handler();
  let input_summary = Summary {
    label: "deploy".to_owned(),
    perms: AccessFlags::READ | AccessFlags::WRITE,
    tags: vec!["prod".to_owned(), "eu".to_owned()],
    marker: '🚀',
    event: AuditEvent::Metric((42, 3.5)),
  };
  let admin_res = admin.call_handle(&mut store, &input_summary).expect("admin handle ok");
  let out_summary = admin_res.expect("expected Ok(Summary)");
  assert_eq!(out_summary.label, "ok:deploy");
  assert_eq!(out_summary.perms, AccessFlags::READ | AccessFlags::WRITE | AccessFlags::ADMIN);
  assert_eq!(out_summary.tags, vec!["prod".to_owned(), "eu".to_owned(), "audited".to_owned()]);
  assert_eq!(out_summary.marker, '🚀');
  match out_summary.event {
    AuditEvent::Metric((count, val)) => {
      assert_eq!(count, 42);
      assert!((val - 3.5).abs() < 1e-12);
    }
    other => panic!("unexpected AuditEvent variant: {other:?}"),
  }

  let denied_summary = Summary {
    label: "deny".to_owned(),
    perms: AccessFlags::READ,
    tags: vec![],
    marker: '!',
    event: AuditEvent::Note("blocked".to_owned()),
  };
  let denied_err = admin
    .call_handle(&mut store, &denied_summary)
    .expect("admin handle err")
    .expect_err("expected Err(access-denied)");
  assert_eq!(denied_err, "access-denied");

  // 4d. `demo:cloud/alt-handler@0.1.0#handle` (identical WIT symbol name `handle` on sibling interface).
  let alt = bindings.demo_cloud_alt_handler();
  assert_eq!(alt.call_handle(&mut store, "hello").expect("alt handle"), "alt:hello");

  // 4e. >16 flat params (`param_ptr` spill) on a named interface export!
  let wide_res = admin
    .call_sum_wide(
      &mut store,
      1,
      2,
      3,
      4,
      5,
      6,
      7,
      8,
      9,
      10,
      11,
      12,
      13,
      14,
      15,
      "total",
      &[100, 200, 300],
    )
    .expect("admin sum-wide");
  assert_eq!(wide_res, "total=720");

  // 4f. `borrow<bucket>` and `own<bucket>` resources on named interface exports!
  let host_bucket = store.data_mut().alloc_bucket(vec![("env", "staging")]);
  let host_rep = host_bucket.rep();
  let borrowed_val = admin
    .call_inspect_bucket(&mut store, Resource::new_borrow(host_rep), "env")
    .expect("inspect-bucket");
  assert_eq!(borrowed_val.as_deref(), Some("staging"));
  assert_eq!(store.data().live_buckets(), 1, "borrow<bucket> must not drop host-owned bucket");

  let consumed_val = admin.call_consume_bucket(&mut store, host_bucket, "env").expect("consume-bucket");
  assert_eq!(consumed_val.as_deref(), Some("staging"));
  assert_eq!(
    store.data().live_buckets(),
    0,
    "own<bucket> must be dropped deterministically by Perceus"
  );
  assert_eq!(store.data().created, 1);
  assert_eq!(store.data().dropped, 1);
}

#[test]
fn wasm_component_named_interface_export_rejects_collision_and_invalid_metadata() {
  let tmp = TempDir::new().expect("tempdir");

  // 1. Two `defwasm-export` defs targeting the same `<interface>#<symbol>` must fail with E_COMPONENT_IR_CONTRACT.
  let collision_snapshot = r#"{} (:package |demo-collision)
  :entries $ {}
    :default $ {}
      :description |
      :feature-policy $ {}
      :init-fn 'app.main/main!
      :mode :native
      :modules $ []
      :reload-fn 'app.main/reload!
      :type-slots $ {}
  :files $ {}
    'app.main $ %{} 'FileEntry
      :defs $ {}
        'first-handler $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export first-handler (x) (str |a: x)
          :examples $ []
          :ffi $ {} (:wasm $ {} (:interface |demo:messaging/handler@0.1.0) (:symbol |handle))
          :schema $ quote $ Fn String (-> String)
        'second-handler $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export second-handler (x) (str |b: x)
          :examples $ []
          :ffi $ {} (:wasm $ {} (:interface |demo:messaging/handler@0.1.0) (:symbol |handle))
          :schema $ quote $ Fn String (-> String)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'reload! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.main
"#;
  let col_path = tmp.path().join("collision.cirru");
  write_file(&col_path, collision_snapshot);
  let col_out = calcit_cmd(&[col_path.to_str().expect("utf8"), "wasm", "--boundary", "component", "--check-only"]);
  assert!(!col_out.status.success(), "duplicate named interface export must fail");
  let col_stderr = String::from_utf8_lossy(&col_out.stderr);
  assert!(
    col_stderr.contains("E_COMPONENT_IR_CONTRACT") && col_stderr.contains("demo:messaging/handler@0.1.0#handle"),
    "expected E_COMPONENT_IR_CONTRACT for demo:messaging/handler@0.1.0#handle, got:\n{col_stderr}"
  );

  // 2. Reserved Component ABI symbol (`cabi_realloc`) must fail with E_COMPONENT_IR_CONTRACT.
  let reserved_snapshot = r#"{} (:package |demo-reserved)
  :entries $ {}
    :default $ {}
      :description |
      :feature-policy $ {}
      :init-fn 'app.main/main!
      :mode :native
      :modules $ []
      :reload-fn 'app.main/reload!
      :type-slots $ {}
  :files $ {}
    'app.main $ %{} 'FileEntry
      :defs $ {}
        'bad-realloc $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export bad-realloc () 1
          :examples $ []
          :ffi $ {} (:wasm $ {} (:symbol |cabi_realloc))
          :schema $ quote $ Fn (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'reload! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.main
"#;
  let res_path = tmp.path().join("reserved.cirru");
  write_file(&res_path, reserved_snapshot);
  let res_out = calcit_cmd(&[res_path.to_str().expect("utf8"), "wasm", "--boundary", "component", "--check-only"]);
  assert!(!res_out.status.success(), "reserved export symbol must fail");
  let res_stderr = String::from_utf8_lossy(&res_out.stderr);
  assert!(
    res_stderr.contains("E_COMPONENT_IR_CONTRACT") && res_stderr.contains("cabi_realloc"),
    "expected E_COMPONENT_IR_CONTRACT for cabi_realloc, got:\n{res_stderr}"
  );

  // 3. Invalid `:interface` format must be rejected.
  let bad_iface_snapshot = r#"{} (:package |demo-bad-iface)
  :entries $ {}
    :default $ {}
      :description |
      :feature-policy $ {}
      :init-fn 'app.main/main!
      :mode :native
      :modules $ []
      :reload-fn 'app.main/reload!
      :type-slots $ {}
  :files $ {}
    'app.main $ %{} 'FileEntry
      :defs $ {}
        'bad-iface $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export bad-iface () 1
          :examples $ []
          :ffi $ {} (:wasm $ {} (:interface |not-a-valid-interface))
          :schema $ quote $ Fn (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'reload! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.main
"#;
  let bad_path = tmp.path().join("bad-iface.cirru");
  write_file(&bad_path, bad_iface_snapshot);
  let bad_out = calcit_cmd(&[bad_path.to_str().expect("utf8"), "wasm", "--boundary", "component", "--check-only"]);
  assert!(!bad_out.status.success(), "invalid WIT interface string must fail");
  let bad_stderr = String::from_utf8_lossy(&bad_out.stderr);
  assert!(
    bad_stderr.contains("invalid WIT interface"),
    "expected invalid WIT interface error, got:\n{bad_stderr}"
  );
}

#[test]
fn wasm_component_named_interface_wasmcloud_messaging_and_wadm_smoke() {
  let tmp = TempDir::new().expect("tempdir");

  let messaging_wit = r#"package wasmcloud:messaging@0.2.0;

interface types {
  record broker-message {
    subject: string,
    reply-to: option<string>,
    body: list<u8>,
  }
}

interface handler {
  use types.{broker-message};

  handle-message: func(msg: broker-message) -> result<_, string>;
}

world messaging-component {
  export handler;
}
"#;

  let snapshot = r#"{} (:package |wasmcloud-messaging-smoke)
  :entries $ {}
    :default $ {}
      :description "|Stateless wasmCloud messaging handler component"
      :feature-policy $ {}
        :global-state :error
        :dynamic :error
      :init-fn 'app.main/main!
      :mode :native
      :modules $ []
      :reload-fn 'app.main/reload!
      :type-slots $ {}
  :files $ {}
    'app.main $ %{} 'FileEntry
      :defs $ {}
        'BrokerMessage $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct BrokerMessage (:subject String) (:reply-to (Option String)) (:body Buffer)
          :examples $ []
          :schema $ quote StructDef
        'handle-message $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export handle-message (msg)
            if (= (:subject msg) |)
              Result :err |empty-subject
              Result :ok &unit
          :examples $ []
          :ffi $ {}
            :wasm $ {}
              :interface |wasmcloud:messaging/handler@0.2.0
              :symbol |handle-message
          :schema $ quote $ Fn BrokerMessage (-> (Result Unit String))
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'reload! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.main
"#;

  let wadm_yaml = r#"apiVersion: core.oam.dev/v1beta1
kind: Application
metadata:
  name: calcit-wasmcloud-messaging
  annotations:
    version: v0.1.0
    description: "Stateless Calcit wasmCloud messaging handler component"
spec:
  components:
    - name: messaging-handler
      type: component
      properties:
        image: file://./build/component.wasm
      traits:
        - type: spreadscaler
          properties:
            instances: 1

    - name: nats
      type: capability
      properties:
        image: ghcr.io/wasmcloud/messaging-nats:0.23.1
      traits:
        - type: link
          properties:
            target: messaging-handler
            namespace: wasmcloud
            package: messaging
            interfaces: [handler]
            source:
              config:
                - name: default-nats
                  properties:
                    subscriptions: "orders.*"
"#;

  let snapshot_path = tmp.path().join("calcit.cirru");
  let wit_dir = tmp.path().join("wit");
  let wadm_path = tmp.path().join("wadm.yaml");
  write_file(&snapshot_path, snapshot);
  write_file(&wit_dir.join("messaging.wit"), messaging_wit);
  write_file(&wadm_path, wadm_yaml);

  let core_wasm = tmp.path().join("build/core.wasm");
  let compile_out = calcit_cmd(&[
    snapshot_path.to_str().expect("utf8"),
    "wasm",
    "--boundary",
    "component",
    "--output",
    core_wasm.to_str().expect("utf8"),
  ]);
  assert_success(&compile_out, "compile wasmcloud:messaging/handler core");

  if let Some(wasm_tools) = find_wasm_tools_cli() {
    let embedded = tmp.path().join("build/embedded.wasm");
    let component = tmp.path().join("build/component.wasm");
    let embed_out = Command::new(&wasm_tools)
      .args([
        "component",
        "embed",
        wit_dir.to_str().expect("wit dir"),
        "--world",
        "messaging-component",
        core_wasm.to_str().expect("core wasm"),
        "-o",
        embedded.to_str().expect("embedded"),
      ])
      .output()
      .expect("wasm-tools component embed");
    assert_success(&embed_out, "wasm-tools component embed messaging");

    let new_out = Command::new(&wasm_tools)
      .args([
        "component",
        "new",
        embedded.to_str().expect("embedded"),
        "-o",
        component.to_str().expect("component"),
      ])
      .output()
      .expect("wasm-tools component new");
    assert_success(&new_out, "wasm-tools component new messaging");

    let validate_out = Command::new(&wasm_tools)
      .args(["validate", "--features", "all", component.to_str().expect("component")])
      .output()
      .expect("wasm-tools validate");
    assert_success(&validate_out, "wasm-tools validate messaging");

    let wit_out = Command::new(&wasm_tools)
      .args(["component", "wit", component.to_str().expect("component")])
      .output()
      .expect("wasm-tools component wit");
    assert_success(&wit_out, "wasm-tools component wit messaging");
    let wit_text = String::from_utf8_lossy(&wit_out.stdout);
    assert!(
      wit_text.contains("export wasmcloud:messaging/handler@0.2.0;"),
      "expected wasmcloud:messaging/handler@0.2.0 export in component WIT:\n{wit_text}"
    );
  }

  if let Some(wash) = find_wash_cli() {
    let wadm_out = Command::new(&wash)
      .args(["app", "validate", wadm_path.to_str().expect("wadm path")])
      .output()
      .expect("wash app validate");
    assert_success(&wadm_out, "wash app validate wadm.yaml");
  }
}
