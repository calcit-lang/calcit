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

`calcit wasi --world realtime` 将 Calcit 实时应用状态机直接编译并封装为标准的 `calcit:realtime@0.1.0` WebAssembly Component，输出到目标目录的 `program.wasm`。业务项目无需再复制 `wit/` 或编写、编译 Rust `wasi-host`，只需要由 `calcit-wss`（`wss.wasi`）作为共享原生宿主加载并托管生成的组件。

## 1. 组件边界接口（`calcit:realtime@0.1.0`）

组件入口命名空间须通过 `defwasm-export` 导出以下 5 个同步函数，且结构体字段与枚举分支须保持 WIT 声明顺序：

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

## 2. 编译与托管运行

在业务仓库中配置 `--entry wasi-server`（目标 `:wasm`）与 `--entry wasi-host`（目标 `:native`），即可完成组件构建与 WebSocket 服务启动：

```bash
calcit calcit.cirru --entry wasi-server wasi --world realtime --emit-path .calcit/wasi-out/
calcit calcit.cirru --entry wasi-host
```

只校验边界签名与可达纯语义而不写出二进制文件时，追加 `--check-only`：

```bash
calcit calcit.cirru --entry wasi-server wasi --world realtime --check-only
```

组件外部组合需要调用第三方导出或导入时，可传 `--emit-core` 跳过内置组件封装并输出 Canonical ABI core module。

## 限制

- `--world realtime` 仅支持 `--boundary component`，传 `--boundary native` 会报错 `E_WASI_WORLD`。
- 不传 `--emit-core` 时禁止 `defwasm-import` 与 5 个标准导出以外的 `defwasm-export`（分别报告 `E_WASI_REALTIME_IMPORT` 与 `E_WASI_REALTIME_EXPORT`）。
- 导出函数可达路径中仅允许纯计算与顶层 `defref` 状态；`println`、`eprintln`、`echo`、`get-env`、`get-args`、`quit!`、文件系统与时钟/随机数等宿主 IO 效果会在编译期报告 `E_WASI_REALTIME_CAPABILITY`。
- 网络监听、健康检查与磁盘快照读写由 `calcit-wss` 的 `wss.wasi/wss-serve-realtime-component!` 等宿主模块承担，不在状态组件内部执行。
