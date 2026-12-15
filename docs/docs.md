---
title: "Documentation System"
summary: "文档节点、frontmatter、关系索引和检索验证规范"
scope: "core"
kind: "hub"
category: "docs"
aliases:
  - "documentation system"
  - "docs search"
entry_for:
  - "calcit docs"
id: core/docs
leads_to:
  - core/docs/indexing
  - core/docs/validation
---

# 文档系统规范 (Documentation System)

`calcit docs`（`list` / `search` / `read` / `sections` / `scopes`）自 `0.64.0` 起直接读取编译进 `calcit` 二进制的同版本内嵌 `docs/**/*.md` 语料，无需联网或额外检出 `~/.config/calcit/docs` 即可离线检索；同路径下内嵌文档优先于过时的本地克隆，同时继续保留 `~/.config/calcit/docs` 中的自定义页面与项目已安装模块文档（`--module <name>`）。

本索引页汇总 `calcit docs` 内置知识图谱元数据规范、Markdown Cirru 代码块校验及检索评测基准：

- [文档索引与 Frontmatter 规范](docs-indexing.md)：允许的 `category`、`kind` 与图关系字段（`id` / `parent` / `related` / `requires` / `leads_to`）。
- [文档检索与代码块验证规范](docs-validation.md)：`calcit docs format-md`、`calcit docs check-md` 与检索回归校验。
