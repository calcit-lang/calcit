---
title: "Static Portable Core（静态可移植核心）"
summary: "界定跨 Native、Typed Core JS 与 WASI 通用的静态可移植核心边界、--static-core 与 analyze typed-ir 双目标就绪审计及 query layer 分层"
scope: "core"
kind: "spec"
category: "features"
aliases:
  - "static core"
  - "static portable core"
  - "portable core"
  - "typed-ir"
  - "静态核心"
  - "静态可移植核心"
entry_for:
  - "--static-core"
  - "E_STATIC_CORE_BOUNDARY"
  - "analyze typed-ir"
id: core/features/static-portable-core
parent: core/features
related:
  - core/features/effects
  - core/features/js-interop
  - core/features/api-roles
  - core/run/query
---

# Static Portable Core（静态可移植核心）

`Static Portable Core` 是 Calcit 跨 **Native（Rust）**、**Browser / Node JavaScript（`calcit js`）** 与 **WASI / WASM（`calcit wasi` / `calcit wasm`）** 三端通用的纯静态核心子集。将领域模型、协议契约、校验器与纯算法隔离在 Static Core 命名空间中，可以同时满足 Browser JS 与 WASI 目标约束，并在编译期拦截宿主绑定或未收口动态语义。

## 1. 六层架构归属（`layer`）

`calcit query def` 与 `calcit query context` 在 `--format edn`（`:layer`）、`--format json`（`layer`）及 human 输出（`- Layer: ...`）中显式标注每个定义与内建原语的归属层级：

| 层级标识 | 含义 | 代表能力 |
| --- | --- | --- |
| `static-core` | 跨三端通用的静态核心与受控可移植能力 | `defstruct` / `defenum` / `defunion` / `deftype` / `Tuple`、`Option<T>` / `Result<T, E>`、`deftrait` / `defimpl`、`(Dyn Trait)` / `Any`（`any:box`/`any:downcast`）、不可变 `List`/`Map`/`Set`/`Buffer`、闭合编解码（`edn:parse`、`json:parse`、`try-parse-cirru-edn-as`、`try-decode-map-as`、`encode-map-as`）、显式 `:state` / `:io` 能力标注 |
| `dynamic-boundary` | 显式弱类型、`(:open ...)` 边界与运行时反射边界 | `Dynamic`、`AnyFn`/`AnyStruct`、`(:open :decode)` / `(:open :reflect)` / `(:open :host)`、`unsafe-coerce`、`struct-match`、`try-struct->map`、`list?`/`nil?` 等运行时谓词、`::`/`%::`、`to-tag`/`turn-symbol`、`&inspect-*`、裸 `nil` |
| `js-ffi-boundary` | 浏览器 / Node JavaScript 宿主互操作边界 | `defexternal`、`js-cast`、`try-js-cast`、`JsObject`、`JsNullish<T>`、`JsString`、`js-string`、`JsCallable`、`js-callable`、`js-nullish?`、`js/*`、`.-`/`.!`/`.?-`/`.?!`、`to-js-data`、`to-calcit-data`、`js-array`、`&js-object`、`:features :js-ffi`、`:ffi :target :browser/:node` |
| `wasi-host-boundary` | WASI / WASM Component 宿主边界 | `defwasm-import`、`defwasm-export`、`ReadableByteStream`、`FsPath`、`read-stdin-text`、`read-stdin-line`、`get-args`、`get-env`、`env-map`、`cwd`、`stdin-tty?`、`stdout-tty?`、`wait-ms`、`secure-random-bytes`、`:ffi :target :wasm` |
| `compile-time-macro` | 仅在预处理展开的编译期宏与语法形式 | `defmacro`、`quasiquote`、`~`、`~@`、`gensym`、`quote`、`the`、`assert-type`、`assert-traits`、`fn-type`、`macroexpand*` |
| `native-ffi-boundary` | Native Rust C ABI 动态库宿主边界 | `FfiResource`、`FfiTask`、`FfiResponse`、`ffi:task`、`ffi:response`、`&call-dylib-edn`、`:ffi :target :native` |

查询示例：

```bash
calcit query def calcit.core/Option --format edn
calcit query context calcit.core/to-js-data --format edn
calcit query def app.domain/validate-order --summary --format edn
```

## 2. Static Core 包含集与禁止集

在 Static Core 命名空间中，以下代码可以通过统一静态检查并在三端保持一致语义：

```cirru
defenum Currency (:usd) (:cny)
defenum OrderError $ :non-positive

let
    check-amount $ the (Fn Number Currency $ -> (Result Number OrderError))
      fn (amount currency)
        match currency
          (:usd)
            if (> amount 0) (Result :ok amount)
              Result :err $ OrderError :non-positive
          (:cny)
            if (> amount 0) (Result :ok amount)
              Result :err $ OrderError :non-positive
  assert= (Result :ok 100)
    check-amount 100 $ Currency :usd
  assert=
    Result :err $ OrderError :non-positive
    check-amount 0 $ Currency :cny
```

`--static-core` 会在编译期以 `E_STATIC_CORE_BOUNDARY` 拦截以下构造：

1. **宿主绑定原语与类型**：所有 `js-ffi-boundary`（`js/*`、`js-cast`、`JsObject`、`JsNullish`、`JsString`、`to-js-data`、`to-calcit-data`、`:features :js-ffi`、`:ffi :target :browser/:node`）、`wasi-host-boundary`（`defwasm-import`、`defwasm-export`、`ReadableByteStream`、`FsPath`、`read-stdin-text`、`read-stdin-line`、`get-args`、`get-env`、`env-map`、`cwd`、`stdin-tty?`、`stdout-tty?`、`wait-ms`、`secure-random-bytes`、`:ffi :target :wasm`）以及 `native-ffi-boundary`（`FfiResource`、`ffi:task`、`ffi:response`、`&call-dylib-edn`、`:ffi :target :native`）。
2. **未收口的 `Dynamic`、弱类型与不可成环/不可哈希构造**：用户级 `unsafe-coerce`、签名/字段/变体/`deftype` 中的 `Dynamic`、`AnyFn`/`AnyStruct`（即使带有 `(:open ...)` 标注）、裸 `nil` / 隐式 `Nullable(_, Inferred)`、动态构造 `::`/`%::`、`to-tag`/`turn-symbol`、未标注 `Ref` schema 的 `defref`、函数/闭包作为 `Map` 键或 `Set` 元素（`E_FN_ARG_TYPE_MISMATCH`），以及 `Ref<T>` 中的可成环负载（`E_SCHEMA_DEF_MISMATCH`，`RefSafe` 无环校验在 `--static-core`、`calcit wasm`、`calcit wasi` 下执行）。注：旧开放解析器 `json-parse`/`try-parse-json`/`parse-cirru-edn`/`try-parse-cirru-edn` 与 `type-of`/`struct?`/`turn-tag` 已在 `0.62.0` 物理移除（`E_REMOVED_CORE_FUNCTION`）；`(:open :cache)`、`AnyEnum` 与非顶层名义声明已在 `0.63.0` 移除。
3. **运行时反射与跨端差异原语**：`struct-match`、`&inspect-type`、`&get-def-doc`、`&get-def-schema`、运行时类型谓词（`list?`、`map?`、`string?`、`nil?`、`non-nil?` 等，即使声明 `(:open :reflect)`）、`macroexpand*`、未在宏展开中消除的运行时 `quote`/`quasiquote`、`&get-os`、`&get-calcit-backend`、`format-to-cirru` / `format-to-lisp` 及遗留抛错文件接口 `read-file`/`write-file`/`read-dir`（用户侧 `try` 与运行时 `eval` 已分别在 `0.65.0`、`0.68.0` 物理退役并报 `E_REMOVED_SYNTAX`）。

未配置 `:feature-policy (:dynamic ...)` 的入口默认按 `:dynamic :error` 检查，在编译期以 `E_DYNAMIC_BOUNDARY_REQUIRED` 拦截未隔离在 `:js-ffi` 或 `(:open ...)` 边界内的弱类型。已有入口需要分阶段收口时，可显式配置 `:feature-policy (:dynamic :warn)`（输出 `W_DYNAMIC_BOUNDARY_REQUIRED`）或 `:allow` 过渡后再切换为 `:error`；无状态 WASI / wasmCloud v2 入口可同时开启 `:feature-policy (:global-state :error)`、`(:trap :error)` 与 `(:ambient-io :error)`，分别禁止顶层 `defref` / 全局状态读写、易触发运行时 trap 的调用以及环境隐式宿主 I/O（详见 [能力效应边界](effects.md)）。

## 3. 使用 `--check-only --static-core` 与 `analyze typed-ir` 验证共享核心及 Typed Core JS 就绪度

对共享业务/契约命名空间运行表层静态核心检查时，不需要入口声明 `:target`：

```bash
# 验证单个共享契约命名空间（同时满足 Browser JS 与 WASI 约束）
calcit calcit.cirru --check-only --ns app.domain --static-core --format edn

# 验证整个入口或项目全部定义
calcit calcit.cirru --check-only --static-core
calcit calcit.cirru --check-only --all-defs --static-core --format edn
```

当需要将项目降级到统一 Typed Core IR、检验 Core Lint 独立类型证明与 Perceus 引用计数/原地复用统计，或评估命名空间对 Typed Core JS（`calcit js` 默认后端）与 WASI 的就绪度时，运行 `calcit analyze typed-ir`：

```bash
# 对纯静态核心命名空间执行严格门禁（零 Dynamic、零 Opaque、零 :js-ffi 边界）
calcit calcit.cirru analyze typed-ir --ns app.domain --strict --format edn

# 大项目快速查看总定义数、两类目标就绪计数、阻断分类与 Perceus RC 复用摘要（省略逐定义明细）
calcit calcit.cirru analyze typed-ir --summary-only --format edn

# 检查含 :js-ffi 适配层的完整应用是否满足 Typed Core JS 切换条件
calcit calcit.cirru analyze typed-ir --format edn
```

`analyze typed-ir` 在 `--format edn`（及人类可读 / `--format json`）输出中区分两类后端目标就绪状态，并为每条发现附带 `:remedy` 修复指引；传入 `--summary-only` 时保留 `:summary`（`:total-definitions`、`:portable-ready-definitions`、`:js-target-ready-definitions` 与按 `Dynamic` / `Opaque` / `:js-ffi` / `wasm-import` / Core Lint / Perceus 分类的 `:blockers` 计数）、优化与 Perceus RC 复用汇总，同时省略逐定义明细列表，且 `--strict` 退出码语义与全量模式一致：

| 报告字段（EDN） | 适用目标 | 判定规则 |
| --- | --- | --- |
| `:portable-ready` | 跨 Native / Typed Core JS / WASI 共享静态核心（`--strict` 退出码依据） | 静态核心 IR 审计零发现（无 `Dynamic`、无 `Opaque`、无 `JsHostBoundary`）、Core Lint 零错误、Perceus 校验通过 |
| `:js-target-ready` | Typed Core JS 后端（`calcit <entry> js`） | 零 `Dynamic` 泄漏、零 `Opaque` 节点、不含 `defwasm-import`、无阻塞性 Core Lint 错误（`:blocking-error-count` 为 `0`）、Perceus 校验通过，且所有 `JsHostBoundary` 均经定义级 `:features :js-ffi`（或 `:features $ [] :js-ffi`）或入口 `:feature-policy (:js-ffi :allow)` 授权 |

当共享核心模块混入宿主代码时，`:audit` 的 `:js-host-boundary` 条目会提示将宿主调用下沉到 `:js-ffi` 适配命名空间；当适配层或业务层仍残留 `Dynamic` 或 `Opaque` 时，`:js-target` 的 `:findings` 与 `:core-lint` 的 `:errors` 会给出补充显式静态 schema、改用封闭存在类型 `Any`（`any:box` / `any:downcast`）或声明 `defexternal` + `try-js-cast` 的具体迁移处方（完整示例见 [JavaScript 宿主互操作](js-interop.md)）。

```cirru
let
    slot-a $ any:box 42
    slot-b $ any:box |portable
  assert= (Option :some 42) (any:downcast slot-a Number)
  assert= None (any:downcast slot-b Number)
```

## 4. 遗留动态特性的分阶段退役路线

Calcit 以静态可移植核心为默认演进方向，历史上保留的动态与隐式用法按“先提供静态替代 → 新入口默认阻断 → 旧项目按规则迁移 → 下一个非 patch 版本移除旧入口”的节奏逐步收敛：

| 遗留动态用法 | 推荐静态核心 / `:js-ffi` 边界写法 | 当前检查与迁移入口 |
| --- | --- | --- |
| `calcit.core/js-*` 等裸名 JS 宿主助手 | 显式调用 `calcit.js/*`（如 `calcit.js/to-js-data`、`calcit.js/js-array`） | Native 与 `--static-core` 均以 `E_REMOVED_CORE_FUNCTION` 拒绝（旧批量规则 `js-ffi-namespace-v1` 已在 0.79.0 退役，旧项目可先用 `0.78.x` 迁移） |
| 裸 `JsObject` 属性读取与宿主子类型试探 | 在 `:js-ffi` 适配层声明 `defexternal`，用 `try-js-cast -> Option<H>` 或 `js-cast` 收窄 | `E_JS_FFI_CONTRACT` 与 `calcit analyze typed-ir` 联合定位 |
| `Dynamic` 容器与开放缓存 `Ref Dynamic` | 闭合名义 `defenum`、对象安全 `(Dyn Trait)` 或封闭存在类型 `Any`（`any:box` / `any:downcast`） | 新入口默认 `:dynamic :error`，`calcit analyze typed-ir` 标记 `dynamic-leakage` |
| `try` 运行时异常捕获 | `Result<T, E>` 配合 `let?` 早返回与 `match`（JS 宿主异常使用 `try-js`） | 用户侧 `try` 已于 `0.65.0` 物理退役（`E_REMOVED_SYNTAX`） |
| `add-watch!` / `remove-watch!` 隐式观察回调 | 显式纯 `updater` 函数与确定性投影（如 Calcium Workflow） | 已在 `0.63.0` 物理移除（`E_REMOVED_CORE_FUNCTION`）；顶层可变状态受 `:state` 与 `:feature-policy (:global-state :error)` 约束 |
| 裸 `nil` 与隐式可空习惯 | `Option<T>` 配合 `let-some?`、`Option :some` / `None`；JS 空值边界使用 `JsNullish<T>` | 严格模式拦截隐式 `nil` 分支，`--static-core` 拒绝裸 `nil` 与 `nil?` |
| 匿名 `::` 构造与动态 `%{}` 记录 | 具名 `defenum` / `defstruct` 直接构造器（如 `Result :ok v`、`Order :id id`） | `--static-core` 拦截匿名 `::` / `%::`；低层 `%{}` / `%::` 仅留给动态 prototype 边界 |

## 限制

- `--static-core` 仅作为冷检查提供，不能与 `--incremental` 组合。
- `calcit.core` 自身内部实现定义不参与 `--static-core` 检查，但在项目代码中调用其宿主、反射或开放 `Dynamic` 入口仍会在调用点被拦截。
- 未声明 `:dynamic` 的入口在默认证明审计下按 `:error` 检查；仅当显式关闭证明审计（`--no-proof-audit` / `CALCIT_PROOF_AUDIT=0`）或配置 `:feature-policy (:dynamic :allow)` 时放宽。
- `calcit analyze typed-ir --strict` 以跨端可移植静态核心（`:portable-ready`）作为非零退出码判据，包含合法 `:js-ffi` 适配器的浏览器或 Node 入口应读取报告中的 `:js-target-ready` 字段确认 Typed Core JS 切换就绪度。
