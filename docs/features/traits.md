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
- **关联类型**：`deftrait Container (:types Item) $ .first-item $ Fn Self (-> Self::Item)`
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
    empty-keep $ the
      Fn T (-> T) (:generics T)
        :where $ T Emptyable
      fn (xs) (xs .empty)
  assert= ([] :a :b :c) tags
  assert= ([] 3 1 2) uniq
  assert= -1 $ compare |alpha |beta
  assert= (hash :ok) (.hash :ok)
  assert= ([])
    empty-keep $ [] 10 20
```

- `Debug`（`.debug`）：内建标量、集合、`Struct`、`Enum` 默认具备，用于诊断日志。
- `Show`（`.show`）：仅在显式编写 `defimpl Type Show` 后可用，用于面向用户的格式化展示。
- `Len`（`.len`）与 `Countable`（`.count`）：`Len` 是 `List` / `Map` / `Set` / `Buffer` 等具体容器查询长度的首选特征（具体集合上的 `.count` 已在 0.31.0 退场）；`Countable` 作为通用可计数兼容特征保留，用于 `:where (T Countable)` 泛型约束、`(Dyn Countable)` 存在类型以及兼容 `String` / `Enum` 等可计数类型。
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
- 对未实现目标 Trait 的具体类型（内建类型、静态连贯的 `defstruct`/`defenum`、`(Dyn Trait)`、带 `:where` 约束的泛型或闭合 `defunion`）调用 `&trait-call Trait :method val`，会在调用点直接报 `E_MISSING_TRAIT_IMPL`，并列出 Trait 名、方法名、接收者类型及该接收者已实现的 Trait 列表，而非延后暴露为返回类型未证明错误。
- Trait 名表示能力而非值类型，不能直接作参数类型（`Fn MyTrait ...` 报 `E_INVALID_TRAIT_SCHEMA`），须写 `:where (T MyTrait)` 或 `(Dyn MyTrait)`。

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

**对象安全条件（违反报 `E_DYN_BOX_TYPE`）**：非 `:ffi` Trait、无 `:field` 成员、无关联类型（`:types`）、每个方法具备固定参数个数、首参为裸 `Self`、其余参数与返回值不含 `Self`、无方法级额外泛型参数。

## 5. 关联类型（Associated Types）

`deftrait` 支持通过 `(:types Name ...)` 声明关联类型，并在方法签名中以 `Self::Name` 引用；带 `:where` 约束的泛型函数可通过 `T::Name` 投影目标类型的关联类型：

```cirru.no-check
deftrait Container
  :types Item
  .first-item $ Fn Self (-> Self::Item)

defstruct IntBox (:value Number) (:impls Container)

defimpl IntBox Container
  :types (Item Number)
  .first-item $ fn (self) (:value self)

; :schema -> quote $ Fn T (-> T::Item) (:generics T) (:where (T Container))
defn take-first (c)
  .first-item c
```

- **实现绑定校验**：`defimpl` 必须通过 `(:types (Name Type) ...)` 为 Trait 声明的每个关联类型提供绑定；缺少绑定报 `E_INVALID_TRAIT_SCHEMA`，绑定了未声明的关联类型、参数个数不匹配或在 `deftrait`/`:where` 中投影不存在/参数个数不匹配的关联类型报 `E_INVALID_TRAIT_SCHEMA`。
- **轻量泛型关联类型（GAT）**：Trait 可在 `(:types ...)` 中声明带类型参数的关联类型（例如 `(:types Item (Mapped B))`），在方法或泛型函数签名中以 `(Self::Mapped B)` / `(C::Mapped B)` 投影；`defimpl` 中以 `((Mapped B) (List B))` 等形式绑定输出构造器。投影时会同时替换接收者自身泛型与 GAT 参数，在 Native、Typed-IR JS 与 Perceus WASM 上均于编译期完成单态化。
- **泛型容器与跨后端单态化**：泛型 `defstruct`（如 `defstruct Box (:generics T) (:value T) (:impls Container)`）可在 `defimpl` 中绑定 `(:types (Item T))`，调用点按具体实参实例化投影结果；Native、Typed-IR JS 与 Perceus WASM 均在编译期完成关联类型投影与单态化，无运行期开销。
- **内建核心集合关联类型 Trait（`Sequence` / `Lookup` / `Iterable` / `Filterable` / `Searchable` / `Updatable` / `Associable` / `Dissociable` / `Mappable`）**：
  - `Sequence` 声明 `(:types Item)` 以及 `.first` / `.last` / `.nth`（返回 `Option<Self::Item>`），内建实现覆盖 `List<T>`（`Item = T`）、`String`（`Item = String`）与 `Enum`（`Item = Dynamic`）；核心门面 `first` / `last` / `nth` 直接以 `:where (T Sequence)` + `Option<T::Item>` 表达类型契约，并支持自定义 `defstruct` 实现。
  - `Lookup` 声明 `(:types Key Value)` 以及 `.get`（`Fn Self Self::Key (-> (Option Self::Value))`），内建实现覆盖 `Map<K, V>`（`Key = K`、`Value = V`）、`List<T>`（`Key = Number`、`Value = T`）、`String`（`Key = Number`、`Value = String`）与 `Enum`（`Key = Number`、`Value = Dynamic`）；核心门面 `get` 直接以 `:where (T Lookup)` + `T::Key` / `T::Value` 表达查询契约，并支持自定义 `defstruct` 实现。
  - `Iterable` 声明 `(:types Item)` 以及 `.any?` / `.every?` / `.each`，内建实现覆盖 `List<T>`（`Item = T`）、`Set<T>`（`Item = T`）与 `Map<K, V>`（`Item = Tuple K V`）；核心门面 `any?` / `every?` / `each` 直接以 `:where (T Iterable)` + `T::Item` 表达类型契约，并支持自定义 `defstruct` 实现。
  - `Filterable` 声明 `(:types Item Output)` 以及 `.filter`（`Fn Self (Fn Self::Item (-> Bool) (:features :pass)) (-> Self::Output)`），内建实现覆盖 `List<T>`（`Item = T`、`Output = List T`）、`Set<T>`（`Item = T`、`Output = Set T`）、`Map<K, V>`（`Item = Tuple K V`、`Output = Map K V`）以及同质 `Tuple`（`Output = List T`）；核心门面 `filter` 直接以 `:where (T Filterable)` + `T::Item` / `T::Output` 表达过滤契约，并支持自定义 `defstruct` 实现。
  - `Searchable` 声明 `(:types Member)` 以及 `.includes?`（`Fn Self Self::Member (-> Bool)`），内建实现覆盖 `List<T>`（`Member = T`）、`Set<T>`（`Member = T`）、`Map<K, V>`（`Member = V`）与 `String`（`Member = String`）；核心门面 `includes?` 直接以 `:where (T Searchable)` + `T::Member` 表达成员/子串检索契约，并支持自定义 `defstruct` 实现。
  - `Updatable` 声明 `(:types Key Value)` 以及 `.update`（`Fn Self Self::Key (Fn Self::Value (-> Self::Value) (:features :pass)) (-> Self)`），内建实现覆盖 `Map<K, V>`（`Key = K`、`Value = V`）、`List<T>`（`Key = Number`、`Value = T`）、同质 `Tuple` 与 `Enum`（`Key = Number`、`Value = Dynamic`）；核心门面 `update` 直接以 `:where (T Updatable)` + `T::Key` / `T::Value` 表达函数式键位变换契约（返回更新后的新集合，原值保持不变），并支持自定义 `defstruct` 实现与普通 `Struct` 的字面量字段直接更新。
  - `Associable` 声明 `(:types Key Value)` 以及 `.assoc`（`Fn Self Self::Key Self::Value (-> Self)`），内建实现覆盖 `Map<K, V>`（`Key = K`、`Value = V`）、`List<T>`（`Key = Number`、`Value = T`）、同质 `Tuple` 与 `Enum`（`Key = Number`、`Value = Dynamic`）；核心门面 `assoc` 直接以 `:where (T Associable)` + `T::Key` / `T::Value` 表达函数式键位写入契约，并支持自定义 `defstruct` 实现与普通 `Struct` 的字面量字段直接写入。
  - `Dissociable` 声明 `(:types Key)` 以及 `.dissoc`（`Fn Self Self::Key (-> Self)`），内建实现覆盖 `Map<K, V>`（`Key = K`）、`List<T>`（`Key = Number`）与同质 `Tuple`；核心门面 `dissoc` 直接以 `:where (T Dissociable)` + `T::Key` 表达函数式键位移除契约，并支持自定义 `defstruct` 实现。
  - `Mappable` 声明 `(:types Item (Mapped B))` 以及 `.map`（`Fn Self (Fn Self::Item (-> B) (:features :pass)) (-> (Self::Mapped B)) (:generics B)`），内建实现覆盖 `List<T>`（`Item = T`、`Mapped<B> = List<B>`）、`Set<T>`（`Item = T`、`Mapped<B> = Set<B>`）、`Option<T>`（`Item = T`、`Mapped<B> = Option<B>`）、`Result<T, E>`（`Item = T`、`Mapped<B> = Result<B, E>`）与 `Map<K, V>`；核心门面 `map` 直接以 `:where (C Mappable)` + `C::Item` / `(C::Mapped B)` 表达容器映射契约（无需返回 `Dynamic`），并支持自定义泛型 `defstruct` 实现。

```cirru
let
    head-of $ the
      Fn T (-> (Option T::Item)) (:generics T)
        :where $ T Sequence
      fn (seq) (first seq)
    fetch $ the
      Fn T T::Key (-> (Option T::Value)) (:generics T)
        :where $ T Lookup
      fn (coll k) (.get coll k)
  assert= (Some 10) (head-of ([] 10 20 30))
  assert= (Some |h) (head-of |hello)
  assert= (Some 42) (fetch ({} (:a 42)) :a)
  assert= (Some 20) (fetch ([] 10 20 30) 1)
```

## 限制

- `deftrait` 当前仅声明方法签名，不支持默认方法体；子 Trait 不可重名覆盖父 Trait 成员。
- 旧式手写 `impl-traits`、`:foo` 方法键及 `defimpl :TagImpl :TagTrait` 均已退役。
