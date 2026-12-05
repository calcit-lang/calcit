---
title: "WASI Realtime 状态组件（--world realtime）"
summary: "使用 calcit wasi --world realtime 将纯 Calcit 实时状态机直接编译为 calcit:realtime@0.1.0 WASI 组件，无需在业务仓库编写或编译 Rust 宿主"
scope: "core"
kind: "guide"
category: "installation"
aliases:
  - "wasi realtime"
  - "calcit:realtime"
  - "wss.realtime"
  - "wss.wasi"
entry_for:
  - "calcit wasi"
id: core/wasm/realtime
parent: core/ffi
related:
  - core/wasm/http
  - core/wasm/component-boundary
---

# WASI Realtime 状态组件（`--world realtime`）

`calcit wasi --world realtime` 将 Calcit 实时应用状态机直接编译并封装为标准的 `calcit:realtime@0.1.0` WebAssembly Component，输出到目标目录的 `program.wasm`。业务项目无需再复制 `wit/` 或编写、编译 Rust `wasi-host`，只需要由 [`calcit-wss`](https://github.com/calcit-lang/calcit-wss)（`wss.wasi` 模块）作为共享原生宿主加载并托管生成的组件。

```text
Browser (calcit js) <-- WebSocket --> calcit-wss (app.wasi-host) <-- Canonical ABI --> .calcit/wasi-out/program.wasm (app.wasi-server + app.wasi-model)
```

## 1. 组件边界接口（`calcit:realtime@0.1.0`）

组件入口命名空间须通过 `defwasm-export` 导出以下 5 个同步函数，且结构体字段与枚举分支须保持 WIT 声明顺序。`calcit:realtime@0.1.0` 的 `world realtime` 以组件顶层导出（而非嵌套 `interface`）暴露这 5 个函数；因此对生成的 `program.wasm` 执行 `wasm-tools component wit` 时，工具会显示标准 `package root:component; world root` 与 5 个顶层 `export` 函数签名：

| 导出函数 | Calcit 参数与返回值 Schema | 说明 |
| --- | --- | --- |
| `init-state` | `Fn String (-> (Result Unit EngineError))` | 加载初始快照文本，初始化或恢复内部 `defref` 状态 |
| `on-connect` | `Fn UInt32 UInt64 (-> (Result StepResult EngineError))` | 处理客户端连接 `sid` 与当前时间戳 `now-ms` |
| `on-message` | `Fn UInt32 String String UInt64 (-> (Result StepResult EngineError))` | 解码并应用一条消息 `(sid payload op-id now-ms)` |
| `on-disconnect` | `Fn UInt32 UInt64 (-> (Result StepResult EngineError))` | 处理客户端断开连接与会话清理 |
| `export-snapshot` | `Fn (-> String)` | 导出用于持久化的 Cirru EDN 快照字符串 |

标准数据结构可直接使用 `wss.realtime` 提供的闭合名义定义，或在组件命名空间按相同字段与分支顺序声明：

```cirru.no-check
defstruct OutboundFrame (:sid UInt32) (:payload String)

defstruct StepResult
  :frames $ List OutboundFrame
  :dirty Bool
  :reel-length UInt32

defenum EngineError
  :invalid-wire String
  :invalid-snapshot String
  :unknown-op String
```

## 2. 零 Rust 业务工程结构与配置

业务仓库中不提交任何 `.rs`、`Cargo.toml`、`.wit` 或编译产物 `.wasm`；WASI 组件在本地构建与 CI 验证时按需生成到被 `.gitignore` 忽略的 `.calcit/wasi-out/` 目录。

推荐配置以下三层命名空间与两个独立 `:entries`：

- **`app.wasi-model`（`static-core` 层）**：零宿主效应、无弱类型的纯领域模型与线协议编解码（可通过 `calcit calcit.cirru --check-only --static-core --ns app.wasi-model` 验证）。
- **`app.wasi-server`（WASI 组件入口，`:target :wasm`）**：持有顶层状态 `defref`（建议全部显式声明 `:schema $ quote $ Ref ...`）并导出上述 5 个 `defwasm-export` 处理函数。
- **`app.wasi-host`（共享原生宿主入口，`:target :native`）**：调用 `calcit-wss` 提供的 `wss.wasi/wss-serve-realtime-component!` 与 `calcit.std.process/on-ctrl-c!`，负责加载 `program.wasm`、监听 WebSocket、定时快照持久化与优雅退出。

在 `deps.cirru` 引入 `calcit-wss`（`0.3.0` 及以上版本），在 `package.json` 挂载常用脚本，并将 `.calcit/` 加入 `.gitignore`：

```json
{
  "scripts": {
    "build-wasi": "calcit calcit.cirru --entry wasi-server wasi --world realtime --emit-path .calcit/wasi-out/",
    "run-wasi-server": "yarn build-wasi && calcit calcit.cirru --entry wasi-host"
  }
}
```

## 3. 代码结构示例

### 3.1 `app.wasi-server` 状态组件导出示例

```cirru.no-check
; defref 以定义条目的 :schema 声明闭合 Ref 类型，确保严格验证与 WASM 持久堆精确追踪
'*store $ %{} 'CodeEntry (:doc |)
  :code $ quote $ defref *store initial-store
  :schema $ quote $ Ref app.wasi-model/Store

; decode-op 与 updater 来自 app.wasi-model：前者把线协议文本解码为名义 Op，后者是纯状态转移

defwasm-export init-state (snapshot-text)
  hint-fn $ Fn String $ -> (Result Unit EngineError)
  if (.blank? snapshot-text)
    Result :ok &unit
    match (decode-snapshot snapshot-text)
      (:ok store)
        do (reset! *store store) (Result :ok &unit)
      (:err msg)
        Result :err $ EngineError :invalid-snapshot msg

defwasm-export on-connect (sid now-ms)
  hint-fn $ Fn UInt32 UInt64 $ -> (Result StepResult EngineError)
  let
      frame $ OutboundFrame :sid sid :payload (encode-snapshot @*store)
    Result :ok $ StepResult :frames ([] frame) :dirty false :reel-length (assert-type 0 UInt32)

defwasm-export on-message (sid payload op-id now-ms)
  hint-fn $ Fn UInt32 String String UInt64 $ -> (Result StepResult EngineError)
  match (decode-op payload)
    (:err msg)
      Result :err $ EngineError :invalid-wire msg
    (:ok op)
      let
          next-store $ swap! *store $ fn (store) (updater store op)
          ; 多会话广播可在 `*sessions` 中记录已连接的 `sid` 并为每个会话生成一条 `OutboundFrame`
          frame $ OutboundFrame :sid sid :payload (encode-snapshot next-store)
        Result :ok $ StepResult :frames ([] frame) :dirty true :reel-length (assert-type 0 UInt32)

defwasm-export on-disconnect (sid now-ms)
  hint-fn $ Fn UInt32 UInt64 $ -> (Result StepResult EngineError)
  Result :ok $ StepResult :frames ([]) :dirty false :reel-length (assert-type 0 UInt32)

defwasm-export export-snapshot ()
  hint-fn $ Fn (-> String)
  encode-snapshot @*store
```

### 3.2 `app.wasi-host` 原生托管入口示例

```cirru.no-check
; `*host-task` / `*ctrl-c-task` 显式声明 `:schema $ quote $ Ref $ Option FfiTask`
defref *host-task $ assert-type None (Option FfiTask)
defref *ctrl-c-task $ assert-type None (Option FfiTask)

defn main! ()
  hint-fn $ Fn (-> Unit) (:features :state :io)
  let
      config $ wss.wasi/RealtimeHostConfig
        :component-path |.calcit/wasi-out/program.wasm
        :storage-path $ Some |storage/calcit.cirru
        :host |127.0.0.1
        :port 5021
        :max-memory-bytes 67108864
      on-event $ fn (ev)
        hint-fn $ Fn wss.wasi/RealtimeHostEvent (-> Unit) (:features :io)
        match ev
          (:listening addr health) (println "|listening:" addr health)
          (:snapshot-saved reel-length) (println "|snapshot saved, reel length:" reel-length)
          (:error msg) (eprintln "|host error:" msg)
    reset! *host-task $ Some (wss.wasi/wss-serve-realtime-component! config on-event)
    reset! *ctrl-c-task $ Some (calcit.std.process/on-ctrl-c! on-exit!)
```

## 4. 构建、静态校验与端到端测试

在本地开发与 CI 中按以下顺序验证：

```bash
# 1. 静态核心与各入口严格检查
calcit calcit.cirru --check-only --static-core --ns app.wasi-model
calcit calcit.cirru --entry wasi-server --check-only --ns app.wasi-model --ns app.wasi-server
calcit calcit.cirru --entry wasi-host --check-only
calcit calcit.cirru fix --workflow strict --verify --format edn

# 2. 干跑校验 --world realtime 组件边界并编译组件
calcit calcit.cirru --entry wasi-server wasi --world realtime --check-only
calcit calcit.cirru --entry wasi-server wasi --world realtime --emit-path .calcit/wasi-out/

# 3. 运行静态领域模型与状态机单元测试，并启动共享宿主的 WebSocket 端到端验证
calcit calcit.cirru --entry wasi-server test app.wasi-model --require-match --summary-only
calcit calcit.cirru --entry wasi-server test app.wasi-server --require-match --summary-only
calcit calcit.cirru --entry wasi-host
```

从 Calcit `0.60.1` 起，`calcit wasi --world realtime` 将 `defwasm-export` / `defwasm-import` 校验与静态可达性种子限定在当前入口所属包命名空间内；外部依赖库（如 `bisection-key.wasm-probe`）自带的测试导出不再干扰业务项目的实时组件构建。

## 限制

- `--world realtime` 仅支持 `--boundary component`，传 `--boundary native` 会报错 `E_WASI_WORLD`。
- 不传 `--emit-core` 时禁止在入口包内声明 `defwasm-import` 或 5 个标准导出以外的 `defwasm-export`（分别报告 `E_WASI_REALTIME_IMPORT` 与 `E_WASI_REALTIME_EXPORT`）。
- 导出函数可达路径中仅允许纯计算与顶层 `defref` 状态；`println`、`eprintln`、`echo`、`get-env`、`get-args`、`quit!`、文件系统与时钟/随机数等宿主 IO 效果会在编译期报告 `E_WASI_REALTIME_CAPABILITY`。
- 网络监听、健康检查与磁盘快照读写由 `calcit-wss` 的 `wss.wasi/wss-serve-realtime-component!` 等宿主模块承担，不在状态组件内部执行。
- 业务项目中带 `:wasi-server` 标记测试或运行宿主入口测试时，客户端单元测试需通过 `--exclude-tag wasi-server` 隔离作用域，CI 需安装对应平台的 Rust 工具链以编译 `calcit-wss` 与 `calcit.std` 原生动态库。
