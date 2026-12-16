---
title: "WASM 支持矩阵"
summary: "calcit wasm / calcit wasi 能编译哪些构造、需要什么类型证据，以及每个 E_WASM_* 诊断的含义"
scope: "core"
kind: "reference"
category: "installation"
aliases:
  - "wasm support matrix"
  - "wasm diagnostics"
  - "E_WASM"
  - "wasm unsupported"
---
# WASM 支持矩阵

本页说明一段 Calcit 代码能否由 `calcit wasm`（browser/embedded core module）与 `calcit wasi`（WASI `command` world、`--world http` 面向 `wasi:http/proxy@0.2.12`，或 `--world realtime` 面向 `calcit:realtime@0.1.0`）编译。自 `0.62.0` 起，**Perceus RC 线性内存后端已成为 `calcit wasm` 与 `calcit wasi` 的唯一后端**（已完成当前 WASM 测试集全部未排除项的 `calcit-core.cirru` `:tests` 100% 对齐），旧版 `emit_wasm` 半空间拷贝后端与 `--legacy-wasm` / `CALCIT_LEGACY_WASM` 回退开关均已物理移除（`--perceus` 保留为兼容无操作别名）；同时 WASM/WASI 目标统一执行无环 `RefSafe` 校验（`E_REF_CYCLE_UNSAFE`）。共享的纯语言降低与类型/能力校验在各目标间复用，下表中的 WASI 宿主能力行默认描述 `command` world（`wasi:cli/command@0.3.1`）；`--world http` 复用纯语言降低、`println` / `eprintln` / `echo` 标准日志流，以及 WASI `0.2.12` 时钟与安全随机数（`unix-time-ms`、`monotonic-time-ms`、`secure-random-bytes`），并拒绝仅限 `command` 的宿主能力（`get-args`、`get-env`、`read-stdin-text`、`FsPath`、`wait-ms`、`quit!`），用法与限制见 [WASI HTTP proxy (`--world http`)](../run/cli-options.md#wasi-http-proxy---world-http)；`--world realtime` 则只保留纯计算与顶层 `defref` 状态，按 `calcit:realtime@0.1.0`（`world realtime`）契约导出 5 个顶层同步函数（产物以 `wasm-tools component wit` 查看时呈 `package root:component; world root` 的顶层裸导出），用法见 [WASI Realtime 状态组件](wasi-realtime.md)。WASI 宿主能力另见 [宿主能力边界](host-capability-boundary.md)，Component 类型见 [WASM Component 边界](wasm-component-boundary.md)。

## 状态

- **supported**：直接编译，结果与 native 一致，由 core `:tests` 在 WASM 上回放验证。
- **supported-with-type-evidence**：只有预处理已经证明了闭合的具体类型时才能编译，缺少证据时报告对应的 `E_WASM_*` 诊断。补充证据的方式是给参数、返回值或局部绑定写出具体类型，或改用已证明的 nominal 构造，而不是把类型放宽为 Dynamic。
- **unsupported**：当前 WASM 后端明确拒绝，诊断为 `E_WASM_UNSUPPORTED` / `E_WASM_COMPARE_UNSUPPORTED` / `E_WASM_CAPABILITY` 等；这是目标后端的支持边界，不改变该构造在 native 与 JS 上的语义。

入口与显式导出函数可达的依赖会在 WASM/WASI 编译期拒绝（unreachable 依赖不会执行）。生成了产物仍应实际调用入口验证行为。

WASI command 和 HTTP handler 执行 `raise |订单不存在` 时，会先向宿主 stderr 写入 `Calcit raise 订单不存在`，随后触发 trap。命令以失败状态退出；HTTP 响应不包含这条应用诊断。字符串、数值和布尔参数可直接显示，其他类型显示为 `<value>`。直接调用 `&list:nth` 发生越界时，Wasmtime 的 trap 回溯会指出索引操作。单纯读取列表的命令无需为此启用异步标准流。浏览器 core WASM 沿用宿主的 trap 通道。

## 表层构造

| 构造 | 状态 | 证据或说明 | 验证 |
| --- | --- | --- | --- |
| `if`、`when`、`when-not`、`if-not`、`and`、`or`、`not` 与 `defn` / `let` / `recur` 尾递归 | supported | 条件统一严格要求静态与运行时 `Bool`（非 `Bool` 静态报 `E_NON_BOOL_CONDITION` / `E_PROC_ARG_TYPE_MISMATCH`）；已证明封闭标量与非空堆指针在内部直调中使用原生 `i32`/`i64` 槽位，原生宿主导出、闭包 trampoline 入口与开放类型保留 f64 值 ABI | core `:tests`，如 `calcit.core/recur`、`calcit.core/if` |
| Number、Bool、nil、Unit、String、tag 字面量 | supported | 仅在开放/擦除类型或 `=` 比较等通用值 ABI 下 nil、false、Unit 与 0 共用 f64 表示，见下文诊断说明；条件分支已限定为 `Bool` | core `:tests` |
| 具体标量输入的 `&type-of`（内部）、`number?`、`bool?` | supported | 已证明的 Number（含数值 refinement）、Bool、Nil、Unit 优先使用真实类型证据，实参仍求值一次；不会将 false／nil／Unit 的零值重新解释为 Number，合法 Number 也不会被同值堆地址覆盖（公开 `type-of` 已在 `0.62.0` 移除） | `calcit.core/number?` 的 `:scalar-kind-evidence` 测试与 WASM 参数失败路径回归 |
| `nil?`、`nil->option` 与 Option 在可空拼接／开放类型上的判断 | supported-with-type-evidence | 需要具体类型区分 nil、false 与 0（`E_WASM_NIL_TYPE_EVIDENCE`）；直连 nil 拼接的 `nil->option`、字面量 `get-in` / `dissoc-in` / `assoc-in` / `update-in` 已按闭合静态路径降低，其余开放遍历仍按 `E_WASM_CALL_SPECIALIZATION` 等诊断拒绝 | `calcit.core/nil->option#collapses-nil-joins-under-declared-option`、`calcit.core/get-in#handles-empty-path-and-nil-base`、`calcit.core/dissoc-in#dissocs-nested-maps-and-list-indexes` |
| 数值排序比较 `&<`、`&>` 及其表层调用 | supported-with-type-evidence | 操作数需要 Number 证据；已知非 Number 保留实参求值后 trap，开放类型在 scalar 擦除前报告 `E_WASM_NIL_TYPE_EVIDENCE`。具体 Number 的泛型调用复用调用点特化；`identical?` 不受数值限制 | `calcit.core/contains?` 的 `:enum-numeric-evidence` 测试与 WASM 宿主失败路径回归 |
| `sin`、`cos`、`pow` | supported | `calcit wasi`（0.3 command / Preview 1 / `--world http`）与 `calcit wasm --boundary component` 按可达性静态链接内嵌纯 WASM 软件版 `libm`（保留 `pow 1 y = 1` 与 `pow -1 ±Inf = 1` IEEE 快速路径），不要求宿主 `math/*` 导入；未调用时由链接器裁剪掉辅助函数与常量表。`calcit wasm`（`--boundary native`）沿用 `math/*` 宿主导入 | `calcit.core/sin`、`calcit.core/cos`、`calcit.core/pow` 的 `:wasi` 核心测试与 Wasmtime 端到端用例 |
| List / Map / Set / Struct / Enum 值与 core 方法 | supported | 线性内存 + bump allocator；`#{}` 字面量与 `&list:to-set` 按静态元素类型去重 | core `:tests` |
| `foldl` / `&list:foldl` | supported | List 和 Set 逐项传给回调。Map 逐项传入二元 List `[key, value]`，静态已知的 Map 为回调保留 `Tuple K V` 类型，可用 `let[]` 分别取得键和值，也可显式接收 `List Dynamic`。空集合返回初始值；开放接收者按实际容器分派，其他值会 trap | `calcit.core/foldl#folds-map-as-key-value-lists`、`calcit.core/foldl#keeps-map-key-and-value-types`、`calcit.core/&list:foldl#keeps-map-key-and-value-types` |
| `update` 作用于 List / Map / Enum | supported | 按运行时类型分派：List 下标越界或 Map key 不存在时原样返回且不调用回调；Enum 下标越界时 trap，对应 native 的 range error | `calcit.core/update#updates-list-by-index-and-skips-missing-slots` |
| 已证明的普通方法调用、trait 方法 | supported-with-type-evidence | 普通方法复用接收者的实际实现：List、Map、Set 等内建类型使用固定方法表，成员类型仍可为泛型；名义值还需证明实际附带的实现身份。显式 trait 调用仍需具体类型（`E_WASM_TRAIT_TYPE_EVIDENCE`、`E_WASM_TRAIT_RESOLUTION`） | `test-types-inference.main/find-last-positive-index#typed-number-receiver`、`find-last-matching-index#keeps-number-and-string-element-types`；名义实现由 `:impl-origin-portable` 测试覆盖 |
| `slice`、`.slice` 与自定义 `Sliceable` | supported-with-type-evidence | 终点为 `Option<Number>`：`Option :some end` 指定终点，省略或 `Option :none` 取到末尾；接收者和实现需要可静态解析，保留 String 的 Unicode 标量单位与 List 成员类型 | `calcit.core/slice#option-endpoints-through-function-method-and-trait`、`test-types-inference.main/slice-with-contract` 的四项共享测试 |
| 固定参数函数、普通内联闭包与立即调用的尾部 Option 缺省 | supported-with-type-evidence | 省略实参补入真实名义 `Option :none`，不使用 nil；已知不可变泛型函数的局部别名在调用点取得参数证据后特化 | `calcit.core/slice#inline-option-omission-keeps-nominal-none`、`test-types-inference.main/slice-with-contract#custom-function-reference`、`test-types-inference.main/option-recur-sum#immediate-option-completion` |
| `&map:diff-triple` 的公共键值行 | supported-with-type-evidence | 对小型 Tag 字面量 Map，遍历公共行时可按键恢复两侧已知的堆值类型，例如同一行比较两张 Map，另一行比较两个 List。嵌套值仍须满足原来的判等要求 | `calcit.core/&map:diff-triple#compares-common-values-by-tag-field` |
| 匹配补丁列表中的名义 Enum | supported-with-type-evidence | 不同分支返回同一枚举的不同标签时，若各标签的载荷类型可确定，`match` 会按标签恢复类型，例如从 `:replace` 读取 Map、从 `:assoc` 读取 List。若查找后只知道载荷已封箱，四则运算会在运行时检查 Number 标签。 | `app.main/number-changes#matches-aggregate-payloads-by-variant`、`#checked-arithmetic-on-lookup` |
| 已知目标的函数值、局部别名与函数组合 | supported-with-type-evidence | 目标明确时复用具名调用的 lowering，支持定参局部别名、闭包捕获、`map/foldl`、具名 rest 直接调用与字面量 spread；`Fn` 的 `.map` / `.mappend` / `.bind` / `.apply` 组合及 tag key 的 `.sort-by` 优先在调用点静态特化；WASI Component 路径在编译期沿可达闭包与静态目标校验宿主能力与依赖（`E_WASI_COMMAND_DEPENDENCY` / `E_WASI_COMMAND_CAPABILITY`）。注：将 `&` rest 函数作为定参第一类函数值传递、以及部分词法遮蔽别名链间接调用签名仍在后续 Perceus 对齐项中追踪（见 `scripts/core-tests-exclusions.cirru`） | `app.wasm-alias/sum-pair` 与 `app.wasm-alias/do` 的附带测试；`calcit.core/&fn:map`、`calcit.core/&fn:mappend`、`calcit.core/&fn:bind`、`calcit.core/&fn:apply` 与 `calcit.core/map-entries#survives-sort-and-indexing`（native、JS、WASM 与 Wasmtime WASI 0.3 command） |
| `struct-with` 的静态字段更新 | supported-with-type-evidence | 复用名义 Struct 的字段索引和布局校验；接收者、各更新值按源码顺序各求值一次，再进行不可变更新 | `test-types-inference.main/slice-with-contract` 的自定义实现测试，以及既有名义写入回归 |
| `&struct:matches?` 的具名定义与实例目标 | supported-with-type-evidence | 区分定义 ID 与实例指针；已知来源按模块内名义身份匹配，泛型定义匹配不证明具体 payload 类型。参数需证明为 Struct 或 StructDef；运行时创建局部定义仍不支持 | `test-traits.struct-left/Point` 的 `:struct-origin-portable` 五项共享测试，含别名、参数、不同来源和 `struct-match` |
| 逃逸闭包、嵌套 `fn` / `defn` 与第一类函数值 | supported | 未逃逸的局部 `fn` 与 HOF 回调保持零分配内联特化；逃逸 `fn` / `defn` 经 lambda lifting 编译为 `__closure_body_<id>(env_ptr, params...)` 与堆上 `closure` 对象（携带 `heap_mask` 用于 `defref` 精确晋升与压实，至多捕获 64 个变量），并通过静态 `BrTable` trampoline `__closure_call_<arity>` 分派（支持 `?` 缺省 / `Option :none` 补全与 `&` 剩余参数打包）。支持在闭包体内使用 `recur` 与嵌套自递归 `defn`；内部 `&type-of` 返回 `:fn`、`to-string` 返回 `"(&fn)"`，`=` / `identical?` 按指针身份判等。无法特化或超过 64 个捕获变量时报错（`E_WASM_CLOSURE_SPECIALIZATION`、`E_WASM_CALL_SPECIALIZATION`） | `calcit.core/&list:apply#preserves-homogeneous-function-result-types`、`calcit.core/&list:sort-by#method-syntax-sort-by-with-hinted-key-fn`、`calcit.core/destruct-list#matches-bound-list-subject-in-recur`、`calcit.core/hint-fn#async-tail-return-contract`、`calcit.core/hint-fn#typed-callable-to-open-storage` |
| 局部 `fn` 与立即调用的 `fn`的 `&` rest / `?` optional 参数，`&` 函数作为高阶回调 | supported | 按 native 绑定：缺省的 `?` 参数为 nil，`&` 参数收到剩余实参组成的 List；`foldl xs 0 +` 这类静态回调同样打包。函数体中的 `recur` 按同样规则重新绑定参数（`recur (&- n 1) n n` 把后两个实参打包进 `&` 参数） | `calcit.core/hint-fn#plain-call-into-rest-local`、`calcit.core/hint-fn#optional-then-rest-local`、`calcit.core/hint-fn#iife-with-rest-param`、`calcit.core/hint-fn#iife-rest-param-recur`、`calcit.core/hint-fn#rest-callee-in-hof` |
| 通过第一类函数值调用 `&` rest 与原生签名函数 | supported-with-type-evidence | `calcit wasm` 与 `calcit wasi` 通过 Perceus 闭包包装表与 `call_indirect` 分派第一类函数值，支持定参第一类函数值与显式 rest 列表调用；将 `&` rest 函数作为省略 rest 的定参函数类型值调用仍在后续 Perceus 对齐项中追踪（见 `scripts/core-tests-exclusions.cirru`） | `calcit.core/hint-fn#plain-call-rest-fn-value`、`calcit.core/hint-fn#plain-call-many-args-fn-value` 与 `tests/wasi_command_component_cli.rs` |
| 固定参数特化闭包与 `loop` 中的 `recur`，回边改变名义实现身份 | supported-with-type-evidence | 以调用实参证据开始特化循环；回边带来新的 exact 实现身份时，参数旁的 selector 按实际身份分派（每个参数至多 8 个），`if` 分支汇合同理（`E_WASM_CALL_SPECIALIZATION`） | `calcit.core/foldl-compare#typed-number-exits`、`test-traits.main/closure-recur-switch#two-iterations`、`test-traits.main/loop-switch#two-iterations`、`test-traits.main/branch-open-public#true-impl` |
| `try` | unsupported（WASI/WASM 退役） | `E_WASM_UNSUPPORTED_TRY`：可恢复错误使用 `Result :ok` / `Result :err` 与 `match`、`try-parse-*`、`try-decode-map-as` 等声明接口，不可恢复缺陷使用 `raise` / `unreachable!` / trap；WASI server 目标不编译业务 `try` | `tests/wasi_command_component_cli.rs` 与 `calcit.core/&number:rem#rejects-zero-and-non-safe-integers` 排除项 |
| 日志 Unit 返回与零/单参数 stdout | supported | core 宿主导入 `io.log_line(channel: f64, ptr: f64) -> ()`：channel `1/2` 分别表示 stdout/stderr，ptr 指向 tagged heap string；宿主每次写一行（含换行，空字符串也要输出空行），失败应抛错，不返回成功状态。WASI 使用标准通道 | `calcit.core/dbg#registered-stdout-returns-unit`、`registered-log-callback-returns-unit` |
| stderr 与多参数单行日志 | supported | core 以 `channel=1/2` 区分 stdout/stderr，每次表层调用只发出一次 host call；WASI 使用标准通道。全部参数先按从左到右顺序求值，再格式化输出 | `calcit.core/dbg#registered-stderr-returns-unit`、`registered-log-arguments-evaluate-once-in-order` |
| 局部 `ref`、`deref` 与 `reset!` | supported-with-type-evidence | 可在函数间传递同一单元，闭包读取别名写入的新值。创建或写入时需要确定 payload 的存储类型 | `calcit.core/deref#closure-reads-shared-local-ref`、`calcit.core/reset!#returns-assigned-scalar` 和 arena 压实测试 |
| `add-watch!` / `remove-watch!` | 已在 `0.63.0` 物理移除 | 全端移除（`E_REMOVED_CORE_FUNCTION`），与无环 Perceus RC 不兼容，改用显式状态更新函数 | `docs/run/upgrade.md` |
| 运行时 quote 值、`macroexpand`、`format-to-lisp` 非静态表达式 | unsupported | 宏在编译前展开，不受影响 | `calcit.core/deftrait#requires-head-accepts-bare-and-quoted` 排除项 |
| `to-tag` 运行时转换 | unsupported | 需要运行时 tag interning（`E_WASM_TAG_CONVERSION`；旧 `turn-tag` 已在 `0.62.0` 移除） | `calcit.core/filter-map-kv#preserves-captured-generic-relations` 排除项 |
| `format-cirru-edn`、`try-parse-cirru-edn-as` | supported-with-type-evidence | 需要闭合静态类型与数据形状（`E_WASM_EDN_*`），见 [WASM 编译与验证](../../scripts/wasm-validation.md#cirru-edn-格式化边界) | `scripts/check-parse-boundary.mjs` |
| `decode-map-as`、`try-decode-map-as`、`encode-map-as`、`parse-cirru-edn-as` | supported-with-type-evidence | `decode-map-as` / `try-decode-map-as` / `encode-map-as` 复用闭合 `DataShapeGraph` 编解码受支持的标量种类（`Nil`、`Unit`、`Bool`、`Number` 与数值 refinement、`String`、`Tag`）、开放原样透传节点 `Dynamic`（含声明为 `Dynamic` 的 Struct 字段，编码时无需标量类型证据）、容器（`List`、`Tuple`、`Set`、`Map`）及名义 `Struct` / `Enum` / `Option` / `Result`；`parse-cirru-edn-as` 支持上述闭合标量、`List`、标量键 `Map` 及 `Struct` / `Enum`。编译期排除项与运行期失败严格区分：不支持的图节点（`Union`、`Ref`、`Symbol`、`Buffer`、`CirruQuote`，以及 `parse-cirru-edn-as` 中的 `Tuple` / `Set`）在 WASM 编译期以 `E_WASM_EDN_SHAPE` 拒绝模块，`decode-map-as` / `try-decode-map-as` 中缺少具体静态 `:tag` 证据的开放 `Tag` 节点，以及 `encode-map-as` 中缺少具体静态类型证据的开放 `Nil` / `Unit` / `Bool` / `Number` / `Numeric` / `Tag` 标量节点或开放 `Option` 节点在编译期以 `E_WASM_NIL_TYPE_EVIDENCE` 拒绝，共享节点展开超限在编译期以 `E_WASM_EDN_DEPTH` 拒绝；已通过编译的受支持形状在运行期遇到值或范围不匹配时，`try-decode-map-as` 返回 `Result :err`，`decode-map-as`、`encode-map-as` 与 `parse-cirru-edn-as` 在运行期 trap | `calcit.core/decode-map-as#decodes-struct-and-option`、`calcit.core/try-decode-map-as#result-contract`、`calcit.core/encode-map-as#round-trips-struct-and-option`、`calcit.core/encode-map-as#encodes-structs-inside-enum-payloads`、`calcit.core/try-parse-cirru-edn-as#parse-form-inside-typed-nth` |
| `json:parse`、`json-stringify`、`json-pretty` | supported-with-type-evidence | `json-stringify` 与 `json-pretty` 支持闭合静态类型（`Nil`、`Bool`、`Number` 与数值 refinement、`String`、`Tag`、`List`、`Tuple`、`Set`、`:tag` 或 `:string` 键的 `Map`、名义 `Struct` / `Enum`，以及 `encode-map-as` 生成的结构化 `Map`），开放 `Dynamic` 输入在编译期报告 `E_WASM_EDN_TYPE`，非 `:tag` / `:string` 的 Map 键报告 `E_WASM_EDN_MAP_KEY`，非有限浮点数在运行期 trap；`json:parse` 将 JSON 文本解析为封闭 `Result JsonValue String`，可与 `decode-map-as` / `try-decode-map-as` 组合完成闭合类型边界解码 | `calcit.core/encode-map-as#round-trips-json-codec` |
| `&list:first`、`&list:last`、`&map:get`、`&str:first`、`&str:nth`、`&struct:definition`、`&get-env`、`&parse-float` | supported | 直接返回 `Option`：缺失为 `Option :none`；`&get-env` 在 core 目标需要宿主 `io.get_env`，在 WASI `--world http` 下以 `E_WASI_HTTP_CAPABILITY` 拒绝 | core `:tests`，`calcit.core/&get-env#missing-variable-is-none` 在 core 重放中按宿主排除 |
| `&map:destruct`、`&set:destruct` | supported | 直接返回 `MapDestruct<K,V>` / `SetDestruct<T>`：`:some` 的独立字段保留成员与剩余集合类型，空集合为对应的 `:none` | 两个原语与公开解构函数的 core `:tests` |
| `=` / `&=` / `not=`、Map 键操作与 Set 构造／成员／并差交运算 | supported-with-type-evidence | 顶层相等操作数、Map 键与 Set 元素类型（以及作为 Map 键或 Set 元素的列表、Tuple、Map 和 Set 的递归成员）必须能排除不同标量种类的数值表示冲突（如 `Number`、`Bool`、`Nil`、`Unit`、`Tag` 之间的擦除碰撞）；列表与 Tuple 的相等比较也会递归检查静态已知的元素类型（定长列表／Tuple 字面量对应位置为不同具体种类时直接收敛为不相等，已知具体元素标量种类可能发生擦除碰撞时报告 `E_WASM_NIL_TYPE_EVIDENCE`）；静态已知属于不同具体标量种类时直接收敛为不相等／不命中，至少一侧为已知非标量堆类型时按运行时堆头校验安全分区（其中 Set 与 Map 仍检查成员／键类型不碰撞）。缺少安全区分证据时，`=` / `&=` / `not=` 报告 `E_WASM_NIL_TYPE_EVIDENCE`（若涉及不安全 Set 成员或 Map 键类型则报告 `E_WASM_SET_ELEMENT_KIND`），Map 与 Set 操作报告 `E_WASM_SET_ELEMENT_KIND` | `calcit.core/=#distinguishes-disjoint-scalar-kinds`、`calcit.core/exclude#distinguishes-disjoint-scalar-kinds` 与 WASM / WASI CLI 拒绝用例 |
| 默认比较器的 `sort` | supported（静态证明的同种标量/字符串列表或 Tuple） | Tag 及开放/异构元素类型仍需显式两参数比较器 | `calcit.core/sort#orders-list-with-default-comparator`、`calcit.core/sort#sorts-nan-after-numbers` |
| `&read-dir` | unsupported | 旧目录原语仅用于 native 和配置了目录注入的 Node 宿主。在 WASI 使用 `FsPath .read-dir` / `.walk-dir` 及其支持的文件系统边界 | `calcit.core/&read-dir#lists-sorted-paths-with-optional-recursion` 排除项 |
| 宿主能力（文件、时钟、随机数、进程参数、环境变量） | unsupported（core 目标 / WASI `--world http` / `--world realtime`） | core 目标报 `E_WASM_CAPABILITY`；`calcit wasi` 默认 `command` world 按所选边界支持，`--world http` 以 `E_WASI_HTTP_CAPABILITY` 拒绝仅限 `command` 的能力（仅保留 `println` / `eprintln` / `echo` 日志、时钟与安全随机数），而 `--world realtime` 以 `E_WASI_REALTIME_CAPABILITY` 拒绝所有宿主 IO / 时钟 / 随机数能力 | `calcit.core/wait-ms#positive-succeeds` 排除项 |
| JS FFI 定义、`unsafe-coerce` | unsupported | `E_WASM_UNSUPPORTED_JS_FFI` | `calcit.core/starts-with?#supports-tag-and-string-prefixes` 排除项 |
| `defwasm-import` / `defwasm-export` | supported-with-type-evidence | 显式 host ABI 边界（参数、rest 与返回值不得出现 `Dynamic`，否则在预处理期报告 `E_WASM_BOUNDARY_DYNAMIC`）；`calcit wasi --world http` 仅放行固定同步接口 `calcit:db/sql@0.1.0` 与 `calcit:db/kv@0.1.0`（签名与限制见 [WASI HTTP proxy](../run/cli-options.md#wasi-http-proxy---world-http)）；`--world realtime` 须准确导出 `calcit:realtime@0.1.0`（`world realtime`）契约规定的 5 个顶层同步函数且不传 `--emit-core` 时禁止 `defwasm-import`（见 [WASI Realtime](wasi-realtime.md)）；`--world command` 则以 `E_WASM_CAPABILITY` 拒绝自定义导入 | `scripts/wasm-validation.md`、`src/bin/cr_tests/type_fail.rs`、`tests/wasi_http_db_cli.rs` |
| `(Dyn Trait)`（`dyn:box` 与 trait 方法分派） | supported-with-type-evidence | 为对象安全 trait 生成闭环 vtable 与静态 `BrTable` 分派桩（`__dyn_dispatch_*`），不生成 `call_indirect`；装箱值需静态证明实现了目标及父 trait，按 `(trait_word, payload)` 支持 `=` 与 `&hash`（非堆标量保留 `scalar_kind` 避免擦除冲突），并在 `defref` 晋升与半空间压缩中按 `DYN_TRAIT_HEAP_FLAG` 精确追踪堆载荷；WASI 沿可达 vtable 校验宿主能力 | `calcit/test-traits.cirru` 的 `:impl-origin-portable` / `DynTrait` 测试与 `src/bin/cr_tests/type_fail/unions_and_dyn_traits.rs` |
| `Any`（`any:box`、`any:downcast`） | supported-with-type-evidence | 仅接受封闭单态类型（拒绝 `Dynamic`、未绑定 `TypeVar`、`DynFn`、匿名 `Enum`、`Never` 及含多个未装箱标量成员的 `defunion` 报 `E_WASM_NIL_TYPE_EVIDENCE`）；整程序 `AnyTypeTable` 按规范 `type_key` 分配紧凑 `TypeId`（`[type_id:u32 @ 0][flags:u32 @ 4][payload:f64 @ 8]`，标量 `flags=0` 不进入 `is_heap_ptr` / GC 扫描），`any:downcast` 返回 `Option T` | `calcit.core/Any`、`docs/type-guidance.md` 与 `tests/any_box_cli.rs` |
| `JsonValue`（`json:parse` / `&try-parse-json-value`、`.to-json` / `.to-json-pretty`） | supported | 直接将 RFC 8259 JSON 文本解析为封闭递归名义 Enum `JsonValue`（对象键为 `String`），不触发动态 JSON boxed scalar ABI；支持 `match` 模式匹配与 `.to-json` / `.to-json-pretty` 格式化 | `calcit.core/JsonValue`、`calcit.core/json:parse` 与 `docs/type-guidance.md` |
| `EdnValue`（`edn:parse` / `&try-parse-edn-value`、`.to-edn`） | supported | 将 Cirru EDN 文本解析为封闭递归名义 Enum `EdnValue`（`:tag` 与 `:symbol` 名称保存为 `String`，支持 `Set EdnValue` 与 `Map EdnValue EdnValue`），并支持 `.to-edn` 格式化 | `calcit.core/EdnValue`、`calcit.core/edn:parse` 与 `docs/type-guidance.md` |
| `&buffer`、`buffer?`、`buffer:to-utf8`（`.to-utf8`）与 `Buffer` `Debug`/`Eq`/`Hash` | supported | 支持以字节数值（按半值远离零取整并饱和到 `0..=255`）及两位十六进制字符串（静态或运行时值）构造 `Buffer`，支持 `buffer?` 类型收窄、`.to-utf8` 严格 UTF-8 解码与 `(&buffer ...)` 调试输出；非法的十六进制字符串或非数值/字符串参数在运行时 trap；原生/native 边界空参 `(&buffer)` 在运行时 trap（Component HTTP 边界保留 0 字节回退） | `calcit.core/&core-buffer-impls`、`calcit.core/buffer:to-utf8`、`calcit.core/buffer?`、`calcit.core/HttpBody` |
| `&number:format`（`.format`） | supported | 复用内嵌纯 WASM 定点格式化器按 IEEE-754 精确值实现半值远离零（half away from zero）舍入并输出 `0..=100` 位小数（未调用时由链接器裁剪）；小数位数超出 `0..=100` 或非整数时在运行时 trap | `calcit.core/&number:format#formats-decimal-places`、`calcit.core/&number:format#rounds-ties-away-from-zero` |

名义 Enum 的第 0 项是变体标签。例如，`&enum:nth (Some 1) 0` 返回 `:some`。两个名义值传给声明了 `(:open :reflect)` 的函数后，仍可用 `&=` 比较它们的标签。匿名 Enum 的头也可以是布尔值；循环若从名义值换为匿名值，返回值的头按实际类型判断。

对已知构造的枚举，`&enum:params` 可取回具体字段。例如，`&enum:params $ :: :args 0 2` 得到 `[] 0 2`。名义 Enum 将 Number 存入声明为 Dynamic 的字段后，经 `(:open :reflect)` 函数投影，取出的 Number 仍可直接参加算术运算。投影支持空字段、同型字段，以及编译器能逐项确定表示的部分混合字段。若构造来源或字段表示无法确定，编译器会报告 `E_WASM_NIL_TYPE_EVIDENCE`。

匹配已知的名义变体时，编译器可把构造时确定的字段类型带入对应分支。例如，同一个补丁函数可从 replace 分支返回 Map，也可用 assoc 分支携带的 Tag 更新 Map。如果函数体直接匹配实参，且已知变体所在的分支直接返回，其他分支的递归调用不会抹去这个返回值的类型。一般的开放 Map 仍要求编译器能区分键和值的类型，尤其是可能共享底层数值的 nil、false 和 0。相关的跨后端用例见 [枚举定义测试](../../tests/fixtures/wasm-enum-definition.cirru)。

完整的逐测试清单是 `scripts/core-tests-exclusions.cirru` 的 `:wasm` 与 `:wasi` 部分，原因以 `unsupported`、`parity`、`host`、`replay` 开头；`node scripts/run-core-tests.mjs --backend wasm --report-unexpected-pass` 列出已经可以移出清单的测试。

## 没有 WASM lowering 的 Proc

调用下列内建 Proc 时 WASM 报告 `unsupported proc in WASM: <name>`。`node scripts/run-core-tests.mjs` 校验排除清单中出现的每个此类 Proc 都列在这里。

```text wasm-unsupported-procs
&cirru-nth
&cirru-quote:to-list
&cirru-type
&data-to-code
&display-stack
&extract-code-into-edn
&get-calcit-backend
&get-calcit-running-mode
&get-def-doc
&get-def-schema
&get-os
&read-dir
&read-file
&reset-gensym-index!
&struct-def:new
&struct:try-to-map
&try-parse-cirru
&try-parse-cirru-edn
&try-parse-cirru-list
deftype-slot
format-cirru
format-cirru-one-liner
format-to-cirru
generate-id!
is-spreading-mark?
parse-cirru
parse-cirru-edn
parse-cirru-list
add-watch!
remove-watch!
to-lispy-string
turn-symbol
write-file
```

## 诊断

`E_WASM_*` 诊断以编号开头，随后写出涉及的定义或构造。新增编号时同步更新下表；`cargo test` 校验源码中的每个编号都列在这里。

| 编号 | 含义 | 处理方式 |
| --- | --- | --- |
| `E_WASM_TARGET` | 未知的 `--target`，只接受 `core` 或 `wasi` | 修正命令参数 |
| `E_WASM_BOUNDARY` | 未知的 `--boundary`，只接受 `native` 或 `component` | 修正命令参数 |
| `E_WASM_OUTPUT_PATH` | `--output` 传入了目录或非法输出路径而非具体 `.wasm` 文件路径 | 改为具体文件路径（如 `build/component.wasm`），或使用 `--emit-path` 指定输出目录 |
| `E_WASM_CAPABILITY` | 目标不提供所需宿主能力，或 `wasi` 目标出现未登记的自定义 import | 改用目标提供的能力，或换用 native / JS |
| `E_WASM_BOUNDARY_DYNAMIC` | `defwasm-export` 或 `defwasm-import` 在参数、rest 或返回类型中声明了 `Dynamic` | 改为具体的 WASM ABI 可表达类型（例如 `Number`、`String`、`Bool`、`Option`、`Result` 或名义 `Struct`/`Enum`） |
| `E_WASM_NIL_TYPE_EVIDENCE` | 开放类型或可空拼接上无法区分 nil、false、Unit、Tag 与 Number 的标量表示（含 `nil?`、`=` / `&=` / `not=`、`encode-map-as` 以及对含多个未装箱标量成员的 `defunion` 执行 `any:box`）；数值排序操作数缺少 Number 证据 | 缺失值与判等边界使用具体闭合类型或 `Option`（可空返回值优先用 `nil->option`）；`defunion` 先用 `match` 收窄到具体标量成员再 `any:box`；数值比较先解构／检查输入并证明为 Number，Option 本身不证明 Number |
| `E_WASM_REF_TYPE_EVIDENCE` | 局部读写缺少 Ref 接收者证据，或无法区分 payload 的标量与堆存储 | 在创建或写入处提供具体的 payload 类型，或先收窄开放值 |
| `E_WASM_TRAIT_TYPE_EVIDENCE` | trait 调用的接收者没有具体类型 | 给接收者写出具体类型 |
| `E_WASM_TRAIT_RESOLUTION` | 已知接收者类型下找不到 trait 实现 | 检查顶层 `defimpl` 与 `(:impls ...)` 是否覆盖该类型 |
| `E_WASM_TRAIT_CALL` | `&trait-call` 参数不是 trait、方法 tag 与接收者 | 修正调用形式 |
| `E_WASM_CALL_SPECIALIZATION` | 调用点特化需要固定、已知的 arity，或特化展开中再次调用自身（尾部 `recur` 不在此列，见上方的特化循环；但回边缺少类型证据、或一个循环参数带来超过 8 个实现身份时也报此错误）；也包括把运行时 List 以 `& xs` 展开传给 proc：仅当它是传给 `&list:concat` 的最后一个参数时支持，其他 proc 或非末尾位置都会报此错误（`([] ...)` 字面量会按普通参数展开） | 避免可变参数调用；非尾部的递归高阶调用改写为尾部 `recur`；逐个写出参数，或使用 `([] ...)` 字面量 |
| `E_WASM_CLOSURE_SPECIALIZATION` | 逃逸闭包捕获变量超过 64 个上限，或 `defref` 静态初始值为非顶层闭包的动态函数值 | 减少闭包捕获变量数（≤ 64），或用顶层 `defn` 初始化 `defref` 并通过 `reset!` 更新动态闭包 |
| `E_WASM_TAG_CONVERSION` | `to-tag` 需要运行时 tag interning（旧 `turn-tag` 已在 `0.62.0` 移除） | 使用字面量 tag |
| `E_WASM_SET_ELEMENT_KIND` | Set 元素或 Map 键操作缺少静态类型证据来排除不同标量种类的数值表示冲突 | 在构造、查询或集合运算前收窄元素与键类型，或使用 native / JS |
| `E_WASM_STRUCT_IDENTITY` | Struct 定义未在编译产物中登记，或来源判断缺少区分定义 ID 与实例指针的类型证据 | 通过具名 `defstruct` 构造；目标参数声明为 Struct 或 StructDef |
| `E_WASM_UNSUPPORTED_FFI_RESOURCE` | 定义、结构体或联合类型引用了原生 `FfiResource`（`resource-v1` 动态库句柄），WASM / WASI 无法将其 lowering 为宿主资源 | 留在 native 目标，或在跨端边界改用可序列化值类型 |
| `E_WASM_UNSUPPORTED_JS_FFI` | 定义只有 JavaScript 实现，或 `unsafe-coerce` 无法保持值身份 | 提供可 lowering 的实现 |
| `E_WASM_UNSUPPORTED_TRY` | 使用了 `try` 语法；WASM 与 WASI server 目标已退役 `try` 异常恢复流（普通用户命名空间自 `0.65.0` 起已在预处理阶段直接报 `E_REMOVED_TRY`，此错误覆盖核心/测试豁免路径触达 WASM/WASI 后端的场景） | 可恢复错误改用 `Result<T, E>`（`Result :ok` / `Result :err` 与 `match`）；不可恢复不变式失败使用 `raise` trap，并将必须验证 trap 的旧测试留在 native / JS |
| `E_WASM_COMPARE_UNSUPPORTED` | `&compare` 在 WASM 上遇到了静态已知的非标量/容器/记录或引用操作数（`List`、`Map`、`Set`、`Struct`、`Enum`、函数、`DynTrait`、`Ref`、`CirruQuote` 等） | 改为比较可比较的标量、`Tag`、`String` 字段，或显式实现并调用名义 `.compare` 方法；动态异构值保留在 native / JS |
| `E_WASM_UNSUPPORTED` | 当前 WASM 后端明确拒绝的未实现语法、方法、注册 proc、运行时 `quote` 或不可静态化展开调用 | 改用静态受支持的替代写法，或将该路径保留在 native / JS |
| `E_WASM_EDN_TYPE` | `format-cirru-edn`、`json-stringify` 或 `json-pretty` 的输入类型不闭合 | 写出闭合类型 |
| `E_WASM_EDN_SHAPE` | 解析缺少预处理生成的数据形状 | 使用 `try-parse-cirru-edn-as` 并给出目标类型 |
| `E_WASM_EDN_FORMAT_MODE` | 容器格式化只支持省略或字面量 `true` 的 inline 参数 | 去掉运行时布局参数 |
| `E_WASM_EDN_MAP_KEY` | Map key 类型无法保持 native 的排序，或 JSON 对象键不是 `:tag` / `:string` | 使用受支持的标量 key |
| `E_WASM_EDN_STRUCT_SHAPE` / `E_WASM_EDN_ENUM_SHAPE` | Struct / Enum 的类型参数个数不符 | 修正类型标注 |
| `E_WASM_EDN_DEPTH` | 数据形状嵌套过深 | 拆分数据结构 |
| `E_WASM_EDN_SYNTAX`、`E_WASM_EDN_TAG`、`E_WASM_EDN_ENUM`、`E_WASM_EDN_RANGE` | 运行时解析失败：语法错误、未知 tag、Enum 不匹配、数值越界；返回 `Result :err` | 按 Result 分支处理 |
| `E_WASM_EDN_INPUT_LIMIT`、`E_WASM_EDN_TOKEN_LIMIT`、`E_WASM_EDN_MAP_LIMIT` | 运行时输入超过 64 KiB、List 4096 项或 Map 2048 项；返回 `Result :err` | 拆分输入 |
| `E_WASM_ANY_TYPE_ID` | `any:box` / `any:downcast` 未在整程序 WASM `AnyTypeTable` 中登记规范 `TypeId` 句柄，或参数结构缺少编译期 `CompiledAnyTypeId` | 确保通过正常预处理路径生成 `any:box` / `any:downcast`，并使用可单态化的闭合目标类型 |
| `E_WASM_OUTPUT_PATH` | `--output` 传入了目录路径或以 `/` 结尾的路径而非输出文件路径 | 为 `--output` 提供具体 `.wasm` 文件路径，或改用 `--emit-path` 指定输出目录 |
| `E_WASI_WORLD` | 未知的 `--world`，或 `--world http` / `--world realtime` 与 `--boundary native` 组合 | `--world` 仅支持 `command`、`http` 或 `realtime`，且 `http` / `realtime` 必须使用 `--boundary component` |
| `E_WASI_HTTP_ENTRY` | HTTP 入口不是单参数函数，或缺少精确 `Fn HttpRequest (-> (Result HttpResponse String))` schema | 为 `:init-fn` 声明匹配的入参与返回值类型 |
| `E_WASI_HTTP_EXPORT` | 在 `--world http` 下额外声明通用 `defwasm-export` | HTTP proxy world 只导出 `wasi:http/incoming-handler@0.2.12`，移除多余 `defwasm-export` |
| `E_WASI_HTTP_DB_IMPORT` | `--world http` 下的 `calcit:db/sql@0.1.0` 或 `calcit:db/kv@0.1.0` 导入符号未知、使用异步调用模式、签名与固定 WIT 契约不匹配，或 `DbError`/`DbParam`/`DbExecResult`/`DbQueryResult` 结构不一致 | 对照固定 `calcit:db@0.1.0` 契约修正同步 `defwasm-import` 签名并共用按字母顺序定义的名义类型 |
| `E_WASI_HTTP_CAPABILITY` | 在 `--world http` 可达闭包中调用仅限 `command` 的能力（如 CLI 参数、环境变量、filesystem、stdin、`quit!` 或阻塞等待 `wait-ms`） | 保留在 `command` world 或改用纯 HTTP 请求/响应、日志、时钟与安全随机数逻辑 |
| `E_WASI_REALTIME_SIGNATURE` | `--world realtime` 导出函数异步、`defwasm-export` 签名或名义类型 `OutboundFrame`/`StepResult`/`EngineError` 字段/变体顺序与 `calcit:realtime@0.1.0` WIT 契约不一致 | 使用 `wss.realtime` 契约名义类型并对照 [WASI Realtime](wasi-realtime.md) 修正 5 个同步导出函数签名 |
| `E_WASI_REALTIME_EXPORT` | 在 `--world realtime` 入口包内缺少必需导出，或声明了 `calcit:realtime@0.1.0`（`world realtime`）契约 5 个顶层导出以外的函数 | 在入口所属包命名空间补齐 5 个导出并移除多余包内 `defwasm-export` |
| `E_WASI_REALTIME_IMPORT` | 在 `--world realtime` 入口包内（未传 `--emit-core`）声明了 `defwasm-import` | 移除自定义 `defwasm-import`，或仅在需要自行组合第三方 WIT 时显式传 `--emit-core` |
| `E_WASI_REALTIME_CAPABILITY` | 在 `--world realtime` 可达闭包中调用宿主 IO（`println`/`eprintln`/`echo`、`FsPath`、`read-stdin-text`、`get-args`、`&get-env`、`wait-ms`、`secure-random-bytes`、`quit!` 等） | 将 IO 与持久化交由 `wss.wasi` 原生宿主完成，状态组件只保留纯计算与 `defref` |
| `E_WASI_REALTIME_PACKAGE` | `--world realtime` 封装 Canonical ABI Component 时模块输出无法满足 `calcit:realtime@0.1.0` world 契约 | 核对导出名与参数/返回类型是否完整匹配组件 WIT 接口 |

## 维护

新增 WASM 能力的 PR 同步更新本页：表层构造表、`wasm-unsupported-procs` 列表和诊断表，并移除 `scripts/core-tests-exclusions.cirru` 中对应的排除项。

诊断覆盖检查只读取“诊断”章节表格的“编号”列；正文、其他表格或说明列中引用的编号不算已登记。同一格可以列出多个分别用反引号包裹的编号。

## 源码布局

WASM 后端与 FFI ABI 的实现集中在 `src/wasm/`，对外公开路径保持不变：

| 文件 | 公开路径 | 需要 `wasm` feature |
| --- | --- | --- |
| `crates/calcit-wasm/src/perceus_codegen.rs`、`perceus_component.rs`、`perceus_codecs.rs`、`perceus_validation.rs` | `calcit::wasm::emit_perceus_wasm_module` 等 | 是 |
| `crates/calcit-wasm/src/wasm_cli.rs` | `calcit::wasm_cli` | 是 |
| `crates/calcit-core/src/wasm/ffi_abi.rs`、`ffi_async.rs` | `calcit::ffi_abi`、`calcit::ffi_async` | 否（仅非 wasm32 目标才编译；不需要 wasm feature） |
| `crates/calcit-core/src/wasm/ffi_interface_ir.rs` | `calcit::ffi_interface_ir` | 否 |

根 crate 的 `calcit::wasm` 与独立 crate `calcit-wasm` 一起提供上述入口：FFI 模块留在 `calcit-core` 中以保证不开启 `wasm` feature 时依然可用；WASM/WASI codegen 与 `wasm_cli` 隔离在独立的 Cargo workspace 成员 `crates/calcit-wasm` 中，由编译器直接强制边界，不逆向依赖 `calcit`、JS backend 或 CLI 分析模块。

本仓库内 `crates/calcit-wasm/` 之外的调用方（`src/bin/`、`tests/` 等）继续通过 `calcit::wasm` 使用这些条目，例如 `calcit::wasm::WasmCliOptions`、`calcit::wasm::run`、`calcit::wasm::ffi_abi::…`。上表中的公开路径继续在根 crate `calcit` 上保留，外部使用者无需改动导入。

### Core crate 边界

`crates/calcit-wasm` 在 `Cargo.toml` 中只依赖 `calcit-core` 与解析/编码库，不依赖根 crate `calcit`。这样 Cargo workspace 本身强制执行单向依赖（`calcit-wasm -> calcit-core`），任何违反边界的逆向引用都会在编译期直接失败。

## 内存模型与 Arena 回收

WASM/WASI 运行时采用分层线性内存布局，将长期状态与单次请求临时分配隔离回收：

- **三段式线性内存区域**：静态常量池位于 `[HEAP_BASE, static_end)`；若程序包含 `defref`，其后预留两个初始各 256 KiB 的持久区半空间（Semi-Space A/B），在安全的 turn 边界按需倍增扩容，否则直接衔接请求区；其后的 `[arena_base, ...)` 为请求级 Scratch Arena，由 `__heap_ptr` 线性 bump 分配，并通过 runtime 更新的 global `__arena_base` 与（含 `defref` 时导出的）`__persistent_ptr` 向宿主暴露水位线状态。
- **Copy-on-Commit 与半空间压缩**：
  - `defref` 的静态初始值（`String`、`Tag`、`Number`、`Bool`、`Nil` 与空容器 `[]`/`{}`/`#{}`）留在静态池；编译期已知为 `Ref <Scalar>` 或写入值为静态标量时，`reset!` / `swap!` 绕过 `__rt_commit_defref`，半空间压缩也会跳过静态标量 `Ref`。
  - 非标量写入进入 `__rt_commit_defref`，在 Scratch Arena 之上的临时开放寻址 forwarding table 对共享子图做 DAG 去重晋升而不修改 Scratch 对象的 `HEAP_MAGIC` 头，采用 O(1) 调用栈的迭代 Cheney BFS（`scan_ptr` 追赶目标 `alloc_ptr`）深拷贝晋升可达子图（`String`、`Buffer`、`List`、`Map`、`Set`、`Struct`、`Enum` 及 HAMT 节点）并复用已在目标半空间的节点。
  - 当本次 commit 确实增加了活跃半空间分配（`pers.ptr > ptr_before`）且超出相对上次压缩剩余半空间的一半（`next_compact_ptr = new_ptr + ((new_end - new_ptr) >> 1)`）或发生 turn 内临时溢出时标记压缩；压缩通过 `stage_ptr`/`stage_limit` 预演、原子提交 `atom` 全局量与元数据、并通过基于 Scratch 顶部显式动态扩容 worklist 栈的两遍遍历重定位仍保活的 Scratch 返回值链（`scratch_roots_head`）与当前返回值可达的旧半空间子指针，确保之前导出尚未被 `__arena_reset()` 释放的 Scratch 返回图（及其引用的旧半空间子对象）在多次跨 turn 压缩后依然有效；当外层 turn 结束且无未释放的保活 Scratch / Component 根时，若常规晋升在备用半空间仍溢出或存活字节超过半空间一半（`live_bytes > semi / 2`），运行时通过非重叠高址 staging + `memory.grow` 将半空间容量扩容为 `new_s = max(semi_space_bytes * 2, aligned_needed * 2)`（存活对象紧致迁入半空间 A 起始的已占用前缀 `[static_end, static_end + live_bytes)`，半空间 A 容量至 `static_end + new_s`，半空间 B 为 `[static_end + new_s, static_end + 2 * new_s)`，Scratch Arena 从 `__arena_base = static_end + 2 * new_s` 开始）；反之若 turn 内临时溢出在压缩后能装入备用半空间且不超过其一半，运行时仅切换半空间而不触发扩容（若扩容时仍有保活根则安全延迟执行：Core 构建延迟到 `__arena_reset()`，Component 构建延迟到最后一次 `cabi_post_*` 或缓冲释放使 `comp.total_live == 0` 后的 turn-exit）；压缩途中若因线性内存上限溢出 trap，旧半空间根保持完整可读，且仅当允许安全回退（`can_rewind_stale`）且 `pers.scratch_end` 之上的临时工作区仍位于 Scratch 顶部（无宿主通过 `__str_new` 追加新分配）时才回收该失败工作区，否则仅清零 forwarding/worklist 状态并继续保留宿主新写入的参数或已发布根仍引用的 Scratch 对象，重试时仍会正确报告或完成压缩。
- **O(1) Turn 级水印复位、堆返回值保活与异常恢复**：
  - Core `defwasm-export` 在退出时：若返回值为静态标量（或位于持久区/静态池/进入前 Scratch 的既有值），立即将 `__heap_ptr` 复位为进入时的水印并弹出该水印之上的保留根链表节点；若返回值是本 turn 在 Scratch Arena 新分配的堆对象，则在持久堆模式下压入 `scratch_roots_head` 保持活跃直至宿主显式调用 `__arena_reset()`（直接返回 `defref` 中的裸持久指针应先读取或随 `__arena_reset()` 生命周期管理，跨压缩继续读取则请通过新分配的 Scratch 容器返回或重新读取 `@*ref`）。`__arena_reset()` 会清零 `active_turns` / `host_call_depth` / `scratch_roots_head`、回收遗留转发工作区（同样仅在其位于栈顶时）、执行待定半空间压缩并将 `__heap_ptr` 重置回 `__arena_base`。
  - Core trap 恢复遵循明确的宿主契约：由于 WebAssembly trap 会直接展开回宿主而不执行 WASM epilogue，仅纯 WASM 与内置 `io::*` 叶子导入（不包裹 `host_call_depth`）在捕获 trap 后无需 `__arena_reset()` 即可由下一次顶层导出通过 `__rt_turn_enter`（`host_call_depth == 0`）全量恢复；对可重入的 `defwasm-import` 仍保留 `host_call_depth` 以支持回调嵌套，因此**宿主一旦捕获来自 `defwasm-import` 的 trap，必须在继续复用实例时显式调用 `__arena_reset()`** 以恢复最外层 turn 记账并执行待定压缩（包括半空间溢出 `needs_compact == 2` 时暂停单调用 Scratch 回退以避免覆写溢出到 Scratch 的 `*ref` 目标，直到 `__arena_reset()` 将其压缩迁出并复位）。
  - Component 模型根据 `turn_mark`、`live_above_mark` 与 `total_live` 进行精确回收：无 `post-return` 的同步导出、stackless/stream 异步回调在进入 `WAIT` 状态前（此时调用 turn-exit 释放 `active_turns` 并在 `callback` 重新进入）与完成态以及 `cabi_post_*` 在最外层退出（`active_turns == 0` 且执行完待定压缩）后按如下条件判定：
    - 若 `total_live == 0`，清空空闲链表（`free_head = 0`）并将 `__heap_ptr` 重置回 `__arena_base`；
    - 否则若存在 `turn_mark` 且 `live_above_mark == 0`，摘除所有起始地址 `>= turn_mark` 的空闲块并将 `__heap_ptr` 回退到 `turn_mark`；
    - 否则（`live_above_mark > 0`），两种回收都延迟执行，直到后续 turn 退出、`post-return` 或资源释放使上述条件满足。
  - 此外，当外层 Component 导出处于活跃期（`active_turns > 0`）且未挂起新的 `live_above_mark` 缓冲时，同步无 `post-return` 导出会在返回时将 `__heap_ptr` 与空闲链表回退至本调用的 `call_mark`；stackless 宽参数异步导出使用 `cabi_realloc` 分配间接参数记录并在子任务进入 `STARTED`、立即返回或终态时以 `cabi_free` 释放；被取消的 stackless async 任务在 `RETURNED` 状态会先执行结果析构（`drop`）再回收缓冲，仅取消未返回时只释放结果区。
- **已证明封闭标量与紧凑名义布局**：
  - 对静态类型已证明为封闭的 `Bool`、`Tag`、`Unit`、整型细化类型（`Int8`..`Int32`、`UInt8`..`UInt32` 用 `i32`；`Int64`、`UInt64` 用 `i64`）以及已知非空堆指针，WASM 代码生成器在内部局部槽位与直调函数签名中采用原生 `i32`/`i64` 表示，并在 `if` / `not` / `=` / `identical?` / `let` / 已知容器方法调用与 `to-string` 等路径上省去运行时 `HEAP_MAGIC` 探测；当带原生签名的函数作为第一类函数值经由静态 `BrTable` trampoline `__closure_call_<arity>` 分派时，trampoline 分支在 `(env_ptr, f64 x N) -> f64` 边界与目标内部原生 `i32`/`i64` 签名之间完成封箱与拆箱转换（`defwasm-export` 与内部 `&type-of` 对堆值的活跃区间与 `HEAP_MAGIC` 校验保持不变）。
  - 名义 `Struct` 采用 8 字节紧凑头 `[count:u32 @ 0][layout_id:u32 @ 4]`，各字段按自然对齐降序排列并对齐填充至 8 字节倍数（`Unit` 占 0 字节，`Bool`/`Int8`/`UInt8` 占 1 字节，`Int16`/`UInt16` 占 2 字节，`Tag`/`Int32`/`UInt32`、已证明堆指针字段（含 `DynTrait`、`Fn`、`DynFn`、`BufList`）以及可空指针 niche 字段 `OptionHeapPtrI32` 占 4 字节，一般 `Number`/开放字段与 `Int64`/`UInt64` 占 8 字节；空结构体最小负载为 8 字节，整体仍维持 `[-8, 0)` 分配头与 8 字节对齐）。对内层 `T` 为静态已证明非空堆指针的 `Option<T>`（不含嵌套 `Option<Option<_>>`、标量、联合类型或 `Dynamic`），字段以 `OptionHeapPtrI32` 存放（`0` 表示 `:none`，非零地址表示 `:some`）：字面构造写入与 `match`/`.some?`/`.none?`/`.unwrap`/`.unwrap-or` 直接读取零堆分配，而逃逸读取与通用运行期加载会按规范语义物化独立 `Option` 枚举值以保持 `(identical? None None) = false`。只读静态描述符表记录每个 `layout_id` 的负载字节数、字段数与 `[offset:24 位、kind:7 位、开放枚举字段标志:1 位]` 元数据，供运行时晋升、重定位、哈希与结构相等精确读写并追踪 `BoxedF64` 与非零 `HeapPtrI32`/`OptionHeapPtrI32` 字段。
  - `Enum` 采用 `[count:u16 @ 0][layout_id:u16 @ 2][tag_id:u32 @ 4]` 紧凑头。`layout_id == 0` 用于匿名 `::`、退化或泛化枚举（如 `Option`/`Result`）、空载荷以及 Component ABI lift 枚举，payload 从 `+8` 偏移连续以 8 字节 `f64` 槽存放（`0` 载荷变体负载为 8 字节）；非空开放/动态与匿名 `::` 变体载荷会将静态已证明的标量封箱为堆分配标量/标签句柄（`Boxed`），使未装箱 `Number` 不会与堆地址混淆；对静态已知非空载荷的封闭名义 `defenum` 变体分配只读 `EnumLayouts` 描述符（`layout_id >= 1`），复用 `StructFieldKind` 按自然对齐紧凑排布，并保证 `layout_id >= 1` 与 `layout_id == 0` 在值相等（`=` / `identical?`）、哈希（`hash`）、`defref` 晋升压缩、EDN/JSON 编解码及 Component ABI 编解码上保持规范一致。
  - 容器采用两级描述符分类头 `ContainerSlotKind`（低 2 位：`DynamicBoxed = 0`、`PureScalar = 1`、`ExactHeapPtr = 2`、`EmptyUntyped = 3`；第 2 位为 `ELEM_STRICT_BOXED_FLAG = 4`；第 3..5 位为 `ScalarKindTag`，每槽共 6 位，其中 `Map` 在 12 位中分别编码低 6 位 key 与高 6 位 value 描述符），彻底退出对已类型化容器槽位的保守 `HEAP_MAGIC` 扫描：`List` 与 `Set` 采用 `[count:u32 @ 0][elem_desc:u32 @ 4]`，`BufList` 采用 `[cap:u32 @ 0][elem_desc:u32 @ 4][count:u32 @ 8][reserved:u32 @ 12]`，`Map` 采用 `[count:u32 @ 0][kv_desc:u32 @ 4][root_ptr:i32 @ 8][reserved:i32 @ 12]`。`STRICT_BOXED` 开放容器在写入时将跨层级已证明纯标量自动封箱为堆值、在查询/等值/哈希时跨 `PureScalar`/`NilOrTag`/`STRICT_BOXED` 统一语义，而相互递归调用对开放 `Dynamic` 参数统一归约到规范的 `BoxedDynamic` 特化签名；`defref` 晋升、半空间 Cheney BFS 扫描与 Scratch 重定位按头部分类跳过 `PureScalar`/`EmptyUntyped` 槽位、直接追踪 `ExactHeapPtr` 堆指针，仅对开放容器槽位保留 `DynamicBoxed` 值探测（`AnyBox` 通过 `flags`、`DynTrait` 通过 `DYN_TRAIT_HEAP_FLAG` 同样精确区分标量与堆载荷）。

### 开放 Map 的值

在 WASM 和 WASI 上，含 `nil` 键和 Tag 键的 Map 可以保留 `nil`、`false`、数字等异构值。对这样的 Map 使用 `get`、`&map:assoc`、`&map:dissoc` 或 `&map:includes?` 时，`false` 与 `0` 仍是不同的值。合并一个带类型标签的 Map 和一个值为已知数字字面量的 Map 时，两种顺序都保留值的类型，重复键取右侧值。若编译器无法证明传入值如何存储，合并会报告 `E_WASM_NIL_TYPE_EVIDENCE`。

## 限制

- host facade 检查不覆盖 `super::super::`、`use crate as c;` 与 `::crate::` 形式的别名路径。
- 边界检查忽略注释（含块注释）与字符串、字符字面量，并展开多行与嵌套的 `use` 分组，要求这五个模块名前面是 `calcit::wasm::`、`crate::wasm::`，或已用 `use calcit::wasm;` / `use calcit::wasm::{self, …}` 引入的 `wasm::`；它不解析 `as` 别名、`super::` 和宏生成的路径。
- 其他 `E_WASM_UNSUPPORTED` 诊断在逐步补充源位置与缺失证据说明；`E_WASM_TARGET` 下的部分子消息尚未细分独立错误码。
- `wasm-unsupported-procs` 列表只校验排除清单出现过的 Proc，没有 core 测试覆盖的 Proc 靠人工维护。
- `update` 的接收者为 Struct 时，仅支持静态证明的具名 Struct 与字面量 tag key；开放类型或动态 key 的 Struct 接收者在 WASM 上仍会 trap，native 会改写对应字段。
- 通过第一类函数值调用时，实参个数少于 `&` 之前必需参数个数（不含可缺省的 `?` 与尾部 `Option` 参数），或对非可变参数函数传入多于声明位置参数的实参时，都会在 trampoline 处 trap。
- `&compare` 在 WASM 上支持标量（`Nil`、`Unit`、`Bool`、`Number`）、`Tag`（按 UTF-8 序）与 `String`（按字典序且大于非字符串类型）；对静态已知的非标量/容器/记录类型在编译期以 `E_WASM_COMPARE_UNSUPPORTED` 拒绝，动态分支遇到非字符串堆对象时 trap，不再静默按内存地址排序。
- `=`、`&compare` 和缺少具体标量证据的内部 `&type-of` 仅把落入活跃区间（静态池、当前活跃持久区半空间与 `[arena_base + 8, __heap_ptr)`）且 `ptr-8` 处为 `HEAP_MAGIC` 的整数视作堆值，开放或可空边界下同值标量与指针仍可能混淆，具名标量的静态证据不受影响。
- 已证明为整型细化类型（`Int8`..`UInt64`）的 WASM 内部槽位与紧凑 `Struct` 字段使用原生整型表示，会将 `-0` 规范化为 `0`（数值相等与比较语义不变，需要保留 IEEE 754 负零符号时请使用通用 `Number` 或 `Float64`）。
