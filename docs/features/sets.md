---
title: "Sets"
summary: "Calcit Set 持久化无序唯一集合的构造、集合代数运算、过滤与模式解构"
scope: "core"
kind: "reference"
category: "features"
aliases:
  - "hashset"
  - "set operations"
  - "unique values"
  - "集合"
id: core/features/sets
parent: core/features
---

# Sets（持久化唯一集合）

`Set<T>` 是无序唯一元素的不可变持久化集合（Rust 端基于 `rpds::HashTrieSet`，JS 端基于 `TernaryTreeMap`）。

## 快速速查 (Quick Recipes)

- **构造**：`#{} :a :b :c`、空集 `(#{})`、`&list:to-set xs`
- **增删与查询**：`s .include v`、`s .exclude v`、`s .includes? v`、`s .len`、`s .empty?`
- **集合代数与关系判定**：`union s1 s2`（并集）、`intersection s1 s2`（交集）、`difference s1 s2`（差集）、`s1 .symmetric-difference s2`（对称差）、`s1 .subset? s2`、`s1 .superset? s2`、`s1 .disjoint? s2`
- **转换与解构**：`&set:filter s pred`、`&set:to-list s`、`destruct-set s`

## 1. 构造、增删与成员测试

```cirru
let
    roles $ #{} :reader :writer
    with-admin $ roles .include :admin
    readonly $ roles .exclude :writer
  assert= 3 $ with-admin .len
  assert= true $ with-admin .includes? :admin
  assert= false $ readonly .includes? :writer
  assert= true $
    #{}
    , .empty?
```

## 2. 并集、交集、差集、关系判定与过滤

```cirru
let
    left $ #{} :a :b :c
    right $ #{} :b :c :d
    nums $ #{} 1 2 3 4 5
    big-nums $ &set:filter nums $ fn (x) (> x 3)
  assert= (#{} :a :b :c :d) (union left right)
  assert= (#{} :b :c) (intersection left right)
  assert= (#{} :a) (difference left right)
  assert= (#{} :a :d) (.symmetric-difference left right)
  assert= true $ .subset? (#{} :b :c) left
  assert= true $ .superset? left (#{} :b :c)
  assert= true $ .disjoint? (#{} :a) (#{} :d)
  assert= (#{} 4 5) big-nums
```

## 3. 模式解构（`destruct-set`）与列表去重

`destruct-set` 返回名义枚举 `SetDestruct<T>`（`:some item rest-set` 或 `:none`），保留元素静态类型：

```cirru
let
    raw $ [] :wasm :js :wasm :native :js
    uniq $ &list:to-set raw
    sorted-list $ sort $ &set:to-list uniq
    rest-count $ match (destruct-set uniq)
      (:some _item rest-set) (rest-set .len)
      (:none) 0
  assert= 3 $ uniq .len
  assert= ([] :js :native :wasm) sorted-list
  assert= 2 rest-count
```

## 限制

- `Set` 不承诺元素枚举顺序；需要稳定顺序时转为 `List` 后显式调用 `sort`。
