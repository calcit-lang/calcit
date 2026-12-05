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

## 限制

- 旧顶层 `:configs` 字段已退役；遗留项目请先运行一次 `calcit calcit.cirru edit format` 自动迁移为 `:entries :default`。
