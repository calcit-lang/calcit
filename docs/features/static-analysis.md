---
title: "Static Type Analysis"
scope: "core"
kind: "reference"
category: "features"
aliases:
  - "type check"
  - "type warning"
  - "assert-type"
  - "compile-time checks"
  - "weak types"
  - "quality gate"
  - "type baseline"
entry_for:
  - "assert-type"
  - "calcit analyze weak-types"
  - "calcit --check-only --ns"
id: core/features/static-analysis
related:
  - core/run/library-quality
  - core/run/upgrade
---

# Static Type Analysis

Calcit includes a built-in static type analysis system that performs compile-time checks to catch common errors before runtime. This system operates during the preprocessing phase and provides warnings for type mismatches and other potential issues.

## Quick Recipes

- **Assert Type**: `assert-type total Number`
- **Local `fn` Hint**: `hint-fn $ Fn Number (-> Number)`
- **Top-level `defn` Schema**: `calcit edit schema app.main/add --code "quote $ Fn Number Number (-> Number)"`
- **Top-level value Schema**: `calcit edit schema 'app.main/*enabled?' --code "quote $ Ref Bool"`
- **Return Type**: the `(-> T)` clause, e.g. `hint-fn $ Fn Number (-> String)`
- **Compact Hint**: `defn my-fn (x) 'String ...`
- **Check Traits**: `assert-traits x MyTrait`
- **Ignore Warning**: `&core:ignore-type-warning`

## Overview

The static analysis system provides:

- **Type inference** - Automatically infers types from literals and expressions
- **Type annotations** - Optional type hints for function parameters and return values
- **Compile-time warnings** - Catches errors before code execution
- **Completion warnings** - Keeps scaffolded `todo!` paths visible to Agents
- **严格 CI 检查**：默认预处理 warning/error、公开 API 检查与目标后端测试
- **Composable runtime assertions** - `assert-type` and `assert-traits` can validate values at runtime and return original values for chaining

## Static Project Reports

Use the CLI reports when you need to understand type quality without running the application:

```bash
# Coverage by definition; unknown code is reported as none, never as full
calcit analyze weak-types --only coverage --ns app.main

# Preprocess every definition in shared and Node-specific public namespaces
calcit --entry node calcit.cirru --check-only \
  --ns package.shared --ns package.node --format json

# All weak type locations
calcit analyze weak-types --ns app.main

# Deprecated API calls, including the source definition and exact code path
calcit analyze weak-types --only deprecated-call --ns app.main

# 定位 Option→nil 源码写法，附输入类型和直接消费者；不新增诊断或自动改写
calcit analyze weak-types --only option-nil-roundtrip --format edn

# 统计编译后类型仍是 Dynamic 的 let 绑定和 lambda 参数，按来源分类
calcit analyze weak-types --only inferred-dynamic --summary-only

# Reachable unresolved method dispatch, without unrelated warning categories
calcit analyze weak-types --only dynamic-method

# 查看只读的迁移概览
calcit analyze weak-types --only dynamic-method --summary-only --format json

# Focus only on unresolved type debt
calcit analyze weak-types --ns app.main --intent unresolved

# Focus on nil migration debt while excluding declared Unit returns
calcit analyze weak-types --ns app.main --only code-nil --intent unresolved,declared-unit

# Inspect explicitly permitted JS FFI dynamic boundaries
calcit analyze weak-types --ns app.main --intent intentional-js-ffi

# Inventory every explicit unchecked JS FFI assertion with its target schema
calcit analyze weak-types --ns app.main --only unsafe-coerce

# Inspect review-only JS FFI boundary evidence and migration candidates
calcit analyze weak-types --ns app.main --ffi-evidence --format edn

# Review compiler-guided schema, repeated Map-shape, and dispatch candidates
calcit analyze weak-types --ns app.main --schema-evidence --format edn

# Machine-readable definition rows and Snapshot paths
calcit analyze weak-types --only coverage --ns app.main --format json
# Include installed modules when inventorying legacy macro contracts
calcit analyze weak-types --only coverage --deps --format json
calcit analyze weak-types --ns app.main --intent unresolved --format edn
calcit analyze weak-types --only deprecated-call --ns app.main --format json
calcit analyze weak-types --only dynamic-method --format json

# Keep aggregate counts but omit definition rows (especially useful for agents)
calcit analyze weak-types --only coverage --ns app.main --summary-only --format json
calcit analyze weak-types --ns app.main --intent unresolved --summary-only --format edn

# 迁移循环中按 definition revision 复用本地分析结果
calcit analyze weak-types --only coverage --incremental --format json
calcit analyze weak-types --incremental --intent unresolved --format edn

# 复用已成功验证且 dependency closure 未变化的 entry 严格预处理
calcit calcit.cirru --check-only --incremental

# Validate only one definition's examples
calcit analyze check-examples --ns app.main --def calculate-total

# Validate examples that depend on JavaScript-only FFI syntax
calcit analyze check-examples --ns app.main --def 'detect-nodejs?' --js

# Explain one expression using inferred and expected types
calcit query type-at app.main/calculate-total --path code@3.2 --format edn
```

`analyze weak-types` 的 `--only` 接受一组 match kind（`schema-dynamic`、`unresolved-type-slot`、`code-dynamic`、`code-nil`、`unsafe-coerce`，以及需显式选择的 `data-dynamic`），或单独一个视图：`coverage`（逐 definition 类型覆盖，可加 `--coverage-level none,partial,full`）、`dynamic-method`（未解析的动态方法分派）、`deprecated-call`（对 `:deprecated` 定义的调用）、`option-nil-roundtrip`（Option→nil 源码位置、输入类型和直接消费者；`.unwrap-or x nil` 与 `option:unwrap-or x nil` 两种写法都列出）、`inferred-dynamic`（编译后仍是 Dynamic 的局部和 lambda 参数，见下文）。视图与 match kind 不能混用；`dynamic-method` 不接受 `--ns`/`--ns-prefix`，`deprecated-call` 和 `option-nil-roundtrip` 不接受 `--incremental`，这些视图都不接受 `--intent` 和 evidence 选项。原三个视图保留报告的 `command` 名和字段；新视图使用 `command=analyze.weak-types`、`data.view=option-nil-roundtrip`，不改变默认报告。它只查询所选定义的 `:code`，不扫描附带测试/示例或改写任何源码；无法取得输入类型时保留 unknown，顶层 diagnostics 为空，命中不导致非零退出。直接消费者是源码父节点，不是完整数据流或函数调用证明。迁移建议见 [fix 手册](../run/fix.md#缺失值迁移后的-optionnil-定位)。

`inferred-dynamic` 视图编译所选定义，读取编译结果里的绑定节点，列出类型仍是 `Dynamic` 或 `Option Dynamic`（从开放 map 读出的字段）的 `let` 绑定和 lambda 参数，每条带 `type`；定义自身的参数由 schema 决定，归 `schema-dynamic`。源码里没写 `Dynamic` 的位置也会出现在这里，所以它能数出删掉 `hint-fn` 后退回 Dynamic 的参数。每条结果带 `binding`（`let`/`param`）和 `source`：`dynamic-source` 表示值读自已含 Dynamic 的局部（多半来自 Dynamic 参数或其元素），`map-field` 表示 map/record 字段读取，`host-value` 表示 JS 全局、原生方法或宿主字段，`inference-failure` 表示看不到开放输入、编译器没推出类型。例如，内置 `contains?` 和 `empty?` 的通用实现都把接收者方法的返回值绑定为 `result`。接收者类型参数没有声明该方法的返回类型，因此两个绑定都可能归入 `inference-failure`；实现用 `bool?` 检查后才返回。检查具体 Map 或 List 调用时应查看调用表达式，其返回合同为 `Bool`。

来源只看绑定值本身和 lambda 所在调用的其他实参，是粗分类而不是数据流证明；直接调用的 lambda 按其实参取来源，`&let`、`defn`、`if` 等特殊形式下的 lambda 不从兄弟节点取来源。`data.summary` 给出总数、`by_binding`、`by_source` 、宏重建后没有源码坐标的开放绑定数（`unlocated_bindings`，计入总数和分类；详细报告中的 `unlocated_definitions` 按所属定义给出数量，不推测源码路径，`--summary-only` 省略详情）和未能编译的定义数（`uncompiled_definitions`，详情在 `data.uncompiled`），可用于各库“只降不升”门禁；它不接受 `--incremental`、`--intent` 和 evidence 选项，命中不导致非零退出。`weak-types`、各视图和 `query type-at` 都支持 human、EDN 与 JSON；Calcit 自有工作流优先使用 Cirru EDN，对接 JSON-only 工具时再显式选择 JSON。

**统计范围**：`weak-types` 默认只看每个定义自己的 `:schema` 与 `:code` 中的函数签名和代码位置。数据声明（`defstruct` 字段、`defenum` 载荷、`defunion` 成员）里写的 `Dynamic` 不计入默认报告的任何 kind，例如字段 `:style $ quote $ Option (Map Tag Dynamic)` 不会出现在默认报告里。旧写法 `:dynamic` 例外：它仍按 `code-dynamic` 计入默认报告和质量预算（更早的 `:any` 别名已于 0.58.0 物理移除并触发 `E_LEGACY_TYPE_SYNTAX`）。要列出这些位置，显式选择独立 kind `data-dynamic`：

```bash
calcit analyze weak-types --only data-dynamic
calcit analyze weak-types --only data-dynamic --summary-only
```

每条命中给出成员（`data-dynamic:struct-field:<field>`、`data-dynamic:enum-payload:<tag>`、`data-dynamic:union-member:<index>`）和 `code@...` 路径；泛型参数列表如 `([] T)` 不计入。`data-dynamic` 会列出 `Dynamic`、`'Dynamic` 与 `:dynamic` 所有写法，所以旧写法 `:dynamic` 会同时出现在 `code-dynamic` 和 `data-dynamic` 两个 kind 里。`data-dynamic` 不在默认选择里，`--only` 没有写它时报告、`hits:` 行和旧质量预算的计数都不变（#2553），需要把它加入门禁时请单独设定基线。

`--only coverage` 会把裸 `:ref`、`:list`、`:map` 等嵌套 Dynamic slot 记为 partial coverage，并在 `schema_issues` 中返回 `[W_SCHEMA_DYNAMIC]`；未绑定的 `*type-slot` 同样记为 partial 并返回 `[W_UNRESOLVED_TYPE_SLOT]`。严格预处理才负责类型正确性：可达项目函数缺少结构化 root schema 或嵌入式 `Fn` hint 时返回 `E_WHOLE_DYNAMIC_PUBLIC_SCHEMA`；通过程序直接注入且没有结构化 root schema 的 macro 也会被拒绝。Snapshot loader 会更早拒绝旧 runtime `Fn` 或 whole-`Dynamic` macro schema。发布审计使用 `--deps` 检查实际解析的 module artifact。`weak-types --format edn` 只提供迁移定位所需的 kind、definition、path、detail、intent、evidence 与 suggestion；unresolved Dynamic、未绑定 slot、nil/Optional 债务分别产生 `W_DYNAMIC_TYPE_DEBT`、`W_UNRESOLVED_TYPE_SLOT`、`W_NIL_TYPE_DEBT`。声明 `:js-ffi` feature 的 definition 仍标记为明确边界，但 analyzer 不据此改变编译语义。

`weak-types` 及其 `coverage` 视图可显式增加 `--incremental`。`.calcit/analysis-input-cache-v2.cirru` 将主 Snapshot 与每个 direct
module 保存为独立单元，以完整传递源文件的内容 digest、module 请求解析路径和内置 core revision 校验静态分析输入。主项目或
单个模块变化时只重载失效单元，其他模块跳过 Cirru 文件的重复解析与 Snapshot 转换；
`.calcit/analysis-cache-v1.cirru` 再保存按 definition revision 索引的只读结果。两份缓存默认都是 Cirru EDN；JSON 只用于显式
互操作输出。结构化报告的 `data.cache.input` 单独给出输入
缓存的 `status`、`reason`、`entry`、`sources`、`main_reused`、`module_hits`、`module_misses` 与 module 失效原因，同层 `hits`、`misses`
与 `miss_reasons` 描述 definition 结果；
`data.cache.dependency_index` 另行报告编译器解析的 direct dependency index 命中、边数、未解析项，以及本次 changed/affected 数量；
普通文本报告也会输出同一摘要。definition 缓存键包含 Calcit 版本、活动 entry、type slots、feature policy、target 与 definition 的完整持久化
内容。新增或修改 definition 只重算对应条目；失效输入单元会按既有顺序重新合并，但不强制丢弃其他 module 或未变化 definition 的
结果。顶层 `--entry` 会在校验与加载 module 前完成选择，严格模式补入的默认 feature policy 也参与 context revision；切换 entry
不会错误复用另一 entry 的 module 或 definition 结果。entry policy、编译器版本或 definition cache schema 变化会让 definition-local inventory 明确冷启动。input cache 头损坏或
版本不一致时会从源码重载主 Snapshot 和 modules；单个输入单元失效时只重载该单元，有效 definition 结果仍可命中。任何缓存写入
失败都不会改变本次 `weak-types`（含 `coverage` 视图）分析结果，只会报告到 stderr 并跳过对应缓存更新；需要完整 entry
preprocessing 的 `--only dynamic-method --incremental` 会拒绝模块加载失败的不完整 Snapshot，不会返回旧的 warm 诊断。

`--only dynamic-method` 视图也可显式增加 `--incremental`。它会为活动 entry 的 init/reload roots 计算 compiler-resolved dependency closure；
只有闭包内 definition、namespace/schema 依赖、entry policy 与编译器版本均未变化时，才复用上次动态方法诊断并报告
`scope=entry-dependency-closure`、`preprocessing_cached=true`。闭包外的 definition 变化不会强制重跑入口预处理；闭包索引缺失或
未解析时则报告 `bypassed` 并执行完整入口预处理。缓存的是可复核诊断，不是 compiled AST，也不参与类型正确性判断。

直接入口检查可使用 `calcit calcit.cirru --check-only --incremental` 复用同一 dependency closure 证据。只在上一次严格预处理完整成功、
当前 strict/dynamic-method policy 相同且闭包 revision 未变化时才跳过重复预处理；缓存只保存成功标记，不保存 compiled AST，也不缓存
warning 或 error。闭包外 definition 变化允许 warm hit；reachable definition/schema、namespace import、entry type-slot、feature policy、
编译器版本或 core 输入变化会冷启动。模块加载失败、闭包证据缺失或未解析时保守执行正常检查。失败结果不会覆盖上一次成功标记，
因此修复前的下一次调用仍会重新验证。`--keep-going` 继续承担完整结构化诊断收集，不与该成功缓存组合。

`coverage` 视图与普通 `weak-types` 的增量边界仍是静态分析输入加载与无需预处理的 definition-local inventory，
其 `preprocessing_cached` 仍为 `false`。
依赖索引复用 compiler resolver（包括 macro 展开后的引用）并补充闭合 schema 中的限定类型/trait 引用；namespace import 变化会使
该 namespace 的索引条目失效。它会计算反向传递 affected 集合，但现阶段不据此复用 compiled definition，避免在失效正确性尚未由
严格检查验证前让缓存成为类型正确性依据。
`weak-types --schema-evidence` 的编译器/call-site 证据仍按正常路径重新计算，`deprecated-call` 视图与 `quality` 也不宣称命中此缓存；
同时请求 `--schema-evidence --incremental` 时，`cache.input.status` 明确为 `bypassed`。模块加载
失败时输入缓存不会持久化，避免后来出现的模块被旧缓存漏掉。后续阶段会先用该索引验证 schema/import/type-slot 的失效范围，
再扩大需要编译器/call-site 数据的 analyzer 复用，不能把本地 cache 当作类型正确性证明。CI 与最终验收继续保留
不带 `--incremental` 的冷检查。

### 按 target 检查公开定义

`--check-only --ns` 枚举每个精确 `--ns` scope 的顶层定义，在不运行 entry 或 host effect 的情况下严格预处理源码。Calcit 没有独立的 private-export 标记，因此所选 namespace 中的函数、值、macro、struct、enum、trait 和 implementation 都会被检查；可重复传入 `--ns`，组合共享与某个运行目标专属的 namespace。

内置 `calcit.core` 中带 `:builtin` 标签、且代码恰好为 `&runtime-implementation` 占位符的定义没有可预处理的 Calcit 函数体。这些定义在 Snapshot 加载时校验 schema，报告为 `intrinsic`，不伪装成已通过源码预处理；其实现与声明的一致性仍由 builtin 和后端测试负责。若占位符缺少标签、位于项目 namespace，或包含额外代码，仍走普通预处理并显示诊断。core 的其他源码定义继续严格预处理。仓库 CI 使用带 `:target :wasm` 的测试 entry，检查 `calcit.core`、`calcit.test` 和 `calcit.internal`；这不代表其他 target 的后端语义已由该检查证明。

所选 entry 必须声明 `:target :browser`、`:node`、`:native` 或 `:wasm`。没有 `:ffi :target` 的定义视为共享；目标不匹配会在预处理前报告 `E_JS_FFI_TARGET_MISMATCH`。缺失、空、属于依赖但未授权或格式错误的 scope 均失败；只有显式检查已加载依赖 namespace 时才传 `--deps`。普通 `--check-only` 仍保持 entry 可达性语义。

`--check-only --ns` 支持 human、EDN 与 JSON；结构化输出保留 `analyze.check-public` 命令名与 schema version 1，保留 `checked_definition_ids`、完整性与通过状态、诊断、target、耗时和确定性的 scope revision。`definitions_passed` 包含已通过的源码定义与内建占位符；`definitions_source_passed` 和 `definitions_intrinsic` 分开呈现两者。`--summary-only` 只省略逐定义结果，不省略已检查的 ID；CI 可以核实真实覆盖范围。任何源码预处理 warning 或 error 都返回非零。

Strict call preprocessing also reports `E_ERASED_GENERIC_RELATION` when an
argument still contains `Dynamic` at a position tied to another occurrence of
a declared generic. This includes input/output relations such as
`Fn<T>(T) -> T`, homogeneous variadic calls, and nested container or callback
positions. A standalone reviewed `Dynamic` position is not rejected merely
because the same contract declares an unrelated generic. Narrow or validate
the argument before the relational call, or isolate genuinely open behavior in
an adapter whose contract does not claim that relationship.

When the nearest typed operation is statically known, the human diagnostic adds
one bounded Dynamic-origin note. For example, a `Map<K,Dynamic>` lookup names
`calcit.core/get`, its receiver type and source path, then recommends giving the
map value a concrete schema or decoding it at the open boundary. Direct
`Dynamic` arguments keep the concise message. Structured preprocess
diagnostics expose the same deterministic entry in `provenance`; the array is
empty when no reliable origin is available.

For a strict-only release check, load every resolved dependency with `--deps`; loader acceptance proves that no legacy macro schema remains:

```bash
calcit calcit.cirru analyze weak-types --only coverage --deps --summary-only --format json
```

An explicit function schema feature such as `:features $ #{} :js-ffi` classifies dynamic schema/code occurrences as `intentional-js-ffi`. Inside such a `defn`, a schema position whose parameter never appears in a host operation (`.-field`, `.!method`, `js-get`, `js/...`, `new`, `js-cast`, `unsafe-coerce` and the other JavaScript syntax procs), directly or through `let` bindings, is reported as `js-ffi-non-host` instead; the same applies to a return whose tail expressions do not come from a host operation. These are usually Calcit props, states or callbacks that only pass through the adapter. `js-ffi-non-host` is listed under `review_required` in `calcit fix --workflow strict`, and the quality gate counts it like `intentional-js-ffi`, so existing baselines are unchanged. Calls into another adapter, imported JS module functions and external-object methods written as `.method` are not followed. A strict `MacroSignature` classifies `Dynamic` nested specifically inside `Expr<...>` inputs or expansion as `intentional-macro-syntax`: the phase-aware syntax contract remains checked, while the semantic value is deliberately open. Whole-Dynamic macro schemas, `Dynamic` expansions, and `Definition<Dynamic>` remain unresolved. A selected entry binding of `:type-slots` to `Dynamic` stays visible as `intentional-type-slot-dynamic`; it does not count as bound and fails the check with `E_UNBOUND_TYPE_SLOT` since 0.37.0. These intent classes do not hide locations or remove schema-Dynamic coverage inventory; they separate reviewed boundary choices from unresolved type debt. The FFI feature does not classify `nil`, because an FFI capability does not imply that every nullable branch is intentional.

### 解码边界 `:decode-boundary`

把开放数据检查成具体类型的函数，参数必须是 Dynamic，例如：

```cirru.no-check
defn read-coord-key (x)
  hint-fn $ Fn Dynamic (-> CoordKey) (:features :decode-boundary)
  decode-map-as x CoordKey
```

schema 声明 `:features :decode-boundary` 后，`analyze weak-types` 把参数（含 rest 参数）里的 Dynamic 和函数体里的 code-dynamic 归到 `intentional-decode`，不再计入 `unresolved`；位置仍然列出，`--intent intentional-decode` 可以单独查看。质量门禁的 unresolved 计数同样不包括它们，`calcit fix --workflow strict` 把它们列为保留的边界。

这个标记只能用在函数 schema 上：参数里至少有一个位置含 Dynamic，返回类型不含 Dynamic。加载 Snapshot 时检查，不符合时报 `E_DECODE_BOUNDARY_SHAPE`。返回值仍是 Dynamic 的函数没有完成解码，应该先写出具体返回类型。

### 写明理由的开放签名 `(:open …)` 与 `:cases`

`Fn` schema 写了 `(:open :reflect)`、`(:open :decode)`、`(:open :host)`，或 `calcit.core` 里由检查器内建规则决定类型的 `(:open :intrinsic)` 时，签名内部的 schema Dynamic 归到 `intentional-open`，不计入 `unresolved`，不产生 `W_SCHEMA_DYNAMIC`，该定义的 coverage 也不因此降为 partial（旧 `(:open :cache)` 已在 `0.63.0` 移除并报 `E_REMOVED_OPEN_CACHE`）。当函数需要按第 1 个实参（接收者）类型收窄参数与返回值时，可在 `Fn` schema 中声明 `(:cases (Fn …) …)`（对 `calcit.core` 与用户定义同样开放）：调用处优先匹配第一条接收者相符的 case，未匹配或接收者为 `Dynamic` 时回退到外层签名；定义处对所有非 `:open :intrinsic` 的 `defn` 还会按每条 case 绑定形参与泛型，并在 `if` / `cond` 的静态类型谓词（如 `list?`、`string?`、`map?`、`number?`、`nil?` 及其 `not` 组合）上剪除不可达分支，逐条校验函数体与返回值。具体写法见 [类型指南](../type-guidance.md)。

For `code-nil`, the report includes raw `nil` and the legacy `;nil` compatibility marker. Nil and Unit are distinct: only structurally proven return positions in a function declared to return `Unit` are classified as `declared-unit`, and those findings are migration debt because the returned value is still Nil. Intermediate nil values remain unresolved. The explicit `&unit` literal is the canonical Unit value and is not nil debt. Under the default strict diagnostics, a statically Nil return for a declared Unit function fails during preprocessing with `E_NIL_FOR_UNIT`. The core release gate runs `analyze weak-types --only code-nil --intent unresolved,declared-unit` and requires no findings.

`unsafe-coerce` is reported separately as `unsafe-coerce` with the explicit `explicit-unsafe` intent, its exact `code@...` path, and the asserted target schema. JSON occurrence rows add an `evidence` object with the static input form, whether the containing definition declares `:js-ffi`, and whether the namespace follows the `js-ffi.raw.*` adapter convention. This is static source evidence, not a claimed runtime proof of the host value. JSON adds `W_JS_FFI_UNCHECKED_COERCE` whenever the selected scope contains one or more assertions. Keep each assertion in a narrow adapter and cover both accepted and rejected host values with runtime-contract tests.

For one definition, `calcit query context '<ns/def>' --format json` embeds the same distinction in its diagnostics and returns the definition revision together with Snapshot paths.

For one expression, `calcit query type-at '<ns/def>' --path code@... --format json` preprocesses only static program metadata and returns inferred type, expected type, typed bindings, confidence, method candidates, preprocess lowering evidence, and diagnostics. Its v2 `data.lowering` object distinguishes type-selected primitives from ordinary static call resolution and remaining dynamic dispatch. It does not run the application entry. Paths use the same stable Snapshot coordinates returned by structural query commands.

默认 `weak-types`、`coverage` 与 `quality` 只读取静态 Snapshot（`deprecated-call` 见下，仅在含候选方法调用时才预处理对应 definition）：它们加载配置模块与 core metadata，但不预处理或执行 application entry。显式 `weak-types --schema-evidence` 会在内部以非严格诊断模式预处理项目 definition，以复用编译器推断；它仍不执行 entry 或 host effect。`dynamic-method` 视图同样会预处理所选 entry 的 reachable definitions，因为 receiver inference 与 method specialization 属于预处理结果。使用 `--format json` 时，stdout 只包含一个带版本的 JSON envelope，其中包括稳定 scope revision、filters、summary 与 finding/definition rows；启动及命令说明留在 stderr。

`analyze weak-types --only dynamic-method` 只展示 `P_DYNAMIC_METHOD_DISPATCH` 和 `P_DYNAMIC_POSTFIX_METHOD`，普通类型 warning 与 JS FFI 诊断不混入报告。默认范围为项目命名空间，`--deps` 包含可达依赖，`--summary-only` 省略逐项结果。报告不按命中数失败；需要阻断的不安全调用由默认严格预处理诊断负责。通过普通推断、trait 约束或已审阅的 `unsafe-coerce` 边界得到具体 receiver 时，不属于未解析分派。

Under the default strict diagnostics, every unspecialized project method is rejected with
`E_DYNAMIC_METHOD_DISPATCH` or `E_DYNAMIC_POSTFIX_METHOD`. Diagnostics classify
the receiver loss as a missing schema, Dynamic value/callable, nil-joined Dynamic,
unbound generic/type slot, or explicit `:js-ffi` Dynamic boundary. The
Option/Result nominal family additionally names the expected receiver family
and its visible `option:*` / `result:*` helper. The read-only `dynamic-method`
report preprocesses without strict promotion to collect its `P_DYNAMIC_*`
inventory. A concrete inferred type, trait constraint, or external-object trait
remains statically dispatchable and does not trigger this rule. An inferred
nil join (`T?`, from an else-less `if` or a `nil` branch) over Dynamic is the
nil-joined cause, while a nil join over `DynFn` keeps the dynamic-callable cause.

Calling a value whose static type is Dynamic, such as `(x 1)` when `x` has a
Dynamic schema or `((.unwrap-or ...))` from an extra indentation level, reports
`E_DYNAMIC_CALL`: the call fails at runtime unless the value is a function.
Narrow it first with `(if (fn? x) (x 1) ...)`, or give it an `Fn` schema.
Calls whose head a macro builds itself and calls inside `:js-ffi` definitions
are not reported. A macro that moves a caller-written value into head position,
such as `-> 1 f` expanding to `(f 1)`, still reports, because the caller chose
the value being called.

A nil-based test on an Option value is an `E_OPTION_NIL_CHECK` error (blocking
since 0.41.0, #2653): `nil?`, `non-nil?`, `either` (which expands to `nil?`),
or the Option used directly as an `if` / `when` / `or` / `and` condition. `None`
is a value, not nil, so these always take the same branch. Use `.some?` /
`.none?`, `if-let` / `match`, or `.unwrap-or` for a default. It is reported in
project namespaces only and fails the check like `E_OPTION_ERASED_TO_NIL`.
`Result` and application enums still report `E_NOMINAL_ENUM_LEGACY_USE`, which also fails the check.

A direct call to an `option:*` helper (`option:unwrap-or`, `option:map`,
`option:fold` and the rest) in project source is a `E_OPTION_HELPER_CALL`
warning (0.41.0, #2653). The helpers are the implementations behind the Option
methods, so call `.unwrap-or` / `.map` / `.fold` instead. Calls that a core
macro expands to, such as the `option:fold` of `if-let`, are not reported.
`calcit fix --rule core-option-method-v1` rewrites calls whose receiver is a
proven Option.

`%{} Point (:x 1) (:y 2)` in project source, where `Point` names a top-level
`defstruct`, is rejected as `E_LEGACY_DYNAMIC_STYLE` (promoted from
`W_PERCENT_STRUCT_LITERAL` in 0.52.0): use the direct constructor
`Point :x 1 :y 2`, which also fills defaults and `Option :none`, and keep
`%{}` for dynamic prototypes. Local prototypes and `%{} _` remain accepted.
`calcit fix --rule named-struct-constructor-v1` rewrites the rejected calls when
the Struct is defined in the project.

An Option turned back into nil is an `E_OPTION_ERASED_TO_NIL` error (blocking
since 0.36.0, #2124): `.unwrap-or X nil`
or `option:unwrap-or X nil` on a receiver proven to be an Option, and a
`(:none) nil` branch of a `match` on an Option. The signature promises absence
is explicit while the value is again nil-or-T. Keep the Option, choose a
concrete default, or handle both variants with `match`. Like `E_BROAD_TYPE`, it
fails `--check-only`, counts the definition as failed in `--all-defs` / `--ns`
reports, and stops the default proof preflight before a run or JS codegen. An erasure written in
the body of a project macro is reported once at that form in the macro
definition. The error names the call site that expanded it, or the number of
call sites and the first of them; when the body has several such forms, it
gives their number and points at the first. A form written by the caller and
passed through a macro stays on the caller.
Core and dependency macros, JavaScript host arguments, arguments for `JsNullish`
parameters, and tail-return expressions in functions that declare a `JsNullish`
return are not reported. A host or `JsNullish` argument may reach its position
through result branches: an `if` / `match` branch, the tail of a `let` / `do`,
or a macro expansion such as `->`, so `js/f $ if c (.unwrap-or x nil) 0` is
quiet. A call in between consumes the nil first, so `js/f $ str (.unwrap-or x nil)`
still reports, and neither a `:js-ffi` feature nor a `JsNullish` return exempts
business erasures in local binding initializers or other non-tail expressions.

在严格模式下，除 `E_OPTION_NIL_CHECK`、`E_CONSTANT_TRUTHY_CONDITION` 与 `E_OPTION_ERASED_TO_NIL` 外，条件位置、容器哈希、目标 `RefSafe`、`Dynamic` 消费边界与名义声明还启用以下检查：

- **`E_NON_BOOL_CONDITION`**：`if`、`when`、`when-not`、`if-not`、`and`、`or` 的条件必须具有可证明的 `Bool` 类型；`nil`、`Unit`、数字、字符串、`Nullable` 与未收窄的 `Dynamic` 均会被拒绝。
- **`E_NON_HASHABLE_KEY`**：编译期拒绝将函数/闭包（`Fn`/`AnyFn`）作为 `Map` 键或 `Set` 元素（包括 `{}`、`assoc`、`#{}`、`include` 及 `Map`/`Set` 类型注解）；请改用 `Tag`、`String`、`Number` 或名义 `Struct`/`Enum`。
- **`E_REF_CYCLE_UNSAFE`（按目标作用域执行 `RefSafe` 无环校验）**：在无循环收集器的 Perceus RC 目标（`calcit wasm`、`calcit wasi`）以及 `--static-core` 下严格校验 `Ref<T>` 负载无环，拒绝嵌套 `Ref`、闭包 `Fn`/`DynFn`、`Any`、`(Dyn Trait)`、未收窄 `Dynamic` 及含这些字段的名义类型；默认 Native 与 Browser JS 目标允许具名 `Ref<T>` 持有闭包、`Any` 或 `(Dyn Trait)`。
- **`E_LOCAL_NOMINAL_FORBIDDEN`**：禁止在 `defn`/`fn`/`let` 等非顶层位置内联声明 `defstruct`、`defenum`、`defunion` 或 `impl-traits`；所有名义类型与 `defimpl` 必须在命名空间顶层声明。
- **`E_REMOVED_ANONYMOUS_ENUM` / `E_REMOVED_OPEN_CACHE` / `E_REMOVED_TAG_ACCESS`**：`0.63.0` 物理移除开放匿名枚举注解（`AnyEnum` / 裸 `Enum` / `:enum` / `:tuple`）、`(:open :cache)` 与 `Map`/动态接收者上的 `.:field` 简写。
- **`E_WASM_BOUNDARY_DYNAMIC`**：`defwasm-export` 与 `defwasm-import` 的参数、rest 或返回类型声明不得包含 `Dynamic`。
- **非局部 `Fn ... (-> Dynamic)` 调用返回值（`E_CALL_ARGUMENT_UNPROVEN`）**：除标记了 `(:open :intrinsic)` 的底层定义外，非局部 `Fn ... (-> Dynamic)` 调用返回的开放值在传入任何具体类型参数（包括直接调用与经 `let` 绑定传入，如 `&+`、`not` 或具名 `defn`）时，即使在 `CALCIT_PROOF_AUDIT=0` 下也必须先通过解码、`assert-type` 或类型谓词证明具体类型。

When the erased value is only tested by `nil?` or `non-nil?`, the error's hint gives a `match` that keeps every result:
`nil? (.unwrap-or x nil)` becomes `match x ((:some v) (nil? v)) ((:none) true)`.
Because `if` and `or` require proven `Bool` conditions, `if` / `or` over erased `Dynamic` Option payloads and other consumers get no automatic rewrite hint and require an explicit decision by the author.
No hint is given either when `nil?` or `non-nil?` is shadowed by a local or project binding rather than calling `calcit.core`; such a local call also consumes the value, so it is not a result position for the host exemption. For now the report is a
note: `--check-only` lists it and still passes, and it becomes a blocking
warning once the ecosystem libraries have migrated.

Strict project source also rejects hand-written representation primitives with
`E_RAW_PRIMITIVE_IN_TYPED_CODE`: `&get-raw`, `record-get` / `&struct:get`, raw `&%{}`, and
`&struct:nth` without an exact nominal layout/index/tag proof. Prefer public
typed lookup, named Struct field syntax, and `%{}` construction. The check is
evidence based: compiler or reviewed macro lowering, core internals, reusable
`defimpl` access, persisted constructors that name a concrete Struct and contain
every declared field exactly once, and indexed IR with a matching concrete layout
are preserved. Missing, duplicate, or unknown constructor fields do not qualify.

### 分析入口的职责

| 入口 | 当前职责 | 后续收敛方向 |
| --- | --- | --- |
| 默认预处理、`--check-only` | 由同一套类型关系产生 warning/error，决定类型正确性 | 保留为唯一正确性门槛 |
| `weak-types`（含 `coverage` 视图） | 只读定位缺失 schema、开放边界和迁移候选 | 保留确有用户场景的源码定位；不按命中数量阻断编译 |
| `weak-types --only dynamic-method` | 只读查看未能静态分派的方法 | 默认严格诊断负责阻断未证明分派；不再提供数量上限 |
| `quality`、baseline | 旧项目显式选择的迁移预算 | 0.41.0 删除，见 `docs/run/upgrade.md` |
| `--check-only --ns`、`check-examples` | 检查入口可达性无法覆盖的公开定义和示例 | 保留实际验证，不建立第二套类型关系 |
| `call-graph --effects` | 只读列出 State / Transform / Effect；效果只来自 core `:tags`、宿主 proc descriptor tags、core 方法实现表、项目或模块定义自身的效果 `:tags` 与调用图，找不到声明时报告 `unknown` | 不进入函数类型，不阻断编译；规则见仓库 `RFCs/06-15-effects-graph-rfc.md` 第 3.3 节 |

`analyze quality` 与它读取的 baseline 已在 0.41.0 删除（#2655）。类型正确性由默认严格的 `--check-only` 决定，`analyze weak-types` 及其 `coverage`、`deprecated-call` 视图只用来定位迁移项。内置 core 的历史 baseline `config/calcit-core-quality.cirru` 也一并删除；core 的类型正确性由编译器诊断与测试判断，不设 Dynamic 数量阈值。

[`docs/core-dynamic-classification.md`](../core-dynamic-classification.md) 保留逐位置的人工审阅记录：每个 schema-Dynamic 路径标明所属子系统、`migrate` 或 `retain-reviewed` 决策及原因。`yarn check-core-dynamic-classification` 仅检查文档与当前源码是否同步；有意修改契约并审阅后，再运行 `yarn generate-core-dynamic-classification` 更新清单。它不替代编译器的 warning/error，也不以位置数量决定正确性。调用方可见的输出槽位要与 receiver 槽位分开审阅：具有静态类型和字面量路径的 `get-in` 可恢复 `Result<T, PathError>`，具有静态类型的 List/Map/Set `filter` 调用会降级到保持形状的 core 定义；Dynamic receiver、动态路径、Struct 遍历以及不支持的集合能力不能沿用这一较窄结论。历史迁移记录见 [calcit#701](https://github.com/calcit-lang/calcit/issues/701)，optional indexed access 的 bound-slot 正确性另见 [calcit#694](https://github.com/calcit-lang/calcit/issues/694)。

`analyze weak-types --only deprecated-call` scans calls to definitions tagged `:deprecated`. It reports every calling definition and a stable `code@...` path, and includes the target definition's documentation so migrations can be automated without maintaining a second hard-coded legacy API list. Use `--summary-only --format json` for migration gates that only need aggregate counts.

0.31.0 中，List 的单元素 `.add` 改为 `.append`，List / Map / Set 具体接收者的 `.count` 改为 `.len`，FfiTask 的 `.cancel` / `.cancel-with` 改为 `.cancel!` / `.cancel-with!`；旧调用报告 `E_RETIRED_METHOD`。函数 `count`、泛型 `Countable` 约束和名义 `Add` 调用不变，不能按方法词形全局替换。升级前的迁移步骤见[升级指南](../run/upgrade.md#0310-删除已弃用的兼容方法)。

`tag-match` 已从 Calcit 0.14.16 的表层语言移除，统一由原生 `match` 承担具名与匿名 enum 的模式匹配。旧项目应先用 Calcit 0.14.15 执行 `calcit fix --rule tag-match-to-match-v1`。原生 `match` 会把分支结构保留给穷尽性、payload arity、类型与 backend 优化 pass。

### TODO completion warnings

`todo!` is a compiler-known diverging placeholder for code that is intentionally
not implemented yet:

```cirru.no-check
defn load-user (id)
  todo! "|implement user lookup"
```

Each occurrence emits `E_TODO` with the containing namespace, definition, and
structural path. A static String literal is required for the message; invalid
messages or extra arguments are rejected as type/arity errors before codegen;
they do not emit a completion warning. The placeholder is accepted in a
declared return position without manufacturing a return-type mismatch, but the
warning remains a completion-gate failure until the body is implemented.

`raise "|TODO..."` does not emit `E_TODO`, because ordinary exception behavior
and implementation-completion status are separate concerns.

`analyze.weak-types` 的 `schema_version: 9`（0.33.0 起，删除了 `summary.intents.declared-optional`）保留单次共享扫描得到的 kind、intent、definition、path、detail、evidence 与 suggestion，并提供两个显式 opt-in 的证据视图。`--ffi-evidence` 在同一 envelope 的 `data.evidence.ffi_boundaries` 中报告 browser、Node、npm import、WebGPU 与 unknown host 分类、结构路径、nullable/unsafe 证据、静态 caller、精确 schema helper 候选，以及 review-only trait/adapter manifest；每个 boundary 都携带稳定的信息代码 `I_FFI_BOUNDARY_EVIDENCE`。它不执行代码、不写 Snapshot，也不声称第三方契约可信。Cirru EDN 是首选结构化格式，JSON 继续用于互操作。

模块来源沿用 namespace resolver 的 import 合同：`app.lib :as lib` 与 `app.lib :refer $ increment` 是普通 Calcit 引用，单纯调用它们不产生 FFI boundary 或 adapter 候选；字符串模块引用（如 `|node:fs :as fs`）和 JS default import 仍保留宿主来源。混合代码只报告实际宿主操作，`quote` 数据不参与，`quasiquote` 内可执行的 unquote 仍参与。

`--schema-evidence` 复用 `synthesize-schema-v1` 已有的编译器推断和 resolver call-site 证据，在 `data.evidence.schema_candidates` 中给出源码 schema 候选、unresolved slot、受影响调用点以及 `exact`、`usage-derived`、`boundary-unknown`、`conflict` 置信度。重复出现且字段稳定的匿名 Map shape 会进入 `map_shapes`，`match` 中可直接读出的 tag 集合进入 `dispatch`；二者只给出建议名称、字段/variant 和源码路径，不生成声明或改写业务模型。三个信息代码分别为 `I_SCHEMA_CANDIDATE_EVIDENCE`、`I_MAP_SHAPE_CANDIDATE_EVIDENCE` 和 `I_DISPATCH_CANDIDATE_EVIDENCE`。

该开关会在内部以非严格诊断模式预处理项目 definition 来取得现有编译器证据，但不会执行程序。无法预处理的潜在 call-site owner 会记录为 `unavailable-callsite-owners` 并把候选降为 `boundary-unknown`，不会让整个只读 inventory 失败或把残缺证据标成 exact。所有输出均为 `review-required`；只有用户随后显式选择既有 `fix --rule synthesize-schema-v1` 时，完全消除洞的单 definition schema 才可能按原有 revision guard 写回。Map/dispatch 候选不会自动写入，工具也不会替用户决定 Option/Result、默认值、FFI trust 或业务命名。

这些 evidence 不增加 warning 数量或质量预算。未传对应开关时不会执行额外扫描；`--summary-only` 只保留 `data.summary` 中的候选总数，不保留候选详情。候选 helper 仅在 schema 精确相同时给出，并优先排列依赖模块；trait/adapter manifest 始终标记 `review-required`，不得自动插入 `unsafe-coerce`、选择 nullable 业务语义或扩展 Interface IR 生命周期字段。

schema 候选即使没有剩余洞，仍需独立实现证明。返回声明、未证明的断言和强转目标类型不足以授予自动写回；证明不足时保留 `boundary-unknown` 候选及原始编译器证据，不中断其他定义的只读查询。

普通执行、编译和严格检查只依据类型推导产生确定的 warning/error。需要迁移存量代码或盘点开放边界时，显式运行 `calcit analyze weak-types --only schema-dynamic,schema-open,unresolved-type-slot,code-dynamic --intent unresolved --format edn`，按 definition/path 返回源码处理；默认分析也会列出 `:schema` 中的 `AnyFn` / `AnyStruct`（`schema-open`），并在已声明 `(:open :reflect|:decode|:host)` 时标记为 `intentional-open` 且在 `detail` 中附带 `open=<reason>`，从而区分已审阅兼容边界与未解释开放类型（只单独筛查 `Dynamic` 位置时仍可使用 `--only schema-dynamic`）。不要把命中数量解释成类型正确性，也不要围绕数量增加阈值或分类规则。

`code-dynamic` 只定位活动代码中的类型位置：`quote` 与 `quasiquote` 中作为数据保存的 `:dynamic` 不计入结果，`~` / `~@` 展开后重新进入活动代码的表达式仍会定位。此报告不判断类型关系；需要确认能否通过检查时仍以默认严格诊断为准。

只需要 kind/intent 汇总时使用 `--summary-only`；human 输出在汇总后停止，JSON 保留 `data.summary` 与 scope revision，并返回空的 `data.definitions`。`defstruct`、`defenum`、`deftrait`、`defimpl` 使用明确的 definition-kind schema：`StructDef`、`EnumDef`、`Trait`、`Impl`。旧 Snapshot 的 Dynamic root 会在加载时规范化；字段、Enum payload 和方法仍正常进入迁移扫描，但 declaration root 本身不产生 `schema-dynamic` finding。

`check-examples` reports pass/fail and elapsed time without printing the final example value, which can be a very large function, struct, or component tree. Output explicitly produced by an example is still shown. Pass `--js` to compile the generated examples entry and execute it with Node.js; this is intended for definitions whose examples use JavaScript-only FFI syntax such as `exists? js/process`.

## Type Annotations

Types are written as compact type expressions: `quote String`, `quote $ List Number`, `quote $ Fn Number (-> String)`; a single type name in code may also be written `'String`. Lowercase tags such as `:string` and the `:: 'List 'Number` / `{} (:args …)` forms are retired: loading a Snapshot that still uses them fails with `E_LEGACY_TYPE_SYNTAX`, and `calcit edit format` rewrites them. It does not rewrite ordinary tags such as enum variants, struct field keys, or `:kind` values.

### 顶层值的声明与实现

顶层 `def` 的 `:schema` 需要与 initializer 的独立静态类型一致。已知 nominal Struct 不能声明为 Map，Number 不能声明为 String；确定矛盾会在检查和代码生成前报告 `E_SCHEMA_DEF_MISMATCH`，定位到定义的 initializer。修正声明或实际数据转换后再使用类型导向的方法，不用 `assert-type` 或 `unsafe-coerce` 掩盖矛盾。

例如 `def initial-state $ LoginState :username | :password |` 的 schema 应是完整名义类型 `'app.comp.login/LoginState`，不是 `Map<Tag,String>`。顶层 `defenum` 带 `(:impls ...)` 仍返回 `EnumDef`，不是 `Impl`；`Impl` 是顶层 `defimpl` 产生的实现记录。

显式 Dynamic 保存和暂时缺少静态证据仍沿用既有边界政策；这项检查不把缺证据当作确定矛盾，也不会为了推断而执行 initializer。`query type` 从 schema 发现的方法是声明信息，不能替代实现检查。本规则只覆盖不可变 `def`，不等同于 Ref 后续写入的证明。

### Function Parameter Types

Function parameters should be annotated with function schema:

- top-level `defn` / `defmacro`: prefer `:schema`
- local `fn`: use `hint-fn` with compact `Fn` signature（也支持直接展开 `deftype` 定义的函数类型别名，例如 `deftype Handler $ Fn Number (-> String)` 后在局部 `fn` 中写 `hint-fn Handler`）

For namespace-level definitions, `:schema` is stored on the definition entry and is typically edited with `calcit edit schema`, rather than written inline in the function body.

`calcit edit schema` accepts exactly one AST node and therefore requires the CLI code/data boundary: use `quote String` for a type name or `quote $ Ref Bool` for a parameterized type expression. A top-level value backed by `defstruct` or `defenum` names its nominal type the way code does: `Store` when it is defined in the same namespace or brought in with `:refer`, `schema/Store` through an `:as` alias, or the fully qualified `app.schema/Store`, for example `calcit edit schema app.main/store --code "quote Store"` (0.41.0, #2677). The short name resolves in the definition's namespace (a local definition, then `:refer`, then `calcit.core`); `calcit edit schema` rejects a short name that resolves to nothing there, and `calcit edit format` shortens a fully qualified name in a schema when the short spelling resolves to the same definition. The `quote` belongs to CLI transport and is not stored inside `:schema`. Callable payloads use `quote $ Fn …` or `quote $ Macro …`; bare parameterized types such as `Ref` are rejected with a corrective error. Parameterized value schemas use the same type grammar as function arguments, for example `quote $ Ref Bool`, `quote $ List String`, or `quote $ Map Tag Number`. The retired `:: 'Fn $ {} …` spelling is still accepted as input, with a `W_LEGACY_TYPE_SYNTAX` note, and is stored in the compact form.

The preprocessor propagates a named function's schema into its parameter bindings. This means field access, method dispatch, generic return inference, and return checks inside the body use the declared types instead of falling back to `:dynamic`. A `:rest` schema is preserved as a variadic element type both for calls and when the function is passed as a higher-order callback; every concrete rest argument is checked against that element type. Known collection receivers can also recover contracts hidden by a polymorphic compatibility facade: `filter`, `any?`, and `every?` require `T -> Bool` for List and Set, while `each` constrains the callback input to `T` and allows any return type. `map` requires `T -> U` for List and Set, and a Set receiver specializes to `&set:map`. A homogeneous tuple such as `Tuple Number Number Number` (or a named alias like `Vec3`) keeps its length through `map`, `.map` and `map-indexed`: the result is a tuple of the same size whose slots are the callback's `U`, so `map v $ fn (x) (&* x k)` returns `Tuple Number Number Number` rather than `List Number`. `zip-with xs ys f` requires `A, B -> U`; two homogeneous tuples of the same length give a tuple of that length (vector addition is `zip-with a b &+`), and any other pair of inputs gives `List U`. Length-changing operations (`filter`, `concat`, …) and heterogeneous tuples still return a List. `foldl` and `reduce` recover accumulator `U` from the initial value and require `U, T -> U`; a native `foldl` result preserves that initial accumulator type only when the reducer has a concrete compatible `Fn` signature, while `DynFn` leaves the result `Dynamic`. `apply` similarly recovers a concrete or generic callable return only when a non-Dynamic homogeneous `List<T>` member satisfies every fixed/rest callable input and the spread cardinality proves the callable arity; heterogeneous-position callables, unknown-length fixed calls, unknown functions, and trait-bounded generics deliberately keep the compatibility result `Dynamic`. Two-argument `sort` and `&list:sort` preserve `List<T>` and require a `T, T -> Number` comparator. The function form of `&list:sort-by` requires a `T -> K` selector, while its Tag field-selector compatibility path remains open. `interleave` requires both inputs and its result to share one `List<T>` member type; callers must normalize heterogeneous inputs or opt into `List<Dynamic>` explicitly at a reviewed boundary. One-argument natural sorting is unchanged. For Map, `map` and `filter` callbacks receive each entry as `Tuple K V`; a Map mapper returns a `Tuple K2 V2` (a two-element `[]` literal is enough evidence) and the result is `Map K2 V2` when both slot types are known, otherwise `Map Dynamic Dynamic` (#2561). Syntax-typed macro collections remain on their phase-aware open contracts, including sort specialization. Native proc typed-rest validation follows the runtime contract: `&map:dissoc` validates every key against the receiver's `K`, while `&list:concat` and `&merge` require every remaining collection to preserve the first collection's member types. By contrast, `[]` and `#{}` use `Variadic<T>` only as common-member inference evidence and intentionally fall back to `Dynamic` for heterogeneous literals.

`if` 分支合流不会把具体值 `T` 隐式提升为名义 `Option<T>`：当一侧分支返回具体值、另一侧返回 `Option<T>` 时，合流无共同类型并触发 `E_BRANCH_TYPE_MISMATCH`，须显式将具体分支写为 `Option :some value` 或统一返回同一 `Option<T>`。当 `match` 或 `if` 的不同分支分别返回 `Option<MemberA>` 与 `Option<MemberB>`（或 `None`）且成员同属目标 `defunion` 时，编译器会自动统一为 `Option<Union>`。而无 `else` 或返回 `nil` 的分支推断为内部 `T?`（`Nil` 合流），用于算术、调用或返回时会报告 `E_IMPLICIT_NIL_BRANCH`；自定义泛型 `defenum` / `defstruct` 的不同变体分支（含未填槽位 `Never`）则会按槽位统一归并，无需对 `Option`/`Result` 特判。

### 展开参数的集合边界

调用中的 `&` 每次只展开后面的一个 `List`；它不把 `Set` 或 `Map` 当作参数序列。若推导结果明确不是 List，默认预处理会报告 `E_SPREAD_TYPE_MISMATCH`，并给出期望类型、实际类型和源码位置。该检查发生在 native 执行、JS 生成和 WASM 目标检查之前，普通 `--check-only` 同样拒绝错误写法。

例如 `dissoc ({} (:a 1)) & (#{} :a)` 会被拒绝。需要展开 Set 中的 key 时，显式表达集合转换：

```cirru
dissoc ({} (:a 1)) & $ .to-list $ #{} :a
```

这里仅证明展开对象的集合种类，不证明参数数量或每个元素都满足目标函数的契约。`List<Dynamic>` 仍是 List；完全开放的 Dynamic、未解析类型及 macro syntax 边界不会被当成已证明的 List，也不会在这一有界修复中新增全面禁止策略。Set 转换不保证元素顺序，因此编译器只提供诊断建议，不自动插入 `.to-list`。

`assert-type` is still useful, but mainly for local variables, intermediate values, and explicit checks inside the function body.

Runnable Example:

```cirru
let
    calculate-total $ fn (items)
      hint-fn $ Fn (List Number) (-> Number)
      .fold items 0 $ fn (acc item)
        hint-fn $ Fn Number Number (-> Number)
        + acc item
  calculate-total $ [] 1 2 3
```

### 方法回调的上下文推断

当 receiver 已有完整容器类型时，前缀和后缀方法都将相同的元素类型传入回调。
例如下面的 `x` 来自 `List<Number>`，无需重复写 `hint-fn` 或 `assert-type`，
回调内可直接使用普通 Number 方法：

```cirru
assert= ([] 2 3 4)
  .map ([] 1 2 3) $ fn (x) $ .add x 1
```

不同调用分别实例化泛型关系；String 容器的回调不会沿用前一个 Number 调用的绑定。
这些约束来自 receiver 和方法契约，而非从某个测试猜测公共函数签名。
未知参数、递归或 FFI 边界仍需明确契约；不以 Dynamic 或 native call 替代缺失的证明。

### Return Type Annotations

函数返回证明合并实际退出分支。`if` 和 `let` 尾部的 `recur` 只把控制流交回同一个词法函数；只有实参数量、类型和当前泛型实例都受检时，才不把这个转移当成 Unknown 返回值。其余退出分支仍需独立证明声明的返回类型，不会用返回声明给递归循环自身作证。

例如返回 Bool 的列表比较函数，可以在空列表时返回 `true`、比较失败时返回 `false`，成功时尾递归处理剩余列表；它不需要添加断言或强转来证明递归分支。普通表达式中的 `recur` 不因此获得值类型，非尾部使用仍按原有检查拒绝。

限制：仅有递归而无独立退出证据、开放退出、错误递归实参和需要重新绑定泛型实例的转移仍无法证明具体返回；带 optional/rest 参数的递归函数保留现有推断边界。

返回位置的 `if`、`cond`、`match` 各分支类型无法合并、又有分支不满足声明时，报 `E_BRANCH_TYPE_MISMATCH`，逐个列出分支类型并标出不满足返回类型的那些，例如声明返回 Number 的 `if (:done t) 1 |x` 报“branch 1: `:number`, branch 2: `:string` (does not satisfy the return type)”。只要有一个分支推不出类型，仍报原来的 `E_FN_RETURN_UNPROVEN`。

`cond` 必须以 `true` 分支结尾，否则没有命中的值会落到 nil。缺少时在宏调用处报 `E_COND_MISSING_DEFAULT`，提示补上 `true <兜底值>`；确实不可能走到时写 `true $ raise |unreachable`，让这个出口显式可见。

受检调用会独立实例化被调用函数声明的泛型。调用者的 `T` 和辅助函数声明的 `T` 即使同名，也不是同一个推断变量；`List<List<T>>` 可以传给泛型 `List<U>` 参数，并保留调用者的元素关系。闭包捕获的外层类型变量不是闭包的新泛型，后续实参不能把它重新绑定为另一个具体类型。开放输出仍保留开放证据，不能因实例化获得未经证明的具体类型。

泛型工厂也可以从已有的期望类型取得返回专属参数。例如合同 `<Item,Store>(Store) -> EmptyBox<Item,Store>` 的空列表工厂，可以在 `assert-type`、具体函数实参或声明的函数返回位置实例化为 `EmptyBox<Number,String>`；输入仍须证明 `Store=String`。纯 `let` 包装与各个分支可保留同一关系，各次调用独立实例化。检查会重新验证全部输入、回调结果和 trait 约束，真实的 `List<Dynamic>` 不会因此变成 `List<Number>`。局部别名的临时证明不会跨过可能修改该值的作用；已有局部值也不能在每次使用时任意换一种类型。

内置函数的返回模板仍由实际参数和对应的 intrinsic 推断规则解析。例如目录读取的元素类型由传入的 Struct 构造器决定，不能用调用处的返回声明替换；将内置函数存入局部别名也保留这一约束。

局部函数的 Map 形式 `hint-fn` 若重新声明 `:generics`，会建立独立的词法绑定；它不会因为也叫 `T` 就继承外层 `T` 的身份。例如下面的回调返回自己的参数，因此允许外层接收 String、内层接收 Number：

```cirru
let
    choose $ fn (value)
      hint-fn $ Fn T (-> Number) (:generics T)
      let
          callback $ fn (other)
            hint-fn $ Fn T (-> T) (:generics T)
            , other
        callback 1
  assert= 1 $ choose |outer
```

如果内层改为返回外层 `value`，它就无法证明自己声明的独立泛型返回；普通检查、独立返回证明与编译入口都会拒绝，而不是等到 Number 运算或生成的 JS 出错。诊断保留源码里的类型名字；同名时，提示会说明它们来自不同的词法绑定。若回调只是合法捕获外层类型，不要重新声明该泛型；没有局部 `:generics` 的零参数闭包仍可保留外层参数及结果的关联。

类型参数按声明的词法作用域解析，不从当前可见值的类型中猜测。第三层闭包没有重新声明 `T` 时，引用最近一层声明的 `T`；退出内层作用域后，外层 `T` 的含义不变。

局部量化的返回合同同样约束具体值：`Fn<T>(T) -> T` 不能直接返回 `1`，`List<T>` 不能用新构造的 `List<Number>` 代替。合并分支时丢失了类型，也不能把开放结果重新绑定成任意 `T`。空 List/Map/Set 可按实际构造及各分支证明为泛型集合；显式返回 Dynamic 和用 Dynamic 实例化真正的恒等泛型仍可保存、传递原值。

具体参数的实参也可以逐出口证明：例如 `if` 分支分别返回 `Map<Tag,String>` 和空 Map 时，可传入 `Map<Tag,Dynamic>` 参数，即使条件来自显式 Dynamic。条件值不提供结果类型；每个结果出口仍独立受检，开放 Map 或错误 key 的非空 Map 不能借空分支获得证明。此路径不重新绑定被调用函数的泛型；包含 `set!` 的实参仍依赖原合并类型证明，不复用赋值前的 alias 证据。

There are two ways to specify return types:

#### 1. Local `fn` Hint (`hint-fn`)

Use `hint-fn` with schema map at the start of a local function body:

局部实现的签名优先写在函数体开头的 Map 注解中：

```cirru
let
    add-one $ fn (x)
      hint-fn $ Fn Number (-> Number)
      + x 1
  assert-type (add-one 1) 'Number
```

两参数形式 `hint-fn f schema` 已在 0.32.0 删除，写出时在目标位置报 `E_LEGACY_HINT_FN_TARGET`。注解应放进函数体，让参数和返回值在实现所在位置接受检查。

`hint-fn` 表达式自身返回 `Nil`，不会包装或返回函数。传递回调时直接传递已绑定的函数，或将注解写在 `fn` 的函数体内；不要使用 `(hint-fn schema (fn ...))` 作为回调值。把注解表达式传入具体函数参数会在预处理阶段报告类型不匹配，而不是等到 JavaScript 执行时才失败。

函数体内直接写 `hint-fn $ Fn …`，与 CodeEntry `:schema $ quote $ Fn …` 是同一种类型表达式，只是不需要外层 quote。
已声明的 Fn 类型别名沿用同一合同；可能缺失的函数值不能仅靠元数据获得可调用性。
错误的 schema 或参数数量会在预处理时拒绝，不再静默忽略。合法注解仍返回 Nil，泛型、async 和实际函数调用行为不变。

A body hint may declare only part of the signature. Omitted `:args` slots are aligned with the function's real parameters and remain `:dynamic`; they are not interpreted as a zero-argument function. This lets a return-only hint improve downstream inference without inventing parameter constraints.

Legacy clause syntax such as `(hint-fn (return-type ...))`, `(generics ...)`, and `(type-vars ...)` is no longer supported and now fails during preprocessing.

Generic trait bounds use the same schema map. Follow the Rust-style split: declare variables in `:generics`, then put trait constraints in `:where`.

`T: Sliceable` 表示 `T` 具备切片能力，参数及结果仍是原来的 `T`，不是 trait 描述符。合法恒等返回、转发和高阶回调会保留这层关系；两个变量即使实现同一 trait，也不能相互替代。内层重新声明同名变量不会继承外层约束，闭包也不能通过给捕获的变量补写 `:where` 来制造能力。

已有泛型函数作为回调时，保留原量词和 where 合同，不将它重新当作无注解函数推断。实际调用仍需证明全部 trait 约束；查询泛型表达式时，`type-at` 保留源码类型变量，同时列出约束允许的方法及其关联返回类型。

```cirru
let
    get-name $ fn (user)
      hint-fn $ Fn String (-> String)
      str "|user " user
  get-name |Ada
```

```cirru
let
    debug-it $ fn (x)
      hint-fn $ Fn T (-> String)
        :generics T
        :where $ T Debug
      x .debug
  debug-it 1
```

Do not use the old tuple/list form such as `:where $ [] (:: 'Debug 'T)`; write `(:where (T Debug))`.

#### 2. Compact Hint (Trailing Label)

For `defn` and `fn`, you can place a type label immediately after the parameters:

```cirru
let
    add $ fn (a b) :number (+ a b)
  add 10 20
```

For namespace-level `defn` / `defmacro`, parameter and return metadata should still live in `:schema`.

### Multiple Annotations

```cirru
let
    add $ fn (a b) 'Number
      hint-fn $ Fn Number Number (-> Number)
      let
          total $ + a b
        assert-type total Number
        , total
  assert= 3 $ add 1 2
```

## Supported Types

| Canonical syntax | Calcit Type |
| ---------------- | ----------- |
| `'Unit` | `&unit` (distinct from `nil`) |
| `'Nil` | `nil` (legacy absence only) |
| `'Bool` | Boolean |
| `'Number` | Number |
| `'String` | String |
| `'Symbol` | Symbol |
| `'Tag` | Tag (Keyword) |
| `'List` | List |
| `'Map` | Hash Map |
| `'Set` | Set |
| `'Enum` | Enum value (anonymous or named) |
| `'Struct` | Struct value (anonymous or named) |
| `'Fn` | Function |
| `'Ref` | Atom / Ref |
| `'Dynamic` | 用户显式选择的开放 Calcit 值；可保存、传递和包装，读取具体内容时须提供类型证据，不等同于编译器内部 Unknown/Unresolved |

`:any` 历史类型别名已于 0.58.0 物理移除（触发 `E_LEGACY_TYPE_SYNTAX`）；旧代码应改写为 `'Dynamic`（显式开放边界）、具体类型、`:generics` 类型变量或 trait `:where` 约束，不要把编译器无法推断的类型自动改写成 `Dynamic`，也不要因此跳过默认严格检查。

### Dynamic 用量审计

普通执行与编译只运行默认严格预处理，以确定的 warning/error 判断类型关系，不扫描、统计或打印 Dynamic 用量（旧 `--strict-types` 开关已在 0.52.0 删除，预检入口使用 `--check-only`）。只有迁移存量代码需要定位时，才显式运行：

```bash
calcit analyze weak-types --only schema-dynamic,unresolved-type-slot,code-dynamic --intent unresolved --format edn
```

Dynamic 应限制在 JS FFI、宏和框架开放数据边界。普通多态使用 TypeVar/`:generics`，能力约束使用 trait/`:where`，缺失使用 `Option<T>`，失败使用 `Result<T,E>`。

### Option / Result 级联

优先使用接收者方法组合可选值，例如 `opt .map f`、`opt .and-then f`、`opt .or-else f`；`Result` 同样使用 `.and-then`、`.map-err`、`.or-else`。`.unwrap` 只用于已经证明为 `some`/`ok` 的分支，`.unwrap-or` 只在默认值终点使用，避免把 `Option` 过早还原成 `nil`。

查询后立即结束为业务默认值时，直接在查询返回的 `Option<T>` 上使用 `.unwrap-or`。
需要区分缺失分支时使用 `if-let` 或穷尽 `match`。

`get-in` 返回 `Result<T, PathError>`，适合开放 Map/List 路径；未知 payload 仍为 Dynamic。调用方应区分缺失的 `PathError :missing` 与形状错误的 `PathError :shape`，不要用它绕过 Struct 字段检查，Struct 应使用 `(:field value)`。`update-in` 的已证明静态路径仍提供 `Option<Leaf>`；开放路径提供 `Option<Dynamic>`，具体使用前先 decode/narrow，并显式处理缺失。回调输出不能用来证明开放输入。

默认 strict mode 不允许把核心 `Option<T>` 或 `Result<T,E>` 直接传给 `str`，并报告 `E_NOMINAL_ENUM_STRINGIFICATION`。应先用 `match`、`.unwrap-or` 或对应的 Option/Result helper 明确处理分支和 payload；只有确实需要诊断表示时才使用 `to-lispy-string`。

### Complex Types

#### Option Types

Model absence with `Option<T>`; the caller handles both variants explicitly:

```cirru
let
    greet $ fn (name)
      hint-fn $ Fn (Option String) (-> String)
      str "|Hello " $ .unwrap-or name |Guest
  greet $ Option :none
```

Failures use `Result<T,E>`, effects use `Unit`, and JavaScript `null`/`undefined` uses the distinct `JsNullish<T>` boundary. The old `Optional<T>` was removed in 0.33.0 and a Snapshot that still spells it fails to load with `E_LEGACY_OPTIONAL_TYPE`; see [升级手册](../run/upgrade.md) for the migration.

#### Variadic Types

Represent variable arguments in `&` parameters:

```cirru
let
    sum $ fn (& xs)
      hint-fn $ Fn (& Number) (-> Number)
      .fold xs 0 &+
  sum 1 2 3
```

A variadic function can satisfy a fixed-arity callback when its required parameters and rest element type accept every argument promised by the callback. Callback parameter matching is contravariant, while callback return matching is covariant.

The reverse also holds (#2612): a fixed-arity function can satisfy a variadic callback when it takes every fixed argument of the callback and each of its extra parameters accepts the rest element type. For example `fn(Number, Number) -> Number` fits `Fn (& Number) (-> Number)`. How many rest values a call actually supplies, for example through `apply`, is only known at run time, so a call with the wrong count still fails with a runtime arity error; cover such callbacks with `:tests`. Prefer a concrete rest element such as `(& Number)`; `(& Dynamic)` is counted by `W_OPEN_FAMILY` like any other `Dynamic`.

Write `Dynamic` for an open type. Schema serialization, generated metadata, type queries, and diagnostics all use `Dynamic`.

Do not strengthen a schema beyond the runtime contract merely to silence a report. Instead, preserve the relationship that the code actually promises: use a declared type variable when input and output share a type, a trait plus `:where` when only capabilities matter, a parameterized collection/ref for homogeneous values, and a named enum for finite heterogeneous alternatives. Retain `Dynamic` only when the type is genuinely unavailable, such as an unresolved JS FFI/global-state or macro boundary, and keep that boundary explicit and narrow.

### Preserving Polymorphism Instead of Repeating Dynamic

This schema loses the fact that the result has the same type as the input:

```cirru.no-run
quote $ Fn Dynamic (-> Dynamic)
```

Use a declared type variable:

```cirru.no-run
quote $ Fn T (-> T) (:generics T)
```

If the body only needs a capability, add a trait bound rather than replacing `'T` with dynamic:

```cirru.no-run
quote $ Fn T (-> String)
  :generics T
  :where $ T Debug
```

The same rule applies inside containers and callbacks: `List T` preserves a homogeneous item relationship, while bare `List` means `List<Dynamic>`; a complete `Fn T (-> U)` callback type preserves argument/return checking, while bare `Fn` does not.

With the default strict diagnostics, the relationship must also survive each call site. A
`Dynamic` value cannot be passed directly into one of these related generic
positions, because accepting it would make the declared relationship
uncheckable. First decode, validate, pattern-match, or otherwise narrow the
value to a concrete or nominal type.

#### Struct and Enum Types

Use the name defined by `defstruct` or `defenum`:

```cirru
defstruct User $ :name String

let
    get-name $ fn (u)
      hint-fn $ Fn User (-> String)
      :name u
  get-name $ User :name |Alice
```

## Built-in Type Checks

### 类型名必须解析到定义

definition 的 `:schema`、`hint-fn` 和 `assert-type` 里的类型名，要么是内置类型（`Number`、`String`、`List` 等），要么能解析到一个定义：本命名空间的定义、`:refer` 引入的名字、`alias/Def` 或 `namespace/Def` 全名、`calcit.core` 的定义。都不是时报 `E_UNKNOWN_TYPE_NAME`，并按编辑距离给出最多三个候选名：

```text
; schema: Fn (List Nubmer) (-> Number)
; E_UNKNOWN_TYPE_NAME: app.main/f uses unknown type name `Nubmer` in schema at schema.args.0.item; ... did you mean `Number`?
defn f (xs) (count xs)
```

当前 entry 没有加载的模块不做判断：`:as` / `:refer` 指向未加载命名空间的名字，以及带点号前缀的全名（如 `respo.dom/DomElement`）保持原样。不带点号的前缀必须是 `:as` 别名，拼错的别名同样报错。

### trait 不能当类型

schema、`hint-fn` 和 `assert-type` 里的类型名解析到普通 trait（`deftrait` 且没有 `:ffi`）时报 `E_TRAIT_AS_TYPE`。trait 描述能力而不是值类型，需要能力时写成泛型参数加约束：`Fn T (-> String) (:generics T) (:where $ T Labeled)`；运行期检查用 `assert-traits`。external-object trait 是宿主句柄的类型，不受此规则限制。

### Struct 构造完整性

能够静态解析的 Struct 构造会在 macro 展开后的同一校验路径中检查字段数量、重复或未知的字面量字段名和字段值类型。不完整的 `%{} Point (:x 1)` 不再等到 native 执行或生成的 JS 才报错；默认严格检查使用现有 `E_FN_ARG_TYPE_MISMATCH` 定位到源码构造调用，并阻止生成应用产物。

推荐使用 `Point :x 1 :y 2`。

### Function Arity Checking

The system validates that function calls have the correct number of arguments:

```cirru
defn greet (name age) (str "|Hello " name "|, you are " age)

; Error: expects 2 args but got 1

; greet |Alice
```

### Struct Field Access

Validates that struct fields exist. A known field has its declared type directly;
an unknown field is a diagnostic rather than an `Option` result:

```cirru
defstruct User (:name :string) (:age :number)

defn get-user-email (user) (.-email user) (; Warning: field ':email' not found in struct User) (; Available fields: :name, :age)
```

### Enum Index Bounds

Enum positional access is bounds-checked at runtime and reports an ordinary
diagnostic rather than panicking:

```cirru.no-check
let
    point $ %:: _ :point 10 20 30
  &enum:nth point 5 ; Error: index 5 is outside this enum value
```

### Enum Variant Validation

Validates enum construction and pattern matching:

```cirru.no-check
defenum Result (:Ok :number) (:Error :string)

; Warning: variant 'Failure' not found in enum Result

%:: Result :Failure "|something went wrong"

; Available variants: Ok, Error

; Warning: variant 'Ok' expects 1 payload but got 2

%:: Result :Ok 42 |extra
```

### Method Call Validation

Checks that methods exist for the receiver type:

```cirru
defn process-list (xs) (; .unknown-method xs) (println "|demo code") (; "Warning: unknown method .unknown-method for :list") (; Available methods: .map, .filter, .count, ...)
```

### Recur Arity Checking

Validates that `recur` calls have the correct number of arguments:

```cirru
defn factorial (n acc)
  if (<= n 1) acc $ recur (dec n) (* n acc)
  ; Warning: recur expects 2 args but got 3
  ; recur (dec n) (* n acc) 999
```

**Note**: Recur arity checking automatically skips:

- Functions with variadic parameters (`&` rest args)
- Functions with optional parameters (`?` markers)
- Macro-generated functions (e.g., from `loop` macro)
- `calcit.core` namespace functions

In ordinary programs `?` parameters never reach this check: strict
diagnostics reject them earlier with `E_LEGACY_OPTIONAL_PARAM`, and they must
migrate to trailing `Option<T>` parameters.

## Type Inference

The system infers types from various sources:

### Literal Types

```cirru
let
    ; inferred as :number
    x 42
    ; inferred as :string
    y |hello
    ; inferred as :bool
    z true
    ; inferred as :nil
    w nil
  [] x y z w
```

### Function Return Types

```cirru
let
    ; inferred as :list
    numbers $ range 10
    ; inferred as Option<number>; match :some / :none before using the number
    n $ &list:first numbers
  [] n numbers
```

### Struct Types

```cirru
defstruct Point (:x Number) (:y Number)

let
    p $ Point :x 10 :y 20
    x-val $ :x p
  ; x-val inferred as :number from field type
  assert= x-val 10
```

### 与字面量比较的收窄

`if` / `cond` 的条件是 core `=` 或 `&=`，且一侧是局部变量、另一侧是 Tag、String、Number 或 Bool 字面量时，真分支里该变量收窄为字面量的类型。两侧顺序不限。下面的定义 schema 为 `Fn Dynamic (-> Tag)`：

```cirru
defn pick-mode (x)
  if (= x :dark) x :light
```

真分支里的 `x` 是 `Tag`，所以返回声明可以被证明。假分支不收窄，`x` 仍是原来的类型；两个变量相互比较、与 `nil` 比较都不产生收窄，缺失值继续用 `nil?` 或 Option 的 `match` 判断。

## Type Assertions

Use `assert-type` to explicitly check local values during preprocessing:

```cirru
let
    transform-fn $ fn (x)
      hint-fn $ Fn Number (-> Number)
      * x 2
    process-data $ fn (data)
      hint-fn $ Fn (List Number)
        -> $ List Number
      let
          xs data
        assert-type xs $ List Number
        &list:map xs transform-fn
  process-data $ [] 1 2 3
```

`assert-type` 不能推翻已有的类型证据。局部变量、字面量和调用结果若已知与目标类型矛盾，都会在共同预处理阶段报告 `E_ASSERT_TYPE_MISMATCH`，不应等到 native 执行或 JS/WASM 生成后才发现错误。

```cirru
assert= 3 $ assert-type (+ 1 2) 'Number
```

例如 `assert-type (+ 1 2) 'String` 会被拒绝。请修正目标类型；外部开放数据需要真正的 checked decoder，并处理失败，不能仅用断言或返回值声明冒充验证。这里不改变尚在迁移的 Dynamic 边界策略，也不声称断言能深层校验任意嵌套数据。已证明的局部断言可被消去；表达式断言的运行时处理仍取决于 backend，不保证所有断言都没有运行成本。

已知空 List、Set、Map 构造器可以满足同类容器的具体元素合同：没有成员需要转换。
例如 `assert-type (#{}) $ Set String` 可作为字符串 Set 的初始值，随后通过普通 `.union` 或 `fold` 累积。

泛型函数内部的断言保留外层词法类型变量。空 List、Map 或 Set 没有成员与同种集合的泛型契约冲突，
可作为 fold 的初始值；非空输入和开放输入仍需独立证据。断言检查已有契约，不能把外层 `T`
重新实例化为某个具体成员类型，也不能把空 Set 当作 List。完整 strict 审计会报告缺少这种证明的断言。
返回空容器的函数也可声明同类具体返回类型，证明来自实际构造器而非返回声明。
受检表达式内部的词法别名和 `if` 分支可沿用这项构造器证明，包括泛型函数中两个分支都返回空集合的情况；任一分支返回未经证明的非空或开放集合，仍不能满足该泛型断言。

泛型 Struct 的 `Ref<Fn<T> -> Unit>` 字段可以从传入 callback 的参数类型推断 `T`，不要求额外包一层工厂函数。推断后仍检查整个 Ref 的不变性和 callback 的输入、输出合同；外层词法类型变量不会被重新绑定。从 Ref 读取的 callback 直接作为调用头时也会检查参数，不需要先给函数起一个局部名字才能得到相同的检查。

诊断中的集合类型保留已知泛型：例如 Option 回调返回 `List<Number>`，却断言为 `Option<List<String>>` 时，`expected` 显示 `'Option<list<:string>>`，`got` 显示 `'calcit.core/Option<list<:number>>`，不能把二者都缩成 `:list`。Map 的 key/value、Set/Ref 的成员以及 callback 签名也保留同样的嵌套证据。极深或极宽的类型仍以 `…` 截断展示，避免诊断占用过多资源；这是显示预算，不放宽类型检查，也不把未证明的 Dynamic 改写成具体类型。

### 返回契约与 async 尾返回

函数声明的返回类型需要由最后一个实际执行表达式证明；末尾注入的 `hint-fn` 元数据不能遮住这个表达式。已知矛盾报告 `E_FN_RETURN_TYPE_MISMATCH`，不会因为实际值属于 Fn 而跳过检查；明确声明为 Dynamic 的保存和传递仍然允许。

async 函数的返回契约描述完成后的逻辑结果。若尾表达式是另一个 async 调用，只在当前函数也明确标记 async 时检查它的逻辑结果：Number 结果不能转发成 String，普通同步函数也不能把尚未完成的调用当成 Number。这个边界不为普通参数自动插入 await，不改变尚在迁移的开放类型策略；具体 backend 仍会独立拒绝不支持的 async 控制流。JS 的 Promise 转发和已有 Component async import 尾调用分别通过真实宿主回放验证，不代表 native 新增了异步等待语法。

`calcit wasm` / `calcit wasi` 的生成与 `--check-only` 同样拒绝已有预处理告警，再进行目标能力验证；不会产出忽略类型告警的成功文件，也不会把 backend unsupported 当成已证明的类型拒绝。

## Type Inspection Tool

Use `&inspect-type` to debug type inference. Pass a symbol name and the inferred type is printed to stderr during preprocessing:

```cirru
let
    x 10
    nums $ [] 1 2 3
  ; A broad assertion checks the shape without erasing the inferred Number element type.
  assert-type nums List
  ; Prints: [&inspect-type] x => number
  &inspect-type x
  ; Prints: [&inspect-type] nums => list<number>
  &inspect-type nums
  let
      item $ &list:nth nums 0
    ; Prints: [&inspect-type] item => number
    &inspect-type item
    assert-type item Number
    ; Prints: [&inspect-type] item => number
    &inspect-type item
```

**Note**: This is a development tool - remove it in production code. Returns `nil` at runtime.

## Variadic Types

Functions with rest parameters use variadic type annotations:

Definition:

```cirru
defn sum (& numbers) (.fold numbers 0 +)
```

Schema on the namespace definition:

```cirru
quote $ Fn (& Number) (-> Number)
```

## Function Types

Functions can be typed as `:fn` in schema:

Definition:

```cirru
defn apply-twice (f x)
  f $ f x
```

Schema on the namespace definition:

```cirru
quote $ Fn Fn Number (-> Number)
```

## Disabling Checks

### Per-Function

Skip checks for specific functions by naming them with special markers:

- Functions with `%` in the name (macro-generated)
- Functions with `$` in the name (special markers)
- Functions starting with `__` (internal functions)

### Per-Namespace

Checks are automatically skipped for:

- `calcit.core` namespace (external library)
- Functions with variadic or optional parameters (complex arity rules)

## Type-Directed Optimizations

Beyond warning about type errors, the static analysis system drives **compile-time performance optimizations**. When the preprocessor knows a value's type, it rewrites operations to skip runtime dispatches:

### Struct Field Operations

When a struct definition is known:

- **Field read** `(:field value)` → `&struct:nth value <index>` — O(1) direct access instead of a name lookup
- **Field update** `&struct:assoc value :field next` → `&struct:assoc-at value <index> next`
- **Batch update** `struct-with value (:f1 v1) (:f2 v2)` → `&struct:with-at value <indexes> <values>`

### Conditional Folding

When `if` conditions are literal `true`, `false`, or `nil`:

- `(if true a b)` → `a` — dead branch eliminated at preprocess time
- `(if false a b)` → `b`
- `(if nil a b)` → `b`

### How to Benefit

These rewrites are automatic. Provide type annotations (`hint-fn`, `:schema`, `assert-type`) so the preprocessor can resolve types at compile time. Use `--warn-dyn-method` to find places where type information is missing.

## Best Practices

### 1. Use Type Annotations for Public APIs

```cirru
let
    process-input $ fn (input) (assoc input :processed true)
    public-api-function $ fn (input)
      hint-fn $ Fn Map (-> String)
      let
          processed $ process-input input
        assert-type processed Map
        str processed
  public-api-function $ {} $ :data |hello
```

### 2. Leverage Type Inference

Let the system infer types from literals and function calls:

```cirru
defn calculate-area (width height) (; Types inferred from arithmetic operations) (* width height)
```

### 3. Add Assertions for Critical Code

```cirru
let
    dangerous-operation $ fn (data)
      hint-fn $ Fn (List Number) (-> (List Number))
      map data $ fn (x) (* x 2)
    critical-operation $ fn (data)
      hint-fn $ Fn (List Number) (-> (List Number))
      let
          checked data
        assert-type checked $ List Number
        ; Ensure the local value is still what we expect before processing
        dangerous-operation checked
  critical-operation $ [] 1 2 3
```

### 4. Document Complex Types

Definition:

```cirru
; Function that takes a map with specific keys

defn process-user (user-map) (; Expected keys: :name :email :age) (println "|demo code")
```

Schema on the namespace definition:

```cirru
quote $ Fn (Map Tag Dynamic) (-> Unit)
```

## Type Slots (Cross-Package Type Injection)

Type slots allow a **library** to declare a type placeholder that an **application** binds to a concrete type at startup. This bridges the gap where a library defines callback signatures but cannot know the application's specific enum/struct types.

### Declaring a Type Slot (Library Side)

Use `deftype-slot` in the library's schema namespace:

```cirru.no-check
deftype-slot :dispatch-op
```

Then reference the slot in type annotations with the `*name` syntax:

精简类型表达式里直接写 `*dispatch-op`，`edit schema`、CodeEntry `:schema`、`hint-fn` 和
`defstruct` 字段使用同一种写法：

```cirru.no-check
;; EventHandler schema "—" dispatch callback accepts the slot type

quote $ Fn *dispatch-op (-> Unit)
```

### Binding a Type Slot (Application Side)

Bind the slot in the configuration of the entry being compiled. The concrete type must use a full `namespace/definition` path:

```bash
calcit config set-type-slot :dispatch-op app.schema/Op
```

This writes the following entry-level configuration:

```cirru.no-check
:entries $ {}
  :default $ {} (:mode :native) (:init-fn 'app.main/main!)
    :type-slots $ {} (:dispatch-op 'app.schema/Op)
```

No wrapper is needed around `main!`; the binding is installed before any definition is preprocessed and applies to the whole selected entry.

A named entry has an independent configuration:

```bash
calcit config set-type-slot --entry server :dispatch-op app.schema/ServerOp
calcit config type-slots --entry server
```

Entries do not inherit `entries.default.type-slots`. Bind every slot needed by each entry explicitly.

### How It Works

1. `deftype-slot :name` declares the placeholder supplied by a library.
2. Selecting an entry selects its `:type-slots` map before preprocessing starts.
3. When a type annotation encounters `*name`, the configured concrete type is resolved and normal type matching proceeds.
4. Different entries can bind the same slot to different types because each invocation compiles one selected entry configuration.

同一个已绑定 slot 可以同时出现在 callback 的声明与传入函数的参数中；检查器比较两端绑定后的具体类型，并继续检查函数参数方差和返回值。重复引用同名 slot 不会被当作循环绑定；真正的循环、未绑定 slot，以及从 `Dynamic` 到具体类型的证据缺失仍按各自的检查规则处理。

沿用匿名 Enum 协议的应用可以把槽直接绑定到代表值，例如：

```cirru.no-check
def DispatchOp $ :: :unhandled
```

```bash
calcit config set-type-slot :dispatch-op app.schema/DispatchOp
calcit --check-only --all-defs
```

没有显式 schema 时，检查器复用普通定义的静态推断，沿定义引用取得代表值类型；
已有显式 schema（包括 `Dynamic`）仍作为合同；没有 schema 的别名也不能从显式 `Dynamic` 定义重新取得具体类型。名义 Enum/Struct 定义仍保留自己的类型身份。
匿名代表值推断为开放 `Enum` 家族，不会证明某个 tag 的业务含义；该槽与
`Fn Enum (-> Unit)` 按正常参数方差比较，两个方向的调用都保留检查。

类型检查在使用槽注解时预处理对应代表值及其依赖，先遵循当前 `with-type-slot` 覆盖，
不因未使用的入口绑定阻断局部覆盖，也不执行代表值的运行时初始化。它不是运行时惰性求值的
新承诺：JS 模块仍遵循原有初始化行为，代表值宜使用简单数据。推断不能把循环引用、
未解析或 `Dynamic` 证据变成具体类型；不要用 `:dynamic` 代替缺少的类型证据。
带有入口槽的增量源码变更先根据旧依赖关系失效受影响的运行时值，再重新构建编译证据，避免沿用旧值或旧代表值的类型。

Struct 回调字段的类型关系已因未绑定 slot 而失败时，同样报告已有的 `E_UNBOUND_TYPE_SLOT`，
给出实际字段路径、调用者源码坐标及 `calcit config set-type-slot` 提示，而不是只显示两个看似相同的函数类型。
为当前选中的 entry 绑定真实名义类型后重新检查；不同 entry 需要分别配置。
这不把未绑定 slot 转为 `Dynamic`，也不使同名 slot 自动成为具体类型证明。

### Constraints

- Configuration values must be `:dynamic` or a full `namespace/definition` path that exists after modules are loaded.
- 未绑定 slot 保留其符号身份，不自动回退为 `Dynamic`。严格预处理对可达函数或 macro 声明中的未绑定
  slot 报告 `E_UNBOUND_TYPE_SLOT` 及 schema 路径；compat 模式也不能凭未绑定 slot 通过已有字段类型关系。
- `Dynamic` 是 entry 明确选择的开放边界，具体使用其中内容时仍需相应证明。
- The slot name is currently project-wide within one compilation. Libraries should choose stable, specific names to avoid accidental collisions.

Inspect and remove bindings with:

```bash
calcit config type-slots
calcit config rm-type-slot :dispatch-op
```

### Compatibility Form

`with-type-slot (:name TypeExpr) body...` remains available for older projects and local compatibility. It is a compile-time form and is always erased before runtime/code generation; one body, multiple bodies, and an explicit `do` have the same semantics. New application entry points should prefer `:type-slots`, which makes the build-wide choice visible and independent of lazy compilation order.

### Example: Detecting Wrong Dispatch Calls

After binding `*dispatch-op` to `Op`, the preprocessor catches mistakes:

```cirru.no-check
;; "✅" Correct "—" compiles cleanly

d! $ %:: Op :toggle (:id task)

;; "❌" Wrong variant name

;; Warning: "does not have variant :delete"

d! $ %:: Op :delete (:id task)

;; "❌" Wrong payload count

;; Warning: "expects 0 payload(s), got 1"

d! $ %:: Op :clear 42
```

### Typed Enum Constructor Sugar

When an existing Enum definition is the head of a call, prefer `Enum :tag ...`. The preprocessor resolves the definition, checks the variant and payload types, and lowers it to the named constructor. `%:: Enum :tag ...` remains for explicit runtime prototypes, dynamic cross-module construction, and compatibility boundaries.

```cirru.no-check
Some value
Result :err message
```

### Cirru EDN Representation

A Snapshot stores the compact form as written, so the slot keeps its `*name` spelling:

```cirru.no-check
:schema $ quote $ Fn *dispatch-op (-> Unit)
```

## Limitations

### Upgrade diff evidence

`calcit calcit.cirru analyze program-diff <git-ref> --format edn` 会先把两侧内容解析为 typed Snapshot，再分类 entry/config、namespace/import、definition lifecycle、schema/signature、FFI boundary 与 executable expression 变化。布局、map 顺序或 canonical formatter 折叠只要不改变解析结果，就报告 `canonical-format-only` 和 `semantic-review-required false`。

schema/signature 变化还会逐槽位（`args.N`、`rest`、`return`，非函数 schema 为 `schema`）用有方向的 proof 判断精度变化：新类型接受旧类型的全部值、反之不成立，记为放宽（如 `Number → Dynamic`、`List<Number> → List<Dynamic>`、`Map<Tag,Number> → Map`）；反向记为收窄。每个变化带 `:schema-direction`（`widened` / `narrowed` / `mixed` / `changed`）与 `:widened-slots` / `:narrowed-slots`，证据顶层的 `:schema-widening` 列出放宽了任一槽位的 definition。只改实现或格式不会产生方向。传 `--fail-on-widening` 时，输出报告后若存在放宽则以非零状态退出，可作为 Agent 门禁；它只比较整个 Snapshot，与 `--def` 同时使用会直接报错。

报告中的 content revision 用于固定参与比较的两份输入；definition change 还携带各自的稳定 definition revision。Cirru EDN 是结构化输出的首选格式，只有外部系统明确需要 JSON 时才使用 `--format json`。该命令保持只读，也不会把相似的删除/新增猜成 rename；没有可靠 identity 证据时仍分别报告 definition lifecycle。

1. **Dynamic Code**: Type checks don't apply to dynamically generated code
2. **JavaScript Interop**: JS function calls are not type-checked
3. **Macro Expansion**: Some macros may generate code that bypasses checks
4. **Runtime Polymorphism**: Type checks are conservative with polymorphic code

## Error Messages

Type check warnings include:

- **Location information**: namespace, function, and code location
- **Expected vs actual types**: clear description of the mismatch
- **Available options**: list of valid fields/methods/variants

Example warning:

```
[Warn] Field `:email` does not exist in struct `User`. Available fields: [:age, :name]. Struct field access is required and never returns nil/Option for a missing field; use a declared field instead
```

## Advanced Topics

### Custom Type Predicates

While Calcit doesn't support custom type predicates in the static analysis system yet, you can use runtime checks:

```cirru
defn is-positive? (n)
  and (number? n) (> n 0)
```

### Type-Driven Development

1. Write function signatures with type annotations
2. Let the compiler guide implementation
3. Use warnings to catch edge cases
4. Add assertions for invariants

### Performance

Static type analysis:

- Runs during preprocessing phase
- Zero runtime overhead
- Only checks functions that are actually called
- Cached between hot reloads (incremental)

## 内部：改写后不变量校验

预处理在一次遍历中完成符号解析、宏展开、类型推断、检查与改写（方法内联、`get` 到 `Option :some` / `Option :none`、自尾调用到 `recur`、trait 调用 lowering）。改写生成的节点如果被重新推断而丢失精度，或没有再经过检查，就会出现只在某一种构造上才暴露的问题。改写后校验在所有改写完成后重新检查每个定义的最终节点树，用同一套规则一次覆盖这一类问题。

这是编译器内部的调试能力，不是面向用户的 analyzer：只在环境变量 `CALCIT_LINT_CORE=1` 时运行，默认构建不执行，也不新增命令或诊断类别。

### 三条不变量

1. 每个参与检查的节点都有类型，或有明确的 Unknown。
2. 改写不会降低类型精度：改写后节点的类型必须仍能证明改写前的类型。
3. 每个调用节点都经过参数与返回检查，包括改写后新生成的 `recur` 与内建调用。

### 记录与校验

- 改写点（方法内联、`get` / `nth` / `first` / `last` 的类型化 lowering、trait 约束方法的 `&trait-call` lowering、已知结构体上 `&struct:get` / `&struct:assoc` / `&struct:with` 到字段下标过程的 lowering）在改写时记录改写前的类型、源表达式、改写后表达式与源码位置，不引入新的 AST。
- 定义预处理完成后，校验遍历最终节点树。仍在树中的被记录节点要求类型不低于改写前；每个 `Proc` 调用、已编译用户函数的调用与 `recur` 重新执行参数检查，预处理阶段没有报告过的结果视为遗漏检查。
- 改写生成的调用在改写前已按源码形状检查（例如作为方法调用），告警文字与改写后调用的检查不同；预处理已在同一调用位置报告过告警时，视为该调用经过了检查。
- 调用节点由某个被记录的改写生成时（例如方法内联后的 `Proc` 调用），第三条的违规在来源链中同时列出改写前的源表达式与改写方式，直接指向丢失检查的改写点。
- `calcit.core` 与普通项目使用同一规则，不设置库豁免；发现的问题通过补全证据或修正定义的类型合同解决。

### 违规格式

违规是带有来源链的编译器内部错误，一次列出该定义的全部违规：

```text
internal compiler error: post-lowering validation (CALCIT_LINT_CORE=1) found 1 violation(s) in app.main/find-node
  invariant (b) rewriting never lowers type precision: `typed-access` lowering turned type `Option<Node>` into `Option<Dynamic>`
    origin source (get nodes :a) @ code@3.2 : Option<Node>
    origin lowering typed-access => (...) @ code@3.2 : Option<Dynamic>
```

方法内联后跳过参数检查的调用会同时列出调用与改写来源：

```text
  invariant (c) every call node is checked: the final tree fails a Proc argument check that preprocess never reported: [Warn] Proc `&map:assoc` arg 3 expects type `:number`, but got `:string` in call at app.main/main!
    origin call &map:assoc @ code@3.2.0
    origin source ([] .assoc 'm :b |oops) @ code@3.2.0 : dynamic
    origin lowering method-inline => ([] (&proc &map:assoc) 'm :b |oops) @ code@3.2.0 : map<:tag,:number>
```

出现这类错误说明编译器改写丢失了证据，应修复改写点，而不是修改用户源码。

### 回归集

- `src/runner/preprocess/post_lowering.rs` 的单元测试为每个已知问题构造改写后的错误节点树并断言校验报错：#1378（`Option` payload 被擦除）、#1428（`recur` 参数未检查）、#1494（内联 Proc 方法绕过参数检查），以及改写后的用户函数调用未经参数检查。
- `tests/post_lowering_cli.rs` 在开启校验时检查 #1378、#1428、#1494 与 #1737（`Option :none` 绑定到局部变量后用于具体字段）的合法写法。
- CI 在开启校验时运行 core 附带 `:tests`、`calcit.core` 的 `--check-only --ns`、`calcit/test.cirru` 与类型推断测试，并由独立 job 以 `CALCIT_LINT_CORE=1` 运行完整的 `yarn check-all`。新发现的同类问题先把最小用例加入这组回归，再修复。

## See Also

- [Polymorphism](polymorphism.md) - Object-oriented programming patterns
- [Macros](macros.md) - Metaprogramming and code generation
- [Data](../data.md) - Data types and structures

## 限制

集合辅助函数需要完整的元素类型合同，`assert-type` 只检查已有证明，不能把开放的 `Dynamic` 转换为可用于 `map` 的集合。

同步函数可在 schema 声明 `Fn Dynamic (-> Bool) (:guard Number)`，让调用者在谓词返回真的分支把第一个实参收窄到 `Number`。例如下面的 `numeric?` 可以使用该 schema。

```cirru
defn numeric? (x)
  number? x
```

编译器在定义处检查所有返回真的路径能否证明第一个参数进入函数时的值符合声明。证据不足会报告 `E_PREDICATE_GUARD_UNPROVEN`。仅返回 `Bool` 或复用内建谓词的名字无法提供这项证明。 检查开放值的类型时请使用 `number?` 等类别谓词。WASM 上部分开放标量共享数值表示，所以与字面量相等不能单独证明该值的类型。

项目提供自己的 `calcit.core` 时，namespace 名称不等于 bundled-core 来源；修改后的源代码谓词不自动继承 bundled-core 的收窄合同。

低层 `%{}` 构造要求提供全部字段，不会自动补 `nil`。

直接命名构造器保留既有的 Option 字段省略规则。

完整字段的源码求值和失败顺序保持原语义。

真实动态 prototype 和允许参数展开的运行时路径保留既有验证方式。

不能静态解析的字段名不构成完整性证明，仍需要运行时校验。

未知容器即使运行时为空，也不能据此把 `Set<Dynamic>` 变成 `Set<String>`。

错误容器种类仍会被拒绝。

非空开放成员仍会被拒绝。

改写后校验尚未执行第一条不变量（需要逐节点类型槽），第二条只覆盖已记录的改写点（方法内联、类型化访问、trait 调用、结构体字段下标；`(value :field)` 与 `(:field value)` 的源码形状本身没有独立的类型推断，暂不记录），第三条覆盖内建 `Proc` 调用、已编译用户函数的调用（方法内联后的调用也在其中）与 `recur`（包括自尾调用改写出的 `recur`），尚在编译中的自调用与局部函数调用不重新检查。
