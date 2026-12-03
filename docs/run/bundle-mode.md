---
title: "Bundle Mode"
summary: "从缩进文本 .cirru 源文件打包生成 calcit.cirru Snapshot 的辅助脚本说明"
scope: "core"
kind: "guide"
category: "run"
aliases:
  - "bundle mode"
  - "single file deployment"
  - "bundle"
---

# 文本源码打包模式 (Bundle Mode)

标准 Calcit 项目直接以单一树形 `calcit.cirru` Snapshot 作为权威源码（通过 `calcit edit` / `calcit tree` 原子修改）。若特定实验项目仍采用“每个命名空间一个缩进 `.cirru` 文件”的目录布局，可使用仓库附带的一次性打包脚本生成可运行 Snapshot：

```bash
BUNDLE_SRC=src \
BUNDLE_CONFIG=deps.cirru \
BUNDLE_OUT=calcit.cirru \
calcit /path/to/calcit/calcit/scripts/bundle-calcit.cirru
```

若需将历史遗留的 `compact.cirru` 同步回完整 `calcit.cirru`（需安装 `bisection-key >= 0.0.18`）：

```bash
SYNC_COMPACT=compact.cirru \
SYNC_CALCIT=calcit.cirru \
calcit /path/to/calcit/calcit/scripts/sync-calcit.cirru
```

日常开发与项目脚手架请优先使用 `calcit.cirru` 直接工作流（参考 [minimal-calcit](https://github.com/calcit-lang/minimal-calcit)）。
