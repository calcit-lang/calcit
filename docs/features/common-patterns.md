---
title: "Common Patterns"
summary: "实用编程模式：集合管道、Option/Result 错误处理、嵌套 Map 更新、字符串处理、Ref 显式状态更新、受检文件 I/O 与异构/开放类型边界模式"
scope: "core"
kind: "guide"
category: "features"
aliases:
  - "common recipes"
  - "pattern examples"
  - "common tasks"
  - "常见模式"
---

# 常见编程模式 (Common Patterns)

本页汇总日常业务开发中高频使用的纯函数数据管道、错误处理、Ref 显式状态更新与受检 I/O 代码模板。

## 1. 集合流水线（`->` + `Foldable`）、分组与提前终止（`fold-while`）

使用 `->` 串联 `.filter`、`.map` 与 `Foldable` 统一方法 `.foldl`（同时适用于 `List`、`Set`、`Map` 与 `Option`），并用 `(the Type expr)` 标注空容器或闭包签名：

```cirru
let
    even-squares $ -> (range 10)
      .filter $ fn (n)
        = 0 $ &number:rem n 2
      .map $ fn (n) (&* n n)
    sum-even-squares $ even-squares .foldl 0 $ fn (acc x) (&+ acc x)
    by-len $ group-by ([] |go |rust |js |calcit)
      fn (w) (w .len)
    first-over-50 $ fold-while (range 20) 0 $ fn (acc x)
      let
          next $ &+ acc x
        if (> next 50) (ControlFlow :break next) (ControlFlow :continue next)
  assert= ([] 0 4 16 36 64) even-squares
  assert= 120 sum-even-squares
  assert= ([] |go |js)
    .unwrap-or (by-len .get 2) (the (List String) $ [])
  assert= 55 first-over-50
```

## 2. `Result` 与 `Option` 组合校验（`let?` + `ensure`）

用 `Option` 表达可选查找，用 `Result` 表达带原因的业务校验失败，配合 `let?`（`:some` / `:when` / `:let`）与 `ensure` 保持零异常控制流：

```cirru
defstruct User (:id String) (:age Number)

let
    find-adult-age $ the (Fn (List User) String $ -> (Result Number String))
      fn (users target-id)
        let?
            :some u (find users $ fn (item) (= (:id item) target-id)) |user-not-found
            :when (>= (:age u) 18) |underage
            _ $ ensure (< (:age u) 150) |invalid-age
          Result :ok $ :age u
    roster $ [] (User :id |u1 :age 24) (User :id |u2 :age 15)
  assert= (Result :ok 24) (find-adult-age roster |u1)
  assert= (Result :err |underage) (find-adult-age roster |u2)
  assert= (Result :err |user-not-found) (find-adult-age roster |u9)
```

## 3. 嵌套结构深路径更新（`assoc-path` / `update-path`）与 `Option` 值过滤

固定字段数据优先使用名义 `defstruct`，深层嵌套结构（`defstruct` + `Map` + `List`）直接用编译期宏 `update-path` 与 `assoc-path` 展开为静态类型的嵌套 `update` / `assoc`（动态深路径门面 `get-in`/`assoc-in`/`update-in`/`dissoc-in` 已移除）：

```cirru
defstruct ServiceState (:metrics (Map Tag (List Number)))

let
    state $ ServiceState :metrics ({} (:hits ([] 10 20)))
    state2 $ update-path state (:metrics :hits 0) $ fn (n) (&+ n 5)
    state3 $ assoc-path state2 (:metrics :hits 1) 99
    raw-opts $ the (Map Tag (Option Number))
      {}
        :a $ Some 1
        :b None
        :c $ Some 3
    compact-opts $ filter-map-kv raw-opts $ fn (k v)
      match v
        (:some n) (MapEntryDecision :keep k n)
        (:none) (MapEntryDecision :drop)
  assert= (Some ([] 15 99)) ((:metrics state3) .get :hits)
  assert=
    {} (:a 1) (:c 3)
    , compact-opts
```

## 4. 字符串切分、搜索与安全数值解析

```cirru
let
    parts $ .split |host:8080:tls |:
    lines $ split-lines "|line-1\nline-2"
    pos $ |hello-calcit .find-index |calcit
    num-res $ |3.14 .parse-float
  assert= ([] |host |8080 |tls) parts
  assert= 2 $ lines .len
  assert= (Some 6) pos
  assert= (Result :ok 3.14) num-res
```

## 5. `Ref` 局部状态与显式更新记录

`Ref<T>` 通过 `deref`（或 `@`）读取、通过 `reset!` / `swap!` 更新；需要同步记录变更历史时，使用显式更新函数完成状态写入与投影：

```cirru
let
    counter $ ref 0
    history $ ref $ assert-type ([]) (List Number)
    update-counter! $ the (Fn Number (-> Unit))
      fn (next)
        reset! counter next
        swap! history $ fn (xs) (xs .append next)
        , &unit
  update-counter! $ inc (deref counter)
  update-counter! 10
  swap! counter inc
  assert= 11 $ deref counter
  assert= ([] 1 10) (deref history)
```

## 6. 尾递归循环（`loop` / `recur`）、纯归约推导（`for-fold` / `for-list`）与数值截断（`clamp`）

需要显式控制多累加器状态机时使用 `loop` / `recur`；对区间或序列做声明式纯归约与列表推导时，直接使用 `for-fold`（支持单/多累加器、`:range`、`List` / `Set` / `Map` / `Tuple` 序列迭代与解构、`:let`、`:when`、`:while` 与嵌套循环）与 `for-list`：

```cirru
let
    fib $ the (Fn Number $ -> Number)
      fn (n)
        loop
            a 0
            b 1
            rem n
          if (<= rem 0) a $ recur b (&+ a b) (&- rem 1)
    clamp $ the (Fn Number Number Number $ -> Number)
      fn (x lo hi)
        -> x (&max lo) (&min hi)
    odd-sum $ for-fold (acc 0) ((i (:range 1 10)) (:when (= 1 (&number:rem i 2))))
      &+ acc i
    pairs $ for-list ((x ([] 1 2)) (y ([] 10 20)))
      &+ x y
  assert= 55 $ fib 10
  assert= 100 $ clamp 240 0 100
  assert= 25 odd-sum
  assert= ([] 11 21 12 22) pairs
```

## 6.5 结构化解构（`let` / `fn`）与嵌套 `match` / `:when` 守卫

`let` 绑定与 `fn` 形参支持列表位置解构 `([] a b & rest)` 与名义 `defstruct` 字段解构 `({} f1 f2)`；`match` 支持嵌套 Enum、Tuple、名义 Struct、字面量子模式与 `(pattern (:when guard) body)` 守卫（嵌套枚举变体覆盖完整时无需额外 `_`）：

```cirru
defstruct Point (:x Number) (:y Number)

let
    ([] a b) ([] 10 20)
    ({} x y) (Point :x 3 :y 4)
    add-pt $ the (Fn Point (-> Number))
      fn (({} x y)) (&+ x y)
    classify $ the (Fn (Result (Option Number) String) (-> String))
      fn (r)
        match r
          (:ok (:some n)) (:when (> n 10)) |big
          (:ok (:some _)) |small
          (:ok (:none)) |empty
          (:err msg) msg
  assert= 30 (&+ a b)
  assert= 7 (&+ x y)
  assert= 7 (add-pt (Point :x 3 :y 4))
  assert= |big (classify (Result :ok (Some 42)))
  assert= |small (classify (Result :ok (Some 3)))
  assert= |empty (classify (Result :ok None))
```

## 7. 受检文件读写（`FsPath`）

`fs:path` 构造名义 `FsPath`；`.exists?` 返回 `Bool`，`.read-text`、`.write-text!`、`.read-bytes`、`.write-bytes!`、`.create-dir-all!`、`.remove-file!`、`.rename!`、`.read-dir`、`.walk-dir` 统一返回 `Result`（均标记 `:io` 效应）：

```cirru.no-run
let
    target $ fs:path |tmp/note.txt
  .and-then (target .write-text! "|hello\n")
    fn (_u) (target .read-text)
```

## 8. 异构组合与开放类型边界模式

在静态核心（Native / JS / WASM）下，容器、名义联合与存在类型各有明确的运行期表示边界；遇到泛型结构扩展、位置异构序列、显式 `nil` 存档或类型擦除缓存时，按以下规范模式收敛，无需引入 `Dynamic` 或隐式类型放宽。

### 8.1 泛型 `Map` 追加已知类型字段（名义 `defstruct` / 带标签 `defenum`）

Calcit 的无标签联合 `defunion` 要求各成员具有互不重叠的运行期种类，且不接受类型变量（对未知类型参数 `T` 声明无标签联合会报 `E_UNION_CONTRACT`，因为 `T` 在实例化后可能与 `List Number` 等具体类型重叠）。要在保留泛型字典 `Map Tag T` 的同时携带已知类型的附加字段：

- **分离字段（优先）**：用泛型 `defstruct` 把同构 `Map Tag T` 与已知附加字段拆成独立槽位；
- **同图混存**：若两者必须存放在同一张 `Map` 中，用带标签的 `defenum` 显式区分条目变体。

```cirru
defstruct SpaceConfig (:generics T) (:fields (Map Tag T)) (:brush (List Number))
defenum SpaceEntry (:generics T) (:field T) (:brush (List Number))

let
    cfg $ SpaceConfig :fields ({} (:color |red)) :brush ([] 1 2 3)
    entries $ assert-type
      {}
        :color $ SpaceEntry :field |red
        :brush $ SpaceEntry :brush ([] 1 2 3)
      Map Tag (SpaceEntry String)
  assert= ([] 1 2 3) (:brush cfg)
  assert= (Some (SpaceEntry :field |red)) (entries .get :color)
```

### 8.2 定长位置异构序列与有限异构列表拼接

`List<T>` 保持同构元素类型，以保证 WASM 线性内存布局与 Perceus 引用计数推导一致：

- **定长位置异构数据**（如 `[Number, T]`、`[String, String, Tag]`）：使用定长 `Tuple`（配合 `let[]` 解构），或使用具名 `defstruct` 为各位置提供字段名；
- **拼接两种已知类型的列表**（`List A` 与 `List B`）：用闭合 `defenum`（携带各自标签变体）或先声明具名非泛型 `defunion`（见 [Unions](unions.md)），让两份数据处于同一闭合元素类型后再调用 `.concat`。

```cirru
defstruct IndexedEntry (:generics T) (:index Number) (:value T)
defenum MixedBlock (:text String) (:code Number)
defunion InlineAtom String Number

let
    pair $ assert-type ([] 0 :ready) (Tuple Number Tag)
    triad $ assert-type ([] |title |/posts :ok) (Tuple String String Tag)
    entry $ IndexedEntry :index 1 :value |ok
    blocks-a $ assert-type ([] (MixedBlock :text |hi)) (List MixedBlock)
    blocks-b $ assert-type ([] (MixedBlock :code 42)) (List MixedBlock)
    atoms-a $ assert-type ([] |hi) (List InlineAtom)
    atoms-b $ assert-type ([] 42) (List InlineAtom)
    merged-enums $ blocks-a .concat blocks-b
    merged-unions $ atoms-a .concat atoms-b
  let[] (idx tag) pair
    assert= 0 idx
    assert= :ready tag
  let[] (_title path _status) triad
    assert= |/posts path
  assert= 1 (:index entry)
  assert= 2 (merged-enums .len)
  assert= 2 (merged-unions .len)
```

### 8.3 含显式 `nil` 的递归旧存档与开放键 `Map` 查询

`defunion` 不允许 `Nil` 成员（`E_UNION_CONTRACT`），且 `Map<K, V>` 的 `.get` 严格校验键类型 `K`：

- **含显式 `nil` 的历史存档**：对可缺省字段声明 `Option<T>`，在边界用 `edn:parse`（或 `json:parse`）配合 `try-decode-map-as` / `try-parse-cirru-edn-as` 将 `nil` 统一还原为 `None`；若需原样保留包含显式 `nil` 的任意嵌套存档树，使用闭合 `EdnValue` 或 `JsonValue`（详见 [Cirru EDN](../data/edn.md)）；
- **开放键 `Map` 查询**：在入口将已知键规范化为 `Map Tag V`（或 `Map String V`）后再 `.get :time` 获取 `Option V`；若必须直接读取未规范化的开放 EDN 映射，先解析为 `EdnValue`，再以 `(EdnValue :tag |time)` 检索并解码。

```cirru
defstruct SlideState (:keep String) (:panel (Option String))

let
    raw-wire "|{} (:keep |present) (:panel nil)"
    decoded $ match (edn:parse raw-wire)
      (:ok doc) (try-decode-map-as doc SlideState)
      (:err msg) (Result :err msg)
    msg-wire "|{} (:time 1234) (:extra |note)"
    raw-msg $ edn:parse msg-wire
  assert= (Result :ok (SlideState :keep |present :panel None)) decoded
  match raw-msg
    (:ok ev)
      match ev
        (:map m)
          assert= (Some (EdnValue :number 1234)) (m .get (EdnValue :tag |time))
        _ $ raise |expected-map
    (:err msg) (raise msg)
```

### 8.4 类型擦除异构缓存（单态 `any:box`/`any:downcast` 与 `:erased-cache` 边界）

`any:box` 与 `any:downcast` 在预处理期绑定编译期规范类型标识 `CompiledAnyTypeId`（类型键与哈希），泛型在运行期会被擦除，因此在带自由类型变量的函数体（例如 `Fn F (-> Any) (:generics F)`）中直接调用 `any:box` 会报 `E_ANY_OPEN_TYPE`。两条规范路径如下：

- **路径 A — 单态调用点或 `defmacro` 展开 `any:box` + `any:downcast`（零 `unsafe-coerce`，推荐）**：在调用点类型已单态化处（或通过展开到调用点的 `defmacro`）将值装箱进 `Map Tag Any`（或异构槽位），读取时用 `any:downcast boxed TargetType` 还原为 `Option TargetType`；同签名函数闭包经 `any:box` 装箱后也可用 `&hash` 分桶与 `&=` 比较身份：

```cirru
let
    inc-fn $ the (Fn Number (-> Number))
      fn (n) (&+ n 1)
    inc-fn-2 $ the (Fn Number (-> Number))
      fn (n) (&+ n 2)
    cache $ assert-type
      {}
        :count $ any:box 42
        :label $ any:box |memo
        :cb $ any:box inc-fn
      Map Tag Any
    restored-count $ .and-then (cache .get :count) $ fn (b) (any:downcast b Number)
    restored-cb $ .and-then (cache .get :cb) $ fn (b) (any:downcast b (Fn Number (-> Number)))
    wrong-type $ .and-then (cache .get :count) $ fn (b) (any:downcast b String)
    b1a $ any:box inc-fn
    b1b $ any:box inc-fn
    b2 $ any:box inc-fn-2
  assert= (Some 42) restored-count
  assert= None wrong-type
  assert= true (&= b1a b1b)
  assert= false (&= b1a b2)
  assert= (&hash b1a) (&hash b1b)
  match restored-cb
    (:some f) (assert= 11 (f 10))
    (:none) (raise |expected-fn)
```

若库接口希望向调用方隐藏 `any:box`/`any:downcast`，可将包装逻辑写成在调用点单态展开的 `defmacro`（Snapshot 中需为 `defmacro` 配置 `Macro` `:schema`）：

```cirru.no-check
;; Snapshot :schema -> quote $ Macro Syntax Syntax Syntax (-> (Expr Dynamic))
defmacro cache-put (cache k v)
  quasiquote $ ~cache .assoc ~k (any:box ~v)

defmacro cache-get (cache k target-type)
  quasiquote $ match (~cache .get ~k)
    (:some boxed) (any:downcast boxed ~target-type)
    (:none) None
```

- **路径 B — 隔离的 `(:features :erased-cache)` 恢复适配器**：当单个运行期多态 `Fn` 必须封装内部擦除缓存表时，将类型恢复收敛到最小适配器，并在其结构化 `Fn` schema 上声明 `(:features :erased-cache)`，使该词法作用域内的 `unsafe-coerce` 免于报 `E_UNSCOPED_UNSAFE_COERCE`（参见 [Typed Core JS 与应用边界](js-interop.md)）：

```cirru
let
    restore-number $ the (Fn Dynamic (-> Number) (:features :erased-cache))
      fn (raw) (unsafe-coerce raw Number)
  assert= 42 (restore-number (the Dynamic 42))
```

## 限制

- `FsPath` 文本/字节读写与目录/路径操作（`.exists?`、`.read-text`、`.write-text!`、`.read-bytes`、`.write-bytes!`、`.create-dir-all!`、`.remove-file!`、`.rename!`、`.read-dir`）在 Native、Node JS 与 WASI 0.3 Command（preopen 目录内文件读写上限 4 MiB）均受支持；浏览器 JS 不提供文件系统目录遍历。
- `defunion` 仅支持具名非泛型闭合类型，且要求各展开成员具有不同的运行时种类。
- `(:features :erased-cache)` 仅放行词法范围内的 `unsafe-coerce` 而不授予 `:js-ffi` 权限；在项目默认 `:dynamic :error` 门禁下，使用 `Dynamic` / `unsafe-coerce` 的过渡适配器仍受显式开放边界约束，且不可用于 `--static-core` 或 WASM 目标。
