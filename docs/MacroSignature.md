---
title: "MacroSignature 阶段感知宏签名"
summary: "Calcit 编译期宏签名规范：语法输入契约、展开契约与编译期能力门禁"
scope: "core"
kind: "spec"
category: "features"
aliases:
  - "macro signature"
  - "defmacro schema"
  - "macro capabilities"
---

# 阶段感知宏签名 (MacroSignature)

Calcit 宏分两阶段执行：输入是未求值的 Cirru 语法树，输出在展开后进入预处理与静态类型检查。所有 `defmacro` 都必须在 Snapshot `:schema` 中声明严格的 `Macro` 签名（省略或旧整块 `Dynamic` 签名会在加载期报错）。

## 1. 精简 `Macro` 签名语法

```cirru
quote $ Macro SyntaxSymbol (Expr T) (& Syntax)
  -> $ Expr T
  :optional SyntaxList
  :generics T
```

| 契约位置 | 允许类型 | 语义说明 |
| --- | --- | --- |
| **输入参数** | `Syntax`、`SyntaxSymbol`、`SyntaxList`、`Expr T` | `SyntaxSymbol`/`SyntaxList` 校验原始 AST 形状；`Expr T` 在调用处参与类型绑定与校验 |
| **可选与变长输入** | `:optional ...`、`(& Syntax)` | 宏体内接收变长参数为语法列表 |
| **展开结果 `(-> ...)`** | `Expr T`、`Definition T`、`Declarations` | 分别约束展开为普通表达式、单个顶层定义或一组定义声明 |

结构性绑定宏（如 `let` 风格）若展开体类型取决于用户代码，应精确声明输入语法形状并将展开结果标为 `Expr Dynamic`：

```cirru
quote $ Macro SyntaxList (& Syntax)
  -> $ Expr Dynamic
```

## 2. 编译期能力声明（`:capabilities`）

严格宏默认必须**纯函数展开**。若宏在展开求值期间确需读取目标平台信息或输出编译期调试日志，必须在签名中显式声明 `:capabilities`（注意：仅将 `println` 或 `get-env` 放进 `quasiquote` 生成运行期代码属于纯语法构造，无需编译期能力）：

```cirru
quote $ Macro
  -> $ Expr String
  :capabilities :platform-read :log
```

- **允许显式开启的编译期能力**：仅 `:platform-read`（`&get-os`、`&get-calcit-backend`、`&get-calcit-running-mode`）与 `:log`（编译期 `println` / `eprintln` / `echo`）；开启后不进入纯宏展开缓存。
- **严禁在宏展开期声明或执行的能力**：`:env-read`、`:fs-read`、`:clock-read`、`:mutable-state`、`:dynamic-eval`、`:fs-write`、`:process`、`:host-ffi`（声明或通过辅助函数间接调用均报 `E_MACRO_CAPABILITY`；编译期静态资源统一使用 `include-text` / `include-bytes`）。
- **调用点前置校验与调用点缓存**：宏调用在求值宏体前先按 `MacroSignature` 与 `defmacro` 参数表校验实参数量（`E_MACRO_CONTRACT`）、`SyntaxSymbol`/`SyntaxList` 形状（`E_MACRO_CONTRACT`）与 `Expr T` 类型（`E_MACRO_CONTRACT`）；`CalcitMacro` 在定义构造期预算纯度与签名摘要，未声明 `:capabilities` 的纯宏在 watch 增量编译下按调用点缓存展开结果，并在定义变更或重载时自动失效。

## 3. 审计与查询命令

```bash
calcit query schema calcit.core/let
calcit query context calcit.core/let --format edn
```
