# RFC：Post-0.62.0-alpha.5 静态核心架构路线图（Static Core Architecture Roadmap）

状态：Active（架构路线图，补充 [`09-12-layered-semantics-and-agent-fixes-rfc.md`](09-12-layered-semantics-and-agent-fixes-rfc.md)）

日期：2026-12-13

定位：`0.62.0-alpha.5` 之后的 Static Core 演进与跨层对齐路线图。本 RFC 与 [`09-12-layered-semantics-and-agent-fixes-rfc.md`](09-12-layered-semantics-and-agent-fixes-rfc.md) 共同构成表层语言、预处理类型检查、Typed Core IR、Core Lint 与多后端实现之间的设计边界；已落地能力以对应实现、[`docs/features/static-portable-core.md`](../docs/features/static-portable-core.md) 与自动化测试为准，尚未落地的目标写法统一使用 `cirru.no-check` 标记。

## 1. Post-`0.62.0-alpha.5` 基线

截至 `0.62.0-alpha.5`（含 `#3342`–`#3347` 落地成果），Calcit 的静态核心已经形成以下可验证基线，不再围绕早期动态兼容性做双轨折中：

1. **Typed Core IR 与 Core Lint（`calcit analyze typed-ir`）**：
   - `crates/calcit-core/src/typed_ir.rs` 将已通过预处理检查的定义降级为显式带类型的 `TypedExpr` 表示；
   - `crates/calcit-core/src/typed_ir_lint.rs` 作为独立类型证明器对 `TypedExpr` 校验类型一致性、分支合并、穷尽性、闭合存在类型与宿主边界隔离，输出 `:portable-ready`（跨 Native / Typed Core JS / WASI 静态可移植核心）与 `:js-target-ready`（含合法 `:js-ffi` 适配层）双目标就绪报告；
   - `calcit analyze typed-ir --strict` 在发现未隔离的 `Dynamic`、`Opaque` 节点、`:js-ffi` 边界或阻塞性 Core Lint 错误时返回非零退出码。
2. **WASM / WASI 默认 Perceus RC 内存管理（`#3342`、`#3345`）**：
   - WASM 与 WASI 目标默认使用 Perceus 引用计数与 `@borrow` 全程序 SCC 推断及静态校验，不再依赖不可回收 arena 作为长期语义；
   - 所有名义 `defstruct`、`defenum`、`defunion`、`(Dyn Trait)` 与闭合 `Any` 在 Perceus IR 与 Core Lint 中保持单一明确的所有权与生命周期边界。
3. **闭合存在类型 `Any` 与对象安全 `(Dyn Trait)`**：
   - 应用内需要容纳异构静态类型值（如组件缓存、命令槽位）时，使用闭合存在类型 `Any`（`any:box v` 封存值与编译期规范类型标识 `type_key`/`type_hash`，`any:downcast boxed Type` 非抛错还原为 `Option<Type>`），取代开放 `Dynamic`；
   - 需要跨具体类型集合多态分发时，使用对象安全 `(Dyn Trait)` 配合 `dyn:box`，在 Native/JS 上通过 vtable 分发、在 WASM 上降级为闭集 `BrTable`。
4. **受限无标签联合 `defunion` 与双向推断（`#3344`）**：
   - `defunion` 通过静态成员种类划分（内置标量/容器、具名 struct/enum、至多一个 `Option`、至多一个 external-object 宿主 trait、至多一个 `FfiResource`）支持无包装运行时表示与 `match` 类型模式穷尽拆解；
   - 双向推断覆盖高阶函数回调参数、`loop`/`recur` 累加器、`empty` 容器初值（`[]` / `{}` / `#{}`）及 `defunion` 期望类型向下传播（`tail_context`）。
5. **`--static-core` 六层归属边界与默认 `:dynamic :error` 策略**：
   - `calcit query def` 与 `calcit query context` 按 [`docs/features/static-portable-core.md`](../docs/features/static-portable-core.md) 将定义与原语划分为六层：`static-core`、`dynamic-boundary`、`js-ffi-boundary`、`wasi-host-boundary`、`compile-time-macro`、`native-ffi-boundary`；
   - 未显式放宽 `:feature-policy (:dynamic ...)` 的新入口默认执行 `:dynamic :error`（`E_DYNAMIC_BOUNDARY_REQUIRED`），遗留动态反射与 `data-view` 等辅助函数已退役或限制在显式开放边界内。

## 2. `Unknown/Unresolved` 与显式 `Dynamic` 的分离

静态核心的核心不变量之一，是严格区分**编译器内部尚未完成求解的状态**与**用户显式选择的开放值边界**：

1. **内部 `Unknown/Unresolved` 状态**：
   - 包括递归输入求解中的 pending recursive slot、尚未绑定具体类型的 `*type-slot`（`TypeSlot`）、尚未从上下文/累加循环确定元素类型的空集合种子（`[]` / `{}` / `#{}`），以及尚未实例化的局部泛型变量；
   - 这类状态**绝不能**静默退化或统一为 `Dynamic`（即不得把“暂时未知”当作“兼容任意类型”）。约束求解器与双向推断必须继续利用期望类型、调用点实参与控制流分支求解；若严格检查结束时仍未收口，应给出明确的未证明或类型缺失诊断，而非以 `Dynamic` 掩盖证据缺失。
2. **显式 `Dynamic` 与受控开放边界**：
   - `Dynamic`、`AnyFn`、`AnyStruct`、`AnyEnum` 仅用于程序边界上确实无法静态封闭的数据；
   - 在具体使用其内容之前，必须经由闭合解码器（`edn:parse` / `json:parse` / `try-parse-cirru-edn-as` / `try-decode-map-as`）、`struct-match` / `any:downcast` 或显式 `(:open :decode|:reflect|:host|:cache|:intrinsic)` 标注建立边界；
   - `JsObject`、`JsValue` 与 `JsNullish<T>` 属于 `:js-ffi-boundary`，与普通 `Dynamic` 和闭合 `Any` 分离，不得通过 `any:box` 或 `DataShape` 伪装成跨端可移植值。

```cirru.no-check
; Target invariant: unresolved local state must not unify as Dynamic;
; intentional openness stays isolated behind (:open ...) or closed decoders.
defn decode-config (raw)
  hint-fn $ Fn Dynamic (-> (Result AppConfig String)) (:open :decode)
  try-decode-map-as raw AppConfig
```

## 3. 穷尽性、`Never` 发散与控制流可达性

表层预处理（`crates/calcit-core/src/runner/preprocess/control_flow.rs`）与 Core Lint（`crates/calcit-core/src/typed_ir_lint.rs`）必须对同一套控制流可观察语义负责，不能出现“预处理放行但 Core Lint 拒绝”或“仅在某一后端拦截”的规则分裂：

1. **`match` 模式可达性与重复分支对齐**：
   - **非尾随通配符 `_` 拒绝**：无论被匹配值是名义 `defenum`、匿名/开放 `Enum`、`data-view` 回退路径还是字面量 `match`，只要 `_` 出现在非最后一个分支位置（包括重复写出多个 `_`），预处理阶段即返回 `E_MATCH_WILDCARD_NOT_LAST`，与字面量 `match` 保持同一语法契约；
   - **名义枚举重复变体拒绝**：对已解析为名义 `defenum` 的 `match`（含经 `deftype` 展开后的枚举与 `data-view` 回退到的 `calcit.core/Data`），重复匹配同一变体 tag 报告 `E_MATCH_DUPLICATE_PATTERN`，与 `typed_ir_lint.rs` 的重复分支检查及 `union_types.rs` 的重复成员检查一致；
   - **匿名枚举多 arity 兼容性保留**：`AnonymousEnum`（`enum_def` 为 `None`）允许同一 tag 按不同 payload arity 分别匹配（参见 `calcit/test-anonymous-enum.cirru` 中的 `(:dyn)`、`(:dyn x)`、`(:dyn x y)`），不误报 `E_MATCH_DUPLICATE_PATTERN`；
   - **完备名义分支后的防御性尾随 `_` 显式保留**：当名义枚举的全部变体已覆盖且最后一个分支为 `_`（常见写法为 `_ $ unreachable! ...` 或防御性兜底标签，参见 `calcit/test-enum.cirru` 的 `result-label` / `takes-result`），预处理与 Core Lint 均明确允许该尾随 `_`，不作为错误或阻断警告拒绝；
   - **`deftype` 与 `TypeSlot` 泛型特化保持**：在解析 `match` 的名义枚举目标时，通过 `CalcitTypeAnnotation::expand_value_type_aliases`（先限定当前命名空间引用再展开别名链，必要时回退到局部枚举查找）展开 `TypeRef` 与 `TypeSlot`，确保 `deftype NumResult (Result Number String)` 等参数化别名在进入分支前完整保留 `[Number, String]` 泛型实参，不退化为构造器 `EnumDef` 或丢失 payload 类型。
2. **`Never` 发散吸收与分支体校验**：
   - `raise`、`unreachable!` 与返回 `Never` 的表达式在 `if`、`cond`、`match` 中作为底类型（bottom）处理：在分支合并中不污染兄弟分支的具体类型，作为 `match` scrutinee 时不误报 `E_MATCH_NOT_EXHAUSTIVE`；
   - 但即使 scrutinee 为 `Never`，编译器仍必须预处理并校验各分支体内的表达式类型以及 `_` 位置约束，保证死代码中的真实类型错误不会被静默跳过。
3. **`if` / `cond` 流式收窄**：
   - `condition_evidence` 对 `nil?` / `non-nil?`、`js-nullish?` / `js-present?`、`&struct:matches?`、`&number:fits?` 及显式开放边界谓词建立分支局部精化（`true_scope_types` / `false_scope_types`）；
   - 流式精化仅作用于当前分支，并通过 `propagate_scope_widening` 防止跨分支或遮蔽绑定反向污染外层证据，不引入任何依赖具体后端求值技巧的特例规则。

## 4. `:features` 纯净性与效应降级

Calcit 通过函数签名中的 `:features` 与入口 `:feature-policy` 对副作用与宿主能力进行显式分层，区分三类本质不同的边界：

1. **词法能力（Lexical Capabilities）**：
   - `:js-ffi` 属于词法能力边界，只约束直接书写 `js/*` 或访问 `JsObject` 的函数体自身；调用已封装好的 `:js-ffi` 包装函数不需要调用方再次声明 `:features :js-ffi`。
2. **调用方传播效应（Caller-Propagated Effects）**：
   - `:state`（读写非本函数创建的 `Ref`）与 `:io`（标准输入输出、文件、环境变量、时钟、等待、随机数、`quit!`）属于调用方可见效应，通过 `effect_features.rs` 沿调用图、已解析 trait/impl 方法以及内部局部绑定向外传播；
   - 函数体内仅读写本函数由 `ref` 创建的局部累加器、以 `raise` 结尾分支内的失败报告 `eprintln` 与受 `:dbg` 策略独立控制的 `dbg` 不计入 `:state` / `:io`；
   - 无状态服务或 WASI 组件可通过 `:feature-policy (:global-state :error)` 进一步禁止顶层 `defref` 与全局状态读写（`E_GLOBAL_STATE_POLICY`）。
3. **非逃逸回调槽位（Non-Escaping `(:features :pass)`）**：
   - 高阶函数若在返回前同步消费回调参数而不将其保存逃逸，应在回调参数 schema 上声明 `(:features :pass)`；
   - `:pass` 允许纯函数与带 `:state` / `:io` 的回调共享同一个高阶函数定义，并将实参回调的实际效应记入调用方，同时禁止 `:pass` 回调参数逃逸到不带 `:pass` 的字段、普通 `Fn` 槽位或返回值中；
   - 对于可变参 `Variadic` `:pass` 槽位、`:cases` 重载分支、返回回调的 `match` 表达式以及 `let` / `set!` 局部绑定的回调集合，效应检查器保持与类型推断一致的追踪语义。
4. **`effects-graph` 只读可观测性与纯函数边界**：
   - `calcit query` / `effects-graph` 与 `calcit fix --rule effect-features-v1` 提供只读调用图追溯与不动点补全建议，服务于 `--static-core` 命名空间的纯函数审计，不额外发明独立于 `:features` 之外的第二套效应关键字。

## 5. 双向推断与存在类型抽象

静态核心在保持简单可读的类型语法前提下，围绕以下边界演进双向推断与多态抽象：

1. **期望类型向下传播（`tail_context`）**：
   - 已知的调用参数类型、函数返回 schema、`hint-fn`、以及 `let` / `if` / `match` 尾位置期望类型沿 `tail_context` 向下传递，用于引导匿名 lambda 参数特化、空容器累加器收敛与 `defunion` 成员字面量检查；
   - `assert-type` 与 `hint-fn` 仍为纯检查与声明边界，既不执行运行时值转换，也不允许用宽类型（如 `Dynamic`）覆盖已经证明的具体矛盾（`E_ASSERT_TYPE_MISMATCH`）。
2. **存在类型 `Any`、`(Dyn Trait)` 与闭包捕获**：
   - 同构泛型复用使用 `:generics` + `:where` 静态单态化约束；
   - 开放异构组件集合使用 `(Dyn Trait)` + `dyn:box`，由对象安全检查确保方法签名可独立分发；
   - 不共享公共 Trait 的封闭异构值传递使用 `Any` + `any:box` / `any:downcast`；
   - 闭包捕获遵循词法绑定与类型环境快照规则，在 WASM/WASI 侧与 Perceus 所有权捕获分析协同校验，不依赖隐式堆逃逸动态升级。
3. **明确的非目标（Non-Goals）**：
   - **不引入 Rust 式生命周期标注或借用检查器**：Calcit 以不可变持久数据结构与 Perceus RC 为核心内存模型，不要求用户编写 `'a` 生命周期或 `&mut` 借用语法；
   - **不引入 TypeScript 式结构子类型对象（Structural Object Subtyping）**：record/struct 必须显式命名（`defstruct`），不以字段集合重合替代名义身份；
   - **不在 `defunion` 之外引入一般性匿名联合子类型**：不把 `A | B` 开放为任意类型位置的内联匿名联合语法，从而保持错误信息、WASM 表示与类型求解的可预测性。

## 6. 跨后端契约与分阶段验证

Static Core 的演进遵循“单一语义定义 + 分阶段多端回归”原则，避免任何后端独自引入隐式表层规则：

1. **三端共同语义与显式能力边界**：
   - **Native（Rust）**：作为语义基准执行器，完整执行表层/核心语义与静态检查；
   - **Typed Core JS（`calcit js --typed-ir`）**：复用同一套预处理与 Typed Core IR，允许在明确声明 `:features :js-ffi` 的适配层内访问 JS 宿主边界（`:js-target-ready`）；
   - **Perceus WASI / WASM（`calcit wasi` / `calcit wasm`）**：基于同一 Typed Core IR 与 Perceus RC 验证闭集语义，对于尚未覆盖的表层能力或不允许的开放动态构造在编译期明确报错拒绝，不静默回退或生成占位语义。
2. **分阶段验证矩阵**：
   - **表层语言语义与回归**：优先沉淀为 Calcit definition `:tests`（配合 `--require-match`），确保同一表达可在 Native / JS / WASM 之间直接对比执行；
   - **编译器诊断与 Typed Core 对齐**：通过预处理单元回归（如 `control_flow.rs`、`effect_features.rs`）与端到端 CLI 集成测试（`--check-only --format json` / `analyze typed-ir --format edn|json`）验证诊断码稳定性、EDN/JSON 协议等价性与 `Preprocess` ↔ `Core Lint` 一致性；
   - **不单独以代码生成成功作为证明**：生成成功仅表示 lowering 完成，核心语义修改必须配合实际执行、Core Lint 校验或负例诊断断言闭环。

```cirru.no-check
; Verification workflow summary for Static Core packages:
; 1. calcit calcit.cirru --check-only --static-core --format edn
; 2. calcit calcit.cirru analyze typed-ir --strict --format edn
; 3. calcit calcit.cirru test --require-match
```
