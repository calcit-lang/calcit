---
title: "Strict Nil 迁移指南"
summary: "消除隐式缺失值与遗留 Optional 语法的默认严格检查诊断与替代方案"
scope: "core"
kind: "guide"
category: "run"
aliases:
  - "strict nil"
  - "nil migration"
  - "optional migration"
---

# Strict Nil 迁移指南

Calcit 默认开启全量严格缺失值检查（旧 `--compat-types` 与 `--strict-types` 开关均已移除），编译期直接阻断业务代码中静默制造 `nil` 的遗留写法。

## 诊断码与标准迁移对照

| 诊断码 / 已移除入口 | 被拒绝写法 | 现行标准写法 |
| --- | --- | --- |
| `E_NIL_TYPE_FORBIDDEN` | 用户代码在 `:schema`、`deftype`、`defstruct`/`defenum`/`defunion`/`deftrait`、`assert-type`、`unsafe-coerce`、`hint-fn` 或解码目标中写 `Nil` / `:nil` | 缺失值统一使用 `Option T`，无返回值使用 `Unit`，JS 可空边界使用 `JsNullish T`（数据字面量 `:nil` Tag 与枚举变体名不受影响） |
| `E_NIL_LITERAL_FORBIDDEN` | 普通用户表达式（`let`、`if`、返回值、集合元素、实参）直接写裸 `nil` 字面量 | 缺失值改用 `None`，无返回值改用 `&unit`；确属 JS/宿主/反射边界的函数显式标注 `:features :js-ffi`、`(:open :host)` 或 `(:open :reflect)`（注意：`--static-core` 模式下该边界豁免关闭，裸 `nil` 仍一律报错） |
| `E_LEGACY_NIL_USAGE` | 普通用户代码直接调用 `nil->option` | Calcit 内部直接构造 `Some` / `None`；JS FFI 边界优先改用 `js-nullish->option`（`nil->option` 仅保留给 `:features :js-ffi`、`(:open :host)`、`(:open :decode)` 或 `(:open :reflect)` 边界函数，且 `--static-core` 模式下该豁免关闭） |
| `E_LEGACY_OPTIONAL_PARAM` | `defn f (a ? b) ...` | 移除 `?`，末尾可选参数声明为 `Option T`（省略调用实参时自动补 `None`） |
| `E_LEGACY_OPTIONAL_TYPE` | schema 或字段中写 `Optional T` / `:optional` | Calcit 缺失值统一用 `Option T`，JS 宿主可空边界用 `JsNullish T` |
| `E_PARTIAL_STRUCT_NIL_FILL` | `%{}? User ...` / `&%{}?` | 使用直接构造器 `User :name \|Ada`（可缺失字段声明为 `Option T`） |
| `E_NIL_FOR_UNIT` | 声明返回 `Unit` 的函数尾表达式返回 `nil` | 返回显式 `&unit`（或以本身返回 `Unit` 的副作用语句结尾） |
| `E_IMPLICIT_NIL_BRANCH` | 无 `else` 的 `if`/`when` 或 `if c v nil` 作为值使用 | 显式返回 `Some v` / `None`，或补全同类型 `else` 默认值 |
| 旧 `map-kv` / `.map-kv` | 靠回调返回 `nil` 丢弃字典项 | 改用 `filter-map-kv` 返回 `MapEntryDecision :keep k v` 或 `:drop` |

```cirru
let
    greet $ fn (name-opt)
      hint-fn $ Fn (Option String) (-> String)
      str "|Hello, " $ .unwrap-or name-opt |Guest
  assert= "|Hello, Ada" $ greet $ Some |Ada
  assert= "|Hello, Guest" $ greet None
```

> 自 `0.64.0` 起，用户命名空间中禁止 `Nil`/`:nil` 类型注解，裸 `nil` 字面量仅保留给显式标注 `:features :js-ffi`、`(:open :host)`、`(:open :reflect)` 的边界函数、`quote nil` 以及 Cirru EDN 数据交换（在 `--static-core` 模式下，裸 `nil` 与 `nil->option` 的边界豁免均关闭）；`calcit.core` 内部实现不受影响。详细版本迁移步骤见 [升级手册](upgrade.md)。
