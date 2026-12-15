#![cfg(feature = "wasm")]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use tempfile::TempDir;
use wasmtime::component::{Component, HasSelf, Linker};
use wasmtime::{Config, Engine, Store};

const WIT_SOURCE: &str = r#"package test:char-tuple@0.1.0;

interface host {
  record item {
    tag-char: char,
    pair: tuple<u32, string>,
  }

  roundtrip-char: func(c: char) -> char;
  roundtrip-tuple: func(p: tuple<char, string, u64>) -> tuple<u64, string, char>;
}

world char-tuple-world {
  import host;
  use host.{item};

  export echo-char: func(c: char) -> char;
  export next-char: func(c: char) -> char;
  export echo-padded: func(p: tuple<u8, u64, u16>) -> tuple<u8, u64, u16>;
  export swap-mixed: func(p: tuple<char, string>) -> tuple<string, char>;
  export echo-nested: func(v: tuple<tuple<u8, char>, option<tuple<u32, string>>>) -> tuple<tuple<u8, char>, option<tuple<u32, string>>>;
  export echo-char-list: func(xs: list<char>) -> list<char>;
  export echo-item: func(r: item) -> item;
  export call-host-char: func(c: char) -> char;
  export call-host-tuple: func(p: tuple<char, string, u64>) -> tuple<u64, string, char>;
  export invalid-char-out: func(code: u32) -> char;
}
"#;

wasmtime::component::bindgen!({
  inline: r#"
    package test:char-tuple@0.1.0;

    interface host {
      record item {
        tag-char: char,
        pair: tuple<u32, string>,
      }

      roundtrip-char: func(c: char) -> char;
      roundtrip-tuple: func(p: tuple<char, string, u64>) -> tuple<u64, string, char>;
    }

    world char-tuple-world {
      import host;
      use host.{item};

      export echo-char: func(c: char) -> char;
      export next-char: func(c: char) -> char;
      export echo-padded: func(p: tuple<u8, u64, u16>) -> tuple<u8, u64, u16>;
      export swap-mixed: func(p: tuple<char, string>) -> tuple<string, char>;
      export echo-nested: func(v: tuple<tuple<u8, char>, option<tuple<u32, string>>>) -> tuple<tuple<u8, char>, option<tuple<u32, string>>>;
      export echo-char-list: func(xs: list<char>) -> list<char>;
      export echo-item: func(r: item) -> item;
      export call-host-char: func(c: char) -> char;
      export call-host-tuple: func(p: tuple<char, string, u64>) -> tuple<u64, string, char>;
      export invalid-char-out: func(code: u32) -> char;
    }
  "#,
  world: "char-tuple-world",
});

struct HostState;

impl test::char_tuple::host::Host for HostState {
  fn roundtrip_char(&mut self, c: char) -> char {
    match c {
      'a' => 'A',
      '😀' => '🎉',
      other => other,
    }
  }

  fn roundtrip_tuple(&mut self, p: (char, String, u64)) -> (u64, String, char) {
    (p.2 + 100, format!("host:{}", p.1), p.0)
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
  :about "|Machine-generated snapshot for Component Canonical ABI char and tuple verification."
  :package |char-tuple
  :entries $ {}
    :default $ {} (:description "|Char and tuple component boundary fixture.") (:init-fn 'char-tuple.main/main!) (:mode :native) (:reload-fn 'char-tuple.main/reload!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'char-tuple.main $ %{} 'FileEntry
      :defs $ {}
        'Item $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Item
            :tag-char Char
            :pair $ Tuple UInt32 String
          :examples $ []
          :schema $ quote StructDef
        'host-roundtrip-char $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-import host-roundtrip-char (c) |test:char-tuple/host@0.1.0 |roundtrip-char
          :examples $ []
          :schema $ quote $ Fn Char (-> Char)
        'host-roundtrip-tuple $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-import host-roundtrip-tuple (p) |test:char-tuple/host@0.1.0 |roundtrip-tuple
          :examples $ []
          :schema $ quote $ Fn (Tuple Char String UInt64) (-> (Tuple UInt64 String Char))
        'echo-char $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export echo-char (c) , c
          :examples $ []
          :schema $ quote $ Fn Char (-> Char)
        'next-char $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export next-char (c) (assert-type (&+ c 1) Char)
          :examples $ []
          :schema $ quote $ Fn Char (-> Char)
        'echo-padded $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export echo-padded (p)
            [] (nth p 0) (nth p 1) (nth p 2)
          :examples $ []
          :schema $ quote $ Fn (Tuple UInt8 UInt64 UInt16) (-> (Tuple UInt8 UInt64 UInt16))
        'swap-mixed $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export swap-mixed (p)
            [] (nth p 1) (nth p 0)
          :examples $ []
          :schema $ quote $ Fn (Tuple Char String) (-> (Tuple String Char))
        'echo-nested $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export echo-nested (v) , v
          :examples $ []
          :schema $ quote $ Fn (Tuple (Tuple UInt8 Char) (Option (Tuple UInt32 String))) (-> (Tuple (Tuple UInt8 Char) (Option (Tuple UInt32 String))))
        'echo-char-list $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export echo-char-list (xs) , xs
          :examples $ []
          :schema $ quote $ Fn (List Char) (-> (List Char))
        'echo-item $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export echo-item (r)
            Item :tag-char (:tag-char r) :pair (:pair r)
          :examples $ []
          :schema $ quote $ Fn char-tuple.main/Item (-> char-tuple.main/Item)
        'call-host-char $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export call-host-char (c) (host-roundtrip-char c)
          :examples $ []
          :schema $ quote $ Fn Char (-> Char)
        'call-host-tuple $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export call-host-tuple (p) (host-roundtrip-tuple p)
          :examples $ []
          :schema $ quote $ Fn (Tuple Char String UInt64) (-> (Tuple UInt64 String Char))
        'invalid-char-out $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export invalid-char-out (code) (assert-type code Char)
          :examples $ []
          :schema $ quote $ Fn UInt32 (-> Char)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'reload! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'CodeEntry (:doc |)
        :code $ quote $ ns char-tuple.main
        :examples $ []
        :schema $ quote Dynamic
"#;
  fs::write(path, snapshot.trim_start()).expect("write snapshot");
}

#[test]
fn component_canonical_abi_char_and_tuple_roundtrip_via_wasmtime() {
  run_char_and_tuple_roundtrip(false);
}

#[test]
fn perceus_component_canonical_abi_char_and_tuple_roundtrip_via_wasmtime() {
  run_char_and_tuple_roundtrip(true);
}

fn run_char_and_tuple_roundtrip(perceus: bool) {
  let tmp = TempDir::new().expect("tempdir");
  let snapshot = tmp.path().join("calcit.cirru");
  write_snapshot(&snapshot);
  let wit_dir = tmp.path().join("wit");
  fs::create_dir_all(&wit_dir).expect("create wit dir");
  fs::write(wit_dir.join("char-tuple.wit"), WIT_SOURCE).expect("write wit");

  let snapshot_str = snapshot.to_str().expect("utf8 snapshot path");

  // 1. Verify Component Interface IR exports `char` and `tuple` cleanly.
  let ffi_export = calcit_cmd(&[snapshot_str, "ffi", "export", "--boundary", "component", "--format", "edn"]);
  assert_success(&ffi_export, "calcit ffi export --boundary component");
  let ffi_stdout = String::from_utf8_lossy(&ffi_export.stdout);
  assert!(ffi_stdout.contains(":kind |char"), "expected char in FFI IR:\n{ffi_stdout}");
  assert!(ffi_stdout.contains(":kind |tuple"), "expected tuple in FFI IR:\n{ffi_stdout}");

  // 2. Emit Component core WASM module.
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

  // 3. Embed WIT, wrap Component, and validate with wasm-tools.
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
    .args(["--world", "char-tuple-world", "-o"])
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

  // 4. Live Wasmtime Component bindgen! round-trips.
  let mut config = Config::new();
  config.wasm_component_model(true);
  let engine = Engine::new(&config).expect("wasmtime engine");
  let component = Component::from_file(&engine, &component_wasm).expect("load component");
  let mut linker: Linker<HostState> = Linker::new(&engine);
  CharTupleWorld::add_to_linker::<_, HasSelf<_>>(&mut linker, |state| state).expect("add host to linker");

  let mut store = Store::new(&engine, HostState);
  let bindings = CharTupleWorld::instantiate(&mut store, &component, &linker).expect("instantiate CharTupleWorld");

  // Char round-trips: ASCII, BMP, supplementary emoji, scalar boundaries.
  for ch in ['\0', 'A', 'λ', '中', '😀', '\u{D7FF}', '\u{E000}', '\u{10FFFF}'] {
    assert_eq!(bindings.call_echo_char(&mut store, ch).expect("call echo-char"), ch);
  }
  assert_eq!(bindings.call_next_char(&mut store, 'A').expect("call next-char"), 'B');
  assert_eq!(bindings.call_next_char(&mut store, '😀').expect("call next-char emoji"), '😁');

  // Padded tuple<u8, u64, u16>: verifies alignment/offset calculation in linear memory & flat params.
  let padded = (255u8, 1_700_000_000_123u64, 65_535u16);
  assert_eq!(bindings.call_echo_padded(&mut store, padded).expect("call echo-padded"), padded);

  // Mixed heterogeneous tuple<char, string> -> tuple<string, char>.
  let swapped = bindings.call_swap_mixed(&mut store, ('🚀', "calcit")).expect("call swap-mixed");
  assert_eq!(swapped, ("calcit".to_owned(), '🚀'));

  // Nested tuple<tuple<u8, char>, option<tuple<u32, string>>>.
  let nested_some = ((7u8, 'λ'), Some((42u32, "nested")));
  assert_eq!(
    bindings.call_echo_nested(&mut store, nested_some).expect("call echo-nested some"),
    ((7u8, 'λ'), Some((42u32, "nested".to_owned())))
  );
  let nested_none = ((9u8, 'Z'), None);
  assert_eq!(
    bindings.call_echo_nested(&mut store, nested_none).expect("call echo-nested none"),
    ((9u8, 'Z'), None)
  );

  // list<char>.
  let chars = vec!['C', 'a', 'l', '中', '😀'];
  assert_eq!(
    bindings.call_echo_char_list(&mut store, &chars).expect("call echo-char-list"),
    chars
  );

  // Record containing char and tuple<u32, string>.
  let item = test::char_tuple::host::Item {
    tag_char: '✓',
    pair: (99, "ok".to_owned()),
  };
  let echoed_item = bindings.call_echo_item(&mut store, &item).expect("call echo-item");
  assert_eq!(echoed_item.tag_char, '✓');
  assert_eq!(echoed_item.pair, (99, "ok".to_owned()));

  // Host import round-trips for char and tuple.
  assert_eq!(bindings.call_call_host_char(&mut store, 'a').expect("call host char a"), 'A');
  assert_eq!(bindings.call_call_host_char(&mut store, '😀').expect("call host char emoji"), '🎉');
  assert_eq!(
    bindings
      .call_call_host_tuple(&mut store, ('★', "ping", 42))
      .expect("call host tuple"),
    (142, "host:ping".to_owned(), '★')
  );

  // Valid char output via invalid-char-out succeeds, while surrogates and > 0x10FFFF must trap.
  assert_eq!(bindings.call_invalid_char_out(&mut store, 'Z' as u32).expect("valid scalar"), 'Z');
  for bad_code in [0xD800u32, 0xDFFF, 0x11_0000] {
    let mut trap_store = Store::new(&engine, HostState);
    let trap_bindings = CharTupleWorld::instantiate(&mut trap_store, &component, &linker).expect("instantiate for trap check");
    assert!(
      trap_bindings.call_invalid_char_out(&mut trap_store, bad_code).is_err(),
      "expected invalid Unicode scalar 0x{bad_code:X} to trap on lower"
    );
  }
}
