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
  - core/wasm/component-boundary
---

# JS 与 WASI 双端能力指南

Calcit 以同一份 [Core Language（静态核心）](core-language.md) 驱动两条主力产品路线：**浏览器 / Node 交互应用（`calcit js`）** 与 **WASI 轻量微型服务 / CLI 组件（`calcit wasi`）**。

## 1. 双端能力矩阵

| 能力维度 | 共享静态核心（Core） | 浏览器 / Node 路线（`calcit js`） | WASI 微型服务路线（`calcit wasi`） |
| --- | --- | --- | --- |
| **产物形态** | `calcit.cirru` Snapshot | ES Modules（`.mjs`）+ Source Map v3 | WASI 0.3 Component / Preview 2 HTTP 组件（`.wasm`） |
| **类型与数据** | `Struct`/`Enum`/`Union`/`Tuple`、`Option`/`Result`、`List`/`Map`/`Set`、`Buffer` | 完整核心类型 + `edn:from-dynamic` / `try-decode-map-as` | 闭合单态核心类型 + `JsonValue` / `EdnValue` / 闭合 EDN 编解码 |
| **状态模型** | 不可变持久化数据 | 顶层 `defref` + `add-watch!` 驱动 Respo 增量渲染与热重载 | 单次请求隔离或受控顶层状态；宿主管理并发实例复用 |
| **宿主互操作** | 禁止直接裸调宿主 | `:js-ffi` + `defexternal` + `js-cast` + `JsNullish` + `:ffi :js` | `defwasm-import` / `defwasm-export` + `calcit-bindgen` WIT 绑定 |
| **异步与流** | 纯同步状态转移 | `hint-fn Async` + `js-await` / `js-for-await` 对接 JS `Promise` | Component async adapter + `ReadableByteStream` 流式分块处理 |
| **典型场景** | 共享协议、校验与纯算法 | Respo Web 页面、实时协同前端、Node 工具链 | `wasmtime serve` 微型 API、边缘转换网关、沙箱工具命令 |

## 2. 共享静态契约层（两端直接共用）

将请求/响应 `Struct`、业务 `Enum` 与纯校验逻辑放在零宿主效应的共享命名空间中，可同时被 `js` 与 `wasi` 目标直接引用：

```cirru
let
    CreateTodoReq $ defstruct CreateTodoReq (:title String) (:priority UInt8)
    TodoItem $ defstruct TodoItem (:id UInt32) (:title String) (:done? Bool false)
    ApiError $ defenum ApiError (:empty-title) (:bad-payload String)
    sample-id $ match (number->uint32 1)
      (:ok n) n
      (:err msg) (raise msg)
    item $ TodoItem :id sample-id :title |Init
    validate-req $ fn (title prio)
      hint-fn $ Fn String Number $ -> (Result CreateTodoReq ApiError)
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

### 3.1 `defexternal` 与 `js-cast` 强类型宿主对象

```cirru.no-check
defexternal StorageHost (:target :browser)
  :names $ {} (:get-item |getItem) (:set-item! |setItem)
  :length Number
  .get-item $ Fn StorageHost String $ -> (JsNullish String)
  .set-item! $ Fn StorageHost String String $ -> Unit

defn load-draft (raw-storage key)
  hint-fn $ Fn JsObject String
    -> $ Option String
    :features :js-ffi
  let
      storage $ js-cast raw-storage StorageHost
    js-nullish->option $ storage .get-item key
```

### 3.2 `Promise` 异步拉取与受检解码

```cirru.no-check
defexternal FetchResponseHost (:target :browser) (:status Number)
  .text $ Fn FetchResponseHost $ -> JsObject

defn fetch-json-value (url)
  hint-fn $ Fn String
    -> $ Result JsonValue String
    :async
    :features :js-ffi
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
calcit --entry browser calcit.cirru js --emit-path dist/js
```

## 4. WASI 微型服务与 CLI 路线（`calcit wasi`）

WASI 路线直接编译为紧凑线性内存 `.wasm` 组件，网络传输、TLS、SQL/KV 连接池全部由宿主通过 WIT 提供。

### 4.1 WASI HTTP 微型服务入口（`--world http`）

配置 `:http` 入口指向签名为 `Fn HttpRequest (-> (Result HttpResponse String))` 的处理函数，并可通过 `defwasm-import` 调用受控上游或 KV/SQL 接口：

```cirru.no-check
defenum UpstreamMethod (:get) (:post)

defstruct UpstreamHeader (:name String) (:value Buffer)

defstruct UpstreamResp (:body Buffer)
  :headers $ List UpstreamHeader
  :status UInt16

defenum UpstreamErr (:capability-denied) (:deadline) (:invalid-limit) (:invalid-target) (:request-too-large) (:response-too-large) (:transport String)

; "声明" WIT "宿主上游调用（无出站需求时可省略）"

defwasm-import send-upstream (method path body timeout-ms limit) |calcit:http/upstream@0.1.0 |send

; :schema $ quote $ Fn UpstreamMethod String Buffer UInt32 UInt32
  -> $ Result UpstreamResp UpstreamErr

defn handle-http (req)
  hint-fn $ Fn HttpRequest $ -> (Result HttpResponse String)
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
defn on-chunk (chunk)
  hint-fn $ Fn Buffer $ -> Bool
  ; "返回" true "继续读取下一块，返回" false "提前结束"
  <= (&buffer:count chunk) 65536

defwasm-export ingest-stream (stream)
  hint-fn $ Fn ReadableByteStream
    -> $ Result Unit StreamConsumeError
    :async
  consume-readable-byte-stream stream 1048576 65536 on-chunk
```

### 4.3 WASI 0.3 CLI 命令与宿主能力

默认 `calcit wasi` 生成 WASI 0.3.1 `wasi:cli/command` 组件，内置参数、环境变量、时钟、安全随机数与 preopen 文件系统访问：

```cirru.no-check
defn main! ()
  hint-fn $ Fn (-> Unit) (:features :io)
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

需要对接自定义 SQL/KV 或第三方 WIT 接口时，使用 `--boundary component` 导出 Interface IR v4 并由 `calcit-bindgen` 校验与打包：

```bash
calcit calcit.cirru wasm --boundary component --emit-path target/core
calcit calcit.cirru ffi export --boundary component > target/interface.cirru
calcit-bindgen validate target/interface.cirru --wit ./wit
calcit-bindgen generate target/interface.cirru --core-module target/core/program.wasm --out target/component
```

## 限制

- JS 端定义若包含 `:js-ffi` 或 `:ffi :js`，在 `native` 与 `wasi` 目标检查时会确定性拒绝；共享模块请保持零宿主效应。
- WASI Component 同步边界不传递函数闭包、`Ref`、`Dynamic` 或未单态化泛型；跨组件数据请使用闭合 `Struct`、`Enum`、`List`、`Buffer`、精确宽度数值或 `JsonValue`/`EdnValue` 文本。
