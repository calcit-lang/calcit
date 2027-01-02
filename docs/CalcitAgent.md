---
title: "Calcit Agent 快速实践（局部查看与编辑优先）"
summary: "冷启动与高频闭环：Cirru/AST 必备规则、查询定位、结构化编辑、cursor 连续操作、验证与按需查文档"
scope: "core"
kind: "agent"
category: "run"
aliases:
  - "agent workflow"
  - "llm workflow"
  - "local editing guide"
  - "copilot workflow"
entry_for:
  - "calcit docs agents"
  - "calcit docs read agent-advanced.md"
id: core/agent
related:
  - core/docs/indexing
  - core/run/query
  - core/run/edit-tree
leads_to:
  - core/run/quick-start
---

# Calcit Agent 快速实践（局部查看与编辑优先）

本文是按需读取的完整 Agent 指南。每次进入项目默认只读取下方的紧凑契约（`calcit docs agents --contract`）；遇到复杂重构或目标专用能力时，再加载相关章节或 `--full`，不把整篇指南常驻上下文。

Calcit 0.14 起，普通运行、检查和代码生成默认启用严格预处理诊断，没有关闭它的开关：`--compat-types`
已在 0.41.0 删除，`--strict-types` 已在 0.52.0 删除。
遇到类型诊断时应修复代码，而不是寻找开关。

业务迁移先区分静态契约矛盾和真正开放的输入：decode 后使用 `Result :ok` 的受检 payload，
不要继续传原始 Map，也不要用 `assert-type` 冒充运行时校验。
见[业务数据的类型边界](features/typed-application-boundaries.md)的五类 Diary 最小用例与 native/JS 回放命令。

CLI 不传格式参数时保持适合人类 review 的 Markdown-compatible 输出。需要稳定字段与自动分支时，Calcit 自有工作流优先选择 `--format edn`，因为 Cirru EDN 会保留 tag、symbol 等原生数据语义；只有对接 JSON-only 工具或既有 JSON consumer 时才显式选择 `--format json`。尚未提供 EDN 的旧命令可暂时使用 JSON，后续按共享 envelope 逐步迁移，不应为此增加新顶层入口。

遇到 `Result :ok`、`.unwrap`、`option:unwrap`、`&str:includes?` 等不同层次的名字，先按 [API 命名角色](features/api-roles.md) 区分类型名、构造器、方法、命名空间函数和内部实现。查方法先用 `calcit query type` 确认接收者与 `proven` 契约，再通过 `query def/context --format edn` 读实现与标签；不要因为 `query type` 给出了 `&` 或 `option:*` 的 definition path，就把内部定义改成应用的推荐调用。

查询方法先核对 `status` 与参数、返回类型；`open` 不等于已证明可安全调用，展示顺序也不表示名称优先级。`query type` 的 `definition` 是继续查 `query def '<definition>' --only examples` 的定位线索，不是另一种推荐调用写法。例如 String `.includes?` 的示例位于 `calcit.core/&str:includes?`，Map `.contains-key?` 位于 `calcit.core/&map:contains?`，List `.fold` 位于 `calcit.core/fold`；这些示例展示应用方法调用。`query type` 直接支持裸核心类型与项目名义类型，例如 `query type Option --format edn`、`query type Result --format edn` 或 `query type 'Option Number' --format edn` 确认 `.none?` / `.flatten`，再查询 `calcit.core/option:none?` 的直接名义构造示例。

## Mutation contract v1

这是每次进入 Calcit 仓库、首次写入前必须读取的紧凑安全契约：
1. 当前仓库的 `AGENTS.md`、README 和用户要求优先；CLI 参数若变化，查 live `--help`，不要绕过结构化工具。
2. `calcit.cirru` 是程序管理的 Cirru EDN Snapshot，排版与行号不稳定；绝不能用文本 patch 修改（也避免整文件读取伤缓存），只用 `calcit query`/`edit`/`tree`/`cursor`/`config`。
3. 写入前运行 `calcit -v`、检查 `deps.cirru :calcit-version` 并用 `calcit query config` 确认目标 Snapshot/entry；版本不匹配时改用固定 CLI 或显式升级，不能绕过门禁。
4. 同一 Snapshot 的写入由写锁串行执行；原子多步变更优先使用 `edit apply`（内存原子批量编辑，支持 `--expected-revision`、`--dry-run` 以及写盘前内存类型/测试校验闭环 `--verify` / `--verify-tests`，失败自动回滚不改盘）或 `edit transaction`，并把返回的 `scoped_revision` 传给 revision 守卫，只有改到同一定义才冲突；并行分支合并使用 `calcit edit merge <base> <ours> <theirs>`（可用 `calcit edit merge --setup-git` 配置仓库本地 Git merge driver）。
5. 先用视图读程序（`query defs <ns> --signatures`、`query context`/`schema`/`def --only examples`、`query refs <target> --transitive`、`query usages`、`query type-at`），视图不够再读 `query def`，不直接读 Snapshot 文本；target、path 和替换内容必须来自 `query` / `tree show`；修改前展示真实 subtree，修改后重新 show/search，并运行项目规定的 check（含 `--all-defs --include-tests`）、test 和目标 codegen。`:require` 的 import rule 与 `:refer` 名称列表不加 `[]`，写成 `respo.core :refer $ render! clear-cache!`；程序中的 List 构造与批量命令输入的外层容器不受影响。
6. 不得把 `CURSOR`、`FOLDED:*`、chunk 标题、path annotation 或 `preview_tree` 写回 Snapshot；机器读取 cursor 时只信 `tree` 字段。
7. 发现语言/编译器/CLI 缺陷，向 Calcit 核心仓库提交最小复现；发现模块缺陷，先用解析后的模块路径和 Git remote 确认 owner，再提交到模块仓库。不能猜仓库，也不能只留在聊天或提交说明中。API 写法先查已安装版本的 `query type/def/context`；core 改名与改签名遵守 [稳定与集中迁移策略](features/api-roles.md#核心-api-稳定与集中迁移)，不把规划或内部路径当作公开承诺，不只更新 baseline 就删除兼容入口。
8. 避开三类动态语言遗留陷阱：裸 `JsObject` 不写 `.-prop`/`aget`/`js-get`（改用 `defexternal` / `:external-object` + `js-cast` 或 `JsValue`；字典/联合/Promise 用 `to-js-dict`+`JsDictScalar`、`defexternal-union`、`JsPromise<T>`+`calcit.js/js-await`）；单值分派用 `match`，`cond` 仅用于多谓词/区间条件且以 `true <fallback>` 结尾（不用 `:else`，语句用 `true &unit`）；业务代码禁用 `number?`/`string?`/`map?`/`nil?` 等运行期谓词（改用 `defenum`/`Option`+`match` 或 `JsValue`，清零加 `--deny-migration-warnings`）。

普通应用修改按一个闭环执行，不必预先学习 Canonical ABI。以下占位符须从当前项目查询结果和用户目标替换，不能原样运行：

```bash
calcit query context '<namespace/definition>' --format edn
calcit query search '<existing-leaf>' --filter '<namespace/definition>' --exact
calcit tree show '<namespace/definition>' --path '<path-from-search>'
calcit tree search-replace '<namespace/definition>' --pattern '<existing-leaf>' --input-format cirru --code 'quote <replacement-leaf>'
calcit tree show '<namespace/definition>' --path '<path-from-search>'
calcit --check-only
calcit test '<namespace>/<definition>' --require-match
calcit --entry '<named-entry>' calcit.cirru
```

最后一条会按入口 mode 执行或生成目标产物。替换前确认唯一命中并查看真实 subtree；替换后重新查询。涉及多个定义或调用点时改用 transaction 与 revision 前置条件，完整命令和失败恢复再按需读取下文章节。

按需加载权威细节：

```bash
calcit docs agents --full
calcit docs read edit-tree.md 'Atomic Transactions'
calcit docs read edit-tree.md 'Persistent Tree Cursor'
calcit docs read query.md --full
calcit docs read project-structure.md --full
calcit docs read library-quality.md --full
```

`calcit docs agents --contract` 输出本节、contract version 和稳定 digest。digest 未变化时可在新仓库只重读本契约；首次使用、digest 变化或任务触及未覆盖能力时读取 `--full` 或上述相关 section。`--full` 始终是权威完整指南。

## 通过视图阅读程序

Snapshot 是结构化数据。理解程序时先选与任务对应的视图，只在视图答不了时才读完整源码；直接读取 `calcit.cirru` 文本会消耗大量上下文，也绕过了已有的语义信息。

| 阅读任务 | 视图 |
| --- | --- |
| 了解一个模块 | `query ns <ns>` 看 imports；`query defs <ns> --signatures` 看每个定义的签名与 doc 首行 |
| 理解一个定义 | `query schema`、`query def --only examples`（加 `--format cirru` 仅看可写回 Cirru、省去重复 JSON AST）、`query def --only tests`、`query def --summary`；需要依赖、用法与诊断时用 `query context --format edn` |
| 修改前评估影响 | `query refs <target>` 查顶层定义、名义类型、`defstruct` 字段（`ns/Type:field`）、`defenum` 变体（`ns/Enum:variant`）与 `deftrait` 方法（`ns/Trait:.method`）的全项目语义引用；加 `--transitive`（可选 `--max-depth <n>`）按宽度优先展开反向引用链并汇总受影响 `:entries` 与挂载 `:tests`；`query usages <ns/def>` 查源级符号候选；跨定义调用链用 `analyze call-graph` |
| 排查类型问题 | `query type-at <ns/def> --path code@...` 与诊断里的 evidence；接收者方法用 `query type Option` / `Result` / `'Option Number'` |
| 定位要改的节点 | `query search <pattern> --ns <prefix>` / `query find` 给出路径，再 `tree show` 看真实 subtree |
| 需要完整代码 | `query def`（大定义会分块）；要整段改写时用可写回的定义视图 |
| 改写一个命名空间里的多个定义 | `query ns <ns> --format cirru` 读出该命名空间的 FileEntry 数据，改完用 `edit ns` 写回 |

签名概览示例（`calcit/test-types.cirru`）：

```text
Definitions: 52
  Person  StructDef - Struct definition for type checks
  add-numbers  Fn Number Number $ -> Number
  describe-typed  Fn String Number $ -> String - Combines typed label and number
```

没有 schema 的定义显示 `(untyped)` 与声明头（如 `(untyped) defn helper $ x`），值本身不进入概览。`scripts/check-agent-interface.mjs` 中的视图阅读任务记录每个视图的输出字节数，并要求答案出现在视图中、字节数少于对应 Snapshot。

## 0. 开始修改前

1. 先遵守当前仓库的 `AGENTS.md`、README 和用户要求；本文只补充 Calcit 源码操作规则。若仓库示例被当前 CLI 以 `Unrecognized argument` 拒绝，保持原约束意图，用该子命令的 live `--help` 换成当前参数，不要因此绕过 `calcit` 直接改 Snapshot。
2. 每个任务第一次执行 `calcit edit`、`calcit tree` 或 cursor mutation 前，必须先读取当前 CLI 内嵌的紧凑 mutation contract；首次使用、digest 变化或任务超出契约覆盖范围时再读取完整指南：

   ```bash
   calcit docs agents --contract
   calcit docs agents --full # first orientation, changed digest, or task-specific need
   ```

3. `calcit.cirru` 是 **Cirru EDN 树形 Snapshot**，不是按行维护的文本源码。旧项目若只有 `compact.cirru`，先按 upgrade 指南迁移；当前工具会拒绝旧文件名。不要用 line patch、正则脚本或 formatter 直接改 Snapshot；使用 `calcit edit`、`calcit tree`、`calcit cursor`。
4. `CURSOR`、`FOLDED:*`、chunk 标题和 path annotation 都是展示信息，绝不能复制回 Snapshot。`cursor show --format json` 中 `tree` 才是真实节点，`preview_tree` 只是展示树。

会写回 Snapshot 的 `edit`、`tree`、`config` 和 cursor mutation 会先核对同目录
`deps.cirru :calcit-version`。若项目固定版本与当前 CLI 不一致，命令会在写入前失败；应改用项目固定的
Calcit 版本，或先显式执行 `caps deps.cirru upgrade --all` 升级项目。查询、dry-run、cursor 导航，以及尚未
声明 `:calcit-version` 的旧项目不受此门禁影响。

### 0.1 发现 Calcit 缺陷时：定位归属仓库并提交 Issue

发现 **Calcit 语言、编译器、运行时或 CLI 工具** 的可复现问题时，必须向该工具的维护仓库提交 GitHub Issue；不要把问题只留在当前项目的提交说明、错误 sidecar 或聊天记录里。发现 **类库/模块** 问题时，也必须提交到该类库的维护仓库，而不是误报到使用它的应用项目或 Calcit 核心仓库。

先收集最小复现、实际结果、预期结果、`calcit -v`、平台和相关命令。类库问题先从解析后的模块路径确认归属，再创建 Issue：

```bash
calcit config modules
# 从输出中复制该模块的实际目录；不要猜仓库名。
git -C '<module-directory>' remote get-url origin
# 将 origin 规范化为 OWNER/REPO 后，确认目标确实是对应 GitHub 仓库。
gh repo view OWNER/REPO --json nameWithOwner,url
mkdir -p .calcit/snippets
gh issue create --repo OWNER/REPO --title '<concise problem title>' --body-file .calcit/snippets/calcit-issue.md
```

`gh issue create --repo OWNER/REPO` 可显式提交到**非当前仓库**；不要依赖 cwd 或当前 Git remote 推断目标。若模块目录没有自己的 GitHub origin，先根据其路径、模块元数据、发布页或维护文档找出权威仓库；仍无法确认归属时，报告这一阻塞并向用户确认，不能把 Issue 猜测性地投到核心仓库。

Issue 正文至少包括：最小 Snapshot/snippet 或步骤、实际与预期行为、完整诊断输出、Calcit/模块版本、操作系统与架构。删除 token、私有路径、业务数据和其他机密；大型 Snapshot 应改为最小可公开复现。提交后记录并回报 Issue URL、`OWNER/REPO` 和所用版本，方便后续追踪。

以下命令默认在项目根目录读取 `calcit.cirru`。只有操作临时副本或非默认 Snapshot 时才显式写文件：

```bash
calcit query config
calcit .calcit/snippets/demo.cirru query config
```

当 cwd、`calcit.cirru` 或多个 Snapshot 可能混淆时，先选定文件，并在后续查询、mutation、验证中始终显式传同一个路径（如 `calcit ./calcit.cirru ...`）。遇到 `compact.cirru` 时暂停 mutation，先复制或重命名为 `calcit.cirru` 并按 upgrade 指南验证。非默认 Snapshot 会包含在 `Command:` 回显中；默认值为减少噪音会省略，需要审计展开后的全部默认选项时加 `--verbose`。编辑命令使用 `--code` 时，回显仅列出内联输入的 UTF-8 字节数，使用 `--file` 时列出文件路径。必要时结合 `query config` 确认项目身份。

`calcit [snapshot-file]` 默认选择 `entries.default` 并按它的 `:mode`（`:native` / `:js`）单次运行；`--entry <name>` 选择其他入口。显式 `js` 保留为覆盖方式。只有明确需要监听时才加 `-w` / `--watch`。`calcit ir` 只用于编译器/生成结果调试，不作为日常构建或完成证明；面向 viewer/外部工具导出源码与静态元数据时可用 `calcit ir --sources-only --emit-path <dir>`，其 `:sources` 包含源码、schema/逐路径推断类型、定义级依赖与调用/反向引用索引（`:deps` / `:calls` / `:callers` / `:referenced-by`）、`:layer`、`:features` 以及名义类型拓扑（`:shape` / `:traits` / `:implementors`）。这里的 snapshot 文件不要与 `--entry <named-entry>` 混淆。

临时验证代码使用 `calcit eval '<snippet>'`；多行代码或需要绕过 Shell 转义时，使用 `calcit eval --stdin` 从管道读取。两种输入方式互斥，旧顶层 `calcit exec` 已移除。

`eval` 使用独立的片段上下文。需要访问项目定义时，在项目根目录显式使用 `calcit eval --dep ./ '<namespace/definition> ...'`，或把 `--dep` 指向具体 Snapshot 文件；目录以 `/` 结尾。显式加载会保留项目的 `app.*` 和其他 namespace，片段自己的入口避开已有名称；不同依赖中的同名异内容 namespace 仍会报冲突。仅含 `compact.cirru` 的模块目录会被拒绝并提示迁移，先按 [升级指南](run/upgrade.md) 迁为 `calcit.cirru`。位置参数写成 `calcit calcit.cirru eval ...` 不会自动加载项目，首行 `ns ... :require ...` 也不能代替 `--dep`。加载依赖不执行其 init/reload，但片段调用的函数仍会执行；用真实项目定义验证加载，不用 core `range` 作为证据。实例见 [eval 项目上下文](run/eval.md#加载项目定义与外部模块)。

仅在任务以 WASM 为目标时加载目标专用指南：`calcit wasm <snapshot>` 生成 browser/embedded core module；`calcit wasm <snapshot> --boundary component` 生成供 Component tooling 包装的 core module；`calcit wasi <snapshot>` 默认生成 WASI 0.3.1 command，显式加 `--boundary native` 才生成 Preview 1 command。这些产物不能互换，也不能从 binary 名称猜测宿主能力。先看对应子命令的 `--help`，再用 `--check-only` 获得当前目标的类型与 capability 诊断；普通 JS/native 应用修改不需要 Canonical ABI 知识。

WASM/Component 类型闭包、异步 adapter 和 ABI 细节见 [WASM Component 边界](installation/wasm-component-boundary.md)；WASI 版本、命令、preopen 和已支持的宿主能力见 [CLI 选项](run/cli-options.md) 的 WASI 部分。只有生成 Component contract/WIT 时才按需查阅 `calcit ffi export --boundary component` 与 `calcit-bindgen` 文档。不要调用已停止发布的 `cr-wasm` 或仓库内部回归 harness 代替公开命令。

## 1. 30 秒项目盘点

如果用户已经给出 `namespace/definition`，可直接从 `query context` 开始；否则依次执行：

```bash
calcit -v
calcit query config
calcit query ns
calcit config modules
# Dependency intent audit (when deps.cirru uses dev-dependencies):
caps tree
# Choose a module from the tree, then explain its root/transitive path:
caps why '<owner/repo>'
# 从 query ns 的输出中选择真实 namespace，再执行：
calcit query defs '<namespace>'
```

- `query config`：确认 init/reload、版本和项目配置。
- `query ns`：先发现 namespace，不要猜 `<ns>`。
- `query defs <ns>`：从真实定义名中选择 target。
- `config modules`：确认依赖边界；不要修改已安装依赖目录来代替当前项目修改。
- `caps tree` / `caps why`：审计 `deps.cirru` 的已解析下载图和传递来源；它们不分析
  Calcit 源码，因此不能单独证明模块是否被某个 entry、测试或 Markdown 示例实际使用。

### 1.1 依赖分组审计：runtime、development 与源码使用是三件事

`deps.cirru` 的 `:dependencies` 是消费者在运行或编译时需要的模块；
`:dev-dependencies` 仅供当前项目的测试、examples、Markdown 检查和维护任务使用。根项目会安装
两组，递归解析某个模块时只读取它自己的 `:dependencies`。先直接阅读 `deps.cirru` 的两个根分组，
再用下面流程审计；不要仅凭模块出现在 `.calcit/modules/` 就把它判为 runtime 依赖：

```bash
caps tree
caps why '<owner/repo>'
calcit calcit.cirru config modules
calcit calcit.cirru config modules --entry '<entry-name>'
calcit calcit.cirru config show --format edn
calcit calcit.cirru config modules --entry '<entry-name>' --format edn
calcit calcit.cirru config type-slots --entry '<entry-name>' --format edn
calcit calcit.cirru --check-only
calcit calcit.cirru --entry '<entry-name>' --check-only
calcit calcit.cirru --check-only --incremental
calcit calcit.cirru --check-only --keep-going --format edn
calcit calcit.cirru --check-only --all-defs
calcit calcit.cirru --check-only --all-defs --include-tests
# 这里 --snapshot 指定 Snapshot 文件，--entry 仍表示 named entry：
calcit calcit.cirru docs check-md README.md --snapshot calcit.cirru --failures-only
```

`caps tree` 和 `caps why` 回答“该仓库为什么被依赖解析器安装”；目前它们会合并显示两个根分组，
所以根归属仍以 `deps.cirru` 为准。`config modules` 回答“某个 entry 配置加载哪些模块”；每个 named
entry 都是独立配置，不能假设其模块继承 default。
库被消费时仍会递归装载自己的 default 模块图；只把 UI/Reel 等移到 `:dev-dependencies`，不能解除该装载要求。
先按 [库 / Demo 模块边界](installation/modules.md#库和-demo-使用不同模块图) 分离入口和完整模块图，
再用干净运行依赖消费者与完整 Demo entry 分别验收；不能删除 Demo 或静默忽略缺失模块。
`--check-only` 默认只验证所选 entry 的可达预处理路径，默认遇到首个阻断问题即停。
使用 `--all-defs` 时，会检查项目命名空间中的每个 definition（包括 entry 不可达的 definition），并隐含 `--keep-going`。
需要为迁移或批量修复收集互不依赖的问题时，使用同一入口的
`--keep-going --format edn`。报告中的 `failed` 是已确认的当前 definition 诊断，`blocked` 表示依赖失败而跳过，
`cascaded` 表示无法安全归属当前 definition 的意外失败；三者都使进程非零退出。不要把 blocked 当成新的类型错误，也不要
要求工具在 expression 内猜测恢复。Cirru EDN 是 Agent 默认结构化格式，只有下游只接受 JSON 时才改用
`--format json`。未使用 `--all-defs` 时，该检查范围只包含所选 entry 的可达预处理路径，
而 `docs check-md` 默认只带所选 Snapshot 的 default entry 模块；有测试或文档专用模块时，可通过
`--snapshot` 选择相应的专用 Snapshot，或重复传入 `--dep`，不能用 `--entry` 选择该命令的 named entry。
`--all-defs` 会检查未调用的本地公开 API 定义；动态加载和外部消费者的实际调用仍需单独验收。

`config modules --entry` 与顶层 `--entry` 均选择 named entry；`docs check-md --snapshot` 则选择用于
检查的 Snapshot 文件（默认 `calcit.cirru`）。旧写法 `docs check-md --entry` 会报错并给出迁移提示，避免同名参数指代两种对象。

Agent 和 CI 读取 entry 配置时优先使用 config 查询的 `--format edn`；对接仅支持 JSON 的工具时显式使用 `--format json`，不要解析彩色 human 输出。三个命令
都返回带版本、命令、数据、诊断与 Snapshot revision 的单一 envelope；EDN 键为 `:schema-version`、
`:command`、`:data`、`:diagnostics`、`:revision`，JSON 对应 `schema_version` 等兼容名称；
entry 不存在或 Snapshot 配置无效时仍输出结构化诊断并以非零状态退出。

读取源码优先使用 human 输出；其中包含代码的查询与 `tree show` 按 Markdown 组织，Cirru、JSON AST 和普通说明使用明确的 fenced block 或段落边界，适合人类 review，也方便 LLM 保留代码边界。需要稳定字段、自动分支或静态证据时优先使用 `--format edn`；仅对接 JSON-only 工具时显式使用 `--format json`。两种结构化格式各自承诺 stdout 为单个可解析 envelope；`ffi export` 默认输出 EDN，对接 JSON 时传 `--format json`。不要把 Markdown heading、fence 或截断说明复制为 Calcit 源码。

## 2. 最小心智模型

### 2.0 Source、core 与 backend 不是同一棵可写树

Agent 修改的是 Snapshot 中的表层 quoted AST。macro 展开、名称解析、类型导向 lowering 和 backend 生成结果是
编译器拥有的语义视图，只用于理解、诊断和验证；不能把展开树或生成 JS 直接回写成 source。

诊断若来自 core/backend，应沿 origin 回到真实 definition/path。只有建议能唯一定位表层节点、证明求值顺序与
失败行为不变，并携带当前 revision/fingerprint 时，才允许自动应用。无法回溯的建议只报告；不得自动加入
`unsafe-coerce`、扩大 Dynamic、选择业务默认值或修改 `:tests` 预期。

完整契约见 `../RFCs/09-12-layered-semantics-and-agent-fixes-rfc.md`。未来 `calcit fix` 只会复用这些编译器证据和
结构化 transaction，不要求 Agent 解析 human warning 或自己逆向 macro expansion。

| 概念       | 含义                                                         | 操作习惯                                      |
| ---------- | ------------------------------------------------------------ | --------------------------------------------- |
| Snapshot   | 整个项目的 EDN 数据树                                        | 只通过 `calcit` 修改                              |
| target     | `namespace/definition`                                       | 先从 `query ns/defs/find` 获取                |
| path       | definition 内的树坐标，如 `@3.2.1`                          | mutation 后可能变化，不长期缓存               |
| cursor     | 带 target、path 和 fingerprint 的本地选择                    | 连续编辑时优先使用，避免反复搬运数字坐标      |
| definition revision | definition 的内容版本，由 context/cursor 返回              | 判断语义证据或 cursor 是否过期                 |
| Snapshot revision | 整个 Snapshot 的内容版本，由 transaction dry-run 返回        | 传给 `--expect-revision` 阻止覆盖并发修改       |

`query def` 对格式化后达到 2KB（`--chunk-trigger-bytes`）的大定义默认可能输出 chunked preview，较短定义整段显示；先用 `query def '<ns/def>' --summary` 或默认 `query def` 看结构，确实需要完整定义时才用 `query def '<ns/def>' --raw`。不要把 `FOLDED:*` 或 chunk 标记当成源码。需要整段改写一个定义时，用 `query def '<ns/def>' --format cirru` 读出只含 `quote $ <定义>` 的源码，修改后原样交给 `edit def '<ns/def>' --overwrite --input-format cirru --file <文件>` 写回；未修改的视图写回后 Snapshot 字节不变。

一次修改同一命名空间中的多个定义时，读出该命名空间在 Snapshot 中的 `%{} 'FileEntry` 数据，改完先 dry-run 再提交：

```bash
calcit query ns '<namespace>' --format cirru > .calcit/snippets/ns-data.cirru
# 修改需要变化的 CodeEntry；不要删除未打算删除的定义
calcit edit ns '<namespace>' --file .calcit/snippets/ns-data.cirru --dry-run --format edn
calcit edit ns '<namespace>' --file .calcit/snippets/ns-data.cirru --expect-revision '<scoped-revision>'
calcit --check-only
```

数据中的字段（包括 `:tests`、`:examples`、`:schema`）都会按写入内容保存。dry-run 按定义报告 added/changed/unchanged/removed 和变化的字段；确认只有预期定义变化后，把返回的 `:scoped-revision` 传给 `--expect-revision`。数据中缺少的定义需要 `--allow-remove` 才会删除，重命名用 `edit rename`。

path 使用从零开始的 child index：`@3.2` 表示先取 definition 根 list 的 child 3，再取其 child 2；空 path 表示 definition 根节点。结构 mutation 后旧 path 可能失效，优先重新查询或使用 cursor。必须直接使用旧数字 path 时，`tree replace/delete/insert-*` 推荐同时传 `--expect 'quote ...'`；实际节点或插入锚点不匹配时命令会在写入前失败。

搜索选择规则：

- 按定义名跨 namespace 找：`calcit query find <symbol>`。
- 在源码 leaf 中找字符串、symbol、tag：`calcit query search <leaf> --source project --filter '<ns/def>'`。
- 按一段树形表达式找：`calcit query search-expr '<cirru-expr>' --filter '<ns/def>'`。

`query search` 默认为兼容的 `--source all`，会包含 project、所选 entry 的 dependencies 与 bundled core。
Agent 做本项目编辑定位时优先显式传 `--source project`；盘点 core 或依赖时分别使用 `core`/`deps`。
只需按定义盘点时可加 `--summary-only`；汇总省略单个路径和 cursor index，精确定位时去掉该选项。
JSON 中 definition 和 match 都带 `source`、`origin`，并用 `node_kind: leaf|call|expr` 区分裸值与调用位置。

编辑选择规则：

项目升级按下文 [项目升级入口](#项目升级入口) 读取唯一的升级顺序，不按版本猜 preset。

- 新增/移动 definition，修改 namespace、import、schema、元数据（`edit meta`）：`calcit edit`。
- 一次局部节点修改：`calcit tree`，优先 `search-replace`，其次明确 path 的操作。
- 在一个复杂表达式中连续移动和修改：`calcit cursor`（`set`/`show`/`clear`/`move`/`apply`）与 `@cursor`。
- 多个 mutation 必须一起成功：`calcit edit transaction`，先 `--dry-run`；主格式是 Cirru EDN，先运行 `calcit docs read edit-tree.md 'Atomic Transactions'` 查看最小 operation 文件和 revision 提交流程。
- 编译器已经证明等价的迁移：升级项目优先运行 `calcit fix --preset surface-latest-v2 --format edn`，单项排查才使用 `--rule`；两者互斥。冻结的 `surface-latest-v1` 保持原有四条规则。核对 `:data :filters :expanded-rule-ids`、`:data :suggestions` 中每项的 `:source-file`、definition/path、fingerprint，只选择 `machine-applicable`。提交时必须原样重复 preview 的 `--ns`、`--def` 以及 `--rule` 或 `--preset` selectors，再加 `--apply --expect-revision <revision>`。非空建议要求 `:data :validation :status` 为 `passed`；空建议接受 `not-needed` 并跳过 apply。revision 只保护 Snapshot 新鲜度，不能代替 scope 审阅。`requires-review` 或 `:replacement nil` 需要人类决定，Agent 不得自行猜测。完整字段与 VCS guard 见 `calcit docs read fix.md --full`。
- 历史版本迁移桥梁（`0.14.15` 两阶段修补、`0.28.x`–`0.31.0` 核心 API 改名、`:tests`/`:examples` 附带区域边界）均已收敛到 [升级手册](run/upgrade.md) 与 [历史版本迁移记录](run/upgrade-history.md)，不再在常规操作中手写旧 preset。
- 整个项目进入严格语义时，先运行 `calcit calcit.cirru fix --workflow strict --format edn` 保存项目 manifest；只按其中 `:resume :revision` 执行同一 workflow 的 `--apply --expect-revision`，随后运行 `--verify`。只读取结论并查看聚合后的可定位编译期项目宏诊断（`:data :workflow :macro-diagnostics`）时，可附加 `--summary-only`。不要为 schema、Dynamic 收窄、FFI trust 或业务默认值自行补决策；preflight 的 `external-gates` 只是调用方待办，`executed: false` 时不得当作已通过。
- 跨命名空间语义安全重命名顶层定义、名义类型、`defstruct` 字段（`ns/Type:field` 或 `--field`）与 `defenum` 变体（`ns/Enum:variant` 或 `--variant`）：直接使用 `calcit edit rename <target> --to <new-name> --dry-run --format edn` 预览，确认后带 `--expected-revision <rev> --verify`（或 `--verify-tests`）提交；冲突时前置报 `E_RENAME_COLLISION`，验证失败自动回滚不写盘。
- 局部绑定改名用 `calcit fix --rule rename-local-v1 --ns <ns> --def <def> --at <路径> --to <new> --format edn`；`(def name value)` 改为零参数函数用 `value-to-zero-arg-fn-v1`（须审阅求值时机与副作用变化）；缺失 schema 补全用 `synthesize-schema-v1`（仅 `machine-applicable` 可写回，不以单条 test/example 证明公共参数）。
- 证明诊断辅助规则：`concrete-return-proof-v1`（返回实现证据）、`callable-contract-proof-v1`（回调参数/rest/features 证明）、`nominal-write-proof-v1`（Struct `.assoc` 写入证据）均只产出 review 建议，不自动修改源码、不把 Struct 改 Map、不插入强转。

`defn`/`fn`/`let` body 本身可以顺序包含多个表达式，返回类型来自最后一项；`if` 分支/参数/binding 等单表达式位置才用 `do` 组合步骤（多余单表达式 `do` 可用 `single-expression-do-v1`、body 冗余 `do` 可用 `redundant-do-v1` 预览修复）。enum 模式匹配使用原生 `match`，静态 Struct 字段构造使用直接构造器，动态接收者字段查询使用 `get`。不得为了迁移通过而插入默认值、`unsafe-coerce` 或扩大 Dynamic。

CLI 入口按任务收敛：entry 语义验证使用 `--check-only`，只读事实使用 `query`/`analyze`，可证明的检测与改写统一使用 `fix` preview/apply，用户指定的结构修改使用 `edit`/`tree`/`cursor`。完整边界见 `calcit docs read workflow-entrypoints.md --full`。多个 named entry 需要重复执行严格静态门禁时，可在 Snapshot `:verification` 中声明 profile 并运行 `calcit calcit.cirru analyze verify --profile <name> --format edn`（详见 `calcit docs read verification-profiles.md --full`）。

同一个 Snapshot 的写命令串行执行（排他锁最多等待 5 秒），提交前再次校验读取 revision；并行请使用独立 Snapshot/worktree。升级 PR 中出现大段 `calcit.cirru` 文本变化时，先运行 `calcit calcit.cirru analyze program-diff <base-ref> --format edn`，核对 `:classification`、`:semantic-review-required` 与 `:schema-widening`。发布或评估公共 API 兼容性时，运行 `calcit analyze api-diff <base-snapshot> [target-snapshot] --format edn` 获取 SemVer 级别（`breaking` / `additive` / `patch` / `none`）与 `recommended-bump` / `pre-1-0-bump`。

### 项目升级入口

升级 Calcit 项目只按一份顺序执行：升级手册的“当前升级闭环”。本节随 CLI 内嵌，可用 `calcit docs agents 项目升级入口` 读取；
完整步骤直接从内嵌文档读取：

```bash
calcit --version
calcit docs read upgrade.md '当前升级闭环'
```

自 `0.64.0` 起，`calcit docs list` / `search` / `read` / `sections` / `scopes` 直接读取编译进 `calcit` 二进制的同版本内嵌 `docs/**/*.md` 语料，无需联网或额外同步 `~/.config/calcit/docs` checkout；同路径下内嵌文档优先于过时的本地克隆，而 `~/.config/calcit/docs` 中的额外自定义页与项目模块文档（`--module <name>`）仍会保留。API 事实继续以 `query def/type` 为准。

该顺序把每个动作归为三类，Agent 按类别决定能否自行执行：

- **可证明自动迁移**：`fix --workflow strict` 与已发布 rule/preset 中标为 `machine-applicable` 的候选，按预览 revision 应用。
- **项目级需审阅事务**：`requires-review` 候选、`--pattern` / `--replace` 模板、schema、FFI 信任与业务默认值；展示给用户审阅后才应用，类型检查通过不代表语义等价。
- **仅文档提示**：行为变化、已退役桥梁和后端差异；按手册对应章节处理，没有唯一改法时保留待办。

旧版本才有的迁移桥梁先用项目当前固定的已发布 CLI 完成，再升级依赖；不得改动或忽略 `deps.cirru :calcit-version` 来绕过版本门禁。

### Feature-level architecture scaffold

当任务包含多个相互调用的 definition 时，先把架构写入版本控制中的
`docs/architectures/<feature>.cirru`，再运行 scaffold planner：

```bash
calcit calcit.cirru edit scaffold --file docs/architectures/order.cirru \
  --dry-run --format edn
```

Architecture plan 是 Cirru EDN 数据：definition FQN 和 `:params` 使用
Symbol，调用/类型关系使用 `:: :call` / `:: :type` anonymous enum，不能用
混合类型的 `[]` 表示。先查看 `reconciliation`、warnings 与 work items；
已有 definition 仍会出现在结果中。只有确认 revision 后才 apply：

```bash
calcit calcit.cirru edit scaffold --file docs/architectures/order.cirru \
  --expect-revision md5:... --format edn
```

apply 只创建缺失的 `:ensure` definition，不覆盖已有 code/doc/schema。新建
函数带 `:scaffold` tag 和 `todo!`，因此会产生 `E_TODO`；它们是待分配的
work items，不是已经完成的实现。父 Agent 可以并行分发 work item，但第一
版仍应在最新 Snapshot 上串行合并实现，使用 revision/write-set 防止陈旧写入。

Architecture 计划放在 `docs/`，而 `.calcit/` 只保存本机 cursor、error 和
snippets 等临时状态；不要把需要评审的设计落进隐藏目录。

## 3. 高频黄金路径：查询 → 编辑 → 验证

下面是需要替换 `<...>` 占位符的任务模板，不能原样执行。target、needle 和 replacement 必须来自当前项目及用户目标。先看搜索结果中的 `[#N]`，确认后再用同一序号设置 cursor：

```bash
calcit query context '<namespace/definition>' --format edn
calcit query search '<existing-leaf>' --filter '<namespace/definition>' --exact
calcit query search '<existing-leaf>' --filter '<namespace/definition>' --exact --set-cursor 0
calcit cursor show
calcit cursor apply replace --input-format cirru --code 'quote <replacement-leaf>'
calcit tree show @cursor --path @cursor
calcit query type-at @cursor --path @cursor --format edn
calcit --entry '<target-entry>' calcit.cirru --check-only --ns '<public-namespace>' --format edn
calcit analyze check-examples --ns '<namespace>' --def '<definition>'
calcit test '<namespace>/<definition>'
```

`type-at --format edn` 的语义路径可能是 `code@3.2`，而 `tree --path` 需要 `@3.2`；不要把仍含 `code@` 的 follow-up 命令直接交给 `tree`。公开 API 审计 `--check-only --ns` 与其他结构化输出一样优先使用 EDN，对接 JSON-only 工具时再选 `--format json`。

读取 `query type`、`type-at` 或 `context` 的方法契约时，先看 `status`：`proven` 表示接收者实例化后，调用参数与结果已有精确类型；`open` 表示仍含 `Dynamic`/`DynFn` 或缺少可证明的 schema，不能据此生成精确调用。例如普通 `Option<Dynamic>` 的 `.unwrap-or` 是开放契约，但已证明为空的 core `Option :none` 可以由具体 fallback 推断类型；不读取内部值的 `.some? -> Bool` 仍可证明。`ambiguous` 需要先消除 trait/impl 来源冲突，不要按展示顺序猜一个实现。查询不再给方法分配首选/兼容角色；名字的语义与迁移路线通过现有 API 命名文档和升级指南查询，不能仅凭 `proven` 或列表顺序猜测首选。

创建 Ref 使用 `ref value`（局部）与 `defref *name value`（命名空间级，热重载保留状态），谓词为 `ref?`。不要用 `ref` 作局部绑定或参数名。默认 Native 与 Browser JS 目标（宿主追踪式 GC）允许具体 `Ref<T>` 直接持有闭包、`Any` 或 `(Dyn Trait)`，不再需要已于 `0.63.0` 移除的 `(:open :cache)`；Perceus WASM/WASI 与 `--static-core` 则强制执行无环 `RefSafe` 校验（`E_SCHEMA_DEF_MISMATCH`）。需要响应状态变化时，使用显式更新/分派函数（在 `reset!` / `swap!` 后显式调用投影或更新回调）；旧的 `add-watch!` / `remove-watch!` 已在 `0.63.0` 移除。

最后运行当前仓库规定的测试和目标 codegen。只有项目目标是 JS 时，`calcit js` 才是对应的编译检查；它不是所有 Calcit 项目的通用完成证明。

### 废弃 API 清理

迁移 API 时，先运行 `calcit analyze weak-types --only deprecated-call --ns-prefix <package>` 查看调用路径和替换说明；结构化报告优先使用 `--summary-only --format edn`，对接 JSON-only 工具时显式选择 `--format json`。目标范围 `calls` 为 `0` 只说明该次分析没有发现旧调用，不是删除旧 API 的充分证据。退场前还须核对活跃下游的源码、附带测试/示例、宏生成代码、CI/文档、锁定的已发布依赖与未合并迁移，并通过类型、失败行为、求值顺序及目标后端的实际回放；首选入口须已发布，core 方法实现也须与待删入口解耦。未达到这些条件时保留兼容入口及其 `:deprecated` tag，说明具体阻塞。

对于唯一 leaf 的小改动，可以不用 cursor：

```bash
calcit query search '|Old title' --filter 'app.main/comp-page' --exact
calcit tree search-replace 'app.main/comp-page' \
  --pattern '|Old title' --input-format cirru --code 'quote "|New title"'
calcit query search '|New title' --filter 'app.main/comp-page' --exact
```

多匹配时 `search-replace` 会拒绝猜测；查看候选后用 `--pick <N>`，或改用 search → cursor → apply。

同一调用形状跨多个定义时，先用 `calcit fix --pattern 'old-helper ?x' --replace 'new-helper ?x' --format edn`
逐处预览，再以同一选择和 `--apply --expect-revision '<revision>'` 明确采用已审阅的模板。
需要纳入附带测试/示例时加 `--include-attached`。这不是语义证明型自动修复；变量绑定、quote 保护、VCS 和暂存严格检查的边界见
[项目级结构改写](run/fix.md#项目级结构改写)，成功后仍运行原断言与目标 backend。

`--set-cursor` 会选中匹配 leaf。若要在它所在的表达式旁插入 sibling，先移动到 parent；插入后 cursor 仍跟随原表达式，再用 `next` 选中新节点：

```bash
calcit query search '<leaf-in-expression>' --filter '<namespace/definition>' --exact --set-cursor 0
calcit cursor move parent
calcit cursor apply insert-after --input-format cirru --code 'quote $ <new-expression>'
calcit --cursor-after focus cursor move next
```

新增 definition 与 import 的最短路径：

```bash
calcit edit add-ns app.util
calcit edit def 'app.util/double' \
  --input-format cirru --code 'quote $ defn double (x) (* x 2)'
calcit edit add-import app.main \
  --input-format cirru --code 'quote $ app.util :refer $ double'
calcit query def 'app.util/double'
calcit --check-only
```

`edit def` 写盘前检查定义形状与具名形式的名称一致性，项目/依赖定义宏按源码和 import 识别。
顶层 `fn` 的名称由 Snapshot key 提供，须有参数列表与函数体。`--allow-unknown-head` 只放行未知头部，
不放行非法根节点或具名形式的名称不一致。事务复用同一检查，失败不写盘；Markdown 标题和围栏不是代码输入。
这不替代类型检查，也不证明自定义宏的展开结果；继续运行项目规定的 check/test。

创建 macro 也只需要一条 `edit def`。CLI 会从参数表生成可立即加载的保守严格 contract：输入先按
`Syntax` 处理，展开结果为 `Expr<Dynamic>`，capabilities 默认为空；之后再根据真实语义用
`edit schema` 收窄，不要手工修补 Snapshot：

```bash
calcit edit def 'app.util/identity-form' \
  --input-format cirru --code 'quote $ defmacro identity-form (value) value'
calcit query def 'app.util/identity-form' --format json
calcit --check-only
```

已有严格 Macro schema 在覆盖 macro 实现时会保留。参数表无法形成合法 required/optional/rest
形状时，`edit def` 会在写盘前拒绝；`edit transaction` 使用同一规则。`?` 仅用于迁移旧 macro，
新接口仍应优先使用严格类型能够表达的参数形状。

`edit add-import` 接收一条 import rule body，不包含 `:require`；优先使用它。只有明确要整体替换全部 imports 时才使用 `edit imports`。已有 definition 或同来源 import 需要覆盖时必须显式加 `--overwrite`。优先局部 tree mutation，不要为了改几个节点整段覆盖。最后仍需运行项目规定的测试与 codegen。

整体替换多条 import 时，`edit imports --input-format cirru --file imports.cirru` 的主格式是 quoted Cirru AST，而不是 JSON：

```cirru
quote $ []
  respo.core :refer $ div span
  respo-ui.core :as ui
```

CLI 去掉外层 `quote`，确认 `[]` marker 后，把数组内部每个表达式作为一条 import rule；不要包含外层 `:require`。
必须对接 JSON 时显式传 `--input-format json-ast`，并用完整节点
`["[]",["respo.core",":refer",["div","span"]]]`。默认 `auto` 仍读取旧的规则数组，但只用于兼容已有脚本。

## 4. Cursor 连续编辑

cursor 面向人和编辑器的连续导航与 Paredit 式修改，Agent 常规修改使用第 3 节的 query → tree 路径；需要时阅读 `calcit docs read edit-tree.md 'Persistent Tree Cursor'`。

## 5. Cirru / Calcit 语法生存指南

先区分三个阶段：**Cirru 文本 → list/leaf AST → Calcit 求值**。`calcit.cirru` 再用 Cirru EDN 保存整个 Snapshot，其中 definition 的 `:code` 是 quoted AST。`calcit cirru parse` 只证明文本能解析并展示树形；它不保证这棵树具有预期的 Calcit 语义。`calcit cirru parse-edn` 查看的是 EDN 数据，不是同一个解析阶段。

### 5.1 先看 AST，不要按传统 Lisp 猜括号

Cirru 用 2 个空格表示一层嵌套，不使用 tab；同一行的空格分隔节点，圆括号创建行内 child list，`$` 把其右侧整体折叠成一个 child，连续 `$` 从右向左结合：

```text
a b c          => ["a", "b", "c"]
a $ b c        => ["a", ["b", "c"]]
a (b c) d      => ["a", ["b", "c"], "d"]
a $ b $ c d    => ["a", ["b", ["c", "d"]]]
```

下面的多行形式同样得到 `a (b c) d`：

```cirru.no-check
a
  b c
  , d
```

缩进新行本身会形成 list，所以不带逗号的裸 `d` 是 `["d"]`，Calcit 会把它当作零参数调用；`, d` 才把 leaf `d` 放进父表达式。这个规则尤其影响函数、`let` 和分支的最后一个返回值：

```cirru.no-check
fn (x)
  , x
```

圆括号不是可随意增加的装饰。`range 3` 是 `["range", "3"]`，而顶层 `(range 3)` 是 `[["range", "3"]]`，会尝试把内层结果再次当作函数调用。类似地，`x $ (f a)` 会产生 `["x", [["f", "a"]]]`；通常应写 `x $ f a` 或 `x (f a)`。

在 Respo 属性 map 中，缩进同样决定 key 属于哪一层；下面的 `:click` 属于 `:on` 对应的内层 `{}`：

```cirru.no-check
div
  {}
    :class-name $ str-spaced css/a css/b
    :on $ {}
      :click $ fn (e d!)
        js/log e
```

### 5.2 高频字面量与求值陷阱

- `hello` 是 symbol，`|hello` 是 string，`:hello` 是 tag；字符串必须保留 `|`。含空格写 `"|hello world"`，其中双引号只保护一个含空格 token，单独写 `"hello"` 仍是 symbol。
- `[]`、`{}`、`#{}` 是 Calcit 的集合构造符号，不是包围源码的定界符。作为普通参数的裸 `[]` 是函数值，不是空 list；可靠写法是先 `init $ []` 再传 `init`，或显式使用 `([])`。
- `let` bindings 必须是 pair list：单行写 `let ((x 1)) ...`；多行时 bindings 比 body 多缩进一层：

  ```cirru.no-check
  let
      x 1
      y $ + x 1
    + x y
  ```

- `map`、`filter`、`foldl` 等 Calcit 集合函数把集合放在前面；不确定参数顺序时运行 `calcit query def calcit.core/map --only examples` 或查询对应定义，以当前签名和示例为准。
- 改动缩进、`$`、`,` 或圆括号都会改变 AST 和 path；修改后重新 show/search，或继续使用 cursor。

### 5.3 可选参数优先使用 `Option`

新代码优先用 `Option<T>` 表达“可能没有值”，减少通过参数列表里的 `?` 设置可选参数，也减少用 `nil` 表达缺失。函数末尾连续声明为 `Option<T>` 的参数可以在调用时省略；Calcit 会依次补成 `Option :none`。同样，已知 Struct 定义可以直接用 `Struct :field value` 构造，声明为 `Option<T>` 的字段可以省略并自动得到 `Option :none`：

```cirru.no-check
; :schema -> quote $ Fn String (Option String) (Option Number) (-> Unit) (:features :io)
defn request (url trace-id timeout-ms)
  println url trace-id timeout-ms

request |/health
request |/health (Some |trace-1)

defstruct Profile (:name String) (:bio (quote (Option String)))
Profile :name |Ada
```

构造 Struct 的字面量（直接构造器、按期望类型改写成 Struct 的 `{}`）里，给 `Option<T>` 字段的值类型已知是 `T` 时会自动包成 `Option :some value`，所以 `Profile :name |Ada :bio |hi` 与 `Profile :name |Ada :bio (Option :some |hi)` 等价。只有构造处这样做：`assoc`、函数参数和返回值不会把 `T` 隐式变成 `Option<T>`。

`Some x` / `None` 是 `Option :some x` / `Option :none` 的简写，类型推断相同；新代码优先写短形式，`calcit edit format` 会把长写法改写成短写法。`match` 分支仍写 `(:some x)` / `(:none)`。

这项语法糖只处理**结尾连续的** `Option` 参数：位于必填参数之前的 `Option` 仍然必须显式传 `(Option :none)` 或 `(Option :some value)`，带 rest 参数的函数也不会自动补值。`?` 参数只用于兼容已有的非类型化 API，其缺省值是 `nil`；默认严格诊断会以 `E_LEGACY_SYNTAX` 拒绝它。`%{}?` 及其底层写法 `&%{}?` 已退役，会触发 `E_NIL_LITERAL_FORBIDDEN`；修改旧接口时应迁移到 `Option` 和直接构造器 `Struct :field value`。自 `0.64.0` 起，用户命名空间中禁止 `Nil` / `:nil` 类型注解（`E_NIL_LITERAL_FORBIDDEN`）、普通表达式中的裸 `nil` 字面量（`E_NIL_LITERAL_FORBIDDEN`，仅在 `:features :js-ffi`、`(:open :host)`、`(:open :reflect)` 与 `quote nil` 中保留）及普通代码中的 `nil->option`（`E_LEGACY_NIL_USAGE`，仅在 `:js-ffi` / `(:open :host|:decode|:reflect)` 中保留）。缺失值统一使用 `Option<T>`（`Some` / `None`），失败使用 `Result<T, E>`，无有效返回值使用 `Unit`（`&unit`），JS 可空边界使用 `JsNullish<T>` 与 `js-nullish->option`。`Nil` 与 `Unit` 是不同类型：声明返回 `Unit` 的函数应返回 `&unit` 或以 Unit effect 结束；默认严格诊断以 `E_NIL_LITERAL_FORBIDDEN` 拒绝返回位置的 `nil` / `;nil`。

函数作为回调时，也必须接受回调契约承诺的全部参数数量和类型。内置函数的可选参数沿用其运行时范围，例如 `trim` 可接受一或两个 String，所以可以直接用于 `map strings trim`；这不会把第二个 String 改成可空类型。`format-cirru-edn` 的可选 Bool 同理。需要精确范围时查询 `calcit query def calcit.core/trim` 的 Runtime Proc arity；不能仅由参数类型列表推断哪些内置参数可省略。

Option/Result 的级联优先使用接收者方法，不要在每一层都 `unwrap`：

```cirru.no-check
profile .and-then
  fn (profile)
    (get profile :account) .and-then
      fn (account) $ get account :name

parsed .and-then
  fn (value) $ validate value
```

连续的 Option 或 Result 步骤嵌套使用接收者 `.and-then`，Result 的错误类型转换
保持可见：

```cirru.no-check
let
    source $ fs:path |data.cirru
    content-result source.read-text
  content-result.and-then $ fn (content)
    (parse-data content) .and-then $ fn (data)
      save-data data
```

`fs:path` 把 UTF-8 字符串显式构造成 `FsPath`，不执行规范化或文件系统访问。
`FsPath` 上的 `.exists?` 返回 `Bool`，`.read-text`、`.read-bytes`、`.read-dir`、`.walk-dir`、`.write-text!`、`.write-bytes!`、`.create-dir-all!`、`.remove-file!` 与 `.rename!` 返回
`Result<...,String>`；旧 `.write-text` 已在 0.29.0 删除（`E_REMOVED_SYNTAX`）。String 不提供文件效果方法。旧 `try-read-file` / `try-write-file`
已退役，应改用 `fs:path` 后调用对应方法；`try-read-dir` 和底层 raising procedures
暂留为兼容入口。
FfiTask 取消使用 `.cancel!` / `.cancel-with!`；旧 `.cancel` / `.cancel-with` 已在 0.31.0 删除。
这些文件效果支持 native 与生成的 JavaScript。WASI 0.3.1 command 支持基于 preopen 的
`.exists?`、`.read-text`、`.write-text!`、`.read-bytes`、`.write-bytes!`、`.create-dir-all!`、`.remove-file!`、`.rename!` 与 `.read-dir`；core WASM 明确拒绝宿主文件效果。

`wait-ms` 是同步等待接口，接收 `0..4294967295` 的整数毫秒并返回
`Result<Unit,String>`。零值不触发 host；小数、负数、溢出或缺少阻塞能力都进入错误
分支。不要把它改写为 `timeout-call`：后者是独立的 JavaScript callback API。

Result 错误类型需要转换时显式使用 `.map-err`。

需要尝试备用来源时使用 `.or-else`；它只在 `none`/`err` 分支调用 fallback。`.unwrap` 只适合已经由原生 `match`、`.some?` 或明确不变量证明为 `some` 的位置；默认值用 `.unwrap-or`，继续转换用 `.map` / `.and-then`。接收者已静态推断为 `Option`/`Result` 时，避免使用 `option:*` / `result:*` 的函数形式，以便接收者类型和类型流保持可见；未类型化 legacy 数据或 core 边界才保留直接 helper。

旧 `option:*` / `result:*` helper 应直接改写为接收者方法（`.some?` / `.none?` / `.unwrap` / `.unwrap-or` / `.map` / `.and-then` / `.or-else` / `.fold` 与 `.ok?` / `.err?` / `.unwrap-or`；旧 `core-option-method-v1` 与 `core-result-method-v1` 规则已于 0.79.0 退役，仅 0.78.x 及更早 CLI 提供）。改写后运行严格类型检查与项目测试。

核心方法约定（详查 `query type '<Type>'` 与 `query def '<ns/def>' --only examples`；历史改名桥接见 [升级手册](run/upgrade.md) 与 [历史迁移记录](run/upgrade-history.md)）：

- **缺值与错误恢复**：非 nil 判断用 `non-nil?`，Option/Result 优先接收者方法（`.some?`/`.none?`、`.ok?`/`.err?`、`.map`/`.and-then`/`.map-err`/`.or-else`/`.unwrap-or`；`.unwrap` 仅用于已证明非空/成功位置）；`JsNullish<T>` 使用 `js-present?`/`js-nullish?`。
- **文件、任务与时钟**：`fs:path` 构造 `FsPath`，用 `.exists?` 返回 `Bool`，用 `.read-text` / `.read-bytes` / `.read-dir` / `.walk-dir` / `.write-text!` / `.write-bytes!` / `.create-dir-all!` / `.remove-file!` / `.rename!` 返回 `Result<..., String>`（native/JS 与 WASI 0.3.1 command preopen 均支持，core WASM 拒绝）；`FfiTask` 取消用 `.cancel!` / `.cancel-with!`；`wait-ms` 接收 `0..4294967295` 整数毫秒并返回 `Result<Unit, String>`；经过时间用 `monotonic-time-ms`，epoch 时间用 `unix-time-ms`。
- **数值与名义转换**：整数判断用 `integer?`；String 到 Tag/Symbol 使用 `to-tag` / `to-symbol`（`to-symbol` 已支持 Native/JS/WASM，`to-tag` 需要运行时 tag intern，不支持 WASM）；显示统一按需选 `to-string` / `str` / `.show` / `.debug`。
- **集合与成员操作**：List 追加用 `.append`、拼接用 `.concat`、累加用 `.fold`、分隔用 `.intersperse`；Map 更新用 `.assoc`/`.dissoc`、去重值用 `.distinct-values`；Set 更新用 `.include`/`.exclude`；成员查询按接收者区分 List/String/Enum `.contains-index?`、Map `.contains-key?`/`.contains-value?`、List/Set/String `.includes?`、Struct `.contains-field? :field`。
- **封闭解析、Struct 边界与 0.62–0.70 规范**：未知结构文本统一用 `json:parse`（`Result JsonValue String`）或 `edn:parse`（`Result EdnValue String`）；已知形状的一步式强类型编解码统一用 `try-parse-cirru-edn-as` / `try-decode-map-as` 与 `0.69.9` 新增的 `try-parse-json-as` / `format-json-as`（三端共享编译期 `DataShapeGraph` 校验；`defstruct` 中声明的静态字面量字段默认值在解码缺失字段时自动回填，但显式类型不匹配或 `nil`/`null` 仍严格拒绝，详见[受检数据编解码](data/edn.md)）。旧开放入口 `json-parse`、`try-parse-json`/`.parse-json`、`parse-cirru-edn`、`try-parse-cirru-edn`/`.parse-cirru-edn`、`type-of`、`struct?`、`turn-tag` 已于 `0.62.0` 移除；开放 Struct 转 Map 用 `try-struct->map`，受检动态 Struct 字段更新用 `try-struct-assoc`，异构单态容器用 `any:box` / `any:downcast`；`defstruct`/`defenum`/`defunion` 仅允许在命名空间顶层声明（`0.63.0` 禁止局部声明并移除 `AnyEnum`/裸 `Enum`），`:schema` 与 `the`（及底层 `fn-type`）均支持直接展开 `deftype` 函数类型别名；Typed Core JS 中 `:refer` 精确匹配 JS 导出名（不自动改写连字符），裸 JS 默认/具名导出函数通过 `js-cast` / `try-js-cast` 赋予闭合 `Fn` 签名，宿主异常在 `:js-ffi` 中用 `try-js` 捕获为 `Result`。自 `0.64.0` 起：用户代码禁止 `Nil`/`:nil` 类型注解（`E_NIL_LITERAL_FORBIDDEN`）、普通表达式裸 `nil`（`E_NIL_LITERAL_FORBIDDEN`）、普通 `nil->option`（`E_LEGACY_NIL_USAGE`）以及裸 `::` / `%{}` / `?{}`（`E_LEGACY_SYNTAX`，Struct 统一使用直接构造器）；`foldr-shortcut` 回调收敛为 `ControlFlow<U>`。自 `0.65.0` 起：`assoc-in`/`update-in`/`get-in`/`dissoc-in`/`contains-in?`/`pairs-map`/`apply` 已物理移除（`E_REMOVED_CORE_FUNCTION`），用户侧变长参数 `& args`（`E_REMOVED_SYNTAX`，改用 `List<T>` 或尾部 `Option<T>`）及用户侧 `try`（`E_REMOVED_SYNTAX`，改用 `Result<T, E>` + `let?` / `try-js` / `:expect-trap`）均已退役。自 `0.68.0` 起：遗留 `calcit.core/Data`、运行时 `(eval expr)` 及开放解析原语 `&try-parse-cirru-edn` / `&try-parse-json` 均已物理移除（分别报 `E_REMOVED_CORE_FUNCTION` / `E_REMOVED_SYNTAX`），`BufList` 升级为泛型参数化的 `BufList T`（`&buf-list:to-list` 返回 `List T`）。新代码顶层函数统一通过 `:schema`（`calcit edit schema`）声明签名，高阶回调依赖双向类型推断省略标注，独立闭包与异步函数优先使用 `(the (Fn ...) $ fn (x) ...)` / `(the Async $ fn () ...)`（底层 `fn-type` 仍兼容；旧名 `hint-fn` 于 `0.69.0` 物理退役并报 `E_REMOVED_SYNTAX`）。

以下正反例可以直接由 `docs check-md` 执行：

```cirru
let
    xs $ [] 10 20
  assert= 2 $ count |A😀
  assert= 5 $ &str:utf8-byte-count |A😀
  assert= (Some 20) $ xs.get 1
  assert= None $ xs.get 2
  assert= true $ xs.contains-index? 1
  assert= false $ xs.contains-index? 20
  assert= true $ xs.includes? 20
  assert= (Result :ok 1.5) $ parse-float |1.5
  assert= true $ (parse-float |bad).err?
```

`get-in` / `assoc-in` / `update-in` / `dissoc-in` 已于 `0.65.0` 物理移除（继续调用报 `E_REMOVED_CORE_FUNCTION`）：固定字段数据使用名义 `defstruct` + `(:field value)` / `.with`，嵌套 `Map` 使用显式 `.get` / `match` 链与 `.assoc` / `.dissoc`；迁移细则见[升级手册](run/upgrade.md)。

已知具名 Struct 的字段读取一律写成 `(:field value)`（接收者优先的 invoke 简写为 `value.:field`），不要在应用代码中生成 `&struct:get`。Map 或动态接收者上的 `.:field` 简写已在 `0.63.0` 移除（`E_REMOVED_SYNTAX`），对 `Map` 统一使用 `(.get m :field)` 并处理 `Option<V>`。检查器会验证字段、返回声明类型，并把读取自动降为 `&struct:nth value <index>`；兼容模式直接写低层 primitive 会触发 `E_STRUCT_CONTRACT`，strict mode 会报告 `E_STRUCT_CONTRACT`。如果 receiver 已被显式声明为 `Dynamic`，而业务语义确实是按运行时 tag 做允许缺失的查询，则使用普通 `get` 并处理返回的 `Option<Dynamic>`；这不会替代静态 Struct 的必填字段访问。如果 `(:field value)` 报 `E_STRUCT_CONTRACT`，应补全 schema、先 narrow/unwrap，不能改写成 `&struct:get` 绕过分析。若诊断中的接收者只剩未限定的 `'Router` 一类 nominal TypeRef，应恢复或显式写成 `'app.schema/Router`，并检查声明所在依赖是否正确加载；嵌套字段声明中的同 namespace 短类型会由检查器自动保留声明 namespace。只有可复用 `defimpl` 尚未绑定具体 Struct 的实现体以及 core/runtime 底层代码，才把 `&struct:get` 作为明确的动态边界。`E_STRUCT_CONTRACT` 仅针对项目源码检查，不会要求调用方修改已安装依赖中的旧实现。

### 5.4 CLI 的 `quote` 是代码/数据边界

所有接收 AST 的 Cirru 文本输入都必须让 `quote` **恰好包住一个节点**；提交 mutation 时 CLI 会剥离这个 transport wrapper。JSON 数组 AST 是兼容输入，不需要 `quote`，但不要手写大型 JSON AST。

```text
symbol leaf:    quote new-name
string leaf:    quote |hello
spaced string:  quote "|hello world"
tag / number:   quote :ready    /    quote 1
expression:     quote $ println |hello
empty list/map: quote $ []      /    quote $ {}
```

不要写 `quote println |hello`：它给 `quote` 两个 payload。表达式应写成 `quote $ println |hello` 或 `quote (println |hello)`。

| 输入方式              | 适用场景                             |
| --------------------- | ------------------------------------ |
| `--input-format cirru --code 'quote ...'` | 简短单行 Cirru 输入 |
| `--file <file>`       | 需要复用、审阅或 transaction 的输入；临时文件放 `.calcit/snippets/` |
| 省略两者，从 stdin 读 | 一次性多行内容，避免 Shell 转义      |

三种方式都按实际内容显式选择 `--input-format cirru` 或 `--input-format json-ast`；不要依赖仅供旧脚本兼容的 `auto`。

修改命令没有 `--stdin` 参数。多行内容直接省略 `--file/--code`：

```bash
calcit tree replace 'app.main/main!' --path '@3.1' --input-format cirru <<'END'
quote $ if ready?
  render-ready
  render-loading
END
```

不要把仓库相关的 snippet 放进全局 `/tmp`；它脱离项目生命周期，也容易被 Agent 在后续命令中误用。需要落盘时先 `mkdir -p .calcit/snippets`，并确认 `.calcit/` 已加入项目 `.gitignore`。CLI 收到 `/tmp/...` 或 `/private/tmp/...` 的 Snapshot/`--file` 路径时会在 stderr 给出这一迁移提示，不污染 JSON stdout。

### 5.5 写入前先解析，写入后再做语义检查

```bash
calcit cirru parse -e --validate 'a $ b c'
calcit cirru parse --validate 'fn (x)
  , x'
calcit docs read cirru-syntax.md
```

`-e` 适合单行 expression 文本；多行 block 即使只表示一个 AST expression，也省略 `-e`。检查 JSON 形状是否符合预期后，再用 `calcit eval`、`calcit --check-only` 或项目测试验证 Calcit 语义。Shell 中 `$`、反引号、`|`、`>` 有特殊含义；短输入用单引号，多行 mutation 用 heredoc。

## 6. 验证与失败恢复

按从便宜到昂贵的顺序形成闭环：

1. 结构：`cursor show` 或 `tree show`，确认实际 subtree。
2. 语义：`query type-at ... --format edn`（`query def` / `query context` 会通过 `:layer` 区分 `static-core`、`js-ffi-boundary`、`wasi-host-boundary`、`compile-time-macro` 与 `native-ffi-boundary`），运行 `analyze weak-types --only coverage --summary-only`；共享可移植领域/契约命名空间可直接运行 `--check-only --ns <shared> --static-core --format edn` 验证跨 Browser JS 与 WASI 的纯静态核心约束；类库发布还要针对每个 entry target 运行 `--check-only --ns <shared> --ns <target-specific> --format edn`，以 `checked-definition-ids` 与 `complete: true` 证明未引用的公开函数、data/trait definitions 也已预处理。不要注入临时引用函数或维护手写 export 清单。发布审计加 `--deps`，以 Snapshot loader 成功解析作为 strict macro schema 的门槛。已结构化 `CodeEntry` 中的旧 runtime `Fn` / `Dynamic` macro schema 必须用最终兼容版本 0.13.51 迁移为显式 Macro contract。更早的 direct-quote macro 则使用当前 `edit format`，它只按参数形状生成 `Syntax` / `Expr<Dynamic>` / 空 capabilities 的保守 contract；必须人工审阅和收窄，不能把该桥接结果当成推断出的业务语义。看到 `W_TYPE_COVERAGE_GAPS` 后可执行 `analyze weak-types --only schema-dynamic,unresolved-type-slot,code-dynamic --intent unresolved`，按 path/detail 定位迁移项。类型正确性只由默认严格预处理的 warning/error 决定。`analyze quality` 已在 0.41.0 删除；仍有 baseline 的存量项目删除它，改用 `--check-only` 加 `analyze weak-types` 视图。
3. definition：`analyze check-examples --ns <ns> --def <def>`；存在 definition-attached tests 时运行 `calcit test <ns>/<def>`。
4. 项目：先用 `calcit --check-only --all-defs --include-tests` 把挂载在定义上的 `:tests` 一并纳入静态类型与契约检查，再运行 `calcit test` 及仓库规定的 entry 和测试；默认 `calcit test` 使用 `--backend native` 且只发现当前输入 snapshot 定义的命名空间，不触发 `calcit-core.cirru` 或外部模块中的测试。多入口项目需要按特定 named entry 的 `init-fn`/`reload-fn` 出发、经 `:require` 可达且属于当前输入 snapshot 的命名空间与 `:target` 运行测试（`:modules` 只负责加载该入口所需依赖，不会选中依赖模块自身的测试）时，显式传入 `calcit test --entry <entry>`（或顶层 `--entry <entry> test`）。需要跨后端回放 `:tests` 时直接使用 `calcit test --backend native|js|wasm|all`（复用 `--ns`/`--def`/`--tag`/`--require-match`/`--summary-only` 与 `--format human|edn|json`，按后端显式归类 `skipped`）。变更范围明确时可先用 `calcit test --affected <ns>/<def>` 做静态依赖筛选，但提交前仍按仓库要求执行全量门禁。CI/Agent 按 tag 或 affected 筛选时加 `--require-match`，避免空选择误报成功；大套件可加 `--summary-only --format edn`（或 `--format json`）保持 stdout 紧凑可解析。需要审计 Typed Core IR 静态核心/Typed Core JS 就绪度与 Perceus RC 复用统计时，大项目可先运行 `calcit analyze typed-ir --summary-only --format edn`（可组合 `--ns`、`--strict` 与 `--format human|edn|json`）获取总定义数、就绪计数与阻断分类摘要，再去掉 `--summary-only` 定位逐定义明细。需要验证 Native Typed Core IR 对齐时可运行 `calcit --strict-typed-ir`（或 `CALCIT_NATIVE_TYPED_IR=1`）；WASM/WASI 目标统一使用唯一的 Perceus RC 后端（`calcit wasm` / `calcit wasi`，无 `--legacy-wasm`）。只有项目目标是 JavaScript 时才运行对应的 `calcit js` codegen。

JavaScript 生成使用已有的 `--emit-path`，允许目标目录的父层尚不存在；命令会递归创建目录。任何输出目录、诊断 sidecar 或模块写入失败都会返回非零，不再把未写入的文件报告为 `emitted`。Agent 应同时检查进程状态与预期产物；失败后可能仍留有本轮已写入的部分文件，不能把目录存在或旧产物当作本次成功的证据。

`type-at` 的 unresolved/dynamic warning 只表示静态证据不足；`check-examples` 输出 `No functions with examples` 且退出 0 只表示没有 example 覆盖。二者都不是完成证明，仍要继续项目级 check、测试和目标 codegen。

`calcit query def <ns>/<def> --only tests` 查询 definition-attached tests；`calcit edit add-test <ns>/<def> <name> --input-format cirru --code 'quote $ ...'` 添加稳定命名的测试，`calcit edit meta <ns>/<def> --rm-test <name>` 按名称删除。`calcit test --affected <ns>/<def>` 使用编译后的传递依赖图选择测试；静态分析失败的测试会保守地被选中并报告为失败，不会静默漏测。

测试函数的返回值不参与通过判定；仅返回 `false`、`nil` 或 `Unit` 不会使测试失败。
条件检查使用 `assert= true ...` 或已导入的 `calcit.test/is`；`match` / `if` 的意外结果分支应断言失败或抛错，不能只返回 false。需要跨 Native / JS / WASM 统一验证预期运行时 trap 时，在 definition `:tests` 中使用 `:expect-trap` 断言。
具体用法见 `calcit docs read features/testing.md 通过条件与显式断言`；native 与 JS 回放都保留同一份显式断言，不另造一套预期。

不要用多个 `'Dynamic` 假装多态：参数与返回共享类型时声明 `:generics`/TypeVar，只依赖能力时增加 trait `:where`，同质 collection/ref 保留 type arg，有限异构值使用 enum。类型写法统一用 quoted symbols，例如 `'String`、`'Number`、`'List` 和 `'Dynamic`；`:dynamic` 等旧 tag 写法会在 `calcit edit format` 后规范化，而遗留 `:any` 类型别名已物理移除（类型位置使用 `:any` 会报 `E_LEGACY_SYNTAX`）。只有明确的 FFI、global state 或 macro 边界保留 dynamic，并尽快在进入 typed code 时 validate/convert。

普通执行和编译不扫描或打印 Dynamic 使用率。类型安全以预处理阶段的 warning/error 为准；迁移存量项目时，再显式运行 `calcit analyze weak-types --only schema-dynamic,code-dynamic --intent unresolved` 定位需要收窄的位置。机器读取可加 `--summary-only --format json`，只使用 kind/intent 汇总和具体 definition/path；命中数量不是编译门禁，也不应推动新增比例阈值或更多分类规则。

迁移 JavaScript 边界时按需运行
`calcit calcit.cirru analyze weak-types --ffi-evidence --format edn`。只把其中的 operation host 分类、Snapshot path、
静态 caller 与 nullable/unsafe 路径当作证据；exact-schema helper、trait 和 adapter 都是 `review-required` 候选。
优先审阅已安装依赖提供的 exact-schema helper，但不要据此推断运行时 trust、自动收窄 Dynamic、决定 Option/Result
或生成业务默认值。`fix --workflow strict` 已复用同一份证据，不要再调用另一套 FFI inventory 工具。

定位模块内 JS FFI 时复用 `query`，不要猜片段路径或增加专用命令：先用
`calcit calcit.cirru query context <namespace/definition> --format edn` 读取 Fn schema、`:js-ffi`、target、
所属模块和 `inline`/`file` 来源；再用 `calcit calcit.cirru query def <namespace/definition>` 查看定义。
`inline` 来源会显示独立的 JavaScript 代码块；`file` 来源只显示元数据与相对源文件路径。
查询不执行 JS，schema 也不是对 JS 实现的类型证明。文件实现应编辑所属模块根目录下的
相对 `.js`/`.mjs` 文件，并显式重新构建；不要改生成的 `.mjs` 或依赖 snippet 相对 import。
完整声明、`:modules`、发布和排错流程见 `calcit docs read js-interop.md --full`。自 `0.64.0` 起该命令离线直读编译进当前 CLI 二进制的同版本内嵌文档（无需同步外部文档 checkout）；如本机 CLI 版本落后，应升级 CLI 而非把旧版输出当作当前功能证据。

自 `0.74.0` 起，编写 WebGPU / DOM / Node 等 `:features :js-ffi` 边界层时，优先使用不破坏 Typed Core 的四项类型化 JS FFI 机制，避免手写散装 `js-object` 与冗余 `js-cast`：
- **`defexternal`**：声明宿主对象能力（方法 `.foo` 与属性 `:prop Type`，支持跨模块按声明命名空间自动限定返回类型），已映射属性读取使用 `(.-prop host)`（或返回 `JsNullish<T>` 的 `(host :prop)`；注意原生可选链 `(.?-prop host)` 仅读取字面量 JS 属性名，不应用 `:names` 映射）。
- **`defexternal-union`**：声明仅用于输入/零拷贝透传的 JS 宿主对象联合（如 `defexternal-union BufferSource (:target :browser) ArrayBufferHost Float32ArrayHost Uint32ArrayHost`），不可用 `match` 解构，自动归类为 `js-ffi-boundary`。
- **`to-js-dict` + `JsDictScalar`**：在 `:features :js-ffi` 内把闭合名义 `defstruct` 编译期单态编码为原生 JS plain object（`kebab-case -> camelCase` 键名，`Option` 字段在 `:none` 时自动省略，`List<U>` 转原生 JS `Array`，`defexternal` / `defexternal-union` / `JsObject` / `JsCallable` 及闭合“宿主 + JS 标量” `defunion` 零拷贝透传，线格式名义枚举/bitflags 实现 `calcit.core/JsDictScalar` 的 `.to-js-scalar`）。
- **`JsPromise<T>` + `calcit.js/js-await`**：异步宿主方法声明返回 `(JsPromise T)`（如 `(JsPromise (JsNullish GpuAdapter))`），配合 `calcit.js/js-await` 直接保留解包后的静态类型 `T`，无需二次 `js-cast`。

需要集中审阅可收窄的 schema 与数据形状时，使用
`calcit calcit.cirru analyze weak-types --schema-evidence --format edn`。它复用 `synthesize-schema-v1` 的编译器与
resolver call-site 证据，并补充重复 Map shape、`match` tag dispatch 的只读候选。只按 `exact`、`usage-derived`、
`boundary-unknown`、`conflict` 和 evidence path 安排审阅；不要把建议名称当成业务模型，也不要自动生成 Struct/Enum、
Option/Result、默认值或 FFI trust。`--summary-only` 仅用于看候选数量，真正修改前必须读取完整候选并显式选择 fix。

小步连续检查可在 `--check-only` 与 `analyze weak-types`（含 `--only coverage`、`--only dynamic-method`）加上 `--incremental`，复用 `.calcit/` 中未变化的入口闭环缓存；缓存仅保留诊断/成功标记，不能替代最终无缓存全量门禁，内部缓存字段与失效条件见 [静态分析指南](features/static-analysis.md)。

自 `0.70.0` 起，CLI 默认在 `<project>/.calcit/cache/` 自动维护跨调用的外部依赖模块磁盘缓存（`mod-snap-*.rmp` 缓存已解析校验的外部模块快照，`dep-prep-*.rmp` 缓存未变化外部依赖的无告警预处理结果），并在编译器版本/core 修订、外部依赖内容哈希或编译/策略参数变化时自动失效。可通过 `CALCIT_CACHE_DIR` 指定缓存目录，或设置 `CALCIT_NO_DISK_CACHE=1` 关闭磁盘缓存强制冷启动；详见 [跨 CLI 磁盘预处理缓存](run/cli-options.md#跨-cli-磁盘预处理缓存)。

- **参数与绑定解构（`defn` / `fn` / `let`）**：`let`、`fn` 与 `defn` 统一支持列表解构 `([] a b & rest)` 与结构体/Map 字段解构 `({} x y)`（展开为新鲜参数/临时绑定 + 入口 `let` 解构，保留位置 `:schema` 校验且无额外运行时开销）。
- **Typed IR 与 JS 产物审查**：排查优化流水线或检查 Typed Core JS 降级输出时，使用 `calcit analyze typed-ir --def <ns/def>` 查看规范化 Typed IR，或加 `--emit-js` 直接输出对应定义的 JS 降级代码（不落盘整项目构建）。

自 `0.64.0` 起，用户命名空间禁止直接写裸 `:: :tag ...`、`%{}`（含具名与动态形式）与 `?{}`（报 `E_LEGACY_SYNTAX`）；`%::` 已于 `0.48.0` 移除（`E_REMOVED_CORE_FUNCTION`）。具名 Struct 构造统一使用直接构造器 `Struct :field value`，具名 Enum 构造统一使用顶层 `defenum` 直接构造器 `Enum :tag ...`（如 `Some x`、`Result :ok v`、`ControlFlow :break acc`），类型分析会检查变体和 payload 并在预处理阶段降为命名构造。

| 现象                   | 恢复动作                                                                 |
| ---------------------- | ------------------------------------------------------------------------ |
| `Invalid path`         | 重新 `query search`，或用 `--set-cursor`；不要继续复用旧坐标             |
| cursor stale/ambiguous | `calcit cursor show` 检查；无法唯一恢复时重新 search + set                   |
| 输入解析失败           | `calcit cirru parse -e` 预检；复杂输入改用 heredoc/文件                      |
| parse/preprocess/query/edit 失败 | 先以当前命令 stderr 为准；这些失败不保证刷新错误 sidecar                 |
| runtime/watcher stack  | `calcit query error` 读取最近持久化栈；若提示 stale，不要追查其中的旧错误      |
| 多步修改范围不确定     | transaction `--dry-run --format edn`，再带 `--expect-revision` 提交      |

优先用 `--set-cursor` 避免手工转换语义路径与 tree path。

需要创建或运行单文件可执行 Snapshot 脚本时，使用 `calcit init --script <file.cirru>`（生成带 `#!/usr/bin/env -S calcit --script` 与 `+x` 权限的紧凑 Snapshot），运行时可用 `--script` 或 `-q ... -- <args...>` 抑制运行时横幅并把参数原样透传给 `get-args`；所有 `edit`/`tree`/`fix` 写回均保留首行 `#!` 与可执行权限位。

## 7. 不知道时，通过 CLI 渐进查询

不要在本页复制完整能力地图，也不要凭记忆猜低频参数。先看 live help，再从 scope → 文件 → section 逐层读取：

```bash
calcit --help
calcit tree --help
calcit tree replace --help

calcit docs search 'cursor'
calcit docs sections edit-tree.md
calcit docs read edit-tree.md 'Persistent Tree Cursor'
calcit docs read agent-advanced.md --start 1 --lines 80
```

常见主题路由：

| 主题                         | 查询入口                                                        |
| ---------------------------- | --------------------------------------------------------------- |
| Cirru 语法、AST 与常见误写   | `calcit docs read cirru-syntax.md`；`calcit docs read cirru-syntax.md 'Common Mistakes'` |
| Cirru EDN 数据层             | `calcit cirru parse-edn --help`；`calcit docs read edn.md --full`       |
| 历史影响与迁移说明          | `calcit docs read from-clojure.md --full`                              |
| tree/cursor/transaction      | `calcit docs read edit-tree.md --full`                              |
| query/context/type-at        | `calcit docs read query.md --full`                                  |
| 复杂重构与历史陷阱           | `calcit docs read agent-advanced.md --full`                         |
| Snapshot、deps 与项目结构    | `calcit docs read project-structure.md --full`                      |
| 类型覆盖与 dynamic 审计      | `calcit docs read static-analysis.md --full`；`calcit analyze --help`   |
| 类库发布前验收与质量门禁     | `calcit docs read library-quality.md --full`                       |
| run/watch/JS codegen         | `calcit docs read cli-options.md 'Common Usage Patterns'`           |
| 错误排查                     | `calcit docs read debugging.md --full`；`calcit query error`            |
| 文档索引与 frontmatter         | `calcit docs read docs-indexing.md --full`；`calcit docs search --help` |
| typed FFI inventory          | `calcit ffi export --format json`；`calcit docs read ffi-interface-ir.md --full` |
| 模块内 JS FFI 声明与排错       | `calcit docs read js-interop.md --full`；`calcit query context <ns/def> --format edn`；`calcit query def <ns/def>` |
| WASM Component contract      | `calcit ffi export --boundary component`；`calcit docs read wasm-component-boundary.md --full` |
| 安装模块的 API/示例          | `calcit docs scopes` → `calcit docs search <kw> --module <module>`      |
| 远端类库索引与 README        | `calcit docs remote-libs search <kw>`；`calcit docs remote-libs readme <package>` |

定义级资料优先从源码元数据查询：`calcit query schema '<ns/def>'`、`calcit query def '<ns/def>' --only examples`、`calcit query usages '<ns/def>'`。远端类库统一从 `calcit docs remote-libs` 进入；program diff、call graph（含 `--effects`）等低频能力直接从对应 `--help` 开始。

## 8. 完成检查

- target 来自查询结果，不是猜测。
- 修改前看过目标 subtree，修改后重新 show/search。
- 没有把 `CURSOR`、`FOLDED:*`、chunk 或 path annotation 写回源码。
- 小改动没有整段 overwrite；多步原子修改使用 revision precondition。
- 运行了与改动范围和项目 target 匹配的验证。
- 没有修改依赖缓存、生成目录或无关文件。

## 9. 在业务项目中配置 PreToolUse Hook 拦截 `calcit.cirru` 文本编辑

仅靠 `AGENTS.md` 属于软约束，长上下文对话中 Agent 仍可能下意识调用文本编辑工具直接改 `calcit.cirru`，导致行号漂移与 Prompt Cache 命中率下降。业务项目可以在仓库内配置工具执行前拦截 Hook（PreToolUse），在写入落盘前直接弹回并引导切回 `calcit` CLI。

- 不要在 `.gitattributes` 中把 `calcit.cirru` 标记为 `linguist-generated=true`：`calcit.cirru` 是 PR code review 需要直接审阅的源码，只应拦截 Agent 的文本写入，不应在 GitHub diff 中折叠它。
- 不需要额外部署 MCP Server：拦截后直接复用通用的 `calcit` CLI 即可。

### Claude Code 示例（`.claude/settings.json`）

在项目根目录放置 `.claude/hooks/block-calcit-snapshot-edit.sh`（赋予 `+x` 权限）：

```sh
#!/usr/bin/env sh
set -eu
payload="$(cat)"
case "$payload" in
  *'calcit.cirru'*)
    cat <<'EOF'
{"hookSpecificOutput":{"hookEventName":"PreToolUse","permissionDecision":"deny","permissionDecisionReason":"Blocked: calcit.cirru formatting and line numbers are managed by the calcit CLI and are unstable for text edits. Run `calcit docs agents --contract`, inspect with `calcit query` / `calcit tree`, and modify with `calcit edit` / `calcit tree`."}}
EOF
    exit 0
    ;;
esac
```

并在 `.claude/settings.json` 注册 `PreToolUse`：

```json
{
  "hooks": {
    "PreToolUse": [
      {
        "matcher": "Edit|Write|MultiEdit",
        "hooks": [
          {
            "type": "command",
            "command": "$CLAUDE_PROJECT_DIR/.claude/hooks/block-calcit-snapshot-edit.sh"
          }
        ]
      }
    ]
  }
}
```

其他支持编辑前 Hook 的 Coding Agent（如 Cursor、Antigravity 等）可复用同一脚本逻辑：对目标路径匹配 `**/calcit.cirru` 的文本写入返回拒绝，并提示改用 `calcit docs agents --contract` 与 `calcit edit` / `calcit tree`。
