#![cfg(feature = "wasm")]

use std::fs;
use std::io::Write;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use serde_json::Value;
use wasmtime::component::Component;
use wasmtime::{Config, Engine};

const FIXTURE: &str = "tests/fixtures/fullstack-shared-contract.cirru";

fn calcit_raw(args: &[&str]) -> Output {
  Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("NO_COLOR", "1")
    .args(["--tips-level", "none"])
    .args(args)
    .output()
    .expect("execute calcit CLI")
}

fn find_wasmtime_cli() -> Option<PathBuf> {
  if let Some(cli) = std::env::var_os("WASMTIME_CLI") {
    return Some(PathBuf::from(cli));
  }
  let probe = Command::new("wasmtime").arg("--version").output().ok()?;
  probe.status.success().then(|| PathBuf::from("wasmtime"))
}

fn setup_node_workspace(temp_root: &Path) -> PathBuf {
  let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
  let procs_bundle = manifest_dir.join("lib/calcit.procs.mjs");
  assert!(
    procs_bundle.exists(),
    "missing compiled TS runtime {}; run `yarn compile` before running JS CLI tests",
    procs_bundle.display()
  );

  let js_out = temp_root.join("js-out");
  fs::create_dir_all(&js_out).expect("create js-out dir");
  let procs_scope = temp_root.join("node_modules/@calcit");
  fs::create_dir_all(&procs_scope).expect("create node_modules/@calcit");
  symlink(&manifest_dir, procs_scope.join("procs")).expect("symlink @calcit/procs");
  js_out
}

fn run_wasmtime_command(cli: &Path, wasm_path: &Path, stdin_bytes: &[u8]) -> Output {
  let mut child = Command::new(cli)
    .args([
      "run",
      "-S",
      "p3",
      "-W",
      "component-model-more-async-builtins=y",
      "-W",
      "component-model-async-stackful=y",
    ])
    .arg(wasm_path)
    .stdin(Stdio::piped())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .spawn()
    .expect("spawn wasmtime run");

  if let Some(mut stdin) = child.stdin.take() {
    stdin.write_all(stdin_bytes).expect("write stdin payload to wasmtime");
  }
  child.wait_with_output().expect("wait for wasmtime output")
}

#[test]
fn contract_namespace_passes_static_core_and_query_layer_classification() {
  let static_check = calcit_raw(&[FIXTURE, "--check-only", "--static-core", "--ns", "app.contract", "--format", "json"]);
  assert!(
    static_check.status.success(),
    "static-core check failed:\nstdout: {}\nstderr: {}",
    String::from_utf8_lossy(&static_check.stdout),
    String::from_utf8_lossy(&static_check.stderr)
  );
  let check_report: Value = serde_json::from_slice(&static_check.stdout).expect("parse static-core JSON report");
  assert_eq!(check_report["command"], "analyze.check-public");
  assert_eq!(check_report["data"]["target"], "static-core");
  assert_eq!(check_report["data"]["summary"]["passed"], true);
  assert_eq!(check_report["data"]["summary"]["definitions_checked"], 14);
  assert_eq!(check_report["data"]["summary"]["definitions_passed"], 14);

  let unit_tests = calcit_raw(&[FIXTURE, "test", "--require-match"]);
  assert!(
    unit_tests.status.success(),
    "contract unit tests failed:\nstdout: {}\nstderr: {}",
    String::from_utf8_lossy(&unit_tests.stdout),
    String::from_utf8_lossy(&unit_tests.stderr)
  );
  let test_output = format!(
    "{}\n{}",
    String::from_utf8_lossy(&unit_tests.stdout),
    String::from_utf8_lossy(&unit_tests.stderr)
  );
  assert!(
    test_output.contains("3 passed; 0 failed"),
    "expected `3 passed; 0 failed`, got:\n{test_output}"
  );

  for target in [
    "app.contract/CreateOrderReq",
    "app.contract/OrderResp",
    "app.contract/AppError",
    "app.contract/OrderResultWire",
    "app.contract/validate-order-req",
    "app.contract/contract-ws?",
    "app.contract/trim-contract-ws",
    "app.contract/fulfill-order",
    "app.contract/render-order-summary",
  ] {
    let query = calcit_raw(&[FIXTURE, "query", "def", target, "--format", "json"]);
    assert!(
      query.status.success(),
      "query def {target} failed: {}",
      String::from_utf8_lossy(&query.stderr)
    );
    let report: Value = serde_json::from_slice(&query.stdout).expect("parse query def JSON");
    assert_eq!(
      report["data"]["layer"], "static-core",
      "expected static-core layer for {target}: {report}"
    );
    let schema = report["data"]["schema"].as_str().unwrap_or_default();
    assert!(!schema.contains("Dynamic"), "contract schema must not contain Dynamic: {schema}");
  }
}

#[test]
fn browser_target_passes_check_only_and_runs_typed_codec_roundtrip_in_node() {
  let check = calcit_raw(&["--entry", "browser", FIXTURE, "js", "--check-only"]);
  assert!(
    check.status.success(),
    "browser js --check-only failed:\nstdout: {}\nstderr: {}",
    String::from_utf8_lossy(&check.stdout),
    String::from_utf8_lossy(&check.stderr)
  );

  for target in [
    "app.browser/submit-order",
    "app.browser/format-client-outcome",
    "app.browser/run-order-roundtrip",
  ] {
    let query = calcit_raw(&[FIXTURE, "query", "def", target, "--format", "json"]);
    assert!(query.status.success(), "query def {target} failed");
    let report: Value = serde_json::from_slice(&query.stdout).expect("parse query def JSON");
    let schema = report["data"]["schema"].as_str().unwrap_or_default();
    assert!(
      !schema.contains("Dynamic"),
      "browser business definition {target} must not leak Dynamic in schema: {schema}"
    );
  }

  let temp = tempfile::tempdir().expect("temp dir for JS run");
  let js_out = setup_node_workspace(temp.path());

  let emit = calcit_raw(&[
    "--entry",
    "browser",
    "--emit-path",
    js_out.to_str().expect("UTF-8 js_out"),
    FIXTURE,
    "js",
  ]);
  assert!(
    emit.status.success(),
    "browser js emit failed:\nstdout: {}\nstderr: {}",
    String::from_utf8_lossy(&emit.stdout),
    String::from_utf8_lossy(&emit.stderr)
  );
  let main_mjs = js_out.join("app.browser.mjs");
  assert!(main_mjs.exists(), "missing emitted JS module {}", main_mjs.display());

  let node_script = r#"
import assert from "node:assert/strict";
import { pathToFileURL } from "node:url";

const mod = await import(pathToFileURL(process.env.CALCIT_BROWSER_MJS).href);
await mod.main_$x_();

const badJsonClient = {
  postJson: async () => ({
    status: 200,
    text: async () => "{not-valid-json",
  }),
};
const codecErr = await mod.run_order_roundtrip(badJsonClient, "Pen", 2, false, "");
assert.match(codecErr, /^err:codec-error:/);

const unavailableClient = {
  postJson: async () => ({
    status: 503,
    text: async () => "service-unavailable",
  }),
};
const transportErr = await mod.run_order_roundtrip(unavailableClient, "Pen", 2, false, "");
assert.equal(transportErr, "err:transport-error:service-unavailable");

const rejectedPostClient = {
  postJson: async () => Promise.reject(new Error("network-down")),
};
const postRejectErr = await mod.run_order_roundtrip(rejectedPostClient, "Pen", 2, false, "");
assert.equal(postRejectErr, "err:transport-error:network-down");

const rejectedTextClient = {
  postJson: async () => ({
    status: 200,
    text: async () => Promise.reject(new Error("stream-aborted")),
  }),
};
const textRejectErr = await mod.run_order_roundtrip(rejectedTextClient, "Pen", 2, false, "");
assert.equal(textRejectErr, "err:transport-error:stream-aborted");

const localClient = mod.make_local_transport();
assert.equal(
  await mod.run_order_roundtrip(localClient, " Pen ", 1, false, ""),
  "ok:ord-1:Penx1=250",
);
assert.equal(
  await mod.run_order_roundtrip(localClient, "\u00a0", 1, false, ""),
  "err:empty-title",
);
assert.equal(
  await mod.run_order_roundtrip(localClient, "\u00a0 Pen \u00a0", 1, false, ""),
  "ok:ord-1:Penx1=250",
);
"#;

  let node = Command::new("node")
    .arg("--input-type=module")
    .arg("--eval")
    .arg(node_script)
    .env("CALCIT_BROWSER_MJS", &main_mjs)
    .output()
    .expect("run browser JS in Node");
  assert!(
    node.status.success(),
    "node execution failed:\nstdout: {}\nstderr: {}",
    String::from_utf8_lossy(&node.stdout),
    String::from_utf8_lossy(&node.stderr)
  );
  let stdout = String::from_utf8_lossy(&node.stdout);
  assert_eq!(
    stdout,
    "ok:ord-3:Notebookx3=750#rush\nok:ord-2:Bookx2=500\nerr:empty-title\nerr:invalid-quantity:quantity-must-be-between-1-and-100\n"
  );
}

#[test]
fn wasi_service_passes_check_only_compiles_deterministically_and_runs_e2e_with_browser() {
  let check_dir = tempfile::tempdir().expect("temp dir for wasi check-only");
  let check = calcit_raw(&[
    FIXTURE,
    "wasi",
    "--entry",
    "service",
    "--emit-path",
    check_dir.path().to_str().expect("UTF-8 path"),
    "--check-only",
  ]);
  assert!(
    check.status.success(),
    "wasi --check-only failed:\nstdout: {}\nstderr: {}",
    String::from_utf8_lossy(&check.stdout),
    String::from_utf8_lossy(&check.stderr)
  );
  assert!(
    !check_dir.path().join("program.wasm").exists(),
    "check-only must not write program.wasm"
  );

  let emit_a = tempfile::tempdir().expect("temp dir for first WASI build");
  let emit_b = tempfile::tempdir().expect("temp dir for second WASI build");
  for dir in [&emit_a, &emit_b] {
    let build = calcit_raw(&[
      FIXTURE,
      "wasi",
      "--entry",
      "service",
      "--emit-path",
      dir.path().to_str().expect("UTF-8 path"),
    ]);
    assert!(
      build.status.success(),
      "wasi build failed:\nstdout: {}\nstderr: {}",
      String::from_utf8_lossy(&build.stdout),
      String::from_utf8_lossy(&build.stderr)
    );
  }
  let wasm_path = emit_a.path().join("program.wasm");
  let wasm_a = fs::read(&wasm_path).expect("read first program.wasm");
  let wasm_b = fs::read(emit_b.path().join("program.wasm")).expect("read second program.wasm");
  assert_eq!(wasm_a, wasm_b, "WASI service Component build must be byte-deterministic");

  let mut config = Config::new();
  config.wasm_component_model_async(true);
  config.wasm_component_model_async_stackful(true);
  config.wasm_component_model_more_async_builtins(true);
  let engine = Engine::new(&config).expect("create Wasmtime engine");
  let component = Component::new(&engine, &wasm_a).expect("valid WASI 0.3 Component");
  let component_type = component.component_type();
  let imports = component_type.imports(&engine).map(|(name, _)| name).collect::<Vec<_>>();
  assert!(imports.contains(&"wasi:cli/stdin@0.3.1"), "imports: {imports:?}");
  assert!(imports.contains(&"wasi:cli/stdout@0.3.1"), "imports: {imports:?}");
  assert!(
    component_type.exports(&engine).any(|(name, _)| name == "wasi:cli/run@0.3.1"),
    "missing wasi:cli/run@0.3.1 export"
  );

  let Some(wasmtime_cli) = find_wasmtime_cli() else {
    return;
  };

  // Direct WASI execution for Ok (Some/None) and Err (domain + codec) payloads.
  let ok_some = run_wasmtime_command(&wasmtime_cli, &wasm_path, br#"{"title":"  Notebook  ","quantity":3,"note":"rush"}"#);
  assert_eq!(ok_some.status.code(), Some(0), "{}", String::from_utf8_lossy(&ok_some.stderr));
  let ok_some_json: Value = serde_json::from_slice(&ok_some.stdout).expect("parse ok_some JSON");
  assert_eq!(
    ok_some_json,
    serde_json::json!({
      "ok?": true,
      "order": {
        "order-id": "ord-3",
        "title": "Notebook",
        "quantity": 3,
        "total-cents": 750,
        "note": "rush"
      }
    })
  );

  let ok_none = run_wasmtime_command(&wasmtime_cli, &wasm_path, br#"{"title":"Book","quantity":2}"#);
  assert_eq!(ok_none.status.code(), Some(0), "{}", String::from_utf8_lossy(&ok_none.stderr));
  let ok_none_json: Value = serde_json::from_slice(&ok_none.stdout).expect("parse ok_none JSON");
  assert_eq!(
    ok_none_json,
    serde_json::json!({
      "ok?": true,
      "order": {
        "order-id": "ord-2",
        "title": "Book",
        "quantity": 2,
        "total-cents": 500
      }
    })
  );

  let err_domain = run_wasmtime_command(&wasmtime_cli, &wasm_path, br#"{"title":"   ","quantity":1}"#);
  assert_eq!(err_domain.status.code(), Some(0), "{}", String::from_utf8_lossy(&err_domain.stderr));
  let err_domain_json: Value = serde_json::from_slice(&err_domain.stdout).expect("parse err_domain JSON");
  assert_eq!(
    err_domain_json,
    serde_json::json!({
      "ok?": false,
      "error": {
        "kind": "empty-title"
      }
    })
  );

  let err_nbsp = run_wasmtime_command(&wasmtime_cli, &wasm_path, "{\"title\":\"\u{00a0}\",\"quantity\":1}".as_bytes());
  assert_eq!(err_nbsp.status.code(), Some(0), "{}", String::from_utf8_lossy(&err_nbsp.stderr));
  let err_nbsp_json: Value = serde_json::from_slice(&err_nbsp.stdout).expect("parse err_nbsp JSON");
  assert_eq!(
    err_nbsp_json,
    serde_json::json!({
      "ok?": false,
      "error": {
        "kind": "empty-title"
      }
    })
  );

  let ok_pen_control = run_wasmtime_command(&wasmtime_cli, &wasm_path, br#"{"title":" Pen ","quantity":1}"#);
  assert_eq!(
    ok_pen_control.status.code(),
    Some(0),
    "{}",
    String::from_utf8_lossy(&ok_pen_control.stderr)
  );
  let ok_pen_json: Value = serde_json::from_slice(&ok_pen_control.stdout).expect("parse ok_pen JSON");
  assert_eq!(
    ok_pen_json,
    serde_json::json!({
      "ok?": true,
      "order": {
        "order-id": "ord-1",
        "title": "Pen",
        "quantity": 1,
        "total-cents": 250
      }
    })
  );

  let err_codec = run_wasmtime_command(&wasmtime_cli, &wasm_path, br#"{"title":123,"quantity":1}"#);
  assert_eq!(err_codec.status.code(), Some(0), "{}", String::from_utf8_lossy(&err_codec.stderr));
  let err_codec_json: Value = serde_json::from_slice(&err_codec.stdout).expect("parse err_codec JSON");
  assert_eq!(err_codec_json["ok?"], false);
  assert_eq!(err_codec_json["error"]["kind"], "codec-error");

  // Full-stack Browser (Node) -> WASI (Wasmtime) -> Browser (Node) roundtrip.
  let js_temp = tempfile::tempdir().expect("temp dir for fullstack browser JS");
  let js_out = setup_node_workspace(js_temp.path());
  let emit_js = calcit_raw(&[
    "--entry",
    "browser",
    "--emit-path",
    js_out.to_str().expect("UTF-8 js_out"),
    FIXTURE,
    "js",
  ]);
  assert!(
    emit_js.status.success(),
    "browser js emit failed:\nstdout: {}\nstderr: {}",
    String::from_utf8_lossy(&emit_js.stdout),
    String::from_utf8_lossy(&emit_js.stderr)
  );

  let e2e_script = r#"
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { pathToFileURL } from "node:url";

const wasmtimeCli = process.env.CALCIT_WASMTIME_CLI;
const wasmPath = process.env.CALCIT_WASI_PROGRAM;
const mod = await import(pathToFileURL(process.env.CALCIT_BROWSER_MJS).href);

const wasiTransport = {
  postJson: async (_endpoint, bodyJson) => {
    const res = spawnSync(
      wasmtimeCli,
      [
        "run",
        "-S",
        "p3",
        "-W",
        "component-model-more-async-builtins=y",
        "-W",
        "component-model-async-stackful=y",
        wasmPath,
      ],
      { input: bodyJson, encoding: "utf8" },
    );
    assert.equal(res.status, 0, res.stderr);
    return {
      status: 200,
      text: async () => res.stdout,
    };
  },
};

assert.equal(
  await mod.run_order_roundtrip(wasiTransport, "  Notebook  ", 3, true, "rush"),
  "ok:ord-3:Notebookx3=750#rush",
);
assert.equal(
  await mod.run_order_roundtrip(wasiTransport, "Book", 2, false, ""),
  "ok:ord-2:Bookx2=500",
);
assert.equal(
  await mod.run_order_roundtrip(wasiTransport, "   ", 1, false, ""),
  "err:empty-title",
);
assert.equal(
  await mod.run_order_roundtrip(wasiTransport, "\u00a0", 1, false, ""),
  "err:empty-title",
);
assert.equal(
  await mod.run_order_roundtrip(wasiTransport, " Pen ", 1, false, ""),
  "ok:ord-1:Penx1=250",
);
assert.equal(
  await mod.run_order_roundtrip(wasiTransport, "\u00a0 Pen \u00a0", 1, false, ""),
  "ok:ord-1:Penx1=250",
);
assert.equal(
  await mod.run_order_roundtrip(wasiTransport, "Pen", 0, false, ""),
  "err:invalid-quantity:quantity-must-be-between-1-and-100",
);
"#;

  let e2e = Command::new("node")
    .arg("--input-type=module")
    .arg("--eval")
    .arg(e2e_script)
    .env("CALCIT_BROWSER_MJS", js_out.join("app.browser.mjs"))
    .env("CALCIT_WASMTIME_CLI", &wasmtime_cli)
    .env("CALCIT_WASI_PROGRAM", &wasm_path)
    .output()
    .expect("run fullstack JS<->WASI roundtrip");
  assert!(
    e2e.status.success(),
    "fullstack Node<->Wasmtime roundtrip failed:\nstdout: {}\nstderr: {}",
    String::from_utf8_lossy(&e2e.stdout),
    String::from_utf8_lossy(&e2e.stderr)
  );
}

#[test]
fn contract_drift_fails_static_check_on_both_browser_and_wasi() {
  let drift_cases = [
    (
      "rename-order-resp-field",
      "app.contract/OrderResp",
      "quote $ defstruct OrderResp (:order-id String) (:title String) (:quantity UInt16) (:total-cents UInt32) (:memo $ Option String)",
      "E_UNKNOWN_STRUCT_FIELD",
    ),
    (
      "remove-option-optionality",
      "app.contract/CreateOrderReq",
      "quote $ defstruct CreateOrderReq (:title String) (:quantity UInt16) (:note String)",
      "E_FN_ARG_TYPE_MISMATCH",
    ),
    (
      "change-quantity-field-type",
      "app.contract/CreateOrderReq",
      "quote $ defstruct CreateOrderReq (:title String) (:quantity String) (:note $ Option String)",
      "E_FN_ARG_TYPE_MISMATCH",
    ),
  ];

  for (case_name, target_def, mutated_code, expected_code) in drift_cases {
    let dir = tempfile::tempdir().expect("temp dir for contract drift case");
    let snapshot = dir.path().join("calcit.cirru");
    fs::copy(FIXTURE, &snapshot).expect("copy shared contract fixture");
    let snapshot_str = snapshot.to_str().expect("UTF-8 snapshot path");

    let edit = calcit_raw(&[
      snapshot_str,
      "edit",
      "def",
      target_def,
      "--overwrite",
      "--input-format",
      "cirru",
      "--code",
      mutated_code,
    ]);
    assert!(
      edit.status.success(),
      "{case_name}: edit def failed: {}",
      String::from_utf8_lossy(&edit.stderr)
    );

    let browser_check = calcit_raw(&["--entry", "browser", snapshot_str, "js", "--check-only"]);
    let browser_combined = format!(
      "stdout:\n{}\nstderr:\n{}",
      String::from_utf8_lossy(&browser_check.stdout),
      String::from_utf8_lossy(&browser_check.stderr)
    );
    assert!(
      !browser_check.status.success(),
      "{case_name}: browser js --check-only unexpectedly passed after contract drift\n{browser_combined}"
    );
    assert!(
      browser_combined.contains(expected_code),
      "{case_name}: expected `{expected_code}` in browser check output:\n{browser_combined}"
    );

    let service_check = calcit_raw(&[snapshot_str, "wasi", "--entry", "service", "--check-only"]);
    let service_combined = format!(
      "stdout:\n{}\nstderr:\n{}",
      String::from_utf8_lossy(&service_check.stdout),
      String::from_utf8_lossy(&service_check.stderr)
    );
    assert!(
      !service_check.status.success(),
      "{case_name}: wasi --check-only unexpectedly passed after contract drift\n{service_combined}"
    );
    assert!(
      service_combined.contains(expected_code),
      "{case_name}: expected `{expected_code}` in service check output:\n{service_combined}"
    );
  }
}
