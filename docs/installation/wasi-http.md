---
title: "WASI HTTP 客户端与服务端"
summary: "基于 WASI Component 模型的有界 HTTP 客户端、--world http 微型服务、固定上游出站与流式响应指南"
scope: "core"
kind: "guide"
category: "installation"
aliases:
  - "wasi http"
  - "http server"
  - "http client"
  - "wasmtime serve"
  - "http 微服务"
entry_for:
  - "calcit wasi"
id: core/wasm/http
parent: core/ffi
related:
  - core/wasm/realtime
  - core/targets/js-wasi
  - core/wasm/component-boundary
---

# WASI HTTP 客户端与服务端

Calcit 在 WASI 路径（由 Perceus RC 唯一后端直接编译）将底层 `wasi:http` 的 resource、pollable 与传输细节收敛在宿主适配器中，向业务代码暴露**闭合名义类型契约**，可直接用于轻量 API 微型服务、边缘网关与受控出站客户端。

## 1. 核心 HTTP 名义契约

| 类型 | 结构说明 | 设计目的 |
| --- | --- | --- |
| `HttpMethod` | `:get`、`:post`、`:put`、`:delete`、`:patch`、`:head`、`:options`、`:connect`、`:trace`、`(:other String)` | 闭合标准与自定义请求方法 |
| `HttpHeader` | `(:name String)`、`(:value String)` | 严格 UTF-8 名义请求/响应头 |
| `HttpBody` | `(:empty)`、`(:text String)`、`(:bytes Buffer)` | 明确区分空载荷、UTF-8 文本与二进制流 |
| `HttpRequest` | `(:method HttpMethod)`、`(:path String)`、`(:headers (List HttpHeader))`、`(:body HttpBody)` | 入站 HTTP 请求名义视图 |
| `HttpResponse` | `(:status Number)`、`(:headers (List HttpHeader))`、`(:body HttpBody)` | 状态码（`200..599`）与闭合响应体 |
| `HttpStreamWriter` | 不透明流式写出令牌 | 配合 `http-stream-response!`、`http-stream-write!`、`http-stream-write-bytes!` 增量刷写 SSE / 分块响应 |

## 2. WASI HTTP 微型服务（`--world http`）

配置 Snapshot `:entries` 中的服务入口函数签名为 `Fn HttpRequest (-> (Result HttpResponse String))`，执行 `calcit wasi --world http` 生成 `wasi:http/incoming-handler@0.2.12` 组件：

```cirru.no-check
defn handle-request (req)
  fn-type $ Fn HttpRequest $ -> (Result HttpResponse String)
  match (:path req)
    |/health $ Result :ok $ HttpResponse (:status 200)
      :headers $ []
      :body $ HttpBody :text |ok
    |/api/echo $ let
        body-text $ match (:body req)
          (:text s) s
          _ |{}
      match (json:parse body-text)
        (:ok doc)
          Result :ok $ HttpResponse (:status 200)
            :headers $ []
            :body $ HttpBody :text $ .to-json doc
        (:err msg)
          Result :ok $ HttpResponse (:status 400)
            :headers $ []
            :body $ HttpBody :text msg
    _ $ Result :ok $ HttpResponse (:status 404)
      :headers $ []
      :body $ HttpBody :text |not-found
```

编译并直接用 `wasmtime serve` 启动（支持 `-o` / `--output <file.wasm>` 直接输出到指定文件，产出的标准 `wasi:http/incoming-handler@0.2.x` WebAssembly Component 无需修改即可直接运行在 `wasmtime serve`、`spin up`、Linux `k3s` SpinKube 以及 wasmCloud v2 Kubernetes `k8s/workload.yaml` 上，完整无状态示例见 [`examples/wasmcloud-http/`](../../examples/wasmcloud-http/)）。生成的 `.wasm` 内置完整的 WebAssembly `name` 自定义段（覆盖全部 `<ns>/<def>` 用户函数、trait 方法、闭包与运行时辅助函数），Wasmtime 与 Spin 宿主发生 trap 时可直接打印可读的 Calcit 函数调用栈。若目标宿主或 SpinKube / wasmCloud provider 绑定在 WASI `0.2.0`–`0.2.12` 的特定补丁版本，可显式传入 `--wasi-version <0.2.x>`（默认 `0.2.12`），编译器会同步输出对应版本的 `wasi:http/*`、`wasi:io/*`、`wasi:cli/*`、`wasi:clocks/*` 与 `wasi:random/*` 接口（含 `--emit-core`、DB 服务与 `calcit:http/upstream` 出站组合组件）：

```bash
calcit wasi calcit.cirru --entry http --world http --emit-path out
calcit wasi -w calcit.cirru --entry http --world http --output build/component.wasm
calcit calcit.cirru wasi --world http --wasi-version 0.2.0 --output build/component.wasm
wasmtime serve --addr 127.0.0.1:8080 out/program.wasm
```

本地迭代时可附加 `-w` / `--watch`（支持子命令位置 `calcit wasi -w ...` 与顶层 `calcit -w calcit.cirru wasi ...`）：首次编译完成后持续监听目标 Snapshot `.cirru`、`deps.cirru`、已加载模块目录、`include-text` / `include-bytes` 内嵌资源文件及 `:wasi-components` / `--compose` 组件文件变更，使用独立干净子进程重编译并原子替换输出 `.wasm`（编译报错时保留监听并等待下一次保存自动恢复）。

### 2.1 只读运行时配置（`get-env`）

`--world http` 处理器可直接调用 `get-env`（返回 `Option String`）读取宿主注入的只读环境变量；编译器按可达性仅在入口实际调用 `get-env` 时导入 `wasi:cli/environment@0.2.12`，未调用 `get-env` 的服务不会引入环境接口导入：

```cirru.no-check
defn handle-request (req)
  fn-type $ Fn HttpRequest (-> (Result HttpResponse String)) (:features :io)
  let
      mode $ .unwrap-or (get-env |APP_MODE) |dev
    Result :ok $ HttpResponse (:status 200)
      :headers $ []
      :body $ HttpBody :text mode
```

运行 `wasmtime serve` 时通过 `-Scli=y --env KEY=VALUE` 传入只读配置：

```bash
calcit wasi calcit.cirru --entry http --world http --emit-path out
wasmtime serve -Scli=y --env APP_MODE=prod --addr 127.0.0.1:8080 out/program.wasm
```

### 2.2 流式请求体处理（`ReadableByteStream`）

当服务需要处理超过 4 MiB 预缓冲上限的大体积上传时，可将 `--world http` 入口签名声明为 `Fn HttpRequest ReadableByteStream (-> (Result HttpResponse String))`。流式模式下，`HttpRequest` 的 `:body` 传入 `HttpBody :empty`，处理器通过 `consume-readable-byte-stream` 以恒定内存 `O(max-chunk-bytes)` 分块消费请求体，支持总量上限拦截（`StreamConsumeError :total-limit`）、回调返回 `false` 提前终止，并在 epilogue 自动释放未消费的底层流资源：

```cirru.no-check
defn handle-upload (req body-stream)
  fn-type $ Fn HttpRequest ReadableByteStream $ -> (Result HttpResponse String)
  match (consume-readable-byte-stream body-stream 8388608 65536 (fn (_chunk) true))
    (:ok _)
      Result :ok $ HttpResponse (:status 200)
        :headers $ []
        :body $ HttpBody :text |upload-accepted
    (:err _err)
      Result :ok $ HttpResponse (:status 413)
        :headers $ []
        :body $ HttpBody :text |payload-too-large
```

### 2.3 增量流式响应与 Server-Sent Events（`HttpStreamWriter`）

当服务需要边生成边推送 Server-Sent Events（SSE `text/event-stream`）、NDJSON 或大体积二进制响应时，可在 `--world http` 处理器中直接调用 `http-stream-response!`、`http-stream-write!` 与 `http-stream-write-bytes!`：

- **先提交头再刷写分块**：在 `calcit wasi --world http` 中，`http-stream-response!` 会校验状态码（`200..599`）与响应头（拒绝 `Content-Length` 与 hop-by-hop 受限头以启用 chunked 流式帧），**在进入回调前立即调用 `response-outparam.set` 提交响应头**，随后每次 `http-stream-write!`（UTF-8 `String`）或 `http-stream-write-bytes!`（`Buffer`）按 `<= 4096` 字节切片调用 `blocking-write-and-flush` 实时刷写到客户端，回调返回后自动关闭 `output-stream` 并调用 `outgoing-body.finish`。
- **单次请求单次提交保护**：每个入站请求最多只能提交一次流式响应（重复调用返回 `Result :err "|response stream already committed"`）；回调结束后 `HttpStreamWriter` 令牌立即失效，且顶层 `handle` 不会二次调用 `response-outparam.set`。
- **纯 Calcit `:tests` 原生回放**：在 Native（`calcit test` / `calcit eval`）与 JS 环境中，`http-stream-response!` 使用内存累加器运行同一回调并返回聚合后的 `Result<HttpResponse, String>`（纯文本写出还原为 `HttpBody :text`，含二进制写出还原为 `HttpBody :bytes`），因此无需启动外部进程即可直接为 SSE 处理器编写定义级 `:tests`：

```cirru
let
    handle-sse $ fn (req)
      fn-type $ Fn HttpRequest $ -> (Result HttpResponse String)
      http-stream-response! 200
        []
          HttpHeader :name |content-type :value "|text/event-stream; charset=utf-8"
          HttpHeader :name |cache-control :value |no-cache
        fn (writer)
          fn-type $ Fn HttpStreamWriter $ -> (Result Unit String)
          match (http-stream-write! writer "|event: ready\ndata: {\"step\":1}\n\n")
            (:ok _)
              http-stream-write! writer $ str "|event: path\ndata: " (:path req) "|\n\n"
            (:err err) (Result :err err)
    res $ handle-sse $ HttpRequest :method (HttpMethod :get) :path |/events :headers ([]) :body (HttpBody :empty)
  match res
    (:ok resp)
      do
        assert= 200 $ :status resp
        assert= (HttpBody :text "|event: ready\ndata: {\"step\":1}\n\nevent: path\ndata: /events\n\n") (:body resp)
    (:err err) (raise err)
```

## 3. 服务内调用受控上游（`calcit:http/upstream@0.1.0`）

当微服务需要转发或聚合固定上游时，用 `defwasm-import` 导入同步有界接口（CLI 仅在入口可达出站调用时自动组合出站适配器，请求与响应上限各 4 MiB）：

- `send(verb, path, body, timeout-ms, max-bytes)`：使用单源环境变量 `CALCIT_HTTP_UPSTREAM`。
- `send-with-headers(verb, path, headers, body, timeout-ms, max-bytes)`：传递自定义请求头（`List UpstreamHeader`），内置 RFC 9110 格式校验、hop-by-hop 受限头拦截（如 `Host`、`Transfer-Encoding`）以及数量/字节上限校验。
- `send-to(upstream, verb, path, headers, body, timeout-ms, max-bytes)`：按多源白名单环境变量 `CALCIT_HTTP_UPSTREAMS=name=origin,...` 路由到指定具名上游，默认 fail-closed 拦截未列明名称与裸 URL（防止 SSRF）。

```cirru.no-check
; 完整 7 方法枚举（旧版仅含 (:get) (:post) 的二元声明仍保持判别值 0/1 二进制兼容）
defenum UpstreamMethod (:get) (:post) (:put) (:delete) (:patch) (:head) (:options)

defstruct UpstreamHeader (:name String) (:value Buffer)

defstruct UpstreamResp (:body Buffer)
  :headers $ List UpstreamHeader
  :status UInt16

defenum UpstreamErr (:capability-denied) (:deadline) (:invalid-limit) (:invalid-target) (:request-too-large) (:response-too-large) (:transport String)

defwasm-import send-upstream (method path body timeout-ms max-bytes) |calcit:http/upstream@0.1.0 |send
defwasm-import send-upstream-headers (method path headers body timeout-ms max-bytes) |calcit:http/upstream@0.1.0 |send-with-headers
defwasm-import send-named-upstream (upstream method path headers body timeout-ms max-bytes) |calcit:http/upstream@0.1.0 |send-to
```

`UpstreamMethod` 完整覆盖 `:get`、`:post`、`:put`、`:delete`、`:patch`、`:head` 与 `:options` 七种标准 REST 方法（其中 `:get` / `:head` / `:delete` / `:options` 支持传空 `Buffer`，`:post` / `:put` / `:patch` / `:delete` 支持携带请求体字节）。通过环境变量授予单源或多源白名单上游地址：

```bash
calcit wasi --entry http --world http --emit-path out
wasmtime serve -Scli=y --env CALCIT_HTTP_UPSTREAM=http://127.0.0.1:8081 out/program.wasm
wasmtime serve -Scli=y --env CALCIT_HTTP_UPSTREAMS=alpha=http://127.0.0.1:8081,beta=http://127.0.0.1:8082 out/program.wasm
```

未配置 `CALCIT_HTTP_UPSTREAM` 时确定性返回 `:capability-denied`，越界响应返回 `:response-too-large`（完整示例见 `wasm-runtime/http-outgoing/examples/calcit/calcit.cirru`）。

## 4. 有界 HTTP 客户端组件与 `calcit-bindgen` 宿主

独立客户端组件通过 `calcit wasm --boundary component` + `calcit-bindgen` 生成默认拒绝的 Wasmtime 宿主（参考 [`examples/wasi-http-client/`](../../examples/wasi-http-client/)）：

```bash
calcit calcit.cirru wasm --boundary component --emit-path target/core
calcit calcit.cirru ffi export --boundary component > target/interface.cirru
calcit-bindgen generate target/interface.cirru --core-module target/core/program.wasm --out target/host
calcit-bindgen check target/interface.cirru --core-module target/core/program.wasm --out target/host
```

生成的宿主通过单个 Cirru EDN capability 配置文件白名单授权允许访问的域名、响应字节上限及可选 `:arguments-file` / `:result-file`：

```cirru.edn
{}
  :component |target/host/component.wasm
  :entry |fetch-status
  :allowed-origins $ [] |https://api.example.com
  :max-response-bytes 65536
  :arguments $ [] |https://api.example.com/v1/ping
```

## 5. WASI 0.3 流式 HTTP 演进验证

若需验证“请求流尚未发完即可边算边回传首段响应”，可运行仓库内的 WASI 0.3.2 `wasi:http/handler@0.3.2` 组合示例：

```bash
bash profiling/wasi-http-stream/run.sh
```

完整数据库联动与流式验收标准见 [`profiling/wasi-http-stream/README.md`](../../profiling/wasi-http-stream/README.md)。

## 6. 通用 `defwasm-import` / `defwasm-export` 自动 WIT world 组装与外部组合

`calcit wasi --world http` 支持直接消费任意符合 WIT 标识规范（`<namespace>:<package>/<interface>[@<semver>]`）的同步 `defwasm-import` 能力接口，同时也支持通过 `defwasm-export`（附带 `:ffi (:wasm (:interface ...))`）额外导出自定义命名 WIT 接口（例如在同一个组件中同时导出 `wasi:http/incoming-handler@0.2.0` 与 `wasmcloud:messaging/handler@0.2.0` 或内部管理接口 `acme:admin/ops@0.1.0`）。打包阶段会根据闭合 Canonical ABI 类型自动组装对应的 WIT world、record、enum、variant、受控 `resource` 句柄及跨接口 `use` 引用，无需 `--emit-core` 或手写外部 `.wit` 文件即可直接产出可部署的 WASI Component：

- 标准云原生能力接口示例：`wasi:logging/logging@0.1.0-draft`、`wasi:config/store@0.2.0-draft`、`wasi:config/runtime@0.2.0-draft`、`wasi:keyvalue/store@0.2.0-draft`（含 `resource bucket`）、`wasmcloud:messaging/consumer@0.2.0` 以及自定义业务 RPC 接口（如 `demo:crypto/signer@0.1.0`）。
- 与 `--wasi-version <0.2.x>`、`calcit:http/upstream@0.1.0` 出站组合以及 `:feature-policy (:ambient-io :error) (:dynamic :error) (:global-state :error) (:trap :error)` 协同工作；用户自定义接口声明的版本（如 `@0.1.0-draft`、`@0.2.0-draft`）保持原样，仅编译器管理的 WASI 0.2 HTTP/IO/CLI/Clocks/Random 随 `--wasi-version` 同步切换。
- 仅在入口与导出函数实际可达的 `defwasm-import` 会被编入最终 Component 的导入表；未引用导入会被自动裁剪。
- 全无 payload 的 `defenum` 自动映射为 WIT `enum`（匹配 `wasi:logging/logging` 的 `level` 等接口），含 payload 的 `defenum` 映射为 WIT `variant`，`defstruct` 映射为 WIT `record`（保持源码字段声明顺序）。
- 若组件不包含 HTTP 入口，而是纯消息消费、键值处理或业务 RPC 组件，可直接使用 `calcit wasi --world component --output build/component.wasm` 根据 `defwasm-import` 与 `defwasm-export`（支持命名 WIT 接口与顶层 world 函数导出）直接组装并产出标准 WASI Component，详见 [WASM Component 边界文档](wasm-component-boundary.md)。

```cirru.no-check
defenum Level (:trace) (:debug) (:info) (:warn) (:error) (:critical)
defenum ConfigError (:upstream String) (:io String)

defwasm-import host-log (level context message) |wasi:logging/logging@0.1.0-draft |log
defwasm-import config-get (key) |wasi:config/store@0.2.0-draft |get
```

```bash
# 直接产出带自动组装 WIT world 的标准 WASI Component（可直接部署到 wasmCloud v2 或交给 wasm-tools compose）
calcit calcit.cirru wasi --world http --wasi-version 0.2.0 --output build/component.wasm
wasm-tools compose build/component.wasm -d target/external-provider.wasm -o target/composed.wasm
```

若外部 provider 组件已登记在项目或依赖模块的 `deps.cirru` `:wasi-components` 中（或通过 `--compose <wit-interface>=<path.wasm>` 传入），`calcit wasi` 会在编译期自动完成静态 Component 组合，无需额外调用 `wasm-tools compose`；当 `:wasi-components` 条目声明了 `:sha256`（64 位十六进制 SHA-256 摘要）时，`calcit wasi` 会在读取 provider `.wasm` 时强制执行 fail-closed 完整性校验，格式非法或不匹配直接报 `E_WASI_COMPOSE` 阻断产物写出。

当需要使用外部手工维护的 WIT world、导入非 WIT 模块名，或在 `--world command` 下组合第三方异步 Component 时，仍可为 `calcit wasi`（默认 `--boundary component`）传入 `--emit-core` 跳过内置封装并输出 Canonical ABI core module，再配合 `wasm-tools component embed` / `new` / `compose` 完成封装：

- `--world http` 仅接受同步（sync）自定义导入与命名 WIT 接口导出，拒绝异步导入/导出、裸顶层 `defwasm-export` 及覆盖保留 `wasi:http/*` 等接口（`E_WASI_HTTP`）；非 WIT 模块名在不传 `--emit-core` 时报 `E_WASM_CAPABILITY`，非法 WIT 符号、资源方法接收者不匹配或导入/导出同一接口冲突报 `E_COMPONENT_IR_CONTRACT`。
- `--world command` 配合 `--emit-core` 同时接受同步与异步（async）自定义导入。
- 两种 world 均不允许自定义导入覆盖编译器管理的 WASI 命名空间（如 `wasi:http/*`、`wasi:io/*`、`wasi:clocks/*`、`wasi:cli/*`、`[export]wasi:cli/*`、`wasi:random/*`、`wasi:filesystem/*`、`wasi:sockets/*`）。

```bash
calcit wasi calcit.cirru --world http --emit-core --emit-path target/service-core
wasm-tools component embed ./wit --world service target/service-core/program.wasm -o target/service.embedded.wasm
wasm-tools component new target/service.embedded.wasm -o target/service.wasm
wasm-tools compose target/service.wasm -d target/external-provider.wasm -o target/composed.wasm
wasmtime serve --addr 127.0.0.1:8080 target/composed.wasm
```

可运行的 Rust SHA-256 / HMAC-SHA256 组合示例见 [`examples/wasi-http-compose-rust/`](../../examples/wasi-http-compose-rust/)；将 Calcit 编译为跨语言 Producer Component（Rust `wasmtime::component::bindgen!` 与 Node `jco`）以及面向 Wasmtime / Fermyon Spin 3.x / wasmCloud 1.x 的 WASI HTTP 宿主部署清单、接口审计与兼容要求见 [`examples/wasi-component-polyglot/`](../../examples/wasi-component-polyglot/)。

## 限制

- 默认 `calcit wasi --world http` 当前产出 WASI Preview 2 `incoming-handler@0.2.12` 组件以兼容主流宿主；WASI 0.3 原生流式服务通过独立组件组合路径交付。
- `--world http` 中的 `get-env` 仅提供只读进程启动环境变量视图（`wasi:cli/environment@0.2.12`）；需要动态键值配置或云原生能力注入时，直接通过 `defwasm-import` 导入 `wasi:config/store`、`wasi:logging/logging` 或 `wasi:keyvalue/store`。
- 有界出站接口不支持任意动态域名跳转、裸 Socket 或跳过 `max-response-bytes` 上限。
