---
title: "Installation"
summary: "安装 Calcit 与 caps 包管理器，以及查阅 JS/WASI 双端、Component Model 与 Rust C-ABI 扩展边界"
scope: "core"
kind: "hub"
category: "installation"
aliases:
  - "install calcit"
  - "cargo install"
  - "setup"
  - "安装与宿主边界"
---

# 安装、构建目标与 FFI 边界

## 1. 安装工具链

先安装 Rust 工具链，再分别安装独立发版的 `calcit`（编译器/运行时）与 `caps`（包管理器）：

```bash
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh

cargo install calcit --bin calcit
cargo install calcit-caps
```

验证安装并试运行片段：

```bash
calcit -v
calcit eval 'assert= ([] 2 4 6) $ map ([] 1 2 3) (fn (x) (* x 2))'
```

低资源 Linux 机器可使用无 WASM 预编译包或关闭默认 WASM 特性编译，详见 [无 WASM 构建](installation/no-wasm-build.md)；CI 配置见 [GitHub Actions](installation/github-actions.md)。

## 2. 模块管理（`caps`）

依赖声明在项目根目录 `deps.cirru` 中，运行 `caps` 下载并链接到 `.calcit/modules/`：

```cirru.edn
{} (:calcit-version |0.57.0)
  :dependencies $ {}
    |calcit-lang/memof |0.0.53
  :dev-dependencies $ {}
    |calcit-lang/lilac |main
```

详见 [模块目录与库/Demo 分组](installation/modules.md)。

## 3. 双端构建与 FFI 导航

- **双端总览**：[JS 与 WASI 双端能力指南](targets-js-wasi.md) · [核心、库与宿主能力边界](installation/host-capability-boundary.md)
- **WASM / WASI 微服务路线**：
  - [WASI HTTP 客户端与微型服务](installation/wasi-http.md)
  - [WASI Realtime 状态组件](installation/wasi-realtime.md)
  - [WASM Component 边界与 Canonical ABI](installation/wasm-component-boundary.md)
  - [WASM 支持矩阵与 `E_WASM_*` 诊断表](installation/wasm-support.md)
- **FFI 契约与 Native Rust 绑定**：
  - [FFI Interface IR 规范](installation/ffi-interface-ir.md)
  - [Rust C-ABI 动态库绑定](installation/ffi-bindings.md)
  - [异步 FFI 任务协议](installation/ffi-async-protocol.md) · [不透明资源协议](installation/ffi-resource-protocol.md) · [FFI 升级指南](installation/ffi-upgrade-guide.md)
- **维护与发布**：[发版流程](installation/release-process.md) · [发版恢复](installation/release-recovery.md)
