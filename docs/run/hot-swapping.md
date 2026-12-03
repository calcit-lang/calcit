---
title: "Hot Swapping"
summary: "Native 运行时（.compact-inc.cirru）与前端浏览器（Vite ESM HMR）热重载机制与状态保留规范"
scope: "core"
kind: "guide"
category: "run"
aliases:
  - "hot reload"
  - "hot swapping"
  - "compact-inc"
  - "incremental compile"
entry_for:
  - "calcit -w"
  - ".compact-inc.cirru"
---

# 代码热重载机制 (Hot Swapping)

Calcit 鼓励**“顶层 `defref` 集中持有状态 + 纯函数计算视图与更新”**，使 Native 与浏览器前端均可在不丢失内存状态的前提下实时替换业务逻辑。

## 1. Native 运行时增量热替换（`calcit -w`）

配置 `:entries` 中的 `:init-fn` 与 `:reload-fn` 后，`calcit -w` 监听 `.compact-inc.cirru` 变更事件，原子替换受影响命名空间的定义与编译缓存，保留 `defref` 中的数据，并自动重跑 `:reload-fn`：

```cirru.edn
{}
  :changed $ {}
    |app.main $ {}
      :changed-defs $ {}
        |add $ %{} :CodeEntry (:doc "|Add two numbers")
          :code $ quote $ defn add (a b) (&+ a b)
          :examples $ []
          :schema $ quote $ Fn Number Number $ -> Number
```

- **原子全量校验**：增量包中的所有 `CodeEntry`（含 `:schema`、`:ffi` 与 `Macro` 签名）先整体校验，任一条目非法则整包回滚，不污染运行态。
- **副作用重绑**：若程序注册了定时器或外部事件监听，请在 `reload!` 中先清理旧监听再重新挂载。

## 2. 浏览器前端热模块替换（`calcit js -w` + Vite HMR）

`calcit js -w` 增量重写 `js-out/*.mjs` 并在编译出错时更新 `js-out/calcit.build-errors.mjs`。前端入口通过 Vite `import.meta.hot.accept` 触发 `reload_$x_()`：

```js
import { main_$x_ } from "./js-out/app.main.mjs";

main_$x_();

if (import.meta.hot) {
  import.meta.hot.accept("./js-out/app.main.mjs", (mod) => {
    mod?.reload_$x_();
  });
}
```

Calcit 侧 `reload!` 典型写法（无编译错误时刷新视图 watcher 并保留 `@*store` 状态）：

```cirru.no-check
ns app.main $ :require (|./calcit.build-errors :default build-errors) (|bottom-tip :default hud!)

defn reload! ()
  hint-fn $ Fn (-> Unit) (:features :state :js-ffi)
  if (js-nullish? build-errors)
    do (remove-watch! *store :render) (render-app!)
      add-watch! *store :render $ fn (_next _prev) (render-app!) &unit
      hud! |ok |Reloaded
    hud! |error build-errors
```
