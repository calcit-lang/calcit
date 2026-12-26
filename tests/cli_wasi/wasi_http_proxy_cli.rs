use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::{Arc, Mutex, mpsc};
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

fn edit_def(snapshot: &Path, target: &str, code: &str, schema: &str) {
  let snapshot_str = snapshot.to_str().expect("UTF-8 snapshot path");
  let def_res = calcit_raw(&[
    snapshot_str,
    "edit",
    "def",
    target,
    "--overwrite",
    "--input-format",
    "cirru",
    "--code",
    code,
  ]);
  assert!(
    def_res.status.success(),
    "edit def {target}: {}",
    String::from_utf8_lossy(&def_res.stderr)
  );
  let schema_res = calcit_raw(&[snapshot_str, "edit", "schema", target, "--input-format", "cirru", "--code", schema]);
  assert!(
    schema_res.status.success(),
    "edit schema {target}: {}",
    String::from_utf8_lossy(&schema_res.stderr)
  );
}

fn find_wasmtime_cli() -> Option<PathBuf> {
  if let Some(cli) = std::env::var_os("WASMTIME_CLI") {
    return Some(PathBuf::from(cli));
  }
  let probe = Command::new("wasmtime").arg("--version").output().ok()?;
  probe.status.success().then(|| PathBuf::from("wasmtime"))
}

fn require_live_tools_enabled() -> bool {
  std::env::var("CALCIT_WASI_REQUIRE_LIVE_TOOLS").as_deref() == Ok("1")
}

fn require_wasmtime_cli() -> Option<PathBuf> {
  if let Some(cli) = find_wasmtime_cli() {
    return Some(cli);
  }
  let homebrew = PathBuf::from("/opt/homebrew/bin/wasmtime");
  if homebrew.is_file()
    && let Ok(probe) = Command::new(&homebrew).arg("--version").output()
    && probe.status.success()
  {
    return Some(homebrew);
  }
  if require_live_tools_enabled() {
    panic!("CALCIT_WASI_REQUIRE_LIVE_TOOLS=1 is set, but `wasmtime` CLI was not found");
  }
  None
}

fn require_wasm_tools_cli() -> Option<PathBuf> {
  if let Some(cli) = std::env::var_os("WASM_TOOLS_CLI") {
    let path = PathBuf::from(cli);
    if let Ok(probe) = Command::new(&path).arg("--version").output()
      && probe.status.success()
    {
      return Some(path);
    }
  }
  if let Ok(probe) = Command::new("wasm-tools").arg("--version").output()
    && probe.status.success()
  {
    return Some(PathBuf::from("wasm-tools"));
  }
  if require_live_tools_enabled() {
    panic!("CALCIT_WASI_REQUIRE_LIVE_TOOLS=1 is set, but `wasm-tools` CLI was not found");
  }
  None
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

fn spawn_wasmtime_serve_ephemeral(wasmtime_cli: &Path, wasm_path: &Path, extra_args: &[&str]) -> (ChildGuard, SocketAddr) {
  let mut cmd = Command::new(wasmtime_cli);
  cmd.arg("serve");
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

  let mut guard = ChildGuard(cmd.spawn().expect("spawn wasmtime serve"));
  let stderr = guard.0.stderr.take().expect("piped wasmtime serve stderr");
  let captured = Arc::new(Mutex::new(String::new()));
  let captured_reader = Arc::clone(&captured);
  let (tx, rx) = mpsc::channel::<SocketAddr>();
  thread::spawn(move || {
    let mut reader = BufReader::new(stderr);
    let mut line = String::new();
    let mut sent = false;
    loop {
      line.clear();
      match reader.read_line(&mut line) {
        Ok(0) | Err(_) => break,
        Ok(_) => {
          if !sent {
            if let Ok(mut buf) = captured_reader.lock() {
              buf.push_str(&line);
            }
            if let Some(addr) = parse_serving_addr(&line) {
              let _ = tx.send(addr);
              sent = true;
            }
          }
        }
      }
    }
  });

  let deadline = Instant::now() + Duration::from_secs(10);
  let addr = loop {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
      let _ = guard.0.kill();
      let _ = guard.0.wait();
      let err = captured.lock().map(|s| s.clone()).unwrap_or_default();
      panic!("timed out waiting for `wasmtime serve --addr 127.0.0.1:0` listening address; stderr:\n{err}");
    }
    match rx.recv_timeout(remaining.min(Duration::from_millis(50))) {
      Ok(addr) => break addr,
      Err(mpsc::RecvTimeoutError::Timeout) => {
        if let Some(status) = guard.0.try_wait().expect("poll wasmtime serve") {
          let _ = guard.0.kill();
          let _ = guard.0.wait();
          let err = captured.lock().map(|s| s.clone()).unwrap_or_default();
          panic!("wasmtime serve exited early ({status}) before reporting listening address; stderr:\n{err}");
        }
      }
      Err(mpsc::RecvTimeoutError::Disconnected) => {
        let status = guard.0.try_wait().expect("poll wasmtime serve");
        let _ = guard.0.kill();
        let _ = guard.0.wait();
        let err = captured.lock().map(|s| s.clone()).unwrap_or_default();
        panic!("wasmtime serve closed stderr before reporting listening address ({status:?}); stderr:\n{err}");
      }
    }
  };
  (guard, addr)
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
  // Large payloads (e.g. >4 MiB 413) may receive an early error response and close before all bytes flush.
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

  // Ensure the socket closes and give Wasmtime's pooled HTTP instance worker a brief moment
  // to return the instance to the reuse pool before the next sequential request opens.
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

#[test]
fn http_proxy_component_is_deterministic_and_imports_exact_wasi_0212_interfaces() {
  let check_dir = tempfile::tempdir().expect("check-only directory");
  let checked = calcit(
    &["tests/fixtures/wasi-http-proxy.cirru", "wasi", "--world", "http", "--check-only"],
    check_dir.path(),
  );
  assert!(checked.status.success(), "{}", String::from_utf8_lossy(&checked.stderr));
  assert!(!check_dir.path().join("program.wasm").exists());

  let emit_a = tempfile::tempdir().expect("emit dir A");
  let emit_b = tempfile::tempdir().expect("emit dir B");
  let out_a = calcit(&["tests/fixtures/wasi-http-proxy.cirru", "wasi", "--world", "http"], emit_a.path());
  assert!(out_a.status.success(), "{}", String::from_utf8_lossy(&out_a.stderr));
  let out_b = calcit(&["tests/fixtures/wasi-http-proxy.cirru", "wasi", "--world", "http"], emit_b.path());
  assert!(out_b.status.success(), "{}", String::from_utf8_lossy(&out_b.stderr));

  let wasm_a = fs::read(emit_a.path().join("program.wasm")).expect("read first proxy Component");
  let wasm_b = fs::read(emit_b.path().join("program.wasm")).expect("read second proxy Component");
  assert_eq!(wasm_a, wasm_b, "WASI HTTP proxy Component output must be byte-deterministic");

  let config = Config::new();
  let engine = Engine::new(&config).expect("create Wasmtime engine");
  let component = Component::new(&engine, &wasm_a).expect("valid WASI 0.2.12 HTTP proxy Component");
  let component_type = component.component_type();
  let imports = component_type.imports(&engine).map(|(name, _)| name).collect::<Vec<_>>();
  assert!(imports.contains(&"wasi:io/error@0.2.12"), "imports: {imports:?}");
  assert!(imports.contains(&"wasi:io/streams@0.2.12"), "imports: {imports:?}");
  assert!(imports.contains(&"wasi:http/types@0.2.12"), "imports: {imports:?}");
  assert!(
    !imports.iter().any(|name| name.starts_with("wasi:http/outgoing-handler@")),
    "a handler without outbound requests must omit the outgoing capability: {imports:?}"
  );
  assert!(
    !imports.contains(&"wasi:cli/stdout@0.2.12") && !imports.contains(&"wasi:cli/stderr@0.2.12"),
    "pure proxy fixture without stdio logging must omit CLI stdio imports: {imports:?}"
  );
  let exports = component_type.exports(&engine).map(|(name, _)| name).collect::<Vec<_>>();
  assert_eq!(exports, vec!["wasi:http/incoming-handler@0.2.12"]);
}

#[test]
fn http_proxy_cli_and_validator_reject_invalid_worlds_schemas_and_capabilities() {
  let out = tempfile::tempdir().expect("error check directory");

  let bad_world = calcit(&["tests/fixtures/wasi-http-proxy.cirru", "wasi", "--world", "bogus"], out.path());
  assert!(!bad_world.status.success());
  let bad_world_err = String::from_utf8_lossy(&bad_world.stderr);
  assert!(bad_world_err.contains("E_WASI_COMMAND"), "{bad_world_err}");
  assert!(!out.path().join("program.wasm").exists());

  let native_http = calcit(
    &[
      "tests/fixtures/wasi-http-proxy.cirru",
      "wasi",
      "--world",
      "http",
      "--boundary",
      "native",
    ],
    out.path(),
  );
  assert!(!native_http.status.success());
  let native_http_err = String::from_utf8_lossy(&native_http.stderr);
  assert!(native_http_err.contains("E_WASI_COMMAND"), "{native_http_err}");
  assert!(!out.path().join("program.wasm").exists());

  // --world http --boundary native --check-only on a zero-arg command entry must report E_WASI_COMMAND, not E_WASI_HTTP.
  let native_check_cmd = calcit(
    &[
      "tests/fixtures/wasi-command-03.cirru",
      "wasi",
      "--world",
      "http",
      "--boundary",
      "native",
      "--check-only",
    ],
    out.path(),
  );
  assert!(!native_check_cmd.status.success());
  let native_check_cmd_err = String::from_utf8_lossy(&native_check_cmd.stderr);
  assert!(native_check_cmd_err.contains("E_WASI_COMMAND"), "{native_check_cmd_err}");
  assert!(!native_check_cmd_err.contains("E_WASI_HTTP"), "{native_check_cmd_err}");

  let dir = tempfile::tempdir().expect("temp fixture directory");

  // Entry validation failures (arity, missing schema, wrong param/return schema)
  let copy_entry = |name: &str| {
    let p = dir.path().join(name);
    fs::copy("tests/fixtures/wasi-http-proxy.cirru", &p).expect("copy HTTP proxy fixture");
    p
  };

  // Zero-arg command fixture passes target wrong-arity error
  let zero_arg = copy_entry("zero-arg.cirru");
  edit_def(
    &zero_arg,
    "app.main/handle",
    "quote $ defn handle () (Result :ok (plain-response 200 |ok))",
    "quote $ Fn (-> (Result HttpResponse String))",
  );
  let res = calcit(&[zero_arg.to_str().unwrap(), "wasi", "--world", "http"], out.path());
  assert!(!res.status.success());
  assert!(String::from_utf8_lossy(&res.stderr).contains("E_WASI_HTTP"));
  assert!(!out.path().join("program.wasm").exists());

  // Missing handler schema (strict mode rejects cleared schema before HTTP proxy entry check)
  let no_schema = copy_entry("no-schema.cirru");
  let rm_schema = calcit_raw(&[no_schema.to_str().unwrap(), "edit", "schema", "app.main/handle", "--clear"]);
  assert!(rm_schema.status.success(), "{}", String::from_utf8_lossy(&rm_schema.stderr));
  let res = calcit(
    &[no_schema.to_str().unwrap(), "wasi", "--world", "http", "--check-only"],
    out.path(),
  );
  assert!(!res.status.success());
  let err = String::from_utf8_lossy(&res.stderr);
  assert!(err.contains("E_BROAD_TYPE") || err.contains("E_WASI_HTTP"), "{err}");

  // Wrong parameter type
  let wrong_param = copy_entry("wrong-param.cirru");
  edit_def(
    &wrong_param,
    "app.main/handle",
    "quote $ defn handle (_raw) (Result :ok (plain-response 200 |ok))",
    "quote $ Fn String (-> (Result HttpResponse String))",
  );
  let res = calcit(
    &[wrong_param.to_str().unwrap(), "wasi", "--world", "http", "--check-only"],
    out.path(),
  );
  assert!(!res.status.success());
  let err = String::from_utf8_lossy(&res.stderr);
  assert!(err.contains("E_WASI_HTTP"), "{err}");

  // Wrong return type
  let wrong_ret = copy_entry("wrong-ret.cirru");
  edit_def(
    &wrong_ret,
    "app.main/handle",
    "quote $ defn handle (_req) (plain-response 200 |ok)",
    "quote $ Fn HttpRequest (-> HttpResponse)",
  );
  let res = calcit(
    &[wrong_ret.to_str().unwrap(), "wasi", "--world", "http", "--check-only"],
    out.path(),
  );
  assert!(!res.status.success());
  let err = String::from_utf8_lossy(&res.stderr);
  assert!(err.contains("E_WASI_HTTP"), "{err}");

  // Generic defwasm-export must fail with E_WASI_HTTP
  let with_export = copy_entry("with-export.cirru");
  edit_def(
    &with_export,
    "app.main/extra-export",
    "quote $ defwasm-export extra-export (x) x",
    "quote $ Fn Number (-> Number)",
  );
  let res = calcit(&[with_export.to_str().unwrap(), "wasi", "--world", "http"], out.path());
  assert!(!res.status.success());
  let err = String::from_utf8_lossy(&res.stderr);
  assert!(err.contains("E_WASI_HTTP"), "{err}");
  assert!(!out.path().join("program.wasm").exists());

  // Custom defwasm-import must fail with E_WASM_CAPABILITY
  let with_import = copy_entry("with-import.cirru");
  edit_def(
    &with_import,
    "app.main/custom-imp",
    "quote $ defwasm-import custom-imp (x) |host |hook",
    "quote $ Fn Number (-> Number)",
  );
  let res = calcit(
    &[with_import.to_str().unwrap(), "wasi", "--world", "http", "--check-only"],
    out.path(),
  );
  assert!(!res.status.success());
  let err = String::from_utf8_lossy(&res.stderr);
  assert!(err.contains("E_WASM_CAPABILITY"), "{err}");

  // Reachable command-only capabilities must fail with E_WASI_HTTP
  let cases = [
    (
      "get-args",
      "quote $ defn handle (_req) (let ((_a (get-args))) (Result :ok (plain-response 200 |ok)))",
    ),
    (
      "quit",
      "quote $ defn handle (_req) (do (quit! 1) (Result :ok (plain-response 200 |ok)))",
    ),
    (
      "stdin",
      "quote $ defn handle (_req) (let ((_s (read-stdin-text))) (Result :ok (plain-response 200 |ok)))",
    ),
    (
      "fs-read",
      "quote $ defn handle (_req) (let ((_r (.read-text (fs:path |workspace/a.txt)))) (Result :ok (plain-response 200 |ok)))",
    ),
    (
      "fs-read-bytes",
      "quote $ defn handle (_req) (let ((_r (.read-bytes (fs:path |workspace/a.bin)))) (Result :ok (plain-response 200 |ok)))",
    ),
    (
      "fs-write-bytes",
      "quote $ defn handle (req) (match (:body req) ((:bytes buf) (do (.write-bytes! (fs:path |workspace/a.bin) buf) (Result :ok (plain-response 200 |ok)))) (_ (Result :ok (plain-response 200 |empty))))",
    ),
    (
      "fs-walk",
      "quote $ defn handle (_req) (let ((_r (.walk-dir (fs:path |workspace)))) (Result :ok (plain-response 200 |ok)))",
    ),
    (
      "wait",
      "quote $ defn handle (_req) (let ((_w (wait-ms 1))) (Result :ok (plain-response 200 |ok)))",
    ),
  ];
  for (label, body) in cases {
    let cap_file = copy_entry(&format!("cap-{label}.cirru"));
    edit_def(
      &cap_file,
      "app.main/handle",
      body,
      "quote $ Fn HttpRequest (-> (Result HttpResponse String)) (:features :io)",
    );
    let res = calcit(&[cap_file.to_str().unwrap(), "wasi", "--world", "http"], out.path());
    assert!(!res.status.success(), "{label} must fail on --world http");
    let err = String::from_utf8_lossy(&res.stderr);
    assert!(err.contains("E_WASI_HTTP"), "{label}: {err}");
    assert!(!out.path().join("program.wasm").exists(), "{label} must not write program.wasm");
  }
}

#[test]
fn command_and_http_report_raise_on_stderr_before_trapping() {
  let dir = tempfile::tempdir().expect("trap diagnostic directory");
  let command = dir.path().join("command.cirru");
  fs::copy("tests/fixtures/wasi-command-03-exit-invalid.cirru", &command).unwrap();
  let Some(cli) = find_wasmtime_cli() else { return };
  for (body, expected) in [
    ("quote $ defn main! () (raise |订单 (&+ 40 2))", "Calcit raise 订单 42\n"),
    ("quote $ defn main! () (raise true false)", "Calcit raise true false\n"),
    ("quote $ defn main! () (raise & ([] |spread-error))", "Calcit raise spread-error\n"),
    (
      "quote $ defn main! () (raise (do (eprintln |first) true) (do (eprintln |second) ([] 42)))",
      "first\nsecond\nCalcit raise true <value>\n",
    ),
    (
      "quote $ defn main! () (&list:nth ([] 1) -1) &unit",
      "&list:nth: index out of bounds",
    ),
  ] {
    edit_def(&command, "app.main/main!", body, "quote $ Fn (-> Unit) (:features :io)");
    let built = calcit(&[command.to_str().unwrap(), "wasi"], dir.path());
    assert!(built.status.success(), "{}", String::from_utf8_lossy(&built.stderr));
    let run = Command::new(&cli)
      .args([
        "run",
        "-S",
        "p3",
        "-W",
        "component-model-more-async-builtins=y",
        "-W",
        "component-model-async-stackful=y",
      ])
      .arg(dir.path().join("program.wasm"))
      .output()
      .unwrap();
    assert!(!run.status.success());
    assert!(run.stdout.is_empty());
    let err = String::from_utf8_lossy(&run.stderr);
    if expected.ends_with('\n') {
      assert!(err.starts_with(expected), "{err}");
    } else {
      // An index-only program needs no stdio; Wasmtime reports the named frame.
      assert!(err.contains(expected), "{err}");
    }
    assert!(err.contains("unreachable"), "{err}");
  }

  let proxy = dir.path().join("proxy.cirru");
  fs::copy("tests/fixtures/wasi-http-proxy.cirru", &proxy).unwrap();
  edit_def(
    &proxy,
    "app.main/handle",
    concat!(
      "quote $ defn handle (req)\n",
      "  if (&= (:path req) |/fail) (raise |handler-detail) (Result :ok (plain-response 200 |healthy))",
    ),
    "quote $ Fn HttpRequest (-> (Result HttpResponse String))",
  );
  let built = calcit(&[proxy.to_str().unwrap(), "wasi", "--world", "http"], dir.path());
  assert!(built.status.success(), "{}", String::from_utf8_lossy(&built.stderr));
  let addr = free_loopback_addr();
  let mut guard = ChildGuard(
    Command::new(cli)
      .args(["serve", "--addr", &addr.to_string()])
      .arg(dir.path().join("program.wasm"))
      .stdout(Stdio::piped())
      .stderr(Stdio::piped())
      .spawn()
      .unwrap(),
  );
  let mut stream = connect_with_retry(&mut guard.0, addr);
  stream.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
  stream
    .write_all(b"GET /fail HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
    .unwrap();
  let mut failed_response = Vec::new();
  stream.read_to_end(&mut failed_response).unwrap();
  let failed_response = String::from_utf8_lossy(&failed_response);
  assert!(
    failed_response.is_empty() || failed_response.starts_with("HTTP/1.1 5"),
    "{failed_response}"
  );
  assert!(!failed_response.contains("handler-detail"));
  let reply = send_http(&mut guard.0, addr, "GET", "/ok", &[], b"");
  assert_eq!(reply.status, 200);
  assert_eq!(reply.body, b"healthy");
  let (stdout, stderr) = guard.kill_and_collect_output();
  assert!(stderr.contains("Calcit raise handler-detail"), "{stderr}");
  assert!(!stdout.contains("handler-detail"), "{stdout}");
}

#[test]
fn http_proxy_supports_println_and_eprintln_logging_and_live_wasmtime_serve() {
  let dir = tempfile::tempdir().expect("stdio proxy directory");
  let snapshot = dir.path().join("stdio-proxy.cirru");
  fs::copy("tests/fixtures/wasi-http-proxy.cirru", &snapshot).expect("copy HTTP proxy fixture");
  edit_def(
    &snapshot,
    "app.main/handle",
    concat!(
      "quote $ defn handle (req)\n",
      "  do (println |http-stdout (:path req)) (eprintln |http-stderr (:path req)) (Result :ok (plain-response 200 |logged))",
    ),
    "quote $ Fn HttpRequest (-> (Result HttpResponse String)) (:features :io)",
  );

  let emit_dir = tempfile::tempdir().expect("stdio proxy emit dir");
  let built = calcit(&[snapshot.to_str().unwrap(), "wasi", "--world", "http"], emit_dir.path());
  assert!(built.status.success(), "{}", String::from_utf8_lossy(&built.stderr));

  let wasm_path = emit_dir.path().join("program.wasm");
  let wasm_bytes = fs::read(&wasm_path).expect("read stdio proxy Component");
  let config = Config::new();
  let engine = Engine::new(&config).expect("Wasmtime engine");
  let component = Component::new(&engine, &wasm_bytes).expect("valid WASI HTTP stdio Component");
  let component_type = component.component_type();
  let imports = component_type.imports(&engine).map(|(n, _)| n).collect::<Vec<_>>();
  assert!(imports.contains(&"wasi:cli/stdout@0.2.12"), "imports: {imports:?}");
  assert!(imports.contains(&"wasi:cli/stderr@0.2.12"), "imports: {imports:?}");

  let Some(wasmtime_cli) = find_wasmtime_cli() else {
    return;
  };
  let addr = free_loopback_addr();
  let mut guard = ChildGuard(
    Command::new(&wasmtime_cli)
      .args([
        "serve",
        "--addr",
        &addr.to_string(),
        "--max-instance-reuse-count",
        "8",
        "--idle-instance-timeout",
        "60s",
      ])
      .arg(&wasm_path)
      .stdout(Stdio::piped())
      .stderr(Stdio::piped())
      .spawn()
      .expect("spawn wasmtime serve for stdio proxy"),
  );
  let reply = send_http(&mut guard.0, addr, "GET", "/ping", &[], b"");
  assert_eq!(reply.status, 200);
  assert_eq!(String::from_utf8_lossy(&reply.body), "logged");
  let (stdout, stderr) = guard.kill_and_collect_output();
  assert!(stdout.contains("http-stdout /ping"), "stdout: {stdout:?}");
  assert!(stderr.contains("http-stderr /ping"), "stderr: {stderr:?}");

  // Verify stdio detection recurses into nested Calcit::Fn lambdas (e.g. `each` callback).
  let lambda_snapshot = dir.path().join("stdio-lambda-proxy.cirru");
  fs::copy("tests/fixtures/wasi-http-proxy.cirru", &lambda_snapshot).expect("copy HTTP proxy fixture for lambda stdio");
  edit_def(
    &lambda_snapshot,
    "app.main/handle",
    concat!(
      "quote $ defn handle (req)\n",
      "  do\n",
      "    each ([] (:path req))\n",
      "      fn (p) (do (println |lambda-stdout p) (eprintln |lambda-stderr p))\n",
      "    Result :ok (plain-response 200 |lambda-logged)",
    ),
    "quote $ Fn HttpRequest (-> (Result HttpResponse String)) (:features :io)",
  );
  let lambda_emit_dir = tempfile::tempdir().expect("lambda stdio proxy emit dir");
  let lambda_built = calcit(
    &[lambda_snapshot.to_str().unwrap(), "wasi", "--world", "http"],
    lambda_emit_dir.path(),
  );
  assert!(lambda_built.status.success(), "{}", String::from_utf8_lossy(&lambda_built.stderr));
  let lambda_wasm_path = lambda_emit_dir.path().join("program.wasm");
  let lambda_wasm_bytes = fs::read(&lambda_wasm_path).expect("read lambda stdio Component");
  let lambda_component = Component::new(&engine, &lambda_wasm_bytes).expect("valid WASI HTTP lambda stdio Component");
  let lambda_component_type = lambda_component.component_type();
  let lambda_imports = lambda_component_type.imports(&engine).map(|(n, _)| n).collect::<Vec<_>>();
  assert!(lambda_imports.contains(&"wasi:cli/stdout@0.2.12"), "imports: {lambda_imports:?}");
  assert!(lambda_imports.contains(&"wasi:cli/stderr@0.2.12"), "imports: {lambda_imports:?}");

  let lambda_addr = free_loopback_addr();
  let mut lambda_guard = ChildGuard(
    Command::new(&wasmtime_cli)
      .args([
        "serve",
        "--addr",
        &lambda_addr.to_string(),
        "--max-instance-reuse-count",
        "8",
        "--idle-instance-timeout",
        "60s",
      ])
      .arg(&lambda_wasm_path)
      .stdout(Stdio::piped())
      .stderr(Stdio::piped())
      .spawn()
      .expect("spawn wasmtime serve for lambda stdio proxy"),
  );
  let lambda_reply = send_http(&mut lambda_guard.0, lambda_addr, "GET", "/lambda-ping", &[], b"");
  assert_eq!(lambda_reply.status, 200);
  assert_eq!(String::from_utf8_lossy(&lambda_reply.body), "lambda-logged");
  let (lambda_stdout, lambda_stderr) = lambda_guard.kill_and_collect_output();
  assert!(
    lambda_stdout.contains("lambda-stdout /lambda-ping"),
    "lambda stdout: {lambda_stdout:?}"
  );
  assert!(
    lambda_stderr.contains("lambda-stderr /lambda-ping"),
    "lambda stderr: {lambda_stderr:?}"
  );
}

#[test]
fn http_proxy_serves_routes_binary_errors_and_64_stress_turns_under_8mib_cap() {
  let emit_dir = tempfile::tempdir().expect("proxy emit dir");
  let built = calcit(
    &["tests/fixtures/wasi-http-proxy.cirru", "wasi", "--world", "http"],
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
      .stdout(Stdio::null())
      .stderr(Stdio::piped())
      .spawn()
      .expect("spawn wasmtime serve with 8 MiB memory limit"),
  );

  // 1. /health -> persistent *hits = 1
  let r1 = send_http(&mut guard.0, addr, "GET", "/health", &[], b"");
  assert_eq!(r1.status, 200);
  assert_eq!(String::from_utf8_lossy(&r1.body), "ok:1");

  // 2. /headers -> echoes header in both x-echo response header and body
  let r2 = send_http(&mut guard.0, addr, "GET", "/headers", &[("x-test", b"hello-header")], b"");
  assert_eq!(r2.status, 200);
  assert_eq!(String::from_utf8_lossy(&r2.body), "hello-header");
  assert!(
    r2.headers.iter().any(|(k, v)| k == "x-echo" && v == "hello-header"),
    "headers: {:?}",
    r2.headers
  );

  // 2b. Non-UTF-8 HTTP header value -> 400
  let mut bad_hdr_req = Vec::new();
  write!(
    bad_hdr_req,
    "GET /headers HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nx-test: "
  )
  .unwrap();
  bad_hdr_req.extend_from_slice(&[0xff, 0xfe]);
  bad_hdr_req.extend_from_slice(b"\r\n\r\n");
  let r_bad_hdr = send_raw_http(&mut guard.0, addr, &bad_hdr_req);
  assert_eq!(r_bad_hdr.status, 400);

  // 3. /json -> JSON decode + encode + persistent *hits = 2
  let r3 = send_http(
    &mut guard.0,
    addr,
    "POST",
    "/json",
    &[("content-type", b"application/json")],
    br#"{"name":"calcit","count":7}"#,
  );
  assert_eq!(r3.status, 200);
  let json_reply: Value = serde_json::from_slice(&r3.body).expect("JSON response payload");
  assert_eq!(json_reply["ok"], Value::Bool(true));
  assert_eq!(json_reply["greeting"], Value::String("hi-calcit#7".into()));
  assert_eq!(json_reply["hits"], serde_json::json!(2));

  // 4. /edn -> Cirru EDN decode + format + persistent *hits = 3
  let r4 = send_http(
    &mut guard.0,
    addr,
    "POST",
    "/edn",
    &[("content-type", b"application/edn")],
    b"%{} 'Payload (:name |edn) (:count 9)",
  );
  assert_eq!(r4.status, 200);
  let edn_body = String::from_utf8_lossy(&r4.body);
  assert!(edn_body.contains(":greeting |hi-edn#9"), "{edn_body:?}");
  assert!(edn_body.contains(":hits 3"), "{edn_body:?}");

  // 5. /echo-bytes -> 12 KiB non-UTF-8 binary payload byte-exact roundtrip (uses HttpBody :bytes Buffer)
  let binary_payload: Vec<u8> = (0..12288usize).map(|i| ((i * 37 + 0x80) & 0xff) as u8).collect();
  assert!(std::str::from_utf8(&binary_payload).is_err());
  let r5 = send_http(
    &mut guard.0,
    addr,
    "POST",
    "/echo-bytes",
    &[("content-type", b"application/octet-stream")],
    &binary_payload,
  );
  assert_eq!(r5.status, 200);
  assert_eq!(r5.body, binary_payload, "binary payload must round-trip without UTF-8 loss");

  // 6. /fail -> Result :err mapped to HTTP 500 with error text
  let r6 = send_http(&mut guard.0, addr, "GET", "/fail", &[], b"");
  assert_eq!(r6.status, 500);
  assert_eq!(String::from_utf8_lossy(&r6.body), "boom-from-handler");

  // 7. /missing -> HTTP 404
  let r7 = send_http(&mut guard.0, addr, "GET", "/missing", &[], b"");
  assert_eq!(r7.status, 404);
  assert_eq!(String::from_utf8_lossy(&r7.body), "not-found");

  // 8a. Exact 4 MiB POST body -> HTTP 200 byte-exact round-trip within 8 MiB hard memory cap
  let max_accepted: Vec<u8> = (0..(4 * 1024 * 1024usize))
    .map(|i| ((i.wrapping_mul(73) ^ 0xa5) & 0xff) as u8)
    .collect();
  assert!(std::str::from_utf8(&max_accepted).is_err());
  let r8_exact = send_http(
    &mut guard.0,
    addr,
    "POST",
    "/echo-bytes",
    &[("content-type", b"application/octet-stream")],
    &max_accepted,
  );
  assert_eq!(
    r8_exact.status,
    200,
    "exact 4 MiB body failed: {:?}",
    String::from_utf8_lossy(&r8_exact.body)
  );
  assert_eq!(r8_exact.body.len(), max_accepted.len());
  assert_eq!(r8_exact.body, max_accepted, "exact 4 MiB binary payload must round-trip losslessly");

  // 8b. >4 MiB POST body -> HTTP 413 Request Entity Too Large before handler crash/OOM
  let oversized = vec![b'x'; 4 * 1024 * 1024 + 512];
  let r8 = send_http(
    &mut guard.0,
    addr,
    "POST",
    "/echo-bytes",
    &[("content-type", b"application/octet-stream")],
    &oversized,
  );
  assert_eq!(r8.status, 413, "body: {:?}", String::from_utf8_lossy(&r8.body));
  assert!(
    String::from_utf8_lossy(&r8.body).contains("4 MiB"),
    "413 body: {:?}",
    String::from_utf8_lossy(&r8.body)
  );

  // 9. 64 sequential /alloc-stress turns (>256 KiB each, ~17 MiB cumulative) under 8 MiB hard cap
  //    must reset Scratch Arena per turn while retaining monotonically increasing persistent *hits.
  let mut expected_hits = 4u64;
  for step in 0..64 {
    let stress = send_http(&mut guard.0, addr, "GET", "/alloc-stress", &[], b"");
    assert_eq!(
      stress.status,
      200,
      "stress step {step} failed: {}",
      String::from_utf8_lossy(&stress.body)
    );
    let text = String::from_utf8_lossy(&stress.body);
    let prefix = format!("stress:{expected_hits}:");
    assert!(text.starts_with(&prefix), "step {step} expected {prefix}*, got {text:?}");
    expected_hits += 1;
  }

  // Final health check confirms instance reuse remained alive across all 64 stress turns.
  let final_health = send_http(&mut guard.0, addr, "GET", "/health", &[], b"");
  assert_eq!(final_health.status, 200);
  assert_eq!(String::from_utf8_lossy(&final_health.body), format!("ok:{expected_hits}"));
}

#[test]
fn http_proxy_rejects_interim_status_and_mismatched_content_length() {
  let Some(wasmtime_cli) = find_wasmtime_cli() else {
    return;
  };
  let dir = tempfile::tempdir().expect("http validation directory");
  let snapshot = dir.path().join("validation-proxy.cirru");
  fs::copy("tests/fixtures/wasi-http-proxy.cirru", &snapshot).expect("copy HTTP proxy fixture");
  edit_def(
    &snapshot,
    "app.main/handle",
    concat!(
      "quote $ defn handle (req)\n",
      "  let ((method (method-name (:method req))) (path (:path req)))\n",
      "    cond\n",
      "      (= path |/interim)\n",
      "        Result :ok $ HttpResponse :status 103 :headers ([]) :body (HttpBody :empty)\n",
      "      (= path |/bad-cl-len)\n",
      "        Result :ok $ HttpResponse :status 200 :headers ([] (HttpHeader :name |Content-Length :value |10)) :body (HttpBody :text |hello)\n",
      "      (= path |/bad-cl-parse)\n",
      "        Result :ok $ HttpResponse :status 200 :headers ([] (HttpHeader :name |content-length :value |abc)) :body (HttpBody :text |hello)\n",
      "      (= path |/good-cl)\n",
      "        Result :ok $ HttpResponse :status 200 :headers ([] (HttpHeader :name |Content-Length :value |5)) :body (HttpBody :text |hello)\n",
      "      (and (= method |HEAD) (= path |/head-cl))\n",
      "        Result :ok $ HttpResponse :status 200 :headers ([] (HttpHeader :name |content-length :value |12)) :body (HttpBody :empty)\n",
      "      true\n",
      "        Result :ok $ plain-response 404 |not-found",
    ),
    "quote $ Fn HttpRequest (-> (Result HttpResponse String))",
  );

  let emit_dir = tempfile::tempdir().expect("validation proxy emit dir");
  let built = calcit(&[snapshot.to_str().unwrap(), "wasi", "--world", "http"], emit_dir.path());
  assert!(built.status.success(), "{}", String::from_utf8_lossy(&built.stderr));
  let wasm_path = emit_dir.path().join("program.wasm");

  let addr = free_loopback_addr();
  let mut guard = ChildGuard(
    Command::new(wasmtime_cli)
      .args([
        "serve",
        "--addr",
        &addr.to_string(),
        "--max-instance-reuse-count",
        "32",
        "--idle-instance-timeout",
        "60s",
      ])
      .arg(&wasm_path)
      .stdout(Stdio::null())
      .stderr(Stdio::piped())
      .spawn()
      .expect("spawn wasmtime serve for validation proxy"),
  );

  let r_interim = send_http(&mut guard.0, addr, "GET", "/interim", &[], b"");
  assert_eq!(r_interim.status, 500);
  assert_eq!(String::from_utf8_lossy(&r_interim.body), "handler failed");

  let r_bad_len = send_http(&mut guard.0, addr, "GET", "/bad-cl-len", &[], b"");
  assert_eq!(r_bad_len.status, 500);
  assert_eq!(String::from_utf8_lossy(&r_bad_len.body), "handler failed");

  let r_bad_parse = send_http(&mut guard.0, addr, "GET", "/bad-cl-parse", &[], b"");
  assert_eq!(r_bad_parse.status, 500);
  assert_eq!(String::from_utf8_lossy(&r_bad_parse.body), "handler failed");

  let r_good_cl = send_http(&mut guard.0, addr, "GET", "/good-cl", &[], b"");
  assert_eq!(r_good_cl.status, 200);
  assert_eq!(String::from_utf8_lossy(&r_good_cl.body), "hello");

  let r_head_cl = send_http(&mut guard.0, addr, "HEAD", "/head-cl", &[], b"");
  assert_eq!(r_head_cl.status, 200);
  assert!(r_head_cl.body.is_empty());
  assert!(
    r_head_cl.headers.iter().any(|(k, v)| k == "content-length" && v == "12"),
    "HEAD headers: {:?}",
    r_head_cl.headers
  );
}

#[test]
fn http_proxy_supports_clocks_and_secure_random_with_selective_imports_and_wasmtime_serve() {
  let engine = Engine::new(&Config::new()).expect("Wasmtime engine");

  // 1. Pure HTTP proxy fixture without clocks/random must omit those imports.
  let pure_dir = tempfile::tempdir().expect("pure HTTP proxy emit dir");
  let pure_built = calcit(
    &["tests/fixtures/wasi-http-proxy.cirru", "wasi", "--world", "http"],
    pure_dir.path(),
  );
  assert!(pure_built.status.success(), "{}", String::from_utf8_lossy(&pure_built.stderr));
  let pure_bytes = fs::read(pure_dir.path().join("program.wasm")).expect("read pure proxy Component");
  let pure_component = Component::new(&engine, &pure_bytes).expect("valid pure proxy Component");
  let pure_type = pure_component.component_type();
  let pure_imports = pure_type.imports(&engine).map(|(n, _)| n).collect::<Vec<_>>();
  assert!(
    !pure_imports
      .iter()
      .any(|name| name.starts_with("wasi:clocks/") || name.starts_with("wasi:random/")),
    "pure proxy must omit clocks and random imports: {pure_imports:?}"
  );

  // 2. Single-clock pruning: using only unix-time-ms keeps wall-clock and prunes monotonic-clock and random.
  let dir = tempfile::tempdir().expect("clocks/random proxy directory");
  let wall_only = dir.path().join("wall-only.cirru");
  fs::copy("tests/fixtures/wasi-http-proxy.cirru", &wall_only).expect("copy fixture for wall-only");
  edit_def(
    &wall_only,
    "app.main/handle",
    "quote $ defn handle (_req) (Result :ok (plain-response 200 (str (unix-time-ms))))",
    "quote $ Fn HttpRequest (-> (Result HttpResponse String)) (:features :io)",
  );
  let wall_emit = tempfile::tempdir().expect("wall-only emit dir");
  let wall_built = calcit(&[wall_only.to_str().unwrap(), "wasi", "--world", "http"], wall_emit.path());
  assert!(wall_built.status.success(), "{}", String::from_utf8_lossy(&wall_built.stderr));
  let wall_bytes = fs::read(wall_emit.path().join("program.wasm")).expect("read wall-only Component");
  let wall_component = Component::new(&engine, &wall_bytes).expect("valid wall-only Component");
  let wall_type = wall_component.component_type();
  let wall_imports = wall_type.imports(&engine).map(|(n, _)| n).collect::<Vec<_>>();
  assert!(wall_imports.contains(&"wasi:clocks/wall-clock@0.2.12"), "imports: {wall_imports:?}");
  assert!(
    !wall_imports.contains(&"wasi:clocks/monotonic-clock@0.2.12") && !wall_imports.contains(&"wasi:random/random@0.2.12"),
    "unused monotonic clock and random imports must be pruned: {wall_imports:?}"
  );

  // 3. Full clocks + secure-random-bytes handler verified under real `wasmtime serve`.
  let snapshot = dir.path().join("clocks-random-proxy.cirru");
  fs::copy("tests/fixtures/wasi-http-proxy.cirru", &snapshot).expect("copy fixture for clocks/random");
  edit_def(
    &snapshot,
    "app.main/handle",
    concat!(
      "quote $ defn handle (req)\n",
      "  let\n",
      "      path $ :path req\n",
      "    cond\n",
      "      (= path |/clocks)\n",
      "        let\n",
      "            wall $ unix-time-ms\n",
      "            t1 $ monotonic-time-ms\n",
      "            t2 $ monotonic-time-ms\n",
      "          Result :ok $ plain-response 200 (str wall |, (>= t2 t1))\n",
      "      (= path |/random)\n",
      "        match (secure-random-bytes 16)\n",
      "          (:ok buf) (Result :ok (HttpResponse :status 200 :headers ([] (HttpHeader :name |content-type :value |application/octet-stream)) :body (HttpBody :bytes buf)))\n",
      "          (:err reason) (Result :ok (plain-response 500 reason))\n",
      "      (= path |/random-err)\n",
      "        match (secure-random-bytes -1)\n",
      "          (:ok _buf) (Result :ok (plain-response 500 |unexpected-ok))\n",
      "          (:err _reason) (Result :ok (plain-response 400 |invalid-size))\n",
      "      true\n",
      "        Result :ok $ plain-response 404 |not-found",
    ),
    "quote $ Fn HttpRequest (-> (Result HttpResponse String)) (:features :io)",
  );

  let emit_dir = tempfile::tempdir().expect("clocks/random emit dir");
  let built = calcit(&[snapshot.to_str().unwrap(), "wasi", "--world", "http"], emit_dir.path());
  assert!(built.status.success(), "{}", String::from_utf8_lossy(&built.stderr));
  let wasm_path = emit_dir.path().join("program.wasm");
  let wasm_bytes = fs::read(&wasm_path).expect("read clocks/random Component");
  let component = Component::new(&engine, &wasm_bytes).expect("valid WASI HTTP clocks/random Component");
  let component_type = component.component_type();
  let imports = component_type.imports(&engine).map(|(n, _)| n).collect::<Vec<_>>();
  assert!(imports.contains(&"wasi:clocks/wall-clock@0.2.12"), "imports: {imports:?}");
  assert!(imports.contains(&"wasi:clocks/monotonic-clock@0.2.12"), "imports: {imports:?}");
  assert!(imports.contains(&"wasi:random/random@0.2.12"), "imports: {imports:?}");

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
        "16",
        "--idle-instance-timeout",
        "60s",
      ])
      .arg(&wasm_path)
      .stdout(Stdio::null())
      .stderr(Stdio::piped())
      .spawn()
      .expect("spawn wasmtime serve for clocks/random proxy"),
  );

  let r_clocks = send_http(&mut guard.0, addr, "GET", "/clocks", &[], b"");
  assert_eq!(r_clocks.status, 200);
  let clocks_text = String::from_utf8_lossy(&r_clocks.body);
  let (wall_str, mono_ok) = clocks_text
    .split_once(',')
    .unwrap_or_else(|| panic!("expected '<unix-ms>,<mono-ok>', got {clocks_text:?}"));
  let wall_ms: f64 = wall_str
    .parse()
    .unwrap_or_else(|e| panic!("invalid unix-time-ms {wall_str:?}: {e}"));
  assert!(wall_ms > 1_700_000_000_000.0, "expected modern Unix ms timestamp, got {wall_ms}");
  assert_eq!(mono_ok, "true", "expected monotonic-time-ms t2 >= t1, got {clocks_text:?}");

  let r_rand_1 = send_http(&mut guard.0, addr, "GET", "/random", &[], b"");
  assert_eq!(r_rand_1.status, 200);
  assert_eq!(r_rand_1.body.len(), 16, "expected 16 secure random bytes");
  let r_rand_2 = send_http(&mut guard.0, addr, "GET", "/random", &[], b"");
  assert_eq!(r_rand_2.status, 200);
  assert_eq!(r_rand_2.body.len(), 16, "expected 16 secure random bytes on second call");
  assert_ne!(r_rand_1.body, r_rand_2.body, "two 16-byte CSPRNG draws should differ");

  let r_rand_err = send_http(&mut guard.0, addr, "GET", "/random-err", &[], b"");
  assert_eq!(r_rand_err.status, 400);
  assert_eq!(String::from_utf8_lossy(&r_rand_err.body), "invalid-size");
}

#[test]
fn http_proxy_supports_software_math_without_host_imports() {
  let dir = tempfile::tempdir().expect("http software math directory");
  let snapshot = dir.path().join("http-math.cirru");
  fs::copy("tests/fixtures/wasi-http-proxy.cirru", &snapshot).expect("copy HTTP proxy fixture");
  edit_def(
    &snapshot,
    "app.main/handle",
    concat!(
      "quote $ defn handle (_req)\n",
      "  let\n",
      "      pi 3.141592653589793\n",
      "      half-pi 1.5707963267948966\n",
      "      nan-val $ / 0 0\n",
      "      inf-val $ / 1 0\n",
      "      ok $ and (= (sin 0) 0) (< (abs (- (sin half-pi) 1)) 1e-12) (< (abs (- (cos pi) -1)) 1e-12) (= (pow 2 10) 1024) (= (pow 1 nan-val) 1) (= (pow -1 inf-val) 1) (= (pow 0 0) 1) (< (abs (- (sin 1000000) -0.34999350217129294)) 1e-12)\n",
      "    if ok\n",
      "      Result :ok $ plain-response 200 |math-ok\n",
      "      Result :ok $ plain-response 500 |math-mismatch",
    ),
    "quote $ Fn HttpRequest (-> (Result HttpResponse String))",
  );

  let emit_dir = tempfile::tempdir().expect("http math emit dir");
  let built = calcit(&[snapshot.to_str().unwrap(), "wasi", "--world", "http"], emit_dir.path());
  assert!(built.status.success(), "{}", String::from_utf8_lossy(&built.stderr));
  let wasm_path = emit_dir.path().join("program.wasm");
  let wasm_bytes = fs::read(&wasm_path).expect("read HTTP math Component");

  let engine = Engine::new(&Config::new()).expect("Wasmtime engine");
  let component = Component::new(&engine, &wasm_bytes).expect("valid HTTP math Component");
  let component_type = component.component_type();
  let imports = component_type.imports(&engine).map(|(n, _)| n).collect::<Vec<_>>();
  assert!(
    !imports.iter().any(|name| name.starts_with("math")),
    "HTTP proxy Component must not import math/*: {imports:?}"
  );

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
        "4",
        "--idle-instance-timeout",
        "60s",
      ])
      .arg(&wasm_path)
      .stdout(Stdio::null())
      .stderr(Stdio::piped())
      .spawn()
      .expect("spawn wasmtime serve for math proxy"),
  );
  let reply = send_http(&mut guard.0, addr, "GET", "/math", &[], b"");
  assert_eq!(reply.status, 200);
  assert_eq!(String::from_utf8_lossy(&reply.body), "math-ok");
}

#[test]
fn http_proxy_supports_get_env_with_minimal_imports_and_live_wasmtime_serve() {
  let engine = Engine::new(&Config::new()).expect("Wasmtime engine");
  let wasm_tools = require_wasm_tools_cli();
  let inspect_wit = |wasm_path: &Path| -> Option<String> {
    let cli = wasm_tools.as_ref()?;
    let out = Command::new(cli)
      .args(["component", "wit"])
      .arg(wasm_path)
      .output()
      .expect("run wasm-tools component wit");
    assert!(
      out.status.success(),
      "wasm-tools component wit failed: {}",
      String::from_utf8_lossy(&out.stderr)
    );
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
  };

  // 1. Plain HTTP without get-env must omit wasi:cli/environment@0.2.12 and unused DB/upstream imports.
  let plain_no_env_dir = tempfile::tempdir().expect("plain no-env dir");
  let built_plain_no_env = calcit(
    &["tests/fixtures/wasi-http-proxy.cirru", "wasi", "--world", "http"],
    plain_no_env_dir.path(),
  );
  assert!(
    built_plain_no_env.status.success(),
    "{}",
    String::from_utf8_lossy(&built_plain_no_env.stderr)
  );
  let plain_no_env_wasm = plain_no_env_dir.path().join("program.wasm");
  let plain_no_env_bytes = fs::read(&plain_no_env_wasm).expect("read plain-no-env wasm");
  let plain_no_env_comp = Component::new(&engine, &plain_no_env_bytes).expect("valid plain-no-env Component");
  let plain_no_env_type = plain_no_env_comp.component_type();
  let plain_no_env_imports = plain_no_env_type.imports(&engine).map(|(n, _)| n).collect::<Vec<_>>();
  assert!(
    !plain_no_env_imports
      .iter()
      .any(|n| n.starts_with("wasi:cli/environment@") || n.starts_with("calcit:db/") || n.starts_with("wasi:http/outgoing-handler@")),
    "plain-no-env leaked imports: {plain_no_env_imports:?}"
  );
  if let Some(wit) = inspect_wit(&plain_no_env_wasm) {
    assert!(!wit.contains("wasi:cli/environment@"), "wit leaked env: {wit}");
    assert!(!wit.contains("calcit:db/"), "wit leaked db: {wit}");
    assert!(!wit.contains("wasi:http/outgoing-handler@"), "wit leaked outgoing: {wit}");
  }

  // 2. Plain HTTP with get-env imports wasi:cli/environment@0.2.12 without leaking DB or outgoing-handler.
  let work_dir = tempfile::tempdir().expect("get-env fixture dir");
  let plain_env_src = work_dir.path().join("plain-env.cirru");
  fs::copy("tests/fixtures/wasi-http-proxy.cirru", &plain_env_src).expect("copy proxy fixture");
  edit_def(
    &plain_env_src,
    "app.main/handle",
    concat!(
      "quote $ defn handle (req)\n",
      "  let\n",
      "      fmt $ fn (opt)\n",
      "        fn-type $ Fn (Option String) (-> String)\n",
      "        match opt\n",
      "          (:some v) (str |some: v)\n",
      "          (:none) |none\n",
      "    match (:path req)\n",
      "      |/mode (Result :ok (plain-response 200 (fmt (get-env |APP_MODE))))\n",
      "      |/empty (Result :ok (plain-response 200 (fmt (get-env |EMPTY_VAR))))\n",
      "      |/utf8 (Result :ok (plain-response 200 (fmt (get-env |UTF8_VAL))))\n",
      "      |/missing (Result :ok (plain-response 200 (fmt (get-env |__CALCIT_HTTP_MISSING_ENV_3193__))))\n",
      "      _ (Result :ok (plain-response 404 |not-found))",
    ),
    "quote $ Fn HttpRequest (-> (Result HttpResponse String)) (:features :io)",
  );

  let plain_env_dir = tempfile::tempdir().expect("plain+env emit dir");
  let built_plain_env = calcit(&[plain_env_src.to_str().unwrap(), "wasi", "--world", "http"], plain_env_dir.path());
  assert!(
    built_plain_env.status.success(),
    "{}",
    String::from_utf8_lossy(&built_plain_env.stderr)
  );
  let plain_env_wasm = plain_env_dir.path().join("program.wasm");
  let plain_env_bytes = fs::read(&plain_env_wasm).expect("read plain+env wasm");
  let plain_env_comp = Component::new(&engine, &plain_env_bytes).expect("valid plain+env Component");
  let plain_env_type = plain_env_comp.component_type();
  let plain_env_imports = plain_env_type.imports(&engine).map(|(n, _)| n).collect::<Vec<_>>();
  assert!(
    plain_env_imports.contains(&"wasi:cli/environment@0.2.12"),
    "plain+env missing env import: {plain_env_imports:?}"
  );
  assert!(
    !plain_env_imports.iter().any(|n| {
      n.starts_with("calcit:db/") || n.starts_with("calcit:http/upstream") || n.starts_with("wasi:http/outgoing-handler@")
    }),
    "plain+env leaked unused db/upstream/outgoing imports: {plain_env_imports:?}"
  );
  if let Some(wit) = inspect_wit(&plain_env_wasm) {
    assert!(wit.contains("import wasi:cli/environment@0.2.12;"), "wit missing env: {wit}");
    assert!(!wit.contains("calcit:db/"), "wit leaked db: {wit}");
    assert!(!wit.contains("calcit:http/upstream"), "wit leaked upstream: {wit}");
    assert!(!wit.contains("wasi:http/outgoing-handler@"), "wit leaked outgoing: {wit}");
  }

  // 3. --emit-core + get-env emits core module importing wasi:cli/environment@0.2.12 get-environment.
  let core_env_dir = tempfile::tempdir().expect("core+env emit dir");
  let built_core_env = calcit(
    &[plain_env_src.to_str().unwrap(), "wasi", "--world", "http", "--emit-core"],
    core_env_dir.path(),
  );
  assert!(
    built_core_env.status.success(),
    "{}",
    String::from_utf8_lossy(&built_core_env.stderr)
  );
  if let Some(cli) = wasm_tools.as_ref() {
    let printed = Command::new(cli)
      .arg("print")
      .arg(core_env_dir.path().join("program.wasm"))
      .output()
      .expect("run wasm-tools print");
    assert!(printed.status.success(), "{}", String::from_utf8_lossy(&printed.stderr));
    let wat = String::from_utf8_lossy(&printed.stdout);
    assert!(
      wat.contains("\"wasi:cli/environment@0.2.12\" \"get-environment\""),
      "core module missing wasi:cli/environment@0.2.12 get-environment import"
    );
  }

  // 4. DB + get-env imports wasi:cli/environment@0.2.12 + calcit:db/* without leaking outgoing-handler.
  let db_env_src = work_dir.path().join("db-env.cirru");
  fs::copy("tests/fixtures/wasi-http-db.cirru", &db_env_src).expect("copy db fixture");
  edit_def(
    &db_env_src,
    "app.main/handle",
    concat!(
      "quote $ defn handle (req)\n",
      "  let\n",
      "      mode $ .unwrap-or (get-env |APP_MODE) |default\n",
      "    if (= (:path req) |/items)\n",
      "      match (query-as \"|SELECT id, name FROM items ORDER BY id\" ([]) app.main/ItemRow)\n",
      "        (:err e) (Result :ok (db-error-response e))\n",
      "        (:ok rows) (Result :ok (plain-response 200 (str mode |: (count rows))))\n",
      "      Result :ok $ plain-response 404 |not-found",
    ),
    "quote $ Fn HttpRequest (-> (Result HttpResponse String)) (:features :io :state) (:open :decode)",
  );
  let db_env_dir = tempfile::tempdir().expect("db+env emit dir");
  let built_db_env = calcit(&[db_env_src.to_str().unwrap(), "wasi", "--world", "http"], db_env_dir.path());
  assert!(built_db_env.status.success(), "{}", String::from_utf8_lossy(&built_db_env.stderr));
  let db_env_wasm = db_env_dir.path().join("program.wasm");
  let db_env_bytes = fs::read(&db_env_wasm).expect("read db+env wasm");
  let db_env_comp = Component::new(&engine, &db_env_bytes).expect("valid db+env Component");
  let db_env_type = db_env_comp.component_type();
  let db_env_imports = db_env_type.imports(&engine).map(|(n, _)| n).collect::<Vec<_>>();
  assert!(
    db_env_imports.contains(&"wasi:cli/environment@0.2.12") && db_env_imports.contains(&"calcit:db/sql@0.1.0"),
    "db+env missing expected imports: {db_env_imports:?}"
  );
  assert!(
    !db_env_imports
      .iter()
      .any(|n| n.starts_with("calcit:http/upstream") || n.starts_with("wasi:http/outgoing-handler@")),
    "db+env leaked upstream/outgoing imports: {db_env_imports:?}"
  );
  if let Some(wit) = inspect_wit(&db_env_wasm) {
    assert!(wit.contains("import wasi:cli/environment@0.2.12;"), "wit missing env: {wit}");
    assert!(wit.contains("import calcit:db/sql@0.1.0;"), "wit missing db sql: {wit}");
    assert!(!wit.contains("wasi:http/outgoing-handler@"), "wit leaked outgoing: {wit}");
  }

  // 5. Upstream + get-env imports wasi:cli/environment@0.2.12 + outgoing-handler without leaking calcit:db/*.
  let upstream_env_src = work_dir.path().join("upstream-env.cirru");
  fs::copy("wasm-runtime/http-outgoing/examples/calcit/calcit.cirru", &upstream_env_src).expect("copy upstream fixture");
  edit_def(
    &upstream_env_src,
    "stream-probe.main/handle",
    concat!(
      "quote $ defn handle (req)\n",
      "  match (:path req)\n",
      "    |/env (Result :ok (HttpResponse :status 200 :headers ([]) :body (HttpBody :text (.unwrap-or (get-env |APP_MODE) |missing))))\n",
      "    _\n",
      "      let\n",
      "          limit $ match (number->uint32 100)\n",
      "            (:ok n) n\n",
      "            (:err e) (raise e)\n",
      "        match (forward false (:path req) (&buffer) limit limit)\n",
      "          (:ok b) (Result :ok (HttpResponse :status 200 :headers ([]) :body (HttpBody :bytes b)))\n",
      "          (:err msg) (Result :ok (HttpResponse :status 502 :headers ([]) :body (HttpBody :text msg)))",
    ),
    "quote $ Fn HttpRequest (-> (Result HttpResponse String)) (:features :io)",
  );
  let health_schema_res = calcit_raw(&[
    upstream_env_src.to_str().unwrap(),
    "edit",
    "schema",
    "stream-probe.main/health",
    "--input-format",
    "cirru",
    "--code",
    "quote $ Fn HttpRequest (-> (Result HttpResponse String)) (:features :io)",
  ]);
  assert!(
    health_schema_res.status.success(),
    "{}",
    String::from_utf8_lossy(&health_schema_res.stderr)
  );
  let upstream_env_dir = tempfile::tempdir().expect("upstream+env emit dir");
  let built_upstream_env = calcit(
    &[upstream_env_src.to_str().unwrap(), "--entry", "http", "wasi", "--world", "http"],
    upstream_env_dir.path(),
  );
  assert!(
    built_upstream_env.status.success(),
    "{}",
    String::from_utf8_lossy(&built_upstream_env.stderr)
  );
  let upstream_env_wasm = upstream_env_dir.path().join("program.wasm");
  let upstream_env_bytes = fs::read(&upstream_env_wasm).expect("read upstream+env wasm");
  let upstream_env_comp = Component::new(&engine, &upstream_env_bytes).expect("valid upstream+env Component");
  let upstream_env_type = upstream_env_comp.component_type();
  let upstream_env_imports = upstream_env_type.imports(&engine).map(|(n, _)| n).collect::<Vec<_>>();
  assert!(
    upstream_env_imports.contains(&"wasi:cli/environment@0.2.12")
      && upstream_env_imports.iter().any(|n| n.starts_with("wasi:http/outgoing-handler@")),
    "upstream+env missing expected imports: {upstream_env_imports:?}"
  );
  assert!(
    !upstream_env_imports
      .iter()
      .any(|n| n.starts_with("calcit:db/") || n.starts_with("calcit:http/upstream")),
    "upstream+env leaked db/upstream imports: {upstream_env_imports:?}"
  );
  if let Some(wit) = inspect_wit(&upstream_env_wasm) {
    assert!(wit.contains("import wasi:cli/environment@0.2.12;"), "wit missing env: {wit}");
    assert!(
      wit.contains("import wasi:http/outgoing-handler@0.2.12;"),
      "wit missing outgoing: {wit}"
    );
    assert!(!wit.contains("calcit:db/"), "wit leaked db: {wit}");
    assert!(!wit.contains("calcit:http/upstream"), "wit leaked upstream: {wit}");
  }

  // 6. Live `wasmtime serve` E2E: present, empty, UTF-8, missing, plus 24+ turn reuse under 8 MiB cap.
  let Some(wasmtime_cli) = require_wasmtime_cli() else {
    return;
  };
  let (mut guard, addr) = spawn_wasmtime_serve_ephemeral(
    &wasmtime_cli,
    &plain_env_wasm,
    &["-Scli=y", "--env", "APP_MODE=prod", "--env", "EMPTY_VAR=", "--env", "UTF8_VAL=你好"],
  );

  let cases = [
    ("/mode", "some:prod"),
    ("/empty", "some:"),
    ("/utf8", "some:你好"),
    ("/missing", "none"),
  ];
  for (path, expected) in cases {
    let reply = send_http(&mut guard.0, addr, "GET", path, &[], b"");
    assert_eq!(reply.status, 200, "{path}");
    assert_eq!(String::from_utf8_lossy(&reply.body), expected, "{path}");
  }
  for turn in 0..24 {
    let (path, expected) = cases[turn % cases.len()];
    let reply = send_http(&mut guard.0, addr, "GET", path, &[], b"");
    assert_eq!(reply.status, 200, "reuse turn {turn} ({path})");
    assert_eq!(String::from_utf8_lossy(&reply.body), expected, "reuse turn {turn} ({path})");
  }
}

#[test]
fn wasi_http_build_suppresses_unreachable_trap_warnings_unless_verbose() {
  let tmp = tempfile::tempdir().expect("create tempdir");
  let quiet_out = tmp.path().join("quiet");

  let quiet = calcit(&["examples/wasi-http-ssr/calcit.cirru", "wasi", "--world", "http"], &quiet_out);
  let quiet_stderr = String::from_utf8_lossy(&quiet.stderr);
  assert!(quiet.status.success(), "default wasi http build failed:\n{quiet_stderr}");
  assert!(
    !quiet_stderr.contains("trapping unsupported dependency"),
    "default build must not print unreachable trap stub warnings:\n{quiet_stderr}"
  );
  assert!(
    !quiet_stderr.contains("omitting unsupported dependency"),
    "default build must not print unreachable omitted dependency warnings:\n{quiet_stderr}"
  );
}

#[test]
fn wasi_http_output_flag_writes_single_file_and_rejects_conflicts() {
  let tmp = tempfile::tempdir().expect("create tempdir");
  let output_file = tmp.path().join("build/nested/web_api.wasm");

  let build = Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("NO_COLOR", "1")
    .args(["examples/wasi-http-ssr/calcit.cirru", "wasi", "--world", "http", "--output"])
    .arg(&output_file)
    .output()
    .expect("run calcit wasi --output");
  assert!(
    build.status.success(),
    "wasi --output build failed:\nstdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&build.stdout),
    String::from_utf8_lossy(&build.stderr)
  );
  assert!(output_file.is_file(), "expected compiled component at {}", output_file.display());
  let wasm_bytes = fs::read(&output_file).expect("read output wasm");
  assert!(wasm_bytes.starts_with(b"\0asm"), "output file must be a valid WASM binary");

  // Mutually exclusive --emit-path and --output must fail cleanly.
  let conflict = Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("NO_COLOR", "1")
    .args([
      "examples/wasi-http-ssr/calcit.cirru",
      "wasi",
      "--world",
      "http",
      "--emit-path",
      "target/out",
      "--output",
    ])
    .arg(&output_file)
    .output()
    .expect("run calcit wasi with conflicting output flags");
  assert!(!conflict.status.success(), "conflicting --emit-path and --output must fail");
  let conflict_stderr = String::from_utf8_lossy(&conflict.stderr);
  assert!(
    conflict_stderr.contains("Choose either `--emit-path <dir>` or `--output <file.wasm>`, not both"),
    "unexpected conflict stderr:\n{conflict_stderr}"
  );

  // Top-level --emit-path combined with subcommand --output must also fail cleanly.
  let top_conflict = Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("NO_COLOR", "1")
    .args([
      "--emit-path",
      "target/top-out",
      "examples/wasi-http-ssr/calcit.cirru",
      "wasi",
      "--world",
      "http",
      "--output",
    ])
    .arg(&output_file)
    .output()
    .expect("run calcit with top-level --emit-path and --output");
  assert!(
    !top_conflict.status.success(),
    "conflicting top-level --emit-path and --output must fail"
  );
  let top_conflict_stderr = String::from_utf8_lossy(&top_conflict.stderr);
  assert!(
    top_conflict_stderr.contains("Choose either `--emit-path <dir>` or `--output <file.wasm>`, not both"),
    "unexpected top-level conflict stderr:\n{top_conflict_stderr}"
  );

  // Trailing slash or existing directory path in --output must fail with E_WASM_TARGET.
  let existing_dir = tmp.path().join("existing-dir");
  fs::create_dir_all(&existing_dir).expect("create existing dir");
  for bad_output in [std::ffi::OsStr::new("build/dir/"), existing_dir.as_os_str()] {
    let dir_output = Command::new(env!("CARGO_BIN_EXE_calcit"))
      .env("NO_COLOR", "1")
      .args([
        "examples/wasi-http-ssr/calcit.cirru",
        "wasi",
        "--world",
        "http",
        "--check-only",
        "--output",
      ])
      .arg(bad_output)
      .output()
      .expect("run calcit wasi with directory --output");
    assert!(!dir_output.status.success(), "directory --output {bad_output:?} must fail");
    let dir_stderr = String::from_utf8_lossy(&dir_output.stderr);
    assert!(
      dir_stderr.contains("E_WASM_TARGET"),
      "expected E_WASM_TARGET for directory --output {bad_output:?}:\n{dir_stderr}"
    );
  }
}

#[test]
fn wasi_http_global_state_policy_enforces_stateless_components() {
  let tmp = tempfile::tempdir().expect("create tempdir");

  let stateful_snapshot = |policy: &str| {
    format!(
      r#"{{}} (:package |stateless-check)
  :entries $ {{}} $ :default
    {{}} (:description |) (:init-fn 'stateless.main/handle) (:mode :native) (:reload-fn 'stateless.main/reload!) (:target :wasm)
      :feature-policy $ {{}} (:global-state :{policy})
      :modules $ []
      :type-slots $ {{}}
  :files $ {{}} $ 'stateless.main
    %{{}} 'FileEntry
      :defs $ {{}}
        '*hits $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defref *hits 0
          :examples $ []
          :schema $ quote $ Ref Number
        'handle $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defn handle (req)
            let
                next $ &+ @*hits 1
              reset! *hits next
              Result :ok $ HttpResponse :status (assert-type 200 UInt16) :headers ([]) :body (HttpBody :text |ok)
          :examples $ []
          :schema $ quote $ Fn HttpRequest
            -> $ Result HttpResponse String
            :features :state
        'reload! $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{{}} 'NsEntry (:doc |)
        :code $ quote $ ns stateless.main
"#
    )
  };

  let err_path = tmp.path().join("stateful-error.cirru");
  fs::write(&err_path, stateful_snapshot("error")).expect("write stateful-error snapshot");
  let err_out = Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("NO_COLOR", "1")
    .arg(&err_path)
    .args(["wasi", "--world", "http", "--check-only"])
    .output()
    .expect("run stateful-error check");
  assert!(!err_out.status.success(), "global-state :error must reject top-level defref");
  let err_combined = format!(
    "{}\n{}",
    String::from_utf8_lossy(&err_out.stdout),
    String::from_utf8_lossy(&err_out.stderr)
  );
  assert!(
    err_combined.contains("E_GLOBAL_STATE_POLICY"),
    "expected E_GLOBAL_STATE_POLICY:\n{err_combined}"
  );

  let warn_path = tmp.path().join("stateful-warn.cirru");
  fs::write(&warn_path, stateful_snapshot("warn")).expect("write stateful-warn snapshot");
  let warn_out = Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("NO_COLOR", "1")
    .arg(&warn_path)
    .args(["wasi", "--world", "http", "--check-only"])
    .output()
    .expect("run stateful-warn check");
  assert!(
    warn_out.status.success(),
    "global-state :warn should pass with advisory:\n{}\n{}",
    String::from_utf8_lossy(&warn_out.stdout),
    String::from_utf8_lossy(&warn_out.stderr)
  );
  let warn_combined = format!(
    "{}\n{}",
    String::from_utf8_lossy(&warn_out.stdout),
    String::from_utf8_lossy(&warn_out.stderr)
  );
  assert!(
    warn_combined.contains("W_GLOBAL_STATE_POLICY"),
    "expected W_GLOBAL_STATE_POLICY:\n{warn_combined}"
  );

  // Function-local `ref` is not global state: native --check-only passes under :global-state :error.
  let local_ref_snapshot = r#"{} (:package |stateless-local-ref)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'stateless.local/main!) (:mode :native) (:reload-fn 'stateless.local/reload!)
      :feature-policy $ {} (:global-state :error)
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'stateless.local
    %{} 'FileEntry
      :defs $ {}
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                scratch $ ref 1
                alias scratch
              reset! alias 2
              deref alias
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'reload! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns stateless.local
"#;
  let local_ref_path = tmp.path().join("stateless-local-ref.cirru");
  fs::write(&local_ref_path, local_ref_snapshot).expect("write stateless-local-ref snapshot");
  let local_ref_out = Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("NO_COLOR", "1")
    .arg(&local_ref_path)
    .arg("--check-only")
    .output()
    .expect("run stateless-local-ref check");
  assert!(
    local_ref_out.status.success(),
    "local ref must not trigger :global-state :error:\n{}\n{}",
    String::from_utf8_lossy(&local_ref_out.stdout),
    String::from_utf8_lossy(&local_ref_out.stderr)
  );

  // Pure stateless HTTP handler passes WASI HTTP --check-only under :global-state :error.
  let stateless_snapshot = r#"{} (:package |stateless-ok)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'stateless.ok/handle) (:mode :native) (:reload-fn 'stateless.ok/reload!) (:target :wasm)
      :feature-policy $ {} (:global-state :error)
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'stateless.ok
    %{} 'FileEntry
      :defs $ {}
        'handle $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn handle (req)
            Result :ok $ HttpResponse :status (assert-type 200 UInt16) :headers ([]) :body (HttpBody :text (:path req))
          :examples $ []
          :schema $ quote $ Fn HttpRequest
            -> $ Result HttpResponse String
        'reload! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns stateless.ok
"#;
  let ok_path = tmp.path().join("stateless-ok.cirru");
  fs::write(&ok_path, stateless_snapshot).expect("write stateless-ok snapshot");
  let ok_out = Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("NO_COLOR", "1")
    .arg(&ok_path)
    .args(["wasi", "--world", "http", "--check-only"])
    .output()
    .expect("run stateless-ok check");
  assert!(
    ok_out.status.success(),
    "pure stateless HTTP handler must pass :global-state :error:\n{}\n{}",
    String::from_utf8_lossy(&ok_out.stdout),
    String::from_utf8_lossy(&ok_out.stderr)
  );
}

#[test]
fn wasmcloud_http_example_passes_static_core_builds_component_and_has_valid_manifests() {
  let example_dir = Path::new("examples/wasmcloud-http");
  let snapshot = example_dir.join("calcit.cirru");
  let snapshot_str = snapshot.to_str().expect("UTF-8 example snapshot path");

  // 1. Static Core check (enforces :ambient-io :error, :dynamic :error, :global-state :error, and :trap :error).
  let static_core_out = calcit_raw(&[snapshot_str, "--check-only", "--static-core"]);
  assert!(
    static_core_out.status.success(),
    "examples/wasmcloud-http must pass --check-only --static-core:\n{}\n{}",
    String::from_utf8_lossy(&static_core_out.stdout),
    String::from_utf8_lossy(&static_core_out.stderr)
  );

  // 2. Native definition-attached :unit tests.
  let unit_out = calcit_raw(&[snapshot_str, "test", "--tag", "unit", "--require-match"]);
  assert!(
    unit_out.status.success(),
    "examples/wasmcloud-http unit tests must pass:\n{}\n{}",
    String::from_utf8_lossy(&unit_out.stdout),
    String::from_utf8_lossy(&unit_out.stderr)
  );

  // 3. Build WASI HTTP Component via `--output <temp>/component.wasm`.
  let tmp = tempfile::tempdir().expect("tempdir for wasmcloud-http component");
  let output_wasm = tmp.path().join("build").join("component.wasm");
  let output_wasm_str = output_wasm.to_str().expect("UTF-8 output path");
  let build_out = calcit_raw(&[snapshot_str, "wasi", "--world", "http", "--output", output_wasm_str]);
  assert!(
    build_out.status.success(),
    "wasi --world http --output must succeed:\n{}\n{}",
    String::from_utf8_lossy(&build_out.stdout),
    String::from_utf8_lossy(&build_out.stderr)
  );

  let wasm_bytes = fs::read(&output_wasm).expect("read compiled wasmcloud-http component");
  assert!(
    wasm_bytes.starts_with(&[0x00, 0x61, 0x73, 0x6d, 0x0d, 0x00, 0x01, 0x00]),
    "output must be a WebAssembly Component binary (\\0asm layer 1 version 0x0d)"
  );

  let config = Config::new();
  let engine = Engine::new(&config).expect("create Wasmtime engine");
  let component = Component::new(&engine, &wasm_bytes).expect("valid WASI HTTP Component");
  let component_type = component.component_type();
  let exports = component_type.exports(&engine).map(|(name, _)| name).collect::<Vec<_>>();
  assert_eq!(exports, vec!["wasi:http/incoming-handler@0.2.12"]);
  let imports = component_type.imports(&engine).map(|(name, _)| name).collect::<Vec<_>>();
  assert!(
    !imports.iter().any(|name| name.starts_with("wasi:http/outgoing-handler@")),
    "stateless example must omit outgoing-handler import: {imports:?}"
  );

  // 4. Verify wasmcloud.toml and wasmCloud v2 Kubernetes manifest exist (and legacy wadm.yaml is removed).
  let wasmcloud_toml = fs::read_to_string(example_dir.join("wasmcloud.toml")).expect("read examples/wasmcloud-http/wasmcloud.toml");
  assert!(wasmcloud_toml.contains("type = \"component\""), "{wasmcloud_toml}");
  assert!(
    wasmcloud_toml.contains("build_command = \"calcit calcit.cirru wasi --world http --output build/component.wasm\""),
    "{wasmcloud_toml}"
  );
  assert!(
    wasmcloud_toml.contains("build_artifact = \"build/component.wasm\""),
    "{wasmcloud_toml}"
  );

  assert!(
    !example_dir.join("wadm.yaml").exists(),
    "legacy examples/wasmcloud-http/wadm.yaml should be removed in favor of wasmCloud v2 Kubernetes manifest"
  );
  let k8s_yaml = fs::read_to_string(example_dir.join("k8s/workload.yaml")).expect("read examples/wasmcloud-http/k8s/workload.yaml");
  assert!(k8s_yaml.contains("apiVersion: runtime.wasmcloud.dev/v1alpha1"), "{k8s_yaml}");
  assert!(k8s_yaml.contains("kind: WorkloadDeployment"), "{k8s_yaml}");
  assert!(k8s_yaml.contains("workload-runtime: wasmcloud-v2"), "{k8s_yaml}");
  assert!(k8s_yaml.contains("incoming-handler"), "{k8s_yaml}");
  assert!(k8s_yaml.contains("version: 0.2.12"), "{k8s_yaml}");

  // 5. Optional live HTTP smoke test via wasmtime serve when available.
  if let Some(wasmtime_cli) = require_wasmtime_cli() {
    let (mut guard, addr) = spawn_wasmtime_serve_ephemeral(&wasmtime_cli, &output_wasm, &[]);

    let root = send_http(&mut guard.0, addr, "GET", "/", &[], b"");
    assert_eq!(root.status, 200);
    assert_eq!(String::from_utf8_lossy(&root.body), "Hello from Calcit on wasmCloud!");

    let root_query = send_http(&mut guard.0, addr, "GET", "/?foo=bar", &[], b"");
    assert_eq!(root_query.status, 200);
    assert_eq!(String::from_utf8_lossy(&root_query.body), "Hello from Calcit on wasmCloud!");

    let health = send_http(&mut guard.0, addr, "GET", "/health?probe=1", &[], b"");
    assert_eq!(health.status, 200);
    let health_json: Value = serde_json::from_slice(&health.body).expect("valid JSON from /health");
    assert_eq!(health_json["ok"], true);
    assert_eq!(health_json["service"], "wasmcloud-http");
    assert_eq!(health_json["stateless"], true);

    let bad_method = send_http(&mut guard.0, addr, "POST", "/health", &[], b"");
    assert_eq!(bad_method.status, 405);
    assert!(
      bad_method.headers.iter().any(|(k, v)| k == "allow" && v == "GET"),
      "expected Allow: GET header, got {:?}",
      bad_method.headers
    );

    let missing = send_http(&mut guard.0, addr, "GET", "/missing", &[], b"");
    assert_eq!(missing.status, 404);
    assert_eq!(String::from_utf8_lossy(&missing.body), "Not Found: /missing");
  }
}

#[test]
fn wasi_http_upstream_send_with_headers_forwards_custom_headers_and_rejects_forbidden_or_invalid_ones() {
  use std::sync::{Arc, Mutex};

  let work_dir = tempfile::tempdir().expect("tempdir for upstream send-with-headers");
  let src = work_dir.path().join("upstream-headers.cirru");
  fs::copy("wasm-runtime/http-outgoing/examples/calcit/calcit.cirru", &src).expect("copy upstream fixture");

  // Add send-with-headers import alongside existing send import.
  edit_def(
    &src,
    "stream-probe.main/send-with-headers",
    "quote $ defwasm-import send-with-headers (method path headers body timeout-ms limit) |calcit:http/upstream@0.1.0 |send-with-headers",
    "quote $ Fn stream-probe.main/Method String (List stream-probe.main/Header) Buffer UInt32 UInt32 (-> (Result stream-probe.main/Response stream-probe.main/Failure))",
  );

  edit_def(
    &src,
    "stream-probe.main/handle",
    concat!(
      "quote $ defn handle (req)\n",
      "  let\n",
      "      post? $ = (:method req) (HttpMethod :post)\n",
      "      method $ if post? (Method :post) (Method :get)\n",
      "      bytes $ match (:body req)\n",
      "        (:bytes b) b\n",
      "        (:text s) (.to-utf8-bytes s)\n",
      "        _ $ &buffer\n",
      "      timeout $ match (number->uint32 5000)\n",
      "        (:ok n) n\n",
      "        (:err e) (raise e)\n",
      "      limit $ match (number->uint32 4096)\n",
      "        (:ok n) n\n",
      "        (:err e) (raise e)\n",
      "      headers $ match (:path req)\n",
      "        |/forbidden-host $ [] (Header :name |Host :value (.to-utf8-bytes |evil.example))\n",
      "        |/forbidden-hop $ [] (Header :name |Transfer-Encoding :value (.to-utf8-bytes |chunked))\n",
      "        |/invalid-crlf $ [] (Header :name |X-Bad :value (&buffer |61 |0d |0a |62))\n",
      "        |/invalid-name $ [] (Header :name \"|Bad Name\" :value (.to-utf8-bytes |v))\n",
      "        _ $ []\n",
      "          Header :name |X-Request-Id :value (.to-utf8-bytes |req-42)\n",
      "          Header :name |Authorization :value (.to-utf8-bytes \"|Bearer demo-token\")\n",
      "          Header :name |X-Tag :value (.to-utf8-bytes |alpha)\n",
      "          Header :name |X-Tag :value (.to-utf8-bytes |beta)\n",
      "    match (send-with-headers method (:path req) headers bytes timeout limit)\n",
      "      (:ok response) (Result :ok (HttpResponse :status 200 :headers ([]) :body (HttpBody :bytes (:body response))))\n",
      "      (:err failure)\n",
      "        match failure\n",
      "          (:capability-denied) (Result :ok (HttpResponse :status 403 :headers ([]) :body (HttpBody :text |capability-denied)))\n",
      "          (:invalid-target) (Result :ok (HttpResponse :status 400 :headers ([]) :body (HttpBody :text |invalid-target)))\n",
      "          _ (Result :ok (HttpResponse :status 502 :headers ([]) :body (HttpBody :text |upstream-error)))",
    ),
    "quote $ Fn HttpRequest (-> (Result HttpResponse String))",
  );

  let emit_dir = tempfile::tempdir().expect("emit dir for send-with-headers");
  let built = calcit(
    &[src.to_str().unwrap(), "--entry", "http", "wasi", "--world", "http"],
    emit_dir.path(),
  );
  assert!(
    built.status.success(),
    "send-with-headers build failed:\n{}\n{}",
    String::from_utf8_lossy(&built.stdout),
    String::from_utf8_lossy(&built.stderr)
  );

  let wasm_path = emit_dir.path().join("program.wasm");
  let wasm_bytes = fs::read(&wasm_path).expect("read send-with-headers component");
  let engine = Engine::new(&Config::new()).expect("create Wasmtime engine");
  let component = Component::new(&engine, &wasm_bytes).expect("valid send-with-headers Component");
  let component_type = component.component_type();
  let imports = component_type.imports(&engine).map(|(n, _)| n).collect::<Vec<_>>();
  assert!(
    imports.contains(&"wasi:cli/environment@0.2.12") && imports.iter().any(|n| n.starts_with("wasi:http/outgoing-handler@")),
    "send-with-headers component missing expected imports: {imports:?}"
  );
  assert!(
    !imports
      .iter()
      .any(|n| n.starts_with("calcit:http/upstream") || n.starts_with("calcit:db/")),
    "send-with-headers component leaked internal imports: {imports:?}"
  );

  // Live Wasmtime E2E against a local loopback upstream server.
  if let Some(wasmtime_cli) = require_wasmtime_cli() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback upstream");
    let upstream_addr = listener.local_addr().expect("upstream local_addr");
    let seen_paths = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen_paths_bg = Arc::clone(&seen_paths);
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stop_bg = Arc::clone(&stop);
    listener.set_nonblocking(true).expect("set nonblocking");

    let upstream_thread = std::thread::spawn(move || {
      while !stop_bg.load(std::sync::atomic::Ordering::Relaxed) {
        match listener.accept() {
          Ok((mut stream, _)) => {
            let _ = stream.set_nonblocking(false);
            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
            let mut buf = Vec::new();
            let mut tmp = [0u8; 4096];
            let mut header_end = None;
            while header_end.is_none() {
              let n = match stream.read(&mut tmp) {
                Ok(0) | Err(_) => break,
                Ok(n) => n,
              };
              buf.extend_from_slice(&tmp[..n]);
              header_end = buf.windows(4).position(|w| w == b"\r\n\r\n").map(|pos| pos + 4);
            }
            let Some(end) = header_end else {
              continue;
            };
            let head = String::from_utf8_lossy(&buf[..end]).to_string();
            let mut lines = head.split("\r\n");
            let request_line = lines.next().unwrap_or_default();
            let path = request_line.split_whitespace().nth(1).unwrap_or_default().to_string();
            seen_paths_bg.lock().unwrap().push(path);

            let mut content_length = 0usize;
            let mut is_chunked = false;
            let mut echoed = Vec::new();
            for line in lines {
              if let Some((k, v)) = line.split_once(':') {
                let lower = k.trim().to_ascii_lowercase();
                let val = v.trim();
                if lower == "content-length" {
                  content_length = val.parse().unwrap_or(0);
                } else if lower == "transfer-encoding" && val.to_ascii_lowercase().contains("chunked") {
                  is_chunked = true;
                }
                if matches!(lower.as_str(), "x-request-id" | "authorization" | "x-tag") {
                  echoed.push(format!("{lower}={val}"));
                }
              }
            }
            let body_vec = if is_chunked {
              let mut decoded = Vec::new();
              let mut pos = end;
              loop {
                while buf[pos..].windows(2).position(|w| w == b"\r\n").is_none() {
                  let n = match stream.read(&mut tmp) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => n,
                  };
                  buf.extend_from_slice(&tmp[..n]);
                }
                let Some(rel) = buf[pos..].windows(2).position(|w| w == b"\r\n") else {
                  break;
                };
                let size_str = String::from_utf8_lossy(&buf[pos..pos + rel]);
                let chunk_size = usize::from_str_radix(size_str.trim(), 16).unwrap_or(0);
                pos += rel + 2;
                if chunk_size == 0 {
                  break;
                }
                while buf.len() < pos + chunk_size + 2 {
                  let n = match stream.read(&mut tmp) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => n,
                  };
                  buf.extend_from_slice(&tmp[..n]);
                }
                decoded.extend_from_slice(&buf[pos..buf.len().min(pos + chunk_size)]);
                pos += chunk_size + 2;
              }
              decoded
            } else {
              while buf.len() < end + content_length {
                let n = match stream.read(&mut tmp) {
                  Ok(0) | Err(_) => break,
                  Ok(n) => n,
                };
                buf.extend_from_slice(&tmp[..n]);
              }
              buf[end..buf.len().min(end + content_length)].to_vec()
            };
            if !body_vec.is_empty() {
              echoed.push(format!("body={}", String::from_utf8_lossy(&body_vec)));
            }
            let response_body = echoed.join("\n");
            let reply = format!(
              "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
              response_body.len(),
              response_body
            );
            let _ = stream.write_all(reply.as_bytes());
            let _ = stream.flush();
          }
          Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
            std::thread::sleep(Duration::from_millis(10));
          }
          Err(_) => break,
        }
      }
    });

    let upstream_env = format!("CALCIT_HTTP_UPSTREAM=http://{upstream_addr}");
    let (mut guard, addr) = spawn_wasmtime_serve_ephemeral(&wasmtime_cli, &wasm_path, &["-Scli=y", "--env", &upstream_env]);

    let echo_get = send_http(&mut guard.0, addr, "GET", "/echo", &[], b"");
    assert_eq!(echo_get.status, 200);
    let echo_get_body = String::from_utf8_lossy(&echo_get.body);
    assert!(echo_get_body.contains("x-request-id=req-42"), "{echo_get_body}");
    assert!(echo_get_body.contains("authorization=Bearer demo-token"), "{echo_get_body}");
    assert!(echo_get_body.contains("x-tag=alpha"), "{echo_get_body}");
    assert!(echo_get_body.contains("x-tag=beta"), "{echo_get_body}");

    let echo_post = send_http(&mut guard.0, addr, "POST", "/echo", &[], b"hello-upstream");
    assert_eq!(echo_post.status, 200);
    let echo_post_body = String::from_utf8_lossy(&echo_post.body);
    assert!(echo_post_body.contains("x-request-id=req-42"), "{echo_post_body}");
    assert!(echo_post_body.contains("body=hello-upstream"), "{echo_post_body}");

    let forbidden_host = send_http(&mut guard.0, addr, "GET", "/forbidden-host", &[], b"");
    assert_eq!(forbidden_host.status, 403);
    assert_eq!(String::from_utf8_lossy(&forbidden_host.body), "capability-denied");

    let forbidden_hop = send_http(&mut guard.0, addr, "GET", "/forbidden-hop", &[], b"");
    assert_eq!(forbidden_hop.status, 403);
    assert_eq!(String::from_utf8_lossy(&forbidden_hop.body), "capability-denied");

    let invalid_crlf = send_http(&mut guard.0, addr, "GET", "/invalid-crlf", &[], b"");
    assert_eq!(invalid_crlf.status, 400);
    assert_eq!(String::from_utf8_lossy(&invalid_crlf.body), "invalid-target");

    let invalid_name = send_http(&mut guard.0, addr, "GET", "/invalid-name", &[], b"");
    assert_eq!(invalid_name.status, 400);
    assert_eq!(String::from_utf8_lossy(&invalid_name.body), "invalid-target");

    drop(guard);
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    upstream_thread.join().expect("join upstream thread");

    let paths = seen_paths.lock().unwrap();
    assert_eq!(
      paths.as_slice(),
      &["/echo", "/echo"],
      "rejected requests must never reach upstream: {paths:?}"
    );
  }

  // Negative signature validation: wrong headers element type must fail with E_WASI_HTTP.
  let bad_schema = calcit_raw(&[
    src.to_str().unwrap(),
    "edit",
    "schema",
    "stream-probe.main/send-with-headers",
    "--input-format",
    "cirru",
    "--code",
    "quote $ Fn stream-probe.main/Method String (List String) Buffer UInt32 UInt32 (-> (Result stream-probe.main/Response stream-probe.main/Failure))",
  ]);
  assert!(bad_schema.status.success(), "{}", String::from_utf8_lossy(&bad_schema.stderr));
  edit_def(
    &src,
    "stream-probe.main/handle",
    concat!(
      "quote $ defn handle (req)\n",
      "  let\n",
      "      limit $ match (number->uint32 100)\n",
      "        (:ok n) n\n",
      "        (:err e) (raise e)\n",
      "    match (send-with-headers (Method :get) (:path req) ([] |bad) (&buffer) limit limit)\n",
      "      (:ok response) (Result :ok (HttpResponse :status 200 :headers ([]) :body (HttpBody :bytes (:body response))))\n",
      "      (:err _) (Result :ok (HttpResponse :status 502 :headers ([]) :body (HttpBody :text |err)))",
    ),
    "quote $ Fn HttpRequest (-> (Result HttpResponse String))",
  );
  let bad_dir = tempfile::tempdir().expect("bad schema emit dir");
  let bad_build = calcit(
    &[src.to_str().unwrap(), "--entry", "http", "wasi", "--world", "http"],
    bad_dir.path(),
  );
  assert!(!bad_build.status.success(), "malformed send-with-headers schema must fail");
  let bad_stderr = String::from_utf8_lossy(&bad_build.stderr);
  assert!(bad_stderr.contains("E_WASI_HTTP"), "expected E_WASI_HTTP, got:\n{bad_stderr}");
}

#[test]
fn wasi_http_upstream_send_to_routes_to_allowlisted_upstreams_and_rejects_unlisted() {
  use std::sync::atomic::{AtomicBool, Ordering};
  use std::sync::{Arc, Mutex};

  let work_dir = tempfile::tempdir().expect("tempdir for upstream send-to");
  let src = work_dir.path().join("upstream-multi-origin.cirru");
  fs::copy("wasm-runtime/http-outgoing/examples/calcit/calcit.cirru", &src).expect("copy upstream fixture");

  edit_def(
    &src,
    "stream-probe.main/send-to",
    "quote $ defwasm-import send-to (upstream method path headers body timeout-ms limit) |calcit:http/upstream@0.1.0 |send-to",
    "quote $ Fn String stream-probe.main/Method String (List stream-probe.main/Header) Buffer UInt32 UInt32 (-> (Result stream-probe.main/Response stream-probe.main/Failure))",
  );

  edit_def(
    &src,
    "stream-probe.main/handle",
    concat!(
      "quote $ defn handle (req)\n",
      "  let\n",
      "      post? $ = (:method req) (HttpMethod :post)\n",
      "      method $ if post? (Method :post) (Method :get)\n",
      "      bytes $ match (:body req)\n",
      "        (:bytes b) b\n",
      "        (:text s) (.to-utf8-bytes s)\n",
      "        _ $ &buffer\n",
      "      timeout $ match (number->uint32 5000)\n",
      "        (:ok n) n\n",
      "        (:err e) (raise e)\n",
      "      limit $ match (number->uint32 4096)\n",
      "        (:ok n) n\n",
      "        (:err e) (raise e)\n",
      "      target $ match (:path req)\n",
      "        |/alpha |alpha\n",
      "        |/beta |beta\n",
      "        |/denied |gamma\n",
      "        |/ssrf-url |http://127.0.0.1:9\n",
      "        |/empty-upstream |\n",
      "        |/forbidden-header |alpha\n",
      "        _ |gamma\n",
      "      headers $ match (:path req)\n",
      "        |/alpha $ [] (Header :name |X-Service :value (.to-utf8-bytes |alpha))\n",
      "        |/beta $ [] (Header :name |X-Service :value (.to-utf8-bytes |beta))\n",
      "        |/forbidden-header $ [] (Header :name |Host :value (.to-utf8-bytes |evil.example))\n",
      "        _ $ []\n",
      "    match (send-to target method (:path req) headers bytes timeout limit)\n",
      "      (:ok response) (Result :ok (HttpResponse :status 200 :headers ([]) :body (HttpBody :bytes (:body response))))\n",
      "      (:err failure)\n",
      "        match failure\n",
      "          (:capability-denied) (Result :ok (HttpResponse :status 403 :headers ([]) :body (HttpBody :text |capability-denied)))\n",
      "          (:invalid-target) (Result :ok (HttpResponse :status 400 :headers ([]) :body (HttpBody :text |invalid-target)))\n",
      "          _ (Result :ok (HttpResponse :status 502 :headers ([]) :body (HttpBody :text |upstream-error)))",
    ),
    "quote $ Fn HttpRequest (-> (Result HttpResponse String))",
  );

  let emit_dir = tempfile::tempdir().expect("emit dir for send-to");
  let built = calcit(
    &[src.to_str().unwrap(), "--entry", "http", "wasi", "--world", "http"],
    emit_dir.path(),
  );
  assert!(
    built.status.success(),
    "send-to build failed:\n{}\n{}",
    String::from_utf8_lossy(&built.stdout),
    String::from_utf8_lossy(&built.stderr)
  );

  let wasm_path = emit_dir.path().join("program.wasm");
  let wasm_bytes = fs::read(&wasm_path).expect("read send-to component");
  let engine = Engine::new(&Config::new()).expect("create Wasmtime engine");
  let component = Component::new(&engine, &wasm_bytes).expect("valid send-to Component");
  let component_type = component.component_type();
  let imports = component_type.imports(&engine).map(|(n, _)| n).collect::<Vec<_>>();
  assert!(
    imports.contains(&"wasi:cli/environment@0.2.12") && imports.iter().any(|n| n.starts_with("wasi:http/outgoing-handler@")),
    "send-to component missing expected imports: {imports:?}"
  );
  assert!(
    !imports
      .iter()
      .any(|n| n.starts_with("calcit:http/upstream") || n.starts_with("calcit:db/")),
    "send-to component leaked internal imports: {imports:?}"
  );

  struct MockUpstream {
    addr: SocketAddr,
    seen_paths: Arc<Mutex<Vec<String>>>,
    stop: Arc<AtomicBool>,
    handle: thread::JoinHandle<()>,
  }

  fn spawn_mock_upstream(label: &'static str) -> MockUpstream {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback upstream");
    let addr = listener.local_addr().expect("upstream local_addr");
    let seen_paths = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen_paths_bg = Arc::clone(&seen_paths);
    let stop = Arc::new(AtomicBool::new(false));
    let stop_bg = Arc::clone(&stop);
    listener.set_nonblocking(true).expect("set nonblocking");

    let handle = thread::spawn(move || {
      while !stop_bg.load(Ordering::Relaxed) {
        match listener.accept() {
          Ok((mut stream, _)) => {
            let _ = stream.set_nonblocking(false);
            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
            let mut buf = Vec::new();
            let mut tmp = [0u8; 4096];
            let mut header_end = None;
            while header_end.is_none() {
              let n = match stream.read(&mut tmp) {
                Ok(0) | Err(_) => break,
                Ok(n) => n,
              };
              buf.extend_from_slice(&tmp[..n]);
              header_end = buf.windows(4).position(|w| w == b"\r\n\r\n").map(|pos| pos + 4);
            }
            let Some(end) = header_end else {
              continue;
            };
            let head = String::from_utf8_lossy(&buf[..end]).to_string();
            let mut lines = head.split("\r\n");
            let request_line = lines.next().unwrap_or_default();
            let path = request_line.split_whitespace().nth(1).unwrap_or_default().to_string();
            seen_paths_bg.lock().unwrap().push(path.clone());

            let mut content_length = 0usize;
            let mut is_chunked = false;
            let mut parts = vec![format!("origin={label}"), format!("path={path}")];
            for line in lines {
              if let Some((k, v)) = line.split_once(':') {
                let lower = k.trim().to_ascii_lowercase();
                let val = v.trim();
                if lower == "content-length" {
                  content_length = val.parse().unwrap_or(0);
                } else if lower == "transfer-encoding" && val.to_ascii_lowercase().contains("chunked") {
                  is_chunked = true;
                } else if lower == "x-service" {
                  parts.push(format!("x-service={val}"));
                }
              }
            }
            let body_vec = if is_chunked {
              let mut decoded = Vec::new();
              let mut pos = end;
              loop {
                while buf[pos..].windows(2).position(|w| w == b"\r\n").is_none() {
                  let n = match stream.read(&mut tmp) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => n,
                  };
                  buf.extend_from_slice(&tmp[..n]);
                }
                let Some(rel) = buf[pos..].windows(2).position(|w| w == b"\r\n") else {
                  break;
                };
                let size_str = String::from_utf8_lossy(&buf[pos..pos + rel]);
                let chunk_size = usize::from_str_radix(size_str.trim(), 16).unwrap_or(0);
                pos += rel + 2;
                if chunk_size == 0 {
                  break;
                }
                while buf.len() < pos + chunk_size + 2 {
                  let n = match stream.read(&mut tmp) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => n,
                  };
                  buf.extend_from_slice(&tmp[..n]);
                }
                decoded.extend_from_slice(&buf[pos..buf.len().min(pos + chunk_size)]);
                pos += chunk_size + 2;
              }
              decoded
            } else {
              while buf.len() < end + content_length {
                let n = match stream.read(&mut tmp) {
                  Ok(0) | Err(_) => break,
                  Ok(n) => n,
                };
                buf.extend_from_slice(&tmp[..n]);
              }
              buf[end..buf.len().min(end + content_length)].to_vec()
            };
            if !body_vec.is_empty() {
              parts.push(format!("body={}", String::from_utf8_lossy(&body_vec)));
            }
            let response_body = parts.join("\n");
            let reply = format!(
              "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
              response_body.len(),
              response_body
            );
            let _ = stream.write_all(reply.as_bytes());
            let _ = stream.flush();
          }
          Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
            thread::sleep(Duration::from_millis(10));
          }
          Err(_) => break,
        }
      }
    });

    MockUpstream {
      addr,
      seen_paths,
      stop,
      handle,
    }
  }

  if let Some(wasmtime_cli) = require_wasmtime_cli() {
    let alpha = spawn_mock_upstream("alpha");
    let beta = spawn_mock_upstream("beta");

    let upstreams_env = format!("CALCIT_HTTP_UPSTREAMS=alpha=http://{},beta=http://{}", alpha.addr, beta.addr);
    let (mut guard, addr) = spawn_wasmtime_serve_ephemeral(&wasmtime_cli, &wasm_path, &["-Scli=y", "--env", &upstreams_env]);

    let alpha_reply = send_http(&mut guard.0, addr, "GET", "/alpha", &[], b"");
    assert_eq!(alpha_reply.status, 200);
    let alpha_body = String::from_utf8_lossy(&alpha_reply.body);
    assert!(alpha_body.contains("origin=alpha"), "{alpha_body}");
    assert!(alpha_body.contains("path=/alpha"), "{alpha_body}");
    assert!(alpha_body.contains("x-service=alpha"), "{alpha_body}");

    let beta_reply = send_http(&mut guard.0, addr, "POST", "/beta", &[], b"hello-beta");
    assert_eq!(beta_reply.status, 200);
    let beta_body = String::from_utf8_lossy(&beta_reply.body);
    assert!(beta_body.contains("origin=beta"), "{beta_body}");
    assert!(beta_body.contains("path=/beta"), "{beta_body}");
    assert!(beta_body.contains("x-service=beta"), "{beta_body}");
    assert!(beta_body.contains("body=hello-beta"), "{beta_body}");

    let denied_reply = send_http(&mut guard.0, addr, "GET", "/denied", &[], b"");
    assert_eq!(denied_reply.status, 403);
    assert_eq!(String::from_utf8_lossy(&denied_reply.body), "capability-denied");

    let ssrf_reply = send_http(&mut guard.0, addr, "GET", "/ssrf-url", &[], b"");
    assert_eq!(ssrf_reply.status, 403);
    assert_eq!(String::from_utf8_lossy(&ssrf_reply.body), "capability-denied");

    let empty_reply = send_http(&mut guard.0, addr, "GET", "/empty-upstream", &[], b"");
    assert_eq!(empty_reply.status, 400);
    assert_eq!(String::from_utf8_lossy(&empty_reply.body), "invalid-target");

    let forbidden_header_reply = send_http(&mut guard.0, addr, "GET", "/forbidden-header", &[], b"");
    assert_eq!(forbidden_header_reply.status, 403);
    assert_eq!(String::from_utf8_lossy(&forbidden_header_reply.body), "capability-denied");

    drop(guard);
    alpha.stop.store(true, Ordering::Relaxed);
    beta.stop.store(true, Ordering::Relaxed);
    alpha.handle.join().expect("join alpha upstream thread");
    beta.handle.join().expect("join beta upstream thread");

    assert_eq!(
      alpha.seen_paths.lock().unwrap().as_slice(),
      &["/alpha"],
      "only /alpha should reach alpha upstream"
    );
    assert_eq!(
      beta.seen_paths.lock().unwrap().as_slice(),
      &["/beta"],
      "only /beta should reach beta upstream"
    );
  }

  // Negative signature validation: wrong upstream parameter type must fail with E_WASI_HTTP.
  let bad_schema = calcit_raw(&[
    src.to_str().unwrap(),
    "edit",
    "schema",
    "stream-probe.main/send-to",
    "--input-format",
    "cirru",
    "--code",
    "quote $ Fn UInt32 stream-probe.main/Method String (List stream-probe.main/Header) Buffer UInt32 UInt32 (-> (Result stream-probe.main/Response stream-probe.main/Failure))",
  ]);
  assert!(bad_schema.status.success(), "{}", String::from_utf8_lossy(&bad_schema.stderr));
  edit_def(
    &src,
    "stream-probe.main/handle",
    concat!(
      "quote $ defn handle (req)\n",
      "  let\n",
      "      limit $ match (number->uint32 100)\n",
      "        (:ok n) n\n",
      "        (:err e) (raise e)\n",
      "    match (send-to limit (Method :get) (:path req) ([]) (&buffer) limit limit)\n",
      "      (:ok response) (Result :ok (HttpResponse :status 200 :headers ([]) :body (HttpBody :bytes (:body response))))\n",
      "      (:err _) (Result :ok (HttpResponse :status 502 :headers ([]) :body (HttpBody :text |err)))",
    ),
    "quote $ Fn HttpRequest (-> (Result HttpResponse String))",
  );
  let bad_dir = tempfile::tempdir().expect("bad send-to schema emit dir");
  let bad_build = calcit(
    &[src.to_str().unwrap(), "--entry", "http", "wasi", "--world", "http"],
    bad_dir.path(),
  );
  assert!(!bad_build.status.success(), "malformed send-to schema must fail");
  let bad_stderr = String::from_utf8_lossy(&bad_build.stderr);
  assert!(bad_stderr.contains("E_WASI_HTTP"), "expected E_WASI_HTTP, got:\n{bad_stderr}");
}

#[test]
fn ambient_io_feature_policy_rejects_core_host_io_and_allows_defwasm_import() {
  let tmp = tempfile::tempdir().expect("tempdir for ambient-io CLI test");

  // 1. Ambient `println` and `get-env` must be rejected under `:ambient-io :error`,
  // even when the function declares `:io` in its `Fn` schema.
  let bad_snapshot = tmp.path().join("bad.cirru");
  fs::write(
    &bad_snapshot,
    r#"
{}
  :package |app
  :entries $ {}
    :default $ {}
      :description |
      :init-fn 'app.main/handle
      :mode :native
      :reload-fn 'app.main/reload!
      :target :wasm
      :feature-policy $ {} (:ambient-io :error) (:dynamic :error) (:global-state :error) (:trap :error)
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'app.main $ %{} 'FileEntry
      :defs $ {}
        'handle $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn handle (msg)
            println msg
            get-env |APP_MODE |dev
          :schema $ quote $ Fn String (-> String) (:features :io)
        'reload! $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn reload! () &unit
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.main
"#,
  )
  .expect("write bad snapshot");

  let bad_out = calcit_raw(&[bad_snapshot.to_str().unwrap(), "--check-only", "--all-defs"]);
  assert!(
    !bad_out.status.success(),
    "ambient host IO must fail --check-only under (:ambient-io :error)"
  );
  let bad_combined = format!(
    "{}\n{}",
    String::from_utf8_lossy(&bad_out.stdout),
    String::from_utf8_lossy(&bad_out.stderr)
  );
  assert!(
    bad_combined.contains("E_STATIC_CORE_BOUNDARY") && bad_combined.contains(":ambient-io"),
    "expected E_STATIC_CORE_BOUNDARY + :ambient-io diagnostic, got:\n{bad_combined}"
  );

  // 2. Explicit capability-injected `defwasm-import` (even annotated `:io`) must pass under `:ambient-io :error`.
  let good_snapshot = tmp.path().join("good.cirru");
  fs::write(
    &good_snapshot,
    r#"
{}
  :package |app
  :entries $ {}
    :default $ {}
      :description |
      :init-fn 'app.main/handle
      :mode :native
      :reload-fn 'app.main/reload!
      :target :wasm
      :feature-policy $ {} (:ambient-io :error) (:dynamic :error) (:global-state :error) (:trap :error)
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'app.main $ %{} 'FileEntry
      :defs $ {}
        'host-log $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defwasm-import host-log (ctx msg) |wasi:logging/logging |log
          :schema $ quote $ Fn String String (-> Unit) (:features :io)
        'handle $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn handle (msg)
            host-log |app msg
            , msg
          :schema $ quote $ Fn String (-> String) (:features :io)
        'reload! $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn reload! () &unit
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.main
"#,
  )
  .expect("write good snapshot");

  let good_out = calcit_raw(&[good_snapshot.to_str().unwrap(), "--check-only", "--all-defs"]);
  assert!(
    good_out.status.success(),
    "explicit defwasm-import capability must pass --check-only under (:ambient-io :error):\nstdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&good_out.stdout),
    String::from_utf8_lossy(&good_out.stderr)
  );
}

#[test]
fn http_proxy_wasi_version_020_emits_consistent_component_core_db_upstream_and_serves() {
  let engine = Engine::new(&Config::new()).expect("create Wasmtime engine");

  // 1. Plain HTTP proxy with `--wasi-version 0.2.0` is deterministic and has zero `@0.2.12` interfaces.
  let out_a = tempfile::tempdir().expect("emit dir a");
  let out_b = tempfile::tempdir().expect("emit dir b");
  for out in [&out_a, &out_b] {
    let built = calcit(
      &[
        "tests/fixtures/wasi-http-proxy.cirru",
        "wasi",
        "--world",
        "http",
        "--wasi-version",
        "0.2.0",
      ],
      out.path(),
    );
    assert!(
      built.status.success(),
      "plain 0.2.0 build failed:\n{}\n{}",
      String::from_utf8_lossy(&built.stdout),
      String::from_utf8_lossy(&built.stderr)
    );
  }
  let wasm_a = fs::read(out_a.path().join("program.wasm")).expect("read 0.2.0 wasm a");
  let wasm_b = fs::read(out_b.path().join("program.wasm")).expect("read 0.2.0 wasm b");
  assert_eq!(wasm_a, wasm_b, "WASI 0.2.0 HTTP proxy Component must be byte-deterministic");

  let comp = Component::new(&engine, &wasm_a).expect("valid WASI 0.2.0 HTTP proxy Component");
  let comp_ty = comp.component_type();
  let imports = comp_ty.imports(&engine).map(|(n, _)| n).collect::<Vec<_>>();
  let exports = comp_ty.exports(&engine).map(|(n, _)| n).collect::<Vec<_>>();
  assert!(imports.contains(&"wasi:http/types@0.2.0"), "imports: {imports:?}");
  assert!(imports.contains(&"wasi:io/streams@0.2.0"), "imports: {imports:?}");
  assert!(imports.contains(&"wasi:io/error@0.2.0"), "imports: {imports:?}");
  assert!(
    !imports.iter().any(|n| n.contains("@0.2.12")),
    "0.2.0 component must not import any @0.2.12 interfaces: {imports:?}"
  );
  assert_eq!(exports, vec!["wasi:http/incoming-handler@0.2.0"]);

  // Live Wasmtime serve smoke test on the WASI 0.2.0 component when `wasmtime` CLI is available.
  if let Some(wasmtime_cli) = require_wasmtime_cli() {
    let wasm_path = out_a.path().join("program.wasm");
    let (mut child, addr) = spawn_wasmtime_serve_ephemeral(&wasmtime_cli, &wasm_path, &[]);
    let reply = send_http(&mut child.0, addr, "GET", "/health", &[], b"");
    assert_eq!(
      reply.status,
      200,
      "unexpected 0.2.0 /health status {}, body: {}",
      reply.status,
      String::from_utf8_lossy(&reply.body)
    );
    let _ = child.kill_and_collect_output();
  }

  // 2. HTTP with env + clocks + random + stdio at `--wasi-version 0.2.6`.
  let tmp = tempfile::tempdir().expect("tempdir for 0.2.6 fixture");
  let env_src = tmp.path().join("env-clocks.cirru");
  fs::copy("tests/fixtures/wasi-http-proxy.cirru", &env_src).expect("copy proxy fixture");
  edit_def(
    &env_src,
    "app.main/handle",
    concat!(
      "quote $ defn handle (_req)\n",
      "  println |stdout-026\n",
      "  eprintln |stderr-026\n",
      "  let\n",
      "      mode $ .unwrap-or (get-env |APP_MODE) |default\n",
      "      _t1 $ monotonic-time-ms\n",
      "      _t2 $ unix-time-ms\n",
      "      _rnd $ secure-random-bytes 4\n",
      "    Result :ok $ plain-response 200 mode",
    ),
    "quote $ Fn HttpRequest (-> (Result HttpResponse String)) (:features :io)",
  );
  let out_026 = tempfile::tempdir().expect("emit dir 0.2.6");
  let built_026 = calcit(
    &[env_src.to_str().unwrap(), "wasi", "--world", "http", "--wasi-version", "0.2.6"],
    out_026.path(),
  );
  assert!(
    built_026.status.success(),
    "0.2.6 build failed:\n{}\n{}",
    String::from_utf8_lossy(&built_026.stdout),
    String::from_utf8_lossy(&built_026.stderr)
  );
  let wasm_026 = fs::read(out_026.path().join("program.wasm")).expect("read 0.2.6 component");
  let comp_026 = Component::new(&engine, &wasm_026).expect("valid WASI 0.2.6 Component");
  let comp_026_ty = comp_026.component_type();
  let imports_026 = comp_026_ty.imports(&engine).map(|(n, _)| n).collect::<Vec<_>>();
  let exports_026 = comp_026_ty.exports(&engine).map(|(n, _)| n).collect::<Vec<_>>();
  for expected in [
    "wasi:http/types@0.2.6",
    "wasi:io/streams@0.2.6",
    "wasi:io/error@0.2.6",
    "wasi:cli/stdout@0.2.6",
    "wasi:cli/stderr@0.2.6",
    "wasi:cli/environment@0.2.6",
    "wasi:clocks/monotonic-clock@0.2.6",
    "wasi:clocks/wall-clock@0.2.6",
    "wasi:random/random@0.2.6",
  ] {
    assert!(imports_026.contains(&expected), "missing {expected} in {imports_026:?}");
  }
  assert!(
    !imports_026.iter().any(|n| n.contains("@0.2.12")),
    "0.2.6 component leaked @0.2.12: {imports_026:?}"
  );
  assert_eq!(exports_026, vec!["wasi:http/incoming-handler@0.2.6"]);

  // 3. `--emit-core --wasi-version 0.2.0` emits core WASM module with `@0.2.0` imports and export.
  let out_core = tempfile::tempdir().expect("emit dir core 0.2.0");
  let built_core = calcit(
    &[
      "tests/fixtures/wasi-http-proxy.cirru",
      "wasi",
      "--world",
      "http",
      "--wasi-version",
      "0.2.0",
      "--emit-core",
    ],
    out_core.path(),
  );
  assert!(
    built_core.status.success(),
    "0.2.0 --emit-core failed:\n{}\n{}",
    String::from_utf8_lossy(&built_core.stdout),
    String::from_utf8_lossy(&built_core.stderr)
  );
  let core_bytes = fs::read(out_core.path().join("program.wasm")).expect("read 0.2.0 core module");
  let core_mod = wasmtime::Module::new(&engine, &core_bytes).expect("valid 0.2.0 core module");
  let core_import_mods = core_mod.imports().map(|i| i.module().to_owned()).collect::<Vec<_>>();
  let core_export_names = core_mod.exports().map(|e| e.name().to_owned()).collect::<Vec<_>>();
  assert!(
    core_import_mods.iter().any(|m| m == "wasi:http/types@0.2.0"),
    "{core_import_mods:?}"
  );
  assert!(
    core_import_mods.iter().any(|m| m == "wasi:io/streams@0.2.0"),
    "{core_import_mods:?}"
  );
  assert!(core_import_mods.iter().any(|m| m == "wasi:io/error@0.2.0"), "{core_import_mods:?}");
  assert!(!core_import_mods.iter().any(|m| m.contains("@0.2.12")), "{core_import_mods:?}");
  assert!(
    core_export_names.iter().any(|e| e == "wasi:http/incoming-handler@0.2.0#handle"),
    "{core_export_names:?}"
  );

  // 4. HTTP + DB service (`calcit:db/*`) with `--wasi-version 0.2.0`.
  let out_db = tempfile::tempdir().expect("emit dir db 0.2.0");
  let built_db = calcit(
    &[
      "tests/fixtures/wasi-http-db.cirru",
      "wasi",
      "--world",
      "http",
      "--wasi-version",
      "0.2.0",
    ],
    out_db.path(),
  );
  assert!(
    built_db.status.success(),
    "0.2.0 db build failed:\n{}\n{}",
    String::from_utf8_lossy(&built_db.stdout),
    String::from_utf8_lossy(&built_db.stderr)
  );
  let wasm_db = fs::read(out_db.path().join("program.wasm")).expect("read 0.2.0 db component");
  let comp_db = Component::new(&engine, &wasm_db).expect("valid WASI 0.2.0 HTTP+DB Component");
  let comp_db_ty = comp_db.component_type();
  let imports_db = comp_db_ty.imports(&engine).map(|(n, _)| n).collect::<Vec<_>>();
  let exports_db = comp_db_ty.exports(&engine).map(|(n, _)| n).collect::<Vec<_>>();
  assert!(imports_db.contains(&"calcit:db/sql@0.1.0"), "imports: {imports_db:?}");
  assert!(imports_db.contains(&"wasi:http/types@0.2.0"), "imports: {imports_db:?}");
  assert!(!imports_db.iter().any(|n| n.contains("@0.2.12")), "imports: {imports_db:?}");
  assert_eq!(exports_db, vec!["wasi:http/incoming-handler@0.2.0"]);

  // 5. HTTP + upstream (`calcit:http/upstream` composed with `http-outgoing.wasm`) with `--wasi-version 0.2.0`.
  let out_upstream = tempfile::tempdir().expect("emit dir upstream 0.2.0");
  let built_upstream = calcit(
    &[
      "examples/wasmcloud-http/calcit.cirru",
      "wasi",
      "--world",
      "http",
      "--wasi-version",
      "0.2.0",
    ],
    out_upstream.path(),
  );
  assert!(
    built_upstream.status.success(),
    "0.2.0 wasmcloud-http build failed:\n{}\n{}",
    String::from_utf8_lossy(&built_upstream.stdout),
    String::from_utf8_lossy(&built_upstream.stderr)
  );
  let wasm_upstream = fs::read(out_upstream.path().join("program.wasm")).expect("read 0.2.0 upstream component");
  let comp_upstream = Component::new(&engine, &wasm_upstream).expect("valid WASI 0.2.0 upstream Component");
  let comp_upstream_ty = comp_upstream.component_type();
  let imports_up = comp_upstream_ty.imports(&engine).map(|(n, _)| n).collect::<Vec<_>>();
  let exports_up = comp_upstream_ty.exports(&engine).map(|(n, _)| n).collect::<Vec<_>>();
  assert!(imports_up.contains(&"wasi:http/types@0.2.0"), "imports: {imports_up:?}");
  assert!(!imports_up.iter().any(|n| n.contains("@0.2.12")), "imports: {imports_up:?}");
  assert_eq!(exports_up, vec!["wasi:http/incoming-handler@0.2.0"]);

  // 6. Explicit upstream composition test with `http-outgoing.wasm` rewritten to `@0.2.0`.
  let out_up_comp = tempfile::tempdir().expect("emit dir upstream composed 0.2.0");
  let built_up_comp = calcit(
    &[
      "wasm-runtime/http-outgoing/examples/calcit/calcit.cirru",
      "--entry",
      "http",
      "wasi",
      "--world",
      "http",
      "--wasi-version",
      "0.2.0",
    ],
    out_up_comp.path(),
  );
  assert!(
    built_up_comp.status.success(),
    "0.2.0 upstream composed build failed:\n{}\n{}",
    String::from_utf8_lossy(&built_up_comp.stdout),
    String::from_utf8_lossy(&built_up_comp.stderr)
  );
  let wasm_up_comp = fs::read(out_up_comp.path().join("program.wasm")).expect("read 0.2.0 upstream composed component");
  let comp_up_comp = Component::new(&engine, &wasm_up_comp).expect("valid WASI 0.2.0 composed upstream Component");
  let comp_up_comp_ty = comp_up_comp.component_type();
  let imports_up_comp = comp_up_comp_ty.imports(&engine).map(|(n, _)| n).collect::<Vec<_>>();
  let exports_up_comp = comp_up_comp_ty.exports(&engine).map(|(n, _)| n).collect::<Vec<_>>();
  assert!(
    imports_up_comp.contains(&"wasi:http/outgoing-handler@0.2.0")
      && imports_up_comp.contains(&"wasi:http/types@0.2.0")
      && imports_up_comp.contains(&"wasi:cli/environment@0.2.0"),
    "composed 0.2.0 upstream missing expected imports: {imports_up_comp:?}"
  );
  assert!(
    !imports_up_comp.iter().any(|n| n.contains("@0.2.12")),
    "composed 0.2.0 upstream leaked @0.2.12: {imports_up_comp:?}"
  );
  assert_eq!(exports_up_comp, vec!["wasi:http/incoming-handler@0.2.0"]);

  // 7. Rejection cases for invalid versions and non-http worlds.
  let err_dir = tempfile::tempdir().expect("emit dir rejections");
  for args in [
    vec![
      "tests/fixtures/wasi-http-proxy.cirru",
      "wasi",
      "--world",
      "http",
      "--wasi-version",
      "0.3.0",
    ],
    vec![
      "tests/fixtures/wasi-command-03.cirru",
      "wasi",
      "--world",
      "command",
      "--wasi-version",
      "0.2.0",
    ],
    vec![
      "tests/fixtures/wasi-http-proxy.cirru",
      "wasi",
      "--world",
      "realtime",
      "--wasi-version",
      "0.2.0",
    ],
    vec![
      "tests/fixtures/wasi-http-proxy.cirru",
      "wasi",
      "--world",
      "http",
      "--boundary",
      "native",
      "--wasi-version",
      "0.2.0",
    ],
  ] {
    let res = calcit(&args, err_dir.path());
    assert!(!res.status.success(), "expected failure for {args:?}");
    let stderr = String::from_utf8_lossy(&res.stderr);
    assert!(
      stderr.contains("E_WASI_COMMAND"),
      "expected E_WASI_COMMAND for {args:?}, got:\n{stderr}"
    );
  }
}

mod cloud_native_wit_host {
  use std::collections::HashMap;
  use std::sync::{Arc, Mutex};

  use wasmtime::component::{HasSelf, Linker, Resource, ResourceAny, ResourceType, Val};
  use wasmtime::{Store, StoreContextMut};

  pub struct BucketRep;
  pub struct IncomingReqRep;
  pub struct IncomingBodyRep;
  pub struct InputStreamRep;
  pub struct FieldsRep;
  pub struct OutgoingRespRep;
  pub struct OutgoingBodyRep;
  pub struct OutputStreamRep;
  pub struct OutparamRep;
  pub struct IoErrorRep;

  wasmtime::component::bindgen!({
    inline: r#"
      package test:cloud-host@0.1.0;

      world cloud-capabilities {
        import wasi:logging/logging@0.1.0-draft;
        import wasi:config/store@0.2.0-draft;
        import wasi:keyvalue/store@0.2.0-draft;
        import wasmcloud:messaging/consumer@0.2.0;
      }

      package wasi:logging@0.1.0-draft {
        interface logging {
          enum level {
            trace,
            debug,
            info,
            warn,
            error,
            critical,
          }
          log: func(level: level, context: string, message: string);
        }
      }

      package wasi:config@0.2.0-draft {
        interface store {
          variant error {
            upstream(string),
            io(string),
          }
          get: func(key: string) -> result<option<string>, error>;
        }
      }

      package wasi:keyvalue@0.2.0-draft {
        interface store {
          variant error {
            no-such-store,
            access-denied,
            other(string),
          }
          resource bucket {
            get: func(key: string) -> result<option<list<u8>>, error>;
            set: func(key: string, value: list<u8>) -> result<_, error>;
          }
          open: func(identifier: string) -> result<bucket, error>;
        }
      }

      package wasmcloud:messaging@0.2.0 {
        interface consumer {
          record broker-message {
            subject: string,
            body: list<u8>,
            reply-to: option<string>,
          }
          publish: func(msg: broker-message) -> result<_, string>;
        }
      }
    "#,
    world: "test:cloud-host/cloud-capabilities@0.1.0",
    with: {
      "wasi:keyvalue/store@0.2.0-draft.bucket": BucketRep,
    },
  });

  type KvBacking = Arc<Mutex<HashMap<String, Vec<u8>>>>;

  #[derive(Default)]
  pub struct CloudHostState {
    pub logs: Vec<(String, String, String)>,
    pub config: HashMap<String, String>,
    pub kv_stores: HashMap<String, KvBacking>,
    pub live_buckets: HashMap<u32, KvBacking>,
    pub next_id: u32,
    pub buckets_created: usize,
    pub buckets_dropped: usize,
    pub published: Vec<(String, Vec<u8>, Option<String>)>,

    // Minimal WASI 0.2 HTTP host state for driving `wasi:http/incoming-handler@0.2.0#handle`.
    pub req_path: String,
    pub req_body_chunks: Vec<Vec<u8>>,
    pub fields: HashMap<u32, Vec<(String, Vec<u8>)>>,
    pub resp_status: u16,
    pub resp_body: Vec<u8>,
    pub outparam_set: bool,
  }

  impl CloudHostState {
    fn next_handle(&mut self) -> u32 {
      self.next_id += 1;
      self.next_id
    }
  }

  impl wasi::logging::logging::Host for CloudHostState {
    fn log(&mut self, level: wasi::logging::logging::Level, context: String, message: String) {
      let level_str = match level {
        wasi::logging::logging::Level::Trace => "trace",
        wasi::logging::logging::Level::Debug => "debug",
        wasi::logging::logging::Level::Info => "info",
        wasi::logging::logging::Level::Warn => "warn",
        wasi::logging::logging::Level::Error => "error",
        wasi::logging::logging::Level::Critical => "critical",
      };
      self.logs.push((level_str.to_owned(), context, message));
    }
  }

  impl wasi::config::store::Host for CloudHostState {
    fn get(&mut self, key: String) -> Result<Option<String>, wasi::config::store::Error> {
      if key == "BROKEN_KEY" {
        return Err(wasi::config::store::Error::Upstream("config backend offline".to_owned()));
      }
      Ok(self.config.get(&key).cloned())
    }
  }

  impl wasi::keyvalue::store::Host for CloudHostState {
    fn open(&mut self, identifier: String) -> Result<Resource<BucketRep>, wasi::keyvalue::store::Error> {
      if identifier.is_empty() {
        return Err(wasi::keyvalue::store::Error::NoSuchStore);
      }
      let backing = self
        .kv_stores
        .entry(identifier)
        .or_insert_with(|| Arc::new(Mutex::new(HashMap::new())))
        .clone();
      let id = self.next_handle();
      self.live_buckets.insert(id, backing);
      self.buckets_created += 1;
      Ok(Resource::new_own(id))
    }
  }

  impl wasi::keyvalue::store::HostBucket for CloudHostState {
    fn get(&mut self, self_: Resource<BucketRep>, key: String) -> Result<Option<Vec<u8>>, wasi::keyvalue::store::Error> {
      let backing = self.live_buckets.get(&self_.rep()).expect("live bucket for get");
      Ok(backing.lock().expect("lock kv").get(&key).cloned())
    }

    fn set(&mut self, self_: Resource<BucketRep>, key: String, value: Vec<u8>) -> Result<(), wasi::keyvalue::store::Error> {
      let backing = self.live_buckets.get(&self_.rep()).expect("live bucket for set");
      backing.lock().expect("lock kv").insert(key, value);
      Ok(())
    }

    fn drop(&mut self, rep: Resource<BucketRep>) -> wasmtime::Result<()> {
      let removed = self.live_buckets.remove(&rep.rep());
      assert!(removed.is_some(), "double-drop or unknown bucket {}", rep.rep());
      self.buckets_dropped += 1;
      Ok(())
    }
  }

  impl wasmcloud::messaging::consumer::Host for CloudHostState {
    fn publish(&mut self, msg: wasmcloud::messaging::consumer::BrokerMessage) -> Result<(), String> {
      self.published.push((msg.subject, msg.body, msg.reply_to));
      Ok(())
    }
  }

  fn drop_val_resources(store: &mut StoreContextMut<'_, CloudHostState>, val: &Val) -> wasmtime::Result<()> {
    match val {
      Val::Resource(r) => r.resource_drop(store)?,
      Val::Option(Some(inner)) => drop_val_resources(store, inner)?,
      Val::Result(Ok(Some(inner))) | Val::Result(Err(Some(inner))) => drop_val_resources(store, inner)?,
      Val::Tuple(items) | Val::List(items) => {
        for item in items {
          drop_val_resources(store, item)?;
        }
      }
      _ => {}
    }
    Ok(())
  }

  pub fn add_all_to_linker(linker: &mut Linker<CloudHostState>) -> wasmtime::Result<()> {
    CloudCapabilities::add_to_linker::<_, HasSelf<_>>(linker, |s| s)?;

    // Register WASI 0.2.0 IO + HTTP host stubs so we can invoke `wasi:http/incoming-handler@0.2.0#handle` directly.
    {
      let mut io_err = linker.instance("wasi:io/error@0.2.0")?;
      io_err.resource("error", ResourceType::host::<IoErrorRep>(), |_, _| Ok(()))?;
    }
    {
      let mut io_streams = linker.instance("wasi:io/streams@0.2.0")?;
      io_streams.resource("input-stream", ResourceType::host::<InputStreamRep>(), |_, _| Ok(()))?;
      io_streams.resource("output-stream", ResourceType::host::<OutputStreamRep>(), |_, _| Ok(()))?;
      io_streams.func_new("[method]input-stream.blocking-read", |mut store, _ty, args, results| {
        drop_val_resources(&mut store, &args[0])?;
        let state = store.data_mut();
        if let Some(chunk) = state.req_body_chunks.pop() {
          let bytes: Vec<Val> = chunk.into_iter().map(Val::U8).collect();
          results[0] = Val::Result(Ok(Some(Box::new(Val::List(bytes)))));
        } else {
          results[0] = Val::Result(Err(Some(Box::new(Val::Variant("closed".to_owned(), None)))));
        }
        Ok(())
      })?;
      io_streams.func_new("[method]output-stream.blocking-write-and-flush", |mut store, _ty, args, results| {
        drop_val_resources(&mut store, &args[0])?;
        let Val::List(bytes) = &args[1] else {
          wasmtime::bail!("expected list<u8> write buffer");
        };
        let data: Vec<u8> = bytes
          .iter()
          .map(|v| match v {
            Val::U8(b) => *b,
            _ => unreachable!("list<u8> element"),
          })
          .collect();
        store.data_mut().resp_body.extend_from_slice(&data);
        results[0] = Val::Result(Ok(None));
        Ok(())
      })?;
    }
    {
      let mut http_types = linker.instance("wasi:http/types@0.2.0")?;
      http_types.resource("fields", ResourceType::host::<FieldsRep>(), |mut store, rep| {
        store.data_mut().fields.remove(&rep);
        Ok(())
      })?;
      http_types.resource("incoming-request", ResourceType::host::<IncomingReqRep>(), |_, _| Ok(()))?;
      http_types.resource("incoming-body", ResourceType::host::<IncomingBodyRep>(), |_, _| Ok(()))?;
      http_types.resource("outgoing-response", ResourceType::host::<OutgoingRespRep>(), |_, _| Ok(()))?;
      http_types.resource("outgoing-body", ResourceType::host::<OutgoingBodyRep>(), |_, _| Ok(()))?;
      http_types.resource("response-outparam", ResourceType::host::<OutparamRep>(), |_, _| Ok(()))?;

      http_types.func_new("[constructor]fields", |mut store, _ty, _args, results| {
        let id = store.data_mut().next_handle();
        store.data_mut().fields.insert(id, Vec::new());
        let res = ResourceAny::try_from_resource(Resource::<FieldsRep>::new_own(id), &mut store)?;
        results[0] = Val::Resource(res);
        Ok(())
      })?;
      http_types.func_new("[method]fields.entries", |mut store, _ty, args, results| {
        let Val::Resource(r) = args[0] else {
          wasmtime::bail!("expected fields resource");
        };
        let typed = r.try_into_resource::<FieldsRep>(&mut store)?;
        let entries = store
          .data()
          .fields
          .get(&typed.rep())
          .cloned()
          .unwrap_or_default()
          .into_iter()
          .map(|(k, v)| Val::Tuple(vec![Val::String(k), Val::List(v.into_iter().map(Val::U8).collect())]))
          .collect();
        results[0] = Val::List(entries);
        Ok(())
      })?;
      http_types.func_new("[method]fields.append", |mut store, _ty, args, results| {
        let Val::Resource(r) = args[0] else {
          wasmtime::bail!("expected fields resource");
        };
        let typed = r.try_into_resource::<FieldsRep>(&mut store)?;
        let Val::String(name) = &args[1] else {
          wasmtime::bail!("expected header name");
        };
        let Val::List(val) = &args[2] else {
          wasmtime::bail!("expected header value");
        };
        let bytes: Vec<u8> = val
          .iter()
          .map(|b| match b {
            Val::U8(x) => *x,
            _ => unreachable!(),
          })
          .collect();
        store.data_mut().fields.entry(typed.rep()).or_default().push((name.clone(), bytes));
        results[0] = Val::Result(Ok(None));
        Ok(())
      })?;
      http_types.func_new("[method]incoming-request.method", |mut store, _ty, args, results| {
        drop_val_resources(&mut store, &args[0])?;
        results[0] = Val::Variant("get".to_owned(), None);
        Ok(())
      })?;
      http_types.func_new("[method]incoming-request.path-with-query", |mut store, _ty, args, results| {
        drop_val_resources(&mut store, &args[0])?;
        results[0] = Val::Option(Some(Box::new(Val::String(store.data().req_path.clone()))));
        Ok(())
      })?;
      http_types.func_new("[method]incoming-request.headers", |mut store, _ty, args, results| {
        drop_val_resources(&mut store, &args[0])?;
        let id = store.data_mut().next_handle();
        store.data_mut().fields.insert(id, Vec::new());
        let res = ResourceAny::try_from_resource(Resource::<FieldsRep>::new_own(id), &mut store)?;
        results[0] = Val::Resource(res);
        Ok(())
      })?;
      http_types.func_new("[method]incoming-request.consume", |mut store, _ty, args, results| {
        drop_val_resources(&mut store, &args[0])?;
        let id = store.data_mut().next_handle();
        let res = ResourceAny::try_from_resource(Resource::<IncomingBodyRep>::new_own(id), &mut store)?;
        results[0] = Val::Result(Ok(Some(Box::new(Val::Resource(res)))));
        Ok(())
      })?;
      http_types.func_new("[method]incoming-body.stream", |mut store, _ty, args, results| {
        drop_val_resources(&mut store, &args[0])?;
        let id = store.data_mut().next_handle();
        let res = ResourceAny::try_from_resource(Resource::<InputStreamRep>::new_own(id), &mut store)?;
        results[0] = Val::Result(Ok(Some(Box::new(Val::Resource(res)))));
        Ok(())
      })?;
      http_types.func_new("[constructor]outgoing-response", |mut store, _ty, args, results| {
        drop_val_resources(&mut store, &args[0])?;
        let id = store.data_mut().next_handle();
        let res = ResourceAny::try_from_resource(Resource::<OutgoingRespRep>::new_own(id), &mut store)?;
        results[0] = Val::Resource(res);
        Ok(())
      })?;
      http_types.func_new("[method]outgoing-response.set-status-code", |mut store, _ty, args, results| {
        drop_val_resources(&mut store, &args[0])?;
        let Val::U16(code) = args[1] else {
          wasmtime::bail!("expected u16 status code");
        };
        store.data_mut().resp_status = code;
        results[0] = Val::Result(Ok(None));
        Ok(())
      })?;
      http_types.func_new("[method]outgoing-response.body", |mut store, _ty, args, results| {
        drop_val_resources(&mut store, &args[0])?;
        let id = store.data_mut().next_handle();
        let res = ResourceAny::try_from_resource(Resource::<OutgoingBodyRep>::new_own(id), &mut store)?;
        results[0] = Val::Result(Ok(Some(Box::new(Val::Resource(res)))));
        Ok(())
      })?;
      http_types.func_new("[method]outgoing-body.write", |mut store, _ty, args, results| {
        drop_val_resources(&mut store, &args[0])?;
        let id = store.data_mut().next_handle();
        let res = ResourceAny::try_from_resource(Resource::<OutputStreamRep>::new_own(id), &mut store)?;
        results[0] = Val::Result(Ok(Some(Box::new(Val::Resource(res)))));
        Ok(())
      })?;
      http_types.func_new("[static]outgoing-body.finish", |mut store, _ty, args, results| {
        for arg in args {
          drop_val_resources(&mut store, arg)?;
        }
        results[0] = Val::Result(Ok(None));
        Ok(())
      })?;
      http_types.func_new("[static]response-outparam.set", |mut store, _ty, args, _results| {
        for arg in args {
          drop_val_resources(&mut store, arg)?;
        }
        store.data_mut().outparam_set = true;
        Ok(())
      })?;
    }
    Ok(())
  }

  pub fn invoke_http_request(store: &mut Store<CloudHostState>, instance: &wasmtime::component::Instance, path: &str) -> (u16, String) {
    let mut ctx: StoreContextMut<'_, CloudHostState> = store.into();
    ctx.data_mut().req_path = path.to_owned();
    ctx.data_mut().req_body_chunks.clear();
    ctx.data_mut().resp_status = 0;
    ctx.data_mut().resp_body.clear();
    ctx.data_mut().outparam_set = false;
    let req_id = ctx.data_mut().next_handle();
    let out_id = ctx.data_mut().next_handle();
    let req_res = ResourceAny::try_from_resource(Resource::<IncomingReqRep>::new_own(req_id), &mut ctx).expect("req resource");
    let out_res = ResourceAny::try_from_resource(Resource::<OutparamRep>::new_own(out_id), &mut ctx).expect("out resource");

    let iface_idx = instance
      .get_export_index(&mut ctx, None, "wasi:http/incoming-handler@0.2.0")
      .expect("wasi:http/incoming-handler@0.2.0 export");
    let handle_idx = instance
      .get_export_index(&mut ctx, Some(&iface_idx), "handle")
      .expect("handle export");
    let handle_fn = instance.get_func(&mut ctx, handle_idx).expect("handle func");
    handle_fn
      .call(&mut ctx, &[Val::Resource(req_res), Val::Resource(out_res)], &mut [])
      .expect("call incoming-handler#handle");
    assert!(ctx.data().outparam_set, "handler must set response-outparam");
    let status = ctx.data().resp_status;
    let body = String::from_utf8(ctx.data().resp_body.clone()).expect("UTF-8 response body");
    (status, body)
  }
}

#[test]
fn http_proxy_auto_assembles_standard_cloud_native_wit_capabilities_and_executes_in_wasmtime() {
  let work = tempfile::tempdir().expect("tempdir");
  let snap_path = work.path().join("cloud-native-http.cirru");
  fs::write(
    &snap_path,
    r#"
{} (:about "|Stateless HTTP component consuming wasi:logging, wasi:config, wasi:keyvalue, and wasmcloud:messaging via automatic WIT world assembly")
  :package |cloud-http
  :entries $ {}
    :default $ {} (:description "|cloud-native HTTP handler") (:init-fn 'cloud-http.main/handle) (:mode :native) (:reload-fn 'cloud-http.main/reload!) (:target :wasm)
      :feature-policy $ {} (:ambient-io :error) (:dynamic :error) (:global-state :error) (:trap :error)
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'cloud-http.main $ %{} 'FileEntry
      :defs $ {}
        'Level $ %{} 'CodeEntry (:doc "|wasi:logging/logging level enum")
          :code $ quote $ defenum Level (:trace) (:debug) (:info) (:warn) (:error) (:critical)
          :examples $ []
          :schema $ quote EnumDef
        'ConfigError $ %{} 'CodeEntry (:doc "|wasi:config/store error variant")
          :code $ quote $ defenum ConfigError (:upstream String) (:io String)
          :examples $ []
          :schema $ quote EnumDef
        'KvError $ %{} 'CodeEntry (:doc "|wasi:keyvalue/store error variant")
          :code $ quote $ defenum KvError (:no-such-store) (:access-denied) (:other String)
          :examples $ []
          :schema $ quote EnumDef
        'Bucket $ %{} 'CodeEntry (:doc "|wasi:keyvalue/store opaque resource handle")
          :code $ quote $ defstruct Bucket
          :examples $ []
          :ffi $ {} (:wasm $ {} (:interface |wasi:keyvalue/store@0.2.0-draft) (:resource |bucket))
          :schema $ quote StructDef
        'BrokerMessage $ %{} 'CodeEntry (:doc "|wasmcloud:messaging/consumer message record")
          :code $ quote $ defstruct BrokerMessage (:subject String) (:body Buffer) (:reply-to (Option String))
          :examples $ []
          :schema $ quote StructDef
        'host-log $ %{} 'CodeEntry (:doc "|Emit structured log via wasi:logging/logging")
          :code $ quote $ defwasm-import host-log (level context message) |wasi:logging/logging@0.1.0-draft |log
          :examples $ []
          :schema $ quote $ Fn Level String String (-> Unit)
        'config-get $ %{} 'CodeEntry (:doc "|Read runtime config via wasi:config/store")
          :code $ quote $ defwasm-import config-get (key) |wasi:config/store@0.2.0-draft |get
          :examples $ []
          :schema $ quote $ Fn String (-> (Result (Option String) ConfigError))
        'kv-open $ %{} 'CodeEntry (:doc "|Open KV bucket handle")
          :code $ quote $ defwasm-import kv-open (identifier) |wasi:keyvalue/store@0.2.0-draft |open
          :examples $ []
          :schema $ quote $ Fn String (-> (Result Bucket KvError))
        'kv-get $ %{} 'CodeEntry (:doc "|Read bytes from borrowed KV bucket")
          :code $ quote $ defwasm-import kv-get (b key) |wasi:keyvalue/store@0.2.0-draft |[method]bucket.get
          :examples $ []
          :schema $ quote $ Fn Bucket String (-> (Result (Option Buffer) KvError))
        'kv-set $ %{} 'CodeEntry (:doc "|Write bytes to borrowed KV bucket")
          :code $ quote $ defwasm-import kv-set (b key value) |wasi:keyvalue/store@0.2.0-draft |[method]bucket.set
          :examples $ []
          :schema $ quote $ Fn Bucket String Buffer (-> (Result Unit KvError))
        'msg-publish $ %{} 'CodeEntry (:doc "|Publish message via wasmcloud:messaging/consumer")
          :code $ quote $ defwasm-import msg-publish (msg) |wasmcloud:messaging/consumer@0.2.0 |publish
          :examples $ []
          :schema $ quote $ Fn BrokerMessage (-> (Result Unit String))
        'respond $ %{} 'CodeEntry (:doc "|Build plain text HTTP response")
          :code $ quote $ defn respond (status text)
            Result :ok $ HttpResponse :status status :headers ([]) :body (HttpBody :text text)
          :examples $ []
          :schema $ quote $ Fn Number String (-> (Result HttpResponse String))
        'handle $ %{} 'CodeEntry (:doc "|Stateless HTTP handler consuming all 4 standard WASI/wasmCloud capabilities")
          :code $ quote $ defn handle (req)
            let
                path (:path req)
                _ (host-log (Level :info) |http-handler path)
                greeting $ match (config-get |GREETING)
                  (:ok opt) $ match opt
                    (:some val) val
                    (:none) |fallback
                  (:err _) |config-error
              match (kv-open |default)
                (:err _) (respond 503 |kv-open-failed)
                (:ok bucket)
                  let
                      payload (.to-utf8-bytes path)
                    match (kv-set bucket |last-path payload)
                      (:err _) (respond 500 |kv-set-failed)
                      (:ok _)
                        match (kv-get bucket |last-path)
                          (:err _) (respond 500 |kv-get-failed)
                          (:ok opt-bytes)
                            let
                                stored-bytes $ match opt-bytes
                                  (:some bs) bs
                                  (:none) (.to-utf8-bytes |missing)
                                stored-text $ match (.to-utf8 stored-bytes)
                                  (:ok s) s
                                  (:err _) |bad-utf8
                                msg $ BrokerMessage :subject |events.http :body stored-bytes :reply-to (Option :none)
                              match (msg-publish msg)
                                (:ok _) (respond 200 (str greeting |: stored-text))
                                (:err err-msg) (respond 502 err-msg)
          :examples $ []
          :schema $ quote $ Fn HttpRequest (-> (Result HttpResponse String))
        'reload! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns cloud-http.main
"#,
  )
  .expect("write cloud-native-http snapshot");

  let snap_str = snap_path.to_str().expect("utf8 snap path");

  // 1. Strict cloud-native policy check passes (:ambient-io, :dynamic, :global-state, :trap all :error).
  let check_res = calcit_raw(&[snap_str, "--check-only", "--all-defs"]);
  assert!(
    check_res.status.success(),
    "static-core check failed:\n{}\n{}",
    String::from_utf8_lossy(&check_res.stdout),
    String::from_utf8_lossy(&check_res.stderr)
  );

  // 2. Compile directly to a WASI 0.2.0 Component (NO `--emit-core`, NO external WIT, NO `wasm-tools`).
  let comp_a = work.path().join("component-a.wasm");
  let comp_b = work.path().join("component-b.wasm");
  for out_path in [&comp_a, &comp_b] {
    let build = calcit_raw(&[
      snap_str,
      "wasi",
      "--world",
      "http",
      "--wasi-version",
      "0.2.0",
      "--output",
      out_path.to_str().expect("utf8 output path"),
    ]);
    assert!(
      build.status.success(),
      "auto-assembled WASI 0.2.0 HTTP component build failed:\n{}\n{}",
      String::from_utf8_lossy(&build.stdout),
      String::from_utf8_lossy(&build.stderr)
    );
  }
  let bytes_a = fs::read(&comp_a).expect("read component-a.wasm");
  let bytes_b = fs::read(&comp_b).expect("read component-b.wasm");
  assert_eq!(bytes_a, bytes_b, "auto-assembled WASI HTTP Component must be byte-deterministic");
  assert!(wasmparser::Parser::is_component(&bytes_a), "expected WebAssembly Component");

  let mut validator = wasmparser::Validator::new_with_features(wasmparser::WasmFeatures::all());
  validator
    .validate_all(&bytes_a)
    .expect("auto-assembled Component must pass wasmparser validation");

  // 3. Inspect imports & exports in Wasmtime and execute live HTTP requests across all 4 capabilities!
  let mut config = Config::new();
  config.wasm_component_model(true);
  let engine = Engine::new(&config).expect("create Wasmtime engine");
  let component = Component::new(&engine, &bytes_a).expect("Wasmtime must compile auto-assembled Component");
  let comp_ty = component.component_type();
  let imports: Vec<&str> = comp_ty.imports(&engine).map(|(n, _)| n).collect();
  let exports: Vec<&str> = comp_ty.exports(&engine).map(|(n, _)| n).collect();
  for expected_import in [
    "wasi:http/types@0.2.0",
    "wasi:io/streams@0.2.0",
    "wasi:io/error@0.2.0",
    "wasi:logging/logging@0.1.0-draft",
    "wasi:config/store@0.2.0-draft",
    "wasi:keyvalue/store@0.2.0-draft",
    "wasmcloud:messaging/consumer@0.2.0",
  ] {
    assert!(
      imports.contains(&expected_import),
      "missing expected auto-assembled import `{expected_import}` in {imports:?}"
    );
  }
  assert!(
    !imports.iter().any(|n| n.contains("@0.2.12")),
    "WASI 0.2.0 component must not leak @0.2.12 imports: {imports:?}"
  );
  assert_eq!(exports, vec!["wasi:http/incoming-handler@0.2.0"]);

  let mut linker: wasmtime::component::Linker<cloud_native_wit_host::CloudHostState> = wasmtime::component::Linker::new(&engine);
  cloud_native_wit_host::add_all_to_linker(&mut linker).expect("bind WASI + cloud-native host interfaces");

  let mut state = cloud_native_wit_host::CloudHostState::default();
  state.config.insert("GREETING".to_owned(), "welcome".to_owned());
  let mut store = wasmtime::Store::new(&engine, state);
  let instance = linker
    .instantiate(&mut store, &component)
    .expect("instantiate auto-assembled cloud-native Component against strict bindgen host");

  let (status_1, body_1) = cloud_native_wit_host::invoke_http_request(&mut store, &instance, "/orders/1");
  assert_eq!((status_1, body_1.as_str()), (200, "welcome:/orders/1"));

  let (status_2, body_2) = cloud_native_wit_host::invoke_http_request(&mut store, &instance, "/orders/2");
  assert_eq!((status_2, body_2.as_str()), (200, "welcome:/orders/2"));

  let host = store.data();
  assert_eq!(
    host.logs,
    vec![
      ("info".to_owned(), "http-handler".to_owned(), "/orders/1".to_owned()),
      ("info".to_owned(), "http-handler".to_owned(), "/orders/2".to_owned()),
    ],
    "wasi:logging/logging must receive structured enum levels and messages"
  );
  assert_eq!(host.buckets_created, 2, "expected 2 opened KV buckets");
  assert_eq!(host.buckets_dropped, 2, "Perceus RC must deterministically drop every KV bucket");
  assert!(host.live_buckets.is_empty(), "zero KV bucket handles may remain live");
  let last_val = host.kv_stores["default"].lock().expect("lock kv").get("last-path").cloned();
  assert_eq!(last_val.as_deref(), Some(&b"/orders/2"[..]));
  assert_eq!(
    host.published,
    vec![
      ("events.http".to_owned(), b"/orders/1".to_vec(), None),
      ("events.http".to_owned(), b"/orders/2".to_vec(), None),
    ],
    "wasmcloud:messaging/consumer must receive published BrokerMessage records"
  );

  // 4. Combined `calcit:http/upstream@0.1.0` + `wasi:logging/logging@0.1.0-draft` composes
  //    `http-outgoing.wasm` while preserving the auto-assembled logging import on the outer Component.
  let combo_snap = work.path().join("upstream-plus-logging.cirru");
  fs::write(
    &combo_snap,
    r#"
{} (:about "|HTTP component combining built-in calcit:http/upstream with auto-assembled wasi:logging")
  :package |combo
  :entries $ {}
    :default $ {} (:description "|combo") (:init-fn 'combo.main/handle) (:mode :native) (:reload-fn 'combo.main/reload!) (:target :wasm)
      :feature-policy $ {} (:ambient-io :error) (:dynamic :error) (:global-state :error) (:trap :error)
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'combo.main $ %{} 'FileEntry
      :defs $ {}
        'Level $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum Level (:trace) (:debug) (:info) (:warn) (:error) (:critical)
          :examples $ []
          :schema $ quote EnumDef
        'UpstreamMethod $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum UpstreamMethod (:get) (:post)
          :examples $ []
          :schema $ quote EnumDef
        'UpstreamHeader $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct UpstreamHeader (:name String) (:value Buffer)
          :examples $ []
          :schema $ quote StructDef
        'UpstreamResp $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct UpstreamResp (:body Buffer) (:headers (List UpstreamHeader)) (:status UInt16)
          :examples $ []
          :schema $ quote StructDef
        'UpstreamErr $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum UpstreamErr (:capability-denied) (:deadline) (:invalid-limit) (:invalid-target) (:request-too-large) (:response-too-large) (:transport String)
          :examples $ []
          :schema $ quote EnumDef
        'host-log $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-import host-log (level context message) |wasi:logging/logging@0.1.0-draft |log
          :examples $ []
          :schema $ quote $ Fn Level String String (-> Unit)
        'send-upstream $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-import send-upstream (method path body timeout-ms max-bytes) |calcit:http/upstream@0.1.0 |send
          :examples $ []
          :schema $ quote $ Fn UpstreamMethod String Buffer UInt32 UInt32 (-> (Result UpstreamResp UpstreamErr))
        'handle $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn handle (req)
            let
                _ (host-log (Level :info) |upstream (:path req))
                _ $ match (number->uint32 1000)
                  (:ok timeout)
                    match (number->uint32 1024)
                      (:ok limit) (send-upstream (UpstreamMethod :get) |/ping (.to-utf8-bytes |) timeout limit)
                      (:err _) (Result :err (UpstreamErr :invalid-limit))
                  (:err _) (Result :err (UpstreamErr :invalid-limit))
              Result :ok $ HttpResponse :status 200 :headers ([]) :body (HttpBody :text |ok)
          :examples $ []
          :schema $ quote $ Fn HttpRequest (-> (Result HttpResponse String))
        'reload! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns combo.main
"#,
  )
  .expect("write combo snapshot");
  let combo_out = work.path().join("combo.wasm");
  let combo_build = calcit_raw(&[
    combo_snap.to_str().expect("utf8 combo snap"),
    "wasi",
    "--world",
    "http",
    "--wasi-version",
    "0.2.0",
    "--output",
    combo_out.to_str().expect("utf8 combo out"),
  ]);
  assert!(
    combo_build.status.success(),
    "upstream + wasi:logging combo failed:\n{}\n{}",
    String::from_utf8_lossy(&combo_build.stdout),
    String::from_utf8_lossy(&combo_build.stderr)
  );
  let combo_bytes = fs::read(&combo_out).expect("read combo.wasm");
  let combo_comp = Component::new(&engine, &combo_bytes).expect("valid composed upstream+logging Component");
  let combo_comp_ty = combo_comp.component_type();
  let combo_imports: Vec<&str> = combo_comp_ty.imports(&engine).map(|(n, _)| n).collect();
  assert!(
    combo_imports.contains(&"wasi:logging/logging@0.1.0-draft")
      && combo_imports.contains(&"wasi:http/outgoing-handler@0.2.0")
      && combo_imports.contains(&"wasi:http/types@0.2.0"),
    "combo Component missing expected imports: {combo_imports:?}"
  );
  assert!(
    !combo_imports.contains(&"calcit:http/upstream@0.1.0"),
    "calcit:http/upstream@0.1.0 must be satisfied internally by composition: {combo_imports:?}"
  );

  // 5. Negative check: invalid resource method receiver (`[method]bucket.get` taking String as param 0)
  //    must be rejected cleanly with E_COMPONENT_IR_CONTRACT.
  let bad_method_snap = work.path().join("bad-method.cirru");
  fs::write(
    &bad_method_snap,
    r#"
{} (:about "|invalid resource method receiver")
  :package |bad
  :entries $ {}
    :default $ {} (:description "|bad") (:init-fn 'bad.main/handle) (:mode :native) (:reload-fn 'bad.main/reload!) (:target :wasm)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'bad.main $ %{} 'FileEntry
      :defs $ {}
        'bad-get $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-import bad-get (key) |wasi:keyvalue/store@0.2.0-draft |[method]bucket.get
          :examples $ []
          :schema $ quote $ Fn String (-> String)
        'handle $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn handle (req)
            Result :ok $ HttpResponse :status 200 :headers ([]) :body (HttpBody :text (bad-get (:path req)))
          :examples $ []
          :schema $ quote $ Fn HttpRequest (-> (Result HttpResponse String))
        'reload! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns bad.main
"#,
  )
  .expect("write bad-method snapshot");
  let bad_method_res = calcit_raw(&[
    bad_method_snap.to_str().expect("utf8 bad-method snap"),
    "wasi",
    "--world",
    "http",
    "--check-only",
  ]);
  assert!(!bad_method_res.status.success(), "expected bad resource method to fail");
  let bad_method_err = String::from_utf8_lossy(&bad_method_res.stderr);
  assert!(
    bad_method_err.contains("E_COMPONENT_IR_CONTRACT") && bad_method_err.contains("borrowed resource `bucket`"),
    "unexpected bad-method stderr:\n{bad_method_err}"
  );
}

#[test]
fn http_proxy_auto_assembles_named_wit_interface_exports_and_executes_in_wasmtime() {
  use wasmtime::component::{Component, Val};
  use wasmtime::{Config, Engine, Store};

  let work = tempfile::tempdir().expect("tempdir");
  let snap_path = work.path().join("hybrid-http-admin.cirru");
  fs::write(
    &snap_path,
    r#"
{} (:about "|Hybrid HTTP + named WIT interface export component")
  :package |hybrid-http
  :entries $ {}
    :default $ {} (:description "|hybrid HTTP + admin ops") (:init-fn 'hybrid-http.main/handle) (:mode :native) (:reload-fn 'hybrid-http.main/reload!) (:target :wasm)
      :feature-policy $ {} (:ambient-io :error) (:dynamic :error) (:global-state :error) (:trap :error)
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'hybrid-http.main $ %{} 'FileEntry
      :defs $ {}
        'Level $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum Level (:trace) (:debug) (:info) (:warn) (:error) (:critical)
          :examples $ []
          :schema $ quote EnumDef
        'ConfigError $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum ConfigError (:upstream String) (:io String)
          :examples $ []
          :schema $ quote EnumDef
        'host-log $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-import host-log (level context message) |wasi:logging/logging@0.1.0-draft |log
          :examples $ []
          :schema $ quote $ Fn Level String String (-> Unit)
        'config-get $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-import config-get (key) |wasi:config/store@0.2.0-draft |get
          :examples $ []
          :schema $ quote $ Fn String (-> (Result (Option String) ConfigError))
        'read-prefix $ %{} 'CodeEntry (:doc "|Shared helper called only by exported admin interface to test reachability pruning")
          :code $ quote $ defn read-prefix ()
            match (config-get |PREFIX)
              (:ok opt) $ match opt
                (:some val) val
                (:none) |default
              (:err _) |err
          :examples $ []
          :schema $ quote $ Fn (-> String)
        'format-greeting $ %{} 'CodeEntry (:doc "|Named WIT interface export alongside wasi:http/incoming-handler")
          :code $ quote $ defwasm-export format-greeting (name)
            let
                prefix (read-prefix)
                _ (host-log (Level :info) |admin-ops name)
              str prefix |: name
          :examples $ []
          :ffi $ {} (:wasm $ {} (:interface |acme:admin/ops@0.1.0) (:symbol |format-greeting))
          :schema $ quote $ Fn String (-> String)
        'handle $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn handle (req)
            let
                _ (host-log (Level :info) |http (:path req))
              Result :ok $ HttpResponse :status 200 :headers ([]) :body (HttpBody :text (str |http: (:path req)))
          :examples $ []
          :schema $ quote $ Fn HttpRequest (-> (Result HttpResponse String))
        'reload! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns hybrid-http.main
"#,
  )
  .expect("write hybrid-http snapshot");

  let snap_str = snap_path.to_str().expect("utf8 snap path");
  let out_a = work.path().join("hybrid-a.wasm");
  let out_b = work.path().join("hybrid-b.wasm");
  for out_path in [&out_a, &out_b] {
    let build = calcit_raw(&[
      snap_str,
      "wasi",
      "--world",
      "http",
      "--wasi-version",
      "0.2.0",
      "--output",
      out_path.to_str().expect("utf8 output path"),
    ]);
    assert!(
      build.status.success(),
      "hybrid HTTP + named export build failed:\n{}\n{}",
      String::from_utf8_lossy(&build.stdout),
      String::from_utf8_lossy(&build.stderr)
    );
  }
  let bytes_a = fs::read(&out_a).expect("read hybrid-a.wasm");
  let bytes_b = fs::read(&out_b).expect("read hybrid-b.wasm");
  assert_eq!(bytes_a, bytes_b, "hybrid HTTP + named export Component must be deterministic");
  assert!(wasmparser::Parser::is_component(&bytes_a));

  let mut config = Config::new();
  config.wasm_component_model(true);
  let engine = Engine::new(&config).expect("engine");
  let component = Component::new(&engine, &bytes_a).expect("compile hybrid component");
  let comp_ty = component.component_type();
  let exports: Vec<&str> = comp_ty.exports(&engine).map(|(n, _)| n).collect();
  assert!(
    exports.contains(&"wasi:http/incoming-handler@0.2.0") && exports.contains(&"acme:admin/ops@0.1.0"),
    "expected both HTTP and acme:admin/ops exports, got {exports:?}"
  );

  let mut linker: wasmtime::component::Linker<cloud_native_wit_host::CloudHostState> = wasmtime::component::Linker::new(&engine);
  cloud_native_wit_host::add_all_to_linker(&mut linker).expect("link hybrid host");
  let mut state = cloud_native_wit_host::CloudHostState::default();
  state.config.insert("PREFIX".to_owned(), "hello".to_owned());
  let mut store = Store::new(&engine, state);
  let instance = linker.instantiate(&mut store, &component).expect("instantiate hybrid component");

  // 1. Call standard `wasi:http/incoming-handler@0.2.0#handle`.
  let (status, body) = cloud_native_wit_host::invoke_http_request(&mut store, &instance, "/health");
  assert_eq!((status, body.as_str()), (200, "http:/health"));

  // 2. Call exported named WIT interface `acme:admin/ops@0.1.0#format-greeting`.
  let admin_iface = instance
    .get_export_index(&mut store, None, "acme:admin/ops@0.1.0")
    .expect("acme:admin/ops@0.1.0 export");
  let greet_idx = instance
    .get_export_index(&mut store, Some(&admin_iface), "format-greeting")
    .expect("format-greeting export");
  let greet_fn = instance.get_func(&mut store, greet_idx).expect("format-greeting func");
  let mut results = [Val::Bool(false)];
  greet_fn
    .call(&mut store, &[Val::String("calcit".to_owned())], &mut results)
    .expect("call acme:admin/ops#format-greeting");
  assert_eq!(results[0], Val::String("hello:calcit".to_owned()));
  assert_eq!(
    store.data().logs,
    vec![
      ("info".to_owned(), "http".to_owned(), "/health".to_owned()),
      ("info".to_owned(), "admin-ops".to_owned(), "calcit".to_owned()),
    ]
  );

  // 3. Negative check: exporting a reserved `wasi:http/*` interface in `--world http` fails with E_WASI_HTTP.
  let bad_reserved = work.path().join("bad-reserved-export.cirru");
  fs::write(
    &bad_reserved,
    fs::read_to_string(&snap_path)
      .expect("read hybrid snap")
      .replace("|acme:admin/ops@0.1.0", "|wasi:http/extra@0.2.0"),
  )
  .expect("write bad-reserved-export");
  let res = calcit_raw(&[bad_reserved.to_str().expect("utf8 path"), "wasi", "--world", "http", "--check-only"]);
  assert!(!res.status.success(), "expected reserved wasi:http export to fail");
  let err = String::from_utf8_lossy(&res.stderr);
  assert!(
    err.contains("E_WASI_HTTP") && err.contains("reserved WASI HTTP export interface"),
    "{err}"
  );

  // 4. Negative check: exporting an interface already imported in the same world fails with E_COMPONENT_IR_CONTRACT.
  let bad_collision = work.path().join("bad-collision-export.cirru");
  fs::write(
    &bad_collision,
    fs::read_to_string(&snap_path)
      .expect("read hybrid snap")
      .replace("|acme:admin/ops@0.1.0", "|wasi:logging/logging@0.1.0-draft"),
  )
  .expect("write bad-collision-export");
  let res = calcit_raw(&[
    bad_collision.to_str().expect("utf8 path"),
    "wasi",
    "--world",
    "http",
    "--check-only",
  ]);
  assert!(!res.status.success(), "expected import/export interface collision to fail");
  let err = String::from_utf8_lossy(&res.stderr);
  assert!(err.contains("E_COMPONENT_IR_CONTRACT") && err.contains("also imported"), "{err}");
}

#[test]
fn wasi_world_component_packages_standalone_top_level_and_named_exports_with_negative_checks() {
  use wasmtime::component::{Component, Val};
  use wasmtime::{Config, Engine, Store};

  let work = tempfile::tempdir().expect("tempdir");
  let snap_path = work.path().join("standalone-component.cirru");
  fs::write(
    &snap_path,
    r#"
{} (:about "|Standalone --world component exporting top-level + named WIT interfaces and importing standard WASI capabilities")
  :package |worker
  :entries $ {}
    :default $ {} (:description "|standalone worker component") (:init-fn 'worker.main/main!) (:mode :native) (:reload-fn 'worker.main/reload!) (:target :wasm)
      :feature-policy $ {} (:ambient-io :error) (:dynamic :error) (:global-state :error) (:trap :error)
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'worker.main $ %{} 'FileEntry
      :defs $ {}
        'Level $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum Level (:trace) (:debug) (:info) (:warn) (:error) (:critical)
          :examples $ []
          :schema $ quote EnumDef
        'TaskInput $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct TaskInput (:id UInt64) (:label String)
          :examples $ []
          :schema $ quote StructDef
        'TaskSummary $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct TaskSummary (:id UInt64) (:summary String)
          :examples $ []
          :schema $ quote StructDef
        'host-log $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-import host-log (level context message) |wasi:logging/logging@0.1.0-draft |log
          :examples $ []
          :schema $ quote $ Fn Level String String (-> Unit)
        'unused-import $ %{} 'CodeEntry (:doc "|Unreferenced import that must be pruned from the emitted Component")
          :code $ quote $ defwasm-import unused-import (x) |acme:unused/hooks@0.1.0 |ping
          :examples $ []
          :schema $ quote $ Fn String (-> Bool)
        'summarize-task $ %{} 'CodeEntry (:doc "|Top-level world export taking and returning nominal records with UInt64")
          :code $ quote $ defwasm-export summarize-task (input)
            let
                label (:label input)
                _ (host-log (Level :info) |task label)
              TaskSummary :id (:id input) :summary (str |done: label)
          :examples $ []
          :schema $ quote $ Fn TaskInput (-> TaskSummary)
        'health-check $ %{} 'CodeEntry (:doc "|Named WIT interface export")
          :code $ quote $ defwasm-export health-check (probe)
            let
                _ (host-log (Level :debug) |health probe)
              str |ok: probe
          :examples $ []
          :ffi $ {} (:wasm $ {} (:interface |acme:worker/ops@0.1.0) (:symbol |health-check))
          :schema $ quote $ Fn String (-> String)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'reload! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns worker.main
"#,
  )
  .expect("write standalone-component snapshot");
  let snap_str = snap_path.to_str().expect("utf8 snap path");

  // 1. Direct `--world component --output` produces a byte-deterministic, validated Component.
  let comp_a = work.path().join("worker-a.wasm");
  let comp_b = work.path().join("worker-b.wasm");
  for out_path in [&comp_a, &comp_b] {
    let build = calcit_raw(&[
      snap_str,
      "wasi",
      "--world",
      "component",
      "--output",
      out_path.to_str().expect("utf8 out path"),
    ]);
    assert!(
      build.status.success(),
      "--world component build failed:\n{}\n{}",
      String::from_utf8_lossy(&build.stdout),
      String::from_utf8_lossy(&build.stderr)
    );
  }
  let bytes_a = fs::read(&comp_a).expect("read worker-a.wasm");
  let bytes_b = fs::read(&comp_b).expect("read worker-b.wasm");
  assert_eq!(bytes_a, bytes_b, "--world component output must be byte-deterministic");
  assert!(wasmparser::Parser::is_component(&bytes_a));

  let mut config = Config::new();
  config.wasm_component_model(true);
  let engine = Engine::new(&config).expect("engine");
  let component = Component::new(&engine, &bytes_a).expect("compile standalone component");
  let comp_ty = component.component_type();
  let imports: Vec<&str> = comp_ty.imports(&engine).map(|(n, _)| n).collect();
  let exports: Vec<&str> = comp_ty.exports(&engine).map(|(n, _)| n).collect();
  assert!(
    imports.contains(&"wasi:logging/logging@0.1.0-draft"),
    "missing wasi:logging import in {imports:?}"
  );
  assert!(
    !imports.contains(&"acme:unused/hooks@0.1.0"),
    "unused defwasm-import must be pruned: {imports:?}"
  );
  assert!(
    exports.contains(&"summarize-task") && exports.contains(&"acme:worker/ops@0.1.0"),
    "missing expected exports in {exports:?}"
  );

  // Execute both the top-level world function and the named WIT interface function in Wasmtime.
  let mut linker: wasmtime::component::Linker<cloud_native_wit_host::CloudHostState> = wasmtime::component::Linker::new(&engine);
  cloud_native_wit_host::add_all_to_linker(&mut linker).expect("link host");
  let mut store = Store::new(&engine, cloud_native_wit_host::CloudHostState::default());
  let instance = linker
    .instantiate(&mut store, &component)
    .expect("instantiate standalone component");

  let summarize_idx = instance
    .get_export_index(&mut store, None, "summarize-task")
    .expect("summarize-task export");
  let summarize_fn = instance.get_func(&mut store, summarize_idx).expect("summarize-task func");
  let wide_id: u64 = 42_000_000_007; // > u32::MAX, within 2^53 - 1 Component safe-integer range
  let input_val = Val::Record(vec![
    ("id".to_owned(), Val::U64(wide_id)),
    ("label".to_owned(), Val::String("build".to_owned())),
  ]);
  let mut sum_res = [Val::Bool(false)];
  summarize_fn
    .call(&mut store, &[input_val], &mut sum_res)
    .expect("call summarize-task");
  assert_eq!(
    sum_res[0],
    Val::Record(vec![
      ("id".to_owned(), Val::U64(wide_id)),
      ("summary".to_owned(), Val::String("done:build".to_owned())),
    ])
  );

  let ops_iface = instance
    .get_export_index(&mut store, None, "acme:worker/ops@0.1.0")
    .expect("acme:worker/ops@0.1.0 export");
  let health_idx = instance
    .get_export_index(&mut store, Some(&ops_iface), "health-check")
    .expect("health-check export");
  let health_fn = instance.get_func(&mut store, health_idx).expect("health-check func");
  let mut health_res = [Val::Bool(false)];
  health_fn
    .call(&mut store, &[Val::String("ready".to_owned())], &mut health_res)
    .expect("call health-check");
  assert_eq!(health_res[0], Val::String("ok:ready".to_owned()));
  assert_eq!(
    store.data().logs,
    vec![
      ("info".to_owned(), "task".to_owned(), "build".to_owned()),
      ("debug".to_owned(), "health".to_owned(), "ready".to_owned()),
    ]
  );

  // 2. `--world component --emit-core` emits a valid core WASM module.
  let core_out = work.path().join("worker-core.wasm");
  let core_build = calcit_raw(&[
    snap_str,
    "wasi",
    "--world",
    "component",
    "--emit-core",
    "--output",
    core_out.to_str().expect("utf8 core path"),
  ]);
  assert!(
    core_build.status.success(),
    "--world component --emit-core failed:\n{}\n{}",
    String::from_utf8_lossy(&core_build.stdout),
    String::from_utf8_lossy(&core_build.stderr)
  );
  let core_bytes = fs::read(&core_out).expect("read worker-core.wasm");
  assert!(wasmparser::Parser::is_core_wasm(&core_bytes), "expected core WASM from --emit-core");

  // 3. CLI flag boundary errors: `--boundary native` and `--wasi-version` are rejected cleanly.
  let bad_boundary = calcit_raw(&[snap_str, "wasi", "--world", "component", "--boundary", "native", "--check-only"]);
  assert!(!bad_boundary.status.success());
  assert!(String::from_utf8_lossy(&bad_boundary.stderr).contains("E_WASI_COMMAND"));

  let bad_ver = calcit_raw(&[snap_str, "wasi", "--world", "component", "--wasi-version", "0.2.0", "--check-only"]);
  assert!(!bad_ver.status.success());
  assert!(String::from_utf8_lossy(&bad_ver.stderr).contains("E_WASI_COMMAND"));

  // 4. Negative check: zero `defwasm-export` definitions fails with E_COMPONENT_IR_CONTRACT.
  let no_export_snap = work.path().join("no-export.cirru");
  fs::write(
    &no_export_snap,
    r#"
{} (:about "|no exports")
  :package |empty
  :entries $ {}
    :default $ {} (:description "|empty") (:init-fn 'empty.main/main!) (:mode :native) (:reload-fn 'empty.main/reload!) (:target :wasm)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'empty.main $ %{} 'FileEntry
      :defs $ {}
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'reload! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns empty.main
"#,
  )
  .expect("write no-export snapshot");
  let no_export_res = calcit_raw(&[
    no_export_snap.to_str().expect("utf8 path"),
    "wasi",
    "--world",
    "component",
    "--check-only",
  ]);
  assert!(!no_export_res.status.success());
  let no_export_err = String::from_utf8_lossy(&no_export_res.stderr);
  assert!(
    no_export_err.contains("E_COMPONENT_IR_CONTRACT") && no_export_err.contains("at least one `defwasm-export`"),
    "{no_export_err}"
  );

  // 5. Negative check: ambient host IO (`println`) in `--world component` fails with E_WASM_CAPABILITY.
  let ambient_snap = work.path().join("ambient-io.cirru");
  fs::write(
    &ambient_snap,
    r#"
{} (:about "|ambient IO in --world component")
  :package |amb
  :entries $ {}
    :default $ {} (:description "|amb") (:init-fn 'amb.main/main!) (:mode :native) (:reload-fn 'amb.main/reload!) (:target :wasm)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'amb.main $ %{} 'FileEntry
      :defs $ {}
        'say-hi $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export say-hi (msg)
            do (println msg) &unit
          :examples $ []
          :schema $ quote $ Fn String (-> Unit)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'reload! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns amb.main
"#,
  )
  .expect("write ambient-io snapshot");
  let ambient_res = calcit_raw(&[
    ambient_snap.to_str().expect("utf8 path"),
    "wasi",
    "--world",
    "component",
    "--check-only",
  ]);
  assert!(!ambient_res.status.success());
  let ambient_err = String::from_utf8_lossy(&ambient_res.stderr);
  assert!(
    ambient_err.contains("E_WASM_CAPABILITY") && ambient_err.contains("`println`"),
    "{ambient_err}"
  );

  // 6. Negative check: non-WIT `defwasm-import` without `--emit-core` fails with E_WASM_CAPABILITY.
  let non_wit_snap = work.path().join("non-wit-import.cirru");
  fs::write(
    &non_wit_snap,
    fs::read_to_string(&snap_path)
      .expect("read standalone snap")
      .replace("|acme:unused/hooks@0.1.0", "|env"),
  )
  .expect("write non-wit-import");
  let non_wit_res = calcit_raw(&[
    non_wit_snap.to_str().expect("utf8 path"),
    "wasi",
    "--world",
    "component",
    "--check-only",
  ]);
  assert!(!non_wit_res.status.success());
  let non_wit_err = String::from_utf8_lossy(&non_wit_res.stderr);
  assert!(
    non_wit_err.contains("E_WASM_CAPABILITY") && non_wit_err.contains("non-WIT WASM import"),
    "{non_wit_err}"
  );
}

#[test]
fn wasi_http_upstream_supports_full_rest_methods_put_delete_patch_head_options() {
  use std::sync::atomic::{AtomicBool, Ordering};

  let Some(wasmtime_cli) = require_wasmtime_cli() else {
    eprintln!("skipping live Wasmtime full REST upstream test: `wasmtime` CLI not found");
    return;
  };
  if TcpListener::bind("127.0.0.1:0").is_err() {
    eprintln!("skipping live Wasmtime full REST upstream test: localhost TCP bind blocked");
    return;
  }

  let work_dir = tempfile::tempdir().expect("tempdir for full REST upstream");
  let snap_path = work_dir.path().join("calcit.cirru");
  fs::write(
    &snap_path,
    r#"
{} (:about "|Full 7-method REST upstream fixture")
  :package |rest
  :entries $ {}
    :default $ {} (:description "|http") (:init-fn 'rest.main/handle) (:mode :native) (:reload-fn 'rest.main/reload!) (:target :wasm)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'rest.main $ %{} 'FileEntry
      :defs $ {}
        'UpstreamMethod $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum UpstreamMethod (:get) (:post) (:put) (:delete) (:patch) (:head) (:options)
          :examples $ []
          :schema $ quote EnumDef
        'UpstreamHeader $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct UpstreamHeader (:name String) (:value Buffer)
          :examples $ []
          :schema $ quote StructDef
        'UpstreamResp $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct UpstreamResp (:body Buffer)
            :headers $ List rest.main/UpstreamHeader
            :status UInt16
          :examples $ []
          :schema $ quote StructDef
        'UpstreamErr $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum UpstreamErr (:capability-denied) (:deadline) (:invalid-limit) (:invalid-target) (:request-too-large) (:response-too-large) (:transport String)
          :examples $ []
          :schema $ quote EnumDef
        'send-with-headers $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-import send-with-headers (method path headers body timeout-ms max-bytes) |calcit:http/upstream@0.1.0 |send-with-headers
          :examples $ []
          :schema $ quote $ Fn rest.main/UpstreamMethod String (List rest.main/UpstreamHeader) Buffer UInt32 UInt32 (-> (Result rest.main/UpstreamResp rest.main/UpstreamErr))
        'send-to $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-import send-to (upstream method path headers body timeout-ms max-bytes) |calcit:http/upstream@0.1.0 |send-to
          :examples $ []
          :schema $ quote $ Fn String rest.main/UpstreamMethod String (List rest.main/UpstreamHeader) Buffer UInt32 UInt32 (-> (Result rest.main/UpstreamResp rest.main/UpstreamErr))
        'find-header-text $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn find-header-text (hdrs target)
            foldl hdrs | $ fn (acc h)
              fn-type $ Fn String rest.main/UpstreamHeader (-> String)
              if (= (:name h) target)
                match (.to-utf8 (:value h))
                  (:ok s) s
                  (:err _) acc
                , acc
          :examples $ []
          :schema $ quote $ Fn (List rest.main/UpstreamHeader) String (-> String)
        'handle $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn handle (req)
            let
                verb $ match (:method req)
                  (:put) (UpstreamMethod :put)
                  (:delete) (UpstreamMethod :delete)
                  (:patch) (UpstreamMethod :patch)
                  (:head) (UpstreamMethod :head)
                  (:options) (UpstreamMethod :options)
                  (:post) (UpstreamMethod :post)
                  _ (UpstreamMethod :get)
                payload $ match (:body req)
                  (:bytes b) b
                  (:text s) (.to-utf8-bytes s)
                  (:empty) (&buffer)
                timeout $ match (number->uint32 5000)
                  (:ok n) n
                  (:err e) (raise e)
                limit $ match (number->uint32 65536)
                  (:ok n) n
                  (:err e) (raise e)
                hdrs $ [] (UpstreamHeader :name |x-trace :value (.to-utf8-bytes |rest-v1))
                res $ if (.starts-with? (:path req) |/named/)
                  send-to |primary verb (:path req) hdrs payload timeout limit
                  send-with-headers verb (:path req) hdrs payload timeout limit
              match res
                (:ok up)
                  let
                      seen-verb $ find-header-text (:headers up) |x-seen-method
                      seen-allow $ find-header-text (:headers up) |allow
                      out-hdrs $ []
                        HttpHeader :name |x-upstream-method :value seen-verb
                        HttpHeader :name |x-upstream-allow :value seen-allow
                        HttpHeader :name |x-upstream-body-len :value (str (&buffer:count (:body up)))
                    Result :ok $ HttpResponse :status (:status up) :headers out-hdrs :body (HttpBody :bytes (:body up))
                (:err _)
                  Result :ok $ HttpResponse :status 502 :headers ([]) :body (HttpBody :text |upstream-failed)
          :examples $ []
          :schema $ quote $ Fn HttpRequest (-> (Result HttpResponse String))
        'reload! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns rest.main
"#,
  )
  .expect("write REST upstream snapshot");

  let emit_dir = tempfile::tempdir().expect("emit dir");
  let built = calcit(&[snap_path.to_str().unwrap(), "wasi", "--world", "http"], emit_dir.path());
  assert!(
    built.status.success(),
    "build failed:\n{}\n{}",
    String::from_utf8_lossy(&built.stdout),
    String::from_utf8_lossy(&built.stderr)
  );
  let wasm_path = emit_dir.path().join("program.wasm");

  // Spawn mock REST upstream server recording HTTP verb, path, and request body!
  let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock REST server");
  let upstream_addr = listener.local_addr().expect("local_addr");
  listener.set_nonblocking(true).expect("nonblocking");
  let stop = Arc::new(AtomicBool::new(false));
  let stop_bg = Arc::clone(&stop);
  let upstream_thread = thread::spawn(move || {
    while !stop_bg.load(Ordering::Relaxed) {
      match listener.accept() {
        Ok((mut stream, _)) => {
          let _ = stream.set_nonblocking(false);
          let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
          let mut buf = Vec::new();
          let mut tmp = [0u8; 4096];
          let mut header_end = None;
          while header_end.is_none() {
            match stream.read(&mut tmp) {
              Ok(0) | Err(_) => break,
              Ok(n) => {
                buf.extend_from_slice(&tmp[..n]);
                header_end = buf.windows(4).position(|w| w == b"\r\n\r\n").map(|p| p + 4);
              }
            }
          }
          let Some(end) = header_end else { continue };
          let head = String::from_utf8_lossy(&buf[..end]).to_string();
          let mut lines = head.split("\r\n");
          let req_line = lines.next().unwrap_or_default();
          let mut parts = req_line.split_whitespace();
          let verb = parts.next().unwrap_or_default().to_owned();
          let path = parts.next().unwrap_or_default().to_owned();

          let mut content_len = 0usize;
          let mut chunked = false;
          for line in lines {
            if let Some((k, v)) = line.split_once(':') {
              if k.trim().eq_ignore_ascii_case("content-length") {
                content_len = v.trim().parse().unwrap_or(0);
              } else if k.trim().eq_ignore_ascii_case("transfer-encoding") && v.to_ascii_lowercase().contains("chunked") {
                chunked = true;
              }
            }
          }
          let req_body = if chunked {
            let mut decoded = Vec::new();
            let mut pos = end;
            loop {
              while buf[pos..].windows(2).position(|w| w == b"\r\n").is_none() {
                match stream.read(&mut tmp) {
                  Ok(0) | Err(_) => break,
                  Ok(n) => buf.extend_from_slice(&tmp[..n]),
                }
              }
              let Some(rel) = buf[pos..].windows(2).position(|w| w == b"\r\n") else {
                break;
              };
              let sz_str = String::from_utf8_lossy(&buf[pos..pos + rel]);
              let sz = usize::from_str_radix(sz_str.trim(), 16).unwrap_or(0);
              pos += rel + 2;
              while buf.len() < pos + sz + 2 {
                match stream.read(&mut tmp) {
                  Ok(0) | Err(_) => break,
                  Ok(n) => buf.extend_from_slice(&tmp[..n]),
                }
              }
              if sz == 0 {
                break;
              }
              decoded.extend_from_slice(&buf[pos..pos + sz]);
              pos += sz + 2;
            }
            decoded
          } else {
            while buf.len() < end + content_len {
              match stream.read(&mut tmp) {
                Ok(0) | Err(_) => break,
                Ok(n) => buf.extend_from_slice(&tmp[..n]),
              }
            }
            buf[end..(end + content_len).min(buf.len())].to_vec()
          };

          let echo_payload = format!("{verb}:{path}:{}", String::from_utf8_lossy(&req_body));
          let wire_resp = if verb == "HEAD" {
            format!(
              "HTTP/1.1 200 OK\r\nx-seen-method: HEAD\r\nallow: GET, POST, PUT, DELETE, PATCH, HEAD, OPTIONS\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
              echo_payload.len()
            )
            .into_bytes()
          } else {
            let mut resp = format!(
              "HTTP/1.1 200 OK\r\nx-seen-method: {verb}\r\nallow: GET, POST, PUT, DELETE, PATCH, HEAD, OPTIONS\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
              echo_payload.len()
            )
            .into_bytes();
            resp.extend_from_slice(echo_payload.as_bytes());
            resp
          };
          let _ = stream.write_all(&wire_resp);
          let _ = stream.flush();
        }
        Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => thread::sleep(Duration::from_millis(10)),
        Err(_) => break,
      }
    }
  });

  let single_env = format!("CALCIT_HTTP_UPSTREAM=http://{upstream_addr}");
  let multi_env = format!("CALCIT_HTTP_UPSTREAMS=primary=http://{upstream_addr}");
  let (mut server, proxy_addr) =
    spawn_wasmtime_serve_ephemeral(&wasmtime_cli, &wasm_path, &["-Scli=y", "--env", &single_env, "--env", &multi_env]);

  let send_raw = |child: &mut Child, method: &str, path: &str, body: &[u8]| -> (String, Vec<u8>) {
    let mut req = format!(
      "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
      body.len()
    )
    .into_bytes();
    req.extend_from_slice(body);
    let mut s = connect_with_retry(child, proxy_addr);
    s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    s.write_all(&req).unwrap();
    s.flush().unwrap();
    let mut resp = Vec::new();
    s.read_to_end(&mut resp).unwrap();
    let split = resp.windows(4).position(|w| w == b"\r\n\r\n").expect("HTTP header end");
    (String::from_utf8_lossy(&resp[..split]).to_string(), resp[split + 4..].to_vec())
  };

  // 1. PUT with payload via `send-to`
  let (put_head, put_body) = send_raw(&mut server.0, "PUT", "/named/items/42", b"{\"name\":\"widget\"}");
  assert!(put_head.starts_with("HTTP/1.1 200"), "PUT head: {put_head}");
  assert!(put_head.to_ascii_lowercase().contains("x-upstream-method: put"), "{put_head}");
  assert!(
    String::from_utf8_lossy(&put_body).contains("PUT:/named/items/42:{\"name\":\"widget\"}"),
    "PUT body: {:?}",
    String::from_utf8_lossy(&put_body)
  );

  // 2. PATCH with payload via `send-with-headers`
  let (patch_head, patch_body) = send_raw(&mut server.0, "PATCH", "/items/42", b"{\"qty\":7}");
  assert!(patch_head.starts_with("HTTP/1.1 200"), "PATCH head: {patch_head}");
  assert!(patch_head.to_ascii_lowercase().contains("x-upstream-method: patch"), "{patch_head}");
  assert!(
    String::from_utf8_lossy(&patch_body).contains("PATCH:/items/42:{\"qty\":7}"),
    "PATCH body: {:?}",
    String::from_utf8_lossy(&patch_body)
  );

  // 3. DELETE with empty body AND DELETE with payload via `send-to`
  let (del_empty_head, del_empty_body) = send_raw(&mut server.0, "DELETE", "/named/items/42", b"");
  assert!(del_empty_head.starts_with("HTTP/1.1 200"), "DELETE head: {del_empty_head}");
  assert!(
    String::from_utf8_lossy(&del_empty_body).contains("DELETE:/named/items/42:"),
    "DELETE empty body: {:?}",
    String::from_utf8_lossy(&del_empty_body)
  );
  let (_, del_payload_body) = send_raw(&mut server.0, "DELETE", "/named/items/batch", b"[1,2]");
  assert!(
    String::from_utf8_lossy(&del_payload_body).contains("DELETE:/named/items/batch:[1,2]"),
    "DELETE payload body: {:?}",
    String::from_utf8_lossy(&del_payload_body)
  );

  // 4. HEAD via `send-to` (empty request body, zero upstream response bytes, headers preserved!)
  let (head_hdrs, head_body) = send_raw(&mut server.0, "HEAD", "/named/items/42", b"");
  assert!(head_hdrs.starts_with("HTTP/1.1 200"), "HEAD hdrs: {head_hdrs}");
  assert!(head_hdrs.to_ascii_lowercase().contains("x-upstream-method: head"), "{head_hdrs}");
  assert!(head_hdrs.to_ascii_lowercase().contains("x-upstream-body-len: 0"), "{head_hdrs}");
  assert!(
    head_body.is_empty(),
    "HEAD response must carry empty body, got {} bytes",
    head_body.len()
  );

  // 5. OPTIONS via `send-with-headers` (empty request body, Allow header preserved!)
  let (opt_hdrs, opt_body) = send_raw(&mut server.0, "OPTIONS", "/items/42", b"");
  assert!(opt_hdrs.starts_with("HTTP/1.1 200"), "OPTIONS hdrs: {opt_hdrs}");
  assert!(opt_hdrs.to_ascii_lowercase().contains("x-upstream-method: options"), "{opt_hdrs}");
  assert!(
    opt_hdrs
      .to_ascii_lowercase()
      .contains("x-upstream-allow: get, post, put, delete, patch, head, options"),
    "{opt_hdrs}"
  );
  assert!(String::from_utf8_lossy(&opt_body).contains("OPTIONS:/items/42:"));

  stop.store(true, Ordering::Relaxed);
  let _ = upstream_thread.join();
}
