---
title: "Traits"
summary: "Calcit 名义 Trait 系统：Self 签名、顶层 (:impls ...) 静态连贯实现、requires 继承与 (Dyn Trait) 存在类型"
scope: "core"
kind: "reference"
category: "features"
aliases:
  - "trait call"
  - "trait impl"
  - "assert-traits"
  - "dyn trait"
id: core/features/traits
parent: core/features
---

# Traits（名义特征与接口抽象）

Calcit 通过名义 `Trait` 描述跨类型共享的行为能力：编译期用 `:where` 做静态单态化约束，异构集合用对象安全的 `(Dyn Trait)` 装箱分发。

## 快速速查 (Quick Recipes)

- **定义 Trait**：`deftrait Render $ .render $ Fn Self (-> String)`
- **继承父 Trait**：`deftrait DetailedRender (requires Render) ...`
- **声明并实现**：`defstruct Card (:title String) (:impls Render)` + `defimpl Card Render ...`
- **消歧义调用**：`&trait-call Render :render card`
- **对象安全装箱**：`dyn:box card Render`（类型为 `(Dyn Render)`）

## 1. 内建核心值能力（`Eq` / `Compare` / `Hash` / `Debug` / `Show` / `Emptyable`）

核心集合算法通过 `:where` 静态约束元素能力（如 `distinct`/`group-by`/`&list:to-set` 要求 `Eq` + `Hash`，单参 `sort` 要求 `Compare`，`.empty` 保留原集合泛型 `Self`）：

```cirru
let
    tags $ sort $ [] :c :a :b
    uniq $ distinct $ [] 3 1 3 2
    empty-keep $ fn (xs)
      hint-fn $ Fn T (-> T) (:generics T)
        :where $ T Emptyable
      xs .empty
  assert= ([] :a :b :c) tags
  assert= ([] 3 1 2) uniq
  assert= -1 $ compare |alpha |beta
  assert= (hash :ok) (.hash :ok)
  assert= ([])
    empty-keep $ [] 10 20
```

- `Debug`（`.debug`）：内建标量、集合、`Struct`、`Enum` 默认具备，用于诊断日志。
- `Show`（`.show`）：仅在显式编写 `defimpl Type Show` 后可用，用于面向用户的格式化展示。
- 闭合 `defunion` 当所有成员均满足 `Debug`/`Eq`/`Hash` 时自动满足对应单值约束（如 `CirruNode`）。

## 2. 定义 Trait、接收者 `Self` 与 `requires` 继承

在 `deftrait` 与 `defimpl` 内联方法签名中，`Self` 直接代表当前实现类型（无需写 `:generics Self`）：

```cirru.no-check
deftrait Labeled $ .label $ Fn Self (-> String)

deftrait Scalable (requires Labeled)
  .scale $ Fn Self Number $ -> Self

defstruct Meter (:tag String) (:val Number) (:impls Labeled Scalable)

defimpl Meter Labeled $ .label $ fn (self) (:tag self)

defimpl Meter Scalable $ .scale $ fn (self factor)
  assoc self :val $ &* (:val self) factor
```

## 3. 顶层静态连贯规则与 `&trait-call` 消歧义

编译器仅在**类型定义所在命名空间**或 **Trait 定义所在命名空间**查找 `defimpl Type Trait`（孤儿规则），且全程序每个 `(Type, Trait)` 至多允许唯一实现（静态连贯，WASM 直接单态化分派）：

- 若同一类型实现的两个不同 Trait 含同名方法，裸调 `.method` 报 `E_AMBIGUOUS_TRAIT_METHOD`，须用 `&trait-call TraitA :method val` 显式指定来源。
- 对未实现目标 Trait 的具体类型（内建类型、静态连贯的 `defstruct`/`defenum`、`(Dyn Trait)`、带 `:where` 约束的泛型或闭合 `defunion`）调用 `&trait-call Trait :method val`，会在调用点直接报 `E_TRAIT_CALL_IMPL_MISSING`，并列出 Trait 名、方法名、接收者类型及该接收者已实现的 Trait 列表，而非延后暴露为返回类型未证明错误。
- Trait 名表示能力而非值类型，不能直接作参数类型（`Fn MyTrait ...` 报 `E_TRAIT_AS_TYPE`），须写 `:where (T MyTrait)` 或 `(Dyn MyTrait)`。

运行期能力断言与内省示例：

```cirru
let
    xs $ [] 10 20 30
    opt $ Some 42
  assert-traits xs calcit.core/Len calcit.core/Mappable
  assert= 3 $ xs .len
  assert= true $ any? (&enum:impls opt)
    fn (impl)
      match (impl-origin impl)
        (:some origin) (= origin Mappable)
        (:none) false
```

## 4. 对象安全存在类型：`(Dyn Trait)` 与 `dyn:box`

当列表或字段需同时容纳多种实现同一接口的不同类型时，使用 `(Dyn Trait)` + `dyn:box`（WASM 端编译为 16 字节 fat pointer + 闭集 `BrTable`，无 `CallIndirect` 开销）：

```cirru
let
    hetero $ [] (dyn:box 200 ToString) (dyn:box |ready ToString) (dyn:box false ToString)
    rendered $ map hetero $ fn (item) (.to-string item)
  assert= ([] |200 |ready |false) rendered
```

**对象安全条件（违反报 `E_TRAIT_NOT_OBJECT_SAFE`）**：非 `:ffi` Trait、无 `:field` 成员、每个方法具备固定参数个数、首参为裸 `Self`、其余参数与返回值不含 `Self`、无方法级额外泛型参数。

## 限制

- `deftrait` 当前仅声明方法签名，不支持默认方法体；子 Trait 不可重名覆盖父 Trait 成员。
- 旧式手写 `impl-traits`、`:foo` 方法键及 `defimpl :TagImpl :TagTrait` 均已退役。
