---
title: "Historical Influences and Migration Notes"
summary: "从 Clojure / ClojureScript 迁移到现代静态类型 Calcit 的核心语法与语义对照"
scope: "core"
kind: "guide"
category: "intro"
aliases:
  - "clojure migration"
  - "clojurescript migration"
  - "from clojure"
---

# Clojure 习惯与 Calcit 对照

早期 Calcit 借鉴了持久化不可变集合与宏思想，但现代 Calcit 以**名义静态类型、Trait 方法与显式宿主边界**为核心。请勿直接套用 Clojure 的参数顺序或 `nil` 真值惯例。

## 关键差异速查表

| 维度 | Clojure / ClojureScript 习惯 | 现代 Calcit 规范写法 |
| --- | --- | --- |
| **语法与字面量** | `"text"`、`[1 2]`、`{:a 1}` 定界符 | `\|text`（字符串）、`[] 1 2`、`{} (:a 1)` 构造符 |
| **集合参数顺序** | `(map f xs)`（函数在前） | `map xs f` 或 `xs .map f`（集合在前） |
| **条件真值** | `nil` / `false` 为假，其余皆真 | 仅接受 `Bool`（数字常报 `E_CONSTANT_TRUTHY_CONDITION`、`Option` 可报 `E_OPTION_NIL_CHECK` / `E_NOMINAL_ENUM_LEGACY_USE`、其余非布尔条件报 `E_NON_BOOL_CONDITION`） |
| **缺失值与异常** | 裸 `nil` 透传、`try`/`catch` | 名义 `Option<T>`（`Some`/`None`）与 `Result<T, E>` |
| **领域数据** | 开放 HashMap + `:keyword` 约定 | `defstruct` / `defenum` + 编译期字段/分支校验 |
| **多态扩展** | `defprotocol` / `reify` | `deftrait` + 顶层 `(:impls ...)` + `defimpl` / `(Dyn Trait)` |
| **JS 互操作** | `(.-prop x)` / `(.method x)` 混写 | 隔离在 `:js-ffi` 函数内，推荐 `defexternal` + `js-cast` |

## 代码对比示例

```cirru
let
    Account $ defstruct Account (:owner String) (:balance Number)
    accounts $ [] (Account :owner |Ada :balance 120) (Account :owner |Bob :balance 40)
    rich-owners $ -> accounts
      .filter $ fn (acc)
        >= (:balance acc) 100
      .map $ fn (acc) (:owner acc)
    first-owner $
      rich-owners .first
      , .unwrap-or |nobody
  assert= ([] |Ada) rich-owners
  assert= |Ada first-owner
```

不确定内置函数参数顺序或签名时，直接用 CLI 查询：

```bash
calcit query schema calcit.core/foldl
calcit query def calcit.core/filter-map-kv --only examples
calcit query type "List Number"
```
