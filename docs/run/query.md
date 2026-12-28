---
title: "Querying Definitions"
summary: "使用 calcit query context/defs/def/type/refs/search/find/usages 聚合 Snapshot 元数据与静态语义"
scope: "core"
kind: "reference"
category: "run"
aliases:
  - "query error"
  - "query defs"
  - "query ns"
  - "query def"
  - "query type"
  - "query type-at"
  - "query context"
  - "query refs"
  - "usages"
  - "find symbol"
  - "search-expr"
  - "search expr"
entry_for:
  - "calcit query error"
  - "calcit query ns"
  - "calcit query defs"
  - "calcit query def"
  - "calcit query type"
  - "calcit query type-at"
  - "calcit query context"
  - "calcit query find"
  - "calcit query usages"
  - "calcit query refs"
  - "calcit query search-expr"
id: core/run/query
parent: core/run
related:
  - core/run/edit-tree
  - core/features/list
requires:
  - core/agent
leads_to:
  - core/run/edit-tree
---

# Querying Definitions

Calcit provides a powerful `query` subcommand to inspect code, find definitions, and analyze usages directly from the command line.

## Core Query Commands

### 查询使用的入口

项目的 `type`、`type-at`、`context` 语义查询使用已有顶层 `--entry`，
先选择该入口的模块、type slots、feature policy 和 target，再进行预处理。
省略参数时使用 default；未知入口明确报错，不回退到 default。

```bash
calcit calcit.cirru --entry server query type-at app.server/read-text --path 3 --format edn
calcit calcit.cirru --entry server query context app.server/read-text --format edn
```

`search` 和 `search-expr` 也继承顶层选择；查询自身显式传入的 `--entry`
优先，例如 `calcit calcit.cirru --entry server query search value --entry browser`。

`def`、`schema`、`peek`、`examples`、`tests`、`defs`、`ns`、`path`、`anchors`、
`find`、`usages` 等元数据查询同样读取所选入口加载的依赖模块，
因此只在 page 入口加载的依赖也能直接查询：

```bash
calcit calcit.cirru --entry page query schema feather.core/comp-icon
calcit calcit.cirru --entry page query def respo-alerts.core/use-confirm --format cirru
```

目标属于项目自身或 core 时仍只读取项目 Snapshot 或内置 core，不装载依赖模块；
未知入口在这些查询中同样报错。
这些查询不执行宿主实现或修改源码。

### 管道输出与退出状态

文档读取和 `query` 输出可以交给 `head` 等工具读取前缀，例如
`calcit docs search Fn | head -n 1`。下游提前关闭 stdout 时，Calcit 将
BrokenPipe 视为读者主动结束，安静退出且状态为 `0`，不输出 panic/backtrace。
这不保证截断后的 JSON 或 Cirru EDN 仍是完整文档；需要解析时应读取完整输出，
或优先使用查询命令已有的范围、预算等参数。

其他 stdout 写入错误仍报告到 stderr 并以状态 `1` 退出，不作为成功处理。
该约定用于 CLI 文档/查询展示及其共享渲染函数，不修改 Calcit 程序运行时的
`println`、FFI、watch 或其他执行模式的错误语义。

### 读取最近错误 (`error`)

```bash
calcit query error
calcit path/to/calcit.cirru query error
```

读取所选 Snapshot 同目录下的 `.calcit/error.cirru`；该路径不存在时，兼容读取旧的
`.calcit-error.cirru`，并在 stderr 说明使用了旧路径。查询不创建目录、不移动或删除文件，
也不要求 Snapshot 已存在。新旧文件并存时始终以新路径为准，包括内容为空的情况；
新文件无法读取或 `.calcit` 是断开的软链接时直接报错，不用旧诊断掩盖错误。
有效目录软链接仍遵循相同的优先与回退规则。过期提示使用实际读取文件的路径与修改时间。

### List Namespaces (`ns`)

```bash
# List all loaded namespaces
calcit query ns

# Show definitions in a specific namespace
calcit query ns calcit.core

# The namespace's FileEntry data as stored in the Snapshot (the input of `edit ns`)
calcit query ns app.demo --format cirru
```

`query ns [<ns>]` 同样接受 `--format edn|json`，返回命名空间列表或该命名空间的 ns 声明与定义数量。

`<package>.$meta` 是加载时按 Snapshot 路径生成的命名空间，提供 `calcit-filename` 与 `calcit-dirname`，不保存在
Snapshot 的 `:files` 中，同一 Snapshot 复制到不同目录时内容不同。列表的结构化输出用 `generated` 列出这类命名空间
（`namespaces` 仍包含它们），单个命名空间的结构化输出带 `generated` 布尔字段，human 输出标注
`(generated, not in Snapshot)`。编辑器筛选可编辑命名空间时读取这个字段，不按名字猜测。`query schema` 与 `tree show` 也接受 `--format human|edn|json`。

`query ns <ns> --format cirru` 输出该命名空间在 Snapshot `:files` 中保存的 `%{} 'FileEntry` 数据，使用与 Snapshot
文件相同的序列化和格式（生成的命名空间没有可写回的源码，会直接报错）：

```cirru.no-check
%{} 'FileEntry
  :defs $ {}
    'greet $ %{} 'CodeEntry (:doc "|Greets a person")
      :code $ quote $ defn greet (name) (str "|Hi " name)
      :examples $ []
      :schema $ quote $ Fn String (-> String)
  :ns $ %{} 'NsEntry (:doc |)
    :code $ quote $ ns app.demo
      :require $ app.lib :refer $ helper
```

数据包含 `:ns` 与 `:defs` 中每个 `CodeEntry` 的全部字段（`:doc`、`:code`、`:examples`、`:schema`、`:tests` 等），
没有额外语法。Snapshot 已是规范格式时，去掉文件中该片段固定的缩进和 `'<ns> $ ` 键前缀后，输出与之逐字节相同。
`edit ns` 拒绝 FileEntry、NsEntry 与 CodeEntry 中的未知键和重复键，以及 `:defs` 中重复的定义名。修改后用
`calcit edit ns <ns> --file <data>` 写回，流程见 `edit-tree.md` 的“命名空间数据写回”。

### 命名空间签名概览（`defs --signatures`）

```bash
calcit query defs app.main --signatures
```

每行列出定义名、签名与 doc 首行：有 schema 的显示单行 schema，没有 schema 的显示 `(untyped)` 与声明头（如
`(untyped) defn helper $ x`），值本身不进入概览。不带 `--signatures` 时只用 `[schema]` 标记是否声明了 schema。
了解一个模块时先看这个概览，再按需对单个定义使用 `schema`、`examples`、`context`。

自动化遍历定义时使用现有枚举的结构化格式，不解析 human 行的缩进，也不读取 Snapshot 文本：

```bash
calcit query defs app.main --format edn
calcit query defs app.main --tag macro --signatures --format edn
# JSON-only 工具链可显式选择 JSON
calcit query defs app.main --format json
```

输出为单个 `query.defs` 信封，包含 `schema-version`、`revision`、`data`、`diagnostics` 和 `next`。
`data.namespace` 是命名空间，`data.definitions` 按名称排序，每项提供原始 `name`；用
`namespace/name` 继续调用 `query def` 即可读取原代码、tests 与 examples。`count` 是本次返回数量，
`definition-count` 是命名空间未筛选的总数量，与 `query ns <ns>` 一致。空命名空间返回空列表和零数量。
`filters.tag` 记录去掉前导冒号的标签或 nil，`filters.signatures` 记录是否请求签名；
只有传 `--signatures` 时，每项才包含与 human 概览相同的 `signature`，未声明类型时仍标明 `(untyped)`，不把声明头当成已证明类型。
JSON 使用对应的 snake_case 字段；EDN 使用原生 tag 和 kebab-case 字段，两者语义相同。
`revision` 表示当前枚举结果，不是编辑命令的 Snapshot/scoped revision 写入守卫。
命名空间不存在、标签无效或 entry 不存在时，结构化输出仍为单个诊断信封，命令以非零状态退出。

### Read Code (`def`)

```bash
# Show full source code of a definition
calcit query def calcit.core/assoc

# Builtin helpers without snapshot source still return metadata
calcit query def calcit.core/to-js-data
```

For source-backed definitions, `query def` prints the stored Cirru body. For special builtin helpers such as `calcit.core/to-js-data`, it falls back to builtin metadata (doc, schema, examples count) even when no snapshot source exists.

`query type` 给出 `.method` 的来源、证明状态及可用的类型契约，方法后面的 definition path 只是实现入口；`query def/context` 的 `:internal` 标签不能被误读为公开推荐。`proven` 只表示类型契约可用，不表示名称优先级；`open` 或 `ambiguous` 需要先补齐证据或消除实现冲突。查询不再提供方法的 `role`、`preferred-name` 或 `fix-rule`；已删除方法的迁移见[升级指南](upgrade.md#0310-删除已弃用的兼容方法)。区分 nominal 类型名、构造器和内部函数时，参见 [API 命名角色](../features/api-roles.md)。

`query def/context` 对可直接证明为已注册 core Proc 的定义另给 `:runtime-arity`（JSON 为 `runtime_arity`）：`:min` 是最少传参个数，`:max` 是最多个数，`nil` 表示没有有限上限。例如 `read-dir` 为 `{:min 1, :max 2}`，省略第二个参数不意味着可以传 nil，也不意味着它的 Bool 值类型变为 Optional。human 输出显示 `Runtime Proc arity: 1..=2`。此证据复用编译器已有 Proc 元数据，不根据函数名、schema 宽度或 `:internal` 标签猜测；普通函数、未知别名和特殊 builtin 未证明时不提供该字段。字段缺失不是零参数、无上限或可调用的承诺。参数值类型、失败与 backend 支持仍需结合 schema、文档与测试查看，arity 不代替它们。

JavaScript helper `to-calcit-data` 的 `def/schema/context` 查询也展示其已验证的 `:runtime-arity`（1..=2），schema 列出 `Dynamic` 输入和第二个 `Bool` 参数。第二参数省略或为 `false` 时，符合 keyword 拼写的冒号字符串转换为 Tag；传 `true` 时，保留这些 String 值和对象键，递归作用于 JS Array、Set 和普通对象。已有 Calcit 容器保持原值，不重新转换内部内容。不要因省略参数合法而传入 nil，也不要根据旧的漏参查询删掉业务中已有的 `true`。

```bash
calcit query schema calcit.core/to-calcit-data --format edn
calcit query context calcit.core/to-calcit-data --format edn
calcit query def calcit.core/to-calcit-data --only examples
```

例如 JS 目标中的 `to-calcit-data (js-array |:keyword) true` 返回 `List<String>` 内容 `|:keyword`，而省略第二参数或传 `false` 时，内容为 Tag `:keyword`。查询示例同时保留这三种调用；这是既有 JS 行为的合同补全，不是新增转换模式或 native/WASM 支持。

同一类 core Proc 定义另给 `:failure`，说明参数已符合声明类型时调用如何失败：`:class` 为 `|total`（总能返回值）、`|result`（通过 nil、Option 或 Result 返回预期失败）或 `|raises`（抛出可由 `try` 捕获的错误，WASM 中 trap），`:condition` 写明返回失败或抛错的条件。类型不符的参数在所有 Proc 上都是类型错误，不重复列出。human 输出显示为 `Failure: ...` 一行：

```bash
calcit query def 'calcit.core/&list:nth'
# - Failure: `raises` when an index is not a non-negative integer or is out of range
calcit query def 'calcit.core/&map:get' --format edn
# :failure $ {} (:class |result) (:condition "|nil for a missing key")
```

分类与 Proc 实现放在一起，新增 Proc 必须同时给出类别，否则无法编译。需要可恢复的失败时，优先选择 `result` 类入口或对应的 Option/Result 方法；`raises` 类调用只在条件已由前面的代码排除时使用。

默认 Markdown 输出以一个方法列表展示数量、来源、证明状态及可用的参数和返回类型，不按首选、兼容或未归类分组。展示顺序不表示调用优先级，也不改变方法分派或结构化输出。

例如 `query type` 支持直接传入裸 `calcit.core` 名义类型、项目名义类型或参数化类型写法（无需外层 `::` 或 `quote`），列出可用方法及其类型契约：

```bash
calcit query type Option --format edn
calcit query type Result --format edn
calcit query type 'Option Number' --format edn
calcit query type 'List Number' --format edn
```

命名整理的已实现入口与未来目标必须区分：用 `calcit docs read api-roles.md '逐族命名决策'`
查看整组契约，或把章节改成 `谓词与成员查询`、`集合长度、组合与遍历` 缩小输出。
标为“目标”的名字只有在当前版本的查询中实际存在且类型契约可用时才可生成调用；
`open` 表示查询证明不足，不能直接等同于运行失败，也不能绕过严格检查。

结构化方法条目中的 `:call-types`（JSON 为 `call_types`）补充已解析的参数、rest 和返回类型语法节点；参数不含隐式接收者，Fn 回调及泛型变量不会退化成显示字符串。它复用已有 checker 的证明，只在 `proven` 且语法可表达时提供；`open/ambiguous` 没有该字段。原有 `parameter-types/return-type` 仍便于阅读，schema 原声明仍通过 definition path 查询。比如 List `.get` 的实现 `get` 可处理开放值，但具体 List 查询给出的调用返回类型是 `Option<Number>`，不能只凭实现的宽 schema 判断方法类型。默认 human 使用同一方法列表，不增加命令或参数。

Agent 查询优先显式使用 `--format edn`，例如 `calcit query def namespace/name --format edn`；
需要与 JSON 工具互操作时再指定 `--format json`。`query type`、`type-at`、`context`、
`def`、`config`，以及只读的 `config show/modules/type-slots` 使用相同的结构化输出约定。
其中 `query config --format edn/json` 复用 `config show`，envelope 的 `command` 为
`config.show`，便于收敛旧查询入口。其中 `data.version` 读取 `deps.cirru`，envelope
`revision` 只覆盖 Snapshot；manifest 身份见 `data.manifest`。
human 默认仍使用 Markdown。成功与失败的 stdout 各只有一个可解析的 envelope；失败
非零退出，`data` 为 `nil`／`null`，诊断放在 `diagnostics`，命令回显与日志留在 stderr。
EDN 键为 `:schema-version` 等 tag；JSON 对应 `schema_version`。两种格式的身份、
revision、类型事实和诊断语义一致。没有源码函数体的 runtime-only 定义会显示 leaf
占位符并给出 `I_CONTEXT_UNAVAILABLE`，不会因格式化失败丢失整个查询。

```bash
calcit calcit/test.cirru query type "'String" --format edn
calcit calcit/test.cirru query context 'calcit.core/&list:contains?' --format edn
calcit calcit/test.cirru config show --format edn
```

`query def` 的 `data` 包含 `id`、`layer`、`doc`、`tags`、`examples`、`tests`、`code`、
`schema`、`ffi` 和 `ffi_edn`。其中 `layer`（EDN 为 `:layer`）标明该定义的架构分层：
`static-core`、`js-ffi-boundary`、`wasi-host-boundary`、`compile-time-macro` 或 `native-ffi-boundary`（`--summary` 与 `query context` 同样包含该字段，human 输出显示 `- Layer: ...`）。`--format edn` 的 `:ffi` 保留原生 Cirru EDN Map/Tag；
`--format json` 的 `ffi` 才使用互操作编码：tag 键保留 `:`，tag 值使用
`{"__edn_tag":"js"}`，set 使用 `{"__edn_set":[...]}`。`ffi_edn` 是完整可解析的
Cirru EDN 文本；缺失时为 `nil`／`null`，两者均不是 preview。有源码定义带内容
`revision`；无源码 builtin 的 `revision`、`code` 为 `nil`／`null`，`builtin` 为 `true`。
The schema field remains a Cirru syntax tree, not raw persisted schema data.

兼容性：`query def`、`query schema` 与 `tree show` 的 `--json` 开关已在 0.31.0 删除，使用时会报错并提示改用
`--format json`。`--format json` 不需要 `--raw` 就会返回完整元数据。human 模式默认标明 FFI preview；`--raw`
同时输出完整代码与 FFI。
本接口只查询声明，不改变 Interface IR v3、目标可用性检查或 async 调用语义。

`--format cirru` 只输出 `quote $ <定义>` 形式的源码，不带 Markdown 标题、Schema 段或代码围栏，可以直接作为
`edit def --overwrite --input-format cirru` 的输入。读出的视图未经修改写回时，Snapshot 字节保持不变；
schema、doc、examples 与 tests 不在该视图中，写回代码时保持原值。配合 `--only examples` 时只输出每个示例顶层的
`quote $ <示例>` Cirru 源码，去掉 `### JSON AST` 重复块以节省上下文；对于当前 Snapshot 中可编辑的定义，非空示例可直接传给 `edit meta <ns/def> --examples`；内置或依赖中的定义不能通过该命令写回。若定义没有示例则输出为空（`edit meta --examples` 会拒绝空输入，清空示例请改用 `--clear-examples`）。`--raw` 是不分块的 Markdown 输出。

```bash
calcit query def app.main/main! --format cirru > .calcit/snippets/main.cirru
# 修改 .calcit/snippets/main.cirru 后写回
calcit edit def app.main/main! --overwrite --input-format cirru --file .calcit/snippets/main.cirru
```

Local metadata queries (`ns <name>`, `defs`, `def`, `def --summary`, `def --only examples|tests`, `schema`, `pkg`, and `config`) first read only the main Snapshot. Modules/core are loaded only when the requested namespace is not local. This keeps repeated Agent navigation fast and avoids unrelated dependency warnings; semantic queries such as `type`, `type-at`, and `context` still load the metadata needed for static resolution.

### Peek Signature (`def --summary`)

```bash
# Show documentation and examples without the full body
calcit query def calcit.core/map --summary
```

### 宏展开查看（`def --expanded`）

需要一次性查看整个定义的宏展开结果时，可向 `query def` 传入 `--expanded`（支持单目标与多目标批量查询，支持 `--format human|edn|json`）：

```bash
calcit query def app.main/classify --expanded
calcit query def app.main/classify app.main/helper --expanded --format edn
```

`--expanded` 在该定义所属命名空间上下文中加载核心与依赖宏，递归展开定义体中的宏调用（保留 `quote`、`quasiquote` 与类型标注），并在输出中附带 `expanded_code`、`expansion_changed`、`expansion_steps` 与 `macros_applied`（human 模式附带 `## Expanded Cirru` 小节）。`--expanded` 不可与 `--summary`、`--only` 或 `--format cirru` 同时使用。

### Check Examples and Tests (`def --only`)

```bash
# Extract only the examples or tests section
calcit query def calcit.core/let --only examples
calcit query def calcit.core/let --only tests

# Extract only Cirru examples without duplicate JSON AST blocks
calcit query def calcit.core/let --only examples --format cirru

# Builtin helpers can also expose curated examples when available
calcit query def calcit.core/to-js-data --only examples
```

To execute stored examples without running an entire namespace's examples, use `calcit analyze check-examples --ns app.main --def target-name`.

### Read Schema (`schema`)

```bash
# Function and value schemas use the same query
calcit query schema app.main/main!
calcit query schema 'app.main/*enabled?'

# Versioned machine-readable envelope with canonical schema and Cirru tree
calcit query schema 'app.main/*enabled?' --format json
```

Parameterized value schemas are rendered directly, for example `:: :ref :bool`; they are no longer hidden as `(none)` merely because they are not function schemas. `--format json` emits actual JSON, including both the canonical one-line schema and its Cirru tree, rather than a Cirru EDN fragment labeled as JSON.

### Find Symbol (`find`)

```bash
# Search for a symbol across ALL loaded namespaces
calcit query find assoc
```

### Analyze Usages (`usages`)

```bash
# Find where a specific definition is used
calcit query usages app.main/main!
```

`usages` 按命名空间的 require 归属识别 `:refer`、`:as`、全限定名称与隐式 core 引用。
代码和附带 tests 复用局部改名的词法遍历，区分 `defn` / `fn` 参数、顺序 `let`、`&let` 与
`loop` 的绑定和读取：绑定名及被遮蔽的局部读取不算全局引用，初始化式中的真实全局读取仍保留。
已解析到 core 的绑定形式使用相同规则，包括 namespace alias；schema 中的类型引用独立处理。
`quote` 的内容与 `quasiquote` 的普通模板 leaf 不算可执行引用；后者的 `~` / `~@` 逃逸表达式
按所在词法作用域收集，含紧凑的 `~name` / `~@name` 写法，并返回真实 source leaf 的坐标。

查询不展开或执行用户 macro，输出是源级引用候选。未展开 macro 仍可能引入绑定或生成引用，
因此零命中不能单独证明定义可安全删除；改写前仍需核对源码、受保护事务及项目原有验收。

### 语义引用索引（`refs`）

`calcit query refs <target>` 基于预处理后的静态类型证据与命名空间解析，在全项目 Snapshot 中精确定位顶层定义、名义类型、`defstruct` 字段、`defenum` 变体与 `deftrait` 方法的语义引用（返回 `ns/def`、Cirru 路径与引用角色，如 `:call`、`:type-ref`、`:field-access`、`:variant-construct`、`:variant-match`、`:trait-impl`、`:method-call`），不会把无关的同名 `:tag` 字面量或其他命名空间的同名类型混入结果：

```bash
# 查询顶层定义或名义类型的语义引用
calcit query refs app.schema/User --format edn

# 查询 defstruct 字段（支持内联 :field 或 --field）
calcit query refs app.schema/User:email --format edn
calcit query refs app.schema/User --field email --summary-only

# 查询 defenum 变体（区分构造 :variant-construct 与 match 分支 :variant-match）
calcit query refs app.schema/Action:submit --ns app.main --limit 20 --format edn

# 查询 deftrait 方法（区分 defimpl 实现 :trait-impl 与接收者调用 :method-call）
calcit query refs app.traits/Render:.render --format edn

# 展开传递影响面与反向调用链（含深度 hop、via 路径、受影响 :entries 与挂载 :tests）
calcit query refs app.schema/User:email --transitive --format edn
calcit query refs app.core/leaf --transitive --max-depth 2 --summary-only --format edn
```

常用选项：`--field <name>`、`--variant <name>`、`--method <.name>`、`--ns <ns>`、`--limit <n>`、`--summary-only`、`--deps`、`--transitive`、`--max-depth <n>` 与 `--format human|edn|json`。不传 `--transitive` 时仅返回直接（1-hop）语义引用；启用 `--transitive` 后按宽度优先遍历反向引用图（自动跳过环引用），并在结果中额外返回确定性排序的传递受影响定义（含 `depth`、`via`、`affected-tests-count` / `affected-tests`）与顶层 `affected-entries`。

### Search Text (`search`)

```bash
# Backward-compatible default: search project, configured dependencies, and bundled core
calcit query search hello

# Bound the inventory to one source class
calcit query search hello --source project
calcit query search hello --source core
calcit query search hello --source deps
calcit query search hello --source all

# Limit to one namespace or definition (`--ns` is an alias for `--filter`; do not pass both)
calcit query search hello --ns app.main
calcit query search hello --filter app.main/main!

# Stable paths and matched trees in one Cirru EDN envelope
calcit query search hello --filter app.main/main! --format edn
```

### Search Expressions (`search-expr`)

```bash
# Search structural expressions (Cirru pattern)
calcit query search-expr "fn (x)"

# Limit to one namespace or definition (`--ns` is an alias for `--filter`; do not pass both)
calcit query search-expr "fn (x)" --ns app.main
calcit query search-expr "fn (x)" --filter app.main/main!

# `--json` decodes the pattern; `--format edn` controls result encoding independently
calcit query search-expr '["fn",["x"]]' --json --filter app.main/main! --format edn
```

`query search` defaults to `--source all` for compatibility. `project` means namespaces stored in the input Snapshot,
`core` means the bundled `calcit.core`/`calcit.internal` Snapshot, and `deps` means modules configured by the selected
entry (`--entry` selects a different complete entry configuration). Source filtering happens before deterministic
definition ordering and global `cursor_index` assignment.

结构化搜索结果包含摘要、带 `code@...`（或传入 `--test <name>` 时带 `test:<name>@...`）路径的定义，以及匹配的 Cirru 树。每条定义与匹配都包含
`source` 和表示 package/module 路径的 `origin`。`node_kind` 区分 `leaf`、`call` 和 `expr`，
因此裸 `Option` 叶子与 `(Result :ok 1)` 这类调用中的被调用项不必再靠父树猜测。`--parent-path` 可返回叶子匹配的
可编辑父路径；`--set-cursor N` 在 `--test <name>` 下同样会把持久化 cursor 定位到对应挂载测试的节点。EDN stdout 是单个带版本的 envelope；JSON 只作为显式互操作投影。默认 source 且未显式
指定 `--entry` 时，project/core namespace 过滤仍沿用浅加载，不会装载无关依赖模块。

两个搜索命令支持 `--summary-only`，只返回总命中数和每个定义的命中数、来源；结构化结果保留 revision、过滤条件和定义来源，但省略单个匹配的路径、树和 cursor index。盘点范围时可先使用汇总，再去掉该选项查看精确坐标；`--detail-offset` 和 `--parent-path` 只影响完整结果的展示。该选项不改变搜索范围、排序或默认输出。

```bash
calcit query search Dynamic --source project --exact --summary-only
calcit query search-expr "fn (x)" --summary-only --format json
```

### Inspect Static Type Methods (`type`)

```bash
# Builtin type
calcit query type "'Number"

# Parameterized type; pass Cirru directly, without an extra outer parenthesis layer
calcit query type "quote $ List Number"

# A definition with an explicit static schema
calcit query type calcit.core/ceil

# Machine-readable result; stdout is one Cirru EDN value
calcit query type "'Number" --format edn
```

`query type` 只加载和预处理静态元数据，不执行项目的 init/reload 函数。默认 Markdown 与显式 EDN/JSON 都展示同一方法列表，每项仍可追溯贡献该方法的实现；列表顺序不改变分派优先级。查询定义时先使用显式 schema，再尝试静态源码推断。因此，即使 `defstruct`、`defenum` 的 entry schema 为 Dynamic，也能在不构造运行时值的情况下查看名义类型及方法；若两种证据都不足，请查询具体类型标注。

通过 `(requires Parent)` 获得的方法也列在同一个 `methods` 中，`origin` / `definition` 指向实际声明它的父 trait；传递继承和重复路径复用正常静态分派的解析，不生成另一套方法注册表。普通 trait 与 external-object trait 使用同一规则。例如：

```bash
calcit calcit/test-traits.cirru query type test-traits.main/Greeting --format edn
calcit calcit/js-ffi-consumer.cirru query type app.main/TallyHost --format edn
```

前者同时列出自身的 `.greeting` 和父 trait 的 `.label`；后者列出父 trait 的 `.add!`，字段 `:total` 不冒充方法。`proven` 仍只证明声明的调用契约，不代表 JavaScript 宿主的任意实现经过运行时验证；包含 Dynamic / DynFn 的签名保持 `open`，不同名义来源的同名方法保持 `ambiguous`。

### Inspect an Expression Type (`type-at`)

Use a Snapshot path returned by `query search`, `query context`, or another structural query:

```bash
# Inspect one field-access expression without running the project entry
calcit query type-at test-struct.main/sum-point --path code@3.1

# Machine-readable evidence envelope
calcit query type-at test-struct.main/sum-point --path code@3.1 --format edn

# Inspect an expression inside a definition-attached `:tests` entry
calcit query type-at app.main/sum-point --path 'test:smoke@1.2' --format edn
```

`query type-at` statically preprocesses the selected definition and reports:

- the inferred type and confidence;
- the expected type supplied by a return schema, callable parameter, `if` condition, or `assert-type`;
- relevant typed bindings and their Snapshot paths;
- statically resolvable methods and implementation origins;
- the source callable and its preprocess lowering status (`specialized`, `resolved`, `dynamic`, or `unavailable`), including the selected core primitive when type information changes the execution path;
- evidence, diagnostics, definition revision, and follow-up commands.

The command does not invoke the project init/reload function. A dynamic FFI boundary is labeled `intentional-js-ffi` when the enclosing schema declares `:features $ #{} :js-ffi`; unresolved expressions remain explicit rather than triggering a runtime fallback. Named `defstruct`/`defenum` values are retained as source-backed type references, so field and method metadata can be resolved without constructing application values.

`type-at --format edn` 使用版本 2 的结构化协议，包含 `:data :lowering` 中的 `:status`、`:kind`、
`:source-head`、`:lowered-head` 和 `:detail`。显式选择 JSON 时，对应键为 `schema_version`、
`data.lowering.source_head` 等兼容形式。`specialized` 表示源码语义已经选择类型专门化的 primitive；
`dynamic` 或 `unavailable` 仍需作为迁移和检查线索，不能因为推断成功就假定执行路径已优化。

选中的源码符号引用另一个定义时（例如 `ui/global` 或通过 `:refer` 导入的 `column`，包括 `defcomp`
等宏展开后的 body），`type-at` 使用编译器在该源码位置实际解析出的定义，报告该定义的声明类型。
此时 `:evidence` 的 `:kind` 为 `definition-schema`，`:detail` 写明被引用的定义及展开它的宏；
这是定义的声明合同，不是调用点的实例化证明。`:next` 同时给出对应的 `query def` 命令。
被 `let`、参数等词法绑定遮蔽的同名符号仍按局部绑定报告；`quote` 中的符号不是引用，保持未解析。
声明为 `Dynamic` 的定义仍报告 `Dynamic`，不推测其成员。查询不求值被引用的定义。

`:next` 中的源码导航命令保留本次查询的 Snapshot，并对路径与 definition 做 shell quoting。
结构化 `:data :path` 继续使用 `code` / `code@3.1`；对应 `tree show` 命令在根节点省略 `--path`，
子节点使用原有 `@3.1` 数字坐标。可直接复制下一步命令，不必手动转换路径；该导航只读，不改写源码。

### Gather Definition Context (`context`)

对于未声明 root schema、但普通预处理已证明签名的 helper，结构化输出保留 `:schema nil`，另外提供 `:inferred-schema`；human 输出单独显示 “Inferred schema”。它是编译器证据，不是源码声明，查询不会写回 Snapshot。此时不会再仅因缺少 root schema 报告未解析类型；实际预处理错误仍会出现在 diagnostics 中。

```bash
# One bounded view for understanding or preparing to edit a definition
calcit query context app.main/main!

# Return the typed result envelope as Cirru EDN
calcit query context app.main/main! --format edn

# Use a smaller content budget and include dependency/core usages
calcit query context app.main/main! --budget 2400 --deps

# Builtin helpers without a Snapshot body use curated metadata
calcit query context calcit.core/to-js-data --format edn
```

`query context` combines information that otherwise requires several commands:

- definition identity and deterministic revision;
- Snapshot doc, tags, schema features, examples, and a bounded code preview;
- 小型代码或示例的结构化语法树；若省略则提供后续查询命令；
- trusted type-coverage state and static methods;
- direct dependencies and usage locations such as `code@3.2`;
- unresolved versus intentional (`:js-ffi`) dynamic-type diagnostics;
- suggested next commands for selectively expanding truncated sections.

The numeric paths are scoped to the returned revision. Re-query after a change before using a path for editing. `--budget` is an approximate character budget for variable-size content; explicit `--dependency-limit`, `--usage-limit`, and `--example-limit` bounds are also available.

默认的依赖列表不包含 `fn`、`let`、`if` 等 core 宏与语法，函数定义的 static methods 也不列出所有函数共有的
`.apply`、`.bind`、`.call` 等通用 Fn 方法；`total` 计数同样按过滤后的结果。需要完整列表时传 `--include-core`。

选择 `--format edn` 时，stdout 只包含一个 Cirru EDN envelope；JSON-only consumer 可显式选择
`--format json` 获取对应的 JSON envelope。命令说明与平台注册信息留在 stderr，不应和结构化结果混读。

## Quick Recipes (for fast locating)

### Locate a symbol and jump to definition

```bash
calcit query find assoc
calcit query def calcit.core/assoc
```

### Collect edit context in one call

```bash
calcit query context app.main/main! --format edn
```

### Locate all call sites before refactor

```bash
calcit query usages app.main/main!
```

### Locate by text when you only remember a fragment

```bash
calcit query search "reload"
```

## Runtime Code Inspection

For comparison, built-in functions inspect live data and definitions at runtime (for static method/trait discovery before running, prefer `calcit query type <type>` or `calcit query def`):

```cirru
defstruct Point (:x Number) (:y Number)

let
    p (Point :x 1 :y 2)
  do
    ; 'Get the definition tag name of a struct value'
    println $ &struct:get-name p
    ; "Describe any value's internal type"
    println $ &inspect-type p
```

### Getting Help

Use `calcit query --help` for the full list of available query subcommands.
