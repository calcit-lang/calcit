---
title: "Macros"
summary: "Calcit 编译期宏与严格布尔条件：defmacro、quasiquote、gensym、展开调试与静态检查"
scope: "core"
kind: "guide"
category: "features"
aliases:
  - "defmacro"
  - "macro expansion"
  - "quote"
  - "宏"
---

# 编译期宏与布尔控制流 (Macros)

Calcit 宏在预处理阶段将 Cirru 语法树转换为核心语言表达式，**展开后的代码同样接受完整的静态类型检查**；但各目标后端自身的限制仍然适用（例如 WASI / Native / JS 对宿主 FFI 与动态边界的约束），因此并非所有合法宏展开都能不加改动地同时编译到 Native、JS 与 WASI。

## 快速速查 (Quick Recipes)

- **定义宏**：`defmacro my-macro (a & body) ...`
- **准引用模板**：`quasiquote`、`~expr`（单节点插值）、`~@xs`（列表展开插值）
- **卫生临时变量**：`gensym |tmp`、`with-gensyms (a b) ...`
- **早返回组合宏**：`let?`（`Result<T, E>`，支持 `:let`/`:some`/`:when`）、`let-some?`（`Option<T>`）
- **结构化解构与纯归约推导宏**：`let` / `fn` 支持 `([] ...)` 与 `({} ...)` 解构；`for-fold` / `for-list` 支持 `:range`、序列迭代（`List` / `Set` / `Map` / `Tuple`）、`:let`/`:when`/`:while` 与嵌套循环
- **短类型与闭包标注宏**：`(the Type expr)`（标量、空容器、`Option`/`Result`、闭包 `(Fn ... (:generics ...))` 与异步 `Async`）
- **编译期深路径更新宏**：`(assoc-path root (s1 s2 ...) v)`、`(update-path root (s1 s2 ...) f)`
- **编译期资源内嵌**：`include-text |assets/hello.txt`（静态 `String`）、`include-bytes |assets/data.bin`（静态 `Buffer`）
- **展开调试**：`macroexpand`（单步展开）、`macroexpand-all`（完全展开）

## 1. 严格布尔条件、短路求值与分支选择（`match` vs `cond`）

`if`、`when`、`when-not`、`if-not`、`cond`、`and`、`or` 在编译期与运行期均强制要求条件类型为 `Bool`（传数字、字符串、`nil` 或 `Dynamic` 报 `E_NON_BOOL_CONDITION`；传 `Option` 条件报 `Option` 相关的 `E_NIL_LITERAL_FORBIDDEN`、`E_ENUM_CONTRACT` 或 `E_NON_BOOL_CONDITION`）：

- 两参数 `if cond then` 当 `cond` 为 `true` 时返回 `then` 分支值，当 `cond` 为 `false` 且缺少 `else` 分支时返回 `&unit`（用在值位置会报 `E_NIL_LITERAL_FORBIDDEN`）；`when` 与 `when-not` 始终返回 `&unit`（`Unit`），需要可选业务值请显式构造并统一分支返回 `Option`。
- 默认值回退请使用 `Option .unwrap-or` 或 `match`，不要用 `or` 拼接非布尔值。
- **优先使用 `match`**：`match` 统一支持名义枚举、嵌套模式、守卫条件 `(:when guard)` 与字面量（`:tag`、`|str`、`number`、`bool`、`_`）分派；`cond` 仅用于多谓词或区间类布尔条件（且必须以 `true <fallback>` 结尾），不要用 `cond (= x ...)` 做单值等值分派。

```cirru
do
  assert= |yes $ if true |yes |no
  assert= false $ and (> 2 5) true
  assert= true $ or false $ = 1 1
  assert= 42 $ .unwrap-or
    assert-type None $ Option Number
    , 42
```

## 2. 编写卫生宏（`quasiquote` + `with-gensyms`）

对宏参数求值结果需要复用多次时，务必使用 `gensym` 或 `with-gensyms` 绑定局部临时变量，防止重复求值与变量名捕获：

```cirru.no-check
defmacro double-eval-safe (expr)
  with-gensyms (v)
    quasiquote $ let
          ~v ~expr
      &+ ~v ~v

defmacro unless-zero (num-expr & body)
  with-gensyms (n)
    quasiquote $ let
          ~n ~num-expr
      if (= ~n 0) &unit $ do ~@body
```

宏签名元数据规范详见 [MacroSignature](../MacroSignature.md)。

## 3. 早返回绑定宏（`let?` 与 `let-some?`）

`let?` 与 `let-some?` 在编译期展开为嵌套 `match` 与卫生 `&let`（错误变量通过 `gensym` 生成，不引入额外闭包或堆分配），并保持各绑定右侧单次求值、`_` 通配绑定及多表达式函数体顺序执行：

- **`let?`（`Result<T, E>` 流水线）**：顺序单次求值每个绑定子句，最终主体返回同错误类型 `E` 的 `Result`，支持四种形式：
  - `(name res-expr)`：解包 `Result :ok`，遇到 `(:err e)` 立即短路返回 `(Result :err e)`；
  - `(:let name plain-expr)`：直接绑定纯值，不解包；
  - `(:some name opt-expr err-expr)`：解包 `Option :some`，遇到 `(:none)` 短路返回 `(Result :err err-expr)`（成功时不求值 `err-expr`）；
  - `(:when cond-expr err-expr)`：布尔守卫，条件为 `false` 时短路返回 `(Result :err err-expr)`（为 `true` 时不求值 `err-expr`）。
- **`let-some?`（`Option<T>` 流水线）**：每个绑定表达式均须返回 `Option<T>`，最终主体返回 `Option<R>`。任一步遇到 `(:none)` 立即短路返回 `None`。
- **Static Core 与 WASI 兼容性**：两者展开后只包含 `Static Core` 的 `match`、`if`、字面构造器与 `&let`，可直接通过 `--static-core` 与 `calcit wasi` 编译，适合替代已退役的运行时 `try`。

```cirru
let
    build-greeting $ the (Fn (Map Tag String) $ -> (Result String String))
      fn (cfg)
        let?
            :some name (cfg .get :name) |missing-name
            :when (> (.len name) 1) |too-short
            :some raw-score (cfg .get :score) |missing-score
            score $ parse-float raw-score
            :let label $ str name |: score
          Result :ok label
    pick-pair $ the (Fn (Map Tag Number) $ -> (Option Number))
      fn (m)
        let-some?
            a $ m .get :a
            _ $ m .get :ok
            b $ m .get :b
          Some $ &+ a b
  assert= (Result :ok |Ada:95)
    build-greeting $ {} (:name |Ada) (:score |95)
  assert= (Result :err |too-short)
    build-greeting $ {} (:name |A) (:score |bad)
  assert= (Result :err |missing-name)
    build-greeting $ {} (:score |95)
  assert= (Some 7)
    pick-pair $ {} (:a 3) (:ok 1) (:b 4)
  assert= None
    pick-pair $ {} (:a 3) (:b 4)
```

## 4. 统一短类型标注宏 `the` 与编译期路径宏 `assoc-path` / `update-path`

### `(the Type expr)`

`the` 统一表达值类型标注、闭包签名与异步标记：

- 标量、空容器、`Option`/`Result` 与闭包签名 `(the (Fn ... (:generics ...)) $ fn (x) ...)` 展开为 `(assert-type expr Type)`，由预处理器将预期类型与 `:generics` 词法类型参数双向传播至表达式与闭包内部；
- 当 `Type` 为 `Async` 且 `expr` 为未携带 `fn-type` 的 `(fn (args...) body...)` 时，直接展开为 `(fn args (fn-type Async) body...)`。

```cirru
let
    zero $ the Int64 0
    names $ the (List String) $ []
    maybe-n $ the (Option Number) None
    inc1 $ the
      Fn Number $ -> Number
      fn (x) (&+ x 1)
    id-fn $ the
      Fn T (-> T) (:generics T)
      fn (x) x
  assert= 0 zero
  assert= 0 (names .len)
  assert= None maybe-n
  assert= 42 (inc1 41)
  assert= |ok (id-fn |ok)
```

### `let` / `fn` 结构化解构与 `for-fold` / `for-list`

`let` 绑定与 `fn` 形参直接支持 `([] a b)`（`Tuple` / `List`）与 `({} field1 field2)`（名义 `Struct`）解构；`for-fold` 与 `for-list` 在编译期展开为不可变尾递归 `loop`/`recur` 与 `foldl`，支持单/多累加器、`(:range n)` / `(:range start end)` / `(:range start end step)`、序列 `(x xs)`（通过 `.to-list` 统一支持 `List` / `Set` / `Map` / `Tuple`，如在 `Map` 上直接解构 `([] k v)`）、`(:let ...)`、`(:when pred)`、`(:while pred)` 与多层嵌套：

```cirru
defstruct Item (:name String) (:price Number)

let
    ({} name price) (Item :name |book :price 30)
    sum-pair $ the (Fn (Tuple Number Number) $ -> Number)
      fn (([] a b)) (&+ a b)
    total $ for-fold ((sum 0) (cnt 0)) ((i (:range 1 6)) (:when (> i 2)))
      [] (&+ sum i) (&+ cnt 1)
    map-sum $ for-fold (acc 0) ((([] _k v) ({} (:a 10) (:b 20))))
      &+ acc v
    evens $ for-list ((i (:range 0 8)) (:when (= 0 (&number:rem i 2))))
      , i
  assert= |book name
  assert= 30 price
  assert= 7 $ sum-pair $ [] 3 4
  assert= ([] 12 3) total
  assert= 30 map-sum
  assert= ([] 0 2 4 6) evens
```

### `(assoc-path root (s1 s2 ...) v)` 与 `(update-path root (s1 s2 ...) f)`

两者在编译期按非空路径列表 `(s1 s2 ...)` 递归展开为嵌套 `update` / `assoc` 调用，每一步都保留接收者的名义字段类型与容器元素类型，可无缝组合 `defstruct` 字段、`Map` 键与 `List` 索引：

```cirru
defstruct Metrics (:buckets (Map Tag (List Number)))

let
    state $ Metrics :buckets ({} (:fast ([] 10 20)))
    bumped $ update-path state (:buckets :fast 1) $ fn (n) (&+ n 5)
    replaced $ assoc-path bumped (:buckets :fast 0) 99
  assert= (Some ([] 99 25)) ((:buckets replaced) .get :fast)
```

## 5. 宏纯净边界与展开来源诊断

Calcit 将 `defmacro` 约束为确定性的编译期 AST 改写器，而非任意宿主脚本入口：

- **禁止编译期副作用（`E_MACRO_CAPABILITY`）**：在非 `calcit.core` / `calcit.internal` 的 `defmacro` 编译期执行体中，调用宿主写入、环境/时钟/随机源、标准输入、进程退出、全局可变状态修改或 JS/Native FFI（`write-file`、`fs-path:write-text!`、`fs-path:write-bytes!`、`quit!`、`get-env`、`unix-time-ms`、`monotonic-time-ms`、`secure-random-bytes`、`read-stdin-text`、`reset!`、`swap!`、`defref` 等）会在预处理期直接报 `E_MACRO_CAPABILITY`。
- **区分运行期模板与编译期求值**：`quote` 与 `quasiquote` 中的模板代码用于生成运行期 AST，允许包含 `write-file` 等运行期调用；但 `quasiquote` 内部的 `~` / `~@` 反引用表达式会在宏展开期求值，仍受纯度检查约束。
- **禁止编译期文件读取（`E_MACRO_CAPABILITY`）**：自 `0.65.0` 起，在非 `calcit.core` / `calcit.internal` 的 `defmacro` 编译期执行体中调用 `read-file`、`fs-path:read-text` 或 `fs-path:read-bytes`（含 `.read-text` / `.read-bytes` 方法形式及 `quasiquote` 内的 `~` / `~@` 反引用表达式）会在预处理期直接报编译错误 `E_MACRO_CAPABILITY`（原 `0.64.x` 的非阻断提示 `W_MACRO_IMPURE_READ_FILE` 已升级退役），请迁移至编译期静态资源加载（`include-text` / `include-bytes`）。
- **宏展开来源诊断**：当用户宏调用不满足 `MacroSignature` 实参数量或 `Syntax` 形状（`E_MACRO_CONTRACT`），或在宏展开求值、展开结果契约校验及静态检查阶段产生错误时，诊断会自动定位到调用点并附带来源信息 `expanded from macro \`<ns>/<macro>\` at <call-site>`。
- **确定性调用点宏展开缓存**：`CalcitMacro` 在构造期一次性预算宏体结构摘要、签名摘要与纯度特征；对于未声明 `:capabilities` 且不含非纯调用的 `defmacro`，编译器在 watch 模式下按调用点与实参语法复用展开结果（含 `gensym` 序列位置校验与增量推进），程序定义重载或变更时自动清空缓存。可通过 `calcit --macro-metrics` 观测缓存命中统计。

## 6. 编译期内容内嵌（`include-text` 与 `include-bytes`）

`include-text` 与 `include-bytes` 是编译期受控特殊形式（类似 Rust 的 `include_str!` / `include_bytes!`），在预处理阶段将项目根目录下的相对路径文件直接展开为静态字面量：

- `(include-text |relative/path.txt)`：按 UTF-8 读取文件并展开为静态 `String` 字面量；文件非有效 UTF-8 或无法读取时报 `E_INCLUDE_RESOURCE`。
- `(include-bytes |relative/path.bin)`：按原始字节读取文件并展开为静态 `Buffer` 字面量；文件不存在或无法读取时报 `E_INCLUDE_RESOURCE`。
- **路径契约**：路径参数接收相对项目根目录的静态字符串字面量，在预处理期完成路径校验与文件读取（非法路径报 `E_INCLUDE_RESOURCE`）。
- **全后端零运行期 IO**：两者在预处理期即展开为普通 `String` / `Buffer` 字面量，生成结果可直接运行在 **Native (`TypedProgram`)**、**Typed Core JS** 与 **Perceus WASM/WASI** 上，无需运行期文件系统权限或宿主导入；同时编译器会记录所有被内嵌的文件路径，watch 模式修改内嵌文件时自动失效缓存并重新编译。

```cirru.no-check
defn load-embedded-assets ()
  let
      greeting $ include-text |assets/greeting.txt
      magic $ include-bytes |assets/magic.bin
    + (.len greeting) (&buffer:count magic)
```

## 7. CLI 展开调试

排查嵌套宏展开链时，用 `macroexpand` 或 `macroexpand-all` 配合 `format-to-cirru` 查看最终 AST：

```bash
calcit eval 'println $ format-to-cirru $ macroexpand-all $ quote $ let ((a 1) (b 2)) (&+ a b)'
```

## 限制

- 宏仅在编译预处理期作为确定性 AST 改写器运行，不允许在宏执行体中进行文件写入、环境/时钟读取、全局状态变更或宿主 FFI 调用。
- 仅用于包装固定值转换的简单逻辑请优先编写带类型签名的 `defn`，保留更直接的调用栈与错误信息。
- `include-text` 与 `include-bytes` 的路径参数必须是静态字符串字面量，不支持动态变量或运行时表达式（报 `E_INCLUDE_RESOURCE`）。
- `include-text` 与 `include-bytes` 不允许空路径、绝对路径或通过 `..` 与符号链接逃逸项目根目录（报 `E_INCLUDE_RESOURCE`）。
