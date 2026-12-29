---
title: "Entries"
summary: "calcit.cirru 多入口配置（:entries）：运行模式、目标平台、模块列表与类型槽位管理"
scope: "core"
kind: "reference"
category: "run"
aliases:
  - "entry points"
  - "init-fn"
  - "reload-fn"
  - "run modes"
  - "entry type slots"
id: core/run/entries
related:
  - core/run/upgrade
  - core/run/library-quality
---

# 多入口配置管理 (Entries)

一个 `calcit.cirru` Snapshot 可在 `:entries` 下同时声明浏览器客户端、Node 脚本、Native 服务与 WASI 微服务等多个独立构建入口（未传 `--entry` 时默认选中 `:default`）。每个具名入口都是**自包含完整配置**，不隐式继承 `:default` 的模块或策略。

## 1. Snapshot 多入口结构示例

```cirru.edn
{} (:package |app)
  :entries $ {}
    :default $ {} (:mode :js) (:target :browser)
      :init-fn 'app.client/main!
      :reload-fn 'app.client/reload!
      :description "|Browser UI client"
      :modules $ [] |respo.calcit/ |memof/
      :feature-policy $ {} (:dynamic :error) (:js-ffi :error)
    :http $ {} (:mode :native) (:target :wasm)
      :init-fn 'app.http/handle-request
      :reload-fn 'app.http/handle-request
      :description "|WASI HTTP microservice"
      :modules $ []
      :feature-policy $ {} (:dynamic :error) (:global-state :error)
  :files $ {}
```

## 2. CLI 结构化读取与修改入口

使用 `calcit config` 命令安全修改入口，不要手工拼接 Snapshot 文本。不带 `--from` 执行 `calcit config add-entry` 新建入口时，默认写入 `:feature-policy $ {} (:dynamic :error)`；使用 `--from <entry>` 克隆入口时，原样保留源入口的 `:feature-policy`。

```bash
# 查看全部入口或指定入口配置（推荐自动化使用 --format edn）
calcit config show --format edn
calcit config modules --entry http --format edn

# 设置宿主目标（browser / node / native / wasm）与能力策略
calcit config set target browser
calcit config set feature-policy.js-ffi error
calcit config set feature-policy.dynamic error
calcit config set --entry http target wasm
calcit config set --entry http feature-policy.global-state error

# 新增独立入口或从已有入口克隆覆盖
calcit config add-entry demo --mode js --target browser \
  --init-fn app.demo/main! --reload-fn app.demo/reload! --description "Demo page"
calcit config add-entry http-staging --from http --description "Staging HTTP"

# 绑定入口级类型槽位（如跨端事件总线 Op 类型）
calcit config set-type-slot :dispatch-op app.schema/ClientOp
```

## 3. 按入口执行检查与构建

```bash
calcit calcit.cirru --check-only
calcit --entry http calcit.cirru --check-only
calcit --emit-path dist/browser --entry default calcit.cirru js
calcit wasi calcit.cirru --entry http --world http --emit-path dist/wasi
```

## 4. 用 `:entries` 留存可复用任务与 WASI 缓存执行（测试版）

无需为日常重复任务另建独立脚本文件或目录，直接在项目 `calcit.cirru` 的 `:entries` 下新增具名任务入口即可共享业务类型、工具函数与 `deps.cirru` 依赖：

```cirru.edn
{} (:package |app)
  :entries $ {}
    :default $ {} (:mode :js) (:target :browser)
      :init-fn 'app.client/main!
      :reload-fn 'app.client/reload!
    :export-csv $ {} (:mode :native) (:target :wasm)
      :init-fn 'app.tasks.export/main!
      :reload-fn 'app.tasks.export/reload!
    :sync-backup $ {} (:mode :native) (:target :native)
      :init-fn 'app.tasks.backup/main!
      :reload-fn 'app.tasks.backup/reload!
```

按任务性质选择执行方式：

- **需要调用外部命令（`git`/`ssh`/`curl` 等）或访问多处宿主机目录的胶水任务**：直接用 Native 执行（冷启动约 70ms，免编译）：
  ```bash
  calcit -q --entry sync-backup calcit.cirru -- --dry-run
  ```
- **高频调用、纯计算或单目录文件批处理任务（测试版）**：可使用仓库附带的零依赖实验工具 [`tools/calcit-wasi-exec`](../../tools/calcit-wasi-exec/README.md)。首次运行会自动通过 `calcit wasi --boundary native` + `wasmtime compile` 生成并缓存 `.cwasm`，源码未变时直接 `exec` 运行：
  ```bash
  cargo install --path tools/calcit-wasi-exec
  calcit-wasi-exec --entry export-csv -- input.edn
  calcit-wasi-exec --entry export-csv --dir ./data --env DRY_RUN=1
  ```

## 限制

- 旧顶层 `:configs` 字段已退役；遗留项目请先运行一次 `calcit calcit.cirru edit format` 自动迁移为 `:entries :default`。
- `calcit-wasi-exec` 当前为测试版，参数与缓存目录布局将根据实际使用反馈调整，不纳入 `calcit` 核心二进制依赖。
- WASI 任务受沙箱边界约束：不支持外部子进程 `exec`，访问目录需传 `--dir`（默认 `.`），且 WASI Preview 1 的 `get-args` 首位包含模块名 `argv[0]`。
