use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use calcit_bindgen::wasmtime_db::{DbConfig, HttpDbServiceRunner, InMemoryKvBackend, SqlBackend, SqliteSqlBackend, WasmtimeDbState};
use http::Method;
use serde_json::Value;
use wasmtime::component::Component;
use wasmtime::{Config, Engine};

const MEMORY_LIMIT_BYTES: usize = 8 * 1024 * 1024;

fn calcit_bin() -> &'static str {
  env!("CARGO_BIN_EXE_calcit")
}

fn calcit_raw(args: &[&str]) -> Output {
  Command::new(calcit_bin())
    .env("NO_COLOR", "1")
    .args(["--tips-level", "none"])
    .args(args)
    .output()
    .expect("execute calcit CLI")
}

fn calcit_emit(args: &[&str], emit_dir: &Path) -> Output {
  Command::new(calcit_bin())
    .env("NO_COLOR", "1")
    .args(["--tips-level", "none"])
    .args(args)
    .arg("--emit-path")
    .arg(emit_dir)
    .output()
    .expect("execute calcit CLI with emit-path")
}

fn run_calcit_edit(snapshot: &Path, args: &[&str]) {
  let snapshot_str = snapshot.to_str().expect("UTF-8 snapshot path");
  let mut cmd_args = vec![snapshot_str];
  cmd_args.extend_from_slice(args);
  let output = calcit_raw(&cmd_args);
  assert!(
    output.status.success(),
    "calcit {:?} failed:\nstdout: {}\nstderr: {}",
    args,
    String::from_utf8_lossy(&output.stdout),
    String::from_utf8_lossy(&output.stderr)
  );
}

fn edit_def(snapshot: &Path, target: &str, code: &str, schema: &str) {
  run_calcit_edit(
    snapshot,
    &["edit", "def", target, "--overwrite", "--input-format", "cirru", "--code", code],
  );
  run_calcit_edit(snapshot, &["edit", "schema", target, "--input-format", "cirru", "--code", schema]);
}

fn find_wasmtime_cli() -> Option<PathBuf> {
  if let Some(path) = std::env::var_os("WASMTIME_CLI") {
    let candidate = PathBuf::from(path);
    if candidate.is_file() {
      return Some(candidate);
    }
  }
  for candidate in ["/opt/homebrew/bin/wasmtime", "/usr/local/bin/wasmtime"] {
    let path = PathBuf::from(candidate);
    if path.is_file() {
      return Some(path);
    }
  }
  None
}

fn build_microservice_snapshot(snapshot: &Path) {
  fs::copy("tests/fixtures/wasi-command-03.cirru", snapshot).expect("copy base WASI snapshot");
  run_calcit_edit(snapshot, &["edit", "add-ns", "app.domain"]);
  run_calcit_edit(
    snapshot,
    &[
      "edit",
      "add-import",
      "app.main",
      "--input-format",
      "cirru",
      "--code",
      "quote $ app.domain :refer $ OrderReq OrderReceipt ServiceError decode-json-order decode-edn-order validate-order compute-total encode-receipt-json format-service-error",
    ],
  );

  // Pure Static Core domain definitions (zero host effects).
  edit_def(
    snapshot,
    "app.domain/OrderReq",
    "quote $ defstruct OrderReq (:user String) (:amount Number) (:coupon (Option String))",
    "quote StructDef",
  );
  edit_def(
    snapshot,
    "app.domain/OrderReceipt",
    "quote $ defstruct OrderReceipt (:order-id String) (:user String) (:total Number) (:coupon (Option String))",
    "quote StructDef",
  );
  edit_def(
    snapshot,
    "app.domain/ServiceError",
    "quote $ defenum ServiceError (:decode-error String) (:empty-user) (:bad-amount Number) (:store-failed String)",
    "quote EnumDef",
  );
  edit_def(
    snapshot,
    "app.domain/json-field-string",
    concat!(
      "quote $ defn json-field-string (obj key)\n",
      "  match (.get obj key)\n",
      "    (:none) (Result :err (ServiceError :decode-error (str |missing- key)))\n",
      "    (:some val)\n",
      "      match val\n",
      "        (:string s) (Result :ok s)\n",
      "        _ (Result :err (ServiceError :decode-error (str |non-string- key)))",
    ),
    "quote $ Fn (Map String JsonValue) String (-> (Result String app.domain/ServiceError))",
  );
  edit_def(
    snapshot,
    "app.domain/json-field-number",
    concat!(
      "quote $ defn json-field-number (obj key)\n",
      "  match (.get obj key)\n",
      "    (:none) (Result :err (ServiceError :decode-error (str |missing- key)))\n",
      "    (:some val)\n",
      "      match val\n",
      "        (:number n) (Result :ok n)\n",
      "        _ (Result :err (ServiceError :decode-error (str |non-number- key)))",
    ),
    "quote $ Fn (Map String JsonValue) String (-> (Result Number app.domain/ServiceError))",
  );
  edit_def(
    snapshot,
    "app.domain/json-optional-string",
    concat!(
      "quote $ defn json-optional-string (obj key)\n",
      "  match (.get obj key)\n",
      "    (:none) (Result :ok None)\n",
      "    (:some val)\n",
      "      match val\n",
      "        (:null) (Result :ok None)\n",
      "        (:string s) (Result :ok (Some s))\n",
      "        _ (Result :err (ServiceError :decode-error (str |non-string- key)))",
    ),
    "quote $ Fn (Map String JsonValue) String (-> (Result (Option String) app.domain/ServiceError))",
  );
  edit_def(
    snapshot,
    "app.domain/decode-json-order",
    concat!(
      "quote $ defn decode-json-order (raw)\n",
      "  let?\n",
      "      parsed $ .map-err (json:parse raw) (fn (msg) (ServiceError :decode-error msg))\n",
      "      obj $ match parsed\n",
      "        (:object m) (Result :ok m)\n",
      "        _ (Result :err (ServiceError :decode-error |expected-json-object))\n",
      "      user $ json-field-string obj |user\n",
      "      amount $ json-field-number obj |amount\n",
      "      coupon $ json-optional-string obj |coupon\n",
      "    Result :ok $ OrderReq :user user :amount amount :coupon coupon",
    ),
    "quote $ Fn String (-> (Result app.domain/OrderReq app.domain/ServiceError))",
  );
  edit_def(
    snapshot,
    "app.domain/decode-edn-order",
    concat!(
      "quote $ defn decode-edn-order (raw)\n",
      "  .map-err (try-parse-cirru-edn-as raw app.domain/OrderReq)\n",
      "    fn (msg) (ServiceError :decode-error msg)",
    ),
    "quote $ Fn String (-> (Result app.domain/OrderReq app.domain/ServiceError))",
  );
  edit_def(
    snapshot,
    "app.domain/validate-order",
    concat!(
      "quote $ defn validate-order (req)\n",
      "  let?\n",
      "      _ $ if (.blank? (:user req)) (Result :err (ServiceError :empty-user)) (Result :ok true)\n",
      "      _ $ if (> (:amount req) 0) (Result :ok true) (Result :err (ServiceError :bad-amount (:amount req)))\n",
      "    Result :ok req",
    ),
    "quote $ Fn app.domain/OrderReq (-> (Result app.domain/OrderReq app.domain/ServiceError))",
  );
  edit_def(
    snapshot,
    "app.domain/compute-total",
    concat!(
      "quote $ defn compute-total (req)\n",
      "  let\n",
      "      discounted $ let-some?\n",
      "          code $ :coupon req\n",
      "        if (= code |VIP10) (Some (* (:amount req) 0.9)) None\n",
      "    .unwrap-or discounted (:amount req)",
    ),
    "quote $ Fn app.domain/OrderReq (-> Number)",
  );
  edit_def(
    snapshot,
    "app.domain/encode-receipt-json",
    concat!(
      "quote $ defn encode-receipt-json (receipt)\n",
      "  let\n",
      "      coupon-val $ match (:coupon receipt)\n",
      "        (:some c) (JsonValue :string c)\n",
      "        (:none) (JsonValue :null)\n",
      "      obj $ JsonValue :object $ {}\n",
      "        |order_id $ JsonValue :string (:order-id receipt)\n",
      "        |user $ JsonValue :string (:user receipt)\n",
      "        |total $ JsonValue :number (:total receipt)\n",
      "        |coupon coupon-val\n",
      "    .to-json obj",
    ),
    "quote $ Fn app.domain/OrderReceipt (-> String)",
  );
  edit_def(
    snapshot,
    "app.domain/format-service-error",
    concat!(
      "quote $ defn format-service-error (err)\n",
      "  match err\n",
      "    (:decode-error msg) (str |err:decode: msg)\n",
      "    (:empty-user) |err:empty-user\n",
      "    (:bad-amount n) (str |err:bad-amount: n)\n",
      "    (:store-failed msg) (str |err:store: msg)",
    ),
    "quote $ Fn app.domain/ServiceError (-> String)",
  );

  // WASI microservice handler namespace using `let?` across decode -> validate -> store -> encode.
  edit_def(
    snapshot,
    "app.main/*persist-calls",
    "quote $ defref *persist-calls 0",
    "quote $ Ref Number",
  );
  edit_def(
    snapshot,
    "app.main/persist-order!",
    concat!(
      "quote $ defn persist-order! (req)\n",
      "  let\n",
      "      next-id $ &+ @*persist-calls 1\n",
      "    reset! *persist-calls next-id\n",
      "    if (= (:user req) |blocked)\n",
      "      Result :err $ ServiceError :store-failed |user-blocked\n",
      "      Result :ok $ OrderReceipt :order-id (str |ord- next-id) :user (:user req) :total (compute-total req) :coupon (:coupon req)",
    ),
    "quote $ Fn app.domain/OrderReq (-> (Result app.domain/OrderReceipt app.domain/ServiceError)) (:features :state)",
  );
  edit_def(
    snapshot,
    "app.main/handle-json-request",
    concat!(
      "quote $ defn handle-json-request (raw-json)\n",
      "  let?\n",
      "      req $ decode-json-order raw-json\n",
      "      _ $ validate-order req\n",
      "      receipt $ persist-order! req\n",
      "    Result :ok $ encode-receipt-json receipt",
    ),
    "quote $ Fn String (-> (Result String app.domain/ServiceError)) (:features :state)",
  );
  edit_def(
    snapshot,
    "app.main/handle-edn-request",
    concat!(
      "quote $ defn handle-edn-request (raw-edn)\n",
      "  let?\n",
      "      req $ decode-edn-order raw-edn\n",
      "      _ $ validate-order req\n",
      "      receipt $ persist-order! req\n",
      "    Result :ok $ encode-receipt-json receipt",
    ),
    "quote $ Fn String (-> (Result String app.domain/ServiceError)) (:features :state)",
  );
  edit_def(
    snapshot,
    "app.main/format-reply",
    concat!(
      "quote $ defn format-reply (res)\n",
      "  match res\n",
      "    (:ok json) (str |ok: json)\n",
      "    (:err e) (format-service-error e)",
    ),
    "quote $ Fn (Result String app.domain/ServiceError) (-> String)",
  );
  edit_def(
    snapshot,
    "app.main/main!",
    concat!(
      "quote $ defn main! ()\n",
      "  reset! *persist-calls 0\n",
      "  println |json-ok= $ format-reply $ handle-json-request \"|{\\\"user\\\":\\\"ada\\\",\\\"amount\\\":100,\\\"coupon\\\":\\\"VIP10\\\"}\"\n",
      "  println |calls-1= @*persist-calls\n",
      "  println |edn-ok= $ format-reply $ handle-edn-request \"|%{} 'OrderReq (:user |lin) (:amount 40) (:coupon (%:: 'Option :none))\"\n",
      "  println |calls-2= @*persist-calls\n",
      "  println |json-err= $ format-reply $ handle-json-request \"|{\"\n",
      "  println |calls-3= @*persist-calls\n",
      "  println |val-err= $ format-reply $ handle-json-request \"|{\\\"user\\\":\\\"ada\\\",\\\"amount\\\":0}\"\n",
      "  println |calls-4= @*persist-calls\n",
      "  println |blank-err= $ format-reply $ handle-edn-request \"|%{} 'OrderReq (:user |   ) (:amount 20) (:coupon (%:: 'Option :none))\"\n",
      "  println |calls-5= @*persist-calls\n",
      "  println |store-err= $ format-reply $ handle-json-request \"|{\\\"user\\\":\\\"blocked\\\",\\\"amount\\\":50}\"\n",
      "  println |calls-6= @*persist-calls\n",
      "  , &unit",
    ),
    "quote $ Fn (-> Unit) (:features :io :state)",
  );
}

#[test]
fn wasi_command_microservice_result_pipeline_end_to_end() {
  let dir = tempfile::tempdir().expect("temp dir");
  let snapshot = dir.path().join("microservice.cirru");
  build_microservice_snapshot(&snapshot);
  let snapshot_str = snapshot.to_str().expect("UTF-8 snapshot path");

  // 1. Pure domain logic must pass `--check-only --ns app.domain --static-core`.
  let static_core_check = calcit_raw(&[snapshot_str, "--check-only", "--ns", "app.domain", "--static-core"]);
  assert!(
    static_core_check.status.success(),
    "app.domain --static-core failed:\nstdout: {}\nstderr: {}",
    String::from_utf8_lossy(&static_core_check.stdout),
    String::from_utf8_lossy(&static_core_check.stderr)
  );

  // `query def` reports `static-core` for the pure domain functions using `let?`/`let-some?`.
  for def_id in [
    "app.domain/decode-json-order",
    "app.domain/validate-order",
    "app.domain/compute-total",
  ] {
    let queried = calcit_raw(&[snapshot_str, "query", "def", def_id, "--format", "json"]);
    assert!(queried.status.success(), "{}", String::from_utf8_lossy(&queried.stderr));
    let parsed: Value = serde_json::from_slice(&queried.stdout).expect("JSON query def output");
    assert_eq!(parsed["data"]["layer"], "static-core", "{def_id}: {parsed}");
  }

  // 2. WASI check-only and Component compilation must succeed cleanly.
  let check_dir = dir.path().join("check-only");
  fs::create_dir_all(&check_dir).expect("check-only dir");
  let wasi_check = calcit_emit(&[snapshot_str, "wasi", "--check-only"], &check_dir);
  assert!(
    wasi_check.status.success(),
    "wasi --check-only failed:\nstdout: {}\nstderr: {}",
    String::from_utf8_lossy(&wasi_check.stdout),
    String::from_utf8_lossy(&wasi_check.stderr)
  );
  assert!(!check_dir.join("program.wasm").exists());

  let emit_dir = dir.path().join("emit");
  fs::create_dir_all(&emit_dir).expect("emit dir");
  let wasi_build = calcit_emit(&[snapshot_str, "wasi"], &emit_dir);
  assert!(
    wasi_build.status.success(),
    "wasi build failed:\nstdout: {}\nstderr: {}",
    String::from_utf8_lossy(&wasi_build.stdout),
    String::from_utf8_lossy(&wasi_build.stderr)
  );
  let wasm_path = emit_dir.join("program.wasm");
  let wasm_bytes = fs::read(&wasm_path).expect("read compiled WASI Component");

  let mut config = Config::new();
  config.wasm_component_model_async(true);
  config.wasm_component_model_async_stackful(true);
  config.wasm_component_model_more_async_builtins(true);
  let engine = Engine::new(&config).expect("Wasmtime engine");
  let component = Component::new(&engine, &wasm_bytes).expect("valid WASI 0.3 microservice Component");
  assert!(
    component
      .component_type()
      .exports(&engine)
      .any(|(name, _)| name == "wasi:cli/run@0.3.1")
  );

  // 3. Native execution verifies Ok path + Err short-circuiting without evaluating persist-order!.
  let native_run = calcit_raw(&[snapshot_str]);
  assert!(
    native_run.status.success(),
    "native run failed:\nstdout: {}\nstderr: {}",
    String::from_utf8_lossy(&native_run.stdout),
    String::from_utf8_lossy(&native_run.stderr)
  );
  let native_stdout = String::from_utf8_lossy(&native_run.stdout).into_owned();
  let assert_microservice_output = |label: &str, stdout: &str| {
    let lines: Vec<&str> = stdout.lines().collect();
    let find_line = |prefix: &str| -> &str {
      lines
        .iter()
        .copied()
        .find(|line| line.starts_with(prefix))
        .unwrap_or_else(|| panic!("{label}: missing line `{prefix}` in:\n{stdout}"))
    };
    let json_ok_raw = find_line("json-ok= ok:").strip_prefix("json-ok= ok:").unwrap();
    let json_ok: Value = serde_json::from_str(json_ok_raw).expect("valid json-ok payload");
    assert_eq!(
      json_ok,
      serde_json::json!({"order_id": "ord-1", "user": "ada", "total": 90, "coupon": "VIP10"})
    );
    assert_eq!(find_line("calls-1="), "calls-1= 1");

    let edn_ok_raw = find_line("edn-ok= ok:").strip_prefix("edn-ok= ok:").unwrap();
    let edn_ok: Value = serde_json::from_str(edn_ok_raw).expect("valid edn-ok payload");
    assert_eq!(
      edn_ok,
      serde_json::json!({"order_id": "ord-2", "user": "lin", "total": 40, "coupon": null})
    );
    assert_eq!(find_line("calls-2="), "calls-2= 2");

    assert!(find_line("json-err=").starts_with("json-err= err:decode:"));
    assert_eq!(find_line("calls-3="), "calls-3= 2");

    assert_eq!(find_line("val-err="), "val-err= err:bad-amount:0");
    assert_eq!(find_line("calls-4="), "calls-4= 2");

    assert_eq!(find_line("blank-err="), "blank-err= err:empty-user");
    assert_eq!(find_line("calls-5="), "calls-5= 2");

    assert_eq!(find_line("store-err="), "store-err= err:store:user-blocked");
    assert_eq!(find_line("calls-6="), "calls-6= 3");
  };

  assert_microservice_output("native", &native_stdout);

  // 4. Wasmtime execution parity against Native stdout.
  if let Some(wasmtime_cli) = find_wasmtime_cli() {
    let wasi_run = Command::new(wasmtime_cli)
      .args([
        "run",
        "-S",
        "p3",
        "-W",
        "component-model-async-stackful=y",
        "-W",
        "component-model-more-async-builtins=y",
      ])
      .arg(&wasm_path)
      .output()
      .expect("execute WASI Component via wasmtime");
    assert!(
      wasi_run.status.success(),
      "wasmtime run failed:\nstdout: {}\nstderr: {}",
      String::from_utf8_lossy(&wasi_run.stdout),
      String::from_utf8_lossy(&wasi_run.stderr)
    );
    let wasi_stdout = String::from_utf8_lossy(&wasi_run.stdout);
    assert_microservice_output("wasi", &wasi_stdout);
  }
}

#[tokio::test]
async fn wasi_http_db_handler_let_try_end_to_end() {
  let dir = tempfile::tempdir().expect("http-db let? dir");
  let snapshot = dir.path().join("http-db-let-try.cirru");
  fs::copy("tests/fixtures/wasi-http-db.cirru", &snapshot).expect("copy HTTP+DB fixture");

  // Rewrite `app.main/handle` to use flat `let?` pipelines instead of nested `match` pyramids.
  edit_def(
    &snapshot,
    "app.main/map-http-err",
    concat!(
      "quote $ defn map-http-err (res status)\n",
      "  .map-err res $ fn (reason) (plain-response status reason)",
    ),
    "quote $ Fn (Result T String) Number (-> (Result T HttpResponse)) (:generics T)",
  );
  edit_def(
    &snapshot,
    "app.main/map-db-err",
    concat!(
      "quote $ defn map-db-err (res)\n",
      "  .map-err res $ fn (err) (db-error-response err)",
    ),
    "quote $ Fn (Result T app.main/DbError) (-> (Result T HttpResponse)) (:generics T)",
  );
  edit_def(
    &snapshot,
    "app.main/handle",
    concat!(
      "quote $ defn handle (req)\n",
      "  let\n",
      "      method $ method-name (:method req)\n",
      "      path $ :path req\n",
      "      body $ :body req\n",
      "    cond\n",
      "      (and (= method |POST) (= path |/items))\n",
      "        let\n",
      "            res $ let?\n",
      "                raw $ map-http-err (extract-body-text body) 400\n",
      "                decoded $ map-http-err (json:parse raw) 400\n",
      "                payload $ map-http-err (try-decode-map-as decoded app.main/CreateItemPayload) 400\n",
      "                _ $ if (.blank? (:name payload)) (Result :err (plain-response 400 |empty-name)) (Result :ok true)\n",
      "                exec-res $ map-db-err $ sql-exec \"|INSERT INTO items (name) VALUES (?)\" ([] (DbParam :text-value (:name payload)))\n",
      "              let\n",
      "                  reply $ InsertReply :last-insert-id (:last-insert-id exec-res) :rows-affected (:rows-affected exec-res)\n",
      "                Result :ok $ json-response 201 $ json-stringify (encode-map-as reply app.main/InsertReply)\n",
      "          match res\n",
      "            (:ok resp) (Result :ok resp)\n",
      "            (:err err-resp) (Result :ok err-resp)\n",
      "      (and (= method |GET) (= path |/items))\n",
      "        let\n",
      "            res $ let?\n",
      "                rows $ map-db-err $ query-as \"|SELECT id, name FROM items ORDER BY id\" ([]) app.main/ItemRow\n",
      "                hits $ map-http-err (number->int32 (bump-hits!)) 500\n",
      "              let\n",
      "                  reply $ ItemsReply :hits hits :items rows\n",
      "                Result :ok $ json-response 200 $ json-stringify (encode-map-as reply app.main/ItemsReply)\n",
      "          match res\n",
      "            (:ok resp) (Result :ok resp)\n",
      "            (:err err-resp) (Result :ok err-resp)\n",
      "      true\n",
      "        Result :ok $ plain-response 404 |not-found",
    ),
    "quote $ Fn HttpRequest (-> (Result HttpResponse String)) (:features :state) (:open :decode)",
  );
  for obsolete in ["app.main/kv-get", "app.main/kv-set", "app.main/kv-delete"] {
    run_calcit_edit(&snapshot, &["edit", "rm-def", obsolete]);
  }

  let check_dir = dir.path().join("check-only");
  fs::create_dir_all(&check_dir).expect("check-only dir");
  let checked = calcit_emit(&[snapshot.to_str().unwrap(), "wasi", "--world", "http", "--check-only"], &check_dir);
  assert!(checked.status.success(), "{}", String::from_utf8_lossy(&checked.stderr));

  let emit_dir = dir.path().join("emit");
  fs::create_dir_all(&emit_dir).expect("emit dir");
  let built = calcit_emit(&[snapshot.to_str().unwrap(), "wasi", "--world", "http"], &emit_dir);
  assert!(built.status.success(), "{}", String::from_utf8_lossy(&built.stderr));
  let component_bytes = fs::read(emit_dir.join("program.wasm")).expect("read HTTP+DB Component");

  let mut sqlite = SqliteSqlBackend::in_memory().expect("open SQLite");
  sqlite
    .exec(
      &DbConfig::default().allow_sql_ddl(),
      "CREATE TABLE items (id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT UNIQUE NOT NULL)",
      &[],
    )
    .expect("create items table");

  let state = WasmtimeDbState::new(
    DbConfig::default().allow_sql_read().allow_sql_write(),
    Box::new(sqlite),
    Box::new(InMemoryKvBackend::new()),
  );
  let mut runner = HttpDbServiceRunner::new(&component_bytes, state, Some(MEMORY_LIMIT_BYTES))
    .await
    .expect("instantiate HttpDbServiceRunner");

  let bad_json = runner
    .handle_request(Method::POST, "/items", Vec::new(), b"{bad".to_vec())
    .await
    .expect("POST /items bad json");
  assert_eq!(bad_json.status, 400);

  let bad_shape = runner
    .handle_request(Method::POST, "/items", Vec::new(), br#"{"wrong":1}"#.to_vec())
    .await
    .expect("POST /items bad shape");
  assert_eq!(bad_shape.status, 400);

  let blank_name = runner
    .handle_request(Method::POST, "/items", Vec::new(), br#"{"name":"   "}"#.to_vec())
    .await
    .expect("POST /items blank name");
  assert_eq!(blank_name.status, 400);

  let ok_insert = runner
    .handle_request(Method::POST, "/items", Vec::new(), br#"{"name":"widget"}"#.to_vec())
    .await
    .expect("POST /items valid");
  assert_eq!(ok_insert.status, 201, "{}", String::from_utf8_lossy(&ok_insert.body));
  let insert_json: Value = serde_json::from_slice(&ok_insert.body).expect("InsertReply JSON");
  assert_eq!(insert_json["rows-affected"], 1);
  assert_eq!(insert_json["last-insert-id"], 1);

  let list_resp = runner
    .handle_request(Method::GET, "/items", Vec::new(), Vec::new())
    .await
    .expect("GET /items");
  assert_eq!(list_resp.status, 200, "{}", String::from_utf8_lossy(&list_resp.body));
  let list_json: Value = serde_json::from_slice(&list_resp.body).expect("ItemsReply JSON");
  assert_eq!(list_json["hits"], 1);
  let items = list_json["items"].as_array().expect("items array");
  assert_eq!(items.len(), 1);
  assert_eq!(items[0]["name"], "widget");
}

#[test]
fn let_try_and_let_some_reject_mismatched_err_types_and_wrong_shapes() {
  let dir = tempfile::tempdir().expect("negative check dir");

  let cases: [(&str, &str, &str, &str); 7] = [
    (
      "mismatched-err-types",
      concat!(
        "quote $ defn main! ()\n",
        "  let?\n",
        "      a $ assert-type (Result :ok 1) (Result Number String)\n",
        "      b $ assert-type (Result :err 404) (Result Number Number)\n",
        "    Result :ok (&+ a b)",
      ),
      "quote $ Fn (-> (Result Number String))",
      "E_FN_RETURN_TYPE_MISMATCH",
    ),
    (
      "option-passed-to-let-try",
      concat!("quote $ defn main! ()\n", "  let?\n", "      a $ Some 1\n", "    Result :ok a",),
      "quote $ Fn (-> (Result Number String))",
      "E_ENUM_CONTRACT",
    ),
    (
      "result-passed-to-let-some",
      concat!(
        "quote $ defn main! ()\n",
        "  let-some?\n",
        "      a $ assert-type (Result :ok 1) (Result Number String)\n",
        "    Some a",
      ),
      "quote $ Fn (-> (Option Number))",
      "E_ENUM_CONTRACT",
    ),
    (
      "non-result-body-in-let-try",
      concat!(
        "quote $ defn main! ()\n",
        "  let?\n",
        "      a $ assert-type (Result :ok 1) (Result Number String)\n",
        "    , a",
      ),
      "quote $ Fn (-> (Result Number String))",
      "E_FN_RETURN_TYPE_MISMATCH",
    ),
    (
      "non-option-body-in-let-some",
      concat!("quote $ defn main! ()\n", "  let-some?\n", "      a $ Some 1\n", "    , a",),
      "quote $ Fn (-> (Option Number))",
      "E_FN_RETURN_TYPE_MISMATCH",
    ),
    (
      "malformed-binding-pair",
      concat!("quote $ defn main! ()\n", "  let?\n", "      bad\n", "    Result :ok 1",),
      "quote $ Fn (-> (Result Number String))",
      "let? expects binding (name expr), (:let name expr), (:some name opt-expr err-expr), or (:when cond-expr err-expr)",
    ),
    (
      "non-symbol-binding-name",
      concat!(
        "quote $ defn main! ()\n",
        "  let?\n",
        "      123 $ Result :ok 1\n",
        "    Result :ok 1",
      ),
      "quote $ Fn (-> (Result Number String))",
      "expects symbol binding name",
    ),
  ];

  for (name, code, schema, expected_err) in cases {
    let snapshot = dir.path().join(format!("{name}.cirru"));
    fs::copy("tests/fixtures/wasi-command-03.cirru", &snapshot).expect("copy base snapshot");
    edit_def(&snapshot, "app.main/main!", code, schema);

    let check_only = calcit_raw(&[snapshot.to_str().unwrap(), "--check-only"]);
    assert!(!check_only.status.success(), "{name}: --check-only unexpectedly passed");
    let check_stderr = String::from_utf8_lossy(&check_only.stderr);
    assert!(
      check_stderr.contains(expected_err),
      "{name}: expected `{expected_err}` in --check-only stderr, got:\n{check_stderr}"
    );

    let emit_dir = dir.path().join(format!("emit-{name}"));
    fs::create_dir_all(&emit_dir).expect("emit dir");
    let wasi_check = calcit_emit(&[snapshot.to_str().unwrap(), "wasi", "--check-only"], &emit_dir);
    assert!(!wasi_check.status.success(), "{name}: wasi --check-only unexpectedly passed");
    let wasi_stderr = String::from_utf8_lossy(&wasi_check.stderr);
    assert!(
      wasi_stderr.contains(expected_err),
      "{name}: expected `{expected_err}` in wasi --check-only stderr, got:\n{wasi_stderr}"
    );
  }
}
