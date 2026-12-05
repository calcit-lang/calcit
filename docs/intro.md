---
title: "Introduction"
summary: "Calcit 语言总览：静态核心语言、名义类型系统、持久化数据结构、显式 FFI 以及 JS 与 WASI 双端编译能力"
scope: "core"
kind: "hub"
category: "intro"
aliases:
  - "introduction"
  - "getting started"
  - "language overview"
  - "语言介绍"
id: core/intro
leads_to:
  - core/features/core-language
  - core/targets/js-wasi
  - core/features
  - core/data
---

# Calcit 语言总览

Calcit 是一门基于 Cirru 缩进语法树的**静态类型化函数式语言**，由 Rust 实现编译器与原生解释器，统一支持编译到 **JavaScript（ES Modules）** 与 **WebAssembly / WASI 组件**。

## 核心能力地图

| 方向 | 核心设计 | 入口文档 |
| --- | --- | --- |
| **Core Language（静态核心）** | 跨 Native / JS / WASI 一致的名义类型、严格 `Bool` 条件、纯集合与 `Option`/`Result` | [Core Language 规范](core-language.md) |
| **类型系统与多态** | `defstruct`/`defenum`/`defunion`、泛型 `:where`、静态连贯 Trait、`(Dyn Trait)`、`Any`、效应标注 | [类型使用指南](type-guidance.md) · [Traits](features/traits.md) · [效应边界](features/effects.md) |
| **持久化数据结构与编解码** | `List`/`Map`/`Set`/`Tuple`/`Buffer`、`JsonValue`、`EdnValue`、闭合 `DataShapeGraph` | [数据类型](data.md) · [EDN 与受检解码](data/edn.md) |
| **JS 与 WASI 双端路线** | 浏览器/Node（`:js-ffi`、`defexternal`、`js-cast`）与 WASI 服务组件（`--world http`、`--world realtime`、WIT） | [JS 与 WASI 双端指南](targets-js-wasi.md) · [JS 互操作](features/js-interop.md) · [WASI HTTP](installation/wasi-http.md) · [WASI Realtime](installation/wasi-realtime.md) |
| **FFI 与结构化工具链** | `calcit-bindgen` Interface IR v4、`calcit_native_ffi` C ABI、`query`/`edit`/`tree`/`fix` | [WASM Component 边界](installation/wasm-component-boundary.md) · [Agent 指南](CalcitAgent.md) |

## 30 秒代码速览

```cirru
let
    Metric $ defstruct Metric (:name String) (:value Number)
      :unit $ Option String
    CheckResult $ defenum CheckResult (:pass String) (:warn String Number)
    m $ Metric :name |latency :value 12.5 :unit |ms
    evaluate $ fn (item limit)
      hint-fn $ Fn Metric Number $ -> CheckResult
      if
        <= (:value item) limit
        CheckResult :pass $ :name item
        CheckResult :warn (:name item) (:value item)
    badge $ match (evaluate m 20)
      (:pass name) (str |ok: name)
      (:warn name v) (str |slow: name |= v)
  assert= (Some |ms) (:unit m)
  assert= |ok:latency badge
```

## 快速安装与运行

```bash
# 安装编译器与包管理器
cargo install calcit --bin calcit
cargo install calcit-caps

# 直接求值片段
calcit eval 'map ([] 1 2 3) (fn (x) (* x 10))'

# 严格类型检查 / 编译到 JS / 编译到 WASI HTTP 服务
calcit calcit.cirru --check-only
calcit --emit-path dist/ calcit.cirru js
calcit wasi calcit.cirru --entry http --world http --emit-path target/http
```

## 延伸阅读

- [语言核心概览](intro/overview.md) · [Cirru 缩进语法](cirru-syntax.md) · [速查表](quick-reference.md)
- [实时应用状态模型](intro/realtime-applications.md) · [Clojure 迁移对照](intro/from-clojure.md)
