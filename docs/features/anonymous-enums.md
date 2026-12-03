---
title: "Anonymous Enums"
summary: "轻量级匿名带标签枚举（::）的构造、受检匹配、自动名义改写与旧 tuple API 迁移对照"
scope: "core"
kind: "reference"
category: "features"
aliases:
  - "anonymous enum"
  - "legacy tuple migration"
id: core/features/anonymous-enums
parent: core/features
---

# Anonymous Enums（匿名枚举与轻量标签值）

匿名枚举用于局部短生命周期的带标签数据（无需预先声明 `defenum`），统一使用 `::` 构造、使用原生 `match` 解构。跨模块协议与核心领域模型请优先声明具名 [Enums](enums.md) 以获得编译期变体与载荷穷尽检查。

## 1. 构造、原生 `match` 与边界检查访问

索引 `0` 为变体 `Tag`，索引 `1..` 为载荷（旧 `%:: _` 写法已升级为阻断错误 `E_LEGACY_DYNAMIC_STYLE`）：

```cirru
let
    ev $ :: :resize 1280 720
    area $ match ev
      (:resize w h) (&* w h)
      _ 0
  assert= :resize $ &enum:nth ev 0
  assert= 1280 $ &enum:nth ev 1
  assert= 3 $ &enum:count ev
  assert= 921600 area
```

## 2. 函数参数位置的自动名义化

当目标函数参数静态声明为具名 `defenum`（或唯一含该变体的 `defunion`）时，调用处的 `:: :variant ...` 会在编译期自动改写并按目标 `defenum` 校验载荷类型与数量：

```cirru
let
    Shape $ defenum Shape (:circle Number) (:rect Number Number)
    calc-area $ fn (s)
      hint-fn $ Fn Shape $ -> Number
      match s
        (:circle r)
          &* 3.14 $ &* r r
        (:rect w h) (&* w h)
  assert= 50 $ calc-area $ :: :rect 5 10
```

## 3. 历史 Tuple 命名迁移对照

早期版本将枚举底层称为 `tuple`，现已与定长异构元组 `Tuple T1 T2` 彻底区分：

| 已移除旧名称 | 现行标准 API |
| --- | --- |
| `tuple?` / `tuple-enum` | `enum?`、`enum-def?`、`enum-definition` |
| `&tuple:nth` / `&tuple:count` / `&tuple:assoc` | `&enum:nth`、`&enum:count`、`&enum:assoc` |
| `tag-match` | 原生 `match` |
