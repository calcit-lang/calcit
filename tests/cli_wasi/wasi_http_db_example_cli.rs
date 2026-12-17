use std::fs;
use std::path::Path;
use std::process::{Command, Output};
use std::time::Instant;

use calcit_bindgen::wasmtime_db::{DbConfig, HttpDbServiceRunner, InMemoryKvBackend, SqlBackend, SqliteSqlBackend, WasmtimeDbState};
use http::Method;
use serde_json::Value;
use wasmtime::component::Component;
use wasmtime::{Config, Engine};

const EXAMPLE_SNAPSHOT: &str = "examples/wasi-http-db/calcit.cirru";
const MEMORY_LIMIT_BYTES: usize = 8 * 1024 * 1024;
const ITEMS_SCHEMA_DDL: &str = "CREATE TABLE items (id INTEGER PRIMARY KEY AUTOINCREMENT, slug TEXT UNIQUE NOT NULL, name TEXT NOT NULL, category TEXT NOT NULL, stock INTEGER NOT NULL DEFAULT 0)";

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

fn header_value<'a>(headers: &'a [(String, Vec<u8>)], name: &str) -> Option<&'a str> {
  headers
    .iter()
    .find(|(k, _)| k.eq_ignore_ascii_case(name))
    .and_then(|(_, v)| std::str::from_utf8(v).ok())
}

fn parse_json_body(body: &[u8]) -> Value {
  serde_json::from_slice(body).unwrap_or_else(|err| panic!("invalid JSON body ({err}): {:?}", String::from_utf8_lossy(body)))
}

#[test]
fn example_native_tests_static_core_and_deterministic_component_packaging() {
  let native_tests = calcit_raw(&[EXAMPLE_SNAPSHOT, "test", "--require-match"]);
  assert!(
    native_tests.status.success(),
    "wasi-http-db example native unit tests failed:\nstdout: {}\nstderr: {}",
    String::from_utf8_lossy(&native_tests.stdout),
    String::from_utf8_lossy(&native_tests.stderr)
  );

  let static_core = calcit_raw(&[EXAMPLE_SNAPSHOT, "--check-only", "--ns", "app.web", "--static-core"]);
  assert!(
    static_core.status.success(),
    "app.web --static-core failed:\nstdout: {}\nstderr: {}",
    String::from_utf8_lossy(&static_core.stdout),
    String::from_utf8_lossy(&static_core.stderr)
  );

  let check_dir = tempfile::tempdir().expect("check-only directory");
  let checked = calcit(&[EXAMPLE_SNAPSHOT, "wasi", "--world", "http", "--check-only"], check_dir.path());
  assert!(checked.status.success(), "{}", String::from_utf8_lossy(&checked.stderr));
  assert!(!check_dir.path().join("program.wasm").exists());

  let emit_a = tempfile::tempdir().expect("emit dir A");
  let emit_b = tempfile::tempdir().expect("emit dir B");
  let out_a = calcit(&[EXAMPLE_SNAPSHOT, "wasi", "--world", "http"], emit_a.path());
  assert!(out_a.status.success(), "{}", String::from_utf8_lossy(&out_a.stderr));
  let out_b = calcit(&[EXAMPLE_SNAPSHOT, "wasi", "--world", "http"], emit_b.path());
  assert!(out_b.status.success(), "{}", String::from_utf8_lossy(&out_b.stderr));

  let wasm_a = fs::read(emit_a.path().join("program.wasm")).expect("read first HTTP+DB Component");
  let wasm_b = fs::read(emit_b.path().join("program.wasm")).expect("read second HTTP+DB Component");
  assert_eq!(wasm_a, wasm_b, "WASI HTTP+DB Component output must be byte-deterministic");

  let engine = Engine::new(&Config::new()).expect("create Wasmtime engine");
  let component = Component::new(&engine, &wasm_a).expect("valid WASI HTTP+DB Component");
  let component_type = component.component_type();
  let imports = component_type.imports(&engine).map(|(name, _)| name).collect::<Vec<_>>();
  assert!(imports.contains(&"wasi:http/types@0.2.12"), "imports: {imports:?}");
  assert!(
    !imports.iter().any(|name| name.starts_with("wasi:http/outgoing-handler@")),
    "a DB service without outbound requests must omit outgoing-handler: {imports:?}"
  );
  assert!(imports.contains(&"wasi:io/streams@0.2.12"), "imports: {imports:?}");
  assert!(imports.contains(&"wasi:io/error@0.2.12"), "imports: {imports:?}");
  assert!(imports.contains(&"calcit:db/sql@0.1.0"), "imports: {imports:?}");
  assert!(imports.contains(&"calcit:db/kv@0.1.0"), "imports: {imports:?}");
  let exports = component_type.exports(&engine).map(|(name, _)| name).collect::<Vec<_>>();
  assert_eq!(exports, vec!["wasi:http/incoming-handler@0.2.12"]);
}

#[tokio::test]
async fn example_end_to_end_crud_pagination_errors_tx_kv_and_memory_ceiling() {
  let emit_dir = tempfile::tempdir().expect("emit dir for HTTP+DB example");
  let built = calcit(&[EXAMPLE_SNAPSHOT, "wasi", "--world", "http"], emit_dir.path());
  assert!(built.status.success(), "{}", String::from_utf8_lossy(&built.stderr));
  let component_bytes = fs::read(emit_dir.path().join("program.wasm")).expect("read compiled HTTP+DB Component");

  // 1. Default-deny DbConfig rejects SQL and KV calls with 403 Forbidden.
  let denied_state = WasmtimeDbState::new(
    DbConfig::default(),
    Box::new(SqliteSqlBackend::in_memory().expect("open in-memory SQLite")),
    Box::new(InMemoryKvBackend::new()),
  );
  let mut denied_runner = HttpDbServiceRunner::new(&component_bytes, denied_state, Some(MEMORY_LIMIT_BYTES))
    .await
    .expect("instantiate default-deny HttpDbServiceRunner");

  for (method, path, body) in [
    (Method::GET, "/api/items", Vec::new()),
    (
      Method::POST,
      "/api/items",
      br#"{"slug":"kb-1","name":"Keyboard","category":"hardware","stock":5}"#.to_vec(),
    ),
    (Method::GET, "/api/items/1", Vec::new()),
    (Method::GET, "/api/blobs/avatar.bin", Vec::new()),
    (Method::POST, "/api/blobs/avatar.bin", vec![0x00, 0xff, 0x01]),
  ] {
    let resp = denied_runner
      .handle_request(method.clone(), path, Vec::new(), body)
      .await
      .expect("default-deny turn returns 403");
    assert_eq!(resp.status, 403, "{method} {path}: {:?}", String::from_utf8_lossy(&resp.body));
    assert!(resp.peak_memory_bytes <= MEMORY_LIMIT_BYTES);
    let err = parse_json_body(&resp.body);
    assert_eq!(err["error"], "capability-denied");
  }
  drop(denied_runner);

  // 2. Provision SQLite table, then enforce read/write + prefixed KV only (DDL denied).
  let mut sqlite = SqliteSqlBackend::in_memory().expect("open seeded SQLite");
  sqlite
    .exec(&DbConfig::default().allow_sql_ddl(), ITEMS_SCHEMA_DDL, &[])
    .expect("create items schema before locking down DDL");

  let granted_config = DbConfig::default()
    .allow_sql_read()
    .allow_sql_write()
    .allow_kv_prefix("cache:")
    .allow_kv_prefix("blob:");
  let granted_state = WasmtimeDbState::new(granted_config, Box::new(sqlite), Box::new(InMemoryKvBackend::new()));
  let mut runner = HttpDbServiceRunner::new(&component_bytes, granted_state, Some(MEMORY_LIMIT_BYTES))
    .await
    .expect("instantiate granted HttpDbServiceRunner");

  let health = runner
    .handle_request(Method::GET, "/health", Vec::new(), Vec::new())
    .await
    .expect("GET /health");
  assert_eq!(health.status, 200);
  assert_eq!(parse_json_body(&health.body)["hits"], 1);

  // Create items across categories.
  for (slug, name, category, stock, expected_id) in [
    ("rust-book", "Rust Guide", "books", 12, 1_i64),
    ("mech-kb", "Mechanical Keyboard", "hardware", 4, 2_i64),
    ("calcit-handbook", "Calcit 手册", "中文分类", 9, 3_i64),
    ("usb-hub", "USB-C Hub", "hardware", 7, 4_i64),
  ] {
    let payload = serde_json::json!({
      "slug": slug,
      "name": name,
      "category": category,
      "stock": stock,
    })
    .to_string()
    .into_bytes();
    let resp = runner
      .handle_request(Method::POST, "/api/items", Vec::new(), payload)
      .await
      .expect("POST /api/items");
    assert_eq!(resp.status, 201, "{}", String::from_utf8_lossy(&resp.body));
    let created = parse_json_body(&resp.body);
    assert_eq!(created["rows-affected"], 1);
    assert_eq!(created["last-insert-id"], expected_id);
  }

  // Unique constraint violation -> 409 Conflict.
  let dup = runner
    .handle_request(
      Method::POST,
      "/api/items",
      Vec::new(),
      br#"{"slug":"rust-book","name":"Duplicate","category":"books","stock":1}"#.to_vec(),
    )
    .await
    .expect("duplicate POST /api/items");
  assert_eq!(dup.status, 409, "{}", String::from_utf8_lossy(&dup.body));
  assert_eq!(parse_json_body(&dup.body)["error"], "constraint-violation");

  // Input & pagination validation errors -> 400 Bad Request.
  for (method, path, body) in [
    (
      Method::POST,
      "/api/items",
      br#"{"slug":"  ","name":"No Slug","category":"books","stock":1}"#.to_vec(),
    ),
    (
      Method::POST,
      "/api/items",
      br#"{"slug":"neg-stock","name":"Bad","category":"books","stock":-2}"#.to_vec(),
    ),
    (Method::GET, "/api/items?limit=-1", Vec::new()),
    (Method::GET, "/api/items?offset=abc", Vec::new()),
    (Method::GET, "/api/items/not-a-number", Vec::new()),
  ] {
    let resp = runner
      .handle_request(method.clone(), path, Vec::new(), body)
      .await
      .expect("invalid input request");
    assert_eq!(resp.status, 400, "{method} {path}: {:?}", String::from_utf8_lossy(&resp.body));
  }

  // Paginated & filtered queries with clamped bounds.
  let paged = runner
    .handle_request(Method::GET, "/api/items?limit=2&offset=1", Vec::new(), Vec::new())
    .await
    .expect("GET paginated items");
  assert_eq!(paged.status, 200);
  let paged_json = parse_json_body(&paged.body);
  assert_eq!(paged_json["limit"], 2);
  assert_eq!(paged_json["offset"], 1);
  let paged_rows = paged_json["items"].as_array().expect("items array");
  assert_eq!(paged_rows.len(), 2);
  assert_eq!(paged_rows[0]["slug"], "mech-kb");
  assert_eq!(paged_rows[1]["slug"], "calcit-handbook");

  let clamped = runner
    .handle_request(Method::GET, "/api/items?limit=500&category=hardware", Vec::new(), Vec::new())
    .await
    .expect("GET filtered hardware items");
  assert_eq!(clamped.status, 200);
  let clamped_json = parse_json_body(&clamped.body);
  assert_eq!(clamped_json["limit"], 100);
  let hw_rows = clamped_json["items"].as_array().expect("hardware rows");
  assert_eq!(hw_rows.len(), 2);
  assert_eq!(hw_rows[0]["slug"], "mech-kb");
  assert_eq!(hw_rows[1]["slug"], "usb-hub");

  let utf8_filtered = runner
    .handle_request(
      Method::GET,
      "/api/items?category=%E4%B8%AD%E6%96%87%E5%88%86%E7%B1%BB",
      Vec::new(),
      Vec::new(),
    )
    .await
    .expect("GET UTF-8 filtered items");
  assert_eq!(utf8_filtered.status, 200);
  let utf8_rows = parse_json_body(&utf8_filtered.body)["items"].as_array().unwrap().clone();
  assert_eq!(utf8_rows.len(), 1);
  assert_eq!(utf8_rows[0]["slug"], "calcit-handbook");

  // KV read-through presence/negative cache + invalidation.
  let item1_miss = runner
    .handle_request(Method::GET, "/api/items/1", Vec::new(), Vec::new())
    .await
    .expect("GET /api/items/1 miss");
  assert_eq!(item1_miss.status, 200);
  assert_eq!(header_value(&item1_miss.headers, "x-cache"), Some("MISS"));
  assert_eq!(parse_json_body(&item1_miss.body)["slug"], "rust-book");

  let item1_hit = runner
    .handle_request(Method::GET, "/api/items/1", Vec::new(), Vec::new())
    .await
    .expect("GET /api/items/1 hit");
  assert_eq!(item1_hit.status, 200);
  assert_eq!(header_value(&item1_hit.headers, "x-cache"), Some("HIT"));
  assert_eq!(parse_json_body(&item1_hit.body)["slug"], "rust-book");

  // Negative cache: first miss queries SQLite and caches (&buffer 0), second hit short-circuits 404.
  let missing_5_first = runner
    .handle_request(Method::GET, "/api/items/5", Vec::new(), Vec::new())
    .await
    .expect("GET /api/items/5 negative miss");
  assert_eq!(missing_5_first.status, 404);
  assert_eq!(header_value(&missing_5_first.headers, "x-cache"), Some("MISS"));

  let missing_5_hit = runner
    .handle_request(Method::GET, "/api/items/5", Vec::new(), Vec::new())
    .await
    .expect("GET /api/items/5 negative hit");
  assert_eq!(missing_5_hit.status, 404);
  assert_eq!(header_value(&missing_5_hit.headers, "x-cache"), Some("HIT"));

  // Creating item id=5 invalidates negative cache for cache:item:5 via kv-delete.
  let create_5 = runner
    .handle_request(
      Method::POST,
      "/api/items",
      Vec::new(),
      br#"{"slug":"dock-5","name":"Dock","category":"hardware","stock":3}"#.to_vec(),
    )
    .await
    .expect("POST /api/items id=5");
  assert_eq!(create_5.status, 201);
  assert_eq!(parse_json_body(&create_5.body)["last-insert-id"], 5);

  let item5_after_post = runner
    .handle_request(Method::GET, "/api/items/5", Vec::new(), Vec::new())
    .await
    .expect("GET /api/items/5 after create invalidation");
  assert_eq!(item5_after_post.status, 200);
  assert_eq!(header_value(&item5_after_post.headers, "x-cache"), Some("MISS"));
  assert_eq!(parse_json_body(&item5_after_post.body)["slug"], "dock-5");

  // DELETE /api/items/:id removes row and invalidates KV cache.
  let del_5 = runner
    .handle_request(Method::DELETE, "/api/items/5", Vec::new(), Vec::new())
    .await
    .expect("DELETE /api/items/5");
  assert_eq!(del_5.status, 200);
  assert_eq!(parse_json_body(&del_5.body)["deleted"], true);

  let item5_after_delete = runner
    .handle_request(Method::GET, "/api/items/5", Vec::new(), Vec::new())
    .await
    .expect("GET /api/items/5 after delete");
  assert_eq!(item5_after_delete.status, 404);
  assert_eq!(header_value(&item5_after_delete.headers, "x-cache"), Some("MISS"));

  let del_missing = runner
    .handle_request(Method::DELETE, "/api/items/999", Vec::new(), Vec::new())
    .await
    .expect("DELETE /api/items/999");
  assert_eq!(del_missing.status, 404);

  // Runtime capability denials under granted config -> 403 Forbidden.
  let ddl_denied = runner
    .handle_request(Method::POST, "/api/admin/ddl", Vec::new(), Vec::new())
    .await
    .expect("POST /api/admin/ddl");
  assert_eq!(ddl_denied.status, 403);
  assert_eq!(parse_json_body(&ddl_denied.body)["error"], "capability-denied");

  let secret_kv_post = runner
    .handle_request(Method::POST, "/api/admin/secret-kv", Vec::new(), vec![0xff, 0x01, 0x02])
    .await
    .expect("POST /api/admin/secret-kv");
  assert_eq!(secret_kv_post.status, 403);

  let secret_kv_get = runner
    .handle_request(Method::GET, "/api/admin/secret-kv", Vec::new(), Vec::new())
    .await
    .expect("GET /api/admin/secret-kv");
  assert_eq!(secret_kv_get.status, 403);

  // Multi-step SQL transactions:
  // (a) tx-commit persists both rows atomically.
  let tx_commit = runner
    .handle_request(
      Method::POST,
      "/api/tx/batch",
      Vec::new(),
      br#"{"items":[{"slug":"tx-a","name":"TX A","category":"tx","stock":2},{"slug":"tx-b","name":"TX B","category":"tx","stock":4}]}"#
        .to_vec(),
    )
    .await
    .expect("POST /api/tx/batch commit");
  assert_eq!(tx_commit.status, 201, "{}", String::from_utf8_lossy(&tx_commit.body));
  assert_eq!(tx_commit.leaked_tx_rolled_back, 0);
  assert_eq!(parse_json_body(&tx_commit.body)["items"].as_array().unwrap().len(), 6);

  // (b) Explicit tx-rollback on second item's business validation failure leaves zero partial rows.
  let tx_rollback_validation = runner
    .handle_request(
      Method::POST,
      "/api/tx/batch",
      Vec::new(),
      br#"{"items":[{"slug":"tx-partial-never","name":"Partial","category":"tx","stock":1},{"slug":"tx-bad-stock","name":"Bad","category":"tx","stock":-5}]}"#.to_vec(),
    )
    .await
    .expect("POST /api/tx/batch validation rollback");
  assert_eq!(tx_rollback_validation.status, 400);
  assert_eq!(tx_rollback_validation.leaked_tx_rolled_back, 0);

  // (c) Explicit tx-rollback on duplicate slug leaves zero partial rows.
  let tx_rollback_conflict = runner
    .handle_request(
      Method::POST,
      "/api/tx/batch",
      Vec::new(),
      br#"{"items":[{"slug":"tx-partial-conflict","name":"Partial2","category":"tx","stock":1},{"slug":"tx-a","name":"Dup","category":"tx","stock":1}]}"#.to_vec(),
    )
    .await
    .expect("POST /api/tx/batch conflict rollback");
  assert_eq!(tx_rollback_conflict.status, 409);
  assert_eq!(tx_rollback_conflict.leaked_tx_rolled_back, 0);

  // (d) Unclosed transaction handle is safely rolled back by the host after the turn.
  let tx_leak = runner
    .handle_request(
      Method::POST,
      "/api/tx/leak",
      Vec::new(),
      br#"{"slug":"tx-leaked-never","name":"Leaked","category":"tx","stock":9}"#.to_vec(),
    )
    .await
    .expect("POST /api/tx/leak");
  assert_eq!(tx_leak.status, 200);
  assert_eq!(tx_leak.leaked_tx_rolled_back, 1);

  // Verify zero partial/leaked rows and that subsequent transactions/writes work cleanly.
  let after_tx = runner
    .handle_request(Method::GET, "/api/items?category=tx", Vec::new(), Vec::new())
    .await
    .expect("GET /api/items?category=tx after rollbacks");
  assert_eq!(after_tx.status, 200);
  let tx_slugs = parse_json_body(&after_tx.body)["items"]
    .as_array()
    .unwrap()
    .iter()
    .map(|row| row["slug"].as_str().unwrap().to_owned())
    .collect::<Vec<_>>();
  assert_eq!(tx_slugs, vec!["tx-a", "tx-b"]);

  let post_after_leak = runner
    .handle_request(
      Method::POST,
      "/api/items",
      Vec::new(),
      br#"{"slug":"post-recovery","name":"Recovered","category":"tx","stock":1}"#.to_vec(),
    )
    .await
    .expect("POST /api/items after leaked tx recovery");
  assert_eq!(post_after_leak.status, 201);
  assert_eq!(post_after_leak.leaked_tx_rolled_back, 0);

  // Binary non-UTF-8 KV round-trip via /api/blobs/:key.
  let raw_blob = vec![0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x00, 0xff, 0x80, 0x42];
  let blob_post = runner
    .handle_request(Method::POST, "/api/blobs/avatar.bin", Vec::new(), raw_blob.clone())
    .await
    .expect("POST /api/blobs/avatar.bin");
  assert_eq!(blob_post.status, 200);
  assert_eq!(String::from_utf8_lossy(&blob_post.body), "stored");

  let blob_bad_text = runner
    .handle_request(Method::POST, "/api/blobs/avatar.bin", Vec::new(), b"plain-text".to_vec())
    .await
    .expect("POST /api/blobs/avatar.bin with text");
  assert_eq!(blob_bad_text.status, 400);

  let blob_get = runner
    .handle_request(Method::GET, "/api/blobs/avatar.bin", Vec::new(), Vec::new())
    .await
    .expect("GET /api/blobs/avatar.bin");
  assert_eq!(blob_get.status, 200);
  assert_eq!(header_value(&blob_get.headers, "content-type"), Some("application/octet-stream"));
  assert_eq!(blob_get.body, raw_blob);

  let blob_del = runner
    .handle_request(Method::DELETE, "/api/blobs/avatar.bin", Vec::new(), Vec::new())
    .await
    .expect("DELETE /api/blobs/avatar.bin");
  assert_eq!(blob_del.status, 200);
  assert_eq!(String::from_utf8_lossy(&blob_del.body), "true");

  let blob_missing = runner
    .handle_request(Method::GET, "/api/blobs/avatar.bin", Vec::new(), Vec::new())
    .await
    .expect("GET /api/blobs/avatar.bin after delete");
  assert_eq!(blob_missing.status, 404);

  // Repeated GET /api/items turns verify Request Arena reset under 8 MiB ceiling.
  let turns = 60_u64;
  let started = Instant::now();
  let mut last_hits = 0_i64;
  for step in 0..turns {
    let resp = runner
      .handle_request(Method::GET, "/api/items?limit=10&offset=0", Vec::new(), Vec::new())
      .await
      .expect("repeated GET /api/items turn");
    assert_eq!(resp.status, 200, "turn {step} status");
    assert_eq!(resp.leaked_tx_rolled_back, 0);
    assert!(
      resp.peak_memory_bytes <= MEMORY_LIMIT_BYTES,
      "turn {step} exceeded memory ceiling: {} > {MEMORY_LIMIT_BYTES}",
      resp.peak_memory_bytes
    );
    let parsed = parse_json_body(&resp.body);
    assert_eq!(parsed["items"].as_array().expect("items").len(), 7);
    let hits = parsed["hits"].as_i64().expect("hits int");
    assert!(hits > last_hits, "hits should advance monotonically: {last_hits} -> {hits}");
    last_hits = hits;
  }
  let elapsed = started.elapsed();
  let peak_bytes = runner.peak_memory_bytes();
  assert!(
    peak_bytes <= MEMORY_LIMIT_BYTES,
    "final peak memory exceeded ceiling: {peak_bytes} > {MEMORY_LIMIT_BYTES}"
  );
  eprintln!(
    "[wasi_http_db_example_cli] {turns} GET /api/items turns in {:.3}s, peak linear memory = {} bytes ({:.2} MiB)",
    elapsed.as_secs_f64(),
    peak_bytes,
    peak_bytes as f64 / (1024.0 * 1024.0)
  );
}
