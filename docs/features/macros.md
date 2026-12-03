---
title: "Macros"
summary: "Calcit 编译期宏与严格布尔条件：defmacro、quasiquote、gensym、展开调试与静态检查"
scope: "core"
kind: "guide"
category: "features"
aliases:
  - "defmacro"
  - "macro expansion"
  - "quote"
  - "宏"
---

# 编译期宏与布尔控制流 (Macros)

Calcit 宏在预处理阶段将 Cirru 语法树转换为核心语言表达式，**展开后的代码同样接受完整的静态类型检查**；但各目标后端自身的限制仍然适用（例如 WASI / Native / JS 对宿主 FFI 与动态边界的约束），因此并非所有合法宏展开都能不加改动地同时编译到 Native、JS 与 WASI。

## 快速速查 (Quick Recipes)

- **定义宏**：`defmacro my-macro (a & body) ...`
- **准引用模板**：`quasiquote`、`~expr`（单节点插值）、`~@xs`（列表展开插值）
- **卫生临时变量**：`gensym |tmp`、`with-gensyms (a b) ...`
- **早返回组合宏**：`let?`（`Result<T, E>`）、`let-some?`（`Option<T>`）
- **展开调试**：`macroexpand`（单步展开）、`macroexpand-all`（完全展开）

## 1. 严格布尔条件与短路求值

`if`、`when`、`when-not`、`if-not`、`and`、`or` 在编译期与运行期均强制要求条件类型为 `Bool`（传数字常量或数字条件会报 `E_CONSTANT_TRUTHY_CONDITION` 或 `E_NON_BOOL_CONDITION`，传 `Option` 条件可能报 `Option` nil 检查诊断 `E_OPTION_NIL_CHECK`、`E_NOMINAL_ENUM_LEGACY_USE` 或 `E_NON_BOOL_CONDITION`，传字符串、`nil` 或 `Dynamic` 报 `E_NON_BOOL_CONDITION`）：

- 两参数 `if cond then` 当 `cond` 为 `true` 时返回 `then` 分支值，当 `cond` 为 `false` 且缺少 `else` 分支时返回 `&unit`（用在值位置会报 `E_IMPLICIT_NIL_BRANCH`）；`when` 与 `when-not` 始终返回 `&unit`（`Unit`），需要可选业务值请显式构造并统一分支返回 `Option`。
- 默认值回退请使用 `Option .unwrap-or` 或 `match`，不要用 `or` 拼接非布尔值。

```cirru
do
  assert= |yes $ if true |yes |no
  assert= false $ and (> 2 5) true
  assert= true $ or false $ = 1 1
  assert= 42 $ .unwrap-or
    assert-type None $ Option Number
    , 42
```

## 2. 编写卫生宏（`quasiquote` + `with-gensyms`）

对宏参数求值结果需要复用多次时，务必使用 `gensym` 或 `with-gensyms` 绑定局部临时变量，防止重复求值与变量名捕获：

```cirru.no-check
defmacro double-eval-safe (expr)
  with-gensyms (v)
    quasiquote $ let
          ~v ~expr
      &+ ~v ~v

defmacro unless-zero (num-expr & body)
  with-gensyms (n)
    quasiquote $ let
          ~n ~num-expr
      if (= ~n 0) &unit $ do ~@body
```

宏签名元数据规范详见 [MacroSignature](../MacroSignature.md)。

## 3. 早返回绑定宏（`let?` 与 `let-some?`）

`let?` 与 `let-some?` 在编译期展开为嵌套 `match` 与卫生 `&let`（错误变量通过 `gensym` 生成，不引入额外闭包或堆分配），并保持各绑定右侧单次求值、`_` 通配绑定及多表达式函数体顺序执行：

- **`let?`（`Result<T, E>` 流水线）**：每个绑定表达式均须返回 `Result<T, E>`，最终主体也须返回同错误类型 `E` 的 `Result`。任一步遇到 `(:err e)` 立即短路返回 `(Result :err e)`，后续绑定与主体不会求值；若不同步骤的错误类型不一致，静态检查会直接报错。
- **`let-some?`（`Option<T>` 流水线）**：每个绑定表达式均须返回 `Option<T>`，最终主体返回 `Option<R>`。任一步遇到 `(:none)` 立即短路返回 `None`。
- **Static Core 与 WASI 兼容性**：两者展开后只包含 `Static Core` 的 `match`、字面构造器与 `&let`，可直接通过 `--static-core` 与 `calcit wasi` 编译，适合替代已退役的运行时 `try`。

```cirru
let
    validate-non-empty $ fn (s)
      hint-fn $ Fn String $ -> (Result String String)
      if (.blank? s) (Result :err |empty) (Result :ok s)
    build-greeting $ fn (raw-name raw-score)
      hint-fn $ Fn String String $ -> (Result String String)
      let?
          name $ validate-non-empty raw-name
          _ $ if (> (.len name) 1) (Result :ok true) (Result :err |too-short)
          score $ parse-float raw-score
        assert= false $ .blank? name
        Result :ok $ str name |: score
    pick-pair $ fn (m)
      hint-fn $ Fn (Map Tag Number) $ -> (Option Number)
      let-some?
          a $ m .get :a
          _ $ m .get :ok
          b $ m .get :b
        Some $ &+ a b
  assert= (Result :ok |Ada:95) (build-greeting |Ada |95)
  assert= (Result :err |too-short) (build-greeting |A "|invalid-not-run")
  assert= (Some 7)
    pick-pair $ {} (:a 3) (:ok 1) (:b 4)
  assert= None
    pick-pair $ {} (:a 3) (:b 4)
```

## 4. CLI 展开调试

排查嵌套宏展开链时，用 `macroexpand` 或 `macroexpand-all` 配合 `format-to-cirru` 查看最终 AST：

```bash
calcit eval 'println $ format-to-cirru $ macroexpand-all $ quote $ let ((a 1) (b 2)) (&+ a b)'
```

## 限制

- 宏仅在编译预处理期运行，不应包含文件写入或网络请求等宿主副作用。
- 仅用于包装固定值转换的简单逻辑请优先编写带类型签名的 `defn`，保留更直接的调用栈与错误信息。
