---
title: "Type Guidance"
summary: "Dynamic 审计、Option/Result 组合、嵌套数据访问和类型化 Enum 构造"
scope: "core"
kind: "guide"
category: "features"
aliases:
  - "dynamic audit"
  - "option result"
  - "typed enum"
id: core/features/type-guidance
parent: core/features
---

# Calcit 类型使用指南

Calcit 的类型规则处于表层语言与 macro 展开后的 typed core 之间，native、JS 和 WASM 复用同一份已经建立的
类型关系。完整的分层 owner、开放值与 Agent source-fix 契约见
[`09-12-layered-semantics-and-agent-fixes-rfc.md`](../RFCs/09-12-layered-semantics-and-agent-fixes-rfc.md)。

## 精简类型表达式

类型位置可以写精简类型表达式，它与 `:: 'Fn $ {} …` 形式等价。只能放类型的位置，复合类型直接裸写；
`quote $ …` 写法同样可用，`calcit edit format` 会去掉 quote：

```cirru
let
    xs $ [] 1 2 3
    pick $ fn (x) x
  assert-type xs $ List Number
  assert-type pick $ Fn T (-> T) (:generics T)
  println $ count xs
```

单个类型名同样裸写：`assert-type x Number`、`assert-type p Point`。旧写法 `'Number` 仍可使用；`calcit edit format`
会去掉 `assert-type` / `unsafe-coerce` 里内置类型名（`'Number`、`'String`、`'AnyFn` 等）的 quote，`assert-type`
里同一命名空间声明的 Struct / Enum 名和所在定义的泛型名也一并去掉。其他名字（例如从别的命名空间引入的类型、
`'app.lib/Task` 这类限定名、类型槽 `'*name`、与 `calcit.core` 同名的本地类型如自定义的 `Result`、所在定义里被 `let` / `fn` 参数局部绑定的同名名字）保持原样，因为裸写会指向 core 或局部绑定的定义；`quasiquote` 模板里的写法也不改。

嵌套回调、泛型和约束按子句分行：

```cirru.no-check
assert-type table $ Map String (List app.schema/Item)
assert-type map-fn $ Fn C
  Fn T $ -> U
  -> Dynamic
  :generics C T U
  :where $ C Mappable
```

可用位置：`the`（统一短类型标注宏，包括 `(the Type expr)`、独立泛型或异步闭包 `(the (Fn Acc K V (-> Acc) (:generics K V)) $ fn (acc k v) ...)`、`(the (Fn Number (-> String) (:async)) $ fn (x) ...)` 与异步 lambda `(the Async $ fn () ...)`）、`assert-type`、`unsafe-coerce`、`js-cast`、`parse-cirru-edn-as`、`format-cirru-edn-as`、`decode-map-as` 的类型参数，`defstruct`
字段类型、`defenum` 载荷类型、`defunion` 成员、`deftrait` 方法类型，以及 `calcit edit schema --code 'quote $ Fn String $ -> Number'`。Snapshot 的 `:schema` 也以这种写法保存，例如
`:schema $ quote $ Fn String (-> Number)`，单个类型名保存为 `:schema $ quote Dynamic`。底层/遗留的局部内联 `fn-type`（如 `fn-type $ Fn Number (-> String) (:async)`、`fn-type Async`）仍保持兼容，但新代码应优先使用顶层 `:schema` + 双向推断 + `the`（旧名 `hint-fn` 已于 `0.69.0` 退役并报 `E_REMOVED_SYNTAX`）。检查器和各后端读到的类型相同。

`Macro` 合同同样有精简写法：位置参数是必填参数，`& T` 是剩余参数，`(-> T)` 是展开结果：

```cirru.no-check
quote $ Macro (Expr Dynamic) (& SyntaxList) (-> (Expr Struct))
quote $ Macro (Expr T)
  -> $ Expr T
  :optional (Expr Dynamic)
  :capabilities :platform-read
  :generics T
```

`calcit <snapshot> edit format` 会把 `:schema`，以及上述代码位置里的 `:: 'List 'Number`、`{} (:args …) (:return …)` 等规范形式
改写为精简写法；改写前后的类型逐一比对，无法等价表达的形式（值引用如 `:: 'List Person`、只写部分字段的 hint）保持原样。

旧写法已关闭：Snapshot 加载遇到能用精简写法等价表达的 `::`/`{}` 类型或旧 tag schema
（如 `:schema :number`、`:schema $ :: 'Fn $ {} …`、`assert-type xs $ :: 'List 'Number`）时报告
`E_LEGACY_SYNTAX`，并给出对应写法。`edit format` 本身仍能读取旧写法，旧项目或已发布的依赖先执行一次
`calcit <snapshot> edit format` 再升级。`edit schema`、`edit def` 等编辑命令仍接受旧写法的输入，但一律以精简写法写入；
`edit schema` 会给出 `W_LEGACY_SYNTAX` 提示：

解码与转换的目标类型（`decode-map-as`、`encode-map-as`、`try-decode-map-as`、`parse-cirru-edn-as`、`try-parse-cirru-edn-as`、`format-cirru-edn-as`、`js-cast`
的第二个参数）里的旧写法，在 0.52.0 起检查时报告阻断错误 `E_LEGACY_SYNTAX`，并给出精简写法；
`edit format` 与其他位置一样把它们改写，例如 `decode-map-as raw $ :: 'List 'Dynamic` 改为
`decode-map-as raw $ List Dynamic`，`parse-cirru-edn-as text :number` 改为 `parse-cirru-edn-as text 'Number`。

```bash
calcit app.cirru edit schema app.main/f --code "quote $ :: 'Fn $ {} (:args $ [] 'Number) (:return 'Number)"
# ⚠️  [W_LEGACY_SYNTAX] the `::`/`{}` schema syntax `:: 'Fn …` is retired; write `quote $ Fn Number (-> Number)` instead.
```

单个类型名（内建名或 `app.main/Person` 这样的具名类型）存为 `quote Name`，type slot 写作 `*name`。

写法规则：

- 不带 `/` 的类型名和泛型变量以大写字母开头，不加 `'`；带 `/` 的限定名大小写不限；`*name` 是 type slot。
- `(Name 参数…)` 是类型应用，覆盖 `List`、`Map`、`Option`、`Result` 和带泛型的 Struct/Enum；无参数时直接写 `Name`。
- `Fn` 先写位置参数，`& T` 表示剩余参数，返回值写成恰好一个 `(-> T)` 子句；无具体返回类型时写 `(-> Dynamic)`。
- 其余子句以 tag 开头，各占一行或写在括号里：`:generics T U`、`:where (T Trait…)`、`:async`、`:features :js-ffi`。
  `:where` 只能约束本层 `:generics` 声明的变量，内层 `Fn` 不能重复声明外层的变量。

语法错误在预处理时报告 `E_SYNTAX`，例如：

```bash
calcit eval 'assert-type ([] 1) $ List number'
# [E_SYNTAX] invalid compact type expression: `number` is not a type name; …
```

### 限制

- 小写叶子、`'x`、tag 类型和裸 `->` 不属于精简写法，会报错。
- 裸写时类型表头的最后一段须以大写字母开头；小写的限定名（如 `app.lib/box`）与函数调用写法相同，仍写 `quote $ …`。
- `.`、`=`、`forall` 留给将来的类型运算符；`:generics` 中的列表项和参数化 trait 约束暂不支持。
- `assert-type` 的值引用（如 `:: 'List Person`，`Person` 是局部绑定）仍用规范形式。

## 可省略声明的闭合 helper

普通、非递归、零参数 `defn`，在函数体能够证明完整返回类型时，可以省略重复的 root `:schema`。例如下列 helper 可由正常预处理得到 `Fn () -> Number`：

```cirru
defn initial-count () $ .count $ [] 1 2 3
```

调用这个 helper 的普通方法和回调继续读取同一份已检查签名；不是从某一个调用、测试或示例猜测公开契约。编译器只在 typed core 中补充签名，不修改 Snapshot。已有明确 schema 仍然优先；显式 `Dynamic` 不会被当成缺省声明自动收紧。

当前这一步不推断有参数 helper 的公开签名，也不放宽递归、WASM import/export、FFI 元数据和异步边界。函数体存在冲突分支、未确定的类型参数或开放容器时，仍需补足契约。省略声明不是关闭类型检查，错误使用推断结果仍会失败。

Agent 可用现有查询核对证据：

```bash
calcit query type-at app.main/initial-count --path code --format edn
calcit query context app.main/initial-count --format edn
```

`type-at` 返回完整推断函数类型；`context` 保留缺省的 `:schema`，另以 `:inferred-schema` 展示编译器证据。查询不写回声明。要主动移除已确认冗余的声明，使用 `edit schema ... --clear` 后重新严格检查及运行测试；不要批量清除无法推断的边界。

## 从局部函数的唯一调用推断参数

`let` 绑定的匿名函数只有一个直接调用点，且形参与实参能逐一对应时，可以省略显式闭包标注（`the` / `fn-type`）。例如：

```cirru
let
    step $ fn (v) (&+ v 1)
  step 41
```

这里 `41` 证明 `v` 是 `Number`，`&+` 的返回契约又证明 `step 41` 是 `Number`。如果传入字符串，严格检查会在函数体中指出哪一个实参与 `&+` 不匹配。调用点有多个、实参通过展开传入，或捕获的局部值可能被 `set!` 改写时，编译器保留原有检查；此时可根据需要提供显式签名。

## 源码函数别名复用同一调用契约

`def legacy-name module.api/new-name` 只是引用已有函数，不应绕过类型检查。
编译器沿已解析的源码引用找到真实函数，复用其参数数量、泛型关系、callback
期望类型与 optional/rest 检查；诊断保留调用方和别名表达式。别名链无需额外
wrapper，也不需要把类型放宽为 Dynamic。

这里只追踪编译后的直接引用，不执行任意 lazy 表达式来猜测函数，不把声明
的 Fn schema 当成任意实现已经满足契约的证明。循环引用不提供新证据。
这项调用检查修复不扩大 WASM 的一等函数支持范围。

## 顶层集合初始化值

顶层集合值的 schema 会逐项检查已知字面量成员。例如 `Map Tag CssValue`，其中
`CssValue` 为 String/Number union，允许混合字符串与数值；混入 Bool 会报
`E_SCHEMA_DEF_MISMATCH`。List、Set 和嵌套集合沿用同一成员关系，错误 key 也会被拒绝。
检查不执行初始化器，也不修改运行值。原有开放值策略保留，但其他开放成员不会掩盖
同一集合内的已知矛盾；接受开放证据不等于证明 Dynamic 已满足具体类型。

作为函数实参的集合字面量同样逐项检查，泛型参数按已绑定的类型代入。例如 `base` 为
`Map Tag CssValue` 时，`.merge base $ {} (:display :block) (:height true)` 的第二个
参数报 `E_FN_ARG_TYPE_MISMATCH`（函数写法 `merge` 报 `E_FN_ARG_TYPE_MISMATCH`），
不再因为混合推导成 `Map Tag Dynamic` 而通过（#2589）。

## 空集合作累加初值

`foldl` / `.foldl` / `fold` / `reduce` 的初值是空的 `([])`、`({})` 或 `(#{})` 时，accumulator 的元素类型由回调加入的内容决定，不再固定为空（`never`）。例如：

```cirru
defn titles (ts)
  .foldl ts (#{}) $ fn (acc t) (include acc $ :title t)
```

schema 写 `Fn (List Task) (-> (Set String))` 即可通过，不需要 `assert-type (#{}) (Set String)`。回调加入的类型和函数声明的返回类型不一致时（例如加入 `:done` 的 Bool），报返回类型不符 `set<bool>`，而不是回调参数不符（0.40.0，#2646）。

## 方法接收者与返回证据

当 `f` 具有已知函数签名时，`(.call f x)`、`(f .call x)` 与 `(f x)` 按同一签名检查参数、数量和返回类型。对于 `Fn Number (-> Number)`，三种写法的结果都能推断为 `Number`。泛型函数沿用直接调用的类型参数绑定。

`(.call-args f ([] x y))` 可以使用列表字面量中各个位置的证据；长度未知的参数包和含展开标记的列表沿用原有分派。接收者是名义对象时，其同名方法仍按对象自己的合同检查。

动态 `apply`（`E_REMOVED_CORE_FUNCTION`）与用户侧 `defn`/`fn` 变长参数 `& args`（`E_REMOVED_SYNTAX`）已于 `0.65.0` 移除；新代码统一使用直接调用、显式 `List<T>` 参数或尾部 `Option<T>` 参数省略（`defmacro` 的 `& args` 不受影响）。

类型化方法的接收者关系先由实际接收者证明，再用于检查其余参数与推导结果。
trait 方法中的隐式接收者变量与普通泛型代换复用同一关系，不会因为未写在
方法的 `:generics` 中就退成 Dynamic；已经从接收者绑定的调用方变量保持刚性，
后续参数不能把它改成另一个具体类型。未绑定的结果变量、声明为 Dynamic 的返回、
错误参数和缺失能力仍需原有证明。

外部对象方法的精确签名仍是作者声明的 JS FFI 边界，不代表编译器解析了 JavaScript
或验证了外国实现。复用已声明的宿主返回类型时，不必为修补证据丢失而添加重复 decoder；
真实开放数据和未经建模的宿主返回仍在使用处检查。

### `empty?` 与 `contains?` 的接收者

对已知接收者，公开谓词会检查实际要调用的方法。`empty? 42` 和 `contains? 42 :x` 在调用处报 `E_UNKNOWN_METHOD`。List 和 String 的 `contains?` 检查数字索引，Map 检查键，Set 检查成员。自定义 Enum 或 Struct 可以提供自己的方法：其键类型按该实现检查；如果方法声明返回 Number，公开谓词会报 `E_FN_RETURN_TYPE_MISMATCH`。对于 `(Dyn Trait)`，接口必须公开对应的方法，键和返回值按该接口的签名检查。

**迁移**：原先用 `try` 或 `throws?` 捕获已知错误调用的测试，应改为断言严格检查的诊断。真实的开放输入仍会在运行时分派并检查 Bool 结果，调用者可以继续捕获失败。

### 集合遍历与 `filter` / `includes?` 的接收者

- **`any?` / `every?` / `each`**：运行时只接受 `List`、`Set`、`Map`（以及同为底层 List 的 `Tuple`）。对已知不属于集合家族的封闭类型（例如 `Number`、`String`、`nil`、名义 `Struct`/`Enum` 或 `(Dyn Trait)`）会在调用点报 `E_FN_ARG_TYPE_MISMATCH`。合法集合继续按元素或 `Tuple K V` 键值对检查回调参数、短路、`Bool` 返回（`any?` / `every?`）与 `:pass` 效果；空列表 `[]` 的 `any?` / `every?` 仍分别返回 `false` / `true`。
- **`filter` / `includes?`**：除内建集合分支外（`includes?` 亦支持 `String` 子串匹配），在运行时会通过 `.filter` / `.includes?` 进行方法派发。缺少对应方法的已知封闭接收者（如 `filter 42 ...`、`filter |text ...`、`includes? 42 :x`）在调用点报 `E_UNKNOWN_METHOD`；提供合法自定义 `.filter` 或 `.includes?` 方法的名义 `Struct`/`Enum` 与 `(Dyn Trait)` 仍按各自方法签名检查参数、元数及返回值（`includes?` 仍要求返回 `Bool`）。
- **显式开放边界**：标注为 `Dynamic`（如 `Fn Dynamic (-> Bool) (:open :reflect)`）的接收者继续保留运行时分派与失败行为，不因未命中某个 `:cases` 分支而一律拒绝。

### `pairs-map` 的输入合同（`0.64.0` 起已弃用）

> `pairs-map` 与 `.pairs-map` 已于 `0.65.0` 物理移除（继续调用报 `E_REMOVED_CORE_FUNCTION` / `E_REMOVED_SYNTAX`）；请改用带类型的 `foldl` + `.assoc`（例如从空 `Map<K, V>` 出发折叠 `List<Tuple<K, V>>`）或 `&list:to-map`。以下为历史迁移参考：

`pairs-map` 与 `.pairs-map` 对输入区分三类情形：

- **已证明的二项元组**：`List (Tuple K V)`（或同型二项元组组成的同型 `Tuple`）推导为 `Map K V`；由合法键值对组成的异构 `Tuple` 推导为 `Map Dynamic Dynamic`。
- **已知非法输入**：非 List 接收者（如 `pairs-map 42` 报 `E_FN_ARG_TYPE_MISMATCH`，`.pairs-map 42` 报 `E_UNKNOWN_METHOD`），以及元素已知不是二项 List/Tuple 的输入（例如 `List Number`、`List (Option Number)`、长度不为 `2` 的定长 `Tuple`、或字面量 `([] ...)` 中的非键值对/错误长度字面量元素），在调用点直接报告 `E_FN_ARG_TYPE_MISMATCH`。外层期望的 `Map` 类型不会反推输入合法。
- **运行前形状未知的开放输入**：普通 `List (List T)` 推导为 `Map T T`（不凭元素类型假定长度为 `2`），`List Dynamic` 与空列表 `[]` 保持 `Map Dynamic Dynamic`；这些调用仍可通过静态检查，并在运行时逐项校验长度（失败报 `expects pair for pairs-map`）。

**迁移**：原先在 `try` 中直接传入 `([] 1)`、`([] ([] :a))`、`([] ([] :a 1 2))` 等静态字面量错误输入的测试，应改为断言调用点编译诊断；开放边界的逐项失败测试应传入类型标注为 `List Dynamic` 或 `List (List T)` 的值。

### `assoc` / `update` / `dissoc` 的接收者与参数边界

`assoc`、`update` 与 `dissoc` 按已知接收者的静态类型检查允许的操作、键/值类型与参数数目，保留容器类型与元素关系、受支持的 `Struct`/`Enum` 写入、回调输入/返回检查及参数单次求值语义：

- **允许的静态接收者与参数合同**：
  - `assoc`（3 个参数）与 `update`（3 个参数）支持 `List<T>`（含按 `List<T>` 读取的同构 `Tuple`）、`Map<K,V>`、`Struct` 与 `Enum`。`List` 要求 `Number` 索引与 `T` 值 / `T -> T` 回调；`Map` 要求 `K` 键与 `V` 值 / `V -> V` 回调；`Struct` 在 `assoc` 中要求存在的 `Tag`/`String` 字段及匹配字段类型的值（保留字段类型检查与 `E_STRUCT_CONTRACT`），在 `update` 中要求 `Tag` 字段键并在已知字段上按 `Field -> Field` 检查回调（缺失字段 `Tag` 仍按运行时语义原样跳过）；`Enum` 要求 `Number` 索引。
  - `dissoc` 仅支持 `List<T>`（含同构 `Tuple`）与 `Map<K,V>`：`List` 必须传入**恰好 1 个** `Number` 索引（2 个参数，含接收者）；`Map` 必须传入**至少 1 个** `K` 键（`>= 2` 个参数，含接收者），允许多键连续删除。
- **静态拒绝的已知非法输入**：
  - 对非集合/非受支持封闭接收者（如 `Number`、`String`、`Bool`、`Nil`、`Set`、异构 `Tuple`、`Any`、`(Dyn Trait)`、或 `dissoc` 上的 `Struct`/`Enum`）调用 `assoc`、`update` 或 `dissoc`，直接在调用点报 `E_FN_ARG_TYPE_MISMATCH`（方法形式 `.assoc` / `.update` / `.dissoc` 报 `E_UNKNOWN_METHOD`）。
  - `dissoc` 对 `List` 传入 0 个或多个索引（如 `dissoc ([] 5 9)`、`dissoc ([] 5 9) 0 1`、或字面量展开后参数不为 2 个）或对 `Map` 传入 0 个键（如 `dissoc ({} (:a 1))` 或 `& ([])`）时，在调用点报 `E_ARITY`。
  - `Struct` 上 `assoc` 传入非 `Tag`/`String` 键、`update` 传入非 `Tag` 键、`Enum` 上 `update` 传入非 `Number` 索引，均报 `E_FN_ARG_TYPE_MISMATCH`。
- **开放值的运行时可捕获错误**：
  - 接收者本身为显式 `Dynamic`（如 `(:open :decode)` / `(:open :reflect)` 边界入参或 `assert-type ... Dynamic`）、未特化的泛型 `TypeVar`、以及 `dissoc` 中无法静态展开长度的开放列表展开（如 `dissoc m & keys`）保持兼容路径，其失败仍由运行期抛出并可被 `try` 捕获；`List` 越界索引或 `Map` 空集合/缺失键的运行期语义不变。

**迁移**：原先在 `try` 中直接传入 `42` 等封闭非法接收者，或直接传入 `dissoc ([] 1 2) 0 1` / `dissoc ({} (:a 1))` 来测试运行期报错的用例，应改为断言严格检查诊断；若要测试开放边界上的运行期错误恢复，应先将接收者标注为 `Dynamic`（或来自显式 `(:open :decode)` 边界）；对预期运行时 trap 的跨端回归测试，优先使用 definition `:tests` 的 `:expect-trap`。

## 局部类型断言不能覆盖已知矛盾

`assert-type` 不是值转换。已有局部类型与目标类型确定不兼容时，编译器在断言处报告
`E_ASSERT_TYPE_MISMATCH`，保留实际类型、期望类型与源码位置，而不是先改写类型信息，
等后续运算或后端执行才失败。例如 String `|hello` 不能通过断言变成 Number：

```bash
calcit eval "let ((x |hello)) (assert-type x Number)"
```

已证明的同型断言保持合法；断言为更宽的 Dynamic 也不应丢弃已有具体类型：

```cirru
let
    x 3
  assert-type x Number
  assert= 4 $ + x 1
```

此处拒绝的是已有证据中的确定矛盾，包括闭合容器 payload 类型不兼容。
开放值、未知类型与需要边界检查的关系不是同一结论；这项修复不表示所有 Dynamic 断言已完成深层验证。
外部数据应在输入边界使用真实 decoder，并处理失败；不要改成 `unsafe-coerce` 绕过已知错误。
通用断言、参数和返回值证明的后续收紧由 #1538/#1542 追踪。

## 递归参数遵守函数契约

局部 `loop` 从无 payload 的 Enum 变体开始时，编译器先根据词法尾部的 `recur` 输入推导未使用的泛型槽，再选择依赖该 payload 的静态方法。下面的值会推为 `Option<Number>`，native 与生成的 JS 都返回 `|7`：

```cirru
loop
    n 0
    value None
  if (&< n 1)
    recur 1 $ Some 7
    (value .unwrap) .to-string
```

正反分支顺序、局部别名、闭包捕获及 `if` / `match` 合并保留同一类型关系，不需要把方法调用换成内部 proc。宏输入与展开结果仍按当前推导类型检查；每个逻辑宏调用只求值一次。显式 `Dynamic` payload 不会因此变成 Number，矛盾或递归嵌套的泛型方程仍拒绝。此推导不改变可变 Ref 的约束，也不扩展 backend 对局部递归形状的支持。

有固定参数的递归函数应声明 `Fn` schema。`recur` 的每个实参会按所在函数的参数位置和类型检查；即使参数个数相同，只要错序造成对应位置的类型不兼容，严格检查与 `--check-only --ns` 也会报告到调用位置。相同或兼容类型的参数互换无法仅凭类型判定语义顺序，仍需测试验证。嵌套函数的 `recur` 遵守嵌套函数自己的参数契约。不要为了让错误的递归调用通过而把参数放宽为 `Dynamic`；应修正实参顺序或在确实需要开放输入的边界显式转换。

返回类型来自函数真正退出时的值。尾位置、词法函数归属、参数个数和实参类型都通过检查后，`recur` 只表示转移到下一轮，不要求它产生一个普通返回值。例如一个分支返回 `0`、另一个分支尾部 `recur` 的函数，可以由独立的数值退出证明返回 `Number`；`foldl-compare` 的 `true` / `false` 退出同理证明 `Bool`。`if`、`let`、`do` 的尾分支沿用这一推断，不需要为循环增加 `Dynamic` 或转换。

仅有 `recur`、没有独立退出证据的函数，不能用自身声明的返回类型给自己作证；嵌套函数也不能借外层函数的退出分支取得证明。开放或矛盾的退出值、未知 helper 的返回值，以及非尾部、错误参数的 `recur` 仍需修正。此推断不证明循环一定终止，也不表示所有 backend 都支持局部闭包递归；WASM 未支持的调用形状仍会明确拒绝。

普通 `defn` 在真正的尾位置直接调用自身时，编译器会在完成现有调用与返回类型检查后，复用 `recur` 的帧复用路径；例如 `match (destruct-list items)` 的 `(:some item rest-items)` 分支最后的 `(walk rest-items)` 可以遍历长列表而不增长 native 调用栈。此优化只适用于解析到当前顶层定义的直接调用，以及 `if`、`let`、`match` 的尾分支；被局部变量遮蔽的同名函数、间接调用、嵌套函数和非尾调用不改写。带可选或剩余参数等特殊参数形式的函数暂不自动改写。显式 `recur` 仍适合需要清楚表达循环意图的地方。

## 可变 Ref 的空初值

`Ref<T>` 的 payload 类型在构造时确定，之后的 `reset!` / `swap!` 只按该类型检查，不会反过来改写它。初值是无 payload 的变体（如 `Option :none`）时，需要在初始化表达式上给出 `Option<T>` 上下文：

```cirru
let
    cell $ ref $ assert-type None
      quote $ Option Number
  reset! cell $ Some 7
  assert= 7 $ .unwrap-or (deref cell) 0
  reset! cell None
  assert= 0 $ .unwrap-or (deref cell) 0
```

同一个 Ref 经局部别名写入 `Option :some |wrong` 时，同样报告 `E_FN_ARG_TYPE_MISMATCH`。省略上下文时，`ref (Option :none)` 的 payload 槽固定为 Never，下面的写入会被拒绝，诊断会给出上面的初始化写法：

```cirru.no-check
let
    cell $ ref None
  reset! cell $ Some 7
```

这样 Ref 的类型只由构造位置决定，与后续写入的出现顺序无关，也不会把尚未推导的槽当作 Dynamic。`loop` 参数可以从 `recur` 输入推导空变体的 payload，但 Ref 不按写入推导。

**目标后端作用域（`RefSafe` 无环不变量）**：在无循环收集器的 Perceus RC 目标（`calcit wasm`、`calcit wasi`）以及 `--static-core` 模式下，`Ref<T>` 会严格执行 `RefSafe` 校验（`E_SCHEMA_DEF_MISMATCH`），拒绝存放可成环负载（嵌套 `Ref`、闭包 `Fn`/`DynFn`、`Any`、`(Dyn Trait)`、未收窄 `Dynamic` 或包含这些字段的名义类型）；默认 Native 与 Browser JS 目标（由宿主追踪式 GC 托管）允许具体 `Ref<T>` 直接持有闭包、`Any` 或 `(Dyn Trait)`，不再需要已于 `0.63.0` 移除的 `(:open :cache)` 豁免。

## JavaScript 可空值的容器合同

> 自 `0.64.0` 起，用户命名空间禁止在类型位置书写 `Nil` / `:nil`（`E_NIL_LITERAL_FORBIDDEN`），普通表达式禁止裸 `nil` 字面量（`E_NIL_LITERAL_FORBIDDEN`）与普通 `nil->option`（`E_LEGACY_NIL_USAGE`）。下方涉及裸 `nil` 的 `JsNullish<T>` 写法仅适用于显式标注 `:features :js-ffi`、`(:open :host)` 或 `(:open :reflect)` 的边界函数；Calcit 内部缺失值统一使用 `Option<T>`（`Some` / `None`），无返回值使用 `Unit`（`&unit`）。

`JsNullish<T>` 表示 JavaScript 边界上可能缺席的值。已经证明为 `T` 的值和 `nil` 可以进入这个合同；同一关系递归适用于不可变 List、Map 与 Set，不需要逐层插入转换。例如一个保存 `Map<Tag,JsNullish<Number>>` 的 Struct 字段可以接收 `{} (:count 1)` 或 `{} (:count nil)`，具体回调同样可以存入可空回调表，其参数、返回值和 arity 仍按完整签名检查。

反方向仍需要检查：`JsNullish<T>` 不能直接作为 `T` 使用，Dynamic 元素也不能仅凭容器声明变成具体元素。可变 `Ref<T>` 保持不变性，不能把 `Ref<Number>` 扩大为 `Ref<JsNullish<Number>>` 后写入 `nil`。这项关系不把推导出的 nil 合并 `T?` 与 `JsNullish<T>` 混同，Calcit 自身的缺席值继续使用名义 `Option<T>`。

声明返回 `JsNullish<T>` 的函数按各个退出值检查。例如 `if present? value nil` 在 `value` 已证明为 `T` 时满足声明；反向分支、`match` 的已知 payload 和函数尾部 `let` 的局部别名采用同一检查。无需为了中间合并出的 nil（内部 `T?`）插入转换。初始化值按父作用域验证，新绑定和 match payload 遮蔽同名外层变量的证据。返回检查不修改局部变量的推断类型，也不把推导出的 `T?` 当成 `JsNullish<T>`。

已知字段、返回或显式 `assert-type` 合同也会逐项检查 List、Map、Set 字面量。例如 `Map<Tag,JsNullish<EventHandler>>` 可以接收 `{} (:click typed-handler) (:focus nil)`，嵌套集合采用同一规则；每个回调仍须具有兼容的完整签名。需要保存并复用混合集合时，可以在字面量处用 `assert-type` 明确检查合同。没有期望合同的异质集合仍按既有规则推导，开放的 Map 参数不会因此获得具体成员类型。检查不改变运行值，异步返回也不会自动等待集合中的 Promise。

lambda 的参数类型可以从所在位置得到，不必手写 `(the (Fn ...) ...)` 或 `fn-type`：直接作为实参传给声明了 `Fn` 类型的参数（`.map`、`.filter`、`foldl`、
用户函数等）；处在函数的返回位置且函数声明的返回类型是 `Fn`（包括 `let`/`do` 的最后一个表达式和 `if` 的两个分支）；
或者先用 `let` 绑定、在绑定作用域里只使用一次，并且那一次使用处于上述位置。同一个绑定被使用多次时不推断，推荐用
`(the (Fn ...) $ fn ...)` 显式标注（底层 `fn-type` 仍兼容）。推断出的签名与显式标注不一致时按函数返回声明报错（0.39.0，#2637）。

位置的期望类型也会向里传（0.43.0，#2733）：实参位置上 `if` 的两个分支、`&let` / `let` / `do` 的最后一个表达式，以及 `[]`、`#{}`、`{}` 字面量的成员，都按所在位置的期望类型检查，实参和函数返回值都适用；`match` 的各个分支结果（包含 `Option<Union>` 分支统一）以及嵌套 `EdnValue` / 集合构造也沿同一路径传播期望类型。`[]` 字面量写在期望 `Tuple` 的位置且项数相同时，每一项按对应位置的类型检查。例如参数类型是 `Fn Number (-> Number)` 时可以写 `apply-num (if c (fn (x) (&+ x 1)) (fn (x) (&+ x 2))) 1`，返回类型是 `List (Fn Number (-> Number))` 时可以直接返回 `[] (fn (x) (&+ x 1))`。裸 tag 表示零载荷 enum 分支的规则走同一条通道，见 [enums](features/enums.md)。期望类型里还有未确定的类型变量时不向里传。

调用自身所在位置的期望类型还可以反过来确定被调函数的类型变量（0.43.0，#2733）。函数返回类型是 `List Color` 时，`map xs (fn (x) :red)` 里 `map` 的结果变量由 `List Color` 定为 `Color`，回调的返回位置按 `Color` 检查，方法调用 `.map xs (fn (x) :red)` 和自己定义的泛型高阶函数（`Fn (List A) (Fn A (-> B)) (-> (List B))`）相同；泛型参数位置上的裸 tag 和字面量也按这样确定的类型读，例如 `Fn T (-> T)` 的 `pick :red`。这样读出的类型只决定回调返回位置和实参怎样写，类型变量仍然由实参自己的类型证明，所以回调返回了别的类型时照常报返回类型不符。`let` 绑定没有标注时没有期望类型，`let ys (map xs (fn (x) :red))` 得到的仍是 `List Tag`。

`recur` 的每个实参也是有类型的位置（0.43.0，#2733）：它们按所在函数的参数类型检查，所以参数声明为 `Fn Number (-> Number)` 时可以写 `recur (dec n) (fn (x) (inc x))`，声明为 `List Color` 时可以写 `recur (dec n) ([] :red)`。参数没有声明类型、带类型变量，或者函数有可选参数和 rest 参数时，没有这项上下文。

被调函数是泛型、而回调写在确定泛型的实参之前时，回调先从后面的普通实参取得绑定。例如 `record-op` 的 schema 是 `Fn (Fn Store Op (-> Store)) Store Op (-> Store)`，`record-op (fn (store op) …) |base 5` 里 lambda 的 `store` 是 String、`op` 是 Number，不需要手写 `the` 或 `fn-type`（0.40.0，#2648）。通过带同样泛型签名的参数或局部别名调用时也一样，rest 实参同样算作后面的实参。后面的实参是 Dynamic 时不提供绑定；后面的实参本身是回调时，它的类型也不作为绑定来源。

## Dynamic 是边界，不是默认多态

普通泛型函数会按实参顺序传递已知的类型关系。例如 `filter-map-kv` 接收 `Map<String,Number>` 时，后续回调的参数可推为 `String` 和 `Number`；回调返回的 `MapEntryDecision<R,S>` 也保留泛型实参，让结果 `Map<R,S>` 继续约束后续写入。无需为了传递这些关系手工增加 `the`、`fn-type` 或 `assert-type`。如果输入本身是显式 `Dynamic`，推断不会凭空把它收窄为某个具体类型，仍应在真实边界处 decode 或 narrow。

`Dynamic` 适合 JS FFI、框架开放数据、宏和确实无法提前知道的外部输入。普通函数不要用多个 `Dynamic` 表示“它们应该是同一个类型”：输入和返回关联时用 `:generics` 与 TypeVar；只需要能力时用 trait 与 `:where`；需要把多种实现同一对象安全 trait 的具体类型放进同质容器（如 `List (Dyn Show)`）或按接口统一调度时，使用 `(Dyn Trait)` 与 `dyn:box`（详见 [Traits 指南](features/traits.md#对象安全存在类型dyn-trait-与-dynbox)）；同质集合写出元素类型；有限异构数据定义为 Enum；可缺失值使用 `Option<T>`，带失败信息使用 `Result<T, E>`。

Dynamic 表示用户明确选择的开放 Calcit 值，不等于编译器尚未推断出的 Unknown/Unresolved，也不等于宿主拥有的
`JsObject`。开放值可以被保存、传递、放入开放容器或包装进 `Option<Dynamic>`；只有将其当成 Number、String、
具体 Struct/Enum 或某个 trait 能力使用时，才需要 decode、narrow 或显式 unsafe boundary。真正参数化且不观察
内容的泛型函数可以携带 Dynamic；声称具体内容关系但没有证据的调用继续拒绝。

`&trait-call Trait :method receiver ...` 用于消除不同 trait 的同名方法歧义，不是对 receiver 的强制转换。严格检查会拒绝无法静态识别的 trait/method、已知 Fn 方法签名的错误参数个数，以及在已知实现集合的 receiver（内建类型、静态连贯的 `defstruct`/`defenum`、`(Dyn Trait)`、带 `:where` 约束的泛型、闭合 `defunion`）上不存在的 impl，并在调用点直接报 `E_MISSING_TRAIT_IMPL`（附带已有实现列表）；例如 Number 不会因为显式写了 `Countable` 就获得 `.count`。只有静态实现集合尚未完全确定的动态/不完整局部路径才留待运行时核对。普通业务优先使用带 schema 的接收者方法，让现有 trait 关系参与推断。

普通执行、编译和严格检查只报告可执行的 warning/error，不计算 Dynamic 比例。迁移存量代码时再显式查询具体位置：

```bash
calcit analyze weak-types --only coverage --summary-only
calcit analyze weak-types --only schema-dynamic,unresolved-type-slot,code-dynamic --intent unresolved --format edn
```

## 用具体类型代替裸 `Enum` / `Struct` / `Fn`

类型位置里的裸 `Enum`、`Struct` 接受任意 enum / struct，但丢掉了具体定义：读出的载荷和字段都是 Dynamic，
传给需要具体类型的函数时还要额外的边界证明。裸 `Fn` 丢掉参数和返回类型。
写出具体定义：

```cirru.no-check
; 处理应用自己的操作 enum，而不是任意 enum
:schema $ quote $ Fn app.schema/Op (-> Unit)
; 泛型容器的类型参数同样写具体类型
the (reel.typed/State app.schema/Op app.schema/Store) store
; 回调写出签名
defstruct Button (:on-click $ :: Fn Dynamic (-> Unit))
```

确实接受该族任意成员的位置写 `AnyFn`、`AnyStruct`：它们和裸 `Fn`、`Struct` 是同一个类型，检查、调用和运行时字段校验都一样，只是表明这里有意开放，不报 `E_BROAD_TYPE`（旧的 `AnyEnum` / 裸 `Enum` 已在 `0.63.0` 移除并报 `E_REMOVED_SYNTAX`，请改用名义 `defenum` / `defunion` / `Option` / `Result` 或 trait `:where` 约束）。

```cirru.no-check
; 任意参数个数的回调，例如 memo 辅助函数
:schema $ quote $ Fn AnyFn (List Dynamic) (-> Dynamic)
; 对任意 struct 做反射
:schema $ quote $ Fn AnyStruct AnyStruct (-> Bool)
; 库回调承载应用定义的 struct；现有 `Fn Struct (-> Unit)` 的调用方不受影响
:schema $ quote $ Fn (Fn AnyStruct $ -> Unit) (-> Unit)
```

库需要把调用方的具体类型原样传回时（如 `reel.typed/State` 的操作类型参数），用 `:generics` 类型变量。类型变量不限定为 enum，可以绑定任意类型，所以它不等价于 `Enum`；只对任意 enum 做底层操作的少数位置会继续得到提示。

0.36.0 起检查时裸 `Fn` / `Struct` / `Enum` 报告 `E_BROAD_TYPE` 错误，范围是项目自身的定义代码、examples、tests 和 `:schema`：
`the`、`assert-type`、`unsafe-coerce`、`fn-type`、解码目标、函数返回标注、`defstruct` 字段、`defenum` 载荷和 `deftrait` 成员。

```text
[E_BROAD_TYPE] [Error] bare `Struct` accepts any struct and drops its fields, so field reads return Dynamic; name the concrete struct, such as `app.schema/Point`. Write `AnyStruct` where any struct is intended. @app.main/on-point @3.1.1
```

函数 `:schema` 里参数位置的裸 `Enum` / `Struct`（包括回调参数的参数，如 `Fn (Fn Enum (-> Unit)) …`）会参考本次检查到达的调用点：
所有调用都传同一个具体类型时，提示末尾说明并在 hint 里给出 ``write `app.schema/Op` at arg 1 of …``；调用传了几种具体类型时列出它们，
建议改用 union 或 `:generics`；没有被检查到的调用，或有调用传入的值本身就是裸类型、`::` 匿名 enum、Dynamic 时，不给候选。
统计只覆盖从入口检查到的调用，定义 `:tests` 里的调用不算，所以改完要连同 `:tests` 一起跑。裸 `Fn` 不给候选签名；带类型参数的候选（如 `Option Number`）也不给，参数写法交给作者；剩余参数（`&`）位置不统计。

定义级 `:schema` 写的是定义值自身的种类：`defstruct` 为 `StructDef`，`defenum` 为 `EnumDef`，`deftrait` 为 `Trait`。
`defstruct` / `defenum` 的 `:schema` 写成 `Enum` 或 `Struct` 时，提示改为对应的种类。
裸 `Trait` 和 `StructDef`、`EnumDef`、`Impl` 一样是定义值的种类（一个 trait 本身），不是宽泛类型，任何位置都不提示；写具体 trait 名如 `app.schema/Greeting` 表示实现该 trait 的值，不是这个 trait 定义。

### 限制

- `E_BROAD_TYPE` 让 `--check-only`、严格检查（该定义记为 failed，依赖它的定义记为 blocked）和运行前的预检失败。`edit format` 不改写这些写法：具体类型只有作者知道。
- 内置的 `calcit.core`、`calcit.internal` 等命名空间里对任意 enum / struct 工作的底层 proc 保留宽泛签名，依赖模块的定义不报告。
- `AnyFn` / `AnyStruct` 不约束到某个具体定义，读出的字段和调用结果仍是 Dynamic；能写出具体类型时仍应写具体类型。

### 开放类型的理由 `(:open …)` 与 `W_OPEN_FAMILY`

开放类型（`AnyFn`、`AnyStruct`、`Dynamic`）只应留在确实需要的位置。确认过的签名可在 `Fn` 里加 `:open` 选项写明理由，和 `:generics`、`:features` 同一层；需要显式标记开放宿主边界的 `Ref <T>` 也支持在 `Ref` 后附加可选 `(:open <reason>)` 元数据：

```cirru.no-check
; 对任意 struct 做反射（显示、比较、序列化）
:schema $ quote $ Fn AnyStruct (-> String) (:open :reflect)
; 接收解码前的数据
:schema $ quote $ Fn Dynamic (-> app.schema/Config) (:open :decode)
; 透传 JS 宿主值
:schema $ quote $ Fn Dynamic (-> Unit) (:features :js-ffi) (:open :host)
; 显式宿主开放 Ref 边界
:schema $ quote $ Ref Dynamic (:open :host)
```

公开可用理由为 `:reflect`、`:decode` 和 `:host` 三种（旧 `(:open :cache)` 已在 `0.63.0` 移除并报 `E_REMOVED_SYNTAX`），不改变类型关系：带与不带 `:open` 的同一签名或 `Ref` 在静态类型关系里是等价类型，而格式化、Snapshot 持久化与类型覆盖审计会保留该边界说明。`--static-core` 仍会按 `E_STATIC_CORE_BOUNDARY` 拒绝显式标记为开放边界的 `Ref`。

`calcit.core` 另有保留理由 `:intrinsic`，标在由检查器按接收者或内建规则决定类型的函数上，例如 `filter`、`first`、`get`、`assoc`、`each`。其中 12 个纯数据分派的核心函数（`first`、`last`、`get`、`any?`、`every?`、`each`、`filter`、`map`、`dissoc`、`includes?`、`pairs-map`、`&list:sort-by`）已将按接收者特化的签名直接写在 schema 的 `:cases` 子句中；`any?`、`every?`、`each` 在 `Map K V` 接收者上也已统一为 `Tuple K V` 回调入参。其余涉及字段查找或路径算子的核心函数仍保留内建规则。项目代码在 `Fn` 或 `Ref` 中均不能使用 `:intrinsic`，写了会报 `E_BROAD_TYPE`。

### 按接收者特化的 `:cases` 签名

多态函数可以在 `Fn` schema 中附加 `:cases` 子句，按接收者（第 1 个实参）类型列出多条普通 `Fn` 签名；该能力同时对 `calcit.core` 和用户定义开放：

```cirru.no-check
:schema $ quote $ Fn Dynamic Dynamic
  -> $ Option Dynamic
  :open :reflect
  :cases
    Fn (Map K V) K (-> (Option V)) (:generics K V)
    Fn (List T) Number (-> (Option T)) (:generics T)
    Fn String Number (-> (Option String))
```

- **调用处分派**：检查器按顺序选取第一条第 1 个参数匹配接收者类型的 case，用来检查其余实参（包含内联 lambda 的上下文入参类型推导）并推导返回类型；若接收者是 `Dynamic`、未知或无任何 case 匹配，则回退到外层签名。每条 case 拥有独立的 `:generics`，不与外层签名的泛型名冲突。
- **定义处逐 case 校验与谓词剪枝**：预处理非 `:open :intrinsic` 的 `defn` 时，检查器在通过外层签名检查后，还会将形参绑定为每条 case 声明的 `:args` / `:rest` 与词法 `:generics`，重新检查函数体并验证返回值满足该 case 的返回类型。在 `if` / `cond` 中，当形参已具备具体或泛型 case 类型时，`list?`、`map?`、`set?`、`string?`、`number?`、`bool?`、`nil?`、`non-nil?`、`tag?`、`symbol?`、`fn?`、`enum?`（以及 `calcit.core` 内部原语 `&struct?`、`(&= (&type-of x) :...)`）及其 `not` 组合会静态判定真假并剪除不可达分支，只校验当前 case 命中的分支；若某条 case 的返回值或分支内实参用法与声明冲突，检查器会报错并指明对应的 `:cases` 条目。应用代码不再使用已于 `0.62.0` 移除的 `struct?` / `type-of`，名义分支用 `match`，开放 Struct 转 Map 用 `try-struct->map`，受检动态字段更新用 `try-struct-assoc`。
- **查询渲染**：`calcit query def --summary` 与 `calcit query schema` 会直接从 schema 渲染 `## Cases` 段落（结构化输出中的 `data.cases`）；仅有剩余内建规则的 core 函数才额外展示 `## Checker rules`（`data.checker_rules`）。
- **限制**：`:cases` 内不能嵌套 `:cases`，且每条 case 至少需要一个接收者参数；`calcit.core` 标注 `:open :intrinsic` 的底层内建函数因直接分派到内部原语与动态方法回退，豁免定义处逐 case 函数体校验，改由核心 `:tests` 覆盖。

`calcit analyze weak-types` 把带 `:open` 理由的签名或 `Ref` 里的开放槽位归到 `intentional-open`，不计入 `unresolved` 债务，也不让该定义的 coverage 降为 partial（例如显式声明 `Ref Dynamic (:open :host)` 的 `defref`）；`--intent intentional-open` 可以单独列出这些位置。

0.39.0 起，`Fn` 签名里的 `AnyFn`、`AnyStruct` 必须有理由：签名自身或外层签名（以及外层已声明 `:open` 的 `Ref`）都没有 `:open` 时报 `E_BROAD_TYPE` 错误（#2635）。未标注 `:open` 的裸 `Ref Dynamic` 仍会进入 `W_OPEN_FAMILY` 汇总与弱类型债务统计。entry 启用 `:feature-policy (:dynamic :warn)` 或 `:error` 时，还会检查项目命名空间（不含 `calcit.core` 与依赖库）中未隔离在 `:js-ffi` / `(:open ...)` 边界内的 `Dynamic`、`AnyFn`/`AnyStruct`、`unsafe-coerce` 及未注解 `defref`，分别报告 `W_DYNAMIC_BOUNDARY_REQUIRED` / `E_DYNAMIC_BOUNDARY_REQUIRED`；通用对象安全的封闭多态应优先使用 `Any`（`any:box`/`any:downcast`）或 `(Dyn Trait)`。

在强类型上下文位置，未手写类型标注的匿名 `fn` 回调同样会继承期望入参类型（包含 `Struct` 构造字段及 `assoc` 字段更新、`Map K (Fn ...)` 字面量与 `assoc` 条目、`Some` / `Result :ok` / `Result :err` 与泛型 `Enum` 构造载荷，以及泛型高阶调用中由外层期望结果或后续实参确定的回调输入），同时保持原有的返回证明与严格检查约束不变。

普通 `--check-only` 通过且计数不为零时，在最后打印一行 `Open types: [W_OPEN_FAMILY] …` 汇总（检查失败、`--all-defs` / `--keep-going` / `--incremental` 和运行前的预检不打印），统计项目自身定义 `:schema` 里没有 `:open` 理由的 `AnyFn`、`AnyStruct` 和 `Dynamic` 个数，并指出第一个出现的定义。带 `:open` 的 `Fn` 连同它内部的类型都不计入；依赖库和内置 core 不计入。汇总不算 Notes，不进入 `--format json` 报告，也不改变检查结果。`calcit analyze weak-types` 只列出 Dynamic 的位置，`AnyFn` / `AnyStruct` 的逐处列表暂未提供。

## 定长元组 `Tuple`

`Tuple` 描述长度固定、每个位置类型各自固定的 List，例如二维点 `Tuple Number Number`、属性对 `Tuple Tag String`。运行时它仍是普通 List，native、JS 和 WASM 的表示不变；元组只存在于类型检查中。

```cirru
let
    point $ assert-type ([] 3 4) (Tuple Number Number)
    entry $ assert-type ([] :title |Calcit) (Tuple Tag String)
  let[] (key title) entry
    assert= :title key
    assert= 9 $ &+ (nth point 0) (&str:count title)
```

- **写法**：`Tuple A B …`，至少一个位置；可以嵌套，例如 `List (Tuple Tag Number)`、`Fn (Tuple K V) (-> Bool)`。
- **字面量**：在期望类型是元组的位置（参数、返回值、带 schema 的 `def`、`assert-type`），`[]` 字面量按位置检查，长度不同或某个位置类型不符都会报错。
- **回调尾部**：未手写类型标注的 lambda 以 `[] a b` 结尾时，同样按期望的元组位置检查。返回值声明为 `Fn … (-> (Tuple …))` 时直接返回的 lambda，以及声明为 `List (Tuple …)` 时 `map` / `.map` 的回调都适用（`let` 链的最后一个表达式也算），例如 `defn names (ts) $ .map ts $ fn (t) ([] (:title t) (:done t))` 可以写 schema `Fn (List Task) (-> (List (Tuple String Bool)))`（0.40.0，#2645）。
- **读取**：`let[] (x y) t` 让每个变量得到对应位置的类型。`nth t 0` 的下标必须是字面量，返回该位置的值本身，不包 `Option`（位置总是存在）；越界或非字面量下标报 `E_TUPLE_INDEX`。`let[]` 绑定的变量多于元组长度时报 `E_TUPLE_INDEX`。
- **与 List 的关系**：元素同类型的元组（如 `Tuple Number Number`）可以当作 `List Number` 使用，`first`、`map`、`conj` 等按 List 处理，结果是 `List T`。元素类型不同的元组不能传给任何 List，包括 `List Dynamic`；`List T` 也不能隐式当作元组，长度需要先用 `let[]` 或字面量证明。
- **能力**：`count`、`=`、`str` 对所有元组可用，同构元组还可以 `map`。`rest`、`reverse`、`sort` 这类返回同一类型的 trait 泛型操作不接受元组，因为结果的长度已经变了；需要时先把同构元组作为 `List T` 传入再调用。
- **解码**：`decode-map-as`、`try-decode-map-as`、`parse-cirru-edn-as` 等受检解码在 Native 与 JS 上可以把 `Tuple` 作为目标，也可以作为 `defunion` 的成员；WASM 后端的受检解码目前不支持 `Tuple` 目标。输入必须是长度完全一致的 list，逐位置检查类型；长度不对或某个位置不符时返回解码错误，例如 `expected tuple of 3 items, got 2`。解码结果在运行时仍是普通 list。

### 限制

- 元素类型不同的 `[]` 字面量在没有期望类型时仍推断为 `List Dynamic`，需要元组时写出 schema 或 `assert-type`。
- Map 的 key/value pair 从 0.35.0 起是 `Tuple K V`（`&map:to-list`、`filter`、`map` 回调等，#2547、#2561）。

## 解析成功不等于数据类型验证成功

旧开放解析入口 `json-parse`、`try-parse-json`（`.parse-json`）、`parse-cirru-edn`、`try-parse-cirru-edn`（`.parse-cirru-edn`）已于 `0.62.0` 物理移除（报 `E_REMOVED_CORE_FUNCTION`）。现代文本解析按是否已知目标形状分为两条受检路径：

- **未知结构的纯 EDN / JSON 数据**：使用 `edn:parse`（返回封闭 `Result EdnValue String`，仅接受 `nil`、`bool`、有限 `number`、`string`、`tag`、`symbol`、`list`、`set`、`map` 这 9 种纯 EDN 值，拒绝 `%{}`、`%::`、`::`、`quote`）或 `json:parse`（返回封闭 `Result JsonValue String`），再通过穷尽 `match` 读取字段，或直接将得到的 `EdnValue` / `JsonValue` 传给 `try-decode-map-as`。
- **已知目标形状与静态编解码**：优先在边界使用对称的 `format-cirru-edn-as val T` 与 `try-parse-cirru-edn-as text T`（结构体写成 `{}` 并省略 `None` 字段，枚举写成 `:variant` / `(:: :variant ...)`，同时宽读兼容 `format-cirru-edn` 输出的 `%{} 'Struct ...` 与 `%:: 'Enum 'variant ...` 名义存档），由编译期派生的 `DataShapeGraph` 校验每层结构。若名义结构体中包含 `EdnValue` 字段（例如 `:states (Map CoordKey EdnValue)`），`try-parse-cirru-edn-as` 与 `try-decode-map-as` 都会直接将纯 EDN 子树解码进该字段。若数据已经作为开放值或封闭 wire 值（`EdnValue` / `JsonValue`）传递，再使用 `try-decode-map-as`；它能验证声明的 List、Struct、Enum（含 `:variant` / `[] :variant ...`）与 Tuple 等闭合形状。

两个入口都返回 `Result<T,String>`，`:ok` 只在完整满足对应契约时成立；业务必须显式处理 `:err` 分支，而不是自动插入 unwrap、默认值或 `unsafe-coerce`（包含启动存档安全恢复模式在内的完整示例见 [Cirru EDN](./data/edn.md)）。查询显示 `open` 时，也不应凭调用名字或浅层 `assert-type` 把 payload 当成已验证的具体值。

反方向用 `encode-map-as value TypeExpr`（0.35.0，#2562）：值必须已经是声明的类型，结果是 `decode-map-as` 能读回的开放形状，
满足 `decode-map-as (encode-map-as x T) T` 等于 `x`。Struct 变成 tag 为 key 的 Map，`Option :some x` 字段写 `x`，
`Option :none` 字段省略；Enum 保留名义值，只编码 payload。不再需要手写 `user-to-wire` 一类函数，详见 [Cirru EDN](./data/edn.md)。

```cirru
assert=
  Result :ok $ [] $ [] 1 2
  try-parse-cirru-edn-as "|[] ([] 1 2)" $ quote $ List (List Number)
match
  try-parse-cirru-edn-as "|[] ([] 1 |bad)" $ quote $ List (List Number)
  (:err message)
    assert= true $ message .includes? |[0][1]
  (:ok _) (raise "|无效的嵌套 Number 不应通过验证")
```

后一例语法合法，但第二层 List 的第二个元素是 String；错误保留 `[0][1]` 路径，便于 Agent 定位，
不依赖整段错误文本或给开放解析套 nominal wrapper。这些深层正反例在 native 和生成的 JS 上共享相同 Calcit 测试。
当前 WASM typed EDN parser 只支持已声明的标量及顶层同质标量集合子集；嵌套集合仍明确拒绝，
本例不表示新增 WASM 支持，也不替代 #1538 的通用断言/调用证明收紧。

## 用 `deftype` 声明类型别名

`deftype` 给一个类型表达式起名字，可以带泛型参数。别名只复用底层类型关系，不创建新的运行时包装；需要名义身份时仍应使用 `defstruct` 或 `defenum`。

```bash
calcit edit def app.schema/Vec3 --code 'quote $ deftype Vec3 $ Tuple Number Number Number'
calcit edit def app.schema/Pair --code 'quote $ deftype Pair (:generics A B) (Tuple A B)'
calcit edit def app.schema/Labeler --code 'quote $ deftype Labeler (:generics T) (Fn T (-> String))'
```

之后在 `:schema`、`the`（包括 `(the Labeler $ fn ...)` 或 `(the (Labeler Number) $ fn ...)` 展开函数类型别名；底层 `fn-type` 同样兼容）、`assert-type`、Struct 字段和 Enum payload 里写 `Vec3`（同命名空间、`:refer` 引入）、`schema/Vec3` 或全名，都按 `Tuple Number Number Number` 检查，包括字面量、`nth` / `get` / `let[]`。带泛型的别名写成 `(Pair Number String)`、`(Labeler Number)`，类型参数按位置代入；个数不对报 `E_ARITY`。静态检查、Native 构造验证和 JavaScript codegen 都按同一底层类型判断值。

别名定义的运行时值是 quote 后的类型表达式，例如 `Vec3` 求值为 `(quote $ Tuple Number Number Number)`，只用于查看，不要当作业务数据使用。

旧写法里用值定义充当类型别名（`def Items $ []` 配 `List Number` 等具体或组合 schema，或 `defn` 配 `Fn` schema；`Dynamic`、`Custom`、`StructDef`、`EnumDef` 和 `Trait` 等开放或名义定义 schema 除外）已于 0.58.0 退役，在项目源码的 `:schema`、`the`、`fn-type` 和 `assert-type` 里引用时直接报 `E_UNKNOWN_TYPE_NAME` 并提示换成 `deftype`，迁移步骤见[升级指南](run/upgrade.md#0430-类型别名用-deftype-声明2725)。

限制：

- 循环别名不会退化成 Dynamic，而是作为无法证明的类型关系拒绝。
- 值式别名不能接收泛型实参，需要泛型时改用 `deftype`。
- 没有自动把值式别名改写成 `deftype` 的 `fix` 规则：改写会改变定义的运行时值，而且现有生态里几乎没有这种写法。

## 数值 refinement 只携带边界证明

需要与外部 ABI 的明确宽度对齐时，可使用 `'Int8`、`'UInt8`、`'Int16`、`'UInt16`、`'Int32`、
`'UInt32`、`'Int64`、`'UInt64`、`'Float32` 和 `'Float64`。它们不是新的运行时数值族：native 仍使用
`f64`，JavaScript 仍使用 `Number`。refinement 可以安全地作为 `'Number` 使用；普通 `'Number` 不会隐式收窄，
普通算术结果也回到 `'Number`，避免在数值变化后继续保留失效的范围证明。

从普通数值进入明确边界时，使用 `number->int8`、`number->uint8`、`number->int16`、
`number->uint16`、`number->int32`、`number->uint32`、`number->int64`、`number->uint64`、
`number->float32` 或 `number->float64`。这些函数返回 `Result<目标类型,String>`，不会截断、环绕或静默舍入：
整数目标拒绝非整数、NaN、Infinity、符号错误和越界值，`Int64`/`UInt64` 只接受 JavaScript 与 `f64`
都能连续精确表示的安全整数范围；`Float32` 只接受能原样往返的值。

```cirru
let
    port-result $ number->uint16 8080
  port-result .ok?
```

当前 source-level refinement 与受检转换在 native、JavaScript 后端一致。Component contract 与 Canonical ABI
lowering 也保留这些宽度：整数使用 `i32` / `i64`，浮点数使用 `f32` / `f64`；进入统一 `Number`
表示前后都会检查范围、整数性、符号与精确性，失败直接 trap，不会偷偷降级、截断或舍入。

兼容性的多态 collection facade 可能仍在 core schema 中保留局部 `Dynamic`，或者使用彼此独立、无法表达容器成员关系的泛型，但已知 receiver 会在预处理阶段专门化。例如 `update` 对 `List<T>` 要求 `Number` 索引和 `T -> T` updater，对 `Map<K,V>` 要求 `K` 键和 `V -> V` updater；Struct 则按静态字段类型检查：字段写成 Tag 字面量时，updater 是 `Field -> Field`，inline lambda 的参数直接拿到字段类型（`update t :title $ fn (x) …` 里 `x` 是 String，0.40.0，#2647）。`update-in` 不进入 Struct 字段，仍按已有规则提示改用 `update`。`filter`、`any?` 与 `every?` 对 List/Set 要求 `T -> Bool` predicate，`each` 则约束 callback 输入为 `T`、允许任意返回类型；`map` 对 List/Set 要求 `T -> U` mapper，并把 Set receiver lowering 到 `&set:map`。`foldl` 与 `reduce` 从初始值恢复 accumulator `U`，并要求 reducer 为 `U, T -> U`；原生 `foldl` 只有在 reducer 具有具体且兼容的 `Fn` 签名时才把初始 accumulator 类型保留为返回类型，`DynFn` 仍推断为 `Dynamic`。已知函数与列表字面量的 `apply` 沿用上文的逐位置检查。对非字面量的 `apply f args`，推断具体返回类型需要同质 `List<T>`、成员 `T` 满足函数的所有固定及 rest 参数，并能证明元数。纯 rest 函数无需已知长度。函数、成员类型、参数个数或泛型约束缺少足够证据时，返回仍为 `Dynamic`。此时可改用直接调用，或在开放边界显式处理结果。双参数 `sort` 与 `&list:sort` 保留 `List<T>`，并要求 comparator 为 `T, T -> Number`；函数形式的 `&list:sort-by` 要求 selector 为 `T -> K`，同时保留 Tag 字段选择器兼容路径。List 的 `.apply` 要求函数列表中的每一项共享 `T -> U` 契约，并返回 `List<U>`；它的 direct/method 诊断会用 receiver/input 已绑定的 `T` 显示具体 callback 类型，异构输入或函数列表必须先归一化或拆成多次调用。`interleave` 同样只接受两份 `List<T>` 并返回 `List<T>`；异构数据必须先归一化，或在经过审核的开放边界显式声明 `List<Dynamic>`。单参数自然排序不受影响，Syntax collection 继续使用 phase-aware 开放契约。Map callback 接收运行时的异构 `[key value]` pair；迭代、predicate 与 fold 输入只承诺 `List<Dynamic>`，而 `map` 同时要求 callback 返回另一个 `List<Dynamic>` pair，不会把不同的 `K` / `V` 伪装成同一种成员类型。旧 `map-kv` 已在 0.41.0 删除；Map 变换统一用 `filter-map-kv`，以 `MapEntryDecision :keep key value` 或 `:drop` 让输出 key/value 与 callback payload 保持可证明关联。`get` 同样要求 List/String/Enum 的 `Number` 索引或 Map 的 `K` 键，`includes?` 要求 List/Set 的成员 `T`、Map 的值 `V` 或 String substring；`contains?` 要求 List/String/Enum 的 `Number` 索引、Map 的键 `K` 或 Set 的成员 `T`。`assoc` 会同时约束 List 的索引/成员、Map 的键/值、静态 Struct 字段的值类型，以及 Enum 的 `Number` payload index；Enum payload 可以异构，因此新值在没有精确 variant/slot evidence 时仍保持开放。`dissoc` 会检查全部 rest 参数：List 只能接收 `Number` 索引，Map 的每个键都必须是 `K`。用户函数 schema 的 `:rest` 会逐项检查。原生 proc 按运行时契约区分两类 typed variadic：`&map:dissoc`、`&list:concat` 与 `&merge` 会检查每一个 rest 参数，并在容器不匹配时显示完整成员类型；`[]` 与 `#{}` 的 `Variadic<T>` 只用于推断公共成员类型，异构字面量仍有意回退为 `Dynamic`。未标注的 inline callback 若能从函数体恢复返回类型，也会参与这项检查。不要把 receiver 擦除为 `Dynamic` 来绕过这些关系：在 FFI/open-data adapter 中先校验或转换，再进入集合操作。

对已知 receiver 的集合调用，成员类型会先进入 inline callback 的参数与函数体，再由同一份 contract 检查调用参数和推断返回值。`any?`、`every?` 与 `each` 因而不需要让 callback 暂存未实例化的泛型，也不需要为使用它们的宏增加例外。

通用排序、去重与分组操作按所需最小能力写 `:where` 约束：单参数 `sort` 与函数形式 `&list:sort-by` 的键结果要求 `Compare`（双参数 `sort` 与 `:tag` 选择器保留无约束重载）；`distinct`、`&list:distinct`、`&list:to-set`、`distinct-values`、`frequencies` 与 `group-by` 的键要求 `Eq Hash`；`index-of`、`&list:index-of-from` 与 `&list:last-index-of` 要求 `Eq`。`hash` 与 `compare` 分别约束 `Hash` 与 `Compare`（闭合 `defunion` 若全部成员都满足目标 trait 也可通过）。传入 `Fn`、`Ref`、`BufList` 等未实现对应能力的类型会报告 `E_GENERIC_WHERE_BOUND_MISMATCH`；需要开放比较/哈希的底层边界继续使用 `&=`、`&compare`、`&hash`。

## 严格检查与迁移清单

新项目以默认严格预处理和实际目标测试作为发布门禁：

```bash
calcit calcit.cirru --check-only
calcit calcit.cirru --entry test
```

`analyze weak-types --only coverage` 与 `analyze weak-types` 只帮助定位迁移清单，不决定程序是否类型正确，也不输出 Dynamic 比例、shape/family 排名或另一套关系判断。需要清理时使用 kind、intent、definition、path 和 detail 回到源码；值能否进入 typed code 只由严格预处理诊断决定。

对于省略 schema、且编译器已经能够证明完整契约的封闭 helper，`weak-types`（含 `coverage` 视图）使用同一份推断结果；增量分析也遵循这一规则。删除这类冗余标注不应增加迁移债务。分析不会把推断结果写回源码，也不会替换显式 `Dynamic`；推断失败的定义仍按原有缺失契约报告。

`analyze quality` 与 baseline 已在 0.41.0 删除，迁移见 [升级说明](run/upgrade.md)。

升级到 0.41.0 时，从 CI 删掉 baseline 命令和 baseline 文件。代码能否进入具体类型由同一套类型证明决定，不以 coverage 或 Dynamic 数量充当正确性证明。

## Option / Result 组合

优先让 `Option` / `Result` 的方法表达类型流，而不是逐层 `unwrap` 或调用
`option:*` / `result:*` 的函数形式：

```cirru.no-check
user .and-then $ fn (user)
  (get user :profile) .and-then $ fn (profile) (get profile :name)

loaded .and-then $ fn (value) (validate value)
```

备用来源使用 `.or-else`。`.unwrap-or` 只用于确实需要默认值的终点，`.map` 用于同步转换，`.and-then` 用于下一个仍可能失败的操作。保留 `Option` 本身能让类型系统持续检查缺失路径；不要为了集合判断而把它解成 `nil`。

多个连续的 Option 或 Result 步骤嵌套使用接收者 `.and-then`，让错误类型的转换
保持可见：

```cirru.no-check
let
    source $ fs:path |data.cirru
    content-result source.read-text
  content-result.and-then $ fn (content)
    (parse-data content) .and-then $ fn (data)
      save-data data
```

先用 `fs:path` 把 UTF-8 String 提升为 nominal `FsPath`，再调用 `.read-text`、
`.read-dir`、`.walk-dir` 或 `.write-text!`，这些方法返回 `Result<...,String>`。
String 本身不携带文件系统语义；旧 `try-read-file` / `try-write-file` 已退役，
先通过 `fs:path` 构造路径再调用 `.read-text` / `.write-text!`。旧 `.write-text` 已在 0.29.0 退役，
调用会报告 `E_REMOVED_SYNTAX`；`try-read-dir` 与底层 raising procedures 暂留为兼容入口。
各入口的迁移窗口和保留原因见[升级指南](run/upgrade.md)，首选命名与失败合同见[API 角色](features/api-roles.md)。
这些文件效果支持 native 与生成的 JavaScript。WASI 0.3 Component command 目前支持基于
preopen 的 `.read-text` / `.write-text!`（UTF-8，最多 4 MiB）。写入采用 create + truncate，
失败可能留下截断或部分内容，不是原子替换；超限在打开前拒绝。`.read-dir` 和 `.walk-dir`
仍待实现。core WASM 明确拒绝宿主文件效果。

需要同步等待时使用 `wait-ms`，让缺少宿主能力或等待失败继续保留在
`Result<Unit,String>` 中。参数是明确的整数毫秒，不接受隐式舍入；异步调度仍使用
独立的 callback/task API，不把两种控制流混成一个动态接口。

Native 异步 FFI capability 也遵循相同边界原则。模块适配层用 `ffi:task`、
`ffi:response` 把不透明 AnyRef 提升为 nominal `FfiTask`、`FfiResponse`，业务层调用
`.cancel!`、`.cancel-with!`、`.resolve!`、`.reject!`。旧名暂留兼容。raw 字段保持 `Dynamic`，但
reason/payload 使用方法级泛型，因此不会为了宿主编码而抹掉调用侧类型。底层
`&ffi-task-cancel`、`&ffi-response-*` 只作为适配与兼容入口。

普通组合函数以接收者方法
作为公开形式，`option:*` / `result:*` 直接函数调用主要保留给 core lowering。

## get-in / assoc-in / update-in（`0.64.0` 起已弃用）

> `get-in`、`assoc-in`、`update-in` 与 `dissoc-in` 已于 `0.65.0` 物理移除（继续调用报 `E_REMOVED_CORE_FUNCTION`）。固定字段业务数据定义名义 `defstruct` 并使用 `(:field value)` / `.with`，嵌套 `Map` / `List` 改用显式 `.get` / `match` 链与带类型的递归更新（`.assoc` / `.dissoc`）。以下为历史迁移参考：

`get-in` 是可能失败的开放数据访问，返回 `Result<T, PathError>`；开放输入通常为 `Result<Dynamic, PathError>`。路径缺失或遍历到 nil 返回 `PathError :missing`，中间值形状错误返回 `PathError :shape message`，不能都按旧 Option 的缺失分支处理。当接收者是完整类型的嵌套 Map、路径是非空字面量时，编译器会保留叶子类型，并把路径访问/重建展开为类型化链；调用参数仍按源码顺序各求值一次。`update-in` 的 updater 仍接收 `Option<Leaf>`，重建结果保留同质 Map 类型。空路径查询返回成功的非 nil 接收者；空路径更新仍用 Option 传递整个接收者，回调输出可以是不同类型。版本边界和错误处理见[路径查询迁移](run/upgrade.md#get-in-result)。

动态接收者、动态路径和混合容器仍是明确的兼容边界，会保留动态路径 API。新代码在数据形状已知时优先使用直接 `.get`、Option 组合和名义字段访问；只有开放数据才使用路径 API。不要用路径函数绕过 Struct 字段检查：Struct 应使用 `(:field value)` 或 `value.:field`，字段可缺失就把字段声明为 `Option<T>`。

已知 Map 前缀下面有 Dynamic 时，不必把整个写入结果也降成 Dynamic。非空字面量
路径的已知 key 与 Map key 类型匹配后，`assoc-in` / `update-in` 可以保留成功结果的
Map 前缀类型，例如 `Map<Tag, Dynamic>`；子节点仍是 Dynamic，使用前仍须检查。
这只是结果类型证明，不会展开未知遍历或证明深层字段存在。空/未知路径、错误 key
及替换已知 leaf 家族不能据此获得原 Map 类型；公开运行时检查、失败和求值顺序不变。
开放 Map 遍历仍受 WASM/WASI 的 nil 类型证据限制，不因前缀推断改善而自动可编译。

开放路径的回调输入是 `Option<Dynamic>`，输出类型与输入独立；具体使用 payload 前先 decode 或 narrow。声明 `Option<Number>` 的回调不能证明开放数据本来就是 Number，也不能仅凭返回 Number 把输入收窄。缺失仍为 `Option :none`，存在 nil 的叶子与缺失分支不混同。升级步骤见[开放路径更新合同](run/upgrade.md#0300-开放路径更新合同)。

`Map<K,V>` receiver 的 `.get`，`List<T>` receiver 的 `.get`、`.first`、`.last`，以及 String、Enum receiver 的 `.get`、`.nth`、`.first`、`.last`，会在 preprocess 阶段降低为对应类型的 `&scope:*` primitive 与显式 Option 构造，不再执行通用函数中的 receiver type predicates。对应的前缀形式保持兼容并使用同一 lowering；业务代码优先使用 receiver 形式来保留类型意图。

对 `update-in` 的缺失值给默认值或明确处理 `Option :none`，不要无条件 unwrap：

```cirru.no-check
update-in data ([] :settings :retries)
  fn (current) (current .unwrap-or 0)
```

## Enum 构造

Struct 也支持同样的类型化头部调用：

```cirru.no-check
defstruct Profile (:name String)
  :bio $ quote $ Option String

Profile :name |Ada
```

参数必须是 `:field value` 对，必填字段不能省略；末尾声明为 `Option<T>`
的字段可以省略，Calcit 会补成 `Option :none`。需要显式控制所有字段时使用
`%{} Profile ...` 并完整提供字段。`%{}?` 与底层 `&%{}?` 已退役，
会以 `E_NIL_LITERAL_FORBIDDEN` 拒绝；不要用隐式 `nil`
模拟可缺失字段。

已知 Enum 定义时使用头部调用：

```cirru.no-check
Some value

Result :err message
```

Calcit 会根据 Enum 定义检查 variant 和 payload，并在预处理阶段生成命名构造。自 `0.64.0` 起，用户命名空间禁止直接调用裸 `::`、`%{}`（含具名与动态形式）与 `?{}`（报 `E_LEGACY_SYNTAX`，Struct 统一使用直接构造器），`foldr-shortcut` 回调也已收敛为具名 `ControlFlow<U>`（`ControlFlow :break v` / `ControlFlow :continue next`）。

## 封闭 JSON 值（JsonValue）

`calcit.core/JsonValue` 是递归封闭的名义 Enum，用来在 Native、JavaScript 与 WASM/WASI 上无 `Dynamic` 地解析、匹配与格式化任意 JSON 数据：

```cirru.no-check
defenum JsonValue
  :null
  :bool Bool
  :number Number
  :string String
  :array $ List JsonValue
  :object $ Map String JsonValue
```

使用 `json:parse` 解析 RFC 8259 JSON 文本，返回 `Result JsonValue String`；语法错误或溢出数值返回 `Result :err String`。
使用 `.to-json` / `.to-json-pretty`（或函数形式 `json:stringify` / `json:pretty`）将 `JsonValue` 格式化为紧凑或两空格缩进的 JSON 文本：

```cirru
let
    parsed $ json:parse "|{\"ok\":true,\"items\":[1,\"a\",null]}"
  match parsed
    (:ok value)
      do
        assert-type value JsonValue
        assert= (Result :ok value) (json:parse (.to-json value))
        assert= (Result :ok value) (json:parse (.to-json-pretty value))
    (:err msg) (raise msg)
```

`JsonValue` 的对象键使用 `String`（`Map String JsonValue`），在 Native、JS 与 WASM/WASI 上都能无动态反射地解析编译期未知的任意 JSON 键名，并且不需要为动态 JSON 标量启用 boxed scalar ABI（旧式返回 `Result Dynamic String` 的 `json-parse` / `try-parse-json` / `.parse-json` 已在 `0.62.0` 物理移除）。

## 封闭 Cirru EDN 值（EdnValue）

`calcit.core/EdnValue` 是递归封闭的名义 Enum，用来在 Native、JavaScript 与 WASM/WASI 上无 `Dynamic` 地解析、匹配与格式化任意 Cirru EDN 数据：

```cirru.no-check
defenum EdnValue
  :nil
  :bool Bool
  :number Number
  :string String
  :tag String
  :symbol String
  :list $ List EdnValue
  :set $ Set EdnValue
  :map $ Map EdnValue EdnValue
```

使用 `edn:parse` 解析纯 Cirru EDN 文本，返回 `Result EdnValue String`；仅接受上述 9 种纯封闭 EDN 数据，遇到语法错误、非有限数值或 `%{}`、`%::`、`::`、`quote` 等名义/语法扩展时返回 `Result :err String`。
使用 `.to-edn`（或函数形式 `edn:format`）将 `EdnValue` 格式化为单行纯 Cirru EDN 文本；若需要持久化并恢复静态 `defstruct` / `defenum`，请优先使用 `format-cirru-edn-as` 搭配 `try-parse-cirru-edn-as`（`try-parse-cirru-edn-as` 也宽读兼容 `format-cirru-edn` 的名义输出；当名义结构体包含 `EdnValue` 字段时，两者均可将纯 EDN 子树直接解码进该字段）：

```cirru
let
    parsed $ edn:parse "|{} (:ok true) (:items ([] 1 |a nil)) (:tags (#{} :x :y))"
  match parsed
    (:ok value)
      do
        assert-type value EdnValue
        assert= (Result :ok value) (edn:parse (.to-edn value))
        assert= (Result :ok value) (edn:parse (edn:format value))
    (:err msg) (raise msg)
```

```cirru
defstruct PluginEntry (:name String)
  :config EdnValue

let
    entry $ PluginEntry :name |search :config
      EdnValue :map $ {}
        (EdnValue :tag |limit) (EdnValue :number 20)
    wire $ format-cirru-edn entry
  assert= (Result :ok entry) (try-parse-cirru-edn-as wire PluginEntry)
  assert= (Result :ok entry)
    try-parse-cirru-edn-as "|%{} :PluginEntry (:name |search) (:config ({} (:limit 20)))" PluginEntry
  assert= true $ (edn:parse wire) .err?
```

`EdnValue` 将 `:tag` 与 `:symbol` 的名称保存为 `String`，并支持递归 `Set EdnValue` 与 `Map EdnValue EdnValue`，因此在 Native、JS 与 WASM/WASI 上都能无动态反射地解析编译期未知的任意 tag/symbol 与嵌套集合（旧式返回 `Result Dynamic String` 的 `parse-cirru-edn` / `try-parse-cirru-edn` / `.parse-cirru-edn` 已在 `0.62.0` 物理移除）。

### 异构 EDN 集合去重与开放排序

`distinct`、`distinct-values` 与单参数 `sort` 保持严格的 `Eq` / `Hash` / `Compare` 泛型约束，`List Dynamic` 与 `Map String Dynamic` 仍会报 `E_GENERIC_WHERE_BOUND_MISMATCH`。开放或异构数据请在输入边界收敛为封闭表示后再处理：

1. **封闭名义表示 `EdnValue`（支持 Native / JS / WASM）**：先用 `edn:parse` 将文本解析为 `EdnValue`（或匹配 `EdnValue :list` / `EdnValue :map`），再直接调用 `distinct` / `distinct-values`（`EdnValue` 已实现 `Eq` / `Hash`）；如需对 `EdnValue` 列表排序，由于 `EdnValue` 未实现 `Compare`，请通过 `&list:sort` / `.sort-by` 提供显式比较器：

```cirru
match (edn:parse "|[] :k |k ({} (:a 1) (:b 2)) ({} (:b 2) (:a 1))")
  (:err msg) (raise msg)
  (:ok value)
    match value
      (:list items)
        do
          assert= (edn:parse "|[] :k |k ({} (:a 1) (:b 2))")
            Result :ok $ EdnValue :list $ distinct items
          &list:sort items $ fn (a b) (&compare (edn:format a) (edn:format b))
      _ $ raise "|expected an EDN list"
```

2. **开放 `Struct` / `Map` 结构深比较（如保存补丁对比）**：对于无法收窄为同一静态类型、且可能包含 `Struct`、`CirruQuote` 与额外元数据字段的值比较（例如 `FileEntry` / `CodeEntry` 持久化对比），直接使用正式公开的受审计二元深比较 `&=`；涉及宿主对象身份判断时使用 `identical?`。

- 早期曾作为过渡入口的 `edn:from-dynamic`、`edn:distinct` 与 `edn:sort` 已在 `0.62.0` 移除；异构数据统一通过 `edn:parse`（`EdnValue`）、`json:parse`（`JsonValue`）、`try-decode-map-as` 或 `any:box` / `Any` 在输入边界收口。

## 封闭存在容器 `Any`（`any:box` / `any:downcast`）

`Any` 是零元内建封闭类型，用于在严格静态检查与跨后端运行时中传递编译期封闭的单态值（例如 `Map String Any` 状态表或异构组件载荷）。与开放的 `Dynamic` 不同，具体类型不会隐式放宽为 `Any`，`Any` 与 `Dynamic` 之间也不互通；值只能通过 `any:box` 装箱进入 `Any`，并通过 `any:downcast` 按规范 `TypeId` 解箱为 `Option T`。

```cirru
let
    boxed $ any:box 42
    heterogeneous $ assert-type
      {}
        |count $ any:box 1
        |label $ any:box |ok
      Map String Any
  assert= "|(&any-box)" $ .debug boxed
  assert= false $ &= (any:box false) (any:box 0)
  match (any:downcast boxed Number)
    (:some v) (assert= 43 (&+ v 1))
    (:none) (assert= true false)
  match (any:downcast boxed String)
    (:some _) (assert= true false)
    (:none) (assert= true true)
  match (get heterogeneous |label)
    (:some item)
      match (any:downcast item String)
        (:some text) (assert= |ok text)
        (:none) (assert= true false)
    (:none) (assert= true false)
```

`any:box` 在编译期推导值类型并展开 `deftype` 别名，递归拒绝 `Dynamic`、未绑定 `TypeVar`、`DynFn`、`AnyFn`/`AnyStruct`、未解析的 `TypeSlot`、非外部裸 `Trait` 与包含 `Never`（如裸 `[]`、`None`）的开放或非单态类型（报 `E_ANY_OPEN_TYPE`）。`any:downcast` 要求首个实参已证明为 `Any`（非 `Any` 或 `Dynamic` 报 `E_ANY_OPEN_TYPE`），按精确 `TypeId` 比对（例如 `Int32` 与 `Number` 互不匹配，`defunion` 仅匹配其自身联合类型）。`Any` 只静态实现 `Debug`（统一输出 `(&any-box)`），不静态实现 `Eq` / `Hash` / `Compare`，而运行时的 `=` 与 `&hash` 在 Native、JS 和 WASM 上均按 `(type_id, value)` 比较与哈希。

在泛型函数（`:generics T`）内对类型参数 `T` 调用 `any:box` 或 `any:downcast` 会被拒绝（`E_ANY_OPEN_TYPE`），这是封闭 `Any` 的健壮性不变量：Native 与 JS 后端采用泛型擦除，运行时值并不保留完整静态类型（例如空列表 `[]` 无法区分 `List Number` 与 `List String`、`None` 无法区分 `Option Number` 与 `Option String`、JS 数值擦除 `Int32`/`Number`），不能在无单态证据的情况下安全生成规范 `TypeId`。需要通用缓存或异构容器时，请在单态调用点（或通过 `defmacro` 在调用点展开 `any:box` / `any:downcast`）完成装箱与解箱，再把 `Any` 传入通用函数。

### 限制

- 旧式 `%::` 构造器已于 `0.48.0` 物理移除（调用报 `E_REMOVED_CORE_FUNCTION`），具名 Enum 统一使用顶层 `defenum` 直接构造器。
- `json:parse` 在 WASM/WASI 上沿用现有 JSON 解析上限（输入 64 KiB、单数组 4096 项、单对象 2048 项、嵌套深度 32），超限时返回 `Result :err`。
- `json:stringify` / `.to-json` 对 `JsonValue :number` 中的非有限浮点数沿用 `json-stringify` 的报错语义。
- `edn:parse` 仅解码上述 9 种核心 Cirru EDN 值（不支持 `%{} `、`%::`、`::`、`quote`、`atom` 等扩展宿主构造）；在 WASM/WASI 上限制输入大小 64 KiB 与嵌套深度 32，超限时返回 `Result :err`。
- `edn:format` / `.to-edn` 对 `EdnValue :number` 中的非有限浮点数沿用 `json-stringify` 的报错语义。
- `any:box`、`any:downcast` 仅接受封闭单态类型，`Any` 不支持零元以外的类型实参（如 `Any Number`），且不可直接通过 `json-stringify`、`to-cirru-edn` 或 `encode-map-as` 序列化。
