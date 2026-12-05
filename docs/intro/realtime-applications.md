---
title: "Real-time Application Model"
summary: "基于名义状态树、纯函数 Updater 与增量投影的实时前端与协同应用模型"
scope: "core"
kind: "guide"
category: "intro"
aliases:
  - "calcium workflow"
  - "realtime web"
  - "websocket diff patch"
  - "incremental synchronization"
---

# 实时应用状态模型

Calcit 面向浏览器页面（[Respo](https://github.com/Respo/respo.calcit) + Reel）与实时协同服务（[Calcium Workflow](https://github.com/Cumulo/calcium-workflow)）采用统一的**单向确定性状态机模型**。

## 核心数据流代码原型

所有状态变更统一建模为闭合的 `Op` 枚举，由纯函数 `updater` 计算新 `Store`，再投影为前端视图或增量同步补丁：

```cirru
let
    Todo $ defstruct Todo (:id String) (:title String) (:done? Bool false)
    Store $ defstruct Store (:revision Number 0)
      :todos (Map String Todo) ({})
    Op $ defenum Op (:add String String) (:toggle String) (:clear-done)
    updater $ fn (store op)
      hint-fn $ Fn Store Op $ -> Store
      let
          next-rev $ &+ (:revision store) 1
          todos $ :todos store
        match op
          (:add id title)
            struct-with store (:revision next-rev)
              :todos $ assoc todos id $ Todo :id id :title title
          (:toggle id)
            match (todos .get id)
              (:some item)
                struct-with store (:revision next-rev)
                  :todos $ assoc todos id $ assoc item :done?
                    not $ :done? item
              (:none) store
          (:clear-done)
            struct-with store (:revision next-rev)
              :todos $ filter-map-kv todos $ fn (k item)
                if (:done? item) (MapEntryDecision :drop) (MapEntryDecision :keep k item)
    s0 $ Store
    s1 $ updater s0 $ Op :add |t1 "|Write Core Docs"
    s2 $ updater s1 $ Op :toggle |t1
    s3 $ updater s2 $ Op :clear-done
  assert= 1 $ .len $ :todos s1
  assert= 2 $ :revision s2
  assert= 0 $ .len $ :todos s3
```

## 五条架构约束

1. **串行确定性更新**：`updater` 保持纯同步无副作用，定时器、网络与 DOM 事件只派发 `Op`，不直接并发改写状态。
2. **协议边界一次解码**：外部 WebSocket Cirru EDN 与已求值 Map 在入口分别用 `try-parse-cirru-edn-as` 与 `try-decode-map-as` 解码为名义类型 `Op`；若需解析 JSON 文本，`json:parse` 返回的是 `Result JsonValue String`（而非 `Op`），需显式匹配构造或转码为名义类型后再进入 `updater`，不让 `Dynamic` 流入状态更新器。
3. **投影与视图纯函数化**：Respo 组件与服务端视图投影保持纯函数，配合 `memof` 按引用相等跳过未变化子树。
4. **版本号与重同步**：每次快照与补丁携带单调递增 `revision`，失序或丢包时自动回退全量快照保证最终一致。
5. **热重载保留状态**：状态存放在顶层 `defref *store` 中，`calcit js -w` 热替换代码时直接基于现有状态重渲染。

## 零 Rust WASI 实时服务端部署（`--world realtime`）

上述纯 `updater` 与名义 `Store` 模型可直接通过 `calcit calcit.cirru --entry wasi-server wasi --world realtime --emit-path .calcit/wasi-out/` 编译为遵循 `calcit:realtime@0.1.0`（`world realtime`）契约的 WebAssembly Component（`.calcit/wasi-out/program.wasm`，以顶层裸函数导出 5 个入口，`wasm-tools component wit` 显示为 `package root:component; world root`），并由共享原生宿主 [`calcit-wss`](https://github.com/calcit-lang/calcit-wss)（`wss.wasi`）托管 WebSocket 会话与持久化，业务仓库无需编写任何 Rust 或 WIT 样板代码，具体用法与接口规范见 [WASI Realtime 状态组件](../installation/wasi-realtime.md)。
