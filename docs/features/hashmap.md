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

- **构造**：`{} (:a 1) (:b 2)`、`foldl pairs ({}) $ fn (acc pair) ...`
- **读取与判定**：`m .get k`（返回 `Option<V>`）、`m .get-or k default`、`m .contains-key? k`、`m .contains-value? v`
- **不可变更新**：`assoc m k v`、`dissoc m k`、`merge m1 m2`、`m1 .merge-with m2 f`、`update m k f`
- **保类型转换**：`.map-values`、`.filter-values`、`.map-keys`、`.filter-keys`、`.pick`、`.omit`、`.invert`、`filter-map-kv`（返回新 `Map`）、`map-list-kv`（返回 `List<U>`）、`keys`、`distinct-values`、`to-pairs`

## 1. 构造、单键读取与默认值终点

`.get` 返回 `Option<V>`；需要默认值时可用 `.get-or` 或接 `.unwrap-or`，需要区分缺失时用 `match` 或 `if-let`：

```cirru
let
    cfg $ {} (:host |127.0.0.1) (:port 8080)
    cfg2 $ merge cfg $ {} (:port 9000) (:tls 1)
    cfg3 $ dissoc cfg2 :tls
  assert= (Some 8080) (cfg .get :port)
  assert= None $ cfg .get :missing
  assert= 3000 $ .unwrap-or (cfg .get :timeout) 3000
  assert= 3000 $ cfg .get-or :timeout 3000
  assert= 8080 $ cfg .get-or :port 3000
  assert= true $ cfg .contains-key? :host
  assert= true $ cfg .contains-value? 8080
  assert= 9000 $ .unwrap-or (cfg3 .get :port) 0
  assert= false $ cfg3 .contains-key? :tls
```

## 2. 嵌套 Map 读取与不可变更新

嵌套 `Map<K, V>` 推荐使用显式 `.get` / `match` 链与 `.assoc` 组合（固定字段结构优先定义名义 `defstruct` 并使用 `(:field value)` 与 `.with`）：

```cirru
let
    state $ {} $ :server
      {} (:port 8080) (:workers 4)
    port $ match (state .get :server)
      (:some server) (server .get :port)
      (:none) None
    next-state $ match (state .get :server)
      (:some server)
        assoc state :server $ assoc server :workers
          &+ (.unwrap-or (server .get :workers) 0) 2
      (:none) state
    next-workers $ match (next-state .get :server)
      (:some server) (server .get :workers)
      (:none) None
  assert= (Some 8080) port
  assert= (Some 6) next-workers
```

## 3. 保类型键值转换与子集投影

- 常见单维转换与合并可直接使用 `Map` 方法：`.map-values`、`.filter-values`、`.map-keys`、`.filter-keys`、`.merge-with`、`.pick`、`.omit`、`.invert`。
- 同时改写键与值并过滤时使用 `filter-map-kv`（回调返回 `MapEntryDecision :keep k2 v2` 或 `MapEntryDecision :drop`，旧 `map-kv` 已移除）。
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
    boosted $ .map-values scores $ fn (v) (&+ v 1)
    high $ .filter-values scores $ fn (v) (>= v 85)
    no-bob $ .filter-keys scores $ fn (k) (not= k :bob)
    str-keys $ .map-keys ({} (:a 1)) to-string
    merged $ .merge-with ({} (:a 1) (:b 2)) ({} (:b 3) (:c 4)) &+
  assert=
    {} (:alice 97) (:carol 90)
    , passed
  assert= ([] |alice=97 |carol=90) lines
  assert= ({} (:alice 93) (:bob 59) (:carol 86)) boosted
  assert= ({} (:alice 92) (:carol 85)) high
  assert= ({} (:alice 92) (:carol 85)) no-bob
  assert= ({} (|a 1)) str-keys
  assert= ({} (:a 1) (:b 5) (:c 4)) merged
  assert= ({} (:alice 92) (:carol 85)) (.pick scores $ [] :alice :carol :missing)
  assert= ({} (:alice 92) (:carol 85)) (.omit scores $ [] :bob)
  assert= ({} (1 :a) (2 :b)) (.invert $ {} (:a 1) (:b 2))
```

## 4. 键值对构造与词频统计

从 `List<Tuple<K, V>>` 构造 `Map<K, V>` 可直接使用带类型的 `foldl` + `assoc`（重复键保留最后一项）：

```cirru
let
    pairs $ []
      assert-type ([] :a 1) (Tuple Tag Number)
      assert-type ([] :b 2) (Tuple Tag Number)
      assert-type ([] :a 9) (Tuple Tag Number)
    built $ foldl pairs ({})
      fn (acc pair)
        assoc acc (nth pair 0) (nth pair 1)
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
