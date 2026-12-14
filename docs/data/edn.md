---
title: "Cirru Extensible Data Notation"
summary: "Cirru EDN 数据表示、封闭 EdnValue/JsonValue 解析与编译期 DataShapeGraph 严格编解码"
scope: "core"
kind: "reference"
category: "data"
aliases:
  - "cirru edn"
  - "edn notation"
  - "data notation"
  - "编解码"
entry_for:
  - "calcit cirru parse-edn"
---

# Cirru EDN 与受检数据编解码

Cirru EDN 是 Calcit 原生的带身份数据交换格式。跨系统协议与持久化存储应优先使用**封闭外部值（`EdnValue` / `JsonValue`）**或**编译期形状编解码（`try-parse-cirru-edn-as` / `try-decode-map-as` / `encode-map-as`）**，在边界一步完成校验。

## 1. 编解码入口选型矩阵

| 场景 | 推荐 API | 返回类型 | 目标端支持 |
| --- | --- | --- | --- |
| **直接将 EDN 文本解析为闭合类型** | `try-parse-cirru-edn-as text T` | `Result T String` | Native / JS / WASI |
| **将运行时开放 Map 解码为名义类型** | `try-decode-map-as val T` | `Result T String` | Native / JS |
| **将名义类型编码为开放传输结构** | `encode-map-as val T` | `Dynamic`（WASI 支持闭合形状；含 `Symbol` 的闭合形状暂不支持，WASM 拒绝 `Union`、`Ref`、`Buffer` 与 `CirruQuote` 节点） | Native / JS / WASI |
| **解析未知结构的任意 JSON** | `json:parse text` | `Result JsonValue String` | Native / JS / WASI |
| **将任意 JSON 格式化为文本** | `.to-json v` | `String` | Native / JS / WASI |
| **解析未知结构的任意 EDN** | `edn:parse text` | `Result EdnValue String` | Native / JS / WASI |
| **将任意 EDN 格式化为文本** | `.to-edn v` | `String` | Native / JS / WASI |
| **解析 Cirru 代码树** | `text .parse-cirru` / `.parse-cirru-list` | `Result CirruQuote String` / `Result (List CirruNode) String` | Native / JS |

## 2. 封闭外部值：`EdnValue` 与 `JsonValue`

不需要 `Dynamic` 即可在三端（含 WASI）安全解析、模式匹配并序列化外部载荷：

```cirru
let
    j-doc $
      json:parse "|{\"status\":200,\"items\":[\"a\",\"b\"]}"
      , .unwrap-or $ JsonValue :null
    code-num $ match j-doc
      (:object fields)
        match (fields .get |status)
          (:some v)
            match v
              (:number n) n
              _ -1
          (:none) -1
      _ -1
    e-doc $
      edn:parse "|{} (:env :prod) (:workers 4)"
      , .unwrap-or $ EdnValue :nil
  assert= 200 code-num
  assert= true $
    .to-json j-doc
    , .includes? "|\"status\":200"
  assert= true $
    .to-edn e-doc
    , .includes? |:prod
```

## 3. 编译期严格类型编解码（`try-parse-cirru-edn-as` / `try-decode-map-as` / `encode-map-as`）

编译器按所在命名空间的顶层类型定义自动派生 `DataShapeGraph`，递归校验字段、枚举载荷与容器元素，不执行隐式强转，并在失败时返回精确路径（如 `$.items[1].price`）：

```cirru
let
    parsed-list $ try-parse-cirru-edn-as "|[] ([] :a 1) ([] :b 2)" $ List (Tuple Tag Number)
    raw-map $ {} $ :value |config/app.cirru
    decoded $ try-decode-map-as raw-map FsPath
    path-val $ FsPath :value |src/main.cirru
    wire-data $ encode-map-as path-val FsPath
    roundtrip $ try-decode-map-as wire-data FsPath
  assert= true $ parsed-list .ok?
  assert=
    Result :ok $ FsPath :value |config/app.cirru
    , decoded
  assert= (Result :ok path-val) roundtrip
```

受检文本解析把一个值解码为名义 Struct 时，该值须使用对应记录名的 `%{}` 写法，字段必须完整且不能多出或重复。如果目标是同时包含 Map 和 Struct 的联合类型，普通 Map 仍可由 Map 分支接收。`Option` 字段也要在文本中出现，名义值的序列化写法可由 `format-cirru-edn` 生成。 跨 Native 和 JS 交换的 Struct 应避开字段名 `__struct`，这是 JS 运行时的内部标记。

如果存档使用的是普通 Map，可通过 `edn:parse`（返回 `Result EdnValue String`）或 `json:parse`（返回 `Result JsonValue String`）先解析文本，再直接将结果传给 `try-decode-map-as` 校验为目标名义类型（旧的开放 `parse-cirru-edn` / `json-parse` 已在 `0.62.0` 移除）。此路径会把已提供的普通字段值解码为 `Some`，并把缺失的 `Option` 字段还原为 `None`。`Option` 位置（含带 `Option` 成员的联合类型）上的 `nil`（包括 `EdnValue :nil` 和 `JsonValue :null`）在 Native 和 JS 中都解码为 `None`；若内层类型本身接受 `nil`（如 `Option Nil`），则得到 `Some nil`。例如 `try-decode-map-as ({} (:label nil) (:count 3)) (Map Tag (Option Number))` 得到 `:label` 为 `None`、`:count` 为 `Some 3`。对于普通运行时 Map 含未声明键的情况，Native 返回错误，JS 会丢弃该键；需要拒绝未知字段的项目应在解码前检查键集合，原业务允许忽略额外字段时可先投影到声明字段。

在 Native 和 JS 中，也可将 `edn:parse` 或 `json:parse` 返回的封闭值直接传给 `try-decode-map-as`；目标类型会递归校验容器及元素，若目标就是对应的封闭枚举则保留名义值。闭合 wire Map 转 Struct 时两端都投影已声明字段并忽略额外字段，仍会拒绝缺失必填字段或类型不匹配；同一字段若同时有 Tag 和 String 键，优先使用 Tag 键。这与上面普通运行时 Map 的 Native 严格检查不同。WASM 的递归形状和 Union 解码仍有限制。

对自定义顶层 `defstruct`，`Option` 字段在 `encode-map-as` 时自动展开 `Some` 并省略 `None`，在 `try-decode-map-as` 时对称还原（对已经是名义 `Struct` 的静态值重复调用 `decode-map-as` 会报 `E_DECODE_MAP_AS_ALREADY_STRUCT`）：

```cirru.no-check
defstruct OrderItem (:sku String) (:qty Number)
  :note $ Option String

defn decode-order (raw)
  hint-fn $ Fn Dynamic
    -> $ Result OrderItem String
    :open :decode
  try-decode-map-as raw OrderItem
```

若历史开放输入可能同时出现名义 Struct 或普通 Map，可在 `(:open :decode)` 边界用 `try-struct->map`（返回 `Option (Map Tag Dynamic)`，替代已于 `0.62.0` 移除的 `struct?`）配合 `try-decode-map-as` 统一恢复；需要对运行时 Struct 执行受检字段更新时使用 `try-struct-assoc`（返回 `Result Struct String`）：

```cirru.no-check
defn restore-store (raw)
  hint-fn $ Fn Dynamic
    -> $ Result Store String
    :open :decode
  match (try-struct->map raw)
    (:some fields) (try-decode-map-as fields Store)
    (:none) (try-decode-map-as raw Store)
```

## 4. Cirru 语法树引用（`CirruQuote` 与 `CirruNode`）

`.parse-cirru` 返回闭合 `CirruQuote`（用 `.list?`、`.leaf?`、`.to-list`、`.leaf-text` 受检读取）；`.parse-cirru-list` 直接返回 `Result (List CirruNode) String`：

```cirru
let
    q $ cirru-quote $ defn id (x) x
    tree-opt $ .to-list q
  assert= true $ .list? q
  assert= false $ .leaf? q
  match tree-opt
    (:some nodes)
      assert= 4 $ nodes .len
    (:none) (raise |expected-list-quote)
```

## 5. Cirru EDN 字面量与 JSON 能力对比

```cirru
let
    edn-str $ format-cirru-edn $ {}
      :tags $ #{} :core :wasi
      :bytes $ &buffer 0xca 0xfe
  assert= true $ edn-str .includes? |:tags
```

| Calcit 值类型 | Cirru EDN 保真度 | JSON 保真度 |
| --- | --- | --- |
| `Nil` / `Bool` / `Number` / `String` / `List` | 完整保留 | 完整保留 |
| `Tag` / `Symbol` | 保留精确身份 | 降级为普通 JSON 字符串 |
| `Map` | 支持任意可序列化键类型 | 仅允许 `Tag`/`String` 键 |
| `Set` / `Buffer` | 原生 `#{} ...` 与 `&buffer ...` | 降级为数组或 `0x...` 字符串 |
| `Struct` / `Enum` | 保留类型名、变体名与字段结构 | 降级为普通对象或数组 |
| `CirruQuote` | 原生 `quote` 节点往返 | 嵌套字符串数组 |
| 函数 / Trait / `JsObject` / `AnyRef` | 不可序列化运行时句柄 | 不支持 |

## 6. CLI 大文件与标准输入转换

解析完整 `calcit.cirru` 或大型 EDN 文件时使用 `--file`（或 `--file -` 读取管道），避免命令行参数长度上限：

```bash
calcit cirru parse-edn --file calcit.cirru
cat calcit.cirru | calcit cirru parse-edn --file -
```

## 限制

- `format-cirru-edn value inline?` 在 WASM 后端目前仅支持省略第二参数或字面量 `true`，传入 `false` 会报 `E_WASM_EDN_FORMAT_MODE`。
- `Map` 与 `Set` 的格式化顺序仅用于可读性稳定输出，业务代码不应将其当作有序集合契约。
