# WASI HTTP 组合外部 Rust Component 示例

`examples/wasi-http-compose-rust` 演示通过 `calcit wasi --world http --emit-core` 输出 Canonical ABI core module，与纯 Rust 编写的独立 WASI Component（`demo:crypto/signer@0.1.0`，零第三方 crate 依赖）通过 `wasm-tools` 嵌入与组合后，直接在 `wasmtime serve` 中处理 HTTP 请求。

## 架构与接口

- [`wit/deps/crypto/crypto.wit`](wit/deps/crypto/crypto.wit)：声明 `demo:crypto/signer@0.1.0` 接口，包含 `record digest-info { algorithm: string, hex: string }`、`sha256-bytes`、`sha256-raw`、`sha256-text`、`hmac-sha256-hex` 与 `verify-hmac-sha256`。
- [`wit/service.wit`](wit/service.wit)：定义组合世界 `service`，`include wasi:http/proxy@0.2.12;` 并 `import demo:crypto/signer@0.1.0;`。
- [`signer/src/lib.rs`](signer/src/lib.rs)：独立 Rust WASI 组件实现 FIPS 180-4 SHA-256、RFC 2104 HMAC-SHA256 与常量时间 hex 验签，导出标准 Canonical ABI 符号、`cabi_realloc`、输入缓冲区释放与 `cabi_post_*` 返回释放。
- [`calcit.cirru`](calcit.cirru)：`app.crypto-router` 提供纯静态核心（`--static-core`）的路由、查询串剥离、Header 解析、二进制响应与 JSON 错误封套；`app.main` 通过 `defwasm-import` 调用外部加密组件提供 HTTP 服务，并在每个响应附带 `X-Instance-Turn` 计数头。

## 路由

| 路径 | 方法 | 说明 |
| --- | --- | --- |
| `/health` | `GET` | 返回 `{"ok":true}`（所有路由在匹配前都会按首个 `?` 剥离查询字符串） |
| `/api/hash` | `POST` | 对文本或原始二进制请求体调用 Rust `sha256-text` / `sha256-bytes`，返回 `{"algorithm":"sha256","hex":"..."}` |
| `/api/hash/raw` | `POST` | 对空请求体或非 UTF-8 原始二进制请求体调用 Rust `sha256-raw`，返回 `200` `application/octet-stream` 32 字节原始摘要（文本体返回 `400`） |
| `/api/webhook/sign` | `POST` | 读取大小写无关的 `X-Webhook-Secret` 头并调用 Rust `hmac-sha256-hex` 生成签名 |
| `/api/webhook/verify` | `POST` | 校验 `X-Webhook-Secret` 与 `X-Signature-256` 头，调用 Rust `verify-hmac-sha256` 返回 `200` 及 `{"verified":true/false}`（缺失请求头或非法输入返回 `400`） |

## 前置工具

- `rustup target add wasm32-unknown-unknown`
- `wasm-tools`（已在 `1.246.2` 验证）
- `wasmtime`（已在 `50.0.0` 验证）

## 构建、组合与运行

在仓库根目录执行：

```bash
mkdir -p target/wasi-compose/deps

# 1. 构建并打包独立 Rust Signer Component
cargo build \
  --manifest-path examples/wasi-http-compose-rust/signer/Cargo.toml \
  --release --target wasm32-unknown-unknown
wasm-tools component embed \
  examples/wasi-http-compose-rust/wit/deps/crypto/crypto.wit \
  --world provider \
  examples/wasi-http-compose-rust/signer/target/wasm32-unknown-unknown/release/demo_crypto_signer.wasm \
  -o target/wasi-compose/signer.core.wasm
wasm-tools component new \
  target/wasi-compose/signer.core.wasm \
  -o target/wasi-compose/deps/signer.wasm

# 2. 编译 Calcit WASI HTTP core module 并嵌入 WIT 组合
cargo run --profile ci --bin calcit -- \
  examples/wasi-http-compose-rust/calcit.cirru \
  wasi --world http --emit-core --emit-path target/wasi-compose/calcit-core
wasm-tools component embed \
  examples/wasi-http-compose-rust/wit \
  --world service \
  target/wasi-compose/calcit-core/program.wasm \
  -o target/wasi-compose/service.core.wasm
wasm-tools component new \
  target/wasi-compose/service.core.wasm \
  -o target/wasi-compose/service.wasm

wasm-tools compose \
  target/wasi-compose/service.wasm \
  -d target/wasi-compose/deps/signer.wasm \
  -o target/wasi-compose/composed.wasm
wasm-tools validate --features all target/wasi-compose/composed.wasm
```

启动 `wasmtime serve` 并发送测试请求：

```bash
wasmtime serve --addr 127.0.0.1:8080 target/wasi-compose/composed.wasm
```

```bash
curl -i -X POST http://127.0.0.1:8080/api/hash -d 'abc'

printf '\x00\xff\x41' | curl -i -X POST http://127.0.0.1:8080/api/hash/raw --data-binary @- -o digest.bin

curl -i -X POST http://127.0.0.1:8080/api/webhook/sign \
  -H 'X-Webhook-Secret: Jefe' \
  -d 'what do ya want for nothing?'

curl -i -X POST http://127.0.0.1:8080/api/webhook/verify \
  -H 'X-Webhook-Secret: Jefe' \
  -H 'X-Signature-256: 5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843' \
  -d 'what do ya want for nothing?'
```

## 校验与测试

```bash
# 纯逻辑静态核心检查与原生 :unit 测试
cargo run --profile ci --bin calcit -- \
  examples/wasi-http-compose-rust/calcit.cirru --check-only --ns app.crypto-router --static-core
cargo run --profile ci --bin calcit -- \
  examples/wasi-http-compose-rust/calcit.cirru test --tag unit --require-match

# Rust signer 单元测试 + 完整端到端组合回归测试
cargo test --manifest-path examples/wasi-http-compose-rust/signer/Cargo.toml
cargo test --profile ci --test wasi_http_compose_cli
```

## 限制

- 跨组件 `record` / `variant` 须使 Calcit 中的 `defstruct` 字段 / `defenum` 变体源码声明顺序与对应 WIT 定义顺序保持一致（如 `digest-info` 的 `algorithm`、`hex`；Component ABI 边界保留源码声明顺序，见 [WASM Component 边界](../../docs/installation/wasm-component-boundary.md)）。
- `--world http --emit-core` 仅支持同步 Canonical ABI `defwasm-import`，不支持异步组件导入。
- `/api/webhook/sign` 与 `/api/webhook/verify` 仅接受 UTF-8 文本请求体；`/api/hash` 同时支持文本与二进制字节体；`/api/hash/raw` 仅接受空体或非 UTF-8 二进制体并返回原始 32 字节摘要。
