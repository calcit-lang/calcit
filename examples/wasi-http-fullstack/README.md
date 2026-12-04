# WASI HTTP + JS 全栈共享契约示例（Base64 / HMAC-SHA256 / JWT）

`examples/wasi-http-fullstack` 演示如何在同一个 `calcit.cirru` Snapshot 中使用共享静态契约（`app.contract`）同时驱动 WASI 0.2.12 HTTP 服务端（`app.server`）与浏览器/Node ES 模块客户端（`app.client`）。

## 三层命名空间与契约

| 命名空间 | 入口与目标 | 职责 |
| --- | --- | --- |
| `app.contract` | `--static-core`（零宿主效应） | 闭合请求/响应 `Struct`、领域错误 `Enum`、纯 Calcit UTF-8 编解码、Base64 与 Base64URL（含严格校验）、SHA-256、RFC 2104 HMAC-SHA256、常量时间比较以及轻量级 HS256 JWT / 签名 Cookie 签发与校验 |
| `app.server` | `:default`（`calcit wasi --world http`） | 接收 `HttpRequest`，剥离 query string，使用 `try-parse-json` / `try-decode-map-as` / `encode-map-as` 提供 `/health`、`/api/login`（签发 JWT + `Set-Cookie`）、`/api/me`（校验 `Bearer` 或 `Cookie`，失败返回 `401` + `WWW-Authenticate`）、`/api/webhook/verify`、`405` + `Allow` 与 `404` |
| `app.client` | `:js`（`calcit js` ES Modules） | 复用同一份 `app.contract` 构造请求体并解码响应，通过 `defexternal` / `js-cast` / `js-await` 隔离 `fetch` 宿主边界，并由 [smoke-client.mjs](smoke-client.mjs) 驱动端到端验证 |

## 三端检查与原生测试

在仓库根目录执行以下命令进行三端静态检查与原生单元测试：

```bash
# 1. 运行原生 :tests（Base64 / Base64URL / RFC 4231 HMAC-SHA256 / JWT / 编解码 / HTTP 路由）
cargo run --profile ci --bin calcit -- \
  examples/wasi-http-fullstack/calcit.cirru test --require-match

# 2. 检查共享契约命名空间（--static-core，零宿主依赖、无 Dynamic）
cargo run --profile ci --bin calcit -- \
  examples/wasi-http-fullstack/calcit.cirru --check-only --ns app.contract --static-core

# 3. 检查 JS 客户端入口（:js）
cargo run --profile ci --bin calcit -- \
  --entry js examples/wasi-http-fullstack/calcit.cirru js --check-only

# 4. 检查 WASI HTTP 服务端入口（:default）
cargo run --profile ci --bin calcit -- \
  examples/wasi-http-fullstack/calcit.cirru wasi --world http --check-only
```

## 编译与实时联调（`wasmtime serve` + `node`）

先编译 JS 运行时依赖、ES 模块客户端与 WASI HTTP 组件：

```bash
yarn compile
yarn procs-link

cargo run --profile ci --bin calcit -- \
  --entry js --emit-path examples/wasi-http-fullstack/js-out \
  examples/wasi-http-fullstack/calcit.cirru js

cargo run --profile ci --bin calcit -- \
  examples/wasi-http-fullstack/calcit.cirru wasi --world http \
  --emit-path target/wasi-http-fullstack
```

启动 `wasmtime serve` 并运行 Node 客户端联调脚本：

```bash
wasmtime serve --addr 127.0.0.1:8080 -W max-memory-size=8388608 target/wasi-http-fullstack/program.wasm
```

在另一个终端执行：

```bash
node examples/wasi-http-fullstack/smoke-client.mjs \
  http://127.0.0.1:8080 \
  examples/wasi-http-fullstack/js-out/app.client.mjs
```

## 集成测试

运行包含契约漂移双端同步拦截与实时 `wasmtime serve` + `node` 端到端验证的 Rust 集成测试：

```bash
CALCIT_WASI_REQUIRE_LIVE_TOOLS=1 cargo test --profile ci --test wasi_http_fullstack_cli
```

## 限制

- 示例内的 JWT 签名密钥、Webhook 密钥与演示账号（`alice:calcit-secret`、`demo:calcit-secret`）为固定演示配置，不用于生产环境。
- 示例在纯 Calcit 中实现 SHA-256 与 HMAC-SHA256 以保证 Native/JS/WASI 行为一致，高吞吐场景下可替换为硬件或宿主密码原语。
- 轻量级 JWT 仅支持 `HS256` 对称签名与 `exp` 过期校验，不实现非对称算法、JWK 轮换或服务端吊销列表。
- `smoke-client.mjs` 依赖 Node 20+ 原生 `fetch` 与已编译的 `@calcit/procs`（运行前需先执行 `yarn compile`）。
