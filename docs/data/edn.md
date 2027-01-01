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
| **直接将 EDN 文本（支持干净静态写法与历史名义存档）解析为闭合类型** | `try-parse-cirru-edn-as text T` | `Result T String` | Native / JS / WASI |
| **将闭合类型值一步序列化为无 `%` 前缀的静态标准 EDN 文本** | `format-cirru-edn-as val T` | `String` | Native / JS / WASI |
| **直接将 JSON 文本严格解析为闭合类型** | `try-parse-json-as text T` | `Result T String` | Native / JS / WASI |
| **将闭合类型值一步序列化为 JSON 文本** | `format-json-as val T` | `String` | Native / JS / WASI |
| **将运行时开放 Map 或 `EdnValue`/`JsonValue` 解码为名义类型** | `try-decode-map-as val T` | `Result T String` | Native / JS / WASI |
| **将名义类型编码为开放传输结构** | `encode-map-as val T` | `Dynamic`（WASI 支持闭合形状，含 `Struct`、`Enum`、`Union`、`Ref` 与递归形状；不支持 `CirruQuote` 与编码为 `EdnValue` 的 `Buffer`） | Native / JS / WASI |
| **将任意 Calcit 值格式化为带运行时名义身份（`%{}`/`%::`）的调试/快照 EDN** | `format-cirru-edn val` | `String` | Native / JS / WASI |
| **解析未知结构的纯 EDN 数据** | `edn:parse text` | `Result EdnValue String` | Native / JS / WASI |
| **将封闭 `EdnValue` 格式化为纯 EDN 文本** | `.to-edn v` / `edn:format v` | `String` | Native / JS / WASI |
| **解析未知结构的任意 JSON** | `json:parse text` | `Result JsonValue String` | Native / JS / WASI |
| **将任意 JSON 格式化为文本** | `.to-json v` | `String` | Native / JS / WASI |
| **解析 Cirru 代码树** | `text .parse-cirru` / `.parse-cirru-list` | `Result CirruQuote String` / `Result (List CirruNode) String` | Native / JS |

## 2. 封闭外部值：`EdnValue` 与 `JsonValue`

`edn:parse` 返回 `Result EdnValue String`，仅解析 9 种纯封闭 EDN 数据：`nil`、`bool`、有限 `number`、`string`、`tag`、`symbol`、`list`、`set` 与 `map`。遇到名义记录或语法扩展写法（`%{}`、`%::`、`::`、`quote`）时，`edn:parse` 会返回 `Result :err`。

不需要 `Dynamic` 即可在三端（含 WASI）安全解析、模式匹配并序列化纯 EDN 与 JSON 载荷：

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
    env-name $ match (edn:parse "|{} (:env :prod) (:workers 4)")
      (:ok doc)
        match doc
          (:map fields)
            match (fields .get (EdnValue :tag |env))
              (:some v)
                match v
                  (:tag name) name
                  _ |unknown
              (:none) |missing
          _ |not-map
      (:err _) |parse-error
    nominal-check $ edn:parse "|%{} :AppConfig (:env :prod)"
  assert= 200 code-num
  assert= |prod env-name
  assert= true $ nominal-check .err?
  assert= true $
    .to-json j-doc
    , .includes? "|\"status\":200"
```

## 3. 编译期严格类型编解码（`try-parse-cirru-edn-as` / `format-cirru-edn-as` / `try-parse-json-as` / `format-json-as` / `try-decode-map-as` / `encode-map-as`）

编译器按所在命名空间的顶层类型定义自动派生 `DataShapeGraph`，递归校验字段、枚举载荷与容器元素，不执行隐式强转，并在失败时返回精确路径（如 `$.items[1].price`）：

```cirru
let
    parsed-list $ try-parse-cirru-edn-as "|[] ([] :a 1) ([] :b 2)" $ List (Tuple Tag Number)
    raw-map $ {} $ :value |config/app.cirru
    decoded $ try-decode-map-as raw-map FsPath
    path-val $ FsPath :value |src/main.cirru
    edn-wire $ format-cirru-edn-as path-val FsPath
    wire-data $ encode-map-as path-val FsPath
    roundtrip $ try-decode-map-as wire-data FsPath
  assert= true $ parsed-list .ok?
  assert= "|{} (:value |src/main.cirru)" edn-wire
  assert= (Result :ok path-val) (try-parse-cirru-edn-as edn-wire FsPath)
  assert=
    Result :ok $ FsPath :value |config/app.cirru
    , decoded
  assert= (Result :ok path-val) roundtrip
```

### 一步式 Schema 驱动静态 Cirru EDN 编解码（`try-parse-cirru-edn-as` / `format-cirru-edn-as`）

`try-parse-cirru-edn-as text T` 与 `format-cirru-edn-as val T` 在 Native、JS 和 WASM/WASI 三端共享同一套编译期 `DataShapeGraph` 契约，采用面向静态类型的无 `%` 标准表示写出，并在读取端保持对历史名义存档的宽读兼容：

- **结构体（`defstruct`）**：`format-cirru-edn-as` 输出干净的 tag-keyed Map `{} (:field value) ...`，`Option :none` 字段自动省略、`Option :some x` 字段直接写出 `x`。`try-parse-cirru-edn-as` 同时接受 `{}` 与历史 `%{} 'StructName ...`（显式写出 `%{}` 时继续校验结构体名匹配），严格拒绝未知或重复字段，自动回填 `defstruct` 默认值并将省略的 `Option` 字段还原为 `None`。
- **`Option T`**：`Option :none` 写出为 `nil`（结构体字段中直接省略），`Option :some x` 直接写出为 `x`；读取端同时兼容 `nil`、直写值 `x`、`(:: :none)` / `(:: :some x)` 与历史 `(%:: 'Option 'none)` / `(%:: 'Option 'some x)`。
- **枚举（`defenum` / `Result`）**：零载荷变体写出为 `:variant`，带载荷变体写出为 `(:: :variant p0 ...)`。`try-parse-cirru-edn-as` 同时接受 `:variant`、`(:: :variant p0 ...)`、`([] :variant p0 ...)` 以及历史 `(%:: 'EnumName 'variant p0 ...)`；经纯闭合 `edn:parse`（`EdnValue`，不接受 `::` / `%::`）再进入 `try-decode-map-as` 的路径接受 `:variant` 与 `([] :variant p0 ...)`。
- **二进制缓冲（`Buffer`）**：三端统一默认写出紧凑单叶子十六进制 `(buf cafe01)`（空缓冲为 `(buf)`），读取端同时兼容 `(buf cafe01)`、`(buf |cafe01)` 与旧多叶子 `(buf ca fe 01)`。
- **编译期边界拒绝**：`Dynamic`、`FfiResource`、可变引用 `Ref`（`atom`）在 `try-parse-cirru-edn-as` 与 `format-cirru-edn-as` 中均在编译期以 `E_CODEC_DERIVE` 拒绝；`format-cirru-edn-as` 同时拒绝 `Unit`、`Option (Option T)`、内层类型可接受 `nil` 的 `Option T`（如 `Option Nil`、`Option EdnValue`）以及同形状歧义 `Union`。

```cirru
defenum LogLevel (:info) (:custom String)

defstruct EndpointConfig (:host String) (:level LogLevel)
  :cert $ Option String
  :token Buffer

let
    cfg $ EndpointConfig :host |127.0.0.1 :level (LogLevel :custom |debug) :cert None :token (&buffer 0xca 0xfe)
    wire $ format-cirru-edn-as cfg EndpointConfig
    restored $ try-parse-cirru-edn-as wire EndpointConfig
  assert= "|{} (:host |127.0.0.1) (:level (:: :custom |debug)) (:token (buf cafe))" wire
  assert= (Result :ok cfg) restored
```

### 一步式强类型 JSON 编解码（`try-parse-json-as` / `format-json-as`）

`try-parse-json-as text T` 与 `format-json-as val T` 在 Native、JS 和 WASM/WASI 三个后端共享同一套编译期 `DataShapeGraph` 校验与 JSON 线协议，一步完成往返（round-trip），无需经过 `Dynamic` 或手工拼接两步转换：

- **结构体**：JSON 对象 `{"field": value}`；解码时拒绝未知字段与缺失必填字段，`Option` 字段支持 `null` 或省略字段（均还原为 `Option :none`），在 `defstruct` 中声明了字面量默认值的字段在缺失时自动回填默认值。
- **`Option T`**：`Option :none` 编码为 `null`，`Option :some x` 直接编码为 `x`。
- **枚举（`defenum` / `Result`）**：零载荷变体编码为变体名字符串（如 `"idle"`），带载荷变体编码为数组 `["variant", p0, ...]`；解码时严格检查变体名与载荷个数。
- **集合与基础类型**：`List` / `Tuple` / `Set` 编码为 JSON 数组（`Set` 解码时拒绝重复元素），`Map String V` 与 `Map Tag V` 编码为 JSON 对象，`Tag` 编码为字符串，`JsonValue` 直接按原生 JSON 透传。
- **编译期边界拒绝**：`Dynamic`、`Symbol`、`Unit`、`Buffer`、`CirruQuote`、`Ref`、非 `String`/`Tag` 键的 `Map`、`Option (Option T)` 与 `Option Nil` 在编译期即以 `E_CODEC_DERIVE` 拒绝。

```cirru
defenum TaskState (:idle) (:running Number)

defstruct TaskPayload (:id String) (:state TaskState)
  :note $ Option String

let
    task $ TaskPayload :id |job-1 :state (TaskState :running 3) :note (Some |ok)
    wire $ format-json-as task TaskPayload
    restored $ try-parse-json-as wire TaskPayload
    omitted-note $ try-parse-json-as "|{\"id\":\"job-2\",\"state\":\"idle\"}" TaskPayload
    bad-arity $ try-parse-json-as "|[\"running\",1,2]" TaskState
  assert= (Result :ok task) restored
  assert=
    Result :ok $ TaskPayload :id |job-2 :state (TaskState :idle) :note None
    , omitted-note
  assert= true $ bad-arity .err?
```

### `defstruct` 字段默认值与 Schema 演进

在 `defstruct` 中声明的静态字面量默认值（`Number`、`String`、`Tag`、`Bool` 以及空容器 `[]`、`{}`、`#{}`）会自动编码进编译期 `DataShapeGraph`，并在 Native、JS、WASM/WASI 三个后端的 `try-parse-cirru-edn-as`、`try-decode-map-as`（含 `EdnValue`、`JsonValue` 与普通 `Map`）以及 `try-parse-json-as` 中保持一致行为：

- **缺失字段自动回填**：旧版存档或外部载荷省略带有默认值的字段时，解码器自动填入声明的默认值，无需为每个新增演进字段包裹 `Option` 或手写迁移适配器。
- **显式错误严格拒绝**：输入中**显式出现**了该字段但类型不匹配（包括向非 `Option` 默认字段传入 `nil` 或 JSON `null`）时，解码器依然严格返回 `Result :err`，绝不静默回退到默认值。
- **无默认值字段保持必填**：未声明默认值的非 `Option` 字段缺失时继续严格报错。

```cirru
defstruct ServiceConfig
  :host String
  :port Number 8080
  :tls? Bool false
  :tags (List String) ([])

let
    from-json $ try-parse-json-as "|{\"host\":\"127.0.0.1\"}" ServiceConfig
    from-edn $ try-parse-cirru-edn-as "|%{} :ServiceConfig (:host |127.0.0.1)" ServiceConfig
    from-map $ try-decode-map-as ({} (:host |127.0.0.1)) ServiceConfig
    expected $ ServiceConfig :host |127.0.0.1 :port 8080 :tls? false :tags ([])
    bad-null $ try-parse-json-as "|{\"host\":\"127.0.0.1\",\"port\":null}" ServiceConfig
    missing-host $ try-parse-json-as "|{}" ServiceConfig
  assert= (Result :ok expected) from-json
  assert= (Result :ok expected) from-edn
  assert= (Result :ok expected) from-map
  assert= true $ bad-null .err?
  assert= true $ missing-host .err?
```

### `format-cirru-edn-as` 与 `format-cirru-edn` 职责区分

业务配置、跨系统消息与持久化优先使用编译期校验的 `format-cirru-edn-as val T`（输出无 `%` 前缀的静态标准单行 EDN）；`format-cirru-edn` 则保留用于带运行时名义身份（`%{} 'StructName` / `%:: 'EnumName 'variant`）的调试与快照转储。两者的输出均可通过 `try-parse-cirru-edn-as` 严格解码回目标类型（传给纯数据 `edn:parse` 时，含 `%{}` / `%::` 的名义转储仍会返回 `Result :err`）。

当名义结构体内部包含 `EdnValue` 字段（例如 `:states (Map CoordKey EdnValue)` 或 `:meta EdnValue`）时，`try-parse-cirru-edn-as` 与 `try-decode-map-as` 都会把对应位置的纯 EDN 子树直接解码为 `EdnValue`（无需先手动改写成 `%:: :EdnValue ...`），同时继续校验外层名义结构并拒绝 `EdnValue` 内部出现 `%{}` / `%::` / `::`：

```cirru
defstruct CoordKey (:panel String) (:slot Number)

defstruct WorkspaceStore (:version Number)
  :states $ Map CoordKey EdnValue

let
    k0 $ CoordKey :panel |editor :slot 0
    store0 $ WorkspaceStore :version 1 :states
      {}
        k0 $ EdnValue :map
          {}
            (EdnValue :tag |cursor) (EdnValue :number 12)
            (EdnValue :tag |dirty) (EdnValue :bool true)
    wire $ format-cirru-edn store0
    plain-leaf-wire "|%{} :WorkspaceStore (:version 1) (:states ({} ((%{} :CoordKey (:panel |editor) (:slot 0)) ({} (:cursor 12) (:dirty true)))))"
    restored $ try-parse-cirru-edn-as wire WorkspaceStore
    from-plain-leaf $ try-parse-cirru-edn-as plain-leaf-wire WorkspaceStore
  assert= true $ wire .includes? |%{}
  assert= (Result :ok store0) restored
  assert= (Result :ok store0) from-plain-leaf
  assert= true $ (edn:parse wire) .err?
```

### 启动存档安全恢复模式

应用启动时读取本地存储或缓存文件，应始终返回 `Result` 并显式处理失败分支，避免在入口抛出未捕获异常。以下模式先用 `try-parse-cirru-edn-as` 解析当前名义存档；若遇到旧版纯 Map 存档，再通过 `edn:parse` 配合 `try-decode-map-as` 回退解码，并在损坏文本时保留结构化错误信息：

```cirru
defstruct AppState (:version Number)
  :states $ Map Tag EdnValue

let
    restore-app-state $ the (Fn String (-> (Result AppState String)))
      fn (raw-text)
        match (try-parse-cirru-edn-as raw-text AppState)
          (:ok state) (Result :ok state)
          (:err primary-err)
            match (edn:parse raw-text)
              (:ok doc) (try-decode-map-as doc AppState)
              (:err _) (Result :err primary-err)
    current $ AppState :version 2 :states
      {}
        :theme $ EdnValue :tag |dark
    nominal-text $ format-cirru-edn current
    legacy-plain-text "|{} (:version 2) (:states ({} (:theme :dark)))"
    corrupted-text "|%{} :AppState (:version |bad)"
  assert= (Result :ok current) (restore-app-state nominal-text)
  assert= (Result :ok current) (restore-app-state legacy-plain-text)
  assert= true $ (restore-app-state corrupted-text) .err?
```

受检文本解析把一个值解码为名义 Struct 时，既接受干净的 `{}` tag-keyed Map，也宽读兼容对应记录名的 `%{}` 写法；字段不能多出未知键或重复键，省略的 `Option` 字段自动还原为 `None`，声明了默认值的字段自动回填默认值。跨 Native 和 JS 交换的 Struct 应避开字段名 `__struct`，这是 JS 运行时的内部标记。

如果存档使用的是普通 Map，可通过 `edn:parse`（返回 `Result EdnValue String`）或 `json:parse`（返回 `Result JsonValue String`）先解析文本，再直接将结果传给 `try-decode-map-as` 校验为目标名义类型（旧的开放 `parse-cirru-edn` / `json-parse` 已在 `0.62.0` 移除）。此路径会把已提供的普通字段值解码为 `Some`，并把缺失的 `Option` 字段还原为 `None`。`Option` 位置（含带 `Option` 成员的联合类型）上的 `nil`（包括 `EdnValue :nil` 和 `JsonValue :null`）在 Native、JS 和 WASM/WASI 中都解码为 `None`；若内层类型本身接受 `nil`（如 `Option Nil`），则得到 `Some nil`。例如 `try-decode-map-as ({} (:label nil) (:count 3)) (Map Tag (Option Number))` 得到 `:label` 为 `None`、`:count` 为 `Some 3`。对于普通运行时 Map 解码为名义 Struct，Native、JS 和 WASM/WASI 均执行严格字段校验：包含未声明键、非 Tag/String 键或同名 Tag/String 重复键时均返回 `Result :err`；如果业务需要忽略额外字段，请先投影到声明字段或使用封闭 wire 值。

在 Native、JS 和 WASM/WASI 中，也可将 `edn:parse` 或 `json:parse` 返回的封闭值直接传给 `try-decode-map-as`；目标类型会递归校验容器及元素，若目标就是对应的封闭枚举则保留名义值。闭合 wire Map（`EdnValue :map` / `JsonValue :object`）转 Struct 时三端都按前向兼容语义投影已声明字段并忽略未知外部字段，仍会拒绝缺失必填字段或类型不匹配；同一字段若同时有 Tag 和 String 键，优先使用 Tag 键。WASM/WASI 同样支持 `Union` 与递归形状（递归 `Struct`、`Enum`、`Union`）的 `try-parse-cirru-edn-as`、`try-decode-map-as` 与 `encode-map-as`。

对自定义顶层 `defstruct`，`Option` 字段在 `encode-map-as` 时自动展开 `Some` 并省略 `None`，在 `try-decode-map-as` 时对称还原（对已经是名义 `Struct` 的静态值重复调用 `decode-map-as` 会报 `E_CODEC_DERIVE`）：

```cirru.no-check
defstruct OrderItem (:sku String) (:qty Number)
  :note $ Option String

; :schema -> quote $ Fn Dynamic (-> (Result OrderItem String)) (:open :decode)
defn decode-order (raw)
  try-decode-map-as raw OrderItem
```

若历史开放输入可能同时出现名义 Struct 或普通 Map，可在 `(:open :decode)` 边界用 `try-struct->map`（返回 `Option (Map Tag Dynamic)`，替代已于 `0.62.0` 移除的 `struct?`）配合 `try-decode-map-as` 统一恢复；需要对运行时 Struct 执行受检字段更新时使用 `try-struct-assoc`（返回 `Result Struct String`）：

```cirru.no-check
; :schema -> quote $ Fn Dynamic (-> (Result Store String)) (:open :decode)
defn restore-store (raw)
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

- `edn:parse` 仅接受 `nil`、`bool`、有限 `number`、`string`、`tag`、`symbol`、`list`、`set`、`map` 这 9 种纯封闭 EDN 值，遇到 `%{}`、`%::`、`::` 或 `quote` 时返回 `Result :err`。
- `format-cirru-edn value inline?` 在 WASM 后端目前仅支持省略第二参数或字面量 `true`，传入 `false` 会报 `E_WASM_TARGET`。
- WASM/WASI 的 `DataShapeGraph` 编解码面向静态闭合形状，不支持开放 `Dynamic` 节点、运行时 `CirruQuote` 节点或将 `Buffer` 编码为纯 `EdnValue`。
- `Map` 与 `Set` 的格式化顺序仅用于可读性稳定输出，业务代码不应将其当作有序集合契约。
- `try-parse-json-as` 与 `format-json-as` 在 WASM/WASI 后端暂不支持 `Union` 目标类型，遇到时会以 `E_WASM_TARGET` 拒绝。
