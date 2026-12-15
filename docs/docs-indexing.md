---
title: "Documentation Indexing Spec"
summary: "calcit docs 使用的 Markdown frontmatter、分类注册表与知识节点图关系规范"
scope: "core"
kind: "spec"
category: "docs"
aliases:
  - "frontmatter"
  - "docs metadata"
  - "search indexing"
entry_for:
  - "calcit docs search"
  - "calcit docs read"
id: core/docs/indexing
parent: core/docs
related:
  - core/docs/validation
requires:
  - core/agent
leads_to:
  - core/run/query
  - core/run/edit-tree
---

# 文档索引规范 (Documentation Indexing Spec)

本规范定义 `calcit docs` 读取的文档作用域、YAML Frontmatter 字段及知识图谱元数据约定。

## 1. 文档作用域（Scope）

| 作用域 | 目录位置 | 职责边界 |
| --- | --- | --- |
| `core` | 内嵌于 `calcit` 二进制（同版本 `docs/**/*.md`，离线可用）；`~/.config/calcit/docs/` 仅补充额外自定义页面 | Calcit 语言核心语义、类型系统、CLI 工作流与后端契约（`docs list`/`search`/`read`/`sections`/`scopes` 离线直读内嵌核心页，同路径优先于过时的本地克隆；Agent 紧凑契约与完整指南另提供 `calcit docs agents`） |
| `module` | `<project>/.calcit/modules/<mod>/Agents.md` 及 `docs/` | 第三方模块专属 API、约定与领域示例 |

## 2. Frontmatter 必填与选填字段

```yaml
---
title: "CLI Code Editing"
summary: "使用 calcit tree 与 calcit edit 按路径和内容原子修改 AST 节点"
scope: "core"
kind: "guide"
category: "run"
aliases:
  - "edit tree"
  - "search-replace"
entry_for:
  - "calcit tree search-replace"
  - "calcit edit add-import"
---
```

- `title`（必填）：页面主标题。
- `summary`（推荐）：单句摘要，用于 `calcit docs search <kw> --summary` 排序与快速预览。
- `scope`：`core` 或 `module`。
- `kind`：`hub`、`guide`、`reference`、`spec`、`agent` 之一。
- `category`（必填，未知分类在加载期直接报错）：仅限以下注册值：
  - `intro`：入门概览与心智模型
  - `syntax`：Cirru 语法与缩进树结构
  - `features`：核心语言特性、类型系统、集合、宏
  - `data`：标量字面量、持久化结构、EDN 编解码
  - `installation`：工具链安装、CI、FFI、WASM/WASI 边界
  - `run`：CLI 执行、配置、依赖、查询、结构化编辑、升级
  - `reference`：跨主题全局速查表
  - `ecosystem`：周边框架与包生态
  - `tools`：辅助工具与历史编辑器说明
  - `docs`：文档系统自身规范

## 3. 知识图谱关系字段 (Knowledge graph fields)

可选图谱字段用于在内存中建立页面间导航与代码定义关联：

```yaml
id: core/features/list
code_refs:
  - calcit.core/nth
parent: core/features
related:
  - core/features/hashmap
requires:
  - core/features
leads_to:
  - core/run/query
```

> 全仓库内所有文档的 `id` 必须全局唯一（重复 `id` 会在定义关联查询时直接报错）。

## 4. 搜索与读取解析规则

`calcit docs read` 按文件名、相对路径片段、`title`、`aliases` 或 `entry_for` 定位目标文档；`calcit docs search` 则在文档正文与元数据中进行检索匹配：

```bash
calcit docs scopes
calcit docs list
calcit docs search "Core Language" --summary
calcit docs sections core-language.md
calcit docs read core-language.md "缺失值"
calcit docs read search-replace --start 1 --lines 40
calcit docs search render --module respo.calcit
```

检索回归测试命令见 [docs-validation.md](docs-validation.md)。
