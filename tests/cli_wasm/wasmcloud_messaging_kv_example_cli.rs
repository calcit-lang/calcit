use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::{Arc, Mutex};

use tempfile::TempDir;
use wasmtime::component::{Component, HasSelf, Linker, Resource};
use wasmtime::{Config, Engine, Store};

pub struct BucketRep;

wasmtime::component::bindgen!({
  path: "examples/wasmcloud-messaging-kv/wit",
  world: "messaging-kv",
  with: {
    "wasi:keyvalue/store@0.2.0-draft.bucket": BucketRep,
  },
});

type KvBacking = Arc<Mutex<HashMap<String, Vec<u8>>>>;

struct BucketHandleData {
  backing: KvBacking,
}

#[derive(Default)]
struct MessagingKvHostState {
  next_id: u32,
  buckets: HashMap<u32, BucketHandleData>,
  stores: HashMap<String, KvBacking>,
  created: usize,
  dropped: usize,
  deny_open: bool,
  published: Vec<wasmcloud::messaging::types::BrokerMessage>,
}

impl MessagingKvHostState {
  fn store_for(&mut self, identifier: &str) -> KvBacking {
    self
      .stores
      .entry(identifier.to_owned())
      .or_insert_with(|| Arc::new(Mutex::new(HashMap::new())))
      .clone()
  }

  fn alloc_bucket(&mut self, identifier: &str) -> Resource<BucketRep> {
    let backing = self.store_for(identifier);
    self.next_id += 1;
    let id = self.next_id;
    self.buckets.insert(id, BucketHandleData { backing });
    self.created += 1;
    Resource::new_own(id)
  }

  fn live_buckets(&self) -> usize {
    self.buckets.len()
  }
}

impl wasi::keyvalue::store::Host for MessagingKvHostState {
  fn open(&mut self, identifier: String) -> Result<Resource<BucketRep>, wasi::keyvalue::store::Error> {
    if self.deny_open {
      return Err(wasi::keyvalue::store::Error::AccessDenied);
    }
    if identifier.is_empty() {
      return Err(wasi::keyvalue::store::Error::NoSuchStore);
    }
    Ok(self.alloc_bucket(&identifier))
  }
}

impl wasi::keyvalue::store::HostBucket for MessagingKvHostState {
  fn get(&mut self, self_: Resource<BucketRep>, key: String) -> Result<Option<Vec<u8>>, wasi::keyvalue::store::Error> {
    let backing = &self.buckets.get(&self_.rep()).expect("live bucket for get").backing;
    Ok(backing.lock().expect("lock store").get(&key).cloned())
  }

  fn set(&mut self, self_: Resource<BucketRep>, key: String, value: Vec<u8>) -> Result<(), wasi::keyvalue::store::Error> {
    let backing = &self.buckets.get(&self_.rep()).expect("live bucket for set").backing;
    backing.lock().expect("lock store").insert(key, value);
    Ok(())
  }

  fn delete(&mut self, self_: Resource<BucketRep>, key: String) -> Result<(), wasi::keyvalue::store::Error> {
    let backing = &self.buckets.get(&self_.rep()).expect("live bucket for delete").backing;
    backing.lock().expect("lock store").remove(&key);
    Ok(())
  }

  fn exists(&mut self, self_: Resource<BucketRep>, key: String) -> Result<bool, wasi::keyvalue::store::Error> {
    let backing = &self.buckets.get(&self_.rep()).expect("live bucket for exists").backing;
    Ok(backing.lock().expect("lock store").contains_key(&key))
  }

  fn drop(&mut self, rep: Resource<BucketRep>) -> wasmtime::Result<()> {
    let removed = self.buckets.remove(&rep.rep());
    assert!(removed.is_some(), "double-drop or unknown bucket handle {}", rep.rep());
    self.dropped += 1;
    Ok(())
  }
}

impl wasmcloud::messaging::types::Host for MessagingKvHostState {}

impl wasmcloud::messaging::consumer::Host for MessagingKvHostState {
  fn publish(&mut self, msg: wasmcloud::messaging::types::BrokerMessage) -> Result<(), String> {
    if msg.subject == "reject.reply" {
      return Err("broker rejected reply".to_owned());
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

fn assert_success(out: &Output, label: &str) {
  assert!(
    out.status.success(),
    "{label} failed (status={:?})\nstdout:\n{}\nstderr:\n{}",
    out.status.code(),
    String::from_utf8_lossy(&out.stdout),
    String::from_utf8_lossy(&out.stderr)
  );
}

fn run_wasmtime_messaging_kv_suite(component_wasm: &Path) {
  let mut config = Config::new();
  config.wasm_component_model(true);
  let engine = Engine::new(&config).expect("wasmtime engine");
  let component = Component::from_file(&engine, component_wasm).expect("load component");
  let comp_ty = component.component_type();
  let imports: Vec<&str> = comp_ty.imports(&engine).map(|(n, _)| n).collect();
  let exports: Vec<&str> = comp_ty.exports(&engine).map(|(n, _)| n).collect();
  for expected_import in ["wasi:keyvalue/store@0.2.0-draft", "wasmcloud:messaging/consumer@0.2.0"] {
    assert!(
      imports.contains(&expected_import),
      "missing expected component import `{expected_import}` in {imports:?}"
    );
  }
  for expected_export in ["wasmcloud:messaging/handler@0.2.0", "calcit:wasmcloud-messaging-kv/inspector@0.1.0"] {
    assert!(
      exports.contains(&expected_export),
      "missing expected component export `{expected_export}` in {exports:?}"
    );
  }

  let mut linker: Linker<MessagingKvHostState> = Linker::new(&engine);
  MessagingKv::add_to_linker::<_, HasSelf<_>>(&mut linker, |state| state).expect("link messaging-kv");

  let mut store = Store::new(&engine, MessagingKvHostState::default());
  let bindings = MessagingKv::instantiate(&mut store, &component, &linker).expect("instantiate messaging-kv");

  let msg_handler = bindings.wasmcloud_messaging_handler();
  let binary_payload = vec![0, 1, 2, 255, b'A'];

  // `kv.set.user:1` stores binary bytes, replies on `reply-to`, and drops the opened bucket.
  let set_res = msg_handler
    .call_handle_message(
      &mut store,
      &wasmcloud::messaging::types::BrokerMessage {
        subject: "kv.set.user:1".to_owned(),
        reply_to: Some("ack.set".to_owned()),
        body: binary_payload.clone(),
      },
    )
    .expect("call handle-message kv.set");
  assert_eq!(set_res, Ok(()));
  assert_eq!(store.data().live_buckets(), 0, "opened bucket must be dropped after kv.set");
  assert_eq!(store.data().created, 1);
  assert_eq!(store.data().dropped, 1);
  assert_eq!(store.data().published.len(), 1);
  assert_eq!(store.data().published[0].subject, "ack.set");
  assert_eq!(store.data().published[0].body, binary_payload);

  // `kv.get.user:1` reads back exact binary bytes and replies on `reply-to`.
  let get_res = msg_handler
    .call_handle_message(
      &mut store,
      &wasmcloud::messaging::types::BrokerMessage {
        subject: "kv.get.user:1".to_owned(),
        reply_to: Some("ack.get".to_owned()),
        body: vec![],
      },
    )
    .expect("call handle-message kv.get");
  assert_eq!(get_res, Ok(()));
  assert_eq!(store.data().live_buckets(), 0);
  assert_eq!(store.data().created, 2);
  assert_eq!(store.data().dropped, 2);
  assert_eq!(store.data().published.len(), 2);
  assert_eq!(store.data().published[1].subject, "ack.get");
  assert_eq!(store.data().published[1].body, binary_payload);

  // `kv.exists.user:1` replies "true".
  let exists_res = msg_handler
    .call_handle_message(
      &mut store,
      &wasmcloud::messaging::types::BrokerMessage {
        subject: "kv.exists.user:1".to_owned(),
        reply_to: Some("ack.exists".to_owned()),
        body: vec![],
      },
    )
    .expect("call handle-message kv.exists");
  assert_eq!(exists_res, Ok(()));
  assert_eq!(store.data().live_buckets(), 0);
  assert_eq!(store.data().published[2].subject, "ack.exists");
  assert_eq!(store.data().published[2].body, b"true");

  // `kv.delete.user:1` deletes key and replies "deleted".
  let del_res = msg_handler
    .call_handle_message(
      &mut store,
      &wasmcloud::messaging::types::BrokerMessage {
        subject: "kv.delete.user:1".to_owned(),
        reply_to: Some("ack.delete".to_owned()),
        body: vec![],
      },
    )
    .expect("call handle-message kv.delete");
  assert_eq!(del_res, Ok(()));
  assert_eq!(store.data().live_buckets(), 0);
  assert_eq!(store.data().published[3].subject, "ack.delete");
  assert_eq!(store.data().published[3].body, b"deleted");

  // `kv.get.user:1` after delete returns Err("key-not-found:user:1") and still drops bucket.
  let missing_res = msg_handler
    .call_handle_message(
      &mut store,
      &wasmcloud::messaging::types::BrokerMessage {
        subject: "kv.get.user:1".to_owned(),
        reply_to: Some("ack.missing".to_owned()),
        body: vec![],
      },
    )
    .expect("call handle-message kv.get missing");
  assert_eq!(missing_res, Err("key-not-found:user:1".to_owned()));
  assert_eq!(store.data().live_buckets(), 0);

  // `kv.exists.user:1` after delete replies "false".
  let exists_after = msg_handler
    .call_handle_message(
      &mut store,
      &wasmcloud::messaging::types::BrokerMessage {
        subject: "kv.exists.user:1".to_owned(),
        reply_to: Some("ack.exists.after".to_owned()),
        body: vec![],
      },
    )
    .expect("call handle-message kv.exists after delete");
  assert_eq!(exists_after, Ok(()));
  assert_eq!(store.data().live_buckets(), 0);
  assert_eq!(store.data().published[4].subject, "ack.exists.after");
  assert_eq!(store.data().published[4].body, b"false");

  // Unsupported subject returns Err without opening a bucket.
  let created_before = store.data().created;
  let bad_subj = msg_handler
    .call_handle_message(
      &mut store,
      &wasmcloud::messaging::types::BrokerMessage {
        subject: "orders.created".to_owned(),
        reply_to: None,
        body: vec![],
      },
    )
    .expect("call handle-message unsupported subject");
  assert_eq!(bad_subj, Err("unsupported-subject:orders.created".to_owned()));
  assert_eq!(store.data().created, created_before);

  // Host `open` error propagates cleanly as formatted KvError string.
  store.data_mut().deny_open = true;
  let denied = msg_handler
    .call_handle_message(
      &mut store,
      &wasmcloud::messaging::types::BrokerMessage {
        subject: "kv.get.user:1".to_owned(),
        reply_to: None,
        body: vec![],
      },
    )
    .expect("call handle-message denied open");
  assert_eq!(denied, Err("kv:access-denied".to_owned()));
  assert_eq!(store.data().live_buckets(), 0);
  store.data_mut().deny_open = false;

  // `inspector#peek-entry` borrows host bucket (`borrow<bucket>`) without dropping it.
  let inspector = bindings.calcit_wasmcloud_messaging_kv_inspector();
  let host_bucket = store.data_mut().alloc_bucket("audit");
  let host_rep = host_bucket.rep();
  store
    .data_mut()
    .store_for("audit")
    .lock()
    .expect("lock audit store")
    .insert("version".to_owned(), b"0.64.0".to_vec());

  let peeked = inspector
    .call_peek_entry(&mut store, Resource::new_borrow(host_rep), "version")
    .expect("call inspector.peek-entry")
    .expect("peek-entry ok");
  assert_eq!(peeked.as_deref(), Some(b"0.64.0".as_slice()));
  assert_eq!(
    store.data().live_buckets(),
    1,
    "borrow<bucket> export must NOT drop host-owned bucket"
  );

  // `inspector#stamp-and-drop` takes ownership (`own<bucket>`), writes key, and Perceus drops it!
  let stamped = inspector
    .call_stamp_and_drop(&mut store, host_bucket, "stamped", b"by-calcit")
    .expect("call inspector.stamp-and-drop");
  stamped.expect("stamp-and-drop ok");
  assert_eq!(
    store.data().live_buckets(),
    0,
    "own<bucket> export must be dropped deterministically by Perceus"
  );
  assert_eq!(store.data().created, store.data().dropped);

  let persisted = store
    .data_mut()
    .store_for("audit")
    .lock()
    .expect("lock audit store")
    .get("stamped")
    .cloned();
  assert_eq!(persisted.as_deref(), Some(b"by-calcit".as_slice()));
}

#[test]
fn wasmcloud_messaging_kv_example_end_to_end() {
  let example_dir = Path::new("examples/wasmcloud-messaging-kv");
  let snapshot_path = example_dir.join("calcit.cirru");
  let wit_dir = example_dir.join("wit");
  let legacy_wadm_path = example_dir.join("wadm.yaml");
  let k8s_workload_path = example_dir.join("k8s/workload.yaml");
  let wasmcloud_toml_path = example_dir.join("wasmcloud.toml");

  assert!(snapshot_path.is_file(), "missing {}", snapshot_path.display());
  assert!(wit_dir.is_dir(), "missing {}", wit_dir.display());
  assert!(
    !legacy_wadm_path.exists(),
    "legacy {} should be removed in favor of wasmCloud v2 Kubernetes manifest",
    legacy_wadm_path.display()
  );
  assert!(k8s_workload_path.is_file(), "missing {}", k8s_workload_path.display());
  assert!(wasmcloud_toml_path.is_file(), "missing {}", wasmcloud_toml_path.display());

  let snapshot_str = snapshot_path.to_str().expect("utf8 snapshot path");

  // 1. All-defs policy check (:ambient-io :error, :dynamic :error, :global-state :error, :trap :error) + native :unit tests.
  let check_out = calcit_cmd(&[snapshot_str, "--check-only", "--all-defs"]);
  assert_success(&check_out, "examples/wasmcloud-messaging-kv --check-only --all-defs");

  let unit_out = calcit_cmd(&[snapshot_str, "test", "--tag", "unit", "--require-match"]);
  assert_success(&unit_out, "examples/wasmcloud-messaging-kv :unit tests");

  // 2. Verify Component Interface IR exports all named interfaces & resource imports cleanly.
  let ir_out = calcit_cmd(&[snapshot_str, "ffi", "export", "--boundary", "component", "--format", "json"]);
  assert_success(&ir_out, "calcit ffi export --boundary component");
  let ir_json: serde_json::Value = serde_json::from_slice(&ir_out.stdout).expect("parse component IR JSON");
  assert_eq!(ir_json["data"]["summary"]["diagnostics"], 0, "unexpected IR diagnostics: {ir_json}");
  assert_eq!(
    ir_json["data"]["summary"]["supported"], 9,
    "expected 6 imports + 3 exports in wasmcloud-messaging-kv: {ir_json}"
  );

  // 3. Build packaged WASI Component directly via `calcit wasi --world component --output`
  //    (zero external `wasm-tools`, zero handwritten `.wit`) and execute live in Wasmtime!
  let tmp = TempDir::new().expect("tempdir");
  let direct_a = tmp.path().join("direct-a.component.wasm");
  let direct_b = tmp.path().join("direct-b.component.wasm");
  for out_path in [&direct_a, &direct_b] {
    let direct_out = calcit_cmd(&[
      snapshot_str,
      "wasi",
      "--world",
      "component",
      "--output",
      out_path.to_str().expect("utf8 direct component path"),
    ]);
    assert_success(&direct_out, "calcit wasi --world component --output");
    assert!(out_path.is_file(), "expected direct component at {}", out_path.display());
  }
  let direct_bytes_a = std::fs::read(&direct_a).expect("read direct-a.component.wasm");
  let direct_bytes_b = std::fs::read(&direct_b).expect("read direct-b.component.wasm");
  assert_eq!(
    direct_bytes_a, direct_bytes_b,
    "calcit wasi --world component output must be byte-deterministic"
  );
  assert!(
    wasmparser::Parser::is_component(&direct_bytes_a),
    "expected packaged WebAssembly Component from --world component"
  );
  let mut validator = wasmparser::Validator::new_with_features(wasmparser::WasmFeatures::all());
  validator
    .validate_all(&direct_bytes_a)
    .expect("direct --world component output must pass wasmparser validation");
  run_wasmtime_messaging_kv_suite(&direct_a);

  // 4. Also verify core module emission (`wasm --boundary component`) remains valid.
  let core_wasm = tmp.path().join("core.wasm");
  let core_str = core_wasm.to_str().expect("utf8 core path");
  let compile_out = calcit_cmd(&[snapshot_str, "wasm", "--boundary", "component", "--output", core_str]);
  assert_success(&compile_out, "calcit wasm --boundary component --output");
  assert!(core_wasm.is_file(), "expected core module at {}", core_wasm.display());

  let core_bytes = std::fs::read(&core_wasm).expect("read core.wasm");
  let mut core_validator = wasmparser::Validator::new_with_features(wasmparser::WasmFeatures::all());
  core_validator.validate_all(&core_bytes).expect("compiled core.wasm must validate");

  // 5. Check wasmCloud v2 Kubernetes workload manifest & wasmcloud.toml invariants.
  let k8s_text = std::fs::read_to_string(&k8s_workload_path).expect("read k8s/workload.yaml");
  for expected in [
    "apiVersion: runtime.wasmcloud.dev/v1alpha1",
    "kind: WorkloadDeployment",
    "workload-runtime: wasmcloud-v2",
    "namespace: wasmcloud",
    "package: messaging",
    "- handler",
    "- consumer",
    "namespace: wasi",
    "package: keyvalue",
    "- store",
  ] {
    assert!(k8s_text.contains(expected), "k8s/workload.yaml missing `{expected}`");
  }
  assert!(
    !k8s_text.contains("spreadscaler") && !k8s_text.contains("core.oam.dev"),
    "k8s/workload.yaml must not contain legacy wadm/OAM constructs"
  );
  let wasmcloud_toml = std::fs::read_to_string(&wasmcloud_toml_path).expect("read wasmcloud.toml");
  assert!(
    wasmcloud_toml.contains("build_artifact = \"build/component.wasm\""),
    "wasmcloud.toml missing build_artifact"
  );

  let require_live_tools = std::env::var("CALCIT_WASI_REQUIRE_LIVE_TOOLS").ok().as_deref() == Some("1");

  // 6. Optional external `wasm-tools` parity check (both direct Component and manual `wit/` embed).
  let Some(wasm_tools) = find_wasm_tools_cli() else {
    if require_live_tools {
      panic!("CALCIT_WASI_REQUIRE_LIVE_TOOLS=1 requires `wasm-tools` CLI to be available");
    }
    return;
  };

  let direct_wit_out = Command::new(&wasm_tools)
    .args(["component", "wit", direct_a.to_str().expect("direct component path")])
    .output()
    .expect("run wasm-tools component wit on direct component");
  assert_success(&direct_wit_out, "wasm-tools component wit (direct)");
  let direct_wit_text = String::from_utf8_lossy(&direct_wit_out.stdout);
  for expected in [
    "import wasi:keyvalue/store@0.2.0-draft;",
    "import wasmcloud:messaging/consumer@0.2.0;",
    "export wasmcloud:messaging/handler@0.2.0;",
    "export calcit:wasmcloud-messaging-kv/inspector@0.1.0;",
  ] {
    assert!(
      direct_wit_text.contains(expected),
      "missing `{expected}` in direct component WIT:\n{direct_wit_text}"
    );
  }

  let embedded_wasm = tmp.path().join("embedded.wasm");
  let embed_out = Command::new(&wasm_tools)
    .args([
      "component",
      "embed",
      wit_dir.to_str().expect("wit dir"),
      "--world",
      "messaging-kv",
      core_str,
      "-o",
      embedded_wasm.to_str().expect("embedded wasm"),
    ])
    .output()
    .expect("run wasm-tools component embed");
  assert_success(&embed_out, "wasm-tools component embed");

  let component_wasm = tmp.path().join("messaging-kv.component.wasm");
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

  let wit_out = Command::new(&wasm_tools)
    .args(["component", "wit", component_wasm.to_str().expect("component wasm")])
    .output()
    .expect("run wasm-tools component wit");
  assert_success(&wit_out, "wasm-tools component wit");
  let wit_text = String::from_utf8_lossy(&wit_out.stdout);
  for expected in [
    "import wasi:keyvalue/store@0.2.0-draft;",
    "import wasmcloud:messaging/consumer@0.2.0;",
    "export wasmcloud:messaging/handler@0.2.0;",
    "export calcit:wasmcloud-messaging-kv/inspector@0.1.0;",
  ] {
    assert!(wit_text.contains(expected), "missing `{expected}` in component WIT:\n{wit_text}");
  }

  run_wasmtime_messaging_kv_suite(&component_wasm);
}

#[test]
fn wasm_component_trap_policy_blocks_raise_and_unwrap() {
  let make_snapshot = |trap_policy: &str| {
    format!(
      r#"
{{}}
  :package |app
  :entries $ {{}} $ :default
    {{}}
      :init-fn 'app.main/main!
      :reload-fn 'app.main/main!
      :mode :native
      :target :wasm
      :feature-policy $ {{}} (:dynamic :error) (:global-state :error) (:trap {trap_policy})
      :modules $ []
      :type-slots $ {{}}
  :files $ {{}} $ 'app.main
    %{{}} 'FileEntry
      :defs $ {{}}
        'handler-raise $ %{{}} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defwasm-export handler-raise (x)
            if (< x 0) (raise |negative-input) x
          :schema $ quote $ Fn Number (-> Number)
        'helper-unwrap $ %{{}} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn helper-unwrap (opt)
            opt .unwrap
          :schema $ quote $ Fn (Option Number) (-> Number)
        'main! $ %{{}} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn main! () &unit
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{{}} 'NsEntry (:doc |)
        :code $ quote $ ns app.main
"#
    )
  };

  let tmp = TempDir::new().expect("tempdir");

  // 1. `:trap :error` blocks both `--check-only --all-defs` and `wasm --boundary component`.
  let err_snap = tmp.path().join("trap_error.cirru");
  std::fs::write(&err_snap, make_snapshot(":error")).expect("write trap_error.cirru");
  let err_snap_str = err_snap.to_str().expect("utf8 path");

  let check_err = calcit_cmd(&[err_snap_str, "--check-only", "--all-defs"]);
  assert!(!check_err.status.success(), "expected :trap :error to fail --check-only");
  let check_combined = format!(
    "{}\n{}",
    String::from_utf8_lossy(&check_err.stdout),
    String::from_utf8_lossy(&check_err.stderr)
  );
  assert!(
    check_combined.contains("E_STATIC_CORE_BOUNDARY"),
    "expected E_STATIC_CORE_BOUNDARY in output:\n{check_combined}"
  );

  let wasm_out = tmp.path().join("err_core.wasm");
  let wasm_err = calcit_cmd(&[
    err_snap_str,
    "wasm",
    "--boundary",
    "component",
    "--output",
    wasm_out.to_str().expect("utf8 wasm path"),
  ]);
  assert!(!wasm_err.status.success(), "expected :trap :error to block wasm component build");
  let wasm_combined = format!(
    "{}\n{}",
    String::from_utf8_lossy(&wasm_err.stdout),
    String::from_utf8_lossy(&wasm_err.stderr)
  );
  assert!(
    wasm_combined.contains("E_STATIC_CORE_BOUNDARY"),
    "expected E_STATIC_CORE_BOUNDARY from wasm build:\n{wasm_combined}"
  );

  // 2. `:trap :warn` allows both `--check-only --all-defs` and `wasm --boundary component`.
  let warn_snap = tmp.path().join("trap_warn.cirru");
  std::fs::write(&warn_snap, make_snapshot(":warn")).expect("write trap_warn.cirru");
  let warn_snap_str = warn_snap.to_str().expect("utf8 path");

  let check_warn = calcit_cmd(&[warn_snap_str, "--check-only", "--all-defs"]);
  assert_success(&check_warn, ":trap :warn --check-only --all-defs");
  let warn_combined = format!(
    "{}\n{}",
    String::from_utf8_lossy(&check_warn.stdout),
    String::from_utf8_lossy(&check_warn.stderr)
  );
  assert!(
    warn_combined.contains(":trap"),
    "expected :trap warning note under :trap :warn:\n{warn_combined}"
  );

  let warn_wasm_out = tmp.path().join("warn_core.wasm");
  let warn_wasm = calcit_cmd(&[
    warn_snap_str,
    "wasm",
    "--boundary",
    "component",
    "--output",
    warn_wasm_out.to_str().expect("utf8 wasm path"),
  ]);
  assert_success(&warn_wasm, ":trap :warn wasm --boundary component");
  assert!(warn_wasm_out.is_file());
}
