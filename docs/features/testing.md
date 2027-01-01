---
title: "Definition-Attached Testing"
scope: "core"
kind: "guide"
category: "features"
aliases:
  - "calcit.test"
  - "calcit test"
  - "affected tests"
  - "test metadata"
---

# Definition-Attached Testing

Calcit stores strict tests beside a definition's code, documentation, examples, schema, and tags. Tests are named metadata entries rather than ordinary definitions, so tools can discover, select, and run them without relying on naming conventions.

Examples remain executable documentation. Tests are CI guardrails: an assertion or preprocessing failure makes `calcit test` exit unsuccessfully, while other selected tests continue unless `--fail-fast` is used.

## 通过条件与显式断言

每项测试在预处理和执行都正常完成时通过；测试函数的返回值不参与通过判定。
单独写 `= 4 (+ 1 2)` 虽然返回 false，仍可能显示 PASS。返回 nil 或 Unit 也不是失败信号。
比较预期值时使用显式断言：

```cirru
assert= 3 $ + 1 2
```

布尔条件可用 `assert= true` 或已导入的 `calcit.test/is`。`throws?` 只返回布尔值，
需要断言其结果；预期抛错时可直接使用已导入的 `is-throws`。
`match` / `if` 的检查也要在分支内断言，意外结果分支应抛错，而不是只返回 false：

```cirru
match (get ({} (:answer 42)) :answer)
  (:some value) (assert= 42 value)
  (:none) (raise |Expected-answer)
```

## Add a Test

Import the built-in assertions where the test expression will run:

```bash
calcit edit add-import app.main --code 'quote $ calcit.test :refer $ is is= is-not= is-throws throws? fail'
```

Attach a stable, named test to a definition:

```bash
calcit edit add-test app.main/add adds-two-numbers \
  --tags unit,fast \
  --code 'quote $ is= 3 (add 1 2)'
```

The expression is compiled in the owning definition's namespace. It can use that namespace's imports and local definitions.

Use a file or stdin for a multiline expression. As with other AST edit commands, the input must contain exactly one quoted node.

### 测试中的显式宿主能力

测试共享所属 namespace 的名字解析，但不继承所属定义 schema 的 `:features`。
直接读取宿主字段、调用宿主方法或执行 `js-cast` 的测试，把这些操作放进通过
`(the (Fn (-> Unit) (:features :js-ffi)) $ fn () ...)` 显式标注的局部函数再调用（底层 `fn-type` 仍兼容）；普通断言不需要增加 feature。

```cirru.no-check
let
    check-host! $ the (Fn (-> Unit) (:features :js-ffi))
      fn ()
        let
            host $ checked-counter-host $ make-counter-host 3
          assert= 3 $ host :total
        , &unit
  check-host!
```

这里的 `checked-counter-host` 和 `make-counter-host` 来自测试所在 namespace；
这个例子展示 `calcit/js-ffi-module/calcit.cirru` 中实际回放的测试结构。
`calcit test` 与跨后端定义测试运行器都保留这个显式词法边界，不为生成的测试函数
自动开启 `:js-ffi`。删除局部注解后，直接宿主操作仍报 `E_JS_FFI_FEATURE_REQUIRED`。

feature 声明不会增加 backend 能力：JS-only 的测试仍需选择 JS 后端，文件片段、
模块依赖和 browser/node target 仍须有效；原生测试可以调用显式标注的普通函数，
但不会因此获得 JavaScript 宿主实现。不要用测试 tag、排除项或拥有者的 feature
代替测试体所需的显式声明。

## Inspect and Maintain Tests

```bash
calcit query def app.main/add --only tests
calcit query context app.main/add --format json
calcit edit add-test app.main/add adds-two-numbers --overwrite --code 'quote $ is= 5 (add 2 3)'
calcit edit meta app.main/add --rm-test adds-two-numbers
```

Test names must be non-empty, have no surrounding whitespace, and be unique within one definition. Replacing one requires explicit `--overwrite`; removal uses the stable name rather than an array index.

The persisted shape is equivalent to:

```cirru.no-check
:tests $ []
  %{} 'TestEntry
    :name |adds-two-numbers
    :code $ quote $ is= 3 (add 1 2)
    :tags $ #{} :unit :fast
```

### 跨后端 trap 断言（`:expect-trap`）

对于应当触发不可恢复运行时错误/trap 的边界用例（例如 `raise`、越界访问或 `unreachable!`），可在 `TestEntry` 上声明 `:expect-trap` 替代仅限 Native/JS 的 `throws?` / `is-throws`（`try` 在 WASM/WASI 下已退役）：

```cirru.no-check
:tests $ []
  %{} 'TestEntry
    :name |traps-on-invalid-input
    :code $ quote $ parse-strict! |bad
    :tags $ #{} :unit :trap
    :expect-trap |invalid-input
```

- **Native 与 JS**：运行测试并要求执行抛出包含 `:expect-trap` 指定子串的错误；未抛错或错误信息不包含预期子串均判失败。
- **WASM / WASI**：验证执行确实触发了非 stub 的运行时 trap（不校验错误文本）。

Snapshots written before this field existed load with an empty test list.

## Run Tests

```bash
# All project-owned tests
calcit test

# One namespace or definition (positional or explicit --ns / --def)
calcit test app.main
calcit test app.main/add
calcit test --ns app.main --def add

# Replay across native, JS, WASM, or all backends
calcit test --backend native
calcit test --backend js --require-match
calcit test --backend wasm --require-match
calcit test --backend all --format edn --require-match

# Multi-entry snapshots: scope discovery to a specific entry's reachable namespaces and target
calcit test --entry server --require-match
calcit test --entry default --backend js --require-match

# Exact name and tags
calcit test app.main --name adds-two-numbers
calcit test --tag unit --tag fast

# Exclude slow or integration guards, and reject an empty selection
calcit test --tag unit --exclude-tag slow --exclude-tag integration --require-match

# Inspect selection without executing
calcit test app.main --list

# Emit a compact machine-readable report for large CI or agent runs
calcit test --tag unit --summary-only --format edn
calcit test --tag unit --summary-only --format json
```

### 跨后端回放（`--backend`）

`calcit test` 默认使用 `--backend native`（完全向后兼容）。可通过 `--backend native|js|wasm|all`（或逗号分隔子集如 `native,js`）在同一命令入口内复用相同的测试发现与过滤（`--ns`、`--def`、`--name`、`--tag`、`--exclude-tag`、`--affected`、`--require-match`、`--summary-only`、`--format human|edn|json`）：

- **`native`**：在原生运行时逐项编译并执行测试。
- **`js`**：通过 Typed Core IR 生成临时 ES Module 并在 Node.js 中执行，支持 `:expect-trap` 与 `--fail-fast`。
- **`wasm`**：通过 Perceus WASM 编译为核心 `.wasm` 模块并在 WebAssembly 宿主中实例化执行，支持 `:expect-trap` 与 trap 后自动重建线性内存。
- **`all`**：依次在 `native`、`js`、`wasm` 三个后端回放，并在 `human`、`edn`、`json` 报告中输出每个后端的 `passed` / `failed` / `skipped` 与耗时明细；任意后端存在失败或满足 `--require-match` 零匹配条件时返回非零退出码。

对于标注了特定后端或宿主边界 tag 的测试，运行器会按规则显式跳过并计入 `skipped` 摘要及 `skip-reason`（JSON 为 `skip_reason`），而不是静默丢弃或误报失败：

- `:native-only`：在 `js`、`wasm` 后端跳过。
- `:js-only`：在 `native`、`wasm` 后端跳过。
- `:wasm-only`：在 `native`、`js` 后端跳过。
- `:wasi-only`：在 `native`、`js`、`wasm` 后端跳过。
- `:js-ffi`、`:browser`、`:node`：在 `wasm` 后端以及多后端（如 `--backend all`）的 `native` 阶段跳过；单独运行 `--backend native` 时保留原有原生行为。
- `:macro-runtime`：在 `js`、`wasm` 后端跳过。

### 多入口项目过滤（`--entry`）

对于定义了多个 `:entries`（例如 `:default` 为 `:browser` 客户端、`:server` 为 `:native` 或 `:node` 服务端、`:wasi` 为 `:wasm`）的全栈 Snapshot，`calcit test` 默认感知当前激活入口，避免把另一入口专属命名空间或不兼容目标的测试硬塞进同一后端运行：

- **入口可达范围**：传入 `--entry <name>`（支持 `calcit test --entry <name>` 与顶层 `calcit --entry <name> test`，两者冲突时报错）或 Snapshot 包含多个 `:entries` 且未指定显式命名空间/定义范围（`<ns>` / `--ns` / `--def`）时，仅从当前入口 `:init-fn` / `:reload-fn` 经 `:require` 静态可达的项目命名空间中发现测试；仅属于其它入口的命名空间计入 `entry-scope` 排除数。单入口 Snapshot 未显式传 `--entry` 时保持全项目命名空间发现，向后兼容。
- **入口目标兼容**：当激活入口声明了 `:target`（`:native` / `:browser` / `:node` / `:wasm`）且未指定显式命名空间/定义范围时，带有与该目标冲突标签的测试（例如在 `:native` 入口下标注了 `:browser` / `:node` / `:js-only` / `:js-ffi` / `:wasm-only` / `:wasi-only` 的测试）归类为 `target-scope` 排除；在声明了 `:target` 的入口上使用 `--backend native` 时，`:browser` / `:node` / `:js-ffi` 测试会按 `backend` 原因显式跳过，避免在原生 VM 误触发宿主错误。
- **排除与跳过摘要**：human 输出展示 `Entry scope: <entry> (target :<target>)` 以及 `Excluded/skipped: ...`，分别统计 `entry-scope`（入口不可达命名空间）、`target-scope`（入口目标不兼容）、`explicit-filter`（`--name` / `--tag` / `--exclude-tag` / `--affected`）与 `backend`（后端跳过）。`--format edn` 与 `--format json` 报告同步包含 `entry`、`entry_target`、`entry_scoped` 与 `excluded`（EDN 为 `:entry-target`、`:entry-scoped`、`:excluded`）字段。
- **显式范围优先**：传入显式 `<ns>`、`<ns>/<def>` 或 `--ns` / `--def` 时，仍按显式目标定位测试，便于针对单个定义定向复现目标不匹配诊断。

Each test is compiled as its own synthetic function and executed independently. Reports use the stable identifier `namespace/definition#test-name`.

Without a scope, `calcit test` discovers tests only in namespaces defined by the input snapshot. Tests bundled with `calcit-core.cirru` or loaded modules are excluded, so an external project does not accidentally run Calcit's own test suite. Pass an explicit namespace such as `calcit test calcit.test` when maintaining the core assertions.

In JSON mode, runner output produced by `println`/`echo` is redirected to stderr so stdout remains one parseable report envelope. Full reports contain one row per selected test, including its execution duration. `--summary-only` suppresses per-test program output and emits counts and total duration only, with `detail: "summary"`; failures are still reported by the test runner. This is useful when an agent needs a reliable gate without loading hundreds of passing test rows. The report also distinguishes `selected` tests from `executed` tests when `--fail-fast` stops early.

`--exclude-tag` removes a test carrying any supplied tag, after required `--tag` matching. `--require-match` turns an empty selection into a failure; use it in CI whenever a tag, scope, or affected-test command is expected to protect a non-empty suite.

## Run Affected Tests

```bash
calcit test --affected app.math/add
calcit test --affected app.math/add --affected app.math/subtract
calcit test --affected app.math/add --list
```

For affected selection, Calcit preprocesses every candidate test and follows the compiled `DefId` dependency graph transitively. It always includes tests attached directly to a changed definition. If dependency analysis for a test fails, that test is conservatively selected and reported as failed, so a static-analysis problem cannot silently hide a failing guardrail.

Normal `calcit` execution does not run tests implicitly. CI and coding agents should invoke `calcit test` explicitly.

## Built-in Assertions

The `calcit.test` namespace is embedded in `calcit-core.cirru` and requires no external module:

- `is` asserts a `Bool` expression.
- `is=` and `is-not=` compare values.
- `throws?` reports whether an expression raises.
- `is-throws` requires an expression to raise.
- `fail` raises immediately with a message.

All assertion macros evaluate each supplied expression once.

## Execution Cost

Normal `calcit test` runs compile each selected test only when it is about to run.
This keeps `--fail-fast` responsive and avoids preprocessing tests after the
first failure. `--affected` intentionally compiles its candidate tests first:
it needs their static dependency graph to select a safe, transitive subset.

Tests execute the selected test and its runtime dependencies; documentation
and examples are not themselves executed as tests. Prefer a short
definition-local test for one API contract, and reserve integration fixtures
for behavior that actually crosses definitions or backends.

## Target Coverage

### 仓库 CI 与快速本地回归

CI 的 Core/CLI 与文档检查共用一次 `ci` 配置构建的 CLI：开启优化，同时保留
debug assertions 与整数溢出检查。同一 workflow 内按提交 SHA 命名的 artifact
供两个任务下载使用，不跨提交寻找旧二进制。脚本通过 `CALCIT_BIN` 选择 CLI；
未指定时保留各脚本原有的本地构建查找方式。

```bash
cargo build --locked --profile ci --bin calcit
yarn install --immutable
yarn compile
yarn procs-link
export CALCIT_BIN="$PWD/target/ci/calcit"
node scripts/run-core-tests.mjs
node scripts/check-strict-default.mjs
node scripts/check-known-assertion.mjs
bash scripts/test-wasm.sh
bash scripts/check-docs-md.sh
```

这些命令用于对应范围的回归。普通 core 语义由统一运行器覆盖；
`CALCIT_LINT_CORE=1` 的直接执行另行保留，用于检查改写后的树。
`post_lowering_cli` 和 namespace-import 集成测试在 Rust 测试任务中运行，后者
同时实际执行生成的 JS。
断言检查脚本保留 fixture 专属回放、非法类型程序的逐后端诊断以及失败时不产出
代码的检查；core 定义回放统一由 `run-core-tests.mjs` 承担。

PR 推送新提交时，CI 取消同一 PR 旧提交上尚未完成的 Test workflow；main
的每次提交仍独立验证。减少执行成本时，应先移除重复构建与重复回放，保留
原始 `:tests`、零匹配失败检查和独立的后端边界验证。

Test workflow 分两档，由 `plan` 任务（[`scripts/ci-plan.mjs`](../../scripts/ci-plan.mjs)）决定：

- **full**：发版 PR（分支名 `release/*`，或打开/推送时标题以 `chore: release` 开头；只改
  标题不会重跑，优先用分支名）、手动
  `workflow_dispatch`、维护分支的 push，以及 main 上尚无同一 tree 全量通过记录的
  `chore: release` 提交。所有任务都运行，`check-all` 分 5 个分片。
- **light**：其它 PR 与 main push。始终运行 CLI 构建、Clippy（含 no-WASM
  `cargo check`）、Core/CLI 与文档检查、`check-all` 冒烟（`ci-check-all.mjs --smoke`：
  `try-core-tests`、`try-rs`、`try-js`、`try-wasm`，加上命令里引用了改动文件、或
  `package.json` 中定义有变化的步骤）以及 Rust lib/CLI 单元测试（纯文档 PR 跳过）；集成
  测试只跑改动相关的文件，WASI 与平台二进制任务只在 PR 改到对应路径（含 Test workflow
  与 `scripts/ci-*.mjs` 本身）时运行。冒烟选中的步骤较重（例如改到
  `check-strict-default` 而需要跑 `check-known-assertion.mjs`）时，`plan` 用
  `ci-check-all.mjs --smoke --suggest-shards` 估算分片数，冒烟最多拆成 5 个并行任务。

`yarn check-core-tests` 的各条回放命令列在 [`scripts/core-test-runs.txt`](../../scripts/core-test-runs.txt)，每行一条，由 `run-core-tests.mjs --list` 依次执行；新增回放只需加一行，CI 会把各行拆开并行运行，并在行中引用的 fixture 被改动时选中该步骤。

集成测试任务运行 `tests/` 下的 7 个主题测试二进制（`cli_core`、`cli_types`、`cli_edit_fix`、`cli_query_docs`、`cli_js`、`cli_wasm`、`cli_wasi`，对应 `cargo test --profile ci --test '*'`），lib 与 CLI 的单元测试只在 Rust unit tests 任务中运行一次。纯类型与静态检查用例优先通过 `calcit::test_support`（`crates/calcit-core/src/test_support.rs`）在进程内直接加载核心快照执行，减少 CLI 子进程启动开销；本地定位单项回归可直接运行对应主题测试（如 `cargo test --profile ci --test cli_types`）。Rust 编译缓存只由 main 上的运行写入，PR 只读取，避免 PR 缓存挤占仓库缓存配额后把 main 的缓存淘汰。

full 档全绿时记录 `full-ci-tree-<tree>` artifact；发版 PR 合并后 main 上 tree 相同的
发版提交（`chore: release` 标题，或 `Cargo.toml` 版本号有变化）据此保持 light，publish 流程等待的仍是该提交的 Test。

### 统一后端回放

`calcit test` 在 native 上运行 definition `:tests`。仓库用一个统一运行器把同一批 `:tests` 在 native、生成的 JS 与 WASM 上各执行一次：

```bash
# 默认：全部 core :tests，native / JS / WASM
node scripts/run-core-tests.mjs

# 启用 Native Typed Core IR 严格验证原型（与 --strict-typed-ir 等价）
CALCIT_NATIVE_TYPED_IR=1 calcit test --require-match
calcit --strict-typed-ir calcit.cirru --check-only

# 按 tag、名称或定义缩小范围；零个测试被选中时失败
node scripts/run-core-tests.mjs --tag unicode --backend native,js
node scripts/run-core-tests.mjs --target 'calcit.core/integer?' --name distinguishes-integers

# 其它 Snapshot 的 :tests 也可重放；WASI 0.3 command 需显式选择并提供 Wasmtime
node scripts/run-core-tests.mjs --snapshot calcit/test-traits.cirru --target test-traits.main/test-qualified-contains-boundary --backend native,js
WASMTIME_CLI=wasmtime node scripts/run-core-tests.mjs --backend wasi --target 'calcit.core/integer?'
```

`--strict-typed-ir`（或环境变量 `CALCIT_NATIVE_TYPED_IR=1`）会启用 Native 侧的 Typed Core IR 严格验证原型，提前暴露无法对齐 Typed Core IR 的边界问题，验证 Native 与 Typed Core JS / Perceus WASM 的三端 IR 一致性。

运行器为每个测试生成一个零参数函数，写入临时 Snapshot，再分别执行：native 与 WASI 逐个打印标记后运行，JS 导入生成的模块逐个调用，WASM 在 Node 中实例化后逐个调用导出函数。native 是参照结果，JS 与 WASM 的 `println` 输出必须与 native 一致。失败报告列出测试 id、后端、期望与实际值，以及该测试在其它后端的状态。

回放外部项目 Snapshot 时，运行器在私有临时目录保留同级、上级及传递文件模块的
路径关系，沿用选定入口的 modules 配置；JS 文件片段和对应 `deps.cirru` 也保留。
已安装的 `.calcit/modules` 图只读复用，让临时 Snapshot 使用相同的模块与 CLI
版本约束。cursor、错误状态和写锁留在临时目录，不写回源项目。
从该项目目录运行并指定固定 `CALCIT_BIN`，生成 JS 使用该目录的 Node 依赖；
运行器不安装依赖或写入模块缓存。真正缺失的文件模块在准备回放时明确失败，
不会对每个测试重复二分同一个加载错误，也不记作 unsupported 或空通过。

应用已有 browser/Node 等命名入口时，用同一个运行器的 `--entry` 选择原入口，
再用 tag 或 definition scope 选择该宿主上的测试：

```bash
node scripts/run-core-tests.mjs --snapshot calcit.cirru --entry server --tag node --backend js
```

入口的 target、modules、type slots 和 feature policy 沿用 Snapshot 配置，不按测试
内容猜测，也不自动授予 FFI 能力。省略 `--entry` 仍使用 default；未知入口失败。
选择 browser 入口执行 Node-only 测试仍报告原 target 错误。JS 构建明确引用全部
选中测试，单项编译失败不会变成缺少导出或静默跳过其它 namespace 的测试。

新增的 core `:tests` 自动进入三个后端，无需登记。某个后端暂时无法运行的测试写入 `scripts/core-tests-exclusions.cirru`，按后端列出测试 id 或 tag，并写明原因，原因以类别开头：`unsupported`（后端明确拒绝该构造）、`parity`（结果与 native 不同，另开 issue 修复）、`host`（需要回放宿主未提供的能力）、`replay`（因不在所属 namespace 回放而产生）。清单中引用不存在的测试会使运行失败；`--report-unexpected-pass` 会额外运行被排除的测试，列出已经通过、可以移出清单的条目。

新增测试需要核对它实际使用的后端能力。例如 `try` 和运行期 `to-tag` 目前在 WASM/WASI 明确报告 unsupported（`add-watch!` 已在 `0.63.0` 移除，`turn-tag` 已在 `0.62.0` 移除）；对应测试仍完整运行于 native/JS，排除项必须指向具体测试并记录实际诊断。需要跨三端验证运行时 trap 时，优先使用 `:expect-trap` 而不是 `try`/`throws?`。一个测试同时覆盖已支持和未支持的构造时，保留原测试，并给已支持的断言单独附加 `:tests`，避免因整项排除而丢失这部分跨后端覆盖。不能用排除项掩盖本应支持的行为回归或改变原断言。

只测试编码、ABI、memory layout、宿主注入或 unsupported 诊断的场景继续使用 `scripts/test-wasm*.mjs`、`scripts/check-*.mjs` 等专用脚本；新的跨后端回放需求给 `:tests` 加 tag 并用统一运行器选择，不再新增 `scripts/check-*.mjs`。

运行器拒绝空的或重复的后端列表。native 与 WASI 的每个测试必须完整输出开始和结束标记；进程提前正常退出不会被计为通过。`--report-unexpected-pass` 自动补上 native 参照，只有测试成功且输出与 native 一致时才建议移除排除项。

排除清单只作用于这个运行器。`calcit test` 在 native 上不读清单，所以新增的 core `:tests` 必须先在 native 通过；native 尚不符合的规则留在对应 issue 中，修复时再补测试。

### 差分随机测试

`scripts/fuzz-primitives.mjs` 用固定随机种子生成数值、字符串与列表原语的调用，输入覆盖 NaN、±inf、`-0`、i32 与安全整数边界、非 ASCII 文本、空值和越界下标，再交给上面的运行器在各后端执行。数值与计数结果经 `to-string` 转成文本，其余标量按共享协议输出，再与 native 比较：native 返回时其它后端必须返回相同文本，native 报错时其它后端必须报错或 trap。

```bash
# PR 中的小规模运行：每个原语 6 次调用
node scripts/fuzz-primitives.mjs --seed 1 --cases 6

# 大规模运行；失败信息包含种子、调用与各后端结果，用同样参数即可复现
node scripts/fuzz-primitives.mjs --seed 42 --cases 150
```

已由 issue 跟踪的差异写在脚本的 `known` 表中，按原语与后端汇总输出，不使运行失败；修复后从表中删除。新发现的差异先固化为 core `:tests` 或开 issue，再决定是否加入 `known`。`Primitive fuzz` workflow 每周以运行编号为种子执行一次大规模运行，也可以手动触发并指定种子。

### 限制

- 快速本地回归命令只验证对应范围，不代替完整 CI。
- WASM 在独立的回放 namespace 中执行 core 测试，依赖 `calcit.core` 内部豁免的测试列为 `replay`。
- WASM 宿主只提供 `io.log_*` 与 `math` 导入，其它宿主调用会使测试失败。
- WASI backend 不在默认集合中，需要 `WASMTIME_CLI`。
- 差分随机测试只覆盖返回标量的原语，不覆盖 FFI 与宿主 IO。

## Choose the Test Surface (Calcit-first)

Place user-observable behavior in definition `:tests`; keep Rust tests for the
low-level boundaries a Calcit program cannot reasonably construct.

- Prefer `:tests` for language semantics, type inference, macro expansion, core
  APIs, runtime behavior, and cross-backend contracts. Write the same
  expressions a user would, so reviewers see the input and expected result
  directly.
- Keep Rust tests for parsers/serializers, internal data structures, host/FFI
  boundaries, memory or concurrency invariants, error recovery, and conditions
  without a stable Calcit surface.
- A backend-specific implementation may keep precise Rust tests, but should also
  have a Calcit-side test for the shared semantic. Add target execution or
  codegen evidence when JS, IR, or WASM is involved.
- When behavior changes, migrate a Rust test to `:tests` if it only verifies
  semantics Calcit can express; remove the duplicate once Calcit coverage is
  equivalent or stronger.
- Do not add Rust/Calcit test-count ratios, coverage percentages, or a
  statistics analyzer. Placement follows reviewable semantic boundaries.

例如，严格 Tag 语义把用户可观察的 Tag/String 区分写在 `calcit.core/&compare`
的 `:tests` 中。WASM 若复用这项语义，应执行同一份 Calcit case；只有编码、ABI、
memory layout 或 unsupported lowering 这类 backend 内部边界才保留 Rust/脚本 fixture。

### PR checklist

- Why does this coverage belong in `:tests`, or what concrete low-level reason
  keeps it in Rust?
- Do the Calcit tests assert the relevant success, failure, or boundary branch
  with user-level expressions?
- If a Rust test only restates the same external semantics, was it migrated or
  removed?
- Do Native and the relevant JS/IR/WASM checks still pass?

## Core Test Placement

For a core function, macro, or builtin whose behavior can be expressed in one
namespace, attach the test directly to that definition in `calcit-core.cirru`:

```bash
calcit crates/calcit-core/cirru/calcit-core.cirru edit add-test calcit.core/range creates-half-open-range \
  --tags unit,core \
  --code 'quote $ assert= ([] 2 3 4) (range 2 5)'
```

The repository runs this suite with `yarn try-core-tests`, which explicitly
loads `calcit-core.cirru` and runs its `:unit` tests in summary mode. When the
input snapshot itself contains `calcit.core`, `calcit` preserves that source
namespace instead of replacing it with the binary's embedded copy. This makes
the command reliable even when the globally installed `calcit` predates the source
snapshot being tested. Keep `calcit/test-*.cirru`
when a case verifies several definitions together, parser syntax, stateful
behavior, JavaScript/WASM code generation, or a full program flow. Those files
are integration fixtures rather than a substitute for definition-local tests.

## 主仓库开发回归

开发 Calcit 编译器和 runtime 时，在仓库根目录执行：

```bash
cargo test
CALCIT_PROOF_AUDIT=0 CALCIT_LINT_CORE=1 yarn check-all
```

在多核开发机上，为了充分利用本地硬件并发并避免数百次 CLI 子进程反复运行未优化的 debug 构建，推荐使用 `--profile ci`（开启优化的同时保留 `debug-assertions` 与 `overflow-checks`）配合并发入口：

```bash
cargo test --profile ci
# 若已安装 cargo-nextest，可改为：
# cargo nextest run --cargo-profile ci

yarn compile && cargo build --profile ci --bin calcit
CALCIT_BIN="$(pwd)/target/ci/calcit" CALCIT_PROOF_AUDIT=0 CALCIT_LINT_CORE=1 \
  node scripts/ci-check-all.mjs --shard 0/1
CALCIT_BIN=target/ci/calcit bash scripts/check-docs-md.sh
```

`scripts/ci-check-all.mjs --shard 0/1` 与 CI 使用同一个入口：它会跳过各步骤里重复的 `cargo build --bin calcit` / `tsc`，复用预编译好的 `CALCIT_BIN`，并在 >4 核本地机器上自动将 `check-known-assertion.mjs`、可并行的顶层步骤及拆分后的 `check-core-tests` 调度到更多本地 CPU 并发执行（仅对共享 `./js-out/` 的 `try-js` 与 `try-wasm` 串行隔离；需要时可通过 `CALCIT_CHECK_JOBS=<n>` 手动指定并发 worker 数）。

上面基线命令中的第二条使用与现有 CI 相同的通用语言 fixture 模式。CI 的入口是
[`scripts/ci-check-all.mjs`](../../scripts/ci-check-all.mjs)，它将同一套
`package.json` 中的 `check-all` 步骤分配到多个 runner。

- `CALCIT_PROOF_AUDIT=0` 让通用 fixture 保留其有意测试的开放写法，严格类型诊断继续生效。
- `CALCIT_LINT_CORE=1` 开启与 CI 一致的改写后节点校验，检查 lowering 是否保留类型证据。

默认证明审计仍由完整回归中的
[`scripts/check-strict-default.mjs`](../../scripts/check-strict-default.mjs)
验证。该脚本主动清除 `CALCIT_PROOF_AUDIT`，执行默认审计的合法用例与错误拒绝用例；
通用 fixture 模式不会替代这一门禁。对比本地与 CI 的结果时，先记录完整命令和上述两个环境变量。

CI 的 Core and CLI checks 还统计 core Snapshot 中未归类的弱类型位置，数量只能持平或下降：

```bash
calcit crates/calcit-core/cirru/calcit-core.cirru analyze weak-types --summary-only --format json \
  | jq '.data.summary.intents.unresolved'
```

上限写在 `.github/workflows/test.yaml` 的 `UNRESOLVED_LIMIT`。数量下降时，在同一个 PR 里把上限改成新的数量；
新增的位置应写出具体类型，确实开放的边界归入已有的 intent 分类。

普通业务项目继续使用默认证明审计：

```bash
calcit calcit.cirru --check-only
calcit fix --workflow strict --verify --format edn
```

上面的 fixture 环境变量仅用于 Calcit 主仓库回归，不应写入业务项目脚本或全局 shell 配置。
