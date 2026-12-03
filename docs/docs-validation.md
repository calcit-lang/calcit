---
title: "Documentation Retrieval Validation"
summary: "通过可执行案例验证 calcit docs 的搜索、摘要、章节解析和模块路由"
scope: "core"
kind: "reference"
category: "docs"
aliases:
  - "docs validation"
  - "search validation"
  - "retrieval regression"
entry_for:
  - "calcit docs search"
  - "calcit docs read"
id: core/docs/validation
parent: core/docs
related:
  - core/docs/indexing
requires:
  - core/docs/indexing
---

# 文档检索验证清单 (Documentation Retrieval Validation)

修改文档 Frontmatter、搜索权重或路由逻辑后，运行以下可执行命令集验证 `calcit docs` 检索与读取行为。

## 1. 核心关键词与 `--summary` 摘要检索

```bash
calcit docs search "core language" --summary
calcit docs search "wasi microservice" --summary
calcit docs search polymorphism
calcit docs search search-replace
calcit docs search "calcit eval"
calcit docs search "add-import"
```

## 2. 知识图谱与小节定位检查

```bash
# 按核心函数反查入口章节
calcit docs search "calcit.core/nth" --summary
calcit docs search "calcit.core/append" --summary
calcit query context calcit.core/nth --format edn

# 按标题别名与小节名精准跳转
calcit docs read "Documentation Indexing Spec" "Knowledge graph fields"
calcit docs read "List" "Quick Recipes"
calcit docs read cirru-syntax.md "Common Mistakes"
```

## 3. 行区间读取与 Agent 契约检查

```bash
calcit docs agents --contract
calcit docs read search-replace --start 1 --lines 20
calcit docs search render --module respo.calcit --summary
```

## 4. 全量代码块格式与可执行校验

```bash
calcit docs format-md --check docs/core-language.md
bash scripts/check-docs-md.sh
```
