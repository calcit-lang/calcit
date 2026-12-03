use std::collections::HashSet;
use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;
use wasmtime::component::Component;
use wasmtime::{Config, Engine};

struct ChildGuard(Child);

impl ChildGuard {
  fn kill_and_collect_output(&mut self) -> (String, String) {
    let _ = self.0.kill();
    let _ = self.0.wait();
    let mut stdout = String::new();
    let mut stderr = String::new();
    if let Some(mut out) = self.0.stdout.take() {
      let _ = out.read_to_string(&mut stdout);
    }
    if let Some(mut err) = self.0.stderr.take() {
      let _ = err.read_to_string(&mut stderr);
    }
    (stdout, stderr)
  }
}

impl Drop for ChildGuard {
  fn drop(&mut self) {
    let _ = self.0.kill();
    let _ = self.0.wait();
  }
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

fn find_wasmtime_cli() -> Option<PathBuf> {
  if let Some(cli) = std::env::var_os("WASMTIME_CLI") {
    return Some(PathBuf::from(cli));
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
  None
}

fn free_loopback_addr() -> SocketAddr {
  let listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral loopback port");
  listener.local_addr().expect("ephemeral local addr")
}

fn connect_with_retry(child: &mut Child, addr: SocketAddr) -> TcpStream {
  let deadline = Instant::now() + Duration::from_secs(10);
  loop {
    if let Some(status) = child.try_wait().expect("poll wasmtime serve") {
      let mut stderr = String::new();
      if let Some(mut err) = child.stderr.take() {
        let _ = err.read_to_string(&mut stderr);
      }
      panic!("wasmtime serve exited early ({status}): {stderr}");
    }
    match TcpStream::connect_timeout(&addr, Duration::from_millis(100)) {
      Ok(stream) => return stream,
      Err(err) => {
        if Instant::now() >= deadline {
          panic!("timed out connecting to wasmtime serve at {addr}: {err}");
        }
        thread::sleep(Duration::from_millis(50));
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

  fn header_values(&self, name: &str) -> Vec<&str> {
    let lower = name.to_ascii_lowercase();
    self.headers.iter().filter(|(k, _)| k == &lower).map(|(_, v)| v.as_str()).collect()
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
      break;
    }
    assert!(rest.len() >= size + 2, "truncated chunk of {size} bytes (got {})", rest.len());
    out.extend_from_slice(&rest[..size]);
    assert_eq!(&rest[size..size + 2], b"\r\n", "missing CRLF after chunk");
    rest = &rest[size + 2..];
  }
  out
}

fn send_raw_http(child: &mut Child, addr: SocketAddr, raw_request: &[u8]) -> HttpReply {
  let mut stream = connect_with_retry(child, addr);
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
      Err(err) if err.kind() == std::io::ErrorKind::WouldBlock || err.kind() == std::io::ErrorKind::TimedOut => {
        panic!(
          "timed out reading HTTP response (received {} bytes so far): {:?}",
          response.len(),
          String::from_utf8_lossy(&response)
        );
      }
      Err(err) => panic!(
        "read HTTP response failed after {} bytes ({err:?}): {:?}",
        response.len(),
        String::from_utf8_lossy(&response)
      ),
    }
  }

  drop(stream);
  thread::sleep(Duration::from_millis(20));

  let is_head = raw_request.starts_with(b"HEAD ");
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

  let body = if is_head || status == 204 || status == 304 {
    assert!(
      raw_body.is_empty(),
      "unexpected body bytes ({}) for header-only HTTP response (status {status})",
      raw_body.len()
    );
    Vec::new()
  } else if is_chunked {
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

fn send_http(child: &mut Child, addr: SocketAddr, method: &str, path: &str, headers: &[(&str, &[u8])], body: &[u8]) -> HttpReply {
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
  send_raw_http(child, addr, &req)
}

fn assert_valid_request_id(reply: &HttpReply) -> String {
  let req_id = reply.header("x-request-id").expect("missing X-Request-Id header");
  assert_eq!(req_id.len(), 32, "expected 32-char hex X-Request-Id, got {req_id:?}");
  assert!(
    req_id.bytes().all(|b| b.is_ascii_hexdigit()),
    "expected hex X-Request-Id, got {req_id:?}"
  );
  req_id.to_owned()
}

#[test]
fn web_api_native_tests_static_core_check_and_deterministic_component_emission() {
  let unit = calcit_raw(&[
    "examples/wasi-http-web-api/calcit.cirru",
    "test",
    "--tag",
    "unit",
    "--require-match",
  ]);
  assert!(
    unit.status.success(),
    "native :unit tests failed:\nstdout: {}\nstderr: {}",
    String::from_utf8_lossy(&unit.stdout),
    String::from_utf8_lossy(&unit.stderr)
  );

  let static_core = calcit_raw(&[
    "examples/wasi-http-web-api/calcit.cirru",
    "--check-only",
    "--ns",
    "app.web",
    "--static-core",
  ]);
  assert!(
    static_core.status.success(),
    "app.web --static-core failed:\nstdout: {}\nstderr: {}",
    String::from_utf8_lossy(&static_core.stdout),
    String::from_utf8_lossy(&static_core.stderr)
  );

  let check_dir = tempfile::tempdir().expect("check-only directory");
  let checked = calcit(
    &["examples/wasi-http-web-api/calcit.cirru", "wasi", "--world", "http", "--check-only"],
    check_dir.path(),
  );
  assert!(checked.status.success(), "{}", String::from_utf8_lossy(&checked.stderr));
  assert!(!check_dir.path().join("program.wasm").exists());

  let emit_a = tempfile::tempdir().expect("emit dir A");
  let emit_b = tempfile::tempdir().expect("emit dir B");
  let out_a = calcit(
    &["examples/wasi-http-web-api/calcit.cirru", "wasi", "--world", "http"],
    emit_a.path(),
  );
  assert!(out_a.status.success(), "{}", String::from_utf8_lossy(&out_a.stderr));
  let out_b = calcit(
    &["examples/wasi-http-web-api/calcit.cirru", "wasi", "--world", "http"],
    emit_b.path(),
  );
  assert!(out_b.status.success(), "{}", String::from_utf8_lossy(&out_b.stderr));

  let wasm_a = fs::read(emit_a.path().join("program.wasm")).expect("read first web API Component");
  let wasm_b = fs::read(emit_b.path().join("program.wasm")).expect("read second web API Component");
  assert_eq!(wasm_a, wasm_b, "WASI HTTP web API Component output must be byte-deterministic");

  let engine = Engine::new(&Config::new()).expect("create Wasmtime engine");
  let component = Component::new(&engine, &wasm_a).expect("valid WASI 0.2.12 HTTP web API Component");
  let component_type = component.component_type();
  let imports = component_type.imports(&engine).map(|(name, _)| name).collect::<Vec<_>>();
  assert!(imports.contains(&"wasi:http/types@0.2.12"), "imports: {imports:?}");
  assert!(imports.contains(&"wasi:clocks/monotonic-clock@0.2.12"), "imports: {imports:?}");
  assert!(imports.contains(&"wasi:random/random@0.2.12"), "imports: {imports:?}");
  assert!(imports.contains(&"wasi:cli/stderr@0.2.12"), "imports: {imports:?}");
  assert!(
    !imports.iter().any(|name| name.starts_with("wasi:http/outgoing-handler@")),
    "web API without outbound requests must omit outgoing-handler: {imports:?}"
  );
  assert!(
    !imports.contains(&"wasi:cli/stdout@0.2.12") && !imports.iter().any(|name| name.starts_with("wasi:filesystem/")),
    "web API must omit unused stdout and filesystem imports: {imports:?}"
  );
  let exports = component_type.exports(&engine).map(|(name, _)| name).collect::<Vec<_>>();
  assert_eq!(exports, vec!["wasi:http/incoming-handler@0.2.12"]);
}

#[test]
fn web_api_serves_all_rest_and_middleware_scenarios_under_wasmtime_serve() {
  let emit_dir = tempfile::tempdir().expect("web API emit dir");
  let built = calcit(
    &["examples/wasi-http-web-api/calcit.cirru", "wasi", "--world", "http"],
    emit_dir.path(),
  );
  assert!(built.status.success(), "{}", String::from_utf8_lossy(&built.stderr));
  let wasm_path = emit_dir.path().join("program.wasm");

  let Some(wasmtime_cli) = find_wasmtime_cli() else {
    return;
  };

  let addr = free_loopback_addr();
  let mut guard = ChildGuard(
    Command::new(wasmtime_cli)
      .args([
        "serve",
        "--addr",
        &addr.to_string(),
        "--max-instance-reuse-count",
        "128",
        "--idle-instance-timeout",
        "60s",
        "-W",
        "max-memory-size=8388608",
      ])
      .arg(&wasm_path)
      .stdout(Stdio::piped())
      .stderr(Stdio::piped())
      .spawn()
      .expect("spawn wasmtime serve for web API"),
  );

  let mut observed_req_ids: Vec<(String, u16, String)> = Vec::new();

  // 1. GET /health -> seeded store summary, CORS, X-Request-Id
  let health = send_http(&mut guard.0, addr, "GET", "/health", &[], b"");
  assert_eq!(health.status, 200);
  let rid_health = assert_valid_request_id(&health);
  observed_req_ids.push(("GET".into(), 200, rid_health));
  assert_eq!(health.header("access-control-allow-origin"), Some("*"));
  let health_json = health.json();
  assert_eq!(health_json["ok"], Value::Bool(true));
  assert_eq!(health_json["service"], Value::String("wasi-http-web-api".into()));
  assert_eq!(health_json["tasks_count"], serde_json::json!(2));
  assert_eq!(health_json["revision"], serde_json::json!(1));

  // 2. OPTIONS CORS preflight with Origin header
  let preflight = send_http(
    &mut guard.0,
    addr,
    "OPTIONS",
    "/api/tasks",
    &[("Origin", b"https://app.example.test")],
    b"",
  );
  assert_eq!(preflight.status, 204);
  assert!(preflight.body.is_empty());
  let rid_preflight = assert_valid_request_id(&preflight);
  observed_req_ids.push(("OPTIONS".into(), 204, rid_preflight));
  assert_eq!(preflight.header("access-control-allow-origin"), Some("https://app.example.test"));
  assert_eq!(preflight.header("access-control-allow-methods"), Some("GET, POST, OPTIONS"));
  assert!(
    preflight
      .header("access-control-allow-headers")
      .unwrap_or("")
      .contains("If-None-Match")
  );

  // 3. GET /api/tasks with UTF-8 percent-encoded query, + space, repeated tags, and pagination
  let utf8_q = send_http(
    &mut guard.0,
    addr,
    "GET",
    "/api/tasks?q=%E4%B8%AD%E6%96%87&tag=utf8&tag=http&done=false&page=1&limit=5",
    &[],
    b"",
  );
  assert_eq!(utf8_q.status, 200);
  observed_req_ids.push(("GET".into(), 200, assert_valid_request_id(&utf8_q)));
  let utf8_json = utf8_q.json();
  assert_eq!(utf8_json["total"], serde_json::json!(1));
  assert_eq!(utf8_json["items"][0]["id"], serde_json::json!(2));
  assert_eq!(utf8_json["items"][0]["title"], Value::String("支持中文查询".into()));

  let plus_q = send_http(&mut guard.0, addr, "GET", "/api/tasks?q=Write+WASI&tag=wasi&tag=http", &[], b"");
  assert_eq!(plus_q.status, 200);
  observed_req_ids.push(("GET".into(), 200, assert_valid_request_id(&plus_q)));
  let plus_json = plus_q.json();
  assert_eq!(plus_json["total"], serde_json::json!(1));
  assert_eq!(plus_json["items"][0]["id"], serde_json::json!(1));

  let page2 = send_http(&mut guard.0, addr, "GET", "/api/tasks?page=2&limit=1", &[], b"");
  assert_eq!(page2.status, 200);
  observed_req_ids.push(("GET".into(), 200, assert_valid_request_id(&page2)));
  let page2_json = page2.json();
  assert_eq!(page2_json["total"], serde_json::json!(2));
  assert_eq!(page2_json["page"], serde_json::json!(2));
  assert_eq!(page2_json["limit"], serde_json::json!(1));
  assert_eq!(page2_json["items"].as_array().map(Vec::len), Some(1));
  assert_eq!(page2_json["items"][0]["id"], serde_json::json!(2));

  let bad_pct = send_http(&mut guard.0, addr, "GET", "/api/tasks?q=%ZZ", &[], b"");
  assert_eq!(bad_pct.status, 400);
  observed_req_ids.push(("GET".into(), 400, assert_valid_request_id(&bad_pct)));
  assert_eq!(bad_pct.json()["error"]["code"], Value::String("invalid_query".into()));

  let bad_limit = send_http(&mut guard.0, addr, "GET", "/api/tasks?limit=101", &[], b"");
  assert_eq!(bad_limit.status, 400);
  observed_req_ids.push(("GET".into(), 400, assert_valid_request_id(&bad_limit)));
  assert_eq!(bad_limit.json()["error"]["code"], Value::String("invalid_query".into()));

  // 4. POST /api/tasks: 401, 400, 422, 413, Bearer 201, Basic 201
  let unauth = send_http(
    &mut guard.0,
    addr,
    "POST",
    "/api/tasks",
    &[("Content-Type", b"application/json")],
    br#"{"title":"blocked"}"#,
  );
  assert_eq!(unauth.status, 401);
  observed_req_ids.push(("POST".into(), 401, assert_valid_request_id(&unauth)));
  assert!(unauth.header("www-authenticate").unwrap_or("").contains("Bearer"));
  assert_eq!(unauth.json()["error"]["code"], Value::String("unauthorized".into()));

  let bad_ct = send_http(
    &mut guard.0,
    addr,
    "POST",
    "/api/tasks",
    &[("Authorization", b"Bearer calcit-demo-token"), ("Content-Type", b"text/plain")],
    br#"{"title":"wrong ct"}"#,
  );
  assert_eq!(bad_ct.status, 400);
  observed_req_ids.push(("POST".into(), 400, assert_valid_request_id(&bad_ct)));
  assert_eq!(bad_ct.json()["error"]["code"], Value::String("unsupported_content_type".into()));

  let bad_json = send_http(
    &mut guard.0,
    addr,
    "POST",
    "/api/tasks",
    &[
      ("Authorization", b"Bearer calcit-demo-token"),
      ("Content-Type", b"application/json"),
    ],
    b"{broken",
  );
  assert_eq!(bad_json.status, 400);
  observed_req_ids.push(("POST".into(), 400, assert_valid_request_id(&bad_json)));
  assert_eq!(bad_json.json()["error"]["code"], Value::String("invalid_json".into()));

  let invalid_val = send_http(
    &mut guard.0,
    addr,
    "POST",
    "/api/tasks",
    &[
      ("Authorization", b"Bearer calcit-demo-token"),
      ("Content-Type", b"application/json"),
    ],
    br#"{"title":"   ","tags":["ok",123]}"#,
  );
  assert_eq!(invalid_val.status, 422);
  observed_req_ids.push(("POST".into(), 422, assert_valid_request_id(&invalid_val)));
  assert_eq!(invalid_val.json()["error"]["code"], Value::String("validation_error".into()));

  let oversized_title = "a".repeat(20_000);
  let oversized_body = format!(r#"{{"title":"{oversized_title}"}}"#);
  let too_large = send_http(
    &mut guard.0,
    addr,
    "POST",
    "/api/tasks",
    &[
      ("Authorization", b"Bearer calcit-demo-token"),
      ("Content-Type", b"application/json"),
    ],
    oversized_body.as_bytes(),
  );
  assert_eq!(too_large.status, 413);
  observed_req_ids.push(("POST".into(), 413, assert_valid_request_id(&too_large)));
  assert_eq!(too_large.json()["error"]["code"], Value::String("payload_too_large".into()));

  let created_bearer = send_http(
    &mut guard.0,
    addr,
    "POST",
    "/api/tasks",
    &[
      ("AUTHORIZATION", b"bearer calcit-demo-token"),
      ("Content-Type", b"Application/JSON; charset=utf-8"),
    ],
    br#"{"title":"  Bearer Task  ","tags":["wasi","api"]}"#,
  );
  assert_eq!(created_bearer.status, 201);
  observed_req_ids.push(("POST".into(), 201, assert_valid_request_id(&created_bearer)));
  assert_eq!(created_bearer.header("location"), Some("/api/tasks/3"));
  assert_eq!(created_bearer.header("etag"), Some("\"task-3-v1\""));
  let c1_json = created_bearer.json();
  assert_eq!(c1_json["task"]["id"], serde_json::json!(3));
  assert_eq!(c1_json["task"]["title"], Value::String("Bearer Task".into()));

  // Basic auth: alice:calcit-secret -> YWxpY2U6Y2FsY2l0LXNlY3JldA==
  let created_basic = send_http(
    &mut guard.0,
    addr,
    "POST",
    "/api/tasks",
    &[
      ("Authorization", b"Basic YWxpY2U6Y2FsY2l0LXNlY3JldA=="),
      ("Content-Type", b"application/json"),
    ],
    "{\"title\":\"任务 🚀\",\"done\":true,\"tags\":[\"utf8\"]}".as_bytes(),
  );
  assert_eq!(created_basic.status, 201);
  observed_req_ids.push(("POST".into(), 201, assert_valid_request_id(&created_basic)));
  let c2_json = created_basic.json();
  assert_eq!(c2_json["task"]["id"], serde_json::json!(4));
  assert_eq!(c2_json["task"]["title"], Value::String("任务 🚀".into()));
  assert_eq!(c2_json["task"]["done"], Value::Bool(true));

  // 4-byte UTF-8 percent-decoding query (?q=%F0%9F%9A%80 -> "🚀")
  let emoji_q = send_http(&mut guard.0, addr, "GET", "/api/tasks?q=%F0%9F%9A%80&tag=utf8", &[], b"");
  assert_eq!(emoji_q.status, 200);
  observed_req_ids.push(("GET".into(), 200, assert_valid_request_id(&emoji_q)));
  let emoji_json = emoji_q.json();
  assert_eq!(emoji_json["total"], serde_json::json!(1));
  assert_eq!(emoji_json["items"][0]["id"], serde_json::json!(4));

  // 5. GET /api/tasks/:id + ETag / If-None-Match -> 304 + PATCH + DELETE
  let get3 = send_http(&mut guard.0, addr, "GET", "/api/tasks/3", &[], b"");
  assert_eq!(get3.status, 200);
  observed_req_ids.push(("GET".into(), 200, assert_valid_request_id(&get3)));
  assert_eq!(get3.header("etag"), Some("\"task-3-v1\""));

  let cond_hit = send_http(
    &mut guard.0,
    addr,
    "GET",
    "/api/tasks/3",
    &[("If-None-Match", b"\"task-3-v1\"")],
    b"",
  );
  assert_eq!(cond_hit.status, 304);
  assert!(cond_hit.body.is_empty());
  observed_req_ids.push(("GET".into(), 304, assert_valid_request_id(&cond_hit)));

  let cond_weak_hit = send_http(
    &mut guard.0,
    addr,
    "GET",
    "/api/tasks/3",
    &[("IF-NONE-MATCH", b"W/\"task-3-v1\"")],
    b"",
  );
  assert_eq!(cond_weak_hit.status, 304);
  observed_req_ids.push(("GET".into(), 304, assert_valid_request_id(&cond_weak_hit)));

  let patched3 = send_http(
    &mut guard.0,
    addr,
    "PATCH",
    "/api/tasks/3",
    &[
      ("Authorization", b"Bearer calcit-demo-token"),
      ("Content-Type", b"application/json"),
    ],
    br#"{"title":"Patched Task","done":true}"#,
  );
  assert_eq!(patched3.status, 200);
  observed_req_ids.push(("PATCH".into(), 200, assert_valid_request_id(&patched3)));
  assert_eq!(patched3.header("etag"), Some("\"task-3-v2\""));
  assert_eq!(patched3.json()["task"]["revision"], serde_json::json!(2));

  let cond_stale_miss = send_http(
    &mut guard.0,
    addr,
    "GET",
    "/api/tasks/3",
    &[("If-None-Match", b"\"task-3-v1\"")],
    b"",
  );
  assert_eq!(cond_stale_miss.status, 200);
  observed_req_ids.push(("GET".into(), 200, assert_valid_request_id(&cond_stale_miss)));
  assert_eq!(cond_stale_miss.header("etag"), Some("\"task-3-v2\""));
  assert_eq!(cond_stale_miss.json()["task"]["title"], Value::String("Patched Task".into()));

  let deleted3 = send_http(
    &mut guard.0,
    addr,
    "DELETE",
    "/api/tasks/3",
    &[("Authorization", b"Basic YWxpY2U6Y2FsY2l0LXNlY3JldA==")],
    b"",
  );
  assert_eq!(deleted3.status, 200);
  observed_req_ids.push(("DELETE".into(), 200, assert_valid_request_id(&deleted3)));
  assert_eq!(deleted3.json()["deleted"], Value::Bool(true));

  let get3_after_del = send_http(&mut guard.0, addr, "GET", "/api/tasks/3", &[], b"");
  assert_eq!(get3_after_del.status, 404);
  observed_req_ids.push(("GET".into(), 404, assert_valid_request_id(&get3_after_del)));
  assert_eq!(get3_after_del.json()["error"]["code"], Value::String("task_not_found".into()));

  let bad_id = send_http(&mut guard.0, addr, "GET", "/api/tasks/not-an-int", &[], b"");
  assert_eq!(bad_id.status, 400);
  observed_req_ids.push(("GET".into(), 400, assert_valid_request_id(&bad_id)));
  assert_eq!(bad_id.json()["error"]["code"], Value::String("invalid_task_id".into()));

  // 6. 405 Method Not Allowed with Allow + 404 Not Found
  let mna_tasks = send_http(&mut guard.0, addr, "PUT", "/api/tasks", &[], b"");
  assert_eq!(mna_tasks.status, 405);
  observed_req_ids.push(("PUT".into(), 405, assert_valid_request_id(&mna_tasks)));
  assert_eq!(mna_tasks.header("allow"), Some("GET, POST, OPTIONS"));

  let mna_item = send_http(&mut guard.0, addr, "POST", "/api/tasks/1", &[], b"");
  assert_eq!(mna_item.status, 405);
  observed_req_ids.push(("POST".into(), 405, assert_valid_request_id(&mna_item)));
  assert_eq!(mna_item.header("allow"), Some("GET, PATCH, DELETE, OPTIONS"));

  let mna_health = send_http(&mut guard.0, addr, "POST", "/health", &[], b"");
  assert_eq!(mna_health.status, 405);
  observed_req_ids.push(("POST".into(), 405, assert_valid_request_id(&mna_health)));
  assert_eq!(mna_health.header("allow"), Some("GET, OPTIONS"));

  let not_found = send_http(&mut guard.0, addr, "GET", "/api/missing/route", &[], b"");
  assert_eq!(not_found.status, 404);
  observed_req_ids.push(("GET".into(), 404, assert_valid_request_id(&not_found)));
  assert_eq!(not_found.json()["error"]["code"], Value::String("not_found".into()));

  // 7. POST /api/session preserving MULTIPLE Set-Cookie headers + GET /api/me reading Cookie
  let bad_login = send_http(
    &mut guard.0,
    addr,
    "POST",
    "/api/session",
    &[("Content-Type", b"application/json")],
    br#"{"username":"alice","password":"wrong"}"#,
  );
  assert_eq!(bad_login.status, 401);
  observed_req_ids.push(("POST".into(), 401, assert_valid_request_id(&bad_login)));

  let login = send_http(
    &mut guard.0,
    addr,
    "POST",
    "/api/session",
    &[("Content-Type", b"application/json")],
    br#"{"username":"alice","password":"calcit-secret","role":"admin"}"#,
  );
  assert_eq!(login.status, 201);
  observed_req_ids.push(("POST".into(), 201, assert_valid_request_id(&login)));

  let set_cookies = login.header_values("set-cookie");
  assert_eq!(
    set_cookies.len(),
    3,
    "expected 3 distinct Set-Cookie headers preserved across WASI HTTP, got: {set_cookies:?}"
  );
  let sid_cookie = set_cookies.iter().find(|c| c.starts_with("sid=")).expect("missing sid Set-Cookie");
  assert!(set_cookies.iter().any(|c| c.starts_with("csrf_token=")));
  assert!(set_cookies.iter().any(|c| c.starts_with("api_role=admin")));
  let sid_token = sid_cookie
    .strip_prefix("sid=")
    .and_then(|rest| rest.split(';').next())
    .expect("extract sid token");
  assert_eq!(sid_token.len(), 32);

  let me_unauth = send_http(&mut guard.0, addr, "GET", "/api/me", &[], b"");
  assert_eq!(me_unauth.status, 401);
  observed_req_ids.push(("GET".into(), 401, assert_valid_request_id(&me_unauth)));

  let cookie_hdr = format!("theme=dark; sid={sid_token}; prefs=dense");
  let me_cookie = send_http(
    &mut guard.0,
    addr,
    "GET",
    "/api/me",
    &[("cOoKiE", cookie_hdr.as_bytes()), ("oRiGiN", b"https://client.example.test")],
    b"",
  );
  assert_eq!(me_cookie.status, 200);
  assert_eq!(me_cookie.header("access-control-allow-origin"), Some("https://client.example.test"));
  observed_req_ids.push(("GET".into(), 200, assert_valid_request_id(&me_cookie)));
  let me_json = me_cookie.json();
  assert_eq!(me_json["authenticated"], Value::Bool(true));
  assert_eq!(me_json["scheme"], Value::String("cookie".into()));
  assert_eq!(me_json["username"], Value::String("alice".into()));
  assert_eq!(me_json["role"], Value::String("admin".into()));
  assert_eq!(me_json["cookies"]["theme"], Value::String("dark".into()));
  assert_eq!(me_json["cookies"]["prefs"], Value::String("dense".into()));
  assert_eq!(me_json["cookies"]["sid"], Value::String(sid_token.into()));

  // 8. Multi-turn stability under 8 MiB memory cap
  for step in 0..24 {
    let list_r = send_http(&mut guard.0, addr, "GET", "/api/tasks?page=1&limit=2", &[], b"");
    assert_eq!(list_r.status, 200, "multi-turn step {step} failed");
    observed_req_ids.push(("GET".into(), 200, assert_valid_request_id(&list_r)));
  }

  // Every X-Request-Id across all turns must be unique.
  let unique_ids: HashSet<&str> = observed_req_ids.iter().map(|(_, _, id)| id.as_str()).collect();
  assert_eq!(unique_ids.len(), observed_req_ids.len(), "expected unique X-Request-Id per request");

  // 9. Verify structured stderr access logs match request IDs, methods, statuses, and latency_ms
  let (stdout, stderr) = guard.kill_and_collect_output();
  assert!(stdout.trim().is_empty(), "unexpected stdout output: {stdout:?}");

  let mut logged_ids: HashSet<String> = HashSet::new();
  for line in stderr.lines() {
    if let Some((_, json_part)) = line.split_once(":: ") {
      let entry: Value =
        serde_json::from_str(json_part.trim()).unwrap_or_else(|e| panic!("invalid stderr access log JSON ({e}): {line:?}"));
      assert_eq!(entry["event"], Value::String("access_log".into()));
      assert!(entry["method"].is_string());
      assert!(entry["path"].is_string());
      assert!(entry["status"].is_number());
      let latency = entry["latency_ms"].as_f64().expect("numeric latency_ms");
      assert!(latency >= 0.0, "negative latency_ms: {latency}");
      if let Some(rid) = entry["request_id"].as_str() {
        logged_ids.insert(rid.to_owned());
      }
    }
  }
  for (_, _, rid) in &observed_req_ids {
    assert!(
      logged_ids.contains(rid),
      "missing stderr structured access log for request_id={rid}; stderr:\n{stderr}"
    );
  }
}
