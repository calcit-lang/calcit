use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use calcit_bindgen::wasmtime_db::{DbConfig, HttpDbServiceRunner, InMemoryKvBackend, SqliteSqlBackend, WasmtimeDbState};
use http::Method;
use wasmtime::component::Component;
use wasmtime::{Caller, Config, Engine, Linker, Module, Store};

fn repo_root() -> &'static Path {
  Path::new(env!("CARGO_MANIFEST_DIR"))
}

fn run_calcit(home: &Path, args: &[&str]) -> Output {
  Command::new(env!("CARGO_BIN_EXE_calcit"))
    .current_dir(repo_root())
    .env("HOME", home)
    .env("NO_COLOR", "1")
    .args(["--tips-level", "none"])
    .args(args)
    .output()
    .expect("Calcit CLI should run")
}

fn find_wasmtime_cli() -> Option<PathBuf> {
  let require_live = std::env::var_os("CALCIT_WASI_REQUIRE_LIVE_TOOLS").is_some() || std::env::var_os("WASMTIME_CLI").is_some();
  let found = std::env::var_os("WASMTIME_CLI")
    .map(PathBuf::from)
    .filter(|cli| {
      Command::new(cli)
        .arg("--version")
        .output()
        .is_ok_and(|probe| probe.status.success())
    })
    .or_else(|| {
      Command::new("wasmtime")
        .arg("--version")
        .output()
        .ok()
        .filter(|probe| probe.status.success())
        .map(|_| PathBuf::from("wasmtime"))
    });
  if found.is_none() && require_live {
    panic!("CALCIT_WASI_REQUIRE_LIVE_TOOLS / WASMTIME_CLI is set, but a working `wasmtime` CLI was not found");
  }
  found
}

fn build_p3_component_engine() -> Engine {
  let mut config = Config::new();
  config.wasm_component_model(true);
  config.wasm_component_model_async(true);
  config.wasm_component_model_async_stackful(true);
  config.wasm_component_model_more_async_builtins(true);
  Engine::new(&config).expect("Wasmtime P3 Component engine")
}

struct ChildGuard(Child);

impl Drop for ChildGuard {
  fn drop(&mut self) {
    let _ = self.0.kill();
    let _ = self.0.wait();
  }
}

fn parse_serving_addr(line: &str) -> Option<SocketAddr> {
  let rest = line.split("Serving HTTP on http://").nth(1)?;
  rest.trim().trim_end_matches('/').parse::<SocketAddr>().ok()
}

fn spawn_wasmtime_serve(wasmtime_cli: &Path, wasm_path: &Path) -> (ChildGuard, SocketAddr) {
  let mut cmd = Command::new(wasmtime_cli);
  cmd.args([
    "serve",
    "--addr",
    "127.0.0.1:0",
    "--max-instance-reuse-count",
    "128",
    "--idle-instance-timeout",
    "60s",
    "-W",
    "max-memory-size=8388608",
  ]);
  cmd.arg(wasm_path);
  cmd.stdout(Stdio::piped());
  cmd.stderr(Stdio::piped());

  let mut guard = ChildGuard(cmd.spawn().expect("spawn wasmtime serve"));
  let stderr = guard.0.stderr.take().expect("piped stderr");
  let captured = Arc::new(Mutex::new(String::new()));
  let captured_bg = Arc::clone(&captured);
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
            if let Ok(mut b) = captured_bg.lock() {
              b.push_str(&line);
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
  loop {
    let rem = deadline.saturating_duration_since(Instant::now());
    assert!(
      !rem.is_zero(),
      "timed out waiting for `wasmtime serve`; stderr:\n{}",
      captured.lock().unwrap()
    );
    match rx.recv_timeout(rem.min(Duration::from_millis(50))) {
      Ok(addr) => return (guard, addr),
      Err(mpsc::RecvTimeoutError::Timeout) => {
        if let Some(st) = guard.0.try_wait().expect("poll wasmtime serve") {
          panic!("wasmtime serve exited early ({st}); stderr:\n{}", captured.lock().unwrap());
        }
      }
      Err(mpsc::RecvTimeoutError::Disconnected) => {
        panic!("wasmtime serve closed stderr early:\n{}", captured.lock().unwrap());
      }
    }
  }
}

fn send_http_request(addr: SocketAddr, method: &str, path: &str, body: &[u8]) -> (u16, Vec<(String, String)>, String) {
  let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(5)).expect("connect to wasmtime serve");
  stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
  stream.set_write_timeout(Some(Duration::from_secs(5))).unwrap();
  let req_head = format!(
    "{method} {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
    body.len()
  );
  stream.write_all(req_head.as_bytes()).unwrap();
  if !body.is_empty() {
    stream.write_all(body).unwrap();
  }
  stream.flush().unwrap();

  let mut raw = Vec::new();
  stream.read_to_end(&mut raw).unwrap();
  drop(stream);

  let split = raw
    .windows(4)
    .position(|w| w == b"\r\n\r\n")
    .expect("HTTP response header separator");
  let head_str = std::str::from_utf8(&raw[..split]).expect("UTF-8 HTTP header");
  let mut lines = head_str.split("\r\n");
  let status_line = lines.next().expect("status line");
  let status: u16 = status_line
    .split_whitespace()
    .nth(1)
    .expect("status code")
    .parse()
    .expect("u16 status");
  let mut headers = Vec::new();
  let mut is_chunked = false;
  for l in lines {
    if let Some((k, v)) = l.split_once(':') {
      let kn = k.trim().to_ascii_lowercase();
      let vn = v.trim().to_owned();
      if kn == "transfer-encoding" && vn.to_ascii_lowercase().contains("chunked") {
        is_chunked = true;
      }
      headers.push((kn, vn));
    }
  }
  let raw_body = &raw[split + 4..];
  let decoded_body = if is_chunked {
    let mut rest = raw_body;
    let mut out = Vec::new();
    loop {
      let p = rest.windows(2).position(|w| w == b"\r\n").expect("chunk CRLF");
      let sz = usize::from_str_radix(std::str::from_utf8(&rest[..p]).unwrap().trim(), 16).unwrap();
      rest = &rest[p + 2..];
      if sz == 0 {
        break;
      }
      out.extend_from_slice(&rest[..sz]);
      rest = &rest[sz + 2..];
    }
    out
  } else {
    raw_body.to_vec()
  };
  (status, headers, String::from_utf8(decoded_body).expect("UTF-8 HTTP body"))
}

#[test]
fn cli_wasi_perceus_checks_cirru_edn_and_typed_map_decoding() {
  let tmp = tempfile::tempdir().expect("tempdir");
  let home = tmp.path();
  let entry = home.join("calcit.cirru");
  let artifact = home.join("roundtrip.wasm");
  fs::copy(repo_root().join("tests/fixtures/wasi-command-03-exit.cirru"), &entry).expect("copy snapshot");
  let entry = entry.to_str().unwrap();
  for (name, code) in [
    ("app.main/Score", "quote $ defstruct Score (:score (Option Int8))"),
    ("app.main/Flag", "quote $ defstruct Flag (:flag (Option Bool))"),
    ("app.main/Person", "quote $ defstruct Person (:age Number) (:name String)"),
    ("app.main/Choice", "quote $ defenum Choice (:generics T) (:ok Number) (:text T)"),
    ("app.main/JsonValue", "quote $ defenum JsonValue (:mine Number)"),
    (
      "app.main/format-choice",
      "quote $ defn format-choice (choice)\n  fn-type $ Fn (Choice String) (-> String)\n  match choice\n    (:ok n) (.trim (format-cirru-edn n))\n    (:text text) (, text)",
    ),
    (
      "app.main/runtime-tag?",
      "quote $ defn runtime-tag? (source)\n  fn-type $ Fn String (-> Bool)\n  match (try-parse-cirru-edn-as source Tag)\n    (:ok _) true\n    (:err _) false",
    ),
  ] {
    let edit = run_calcit(home, &[entry, "edit", "def", name, "--code", code]);
    assert!(edit.status.success(), "{}", String::from_utf8_lossy(&edit.stderr));
  }
  let edit = run_calcit(
    home,
    &[
      entry,
      "edit",
      "def",
      "app.main/main!",
      "--overwrite",
      "--code",
      r#"
quote $ defn main! ()
  let
      empty-list $ assert-type ([]) (List Number)
      empty-set $ assert-type (#{}) (Set Number)
      empty-map $ assert-type ({}) (Map Tag Number)
      nonempty-map $ {} (:a 42)
    match (try-parse-cirru-edn-as (format-cirru-edn empty-list) (List Number))
      (:ok xs) (println (count xs))
      (:err err) (println err)
    match (try-parse-cirru-edn-as (format-cirru-edn empty-set) (Set Number))
      (:ok xs) (println (count xs))
      (:err err) (println err)
    match (try-parse-cirru-edn-as (format-cirru-edn empty-map) (Map Tag Number))
      (:ok xs) (println (count xs))
      (:err err) (println err)
    match (try-parse-cirru-edn-as (format-cirru-edn nonempty-map) (Map Tag Number))
      (:ok xs)
        match (.get xs :a)
          (:some x) (println x)
          (:none) (println |missing)
      (:err err) (println err)
    match (try-parse-cirru-edn-as "|do 42" Number)
      (:ok x) (println x)
      (:err err) (println err)
    match (try-parse-cirru-edn-as |{} (List Number))
      (:ok xs) (println (count xs))
      (:err _) (println |invalid-shape)
    match (try-parse-cirru-edn-as "|do 255" UInt8)
      (:ok x) (println x)
      (:err err) (println err)
    match (try-parse-cirru-edn-as "|do 256" UInt8)
      (:ok x) (println x)
      (:err _) (println |invalid-u8)
    match (try-parse-cirru-edn-as "|do -129" Int8)
      (:ok x) (println x)
      (:err _) (println |invalid-i8)
    match (try-parse-cirru-edn-as "|do 0.1" Float32)
      (:ok x) (println x)
      (:err _) (println |invalid-f32)
    match (try-parse-cirru-edn-as "|do 55296" Char)
      (:ok x) (println x)
      (:err _) (println |invalid-char)
    match (try-decode-map-as ({} (|score 128)) app.main/Score)
      (:ok s) (println |unexpected)
      (:err _) (println |out-of-range)
    match (try-decode-map-as ({} (|score 127)) app.main/Score)
      (:ok s)
        match (:score s)
          (:some x) (println x)
          (:none) (println |missing)
      (:err err) (println err)
    match (try-decode-map-as ({} (|flag |wrong)) app.main/Flag)
      (:ok f) (println |mismatch-accepted)
      (:err _) (println |wrong-type)
    match (try-decode-map-as ({} (|score 10) (|extra 99)) app.main/Score)
      (:ok _) (println |accepted-extra)
      (:err _) (println |rejected-extra)
    match (try-parse-cirru-edn-as "|buf FE 00 80" Buffer)
      (:ok b) (println (.len b))
      (:err err) (println err)
    match (try-parse-cirru-edn-as |buf Buffer)
      (:ok b) (println (.len b))
      (:err err) (println err)
    match (try-parse-cirru-edn-as "|buf xx" Buffer)
      (:ok b) (println (.len b))
      (:err _) (println |invalid-buffer-byte)
    match (try-parse-cirru-edn-as "|[] 10" Buffer)
      (:ok b) (println (.len b))
      (:err _) (println |invalid-buffer-operator)
    match (try-parse-cirru-edn-as "|buf E4 BD A0 E5 A5 BD" Buffer)
      (:ok shared) $ do
        match (.to-utf8 shared)
          (:ok text) (println text)
          (:err _) (println |unexpected-invalid-utf8)
        match (buffer:to-utf8 shared)
          (:ok text) (println text)
          (:err _) (println |unexpected-invalid-utf8)
        println $ .len shared
      (:err _) (println |unexpected-invalid-buffer)
    match (try-parse-cirru-edn-as "|buf C0 AF" Buffer)
      (:ok b)
        match (.to-utf8 b)
          (:ok _) (println |unexpected-valid-utf8)
          (:err _) (println |invalid-utf8)
      (:err _) (println |unexpected-invalid-buffer)
    match (try-parse-cirru-edn-as "|#{} 4 4 5" (Set Number))
      (:ok xs) (println (count xs))
      (:err err) (println err)
    match (try-parse-cirru-edn-as "|#{} |aa |aa |bb" (Set String))
      (:ok xs) (println (count xs))
      (:err err) (println err)
    println $ format-choice $ Choice :ok 42
    match (try-parse-cirru-edn-as "|[] 1 2" (Tuple Number Number))
      (:ok _) (println |valid-tuple)
      (:err _) (println |unexpected-tuple-error)
    match (try-parse-cirru-edn-as "|{} 1 2" (Tuple Number Number))
      (:ok _) (println |unexpected-tuple)
      (:err _) (println |invalid-tuple-marker)
    match (try-parse-cirru-edn-as "|{} ((%{} :Person (:age 23) (:name |Ada)) |first) ((%{} :Person (:name |Ada) (:age 23)) |second)" (Map app.main/Person String))
      (:ok _) (println |unexpected-map)
      (:err _) (println |duplicate-decoded-key)
    match (try-parse-cirru-edn-as "|#{} (%{} :Person (:age 23) (:name |Ada)) (%{} :Person (:name |Ada) (:age 23))" (Set app.main/Person))
      (:ok _) (println |unexpected-set)
      (:err _) (println |duplicate-decoded-member)
    match (try-parse-cirru-edn-as "|#{} (%{} :Person (:age 23) (:name |Ada)) (%{} :Person (:age 23.0) (:name |Ada))" (Set app.main/Person))
      (:ok people) (println (count people))
      (:err _) (println |unexpected-repeated-member-error)
    match (try-parse-cirru-edn-as "|do +1" Number)
      (:ok n) (println n)
      (:err _) (println |unexpected-leading-plus-error)
    match (edn:parse "|do +1")
      (:ok value) (println (.includes? (format-cirru-edn value) |1))
      (:err _) (println |unexpected-edn-value-error)
    let
        n $ + 1 $ / 1 134217728
      match (try-parse-cirru-edn-as (format-cirru-edn n) Number)
        (:ok decoded) (println (= decoded n))
        (:err _) (println |unexpected-number-roundtrip-error)
      println $ .includes? (format-cirru-edn (EdnValue :number n)) |1.0000000074505806
    println $ json-stringify ({})
    match (try-parse-cirru-edn-as "|[]\n  , ([] 1) ([] 2) ([] 3)\n    [] 4\n  [] 5" (List (List Number)))
      (:ok rows) (println (count rows))
      (:err _) (println |unexpected-comma-error)
    match (try-parse-cirru-edn-as (format-cirru-edn (app.main/JsonValue :mine 7)) app.main/JsonValue)
      (:ok nominal)
        match nominal
          (:mine n) (println n)
      (:err _) (println |unexpected-nominal-enum-error)
    println $ and
      .ok? $ edn:parse "|do 01"
      .ok? $ edn:parse "|do 1."
      .ok? $ edn:parse "|do .5"
      .err? $ edn:parse "|do inf"
      .err? $ edn:parse "|do NaN"
      .err? $ edn:parse "|do 1e999"
    println $ and
      .ok? $ try-parse-cirru-edn-as "|do .5" Number
      .ok? $ try-parse-cirru-edn-as "|do -inf" Number
      .ok? $ try-parse-cirru-edn-as "|do NaN" Number
      .err? $ json:parse |.5
      .err? $ json:parse |01
    match (try-parse-cirru-edn-as "|[] 1 , 2" (List Number))
      (:ok items) (println (count items))
      (:err _) (println |unexpected-standalone-comma-error)
    match (try-parse-cirru-edn-as "|{} (|x |ignored) (|x 2)" (Map String Number))
      (:ok items)
        match (.get items |x)
          (:some value) (println value)
          (:none) (println |unexpected-missing-key)
      (:err _) (println |unexpected-repeated-key-error)
    match (try-parse-cirru-edn-as "|#{} ([] (%{} :Person (:age 23) (:name |Ada))) ([] (%{} :Person (:name |Ada) (:age 23)))" (Set (List app.main/Person)))
      (:ok _) (println |unexpected-nested-set)
      (:err _) (println |nested-decoded-member)
    match (edn:parse "|{} (:a 1) (|a 2)")
      (:ok raw) (println (.err? (try-decode-map-as raw (Map Tag Number))))
      (:err _) (println |unexpected-edn-map-error)
    println $ runtime-tag? "|do :a"
    println $ runtime-tag? "|do :red"
    println $ runtime-tag? "|do :tan"
"#,
    ],
  );
  assert!(edit.status.success(), "{}", String::from_utf8_lossy(&edit.stderr));

  let expected = "0\n0\n0\n42\n42\ninvalid-shape\n255\ninvalid-u8\ninvalid-i8\ninvalid-f32\ninvalid-char\nout-of-range\n127\nwrong-type\nrejected-extra\n3\n0\ninvalid-buffer-byte\ninvalid-buffer-operator\n你好\n你好\n6\ninvalid-utf8\n2\n2\ndo 42\nvalid-tuple\ninvalid-tuple-marker\nduplicate-decoded-key\nduplicate-decoded-member\n1\n1\ntrue\ntrue\ntrue\n{}\n5\n7\ntrue\ntrue\n2\n2\nnested-decoded-member\ntrue\ntrue";
  let native = run_calcit(home, &[entry]);
  assert!(native.status.success(), "{}", String::from_utf8_lossy(&native.stderr));
  assert_eq!(String::from_utf8_lossy(&native.stdout).trim(), format!("{expected}\ntrue\ntrue"));

  let build = run_calcit(home, &[entry, "wasi", "-o", artifact.to_str().unwrap()]);
  assert!(build.status.success(), "{}", String::from_utf8_lossy(&build.stderr));
  Component::from_file(&build_p3_component_engine(), &artifact).expect("valid EDN codec Component");

  let Some(wasmtime_cli) = find_wasmtime_cli() else {
    return;
  };
  let wasi = Command::new(wasmtime_cli)
    .args([
      "run",
      "-S",
      "p3",
      "-W",
      "component-model-async-stackful=y",
      "-W",
      "component-model-more-async-builtins=y",
    ])
    .arg(artifact)
    .output()
    .expect("run EDN codec Component");
  assert!(wasi.status.success(), "{}", String::from_utf8_lossy(&wasi.stderr));
  assert_eq!(String::from_utf8_lossy(&wasi.stdout).trim(), format!("{expected}\nfalse\nfalse"));
}

#[test]
fn cli_wasi_command_perceus_builds_and_executes_wasi_03_component_in_wasmtime() {
  let tmp = tempfile::tempdir().expect("tempdir");
  let ws_dir = tmp.path().join("workspace");
  fs::create_dir_all(&ws_dir).expect("create workspace dir");
  let comp_engine = build_p3_component_engine();

  // 1. Build all 4 WASI 0.3.1 Components and validate every Component binary in-process via Wasmtime first.
  let cmd_wasm = tmp.path().join("wasi_command.wasm");
  let build = run_calcit(
    tmp.path(),
    &["examples/wasi-command/calcit.cirru", "wasi", "-o", cmd_wasm.to_str().unwrap()],
  );
  assert!(
    build.status.success(),
    "calcit wasi --perceus failed:\nstdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&build.stdout),
    String::from_utf8_lossy(&build.stderr)
  );
  let bytes = fs::read(&cmd_wasm).expect("read component bytes");
  assert_eq!(
    &bytes[0..8],
    &[0x00, b'a', b's', b'm', 0x0d, 0x00, 0x01, 0x00],
    "expected WASI 0.3.1 Component binary header"
  );
  let cmd_comp = Component::new(&comp_engine, &bytes).expect("valid WASI 0.3.1 command Component");
  assert!(
    cmd_comp
      .component_type()
      .exports(&comp_engine)
      .any(|(name, _)| name == "wasi:cli/run@0.3.1"),
    "WASI 0.3.1 command Component must export wasi:cli/run@0.3.1"
  );

  let manifest_wasm = tmp.path().join("manifest_cmd.wasm");
  let build_manifest = run_calcit(
    tmp.path(),
    &[
      "examples/wasi-command/calcit.cirru",
      "wasi",
      "--init-fn",
      "app.main/manifest-main!",
      "-o",
      manifest_wasm.to_str().unwrap(),
    ],
  );
  assert!(
    build_manifest.status.success(),
    "{}",
    String::from_utf8_lossy(&build_manifest.stderr)
  );
  let manifest_bytes = fs::read(&manifest_wasm).expect("read manifest component bytes");
  Component::new(&comp_engine, &manifest_bytes).expect("valid WASI 0.3.1 manifest Component");

  let stdin_wasm = tmp.path().join("stdin_cmd.wasm");
  let build_stdin = run_calcit(
    tmp.path(),
    &[
      "examples/wasi-command/calcit.cirru",
      "wasi",
      "--init-fn",
      "app.main/manifest-stdin-main!",
      "-o",
      stdin_wasm.to_str().unwrap(),
    ],
  );
  assert!(build_stdin.status.success());
  let stdin_bytes = fs::read(&stdin_wasm).expect("read stdin component bytes");
  Component::new(&comp_engine, &stdin_bytes).expect("valid WASI 0.3.1 stdin Component");

  let eval_order_wasm = tmp.path().join("eval_order.wasm");
  let build_eval = run_calcit(
    tmp.path(),
    &[
      "examples/wasi-command/calcit.cirru",
      "wasi",
      "--init-fn",
      "app.main/method-eval-main!",
      "-o",
      eval_order_wasm.to_str().unwrap(),
    ],
  );
  assert!(build_eval.status.success());
  let eval_bytes = fs::read(&eval_order_wasm).expect("read eval_order component bytes");
  Component::new(&comp_engine, &eval_bytes).expect("valid WASI 0.3.1 eval_order Component");

  let Some(wasmtime_cli) = find_wasmtime_cli() else {
    return;
  };

  // 2. Live `wasmtime run -S p3` execution checks.
  fs::write(ws_dir.join("in.txt"), "Perceus WASI 0.3.1!").unwrap();
  let preopen_map = format!("{}::/workspace", ws_dir.display());
  let run_ok = Command::new(&wasmtime_cli)
    .args([
      "run",
      "-S",
      "p3",
      "-W",
      "component-model-async-stackful=y",
      "-W",
      "component-model-more-async-builtins=y",
      "--env",
      "WASI_PREFIX=[ok] ",
      "--dir",
      &preopen_map,
    ])
    .arg(&cmd_wasm)
    .args(["workspace/in.txt", "workspace/out.txt"])
    .output()
    .expect("run WASI 0.3.1 command in wasmtime");
  assert_eq!(
    run_ok.status.code(),
    Some(0),
    "wasmtime run failed:\n{}",
    String::from_utf8_lossy(&run_ok.stderr)
  );
  assert_eq!(String::from_utf8_lossy(&run_ok.stdout).trim(), "Wrote  workspace/out.txt");
  assert_eq!(fs::read_to_string(ws_dir.join("out.txt")).unwrap(), "[ok] Perceus WASI 0.3.1!");

  // Missing CLI args exits with status 64 via `wasi:cli/exit@0.3.1#exit-with-code`.
  let run_usage = Command::new(&wasmtime_cli)
    .args([
      "run",
      "-S",
      "p3",
      "-W",
      "component-model-async-stackful=y",
      "-W",
      "component-model-more-async-builtins=y",
    ])
    .arg(&cmd_wasm)
    .output()
    .expect("run usage error");
  assert_eq!(run_usage.status.code(), Some(64));
  assert!(String::from_utf8_lossy(&run_usage.stderr).contains("Usage:"));

  fs::write(
    ws_dir.join("input.cirru"),
    "%{} 'Manifest (:name |网关😀) (:enabled true) (:revision 7)\n",
  )
  .unwrap();
  let run_manifest = Command::new(&wasmtime_cli)
    .args([
      "run",
      "-S",
      "p3",
      "-W",
      "component-model-async-stackful=y",
      "-W",
      "component-model-more-async-builtins=y",
      "--dir",
      &preopen_map,
    ])
    .arg(&manifest_wasm)
    .output()
    .expect("run manifest-main!");
  assert_eq!(
    run_manifest.status.code(),
    Some(0),
    "{}",
    String::from_utf8_lossy(&run_manifest.stderr)
  );
  assert_eq!(String::from_utf8_lossy(&run_manifest.stdout).trim(), "Manifest-written");
  let written_edn = fs::read_to_string(ws_dir.join("output.cirru")).unwrap();
  assert!(
    written_edn.contains("(:name \"|prod-网关😀\")")
      && written_edn.contains("(:enabled true)")
      && written_edn.contains("(:revision 7)"),
    "unexpected formatted manifest EDN: {written_edn:?}"
  );

  let mut child_ok = Command::new(&wasmtime_cli)
    .args([
      "run",
      "-S",
      "p3",
      "-W",
      "component-model-async-stackful=y",
      "-W",
      "component-model-more-async-builtins=y",
    ])
    .arg(&stdin_wasm)
    .stdin(Stdio::piped())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .spawn()
    .unwrap();
  child_ok
    .stdin
    .take()
    .unwrap()
    .write_all(b"%{} 'Manifest (:name |api) (:enabled false) (:revision 12)")
    .unwrap();
  let stdin_out = child_ok.wait_with_output().unwrap();
  assert_eq!(stdin_out.status.code(), Some(0));
  let stdin_stdout = String::from_utf8_lossy(&stdin_out.stdout);
  assert!(
    stdin_stdout.contains("%{} 'Manifest") && stdin_stdout.contains("(:name |prod-api)") && stdin_stdout.contains("(:revision 12)"),
    "unexpected stdin manifest output: {stdin_stdout:?}"
  );

  let mut child_bad = Command::new(&wasmtime_cli)
    .args([
      "run",
      "-S",
      "p3",
      "-W",
      "component-model-async-stackful=y",
      "-W",
      "component-model-more-async-builtins=y",
    ])
    .arg(&stdin_wasm)
    .stdin(Stdio::piped())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .spawn()
    .unwrap();
  child_bad
    .stdin
    .take()
    .unwrap()
    .write_all(b"%{} 'Manifest (:name |) (:enabled true) (:revision 3)")
    .unwrap();
  let bad_out = child_bad.wait_with_output().unwrap();
  assert_eq!(bad_out.status.code(), Some(65));

  let eval_out = Command::new(&wasmtime_cli)
    .args([
      "run",
      "-S",
      "p3",
      "-W",
      "component-model-async-stackful=y",
      "-W",
      "component-model-more-async-builtins=y",
    ])
    .arg(&eval_order_wasm)
    .output()
    .unwrap();
  assert_eq!(eval_out.status.code(), Some(0));
  assert_eq!(String::from_utf8_lossy(&eval_out.stdout), "receiver\nargument\napi!\n");
}

#[tokio::test]
async fn cli_wasmcloud_http_perceus_serves_in_wasmtime_and_survives_1000_requests_zero_leaks() {
  let tmp = tempfile::tempdir().expect("tempdir");
  let comp_engine = build_p3_component_engine();

  // 1. Package full `wasi:http/proxy@0.2.12` Component and validate in-process via Wasmtime first!
  let http_comp_wasm = tmp.path().join("wasmcloud_http_component.wasm");
  let build_comp = run_calcit(
    tmp.path(),
    &[
      "examples/wasmcloud-http/calcit.cirru",
      "wasi",
      "--world",
      "http",
      "-o",
      http_comp_wasm.to_str().unwrap(),
    ],
  );
  assert!(
    build_comp.status.success(),
    "calcit wasi --world http --perceus failed:\n{}",
    String::from_utf8_lossy(&build_comp.stderr)
  );
  let comp_bytes = fs::read(&http_comp_wasm).unwrap();
  assert_eq!(&comp_bytes[0..8], &[0x00, b'a', b's', b'm', 0x0d, 0x00, 0x01, 0x00]);
  let http_comp = Component::new(&comp_engine, &comp_bytes).expect("valid wasi:http/proxy@0.2.12 Component");
  assert!(
    http_comp
      .component_type()
      .exports(&comp_engine)
      .any(|(name, _)| name == "wasi:http/incoming-handler@0.2.12"),
    "HTTP proxy Component must export wasi:http/incoming-handler@0.2.12"
  );

  // 2. Emit the pre-packaging Perceus HTTP core module (`--emit-core`) and run a 1,000-request stress loop
  // in-process asserting `__perceus_live_allocs() == 0`, zero leaked WASI handles, and flat `memory.size` pages!
  let http_core_wasm = tmp.path().join("wasmcloud_http_core.wasm");
  let build_core = run_calcit(
    tmp.path(),
    &[
      "examples/wasmcloud-http/calcit.cirru",
      "wasi",
      "--world",
      "http",
      "--emit-core",
      "-o",
      http_core_wasm.to_str().unwrap(),
    ],
  );
  assert!(
    build_core.status.success(),
    "calcit wasi --world http --emit-core --perceus failed:\n{}",
    String::from_utf8_lossy(&build_core.stderr)
  );

  #[derive(Default)]
  struct StressState {
    next_h: i32,
    live_h: HashSet<i32>,
    method: u8,
    path: String,
    body: Vec<u8>,
    read_off: usize,
    fields: HashMap<i32, Vec<(String, String)>>,
    resps: HashMap<i32, (u16, Vec<(String, String)>)>,
    out_status: u16,
    out_body: Vec<u8>,
  }
  impl StressState {
    fn alloc(&mut self) -> i32 {
      self.next_h += 1;
      self.live_h.insert(self.next_h);
      self.next_h
    }
    fn drop_h(&mut self, h: i32) {
      assert!(self.live_h.remove(&h), "invalid/double-dropped WASI handle {h}");
    }
  }

  let engine = Engine::default();
  let core_mod = Module::from_file(&engine, &http_core_wasm).expect("compile HTTP core module");
  let mut linker = Linker::<StressState>::new(&engine);
  let ht = "wasi:http/types@0.2.12";
  let io_s = "wasi:io/streams@0.2.12";
  let io_e = "wasi:io/error@0.2.12";

  let cabi_alloc = |caller: &mut Caller<'_, StressState>, align: i32, size: i32| -> i32 {
    if size == 0 {
      return align;
    }
    let f = caller
      .get_export("cabi_realloc")
      .and_then(|e| e.into_func())
      .unwrap()
      .typed::<(i32, i32, i32, i32), i32>(&*caller)
      .unwrap();
    f.call(caller, (0, 0, align, size)).unwrap()
  };

  linker
    .func_wrap(ht, "[resource-drop]incoming-request", |mut c: Caller<'_, StressState>, h: i32| {
      c.data_mut().drop_h(h);
    })
    .unwrap();
  linker
    .func_wrap(
      ht,
      "[method]incoming-request.method",
      |mut c: Caller<'_, StressState>, _h: i32, rp: i32| {
        let m = c.data().method;
        c.get_export("memory").unwrap().into_memory().unwrap().data_mut(&mut c)[rp as usize] = m;
      },
    )
    .unwrap();
  linker
    .func_wrap(
      ht,
      "[method]incoming-request.path-with-query",
      move |mut c: Caller<'_, StressState>, _h: i32, rp: i32| {
        let p = c.data().path.as_bytes().to_vec();
        let ptr = cabi_alloc(&mut c, 1, p.len() as i32);
        let mem = c.get_export("memory").unwrap().into_memory().unwrap();
        mem.data_mut(&mut c)[(ptr as usize)..(ptr as usize + p.len())].copy_from_slice(&p);
        let r = rp as usize;
        mem.data_mut(&mut c)[r] = 1;
        mem.data_mut(&mut c)[r + 4..r + 8].copy_from_slice(&ptr.to_le_bytes());
        mem.data_mut(&mut c)[r + 8..r + 12].copy_from_slice(&(p.len() as i32).to_le_bytes());
      },
    )
    .unwrap();
  linker
    .func_wrap(
      ht,
      "[method]incoming-request.headers",
      |mut c: Caller<'_, StressState>, _h: i32| -> i32 { c.data_mut().alloc() },
    )
    .unwrap();
  linker
    .func_wrap(
      ht,
      "[method]incoming-request.consume",
      |mut c: Caller<'_, StressState>, _h: i32, rp: i32| {
        let bh = c.data_mut().alloc();
        let mem = c.get_export("memory").unwrap().into_memory().unwrap();
        mem.data_mut(&mut c)[rp as usize] = 0;
        mem.data_mut(&mut c)[(rp as usize + 4)..(rp as usize + 8)].copy_from_slice(&bh.to_le_bytes());
      },
    )
    .unwrap();
  linker
    .func_wrap(ht, "[resource-drop]incoming-body", |mut c: Caller<'_, StressState>, h: i32| {
      c.data_mut().drop_h(h);
    })
    .unwrap();
  linker
    .func_wrap(
      ht,
      "[method]incoming-body.stream",
      |mut c: Caller<'_, StressState>, _h: i32, rp: i32| {
        let sh = c.data_mut().alloc();
        let mem = c.get_export("memory").unwrap().into_memory().unwrap();
        mem.data_mut(&mut c)[rp as usize] = 0;
        mem.data_mut(&mut c)[(rp as usize + 4)..(rp as usize + 8)].copy_from_slice(&sh.to_le_bytes());
      },
    )
    .unwrap();
  linker
    .func_wrap(ht, "[constructor]fields", |mut c: Caller<'_, StressState>| -> i32 {
      let h = c.data_mut().alloc();
      c.data_mut().fields.insert(h, Vec::new());
      h
    })
    .unwrap();
  linker
    .func_wrap(ht, "[resource-drop]fields", |mut c: Caller<'_, StressState>, h: i32| {
      c.data_mut().fields.remove(&h);
      c.data_mut().drop_h(h);
    })
    .unwrap();
  linker
    .func_wrap(
      ht,
      "[method]fields.entries",
      move |mut c: Caller<'_, StressState>, _h: i32, rp: i32| {
        let arr = cabi_alloc(&mut c, 4, 16);
        let kp = cabi_alloc(&mut c, 1, 6);
        let vp = cabi_alloc(&mut c, 1, 11);
        let mem = c.get_export("memory").unwrap().into_memory().unwrap();
        mem.data_mut(&mut c)[(kp as usize)..(kp as usize + 6)].copy_from_slice(b"accept");
        mem.data_mut(&mut c)[(vp as usize)..(vp as usize + 11)].copy_from_slice(b"text/plain!");
        let a = arr as usize;
        mem.data_mut(&mut c)[a..a + 4].copy_from_slice(&kp.to_le_bytes());
        mem.data_mut(&mut c)[a + 4..a + 8].copy_from_slice(&6i32.to_le_bytes());
        mem.data_mut(&mut c)[a + 8..a + 12].copy_from_slice(&vp.to_le_bytes());
        mem.data_mut(&mut c)[a + 12..a + 16].copy_from_slice(&11i32.to_le_bytes());
        let r = rp as usize;
        mem.data_mut(&mut c)[r..r + 4].copy_from_slice(&arr.to_le_bytes());
        mem.data_mut(&mut c)[r + 4..r + 8].copy_from_slice(&1i32.to_le_bytes());
      },
    )
    .unwrap();
  linker
    .func_wrap(
      ht,
      "[method]fields.append",
      |mut c: Caller<'_, StressState>, fh: i32, kp: i32, kl: i32, vp: i32, vl: i32, rp: i32| {
        let mem = c.get_export("memory").unwrap().into_memory().unwrap();
        let k = std::str::from_utf8(&mem.data(&c)[(kp as usize)..((kp + kl) as usize)])
          .unwrap()
          .to_owned();
        let v = std::str::from_utf8(&mem.data(&c)[(vp as usize)..((vp + vl) as usize)])
          .unwrap()
          .to_owned();
        mem.data_mut(&mut c)[rp as usize] = 0;
        c.data_mut().fields.get_mut(&fh).unwrap().push((k, v));
      },
    )
    .unwrap();
  linker
    .func_wrap(
      ht,
      "[constructor]outgoing-response",
      |mut c: Caller<'_, StressState>, fh: i32| -> i32 {
        let hdrs = c.data_mut().fields.remove(&fh).unwrap_or_default();
        c.data_mut().drop_h(fh);
        let rh = c.data_mut().alloc();
        c.data_mut().resps.insert(rh, (200, hdrs));
        rh
      },
    )
    .unwrap();
  linker
    .func_wrap(ht, "[resource-drop]outgoing-response", |mut c: Caller<'_, StressState>, rh: i32| {
      c.data_mut().resps.remove(&rh);
      c.data_mut().drop_h(rh);
    })
    .unwrap();
  linker
    .func_wrap(
      ht,
      "[method]outgoing-response.set-status-code",
      |mut c: Caller<'_, StressState>, rh: i32, code: i32| -> i32 {
        c.data_mut().resps.get_mut(&rh).unwrap().0 = code as u16;
        0
      },
    )
    .unwrap();
  linker
    .func_wrap(
      ht,
      "[method]outgoing-response.body",
      |mut c: Caller<'_, StressState>, _rh: i32, rp: i32| {
        let bh = c.data_mut().alloc();
        let mem = c.get_export("memory").unwrap().into_memory().unwrap();
        mem.data_mut(&mut c)[rp as usize] = 0;
        mem.data_mut(&mut c)[(rp as usize + 4)..(rp as usize + 8)].copy_from_slice(&bh.to_le_bytes());
      },
    )
    .unwrap();
  linker
    .func_wrap(ht, "[resource-drop]outgoing-body", |mut c: Caller<'_, StressState>, bh: i32| {
      c.data_mut().drop_h(bh);
    })
    .unwrap();
  linker
    .func_wrap(
      ht,
      "[method]outgoing-body.write",
      |mut c: Caller<'_, StressState>, _bh: i32, rp: i32| {
        let sh = c.data_mut().alloc();
        let mem = c.get_export("memory").unwrap().into_memory().unwrap();
        mem.data_mut(&mut c)[rp as usize] = 0;
        mem.data_mut(&mut c)[(rp as usize + 4)..(rp as usize + 8)].copy_from_slice(&sh.to_le_bytes());
      },
    )
    .unwrap();
  linker
    .func_wrap(
      ht,
      "[static]outgoing-body.finish",
      |mut c: Caller<'_, StressState>, bh: i32, _: i32, _: i32, rp: i32| {
        c.data_mut().drop_h(bh);
        c.get_export("memory").unwrap().into_memory().unwrap().data_mut(&mut c)[rp as usize] = 0;
      },
    )
    .unwrap();
  linker
    .func_wrap(
      ht,
      "[static]response-outparam.set",
      |mut c: Caller<'_, StressState>, out_h: i32, disc: i32, resp_h: i32, _: i32, _: i64, _: i32, _: i32, _: i32, _: i32| {
        c.data_mut().drop_h(out_h);
        assert_eq!(disc, 0);
        let (st, _) = c.data_mut().resps.remove(&resp_h).unwrap();
        c.data_mut().drop_h(resp_h);
        c.data_mut().out_status = st;
        c.data_mut().out_body.clear();
      },
    )
    .unwrap();
  linker
    .func_wrap(
      io_s,
      "[method]input-stream.blocking-read",
      move |mut c: Caller<'_, StressState>, _sh: i32, max_len: i64, rp: i32| {
        let off = c.data().read_off;
        let tot = c.data().body.len();
        let mem = c.get_export("memory").unwrap().into_memory().unwrap();
        let r = rp as usize;
        if off >= tot {
          mem.data_mut(&mut c)[r] = 1;
          mem.data_mut(&mut c)[r + 4] = 1;
          return;
        }
        let n = (tot - off).min(max_len as usize).min(4096);
        let slice = c.data().body[off..off + n].to_vec();
        c.data_mut().read_off += n;
        let ptr = cabi_alloc(&mut c, 1, n as i32);
        let mem = c.get_export("memory").unwrap().into_memory().unwrap();
        mem.data_mut(&mut c)[(ptr as usize)..(ptr as usize + n)].copy_from_slice(&slice);
        mem.data_mut(&mut c)[r] = 0;
        mem.data_mut(&mut c)[r + 4..r + 8].copy_from_slice(&ptr.to_le_bytes());
        mem.data_mut(&mut c)[r + 8..r + 12].copy_from_slice(&(n as i32).to_le_bytes());
      },
    )
    .unwrap();
  linker
    .func_wrap(io_s, "[resource-drop]input-stream", |mut c: Caller<'_, StressState>, sh: i32| {
      c.data_mut().drop_h(sh);
    })
    .unwrap();
  linker
    .func_wrap(
      io_s,
      "[method]output-stream.blocking-write-and-flush",
      |mut c: Caller<'_, StressState>, _sh: i32, ptr: i32, len: i32, rp: i32| {
        let mem = c.get_export("memory").unwrap().into_memory().unwrap();
        let slice = mem.data(&c)[(ptr as usize)..((ptr + len) as usize)].to_vec();
        mem.data_mut(&mut c)[rp as usize] = 0;
        c.data_mut().out_body.extend_from_slice(&slice);
      },
    )
    .unwrap();
  linker
    .func_wrap(io_s, "[resource-drop]output-stream", |mut c: Caller<'_, StressState>, sh: i32| {
      c.data_mut().drop_h(sh);
    })
    .unwrap();
  linker
    .func_wrap(io_e, "[resource-drop]error", |mut c: Caller<'_, StressState>, eh: i32| {
      c.data_mut().drop_h(eh);
    })
    .unwrap();

  let mut store = Store::new(&engine, StressState::default());
  let instance = linker.instantiate(&mut store, &core_mod).unwrap();
  let memory = instance.get_memory(&mut store, "memory").unwrap();
  let handle = instance
    .get_typed_func::<(i32, i32), ()>(&mut store, "wasi:http/incoming-handler@0.2.12#handle")
    .unwrap();
  let live_allocs = instance.get_typed_func::<(), i32>(&mut store, "__perceus_live_allocs").unwrap();
  let total_allocs = instance.get_typed_func::<(), i32>(&mut store, "__perceus_total_allocs").unwrap();
  let heap_ptr = instance.get_typed_func::<(), i32>(&mut store, "__perceus_heap_ptr").unwrap();

  let initial_pages = memory.size(&store);
  let mut warmup_heap_ptr = 0i32;
  for i in 0..1000usize {
    {
      let st = store.data_mut();
      st.read_off = 0;
      match i % 3 {
        0 => {
          st.method = 0;
          st.path = "/health".to_owned();
          st.body.clear();
        }
        1 => {
          st.method = 2;
          st.path = "/health".to_owned();
          st.body = vec![b'a'; 8192];
        }
        _ => {
          st.method = 0;
          st.path = format!("/route-{i:04}");
          st.body.clear();
        }
      }
    }
    let req_h = store.data_mut().alloc();
    let out_h = store.data_mut().alloc();
    handle.call(&mut store, (req_h, out_h)).unwrap();
    assert!(store.data().live_h.is_empty(), "leaked WASI handles at request {i}");
    assert_eq!(live_allocs.call(&mut store, ()).unwrap(), 0, "leaked Perceus allocs at request {i}");
    assert_eq!(memory.size(&store), initial_pages, "memory grew at request {i}");
    let response = store.data();
    let (expected_status, expected_body) = match i % 3 {
      0 => (200, r#"{"ok":true,"service":"wasmcloud-http","stateless":true}"#.to_owned()),
      1 => (405, "Method Not Allowed".to_owned()),
      _ => (404, format!("Not Found: /route-{i:04}")),
    };
    assert_eq!(response.out_status, expected_status, "request {i}");
    assert_eq!(response.out_body.as_slice(), expected_body.as_bytes(), "request {i}");
    if i == 3 {
      warmup_heap_ptr = heap_ptr.call(&mut store, ()).unwrap();
    } else if i > 3 {
      assert_eq!(
        heap_ptr.call(&mut store, ()).unwrap(),
        warmup_heap_ptr,
        "Perceus bump heap_ptr advanced at request {i}"
      );
    }
  }
  assert!(total_allocs.call(&mut store, ()).unwrap() > 10_000);

  // 3. When live `wasmtime` CLI is available (`WASI 0.3 Rust tests` or local dev), verify live HTTP serving via `wasmtime serve`!
  let status_entry = tmp.path().join("status.cirru");
  fs::copy(repo_root().join("examples/wasmcloud-http/calcit.cirru"), &status_entry).unwrap();
  let status_entry = status_entry.to_str().unwrap();
  let edit = run_calcit(
    tmp.path(),
    &[
      status_entry,
      "edit",
      "def",
      "app.main/handle",
      "--overwrite",
      "--code",
      r#"quote $ defn handle (req)
  let
      path $ :path req
      length $ if (= path |/overflow) |9223372036854775808 |100000000
      headers $ [] $ HttpHeader :name |content-length :value length
    if (= path |/mismatch)
      Result :ok $ HttpResponse :status 200 :headers headers :body (HttpBody :text |short)
      Result :ok $ HttpResponse :status 304 :headers headers :body (HttpBody :empty)
"#,
    ],
  );
  assert!(edit.status.success(), "{}", String::from_utf8_lossy(&edit.stderr));
  let status_component = tmp.path().join("status.wasm");
  let build = run_calcit(
    tmp.path(),
    &[status_entry, "wasi", "--world", "http", "-o", status_component.to_str().unwrap()],
  );
  assert!(build.status.success(), "{}", String::from_utf8_lossy(&build.stderr));
  let state = WasmtimeDbState::new(
    DbConfig::default(),
    Box::new(SqliteSqlBackend::in_memory().expect("open in-memory SQLite")),
    Box::new(InMemoryKvBackend::new()),
  );
  let mut runner = HttpDbServiceRunner::new(&fs::read(&status_component).unwrap(), state, None)
    .await
    .expect("instantiate HTTP collector");
  let cached = runner
    .handle_request(Method::GET, "/cached", vec![], vec![])
    .await
    .expect("collect a 304 without an outgoing body");
  assert_eq!(cached.status, 304);
  assert!(cached.body.is_empty());
  assert!(
    cached
      .headers
      .iter()
      .any(|(name, value)| name == "content-length" && value == b"100000000"),
    "Component preserves representation length: {:?}",
    cached.headers
  );

  let Some(wasmtime_cli) = find_wasmtime_cli() else {
    return;
  };
  let (_server, addr) = spawn_wasmtime_serve(&wasmtime_cli, &http_comp_wasm);

  let (s_root, h_root, b_root) = send_http_request(addr, "GET", "/", b"");
  assert_eq!(s_root, 200);
  assert_eq!(b_root, "Hello from Calcit on wasmCloud!");
  assert!(h_root.iter().any(|(k, v)| k == "content-type" && v == "text/plain; charset=utf-8"));

  let (s_health, h_health, b_health) = send_http_request(addr, "GET", "/health?probe=1", b"");
  assert_eq!(s_health, 200);
  assert_eq!(b_health, r#"{"ok":true,"service":"wasmcloud-http","stateless":true}"#);
  assert!(
    h_health
      .iter()
      .any(|(k, v)| k == "content-type" && v == "application/json; charset=utf-8")
  );

  let (s_405, h_405, b_405) = send_http_request(addr, "POST", "/health", b"{\"ping\":1}");
  assert_eq!(s_405, 405);
  assert_eq!(b_405, "Method Not Allowed");
  assert!(h_405.iter().any(|(k, v)| k == "allow" && v == "GET"));

  let (s_404, _, b_404) = send_http_request(addr, "GET", "/missing?x=1", b"");
  assert_eq!(s_404, 404);
  assert_eq!(b_404, "Not Found: /missing?x=1");

  let (_status_server, status_addr) = spawn_wasmtime_serve(&wasmtime_cli, &status_component);
  // The server's HTTP serializer also applies its own 304 header policy.
  let (status, _, body) = send_http_request(status_addr, "GET", "/cached", b"");
  assert_eq!(status, 304);
  assert!(body.is_empty());
  assert_eq!(send_http_request(status_addr, "GET", "/mismatch", b"").0, 500);
  assert_eq!(send_http_request(status_addr, "GET", "/overflow", b"").0, 500);
}

#[test]
fn cli_wasi_perceus_realtime_world_builds_component_and_enforces_contracts() {
  let home = tempfile::tempdir().expect("temp home");
  let work = tempfile::tempdir().expect("temp workdir");
  let snapshot_path = work.path().join("realtime-app.cirru");
  let emit_dir = work.path().join("out");

  let snapshot = r#"{} (:package |cli-realtime-perceus)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'cli-rt.main/main!) (:mode :native) (:reload-fn 'cli-rt.main/reload!) (:target :wasm)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'dep-lib.probe $ %{} 'FileEntry
      :defs $ {}
        'unused-foreign-export $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export unused-foreign-export () 99
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'helper-const $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn helper-const () 10
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns dep-lib.probe
    'cli-rt.types $ %{} 'FileEntry
      :defs $ {}
        'OutboundFrame $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct OutboundFrame (:sid UInt32) (:payload String)
          :examples $ []
          :schema $ quote StructDef
        'StepResult $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct StepResult
            :frames $ List cli-rt.types/OutboundFrame
            :dirty Bool
            :reel-length UInt32
          :examples $ []
          :schema $ quote StructDef
        'EngineError $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum EngineError (:invalid-wire String) (:invalid-snapshot String) (:unknown-op String)
          :examples $ []
          :schema $ quote EnumDef
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns cli-rt.types
    'cli-rt.handlers $ %{} 'FileEntry
      :defs $ {}
        '*counter $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defref *counter 0
          :examples $ []
          :schema $ quote $ Ref Number
        'to-u32 $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn to-u32 (n)
            match (number->uint32 n)
              (:ok v) v
              (:err _) $ .unwrap $ number->uint32 0
          :examples $ []
          :schema $ quote $ Fn Number (-> UInt32)
        'init-state $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export init-state (snap-text)
            if (= snap-text |bad)
              Result :err $ types/EngineError :invalid-snapshot |bad
              do
                reset! *counter (probe/helper-const)
                Result :ok &unit
          :examples $ []
          :schema $ quote $ Fn String
            -> $ Result Unit cli-rt.types/EngineError
            :features :state
        'on-connect $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export on-connect (sid _now)
            let
                next $ &+ @*counter 1
              reset! *counter next
              Result :ok $ types/StepResult
                , :frames ([] $ types/OutboundFrame :sid sid :payload (str |hi- sid))
                , :dirty false :reel-length (to-u32 next)
          :examples $ []
          :schema $ quote $ Fn UInt32 UInt64
            -> $ Result cli-rt.types/StepResult cli-rt.types/EngineError
            :features :state
        'on-message $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export on-message (sid payload _op _now)
            let
                next $ &+ @*counter 1
              reset! *counter next
              Result :ok $ types/StepResult
                , :frames ([] $ types/OutboundFrame :sid sid :payload payload)
                , :dirty true :reel-length (to-u32 next)
          :examples $ []
          :schema $ quote $ Fn UInt32 String String UInt64
            -> $ Result cli-rt.types/StepResult cli-rt.types/EngineError
            :features :state
        'on-disconnect $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export on-disconnect (_sid _now)
            Result :ok $ types/StepResult
              , :frames ([]) :dirty false :reel-length (to-u32 @*counter)
          :examples $ []
          :schema $ quote $ Fn UInt32 UInt64
            -> $ Result cli-rt.types/StepResult cli-rt.types/EngineError
            :features :state
        'export-snapshot $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export export-snapshot ()
            str |cli-count= @*counter
          :examples $ []
          :schema $ quote $ Fn (-> String) (:features :state)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns cli-rt.handlers
          :require
            cli-rt.types :as types
            dep-lib.probe :as probe
    'cli-rt.main $ %{} 'FileEntry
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
        :code $ quote $ ns cli-rt.main
"#;
  fs::write(&snapshot_path, snapshot).expect("write snapshot");

  // 1. `--boundary native` must fail with `E_WASI_COMMAND`
  let bad_boundary = run_calcit(
    home.path(),
    &[
      "wasi",
      "--world",
      "realtime",
      "--boundary",
      "native",
      "--check-only",
      snapshot_path.to_str().unwrap(),
    ],
  );
  assert!(!bad_boundary.status.success());
  let bad_stderr = String::from_utf8_lossy(&bad_boundary.stderr);
  assert!(bad_stderr.contains("E_WASI_COMMAND"), "expected E_WASI_COMMAND, got:\n{bad_stderr}");

  // 2. `--check-only` succeeds across sibling `cli-rt.handlers` exports while ignoring `dep-lib.probe/unused-foreign-export`
  let check_out = run_calcit(
    home.path(),
    &[
      "wasi",
      "--world",
      "realtime",
      "--boundary",
      "component",
      "--check-only",
      "--emit-path",
      emit_dir.to_str().unwrap(),
      snapshot_path.to_str().unwrap(),
    ],
  );
  assert!(
    check_out.status.success(),
    "`calcit wasi --perceus --world realtime --check-only` failed:\nstdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&check_out.stdout),
    String::from_utf8_lossy(&check_out.stderr)
  );
  assert!(!emit_dir.join("program.wasm").exists());

  // 3. Full CLI build emits validated Component and executes stateful room turns in Wasmtime
  let build_out = run_calcit(
    home.path(),
    &[
      "wasi",
      "--world",
      "realtime",
      "--boundary",
      "component",
      "--emit-path",
      emit_dir.to_str().unwrap(),
      snapshot_path.to_str().unwrap(),
    ],
  );
  assert!(
    build_out.status.success(),
    "`calcit wasi --perceus --world realtime` failed:\nstdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&build_out.stdout),
    String::from_utf8_lossy(&build_out.stderr)
  );
  let comp_bytes = fs::read(emit_dir.join("program.wasm")).expect("read program.wasm");
  assert!(wasmparser::Parser::is_component(&comp_bytes));

  let mut cfg = Config::new();
  cfg.wasm_component_model(true);
  let engine = Engine::new(&cfg).expect("component engine");
  let component = Component::from_binary(&engine, &comp_bytes).expect("parse component");
  let linker = wasmtime::component::Linker::new(&engine);
  let mut store = Store::new(&engine, ());
  let instance = linker.instantiate(&mut store, &component).expect("instantiate");

  use wasmtime::component::Val;
  let mut out = [Val::Bool(false)];
  instance
    .get_func(&mut store, "init-state")
    .unwrap()
    .call(&mut store, &[Val::String("ok".into())], &mut out)
    .unwrap();
  assert!(matches!(&out[0], Val::Result(Ok(_))));
  instance
    .get_func(&mut store, "on-connect")
    .unwrap()
    .call(&mut store, &[Val::U32(3), Val::U64(100)], &mut out)
    .unwrap();
  instance
    .get_func(&mut store, "on-message")
    .unwrap()
    .call(
      &mut store,
      &[Val::U32(3), Val::String("ping".into()), Val::String("op1".into()), Val::U64(200)],
      &mut out,
    )
    .unwrap();
  let (snap_str,) = instance
    .get_typed_func::<(), (String,)>(&mut store, "export-snapshot")
    .unwrap()
    .call(&mut store, ())
    .unwrap();
  assert_eq!(snap_str, "cli-count=12");
}

#[test]
fn cli_wasm_perceus_omits_unused_dependency_defwasm_import() {
  let home = tempfile::tempdir().expect("temp home");
  let work = tempfile::tempdir().expect("temp workdir");
  let snapshot_path = work.path().join("unused-dep-import.cirru");
  let emit_dir = work.path().join("out");

  let snapshot = r#"{} (:package |cli-unused-dep-import)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/main!) (:target :wasm)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'dep.host-probe $ %{} 'FileEntry
      :defs $ {}
        'used-helper $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn used-helper (n) (&+ n 10)
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'unused-host-import $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-import unused-host-import (x) |custom-host |unused-fn
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns dep.host-probe
    'app.main $ %{} 'FileEntry
      :defs $ {}
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            dep.host-probe/used-helper 32
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.main
          :require
            dep.host-probe :as probe
"#;
  fs::write(&snapshot_path, snapshot).expect("write snapshot");

  let out = run_calcit(
    home.path(),
    &["wasm", "--emit-path", emit_dir.to_str().unwrap(), snapshot_path.to_str().unwrap()],
  );
  assert!(
    out.status.success(),
    "`calcit wasm --perceus` failed:\nstdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&out.stdout),
    String::from_utf8_lossy(&out.stderr)
  );

  let wasm_bytes = fs::read(emit_dir.join("program.wasm")).expect("read program.wasm");
  let engine = wasmtime::Engine::default();
  let module = wasmtime::Module::new(&engine, &wasm_bytes).expect("compile core wasm");
  assert!(
    !module
      .imports()
      .any(|imp| imp.module() == "custom-host" || imp.name() == "unused-fn"),
    "unused dependency defwasm-import must not be emitted into core wasm imports"
  );
  let mut store = wasmtime::Store::new(&engine, ());
  let instance = wasmtime::Instance::new(&mut store, &module, &[]).expect("instantiate without unused host import");
  let main_fn = instance.get_typed_func::<(), f64>(&mut store, "main").expect("main");
  assert_eq!(main_fn.call(&mut store, ()).unwrap(), 42.0);
}

#[test]
fn cli_wasi_realtime_perceus_scopes_shared_prefix_dependency_package() {
  let home = tempfile::tempdir().expect("temp home");
  let work = tempfile::tempdir().expect("temp workdir");
  let dep_dir = work.path().join("acme-lib");
  fs::create_dir_all(&dep_dir).expect("create acme-lib dir");

  let dep_snapshot = r#"{} (:package |acme-lib) (:targets $ [] :wasm :wasi/realtime)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'acme.lib.api/helper) (:mode :native) (:reload-fn 'acme.lib.api/helper) (:target :wasm)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'acme.lib.api $ %{} 'FileEntry
      :defs $ {}
        'helper $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn helper (n) (&+ n 1)
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'unused-acme-import $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-import unused-acme-import (x) |custom-host |unused-acme-fn
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns acme.lib.api
"#;
  fs::write(dep_dir.join("calcit.cirru"), dep_snapshot).expect("write acme-lib snapshot");

  let app_snapshot = r#"{} (:package |acme-app)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'acme.app.main/main!) (:mode :native) (:reload-fn 'acme.app.main/reload!) (:target :wasm)
      :feature-policy $ {}
      :modules $ [] |./acme-lib/
      :type-slots $ {}
  :files $ {}
    'acme.app.types $ %{} 'FileEntry
      :defs $ {}
        'OutboundFrame $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct OutboundFrame (:sid UInt32) (:payload String)
          :examples $ []
          :schema $ quote StructDef
        'StepResult $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct StepResult
            :frames $ List acme.app.types/OutboundFrame
            :dirty Bool
            :reel-length UInt32
          :examples $ []
          :schema $ quote StructDef
        'EngineError $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum EngineError (:invalid-wire String) (:invalid-snapshot String) (:unknown-op String)
          :examples $ []
          :schema $ quote EnumDef
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns acme.app.types
    'acme.app.handlers $ %{} 'FileEntry
      :defs $ {}
        'to-u32 $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn to-u32 (n)
            match (number->uint32 n)
              (:ok v) v
              (:err _) $ .unwrap $ number->uint32 0
          :examples $ []
          :schema $ quote $ Fn Number (-> UInt32)
        'init-state $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export init-state (_snap)
            let ((_v (api/helper 1)))
              Result :ok &unit
          :examples $ []
          :schema $ quote $ Fn String (-> (Result Unit acme.app.types/EngineError))
        'on-connect $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export on-connect (_sid _now)
            Result :ok $ types/StepResult :frames ([]) :dirty false :reel-length (to-u32 0)
          :examples $ []
          :schema $ quote $ Fn UInt32 UInt64 (-> (Result acme.app.types/StepResult acme.app.types/EngineError))
        'on-message $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export on-message (_sid _p _op _now)
            Result :ok $ types/StepResult :frames ([]) :dirty false :reel-length (to-u32 0)
          :examples $ []
          :schema $ quote $ Fn UInt32 String String UInt64 (-> (Result acme.app.types/StepResult acme.app.types/EngineError))
        'on-disconnect $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export on-disconnect (_sid _now)
            Result :ok $ types/StepResult :frames ([]) :dirty false :reel-length (to-u32 0)
          :examples $ []
          :schema $ quote $ Fn UInt32 UInt64 (-> (Result acme.app.types/StepResult acme.app.types/EngineError))
        'export-snapshot $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export export-snapshot () |ok
          :examples $ []
          :schema $ quote $ Fn (-> String)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns acme.app.handlers
          :require
            acme.app.types :as types
            acme.lib.api :as api
    'acme.app.main $ %{} 'FileEntry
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
        :code $ quote $ ns acme.app.main
"#;
  let app_path = work.path().join("app.cirru");
  fs::write(&app_path, app_snapshot).expect("write app snapshot");

  let out = run_calcit(
    home.path(),
    &[
      "wasi",
      "--world",
      "realtime",
      "--boundary",
      "component",
      "--check-only",
      app_path.to_str().unwrap(),
    ],
  );
  assert!(
    out.status.success(),
    "shared-prefix dependency `acme.lib` unused `defwasm-import` must not break `acme.app` realtime check:\nstdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&out.stdout),
    String::from_utf8_lossy(&out.stderr)
  );
}

#[test]
fn cli_perceus_compiles_all_10_official_wasm_and_wasi_examples_and_deterministic_component_core() {
  let home = tempfile::tempdir().expect("temp home");
  let work = tempfile::tempdir().expect("temp workdir");

  // 1. Verify freestanding `calcit wasm --boundary component --perceus` emits valid, deterministic Canonical ABI core WASM.
  let out_a = work.path().join("polyglot_a.wasm");
  let out_b = work.path().join("polyglot_b.wasm");
  for dst in [&out_a, &out_b] {
    let build = run_calcit(
      home.path(),
      &[
        "wasm",
        "examples/wasi-component-polyglot/calcit.cirru",
        "--boundary",
        "component",
        "-o",
        dst.to_str().unwrap(),
      ],
    );
    assert!(
      build.status.success(),
      "calcit wasm --boundary component --perceus failed on wasi-component-polyglot:\nstdout:\n{}\nstderr:\n{}",
      String::from_utf8_lossy(&build.stdout),
      String::from_utf8_lossy(&build.stderr)
    );
  }
  let bytes_a = fs::read(&out_a).expect("read polyglot_a.wasm");
  let bytes_b = fs::read(&out_b).expect("read polyglot_b.wasm");
  assert_eq!(
    bytes_a, bytes_b,
    "Perceus Canonical ABI core module emit must be byte-for-byte deterministic"
  );
  wasmparser::Validator::new()
    .validate_all(&bytes_a)
    .expect("valid Canonical ABI core WASM module");
  let poly_engine = wasmtime::Engine::default();
  let poly_mod = wasmtime::Module::new(&poly_engine, &bytes_a).expect("compile Canonical ABI polyglot module");
  let realloc_ext = poly_mod.get_export("cabi_realloc").expect("must export cabi_realloc");
  let wasmtime::ExternType::Func(realloc_ty) = realloc_ext else {
    panic!("cabi_realloc must be a func export");
  };
  assert!(matches!(
    realloc_ty.params().collect::<Vec<_>>().as_slice(),
    [
      wasmtime::ValType::I32,
      wasmtime::ValType::I32,
      wasmtime::ValType::I32,
      wasmtime::ValType::I32
    ]
  ));
  assert!(matches!(
    realloc_ty.results().collect::<Vec<_>>().as_slice(),
    [wasmtime::ValType::I32]
  ));
  let tier_ext = poly_mod
    .get_export("tier-discount-percent")
    .expect("must export tier-discount-percent adapter");
  let wasmtime::ExternType::Func(tier_ty) = tier_ext else {
    panic!("tier-discount-percent must be a func export");
  };
  assert!(matches!(tier_ty.params().collect::<Vec<_>>().as_slice(), [wasmtime::ValType::I32]));
  assert!(matches!(tier_ty.results().collect::<Vec<_>>().as_slice(), [wasmtime::ValType::F64]));
  assert!(matches!(poly_mod.get_export("evaluate-quote"), Some(wasmtime::ExternType::Func(_))));
  assert!(matches!(
    poly_mod.get_export("format-quote-summary"),
    Some(wasmtime::ExternType::Func(_))
  ));

  // 2. Verify all 10 official WASM/WASI examples pass `--perceus --check-only`.
  let cases: &[(&str, &[&str])] = &[
    ("wasi-command", &["wasi", "examples/wasi-command/calcit.cirru", "--check-only"]),
    (
      "wasi-component-polyglot",
      &[
        "wasm",
        "examples/wasi-component-polyglot/calcit.cirru",
        "--boundary",
        "component",
        "--check-only",
      ],
    ),
    (
      "wasi-http-bff",
      &["wasi", "examples/wasi-http-bff/calcit.cirru", "--world", "http", "--check-only"],
    ),
    (
      "wasi-http-client",
      &[
        "wasm",
        "examples/wasi-http-client/calcit.cirru",
        "--boundary",
        "component",
        "--check-only",
      ],
    ),
    (
      "wasi-http-compose-rust",
      &[
        "wasi",
        "examples/wasi-http-compose-rust/calcit.cirru",
        "--world",
        "http",
        "--emit-core",
        "--check-only",
      ],
    ),
    (
      "wasi-http-db",
      &[
        "wasi",
        "examples/wasi-http-db/calcit.cirru",
        "--world",
        "http",
        "--emit-core",
        "--check-only",
      ],
    ),
    (
      "wasi-http-fullstack",
      &[
        "wasi",
        "examples/wasi-http-fullstack/calcit.cirru",
        "--world",
        "http",
        "--check-only",
      ],
    ),
    (
      "wasi-http-ssr",
      &["wasi", "examples/wasi-http-ssr/calcit.cirru", "--world", "http", "--check-only"],
    ),
    (
      "wasi-http-web-api",
      &["wasi", "examples/wasi-http-web-api/calcit.cirru", "--world", "http", "--check-only"],
    ),
    (
      "wasmcloud-http",
      &["wasi", "examples/wasmcloud-http/calcit.cirru", "--world", "http", "--check-only"],
    ),
  ];

  for (label, args) in cases {
    let out = run_calcit(home.path(), args);
    assert!(
      out.status.success(),
      "official example `{label}` failed `--perceus --check-only`:\nstdout:\n{}\nstderr:\n{}",
      String::from_utf8_lossy(&out.stdout),
      String::from_utf8_lossy(&out.stderr)
    );
  }
}

#[test]
fn cli_wasm_component_perceus_omits_unused_sibling_defwasm_import() {
  let home = tempfile::tempdir().expect("temp home");
  let work = tempfile::tempdir().expect("temp workdir");
  let snap_path = work.path().join("freestanding-sibling-import.cirru");
  let out_wasm = work.path().join("out.wasm");

  let snapshot = r#"{} (:package |standalone-unused-import)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/main!) (:target :wasm)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'app.host $ %{} 'FileEntry
      :defs $ {}
        'unused-sibling-import $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-import unused-sibling-import (x) |custom-host |unused-sibling-fn
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.host
    'app.main $ %{} 'FileEntry
      :defs $ {}
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.main
"#;
  fs::write(&snap_path, snapshot).expect("write snapshot");

  let build = run_calcit(
    home.path(),
    &[
      "wasm",
      snap_path.to_str().unwrap(),
      "--boundary",
      "component",
      "-o",
      out_wasm.to_str().unwrap(),
    ],
  );
  assert!(
    build.status.success(),
    "standalone component build failed:\nstdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&build.stdout),
    String::from_utf8_lossy(&build.stderr)
  );
  let wasm_bytes = fs::read(&out_wasm).expect("read out.wasm");
  let engine = wasmtime::Engine::default();
  let module = wasmtime::Module::new(&engine, &wasm_bytes).expect("compile core wasm");
  assert!(
    !module
      .imports()
      .any(|imp| imp.module() == "custom-host" || imp.name() == "unused-sibling-fn"),
    "unreferenced sibling `defwasm-import` must not be emitted into standalone component imports"
  );
}

#[test]
fn cli_wasi_command_perceus_prunes_unreachable_entry_defs_and_rejects_exports_and_imports() {
  let home = tempfile::tempdir().expect("temp home");
  let work = tempfile::tempdir().expect("temp workdir");

  // 1. Multi-entry fixture `tests/fixtures/wasi-command-03.cirru` contains unreachable negative-test
  // sibling definitions (`app.main/main-unsupported!`). Default `main!` must pass `--perceus --check-only`.
  let check_default = run_calcit(home.path(), &["wasi", "tests/fixtures/wasi-command-03.cirru", "--check-only"]);
  assert!(
    check_default.status.success(),
    "`tests/fixtures/wasi-command-03.cirru` default entry failed `wasi --perceus --check-only`:\nstdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&check_default.stdout),
    String::from_utf8_lossy(&check_default.stderr)
  );

  // Explicit `-i app.main/main-unsupported!` must still fail-closed under `--perceus`.
  let check_unsupported = run_calcit(
    home.path(),
    &[
      "wasi",
      "tests/fixtures/wasi-command-03.cirru",
      "--init-fn",
      "app.main/main-unsupported!",
      "--check-only",
    ],
  );
  assert!(!check_unsupported.status.success());

  // 2. `--world command --perceus` must reject `defwasm-export` with `E_WASI_COMMAND`.
  let export_snap = work.path().join("cmd-with-export.cirru");
  fs::write(
    &export_snap,
    r#"{} (:package |cmd-export-neg)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'app.main $ %{} 'FileEntry
      :defs $ {}
        'bad-export $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export bad-export () 1
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.main
"#,
  )
  .expect("write export_snap");
  let export_out = run_calcit(home.path(), &["wasi", export_snap.to_str().unwrap(), "--check-only"]);
  assert!(!export_out.status.success());
  let export_err = String::from_utf8_lossy(&export_out.stderr);
  assert!(export_err.contains("E_WASI_COMMAND"), "{export_err}");

  // 3. `--world command` accepts valid WIT `defwasm-import`, while rejecting non-WIT custom imports without `--emit-core` (`E_WASM_CAPABILITY`).
  let valid_import_snap = work.path().join("cmd-with-wit-import.cirru");
  fs::write(
    &valid_import_snap,
    r#"{} (:package |cmd-import-wit)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'app.main $ %{} 'FileEntry
      :defs $ {}
        'custom-ping $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-import custom-ping (x) |acme:custom/api@0.1.0 |ping
          :examples $ []
          :schema $ quote $ Fn String (-> String)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.main
"#,
  )
  .expect("write valid_import_snap");
  let valid_import_out = run_calcit(home.path(), &["wasi", valid_import_snap.to_str().unwrap(), "--check-only"]);
  assert!(
    valid_import_out.status.success(),
    "valid WIT defwasm-import on --world command should succeed, got:\n{}",
    String::from_utf8_lossy(&valid_import_out.stderr)
  );

  let import_snap = work.path().join("cmd-with-non-wit-import.cirru");
  fs::write(
    &import_snap,
    r#"{} (:package |cmd-import-neg)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'app.main $ %{} 'FileEntry
      :defs $ {}
        'bad-import $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-import bad-import (x) |raw_host |ping
          :examples $ []
          :schema $ quote $ Fn String (-> String)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.main
"#,
  )
  .expect("write import_snap");
  let import_out = run_calcit(home.path(), &["wasi", import_snap.to_str().unwrap(), "--check-only"]);
  assert!(!import_out.status.success());
  let import_err = String::from_utf8_lossy(&import_out.stderr);
  assert!(import_err.contains("E_WASM_CAPABILITY"), "{import_err}");
}

#[test]
fn cli_wasi_command_perceus_supports_wait_ms_and_bounded_walk_dir() {
  let home = tempfile::tempdir().expect("temp home");
  let work = tempfile::tempdir().expect("temp workdir");
  let host = work.path().join("host");
  let workspace = host.join("workspace");
  let alpha = workspace.join("alpha");
  let deep = alpha.join("deep");
  let zeta = workspace.join("zeta");
  let empty_sub = workspace.join("empty-sub");
  let outside = work.path().join("outside");
  for p in [&deep, &zeta, &empty_sub, &outside] {
    fs::create_dir_all(p).expect("create test directory");
  }
  fs::write(workspace.join("top.txt"), "top").unwrap();
  fs::write(alpha.join("a.txt"), "a").unwrap();
  fs::write(deep.join("leaf.txt"), "leaf").unwrap();
  fs::write(zeta.join("z.txt"), "z").unwrap();
  fs::write(outside.join("secret.txt"), "secret").unwrap();

  let mut at_limit = host.join("at-limit");
  let mut too_deep = host.join("too-deep");
  for depth in 1..=64 {
    at_limit = at_limit.join(format!("d{depth:02}"));
    too_deep = too_deep.join(format!("d{depth:02}"));
  }
  too_deep = too_deep.join("d65");
  fs::create_dir_all(&at_limit).unwrap();
  fs::create_dir_all(&too_deep).unwrap();
  fs::write(at_limit.join("leaf.txt"), "ok").unwrap();
  fs::write(too_deep.join("leaf.txt"), "too-deep").unwrap();

  #[cfg(unix)]
  {
    std::os::unix::fs::symlink(&outside, workspace.join("link-dir")).expect("create directory symlink");
  }

  // 1. Preview 1 `wait-ms` / `&wait-ms` module build & validation.
  let wait_p1_snap = work.path().join("wait-p1.cirru");
  fs::write(
    &wait_p1_snap,
    r#"{} (:package |wasi-wait-p1)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'app.main $ %{} 'FileEntry
      :defs $ {}
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            assert= (Result :ok &unit) (wait-ms 0)
            assert= (Result :ok &unit) (wait-ms 2)
            assert= true $ result:err? (wait-ms 1.5)
            assert= true $ result:err? (wait-ms -1)
            assert= true $ result:err? (wait-ms 4294967296)
            assert= true $ result:err? (&wait-ms Result 0.25 |bad-ms)
            println |perceus-wait-p1-ok
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.main
"#,
  )
  .unwrap();
  let wait_p1_wasm = work.path().join("wait_p1.wasm");
  let build_p1 = run_calcit(
    home.path(),
    &[
      "wasi",
      wait_p1_snap.to_str().unwrap(),
      "--boundary",
      "native",
      "-o",
      wait_p1_wasm.to_str().unwrap(),
    ],
  );
  assert!(build_p1.status.success(), "{}", String::from_utf8_lossy(&build_p1.stderr));
  let _ = Module::from_file(&Engine::default(), &wait_p1_wasm).expect("valid Preview 1 wait-ms module");

  // 2. WASI 0.3.1 Component `wait-ms` + `.read-dir` + `.walk-dir` + `try-read-dir` + `&fs-read-dir`.
  let expected_shallow = if cfg!(unix) {
    "([] (fs:path |host/workspace/alpha) (fs:path |host/workspace/empty-sub) (fs:path |host/workspace/link-dir) (fs:path |host/workspace/top.txt) (fs:path |host/workspace/zeta))"
  } else {
    "([] (fs:path |host/workspace/alpha) (fs:path |host/workspace/empty-sub) (fs:path |host/workspace/top.txt) (fs:path |host/workspace/zeta))"
  };
  let expected_recursive = if cfg!(unix) {
    "([] (fs:path |host/workspace/alpha) (fs:path |host/workspace/alpha/a.txt) (fs:path |host/workspace/alpha/deep) (fs:path |host/workspace/alpha/deep/leaf.txt) (fs:path |host/workspace/empty-sub) (fs:path |host/workspace/link-dir) (fs:path |host/workspace/top.txt) (fs:path |host/workspace/zeta) (fs:path |host/workspace/zeta/z.txt))"
  } else {
    "([] (fs:path |host/workspace/alpha) (fs:path |host/workspace/alpha/a.txt) (fs:path |host/workspace/alpha/deep) (fs:path |host/workspace/alpha/deep/leaf.txt) (fs:path |host/workspace/empty-sub) (fs:path |host/workspace/top.txt) (fs:path |host/workspace/zeta) (fs:path |host/workspace/zeta/z.txt))"
  };
  let walk_snap = work.path().join("walk-03.cirru");
  fs::write(
    &walk_snap,
    format!(
      r#"{{}} (:package |wasi-walk-perceus)
  :entries $ {{}} $ :default
    {{}} (:description |) (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/main!)
      :feature-policy $ {{}}
      :modules $ []
      :type-slots $ {{}}
  :files $ {{}}
    'app.main $ %{{}} 'FileEntry
      :defs $ {{}}
        'main! $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            assert= (Result :ok &unit) (wait-ms 0)
            assert= (Result :ok &unit) (wait-ms 2)
            assert= true $ result:err? (wait-ms 1.5)
            assert= true $ result:err? (wait-ms -1)
            assert= true $ result:err? (wait-ms 4294967296)
            let
                expected-shallow {expected_shallow}
                expected-recursive {expected_recursive}
                dyn-true $ not (empty? (get-args))
                dyn-false $ not dyn-true
                shallow $ .read-dir (fs:path |host/workspace)
                walked $ .walk-dir (fs:path |host/workspace)
                dyn-shallow $ &fs-read-dir Result (do (println |proto-once) FsPath) |host/workspace |walk-err dyn-false
                dyn-walked $ &fs-read-dir Result FsPath |host/workspace |walk-err dyn-true
                compat-walked $ try-read-dir |host/workspace/zeta (Option :some true)
              assert= (Result :ok expected-shallow) shallow
              assert= (Result :ok expected-recursive) walked
              assert= (Result :ok expected-shallow) dyn-shallow
              assert= (Result :ok expected-recursive) dyn-walked
              assert= (Result :ok ([] |host/workspace/zeta/z.txt)) compat-walked
              assert= true $ result:err? $ .walk-dir (fs:path |host/workspace/missing)
              assert= true $ result:err? $ .walk-dir (fs:path |host/workspace/../../outside)
              assert= true $ result:ok? $ .walk-dir (fs:path |host/at-limit)
              assert= true $ result:err? $ .walk-dir (fs:path |host/too-deep)
              println |perceus-walk-03-ok
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io)
      :ns $ %{{}} 'NsEntry (:doc |)
        :code $ quote $ ns app.main
"#
    ),
  )
  .unwrap();
  let walk_wasm = work.path().join("walk_03.wasm");
  let build_walk = run_calcit(
    home.path(),
    &["wasi", walk_snap.to_str().unwrap(), "-o", walk_wasm.to_str().unwrap()],
  );
  assert!(build_walk.status.success(), "{}", String::from_utf8_lossy(&build_walk.stderr));
  Component::from_file(&build_p3_component_engine(), &walk_wasm).expect("valid WASI 0.3.1 walk-dir/wait-ms Component");

  let Some(wasmtime_cli) = find_wasmtime_cli() else {
    return;
  };
  let p1_run = Command::new(&wasmtime_cli)
    .arg("run")
    .arg(&wait_p1_wasm)
    .output()
    .expect("run Preview 1 wait-ms module");
  assert!(p1_run.status.success(), "{}", String::from_utf8_lossy(&p1_run.stderr));
  assert_eq!(String::from_utf8_lossy(&p1_run.stdout).trim(), "perceus-wait-p1-ok");

  let preopen_arg = format!("{}::host", host.display());
  let comp_run = Command::new(&wasmtime_cli)
    .args([
      "run",
      "-S",
      "p3",
      "-W",
      "component-model-async-stackful=y",
      "-W",
      "component-model-more-async-builtins=y",
      "--dir",
      &preopen_arg,
    ])
    .arg(&walk_wasm)
    .output()
    .expect("run WASI 0.3.1 Perceus walk-dir/wait-ms Component");
  assert!(
    comp_run.status.success(),
    "stdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&comp_run.stdout),
    String::from_utf8_lossy(&comp_run.stderr)
  );
  assert_eq!(String::from_utf8_lossy(&comp_run.stdout).trim(), "proto-once\nperceus-walk-03-ok");
}

#[test]
fn cli_wasi_http_perceus_enforces_db_and_upstream_import_contracts_and_prunes_unused_upstream() {
  let home = tempfile::tempdir().expect("temp home");
  let work = tempfile::tempdir().expect("temp workdir");

  let make_http_snap = |extra_defs: &str| -> String {
    format!(
      r#"{{}} (:package |http-contract-perceus)
  :entries $ {{}} $ :default
    {{}} (:description |) (:init-fn 'app.main/handle) (:mode :native) (:reload-fn 'app.main/handle)
      :feature-policy $ {{}}
      :modules $ []
      :type-slots $ {{}}
  :files $ {{}}
    'app.main $ %{{}} 'FileEntry
      :defs $ {{}}
{extra_defs}
        'handle $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defn handle (_req)
            Result :ok $ HttpResponse :status 200 :headers ([]) :body (HttpBody :text |ok)
          :examples $ []
          :schema $ quote $ Fn HttpRequest (-> (Result HttpResponse String))
      :ns $ %{{}} 'NsEntry (:doc |)
        :code $ quote $ ns app.main
"#
    )
  };

  // 1a. Valid WIT custom import (`acme:service/rpc@0.1.0`) without `--emit-core` now succeeds
  // via automatic WIT world assembly and emits a validated Component.
  let custom_snap = work.path().join("http-custom.cirru");
  fs::write(
    &custom_snap,
    make_http_snap(
      r#"        'custom-call $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-import custom-call (x) |acme:service/rpc@0.1.0 |call
          :examples $ []
          :schema $ quote $ Fn String (-> String)"#,
    ),
  )
  .unwrap();
  let custom_out = run_calcit(
    home.path(),
    &["wasi", custom_snap.to_str().unwrap(), "--world", "http", "--check-only"],
  );
  assert!(
    custom_out.status.success(),
    "valid WIT custom import should auto-assemble on --world http:\n{}",
    String::from_utf8_lossy(&custom_out.stderr)
  );

  // 1b. Non-WIT custom module name (`raw_host`) without `--emit-core` must fail with `E_WASM_CAPABILITY`.
  let non_wit_snap = work.path().join("http-non-wit.cirru");
  fs::write(
    &non_wit_snap,
    make_http_snap(
      r#"        'custom-call $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-import custom-call (x) |raw_host |call
          :examples $ []
          :schema $ quote $ Fn String (-> String)"#,
    ),
  )
  .unwrap();
  let non_wit_out = run_calcit(
    home.path(),
    &["wasi", non_wit_snap.to_str().unwrap(), "--world", "http", "--check-only"],
  );
  assert!(!non_wit_out.status.success());
  let non_wit_err = String::from_utf8_lossy(&non_wit_out.stderr);
  assert!(non_wit_err.contains("E_WASM_CAPABILITY"), "{non_wit_err}");

  // 2. Reserved `wasi:*` import with `--emit-core` must fail with `E_WASI_HTTP`.
  let reserved_snap = work.path().join("http-reserved.cirru");
  fs::write(
    &reserved_snap,
    make_http_snap(
      r#"        'override-now $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-import override-now () |wasi:clocks/monotonic-clock@0.2.12 |now
          :examples $ []
          :schema $ quote $ Fn (-> UInt64)"#,
    ),
  )
  .unwrap();
  let reserved_out = run_calcit(
    home.path(),
    &[
      "wasi",
      reserved_snap.to_str().unwrap(),
      "--world",
      "http",
      "--emit-core",
      "--check-only",
    ],
  );
  assert!(!reserved_out.status.success());
  let reserved_err = String::from_utf8_lossy(&reserved_out.stderr);
  assert!(reserved_err.contains("E_WASI_HTTP"), "{reserved_err}");

  // 3. Unsupported Canonical ABI type on `calcit:db/sql@0.1.0` must report both
  // `E_WASI_HTTP` and `E_COMPONENT_IR_CONTRACT`.
  let bad_db_cabi = work.path().join("http-bad-db-cabi.cirru");
  fs::write(
    &bad_db_cabi,
    make_http_snap(
      r#"        'db-query $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-import db-query (sql params) |calcit:db/sql@0.1.0 |query
          :examples $ []
          :schema $ quote $ Fn String (Map String String) (-> String)"#,
    ),
  )
  .unwrap();
  let bad_db_out = run_calcit(
    home.path(),
    &["wasi", bad_db_cabi.to_str().unwrap(), "--world", "http", "--check-only"],
  );
  assert!(!bad_db_out.status.success());
  let bad_db_err = String::from_utf8_lossy(&bad_db_out.stderr);
  assert!(
    bad_db_err.contains("E_WASI_HTTP") && bad_db_err.contains("E_COMPONENT_IR_CONTRACT"),
    "{bad_db_err}"
  );

  // 4. Invalid `calcit:http/upstream@0.1.0` signature must fail with `E_WASI_HTTP`.
  let bad_upstream = work.path().join("http-bad-upstream.cirru");
  fs::write(
    &bad_upstream,
    make_http_snap(
      r#"        'send $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-import send (url) |calcit:http/upstream@0.1.0 |send
          :examples $ []
          :schema $ quote $ Fn String (-> String)"#,
    ),
  )
  .unwrap();
  let bad_up_out = run_calcit(
    home.path(),
    &["wasi", bad_upstream.to_str().unwrap(), "--world", "http", "--check-only"],
  );
  assert!(!bad_up_out.status.success());
  let bad_up_err = String::from_utf8_lossy(&bad_up_out.stderr);
  assert!(bad_up_err.contains("E_WASI_HTTP"), "{bad_up_err}");

  // 5. Valid but unreferenced `calcit:http/upstream@0.1.0` import passes validation and is pruned
  // from the emitted Component so `wasi:http/outgoing-handler` is not imported.
  let unused_upstream = work.path().join("http-unused-upstream.cirru");
  fs::write(
    &unused_upstream,
    make_http_snap(
      r#"        'Method $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum Method (:get) (:post)
          :examples $ []
          :schema $ quote EnumDef
        'Header $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Header (:name String) (:value Buffer)
          :examples $ []
          :schema $ quote StructDef
        'Response $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Response (:body Buffer) (:headers (List app.main/Header)) (:status UInt16)
          :examples $ []
          :schema $ quote StructDef
        'Failure $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum Failure (:capability-denied) (:deadline) (:invalid-limit) (:invalid-target) (:request-too-large) (:response-too-large) (:transport String)
          :examples $ []
          :schema $ quote EnumDef
        'send $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-import send (method path body timeout-ms max-bytes) |calcit:http/upstream@0.1.0 |send
          :examples $ []
          :schema $ quote $ Fn app.main/Method String Buffer UInt32 UInt32 (-> (Result app.main/Response app.main/Failure))"#,
    ),
  )
  .unwrap();
  let unused_up_wasm = work.path().join("unused_upstream.wasm");
  let unused_up_out = run_calcit(
    home.path(),
    &[
      "wasi",
      unused_upstream.to_str().unwrap(),
      "--world",
      "http",
      "-o",
      unused_up_wasm.to_str().unwrap(),
    ],
  );
  assert!(unused_up_out.status.success(), "{}", String::from_utf8_lossy(&unused_up_out.stderr));
  let engine = build_p3_component_engine();
  let comp = Component::from_file(&engine, &unused_up_wasm).expect("valid HTTP proxy component");
  assert!(
    !comp
      .component_type()
      .imports(&engine)
      .any(|(name, _)| name.starts_with("wasi:http/outgoing-handler")),
    "unreferenced `calcit:http/upstream@0.1.0` must not pull `wasi:http/outgoing-handler` into the emitted Component"
  );
}

#[test]
fn default_wasm_and_wasi_emit_perceus_and_reject_removed_legacy_flag() {
  let home = tempfile::tempdir().unwrap();
  let work = tempfile::tempdir().unwrap();
  let snap = work.path().join("default_perceus.cirru");
  fs::write(
    &snap,
    r#"{} (:package |app)
  :about "|Verify Perceus RC is the sole WASM/WASI backend and --legacy-wasm is rejected."
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/reload!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'app.main
    %{} 'FileEntry
      :defs $ {}
        'add2 $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export add2 (a b) (+ a b)
          :examples $ []
          :schema $ quote $ Fn Number Number (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'reload! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.main
"#,
  )
  .unwrap();

  let engine = Engine::default();

  // 1. Default `calcit wasm` (no `--perceus` flag) emits Perceus RC module (`__perceus_live_allocs`, no `__arena_base`).
  let default_wasm = work.path().join("default.wasm");
  let out_default = run_calcit(home.path(), &["wasm", snap.to_str().unwrap(), "-o", default_wasm.to_str().unwrap()]);
  assert!(out_default.status.success(), "{}", String::from_utf8_lossy(&out_default.stderr));
  let mod_default = Module::from_file(&engine, &default_wasm).expect("valid default Perceus WASM");
  let default_exports: HashSet<String> = mod_default.exports().map(|e| e.name().to_owned()).collect();
  assert!(
    default_exports.contains("__perceus_live_allocs"),
    "default `calcit wasm` must emit Perceus RC exports, got {default_exports:?}"
  );
  assert!(
    !default_exports.contains("__arena_base"),
    "default `calcit wasm` must not emit legacy arena globals, got {default_exports:?}"
  );

  // 2. `--perceus` compatibility alias was removed in 0.65.0 and reports migration guidance.
  let out_alias = run_calcit(home.path(), &["wasm", "--perceus", snap.to_str().unwrap(), "--check-only"]);
  assert!(
    !out_alias.status.success(),
    "`calcit wasm --perceus` must fail after 0.65.0 retirement"
  );
  let alias_stderr = String::from_utf8_lossy(&out_alias.stderr);
  assert!(
    alias_stderr.contains("was removed in 0.65.0") && alias_stderr.contains("calcit wasm"),
    "expected 0.65.0 removal guidance for `wasm --perceus`, got:\n{alias_stderr}"
  );

  // 3. `--legacy-wasm` is rejected after legacy `emit_wasm` removal.
  let out_legacy = run_calcit(home.path(), &["wasm", "--legacy-wasm", snap.to_str().unwrap(), "--check-only"]);
  assert!(
    !out_legacy.status.success(),
    "`calcit wasm --legacy-wasm` must fail after retirement"
  );

  let out_legacy_wasi = run_calcit(home.path(), &["wasi", "--legacy-wasm", snap.to_str().unwrap(), "--check-only"]);
  assert!(
    !out_legacy_wasi.status.success(),
    "`calcit wasi --legacy-wasm` must fail after retirement"
  );

  // 4. Default `calcit wasi` emits a valid WASI 0.3.1 Component via Perceus RC,
  // while retired `wasi --perceus` reports 0.65.0 migration guidance.
  let wasi_default = work.path().join("wasi_default.wasm");
  let out_wasi_default = run_calcit(
    home.path(),
    &["wasi", "examples/wasi-command/calcit.cirru", "-o", wasi_default.to_str().unwrap()],
  );
  assert!(
    out_wasi_default.status.success(),
    "{}",
    String::from_utf8_lossy(&out_wasi_default.stderr)
  );
  let out_wasi_alias = run_calcit(
    home.path(),
    &["wasi", "--perceus", "examples/wasi-command/calcit.cirru", "--check-only"],
  );
  assert!(
    !out_wasi_alias.status.success(),
    "`calcit wasi --perceus` must fail after 0.65.0 retirement"
  );
  let wasi_alias_stderr = String::from_utf8_lossy(&out_wasi_alias.stderr);
  assert!(
    wasi_alias_stderr.contains("was removed in 0.65.0") && wasi_alias_stderr.contains("calcit wasi"),
    "expected 0.65.0 removal guidance for `wasi --perceus`, got:\n{wasi_alias_stderr}"
  );
}

#[test]
fn preview1_wasi_default_perceus_executes_env_args_fs_edn_and_number_fits_zero_leaks() {
  #[derive(Default)]
  struct MockP1Host {
    args: Vec<String>,
    envs: Vec<String>,
    files: HashMap<String, Vec<u8>>,
    open_files: HashMap<i32, (String, bool, usize)>,
    next_fd: i32,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    exit_code: Option<i32>,
    partial_io: bool,
  }

  fn run_p1_module(wasm_path: &Path, mut host: MockP1Host) -> (MockP1Host, i32) {
    host.next_fd = 5;
    let engine = Engine::default();
    let module = Module::from_file(&engine, wasm_path).expect("compile Preview 1 WASM");
    let mut linker = Linker::<MockP1Host>::new(&engine);

    linker
      .func_wrap(
        "wasi_snapshot_preview1",
        "args_sizes_get",
        |mut c: Caller<'_, MockP1Host>, argc_ptr: i32, size_ptr: i32| -> i32 {
          let count = c.data().args.len() as u32;
          let size: u32 = c.data().args.iter().map(|s| s.len() as u32 + 1).sum();
          let mem = c.get_export("memory").unwrap().into_memory().unwrap();
          mem.data_mut(&mut c)[argc_ptr as usize..argc_ptr as usize + 4].copy_from_slice(&count.to_le_bytes());
          mem.data_mut(&mut c)[size_ptr as usize..size_ptr as usize + 4].copy_from_slice(&size.to_le_bytes());
          0
        },
      )
      .unwrap();
    linker
      .func_wrap(
        "wasi_snapshot_preview1",
        "args_get",
        |mut c: Caller<'_, MockP1Host>, argv_ptr: i32, buf_ptr: i32| -> i32 {
          let args = c.data().args.clone();
          let mem = c.get_export("memory").unwrap().into_memory().unwrap();
          let mut cur = buf_ptr as u32;
          for (i, a) in args.iter().enumerate() {
            let slot = argv_ptr as usize + i * 4;
            mem.data_mut(&mut c)[slot..slot + 4].copy_from_slice(&cur.to_le_bytes());
            let bytes = a.as_bytes();
            mem.data_mut(&mut c)[cur as usize..cur as usize + bytes.len()].copy_from_slice(bytes);
            mem.data_mut(&mut c)[cur as usize + bytes.len()] = 0;
            cur += bytes.len() as u32 + 1;
          }
          0
        },
      )
      .unwrap();
    linker
      .func_wrap(
        "wasi_snapshot_preview1",
        "environ_sizes_get",
        |mut c: Caller<'_, MockP1Host>, cnt_ptr: i32, size_ptr: i32| -> i32 {
          let count = c.data().envs.len() as u32;
          let size: u32 = c.data().envs.iter().map(|s| s.len() as u32 + 1).sum();
          let mem = c.get_export("memory").unwrap().into_memory().unwrap();
          mem.data_mut(&mut c)[cnt_ptr as usize..cnt_ptr as usize + 4].copy_from_slice(&count.to_le_bytes());
          mem.data_mut(&mut c)[size_ptr as usize..size_ptr as usize + 4].copy_from_slice(&size.to_le_bytes());
          0
        },
      )
      .unwrap();
    linker
      .func_wrap(
        "wasi_snapshot_preview1",
        "environ_get",
        |mut c: Caller<'_, MockP1Host>, env_ptr: i32, buf_ptr: i32| -> i32 {
          let envs = c.data().envs.clone();
          let mem = c.get_export("memory").unwrap().into_memory().unwrap();
          let mut cur = buf_ptr as u32;
          for (i, e) in envs.iter().enumerate() {
            let slot = env_ptr as usize + i * 4;
            mem.data_mut(&mut c)[slot..slot + 4].copy_from_slice(&cur.to_le_bytes());
            let bytes = e.as_bytes();
            mem.data_mut(&mut c)[cur as usize..cur as usize + bytes.len()].copy_from_slice(bytes);
            mem.data_mut(&mut c)[cur as usize + bytes.len()] = 0;
            cur += bytes.len() as u32 + 1;
          }
          0
        },
      )
      .unwrap();
    linker
      .func_wrap(
        "wasi_snapshot_preview1",
        "fd_prestat_get",
        |mut c: Caller<'_, MockP1Host>, fd: i32, ptr: i32| -> i32 {
          if fd != 3 {
            return 8;
          }
          let mem = c.get_export("memory").unwrap().into_memory().unwrap();
          mem.data_mut(&mut c)[ptr as usize] = 0;
          mem.data_mut(&mut c)[ptr as usize + 4..ptr as usize + 8].copy_from_slice(&(b"/workspace".len() as u32).to_le_bytes());
          0
        },
      )
      .unwrap();
    linker
      .func_wrap(
        "wasi_snapshot_preview1",
        "fd_prestat_dir_name",
        |mut c: Caller<'_, MockP1Host>, fd: i32, ptr: i32, len: i32| -> i32 {
          assert_eq!(fd, 3);
          let name = b"/workspace";
          assert_eq!(len as usize, name.len());
          let mem = c.get_export("memory").unwrap().into_memory().unwrap();
          mem.data_mut(&mut c)[ptr as usize..ptr as usize + name.len()].copy_from_slice(name);
          0
        },
      )
      .unwrap();
    linker
      .func_wrap(
        "wasi_snapshot_preview1",
        "path_open",
        |mut c: Caller<'_, MockP1Host>,
         fd: i32,
         _dirflags: i32,
         p_ptr: i32,
         p_len: i32,
         oflags: i32,
         _rb: i64,
         _ri: i64,
         _ff: i32,
         out_ptr: i32|
         -> i32 {
          if fd != 3 {
            return 8;
          }
          let mem = c.get_export("memory").unwrap().into_memory().unwrap();
          let rel = std::str::from_utf8(&mem.data(&c)[p_ptr as usize..(p_ptr + p_len) as usize])
            .unwrap()
            .to_owned();
          let write_mode = oflags == 9;
          if write_mode {
            c.data_mut().files.insert(rel.clone(), Vec::new());
          } else if !c.data().files.contains_key(&rel) {
            return 44;
          }
          let new_fd = c.data().next_fd;
          c.data_mut().next_fd += 1;
          c.data_mut().open_files.insert(new_fd, (rel, write_mode, 0));
          let mem = c.get_export("memory").unwrap().into_memory().unwrap();
          mem.data_mut(&mut c)[out_ptr as usize..out_ptr as usize + 4].copy_from_slice(&(new_fd as u32).to_le_bytes());
          0
        },
      )
      .unwrap();
    linker
      .func_wrap(
        "wasi_snapshot_preview1",
        "fd_filestat_get",
        |mut c: Caller<'_, MockP1Host>, fd: i32, stat_ptr: i32| -> i32 {
          let Some((path, _, _)) = c.data().open_files.get(&fd).cloned() else {
            return 8;
          };
          let sz = c.data().files.get(&path).map_or(0, Vec::len) as u64;
          let mem = c.get_export("memory").unwrap().into_memory().unwrap();
          assert_eq!(stat_ptr % 8, 0);
          mem.data_mut(&mut c)[stat_ptr as usize..stat_ptr as usize + 64].fill(0);
          mem.data_mut(&mut c)[stat_ptr as usize + 32..stat_ptr as usize + 40].copy_from_slice(&sz.to_le_bytes());
          0
        },
      )
      .unwrap();
    linker
      .func_wrap(
        "wasi_snapshot_preview1",
        "fd_read",
        |mut c: Caller<'_, MockP1Host>, fd: i32, iovs_ptr: i32, iovs_len: i32, nread_ptr: i32| -> i32 {
          assert_eq!(iovs_len, 1);
          let Some((path, write_mode, off)) = c.data().open_files.get(&fd).cloned() else {
            return 8;
          };
          if write_mode {
            return 8;
          }
          let data = c.data().files.get(&path).unwrap().clone();
          let partial = c.data().partial_io;
          let mem = c.get_export("memory").unwrap().into_memory().unwrap();
          let dst_ptr = u32::from_le_bytes(mem.data(&c)[iovs_ptr as usize..iovs_ptr as usize + 4].try_into().unwrap()) as usize;
          let req_len = u32::from_le_bytes(mem.data(&c)[iovs_ptr as usize + 4..iovs_ptr as usize + 8].try_into().unwrap()) as usize;
          let avail = data.len().saturating_sub(off);
          let take = if partial { req_len.min(2).min(avail) } else { req_len.min(avail) };
          mem.data_mut(&mut c)[dst_ptr..dst_ptr + take].copy_from_slice(&data[off..off + take]);
          mem.data_mut(&mut c)[nread_ptr as usize..nread_ptr as usize + 4].copy_from_slice(&(take as u32).to_le_bytes());
          c.data_mut().open_files.get_mut(&fd).unwrap().2 += take;
          0
        },
      )
      .unwrap();
    linker
      .func_wrap(
        "wasi_snapshot_preview1",
        "fd_write",
        |mut c: Caller<'_, MockP1Host>, fd: i32, iovs_ptr: i32, iovs_len: i32, nwritten_ptr: i32| -> i32 {
          let partial = c.data().partial_io;
          let mem = c.get_export("memory").unwrap().into_memory().unwrap();
          let mut total = 0usize;
          let mut chunks = Vec::new();
          for i in 0..iovs_len as usize {
            let base = iovs_ptr as usize + i * 8;
            let ptr = u32::from_le_bytes(mem.data(&c)[base..base + 4].try_into().unwrap()) as usize;
            let len = u32::from_le_bytes(mem.data(&c)[base + 4..base + 8].try_into().unwrap()) as usize;
            let take = if fd > 2 && partial { len.min(3) } else { len };
            chunks.extend_from_slice(&mem.data(&c)[ptr..ptr + take]);
            total += take;
            if fd > 2 && partial {
              break;
            }
          }
          if fd == 1 {
            c.data_mut().stdout.extend_from_slice(&chunks);
          } else if fd == 2 {
            c.data_mut().stderr.extend_from_slice(&chunks);
          } else if let Some((path, true, _)) = c.data().open_files.get(&fd).cloned() {
            c.data_mut().files.get_mut(&path).unwrap().extend_from_slice(&chunks);
          } else {
            return 8;
          }
          let mem = c.get_export("memory").unwrap().into_memory().unwrap();
          mem.data_mut(&mut c)[nwritten_ptr as usize..nwritten_ptr as usize + 4].copy_from_slice(&(total as u32).to_le_bytes());
          0
        },
      )
      .unwrap();
    linker
      .func_wrap(
        "wasi_snapshot_preview1",
        "fd_close",
        |mut c: Caller<'_, MockP1Host>, fd: i32| -> i32 { if c.data_mut().open_files.remove(&fd).is_some() { 0 } else { 8 } },
      )
      .unwrap();
    linker
      .func_wrap(
        "wasi_snapshot_preview1",
        "proc_exit",
        |mut c: Caller<'_, MockP1Host>, code: i32| -> Result<(), wasmtime::Error> {
          c.data_mut().exit_code = Some(code);
          Err(wasmtime::Error::msg(format!("proc_exit({code})")))
        },
      )
      .unwrap();

    let mut store = Store::new(&engine, host);
    let instance = linker.instantiate(&mut store, &module).expect("instantiate Preview 1 module");
    let start = instance.get_typed_func::<(), ()>(&mut store, "_start").expect("_start");
    let live_allocs = instance
      .get_typed_func::<(), i32>(&mut store, "__perceus_live_allocs")
      .expect("__perceus_live_allocs");
    if let Err(err) = start.call(&mut store, ()) {
      assert!(
        store.data().exit_code.is_some(),
        "unexpected Preview 1 trap on {:?} (stdout={:?}, stderr={:?}): {err}",
        wasm_path.file_name(),
        String::from_utf8_lossy(&store.data().stdout),
        String::from_utf8_lossy(&store.data().stderr)
      );
    }
    let live = if store.data().exit_code.is_none() {
      live_allocs.call(&mut store, ()).unwrap()
    } else {
      0
    };
    (store.into_data(), live)
  }

  let home = tempfile::tempdir().unwrap();
  let work = tempfile::tempdir().unwrap();

  // 1. `test-wasi-command.cirru` default `main!` (`get-args` + `get-env` + `stdout`/`stderr`).
  let cmd_wasm = work.path().join("cmd_main.wasm");
  let out = run_calcit(
    home.path(),
    &[
      "wasi",
      "--boundary",
      "native",
      "calcit/test-wasi-command.cirru",
      "-o",
      cmd_wasm.to_str().unwrap(),
    ],
  );
  assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
  let (h1, live1) = run_p1_module(
    &cmd_wasm,
    MockP1Host {
      args: vec!["program.wasm".into(), "alpha".into(), "参数".into()],
      envs: vec!["OTHER=1".into(), "CALCIT_WASI_TEST_ENV=环境".into()],
      ..Default::default()
    },
  );
  assert_eq!(live1, 0, "default main! must not leak Perceus allocations");
  let stdout1 = String::from_utf8(h1.stdout).unwrap();
  assert!(stdout1.contains("WASI-stdout: 你好\n"), "{stdout1}");
  assert!(stdout1.contains("WASI-env: 环境\n"), "{stdout1}");
  assert!(
    stdout1.contains("WASI-arg: alpha\n") && stdout1.contains("WASI-arg: 参数\n"),
    "{stdout1}"
  );
  assert_eq!(String::from_utf8(h1.stderr).unwrap(), "WASI-stderr: 42\n");

  let (h1_miss, live1_miss) = run_p1_module(
    &cmd_wasm,
    MockP1Host {
      envs: vec!["A=x".into()],
      ..Default::default()
    },
  );
  assert_eq!(live1_miss, 0);
  assert!(String::from_utf8(h1_miss.stdout).unwrap().contains("WASI-env: missing\n"));

  // 2. `filesystem-main!` with partial `fd_read` (2B) and partial `fd_write` (3B).
  let fs_wasm = work.path().join("fs_main.wasm");
  let out_fs = run_calcit(
    home.path(),
    &[
      "wasi",
      "--boundary",
      "native",
      "calcit/test-wasi-command.cirru",
      "--init-fn",
      "app.main/filesystem-main!",
      "-o",
      fs_wasm.to_str().unwrap(),
    ],
  );
  assert!(out_fs.status.success(), "{}", String::from_utf8_lossy(&out_fs.stderr));
  let mut fs_files = HashMap::new();
  fs_files.insert("input.txt".into(), "WASI-file: 你好".as_bytes().to_vec());
  let (h_fs, live_fs) = run_p1_module(
    &fs_wasm,
    MockP1Host {
      files: fs_files,
      partial_io: true,
      ..Default::default()
    },
  );
  assert_eq!(live_fs, 0, "filesystem-main! must not leak Perceus allocations");
  assert_eq!(String::from_utf8(h_fs.stdout).unwrap(), "WASI-filesystem: ok\n");
  assert_eq!(String::from_utf8(h_fs.files["output.txt"].clone()).unwrap(), "WASI-written: 好");

  // 3. `edn-parse-main!`, `edn-nominal-roundtrip-main!`, and `number-fits-unknown-main!`.
  for (init_fn, expected_line) in [
    ("app.main/edn-parse-main!", "WASI-typed-EDN-scalars:-ok"),
    ("app.main/edn-nominal-roundtrip-main!", "WASI-nominal-typed-EDN:-ok"),
    ("app.main/number-fits-unknown-main!", "WASI-number-fits-unknown:-ok"),
  ] {
    let w = work.path().join(format!("{}.wasm", init_fn.replace(['/', '!'], "_")));
    let b = run_calcit(
      home.path(),
      &[
        "wasi",
        "--boundary",
        "native",
        "calcit/test-wasi-command.cirru",
        "--init-fn",
        init_fn,
        "-o",
        w.to_str().unwrap(),
      ],
    );
    assert!(b.status.success(), "{init_fn}: {}", String::from_utf8_lossy(&b.stderr));
    let (h, live) = run_p1_module(&w, MockP1Host::default());
    assert_eq!(live, 0, "{init_fn} leaked {live} Perceus allocations");
    assert_eq!(String::from_utf8(h.stdout).unwrap().trim(), expected_line, "{init_fn}");
  }

  // 4. `examples/wasi-command/calcit.cirru` starter (`main!`) and `manifest-main!` on Preview 1.
  let starter_wasm = work.path().join("starter.wasm");
  let b_starter = run_calcit(
    home.path(),
    &[
      "wasi",
      "--boundary",
      "native",
      "examples/wasi-command/calcit.cirru",
      "-o",
      starter_wasm.to_str().unwrap(),
    ],
  );
  assert!(b_starter.status.success(), "{}", String::from_utf8_lossy(&b_starter.stderr));
  let mut starter_files = HashMap::new();
  starter_files.insert("input.txt".into(), b"payload".to_vec());
  let (h_starter, live_starter) = run_p1_module(
    &starter_wasm,
    MockP1Host {
      args: vec!["program.wasm".into(), "workspace/input.txt".into(), "workspace/output.txt".into()],
      envs: vec!["WASI_PREFIX=prefix: ".into()],
      files: starter_files,
      ..Default::default()
    },
  );
  assert_eq!(live_starter, 0);
  assert!(String::from_utf8(h_starter.stdout).unwrap().contains("workspace/output.txt"));
  assert_eq!(String::from_utf8(h_starter.files["output.txt"].clone()).unwrap(), "prefix: payload");

  let manifest_wasm = work.path().join("manifest.wasm");
  let b_manifest = run_calcit(
    home.path(),
    &[
      "--init-fn",
      "app.main/manifest-main!",
      "wasi",
      "--boundary",
      "native",
      "examples/wasi-command/calcit.cirru",
      "-o",
      manifest_wasm.to_str().unwrap(),
    ],
  );
  assert!(b_manifest.status.success(), "{}", String::from_utf8_lossy(&b_manifest.stderr));
  let mut m_files = HashMap::new();
  m_files.insert(
    "input.cirru".into(),
    fs::read(repo_root().join("examples/wasi-command/manifest-input.cirru")).unwrap(),
  );
  let (h_manifest, live_manifest) = run_p1_module(
    &manifest_wasm,
    MockP1Host {
      files: m_files,
      ..Default::default()
    },
  );
  assert_eq!(live_manifest, 0, "manifest-main! must not leak Perceus allocations");
  assert_eq!(String::from_utf8(h_manifest.stdout).unwrap().trim(), "Manifest-written");
  assert_eq!(
    h_manifest.files["output.cirru"],
    fs::read(repo_root().join("examples/wasi-command/manifest-output.cirru")).unwrap()
  );
}
