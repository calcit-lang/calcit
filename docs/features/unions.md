---
title: "Unions (defunion)"
summary: "受限的无标签 union：用 defunion 声明“几种已知类型之一”，只能用 match 类型模式拆解"
scope: "core"
kind: "reference"
category: "features"
aliases:
  - "defunion"
  - "union"
  - "untagged union"
id: core/features/unions
parent: core/features
---

# Unions (defunion)

`defunion` 给已有的“几种已知类型之一”的数据加一个可检查的闭合边界。union 值在运行时没有包装，`CssValue` 的值就是一个 String 或一个 Number。它本身没有自己的方法，直接调用 `.method` 须先用 `match` 的类型模式拆解；当闭合 `defunion` 的全部成员都满足 `Debug`、`Eq`、`Hash` 等单值或结构等价 trait 时，该 union 类型也会自动满足相应的泛型 `:where` 约束（例如递归 union `CirruNode` 满足 `Debug`、`Eq`、`Hash`，可直接传入 `hash`、`distinct`、`frequencies`、`group-by`、`index-of`），而要求两个操作数具备同一具体类型的二元 trait（例如 `Compare`）不跨变体传播，`compare` 与单参数 `sort` 仍须先通过 `match` 拆解或改用双参数 `(sort xs cmp)`。

需要给变体起名字或带多个字段时，用 [Enums](enums.md)。

## 快速示例

- **定义**：`defunion CssValue String Number`
- **标注**：`:schema $ quote $ Fn CssValue (-> String)` 或 `(the (Fn CssValue (-> String)) $ fn (v) ...)`
- **拆解**：`match v ((String s) s) ((Number n) (str n |px))`

## 定义

`defunion` 只能写成具名顶层定义（函数体内局部 `defunion` 报 `E_STATIC_CORE_BOUNDARY`），至少两个成员：

```cirru.no-check
defstruct Point (:x Number) (:y Number)
defenum Shape (:circle Number) (:square Number)

defunion CssValue String Number
defunion Geo Point Shape String
defunion Label String Point
```

成员和 `defstruct` 字段一样直接写类型，带参数的复合类型也不写 quote，例如 `defunion Cells String (List Number)`。旧写法 `'String`、`quote $ List Number` 仍可使用，`calcit edit format` 会改为不带 quote 的写法。表头是小写限定名（如 `app.lib/box`）的复合成员与函数调用写法相同，仍写 `quote $ …`。

成员可以是：

- 内置值类型：`Bool`、`Number`、`String`、`Tag`、`Symbol`、`Buffer`、`CirruQuote`；
- 写全元素类型的容器与函数：`List Number`、`Map Tag String`、`Set Tag`、`Ref Number`、`Fn Number (-> String)`、Tuple；
- 具名 struct、具名 enum；
- core 的 `Option U`，用来表示“这个位置的值可以缺失”，例如可选的子节点；
- 具名 external-object 宿主 trait（`defexternal` 或带 `:ffi {:kind :external-object}` 的 `deftrait`），用于表达“Calcit 值或 JS 宿主对象”，例如 `defunion UploadFile String js-ffi.browser/BlobHost`；
- `FfiResource`，用于表达“Calcit 值或原生受管理 FFI 资源租约”（如 `defunion PatternHandle String FfiResource`）；一个 union 里至多一个 `FfiResource` 成员，运行时仅匹配真正的 `FfiResource` 租约，普通非受管理 `AnyRef` 不会伪造匹配；
- 另一个 union，会被展开成它的成员。

Symbol 字面量 `'team-id` 推断为 `Symbol`，所以在 `defunion RouteSegment String Symbol Tag` 下，`[] |team 'team-id :id` 可以直接作为 `List RouteSegment` 传入，不需要运行时解码。

成员按运行时种类区分，每种种类至多出现一次：一个 union 里只能有一个 List（或 Tuple）成员、一个 Map 成员、一个 Fn 成员、一个 external-object 宿主 trait 成员（共享 `:js-object` 运行时种类），struct 和 enum 按定义区分。这样运行时只需浅层判断就能选出唯一成员。

下列成员会报 `E_UNION_CONTRACT`：

- 任何深度的 `Dynamic`，包括裸 `List`、`Map`、`Fn`，以及 `Map Tag Dynamic`；
- `Nil` / `Unit`、`Never`、数值细化类型；
- 类型变量：第一版 union 不带类型参数；
- 把自己直接列为成员，或者只经过其他 union 绕回自己，例如 `defunion A String A`；
- core 的 `Result`；
- 匿名 enum / struct、普通（非 external-object）trait、裸 `JsObject`；
- 两个运行时种类相同的成员（包括同一 union 或嵌套展开后的两个 external-object 宿主 trait）；
- 两个模式名相同的成员，例如来自不同命名空间的同名 struct。

这些规则在 `defunion` 声明处就会检查，即使还没有代码用到这个类型。

schema 里不能内联写 `Union A B`，会报 `E_UNION_CONTRACT`，必须先用 `defunion` 起名。

## 递归 union

union 可以在成员类型内部引用自己，用来描述树形数据：

```cirru.no-check
defunion Tree Number (List Tree)
defunion Json String Number Bool
  List Json
  Map String Json

; :schema -> quote $ Fn Tree (-> Number)
defn tree-total (t)
  match t
    (Number n) n
    (List xs) $ foldl xs 0 $ fn (acc x) (&+ acc (tree-total x))
```

- 自引用要放在 `List`、`Map`、`Set` 等容器的元素位置，或者成员 struct 的字段里（`defunion Doc String Section`，`Section` 的 `:children` 是 `List Doc`），这样每一层都有一个具体的值；
- 有期望类型时，`[] 1 ([] 2 3)` 这样的嵌套字面量直接按 `Tree` 检查；
- 运行时判断只看外层种类；受检解码（`parse-cirru-edn-as` 等）会逐层解码，错误给出出错的位置；
- 两个递归 union 之间也能比较：`Map Tag NumericTree` 可以传给 `Map Tag MixedTree`（`NumericTree` 的每个成员都在 `MixedTree` 里），反过来则报类型不匹配；
- 直接把自己当成员（`defunion A String A`）或者只经过其他 union 绕回自己，展开不会终止，报 `E_UNION_CONTRACT`。

struct 字段同样可以引用自己所在的 struct，例如 `defstruct Node (:data Number) (:children (Map Tag Node))`。

## 用 match 拆解

`match` 的类型模式写成 `(成员名 绑定名)`，最后一个分支可以是 `_`：

```cirru.no-check
; :schema -> quote $ Fn CssValue (-> String)
defn css-text (v)
  match v
    (String s) s
    (Number n) (str n |px)

; :schema -> quote $ Fn Geo (-> String)
defn describe (g)
  match g
    (Point p) (str |point: (:x p))
    (Shape s) (str |shape: s)
    _ |text
```

规则：

- 只有被匹配值的静态类型是 union 时才能写类型模式。Dynamic 或未知类型上写类型模式报 `E_MATCH_SHAPE`；union 上写 Tag 模式也报这个错，两类模式不混用。
- 成员名是内置类型名（`String`、`Number`、`List`、`Map`、`Fn`、`Tuple` 等），或具名 struct / enum / external-object trait 成员的定义名。嵌套 union 会展平，模式使用展平后的具体成员名。例如 `defunion Text String Number` 和 `defunion Node Text Point` 中，`Node` 的分支使用 `String`、`Number` 和 `Point`。写 `(Text text)` 会报 `E_MATCH_SHAPE`。
- struct / enum 的构造器别名及导入名，以及 external-object trait 的限定名或导入别名也可以作为模式，按已有名义定义身份解析。别名与原定义覆盖同一成员，不能各写一个分支；同字段的其他定义不会因此成为成员。
- 分支要覆盖全部成员，否则报 `E_MATCH_NOT_EXHAUSTIVE`；`_` 可以兜住剩下的成员，所有成员都已覆盖时 `_` 会得到一条不可达警告。
- 分支里的绑定带着成员的具体类型，后续方法调用和字段访问照常检查。

## Option 成员

`Option U` 和其他 enum 成员一样按运行时种类区分，一个 union 至多一个 Option 成员。它适合“几种值之一，或者没有”的变长参数，例如元素函数的子节点：

```cirru.no-check
defunion Node Element Component
defunion Child Node (Option Node)

; :schema -> quote $ Fn Child (-> String)
defn child-text (c)
  match c
    (Option o) $ .unwrap-or (.map o node-text) |
    _ |present
```

- `match` 用 `(Option o)` 拆出 Option 值，`o` 的类型是 `Option Node`，之后照常 `.map`、`.unwrap-or` 或 `match o (:some x) …`；
- `Option Element` 这类更窄的 Option 可以传给 `Option Node` 成员；当 `match` 的不同分支分别返回 `Option MemberA` 与 `Option MemberB`（或 `None`）且成员同属目标 union 时，编译器会自动将分支结果统一为 `Option Union`。
- 普通值不会被自动包成 Option，裸 `nil` 传给 union 位置仍然报类型不匹配，要先写 `nil->option`。

## 值的流向

- 成员类型的值可以传给 union 位置，`|a` 和 `1` 都可以传给 `CssValue`。
- union 可以传给成员更多的 union，`Label`（String、Point）可以传给 `Geo`（Point、Shape、String）。
- union 可以传给 `Dynamic` 位置和无约束的泛型参数，所以可以放进 `List Geo` 再用 `.map` 处理。
- union 可以传给同一个 union 的 JS 可空位置 `JsNullish Geo`，不可变 `Map`/`List`/`Set` 里也一样，例如 `Map Tag Geo` 可以传给 `Map Tag (JsNullish Geo)`；`Ref` 仍然不变。
- union 不能直接传给某个成员类型；当所有展开成员都满足 `Debug`、`Eq`、`Hash` 等单值/结构等价约束时，可满足对应的泛型 `:where` trait 约束（例如传入 `hash`、`distinct`），但仍不满足 `Compare` 等要求同型双操作数的二元约束，且直接调用 `.method` 仍须先 `match`。
- Dynamic 不能直接传给 union，报 `E_CALL_ARGUMENT_UNPROVEN`，要先经过受检的解码，见下一节。
- 没有期望类型时不推断 union，`if b 1 |a` 的推断结果保持不变。

## 从 Dynamic 解码

`decode-map-as`、`try-decode-map-as`、`parse-cirru-edn-as`、`try-parse-cirru-edn-as` 都接受所有成员均可构建受检数据形状的 union 作为目标类型，结果类型就是这个 union：

```cirru.no-check
defunion Scale Number (List Number)

; :schema -> quote $ Fn (Map Tag Dynamic) (-> Scale)
defn read-scale (props)
  decode-map-as (.unwrap-or (get props :scale) 1) Scale
```

解码先按运行时种类选出成员，再按该成员完整解码，所以 `[] 1 |a` 会选中 `List Number` 成员并在 `$[1]` 处报错，而不是被当成别的成员。没有种类相符的成员时，错误会列出全部成员，例如 `expected union :Scale (number | list), got string`。 成员内的短类型名及嵌套 union 名使用各自的原始声明命名空间；展平和解码保留完整类型参数，例如 `Cell Number` 的字段及 `Packet Number` 的 payload 都继续检查为 Number。

`decode-map-as` 会把 map 解码成 struct：输入是 map 时，先试 union 里的 `Map` 成员，再依次试 struct 成员。`parse-cirru-edn-as` 的输入里 struct 写成 `%{} :Point …`，按名字选成员。

受检解码要求每个成员都支持数据形状；含 `Fn` 或 external-object 宿主 trait 成员的 union 在构建解码器时即报错，不依输入选择跳过不支持的成员。含 `FfiResource` 成员的 union（例如 `defunion PatternHandle String FfiResource`）属于不可序列化原生句柄边界：`parse-cirru-edn-as`、`encode-map-as` 与便携 `Any` 装箱都会明确拒绝；`decode-map-as` / `try-decode-map-as` 在 Native 上只放行真正受管理的 `FfiResource` 租约与其余成员类型，仍拒绝普通非受管理 `AnyRef`。宿主值应先在 `:js-ffi` 边界经 `js-cast` 转为对应的 external-object trait，再传入 union 位置（子 trait 通过 `requires` 继承父 trait 时也可直接传入）。WASM 后端目前不支持 union 目标的解码，和其他受检解码器一样只在 Native 与 JS 上可用。

`Tuple` 成员按 list 种类选中，再检查长度和每个位置的类型，例如 `defunion TripleInput Number $ Tuple Number Number Number` 接受数字或恰好三个数字的 list，两项或四项的 list 返回解码错误。

## 不允许的用法

union 值在 `match` 之前只能原样传递、放进容器或交给泛型函数。下列写法报错：

| 写法                                     | 错误码                   |
| ---------------------------------------- | ------------------------ |
| `string? v`、`number? v` 等类型谓词      | `E_UNION_CONTRACT`      |
| `= v \|a`、`not= v 1` 等与字面量比较     | `E_UNION_CONTRACT`     |
| `str v`、`.method v` 方法调用           | `E_UNION_CONTRACT` |
| 传给具体成员类型的参数                   | `E_FN_ARG_TYPE_MISMATCH` |

类型谓词不会让推断收窄，留着只会造成误解，所以直接报错。与字面量的相等比较同理，之后会在类型层面统一限制 equality。

## 运行时表示

`defunion` 求值得到一个 `UnionDef` 值（内部 `&type-of` 为 `:union-def`）。union 值本身就是成员的值，没有额外包装，Native 与 JS 后端表现一致。`match` 的类型模式会被预处理成按成员逐个判断的条件分支：内置类型用对应谓词，struct 用 `&struct:matches?` 判断定义，enum 比较 `&enum:definition`，external-object 宿主 trait 在运行时匹配 JS 宿主对象（不含可调用 JS 函数；在 Native 上恒为 `false`，因此同 union 的值类型分支仍可正常匹配），`FfiResource` 通过受检资源租约判定（只匹配 Native 受管理的 `FfiResource`，保持原租约引用计数不释放；在 JS 上恒为 `false`，使同 union 的 `String` 等值分支仍可正常匹配）。

含 external-object 宿主 trait 或 `FfiResource` 成员的 union 同样不具备值相等与哈希语义，在 `=`、`not=`、`&=`、`Set` 成员或 `Map` 键位置使用会报 `E_FN_ARG_TYPE_MISMATCH`（或 `Eq`/`Hash` 约束错误）。WASM / WASI 目标无法表示 JavaScript 宿主句柄或原生 `FfiResource` 租约，遇到含 external-object 宿主 trait 成员的 union 会报 `E_WASM_TARGET`，遇到含 `FfiResource` 成员的 union 会报 `E_WASM_TARGET`。

## 相关文档

- [Enums](enums.md)：带标签的变体
- [Structs](structs.md)
- [Static Analysis](static-analysis.md)
- [常见编程模式：异构组合与开放类型边界](common-patterns.md#8-异构组合与开放类型边界模式)：泛型字段扩展、定长 `Tuple` / `defenum`、含 `nil` 存档与 `Any` 缓存恢复的常见写法
