---
title: "Ecosystem"
summary: "Calcit 生态系统：官方包注册表、前端与图形框架、WASI/Native 扩展与编辑器工具"
scope: "core"
kind: "guide"
category: "ecosystem"
aliases:
  - "libraries"
  - "modules"
  - "packages"
  - "生态"
---

# 生态系统与周边工具 (Ecosystem)

## 1. 包注册表与模块检索

官方包索引托管于 <https://libs.calcit-lang.org/base.cirru>，可通过 CLI 直接检索与查看模块文档：

```bash
calcit docs remote-libs search respo
calcit docs remote-libs readme respo.calcit
caps --ci
```

## 2. 核心应用框架

| 领域 | 项目 | 定位与适用目标 |
| --- | --- | --- |
| **Web UI（虚拟 DOM）** | [Respo](https://github.com/Respo/respo.calcit) | 纯函数虚拟 DOM、组件局部状态与静态 CSS 提取（`js`） |
| **2D / WebGL 画布** | [Phlox](https://github.com/Quamolit/phlox.calcit) | 基于 PIXI 的声明式图形界面封装（`js`） |
| **3D / Shader 空间** | [Triadica](https://github.com/Triadica/triadica-space) | 交互式三维几何与 Shader 空间渲染实验（`js`） |
| **实时协同工作流** | [Cumulo](https://github.com/Cumulo/cumulo-workflow.calcit) | 基于单向状态树与增量补丁的实时多端同步模板 |

## 3. WASI 与 Native 宿主扩展

- **WASI 组件绑定**：`calcit-bindgen`（配合 `calcit ffi export` Interface IR 生成 WIT 组件与能力白名单宿主，见 [JS 与 WASI 双端指南](targets-js-wasi.md)）。
- **Native Rust 扩展**：[`calcit_native_ffi`](https://crates.io/crates/calcit_native_ffi)、[`calcit-http`](https://github.com/calcit-lang/calcit-http)、[`calcit-wss`](https://github.com/calcit-lang/calcit-wss)、[`calcit_wasmtime`](https://github.com/calcit-lang/calcit_wasmtime)（见 [Rust FFI 绑定](installation/ffi-bindings.md)）。

## 4. 编辑器与诊断可视化

- [Calcit VS Code Extension](https://marketplace.visualstudio.com/items?itemName=calcit-lang.calcit)：Cirru 语法高亮与片段支持。
- `cr-mcp`：面向 AI Agent 的结构化查询与编辑 MCP 服务。
- [Calcit Error viewer](https://github.com/calcit-lang/calcit-error-viewer) / [Calcit IR viewer](https://github.com/calcit-lang/calcit-ir-viewer)：错误栈与编译期 IR 可视化工具。
- [Calcit Editor](https://github.com/calcit-lang/editor)：早期 Web 结构化编辑器。
