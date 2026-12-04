# WASI HTTP + SQLite / KV 持久化服务示例

`examples/wasi-http-db` 使用 Calcit 的 `calcit wasi --world http` 与 `calcit:db@0.1.0`（`calcit:db/sql@0.1.0`、`calcit:db/kv@0.1.0`）构建一个自包含的持久化 Web CRUD 服务组件，覆盖分页与条件过滤查询、唯一键冲突映射、多步 SQL 事务（提交、显式回滚与未关闭句柄兜底）、KV 穿透/负缓存与失效、非 UTF-8 二进制 KV 往返，以及默认拒绝能力边界。

## 数据库表结构

宿主初始化 SQLite 时预先创建如下 `items` 表，随后在运行时关闭 DDL 权限（`allow_sql_ddl` 保持关闭）：

```sql
CREATE TABLE items (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  slug TEXT UNIQUE NOT NULL,
  name TEXT NOT NULL,
  category TEXT NOT NULL,
  stock INTEGER NOT NULL DEFAULT 0
)
```

对应的 Calcit 名义结构体 `app.web/ItemRow` 通过 `app.db/query-as` 与 `app.db/tx-query-as` 将查询结果的 `rows-json` 强类型解码为 `List app.web/ItemRow`。

## 能力与接口路由

| 路径 | 方法 | 说明 |
| --- | --- | --- |
| `/health` | `GET` | 递增实例内 `defref *hits`，返回 `{"ok":true,"hits":<n>}` |
| `/api/items` | `POST` | 校验并插入单条商品，唯一键 `slug` 冲突返回 `409 Conflict`，成功时通过 `kv-delete` 失效 `cache:item:<id>` |
| `/api/items` | `GET` | 支持 `?limit=&offset=&category=` 分页与 UTF-8 分类过滤（`limit` 钳位 `1..=100`，`offset` 钳位 `0..=10000`；非法参数返回 `400`） |
| `/api/items/:id` | `GET` | 先查 KV `cache:item:<id>`：负缓存标记 `(&buffer 0)` 直接命中 `404`（`X-Cache: HIT`），正缓存标记 `(&buffer 1)` 配合 SQLite 返回 `200`（`X-Cache: HIT`），未命中则回源 SQLite 并写入 60s TTL 缓存标记（`X-Cache: MISS`） |
| `/api/items/:id` | `DELETE` | 按 ID 删除 SQLite 记录并显式调用 `kv-delete` 清理 `cache:item:<id>`，不存在时返回 `404` |
| `/api/tx/batch` | `POST` | 在 `tx-begin` 事务内校验并批量插入 `{"items":[...]}`：全部合法则 `tx-query-as` 后 `tx-commit`（`201`）；任一项业务校验失败或触发唯一键约束时显式 `tx-rollback`（`400` / `409`），零部分写入 |
| `/api/tx/leak` | `POST` | 打开事务执行插入后故意不调用 `tx-commit`/`tx-rollback` 直接返回，验证 `HttpDbServiceRunner` 在回合结束时自动回滚泄漏事务并保证后续请求隔离正常 |
| `/api/blobs/:key` | `POST`、`GET`、`DELETE` | 读写 `blob:<key>` 前缀下的原始二进制 `Buffer`（含非 UTF-8 字节），`GET` 返回 `application/octet-stream` 与精确字节 |
| `/api/admin/ddl` | `POST` | 尝试执行 `CREATE TABLE forbidden_audit ...`，在未授予 DDL 权限时返回 `403 Forbidden` |
| `/api/admin/secret-kv` | `GET`、`POST` | 尝试访问未授权前缀 `secret:admin-token`，在仅授予 `cache:` 与 `blob:` 前缀时返回 `403 Forbidden` |

错误映射遵循固定规则：

- `DbError :capability-denied` → `403 Forbidden`
- `DbError :constraint-violation` → `409 Conflict`
- `DbError :invalid-query` / 参数校验失败 / 非法路径 ID → `400 Bad Request`
- 缺失记录或未匹配路由 → `404 Not Found`
- `DbError :decode-error` → `502 Bad Gateway`；`DbError :timeout` → `504 Gateway Timeout`；其余数据库内部错误 → `500 Internal Server Error`

## 宿主 `DbConfig` 默认拒绝与授权配置

`calcit-bindgen` 提供的 `WasmtimeDbState` 与 `DbConfig` 采用默认拒绝策略：

- **默认拒绝基线（`DbConfig::default()`）**：所有 SQL 读/写/DDL 与全部 KV 键均被拒绝并返回 `DbError::CapabilityDenied`，服务统一映射为 `403 Forbidden`。
- **生产授权配置**：通过构造阶段开启受限权限，例如：

```rust
let mut sqlite = SqliteSqlBackend::in_memory()?;
sqlite.exec(
  &DbConfig::default().allow_sql_ddl(),
  "CREATE TABLE items (id INTEGER PRIMARY KEY AUTOINCREMENT, slug TEXT UNIQUE NOT NULL, name TEXT NOT NULL, category TEXT NOT NULL, stock INTEGER NOT NULL DEFAULT 0)",
  &[],
)?;

let granted = DbConfig::default()
  .allow_sql_read()
  .allow_sql_write()
  .allow_kv_prefix("cache:")
  .allow_kv_prefix("blob:");

let state = WasmtimeDbState::new(granted, Box::new(sqlite), Box::new(InMemoryKvBackend::new()));
let mut runner = HttpDbServiceRunner::new(&component_bytes, state, Some(8 * 1024 * 1024)).await?;
```

该配置允许对已建表执行参数化 SQL 读写与 `cache:` / `blob:` 前缀下的 KV 操作，同时继续拒绝运行时 DDL 与 `secret:` 等未授权 KV 前缀。

## 构建与测试

在仓库根目录执行以下命令：

```bash
# 运行原生 definition :tests（错误映射、分页钳位、Query 解码、路由与请求校验）
cargo run --profile ci --bin calcit -- \
  examples/wasi-http-db/calcit.cirru test --require-match

# 检查纯逻辑命名空间 app.web 的 Static Core 约束
cargo run --profile ci --bin calcit -- \
  examples/wasi-http-db/calcit.cirru --check-only --ns app.web --static-core

# 检查并编译 WASI HTTP + DB Component（wasi:http/incoming-handler@0.2.12）
cargo run --profile ci --bin calcit -- \
  examples/wasi-http-db/calcit.cirru wasi --world http --check-only
cargo run --profile ci --bin calcit -- \
  examples/wasi-http-db/calcit.cirru wasi --world http --emit-path target/wasi-http-db

# 运行端到端集成测试（8 MiB 内存上限 + SQLite + KV + 事务回滚）
cargo test --profile ci --test wasi_http_db_example_cli
```

## 限制

- `calcit-bindgen` `0.1.12` 的 `DbConfig` 按操作类型（SQL 读/写/DDL）与 KV 键前缀（`allow_kv_prefix`）授予能力，暂不提供按 SQL 表名粒度的独立 allowlist 开关。
- `calcit-core` 与 `calcit-wasm` 暂未提供动态 `String -> Buffer` 编码原语（由 `#3198` 跟踪），因此 KV 穿透缓存当前写入二进制存在性/负缓存标记（`(&buffer 0)` / `(&buffer 1)`）及原始二进制载荷，而非直接缓存序列化后的 JSON 字符串。
- 标准的 `wasmtime serve` CLI 不提供 `calcit:db/sql@0.1.0` 与 `calcit:db/kv@0.1.0` 宿主能力，完整运行时由 `calcit_bindgen::wasmtime_db::HttpDbServiceRunner`（或集成了 `calcit:db@0.1.0` 的 Wasmtime 宿主）驱动。
