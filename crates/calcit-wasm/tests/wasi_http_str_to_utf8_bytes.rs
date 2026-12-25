use std::fs;

use calcit_bindgen::wasmtime_db::{DbConfig, HttpDbServiceRunner, InMemoryKvBackend, SqliteSqlBackend, WasmtimeDbState};
use calcit_wasm::{WasiWorld, WasmBoundary, WasmCliOptions, WasmTarget, wasm_cli};
use http::Method;

#[tokio::test]
async fn wasi_http_world_encodes_utf8_bytes_and_round_trips() {
  let snapshot = r#"{} (:package |wasi-http-str-to-buf)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'wasi-http-str.main/handle) (:mode :native) (:reload-fn 'wasi-http-str.main/reload!) (:target :wasm)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'wasi-http-str.main
    %{} 'FileEntry
      :defs $ {}
        'reload! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'method-name $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn method-name (method)
            match method
              (:get) |GET
              (:post) |POST
              _ |OTHER
          :examples $ []
          :schema $ quote $ Fn HttpMethod (-> String)
        'bytes-response $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn bytes-response (status buf)
            HttpResponse :status status :headers
              [] $ HttpHeader :name |content-type :value |application/octet-stream
              , :body $ HttpBody :bytes buf
          :examples $ []
          :schema $ quote $ Fn Number Buffer (-> HttpResponse)
        'text-response $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn text-response (status text)
            HttpResponse :status status :headers
              [] $ HttpHeader :name |content-type :value |text/plain
              , :body $ HttpBody :text text
          :examples $ []
          :schema $ quote $ Fn Number String (-> HttpResponse)
        'handle $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn handle (req)
            let
                method $ method-name $ :method req
                path $ :path req
              cond
                  and (= method |GET) (= path |/empty)
                  Result :ok $ bytes-response 200 $ .to-utf8-bytes |
                (and (= method |GET) (= path |/ascii))
                  Result :ok $ bytes-response 200 $ .to-utf8-bytes |abc
                (and (= method |GET) (= path |/unicode))
                  Result :ok $ bytes-response 200 $ .to-utf8-bytes "|你好🚀"
                (and (= method |GET) (= path |/roundtrip))
                  let
                      sample "|你好🚀"
                      buf $ .to-utf8-bytes sample
                    match (.to-utf8 buf)
                      (:ok decoded)
                        if (and (= decoded sample) (= (.to-utf8 (.to-utf8-bytes |)) (Result :ok |)))
                          Result :ok $ text-response 200 decoded
                          Result :ok $ text-response 500 |mismatch
                      (:err reason)
                        Result :ok $ text-response 500 reason
                true
                  Result :ok $ text-response 404 |not-found
          :examples $ []
          :schema $ quote $ Fn HttpRequest
            -> $ Result HttpResponse String
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns wasi-http-str.main
"#;

  let dir = tempfile::tempdir().expect("create tempdir");
  let snapshot_path = dir.path().join("calcit.cirru");
  let emit_dir = dir.path().join("out");
  fs::write(&snapshot_path, snapshot).expect("write snapshot");
  fs::create_dir_all(&emit_dir).expect("create emit dir");

  let options = WasmCliOptions {
    input: snapshot_path.to_string_lossy().into_owned(),
    emit_path: emit_dir.to_string_lossy().into_owned(),
    output_file: None,
    init_fn: None,
    reload_fn: None,
    entry: None,
    check_only: false,
    boundary: WasmBoundary::Component,
    world: WasiWorld::Http,
    wasi_version: None,
    emit_core: false,
    compose: std::collections::BTreeMap::new(),
  };
  wasm_cli::run(&options, WasmTarget::Wasi).expect("compile snapshot to WASI HTTP component");
  let component_bytes = fs::read(emit_dir.join("program.wasm")).expect("read compiled program.wasm");

  let state = WasmtimeDbState::new(
    DbConfig::default(),
    Box::new(SqliteSqlBackend::in_memory().expect("in-memory SQLite")),
    Box::new(InMemoryKvBackend::new()),
  );
  let mut runner = HttpDbServiceRunner::new(&component_bytes, state, Some(16 * 1024 * 1024))
    .await
    .expect("instantiate WASI HTTP component");

  let empty = runner
    .handle_request(Method::GET, "/empty", Vec::new(), Vec::new())
    .await
    .expect("GET /empty");
  assert_eq!(empty.status, 200);
  assert!(empty.body.is_empty(), "expected empty body, got {:?}", empty.body);

  let ascii = runner
    .handle_request(Method::GET, "/ascii", Vec::new(), Vec::new())
    .await
    .expect("GET /ascii");
  assert_eq!(ascii.status, 200);
  assert_eq!(ascii.body, b"abc");

  let unicode = runner
    .handle_request(Method::GET, "/unicode", Vec::new(), Vec::new())
    .await
    .expect("GET /unicode");
  assert_eq!(unicode.status, 200);
  assert_eq!(unicode.body, "你好🚀".as_bytes());

  let roundtrip = runner
    .handle_request(Method::GET, "/roundtrip", Vec::new(), Vec::new())
    .await
    .expect("GET /roundtrip");
  assert_eq!(roundtrip.status, 200);
  assert_eq!(roundtrip.body, "你好🚀".as_bytes());
}
