---
title: "CLI Options"
scope: "core"
kind: "reference"
category: "run"
aliases:
  - "watch mode"
  - "watch"
  - "once mode"
  - "check-only"
  - "keep-going"
  - "reload-fn"
  - "reload fn"
  - "watch-dir"
  - "macro metrics"
  - "macro expansion metrics"
  - "ffi metrics"
  - "async ffi metrics"
  - "ffi export"
entry_for:
  - "calcit -w"
  - "calcit js -w"
  - "calcit --help"
  - "calcit --reload-fn"
  - "calcit --check-only --keep-going"
  - "calcit --macro-metrics"
  - "calcit --ffi-metrics"
  - "calcit ffi export"
---

# CLI Options

```bash
calcit --help
```

Quick note: `calcit edit format` rewrites the target snapshot using canonical serialization without guessing semantic changes. The retired `compact.cirru` filename must first be copied or renamed to `calcit.cirru`. Formatting alone has an isolated one-way loader for early direct-quote definitions/namespaces and top-level `:configs`; runtime loading and other commands remain strict. It reports migrated node counts and rejects ambiguous or unknown legacy config fields. Migrated ordinary definitions receive explicit `Dynamic` schemas. A migrated direct-quote `defmacro` instead receives a conservative strict contract recovered from its parameter shape: `Syntax` inputs, an `Expr<Dynamic>` expansion, and no capabilities. Existing structured Dynamic macro schemas are not rewritten. Current formatting also normalizes older namespace records and rewrites legacy schema type tags such as `:string` and `:ref` to quoted symbols such as `'String` and `'Ref` only in known type positions. Ordinary tag data stays unchanged. It emits recoverable stderr advisories for unresolved dynamic type debt. Use `calcit analyze weak-types` for exact paths and recommendations; format warnings do not turn the command into a type-quality gate.

早期编辑器留下的未知 named-entry 字段，可在审阅后用可重复的 `--drop-legacy-entry-field <entry>.<field>` 显式删除，并逐项查看原值。
目标按最后一个点拆分：`server.prod.port` 指 `server.prod` 的 `port`；tag、symbol、带冒号字符串 key 按同一字段名匹配。
迁移提示会汇总所有 entry；未点名的未知字段、无效目标或当前合法字段仍会阻止写回。

升级项目时若需要把相邻 `deps.cirru` 中较旧的 `:calcit-version` 与 `calcit.cirru` 规范化一步对齐，可显式传入 `calcit edit format --update-calcit-version`：仅当 `deps.cirru` 的 `:calcit-version` 早于当前 CLI 版本时原子升级该字段（保留 `deps.cirru` 原有格式与其余字段）并继续格式化 Snapshot；若 `deps.cirru` 固定了更新的版本仍会拒绝执行，避免静默降级；不传该选项时保持严格版本一致性拒绝策略。

问题写法检测使用显式 fix preview。例如
`calcit calcit.cirru fix --rule redundant-do-v1 --format edn` 会报告多表达式 body 中不必要的 `do`，但不会写入文件；
审阅建议后使用报告中的 revision 和相同 scope selectors 执行 `--apply`。不要把这类源码整理混入普通类型 warning，
也不要通过正则批量删除仍在单表达式位置承担顺序语义的 `do`。完整流程见 [Compiler-guided Source Fixes](fix.md#检测并修复冗余-do)。

仍需旧规则的项目先按[历史两阶段升级流程](upgrade-history.md#01415-的两阶段源码修复桥接)固定使用 Calcit 0.14.15 运行 `tag-match-to-match-v1` 与
`required-struct-field-v1`；验证并提交后，再使用当前工具链运行
`calcit calcit.cirru fix --preset surface-latest-v2 --format edn`。该 preset 会在 Cirru EDN 的
`:data :filters :expanded-rule-ids` 中列出冻结的规则集合，包括冗余 `do`、旧数据 API，以及可静态证明安全的具名
Enum/Struct `%::` / `%{}` 直接构造器迁移，并解包普通可执行源码中的单表达式 `do`。冻结的 v1 仍可复现原有四条规则。
`--preset` 与 `--rule` 互斥；apply 必须重复同一 selector。

整个项目的严格升级使用同一个入口：
`calcit calcit.cirru fix --workflow strict --format edn` 生成包含 entries/type slots、安全 fixes、类型与 FFI review
边界、verification 命令及恢复 revision 的 manifest；审阅后加 `--apply --expect-revision <revision>`，最后运行
`--workflow strict --verify`（只需紧凑验收结论与阻塞诊断时加 `--summary-only`）。该 workflow 不会自动决定 schema、Dynamic 收窄、FFI trust 或业务默认值，也不会猜测
外部包管理器。

需要集中审阅 JavaScript 边界时，使用已有分析入口：
`calcit calcit.cirru analyze weak-types --ffi-evidence --format edn`。该选项按 operation 标记 browser、node、
npm-import、webgpu 或 unknown-host，列出静态 caller、nullable/unsafe 路径，并给出 exact-schema helper、trait 与
adapter 候选。它只整理 Snapshot、schema 和 namespace import 中可证明的证据；候选均为 `review-required`，不会推断
运行时 trust，也不会自动收窄 Dynamic、选择 Option/Result 或写入源码。默认不启用该扫描，避免把迁移证据变成新的
类型门禁；JSON 仅作为互操作格式。

需要审阅 schema 与数据建模候选时，仍使用同一个入口：
`calcit calcit.cirru analyze weak-types --schema-evidence --format edn`。它复用 `synthesize-schema-v1` 的编译器和
resolver call-site 证据，并列出重复匿名 Map shape 与 `match` tag dispatch。输出带置信度、冲突、unknown slot 和
源码路径，全部是 `review-required`；不会自动创建 Struct/Enum，也不会决定业务默认值或错误语义。

在频繁 edit/check/analyze 循环中，可为直接入口检查使用 `calcit calcit.cirru --check-only --incremental`，或为
`analyze weak-types --only coverage`、`analyze weak-types`、`analyze weak-types --only dynamic-method` 增加各自的 `--incremental`。这些参数不新增命令，
在项目 `.calcit/analysis-input-cache-v2.cirru` 分别复用由内容 digest 校验的主 Snapshot 与 direct module 单元，并在
`.calcit/analysis-cache-v1.cirru` 保存按 definition revision 分离的本地结果；缓存默认使用 Cirru EDN，JSON 仅保留为显式
互操作输出。报告会分别返回 `cache.input.entry` 与 main/module hit/miss、definition hit/miss，以及 `cache.dependency_index` 的编译器解析依赖索引摘要。
顶层 `--entry` 会先选择对应配置，再校验和加载该 entry 的 modules；切换 entry 或严格模式默认 feature policy 时，definition cache
会按 context revision 冷启动，不会沿用另一 entry 的分析结果。
依赖索引按 definition 与 namespace revision 复用，变化时报告 changed/affected 数量；affected 包含反向传递调用者。
`weak-types --only dynamic-method --incremental` 会进一步校验 init/reload 的完整 dependency closure：闭包不变时复用动态方法诊断并明确报告
`preprocessing_cached=true`，闭包索引不完整时保守执行完整入口预处理。它不缓存 compiled AST，也不替代严格类型检查。
`--check-only --incremental` 只复用相同 closure、strict policy 与 dynamic-method policy 下已经成功的入口预处理；它只保存成功标记，
warning/error 不缓存。reachable definition/schema、namespace import、entry type-slot、policy、编译器或 core input 变化都会冷启动；闭包证据
缺失或含 unresolved dependency，以及 module load 失败时会执行普通检查或明确 bypass，均不会复用或更新旧的成功标记。`--keep-going`
需要逐 definition 重新收集结构化诊断，因此不能与该成功缓存组合。
两个入口的增量检查都会查看可达宏的能力声明。如果宏读取文件、环境变量或具有其他不适合缓存的编译期效果，即使 Snapshot 未改也会重新预处理入口，报告 `status=bypassed` 与 `effectful-macro:<namespace>/<definition>`。因此只改宏读取的 Markdown 文件也能看到新结果。
单个模块的传递输入变化只重载该模块，其他模块和未变化 definition 的结果仍可命中。
input cache 头损坏或版本不一致时会从源码重载主 Snapshot 和 modules；单个缓存单元失效时只重载该单元，有效的 definition 缓存仍可命中。
input cache 写入失败时本次分析继续，但不会更新该缓存；definition cache 缺失、不可读，或因 schema、编译器版本、context revision
变化而失效时，才会让 definition-local inventory 冷启动。它目前不缓存 schema evidence、deprecated 或 quality；最终 CI 仍应运行无缓存检查。

For feature-level planning, use `calcit edit scaffold`. Its primary input is a
Cirru EDN architecture plan, preferably stored under
`docs/architectures/<feature>.cirru`:

```bash
calcit calcit.cirru edit scaffold --file docs/architectures/order.cirru \
  --dry-run --format edn
calcit calcit.cirru edit scaffold --file docs/architectures/order.cirru \
  --expect-revision md5:... --format edn
```

`--dry-run` previews reconciliation and work items without writing. Apply mode
atomically creates missing definitions only; existing definitions are reported
with their planned/existing metadata and are never overwritten. EDN is the
canonical machine format; JSON is a compatibility projection.

## Detailed Option Descriptions

### Typed FFI inventory (`ffi export`)

Export local raw bindings declared by non-empty `:ffi` lowering metadata:

```bash
calcit calcit.cirru ffi export
calcit calcit.cirru ffi export --format json --ns app.ffi
calcit calcit.cirru ffi export --boundary component
calcit calcit.cirru ffi export --boundary component --format json
```

默认 `native` boundary 保持现有 human inventory；遗留的 `--json` 仍可用，但已弃用并在 stderr 提示改用 `--format json`。
`--boundary component` 只选择 typed `defwasm-import` / `defwasm-export`，
记录 direction 和 binding identity，并默认输出 Cirru EDN。使用
`--format human|edn|json` 显式选择表达。

结构化模式在 stdout 只输出一份可解析文档，unsupported schema
以确定诊断返回，不退化为 Dynamic fallback。native raw-binding schema
见 [FFI Interface IR](../installation/ffi-interface-ir.md)；Component contract 与职责边界见
[WASM Component 边界](../installation/wasm-component-boundary.md)。

### Input File

```bash
# Run default calcit.cirru
calcit

# Run specific file
calcit calcit.cirru
```

### Run Mode (default once)

By default, `calcit` runs once and exits. Use `--watch` (`-w`) to enable watch mode:

```bash
calcit --watch
calcit -w calcit.cirru
```

native 单次运行和 `calcit eval` 会等待异步 FFI 任务收尾。未处理的 Calcit
callback 错误、原生 `Fail` 终态，以及队列或生命周期错误会使进程非零退出；
返回错误前先通过已有两秒 grace period 取消并清理其余原生任务。业务 callback
内已由 `try` 处理的错误不使进程失败。watch 运行期间仍打印异步错误并等待后续更新，
不因这一退出码修复新增命令或改变 JS/WASM 的运行方式。

### Error Stack Trace (--disable-stack)

Disables detailed stack traces in error messages, useful for cleaner output:

```bash
calcit --disable-stack
```

### 内置 Core 元数据加载 (`--core-metadata`)

控制启动时从内嵌 `calcit.core` 快照中加载哪些元数据，可选值：`auto`（默认）、`none`、`docs`、`tests`、`full`。

- `auto`（默认）：普通运行、`eval`、`--check-only` 与 `js`/`wasm`/`wasi` 代码生成仅加载运行期必需的 core 定义与 schema（跳过文档、示例与测试元数据以降低冷启动开销）；`query`、`docs`、`analyze check-examples` 与 `ir --sources-only` 自动加载完整元数据；`test` 按需加载测试元数据（测试 `calcit-core.cirru` 时加载完整元数据）。
- `none`：仅加载运行期定义与 schema，不加载任何文档、示例或测试元数据。
- `docs` / `tests` / `full`：显式覆盖默认行为，分别额外加载文档与示例、挂载测试，或全部内置元数据。

```bash
calcit --core-metadata none eval 'range 3'
calcit --core-metadata full query def calcit.core/map
```

### JS Codegen Options

`calcit <entry> js`（以及 `:mode :js` 入口）直接从统一 Typed Core IR 按命名空间生成 ES Module `.mjs` 文件及 `main.mjs` 入口运行器，并对入口可达定义执行 Typed Core JS 静态核心与 `:js-ffi` 边界校验。

`calcit --check-only calcit.cirru` 会按当前入口自动执行目标感知的统一校验：对于静态核心纯净的 `:mode :js` / `:target :browser` / `:target :node` 入口，直接运行与 `calcit js --check-only` 一致的 Typed Core IR 降级、`CoreLint` 与 JS 代码生成预演；对于静态核心纯净的 Native/通用入口，额外运行 `TypedProgram` 降级与 `CoreLint`；传入 `--static-core` 或 `--strict-typed-ir` 时强制执行完整 Static Core 审计与 `CoreLint`。`calcit calcit.cirru js --check-only`（或 `calcit --check-only calcit.cirru js`）则始终强制执行完整的 Typed Core JS 边界检查与代码生成预演（包括拦截 `Dynamic` 与 JS 端不支持的底层原语），且不在磁盘创建或写入 `.mjs` 文件：

```bash
calcit calcit.cirru js --emit-path dist/
calcit calcit.cirru js --check-only
calcit calcit.cirru js --check-only --all-defs
calcit calcit.cirru js --check-only --all-defs --summary-only --format edn
calcit calcit.cirru js --check-only --keep-going --root-cause-only --include-schemas --format json
```

`calcit <snapshot> js --check-only` 同时支持与直接 `--check-only` 一致的批量诊断与格式化参数：`--all-defs`、`--keep-going`、`--summary-only`、`--failures-only`、`--root-cause-only`、`--include-schemas`、`--include-tests` 与 `--format human|edn|json`（这些诊断参数均要求同时传入 `--check-only`，未传 `--check-only` 时会明确报错）。

**--emit-path**: 指定生成的 JavaScript ES Module 输出目录（默认 `js-out/`）：

```bash
calcit calcit.cirru js --emit-path dist/
```

（历史过渡开关 `js --typed-ir` 与 `--skip-arity-check` 已于 `0.65.0` 移除；Typed Core IR 为唯一 JavaScript 后端且编译期静态校验参数数量。）

### Typed Core IR 与 Perceus RC 审计 (`analyze typed-ir` / `--strict-typed-ir`)

使用 `calcit analyze typed-ir` 检查项目定义在统一 Typed Core IR 上的静态核心纯净度（是否存在 `Dynamic` 或 `Opaque` 回退），并输出 Perceus 引用计数与原地复用分析统计（`total_dups`、`total_drops`、`total_reuses`、`scalar_elided_ops` 与所有权验证结果 `verified`）：

```bash
calcit calcit.cirru analyze typed-ir
calcit calcit.cirru analyze typed-ir --ns app.main --strict --format edn
calcit calcit.cirru analyze typed-ir --strict --format json
calcit calcit.cirru analyze typed-ir --def app.main/step --emit-js
calcit calcit.cirru analyze typed-ir --def app.main/step --emit-js --format edn
```

- 默认输出 Markdown 兼容的人类可读报告；`--format edn` 与 `--format json` 输出语义等价的单文档结构化报告。
- 传入 `--def <ns/def>`（或配合 `--ns <ns> --def <def>`）可将审计范围限定到单个定义；配合 `--emit-js` 时，额外输出该定义经 Typed Core JS 代码生成与优化后的 JS 代码及已应用的 JS 优化摘要（human 模式输出 `## Optimized JS Inspection` 代码块，EDN/JSON 模式输出 `:js-inspections` / `js_inspections` 与 `:js-inspection-errors` / `js_inspection_errors`），便于排查 JS 产物与优化命中情况。
- 传入 `--strict` 时，若存在任何静态核心 IR 审计发现或 Perceus 校验错误则返回非零退出码，同时仍在 stdout 输出完整报告。
- 在 Native 执行与测试（`calcit <entry>`、`calcit eval`、`calcit test`）中，通过 Static-Core 审计与 `CoreLint` 的程序默认通过统一的 `TypedProgram`（Native Typed Core IR）求值器执行；包含开放 `Dynamic` 或宿主边界的程序会在任何副作用执行前透明回退到遗留 AST 解释器。
- 可通过顶层开关 `--strict-typed-ir`（或环境变量 `CALCIT_NATIVE_TYPED_IR=1`）启用严格模式，在检查、执行与测试中直接拒绝无法对齐 Static Core Typed IR 的边界；调试或二分对比时可设置 `CALCIT_NATIVE_TYPED_IR=0` 显式回退到遗留 AST 解释器（传 `--verbose` 可在 stderr 查看本次选中的 Native 执行路径）：

```bash
calcit --strict-typed-ir calcit.cirru --check-only
CALCIT_NATIVE_TYPED_IR=1 calcit test --require-match
CALCIT_NATIVE_TYPED_IR=0 calcit calcit.cirru
```

### 动态方法诊断（默认启用，`--warn-dyn-method` 已退役）

动态方法分派在预处理阶段无法特化时，默认直接报告稳定错误，不再需要额外开关（旧 `--warn-dyn-method` 开关已于 0.65.0 退役；只读盘点请使用 `calcit analyze weak-types --only dynamic-method`）：

```bash
calcit calcit.cirru analyze weak-types --only dynamic-method
```

Dynamic receivers used with nominal Option/Result methods are rejected with `E_DYNAMIC_METHOD_DISPATCH` for prefix calls
or `E_DYNAMIC_METHOD_DISPATCH` for postfix calls. Give the receiver a concrete
`Option<T>` / `Result<T, E>` schema, or use the matching visible `option:*` /
`result:*` function inside an explicitly reviewed open adapter.

Strict mode also promotes every remaining unspecialized project method to the
same stable prefix/postfix errors. The diagnostic classifies the receiver as a
missing schema, Dynamic value/callable, nil-joined Dynamic, unbound generic or
type slot, or explicit `:js-ffi` Dynamic boundary. Add static nominal or trait
evidence before method syntax. A JS boundary must convert the host value or
attach an external-object trait inside its narrow adapter; `:js-ffi` alone does
not authorize runtime method lookup. Nil-joined Dynamic means an inferred nil join
(`T?`) whose payload is an open Dynamic value; a nil join over `DynFn` is
classified as a dynamic callable instead.

默认严格诊断进一步要求 `unsafe-coerce` 位于当前函数声明了 `:features $ #{} :js-ffi`（或类型擦除缓存恢复点用的 `:erased-cache`）的结构化 `Fn` schema 内，
不受代码生成模式或兼容 feature policy 影响。否则预处理报 `E_UNSCOPED_UNSAFE_COERCE`；命名空间名称不能代替能力声明。
严格诊断本身不运行数量预算（旧的 `analyze quality` baseline 已在 0.41.0 删除）。

### 默认严格诊断与入口预检查

Calcit 0.14 起，普通调用默认启用严格预处理诊断。项目无需额外开关，也会对无法证明安全的类型操作收到稳定的 `E_*` 诊断：

```bash
calcit --check-only
calcit js
```

默认 `--check-only` 遇到第一个阻断错误就停止，适合本地快速反馈。迁移旧项目或供 Agent 一次收集独立问题时，
在同一个入口增加 `--keep-going`：

```bash
calcit calcit.cirru --check-only --keep-going
calcit calcit.cirru --check-only --keep-going --format edn
calcit calcit.cirru --check-only --keep-going --format json
calcit calcit.cirru --check-only --incremental
```

keep-going 只在 definition 边界恢复：先按静态可达依赖顺序检查，已确认失败的依赖会让调用者标记为
`blocked`，不会把未知后续类型重复报告成新错误；无法归属当前 definition 的意外失败单独标记为
`cascaded`。它不在 expression 内猜测恢复点。human 输出是 Markdown-compatible 文档；结构化输出为单一
envelope，Calcit 自动化优先使用 Cirru EDN，只有 JSON-only consumer 才显式选择 JSON。任一
`failed`、`blocked` 或 `cascaded` 结果都保持非零退出码。`--format` 仅与
`--check-only --keep-going`（或 `--all-defs`）组合使用，普通 `--check-only` 的 fail-fast 输出与行为不变。keep-going
只收集严格预处理诊断，不混入基于统计预算的 quality gate；批量问题修复后，可用普通
`--check-only` 再做 fail-fast 检查。

建议级诊断（如 `W_OPEN_FAMILY`）同样会收集：human 输出在 stderr 以 `Notes:` 列出，结构化 envelope 写在
`data.advisories`，每项 `severity` 为 `note`，带 `definition` 与 `path`。它们不改变任何 definition 的 `status`，也不影响退出码。
被 `blocked` 的 definition 不会预处理，其中的建议级诊断要等阻断解除后才会出现。
`E_BROAD_TYPE` 与 `E_NIL_LITERAL_FORBIDDEN`（0.36.0 起）、`E_NIL_LITERAL_FORBIDDEN`（0.41.0 起）不是建议级诊断：它们写在所在 definition 的 `diagnostics` 里，`severity` 为 `error`，把该 definition 计为 `failed`，依赖它的 definition 计为 `blocked`。

### 检查范围与 `--all-defs`

不同命令检查的定义集合不同。默认 `--check-only` 只覆盖入口可达的定义，没有被入口引用的定义（热更新后接入的入口、
新写但尚未接线的函数）要等到第一次变为可达时才报错，而且是在运行中。下表列出各命令的范围：

| 命令 | 检查的定义 | 未被入口引用的定义 |
| --- | --- | --- |
| `calcit <snapshot>` / `js`（运行与 codegen） | 从 `:init-fn` 起按调用实际预处理（执行前完成入口证明预检） | 不检查 |
| `--check-only` | `:init-fn` 与 `:reload-fn` 的静态可达闭包，遇到第一个阻断错误即停止；对静态核心纯净入口同时运行 `TypedProgram` + `CoreLint`（JS 入口同时执行 JS 目标预演） | 不检查 |
| `--check-only --keep-going` | 同一可达闭包，按依赖顺序逐 definition 收集 | 不检查 |
| `--check-only --all-defs`（含 `js --check-only --all-defs`） | 可达闭包，加上项目命名空间中的全部 definition；依赖库仍只检查被项目 definition 引用到的部分 | 检查 |
| `calcit test` | 项目命名空间中带 `:tests` 的 definition，只预处理并执行被选中的测试；多入口 Snapshot 或传入 `--entry <name>` 时按入口可达命名空间与声明 `:target` 过滤，并输出 `entry-scope` / `target-scope` / `explicit-filter` / `backend` 排除摘要 | 只覆盖有 `:tests` 的定义 |
| `--check-only --ns <ns>` | 所选命名空间的全部 definition，默认需要 entry 声明 `:target`；加 `--static-core` 可跨端检查纯静态核心而无需 entry `:target`；`--deps` 才允许依赖命名空间 | 检查（仅所选命名空间） |
| `--check-only --static-core` | 在当前检查范围（可达闭包、`--all-defs` 或 `--ns`）内强制执行 Static Portable Core 规则，拦截 JS/WASI/Native 宿主边界、未收口 `Dynamic` 与运行时反射；直接入口检查同时执行 `TypedProgram` Static Core 审计与 `CoreLint` | 按所选范围检查 |
| `wasm` / `wasi`（含 `--check-only`） | 入口可达闭包，并预处理 `:init-fn` 所在命名空间的全部 definition | 仅入口所在命名空间 |

随编译器内置的 `calcit.core`、`calcit.internal`、`calcit.test` 不属于项目范围；`calcit.std` 等以 `calcit.` 开头的包按项目或依赖代码处理，
它们的 definition 与调用边同样进入上述范围。

`--all-defs` 是 `--check-only` 的范围选项，不是新命令，也不改变运行时的激活语义：它只扩大检查范围，
不执行任何 definition，也不让未引用的定义进入运行或代码生成。它与 `--keep-going` 使用同一套结构化报告
（`--format` 可用，报告中的 `scope` 为 `all-defs`；默认范围为 `reachable`），因此隐含 keep-going，
不能与 `--incremental` 或除 `js` 外的其他子命令组合。

```bash
calcit calcit.cirru --check-only --all-defs
calcit calcit.cirru --check-only --all-defs --include-tests
calcit calcit.cirru --check-only --all-defs --format edn
calcit calcit.cirru --check-only --all-defs --summary-only --format edn
```

默认 `--check-only`（含 `--all-defs`）只检查定义本体，不检查挂载在定义上的 `:tests` 代码块。需要一并对项目命名空间中的 `:tests` 代码块做静态预处理与类型检查（例如拦截 `:js` 标签测试里残留的裸 `nil` 字面量 `E_NIL_LITERAL_FORBIDDEN` 或类型失配）时，可附加 `--include-tests`（支持 `--check-only`、`--check-only --keep-going`、`--check-only --all-defs` 与 `js --check-only`，不支持 `--incremental` 与 `--ns`）：

- 每个测试项按其后端标签（`:js` / `:js-only` / `:js-ffi` / `:browser` / `:node` / `:wasm` / `:wasm-only` / `:wasi-only` / `:native` / `:native-only` / `:server`）以及所属定义在多入口 Snapshot 中的归属目标分别在匹配的目标上下文下检查，避免跨端误报。
- 检查期间生成的合成测试包装定义（`&calcit:check-test:*`）在检查完成后立即清理，且不会写入或污染 `proj-prep` 磁盘预处理缓存。
- 在 `--keep-going` / `--all-defs` 结构化输出中，测试项以 `<namespace>/<definition>#<test-name>` 形式并入 `definitions` 与 `summary` 计数，并标记 `include_tests: true`（EDN 为 `:include-tests true`）。

大型项目在迁移排错或重跑全量检查时，可在 `--check-only --keep-going` 或 `--check-only --all-defs` 后附加 `--summary-only`（支持 `human`、`edn`、`json`）：它保持相同的退出码与 `summary` 计数（`total`、`passed`、`failed`、`blocked`、`cascaded`），省略已通过的 definition 行，只输出未通过的定义及其诊断码（`code`）、位置路径（`path`）、可行动的诊断说明（`message` 及可选 `hint`）、`blocked_by` 依赖链，以及 advisory note 的位置与说明，从而大幅压缩输出体积；需要查看完整 `expected`/`actual` 或 `provenance` 细节时，去掉 `--summary-only` 重跑，或对目标命名空间单独运行 `--check-only --ns <ns>`。

需要优先处理独立失败时，可在上述摘要模式中增加 `--failures-only`：

```bash
calcit calcit.cirru --check-only --all-defs --summary-only --failures-only --format edn
```

该选项只省略 `blocked` 定义行，保留失败及级联诊断、advisory、完整 summary 计数和退出码。JSON 输出包含 `data.failures_only: true`，EDN 输出包含 `:failures-only true`；需要查看被阻塞的定义及依赖链时，去掉此选项重跑。它要求 `--summary-only` 与 `--all-defs` 或 `--keep-going`，不适用于 `--ns`。

若希望进一步折叠所有下游受阻与级联错误、只聚焦根因失败并按相同诊断聚合重复位置，可在 `--check-only --all-defs` 或 `--check-only --keep-going` 上增加 `--root-cause-only`（可单独使用，也可与 `--summary-only` 组合，支持 `human`、`edn`、`json`）：

```bash
calcit calcit.cirru --check-only --all-defs --root-cause-only
calcit calcit.cirru --check-only --all-defs --root-cause-only --format edn
calcit calcit.cirru --check-only --all-defs --summary-only --root-cause-only --format json
```

该选项只保留根因 `failed` 定义（省略 `passed`、`blocked` 与 `cascaded` 行；若无独立 `failed` 而仅有 `cascaded` 时保留 `cascaded` 避免空报告），同时保留完整的 `summary` 计数、advisory 与非零退出码；结构化输出新增 `root_cause_only`（EDN 为 `:root-cause-only`）、`suppressed_downstream`（被折叠的下游定义数，EDN 为 `:suppressed-downstream`）以及按 `(code, message, hint)` 聚合的 `root_cause_groups`（EDN 为 `:root-cause-groups`，保留出现次数与全部 `definition` / `path` 位置）。需要查看完整依赖链和下游诊断时，去掉 `--root-cause-only` 重跑。它要求 `--check-only`（含 `js --check-only`）配合 `--all-defs` 或 `--keep-going`，不适用于 `--ns`。

若希望在单次检查报告中直接获取调用点片段以及调用者、被调符号的紧凑签名，可额外传入 `--include-schemas`（可与 `--root-cause-only`、`--summary-only` 组合，支持 `human`、`edn`、`json`）：

```bash
calcit calcit.cirru --check-only --all-defs --root-cause-only --include-schemas --format edn
calcit calcit.cirru --check-only --all-defs --root-cause-only --include-schemas --format json
```

该选项在每条诊断上附带紧凑的 `snippet`（调用点 Cirru 片段）、`caller` 与 `callee` 符号键，并在报告顶层附带去重排序的 `schemas` 表（EDN 为 `:schemas`，每项为 `symbol` 与单行规范 `schema`），同时标记 `include_schemas: true`（EDN 为 `:include-schemas true`）；未传该选项时输出保持原样不变。它同样要求 `--check-only`（含 `js --check-only`）配合 `--all-defs` 或 `--keep-going`，不适用于 `--ns`。

每个 definition 独立得出结论：根集合按命名空间与定义名排序，依赖图按强连通分量的依赖顺序检查，
已确认失败的依赖让调用者标记为 `blocked`。因此结果与 Snapshot 中的定义顺序、命名空间加载顺序、其他无关 definition
是否存在都无关；回归测试比较了不同创建顺序下的完整报告。core 内置 `&runtime-implementation` 占位符没有源码函数体，
与 `--check-only --ns` 一致，不参与检查。

多入口项目的 `--all-defs` 会加载各 entry 声明的模块，以检查整个项目。即使显式选择 `--entry server`，客户端定义仍可解析其入口声明的模块。要单独验证服务端入口及其依赖，请运行 `calcit --entry server --check-only`。

当 Snapshot 的多个 entry 声明了不同的 `:target`（例如 `default` 为 `:browser`、`server` 为 `:node`）时，`--check-only --all-defs`
按各 entry 自身的 `:target`、`:type-slots` 与 `:feature-policy` 分别检查每个 entry 的可达闭包，并把多个 entry
共同可达的定义在每个相关目标下都验证一遍，因此跨目标调用（例如浏览器入口或共享助手误调用 Node 专用 FFI）仍会报
`E_TARGET_MISMATCH`。尚未被任何 entry 接线的项目定义按以下优先级归属目标：定义自身声明的 `:ffi :target`、
所在命名空间唯一归属的 entry 目标、传递依赖与 schema 引用的唯一 `:ffi :target`，否则回退到当前选中的 entry；
若未接线定义同时混用多个目标的 FFI，回退检查同样会报 `E_TARGET_MISMATCH`。单 entry 或单一目标项目保持原有行为，
所有项目定义均在当前选中 entry 的上下文下检查。

`--all-defs` 的开销接近一次 `--keep-going`。在 release 构建、5 次取稳定值的测量中，calcit-core
（395 个源码定义）为 default 约 160ms、`--all-defs` 约 190ms；Respo main（0.16.114-alpha.8，386 个定义）的
`--keep-going` 约 295ms、`--all-defs` 约 356ms。因此类库 CI 可以把它作为 `--check-only` 之外的常驻门禁。

频繁的小步迁移可使用 `--check-only --incremental`。当活动 entry 的 init/reload dependency closure、严格策略与动态方法策略均未变化，
该模式复用上一次成功结果，并以 `preprocessing-cached=true` 明确报告；闭包外定义变化不强制重跑。缓存不保存 compiled AST、warning
或 error，失败检查不会成为后续命中依据。reachable definition/schema、namespace import、entry type-slot、feature policy、编译器或 core input
变化会冷启动。闭包证据缺失或含 unresolved dependency，以及 module load 失败时会执行普通检查或明确 bypass，均不会复用或更新旧的成功标记。
不依赖单个定义编译的 Snapshot 级诊断每次都重新扫描，命中缓存时也一样：`E_BROAD_TYPE` 照常让检查失败，0.37.0 删除的裸 `& T` rest 写法和字符串
type slot 绑定照常报 `E_LEGACY_SYNTAX`，`W_OPEN_FAMILY` 汇总在通过后打印，与不带 `--incremental` 的 `--check-only` 一致。
`--keep-going` 仍用于收集完整结构化诊断，两者不可组合；CI 与发布门禁继续运行不带 `--incremental` 的冷检查。

> **已删除开关**：`--compat-types` 已在 0.41.0 删除，`--strict-types` 已在 0.52.0 删除，两者均无兼容替代（严格诊断始终默认开启；预检入口请使用 `--check-only`）。旧命令行会明确报 `"was removed in 0.41.0"` 或 `"was removed in 0.52.0"`，见 [upgrade.md](upgrade.md)。

```bash
calcit --check-only
calcit js
```

所选 entry 未设置 `:feature-policy :js-ffi` 时，默认严格诊断在内存中采用 `:error`，不改写 Snapshot。

`--check-only` 另会在 stderr 以 `Notes:` 列出建议级诊断，例如 `W_OPEN_FAMILY`；`--keep-going` 与 `--all-defs` 的报告也包含它们。建议级诊断不是 warning，不会使检查、运行或代码生成失败，也不计入退出码；依赖项和 core 内部的调用不报告。
旧 entry 可显式设置 `calcit config set feature-policy.js-ffi warn`（或 `allow`）与 `calcit config set feature-policy.dynamic warn`（或 `error`）分阶段迁移，并用
`calcit config show` 核对策略。默认严格诊断也包含定位到源码的未类型化 JS FFI 检查；开启 `feature-policy.dynamic` 后还会报告未隔离在 `:js-ffi` 或 `(:open ...)` 边界内的 `Dynamic`/`AnyFn`/`AnyStruct`、`unsafe-coerce` 与未注解 `defref`（`W_DYNAMIC_BOUNDARY_REQUIRED` / `E_DYNAMIC_BOUNDARY_REQUIRED`）。
开放数据边界可以保留经过审阅的 `Dynamic`；是否能进入具体类型操作由编译器 warning/error 决定，
不由数量预算决定。

There is no switch that turns the strict diagnostics off. The former
`--compat-types` escape hatch was removed in 0.41.0; a command line that still
passes it fails before running and points to the upgrade notes. The read-only
`analyze weak-types --only dynamic-method` report still lists every dispatch strict checking
would reject, because it is a migration inventory and does not decide whether
code passes.

`--no-proof-audit` keeps every other strict diagnostic but skips the default
assertion-proof audit (#2121) for check-only (including `--check-only --ns`), run and `js`. Use it for
programs that deliberately exercise open `Dynamic` idioms, such as Calcit's own
`calcit/test.cirru`. Setting `CALCIT_PROOF_AUDIT=0` in the environment has
the same effect for every command of a run; Calcit's own CI check-all uses it for
its fixture programs.

普通业务与库代码中残留的运行时谓词（`nil?`/`non-nil?` 及 `list?`/`map?` 等；旧 `type-of` 与 `struct?` 已在 `0.62.0` 物理移除并报 `E_REMOVED_CORE_FUNCTION`）默认以 `E_RUNTIME_TYPE_PREDICATE` 阻断；`--deny-migration-warnings`（或环境变量 `CALCIT_DENY_MIGRATION_WARNINGS=1`）会进一步将显式 `(:open :reflect)` / `(:open :decode)` 边界上降级保留的 `W_RUNTIME_TYPE_PREDICATE` 警告升格为阻断错误，覆盖 `--check-only`（含 `--ns` / `--incremental`）、直接运行与 `js` / `wasm` / `wasi`，用于核对已清零运行时谓词的仓库。
`calcit analyze weak-types --only legacy-migration [--summary-only] [--format edn|json]` 提供只读的静态源码盘点（汇总 `legacy-nil`、`legacy-dynamic-style` 与 `runtime-type-predicate`）；丢弃位置或 `Unit` 尾位置的空 `(;nil)` 应直接改写为 `&unit`（旧 `legacy-comment-nil-v1` 规则已在 0.79.0 退役，需批量迁移旧项目时可使用 `0.78.x` CLI）。

```bash
calcit calcit.cirru --no-proof-audit --check-only
```

Strict preprocessing also rejects two constructs that manufacture `nil`
implicitly:

- `E_LEGACY_SYNTAX`：`?` 参数会把省略的实参绑定到 `nil`。移除该标记，将末尾参数
  声明为 `Option<T>`；省略实参时由 Calcit 插入 `Option :none`，显式调用则写
  `Option :some value` 或 `Option :none`。
- `E_NIL_LITERAL_FORBIDDEN`：`%{}?` / `&%{}?` 已退役，所有模式都拒绝隐式
  `nil` 填充。改用直接构造器（如 `Person :name |Ada`）明确提供字段；可缺失字段应声明为 `Option<T>` 并使用 `Option :none`。
- `E_NIL_LITERAL_FORBIDDEN`: a function declared to return `Unit` actually returns the
  distinct `Nil` value. Replace returned `nil` / `;nil` with `&unit`, or end the
  body with an effect that already returns Unit. Intermediate nil expressions
  are not classified as the function return.
`map-kv` and the Map method `.map-kv` were removed in 0.41.0, together with
their `E_NIL_CALLBACK_SENTINEL` and `W_MAP_KV_UNPROVEN_CONTRACT` /
`E_MAP_KV_UNPROVEN_CONTRACT` gates. A call now reports the removed name and
points to `filter-map-kv` with `MapEntryDecision :keep key value` or
`MapEntryDecision :drop` (or `map-list-kv` for a `List<U>` result).

Partial Struct construction is not auto-fixed because the
compiler cannot infer whether an omitted business field should become
`Option<T>`, gain a default, or be supplied by the caller.

Strict preprocessing also reports `E_SCHEMA_DEF_MISMATCH` when a public
function or macro contract uses bare `List`, `Map`, `Set`, or `Ref`. The error
includes the exact schema path whose missing type argument became Dynamic. Add
concrete arguments, use a declared `:generics` variable when positions are
related, or spell `Dynamic` explicitly only for a reviewed open boundary. For
example, migrate `List` to `(:: List T)` with `:generics ([] T)`; an intentional
open boundary is written `(:: List Dynamic)` so analysis can distinguish it
from accidental omission.

`E_UNBOUND_TYPE_SLOT` rejects a reachable function or macro contract that uses
`*slot` without a binding in the selected entry. Bind a concrete nominal type
with `calcit config set-type-slot :slot namespace/definition`. A `Dynamic`
binding does not count as bound. Since 0.37.0 a `Dynamic` binding, and an
unbound slot outside strict project source (including slots used by dependency
code that the entry leaves unbound), fail the check with `E_UNBOUND_TYPE_SLOT`
too; they are collected and reported together after the other diagnostics (in
0.36.x they were the `W_UNBOUND_TYPE_SLOT` note). Since 0.36.x bindings are
written as symbols (`:dispatch-op 'app.schema/Op`); since 0.37.0 a string
binding fails to load with `E_LEGACY_SYNTAX` (0.36.x reported the
`W_TYPE_SLOT_STRING` note), and `calcit edit format` rewrites it.

`E_BROAD_TYPE` rejects a reachable project function when
neither its root schema nor an embedded `Fn` hint provides a structured
contract. It also rejects a programmatically supplied macro that reaches
preprocessing without a structured root schema; a nested function hint is not
macro-contract evidence. Replace a missing or whole-`Dynamic` root with a
structured `Fn` or phase-aware `Macro` contract. Existing embedded `Fn` hints
remain valid function evidence during Snapshot migration. Normal Snapshot-loaded macros are validated earlier: a
legacy runtime `Fn` or whole-`Dynamic` macro schema fails during loading with its
definition path. When a boundary is genuinely open, keep `Dynamic` only in the
specific argument, return, or `Expr<Dynamic>` position so `analyze weak-types`
can report and baseline that exact decision.

`E_ERASED_GENERIC_RELATION` rejects a project call when a `Dynamic` argument
occupies a declared generic position that is related to another argument,
variadic item, nested type, or return position. For example, passing `Dynamic`
to `Fn<T>(T) -> T` prevents strict preprocessing from proving the promised
input/output relationship. Narrow or validate the value before the call. If
the callee is intentionally open, put that operation behind a small adapter
whose structured contract does not claim the generic relationship.

当公开集合函数使用 `C: Mappable` 一类 trait facade 时，receiver 的具体 payload
关系可能要等到 List、Set、Map、Option 或 Result 实现被选中后才完整。严格模式会把
这份 receiver-specialized contract 交回同一套类型 proof：`List<Dynamic>` 可以交给
继续接受并返回开放值的 callback，但不能交给只接受 `Number` 等具体类型的 callback。
失败仍使用 `E_ERASED_GENERIC_RELATION`，并报告 callee、参数位置、实际 callback、
特化后的期望契约以及显式 decode/narrow 建议；这里不另设 callback 扫描器或 warning。

当显式开放的值（由 `:schema`、`the` 或 `fn-type` 声明为 `Dynamic`、`List<Dynamic>` 等的参数，或用 `let` 从中取出的元素）
进入不含泛型关系的具体参数时，例如
`Fn(Number) -> Number` 的参数、`inc` 的参数或 `Data :number` 的 payload，严格模式报告
`E_CALL_ARGUMENT_UNPROVEN`，并定位到该实参。先用谓词收窄或 decode 证明值的类型，
再调用具体函数；开放值仍可保存、转交给 `Dynamic` 参数或经泛型函数传递。

If a typed operation directly introduced the open value, the error includes a
single bounded origin and migration direction. The first supported trace is
`Map<K,Dynamic> -> get -> Option<Dynamic> -> generic consumer`: human output
names the receiver and source path, while JSON diagnostics include a
`provenance` array with `operation`, `definition`, `path`, `type`,
`output_type`, `flow`, and `migration`. Direct `Dynamic` arguments do not gain
a speculative trace.

`E_CALL_ARGUMENT_UNPROVEN` rejects a project call when an explicitly open
`Dynamic` value, or a matching container with a `Dynamic` member, enters an
argument whose contract contains a closed Struct or Enum. Decode text with
`parse-cirru-edn-as` / `try-parse-cirru-edn-as`, decode an evaluated host value
with `decode-map-as` / `try-decode-map-as`, or validate and narrow it inside a
small typed FFI adapter. The diagnostic identifies the argument and target
contract. A type slot
bound to a Struct/Enum contract is resolved before this check, so entry-level
and scoped slot configuration cannot erase the nominal boundary. Cyclic slot
bindings are treated conservatively as protected boundaries instead of being
followed recursively or allowed to bypass the strict check.

Default strict diagnostics report `E_STRUCT_CONTRACT` for hand-written
`&get-raw`, `record-get` / `&struct:get`, raw `&%{}`, and `&struct:nth` without matching
nominal layout evidence. Use Option-returning collection lookup, named Struct
field syntax, and the public `%{}` constructor. Core/reviewed macro lowering,
reusable `defimpl` access, evidence-complete persisted constructors whose fields
exactly match one concrete Struct, and indexed IR whose index/tag agrees with
the concrete receiver layout remain valid.

For a focused, machine-readable inventory that excludes unrelated type and FFI warnings, use the dedicated analysis command:

```bash
calcit analyze weak-types --only dynamic-method
calcit analyze weak-types --only dynamic-method --summary-only --format json
calcit analyze weak-types --only dynamic-method --deps
```

默认只查看项目命名空间；`--deps` 包含可达依赖。此命令始终是只读定位报告，不能用命中数量判断类型正确性；CI 应运行默认严格 `--check-only`。

要在当前 entry target 下检查显式选择的公开 namespace 中全部定义，使用：

```bash
calcit --entry node calcit.cirru --check-only \
  --ns package.shared --ns package.node --format json
```

`--check-only --ns` 要求 entry 声明 target，可与 `--deps`、`--summary-only`、`--format human|edn|json` 组合，不能与 `--keep-going`、`--all-defs` 或 `--incremental` 同用。未声明 `:ffi :target` 的定义为共享定义；目标不匹配会在预处理前失败。默认只接受项目 namespace，显式 `--deps` 才允许已加载的依赖与 core namespace。零匹配和不完整检查都会失败。所选 definition 全部通过普通检查后，再按默认证明审计逐个检查一遍，与普通 `--check-only` 报告同样的 `E_FN_RETURN_UNPROVEN`、`E_CALL_ARGUMENT_UNPROVEN` 等诊断；`--no-proof-audit` 或 `CALCIT_PROOF_AUDIT=0` 跳过这一步。与普通 `--check-only` 相同，证明审计只覆盖项目命名空间，`--deps` 选入的依赖命名空间只做普通检查。结构化输出（`analyze.check-public` schema version 1）返回已检查的定义 ID、逐定义状态、诊断、完整性、耗时及 scope revision；`--summary-only` 只省略详细结果。内置 core 的 `:builtin` 运行时占位符报告为 `intrinsic`，它们没有 Calcit 函数体，其他源码定义仍严格预处理。

### Macro Expansion Metrics (--macro-metrics)

Use opt-in macro metrics to profile compile, check, and hot-reload work without
changing normal CLI output:

```bash
cargo build --release --bin calcit
target/release/calcit --macro-metrics --check-only calcit/test.cirru
target/release/calcit --macro-metrics --check-only /path/to/respo/calcit.cirru js
```

The CLI writes one `macro-expansion-metrics: {...}` JSON record to stderr when
it exits. Timing fields use nanoseconds. Per-macro and total evaluator and
post-preprocess times are exclusive: when a nested macro starts, its parent's
timer pauses, so totals do not double-count recursive expansion work.

The report records general-evaluator fallbacks, cache misses, miss reasons, and
bypass reasons. Watch mode keeps a conservative raw-expansion cache for macros
with strict signatures and no compile-time capabilities. Entries are scoped to
stable source call sites and validate the macro identity, signature, exact input
syntax (including locations), and gensym sequence before reuse. Legacy,
effectful, runtime-evaluator, unstable-call-site, and non-watch calls report an
explicit bypass reason. `cacheInvalidations` separates changed macro definitions,
signatures, inputs, and gensym sequences; a cache hit skips macro evaluation but
still preprocesses and type-checks the emitted expansion.

The cache deliberately targets repeated preprocessing during hot reload. A
normal once-mode build does not populate it, avoiding cold-build memory and
cloning overhead. It does not cache post-preprocess results yet, so helper/import/
type dependency invalidation for that higher-ceiling optimization remains future
work.

Reproducible release-mode baseline from 2026-08-25 (three warm runs, median):

| Project | Revision | Expansions | Evaluator | Post-preprocess | General fallback |
| --- | --- | ---: | ---: | ---: | ---: |
| Calcit test snapshot | `32883223` | 2,432 | 20.21 ms | 52.61 ms | 2,432 |
| Respo JS check | `be8141e` | 1,414 | 14.24 ms | 35.50 ms | 1,414 |

Calcit's highest post-preprocess costs in the median run were `assert=`
(21.66 ms), `let` (10.16 ms), `def` (5.39 ms), and `fn` (4.20 ms). Respo's
were `let` (11.53 ms), `def` (4.71 ms), `fn` (2.92 ms), and `cond` (1.87 ms).
These results prioritize common structural macros and post-expansion processing
for the typed Macro IR phase; they do not claim application runtime gains.

### Native Async FFI Metrics (--ffi-metrics)

Use opt-in native async FFI metrics when a server or integration test needs a
machine-readable backpressure and lifecycle sample:

```bash
calcit --ffi-metrics --entry server
```

On normal exit or bounded Ctrl-C shutdown, the CLI writes exactly one
`ffi-async-metrics: {...}` JSON record to stderr. Business stdout remains
unchanged. The versioned report contains totals and stable module/method rows
for active, closing, and completed tasks; current queue depth, bytes, and oldest
age; enqueue/coalesce/queue-full/dequeue/purge counts; response deadline
timeouts; and cancellation requests, successes, and failures. Completed tasks
are folded into bounded module/method aggregates rather than retained one by
one. No payload is copied into or printed by the report.

使用 `--ffi-metrics` 可在服务或集成测试正常退出、或完成有界 Ctrl-C 关闭时，
向 stderr 输出唯一一条 `ffi-async-metrics: {...}` JSON 记录，不改变业务
stdout。报告按 module/method 汇总当前与已完成 task、queue backlog、oldest
age、enqueue/coalesce/queue-full/dequeue/purge、response deadline timeout 与
cancel 请求/成功/失败；已完成 task 只进入有界聚合，不逐项长期保留，也不会
复制或打印业务 payload。

### Hot Reloading Configuration

**--init-fn**: Override the main entry function:

```bash
calcit --init-fn app.main/start!
```

**--reload-fn**: Specify function called after code reload:

```bash
calcit --reload-fn app.main/on-reload!
```

**--reload-libs**: Force reload library data during hot reload (normally cached):

```bash
calcit --reload-libs
```

### Config Entry (--entry)

Use a specific entry from `calcit.cirru`. Without this option Calcit selects `entries.default`; the selected entry's `:mode` chooses native execution or JS emission:

```bash
calcit --entry test
calcit --entry production
```

```cirru.no-check
:entries $ {}
  :default $ {} (:mode :js) (:init-fn 'app.main/main!) (:reload-fn 'app.main/reload!)
  :test $ {} (:mode :native) (:init-fn 'app.test/main!) (:reload-fn 'app.test/reload!)
```

The explicit `js` subcommand remains a compatibility/debug override. Prefer configuring `:mode` so the same entry is invoked consistently by developers and CI.

### Asset Watching (--watch-dir)

Watch additional directories for changes (e.g., assets, styles):

```bash
calcit --watch-dir assets/
calcit --watch-dir styles/ --watch-dir images/
```

## Common Usage Patterns

```bash
# Development with watch mode
calcit -w --reload-fn app.main/reload!

# Production build
calcit js --emit-path dist/

# JS watch mode
calcit js -w --emit-path dist/

# Testing single run
calcit --init-fn app.test/run-tests!

# Debug mode with full stack traces
calcit --reload-libs

# CI/CD environment
calcit --disable-stack

# Compact strict-mode verification summary
calcit fix --workflow strict --verify --summary-only
```

`calcit ir` 仅用于编译器内部表示与生成结果调试，不是普通应用的运行目标或 CI 完成证明。只有排查该层问题时才查看 `calcit ir --help`；日常项目验证仍使用直接运行、`--check-only`、`test` 或目标明确的 `js` / `wasm` / `wasi`。

`calcit ir --sources-only --emit-path <dir>` 只写出给阅读工具（如 calcit-viewer）使用的 `:meta`、`:configs` 和 `:sources` 到指定输出目录（覆盖顶层 `--emit-path`），跳过展开后的 `:files`。`:sources` 按命名空间列出每个定义的原始源码、文档、声明 schema、编译器采用的类型、依赖与调用关系（`:deps` / `:calls` / `:callers` / `:referenced-by`）、按源码路径记录的推断类型、内容哈希、分层 `:layer`、`:features` 以及名义类型拓扑（`:shape` / `:traits` / `:implementors`），详见[开发调试](debugging.md#给阅读工具的-sources)。

## 跨 CLI 磁盘预处理缓存

自 `0.70.0` 起，短生命周期的 CLI 调用默认在 `<project>/.calcit/cache/` 维护两层二进制（`rmp-serde`）外部依赖磁盘缓存，加速未变化依赖模块的重复加载与预处理：

- **模块快照缓存（`mod-snap-<key>.rmp`）**：缓存已解析并通过 schema 校验的外部模块 `Snapshot`、传递源文件哈希、模块解析映射与 JS FFI 命名空间来源。
- **外部依赖预处理缓存（`dep-prep-<key>.rmp`）**：缓存未变化外部依赖命名空间中无告警的已预处理 `CompiledDef` 结果。

环境变量控制：

- `CALCIT_CACHE_DIR=<dir>`：将磁盘缓存目录重定向到指定路径（默认 `<project>/.calcit/cache/`）。
- `CALCIT_NO_DISK_CACHE=1`（亦接受 `true` / `yes` / `on`）：关闭全部磁盘缓存并强制冷加载与冷预处理。

失效与容错策略：

- 缓存键绑定编译器 ABI 指纹（版本号、内嵌 `calcit.core` 修订、操作系统/架构、构建档位及可执行文件元数据）、外部依赖内容哈希、entry type-slot 以及全部生效的编译与策略开关（`strict_types`、`static_core`、证明审计、`deny_migration_warnings`、entry target、feature policy、Perceus `RefSafe` 与运行模式）；任意变化均自动切换桶或失效。
- 写盘采用同目录临时文件原子重命名；缓存缺失、过期、不可读或损坏时静默回退到冷编译，不改变 CLI 输出与退出码。

## 语义引用与传递影响面（`query refs`）

修改函数签名、结构体字段、枚举变体、trait 方法或效应前，可通过 `calcit query refs` 定位直接语义引用，或加 `--transitive` 一次展开多跳反向调用链与受影响的 `:entries` / 挂载 `:tests`：

```bash
# 直接（1-hop）语义引用（默认行为，不返回传递字段）
calcit query refs app.schema/User:email --format edn

# 传递影响面分析：BFS 遍历反向引用图（环安全），返回 depth、via、affected-tests 与 affected-entries
calcit query refs app.schema/User:email --transitive --format edn

# 限制最大展开跳数（--max-depth >= 1，仅可与 --transitive 组合使用）
calcit query refs app.core/leaf --transitive --max-depth 2 --summary-only --format json
```

- 不传 `--transitive` 时，human、`--format edn` 与 `--format json` 保持 100% 向后兼容。
- 启用 `--transitive` 后，结果按 `(depth, definition)` 确定性排序，`depth = 1` 表示直接引用方，`depth >= 2` 表示传递引用方；`affected-entries` 汇总快照中所有可达任意受影响定义的 `:entries` 入口名称。

## Snapshot 语义差异

升级 review 统一使用现有 `analyze program-diff` 入口，不再增加独立的 diff/query 命令：

```bash
# 工作区相对 HEAD 的人类可读 Markdown/tree 报告
calcit calcit.cirru analyze program-diff HEAD

# 自动化默认选择 Cirru EDN；JSON 只作为显式互操作格式
calcit calcit.cirru analyze program-diff HEAD --format edn
calcit calcit.cirru analyze program-diff HEAD --format json

# 比较两个 Git revision
calcit calcit.cirru analyze program-diff main --base v0.15.5 --format edn

# 任何 definition 的 schema 槽位被放宽（如改成 Dynamic）时以非零状态退出
calcit calcit.cirru analyze program-diff HEAD --format edn --fail-on-widening
```

结构化结果包含 Snapshot path、before/after content revision、稳定分类、受影响 definition 与是否需要 semantic review。`canonical-format-only` 表示原始文件字节不同、但解析后的 Snapshot 没有配置、schema、definition 或可执行表达式变化；它只能减少文本 diff 的人工确认，不能替代 strict check、测试或运行时验证。`--def` 保留原有的交互式 tree diff，目前只支持 human 输出；自动化证据应省略 `--def`，在同一份 Snapshot 报告中筛选 `:changes`。

Git revision 一侧是只读历史：如果它仍使用已退役的类型存储写法（如 EDN `:: 'StructDef` schema 或 `::`/`{}` 代码类型），`program-diff`（含 `--def`）与 `call-graph-diff` 会在内存中套用 `calcit edit format` 的同一迁移再比较，并在 stderr 提示；Git 内容不变。只有存储写法不同时报告 `canonical-format-only`，真实的 schema 放宽仍按 `schema-signature` 分类。工作区一侧仍走严格加载，请先运行 `edit format`。`edit format` 本身也无法迁移的表示（如 0.33.0 移除的 `Optional<T>`）会以原诊断报错，不会当作等价。

schema 按持久化合同比较，包括 `Struct` / `StructDef` 等值类别、函数 feature 与缺失标注和显式 `Dynamic` 的区别；诊断中的缩写或截断不决定是否变化。实际变更使用现有 `schema-signature` 分类并要求 semantic review，等价的 Map/Set 重排保持不变。互不包含的类别变化记为 `changed`；`--fail-on-widening` 只拒绝已证明的放宽，其他合同变化通过 `:semantic-review-required` 评估。

### 公共 API 兼容性与 SemVer 差异（`analyze api-diff`）

发布前需要判断两个 Snapshot 文件之间的公共契约变化属于 `breaking`、`additive`、`patch` 还是 `none` 时，使用 `analyze api-diff`：

```bash
# 对比旧 Snapshot 与当前默认 calcit.cirru（Markdown 人类可读输出）
calcit calcit.cirru analyze api-diff old.cirru

# 显式传入两个 Snapshot 文件，输出 Cirru EDN 或 JSON
calcit analyze api-diff old.cirru new.cirru --format edn
calcit analyze api-diff old.cirru new.cirru --format json
```

该命令比较非测试命名空间的公开定义、schema（参数/返回型变、arity、函数及回调 `:features`）、`defstruct` 字段、`defenum` 变体、`deftrait` 成员与要求、`defunion`/`deftype` 与 `defimpl`，输出标准 SemVer 的 `recommended-bump`（`major` / `minor` / `patch` / `none`）以及 `0.y.z` 阶段的 `pre-1-0-bump`（`breaking` 对应 `minor`，`additive`/`patch` 对应 `patch`）。

## WASM preview 命令

WASM 支持范围不能与 Calcit 表层语义混淆：macro 在编译前展开，类型已证明的普通方法可经过静态 lowering 与泛型单态化编译，不需要为了目标后端把调用改成 native call。开放 Dynamic、运行时派发、未闭合的 ABI 或尚未实现的宿主能力则需要逐项检查；`query type --format edn` 的方法证据也不代替实际目标编译与运行。各构造的支持状态、所需类型证据与 `E_WASM_*` 诊断见 [WASM 支持矩阵](../installation/wasm-support.md)。内部字符串内存保存 UTF-8 字节长度，不改变 `.len` 使用 Unicode 标量数量的公开契约。

`calcit wasm` 生成面向 browser/embedded host 的 core module；`calcit wasi` 默认生成 WASI 0.3.1 `wasi:cli/command` Component，支持零参数入口、`get-args`、`get-env`、`println` / `eprintln` / `echo`、`quit!` 整数退出码、`read-stdin-text`、`unix-time-ms` / `monotonic-time-ms`、`wait-ms`、`secure-random-bytes` 以及 `FsPath .read-text` / `.write-text!` / `.read-dir` / `.walk-dir`；正常返回时退出码为 0。显式传 `calcit wasi --boundary native` 仍生成可由 Wasmtime 等 WASI host 启动的 Preview 1 command core module。通用的 `calcit wasm --boundary component` 输出供 Component tooling 包装的 core module，不等价于 WASI 0.3.1 command。两个命令把 Snapshot 路径放在子命令之后，并分别通过 help 暴露输出契约：

```bash
calcit wasm calcit.cirru --emit-path js-out
calcit wasm -w calcit.cirru --output target/core/program.wasm
calcit wasm calcit.cirru --boundary component --emit-path target/component-core
calcit wasi calcit.cirru --emit-path target/wasi-03-command
calcit wasi --watch calcit.cirru --entry http --world http --emit-path target/wasi-http-proxy
calcit wasi calcit.cirru --entry wasi-server --world realtime --emit-path target/wasi-realtime
calcit wasi calcit.cirru --boundary native --emit-path target/wasi-command
wasmtime run -S p3 -W component-model-more-async-builtins=y -W component-model-async-stackful=y target/wasi-03-command/program.wasm
wasmtime serve --addr 127.0.0.1:8080 --max-instance-reuse-count 128 target/wasi-http-proxy/program.wasm
```

两个命令都支持 `-w` / `--watch`（子命令位置或顶层 `calcit -w <snapshot> wasi|wasm`）、`--entry`、`--init-fn`、`--reload-fn`、`--emit-path <dir>`、`--output <file.wasm>`（短选项 `-o`，与 `--emit-path` 互斥，直接写出单个 `.wasm` 文件并自动创建父目录，便于接入 `wasmcloud.toml` 的 `build_command`）和 `--check-only`。开启 `-w` / `--watch` 时，首次编译后持续监听 Snapshot `.cirru`、`deps.cirru`、依赖模块目录、`include-text` / `include-bytes` 资源文件及 `:wasi-components` / `--compose` 组件文件，变更防抖后通过干净子进程重新编译并原子替换输出 `.wasm`（遇到编译错误时打印诊断而不退出监听）。`calcit wasi` 在静态组合 `deps.cirru` `:wasi-components`（支持 Map 与 List 两种声明形状）时，若条目指定了 `:sha256`，会在编译期强制校验 64 位十六进制格式及 provider `.wasm` 文件的实际 SHA-256 摘要，非法或不匹配时以 `E_WASI_COMPOSE` fail-closed 拒绝产出（显式 `--compose <iface>=<path.wasm>` 覆盖时不继承 `deps.cirru` 中的旧 `:sha256`）。两者的 `--check-only` 都会执行目标能力验证与完整的干跑 codegen（但不写出 `program.wasm`），其中 WASI 0.3 Component 还会完成封装验证，避免 check 通过而实际编译失败。WASI command 的 init definition 必须为零参数；Component 路径还要求显式 `Unit` 返回 schema，避免把 `Result` 等返回值悄然当成成功退出。`read-stdin-text`、`unix-time-ms`、`monotonic-time-ms`、`wait-ms`、`secure-random-bytes` 以及 `FsPath .read-text`、`.write-text!`、`.read-dir` 与 `.walk-dir` 已在 Component 路径支持，旧 `.write-text` 已在 0.29.0 退役，调用报告 `E_REMOVED_SYNTAX`，应改用 `.write-text!`。编译器还会沿入口的直接调用链与可达闭包依赖图检查失败的依赖，不会把核心包装函数变成运行时 trap。通用 `defwasm-export` 以 `E_WASI_COMMAND` 拒绝，不会悄然丢弃。使用标准流、文件系统或 `wait-ms` 的 Component 在 Wasmtime 49 中需要上述两个 `-W` 选项；未使用异步流的纯计算、参数、环境变量、时钟和随机数命令仍可只用 `-S p3`。

WASI command 中的 `try-parse-cirru-edn-as` 与 `format-cirru-edn` 直接使用编译器已经推导出的闭合类型，不在运行时探测值类型。当前支持标量、递归 `List<T>`、标量 key 的 `Map<K,V>`，以及闭合 Struct field 和 Enum payload；core `Option<T>` / `Result<T,E>` 复用相同的 nominal Enum 路径。支持格式化与往返的标量为 `Nil`、`Bool`、`String`、`Tag`、`Number`、`Float32`、`Float64` 与全部整型 refinement（`Int8`、`UInt8`、`Int16`、`UInt16`、`Int32`、`UInt32`、`Int64`、`UInt64`）；其中 `format-cirru-edn` 通过运行时最短十进制展开与原生 `cirru_edn` 对齐 `0`、`-0`、指数范围及 `NaN` / `inf` / `-inf` 拼写，`try-parse-cirru-edn-as` 可完整往返十进制有限数值（`NaN` / `inf` / `-inf` 非有限字面量暂未纳入 typed parser）。Struct 输入使用 `%{} 'TypeName (:field value)`，Enum 输入使用 `%:: 'TypeName 'variant payload...`；名称、字段或 variant、payload 数量与递归 shape 都必须与声明完全一致。重复、缺失、未知项和数值越界都会返回 `Result :err`。格式化按声明字段或 variant 顺序生成 canonical Cirru EDN；开放 `Dynamic`、anonymous Enum 和其他未支持类型在 codegen 阶段明确拒绝，不会生成近似数据。

`calcit wasm --boundary component` 复用同一 WASM 入口，只输出供 Component tooling 包装的 core module，
不新增 component/WIT 顶层命令；WIT 生成与 runnable Component packaging 由独立的 `calcit-bindgen` 负责。
同步/异步类型闭包、流 adapter、Canonical ABI 限制与当前验证状态统一见
[WASM Component 边界](../installation/wasm-component-boundary.md)，此处不维护第二份能力清单。

WASM 可根据已解析的静态 callee 与函数参数 schema，特化携带非逃逸 inline closure 的普通函数调用；闭包在创建位置捕获词法局部值，因此 `Option.map`、`Result.map` 等静态方法不需要各自的 backend 拦截规则。动态 callee、可变参数函数、闭包逃逸与递归特化仍以 `E_WASM_TARGET` 明确失败，不会生成 `nil`、`0` 或失去捕获环境的替代实现。

WASI command 继续使用与原生、JavaScript 相同的 `get-env` 和 `get-args` API。Preview 1 路径两者均可用；WASI 0.3 Component 的 `get-args` 通过 `wasi:cli/environment@0.3.1#get-arguments` 返回包含第 0 项的完整 `List<String>`。`get-env` 从同一接口的 `get-environment` 按名称查找，保留 `Option<String>`：未设置时为 `Option :none`，已设置为空字符串时为 `Option :some |`；非 ASCII 名称和值按 UTF-8 字节精确比较和复制。宿主只会提供显式授权的环境变量，例如用 `wasmtime run -S p3 --env CALCIT_TEST=你好 program.wasm`。Preview 1 与 Component 的内存 ABI 都只存在于编译器内部，不进入 Calcit 源码接口。

`println` 和 `echo` 写标准输出，`eprintln` 写标准错误，保留参数间空格与结尾换行。编译器通过 `wasi:cli/stdout` / `stderr@0.3.1` 的字节流处理部分写入，支持 UTF-8 和长文本；标准输入由 `read-stdin-text` 在 Component 路径支持，Preview 1 路径以明确诊断拒绝。输出流关闭后会等待宿主 completion future 并检查结果，失败时陷阱终止，而不会误报成功。`println` 等表层函数仍不返回 `Result`，因此不要把它们当成可靠持久化或审计通道。

command init definition 正常返回时，进程状态为 `0`；调用 `quit!` 可显式设置 `0..255` 的整数退出状态。Preview 1 路径在内部调用 `proc_exit`，WASI 0.3 Component 路径调用 `wasi:cli/exit@0.3.1#exit-with-code`；Calcit 源码无需感知这两套 ABI。

版本坐标（2026-10-01）：WASI 规范 release 为 `v0.3.1`，这里使用的 `wasi:cli`、`wasi:clocks`、`wasi:filesystem`、`wasi:random` 和 `wasi:sockets` WIT package 均为 `0.3.1`，来源与校验值由 `calcit-bindgen 0.1.9` 维护；其 Component 包装依赖 `wit-component 0.258.0`。当前 CI 与[仓库标准流示例](../../scripts/wasm-validation.md#编译与验证方式)的实际运行验证使用已发布的 Wasmtime `49.0.1`；未调用标准流的命令形如 `wasmtime run -S p3 program.wasm`，调用标准流的命令还需要前述两个 async 特性开关。Wasmtime 49 内置的 p3 CLI WIT 仍标记为 `0.3.0`，但生成的 `0.3.1` Component 已用正式二进制测试参数、环境、标准输出/标准错误、退出码及拒绝路径；不能仅凭内置文件的版本文字判断兼容性，也不能把 WIT parse 当作运行验收。`calcit wasi` 默认目标已在 #1269 切换为 WASI 0.3 Component；Preview 1 保留显式 `--boundary native` 入口。

WASI command 使用 `unix-time-ms` 与 `monotonic-time-ms`。前者读取系统实时时钟（WASI 0.3 Component 调用 `wasi:clocks/system-clock@0.3.1#now`）；后者读取单调时钟（WASI 0.3 Component 调用 `wasi:clocks/monotonic-clock@0.3.1#now`），只保证同一进程内两次读数的差值有意义。两者均返回毫秒数；纳秒结果与错误码由编译器内部转换和检查，宿主失败时不会返回 `0` 或 `nil`。

同步等待使用 `wait-ms`，参数必须是 `0..4294967295` 范围内的整数毫秒，返回 `Result<Unit,String>`。零值立即成功且不调用 host；WASI 0.3 Component 调用 `wasi:clocks/monotonic-clock@0.3.1#[async-lower]wait-for` 并等待 subtask 完成，Preview 1 把非零等待转换为 `poll_oneoff` 的相对单调时钟订阅。小数、负数、溢出和宿主错误都进入 `Result :err`，不做舍入或伪造成功。`calcit wasm` 的 core module 没有默认阻塞等待协议，会以 `E_WASM_CAPABILITY` 拒绝。该 API 不改变 JavaScript callback 形式的 `timeout-call`，也不等同于 fire-and-forget 的 `async-sleep`；由于控制流、单位和生命周期都不同，自动 fix 不应改写这两个旧入口，只能提示用户选择同步 `wait-ms` 或异步 callback/task API。

安全随机字节统一通过 `secure-random-bytes` 获取。参数必须是 `0..65536` 范围内的整数，返回值为 `Result<Buffer,String>`；WASI 0.3 Component 通过 `wasi:random/random@0.3.1#get-random-bytes` 循环填充完整请求字节并释放临时块，Preview 1 由 `random_get` 填充缓冲区，宿主错误保留为 `Result` 的错误分支。Native 与生成的 JavaScript 保持相同的公开值形状，分别使用系统 CSPRNG 与 Web Crypto。`calcit wasm` 的 core module 没有默认随机数宿主协议，会以 `E_WASM_CAPABILITY` 明确拒绝。

WASI command 可通过 `FsPath .read-text`、`.write-text!`、`.read-dir` 与 `.walk-dir` 访问 host 显式预开放的目录。Calcit 路径使用 guest 侧名称，例如 host 以 `--dir ./data::/workspace` 授权后，程序访问 `workspace/input.txt`；编译器会选择最长匹配的 preopen，并只把剩余相对路径交给宿主：

```bash
calcit wasi calcit.cirru --emit-path target/wasi-command
wasmtime run -S p3 -W component-model-more-async-builtins=y \
  -W component-model-async-stackful=y --dir ./data::/workspace \
  target/wasi-command/program.wasm
```

仓库中的 [`examples/wasi-command/`](../../examples/wasi-command/) 提供了一个可直接运行的文本处理项目：它从命令行接收 guest 输入/输出路径，通过环境变量选择前缀，处理 Result 错误分支，并以稳定的非零状态码报告参数、读取或写入失败。新项目应先复用这个单一 `calcit wasi` 工作流，不需要增加包装命令。

未提供 preopen、以 `/` 开头的绝对路径、包含完整 `..` 分段的越界路径、非法 UTF-8、I/O 错误和无法继续推进的 partial I/O 都返回 `Result :err`。当前 WASI 文本读取单文件上限为 4 MiB。`.read-dir` 枚举即时子项，`.walk-dir` 通过有界迭代工作队列递归遍历子目录（最大深度 64），沿 Preview 1 cookie 或 WASI 0.3 流处理分页和截断记录，每次打开下一子目录前先关闭当前流与目录描述符，仅列出符号链接目录条目而不递归跟随，过滤 `.`、`..` 后按完整 guest path 排序；单次最多返回 4096 项，累计路径字节最多 4 MiB，单个 UTF-8 名称最多 4096 字节。超过限制同样返回 `Result :err`，避免模块为不受控输入分配过量线性内存。Calcit 不接触 raw descriptor；`calcit wasm` 的 core module 与 `calcit wasi --world http` 也不会继承文件权限，而是在 codegen 阶段以 `E_WASM_CAPABILITY` / `E_WASI_HTTP` 拒绝。

### WASI HTTP proxy (`--world http`)

`calcit wasi --world http` 生成面向 `wasi:http/proxy@0.2.12` 的 Component，只导出 `wasi:http/incoming-handler@0.2.12`。由于 `command` 默认入口是零参数 `Unit`，HTTP 项目应使用单独的 `--entry http`（或专用 HTTP Snapshot，如仓库内的 `tests/fixtures/wasi-http-proxy.cirru` 与 `tests/fixtures/wasi-http-db.cirru`），其 `:init-fn` 必须具有显式 schema `Fn HttpRequest (-> (Result HttpResponse String))`，且不能再声明额外的 `defwasm-export`。`calcit.core` 提供 `HttpMethod`、`HttpHeader`、`HttpBody`、`HttpRequest` 与 `HttpResponse` 五个名义类型；每次请求处理返回后会自动重置 Request Scratch Arena，同时保留该实例内的 `defref` 持久化状态。注意 Preview 2 组件在 `wasmtime serve` 下的默认实例复用上限为 `--max-instance-reuse-count 1`（每次请求新建实例），如需在单实例内跨请求保留 `defref` 状态应显式提高上限（例如 `--max-instance-reuse-count 128`），且 `defref` 状态仅在被复用的单个实例内持久、不会跨实例共享。请求体直接按块写入请求缓冲区并以 UTF-8 合法性映射为 `HttpBody :text` 或 `:bytes`，`Result :err` 会写回 `500` 纯文本响应，`println` / `echo` / `eprintln` 会在可达时经 WASI `0.2.12` stdout/stderr 流记录日志；`unix-time-ms`、`monotonic-time-ms` 与 `secure-random-bytes` 也会按可达性分别按需导入 `wasi:clocks/wall-clock@0.2.12`、`wasi:clocks/monotonic-clock@0.2.12` 与 `wasi:random/random@0.2.12`。

若需要在 HTTP 服务中访问数据库，可在 `--world http` 下显式声明受限的同步 `defwasm-import`，范围固定为 `calcit:db/sql@0.1.0`（`query`、`exec`、`tx-begin`、`tx-query`、`tx-exec`、`tx-commit`、`tx-rollback`）与 `calcit:db/kv@0.1.0`（`get`、`set`、`delete`），并复用严格按字母顺序定义字段/变体的名义类型 `DbParam`、`DbError`、`DbExecResult` 与 `DbQueryResult`。编译器通过 `E_WASI_HTTP` 校验符号名、同步调用模式与类型结构一致性；存在 DB 导入时自动封装为 `calcit:db/http-service@0.1.0`（仅声明 SQL 导入时自动省略未使用的 `calcit:db/kv@0.1.0`），无 DB 导入时保持纯粹的 `wasi:http/proxy@0.2.12` 组件。注意上述直接 `wasmtime serve` 用法仅适用于无 DB 导入的纯 HTTP 代理组件；带 DB 导入的组件不会由标准 `wasmtime serve` 实例化，必须运行在显式注册 `calcit:db/sql@0.1.0`（以及按需 `calcit:db/kv@0.1.0`）并通过 `DbConfig` 授权的宿主上，例如 `calcit-bindgen` 启用 `wasmtime-db` 特性后的 `HttpDbServiceRunner`（端到端参考实现见 `tests/wasi_http_db_cli.rs`）。应用侧可配合 `query-as` / `tx-query-as`（内部组合 `json:parse` 与 `try-decode-map-as`）把 SQLite 行 JSON 解码为强类型 `Result (List RowStruct) DbError`；宿主运行期按默认拒绝策略执行能力授权、结果规模限制及请求结束时未提交事务的自动回滚，`calcit` 主二进制本身不引入 SQLite 或 Wasmtime 运行时依赖。

限制：

- 请求体缓冲上限为 4 MiB，超过时直接返回 `413`。
- 默认未传 `--emit-core` 时仅支持同步 `calcit:db@0.1.0` 与 `calcit:http/upstream@0.1.0` 导入，不支持其他自定义 `defwasm-import`；如需组合第三方 WIT 组件，可在 `calcit wasi` 传入 `--emit-core` 输出未封装的 Canonical ABI core module（`--world http` 仅限同步导入，`--world command` 支持同步与异步导入，两者均禁止覆盖编译器内置 WASI 命名空间）。
- 跨 WASM Component 边界的 `Int64` / `UInt64` 遵循 Calcit 安全整数上限 `±9007199254740991`（`±(2^53 - 1)`），超出该范围的整数（例如更大的 `last-insert-id`）在提升时会 trap，宽整数标识符请改用 `String`。
- 尚未开放任意动态出站域名请求（受控出站通过 `calcit:http/upstream@0.1.0` 提供）；数据库读取、写入、DDL 与 KV 前缀权限在宿主默认全部拒绝，需由宿主配置显式授予。
- 仅限 `command` world 的能力（`get-args`、`get-env`、`quit!`、`read-stdin-text`、filesystem 与阻塞等待 `wait-ms`）与 `--boundary native` 会以 `E_WASI_HTTP` / `E_WASI_COMMAND` 拒绝。

### WASI Realtime（`--world realtime`）

`calcit wasi --world realtime` 将实时应用的状态机命名空间直接封装为遵循 `calcit:realtime@0.1.0`（`world realtime`）契约的 WebAssembly Component（输出 `<emit-path>/program.wasm`，以顶层裸函数导出 5 个入口，`wasm-tools component wit` 输出为 `package root:component; world root`），无需在业务项目内维护 Rust `wasi-host` 或手工编写 WIT 包装代码。组件入口所属包须导出 `init-state`、`on-connect`、`on-disconnect`、`on-message` 与 `export-snapshot` 五个同步 `defwasm-export` 函数（可共用 `calcit-wss` 的 `wss.realtime` 契约类型），外部由 `wss.wasi`（如 `wss-serve-realtime-component!`）作为原生宿主加载运行，完整接入步骤与约束见 [WASI Realtime 状态组件](../installation/wasi-realtime.md)。

限制：

- `--world realtime` 仅支持 `--boundary component`，且在可达闭包内禁用标准流打印、文件、环境变量、命令行参数、时钟、随机数与 `quit!` 等宿主能力（`E_WASI_REALTIME`）。
- 未传 `--emit-core` 时禁止在入口包声明 `defwasm-import` 或规定 5 个导出以外的 `defwasm-export`（`E_WASI_REALTIME` / `E_WASI_REALTIME`）。

### Perceus RC 线性内存后端（唯一后端）

自 `0.62.0` 起，Perceus RC 是 `calcit wasm` 与 `calcit wasi` 的唯一后端（已完成当前 WASM 测试集全部未排除项的 core `:tests` 100% 对齐），统一通过 Typed Core IR 与 Perceus 引用计数及原地内存复用分析直接生成自包含的线性内存 `.wasm` 模块，运行时无需垃圾回收器或外部宿主内存分配器；旧版 `emit_wasm` 半空间拷贝压缩后端及 `--legacy-wasm` / `CALCIT_LEGACY_WASM` 回退开关已物理移除，历史兼容别名 `--perceus` 也已于 `0.65.0` 移除（直接运行 `calcit wasm` / `calcit wasi` 即可）：

```bash
# 默认通过 Perceus RC 生成独立线性内存 core module（导出 main、defwasm-export 符号及 Perceus 计数探针）
calcit calcit.cirru wasm --emit-path target/perceus-wasm
calcit calcit.cirru wasm -o target/perceus-wasm/program.wasm
calcit calcit.cirru wasm --check-only

# 默认通过 Perceus RC 生成可直接由 Wasmtime 运行的 WASI 0.3.1 command 组件
calcit calcit.cirru wasi -o target/perceus-wasi/program.wasm
wasmtime run -S p3 -W component-model-async-stackful=y -W component-model-more-async-builtins=y target/perceus-wasi/program.wasm
```

`calcit wasm`（支持默认 `--boundary native` 与生成 Canonical ABI 核心模块的 `--boundary component`，含同步/异步 `defwasm-import`、`defwasm-export` 及受限异步 `ReadableByteStream` 流式导出）与 `calcit wasi` 共享预处理、严格静态核心 IR 审计与线性内存布局，支持标量、UTF-8 `String`、`Buffer`、名义 `defstruct` / `defenum`、`Option<T>` / `Result<T,E>`、泛型 `List<T>` / `Set<T>` / `Map<K,V>`、词法闭包、变长参数与 `apply`、DataShape `encode-map-as` / `try-decode-map-as`、闭合存在类型 `Any`（`any:box` / `any:downcast`）以及对象安全 `dyn Trait` 虚表间接调用（`dyn:box` 与方法动态派发）。`calcit wasi` 默认生成 WASI 0.3.1 command 组件，支持标准流、参数、环境变量、`wait-ms`、时钟、安全随机数和已预开放的文件系统（含 `FsPath` `.read-text`、`.read-bytes`、`.write-text!`、`.write-bytes!`、`.read-dir`、`.walk-dir` 与 `.to-string`）；也可使用 `--world http` 生成 `wasi:http/proxy@0.2.12` 服务组件（含缓冲与流式请求体、SQLite/KV 与受控出站 HTTP）、`--world realtime` 生成 `calcit:realtime@0.1.0` 有状态实时组件，或用 `--boundary native` 生成 WASI Preview 1 模块。

`calcit wasm` 与 `calcit wasi --emit-core` 的 core module 导出 `__perceus_live_allocs`、`__perceus_total_allocs` 与 `__perceus_reuse_hits`，便于测试内存释放和原地复用。默认打包的 WASI Component 只向宿主提供 WIT world 的公开接口。

## 脚本模式与静默运行（`--script` / `-q` / `--` / `init --script`）

单文件 Snapshot 可作为可执行脚本直接运行，并保持完整的 `query` / `edit` / `tree` / `test` 结构化工具链支持：

```bash
# 生成带 shebang（#!/usr/bin/env -S calcit --script）与 +x 权限的紧凑 Snapshot 脚本
calcit init --script hello.cirru

# 直接执行，或显式以 --script 运行；脚本路径后的所有参数原样透传给 get-args
./hello.cirru --foo bar -n 3 --help
calcit --script hello.cirru --foo bar -n 3 --help

# 普通直接运行模式下，用 -q/--quiet 抑制运行时 stderr 横幅，用 -- 透传后续参数给 get-args
calcit -q calcit.cirru -- --foo bar
```

行为要点：

- `-q` / `--quiet`：抑制运行时 stderr 横幅（`calcit version: ...`、`project module folder: ...`、`took ...ms: ...`）以及 `--verbose` / `CALCIT_VERBOSE=1` 开启的模块加载与平台注册明细，但保留真实错误、类型告警与脚本自身 `eprintln` 输出。
- `--verbose` / `CALCIT_VERBOSE=1`：在非静默模式下输出模块加载路径（`loading: ...`）与 `registered platform APIs` 等诊断明细；`--verbose` 同时启用预处理与代码生成阶段详细追踪。
- `--script`：面向 `#!/usr/bin/env -S calcit --script`；自动隐含 `--quiet`，并在遇到脚本 `<input>` 路径后立即停止解析 Calcit 选项，后续所有参数（含任意 `--flag`、`-n`、`--help`）原样传入 `get-args`。
- `--` 透传：普通直接运行 `calcit [opts] [snapshot.cirru] -- <args...>` 时，`--` 之后的参数不经 Calcit 解析，原样传入 `get-args`；不使用 `--script` 且不带 `--` 时保持原有 `get-args` 兼容行为。
- Shebang 与权限保留：所有 Snapshot 写回命令（`edit format`、`edit def`、`edit apply`、`edit rename`、`edit transaction`、`edit merge`、`tree`、`cursor`、`fix`）在覆写目标文件时都会保留首行 `#!...` shebang 与 Unix 可执行权限位（如 `0755`）。

## Markdown 代码块检查

使用 `docs check-md` 验证 Markdown 文件中的 Cirru 代码块：

```bash
calcit docs check-md README.md
```

默认读取 `calcit.cirru` 作为求值 Snapshot。项目使用其他文件名时，以 `--snapshot` 指定文件路径；`--entry` 在其他常用命令中表示 Snapshot 内的 named entry，不再用于选择文件：

```bash
calcit docs check-md README.md --snapshot calcit.cirru
```

需要额外模块时可重复传入 `--dep`：

```bash
calcit docs check-md README.md --dep ./ --dep ~/.config/calcit/modules/memof/
```

Format the same fenced Cirru blocks with `docs format-md`. It preserves all
Markdown outside recognized `cirru`, `cirru.no-run`, `cirru.no-check`,
`cirru.cli`, and `cirru.edn` fences, and writes through an atomic replacement:

```bash
calcit docs format-md README.md
```

Use `--check` in CI to reject non-canonical snippets without changing files:

```bash
calcit docs format-md README.md --check
```

Recommended block modes:

- `cirru`: run + preprocess + parse (preferred; executes injected snippet entry `app.main/main!`, not entry file `:init-fn`)
- `cirru.no-run`: preprocess + parse when runtime setup is unavailable
- `cirru.no-check`: parse only for illustrative snippets
- `cirru.edn`: not Calcit code — parse as EDN data, for schema/config snippets such as `CodeEntry :schema`/`:ffi` payloads

## 限制

- `calcit js`（含 `:mode :js` 与 `calcit js --check-only`）拒绝可达定义中的未收窄 `Dynamic`、未降级 `Opaque`、`defwasm-import` 与未授权 `:js-ffi` 宿主调用。
- `calcit wasm` 与 `calcit wasi` 默认的 Perceus RC 后端仅接受通过静态核心 IR 审计的闭合类型程序，包含未收口 `Dynamic` 或 `:js-ffi` 宿主边界的快照会在编译阶段报错退出。
- `calcit wasm` 生成无默认宿主依赖的纯计算或 Component core 模块，标准流输出需改用 `calcit wasi`。
- `calcit wasi` 支持 `command`、`http` 和 `realtime`。类型化解码为 `Tag` 时，输入名称必须已在模块中注册。完全来自运行时的新名称可使用 `String`，避免把不同名称解码成同一身份。
