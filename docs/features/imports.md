---
title: "Imports"
summary: "命名空间导入语法：:require、:refer、:as、:default，以及 calcit edit add-import/imports 命令管理"
scope: "core"
kind: "reference"
category: "features"
aliases:
  - "namespace imports"
  - "require"
  - "import module"
  - "import namespace"
  - "add-import"
  - "refer"
  - "module imports"
  - "add import"
  - "edit imports"
entry_for:
  - "calcit edit add-import"
  - "calcit edit imports"
  - "ns :require"
---

# 命名空间与模块导入 (Imports)

每个命名空间在 `:ns` 条目顶部通过 `ns` 与 `:require` 声明依赖，`calcit.core` 标准库自动全局导入，严禁循环依赖。

## 1. `:require` 导入规则速查

| 规则形式 | 适用目标 | 作用与调用方式 |
| --- | --- | --- |
| `app.model :as model` | 全后端通用 | 命名空间别名导入，通过 `model/User`、`model/load` 访问 |
| `app.util :refer $ f1 f2` | 全后端通用 | 按名称直接引入当前作用域 |
| `"\|chalk" :default chalk` | 仅 JS ESM | 生成 `import chalk from "chalk";`（注意包名带 `\|` 字符串前缀） |
| `"\|node:path" :refer $ join` | 仅 JS ESM | 生成 `import { join } from "node:path";` |

```cirru.no-check
ns app.service $ :require (app.schema :as schema)
  app.validator :refer $ check-email check-port
```

> **双端隔离提示**：共享核心命名空间只导入纯 Calcit 命名空间；带 `"|npm-pkg"` 的字符串模块导入仅放在浏览器 / Node 适配层命名空间中。

## 2. CLI 原子管理导入与死代码检查

不要手改 `calcit.cirru` 文本，使用 `calcit edit` 原子校验并写入导入规则：

```bash
# 新增单条导入规则
calcit calcit.cirru edit add-import app.service --code 'quote (app.util :refer $ trim-id)'

# 覆盖更新已有同源导入规则
calcit calcit.cirru edit add-import app.service --code 'quote (app.util :refer $ trim-id parse-id)' --overwrite

# 静态检查从当前入口不可达的定义
calcit calcit.cirru analyze call-graph --show-unused
```

导入前不确定目标函数签名或用法时，先用 `calcit query` 检索：

```bash
calcit calcit.cirru query defs app.util
calcit calcit.cirru query def calcit.core/filter-map-kv --only examples
```
