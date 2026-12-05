# Calcit Component 跨语言调用与 WASI HTTP 多宿主兼容示例

`examples/wasi-component-polyglot` 演示两类跨生态互操作能力：

1. **Calcit 作为 Producer Component**：将纯逻辑 `--static-core` 模块（`pricing.core`）与 `defwasm-export` 边界（`pricing.main`）编译为标准 Canonical ABI 核心模块，使用 [`wit/pricing.wit`](wit/pricing.wit) 打包为标准 Component（`demo:pricing@0.1.0`），分别由独立 Rust 宿主（`wasmtime::component::bindgen!`）与 Node ESM 宿主（`@bytecodealliance/jco`）调用，往返传递名义 `Struct`、`Enum`、`Option`、`Result`、`List` 与 `String`。
2. **WASI HTTP 多宿主部署与接口审计**：以 [`examples/wasi-http-web-api/`](../wasi-http-web-api/) 为例，核对 `calcit wasi --world http` 产出的 `wasi:http/incoming-handler@0.2.12` 接口契约，并提供 Wasmtime（`wasmtime serve`）、Fermyon Spin 3.x（[`hosts/spin.toml`](hosts/spin.toml)）与 wasmCloud 1.x（[`hosts/wadm.yaml`](hosts/wadm.yaml)）的部署清单与兼容矩阵。

## 1. Producer Component 结构与构建

- [`calcit.cirru`](calcit.cirru)：
  - `pricing.core`（`--static-core`）：定义 `CustomerTier`、`LineItem`、`OrderInput`、`Quote`、`QuoteError` 与纯定价规则（`tier-discount-percent`、`evaluate-quote`、`format-quote-summary`），并附带 `:unit` 测试。
  - `pricing.main`：通过 `defwasm-export` 暴露 3 个同步 Canonical ABI 函数。所有跨边界 `defstruct` 字段与 `defenum` 变体的源码声明顺序与 [`wit/pricing.wit`](wit/pricing.wit) 一一对应。
- [`wit/pricing.wit`](wit/pricing.wit)：声明 `package demo:pricing@0.1.0;` 与 `world pricing`，供离线 `wasm-tools component embed` 与 `wasm-tools component new` 使用。

在仓库根目录执行校验与打包：

```bash
mkdir -p target/wasi-polyglot

# 1. Static Core 与原生单元测试
calcit examples/wasi-component-polyglot/calcit.cirru --check-only --static-core --ns pricing.core
calcit examples/wasi-component-polyglot/calcit.cirru test --tag unit --require-match

# 2. 导出 Component Interface IR 与核心模块，并打包为标准 Component
calcit examples/wasi-component-polyglot/calcit.cirru ffi export --boundary component --format edn
calcit examples/wasi-component-polyglot/calcit.cirru wasm --boundary component --emit-path target/wasi-polyglot/core

wasm-tools component embed \
  examples/wasi-component-polyglot/wit/pricing.wit \
  --world pricing \
  target/wasi-polyglot/core/program.wasm \
  -o target/wasi-polyglot/pricing.embedded.wasm
wasm-tools component new \
  target/wasi-polyglot/pricing.embedded.wasm \
  -o target/wasi-polyglot/pricing.wasm
wasm-tools validate --features all target/wasi-polyglot/pricing.wasm
```

## 2. Rust 与 Node 消费者验证

### Rust 消费者（`wasmtime::component::bindgen!`）

[`rust-consumer/`](rust-consumer/) 固定与工作区一致的 `wasmtime =48.0.7` 版本，直接基于 `../wit/pricing.wit` 生成强类型绑定并调用 `tier-discount-percent`、`evaluate-quote` 与 `format-quote-summary`：

```bash
cargo run --manifest-path examples/wasi-component-polyglot/rust-consumer/Cargo.toml \
  -- target/wasi-polyglot/pricing.wasm
```

### Node ESM 消费者（`@bytecodealliance/jco`）

[`js-consumer/`](js-consumer/) 固定 `@bytecodealliance/jco` `1.16.1`，将 `target/wasi-polyglot/pricing.wasm` 转译为 ESM 绑定后执行 [`js-consumer/index.mjs`](js-consumer/index.mjs)，验证与 Rust 宿主完全一致的 `Quote` 成功结果与 `ComponentError.payload` 枚举错误分支：

```bash
npm --prefix examples/wasi-component-polyglot/js-consumer install
npm --prefix examples/wasi-component-polyglot/js-consumer run transpile
npm --prefix examples/wasi-component-polyglot/js-consumer start
```

> `jco` 默认将顶层 WIT `result<T, E>` 的 `ok` 直接解包返回，将 `err(E)` 包装为 `ComponentError` 抛出（可通过 `err.payload` 读取 `{ tag, val }`）。

## 3. WASI HTTP 宿主接口审计与兼容要求

对 [`examples/wasi-http-web-api/calcit.cirru`](../wasi-http-web-api/calcit.cirru) 执行 `calcit wasi --world http` 后，经 `wasm-tools component wit` 验证，组件严格导出单个 HTTP 处理器且仅导入所需 WASI 0.2.12 能力（零 Preview 1 导入，无 `filesystem`、`sockets` 或 `wall-clock` 导入）：

- 导出：`wasi:http/incoming-handler@0.2.12`
- 导入：`wasi:http/types@0.2.12`、`wasi:io/error@0.2.12`、`wasi:io/streams@0.2.12`、`wasi:cli/stderr@0.2.12`、`wasi:clocks/monotonic-clock@0.2.12`、`wasi:random/random@0.2.12`

| 宿主运行时 | 验证方式 | 清单 / 启动方式 | 声明期望与版本要求 | 已知差异与注意事项 |
| --- | --- | --- | --- | --- |
| **Wasmtime** (`wasmtime serve`) | 实时 HTTP 回归（CI `49.0.1` / 本地 `50.0.0`，见 `wasi_http_web_api_cli`） | `wasmtime serve --addr 127.0.0.1:8080 --max-instance-reuse-count 64 -W max-memory-size=8388608 target/wasi-http-web-api/program.wasm` | 原生支持 `wasi:http/incoming-handler@0.2.12` 与 `clocks`/`random`/`cli/stderr` | `wasmtime serve` 默认每次请求重建实例（`--max-instance-reuse-count 1`）；依赖实例内 `defref` 持久化状态时须显式提高复用上限 |
| **Fermyon Spin 3.x** | WIT 接口审计 + 清单契约校验 | [`hosts/spin.toml`](hosts/spin.toml)（`spin_manifest_version = 2`、`[[trigger.http]]`、`spin build && spin up`） | 要求宿主内置 Wasmtime/WASI 适配器接受 `wasi:http@0.2.12` 及 `clocks`/`random`/`cli/stderr` | `allowed_outbound_hosts = []` 对应无出站请求的服务；若使用锁定旧版 `0.2.0`–`0.2.6` 的 Spin 发行版，会出现 WASI `0.2.12` 接口版本不匹配 |
| **wasmCloud 1.x** | WIT 接口审计 + 清单契约校验 | [`hosts/wadm.yaml`](hosts/wadm.yaml)（OAM `Application` + `ghcr.io/wasmcloud/http-server:0.26.0`、`wash app deploy`） | 通过 `link` trait 绑定 `namespace: wasi`、`package: http`、`interfaces: [incoming-handler]` | 集群部署通常需先 `wash push` 到 OCI 仓库或开启本地 `file://` 加载；若宿主 `http-server` provider 固定 `wasi:http@0.2.0` 而未开启 `0.2.12` 兼容，会因次版本后缀拒绝链接 |

## 4. 自动化回归测试

```bash
CALCIT_WASI_REQUIRE_LIVE_TOOLS=1 cargo test --profile ci --test wasi_polyglot_component_cli
```

## 限制

- Producer Component 中跨边界的 `defstruct` 字段与 `defenum` 变体须保持与 `wit/pricing.wit` 一致的源码声明顺序（Component ABI 边界保留源码声明顺序，见 [WASM Component 边界](../../docs/installation/wasm-component-boundary.md)）。
- `calcit wasm --boundary component` 导出的同步函数使用 `world` 级顶层导出名（如 `evaluate-quote`），因此 `wit/pricing.wit` 直接在 `world pricing` 中声明导出函数，而非嵌套 `interface` 导出。
- 仓库默认 CI 不在线拉取 npm 包；`jco` 消费端测试仅在 `PATH` 中已存在 `jco` 时执行 live smoke，否则显式跳过，可在本地联网环境用上述 `npm` 命令完整复现。
- `hosts/spin.toml` 与 `hosts/wadm.yaml` 面向支持 `wasi:http@0.2.12` 的宿主版本；仓库 CI 环境未安装 `spin` 与 `wash` 守护进程，由 `wasi_polyglot_component_cli` 通过 WIT 接口审计验证契约一致性。
