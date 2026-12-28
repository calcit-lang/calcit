---
title: "List"
summary: "Calcit List 持久化向量的构造、受检读取、函数式转换、聚合与 Tuple 协同"
scope: "core"
kind: "reference"
category: "features"
aliases:
  - "vector"
  - "range"
  - "append"
  - "nth"
  - "列表"
entry_for:
  - "calcit.core/nth"
  - "calcit.core/first"
  - "calcit.core/rest"
  - "calcit.core/append"
  - "calcit.core/assoc"
code_refs:
  - "calcit.core/nth"
  - "calcit.core/first"
  - "calcit.core/rest"
  - "calcit.core/append"
  - "calcit.core/assoc"
id: core/features/list
parent: core/features
related:
  - core/features/hashmap
  - core/data/persistent-data
requires:
  - core/features
leads_to:
  - core/run/query
---

# List（持久化列表）

`List<T>` 是零索引不可变持久化序列（Rust 端基于 [`finger-vec`](https://github.com/calcit-lang/finger-vec.rs)，JS 端结合 `@calcit/finger-vec` 与追加快路径）。所有操作均返回新列表。

## 快速速查 (Quick Recipes)

- **构造**：`[] 1 2 3`、`range 5`、`range 2 7`
- **受检读取**：`xs .get 0`、`xs .first`、`xs .last`（均返回 `Option<T>`）、`xs .len`
- **判定**：`xs .contains-index? i`（检查下标越界）、`xs .includes? val`（检查成员存在）
- **更新拼接**：`xs .append v`、`prepend xs v`、`assoc xs i v`、`dissoc xs i`、`xs .concat ys`
- **转换聚合**：`.map`、`.filter`、`.find-map`、`.try-map`、`.partition`、`.chunks`、`.windows`、`.split-at`、`.zip`、`.unzip`、`.enumerate`、`.frequencies`、`.distinct`、`.dedup`、`.min-by`、`.max-by`、`.take-while`、`.drop-while`、`.fold`、`.try-fold`、`fold-while`、`zip-with`、`group-by`、`&list:sort-by`

## 1. 构造、受检读取与成员判定

`.get`、`.first`、`.last` 返回 `Option<T>`，不会在越界时静默返回 `nil`。区分索引检查 `.contains-index?` 与元素值检查 `.includes?`：

```cirru
let
    xs $ [] :alpha :beta :gamma
    seq5 $ range 2 7
  assert= 3 $ xs .len
  assert= (Some :beta) (xs .get 1)
  assert= None $ xs .get 9
  assert= (Some :alpha) (xs .first)
  assert= (Some :gamma) (xs .last)
  assert= true $ xs .contains-index? 2
  assert= false $ xs .contains-index? 5
  assert= true $ xs .includes? :beta
  assert= ([] 2 3 4 5 6) seq5
```

## 2. 追加、拼接、切片与替换

单元素追加用 `.append`（旧 `.add` 已移除），两列表拼接用 `.concat`；`slice` 终点为 `Option<Number>`（`None` 表示截取到末尾）：

```cirru
let
    base $ [] 10 20 30
    grown $ -> base (.append 40)
      .concat $ [] 50 60
    updated $ assoc base 1 99
    removed $ dissoc base 1
  assert= ([] 10 20 30 40 50 60) grown
  assert= ([] 10 99 30) updated
  assert= ([] 10 30) removed
  assert= ([] 20 30 40)
    slice grown 1 $ Some 4
  assert= ([] 10 20) (take base 2)
  assert= ([] 30) (drop base 2)
  assert= ([] 30 20 10) (reverse base)
```

## 3. 映射、过滤、查找与展开

编译器会从 `List<T>` 自动推导内联回调参数类型 `T`：

```cirru
let
    nums $ [] 1 2 3 4 5
    evens-sq $ -> nums
      .filter $ fn (x)
        = 0 $ &number:rem x 2
      .map $ fn (x) (&* x x)
    indexed $ map-indexed ([] :a :b)
      fn (i item) ([] i item)
    flat $ &list:flatten $ [] ([] 1 2) ([] 3)
  assert= ([] 4 16) evens-sq
  assert= (Some 4)
    find nums $ fn (x) (> x 3)
  assert= (Some 2) (index-of nums 3)
  assert=
    [] ([] 0 :a) ([] 1 :b)
    , indexed
  assert= ([] 1 2 3) flat
```

## 4. 折叠、提前终止（`fold-while`）、分组与排序

```cirru
let
    xs $ [] 3 1 4 2 5
    total $ xs .fold 0 &+
    capped $ fold-while xs 0 $ fn (acc x)
      let
          next $ &+ acc x
        if (> next 6) (ControlFlow :break acc) (ControlFlow :continue next)
    grouped $ group-by xs $ fn (x)
      if (>= x 3) :high :low
    desc $ &list:sort-by xs $ fn (x) (&- 0 x)
  assert= 15 total
  assert= 4 capped
  assert= ([] 3 4 5)
    .unwrap-or (grouped .get :high) ([])
  assert= ([] 5 4 3 2 1) desc
```

## 5. `zip-with`、组合辅助方法与集合互转

`List` 提供 `.chunks`、`.windows`、`.split-at`、`.zip`、`.unzip`、`.enumerate`、`.find-map`、`.partition`、`.frequencies`、`.distinct`、`.dedup`、`.min-by`、`.max-by`、`.take-while`、`.drop-while` 等组合方法；`zip-with` 按位置组合两个列表（对同长度同构 `Tuple` 保留定长元组类型）：

```cirru
let
    v1 $ assert-type ([] 1 2 3) (Tuple Number Number Number)
    v2 $ assert-type ([] 10 20 30) (Tuple Number Number Number)
    sum-vec $ zip-with v1 v2 &+
    dedup $ &list:to-set $ [] :x :y :x :z
    paired $ .zip ([] 1 2) ([] :a :b)
  assert= ([] 11 22 33) sum-vec
  assert= |a,b,c $ join-string ([] |a |b |c) |,
  assert= (#{} :x :y :z) dedup
  assert= ([] ([] 1 2) ([] 3 4) ([] 5)) (.chunks ([] 1 2 3 4 5) 2)
  assert= ([] ([] 1 2) ([] :a :b)) (.unzip paired)
  assert= ([] ([] 0 :a) ([] 1 :b)) (.enumerate ([] :a :b))
  assert= (Some 20)
    .find-map ([] 1 2 3) $ fn (x)
      if (> x 1) (Some (&* x 10)) None
  assert= ([] ([] 2 4) ([] 1 3))
    .partition ([] 1 2 3 4) $ fn (x) (= 0 (&number:rem x 2))
  assert= ({} (:a 2) (:b 1)) (.frequencies ([] :a :b :a))
  assert= ([] :a :b :c) (.distinct ([] :a :b :a :c))
  assert= ([] 1 2)
    .take-while ([] 1 2 3 1) $ fn (x) (< x 3)
  assert= ([] 3 1)
    .drop-while ([] 1 2 3 1) $ fn (x) (< x 3)
  assert= (Some |a)
    .min-by ([] |ccc |a |bb) $ fn (s) (&str:count s)
  assert= (Some |ccc)
    .max-by ([] |a |ccc |bb) $ fn (s) (&str:count s)
  assert= ([] ([] 1 2) ([] 3 4)) (.split-at ([] 1 2 3 4) 2)
  assert= ([] ([] 1 2) ([] 2 3) ([] 3 4)) (.windows ([] 1 2 3 4) 2)
  assert= ([] 1 2 1 3) (.dedup $ [] 1 1 2 2 1 3 3)
```

## 复杂度与限制

- 随机读取 `.get` / `nth` 为 $O(\log n)$，首尾 `.append` / `prepend` 均摊 $O(1)$，`.concat` 为 $O(m)$。
- 空列表作为函数同行参数时须写 `([])`，裸 `[]` 表示构造函数本身。
