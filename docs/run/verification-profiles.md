---
title: "Calcit 声明式验证 Profile"
summary: "用 calcit analyze verify 在一次共享项目加载中按确定顺序验证多个 entry"
scope: "core"
kind: "guide"
category: "run"
aliases:
  - "verification profile"
  - "analyze verify"
  - "发布验证"
entry_for:
  - "calcit analyze verify"
  - "verification profiles"
id: core/run/verification-profiles
parent: core/run
related:
  - core/run/workflow-entrypoints
  - core/run/library-quality
  - core/run/entries
requires:
  - core/agent
---

# Calcit 声明式验证 Profile

`calcit analyze verify` 把严格入口检查声明在 Snapshot 中，并在一次命令中按固定顺序覆盖多个 named entry：

```bash
calcit calcit.cirru analyze verify --profile release
calcit calcit.cirru analyze verify --profile release --format edn
```

它属于 `analyze`，不会增加顶层 `calcit verify`。Profile 只编排现有严格预处理，不运行 shell、部署或外部构建，也不修改 Snapshot。需要改写源码时仍使用 `calcit fix` 的 preview/apply 闭环。

## Schema v1

配置放在 Snapshot 顶层 `:verification`：

```cirru-edn
:verification $ {} (:schema-version 1)
  :host-requirements $ {}
    :node |>=24.0.0
    :yarn |>=4.12.0
  :external-gates $ [] |yarn-build |consumer-regression
  :profiles $ {} $ :release
    {} (:on-failure :stop)
      :entries $ [] :default :browser
      :checks $ [] :strict
```

- `:schema-version`：目前必须为 `1`；缺失或未知版本会在任何检查运行前失败。
- `:host-requirements`：可选，只声明项目确实依赖的 `:node`、`:yarn`、`:rustc` 或 `:caps` 版本范围。Calcit
  只对已声明项执行 `<tool> --version`，不会因为发现 `package.json` 或 Rust 文件就猜测额外工具。
- `:external-gates`：可选的 gate 名称列表，只记录调用方必须完成的构建、测试或消费者回归。名称不是 shell
  命令，Calcit 永远不执行它们。
- `:profiles`：profile 名称到配置的 map。
- `:entries`：按声明顺序执行的 named entry；每项必须存在于顶层 `:entries`，不能为空或重复。
- `:checks`：按声明顺序执行的检查；不能为空或重复。
- `:on-failure`：可省略，默认为 `:stop`；`:continue` 会继续收集后续检查结果，适合一次性修复多个失败。

v1 当前只支持一个 check：

| Check | 复用的语义 | 通过条件 |
| --- | --- | --- |
| `:strict` | 与 `--check-only` 相同的 init/reload 严格预处理 | 没有 warning 或 error |

`:dynamic-methods` 与 `:quality` 两个数量门槛已从 profile 移除；旧配置需删去这些项，改由 `:strict` 和行为测试判断正确性。`analyze weak-types --only dynamic-method` 仍可单独作为只读定位报告；`analyze quality` 已在 0.41.0 删除。不同 entry 的 module 顶层加载结果会按 module path 在本次命令内缓存。Entry 的 target 来自其 `:target`；未声明 target 时使用 `:mode` 作为结果中的目标标签。

Profile 不把 `test`、JS/WASM/WASI codegen、Markdown 文档执行或外部消费者回归伪装成静态检查。它们可能运行用户代码、写生成目录或需要外部 host，继续作为发布流水线中的显式步骤；需要机器可读提醒时，把稳定名称写进 `:external-gates`。后续若能复用只读 compiler phase，可扩展新的 schema 版本，不向 v1 静默加入语义。

## 确定性与失败行为

执行顺序固定为 `:entries` 外层、`:checks` 内层。`:stop` 在第一项失败后停止；`:continue` 运行全部组合。任一已运行检查失败时，命令以非零状态退出。

Human 输出是简洁 Markdown，按 entry/check 使用 heading 和列表。Calcit 自有自动化优先使用 `--format edn`；stdout 只包含一个 Cirru EDN envelope：

```cirru-edn
{}
  :schema-version 1
  :command |analyze.verify
  :revision |md5:...
  :data $ {}
    :profile |release
    :on-failure |stop
    :status |passed
    :preflight $ {}
      :status |passed
    :checks $ []
  :diagnostics $ []
```

对接 JSON-only 工具或既有 consumer 时，显式使用 `--format json`，字段语义与 EDN envelope 相同：

```json
{
  "schema_version": 1,
  "command": "analyze.verify",
  "revision": "md5:...",
  "data": {
    "profile": "release",
    "on_failure": "stop",
    "status": "passed",
    "preflight": { "status": "passed" },
    "checks": []
  },
  "diagnostics": []
}
```

每个已运行 check 都包含 `check`、`entry`、`target`、`revision`、`status` 和带稳定 `code` 的 diagnostics。Profile 不存在、schema 无效、entry 不存在或 check 未知时，在运行检查前返回 `E_VERIFY_CONFIG`；EDN 或显式选择的 JSON stdout 仍是一个完整 envelope。

`preflight` 在检查前汇总 Snapshot path/revision、entry/target、运行中的 Calcit、`deps.cirru :calcit-version`，以及项目已声明时的
`@calcit/procs` 版本链（`package.json`、已安装 package 与 `yarn.lock`）。Typed Core JS 默认输出自包含的 `$runtime.mjs`，不依赖 `@calcit/procs`；仅当 Snapshot（或其模块）的 `ns :require`、定义 `:ffi :js :modules`、`:verification :external-gates`（`procs-sync` / `@calcit/procs`）或工作区宿主 JS/TS 源码（跳过隐藏目录及 `node_modules`、`js-out`、`target`、`dist`、`build`、`coverage`）实际导入 `@calcit/procs` 时，才要求 `@calcit/procs` 与当前 Calcit 版本精确同步，普通字符串字面量不计为依赖，未导入时报告 `unused` 而不阻断预检。显式 host
requirement 使用 SemVer range。包括 `caps` 在内的 host 工具都只在显式声明 requirement 后探测；缺失或版本不符会阻断。
版本矛盾产生 `E_PREFLIGHT_CALCIT_VERSION`、`E_PREFLIGHT_PROCS_VERSION`、`E_PREFLIGHT_HOST_VERSION` 或
`E_PREFLIGHT_HOST_MISSING`，并给出 evidence source 与下一步；外部 gate 始终报告 `caller-required`、`executed: false`。

## 发布工作流边界

Profile 适合批量验证多个 entry 的严格预处理，但不能代替完整发布验收。推荐顺序是：

1. `calcit edit format` 后用 Git 检查 Snapshot 是否干净；
2. 运行 `calcit analyze verify --profile release --format edn`；
3. 调用方逐项运行 preflight 中的 `external-gates`，以及 definition `:tests`、Markdown 示例、目标 codegen/runtime 和真实消费者回归；
4. 只在精确提交的全部 CI 成功后发布。

这样 Agent 可用一个稳定 envelope 读取静态结果，同时人类仍能看清哪些步骤会执行代码、写生成产物或依赖外部环境。
