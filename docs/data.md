---
title: "Data Types"
summary: "Calcit 数据类型与数据结构全景：标量、持久化集合、名义 Struct/Enum、封闭 JsonValue/EdnValue 与受控状态容器"
scope: "core"
kind: "hub"
category: "data"
aliases:
  - "data types"
  - "persistent data"
  - "immutable data"
  - "数据结构"
id: core/data
leads_to:
  - core/features/list
  - core/features/hashmap
  - core/features/structs
  - core/features/enums
---

# 数据类型与数据结构

Calcit 默认所有业务数据均为**不可变持久化值**，仅通过显式 `Ref` 承载可变应用状态。

## 1. 基础标量与二进制数据

```cirru
let
    flag true
    count-num 42
    port $ match (number->uint16 8080)
      (:ok p) p
      (:err msg) (raise msg)
    tag-key :ready
    sym-id 'app.main/run
    text "|你好 Calcit"
    bytes $ &buffer 0xe4 0xbd 0xa0 0xe5 0xa5 0xbd
  assert= true flag
  assert= 42 count-num
  assert= 8080 port
  assert= :ready tag-key
  assert= 'app.main/run sym-id
  assert= 9 $ text .len
  assert= 13 $ &str:utf8-byte-count text
  assert= (Result :ok "|你好") (bytes .to-utf8)
```

| 类型 | 字面量 / 构造方式 | 关键特性与跨端表示 |
| --- | --- | --- |
| `Bool` | `true`、`false` | 唯一合法条件类型；Canonical ABI 对应严格 `0`/`1` |
| `Number` 及宽度细化 | `42`、`3.14`、`number->int32` 等 | 运行时 `f64`，`Int8`..`UInt64`/`Float32` 携带受检范围证明 |
| `String` | `\|hello`、`"\|with spaces"` | `.len` 计 Unicode 标量数，`&str:utf8-byte-count` 计 UTF-8 字节数 |
| `Tag` / `Symbol` | `:status`、`'name` | `Tag` 常作字段名与分支标记；`Symbol` 表达代码标识符 |
| `Buffer` | `&buffer 0x01 0x02` | 不可变字节序列，`.to-utf8` 返回受检 `Result String String` |
| `Unit` / `Nil` | `&unit`、`nil` | 无返回值用 `Unit`（`&unit`）；缺失业务值用 `Option<T>` 而非 `nil` |

## 2. 持久化不可变集合与定长元组

- **Rust 运行时**：`List` 基于 [`finger-vec`](https://github.com/calcit-lang/finger-vec.rs)，`Map` / `Set` 基于 [`rpds`](https://github.com/orium/rpds) 哈希前缀树。
- **JS 运行时**：`List` 基于 `@calcit/finger-vec`，`Map` / `Set` 基于 [`ternary-tree`](https://github.com/calcit-lang/ternary-tree.ts)。

```cirru
let
    xs $
      [] 10 20
      , .append 30
    kv $
      {} (:a 1) (:b 2)
      , .assoc :c 3
    uniq $
      #{} :x :y
      , .include :z
    pt $ assert-type ([] |origin 0 0) (Tuple String Number Number)
  assert= (Some 20) (xs .get 1)
  assert= (Some 3) (kv .get :c)
  assert= true $ uniq .includes? :z
  let[] (label x y) pt (assert= |origin label)
    assert= 0 $ &+ x y
```

## 3. 名义复合类型与封闭外部值

跨模块与跨端协议优先使用名义类型，避免裸 `Map` 或 `Dynamic`：

```cirru
defstruct Span (:start Number) (:end Number)
defenum Outcome (:hit Span) (:miss)

let
    hit $ Outcome :hit $ Span :start 2 :end 8
    width $ match hit
      (:hit s)
        &- (:end s) (:start s)
      (:miss) 0
    json-doc $
      json:parse "|{\"code\":200}"
      , .unwrap-or $ JsonValue :null
    edn-doc $
      edn:parse "|[] :ok 1"
      , .unwrap-or $ EdnValue :nil
  assert= 6 width
  assert= "|{\"code\":200}" $ .to-json json-doc
  assert= "|[] :ok 1" $ .to-edn edn-doc
```

## 4. 显式可变与存在容器

| 容器 | 构造与读取 | 适用场景与边界 |
| --- | --- | --- |
| `Ref<T>` | `ref init` / `defref *s init`、`deref`、`swap!`、`reset!` | 受控可变状态（顶层 `defref` 热重载保留状态），修改须声明 `:state`；Native/Browser JS 允许具体 `Ref<T>` 持有闭包/`Any`/`(Dyn Trait)`，Perceus WASM/WASI 与 `--static-core` 强制要求无环 `RefSafe` |
| `(Dyn Trait)` | `dyn:box value Trait` | 对象安全的异构接口集合（WASM 编译为 16 字节 fat pointer + `BrTable`） |
| `Any` | `any:box value`、`any:downcast box Type` | 封闭单态值的类型擦除盒子（按精确 `TypeId` 安全还原为 `Option<T>`） |
| `JsObject` / `AnyRef` | 宿主返回句柄 | 不透明外部对象引用，不可直接序列化传输 |

## 章节深入

- 集合详解：[List](features/list.md) · [HashMap](features/hashmap.md) · [Sets](features/sets.md) · [持久化数据结构](data/persistent-data.md)
- 标量与序列化：[Number 规格](data/number.md) · [String 与 Tag](data/string.md) · [Cirru EDN 与受检编解码](data/edn.md)
- 名义类型：[Structs](features/structs.md) · [Enums](features/enums.md) · [Unions](features/unions.md) · [类型使用指南](type-guidance.md)
