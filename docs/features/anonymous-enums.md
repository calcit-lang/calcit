---
title: "Anonymous Enums（已在 0.63.0 退役）"
summary: "0.63.0 已移除开放匿名枚举类型注解（AnyEnum / 裸 Enum / :enum / :tuple），本文提供向 defenum / defunion / Option / Result 的迁移指南"
scope: "core"
kind: "reference"
category: "features"
aliases:
  - "anonymous enum"
  - "legacy tuple migration"
id: core/features/anonymous-enums
parent: core/features
---

# Anonymous Enums（已在 0.63.0 退役）

> [!WARNING]
> Calcit `0.63.0` 已正式移除开放匿名枚举类型注解（`AnyEnum`、裸 `Enum`、`:enum`、`:tuple` 及 `:where (T AnyEnum)` 族约束），在类型解析与 schema 校验阶段直接报错 `E_REMOVED_ANONYMOUS_ENUM`。请统一迁移到顶层具名 [`defenum`](enums.md)、[`defunion`](unions.md)、`Option<T>` 或 `Result<T, E>`。

## 1. 迁移到具名 `defenum` / `defunion` / `Option` / `Result`

不再使用无声明的匿名枚举或宽泛的 `AnyEnum` / `Enum` 注解，而是为领域事件与返回协议声明顶层具名类型：

```cirru
defenum ResizeEvent (:resize Number Number) (:reset)

let
    ev $ ResizeEvent :resize 1280 720
    area $ match ev
      (:resize w h) (&* w h)
      (:reset) 0
  assert= :resize $ &enum:nth ev 0
  assert= 1280 $ &enum:nth ev 1
  assert= 3 $ &enum:count ev
  assert= 921600 area
```

常见场景迁移对照：

| 0.62.x 及更早写法 | 0.63.0 推荐写法 |
| --- | --- |
| `hint-fn $ Fn AnyEnum (-> String)` / 裸 `Enum` | 声明顶层 `defenum` 或 `defunion`，按具名类型标注与 `match` |
| `:where (T AnyEnum)` | 使用具体 trait 约束，例如 `:where (T Debug)`、`(T Eq)`、`(T Countable)` |
| 临时表示“有值/无值”或“成功/失败”的 `:: :some x` / `:: :err msg` | 直接使用标准库 `Option<T>`（`Some x` / `None`）或 `Result<T, E>`（`Result :ok x` / `Result :err e`） |
| 确需跨任意枚举做底层反射的内部边界 | 在函数签名声明 `(:open :reflect)` 并配合 `Dynamic` |

## 2. 0.64.0 变更：用户代码禁止裸 `::` 构造

自 `0.64.0` 起，用户命名空间中所有裸 `::` 构造（包括传给具名 `defenum` 参数的位置）统一在预处理阶段报 `E_LEGACY_DYNAMIC_STYLE` 错误，请直接使用具名枚举的直接构造器：

```cirru
defenum Shape (:circle Number) (:rect Number Number)

let
    calc-area $ fn (s)
      hint-fn $ Fn Shape $ -> Number
      match s
        (:circle r)
          &* 3.14 $ &* r r
        (:rect w h) (&* w h)
  assert= 50 $ calc-area $ Shape :rect 5 10
```

## 3. 历史 Tuple 命名迁移对照

早期版本将枚举底层称为 `tuple`，现已与定长异构元组 `Tuple T1 T2` 彻底区分：

| 已移除旧名称 | 现行标准 API |
| --- | --- |
| `tuple?` / `tuple-enum` | `enum?`、`enum-def?`、`enum-definition` |
| `&tuple:nth` / `&tuple:count` / `&tuple:assoc` | `&enum:nth`、`&enum:count`、`&enum:assoc` |
| `tag-match` | 原生 `match` |
| `AnyEnum` / 裸 `Enum` / `:enum` / `:tuple` | 具名 `defenum` / `defunion` / `Option` / `Result` 或具体 trait `:where` 约束 |

## 限制

- 用户代码中的裸 `::`、动态 `%{}` 与 `?{}` 统一报 `E_LEGACY_DYNAMIC_STYLE`，非顶层局部 `defenum` 报 `E_LOCAL_NOMINAL_FORBIDDEN`。
- 低层 `::` 仅保留给内置 `calcit.core` / `calcit.internal` 实现，不对用户代码开放。
