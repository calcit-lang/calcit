---
title: "Quick Reference"
summary: "Calcit 语法、精简类型、名义数据结构、集合 API、编解码与 JS/WASI 双端命令速查手册"
scope: "core"
kind: "reference"
category: "reference"
aliases:
  - "cheatsheet"
  - "cheat sheet"
  - "quick commands"
  - "quick reference"
  - "速查手册"
  - "快速参考"
entry_for:
  - "calcit --version"
  - "cargo run --bin calcit -- -v"
---

# Calcit 速查手册 (Quick Reference)

本页浓缩 Calcit 核心命令、[Core Language（静态核心）](core-language.md) 语法、类型系统、集合操作及 [JS / WASI 双端构建](targets-js-wasi.md) 高频用法。

## 1. CLI 核心命令

```bash
# 运行、静态校验与单行求值
calcit calcit.cirru
calcit eval "assert= 3 (&+ 1 2)"
calcit calcit.cirru --check-only
calcit calcit.cirru --check-only --static-core --ns app.contract
calcit calcit.cirru --strict-typed-ir   # Native Typed Core IR 严格验证（等价 CALCIT_NATIVE_TYPED_IR=1）

# 浏览器 / Node ESM 编译（Typed Core JS，带 Source Map）
calcit --emit-path dist/js --entry browser calcit.cirru js

# WASI 0.3 CLI 组件与 HTTP 微服务组件（唯一 Perceus RC 后端）
calcit wasi calcit.cirru --emit-path target/cli
calcit wasi calcit.cirru --entry http --world http --emit-path target/http

# 代码查询、结构化编辑与离线内嵌文档（随 calcit 二进制同版本内嵌）
calcit query defs app.main
calcit query type app.main/main!
calcit tree show app.main/main!
calcit docs scopes
calcit docs list
calcit docs search "Option"
calcit docs read core-language.md
calcit docs format-md docs/core-language.md
calcit docs check-md docs/core-language.md
```

## 2. 基础语法、控制流与尾递归

```cirru
let
    double $ the (Fn Number $ -> Number)
      fn (x) (&* x 2)
    sum-even $ the (Fn Number $ -> Number)
      fn (n)
        -> (range n)
          .filter $ fn (x)
            = 0 $ &number:rem x 2
          .map double
          .fold 0 &+
    fact $ the (Fn Number $ -> Number)
      fn (n)
        loop
            k n
            acc 1
          if (<= k 1) acc $ recur (&- k 1) (&* acc k)
  assert= 12 $ sum-even 6
  assert= 120 $ fact 5
```

## 3. 精简类型系统与效应标注

| 分类 | 典型写法 | 说明 |
| --- | --- | --- |
| **基础与宽度标量** | `Bool`、`Number`、`Int32`、`UInt16`、`Float64`、`String`、`Tag`、`Buffer`、`Unit` | 精确宽度类型通过 `number->uint16` 等受检函数构造；用户代码禁止 `Nil`/`:nil` 类型注解（`E_NIL_LITERAL_FORBIDDEN`）与普通表达式裸 `nil`（`E_NIL_LITERAL_FORBIDDEN`） |
| **名义与复合类型** | `User`、`Option String`、`Result User Err`、`List T`、`BufList T`、`Map Tag Number`、`Tuple Tag Number` | Snapshot `:schema` 外层保留 `quote $ ...`；表达式位置不写 `quote`；禁止裸 `::` / `%{}` / `?{}`（`E_LEGACY_SYNTAX`） |
| **函数、泛型与约束** | `Fn (List T) (Fn T (-> U)) (-> (List U)) (:generics T U) (:where (T ToString))` | 支持泛型类型变量与静态 Trait 约束；用户侧变长 `& args`（`E_REMOVED_SYNTAX`）已于 `0.65.0` 移除，改用 `List<T>` 或尾部 `Option<T>` |
| **异构接口与擦除** | `(Dyn ToString)`、`Any` | `dyn:box` 装箱对象安全 Trait；`any:box` / `any:downcast` 擦除还原封闭单态值 |
| **效应与开放边界** | `(:features :state :io :js-ffi :pass)`、`(:open :decode)` / `:reflect` / `:host` | 显式追踪可变引用、宿主 I/O、JS 互操作及开放边界；`(:open :cache)` 已于 `0.63.0` 移除 |

```cirru
let
    id-fn $ the (Fn T (-> T) (:generics T))
      fn (x) (, x)
    pair $ the (Tuple Tag Number) ([] :port 8080)
  assert= |calcit $ id-fn |calcit
  let[] (k v) pair (assert= :port k) (assert= 8080 v)
```

## 4. 名义数据结构（`Struct` / `Enum` / `Option` / `Result`）

```cirru
defstruct Endpoint (:host String) (:port Number 8080) (:tls? Bool false)
  :token $ Option String

defenum Health (:up Number) (:down String)

let
    ep $ Endpoint :host |127.0.0.1 :token |secret
    ep2 $ struct-with ep (:port 443) (:tls? true)
    check $ the (Fn Health $ -> (Result Number String))
      fn (h)
        match h
          (:up latency) (Result :ok latency)
          (:down reason) (Result :err reason)
  assert= 443 $ :port ep2
  assert= (Some |secret) (:token ep2)
  assert= 15 $ .unwrap-or
    check $ Health :up 15
    , -1
```

- **早返回组合与桥接**：`let?` 串联 `Result<T, E>`、`let-some?` 串联 `Option<T>`；`Option` 提供 `.filter` / `.or` / `.or-else` / `.zip` / `.flatten` / `.ok-or` / `.ok-or-else` / `.unwrap-or-else` / `.fold`，`Result` 提供 `.ok` / `.err` / `.unwrap` / `.unwrap-err` / `.unwrap-or-else` / `.or` / `.or-else` / `.fold` / `.flatten`。

- **Trait 与顶层名义声明**：`defstruct`、`defenum`、`defunion` 必须声明在命名空间顶层，通过 `(:impls TraitA TraitB)` 配对顶层 `defimpl`；`deftype` 声明零开销类型别名且可直接用于 `:schema` 与 `the`（以及底层 `fn-type`）。

## 5. 不可变集合与字符串常用 API

| 容器 | 构造 | 读取与判定 | 纯函数更新 / 转换 |
| --- | --- | --- | --- |
| **`List<T>`** | `[] 1 2`、`range 5` | `.get i`、`.first`、`.last`、`.len`、`.contains-index? i`、`.includes? v` | `.append v`、`prepend`、`assoc`、`.concat`、`.map`、`.filter`、`filter-map`、`.find-map`、`.try-map`、`.partition`、`.chunks`、`.windows`、`.split-at`、`.zip`、`.unzip`、`.enumerate`、`.frequencies`、`.distinct`、`.dedup`、`.min-by`、`.max-by`、`.take-while`、`.drop-while`、`.fold`、`.try-fold`、`zip-with`、`index-by` |
| **`Map<K,V>`** | `{} (:a 1)` | `.get k`、`.get-or k default`、`.contains-key? k`、`.contains-value? v` | `assoc`、`dissoc`、`merge`、`.merge-with`、`.map-values`、`.map-keys`、`.filter-values`、`.filter-keys`、`.pick`、`.omit`、`.invert`、`filter-map-kv`、`map-list-kv`、`keys`（`get-in`/`assoc-in`/`update-in`/`dissoc-in`/`pairs-map` 与 `apply` 已于 `0.65.0` 移除） |
| **`Set<T>`** | `#{} :a :b` | `.includes? v`、`.len`、`.empty?`、`.subset?`、`.superset?`、`.disjoint?`、`destruct-set` | `.include v`、`.exclude v`、`union`、`intersection`、`difference`、`.symmetric-difference`、`&set:filter` |
| **`String`** | `\|abc`、`"\|a b"` | `.len`、`&str:utf8-byte-count`、`.includes? sub`、`.find-index sub` | `str`、`.trim`、`.split`、`.split-once`、`.rsplit-once`、`.chars`、`.repeat`、`.strip-prefix`、`.strip-suffix`、`.pad-left`、`.pad-right`、`&str:slice`、`&str:replace`、`.parse-float` |
| **`Ref<T>`** | `ref v`、`defref` | `deref r`、`ref? r` | `swap! r f`、`reset! r v`（Native/JS 允许闭包/`Any`/`(Dyn Trait)`；WASM/WASI 与 `--static-core` 要求无环 `RefSafe`） |

```cirru
let
    xs $
      [] 1 2 3
      , .append 4
    m $ filter-map-kv
      {} (:a 1) (:b 10)
      fn (k v)
        if (> v 5) (MapEntryDecision :keep k v) (MapEntryDecision :drop)
    s $ union (#{} :x :y) (#{} :y :z)
  assert= (Some 4) (xs .last)
  assert=
    {} $ :b 10
    , m
  assert= 3 $ s .len
```

## 6. JSON、Cirru EDN 与受检编解码

```cirru
let
    j $
      json:parse "|{\"ok\":true,\"items\":[1,2]}"
      , .unwrap-or $ JsonValue :null
    e $ try-parse-cirru-edn-as "|[] :read :write" $ List Tag
  assert= true $
    .to-json j
    , .includes? "|\"ok\":true"
  assert=
    Result :ok $ [] :read :write
    , e
```

- **开放值与 Struct 边界**：未知结构文本使用 `json:parse`（`Result JsonValue String`）或 `edn:parse`（`Result EdnValue String`）；运行时开放值或封闭 wire 值转名义类型使用 `try-decode-map-as raw-val User`（返回 `Result<User, String>` 并附带精确路径 `$.field`），反向编码使用 `encode-map-as user User`；开放 Struct 转 Map 使用 `try-struct->map`，受检动态 Struct 字段更新使用 `try-struct-assoc`。

## 7. 双端与 FFI 入口速查

| 目标边界 | 关键声明与原语 | 详细章节 |
| --- | --- | --- |
| **JS 宿主互操作** | `defexternal`、`js-cast` / `try-js-cast`、`try-js`、`JsObject`、`JsNullish<T>`、`js-await`、`:ffi :js`（`:refer` 精确匹配 JS 导出名） | [JS Interop](features/js-interop.md) · [双端指南](targets-js-wasi.md) |
| **WASI HTTP / WIT 组件** | `defwasm-import`、`defwasm-export`、WIT `resource` 句柄（`own<T>`/`borrow<T>`）、`HttpRequest`/`HttpResponse`、`ReadableByteStream` | [WASI HTTP](installation/wasi-http.md) · [WASM Component 边界](installation/wasm-component-boundary.md) |
| **Native Rust C ABI** | `&call-dylib-edn`、`&call-dylib-edn-fn`、`ffi:task`、`ffi:response` | [Rust FFI 绑定](installation/ffi-bindings.md) |
