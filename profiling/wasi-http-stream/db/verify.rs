use calcit_bindgen::wasmtime_db::{
    DbConfig, DbError, HttpDbServiceRunner, InMemoryKvBackend, KvBackend, SqliteSqlBackend,
    WasmtimeDbState,
};
use std::sync::{Arc, Mutex};

struct ObservedKv(Arc<Mutex<InMemoryKvBackend>>);

impl KvBackend for ObservedKv {
    fn get(&mut self, config: &DbConfig, key: &str) -> Result<Option<Vec<u8>>, DbError> {
        self.0.lock().unwrap().get(config, key)
    }

    fn set(
        &mut self,
        config: &DbConfig,
        key: &str,
        value: &[u8],
        ttl: Option<u64>,
    ) -> Result<(), DbError> {
        self.0.lock().unwrap().set(config, key, value, ttl)
    }

    fn delete(&mut self, config: &DbConfig, key: &str) -> Result<bool, DbError> {
        self.0.lock().unwrap().delete(config, key)
    }
}

#[tokio::test]
async fn calcit_stream_kv() {
    let bytes =
        std::fs::read(std::env::var_os("CALCIT_STREAM_DB_COMPONENT").expect("component path"))
            .unwrap();
    let seed_bytes = [0, 255, 65];
    for (seed, grant, expected_status) in [
        (true, "app:", 201),
        (false, "app:", 404),
        (true, "", 403),
        (true, "app:seed", 403),
    ] {
        let inspector = DbConfig::default().allow_kv_prefix("app:");
        let kv = Arc::new(Mutex::new(InMemoryKvBackend::new()));
        if seed {
            kv.lock()
                .unwrap()
                .set(&inspector, "app:seed", &seed_bytes, None)
                .unwrap();
        }
        let access = if grant.is_empty() {
            DbConfig::default()
        } else {
            DbConfig::default().allow_kv_prefix(grant)
        };
        let state = WasmtimeDbState::new(
            access,
            Box::new(SqliteSqlBackend::in_memory().unwrap()),
            Box::new(ObservedKv(kv.clone())),
        );
        let mut runner = HttpDbServiceRunner::new(&bytes, state, None).await.unwrap();
        let body: Vec<u8> = (0..2 * 1024 * 1024).map(|n| n as u8).collect();
        let expected: Vec<u8> = body.iter().map(|b| !b).collect();
        let reply = runner
            .handle_request(http::Method::POST, "/echo", vec![], body)
            .await
            .unwrap();
        assert_eq!(reply.status, expected_status);
        assert_eq!(reply.body.len(), expected.len());
        assert!(reply.body == expected);
        let stored = kv.lock().unwrap().get(&inspector, "app:probe").unwrap();
        assert_eq!(
            stored.as_deref(),
            (expected_status == 201).then_some(seed_bytes.as_slice())
        );
    }
}
