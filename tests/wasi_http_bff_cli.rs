#![cfg(feature = "wasm")]

use std::collections::VecDeque;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::thread;
use std::time::{Duration, Instant};

use calcit_bindgen::COMPONENT_FILE;
use serde_json::Value;
use wasmtime::component::{Component, Destination, Linker, StreamProducer, StreamReader, StreamResult, Val, VecBuffer};
use wasmtime::{Config, Engine, Store, StoreContextMut, StoreLimits, StoreLimitsBuilder};

const EIGHT_MIB: usize = 8 * 1024 * 1024;

struct WasmtimeServeGuard {
  child: Child,
  stdout_buf: Arc<Mutex<String>>,
  stderr_buf: Arc<Mutex<String>>,
  stdout_thread: Option<thread::JoinHandle<()>>,
  stderr_thread: Option<thread::JoinHandle<()>>,
}

impl WasmtimeServeGuard {
  fn spawn(wasmtime_cli: &Path, wasm_path: &Path, extra_args: &[&str]) -> (Self, SocketAddr) {
    let mut cmd = Command::new(wasmtime_cli);
    cmd.arg("serve");
    cmd.args(["-Scli=y"]);
    cmd.args(extra_args);
    cmd.args([
      "--addr",
      "127.0.0.1:0",
      "--max-instance-reuse-count",
      "64",
      "--idle-instance-timeout",
      "60s",
      "-W",
      "max-memory-size=8388608",
    ]);
    cmd.arg(wasm_path);
    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::piped());

    let mut child = cmd.spawn().expect("spawn wasmtime serve");
    let stdout = child.stdout.take().expect("piped wasmtime serve stdout");
    let stderr = child.stderr.take().expect("piped wasmtime serve stderr");
    let stdout_buf = Arc::new(Mutex::new(String::new()));
    let stderr_buf = Arc::new(Mutex::new(String::new()));
    let stdout_buf_writer = Arc::clone(&stdout_buf);
    let stderr_buf_writer = Arc::clone(&stderr_buf);
    let stdout_thread = thread::spawn(move || {
      let mut reader = BufReader::new(stdout);
      let mut chunk = [0u8; 4096];
      loop {
        match reader.read(&mut chunk) {
          Ok(0) | Err(_) => break,
          Ok(n) => {
            let text = String::from_utf8_lossy(&chunk[..n]);
            stdout_buf_writer.lock().expect("stdout lock").push_str(&text);
          }
        }
      }
    });
    let stderr_thread = thread::spawn(move || {
      let mut reader = BufReader::new(stderr);
      let mut chunk = [0u8; 4096];
      loop {
        match reader.read(&mut chunk) {
          Ok(0) | Err(_) => break,
          Ok(n) => {
            let text = String::from_utf8_lossy(&chunk[..n]);
            stderr_buf_writer.lock().expect("stderr lock").push_str(&text);
          }
        }
      }
    });

    let deadline = Instant::now() + Duration::from_secs(10);
    let addr = loop {
      if let Some(status) = child.try_wait().expect("poll wasmtime serve") {
        let _ = stdout_thread.join();
        let _ = stderr_thread.join();
        let err = stderr_buf.lock().expect("stderr lock").clone();
        panic!("wasmtime serve exited early ({status}): {err}");
      }
      {
        let text = stderr_buf.lock().expect("stderr lock");
        if let Some(addr) = parse_serving_addr(&text) {
          break addr;
        }
      }
      if Instant::now() >= deadline {
        let _ = child.kill();
        let _ = child.wait();
        let _ = stdout_thread.join();
        let _ = stderr_thread.join();
        let err = stderr_buf.lock().expect("stderr lock").clone();
        panic!("timed out waiting for wasmtime serve listening address; stderr: {err}");
      }
      thread::sleep(Duration::from_millis(25));
    };

    (
      Self {
        child,
        stdout_buf,
        stderr_buf,
        stdout_thread: Some(stdout_thread),
        stderr_thread: Some(stderr_thread),
      },
      addr,
    )
  }

  fn kill_and_collect_output(&mut self) -> (String, String) {
    let _ = self.child.kill();
    let _ = self.child.wait();
    if let Some(handle) = self.stdout_thread.take() {
      let _ = handle.join();
    }
    if let Some(handle) = self.stderr_thread.take() {
      let _ = handle.join();
    }
    let stdout = self.stdout_buf.lock().expect("stdout lock").clone();
    let stderr = self.stderr_buf.lock().expect("stderr lock").clone();
    (stdout, stderr)
  }
}

impl Drop for WasmtimeServeGuard {
  fn drop(&mut self) {
    let _ = self.child.kill();
    let _ = self.child.wait();
    if let Some(handle) = self.stdout_thread.take() {
      let _ = handle.join();
    }
    if let Some(handle) = self.stderr_thread.take() {
      let _ = handle.join();
    }
  }
}

fn parse_serving_addr(stderr_text: &str) -> Option<SocketAddr> {
  for line in stderr_text.lines() {
    if let Some(rest) = line.split("Serving HTTP on http://").nth(1) {
      let addr_str = rest.trim().trim_end_matches('/');
      if let Ok(addr) = addr_str.parse::<SocketAddr>() {
        return Some(addr);
      }
    }
  }
  None
}

fn calcit(args: &[&str], emit_dir: &Path) -> Output {
  Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("NO_COLOR", "1")
    .arg("--tips-level")
    .arg("none")
    .args(args)
    .arg("--emit-path")
    .arg(emit_dir)
    .output()
    .expect("execute calcit CLI")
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

fn require_wasmtime_cli() -> Option<PathBuf> {
  if let Some(cli) = std::env::var_os("WASMTIME_CLI") {
    let path = PathBuf::from(cli);
    if let Ok(probe) = Command::new(&path).arg("--version").output()
      && probe.status.success()
    {
      return Some(path);
    }
  }
  if let Ok(probe) = Command::new("wasmtime").arg("--version").output()
    && probe.status.success()
  {
    return Some(PathBuf::from("wasmtime"));
  }
  let homebrew = PathBuf::from("/opt/homebrew/bin/wasmtime");
  if homebrew.is_file()
    && let Ok(probe) = Command::new(&homebrew).arg("--version").output()
    && probe.status.success()
  {
    return Some(homebrew);
  }
  if std::env::var("CALCIT_WASI_REQUIRE_LIVE_TOOLS").as_deref() == Ok("1") {
    panic!("CALCIT_WASI_REQUIRE_LIVE_TOOLS=1 is set, but `wasmtime` CLI was not found (set WASMTIME_CLI or install wasmtime)");
  }
  None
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

/// Strict RFC 9112 §7.1 chunked transfer decoder including trailer-section termination validation.
fn decode_chunked_bytes(raw: &[u8]) -> Vec<u8> {
  let mut rest = raw;
  let mut out = Vec::new();
  loop {
    let pos = rest
      .windows(2)
      .position(|w| w == b"\r\n")
      .unwrap_or_else(|| panic!("invalid chunked header in {} bytes", raw.len()));
    let size_line = std::str::from_utf8(&rest[..pos]).expect("ASCII chunk size line");
    let size_hex = size_line.split(';').next().expect("chunk size").trim();
    assert!(
      !size_hex.is_empty() && size_hex.bytes().all(|b| b.is_ascii_hexdigit()),
      "invalid chunk size hex {size_hex:?}"
    );
    let size = usize::from_str_radix(size_hex, 16).unwrap_or_else(|e| panic!("bad chunk size {size_hex:?}: {e}"));
    rest = &rest[pos + 2..];
    if size == 0 {
      // RFC 9112 §7.1.2: consume optional trailer-section *( field-line CRLF ) followed by final CRLF.
      loop {
        if rest.starts_with(b"\r\n") {
          rest = &rest[2..];
          assert!(rest.is_empty(), "unexpected trailing bytes after chunked trailer terminator");
          return out;
        }
        let line_end = rest
          .windows(2)
          .position(|w| w == b"\r\n")
          .unwrap_or_else(|| panic!("unterminated chunked trailer section ({} bytes remaining)", rest.len()));
        let trailer_line = std::str::from_utf8(&rest[..line_end]).expect("UTF-8 trailer header line");
        let (field_name, _field_value) = trailer_line
          .split_once(':')
          .unwrap_or_else(|| panic!("malformed RFC 9112 trailer line: {trailer_line:?}"));
        assert!(
          !field_name.is_empty() && field_name.bytes().all(|b| b > 0x20 && b < 0x7f && b != b':'),
          "invalid RFC 9112 trailer field name: {field_name:?}"
        );
        rest = &rest[line_end + 2..];
      }
    }
    assert!(rest.len() >= size + 2, "truncated chunk of {size} bytes (got {})", rest.len());
    out.extend_from_slice(&rest[..size]);
    assert_eq!(&rest[size..size + 2], b"\r\n", "missing CRLF after chunk");
    rest = &rest[size + 2..];
  }
}

fn send_raw_http(guard: &mut WasmtimeServeGuard, addr: SocketAddr, raw_request: &[u8]) -> HttpReply {
  if let Some(status) = guard.child.try_wait().expect("poll wasmtime serve") {
    let (_out, err) = guard.kill_and_collect_output();
    panic!("wasmtime serve exited early ({status}): {err}");
  }
  let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(5)).expect("connect to wasmtime serve");
  stream.set_read_timeout(Some(Duration::from_secs(10))).expect("set read timeout");
  stream.set_write_timeout(Some(Duration::from_secs(10))).expect("set write timeout");
  let _ = stream.write_all(raw_request);
  let _ = stream.flush();

  let mut response = Vec::new();
  let mut buf = [0u8; 8192];
  loop {
    match stream.read(&mut buf) {
      Ok(0) => break,
      Ok(n) => response.extend_from_slice(&buf[..n]),
      Err(err) if err.kind() == std::io::ErrorKind::ConnectionReset && !response.is_empty() => break,
      Err(err) => panic!(
        "read HTTP response failed after {} bytes ({err:?}): {:?}",
        response.len(),
        String::from_utf8_lossy(&response)
      ),
    }
  }
  drop(stream);

  let header_end = response.windows(4).position(|w| w == b"\r\n\r\n").unwrap_or_else(|| {
    panic!(
      "invalid HTTP response ({} bytes): {:?}",
      response.len(),
      String::from_utf8_lossy(&response)
    )
  });
  let head_text = std::str::from_utf8(&response[..header_end]).expect("UTF-8 HTTP response head");
  let raw_body = &response[header_end + 4..];

  let mut lines = head_text.split("\r\n");
  let status_line = lines.next().expect("HTTP status line");
  let status = status_line
    .split_whitespace()
    .nth(1)
    .and_then(|code| code.parse::<u16>().ok())
    .unwrap_or_else(|| panic!("unexpected HTTP status line: {status_line:?}"));

  let mut headers = Vec::new();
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
      headers.push((lower_name, trimmed_val));
    }
  }

  let body = if is_chunked {
    decode_chunked_bytes(raw_body)
  } else if let Some(len) = content_length {
    assert_eq!(
      raw_body.len(),
      len,
      "HTTP response body length ({}) did not match Content-Length ({len})",
      raw_body.len()
    );
    raw_body.to_vec()
  } else {
    raw_body.to_vec()
  };

  HttpReply { status, headers, body }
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
  send_raw_http(guard, addr, &req)
}

struct LoopbackUpstream {
  addr: SocketAddr,
  paths: Arc<Mutex<Vec<String>>>,
  stop: Arc<AtomicBool>,
  handle: Option<thread::JoinHandle<()>>,
}

impl LoopbackUpstream {
  fn start() -> Self {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback upstream listener");
    listener.set_nonblocking(true).expect("nonblocking loopback listener");
    let addr = listener.local_addr().expect("loopback upstream local addr");
    let paths = Arc::new(Mutex::new(Vec::new()));
    let stop = Arc::new(AtomicBool::new(false));
    let paths_bg = Arc::clone(&paths);
    let stop_bg = Arc::clone(&stop);

    let handle = thread::spawn(move || {
      while !stop_bg.load(Ordering::Acquire) {
        match listener.accept() {
          Ok((stream, _)) => {
            let paths_req = Arc::clone(&paths_bg);
            thread::spawn(move || handle_upstream_conn(stream, paths_req));
          }
          Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
            thread::sleep(Duration::from_millis(10));
          }
          Err(_) => break,
        }
      }
    });

    Self {
      addr,
      paths,
      stop,
      handle: Some(handle),
    }
  }
}

impl Drop for LoopbackUpstream {
  fn drop(&mut self) {
    self.stop.store(true, Ordering::Release);
    if let Some(handle) = self.handle.take() {
      let _ = handle.join();
    }
  }
}

fn handle_upstream_conn(mut stream: TcpStream, paths: Arc<Mutex<Vec<String>>>) {
  let _ = stream.set_nonblocking(false);
  let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
  let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));

  let mut reader = BufReader::new(stream.try_clone().expect("clone upstream tcp stream"));
  let mut request_line = String::new();
  if reader.read_line(&mut request_line).is_err() || request_line.is_empty() {
    return;
  }
  let path = request_line.split_whitespace().nth(1).unwrap_or("").to_owned();
  loop {
    let mut line = String::new();
    if reader.read_line(&mut line).is_err() || line.is_empty() || line == "\r\n" {
      break;
    }
  }
  paths.lock().expect("upstream paths lock").push(path.clone());

  let write_resp = |stream: &mut TcpStream, status: &str, headers: &[(&str, &str)], body: &[u8]| {
    let mut raw = Vec::new();
    let _ = write!(raw, "HTTP/1.1 {status}\r\nConnection: close\r\nContent-Length: {}\r\n", body.len());
    for (k, v) in headers {
      let _ = write!(raw, "{k}: {v}\r\n");
    }
    raw.extend_from_slice(b"\r\n");
    raw.extend_from_slice(body);
    let _ = stream.write_all(&raw);
    let _ = stream.flush();
  };

  match path.as_str() {
    "/profile/42" => write_resp(
      &mut stream,
      "200 OK",
      &[
        ("Content-Type", "application/json"),
        ("X-Upstream-Version", "v2"),
        ("ETag", "\"prof-42\""),
        ("Cache-Control", "private, max-age=60"),
        ("Set-Cookie", "internal=secret"),
        ("Server", "loopback-secret"),
      ],
      br#"{"user":"ada","tier":"pro"}"#,
    ),
    "/recommendations/42" => write_resp(
      &mut stream,
      "200 OK",
      &[("Content-Type", "application/json"), ("X-Upstream-Source", "rec-svc")],
      br#"{"items":["wasm","calcit"]}"#,
    ),
    "/profile/sec_fail" | "/profile/sec_slow" => write_resp(
      &mut stream,
      "200 OK",
      &[("Content-Type", "application/json"), ("X-Upstream-Version", "v2")],
      br#"{"user":"grace","tier":"basic"}"#,
    ),
    "/recommendations/sec_fail" | "/profile/pri_500" => write_resp(
      &mut stream,
      "500 Internal Server Error",
      &[("Content-Type", "text/plain")],
      b"upstream failed",
    ),
    "/recommendations/sec_slow" | "/profile/pri_slow" => {
      thread::sleep(Duration::from_millis(450));
      write_resp(&mut stream, "200 OK", &[("Content-Type", "application/json")], br#"{"late":true}"#);
    }
    "/profile/pri_huge" => {
      let big_value = "a".repeat(24_000);
      let body = format!(r#"{{"blob":"{big_value}"}}"#);
      write_resp(&mut stream, "200 OK", &[("Content-Type", "application/json")], body.as_bytes());
    }
    "/profile/pri_short" => {
      let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\nConnection: close\r\n\r\nshort");
      let _ = stream.flush();
    }
    _ => write_resp(&mut stream, "404 Not Found", &[("Content-Type", "text/plain")], b"not-found"),
  }
}

#[test]
fn bff_native_tests_static_core_check_and_deterministic_component_emission() {
  let unit = calcit_raw(&["examples/wasi-http-bff/calcit.cirru", "test", "--tag", "unit", "--require-match"]);
  assert!(
    unit.status.success(),
    "BFF native :unit tests failed:\nstdout: {}\nstderr: {}",
    String::from_utf8_lossy(&unit.stdout),
    String::from_utf8_lossy(&unit.stderr)
  );

  let static_core = calcit_raw(&[
    "examples/wasi-http-bff/calcit.cirru",
    "--check-only",
    "--ns",
    "app.bff",
    "--static-core",
  ]);
  assert!(
    static_core.status.success(),
    "app.bff --static-core failed:\nstdout: {}\nstderr: {}",
    String::from_utf8_lossy(&static_core.stdout),
    String::from_utf8_lossy(&static_core.stderr)
  );

  let check_dir = tempfile::tempdir().expect("check-only directory");
  let checked = calcit(
    &["examples/wasi-http-bff/calcit.cirru", "wasi", "--world", "http", "--check-only"],
    check_dir.path(),
  );
  assert!(checked.status.success(), "{}", String::from_utf8_lossy(&checked.stderr));
  assert!(!check_dir.path().join("program.wasm").exists());

  let emit_a = tempfile::tempdir().expect("emit dir A");
  let emit_b = tempfile::tempdir().expect("emit dir B");
  let out_a = calcit(&["examples/wasi-http-bff/calcit.cirru", "wasi", "--world", "http"], emit_a.path());
  assert!(out_a.status.success(), "{}", String::from_utf8_lossy(&out_a.stderr));
  let out_b = calcit(&["examples/wasi-http-bff/calcit.cirru", "wasi", "--world", "http"], emit_b.path());
  assert!(out_b.status.success(), "{}", String::from_utf8_lossy(&out_b.stderr));

  let wasm_a = fs::read(emit_a.path().join("program.wasm")).expect("read first BFF Component");
  let wasm_b = fs::read(emit_b.path().join("program.wasm")).expect("read second BFF Component");
  assert_eq!(wasm_a, wasm_b, "WASI HTTP BFF Component output must be byte-deterministic");

  let engine = Engine::new(&Config::new()).expect("create Wasmtime engine");
  let component = Component::new(&engine, &wasm_a).expect("valid WASI HTTP BFF Component");
  let component_type = component.component_type();
  let imports = component_type.imports(&engine).map(|(name, _)| name).collect::<Vec<_>>();
  assert!(imports.contains(&"wasi:http/types@0.2.12"), "imports: {imports:?}");
  assert!(
    imports.iter().any(|name| name.starts_with("wasi:http/outgoing-handler@")),
    "BFF Component using calcit:http/upstream@0.1.0 must import outgoing-handler: {imports:?}"
  );
  assert!(imports.contains(&"wasi:cli/environment@0.2.12"), "imports: {imports:?}");
  assert!(imports.contains(&"wasi:random/random@0.2.12"), "imports: {imports:?}");
  assert!(
    !imports.iter().any(|name| name.starts_with("calcit:http/upstream")),
    "composed BFF Component must not leak calcit:http/upstream import: {imports:?}"
  );
  assert!(
    !imports.iter().any(|name| name.starts_with("wasi:filesystem/")),
    "BFF Component must omit unused filesystem imports: {imports:?}"
  );
  let exports = component_type.exports(&engine).map(|(name, _)| name).collect::<Vec<_>>();
  assert_eq!(exports, vec!["wasi:http/incoming-handler@0.2.12"]);
}

#[test]
fn bff_serves_upstream_aggregation_fallback_error_mapping_and_binary_files_under_wasmtime_serve() {
  let Some(wasmtime_cli) = require_wasmtime_cli() else {
    return;
  };

  let emit_dir = tempfile::tempdir().expect("BFF emit dir");
  let built = calcit(&["examples/wasi-http-bff/calcit.cirru", "wasi", "--world", "http"], emit_dir.path());
  assert!(built.status.success(), "{}", String::from_utf8_lossy(&built.stderr));
  let wasm_path = emit_dir.path().join("program.wasm");

  // 1. Unconfigured CALCIT_HTTP_UPSTREAM -> capability-denied mapped to 502.
  {
    let (mut unconfigured_guard, unconfigured_addr) = WasmtimeServeGuard::spawn(&wasmtime_cli, &wasm_path, &[]);
    let denied = send_http(
      &mut unconfigured_guard,
      unconfigured_addr,
      "GET",
      "/api/dashboard/42",
      &[("X-Request-Id", b"req-denied")],
      b"",
    );
    assert_eq!(denied.status, 502);
    assert_eq!(denied.json()["error"], Value::String("upstream_capability_denied".into()));
  }

  // 2. Live loopback upstream + configured wasmtime serve.
  let upstream = LoopbackUpstream::start();
  let upstream_env = format!("CALCIT_HTTP_UPSTREAM=http://{}", upstream.addr);
  let (mut guard, addr) = WasmtimeServeGuard::spawn(&wasmtime_cli, &wasm_path, &["--env", &upstream_env]);

  // Health check with generated X-Request-Id
  let health = send_http(&mut guard, addr, "GET", "/health", &[], b"");
  assert_eq!(health.status, 200);
  let gen_rid = health.header("x-request-id").expect("generated x-request-id");
  assert_eq!(gen_rid.len(), 32);
  assert_eq!(health.json()["service"], Value::String("wasi-http-bff".into()));

  // Successful primary + secondary aggregation & inbound/outbound header filtering
  let agg = send_http(
    &mut guard,
    addr,
    "GET",
    "/api/dashboard/42",
    &[
      ("X-Request-Id", b"req-bff-42"),
      ("X-Trace-Id", b"trace-bff-99"),
      ("Authorization", b"Bearer super-secret"),
      ("Cookie", b"session=top-secret"),
      ("Connection", b"close"),
      ("X-Api-Key", b"secret-key"),
    ],
    b"",
  );
  assert_eq!(agg.status, 200);
  assert_eq!(agg.header("x-request-id"), Some("req-bff-42"));
  assert_eq!(agg.header("x-trace-id"), Some("trace-bff-99"));
  assert_eq!(agg.header("x-upstream-version"), Some("v2"));
  assert_eq!(agg.header("cache-control"), Some("private, max-age=60"));
  assert_eq!(agg.header("x-upstream-source"), Some("rec-svc"));
  assert!(
    agg.header("etag").is_none(),
    "upstream etag must not be forwarded on aggregated dashboard: {:?}",
    agg.headers
  );
  assert!(agg.header("set-cookie").is_none(), "set-cookie must be stripped: {:?}", agg.headers);
  assert!(agg.header("server").is_none(), "server must be stripped: {:?}", agg.headers);

  let agg_text = String::from_utf8_lossy(&agg.body);
  assert!(!agg_text.contains("super-secret"));
  assert!(!agg_text.contains("top-secret"));
  assert!(!agg_text.contains("secret-key"));
  let agg_json = agg.json();
  assert_eq!(agg_json["ok"], Value::Bool(true));
  assert_eq!(agg_json["degraded"], Value::Bool(false));
  assert_eq!(agg_json["profile"]["user"], Value::String("ada".into()));
  assert_eq!(agg_json["recommendations"]["items"][0], Value::String("wasm".into()));
  assert_eq!(agg_json["secondary_error"], Value::Null);
  assert_eq!(agg_json["forwarded_headers"]["x-request-id"], Value::String("req-bff-42".into()));
  assert_eq!(agg_json["forwarded_headers"]["x-trace-id"], Value::String("trace-bff-99".into()));
  let stripped = agg_json["stripped_headers"]
    .as_array()
    .expect("stripped_headers array")
    .iter()
    .filter_map(Value::as_str)
    .collect::<Vec<_>>();
  assert!(stripped.contains(&"authorization"));
  assert!(stripped.contains(&"cookie"));
  assert!(stripped.contains(&"x-api-key"));
  assert!(
    agg_json["forwarded_headers"].get("connection").is_none(),
    "connection hop-by-hop header must never appear in forwarded_headers: {agg_json}"
  );

  // Graceful partial degradation on secondary 500
  let sec_500 = send_http(&mut guard, addr, "GET", "/api/dashboard/sec_fail", &[], b"");
  assert_eq!(sec_500.status, 200);
  let sec_500_json = sec_500.json();
  assert_eq!(sec_500_json["degraded"], Value::Bool(true));
  assert_eq!(sec_500_json["profile"]["user"], Value::String("grace".into()));
  assert_eq!(sec_500_json["recommendations"], Value::Null);
  assert_eq!(sec_500_json["secondary_error"]["status"], serde_json::json!(502));
  assert_eq!(sec_500_json["secondary_error"]["code"], Value::String("upstream_5xx".into()));

  // Graceful partial degradation on secondary timeout
  let sec_slow = send_http(&mut guard, addr, "GET", "/api/dashboard/sec_slow?timeout_ms=150", &[], b"");
  assert_eq!(sec_slow.status, 200);
  let sec_slow_json = sec_slow.json();
  assert_eq!(sec_slow_json["degraded"], Value::Bool(true));
  assert_eq!(sec_slow_json["profile"]["user"], Value::String("grace".into()));
  assert_eq!(sec_slow_json["secondary_error"]["status"], serde_json::json!(504));
  assert_eq!(sec_slow_json["secondary_error"]["code"], Value::String("gateway_timeout".into()));

  // Primary failure mappings: 504 (deadline), 502 (upstream 5xx, oversized response, truncated transport)
  let pri_slow = send_http(&mut guard, addr, "GET", "/api/dashboard/pri_slow?timeout_ms=150", &[], b"");
  assert_eq!(pri_slow.status, 504);
  assert_eq!(pri_slow.json()["error"], Value::String("gateway_timeout".into()));

  let pri_500 = send_http(&mut guard, addr, "GET", "/api/dashboard/pri_500", &[], b"");
  assert_eq!(pri_500.status, 502);
  assert_eq!(pri_500.json()["error"], Value::String("upstream_5xx".into()));

  let pri_huge = send_http(&mut guard, addr, "GET", "/api/dashboard/pri_huge", &[], b"");
  assert_eq!(pri_huge.status, 502);
  assert_eq!(pri_huge.json()["error"], Value::String("bad_gateway_response_too_large".into()));

  let pri_short = send_http(&mut guard, addr, "GET", "/api/dashboard/pri_short", &[], b"");
  assert_eq!(pri_short.status, 502);
  assert_eq!(pri_short.json()["error"], Value::String("bad_gateway_transport".into()));

  // Invalid dashboard ID rejected before hitting upstream
  let bad_id = send_http(&mut guard, addr, "GET", "/api/dashboard/bad.id!", &[], b"");
  assert_eq!(bad_id.status, 400);
  assert_eq!(bad_id.json()["error"], Value::String("invalid_id".into()));
  assert!(!upstream.paths.lock().expect("paths").iter().any(|p| p.contains("bad.id")));

  // Binary download: GET /api/files/sample.png
  let download = send_http(&mut guard, addr, "GET", "/api/files/sample.png", &[], b"");
  assert_eq!(download.status, 200);
  assert_eq!(download.header("content-type"), Some("image/png"));
  assert_eq!(download.header("content-disposition"), Some("attachment; filename=\"sample.png\""));
  assert!(
    std::str::from_utf8(&download.body).is_err(),
    "downloaded PNG must contain non-UTF-8 bytes"
  );
  assert!(download.body.starts_with(b"\x89PNG\r\n\x1a\n"));
  assert_eq!(download.body.len(), 67);

  // Binary upload: valid PNG (downloaded + larger 2048-byte PNG), bad magic (415), empty (400), oversized (413)
  let up_ok = send_http(
    &mut guard,
    addr,
    "POST",
    "/api/files/validate",
    &[("Content-Type", b"application/octet-stream")],
    &download.body,
  );
  assert_eq!(up_ok.status, 200);
  let up_ok_json = up_ok.json();
  assert_eq!(up_ok_json["ok"], Value::Bool(true));
  assert_eq!(up_ok_json["format"], Value::String("png".into()));
  assert_eq!(up_ok_json["size_bytes"], serde_json::json!(67));
  assert_eq!(up_ok_json["magic_hex"], Value::String("89504e470d0a1a0a".into()));

  let mut big_valid_png = b"\x89PNG\r\n\x1a\n".to_vec();
  big_valid_png.extend((0..2040).map(|i| ((i * 29 + 0x81) & 0xff) as u8));
  let up_big_ok = send_http(
    &mut guard,
    addr,
    "POST",
    "/api/files/validate",
    &[("Content-Type", b"application/octet-stream")],
    &big_valid_png,
  );
  assert_eq!(up_big_ok.status, 200);
  assert_eq!(up_big_ok.json()["size_bytes"], serde_json::json!(2048));

  let bad_magic_bin = send_http(
    &mut guard,
    addr,
    "POST",
    "/api/files/validate",
    &[("Content-Type", b"application/octet-stream")],
    &[0xff, 0xd8, 0xff, 0xe0, 0x00, 0x10, 0x4a, 0x46, 0x49, 0x46],
  );
  assert_eq!(bad_magic_bin.status, 415);
  assert_eq!(bad_magic_bin.json()["error"], Value::String("invalid_magic_bytes".into()));

  let bad_magic_text = send_http(
    &mut guard,
    addr,
    "POST",
    "/api/files/validate",
    &[("Content-Type", b"text/plain")],
    b"not-a-png",
  );
  assert_eq!(bad_magic_text.status, 415);

  let empty_up = send_http(&mut guard, addr, "POST", "/api/files/validate", &[], b"");
  assert_eq!(empty_up.status, 400);
  assert_eq!(empty_up.json()["error"], Value::String("empty_body".into()));

  let mut oversized_png = b"\x89PNG\r\n\x1a\n".to_vec();
  oversized_png.resize(8193, 0xa5);
  let too_large = send_http(
    &mut guard,
    addr,
    "POST",
    "/api/files/validate",
    &[("Content-Type", b"application/octet-stream")],
    &oversized_png,
  );
  assert_eq!(too_large.status, 413);
  assert_eq!(too_large.json()["error"], Value::String("payload_too_large".into()));
  assert_eq!(too_large.json()["max_bytes"], serde_json::json!(8192));
  assert_eq!(too_large.json()["actual_bytes"], serde_json::json!(8193));

  let oversized_text = vec![b'a'; 8193];
  let too_large_text = send_http(
    &mut guard,
    addr,
    "POST",
    "/api/files/validate",
    &[("Content-Type", b"text/plain")],
    &oversized_text,
  );
  assert_eq!(too_large_text.status, 413);
}

#[test]
fn strict_rfc9112_chunked_trailer_decoder_parses_trailers_and_rejects_malformed() {
  let raw = b"5;ext=1\r\nhello\r\n6\r\n world\r\n0;last=yes\r\nX-Checksum: abc123\r\nX-Trace: ok\r\n\r\n";
  assert_eq!(decode_chunked_bytes(raw), b"hello world");

  let no_trailers = b"3\r\nabc\r\n0\r\n\r\n";
  assert_eq!(decode_chunked_bytes(no_trailers), b"abc");

  assert!(std::panic::catch_unwind(|| decode_chunked_bytes(b"3\r\nabc\r\n0\r\n")).is_err());
  assert!(std::panic::catch_unwind(|| decode_chunked_bytes(b"3\r\nabc\r\n0\r\nMalformedTrailer\r\n\r\n")).is_err());
  assert!(std::panic::catch_unwind(|| decode_chunked_bytes(b"3\r\nabc\r\n0\r\n\r\nextra")).is_err());
}

struct ChunkedBytesProducer {
  chunks: VecDeque<Vec<u8>>,
}

impl StreamProducer<StoreLimits> for ChunkedBytesProducer {
  type Item = u8;
  type Buffer = VecBuffer<u8>;

  fn poll_produce<'a>(
    mut self: Pin<&mut Self>,
    _context: &mut Context<'_>,
    _store: StoreContextMut<'a, StoreLimits>,
    mut destination: Destination<'a, Self::Item, Self::Buffer>,
    finish: bool,
  ) -> Poll<wasmtime::Result<StreamResult>> {
    if finish {
      return Poll::Ready(Ok(StreamResult::Cancelled));
    }
    if let Some(chunk) = self.chunks.pop_front() {
      destination.set_buffer(chunk.into());
      Poll::Ready(Ok(if self.chunks.is_empty() {
        StreamResult::Dropped
      } else {
        StreamResult::Completed
      }))
    } else {
      Poll::Ready(Ok(StreamResult::Dropped))
    }
  }
}

#[tokio::test]
async fn stream_ingest_component_enforces_chunk_bounds_early_stop_and_total_limit() {
  let unit = calcit_raw(&[
    "examples/wasi-http-bff/stream-ingest.cirru",
    "test",
    "--tag",
    "wasm",
    "--require-match",
  ]);
  assert!(
    unit.status.success(),
    "stream-ingest Calcit tests failed:\nstdout: {}\nstderr: {}",
    String::from_utf8_lossy(&unit.stdout),
    String::from_utf8_lossy(&unit.stderr)
  );

  let out_dir = tempfile::tempdir().expect("stream-ingest emit dir");
  let check = calcit(
    &[
      "examples/wasi-http-bff/stream-ingest.cirru",
      "wasm",
      "--boundary",
      "component",
      "--check-only",
    ],
    out_dir.path(),
  );
  assert!(check.status.success(), "{}", String::from_utf8_lossy(&check.stderr));

  let built = calcit(
    &["examples/wasi-http-bff/stream-ingest.cirru", "wasm", "--boundary", "component"],
    out_dir.path(),
  );
  assert!(built.status.success(), "{}", String::from_utf8_lossy(&built.stderr));

  let contract_out = calcit_raw(&[
    "examples/wasi-http-bff/stream-ingest.cirru",
    "ffi",
    "export",
    "--boundary",
    "component",
    "--format",
    "edn",
  ]);
  assert!(contract_out.status.success(), "{}", String::from_utf8_lossy(&contract_out.stderr));
  let contract_path = out_dir.path().join("interface.cirru");
  fs::write(&contract_path, &contract_out.stdout).expect("write stream-ingest contract");
  let contract = calcit_bindgen::load_contract(&contract_path).expect("load stream-ingest contract");
  let packaged_dir = out_dir.path().join("packaged");
  calcit_bindgen::generate_contract_directory(&contract, Some(&out_dir.path().join("program.wasm")), &packaged_dir, &[])
    .expect("package stream-ingest Component");

  let mut config = Config::new();
  config.wasm_component_model_async(true);
  config.wasm_component_model_more_async_builtins(true);
  config.wasm_component_model_async_stackful(true);
  let engine = Engine::new(&config).expect("create Wasmtime engine");
  let component = Component::from_file(&engine, packaged_dir.join(COMPONENT_FILE)).expect("load stream-ingest Component");
  let linker = Linker::new(&engine);
  let limits = StoreLimitsBuilder::new().memory_size(EIGHT_MIB).build();
  let mut store = Store::new(&engine, limits);
  store.limiter(|state| state);

  let instance = linker
    .instantiate_async(&mut store, &component)
    .await
    .expect("instantiate stream-ingest Component");
  let ingest_bounded = instance.get_func(&mut store, "ingest-bounded").expect("ingest-bounded export");
  let ingest_early_stop = instance
    .get_func(&mut store, "ingest-early-stop")
    .expect("ingest-early-stop export");
  let get_chunks = instance.get_func(&mut store, "get-chunks").expect("get-chunks export");
  let get_bytes = instance.get_func(&mut store, "get-bytes").expect("get-bytes export");
  let reset_stats = instance.get_func(&mut store, "reset-stats").expect("reset-stats export");

  // 1. Within-cap chunked consumption: 10-byte single host buffer must be sliced into <=4-byte reads (4 + 4 + 2 = 3 chunks).
  let mut empty = [];
  reset_stats.call_async(&mut store, &[], &mut empty).await.expect("reset-stats!");
  let reader_ok = StreamReader::new(
    &mut store,
    ChunkedBytesProducer {
      chunks: VecDeque::from([vec![1, 2, 3, 4, 5, 6, 7, 8, 9, 10]]),
    },
  )
  .expect("stream reader ok");
  let stream_ok = reader_ok.try_into_stream_any(&mut store).expect("erase stream");
  let mut res_ok = [Val::Bool(false)];
  ingest_bounded
    .call_async(&mut store, &[Val::Stream(stream_ok)], &mut res_ok)
    .await
    .expect("ingest-bounded within-cap call");
  assert!(matches!(&res_ok[0], Val::Result(Ok(None))), "unexpected result: {res_ok:?}");
  let mut chunks_val = [Val::Float64(0.0)];
  let mut bytes_val = [Val::Float64(0.0)];
  get_chunks.call_async(&mut store, &[], &mut chunks_val).await.expect("get-chunks");
  get_bytes.call_async(&mut store, &[], &mut bytes_val).await.expect("get-bytes");
  assert_eq!(
    chunks_val,
    [Val::Float64(3.0)],
    "10 bytes with max-chunk=4 must split into 3 chunks"
  );
  assert_eq!(bytes_val, [Val::Float64(10.0)]);
  store.assert_concurrent_state_empty();

  // 2. Early-stop sentinel [0xde, 0xad] stops before consuming trailing chunk.
  reset_stats.call_async(&mut store, &[], &mut empty).await.expect("reset-stats!");
  let reader_sentinel = StreamReader::new(
    &mut store,
    ChunkedBytesProducer {
      chunks: VecDeque::from([vec![1, 2], vec![0xde, 0xad], vec![3, 4]]),
    },
  )
  .expect("stream reader sentinel");
  let stream_sentinel = reader_sentinel.try_into_stream_any(&mut store).expect("erase stream");
  let mut res_sentinel = [Val::Bool(false)];
  ingest_bounded
    .call_async(&mut store, &[Val::Stream(stream_sentinel)], &mut res_sentinel)
    .await
    .expect("ingest-bounded sentinel call");
  assert!(
    matches!(&res_sentinel[0], Val::Result(Ok(None))),
    "unexpected result: {res_sentinel:?}"
  );
  get_chunks.call_async(&mut store, &[], &mut chunks_val).await.expect("get-chunks");
  get_bytes.call_async(&mut store, &[], &mut bytes_val).await.expect("get-bytes");
  assert_eq!(chunks_val, [Val::Float64(1.0)]);
  assert_eq!(bytes_val, [Val::Float64(2.0)]);
  store.assert_concurrent_state_empty();

  // 3. Explicit early-stop export stops after first chunk.
  reset_stats.call_async(&mut store, &[], &mut empty).await.expect("reset-stats!");
  let reader_early = StreamReader::new(
    &mut store,
    ChunkedBytesProducer {
      chunks: VecDeque::from([vec![7, 8, 9], vec![10, 11]]),
    },
  )
  .expect("stream reader early");
  let stream_early = reader_early.try_into_stream_any(&mut store).expect("erase stream");
  let mut res_early = [Val::Bool(false)];
  ingest_early_stop
    .call_async(&mut store, &[Val::Stream(stream_early)], &mut res_early)
    .await
    .expect("ingest-early-stop call");
  assert!(matches!(&res_early[0], Val::Result(Ok(None))), "unexpected result: {res_early:?}");
  get_chunks.call_async(&mut store, &[], &mut chunks_val).await.expect("get-chunks");
  get_bytes.call_async(&mut store, &[], &mut bytes_val).await.expect("get-bytes");
  assert_eq!(chunks_val, [Val::Float64(1.0)]);
  assert_eq!(bytes_val, [Val::Float64(3.0)]);
  store.assert_concurrent_state_empty();

  // 4. Over-cap rejection: 17 bytes (> max-total-bytes 16) returns Err(StreamConsumeError::TotalLimit).
  reset_stats.call_async(&mut store, &[], &mut empty).await.expect("reset-stats!");
  let reader_over = StreamReader::new(
    &mut store,
    ChunkedBytesProducer {
      chunks: VecDeque::from([
        vec![1, 2, 3, 4],
        vec![5, 6, 7, 8],
        vec![9, 10, 11, 12],
        vec![13, 14, 15, 16],
        vec![17],
      ]),
    },
  )
  .expect("stream reader over");
  let stream_over = reader_over.try_into_stream_any(&mut store).expect("erase stream");
  let mut res_over = [Val::Bool(false)];
  ingest_bounded
    .call_async(&mut store, &[Val::Stream(stream_over)], &mut res_over)
    .await
    .expect("ingest-bounded over-cap call");
  assert!(
    matches!(&res_over[0], Val::Result(Err(Some(err))) if matches!(err.as_ref(), Val::Variant(tag, None) if tag == "total-limit")),
    "expected Err(total-limit), got: {res_over:?}"
  );
  get_bytes.call_async(&mut store, &[], &mut bytes_val).await.expect("get-bytes");
  assert_eq!(bytes_val, [Val::Float64(16.0)], "17th byte must not be passed to on-chunk");
  store.assert_concurrent_state_empty();
}
