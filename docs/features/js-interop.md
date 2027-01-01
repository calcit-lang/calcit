---
title: "JavaScript Interop"
summary: "JavaScript 宿主互操作规范：Typed Core + :js-ffi 外在块边界、defexternal/js-cast/try-js-cast、JsValue/JsCallable/JsString、封闭存在类型 Any 与 typed-ir 就绪审计"
scope: "core"
kind: "reference"
category: "features"
aliases:
  - "javascript interop"
  - "js interop"
  - "promise"
  - "js-await"
  - "defexternal"
  - "defexternal-union"
  - "js-cast"
  - "try-js-cast"
  - "try-js"
  - "to-js-dict"
  - "JsDictScalar"
  - "js-value"
  - "js-callable"
  - "js-string"
  - "typed-ir js"
entry_for:
  - "try-js"
  - "to-js-dict"
  - "JsDictScalar"
  - "try-js-cast"
  - "js-value:from"
  - "js-value:as-string"
  - "js-value:as-number"
  - "js-value:as-bool"
  - "js-value:as-object"
  - "js-value:as-array"
  - "js-value:as-buffer"
  - "js-value:as-callable"
  - "js-value:nullish?"
  - "js-callable"
  - "js-string"
  - "js-await"
  - "js-get"
  - "js-set"
  - "js-present?"
  - "the"
  - ".!"
  - ".-"
---

# JavaScript 宿主互操作 (JS Interop)

Calcit 遵循**“宿主不透明优先、边界一次收窄”**原则：所有浏览器 DOM、WebGPU 或 Node API 操作均收敛在声明 `:features :js-ffi` 的薄适配函数中，向业务代码只返回闭合的 `Struct`、`Enum`、`Option` 或 `Result`。双端整体分工详见 [JS 与 WASI 双端能力指南](../targets-js-wasi.md)。

## 1. 核心互操作类型与判空契约

| 类型 / 原语 | 语义角色 | 严格检查规则 |
| --- | --- | --- |
| `JsObject` | 不透明外部 JS 引用句柄 | 禁止对字面量键裸调 `.-foo`/`.!foo`（报 `E_JS_FFI_CONTRACT`），须先 `js-cast` 或 `try-js-cast` 为 `defexternal` |
| `JsNullish<T>` | JS `null` / `undefined` 可空边界 | 必须用 `js-present?` / `js-nullish?` 或 `js-nullish->option` 收窄（传给 `nil?` 报 `E_JS_FFI_CONTRACT`） |
| `JsPromise<T>` | JS `Promise<T>` 异步宿主句柄 | 仅允许在 `:js-ffi` / `defexternal` / `:ffi :js` 边界声明（`--static-core`、Native 与 WASM 静态拒绝）；传给 `calcit.js/js-await` 后精确保留结果类型 `T` |
| `defexternal` | 外部宿主对象的类型化接口声明 | 支持 `:target`（`:browser`/`:node`）、`:names` 键名映射、`:writable` 可写白名单与 `requires` 继承 |
| `defexternal-union` | 外部宿主入参/透传联合类型（如 WebGPU `BufferSource`） | 属于 `:js-ffi` 边界，支持 `:target :browser`/`:node` 或省略 `:target`（用于浏览器/Node 通用宿主如 `ArrayBuffer`/`TypedArray`）；成员只能是兼容目标 `defexternal` 或嵌套 `defexternal-union`；零包装透传，禁止 `match` 分派与 `:ffi :js` 返回 |
| `js-cast val Host` | 运行期检查字段存在与方法可调用（不匹配抛 `TypeError`） | 仅允许在 `:js-ffi` 作用域调用；支持普通对象与带静态成员的 callable/class |
| `try-js-cast val Host` | 非抛错运行期检查宿主成员形状，返回 `Option Host` | 仅允许在 `:js-ffi` 作用域调用；匹配返回 `Option :some`，遇到 `null`/`undefined`、原语、`Uint8Array` 或缺成员对象返回 `Option :none` |
| `try-js body` | 捕获 JS 宿主异常与异步拒绝，返回 `Result T String` | 仅允许在 `:js-ffi` 作用域调用；统一捕获同步异常、宿主 getter 异常及 `calcit.js/js-await` Promise rejection，拒绝于 Native/`--static-core`/WASM |
| `to-js-dict val` / `JsDictScalar` | 编译期强类型 JS 普通对象字典构造，返回 `JsObject` | 仅允许在 `:js-ffi` 作用域调用；编译期校验闭合 `defstruct` 形状，kebab-case 转 camelCase，`Option :none` 省略键，`List` 转原生 JS Array，`defexternal`/`JsObject`/`JsCallable` 零拷贝透传，`JsDictScalar` 调 `.to-js-scalar`；拒绝 `Dynamic`/`Fn`/`Map`/`Set` 与 Native/`--static-core`/WASM |
| `JsValue`（`js-value:*`） | 任意未知 JS 值的不透明受检收窄块 | 通过 `js-value:from` 或 `:ffi :js` / `defexternal` 进入，用 `js-value:as-string` / `as-number` / `as-bool` / `as-object` / `as-array` / `as-buffer` / `as-callable` / `nullish?` 非抛错收窄为 `Option` 或 `Bool`，零 `Dynamic`、零 `W_RUNTIME_TYPE_PREDICATE` |
| `JsString` | JS 原始字符串方法受检视图 | 通过 `js-string s` 转换后调用单次 `.replace`、`.replace-regex`、`.to-upper-case`、`.to-lower-case`、`.char-code-at` |
| `JsCallable` | JS 原生可调用值受检句柄 | 通过 `js-callable f` 在运行期校验 `typeof f === "function"`，保留原始 JS 函数引用并传入外部宿主方法，不可直接构造 |
| `Any`（`any:box` / `any:downcast`） | 应用内封闭存在类型装箱 | 用 `any:box v` 封存闭合静态类型值与编译期规范类型标识，用 `any:downcast boxed Type` 还原为 `Option Type`，替代开放 `Dynamic` |

## 2. `defexternal` + `js-cast` / `try-js-cast` 强类型宿主适配器

推荐用 `defexternal` 一次性声明宿主成员、方法签名与 `:target`，再通过 `js-cast`（确知必满足契约时）或 `try-js-cast`（需非抛错分支收窄时）转换。转换后沿用标准 Calcit `.method` 静态派发，宿主句柄比较引用相等使用 `identical?`：

```cirru.no-check
defexternal DomElementHost (:target :browser)
  :names $ {} (:query |querySelector) (:set-attr! |setAttribute)
  :writable $ #{} :text-content
  :text-content String
  .query $ Fn DomElementHost String $ -> (JsNullish DomElementHost)
  .set-attr! $ Fn DomElementHost String String $ -> Unit

defexternal DomCanvasElementHost (:target :browser) (requires DomElementHost)
  :names $ {} (:get-context |getContext)
  :width Number
  .get-context $ Fn DomCanvasElementHost String $ -> (JsNullish JsObject)

; :schema -> quote $ Fn JsObject String (-> Bool) (:features :js-ffi)
defn update-banner! (raw-root label)
  let
      root $ js-cast raw-root DomElementHost
    match
      js-nullish->option $ root .query |.banner
      (:some el)
        do (js-set el :text-content label) (el .set-attr! |data-ready |true) true
      (:none) false

; :schema -> quote $ Fn DomElementHost (-> (Option Number)) (:features :js-ffi)
defn canvas-width (el)
  match (try-js-cast el DomCanvasElementHost)
    (:some canvas) (Some (canvas :width))
    (:none) None
```

对可选宿主子类型（如 `DomElementHost -> Option<DomCanvasElementHost>`）或不确定来源的 `JsObject`，直接使用 `try-js-cast` 配合 `match` / `let-some?` 收窄，无需 `try`、动态类型谓词或 `unsafe-coerce`。

### 2.1 `defexternal-union` 宿主入参联合类型

当 WebGPU / 浏览器 / Node API 在**入参位置**接受多种宿主对象（如 `GPUBindingResource`、`GPUCopyExternalImageSource`、`BufferSource`）时，可使用 `defexternal-union` 声明宿主入参联合类型，无需 `defenum` 包装或手动拆箱：

```cirru.no-check
defexternal ArrayBufferHost (:target :browser)
  :names $ {} (:byte-length |byteLength)
  :byte-length Number

defexternal Float32ArrayHost (:target :browser)
  :names $ {} (:byte-length |byteLength)
  :byte-length Number

defexternal Uint8ArrayHost (:target :browser)
  :names $ {} (:byte-length |byteLength)
  :byte-length Number

defexternal-union BufferSource (:target :browser)
  ArrayBufferHost Float32ArrayHost Uint8ArrayHost

defexternal GpuQueueHost (:target :browser)
  :names $ {} (:write-buffer! |writeBuffer)
  .write-buffer! $ Fn GpuQueueHost Number BufferSource (-> Unit)
```

规则与边界：
- **目标与成员校验**：`defexternal-union` 属于 `js-ffi-boundary`（在 `static-core` / Native / WASM 下拒绝），支持 `:target :browser`、`:target :node`，或省略 `:target` 以表示浏览器/Node 通用的标准 JS 宿主（如 `ArrayBuffer` / `TypedArray` / `DataView`）。每个成员必须解析为兼容目标的 `defexternal` 宿主 trait 或嵌套 `defexternal-union`（目标无关的通用 JS `defexternal` 可被 `:browser` 或 `:node` 联合复用）；非宿主类型（如 `Number`、`String`、`defstruct`）与跨目标混用（如 `:browser` 中混入 `:node`）在预处理阶段报 `E_JS_FFI_CONTRACT`。
- **入参/透传专用与零拷贝**：任意成员宿主句柄或子联合类型均静态兼容对应的 `defexternal-union`，可直接传给 `defexternal` 方法、`:ffi :js` 函数、`to-js-dict` 描述符字段或 `:features :js-ffi` 适配函数；在 Typed Core IR 与 JS 代码生成中零包装、零拷贝透传原引用。
- **不破坏 `defunion` 运行期不变量**：`defexternal-union` 禁止用于 `match` 分派、类型谓词、直接方法调用、普通 `defunion` 嵌套，以及 `:ffi :js` / `js-cast Fn` 的返回值位置（静态报 `E_JS_FFI_CONTRACT`），从而完全保留 `defunion` 的 O(1) 浅层运行期分派不变量。

## 3. npm ESM 导入、Node `Buffer` 与 `JsString`

- **ESM 导入**：在 `:ns` 中写 `"|nanoid" :refer $ nanoid` 或 `"|dayjs" :default dayjs`。其中 `:refer` 列表中的符号直接对应外部 JS 模块的**精确导出名**（不作 kebab-case 改写，区分大小写）；用 `:default` 或 `:refer` 导入的裸 JS 函数在 Typed Core JS 中默认视为不透明 `JsObject`，调用前需通过 `js-cast` / `try-js-cast` 声明闭合 `Fn` 签名（见下文）。
- **Node `Buffer` 受检 UTF-8 解码**：`js-cast` 拒绝 `Uint8Array`（含 Node `Buffer`），以保持 Calcit `Buffer` 与外部宿主对象隔离。在 `:js-ffi` 适配器中用 `try-decode-map-as ... Buffer` 校验并隔离为独立 `Buffer` 后，再调用 `.to-utf8`（非法字节返回 `Result :err` 而非静默替换）：

```cirru.no-check
; :schema -> quote $ Fn String (-> (Result String String)) (:features :js-ffi)
defn decode-base64-utf8 (content)
  .and-then
    try-decode-map-as (js/Buffer.from content |base64) Buffer
    fn (buf) (.to-utf8 buf)
```

```cirru
do
  assert= (Result :ok "|你好")
    .to-utf8 $ &buffer 0xe4 0xbd 0xa0 0xe5 0xa5 0xbd
  assert= true $ .err? $ .to-utf8 (&buffer 0xff)
```

- **JS 字符串正则、大小写与 UTF-16 code unit 读取（`JsString`）**：
  - `.char-code-at idx` 按 JavaScript `String.prototype.charCodeAt(idx)` 语义读取 UTF-16 code unit（`0..=65535`），返回 `Option Number`：非负整数且在 UTF-16 长度范围内返回 `Option :some code-unit`（非 BMP 字符如 `"🐈"` 按 UTF-16 代理项分别返回 `0xD83D` / `0xDC08`，不会静默改写为 Unicode code point）；空字符串、负数、非整数或越界索引返回 `Option :none`，避免将 JS `NaN` 泄漏进 Calcit `Number`。
  - 迁移依赖旧 `charCodeAt` 越界 `NaN` 行为的代码时，在 `:js-ffi` 适配层通过 `match` 或 `.unwrap-or` 将 `Option :none` 显式映射为业务默认值或错误分支。

```cirru.no-check
; :schema -> quote $ Fn String (-> String) (:features :js-ffi)
defn kebab->camel (text)
  .replace-regex (js-string text) (new js/RegExp |-[a-z] |g)
    fn (m)
      .to-upper-case $ js-string $ &str:rest m

; :schema -> quote $ Fn String (-> (Option Number)) (:features :js-ffi)
defn first-upper-utf16-code (text)
  let
      upper $ .to-upper-case (js-string text)
    .char-code-at (js-string upper) 0
```

- **原生 JS 可调用值与插件边界（`JsCallable` / `js-callable`）**：
  - 当宿主接口需要接收无特定静态成员的 JavaScript 函数（例如 Day.js 的 `isToday` 插件传入 `dayjs.extend`）时，不要用 `unsafe-coerce` 把函数强转为 `JsObject`，也不要依赖 `name`/`length`/`call` 等通用函数属性放宽 `js-cast`。
  - 在 `defexternal` 方法签名中使用 `JsCallable` 表达原生可调用参数，并在声明 `:features :js-ffi` 的适配器内调用 `js-callable`：运行期校验 `typeof value === "function"`（非函数抛出 `TypeError`），并原样保留原始 JS 函数引用供宿主方法直接调用。`JsCallable` 是不透明句柄，不可通过 `(JsCallable)` 直接构造，且仅允许在 `:browser` / `:node` 目标下使用（Native、Static Core 与 WASM/WASI 拒绝）。

```cirru.no-check
defexternal DayjsFactoryHost (:target :browser)
  :names $ {} (:extend! |extend)
  .extend! $ Fn DayjsFactoryHost JsCallable (-> Unit)

; :schema -> quote $ Fn JsObject JsObject (-> Unit) (:features :js-ffi)
defn install-dayjs-plugin! (raw-dayjs raw-plugin)
  let
      factory $ js-cast raw-dayjs DayjsFactoryHost
      plugin $ js-callable raw-plugin
    .extend! factory plugin
```

- **npm 默认导出函数与闭合 `Fn` 签名（`js-cast` / `try-js-cast`）**：
  - `ns` 中用 `|pkg :default hud!` 导入的函数在 Typed Core JS 中是不透明的 `JsObject`，直接调用会报 `dynamic call target must have a closed Fn type`。在 `:features :js-ffi` 适配函数内用 `js-cast` 或 `try-js-cast` 把它收窄为闭合 `Fn` 签名，之后按普通函数调用。
  - `js-cast raw (Fn String Number (-> Number))` 在运行期检查 `typeof raw === "function"`，非函数抛 `TypeError`；`try-js-cast` 对非函数返回 `Option :none`。参数按原样传给宿主函数。
  - 返回类型为 `Unit` 的签名会把宿主函数的返回值规整为 `Unit`；带 `(:async)` 的签名返回的 Promise 由 `js-await` 消费。
  - 签名的参数和返回值只能是闭合的 JS FFI 类型：`Bool`、`Number`、`String`、`Unit`、`JsObject`、`JsNullish`、`JsPromise`、`JsValue`、`JsCallable`、`defexternal` 宿主 trait，以及同样闭合的嵌套 `Fn`。

```cirru.no-check
; :schema -> quote $ Fn JsObject (-> Number) (:features :js-ffi)
defn call-hud! (raw-hud)
  let
      hud $ js-cast raw-hud (Fn String Number (-> Number))
    hud |ok~ 4
```

- **任意未知 JS 值的非抛错受检收窄（`JsValue` / `js-value:*`）**：
  - 当 `:js-ffi` 适配函数读取未知类型的宿主返回值或属性（例如 `Reflect.get`、`postMessage` 事件 `data`、配置项字段）时，使用不透明边界类型 `JsValue` 及其非抛错收窄函数替代 `string?` / `number?` / `bool?` 动态谓词（旧 `type-of` 已在 `0.62.0` 物理移除），实现零 `Dynamic` 与零 `W_RUNTIME_TYPE_PREDICATE`：
    - `js-value:from`：`Fn T (-> JsValue) (:generics T) (:features :js-ffi)`，将宿主边界值封装为 `JsValue`（`:ffi :js` 与 `defexternal` 签名也可直接声明 `JsValue` 参数或返回值）。
    - `js-value:nullish?`：`Fn JsValue (-> Bool) (:features :js-ffi)`，当值为 `null` 或 `undefined` 时返回 `true`。
    - `js-value:as-string`：`Fn JsValue (-> (Option String)) (:features :js-ffi)`，`typeof v === "string"` 时返回 `Some`。
    - `js-value:as-number`：`Fn JsValue (-> (Option Number)) (:features :js-ffi)`，仅在有限数值（`typeof v === "number" && Number.isFinite(v)`）时返回 `Some`，`NaN` 与 `±Infinity` 返回 `None`。
    - `js-value:as-bool`：`Fn JsValue (-> (Option Bool)) (:features :js-ffi)`，`typeof v === "boolean"` 时返回 `Some`。
    - `js-value:as-object`：`Fn JsValue (-> (Option JsObject)) (:features :js-ffi)`，仅对非空 JS 宿主对象返回 `Some`，自动排除原语、JS 数组、`Map`/`Set`、`Uint8Array`/`Buffer` 与 Calcit 运行时名义结构，可直接衔接 `try-js-cast`。
    - `js-value:as-array`：`Fn JsValue (-> (Option JsObject)) (:features :js-ffi)`，`Array.isArray(v)` 时返回 `Some`（将 revoked Proxy 等访问异常安全转为 `None`）。
    - `js-value:as-buffer`：`Fn JsValue (-> (Option Buffer)) (:features :js-ffi)`，匹配 `Uint8Array` / Node `Buffer` 时返回 `Some`。
    - `js-value:as-callable`：`Fn JsValue (-> (Option JsCallable)) (:features :js-ffi)`，`typeof v === "function"` 时返回 `Some`。

```cirru.no-check
defexternal MetricsHost (:target :browser)
  :score Number

; defn js-array-length (arr) 配合如下元数据定义：
; :schema $ quote $ Fn JsObject (-> Number) (:features :js-ffi)
; :ffi $ {} (:target :browser) (:js $ {} (:inline "|(arr) => arr.length"))

; :schema -> quote $ Fn JsValue (-> (Result Number String)) (:features :js-ffi)
defn decode-host-score (raw)
  if (js-value:nullish? raw)
    Result :err |nullish-payload
    match (js-value:as-number raw)
      (:some n) (Result :ok n)
      (:none)
        match (js-value:as-object raw)
          (:some obj)
            match (try-js-cast obj MetricsHost)
              (:some host) (Result :ok (host :score))
              (:none) (Result :err |missing-score-field)
          (:none)
            match (js-value:as-array raw)
              (:some arr) (Result :ok (js-array-length arr))
              (:none) (Result :err |unsupported-js-value)
```

- **受检 JS 宿主异常边界（`try-js`）**：
  - 当 `:js-ffi` 适配函数需要把宿主同步抛错（例如未定义的全局构造或方法 throw）、浏览器/宿主 getter 异常（例如受限 iframe 中访问 `window.localStorage` 抛出 `SecurityError`）或异步 `calcit.js/js-await` 的 Promise rejection 转为结构化错误值时，使用 `(try-js body)` 替代已弃用的 `try`：
  - 返回闭合名义类型 `Result<T, String>`（成功为 `Result :ok value`，异常为 `Result :err message`），并由编译器根据 `body` 内是否出现 `js-await` 自动生成同步或 `async` 的 `try/catch` 边界。
  - `try-js` 严格要求词法 `:features :js-ffi` 与 JS 目标（`:browser` / `:node`），在 `--static-core`、Native 与 WASM/WASI 下拒绝。

```cirru.no-check
defexternal BrowserWindowStorageHost (:target :browser)
  :localStorage JsObject

defexternal WebStorageHost (:target :browser)
  :names $ {} (:get-item |getItem)
  .get-item $ Fn WebStorageHost String (-> (JsNullish String))

defexternal BlobTextHost (:target :browser)
  .text $ Fn BlobTextHost (-> String) (:async)

; :schema -> quote $ Fn String (-> (Result (Option String) String)) (:features :js-ffi)
defn read-local-storage (key)
  try-js
    let
        win $ js-cast js/window BrowserWindowStorageHost
        store $ js-cast (:localStorage win) WebStorageHost
      js-nullish->option (.get-item store key)

; :schema -> quote $ Fn JsObject (-> (Result String String)) (:async) (:features :js-ffi)
defn read-blob-text (blob)
  try-js
    let
        readable $ js-cast blob BlobTextHost
      calcit.js/js-await $ .text readable
```

- **编译期强类型 JS 字典构造（`to-js-dict` / `JsDictScalar`）**：
  - 面向 WebGPU、WebAudio、Fetch 等描述符驱动（Descriptor-driven）的 WebIDL API，`(to-js-dict desc)` 在编译期静态校验闭合名义 `defstruct` 并生成单态内联 JS 对象构造代码（零运行期反射、不回退到动态 `to-js-data`），返回 `JsObject`：
    - **嵌套 `defstruct`**：递归编码为普通 JS 对象，编译期将 kebab-case 字段名转为 camelCase（如 `:depth-or-array-layers` → `depthOrArrayLayers`）；若同一结构体内出现 camelCase 键名冲突则在编译期报错。
    - **`Number` / `String` / `Bool`**：直接输出 JS 原始值。
    - **`Option<U>`**：当值为 `Option :none` 时**完全省略该键**（既不写 `null` 也不写 `undefined`，满足 WebIDL 可选字典成员语义）；当值为 `Option :some v` 时递归编码 `v` 并写入。
    - **`List<U>`**：转为原生 JS `Array` 并递归编码每个元素。
    - **`defexternal` / `defexternal-union` / `JsObject` / `JsCallable`**：零拷贝原样透传。
    - **闭合的宿主 + 标量 `defunion`**：当普通 `defunion` 的每个成员均为 JS 原始标量（`Number` / `String` / `Bool`）或外部宿主句柄（`defexternal` / `defexternal-union` / `JsObject` / `JsCallable`）时（例如表示 WebGPU `GPUPipelineLayout | "auto"` 的 `defunion PipelineLayoutOption GpuPipelineLayout String`），同样零反射原样透传；若包含 `List`、`Map`、`Fn`、`Dynamic` 或普通 `defstruct`/`defenum`，编译期直接拒绝。
    - **`JsDictScalar`**：为强类型 Bitflags（`defstruct`）或 Wire Enum（`defenum`）在声明上标注 `(:impls JsDictScalar)` 并实现 `defimpl T JsDictScalar` 与 `.to-js-scalar`（返回 `JsDictScalarValue`，即 `Number` / `String` / `Bool`），编译期直接派发 `.to-js-scalar` 输出 JS 标量；同时支持在 `:tests` 等处直接调用 `.to-js-scalar`。
    - **静态拒绝开放类型**：遇到 `Dynamic`、普通 `Fn`、`Map`、`Set` 或未实现 `JsDictScalar` 的 `defenum` 时在编译期报 `E_JS_FFI_CONTRACT`。
  - `to-js-dict` 严格要求词法 `:features :js-ffi` 与 JS 目标（`:browser` / `:node`），在 `--static-core`、Native 与 WASM/WASI 下静态拒绝。

```cirru.no-check
defstruct TextureUsage (:impls JsDictScalar) (:bits Number)
defimpl TextureUsage JsDictScalar
  .to-js-scalar $ fn (self) (:bits self)

defenum TextureFormat (:impls JsDictScalar) (:rgba8unorm) (:bgra8unorm)
defimpl TextureFormat JsDictScalar
  .to-js-scalar $ fn (self)
    match self
      (:rgba8unorm) |rgba8unorm
      (:bgra8unorm) |bgra8unorm

defstruct Extent3D (:width Number) (:height Number) (:depth-or-array-layers Number)

defstruct TextureDesc
  :label $ Option String
  :size Extent3D
  :mip-level-count $ Option Number
  :format TextureFormat
  :usage TextureUsage
  :view-formats $ List TextureFormat

; :schema -> quote $ Fn TextureDesc (-> JsObject) (:features :js-ffi)
defn create-texture-descriptor (desc)
  to-js-dict desc
```

## 4. `Promise` 异步互操作（`JsPromise<T>` / `:async` / `js-await` / `js-for-await`）

异步函数在顶层 `:schema` 中标注 `(:async)`，局部异步闭包使用 `(the Async $ fn () ...)` 或 `(the (Fn ... (:async)) $ fn (...) ...)`（底层 `fn-type Async` 仍兼容），返回类型直接写 `await` 解包后的类型 `T`；未通过 `js-await` 消费异步返回值会报 `E_ASYNC_INVOCATION_REQUIRES_AWAIT`。

对于返回原生 `Promise` 的外部宿主接口（如 WebGPU 的 `requestAdapter` / `requestDevice` / `mapAsync`），在 `defexternal`、`:ffi :js` 或 `:features :js-ffi` 签名中声明参数化宿主类型 `JsPromise T`（支持与 `JsNullish` 等嵌套，如 `JsPromise (JsNullish AdapterHost)`、`JsPromise Unit`、`JsPromise Number`）。使用 `calcit.js/js-await` 等待 `JsPromise T` 时，类型推导与 Typed Core IR 精确保留结果类型 `T`，可直接衔接 `js-nullish->option` 与 `match`（对旧版 `JsObject` 的 `js-await` 保持向后兼容）：

```cirru.no-check
defexternal AdapterHost (:target :browser)
  :name String

defexternal GpuHost (:target :browser)
  :names $ {} (:request-adapter |requestAdapter)
  .request-adapter $ Fn GpuHost (-> (JsPromise (JsNullish AdapterHost)))

; :schema -> quote $ Fn GpuHost (-> String) (:async) (:features :js-ffi)
defn read-adapter-name (gpu)
  let
      raw $ calcit.js/js-await $ .request-adapter gpu
    match (js-nullish->option raw)
      (:some adapter) (adapter :name)
      (:none) |missing

; :schema -> quote $ Fn Number (-> (JsPromise Unit)) (:features :js-ffi)
defn sleep-ms (ms)
  new js/Promise $ fn (resolve _reject) (js/setTimeout resolve ms)

; :schema -> quote $ Fn String (-> (Result JsonValue String)) (:async) (:features :js-ffi)
defn poll-once (url)
  calcit.js/js-await $ sleep-ms 50
  json:parse "|{\"ok\":true}"
```

## 5. 模块内嵌 JS 实现（`:ffi :js`）

当需直接嵌入单表达式 JS 函数或引用模块内 `.js` 资源文件时，在定义上配置完整 `Fn` schema（含 `:features :js-ffi`）与 `:ffi :js`（自动内嵌 Source Map v3，支持 `node --enable-source-maps` 精确定位）：

```cirru.no-check
:schema $ quote $ Fn String (-> String) (:features :js-ffi)

:ffi $ {} (:target :node)
  :js $ {} (:file |js-ffi-assets/base-name.js)
    :modules $ {} $ :path |node:path
```

## 6. Typed Core JS（`calcit js`）外在块边界与封闭存在类型 `Any`

`calcit <entry> js`（以及 `:mode :js` 入口）直接从统一 Typed Core IR 生成 ES Module（按命名空间输出 `.mjs` 与入口 `main.mjs`）。其宿主互操作模型基于外在块嵌入（Foreign Lump Embedding）：

1. **宿主句柄作为不透明块隔离**：外部 JS 值以 `JsObject`、`JsValue`、`JsNullish<T>`、`JsPromise<T>`、`JsCallable`、`JsString` 或 `defexternal` 句柄形式停留在经定义级 `:features :js-ffi`（或 `:features $ [] :js-ffi`）或入口策略 `:feature-policy (:js-ffi :allow)` 授权的薄适配层内，在 IR 中降级为显式受检的 `JsHostBoundary` 或核心 `:js-ffi` 边界调用（`ns :import`、`try-js`、`try-js-cast`、`js-cast`、`js-value:*`、`js-nullish->option`、`js-string`、`js-callable` 与 `:ffi :js`）。
2. **全局对象安全限定与局部变量防遮蔽**：Typed Core JS 将所有 `js/<global>`（如 `js/Math`、`js/Error`、`js/Promise`、`js/window`）统一生成为 `globalThis.<global>` 访问，并自动回避局部变量命名遮蔽 JS 运行时内建全局对象，防止用户参数名（如 `Error`、`Object`、`Symbol`、`Math` 等）破坏生成的运行期检查与宿主调用。
3. **业务核心保持零 `Dynamic` 与零 `Opaque`**：适配函数在边界完成判空、形状收窄或解码后，向核心业务命名空间只返回闭合标量、容器或名义 `Struct` / `Enum` / `Option` / `Result`。
4. **封闭存在类型 `Any` 承接应用内异构槽位**：当组件缓存、命令载荷或插件上下文需要在不引入 `Dynamic` 的前提下存放多种闭合 Calcit 类型时，使用 `any:box` 装箱并通过 `any:downcast` 非抛错还原为 `Option<T>`：

```cirru
let
    boxed-pair $ any:box (assert-type ([] :resize 1280) (Tuple Tag Number))
    boxed-note $ any:box |ready
  assert= (Option :some 1280)
    match (any:downcast boxed-pair (Tuple Tag Number))
      (:some pair)
        let[] (_ width) pair
          Option :some width
      (:none) None
  assert= None
    any:downcast boxed-note (Tuple Tag Number)
```

生成 JavaScript 产物前，可先运行 `calcit <entry> js --check-only` 校验从入口（`:init-fn` 与 `:reload-fn`）可达的定义是否满足 Typed Core JS 目标要求，或运行 `calcit analyze typed-ir` 查看全程序就绪度与迁移处方：

```bash
# 仅校验可达定义的 Typed Core JS 目标就绪度（不写出 .mjs）
calcit calcit.cirru js --check-only

# 全程序就绪度与迁移处方报告
calcit calcit.cirru analyze typed-ir --format edn

# 按单个命名空间定位局部迁移项
calcit calcit.cirru analyze typed-ir --ns app.browser --format edn

# 从 Typed Core IR 生成 ES Module
calcit calcit.cirru js --emit-path js-out
```

`analyze typed-ir` 同时给出两项就绪判定与逐项 `:remedy` 修复指引：

- `:portable-ready`：为 `true` 时表示零 `Dynamic`、零 `Opaque` 且不含任何 `:js-ffi` 宿主边界，可直接作为 Browser JS 与 WASI/WASM 共享的纯静态核心模块。
- `:js-target-ready`：为 `true` 时表示零 `Dynamic`、零 `Opaque`、不含 `defwasm-import`、无阻塞性 Core Lint 错误（`:blocking-error-count` 为 `0`）、Perceus 引用计数校验通过，且所有 `JsHostBoundary` 均经定义级 `:features :js-ffi`（`:features $ [] :js-ffi`）或入口 `:feature-policy (:js-ffi :allow)` 授权，可直接执行 `calcit js`。若为 `false`，报告在 `:js-target` 的 `:findings` 与 `:core-lint` 的 `:errors` 中列出阻塞定义及对应 `:remedy`。

## 7. 门禁配置、FFI 盘点与常见诊断

```bash
# 查看与收紧入口的 js-ffi 策略及目标平台
calcit config show
calcit config set --entry browser feature-policy.js-ffi error

# 为已有 Fn schema 增加 js-ffi 能力标注
calcit calcit.cirru edit schema 'app.browser/update-banner!' --add-feature js-ffi

# 静态盘点裸宿主访问与候选 defexternal 骨架
calcit analyze weak-types --ffi-evidence --format edn
calcit calcit.cirru query context app.browser/update-banner! --format edn
```

需要存放异构运行时状态时，在 Native 与 Browser JS 目标下可直接使用具名 `Ref (Map Tag Any)`（配合 `any:box` / `any:downcast`）或 `Ref (Dyn Trait)`；在 WASM/WASI 与 `--static-core` 目标下使用无环 `RefSafe` 名义类型或容器；仅在需要透传未定型宿主值时对签名或 `Ref` 附加 `(:open :host)`，`analyze weak-types` 会将其计为 `intentional-open`。

| 诊断编号 | 触发原因 | 修复方式 |
| --- | --- | --- |
| `E_JS_FFI_FEATURE_REQUIRED` | 在未标注 `:js-ffi` 的函数体内执行宿主操作 | 下沉到带 `:features :js-ffi` 的小型适配器函数 |
| `E_TARGET_MISMATCH` | `:browser` 与 `:node` 绑定在错误入口混用 | 拆分共享核心命名空间与宿主专属入口 |
| `E_JS_FFI_CONTRACT` | 对裸 `JsObject` 访问静态字面量属性/方法 | 声明最小 `defexternal` 并使用 `js-cast` 或 `try-js-cast` |
| `E_JS_FFI_CONTRACT` | 直接解引用 `JsNullish<T>` | 先用 `js-present?` / `js-nullish->option` 收窄或改用 `.?-`/`.?!` |
| `E_JS_FFI_CONTRACT` | 向未列入 `:writable` 的外部字段调用 `js-set` | 核实宿主允许写入后加入 `:writable` 集合 |
| `E_UNSCOPED_UNSAFE_COERCE` | 在非 `:js-ffi` / `:erased-cache` 作用域调用 `unsafe-coerce` | 优先改用 `js-cast`、`try-js-cast` 或受检 decoder |

## 限制

- `js-cast` 与 `try-js-cast` 仅在 JavaScript 目标（`:browser` / `:node`）且声明 `:features :js-ffi` 的函数内可用，Native 运行时、`--static-core` 与 WASM/WASI 目标均在编译或执行前拒绝。
- `js-cast` 与 `try-js-cast` 在运行期只检查字段存在性与方法可调用性，不提前调用宿主方法，也不对外部方法的参数或返回值做运行期签名校验。
- `js-cast` / `try-js-cast` 的 `Fn` 目标不支持泛型、`:rest`、`:cases` 重载，参数与返回值不能是 `Dynamic`、`List`、`Map`、`Option` 等 Calcit 数据类型；运行期只检查目标是函数，不校验参数和返回值。
- `Uint8Array` 与 Node `Buffer` 属于字节视图而非通用宿主对象，须经 `try-decode-map-as ... Buffer` 解码，不通过 `js-cast` 或 `try-js-cast` 转换。
- `JsValue` 与 `js-value:*`（含 `js-value:as-array` / `js-value:as-buffer` / `js-value:as-callable`）及 `try-js` 属于 `:js-ffi` 宿主边界能力，不可直接构造 `(JsValue)`、不可通过 `any:box` 或 `DataShape` 序列化，在 Native、`--static-core` 与 WASM/WASI 目标下均被拒绝。
- `calcit js`（含 `:mode :js` 入口与 `calcit js --check-only`）要求入口可达定义不含未收窄的 `Dynamic` 类型、未降级 `Opaque` 节点与 `defwasm-import`，且所有 JavaScript 宿主边界均由定义级 `:features :js-ffi` 或入口 `:feature-policy (:js-ffi :allow)` 显式授权。
