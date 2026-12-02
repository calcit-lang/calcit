---
title: "JavaScript Interop"
scope: "core"
kind: "reference"
category: "features"
aliases:
  - "javascript interop"
  - "js interop"
  - "promise"
  - "js-await"
entry_for:
  - "js-await"
  - "js-get"
  - "js-set"
  - "js-present?"
  - "hint-fn"
  - ".!"
  - ".-"
---

# JavaScript Interop

Calcit keeps JavaScript interop deliberately small and explicit. Use this page
as a decision guide:

1. Keep host values opaque at the boundary.
2. Put raw host operations in a small adapter function with `:js-ffi`.
3. Prefer an external trait when a host object has a stable field/method shape.
4. Return ordinary Calcit `Struct`/`Enum`/`Option`/`Result` data to application code.

The syntax reference is at the end; the earlier sections explain the safety
and portability rules that apply to every form.

## 多份编译产物的内建 trait 分发

同一 realm 内的多份编译产物共享一份配对的 `@calcit/procs` 时，后加载的 core 不会覆盖前一份 core 已持有的内建 trait 分发。显式 trait 调用、`assert-traits` 及其依赖的内建 trait 按各自的 trait 对象查找实现；名称相同的独立 trait 不会因此互认，同一 nominal trait 的重复实现仍会在分发时拒绝。

普通动态方法继续使用最新注册表。为同一个 trait 对象重新注册某类接收者时，只更新这一组合，不影响它已注册的其他接收者类型。本规则不改变名义值或定义的相等语义，也不保证不同 CLI/runtime 版本混用时兼容。

## 1. Boundary model: opaque first, typed second

Raw JavaScript values are not ordinary `Dynamic` Calcit values. Property reads,
native method calls, `aget`, untyped `js-get`, and arbitrary `js/...` calls are
conservatively inferred as `JsNullish<JsObject>`. The deliberate exception is
`js/typeof`, whose JavaScript-language result is always inferred as `String`:

- `JsNullish` is reserved for the actual JavaScript `null`/`undefined` boundary;
  it is deliberately distinct from inferred nil joins and nominal `Option`
  (legacy `Optional` was removed in 0.33.0).
- `JsObject` is an opaque host value. A `js-present?`/`js-nullish?` check proves only that the
  value is present; it does not prove that the payload is a Calcit `String`,
  `Number`, struct, or collection.
- Before passing the value into strongly typed Calcit code, validate/convert it
  with a boundary decoder. `unsafe-coerce` is available only when an external
  API contract is trusted and the unchecked conversion is intentional.

Plain `.-name` and `.!name` dereference their receiver. If the receiver is a
`JsNullish<JsObject>`, strict project source fails with
`E_JS_FFI_NULLABLE_DEREF`; compatibility mode reports
`E_JS_FFI_NULLABLE_DEREF`. Use `.?-name`/`.?!name`, or narrow the receiver
before dereferencing it.

Functions containing raw interop should declare `:features $ #{} :js-ffi` in
their schema. The feature identifies the boundary but does not suppress
nullable dereference or strong-type mismatch diagnostics.

Use `js-nullish?` and `js-present?` to narrow a JavaScript boundary. Applying
`nil?`/`non-nil?` fails strict project source with
`E_JS_FFI_NULLABLE_PREDICATE`; compatibility mode reports
`E_JS_FFI_NULLABLE_PREDICATE`. Convert explicitly with
`js-nullish->option` only after accepting the opaque payload contract; generic
`nil->option` does not accept `JsNullish<T>`.

## 2. Capability and target policy

### 2.1 Capability policy

The active entry controls how an unmarked host operation is handled. Existing
projects default to `:allow` for migration; use `:warn` to inventory call sites
or `:error` to reject them during preprocessing:

```cirru.no-check
:feature-policy $ {}
  :js-ffi :error
```

Under the default strict diagnostics, when the selected entry omits `:js-ffi`, the
effective in-memory default is `:error`; running the check never rewrites the
Snapshot. An explicitly configured `:allow` or `:warn` remains available while
migrating an older entry. Inspect and update the selected entry without hand
editing the Snapshot:

```bash
calcit config show
calcit config set feature-policy.js-ffi error
calcit config set --entry browser feature-policy.js-ffi warn
```

The gate applies to `js/...`, JavaScript syntax such as `new` and `js-await`,
native `.-`/`.!` access, typed external-object access, and host
`unsafe-coerce`. It is lexical: a normal function may call a typed FFI wrapper
without declaring `:js-ffi`; only the wrapper's own implementation body needs
the feature. An anonymous function uses the feature declared in its own
`hint-fn` schema.

默认严格诊断对 `unsafe-coerce` 增加了跨后端约束：当前函数的结构化 schema 必须声明 `:js-ffi`，
否则预处理报 `E_UNSCOPED_UNSAFE_COERCE`。类似 adapter 的命名空间名称只能作为盘点线索，不能代替能力声明。
恢复类型擦除缓存（如 memo 表）中的 Calcit 值不属于 FFI，改用 `:erased-cache`，它只放行 `unsafe-coerce`，不授予宿主能力。
经过作用域检查的转换仍应接受审阅，但严格编译不会按其出现次数运行独立质量预算。
默认检查带有断言证明（#2121）：`:js-ffi` 里转换到非 host 目标（如 `unsafe-coerce raw String`）只是作用域内允许的写法，
不证明函数的具体返回类型，会报 `E_FN_RETURN_UNPROVEN`；返回 Calcit 值时用 `string?` 一类 kind 守卫或受检 decoder 收窄。

`calcit edit ffi` 修改的是 CodeEntry 的导出/宿主元数据，**不会**给函数体授予词法 `:js-ffi` 权限。
已有完整 `Fn` schema 时，可只增加这一项 feature，不必重写参数、返回类型、泛型及其他 feature：

```bash
calcit calcit.cirru edit schema 'app.js_adapter/read-day' --add-feature js-ffi
```

若 schema 仍为 `Dynamic` 或其他非 `Fn` 类型，此命令会拒绝修改；先声明准确的 `Fn` 签名，
并把宿主值检查/转换局限在小型 adapter 中，不要为通过检查而扩大业务层的 `Dynamic`。
需要预览、过期 revision 拒绝和原子提交时，将同一操作放入现有 `edit transaction`：

```bash
calcit calcit.cirru edit transaction \
  --code '[] $ [] |edit |schema |app.js_adapter/read-day |--add-feature |js-ffi' \
  --dry-run --format edn
```

确认预览后，带上结果里的 `original-revision` 作为 `--expect-revision` 再执行同一事务；
重复添加同一 feature 不会再次改写 Snapshot。对 dayjs 等第三方对象，优先用 typed adapter 或
external-object trait 暴露稳定接口，并在 Calcit 测试中覆盖有效和无效宿主值。

为定义设置 `:ffi :js` 实现时，先声明完整 `Fn` schema 和 `:js-ffi` feature，
再用一次 `edit ffi` 提供完整的 `:inline` 或 `:file` 以及显式 `:browser` / `:node`
target；也可按这个顺序放进同一个受保护事务。直接编辑与事务 dry-run 都会在写入前
复用这些合同检查。来源、target、ABI 类型或声明不合法时，Snapshot 保持原字节不变。
已有 JS 实现的 schema 修改也必须保留有效合同；要移除签名，先清除该实现元数据。
这些检查不读取或执行外部 JS 文件，源文件语法与运行时行为仍由目标构建和测试验证。

### 2.2 Host target policy

Entries can additionally declare an explicit host target:

```cirru.no-check
:target :browser
```

Supported targets are `:browser`, `:node`, `:native`, and `:wasm`. A definition's
`:ffi` metadata may add `:target :browser` or `:target :node`; an external-object
operation or a raw host operation in that definition then fails before codegen
when the selected entry targets another host. Omitting `:target` preserves
legacy projects and disables this target-specific check.

### 2.3 Audit untyped access points

`.-name`, `.!name`, `.?-name`, `.?!name`, `aget`, `aset`, `js-get`, and `js-set` against a bare
`JsObject` receiver have no field or method contract. When the member key is a
literal, strict project source rejects the access with
`E_UNTYPED_JS_OBJECT_ACCESS`; declare the smallest external-object trait and
coerce the host value to that trait inside the lexical adapter. Compatibility
mode can inventory the same sites as `W_JS_FFI_UNTYPED_ACCESS` with
`--warn-dyn-method`. A dynamic (non-literal) key retains explicit raw lookup
semantics, while receivers that already carry trait or nullable evidence are
handled by their dedicated checks.

## 3. Typed adapters and external objects

An adapter should have one job: turn a host value or host failure into a stable
Calcit value. Keep `unsafe-coerce`, raw `js/...`, and native member access in
that adapter; callers should see only its ordinary schema.

### 3.1 ES modules with typed adapters

npm 包沿用普通 namespace 导入规则；原始宿主调用集中在小型适配器中，应用通过普通 Calcit
schema 使用它。`:refer` 引用实际的命名导出，`:default` 引用实际的默认导出：

```cirru.no-check
ns app.npm.ids $ :require $ |nanoid :refer (nanoid)

defn make-id (size)
  let
      generate $ unsafe-coerce nanoid $ Fn Number $ -> String
    generate size
```

区分导入规则中的别名和运行时值：

- `|pkg :refer $ member`：`member` 是包实际导出的值，可以是函数，也可以是对象。
- `|pkg :default module-value`：`module-value` 是包的默认导出；只有包确实提供相应默认导出时才能使用，不等同于 ESM namespace 对象。
- `|pkg :as pkg-alias`：通过 `pkg-alias/member` 引用命名导出；裸 `pkg-alias` 只是 namespace 别名，不能直接作为值传给 `js-cast` 或其他函数。

当接收方只要求开放 `Fn`（可调用的值，不带具体签名）时，将函数导出先绑定到局部值，
再用 `fn?` 检查这个局部值。以下适配器假设已通过普通 Calcit import 引入
`register-language!`，其第二个参数要求开放 `Fn`。先在 `:require` 中写 `|pkg :default language-export`，
将包实际的默认函数导出绑定为 `language-export`（`pkg` 替换为所用包名），再使用以下适配器。
适配器的 schema 声明 `:js-ffi`：

```cirru.no-check
defn register-language-adapter! ()
  hint-fn $ Fn (-> Unit) (:features :js-ffi)
  let
      language language-export
    if (fn? language) (register-language! |clojure language) (raise |Expected-language-function)
```

此写法只读取一次导出并保留函数身份；局部值守卫建立开放 `Fn` 的证据。
直接写 `fn? language-export` 检查导入名，不会为后续的导入引用建立同样的局部窄化证据。
`JsNullish` 的存在检查只证明非 `null`/`undefined`，与函数 kind 检查分别负责不同边界。

开放 `Fn` 不证明参数、返回值或 async 合同。接收方要求完整函数签名时，应在小型 typed FFI
边界准确声明并测试该合同；不能把局部 `fn?` 当作完整签名证明。
函数也不是闭合数据，不能用 `decode-map-as value 'Fn` 代替 callable kind 检查。
上述开放 `Fn` 场景不需要 `unsafe-coerce`。

若默认或命名导出确实提供所需模块对象，在声明 `:js-ffi` 的适配器内，用 `js-cast value 'ApiHost`
检查最小 external-object trait。成功转换保留同一个 JS 对象；随后通过声明的方法调用。
直接访问未声明的 `JsObject` 成员仍会被严格检查拒绝，导入对象并不自动补齐成员合同。

`js-cast` 只检查字段存在及方法为函数，不证明 JS 返回值、可空返回或 Promise payload；
这些合同仍须准确声明并测试。确有必要的 `unsafe-coerce` 也只断言已有值的类型，不执行上述
成员检查，更不能把未绑定的 namespace 别名变成对象。应用侧继续使用适配器的普通类型化接口。

当前普通 `:as` 规则没有把 ESM namespace 对象本身作为 Calcit 值的写法。若包没有导出所需对象，
沿用限定名调用实际导出，在适配器中保留真实合同；不要假造 default 导出、返回类型或修改生成的 JS
来绕过该限制。新增 namespace-value 能力需要另行设计，不是 `js-cast` 的隐含行为。

Audit these exceptional assertions without executing the program:

```bash
calcit analyze weak-types --only unsafe-coerce
calcit analyze weak-types --ffi-evidence --format edn
```

The report gives each assertion's `code@...` Snapshot path and declared target
schema. JSON also records only static boundary evidence: the source form,
whether the definition declares `:js-ffi`, and whether its namespace follows
the `js-ffi.raw.*` adapter convention. Treat the result as a runtime-contract
checklist: keep the assertion in one adapter, test accepted host values and
rejected shapes, then return a normal Calcit `Option`, `Result`, struct, or enum
to application code.

The opt-in FFI evidence view groups raw operations by definition and classifies
browser, Node, npm-import, WebGPU, and unknown-host boundaries. It reports
Snapshot paths, nullable and unsafe evidence, statically visible callers, and
review-only exact-schema helper, trait, and adapter candidates. Installed
dependency helpers are listed before project-local matches. This is migration
evidence, not a second type checker: it never infers runtime trust, chooses
`Option`/`Result` semantics, narrows `Dynamic`, or writes source. Cirru EDN is
the canonical machine-readable output; select JSON only for interoperability.

For example, the host name can differ from the Calcit name while the field type
stays visible to the type checker:

```cirru.no-check
deftrait StorageHost (:length 'Number)
  .get-item $ Fn StorageHost String
    -> $ JsNullish String

:ffi $ {} (:backend :js) (:kind :external-object)
  :names $ {} $ :get-item |getItem
```

Inspect the resulting contract with:

```text
calcit query def namespace/StorageHost --format json
```

The output includes the schema and `ffi` metadata, including host member names,
target, and writable fields. This makes the snapshot auditable without reading
generated JavaScript.

External trait members translate common Calcit names by default:
`text-content → textContent`, `matches? → matches`, and `set-item! → setItem`.
For any exception, declare the exact JavaScript key in the trait's `:ffi
:names` map. The override is emitted with bracket access, so keys containing
punctuation are supported.

`js-get` and `js-set` also use external trait field declarations when both the
receiver type and key are static. A tag or string literal key is checked against
the trait: `js-get` returns `JsNullish<FieldType>`, while `js-set` checks the
assigned value and emits the mapped JavaScript property name. Unknown fields
report `E_JS_FFI_UNKNOWN_FIELD`; incompatible writes report
`E_JS_FFI_FIELD_TYPE_MISMATCH`. External fields are read-only by default. Add
only the fields that a host API permits to `:ffi :writable`; otherwise `js-set`
reports `E_JS_FFI_FIELD_READONLY` under a `:warn` or `:error` policy.

`E_JS_FFI_UNKNOWN_FIELD` 的修复先核对实际宿主与接收者能力。优先复用只声明宿主确实支持
成员的最小 external-object capability，需要窄化时在 `:js-ffi` 边界通过 `js-cast` 受检转换；
检查范围见本页“方法调用体验”。同一静态字段改为动态 key 或 raw 访问只是绕过声明，
不会获得字段类型证明；真正开放的宿主访问继续遵循下文的显式动态边界说明。

`calcit query def namespace/name --format json` includes the normalized `ffi` metadata.
The human-readable form prints an `FFI:` line, making `:names`, `:writable`,
`:backend`, `:kind`, and `:target` inspectable without opening the snapshot.

```cirru.no-check
:ffi $ {}
  :backend :js
  :kind :external-object
  :writable $ #{} :value :checked
```

```cirru.no-check
defn clear-input (element)
  js-set element :value |
```

Dynamic keys retain raw JavaScript semantics. Use `aget`/`aset` when bypassing
the external trait contract is intentional. When a trusted raw receiver needs
typed field access, establish that evidence once with `unsafe-coerce` at the
adapter boundary rather than coercing each field value.

### 3.2 Keep browser and Node bindings separate

Shared business code should depend on normalized Calcit data, not on browser or
Node globals. A practical layout is:

```text
app.shared      ordinary schemas and business logic
app.browser     browser-only adapters, entry target :browser
app.node        Node-only adapters, entry target :node
```

Mark a binding definition with FFI target metadata when it is host-specific:

```cirru.no-check
:ffi $ {} (:backend :js) (:target :browser)
```

The compiler rejects a browser binding selected from a Node entry (and the
reverse) before JavaScript codegen with `E_JS_FFI_TARGET_MISMATCH`. The `:mode`
field still means native versus JavaScript execution; it does not identify the
host, so use `:target` for that purpose. An entry without `:target` remains
compatible with older projects and does not enable target validation.

A nominal `Option<T>` uses `.some?`/`.none?`. Since 0.41.0, nullable checks such as
`nil?` and `non-nil?` on an Option are an `E_OPTION_NIL_CHECK` error in project code,
so an API migration cannot silently preserve the wrong branch behavior.

以下是旧式裸宿主对象访问的语义示意；严格类型项目应先声明 external-object trait，并在 `:js-ffi` 适配层转换对象。

```cirru.no-check
let
    node $ .?!querySelector js/document |.app
  if (js-present? node)
    do
      ; node is narrowed to opaque JsObject here
      .-textContent node
      ; host absence becomes ordinary Calcit data only by explicit conversion
      js-nullish->option node
    Option :none
```

### 3.3 方法调用体验

external-object trait 是让宿主对象"接近直接调用 JS 方法"的推荐方式。只声明适配器真正会调用的字段与
方法，用 `:names` 映射非标识符宿主名，并且只把确实可写的字段放进 `:writable`。

用 `defexternal` 简写可以在一处同时声明成员与 FFI 元数据：

```cirru.no-check
defexternal QueryHost
  :target :browser
  :names $ {} (:query |querySelector)
  :writable $ #{} :text-content
  :length 'Number
  .query $ quote $ Fn QueryHost String (-> QueryHost)
  .text $ quote $ Fn QueryHost (-> String)
```

`defexternal` 在载入期展开为与下面等价的 `deftrait` 代码 + `CodeEntry :ffi` 元数据；
`:backend :js` 与 `:kind :external-object` 由简写固定，不需要手写：

```cirru.no-check
deftrait QueryHost (:length 'Number)
  .query $ quote $ Fn QueryHost String (-> QueryHost)
  .text $ quote $ Fn QueryHost (-> String)

:ffi $ {} (:backend :js) (:kind :external-object) (:target :browser)
  :names $ {} $ :query |querySelector
  :writable $ #{} :text-content
```

两种写法在类型系统、codegen 与 `calcit query def --format json` 的归一化 `ffi` 输出上完全一致；不能同时使用
`defexternal` 与显式 `:ffi`，否则报错。字段默认只读，只有列进 `:writable` 的字段可写。

用 `calcit edit def` 写入时，`defexternal` 会在写盘时归一化 `:schema :: 'Trait`，非法简写（例如未知
`:target`）会在写入前报错，而不是留到下次载入：

```bash
calcit calcit.cirru edit def app.browser/QueryHost --file snippet.cirru --input-format cirru
```

在适配器边界可以用 `js-cast value 'QueryHost` 检查声明的宿主成员形状，之后用普通 Calcit 方法调用。
该转换必须位于 schema 带 `:features $ #{} :js-ffi` 的函数中，目标是已声明的 external-object trait。
这个词法要求在 `feature-policy.js-ffi` 为 `allow` 时仍然生效：策略可以放行普通宿主操作，但不会替适配器
声明受检转换所需的能力。业务调用者无需继承适配器的 feature：

```cirru.no-check
defn read-title (element)
  let
      host $ js-cast element 'QueryHost
      node $ host .query |.app
    node .text
```

`js-cast` 按 `:names` 与默认名称映射检查字段存在、方法为函数；输入只求值一次，成功返回同一个宿主对象。
检查可见的原型成员，不写入属性或调用方法，冻结对象也可使用；字段 presence 不读取 getter，方法 getter
或 Proxy trap 抛错会成为带原异常 `cause` 的 `TypeError`。失败信息包含 trait 来源与成员名称。
宿主值也可以是 callable：Axios、Day.js 的默认导出，Luxon `DateTime` 这类 class，以及 Chalk 一类带成员的函数，
只要带有 trait 声明的字段与方法，就能直接 `js-cast`，返回同一个函数对象；之后的方法调用以它为 receiver，
class 静态方法中的 `this` 保持不变，无需再写委托对象或 `unsafe-coerce`。成员可以是函数自身属性、class
静态成员（含继承的静态成员）或其原型链上的成员。

```cirru.no-check
defn checked-client (axios)
  js-cast axios 'HttpClientHost

defn post-json (axios url body)
  let
      client $ checked-client axios
    client .post url body
```

Calcit 容器、名义值与 Buffer 不能冒充宿主对象；null/undefined 与原始值也会失败。Calcit 自身的函数在 JS 中
也是普通函数，因此 callable 至少要有一个声明成员来自函数本身或 class/原型，而不是每个函数都有的
`name`、`length`、`prototype` 或 `Function.prototype` 上的 `call`、`bind` 等；只具备这些成员（或 trait 没有成员）
的函数会以 `expected a JavaScript host object` 失败。缺少某个声明成员的 callable 与普通对象报告相同的
`missing field` / `method ... is not callable`。

成员形状不是深层数据解码：字段的值类型、方法参数/返回类型仍是外部声明的信任合同，检查不会执行方法来
猜测签名，也不证明 Promise payload 或后来改变的属性。来自不可信数据的内容仍需 decoder；不要据此批量
删除已有边界验证。native 与 WASM 不执行这种 JS 宿主转换。

确实无法检查形状且已有外部信任证据的边界保留 `unsafe-coerce`，不要为了降低预算改用无效的检查：

```cirru.no-check
defn read-title (element)
  let
      host $ unsafe-coerce element 'QueryHost
      node $ host .query |.app
    node .text
```

external-object trait 可以用 `requires` 继承另一个 external-object trait 的字段与方法，子 trait 的值可以直接传给要求父 trait 的位置，
继承成员沿用父 trait 的 `:names` 宿主名映射；`js-cast` 检查子 trait 与全部父 trait 的成员。从父 trait 得到子 trait 仍需 `js-cast`：

```cirru.no-check
defexternal KeyboardEventHost
  :target :browser
  requires EventHost
  :key 'String
```

external-object trait 的值是宿主句柄，运行时按引用身份比较和哈希。静态检查对 `=`、`not=`、`&=` 的参数，
以及 `#{}`、`&include`/`&exclude`、Map 字面量与 `assoc`/`get`/`dissoc`/`contains?` 的 Set 成员和 Map 键报告
`E_HOST_VALUE_EQUALITY`（严格模式下即错误）。需要判断是否同一个宿主对象时用 `identical?`；需要按内容比较或
作为键时，先在适配器内解码成 Calcit 数据（例如取出 id 字符串）：

```cirru.no-check
defn same-element? (a b)
  identical? a b
```

裸 `JsObject` 与 `Dynamic` 不在此检查之内：属性读取得到的 `JsObject` 可能是字符串或数字。

要点：

- 方法调用写成 `(receiver .method args...)`；`.method` 走 external-object trait 的静态派发，
  `.!method` 只用于裸 `JsObject` 上的原生调用，两者语义不同。
- 返回另一个宿主对象的方法要在 trait 上声明返回类型（函数类型里的 `(-> QueryHost)`），这样就能继续链式调用。
  Calcit 有意不引入 `Promise<T>`/`Iterator<T>` 这类泛型宿主 trait：请在适配器内部消费这类泛型宿主值，
  只把普通 `Option`/`Result`/`Struct`/`Enum` 数据返回给业务代码。
- 构造器与静态方法使用 `new js/Name` / `js/Name.method`；结果仍是不透明宿主值，需要同一适配器内
  coercion 到 external trait。
- 可空宿主值保持 `JsNullish<T>`，直到用 `js-present?`/`js-nullish?` 收窄，或改用可选访问 `.?-`/`.?!`。
- 适配器函数要在结构化 schema 中声明 `:features $ #{} :js-ffi`。

对照关系：

| JavaScript | Calcit typed adapter |
| --- | --- |
| `el.focus()` | `el .focus!` |
| `el.querySelector(".a").textContent` | `(el .query ".a") .text`（逐层 `let` 或嵌套） |
| `new Date()` | `new js/Date` 后 coercion 到 external trait |
| `el?.textContent ?? ""` | 先收窄 `JsNullish`，再用 `js-nullish->option` |
| 裸 `JsObject` 上的 `el.foo` | 报 `E_UNTYPED_JS_OBJECT_ACCESS`，应改为声明 external trait |

盘点与迁移入口：

```bash
calcit analyze weak-types --ffi-evidence --format edn
calcit --warn-dyn-method calcit.cirru --check-only
```

`--ffi-evidence` 按 definition 分组列出裸宿主操作并给出 trait/adapter 候选；`--warn-dyn-method`
用稳定的 `W_JS_FFI_UNTYPED_ACCESS` 盘点静态字面量 key 的裸访问。每个 trait candidate 还会附带一段
可直接粘贴的 `defexternal` 骨架，例如：

```cirru.no-check
defexternal QueryHost
  :target :browser
  :length 'Dynamic
  .query $ quote $ Fn QueryHost (-> Dynamic)
```

骨架只包含能表达为 Calcit trait 成员的字段/方法名（索引、字符串 key 会被过滤）；字段与方法类型仍是
`Dynamic` 占位，`contract_status` 保持 `review-required`，必须人工补全类型后再用于严格质量门禁。

确认字段/方法集合与类型后，用 `defexternal` 建立最小契约，再做一次边界 coercion。

### 3.4 用 js-cast 读取可缺省的宿主字段

Mermaid 的 `render` 总是返回 `svg`，有时还返回 `bindFunctions` 回调。若在同一个 external trait 里声明两个字段，
即使回调的值类型是 `JsNullish<T>`，`js-cast` 也会要求该属性存在。因此 `{svg: "<svg/>"}` 会在转换时失败，
而 `{svg: "<svg/>", bindFunctions: undefined}` 会通过成员检查。

为同一个宿主对象声明两个视图。第一个只要求 `svg`，第二个描述提供回调属性的结果。

```cirru.no-check
defexternal MermaidSvgHost (:target :browser) (:svg 'String)

defexternal MermaidResultHost
  :target :browser
  :names $ {} (:bind-functions |bindFunctions)
  :svg 'String
  :bind-functions $ JsNullish $ Fn js-ffi.browser/DomElementHost (-> Unit)
```

在带 `:js-ffi` 的异步适配器里，拿到渲染结果后先检查并使用必需的 SVG，再决定是否读取回调。
这里的 `contract` 和 `browser` 分别是 `js-ffi.contract` 和 `js-ffi.browser` 的别名。

```cirru.no-check
let
    result $ js-cast (js-await (api .render graph-id source)) 'MermaidSvgHost
    svg $ contract/expect-string |Mermaid.svg $ result :svg
  browser/element-set-inner-html! output svg
  if (contract/expect-bool |Mermaid.bindFunctions? (js/Reflect.has result |bindFunctions))
    match
      js-nullish->option $ (js-cast result 'MermaidResultHost) :bind-functions
      (:none) &unit
      (:some bind-fns) (bind-fns output)
    , &unit
```

`Reflect.has` 同样能找到继承的成员。属性缺失时跳过回调；存在时读取一次，再由 `js-nullish->option`
处理 `null` 与 `undefined`。两个视图使用同一个对象。SVG 的字符串值由 `expect-string` 验证；
回调的参数和返回类型仍依赖宿主合同。[Mermaid 消费者回放及错误用例](https://github.com/calcit-lang/calcit/issues/3106#issuecomment-7332982453)

### 3.5 Node Buffer 与受检 UTF-8 解码

Node `Buffer` 是 `Uint8Array` 的子类，而 Calcit `Buffer` 在 JavaScript 运行时以 `Uint8Array` 表示。
`js-cast` 有意拒绝所有 `Uint8Array`（包含 Node `Buffer`）以防止与外部宿主对象混用，不能为了绕过该限制而放宽 `js-cast` 或回退到 `unsafe-coerce`。

在声明 `:features $ #{} :js-ffi` 的 Node 适配器中，使用 `try-decode-map-as ... Buffer` 验证外部值确实为 `Buffer`（返回 `Result<Buffer, String>`，无需 `unsafe-coerce`，也不触发运行时谓词告警），再调用 `.to-utf8` 进行严格 UTF-8 解码：

```cirru.no-check
defn decode-base64-utf8 (content)
  hint-fn $ Fn String (-> (Result String String)) (:features :js-ffi)
  .and-then
    try-decode-map-as (js/Buffer.from content |base64) Buffer
    fn (buf) (.to-utf8 buf)
```

在标注了 `(:open :decode)` 的开放解码边界中，也可以用 `if (buffer? raw)` 将 `Dynamic` 或 `JsObject` 收窄为 `Buffer` 后再调用 `.to-utf8`。

`.to-utf8` 在 Native、JavaScript 与 WASM 上均返回 `Result<String, String>`：合法 UTF-8（保留前导 BOM）返回 `Result :ok`，非法字节序列返回 `Result :err`，不会像 Node `Buffer.prototype.toString("utf8")` 那样静默替换为 `U+FFFD`：

```cirru
assert= (Result :ok |你好)
  .to-utf8 $ &buffer |e4 |bd |a0 |e5 |a5 |bd
assert= true $ .err?
  .to-utf8 $ &buffer |ff
```

### 3.6 String 原始值与 JsString 互操作边界

JavaScript 原始字符串（`typeof x === "string"`）不是宿主对象，`js-cast` 会故意拒绝字符串、数字、布尔值等原始值（`TypeError: js-cast ...: expected a JavaScript host object`）。不要为了调用 JS 字符串方法而放宽 `js-cast`，也不要用 `unsafe-coerce` 把 `String` 强转为 external-object trait。

需要保留 JavaScript `String.prototype` 的既有行为（例如单次匹配的 `.replace`、传入 `RegExp` 与回调的正则替换，或大小写转换 `toUpperCase` / `toLowerCase`）时，在声明 `:features $ #{} :js-ffi` 的 JS 适配器中通过受检边界 `js-string` 将已知 `String` 转为 `JsString` 视图，再调用对应方法：

- `js-string`：签名为 `Fn String (-> JsString) (:features :js-ffi)`，仅用于 `:browser` / `:node` 目标；JS 运行时验证输入为原始字符串（Native 与 WASM/WASI 拒绝）。
- `.replace`：`Fn JsString String String (-> String)`，直接调用 JS `String.prototype.replace(pattern, replacement)`，字符串模式仅替换首个匹配（例如 `(.replace (js-string |aa) |a |x)` 返回 `|xa`，与全量替换的 `&str:replace` / `.replace` 区分）。
- `.replace-regex`：`Fn JsString JsObject (Fn String (-> String)) (-> String)`，验证 `regex instanceof RegExp`，并将 JS 传入的 `(match, ...groups, offset, whole)` 参数适配为 Calcit 固定单参回调 `Fn String (-> String)` 返回 `String`。
- `.to-upper-case` / `.to-lower-case`：`Fn JsString (-> String)`，分别调用 JS `toUpperCase()` 与 `toLowerCase()`。

```cirru.no-check
defn replace-first-js (text pattern replacement)
  hint-fn $ Fn String String String (-> String) (:features :js-ffi)
  .replace (js-string text) pattern replacement

defn camel-case-kebab (text)
  hint-fn $ Fn String (-> String) (:features :js-ffi)
  .replace-regex (js-string text) (new js/RegExp |-[a-z] |g) $ fn (matched)
    .to-upper-case $ js-string (&str:rest matched)
```

应用业务代码只需调用上述适配器返回的普通 `String`，无需声明 `:js-ffi`。通用全量文本替换仍优先使用跨后端的 `&str:replace`。

## 4. Syntax reference

### 4.1 Access global values

Use `js/...` to read JavaScript globals and nested members:

```cirru.no-run
do js/window.innerWidth
```

### 4.2 Access properties

旧式 `.-name` 表示宿主属性读取；严格类型代码应给对象声明 external-object trait，而不是直接把 `JsObject` 传给静态字段访问：

```cirru.no-check
let
    obj $ js-object (:name |Alice)
  .-name obj
```

This compiles to direct JS member access. For non-identifier keys, Calcit uses bracket access automatically.

Optional access is also supported with `.?-name`, which maps to optional chaining style access.

### 4.3 Call methods

Use `.!name` for native JS method calls (object first, then args):

```cirru.no-run
.?!setItem js/localStorage |key |value
```

Optional method call is supported with `.?!name`.

> Note: `.m` and `.!m` are different. `.m` is Calcit method dispatch (traits/impls), while `.!m` is native JavaScript method invocation.

### 4.4 Construct arrays

Use `js-array` for JavaScript arrays:

`js-array` 构造结果是 `JsObject`，固定参数调用和已知 `List<T>` 的末尾展开
（`js-array & values`）保留同一返回合同。展开长度不需要静态已知，列表元素也可
保持开放；这不会把宿主数组证明为 Calcit `List<T>` 或某个 external trait。
使用内容前仍应在边界转换、解码或通过已声明的宿主合同访问。原始宿主调用继续声明
`:js-ffi`；不透明的 `js/...` 函数不因返回声明而获得数组构造器的证明。

```cirru.no-check
let
    a $ js-array 1 2
  .!push a 3 4
  , a
```

### 4.5 Construct objects

Use `js-object` with key/value pairs:

```cirru.no-check
js-object
  :a 1
  :b 2
```

`js-object` is a macro that validates input shape, so each entry must be a pair.

Equivalent single-line form:

```cirru.no-check
js-object (:a 1) (:b 2)
```

### 4.6 Create instances with `new`

Use `new` with a constructor symbol:

```cirru.no-check
new js/Date
```

With arguments:

```cirru.no-check
new js/Array 3
```

## 5. Async interop patterns

Calcit provides async interop syntax for JS codegen.

### Mark async functions

Use `hint-fn Async` in function body when using `js-await`:

`js-await` should stay inside async-marked function bodies.

When a function also declares a checked function schema, `:async true` is part
of its invocation contract. The schema's `:return T` describes the value after
awaiting, not the Promise-like value returned by the JavaScript call:

```cirru.no-check
hint-fn $ Fn (-> String) (:async)
```

Calling this function produces a pending async value in static checking. Pass
the call through `js-await` before using it as `T`; otherwise checking fails
with `E_ASYNC_INVOCATION_REQUIRES_AWAIT`. Function aliases and callback schemas
retain this contract, so async and synchronous callbacks are not interchangeable.
The checker does not insert `await`, retry calls, or model effects automatically.

`:async` 只描述当前函数自身的调用方式，不会从外层函数继承到局部 `fn`。
局部函数未声明 `:async true` 或显式声明 `:async false` 时保持同步，
可以作为同步 watcher 回调。局部函数自身声明 `:async true` 时，仍必须满足
异步回调合同。真正的宿主调用权限（例如 `js-ffi`）继续按词法作用域继承。

```cirru.no-check
let
    fetch-data $ fn () nil
  fn ()
    hint-fn Async
    js-await $ fetch-data
```

### Await promises

Use `js-await` for Promise-like values:

```cirru.no-check
fn ()
  hint-fn Async
  let
      p $ new js/Promise $ fn (resolve _reject)
        js/setTimeout
          fn () $ resolve |done
          , 100
      result $ js-await p
    , result
```

### Build Promise helpers

A common pattern is wrapping callback APIs with `new js/Promise`:

```cirru.no-check
defn timeout (ms)
  new js/Promise $ fn (resolve _reject)
    js/setTimeout resolve ms
```

Then consume it inside async function:

```cirru.no-check
let
    timeout $ fn (ms)
      new js/Promise $ fn (resolve _reject) (js/setTimeout resolve ms)
  fn ()
    hint-fn Async
    js-await $ timeout 200
```

### Async iteration

Use `js-for-await` with `js-await` for async iterables:

```cirru.no-check
let
    gen $ fn () nil
  fn ()
    hint-fn Async
    js-await $ js-for-await (gen)
      fn (item)
        new js/Promise $ fn (resolve _reject)
          js/setTimeout $ fn () $ resolve item
```

## 6. Diagnostics and validation checklist

When adding or reviewing a JS FFI adapter, check these in order:

1. Does the public function return a concrete Calcit schema instead of leaking
   `JsObject` or `Dynamic`?
2. Is every function body containing raw host syntax marked with
   `:features $ #{} :js-ffi`?
3. Are browser/Node-only definitions marked with `:ffi :target` and selected
   by an entry with the matching `:target`?
4. Are nullable host results represented as `JsNullish<T>` until the adapter
   explicitly converts them to `Option<T>`?
5. Are external fields declared on a trait, with only genuinely mutable fields
   listed in `:writable`?
6. Does `calcit query def namespace/name --format json` show the expected schema and FFI
   metadata?
7. Does an adapter body avoid a redundant top-level `do`? `defn`/`fn`/`let`/`let[]`
   bodies already evaluate their expressions in order and return the last one, so a
   wrapping `do` only adds nesting.

### 6.1 Remove redundant top-level `do`

Keep one expression per line inside a variadic body instead of wrapping the body in `do`:

```cirru.no-check
defn read-name (host)
  do
    let
        raw $ .-name host
      unsafe-coerce raw String
```

The equivalent without the redundant `do` is:

```cirru.no-check
defn read-name (host)
  let
      raw $ .-name host
    unsafe-coerce raw String
```

`calcit fix` preview includes `redundant-do-v1` by default and never writes the
Snapshot unless you pass `--apply`, so it works as a lint. Review the plan, then
apply with the reported revision:

```bash
calcit calcit.cirru fix --rule redundant-do-v1 --format edn
calcit calcit.cirru fix --rule redundant-do-v1 --apply --expect-revision 'md5:<preview revision>'
```

Each suggestion reports the stable `diagnostic_code` `FIX_REDUNDANT_DO`. CI can parse
the EDN report and fail when the suggestion list is non-empty. The rule does not touch
`if`/`case` branches, call arguments, binding values, `defmacro` bodies, or
`quote`/`quasiquote` data.

Useful checks for a project with separate entries are:

```text
calcit --entry browser calcit.cirru --check-only
calcit --entry node calcit.cirru --check-only
calcit --entry browser calcit.cirru js
calcit --entry node calcit.cirru js
```

Generate the two targets serially when they share one `js-out/` directory. A
parallel browser/Node codegen run can overwrite generated modules while the
other target is still writing them, which makes runtime smoke tests unreliable.

Common diagnostics:

| Code | Meaning | Typical fix |
| --- | --- | --- |
| `E_JS_FFI_FEATURE_REQUIRED` | A host operation is outside a marked adapter body. | Add `:js-ffi` to that implementation schema or move the operation into a wrapper. |
| `E_UNSCOPED_UNSAFE_COERCE` | Strict preprocessing finds `unsafe-coerce` outside the current function's lexical `:js-ffi` or `:erased-cache` scope. | Move it into a small structured `Fn` adapter declaring `:js-ffi`; validate/convert there and return typed data. A restore from a type-erased Calcit cache declares `:erased-cache` instead. |
| `E_JS_FFI_TARGET_MISMATCH` | The selected entry targets another host. | Correct the entry `:target` or use the matching adapter. |
| `E_JS_FFI_NULLABLE_DEREF` | A nullable host value is dereferenced directly. | Use optional access or narrow with `js-present?`. |
| `E_JS_FFI_NULLABLE_PREDICATE` | Compatibility source applies `nil?`/`non-nil?` to a host-nullish value. | Use `js-nullish?`/`js-present?` so host semantics remain visible. |
| `E_JS_FFI_NULLABLE_DEREF` | Strict project source dereferences `JsNullish<JsObject>` directly. | Use optional access or narrow with a dedicated JS predicate. |
| `E_JS_FFI_NULLABLE_PREDICATE` | Strict project source applies `nil?`/`non-nil?` to `JsNullish<T>`. | Use `js-nullish?`/`js-present?`, then convert explicitly if needed. |
| `E_JS_FFI_FIELD_READONLY` | A typed external field is written without permission. | Add the field to `:ffi :writable` only if the host API permits it. |

## 模块内 JS 实现（0.22 预览）

定义级 `:ffi :js` 可以指定一个 JS 函数表达式，或指定当前 Calcit 模块根目录下包含单个表达式的 `.js`/`.mjs` 文件。构建时把表达式嵌入所属 Calcit namespace 的生成文件，不复制成独立的 JS 模块；调用者只需加载 Calcit 模块并按普通 namespace 引用定义。两个形式都要求完整的 `Fn` schema 和显式 `:js-ffi` feature。schema 是作者承诺的外部边界，编译器不解析 JS 来证明返回值。

指定 JS 实现后，Calcit 检查 `defn` 参数与 schema 的对应关系、调用参数、feature 和 target，并从该声明建立可调用接口；执行与输出采用 JS 实现。声明中的 Cirru body 不是备用实现，严格迁移检查不会借它证明 JS 的返回值，也不会要求修改这个未执行的 body 来满足返回证明。只有 `:js-ffi` feature、没有 `:ffi :js` 实现的普通 Calcit 函数仍完整检查函数体。用 `query context` 确认真正选中的 inline/file 来源，再用模块附带测试及真实宿主回放验证返回值和异常传播；native 调用与 WASM 生成仍明确拒绝 JS-only 定义。

```cirru.no-check
:schema $ quote $ Fn Number (-> Number)
  :features :js-ffi
:ffi $ {} (:target :node)
  :js $ {} $ :inline "|(x) => x + 1"
```

文件形式只声明一个源码文件。文件内容须是求值为函数的单个表达式，不能写 `import`/`export`，也不能用动态 `import()` 或 `require()` 引用其他 snippet。原始源码不经过 Cirru 格式化。共享代码应提升为普通 Calcit 定义，或显式声明外部模块；不同定义即使引用同一个 JS 文件，也各自求值一次。

```cirru.no-check
:ffi $ {} (:target :node)
  :js $ {} $ :file |js-ffi-assets/add-two.js
```

需要 Node 内置模块或已安装的 npm ESM 包时，在 `:modules` 中以别名显式声明。编译器在生成的 Calcit namespace 顶层导入模块，再把别名作为词法变量交给表达式；不会把相对路径按原始 snippet 的目录解析，也不自动安装 npm 包。`node:` 模块只能用于 `:node` target；相对、绝对和 URL specifier 均拒绝。

```cirru.no-check
:ffi $ {} (:target :node)
  :js $ {} (:file |js-ffi-assets/base-name.js)
    :modules $ {} $ :path |node:path
```

对应文件内容为 `(value) => path.basename(value)`。生成的 JS 会保留包含定义、来源及内容 hash 的注释，并内嵌 Source Map v3。Node 运行时可加 `--enable-source-maps`，把异常栈定位到 `calcit://模块@版本/namespace/definition/file/模块相对路径?hash=...:行号:列号`；inline 实现显示 `.../inline`。只有原样嵌入的 JS 表达式映射到原文件的 UTF-16 列位置，Calcit 生成的包装代码没有伪造来源。map 与生成文件在同一产物中，搬移生成目录或显式重新构建后仍可使用对应版本的映射。当前仅保守地筛查 `import`、`export`、`require` 词元（连字符串中的同名词元也可能被拒绝），不承诺完整 JavaScript 解析或静态验证函数返回值。

下游 Node 排错时，保留原始 stack，使用 `node --enable-source-maps <入口>` 重现；从 `calcit://` 行中的模块、定义和 `file/` 路径找到模块根目录下可编辑的 JS 文件。`inline` 则用 `calcit <snapshot> query def <namespace>/<definition>` 查看 Snapshot 中的实现。无需改写生成的 `.mjs`。浏览器捕获到的原始 `Error.stack` 仍可能只显示生成文件的行列；在开发者工具启用 JavaScript source maps 后，用该位置查看对应的 `calcit://` 来源，不要把原始 stack 当成映射失败。若宿主不识别内嵌 map，则依据生成文件中 `JS FFI:` 注释找定义和 source hash，再用 `query def` 核对。语法错误仍以宿主的生成文件位置及邻近注释为准；`:modules` 解析错误可查看失败的 import 上一行 `JS FFI module:` 注释，其中保留定义与别名。编译器不会替换异常对象、`cause` 或 stack 格式。

参数和返回值接受 Number、String、Bool、Unit、JsObject，以及与该目标兼容的具名 `:external-object` 类型。同一命名空间可直接写 `CanvasContextHost`。跨模块可写全名 `js-ffi.canvas-batches/CanvasContextHost`，或按当前命名空间已有的 `:as`、`:refer` 导入使用别名或短名。允许用 `JsNullish` 声明可空值。宿主对象按原引用传递，JS 实现负责遵守声明的返回合同；不把 Calcit 集合或 nominal 值隐式当作 JS 容器。泛型、rest 参数和 async 签名暂不开放。native 调用会明确报错。JS 文件必须位于所属模块根目录内，绝对路径、`..` 和 symlink 越界会失败。实际用法与下游模块 smoke 见 `calcit/js-ffi-module/calcit.cirru`、`calcit/js-ffi-consumer.cirru` 和 `yarn check-js-ffi-source`。

跨 namespace 使用时沿用普通 Calcit `:require`。示例的 `app.api` 先从 `app.main` 引用 JS FFI 定义并包装为 `plus-four`、`file-label`、`next-count`；下游 `test-nil.main` 同时直接引用 `app.main` 和引用 `app.api`。回归脚本把模块与消费者复制到独立源码目录构建，再搬移生成目录执行，确认两条 Calcit 引用路径共享同一个有状态定义，且没有 snippet 专用 import、路径补丁或软链接。这仍不是已发布模块的干净安装验收；该步骤由 #1360 跟进。

修改 `:file` JS 源码后，当前推荐显式重新运行 `calcit <snapshot> js`，再执行宿主测试。`-w` 会尝试监听模块资源，但外部 JS 文件的文件系统事件在不同环境下尚未形成可靠的发布契约，不能仅凭 watch 日志判断产物已更新。普通单次构建与只读查询不启用文件监听。`yarn check-js-ffi-source` 对直接保存、原子替换分别重新构建，验证跨 namespace wrapper 与 source map 使用新内容。

来源 URI 中的模块版本以所属模块的 `deps.cirru :version` 为准，不使用 Snapshot 的旧版本占位值；`query context` 也返回同一 owner version。

Agent 排查时先用现有查询入口，不需要猜依赖模块或 JS 文件的路径：

```bash
calcit calcit/js-ffi-consumer.cirru query context app.main/base-name --format edn
calcit calcit/js-ffi-consumer.cirru query def app.main/base-name
calcit calcit/js-ffi-consumer.cirru query def app.main/plus-one --raw
```

`query context` 的 `:js-ffi` 给出 target、所属模块、模块根目录、`inline`/`file` 来源、模块相对文件路径和显式外部模块；`:next` 指向完整 `query def`。后者在 Markdown 输出中将元数据与 inline JavaScript 的 `javascript` 代码块分开，`--format edn` 保留原生 FFI 数据，`--format json` 只在 JSON 工具链需要时显式选用。查询只读取元数据，不执行 JS。`Fn` schema 是作者声明，不代表编译器已验证 JS 的参数和返回值；仍需外部语法检查与真实宿主运行。文件实现直接编辑 `module root + source file`，不要修改生成的 `.mjs`。
