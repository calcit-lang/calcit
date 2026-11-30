---
title: "Calcit CLI 工作流入口收敛"
summary: "按检查、分析、改写和显式编辑四类任务选择稳定入口，避免为每条规则增加新命令"
scope: "core"
kind: "guide"
category: "run"
aliases:
  - "CLI entrypoints"
  - "verification workflow"
  - "normalization workflow"
entry_for:
  - "calcit --check-only"
  - "calcit --check-only --keep-going"
  - "calcit analyze"
  - "calcit fix"
  - "calcit edit --input-format"
  - "calcit tree --input-format"
id: core/run/workflow-entrypoints
parent: core/run
related:
  - core/run/fix
  - core/run/library-quality
  - core/run/verification-profiles
  - core/run/edit-tree
requires:
  - core/agent
leads_to:
  - core/run/upgrade
---

# Calcit CLI 工作流入口收敛

Calcit 的 CLI 按用户任务收敛入口，而不是按每条诊断或迁移规则增加命令。文档、脚本和 Agent 默认只需要记住下面四类：

| 用户意图 | 统一入口 | 边界 |
| --- | --- | --- |
| 验证当前 entry 是否符合语言语义 | `calcit calcit.cirru --check-only` | 复用正常加载、严格预处理和目标检查，不写文件；迁移批量诊断使用同一入口的 `--keep-going`；覆盖项目全部定义使用 `--all-defs`（范围对照见 [CLI 选项](./cli-options.md#检查范围与---all-defs)） |
| 查询与分析只读事实 | `calcit query ...`、`calcit analyze ...` | query 返回源码与配置事实；analyze 组合已有编译器事实，不建立第二套类型系统 |
| 源码迁移与项目级模板改写 | `calcit calcit.cirru fix ...` | 编译器规则只自动应用已证明候选；显式 pattern/template 是需审阅的受保护事务 |
| 执行用户明确指定的结构编辑 | `calcit edit ...`、`calcit tree ...`、`calcit cursor ...` | 修改意图来自用户，不冒充编译器自动修复 |

`calcit test`、`calcit js`、`calcit wasm` 与 `calcit wasi` 是执行或目标生成入口，不再复制一套类型检查策略。它们与
`--check-only` 共享 parser、resolver、严格预处理和 target validation。

普通检查保持遇错即停。需要一次取得多个互不依赖的严格诊断时，使用
`calcit calcit.cirru --check-only --keep-going --format edn`。该模式只跨 definition 继续：失败依赖的
调用者报告为 `blocked`，不会通过 expression 级恢复制造级联类型猜测。human、Cirru EDN 与 JSON
共享相同状态模型和非零失败退出码；EDN 是 Calcit 自动化的首选结构化格式。不要为批量诊断另建 lint
命令或按错误码增加入口。

## 检测与改写只保留一个闭环

当编译器能够给出唯一 source origin、替换内容和语义证明时，检测直接表现为 `calcit fix` 的只读 preview：

```bash
calcit calcit.cirru fix --preset surface-latest-v2 --format edn
calcit calcit.cirru fix --preset surface-latest-v2 \
  --apply --expect-revision 'md5:<preview 返回的 revision>'
```

不要为同一规则再增加 `analyze detect-*`、独立 linter 或专用顶层命令。无法证明自动替换的问题保留为严格诊断或
`calcit analyze` 报告；它不应该为了进入 `fix` 而制造不可靠 replacement。Snapshot canonical serialization 继续由
`calcit edit format` 负责，因为它是表示层写回，不是语义迁移。

项目级严格升级也复用同一入口：`calcit calcit.cirru fix --workflow strict --format edn` 组合 entries/type slots、
安全 preset、弱类型与 FFI review 边界、verification profiles 和恢复 revision。审阅后用同一 workflow 加
`--apply --expect-revision <revision>`，最后以 `--verify` 逐 entry 检查。这个组合层不新增迁移规则，也不猜外部构建器；
它只是把已有 `check`、`fix`、`analyze verify` 与 transaction 协议整理成一个可保存的 manifest。

项目升级的推荐顺序见 [当前升级闭环](upgrade.md#当前升级闭环)，可用
`calcit docs read upgrade.md '当前升级闭环'` 按章节读取。项目级 `--pattern` / `--replace` 仍复用 `fix`，
其候选均为 `requires-review`；明确采用模板后才应用，严格暂存检查不证明语义等价。
strict workflow 不支持整体 `--include-attached`，需要另选支持该范围的显式规则/preset 并运行附带断言。

FFI 审阅也不增加顶层入口。按需运行
`calcit calcit.cirru analyze weak-types --ffi-evidence --format edn`，取得按 operation 分类的 host、source path、
nullable/unsafe 证据与 review-only helper/trait/adapter 候选；`fix --workflow strict` 复用同一 collector。
默认 weak-types 不扫描这些证据，类型正确性仍由严格预处理的 warning/error 决定。

## 当前语义规范化与兼容读取

兼容读取只解决“旧数据无法被当前表示读取”的问题，并与普通编译隔离。目前这类一次性入口归 `calcit edit format` 所有。
一旦源码已经解析为当前 Snapshot，后续规范化只依赖当前 parser、resolver、strict checker、target validation 和可写 source AST：

- 不读取或猜测生成该源码的 Calcit 版本；
- 不在 core 中保存框架名、仓库名或某次升级顺序；
- 相同的当前 AST 与配置必须得到相同建议；
- preview、revision/fingerprint guard、staged validation 和原子写回统一复用 `calcit fix`；
- 不能唯一回溯到可写源码、涉及 Dynamic dispatch、macro 生成或业务默认值时，只报告诊断。

`fix --format edn` 的 `:data :filters :expanded-rules` 会为实际展开的规则报告：

- `:evidence-source`：来自 `current-diagnostic` 或 `resolved-source-ast`；
- `:diagnostic-code`：稳定诊断或 fix code；
- `:lifecycle`：当前规则使用 `current-semantics`；
- `:source-version-required`：当前规范化固定为 `false`。

例如 `removed-data-api-v1` 虽保留稳定 rule ID，但其候选直接来自当前 strict checker 的
`E_REMOVED_DATA_API`，不检查 source release。rule ID 中的 `v1` 版本化的是机器协议和行为，不是来源版本。

## Preset 生命周期

Preset 是固定规则集合的便利别名，不是历史语义数据库。已有 preset 发布后保持成员与顺序稳定；推荐集合变化时增加新 ID，
并在升级窗口结束后从默认文档路径退役旧 preset。底层仍有通用价值的当前诊断或 AST 规范化可以继续存在，但不得依赖旧版本号。

仅用于无法由当前语义恢复的兼容 bridge，应固定在能够读取旧表示的已发布工具链中，并在升级手册记录退出路径；当前工具链不继续携带
其 planner。新增规则必须先回答“为什么不能由当前诊断或当前 AST 表达”，否则不进入 catalog。

## 后续能力放置

- 声明式验证 profile 放在 `calcit analyze` 下，组合既有检查并共享一次项目加载；不增加 `calcit verify` 顶层入口。
- Cirru、JSON AST 等 mutation 输入格式扩展现有 `edit/tree/cursor/fix` 的共享输入契约；不增加新的语法节点顶层工具。
- 包含源码或结构化片段的 human 输出统一为 Markdown-compatible 文档，代码使用带语言标记的 fence；Calcit 自有自动化优先读取 Cirru EDN envelope，仅在对接 JSON-only consumer 时显式选择 JSON，不增加 `--markdown` 或新的输出命令。
- 跨 definition 与 usage 的语义重构继续通过 `calcit fix` 的 preview/apply 事务暴露；不建立第二套 mutation 协议。
- definition 重命名使用 `fix --rule rename-definition-v1 --ns <ns> --def <old> --to <new>`；`edit rename` 只保留为
  用户明确要求的 declaration-only 原语，文档默认路径不再引导 Agent 组合文本搜索与批量替换。

这套边界允许内部能力继续增强，但让人类和 Agent 的入口数量保持稳定。

## Syntax-node 输入只扩展现有 mutation

需要传入一个 syntax node 时，在现有 `edit`、`tree` 或 `cursor apply` 命令上使用同一个
`--input-format` 选项，不增加新的转换命令：

```bash
calcit edit meta app.main/render! --add-example \
  --input-format cirru --code 'quote $ div ({} (:class-name |card))'

calcit tree replace app.main/render! --path @2.1 \
  --input-format json-ast --code '["span","|ready"]'
```

- `cirru`：输入必须是带 `quote` 的 Cirru EDN；`quote` 继续作为语言层 code/data 边界。
- `json-ast`：输入是序列化 AST，字符串表示 leaf，数组表示 list；因此 JSON 字符串 `"[]"` 与 JSON 空数组
  `[]` 分别表示名为 `[]` 的 leaf 和空 syntax list。
- `auto`：仅为旧脚本保留的内容识别路径；新文档和新自动化不应依赖它。

显式格式的 mutation 默认只输出操作名、改动位置与改动前后的节点；短节点各占一行，长节点保留 Before/After 代码块。
加顶层 `--verbose`（如 `calcit --verbose calcit.cirru tree replace ...`）时，会在写入前额外报告选中的格式、解码后的
`leaf` / `empty-list` / `expression` 节点类型、canonical Cirru 与 canonical JSON AST。格式或形状错误同时包含选中格式、预期节点类型和实际节点类型，Agent 不需要
通过试写来判断输入如何被解释。`--expect` 仍是单独的 quoted Cirru guard，不受 replacement 的传输格式影响。
