---
title: "FFI Interface IR"
summary: "通过 calcit ffi export 导出确定性类型化 FFI 接口描述（Native IR v4 与 Component IR v4）"
scope: "core"
kind: "spec"
category: "installation"
aliases:
  - "ffi export"
  - "typed ffi bindgen"
  - "async fetch adapter"
  - "interface ir"
entry_for:
  - "calcit ffi export"
id: core/ffi/interface-ir
parent: core/ffi
related:
  - core/ffi
  - core/wasm/component-boundary
---

# FFI Interface IR 导出规范

`calcit ffi export` 在**不执行应用代码**的前提下静态扫描项目 Snapshot，输出确定性排序并带内容摘要 `revision` 的 **Interface IR v4**，供独立生成器 [`calcit-bindgen`](https://github.com/calcit-lang/calcit-bindgen) 生成 Rust、Calcit、TypeScript 或 WIT 绑定。

## 1. 两种导出边界命令

```bash
# 1) Native 原始绑定边界（默认 --boundary native，JSON 格式遵循 ffi-interface-ir-v4.schema.json）
calcit calcit.cirru ffi export
calcit calcit.cirru ffi export --format json --ns app.ffi

# 2) WASI Component 边界（提取 defwasm-import / defwasm-export，默认输出 Cirru EDN）
calcit calcit.cirru ffi export --boundary component
```

## 2. Native Interface IR v4 与 Component Interface IR v4 对比

| 维度 | `--boundary native` (IR v4) | `--boundary component` (IR v4) |
| --- | --- | --- |
| **提取对象** | 含 `:backend`/`:symbol`/`:invoke`/`:transport` 的本地 `:ffi` 定义 | 顶层 `defwasm-import` 与 `defwasm-export`（详见 [Component 边界](wasm-component-boundary.md)） |
| **调用模式** | `sync`（`edn-buffer-v1`）、`async`（`async-task-v1`）、`blocking-callback`（`blocking-host-v1`） | `sync` 或 `async`（由函数 schema `:async` 决定） |
| **基础与容器类型** | `Unit`、`Bool`、`Number`、`Int8`..`UInt64`、`Float32`/`Float64`、`String`、`Buffer`、`List`、`Option`、`Result`、本地单态 `Struct`/`Enum` | 同左闭合单态子集（精确映射 WIT Canonical ABI） |
| **专属扩展类型** | 支持 `FfiResource`（`resource-v1` 句柄）与闭合 `defunion` | 支持 `ReadableByteStream`（仅限 `async defwasm-export` 直接单参，映射 WIT `stream<u8>`） |
| **拒绝类型与诊断** | `Dynamic`（`E_FFI_IR_DYNAMIC_TYPE`）、回调闭包（`E_FFI_IR_CALLBACK_TYPE`）、`FfiTask`/`FfiResponse`（`E_FFI_IR_HOST_MANAGED_TYPE`）、`Map`/`Set`/`Ref` | 额外拒绝 `defunion` 与 `FfiResource`（`E_FFI_IR_UNSUPPORTED_TYPE`） |

> 注：`:kind :external-object`（`defexternal`）属于 JS 静态成员检查契约而非可导出函数绑定，请用 `calcit query def <ns>/<Name> --format edn` 查看。

## 3. 与 `calcit-bindgen` 协同现状

```bash
calcit calcit.cirru ffi export --format json --ns app.hash > target/ffi.json
# calcit-bindgen 0.1.12 目前仅支持 Native IR v2 / v3：
# calcit-bindgen validate target/ffi.json
# calcit-bindgen generate target/ffi.json --out src/generated
# calcit-bindgen check target/ffi.json --out src/generated
```

> **版本兼容性说明**：当前 `calcit ffi export` 导出的是 **Native Interface IR v4**，而外部发布版 `calcit-bindgen 0.1.12` 仅接受 Native IR v2 与 v3，因此对上述原生导出 JSON 执行 `calcit-bindgen validate target/ffi.json` 会因版本不匹配直接失败，原生 `bindgen` 生成链路在支持 IR v4 的新版本发布前暂不可用；WASM Component 边界请参见 [WASI HTTP 与 Bindgen](wasi-http.md)。

当导出定义含 `FfiTask`、`FfiResponse` 或回调参数时（如 [calcit-fetch 异步请求](https://github.com/calcit-lang/calcit-fetch/blob/main/docs/async-fetch.md)），IR 将其标记为 `status: unsupported` 并保留诊断码，提示由手写 Calcit 薄适配层使用 `ffi:task` / `ffi:response` 封装生命周期（详见 [异步 FFI 任务协议](ffi-async-protocol.md)）。
