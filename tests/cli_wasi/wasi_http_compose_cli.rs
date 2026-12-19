use std::collections::HashSet;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde_json::Value;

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
        "--max-concurrent-requests",
        "1",
        "--max-concurrent-connections",
        "1",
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

fn find_tool(name: &str, homebrew_fallback: &str) -> Option<PathBuf> {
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

fn find_wasmtime_cli() -> Option<PathBuf> {
  if let Some(cli) = std::env::var_os("WASMTIME_CLI") {
    return Some(PathBuf::from(cli));
  }
  find_tool("wasmtime", "/opt/homebrew/bin/wasmtime")
}

fn find_wasm_tools_cli() -> Option<PathBuf> {
  if let Some(cli) = std::env::var_os("WASM_TOOLS_CLI") {
    return Some(PathBuf::from(cli));
  }
  find_tool("wasm-tools", "/Users/chenyong/.cargo/bin/wasm-tools")
}

fn has_wasm32_unknown_unknown_target() -> bool {
  Command::new("rustup")
    .args(["target", "list", "--installed"])
    .output()
    .ok()
    .filter(|out| out.status.success())
    .is_some_and(|out| {
      String::from_utf8_lossy(&out.stdout)
        .lines()
        .any(|line| line.trim() == "wasm32-unknown-unknown")
    })
}

fn connect_with_retry(guard: &mut WasmtimeServeGuard, addr: SocketAddr) -> TcpStream {
  let deadline = Instant::now() + Duration::from_secs(10);
  loop {
    if let Some(status) = guard.child.try_wait().expect("poll wasmtime serve") {
      let output = guard.kill_and_collect_output();
      panic!("wasmtime serve exited early ({status}): {output}");
    }
    match TcpStream::connect_timeout(&addr, Duration::from_millis(100)) {
      Ok(stream) => return stream,
      Err(err) => {
        if Instant::now() >= deadline {
          panic!("timed out connecting to wasmtime serve at {addr}: {err}");
        }
        thread::sleep(Duration::from_millis(25));
      }
    }
  }
}

struct HttpReply {
  status: u16,
  headers: Vec<(String, String)>,
  body: Vec<u8>,
}

impl HttpReply {
  fn header(&self, name: &str) -> Option<&str> {
    let lower = name.to_ascii_lowercase();
    self.headers.iter().find(|(k, _)| k == &lower).map(|(_, v)| v.as_str())
  }

  fn json(&self) -> Value {
    serde_json::from_slice(&self.body).unwrap_or_else(|e| {
      panic!(
        "invalid JSON body (status {}): {e}: {:?}",
        self.status,
        String::from_utf8_lossy(&self.body)
      )
    })
  }
}

fn decode_chunked_bytes(raw: &[u8]) -> Vec<u8> {
  let mut rest = raw;
  let mut out = Vec::new();
  loop {
    let pos = rest
      .windows(2)
      .position(|w| w == b"\r\n")
      .unwrap_or_else(|| panic!("invalid chunked header in {} bytes", raw.len()));
    let size_line = std::str::from_utf8(&rest[..pos]).expect("ASCII chunk size");
    let size_hex = size_line.split(';').next().expect("chunk size").trim();
    let size = usize::from_str_radix(size_hex, 16).unwrap_or_else(|e| panic!("bad chunk size {size_hex:?}: {e}"));
    rest = &rest[pos + 2..];
    if size == 0 {
      loop {
        let line_end = rest
          .windows(2)
          .position(|w| w == b"\r\n")
          .unwrap_or_else(|| panic!("truncated chunked trailer section in {} bytes", raw.len()));
        if line_end == 0 {
          rest = &rest[2..];
          assert!(
            rest.is_empty(),
            "unexpected trailing bytes after chunked terminator: {} bytes",
            rest.len()
          );
          break;
        }
        rest = &rest[line_end + 2..];
      }
      break;
    }
    assert!(rest.len() >= size + 2, "truncated chunk of {size} bytes");
    out.extend_from_slice(&rest[..size]);
    assert_eq!(&rest[size..size + 2], b"\r\n", "missing CRLF after chunk");
    rest = &rest[size + 2..];
  }
  out
}

fn send_http(
  guard: &mut WasmtimeServeGuard,
  addr: SocketAddr,
  method: &str,
  path: &str,
  headers: &[(&str, &[u8])],
  body: &[u8],
) -> HttpReply {
  let mut req = Vec::new();
  write!(req, "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n").expect("write request line");
  for (name, value) in headers {
    write!(req, "{name}: ").expect("write header name");
    req.extend_from_slice(value);
    req.extend_from_slice(b"\r\n");
  }
  if !body.is_empty() {
    write!(req, "Content-Length: {}\r\n", body.len()).expect("write content-length");
  }
  req.extend_from_slice(b"\r\n");
  req.extend_from_slice(body);

  let mut stream = connect_with_retry(guard, addr);
  stream.set_read_timeout(Some(Duration::from_secs(10))).expect("set read timeout");
  stream.write_all(&req).expect("write HTTP request");
  stream.flush().expect("flush HTTP request");

  let mut response = Vec::new();
  let mut buf = [0u8; 8192];
  loop {
    match stream.read(&mut buf) {
      Ok(0) => break,
      Ok(n) => response.extend_from_slice(&buf[..n]),
      Err(err) if err.kind() == std::io::ErrorKind::ConnectionReset && !response.is_empty() => break,
      Err(err) => panic!("read HTTP response failed: {err:?}"),
    }
  }
  drop(stream);
  // Give `wasmtime serve`'s pooled WASIp2 worker task time to finish returning
  // from `incoming-handler::handle` and mark the instance available in
  // `ProxyHandler` (`worker_count > 0`) before the next sequential request
  // opens. Under CI CPU contention, Hyper can flush and close the TCP socket
  // right after `outgoing-body::finish` while the worker epilogue is still
  // completing, causing `ProxyHandler::handle` to spawn a fresh instance with
  // `X-Instance-Turn: 1`.
  thread::sleep(Duration::from_millis(20));

  let header_end = response.windows(4).position(|w| w == b"\r\n\r\n").expect("HTTP header separator");
  let head_text = std::str::from_utf8(&response[..header_end]).expect("UTF-8 HTTP response head");
  let raw_body = &response[header_end + 4..];

  let mut lines = head_text.split("\r\n");
  let status_line = lines.next().expect("HTTP status line");
  let status = status_line
    .split_whitespace()
    .nth(1)
    .and_then(|code| code.parse::<u16>().ok())
    .expect("numeric HTTP status");

  let mut parsed_headers = Vec::new();
  let mut is_chunked = false;
  let mut content_length: Option<usize> = None;
  for line in lines {
    if let Some((name, value)) = line.split_once(':') {
      let lower_name = name.trim().to_ascii_lowercase();
      let trimmed_val = value.trim().to_owned();
      if lower_name == "transfer-encoding" && trimmed_val.to_ascii_lowercase().contains("chunked") {
        is_chunked = true;
      } else if lower_name == "content-length" {
        content_length = trimmed_val.parse::<usize>().ok();
      }
      parsed_headers.push((lower_name, trimmed_val));
    }
  }

  let parsed_body = if method == "HEAD" || status == 204 || status == 304 {
    Vec::new()
  } else if is_chunked {
    decode_chunked_bytes(raw_body)
  } else if let Some(len) = content_length {
    assert_eq!(raw_body.len(), len, "HTTP body length mismatch");
    raw_body.to_vec()
  } else {
    raw_body.to_vec()
  };

  HttpReply {
    status,
    headers: parsed_headers,
    body: parsed_body,
  }
}

fn inspect_wasm_imports_and_exports(wasm_bytes: &[u8]) -> (HashSet<(String, String)>, HashSet<String>) {
  let mut imports = HashSet::new();
  let mut exports = HashSet::new();
  let mut validator = wasmparser::Validator::new();
  validator.validate_all(wasm_bytes).expect("core module must validate");
  for payload in wasmparser::Parser::new(0).parse_all(wasm_bytes) {
    match payload.expect("parse core WASM payload") {
      wasmparser::Payload::ImportSection(reader) => {
        for item in reader.into_imports() {
          let import = item.expect("import entry");
          imports.insert((import.module.to_owned(), import.name.to_owned()));
        }
      }
      wasmparser::Payload::ExportSection(reader) => {
        for export in reader {
          let export = export.expect("export entry");
          exports.insert(export.name.to_owned());
        }
      }
      _ => {}
    }
  }
  (imports, exports)
}

#[test]
fn emit_core_validates_world_constraints_and_emits_composable_core_modules() {
  let tmp = tempfile::tempdir().expect("temp dir");
  let compose_snapshot = Path::new("examples/wasi-http-compose-rust/calcit.cirru");

  // 1. --emit-core rejects native boundary and core WASM target.
  let native_err = calcit_emit(
    &[compose_snapshot.to_str().unwrap(), "wasi", "--boundary", "native", "--emit-core"],
    tmp.path(),
  );
  assert!(!native_err.status.success());
  let native_stderr = String::from_utf8_lossy(&native_err.stderr);
  assert!(native_stderr.contains("E_WASM_TARGET"), "{native_stderr}");

  let wasm_err = calcit_raw(&[compose_snapshot.to_str().unwrap(), "wasm", "--emit-core"]);
  assert!(!wasm_err.status.success());
  let wasm_stderr = String::from_utf8_lossy(&wasm_err.stderr);
  assert!(wasm_stderr.contains("--emit-core"), "{wasm_stderr}");

  // 2a. Valid WIT custom import (`demo:crypto/signer@0.1.0`) without `--emit-core` now auto-assembles
  //     a validated Component directly on `--world http`.
  let direct_comp_dir = tmp.path().join("http-direct-component");
  let direct_comp_ok = calcit_emit(&[compose_snapshot.to_str().unwrap(), "wasi", "--world", "http"], &direct_comp_dir);
  assert!(
    direct_comp_ok.status.success(),
    "expected auto-assembled Component on --world http, got:\n{}",
    String::from_utf8_lossy(&direct_comp_ok.stderr)
  );
  let direct_comp_bytes = fs::read(direct_comp_dir.join("program.wasm")).expect("read auto-assembled component");
  assert!(
    wasmparser::Parser::is_component(&direct_comp_bytes),
    "expected WebAssembly Component from automatic WIT world assembly"
  );
  let direct_engine = wasmtime::Engine::default();
  let direct_component =
    wasmtime::component::Component::new(&direct_engine, &direct_comp_bytes).expect("auto-assembled component must validate");
  let direct_comp_ty = direct_component.component_type();
  let direct_imports: Vec<&str> = direct_comp_ty.imports(&direct_engine).map(|(n, _)| n).collect();
  let direct_exports: Vec<&str> = direct_comp_ty.exports(&direct_engine).map(|(n, _)| n).collect();
  assert!(
    direct_imports.contains(&"demo:crypto/signer@0.1.0"),
    "auto-assembled component must import demo:crypto/signer@0.1.0: {direct_imports:?}"
  );
  assert_eq!(direct_exports, vec!["wasi:http/incoming-handler@0.2.12"]);

  // 2b. Non-WIT module names without `--emit-core` on `--world http` still fail with E_WASM_CAPABILITY and `--emit-core` hint.
  let non_wit_http = tmp.path().join("non-wit-http.cirru");
  fs::write(
    &non_wit_http,
    r#"
{}
  :about "|test snapshot"
  :package |app
  :entries $ {} $ :default
    {} (:description "|non-wit import in http check") (:init-fn 'app.main/handle) (:mode :native) (:reload-fn 'app.main/reload!) (:target :wasm)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'app.main
    %{} 'FileEntry
      :defs $ {}
        'raw-call $ %{} 'CodeEntry (:doc |) (:code $ quote $ defwasm-import raw-call (x) |raw_host |call) (:examples $ [])
          :schema $ quote $ Fn String (-> String)
        'handle $ %{} 'CodeEntry (:doc |) (:code $ quote $ defn handle (req) (Result :ok (HttpResponse :status 200 :headers ([]) :body (HttpBody :text (raw-call (:path req)))))) (:examples $ [])
          :schema $ quote $ Fn HttpRequest (-> (Result HttpResponse String))
        'reload! $ %{} 'CodeEntry (:doc |) (:code $ quote $ defn reload! () &unit) (:examples $ [])
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |) (:code $ quote $ ns app.main)
"#,
  )
  .expect("write non-wit-http snapshot");
  let without_emit_core = calcit_emit(&[non_wit_http.to_str().unwrap(), "wasi", "--world", "http"], tmp.path());
  assert!(!without_emit_core.status.success());
  let without_stderr = String::from_utf8_lossy(&without_emit_core.stderr);
  assert!(without_stderr.contains("E_WASM_CAPABILITY"), "{without_stderr}");
  assert!(without_stderr.contains("--emit-core"), "{without_stderr}");

  // 3. Passing --world http --emit-core emits a raw core module (not component) importing demo:crypto/signer@0.1.0.
  let http_core_dir = tmp.path().join("http-core");
  let http_core_ok = calcit_emit(
    &[compose_snapshot.to_str().unwrap(), "wasi", "--world", "http", "--emit-core"],
    &http_core_dir,
  );
  assert!(http_core_ok.status.success(), "{}", String::from_utf8_lossy(&http_core_ok.stderr));
  let http_core_bytes = fs::read(http_core_dir.join("program.wasm")).expect("read emitted HTTP core module");
  assert!(wasmparser::Parser::is_core_wasm(&http_core_bytes), "expected core wasm module");
  let (http_imports, http_exports) = inspect_wasm_imports_and_exports(&http_core_bytes);
  assert!(http_imports.contains(&("demo:crypto/signer@0.1.0".into(), "sha256-bytes".into())));
  assert!(http_imports.contains(&("demo:crypto/signer@0.1.0".into(), "sha256-raw".into())));
  assert!(http_imports.contains(&("demo:crypto/signer@0.1.0".into(), "sha256-text".into())));
  assert!(http_imports.contains(&("demo:crypto/signer@0.1.0".into(), "hmac-sha256-hex".into())));
  assert!(http_imports.contains(&("demo:crypto/signer@0.1.0".into(), "verify-hmac-sha256".into())));
  assert!(http_exports.contains("wasi:http/incoming-handler@0.2.12#handle"));
  assert!(http_exports.contains("cabi_realloc"));
  assert!(http_exports.contains("memory"));

  // 4. Write minimal snapshots testing async/reserved rules for --emit-core under --world http and --world command.
  let async_http = tmp.path().join("async-http.cirru");
  fs::write(
    &async_http,
    r#"
{}
  :about "|test snapshot"
  :package |app
  :entries $ {} $ :default
    {} (:description "|async import in http check") (:init-fn 'app.main/handle) (:mode :native) (:reload-fn 'app.main/reload!) (:target :wasm)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'app.main
    %{} 'FileEntry
      :defs $ {}
        'ext-async $ %{} 'CodeEntry (:doc |) (:code $ quote $ defwasm-import ext-async (x) |demo:async/svc@0.1.0 |run) (:examples $ [])
          :schema $ quote $ Fn String (-> String) (:async)
        'handle $ %{} 'CodeEntry (:doc |) (:code $ quote $ defn handle (req) (do (ext-async (:path req)) (Result :ok (HttpResponse :status 200 :headers ([]) :body (HttpBody :text |ok))))) (:examples $ [])
          :schema $ quote $ Fn HttpRequest (-> (Result HttpResponse String))
        'reload! $ %{} 'CodeEntry (:doc |) (:code $ quote $ defn reload! () &unit) (:examples $ [])
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |) (:code $ quote $ ns app.main)
"#,
  )
  .expect("write async-http snapshot");
  let async_http_err = calcit_emit(
    &[async_http.to_str().unwrap(), "wasi", "--world", "http", "--emit-core"],
    tmp.path(),
  );
  assert!(!async_http_err.status.success());
  let async_http_stderr = String::from_utf8_lossy(&async_http_err.stderr);
  assert!(async_http_stderr.contains("E_WASI_HTTP"), "{async_http_stderr}");

  let reserved_http = tmp.path().join("reserved-http.cirru");
  fs::write(
    &reserved_http,
    r#"
{}
  :about "|test snapshot"
  :package |app
  :entries $ {} $ :default
    {} (:description "|reserved namespace in http check") (:init-fn 'app.main/handle) (:mode :native) (:reload-fn 'app.main/reload!) (:target :wasm)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'app.main
    %{} 'FileEntry
      :defs $ {}
        'bad-http $ %{} 'CodeEntry (:doc |) (:code $ quote $ defwasm-import bad-http (x) |wasi:http/types@0.2.12 |hack) (:examples $ [])
          :schema $ quote $ Fn String (-> String)
        'handle $ %{} 'CodeEntry (:doc |) (:code $ quote $ defn handle (req) (Result :ok (HttpResponse :status 200 :headers ([]) :body (HttpBody :text (bad-http (:path req)))))) (:examples $ [])
          :schema $ quote $ Fn HttpRequest (-> (Result HttpResponse String))
        'reload! $ %{} 'CodeEntry (:doc |) (:code $ quote $ defn reload! () &unit) (:examples $ [])
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |) (:code $ quote $ ns app.main)
"#,
  )
  .expect("write reserved-http snapshot");
  let reserved_http_err = calcit_emit(
    &[reserved_http.to_str().unwrap(), "wasi", "--world", "http", "--emit-core"],
    tmp.path(),
  );
  assert!(!reserved_http_err.status.success());
  let reserved_http_stderr = String::from_utf8_lossy(&reserved_http_err.stderr);
  assert!(reserved_http_stderr.contains("E_WASI_HTTP"), "{reserved_http_stderr}");

  // 5. Command world: rejects custom import without --emit-core, rejects reserved wasi:cli/* with --emit-core,
  //    and emits valid stackful core module for async custom defwasm-import with --emit-core.
  let cmd_custom = tmp.path().join("cmd-custom.cirru");
  fs::write(
    &cmd_custom,
    r#"
{}
  :about "|test snapshot"
  :package |app
  :entries $ {} $ :default
    {} (:description "|custom async import on command") (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/main!) (:target :wasm)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'app.main
    %{} 'FileEntry
      :defs $ {}
        'fetch-msg $ %{} 'CodeEntry (:doc |) (:code $ quote $ defwasm-import fetch-msg (name) |demo:greeter/api@0.1.0 |greet) (:examples $ [])
          :schema $ quote $ Fn String (-> String) (:async)
        'main! $ %{} 'CodeEntry (:doc |) (:code $ quote $ defn main! () (do (fetch-msg |world) &unit)) (:examples $ [])
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |) (:code $ quote $ ns app.main)
"#,
  )
  .expect("write cmd-custom snapshot");

  let cmd_without_emit_core = calcit_emit(&[cmd_custom.to_str().unwrap(), "wasi"], tmp.path());
  assert!(!cmd_without_emit_core.status.success());
  let cmd_without_stderr = String::from_utf8_lossy(&cmd_without_emit_core.stderr);
  assert!(cmd_without_stderr.contains("E_WASM_CAPABILITY"), "{cmd_without_stderr}");
  assert!(cmd_without_stderr.contains("--emit-core"), "{cmd_without_stderr}");

  let cmd_core_dir = tmp.path().join("cmd-core");
  let cmd_core_ok = calcit_emit(&[cmd_custom.to_str().unwrap(), "wasi", "--emit-core"], &cmd_core_dir);
  assert!(cmd_core_ok.status.success(), "{}", String::from_utf8_lossy(&cmd_core_ok.stderr));
  let cmd_core_bytes = fs::read(cmd_core_dir.join("program.wasm")).expect("read command core wasm");
  assert!(wasmparser::Parser::is_core_wasm(&cmd_core_bytes));
  let (cmd_imports, cmd_exports) = inspect_wasm_imports_and_exports(&cmd_core_bytes);
  assert!(cmd_imports.contains(&("demo:greeter/api@0.1.0".into(), "[async-lower]greet".into())));
  assert!(cmd_exports.contains("[async-lift-stackful]wasi:cli/run@0.3.1#run"));

  let cmd_reserved = tmp.path().join("cmd-reserved.cirru");
  fs::write(
    &cmd_reserved,
    r#"
{}
  :about "|test snapshot"
  :package |app
  :entries $ {} $ :default
    {} (:description "|reserved namespace in command") (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/main!) (:target :wasm)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'app.main
    %{} 'FileEntry
      :defs $ {}
        'bad-cmd $ %{} 'CodeEntry (:doc |) (:code $ quote $ defwasm-import bad-cmd () |wasi:cli/stdout@0.3.1 |hack) (:examples $ [])
          :schema $ quote $ Fn (-> Unit)
        'main! $ %{} 'CodeEntry (:doc |) (:code $ quote $ defn main! () (bad-cmd)) (:examples $ [])
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |) (:code $ quote $ ns app.main)
"#,
  )
  .expect("write cmd-reserved snapshot");
  let cmd_reserved_err = calcit_emit(&[cmd_reserved.to_str().unwrap(), "wasi", "--emit-core"], tmp.path());
  assert!(!cmd_reserved_err.status.success());
  let cmd_reserved_stderr = String::from_utf8_lossy(&cmd_reserved_err.stderr);
  assert!(cmd_reserved_stderr.contains("E_WASI_COMMAND"), "{cmd_reserved_stderr}");

  let cmd_reserved_export = tmp.path().join("cmd-reserved-export.cirru");
  fs::write(
    &cmd_reserved_export,
    r#"
{}
  :about "|test snapshot"
  :package |app
  :entries $ {} $ :default
    {} (:description "|reserved export-side namespace in command") (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/main!) (:target :wasm)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'app.main
    %{} 'FileEntry
      :defs $ {}
        'bad-task-ret $ %{} 'CodeEntry (:doc |) (:code $ quote $ defwasm-import bad-task-ret (status) |[export]wasi:cli/run@0.3.1 |[task-return]run) (:examples $ [])
          :schema $ quote $ Fn UInt32 (-> Unit)
        'main! $ %{} 'CodeEntry (:doc |) (:code $ quote $ defn main! () (match (number->uint32 0) ((:ok n) (bad-task-ret n)) ((:err _e) &unit))) (:examples $ [])
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |) (:code $ quote $ ns app.main)
"#,
  )
  .expect("write cmd-reserved-export snapshot");
  let cmd_reserved_export_err = calcit_emit(&[cmd_reserved_export.to_str().unwrap(), "wasi", "--emit-core"], tmp.path());
  assert!(!cmd_reserved_export_err.status.success());
  let cmd_reserved_export_stderr = String::from_utf8_lossy(&cmd_reserved_export_err.stderr);
  assert!(
    cmd_reserved_export_stderr.contains("E_WASI_COMMAND"),
    "{cmd_reserved_export_stderr}"
  );
}

#[test]
fn composed_rust_signer_and_calcit_http_service_runs_live_on_wasmtime_serve() {
  let snapshot = "examples/wasi-http-compose-rust/calcit.cirru";

  // 1. Run pure Static Core checks, native :unit tests, and --emit-core --check-only.
  let static_check = calcit_raw(&[snapshot, "--check-only", "--ns", "app.crypto-router", "--static-core"]);
  assert!(
    static_check.status.success(),
    "static-core check failed: {}",
    String::from_utf8_lossy(&static_check.stderr)
  );

  let unit_tests = calcit_raw(&[snapshot, "test", "--tag", "unit", "--require-match"]);
  assert!(
    unit_tests.status.success(),
    "native :unit tests failed: {}",
    String::from_utf8_lossy(&unit_tests.stderr)
  );

  let wasi_check = calcit_raw(&[snapshot, "wasi", "--world", "http", "--emit-core", "--check-only"]);
  assert!(
    wasi_check.status.success(),
    "wasi --emit-core --check-only failed: {}",
    String::from_utf8_lossy(&wasi_check.stderr)
  );

  // 2. Execute pure-Rust signer unit tests as part of the integration suite.
  let work = tempfile::tempdir().expect("compose work dir");
  let rust_target = work.path().join("rust-target");
  let signer_unit = Command::new("cargo")
    .args([
      "test",
      "--manifest-path",
      "examples/wasi-http-compose-rust/signer/Cargo.toml",
      "--target-dir",
    ])
    .arg(&rust_target)
    .output()
    .expect("run Rust signer unit tests");
  assert!(
    signer_unit.status.success(),
    "signer unit tests failed: {}",
    String::from_utf8_lossy(&signer_unit.stderr)
  );

  let require_live_tools = std::env::var("CALCIT_WASI_REQUIRE_LIVE_TOOLS").ok().as_deref() == Some("1");
  let Some(wasm_tools) = find_wasm_tools_cli() else {
    if require_live_tools {
      panic!("CALCIT_WASI_REQUIRE_LIVE_TOOLS=1 requires `wasm-tools` CLI to be available");
    }
    return;
  };
  let Some(wasmtime) = find_wasmtime_cli() else {
    if require_live_tools {
      panic!("CALCIT_WASI_REQUIRE_LIVE_TOOLS=1 requires `wasmtime` CLI to be available");
    }
    return;
  };
  if !has_wasm32_unknown_unknown_target() {
    if require_live_tools {
      panic!("CALCIT_WASI_REQUIRE_LIVE_TOOLS=1 requires rustup target `wasm32-unknown-unknown`");
    }
    return;
  }

  // 3. Build Rust signer Component.
  let signer_build = Command::new("cargo")
    .args([
      "build",
      "--manifest-path",
      "examples/wasi-http-compose-rust/signer/Cargo.toml",
      "--release",
      "--target",
      "wasm32-unknown-unknown",
      "--target-dir",
    ])
    .arg(&rust_target)
    .output()
    .expect("build Rust signer wasm32");
  assert!(
    signer_build.status.success(),
    "signer build failed: {}",
    String::from_utf8_lossy(&signer_build.stderr)
  );

  let deps_dir = work.path().join("deps");
  fs::create_dir_all(&deps_dir).expect("deps dir");
  let signer_core_embedded = work.path().join("signer.embedded.wasm");
  let signer_component = deps_dir.join("signer.wasm");

  let embed_signer = Command::new(&wasm_tools)
    .args([
      "component",
      "embed",
      "examples/wasi-http-compose-rust/wit/deps/crypto/crypto.wit",
      "--world",
      "provider",
    ])
    .arg(rust_target.join("wasm32-unknown-unknown/release/demo_crypto_signer.wasm"))
    .arg("-o")
    .arg(&signer_core_embedded)
    .output()
    .expect("embed signer WIT");
  assert!(
    embed_signer.status.success(),
    "embed signer failed: {}",
    String::from_utf8_lossy(&embed_signer.stderr)
  );

  let new_signer = Command::new(&wasm_tools)
    .args(["component", "new"])
    .arg(&signer_core_embedded)
    .arg("-o")
    .arg(&signer_component)
    .output()
    .expect("new signer component");
  assert!(
    new_signer.status.success(),
    "new signer failed: {}",
    String::from_utf8_lossy(&new_signer.stderr)
  );

  // 4. Emit Calcit WASI HTTP core module, embed service WIT, and compose both Components.
  let calcit_dir = work.path().join("calcit-core");
  let emit_calcit = calcit_emit(&[snapshot, "wasi", "--world", "http", "--emit-core"], &calcit_dir);
  assert!(
    emit_calcit.status.success(),
    "calcit emit-core failed: {}",
    String::from_utf8_lossy(&emit_calcit.stderr)
  );

  let svc_core_embedded = work.path().join("service.embedded.wasm");
  let svc_component = work.path().join("service.wasm");
  let composed_component = work.path().join("composed.wasm");

  let embed_svc = Command::new(&wasm_tools)
    .args(["component", "embed", "examples/wasi-http-compose-rust/wit", "--world", "service"])
    .arg(calcit_dir.join("program.wasm"))
    .arg("-o")
    .arg(&svc_core_embedded)
    .output()
    .expect("embed service WIT");
  assert!(
    embed_svc.status.success(),
    "embed service failed: {}",
    String::from_utf8_lossy(&embed_svc.stderr)
  );

  let new_svc = Command::new(&wasm_tools)
    .args(["component", "new"])
    .arg(&svc_core_embedded)
    .arg("-o")
    .arg(&svc_component)
    .output()
    .expect("new service component");
  assert!(
    new_svc.status.success(),
    "new service failed: {}",
    String::from_utf8_lossy(&new_svc.stderr)
  );

  let compose = Command::new(&wasm_tools)
    .arg("compose")
    .arg(&svc_component)
    .arg("-d")
    .arg(&signer_component)
    .arg("-o")
    .arg(&composed_component)
    .output()
    .expect("compose components");
  assert!(
    compose.status.success(),
    "compose failed: {}",
    String::from_utf8_lossy(&compose.stderr)
  );

  let validate = Command::new(&wasm_tools)
    .args(["validate", "--features", "all"])
    .arg(&composed_component)
    .output()
    .expect("validate composed component");
  assert!(
    validate.status.success(),
    "validate composed component failed: {}",
    String::from_utf8_lossy(&validate.stderr)
  );

  // 4b. Verify the directly auto-assembled `calcit wasi --world http` Component (without `--emit-core`
  //     or handwritten WIT) also composes cleanly with the Rust `signer` provider and validates.
  let direct_svc = work.path().join("direct-service.wasm");
  let emit_direct = calcit_raw(&[
    snapshot,
    "wasi",
    "--world",
    "http",
    "--output",
    direct_svc.to_str().expect("utf8 direct svc"),
  ]);
  assert!(
    emit_direct.status.success(),
    "direct auto-assembled wasi --world http failed: {}",
    String::from_utf8_lossy(&emit_direct.stderr)
  );
  let direct_composed = work.path().join("direct-composed.wasm");
  let compose_direct = Command::new(&wasm_tools)
    .arg("compose")
    .arg(&direct_svc)
    .arg("-d")
    .arg(&signer_component)
    .arg("-o")
    .arg(&direct_composed)
    .output()
    .expect("compose direct auto-assembled service");
  assert!(
    compose_direct.status.success(),
    "compose direct auto-assembled service failed: {}",
    String::from_utf8_lossy(&compose_direct.stderr)
  );
  let validate_direct = Command::new(&wasm_tools)
    .args(["validate", "--features", "all"])
    .arg(&direct_composed)
    .output()
    .expect("validate direct composed component");
  assert!(
    validate_direct.status.success(),
    "validate direct composed component failed: {}",
    String::from_utf8_lossy(&validate_direct.stderr)
  );

  // 5. Run live `wasmtime serve --addr 127.0.0.1:0` under 8 MiB memory cap and verify all routes + instance reuse.
  let (mut guard, addr) = WasmtimeServeGuard::spawn(&wasmtime, &composed_component);

  let mut last_turn = 0u64;
  let assert_next_turn = |reply: &HttpReply, prev: &mut u64| -> u64 {
    let raw = reply
      .header("x-instance-turn")
      .expect("response must include X-Instance-Turn header");
    let turn = raw
      .parse::<u64>()
      .unwrap_or_else(|e| panic!("invalid X-Instance-Turn {raw:?}: {e}"));
    assert!(turn > *prev, "expected strictly increasing X-Instance-Turn > {prev}, got {turn}");
    *prev = turn;
    turn
  };

  let r_health = send_http(&mut guard, addr, "GET", "/health", &[], b"");
  assert_eq!(r_health.status, 200);
  assert_eq!(r_health.json()["ok"], Value::Bool(true));
  assert_next_turn(&r_health, &mut last_turn);

  let r_health_query = send_http(&mut guard, addr, "GET", "/health?probe=1", &[], b"");
  assert_eq!(r_health_query.status, 200);
  assert_eq!(r_health_query.json()["ok"], Value::Bool(true));
  assert_next_turn(&r_health_query, &mut last_turn);

  // FIPS 180-4 SHA-256("abc") via String -> DigestInfo struct return.
  let r_hash_abc = send_http(&mut guard, addr, "POST", "/api/hash?fmt=json", &[], b"abc");
  assert_eq!(r_hash_abc.status, 200);
  let hash_abc_json = r_hash_abc.json();
  assert_eq!(hash_abc_json["algorithm"], "sha256");
  assert_eq!(
    hash_abc_json["hex"],
    "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
  );
  assert_next_turn(&r_hash_abc, &mut last_turn);

  // Empty body SHA-256("")
  let r_hash_empty = send_http(&mut guard, addr, "POST", "/api/hash", &[], b"");
  assert_eq!(r_hash_empty.status, 200);
  assert_eq!(
    r_hash_empty.json()["hex"],
    "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
  );
  assert_next_turn(&r_hash_empty, &mut last_turn);

  // Raw non-UTF-8 binary Buffer SHA-256([0x00, 0xff, 0x41]) via Buffer -> DigestInfo struct return.
  let r_hash_bin = send_http(&mut guard, addr, "POST", "/api/hash", &[], &[0x00, 0xff, 0x41]);
  assert_eq!(r_hash_bin.status, 200);
  assert_eq!(
    r_hash_bin.json()["hex"],
    "a90a10503fbfc95789ff38a1bb5039cb71869ab9c0eb1cb51c4a9099f2933c6b"
  );
  assert_next_turn(&r_hash_bin, &mut last_turn);

  // Raw non-UTF-8 binary return across Rust->Calcit component boundary (Buffer -> Buffer -> HttpBody :bytes).
  let expected_raw_digest: [u8; 32] = [
    0xa9, 0x0a, 0x10, 0x50, 0x3f, 0xbf, 0xc9, 0x57, 0x89, 0xff, 0x38, 0xa1, 0xbb, 0x50, 0x39, 0xcb, 0x71, 0x86, 0x9a, 0xb9, 0xc0, 0xeb,
    0x1c, 0xb5, 0x1c, 0x4a, 0x90, 0x99, 0xf2, 0x93, 0x3c, 0x6b,
  ];
  let r_hash_raw = send_http(&mut guard, addr, "POST", "/api/hash/raw?mode=raw", &[], &[0x00, 0xff, 0x41]);
  assert_eq!(r_hash_raw.status, 200);
  assert_eq!(r_hash_raw.header("content-type"), Some("application/octet-stream"));
  assert!(std::str::from_utf8(&r_hash_raw.body).is_err(), "expected non-UTF-8 binary digest");
  assert_eq!(r_hash_raw.body.as_slice(), &expected_raw_digest);
  assert_next_turn(&r_hash_raw, &mut last_turn);

  let r_hash_raw_text = send_http(&mut guard, addr, "POST", "/api/hash/raw", &[], b"abc");
  assert_eq!(r_hash_raw_text.status, 400);
  assert_eq!(r_hash_raw_text.json()["code"], "expected_binary_body");
  assert_next_turn(&r_hash_raw_text, &mut last_turn);

  // RFC 4231 Test Case 2 HMAC-SHA256("Jefe", "what do ya want for nothing?").
  let r_sign = send_http(
    &mut guard,
    addr,
    "POST",
    "/api/webhook/sign",
    &[("X-Webhook-Secret", b"Jefe")],
    b"what do ya want for nothing?",
  );
  assert_eq!(r_sign.status, 200);
  let sign_json = r_sign.json();
  assert_eq!(sign_json["algorithm"], "hmac-sha256");
  assert_eq!(
    sign_json["signature"],
    "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
  );
  assert_next_turn(&r_sign, &mut last_turn);

  // Case-insensitive header verification (valid vs tampered -> 200 with verified true vs false).
  let r_verify_ok = send_http(
    &mut guard,
    addr,
    "POST",
    "/api/webhook/verify",
    &[
      ("x-webhook-secret", b"Jefe"),
      (
        "X-SIGNATURE-256",
        b"5BDCC146BF60754E6A042426089575C75A003F089D2739839DEC58B964EC3843",
      ),
    ],
    b"what do ya want for nothing?",
  );
  assert_eq!(r_verify_ok.status, 200);
  assert_eq!(r_verify_ok.json()["verified"], Value::Bool(true));
  assert_next_turn(&r_verify_ok, &mut last_turn);

  let r_verify_bad = send_http(
    &mut guard,
    addr,
    "POST",
    "/api/webhook/verify",
    &[
      ("x-webhook-secret", b"Jefe"),
      (
        "x-signature-256",
        b"5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843",
      ),
    ],
    b"tampered payload",
  );
  assert_eq!(r_verify_bad.status, 200);
  assert_eq!(r_verify_bad.json()["verified"], Value::Bool(false));
  assert_next_turn(&r_verify_bad, &mut last_turn);

  // Missing header -> 400; wrong method -> 405 + Allow; unknown route -> 404.
  let r_missing_secret = send_http(&mut guard, addr, "POST", "/api/webhook/sign", &[], b"hello");
  assert_eq!(r_missing_secret.status, 400);
  assert_eq!(r_missing_secret.json()["code"], "missing_secret");
  assert_next_turn(&r_missing_secret, &mut last_turn);

  let r_405 = send_http(&mut guard, addr, "GET", "/api/hash", &[], b"");
  assert_eq!(r_405.status, 405);
  assert_eq!(r_405.header("allow"), Some("POST"));
  assert_next_turn(&r_405, &mut last_turn);

  let r_404 = send_http(&mut guard, addr, "GET", "/missing", &[], b"");
  assert_eq!(r_404.status, 404);
  assert_eq!(r_404.json()["code"], "not_found");
  assert_next_turn(&r_404, &mut last_turn);

  // Multi-turn stability across repeated composed cross-component calls under 8 MiB memory cap.
  // Verify X-Instance-Turn increments strictly on every turn to prove single-instance reuse.
  let turn_before_loop = last_turn;
  for turn in 0..20 {
    let payload = format!("turn-{turn}-webhook-body");
    let r_turn_sign = send_http(
      &mut guard,
      addr,
      "POST",
      "/api/webhook/sign",
      &[("X-Webhook-Secret", b"loop-secret")],
      payload.as_bytes(),
    );
    assert_eq!(r_turn_sign.status, 200);
    assert_next_turn(&r_turn_sign, &mut last_turn);
    let sig = r_turn_sign.json()["signature"].as_str().expect("hex signature").to_owned();

    let r_turn_verify = send_http(
      &mut guard,
      addr,
      "POST",
      "/api/webhook/verify",
      &[("X-Webhook-Secret", b"loop-secret"), ("X-Signature-256", sig.as_bytes())],
      payload.as_bytes(),
    );
    assert_eq!(r_turn_verify.status, 200);
    assert_eq!(r_turn_verify.json()["verified"], Value::Bool(true));
    assert_next_turn(&r_turn_verify, &mut last_turn);
  }
  assert_eq!(
    last_turn,
    turn_before_loop + 40,
    "expected 40 monotonic turns on one reused instance"
  );

  let _output = guard.kill_and_collect_output();
}

#[test]
fn decode_chunked_bytes_accepts_complete_terminator_and_trailers() {
  assert_eq!(decode_chunked_bytes(b"b\r\n{\"ok\":true}\r\n0\r\n\r\n"), br#"{"ok":true}"#);
  assert_eq!(decode_chunked_bytes(b"4\r\nping\r\n0\r\nX-Trailer: done\r\n\r\n"), b"ping");
}

#[test]
#[should_panic(expected = "truncated chunked trailer section")]
fn decode_chunked_bytes_rejects_truncated_zero_chunk() {
  let _ = decode_chunked_bytes(b"b\r\n{\"ok\":true}\r\n0\r\n");
}
