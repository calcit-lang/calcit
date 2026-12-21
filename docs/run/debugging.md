---
title: "开发调试"
summary: "增量开发流程：watcher 监听模式、.compact-inc.cirru 增量重载、持久化错误栈与典型终端工作流"
scope: "core"
kind: "guide"
category: "run"
aliases:
  - "debugging"
  - "incremental update"
  - "hot reload"
  - "compact-inc"
  - "watcher"
entry_for:
  - "calcit -w"
  - "calcit js -w"
  - "calcit query error"
  - "calcit ir"
---

# 开发调试

简单脚本可直接使用 `calcit <filepath>` 执行（默认单次）。编译 JavaScript 用 `calcit <filepath> js` 执行一次编译。
若需要监听模式，显式添加 `-w` / `--watch`（如 `calcit -w <filepath>`、`calcit <filepath> js -w`）。

`calcit ir` 只输出供编译器调试使用的内部表示，普通项目开发和验证不需要它；明确排查 IR 时再查看 `calcit ir --help`。
调试结果中的已解析 trait 保留声明来源、字段与方法的类型、父 trait 和宿主 FFI 名称映射，方便追查
`js-cast` 等边界的类型证据。生成的 `program-ir.cirru` 是诊断数据，不是可重新执行或部署的 Snapshot。

### 给阅读工具的 `:sources`

`program-ir.cirru` 同时包含 `:meta` 和 `:sources`，供 calcit-viewer 等阅读工具展示源码与类型。只需要这部分时运行：

```bash
calcit calcit.cirru ir --sources-only
```

`:sources` 以命名空间为键，`:origin` 为 `:project`、`:dep` 或 `:core`。项目命名空间列出全部定义；依赖与 core 只列出编译后程序包含的定义。每个定义包含：

| 字段 | 含义 |
| --- | --- |
| `:source` | Snapshot 中的原始代码（`quote`） |
| `:doc` | 定义文档 |
| `:head` | 源码首个叶子，如 `defn`、`defcomp`、`defstruct` |
| `:kind` | 编译结果类别：`:fn`、`:macro`、`:value`、`:lazy-value` 等；calcit.core 中的语法（如 `defn`、`if`）为 `:syntax` |
| `:schema` | 声明的 schema，精简写法字符串；未声明时为 `nil` |
| `:type` | 编译器采用的类型，精简写法字符串 |
| `:deps` | 该定义引用的所有定义（编译后代码依赖、宏调用、声明 schema 中的名义类型/trait 引用以及名义/impl/alias 声明引用），按字母序去重的 `ns/def` 字符串列表（不含自身） |
| `:calls` | 仅在非空时出现：该定义直接调用的目标定义（函数调用、`&call-spread`/`apply` 目标与源码宏调用），按字母序去重的 `ns/def` 字符串列表，恒为 `:deps` 的子集 |
| `:callers` | 仅在非空时出现：直接调用该定义的定义列表（`:calls` 的精确反向索引），按字母序去重的 `ns/def` 字符串列表，恒为 `:referenced-by` 的子集 |
| `:referenced-by` | 仅在非空时出现：引用该定义的全部定义列表（`:deps` 的精确反向索引），包含直接调用、高阶函数值引用、状态引用与类型/trait/impl 引用，按字母序去重的 `ns/def` 字符串列表 |
| `:types` | 仅项目定义：`[] path type` 列表，`path` 与 `query type-at --path` 使用同一套坐标，空字符串表示整个定义。包含调用表达式的结果类型、参数与局部变量（含 `Dynamic`）、以及调用内建函数或其他定义时调用头的签名；宏调用的头没有类型 |
| `:hash` | 源码、schema 与文档的摘要，内容不变时保持不变 |
| `:layer` | 定义所属分层：`:static-core`、`:js-ffi-boundary`、`:wasi-host-boundary`、`:native-ffi-boundary`、`:dynamic-boundary` 或 `:compile-time-macro` |
| `:features` | 仅在声明或推导存在非空效果/边界特征时出现，按字母序排列的 tag 列表（如 `:io`、`:state`、`:js-ffi`） |
| `:shape` / `:traits` / `:implementors` | 仅名义类型/trait 定义按需出现：结构/枚举/联合形状摘要、已实现的 trait 列表与 trait 的实现者列表 |
| `:error` | 仅在该定义编译失败时出现 |

`:meta` 记录 `:schema-version`、`:calcit-version`、`:package`、`:snapshot`、`:generated-at`（毫秒时间戳），以及 `:entries`：Snapshot 中每个入口的 `:init-fn`、`:reload-fn` 与 `:description`。

限制：

- `:types` 只覆盖编译器记录了类型的位置，未出现的路径表示没有推断结果。
- 由宏生成、没有源码的定义可能出现在 `:deps` 中，但不在 `:sources` 里。

Calcit snapshot 文件中 config 有 `init-fn` 和 `reload-fn` 配置：

- 初次启动调用 `init-fn`
- 每次修改代码后调用 `reload-fn`

```bash
# 1. 启动监听模式（用户自行使用）
calcit -w        # 解释执行监听模式
calcit js -w     # JS 编译监听模式

# 2. 修改代码后查看 watcher 错误栈
calcit query error

# 3. 一次性执行/编译（用于简单脚本）
calcit             # 执行一次
calcit js          # 编译一次
```

## 增量触发更新与 `.compact-inc.cirru`

0.53.0 起 CLI 已移除 `calcit edit inc`。原生监听模式（`calcit -w`）会监听 `.compact-inc.cirru`；传入 `--watch-dir` 时还会递归监听该目录，启用 JS 监听（如 `calcit js -w` 或 JS 模式带 `-w`）时还会监听 JS FFI 源文件所在目录。直接修改 `calcit.cirru` 不会自动重载；修改 Snapshot 后请显式重启运行（`calcit`、`calcit -w` 或 `calcit js -w`）。历史/外部工具直接生成 `.compact-inc.cirru` 时，可使用裸 `quote` 代码；需要更新元数据时应写入完整 `CodeEntry` 条目（详见 [Hot Swapping](hot-swapping.md)）。

**查看 watcher 持久化错误栈：**

```bash
calcit query error  # 显示 .calcit/error.cirru 最近持久化的错误栈
```

当前命令的 stderr 始终是本次 parse、preprocess、query 或 edit 失败的第一证据；这些失败不保证刷新 `.calcit/error.cirru`。`calcit query error` 主要用于读取最近持久化的 runtime/watcher stack；如果它提示 stale，后面的内容可能是旧任务留下的无关错误，不要据此修代码。

即便错误 sidecar 是最新的，它也**不能**证明浏览器 CSS、HTML 属性值、业务数据内容或外部系统配置是"合理的"。像 `|max(...)` 被误写成 `"|max(...)` 这类在 Cirru 层面仍合法的字符串，仍可能在浏览器渲染阶段失效。

**何时使用全量操作：**

```bash
# 极少数情况：增量更新不符合预期时
calcit js              # 重新编译 JavaScript
calcit                 # 重新执行程序

# 或重启监听模式（Ctrl+C 停止后重启）
calcit -w     # 或 calcit js -w
```

**增量更新优势：** 快速反馈、精确控制变更范围、watcher 保持运行状态
