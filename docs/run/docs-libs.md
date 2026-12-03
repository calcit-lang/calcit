---
title: "Documentation & Libraries"
summary: "内置文档检索（calcit docs）、已安装模块文档阅读、远程包索引查询与 check-md 代码块验证"
scope: "core"
kind: "reference"
category: "run"
aliases:
  - "docs"
  - "libs"
  - "line range"
  - "scan-md"
  - "docs read"
entry_for:
  - "calcit docs search"
  - "calcit docs read"
  - "calcit docs remote-libs scan-md"
---

# 内置文档与类库检索 (`calcit docs`)

`calcit docs` 采用**渐进式展开（作用域 → 章节列表 → 小节标题 → 精确内容）**设计，同时支持检索内置语言手册、已安装模块文档（`--module`）与远端官方注册表（`remote-libs`）。

## 1. 语言手册与已安装模块文档导航

```bash
# 1) 查看可用文档作用域（calcit 核心与当前项目已安装模块）及章节列表
calcit docs scopes
calcit docs list
calcit docs list --module respo.calcit

# 2) 全局或指定模块关键词搜索
calcit docs search "Core Language"
calcit docs search defstyle --module respo.calcit

# 3) 先列出章节小节标题，再按小节关键词或行号区间精准读取
calcit docs sections core-language.md
calcit docs read core-language.md "缺失值"
calcit docs read common-patterns.md --start 1 --lines 45
calcit docs read Respo-Agent --module respo.calcit
```

## 2. 远端包注册表检索（`docs remote-libs`）

无需本地安装即可检索包注册表并阅读包内 Markdown 文档：

```bash
calcit docs remote-libs search web
calcit docs remote-libs readme respo.calcit
calcit docs remote-libs readme respo.calcit --file Agents.md
```

## 3. Markdown 代码块格式化与可执行验证

编写或更新文档后，使用 `format-md` 统一 Cirru 缩进，并用 `check-md` 实际编译/执行代码块：

```bash
calcit docs format-md docs/core-language.md
calcit docs format-md --check docs/core-language.md
calcit docs check-md README.md --snapshot calcit.cirru
```

代码块围栏标签语义：

| 围栏标签 | 验证行为 |
| --- | --- |
| ```` ```cirru ```` | 解析、静态类型检查并实际求值运行（推荐配 `assert=` 断言） |
| ```` ```cirru.no-run ```` | 解析并运行预处理/类型检查，不求值运行（适合含宿主副作用片段） |
| ```` ```cirru.edn ```` | 按严格 Cirru EDN 数据格式解析验证（不格式化改写） |
| ```` ```cirru.no-check ```` | 仅校验 Cirru 词法与缩进格式，跳过求值（适合跨命名空间顶层声明示意） |
