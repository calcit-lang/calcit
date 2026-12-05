---
title: "Features"
summary: "Calcit 语言特性总导航：Core Language 静态核心、类型系统、持久化数据结构、Trait 多态、FFI 与双端编译"
scope: "core"
kind: "hub"
category: "features"
aliases:
  - "language features"
  - "collections"
  - "methods"
  - "interop"
  - "type system"
entry_for:
  - "impl-traits"
  - "assert-type"
id: core/features
leads_to:
  - core/features/core-language
  - core/features/list
  - core/features/structs
  - core/features/anonymous-enums
  - core/features/enums
  - core/features/unions
  - core/features/type-guidance
  - core/features/api-roles
  - core/features/effects
---

# 语言特性导航

Calcit 围绕**静态可移植核心（Core Language）**构建：在编译期证明名义类型、集合关系、Trait 能力与宿主效应，同时保持面向 Native、JavaScript（ESM）与 WASI 的一致语义。

## 1. 核心规范与语法底座

- [Core Language 规范（静态核心）](core-language.md) — 跨 Native / JS / WASI 通用的核心子集与边界定义
- [Cirru 语法要点](cirru-syntax.md) — 2 空格缩进、`$` / `,` / `|` 规则与 AST 结构
- [命名空间与导入](features/imports.md) — `ns :require`、`:as`、`:refer` 与 npm ESM 导入
- [编译期宏系统](features/macros.md) · [宏签名契约](MacroSignature.md) — `defmacro`、`quasiquote` 与 `Macro` 类型契约
- [API 命名角色](features/api-roles.md) — 类型名、构造器、接收者方法与底层原语的职责划分

## 2. 类型系统与能力多态

- [类型使用指南](type-guidance.md) — 精简类型表达式、双向推导、`Tuple`、`deftype`、`:cases`、`JsonValue`/`EdnValue` 与 `Any`
- [结构体（Structs）](features/structs.md) — `defstruct`、字段默认值、`Option` 自动包装、`let{}` 解构与编译期索引优化
- [枚举与模式匹配（Enums）](features/enums.md) · [匿名枚举](features/anonymous-enums.md) — `defenum`、`Option`/`Result` 与穷尽 `match`
- [闭合无标签联合（Unions）](features/unions.md) — `defunion` 声明与类型分支收窄
- [Traits 与对象安全多态](features/traits.md) · [多态与函数组合](features/polymorphism.md) — `deftrait`、`(:impls ...)` + `defimpl`、`:where` 与 `(Dyn Trait)`
- [能力效应边界](features/effects.md) — `:features`（`:state` / `:io` / `:js-ffi` / `:pass`）与入口 `:feature-policy`
- [错误处理](features/error-handling.md) · [业务数据类型边界](features/typed-application-boundaries.md) · [静态可移植核心](features/static-portable-core.md) · [静态分析指南](features/static-analysis.md)

## 3. 持久化数据结构

- [数据类型总览](data.md) · [持久化底层实现](data/persistent-data.md)
- [List 列表](features/list.md) — 持久化向量、`FingerVec`、切片、折叠与 `zip-with`
- [HashMap 映射](features/hashmap.md) — 持久化键值映射、`filter-map-kv`、`map-list-kv` 与嵌套路径访问
- [Set 集合](features/sets.md) — 去重集合、并交差运算与 `destruct-set`
- [数值规格](data/number.md) · [字符串与 Tag](data/string.md) · [Cirru EDN 与受检编解码](data/edn.md)

## 4. JS 与 WASI 双端及 FFI 体系

- [JS 与 WASI 双端能力指南](targets-js-wasi.md) — 浏览器页面与 WASI 微型服务的能力对照与同构契约
- [JavaScript 互操作（JS FFI）](features/js-interop.md) — `defexternal`、`js-cast`、`JsNullish`、`JsString`、`js-await` 与 `:ffi :js`
- [WASM Component 边界](installation/wasm-component-boundary.md) · [WASI HTTP 客户端与服务端](installation/wasi-http.md) · [WASI Realtime 状态组件](installation/wasi-realtime.md) · [WASM 支持矩阵](installation/wasm-support.md)
- [Rust C-ABI 绑定](installation/ffi-bindings.md) · [FFI Interface IR](installation/ffi-interface-ir.md) · [宿主能力边界](installation/host-capability-boundary.md)
- [定义级测试规范](features/testing.md) · [常用编程模式](features/common-patterns.md)

## 综合特性代码示例

```cirru
let
    Item $ defstruct Item (:sku String) (:price Number)
      :tags (Set Tag) (#{})
    catalog $ []
      Item :sku |kb-01 :price 120 :tags $ #{} :hw :featured
      Item :sku |ms-02 :price 45 :tags $ #{} :hw
      Item :sku |book-03 :price 30 :tags $ #{} :book :featured
    featured-total $ -> catalog
      .filter $ fn (it)
        (:tags it) .includes? :featured
      .fold 0 $ fn (sum it)
        &+ sum $ :price it
  assert= 150 featured-total
```
