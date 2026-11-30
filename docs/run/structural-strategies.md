---
title: "结构化编辑策略（5 招）"
summary: "最小化手写代码的编辑策略：duplicate 复制子树、mv-def 移动定义、wrap 包裹、raise 提升、rewrite 重排"
scope: "core"
kind: "guide"
category: "run"
aliases:
  - "structural edit"
  - "duplicate strategy"
  - "wrap strategy"
  - "raise strategy"
  - "rewrite strategy"
entry_for:
  - "calcit cursor apply"
  - "calcit edit mv-def"
  - "calcit tree wrap"
  - "calcit tree raise"
  - "calcit tree rewrite"
---

# 结构化编辑策略（常用 5 招）

下面是"尽量不手写大段代码"的编辑策略，按风险从低到高使用。

## 1) `duplicate` / `tree`：复用现有子树，减少手输

```bash
calcit cursor set app.main/demo --path '@3.2'
calcit cursor apply duplicate
```

- 含义：在当前选中节点后方复制一份相同子树；若需在指定位置插入或替换新结构，也可直接使用 `calcit tree insert` / `calcit tree replace`。
- 适合：先复用旧逻辑，再做小改。

## 2) `mv-def`：移动定义到另一命名空间

```bash
calcit edit mv-def app.main/old-name app.util/old-name
```

- 含义：定义级迁移；若只是同命名空间重命名，使用 `calcit edit rename`。
- 适合：整理命名或模块边界。

## 3) `wrap`：给目标套一层结构

```bash
calcit tree wrap app.main/demo --path '@5.2' --code 'quote (when cond self)'
```

- 含义：把原节点作为 `self` 嵌入新结构。
- 适合：快速加 guard、日志、转换壳。

## 4) `raise`：提升子表达式，去掉中间壳

```bash
calcit tree raise app.main/demo --path '@5.2.1'
```

- 含义：用指定子节点替换其父节点。
- 适合：去掉多余 `let/when/pipe` 包裹层。

## 5) `rewrite`：引用原节点做结构重排

```bash
calcit tree rewrite app.main/demo --path '@5.2' --with self=. --code 'quote (-> self normalize emit)'
```

- 含义：在新模板中引用原节点（`.`）。
- 适合：复杂重构但希望保持局部语义。

> 实战建议：先 `search-replace/duplicate/wrap`，再用 `rewrite`；每步后 `tree show` 复核。
