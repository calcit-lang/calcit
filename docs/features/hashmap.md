---
title: "HashMap"
summary: "Calcit Map 持久化键值字典的读取、深层路径访问、类型保留转换与聚合模式"
scope: "core"
kind: "reference"
category: "features"
aliases:
  - "hash map"
  - "map"
  - "key value"
  - "字典"
id: core/features/hashmap
parent: core/features
---

# HashMap（持久化键值映射）

`Map<K, V>` 是不可变持久化哈希映射（Rust 端基于 `rpds::HashTrieMap`，JS 端基于 `TernaryTreeMap`）。键与值的类型关系在编译期完整保留。

## 快速速查 (Quick Recipes)

- **构造**：`{} (:a 1) (:b 2)`、`pairs-map pairs`
- **读取与判定**：`m .get k`（返回 `Option<V>`）、`get-in m path`（返回 `Result<Dynamic, PathError>`）、`m .contains-key? k`、`m .contains-value? v`
- **不可变更新**：`assoc m k v`、`dissoc m k`、`merge m1 m2`、`assoc-in`、`update-in`
- **保类型转换**：`filter-map-kv`（返回新 `Map`）、`map-list-kv`（返回 `List<U>`）、`keys`、`distinct-values`、`to-pairs`

## 1. 构造、单键读取与默认值终点

`.get` 返回 `Option<V>`；需要默认值时接 `.unwrap-or`，需要区分缺失时用 `match` 或 `if-let`：

```cirru
let
    cfg $ {} (:host |127.0.0.1) (:port 8080)
    cfg2 $ merge cfg $ {} (:port 9000) (:tls 1)
    cfg3 $ dissoc cfg2 :tls
  assert= (Some 8080) (cfg .get :port)
  assert= None $ cfg .get :missing
  assert= 3000 $ .unwrap-or (cfg .get :timeout) 3000
  assert= true $ cfg .contains-key? :host
  assert= true $ cfg .contains-value? 8080
  assert= 9000 $ .unwrap-or (cfg3 .get :port) 0
  assert= false $ cfg3 .contains-key? :tls
```

## 2. 嵌套路径访问（`get-in` / `assoc-in` / `update-in`）

`get-in` 返回 `Result<Dynamic, PathError>`，用 `:missing` 区分键不存在、用 `:shape` 区分中间节点非容器；完整类型嵌套 `Map` 的非空字面量路径在编译期直接降级为单次求值访问链：

```cirru
let
    state $ {} $ :server
      {} (:port 8080) (:workers 4)
    next-state $ update-in state ([] :server :workers)
      fn (opt)
        &+ (.unwrap-or opt 0) 2
    bad-lookup $ match
      get-in state $ [] :server :port :invalid
      (:ok _) :unexpected
      (:err err)
        match err
          (:missing) :missing
          (:shape _) :bad-shape
  assert= (Result :ok 8080)
    get-in state $ [] :server :port
  assert= (Result :ok 6)
    get-in next-state $ [] :server :workers
  assert= :bad-shape bad-lookup
```

## 3. 保类型键值转换（`filter-map-kv` 与 `map-list-kv`）

- 结果仍为 `Map<K2, V2>` 时使用 `filter-map-kv`（回调返回 `MapEntryDecision :keep k2 v2` 或 `MapEntryDecision :drop`，旧 `map-kv` 已移除）。
- 结果收集为 `List<U>` 时使用 `map-list-kv`（迭代顺序不作语义承诺，展示时请 `sort`）。

```cirru
let
    scores $ {} (:alice 92) (:bob 58) (:carol 85)
    passed $ filter-map-kv scores $ fn (name score)
      if (>= score 60)
        MapEntryDecision :keep name $ &+ score 5
        MapEntryDecision :drop
    lines $ sort $ map-list-kv passed
      fn (name score)
        str (to-string name) |= score
  assert=
    {} (:alice 97) (:carol 90)
    , passed
  assert= ([] |alice=97 |carol=90) lines
```

## 4. 键值对互转与词频统计

`pairs-map` 将 `List<Tuple<K, V>>` 直接构造为 `Map<K, V>`（重复键保留最后一项）：

```cirru
let
    pairs $ []
      assert-type ([] :a 1) (Tuple Tag Number)
      assert-type ([] :b 2) (Tuple Tag Number)
      assert-type ([] :a 9) (Tuple Tag Number)
    built $ pairs-map pairs
    words $ [] :go :rust :go :calcit :go
    freq $ foldl words ({})
      fn (acc w)
        assoc acc w $ inc $ .unwrap-or (acc .get w) 0
  assert=
    {} (:a 9) (:b 2)
    , built
  assert= (#{} :a :b) (keys built)
  assert= (#{} 9 2) (distinct-values built)
  assert=
    {} (:go 3) (:rust 1) (:calcit 1)
    , freq
```

## 限制

- `Map` 适合动态键集合（如实体 ID 索引表）；固定字段业务记录请使用 `defstruct` 而非裸 `Map`。
- `Map` 遍历顺序不作为稳定顺序契约；需要确定顺序输出时请调用 `sort`。
