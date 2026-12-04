# WASI HTTP BFF 上游聚合与二进制/流式文件示例

`examples/wasi-http-bff` 演示 Calcit 在 WASI Component 模型下的两类核心后端网关能力：

1. [`calcit.cirru`](./calcit.cirru)：通过 `calcit wasi --world http` 构建 `wasi:http/incoming-handler@0.2.12` 服务，结合 `calcit:http/upstream@0.1.0` 完成 BFF 上游聚合、错误降级、Header 过滤与基于 `HttpBody :bytes` 的二进制上传/下载。
2. [`stream-ingest.cirru`](./stream-ingest.cirru)：通过 `calcit wasm --boundary component` 演示 `ReadableByteStream` 与 `consume-readable-byte-stream` 的有界分块流式消费（固定分块上限、提前终止与总字节上限拒绝）。

## 路由与能力说明

### 1. BFF HTTP 服务（`calcit.cirru`）

| 路径 | 方法 | 说明 |
| --- | --- | --- |
| `/health` | `GET` | 健康检查，返回 JSON 状态与 `X-Request-Id` |
| `/api/dashboard/:id` | `GET` | 顺序调用上游 `/profile/:id`（主）与 `/recommendations/:id`（次），支持 `?timeout_ms=50..5000`（默认 `500`） |
| `/api/files/validate` | `POST` | 校验二进制载荷大小（最大 `8192` 字节，超限返回 `413`）与 PNG 魔数 `\x89PNG\r\n\x1a\n`（非 PNG 返回 `415`，空请求体返回 `400`，合法返回 `200` 元数据 JSON） |
| `/api/files/sample.png` | `GET` | 返回非 UTF-8 67 字节 PNG 二进制载荷（`HttpBody :bytes`），携带 `Content-Type: image/png` 与 `Content-Disposition: attachment; filename="sample.png"` |

协议与容错行为：

- **上游聚合与部分降级**：主、次上游均返回 `2xx` JSON 时，聚合为 `200` JSON（`degraded: false`）；次上游出现 `:deadline`、`:transport`、`:response-too-large` 或非 `2xx` 时，仍返回 `200`（`degraded: true`），保留主数据并附带 `secondary_error`；主上游失败时将 `:deadline` 映射为 `504 Gateway Timeout`，将 `:transport`、`:response-too-large`、`:capability-denied` 及上游 `4xx`/`5xx` 映射为 `502 Bad Gateway`。
- **Header 过滤与追踪**：入站保留安全头（`X-Request-Id`、`X-Trace-Id`、`Accept`、`X-Forwarded-For`），剥离敏感头、逐跳头（`Authorization`、`Cookie`、`Proxy-Authorization`、`X-Api-Key`、`Connection`、`Keep-Alive`、`Transfer-Encoding`、`Upgrade` 等）以及 `Connection` 头中按 RFC 9110 指定的逐跳头名称；出站响应仅透传白名单安全上游元数据头（`X-Upstream-Version`、`X-Upstream-Source`），剥离 `ETag`、`Cache-Control`、`Set-Cookie`、`Server`、`Connection` 及 `Connection` 指定的逐跳头，并在聚合成功响应上统一设置 `Cache-Control: private, no-store`。缺少 `X-Request-Id` 时通过 `wasi:random` 自动生成 32 位十六进制 ID。

### 2. 有界字节流消费（`stream-ingest.cirru`）

- `ingest-bounded (stream)`：使用 `consume-readable-byte-stream stream 16 4 on-chunk`，限制单次读取不超过 `4` 字节、总字节不超过 `16` 字节，超限时返回 `StreamConsumeError :total-limit`；遇到哨兵分块 `[0xde 0xad]` 时 `on-chunk` 返回 `false` 提前成功停止。
- `ingest-early-stop (stream)`：消费首块后返回 `false` 立即取消后续读取。
- `get-chunks` / `get-bytes` / `reset-stats`：读取与重置已消费分块和字节统计。

## 构建、检查与测试

在仓库根目录执行：

```bash
# 1. 运行 BFF 原生 :unit 测试与 Static Core 检查
cargo run --profile ci --bin calcit -- \
  examples/wasi-http-bff/calcit.cirru test --tag unit --require-match
cargo run --profile ci --bin calcit -- \
  examples/wasi-http-bff/calcit.cirru --check-only --ns app.bff --static-core

# 2. 检查并编译 BFF WASI HTTP Component
cargo run --profile ci --bin calcit -- \
  examples/wasi-http-bff/calcit.cirru wasi --world http --check-only
cargo run --profile ci --bin calcit -- \
  examples/wasi-http-bff/calcit.cirru wasi --world http --emit-path target/wasi-http-bff

# 3. 检查并编译有界字节流 Component 并导出 FFI 契约
cargo run --profile ci --bin calcit -- \
  examples/wasi-http-bff/stream-ingest.cirru test --tag wasm --require-match
cargo run --profile ci --bin calcit -- \
  examples/wasi-http-bff/stream-ingest.cirru wasm --boundary component --check-only
cargo run --profile ci --bin calcit -- \
  examples/wasi-http-bff/stream-ingest.cirru wasm --boundary component --emit-path target/wasi-http-bff-stream
cargo run --profile ci --bin calcit -- \
  examples/wasi-http-bff/stream-ingest.cirru ffi export --boundary component --format edn \
  > target/wasi-http-bff-stream/interface.cirru

# 4. 运行端到端集成测试（回环上游 + wasmtime serve + ReadableByteStream Wasmtime 主机测试）
CALCIT_WASI_REQUIRE_LIVE_TOOLS=1 cargo test --locked --profile ci --test wasi_http_bff_cli
```

## 运行与 `curl` 示例

先在另一个终端启动一个监听 `127.0.0.1:9001` 的回环上游服务（需提供 `/profile/:id` 与 `/recommendations/:id` JSON 接口），然后启动 `wasmtime serve` 并通过 `-Scli=y --env CALCIT_HTTP_UPSTREAM=...` 授权上游地址：

```bash
wasmtime serve -Scli=y \
  --env CALCIT_HTTP_UPSTREAM=http://127.0.0.1:9001 \
  --addr 127.0.0.1:8080 \
  target/wasi-http-bff/program.wasm
```

发起请求验证：

```bash
# 1. 健康检查
curl -i http://127.0.0.1:8080/health

# 2. BFF 聚合与 Header 过滤（Authorization/Cookie 会被剥离，X-Request-Id/X-Trace-Id 透传）
curl -i http://127.0.0.1:8080/api/dashboard/42 \
  -H 'X-Request-Id: req-demo-1' \
  -H 'X-Trace-Id: trace-demo-1' \
  -H 'Authorization: Bearer secret-token' \
  -H 'Cookie: sid=secret'

# 3. 下载非 UTF-8 PNG 二进制文件并校验响应头
curl -fsS -D - http://127.0.0.1:8080/api/files/sample.png -o /tmp/sample.png

# 4. 上传合法 PNG（返回 200 元数据 JSON）与非法魔数（返回 415）
curl -i -X POST http://127.0.0.1:8080/api/files/validate \
  -H 'Content-Type: application/octet-stream' \
  --data-binary @/tmp/sample.png
curl -i -X POST http://127.0.0.1:8080/api/files/validate \
  -H 'Content-Type: application/octet-stream' \
  --data-binary 'not-a-png'
```

## 限制

- 当前 `calcit:http/upstream@0.1.0` 仅支持通过 `CALCIT_HTTP_UPSTREAM` 绑定单一上游 origin，且 `send` 签名暂不支持向出站请求附加自定义 Header；主/次上游聚合以同一受控上游下的不同路径演示，出站请求头透传与多 origin 能力由 [#3197](https://github.com/calcit-lang/calcit/issues/3197) 跟踪。
- 当前 `calcit wasi --world http` 入口仅接收预先缓冲至内存（上限 `4 MiB`）的 `HttpBody`，`ReadableByteStream` 与 `consume-readable-byte-stream` 仅在异步 Component 导出（[`stream-ingest.cirru`](./stream-ingest.cirru)）可用；在 `--world http` 中直接以流式 `ReadableByteStream` 消费请求体由 [#3197](https://github.com/calcit-lang/calcit/issues/3197) 跟踪。
- `POST /api/files/validate` 在应用层额外限制上传载荷不超过 `8192` 字节，超过应用层上限或 `wasi:http` 适配器 `4 MiB` 上限时均返回 `413`。
