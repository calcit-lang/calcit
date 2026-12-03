---
title: "Run Calcit"
summary: "运行、热重载、编译构建、静态分析与结构化编辑 CLI 导航中心"
scope: "core"
kind: "hub"
category: "run"
aliases:
  - "run calcit"
  - "watch mode"
  - "entry file"
  - "hot reload"
entry_for:
  - "calcit"
  - "calcit js"
id: core/run
---

# 运行、构建与工具链导航 (Run Calcit)

本页汇总 `calcit` CLI 从本地运行、静态检查、多后端构建到结构化编辑的完整章节入口。

## 1. 高频命令速查

```bash
# 运行默认入口（单次执行 / 监听热重载）
calcit calcit.cirru -1
calcit calcit.cirru -w

# 单行求值与纯静态类型检查
calcit eval 'println "|Hello Calcit"'
calcit calcit.cirru --check-only

# 编译输出 JavaScript ESM 或 WASI 组件
calcit --entry browser calcit.cirru js --emit-path dist/js
calcit wasi calcit.cirru --emit-path target/cli
```

## 2. 专题指南地图

| 阶段 | 章节 | 核心内容 |
| --- | --- | --- |
| **执行与入口** | [Eval 求值模式](run/eval.md) · [CLI 参数大全](run/cli-options.md) · [Entries 多入口配置](run/entries.md) | 命令行标志、`:entries` 目标隔离与单次执行 |
| **依赖与热更** | [模块依赖加载](run/load-deps.md) · [增量热替换](run/hot-swapping.md) · [Bundle 同步模式](run/bundle-mode.md) | `caps` 依赖解析、`.compact-inc.cirru` 热更与 `cr_sync` |
| **查询与编辑** | [定义与类型查询](run/query.md) · [AST 结构化编辑](run/edit-tree.md) · [内置文档与远程库](run/docs-libs.md) | `calcit query`、`calcit edit`/`tree` 原子事务、`calcit docs` |
| **验证与演进** | [工作流入口收敛](run/workflow-entrypoints.md) · [验证 Profile](run/verification-profiles.md) · [调试](run/debugging.md) · [升级手册](run/upgrade.md) | `--check-only`、`analyze weak-types`、`calcit fix` 受控迁移 |
