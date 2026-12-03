---
title: "GitHub Actions"
summary: "使用 setup-calcit@v1 固定工具链版本，并在 CI 中执行严格静态检查与双端运行验证"
scope: "core"
kind: "reference"
category: "installation"
aliases:
  - "github actions"
  - "ci"
  - "workflow"
  - "setup-cr"
  - "setup-calcit"
  - "Calcit CI"
id: core/installation/github-actions
related:
  - core/run/library-quality
  - core/features/static-analysis
entry_for:
  - "setup-cr"
  - "setup-calcit"
  - "Calcit GitHub Actions"
---

# GitHub Actions 持续集成指南

在 `deps.cirru` 中单一声明 `:calcit-version`（不要在 workflow YAML 中重复硬编码版本号），由 `calcit-lang/setup-calcit@v1` 自动安装匹配的 `calcit` 与独立发布的稳定版 `caps`：

```cirru.no-check
{} (:version |0.2.0) (:calcit-version |0.57.0)
```

## 标准 CI Workflow 模板

```yaml
steps:
  - uses: actions/checkout@v4

  - uses: actions/setup-node@v4
    with:
      node-version: 24

  - name: Enable Yarn
    run: corepack enable && corepack prepare yarn@4.12.0 --activate

  - uses: calcit-lang/setup-calcit@v1

  - name: Install dependencies & verify toolchain
    run: |
      caps --ci --strict
      yarn install --immutable
      caps verify --toolchain

  - name: Format check & strict static validation
    run: |
      calcit calcit.cirru edit format
      git diff --exit-code -- calcit.cirru
      calcit calcit.cirru --check-only --all-defs

  - name: Run target runtime tests
    run: yarn run:node
```

## 关键门禁要点

- **`--all-defs` 全量定义检查**：除入口可达调用图外，强制检查当前项目所有命名空间的全部定义，防止未接线函数遗留类型错误。
- **运行真实目标产物**：代码生成成功不代表宿主导入或运行期契约正确；JS 项目必须在 Node 或无头浏览器中实际执行测试，WASI 项目必须在 Wasmtime 中运行组件回归（类库门禁详见 [类库质量验收](../run/library-quality.md)）。
