---
title: "JS 与 WASI 双端能力指南"
summary: "对比与演示 Calcit 在浏览器/Node（calcit js）和 WASI 微型服务（calcit wasi）两条路线上的代码模式与能力边界"
scope: "core"
kind: "guide"
category: "installation"
aliases:
  - "js vs wasi"
  - "browser and wasi"
  - "wasi microservice"
  - "dual target"
  - "双端能力"
  - "微服务"
entry_for:
  - "calcit js"
  - "calcit wasi"
  - "calcit wasm"
id: core/targets/js-wasi
parent: core/ffi
related:
  - core/features/core-language
  - core/features/static-portable-core
  - core/wasm/component-boundary
---

# JS 与 WASI 双端能力指南

Calcit 以同一份 [Core Language（静态核心）](core-language.md) 驱动两条主力产品路线：**浏览器 / Node 交互应用（`calcit js`）** 与 **WASI 轻量微型服务 / CLI 组件（`calcit wasi`）**。

## 1. 双端能力矩阵

| 能力维度 | 共享静态核心（Core） | 浏览器 / Node 路线（`calcit js`） | WASI 微型服务路线（`calcit wasi`） |
| --- | --- | --- | --- |
| **产物形态** | `calcit.cirru` Snapshot | Typed Core JS ES Modules（`.mjs`）+ Source Map v3 | Perceus RC WASI 0.3 Component / HTTP Proxy / Realtime 状态组件（`.wasm`，100% Core 测试对齐） |
| **类型与数据** | `Struct`/`Enum`/`Union`/`Tuple`、`Option`/`Result`、`List`/`Map`/`Set`、`Buffer` | 完整核心类型 + `edn:parse` / `json:parse` / `try-decode-map-as` / `Any` | 闭合单态核心类型 + `JsonValue` / `EdnValue` / 闭合 EDN 编解码 |
| **状态模型** | 不可变持久化数据 | 顶层 `defref`（宿主 GC 托管，允许具体 `Ref<T>` 持有闭包/`Any`/`(Dyn Trait)`）+ 显式 `dispatch!` 驱动渲染与热重载 | 无环 `RefSafe` 顶层/局部状态（`E_SCHEMA_DEF_MISMATCH`）或单次请求隔离；HTTP / Realtime 宿主管理实例复用与快照 |
| **宿主互操作** | 禁止直接裸调宿主 | `:js-ffi` + `defexternal` + `js-cast` / `try-js-cast` + `try-js` + `JsNullish` + `:ffi :js` | `defwasm-import` / `defwasm-export`、`--world http` / `--world realtime` + `wss.wasi` |
| **异步与流** | 纯同步状态转移 + `HttpStreamWriter` 流式契约 | `:schema (:async)` / `(the Async $ fn () ...)` + `js-await` / `js-for-await` 对接 JS `Promise` | Component async adapter + `ReadableByteStream` 入站流 + `http-stream-response!` 增量出站流（SSE） |
| **典型场景** | 共享协议、校验与纯算法 | Respo Web 页面、实时协同前端、Node 工具链 | `wasmtime serve` / Spin / Linux `k3s` SpinKube / wasmCloud 微型 API、零 Rust 实时状态组件（`wss.wasi`）、沙箱工具命令 |

## 2. 共享静态契约层（两端直接共用）

将请求/响应 `Struct`、业务 `Enum` 与纯校验逻辑放在零宿主效应的共享命名空间中，可同时被 `js` 与 `wasi` 目标直接引用：

```cirru
defstruct CreateTodoReq (:title String) (:priority UInt8)
defstruct TodoItem (:id UInt32) (:title String) (:done? Bool false)
defenum ApiError (:empty-title) (:bad-payload String)

let
    sample-id $ match (number->uint32 1)
      (:ok n) n
      (:err msg) (raise msg)
    item $ TodoItem :id sample-id :title |Init
    validate-req $ the (Fn String Number $ -> (Result CreateTodoReq ApiError))
      fn (title prio)
        if (.blank? title)
          Result :err $ ApiError :empty-title
          match (number->uint8 prio)
            (:ok p)
              Result :ok $ CreateTodoReq :title (.trim title) :priority p
            (:err msg)
              Result :err $ ApiError :bad-payload msg
  assert= false $ :done? item
  assert=
    Result :err $ ApiError :empty-title
    validate-req "|   " 1
  assert= true $ .ok? $ validate-req "|Write docs" 2
```

## 3. 浏览器与 Node 路线（`calcit js`）

JS 路线将所有动态宿主行为收敛在声明 `:features :js-ffi` 的薄适配层中，向业务层只暴露闭合 Calcit 类型。

### 3.1 `defexternal`、`js-cast`、`try-js` 与精确 JS 导入名

在 Typed Core JS 中，外部 npm/ESM 导入遵守三条边界规则：

- **精确 `:refer` 导出名**：`ns` 中从外部 JS 模块 `:refer` 导入的标识符必须与 JS 导出名精确一致（如 `snake_case` 或 `camelCase`），编译器不再自动改写连字符。
- **裸 JS 导出函数通过 `js-cast` / `try-js-cast` 赋予闭合 `Fn` 签名**：例如 `|pkg :default hud!` 导入的默认或具名宿主函数在类型层面是 `JsObject`，调用前在 `:features :js-ffi` 适配函数内用 `js-cast` 或 `try-js-cast` 收窄为闭合 `Fn` 签名。
- **宿主异常使用 `try-js` 转为 `Result`**：同步抛出、宿主属性 getter 抛出及 `js-await` Promise 拒绝在 `:features :js-ffi` 中统一用 `(try-js body)` 捕获为 `Result<T, String>`。

```cirru.no-check
defexternal StorageHost (:target :browser)
  :names $ {} (:get-item |getItem) (:set-item! |setItem)
  :length Number
  .get-item $ Fn StorageHost String $ -> (JsNullish String)
  .set-item! $ Fn StorageHost String String $ -> Unit

; :schema -> quote $ Fn JsObject String (-> (Option String)) (:features :js-ffi)
defn load-draft (raw-storage key)
  let
      storage $ js-cast raw-storage StorageHost
    js-nullish->option $ storage .get-item key

; :schema -> quote $ Fn JsObject String (-> (Result Unit String)) (:features :js-ffi)
defn show-hud! (raw-hud text)
  let
      hud-fn $ js-cast raw-hud $ Fn String (-> Unit)
    try-js $ hud-fn text
```

### 3.2 `Promise` 异步拉取与受检解码

```cirru.no-check
defexternal FetchResponseHost (:target :browser) (:status Number)
  .text $ Fn FetchResponseHost $ -> JsObject

; :schema -> quote $ Fn String (-> (Result JsonValue String)) (:async) (:features :js-ffi)
defn fetch-json-value (url)
  let
      resp $ js-cast
        js-await $ js/fetch url
        , FetchResponseHost
      raw-text $ js-await $ resp .text
    if (string? raw-text) (json:parse raw-text) (Result :err |expected-string-body)
```

### 3.3 模块内嵌 JS 实现（`:ffi :js`）与构建命令

当需要封装 npm ESM 包或浏览器原生 API 时，可在定义元数据挂载 `:inline` 或模块内 `.js` 文件（自动生成内嵌 Source Map v3）：

```cirru.no-check
; CodeEntry "元数据示例"

:schema $ quote $ Fn String (-> String) (:features :js-ffi)

:ffi $ {} (:target :node)
  :js $ {} (:file |js-ffi-assets/base-name.js)
    :modules $ {} $ :path |node:path
```

```bash
calcit --entry browser calcit.cirru --check-only
calcit --emit-path dist/js --entry browser calcit.cirru js
```

## 4. WASI 微型服务与 CLI 路线（`calcit wasi`）

Perceus RC 是 `calcit wasm` 与 `calcit wasi` 的唯一后端（已完成核心测试集 100% 对齐，旧版 `emit_wasm` 与 `--legacy-wasm` 已移除）。WASI 路线直接编译为紧凑线性内存 `.wasm` 组件，网络传输、TLS、SQL/KV 连接池全部由宿主通过 WIT 提供。

### 4.1 WASI HTTP 微型服务入口（`--world http`）

配置 `:http` 入口指向签名为 `Fn HttpRequest (-> (Result HttpResponse String))` 的处理函数，产出的标准 `wasi:http/incoming-handler@0.2.x` 组件可直接部署至 `wasmtime serve`、`spin up`、Linux `k3s` SpinKube 与 wasmCloud（内置完整 WebAssembly `name` 自定义段，trap 时输出可读的 `<ns>/<def>` 调用栈），并支持通过 `http-stream-response!` / `http-stream-write!` / `http-stream-write-bytes!` 实时推送 SSE 流或通过 `defwasm-import` 调用完整 REST 方法的受控上游与 KV/SQL 接口：

```cirru.no-check
defenum UpstreamMethod (:get) (:post) (:put) (:delete) (:patch) (:head) (:options)

defstruct UpstreamHeader (:name String) (:value Buffer)

defstruct UpstreamResp (:body Buffer)
  :headers $ List UpstreamHeader
  :status UInt16

defenum UpstreamErr (:capability-denied) (:deadline) (:invalid-limit) (:invalid-target) (:request-too-large) (:response-too-large) (:transport String)

; "声明" WIT "宿主上游调用（无出站需求时可省略）"

defwasm-import send-upstream (method path body timeout-ms limit) |calcit:http/upstream@0.1.0 |send

; :schema $ quote $ Fn UpstreamMethod String Buffer UInt32 UInt32
  -> $ Result UpstreamResp UpstreamErr

; :schema -> quote $ Fn HttpRequest (-> (Result HttpResponse String))
defn handle-http (req)
  match (:path req)
    |/health $ Result :ok $ HttpResponse (:status 200)
      :headers $ []
      :body $ HttpBody :text |ok
    |/echo-json $ let
        text $ match (:body req)
          (:text s) s
          _ |{}
      match (json:parse text)
        (:ok payload)
          Result :ok $ HttpResponse (:status 200)
            :headers $ []
            :body $ HttpBody :text $ .to-json payload
        (:err err)
          Result :ok $ HttpResponse (:status 400)
            :headers $ []
            :body $ HttpBody :text err
    _ $ Result :ok $ HttpResponse (:status 404)
      :headers $ []
      :body $ HttpBody :text |not-found
```

编译并使用 `wasmtime serve` 直接运行微型服务：

```bash
calcit wasi calcit.cirru --entry http --world http --check-only
calcit wasi calcit.cirru --entry http --world http --emit-path target/http-service
wasmtime serve --addr 127.0.0.1:8080 target/http-service/program.wasm
```

### 4.2 有界字节流处理（`ReadableByteStream`）

处理大请求或分块流时，异步导出入口使用 `consume-readable-byte-stream` 按固定块上限消费字节，防止内存膨胀：

```cirru.no-check
; :schema -> quote $ Fn Buffer (-> Bool)
defn on-chunk (chunk)
  ; "返回" true "继续读取下一块，返回" false "提前结束"
  <= (&buffer:count chunk) 65536

; :schema -> quote $ Fn ReadableByteStream (-> (Result Unit StreamConsumeError)) (:async)
defwasm-export ingest-stream (stream)
  consume-readable-byte-stream stream 1048576 65536 on-chunk
```

### 4.3 WASI 0.3 CLI 命令与宿主能力

默认 `calcit wasi` 生成 WASI 0.3.1 `wasi:cli/command` 组件，内置参数、环境变量、时钟、安全随机数与 preopen 文件系统访问（`FsPath` 支持 `.exists?`、`.read-text`、`.write-text!`、`.read-bytes`、`.write-bytes!`、`.create-dir-all!`、`.remove-file!`、`.rename!`、`.read-dir` 与 `.walk-dir`，全部标记 `:io` 效应，core `calcit wasm` 明确报 `E_WASM_CAPABILITY` 拒绝）：

```cirru.no-check
; :schema -> quote $ Fn (-> Unit) (:features :io)
defn main! ()
  let
      now $ unix-time-ms
      conf-path $ fs:path |config.edn
    match (conf-path .read-text)
      (:ok content)
        println $ str "|loaded at " now |: content
      (:err err)
        eprintln $ str "|read failed: " err
```

```bash
calcit wasi calcit.cirru --emit-path target/cli
wasmtime run -S p3 -W component-model-more-async-builtins=y -W component-model-async-stackful=y --dir=. target/cli/program.wasm
```

### 4.4 自定义 WIT 组件与 `calcit-bindgen` 封装

需要对接自定义 SQL/KV 或第三方 WIT 接口时，存在两个方向：

1. **导出 Calcit 组件**：使用 `--boundary component` 导出 Interface IR v4 并由 `calcit-bindgen` 校验与打包：

```bash
calcit calcit.cirru wasm --boundary component --emit-path target/core
calcit calcit.cirru ffi export --boundary component > target/interface.cirru
calcit-bindgen validate target/interface.cirru --wit ./wit
calcit-bindgen generate target/interface.cirru --core-module target/core/program.wasm --out target/component
```

2. **导入第三方便携 WIT 组件并静态组合（`import-wit` + `wasm-compose`）**：用 `calcit-bindgen import-wit` 直接从 `.wit` 生成强类型 `defstruct` / `defenum` / `defwasm-import` Snapshot，在 `deps.cirru` 的 `:wasi-components` 声明组件路径与 `:sha256`（64 位十六进制摘要，由 `caps` 与 `calcit wasi` 编译期双重 fail-closed 校验完整性，不匹配或格式非法直接报 `E_WASI_COMPOSE`），随后 `calcit wasi` 会自动发现并通过 `wasm-compose` 静态组合成单一自包含 WASI 0.3 Component（也可通过 `--compose <wit-interface>=<path.wasm>` 显式覆盖，开发期加 `-w` / `--watch` 自动重编译）：

```bash
# 1. 从外部 WIT 接口生成强类型 Calcit 绑定 Snapshot
calcit-bindgen import-wit wit/calc.wit --interface demo:math/calc@0.1.0 --ns demo.math --out generated

# 2. 核对 deps.cirru 中的 :wasi-components 摘要与 Component 格式
caps verify

# 3. 自动发现 :wasi-components 并静态组合成单一 WASI 0.3 Component
calcit calcit.cirru wasi -o out/program.wasm
wasmtime run -S p3 -W component-model-more-async-builtins=y -W component-model-async-stackful=y out/program.wasm
```

在 Native 解释器（`calcit`、`calcit test`、`calcit eval`）中，`calcit` 主二进制保持**零 `wasmtime` / `cranelift` 编译期依赖**：运行时会自动扫描当前项目、`--dep` 模块目录、`.calcit/modules/*` 及已加载命名空间所属 `~/.config/calcit/modules/*/deps.cirru` 中的 `:wasi-components` 映射（如指定 `:sha256` 则对每个 `.wasm` 组件执行一次性摘要校验），并按 `CALCIT_WASM_HOST_DYLIB` → `<project_or_dep>/dylibs/` → `~/.config/calcit/modules/calcit_wasmtime/dylibs/` → `~/.local/lib/` 自动发现并通过 C-ABI buffer v1 动态加载 `libcalcit_wasmtime.{dylib,so,dll}`，使包含 `defwasm-import` 的模块可直接执行 `calcit test`；若本机未安装该动态库则不在启动时崩溃，仅在实际调用 `defwasm-import` 时报告清晰的 `E_WASM_IMPORT_UNBOUND`。

### 4.5 零 Rust WASI Realtime 状态组件（`--world realtime`）

需要持久化并广播实时状态的协同后端无需再自行编写 Rust `wasi-host`，直接用 `calcit wasi --world realtime` 把纯 Calcit 状态机编译成遵循 `calcit:realtime@0.1.0`（`world realtime`）契约的 WebAssembly Component（以顶层裸函数导出 5 个生命周期入口，`wasm-tools component wit` 显示为 `package root:component; world root`），并由 `calcit-wss` 提供的 `wss.wasi/wss-serve-realtime-component!` 作为原生宿主运行；详见 [WASI Realtime 状态组件](installation/wasi-realtime.md)。

## 5. 浏览器与 WASI 共享契约闭环（Static Core 全栈模式）

当浏览器页面（`calcit js`）与 WASI 微型服务（`calcit wasi`）位于同一 Snapshot 时，推荐按三层命名空间组织全栈契约，确保“单次类型修改、双端同步拦截”：

| 命名空间 | 架构层级 | 职责与检查命令 |
| --- | --- | --- |
| `app.contract` | `static-core`（零宿主效应） | 承载请求/响应 `Struct`（含 `Option` 与精确整数类型）、领域错误 `Enum`、线协议封装 `Struct` 与纯校验逻辑；通过 `calcit calcit.cirru --check-only --static-core --ns app.contract` 验证 |
| `app.browser` | `js-ffi-boundary` + 闭合 UI 逻辑 | 用 `defexternal` / `js-cast` / `js-await` 隔离异步传输，调用 `encode-map-as` / `json-stringify` 与 `json:parse` / `try-decode-map-as` 返回闭合 `Result<Resp, AppError>`；通过 `calcit --entry browser calcit.cirru js --check-only` 验证 |
| `app.service` | `wasi-host-boundary` + 闭合业务处理 | 在 WASI 入口（如 `read-stdin-text` 或 `--world http`）复用同一份 `app.contract` 类型完成请求解码、领域计算与响应编码；通过 `calcit calcit.cirru wasi --entry service --check-only` 验证 |

### 5.1 对称 `DataShapeGraph` 编解码与线协议封套

在跨端 JSON 传输边界，`Struct`（含 `Option` 字段：存在时输出字段值、为 `None` 时省略键）配合 `encode-map-as` / `json-stringify` 与 `json:parse`（Native/JS 直接配合 `try-decode-map-as`，或使用闭合 `JsonValue` 匹配）可在 Native、JS 与 WASI 三端产生一致的解码结果；对于 `Result<Resp, AppError>` 等需要跨 JSON 还原的枚举返回值，可在 `app.contract` 中定义扁平的线协议 `Struct`（如 `OrderResultWire`）完成确定性转换：

```cirru.no-check
; app.contract（纯静态核心，零宿主效应）

defstruct CreateOrderReq (:title String) (:quantity UInt16)
  :note $ Option String

defstruct OrderResp (:order-id String) (:title String) (:quantity UInt16) (:total-cents UInt32)
  :note $ Option String

defenum AppError (:empty-title) (:invalid-quantity String) (:codec-error String) (:transport-error String)

defstruct ErrorWire (:kind String)
  :detail $ Option String

defstruct OrderResultWire (:ok? Bool)
  :order $ Option app.contract/OrderResp
  :error $ Option app.contract/ErrorWire

; app.browser（calcit js 适配器，返回 Result<OrderResp, AppError>，不泄漏 Dynamic）
; :schema -> quote $ Fn JsObject app.contract/CreateOrderReq (-> (Result app.contract/OrderResp app.contract/AppError)) (:async) (:features :js-ffi)

defn submit-order (raw-client req)
  let
      payload-json $ encode-order-req req
      wire-res $ js-await $ post-order-json raw-client |/orders payload-json
    match wire-res
      (:err err) (Result :err err)
      (:ok body-text) (decode-order-result body-text)

; app.service（calcit wasi 微服务入口，复用同一份 CreateOrderReq / OrderResultWire）
; :schema -> quote $ Fn String (-> String) (:open :decode)

defn handle-order-json (raw)
  let
      outcome $ match (decode-order-req raw)
        (:err err) (Result :err err)
        (:ok req) (contract/fulfill-order req)
      wire $ contract/result->wire outcome
    json-stringify $ encode-map-as wire contract/OrderResultWire
```

纯静态契约逻辑（请求校验、可选 `Option` 字段与错误枚举分支）可在同一单块内直接验证：

```cirru
defstruct CreateOrderReq (:title String) (:quantity UInt16)
  :note $ Option String
defstruct OrderResp (:order-id String) (:title String) (:quantity UInt16) (:total-cents UInt32)
  :note $ Option String
defenum AppError (:empty-title) (:invalid-quantity String)

let
    fulfill-order $ the (Fn CreateOrderReq $ -> (Result OrderResp AppError))
      fn (req)
        let
            title $ .trim (:title req)
            qty $ :quantity req
          if (.blank? title)
            Result :err $ AppError :empty-title
            if
              and (>= qty 1) (<= qty 100)
              match (number->uint32 (* qty 250))
                (:err msg)
                  Result :err $ AppError :invalid-quantity msg
                (:ok total)
                  Result :ok $ OrderResp :order-id (str |ord- qty) :title title :quantity qty :total-cents total :note (:note req)
              Result :err $ AppError :invalid-quantity |quantity-must-be-between-1-and-100
    qty $ match (number->uint16 3)
      (:ok n) n
      (:err msg) (raise msg)
    qty-zero $ match (number->uint16 0)
      (:ok n) n
      (:err msg) (raise msg)
    qty-over $ match (number->uint16 101)
      (:ok n) n
      (:err msg) (raise msg)
    ok-res $ fulfill-order
      CreateOrderReq :title "|  Notebook  " :quantity qty :note (Some |rush)
    err-res $ fulfill-order
      CreateOrderReq :title "|   " :quantity qty :note None
    err-zero $ fulfill-order
      CreateOrderReq :title |Pen :quantity qty-zero :note None
    err-over $ fulfill-order
      CreateOrderReq :title |Pen :quantity qty-over :note None
  match ok-res
    (:err _) (raise |unexpected-error)
    (:ok resp)
      do
        assert= |ord-3 $ :order-id resp
        assert= |Notebook $ :title resp
        assert= 750 $ :total-cents resp
        assert= (Some |rush) (:note resp)
  assert= (Result :err (AppError :empty-title)) err-res
  assert= true $ .err? err-zero
  assert= true $ .err? err-over
```

### 5.2 三端同步验证命令

在日常开发或 CI 中按以下顺序验证共享契约：

```bash
# 1. 验证纯静态契约命名空间（零宿主依赖、无 Dynamic）与分层归属
calcit calcit.cirru --check-only --static-core --ns app.contract
calcit calcit.cirru query def app.contract/CreateOrderReq --format edn

# 2. 验证浏览器端类型与 js-ffi 边界，并生成 ES Modules
calcit --entry browser calcit.cirru js --check-only
calcit --entry browser --emit-path dist/js calcit.cirru js

# 3. 验证 WASI 微服务端，并构建 WASI 0.3 Component
calcit calcit.cirru wasi --entry service --check-only
calcit calcit.cirru wasi --entry service --emit-path target/wasi-service
```

当 `app.contract` 中的字段改名、数值精度变化或 `Option` 可空性调整后，上述 `js --check-only` 与 `wasi --check-only` 会同步在预处理阶段报错拦截。完整可运行参考夹具与端到端测试见 `tests/fixtures/fullstack-shared-contract.cirru` 与 `tests/fullstack_shared_contract_cli.rs`。

## 限制

- JS 端定义若包含 `:js-ffi` 或 `:ffi :js`，在 `native` 与 `wasi` 目标检查时会确定性拒绝；共享模块请保持零宿主效应。
- WASI Component 同步边界不传递函数闭包、`Ref`、`Dynamic` 或未单态化泛型；跨组件数据请使用闭合 `Struct`、`Enum`、`List`、`Buffer`、精确宽度数值或 `JsonValue`/`EdnValue` 文本。
- `json:parse` 属于 `static-core`（返回闭合 `Result<JsonValue, String>`），`try-decode-map-as` 属于 `:open :decode` 边界，须在各自目标（`app.browser` / `app.service`）的编解码适配器中完成收窄，不要直接放在 `--static-core` 契约命名空间内。
