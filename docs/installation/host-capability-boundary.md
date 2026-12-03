---
title: "Core, library, and host capability boundary"
summary: "Calcit 效应分层归属原则、跨后端宿主能力矩阵与新增 Core 能力准入清单"
scope: "core"
kind: "spec"
category: "installation"
aliases:
  - "host capabilities"
  - "core effect boundary"
  - "platform capability matrix"
id: core/host-capability-boundary
related:
  - core/ffi
  - core/targets/js-wasi
---

# 核心、标准库与宿主能力边界

本规范定义有副作用或平台相关能力应归属在 **Calcit Core**、**Calcit 模块库** 还是 **宿主适配器（JS / WASI / Native FFI）**，避免跨层重复实现或伪造空桩。

## 1. 分层归属原则

| 层级 | 负责内容 | 严禁越界承担 |
| --- | --- | --- |
| **Calcit Core** | 高频最小语义原语、跨后端统一的名义能力类型（`FsPath`、`Option`、`Result`） | OS 重试策略、进程信号管理、时区库、具体网络协议栈 |
| **Calcit 模块库** | 纯函数组合、类型化包装方法、参数归一化与校验 | 裸指针管理、底层分配器所有权、重复传输循环 |
| **宿主适配器 / 扩展模块** | DOM/WebGPU、Node I/O、WASI HTTP/SQL/KV 适配器、Native 网络与加密引擎 | 本可用普通纯 Calcit 表达的业务数据转换 |
| **`calcit_native_ffi`** | 版本化 C ABI 描述符、Buffer 所有权、异步队列与背压原语 | 任何具体 HTTP / 文件 / 正则领域逻辑 |
| **编译期宏（`Macro`）** | 语法树检查与代码生成（可声明只读编译期 `:capabilities`） | 展开期执行文件写入、子进程或宿主 FFI |

**准入铁律**：不支持某能力的后端必须在检查、代码生成或调用时**确定性报错**，严禁返回静默空值或伪造成功。

## 2. 跨后端宿主能力矩阵

| 能力项 | Native (Rust) | JS: Node | JS: Browser | WASI / WASM | 规范入口 |
| --- | --- | --- | --- | --- | --- |
| 纯计算、`Option`/`Result`、闭合集合与名义类型 | 支持 | 支持 | 支持 | 支持 | [Core Language](../core-language.md) |
| 封闭 JSON / EDN 解析与序列化 | 支持 | 支持 | 支持 | 支持 | `json:parse`、`edn:parse`、`try-parse-cirru-edn-as` |
| 系统毫秒时间 / 单调时钟 | 支持 | `Date.now` / `uptime` | `Date.now` / `performance.now` | WASI 0.3 `command`、`--world http`、Preview 1（纯 core WASM 拒绝） | `unix-time-ms`、`monotonic-time-ms` |
| 同步等待（`0..4294967295` ms） | 当前线程 sleep | 宿主注入或 `Atomics.wait` | 主线程不可用（返回 `:err`） | WASI 0.3 `monotonic-clock#wait-for` / Preview 1 | `wait-ms`（`Result Unit String`） |
| 安全随机字节（`0..65536` B） | 系统 CSPRNG | Web Crypto | Web Crypto | WASI 0.3 / 0.2.12 `random` / Preview 1 | `secure-random-bytes`（`Result Buffer String`） |
| 路径值构造（零 I/O） | 支持 | 支持 | 支持 | 支持 | `fs:path`、`FsPath .to-string` |
| 文本与字节文件读写 | 支持 | 宿主注入 | `localStorage` 适配（文本） | WASI 0.3 / Preview 1 preopen 目录内 | `FsPath .read-text` / `.write-text!` / `.read-bytes` / `.write-bytes!` |
| 目录枚举与有界递归遍历 | 支持 | 宿主注入 | 不支持 | WASI 0.3 / Preview 1 preopen（深度 ≤64、≤4096 项、不跟软链） | `FsPath .read-dir` / `.walk-dir` |
| HTTP 入站服务与有界出站 | `calcit-http` / `calcit-fetch` | Node 适配器 | `fetch` 适配器（仅客户端） | `calcit wasi --world http` + `calcit:http/upstream` / `calcit-bindgen` | [WASI HTTP](wasi-http.md) · [JS Interop](../features/js-interop.md) |
| Native 动态库 C ABI 生命周期 | C-safe FFI v1 | 不适用 | 不适用 | 由 WIT Component 替代 | `FfiTask`、`FfiResponse`（见 [Rust FFI](ffi-bindings.md)） |

## 3. 新增 Core 效应评审清单

1. 输入输出、错误分类（`Result`/`Option`）与取消语义是否完全独立于特定宿主语言？
2. 是否同时补齐了 Native、JS、WASI 的运行回放测试（或明确的不可用诊断测试）？
3. 原始句柄、指针与状态码是否已封装在名义类型内部，未向业务层泄露？
4. 编译期宏权限（`:capabilities`）是否与运行期效应（`:features`）严格分离？
