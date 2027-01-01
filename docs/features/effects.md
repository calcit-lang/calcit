---
title: "Effect Boundaries (:state / :io)"
summary: "函数用 :features :state / :io 声明读写全局 Ref、打印、文件、环境变量与时钟等效果，调用方随之声明；dbg 不计效果，由 entry 的 :dbg 策略控制"
scope: "core"
kind: "reference"
category: "features"
aliases:
  - "effects"
  - ":state"
  - ":io"
  - "dbg"
  - "feature-policy"
id: core/features/effects
parent: core/features
---

# 效果边界：`:state` / `:io`

函数在结构化 `Fn` schema 里用 `:features` 声明自己的效果。读写不是自己创建的 Ref 要声明 `:state`，打印、文件、环境变量、时钟、等待、随机字节和 `quit!` 要声明 `:io`：

```cirru.no-check
:schema $ quote $ Fn (-> Unit) (:features :state :io)
```

已有 `Fn` schema 时用命令补上，不必重写签名：

```bash
calcit edit schema 'app.main/render!' --add-feature state
calcit edit schema 'app.main/render!' --add-feature io
```

## 什么算使用

函数体里“出现即使用”。下面任一项出现在函数体中（包括没有自己显式效果标注的 lambda），函数就需要对应的 feature：

1. 原始操作。`:state`：`deref`、`reset!`、`swap!`、`generate-id!`（旧 `add-watch!` / `remove-watch!` 已在 `0.63.0` 移除并报 `E_REMOVED_CORE_FUNCTION`）。`:io`：`println`、`eprintln`、`echo`、`&display-stack`、`get-env`、`env-map`、`get-args`、`cwd`、`stdin-tty?`、`stdout-tty?`、文件与目录读写、`read-stdin-text`、`read-stdin-line`、`unix-time-ms`、`monotonic-time-ms`、`wait-ms`、`secure-random-bytes`、`quit!`。
2. 调用一个 schema 声明了 `:state` / `:io` 的定义。
3. 把这样的定义当作值传出去，例如 `.map xs log!`。
4. 调用一个类型带 feature 的 `Fn` 参数或局部变量。

因此 `.map`、`foldl`、`&doseq` 等高阶函数不需要改：lambda 的效果算在外层函数上，具名函数在引用处就算。

不算效果的情况：

- 对本函数里用 `ref` 创建的局部 Ref 读写，例如累加器。
- 以 `raise` 结尾的代码块里的 `eprintln`，即失败报告。`assert=` 等断言宏展开后就是这个形状。
- `dbg`，见下文。

用 `(the (Fn ... (:features :io)) $ fn ...)`（或底层 `fn-type`）显式声明了 `:state` / `:io` 的 lambda 按自己的声明检查，创建它不算外层函数的使用，调用它才算。这样一个不打印的渲染函数里可以放一个打印的事件处理函数：

```cirru.no-check
defcomp comp-button ()
  button $ {}
    :on-click $ the (Fn Dynamic DispatchFn (-> Unit) (:features :io))
      fn (e d!)
        println |clicked
```

## `Fn` 类型里的 features

从 0.43.0 起，`Fn` 类型兼容判断比较 `:state` / `:io`：带 `:io` 的函数只能放进同样声明了 `:io` 的 `Fn` 位置，参数、struct 字段、返回值等所有 `Fn` 位置都一样。声明更多效果的位置接受效果更少的函数。

```cirru.no-check
defstruct Handler (:on-click $ Fn Number (-> Unit))

; log! 声明了 :io，放进不带 :io 的字段会报 E_FN_ARG_TYPE_MISMATCH：
; expects type `fn(:number) -> :unit`, but got `fn(:number) -> :unit (:features :io)`
Handler :on-click log!

; 字段声明 :io 后可以存放
defstruct Handler (:on-click $ Fn Number (-> Unit) (:features :io))
```

`map`、`each`、`foldl`、`filter`、`find`、`sort`、`update` 等在返回前就调用回调的 core 高阶函数，回调位置标了 `(:features :pass)`。这样的位置接受任意效果的回调，效果算在传入回调的调用方上：

```cirru.no-check
:schema $ quote $ Fn (List T)
  Fn T (-> U) (:features :pass)
  -> $ List U
  :generics T U
```

- 具名函数在引用处就算（见上文第 3 条）。
- 显式通过 `the` / `fn-type` 声明了效果的 lambda，或类型带 feature 的局部 `Fn`（包括经局部 `each` / `map` 别名、内联 `:pass` lambda、`foldl` / `sort` 等集合高阶特化调用、`where` trait 方法、`&trait-call` 或条件/局部表达式传入的回调），传进 `:pass` 位置时都算外层函数的使用。
- 没有显式效果标注的 lambda 不带 `:state` / `:io`，它的效果本来就算在外层函数上，因此可以放进任何 `Fn` 位置。
- 类型声明为 `(:features :pass)` 的回调参数只能在当前函数内直接调用（含变参展开调用）或继续转发给另一个 `(:features :pass)` 槽位，不能逃逸并保存到不带 `:pass` 的 `Fn` 或 `AnyFn` 字段、参数或返回值中。

项目自己的高阶函数如果也是在返回前调用回调，可以在回调参数上写 `(:features :pass)`。存起来以后再调用的回调（例如保存在结构体中的事件处理函数或定时回调）不要用 `:pass`，应在位置上写出它允许的效果。

除了直接的函数与 proc 调用，下面这些边界同样参与 `:state` / `:io` 检查：

- `Ref` 上的方法调用 `.deref` 与函数形式 `deref` 一样按局部/全局来源区分 `:state`；用户自定义结构体上的纯 `.deref` 方法不受影响。
- 已解析的 `&trait-call`、受 `where` 约束的 trait 方法（含 `:pass` 回调槽位）以及名义类型实例上的具体 `impl` 方法（包含 `FsPath` 的文件/目录方法）。

`:js-ffi` 是词法能力规则：只约束函数自己的函数体，调用 FFI 包装函数不需要声明；嵌套回调与宏生成的局部定义会自动继承外层函数的词法能力（如 `:js-ffi`），无需为每个内联回调重复标注。`:state` / `:io` 描述调用方能观察到的行为，因此不按词法继承，而是由效果检查器向调用方传递。

## entry 策略

entry 的 `:feature-policy` 控制检查强度，取值 `:allow`、`:warn`、`:error`：

```cirru.no-check
:feature-policy $ {} (:state :error) (:io :error) (:dbg :error) (:dynamic :error) (:global-state :error) (:trap :error) (:ambient-io :error)
```

- entry 未写 `:state` / `:io` 时按 `:error`：报 `E_STATE_FEATURE_REQUIRED` / `E_IO_FEATURE_REQUIRED`，检查失败。
- 未写 `:dynamic` 的入口默认按 `:error` 检查，对未隔离在 `:js-ffi` 或 `(:open ...)` 边界内的 `Dynamic` / `AnyFn` / `AnyStruct`、`unsafe-coerce`、`::`/`%::`、`?{}` 与未注解 `defref` 报 `E_DYNAMIC_BOUNDARY_REQUIRED`；遗留项目迁移期可显式设 `:dynamic :warn`（报 `W_DYNAMIC_BOUNDARY_REQUIRED`）或 `:dynamic :allow` 过渡。
- `:global-state` 默认为 `:allow`；设为 `:warn` 时对顶层 `defref` 声明、顶层 `def` 初始化以及读写全局可变状态的函数（含未写 `Fn` schema 的辅助函数、`defwasm-export` 与已声明 `(:features :state)` 的函数）报 `W_GLOBAL_STATE_POLICY`，设为 `:error` 时报 `E_GLOBAL_STATE_POLICY`（函数内通过 `ref` 创建的局部可变引用不受影响），适合 wasmCloud v2 / Kubernetes 等需要水平扩缩容的无状态组件入口。
- `:trap` 默认为 `:allow`；设为 `:warn` 时报 `W_PREPROCESS`，设为 `:error` 时报 `E_STATIC_CORE_BOUNDARY`。开启后会拦截 `raise`、`unreachable!`、`quit!`、`&list:nth`、`&enum:nth`、`option:unwrap`、`result:unwrap`、`&get-raw` 与 `.unwrap` 等易触发运行时 trap 的调用（覆盖普通 `defn`、`defwasm-export` 与未写 `Fn` schema 的辅助函数；编译期 `defmacro` 不受影响），引导无状态服务与 WASI 组件使用返回 `Result<T, E>` 或 `Option<T>` 的全函数（`match` / `let?` / `.get` / `.unwrap-or` / `.unwrap-or-else`）。
- `:ambient-io` 默认为 `:allow`；设为 `:warn` 时报 `W_PREPROCESS`，设为 `:error` 时报 `E_STATIC_CORE_BOUNDARY`。开启后会拦截入口内直接调用环境隐式宿主 I/O（如标准流、文件、时钟、环境变量等 `:io` 原语，覆盖普通 `defn`、`defwasm-export` 与未写 `Fn` schema 的辅助函数），引导云原生无状态组件通过显式 WIT 能力接口获取外部资源。
- 设为 `:warn` 时报对应警告，检查仍然通过；设为 `:allow` 时不检查。
- 同一函数的同一 feature 只报第一处。

```bash
calcit config set feature-policy.state error
calcit config set feature-policy.io error
calcit config set feature-policy.dynamic error
calcit config set feature-policy.global-state error
calcit config set feature-policy.trap error
calcit config set feature-policy.ambient-io error
```

## 批量补声明

`--check-only` 只报告当前缺声明的函数；给它们补上 feature 后，调用它们的函数才会在下一轮报出来。`calcit fix --rule effect-features-v1` 从编译结果一次算到不动点，给所有带 `Fn` schema 的项目函数补齐缺少的 `:state` / `:io`：

```bash
calcit fix --rule effect-features-v1 --format json
calcit fix --rule effect-features-v1 --apply --expect-revision <revision>
```

每条建议的 `origin_chain` 说明原因：`direct-effect` 是函数体自己的操作，`dependency` 是用到的另一个定义。`--ns` / `--def` 只筛选输出的建议，传递关系仍按整个项目计算。规则只添加 feature，不删除已有声明，也不修改 lambda 自己的 `the` / `fn-type` 标注。

## `dbg`

`dbg` 打印表达式的源码和值，原样返回值，不算 `:io`，使用它的函数不需要声明：

```cirru.no-check
let
    total $ dbg $ foldl xs 0 &+
  * total 2
```

发布用的 entry 可以禁止 `dbg`：`:feature-policy` 的 `:dbg` 缺省 `:allow`，`:warn` 报 `W_DBG_IN_ENTRY`，`:error` 报 `E_DBG_IN_ENTRY`。`println` 始终算 `:io`。

## 限制

- 只检查有结构化 `Fn` schema 的定义；没有 schema 的定义（包括 `calcit eval` 片段）不检查。
- `Fn` 类型兼容只比较 `:state` / `:io`（以及 `:pass` 位置），`:js-ffi` 等其他 feature 不参与。
- 类型为 `Dynamic`、裸 `Fn` 的位置或动态接收者上的方法分发，无法静态跟踪其中的函数或方法效果。
- 只检查项目自己的命名空间，依赖模块的诊断不出现在应用的检查结果里。
