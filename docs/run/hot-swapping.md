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

`calcit js -w` 按命名空间将共享运行时输出为单一 `js-out/$runtime.mjs`，并为每个命名空间生成轻量的 `<ns>.mjs` 与 `<ns>.mjs.map`，同时生成纯同步浏览器入口 `js-out/index.mjs`（导出 `main_$x_` 与 `reload_$x_`）与命令行运行入口 `js-out/main.mjs`。增量编译按字节内容比对写盘：未发生变化的模块保留原有 mtime，仅被修改的命名空间触发 Vite HMR 重载；已移除的命名空间会自动清理对应的过期 `<ns>.mjs` 与 `<ns>.mjs.map`，同时保留 `js-out/calcit.build-errors.mjs` 与非 Calcit 生成的用户文件。

前端入口通过 Vite `import.meta.hot.accept` 监听 `js-out/index.mjs` 并触发 `reload_$x_()`：

```js
import { main_$x_ } from "./js-out/index.mjs";

main_$x_();

if (import.meta.hot) {
  import.meta.hot.accept("./js-out/index.mjs", (mod) => {
    mod?.reload_$x_();
  });
}
```

Calcit 侧 `reload!` 典型写法（无编译错误时保留 `@*store` 状态并通过显式渲染入口重绘视图；npm 默认导入函数 `raw-hud!` 在 Typed Core JS 中经 `js-cast` 收窄为闭合 `Fn` 后调用）：

```cirru.no-check
ns app.main $ :require (|./calcit.build-errors :default build-errors) (|bottom-tip :default raw-hud!)

; :schema -> quote $ Fn AppOp (-> Unit) (:features :state :js-ffi)
defn dispatch! (op)
  swap! *store updater op
  render-app!
  , &unit

; :schema -> quote $ Fn (-> Unit) (:features :state :js-ffi)
defn reload! ()
  let
      hud! $ js-cast raw-hud! (Fn String String (-> Unit))
    if (js-nullish? build-errors)
      do (render-app!)
        hud! |ok |Reloaded
      hud! |error |Build-Error
```
