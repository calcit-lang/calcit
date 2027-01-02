---
title: "Core Language 规范（静态核心）"
summary: "跨 Native、JavaScript 与 WASI 通用的静态可移植核心语言定义：语法、类型、数据结构、Trait、编解码与效应边界"
scope: "core"
kind: "spec"
category: "features"
aliases:
  - "core language"
  - "static core"
  - "portable core"
  - "核心语言"
  - "静态核心"
entry_for:
  - "defstruct"
  - "defenum"
  - "deftrait"
  - "defimpl"
  - "deftype"
  - "defunion"
id: core/features/core-language
parent: core/features
related:
  - core/features/type-guidance
  - core/features/structs
  - core/features/enums
  - core/features/traits
  - core/features/effects
  - core/targets/js-wasi
---

# Core Language 规范（静态核心）

`Core Language` 是 Calcit 跨 **Native（Rust）**、**JavaScript（ESM）** 与 **WASI / WASM** 三端共享的静态可移植子集。业务领域模型、纯数据转换与前后端共享契约应限制在本规范内，宿主动态能力一律隔离在显式 FFI 边界。

## 1. 语言分层边界

| 层级 | 包含能力 | 目标后端支持 | 边界约束 |
| --- | --- | --- | --- |
| **Static Core（静态核心）** | `defn`/`fn`/`let`/`loop`+`recur`、严格 `Bool` 条件、`Struct`/`Enum`/`Union`/`Tuple`、`Option`/`Result`、`ControlFlow`、静态连贯 Trait、`(Dyn Trait)`、封闭 `Any`（`any:box`/`any:downcast`）、不可变集合、`JsonValue`/`EdnValue`、闭合编解码 | Native / JS / WASI | 默认严格类型证明，无 `Nil`/`:nil` 类型注解、普通表达式裸 `nil`、裸 `::`/`?{}`/`%{}` 或异常依赖；`foldr-shortcut` 回调统一使用 `ControlFlow<U>` |
| **Dynamic Boundary（弱类型边界）** | `Dynamic`、`AnyFn`/`AnyStruct`、`(:open ...)`、`unsafe-coerce`、`%::`（裸 `::`/`%{}`/`?{}` 已于 `0.64.0` 在用户代码禁止并报 `E_LEGACY_SYNTAX`；`assoc-in`/`update-in`/`get-in`/`dissoc-in`/`contains-in?`/`pairs-map`/`apply`/`nil->option` 已于 `0.65.0` 移除并报 `E_REMOVED_CORE_FUNCTION`，用户侧 `try` 报 `E_REMOVED_SYNTAX`，用户侧 `& args` 报 `E_REMOVED_SYNTAX`；旧 `parse-cirru-edn`/`try-parse-cirru-edn`/`json-parse`/`try-parse-json`/`type-of`/`struct?`/`turn-tag` 已于 `0.62.0` 移除） | Native / JS / WASI（限边界内） | `(:open ...)` 声明审查过的边界（仅 `:decode` / `:reflect` / `:host`，`(:open :cache)` 已于 `0.63.0` 移除）；普通用户代码禁止 `Nil`/`:nil` 类型注解（`E_NIL_LITERAL_FORBIDDEN`）、裸 `nil` 字面量（`E_NIL_LITERAL_FORBIDDEN`）与 `nil->option`（`E_LEGACY_NIL_USAGE`），仅在显式边界内保留；默认启用 `:feature-policy (:dynamic :error)` 拦截未隔离的 `Dynamic`/`AnyFn`/`AnyStruct`、`unsafe-coerce` 与未标注 schema 的 `defref`（遗留入口可显式配置 `:warn` 或 `:allow` 过渡）；`--static-core` 另外拒绝反射、开放解析与 `try`，两者互不替代 |
| **Compile-time Macro（编译期宏）** | `defmacro`、`quasiquote`、`~`、`~@`、`gensym` | 编译期展开（产物跨三端） | 展开后生成的代码须通过静态核心类型检查 |
| **State & Host Effects（受控效应）** | `defref`/`swap!`/`reset!`（`:state`）、`println`/`FsPath`/`wait-ms`（`:io`） | Native / JS / WASI Command | 函数签名显式标注 `:features`（且 `defref` 声明具体 `Ref <Type>` schema），受入口 `:feature-policy` 门禁约束；Native 与 Browser JS 允许具体 `Ref<T>` 持有闭包、`Any` 或 `(Dyn Trait)`，Perceus WASM/WASI 与 `--static-core` 强制要求无环 `RefSafe` 负载（`E_SCHEMA_DEF_MISMATCH`） |
| **JS FFI 边界** | `calcit.js/*`（`js-get`/`aget`/`&js-object`/`js-array`/`js-await` 等 JS 语法 helper）、`defexternal`、`js-cast` / `try-js-cast`、`try-js`、`JsObject`、`JsNullish<T>`、`JsString`、`JsCallable`、`:ffi :js` | 仅 JS（`:browser` / `:node`） | 必须标注 `:features :js-ffi`，`:refer` 精确匹配 JS 导出名（不自动改写连字符），裸 JS 导出函数通过 `js-cast` 赋予闭合 `Fn` 签名，出口转回闭合 Calcit 类型 |
| **WASM / WASI Component 边界** | `defwasm-import`、`defwasm-export`、受控 WIT `resource` 句柄（`own<T>`/`borrow<T>`）、`ReadableByteStream`、`--world http`、`--world realtime` | 仅 WASM / WASI（唯一 Perceus RC 后端） | 仅允许闭合单态类型、受控资源句柄与明确数值宽度跨越 Canonical ABI |
| **Native Dylib FFI 边界** | `&call-dylib-edn`、`FfiTask`、`FfiResponse` | 仅 Native | 通过 `calcit_native_ffi` 版本化 C ABI 通信 |

### 核心语言准入规则（与 WASM Component Model 对齐）

进入 Static Core 的特性必须同时满足三条准则：

1. **WIT / Canonical ABI 可表达，或仅存在于编译期**：数据与边界类型在 WIT 中有确定表示（或由宏在编译期完全展开消除）。
2. **不依赖宿主对象模型与运行时驻留表**：语义不依赖 JS 原型/对象属性模型、运行时反射（`&inspect-type`；`type-of` 已于 `0.62.0` 移除）、可捕获异常（`try`）或动态观察者（`add-watch!`/`remove-watch!` 已于 `0.63.0` 移除）。
3. **三端一致语义与共享测试**：在 Native、JavaScript 与 WASM 上保持一致语义，并共享同一组 definition `:tests`（预期运行时 trap 统一使用 `:expect-trap` 断言）。

不满足上述条件的特性一律留在 `js-ffi-boundary`（例如 `calcit.js/*`）、`wasi-host-boundary`、`native-ffi-boundary` 或 `dynamic-boundary`。可恢复错误统一使用 `Result`，状态变化使用 `defref` + 纯 `updater`；模块可通过顶层 `:targets`（如 `:targets $ [] :wasm :native` 或 `:browser :node`）声明支持的目标与 WASI world，供 `calcit` 加载期（`E_TARGET_MISMATCH`）与 `caps verify --target/--world` 校验。

## 2. 函数、词法绑定与尾递归

顶层函数通过 `:schema` 声明精简类型表达式，高阶回调通过双向类型推断自动省略冗余标注，独立局部闭包或异步函数使用 `(the (Fn ...) $ fn (x) ...)` / `(the Async $ fn () ...)`（两者均支持直接展开 `deftype` 定义的函数类型别名；旧内联 `fn-type` 仅作兼容保留、计划退役）；期望类型会自动向 `match` 分支与集合字面量传播，循环统一使用 `loop` + `recur`。用户侧 `defn`/`fn` 的变长参数 `& args`（`E_REMOVED_SYNTAX`）与动态 `apply`（`E_REMOVED_CORE_FUNCTION`）已于 `0.65.0` 移除，统一改用显式 `List<T>` 参数或尾部 `Option<T>` 可选参数省略（`defmacro` 的 `& args` 不受影响）：

```cirru
let
    add $ the (Fn Number Number $ -> Number)
      fn (a b) (&+ a b)
    sum-to $ the (Fn Number $ -> Number)
      fn (limit)
        loop
            i 1
            acc 0
          if (> i limit) acc $ recur (&+ i 1) (&+ acc i)
  assert= 7 $ add 3 4
  assert= 55 $ sum-to 10
```

## 3. 严格布尔控制流与模式匹配（`match` vs `cond`）

`if`、`when`、`cond`、`and`、`or` 仅接受静态证明为 `Bool` 的条件（拒绝 `nil`、`0`、空字符串或集合充当条件）。分支选择遵循明确分工：

- **`match`**：统一处理名义枚举（`defenum` / `Option` / `Result`）、联合类型（`defunion`）、嵌套模式、守卫条件 `(:when guard)` 以及单值字面量（`:tag`、`|str`、`number`、`bool`、`_`）分派；不要用 `cond (= x ...)` 做单值等值分派。
- **`cond`**：仅用于多谓词或区间类布尔条件判断，且必须以 `true <fallback>` 结尾。

```cirru
let
    route $ the (Fn Tag $ -> String)
      fn (cmd)
        match cmd
          :ping |pong
          :health |ok
          _ |unknown
    classify $ the (Fn Number $ -> Tag)
      fn (score)
        cond
            >= score 90
            , :excellent
          (and (>= score 60) (< score 90))
            , :pass
          true :retry
  assert= |pong $ route :ping
  assert= :excellent $ classify 95
  assert= :pass $ classify 72
  assert= :retry $ classify 40
```

## 4. 名义代数数据类型（`Struct` / `Enum` / `Union` / `Tuple`）

```cirru
defstruct User (:id Number) (:name String)
  :nickname $ Option String
  :active? Bool true

defenum OrderState (:created Number) (:paid Number String) (:cancelled String)

let
    u1 $ User :id 1 :name |Ada
    u2 $ User :id 2 :name |Lin :nickname |lin-dev :active? false
    pair $ the (Tuple Tag Number) ([] :id 1)
    ({} id name nickname active?) u1
    ([] k v) pair
    describe-order $ the (Fn OrderState $ -> String)
      fn (state)
        match state
          (:created amount) (:when (> amount 0)) (str |created: amount)
          (:created _amount) |created:0
          (:paid amount tx) (str |paid: amount |@ tx)
          (:cancelled reason) (str |cancelled: reason)
  assert= 1 id
  assert= |Ada name
  assert= None nickname
  assert= true active?
  assert= (Some |lin-dev) (:nickname u2)
  assert= :id k
  assert= 1 v
  assert= |paid:99@tx-1 $ describe-order $ OrderState :paid 99 |tx-1
```

顶层 Snapshot 定义还提供封闭无标签联合 `defunion` 与零开销类型别名 `deftype`：

```cirru.no-check
defunion MetricValue Number String

; :schema -> quote $ Fn MetricValue $ -> String
defn format-metric (v)
  match v
    (Number n) (.to-string n)
    (String s) s

deftype Point2D $ Tuple Number Number

deftype Handler (:generics Req Resp)
  Fn Req $ -> $ Result Resp String
```

## 5. 缺失值（`Option`）与可恢复错误（`Result`）

Core Language 用 `Option<T>` 表达缺失、用 `Result<T, E>` 表达可恢复失败，不依赖裸 `nil` 或 `try` 捕获业务错误：

```cirru
let
    default-port $ match (number->uint16 8080)
      (:ok p) p
      (:err msg) (raise msg)
    parse-port $ the (Fn String $ -> (Result UInt16 String))
      fn (raw)
        .and-then (.parse-float raw)
          fn (n) (number->uint16 n)
    resolve-port $ the (Fn (Map Tag String) (-> UInt16))
      fn (env-vars)
        match (env-vars .get :port)
          (:some text)
            .unwrap-or (parse-port text) default-port
          (:none) default-port
  assert= (Result :ok 3000) (parse-port |3000)
  assert= true $ .err? $ parse-port |70000
  assert= 9000 $ resolve-port $ {} (:port |9000)
  assert= 8080 $ resolve-port $ {}
```

多步 `Result` 或 `Option` 流水线应优先使用零运行时开销的早返回绑定宏 `let?` 与 `let-some?`，避免深层嵌套 `match`：

- `let?`：`((x expr1) (_ expr2) ...) body...`，按顺序求值各绑定右侧表达式；遇 `:ok` 绑定载荷（`_` 表示忽略载荷仅校验成功），遇 `:err e` 立即短路返回 `(Result :err e)`。
- `let-some?`：同形语法作用于 `Option<T>`，遇 `:some` 绑定载荷，遇 `:none` 立即短路返回 `None`。

```cirru
let
    parse-sum $ the (Fn String String $ -> (Result Number String))
      fn (a b)
        let?
            x $ parse-float a
            _ $ if (> x 0) (Result :ok true) (Result :err |non-positive)
            y $ parse-float b
          Result :ok $ &+ x y
    lookup-sum $ the (Fn (Map Tag Number) $ -> (Option Number))
      fn (cfg)
        let-some?
            x $ cfg .get :x
            y $ cfg .get :y
          Some $ &+ x y
  assert= (Result :ok 7) (parse-sum |3 |4)
  assert= (Result :err |non-positive) (parse-sum |-1 "|not-evaluated")
  assert= (Some 30)
    lookup-sum $ {} (:x 10) (:y 20)
  assert= None
    lookup-sum $ {} (:x 10)
```

## 6. 静态连贯 Trait、存在类型 `(Dyn Trait)` 与 `Any`

顶层 `defstruct` / `defenum` 通过 `(:impls ...)` 绑定 `defimpl`（全程序唯一实现，支持跨三端静态单态化）；异构集合分发使用对象安全的 `(Dyn Trait)` 或封闭单态 `Any`：

```cirru.no-check
deftrait RenderText $ .render $ Fn Self (-> String)

defstruct Badge (:label String) (:impls RenderText)

defimpl Badge RenderText $ .render $ fn (self)
  str |# $ :label self

; :schema -> quote $ Fn (List T) (-> (List String)) (:generics T) (:where (T RenderText))
defn render-all (items)
  map items $ fn (x) (.render x)
```

`(Dyn Trait)` 与 `Any` 运行时可验证示例：

```cirru
let
    items $ [] (dyn:box 42 ToString) (dyn:box |ok ToString) (dyn:box true ToString)
    slot $ any:box 100
  assert= ([] |42 |ok |true)
    map items $ fn (x) (.to-string x)
  assert= (Some 100) (any:downcast slot Number)
  assert= None $ any:downcast slot String
```

## 7. 不可变集合与受检数据编解码

集合操作默认纯函数式并返回新值，跨端协议边界使用封闭 `JsonValue`、`EdnValue` 或编译期派生的 `DataShapeGraph`（`try-parse-cirru-edn-as` / `try-decode-map-as` / `encode-map-as`）：

```cirru
let
    nums $ -> ([] 1 2 3 4 5)
      .filter $ fn (x) (> x 2)
      .map $ fn (x) (* x 10)
    scores $ filter-map-kv
      {} (:a 1) (:b 5) (:c 9)
      fn (k v)
        if (>= v 5)
          MapEntryDecision :keep k $ * v 2
          MapEntryDecision :drop
    tags $
      #{} :core :wasm
      , .include :js
    json-res $ json:parse "|{\"service\":\"api\",\"ok\":true}"
    edn-res $ try-parse-cirru-edn-as "|[] 10 20 30" $ List Number
  assert= ([] 30 40 50) nums
  assert=
    {} (:b 10) (:c 18)
    , scores
  assert= true $ tags.includes? :js
  assert= true $ json-res.ok?
  assert=
    Result :ok $ [] 10 20 30
    , edn-res
```

## 8. 效应标注与开放边界理由

凡涉及状态读写、宿主 I/O 或开放类型的函数签名，均须在 `Fn` 类型上显式声明：

```cirru.no-check
; "状态与" I/O "效应标注，高阶透传使用" :pass

:schema $ quote $ Fn (Ref Number) (-> Unit) (:features :state :io)

:schema $ quote $ Fn (List T)
  Fn T (-> U) (:features :pass)
  -> $ List U
  :generics T U
  :features :pass

; "显式开放边界必须附带" :decode / :reflect / :host "理由之一，或使用 :feature-policy (:dynamic :warn|:error) 收口弱类型"

:schema $ quote $ Fn Dynamic
  -> $ Result User String
  :open :decode

:schema $ quote $ Fn AnyStruct (-> String) (:open :reflect)

:schema $ quote $ Fn JsObject
  -> $ Option String
  :features :js-ffi
  :open :host

:schema $ quote $ Ref Dynamic (:open :host)
```

## 限制

- 用户代码中的 `Nil`/`:nil` 类型注解（`E_NIL_LITERAL_FORBIDDEN`）、普通表达式中的裸 `nil` 字面量（`E_NIL_LITERAL_FORBIDDEN`）、普通代码中的 `nil->option`（`E_LEGACY_NIL_USAGE`）、裸 `::` / `%{}` / `?{}`（`E_LEGACY_SYNTAX`），以及手写顶层或局部 `impl-traits`、非顶层 `defstruct`/`defenum`/`defunion`、`AnyEnum` / 裸 `Enum`、Map / 动态 `.:field` 简写、`(:open :cache)`、`add-watch!`/`remove-watch!`、部分填充 `%{}?` 与旧 `?` 可选参数均已禁止或移除。
- `to-tag`、`to-symbol` 与运行时 `quote` 依赖动态运行时表或开放值检查，仅用于 Native/JS，不属于 WASI 可移植核心。
- 精确整数/浮点类型（`Int8`..`UInt64`、`Float32`、`Float64`）在运行时仍承载于 `Number`，须通过 `number->uint16` 等受检转换构造并在 ABI 边界严格校验。
