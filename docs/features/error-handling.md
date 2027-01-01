---
title: "错误处理与 Result 契约"
scope: "core"
kind: "guide"
category: "features"
aliases:
  - "error handling"
  - "result"
  - "try raise"
  - "exception handling"
  - "errors"
---

# 错误处理与 `Result` 契约

Calcit 将错误明确分为两层：**可恢复的业务/解析/IO 失败使用名义枚举 `Result<T, E>`（或 `Option<T>`）表达并在类型中传递，不可恢复的程序缺陷与契约违反使用 `raise` / `unreachable!` / `todo!` / `assert` 立即终止（在 WASM/WASI 中 trap）**。

在 WASI server 与 WASM 目标以及 `--static-core` 模式下，业务代码中的 `try` 异常处理已经退役：用户命名空间中的 `try` 在预处理期即报 `E_REMOVED_SYNTAX`（`--static-core` 报 `E_STATIC_CORE_BOUNDARY`，WASM/WASI 后端对非用户豁免路径中的可达 `try` 报 `E_WASM_TARGET`），引导按场景迁移至 `Result<T, E>` + `let?` / `match`（业务错误）、`try-js`（JS 宿主异常）或 `:expect-trap`（trap 测试）。

## 速览

- **返回可恢复失败**：`Result :ok value` / `Result :err error`、`ensure ok? err`（布尔守卫转 `Result Unit E`）
- **早返回流水线宏**：`let?`（串联 `Result<T, E>`，支持 `:let` / `:some` / `:when` 零分配守卫）、`let-some?`（串联 `Option<T>`）
- **分支处理与链式组合**：`match`、`.map`、`.map-err`、`.and-then`、`.or-else`、`.unwrap-or`、`.unwrap-or-else`、`.unwrap`
- **Option / Result 双向桥接**：`Option` 提供 `.ok-or` / `.ok-or-else` / `.unwrap-or-else`；`Result` 提供 `.ok` / `.err`
- **自定义结构化错误**：定义领域错误 `defenum`，并作为 `Result T MyError` 的错误类型参数
- **不可恢复缺陷**：`raise |reason`、`unreachable! "|why impossible"`、`todo! "|pending work"`
- **WASI/WASM 边界**：不使用 `try` 恢复异常，统一传递 `Result<T, E>`；不可恢复失败直接 trap

## 可恢复错误：`Result<T, E>`

当失败属于正常控制流的一部分——例如用户输入格式错误、JSON / Cirru EDN 解析失败、数值范围超限、路径缺失、环境变量或文件读写失败——函数应返回 `Result<T, E>`（仅表示值缺失时使用 `Option<T>`），而不是依赖 `raise` + `try`。

```cirru
let
    safe-div $ the (Fn Number Number $ -> (Result Number String))
      fn (a b)
        if (= b 0)
          Result :err |division-by-zero
          Result :ok (/ a b)
    render $ the (Fn (Result Number String) $ -> String)
      fn (res)
        match res
          (:ok value) (str "|ok: " value)
          (:err message) (str "|err: " message)
  assert= "|ok: 5" $ render (safe-div 10 2)
  assert= "|err: division-by-zero" $ render (safe-div 10 0)
```

`Result` 提供常用的值语义组合方法，可把解码、校验与默认值回退串联为线性数据流，在 native、JavaScript 与 WASM/WASI 下具有一致语义：

```cirru
let
    parse-positive-int $ the (Fn String $ -> (Result Number String))
      fn (text)
        -> text
          .parse-float
          .and-then $ fn (value)
            if (and (> value 0) (= value (floor value)))
              Result :ok value
              Result :err |expected-positive-integer
          .map $ fn (n) (* n 10)
          .map-err $ fn (err) (str "|invalid: " err)
  assert= (Result :ok 40) (parse-positive-int |4)
  assert= true $ .err? (parse-positive-int |-2)
  assert= 0 $ .unwrap-or (parse-positive-int |bad) 0
```

配合 `ensure`、`let?`（含 `:some` / `:when` / `:let` 零分配守卫子句）与 `let-some?`，以及 `Option` ↔ `Result` 桥接与展平方法（`.ok-or`、`.ok-or-else`、`.unwrap-or-else`、`.ok`、`.err`、`.flatten`），可以无闭包、线性地组织多步校验流水线：

```cirru
let
    lookup-port $ the (Fn (Map Tag String) $ -> (Result Number String))
      fn (cfg)
        let?
            :some raw (cfg .get :port) |missing-port
            parsed $ parse-float raw
            :when (> parsed 0) |non-positive-port
            _ $ ensure (< parsed 65536) |port-out-of-range
            :let port parsed
          Result :ok port
    extract-port $ the (Fn (Map Tag String) $ -> (Option Number))
      fn (cfg)
        let-some?
            p $ (lookup-port cfg) .ok
            _ $ if (< p 65536) (Some true) None
          Some p
  assert= (Result :ok 8080)
    lookup-port $ {} (:port |8080)
  assert= (Result :err |missing-port)
    lookup-port $ {} (:host |localhost)
  assert= (Result :err |non-positive-port)
    lookup-port $ {} (:port |-1)
  assert= (Result :err |port-out-of-range)
    lookup-port $ {} (:port |70000)
  assert= (Some 8080)
    extract-port $ {} (:port |8080)
  assert= 42
    (the (Option Number) None) .unwrap-or-else $ fn () 42
  assert= (Some 7)
    .flatten $ Some (Some 7)
  assert= (Result :ok 7)
    .flatten $ the (Result (Result Number String) String)
      Result :ok $ the (Result Number String) (Result :ok 7)
```

需要区分错误类别以便上层分流（如 HTTP 状态码映射或重试策略）时，应定义名义错误枚举而不是把一切错误编码成非结构化字符串：

```cirru
defenum ParseError
  :empty
  :negative Number
  :syntax String

let
    parse-port $ the (Fn String $ -> (Result Number ParseError))
      fn (raw)
        if (blank? raw)
          Result :err (ParseError :empty)
          match (.parse-float raw)
            (:err msg) (Result :err (ParseError :syntax msg))
            (:ok n)
              if (<= n 0)
                Result :err (ParseError :negative n)
                Result :ok n
  assert= (Result :ok 8080) (parse-port |8080)
  assert= (Result :err (ParseError :empty)) (parse-port "|  ")
```

## 标准库中的可恢复边界

core 中与服务端和边界解码相关的 API 已直接提供 `Result` / `Option` 契约，不隐藏内部 `try`：

| 场景 | 推荐入口 | 返回契约 |
| --- | --- | --- |
| 浮点数解析 | `parse-float` / `String .parse-float` | `Result Number String` |
| JSON 文本解析 | `json:parse` | `Result JsonValue String`（闭合 AST，可直接 `match` 或配合 `try-decode-map-as` 收窄） |
| 闭合 Cirru EDN 解析 / 解码 | `edn:parse`、`try-parse-cirru-edn-as text Type` | `Result EdnValue String` / `Result T String` |
| 开放值闭合解码 | `try-decode-map-as value Type` | `Result T String` |
| 受检 Struct 边界解包 / 更新 | `try-struct->map`、`try-struct-assoc` | `Option (Map Tag Dynamic)` / `Result S String` |
| JS 宿主异常捕获（`:features :js-ffi`） | `try-js` | `Result T String` |
| Cirru 源码 / 列表解析（native / JS） | `try-parse-cirru`、`try-parse-cirru-list` | `Result<..., String>` |
| 深层容器路径读取（已于 `0.65.0` 移除，报 `E_REMOVED_CORE_FUNCTION`） | `defstruct` + `(:field value)` 或 `.get` + `match` | `Option<V>` / 名义字段类型 |
| 集合索引 / 环境变量 / 按行读取 stdin | `get`、`first`、`last`、`nth`、`get-env`、`read-stdin-line` | `Option T` |
| 文件与目录操作 | `FsPath .read-text`、`.read-bytes`、`.read-dir`、`.walk-dir`、`.write-text!`、`.write-bytes!`、`.create-dir-all!`、`.remove-file!`、`.rename!`、`read-stdin-text` | `Result<..., String>` |

闭合解码的目标可以是 `deftype` 别名，包括已填入类型参数的泛型别名，或绑定到此类类型的类型槽。解码仍按展开后的类型检查实际值；未绑定泛型和递归别名不会成为开放的 `Dynamic`。`try-decode-map-as` 的运行时解码支持 native 和 JS，WASM 暂不支持。

## 不可恢复失败：`raise`、`unreachable!`、`todo!` 与 `assert`

只有在违反前置条件、出现逻辑不变量破坏或进入不可达分支时，才使用 `raise` 或控制流标记终止执行（效果等同于 Rust 的 `panic!`）：

- **`raise value`**：终止当前执行并报告错误；native 抛出 effect 错误，JavaScript 抛出 `Error`，WASM/WASI 触发运行时 trap。`case` 缺少匹配分支、`non-nil!` 遇到 `nil` 也属于不可恢复失败。
- **`unreachable! [message]`**：标记静态实现上逻辑不可达的分支（如 `match` 兜底分支）。类型为 `Never`，不污染 `match` 分支合并推断；传入非 `String` 报 `E_FN_ARG_TYPE_MISMATCH`。运行时到达则报告所在定义与消息，在 WASM/WASI 中 trap。
- **`todo! [message]`**：标记尚未完成的实现脚手架，接收零或一个静态字符串。静态预处理会报 `E_TODO` 提示补全，避免误把“未完成”当作业务 `raise`；运行时到达则在 native/JS 抛出 TODO 错误，在 WASM/WASI 中 trap。
- **`assert` / `assert=`**：检查必须为 `Bool` 的条件（#2881 起 `assert` 条件非 `Bool` 静态报 `E_NON_BOOL_CONDITION`）或两值相等，失败时中止运行，并在测试门禁中作为断言失败暴露。

```cirru.no-check
defn validate-order (order)
  todo! "|implement order validation"
```

```cirru.no-check
defn shape-area (shape)
  match shape
    (:circle r) (* 3.14 r r)
    (:square w) (* w w)
    _ $ unreachable! "|Shape only has :circle and :square"
```

每个内建 Proc 的失败类别（`total`、`result` 或 `raises` 及其条件）可通过 `calcit query def` 查看，详见[查询命令](../run/query.md)。

## `try` 在 WASI/WASM 的退役边界与兼容规则

- **WASI server / WASM 与 `--static-core` 退役**：`try` 在 `calcit wasm`、`calcit wasi` 与 `--static-core` 中已退役：用户命名空间代码在预处理阶段即报 `E_REMOVED_SYNTAX`（`--static-core` 下报 `E_STATIC_CORE_BOUNDARY`），核心/测试豁免路径在 WASM/WASI 后端若触达 `try` 则报 `E_WASM_TARGET`，提示将可恢复分支改写为 `Result :ok` / `Result :err` + `let?` / `match`，并将真正不可恢复的不变量失败保留给 `raise` trap（测试侧用 `:expect-trap` 验证）。
- **用户代码编译期错误（`E_REMOVED_SYNTAX`）**：自 `0.65.0` 起，在普通用户命名空间（`calcit.core`、`calcit.test` 及 definition `:tests` 之外）书写 `try` 会在编译期直接报 `E_REMOVED_SYNTAX`：业务可恢复错误改用 `Result<T, E>` + `let?` / `match`，JS 宿主异常改用 `try-js`（配合 `:features :js-ffi`），预期运行时 trap 测试改用 definition `:tests` 的 `:expect-trap`。
- **核心库零隐藏 `try`**：`calcit.core` 自身已移除 `try`（包括 `try-parse-*` 与 `try-read-dir` / `.walk-dir`）。这消除了这些函数对异常捕获的隐式依赖；动态 Cirru 解析和递归目录读取仍受 WASM/WASI 能力限制。WASI 的 `try-read-dir` 支持非递归读取，递归请求返回含 `E_WASM_CAPABILITY` 的 `Result :err`；直接使用 `.walk-dir` 在编译时报告此限制。`calcit.test/throws?` 与 `is-throws` 保留为 native/JS 的断言异常捕获辅助。
- **历史 `try` 语法说明（仅 `calcit.core` / `calcit.test` / `:tests` 内部保留）**：`try body handler` 的处理器是一个单参数函数（接收错误消息 `String`），普通用户代码自 `0.65.0` 起不再允许调用（报 `E_REMOVED_SYNTAX`）：

```cirru
let
    safe-wrap $ the (Fn Number Number $ -> (Result Number String))
      fn (a b)
        try
          Result :ok
            if (= b 0) (raise |division-by-zero) (/ a b)
          fn (message) (Result :err message)
  assert= (Result :ok 5) (safe-wrap 10 2)
  assert= (Result :err |division-by-zero) (safe-wrap 10 0)
```

### `try` 的类型推断（仅 native / JS）

`try` 合并正常表达式与错误处理器的返回类型。错误处理器接收归一化后的 `String`；未标注的匿名函数可从此处获得参数类型，返回类型由函数体独立推断。正常分支直接 `raise` 时只采用处理器类型；处理器直接 `raise` 时只保留正常分支类型。`Option` 与 `Result` 构造分支使用名义分支合流规则。

```cirru
let
    result $ try (Result :ok 7)
      fn (message) (Result :err message)
  assert-type result $ Result Number String
```

## 限制

- WASI 与 WASM 目标不支持任何形式的可恢复异常捕获（用户代码报 `E_REMOVED_SYNTAX`，豁免路径在 WASM/WASI 后端报 `E_WASM_TARGET`），调用旧测试断言 `throws?` / `is-throws` 或含 `try` 的定义仅限 native 与 JavaScript。
- 变参 `try` handler 仅可通过自身的 `fn-type :rest 'String` 描述错误列表，`List<String>` 与固定参数尾部省略 `Option` 的规则也仅作用于 native 与 JavaScript。
- `try` 的 `Dynamic` 返回值仍需在消费者边界通过 `try-decode-map-as` 或类型谓词提供证明，且不会向处理器授予 `:js-ffi` 权限。
- 已有业务代码中借助 `raise` + `try` 表达的异常流不会自动提供 `calcit fix` 一键改写规则，需结合接口返回契约人工重构为 `Result<T, E>`。

## 相关文档

- [枚举与 Result/Option](enums.md)
- [WASM 支持矩阵](../installation/wasm-support.md)
- [静态分析与类型证明](static-analysis.md)
- [项目升级手册](../run/upgrade.md)
