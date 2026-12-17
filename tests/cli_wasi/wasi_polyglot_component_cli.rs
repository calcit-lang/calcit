use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use tempfile::TempDir;
use wasmtime::component::{Component, Linker};
use wasmtime::{Config, Engine, Store, StoreLimits, StoreLimitsBuilder};

wasmtime::component::bindgen!({
  world: "pricing",
  path: "examples/wasi-component-polyglot/wit/pricing.wit",
});

struct HostState {
  limits: StoreLimits,
}

fn calcit_raw(args: &[&str]) -> Output {
  Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("NO_COLOR", "1")
    .arg("--tips-level")
    .arg("none")
    .args(args)
    .output()
    .expect("execute calcit CLI")
}

fn calcit_emit(args: &[&str], emit_dir: &Path) -> Output {
  Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("NO_COLOR", "1")
    .arg("--tips-level")
    .arg("none")
    .args(args)
    .arg("--emit-path")
    .arg(emit_dir)
    .output()
    .expect("execute calcit CLI with --emit-path")
}

fn assert_success(output: &Output, context: &str) {
  assert!(
    output.status.success(),
    "{context} failed ({}):\nstdout:\n{}\nstderr:\n{}",
    output.status,
    String::from_utf8_lossy(&output.stdout),
    String::from_utf8_lossy(&output.stderr)
  );
}

fn find_tool(name: &str, fallback: &str) -> Option<PathBuf> {
  if let Ok(probe) = Command::new(name).arg("--version").output()
    && probe.status.success()
  {
    return Some(PathBuf::from(name));
  }
  let fallback_path = PathBuf::from(fallback);
  if fallback_path.is_file()
    && let Ok(probe) = Command::new(&fallback_path).arg("--version").output()
    && probe.status.success()
  {
    return Some(fallback_path);
  }
  None
}

fn find_wasm_tools_cli() -> Option<PathBuf> {
  if let Some(cli) = std::env::var_os("WASM_TOOLS_CLI") {
    return Some(PathBuf::from(cli));
  }
  find_tool("wasm-tools", "/Users/chenyong/.cargo/bin/wasm-tools")
}

fn find_jco_cli() -> Option<PathBuf> {
  if let Some(cli) = std::env::var_os("JCO_CLI") {
    return Some(PathBuf::from(cli));
  }
  if let Ok(probe) = Command::new("jco").arg("--version").output()
    && probe.status.success()
  {
    return Some(PathBuf::from("jco"));
  }
  None
}

#[test]
fn polyglot_pricing_producer_static_core_and_rust_bindgen_round_trip() {
  let snapshot = "examples/wasi-component-polyglot/calcit.cirru";

  // 1. Static Core check on pricing.core
  let static_core = calcit_raw(&[snapshot, "--check-only", "--static-core", "--ns", "pricing.core"]);
  assert_success(&static_core, "static-core check on pricing.core");
  let static_stdout = String::from_utf8_lossy(&static_core.stdout);
  assert!(
    static_stdout.contains("10/10 definitions checked"),
    "expected 10/10 checked definitions, got:\n{static_stdout}"
  );

  // 2. Native :tests --require-match
  let native_tests = calcit_raw(&[snapshot, "test", "--tag", "unit", "--require-match"]);
  assert_success(&native_tests, "native :tests --tag unit --require-match");
  let test_stdout = String::from_utf8_lossy(&native_tests.stdout);
  assert!(
    test_stdout.contains("8 passed; 0 failed"),
    "expected 8 passing unit tests, got:\n{test_stdout}"
  );

  // 3. Component check-only + deterministic core module emit
  let component_check = calcit_raw(&[snapshot, "wasm", "--boundary", "component", "--check-only"]);
  assert_success(&component_check, "calcit wasm --boundary component --check-only");

  let dir_a = TempDir::new().expect("tempdir A");
  let dir_b = TempDir::new().expect("tempdir B");
  let emit_a = calcit_emit(&[snapshot, "wasm", "--boundary", "component"], dir_a.path());
  assert_success(&emit_a, "calcit wasm --boundary component emit A");
  let emit_b = calcit_emit(&[snapshot, "wasm", "--boundary", "component"], dir_b.path());
  assert_success(&emit_b, "calcit wasm --boundary component emit B");

  let core_a = fs::read(dir_a.path().join("program.wasm")).expect("read program.wasm A");
  let core_b = fs::read(dir_b.path().join("program.wasm")).expect("read program.wasm B");
  assert!(!core_a.is_empty(), "program.wasm should be non-empty");
  assert_eq!(core_a, core_b, "calcit wasm --boundary component emit should be deterministic");

  // 4. Component Interface IR contract check (EDN)
  let ffi_export = calcit_raw(&[snapshot, "ffi", "export", "--boundary", "component", "--format", "edn"]);
  assert_success(&ffi_export, "calcit ffi export --boundary component --format edn");
  let ffi_edn = String::from_utf8_lossy(&ffi_export.stdout);
  for expected in [
    ":id |pricing.main/evaluate-quote",
    ":id |pricing.main/format-quote-summary",
    ":id |pricing.main/tier-discount-percent",
    ":id |pricing.core/CustomerTier",
    ":id |pricing.core/LineItem",
    ":id |pricing.core/OrderInput",
    ":id |pricing.core/Quote",
    ":id |pricing.core/QuoteError",
    ":definitions 3",
    ":supported 3",
    ":unsupported 0",
  ] {
    assert!(ffi_edn.contains(expected), "missing `{expected}` in ffi export EDN:\n{ffi_edn}");
  }

  // 5. Package standard WASI Component via wasm-tools
  let require_live_tools = std::env::var("CALCIT_WASI_REQUIRE_LIVE_TOOLS").ok().as_deref() == Some("1");
  let Some(wasm_tools) = find_wasm_tools_cli() else {
    if require_live_tools {
      panic!("CALCIT_WASI_REQUIRE_LIVE_TOOLS=1 requires `wasm-tools` CLI to be available");
    }
    eprintln!("[skip] wasm-tools not found on PATH; skipping component packaging and bindgen round-trip");
    return;
  };

  let pkg_dir = TempDir::new().expect("packaging tempdir");
  let embedded_wasm = pkg_dir.path().join("pricing.embedded.wasm");
  let component_wasm = pkg_dir.path().join("pricing.wasm");

  let embed_out = Command::new(&wasm_tools)
    .args([
      "component",
      "embed",
      "examples/wasi-component-polyglot/wit/pricing.wit",
      "--world",
      "pricing",
    ])
    .arg(dir_a.path().join("program.wasm"))
    .arg("-o")
    .arg(&embedded_wasm)
    .output()
    .expect("run wasm-tools component embed");
  assert_success(&embed_out, "wasm-tools component embed");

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
    .expect("run wasm-tools validate");
  assert_success(&validate_out, "wasm-tools validate --features all");

  // 6. Live Rust wasmtime::component::bindgen! round-trip & multi-turn stability
  let mut config = Config::new();
  config.wasm_component_model(true);
  let engine = Engine::new(&config).expect("create wasmtime engine");
  let component = Component::from_file(&engine, &component_wasm).expect("load packaged component");
  let linker: Linker<HostState> = Linker::new(&engine);
  let mut store = Store::new(
    &engine,
    HostState {
      limits: StoreLimitsBuilder::new().memory_size(8 * 1024 * 1024).build(),
    },
  );
  store.limiter(|state| &mut state.limits);

  let bindings = Pricing::instantiate(&mut store, &component, &linker).expect("instantiate Pricing component");

  assert_eq!(
    bindings
      .call_tier_discount_percent(&mut store, CustomerTier::Standard)
      .expect("tier standard"),
    0.0
  );
  assert_eq!(
    bindings
      .call_tier_discount_percent(&mut store, CustomerTier::Pro)
      .expect("tier pro"),
    10.0
  );
  assert_eq!(
    bindings
      .call_tier_discount_percent(&mut store, CustomerTier::Enterprise)
      .expect("tier enterprise"),
    20.0
  );

  let valid_order = OrderInput {
    coupon: Some("SAVE10".to_owned()),
    items: vec![
      LineItem {
        quantity: 2.0,
        sku: "widget-a".to_owned(),
        unit_price_cents: 1500.0,
      },
      LineItem {
        quantity: 1.0,
        sku: "widget-b".to_owned(),
        unit_price_cents: 2000.0,
      },
    ],
    order_id: "ord-100".to_owned(),
    tier: CustomerTier::Pro,
  };
  let quote = bindings
    .call_evaluate_quote(&mut store, &valid_order)
    .expect("call evaluate-quote")
    .expect("valid order should return Quote");
  assert_eq!(quote.order_id, "ord-100");
  assert_eq!(quote.line_count, 2.0);
  assert_eq!(quote.subtotal_cents, 5000.0);
  assert_eq!(quote.discount_cents, 1000.0);
  assert_eq!(quote.total_cents, 4000.0);
  assert_eq!(quote.applied_coupon.as_deref(), Some("SAVE10"));

  let summary = bindings
    .call_format_quote_summary(&mut store, &quote)
    .expect("call format-quote-summary");
  assert_eq!(summary, "ord-100 items=2 total=4000c saved=1000c coupon=SAVE10");

  // Option::None & capped discount (Enterprise 20% + VIP20 20% = 40%)
  let capped_order = OrderInput {
    coupon: Some("VIP20".to_owned()),
    items: vec![LineItem {
      quantity: 1.0,
      sku: "suite".to_owned(),
      unit_price_cents: 10000.0,
    }],
    order_id: "ord-102".to_owned(),
    tier: CustomerTier::Enterprise,
  };
  let capped_quote = bindings
    .call_evaluate_quote(&mut store, &capped_order)
    .expect("call evaluate-quote capped")
    .expect("enterprise VIP20 should succeed");
  assert_eq!(capped_quote.discount_cents, 4000.0);
  assert_eq!(capped_quote.total_cents, 6000.0);

  let no_coupon_quote = bindings
    .call_evaluate_quote(
      &mut store,
      &OrderInput {
        coupon: None,
        items: vec![LineItem {
          quantity: 3.0,
          sku: "bolt-m4".to_owned(),
          unit_price_cents: 100.0,
        }],
        order_id: "ord-101".to_owned(),
        tier: CustomerTier::Standard,
      },
    )
    .expect("call evaluate-quote no coupon")
    .expect("no-coupon order should succeed");
  assert_eq!(no_coupon_quote.applied_coupon, None);
  assert_eq!(
    bindings
      .call_format_quote_summary(&mut store, &no_coupon_quote)
      .expect("format summary without coupon"),
    "ord-101 items=1 total=300c saved=0c"
  );

  // Typed QuoteError variants
  let empty_items_err = bindings
    .call_evaluate_quote(
      &mut store,
      &OrderInput {
        coupon: None,
        items: vec![],
        order_id: "ord-103".to_owned(),
        tier: CustomerTier::Standard,
      },
    )
    .expect("call evaluate-quote empty items")
    .expect_err("empty items should return QuoteError");
  assert!(matches!(empty_items_err, QuoteError::EmptyItems));

  let empty_id_err = bindings
    .call_evaluate_quote(
      &mut store,
      &OrderInput {
        coupon: None,
        items: vec![LineItem {
          quantity: 1.0,
          sku: "widget-a".to_owned(),
          unit_price_cents: 500.0,
        }],
        order_id: String::new(),
        tier: CustomerTier::Standard,
      },
    )
    .expect("call evaluate-quote empty order-id")
    .expect_err("empty order-id should return QuoteError");
  assert!(matches!(empty_id_err, QuoteError::InvalidOrderId));

  let bad_item_err = bindings
    .call_evaluate_quote(
      &mut store,
      &OrderInput {
        coupon: None,
        items: vec![LineItem {
          quantity: 0.0,
          sku: "bad-sku".to_owned(),
          unit_price_cents: 500.0,
        }],
        order_id: "ord-104".to_owned(),
        tier: CustomerTier::Standard,
      },
    )
    .expect("call evaluate-quote bad item")
    .expect_err("zero quantity should return QuoteError::InvalidItem");
  assert!(matches!(bad_item_err, QuoteError::InvalidItem(ref sku) if sku == "bad-sku"));

  let bad_coupon_err = bindings
    .call_evaluate_quote(
      &mut store,
      &OrderInput {
        coupon: Some("VIP20".to_owned()),
        items: vec![LineItem {
          quantity: 1.0,
          sku: "good-sku".to_owned(),
          unit_price_cents: 500.0,
        }],
        order_id: "ord-105".to_owned(),
        tier: CustomerTier::Standard,
      },
    )
    .expect("call evaluate-quote bad coupon")
    .expect_err("VIP20 on standard tier should return QuoteError::InvalidCoupon");
  assert!(matches!(bad_coupon_err, QuoteError::InvalidCoupon(ref msg) if msg == "VIP20 requires pro or enterprise tier"));

  // Multi-turn stability under 8 MiB memory limit
  for turn in 0..64 {
    let order = OrderInput {
      coupon: Some("SAVE10".to_owned()),
      items: vec![LineItem {
        quantity: 2.0,
        sku: format!("sku-{turn}"),
        unit_price_cents: 1500.0,
      }],
      order_id: format!("ord-{turn}"),
      tier: CustomerTier::Pro,
    };
    let turn_quote = bindings
      .call_evaluate_quote(&mut store, &order)
      .expect("multi-turn evaluate-quote")
      .expect("multi-turn valid quote");
    assert_eq!(turn_quote.total_cents, 2400.0);
    let turn_summary = bindings
      .call_format_quote_summary(&mut store, &turn_quote)
      .expect("multi-turn format summary");
    assert_eq!(turn_summary, format!("ord-{turn} items=1 total=2400c saved=600c coupon=SAVE10"));

    let turn_err = bindings
      .call_evaluate_quote(
        &mut store,
        &OrderInput {
          coupon: Some(format!("BAD-{turn}")),
          items: vec![LineItem {
            quantity: 1.0,
            sku: "ok".to_owned(),
            unit_price_cents: 100.0,
          }],
          order_id: format!("err-{turn}"),
          tier: CustomerTier::Standard,
        },
      )
      .expect("multi-turn error call")
      .expect_err("unknown coupon should return error");
    assert!(matches!(turn_err, QuoteError::InvalidCoupon(ref code) if code == &format!("BAD-{turn}")));
  }

  // 7. Optional Node/jco consumer smoke check (skipped when jco is absent from PATH)
  if let Some(jco) = find_jco_cli() {
    let jco_dir = pkg_dir.path().join("jco-bindings");
    let transpile = Command::new(&jco)
      .arg("transpile")
      .arg(&component_wasm)
      .arg("-o")
      .arg(&jco_dir)
      .output()
      .expect("run jco transpile");
    assert_success(&transpile, "jco transpile");
    fs::write(jco_dir.join("package.json"), "{\"type\":\"module\"}\n").expect("write ESM package.json for transpiled bindings");

    let node_run = Command::new("node")
      .arg("examples/wasi-component-polyglot/js-consumer/index.mjs")
      .env("PRICING_BINDINGS_PATH", jco_dir.join("pricing.js"))
      .output()
      .expect("run node js-consumer");
    assert_success(&node_run, "node js-consumer/index.mjs");
  } else {
    eprintln!("[skip] jco CLI not found on PATH; skipping optional Node ESM transpile smoke");
  }
}

#[test]
fn wasi_http_web_api_host_compatibility_wit_audit() {
  let out_dir = TempDir::new().expect("web-api emit dir");
  let build = calcit_emit(
    &["examples/wasi-http-web-api/calcit.cirru", "wasi", "--world", "http"],
    out_dir.path(),
  );
  assert_success(&build, "calcit wasi --world http on examples/wasi-http-web-api");

  let component_path = out_dir.path().join("program.wasm");
  assert!(component_path.is_file(), "expected program.wasm to be emitted");

  let mut config = Config::new();
  config.wasm_component_model(true);
  let engine = Engine::new(&config).expect("create wasmtime engine");
  let component = Component::from_file(&engine, &component_path).expect("load wasi-http-web-api component");
  let component_type = component.component_type();

  let exports: BTreeSet<String> = component_type.exports(&engine).map(|(name, _)| name.to_owned()).collect();
  let expected_exports = BTreeSet::from(["wasi:http/incoming-handler@0.2.12".to_owned()]);
  assert_eq!(
    exports, expected_exports,
    "wasi-http-web-api component must export only wasi:http/incoming-handler@0.2.12"
  );

  let imports: BTreeSet<String> = component_type.imports(&engine).map(|(name, _)| name.to_owned()).collect();
  assert!(
    !imports
      .iter()
      .any(|name| name.contains("preview1") || name.contains("wasi_snapshot")),
    "component must have zero Preview 1 imports: {imports:?}"
  );

  let expected_imports = BTreeSet::from([
    "wasi:cli/stderr@0.2.12".to_owned(),
    "wasi:clocks/monotonic-clock@0.2.12".to_owned(),
    "wasi:http/types@0.2.12".to_owned(),
    "wasi:io/error@0.2.12".to_owned(),
    "wasi:io/streams@0.2.12".to_owned(),
    "wasi:random/random@0.2.12".to_owned(),
  ]);
  assert_eq!(
    imports, expected_imports,
    "unexpected or missing WASI 0.2.12 imports on wasi-http-web-api component"
  );

  let require_live_tools = std::env::var("CALCIT_WASI_REQUIRE_LIVE_TOOLS").ok().as_deref() == Some("1");
  if let Some(wasm_tools) = find_wasm_tools_cli() {
    let validate = Command::new(&wasm_tools)
      .args(["validate", "--features", "all"])
      .arg(&component_path)
      .output()
      .expect("validate web-api component");
    assert_success(&validate, "wasm-tools validate on wasi-http-web-api");

    let wit = Command::new(&wasm_tools)
      .args(["component", "wit"])
      .arg(&component_path)
      .output()
      .expect("inspect web-api WIT");
    assert_success(&wit, "wasm-tools component wit on wasi-http-web-api");
    let wit_text = String::from_utf8_lossy(&wit.stdout);
    assert!(
      wit_text.contains("export wasi:http/incoming-handler@0.2.12;"),
      "expected incoming-handler@0.2.12 export in WIT:\n{wit_text}"
    );
    for forbidden in ["wasi:filesystem", "wasi:sockets", "wasi:clocks/wall-clock", "wasi:cli/stdin"] {
      assert!(
        !wit_text.contains(forbidden),
        "unexpected capability `{forbidden}` in wasi-http-web-api WIT:\n{wit_text}"
      );
    }
  } else if require_live_tools {
    panic!("CALCIT_WASI_REQUIRE_LIVE_TOOLS=1 requires `wasm-tools` CLI to be available");
  }

  // Verify Spin 3.x and wasmCloud 1.x host manifests exist and match the audited contract.
  let spin_toml = fs::read_to_string("examples/wasi-component-polyglot/hosts/spin.toml").expect("read spin.toml");
  assert!(spin_toml.contains("spin_manifest_version = 2"));
  assert!(spin_toml.contains("[[trigger.http]]"));
  assert!(spin_toml.contains("source = \"../../../target/wasi-http-web-api/program.wasm\""));
  assert!(spin_toml.contains("workdir = \"../../..\""));
  assert!(spin_toml.contains("examples/wasi-http-web-api/calcit.cirru"));

  let wadm_yaml = fs::read_to_string("examples/wasi-component-polyglot/hosts/wadm.yaml").expect("read wadm.yaml");
  assert!(wadm_yaml.contains("apiVersion: core.oam.dev/v1beta1"));
  assert!(wadm_yaml.contains("namespace: wasi"));
  assert!(wadm_yaml.contains("package: http"));
  assert!(wadm_yaml.contains("interfaces: [incoming-handler]"));
}
