---
title: "Cirru Syntax Essentials"
summary: "Cirru/Calcit 语法基础：AST 嵌套、$ 和 ,、字符串、集合构造、CLI quote 边界与高频语义陷阱"
scope: "core"
kind: "reference"
category: "syntax"
aliases:
  - "cirru syntax"
  - "cirru ast"
  - "dollar operator"
  - "comma operator"
  - "string literals"
  - "quote code data boundary"
  - "empty collection constructor"
  - "语法基础"
entry_for:
  - "calcit cirru parse"
  - "calcit cirru format"
---

# Cirru 语法精要 (Cirru Syntax Essentials)

Cirru 用 **2 空格缩进** 构造语法树（AST 仅由字符串叶子与嵌套数组组成，严禁使用 Tab）。

## 1. 行即调用列表，括号仅用于行内子表达式

每一行默认就是一个列表调用，首元素是操作符；行外再套一层括号会产生**多余调用层**：

```text
defn add (a b)    => ["defn", "add", ["a", "b"], ["&+", "a", "b"]]
  &+ a b

range 3           => ["range", "3"]        ; 正确：调用 range
(range 3)         => [["range", "3"]]      ; 错误：把返回值再当函数调用
```

## 2. `$`（同行右结合单子列表）与 `,`（行首拼接叶子）

- `$` 将同行右侧整体打包为一个子列表（右结合），**不要**紧跟在已有括号前（`x $ (f a)` 会多套一层调用）。
- `,` 放在缩进行行首，将该行元素直接拼入父列表，避免独立返回值被当成无参函数调用。

```cirru
let
    pick-or-zero $ the (Fn Bool Number $ -> Number)
      fn (flag x)
        if flag x 0
    keep-self $ the (Fn Number $ -> Number)
      fn (v)
        , v
  assert= 9 $ pick-or-zero true $ &+ 4 5
  assert= 9 $ keep-self 9
```

## 3. 字符串字面量（强制 `|` 前缀）、Tag 与 Symbol

双引号仅用于在含空格时包裹单个词法 token，**决定字符串类型的是前导 `|`**（`"hello"` 仍是符号 `hello`！）：

```cirru
let
    short-str |hello
    spaced-str "|hello calcit\nline 2"
    field-tag :status
    code-sym 'app.main/run
  assert= 5 $ short-str .len
  assert= true $ spaced-str .includes? "|line 2"
  assert= :status field-tag
  assert= 'app.main/run code-sym
```

## 4. 集合构造符是函数而非定界符

`[]`、`{}`、`#{}` 本身是构造函数符号；作为同行参数传递空集合时必须写 `([])`、`({})`、`(#{})` 或先在 `let` 中绑定：

```cirru
let
    xs $ [] 1 2 3
    doubled $ foldl xs ([])
      fn (acc item)
        append acc $ &* item 2
  assert= ([] 2 4 6) doubled
```

注意 Calcit 集合高阶函数采用 **集合在前（collection-first）** 参数顺序：`map xs f`、`filter xs pred`、`foldl xs init f`。

## 5. 函数参数保持纯结构，类型写在签名上

参数列表内不内联类型标注；顶层 Snapshot 定义通过 `:schema` 声明签名，受调用上下文约束的高阶回调自动双向推断省略标注，独立局部闭包或异步函数使用 `(the (Fn ...) $ fn (x) ...)` / `(the Async $ fn () ...)`（旧 `fn-type` 仅作兼容保留、计划退役）：

```cirru
let
    square $ the (Fn Number $ -> Number)
      fn (n) (&* n n)
    add $ the (Fn Number Number $ -> Number)
      fn (a b) (&+ a b)
  assert= 25 $ square 5
  assert= 7 $ add 3 4
```

顶层 `:schema` 元数据写法：

```cirru.no-check
; CodeEntry :schema "字段保留外层" quote

quote $ Fn Number Number $ -> Number
```

## 6. 模式匹配（`match`）、条件分支（`cond`）与解构

- **`match`**：统一处理名义枚举、联合类型、嵌套模式、守卫条件 `(:when guard)` 与单值字面量（`:tag`、`|str`、`number`、`bool`、`_`）分派；单值等值判断一律写 `match`，不要写 `cond (= x ...)`。
- **`cond`**：仅用于多谓词或区间类布尔条件，且以 `true <fallback>` 结尾。
- **结构化解构**：`let` 与 `fn` 参数直接支持 `([] a b)`（`Tuple` / `List`）与 `({} field1 field2)`（名义 `Struct`）解构。

```cirru
defstruct Point (:x Number) (:y Number)

let
    ({} x y) (Point :x 3 :y 4)
    label $ match :ok
      :ok |ready
      _ |other
    band $ cond
        >= (&+ x y) 10
        , :high
      true :normal
  assert= |ready label
  assert= :normal band
```

## 7. 准引用与宏模板（`quasiquote` / `~` / `~@`）

```cirru.no-check
defmacro unless (cond-expr & body)
  quasiquote $ if ~cond-expr &unit $ do ~@body
```

## 8. CLI 编辑与 JSON AST 边界

- `calcit edit` / `calcit tree` 的 Cirru 代码输入使用单包裹 `quote` 作为代码与数据边界：
  - 符号叶子：`quote new-name`
  - 含空格字符串：`quote "|hello world"`
  - 复合表达式：`quote $ println |hello`
  - 空列表 / 空字典：`quote $ []` / `quote $ {}`
- JSON AST 输入必须全由数组和字符串组成（数字也写字符串，如 `["&+", "1", "2"]`，不能包含 JSON `{}` 对象）。
- `calcit cirru parse -e --validate '<expr>'` 只验证词法与树形，语义和类型请用 `calcit --check-only` 验证。

## 常见误写 (Common Mistakes)

- 错误 `println "hello"` 或 `println hello` → 正确 `println |hello`（缺少 `|` 会变成符号）。
- 错误顶层 `(range 3)` → 正确 `range 3`（外层括号会触发二次调用）。
- 错误 `x $ (f a)` 或 `s0 $ (Store)` → 正确 `x $ f a` 或 `s0 (Store)`（`$` 与括号叠加会产生多余调用层）。
- 错误缩进裸返回 `x` → 正确 `, x`（缩进裸行会被求值为 `(x)` 调用）。
- 错误 `let (x 1) x` → 正确 `let ((x 1)) x` 或标准多行双层缩进绑定。
- 错误空集合实参 `foldl xs [] f` → 正确 `foldl xs ([]) f`（裸 `[]` 是函数本身）。
- 错误参数顺序 `map f xs` → 正确 `map xs f`（集合永远在第一个参数）。
- 错误行首 `$ a b` 或粘连 `a$b` → 正确 `a b` 与 `a $ b`（操作符两侧必须留空格）。
