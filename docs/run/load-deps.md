---
title: "Load Dependencies"
summary: "deps.cirru 依赖清单与 caps 包管理器：递归解析、项目本地模块视图、版本管理与完整性校验"
scope: "core"
kind: "reference"
category: "run"
aliases:
  - "load dependencies"
  - "deps.cirru"
  - "caps"
---

# 模块依赖管理 (`deps.cirru` 与 `caps`)

`caps`（Calcit Dependencies）负责递归解析 `deps.cirru` 声明的 GitHub 模块，将其按不可变 commit 缓存在 `~/.config/calcit/module-caches/`，并在当前项目下生成受控本地视图 `.calcit/modules/`。

## 1. `deps.cirru` 清单与 Snapshot 模块挂载

```cirru
{} (:version |0.2.0) (:calcit-version |0.69.0)
  :dependencies $ {} (|calcit-lang/memof |0.0.21) (|Respo/respo.calcit |0.16.30)
  :dev-dependencies $ {} $ |calcit-lang/lilac |0.5.0
```

- `:dependencies`：运行期与下游消费者必需依赖（递归解析传递依赖）。
- `:dev-dependencies`：仅根项目测试、示例与文档校验使用，不会传染给下游依赖方。
- 在有同级 `deps.cirru` 的项目中，Calcit 会自动挂载 `:dependencies` 对应的 `.calcit/modules/<repo>/` 模块；需要显式声明自定义子入口或本地文件时，可在 `calcit.cirru` 对应入口的 `:modules` 中列出（以 `/` 结尾自动补全 `calcit.cirru`）：

```cirru.edn
{}
  :entries $ {}
    :default $ {}
      :modules $ [] |memof/ |respo.calcit/
```

- 独立单文件 Snapshot（无同级 `deps.cirru` 与 `.calcit/modules/`）可在 `:modules` 中直接使用版本坐标 `<owner>/<repo>@<ref>`（或 `<owner>/<repo>@<ref>/<subfile>`）从 `~/.config/calcit/module-caches/`（或 `CALCIT_MODULE_CACHE`）加载已缓存模块；未命中时先执行 `caps download <owner>/<repo>@<ref>`。

## 2. `caps` 常用命令速查

```bash
# 解析并安装依赖（CI 环境推荐 --ci --strict，拒绝分支漂移与版本冲突告警）
caps
caps --ci --strict

# 增删生产或开发依赖
caps add calcit-lang/memof@0.0.21
caps add --dev calcit-lang/lilac@0.5.0
caps remove --dev calcit-lang/lilac

# 依赖图追踪、过期检查与一键升级
caps tree
caps why calcit-lang/memof
caps outdated
caps upgrade --all

# 校验缓存完整性、工具链版本对齐（JS 项目对比 @calcit/procs）与重建软链
caps status
caps verify --toolchain
caps reset
caps clean

# 管理包版本号（存储在 deps.cirru :version）
caps version get
caps version set 0.3.0
caps version bump patch
```

## 限制

- 禁止直接手改 `~/.config/calcit/module-caches/` 内的共享模块缓存；修改第三方模块请在其独立仓库提交并发布新 SemVer 标签后再升级。
