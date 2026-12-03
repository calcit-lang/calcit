---
title: "Overview"
summary: "Calcit 六大设计支柱与最小代码示例：不可变数据、名义类型、Trait 能力、Cirru 语法树与双端编译"
scope: "core"
kind: "guide"
category: "intro"
aliases:
  - "overview"
  - "immutable data"
  - "pattern matching"
  - "设计概览"
---

# 语言设计概览

Calcit 围绕「单一静态核心 + 显式宿主边界」组织语言能力，所有核心语义通过可执行代码直接表达。

## 1. 默认不可变与持久化集合

`List`、`Map`、`Set` 全部采用持久化结构共享，更新返回新值，原值始终不变：

```cirru
let
    xs $ [] 1 2 3
    ys $ xs .append 4
    cfg $
      {} (:host |127.0.0.1) (:port 8080)
      , .assoc :port 9000
  assert= ([] 1 2 3) xs
  assert= ([] 1 2 3 4) ys
  assert= (Some 9000) (cfg .get :port)
```

## 2. 名义领域建模与穷尽匹配

使用 `defstruct`、`defenum`、`Option` 与 `Result` 精确建模业务状态，编译期拦截拼写错误与未处理分支：

```cirru
let
    LoadState $ defenum LoadState (:idle)
      :ready $ List String
      :failed String
    render-count $ fn (state)
      hint-fn $ Fn LoadState $ -> Number
      match state
        (:idle) 0
        (:ready items) (.len items)
        (:failed _msg) -1
  assert= 2 $ render-count $ LoadState :ready ([] |a |b)
```

## 3. 静态连贯 Trait 与方法分派

能力通过 `deftrait` 与 `(:impls ...)` + `defimpl` 静态绑定，泛型通过 `:where` 约束，异构集合使用 `(Dyn Trait)`：

```cirru
let
    sum-lengths $ fn (xs)
      hint-fn $ Fn (List T) (-> Number) (:generics T)
        :where $ T Len
      .fold xs 0 $ fn (acc item)
        &+ acc $ .len item
  assert= 5 $ sum-lengths $ [] |ab |cde
```

## 4. 代码即数据（Snapshot 结构化源码）

项目源码以结构化 Cirru EDN Snapshot 保存在 `calcit.cirru` 中，无需脆弱的正则替换即可通过 `calcit query` / `edit` / `tree` 精确读写语法树并支持编译期宏：

```cirru
defmacro unless (cond-expr body-expr)
  quasiquote $ if ~cond-expr &unit ~body-expr
```

## 5. 双端输出与显式宿主边界

- **浏览器 / Node（`calcit js`）**：输出 ES Modules，动态 Web API 隔离在 `:features :js-ffi` 与 `defexternal` / `js-cast` 适配器内。
- **WASI 微型服务 / CLI（`calcit wasi`）**：输出 WASI 0.3 / HTTP Component，通过 WIT 与宿主安全交互。
- 详见 [Core Language 规范](../core-language.md) 与 [JS 与 WASI 双端能力指南](../targets-js-wasi.md)。
