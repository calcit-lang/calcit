---
title: "Polymorphism"
summary: "Calcit 多态设计选型：泛型 :where 约束、Enum 代数分支、(Dyn Trait) 异构集合、Option/Result 管道与函数组合"
scope: "core"
kind: "guide"
category: "features"
aliases:
  - "trait dispatch"
  - "method dispatch"
  - "impl-traits"
  - "多态"
entry_for:
  - "impl-traits"
  - "trait-call"
  - "assert-traits"
---

# 多态与抽象选型指南 (Polymorphism)

Calcit 不采用类继承，而是按**集合是否封闭**与**编译期是否同构**提供三种静态多态机制，外加统一的容器/函数链式组合。

## 1. 多态机制选型矩阵

| 场景需求 | 推荐方案 | 典型写法 | 运行期成本与跨端性 |
| --- | --- | --- | --- |
| **有限固定变体集合** | `defenum` / `defunion` + `match` | `match state ((:paid n) ...) ...` | 编译期穷尽检查，三端零虚表 |
| **同构泛型能力复用** | `:generics` + `:where` Trait 约束 | `Fn (List T) (-> String) (:generics T) (:where (T Debug))` | 静态解析与单态化，三端通用 |
| **开放异构组件列表** | 对象安全 `(Dyn Trait)` + `dyn:box` | `List (Dyn ToString)` | Native/JS vtable；WASM 闭集 `BrTable` |
| **反射族辅助函数** | 族约束 `AnyStruct` | `Fn T (-> T) (:generics T) (:where (T AnyStruct))` | 保留调用方具体名义类型 |

## 2. 泛型 `:where` 约束保留输入输出关系

不要用 `Fn Dynamic (-> Dynamic)` 表达通用函数——使用类型变量与 `:where` 才能让返回类型与容器元素保持精确推导：

```cirru
let
    format-pair $ fn (a b)
      fn-type $ Fn T U (-> String) (:generics T U)
        :where (T Debug) (U Debug)
      str (a .debug) "| -> " $ b .debug
    keep-max $ fn (left right)
      fn-type $ Fn T T (-> T) (:generics T)
        :where $ T Compare
      if
        >= (compare left right) 0
        , left right
  assert= "|:id -> 42" $ format-pair :id 42
  assert= 99 $ keep-max 12 99
  assert= |zoo $ keep-max |ant |zoo
```

## 3. `Option<T>`、`Result<T, E>` 与 `->` 方法管道

查询与解析接口统一返回名义 `Option` 或 `Result`，通过 `->` 串联 `.map`、`.and-then`、`.map-err`、`.unwrap-or` 等接收者方法，杜绝裸 `nil` 判空（对 `Option` 调用 `nil?` 报 `E_NIL_LITERAL_FORBIDDEN`）：

```cirru
let
    parse-positive $ the
      Fn String $ -> (Result Number String)
      fn (raw)
        -> (.parse-float raw)
          .and-then $ fn (n)
            if (> n 0) (Result :ok n) (Result :err |must-be-positive)
    doubled $ -> (parse-positive |12.5)
      .map $ fn (x) (&* x 2)
    fallback $ -> (find ([] 2 4 6) $ fn (x) (> x 10))
      .unwrap-or 0
  assert= (Result :ok 25) doubled
  assert= (Result :err |must-be-positive) (parse-positive |-3)
  assert= 0 fallback
```

## 4. `Foldable` Trait 与统一 `.foldl` 归约

`Foldable` 定义关联类型 `Item` 与左折叠方法 `.foldl (coll acc f)`，内建实现覆盖 `List<T>`（`Item = T`）、`Set<T>`（`Item = T`）、`Map<K, V>`（`Item = Tuple K V`）与 `Option<T>`（`Item = T`）。借助 `:where (T Foldable)`，同一个泛型归约函数可以直接作用于列表、集合、映射与 `Option`：

```cirru
let
    count-items $ fn (coll)
      fn-type $ Fn T (-> Number) (:generics T)
        :where $ T Foldable
      coll .foldl 0 $ fn (acc _item) (&+ acc 1)
    total $ -> ([] 1 2 3 4)
      .filter $ fn (n) (> n 1)
      .foldl 0 $ fn (acc x) (&+ acc x)
    opt-sum $ (Some 7) .foldl 3 $ fn (acc x) (&+ acc x)
    set-sum $ (#{} 2 4 6) .foldl 0 $ fn (acc x) (&+ acc x)
    map-sum $ ({} (:a 10) (:b 20)) .foldl 0 $ fn (acc entry)
      let[] (_k v) entry (&+ acc v)
  assert= 9 total
  assert= 10 opt-sum
  assert= 12 set-sum
  assert= 30 map-sum
  assert= 3 $ count-items (#{} :a :b :c)
  assert= 1 $ count-items (Some 99)
  assert= 0 $ count-items (the (Option Number) None)
```

## 5. 一元函数组合（`.map` / `.bind` / `.apply`）

在 Native 与 JS 目标上，一元函数自身也实现了保持完整签名的惰性组合方法：

- `f .map g`：返回 `fn (x) -> f(g(x))`
- `m .bind f`：返回 `fn (x) -> f(m(x), x)`
- `f .apply g`：返回 `fn (x) -> g(x, f(x))`

```cirru
let
    double $ fn (x)
      fn-type $ Fn Number $ -> Number
      &* x 2
    inc1 $ fn (x)
      fn-type $ Fn Number $ -> Number
      &+ x 1
    sub $ fn (a b)
      fn-type $ Fn Number Number $ -> Number
      &- a b
    composed $ double .map inc1
    bound $ double .bind sub
    applied $ double .apply sub
  assert= 8 $ composed 3
  assert= 3 $ bound 3
  assert= -3 $ applied 3
```

## 6. 静态类型覆盖率审计命令

迁移遗留动态分派或检查未收窄槽位时，直接运行只读静态分析：

```bash
calcit analyze weak-types --only coverage --summary-only
calcit analyze weak-types --only dynamic-method,schema-dynamic --ns-prefix app.
```

## 限制

- 函数接收者的 `.map` / `.bind` / `.apply` 动态返回新闭包，当前仅支持 Native 与 JS，不支持 WASI。
