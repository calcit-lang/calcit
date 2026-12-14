---
title: "Structs"
summary: "Calcit 名义结构体：字段声明、默认值、Option 自动包装、泛型约束、let{} 解构与编译期下标优化"
scope: "core"
kind: "reference"
category: "features"
aliases:
  - "struct type"
  - "field access"
  - "struct fields"
  - "结构体"
id: core/features/structs
parent: core/features
---

# Structs（名义结构体）

`defstruct` 在命名空间顶层定义固定字段的名义数据类型（非顶层局部 `defstruct` / `impl-traits` 已在 `0.63.0` 禁止并报 `E_LOCAL_NOMINAL_FORBIDDEN`）。当结构体类型在编译期已知时，字段读取 `(:field s)` 与批量更新 `struct-with` 会自动降级为 $O(1)$ 索引操作。

## 快速速查 (Quick Recipes)

- **定义**：`defstruct User (:id Number) (:name String) (:role Tag :member)`
- **构造**：`User :id 1 :name |Ada`
- **读取与解构**：`(:name u)`、`u.:name`（名义 Struct 与 `defexternal` 可用；普通 `Map` 与动态接收者上的 `.:field` 已在 `0.63.0` 移除并报 `E_REMOVED_TAG_ACCESS`）、`let{} (id name) u ...`
- **不可变更新**：`assoc u :name |Lin`、`struct-with u (:name |Lin) (:role :admin)`、受检动态更新 `try-struct-assoc`
- **边界转换与分支**：`struct-match v ...`、`try-struct->map`（`(:open :decode)` FFI 边界）、顶层 `(:impls TraitA)` + `defimpl User TraitA ...`

## 1. 字段声明、默认值与 `Option` 自动包装

字段格式为 `(:name Type [literal-default])`。声明为 `Option<T>` 的字段在构造时可省略（自动填入 `None`）；当字段为具体类型 `Option<T>` 且实参为具体 `T` 值（排除泛型 `Option<T>` 字段、以及 `Dynamic` 与 `Nil` 实参）时，构造器会自动包装为 `Some`；泛型 `Option<T>` 字段请显式传入 `Some v` 或 `None`：

```cirru
defstruct ServerCfg (:host String) (:port Number 8080) (:tls? Bool false)
  :token $ Option String
  :origins (List String) ([])

defstruct OptBox (:generics T)
  :item $ Option T

let
    c1 $ ServerCfg :host |127.0.0.1
    c2 $ ServerCfg :host |0.0.0.0 :port 443 :tls? true :token |sec-key
    b1 $ OptBox :item $ Some |hello
  assert= 8080 $ :port c1
  assert= None $ :token c1
  assert= ([]) (:origins c1)
  assert= (Some |sec-key) (:token c2)
  assert= (Some |hello) (:item b1)
```

> 默认值仅限字面量（数字、字符串、Tag、Bool 及空容器 `([])`、`({})`、`(#{})`）。`Option` 自动包装仅发生在构造处，`assoc` 与普通函数传参不做隐式包装。

## 2. 泛型结构体与 `:where` 约束

使用 `(:generics T ...)` 与可选 `(:where (T Trait) ...)` 在数据定义层约束类型参数：

```cirru
defstruct Boxed (:generics T)
  :where $ T Debug
  :value T
  :version Number 1

let
    unbox $ fn (b)
      hint-fn $ Fn (Boxed T) (-> T) (:generics T)
      :value b
    b1 $ Boxed :value :ready
  assert-type b1 $ Boxed Tag
  assert= :ready $ unbox b1
  assert= |:ready $
    :value b1
    , .debug
```

## 3. 字段读取、`let{}` 解构与批量更新（`struct-with`）

静态已知结构体直接用 `(:field val)` 或 `let{}` 读取（拼错字段名在检查期报 `E_UNKNOWN_STRUCT_FIELD`，不使用返回 `Option` 的 `get`）：

```cirru
defstruct Account (:id Number) (:owner String) (:balance Number)

let
    acc0 $ Account :id 10 :owner |Ada :balance 100
    acc1 $ struct-with acc0 (:balance 250) (:owner |Ada-L)
  let{} (id owner balance) acc1 (assert= 10 id) (assert= |Ada-L owner) (assert= 250 balance)
```

## 4. `struct-match` 与来源身份窄化（`&struct:matches?`）

顶层 `defstruct` 以完整 `namespace/definition` 作为名义身份（跨命名空间同名结构体互不等价；热重载未改变字段布局时保持身份一致）。对顶层非泛型结构体使用 `struct-match` 或 `&struct:matches?` 后可直接安全读取其声明字段：

```cirru
let
    extract-path $ fn (v)
      hint-fn $ Fn Struct $ -> String
      struct-match v
        FsPath p $ :value p
        _ _ |unknown
    read-checked $ fn (v)
      hint-fn $ Fn Struct $ -> String
      if (&struct:matches? v FsPath) (:value v) (raise |not-FsPath)
    sample $ FsPath :value |calcit.cirru
  assert= |calcit.cirru $ extract-path sample
  assert= |calcit.cirru $ read-checked sample
  assert= :FsPath $ &struct:get-name sample
```

## 5. 参数位置 `{}` 字面量改写与 Trait 实现

当目标函数参数静态声明为具名 `Struct` 时，调用处传入 Tag 键 `{}` 字面量会在编译期自动改写为该结构体构造；Trait 能力统一在顶层通过 `(:impls ...)` 挂载：

```cirru.no-check
defstruct Point (:x Number) (:y Number) (:impls Show)

defimpl Point Show $ .show $ fn (self)
  str "|(" (:x self) "|, " (:y self) "|)"

defn manhattan (p)
  hint-fn $ Fn Point $ -> Number
  &+ (:x p) (:y p)

; "自动改写为" $ Point :x 3 :y 4

manhattan $ {} (:x 3) (:y 4)
```

## 编译期优化与限制

- **索引降级**：类型已知时，`(:f s)` 编译为 `&struct:nth s idx`，`struct-with` 编译为 `&struct:with-at`，跳过运行期字段名二分查找。
- **受检边界接口**：在 Native `(:open :decode)` FFI 边界接收 wire Struct 时，使用 `try-struct->map`（非抛错返回 `Option (Map Tag Dynamic)`）配合 `decode-map-as` 替代已移除的 `struct?`；对需按运行期字段名更新的受检场景使用 `try-struct-assoc`（返回 `Result`）。
- **无公开位置索引**：`Struct` 不提供公开 `.nth` 方法（字段物理顺序不属于跨后端公开契约）。
- **顶层声明与淘汰写法**：`defstruct` 与 `defimpl` 必须位于命名空间顶层，函数体内局部声明报 `E_LOCAL_NOMINAL_FORBIDDEN`；匿名 `%{} _` 报 `E_LEGACY_DYNAMIC_STYLE`；`struct?` 已在 `0.62.0` 移除（`E_REMOVED_CORE_FUNCTION`）。
