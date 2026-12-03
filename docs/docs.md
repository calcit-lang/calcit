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

本索引页汇总 `calcit docs` 内置知识图谱元数据规范、Markdown Cirru 代码块校验及检索评测基准：

- [文档索引与 Frontmatter 规范](docs-indexing.md)：允许的 `category`、`kind` 与图关系字段（`id` / `parent` / `related` / `requires` / `leads_to`）。
- [文档检索与代码块验证规范](docs-validation.md)：`calcit docs format-md`、`calcit docs check-md` 与检索回归校验。
