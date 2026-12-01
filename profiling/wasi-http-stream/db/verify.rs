use calcit_bindgen::wasmtime_db::{
  DbConfig, DbError, HttpDbServiceRunner, InMemoryKvBackend, KvBackend, SqliteSqlBackend, WasmtimeDbState,
};
use std::sync::{Arc, Mutex};

struct ObservedKv(Arc<Mutex<InMemoryKvBackend>>);

impl KvBackend for ObservedKv {
  fn get(&mut self, config: &DbConfig, key: &str) -> Result<Option<Vec<u8>>, DbError> {
    self.0.lock().unwrap().get(config, key)
  }

  fn set(&mut self, config: &DbConfig, key: &str, value: &[u8], ttl: Option<u64>) -> Result<(), DbError> {
    self.0.lock().unwrap().set(config, key, value, ttl)
  }

  fn delete(&mut self, config: &DbConfig, key: &str) -> Result<bool, DbError> {
    self.0.lock().unwrap().delete(config, key)
  }
}

#[tokio::test]
async fn calcit_stream_kv() {
  let bytes = std::fs::read(std::env::var_os("CALCIT_STREAM_DB_COMPONENT").expect("component path")).unwrap();
  // Check both the number of instantiated memories and the cap on the actual linked adapter.
  let engine = wasmtime::Engine::default();
  let component = wasmtime::component::Component::new(&engine, &bytes).unwrap();
  assert_eq!(component.resources_required().unwrap().num_memories, 2);
  let adapter = wasmtime::Module::from_file(&engine, std::env::var_os("CALCIT_HTTP_ADAPTER").unwrap()).unwrap();
  let memory = adapter.get_export("memory").unwrap().unwrap_memory().clone();
  let adapter_limit = memory.maximum().expect("adapter must have a hard memory ceiling") * memory.page_size();
  let other_memory_limit = 100 * 65536;
  assert!(adapter_limit + other_memory_limit <= 8 * 1024 * 1024);
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
  let origin = format!("http://{}", listener.local_addr().unwrap());
  let requests = Arc::new(std::sync::atomic::AtomicUsize::new(0));
  let observed = requests.clone();
  let server = tokio::spawn(async move {
    loop {
      let (mut socket, _) = listener.accept().await.unwrap();
      let observed = observed.clone();
      tokio::spawn(async move {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        let mut line = String::new();
        let mut request = BufReader::new(&mut socket);
        request.read_line(&mut line).await.unwrap();
        let slow = line.starts_with("GET /slow ");
        assert!(slow || line.starts_with("GET /enrich "));
        loop {
          line.clear();
          if request.read_line(&mut line).await.unwrap() == 0 || line == "\r\n" {
            break;
          }
        }
        observed.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if slow {
          tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        }
        let _ = socket.write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n").await;
      });
    }
  });
  let seed_bytes = [0, 255, 65];
  let invalid_seed = [0, 254, 65];
  for (seed, grants, expected_status) in [
    (Some(&seed_bytes), vec!["app:"], 201),
    (None, vec!["app:"], 404),
    (Some(&invalid_seed), vec!["app:"], 422),
    (Some(&seed_bytes), vec![], 403),
    (Some(&seed_bytes), vec!["app:seed"], 403),
    (Some(&seed_bytes), vec!["app:seed", "app:probe"], 403),
  ] {
    let inspector = DbConfig::default().allow_kv_prefix("app:");
    let kv = Arc::new(Mutex::new(InMemoryKvBackend::new()));
    if let Some(seed) = seed {
      kv.lock().unwrap().set(&inspector, "app:seed", seed, None).unwrap();
    }
    let access = grants
      .into_iter()
      .fold(DbConfig::default(), |config, prefix| config.allow_kv_prefix(prefix));
    let state = WasmtimeDbState::new(
      access,
      Box::new(SqliteSqlBackend::in_memory().unwrap()),
      Box::new(ObservedKv(kv.clone())),
    );
    let mut runner = HttpDbServiceRunner::new_with_upstream(&bytes, state, Some(other_memory_limit as usize), Some(&origin))
      .await
      .unwrap();
    let body: Vec<u8> = (0..2 * 1024 * 1024).map(|n| n as u8).collect();
    let expected: Vec<u8> = body.iter().map(|b| !b).collect();
    let turns = if expected_status == 201 { 9 } else { 1 };
    let mut samples = Vec::new();
    for turn in 0..turns {
      let request_body = body.clone();
      let wall_ms = || {
        std::time::SystemTime::now()
          .duration_since(std::time::UNIX_EPOCH)
          .unwrap()
          .as_millis()
      };
      let before = wall_ms();
      let started = std::time::Instant::now();
      let reply = runner
        .handle_request(http::Method::POST, "/enrich", vec![], request_body)
        .await
        .unwrap();
      let elapsed = started.elapsed();
      let after = wall_ms();
      let (_, header) = reply
        .headers
        .iter()
        .find(|(name, _)| name == "x-calcit-time-ms")
        .expect("Calcit timestamp");
      let timestamp = std::str::from_utf8(header).unwrap().parse::<u128>().unwrap();
      assert!((before.min(after)..=before.max(after)).contains(&timestamp));
      assert_eq!(reply.status, expected_status);
      assert_eq!(reply.body.len(), expected.len());
      assert!(reply.body == expected);
      let sample = kv.lock().unwrap().get(&inspector, "app:sample").unwrap();
      if expected_status == 201 {
        let sample = sample.expect("successful Calcit handler must persist host random bytes");
        assert!((1..=16).contains(&sample.len()));
      } else {
        assert!(sample.is_none());
      }
      if turn > 0 {
        samples.push(elapsed);
      }
    }
    if expected_status == 201 {
      for (path, code) in [("/slow", 504), ("/enrich", 201)] {
        let reply = runner.handle_request(http::Method::POST, path, vec![], vec![0, 255]).await.unwrap();
        assert_eq!(reply.status, code);
        assert_eq!(reply.body, vec![255, 0]);
      }
    }
    if !samples.is_empty() {
      samples.sort();
      let samples_count = samples.len();
      let median_ms = (samples[samples_count / 2 - 1] + samples[samples_count / 2]).as_secs_f64() * 500.0;
      let total_secs = samples.iter().sum::<std::time::Duration>().as_secs_f64();
      let mib = (samples_count * body.len()) as f64 / (1024.0 * 1024.0);
      println!(
        "KV + outbound HTTP + stream: {samples_count} warm turns, {median_ms:.2} ms median, {:.2} MiB/s, {} component bytes, {} bytes largest guest memory",
        mib / total_secs,
        bytes.len(),
        runner.peak_memory_bytes()
      );
    }
    let stored = kv.lock().unwrap().get(&inspector, "app:probe").unwrap();
    assert!(stored.is_none(), "the request must never create an intermediate probe key");
  }
  assert_eq!(requests.load(std::sync::atomic::Ordering::SeqCst), 11);
  server.abort();
}
