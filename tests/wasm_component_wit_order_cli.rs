#![cfg(feature = "wasm")]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use tempfile::TempDir;
use wasmtime::component::{Component, HasSelf, Linker};
use wasmtime::{Config, Engine, Store};

const WIT_SOURCE: &str = r#"package test:wit-order@0.1.0;

interface host {
  record datetime {
    seconds: u64,
    nanoseconds: u32,
  }

  record event-record {
    when: datetime,
    code: u16,
    label: string,
  }

  variant status {
    zebra(string),
    alpha(u32),
    middle,
  }

  roundtrip-datetime: func(value: datetime) -> datetime;
  roundtrip-event: func(value: event-record) -> event-record;
  roundtrip-status: func(value: status) -> status;
}

world wit-order-world {
  import host;
  use host.{datetime, event-record, status};

  export check-internal: func(sec: u64, nanos: u32, code: u16) -> bool;
  export echo-datetime: func(value: datetime) -> datetime;
  export read-datetime-seconds: func(value: datetime) -> u64;
  export read-datetime-nanoseconds: func(value: datetime) -> u32;
  export echo-event: func(value: event-record) -> event-record;
  export read-event-label: func(value: event-record) -> string;
  export read-event-code: func(value: event-record) -> u16;
  export echo-status: func(value: status) -> status;
  export call-host-datetime: func(value: datetime) -> datetime;
  export call-host-event: func(value: event-record) -> event-record;
  export call-host-status: func(value: status) -> status;
}
"#;

wasmtime::component::bindgen!({
  inline: r#"
    package test:wit-order@0.1.0;

    interface host {
      record datetime {
        seconds: u64,
        nanoseconds: u32,
      }

      record event-record {
        when: datetime,
        code: u16,
        label: string,
      }

      variant status {
        zebra(string),
        alpha(u32),
        middle,
      }

      roundtrip-datetime: func(value: datetime) -> datetime;
      roundtrip-event: func(value: event-record) -> event-record;
      roundtrip-status: func(value: status) -> status;
    }

    world wit-order-world {
      import host;
      use host.{datetime, event-record, status};

      export check-internal: func(sec: u64, nanos: u32, code: u16) -> bool;
      export echo-datetime: func(value: datetime) -> datetime;
      export read-datetime-seconds: func(value: datetime) -> u64;
      export read-datetime-nanoseconds: func(value: datetime) -> u32;
      export echo-event: func(value: event-record) -> event-record;
      export read-event-label: func(value: event-record) -> string;
      export read-event-code: func(value: event-record) -> u16;
      export echo-status: func(value: status) -> status;
      export call-host-datetime: func(value: datetime) -> datetime;
      export call-host-event: func(value: event-record) -> event-record;
      export call-host-status: func(value: status) -> status;
    }
  "#,
  world: "wit-order-world",
});

struct HostState;

impl test::wit_order::host::Host for HostState {
  fn roundtrip_datetime(&mut self, value: test::wit_order::host::Datetime) -> test::wit_order::host::Datetime {
    test::wit_order::host::Datetime {
      seconds: value.seconds + 10,
      nanoseconds: value.nanoseconds + 20,
    }
  }

  fn roundtrip_event(&mut self, value: test::wit_order::host::EventRecord) -> test::wit_order::host::EventRecord {
    test::wit_order::host::EventRecord {
      when: test::wit_order::host::Datetime {
        seconds: value.when.seconds + 1,
        nanoseconds: value.when.nanoseconds + 2,
      },
      code: value.code + 3,
      label: format!("host:{}", value.label),
    }
  }

  fn roundtrip_status(&mut self, value: test::wit_order::host::Status) -> test::wit_order::host::Status {
    match value {
      test::wit_order::host::Status::Zebra(msg) => test::wit_order::host::Status::Alpha(u32::try_from(msg.len()).unwrap_or(0) + 100),
      test::wit_order::host::Status::Alpha(n) => test::wit_order::host::Status::Zebra(format!("alpha:{n}")),
      test::wit_order::host::Status::Middle => test::wit_order::host::Status::Middle,
    }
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

fn write_snapshot(path: &Path) {
  let snapshot = r#"
{}
  :about "|Machine-generated snapshot for WIT declaration order verification."
  :package |wit-order
  :entries $ {}
    :default $ {} (:description "|WIT declaration order component boundary fixture.") (:init-fn 'wit-order.main/main!) (:mode :native) (:reload-fn 'wit-order.main/reload!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'wit-order.main $ %{} 'FileEntry
      :defs $ {}
        'Datetime $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Datetime (:seconds UInt64) (:nanoseconds UInt32)
          :examples $ []
          :schema $ quote StructDef
        'EventRecord $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct EventRecord
            :when wit-order.main/Datetime
            :code UInt16
            :label String
          :examples $ []
          :schema $ quote StructDef
        'Status $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum Status (:zebra String) (:alpha UInt32) (:middle)
          :examples $ []
          :schema $ quote EnumDef
        'check-internal $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export check-internal (sec nanos code)
            let
                dt $ Datetime :seconds sec :nanoseconds nanos
                ev $ EventRecord :when dt :code code :label |init
                st $ Status :zebra |ok
                st-tag $ match st
                  (:zebra msg) msg
                  (:alpha _) |bad
                  (:middle) |bad
              and
                = sec (:seconds dt)
                = nanos (:nanoseconds dt)
                = code (:code ev)
                = |init (:label ev)
                = sec (:seconds (:when ev))
                = nanos (:nanoseconds (:when ev))
                = |ok st-tag
          :examples $ []
          :schema $ quote $ Fn UInt64 UInt32 UInt16 (-> Bool)
          :tests $ [] $ %{} 'TestEntry (:name |native-field-and-variant-access)
            :code $ quote $ match (number->uint64 1700000000123)
              (:ok sec)
                match (number->uint32 987654321)
                  (:ok nanos)
                    match (number->uint16 42)
                      (:ok code)
                        assert= true (check-internal sec nanos code)
                      (:err msg) (raise msg)
                  (:err msg) (raise msg)
              (:err msg) (raise msg)
            :tags $ #{} :unit
        'echo-datetime $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export echo-datetime (dt)
            Datetime :seconds (:seconds dt) :nanoseconds (:nanoseconds dt)
          :examples $ []
          :schema $ quote $ Fn wit-order.main/Datetime (-> wit-order.main/Datetime)
          :tests $ [] $ %{} 'TestEntry (:name |native-datetime-roundtrip)
            :code $ quote $ match (number->uint64 123456789012)
              (:ok sec)
                match (number->uint32 654321)
                  (:ok nanos)
                    let
                        dt $ Datetime :seconds sec :nanoseconds nanos
                        out $ echo-datetime dt
                      assert= sec (:seconds out)
                      assert= nanos (:nanoseconds out)
                  (:err msg) (raise msg)
              (:err msg) (raise msg)
            :tags $ #{} :unit
        'read-datetime-seconds $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export read-datetime-seconds (dt) (:seconds dt)
          :examples $ []
          :schema $ quote $ Fn wit-order.main/Datetime (-> UInt64)
        'read-datetime-nanoseconds $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export read-datetime-nanoseconds (dt) (:nanoseconds dt)
          :examples $ []
          :schema $ quote $ Fn wit-order.main/Datetime (-> UInt32)
        'echo-event $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export echo-event (ev)
            let
                dt $ :when ev
                new-dt $ Datetime :seconds (:seconds dt) :nanoseconds (:nanoseconds dt)
              EventRecord :when new-dt :code (:code ev) :label (:label ev)
          :examples $ []
          :schema $ quote $ Fn wit-order.main/EventRecord (-> wit-order.main/EventRecord)
          :tests $ [] $ %{} 'TestEntry (:name |native-event-roundtrip)
            :code $ quote $ match (number->uint64 999)
              (:ok sec)
                match (number->uint32 888)
                  (:ok nanos)
                    match (number->uint16 77)
                      (:ok code)
                        let
                            dt $ Datetime :seconds sec :nanoseconds nanos
                            ev $ EventRecord :when dt :code code :label |native-ev
                            out $ echo-event ev
                          assert= sec (:seconds (:when out))
                          assert= nanos (:nanoseconds (:when out))
                          assert= code (:code out)
                          assert= |native-ev (:label out)
                      (:err msg) (raise msg)
                  (:err msg) (raise msg)
              (:err msg) (raise msg)
            :tags $ #{} :unit
        'read-event-label $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export read-event-label (ev) (:label ev)
          :examples $ []
          :schema $ quote $ Fn wit-order.main/EventRecord (-> String)
        'read-event-code $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export read-event-code (ev) (:code ev)
          :examples $ []
          :schema $ quote $ Fn wit-order.main/EventRecord (-> UInt16)
        'echo-status $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export echo-status (st)
            match st
              (:zebra msg) (Status :zebra (str |echo: msg))
              (:alpha n) (Status :alpha n)
              (:middle) (Status :middle)
          :examples $ []
          :schema $ quote $ Fn wit-order.main/Status (-> wit-order.main/Status)
          :tests $ [] $ %{} 'TestEntry (:name |native-status-roundtrip)
            :code $ quote $ match (number->uint32 55)
              (:ok num55)
                let
                    a $ echo-status (Status :zebra |hi)
                    b $ echo-status (Status :alpha num55)
                    c $ echo-status (Status :middle)
                    a-val $ match a
                      (:zebra m) m
                      (:alpha _) |bad
                      (:middle) |bad
                    b-val $ match b
                      (:zebra _) num55
                      (:alpha n) n
                      (:middle) num55
                  assert= |echo:hi a-val
                  assert= num55 b-val
                  assert= true $ = c (Status :middle)
              (:err msg) (raise msg)
            :tags $ #{} :unit
        'host-roundtrip-datetime $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-import host-roundtrip-datetime (value) |test:wit-order/host@0.1.0 |roundtrip-datetime
          :examples $ []
          :schema $ quote $ Fn wit-order.main/Datetime (-> wit-order.main/Datetime)
        'host-roundtrip-event $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-import host-roundtrip-event (value) |test:wit-order/host@0.1.0 |roundtrip-event
          :examples $ []
          :schema $ quote $ Fn wit-order.main/EventRecord (-> wit-order.main/EventRecord)
        'host-roundtrip-status $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-import host-roundtrip-status (value) |test:wit-order/host@0.1.0 |roundtrip-status
          :examples $ []
          :schema $ quote $ Fn wit-order.main/Status (-> wit-order.main/Status)
        'call-host-datetime $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export call-host-datetime (dt) (host-roundtrip-datetime dt)
          :examples $ []
          :schema $ quote $ Fn wit-order.main/Datetime (-> wit-order.main/Datetime)
        'call-host-event $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export call-host-event (ev) (host-roundtrip-event ev)
          :examples $ []
          :schema $ quote $ Fn wit-order.main/EventRecord (-> wit-order.main/EventRecord)
        'call-host-status $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export call-host-status (st) (host-roundtrip-status st)
          :examples $ []
          :schema $ quote $ Fn wit-order.main/Status (-> wit-order.main/Status)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'reload! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns wit-order.main (:require)
"#;
  fs::write(path, snapshot).expect("write wit-order snapshot");
}

#[test]
fn non_alphabetical_wit_order_round_trips_through_external_wit_and_wasmtime() {
  run_wit_declaration_order_roundtrip(false);
}

#[test]
fn perceus_non_alphabetical_wit_order_round_trips_through_external_wit_and_wasmtime() {
  run_wit_declaration_order_roundtrip(true);
}

fn run_wit_declaration_order_roundtrip(perceus: bool) {
  let tmp = TempDir::new().expect("tempdir");
  let snapshot_path = tmp.path().join("calcit.cirru");
  write_snapshot(&snapshot_path);
  let snapshot_str = snapshot_path.to_str().expect("utf8 snapshot path");

  let wit_dir = tmp.path().join("wit");
  fs::create_dir_all(&wit_dir).expect("create wit dir");
  fs::write(wit_dir.join("wit-order.wit"), WIT_SOURCE).expect("write wit file");

  // 1. Native :tests covering struct/enum internal access
  let native_tests = calcit_cmd(&[snapshot_str, "test", "--require-match", "--summary-only"]);
  assert_success(&native_tests, "native :tests");

  // 2. FFI Interface IR export preserves declaration order on --boundary component
  let ffi_export = calcit_cmd(&[snapshot_str, "ffi", "export", "--boundary", "component", "--format", "edn"]);
  assert_success(&ffi_export, "calcit ffi export --boundary component --format edn");
  let ffi_edn = cirru_edn::parse(&String::from_utf8_lossy(&ffi_export.stdout)).expect("parse component EDN IR");
  let edn_get = |value: &cirru_edn::Edn, key: &str| -> cirru_edn::Edn {
    value
      .view_map()
      .unwrap_or_else(|err| panic!("expected EDN map when looking up `{key}`: {err}"))
      .get_or_nil(key)
  };
  let edn_str = |value: &cirru_edn::Edn| -> String {
    match value {
      cirru_edn::Edn::Str(s) => s.to_string(),
      cirru_edn::Edn::Tag(t) => t.ref_str().to_owned(),
      other => panic!("expected EDN string/tag, got {other:?}"),
    }
  };
  let data_edn = edn_get(&ffi_edn, "data");
  let interface_edn = edn_get(&data_edn, "interface");
  let declarations = edn_get(&interface_edn, "declarations")
    .view_list()
    .expect("interface.declarations list in EDN");

  let find_decl = |id: &str| {
    declarations
      .0
      .iter()
      .find(|decl| edn_str(&edn_get(decl, "id")) == id)
      .unwrap_or_else(|| panic!("missing declaration {id} in component IR"))
      .clone()
  };

  let dt_decl = find_decl("wit-order.main/Datetime");
  let dt_field_names: Vec<String> = edn_get(&dt_decl, "fields")
    .view_list()
    .expect("Datetime fields")
    .0
    .iter()
    .map(|f| edn_str(&edn_get(f, "name")))
    .collect();
  assert_eq!(dt_field_names, vec!["seconds", "nanoseconds"]);

  let ev_decl = find_decl("wit-order.main/EventRecord");
  let ev_field_names: Vec<String> = edn_get(&ev_decl, "fields")
    .view_list()
    .expect("EventRecord fields")
    .0
    .iter()
    .map(|f| edn_str(&edn_get(f, "name")))
    .collect();
  assert_eq!(ev_field_names, vec!["when", "code", "label"]);

  let status_decl = find_decl("wit-order.main/Status");
  let status_variant_names: Vec<String> = edn_get(&status_decl, "variants")
    .view_list()
    .expect("Status variants")
    .0
    .iter()
    .map(|v| edn_str(&edn_get(v, "name")))
    .collect();
  assert_eq!(status_variant_names, vec!["zebra", "alpha", "middle"]);

  // 3. Emit Component core WASM module
  let wasm_out = tmp.path().join("component-core");
  let emit_str = wasm_out.to_str().expect("utf8 emit path");
  let mut cli_args = vec![snapshot_str, "wasm", "--boundary", "component", "--emit-path", emit_str];
  if perceus {
    cli_args.push("--perceus");
  }
  let wasm_compile = calcit_cmd(&cli_args);
  assert_success(&wasm_compile, "calcit wasm --boundary component");
  let core_wasm = wasm_out.join("program.wasm");
  assert!(core_wasm.is_file(), "expected core module at {}", core_wasm.display());

  // 4. Embed external non-alphabetical WIT, wrap component, and validate with wasm-tools
  let require_live_tools = std::env::var("CALCIT_WASI_REQUIRE_LIVE_TOOLS").ok().as_deref() == Some("1");
  let Some(wasm_tools) = find_wasm_tools_cli() else {
    if require_live_tools {
      panic!("CALCIT_WASI_REQUIRE_LIVE_TOOLS=1 requires `wasm-tools` CLI to be available");
    }
    return;
  };

  let embedded_wasm = tmp.path().join("embedded.wasm");
  let embed_out = Command::new(&wasm_tools)
    .args(["component", "embed"])
    .arg(&wit_dir)
    .arg(&core_wasm)
    .args(["--world", "wit-order-world", "-o"])
    .arg(&embedded_wasm)
    .output()
    .expect("run wasm-tools component embed");
  assert_success(&embed_out, "wasm-tools component embed");

  let component_wasm = tmp.path().join("component.wasm");
  let new_out = Command::new(&wasm_tools)
    .args(["component", "new"])
    .arg(&embedded_wasm)
    .arg("-o")
    .arg(&component_wasm)
    .output()
    .expect("run wasm-tools component new");
  assert_success(&new_out, "wasm-tools component new");

  let validate_out = Command::new(&wasm_tools)
    .args(["validate", "--features", "all"])
    .arg(&component_wasm)
    .output()
    .expect("run wasm-tools validate --features all");
  assert_success(&validate_out, "wasm-tools validate --features all");

  // 5. Live Wasmtime bindgen! round-trips across both defwasm-export and defwasm-import
  let mut config = Config::new();
  config.wasm_component_model(true);
  let engine = Engine::new(&config).expect("wasmtime engine");
  let component = Component::from_file(&engine, &component_wasm).expect("load component");
  let mut linker: Linker<HostState> = Linker::new(&engine);
  WitOrderWorld::add_to_linker::<_, HasSelf<_>>(&mut linker, |state| state).expect("add host to linker");

  let mut store = Store::new(&engine, HostState);
  let bindings = WitOrderWorld::instantiate(&mut store, &component, &linker).expect("instantiate WitOrderWorld");

  assert!(
    bindings
      .call_check_internal(&mut store, 1_700_000_000_123, 987_654_321, 42)
      .expect("call check-internal"),
    "internal alphabetical field access inside WASM should succeed"
  );

  let sample_dt = test::wit_order::host::Datetime {
    seconds: 1_700_000_000_123,
    nanoseconds: 987_654_321,
  };
  assert_eq!(
    bindings
      .call_read_datetime_seconds(&mut store, sample_dt)
      .expect("call read-datetime-seconds"),
    1_700_000_000_123
  );
  assert_eq!(
    bindings
      .call_read_datetime_nanoseconds(&mut store, sample_dt)
      .expect("call read-datetime-nanoseconds"),
    987_654_321
  );
  let echoed_dt = bindings.call_echo_datetime(&mut store, sample_dt).expect("call echo-datetime");
  assert_eq!(echoed_dt.seconds, 1_700_000_000_123);
  assert_eq!(echoed_dt.nanoseconds, 987_654_321);

  let host_dt = bindings
    .call_call_host_datetime(&mut store, sample_dt)
    .expect("call call-host-datetime");
  assert_eq!(host_dt.seconds, 1_700_000_000_133);
  assert_eq!(host_dt.nanoseconds, 987_654_341);

  let sample_event = test::wit_order::host::EventRecord {
    when: sample_dt,
    code: 404,
    label: "deadline".to_owned(),
  };
  assert_eq!(
    bindings
      .call_read_event_label(&mut store, &sample_event)
      .expect("call read-event-label"),
    "deadline"
  );
  assert_eq!(
    bindings
      .call_read_event_code(&mut store, &sample_event)
      .expect("call read-event-code"),
    404
  );
  let echoed_event = bindings.call_echo_event(&mut store, &sample_event).expect("call echo-event");
  assert_eq!(echoed_event.when.seconds, 1_700_000_000_123);
  assert_eq!(echoed_event.when.nanoseconds, 987_654_321);
  assert_eq!(echoed_event.code, 404);
  assert_eq!(echoed_event.label, "deadline");

  let host_event = bindings
    .call_call_host_event(&mut store, &sample_event)
    .expect("call call-host-event");
  assert_eq!(host_event.when.seconds, 1_700_000_000_124);
  assert_eq!(host_event.when.nanoseconds, 987_654_323);
  assert_eq!(host_event.code, 407);
  assert_eq!(host_event.label, "host:deadline");

  // Enum variants: zebra(string), alpha(u32), middle
  let echoed_zebra = bindings
    .call_echo_status(&mut store, &test::wit_order::host::Status::Zebra("hi".to_owned()))
    .expect("call echo-status zebra");
  assert!(matches!(echoed_zebra, test::wit_order::host::Status::Zebra(ref s) if s == "echo:hi"));

  let echoed_alpha = bindings
    .call_echo_status(&mut store, &test::wit_order::host::Status::Alpha(42))
    .expect("call echo-status alpha");
  assert!(matches!(echoed_alpha, test::wit_order::host::Status::Alpha(42)));

  let echoed_middle = bindings
    .call_echo_status(&mut store, &test::wit_order::host::Status::Middle)
    .expect("call echo-status middle");
  assert!(matches!(echoed_middle, test::wit_order::host::Status::Middle));

  let host_zebra_to_alpha = bindings
    .call_call_host_status(&mut store, &test::wit_order::host::Status::Zebra("payload".to_owned()))
    .expect("call call-host-status zebra");
  assert!(matches!(host_zebra_to_alpha, test::wit_order::host::Status::Alpha(107)));

  let host_alpha_to_zebra = bindings
    .call_call_host_status(&mut store, &test::wit_order::host::Status::Alpha(77))
    .expect("call call-host-status alpha");
  assert!(matches!(host_alpha_to_zebra, test::wit_order::host::Status::Zebra(ref s) if s == "alpha:77"));

  let host_middle = bindings
    .call_call_host_status(&mut store, &test::wit_order::host::Status::Middle)
    .expect("call call-host-status middle");
  assert!(matches!(host_middle, test::wit_order::host::Status::Middle));
}
