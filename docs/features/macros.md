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
- **编译期资源内嵌**：`include-text |assets/hello.txt`（静态 `String`）、`include-bytes |assets/data.bin`（静态 `Buffer`）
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

## 4. 宏纯净边界与展开来源诊断

Calcit 将 `defmacro` 约束为确定性的编译期 AST 改写器，而非任意宿主脚本入口：

- **禁止编译期副作用（`E_MACRO_IMPURE_EFFECT`）**：在非 `calcit.core` / `calcit.internal` 的 `defmacro` 编译期执行体中，调用宿主写入、环境/时钟/随机源、标准输入、进程退出、全局可变状态修改或 JS/Native FFI（`write-file`、`fs-path:write-text!`、`fs-path:write-bytes!`、`quit!`、`get-env`、`unix-time-ms`、`monotonic-time-ms`、`secure-random-bytes`、`read-stdin-text`、`reset!`、`swap!`、`defref` 等）会在预处理期直接报 `E_MACRO_IMPURE_EFFECT`。
- **区分运行期模板与编译期求值**：`quote` 与 `quasiquote` 中的模板代码用于生成运行期 AST，允许包含 `write-file` 等运行期调用；但 `quasiquote` 内部的 `~` / `~@` 反引用表达式会在宏展开期求值，仍受纯度检查约束。
- **禁止编译期文件读取（`E_MACRO_IMPURE_READ_FILE`）**：自 `0.65.0` 起，在非 `calcit.core` / `calcit.internal` 的 `defmacro` 编译期执行体中调用 `read-file`、`fs-path:read-text` 或 `fs-path:read-bytes`（含 `.read-text` / `.read-bytes` 方法形式及 `quasiquote` 内的 `~` / `~@` 反引用表达式）会在预处理期直接报编译错误 `E_MACRO_IMPURE_READ_FILE`（原 `0.64.x` 的非阻断提示 `W_MACRO_IMPURE_READ_FILE` 已升级退役），请迁移至编译期静态资源加载（`include-text` / `include-bytes`）。
- **宏展开来源诊断**：当用户宏调用不满足 `MacroSignature` 实参数量或 `Syntax` 形状（`E_MACRO_INPUT_ARITY` / `E_MACRO_INPUT_SYNTAX` / `E_MACRO_INPUT_EXPR_TYPE`），或在宏展开求值、展开结果契约校验及静态检查阶段产生错误时，诊断会自动定位到调用点并附带来源信息 `expanded from macro \`<ns>/<macro>\` at <call-site>`。
- **确定性纯宏展开缓存**：对于通过纯度检查、无 `:capabilities` 声明、且未使用 `gensym`、`read-file` 或编译期日志的 `defmacro`，编译器在单次编译与 watch 模式下自动按 `(macro, signature, namespace, 原始实参 AST 指纹)` 复用展开结果并重定位调用点符号位置；含 `gensym`（包括运行期通过辅助函数推进 `gensym` 计数）、`read-file` 或其他副作用的宏自动旁路跨调用点缓存以保证卫生性与确定性，程序定义重载或变更时自动清空缓存。可通过 `calcit --macro-metrics` 观测缓存命中统计。

## 5. 编译期内容内嵌（`include-text` 与 `include-bytes`）

`include-text` 与 `include-bytes` 是编译期受控特殊形式（类似 Rust 的 `include_str!` / `include_bytes!`），在预处理阶段将项目根目录下的相对路径文件直接展开为静态字面量：

- `(include-text |relative/path.txt)`：按 UTF-8 读取文件并展开为静态 `String` 字面量；文件非有效 UTF-8 或无法读取时报 `E_INCLUDE_FILE_READ`。
- `(include-bytes |relative/path.bin)`：按原始字节读取文件并展开为静态 `Buffer` 字面量；文件不存在或无法读取时报 `E_INCLUDE_FILE_READ`。
- **路径契约**：路径参数接收相对项目根目录的静态字符串字面量，在预处理期完成路径校验与文件读取（非法路径报 `E_INCLUDE_PATH_INVALID`）。
- **全后端零运行期 IO**：两者在预处理期即展开为普通 `String` / `Buffer` 字面量，生成结果可直接运行在 **Native (`TypedProgram`)**、**Typed Core JS** 与 **Perceus WASM/WASI** 上，无需运行期文件系统权限或宿主导入；同时编译器会记录所有被内嵌的文件路径，watch 模式修改内嵌文件时自动失效缓存并重新编译。

```cirru.no-check
defn load-embedded-assets ()
  let
      greeting $ include-text |assets/greeting.txt
      magic $ include-bytes |assets/magic.bin
    + (.len greeting) (&buffer:count magic)
```

## 6. CLI 展开调试

排查嵌套宏展开链时，用 `macroexpand` 或 `macroexpand-all` 配合 `format-to-cirru` 查看最终 AST：

```bash
calcit eval 'println $ format-to-cirru $ macroexpand-all $ quote $ let ((a 1) (b 2)) (&+ a b)'
```

## 限制

- 宏仅在编译预处理期作为确定性 AST 改写器运行，不允许在宏执行体中进行文件写入、环境/时钟读取、全局状态变更或宿主 FFI 调用。
- 仅用于包装固定值转换的简单逻辑请优先编写带类型签名的 `defn`，保留更直接的调用栈与错误信息。
- `include-text` 与 `include-bytes` 的路径参数必须是静态字符串字面量，不支持动态变量或运行时表达式（报 `E_INCLUDE_PATH_INVALID`）。
- `include-text` 与 `include-bytes` 不允许空路径、绝对路径或通过 `..` 与符号链接逃逸项目根目录（报 `E_INCLUDE_PATH_INVALID`）。
