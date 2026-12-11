use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use wasmtime::component::Component;
use wasmtime::{Config, Engine};

struct ChildGuard(Child);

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

fn parse_serving_addr(line: &str) -> Option<SocketAddr> {
  for marker in ["http://", "https://"] {
    if let Some(rest) = line.split(marker).nth(1) {
      let addr_str = rest
        .split(|c: char| c.is_whitespace() || matches!(c, '/' | ',' | ';' | ')' | ']'))
        .next()?;
      if let Ok(addr) = addr_str.parse::<SocketAddr>() {
        return Some(addr);
      }
    }
  }
  None
}

fn spawn_wasmtime_serve_ephemeral(wasmtime_cli: &Path, wasm_path: &Path) -> (ChildGuard, SocketAddr) {
  let mut cmd = Command::new(wasmtime_cli);
  cmd.arg("serve");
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

fn connect_with_retry(child: &mut Child, addr: SocketAddr) -> TcpStream {
  let deadline = Instant::now() + Duration::from_secs(10);
  loop {
    if let Some(status) = child.try_wait().expect("poll wasmtime serve") {
      panic!("wasmtime serve exited early ({status})");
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

fn send_http(child: &mut Child, addr: SocketAddr, method: &str, path: &str, body: &[u8]) -> HttpReply {
  let mut raw = format!(
    "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
    body.len()
  )
  .into_bytes();
  raw.extend_from_slice(body);

  let mut stream = connect_with_retry(child, addr);
  stream.set_read_timeout(Some(Duration::from_secs(30))).expect("set read timeout");
  stream.set_write_timeout(Some(Duration::from_secs(30))).expect("set write timeout");
  let _ = stream.write_all(&raw);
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
  thread::sleep(Duration::from_millis(20));

  let header_end = response
    .windows(4)
    .position(|w| w == b"\r\n\r\n")
    .unwrap_or_else(|| panic!("invalid HTTP response: {:?}", String::from_utf8_lossy(&response)));
  let head_text = std::str::from_utf8(&response[..header_end]).expect("UTF-8 HTTP response head");
  let raw_body = &response[header_end + 4..];

  let mut lines = head_text.split("\r\n");
  let status_line = lines.next().expect("HTTP status line");
  let status = status_line
    .split_whitespace()
    .nth(1)
    .and_then(|code| code.parse::<u16>().ok())
    .unwrap_or_else(|| panic!("unexpected HTTP status line: {status_line:?}"));

  let mut is_chunked = false;
  let mut content_length = None;
  for line in lines {
    if let Some((name, value)) = line.split_once(':') {
      let lower_name = name.trim().to_ascii_lowercase();
      let trimmed_val = value.trim();
      if lower_name == "transfer-encoding" && trimmed_val.to_ascii_lowercase().contains("chunked") {
        is_chunked = true;
      } else if lower_name == "content-length" {
        content_length = trimmed_val.parse::<usize>().ok();
      }
    }
  }

  let body = if is_chunked {
    decode_chunked_bytes(raw_body)
  } else if let Some(len) = content_length {
    assert_eq!(raw_body.len(), len, "body length mismatch");
    raw_body.to_vec()
  } else {
    raw_body.to_vec()
  };
  HttpReply { status, body }
}

const STREAMING_HTTP_SNAPSHOT: &str = r#"
{}
  :about "|WASI HTTP streaming integration fixture"
  :package |app
  :entries $ {} $ :default
    {} (:description "|Streaming HTTP handler") (:init-fn 'app.main/handle) (:mode :native) (:reload-fn 'app.main/reload!) (:target :wasm)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'app.main
    %{} 'FileEntry
      :defs $ {}
        '*bytes $ %{} 'CodeEntry (:doc "|Accumulated bytes in current stream.")
          :code $ quote $ defref *bytes 0
          :examples $ []
          :schema $ quote $ Ref Number
        '*chunks $ %{} 'CodeEntry (:doc "|Accumulated chunk count in current stream.")
          :code $ quote $ defref *chunks 0
          :examples $ []
          :schema $ quote $ Ref Number
        '*first-ok $ %{} 'CodeEntry (:doc "|Tracks whether chunk bytes match expected UTF-8 text.")
          :code $ quote $ defref *first-ok 0
          :examples $ []
          :schema $ quote $ Ref Number
        '*hits $ %{} 'CodeEntry (:doc "|Request hit counter.")
          :code $ quote $ defref *hits 0
          :examples $ []
          :schema $ quote $ Ref Number
        'on-chunk $ %{} 'CodeEntry (:doc "|Accumulate chunk stats and continue reading.")
          :code $ quote $ defn on-chunk (chunk)
            reset! *bytes (&+ @*bytes (&buffer:count chunk))
            reset! *chunks (&+ @*chunks 1)
            when (&= chunk (&buffer 1 2 3 4))
              reset! *first-ok 1
            , true
          :examples $ []
          :schema $ quote $ Fn Buffer (-> Bool) (:features :state)
        'plain-response $ %{} 'CodeEntry (:doc "|Plain text HTTP response.")
          :code $ quote $ defn plain-response (status text)
            HttpResponse :status status :headers ([] (HttpHeader :name |content-type :value "|text/plain; charset=utf-8")) :body (HttpBody :text text)
          :examples $ []
          :schema $ quote $ Fn Number String (-> HttpResponse)
        'reset-counters! $ %{} 'CodeEntry (:doc "|Reset per-request streaming accumulators.")
          :code $ quote $ defn reset-counters! ()
            reset! *bytes 0
            reset! *chunks 0
            reset! *first-ok 0
            , &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :state)
        'handle $ %{} 'CodeEntry (:doc "|Streaming WASI HTTP handler.")
          :code $ quote $ defn handle (req body-stream)
            let
                path $ :path req
                empty-req-body? $ match (:body req)
                  (:empty) true
                  _ false
              cond
                (= path |/health)
                  let
                      next-hits $ &+ @*hits 1
                    reset! *hits next-hits
                    Result :ok $ plain-response 200 (str |ok: next-hits |: empty-req-body?)
                (= path |/count)
                  do
                    reset-counters!
                    match (consume-readable-byte-stream body-stream 16 4 on-chunk)
                      (:ok _u)
                        Result :ok $ plain-response 200 (str |bytes= @*bytes |,chunks= @*chunks |,first= @*first-ok)
                      (:err err)
                        match err
                          (:total-limit) (Result :ok (plain-response 413 |total-limit))
                (= path |/stop-early)
                  do
                    reset-counters!
                    let
                        stop-at 5
                      match
                        consume-readable-byte-stream body-stream 64 4
                          fn (chunk)
                            let
                                next $ &+ @*bytes (&buffer:count chunk)
                              reset! *bytes next
                              reset! *chunks (&+ @*chunks 1)
                              < next stop-at
                        (:ok _u)
                          Result :ok $ plain-response 200 (str |stopped-bytes= @*bytes |,chunks= @*chunks)
                        (:err _err)
                          Result :ok $ plain-response 413 |total-limit
                (= path |/large)
                  do
                    reset-counters!
                    match (consume-readable-byte-stream body-stream 6291456 65536 on-chunk)
                      (:ok _u)
                        Result :ok $ plain-response 200 (str |bytes= @*bytes |,chunks= @*chunks)
                      (:err _err)
                        Result :ok $ plain-response 413 |total-limit
                (= path |/double-consume)
                  do
                    reset-counters!
                    let
                        first-res $ consume-readable-byte-stream body-stream 16 4 on-chunk
                        second-res $ consume-readable-byte-stream body-stream 16 4 on-chunk
                      match first-res
                        (:ok _u1)
                          match second-res
                            (:ok _u2)
                              Result :ok $ plain-response 200 (str |bytes= @*bytes |,chunks= @*chunks)
                            (:err _e2)
                              Result :ok $ plain-response 500 |second-err
                        (:err _e1)
                          Result :ok $ plain-response 413 |total-limit
                true
                  Result :ok $ plain-response 404 |not-found
          :examples $ []
          :schema $ quote $ Fn HttpRequest ReadableByteStream (-> (Result HttpResponse String)) (:features :state)
        'reload! $ %{} 'CodeEntry (:doc "|No-op reload.")
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'CodeEntry (:doc "|Streaming HTTP service.")
        :code $ quote $ ns app.main
        :examples $ []
        :schema $ quote Unit
"#;

#[test]
fn http_stream_component_emits_deterministically_and_validates() {
  let dir = tempfile::tempdir().expect("temp fixture dir");
  let snapshot = dir.path().join("calcit.cirru");
  fs::write(&snapshot, STREAMING_HTTP_SNAPSHOT).expect("write streaming snapshot");
  let snapshot_str = snapshot.to_str().expect("UTF-8 snapshot path");

  let check_out = calcit(&[snapshot_str, "wasi", "--world", "http", "--check-only"], dir.path());
  assert!(
    check_out.status.success(),
    "check-only failed:\nstdout: {}\nstderr: {}",
    String::from_utf8_lossy(&check_out.stdout),
    String::from_utf8_lossy(&check_out.stderr)
  );

  let emit_a = tempfile::tempdir().expect("emit dir A");
  let emit_b = tempfile::tempdir().expect("emit dir B");
  let out_a = calcit(&[snapshot_str, "wasi", "--world", "http"], emit_a.path());
  assert!(out_a.status.success(), "{}", String::from_utf8_lossy(&out_a.stderr));
  let out_b = calcit(&[snapshot_str, "wasi", "--world", "http"], emit_b.path());
  assert!(out_b.status.success(), "{}", String::from_utf8_lossy(&out_b.stderr));

  let wasm_a = fs::read(emit_a.path().join("program.wasm")).expect("read first streaming Component");
  let wasm_b = fs::read(emit_b.path().join("program.wasm")).expect("read second streaming Component");
  assert_eq!(wasm_a, wasm_b, "streaming WASI HTTP Component output must be byte-deterministic");

  let config = Config::new();
  let engine = Engine::new(&config).expect("create Wasmtime engine");
  let component = Component::new(&engine, &wasm_a).expect("valid WASI 0.2.12 streaming HTTP proxy Component");
  let component_type = component.component_type();
  let imports = component_type.imports(&engine).map(|(name, _)| name).collect::<Vec<_>>();
  assert!(imports.contains(&"wasi:io/error@0.2.12"), "imports: {imports:?}");
  assert!(imports.contains(&"wasi:io/streams@0.2.12"), "imports: {imports:?}");
  assert!(imports.contains(&"wasi:http/types@0.2.12"), "imports: {imports:?}");
  let exports = component_type.exports(&engine).map(|(name, _)| name).collect::<Vec<_>>();
  assert_eq!(exports, vec!["wasi:http/incoming-handler@0.2.12"]);
}

#[test]
fn http_stream_validation_rejects_invalid_schemas_and_bounds() {
  let dir = tempfile::tempdir().expect("temp dir");
  let out = tempfile::tempdir().expect("out dir");

  // 1. Invalid 2-arg schema (second param is String, not ReadableByteStream) -> E_WASI_HTTP_ENTRY.
  let bad_second_param = r#"
{}
  :about "|Invalid streaming schema fixture"
  :package |app
  :entries $ {} $ :default
    {} (:description "|Bad schema") (:init-fn 'app.main/handle) (:mode :native) (:reload-fn 'app.main/reload!) (:target :wasm)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'app.main
    %{} 'FileEntry
      :defs $ {}
        'handle $ %{} 'CodeEntry (:doc "|Bad second param.")
          :code $ quote $ defn handle (_req _extra)
            Result :ok $ HttpResponse :status 200 :headers ([]) :body (HttpBody :empty)
          :examples $ []
          :schema $ quote $ Fn HttpRequest String (-> (Result HttpResponse String))
        'reload! $ %{} 'CodeEntry (:doc "|No-op reload.")
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'CodeEntry (:doc "|Bad schema ns.")
        :code $ quote $ ns app.main
        :examples $ []
        :schema $ quote Unit
"#;
  let bad_schema_path = dir.path().join("bad-schema.cirru");
  fs::write(&bad_schema_path, bad_second_param).expect("write bad schema snapshot");
  let res = calcit(
    &[bad_schema_path.to_str().unwrap(), "wasi", "--world", "http", "--check-only"],
    out.path(),
  );
  assert!(!res.status.success());
  let err = String::from_utf8_lossy(&res.stderr);
  assert!(err.contains("E_WASI_HTTP_ENTRY"), "expected E_WASI_HTTP_ENTRY, got:\n{err}");

  // 2. Invalid literal bound max-total-bytes = 0 -> E_COMPONENT_STREAM_LITERAL_BOUND.
  let bad_zero_bound = STREAMING_HTTP_SNAPSHOT.replace(
    "consume-readable-byte-stream body-stream 16 4 on-chunk",
    "consume-readable-byte-stream body-stream 0 4 on-chunk",
  );
  let bad_zero_path = dir.path().join("bad-zero.cirru");
  fs::write(&bad_zero_path, bad_zero_bound).expect("write bad zero bound snapshot");
  let res = calcit(&[bad_zero_path.to_str().unwrap(), "wasi", "--world", "http"], out.path());
  assert!(!res.status.success());
  let err = String::from_utf8_lossy(&res.stderr);
  assert!(
    err.contains("E_COMPONENT_STREAM_LITERAL_BOUND"),
    "expected E_COMPONENT_STREAM_LITERAL_BOUND, got:\n{err}"
  );

  // 3. max-chunk-bytes > max-total-bytes -> E_COMPONENT_STREAM_BOUND_ORDER.
  let bad_order = STREAMING_HTTP_SNAPSHOT.replace(
    "consume-readable-byte-stream body-stream 16 4 on-chunk",
    "consume-readable-byte-stream body-stream 8 16 on-chunk",
  );
  let bad_order_path = dir.path().join("bad-order.cirru");
  fs::write(&bad_order_path, bad_order).expect("write bad order snapshot");
  let res = calcit(&[bad_order_path.to_str().unwrap(), "wasi", "--world", "http"], out.path());
  assert!(!res.status.success());
  let err = String::from_utf8_lossy(&res.stderr);
  assert!(
    err.contains("E_COMPONENT_STREAM_BOUND_ORDER"),
    "expected E_COMPONENT_STREAM_BOUND_ORDER, got:\n{err}"
  );
}

#[test]
fn http_stream_live_wasmtime_serve_bounded_early_stop_and_large_body() {
  let Some(wasmtime_cli) = require_wasmtime_cli() else {
    eprintln!("skipping live Wasmtime HTTP streaming test: `wasmtime` CLI not found");
    return;
  };

  let dir = tempfile::tempdir().expect("temp fixture dir");
  let snapshot = dir.path().join("calcit.cirru");
  fs::write(&snapshot, STREAMING_HTTP_SNAPSHOT).expect("write streaming snapshot");
  let emit_dir = tempfile::tempdir().expect("emit dir");
  let compile = calcit(&[snapshot.to_str().unwrap(), "wasi", "--world", "http"], emit_dir.path());
  assert!(compile.status.success(), "{}", String::from_utf8_lossy(&compile.stderr));
  let wasm_path = emit_dir.path().join("program.wasm");

  let (mut server, addr) = spawn_wasmtime_serve_ephemeral(&wasmtime_cli, &wasm_path);

  // 1. Unconsumed stream route: handler skips consume-readable-byte-stream, wrapper drops resources cleanly.
  let health = send_http(&mut server.0, addr, "GET", "/health", b"");
  assert_eq!(health.status, 200);
  assert_eq!(String::from_utf8_lossy(&health.body), "ok:1:true");

  // 2. Empty body stream.
  let empty = send_http(&mut server.0, addr, "POST", "/count", b"");
  assert_eq!(empty.status, 200);
  assert_eq!(String::from_utf8_lossy(&empty.body), "bytes=0,chunks=0,first=0");

  // 3. Exact max-total-bytes (16 bytes, starting with 1..=4) across >=4 chunks of <=4 bytes.
  let exact_payload: Vec<u8> = (1u8..=16u8).collect();
  let exact = send_http(&mut server.0, addr, "POST", "/count", &exact_payload);
  assert_eq!(exact.status, 200);
  let exact_text = String::from_utf8_lossy(&exact.body);
  assert!(
    exact_text.starts_with("bytes=16,chunks=") && exact_text.ends_with(",first=1"),
    "unexpected exact response: {exact_text}"
  );

  // 4. Overflow by 1 byte (17 > 16) -> StreamConsumeError :total-limit -> 413.
  let overflow_payload = vec![b'x'; 17];
  let overflow = send_http(&mut server.0, addr, "POST", "/count", &overflow_payload);
  assert_eq!(overflow.status, 413);
  assert_eq!(String::from_utf8_lossy(&overflow.body), "total-limit");

  // 5. Early stop via inline closure returning false once >= 5 bytes read out of 32 bytes.
  let stop_payload = vec![b'a'; 32];
  let stopped = send_http(&mut server.0, addr, "POST", "/stop-early", &stop_payload);
  assert_eq!(stopped.status, 200);
  let stopped_text = String::from_utf8_lossy(&stopped.body);
  assert_eq!(stopped_text, "stopped-bytes=8,chunks=2", "unexpected early stop: {stopped_text}");

  // 6. Large 5 MiB (> 4 MiB buffered limit!) body streamed in 64 KiB chunks under 8 MiB max-memory-size.
  let large_len = 5 * 1024 * 1024;
  let large_payload = vec![3u8; large_len];
  let large = send_http(&mut server.0, addr, "POST", "/large", &large_payload);
  assert_eq!(large.status, 200);
  let large_text = String::from_utf8_lossy(&large.body);
  assert!(
    large_text.starts_with(&format!("bytes={large_len},chunks=")),
    "unexpected large response: {large_text}"
  );

  // 7. Second consume on an already-exhausted stream is a safe no-op (no double-drop).
  let double_res = send_http(&mut server.0, addr, "POST", "/double-consume", b"hello");
  assert_eq!(double_res.status, 200);
  let double_text = String::from_utf8_lossy(&double_res.body);
  assert!(
    double_text.starts_with("bytes=5,chunks="),
    "unexpected double-consume response: {double_text}"
  );

  // 8. Follow-up request confirms instance reuse and resource cleanup remain healthy.
  let health2 = send_http(&mut server.0, addr, "GET", "/health", b"");
  assert_eq!(health2.status, 200);
  assert_eq!(String::from_utf8_lossy(&health2.body), "ok:2:true");
}

#[test]
fn perceus_http_stream_component_emits_deterministically_and_validates() {
  let dir = tempfile::tempdir().expect("temp fixture dir");
  let snapshot = dir.path().join("calcit.cirru");
  fs::write(&snapshot, STREAMING_HTTP_SNAPSHOT).expect("write streaming snapshot");
  let snapshot_str = snapshot.to_str().expect("UTF-8 snapshot path");

  let check_out = calcit(&[snapshot_str, "wasi", "--world", "http", "--perceus", "--check-only"], dir.path());
  assert!(
    check_out.status.success(),
    "perceus check-only failed:\nstdout: {}\nstderr: {}",
    String::from_utf8_lossy(&check_out.stdout),
    String::from_utf8_lossy(&check_out.stderr)
  );

  let emit_a = tempfile::tempdir().expect("emit dir A");
  let emit_b = tempfile::tempdir().expect("emit dir B");
  let out_a = calcit(&[snapshot_str, "wasi", "--world", "http", "--perceus"], emit_a.path());
  assert!(out_a.status.success(), "{}", String::from_utf8_lossy(&out_a.stderr));
  let out_b = calcit(&[snapshot_str, "wasi", "--world", "http", "--perceus"], emit_b.path());
  assert!(out_b.status.success(), "{}", String::from_utf8_lossy(&out_b.stderr));

  let wasm_a = fs::read(emit_a.path().join("program.wasm")).expect("read first streaming Perceus Component");
  let wasm_b = fs::read(emit_b.path().join("program.wasm")).expect("read second streaming Perceus Component");
  assert_eq!(
    wasm_a, wasm_b,
    "streaming Perceus WASI HTTP Component output must be byte-deterministic"
  );

  let config = Config::new();
  let engine = Engine::new(&config).expect("create Wasmtime engine");
  let component = Component::new(&engine, &wasm_a).expect("valid Perceus WASI 0.2.12 streaming HTTP proxy Component");
  let component_type = component.component_type();
  let imports = component_type.imports(&engine).map(|(name, _)| name).collect::<Vec<_>>();
  assert!(imports.contains(&"wasi:io/error@0.2.12"), "imports: {imports:?}");
  assert!(imports.contains(&"wasi:io/streams@0.2.12"), "imports: {imports:?}");
  assert!(imports.contains(&"wasi:http/types@0.2.12"), "imports: {imports:?}");
  let exports = component_type.exports(&engine).map(|(name, _)| name).collect::<Vec<_>>();
  assert_eq!(exports, vec!["wasi:http/incoming-handler@0.2.12"]);
}

#[test]
fn perceus_http_stream_validation_rejects_invalid_schemas_and_bounds() {
  let dir = tempfile::tempdir().expect("temp dir");
  let out = tempfile::tempdir().expect("out dir");

  let bad_second_param = r#"
{}
  :about "|Invalid streaming schema fixture"
  :package |app
  :entries $ {} $ :default
    {} (:description "|Bad schema") (:init-fn 'app.main/handle) (:mode :native) (:reload-fn 'app.main/reload!) (:target :wasm)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'app.main
    %{} 'FileEntry
      :defs $ {}
        'handle $ %{} 'CodeEntry (:doc "|Bad second param.")
          :code $ quote $ defn handle (_req _extra)
            Result :ok $ HttpResponse :status 200 :headers ([]) :body (HttpBody :empty)
          :examples $ []
          :schema $ quote $ Fn HttpRequest String (-> (Result HttpResponse String))
        'reload! $ %{} 'CodeEntry (:doc "|No-op reload.")
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'CodeEntry (:doc "|Bad schema ns.")
        :code $ quote $ ns app.main
        :examples $ []
        :schema $ quote Unit
"#;
  let bad_schema_path = dir.path().join("bad-schema.cirru");
  fs::write(&bad_schema_path, bad_second_param).expect("write bad schema snapshot");
  let res = calcit(
    &[
      bad_schema_path.to_str().unwrap(),
      "wasi",
      "--world",
      "http",
      "--perceus",
      "--check-only",
    ],
    out.path(),
  );
  assert!(!res.status.success());
  let err = String::from_utf8_lossy(&res.stderr);
  assert!(err.contains("E_WASI_HTTP_ENTRY"), "expected E_WASI_HTTP_ENTRY, got:\n{err}");

  let bad_zero_bound = STREAMING_HTTP_SNAPSHOT.replace(
    "consume-readable-byte-stream body-stream 16 4 on-chunk",
    "consume-readable-byte-stream body-stream 0 4 on-chunk",
  );
  let bad_zero_path = dir.path().join("bad-zero.cirru");
  fs::write(&bad_zero_path, bad_zero_bound).expect("write bad zero bound snapshot");
  let res = calcit(
    &[bad_zero_path.to_str().unwrap(), "wasi", "--world", "http", "--perceus"],
    out.path(),
  );
  assert!(!res.status.success());
  let err = String::from_utf8_lossy(&res.stderr);
  assert!(
    err.contains("E_COMPONENT_STREAM_LITERAL_BOUND"),
    "expected E_COMPONENT_STREAM_LITERAL_BOUND, got:\n{err}"
  );

  let bad_order = STREAMING_HTTP_SNAPSHOT.replace(
    "consume-readable-byte-stream body-stream 16 4 on-chunk",
    "consume-readable-byte-stream body-stream 8 16 on-chunk",
  );
  let bad_order_path = dir.path().join("bad-order.cirru");
  fs::write(&bad_order_path, bad_order).expect("write bad order snapshot");
  let res = calcit(
    &[bad_order_path.to_str().unwrap(), "wasi", "--world", "http", "--perceus"],
    out.path(),
  );
  assert!(!res.status.success());
  let err = String::from_utf8_lossy(&res.stderr);
  assert!(
    err.contains("E_COMPONENT_STREAM_BOUND_ORDER"),
    "expected E_COMPONENT_STREAM_BOUND_ORDER, got:\n{err}"
  );
}

#[test]
fn perceus_http_stream_live_wasmtime_serve_bounded_early_stop_and_large_body() {
  let Some(wasmtime_cli) = require_wasmtime_cli() else {
    eprintln!("skipping live Wasmtime Perceus HTTP streaming test: `wasmtime` CLI not found");
    return;
  };
  // In sandboxed environments where ephemeral localhost TCP bind is blocked (`Operation not permitted`),
  // skip cleanly unless `CALCIT_WASI_REQUIRE_LIVE_TOOLS=1` AND TCP bind is permitted.
  if std::net::TcpListener::bind("127.0.0.1:0").is_err() {
    eprintln!("skipping live `wasmtime serve` TCP test: localhost bind is blocked in current sandbox");
    return;
  }

  let dir = tempfile::tempdir().expect("temp fixture dir");
  let snapshot = dir.path().join("calcit.cirru");
  fs::write(&snapshot, STREAMING_HTTP_SNAPSHOT).expect("write streaming snapshot");
  let emit_dir = tempfile::tempdir().expect("emit dir");
  let compile = calcit(
    &[snapshot.to_str().unwrap(), "wasi", "--world", "http", "--perceus"],
    emit_dir.path(),
  );
  assert!(compile.status.success(), "{}", String::from_utf8_lossy(&compile.stderr));
  let wasm_path = emit_dir.path().join("program.wasm");

  let (mut server, addr) = spawn_wasmtime_serve_ephemeral(&wasmtime_cli, &wasm_path);

  let health = send_http(&mut server.0, addr, "GET", "/health", b"");
  assert_eq!(health.status, 200);
  assert_eq!(String::from_utf8_lossy(&health.body), "ok:1:true");

  let empty = send_http(&mut server.0, addr, "POST", "/count", b"");
  assert_eq!(empty.status, 200);
  assert_eq!(String::from_utf8_lossy(&empty.body), "bytes=0,chunks=0,first=0");

  let exact_payload: Vec<u8> = (1u8..=16u8).collect();
  let exact = send_http(&mut server.0, addr, "POST", "/count", &exact_payload);
  assert_eq!(exact.status, 200);
  let exact_text = String::from_utf8_lossy(&exact.body);
  assert!(
    exact_text.starts_with("bytes=16,chunks=") && exact_text.ends_with(",first=1"),
    "unexpected exact response: {exact_text}"
  );

  let overflow = send_http(&mut server.0, addr, "POST", "/count", &[b'x'; 17]);
  assert_eq!(overflow.status, 413);
  assert_eq!(String::from_utf8_lossy(&overflow.body), "total-limit");

  let stopped = send_http(&mut server.0, addr, "POST", "/stop-early", &[b'a'; 32]);
  assert_eq!(stopped.status, 200);
  assert_eq!(String::from_utf8_lossy(&stopped.body), "stopped-bytes=8,chunks=2");

  let large_len = 5 * 1024 * 1024;
  let large_payload = vec![3u8; large_len];
  let large = send_http(&mut server.0, addr, "POST", "/large", &large_payload);
  assert_eq!(large.status, 200);
  assert!(String::from_utf8_lossy(&large.body).starts_with(&format!("bytes={large_len},chunks=")));

  let double_res = send_http(&mut server.0, addr, "POST", "/double-consume", b"hello");
  assert_eq!(double_res.status, 200);
  assert!(String::from_utf8_lossy(&double_res.body).starts_with("bytes=5,chunks="));

  let health2 = send_http(&mut server.0, addr, "GET", "/health", b"");
  assert_eq!(health2.status, 200);
  assert_eq!(String::from_utf8_lossy(&health2.body), "ok:2:true");
}
