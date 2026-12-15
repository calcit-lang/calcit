#![cfg(feature = "wasm")]
#![allow(clippy::too_many_arguments)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use tempfile::TempDir;
use wasmtime::component::{Component, HasSelf, Linker};
use wasmtime::{Config, Engine, Store};

const WIT_SOURCE: &str = r#"package test:flags-wide@0.1.0;

interface host {
  flags perms8 {
    read,
    write,
    exec,
    delete,
  }

  flags features16 {
    f0,
    f1,
    f2,
    f3,
    f4,
    f5,
    f6,
    f7,
    f8,
    f9,
    f10,
    f11,
  }

  flags caps32 {
    c0,
    c1,
    c2,
    c3,
    c4,
    c5,
    c6,
    c7,
    c8,
    c9,
    c10,
    c11,
    c12,
    c13,
    c14,
    c15,
    c16,
    c17,
    c18,
    c19,
    c20,
  }

  record flags-bundle {
    p: perms8,
    ts: u64,
    f: features16,
    c: caps32,
    label: string,
  }

  record wide-record {
    n0: u8,
    n1: u64,
    n2: u16,
    n3: u32,
    n4: f64,
    n5: bool,
    n6: char,
    n7: perms8,
    n8: features16,
    n9: caps32,
    n10: u32,
    n11: u32,
    n12: u32,
    n13: u32,
    n14: u32,
    tag: string,
    extra: tuple<u8, string>,
  }

  roundtrip-flags: func(p: perms8, f: features16, c: caps32) -> tuple<perms8, features16, caps32>;
  sum-wide-import: func(
    a0: u8, a1: u64, a2: u16, a3: u32, a4: u8, a5: u64, a6: u16, a7: u32,
    a8: u32, a9: u32, a10: u32, a11: u32, a12: u32, a13: u32, a14: u32,
    p: perms8, label: string
  ) -> string;
  echo-wide-record-import: func(r: wide-record) -> wide-record;
}

world flags-wide-world {
  import host;
  use host.{perms8, features16, caps32, flags-bundle, wide-record};

  export echo-perms8: func(p: perms8) -> perms8;
  export combine-perms8: func(a: perms8, b: perms8) -> perms8;
  export echo-features16: func(f: features16) -> features16;
  export echo-caps32: func(c: caps32) -> caps32;
  export echo-flags-bundle: func(b: flags-bundle) -> flags-bundle;
  export echo-flags-list: func(xs: list<perms8>) -> list<perms8>;
  export call-host-flags: func(p: perms8, f: features16, c: caps32) -> tuple<perms8, features16, caps32>;

  export sum-exact-16: func(
    a0: u32, a1: u32, a2: u32, a3: u32, a4: u32, a5: u32, a6: u32, a7: u32,
    a8: u32, a9: u32, a10: u32, a11: u32, a12: u32, a13: u32, a14: u32, a15: u32
  ) -> u32;

  export sum-wide-17: func(
    a0: u8, a1: u64, a2: u16, a3: u32, a4: bool, a5: char,
    a6: perms8, a7: features16, a8: caps32,
    a9: u32, a10: u32, a11: u32, a12: u32, a13: u32, a14: u32,
    prefix: string, items: list<u32>
  ) -> string;

  export echo-wide-record: func(r: wide-record) -> wide-record;

  export call-host-wide-import: func(
    a0: u8, a1: u64, a2: u16, a3: u32, a4: u8, a5: u64, a6: u16, a7: u32,
    a8: u32, a9: u32, a10: u32, a11: u32, a12: u32, a13: u32, a14: u32,
    p: perms8, label: string
  ) -> string;

  export call-host-wide-record: func(r: wide-record) -> wide-record;
}
"#;

wasmtime::component::bindgen!({
  inline: r#"
    package test:flags-wide@0.1.0;

    interface host {
      flags perms8 {
        read,
        write,
        exec,
        delete,
      }

      flags features16 {
        f0,
        f1,
        f2,
        f3,
        f4,
        f5,
        f6,
        f7,
        f8,
        f9,
        f10,
        f11,
      }

      flags caps32 {
        c0,
        c1,
        c2,
        c3,
        c4,
        c5,
        c6,
        c7,
        c8,
        c9,
        c10,
        c11,
        c12,
        c13,
        c14,
        c15,
        c16,
        c17,
        c18,
        c19,
        c20,
      }

      record flags-bundle {
        p: perms8,
        ts: u64,
        f: features16,
        c: caps32,
        label: string,
      }

      record wide-record {
        n0: u8,
        n1: u64,
        n2: u16,
        n3: u32,
        n4: f64,
        n5: bool,
        n6: char,
        n7: perms8,
        n8: features16,
        n9: caps32,
        n10: u32,
        n11: u32,
        n12: u32,
        n13: u32,
        n14: u32,
        tag: string,
        extra: tuple<u8, string>,
      }

      roundtrip-flags: func(p: perms8, f: features16, c: caps32) -> tuple<perms8, features16, caps32>;
      sum-wide-import: func(
        a0: u8, a1: u64, a2: u16, a3: u32, a4: u8, a5: u64, a6: u16, a7: u32,
        a8: u32, a9: u32, a10: u32, a11: u32, a12: u32, a13: u32, a14: u32,
        p: perms8, label: string
      ) -> string;
      echo-wide-record-import: func(r: wide-record) -> wide-record;
    }

    world flags-wide-world {
      import host;
      use host.{perms8, features16, caps32, flags-bundle, wide-record};

      export echo-perms8: func(p: perms8) -> perms8;
      export combine-perms8: func(a: perms8, b: perms8) -> perms8;
      export echo-features16: func(f: features16) -> features16;
      export echo-caps32: func(c: caps32) -> caps32;
      export echo-flags-bundle: func(b: flags-bundle) -> flags-bundle;
      export echo-flags-list: func(xs: list<perms8>) -> list<perms8>;
      export call-host-flags: func(p: perms8, f: features16, c: caps32) -> tuple<perms8, features16, caps32>;

      export sum-exact-16: func(
        a0: u32, a1: u32, a2: u32, a3: u32, a4: u32, a5: u32, a6: u32, a7: u32,
        a8: u32, a9: u32, a10: u32, a11: u32, a12: u32, a13: u32, a14: u32, a15: u32
      ) -> u32;

      export sum-wide-17: func(
        a0: u8, a1: u64, a2: u16, a3: u32, a4: bool, a5: char,
        a6: perms8, a7: features16, a8: caps32,
        a9: u32, a10: u32, a11: u32, a12: u32, a13: u32, a14: u32,
        prefix: string, items: list<u32>
      ) -> string;

      export echo-wide-record: func(r: wide-record) -> wide-record;

      export call-host-wide-import: func(
        a0: u8, a1: u64, a2: u16, a3: u32, a4: u8, a5: u64, a6: u16, a7: u32,
        a8: u32, a9: u32, a10: u32, a11: u32, a12: u32, a13: u32, a14: u32,
        p: perms8, label: string
      ) -> string;

      export call-host-wide-record: func(r: wide-record) -> wide-record;
    }
  "#,
  world: "flags-wide-world",
});

struct HostState;

impl test::flags_wide::host::Host for HostState {
  fn roundtrip_flags(
    &mut self,
    p: test::flags_wide::host::Perms8,
    f: test::flags_wide::host::Features16,
    c: test::flags_wide::host::Caps32,
  ) -> (
    test::flags_wide::host::Perms8,
    test::flags_wide::host::Features16,
    test::flags_wide::host::Caps32,
  ) {
    (
      p | test::flags_wide::host::Perms8::EXEC,
      f | test::flags_wide::host::Features16::F11,
      c | test::flags_wide::host::Caps32::C20,
    )
  }

  fn sum_wide_import(
    &mut self,
    a0: u8,
    a1: u64,
    a2: u16,
    a3: u32,
    a4: u8,
    a5: u64,
    a6: u16,
    a7: u32,
    a8: u32,
    a9: u32,
    a10: u32,
    a11: u32,
    a12: u32,
    a13: u32,
    a14: u32,
    p: test::flags_wide::host::Perms8,
    label: String,
  ) -> String {
    let total = u64::from(a0)
      + a1
      + u64::from(a2)
      + u64::from(a3)
      + u64::from(a4)
      + a5
      + u64::from(a6)
      + u64::from(a7)
      + u64::from(a8)
      + u64::from(a9)
      + u64::from(a10)
      + u64::from(a11)
      + u64::from(a12)
      + u64::from(a13)
      + u64::from(a14);
    let mask = u8::from(p.contains(test::flags_wide::host::Perms8::READ))
      | (u8::from(p.contains(test::flags_wide::host::Perms8::WRITE)) << 1)
      | (u8::from(p.contains(test::flags_wide::host::Perms8::EXEC)) << 2)
      | (u8::from(p.contains(test::flags_wide::host::Perms8::DELETE)) << 3);
    format!("{label}:{total}:{mask}")
  }

  fn echo_wide_record_import(&mut self, mut r: test::flags_wide::host::WideRecord) -> test::flags_wide::host::WideRecord {
    r.n0 = r.n0.wrapping_add(1);
    r.tag = format!("host:{}", r.tag);
    r.extra.1 = format!("extra:{}", r.extra.1);
    r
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
  :about "|Machine-generated snapshot for Component Canonical ABI wide (>16) parameters and WIT flags verification."
  :package |flags-wide
  :entries $ {}
    :default $ {} (:description "|Wide params and flags component boundary fixture.") (:init-fn 'flags-wide.main/main!) (:mode :native) (:reload-fn 'flags-wide.main/reload!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'flags-wide.main $ %{} 'FileEntry
      :defs $ {}
        'FlagsBundle $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct FlagsBundle
            :p UInt8
            :ts UInt64
            :f UInt16
            :c UInt32
            :label String
          :examples $ []
          :schema $ quote StructDef
        'WideRecord $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct WideRecord
            :n0 UInt8
            :n1 UInt64
            :n2 UInt16
            :n3 UInt32
            :n4 Float64
            :n5 Bool
            :n6 Char
            :n7 UInt8
            :n8 UInt16
            :n9 UInt32
            :n10 UInt32
            :n11 UInt32
            :n12 UInt32
            :n13 UInt32
            :n14 UInt32
            :tag String
            :extra $ Tuple UInt8 String
          :examples $ []
          :schema $ quote StructDef
        'host-roundtrip-flags $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-import host-roundtrip-flags (p f c) |test:flags-wide/host@0.1.0 |roundtrip-flags
          :examples $ []
          :schema $ quote $ Fn UInt8 UInt16 UInt32 (-> (Tuple UInt8 UInt16 UInt32))
        'host-sum-wide-import $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-import host-sum-wide-import (a0 a1 a2 a3 a4 a5 a6 a7 a8 a9 a10 a11 a12 a13 a14 p label) |test:flags-wide/host@0.1.0 |sum-wide-import
          :examples $ []
          :schema $ quote $ Fn UInt8 UInt64 UInt16 UInt32 UInt8 UInt64 UInt16 UInt32 UInt32 UInt32 UInt32 UInt32 UInt32 UInt32 UInt32 UInt8 String (-> String)
        'host-echo-wide-record $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-import host-echo-wide-record (r) |test:flags-wide/host@0.1.0 |echo-wide-record-import
          :examples $ []
          :schema $ quote $ Fn flags-wide.main/WideRecord (-> flags-wide.main/WideRecord)
        'echo-perms8 $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export echo-perms8 (p) , p
          :examples $ []
          :schema $ quote $ Fn UInt8 (-> UInt8)
        'combine-perms8 $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export combine-perms8 (a b) (assert-type (bit-or a b) UInt8)
          :examples $ []
          :schema $ quote $ Fn UInt8 UInt8 (-> UInt8)
        'echo-features16 $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export echo-features16 (f) , f
          :examples $ []
          :schema $ quote $ Fn UInt16 (-> UInt16)
        'echo-caps32 $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export echo-caps32 (c) , c
          :examples $ []
          :schema $ quote $ Fn UInt32 (-> UInt32)
        'echo-flags-bundle $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export echo-flags-bundle (b)
            FlagsBundle :p (:p b) :ts (:ts b) :f (:f b) :c (:c b) :label (:label b)
          :examples $ []
          :schema $ quote $ Fn flags-wide.main/FlagsBundle (-> flags-wide.main/FlagsBundle)
        'echo-flags-list $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export echo-flags-list (xs) , xs
          :examples $ []
          :schema $ quote $ Fn (List UInt8) (-> (List UInt8))
        'call-host-flags $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export call-host-flags (p f c) (host-roundtrip-flags p f c)
          :examples $ []
          :schema $ quote $ Fn UInt8 UInt16 UInt32 (-> (Tuple UInt8 UInt16 UInt32))
        'sum-exact-16 $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export sum-exact-16 (a0 a1 a2 a3 a4 a5 a6 a7 a8 a9 a10 a11 a12 a13 a14 a15)
            assert-type
              &+ (&+ (&+ a0 a1) (&+ a2 a3))
                &+ (&+ (&+ a4 a5) (&+ a6 a7))
                  &+ (&+ (&+ a8 a9) (&+ a10 a11))
                    &+ (&+ a12 a13) (&+ a14 a15)
              , UInt32
          :examples $ []
          :schema $ quote $ Fn UInt32 UInt32 UInt32 UInt32 UInt32 UInt32 UInt32 UInt32 UInt32 UInt32 UInt32 UInt32 UInt32 UInt32 UInt32 UInt32 (-> UInt32)
        'sum-wide-17 $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export sum-wide-17 (a0 a1 a2 a3 a4 a5 a6 a7 a8 a9 a10 a11 a12 a13 a14 prefix items)
            let
                s1 $ &+ (&+ (&+ a0 a1) (&+ a2 a3)) (&+ (&+ a6 a7) a8)
                s2 $ &+ (&+ (&+ a9 a10) (&+ a11 a12)) (&+ a13 a14)
                flag-bonus $ if a4 1000 0
                list-sum $ foldl items 0 (fn (acc x) (&+ acc x))
                total $ &+ (&+ s1 s2) (&+ (&+ flag-bonus a5) list-sum)
              &str:concat (&str:concat prefix |:) (to-string total)
          :examples $ []
          :schema $ quote $ Fn UInt8 UInt64 UInt16 UInt32 Bool Char UInt8 UInt16 UInt32 UInt32 UInt32 UInt32 UInt32 UInt32 UInt32 String (List UInt32) (-> String)
        'echo-wide-record $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export echo-wide-record (r) , r
          :examples $ []
          :schema $ quote $ Fn flags-wide.main/WideRecord (-> flags-wide.main/WideRecord)
        'call-host-wide-import $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export call-host-wide-import (a0 a1 a2 a3 a4 a5 a6 a7 a8 a9 a10 a11 a12 a13 a14 p label)
            host-sum-wide-import a0 a1 a2 a3 a4 a5 a6 a7 a8 a9 a10 a11 a12 a13 a14 p label
          :examples $ []
          :schema $ quote $ Fn UInt8 UInt64 UInt16 UInt32 UInt8 UInt64 UInt16 UInt32 UInt32 UInt32 UInt32 UInt32 UInt32 UInt32 UInt32 UInt8 String (-> String)
        'call-host-wide-record $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export call-host-wide-record (r)
            host-echo-wide-record r
          :examples $ []
          :schema $ quote $ Fn flags-wide.main/WideRecord (-> flags-wide.main/WideRecord)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'reload! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'CodeEntry (:doc |)
        :code $ quote $ ns flags-wide.main
        :examples $ []
        :schema $ quote Dynamic
"#;
  fs::write(path, snapshot.trim_start()).expect("write snapshot");
}

#[test]
fn component_canonical_abi_wide_params_and_flags_roundtrip_via_wasmtime() {
  run_wide_params_and_flags_roundtrip(false);
}

#[test]
fn perceus_component_canonical_abi_wide_params_and_flags_roundtrip_via_wasmtime() {
  run_wide_params_and_flags_roundtrip(true);
}

fn run_wide_params_and_flags_roundtrip(perceus: bool) {
  let tmp = TempDir::new().expect("tempdir");
  let snapshot = tmp.path().join("calcit.cirru");
  write_snapshot(&snapshot);
  let wit_dir = tmp.path().join("wit");
  fs::create_dir_all(&wit_dir).expect("create wit dir");
  fs::write(wit_dir.join("flags-wide.wit"), WIT_SOURCE).expect("write wit");

  let snapshot_str = snapshot.to_str().expect("utf8 snapshot path");

  // 1. Emit Component core WASM module (must succeed for >16 flat params without E_COMPONENT_ABI_FLAT_PARAMETER_LIMIT).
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
    .args(["component", "embed"])
    .arg(&wit_dir)
    .arg(&core_wasm)
    .args(["--world", "flags-wide-world", "-o"])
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

  // 3. Live Wasmtime Component bindgen! round-trips.
  let mut config = Config::new();
  config.wasm_component_model(true);
  let engine = Engine::new(&config).expect("wasmtime engine");
  let component = Component::from_file(&engine, &component_wasm).expect("load component");
  let mut linker: Linker<HostState> = Linker::new(&engine);
  FlagsWideWorld::add_to_linker::<_, HasSelf<_>>(&mut linker, |state| state).expect("add host to linker");

  let mut store = Store::new(&engine, HostState);
  let bindings = FlagsWideWorld::instantiate(&mut store, &component, &linker).expect("instantiate FlagsWideWorld");

  use test::flags_wide::host::{Caps32, Features16, FlagsBundle, Perms8, WideRecord};

  // WIT flags: 8-bit, 16-bit, 32-bit bitmask round-trips.
  let p = Perms8::READ | Perms8::DELETE;
  assert_eq!(bindings.call_echo_perms8(&mut store, p).expect("echo-perms8"), p);
  assert_eq!(
    bindings
      .call_combine_perms8(&mut store, Perms8::READ, Perms8::WRITE | Perms8::EXEC)
      .expect("combine-perms8"),
    Perms8::READ | Perms8::WRITE | Perms8::EXEC
  );

  let f16 = Features16::F0 | Features16::F8 | Features16::F11;
  assert_eq!(bindings.call_echo_features16(&mut store, f16).expect("echo-features16"), f16);

  let c32 = Caps32::C0 | Caps32::C15 | Caps32::C20;
  assert_eq!(bindings.call_echo_caps32(&mut store, c32).expect("echo-caps32"), c32);

  // Record containing 1-byte, 2-byte, and 4-byte flags alongside 8-byte u64 and string.
  let bundle = FlagsBundle {
    p: Perms8::WRITE | Perms8::EXEC,
    ts: 1_700_000_000_789,
    f: Features16::F2 | Features16::F10,
    c: Caps32::C1 | Caps32::C19,
    label: "flags-bundle".to_owned(),
  };
  let echoed_bundle = bindings.call_echo_flags_bundle(&mut store, &bundle).expect("echo-flags-bundle");
  assert_eq!(echoed_bundle.p, bundle.p);
  assert_eq!(echoed_bundle.ts, bundle.ts);
  assert_eq!(echoed_bundle.f, bundle.f);
  assert_eq!(echoed_bundle.c, bundle.c);
  assert_eq!(echoed_bundle.label, bundle.label);

  // list<perms8>
  let flag_list = vec![Perms8::empty(), Perms8::READ, Perms8::WRITE | Perms8::DELETE, Perms8::all()];
  assert_eq!(
    bindings.call_echo_flags_list(&mut store, &flag_list).expect("echo-flags-list"),
    flag_list
  );

  // Host import round-trip for flags.
  let (hp, hf, hc) = bindings
    .call_call_host_flags(&mut store, Perms8::READ, Features16::F1, Caps32::C2)
    .expect("call-host-flags");
  assert_eq!(hp, Perms8::READ | Perms8::EXEC);
  assert_eq!(hf, Features16::F1 | Features16::F11);
  assert_eq!(hc, Caps32::C2 | Caps32::C20);

  // Exact 16 flat params (boundary: direct flat params).
  assert_eq!(
    bindings
      .call_sum_exact_16(&mut store, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16)
      .expect("sum-exact-16"),
    136
  );

  // Wide export (>16 flat params: 19 flat values with padded scalars, flags, string, list<u32>).
  // Run multiple times to exercise cabi_free reclamation of the parameter block and owned children.
  for iter in 0..3u32 {
    let res = bindings
      .call_sum_wide_17(
        &mut store,
        1 + iter as u8,
        100,
        20,
        30,
        true,
        'A',                             // 65
        Perms8::READ | Perms8::WRITE,    // 3
        Features16::F0 | Features16::F8, // 257
        Caps32::C0 | Caps32::C16,        // 65537
        1,
        2,
        3,
        4,
        5,
        6,
        "wide",
        &[10, 20, 30],
      )
      .expect("sum-wide-17");
    let expected_total = (1 + iter) + 100 + 20 + 30 + 3 + 257 + 65537 + (1 + 2 + 3 + 4 + 5 + 6) + 1000 + 65 + (10 + 20 + 30);
    assert_eq!(res, format!("wide:{expected_total}"));
  }

  // Wide single record export (17 fields -> 20 flat values) with padded layout, flags, string, and tuple<u8, string>.
  let wide_rec = WideRecord {
    n0: 7,
    n1: 9_000_000_000_123,
    n2: 4096,
    n3: 100_000,
    n4: 3.5,
    n5: true,
    n6: 'λ',
    n7: Perms8::READ | Perms8::EXEC,
    n8: Features16::F3 | Features16::F9,
    n9: Caps32::C4 | Caps32::C18,
    n10: 10,
    n11: 11,
    n12: 12,
    n13: 13,
    n14: 14,
    tag: "wide-rec".to_owned(),
    extra: (42, "nested-str".to_owned()),
  };
  let echoed_wide = bindings.call_echo_wide_record(&mut store, &wide_rec).expect("echo-wide-record");
  assert_eq!(echoed_wide.n0, wide_rec.n0);
  assert_eq!(echoed_wide.n1, wide_rec.n1);
  assert_eq!(echoed_wide.n2, wide_rec.n2);
  assert_eq!(echoed_wide.n3, wide_rec.n3);
  assert_eq!(echoed_wide.n4, wide_rec.n4);
  assert_eq!(echoed_wide.n5, wide_rec.n5);
  assert_eq!(echoed_wide.n6, wide_rec.n6);
  assert_eq!(echoed_wide.n7, wide_rec.n7);
  assert_eq!(echoed_wide.n8, wide_rec.n8);
  assert_eq!(echoed_wide.n9, wide_rec.n9);
  assert_eq!(echoed_wide.n10, wide_rec.n10);
  assert_eq!(echoed_wide.n11, wide_rec.n11);
  assert_eq!(echoed_wide.n12, wide_rec.n12);
  assert_eq!(echoed_wide.n13, wide_rec.n13);
  assert_eq!(echoed_wide.n14, wide_rec.n14);
  assert_eq!(echoed_wide.tag, wide_rec.tag);
  assert_eq!(echoed_wide.extra, wide_rec.extra);

  // Wide import (>16 flat params -> indirect param_ptr AND ret_ptr for string result).
  let host_wide_res = bindings
    .call_call_host_wide_import(
      &mut store,
      1,
      1000,
      20,
      300,
      2,
      2000,
      40,
      400,
      10,
      11,
      12,
      13,
      14,
      15,
      16,
      Perms8::READ | Perms8::DELETE,
      "from-guest",
    )
    .expect("call-host-wide-import");
  assert_eq!(
    host_wide_res,
    format!(
      "from-guest:{}:9",
      1 + 1000 + 20 + 300 + 2 + 2000 + 40 + 400 + 10 + 11 + 12 + 13 + 14 + 15 + 16
    )
  );

  // Wide record import round-trip (indirect param_ptr AND ret_ptr for WideRecord result).
  let host_wide_rec = bindings
    .call_call_host_wide_record(&mut store, &wide_rec)
    .expect("call-host-wide-record");
  assert_eq!(host_wide_rec.n0, 8);
  assert_eq!(host_wide_rec.n1, wide_rec.n1);
  assert_eq!(host_wide_rec.n6, 'λ');
  assert_eq!(host_wide_rec.n7, wide_rec.n7);
  assert_eq!(host_wide_rec.n8, wide_rec.n8);
  assert_eq!(host_wide_rec.n9, wide_rec.n9);
  assert_eq!(host_wide_rec.tag, "host:wide-rec");
  assert_eq!(host_wide_rec.extra, (42, "extra:nested-str".to_owned()));
}
