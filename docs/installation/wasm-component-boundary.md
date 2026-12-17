---
title: "WASM Component 边界"
summary: "区分 Calcit core-module value ABI、Component contract 与 Canonical ABI adapter 的职责"
scope: "core"
kind: "spec"
category: "installation"
aliases:
  - "component model"
  - "canonical abi"
  - "defwasm export"
entry_for:
  - "calcit ffi export --boundary component"
id: core/wasm/component-boundary
parent: core/ffi
related:
  - core/ffi/interface-ir
  - core/host-capability-boundary
---

# WASM Component 边界

Calcit 将 WebAssembly core module 的内部 value ABI 与 Component Model 的公开类型边界分开。这两层不能通过改名或只生成 WIT 互相替代。

## 当前 core-module ABI

默认 native boundary 下，`defwasm-import` 和 `defwasm-export` 使用 Calcit value ABI：

- 参数和返回值统一用 WASM `f64` 承载；
- `Number` 直接传递，`String`、`List`、Struct 和 Enum 传递 Calcit heap 中的逻辑指针；
- 宿主需要理解 Calcit 的 tag、heap 和 memory layout；
- 可编译的普通 `defn` 供模块内部调用，`defwasm-export` 标记公开的宿主边界。

这一 ABI 适合直接控制 memory 的 JavaScript 宿主和回归测试，但不是 Canonical ABI。

## 目标分层

Component 路径分为三层：

1. Calcit 类型推导产生闭合的 function schema。`defwasm-import` / `defwasm-export` 只补充 direction 和 symbol，不建立第二套类型规则。
2. core 导出版本化 Component contract，并生成 Canonical ABI 与 Calcit value ABI 之间的 lift/lower adapter。
3. `calcit-bindgen` 从 contract 生成 WIT，负责 component packaging、manifest、ABI fingerprint、compatibility diff 和 runtime integration。

core 不带 WIT generator、WIT golden、component packaging 或 stale-artifact policy；`calcit-bindgen` 不猜测 Calcit heap layout，也不重做类型推导。

## 同步 Component 边界

0.14.20 已为 `Unit` 结果、`Bool`、`Buffer`、`Number`、UTF-8 `String`、递归同质
`List<T>`，以及闭合单态的 `Option<T>` / `Result<T,E>` 生成同步 Canonical ABI adapter。
0.15.1 进一步覆盖 monomorphic Struct record 与闭合单态 Enum；0.15.2 加入明确宽度数值类型。

Calcit 包本身只生成供 packaging 消费的 core module，不在主仓库内生成 WIT 或包装 Component。
独立的 `calcit-bindgen` 已能为基础类型、Option/Result、Struct 与 Enum 生成 WIT、包装 runnable Component，
并通过 Wasmtime 与 jco/Node 验证。
项目仍需显式安装和调用该工具，不能把裸 core module 当作 Component 产物。

Bool 的 Canonical ABI 使用 `i32`
的 `0`/`1`；import 与 export 两个方向都会验证输入和返回值，遇到其他整数、小数、负数、
NaN 或越界数值时直接 trap，不把非规范值静默解释为真假。Buffer 映射为 WIT
`list<u8>`，按原始字节的 `(ptr,len)` 传输；空 Buffer、内嵌零和非 UTF-8 字节都必须原样保留，
越界范围直接 trap。`List<T>` 直接复用类型推导得到的 item type，不增加运行时猜测；当前可递归组合
`Bool`、`Buffer`、`Number`、明确宽度数值、UTF-8 `String` 与 `List<T>`，例如 `List<List<Number>>`。列表的
Canonical ABI 使用元素区间 `(ptr,len)`，并按元素类型递归 lift/lower；空列表、嵌套空列表、非法 Bool
元素、长度乘法溢出和越界区间都按同一套规则处理。

`Option` 与 `Result` 直接使用类型推导保留的 `calcit.core` 名义类型，不会把推导出的 nil 合并 `T?`、用户自定义同名 Enum
或 Dynamic 值猜成这两个专用类型。它们与普通 Enum 共用 Canonical ABI variant layout：discriminant 后按 payload 的最大对齐
放置 payload，flat shape 则按 Canonical ABI join 规则合并各分支。当前覆盖 `Option<Number>`、`Option<String>`、
`Result<Number,String>`、`Result<Unit,String>` 与 `Result<List<Number>,String>`，import/export 两个方向都会验证
discriminant、Calcit 内部 enum tag/count、Bool 值和递归 memory range；非法输入直接 trap。`Unit` 结果对应零个
Canonical ABI result，Unit 参数应直接省略而不是占据一个伪值位置。Calcit 内部 value ABI 均由 adapter 隔离。

Calcit 已提供 `'Int8`、`'UInt8`、`'Int16`、`'UInt16`、`'Int32`、`'UInt32`、`'Int64`、`'UInt64`、
`'Float32` 与 `'Float64` 作为 source-level 数值 refinement，并通过 `number->int8` 等函数显式建立
受检边界证明。它们的运行时表示仍是统一的 `Number`。Component Interface IR v3 已将这些类型
分别导出为独立 `kind`；adapter 不能依据值范围或调用位置猜测宽度，也不能静默退化为 `Number`。
adapter 直接按 Canonical ABI 使用 `i32`、`i64`、`f32` 和 `f64` flat shape 及对应 memory layout。
两个方向都会拒绝越界、非整数、符号错误、无法精确进入 `f64` 的 64 位整数，以及不能原样往返的 `Float32`，
不引入兼容 writer 或运行时类型猜测。

## 用外部 WIT 封装组件

如果 WIT 由宿主或 WASI 标准提供，在项目目录导出接口，用即将交给 `wasm-tools component embed` 的同一份 WIT 校验。以下命令假设 `wit/` 的根包只定义目标 world，依赖包放在 `wit/deps/`。若根包定义了多个 world，先为目标 world 准备单独的根包，校验和封装都使用该目录。

当目标 WIT world 导出**命名接口**（例如 wasmCloud v2 / Kubernetes `WorkloadDeployment` 中通过 `hostInterfaces` 路由的 `wasmcloud:messaging/handler@0.2.0` 或自定义 `demo:pricing/engine@0.1.0`），可在 `defwasm-export` 定义的 `:ffi` 元数据中声明 `:wasm` 绑定（`:symbol` 可省略，默认取函数名）：

```cirru.no-check
'handle-message $ %{} 'CodeEntry (:doc |)
  :code $ quote $ defwasm-export handle-message (payload)
    str |ok: payload
  :examples $ []
  :ffi $ {}
    :wasm $ {}
      :interface |demo:messaging/handler@0.1.0
      :symbol |handle
  :schema $ quote $ Fn String (-> String)
```

编译器会按 Canonical ABI 约定为同步导出生成 `demo:messaging/handler@0.1.0#handle`（以及对应的 `cabi_post_demo:messaging/handler@0.1.0#handle`）；为异步导出生成 `[async-lift]demo:messaging/handler@0.1.0#handle` 或 `[async-lift-stackful]demo:messaging/handler@0.1.0#handle`，并从导入模块 `[export]demo:messaging/handler@0.1.0` 引入 `task.return` 与流原语。`calcit ffi export --boundary component` 也会同步在导出条目中输出 `:module` 与 `:symbol`。不同命名接口可以安全导出同名 WIT 函数而不发生符号冲突；若同一导出符号（含 `cabi_post_*`、回调或保留的 `memory`/`cabi_realloc`）发生冲突，编译期会以 `E_COMPONENT_IR_CONTRACT` 拒绝。

命名接口导出同样完整支持 record、variant、`Option`/`Result`、`List`、`Tuple`、`Char`、`flags`、WIT `resource`（`own<T>`/`borrow<T>`）以及超过 16 个展平参数的 `param_ptr` 溢出。封装完成后可直接在 wasmCloud v2 / Kubernetes `k8s/workload.yaml` 的 `hostInterfaces` 中按 `namespace`/`package`/`interfaces` 绑定宿主能力（例如将 NATS messaging 绑定到导出 `wasmcloud:messaging/handler@0.2.0` 的组件）：

```yaml
hostInterfaces:
  - namespace: wasmcloud
    package: messaging
    interfaces:
      - handler
      - consumer
    version: 0.2.0
```

完整的无状态纯 Calcit wasmCloud v2 / Kubernetes 端到端示例见 [`examples/wasmcloud-messaging-kv/`](../../examples/wasmcloud-messaging-kv/)（同时演示 `:feature-policy (:ambient-io :error) (:dynamic :error) (:global-state :error) (:trap :error)`、导出命名接口 `wasmcloud:messaging/handler@0.2.0` 与自定义检查接口、导入带受控 `resource bucket` 句柄的 `wasi:keyvalue/store@0.2.0-draft`、`wasmcloud.toml` / `k8s/workload.yaml` 以及直接通过 `calcit calcit.cirru wasi --world component --output build/component.wasm` 自动组装 WIT world 并产出标准 WASI Component 的构建流程；面向 `wasi:http/incoming-handler` 的无状态 HTTP 示例见 [`examples/wasmcloud-http/`](../../examples/wasmcloud-http/)，在 `calcit wasi --world http` 中声明标准 WIT 路径的同步 `defwasm-import` 与命名 WIT `defwasm-export` 同样会自动组装对应 WIT world 并直接输出 Component，详见 [WASI HTTP 文档](wasi-http.md#6-通用-defwasm-import--defwasm-export-自动-wit-world-组装与外部组合)）。

### 直接打包独立组件（`calcit wasi --world component`）

对于非 HTTP、非 CLI 的独立云原生组件（例如 wasmCloud v2 消息处理器、键值/定时任务 Worker 或自定义 RPC 组件），可直接运行 `calcit wasi --world component` 根据入口包中的同步 `defwasm-export`（支持命名 WIT 接口与顶层 world 函数）与可达的 `defwasm-import` 自动组装完整 WIT world 并打包输出验证通过的 WASI Component，无需维护手写 `.wit` 或安装外部 `wasm-tools`：

```bash
calcit calcit.cirru wasi --world component --output build/component.wasm
# 如需跳过内置封装、配合外部手写 WIT world 或异步接口使用：
calcit calcit.cirru wasi --world component --emit-core --output build/core.wasm
```

- `--world component` 要求至少声明一个 `defwasm-export`，并按纯能力注入模型拒绝环境型宿主 IO（如 `println`、`get-env`、`FsPath`、`quit!` 报 `E_WASM_CAPABILITY`）；宿主能力统一通过 `defwasm-import` 导入（未被引用的导入会自动裁剪）。
- 导出接口与导入接口引用受控 WIT `resource` 句柄时，编译器会自动在拥有该资源的导入接口注册 `resource` 并在导出接口生成跨接口 `use` 引用，支持 `borrow<T>` 与 `:own-params` `own<T>` 零泄漏往返。

```bash
out=$(mktemp -d)
calcit ffi export --boundary component > "$out/interface.cirru"
calcit-bindgen validate "$out/interface.cirru" --wit ./wit
```

`calcit wasm --boundary component` 与 `calcit ffi export --boundary component` 在 Component ABI 边界（Canonical ABI flat shape、linear-memory 字段偏移与 variant discriminant）保留 `defstruct` 字段与 `defenum` case 的源码声明顺序；当类型缺少源码声明顺序记录时回退为字母序。Calcit 内部（Runtime、JS/Native 相等性与哈希、`--boundary native` 与 WASM 堆布局）仍保持字母序规范化，并在 Component 边界的 lift/lower 过程中自动完成内部槽位与外部 WIT 声明顺序的映射。例如在 Calcit 中按外部 WIT 顺序声明 `(defstruct Datetime (:seconds UInt64) (:nanoseconds UInt32))`，Component 边界就会直接生成先 `seconds` 后 `nanoseconds` 的记录布局，同时不改变 Calcit 内部等值与排序语义。仍建议在 `wasm-tools component embed` 前运行 `calcit-bindgen validate "$out/interface.cirru" --wit ./wit`，逐项比对实际函数签名、record 字段声明顺序与 variant case 声明顺序，及早发现本地 `.cirru` 与外部 `.wit` 的不一致。[示例与复现命令](../../profiling/wasi-http-stream/README.md)

可用 `calcit-bindgen validate --help` 确认本机是否支持 `--wit`。已发布的 0.1.13 缺少该选项，示例文档给出了经过验证的 bindgen 提交。

## 类型闭包

0.15.1 已加入 monomorphic Struct record 的同步 core adapter：record 字段名称与嵌套类型来自单态化后的
`defstruct` schema，Component ABI 边界顺序保留源码声明顺序（缺省时回退字母序）并与 Calcit 内部字母序槽位映射；record field layout 复用与 List/Option/Result 相同的递归 value walker；不会从运行时值猜测字段。
Struct 参数按字段 flat shape 展开，多结果返回使用 Canonical ABI return area；当总展平参数超过 16 个时，导出与导入侧均按 Canonical ABI 规范自动溢出为线性内存参数块指针（`i32` `param_ptr`），并负责嵌套自有字段与参数块的回收。lift/lower 均验证 canonical memory、Calcit 内部 field count 与 nominal struct tag。嵌套 Struct、`Char`（Unicode 标量值 `0..=0x10FFFF` 排除代理区间）、`Tuple<T1, ...>`（按字段对齐/填充并拒绝空元组与 `Unit` 元素）、`<=32` 位宽 WIT `flags`（`u8`/`u16`/`u32`）以及已受支持的闭合类型共用同一套递归规则，generic 必须在边界处已经具体化。

闭合单态 Enum 的 case 顺序在 Component ABI 边界来自源码声明顺序（缺省时回退字母序），并直接决定从零开始的外部 WIT discriminant，lift/lower 时按变体名称与内部字母序布局映射；无 payload、
单 payload 和多 payload case 都使用同一套递归布局，多 payload 在 WIT 中由 consumer 表达为 tuple。payload 可以继续包含
已支持的闭合类型与 Struct。边界不会根据运行时 tag 猜测 declaration，也不会接受 anonymous/open Enum、generic Enum、
递归 Enum 或无法解析的声明；无 payload case 应直接省略 payload，显式 `Unit` payload 会给出带 schema path 的错误。

明确宽度的整数/浮点数已在 0.15.2 具备 source-level refinement，Component Interface IR v3
会确定性导出对应宽度，Canonical ABI adapter 复用相同递归 walker 处理 Struct、Enum、List、Option 与 Result 中的嵌套值。

### 受控 WIT `resource` 句柄（`own<T>` / `borrow<T>`）

自 `0.64.0` 起，Component Canonical ABI 支持受控的 WIT `resource` 句柄（`own<T>` 与 `borrow<T>`），用于无泄露、确定性地跨越宿主接口持有不透明资源（例如 KV bucket、文件描述符或连接句柄）：

- **资源声明**：在命名空间顶层声明一个**零字段** `defstruct`，并在定义元数据 `:ffi` 中标注 `:wasm` 的 `:interface` 与 `:resource` 名称（含字段的资源声明报 `E_COMPONENT_IR_CONTRACT`，元数据缺失或非法报 `E_COMPONENT_IR_CONTRACT`）：

```cirru.no-check
'Bucket $ %{} 'CodeEntry (:doc "|Opaque WIT resource handle")
  :code $ quote $ defstruct Bucket
  :examples $ []
  :ffi $ {} (:wasm $ {} (:interface |demo:kv/store@0.1.0) (:resource |bucket))
  :schema $ quote StructDef
```

- **构造与方法导入**：使用 `defwasm-import` 按 WIT Canonical 名称引入构造器与方法（如 `|[constructor]bucket`、`|[method]bucket.get`、`|[method]bucket.set`）。
- **借用与所有权转移（`borrow<T>` vs `own<T>`）**：
  - `defwasm-import` 与 `defwasm-export` 中的资源参数默认按 `borrow<T>` 传递，调用方保留所有权；
  - 需要按 `own<T>` 转移所有权的参数，在 `:ffi` 的 `:wasm` 元数据中通过 `:own-params` 声明零基参数下标（例如 `:ffi $ {} (:wasm $ {} (:own-params $ [] 0))`；下标越界、指向非资源参数，或对 `[method]` 导入将作为接收者的 0 号参数标为 `own` 时，编译期均报 `E_COMPONENT_IR_CONTRACT`——WIT resource 方法的接收者始终按 `borrow<T>` 借用 `self`）；
  - 函数返回值中的资源（直接返回或包装在 `Option<T>` / `Result<T, E>` 中）统一按 `own<T>` 转移给调用方。
- **确定性释放与运行期安全**：Perceus RC 在拥有型句柄引用计数归零时自动调用 `[resource-drop]<resource>` 释放资源；将已移动（moved）句柄再次使用，或试图把 `borrow<T>` 句柄转交给要求 `own<T>` 的消费者，均会在运行期确定性触发 trap，不产生悬垂句柄或重复释放。

以下形状不进入同步 Component 边界，并在 contract 导出或 adapter 生成阶段拒绝：

- `Dynamic`、Fn/closure 和 `Ref`；
- JavaScript object 与 opaque host object；
- 没有显式传输表示的 Map/Set；
- 没有 monomorphize 的 generic；
- rest/optional arity 或不完整 schema。

诊断必须包含 definition 和 schema path，不能退化为 universal value，也不能把错误推迟到 runtime。

## CLI 收敛

Component contract 沿用 `calcit ffi export`，通过 `--boundary component`
显式选择。该边界不新增顶层 component/WIT 命令。

- Component Interface IR v4 默认输出 Cirru EDN；
- `--format json` 用于需要 JSON 的 consumer；
- native raw-binding inventory 保留 human 输出和显式 `--json` 入口，但 consumer 必须检查新的 schema version；
- Cirru EDN 和 JSON 必须表达同一个 versioned contract 与 revision。

生成 adapter 时继续沿用 `calcit wasm`：

```bash
calcit wasm calcit.cirru --boundary component --emit-path target/component-core
```

当前 adapter 覆盖 `Unit` 结果、`Bool`、`Buffer`、`Number`、明确宽度数值、UTF-8 `String`、递归同质
`List<T>`、闭合单态 Option/Result、monomorphic Struct record 与闭合单态 Enum 的同步 import/export。
Bool 使用 Canonical ABI `i32` 并严格限制为 `0`/`1`；Number 直接使用 `f64`；明确宽度数值使用
Canonical ABI 对应的 `i32`、`i64`、`f32` 或 `f64`。Buffer 映射到 WIT
`list<u8>`，String 映射到 WIT `string`；`List<T>` 只接受闭合、单态且 item type 已受支持的 schema，
并递归使用对应元素 layout，不把异构值或 `Dynamic` 猜成列表元素。Buffer、String 和 List 的 core 参数
都展开为 `(ptr,len)`，但 lift 后保持不同的 Calcit 类型。Option/Result 与普通 Enum 使用统一 variant layout
与 flat join；Struct 按声明顺序（或回退字母序）的 schema field layout 递归组合相同 value shape，并与内部字母序槽位映射，不为每个类型组合增加独立规则。
export 对应 `canon lift`，超过同步 Canonical ABI 单结果上限的 flat results 返回指向 return area 的 `i32`
指针；import 对应 `canon lower`，结果使用 caller 传入的 return area，再复制回对应的 Calcit 值。两者是
Canonical ABI 针对不同方向规定的函数形状，不是可以互换的自定义约定。core module 只保留显式声明的
Component imports，同时导出 `memory` 与可按需增长 memory 的 `cabi_realloc`，不会携带 native core target
的隐式 `math/io` imports。同步 export 会为需要归还 guest-owned memory 的结果生成 `cabi_post_<export>`；
尚未 lowering 的 schema 继续在生成阶段明确失败；`readable-byte-stream` 只通过下文的作用域化有界
consumer 进入 core adapter，不会落入普通 Calcit value ABI。

`cabi_realloc` 与 Calcit 内部对象共享同一个 heap 高水位，但 Canonical ABI allocation 另带内部 header 与 free list。
`cabi_realloc(old-ptr, old-size, alignment, 0)` 会验证 ownership 并回收 allocation；后续兼容 alignment 与 capacity 的请求
会复用已释放区域。canonical byte range 只保证调用方请求的 alignment，Calcit 内部 Struct、Enum、List 等
f64-backed object 则在写入 header 前恢复 8 字节对齐。因此 String/Buffer 的奇数长度 allocation 不得让后续 nominal
object 的 pointer 依赖调用顺序；adapter 仍会把未对齐的外部 canonical pointer 当作非法输入 trap。

同步结果完成 lift 后，Component runtime 自动调用对应 post-return。回收逻辑按闭合 schema 递归处理 String、Buffer、
List、Struct、Enum 与 Option/Result：List 先释放每个含 ownership 的 element 再释放 backing storage，variant 只访问当前
discriminant 的 payload，最后释放间接 return area。primitive scalar 与 Unit 不生成无意义的 post-return；只含 scalar
但因 flat 上限使用间接 return area 的复合结果仍需回收该 area。

## 异步 Component 合约

0.15.3 从函数 schema 已有的 `:async true` 推导 Component definition 的必填
`invocation: async`；没有该标记的边界确定性导出为 `invocation: sync`。该字段只声明调用语义，
不会把 native `async-task-v1` 的句柄、事件队列或 scheduler 规则搬进 Component contract。

异步函数的参数与返回 schema 和同步函数使用同一套闭合类型规则，typed `Result<T,E>` 仍作为
普通返回类型保留。WASI 0.3 adapter 负责 async function 的 Canonical ABI、取消与 drop；
Calcit 表层不重复引入 `Task<T>`。v4 contract 只固定作用域化 `readable-byte-stream`，不泛化为
`stream<T>`；单一 readable ownership、背压、取消和 drop 仍由 core adapter 闭环。

### 作用域化有界字节流消费

`ReadableByteStream` 只允许作为 async `defwasm-export` 的唯一直接参数。导出函数必须只有一个有效主体表达式，
直接调用 `consume-readable-byte-stream stream max-total-bytes max-chunk-bytes on-chunk`；两个上限必须是正整数字面量，
且 chunk 上限不能大于总量上限。handler 必须是顶层、同步、单态的 `(Buffer) -> Bool` 函数；返回 `true` 继续读取，
返回 `false` 表示成功提前停止。导出结果固定为 `Result<Unit, StreamConsumeError>`，当前可恢复错误只有
`:total-limit`：

```cirru
defn on-chunk (chunk) true

defwasm-export consume (stream) (consume-readable-byte-stream stream 1048576 65536 on-chunk)
```

```cirru
quote $ Fn ReadableByteStream
  -> $ Result Unit StreamConsumeError
  :async
```

adapter 始终只保留一个 outstanding read，并把下一次请求限制为 chunk 上限与“剩余总量加一”中的较小值；多读一个字节
只用于确定性识别超限，不会交给 handler。阻塞读取通过 stackless callback 恢复；EOF、提前停止和超限都会 unjoin、drop
readable end 与 waitable set，并且只调用一次 `task.return`。父任务取消时先执行 async `stream.cancel-read`，必要时等待取消
完成，再 exactly-once drop 并调用 `task.cancel`。`ReadableByteStream` 不可保存、复制、包装或作为普通 Number 使用；
`consume-readable-byte-stream` 在这个编译器识别的 export 形状之外会明确报错。该能力继续使用现有
`calcit wasm --boundary component` 与 `calcit ffi export --boundary component`，不增加命令入口。

当前 core adapter 已覆盖 async export，以及 direct/indirect async import。导出的 core 函数沿用参数的 Canonical ABI flat shape。
对直接尾调用同签名 async import 的 export，编译器生成 `[async-lift]<export-symbol>` 与配套
`[callback][async-lift]<export-symbol>`：立即完成时直接 `task.return`；需要等待时将 return area、subtask 与
waitable set 写入每个 Component task 独立的 context，并向宿主返回 `WAIT`。callback 接收 subtask 进度后继续等待或
完成；收到父任务取消事件时先调用 async `subtask.cancel`，必要时等待子任务进入终态，再清理 handle 并且只调用一次
`task.cancel`。不同 task 不共享可变的全局回调状态，因此可以交错恢复。

不满足“单一直接尾调用、参数顺序不变、闭合 schema 完全相同”的 async export 仍使用
`[async-lift-stackful]<export-symbol>`，避免编译器猜测一般 Calcit 控制流的 suspension point。两条路径都没有普通 core
result；Calcit 返回值会按返回 schema lower，并且恰好调用一次 packaging 注入的 `task.return`。
Canonical ABI 禁止 `async` lift 同时配置 post-return；`task.return` 返回时结果已经完成 lift，因此两条 async 路径会在
该调用之后立即使用与同步 post-return 相同的递归 ownership 规则释放 canonical result allocation。取消发生在结果交付前时，
只释放尚未初始化的 return area 与 callback state，不读取其中可能未写完的 payload。
`task.return` import 对顶层导出使用模块名 `[export]$root`（对命名接口导出使用 `[export]<interface>`）与字段名 `[task-return]<export-symbol>`；`wit-component` 据此将每个字段连接到具有对应 result type 的 `canon task.return`。这一命名只存在于 core 与 packaging 的内部契约，不是新的 Calcit API。

显式 async import 使用 `[async-lower]<import-symbol>`；在不超过 4 个 flat 参数时直接传参，更宽的签名按 Canonical ABI 把全部逻辑参数写入一个
对齐后的 parameter record，并向 raw async import 传递单个 record pointer。两种形状都始终通过 return area 写入
非 Unit 结果。adapter 解码 async lower 返回值低 4 位：`0`/`1` 保留输入与输出内存，将高位 subtask 加入独立
waitable set，并等待 `starting`、`started` 到 `returned`；`2` 表示无需 subtask 的立即返回。收到终态后先从 set
移除再分别 drop subtask 与 set，typed `Result<T,E>` 继续按普通返回 schema lift；不会临时退回同步 import ABI。

packaging 还需连接 `$root` 下的 `[waitable-set-new]`、`[waitable-set-wait]`、`[waitable-set-drop]`、
`[waitable-join]` 与 `[subtask-drop]` canonical builtins；stackless 路径还使用 context get/set、async
`subtask.cancel` 与 export `task.cancel`。Wasmtime 宿主必须同时启用 component async 与 more-async-builtins。
stackful fallback 会清理并 trap 已收到的 `cancelled-before-started` / `cancelled-before-returned` 终态；一般 Calcit
控制流中的 typed cancellation 仍未定义，不伪装成普通 typed error。完整 runnable Component 继续由 calcit-bindgen 验收。

## 有界 WASI HTTP client

0.16.1 首先提供 client-only、完整缓冲的 HTTP 能力，不等待 streaming、service 或完整 cancellation。
Calcit contract 使用 `calcit:wasi-http/client.request`，request 和 response 都是闭合的 Struct/Enum，
body 只允许 empty、UTF-8 text 或 bytes；每次请求必须携带 `max-response-bytes`。网络未授权、宿主不支持、
请求非法、传输失败和响应超限分别返回 `HttpError`，不得伪造空的成功响应。

可重复的构建链仍然只使用已有入口，contract 默认输出 Cirru EDN：

```bash
calcit app.cirru wasm --boundary component --emit-path target/component-core
calcit app.cirru ffi export --boundary component > target/component-interface.cirru
calcit-bindgen generate target/component-interface.cirru \
  --core-module target/component-core/program.wasm \
  --out target/component
```

`calcit-bindgen 0.1.7` 默认同时生成 runnable Component 与
`rust/wasmtime-http-host`。应用复制示例中的 Cirru EDN capability 模板，显式配置 Component、导出入口、
严格类型的参数、允许的 `scheme://authority`、响应上限与 preopen，再直接运行生成的 host。默认配置拒绝
全部网络；端口属于 authority。生成器保留最终 Component 的 `calcit:wasi-http/client` import identity，
应用不需要手写 Canonical ABI value 构造、include adapter 或维护源码 path dependency。

生成 host 的 stdout 只承载 Cirru EDN 结果，诊断写入 stderr；配置类型不符会报告字段路径，不回退到 JSON
或 Dynamic 猜测。CI 使用 `calcit-bindgen check` 验证生成目录是否与 contract 和 core module 同步。
generated host 内由 Cargo 创建的 `Cargo.lock` 与 `target/` 是唯一被忽略的运行产物，因此真实运行后仍可
check 或安全再生成；任何其他未知文件仍受 manifest 所有权保护。
需要文件化业务调用时，`:arguments-file` 与 `:result-file` 继续复用同一 Cirru EDN capability 和
preopen 列表，不增加 Calcit 命令或另一套 host。guest 返回的权限、transport、响应超限等结果同时保留
typed Cirru EDN payload 与稳定进程退出码；参数文件解析等调用前 host 错误则以 stderr 和退出码表达，
不会伪造 guest 结果。两类失败都可供脚本和 Agent 稳定编排。
需要嵌入已有 Rust runtime 的高级应用仍可使用底层 `wasmtime-http` library API，但它不再是起步路径。

当前可复制的稳定宿主路径复用 Wasmtime 47 的 WASI 0.2 `wasi:http/outgoing-handler` 生产传输，
而 Calcit-facing Component contract 保持 WASI 0.3 原生 async。portable、直接依赖 WASI 0.3 HTTP host
模块的 adapter 仍被 Wasmtime 当前标记为 experimental 的 tooling 阻塞，不作为可复制路径提供；等该模块稳定后，
只需替换 adapter 内部实现，Calcit contract、命令入口与 `WasiHttpConfig` 边界都不改变。

CI 的可用性基线不是“能生成 WIT”：同一份 Calcit contract 必须分别经过 JS host 和 Wasmtime host，
请求真实本机 HTTP 服务，并覆盖成功、capability denied 与 response-too-large。用户可观察的 Result、Struct
和 Enum 形状由定义上的 `:tests` 固定；Rust/JS 测试只验证 packaging、Canonical ABI 和真实宿主行为。
当前明确不覆盖 streaming body、HTTP service、redirect 自动跟随和主动取消，这些限制不会被静默模拟。

[`examples/wasi-http-client/`](../../examples/wasi-http-client/) 提供可复制的最小应用：Calcit Snapshot、
由固定发布版本生成的默认拒绝 Wasmtime host，以及从 Cirru EDN contract 到 runnable Component 的完整命令。
这个示例复用上述边界和现有命令，不引入测试专用 import、源码 path dependency 或新的 CLI 包装层。

## 实施顺序

1. 导出 directional typed contract，完成确定性、数值宽度、诊断和 Cirru EDN/JSON 等价。
2. 为 Bool、Buffer、Number、明确宽度数值、String、递归同质 List、Unit 结果、闭合单态 Option/Result、Struct record 与普通 Enum variant 生成 Canonical ABI import/export adapter。
3. 由 `calcit-bindgen` 生成 WIT 并打包 runnable component，在 Wasmtime 和 jco 做端到端往返。
4. 由 Component Interface IR v4 的显式 invocation 驱动 WASI 0.3 async function adapter：已完成 export 的 `task.return`、direct/indirect import 的 subtask/waitable/drop，以及直接尾调用 export 的 stackless callback cancellation。
5. `readable-byte-stream` 已固定为 async export 的直接 `stream<u8>` 参数；core adapter 已完成有界 chunk、单个 outstanding read、主动取消和 exactly-once drop，并由真实 Wasmtime 延迟 producer 验证，raw handle 不进入普通 Number ABI。
6. 在异步基础上继续交付有界 buffered WASI HTTP client；service 与更底层 socket 后置。

用户可观察的类型与语义优先由 Calcit definition `:tests` 覆盖；Rust 测试只覆盖 contract serialization、WASM encoding、Canonical ABI/memory layout 和 unsupported boundary。

## 编译失败与限制

代码生成从配置入口和实际导出入口检查已发射的直接调用与具体函数值引用；可达 helper 编译失败时，诊断带出其 namespace/definition，阻止产出 artifact。导入常量的失败还会保留被导入定义的名称。未被引用的依赖 slot 不会仅因自身不受支持而阻断正常入口。

- 运行时 `quote` / `quasiquote` 值及一般 `format-to-lisp` 尚不支持，编译时明确拒绝，不以 `0` 或 nil 替代。
- `to-lispy-string`、`&number:format`、OS/backend 及 definition 元数据查询尚不支持，统一给出 unsupported proc 诊断。
- 残留的运行时 enum 校验和 builtin impl 注册明确拒绝，不跳过校验或参数求值。
- `(format-to-lisp (quote ...))` 的静态字符串路径继续支持，断言失败仍保留错误文本与失败状态。
- 合法 Number `0` 和 Unit 保留已有 core value ABI；不能将所有零常量解释为占位回退。
- core value ABI 的函数表索引由宿主管理，任意外部索引的安全性不等同于编译器对具体函数值引用的检查；Component 边界继续拒绝 Fn/closure。
