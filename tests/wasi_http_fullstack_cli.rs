#![cfg(feature = "wasm")]

use std::fs;
use std::io::{BufRead, BufReader, Read};
use std::net::SocketAddr;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde_json::Value;
use wasmtime::component::Component;
use wasmtime::{Config, Engine};

const EXAMPLE_SNAPSHOT: &str = "examples/wasi-http-fullstack/calcit.cirru";
const SMOKE_CLIENT_MJS: &str = "examples/wasi-http-fullstack/smoke-client.mjs";

struct WasmtimeServeGuard {
  child: Child,
  stdout_thread: Option<JoinHandle<String>>,
  stderr_thread: Option<JoinHandle<String>>,
}

impl WasmtimeServeGuard {
  fn spawn(wasmtime: &Path, component: &Path) -> (Self, SocketAddr) {
    let mut child = Command::new(wasmtime)
      .args([
        "serve",
        "--addr",
        "127.0.0.1:0",
        "--max-instance-reuse-count",
        "64",
        "--idle-instance-timeout",
        "60s",
        "-W",
        "max-memory-size=8388608",
      ])
      .arg(component)
      .stdout(Stdio::piped())
      .stderr(Stdio::piped())
      .spawn()
      .expect("spawn wasmtime serve");

    let (tx, rx) = mpsc::channel::<SocketAddr>();
    let stdout_thread = child.stdout.take().map(|out| {
      let tx = tx.clone();
      thread::spawn(move || drain_serve_stream(out, tx))
    });
    let stderr_thread = child.stderr.take().map(|err| thread::spawn(move || drain_serve_stream(err, tx)));

    let mut guard = Self {
      child,
      stdout_thread,
      stderr_thread,
    };

    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
      let remaining = deadline.saturating_duration_since(Instant::now());
      if remaining.is_zero() {
        let output = guard.kill_and_collect_output();
        panic!("timed out waiting for `wasmtime serve --addr 127.0.0.1:0` bound address: {output}");
      }
      match rx.recv_timeout(remaining.min(Duration::from_millis(50))) {
        Ok(addr) => return (guard, addr),
        Err(mpsc::RecvTimeoutError::Timeout) => {
          if let Some(status) = guard.child.try_wait().expect("poll wasmtime serve") {
            let output = guard.kill_and_collect_output();
            panic!("wasmtime serve exited early ({status}): {output}");
          }
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => {
          let status = guard.child.try_wait().expect("poll wasmtime serve");
          let output = guard.kill_and_collect_output();
          panic!("wasmtime serve closed stdout/stderr before reporting listening address ({status:?}): {output}");
        }
      }
    }
  }

  fn kill_and_collect_output(&mut self) -> String {
    let _ = self.child.kill();
    let _ = self.child.wait();
    let stdout = self.stdout_thread.take().map(|h| h.join().unwrap_or_default()).unwrap_or_default();
    let stderr = self.stderr_thread.take().map(|h| h.join().unwrap_or_default()).unwrap_or_default();
    if stdout.is_empty() {
      stderr
    } else if stderr.is_empty() {
      stdout
    } else {
      format!("stdout:\n{stdout}\nstderr:\n{stderr}")
    }
  }
}

impl Drop for WasmtimeServeGuard {
  fn drop(&mut self) {
    let _ = self.child.kill();
    let _ = self.child.wait();
    if let Some(h) = self.stdout_thread.take() {
      let _ = h.join();
    }
    if let Some(h) = self.stderr_thread.take() {
      let _ = h.join();
    }
  }
}

fn parse_serving_http_addr(line: &str) -> Option<SocketAddr> {
  let (_, rest) = line.split_once("Serving HTTP on ")?;
  let trimmed = rest.trim();
  let host_port = trimmed
    .strip_prefix("http://")
    .unwrap_or(trimmed)
    .split('/')
    .next()
    .unwrap_or(trimmed)
    .trim();
  host_port.parse::<SocketAddr>().ok()
}

fn drain_serve_stream<R: Read>(stream: R, tx: mpsc::Sender<SocketAddr>) -> String {
  let mut captured = String::new();
  let mut reader = BufReader::new(stream);
  let mut sent = false;
  let mut line = String::new();
  loop {
    line.clear();
    match reader.read_line(&mut line) {
      Ok(0) | Err(_) => break,
      Ok(_) => {
        if !sent && let Some(addr) = parse_serving_http_addr(&line) {
          let _ = tx.send(addr);
          sent = true;
        }
        captured.push_str(&line);
      }
    }
  }
  captured
}

fn calcit_raw(args: &[&str]) -> Output {
  Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("NO_COLOR", "1")
    .args(["--tips-level", "none"])
    .args(args)
    .output()
    .expect("execute calcit CLI")
}

fn require_live_tools() -> bool {
  std::env::var("CALCIT_WASI_REQUIRE_LIVE_TOOLS").is_ok_and(|val| val == "1" || val.eq_ignore_ascii_case("true"))
}

fn find_tool(env_var: &str, name: &str, homebrew_fallback: &str) -> Option<PathBuf> {
  if let Some(cli) = std::env::var_os(env_var) {
    return Some(PathBuf::from(cli));
  }
  if let Ok(probe) = Command::new(name).arg("--version").output()
    && probe.status.success()
  {
    return Some(PathBuf::from(name));
  }
  let fallback = PathBuf::from(homebrew_fallback);
  if fallback.is_file()
    && let Ok(probe) = Command::new(&fallback).arg("--version").output()
    && probe.status.success()
  {
    return Some(fallback);
  }
  None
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

#[test]
fn fullstack_contract_static_core_unit_tests_and_dual_checks() {
  let unit = calcit_raw(&[EXAMPLE_SNAPSHOT, "test", "--require-match"]);
  assert!(
    unit.status.success(),
    "native :tests failed:\nstdout: {}\nstderr: {}",
    String::from_utf8_lossy(&unit.stdout),
    String::from_utf8_lossy(&unit.stderr)
  );
  let test_output = format!(
    "{}\n{}",
    String::from_utf8_lossy(&unit.stdout),
    String::from_utf8_lossy(&unit.stderr)
  );
  assert!(
    test_output.contains("10 passed; 0 failed"),
    "expected `10 passed; 0 failed`, got:\n{test_output}"
  );

  let static_core = calcit_raw(&[
    EXAMPLE_SNAPSHOT,
    "--check-only",
    "--ns",
    "app.contract",
    "--static-core",
    "--format",
    "json",
  ]);
  assert!(
    static_core.status.success(),
    "app.contract --static-core failed:\nstdout: {}\nstderr: {}",
    String::from_utf8_lossy(&static_core.stdout),
    String::from_utf8_lossy(&static_core.stderr)
  );
  let check_report: Value = serde_json::from_slice(&static_core.stdout).expect("parse static-core JSON report");
  assert_eq!(check_report["command"], "analyze.check-public");
  assert_eq!(check_report["data"]["target"], "static-core");
  assert_eq!(check_report["data"]["summary"]["passed"], true);
  assert_eq!(check_report["data"]["summary"]["definitions_checked"], 71);
  assert_eq!(check_report["data"]["summary"]["definitions_passed"], 71);

  for target in [
    "app.contract/LoginReq",
    "app.contract/LoginResp",
    "app.contract/MeResp",
    "app.contract/SessionClaims",
    "app.contract/WebhookVerifyReq",
    "app.contract/WebhookVerifyResp",
    "app.contract/HealthResp",
    "app.contract/ApiErrorResp",
    "app.contract/base64-encode-utf8",
    "app.contract/base64url-decode-utf8",
    "app.contract/hmac-sha256-hex",
    "app.contract/jwt-sign",
    "app.contract/jwt-verify",
  ] {
    let query = calcit_raw(&[EXAMPLE_SNAPSHOT, "query", "def", target, "--format", "json"]);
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

  let js_check = calcit_raw(&["--entry", "js", EXAMPLE_SNAPSHOT, "js", "--check-only"]);
  assert!(
    js_check.status.success(),
    "js --check-only failed:\nstdout: {}\nstderr: {}",
    String::from_utf8_lossy(&js_check.stdout),
    String::from_utf8_lossy(&js_check.stderr)
  );

  let check_dir = tempfile::tempdir().expect("temp dir for wasi check-only");
  let wasi_check = calcit_raw(&[
    EXAMPLE_SNAPSHOT,
    "wasi",
    "--world",
    "http",
    "--emit-path",
    check_dir.path().to_str().expect("UTF-8 check_dir"),
    "--check-only",
  ]);
  assert!(
    wasi_check.status.success(),
    "wasi --world http --check-only failed:\nstdout: {}\nstderr: {}",
    String::from_utf8_lossy(&wasi_check.stdout),
    String::from_utf8_lossy(&wasi_check.stderr)
  );
  assert!(
    !check_dir.path().join("program.wasm").exists(),
    "check-only must not write program.wasm"
  );

  let emit_a = tempfile::tempdir().expect("emit dir A");
  let emit_b = tempfile::tempdir().expect("emit dir B");
  for dir in [&emit_a, &emit_b] {
    let built = calcit_raw(&[
      EXAMPLE_SNAPSHOT,
      "wasi",
      "--world",
      "http",
      "--emit-path",
      dir.path().to_str().expect("UTF-8 emit dir"),
    ]);
    assert!(
      built.status.success(),
      "wasi --world http build failed:\nstdout: {}\nstderr: {}",
      String::from_utf8_lossy(&built.stdout),
      String::from_utf8_lossy(&built.stderr)
    );
  }
  let wasm_a = fs::read(emit_a.path().join("program.wasm")).expect("read first program.wasm");
  let wasm_b = fs::read(emit_b.path().join("program.wasm")).expect("read second program.wasm");
  assert_eq!(wasm_a, wasm_b, "WASI HTTP Component output must be byte-deterministic");

  let engine = Engine::new(&Config::new()).expect("create Wasmtime engine");
  let component = Component::new(&engine, &wasm_a).expect("valid WASI 0.2.12 HTTP Component");
  let component_type = component.component_type();
  let imports = component_type.imports(&engine).map(|(name, _)| name).collect::<Vec<_>>();
  assert!(imports.contains(&"wasi:http/types@0.2.12"), "imports: {imports:?}");
  assert!(imports.contains(&"wasi:clocks/wall-clock@0.2.12"), "imports: {imports:?}");
  assert!(
    !imports.iter().any(|name| name.starts_with("wasi:http/outgoing-handler@")),
    "fullstack server without outbound requests must omit outgoing-handler: {imports:?}"
  );
  assert!(
    !imports.iter().any(|name| name.starts_with("wasi:filesystem/")),
    "fullstack server must omit unused filesystem imports: {imports:?}"
  );
  let exports = component_type.exports(&engine).map(|(name, _)| name).collect::<Vec<_>>();
  assert_eq!(exports, vec!["wasi:http/incoming-handler@0.2.12"]);
}

#[test]
fn contract_drift_fails_synchronously_on_both_js_and_wasi() {
  let drift_cases: [(&str, &str, &str, &[&str]); 3] = [
    (
      "rename-login-resp-token-field",
      "app.contract/LoginResp",
      "quote $ defstruct LoginResp (:ok? Bool) (:jwt String) (:username String) (:role String) (:expires-at UInt32)",
      &["E_UNKNOWN_STRUCT_FIELD", "E_DYNAMIC_NOMINAL_ARGUMENT"],
    ),
    (
      "remove-login-role-optionality",
      "app.contract/LoginReq",
      "quote $ defstruct LoginReq (:username String) (:password String) (:role String)",
      &["E_FN_ARG_TYPE_MISMATCH", "E_UNKNOWN_METHOD"],
    ),
    (
      "change-webhook-verified-type",
      "app.contract/WebhookVerifyResp",
      "quote $ defstruct WebhookVerifyResp (:verified String) (:digest String)",
      &["E_FN_ARG_TYPE_MISMATCH", "E_DYNAMIC_NOMINAL_ARGUMENT"],
    ),
  ];

  for (case_name, target_def, mutated_code, expected_codes) in drift_cases {
    let dir = tempfile::tempdir().expect("temp dir for contract drift case");
    let snapshot = dir.path().join("calcit.cirru");
    fs::copy(EXAMPLE_SNAPSHOT, &snapshot).expect("copy fullstack snapshot");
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

    let js_check = calcit_raw(&["--entry", "js", snapshot_str, "js", "--check-only"]);
    let js_combined = format!(
      "stdout:\n{}\nstderr:\n{}",
      String::from_utf8_lossy(&js_check.stdout),
      String::from_utf8_lossy(&js_check.stderr)
    );
    assert!(
      !js_check.status.success(),
      "{case_name}: js --check-only unexpectedly passed after contract drift\n{js_combined}"
    );
    assert!(
      expected_codes.iter().any(|code| js_combined.contains(code)),
      "{case_name}: expected one of {expected_codes:?} in js check output:\n{js_combined}"
    );

    let wasi_check = calcit_raw(&[snapshot_str, "wasi", "--world", "http", "--check-only"]);
    let wasi_combined = format!(
      "stdout:\n{}\nstderr:\n{}",
      String::from_utf8_lossy(&wasi_check.stdout),
      String::from_utf8_lossy(&wasi_check.stderr)
    );
    assert!(
      !wasi_check.status.success(),
      "{case_name}: wasi --world http --check-only unexpectedly passed after contract drift\n{wasi_combined}"
    );
    assert!(
      expected_codes.iter().any(|code| wasi_combined.contains(code)),
      "{case_name}: expected one of {expected_codes:?} in wasi check output:\n{wasi_combined}"
    );
  }
}

#[test]
fn live_wasmtime_serve_and_compiled_js_client_e2e_under_memory_cap() {
  let Some(wasmtime_cli) = find_tool("WASMTIME_CLI", "wasmtime", "/opt/homebrew/bin/wasmtime") else {
    assert!(
      !require_live_tools(),
      "CALCIT_WASI_REQUIRE_LIVE_TOOLS=1 is set, but `wasmtime` CLI was not found"
    );
    return;
  };
  let Some(node_cli) = find_tool("NODE_CLI", "node", "/opt/homebrew/bin/node") else {
    assert!(
      !require_live_tools(),
      "CALCIT_WASI_REQUIRE_LIVE_TOOLS=1 is set, but `node` CLI was not found"
    );
    return;
  };

  let js_temp = tempfile::tempdir().expect("temp dir for JS client");
  let js_out = setup_node_workspace(js_temp.path());
  let emit_js = calcit_raw(&[
    "--entry",
    "js",
    "--emit-path",
    js_out.to_str().expect("UTF-8 js_out"),
    EXAMPLE_SNAPSHOT,
    "js",
  ]);
  assert!(
    emit_js.status.success(),
    "js emit failed:\nstdout: {}\nstderr: {}",
    String::from_utf8_lossy(&emit_js.stdout),
    String::from_utf8_lossy(&emit_js.stderr)
  );
  let client_mjs = js_out.join("app.client.mjs");
  assert!(client_mjs.exists(), "missing emitted JS module {}", client_mjs.display());

  let wasi_temp = tempfile::tempdir().expect("temp dir for WASI server");
  let emit_wasi = calcit_raw(&[
    EXAMPLE_SNAPSHOT,
    "wasi",
    "--world",
    "http",
    "--emit-path",
    wasi_temp.path().to_str().expect("UTF-8 wasi_temp"),
  ]);
  assert!(
    emit_wasi.status.success(),
    "wasi emit failed:\nstdout: {}\nstderr: {}",
    String::from_utf8_lossy(&emit_wasi.stdout),
    String::from_utf8_lossy(&emit_wasi.stderr)
  );
  let wasm_path = wasi_temp.path().join("program.wasm");
  assert!(wasm_path.exists(), "missing emitted WASI component {}", wasm_path.display());

  let (_serve_guard, addr) = WasmtimeServeGuard::spawn(&wasmtime_cli, &wasm_path);
  let base_url = format!("http://{addr}");

  let smoke = Command::new(&node_cli)
    .arg(SMOKE_CLIENT_MJS)
    .arg(&base_url)
    .arg(&client_mjs)
    .output()
    .expect("run compiled JS client via smoke-client.mjs");
  assert!(
    smoke.status.success(),
    "smoke-client.mjs failed against {base_url}:\nstdout: {}\nstderr: {}",
    String::from_utf8_lossy(&smoke.stdout),
    String::from_utf8_lossy(&smoke.stderr)
  );
  let smoke_stdout = String::from_utf8_lossy(&smoke.stdout);
  assert!(
    smoke_stdout.contains("fullstack-smoke-ok:turns=12"),
    "unexpected smoke-client.mjs output:\n{smoke_stdout}"
  );

  // Also verify the default `main!` JS entrypoint against the live server.
  let main_smoke = Command::new(&node_cli)
    .arg("--input-type=module")
    .arg("--eval")
    .arg(
      r#"
import assert from "node:assert/strict";
import { pathToFileURL } from "node:url";

globalThis.__CALCIT_SERVER_URL__ = process.env.CALCIT_SERVER_URL;
const mod = await import(pathToFileURL(process.env.CALCIT_CLIENT_MJS).href);
await mod.main_$x_();
"#,
    )
    .env("CALCIT_SERVER_URL", &base_url)
    .env("CALCIT_CLIENT_MJS", &client_mjs)
    .output()
    .expect("run app.client main! against live server");
  assert!(
    main_smoke.status.success(),
    "app.client main! failed:\nstdout: {}\nstderr: {}",
    String::from_utf8_lossy(&main_smoke.stdout),
    String::from_utf8_lossy(&main_smoke.stderr)
  );
  assert!(
    String::from_utf8_lossy(&main_smoke.stdout).contains("fullstack-smoke-ok:turns=12"),
    "expected summary from main!, got:\n{}",
    String::from_utf8_lossy(&main_smoke.stdout)
  );
}
