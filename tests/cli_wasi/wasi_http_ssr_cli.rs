use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;
use wasmtime::component::Component;
use wasmtime::{Config, Engine};

struct ChildGuard(Child);

impl ChildGuard {
  fn kill_and_wait(&mut self) {
    let _ = self.0.kill();
    let _ = self.0.wait();
  }
}

impl Drop for ChildGuard {
  fn drop(&mut self) {
    self.kill_and_wait();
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

fn require_live_tools_enabled() -> bool {
  matches!(std::env::var("CALCIT_WASI_REQUIRE_LIVE_TOOLS").as_deref(), Ok("1"))
}

fn parse_bound_addr_from_line(line: &str) -> Option<SocketAddr> {
  let idx = line.find("127.0.0.1:")?;
  let rest = &line[idx..];
  let token: String = rest.chars().take_while(|c| c.is_ascii_digit() || *c == '.' || *c == ':').collect();
  token.parse::<SocketAddr>().ok()
}

fn spawn_pipe_reader<R: Read + Send + 'static>(stream: R, tx: mpsc::Sender<String>) -> thread::JoinHandle<String> {
  thread::spawn(move || {
    let mut reader = BufReader::new(stream);
    let mut all = String::new();
    let mut line = String::new();
    loop {
      line.clear();
      match reader.read_line(&mut line) {
        Ok(0) => break,
        Ok(_) => {
          all.push_str(&line);
          let _ = tx.send(line.clone());
        }
        Err(_) => break,
      }
    }
    all
  })
}

fn wait_for_bound_addr(child: &mut Child, rx: &mpsc::Receiver<String>) -> SocketAddr {
  let deadline = Instant::now() + Duration::from_secs(10);
  let mut seen_lines = Vec::new();
  loop {
    if let Some(status) = child.try_wait().expect("poll wasmtime serve") {
      panic!(
        "wasmtime serve exited early ({status}) before binding a port; output:\n{}",
        seen_lines.join("")
      );
    }
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
      panic!(
        "timed out waiting for wasmtime serve bound port; output so far:\n{}",
        seen_lines.join("")
      );
    }
    match rx.recv_timeout(remaining.min(Duration::from_millis(100))) {
      Ok(line) => {
        if let Some(addr) = parse_bound_addr_from_line(&line) {
          return addr;
        }
        seen_lines.push(line);
      }
      Err(mpsc::RecvTimeoutError::Timeout) => {}
      Err(mpsc::RecvTimeoutError::Disconnected) => {
        panic!(
          "wasmtime serve closed stdout/stderr before binding a port; output:\n{}",
          seen_lines.join("")
        );
      }
    }
  }
}

fn connect_with_retry(child: &mut Child, addr: SocketAddr) -> TcpStream {
  let deadline = Instant::now() + Duration::from_secs(10);
  loop {
    if let Some(status) = child.try_wait().expect("poll wasmtime serve") {
      panic!("wasmtime serve exited unexpectedly ({status})");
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
  trailers: Vec<(String, String)>,
  body: Vec<u8>,
}

impl HttpReply {
  fn header(&self, name: &str) -> Option<&str> {
    let lower = name.to_ascii_lowercase();
    self.headers.iter().find(|(k, _)| k == &lower).map(|(_, v)| v.as_str())
  }

  fn body_text(&self) -> &str {
    std::str::from_utf8(&self.body).unwrap_or_else(|e| {
      panic!(
        "non-UTF-8 HTTP body (status {}): {e}: {:?}",
        self.status,
        String::from_utf8_lossy(&self.body)
      )
    })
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

struct DecodedChunkedBody {
  body: Vec<u8>,
  trailers: Vec<(String, String)>,
}

/// Strict RFC 9112 §7.1 chunked transfer decoder validating chunk sizes, CRLF framing,
/// and complete trailer-section termination.
fn decode_chunked_with_trailers(raw: &[u8]) -> Result<DecodedChunkedBody, String> {
  let mut rest = raw;
  let mut out = Vec::new();

  loop {
    let pos = rest
      .windows(2)
      .position(|w| w == b"\r\n")
      .ok_or_else(|| format!("missing CRLF after chunk size in {} remaining bytes", rest.len()))?;
    let size_line = std::str::from_utf8(&rest[..pos]).map_err(|e| format!("non-UTF-8 chunk size line: {e}"))?;
    let size_hex = size_line.split(';').next().unwrap_or("").trim();
    if size_hex.is_empty() || !size_hex.bytes().all(|b| b.is_ascii_hexdigit()) {
      return Err(format!("invalid chunk size {size_hex:?}"));
    }
    let size = usize::from_str_radix(size_hex, 16).map_err(|e| format!("bad chunk size {size_hex:?}: {e}"))?;
    rest = &rest[pos + 2..];

    if size == 0 {
      break;
    }

    if rest.len() < size + 2 {
      return Err(format!("truncated chunk of {size} bytes (got {})", rest.len()));
    }
    out.extend_from_slice(&rest[..size]);
    if &rest[size..size + 2] != b"\r\n" {
      return Err("missing CRLF after chunk payload".to_owned());
    }
    rest = &rest[size + 2..];
  }

  // RFC 9112 §7.1.2: trailer-section = *( field-line CRLF ) CRLF
  let mut trailers = Vec::new();
  loop {
    let pos = rest
      .windows(2)
      .position(|w| w == b"\r\n")
      .ok_or_else(|| "unterminated chunked trailer section (missing final CRLF)".to_owned())?;
    if pos == 0 {
      rest = &rest[2..];
      break;
    }
    let line = std::str::from_utf8(&rest[..pos]).map_err(|e| format!("non-UTF-8 trailer line: {e}"))?;
    let (name, value) = line
      .split_once(':')
      .ok_or_else(|| format!("malformed chunked trailer line without ':': {line:?}"))?;
    let trimmed_name = name.trim();
    if trimmed_name.is_empty()
      || !trimmed_name
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
    {
      return Err(format!("invalid chunked trailer field name: {trimmed_name:?}"));
    }
    trailers.push((trimmed_name.to_ascii_lowercase(), value.trim().to_owned()));
    rest = &rest[pos + 2..];
  }

  if !rest.is_empty() {
    return Err(format!("unexpected {} trailing bytes after chunked trailer terminator", rest.len()));
  }

  Ok(DecodedChunkedBody { body: out, trailers })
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

  let mut stream = connect_with_retry(child, addr);
  stream.set_read_timeout(Some(Duration::from_secs(10))).expect("set read timeout");
  stream.set_write_timeout(Some(Duration::from_secs(10))).expect("set write timeout");
  let _ = stream.write_all(&req);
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
  // Give `wasmtime serve` a brief settle window to return the stateful component
  // instance to its reuse pool before the next sequential request opens a new
  // TCP connection (prevents a race where a fresh unseeded instance is spawned).
  thread::sleep(Duration::from_millis(5));

  let is_head = method.eq_ignore_ascii_case("HEAD");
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

  let mut resp_headers = Vec::new();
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
      resp_headers.push((lower_name, trimmed_val));
    }
  }

  let (decoded_body, trailers) = if is_head || status == 204 || status == 304 {
    assert!(
      raw_body.is_empty(),
      "unexpected body bytes ({}) for header-only HTTP response (status {status})",
      raw_body.len()
    );
    (Vec::new(), Vec::new())
  } else if is_chunked {
    let decoded =
      decode_chunked_with_trailers(raw_body).unwrap_or_else(|e| panic!("RFC 9112 chunked decode failed (status {status}): {e}"));
    (decoded.body, decoded.trailers)
  } else if let Some(len) = content_length {
    assert_eq!(
      raw_body.len(),
      len,
      "HTTP response body length ({}) did not match Content-Length ({len})",
      raw_body.len()
    );
    (raw_body.to_vec(), Vec::new())
  } else {
    (raw_body.to_vec(), Vec::new())
  };

  HttpReply {
    status,
    headers: resp_headers,
    trailers,
    body: decoded_body,
  }
}

#[test]
fn chunked_trailer_decoder_enforces_rfc9112_framing() {
  let decoded = decode_chunked_with_trailers(b"5\r\nhello\r\n0\r\n\r\n").expect("empty trailer section");
  assert_eq!(decoded.body, b"hello");
  assert!(decoded.trailers.is_empty());

  let decoded2 = decode_chunked_with_trailers(b"3;ext=1\r\nfoo\r\n3\r\nbar\r\n0\r\nX-Checksum: abc123\r\n\r\n").expect("with trailer");
  assert_eq!(decoded2.body, b"foobar");
  assert_eq!(decoded2.trailers, vec![("x-checksum".to_owned(), "abc123".to_owned())]);

  assert!(decode_chunked_with_trailers(b"5\r\nhello\r\n0\r\n").is_err());
  assert!(decode_chunked_with_trailers(b"5\r\nhello\r\n0\r\nbad-trailer\r\n\r\n").is_err());
  assert!(decode_chunked_with_trailers(b"5\r\nhello\r\n0\r\n\r\nextra").is_err());
}

#[test]
fn ssr_native_tests_static_core_check_and_minimal_deterministic_component() {
  let tests_out = calcit_raw(&["examples/wasi-http-ssr/calcit.cirru", "test", "--require-match"]);
  assert!(
    tests_out.status.success(),
    "native :tests failed:\nstdout: {}\nstderr: {}",
    String::from_utf8_lossy(&tests_out.stdout),
    String::from_utf8_lossy(&tests_out.stderr)
  );

  let static_core = calcit_raw(&[
    "examples/wasi-http-ssr/calcit.cirru",
    "--check-only",
    "--ns",
    "app.ssr",
    "--static-core",
  ]);
  assert!(
    static_core.status.success(),
    "app.ssr --static-core failed:\nstdout: {}\nstderr: {}",
    String::from_utf8_lossy(&static_core.stdout),
    String::from_utf8_lossy(&static_core.stderr)
  );

  let check_dir = tempfile::tempdir().expect("check-only directory");
  let checked = calcit(
    &["examples/wasi-http-ssr/calcit.cirru", "wasi", "--world", "http", "--check-only"],
    check_dir.path(),
  );
  assert!(checked.status.success(), "{}", String::from_utf8_lossy(&checked.stderr));
  assert!(!check_dir.path().join("program.wasm").exists());

  let emit_a = tempfile::tempdir().expect("emit dir A");
  let emit_b = tempfile::tempdir().expect("emit dir B");
  let out_a = calcit(&["examples/wasi-http-ssr/calcit.cirru", "wasi", "--world", "http"], emit_a.path());
  assert!(out_a.status.success(), "{}", String::from_utf8_lossy(&out_a.stderr));
  let out_b = calcit(&["examples/wasi-http-ssr/calcit.cirru", "wasi", "--world", "http"], emit_b.path());
  assert!(out_b.status.success(), "{}", String::from_utf8_lossy(&out_b.stderr));

  let wasm_a = fs::read(emit_a.path().join("program.wasm")).expect("read first SSR Component");
  let wasm_b = fs::read(emit_b.path().join("program.wasm")).expect("read second SSR Component");
  assert_eq!(wasm_a, wasm_b, "WASI HTTP SSR Component output must be byte-deterministic");

  let engine = Engine::new(&Config::new()).expect("create Wasmtime engine");
  let component = Component::new(&engine, &wasm_a).expect("valid WASI 0.2.12 HTTP SSR Component");
  let component_type = component.component_type();
  let imports = component_type.imports(&engine).map(|(name, _)| name).collect::<Vec<_>>();
  assert!(imports.contains(&"wasi:http/types@0.2.12"), "imports: {imports:?}");
  assert!(
    !imports.iter().any(|name| {
      name.starts_with("wasi:http/outgoing-handler@")
        || name.starts_with("wasi:filesystem/")
        || name.starts_with("wasi:clocks/")
        || name.starts_with("wasi:random/")
        || *name == "wasi:cli/stdout@0.2.12"
        || *name == "wasi:cli/stderr@0.2.12"
    }),
    "SSR component must have minimal WASI HTTP imports: {imports:?}"
  );
  let exports = component_type.exports(&engine).map(|(name, _)| name).collect::<Vec<_>>();
  assert_eq!(exports, vec!["wasi:http/incoming-handler@0.2.12"]);
}

#[test]
fn ssr_serves_html_css_json_prg_and_xss_422_under_wasmtime_serve() {
  let emit_dir = tempfile::tempdir().expect("SSR emit dir");
  let built = calcit(&["examples/wasi-http-ssr/calcit.cirru", "wasi", "--world", "http"], emit_dir.path());
  assert!(built.status.success(), "{}", String::from_utf8_lossy(&built.stderr));
  let wasm_path = emit_dir.path().join("program.wasm");

  let Some(wasmtime_cli) = find_wasmtime_cli() else {
    if require_live_tools_enabled() {
      panic!("CALCIT_WASI_REQUIRE_LIVE_TOOLS=1 is set, but wasmtime CLI was not found");
    }
    return;
  };

  let mut guard = ChildGuard(
    Command::new(wasmtime_cli)
      .args([
        "serve",
        "--addr",
        "127.0.0.1:0",
        "--max-instance-reuse-count",
        "128",
        "--max-concurrent-requests",
        "1",
        "--max-concurrent-connections",
        "1",
        "--idle-instance-timeout",
        "60s",
        "-W",
        "max-memory-size=8388608",
      ])
      .arg(&wasm_path)
      .stdout(Stdio::piped())
      .stderr(Stdio::piped())
      .spawn()
      .expect("spawn wasmtime serve for SSR"),
  );

  let (tx, rx) = mpsc::channel();
  let stdout_handle = spawn_pipe_reader(guard.0.stdout.take().expect("piped stdout"), tx.clone());
  let stderr_handle = spawn_pipe_reader(guard.0.stderr.take().expect("piped stderr"), tx);

  let addr = wait_for_bound_addr(&mut guard.0, &rx);

  // 1. GET / renders seeded HTML page with stylesheet link and form
  let home = send_http(&mut guard.0, addr, "GET", "/", &[], b"");
  assert_eq!(home.status, 200);
  assert_eq!(home.header("content-type"), Some("text/html; charset=utf-8"));
  let home_html = home.body_text();
  assert!(home_html.contains("<!DOCTYPE html>"));
  assert!(home_html.contains("<link rel=\"stylesheet\" href=\"/assets/style.css\">"));
  assert!(home_html.contains("<form method=\"POST\" action=\"/submit\">"));
  assert!(home_html.contains("Welcome to WASI SSR"));
  assert!(home_html.contains("中文表单与 UTF-8 支持"));

  // 2. GET / with query string strips query for routing and strictly escapes flash
  let home_flash = send_http(
    &mut guard.0,
    addr,
    "GET",
    "/?flash=%3Cscript%3Ealert(9)%3C%2Fscript%3E&status=%22ok%22&tag=wasi",
    &[],
    b"",
  );
  assert_eq!(home_flash.status, 200);
  let flash_html = home_flash.body_text();
  assert!(!flash_html.contains("<script>"));
  assert!(flash_html.contains("&lt;script&gt;alert(9)&lt;/script&gt;"));
  assert!(flash_html.contains("data-status=\"&quot;ok&quot;\""));
  assert!(flash_html.contains("Welcome to WASI SSR"));
  assert!(!flash_html.contains("中文表单与 UTF-8 支持"));

  // 3. GET /assets/style.css serves CSS from the same component
  let css = send_http(&mut guard.0, addr, "GET", "/assets/style.css?v=1", &[], b"");
  assert_eq!(css.status, 200);
  assert_eq!(css.header("content-type"), Some("text/css; charset=utf-8"));
  assert!(css.body_text().contains(".container"));
  assert!(css.body_text().contains(".note-card"));

  // 4. GET /api/notes serves JSON from the same component
  let api_before = send_http(&mut guard.0, addr, "GET", "/api/notes", &[], b"");
  assert_eq!(api_before.status, 200);
  assert_eq!(api_before.header("content-type"), Some("application/json; charset=utf-8"));
  let api_before_json = api_before.json();
  assert_eq!(api_before_json["ok"], Value::Bool(true));
  assert_eq!(api_before_json["count"], serde_json::json!(2));

  // 5. Invalid/XSS POST /submit submissions -> 422 escaped HTML + preserved fields
  // 5a. Missing required author + XSS payloads in title, tag, and body (attribute + textarea contexts)
  let xss_missing = send_http(
    &mut guard.0,
    addr,
    "POST",
    "/submit",
    &[("Content-Type", b"application/x-www-form-urlencoded; charset=utf-8")],
    b"title=%3Cscript%3Ealert(1)%3C%2Fscript%3E&author=&body=%3C%2Ftextarea%3E%3Cscript%3Ealert(2)%3C%2Fscript%3E&tag=%22+onfocus%3D%27alert(3)%27&tag=safe",
  );
  assert_eq!(xss_missing.status, 422);
  assert_eq!(xss_missing.header("content-type"), Some("text/html; charset=utf-8"));
  let xss_html = xss_missing.body_text();
  assert!(!xss_html.contains("<script>"));
  assert!(!xss_html.contains("</textarea><script>"));
  assert!(xss_html.contains("Author is required"));
  assert!(xss_html.contains("value=\"&lt;script&gt;alert(1)&lt;/script&gt;\""));
  assert!(xss_html.contains("&lt;/textarea&gt;&lt;script&gt;alert(2)&lt;/script&gt;"));
  assert!(xss_html.contains("&quot; onfocus=&#39;alert(3)&#39;"));

  // 5b. Oversized field with quoted author preserved & escaped
  let oversized_title = "a".repeat(121);
  let oversized_form = format!("title={oversized_title}&author=%22Alice%22&body=ok");
  let oversized_resp = send_http(
    &mut guard.0,
    addr,
    "POST",
    "/submit",
    &[("Content-Type", b"application/x-www-form-urlencoded")],
    oversized_form.as_bytes(),
  );
  assert_eq!(oversized_resp.status, 422);
  let oversized_html = oversized_resp.body_text();
  assert!(oversized_html.contains("at most 120 characters"));
  assert!(oversized_html.contains("value=\"&quot;Alice&quot;\""));

  // 5c. Bad Content-Type (including prefix-only mismatch) -> 422
  let bad_ct = send_http(
    &mut guard.0,
    addr,
    "POST",
    "/submit",
    &[("Content-Type", b"application/x-www-form-urlencoded-extra")],
    b"title=hi&author=Alice&body=ok",
  );
  assert_eq!(bad_ct.status, 422);
  assert!(bad_ct.body_text().contains("Unsupported Content-Type"));

  // 5d. Malformed %ZZ percent-encoding -> 422 with valid XSS title preserved & escaped
  let bad_pct = send_http(
    &mut guard.0,
    addr,
    "POST",
    "/submit",
    &[("Content-Type", b"application/x-www-form-urlencoded")],
    b"title=%3Cscript%3Ealert(4)%3C%2Fscript%3E&author=Eve&body=bad%ZZ",
  );
  assert_eq!(bad_pct.status, 422);
  let bad_pct_html = bad_pct.body_text();
  assert!(!bad_pct_html.contains("<script>"));
  assert!(bad_pct_html.contains("Malformed percent-encoding"));
  assert!(bad_pct_html.contains("value=\"&lt;script&gt;alert(4)&lt;/script&gt;\""));

  // 5e. Preserve both CSV `tags`, repeated `tag`, framing textarea newline, and all oversized tag errors
  let both_tags_and_newline = send_http(
    &mut guard.0,
    addr,
    "POST",
    "/submit",
    &[("Content-Type", b"application/x-www-form-urlencoded")],
    format!(
      "title=ok&author=&body=%0AFirst+line&tags=green&tag=blue&tag={}&tag={}",
      "x".repeat(33),
      "y".repeat(34)
    )
    .as_bytes(),
  );
  assert_eq!(both_tags_and_newline.status, 422);
  let both_html = both_tags_and_newline.body_text();
  assert!(both_html.contains("Author is required"));
  assert!(both_html.contains(&format!("Tag exceeds 32 characters: {}", "x".repeat(33))));
  assert!(both_html.contains(&format!("Tag exceeds 32 characters: {}", "y".repeat(34))));
  assert!(both_html.contains("name=\"tags\" type=\"text\" value=\"green\""));
  assert!(both_html.contains("<input type=\"hidden\" name=\"tag\" value=\"blue\">"));
  assert!(both_html.contains("<textarea id=\"body\" name=\"body\" rows=\"4\">\n\nFirst line</textarea>"));

  // 6. Valid POST /submit -> 303 See Other with percent-encoded Location + follow redirect
  let valid_post = send_http(
    &mut guard.0,
    addr,
    "POST",
    "/submit",
    &[("Content-Type", b"application/x-www-form-urlencoded")],
    "title=PRG+%E7%AC%94%E8%AE%B0+%26+%3Csafe%3E&author=Bob+%F0%9F%9A%80&body=Hello+World%2B1&tag=live&tag=utf8".as_bytes(),
  );
  assert_eq!(valid_post.status, 303);
  assert!(valid_post.body.is_empty());
  let location = valid_post
    .header("location")
    .expect("303 See Other must include Location header")
    .to_owned();
  assert!(
    location.starts_with("/?status=created&id=3&flash="),
    "unexpected Location: {location:?}"
  );
  assert!(
    location.is_ascii() && !location.contains(' ') && !location.contains('<'),
    "Location must be percent-encoded ASCII: {location:?}"
  );

  // Follow PRG redirect
  let followed = send_http(&mut guard.0, addr, "GET", &location, &[], b"");
  assert_eq!(followed.status, 200);
  let followed_html = followed.body_text();
  assert!(!followed_html.contains("<safe>"));
  assert!(followed_html.contains("Created note: PRG 笔记 &amp; &lt;safe&gt;"));
  assert!(followed_html.contains("By Bob 🚀"));
  assert!(followed_html.contains("Hello World+1"));

  // Confirm JSON endpoint reflects stored note #3
  let api_after = send_http(&mut guard.0, addr, "GET", "/api/notes", &[], b"");
  assert_eq!(api_after.status, 200);
  let api_after_json = api_after.json();
  assert_eq!(api_after_json["count"], serde_json::json!(3));
  assert_eq!(api_after_json["notes"][2]["title"], Value::String("PRG 笔记 & <safe>".into()));
  assert_eq!(api_after_json["notes"][2]["author"], Value::String("Bob 🚀".into()));
  assert_eq!(api_after_json["notes"][2]["body"], Value::String("Hello World+1".into()));
  assert_eq!(api_after_json["notes"][2]["tags"], serde_json::json!(["live", "utf8"]));

  // 7. 405 + Allow and XSS-safe 404
  let mna = send_http(&mut guard.0, addr, "GET", "/submit", &[], b"");
  assert_eq!(mna.status, 405);
  assert_eq!(mna.header("allow"), Some("POST"));

  let not_found = send_http(&mut guard.0, addr, "GET", "/%3Cscript%3E", &[], b"");
  assert_eq!(not_found.status, 404);
  assert!(!not_found.body_text().contains("<script>"));
  assert!(not_found.body_text().contains("&lt;script&gt;"));

  // 8. Repeated turns under 8 MiB memory cap
  for step in 0..24 {
    let page = send_http(&mut guard.0, addr, "GET", "/?tag=live", &[], b"");
    assert_eq!(page.status, 200, "repeated HTML turn {step} failed");
    assert!(page.body_text().contains("PRG 笔记 &amp; &lt;safe&gt;"));

    let notes = send_http(&mut guard.0, addr, "GET", "/api/notes", &[], b"");
    assert_eq!(notes.status, 200, "repeated JSON turn {step} failed");
    assert_eq!(notes.json()["count"], serde_json::json!(3));
  }

  assert!(
    home.trailers.is_empty() && api_after.trailers.is_empty(),
    "unexpected HTTP trailers"
  );

  guard.kill_and_wait();
  let stdout = stdout_handle.join().expect("join stdout reader");
  let stderr = stderr_handle.join().expect("join stderr reader");
  assert!(stdout.trim().is_empty(), "unexpected stdout output: {stdout:?}");
  assert!(
    stderr.contains("127.0.0.1:"),
    "expected bound loopback address log in stderr: {stderr:?}"
  );
}
