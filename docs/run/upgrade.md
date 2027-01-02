---
title: "Calcit 项目升级手册（Respo / Lilac）"
summary: "当前升级闭环：核对版本、受保护的源码与附带区域迁移、严格检查及真实后端验证"
scope: "core"
kind: "guide"
category: "run"
aliases:
  - "upgrade"
  - "dependency migration"
  - "respo upgrade"
  - "lilac upgrade"
id: core/run/upgrade
related:
  - core/run/upgrade-history
  - core/run/library-quality
  - core/run/entries
  - core/features/static-analysis
---

# Calcit 项目升级手册（Respo / Lilac）

本手册面向需要从旧版 Calcit 逐步迁移到当前版本的项目。它不能保证旧代码无需修改就一次通过；
它保证的是：先保留可回滚基线，再用 Calcit CLI 把依赖、Snapshot、配置、类型和行为问题分层暴露，
每一层通过后再收紧下一层，避免把所有失败混在一次升级里。类库/module 发布前的完整证据矩阵见
[Calcit 类库项目验收与质量门禁](library-quality.md)。

## 0.86.0：核心元数据拆分、Typed IR 优化通道、`analyze typed-ir --emit-js` 与三端热路径提速

次版本无破坏性变更（已声明 `:calcit-version |>=0.80.1` 的类库无需改动 `deps.cirru`），重点降低冷启动元数据加载开销并扩展 Typed IR 诊断与三端代码生成优化：
- **核心元数据拆分与 Typed IR 优化通道**：将内置 `calcit-core` 文档/示例/测试元数据与核心编译代码解耦，加速日常 `calcit` 启动与类型检查；在共享 Typed IR 层新增优化通道并进一步优化 Native `TypedIrEvaluator` 热路径。
- **`calcit analyze typed-ir --emit-js` 与 JS/WASM 热路径优化**：`analyze typed-ir` 新增 `--emit-js` 选项，可直接查看单个定义的 Typed Core JS 降级代码以便性能与语义审计；同步优化 JS 与 Perceus WASM 代码生成热路径。
- **表层语义对称与文档收敛**：补齐 `defn` 参数解构（与 `fn`/`let` 对齐）、穷尽 `Bool` 字面量 `match` 及变量兜底分支、`foldl` `Foldable` 泛型重载，以及 `the (Fn ...) $ fn ...` 在 `effect-features-v1` 与 `W_REDUNDANT_HINT_FN` 中的支持；同步清理旧 `%::` / `fn-type` 过时提示。

## 0.85.0：泛型 `the`、嵌套 `match` 与 `:when` 守卫、`let`/`fn` 解构与 `for-fold`/`for-list`

次版本无破坏性变更（已声明 `:calcit-version |>=0.80.1` 的类库无需改动 `deps.cirru`），补齐日常模式匹配、解构、循环推导与三端热路径性能：
- **统一泛型 `the` 与嵌套 `match` / `:when` 守卫**：支持 `(the (Fn ... (:generics ...)) $ fn ...)` 泛型闭包标注；`match` 支持嵌套 Enum / Tuple / Struct / 字面量模式与 `(:when guard)` 守卫子句。
- **`let` / `fn` 解构语法与 `for-fold` / `for-list` 宏**：`let` 与 `fn` 支持 `([] a b & rest)` 列表解构与 `({} x y)` 字段解构；新增 `for-fold` / `for-list` 宏简化常见集合推导与折叠，并修复嵌套 `for-list` 空种子收敛与证明审计。
- **三端热路径性能优化**：Native `TypedIrEvaluator` 新增内置 `TraitCall` 快路径与融合 lookup `.unwrap-or`；JS 后端新增跨嵌套循环 COW 交接、前发射小辅助函数内联、尾循环 Struct SROA、ANF `let`-floating、复合索引 `.unwrap-or` 与函数内 `IntProof`/`BoolProof`；Perceus WASM 后端新增 `List.update` 原地槽位复用、内联常量桶与小块 free-list pop/push、扁平类型 RC 消除与借用 `List<HeapT>` 省略。

## 0.84.0：统一类型标注 `the`、`Foldable` Trait、增强 `let?` / 路径更新宏与三端类型驱动优化

次版本无破坏性变更（已声明 `:calcit-version |>=0.80.1` 的类库无需改动 `deps.cirru`），统一类型标注与高阶多态抽象，并在 Native / JS / Perceus WASM 三端同步落地类型驱动优化：
- **统一表达式级类型标注 `(the Type expr)` 与精确数值封闭推导**：新增 `calcit.core/the`，以 `(the Type expr)` 统一标注值、空容器、`Option`/`Result`、内联闭包及 JS 异步闭包（`the Async $ fn ...` 与 `the (Fn ... (:async)) $ fn ...`）；`assert-type` 现自顶向下传播期望类型；`+`/`-`/`*`/`inc`/`dec` 在 `Int32`/`UInt32`/`Int64`/`UInt64`/`Float32`/`Float64` 同精化类型与范围内字面量之间保持原精化类型。
- **高阶多态 Trait `Foldable` 与 `option:foldl`**：在三端新增 `calcit.core/Foldable`（关联类型 `Item` + 方法 `.foldl`），覆盖 `List`、`Set`、`Map`、`Option`（`OptionFoldableImpl`）与同质 `Tuple`。
- **数据转换、校验与索引宏/方法补齐**：新增 `ensure`、`assoc-path` / `update-path`（编译期卫生路径更新）、`list:get-or` / `buffer:get-or`（`.get-or`），并在 `let?` 中新增零分配 `(:some name opt-expr err-expr)` 与 `(:when cond-expr err-expr)` 守卫子句；`if-let`/`when-let` 改写为直接 `match`（支持尾递归 `recur`），24 个核心集合函数升级为 O(N) 实现。
- **共享集合流水线融合与三端后端性能/质量提升**：在共享 `TypedProgram` 优化层实现 `List<T>` 流水线融合（`map->map`、`filter->filter`、`map->foldl`、`filter->foldl`），Native `TypedIrEvaluator` 补齐 `.each`/`.get-or`/`.foldl`/`ensure`/`Option`/`Result` 直接快路径；JS 后端新增非 `NaN` 数值直接 `===`、32 位无装箱位运算、已知范围 `number->*` 直出 `$ok(n)`、依赖感知零多余 `$rn` 临时变量 `recur`、无冗余 `fields.length` 的具名 `Enum` `switch` 及 `List .each` / 副作用位 `foldl` / `Option .foldl` 内联；Perceus WASM 后端新增字段投影提升、借用消除、`=` 计步循环无装箱、零分配 `Option` 查找融合与 8 字节 SWAR 字符串比较。

## 0.83.0：三端不可变 `Buffer` 切片/拼接/索引、不可变更新语法、`let-ok?` 与安全整数进制解析/格式化

次版本无破坏性变更（已声明 `:calcit-version |>=0.80.1` 的类库无需改动 `deps.cirru`），在 Native / JS（`@calcit/procs` 与 typed IR）/ Perceus WASM（`calcit wasm` 与 `calcit wasi`）三端统一扩展不可变字节缓冲、值更新人体工学与整数编解码基础能力：
- **三端不可变 `Buffer` 原语与 Trait 补齐**：新增 `&buffer:get` / `buffer:get`（越界、负数或非整数返回 `None`）、`&buffer:slice` / `buffer:slice`（左闭右开且按 `&str:slice` 语义截断）与 `&buffer:concat` / `buffer:concat`；在 `&core-buffer-methods` 暴露 `.get` / `.slice` / `.concat` / `.empty?`，并在 `&core-buffer-impls` 注册 `Lookup`、`Sliceable` 与 `EmptyCheck` 实现。
- **不可变 copy-update 人体工学**：`struct-with` 在保留 `(:field value)` 的基础上新增 `(:field :by updater-fn)` 子句（含 `:by` 时仅求值一次目标结构体并在单次 `&struct:with` 中完成更新）；新增 `map:upsert` 与 Map 方法 `.upsert`。
- **`Result` 早退宏 `let-ok?`**：作为 `let-some?` 的 `Result<T, E>` 对应宏，支持 `(name expr)` 拆包 `:ok` / 短路 `:err`、`(:let name expr)` 纯绑定、通配符 `_` 与多表达式主体。
- **纯 `static-core` 安全整数解析与进制格式化**：新增 `parse-int-radix`（`2..=36` 进制、安全整数溢出检查与 `-0` 归一化）、`parse-int`（及 String 方法 `.parse-int`）与 `format-radix`（及 Number 方法 `.to-radix`）。

## 0.82.0：三端 `Buffer` 字节列表互转 `buffer:from-bytes` 与 `.to-bytes`

次版本无破坏性变更（已声明 `:calcit-version |>=0.80.1` 的类库无需改动 `deps.cirru`），在 Native / JS（`@calcit/procs` 与 typed IR）/ Perceus WASM（`calcit wasm` 与 `calcit wasi`）三端统一补齐 `Buffer` 与 `List Number` 之间的双向转换能力：
- **新增 `buffer:from-bytes` 与底层 `&buffer:from-bytes`**：签名 `Fn (List Number) (-> Buffer)`，支持从字节数值列表单遍 O(n) 构造不可变 `Buffer`（数值按半值远离零取整并饱和到 `0..=255`，与 `&buffer` 数值字节语义一致）。
- **新增 `Buffer .to-bytes` 方法与底层 `&buffer:to-bytes`**：签名 `Fn Buffer (-> (List Number))`，通过 `&core-buffer-impls` 暴露 `.to-bytes` 方法，单遍 O(n) 提取不可变 `Buffer` 的全部字节数值（`0..=255`）。

## 0.81.0：无符号右移 `bit-ushr`、32 位乘 `bit-imul`、`BufList<T>` 局部变量类型传播与 Linux ARM64 发布二进制

次版本无破坏性变更（已声明 `:calcit-version |>=0.80.1` 的类库无需改动 `deps.cirru`），包含三端位运算增强、类型检查修复与发布产物扩展：
- **新增 `bit-ushr`、`bit-imul` 并放宽位运算操作数范围至 `i32 ∪ u32`**：在 Native / JS / WASM 三端统一新增无符号逻辑右移 `bit-ushr`（`>>>`）与 32 位整数乘法 `bit-imul`（`Math.imul`），同时将位运算操作数合法范围扩展至 `[-2^31, 2^32 - 1]`，直接支持无符号 32 位常量与哈希/编解码算法而无需手动折返为有符号 `i32`。
- **修复 `BufList<T>` 局部变量细化类型传播**：在 proof-audit 过程调用检查前传播已细化的 `BufList<T>` 局部变量 `type_info`，消除在泛型或控制流收窄场景下对已知 `BufList<T>` 调用可变缓冲原语的误报。
- **发布流水线新增 Linux ARM64 二进制**：GitHub Releases 现同步构建并发布 `aarch64-unknown-linux-gnu`（Linux ARM64）`calcit` 二进制。

## 0.80.9：零异常 JS 解码、动态容器快路径、具名 Lambda 与抗压缩调用点

补丁版本无破坏性变更（`crates/calcit-core` 语义与已声明 `:calcit-version |>=0.80.1` 的类库无需任何改动），整合实验性 WASI AOT 工具（PR #3834）与 JS 代码生成性能优化及调试体验升级（PR #3837–#3838）：
- **无异常 `$tryDecodeMapAs` 与 `Union` 回溯**：JS 运行时解码未命中与 `Union` 分支探测改用内部哨兵返回，不再构造和抛出 JS `Error`，彻底消除 Chrome DevTools "Pause on caught exceptions" 假断点噪音，解码未命中开销降低两个数量级。
- **动态容器 $O(1)$ 快路径**：`List<Dynamic>` / `Map<Dynamic, Dynamic>` / `Set<Dynamic>` 在不含 closed-wire 包装值时直接返回原集合引用，避免无条件全量克隆与 `$mapFindKey` $O(N^2)$ 扫描。
- **抗压缩调用点归因、具名 Lambda 与语句提升**：`$jsCast` / `$jsCastFn` / `$assertBool` / 非穷尽 `match` 与 `$raise` 保留 `ns/def` 调用点，Lambda 改为具名 `function <owner>$fn_<n>` 表达式并提升 `let`/`do`/`match` 语句以减少匿名 IIFE，同时为 `defimpl`/`def`/`defref` 补齐 SourceMap 映射。

## 0.80.8：内联 `fn` 双向类型/效果推导、`:writable` FFI 写字段提示与 Snapshot `:about` 防误编辑强化

补丁版本无破坏性变更（已声明 `:calcit-version |>=0.80.1` 的类库无需改动 `deps.cirru`），整合 PR #3830–#3832 的类型推导、静态分析与 Agent 协作体验改进：
- **内联匿名 `fn` 双向预期类型与效果传播**：把调用点已知的参数类型与 `:io`/`:state` 效果从外层签名向下传播到内联匿名 `fn`，减少在 Respo Hooks、高阶回调等场景下重复手写 `fn-type` 注解。
- **`:writable` `:external-object` 误用 `js-set` 的针对性静态提示**：`analyze weak-types` 在检测到对已声明 `:writable`（含 `requires` 继承）的 `:external-object` 字段调用 `js-set` 时，直接给出改写为 `calcit.js/set! (.-<field> <host>) <value>` 的精准建议，零运行时开销。
- **强化 Snapshot `:about` 头部提示并补充 PreToolUse Hook 文档**：`calcit.cirru` 自动写入的 `:about` 明确说明排版与行号由 `calcit` CLI 自动管理且不稳定、移除容易误导手工编辑的表述，并在 `docs/CalcitAgent.md` 中新增业务项目配置 PreToolUse Hook 拦截 `calcit.cirru` 文本编辑的示例。

## 0.80.7：冷路径宏展开定位、测试树对称寻址、`--verify`、`try-map`/`try-fold` 与 `:let` 绑定

补丁版本无破坏性变更（已声明 `:calcit-version |>=0.80.1` 的类库无需改动 `deps.cirru`），整合 PR #3825–#3828 的语言、CLI 与 WASI 体验改进：
- **冷路径源码坐标与宏展开调用点还原**：为 `E_ARITY` 保留精确调用点坐标，并在诊断冷路径下将缺失、合成（`gen%`/`??`/`fn`）或宏模板坐标还原为调用方源码中最深可编辑 `NodeLocation`，同时在提示中保留宏展开溯源，对合法代码与热路径零性能开销。
- **定义与挂载 `:tests` 对称寻址及可选 `--verify`**：`tree`、`query`（`search`/`search-expr`/`type-at`）与 `cursor` 统一接受 `code@...` 与 `test:<name>@...` / `--test <name>`；`edit def` 与全部 `tree` 修改子命令新增默认关闭的 `--verify` 写盘前内存类型预检。
- **`try-map` / `try-fold` 与 `let?` / `let-some?` 内联 `:let`**：新增 `calcit.core/try-map`、`try-fold` 及 `List` 方法 `.try-map` / `.try-fold`（覆盖 Native / JS / WASM）；`let?` 与 `let-some?` 支持内联 `(:let name expr)` 纯绑定。
- **WASI 组件 `:sha256` 校验与 `-w/--watch`**：`calcit wasi` / `calcit wasm` 支持 `-w`/`--watch` 监听重编，并在组件合成阶段强制校验声明的 `:sha256` 摘要。

## 0.80.6：WASI HTTP 实时流式响应/SSE、完整 REST 出站方法、可读 WASM 函数符号表与 Native 动态宿主自动发现

补丁版本无破坏性变更（已声明 `:calcit-version |>=0.80.1` 的类库无需改动 `deps.cirru`），完整交付 PR #3823 的四项 WASI HTTP 与跨后端调试/宿主体验增强：
- **WASI 0.3 HTTP 实时流式响应与 SSE 原语**：新增内置 `HttpStreamWriter` 类型及 `http-stream-response!`、`http-stream-write!`、`http-stream-write-bytes!` 原语，`wasi:http/service` 处理函数可在回调中边计算边向客户端逐块刷写字节流或 Server-Sent Events（SSE），同时在 Native 与 JS 后端提供等价语义。
- **`calcit:http/upstream@0.1.0` 完整 7 种 REST 出站方法**：出站 WIT 桥接的 `UpstreamMethod` 扩展为完整 7 种 HTTP 方法（`:get`、`:head`、`:post`、`:put`、`:delete`、`:patch`、`:options`），满足标准 RESTful 与 CORS 预检出站调用需求。
- **WebAssembly `name` 自定义段完整可读符号表**：生成的 WASM / WASI 模块与组件现附带标准 WebAssembly `name` custom section（`<ns>/<def>` 函数名映射），Wasmtime 与浏览器 trap backtrace 直接呈现可读的 Calcit 命名空间与定义名称。
- **零 `wasmtime` Native `:wasi-components` 动态宿主自动发现**：增强 `calcit` 主二进制对 `libcalcit_wasmtime` 动态宿主桥与依赖树 `:wasi-components` 的自动发现与 WIT 编解码联动，无需在主二进制链接 `wasmtime` 即可在 Native `calcit` / `calcit test` 中无缝运行 `defwasm-import` 组件调用。

## 0.80.5：Native WIT 名义结构体/枚举返回值重建与 Perceus WASM 热路径大幅提速

补丁版本无破坏性变更（已声明 `:calcit-version |>=0.80.1` 的类库无需改动 `deps.cirru`），交付 Native 与 WASI 双端名义类型对齐及 Perceus WASM 代码生成优化：
- **Native `WasmImportHostBridge` 名义类型返回值递归重建（#3820）**：Native 模式通过 `calcit_wasmtime` 调用返回 WIT `record` / `variant`（含嵌套 `Result<Record, String>`、`Option<Record>`、`List<Record>`）的 `defwasm-import` 函数时，自动按声明的返回类型递归重建为真实 `Calcit::Struct` 与 `Calcit::Enum`，支持字段访问（如 `(:year parts)`）与名义值相等性判断，与 `calcit wasi` 行为完全一致。
- **Perceus WASM 结构体循环标量化、安全整数取模与 Map 单次查找热路径优化（#3821）**：新增 Perceus 前小辅助函数内联、尾循环全标量名义结构体累加器解箱标量化（SROA）、安全整数区间推导与混合循环 `I64S` 提升（消除多余 `f64 <-> i64` 转换并在越界输入上保持精确 trap），以及受支配 SSA `Map` 单次槽位复用与成对引用计数消除（`struct_update` 提速 ~2.60x、`map_aggregate` 提速 ~1.62x、`map_large` 提速 ~1.56x、`list_pipeline` 提速 ~1.30x）。

## 0.80.4：Native 解释器大幅提速（3.8x–19.9x）与 Typed Core JS 集合/循环热路径优化

补丁版本无破坏性变更（已声明 `:calcit-version |>=0.80.1` 的类库无需改动 `deps.cirru`），正式交付两项核心性能提升：
- **Typed Core JS 集合与非尾循环热路径优化（#3817）**：对值类型确定不为 `undefined` 的 `Map<K, V>` 将 `.unwrap-or` / `match (.get m k)` 收敛为单次 `.get` 查找；将非尾位置 `let` 绑定的 `loop`（含 COW 累加器）展开为无闭包带标签 `while (true)` 块；内联 `List<T>` 上的 `.filter`、`.map` 与 `.fold` 字面量回调循环（`list_pipeline` 提速 ~29% 并优于手写 Node V8，`map_aggregate` 热稳态提速 ~18%）。
- **Native 解释器热路径大幅提速（#3818）**：将急切分配的 `rpds::ListSync` 调用栈改为零分配惰性帧追踪（报错时物化完全一致的调用栈），并在 `runner` 与 `TypedIrEvaluator` 引入连续词法作用域栈、`recur` 原地复用、栈上 `0..=4` 参数缓冲与方法表线程缓存（`sum_loop` 提速 ~19.9x、`list_pipeline` ~7.4x、`adt_eval` ~6.0x、`map_aggregate` ~5.0x、`fib_recursive` ~4.0x），显著加快日常 `calcit test`、宏展开、`eval` 与 Native 服务端运行。

## 0.80.3：打通 Native `defwasm-import` 与 `calcit_wasmtime` 自动宿主桥接

补丁版本交付 PR #3815：在 `calcit` 主二进制保持**零 `wasmtime` 常规依赖**的前提下，Native 入口与 `calcit test` 会自动发现项目及已安装模块 `deps.cirru` 中的 `:wasi-components`，并按 `CALCIT_WASI_HOST_DYLIB` → `.calcit/modules/calcit_wasmtime` → `~/.config/calcit/modules/calcit_wasmtime` 查找可选宿主插件。挂载插件后，同一份含 `defwasm-import` 的源码无需改动即可同时在 `calcit` Native 与 `calcit wasi` 透明执行；未挂载插件时继续报 `E_WASM_IMPORT_UNBOUND`。已声明 `:calcit-version |>=0.80.1` 的类库无需改动 `deps.cirru`。

## 0.80.2：修复 WASI 0.3 `wasm-compose` 校验与空 `module_root` 并补充 WIT 组合文档

补丁版本包含 PR #3813 的 WASI 0.3 Component 静态组合修复（支持含 `println` 等 async 标准流的 `WasiWorld::Command` 自动组合，并规范化裸文件名 `calcit calcit.cirru wasi` 产生的空 `module_root`），同时在 `docs/targets-js-wasi.md` 补充 `calcit-bindgen import-wit` + `caps :wasi-components` + `calcit wasi` + `wasmtime -S p3` 完整端到端流程说明。使用 `:calcit-version |>=0.80.1` 的类库无需修改 `deps.cirru`。

## 0.80.1：修复 `edit` / `tree` 写入守卫对 SemVer `:calcit-version` 的解析

补丁版本修复 `calcit edit format`、`calcit edit` 与 `calcit tree` 在项目 `deps.cirru` 声明 SemVer 范围约束（如 `:calcit-version |>=0.80.0`）时因 `guard_snapshot_mutation_toolchain` 仍按精确版本号解析而误报 `Invalid :calcit-version` 的问题，同时让 `edit format --update-calcit-version` 正确识别已满足的 SemVer 范围且不覆写范围声明。使用 SemVer `:calcit-version` 的类库仓库可直接升级至 `0.80.1`（`>=0.80.1` 或 `>=0.80.0` 自动解析至 `0.80.1`）。

## 0.80.0：WASI Component 静态组合、Native 零体积宿主钩子、SemVer 工具链与热路径大幅提速

升级时将 Calcit CLI 固定或约束为 `0.80.0`（纯 Typed Core JS 项目配合 `caps 0.3.0` 已可移除不再需要的 `@calcit/procs`；仍显式保留 `@calcit/procs` 的项目同步升级至 `0.80.0`）。本版本聚焦开发者体验、WASM/JS 热路径性能以及模块化/WASI Component 扩展基础设施（#3803–#3810）：

- **WASI Component 通用静态组合与 Native 零体积宿主钩子（#3810）**：
  - `calcit wasi` 现支持在 `WasiWorld::Command`（`wasi:cli/command@0.3.1`）中使用自定义 `defwasm-import` WIT 接口，自动发现已加载模块 `deps.cirru` 中的 `:wasi-components` 并支持 `--compose <iface>=<path.wasm>`，通过 `wasm-compose` 静态组合成单一自包含 Component。
  - `calcit` Native 解释器保持**零 `wasmtime` 常规依赖**，为 `defwasm-import` 提供轻量 `WasmImportHostBridge` 钩子；未挂载外部宿主插件（如 `calcit-lang/calcit_wasmtime`）时清晰报错 `E_WASM_IMPORT_UNBOUND`。
- **模块工具链减负与 `:ffi :js` `Buffer <-> Uint8Array` 零拷贝（#3809）**：
  - `deps.cirru` `:calcit-version` 现支持 SemVer 范围约束（如 `>=0.80.0`、`^0.80.0`），裸版本号继续保持精确匹配。
  - `:ffi :js` 边界直接支持 `Buffer`（标准 JS `Uint8Array` 零拷贝透传 + `$assertBuffer` 返回校验，覆盖 `JsNullish Buffer` 与 `JsPromise Buffer`）。
- **Perceus WASM 与 Typed JS 循环/结构体/高阶流水线热路径优化（#3808）**：
  - Typed JS 移除值实例分配热路径的 `Object.freeze` 与尾位置 `loop` IIFE 闭包包装（`struct_update` 提速 ~2.7x、`adt_eval` 提速 ~1.7x）；
  - Perceus WASM 新增尾递归 `loop` 闭包提升、有界安全整数 `i64` 快速循环、小结构体 `rc == 1` 原地复用内联及无捕获 `.filter`/`.map`/`.fold` 回调内联（`sum_loop` 提速 ~2.1x、`list_pipeline` 提速 ~1.5x、`struct_update` 提速 ~1.2x）。
- **CLI 默认降噪、高频诊断因果链与三端测试一致性（#3803–#3807）**：
  - 默认静默 `loading: <path>` 与 `registered platform APIs` 日志（改由 `--verbose` / `CALCIT_VERBOSE=1` 开启）；
  - 为 `E_CODEC_DERIVE`、`E_IO_FEATURE_REQUIRED`/`E_STATE_FEATURE_REQUIRED` 与 `E_FN_ARG_TYPE_MISMATCH`/`E_FN_RETURN_TYPE_MISMATCH` 补充来源路径与一行修复提示；
  - 修复 Perceus WASM `decode-map-as` 静态不兼容输入回退路径与堆释放，并将核心 `try` 异常测试迁移至 `:expect-trap`（`calcit.core` WASM 通过用例升至 884/884）；净裁剪编译器死代码 356 行。

## 0.79.0：收敛编译期宏 `:capabilities`、JS/WASM Perceus 提速与退役 5 条历史 `calcit fix` 规则

升级时将 Calcit CLI 与 `@calcit/procs` 同步固定为 `0.79.0`（npm 正式渠道 `latest`）。本版本在收敛编译期宏能力并裁剪 758 行冗余实现的同时，补齐 JS/WASM 高频集合与循环快路径、修复 WASM `$edn_fmt` 对函数载荷的编译期阻断与 `run-core-tests.mjs` native trap trace 噪声，并正式退役 5 条零命中历史迁移规则：

- **JS / WASM Perceus 高频性能与跨后端测试修复（#3796–#3798、#3801）**：
  - WASM Perceus 为 Map/Set 增加 O(1) hash trailer 与融合 `get`/`unwrap-or` 快路径，JS 与 WASM 补齐线性循环累加器 COW 与取模快路径。
  - WASM Perceus `$edn_fmt` 遇到 `Fn(...)` 类型时不再报编译期错误，改为与 native 一致仅在运行期真正格式化函数值时 trap；`run-core-tests.mjs` 在 native `:expect-trap` 用例中按标记剥离 CLI 启动横幅。

- **编译期 `Macro` `:capabilities` 收敛为仅允许 `:platform-read` 与 `:log`**：
  - `defmacro` 保持纯编译期确定性语法变换定位，`Macro` schema 中的 `:capabilities` 现仅允许声明 `:platform-read`（`&get-os`、`&get-calcit-backend`、`&get-calcit-running-mode`）与 `:log`（`println`、`eprintln`、`echo`）。
  - `:fs-read`、`:env-read`、`:clock-read`、`:mutable-state`（含 `ref`、`deref`、`reset!`、`defref`、`BufList`、`generate-id!`）、`:dynamic-eval`、`:fs-write`、`:process` 与 `:host-ffi` 在编译期宏展开（含间接辅助函数调用）及新写入的 `Macro` schema 中统一禁止并报 `E_MACRO_CAPABILITY`。
  - **迁移命令**：存量 Snapshot 仍可被正常加载以便编辑迁移；编译期静态资源嵌入统一改用 `include-text` / `include-bytes`，并用结构化命令移除残留的 `:capabilities :fs-read` 等标签：
    `calcit edit schema <ns/macro-def> --input-format cirru --code 'quote $ Macro ...'`
- **退役 5 条零命中历史迁移规则与 2 个旧 preset（#3793）**：经全生态下游扫描确认默认分支源码、附带测试/示例与宏模板均已清零，本版本从 `calcit fix` 移除以下临时迁移桥接规则与 preset，统一给出指向 `0.78.x` 与本手册的退役提示：
  - `core-option-method-v1`：旧 `option:*` helper 迁移为 `.some?` / `.none?` / `.unwrap` / `.unwrap-or` / `.map` / `.and-then` / `.or-else` / `.fold`（编译期 `E_OPTION_HELPER_CALL` 门禁保留，直接按方法形式改写）。
  - `core-result-method-v1`：旧 `result:ok?` / `result:err?` / `result:unwrap-or` helper 迁移为 `.ok?` / `.err?` / `.unwrap-or`。
  - `core-identity-conversion-v1` 与仅包含它的 `core-api-0.28-v1`、`core-api-0.29-v1` preset：旧 `turn-symbol` → `to-symbol` 改名迁移。
  - `js-ffi-namespace-v1`：旧裸名 `js-*` → `calcit.js/*` 命名空间迁移（编译期 `E_REMOVED_CORE_FUNCTION` 门禁保留）。
  - `legacy-comment-nil-v1`：旧丢弃位置空 `(;nil)` → `&unit` 改写（`calcit analyze weak-types --only legacy-migration` 只读盘点保留）。
- **清理 `optional-parameters-v1`（0.48.0 退役）旧提示桩**：显式传入 `--rule optional-parameters-v1` 现与其他早期已退役规则一致报 `Unknown fix rule`。
- **旧项目迁移方式**：若存量项目仍需批量运行上述 5 条规则或 2 个 preset，请先固定使用最后一个包含它们的 CLI 版本（`0.78.x`）完成预览、应用与测试验证，再升级到 `0.79.0+`；也可直接使用当前受保护的结构化编辑命令（`calcit edit` / `calcit tree`）按编译器诊断逐处改写。

## 0.78.0：面向静态类型的 Schema 驱动 Cirru EDN、`format-cirru-edn-as` 与 Snapshot 脚本模式

升级时将 Calcit CLI 与 `@calcit/procs` 同步固定为 `0.78.0`（npm 正式渠道 `latest`）。本版本完成面向静态类型的 Schema 驱动 Cirru EDN 编解码闭环（#3790），并补齐单文件 Snapshot 脚本运行模式与跨后端宿主原语（#3785–#3789）：

- **Snapshot 脚本运行模式、模块缓存解析与跨后端宿主原语（#3785–#3789）**：
  - 新增 `calcit --script <file.cirru> [-- args...]`、`-q` / `--quiet` 静默输出、`calcit init --script <file.cirru>` 脚手架，并在所有 Snapshot 编辑/格式化事务中保留顶层 `#!/usr/bin/env -S calcit --script` shebang。
  - 独立 Snapshot 支持按同级或内联版本坐标直接解析 `~/.config/calcit/modules/` 全局模块缓存，同时修复传递依赖中 `./` 相对模块路径的 `base_dir` 回退。
  - 新增 Native、JS 与 WASI 0.3 三端一致的脚本宿主原语：`cwd`、`env-map`、`stdin-tty?`、`stdout-tty?`、`read-stdin-line`。

- **新增对称的编译期受检写出原语 `format-cirru-edn-as value TypeExpr`**：
  - 与 `try-parse-cirru-edn-as` 形成三端一致的单行静态 Cirru EDN 往返编解码对（无需经过 `Dynamic` 中转）：`defstruct` 写出为干净的 `{}` tag-keyed Map 并自动省略 `Option :none` 字段，`Option` 写出为 `nil` 或直写内层值，零载荷 `defenum` 写出为 `:variant`、带载荷写出为 `(:: :variant p0 ...)`，`Buffer` 写出为紧凑单叶子 `(buf cafe01)`，`EdnValue` 直接按纯 EDN 子树写出。
  - 编译期严格校验目标类型可无歧义序列化，对 `Dynamic`、`Unit`、`FfiResource`、`Ref`、`Option Nil` 及同形状碰撞的 `Union` 直接报 `E_CODEC_DERIVE`。
- **升级静态宽读契约与打通 `EdnValue` → `try-decode-map-as` 枚举解码**：
  - `try-parse-cirru-edn-as` / `parse-cirru-edn-as` 现同时支持干净静态写法（`{}` 结构体、`nil`/直写/省略 `Option`、`:variant` / `(:: :variant ...)` / `([] :variant ...)` 枚举）与历史名义存档写法（`%{} 'StructName`、`%:: 'EnumName 'variant`，显式写出名义标签时继续校验类型名匹配）。
  - `edn:parse`（`EdnValue`）与 `json:parse`（`JsonValue`）经 `try-decode-map-as` 解码自定义 `defenum` 时，Native、JS 与 WASM 三端现统一支持 `:variant`（或字符串）与 `([] :variant p0 ...)`。
- **三端紧凑 `Buffer`（`buf`）默认写出与宽读对齐**：
  - Native、JS 与 WASM 的 `format-cirru-edn` / `format-cirru-edn-as` 默认输出紧凑单叶子 `(buf cafe01)`（空缓冲为 `(buf)`），读取侧三端均同时宽读 `(buf cafe01)`、`(buf |cafe01)` 与旧多叶子 `(buf ca fe 01)`。
- **破坏性清理与迁移提示**：
  - **从静态 typed EDN 编解码中移除可变引用 `Ref`（`(atom ...)`）**：`try-parse-cirru-edn-as` / `parse-cirru-edn-as` / `format-cirru-edn-as` 的目标类型包含 `Ref T` 时，Native 与 JS 现与 WASM 一致在编译期报 `E_CODEC_DERIVE`。新代码请序列化解引用后的纯值类型 `T`，并在加载边界重新用 `atom` 包装；若存量磁盘归档中含有旧 `(atom <value>)` 节点（含嵌套 `Ref` 字段），升级前请先在 `< 0.78` 下读取解引用后重新以纯值 `T` 落盘（或通过一次性迁移脚本剥离归档中的外层 `atom` 包装），再在 `>= 0.78` 中按纯值 `T` 解码。
  - **纯 `{}` Map 现可按声明字段解码为目标 `defstruct`**：依赖 `try-parse-cirru-edn-as` 拒绝合法字段的纯 `{}` Map 的旧断言需改为校验未知字段、缺失必填字段或错误名义标签 `%{} 'WrongStruct`。

## 0.77.0：Snapshot 单一事实来源收敛（省略冗余 `:mode` 与自动精简 `:modules`）

`0.76.0` 已在读取侧支持从 `:target` 推导 `:mode`，并支持从同级 `deps.cirru` 自动挂载 `:dependencies`。`0.77.0` 在写入与格式化侧完成收敛，减少 `calcit.cirru` 中的重复元数据：

- **可由 `:target` 推导时省略 `:mode`**：写入 Snapshot 时，若入口声明了 `:target` 且其运行模式与默认推导结果一致（`:browser` / `:node` → `:js`，`:native` / `:wasm` → `:native`），不再重复写出 `:mode`。未声明 `:target` 或显式覆盖了非默认 `:mode` 的入口继续保留 `:mode`；读取侧保持宽容兼容，仍可无损解析既有显式 `:mode` 的 Snapshot。
- **`calcit edit format` 自动精简已被同级 `deps.cirru` 覆盖的外部 `:modules`**：当 Snapshot 同级存在可解析的 `deps.cirru` 时，`calcit edit format` 会从各入口的 `:modules` 中移除解析到与 `deps.cirru` `:dependencies` 相同模块路径的冗余外部项，同时按原顺序保留本地 `./*.cirru`、自定义子入口（如 `foo/sub.cirru`）、仅在 `:dev-dependencies` 中声明的模块以及其他非 `deps.cirru` 模块；若 `deps.cirru` 缺失或解析失败则不做删减。
- **读取版本要求与迁移**：经 `0.77.0` 写入或执行 `calcit edit format` 收敛后的 Snapshot 需要 **Calcit >= 0.76.0** 读取。升级工具链后在项目根目录运行 `calcit edit format` 并执行 `calcit --check-only` / `calcit test` 即可完成迁移。

## 0.69.0 正式版：物理退役旧名 `hint-fn`

升级时将 Calcit CLI 与 `@calcit/procs` 同步固定为 `0.69.0`（npm 正式渠道 `latest`）。

### 破坏性变更与迁移

- **物理退役局部函数类型标注旧名 `hint-fn`**：
  - `0.68.0` 引入了语义更清晰的 `fn-type` 替代 `hint-fn`；本版本正式移除 `hint-fn` 语法别名及 `calcit.core/hint-fn` 定义。
  - 源码、示例或测试中继续书写可执行 `(hint-fn ...)` 或引用 `calcit.core/hint-fn` 会在预处理期直接报阻断错误 `E_REMOVED_SYNTAX`（Native、JS、WASM、WASI 后端一致）。
  - 引号字面量数据（如 `quote $ hint-fn ...`）、同名局部变量以及历史清理规则名 `redundant-hint-fn-v1` / 诊断码 `W_REDUNDANT_HINT_FN` 不受影响。
  - **迁移方式**：在项目根目录运行 `calcit edit format`，自动将 Snapshot 中的 `:code`、`:examples` 与 `:tests` 中的 `hint-fn` 单向改写为 `fn-type`；也可手动将 `hint-fn $ Fn …` / `hint-fn Async` 替换为 `fn-type $ Fn …` / `fn-type Async`。

## 0.68.0 正式版：核心库 `Dynamic` 收敛、开放原语退役与 WASM/WASI 对齐

升级时将 Calcit CLI 与 `@calcit/procs` 同步固定为 `0.68.0`（npm 正式渠道 `latest`）。本版本完成核心库 `Dynamic` 开放边界的系统收敛（`data-dynamic` 清零、`schema-dynamic` 降至 92 且待迁移项为 0），参数化 `BufList<T>`，引入不可伪造的原生异步能力类型 `NativeAsyncCapability`，并补齐 WASM/WASI 对 `CirruNode` 与 `BufferByte` 混合联合的 lowering。

### 破坏性变更与迁移

- **物理移除遗留 `calcit.core/Data` 枚举与 JS 运行时导出**：`data-view` 已在 `0.62.0` 移除，本版本进一步物理移除遗留的 `calcit.core/Data` 枚举定义以及 JS 代码生成产物中的 `$coreDataDef` / `export const Data`。源码中继续引用 `Data` 会在预处理阶段报告 `E_REMOVED_CORE_FUNCTION`。
  - **迁移方式**：
    - 结构化 EDN/JSON 数据改用封闭枚举 `EdnValue`（`edn:parse`）或 `JsonValue`（`json:parse`），或直接用 `try-decode-map-as` 解码为业务 `defstruct` / `defenum`。
    - 需要在封闭边界间传递异构类型值时，改用 `Any`（`any:box` / `any:downcast`）或 `(Dyn Trait)`（`dyn:box`）。
    - 自定义分类场景直接声明封闭名义 `defenum` / `defunion` 并配合穷尽 `match`。
- **退役运行时 `(eval expr)` 语法形式（对齐 Native / JS / WASM / WASI 编译后端）**：
  - `calcit.core/eval` 语法形式及对应运行时实现已物理移除。源码中继续调用 `(eval expr)` 或引用 `calcit.core/eval` 会在预处理期直接报阻断错误 `E_REMOVED_SYNTAX`（Native、JS、WASM、WASI 后端保持一致）。
  - 局部同名变量（如 `let ((eval 1)) eval`）、用户自定义函数/方法名以及引号字面量数据（如 `'eval`、`quote (eval 1)`）不受影响。
  - **保留能力**：CLI 调试子命令 `calcit eval`（先编译再执行一次性代码片段）以及编译期宏代码生成/反射原语（`defmacro`、`&data-to-code`、`&extract-code-into-edn`）完整保留。
  - **迁移方式**：将依赖运行时动态构造并求值代码的逻辑迁移至编译期 `defmacro`；交互式或脚本化验证一次性表达式使用 `calcit eval` CLI 子命令。
- **退役开放解析原语 `&try-parse-cirru-edn` / `&try-parse-json`**：
  - 内部开放解析原语 `&try-parse-cirru-edn` 与 `&try-parse-json`（均返回 `Result Dynamic String`）已在 `0.68.0` 中移除；继续调用会在预处理阶段直接报 `E_REMOVED_CORE_FUNCTION` 并提示迁移入口。
  - **迁移方式**：
    - Cirru EDN 解析改用封闭 ADT `edn:parse`（返回 `Result EdnValue String`）或类型驱动的 `try-parse-cirru-edn-as` / `parse-cirru-edn-as`（返回 `Result T String` / `T`）。
    - JSON 解析改用封闭 ADT `json:parse`（返回 `Result JsonValue String`），再结合 `try-decode-map-as` / `decode-map-as` 解码到目标名义类型。
    - `decode-map-as` / `try-decode-map-as` 在 Native/JS 上保留开放宿主与线缆输入边界；在 Perceus WASM/WASI 上严格限定封闭输入（`JsonValue`、`EdnValue`、`Map`、`List`），无动态回退。
- **`BufList<T>` 泛型参数化**：
  - `BufList` 类型从无参单态类型升级为带元素类型参数的 `BufList T`（不可变容器 `List T` 的可变追加对应物），`&buf-list:new` 返回 `BufList Never`（在首次 `&buf-list:push` / `&buf-list:concat` 写入或上下文期望类型处自动细化为 `BufList T`），`&buf-list:to-list` 返回精确的 `List T` 而非 `List Dynamic`。
  - **异构写入静态拒绝**：向同一个 `BufList` 写入不同元素类型（例如先 `&buf-list:push buf 1` 再 `&buf-list:push buf |x`，或向 `BufList Number` 调用 `&buf-list:concat buf ([] |x)`）会在编译期报 `E_FN_ARG_TYPE_MISMATCH`。
  - **迁移方式**：
    - 将函数签名与 `assert-type` 中的 `BufList` 更新为具体参数形式（例如 `BufList Number`、`BufList String` 或 `BufList T`）。
    - 若业务确实需要在同一个缓冲区收集多种类型，先定义闭合的 `defunion` 或 `defenum` 包装元素，再以 `BufList MyUnion` 写入与冻结。
    - 原先因 `&buf-list:to-list` 返回 `List Dynamic` 而添加的 `(:open :reflect)` 或后续收窄逻辑现在可直接移除。
- **不透明原生异步能力类型 `NativeAsyncCapability`**：
  - `ffi:task` 与 `ffi:response` 的参数类型从 `Dynamic` 收紧为不可由用户代码直接构造或反序列化的 `calcit.core/NativeAsyncCapability`；原生异步 dylib 入口 `&call-dylib-edn-fn` 与 `&try-call-dylib-edn-fn` 对应返回 `NativeAsyncCapability` 与 `Result NativeAsyncCapability String`，可直接安全传入 `ffi:task`。
- **格式化与展示边界收紧**：
  - `format-cirru` 与 `format-cirru-one-liner` 参数收紧至封闭的 `CirruNode`（`parse-cirru-list` 返回 `List CirruNode`），替代开放 `Dynamic` 列表。

### 新增能力与跨后端对齐

- **WASM / WASI 补齐（Wave 1 & Wave 2）**：移除 18 项 WASM 兼容排除项，并完整支持 `BufferByte` 混合联合装箱/拆箱与 `parse-cirru-list` / `CirruNode` lowering。
- **局部函数类型标注 `fn-type`**：新增语义更清晰的 `fn-type`（替代旧名 `hint-fn`），`calcit edit format` 会自动完成源码、示例与测试中的改写；旧名 `hint-fn` 短期兼容并给出非阻塞 `[W_LEGACY_SYNTAX]` 提示，计划在生态清零后的 `0.69.0` 物理退役。

## 0.66.0 正式版：诊断编码收敛、`:trap` / `:ambient-io` 策略、效果多态与 wasmCloud v2

升级时将 Calcit CLI 与 `@calcit/procs` 同步固定为 `0.66.0`（npm 正式渠道 `latest`）。本版本将诊断编码收敛至 99 个正交编码，新增面向无状态 WASI / 云原生组件的 `:feature-policy (:trap ...)` 与 `(:ambient-io ...)` 门禁，补齐高阶集合回调的效果多态与词法 `:js-ffi` 能力继承，将 wasmCloud 示例迁移至 wasmCloud v2 / Kubernetes `WorkloadDeployment`，并完成 Core IR 脱糖、类型关系引擎与测试套件的深度统一。

### 新增语言与工具链能力

- **新增 `:feature-policy (:trap :allow|:warn|:error)` 与 `(:ambient-io :allow|:warn|:error)` 云原生边界策略**：
  - `:trap`（默认 `:allow`）用于约束无状态 WASI / wasmCloud 组件或严格服务入口不依赖不可恢复运行时 trap；开启 `:trap :warn`（非阻断 `W_PREPROCESS`）或 `:trap :error`（阻断 `E_STATIC_CORE_BOUNDARY`）后，编译器会拦截 `raise`、`unreachable!`、`quit!`、`&list:nth`、`&enum:nth`、`option:unwrap`、`result:unwrap`、`&get-raw` 与 `.unwrap` 等易触发 trap 的调用（覆盖普通 `defn`、`defwasm-export` 与未标注 schema 的辅助函数；编译期 `defmacro` 不受影响）。
  - `:ambient-io`（默认 `:allow`）用于禁止入口直接访问环境隐式宿主 I/O（如直接文件/标准流/时钟/环境变量原语，引导通过显式 WIT 能力接口注入）；开启 `:ambient-io :warn`（`W_PREPROCESS`）或 `:ambient-io :error`（`E_STATIC_CORE_BOUNDARY`）可在编译期拦截。
  - 可通过 `calcit config set feature-policy.trap error` / `calcit config set feature-policy.ambient-io error` 配置；建议改用返回 `Result<T, E>` 或 `Option<T>` 的全函数及显式 WIT 能力导入。详见 [效果边界](../features/effects.md)。
- **高阶集合回调效果多态与词法 `:js-ffi` 能力继承**：
  - `foldl`、`sort`、`map` 等集合高阶函数在调用点特化时完整保留回调槽位的 `(:features :pass)` 效果多态传播，避免合法效果回调触发多余告警。
  - 嵌套回调与宏生成的局部定义自动继承外层函数的词法能力（如 `:js-ffi`），无需为每个内联回调重复标注 `:js-ffi`；传递性效果（`:state` / `:io`）仍由效果检查器独立追踪，不隐式放宽。
- **wasmCloud 示例迁移至 wasmCloud v2 / Kubernetes**：
  - [`examples/wasmcloud-messaging-kv/`](../../examples/wasmcloud-messaging-kv/) 与 [`examples/wasmcloud-http/`](../../examples/wasmcloud-http/) 均已从已弃用的 `wadm.yaml`（wasmCloud v1）迁移至 Kubernetes 原生 `k8s/workload.yaml`（`runtime.wasmcloud.dev/v1alpha1` `WorkloadDeployment`），并开启 `:feature-policy (:ambient-io :error) (:dynamic :error) (:global-state :error) (:trap :error)`。详见 [WASM Component 边界](../installation/wasm-component-boundary.md)。

### 破坏性变更与迁移（脚本与 CI 断言）

- **诊断编码收敛至 99 个正交编码（375 → 232 → 99）**：
  - 在 `0.65.0`（375 → 232）基础上继续合并重叠诊断码，全仓库源码诊断编码最终收敛为 **99** 个，按 **6** 大正交分类（`type`、`boundary`、`effect`、`syntax`、`backend`、`cli`）组织（详见 [诊断编码索引](../diagnostic-codes.md)）。
  - **迁移方式**：若自定义脚本、lint 工具或 CI 测试精确匹配已合并的细分诊断码（例如旧 `E_WASM_*` 子码统一收敛至 `E_WASM_TARGET` / `E_WASM_CAPABILITY`，旧结构体/枚举/联合类型子码收敛至 `E_STRUCT_CONTRACT` / `E_ENUM_CONTRACT` / `E_UNION_CONTRACT`），请对照 [诊断编码索引](../diagnostic-codes.md) 更新断言。

### 0.66.0 稳定化修复与编译器统一（含 rc.1–rc.4）

- **静态类型 `CallMethod` 不再误报 `[warn-dyn-method]`**（`rc.4`）：Native Typed IR 求值器在执行已静态确定接收者类型的 `CallMethod` 时不再触发动态方法查找告警。
- **Native 运行时允许不透明 `:external-object` 宿主 trait**（`rc.3`）：`value_matches_type_annotation` 正确接受不透明 `:external-object` 宿主 trait（如浏览器 DOM / Event 等外部对象类型注解）。
- **Core IR 脱糖保留二元数值 `&min`/`&max`**（`rc.2`）：JS 与 WASM 后端一致保留二元数值最值语义，并修复 `Never` 与 `AnyStruct` 接收者上的 `.empty?` 检查（`rc.1`）。
- **编译器管线与测试套件统一**：完成 `typed_ir/desugar.rs` 跨阶段统一（涵盖集合、HOF、WASI 与 `ToString` 门面脱糖）、`typed_ir_lint/` 与类型关系引擎精简；主仓库 75 个 Rust 集成测试二进制合并为 7 个主题测试套件（`cli_core`、`cli_types`、`cli_edit_fix`、`cli_query_docs`、`cli_js`、`cli_wasm`、`cli_wasi`），并引入 `calcit::test_support` 进程内辅助以加速本地与 CI 回归。

## 0.65.0 正式版：编译器深度精简与破坏性收敛

升级时将 Calcit CLI 与 `@calcit/procs` 同步固定为 `0.65.0`（npm 正式渠道 `latest`）。本版本完成 `0.64.0` 预告的破坏性收敛：物理移除动态深路径门面、`pairs-map`、用户侧 `try`、`apply`、用户侧变长参数 `& args`、`nil->option` 及 `with-type-slot`，将 `defmacro` 编译期文件读取升级为阻断错误 `E_MACRO_IMPURE_READ_FILE`，退役历史过渡 CLI 开关（`--skip-arity-check`、`js --typed-ir`、`wasm`/`wasi --perceus`）并将诊断编码从 375 个收敛至 232 个；同时新增 `Associable` / `Dissociable` 关联类型 Trait 与 `--root-cause-only` 批量检查模式，完成 `TypeSlot` / `TypedProgram` 边界与编译器各核心模块的深度模块化精简，并在 103 个活跃生态仓库全量回归中通过验证。

### 0.65.0 稳定化修复

- **支持 `include-text` / `include-bytes` 读取由 `caps` 符号链接挂载的 `.calcit/modules/<pkg>/` 模块根目录内容**：当依赖模块以符号链接形式挂载在 `.calcit/modules/<pkg>/` 下时，编译期内容内嵌会沿解析后的真实模块根目录执行路径边界校验，避免合法模块内静态资源读取被误拒。
- **修复 Typed-IR JS 后端动态键 `&struct:assoc` / `&struct:with` / `&struct:get` 与 `query def` `expect_trap` 序列化**：当结构体字段键在编译期为动态变量时，Typed-IR 完整保留键表达式并生成对应的运行时动态字段访问/更新代码；同时 `calcit query def` 在 JSON/EDN 输出中正确保留测试条目的 `expect_trap` 字段。
- **修复 `defunion` `match` 的上下文类型传播与局部绑定保留**：在 `defunion` `match` 展开路径透传 `MacroSourcePhase` 与 `expected_type` 并保留预推导局部绑定类型，消除空 Map 累加器占位符泄露与分支上下文类型丢失问题。

### 破坏性变更与迁移

- **物理移除动态深路径门面 `get-in`、`assoc-in`、`update-in`、`dissoc-in`、`contains-in?` 与 `pairs-map`（含 `.get-in` / `.pairs-map` 方法形式）**：
  - 上述在 `0.64.0` 标记弃用的标准库函数已从 `calcit.core` 中移除，同时删除编译器内部 `path_lowering.rs` 及 JS/WASM 对应运行时代码（`{,}` 宏改为直接展开至 `&{}`）。
  - 继续调用上述函数会在预处理期直接报 `E_REMOVED_CORE_FUNCTION`（提示 `0.65.0` 移除与迁移路径）；继续调用 `.get-in`（`Map`/`List`）或 `.pairs-map`（`List`）方法会报 `E_REMOVED_SYNTAX`。
  - 原 `W_DEPRECATED_CORE_CALL` 警告与 `E_STRUCT_PATH_OPERATION` 诊断一并退役。
  - **迁移方式**：
    - 固定字段业务数据定义名义 `defstruct`，读取使用 `(:field value)`，更新使用 `.with` / `try-struct-assoc`，可选字段使用 `Option<T>`；
    - 嵌套 `Map<K, V>` / `List<T>` 改用显式 `.get` / `.contains-key?` / `match` 链与带类型的递归更新函数（`.assoc` / `.dissoc`）；
    - `pairs-map` 改用带类型的 `foldl` + `.assoc`（例如从空 `Map<K, V>` 出发折叠 `List<Tuple<K, V>>`）或 `&list:to-map`。
- **退役用户侧 `try`、物理移除 `calcit.core/apply` 并禁止用户侧 `defn`/`fn` 变长参数 `& args`**：
  - **用户侧 `try` 升级为编译期错误 `E_REMOVED_SYNTAX`**（原 `W_DEPRECATED_TRY` 退役）：在 `calcit.core`、`calcit.test` 与 definition `:tests` 之外的用户命名空间中调用 `try` 会直接阻断编译。`try-js`（`:features :js-ffi` 下的 JS 宿主异常捕获）与 `:expect-trap`（测试 runner trap 断言）保持完整可用。
  - **物理移除 `calcit.core/apply`**（原 `W_DEPRECATED_DYNAMIC_APPLY` 退役）：`apply` 已从 `calcit.core` 与编译器/JS/WASM 特殊处理路径中移除，继续调用在预处理期报 `E_REMOVED_CORE_FUNCTION`（核心 `loop`/`defimpl`/`deftrait` 宏内部改用直接调用或 `&list:concat &`）。
  - **用户侧 `defn` / `fn` 变长参数 `& args` 升级为编译期错误 `E_REMOVED_SYNTAX`**（原 `W_DEPRECATED_USER_VARIADIC` 退役）：在 `calcit.core` / `calcit.internal` 之外的普通函数（含匿名 `fn` 与 `defimpl` 方法）中声明 `& args` 会阻断编译；`defmacro` 的 `& args` 与标准库内建变长原语（如 `str`、`+`、`&+`）不受影响。
  - **迁移方式**：
    - 业务可恢复错误改用 `Result<T, E>` 配合 `let?` / `match`；JS 宿主异常捕获改用 `try-js`（配合 `:features :js-ffi`）；预期运行时 trap 断言改用 definition `:tests` 与 `:expect-trap`；
    - 动态 `apply` 与用户侧 `& args` 改用直接调用、显式 `List<T>` 参数或尾部 `Option<T>` 可选参数省略。
- **将 `defmacro` 编译期文件读取提示 `W_MACRO_IMPURE_READ_FILE` 升级为阻断错误 `E_MACRO_IMPURE_READ_FILE`**：
  - 在非 `calcit.core` / `calcit.internal` 的 `defmacro` 编译期执行体中，调用 `read-file`、`fs-path:read-text` 或 `fs-path:read-bytes`（含 `.read-text` / `.read-bytes` 方法形式以及 `quasiquote` 内的 `~` / `~@` 反引用表达式）现在会在预处理期直接报阻断错误 `E_MACRO_IMPURE_READ_FILE`；原 `0.64.x` 非阻断提示 `W_MACRO_IMPURE_READ_FILE` 同步退役。`quote` / `quasiquote` 生成的运行期模板代码不受影响。
  - **迁移方式**：将宏体内的静态文件读取迁移至编译期受控特殊形式 `include-text`（返回静态 `String`）或 `include-bytes`（返回静态 `Buffer`）；需要在运行期动态读取文件的逻辑保留在 `quasiquote` 模板或普通运行期函数中。
- **物理移除 `calcit.core/nil->option` 并收敛 `Nullable` 为单一 JS 宿主 `JsNullish<T>` 表示**：
  - `nil->option` 已从 `calcit.core` 及编译器/JS/WASM 特殊处理路径中物理移除；继续调用或引用 `nil->option` 在预处理期直接报 `E_REMOVED_CORE_FUNCTION`（提示 `0.65.0` 移除与迁移路径）。
  - 编译器内部退役旧隐式 `nil` 推导分支表示 `NullableOrigin::Inferred`，`CalcitTypeAnnotation::Nullable` 收敛为单一的 JS 宿主可空边界类型 `JsNullish<T>`。
  - **迁移方式**：Calcit 内部缺失值直接构造 `Some` / `None`（`Option<T>`）；JS FFI 可空宿主边界使用 `js-nullish->option`（配合 `:features :js-ffi`）。
- **物理移除遗留词法形式 `with-type-slot` 与局部覆盖栈（保留 `deftype-slot` 与入口级 `:type-slots`）**：
  - `with-type-slot` 已从 `calcit.core` 与编译器预处理/运行时路径中物理移除，原 `E_WITH_TYPE_SLOT_BINDING` 诊断与词法 `type_slot_overrides` 覆盖栈一并退役；继续调用 `with-type-slot` 在预处理期直接报 `E_REMOVED_CORE_FUNCTION`（提示 `0.65.0` 移除与迁移路径）。
  - `deftype-slot` 声明与 entry 级 `:type-slots` 配置保持完整可用，并在 `TypedProgram` 边界提前完成解析。
  - **迁移方式**：移除函数体外的 `(with-type-slot (:slot-name Type) ...)` 包装，改为通过 `calcit config set-type-slot :slot-name ns/Type` 在对应 entry 的 `:type-slots` 中绑定名义类型。
- **退役历史过渡 CLI 开关（`--skip-arity-check`、`js --typed-ir`、`wasm`/`wasi --perceus`）**：
  - Typed Core IR 已是默认且唯一的 JS 后端，Perceus RC 已是默认且唯一的 WASM/WASI 后端；顶层 `--skip-arity-check`、`calcit <entry> js --typed-ir` 以及 `calcit <entry> wasm|wasi --perceus` 兼容别名已物理移除，传入时 CLI 会直接报未知参数错误。
  - **迁移方式**：从构建脚本与 CI 配置中删除 `--skip-arity-check`、`--typed-ir` 与 `--perceus`，直接调用 `calcit <entry> js`、`calcit <entry> wasm` 与 `calcit <entry> wasi`。
- **诊断编码三阶段收敛（375 → 232）**：
  - 将 143 个重叠或单一场景的诊断编码归并至 6 分类核心诊断集，总诊断编码从 375 个精简至 **232** 个（详见 [诊断编码索引](../diagnostic-codes.md)）。
  - **迁移方式**：若自定义脚本或测试断言按旧诊断码精确匹配，请按 [诊断编码索引](../diagnostic-codes.md) 更新至收敛后的规范编码。

### 新增语言、工具链与运行时能力

- **新增 `Associable` / `Dissociable` 关联类型 Trait 并收敛 `assoc` / `dissoc` 门面契约**：
  - 标准库新增 `Associable`（`(:types Key Value)`）与 `Dissociable`（`(:types Key)`）内建关联类型 Trait，并统一 `assoc` / `dissoc` 集合门面，支持自定义名义类型实现与 `:where` 约束泛型复用。
- **新增 `--root-cause-only` 批量检查模式**：
  - `calcit <entry> --check-only --keep-going --root-cause-only`（或配合 `--all-defs`）可在批量诊断时过滤级联下游错误，优先聚焦根因诊断并降低大型迁移排障噪音。
- **类型推导增强**：
  - 支持多参数泛型类型的对称 `Never` 合并推导，以及泛型构造器在参数顺序无关调用中的上下文类型传播。

## 0.64.0 正式版：Trait 关联类型集合体系、严格 `nil` 与纯宏边界、编译期内容内嵌与离线文档

升级时将 Calcit CLI 与 `@calcit/procs` 一起固定为 `0.64.2`（npm 正式渠道 `latest`）。本版本在用户代码中进一步收紧 `nil` 用法、移除裸 `::` / `?{}` / 动态 `%{}` 构造并将 `foldr-shortcut` 收口至具名 `ControlFlow<U>`（标准库待迁移 Dynamic 位置清零），落地 Trait 关联类型并完成 `Sequence` / `Lookup` / `Iterable` / `Filterable` / `Searchable` / `Updatable` 核心集合门面收敛，新增编译期受控内容内嵌（`include-text` / `include-bytes`）、纯宏边界与展开缓存、二进制内嵌离线版本化文档（`calcit docs`）以及 WASM Component 受控 WIT `resource` 句柄支持，同时补齐动态深路径门面 / `pairs-map` / `try` / 用户侧变长参数的弃用提示，并统一单次发射诊断、6 分类诊断体系与 `--check-only` 目标感知校验。

### 0.64.2 补丁修复

- **修复泛型内建函数与泛型函数实例化时 `Dynamic` 集合参数退化为 `:never` 的回退**：在 `typed-ir` 泛型调用推导中保留 `Dynamic` 集合元素类型，避免合法动态集合调用错误触发 `:never` 冲突。
- **修复泛型高阶函数（如 `filter-map-kv`）回调参数特化丢失的问题**：在收窄高阶函数回调实参时正确保留泛型类型参数绑定，消除错误的类型不匹配诊断。
- **修复含多个旧 `:schema Nil` 定义的项目在渐进 `calcit edit` 保存时被提前拒绝的问题**：使用源码编辑工具逐个迁移遗留 `Nil` schema 时，允许保存尚未全部迁移完成的中间快照状态。

### 0.64.1 补丁修复

- **修复 `--check-only` 与 Typed JS 代码生成中不可达定义的 FFI 导入误报**：当不可达定义引用了被省略的 FFI 导出时，不再误报省略导入错误。
- **允许源码工具打开含旧 `:schema Nil` 的 Snapshot 以便迁移**：`calcit query` / `edit` / `tree` / `cursor` / `config` 现在可以加载包含遗留 `:schema Nil` 的旧项目快照以执行结构化检查与迁移，同时编译与类型检查路径继续严格报告 `E_NIL_LITERAL_FORBIDDEN`。
- **新增轻量泛型关联类型（GAT）与 `calcit.core/Mappable` 门面**：支持在 `deftrait` 中声明带类型参数的关联类型（`(:types Item (Mapped B))`），并引入 `calcit.core/Mappable` 收敛 `map` 契约，支持同构 `Tuple` 映射后的长度保持。

### 破坏性变更与迁移

- **禁止用户代码中的 `Nil` / `:nil` 类型注解**（Snapshot 加载与预处理直接报 `E_NIL_LITERAL_FORBIDDEN`）：
  - 在非 `calcit.core` 命名空间的 `:schema`、`deftype`、`defstruct` 字段、`defenum` 负载、`defunion` 成员、`deftrait` 方法、`assert-type`、`unsafe-coerce`、`fn-type`、函数内联返回类型与解码目标类型中不再允许书写 `Nil` 或 `:nil`；数据字面量 `:nil`（`Tag`）与 `defenum` 变体名不受影响。
  - **迁移方式**：缺失值统一使用 `Option<T>`，无返回值统一使用 `Unit`，JS `null`/`undefined` 边界使用 `JsNullish<T>`。
- **禁止普通用户表达式中的裸 `nil` 字面量**（预处理直接报 `E_NIL_LITERAL_FORBIDDEN`）：
  - 在非 `calcit.core` 命名空间中，普通表达式（`let` 绑定、`if` 分支、函数返回值、集合元素或函数实参）不再允许直接写裸 `nil` 字面量；仅在显式标注 `:features :js-ffi`、`(:open :host)` 或 `(:open :reflect)` 的边界函数内（以及 `quote nil` 与 `calcit.core` 内部）保留。
  - **迁移方式**：缺失值改用 `None`（`Option :none`），无返回值改用 `&unit`（`Unit`）；确属 JS/宿主互操作或反射边界的函数请标注 `:features :js-ffi`、`(:open :host)` 或 `(:open :reflect)`。
- **限制普通用户代码中的 `nil->option` 桥接调用**（预处理直接报 `E_LEGACY_NIL_USAGE`）：
  - 在普通用户代码中不再允许直接调用 `nil->option`；仅在显式标注 `:features :js-ffi`、`(:open :host)`、`(:open :decode)` 或 `(:open :reflect)` 的边界函数内保留。
  - **迁移方式**：Calcit 内部缺失值直接构造 `Some` / `None`（`Option<T>`）；JS FFI 边界优先改用 `js-nullish->option`（配合 `:features :js-ffi`）。
- **`foldr-shortcut` 回调契约收敛为具名 `ControlFlow<U>`**（不再接受 `:: Bool acc` 匿名枚举，标准库待迁移 Dynamic 位置清零）：
  - `calcit.core/foldr-shortcut` 改为纯 Calcit 泛型定义，签名收敛为 `Fn (List T) U U (Fn U T (-> (ControlFlow U)) (:features :pass)) (-> U)`；`docs/core-dynamic-classification.md` 待迁移位置由此降至 **0**（`migrate: 0`）。
  - **迁移方式**：将 reducer 中的 `(:: true value)` 改为 `(ControlFlow :break value)`，将 `(:: false next)` 改为 `(ControlFlow :continue next)`；耗尽列表时仍返回第三个参数 `default-value`。
- **用户代码禁止裸 `::`、动态 `%{}` 与 `?{}` 构造**（预处理直接报 `E_LEGACY_SYNTAX`）：
  - 在内置 `calcit.core` / `calcit.internal` 之外的用户命名空间中，禁止直接调用裸 `::`（匿名枚举构造）、非具名/动态原型 `%{}`（如 `%{} proto (:x 1)` 或 `%{} _`）以及 `?{}` 匿名结构体构造；Snapshot 存储格式中的 `%{} 'CodeEntry` 等 EDN 记录字面量不受影响。
  - **迁移方式**：
    - 裸 `::` 构造改用顶层 `defenum` 直接构造器（如 `Result :ok value`、`Some x`、`MyEnum :tag payload`）；
    - 已知 `defstruct` 上的 `%{} Struct (:field value)` 可运行 `calcit fix --rule named-struct-constructor-v1 --apply` 或改写为 `Struct :field value`；
    - 动态原型 `%{} proto (...)`、`%{} _` 与 `?{}` 改用顶层 `defstruct` 直接构造器或 `Map`。
- **收紧 `defmacro` 编译期纯度边界与宏展开来源诊断（`E_MACRO_CAPABILITY` / `W_MACRO_IMPURE_READ_FILE`）**：
  - 在非 `calcit.core` / `calcit.internal` 的 `defmacro` 编译期执行体中，调用宿主写入、环境/时钟/随机源、标准输入、进程退出、全局可变状态修改或 JS/Native FFI（`write-file`、`fs-path:write-text!`、`fs-path:write-bytes!`、`quit!`、`get-env`、`unix-time-ms`、`monotonic-time-ms`、`secure-random-bytes`、`read-stdin-text`、`reset!`、`swap!`、`defref` 等，含 `quasiquote` 内 `~` / `~@` 反引用表达式）现在会在预处理期直接报 `E_MACRO_CAPABILITY`；`quote` / `quasiquote` 生成的运行期模板代码不受影响。
  - 在 `defmacro` 编译期执行体中调用 `read-file`、`fs-path:read-text` 或 `fs-path:read-bytes` 会输出非阻断迁移提示 `W_MACRO_IMPURE_READ_FILE`，引导改用编译期 `include-text` / `include-bytes`。
  - 用户宏展开后的代码在类型检查或预处理阶段报错时，诊断会自动附带 `expanded from macro \`<ns>/<macro>\` at <call-site>` 来源信息。
  - **迁移方式**：将宏体中的副作用操作移入 `quasiquote` 生成的运行期代码，并将宏体内的静态文件读取迁移至 `include-text` / `include-bytes`。

### 弃用提示（计划 0.65.0 移除）

- **弃用动态深路径门面 `assoc-in`、`update-in`、`get-in`、`dissoc-in` 与 `pairs-map`**（非阻断提示 `W_DEPRECATED_CORE_CALL`，同步标记 `:deprecated`，计划 `0.65.0` 移除）：
  - 在用户代码调用上述 `calcit.core` 函数（包含 `.get-in` 与 `.pairs-map` 方法形式）时输出 `W_DEPRECATED_CORE_CALL`，`calcit analyze weak-types --only deprecated-call` 也会统一列出所有命中点。
  - **迁移方式**：
    - 固定字段业务数据优先定义名义 `defstruct`，读取使用 `(:field value)` / `value.:field`，更新使用 `.with` / `try-struct-assoc`，可选字段使用 `Option<T>`；
    - 嵌套 `Map<K, V>` / `List<T>` 改用显式 `.get` / `match` 链或带类型的递归更新函数（`.assoc` / `.dissoc`）；
    - `pairs-map` 改用带类型的 `foldl` + `.assoc`（例如从空 `Map<K, V>` 出发折叠 `List<Tuple<K, V>>`）。
- **弃用用户侧 `defn`/`fn` 变长参数 `& args` 与动态 `calcit.core/apply`**（非阻断提示 `W_DEPRECATED_USER_VARIADIC` / `W_DEPRECATED_DYNAMIC_APPLY`，`apply` 同步标记 `:deprecated`，计划 `0.65.0` 移除）：
  - 在 `calcit.core` / `calcit.internal` 之外的用户代码中，`defn` / `fn` 参数表包含 `& args` 会提示 `W_DEPRECATED_USER_VARIADIC`，调用 `calcit.core/apply` 会提示 `W_DEPRECATED_DYNAMIC_APPLY`。
  - **`defmacro` 变长 `& args` 不受影响**：宏展开所需的 `& args` 继续完全支持，`calcit.core` / `calcit.internal` 内部实现也不受影响。
  - **迁移方式**：将可变实参改为显式 `List<T>` 参数，或改用已统一支持的尾部 `Option<T>` 参数省略（直接调用函数并省略尾部可选参数）。
- **收紧遗留 `try` 语法与迁移提示（`W_DEPRECATED_TRY` / `E_STATIC_CORE_BOUNDARY` / `E_WASM_UNSUPPORTED_TRY`）**：
  - `--static-core` 与 WASM/WASI 目标（`calcit wasm` / `calcit wasi`）继续在编译期直接拒绝 `try`，并在诊断中明确指引迁移至 `Result<T, E>` + `let?` / `match`（业务可恢复错误）与 `:expect-trap`（trap 测试）。
  - 默认模式（非 `calcit.core`、`calcit.test` 及 definition `:tests` 表达式）中遇到 `try` 时新增非阻断迁移提示 `W_DEPRECATED_TRY`，提示按场景迁移至 `Result<T, E>` + `let?` / `match`（业务错误）、`try-js`（JS 宿主异常）或 `:expect-trap`（trap 测试）。

### 新增语言、工具链与运行时能力

- **Trait 关联类型与核心集合门面体系（`Sequence` / `Lookup` / `Iterable` / `Filterable` / `Searchable` / `Updatable`）**：
  - `deftrait` 支持 `(:types Item ...)` 声明关联类型并在方法签名中使用 `Self::Item`；`defimpl` 通过 `(:types (Item ConcreteType) ...)` 绑定实现类型（缺失报 `E_INVALID_TRAIT_SCHEMA`，未声明或非法投影报 `E_INVALID_TRAIT_SCHEMA`）；`:where`-bounded 泛型函数支持 `T::Item` 投影并在 Native、Typed-IR JS 与 Perceus WASM 上完成静态解析与单态化。
  - 标准库新增六个内建关联类型 Trait 并收敛对应集合门面契约，支持自定义 `defstruct` / `defenum` 实现：
    - `Sequence`（`(:types Item)`，方法 `.first` / `.last` / `.nth`）：收敛 `first` / `last` / `nth`；
    - `Lookup`（`(:types Key Value)`，方法 `.get`）：为 `List` / `String` / `Map` / `Enum` 提供统一查询并收敛 `get`；
    - `Iterable`（`(:types Item)`，方法 `.any?` / `.every?` / `.each`）：收敛 `any?` / `every?` / `each`；
    - `Filterable`（`(:types Item Output)`，方法 `.filter`）：收敛 `filter`；
    - `Searchable`（`(:types Member)`，方法 `.includes?`）：收敛 `includes?`；
    - `Updatable`（`(:types Key Value)`，方法 `.update`）：收敛 `update`。
  - **迁移提示**：原先向上述门面传入未收窄 `Dynamic` 接收者的代码在严格模式下会报 `E_GENERIC_WHERE_BOUND_MISMATCH`，请先收窄接收者类型，或将调用函数改写为带对应 `:where` 约束的泛型函数。详见 [Traits 文档](../features/traits.md)。
- **编译期受控内容内嵌（`include-text` 与 `include-bytes`）**：
  - 新增编译期特殊形式 `(include-text |relative/path.txt)`（展开为静态 `String`）与 `(include-bytes |relative/path.bin)`（展开为静态 `Buffer`），强制要求静态字符串字面量路径并拒绝绝对路径及 `..`/符号链接逃逸项目根目录（`E_INCLUDE_PATH_INVALID` / `E_INCLUDE_FILE_READ`），跨 Native / Typed Core JS / Perceus WASM 零运行期文件 IO 并由 watch 模式跟踪失效。
- **确定性纯宏展开缓存与收紧 `MacroSignature` 调用点校验**：
  - 单次编译与 watch 模式下对纯 `defmacro`（无 `:capabilities`、未使用 `gensym`/`read-file`/日志）启用跨调用点展开缓存并自动重定位调用点符号，含 `gensym` 或文件读取的宏自动旁路以保持卫生性，程序定义重载/变更时自动清空缓存。
  - 在执行宏体前于调用点统一校验 `MacroSignature` 与 `defmacro` 参数表实参数量与 `Syntax` 形状（`E_MACRO_INPUT_ARITY` / `E_MACRO_INPUT_SYNTAX` / `E_MACRO_INPUT_EXPR_TYPE`），并为宏体求值与展开契约错误补充宏溯源与调用点位置；同时补齐宏辅助函数调用 `fs-path:*` 与 `secure-random-bytes` 的编译期能力门禁。
- **二进制内嵌离线版本化文档（`calcit docs`）**：
  - 将版本化手册语料库直接编译进 `calcit` 二进制，通过 `calcit docs` 可在完全离线环境下浏览目录、阅读指南与全文检索，始终与当前二进制版本一致。
- **WASM Component 受控 WIT `resource` 句柄与 WasmCloud 命名接口加固**：
  - 在 WASM Component 边界支持受控的 WIT `resource` 句柄类型 `own<T>` 与 `borrow<T>`，补齐 Component Canonical ABI 资源句柄传递与校验能力。
  - 在命名 WIT `interface` 导出路径补齐同名导出冲突校验（`E_COMPONENT_IR_CONTRACT`），并补充无状态纯 Calcit wasmCloud + `wadm.yaml` 端到端示例 [`examples/wasmcloud-messaging-kv/`](../../examples/wasmcloud-messaging-kv/)（结合 `wasmcloud:messaging/handler@0.2.0` 与 `wasi:keyvalue/store@0.2.0-draft` 受控 `resource bucket` 句柄）与 Wasmtime/`wash app validate` 回归。详见 [WASM Component 边界文档](../installation/wasm-component-boundary.md)。
- **单次发射诊断、6 分类诊断体系与 `--check-only` 目标感知校验**：
  - 消除预处理与类型检查双阶段对 `W_MACRO_IMPURE_READ_FILE`、`E_LEGACY_NIL_USAGE` 等诊断的重复发射，确保同一位置只报一次诊断；并确立 6 分类诊断编码体系。
  - 在 `--check-only` 路径统一接入目标感知的 `TypedProgram` 与 `CoreLint` 校验，提前在检查阶段暴露后端与 IR 契约问题。
- **策略加固、运行时修复与元数据对齐**：
  - `:feature-policy (:global-state :allow|:warn|:error)`（`W_GLOBAL_STATE_POLICY` / `E_GLOBAL_STATE_POLICY`）补齐未写 `Fn` schema 的 `defn` / `defwasm-export` 以及顶层 `def` 初始化表达式检查；函数内部通过 `ref` 创建的局部可变引用仍不受影响。
  - 修复 Native `TypedProgram` 高阶回调回退中 `decode-map-as` / `encode-map-as` / `parse-cirru-edn-as` 等编解码原语丢失 `DataShapeGraph` 句柄的问题。
  - 同步刷新编译进二进制的 `calcit docs` 内嵌文档与 `crates/calcit-core/cirru/calcit-core.cirru` 中的 `:doc`、`:examples` 及查询元数据，确保与 `0.64.0` 正式版契约一致。

## 0.63.0 正式版：Native 默认 `TypedProgram` 执行、Perceus WASM 原生数值 lowering 与遗留动态特性清理

升级时将 Calcit CLI 与 `@calcit/procs` 一起固定为 `0.63.0`（npm 正式渠道 `latest`）。本版本将 Static Core 程序的 Native 默认执行切换至 `TypedProgram` 求值路径，在 Perceus WASM 后端为固定宽度整数与单精度浮点提供原生数值指令 lowering，物理移除 `0.62.0` 已通过 `W_DEPRECATED_LEGACY_DYNAMIC` 预告的遗留动态特性与匿名枚举类型注解（并同步移除 `W_DEPRECATED_LEGACY_DYNAMIC` 过渡警告），同时完成类型系统/JS 后端修复与文档、标准库元数据全量刷新：

### 破坏性移除与迁移

- **移除遗留 `defrecord` 解析兼容**（snippet 加载直接报错，Snapshot 预处理报 `E_REMOVED_CORE_FUNCTION` 并提示迁移方式）：
  - 彻底移除解析器与诊断扫描中对旧 `defrecord` 声明头的兼容接收；名义结构体统一使用 `defstruct`。
  - **迁移方式**：将所有 `defrecord` 替换为 `defstruct` 并运行 `calcit <snapshot> --check-only --all-defs` 验证。
- **移除 `add-watch!` 与 `remove-watch!`**（预处理直接报 `E_REMOVED_CORE_FUNCTION` 并提示迁移方式）：
  - `Ref` 不再持有隐式 watcher 回调表；`reset!` / `swap!` 仅更新引用值本身，与无环 Perceus RC 内存模型保持一致。
  - **迁移方式**：将隐式 watcher 改写为显式状态更新/分派函数（例如 `dispatch!` 或 `update-store!`），在调用 `reset!` / `swap!` 后显式调用纯投影或更新回调，然后运行 `calcit <snapshot> --check-only --all-defs` 与 `calcit <snapshot> test --require-match` 验证。
- **移除 Map / 动态接收者上的后缀 `.:field` 键访问简写**（预处理直接报 `E_REMOVED_SYNTAX` 并提示迁移方式）：
  - 名义 `defstruct` 字段读取（`ev.:field` / `(:field ev)`）与 `defexternal` 外部对象属性读取保持不变；仅移除在普通 `Map` 或未定型动态值上使用 `m.:field` 返回 `V | nil` 的隐式简写。
  - **迁移方式**：
    - 对 `Map` 改用显式返回 `Option<V>` 的 `(.get m :field)`（或 `get m :field`），再通过 `match` / `if-let` / `.unwrap-or` 处理缺失值；
    - 对固定字段集合的业务数据，定义名义 `defstruct` 后继续使用 `(:field value)` 或 `value.:field`。
- **移除 `(:open :cache)` 开放边界理由**（schema 解析与校验直接报 `E_REMOVED_SYNTAX` 并提示迁移方式）：
  - 自 `0.62.0` 将 `E_SCHEMA_DEF_MISMATCH`（`RefSafe` 无环校验）按目标后端作用域限定在 `calcit wasm`、`calcit wasi` 与 `--static-core` 后，默认 Native 与 Browser JS 目标已允许具名 `Ref<T>` 持有闭包、`Any` 或 `(Dyn Trait)`，不再需要 `(:open :cache)` 豁免。
  - **迁移方式**：
    - Native / Browser JS 目标上的 `Ref` 直接移除 `(:open :cache)`，改用具体 `Ref <Type>`（或 `Ref (Map Tag Any)` / `Ref (Dyn Trait)`）；确需显式宿主开放边界的 `Ref` 可改用 `(:open :host)`；
    - WASM / WASI 与 `--static-core` 目标上的 `Ref` 改用无环 `RefSafe` 负载（标量、`String`、`Buffer`、`List`、`Set`、`Map`、`Tuple`、`Option`、`Result` 或无环名义 `Struct`/`Enum`）；
    - 函数签名上的 `(:open :cache)` 迁移为封闭 `Any`（`any:box`/`any:downcast`）、`(Dyn Trait)`、具体名义类型，或按实际边界改为 `(:open :decode)` / `(:open :reflect)` / `(:open :host)`。
- **禁止函数体或局部表达式内的非顶层名义类型声明**（预处理直接报 `E_STATIC_CORE_BOUNDARY`）：
  - 不再允许在 `defn`、`fn`、`let` 等非顶层位置内联声明 `defstruct`、`defenum`、`defunion` 或 `impl-traits`。
  - **迁移方式**：将局部 `defstruct` / `defenum` / `defunion` 提升到命名空间顶层，并将 trait 实现声明为顶层 `defimpl` 配合 `(:impls ...)`。
- **移除 `AnyEnum` 与裸 `Enum`（`CalcitTypeAnnotation::AnonymousEnum`）类型注解及 `:where (T AnyEnum)` 族约束**（类型解析与 schema 校验直接报 `E_REMOVED_SYNTAX`）：
  - 类型系统不再提供开放匿名枚举类型 `AnyEnum` / 裸 `Enum` / `:enum` / `:tuple`；核心内部运行时低层构造 `::` 仅保留给 `calcit.core` 内部实现与目标参数静态声明为具名 `defenum` 时的自动名义化，不再暴露为公共类型家族。
  - **迁移方式**：
    - 具名枚举值与变体合同统一改用顶层 `defenum`、`defunion`、`Option<T>` 或 `Result<T, E>`；
    - 需要对多种枚举统一操作的泛型函数，改用 `:generics T` 配合具体 trait `:where` 约束（如 `Countable`、`ContainsIndex`、`Eq`、`Debug`）；
    - 确需跨任意枚举做底层反射的内部边界，改用显式 `(:open :reflect)` 配合 `Dynamic`。
  - **不新增内置自动改写说明**：按照收敛准则，选择具体 `RefSafe` 负载类型、宿主边界、顶层名义定义名称或 trait 约束属于业务与架构决策，不新增逐个场景的内置 `calcit fix` 规则；请先运行 `calcit <snapshot> --check-only --all-defs` 定位所有报错点，再通过 `calcit edit` / `calcit tree` 事务完成迁移并复检。

### 运行时、后端、类型系统与文档改进

- **Native 默认 `TypedProgram` 执行路径**：
  - 默认 Native 执行（`calcit <entry>`、`calcit eval`、`calcit test`）现已对通过 Static-Core 审计、优化与 `CoreLint` 的程序默认走 `TypedProgram` / `TypedIrEvaluator` 路径，`calcit.core` 全部 `:tests` 与标准解释器 100% 对齐；包含开放动态（`Dynamic`）或宿主边界的程序在执行任何副作用前透明回退到遗留 AST 解释器。
  - `--strict-typed-ir` 与 `CALCIT_NATIVE_TYPED_IR=1` 仍保留严格模式（遇到非静态核心特性时以 `E_NATIVE_TYPED_IR` / `E_NATIVE_TYPED_IR_UNSUPPORTED` 直接失败）；需要调试或二分排查时可设置 `CALCIT_NATIVE_TYPED_IR=0` 显式关闭 Native Typed-IR 路径。
- **Perceus WASM 原生 `i32`/`i64`/`f32` 数值 lowering**：
  - `Int32`、`UInt32`、`Int64`、`UInt64`、`Float32` 的算术、比较以及 `let`/`loop`/`recur` 绑定，以及四种整数类型的位运算与余数直接生成原生 WASM `i32`/`i64`/`f32` 指令，在内部原生计算中保留超过 `2^53` 的 `Int64`/`UInt64` 精度并避免堆装箱分配（Component 边界输入超过 `2^53 - 1` 的宽整数仍会按契约触发 trap；`Float32` 余数沿用 `f64` 检查路径，非整数操作数或绝对值 `>= 2^53` 时会触发 trap）。
- **类型推导与跨后端缺陷修复**：
  - 修复 `TypedIR` 中递归 `EdnValue` 嵌套 `defunion` 变体负载保留以及期望的 `Map`/集合字面量类型向下传播。
  - 修复 `(:open :decode)` 泛型函数中对 `TypeVar` 使用 `enum?` 时的条件收窄缺失。
  - Typed Core JS 统一通过 `globalThis` 限定 `js/<global>` 引用，避免局部绑定名与 JS 运行时全局对象重名时触发遮蔽或 TDZ（Temporal Dead Zone）错误。
  - 合并核心纯度表、效果标签与内置原语契约，并改为由元数据自动推导 WASM eta-expansion 条件与统一内置原语表，清理历史硬编码。
- **内嵌 Agent 契约与标准库元数据全量更新**：
  - 刷新编译进二进制的 `calcit docs` / `CalcitAgent.md` 内嵌文档与 `calcit-core.cirru` 中的 `:doc`、`:examples` 及特殊内置查询元数据（`calcit.core` 381/381 与 `calcit.test` 7/7 示例校验全部通过）。
  - 仓库文档（核心规范、类型指南、特性、运行与安装手册）已同步至 `0.63.0` 契约；如本地通过 `~/.config/calcit/docs` 查阅离线指南，升级二进制后请同步更新至对应版本。

## 0.62.0 正式版：Typed Core JS、Perceus WASM/WASI 唯一后端与静态核心健全性收口

升级时将 Calcit CLI 与 `@calcit/procs` 一起固定为 `0.62.0`（npm 正式渠道 `latest`）。`0.62.0` 正式版汇总并稳定了 `0.62.0-alpha.*` 与 `0.62.0-rc.*` 周期的全部核心变更，并补充了最终的类型系统与 Perceus IR 清理：

- **Typed Core JS 默认落地与跨端编解码 / FFI 契约统一**：
  - Typed Core JS 成为默认 JS 代码生成管线；补齐 npm 默认导出函数的 `js-cast` / `try-js-cast` 调用合同、`try-js` / `js-value:as-*` 受检 JS FFI 边界，以及 Native `(:open :decode)` 边界（`try-struct->map`、`&try-call-dylib-edn` / `&try-call-dylib-edn-fn`）。
  - 统一 `try-decode-map-as` / `decode-map-as` 对 `Option` 位置 `nil` 的解码语义与 `try-parse-cirru-edn-as` 的名义 Struct 校验，并修复嵌套未限定类型名解析与 JS 联合键解码。
- **Perceus RC 成为 `calcit wasm` / `calcit wasi` 唯一后端，物理移除旧版 `emit_wasm`**：
  - Perceus RC 线性内存后端完成当前 WASM 测试集全部未排除项的 `calcit-core.cirru` `:tests` 对齐（不含 `scripts/core-tests-exclusions.cirru` 中记录的宿主相关与已知排除项），物理移除旧版 `emit_wasm` 半空间拷贝后端、`--legacy-wasm` / `CALCIT_LEGACY_WASM` 回退开关及对应旧 Rust API（`--perceus` 保留为兼容别名）。
  - 支持 WASI 流式 HTTP；统一并去重 Perceus 表达式类型推导与 `TypedIR` 类型表，细化 `Never`-slot 传播与类型归约。
- **物理移除 7 个已弃用开放解析与动态反射 API**：
  - 预处理直接拒绝 `json-parse`、`try-parse-json`（`.parse-json`）、`parse-cirru-edn`、`try-parse-cirru-edn`（`.parse-cirru-edn`）、`type-of`、`struct?`、`turn-tag`（报 `E_REMOVED_CORE_FUNCTION` 并提示迁移目标），统一改用封闭 `json:parse` / `edn:parse`、`try-parse-cirru-edn-as`、名义 `match`、`any:downcast` 与 `to-tag`。具体迁移命令见下方 `0.62.0-rc.1` 小节。
- **按目标作用域执行的健全性守卫与类型推导增强**：
  - `E_SCHEMA_DEF_MISMATCH`（`RefSafe` 无环校验）按目标后端作用域在 `calcit wasm`、`calcit wasi` 与 `--static-core` 下执行；默认 Native 与 Browser JS 目标允许具体 `Ref<T>` 持有闭包、`Any` 或 `Dyn Trait`（现有 `(:open :cache)` 保持解析兼容并给出非阻断 `W_DEPRECATED_LEGACY_DYNAMIC` 提示）。
  - `E_FN_ARG_TYPE_MISMATCH` 在编译期拒绝将函数/闭包作为 `Map` 键或 `Set` 元素。
  - `fn-type` 支持展开 `deftype` 定义的函数类型别名，并在 `match` 分支中统一 `Option<Union>` 结果类型；TypedIR 在调用点统一补全缺省尾部 `Option :none` 参数。
- **纯度感知优化、Native 严格验证与跨端测试**：
  - `TypedProgram` 接入基于 `:features` 的纯度感知优化管线（`typed_ir_opt`），并新增 `--strict-typed-ir` / `CALCIT_NATIVE_TYPED_IR=1` Native Typed Core IR 严格验证原型。
  - definition `:tests` 新增 `:expect-trap` 断言，统一验证 Native / JS / WASM 下的预期运行时 trap 行为。
- **编译器元数据驱动清理**：
  - 统一由 `calcit-core` 元数据驱动布局、API 层与静态核心检查，清理退役 API 硬编码与冗余分派逻辑，不改变对外 CLI 与运行时语义。

各预览阶段的详细迁移命令、代码示例与 Rust API 变更对照保留在下方 `0.62.0-rc.2`、`0.62.0-rc.1` 与 `0.62.0-alpha.*` 小节中。

## 0.62.0-rc.2 收敛 `RefSafe` 目标作用域与 Typed-IR / EDN 解码修复

试用时将 Calcit CLI 和 `@calcit/procs` 一起固定为 `0.62.0-rc.2`。npm 的预发布渠道为 `next`。本版本在 `0.62.0-rc.1` 基础上收敛 `RefSafe` 校验目标范围并修复多处解码、JS 代码生成与递归联合类型检查问题，无新增破坏性变更：

- **`E_SCHEMA_DEF_MISMATCH` 收敛至静态核心与 WASM/WASI 目标**：
  - `RefSafe` 无环校验改为仅在 `calcit wasm`、`calcit wasi` 与 `--static-core` 下执行；默认浏览器 JS 与 Native 目标重新允许具名 `Ref<T>` 持有闭包（`Fn` / `DynFn`）、`Any`、`Dyn Trait` 以及包含这类字段的名义类型，同时继续保持 `(:open :cache)` 标注兼容。
- **EDN 解码、JS 运行时与 Typed-IR 缺陷修复**：
  - 修复 `try-parse-cirru-edn-as` 在嵌套类型中使用未限定类型名时的命名空间解析问题。
  - 修复 JS 运行时联合键（`Tag` / `String`）在 EDN 解码中的类型混淆。
  - 修复 Typed-IR JS 后端中 `&max` / `&min` 及标准核心函数作为一等值传递时的代码生成问题。
  - 修复递归 `defunion` 与非联合类型子类型判定在 `CoreLint` 中的栈溢出问题。
- **编译器内部清理**：
  - 统一 `calcit-core` 元数据驱动的布局、API 层与静态核心检查，清理退役 API 硬编码与冗余分派代码（净删约 1,596 行），对外 CLI 与运行时语义无变化。

## 0.62.0-rc.1 Perceus WASM 成为唯一后端、移除 7 个已弃用开放 API 与 Static-WASM 健全性守卫

试用时将 Calcit CLI 和 `@calcit/procs` 一起固定为 `0.62.0-rc.1`。npm 的预发布渠道为 `next`。本版本面向 `0.62.0` 正式版收口核心后端、弃用 API 与静态健全性检查，用户可见变化如下：

- **物理移除旧版 `emit_wasm` 半空间拷贝后端与 `--legacy-wasm` / `CALCIT_LEGACY_WASM` 回退开关**：
  - Perceus RC 线性内存后端已完成 100%（668/668）`calcit-core.cirru` `:tests` 对齐，现在是 `calcit wasm` 与 `calcit wasi` 的唯一后端。
  - `--perceus` 继续作为兼容别名保留（与默认行为一致）；移除 `--legacy-wasm` CLI 参数与 `CALCIT_LEGACY_WASM` 环境变量，传入 `--legacy-wasm` 会被 CLI 参数解析直接拒绝。
  - **Rust API 移除与迁移**：移除 `calcit::codegen::emit_wasm` 及 `calcit::wasm` 下的 `emit_wasm`、`emit_wasm_with_world`、`check_wasi_component`、`check_wasm_command_component`、`validate_wasm_target`、`validate_wasm_target_with_world`、`validate_wasm_boundary`、`validate_wasm_boundary_with_world`。Rust 侧调用方改用：
    - Snapshot 文件整包编译：`calcit::wasm::run(&WasmCliOptions { ... }, WasmTarget::Core | WasmTarget::Wasi)`（与 `calcit::wasm::wasm_cli::run` 等价）。
    - 已预处理程序校验与代码生成：先通过 `calcit::wasm::validate_perceus_target_in_program(...)` 校验目标能力，再将 `CompiledProgram` lower 为 `TypedProgram` 后调用 `calcit::wasm::emit_perceus_wasm_module(&typed_program, &PerceusWasmOptions { ... })`（注意输入契约已从 `(init_ns, init_def, emit_path)` 变更为 `(&TypedProgram, &PerceusWasmOptions)` 并直接返回 `Vec<u8>`）。
  - **CLI 迁移步骤**：从脚本与 CI 命令中删除 `--legacy-wasm` 与 `CALCIT_LEGACY_WASM=1`，直接使用 `calcit wasm` / `calcit wasi`。

- **物理移除 7 个已弃用开放解析与动态反射 API**（预处理直接报 `E_REMOVED_CORE_FUNCTION` 并提示迁移目标）：
  - `json-parse`、`try-parse-json`（含 `String .parse-json`）→ 改用 `json:parse`（返回封闭 `Result JsonValue String`）配合 `try-decode-map-as` / `decode-map-as`。
  - `parse-cirru-edn`、`try-parse-cirru-edn`（含 `String .parse-cirru-edn`）→ 改用 `edn:parse`（返回封闭 `Result EdnValue String`）或编译期受检 `try-parse-cirru-edn-as` / `parse-cirru-edn-as`。
  - `type-of` → 改用名义 `defenum` / `defunion` 的 `match`、闭合装箱 `any:downcast`，或在 `:features :js-ffi` 中使用 `js-value:as-*`。
  - `struct?` → 改用名义 `match`；在 Native `(:open :decode)` FFI 边界中改用 `try-struct->map` 配合 `decode-map-as`。
  - `turn-tag` → 改用静态 `Tag` 字面量、`to-tag`（显式 `String -> Tag`）、`defenum` 变体或 `EdnValue`。
  - 注：`try` 仍保留 `:deprecated` 状态等待后续生态清零；`calcit.core` 内部实现改用 `&type-of`、`&struct?`、`&turn-tag` 私有原语，不作为公开应用 API。
  - **迁移命令**：
    - 升级前在 `0.62.0-alpha.4` ~ `0.62.0-alpha.6` 上先盘点全部遗留调用点，并对可自动改写的 `String -> Tag` 场景运行 `core-identity-conversion-v1`（本版本移除 `turn-tag` 后该规则不再匹配旧裸名 `turn-tag`）：
      ```bash
      # 在 0.62.0-alpha.4 ~ 0.62.0-alpha.6 上执行盘点与可自动迁移项
      calcit <snapshot> analyze weak-types --only deprecated-call
      calcit <snapshot> fix --rule core-identity-conversion-v1 --apply
      ```
    - `json-parse` / `try-parse-json`（`.parse-json`）、`parse-cirru-edn` / `try-parse-cirru-edn`（`.parse-cirru-edn`）、`type-of`、`struct?` 以及非 `String` 入参的 `turn-tag` 需要按上述对应替代 API 手动迁移，随后在当前版本执行全量检查与测试确认清零：
      ```bash
      calcit <snapshot> --check-only --all-defs
      calcit <snapshot> test --require-match
      ```

- **`:features` 驱动的 `TypedProgram` 优化与 Native Typed Core IR 严格验证原型**：
  - `TypedProgram` 接入基于 `:features` 的纯度感知优化管线（`typed_ir_opt`），并接入 Native 侧验证入口：可通过 `--strict-typed-ir` 或 `CALCIT_NATIVE_TYPED_IR=1` 启用 Native Typed Core IR 严格验证原型，提前暴露无法对齐 Typed Core IR 的边界问题。

- **Static-WASM 语言健全性守卫升级、遗留动态特性弃用提醒与跨端体验完善**：
  - **按目标后端作用域执行 `RefSafe` 无环校验（`E_SCHEMA_DEF_MISMATCH`）**：在无循环收集器的 Perceus RC 目标（`calcit wasm`、`calcit wasi`）以及 `--static-core` 模式下严格执行 `RefSafe` 校验，拒绝在 `Ref<T>` 中存放可成环负载（嵌套 `Ref`、闭包 `Fn`/`DynFn`、存在类型 `Any`、trait 对象 `Dyn Trait`、未收窄 `Dynamic` 及包含这些字段的名义 `Struct`/`Enum`/`Union`）；默认 Native 与 Browser JS 目标（由宿主追踪式 GC 托管）允许在具体 `Ref<T>` 中存放闭包、`Any` 或 `Dyn Trait`，无需额外添加 `(:open :cache)`。现有 `(:open :cache)` 标注仍保持解析兼容（并输出非阻断 `W_DEPRECATED_LEGACY_DYNAMIC` 提示），确保已迁移项目零破坏通过。
  - **编译期拒绝函数值作为 `Map` 键或 `Set` 元素（`E_FN_ARG_TYPE_MISMATCH`）**：函数/闭包（`Fn`/`AnyFn`）没有结构化的 `Eq`/`Hash` 实现，预处理阶段直接拒绝在 `{}`、`assoc`/`&map:assoc`、`#{}`、`include`/`&include` 及 `Map`/`Set` 类型注解中将其作为键或元素；请改用 `Tag`、`String`、`Number` 或名义 `Struct`/`Enum`。
  - **遗留动态写法新增非阻断弃用告警（`W_DEPRECATED_LEGACY_DYNAMIC`）**：
    - `(:open :cache)`：默认 Native / Browser JS 目标可直接使用具体 `Ref<T>`，无需 `(:open :cache)`；面向 WASM/WASI 与 `--static-core` 的 `Ref` 边界建议迁移为 `RefSafe` 无环负载（标量、`String`、`Buffer`、`List`、`Set`、`Map`、`Tuple`、`Option`、`Result` 或无环名义 `Struct`/`Enum`）；函数边界建议迁移为封闭 `Any`（`any:box`/`any:downcast`）、`(Dyn Trait)` 或具体名义类型。
    - `add-watch!` / `remove-watch!`：与无环 Perceus RC 不兼容，建议改用显式纯更新函数与确定性状态投影。
    - 局部非顶层 `defstruct` / `defenum` / `defunion` / `impl-traits`：建议将名义类型与 `defimpl` 提升至模块顶层声明。
    - Map 后缀 `.:field` 键访问简写：建议改用 `(.get m :field)` 显式返回 `Option<V>`，或定义名义 `defstruct`。
  - **调用点尾随 `Option :none` 统一补全**：TypedIR 在函数调用与 trait 调用（`Call` / `TraitCall`）的调用点统一补全缺省尾部 `Option :none` 参数，并支持泛型 `GlobalRef` 别名特化与自定义 `Sliceable` 分派。
  - **`:expect-trap` 跨端测试支持**：definition `:tests` 支持宿主级 `:expect-trap` 断言，用于统一验证 Native / JS / WASM 下的预期运行时 trap 行为（Native 与 JS 会校验期望的错误子串；WASM 仅验证发生非 stub 运行时 trap，不校验错误文本）。

## 0.62.0-alpha.6 静态核心效果边界收紧、Typed Core 修复与 Perceus Core 覆盖提升

试用时将 Calcit CLI 和 `@calcit/procs` 一起固定为 `0.62.0-alpha.6`。npm 的预发布渠道为 `next`。本版本在 `0.62.0-alpha.5` 基础上继续收紧静态核心检查并推进 Perceus WASM 覆盖，用户可见变化如下：

1. **静态效果边界检查补齐**：变参 `:pass`、`:cases`、`match` 分支与 `let`/`set!` 绑定统一纳入静态 `:features` 效果边界校验，修复此前遗漏的跨分支/变参效果传播。
2. **`match` 可达性与泛型别名校验对齐**：对齐 `match` 分支可达性与 `deftype` 泛型别名边界检查，同时落地 Post-`0.62.0-alpha.5` 静态核心架构路线图 RFC。
3. **Typed Core 与 Core Lint 修复**：保留别名 `Enum` 名义身份、修复 Union/泛型 lowering 与回调 Tuple 特化，并新增 `try-struct-assoc` 受检结构更新边界。
4. **Perceus WASM/WASI 覆盖提升**：Core 测试覆盖率提升至 88.3%（新增 196 项 core tests），并修复 Unicode 与解析边界检查；同时解耦 `emit_wasm` 公共纯模块。

## 0.62.0-alpha.5 npm 默认导出函数调用合同与跨后端解码一致

试用时将 Calcit CLI 和 `@calcit/procs` 一起固定为 `0.62.0-alpha.5`。npm 的预发布渠道为 `next`。本版本将默认 `calcit wasm` / `calcit wasi` 后端切换为 Perceus RC（`--perceus` 保留为兼容别名，过渡期可通过 `--legacy-wasm` 或 `CALCIT_LEGACY_WASM=1` 临时回退），并补齐生态迁移中遇到的边界，用户可见变化如下：

1. **npm 默认导出函数可以声明调用合同**：`ns` 里用 `|pkg :default hud!` 导入的 npm 函数在 Typed Core JS 中是不透明的 `JsObject`，直接调用会被 `calcit js` 拒绝（`dynamic call target must have a closed Fn type`）。现在可以在带 `:features :js-ffi` 的适配函数里，用 `js-cast` 或 `try-js-cast` 把它收窄为闭合 `Fn` 签名（见下方示例）。非函数值在 `js-cast` 时抛 `TypeError`，在 `try-js-cast` 时得到 `Option :none`。签名只接受闭合的 JS FFI 类型，不接受泛型、`:rest` 和 `:cases`。详见 [JavaScript 互操作](../features/js-interop.md)。
2. **`Option` 位置的 `nil` 在 Native 与 JS 中解码一致**：`try-decode-map-as` / `decode-map-as` 把 `Option` 位置上的 `nil`（包括 `EdnValue :nil` 和 `JsonValue :null`）解码为 `None`；内层类型接受 `nil` 时（如 `Option Nil`）得到 `Some nil`。过去 Native 对裸 `nil` 报错而 JS 返回 `None`。
3. **受检 Cirru EDN 的 Struct 合同**：JS 中用 `try-parse-cirru-edn-as` / `parse-cirru-edn-as` 读取名义 Struct 时，按 Native 的合同要求正确记录名和完整字段集合。旧 Map 输入和额外字段的迁移见 [Cirru EDN 编解码](../data/edn.md)。
4. **封闭线协议值可直接解码**：`edn:parse` / `json:parse` 返回的 `EdnValue` / `JsonValue` 可直接传给 `try-decode-map-as`，Native 与 JS 行为一致。
5. **新增受检 FFI 边界**：`:js-ffi` 中可用 `try-js` 把宿主异常转为 `Result`，并用 `js-value:as-array` / `as-buffer` / `as-callable` 收窄；Native 的 `(:open :decode)` 边界可用 `try-struct->map` 和 `&try-call-dylib-edn` / `&try-call-dylib-edn-fn`，替代 `struct?` 与 `try`。
6. **诊断更易定位**：Static Core 审计与 CoreLint 报告带 `@坐标`（继承自外层时为 `~@坐标`），并在一次运行中列出多个独立错误。
7. **WASI 流式 HTTP**：`calcit wasi --world http --perceus` 支持 `Fn HttpRequest ReadableByteStream (-> (Result HttpResponse String))` 流式入口与 `consume-readable-byte-stream`。

第 1 项的用法示例：

```cirru.no-check
defn call-hud! (raw-hud)
  fn-type $ Fn JsObject (-> Number) (:features :js-ffi)
  let
      hud $ js-cast raw-hud (Fn String Number (-> Number))
    hud |ok~ 4
```

## 0.62.0-alpha.4 动态类型 API 退役与默认 `:dynamic :error` 门禁

试用时将 Calcit CLI 和 `@calcit/procs` 一起固定为 `0.62.0-alpha.4`。npm 的预发布渠道为 `next`。从 `0.62.0` 起，编译器进一步收口遗留动态 API 与开放边界默认策略，为 Typed Core JS 与 WASM/WASI 生态迁移提供明确诊断：

1. **21 个裸 JS FFI 语法原语退役（须显式 `calcit.js/<name>`）**：
   - `aget`、`aset`、`js-get`、`js-set`、`js-delete`、`exists?`、`extract-cirru-edn`、`instance?`、`&js-object`、`js-array`、`js-await`、`load-console-formatter!`、`printable`、`new`、`set!`、`timeout-call`、`to-calcit-data`、`to-cirru-edn`、`to-js-data`、`&raw-code`、`js-for-await` 不再在无前缀或 `calcit.core/<name>` 形式下接受（预处理报 `E_REMOVED_CORE_FUNCTION`）。
   - 迁移命令：`calcit <snapshot> fix --rule js-ffi-namespace-v1 --apply`（自动改写裸写名称；显式 `calcit.core/<name>` 写法需手动改为 `calcit.js/<name>`）。
2. **移除 7 个低/零使用率动态反射与开放 EDN 辅助**：
   - `&methods-of`、`&inspect-methods`（改用 `calcit query type` / `calcit query def`）；
   - `data-view`（改用具体模式匹配、`edn:parse`/`json:parse` 或 `Any`）；
   - `edn:from-dynamic`、`edn:distinct`、`edn:sort`（改用 `edn:parse` 解码为闭合 `EdnValue` 后再使用 `distinct`，或配合显式比较器排序，或用 `&=` 进行受检结构深比较）；
   - `tagging-edn`（直接使用字面量 tag 键 `{}` 或 `edn:parse`）。
3. **7 个开放解析 / 运行时反射 / `try` API 标记为 `:deprecated`**：
   - `json-parse`、`try-parse-json`（迁移至 `json:parse` / `try-decode-map-as`）；
   - `parse-cirru-edn`、`try-parse-cirru-edn`（迁移至 `edn:parse` / `try-parse-cirru-edn-as`）；
   - `try`（可移植核心迁移至显式 `Result :ok` / `Result :err` + `match`；`:features :js-ffi` 中捕获 JS 同步异常、getter 异常与 Promise rejection 迁移至 `try-js`；Native dylib FFI 边界可使用 `&try-call-dylib-edn` / `&try-call-dylib-edn-fn` 直接返回 `Result<Dynamic, String>`，配合显式恢复逻辑替代 `try` 清理块）；
   - `type-of` / `struct?`（核心代码改用名义模式匹配或 `calcit query`；`:features :js-ffi` 中区分 JS 宿主对象/数组/缓冲/函数与 Calcit 值迁移至 `js-value:from` + `js-value:as-object` / `js-value:as-array` / `js-value:as-buffer` / `js-value:as-callable`；Native `(:open :decode)` 入口接收跨 C-FFI wire Struct 时先调用 `try-struct->map` 非抛错提取 `Option (Map Tag Dynamic)` 再交由 `decode-map-as` 验证，避免 `struct?` 触发 `W_RUNTIME_TYPE_PREDICATE`）；
   - `turn-tag`（改用静态 `Tag` 字面量、枚举变体或 `EdnValue`）。
   - 可用 `calcit <snapshot> analyze weak-types --only deprecated-call` 盘点项目全部调用点。

```cirru.no-check
; Native dylib FFI：将 `&call-dylib-edn` 替换为 `&try-call-dylib-edn` 并在恢复后重抛原始错误（零 `try`）
defn run-with-restore! (lib-path expected)
  fn-type $ Fn String String (-> Unit) (:features :io) (:open :decode)
  let
      original $ decode-map-as (&call-dylib-edn lib-path |paste) 'String
      res $ &try-call-dylib-edn lib-path |copy expected
      restore-res $ &try-call-dylib-edn lib-path |copy original
    match restore-res
      (:err restore-err) (raise restore-err)
      (:ok _)
        match res
          (:err call-err) (raise call-err)
          (:ok _) &unit

; Native C-FFI 异步回调：用 `try-struct->map` 替代 `struct?` + `&struct:to-map`（零 `W_RUNTIME_TYPE_PREDICATE`）
defn decode-wire-event (raw-event)
  fn-type $ Fn Raw (-> FswatchEvent) (:generics Raw) (:open :decode)
  match (try-struct->map raw-event)
    (:some raw-map) (decode-map-as raw-map FswatchEvent)
    (:none) (raise "|expected a Struct event")
```
4. **未配置 `:feature-policy (:dynamic ...)` 的入口在默认证明审计启用时按 `:error` 检查**：
   - 默认证明审计启用时（未传 `--no-proof-audit` 且未设 `CALCIT_PROOF_AUDIT=0`），省略 `:dynamic` 策略会让未隔离在 `:features :js-ffi` 或 `(:open ...)` 边界内的 `Dynamic` / `AnyFn` / `AnyStruct` / `AnyEnum`、`unsafe-coerce`、`::`/`%::`、`?{}` 与未注解 `defref` 直接报 `E_DYNAMIC_BOUNDARY_REQUIRED`；关闭默认证明审计时仍默认 `:allow`。
   - 仍在迁移中的遗留项目可临时在 `:feature-policy` 显式配置 `(:dynamic :warn)`（降为 `W_DYNAMIC_BOUNDARY_REQUIRED`）或 `(:dynamic :allow)` 过渡。

## 0.62.0-alpha.3 Typed Core JS 与 Perceus RC

试用时将 Calcit CLI 和 `@calcit/procs` 一起固定为 `0.62.0-alpha.3`。npm 的预发布渠道为 `next`。从 0.61.0 升级且仍使用开放值的 JS 项目，应先运行 `calcit calcit.cirru js --check-only`，再按下文迁移实际阻断生成的入口。

### 本版本的用户可见变化

- **Typed Core JS 生态迁移兼容与 Core Lint 校准**：增强结构体/枚举/异构 Map 与 trait 方法的 Typed IR 推导及安全 Map 联合类型收窄，校准 `defimpl` 方法归属与开放边界校验，为模块级值定义增加依赖拓扑排序与可达初始化环诊断，并将兼容辅助函数收敛至共享 `$runtime.mjs`。
- **Typed Core JS**。默认 `calcit js` 和 `:mode :js` 使用 Typed Core IR。生成物按命名空间拆分，共享 `$runtime.mjs`，入口 `index.mjs` 无顶层 `await`。命令 `calcit analyze typed-ir` 可查看跨后端和 JS 目标的就绪度。JS 目标检查会指出可达的开放值与不受支持的宿主边界。
- **JsValue 与 `swap!`**。在 `:js-ffi` 适配器中，用 `js-value:from` 包装未知宿主值，再用 `js-value:as-string`、`js-value:as-number`、`js-value:as-bool`、`js-value:as-object`、`js-value:as-array`、`js-value:as-buffer`、`js-value:as-callable` 解码，并用 `try-js` 将同步或异步宿主异常收窄为 `Result<T, String>`。数值收窄只接受有限值，对象收窄结果可交给 `try-js-cast`。用 `js-value:nullish?` 显式处理宿主缺值。`swap!` 保留被更新 `Ref<T>` 的类型关系，宏签名为 `Macro (Expr (Ref T)) (Expr Fn) (& Syntax) (-> (Expr T)) (:generics T)`。
- **Perceus RC 预览**。`calcit wasm --perceus` 支持闭包和静态无环 `Ref<T>`。`calcit wasi --perceus` 可生成 WASI 0.3.1 command Component，`--world http` 可生成 HTTP proxy Component。类型化 JSON、Cirru EDN 和 DataShape 编解码按入口实际使用验证。命令及目标限制见 [WASM / WASI 支持](../installation/wasm-support.md)。

### Alpha 已知的 JS 兼容性限制

- **js-ffi**。Node 和浏览器的现有入口可以生成 JS。公开 API 与消费者示例的全量编译仍会在 HTTP 回调、宿主容器及值转换等边界遇到开放类型错误。依赖这些接口的项目应按实际入口做 JS 构建，验证完成后再升级。
- **Respo**。本轮只读复核通过原生定义测试和静态入口检查。现有 Demo 的 JS 生成仍会拒绝若干开放值，涉及样式、事件和宿主边界。依赖 Respo 的 JS 项目可以继续使用 0.61.0，等模块迁移后再试用此 alpha。

### 迁移遗留动态 JS 代码到 Typed Core JS（`calcit js`）

`calcit <entry> js` 与 `:mode :js` 现已直接使用 Typed Core JS 后端。升级既有 JavaScript 目标项目时，核心原则是**消除入口可达定义中的 `Dynamic` 与未降级 `Opaque` 表达式，并将所有宿主操作收敛到带 `:features :js-ffi` 的类型化边界**（详见 [JavaScript 宿主互操作](../features/js-interop.md) 与 [Static Portable Core](../features/static-portable-core.md)）。

#### 模式一：裸 `JsObject` 属性读取与异常分支 → `defexternal` + `try-js-cast` / `js-nullish->option`

迁移前（裸调 `.-` / `.!`、混用 `nil?` 或 `unsafe-coerce`）：

```cirru.no-check
defn read-panel-width (raw-root)
  fn-type $ Fn Dynamic (-> Number)
  let
      box $ .!querySelector raw-root |.panel
    if (nil? box) 0 (.-clientWidth box)
```

迁移后（将仅具备查询能力的根节点 `Document` 与带 `clientWidth` 的面板元素拆成两个最小 `defexternal` 契约，依次通过 `try-js-cast` 与 `js-nullish->option` 收窄并返回闭合 `Number`）：

```cirru.no-check
defexternal DomQueryRoot (:target :browser)
  :names $ {} (:query |querySelector)
  .query $ Fn DomQueryRoot String $ -> (JsNullish JsObject)

defexternal DomPanel (:target :browser)
  :names $ {} (:client-width |clientWidth)
  :client-width Number

defn read-panel-width (raw-root)
  fn-type $ Fn JsObject (-> Number) (:features :js-ffi)
  match (try-js-cast raw-root DomQueryRoot)
    (:some root)
      match (js-nullish->option (root .query |.panel))
        (:some raw-panel)
          match (try-js-cast raw-panel DomPanel)
            (:some panel) (panel :client-width)
            (:none) 0
        (:none) 0
    (:none) 0
```

#### 模式二：原生 JS 插件函数与字符串宿主方法 → `JsCallable` + `JsString`

迁移前（用 `unsafe-coerce` 透传 JS 函数、直接对字符串调用未类型化宿主方法或泄漏 `NaN`）：

```cirru.no-check
defn setup-plugin-and-code! (raw-host raw-plugin title)
  fn-type $ Fn Dynamic Dynamic String (-> Dynamic) (:features :js-ffi)
  do
    .!use raw-host (unsafe-coerce raw-plugin JsObject)
    .!charCodeAt (.!toUpperCase title) 0
```

迁移后（用 `js-callable` 校验原生 JS 函数句柄，用 `js-string` 调用受检 `.to-upper-case` 与返回 `Option Number` 的 `.char-code-at`）：

```cirru.no-check
defexternal AppHost (:target :browser)
  .use $ Fn AppHost JsCallable (-> Unit)

defn setup-plugin-and-code! (raw-host raw-plugin title)
  fn-type $ Fn JsObject JsObject String (-> (Option Number)) (:features :js-ffi)
  let
      host $ js-cast raw-host AppHost
      plugin $ js-callable raw-plugin
      upper $ .to-upper-case (js-string title)
    .use host plugin
    .char-code-at (js-string upper) 0
```

#### 模式三：应用内 `Dynamic` 载荷与异构缓存 → 封闭存在类型 `Any`（`any:box` / `any:downcast`）

迁移前（用 `Map Tag Dynamic` 或 `Ref Dynamic (:open :cache)` 存放异构业务值，阻断 Typed Core IR 降级）：

```cirru.no-check
defn read-cached-port (cache)
  fn-type $ Fn (Map Tag Dynamic) (-> Number)
  let
      raw $ &map:get cache :port
    if (number? raw) raw 8080
```

迁移后（改用闭合 `Map Tag Any` 配合 `any:box` 与 `any:downcast -> Option<T>`，在零 `Dynamic` 下安全还原具体类型）：

```cirru
let
    cache $ &{} :port (any:box 3000) :host (any:box |localhost)
    read-port $ fn (store key)
      fn-type $ Fn (Map Tag Any) Tag (-> Number)
      match (.get store key)
        (:some boxed)
          .unwrap-or (any:downcast boxed Number) 8080
        (:none) 8080
  assert= 3000 $ read-port cache :port
  assert= 8080 $ read-port cache :host
  assert= 8080 $ read-port cache :missing
```

#### 模式三（补充）：任意未知 JS 值收窄与开放解析 / 局部函数收敛 → `JsValue` + `json:parse` / `edn:parse` + `fn-type`

迁移前（在 `:js-ffi` 中调用 `string?` / `type-of` 触发 `W_RUNTIME_TYPE_PREDICATE`，或在未标注 `(:open ...)` 的普通函数体内调用 `json-parse` / 未标注局部 `fn`，在 `:dynamic :error` 或 `calcit js` 下报 `E_DYNAMIC_BOUNDARY_REQUIRED`）：

```cirru.no-check
defn expect-str (raw)
  fn-type $ Fn T (-> String) (:generics T) (:features :js-ffi) (:open :decode)
  if (string? raw) raw (raise |expected-string)

defn count-json-payload (text)
  fn-type $ Fn String (-> Number)
  let
      _raw $ json-parse text
      fmt $ fn (x) (str x)
      _a $ fmt 1
      _b $ fmt |ok
    , 0
```

迁移后（`:js-ffi` 适配层使用封闭 `JsValue` + `js-value:as-*`；纯核心逻辑使用返回闭合 `JsonValue` / `EdnValue` 的 `json:parse` / `edn:parse` 或具名 `try-parse-cirru-edn-as`，并为独立绑定的局部 `fn` 补齐 `fn-type`）：

```cirru.no-check
defn expect-str (raw)
  fn-type $ Fn JsValue (-> String) (:features :js-ffi)
  match (js-value:as-string raw)
    (:some s) s
    (:none) (raise |expected-string)
```

```cirru
let
    count-json-payload $ fn (text)
      fn-type $ Fn String (-> Number)
      let
          bump $ fn (x)
            fn-type $ Fn Number (-> Number)
            + x 1
        match (json:parse text)
          (:ok _val) (bump 0)
          (:err _reason) 0
  assert= 1 $ count-json-payload "|{\"ok\":true}"
  assert= 0 $ count-json-payload "|invalid"
```

#### 模式四：使用 `calcit analyze typed-ir` 与 `calcit js --check-only` 分层验收并输出 ES Module

```bash
# 1. 自动迁移遗留裸名 JS FFI 助手到 calcit.js/*
calcit calcit.cirru fix --rule js-ffi-namespace-v1 --format edn
calcit calcit.cirru fix --rule js-ffi-namespace-v1 --apply --expect-revision <revision>

# 2. 对共享纯业务命名空间执行严格静态核心门禁（要求 :portable-ready 为 true）
calcit calcit.cirru analyze typed-ir --ns app.domain --strict --format edn

# 3. 检查 JS 入口可达定义与全量 Typed Core JS 就绪度（核对 :js-target-ready 与 :remedy）
calcit calcit.cirru analyze typed-ir --format edn
calcit calcit.cirru js --check-only

# 4. 生成并运行 Typed Core ES Module（--typed-ir 保留为兼容别名）
calcit calcit.cirru js --emit-path js-out
node js-out/main.mjs
```

## 0.61.0 Static Core 收紧、Typed Core IR / Perceus RC、WASI HTTP 与 Component ABI 扩展

### 本版本的用户可见变化

- **独立 JS FFI 命名空间 `calcit.js` 与受检宿主边界**：
  - 21 个仅用于 JS 宿主的语法 helper（`aget`、`aset`、`js-get`、`js-set`、`js-delete`、`exists?`、`extract-cirru-edn`、`instance?`、`&js-object`、`js-array`、`js-await`、`load-console-formatter!`、`printable`、`new`、`set!`、`timeout-call`、`to-calcit-data`、`to-cirru-edn`、`to-js-data`、`&raw-code`、`js-for-await`）现可通过 `calcit.js/<name>`（或 `:require $ calcit.js :as j` 后 `j/<name>`）显式调用；在 Native 模式下调用 `calcit.js/*` 会直接报告 `E_JS_FFI_NATIVE_UNSUPPORTED`。
  - 提供受保护迁移规则 `js-ffi-namespace-v1`（当前版本旧裸名仍兼容，计划在下游迁移清零后的下一个非 patch 版本退役）：

```bash
calcit calcit.cirru fix --rule js-ffi-namespace-v1 --format edn
calcit calcit.cirru fix --rule js-ffi-namespace-v1 --apply --expect-revision <revision>
```

  - 在 `:js-ffi` 边界新增 `JsStringOps` 的受检 UTF-16 code unit 读取方法 `.char-code-at`（签名 `Fn JsString Number -> (Option Number)`，空串或越界返回 `Option :none` 而不泄漏 `NaN`），以及原生 JS 函数句柄 `JsCallable` / `js-callable`（校验 `typeof value === "function"`，可直接传给外部对象方法而无需 `unsafe-coerce`）。
  - Node `Buffer` 与跨 realm `Uint8Array` 在 `try-decode-map-as ... Buffer` 路径下统一拷贝为自有本地 `Uint8Array` 以避免共享池别名污染，同时 `js-cast` 拒绝 `Uint8Array` 时附带指向 `try-decode-map-as ... Buffer` 与 `.to-utf8` 的提示。
  - `@calcit/procs` 改为惰性初始化 `TextEncoder` 并提供纯 ES UTF-8 回退，修复在受限 JS 宿主（如 JavaScriptCore / Node `vm`）加载时的顶层异常。
- **新入口默认 `:feature-policy (:dynamic :error)`、无状态 `:global-state` 与 `--static-core` 收紧**：
  - 使用 `calcit config add-entry`（不带 `--from`）创建的新入口默认写入 `:feature-policy $ {} (:dynamic :error)`，在编译期拦截未隔离在 `:js-ffi` 或 `(:open ...)` 边界内的 `Dynamic`、`AnyFn`/`AnyStruct`/`AnyEnum`、`unsafe-coerce`、匿名 `::`、宽松 `?{}` / `%{} _` 与未标注 schema 的 `defref`（`E_DYNAMIC_BOUNDARY_REQUIRED`）；已有入口以及 `--from` 克隆入口保持原有策略。
  - 新增 `:feature-policy (:global-state :allow|:warn|:error)`（`W_GLOBAL_STATE_POLICY` / `E_GLOBAL_STATE_POLICY`），用于无状态 WASI / wasmCloud 入口禁止顶层 `defref` 与全局状态读写：

```bash
calcit config set --entry <name> feature-policy.dynamic warn
calcit config set --entry <name> feature-policy.global-state error
```

  - `--static-core` 同步收紧对 `add-watch!` / `remove-watch!`、`calcit.core/js-object`、限定/别名 `calcit.core/js-*` 语法原语与动态 `%{}` / `&%{}` 的拦截，并输出指向 `Result`、具名 `defstruct`/`defenum`、纯 `updater` 与 `calcit.js/*` 的迁移提示。完整对照见 [Static Portable Core](../features/static-portable-core.md) 与 [能力效应边界](../features/effects.md)。
- **模块 `:targets` 元数据**：模块 Snapshot 可在顶层声明 `:targets $ [] :browser :node :native :wasm :wasi/command :wasi/http :wasi/realtime`（省略表示兼容旧模块不受限；声明 `:wasm` 同时满足 `wasi/command`、`wasi/http` 与 `wasi/realtime`）。`calcit` 加载不兼容模块时报 `E_TARGET_MISMATCH`，`caps verify --target <t>` / `caps verify --world <w>` 可在依赖安装期提前校验。
- **统一 Typed Core IR、精简 JS 预览与 Perceus RC 分析/原型**：
  - 新增 `calcit <entry> js --typed-ir [--emit-path <dir>]` 预览入口，直接从统一 Typed Core IR 生成 ES Module `.mjs` 与 `main.mjs`（默认 `calcit js` 路径保持不变），并通过 Native / WASM / `js --typed-ir` 三后端一致性测试验证。
  - 新增 `calcit analyze typed-ir [--ns <ns>] [--strict] [--format human|edn|json]`，检查静态核心 IR 纯净度并输出 Perceus 引用计数与原地复用统计（`total-dups`、`total-drops`、`total-reuses`、`verified`）。
  - 编译器内部新增线性内存 Perceus RC 与原地复用 WebAssembly 后端原型（独立于现有 `emit_wasm`），为后续无 borrow checker 的确定性内存回收奠定基础。
- **WASI HTTP、wasmCloud 与 Component Canonical ABI 扩展**：
  - `calcit wasi` / `calcit wasm` 新增 `--output` / `-o <file.wasm>`，支持直接输出到指定路径（例如 `examples/wasmcloud-http/` 与 `wasmcloud.toml` / `wadm.yaml` 工作流）。
  - `defwasm-export` 支持在 `:ffi :wasm` 中声明 `:interface` 与 `:symbol` 以导出命名 WIT 接口。
  - `calcit:http/upstream@0.1.0` 新增带自定义请求头校验的 `send-with-headers` 与多源白名单代理 `send-to`（`CALCIT_HTTP_UPSTREAMS=name=origin,...`，默认 fail-closed 防 SSRF），同时保留单源 `send` 兼容。
  - `calcit wasi --world http` 新增流式处理模式（`Fn HttpRequest ReadableByteStream -> (Result HttpResponse String)`），支持通过 `consume-readable-byte-stream` 以恒定内存分块读取大体积请求体。
  - Component Canonical ABI 与 `calcit ffi export --boundary component` 新增支持 WIT `char`、`tuple<...>`、超过 16 展平参数的线性内存参数块溢出（`param_ptr`）以及 `<=32` 位宽 `flags`。
- **类型推导与诊断体验改进**：
  - 通用泛型调用引入两阶段实参推导，使 `= :red (Color :red)` 与 `= (Color :red) :red` 及自定义泛型函数不再受参数顺序影响。
  - `--check-only --all-defs --summary-only` 在继续省略通过定义的前提下，于 human / EDN / JSON 输出中保留可行动的 `message` 与可选 `hint`。
  - `calcit analyze weak-types` 将显式 `(assert-type <expr> (JsNullish <T>))` 审阅的空值边界归类为 `code-nil:assert-type` + `intent = intentional-js-ffi`，不再触发 `W_NIL_TYPE_DEBT`。
  - 底层类型定义构造器 `&struct-def:new`、`&enum-def:new`、`&union-def:new` 在 native 运行时统一要求 `Tag` 名称并校验枚举至少包含 1 个变体，与静态签名对齐；0 参 `(&buffer)` 与 `&buffer:count` 在三端行为统一；`&trait-call` 缺失 impl 时报告明确诊断。

## 0.58.0 Static Portable Core、双端全栈闭环、严格静态收紧与核心升级（#3143–#3163）

### 本版本的用户可见变化

- **Static Portable Core 与 Browser JS / WASI 双端共享契约（#3151, #3154, #3156, #3159）**：
  - 新增 `calcit <entry.cirru> --check-only --static-core`（支持 `--ns <ns>` 与 `--all-defs`），在跨 Native、Browser JS 与 WASI 共享的纯核心命名空间中拦截宿主 FFI、运行时反射与未收口 `Dynamic`（`E_STATIC_CORE_BOUNDARY`）；`query def` / `query context` 输出 `:layer` 分层标识。
  - 收敛 `calcit wasi` 微型服务静态子集校验（#3156），并在 [Browser JS 与 WASI 双端指南](../targets-js-wasi.md) 与跨端端到端回归（`tests/fixtures/fullstack-shared-contract.cirru`）中打通基于共享 Static Core 的 Respo 浏览器页面与 WASI 微服务双向契约工作流。
- **`Result`/`Option` 早返回组合与核心桥接方法（#3153）**：
  - 新增零运行时开销的早返回绑定宏 `let?`（`Result<T, E>` 流水线）与 `let-some?`（`Option<T>` 流水线），展开为卫生 `&let` 与嵌套 `match`，无需额外闭包或 `try`，可直接用于 `--static-core` 与 `calcit wasi`。
  - 补全 `Option` ↔ `Result` 桥接与惰性解包方法：`Option` 新增 `.ok-or`、`.ok-or-else`、`.unwrap-or-else`；`Result` 新增 `.ok`、`.err`、`.unwrap`、`.unwrap-or-else`。
- **物理移除遗留 `:any` 类型别名（#3143）**：
  - 不再把类型位置、`:schema`、`query type`、`assert-type`、`unsafe-coerce` 与解码/强转目标中的 `:any`（以及 `'any`）当作 `Dynamic` 解析；所有类型边界统一拒绝并报 `E_LEGACY_SYNTAX`（`edit format`、`W_LEGACY_ANY` 与 `W_LEGACY_ANY_ALIAS` 同步移除）。
  - 闭合装箱名义类型 `Any`（`any:box` / `any:downcast` / `:any-box`）与显式 `'Dynamic`（以及 `:dynamic`）保持不变；`defstruct` 字段名、`defenum` 变体名、`deftrait` 成员名、`:features` 标签及普通数据字面量中的 `:any` 标签仍按普通 tag 保留。
  - **迁移方式**：若边界确实需要开放类型，显式写 `'Dynamic`（并配合 `(:open ...)` 或解码器）；若参数与返回值共享类型或依赖能力，改用具体类型、`:generics` 类型变量或 trait `:where` 约束。
- **缺少匹配名义布局证明的 `&struct:nth` 升级为默认阻断错误 `E_STRUCT_INDEX_RAW_ACCESS`（#3143）**：
  - 原仅在 `--warn-dyn-method` 下报告的 `W_STRUCT_INDEX_RAW_ACCESS` 升级为默认严格错误 `E_STRUCT_INDEX_RAW_ACCESS`，不再需要显式开关；由编译器从 `(:field value)` / `value.:field` 降级且具备匹配名义 Struct 布局与字段标签证据的 IR 仍允许通过。
  - **迁移方式**：应用源码不要手写 `&struct:nth`（或在泛型/动态接收者上硬编码字段索引）；统一改用 `(:field value)` / `value.:field`，泛型辅助函数请使用具名 trait 方法或保留 Map 边界。
- **歧义方法分派与无效 trait 元数据升级为默认阻断错误（#3143）**：
  - 原 `--warn-dyn-method` 通道下的 `P_METHOD_ORIGIN_AMBIGUOUS` 与 `P_TRAIT_METADATA_INVALID` 升级为默认严格错误 `E_AMBIGUOUS_TRAIT_METHOD` 与 `E_INVALID_TRAIT_SCHEMA`；方法解析与检查不再保留非 strict 兼容回退或静默选取候选 0（`E_AMBIGUOUS_TRAIT_METHOD` / `E_INVALID_TRAIT_SCHEMA` 在所有检查路径下同样直接拒绝）。
  - **迁移方式**：多个 trait 提供同名方法时，使用 `&trait-call Trait :method receiver ...` 显式指定目标 trait；若 trait 元数据损坏或缺少签名，补全 `deftrait` 方法类型声明。
- **`:require` / `:refer` 中的遗留 `[]` 标记升级为加载与编辑错误 `E_LEGACY_SYNTAX`（#3144）**：
  - 导入规则前缀或 `:refer` 名称列表中的 `[]`（如 `[] respo.cursor :refer $ [] update-state-tree`）不再只打印 warning，而是直接被 `extract_import_rule` / `validate_import_rules` 及 `edit imports` / `edit add-import` / `edit ns` 拒绝（`;` 注释行除外）。
  - **迁移方式**：请直接写成 `respo.core :refer $ render! clear-cache!`、`respo.cursor :refer $ update-state-tree`；已有 Snapshot 可一键执行 `calcit <entry.cirru> edit format` 自动剥离全部遗留 `[]`。
- **封堵 `-> Dynamic` 返回与顶层 `def` 初始化中的单分支 `if`（`&unit` 混入值位置）逃生口（#3144）**：
  - 即使函数显式声明了 `-> Dynamic` 返回类型（含 `:cases` 与 `fn-type`），也不再允许缺少 else 分支的单分支 `(if cond val)`（隐式在 false 时返回 `&unit`）逃逸；顶层 `(def name (if cond val))` 同样在值位置被阻断，报 `E_NIL_LITERAL_FORBIDDEN`。
  - **迁移方式**：仅执行副作用的 `Unit` 分支（如 `(if flag (println |ok))`）或 `(when flag ...)` 仍保留；在 `-> Dynamic` 中明确需要 `nil` 时，请改用 `(if cond val nil)`、`(Option :some val)` / `None` 或显式 `else` 分支。
- **值式类型别名从提示 `W_VALUE_TYPE_ALIAS` 升级为阻断错误 `E_UNKNOWN_TYPE_NAME`（#3144）**：
  - 在 `schema`、`fn-type` 或 `assert-type` 中引用带非 `Dynamic` schema 的 `def` / `defn`（例如 `def Vec3 ([] 0 0 0)` 配合 `:schema $ Tuple Number Number Number`）将直接阻断检查与运行。
  - **迁移方式**：请改为 `deftype Vec3 $ Tuple Number Number Number` 并清理原定义上的旧 `:schema`（详见下方 [0.43.0 类型别名用 `deftype` 声明](#0430-类型别名用-deftype-声明2725)）。
- **集合契约收紧、显式 `:open :cache` 与 JS 封闭代码生成特化（#3120, #3125, #3135–#3139, #3152, #3158, #3126, #3110）**：
  - 收紧集合遍历/更新/谓词与 `pairs-map`、`apply`、索引读取别名展开的静态接收者与实参检查。
  - 新增显式 `Ref Dynamic (:open :cache)` 边界（允许缓存型 `defref` 通过默认质量门禁同时仍被 `--static-core` 拒绝），扩展高阶函数/构造器上下文中的匿名 `fn` 参数推断（#3152），并对静态封闭类型为 JS codegen 生成直调与字面量特化（#3158）；补齐受检 `JsString`（#3126）与 `Buffer` UTF-8（#3110）宿主边界。
- **WASM / WASI 封闭语义与核心数据增强（#3048, #3130, #3132, #3133, #3138, #3157）**：
  - 支持闭合 `defunion` 安全递归装箱进入 `OpenStorage::Boxed`（#3130）、泛型 `Option` / 名义 `TypeVar` 传播与 `identical?` nil 特化（#3157）、开放容器 `STRICT_BOXED` 相等与写入（#3132）、嵌套路径递归特化（#3133），以及 WASM/WASI `&buffer` 构造和 `&number:format`（#3138）。
  - 规范 `&=` 开放深比较语义，并新增 `edn:distinct` 与 `edn:sort`（#3048）。

### 迁移与验证命令

```bash
calcit <entry.cirru> edit format
calcit <entry.cirru> query type "'Dynamic" --format edn
calcit <entry.cirru> --check-only --static-core --ns app.contract
calcit <entry.cirru> --check-only --all-defs
calcit <entry.cirru> test --all --require-match
```

## 0.53.0 CLI 命令面收敛与单分支 `if` 严格边界（#2096, #3044）

### 本版本的用户可见变化

- **CLI 命令面大幅收敛（#2096）**：
  - `docs graph` 与文档 frontmatter 磁盘索引缓存移除：使用 `calcit docs search` 与 `calcit query context <ns/def>`；`docs read`/`sections`/`search` 直接按内存扫描当前文档。
  - `cursor` 精简为 `set`、`show`、`clear`、`move`、`apply` 5 个子命令：删除 `cursor push`、`pop`、`anchor`、`marks` 与 `clipboard`（节点移动改用 `calcit tree` / `calcit cursor apply`）。注意 `cursor move back` 回退的是导航历史，不会读取 `push`/`pop` 的栈检查点；需要保留显式位置时请先记录目标定义与路径并用 `calcit cursor set` 恢复，待处理栈条目或未完成剪切请在升级前用旧版本 CLI 完成（`cursor pop` / `cursor clipboard paste`）。旧版成功粘贴后仍会保留剪贴板，因此升级后若 `.calcit/cursor.cirru`（或 `.calcit-cursor.cirru`）中存在 `cut`，先备份状态文件并检查目标位置是否已有该树，仅在确认尚未粘贴时恢复，避免重复插入。恢复前**切勿**运行 `calcit cursor clear`；可从 `:clipboard` 的 `:tree` / `:source-target` / `:source-path` 读取节点，用 `calcit tree` / `calcit edit def` 写回，再清理状态。
  - `query` 合并高频查看入口与移除游标重复命令：`query peek` 合并为 `calcit query def <ns/def> --summary`；`query examples` 与 `query tests` 合并为 `calcit query def <ns/def> --only examples|tests`；删除 `query next`、`prev`、`path`、`anchors`（改用 `query search --set-cursor`、`tree show` 或 `query search @anchor:`）。
  - `edit` 元数据写入统一收敛为 `calcit edit meta <ns/def>`：支持 `--doc`、`--tags`/`--add-tag`/`--rm-tag`/`--clear-tags`、`--examples`/`--add-example`/`--at`/`--clear-examples` 与 `--rm-test`，并支持 `--expect-revision`、`--dry-run` 与 `--format human|edn|json`（`edit transaction` 同步切换至 `["edit","meta",...]`）；删除 `edit doc`、`tags`、`examples`、`add-example`、`rm-test`、`cp`、`mv` 与 `inc`。
  - `analyze effects-graph` 合并为 `calcit analyze call-graph --effects`（保留 `--max-depth`、`--detail`、`--color` 与 `--format`）。
  - `ffi export --json` 移除，统一使用 `calcit ffi export --format json`（`component` 边界默认 `edn`；未传 `--boundary` 时的默认 `native` 边界默认输出 `human` 报告，需要 EDN 时传 `--format edn`）。
- **收紧 `nil -> Option` 与 `Unit` 返回中单分支 `if` 的隐式 `nil` 边界（#3044）**：
  - 不再把缺少 else 分支的单分支 `(if cond then)` 静默视为返回 `nil` 来满足 `Option` 或 `Unit` 契约；请显式写出 `(if cond then None)`、`(when cond ...)`（返回 `Unit`）或显式返回 `&unit`。

### 迁移与验证命令

```bash
calcit query def <ns/def> --summary
calcit query def <ns/def> --only examples
calcit edit meta <ns/def> --doc "..." --tags "public,unit" --dry-run --format edn
calcit analyze call-graph --effects --format edn
calcit ffi export --format json
calcit <entry.cirru> --check-only --all-defs
```

## 0.52.0 跨后端严格对齐、移除旧型桥接规则与 `--strict-types` 退役

### 本版本的用户可见变化

- **跨后端字符串与比较语义严格对齐**：
  - WASM/WASI：`&compare` 对容器、Record、`Ref`、`DynTrait`、`Fn` 与 `CirruQuote` 在编译期报 `E_WASM_COMPARE_UNSUPPORTED`，动态分支遇到非字符串堆对象时在运行期 trap，不再静默按线性内存地址比较；`&turn-string` / `str` / `&str:concat` / `join-string` 在局部与函数调用上统一传播错误，未编号的 WASM 不支持错误统一补齐 `E_WASM_UNSUPPORTED` 前缀（已登记于 [WASM 支持矩阵](../installation/wasm-support.md)）；补齐 `BufList` `.debug`、`internal/&core-debug-value` 特化及闭合 `defunion` 的 trait/method 分发（标量冲突并集仍报 `E_WASM_TARGET`）。
  - JS 后端：`_$n_compare` 对齐 Rust `Cirru` 全序（`Leaf < List`、Unicode 序、长度规则）与 `Recur` tag 比较，并移除不安全的 `default` `<`/`>` 回退。
- **泛型分支归并与回调推导泛化、移除裸 `T + Option<T>` 隐式分支提升**：
  - `merge_if_branch_types` 统一支持任意参数化名义 `defenum` / `defstruct` 与同型 `TypeRef` 的槽位递归归并（含未填充的 `Never` 槽位），并在调用点左到右传播已绑定泛型给后续匿名回调；移除编译器内针对 `calcit.core/Option` 与 `Result` 的特判补丁及多余核心函数特化规则，`.each` 方法与直接 `(each ...)` 调用在开放接收者下统一通过 `:cases` 报告 `E_ERASED_GENERIC_RELATION`。
  - **破坏性收紧**：不再把 `(if cond value (Option :some x))` 中的裸值 `T` 隐式提升为 `Option<T>`，改为在分支合流阶段直接报 `E_FN_RETURN_TYPE_MISMATCH`。请显式用 `Option :some value` 包装具体分支，或先解包/转换再合流；`&list:apply` 错误消息中的参数变量也从内部占位 `'ListApplyOutput` 收敛为签名原本的 `'U`。
- **已知顶层 `defstruct` 上的 `%{} Struct` 升格为阻断错误 `E_LEGACY_SYNTAX`**：
  - 原非阻断提示 `W_PERCENT_STRUCT_LITERAL` 移除，直接阻断检查；`%{}` 保留给动态 prototype（如局部 `let` 绑定的 prototype 或 `%{} _`）。迁移命令：`calcit <snapshot> fix --rule named-struct-constructor-v1 --apply`。
- **解码与强转目标的旧 `::`/tag 写法升格为阻断错误 `E_LEGACY_SYNTAX`**：
  - `decode-map-as`、`encode-map-as`、`try-decode-map-as`、`parse-cirru-edn-as`、`try-parse-cirru-edn-as` 与 `js-cast` 第二个参数中使用 `::`/`tag` 旧写法的调用，检查时从原非阻断 `W_LEGACY_SYNTAX` 升格为 `E_LEGACY_SYNTAX` 阻断；`edit schema` CLI 输入仍兼容接受并输出 `W_LEGACY_SYNTAX` 提示、同时以精简写法写回。迁移命令：`calcit <snapshot> edit format`。
- **删除已弃用的 `--strict-types` CLI 参数**：
  - 传入 `--strict-types` 将在参数解析前明确报错并退出（严格诊断早已默认开启，需要预检入口请改用 `--check-only`）。
- **删除旧 fix 规则的退役提示**：
  - `calcit fix --rule` 不再为 0.29.0、0.31.0 已退役的迁移规则（如 `core-list-fold-v1`、`core-non-nil-predicate-v1`、`case-default-to-match-v1`、`core-ref-constructor-v1`）和 0.14.x 桥接规则 `tag-match-to-match-v1`、`required-struct-field-v1` 单独给出提示，统一报 `Unknown fix rule`，报错末尾指向本手册与[历史迁移记录](upgrade-history.md)。仍需运行这些规则的项目，按原章节固定使用最后提供它的 CLI（0.14.15、0.28.x 或 0.30.x）迁移后再升级。`optional-parameters-v1`（0.48.0 退役）已于 0.79.0 起同样统一报 `Unknown fix rule`。

### 迁移与验证命令

```bash
calcit <entry.cirru> edit format
calcit <entry.cirru> fix --rule named-struct-constructor-v1
calcit <entry.cirru> fix --rule named-struct-constructor-v1 --apply
calcit <entry.cirru> --check-only --all-defs
```

## 0.51.0 核心零未解决弱类型基线与 WASM/WASI 早期目标校验（#3016, #3017, #3018）

### 本版本的用户可见变化

- **修正 `weak-types` 非函数与语法原语口径并补齐核心表签名（#3016）**：`analyze weak-types` 现已解包 `(def <name> (defenum/defstruct/...))` 包装定义，并把 `calcit.core` 中 `:syntax` 语法原语准确归类为 `intentional-macro-syntax`；同时为 `&core-*-impls` / `&core-*-methods` 与 `Option` / `Result` / `ControlFlow` / `PathError` / `MapEntryDecision` 补全显式 schema。
- **核心未解决弱类型清零与泛型收紧（#3017）**：`calcit.core` 与 `calcit.internal` 的 `intents.unresolved` 从 `216` 降至 **`0`**；`&hash`、`&=`、`&compare` 改为泛型参数签名，全量核心内建 impl 表补全 `Impl` schema，开放解码/反射/内建规则原语均显式标明 `(:open :decode|:reflect|:intrinsic)` 及规则摘要。
- **WASM/WASI 早期目标校验与跨后端 Unicode 序对齐（#3018）**：
  - `validate_wasm_target` / `calcit wasm` / `calcit wasi` 在进入后端 codegen 之前即检查所有可达定义，提前拒绝 `try`（`E_WASM_UNSUPPORTED_TRY`）、`js-cast`（`E_WASM_UNSUPPORTED_JS_FFI`）、`eval`/`macroexpand*`、运行期 `quote`/`quasiquote` 以及 native-only 反射/格式化原语。
  - 修复 JS 后端中 `Ref` 路径的排序比较实现，统一采用 Unicode 标量序，与 Native 和 WASM/WASI 保持一致。

### 迁移与验证命令

```bash
calcit wasm --entry <your-entry>
calcit wasi --entry <your-entry>
calcit <entry.cirru> analyze weak-types --summary-only
```

1. 若 WASM/WASI 可达函数中存在死代码或工具分支引用了 `try`、`js-cast`、运行期 `quote` 或 native 反射原语，现会在更早的 target validation 阶段直接阻断；请改用 `Result` / `EdnValue` / `JsonValue` 或从 WASM/WASI 可达路径移除仅限 native 的辅助逻辑。

## 0.50.0 静态类型驱动的 Native / JS 严格执行、直调优化与紧凑名义布局（#1938, #1939, #2997, #2998）

### 本版本的用户可见变化

- **编译期已定型路径收紧与严格边界（#1938, #1939）**：算术与数值原语、静态成员与字段访问路径在预处理/分析期收紧类型检查与分发，提前暴露隐式动态类型泄漏。
- **JS 后端类型特化直调与 `@calcit/procs` 严格化（#2997）**：当方法调用或核心原语的接收者类型已在编译期确定时，JS codegen 直接发出对应具体类型的运行时调用；`@calcit/procs` 移除跨类型隐式转换与宽松兜底，对非法输入直接报错。
- **Native 解释器静态 trait 直调、名义方法表对称解析与紧凑布局（#2998）**：
  - 预处理期为已知具体类型的 `(&trait-call ...)` 解析并直调唯一匹配的 trait 实现或默认方法，无需经过运行时动态查表。
  - `TypeRef` 形式的枚举接收者与结构体接收者对称加载 `&core-enum-impls` 与用户 trait 实现，并补齐 Buffer、BufList、TextScalar、AnyBox、Def 等核心内建方法表的静态命中覆盖。
  - `with-type-slot` 仅允许存在于预处理期泛型特化中；若未展开即进入运行时执行将直接抛出内部错误，不再静默返回 `nil`。
  - 对 `struct` 值调用 `&map:merge` 时校验写入字段的静态类型标注，保持名义结构不变量。
  - `CalcitStructValue` 字段值与 `CalcitEnumValue` payload 改用 `Arc<[Calcit]>` 紧凑切片布局，零字段值与无载荷枚举变体共享静态空切片。

### 升级与验证步骤

```bash
calcit check --entry <your-entry>
calcit analyze --entry <your-entry>
calcit js --entry <your-entry>
calcit test --entry <your-entry>
```

1. 若旧代码依赖 `struct` 上通过 `merge` / `&map:merge` 写入与字段类型不符的值，请按字段声明修正写入值类型，或显式构造新结构体。
2. 若 JS 目标代码在 `@calcit/procs` 中触发类型错误（此前被隐式转换掩盖），请先运行 `calcit check` 修复静态类型告警后再验证 `calcit js`。

## 0.49.0 运行时类型谓词默认阻断与开放边界收紧（#2976, #2984, #2935, #2936, #2996）

- **运行时类型与空值谓词默认升格为阻断错误 `E_RUNTIME_TYPE_PREDICATE`（#2996）**：
  - 在未显式声明 `(:open :reflect)` 或 `(:open :decode)` 的普通函数与 `defimpl` 中，调用 `nil?` / `non-nil?`（包括 `Dynamic` / `Nullable` 上）以及 `type-of`、`data-view`、`bool?`、`number?`、`string?`、`tag?`、`symbol?`、`list?`、`map?`、`set?`、`fn?`、`struct?`、`enum?`、`tuple?`、`buffer?`、`buf-list?`、`ref?`、`struct-def?`、`enum-def?` 会直接阻断报错 `E_RUNTIME_TYPE_PREDICATE`（`nil?` / `non-nil?` 作用于确定非空具体类型时仍报 `E_LEGACY_NIL_USAGE`）。
  - 优先迁移路径：使用封闭名义 `defenum` / `defstruct` / `EdnValue` / `JsonValue` 配合 `match`、`Option<T>`（`match` / `if-let` / `.some?` / `.none?`）、`Any`（`any:box` / `any:downcast`）、`(Dyn Trait)`（`dyn:box`），或在 JS FFI 边界使用 `js-nullish?`。
  - 确属有意反射/解码的开放边界（如泛型检视、底层编码/迁移解码器）需在签名声明 `(:open :reflect)` 或 `(:open :decode)`；边界内部会将上述谓词降级为非阻断提示 `W_RUNTIME_TYPE_PREDICATE`（仍可通过 `--deny-migration-warnings` 或 `CALCIT_DENY_MIGRATION_WARNINGS=1` 升格阻断）。该权限只作用于声明函数自身及其内联匿名回调，不会透传给独立命名的被调用函数。
- **`analyze weak-types` 纳入 `schema-open` 家族类型清点（#2976）**：
  - `calcit analyze weak-types` 新增 `schema-open` 类别，集中报告签名或数据结构中保留的 `AnyFn` / `AnyStruct` / `AnyEnum` 及精确定义路径与 `:open=<reason>` 说明；支持 `--only schema-open` 单独过滤。
- **支持 `assert-type` 局部显式动态扩宽（#2984）**：
  - 对已有窄类型推导的局部变量在值位置书写 `assert-type xs (List Dynamic)`（含 `Dynamic` 或带 `Dynamic` 参数的集合类型）时，允许在该值位置或 `loop` 累加器初始绑定上显式扩宽，同时保持原变量 `xs` 在剩余作用域内的窄类型推导不被抹除。
- **新增 `edn:from-dynamic` 提升遗留动态值（#2935, #2936）**：
  - 新增 `calcit.core/edn:from-dynamic`（签名 `Fn Dynamic (-> (Result EdnValue String)) (:open :decode)`，支持 Native 与 JS 后端），可将内存中的遗留动态值（含 `nil`、`[] nil` 键与嵌套动态 map）安全验证并转换为封闭名义 `EdnValue`，拒绝非有限浮点数、函数与引用等非 EDN 值；`defunion` 保持封闭语义继续排除 `Nil`。

## 0.48.0 物理移除旧 `nil` / `?` 语法与动态 `impl-traits` / `%::` 构造（#2994, #2995）

- **移除 `?` 可选参数语法（`E_LEGACY_SYNTAX` / `E_DEF_PARAM_SHAPE`）**：函数与宏参数列表不再支持 `?`；请改为显式 `Option<T>` 尾参并利用尾部 `Option` 省略语法，或显式传入 `Option :some value` / `Option :none`。review-only 规则 `calcit fix --rule optional-parameters-v1` 已同步退役。
- **从 `calcit.core`、Native、`@calcit/procs` 与 WASM 物理移除 6 个旧 `nil` 助手（`E_REMOVED_CORE_FUNCTION`）**：
  - `;nil` -> `&unit`（无值语句）或 `Option :none`（表示缺失）；仍可使用 `calcit fix --rule legacy-comment-nil-v1` 自动安全改写空 `(;nil)`。
  - `either` -> `Option<T>` 配合 `.unwrap-or`、`if-let` 或 `match`；旧源码迁移桥接可使用 `calcit fix --rule core-absence-to-public-v1`。
  - `non-nil!` -> `Option<T>` 配合 `match`、`if-let`、`.unwrap-or` 或 `.unwrap`。
  - `keys-non-nil`、`merge-non-nil`、`&merge-non-nil` -> 存储 `Option<V>` 字段或显式省略缺失键，不再以 `nil` 作为 map 值缺失约定。
- **物理移除动态 `impl-traits` 家族与 `%::`（`E_REMOVED_CORE_FUNCTION`），强制全程序名义静态连贯（#2995）**：
  - 值级 `&struct:impl-traits`、`&enum:impl-traits` 以及用户可调用的 `impl-traits`、`&struct-def:impl-traits`、`&enum-def:impl-traits`、`%::` 已从 `calcit.core`、解析器、Native、`@calcit/procs` 与 WASM 后端移除；调用时直接触发 `E_REMOVED_CORE_FUNCTION`（`calcit.core` 自身类型也已全部切换至顶层 `(:impls …)` + `defimpl Type Trait`）。
  - 挂接 trait 实现请统一声明顶层 `defstruct` / `defenum` `(:impls Trait …)` 与 `defimpl Type Trait`，需要动态多态时使用 `(Dyn Trait)` / `dyn:box`；具名 enum 构造请使用直接构造器 `Enum :variant …`（旧 `%::` 源码仍可通过 `calcit fix --rule named-enum-constructor-v1` 自动迁移），匿名 enum 使用 `:: :tag …`。
  - 全程序所有 `defstruct`/`defenum` 定义现在**无条件静态连贯**，同 `(Type, Trait)` 出现重复顶层 `defimpl` 一律在加载阶段报 `E_DUPLICATE_TRAIT_IMPL`。
- `calcit analyze weak-types --only legacy-migration` 仍会在原始 AST 上集中盘点上述已移除符号，方便旧项目一次性升级。

## 0.47.0 核心 `nil` / `?` 收口、运行时严格化与迁移工具链（#2973）

- **两参数 `if-let` 返回 `&unit`（`Unit`）且移除旧式 `?` 参数**：三参数 `(if-let (x opt) then else)` 行为不变；两参数 `(if-let (x opt) effect)` 仅执行 `then` 的副作用并返回 `&unit`，不再隐式返回 `nil`；`if-let` 参数列表不再包含 `?`，同时编译器也移除了对 `calcit.core/if-let` 的 `?` 例外放行。
- **`fn-type` 与 `&inspect-type` 返回 `&unit`（`Unit`）**：两者的返回值与静态推断类型均收口为 `Unit`（JS 端 `fn-type` 输出 `void 0`），不再返回 `nil`。
- **`assoc-in` / `update-in` 对非空路径显式拒绝 `nil`、`&get-raw` 缺失改为报错**：`assoc-in` 与 `update-in` 在非空路径下不再将 `nil` 隐式视作 `{}`，与 `assoc` 一致显式报错（请显式传入 `{}` 作为根集合；`update-in nil [] f` 空路径行为保留不变）；内部 `&get-raw` 在 map 缺键或 string 越界时改为显式报错而非返回 `nil`（`&get-in` 与 `dissoc-in` 已同步补充边界保护）。
- **`Nil` 移除 `ToString`，并收口运行时集合/字符串 `nil` 透传**：`Nil` 改为使用不包含 `ToString` 的 `&core-scalar-impls`（`to-string nil` / `nil .to-string` 触发 `E_GENERIC_WHERE_BOUND_MISMATCH`，`&turn-string nil` 在 Native/JS/WASM 显式拒绝）；`&str:concat` 与多参数 `str` 在 Native/JS/WASM 均拒绝 `nil`（仅单参数 `str nil` / `&str nil` 保留调试格式化输出 `""`）；Native/JS 的 `&list:butlast`、`&list:reverse`、`&merge`，以及 JS 的 `&list:slice`、`&list:concat`、`sort`、`blank?` 不再将 `nil` 隐式当作空集合/空串透传，JS `&include`/`&exclude` 也与 Native 对齐，不再静默忽略 `nil`。字符串拼接与转换请使用 `Option` 配合 `.unwrap-or` 或显式空串/空集合。
- **`\` 短函数宏按实际占位符展开精确元数**：不再生成 `defn %\ (? % %2)` 的旧式 `?` 注入 `nil` 参数，而是依据函数体是否出现 `%2` / `%` 分别展开为 `defn %\ ()`、`defn %\ (%)` 与 `defn %\ (% %2)`；需要省略尾参请改用 `Option` 尾参或显式传参。
- **`non-nil!` 标为兼容旧入口**：文档明确提示新代码使用 `Option<T>` 配合 `match`、`if-let`、`.unwrap-or` 或 `.unwrap`。
- **遗留 `nil` 助手、非空具体类型的 `nil?`/`non-nil?`、局部 `impl-traits` 与 `%{} _`/`%::` 升级为默认阻断 Error**：
  - `E_LEGACY_NIL_USAGE`（阻断错误）：`;nil`（改用 `&unit` 或 `Option :none`）、`either`（改用 `Option<T>` `.unwrap-or`/`if-let`/`match`）、`non-nil!`（改用 `Option<T>` `.unwrap`/`.unwrap-or`/`match`）、`keys-non-nil` / `merge-non-nil` / `&merge-non-nil`（改用 `Option<V>` 字段或省略缺失键），以及参数静态类型已知为非空具体类型（排除 `Dynamic`、`Nullable`、`Nil`、`TypeVar`、`TypeSlot`、`JsObject`、`Option`、`JsNullish`）的 `nil?` / `non-nil?` 死检查（移除多余判空或使用 `Option<T>`）。带 `:deprecated` 标签的核心定义也可通过 `calcit analyze weak-types --only deprecated-call` 集中盘点。
  - `E_LEGACY_SYNTAX`（阻断错误）：`%{} _`（改用具名 `defstruct` 直接构造器）、`%::`（具名 enum 改用直接构造器 `Enum :variant …`，或先用 `calcit fix --rule named-enum-constructor-v1` 自动改写；匿名 enum 改用 `:: :tag …`），以及局部 `impl-traits` / `&struct:impl-traits` / `&enum:impl-traits` / `&struct-def:impl-traits` / `&enum-def:impl-traits`（改为顶层 `(:impls …)` + `defimpl`，需要动态多态时改用 `(Dyn Trait)` / `dyn:box`）。
  - **保留为非阻断 Warning（`Notes:`）**：`W_RUNTIME_TYPE_PREDICATE`（针对开放 `Dynamic` / `Nullable` 的 `nil?`/`non-nil?` 以及 `type-of`、`data-view`、`bool?`/`number?`/`string?`/`list?`/`map?`/`struct?`/`enum?` 等运行时谓词）。
- **迁移盘点、严格阻断与安全 `;nil` 自动修复工具链**：
  - 使用 `calcit analyze weak-types --only legacy-migration [--summary-only] [--format edn|json]` 集中扫描项目中的全部 `legacy-nil`（`;nil`、`either`、`non-nil!`、`keys-non-nil`、`merge-non-nil`、`&merge-non-nil`）、`legacy-dynamic-style`（`%{} _`、`%::`、局部 `impl-traits` 系列）与 `runtime-type-predicate` 调用点（无需严格编译通过即可盘点）。
  - 在迁出全部运行时类型谓词的阶段或 CI 中，可传入 `--deny-migration-warnings`（或环境变量 `CALCIT_DENY_MIGRATION_WARNINGS=1`），将 `W_RUNTIME_TYPE_PREDICATE` 提升为阻断错误（覆盖 `--check-only`、`--check-only --ns`、`--incremental`、运行与 `js`/`wasm`/`wasi`）。
  - 对于可静态证明返回值被丢弃或位于 `Fn ... (-> Unit)` 尾位置的空 `(;nil)`，可使用 `calcit fix --rule legacy-comment-nil-v1` 预览并用 `--apply --expect-revision ...` 安全改写为 `&unit`；携带忽略参数的 `(;nil ...)` 与返回值可能被消费的 `(;nil)` 会保留为 `requires-review`，不会自动删除或误改。

```cirru
assert= &unit $ if-let (x None) (println x)
assert= 5 $ (\ + 2 %) 3
, true
```

## 0.46.0 静态内核（Phase 1–4）收口与 WASM/WASI 运行时升级（#2931）

本版本将静态内核规划（Phase 1–4，对应 Milestones #95–#98）合并作为 `0.46.0` 一并发布，统一 Native / JS / WASM 三端核心语义、补齐可控动态原语并移除 WASM/WASI 运行时的保守扫描与固定容量限制：

### 静态连贯 Trait 与值级 `impl-traits` 弃用（#2949）

本版本在全程序加载、预处理与 WASM/WASI 代码生成阶段引入静态连贯（Static Coherence）分析，解除普通顶层名义类型在跨边界分发时的动态跟踪与 8 路分支限制：

- **静态连贯名义类型的唯一顶层 `defimpl` 约束（`E_DUPLICATE_TRAIT_IMPL`）**：
  - 未被任何值级或局部 `impl-traits`（含 `&struct:impl-traits`、`&enum:impl-traits`、`&struct-def:impl-traits`、`&enum-def:impl-traits`）触及的顶层 `defstruct` / `defenum` 视为静态连贯类型。
  - 对静态连贯类型，同一 `(Type, Trait)` 组合在整个程序中最多只能存在一个顶层 `defimpl`；即使未将该 trait 列入 `(:impls …)`，重复的顶层 `defimpl` 也会在加载期直接报 `E_DUPLICATE_TRAIT_IMPL`。
  - 静态连贯类型的函数参数与 `TypeRef` 在预处理阶段直接视为拥有完整 impl 表。
- **WASM / WASI 绕过 `ImplSelector` 与 8 路分发上限**：
  - 静态连贯类型在 WASM/WASI 下不再要求逐值追踪 `exact_impls`：来自函数参数、`List` / `Option` / `Struct` 字段或 `defref` 的连贯名义值可直接完成 `.method` 与 `&trait-call` 静态分发。
  - `if` / `match` / `recur` 汇合不再为静态连贯类型分配 `ImplSelector` 局部变量或受 8 路 `MAX_IMPL_ALTERNATIVES` 限制；`dyn:box` 对应的 vtable 直接按规范类型键去重。
- **弃用值级 `impl-traits` 并清理死原语 `&enum:with-impls`**：
  - 值级/局部 `impl-traits`（及 `&struct:impl-traits`、`&enum:impl-traits`、`&struct-def:impl-traits`、`&enum-def:impl-traits`）已标记为弃用，仅保留既有兼容路径。请迁移为顶层 `(:impls …)` + `defimpl`，需要动态多态集合或句柄时改用对象安全 `(Dyn Trait)`（`dyn:box`）。
  - JS 运行时中已无引用且未纳入统一契约的死助手 `&enum:with-impls` 已移除；如有历史脚本直接调用，请改用 `(:impls …)`。

### 核心语义对齐、受控动态原语与泛型 Trait 约束（#2928–#2950）

- **双参数 `if` 假分支统一返回 `&unit`（`Unit`）与 Unicode 标量对齐（#2928）**：此前 native 返回 `nil`、JS 返回 `null`，而 WASM 返回 `&unit`。现在三端在运行时与静态常量折叠中一律对无 `else` 分支的 `if` 在条件为 `false` 时返回 `&unit`；类型推导将缺省 `else` 分支视为 `Unit`（不再推导为 `Nullable`）。
  - 若双参数 `if` 用于副作用语句位置（真分支为 `Unit` 或发散），无需改动且现在可直接满足 `Unit` 返回签名。
  - 若原本在值位置依赖双参数 `if` 在假分支返回 `nil`，请显式补齐三参数 `else` 分支（如 `if cond val nil`），或改用 `Option :some` / `Option :none`。
  - `trim` 双参数模式与 JS `&compare` 统一按 Unicode 标量语义与码点顺序比较（例如 `U+E000` 小于 `U+1F600` `"😀"`）。
- **核心 `Hash` Trait 与 `Eq`/`Hash` 泛型收紧（#2942、#2950、#2958）**：新增核心 `Hash` trait 并补齐 `Buffer` / `BufList` / `Unit` / `Numeric` / `Method` 等内建 `Eq`/`Compare`/`Hash`/`Debug` 实现；`=`, `not=`, `/=`, `&list:includes?`, `includes?` 与 `distinct-values` 要求相应泛型参数满足 `:where $ T Eq`（或 `Eq` + `Hash`）；跨端统一 `identical?`（Native `DynTrait` 与 `Fn` 按指针/引用身份比较、`String` 在 WASM 按内容比较），请避免对 `JsObject`、`Fn` 或开放 `Dynamic` 直接调用 `=`。
  - 若历史状态对比（`Dynamic` 与 `false`、`nil` 或异构值比较）触发 `E_GENERIC_WHERE_BOUND_MISMATCH`：优先收窄后再用 `=`（例如 `(and (bool? value) (= value false))`、`(nil? value)` 或 `decode-map-as`）；若业务确实需要在未收窄的开放边界上做值比较（如持久化补丁对比含额外元数据与 `CirruQuote` 的开放 `Struct`/`Map`），使用受支持且已去掉 `:internal` 标记的二元深比较 `&=`。`&=` 在 Native 与 JS 上按结构深度比较，在 WASM 上保留 `E_WASM_TARGET` 标量碰撞守卫，且三端均以 `E_FN_ARG_TYPE_MISMATCH` 拒绝宿主句柄（宿主对象改用 `identical?`）。仅当需要引用身份语义时使用 `identical?`：它对列表、映射、集合、结构体、枚举值（含 `Option`）与引用按引用比较，独立构造的相等容器结果为 `false`；标量（`nil`、布尔、数字、字符串、标签）仍按值比较，例如 `identical? value false`。需要保留原值的异构 Cirru EDN 去重与排序见[类型指南](../type-guidance.md#异构-edn-集合去重)的 `edn:distinct` 与 `edn:sort`。
  - 与 JavaScript 宿主 `undefined` / `null` 判等时，改用 `js-nullish?` / `js-present?`（仅当确实需要按引用语义比对宿主对象身份时使用 `identical?`），避免直接对 `JsObject` / `JsNullish` 调用 `=`。

```cirru
defn is-legacy-false? (value)
  fn-type $ Fn Dynamic (-> Bool)
  if (bool? value) (= value false) false

defn is-dynamic-equal-false? (value)
  fn-type $ Fn Dynamic (-> Bool)
  &= value false

defn is-same-dynamic-false? (value)
  fn-type $ Fn Dynamic (-> Bool)
  identical? value false

, true
```
- **显式受控动态与结构化值（#2930、#2940、#2941）**：引入封闭递归 `JsonValue` 与 `EdnValue` ADT、封闭 `Any`（`any:box` / `any:downcast` 配合编译期规范 `TypeId`）、以及对象安全 `(Dyn Trait)`（`dyn:box`），并统一 `src/ffi_boundary.rs` 宿主边界分区。

### WASM / WASI 闭包提升、紧凑布局与弹性持久堆（#2948、#2962–#2964）

- **Lambda 提升闭包与静态 `BrTable` 分派（#2948）**：WASM/WASI 支持逃逸闭包（单个闭包至多捕获 64 个变量，超过时报 `E_WASM_CLOSURE_SPECIALIZATION`）、嵌套 `fn`/`defn` 与第一类函数值，并通过 `__closure_call_<arity>` `BrTable` trampoline 彻底淘汰 `CallIndirect` 与额外 `funcref` 表；完整支持边界见 [WASM 支持矩阵](../installation/wasm-support.md)。
- **紧凑名义 `Enum` 与 `Option<HeapPtr>` 空指针 Niche（#2962）**：Struct/Enum 中的闭合非空堆指针 `Option<T>` 字段以 4 字节空指针 niche 存储，字面量写入与直消费零包装分配；名义 `Enum` 启用 `[count:u16][layout_id:u16][tag_id:u32]` 紧凑布局。
- **精确类型容器头与弹性迭代持久堆（#2963、#2964）**：`List`/`Set`/`BufList`/`Map` 携带精确 `u32` `ContainerSlotKind` 元数据，纯标量容器彻底跳过 `HEAP_MAGIC` 指针探测；持久堆改用 O(1) 栈深度迭代 Cheney BFS 与动态可扩容半空间（初始 256 KiB 按需翻倍扩容），彻底移除 1 MiB 固定容量与 256 层递归限制。

## 0.45.0 严格 `Bool` 条件与 `Dynamic` 消费边界收紧（#2881）

本版本合并原计划于后续小版本交付的静态 core 收口与 WASM/WASI 服务目标一并发布，在预处理与各运行后端统一收紧布尔条件语义与开放 `Dynamic` 返回值的消费边界，以消除隐式 nil/truthiness 歧义并匹配 WASM 闭合类型模型：

- **条件严格要求 `Bool`（`E_NON_BOOL_CONDITION`）**：`if`、`when`、`when-not`、`if-not`、`and`、`or`、`not`、`assert` 以及 `calcit.test/is` 的条件位置在静态与运行时（native、JS、WASM/WASI）一律只接受 `Bool`。传入 `nil`、`&unit`、数字、字符串、集合、可空值或未证明的 `Dynamic` 会在预处理期失败，运行时强转也会抛出错误。
  - 可空值判断改用 `non-nil?` / `nil?`，集合或字符串判断改用 `empty?` / `blank?`，`Dynamic` 值先通过 `(bool? x)` 或 `(= x true)` 收窄。
  - `and` 与 `or` 的所有操作数都必须是 `Bool` 且仅返回 `Bool`。若原本借助 `or` 做 nil/缺省值回退，请改用 `either` 或 `Option` 的 `.unwrap-or` / `match`。
- **`when`、`when-not` 与双参数 `if-not` 统一返回 `&unit`（`Unit`）**：`when`、`when-not` 与两参数 `if-not` 的真假分支统一收敛为 `Unit`，不再返回分支最后表达式的值或隐式 `nil`。需要返回值时改用三参数 `if` 或返回 `Option :some` / `Option :none`。
- **WASM 边界拒绝 `Dynamic`（`E_WASM_TARGET`）**：`defwasm-export` 与 `defwasm-import` 的参数、rest 或返回 schema 中不得包含 `Dynamic`（无 schema 的零参入口仍保留兼容）。请改为具体标量、容器或名义 `Struct`/`Enum`/`Option`/`Result`。
- **非局部 `Fn ... (-> Dynamic)` 返回值消费收紧（`E_CALL_ARGUMENT_UNPROVEN`）**：调用非局部声明返回 `Dynamic` 的函数（带 `(:open :intrinsic)` 标记的底层内建除外）得到的开放值，在直接或经 `let` 绑定传入具体类型参数（含 `&+`、`not` 等有具体类型契约的调用）时，即使在 `CALCIT_PROOF_AUDIT=0` 下也必须先通过 `decode-map-as` / `try-decode-map-as`、`assert-type` 或类型谓词（如 `number?`、`bool?`）提供证明。

## 0.45.0 业务错误流收敛至 `Result` 与 WASI 下 `try` 退役（#2882）

本版本将可恢复错误处理进一步收敛为名义 `Result<T, E>` 契约，并明确将 `try` 从 WASM/WASI server 目标退役：

- **WASM / WASI 显式拒绝 `try`（`E_WASM_UNSUPPORTED_TRY`）**：`calcit wasm` 与 `calcit wasi` 遇到可达的 `try` 时不再只输出无编号语法错误，而是报告 `E_WASM_UNSUPPORTED_TRY`，明确指引将可恢复失败改为 `Result :ok` / `Result :err` + `match`（或 `.map` / `.and-then` / `.or-else` / `.unwrap-or`），并将真正不可恢复的不变量缺陷留给 `raise` / `unreachable!` trap。`try` 仅继续支持于 native 与 JavaScript 目标上的兼容/测试边界。
- **`calcit.core` 移除隐藏 `try` 依赖**：`try-parse-json`（`String .parse-json`）、`try-parse-cirru`、`try-parse-cirru-edn`、`try-parse-cirru-list`、`try-read-dir` 与 `fs-path:walk-dir` 均改为直接基于底层 `Result` 原语实现，不再通过 `try` 包裹内部异常；文档规范见 [错误处理与 Result 契约](../features/error-handling.md)。

| 旧写法 | 新契约（WASI/全端通用） | 说明 |
| --- | --- | --- |
| `try (risky-op) (fn (msg) fallback)` | 函数返回 `Result T E`，调用方 `match` 或 `.unwrap-or` | 可恢复业务/解码失败显式体现在类型与签名中 |
| `try (json-parse s) ...` / `try (parse-cirru-edn s) ...` | `try-parse-json`（`.parse-json`）+ `try-decode-map-as` / `try-parse-cirru-edn-as` | WASM/WASI 上直接走闭合类型边界解码 |
| `try (assert ...) ...` 等不变量故障测试 | 不在 WASI 中捕获 trap；将“正常返回”与“trap 验证”拆为独立 `:tests` | trap 验证留在 native / JS，常规与 `Result` 契约可在 WASI 回放 |

## 0.45.0 Trait 挂载来源唯一性与运行期方法遮蔽消歧（#2841）

本版本在加载期、预处理期以及 native / JS 运行时统一收紧了 trait 挂载与方法分发的一致性（Coherence），彻底取消“后挂载覆盖先挂载”的隐式遮蔽行为：

- **同一 nominal trait 来源禁止重复挂载（`E_DUPLICATE_TRAIT_IMPL`）**：
  - 顶层 `(:impls …)` 子句重复列出同一 trait（包括经别名或限定路径指向同一定义）会在程序加载时直接报错。
  - 局部 `impl-traits` 及底层原语（`&struct-def:impl-traits`、`&struct:impl-traits`、`&enum-def:impl-traits`、`&enum:impl-traits`）在预处理期与 native / JS 运行时都会在挂载阶段立即检查来源唯一性；已持有 `impl` 的定义或值不能通过再次追加同一 trait 的实现来覆盖旧方法。
- **运行期 `.method` 拒绝跨 trait 隐式遮蔽（`E_AMBIGUOUS_TRAIT_METHOD` / `E_DUPLICATE_TRAIT_IMPL`）**：
  - 即便值经 `AnyStruct` / `AnyEnum` 等边界进入运行期 `invoke-method`，只要同一接收者携带多个声明了该方法的用户实现，native 与 JS 运行时都会在调用前直接拒绝，不再静默执行最后一个挂载的实现（不同 trait 来源冲突报 `E_AMBIGUOUS_TRAIT_METHOD`，同一来源报 `E_DUPLICATE_TRAIT_IMPL`）。
  - 同一类型仍然合法实现多个共享同名方法的不同 trait；显式调用必须使用 `&trait-call Trait :method receiver ...` 选择目标来源。
- **局部 `deftrait (requires …)` 与混合 `impl` 前置检查补全**：
  - 函数体局部 `deftrait` 声明 `(requires Parent)` 时同样执行成员冲突检查（`E_INVALID_TRAIT_SCHEMA`），静态 `impl-traits` 检查也会跳过前序无来源 method bag 并正确校验后续名义 impl 的前置父 trait（`E_MISSING_TRAIT_IMPL`）。

迁移方法：不要向已挂载某 trait 的 struct/enum 定义或实例再次叠加同一 trait 的第二个实现，应从干净的 `defstruct`/`defenum` 定义分别挂载所需变体；多 trait 同名方法冲突统一改用 `&trait-call Trait :method receiver ...`。

## 0.45.0 WASM/WASI 闭合编解码、双区内存模型、紧凑值布局与 HTTP/DB 服务目标

本版本同步包含原规划中的 WASM 后端与 WASI 服务演进能力，详细信息见 [WASM / WASI 编译支持范围与矩阵](../installation/wasm-support.md) 与 [CLI 选项与 WASI 目标指南](cli-options.md)：

- **闭合 `DataShapeGraph` 与标量/集合键静态身份收紧（#2873, #2874）**：WASM/WASI 支持基于闭合类型图的 `encode-map-as` 与强类型 JSON 编解码（`parse-json-as` / `try-parse-json-as` / `format-json-as`）；同时收紧 `=` / `&=` / `not=` 与 `Map` / `Set` 在开放值与可空拼接下的静态身份证明（`E_WASM_TARGET`），避免 `Bool` / `Number` / `Nil` 表示碰撞。
- **请求级 Arena 水位线重置与 `defref` 持久代晋升（#2875）**：WASM 线性内存划分为持久堆与 Request Scratch Arena；顶层 `defref` 更新时晋升至持久区并在需要时触发压缩，单次 `defwasm-export` 或 WASI HTTP 请求返回后重置暂存区水位线，解决长生命周期服务的内存单调增长问题。
- **闭合标量/Struct 紧凑拆箱布局与按可达性选择性链接（#2876, #2897）**：静态证明为 `Bool`、`Tag`、`Unit`、精确整数（`Int8`..`UInt64`）与闭合名义 `Struct` 字段采用紧凑布局；编译器在代码生成前裁剪未使用的定义、tag、Struct descriptor 与静态字符串，并在链接阶段裁剪未调用宿主导入与重复签名，显著减小核心与组件产物体积。
- **WASI 0.3 宿主能力与 WASI HTTP + DB 服务目标（#2855, #2877, #2878）**：`calcit wasi` 补齐 `monotonic-time-ms`、`unix-time-ms`、`wait-ms`、`secure-random-bytes` 与 `.read-dir` 等 0.3 Component 宿主能力；新增 `calcit wasi --world http` 导出 `wasi:http/incoming-handler@0.2.12`，并支持通过 `calcit:db/sql@0.1.0` 与 `calcit:db/kv@0.1.0` 强类型 WIT 导入连接数据库。

```bash
# 直接将强类型 HTTP 服务编译为可运行于 wasmtime serve 的 WASI Component
calcit wasi calcit.cirru --entry http --world http --emit-path target/wasi-http-proxy
```

限制：`--world http` 要求入口函数显式声明 `Fn HttpRequest (-> (Result HttpResponse String))` 且仅放行固定签名的 `calcit:db/sql@0.1.0` 与 `calcit:db/kv@0.1.0` 导入；`wait-ms`、`unix-time-ms`、`monotonic-time-ms` 与 `secure-random-bytes` 仅支持于 `command` world 下的 WASI 0.3 Component 入口。

## 0.43.0 List 插入检查元素类型（#2735）

`append`、`prepend` 及其 List 方法和底层原语会检查已知的元素类型。例如，向 `List<Number>` 插入 String 会在编译时报错。空列表可以从插入项推断元素类型。确实需要存放混合元素时，给列表声明 `List<Dynamic>`；读取后在具体使用处按实际类型检查。

## 0.43.0 缺少 `:state` / `:io` 声明默认报错（#2726）

entry 没写 `:feature-policy` 的 `:state` / `:io` 时，缺声明的函数从 `W_STATE_FEATURE_REQUIRED` / `W_IO_FEATURE_REQUIRED` 提示变为 `E_STATE_FEATURE_REQUIRED` / `E_IO_FEATURE_REQUIRED` 错误，`--check-only` 和运行都会失败。检查只看项目自己的源码，依赖模块里缺声明不会让项目失败。

升级前先在 0.42.x 上一次补齐，再升级：

```bash
calcit fix --rule effect-features-v1 --format json
calcit fix --rule effect-features-v1 --apply --expect-revision <revision>
```

暂时不能补齐的 entry 可以显式退回提示级别：

```bash
calcit config set feature-policy.state warn
calcit config set feature-policy.io warn
```

上面的命令改的是默认 entry；named entry 加 `--entry <name>`，例如 `calcit config set --entry test feature-policy.io warn`。

## 0.43.0 `Fn` 类型比较 `:state` / `:io`（#2726）

`Fn` 类型兼容判断开始比较效果 feature。带 `:io` 的函数放进没有 `:io` 的 `Fn` 位置（参数、struct 字段、返回值等）会报类型不匹配，报错里会显示 `(:features :io)`：

```text
struct `Handler` field `:on-click` expects type `fn(:number) -> :unit`, but got `fn(:number) -> :unit (:features :io)`
```

按存放位置改：

- 存起来以后调用的回调，例如事件处理函数，在位置的类型上写出允许的效果：`Fn Number (-> Unit) (:features :io)`。
- 项目自己的高阶函数如果在返回前就调用回调，在回调参数上写 `(:features :pass)`。core 的 `map`、`each`、`foldl` 等已经这样标注。
- 没有自己 `fn-type` 的 lambda 不带效果，不受影响。

`:pass` 位置接受任意效果，效果算在调用方上：自带 `fn-type` 声明了 `:io` 的 lambda，或类型带 `:io` 的局部 `Fn`，传给 `each` 等函数时，外层函数也要声明 `:io`。`calcit fix --rule effect-features-v1` 会一并补上。`add-watch!` 的 watcher 位置声明了 `:state :io`。

## 0.43.0 trait 方法签名用 `Self`（#2727）

`deftrait` 的方法签名里可以直接写 `Self` 表示接收者类型，不再需要 `(:generics T)`：

```cirru.no-check
; 之前
deftrait Shape $ .scale $ Fn T Number (-> T) (:generics T)
; 之后
deftrait Shape $ .scale $ Fn Self Number (-> Self)
```

旧写法照常可用。两处会变成错误：

- 签名里写 trait 自己的名字，例如 `deftrait Labeled $ .label $ Fn Labeled (-> String)`，报 `E_INVALID_TRAIT_SCHEMA`，改成 `Fn Self (-> String)`。之前这样写不报错，但实现者传不进去。
- 用了 `Self` 的 trait，每个方法的第一个参数都必须是 `Self`，否则报 `E_INVALID_TRAIT_SCHEMA`。

core 的 `Add`、`Eq`、`Show`、`Len` 等改用 `Self` 书写，签名含义不变。

## 0.43.0 类型用 `(:impls …)` 列出 trait 实现（#2727）

顶层的 struct/enum 可以不再写第二个 `def X (impl-traits …)`，改为在定义里列出 trait，实现写成 `defimpl 类型 trait`：

```cirru.no-check
; 之前
def Counter $ impl-traits (defstruct Counter (:value Number)) CounterAddImpl
defimpl CounterAddImpl Add (.add counter:add)
; 之后
defstruct Counter (:value Number) (:impls Add)
defimpl Counter Add (.add counter:add)
```

实现只在类型所在的 ns 或 trait 所在的 ns 里查找。`let` 里的局部定义继续用 `impl-traits`，其中的 `defimpl` 同样以类型开头：

```cirru.no-check
let
    Point0 $ defstruct Point (:x Number)
    impl $ defimpl Point0 Show (.show point-show)
    Point $ impl-traits Point0 impl
  Point :x 1
```

旧写法在 0.43.0 起直接报错，迁移须在升级前完成：

- `defimpl ImplName Trait …` 的第一个参数不是 struct/enum 时，报 `E_LEGACY_SYNTAX`。改成 `defimpl 类型 Trait …`；顶层的类型再在定义里写 `(:impls Trait)`。
- 顶层定义写成 `def X (impl-traits …)` 或 `impl-traits` 作为定义体时，报 `E_LEGACY_IMPL_TRAITS`。把 trait 列进类型的 `(:impls …)`，删掉这个定义，引用 `X` 的地方改为引用类型本身。
- 同一个基类型挂不同实现的多个顶层别名（例如 `def A (impl-traits Base ImplA)` 与 `def B (impl-traits Base ImplB)`）没有直接对应：要么各自定义成独立的类型，要么放进函数里用 `impl-traits`。

## 0.43.0 类型别名用 `deftype` 声明（#2725）

新增 `deftype` 声明类型别名，可以带泛型：

```cirru.no-check
deftype Vec3 $ Tuple Number Number Number
deftype Pair (:generics A B) (Tuple A B)
```

原来用值定义当别名的写法（`def Vec3 ([] 0 0 0)` 加 `:schema` `Tuple Number Number Number`，或用 `defn` 加 `Fn` schema 表示回调类型）在 0.43.0–0.5x 期间会在 `Notes:` 中给出 `W_VALUE_TYPE_ALIAS`；自 **0.58.0** 起该写法已正式退役并升级为阻断错误 `E_UNKNOWN_TYPE_NAME`。迁移时用 `calcit edit def <ns/Name> --overwrite` 换成 `deftype`，再用 `calcit edit schema <ns/Name> --clear` 清掉原来的 schema；如果别名的值在代码里被当作普通值读取，改写前先改掉这些读取。

带泛型的别名必须给齐类型参数，写成 `(Pair Number String)`；个数不对时报 `E_ARITY`。

## 0.42.0 所有预处理诊断都带编码（#2698）

预处理阶段原来有 50 处诊断没有编码，只靠消息文字区分（例如参数个数不对、调用非函数值、`match` 不完整、未知符号）。0.42.0 起它们都带编码，前缀按通道统一：`E_` 阻断检查，`W_` 默认列在 `Notes:` 中、检查仍通过（`--warn-dyn-method` 打开的 `W_STRUCT_INDEX_RAW_ACCESS`、`W_JS_FFI_UNTYPED_ACCESS` 在该模式下会让检查失败），`I_` 是报告与证据，`P_` 只在 `--warn-dyn-method` 等按需分析下出现。消息正文不变，`--format json` 里原来 `code` 为空的条目现在有值。全部编码见 [诊断编码索引](../diagnostic-codes.md)，该文件由 `yarn generate-diagnostic-codes` 从源码生成，CI 检查它与源码同步。

中断预处理的错误（`CalcitErr`）原来也有 66 处没有编码，例如 `if` 参数个数、`match` 分支形状、`&let` 绑定形状、`fn-type` 写法、未知方法、未知定义。现在它们也都带编码，错误首行从 `[Syntax Error] if expects 2 or 3 arguments, got 4` 变成 `[Syntax Error] [E_IF_ARITY] if expects 2 or 3 arguments, got 4`。`query type-at` 等 JSON 输出不再回退成按错误种类生成的 `E_SYNTAX` / `E_TYPE`，而是给出具体编码。按完整错误文本匹配的脚本需要改成匹配消息正文或编码。

## 0.42.0 阻断检查的 `W_` 诊断改名为 `E_`（#2699）

下面这些诊断一直会让 `--check-only`、运行、测试和 codegen 失败，但编码是 `W_`、消息以 `[Warn]` 开头、列在 `Warnings:` 下。0.42.0 起编码改为 `E_`，消息前缀改为 `[Error]`，标题改为 `Errors:`，汇总改为 `Found N errors …`。检查结果不变，只是名字和文案反映实际行为。其中 8 个原本就有同名 `E_`（feature policy 为 `:error` 或严格模式下立即中止时用的），现在两种情况共用一个编码。

| 0.41 编码 | 0.42 编码 |
| --- | --- |
| `W_CONSTANT_TRUTHY_CONDITION` | `E_NON_BOOL_CONDITION` |
| `W_CORE_FN_ARG_TYPE_MISMATCH` | `E_CORE_FN_ARG_TYPE_MISMATCH` |
| `W_DYNAMIC_CALL` | `E_DYNAMIC_METHOD_DISPATCH` |
| `W_DYNAMIC_NOMINAL_METHOD_RECEIVER` | `E_DYNAMIC_NOMINAL_METHOD_RECEIVER` |
| `W_FN_ARG_TYPE_MISMATCH` | `E_FN_ARG_TYPE_MISMATCH` |
| `W_FN_RETURN_TYPE_MISMATCH` | `E_FN_RETURN_TYPE_MISMATCH` |
| `W_GENERIC_WHERE_BOUND_MISMATCH` | `E_GENERIC_WHERE_BOUND_MISMATCH` |
| `W_HOST_VALUE_EQUALITY` | `E_FN_ARG_TYPE_MISMATCH` |
| `W_JS_FFI_FEATURE_REQUIRED` | `E_JS_FFI_FEATURE_REQUIRED` |
| `W_JS_FFI_FIELD_READONLY` | `E_JS_FFI_FIELD_READONLY` |
| `W_JS_FFI_FIELD_TYPE_MISMATCH` | `E_JS_FFI_FIELD_TYPE_MISMATCH` |
| `W_JS_FFI_NULLABLE_DEREF` | `E_JS_FFI_NULLABLE_DEREF` |
| `W_JS_FFI_NULLABLE_PREDICATE` | `E_JS_FFI_NULLABLE_PREDICATE` |
| `W_JS_FFI_UNKNOWN_FIELD` | `E_JS_FFI_UNKNOWN_FIELD` |
| `W_LOCAL_FN_ARG_TYPE_MISMATCH` | `E_FN_ARG_TYPE_MISMATCH` |
| `W_METHOD_ARG_TYPE_MISMATCH` | `E_FN_ARG_TYPE_MISMATCH` |
| `W_NOMINAL_ENUM_LEGACY_USE` | `E_ENUM_CONTRACT` |
| `W_OPTION_HELPER_CALL` | `E_OPTION_HELPER_CALL` |
| `W_PROC_ARG_TYPE_MISMATCH` | `E_FN_ARG_TYPE_MISMATCH` |
| `W_RECUR_ARG_TYPE_MISMATCH` | `E_FN_ARG_TYPE_MISMATCH` |
| `W_REMOVED_DATA_API` | `E_REMOVED_DATA_API` |
| `W_REQUIRED_STRUCT_FIELD_TYPE` | `E_STRUCT_CONTRACT` |
| `W_RESET_ARG_TYPE_MISMATCH` | `E_FN_ARG_TYPE_MISMATCH` |
| `W_STRUCT_DYNAMIC_RAW_ACCESS` | `E_STRUCT_DYNAMIC_RAW_ACCESS` |
| `W_STRUCT_PATH_OPERATION` | `E_STRUCT_PATH_OPERATION` |
| `W_STRUCT_RAW_ACCESS` | `E_STRUCT_CONTRACT` |
| `W_TODO` | `E_TODO` |
| `W_TUPLE_INDEX` | `E_TUPLE_INDEX` |
| `W_UNKNOWN_STRUCT_FIELD` | `E_STRUCT_CONTRACT` |

按编码过滤 `--format json` 输出或 stderr 的脚本需要换成新名字；CLI 没有接受编码名的参数，不保留旧名别名。`Notes:` 下列出、检查仍通过的 `W_` 提示（如 `W_PERCENT_STRUCT_LITERAL`、`W_NIL_TYPE_DEBT`）不变；`--warn-dyn-method` 才报告的 `W_JS_FFI_UNTYPED_ACCESS`、`W_STRUCT_INDEX_RAW_ACCESS` 和 `P_*` 也不变（它们属于按需开启的分析通道，消息仍以 `[Warn]` 开头）。

## 0.42.0 效果边界 `:features :state` / `:io`（#2710）

函数体里读写全局 Ref（`deref`、`reset!`、`swap!`、watch）要在 `Fn` schema 里声明 `:state`；打印、文件、环境变量、时钟、`wait-ms`、随机字节、`quit!` 要声明 `:io`。调用或引用声明了这些 feature 的函数，自己也要声明。0.42.0 里 entry 没写 `:feature-policy` 的 `:state` / `:io` 时只报 `W_STATE_FEATURE_REQUIRED` / `W_IO_FEATURE_REQUIRED`，检查仍然通过；0.43.0 起默认报错，见上文。

一次补齐整个项目（会沿调用链算到不动点）：

```bash
calcit fix --rule effect-features-v1 --format json
calcit fix --rule effect-features-v1 --apply --expect-revision <revision>
```

也可以逐个补声明：

```bash
calcit edit schema 'app.main/main!' --add-feature state
calcit edit schema 'app.main/main!' --add-feature io
```

调试用的 `println` 改成 `dbg`，它不算 `:io`；发布 entry 可以用 `:feature-policy {:dbg :error}` 禁止残留的 `dbg`。读全局 Ref 的渲染函数，优先改成把值作为参数传入。完整规则见 [效果边界](../features/effects.md)。

## 0.42.0 `analyze program-diff` 用源码写法显示 schema

`calcit analyze program-diff` 的树形输出里，schema 改为显示 Snapshot 文件中 `quote $` 后的写法（如 `"Fn String (-> String)" -> "Fn Number (-> String)"`），不再显示规范化的 `(:: 'Fn ({} (:args ...)))` EDN。变更判定和 `--format edn/json` 的证据字段不变；无法用紧凑写法往返的 schema 仍显示 EDN。

## 0.41.1 `defstruct` / `defenum` 用 `(:generics …)` / `(:where …)` 子句（#2700）

数据定义的泛型参数和约束改成和 `Fn` 一样的子句写法，放在名字之后、字段或变体之前：

```cirru.no-run
defstruct Box (:generics T) (:value T)
defstruct ShownBox (:generics T)
  :where $ T Debug
  :value T
defenum Result (:generics T E) (:ok T) (:err E)
```

0.41.0 的位置式写法 `defstruct Box ([] T)` 和其后的 `{} $ T Debug` 仍可加载，`calcit edit format` 会把它们改写成子句（同时去掉类型变量上的 quote），0.43.0 删除旧写法。只写 `(:where …)` 而没有前面的 `(:generics …)` 会报错。字段或变体不能在开头位置取名 `:generics` / `:where`。

## 0.41.1 trait 写在类型位置报 `E_INVALID_TRAIT_SCHEMA`（#2696）

schema、`fn-type` 和 `assert-type` 里直接写普通 trait 名（例如 `Fn Labeled (-> String)`）现在报 `E_INVALID_TRAIT_SCHEMA`。以前这种写法能通过定义检查，但调用时会拒绝所有实现了该 trait 的值，文档描述的“接收者必须实现该 trait”并不成立。改成泛型参数加 `:where` 约束：

```cirru.no-check
; 旧
Fn Labeled (-> String)
; 新
Fn T (-> String) (:generics T)
  :where $ T Labeled
```

`assert-type x Labeled` 改成 `assert-traits x Labeled`。external-object trait（`defexternal` 或带 `:ffi` 的 `deftrait`）不受影响。

## 0.41.1 解析不到的类型名报 `E_UNKNOWN_TYPE_NAME`（#2691）

schema、`fn-type` 和 `assert-type` 里写了不存在的类型名（例如把 `Number` 拼成 `Nubmer`）时，检查现在报 `E_UNKNOWN_TYPE_NAME`，并给出编辑距离最近的候选名。以前这个名字被当成一个新的名义类型，函数体不依赖参数类型时检查一直通过，调用方才收到 ``expected `'Nubmer` `` 这样的不匹配。按提示改成正确的名字，或者补上 `:refer` / `:as` 引入。只在别的 entry 里加载的模块不受影响。

## 0.41.1 `edit format` 也缩短 `assert-type` / `fn-type` 里的类型全名（#2682）

`calcit edit format` 现在用和 schema 相同的规则缩短代码、examples 和测试里的类型全名：`assert-type x 'app.main/Task` 改成 `assert-type x Task`，已 `:refer` 的名字改成短名，`:as` 引入的命名空间改成 `alias/Task`，单个名字的 quote 一并去掉；`fn-type $ Fn app.lib/Pt (-> Number)` 里的全名也改短。以下情况保留原写法：短名被局部绑定（如 `let` 里同名变量）遮住，或者短名和 `calcit.core` 里的定义重名。`unsafe-coerce` 的目标类型不改。

同时 `assert-type x lib/Task` 现在能解析 `:as` 引入的命名空间，与 schema 和 `fn-type` 一致；以前这个写法在断言里解析不到。含义不变，格式化后 diff 里会出现这类单行变化。

## 0.41.0 Struct 字面量自动包装 Option 字段（#2652）

构造 Struct 的字面量里，字段声明为 `Option<T>`、给出的值类型已知是 `T` 时，编译器自动包成 `Option :some value`。适用于直接构造器、`%{}`，以及按期望类型改写成 Struct 的 `{}` / `?{}`。以前这类写法报 `W_FN_ARG_TYPE_MISMATCH`（"field `:size` expects Option<number>, but got number"），现在可以通过；已经写成 `Option :some value` 的代码不受影响，也不会被重复包装。

这让组件 props 可以从 `Map Tag Dynamic` 改成带 Option 字段的 Struct，调用处继续写 `{} (:label |a) (:size 2)`。其他位置不做隐式转换：`assoc`、函数参数和返回值里把 `T` 交给 `Option<T>` 仍然报错。

## 0.41.0 `Some` / `None` 简写（#2652）

core 新增 `Some` 和 `None`：`Some x` 等价于 `Option :some x`，`None` 等价于 `Option :none`，类型推断相同。`calcit edit format` 会把长写法统一改成短写法，格式化后 diff 里会出现大量这类单行变化；含义不变，长写法仍可加载。局部绑定了 `Some`、`None` 或 `Option` 的定义不改写。

因为 core 定义优先于同命名空间的定义，项目里自己定义的 `Some` / `None`（大写开头，少见）会被 core 版本遮蔽，需要改名。

## 0.41.0 Option 上的 nil 判断改为错误 `E_NIL_LITERAL_FORBIDDEN`（#2653）

`None` 是一个值，不是 nil，所以在 Option 值上用 `nil?`、`non-nil?`、`either`，或把 Option 直接放进 `if` / `when` / `or` / `and` 的条件，结果永远是同一个分支。以前这些写法只报 `W_NOMINAL_ENUM_LEGACY_USE` 警告，0.41.0 起在项目代码里报 `E_NIL_LITERAL_FORBIDDEN` 错误，和 `E_NIL_LITERAL_FORBIDDEN` 一样让 `--check-only` 失败、在 `--all-defs` 报告里把定义计为 `failed`。依赖库里的代码不检查。

按意图改写：

| 以前 | 改成 |
| --- | --- |
| `nil? opt` | `.none? opt` |
| `non-nil? opt` | `.some? opt` |
| `either opt fallback`（fallback 是普通值） | `.unwrap-or opt fallback` |
| `either opt fallback`（fallback 有副作用或可能出错） | `match opt ((:some v) v) ((:none) fallback)` |
| `either opt fallback`（fallback 也是 Option） | `.or-else opt $ fn () fallback` |
| `if opt a b`（不需要载荷） | `if (.some? opt) a b` |
| `if opt a b`（需要载荷） | `if-let (v opt) a b` 或 `match opt ((:some v) a) ((:none) b)` |

`either` 只在需要时才求值 fallback；`.unwrap-or` 是普通函数，`Some` 时也会先求值 fallback，所以 fallback 有副作用或可能报错时改用 `match`。`if-let` / `match` 里的载荷名要选一个新名字，避免遮蔽分支里已经用到的同名变量。

`Result` 和应用自己定义的 enum 仍然只报 `W_NOMINAL_ENUM_LEGACY_USE` 警告。

## 0.41.0 直接调用 `option:*` 给警告 `W_OPTION_HELPER_CALL`（#2653）

`option:some?`、`option:none?`、`option:unwrap`、`option:unwrap-or`、`option:map`、`option:and-then`、`option:or-else`、`option:fold` 是 Option 方法背后的内部实现，不是给应用调用的拼写。0.41.0 起，项目代码里直接写这些调用会报 `W_OPTION_HELPER_CALL` 警告。测试运行器遇到警告会拦下，所以带这些调用的测试会失败，需要迁移。core 宏展开出来的调用（例如 `if-let` 展开成 `option:fold`）不报。

| 以前 | 改成 |
| --- | --- |
| `option:unwrap-or opt 0` | `.unwrap-or opt 0` 或 `opt .unwrap-or 0` |
| `option:map opt f` | `.map opt f` |
| `option:fold opt on-none on-some` | `.fold opt on-none on-some` |

其余几个同理，把 `option:` 换成 `.`。接收者能证明是 Option 的调用，可以用 `calcit fix --rule core-option-method-v1` 预览后加 `--apply` 自动改写；这条规则 0.41.0 起也覆盖 `map`、`and-then`、`or-else`、`fold`。证明不了接收者类型的调用会标成 `requires-review`，需要手动改，并先确认接收者确实是 Option。

## 0.41.0 `edit format` 去掉断言里单个类型名的 quote（#2654）

`calcit edit format` 把 `assert-type x 'Number`、`unsafe-coerce raw 'String` 改为裸写的 `Number` / `String`，`assert-type` 里同一命名空间的 Struct / Enum 名和所在定义的泛型名（如 `assert-type p 'Point`、`assert-type x 'T`）也一并改写。以下名字保留 quote，因为裸写会指向别的定义、改变断言的类型：与 `calcit.core` 同名的本地类型（如自定义的 `Result`，裸写 `Result` 指向 core），以及在所在定义里被 `let` / `fn` 参数等局部绑定的同名名字。含义不变，旧写法仍可加载；格式化后 diff 里会出现这类单行变化。

## 0.41.0 已知 Struct 上的 `%{}` 给提示 `W_PERCENT_STRUCT_LITERAL`（#2654）

项目代码里写 `%{} Point (:x 1) (:y 2)`、而 `Point` 是项目或依赖里的顶层 `defstruct`（含 `:refer` 引入和 `lib/Point` 写法）时，检查会给 `W_PERCENT_STRUCT_LITERAL` 提示，建议改用直接构造器 `Point :x 1 :y 2`。直接构造器还会补字段默认值和 `Option :none`；`%{}` 留给编译期解析不出的动态 prototype。这只是提示（Notes），不会让检查或测试失败。

Struct 定义在项目里时，`calcit fix --rule named-struct-constructor-v1` 预览后加 `--apply` 可以自动改写；依赖里的 Struct 需要手动改。以下写法不提示：`let` 绑定的 `defstruct`、函数参数等局部 prototype，`%{} _ …` 匿名 Struct，以及外面包了 `impl-traits` 的定义（它的 schema 是开放的，直接构造器过不了类型检查）。

## 0.41.0 类型名可以写短名，`edit format` 缩短全名（#2677）

普通值定义的 `:schema` 现在也接受短名：`Store` 定义在同一个命名空间、或用 `(app.schema :refer $ Store)` 引入时，写 `quote Store` 即可；用 `:as` 引入时写 `schema/Store`。以前这个位置只认 `app.schema/Store` 这样的全名，而 `Fn`、`assert-type` 等位置早就能用短名。短名按定义所在命名空间解析，顺序是本地定义、`:refer`、`calcit.core`。`calcit edit schema` 遇到解析不到的短名会报错，防止拼错的名字被当成新类型。

`calcit edit format` 会把 schema 里能无歧义缩短的全名改短：同命名空间的 `my.ns/Foo` 和已 `:refer` 的 `lib.ns/Foo` 改成 `Foo`；本地或 `:refer` 里没有同名定义时，`calcit.core/Option` 改成 `Option`；用 `:as` 引入的命名空间改成 `alias/Foo`。本地有同名定义遮住时保留原写法，例如本地定义了 `Result`，`calcit.core/Result` 不会被缩短。0.41.0 只改 `:schema`；从 0.41.1 起代码里的 `assert-type` / `fn-type` 也会缩短，见下文 #2682。含义不变，格式化后 diff 里会出现这类单行变化。

## 0.41.0 删除 `--compat-types`（#2655）

`--compat-types` 曾在迁移期间关闭默认的严格诊断、默认的断言证明预检（#2121）和隐式的 JS FFI `:error` 策略，从 0.31.0 起已标为弃用，现在删除，没有替代。命令行里仍带它的运行、检查和代码生成会在执行前失败，并报 "`--compat-types` was removed in 0.41.0"。`eval` 后面的同名参数属于被求值的内容，不受影响。

迁移方法：

1. 从 CI、`package.json` 脚本和 Makefile 中删掉 `--compat-types`。
2. 运行 `calcit --check-only`，逐项修复报告的类型诊断。需要先看完整清单时用 `calcit --check-only --keep-going`。
3. 旧的 `?` 参数（`E_LEGACY_SYNTAX`）改为末尾的 `Option<T>` 参数；不带 else 的分支（`E_NIL_LITERAL_FORBIDDEN`）改为返回 `Option` 或补上 else 值，见 [strict-nil-migration.md](strict-nil-migration.md)。
4. 程序确实要用开放 `Dynamic` 写法、只想跳过断言证明审计时，用 `--no-proof-audit`；其他严格诊断仍然生效。

`calcit analyze weak-types --only dynamic-method` 仍会列出严格检查会拒绝的全部动态方法调用。它是只读的迁移清单，不决定代码能否通过。`--warn-dyn-method` 与 `--strict-types` 只是重申默认行为。

## 0.41.0 删除 `analyze check-types`、`analyze check-public` 与 `analyze quality`（#2655）

这三个子命令自 0.31.0 起已标为弃用，现在删除。运行旧写法会直接报错，stdout 为空，stderr 写明替代写法，不会读写 Snapshot：

| 删除的写法 | 替代写法 |
| --- | --- |
| `calcit analyze check-types [--only none,partial,full]` | `calcit analyze weak-types --only coverage [--coverage-level none,partial,full]` |
| `calcit analyze check-public --ns <ns> [--deps] [--summary-only]` | `calcit --check-only --ns <ns> [--deps] [--summary-only] [--format edn\|json]` |
| `calcit analyze quality [--baseline <file>]` | `calcit --check-only`（类型正确性）加 `calcit analyze weak-types [--only coverage\|deprecated-call]`（定位迁移项） |

结构化输出的命令名不变：coverage 视图仍是 `analyze.check-types`，`--check-only --ns` 仍是 `analyze.check-public`，按命令名解析的脚本不需要改。

`analyze quality` 没有一对一替代，baseline 文件（如 `config/calcit-quality.cirru`）不再被读取。CI 里删掉这一步和对应的 baseline 文件，由默认严格的 `--check-only` 决定是否通过；需要看剩余迁移项时再运行 `analyze weak-types`。内置 core 的历史 baseline `config/calcit-core-quality.cirru` 也一并删除。

## 0.41.0 删除 `map-kv`（#2655）

`calcit.core/map-kv` 和 Map 方法 `.map-kv` 已删除。调用处会报 removed-name 诊断并指向替代写法：

- 结果仍是 Map、或者要丢弃部分条目：改用 `filter-map-kv`，回调返回 `MapEntryDecision :keep key value` 或 `MapEntryDecision :drop`。
- 要收集成 `List<U>`：改用 `map-list-kv`。

原来 `fn (k v) ([] k (f v))` 的回调改成 `fn (k v) (MapEntryDecision :keep k (f v))`；返回 `nil` 丢弃条目的分支改成 `MapEntryDecision :drop`。

## 0.39.0 `Fn` 里的开放类型需要写理由（#2635）

项目自身定义的 `:schema` 中，`Fn` 签名（含嵌套的参数、返回值里的 `Fn`）用到 `AnyEnum`、`AnyFn`、`AnyStruct`，而该签名和外层签名都没有 `(:open …)` 时，0.39.0 起报 `E_BROAD_TYPE` 错误，每个定义一条；`--check-only`、严格检查（该定义记为 failed）和运行前的预检都会失败。

迁移：能写具体类型的改成具体类型；确实接受任意成员的签名加上理由：

```cirru.no-check
:schema $ quote $ Fn AnyEnum (-> String) (:open :reflect)
:schema $ quote $ Fn Dynamic (-> AnyFn) (:features :js-ffi) (:open :host)
```

多行写法里理由单独一行，写成 `:open :reflect`（不加括号）。理由不改变类型关系和生成代码，只消除对应签名的 `E_BROAD_TYPE`。

项目自身 `:schema` 里不在任何 `Fn` 中的开放类型（例如 `defref` 的 `Ref (Map Tag AnyFn)`）和 `Dynamic` 不报 `E_BROAD_TYPE`，没有理由的仍计入 `W_OPEN_FAMILY` 汇总。依赖库和内置 core 既不报错，也不计入汇总。

## 0.39.0 返回位置和单次使用的 let lambda 也从上下文推断参数（#2637）

函数声明的返回类型是 `Fn` 时，写在返回位置的 lambda（含 `let`/`do` 末尾和 `if` 分支）按该签名得到参数类型；
`let` 绑定后只使用一次的 lambda 按那次使用的期望类型推断。以前这些参数是开放的，现在类型错误会被报告，
例如对 `Task` 参数做数值运算。按报告修正 lambda 体，或在确实需要开放参数时写 `fn-type $ Fn Dynamic …`。

## 0.39.0 删除重复的 `fn-type`（#2636）

lambda 直接传给已声明 callback 类型的位置、写在返回位置，或被 `let` 绑定后只使用一次时，参数类型已能从上下文推断。
`--check-only` 通过后的
`[W_REDUNDANT_HINT_FN]` 汇总列出与上下文完全重复的 `fn-type`，可用
`calcit fix --rule redundant-hint-fn-v1 --format json` 预览，再 `--apply --expect-revision <revision>` 删除。
这只是提示，不会让检查失败。详见 [calcit fix](fix.md)。

## 0.37.0 未绑定的 type slot 改为错误

用到 `*slot` 的定义，如果当前 entry 没有绑定这个 slot，或者绑定成 `Dynamic`，0.37.0 起在所有检查模式下都报 `E_UNBOUND_TYPE_SLOT`，依赖库里的定义也算；`--check-only`、`--incremental`、直接运行和代码生成都会失败。0.36.x 的 `W_UNBOUND_TYPE_SLOT` Notes 随之移除。

迁移：给每个 entry 绑定具名类型，例如 `calcit calcit.cirru config set-type-slot :dispatch-op app.schema/Op`，`--entry test` 等其它 entry 分别绑定。库自己的 demo / test entry 也一样；还没有具体操作类型的库可以先定义一个只给 demo 用的 `defenum Op`。

## 0.37.0 删除裸 `& T` rest 写法和字符串 type slot 绑定

0.36.x 用 Notes 提示的两种旧写法，0.37.0 起加载 Snapshot 时直接报 `E_LEGACY_SYNTAX`，依赖库也算：

- `:schema` 里 `Fn` / `Macro` 的 rest 参数写成裸的 `& T`（如 `Fn Number & Number (-> Number)`），要写成分组 `Fn Number (& Number) (-> Number)`。`W_FN_REST_SPELLING` 随之移除。函数体里 `fn-type` 等类型位置的旧写法暂时照常读取。
- entry 的 `:type-slots` 绑定写成字符串（`|app.schema/Op`）或 tag `:dynamic`，或 slot 名不是 tag，要写成 `:dispatch-op 'app.schema/Op` / `Dynamic`。`W_TYPE_SLOT_STRING` 随之移除。

迁移：用 0.37.0 运行 `calcit calcit.cirru edit format`，两种写法都会自动改写。新写法从 0.36.0 起可用，迁移后的库仍能被 0.36.x 加载。

## 0.37.0 删除带 quote 的复合类型写法（#2583）

只放类型的位置（`assert-type`、`unsafe-coerce`、`decode-map-as` 等解码目标和 `encode-map-as` 编码目标、`defstruct` 字段、`defenum` 载荷、`defunion` 成员、`deftrait` 方法类型）里写成 `quote $ List Number` 的复合类型，0.37.0 起加载 Snapshot 时报 `E_LEGACY_SYNTAX`，依赖库里的定义、`:examples` 和 `:tests` 也算；`calcit eval` 片段同样拒绝。0.36.x 的 `W_QUOTED_COMPOUND_TYPE` Notes 随之移除。

迁移：用 0.37.0 运行 `calcit calcit.cirru edit format`，它把这些位置写成裸的 `List Number`，`:tests` 也一起改写。裸写法从 0.35.2 起可用，所以迁移后的库仍能被 0.35.2 / 0.36.x 加载。

保持不变的地方：Snapshot 的 `:schema $ quote $ Fn …` 存储格式、`calcit edit schema --code 'quote $ …'` 输入、作为值求值的 `quote`，以及小写限定名开头的类型（如 `quote $ reel.typed/State app.schema/Op app.schema/Store`，裸写会被读成函数调用）。

## 0.36.x 变长参数写成 `(& T)` 分组（#2612）

`Fn` / `Macro` 的 rest 参数改为分组写法：`Fn Number (& Number) (-> Number)`，取代 `Fn Number & Number (-> Number)`。旧写法在 0.36.x 仍能读取，含义不变；Snapshot 里的 `:schema` 还用旧写法时，检查会报一条 `W_FN_REST_SPELLING` Notes，给出数量和第一处位置。0.37.0 起改为加载错误，见上文。运行 `calcit edit format` 会把 schema 改写成 `(& T)`。函数体里 `fn-type` 的旧写法照常读取，`edit format` 不会改写函数体，需要时手工改。

同一版本起，固定元数函数也可以传给变长参数的函数类型：`fn(Number, Number) -> Number` 满足 `Fn (& Number) (-> Number)`，见 [静态分析](../features/static-analysis.md)。

## 0.36.x 族约束泛型 `:where (T AnyEnum)` / `(T AnyStruct)`（#2611）

只做反射、又要把调用方的具体类型带回去的函数，可以把 `Fn AnyEnum (-> AnyEnum)` 改成 `Fn T (-> T) (:generics T)` 加 `:where $ T AnyEnum`。调用点必须传具名 enum（`AnyStruct` 则是具名 struct）；传 `Dynamic`、族类型本身、普通值或另一族的成员会报 `W_GENERIC_WHERE_BOUND_MISMATCH`，提示先解码或收窄成具体类型。函数体内 `T` 的值可以继续传给写 `AnyEnum` 的反射函数。旧写法仍可用，这一项是可选迁移。

## 0.36.x type slot 写成 symbol，并且必须绑定到具名类型

entry 的 `:type-slots` 绑定改为 symbol 写法：`:type-slots $ {} $ :dispatch-op 'app.schema/Op`。旧的字符串写法 `|app.schema/Op`、tag 写法 `:dynamic` 和非 tag 的 slot 名在 0.36.x 仍能读取，但会报 `W_TYPE_SLOT_STRING` Notes（0.37.0 起改为加载错误，见上文）；`calcit edit format` 和 `calcit config set-type-slot` 会写成 symbol。

用到 `*slot` 的定义，要求当前 entry 把 slot 绑定到具名类型。未绑定、或绑定成 `Dynamic` 的 slot，在所有检查模式下都报 `W_UNBOUND_TYPE_SLOT` Notes，依赖库里的定义也算（由应用的 entry 负责绑定）；严格模式下项目自身定义的未绑定 slot 仍是 `E_UNBOUND_TYPE_SLOT` 错误。具名类型内部还含 `Dynamic` 的暂时不报。0.37.0 起改为错误，见上文「0.37.0 未绑定的 type slot 改为错误」。

迁移：

```bash
calcit calcit.cirru edit format
calcit calcit.cirru config set-type-slot :dispatch-op app.schema/Op
calcit calcit.cirru config set-type-slot --entry test :dispatch-op app.test-schema/TestOp
```

还没有具体 Op 的库（例如只在 demo 里用 slot 的组件库），给 demo/test entry 定义一个占位的 `defenum`，而不是绑定 `Dynamic`。

## 0.36.0 Option 擦除回 nil 改为错误 `E_NIL_LITERAL_FORBIDDEN`（#2124）

项目自身代码里把已证明的 Option 变回 nil 的写法，即 `.unwrap-or X nil`、`option:unwrap-or X nil` 和 `match` 的 `(:none) nil` 分支，不再是 `W_OPTION_ERASED_TO_NIL` Notes，而是 `E_NIL_LITERAL_FORBIDDEN` 错误：`--check-only` 失败，`--all-defs` / `--ns` 把写它的定义计为 failed，运行和 JS 编译前的默认证明预检也会拒绝。写在项目宏体里的擦除报在宏定义上，修一次即可。依赖库和 core 里的写法不报，所以下游不必等上游发布。

免报位置不变（见下方 0.35.0 一节）：直接作为 JS 宿主调用或 `JsNullish` 形参的实参，以及声明返回 `JsNullish` 的函数的尾部返回值。

迁移：

- 值只被 `or`、`if`、`nil?`、`non-nil?` 测试时，错误的 hint 给出保持结果的 `match` 改写，可以直接替换。
- 其他情况保留 Option 继续传递，用 `match` 处理两个分支，或给出具体的默认值，例如 `.unwrap-or x |` 代替 `.unwrap-or x nil`。
- 确实要把 nil 交给 JS 的，改成直接作为宿主调用的实参，或交给形参声明为 `JsNullish<T>` 的适配函数。

可以先用 `calcit <snapshot> --check-only --all-defs --format json` 列出全部位置（`data.definitions[].diagnostics` 里 `code` 为 `E_NIL_LITERAL_FORBIDDEN` 的项）。

## 0.36.0 裸 `Fn` / `Struct` / `Enum` 改为错误 `E_BROAD_TYPE`（#2504）

项目自身定义里的裸 `Fn`、`Struct`、`Enum`（代码、examples、tests 与 `:schema`）不再是 Notes，而是 `E_BROAD_TYPE` 错误：`--check-only` 失败，`--all-defs` / `--ns` 把写它的定义计为 failed，运行和 JS 编译前的默认证明预检也会拒绝。依赖库里的写法不报，所以下游不必等上游发布。

迁移：写出具体类型（如 `app.schema/Op`、`Fn Number (-> String)`）；确实接受任意成员的位置写 `AnyFn`、`AnyStruct`、`AnyEnum`，它们与裸写法是同一个类型。`defstruct` / `defenum` 的 `:schema` 误写成 `Struct` / `Enum` 的改为 `StructDef` / `EnumDef`。调用点证据（#2566）照常写在错误的 hint 里。

裸 `Trait` 不再报告：它和 `StructDef`、`EnumDef`、`Impl` 一样表示定义值的种类（一个 trait 本身），具体 trait 名表示实现该 trait 的值，没有更窄的写法，所以不是宽泛类型。

## 0.35.1 逐定义报告也做证明审计（#2591）

`--check-only --all-defs` 和 `--check-only --ns` 以前只在所有定义都通过普通检查时才做证明审计，所以一个无关定义的告警会让其他定义的 `E_FN_RETURN_UNPROVEN` 不再出现，这些定义仍计为 passed。现在通过普通检查的定义总会再做审计，未通过的定义保留普通检查的诊断。整体结论不变（原来也是失败），但 passed 计数会变少，迁移统计以新计数为准。

## 0.35.0 显式的宽泛类型 `AnyFn` / `AnyStruct` / `AnyEnum`（#2594）

0.36.0 起裸 `Fn` / `Struct` / `Enum` 是 `E_BROAD_TYPE` 错误（#2504，见上）。确实接受任意函数、任意 struct 或任意 enum 的位置，例如任意参数个数的 memo 回调、对任意 struct 的反射式 diff、承载应用 enum 的库回调，改写成 `AnyFn`、`AnyStruct`、`AnyEnum`。它们与裸写法是同一个类型，改写不改变检查、调用和运行时校验，只是不再报 `W_BROAD_TYPE`。库回调参数写成 `Fn AnyEnum (-> Unit)` 后，下游现有的 `Fn Enum (-> Unit)` 回调照常可传，库和应用不必同步发布。

## 0.35.0 `W_OPTION_ERASED_TO_NIL` 按位置免报并给出改写（#2565）

当时仍是 Notes，不影响检查结论；0.36.0 起改为 `E_NIL_LITERAL_FORBIDDEN` 错误（#2124，见上）。

- 免报按值实际去向判断：作为 JS 宿主调用或 `JsNullish` 形参的实参时免报，经过 `if` / `match` 分支、`let` / `do` 尾部或 `->` 这类宏展开到达也算，例如 `js/console.log $ if c (.unwrap-or x nil) 0`。中间被普通调用消费（`js/f $ str (.unwrap-or x nil)`）或绑定到局部时照常报告。
- 被擦除的值只被 `or`、`if`、`nil?`、`non-nil?` 测试时，hint 给出保持结果的 `match` 改写，例如 `or (.unwrap-or x nil) d` → `match x ((:some v) (or v d)) ((:none) d)`。Some、Some nil、Some false、None 的结果和 fallback 的求值次数都不变，可以直接替换；其他用法没有 hint，需要作者决定默认值或改为传递 Option。没有 else 分支的 `if`、fallback 引用了 `match` 在 `:some` 分支绑定的同名变量、或 `or` / `if` 是局部或项目里的同名绑定时，也不给 hint；同名的局部 `do` / `let` 是普通调用，经过它到达宿主的值不再免报。

## 0.35.0 `W_BROAD_TYPE` 提示调用点传入的具体类型（#2566）

仍是 Notes。函数 `:schema` 参数里的裸 `Enum` / `Struct`，若本次检查到达的调用都传同一个具体类型，提示会直接说出来：

```text
[W_BROAD_TYPE] [Warn] bare `Enum` in :schema accepts any enum … Every call this check reached passes `app.schema/Op` at arg 1. @app.main/dispatch!
  hint: write `app.schema/Op` at arg 1 of `app.main/dispatch!`, then run the definition `:tests` too: calls the check does not reach are not counted
```

回调参数（如 `d!` 的 `Fn Enum (-> Unit)`）按函数体里对它的调用统计，位置写作 `arg 1 → arg 1`。传入多种类型时列出全部，建议 union 或 `:generics`；
有调用传入匿名 `::` 值、Dynamic 或本身就是裸类型的值时不给候选。定义 `:tests` 里的调用不在统计里，改完需要跑测试确认。

## 0.35.0 复合类型可以不写 quote（#2581、#2582）

只能放类型的位置，复合类型现在可以直接写：

```cirru.no-check
assert-type xs $ List Number
decode-map-as raw $ Map Tag Number
defstruct Box (:items $ List Number)
defenum Shape (:some $ List Number) (:none)
defunion Cells String (List Number)
deftrait Show $ .show $ Fn T (-> String) (:generics T)
```

覆盖 `assert-type`、`unsafe-coerce`、`js-cast`、`parse-cirru-edn-as`、`decode-map-as`（及 `try-` 版本）的类型参数，以及
`defstruct` 字段类型、`defenum` 载荷、`defunion` 成员和 `deftrait` 方法类型。两种写法读出的类型和生成的 JS 相同，原来的
`quote $ List Number` 照常可用；`calcit edit format` 会把它们改成不带 quote 的写法（附带的 `:tests` 保持原样）。（这是 0.35.x 的说明；0.37.0 起带 quote 的写法加载时报 `E_LEGACY_SYNTAX`，`edit format` 也改写 `:tests`，见 [0.37.0 一节](#0370-删除带-quote-的复合类型写法2583)。）
表头最后一段以小写开头的限定名（如 `app.lib/box`）与函数调用写法相同，仍写 quote。

注意保留 `$` 或括号：`defenum Shape (:some List Number)` 是两个 payload `List`、`Number`；
`defstruct Box (:items List Number)` 是类型 `List` 加默认值 `Number`，加载时报默认值错误。

## 0.35.0 删除声明宏里带 quote 的类型名（#2516）

`defstruct` / `defenum` / `defunion` 里带 quote 的类型名（`'Number`、`quote Number`、泛型参数 `[] 'T`、约束 `{} $ 'T Debug`）不再接受。
加载 Snapshot 时报错，`eval` 片段在检查前报错：

```text
[E_LEGACY_SYNTAX] app.schema/Point quotes the type name `'Number` in a data declaration; 0.35.0 removed this spelling (#2516). Write `Number` instead, or run `calcit calcit.cirru edit format` to migrate the Snapshot.
```

改法：运行一次 `calcit <snapshot> edit format`。从 0.35.0 起它也改写 `:tests` 里的声明（0.34.4 的 `edit format` 不改测试）。
复合类型 `quote $ List Number` 本来就是当前写法，不受影响。

依赖库同样在加载时检查，所以还在用旧写法的类库要先在类库仓库里运行 `edit format` 并发布新版本，项目才能升级到 0.35.0。
0.34.4 的 `W_LEGACY_QUOTED_DECLARATION_TYPE` 提示随之删除。

## 0.35.0 `&map:diff-triple` 的 Tuple 静态类型与 Cirru 列表转换的 `List CirruNode`（#2549、#2556）

两组 core 返回类型收紧：

- `&map:diff-triple` / `.diff-triple` 的静态返回类型是 `Tuple (Set K) (Map K W) (List (Tuple K V W))`（#2549）。
- CirruQuote `.to-list` 返回 `Option (List CirruNode)`，`.parse-cirru-list` 的成功值和 `parse-cirru-list` 的结果是 `List CirruNode`，不再是 `List Dynamic`（#2556）。
  `calcit.core/CirruNode` 是 0.34.4 新增的递归 union：`defunion CirruNode String $ quote $ List CirruNode`，可以用作 `decode-map-as` 的目标或参数类型。

Tuple 在运行时使用 List 表示。`&map:diff-triple` 的外层三项和公共键记录 `[k old new]` 都是 List，因此对它们调用 `type-of` 会得到 `:list`。静态检查分别保留删除键的 `K`、新增值的 `W`，以及公共键记录的 `K`、`V` 和 `W`（#2755）。

以下写法会触发静态检查错误。

```text
[W_FN_ARG_TYPE_MISMATCH] [Warn] Function `app.diff/count-rows` arg 1 expects type `list`, but got `tuple<set<string>, map<string, number>, list<tuple<string, number, number>>>` ...
```

- 把 `&map:diff-triple` 的结果整体传给 `List` / `List Dynamic` 参数或交给 `map`。
- 把 `List CirruNode` 传给 `List String` 这类更具体的参数。

仍然合法的写法：`&list:nth triple 0`、`count triple`、`let[]` 解构，以及把 `List CirruNode` 传给 `List Dynamic` 参数。
改法：按位置读取 Tuple（`&list:nth` 或 `let[]`），把参数类型改成 Tuple 或 `List CirruNode`，需要字符串列表时先 `decode-map-as` 或用 `match` 按 union 分支读取。

0.34.4 的 `W_0_35_RETURN_TYPE_PREVIEW` 预告检查在 0.35.0 删除：新类型已经是默认类型，原来报成提示的问题现在是普通类型错误。
0.34.4 对 Respo、Recollect、calcit-theme、Calcit Error Viewer 的 main 分支试跑没有命中；Quatrefoil 不使用这些函数。

## 0.35.0 Map 的 `filter` / `map` 回调接收 `Tuple K V`（#2561）

`filter` / `.filter` / `&map:filter` 和 `map` / `.map` / `&map:map` 作用在 Map 上时，回调参数是 `Tuple K V`，不再是 `List Dynamic`，和 `&map:to-list`、`map-list` 一致。
`map` 的回调返回 `Tuple K2 V2`，结果类型是 `Map K2 V2`；以前结果是 `Map Dynamic Dynamic`。

```cirru
map (&{} :a 1) $ fn (pair)
  let[] (k v) pair
    [] (to-string k) (+ v 1)
; => Map String Number
```

回调最后一个表达式是 `[] k v` 字面量时（包括包在 `let` / `let[]` 里的情况），检查器按位置推出 `Tuple K2 V2`，不需要写 `fn-type`。运行时的值不变。

会报错的写法：回调显式声明为 `Fn (List Dynamic) …` 或 `Fn (List String) …`，或 `map` 回调返回一个只知道是 `List` 的值（例如另一个函数的结果）。

```text
[W_FN_ARG_TYPE_MISMATCH] [Warn] Function `calcit.core/map` arg 2 expects type `fn(tuple<:tag, :number>) -> tuple<'K2, 'V2>`, but got `fn(list<dynamic>) -> list<dynamic>` ...
```

改法：把回调参数写成 `Tuple K V`（或去掉 `fn-type` 让检查器推断），用 `let[]` / `&list:nth` 读取；`map` 回调最后返回 `[] key value`，或声明返回 `Tuple K2 V2`。

## 0.34.4 预告 0.35.0 收紧的 core 返回类型（#2564）

0.34.4 的 `--check-only` 在项目用到上面这些函数时，会按 0.35.0 的类型再检查一遍，把新增的问题报告为非阻塞的 `W_0_35_RETURN_TYPE_PREVIEW` 提示。
预告只在 `--check-only` 输出时运行，按源码里出现的函数名触发。升级到 0.35.0 后预告不再存在，见上一节。

## 0.34.4 声明宏里带 quote 的类型名报告提示，0.35.0 删除（#2563）

`defstruct` / `defenum` / `defunion` 里带 quote 的类型名（`'Number`、`[] 'T`）在 0.34.x 仍然可用，0.35.0 起删除。
从 0.34.4 开始，检查时对这类写法报告非阻塞的 `W_LEGACY_QUOTED_DECLARATION_TYPE` 提示，给出定义位置和改写后的声明：

```text
[W_LEGACY_QUOTED_DECLARATION_TYPE] [Warn] app.schema/Point quotes 1 type name(s) in a data declaration; 0.35.0 removes this spelling (#2516). Write `defstruct Point (:x Number) (:y Number)`, or run `calcit <snapshot> edit format` to migrate the Snapshot @app.schema/Point
```

范围是项目自身的定义代码和 examples，与 `calcit edit format` 改写的范围相同，所以运行一次 `edit format` 后提示就会消失。
复合类型 `quote $ List Number` 不报。`:tests` 不报，因为 `edit format` 不改测试；升级到 0.35.0 前需要手动改。
提示不会让严格检查失败。

## 0.34.0 `defstruct` / `defenum` / `defunion` 的类型名不再写 quote（#2516）

这三个声明宏里的类型名现在直接写裸符号，不再需要 `'`：

```cirru.no-check
defstruct Point (:x Number) (:y Number)
defenum Shape (:circle Number) (:point Point) (:none)
defunion CssValue String Number
defstruct Box ([] T)
  {} $ T Debug
  :value T
```

覆盖的位置是 `defstruct` 字段类型、`defenum` 变体 payload、`defunion` 成员，以及 `defstruct` / `defenum` 的泛型参数和 `{}` 约束里的类型变量。struct 字段默认值仍是普通字面量。

带参数的复合类型当时仍然写 quote，例如 `:tags $ quote $ List String`；0.35.0 起可以不写，见上文 #2582。

行为变化：以前裸写的 `Number` 报 ``unknown `Number` ``，裸写的 `Point` 会被当成变量求值，作用域里有同名局部绑定时取到错误的值；现在两者都是类型名。

旧写法 `'Number`、`[] 'T` 在 0.34.x 仍然可用，0.35.0 删除；0.34.4 起检查时报告 `W_LEGACY_QUOTED_DECLARATION_TYPE` 提示。迁移命令：

```bash
calcit <snapshot> edit format
```

它只改这三个声明宏里的类型名：`'Number` 改为 `Number`，`[] 'T` 改为 `[] T`，`{} $ 'T Debug` 改为 `{} $ T Debug`。复合类型 `quote $ List Number` 保持原样，`assert-type`、`:schema`、`deftrait` 等其他类型位置也保持原样。附带的 `:tests` 不改，方便保留旧写法的兼容测试；需要的话手动改。宏或代码生成器里拼出的 `defstruct` 需要手动改为不带 quote 的写法。（这是 0.35.x 的说明；0.37.0 起带 quote 的写法加载时报 `E_LEGACY_SYNTAX`，`edit format` 也改写 `:tests`，见 [0.37.0 一节](#0370-删除带-quote-的复合类型写法2583)。）

## 0.34.0 `--check-only --ns` 运行默认证明审计（#2506）

`--check-only --ns <ns>` 现在和普通 `--check-only` 一样，在所选 definition 通过普通检查后运行默认证明审计。
以前在 `--ns` 下通过、只在入口检查里报出的 `E_FN_RETURN_UNPROVEN`、`E_CALL_ARGUMENT_UNPROVEN` 等，现在在 `--ns` 的报告里出现，对应定义的状态为 `failed`。

### 迁移步骤

1. 运行 `calcit calcit.cirru --check-only --ns <ns>`，逐条按诊断补齐真实合同（例如给顶层 `def` 写 schema）或证明。
2. 需要暂时保留旧行为时加 `--no-proof-audit`，它只跳过证明审计，其余严格诊断不变。

<a id="032-删除-optional-公共-schema-与旧-optional-类型"></a>
<a id="033-删除-optional-公共-schema-与旧-optional-类型"></a>

## 0.33.0 删除 `'Optional` 公共 schema 与旧 Optional 类型（#2233）

0.33.0 删除旧 `Optional<T>`。Snapshot 里任何一处写出 `Optional`（`'Optional`、`calcit.core/Optional`、`(:: 'Optional T)`、`:optional` 字段头）都会在加载时报 `E_LEGACY_SYNTAX`，检查、运行、编辑与格式化都不会继续。错误最多列出 20 处命中（超出部分只给数量），每处带定义路径、所在位置（`:schema`、`:code`、`:examples`、`:tests`）和原写法。同一个 schema 或代码形式里有多处时只列第一处，所以改完后要重新加载，直到不再报错。例如：

```text
[E_LEGACY_SYNTAX] legacy `Optional<T>` was removed in 0.33.0, but `calcit.cirru` still uses it:
  - app.main/legacy :schema `Optional String`
```

覆盖的位置包括函数与 `def` 值的 `:schema`、`defstruct` 字段、`defenum` 变体 payload、局部 `fn-type` 的参数与返回、`assert-type` / `unsafe-coerce` 的目标类型，以及 `parse-cirru-edn-as` / `decode-map-as` 等解码目标。Map 或宏合同里名为 `:optional` 的键不算命中，只检查它的值。

同时删除的还有：

- `optionally` 的退场提示（tombstone）。0.33.0 起它是普通的未定义名字。
- `analyze weak-types --intent declared-optional` 与质量基线的 `declaredOptional` 计数。传入 `declared-optional` 会报错并说明已删除；旧基线文件里的 `:declaredOptional` 仍可读取，但不再参与比较，也不再写出。`analyze weak-types` 的 JSON / EDN 报告去掉 `summary.intents.declared-optional`，`schema_version` 随之从 8 升到 9，按版本号解析报告的脚本需要一起更新。
- `E_LEGACY_OPTIONAL_SCHEMA` 与 `W_LEGACY_OPTIONAL_TYPE` 两条过渡诊断，由加载期的 `E_LEGACY_SYNTAX` 取代。

本版本不新增自动改写规则，`calcit fix` 不会改 schema：`Optional<T>` 混合了“Calcit 内缺失”和“宿主 nil”两种语义，只能逐处选择。

### 迁移步骤

1. 用 0.32.x 的 `calcit` 定位：`calcit calcit.cirru --check-only` 的 `Notes:` 列出 `W_LEGACY_OPTIONAL_TYPE`，严格模式下公共函数 schema 报 `E_LEGACY_OPTIONAL_SCHEMA`。也可以直接用 0.33.0 加载一次，读 `E_LEGACY_SYNTAX` 列出的位置。
2. 按语义逐处选择新类型：Calcit 内的缺失值用 `Option<T>`，失败原因用 `Result<T,E>`，副作用用 `Unit`，只有 JS 宿主边界才用 `JsNullish<T>`。业务默认值、`Dynamic` 放宽与 `unsafe-coerce` 不由工具选择。
3. 0.33.0 无法加载仍含 `Optional` 的 Snapshot，所以用 0.32.x 的 `calcit edit schema` 与 `calcit tree` 系列命令完成改写（建议写成一个 `edit transaction`，先 dry-run，再带返回的 revision 应用），再升级到 0.33.0 运行测试与目标后端检查。

| 旧写法 | 新写法 |
| --- | --- |
| 参数 `quote $ Fn (Optional String) (-> Unit)` | `quote $ Fn (Option String) (-> Unit)`，调用方传 `Option :some value` / `Option :none` |
| struct 字段 `(:value $ quote $ Optional Number)` | `(:value $ quote $ Option Number)`，缺省时写 `Option :none`，构造时可用 `nil->option` 包装已有的可能为 nil 的值 |
| 返回 `quote $ Fn T (-> $ Optional T) (:generics T)`（来自 nil 的结果） | `quote $ Fn T (-> $ Option T) (:generics T)`，函数体里用 `nil->option` 转换 |
| 读取 JS 宿主属性的 `Optional<T>` | `JsNullish<T>`，转换时用 `js-nullish->option` |
| `fn-type $ Fn (Optional Number) ...` 的局部函数 | 参数改为 `Option Number`，或去掉可空声明并在调用前用 `when` / `nil?` 收窄 |

参数或字段从 `Optional<T>` 改为 `Option<T>` 后，函数体也要一起改：`Option :none` 不是 `nil`，`nil? (Option :none)` 为 false，原来的 `nil?` / `some?` / `if value` 判断会静默走错分支而不报类型错误。把这类判断改成 `match`（`(:some v)` / `(:none)`）或 `Option` 的方法（如 `.fold`、`.unwrap-or`）。如果旧代码曾把 `nil` 当作“有值”传递，改写后要显式决定它对应 `Option :none` 还是 `Option :some nil`。

`nil->option` 仍是显式桥：`nil` 得到 `Option :none`，其余值得到 `Option :some value`，已有的 `Option` 不会被展开。它的 schema 改为 `Fn T (-> $ Option T) (:generics T)`。推导出的 nil 合并（例如 `nil->option $ if c x`）得到 `Option<T>`，字面 `nil` 得到 `Option<Never>`，可以赋给任意 `Option<T>`。宿主 `JsNullish<T>` 仍不被接受，需要先 `js-present?` 收窄，或在接受不透明 payload 合同后用 `js-nullish->option`。

### 限制

- 无 else 的 `if` / `when`，以及 `nil` 与具体值的分支合并，不再有可书写的类型。严格模式（默认）下，凡是用到它的值都报 `E_NIL_LITERAL_FORBIDDEN`：调用和方法实参、声明了具体返回类型的函数结尾，以及 0.33.0 新增的 `let` 初始化。`let ((v (if c x))) ...` 这类写法要改成 `nil->option`、`Option :some` / `Option :none`，或补上 else。`--compat-types` 下只给 `W_NIL_TYPE_DEBT` 提示，`let` 绑定按 Dynamic 处理。见 [值位置的无 else 分支与 nil 合并改为严格错误](#0310-值位置的无-else-分支与-nil-合并改为严格错误)。
- 仍然允许的位置：结果被丢弃的语句位置、`nil->option` 的实参（得到 `Option<T>`）、声明为 `JsNullish<T>` 的参数与返回值（逐个分支检查 payload）、`Dynamic` 返回。编译器在这些位置内部保留分支的 payload 作为检查证据，但它不是类型，schema 写不出来，也不能作为 struct 字段或解码目标的数据合同。
- 删除前已对已知下游（Respo/alerts.calcit、Phlox-GL/phlox、Erigeron/edn-renderer、TopixIM/diary 等）完成迁移；未列出的仓库、私有仓库与非默认分支不在普查范围内，升级前请先按上面的步骤自查。
- core 内部 `&` 原语的 schema 不属于公共 API，不在本节范围。

## 0.33.0 `Tuple` 改为定长元组类型，删除 `tuple?` / `tuple-enum`（#2479）

`Tuple` 现在是定长、按位置异构的 List 类型，例如 `quote $ Tuple Number String`，用法见
[类型使用指南](../type-guidance.md#定长元组-tuple)。它和旧的 tuple 值模型（现在的 Enum）无关：

- core 里抛出“已删除”错误的占位定义 `tuple?` 和 `tuple-enum` 已删除。残留调用在检查时报告未知名字，告警给出替代写法：
  `tuple?` 改为 `enum?`（值）或 `enum-def?`（定义），`tuple-enum` 改为 `enum-definition`。
- 小写 `:tuple` 仍是 Enum 的旧拼写并会被拒绝；旧 `&tuple:*` API 的 `W_REMOVED_DATA_API` 提示和 `calcit fix` 规则不变。
- 以前 schema 里写 `'Tuple` 会被当作 `Enum`；现在单独的 `Tuple` 会报错，要求写出元素类型。表示 Enum 的地方改写为 `Enum`。
- 在声明为元组的位置，`nth t 0` 返回该位置的值本身，不再包 `Option`；下标必须是范围内的字面量。

没有元组 schema 的代码行为不变：元素类型不同的 `[]` 字面量仍推断为 `List Dynamic`。

迁移方式：这两个名字没有 `calcit fix` 规则，因为 `tuple?` 需要按场景选 `enum?` 或 `enum-def?`。先找到残留调用，

```bash
calcit query search 'tuple?' --source project --exact
calcit query search 'tuple-enum' --source project --exact
```

搜索结果的 `Path` 指向那个名字本身。按结果中的定义和路径逐处替换这个名字，用 `--expect` 确认改的是原来那个节点；判断定义时把 `enum?` 换成 `enum-def?`。最后跑一遍 `calcit --check-only --all-defs`：

```bash
calcit tree replace app.main/kind-label --path @3.1.0 \
  --expect 'quote tuple?' --code 'quote enum?'
```

## 0.33.0 内部 `&cirru-quote:to-list` 只接受列表根（#2435）

旧的内部入口 `&cirru-quote:to-list` 签名声明返回 List，但在 0.32.x 及更早版本中，叶根会返回 token
String，strict 检查因此可能把一个 String 当成 List 放行，运行时才在后续操作里崩溃。从 0.33.0 起，
它只接受列表根；遇到叶根时 native 与 JS 都报类型错误，不再返回 String：

```text
&cirru-quote:to-list requires a list root, but received the leaf `x`; use .to-list for Option<List> or .leaf-text for the token
```

公开方法不变：`.to-list` 对列表根返回 `(:some rows)`、对叶根返回 `:none`；`.leaf-text` 对叶根返回
原始 token 文本（不解析前导冒号或竖线）、对列表根返回 `:none`。`.leaf-text` 现在使用新的内部
`&cirru-quote:leaf-text` 读取 token，这个内部入口对列表根同样报错，应用代码不要直接调用。

迁移方式：先用 0.32.x 搜索直接调用旧入口的位置，

```bash
calcit query search '&cirru-quote:to-list'
```

再把依赖叶根返回 String 的写法改成公开方法，例如把
`if (string? (&cirru-quote:to-list node)) …` 改为先用 `.leaf?` 或 `.leaf-text` 区分叶根：

```cirru
let
    node $ cirru-quote token
  match (.leaf-text node)
    (:some text) text
    (:none) $ match (.to-list node)
      (:some rows) rows
      (:none) (raise "|unreachable: a CirruQuote root is a leaf or a list")
```

只处理列表根的调用（例如整个文件的解析结果、顶层表达式）结果不变。

## 0.33.0 按调用点检查 let 绑定的 lambda（#1655）

`let` 绑定的 lambda 字面量如果没有写 `fn-type`，参数没有类型。以前调用它时不会用实参类型检查函数体，
下面的代码能通过严格检查，运行时才在 `inc` 里出错：

```cirru.no-check
let
    g $ fn (h x) (h x)
  g inc |abc
```

现在每个调用点都会用实参类型把 lambda 体再检查一遍，和立即调用 `(fn (h x) (h x)) inc |abc` 的检查方式相同。
上例在 `(h x)` 处报 `W_LOCAL_FN_ARG_TYPE_MISMATCH`，消息末尾注明是哪个调用点的实参类型：

```text
[W_LOCAL_FN_ARG_TYPE_MISMATCH] [Warn] calling `h` arg 1 expects type `:number`, but got `:string` at app.main/main!
  Expression: (h 'h 'x) (with the argument types of the call to `g` at app.main/main! @3.2)
```

只报告实参在函数体里被拒绝的情况（参数类型不匹配、把非函数当函数调用）；同一个 lambda 可以被不同类型的实参调用，
所以函数体自身的其他提示（例如某个模式匹配不到这一次的输入）不会因此重复报告。以下情况不做这一步：
实参类型都未知；调用时用 `&` 展开参数；lambda 的参数里有 `?` 可选参数或 `&` 剩余参数；lambda 里已经写了 `fn-type`。
lambda 体里再调用别的 let lambda 时会继续逐层检查，遇到递归回到自身或嵌套超过 4 层就停止。

升级时如果出现这类新告警，先确认调用点传入的值和函数体期望的类型是否一致：多数情况下是运行时确实会出错，
也可能只是和推断出的类型冲突（见下面 map 的例子，运行时能通过）。按实际意图修改实参，或给 lambda 写 `fn-type`。

已有的规则同样会作用到函数体里：例如 `data $ {} (:x 1) (:y 2)` 推断为值是 `:number` 的 map，
直接写 `assoc data :step1 true` 本来就会报 `W_FN_ARG_TYPE_MISMATCH`，现在通过 let lambda 间接调用也会报。

## 0.33.0 解码目标里的旧类型写法改为提示，并由 `edit format` 改写（#2497）

0.32.0 关闭旧类型写法时，`decode-map-as`、`try-decode-map-as`、`parse-cirru-edn-as`、`try-parse-cirru-edn-as`
和 `js-cast` 的目标类型没有纳入，`decode-map-as raw $ :: 'List 'Dynamic` 这类写法既不报错，`edit format` 也不改写。
现在检查时对这些位置报告非阻塞提示，`edit format` 会改写它们：

```text
[W_LEGACY_SYNTAX] [Warn] the `decode-map-as` target type `:: 'List 'Dynamic` uses the retired `::`/tag type syntax; write `quote $ List Dynamic` instead, or run `calcit edit format` to migrate the Snapshot
```

迁移命令：

```bash
calcit <snapshot> edit format
```

提示不会让严格检查失败。含值引用的形式（如 `:: 'List Person`）没有等价的精简写法，保持原样，也不提示。

<a id="broad-type-advisory"></a>

## 0.33.0 裸 `Enum` / `Struct` / `Trait` / `Fn` 报告提示（#2505）

类型位置里的裸 `Enum`、`Struct`、`Trait`、`Fn` 只约束“某个 enum / struct / trait / 函数”，具体内容按 Dynamic 处理。
现在检查时报告非阻塞的 `W_BROAD_TYPE` 提示，指出位置并建议写具体类型：

```text
[W_BROAD_TYPE] [Warn] bare `Enum` accepts any enum and drops its variants, so payloads read back as Dynamic; name the concrete enum, such as `Option Number` or `app.schema/Action`. Write `AnyEnum` where any enum is intended. @app.main/on-op @3.1.1
```

迁移步骤：

1. 运行 `calcit <snapshot> --check-only`，在 Notes 中找到 `W_BROAD_TYPE`。
2. 按用途改写：dispatch 处理函数的 `Fn Enum (-> Unit)` 改为应用的操作 enum，如 `Fn app.schema/Op (-> Unit)`；
   `reel.typed/State Enum Store` 写出操作类型；回调的裸 `Fn` 写出签名；库需要把调用方的具体类型原样传回时改用 `:generics`
   类型变量（类型变量不限定为 enum，不能当作 `Enum` 的等价写法）。
3. `defstruct` 的 `:schema` 若写成 `Enum` 或 `Struct`，改为 `StructDef`；`defenum` 的改为 `EnumDef`。
4. 每改一批，重新运行检查和测试。

提示不会让严格检查失败，`edit format` 不会自动改写。后续非 patch 版本计划把它升级为错误。

<a id="format-ternary-tree-removal"></a>

## 0.33.0 删除 `&format-ternary-tree`（#2193）

0.31.0 弃用的 `&format-ternary-tree` 原计划在 0.32.0 删除，因 0.32.0 只做语法收口而顺延到 0.33.0。
它返回的是 native List 当前 FingerVec 表示的调试文本，不是三叉树，也不是稳定的数据格式。
删除前对 46 个生态仓库的默认分支重新普查，源码、附带测试与宏都不再调用它；
Explain Ternary Tree 已改为在项目内自己构造教学用的树。

残留调用在检查时报告未知名字，告警给出删除版本和改写方式：

```text
[Warn] unknown `&format-ternary-tree` in app.main/show, locals {}; `&format-ternary-tree` was removed from calcit.core in 0.33.0, use `to-lispy-string` to show a List (`format-cirru-edn` for EDN data); it returned FingerVec debug text, so build an explicit tree model to teach tree structure
```

迁移方式与 [弃用说明](#format-ternary-tree-deprecation) 中的表格相同：调试显示 List 的值用 `to-lispy-string`，
它接受任意值；`format-cirru-edn` 只接受能转成 EDN 的数据（例如含 `&unit` 的 List 会报错）。演示树结构时在项目里显式构造叶子与分支。没有替代名字，也没有对应的 `calcit fix` 规则。

JS 发射原先专门为这个 native-only helper 做的可达性检查（拒绝从入口可达的调用、跳过未被引用的定义）一并删除，
其他 native-only 内建的处理方式不变。

## 0.32.0 类型签名只用 quote 精简写法（#2450）

Snapshot 里的 `:schema` 和代码类型位置不再接受 `:: 'Fn $ {} (:args …) (:return …)`、`:: 'List 'Number`、
`:number` 这类旧写法，加载时报 `E_LEGACY_SYNTAX` 并给出对应的精简写法。迁移命令：

```bash
calcit <snapshot> edit format
```

它把 `:schema` 改为 `quote $ Fn String (-> Number)`，把 `assert-type`、`defstruct`、`defenum`、`deftrait`
里的类型改为 `quote $ List Number`，把 `fn-type` 改为不带 quote 的 `fn-type $ Fn String (-> Number)`
（只标记异步时为 `fn-type Async`）。值引用（如 `:: 'List Person`）和只写部分字段的 hint 保持原样。
`calcit edit schema` 等编辑命令仍接受旧写法，写回时存为精简写法，并提示 `W_LEGACY_SYNTAX`。
（0.35.0 起复合类型也可以不写 quote，见上文 #2581、#2582。）

`calcit query type`、`query type-at`、`query schema`、`query def`、`query peek`、`query defs --signatures` 和 `query context`
也用精简写法显示类型，例如 `List Number`、`Fn String $ -> Number`，JSON 里的 `canonical_type`、`inferred_type`、
`canonical_schema` 与 `tree` 同样如此；没有精简拼写的形状仍显示规范 EDN。脚本里按旧文本（如 `':: 'List 'Number'`、`"'Number"`）
匹配查询结果的，需要改为新写法。`calcit query type` 的参数也可以直接写 `List Number`、`Map String (List Number)` 或单个类型名 `Number`。

## 0.32.0 已知回调检查调用参数数量

有具体 `Fn` 合同的回调，调用时必须满足声明的参数范围。此前 `Fn(Number) -> Number`
被写成 `callback 7 8` 时，严格检查可能通过，直到 native 或 JS 执行才报错；现在会在源调用处
以现有 `W_LOCAL_FN_ARG_TYPE_MISMATCH` 拒绝，零参数回调、局部别名、捕获和计算出的回调同样适用。
已知函数的字面量 List 展开也会检查展开后的数量，例如单参数函数的 `f & ([]) 6 7`。

修复调用时按实际业务合同删去多余实参或补齐缺失实参。若业务确实需要不同签名，需同步修改
函数实现、调用方和测试；不应扩大 Dynamic 或通过类型标记掩盖参数错误。

```cirru
let
    invoke $ fn (callback)
      fn-type $ Fn
        Fn Number $ -> Number
        -> Number
      callback 7
  assert= 8 $ invoke $ fn (value) (inc value)
```

末尾 `Option<T>` 的省略语法及显式 `Some`/`None`、带 `:rest` 的可变参数调用继续遵守原合同。
只保存或传递裸 `Fn` 不会被假定为零参数签名；无法确定长度的展开仍使用现有证明与运行时边界。
本项属于 0.32.0 的新拒绝行为，0.31.1 发布版不含此收紧。

## 0.32.0 native 的 `identical?` 按引用比较（#2448）

native 解释器上的 `identical?` 此前退化为值相等，与 JS 的 `===` 不一致：分别构造、内容相同的值在 native
返回 `true`，在 JS 返回 `false`。现在两端一致：nil、布尔、数字、字符串和 tag 按值比较；List、Map、Set、
Struct、Enum 值（包括 `Option`、`Result`）、Ref、Buffer 和函数按引用比较，只有同一个值才 `identical?`。
数字比较同 JS：`NaN` 与自身不 identical，`0` 与 `-0` identical。

```cirru
let
    xs $ [] 1
  assert= true $ identical? xs xs
  assert= false $ identical? xs $ [] 1
  assert= false $ identical? (first xs) (first xs)
  assert= true $ = (first xs) (first xs)
```

`first`、`get` 等返回的 `Option` 每次调用都是新值，不能用 `identical?` 比较两次调用的结果。迁移时按原意选择：
比较内容改用 `=`；保留元素身份比较时先解包 Option，再对元素调用 `identical?`。没有改变内容的
`decode-map-as` 继续返回原值，`identical?` 保持成立。

## 0.32.0 删除两参数 `fn-type f schema`（#2378）

0.31.0 在 `--check-only` 的 `Notes:` 中以 `W_LEGACY_HINT_FN_TARGET` 提示的两参数形式现已删除。写出
`fn-type f schema` 会在预处理时于目标 `f` 的源码位置报 `E_LEGACY_SYNTAX`，不再运行或生成代码。
迁移方式不变：把类型移到定义 `f` 的函数体内。

```cirru
let
    double $ fn (n)
      fn-type $ Fn Number (-> Number)
      &* n 2
  assert= 6 $ double 3
```

升级前可以先用 0.31.x 运行 `calcit calcit.cirru --check-only`，确认 `Notes:` 中没有 `W_LEGACY_HINT_FN_TARGET`。
函数体内的单参数 `fn-type $ Fn …` 与 `fn-type Async` 不受影响。

## 0.31.0 读取旧存档中的 CirruQuote

旧存档中的 `CirruQuote` 直接通过公开接收者方法读取。`.to-list` 对列表根返回
`Some<List<Dynamic>>`，对叶根返回 `None`；`.leaf-text` 对叶根返回原始 token 的
`Some<String>`，对列表根返回 `None`。`.list?` / `.leaf?` 可查询根的形状。

下面用字面量代替已经从存档取出的 `saved`，实际迁移时保留原 `:tree` 值：

```cirru
let
    saved $ cirru-quote (a (b c))
  match (.to-list saved)
    (:some tree) tree
    (:none) (raise "|Expected a list-root saved tree")
```

输入是新的源文本时，使用 String `.parse-cirru-list` 并处理 `Result`：

```cirru
match (.parse-cirru-list "|a (b c)")
  (:ok rows) rows
  (:err message) (raise message)
```

存档里的 `:code` 可能已与 `:tree` 不同，迁移转换的是保存的树，保留原 storage key、字段、
空列表及 token 文本，不清空缓存或重新解析 `:code`。树成员仍是异构的 String/List 数据，
消费具体成员时使用受检解码或形状守卫。方法与示例可通过现有命令查询：

```bash
calcit query type "'CirruQuote"
calcit query def calcit.core/cirru-quote:to-list --raw
```

旧 `&cirru-quote:to-list` 是内部兼容入口，0.31.x 与 0.32.x 保留其已有行为；叶根实际返回 String，
旧签名不能作为 List 的证明。应用迁移到公开方法；0.33.0 起它对叶根报错，见上文
「0.33.0 内部 `&cirru-quote:to-list` 只接受列表根」。完整数据形状和用法见 [Cirru EDN](../data/edn.md)。

## 0.31.0 默认检查证明 Dynamic 的流向（#2121）

`--check-only`、直接运行与 `js` 编译前的默认预检查现在先做一次断言证明审计，
语义与 `calcit strict` 一致：返回值声明为具体类型、但实际来自 `Dynamic`（或未证明的值）的函数报
`E_FN_RETURN_UNPROVEN`；把未证明的值传给声明了具体参数类型的函数报 `E_CALL_ARGUMENT_UNPROVEN`。
以前普通检查会把这类流向静默放行，只有 strict workflow 能发现。审计只在普通检查通过后运行，普通检查能发现的问题仍报原来的诊断；审计结束后编译结果恢复，
运行与代码生成仍使用普通编译输出；宏展开位置（如 `defimpl`、`cond`）的告警按 strict 的规则过滤。

迁移方式：

- 值确实是开放数据时，把 schema 写成 `Dynamic`；声明为 `Dynamic` 的参数、返回值和局部值不受影响。
- 值来自外部输入时，在边界处用受检 decoder 或 kind 守卫收窄，再交给具体类型的函数，例如
  `if (string? value) value (raise |expected string)`。`assert-type` 不能证明 `Dynamic` 输入
  （`E_ASSERT_TYPE_UNPROVEN`）。
- `:js-ffi` 适配器里 `unsafe-coerce raw 'String` 这类非 host 目标不算证据，返回值会报
  `E_FN_RETURN_UNPROVEN`；改用上面的 kind 守卫，host 对象用 `js-cast`。`:erased-cache` 适配器不受影响。
- 只想保留其余严格诊断、暂时跳过这项审计时，加 `--no-proof-audit`。它只关闭断言证明审计，
  其它严格诊断照常；Calcit 仓库里 `calcit/test.cirru` 这类语言特性测试程序就这样运行：

```bash
calcit calcit.cirru --no-proof-audit --check-only
```

- 0.31.0 当时还可以用 `--compat-types` 暂时回到旧行为；该选项已在 0.41.0 删除，见 [0.41.0 删除 `--compat-types`](#0410-删除---compat-types2655)。

## 0.31.0 泛型工厂与局部别名证明（#2414）

空状态工厂显式声明 `<Item,Store>(Store) -> EmptyBox<Item,Store>` 时，调用可以从已有的具体参数、返回或 `assert-type` 合同取得本次的 `Item`，不必把原有精确测试改成 Dynamic。不同调用独立实例化；真实输入、回调输出与 trait 约束仍需通过检查。目录读取等 intrinsic 的返回模板继续由实际构造器决定，不能用期望类型替换。

局部别名的临时证明会在 `set!` 或未知作用后失效。以前仅凭初始化时的空字段证明，可能错误地接受已被替换成开放数据的局部值；现在这类程序会被拒绝。升级时让受检值保持不变，或在最后一次写入之后对实际数据使用受检 decoder／守卫，再将它交给具体类型合同；不要复用写入前的断言或添加强转。

## 0.31.0 类型擦除缓存的恢复边界 `:erased-cache`（#2358）

memo 表一类缓存把值存成 Dynamic，取回时要恢复成调用方的类型。strict 下普通函数里的
`assert-type` 不能证明 Dynamic 到泛型的转换（`E_ASSERT_TYPE_UNPROVEN`），而 `unsafe-coerce`
以前只允许出现在 `:js-ffi` 范围内。现在可以把恢复点收拢到一个小 adapter，给它的结构化 `Fn`
schema 声明 `:features $ #{} :erased-cache`：

```bash
calcit edit schema 'app.memo/memo-by1' --add-feature erased-cache
```

在这个词法范围内，`unsafe-coerce value 'R` 被允许，并且 strict 证明把目标类型当作这个恢复点的合同；
调用方不需要声明该 feature。它不授予任何 JS FFI 能力（`js-cast`、host 访问、Dynamic 调用 lint 均不受影响），
`:js-ffi` 里的非 host 目标也仍然不算证据。strict workflow 继续把这些转换列为 `explicit-unsafe`
待审项。只在值确实来自同一份类型擦除存储、且写入方已受类型约束时使用；
外部输入仍应走受检 decoder。

## 0.31.0 Struct 来源守卫使用名义身份

`&struct:matches?` 及其上的 `struct-match` 在目标具有已知定义来源时，现在检查原始
`namespace/definition` 与数据合同。两个 namespace 中同名、同字段但来源或字段类型不同的
Struct 不再相互匹配；旧实现可能让普通/严格检查通过，却在 JS 中把 String 当作 Number 使用。
别名、字段更新、附加 impl 与同来源同合同的热重载继续匹配，不需要改成低层调用。

升级时核对依赖旧结构匹配的分支，特别是反序列化数据：无来源的 EDN Struct 不能冒充已知项目类型。
若确实要恢复具体类型，显式转成 Map 后交给已有受检 decoder，并处理失败；不要仅按打印名称、
插入 `assert-type`、强转或填默认值恢复旧结果。编译器不自动选择这种业务迁移。

无来源的局部 pattern 仍保留名称/字段布局匹配，但不会建立名义类型证据；泛型 pattern 不证明
具体 payload。需要读取类型字段时，使用已知非泛型定义的来源 guard 或明确的参数化合同。

## 0.31.0 kind 守卫不再证明泛型返回（#2187）

声明 `Fn<T>(T) -> T` 的函数在 `(list? x)`、`(map? x)` 等 kind 守卫之后，只能返回 `x`
本身或直接绑定到它的局部别名。新构造的同类值（例如 `[] |wrong`）不再被当作满足 `T`：
旧检查会放行，调用方按 `List<Number>` 使用结果时，native 才报错，生成的 JS 则静默返回
String。现在普通检查、严格检查、native 与 JS 编译都在该定义处报 `E_FN_RETURN_UNPROVEN`
或 `E_ERASED_GENERIC_RELATION`。

依赖这一旧许可的定义需要说明真实关系：返回同一个接收者时保留 `T`；返回不同成员类型时写出
参数化合同（如 `List<T> -> List<String>`）；需要保持接收者类型的操作使用已有 trait 约束
（如 `Sliceable`、`Countable`、`Emptyable`）。不要用 `assert-type`、`unsafe-coerce`
或更宽的 Dynamic 换回旧结果。

core 合同随之调整：

- `rest` 声明 `:where $ {} $ 'T ([] 'Sliceable 'Countable)`，空接收者原样返回。List、
  String 和实现这两个 trait 的类型继续保留原类型；Number 等没有这些能力的实参从运行时报错
  改为检查期报 `W_GENERIC_WHERE_BOUND_MISMATCH`。
- `assoc`、`dissoc`、`dissoc-in` 的函数合同改为开放的 Dynamic 分派，与 `assoc-in`、`update`
  一致。接收者类型已知时，调用照旧降到 `&list:assoc`、`&map:assoc`、Struct 字段写入等精确
  合同，结果类型与成员检查不变；接收者是泛型 `T` 或未知类型时，结果为 Dynamic，改用接收者
  的 `.assoc` / `.dissoc` 方法或参数化合同后再按具体类型使用。

升级时运行 `calcit --check-only --all-defs`，按诊断位置逐个修改定义合同或改用方法调用。

## 0.31.0 trait 描述值不再冒充实现实例

`deftrait` 返回的描述值与参数合同中的 trait 能力现在分开推断。接收 `'Greeting` 或要求 `T: Greeting` 的函数需要真正实现 Greeting 的值，不能传入 `Greeting` 描述值；这种调用会在检查或编译入口被拒绝，不再等到 native / JS 执行时才失败。经过局部别名、泛型转发或回调也不会获得不存在的实现。

升级时先核对参数的用途：如果需要调用实例方法，传入附加了匹配 impl 的实例；如果只是保存、传递或检查描述值，使用现有 `'Trait` 值合同。不要把实例合同扩大成 Dynamic，也不要加入强转。描述值的身份相等、容器存储、正常模块引用及 `&trait-call` 的描述值参数继续保留；显式调用的接收者仍须满足所选方法合同。

## 0.31.0 增量更新携带定义元数据（#2178）

`calcit edit inc --added/--changed` 现在把完整 `CodeEntry`（代码以及 `:schema`、`:doc`、`:examples`、`:ffi`、`:tags`）写入
`.compact-inc.cirru`，`cr watch` 应用后的类型合同与冷启动相同；只改元数据的定义也用 `--changed` 生效，并让依赖它的编译缓存失效。
旧的纯代码条目（裸 `quote`）仍被接受：修改定义只替换代码并保留已加载的元数据，新增定义以 Dynamic、无 doc/ffi/tags 开始，
watcher 会提示 code-only 条目数量。

升级时让 watcher 与写入增量文件的 CLI 使用同一版本：旧版 watcher 无法读取新的 `CodeEntry` 条目，会报 `failed to convert to cirru code`
并跳过本次更新，此时重启为新版本即可。自行生成增量文件的编辑器可以继续写纯代码条目，若要同步元数据，按
[Hot Swapping](hot-swapping.md) 中的格式改写为与 Snapshot 相同的 `%{} 'CodeEntry` 记录。

## 0.31.0 `js-cast` 接受带成员的 callable 宿主（#2153）

`js-cast` 现在接受 `typeof` 为 `function` 的宿主值，例如 Axios、Day.js 的默认导出，Luxon `DateTime` class，
以及 Chalk、http-proxy 一类带方法的函数导出：只要 trait 声明的字段存在、方法可调用，就返回同一个对象，
方法调用保留原 receiver。为绕过旧限制而写的 JS 委托对象或 `unsafe-coerce` 可以改回
`js-cast value 'Trait`，改写后用目标后端实际运行一次相关适配器。Calcit 函数、容器与名义值仍被拒绝；
只依赖 `name`、`length`、`call` 等通用函数成员的 trait 无法用来检查 callable。

## 0.31.0 泛型调用保留开放输入

同一次泛型调用会综合实参的类型证据，再检查参数与推断返回类型。将 `Map<Tag, Bool>` 与明确声明的
`Map<Tag, Dynamic>` 传给 `merge`、`.merge` 或相同合同的普通函数时，结果保持 `Map<Tag, Dynamic>`，
不再因为较窄参数排在前面而错误保留 Bool；Tag key 与 Map 结构仍然可用。

开放数据可以继续保存和传递，但读取后不能仅靠 Bool 返回声明或 Bool fallback 证明该值是 Bool。
遇到现有的调用或返回证明诊断时，用 `query type-at` 核对实际 payload，在使用位置通过已有的
decode、模式匹配或谓词守卫收窄。不自动加入 unsafe、更宽 Dynamic 或业务默认值。
两个相互冲突的封闭输入不会仅为通过检查而合成 Dynamic；Ref 的不变性、回调参数的逆变关系、
调用方泛型身份与 trait 约束仍须分别成立。运行时合并顺序及覆盖行为不变。

## 0.31.0 回调保留已确定的泛型返回关系

回调的参数与返回合同分别检查。对于 `<Elem, Acc>(List<Elem>, Acc) -> Acc` 的折叠函数，
回调返回累加值 `acc` 可以保持合同；直接返回成员 `item` 则不能证明任意 `Elem` 就是 `Acc`。
这类错误现在在源码返回位置报告已有的 `E_ERASED_GENERIC_RELATION`，不再让 String 初值
在运行时静默变成 Number。前缀 `foldl`、`.foldl`、后缀方法及线程宏使用相同的关系。

升级时核对累加器实际返回值；如果算法确实要求成员与累加器同型，声明真实的同一泛型，
否则保留独立类型并返回满足累加器合同的值。不要仅为通过检查增加强转、Dynamic 或默认值。
仍待推断的调用泛型继续从真实参数与回调结果求解，空初值和合法的不同型累加器不受影响。

## 0.31.0 删除已弃用的 CLI 入口（#2033）

0.29.0、0.29.2 与 0.30.0 标为弃用的合并入口在 0.31.0 删除。调用已删除的入口时，CLI 在解析参数之前失败：退出码非 0，stdout 为空，stderr 只有一行，例如
`` `calcit tree insert-after` was removed in 0.31.0; use `calcit tree insert --at after`. See docs/run/upgrade.md. ``，Snapshot 与 cursor 状态都不写入。
`edit transaction` 中使用已删除的操作时，整个事务在写入前失败，报错为
`` Transaction operation N uses `tree insert-after`, which was removed in 0.31.0; use ... ``。

升级前在 0.30.x 上运行一遍 CI、`package.json` 脚本与 Agent 指南中的命令：stderr 里仍出现 `[Deprecated]` 的行就是需要迁移的入口。

| 已删除 | 替代 |
| --- | --- |
| `analyze dynamic-methods` | `analyze weak-types --only dynamic-method` |
| `analyze deprecated` | `analyze weak-types --only deprecated-call`（envelope `command` 仍为 `analyze.deprecated`） |
| `analyze count-calls [--sort count\|name]` | `analyze call-graph --counts [--sort count\|name]` |
| `analyze call-graph-diff <ref>` | `analyze call-graph --diff <ref>` |
| `analyze js-escape`、`analyze js-unescape` | 无；JS 代码生成的转义规则不变 |
| `query pkg` | `query config`（`# Project configuration` 标题之后的 `Package:` 行给出包名） |
| `query modules` | `config modules` |
| `query host-procs` | 无 |
| `tree insert-before` / `insert-after` | `tree insert --at before` / `--at after` |
| `tree insert-child` / `append-child` | `tree insert --at prepend-child` / `--at append-child` |
| `tree swap-next` / `swap-prev` | `tree swap --with next` / `--with prev` |
| `tree batch-delete --paths …` | `edit transaction`，每个路径一条 `tree delete`，下标从大到小 |
| `cursor parent` / `child` / `next` / `prev` / `forward` / `backward` / `back` | `cursor move parent` / `child` / `next` / `prev` / `forward` / `backward` / `back` |
| `cursor clear-anchor`、`cursor region` | `cursor anchor clear`、`cursor anchor show` |
| `cursor mark` / `goto` / `rm-mark <name>` | `cursor marks set` / `go` / `drop <name>` |
| `cursor copy` / `cut` / `paste` / `clear-clipboard` | `cursor clipboard copy` / `cut` / `paste` / `clear` |
| `cursor slurp-next` / `slurp-prev` / `barf-last` / `barf-first` / `duplicate` | `cursor apply slurp-next` / `slurp-prev` / `barf-last` / `barf-first` / `duplicate` |
| `edit rm-example <ns/def> <index>` | `edit examples <ns/def>` 写入剩余示例 |
| `edit ns-doc <ns> <doc>` | `edit ns <ns>` 写回修改了 `:doc` 的 `query ns <ns> --format cirru` 数据 |
| `docs read-lines <file> [--start n] [--lines n]` | `docs read <file> [--start n] [--lines n]` |
| `cirru show-guide` | `docs read cirru-syntax.md` |
| `config version` | `caps version get/set/bump`（`config set version` 仍报错） |
| `query def --json`、`query schema --json`、`tree show --json` | `--format json`（推荐 `--format edn`） |
| `analyze call-graph`、`effects-graph` 的未知 `--format` 值 | 改为报错 `Expected human (or text, tree), edn, or json`；不再回退到文本输出 |

`cursor anchor`、`cursor marks`、`cursor clipboard` 的无动作写法，以及 `cursor apply` 的操作名（`insert-before`、`swap-next` 等）不是已删除的入口，保持可用。`--format text` 与 `--format tree` 在图命令上仍等价于 `human`。`query search-expr --json` 描述输入编码，不受影响。

迁移命令示例：

```bash
calcit calcit.cirru analyze weak-types --only deprecated-call --ns-prefix app. --format edn
calcit calcit.cirru analyze call-graph --counts --sort name --format edn
calcit calcit.cirru config modules
calcit calcit.cirru tree insert app.main/main! --at after --path '@1.0' --code 'quote (println |done)'
calcit calcit.cirru tree swap app.main/main! --with prev --path '@1.1'
calcit calcit.cirru edit transaction --dry-run --format edn --code '[["tree","delete","app.main/f","--path","@3.2"],["tree","delete","app.main/f","--path","@3.1"]]'
calcit calcit.cirru cursor move next --count 2
calcit calcit.cirru cursor clipboard paste --at before
calcit calcit.cirru query def app.main/main! --format json
calcit calcit.cirru docs read common-patterns.md --start 100 --lines 50
```

### 仍保留的已弃用入口

下列入口仍然可用，并继续在 stderr 输出一行 `[Deprecated]` 提示。#1566 的盘点显示 calcit.std、js-ffi、respo 等生态仓库的 CI 或脚本仍在调用它们，删除前需要先完成下游迁移：

| 保留 | 替代 | 保留原因 |
| --- | --- | --- |
| `analyze check-types` | `analyze weak-types --only coverage` | js-ffi 的脚本仍调用 |
| `analyze check-public --ns <ns>` | `--check-only --ns <ns> [--deps]` | calcit.std、js-ffi、respo 的 CI 仍调用 |
| `analyze quality` | `--check-only` 与 `analyze weak-types` 视图 | calcit.std、js-ffi、respo 的 CI 仍调用；仍依赖 baseline 的项目需要先清零 |
| `ffi export --json` | `ffi export --format json` | calcit.std 的 FFI inventory 流程仍使用 |
| `--strict-types`、`--compat-types` | 去掉选项（默认即严格）；修复报告的诊断 | 仓库的生态严格模式检查脚本仍依赖 |

## 0.31.0 Enum 原语检查已知接收者类型

`&enum:nth` 与 `%::` 按声明的参数合同检查第一个参数：`&enum:nth` 需要 Enum 值，`%::` 需要
Enum 定义。已知类型不符的接收者（例如声明为 `List<String>` 的参数）在严格检查阶段报告现有
`W_PROC_ARG_TYPE_MISMATCH`，不再等到运行时失败。Enum 值、名义 Enum 值（如 `Option`、`Result`）
与动态 prototype 的用法不变。

```text
let
    good $ fn (xs)
      fn-type $ Fn Enum (-> Tag)
      &enum:nth xs 0
  good $ :: :ns |demo
```

遇到该诊断时，用 `query context` 与 `query type-at` 核对接收者，修正参数声明或生产者，使其提供真实的
Enum 值。没有新固定 fix 规则，也不通过 unsafe 或更宽 Dynamic 掩盖类型错误。

## 0.31.0 切片终点使用 Option

`slice` 和 `.slice` 的终点统一为 `Option<Number>`。省略终点仍切到末尾；显式终点使用
`Option :some end`，显式切到末尾使用 `Option :none`。不再用 `nil` 或 `?` 参数表示终点。

```cirru
assert= ([] 2 3) $ slice ([] 1 2 3 4) 1 (Option :some 3)
assert= ([] 2 3 4) $ slice ([] 1 2 3 4) 1
assert= |😀 $ .slice |A😀中 1 (Option :some 2)
assert= |😀中 $ .slice |A😀中 1 (Option :none)
```

迁移时保留 receiver 与起点，只把原显式数字终点包装成 `Option :some`；不要重复求值终点表达式。
函数值、线程宏、附带 tests/examples 和模块中的实现也需要审阅。自定义 `Sliceable` 实现的第三个
参数声明为 `Option<Number>` 并匹配 `:some` / `:none`；trait 不再假定一个必需三参数实现支持二参数。
List/String 的内部适配器使用同一合同，原 `&list:slice` / `&str:slice` 原语仍接收数字终点。
字符串的 Unicode 标量单位、List 的范围错误和参数求值顺序不变。

先用 `query usages calcit.core/slice`、`query search .slice --exact`、`query tests` 和
`query examples` 检查真实源码与附带区域，再用现有 transaction 的 dry-run、scoped revision
实施项目级迁移，运行完整 strict、原语义测试和实际目标后端。没有新固定 fix 规则，也不通过
unsafe、更宽 Dynamic 或默认终点掩盖类型错误。

## 0.31.0 JS 局部赋值保持已有类型合同

`set!` 写入局部变量时，普通检查与严格检查共同验证原 binding 的完整类型关系。
泛型 `T` 是调用方已经选择的类型，不是每次赋值时可重新推断的槽；不能把新构造的
`List<String>` 或独立 `U` 写入 `T`，再靠返回声明伪装成原类型。kind 守卫也不改变原赋值合同。
不成立的写入在赋值的 source 位置报告现有 `E_CALL_ARGUMENT_UNPROVEN`。

同一 `T` 的替换和明确开放合同仍可使用。不自动加入类型断言、unsafe、默认值或更宽 Dynamic；
旧代码遇到错误时，用 `query context` 和 `query type-at` 核对赋值两端，再修正生产者或受检转换，
通过 guarded transaction、完整 strict 和实际 JS 回放验收。`set!` 仍属于 `:js-ffi`，
不会因此变成 native/WASM 的通用赋值语法。

## 0.31.0 rest 调用保留元素合同

普通函数和 external-object trait 方法使用同一份 rest 元素合同。方法声明 `:rest 'String`
后，可以传零个或多个 String，也可以在必需前缀参数之后使用 `& items` 展开 `List<String>`；
展开仍只求值一次，方法返回值保留原声明与实参共同证明的类型。

局部函数、具名函数和显式 `&call-spread` 不再跳过已知的 spread 元素检查。
`List<Number>` 不能传给 `rest String`，即使旧普通检查曾经通过；错误沿用现有参数类型诊断，
定位到调用者源码。先用 `query context` 核对 callee 的固定参数和 `:rest`，再修正列表生产者，
或在真实开放边界逐元素检查、转换；不要用更宽 Dynamic 或 unsafe 掩盖冲突。

`Dynamic` 或 `List<Dynamic>` 进入具体参数时仍须先收窄，`fix` 预览不会跳过当前类型错误。
无法完整展开的调用仍检查已知前缀；显式 `&trait-call` 按选中方法的参数合同检查，而不是借用
分发原语的开放签名。rest 方法实现的 List 绑定不再被误算成一个必需实参。

未知长度的列表不能证明缺少的必需前缀参数；不能独立证明的开放或多重 spread 仍保留原有
审阅要求。JS host 方法仍需显式 `:js-ffi` 与 external-object 合同，不因此获得 native/WASM 支持。

## 0.31.0 内部 Map / Set 解构保留成员类型

`&map:destruct` 直接返回已有的 `MapDestruct<K,V>`，`&set:destruct` 直接返回
`SetDestruct<T>`。公开 `destruct-map` / `destruct-set` 的签名和行为不变，业务代码优先使用公开入口。
这项变化仅属于 0.31.0，不改变 0.30.1 的 `Option<List>` 内部合同。

直接调用内部入口的代码应改为匹配独立字段，而不是从 `Option :some parts` 的开放 List 取值：

```cirru
match (destruct-map $ {} (:count 1))
  (:some key value remaining-map)
    assert= (Option :some value) $ get ({} (:count 1)) key
  (:none) (raise |expected-entry)

match (destruct-set $ #{} false)
  (:some item remaining-set) (assert= false item)
  (:none) (raise |expected-member)
```

Map 的 key、value、剩余 Map 和 Set 的成员、剩余 Set 分别保留输入的泛型关系，不再经过
`List<Dynamic>`。空集合仍使用对应 enum 的 `:none`；非空集合中的 nil、false、0、空字符串
或 Option 值仍是存在的成员。输入保持不变，成员选择顺序仍未指定。native、JS、WASM/WASI
使用相同的字段顺序；各目标的其他限制不变。

用 `query usages`、`query tests` 和 `query examples` 核对直接调用及附带区域，再通过
`edit transaction --dry-run` 和返回的 scoped revision 修改实际匹配分支，运行完整 strict、原测试
及真实目标后端。旧结果被存储、作为函数值传递或经过宏生成时，需要审阅完整消费链；不新增
固定改写规则，也不通过断言或 unsafe 把旧 List 当成名义结果。

## 0.31.0 定义根节点去掉额外 List 包装

Snapshot 中的具名声明直接作为定义根节点：`["defn","increment",["n"],...]`，不是 `[["defn","increment",["n"],...]]`。后一种形状此前可能通过检查，却在 JS 模块 import 时立即调用函数，产生参数错误；现在会在预处理或 tree 写回时拒绝，并指出定义位置。

先用 `calcit query def app.config/increment --format edn` 和 `calcit tree show app.config/increment --path ''` 核对实际 AST。仅当确认是多余包装时，通过现有编辑事务 dry-run、scoped revision 将内部声明提升为根节点，再运行完整 strict、项目测试和目标后端验证；不批量猜测、自动删除函数体内的调用，也不放宽 schema。查询旧源码和修复操作仍可用，合法匿名函数调用与 quoted data 不变。

## 0.31.0 拒绝守卫保留后续类型证据

在函数体或 `let` 中，运行时守卫拒绝不匹配的值后，后续表达式可以使用正常继续路径已经证明的类型：

```cirru
defn call-value (f args)
  when (not $ fn? f)
    raise |expected-function
  f & args
```

这里 `f` 的输入仍可声明为 `Dynamic`，`args` 为 `List<Dynamic>`；运行时错误、参数求值顺序和调用次数不变。
`number?` 等已有谓词也适用，例如拒绝非 Number 后使用 `.inc`。编译器分析展开后的控制流，`assert` 和直接 `if` 不需要各自的特殊规则。立即调用的函数可以使用当前证据，参数求值中的写入仍会使证据失效。只读 `loop` 也可沿用入口证据；可能修改捕获值并通过 `recur` 重入的循环会在撤销入口临时证据后重新检查，需要在每轮使用前检查，或显式绑定独立的已检查值。

### 限制

- `fn?` 只证明值是函数；需要具体回调参数、返回值或 async 合同时，仍须提供并验证完整函数类型。
- 变量重绑或可能修改捕获变量的调用会使临时证据失效，后加 `assert-type` / `fn-type` 不延长证据寿命。
- 可能逃逸的闭包不继承捕获变量的临时证据；可在守卫后绑定独立的已检查值，再为闭包声明真实输入与返回合同。
- 自定义同名谓词或正常返回的拒绝分支不能提供内置谓词的类型证据。

## 0.31.0 值位置的无 else 分支与 nil 合并改为严格错误

无 else 的 `if` / `when`，以及一支是 `nil`、另一支有具体值的 `if`，作为调用或方法实参、或作为声明了具体返回类型的函数结尾时，严格模式（默认）报 `E_NIL_LITERAL_FORBIDDEN`，`--check-only` 与运行都会失败。`--compat-types` 下降为 `W_NIL_TYPE_DEBT`，只在 Notes 中列出。`let` 初始化只列出 `W_NIL_TYPE_DEBT` 提示，不阻塞：绑定后的值仍可用 `nil?` 收窄或交给可空参数，而每一处非可空的使用都已在使用点被拒绝。没有默认分支的 `case` / `cond` 在未匹配时抛出错误，不会得到 nil，因此不在此列。类型检查的其余结果与 0.30 相同：这类分支在 0.33.0 删除 `Optional<T>` 之前仍按旧 `Optional<T>` 合并参与所有合同检查，因此原本被拒绝的程序仍被拒绝，部分原本按 `W_*_TYPE_MISMATCH` 报告的位置改报 `E_NIL_LITERAL_FORBIDDEN`。

| 旧写法 | 新写法 |
| --- | --- |
| `take-num (when ok x)`、`{} (:k (if-not ok f))` 等实参 | `Option :some x` / `Option :none` 并改参数合同；或补显式 else 值 |
| `if ok x nil` 作为实参或具体返回类型的结尾 | 返回 `Option :some x` / `Option :none`；已有的可能为 nil 的值用 `nil->option` 包装；确属宿主边界的返回声明为 `JsNullish<T>` |
| `let ((y (when ok x))) …`（提示） | `let ((y (if ok (Option :some x) (Option :none)))) …`，或补显式 else 值 |

迁移前可运行 `calcit calcit.cirru --check-only`，按错误位置逐处修改，修改前后用 `calcit edit` / `calcit tree` 事务（dry-run、revision 守卫）并跑测试；业务默认值由人选择，不由工具补。当时需要分批迁移可暂用 `--compat-types`；该选项已在 0.41.0 删除。

已知受影响的下游位置：Triadica/triadica-space 的 `triadica.comp.drag-point/comp-drag-point`（`:on-mousemove $ if-not ignore-moving? (fn …)` 作为 `{}` 的实参）。改写成 `if ignore-moving? nil (fn …)` 属于 nil 合并，同样被拒绝。可选的修改：

- 在 else 分支放一个不做事的处理函数：`:on-mousemove $ if ignore-moving? noop-move (fn …)`，`noop-move` 的参数与返回类型和原来的 `fn …` 相同，函数体只返回该合同要求的空结果。
- 只在需要时加这个键：先构造不含 `:on-mousemove` 的 `{}`，再 `if ignore-moving? props (assoc props :on-mousemove (fn …))`。

### 限制

- 语句位置的 `if`（结果被丢弃）、`nil->option` 的实参、声明为可空（`JsNullish<T>` 或旧 `Optional<T>`）的参数与返回值、`Dynamic` 返回、`calcit.core` 的分支不报告。
- 完全由宏写出的分支（`if` 及其操作数都来自宏定义）不报告；库宏把调用者的表达式包进无 else 的 `if` 时，在调用处报告，例如 `defmacro maybe (c x) (quasiquote (if ~c ~x))` 用作 `str |x (maybe flag |b)`，修改方式是用 `nil->option (maybe flag |b)` 得到 Option 再处理（例如 `.unwrap-or`），或让宏带上 else 值。
- `let` 初始化在 0.31–0.32 只给提示，但直接写在实参里的 `nil? (if flag 1)` 仍是严格错误；0.33.0 起 `let` 初始化同样是严格错误，见 [0.33.0 删除 `'Optional`](#033-删除-optional-公共-schema-与旧-optional-类型)，改用 Option 或补 else。
- 直接作为 JS FFI 调用实参（如 `js/console.log (if flag 1)`）的无 else 分支同样被拒绝，`W_OPTION_ERASED_TO_NIL` 对宿主实参的豁免不适用于这里；需要补 else 值，或交给形参声明为 `JsNullish<T>` 的适配函数。
- 只识别直接写在上述位置的分支；回调或函数字面量中没有声明具体返回类型的结尾、`assert-type` 的操作数、`and` / `or` 的结果与通过 `set!` 写入的值不报告。
- `let` 初始化的提示只在检查通过时显示在 Notes 中（0.33.0 起只在 `--compat-types` 下出现）。
- `nil->option` 的参数类型与 `.?-field` 的结果类型不在本节改动范围。0.33.0 删除 Optional 时，前者改为泛型 `T`，后者是 schema 写不出的内部 `T?`，见 [0.33.0 删除 `'Optional` 公共 schema 与旧 Optional 类型](#033-删除-optional-公共-schema-与旧-optional-类型)。

<a id="032-调用-dynamic-值须先收窄"></a>

## 0.31.0 调用 Dynamic 值须先收窄

静态类型为 Dynamic 的值被直接调用时（例如 schema 为 `Fn [Dynamic] -> Dynamic` 的 `defn cd (x) (x 1)`），
此前所有检查都放行，运行时才报 `cannot be used as operator`。0.31.0 起这类调用报告 `W_DYNAMIC_CALL`，检查不再通过。
多缩进一层写出的 `((.unwrap-or …))` 也会因此暴露。

| 旧写法 | 新写法 |
| --- | --- |
| `(f x)`，`f` 为 Dynamic | `if (fn? f) (f x) (raise …)` |
| 参数 schema 写成 `'Dynamic` 的回调 | 改为函数类型，如 `quote $ Fn Number (-> String)` |

调用头由宏自己生成的调用、声明 `:js-ffi` feature 的定义里对宿主函数的调用不受影响。宏把调用方写的值放到调用头时（如 `-> 1 f` 展开为 `(f 1)`）仍会报告，因为被调用的值来自调用方。

<a id="032-恒真条件诊断"></a>

## 0.31.0 恒真条件诊断

Calcit 只把 `nil`、`false` 与 `&unit` 当作假值，所以 `if (count xs) …` 在 `xs` 为空时仍走 then 分支，
`if s …` 在 `s` 为空字符串时也一样。0.31.0 起，条件的静态类型已证明为 Number、String、List、Map、Set、
Struct 或函数时，`if`、`when`、`cond`、`and`、`or` 会报告 `W_CONSTANT_TRUTHY_CONDITION`，严格检查不再通过。
`Bool`、`Optional`、`JsNullish`、Dynamic 与类型变量不报；`and` 的最后一个操作数作为返回值，也不报。

| 旧写法 | 新写法 |
| --- | --- |
| `if (count xs) …` | `if (empty? xs) …`（交换分支）或 `if (> (count xs) 0) …` |
| `if s …`（String） | `if (blank? s) …`（交换分支） |
| `when items …`（List） | `when-not (empty? items) …` |
| `or n 0`（Number） | `n`；默认值永远不会被选中 |

若这个值原本可能缺失，说明 schema 写窄了：改为 `Option` 并用 `.unwrap-or` 或 `match` 处理。

<a id="0320-get-in-返回-result"></a>
<a id="get-in-result"></a>

## `get-in` 返回 Result（0.31.0-alpha.1）

`get-in` 此前返回 `Option<Dynamic>`，但中间值不是集合时（例如路径 `[] :a :b` 遇到 `:a` 的值是 `1`）会抛异常，
签名无法说明这一点。main 的 `0.31.0-alpha.1` 配对预发布已提供 `Result<T, PathError>`；`0.30.1` 维护线仍保留 Option 合同。三种结果都在类型中：

| 情况 | 返回值 |
| --- | --- |
| 找到值 | `Result :ok value` |
| 路径缺失，或遍历中遇到 `nil` | `Result :err (PathError :missing)` |
| 中间值不是 Map、List、String 或 Enum | `Result :err (PathError :shape message)` |

遍历 Struct 字段仍会抛错，已知 Struct 字段继续使用 `(:field value)`。完整类型的接收者配合字面量路径时，
编译期展开只会产生 `:missing`，推断类型为 `Result<T, PathError>`。`update-in` 传给 updater 的仍是 `Option`。

迁移步骤：

1. 运行 `calcit calcit.cirru --check-only`。旧写法在 Result 上调用 Option 方法、`match` 的 `:some`/`:none` 分支、
   `option:*` 函数形式以及声明 `Option` 返回值的 schema 都会报类型错误，按诊断逐处修改。
2. 常见改写：

   | 旧写法 | 新写法 |
   | --- | --- |
   | `.some? $ get-in x path` | `.ok? $ get-in x path` |
   | `.none? $ get-in x path` | `.err? $ get-in x path` |
   | `match (get-in x path) (:some v) … (:none) …` | `match (get-in x path) (:ok v) … (:err _e) …` |
   | `option:unwrap-or (get-in x path) d` | `.unwrap-or (get-in x path) d` |
   | schema `:: 'Option 'T` | `:: 'Result 'T 'PathError` |

3. `.unwrap-or`、`.map`、`.and-then` 在 Result 上同名可用，调用文本不变；但 `.and-then` 的回调此后须返回
   `Result`。注意 `.unwrap-or` 在形状错误时会返回默认值，而旧版本会抛异常；需要把形状错误当作程序错误时，
   用 `match` 区分 `PathError :missing` 与 `PathError :shape`。
4. 弃用的 `some-in?` 同步改为 `.ok?`，形状错误时返回 false。

<a id="032-option-不再擦回-nil"></a>

## 无效 import 不再被内建名称掩盖（0.32.0）

使用 `generate-id!` 等内建函数时，同名 `:refer` 若指向不存在的 Calcit namespace 或
definition，预处理会产生警告并使严格检查、JS 生成失败。此前裸名称直接选择内建函数，
因此错误的 import 也可能检查通过；函数的运行行为与内建优先级不变。

先用 `calcit query ns <namespace> --format edn` 查看真实 `:require`。若需要内建实现，
通过 `edit imports` 或带 `--overwrite` 的 `edit add-import` 删除同名过期项；若需要模块实现，
修正来源后使用 `alias/generate-id!` 或完整限定名，不依赖 `:refer` 覆盖内建。
修改先做 transaction dry-run，并携带返回的 scoped revision，再运行原有严格检查、
definition tests 和目标 backend 构建。无需新增 fix 规则或更换 ID 算法。

诊断沿用预处理警告通道，指出声明的目标、实际内建来源和所属定义。
有效导入不触发被遮蔽实现的编译或求值；未使用的导入、JavaScript exports 和宿主过程
仍遵循原有加载/FFI 规则，见[内建名称与模块实现](project-structure.md#内建名称与模块实现)。

## Option 不再擦回 nil（0.31.0 提示，0.32.0 阻塞）

`.unwrap-or X nil`、`option:unwrap-or X nil` 与 `match X … ((:none) nil)` 把 Option 还原成 nil-or-T：
签名写着 Option，运行时仍是可能为 nil 的值，后面的 `nil?`、`either` 照旧工作，缺失值的旧语义原样保留。
接收者的类型已证明为 Option 时，0.31.0 起 `--check-only` 在 Notes 里列出 `W_OPTION_ERASED_TO_NIL`。它暂时只是提示，检查和运行都照常通过；生态库迁移完成后，计划在 0.32.0 改成阻塞的警告。
payload 有具体类型时，这种写法本来就被参数检查拒绝；新诊断补上的是 payload 为 Dynamic、`nil` 被当成合法默认值的情形。

| 旧写法 | 新写法 |
| --- | --- |
| `.unwrap-or (get props :alpha) nil` 之后接 `either`、`non-nil?` | 保持 Option 往下传，在使用处 `.unwrap-or` 给出业务默认值，或用 `match` 分别处理 |
| `match x ((:some v) v) ((:none) nil)` | 让函数返回 Option，调用方处理两个分支 |
| 把缺失值交给 DOM 或其他宿主 API | 在 `:js-ffi` 适配函数里把转换写成宿主调用的直接参数，传给形参声明为 `JsNullish` 的函数，或让适配函数的返回类型声明为 `JsNullish` |

宏展开生成、在源码里没有对应位置的调用，直接作为 JS 宿主调用参数的写法（`js/…` 全局、`.!method` 原生方法的前缀与后缀调用、`new`、`js-array`、`js-object`、`js-set`/`aset`、external-object 方法的前缀与后缀调用、目标为宿主属性的 `set!`），直接作为形参声明为 `JsNullish` 的函数参数的写法，以及返回类型声明为 `JsNullish` 的函数中的尾部返回写法不报告：这些位置把 nil 交给 JS 宿主是声明过的合同。同一函数里的业务绑定初始化和其他非尾部表达式仍会报告。`:js-ffi` feature 本身不再豁免整个定义。Nil passed directly as a JS host call argument stays quiet; only tail-return expressions are exempt in functions declaring a `JsNullish` return, while local business initializers remain advisory. The `:js-ffi` feature alone no longer exempts a whole definition. `either`、`or`、`if-let` 之后才出现的 nil 不在识别范围内。
迁移前可用 `calcit calcit.cirru analyze weak-types --only option-nil-roundtrip` 列出全部位置。

<a id="format-ternary-tree-deprecation"></a>

## 0.31.0 弃用 `&format-ternary-tree`，0.33.0 删除

List 已改用 FingerVec 存储，`&format-ternary-tree` 只是沿用了旧名字：它返回 native List 当前 FingerVec 表示的调试文本，例如 `&format-ternary-tree $ distinct $ range 2` 得到 `{} _ {0 1}`，而不是旧的三叉树结构。这段文本随运行时实现变化，不是数据格式，解析它得到的“树节点”是错的。

0.31.0 起该定义带 `:deprecated` 标记，`calcit query def calcit.core/&format-ternary-tree` 的文档说明它是 FingerVec 诊断与删除版本，`calcit analyze weak-types --only deprecated-call` 会列出调用点。运行行为不变：native 照常返回字符串，JS 发射与 WASM 仍然拒绝，JS 的报错末尾注明它已弃用、将在 0.32.0 删除。

这个 helper 在 0.33.0 删除（原计划 0.32.0，见 [删除说明](#format-ternary-tree-removal)），不提供替代名字，也不在编译器里恢复旧格式或解析兼容层。按用途迁移：

| 旧用法 | 改写为 |
|---|---|
| 演示或教学三叉树结构 | 在项目里显式构造树的数据模型（叶子与分支），不依赖 Calcit 内部表示 |
| 显示 List 的值 | `to-lispy-string`；数据能转成 EDN 时也可用 `format-cirru-edn` |
| 有意查看当前内部表示 | 0.32.x 及更早版本内临时使用，升级到 0.33.0 前移除调用 |

删除前提与 [兼容入口的退场节奏](#兼容入口的退场节奏) 相同：已知活跃下游默认分支的源码、附带测试/示例与宏生成代码不再调用，删除前重新普查。

### 限制

- 这次只增加弃用标记与文档，`calcit fix` 没有对应规则。
- 宏仍可在 native 编译阶段调用它，到 0.33.0 一并删除。

<a id="032-select-keys-跳过缺失键"></a>

## 0.31.0 `select-keys` 跳过缺失键

`select-keys` 此前给源 Map 里不存在的键写入 `nil`，返回值的类型虽然是 `Map<K, V>`，里面却可能有不属于 `V` 的 nil。
0.31.0 起缺失的键直接跳过：

```cirru
assert= (&{} :a 1)
  select-keys (&{} :a 1 :b 2) ([] :a :missing)
```

之后用 `get` 读取缺失键得到 `none`，与此前读到 `some nil` 不同。依赖返回值里一定有某个键的代码，改为对结果 `get` 后用 `match` 或 `.unwrap-or` 处理。

## 0.31.0 匿名定义使用自身函数合同

Snapshot 中以 `fn` 为根节点的定义可以直接使用自身 CodeEntry 的 `Fn` schema；普通检查和完整 strict workflow 都会把其中的参数类型与 trait 约束用于函数体推断，无需为了通过 strict 在函数体重复写相同的 `fn-type`。
例如 Number 参数可直接参与数值运算，带 `Countable` 约束的泛型参数可直接调用 `.count`。
`query type-at` 同样使用这些参数信息，查询方法调用时不再把已有 trait 约束误报成 Unknown 或动态派发错误。

返回类型仍由实现校验：声明返回 `Option<Nil>` 的函数应返回 `Option :none`、`Option :some nil` 或另一个符合合同的 Option，不能直接返回 `nil`；声明返回 Number 也不能掩盖实际返回的 String。
错误会在原定义位置报告，不必等到 JS 调用时排查。

函数体中的 `fn-type $ {} (:async true)` 继续声明异步调用；JS 中得到 Promise，schema 的返回类型描述其完成值。异步函数仍不能用作要求同步返回的回调。
这些校验不代表普通检查与 strict 的所有开放类型证明已统一；显式 Dynamic 的具体使用仍应运行完整 strict workflow 验证。

## 0.31.0 校验 fn-type 的实际合同位置

需要为局部实现补充签名时，在函数体开头使用 `fn-type $ {} (:args $ [] 'String) (:return 'String)`。两参数形式 `fn-type f $ {} ...` 暂时保留兼容：已有完整签名必须能证明请求的合同，无签名 `fn` 仍走旧的元数据补充路径。迁移时把合同移到实际函数体，随后直接传递或调用 `f`。
函数体的 Map 不包 `:: 'Fn`。0.32.0 起 CodeEntry schema 改用 `quote $ Fn …`，函数体写 `fn-type $ Fn …`，见本页开头的说明。
旧版静默接受的错误 schema、非函数目标、与已有签名矛盾的注解、零参数或多余参数现在会在预处理时报错；`fn-type schema (fn ...)` 不是回调包装器。
将这种旧写法迁移为直接传递 `fn`，并把正确 Map 注解写进它的函数体；不要加 unsafe 或假设返回声明能证明一个 Dynamic 可调用。
合法元数据表达式继续返回 Nil，这不是业务缺失值，不需要迁移为 Option。

CodeEntry 已有 `Fn` 合同时，函数体 Map 中省略的 `:args`、`:return`、`:generics`、`:where`、`:rest` 和 `:kind` 保留定义原值；例如只补 `:return` 不会清掉已有参数类型和 trait 约束。
同一函数的两份合同可以使用不同的泛型名字：当显式重叠的参数、返回或 rest 类型能够证明一一对应时，CodeEntry 的 `C` 与 body Map 的 `T` 表示同一个变量，省略的返回和 trait 约束也沿用这个对应。对应关系由类型结构决定，不按名字、声明顺序或相同 trait 猜测；无需为了通过检查重命名用户的类型参数。
嵌套函数不重新声明 `:generics` 时可以捕获外层变量；重新声明同名 `T` 则拥有独立身份，不能返回外层值来冒充这个新 `T`。普通检查和独立返回证明都保留这个区别，查询及诊断仍展示源码名字。
泛型只出现在返回类型时也保留其关系：声明 `Fn<T>() -> List<T>`、实际返回空 List 的函数，可以只补相同的 `:return`，或重复完整的同一份合同，不需要增加虚构参数或改成 Dynamic。
两处同时写出的合同不能互相矛盾：函数体不能把公开 Number 输入当作 String，也不能自行增加调用方没有承诺的 trait 能力。冲突以 `E_SCHEMA_DEF_MISMATCH` 定位到实际 hint 调用；宏生成的声明使用项目调用来源。
显式 `:args` / `:rest` 还须符合真实参数列表；固定参数不能靠注解变成收集剩余实参的 List。现有 async 和 feature 声明继续保留。
每个函数只写一份直接的 body Map 注解；重复的 `fn-type $ {} ...` 会报 `E_SCHEMA_DEF_MISMATCH`，即使内容相同也不再只取第一份。将 `:args`、`:return`、`:where`、`:async` 等字段合并到同一份 Map；不同嵌套函数各自的注解和已有局部函数的两参数形式不合并。
已有局部函数的两参数兼容形式暂时保留；需要给新函数增加类型信息时，优先在其实际函数体声明 Map，不用外部注解补造未知函数的签名。
目标已有签名时，两参数形式只能收窄到该签名能证明的合同：可以把开放的 Dynamic 参数写成具体类型，但不能把 Dynamic 返回改写成 Number，也不能把已声明的 Number 参数放宽为 Dynamic。此类注解以“fn-type schema conflicts with the existing local function signature”在预处理时报错；迁移方法是在函数体内收窄并声明真实返回类型，而不是在外部改写合同。

两参数形式 `fn-type f schema` 已在 0.32.0 删除：0.32.0 起写出时报 `E_LEGACY_SYNTAX`，在运行和代码生成之前停止（见上方 0.32.0 一节）。在 0.31.x 中，项目源码中的每处用法会在 `calcit calcit.cirru --check-only` 的 `Notes:` 中列出 `W_LEGACY_HINT_FN_TARGET`，带定义与源码坐标；这只是 0.31.x 的提示，检查、运行和代码生成照常通过，core 与宏生成代码不报告。Notes 只覆盖从 init / reload 入口可达的定义。迁移方式是把 schema Map 移到定义 `f` 的函数体开头。迁移前：

```cirru.no-check
let
    double $ fn (n) (&* n 2)
  fn-type double $ {} (:args $ [] 'Number) (:return 'Number)
  assert= 6 $ double 3
```

迁移后：

```cirru
let
    double $ fn (n)
      fn-type $ Fn Number (-> Number)
      &* n 2
  assert= 6 $ double 3
```

`f` 来自参数或外部模块、没有可编辑的函数体时，在它的类型化来源（参数 schema、CodeEntry 或 FFI 合同）声明签名。

## 0.31.0 用 Emptyable 保留空值的接收者类型

`empty` 与 `.empty` 保留 Number 的 0、String 的空字符串，以及 List、Map、Set 的空集合语义；容器的成员类型继续保留。
泛型函数调用它们时，通过 `:where $ {} ('T 'Emptyable)` 声明能力，仍返回同一个 `T`。已知的这五类内建值无需额外注解；自定义名义类型可提供 Emptyable 实现。
Emptyable 的方法合同为 `Self -> Self`；这里的 `Self` 是方法声明的普通泛型名字，不是新关键字或新语法。
不能仅由 `list?` 等 kind 判断声称一个新造的集合满足原输入的任意泛型；缺少能力时补齐真实约束，不增加 Dynamic 或 unsafe 转换。

## 0.31.0 删除已弃用的兼容方法

0.31.0 删除以下兼容方法，同时删除对应的 `calcit fix` 规则（`core-list-add-v1`、`core-collection-len-v1`、`core-effect-method-v1`）和建议级诊断 `A_DEPRECATED_METHOD`。已知活跃核心库的默认分支在定义代码、附带测试和示例中都没有调用这些写法。

| 已删除 | 改写为 |
|---|---|
| List `.add item` | `.append item`；两 List 拼接用 `.concat` |
| List / Map / Set 具体接收者上的 `.count` | `.len` |
| FfiTask `.cancel` | `.cancel!` |
| FfiTask `.cancel-with reason` | `.cancel-with! reason` |

函数 `count` 与 `Countable` 约束（包括泛型代码里的 `x .count`）、String / Struct / Enum 的 `Countable` 实现不变；名义 `Add` 调用与泛型界限也不变。

升级前仍用 0.30.x 的 CLI 迁移：依次运行 `calcit calcit.cirru fix --rule core-list-add-v1`、`core-collection-len-v1`、`core-effect-method-v1`（均加 `--include-attached --format edn`），预览后带 `--expect-revision` 应用。残留调用在检查时报告 `E_REMOVED_SYNTAX`，信息里给出改写方式。

## 0.31.0 删除已弃用的兼容宏

0.31.0 从 `calcit.core` 删除以下兼容宏，同时删除对应的 `calcit fix` 规则（`core-macro-alias-v1`、`let-sugar-to-let-v1`、`list-match-to-match-v1`、`apply-args-to-loop-v1`）。已知活跃核心库（Respo、Respo UI、Reel、Markdown、Recollect、lilac-parser、ws-edn、cumulo-reel、js-ffi、std）的默认分支在定义代码、附带测试和示例中都没有调用。

| 已删除 | 改写为 |
|---|---|
| `apply-args (a b) (fn (x y) body...)` | `loop ((x a) (y b)) body...` |
| `let-sugar` | `let` 与 `let[]` 按原顺序嵌套 |
| `list-match xs (() empty) ((h t) body)` | `match (destruct-list xs) ((:none) empty) ((:some h t) body)` |
| `option:let` | 嵌套的 `.and-then` 调用 |
| `w-log x` / `w-js-log x` | `dbg x`；需要宿主对象视图时写显式 `js/console.log` |
| `wo-log x` / `wo-js-log x` | `x` |
| `flipped f a b` | `f b a` |

升级前仍用 0.30.x 的 CLI 迁移：依次运行 `calcit calcit.cirru fix --rule apply-args-to-loop-v1`、`let-sugar-to-let-v1`、`list-match-to-match-v1`、`core-macro-alias-v1`（均加 `--include-attached --format edn`），预览后带 `--expect-revision` 应用；`option:let` 逐处人工改写。残留调用在检查时报告未知名字，告警末尾给出删除版本和改写方式。

## 0.31.0 删除已弃用的兼容函数

0.31.0 从 `calcit.core` 删除以下兼容函数。已知活跃核心库（Respo、Respo UI、Reel、Markdown、Recollect、lilac-parser、ws-edn、cumulo-reel、js-ffi、std）的默认分支在源码、附带测试与示例中都没有调用。

| 已删除 | 改写为 |
|---|---|
| `optionally` | `nil->option` |
| `join` | `intersperse`（返回插入分隔项的 List）；需要 String 时用 `join-string` |
| `section-by` | `chunks` |
| `merge-dynamic` | `merge` |
| `concat-dynamic` | `concat` |
| `turn-str` | `to-string` |
| `some-in?` | `.ok? $ get-in x path`（main 的 0.31.0-alpha.1 已提供 Result 合同）；`contains-in?` 判断路径存在，两者对 nil 叶子的结果不同 |
| `range-bothway` | 按原顺序各绑定实参一次到 `x/y`：省略 `y` 时用 `range (inc (negate x)) x`，Number `y` 时用 `range (inc (- (+ x x) y)) y`；末端不包含 |
| `round?` | `integer?`，或 Number 方法 `.integer?`；判断有限且恰好没有小数部分，结果相同 |
| `foldl-shortcut xs init default f` | `fold-while xs init f`：reducer 的 `(:: false acc)` 改为 `ControlFlow :continue acc`，`(:: true v)` 改为 `ControlFlow :break v`。从未 break 时 `fold-while` 返回累积值，旧写法返回 `default`；两者不同时在调用处显式给出 |

`range-bothway` 的人工迁移不能复制带副作用的实参表达式。历史运行时的 nil 分支与省略相同，但当前严格 Number schema 拒绝显式 nil 实参。

升级前仍用 0.30.x 的 CLI 迁移：前五项运行 `calcit calcit.cirru fix --rule core-function-alias-v1 --include-attached --format edn`，`round?` 运行 `calcit calcit.cirru fix --rule core-integer-predicate-v1 --include-attached --format edn`，预览后带 `--expect-revision` 应用；`turn-str`、`some-in?`、`range-bothway`、`foldl-shortcut` 逐处人工改写。`core-function-alias-v1` 的最后一项 `vals` 也随后续的“删除已弃用的核心名字”一节退场，0.31.0 的 CLI 不再提供该规则；`core-integer-predicate-v1` 随 `round?` 删除，`core-api-0.28-v1` 因此只剩 `core-identity-conversion-v1` 一条规则，`core-api-0.29-v1` 剩 2 条。

`integer?` 现在直接是内建实现，`round?` 原有的测试随之移到 `integer?`。JS runtime 不再导出 `foldl_shortcut`；core 内部的 `any?` / `every?` 继续使用私有的 `&list:foldl-shortcut`，行为不变。

残留调用在检查时报告未知名字，告警末尾给出删除版本和改写方式：

```text
[Warn] unknown `section-by` in app.main/main!, locals {}; `section-by` was removed from calcit.core in 0.31.0, use `chunks`
```

## 0.31.0 删除最后一批已弃用的核心名字

0.31.0 删除 `calcit.core` 里剩下的全部弃用名字，同时删除对应的 `calcit fix` 规则 `core-nominal-constructor-v1` 与 `core-ref-constructor-v1`。已知活跃核心库（Respo、Respo UI、Reel、Markdown、Recollect、lilac-parser、ws-edn、cumulo-reel、js-ffi、std）的默认分支用 `calcit analyze weak-types --only deprecated-call` 检查均为 0 处调用。

| 已删除 | 改写为 |
|---|---|
| `%ok x` | `Result :ok x` |
| `%err e` | `Result :err e` |
| `defatom name init` | `defref name init`，语义相同 |
| `turn-string x` | `to-string x` |
| `remove-watch r k` | `remove-watch! r k` |
| `let{} (a b) m body...` | 先用 `let` 绑定 Map 一次，再用 `get` 读取每个 Tag 键并处理返回的 Option |
| `let-destruct pattern v body...` | 符号模式用 `let`，`([] ...)` 模式用 `let[]` |

编译器生成的 Result 值（`try-parse-cirru-edn-as`、`try-decode-map-as`、JS 的 Result 包装等）现在直接构造 `Result :ok` / `Result :err`，与此前 Option 的做法一致。`remove-watch!` 现在就是内建实现本身，找不到监听器时的报错改为 `remove-watch! failed: ...`；JS runtime 的导出从 `remove_watch` 改名为 `remove_watch_$x_`，生成的 `calcit.core.mjs` 也不再导出 `_PCT_ok`、`_PCT_err`、`turn_DASH_string` 与 `remove_DASH_watch`。内部原语 `&turn-string` 与 runtime 导出 `turn_string` 保持不变。

升级前仍用 0.30.x 的 CLI 迁移，各自预览后带 `--expect-revision` 应用，随后运行项目测试：

```bash
calcit calcit.cirru fix --rule core-nominal-constructor-v1 --include-attached --format edn   # %ok / %err
calcit calcit.cirru fix --rule core-ref-constructor-v1 --include-attached --format edn       # defatom
calcit calcit.cirru fix --rule core-identity-conversion-v1 --include-attached --format edn   # 已证明为 String 的 turn-string
```

0.31.0 的 CLI 不再提供前两条规则；`core-identity-conversion-v1` 只剩 `turn-symbol` / `turn-tag` 的 String 恒等转换，`core-api-0.29-v1` 因此只含这一条规则。

残留调用在检查时报告未知名字，告警末尾给出删除版本和改写方式：

```text
[Warn] unknown `%ok` in app.main/main!, locals {}; `%ok` was removed from calcit.core in 0.31.0, use `Result :ok value`
```

### 限制

- `let{}`、`let-destruct`、`remove-watch` 没有自动规则，需逐处人工改写。`let{}` 原先对 `nil` 值按缺失处理，改写时用 `match` 明确写出两种情况。
- 无法证明参数为 String 的 `turn-string` 调用不在自动规则范围内，改为 `to-string` 前请确认参数类型。
- 已知仍有应用在调用这些名字（Quamolit、TopixIM/diary 的 `defatom`，Timegrass 的 `%ok` / `%err`，everyday 的 `defatom` / `remove-watch`），升级前需要先迁移。

## 0.31.0 删除已弃用的核心名字

0.31.0 再从 `calcit.core` 删除以下名字。Respo（#295）、Respo UI（#124）、js-ffi（#186）、Reel（#86）、Recollect（#102）和 cumulo-reel（#73）的默认分支已完成迁移并合并，源码、附带测试与示例中不再调用这些名字。

| 已删除 | 改写为 |
|---|---|
| `%some x` | `Option :some x` |
| `%none` | `Option :none` |
| `atom x` | `ref x` |
| `vals m` | `distinct-values m`，或方法 `m .distinct-values`；结果是去重的 `Set`，与旧 `vals` 相同 |
| `case-default x default (pattern value) ...` | `match x (pattern value) ... (_ default)`；模式是表达式或变量时改用 `cond` |

`%some`、`%none` 只是 `Option :some` / `Option :none` 的旧入口，编译器自己生成的 Option 值（如 `get` 缺失、省略的 `Option` 字段）现在直接生成 `Option :some` / `Option :none`，与 `Result :ok` 的做法一致。`%ok` / `%err` 随后在“删除最后一批已弃用的核心名字”一节删除。`atom` 只删除调用名，JS runtime 同样不再导出 `atom`，改用 `ref`；`defatom` 随后也已删除，见“删除最后一批已弃用的核心名字”一节。EDN 的 `atom` 编码标签与这里的函数无关，保持不变。

升级前仍用 0.30.x 的 CLI 迁移，各自预览后带 `--expect-revision` 应用，随后运行项目测试：

```bash
calcit calcit.cirru fix --rule core-nominal-constructor-v1 --include-attached --format edn   # %some / %none
calcit calcit.cirru fix --rule core-ref-constructor-v1 --include-attached --format edn       # atom
calcit calcit.cirru fix --rule core-function-alias-v1 --include-attached --format edn        # vals
calcit calcit.cirru fix --rule case-default-to-match-v1 --include-attached --format edn      # case-default
```

0.31.0 的 CLI 不再提供 `core-function-alias-v1` 与 `case-default-to-match-v1`；`core-nominal-constructor-v1` 与 `core-ref-constructor-v1` 也随最后一批名字一起删除。`case-default-to-match-v1` 对模式含表达式的调用只给 `requires-review`，这类调用需逐处人工改为 `match` 或 `cond`。

残留调用在检查时报告未知名字，告警末尾给出删除版本和改写方式，裸名、`:refer`、`:as` 别名和 `calcit.core/` 前缀写法都会得到同样的提示：

```text
[Warn] unknown `vals` in app.main/main!, locals {}; `vals` was removed from calcit.core in 0.31.0, use `distinct-values`, or the method `.distinct-values`
```

## 0.30.1 底层缺失值原语直接返回 Option

本项从原计划的 0.31.0 提前纳入 0.30.1，该版本从 `release/0.30.1` 维护分支发布，保留本节的 Option 合同。
main 的后续变化不自动带入，特别是已由 0.31.0-alpha.1 提供的公开 `get-in` 返回 Result 变化不属于本版。因此本版有明确的兼容性例外，
不能按完全向后兼容的 patch 升级：直接使用下表原语的代码需要迁移。其余历史类型表示清理、
弃用 core / CLI 入口删除仍留在后续非 patch 版本，不随本项一起提前。

十三个内部 `&` 原语此前用 `nil` 表示“没有结果”，类型是 `Optional<T>`。现在它们直接返回名义 `Option`：存在时是 `Option :some value`，缺失时是 `Option :none`，不再产生新的 `nil`。公开包装函数 `first`、`last`、`get`、`nth`、`get-env`、`parse-float`、`enum-definition`、`struct-definition`、`impl-origin` 的签名不变，只需要迁移直接调用原语的代码。

| 原语 | 现在返回 |
| --- | --- |
| `&list:first` / `&list:last` | `Option<T>`，空列表为 `none` |
| `&map:get` | `Option<V>`，键不存在为 `none`；值为 `nil` 的键是 `some nil` |
| `&map:destruct` / `&set:destruct` | `Option<List>`，空集合为 `none` |
| `&str:first` / `&str:nth` | `Option<String>`，空串或越界为 `none` |
| `&parse-float` | `Option<Number>`，无法解析为 `none` |
| `&get-env` | `Option<String>`；第二个默认值参数已删除，使用公开 `get-env` 并审阅 fallback 的求值顺序 |
| `&get-in` | `Option<Dynamic>`，路径缺失或遇到 `nil` 为 `none` |
| `&enum:definition` / `&struct:definition` / `&impl:origin` | `Option<EnumDef>` / `Option<StructDef>` / `Option<Trait>` |

业务代码优先使用公开入口。注意公开合同不全是 Option：`parse-float` 返回
`Result<Number,String>`，`destruct-map` / `destruct-set` 分别返回 `MapDestruct` / `SetDestruct`，
不能把它们套用成单 payload 的 Option。

旧 `nil?` 判断会同时匹配缺失和存在的 nil；迁移时仍需保留两者的行为：

```cirru
let
    m $ {} (:a nil)
  match (get m :a)
    (:some value) $ nil? value
    (:none) true
```

上例返回 true，不能简单改成 `option:none?`。旧 `either` 的 fallback 是惰性的，普通函数
`unwrap-or` 的参数则会立即求值；fallback 有日志、状态修改或报错时，应使用 `match` 保留原分支，
而不是只替换函数名。

显式运行 `calcit calcit.cirru fix --rule core-absence-to-public-v1 --include-attached --format edn`
预览受保护迁移。规则自动处理有输入类型证据的直接 `nil?` / `non-nil?` / `either` 消费；
其他绑定、函数引用、宏、旧 arity 或无法证明的索引保留 `requires-review`。核对 revision 后，
带相同 selector、`--apply --expect-revision <revision>` 应用，再运行原测试及真实目标后端。
规则不会替业务决定默认值，也不会因为旧代码无法通过新检查而放宽写回校验。

`&get-env name fallback` 现在是 arity 错误。旧调用先求值 name，再求值 fallback，最后读取环境；
若 fallback 有效果，先按此顺序用 `let` 绑定 name 和 fallback，再调用公开 `get-env` 并匹配结果。
直接写 `.unwrap-or (get-env name) fallback` 会把读取环境提前，不能视为通用等价改写。
`let{}` 对 `nil` 绑定仍按缺失处理，但展开改为 `match`，绑定的类型是 `T?`。

WASM / WASI：`&list:first`、`&list:last`、`&map:get`、`&map:destruct`、`&set:destruct`、`&str:first`、`&str:nth`、`&struct:definition`、`&get-env` 与 `&parse-float` 返回 Option；`&enum:definition`、`&impl:origin` 尚无 WASM 实现，仍按显式 unsupported 处理。

## 0.30.0 日志返回 Unit

`println`、`eprintln`、`echo` 成功后统一返回 `Unit`。它们仍按原顺序求值每个参数一次，
输出内容、stdout/stderr 选择和错误传播不变。日志可以直接作为 Unit callback 的最后
一个表达式，无需额外补 `&unit` 来掩盖未知返回。

```cirru
defn report-message (message)
  fn-type $ Fn String (-> Unit)
  println message
```

旧 native 返回 `nil`；JS 的 Unit 编码本来就是 `undefined`，现在生成代码会显式丢弃
宿主 console 的返回值。依赖日志返回 `nil` 的 native 代码应审阅真实用途：仍需要 `nil`
时在日志后明确返回它，不能把 `Unit` 强转成数据，也不要自动替业务选择默认值。
先查询 source 的调用与 schema，再使用 `edit`/`tree` 事务 dry-run 和 revision 守卫迁移，
执行原 strict、定义测试及真实目标回放；不增加固定改写规则。

WASI 使用标准 stdout/stderr；core WASM 的单值宿主日志接口仍有通道与多参数行格式
限制，详见 [WASM 支持范围](../installation/wasm-support.md)。

## 0.30.0 开放路径更新合同

`update-in` 的开放数据/未知路径回调接收 `Option<Dynamic>`，输出类型与输入独立。
旧 schema 将两者绑定为同一个 `T`，但并没有证明开放数据的叶子也是 `T`。
已证明的同质 Map 与字面量路径仍提供精确 `Option<Leaf>` 并保留 Map 结果；
字面量空路径提供整个接收者的 `Option<T>`，允许不同型输出。

原来在未知路径中直接做数值运算，或只声明回调输入为 `Option<Number>` 的项目，
需要在实际使用处校验 payload。先明确业务缺失行为，再保留原顺序和错误传播，例如：

```cirru
defn update-counter (data path)
  fn-type $ Fn Dynamic (List Tag) (-> Dynamic)
  update-in data path $ fn (current)
    fn-type $ Fn (Option Dynamic) (-> Number)
    match current
      (:none) 1
      (:some value)
        inc $ decode-map-as value 'Number
```

这里的缺失初值是示例业务规则，不是迁移工具代选的默认值。已有静态叶子无需为了
升级扩大成 Dynamic；混合容器或动态路径也不能靠返回声明、assert 或 unsafe 证明输入。

通过 `query context/schema` 确认真实调用和输入证据，使用既有 `edit` / `tree` 组成
项目级事务。先运行 `edit transaction --dry-run --format edn`，审阅写入范围，再把返回的
`scoped-revision` 传给相同事务的 `--expect-revision`；不新增固定 fix 规则。
迁移后执行完整 strict、原附带测试及实际目标后端回放，保留失败、缺失与单次求值语义。

## 当前升级闭环

本节是项目升级的唯一顺序。Agent 可直接运行 `calcit docs read upgrade.md '当前升级闭环'` 读取本节；
CLI 内嵌的 `calcit docs agents 项目升级入口` 只说明如何找到本节和三类动作的边界。按实际失败位置再查后文章节，
不需要先加载全部历史改名或审计报告，也不按版本猜 preset。

### 0. 确认本流程与目标工具链同版本

`docs read` 读取 `~/.config/calcit/docs` 指向的独立 checkout（目录约定见 [文档索引](../docs-indexing.md)），
安装新 CLI 不会同步更新它：

```bash
calcit --version
git -C ~/.config/calcit/calcit describe --tags
calcit docs agents --contract
```

guidebook 的 tag 应与目标 `calcit --version` 相同；不同时先 checkout 对应 release tag，或阅读该 tag 下的
`docs/run/upgrade.md`。`docs agents --contract` 的 `Agent source` 行给出 CLI 内嵌指南的版本。API 名称和签名以已安装
CLI 的 `query def` / `query type --format edn` 为准，旧 guidebook 不能作为新版本 API 的证据。

### 步骤、类别与证据

每个动作属于三类之一：**自动**（已证明等价，可按预览 revision 应用）、**需审阅**（项目级事务，审阅后才应用）、
**提示**（文档说明的行为变化或后端差异，没有唯一改法）。没有类别的步骤是检查或显式决定。

| # | 阶段 | 类别 | 使用的工具链 | 验收证据 |
| --- | --- | --- | --- | --- |
| 1 | 基线 | — | 项目当前固定的 CLI | 原 CI/脚本命令的实际结果与 `test --list`；已知失败单独记录 |
| 2 | 旧版迁移桥梁 | 自动、需审阅 | 项目当前固定的已发布 CLI | 桥梁规则的迁移 diff、重复预览为空、原测试 |
| 3 | 版本更新 | 显式决定 | `caps`、`yarn` | `deps.cirru`、`package.json`、lockfile 的 diff 单独提交 |
| 4 | 安装与工具链核对 | — | 目标 CLI、`caps` | `caps verify --toolchain`、mutation contract、`query config` |
| 5 | 表示规范化 | 自动 | 目标 CLI | `edit format` 的 diff 已审阅 |
| 6 | 源码迁移 | 自动 | 目标 CLI | strict workflow / preset 的 revision、`source-coverage`、重复预览无可应用建议 |
| 7 | 项目级事务 | 需审阅 | 目标 CLI | 审阅过的候选或模板、scope、暂存检查结果 |
| 8 | 严格检查 | — | 目标 CLI | 每个 entry 的 `--check-only`、`fix --workflow strict --verify` |
| 9 | 原附带断言 | — | 目标 CLI | 第 1 步的测试名仍在且 `--require-match` 通过；examples 与文档片段通过 |
| 10 | 目标后端 | 提示 | 目标 CLI、项目构建器 | 按 entry `:mode` 实际运行 native、JS 或已支持的 WASM/WASI |
| 11 | 提交 | 提示 | — | 宏生成引用、依赖模块、CI/文档中的旧调用已核对；最新 HEAD 的 CI/review |

### 1–2. 基线与旧版迁移桥梁（原工具链）

先用项目当前固定的 CLI 只读核对，并保存原测试清单：

```bash
git status --short
calcit --version
caps --version
calcit calcit.cirru query config --format edn
calcit calcit.cirru test --list
calcit calcit.cirru fix --workflow strict --format edn
```

再按 `.github/workflows/` 与 `package.json` 运行项目原有的检查和构建命令，记录结果。

**需要旧版迁移桥梁时，先迁移源码，再升级工具链。** 例如 0.28.x → 0.29.0，List `.join`、Map `.values`、
List/String `.contains?`，Number `.round?`、FsPath `.write-text`、FfiResponse `.resolve` / `.reject`，List `.reduce` / `.bind` / `.join-str` / `.nth`、Map/Set `.mappend`、Set `.add`、Map/Set `.contains?`、Map `.includes?`，以及函数 `some?`、`join-str`、String `.count` 的迁移规则在目标 CLI 中已退役或缩小范围，应先阅读本页“兼容入口的退场节奏”，用匹配项目的
0.28.x CLI 预览、携带 revision 应用并运行原测试。已发布的 0.28.x CLI 没有 `--include-attached` 与 `--pattern`，
桥梁只迁移 definition `:code`，预览的 `:manual-review-regions` 会列出 `|tests` 与 `|examples`；这两处的旧写法在第 9 步由目标
CLI 的 `E_REMOVED_SYNTAX` 等诊断定位后逐处改写。若已安装目标 CLI，可通过原已发布 CLI 的绝对路径执行旧阶段，
不修改版本 pin 来绕过校验。各桥梁的适用范围见下文 [历史迁移桥梁](#历史迁移桥梁)。

### 3–4. 版本更新、安装与工具链核对

依赖更新与安装由调用方明确执行：`caps upgrade --all` 会修改依赖选择与 `:calcit-version`，不是只读预览；只在已确认所有依赖均按该策略升级时执行。保留特定版本的项目按已审阅版本更新声明，然后安装。
详细说明见下文 Step A–E。

```bash
caps upgrade --all
caps
yarn install
caps verify --toolchain
yarn install --immutable
calcit docs agents --contract
calcit calcit.cirru query config --format edn
```

lockfile 与依赖未变时只需要 immutable 安装；没有 `package.json` 的 native 项目会由 `caps verify --toolchain`
报告跳过 `@calcit/procs` 核对。

### 5–7. 规范化与源码迁移

```bash
calcit calcit.cirru edit format
git diff
calcit calcit.cirru fix --workflow strict --format edn
```

Snapshot 已规范化时 format 不产生改动。若确认将项目升级到当前 CLI 版本而 `deps.cirru` 仍固定较早的 `:calcit-version`，可显式传 `calcit calcit.cirru edit format --update-calcit-version`，原子把较旧的 `:calcit-version` 提升到当前 CLI 版本并同时规范化 `calcit.cirru`（若 `deps.cirru` 固定了更新的版本仍会直接拒绝，不会静默降级；含 `@calcit/procs` 或外部依赖的项目仍须配合 `caps` / `yarn` 与 `caps verify --toolchain` 保持一致）。按预览中的实际 revision 重跑同一 strict workflow；不要向 strict 命令传入 selector 参数：

```bash
calcit calcit.cirru fix --workflow strict --apply --expect-revision '<已审阅 manifest 的 revision>' --format edn
```

迁移动作按以下三类处理：

- **可证明自动迁移**：strict workflow 只应用报告中 `:safe-fixes` 的候选，并沿用预览 revision。需要显式选择规则或 preset
  （包括附带区域）时，使用独立的规则/preset 路径，例如 `calcit calcit.cirru fix --preset core-api-0.28-v1 --include-attached --format edn`，
  在 apply 时保留相同 selectors 和 revision；以 `:source-coverage` 的 `:scanned-regions` 判断范围，重复预览应没有可应用建议。
- **项目级需审阅事务**：workflow 的 `:review-required`（`:source-fixes`、`:type-findings`、`:ffi-boundaries`、
  `:schema-candidates`、`:structural-candidates`）与顶层 diagnostics 给出位置；旧 helper 或调用形状使用
  [项目级结构改写](fix.md#项目级结构改写)。`--pattern` / `--replace` 的所有候选都需审阅，暂存严格检查不能证明业务语义等价。
  不传 `--ns` / `--def` 时暂存检查覆盖整个项目，其他定义尚未迁移的 warning 会让整批事务被拒绝；先处理这些 producer，
  或把模板限定在已审阅的定义。schema、decoder、FFI 信任和业务默认值由实际合同决定。
- **仅文档提示**：行为变化、旧桥梁的适用工具链和未支持的后端由本页对应章节说明；没有唯一等价改法时保留明确待办，不猜 replacement。

### 8–10. 严格检查、原附带断言与目标后端

```bash
calcit calcit.cirru --check-only --keep-going --format edn
calcit calcit.cirru --entry '<entry-name>' --check-only
calcit calcit.cirru fix --workflow strict --verify --summary-only --format edn
calcit calcit.cirru test --list
calcit calcit.cirru test --require-match
calcit calcit.cirru analyze check-examples --ns '<namespace>' --def '<definition>'
calcit calcit.cirru docs check-md README.md --dep ./
calcit calcit.cirru --entry '<entry-name>'
```

named entry 不继承 default 配置，逐个检查与运行。把 `test --list` 与第 1 步的清单比较，原测试名必须仍在；新增测试不能代替原断言。
最后一条按 entry 的 `:mode` 执行 native 或生成目标产物：JS 项目继续运行生成代码的 Node/Vite 测试，WASM 用 `calcit wasm` /
`calcit wasi` 的已支持路径，依赖 native 模块的项目先构建对应 dylib。类库还要运行公开 namespace 检查和真实消费者回归，
见 [类库项目验收](library-quality.md)。

### 结构化输出

显式请求结构化数据时使用 `--format edn`：Cirru EDN 保留 tag、symbol 等原生值语义，strict workflow manifest、`fix`、
`query`、`--check-only --keep-going`、`--check-only --ns` 与 `analyze weak-types`（含 `--only coverage|dynamic-method|deprecated-call`
视图）/ `analyze verify` 都提供它。`--format json` 是同一 envelope 的兼容表示，只用于 JSON-only 工具。`calcit test`
与已弃用的 `analyze quality` 目前只提供 human 和 JSON；在这些命令上使用 JSON，不为格式差异另建入口。

### 历史迁移桥梁

固定桥梁是临时改写，不是按版本维护的规则表。下表只列出已有桥梁；其余旧写法由当前诊断与当前 AST 规范化处理。

| 桥梁 | 适用的旧写法 | 使用的 CLI | 状态与退场条件 |
| --- | --- | --- | --- |
| `compact.cirru` → `calcit.cirru` | 早期双文件 Snapshot、direct quote/configs | 0.13.48 及更早确认基线；当前 `edit format` 的一次性读取 | 当前仍可用；见 [快照文件迁移说明](#快照文件迁移说明) |
| `tag-match-to-match-v1`、`required-struct-field-v1` | 0.14.15 之前的 tag match 与可缺失 Struct 字段 | 已发布 0.14.15 | 已退役；见 [历史版本迁移记录](upgrade-history.md) |
| `core-list-intersperse-v1`、`core-map-distinct-values-v1`、`core-predicate-method-v1` 的 List/String 部分 | List `.join`、Map `.values`、List/String `.contains?` | 已发布 0.28.x | 0.29.0 已退役；见 [兼容入口的退场节奏](#兼容入口的退场节奏) |
| `core-integer-predicate-v1` 的 Number 方法部分、`core-effect-method-v1` 的 FsPath/FfiResponse 部分 | Number `.round?`、FsPath `.write-text`、FfiResponse `.resolve` / `.reject` | 已发布 0.28.x | 0.29.0 已退役；见 [兼容入口的退场节奏](#兼容入口的退场节奏) |
| `core-set-include-v1`、`core-list-fold-v1`、`core-list-flat-map-v1`、`core-list-join-string-v1`、`core-list-get-v1`、`core-collection-combine-v1` | List `.reduce` / `.bind` / `.join-str` / `.nth`、Map/Set `.mappend`、Set `.add` | 已发布 0.28.x | 0.29.0 已退役；见 [兼容入口的退场节奏](#兼容入口的退场节奏) |
| `core-predicate-method-v1` 的 Map/Set 部分 | Map `.contains?` / `.includes?`、Set `.contains?` | 已发布 0.28.x | 0.29.0 已退役，整条规则不再提供；见 [兼容入口的退场节奏](#兼容入口的退场节奏) |
| `core-non-nil-predicate-v1`、`core-collection-len-v1` 的 String 部分 | 函数 `some?`、String `.count` | 已发布 0.28.x | 0.29.0 已退役；见 [兼容入口的退场节奏](#兼容入口的退场节奏) |
| `core-api-0.28-v1` 与各兼容名的 fix rule | 0.28 起的核心 API 旧名 | 目标 CLI | 当前可用；按 [兼容入口的退场节奏](#兼容入口的退场节奏) 退场 |

退场条件统一为：已知活跃下游默认分支的源码、附带测试/示例、宏生成代码和 CI/文档引用清零，且依赖模块与未合并迁移已核对后，
在下一个非 patch 版本删除，并在本页列出删除项与迁移命令；扫描失败、未覆盖或仅语法零命中不算清零。

### 限制

- strict workflow 的当前规则组合不支持整体 `--include-attached`；附带区域须使用已支持的显式规则/preset 并另行验证。
- 已发布的 0.28.x CLI 不支持 `--include-attached` 与 `--pattern`。
- 预览因源码或依赖类型错误失败时先修复真实 producer；没有有效 manifest 和 revision 时不继续 apply。
- `requires-review` 候选与严格类型错误分别处理：workflow 未通过时读取具体 gate；已证明的变长调用（包括注册宿主 proc 的 List spread）不再列为待审，固定参数不足、开放实参或展开后不唯一的 spread 仍需人工审阅；不为清空报告改成固定参数、扩大 Dynamic 或删除门禁。
- manifest 中未执行的 external gates 和零测试匹配都不是通过证据。
- workflow 顶层 diagnostics 中位于 `calcit.core/*` 的证明错误来自 bundled core，不是项目可写源码；附最小复现报告到 Calcit 核心仓库，不在项目中绕过。
- 版本不匹配时应安装项目固定 CLI 或显式升级合同，不绕过工具链 pin。
- 已退役规则不能用目标 CLI 重新获得；先用对应旧版桥梁，或按具体诊断人工迁移，不反复更换 preset 猜测。
- `--check-only`、生成成功或零语法命中不能代替目标后端运行及真实消费者回归。

## pair 映射保留回调结果类型

List `.map-pair` 的内部合同将回调返回值 `R` 与结果 `List<R>` 关联。回调明确构造 List 时，
即使原 Map 的嵌套 payload 含 Dynamic，映射结果仍保留外层 List 形状，可继续传给接收
`List<List<Dynamic>>` 的代码；无需为此扩大业务 schema 或添加强转。回调调用顺序、空输入和异常传播不变。

### 限制

- 异构 pair 的 key/value 输入仍是开放边界；结果形状不能证明其中的值属于 Number、String 或业务 Struct。
- WASM/WASI 仍不支持该内部 helper 的错误格式化依赖；本次类型修复不扩大后端支持范围。

## 泛型回调保留已知容器结构

`Map<String,Map<Tag,Dynamic>>` 取 values 后传给 `group-by`，回调参数仍是 `Map<Tag,Dynamic>`，
可以直接读取字段；直接调用、`->` 和局部函数别名使用相同的输入证据。`map` 等泛型回调也遵循该规则。
已有外层容器类型不需要再次 decode，也不需要给回调补重复的类型断言。

### 限制

- 读取出的 Dynamic 字段仍需在用于数值运算或其他具体能力前 decode/narrow；`List<Dynamic>` 的成员不能直接当作 Map。
- 回调输入声明不能收窄实际成员类型；调用方泛型、Ref 不变性和函数参数逆变约束保持不变。
- 本次不扩大 WASM/WASI 对开放数据的支持范围。

## 显式 trait 调用的重复实现

`&trait-call Trait :method receiver ...` 按 trait 来源选择实现。同一个接收者上，该来源必须只有一个候选；多个候选会报 `E_DUPLICATE_TRAIT_IMPL`，不会执行其中任何一个方法。native 与 JS runtime 均执行这条规则，包括显式 `--compat-types` 生成或运行的调用。

严格源码原本已拒绝此类重复实现；此次收紧补齐运行时边界。此前兼容模式对 Struct/Enum 选择最后一个候选、对内建接收者选择第一个候选。升级时删除同一 trait 来源的重复 attachment，或使用不同 trait 表达不同能力，再显式选择需要的 trait。不能仅交换 impl 顺序来修复，也没有可自动决定保留哪种业务行为的 fix。

不同来源 trait 的同名方法仍可通过 `&trait-call` 消歧。此变更不调整兼容模式中普通 `.method` 的历史查找顺序，也不增加新的运行时配置开关。

## `recur` 的尾部位置

`recur` 必须在函数体或 `loop` 体的尾部位置直接调用。尾部位置沿 `if` 分支、`let` / `do` 的最后一个表达式、`match` 分支体和 `try` 的主体传递；宏展开后产生的 `recur` 按展开结果同样检查，`calcit.core` 也不例外。

```cirru
loop ((a 1))
  try
    if (> a 3) a $ recur $ inc a
    fn (e) 0
```

以下写法在检查阶段报错：把 `recur` 的结果放进集合或作为参数、放在非最后一个表达式中、用作 `if` 条件或 `let` 绑定值，以及把 `recur` 本身作为值绑定或传递（如 `let ((r recur)) ...`、`apply recur xs`）。此前 `try` / `match` 内部的这类写法会通过检查，运行时把 `Recur` 当作普通数据或直接丢弃。升级时把 `recur` 移到尾部，或改为普通递归调用；原写法的行为本身有误，没有自动 fix。

native runtime 遇到逃逸的 `Recur` 值（出现在参数、绑定、条件、被丢弃的表达式或定义值中）会报错；JS 与 WASM codegen 对非尾部 `recur` 报错，不再生成会泄漏数据或静默重启循环的代码。

## `str-spaced` 的首参数与格式化边界

`str-spaced` 的签名明确为 `(x0 & xs)`：至少传一个值，跳过 nil，以空格连接其余值的文本。单个 nil 或全 nil 仍返回空字符串，空字符串本身仍占据一个拼接位置。内部拼接函数只接收 String；异质值的转换保留在公开格式化边界，不再让 nullable 泛型进入拼接过程。

此前公开签名是纯 rest，但零参数调用实际会在内部函数缺少 `x0` 时报错。现在提前拒绝同一无效调用，不为它增加空字符串默认值。普通非空调用无需改写。

```cirru
assert= "|a 12 false" $ str-spaced |a nil 12 false
assert= | $ str-spaced nil nil
assert= "| b" $ str-spaced | |b
```

只有未知长度列表的展开调用需要审阅：`str-spaced & xs` 不能证明首项存在。应先由调用者确认非空，再显式传首项与剩余项；空列表如何处理属于业务决策，不自动插入 fallback、unsafe 或长度断言。此签名收敛安排在非 patch 升级中，不为这一情形新增 fix 规则。

## 嵌套 Struct 构造的字段合同

直接构造器与 `%{}` 在参数完成类型推导和 lowering 后检查相同的字段合同。递归声明中的名义类型同样生效：字段声明为 RenderNode Enum 时，不能直接放入 Element Struct；`List<ChildPair>` 不能用原来的二元 List 替代。应显式构造声明要求的 Enum 变体或 ChildPair 值，不能只增加 `assert-type` 或 `unsafe-coerce` 来绕过错误。

空 Enum 变体会保留未承载值的泛型信息。先将 `Option :none` 绑定到局部变量、再次取别名或作为 `if` 分支，再用于具体 Option 字段，同样合法；普通 Calcit import 的薄构造 wrapper 也适用。这项推导依据实际变体，不依赖 `Option` 名字。返回 schema 为 `Option<Dynamic>` 且实际变体可能承载开放值的函数，仍不能证明具体 payload 类型。

可变 Ref 的 payload 合同需要覆盖后续写入，而不只是初始空值。用 `ref` 创建将来会保存具体值的 Ref 时，在初始化表达式中明确该合同，例如 `ref $ assert-type (Option :none) $ :: 'Option 'Number`。这里验证的是合法空变体到声明类型的关系，不是给已有 Ref 强转类型；后续 `reset!` 仍会拒绝不符合 Number 合同的 payload。未补充上下文的空值不会自动变成可写入任意类型的 Dynamic Ref。缺少该上下文时，`reset!` / `swap!` 处的 `W_RESET_ARG_TYPE_MISMATCH` 会附带上述初始化写法；Ref 的类型不按后续写入推导，修复位置是初始化表达式而不是写入点。

这项修复不改变合法构造的字段求值顺序，也不把静态检查变成外部数据校验。开放输入仍需在原有 decode/验证边界处理；如何把业务值转为闭合节点属于人工迁移，不提供自动默认值或改写。

## 空集合与可写绑定

空 List、Set、Map 在局部别名及 Enum 包装中保留“没有成员”的类型信息，不再因此变成 Dynamic 容器。不可变的插入、合并和递归累加器根据实际加入的成员推导类型；非空错误成员和外部开放容器不能借用空集合的证明。

```cirru
let
    seed $ Result :ok $ {}
  assert-type seed $ Result (Map String Number) String
  assert=
    Result :ok $ {}
    , seed
```

可写绑定需要在初始化处声明未来值的合同。例如 `ref $ assert-type ({}) $ :: 'Map 'String 'Number` 可接收后续同类型 Map；裸 `ref ({})` 不会因写入而变宽。严格模式下，`:js-ffi` 内的 `set!` 也要求新值满足局部变量的类型合同，失败报告 `E_CALL_ARGUMENT_UNPROVEN`；为可重新赋值的空 Map 使用同样的初始化类型上下文。不要在写入或后续读取处追加断言掩盖错误。

类型谓词只收窄分支内的读取证据，不改变原绑定允许写入的类型。例如 Dynamic 参数经过 `number?` 检查后仍可改写为 String；写入后使用数值操作需要重新取得数值证据。Number 合同的变量则始终不能写入 String。同名内层绑定使用自己的合同，不改变外层变量的合同。

迁移 Map 遍历时，若后续逻辑分别依赖 key/value 类型，优先使用 `map-entries` 返回的 `MapEntry<K,V>`，通过 `:key`、`:value` 读取；原二元 List 投影不会保留两个位置各自的类型。此类业务改写需审阅，不新增固定 fix 规则。

## Ref 写入的返回值

`reset!` 返回写入的新值，`swap!` 返回其更新函数产生并写入的值；`!` 表示副作用，不表示返回 Unit。
返回类型从赋值表达式推导，保留泛型与名义类型，不借 Ref 的 payload 声明把开放输入变成具体值。

```cirru
let
    counter $ ref 1
  assert= 2 $ reset! counter 2
  assert= 3 $ swap! counter inc
  assert= 3 $ deref counter
```

声明 `Fn() -> Unit` 的业务函数若末尾是 `reset!` 或 `swap!`，应在所有操作完成后显式返回 `&unit`，
而不是更改写入语义或增加 unsafe。未知输入仍需在原边界收窄；错误 payload 写入继续被拒绝。
此推导修复不改变 native/JS/WASM 既有运行值，也不扩展 WASM 的 Ref 支持范围。

## 取余的跨后端语义

`&number:rem` 和 Number `.rem` 在 native、JS、core WASM 与 WASI Component 上使用同一契约：两个操作数都必须是安全整数（绝对值不超过 `9007199254740991`），除数不能为 0（包括 `-0`）；结果为截断取余，符号跟随被除数，且不返回 `-0`。

```cirru
assert= -1 $ &number:rem -7 3
assert= 1 $ .rem 7 -3
assert= 4 $ &number:rem 4294967296 7
assert= "|&number:rem requires safe integers, but received: 5.5 2" $ try (&number:rem 5.5 2)
  fn (error) error
```

native 与 JS 对越界输入抛出可由 `try` 捕获的相同错误：零除数为 `&number:rem divisor must not be zero`，小数、NaN、Infinity 或超出安全整数范围为 `&number:rem requires safe integers, but received: <a> <b>`，操作数按 Calcit 数值文本输出（`inf`、`-inf`、`NaN`，大数与极小数展开为十进制）。WASM 对同样的输入 trap。完整规则见 [Number](../data/number.md#取余-rem)。

升级时的行为变化：

- JS/WASM 此前对小数做浮点取余（`rem 5.5 2` 为 `1.5`），零除数返回 NaN；现在两者都报错。依赖小数取余的代码需要改为显式的浮点计算，例如基于 `floor` 的 `&- a $ &* b $ floor (&/ a b)`，舍入方式由业务决定。
- native 此前把超出 i32 的整数饱和截断后取余（`rem 4294967296 7` 得到 `1`），`-2147483648` 除以 `-1` 报溢出错误；现在按安全整数精确计算，分别得到 `4` 和 `0`。
- native 此前按 EPSILON 容差把非常接近整数的小数当作整数；现在要求恰好没有小数部分。
- 0.29 的早期预览版中，JS 错误消息用宿主文本输出操作数（`Infinity`、`1e+21`），与 native 的 `inf`、`1000000000000000000000` 不一致；现在两者相同。按消息文本匹配非有限值或大数的 `try` 处理需要改用 Calcit 文本。

这些都是语义修复，不提供自动源码改写；需要错误恢复的业务自行处理 `try` 的错误，不自动补默认值。

## 舍入恰好一半时远离 0

`round` 在 native、JS、core WASM 与 WASI Component 上统一按“恰好一半时远离 0”取整；`&number:format` 在 native 与 JS 上按输入 f64 的精确值同样舍入。完整规则见 [Number](../data/number.md#取整与整数判断)。

```cirru
assert= -3 $ round -2.5
assert= 2 $ round 1.5
assert= |3 $ &number:format 2.5 0
assert= |1.00 $ &number:format 1.005 2
```

升级时的行为变化：

- 生成 JS 中 `round` 此前用 `Math.round`，负数的一半向正无穷取整（`round -2.5` 为 `-2`，`round -0.5` 为 `-0`）；现在分别为 `-3` 与 `-1`。
- WASM 中 `round` 此前取偶数（`round 2.5` 为 `2`，`round -2.5` 为 `-2`）；现在分别为 `3` 与 `-3`。
- native 的 `&number:format` 此前在恰好一半时取偶数（`&number:format 2.5 0` 为 `2`，`&number:format 0.125 2` 为 `0.12`）；现在分别为 `3` 与 `0.13`。不是恰好一半的值（如 `1.005`）结果不变。

这是语义修复，不提供自动源码改写；依赖取偶舍入的代码需要自行处理。

## range 的长度上限

`range`（`&list:range`）在 native、JS、core WASM 与 WASI Component 上最多生成 16777216（2^24）个元素。超出时在分配前失败：native 与 JS 抛出可由 `try` 捕获的 `&list:range result is too large: more than 16777216 elements`，WASM trap。

此前上限是 `u32::MAX`：native `range 1.5 4294967296` 会尝试分配约 43 亿个元素，进程因内存耗尽被系统杀死，`try` 无法捕获；JS 也只在接近 2^32 时才报错。依赖超过 2^24 个元素的 eager range 的代码需要改为分段生成或惰性迭代。这是语义修复，不提供自动源码改写。

```cirru
assert= 16777216 $ count $ range 16777216
assert= :failed $ try
  do (range 0 16777217) :returned
  fn (_error) :failed
```

## 下标、位运算与 display-by 的整数定义域

`&list:slice`、`bit-and`、`bit-or`、`bit-xor`、`bit-not`、`bit-shl`、`bit-shr` 与 `&number:display-by` 在 native、JS 与 core WASM 上使用 [Number](../data/number.md#整数参数的定义域) 中的整数定义域：超出时 native 与 JS 抛出可由 `try` 捕获的错误，WASM trap。

```cirru
assert= |0x100000000 $ &number:display-by 4294967296 16
assert= :failed $ try
  do (bit-and 4294967296 1) :returned
  fn (_error) :failed
```

升级时的行为变化：

- `&list:slice`：JS 此前把小数边界按截断处理，并把超过长度或倒置的区间截成空列表或剩余部分；WASM 同样截断小数，且只在负数或 NaN 时 trap，不检查上界；native 此前按 EPSILON 容差接受接近整数的小数。现在三者一致，要求 `0 <= start <= end <= count` 的整数，否则报错或 trap。
- 位运算：操作数必须是 i32 范围内的整数。native 此前把超出 i32 的值饱和（`bit-and 4294967296 1` 为 `1`），并按 EPSILON 容差接受接近整数的小数；JS 此前按 ToInt32 回绕或截断（同一调用为 `0`，`bit-and 5.5 3` 为 `1`）；WASM 此前截断小数。现在三者都报错或 trap。需要 32 位以上掩码的代码应先自行拆分或改用整数算术。
- `&number:display-by`：值必须是非负安全整数，基数为 2、8 或 16。native 此前经过 i32 转换（`&number:display-by 4294967296 16` 为 `0x0`），现在精确输出 `0x100000000`；JS 此前接受负数与小数（`0b-11111111`），现在报错。

这些都是语义修复，不提供自动源码改写。

## WASM range 的方向与小数边界

core WASM 与 WASI Component 中的 `range`（`&list:range`）现在与 native、JS 使用同一规则：参数必须有限；起点不等于终点时步长不为 0 且指向终点；元素由起点逐次加步长得到。不满足时 WASM trap。

升级时的行为变化：

- 方向与步长不一致时（`range 3 0`、`range -1`、`range 0 5 -1`），WASM 此前返回空列表，现在 trap。步长为 0 此前视区间方向返回空列表或因长度超限 trap，现在同样按步长错误 trap；`range 3 3 0` 仍是空列表。
- 一个或两个参数的形式此前按截断为整数的边界计算长度：`range 2.5` 为 `[] 0 1`，`range 1.5 3.7` 为 `[] 1.5 2.5`；现在分别为 `[] 0 1 2` 与 `[] 1.5 2.5 3.5`。
- 三个参数的形式此前按 `start + i * step` 计算元素，长度为 `ceil((end - start) / step)`：`range 0 1 0.1` 有 10 个元素；现在与 native、JS 一样有 11 个元素，最后一个是 `0.9999999999999999`。
- NaN 或无穷参数此前在部分形式中返回空列表（如 `range 0 1 NaN`），现在一律 trap。

这是语义修复，不提供自动源码改写；依赖旧截断结果的 WASM 代码需要先显式取整，例如 `range (floor a) (floor b)`。

```cirru
assert= ([] 0 1 2) $ range 2.5
assert= ([] 1.5 2.5 3.5) $ range 1.5 3.7
assert= 11 $ count $ range 0 1 0.1
```

## 整数谓词的跨目标语义修复

`round?`（以及 0.28 的 Number `.round?`，该方法已在 0.29.0 删除，见下文）现在统一判断“有限且恰好没有小数部分”。native、JS、core WASM 和 WASI Component 使用相同契约：NaN、正负 Infinity、任何非零小数均为 false；0、-0 与有限的整数值为 true。

此前 native 使用 EPSILON 容差，把 `0.0000000000000001` 等近零非整数误判为 true；JS/WASM 则把 Infinity 误判为 true。这是行为修复，不是批量 rename。依赖旧容差的业务需要显式选择适合其精度的近似比较；不要通过自动 fix 猜测容差或加入舍入。新代码首选已提供的 `integer?/.integer?`；函数 `round?` 已在 0.31.0 删除，升级前可用 0.30.x 的 `calcit fix --rule core-integer-predicate-v1` 显式迁移已证明的调用，见[删除已弃用的兼容函数](#0310-删除已弃用的兼容函数)。

该 Bool 谓词不等于“安全整数”或 `Int32/UInt32` 等数值 refinement 证明。例如 `9007199254740992` 仍是有限且无小数部分的 Number，所以结果为 true；需要特定边界时继续使用对应的 checked 转换。这次不改变索引转换、JSON 格式化的内部容差，也不改变 `round` 的舍入行为。

```cirru
assert= false $ integer? 0.0000000000000001

assert= false $ .integer? $ / 1 0

assert= false $ .integer? $ / 0 0

assert= true $ .integer? -0

assert= true $ integer? 9007199254740992
```

## Struct 数据字段写入检查

命名 Struct 的 `assoc` / `with` 写入会校验可解析的数据字段合同：List、Map、Set 的成员、Optional、Enum payload，以及嵌套 Struct 的字段与声明来源。字段声明带具体泛型实参时按该实参检查，例如 `Box<Number>` 的 List 字段不能写入 String 元素。声明中的显式 `Dynamic` 叶子仍可保存开放数据。

JS 的 `&struct:assoc` 写入不存在的字段会抛错，与 native 一致；不再返回未修改的原值。非法值也会抛错，原 Struct 保持不变。调用方可以按现有异常边界处理失败，不应依赖 silent no-op，也不应将名义来源不同的同名 Struct 当成可互换值。

构造与更新使用同一字段检查。静态类型已知时继续使用 `Person :name |Ada` 等直接构造器；动态 StructDef 使用 `%{} prototype (:name value)`，其可解析数据字段也会检查嵌套内容。低层 `&struct:from-map` 只接受 Map，必须提供每个字段且恰好一次：Tag/String 归一化后重复、缺少、多余或类型不匹配都会抛错。native 不再给遗漏字段填 nil，JS 不再忽略多余字段或接受 Struct 作为 Map；先显式生成完整 Map，不依赖这些跨后端差异。零字段 Struct 的定义与完整构造在 native/JS 一致接受。

动态 `&struct:assoc` / `&struct:with` 只有在运行时能够验证字段合同时才完成更新，因此可作为严格检查认可的受检边界。未实例化的泛型、带参数/返回合同的函数、以及包含具体 payload 类型的可变 Ref，无法仅凭当前值建立证明时会抛错。显式开放的 `Dynamic`、裸 `Fn`、`JsObject` 和 `Ref<Dynamic>` 保留各自声明的开放语义，不等于为其他字段放宽类型。

可空字段的缺席分支独立成立：`Optional<T>` 可以写入 `nil`，`JsNullish<T>` 还允许 JS 宿主的 `undefined`。例如 `Optional<Ref<Number>>` 可以清空为 `nil`；非空 Ref 或带签名函数仍须证明内部合同，不能借可空声明放行。

类型已知的更新仍使用普通 `assoc` / `.assoc`，让编译器保留泛型、函数字段及 Ref 的静态证据并完成 indexed lowering；已知 String 字段名也按同一路径处理。不要为通过检查改写成 `&struct:assoc-at` / `&struct:with-at`，手写 indexed 调用仍必须证明原字段合同。

### 限制

- 构造入口对未实例化泛型/函数仍保留原静态合同与运行时 fallback，不能当作任意 Dynamic 的完整转换证明。
- JS 深层合同由编译器为命名定义携带；动态生成的 prototype 不因此获得完整字段证明。
- 此项修复不扩展 WASM/WASI 对动态 Struct 更新的支持范围。

## 短路条件保留类型证据

`if` 的条件经过宏展开后，编译器从实际的分支与局部绑定推导类型证据。例如 `and` 同时检查值是 Number、整数且位于列表范围内，成功分支可直接使用这个索引：

```cirru
defn replace-second (k)
  if
    and (number? k) (= k $ floor k) (&>= k 0) (&< k 2)
    &list:assoc ([] 1 2) k 3
    [] 1 2
```

参数可以保留 `Dynamic`，返回合同为 `List<Number>`；成功分支中的 `k` 已有 Number 证明。无需为了通过严格检查把条件拆成嵌套 `if`，也不需要插入强转。此检查不改写程序，保留短路顺序、求值次数和返回值。

多个变量可同时获得证据；`or` 的成功分支只保留每条可达路径都有的证据，`or (number? k) true` 不能证明 `k` 是 Number。假分支也按实际路径分析。

### 限制

- 任意返回 Bool 的用户函数不是类型谓词；同名用户定义不能冒充 core 谓词。
- 未知函数调用、局部变量写入与词法遮蔽会阻断受影响的证据；调用前的证明不能无条件沿用到调用后。
- 跨条件保存任意布尔变量尚不形成完整的数据流分析；必要时在具体使用前直接检查原值。
- 这项共同预处理修复不扩大 WASM 对开放值或集合的支持范围。

## count 的 Countable 合同

本节的合同加强面向 0.29 非 patch 升级；已发布旧工具链仍以其实际 `query def/type` 为准，不把开发分支的行为当作旧版本保证。

`count` 要求参数具备 `Countable` 能力，返回 `Number`。List、Map、Set 和 String 保持原有长度语义；Struct 计字段数，Enum 的计数包含 tag。String 按 Unicode 标量计数，不是 UTF-8 字节数或 JavaScript 的 UTF-16 长度。已知集合类型也可以使用其 `.len` 方法；String 的 `.count` 方法已在 0.29.0 删除，函数 `count` 与 `Countable` 约束仍接受 String。

泛型 helper 调用 `count` 时，需要在 Fn schema 的 `:where` 中声明 `T Countable`；名义 Struct/Enum 参数由编译器解析其声明并证明已有能力，无需改用低层计数原语。开放 `Dynamic` 在使用内容前须显式收窄，例如在 `list?`、`map?`、`set?` 或 `string?` 成功分支中计数。`nil` 不作为空集合，Number 和函数也不是可计数值。

这项收紧不是等价改名，不提供自动插入类型转换、默认空集合或 `unsafe-coerce` 的 fix。升级时保留原有断言与失败行为，根据业务边界补充合同或类型谓词，再运行严格检查、定义附带测试和目标后端构建。

trait 的 where 约束现在使用能力证明，而不是把未绑定泛型静默当作通过。若 helper 约束的是 Enum 的 payload 类型，空变体没有 payload 可供推断时，应补充确切的类型。例如已知接下来使用 `Maybe1<Number>`，可对直接空构造器写 `assert-type (Maybe1 :none) (:: 'Maybe1 'Number)`；这是编译期验证空构造器的类型，不是强转开放 Dynamic。单纯 `count (Option :none)` 约束的是整个 Enum 的计数能力，仍不需要补 payload 类型。

`loop` 初始值和 `apply` 的无 spread 字面量实参保留各位置的类型，立即调用的固定参数函数可从输入推断参数。显式 `fn-type` 优先，不能因为调用点传入 List 就把已声明的 Dynamic 参数悄悄改成 List 或 Countable；这种开放合同仍须在函数内部收窄。合法 typed loop 不需要为了通过检查改用低层计数或重复插入断言。

## NaN 的相等、排序与哈希

`=`、`&compare`、`sort`、Set 成员与 Map 键在 native、JS 与 WASM 上对数字使用同一组规则：`NaN` 等于 `NaN`，`0` 等于 `-0`；`&compare` 与默认比较的 `sort` 把 `NaN` 排在所有数字（包括 `inf`）之后；相等的数字哈希相同，`NaN` 可以作为 Set 元素或 Map 键找回。

```cirru
let
    not-a-number $ sqrt -1
  assert= true $ = not-a-number not-a-number
  assert= 1 $ &compare not-a-number $ &/ 1 0
  assert= true $ contains? (#{} not-a-number) not-a-number
```

升级时的行为变化：

- 此前 `(= x x)` 对 `NaN` 为 `false`，有代码借此判断 `NaN`；现在结果为 `true`。需要判断 `NaN` 时改用 `&= 1 $ &compare x $ &/ 1 0`。
- 此前含 `NaN` 的列表排序结果无序，`NaN` 放进 Set/Map 后查不到；现在 `NaN` 固定排在最后，查找能命中。
- `<`、`>`、`<=`、`>=` 不变，仍按 IEEE 754 在 `NaN` 参与时返回 `false`。

这是语义修复，不提供自动源码改写。完整规则见 [Number](../data/number.md#相等排序与哈希)。

## 宿主句柄不参与值比较与哈希

已声明为 external-object trait 的值在 `=`、`not=`、`&=` 中比较，或作为 Set 成员、Map 键使用时，检查报告
`W_HOST_VALUE_EQUALITY`，严格模式下构建失败。运行时宿主对象只按引用身份比较，旧写法得到的也只是身份结果。

迁移时按原意选择：判断是否同一个宿主对象改用 `identical?`；按内容比较或建立索引时，先在适配器内取出 id、
文本等 Calcit 数据再比较。这一检查不提供自动改写，裸 `JsObject` 与 `Dynamic` 值不受影响。

## 字符串访问的 Option 类型证据

已知 String 上的 `first`、`last`、`nth` 和 `get` 在严格调用与返回证明中保留 `Option<String>`。
空字符串或越界位置得到 `none`，有效位置得到 Unicode scalar 字符，不需要在业务源码中补 `assert-type`。

```cirru
.unwrap-or (first |🌱树) |
```

上例返回 `|🌱`。字符串查询保留 primitive 的 Option 结果；接收者与索引仍从左到右各求值一次。
List/Enum 中合法的 nil 元素仍是 `some nil`，不被当作缺失。底层 `&str:first` / `&str:nth` 现在直接返回 `Option<String>`（见 0.30.1 迁移说明）。

## String 到 Tag/Symbol 的类型化转换

新代码用 `to-tag: String -> Tag`、`to-symbol: String -> Symbol`。旧 `turn-tag` / `turn-symbol` 的 native/JS 运行时还接受 Tag/Symbol 输入，不能按词形全局替换。`calcit fix --rule core-identity-conversion-v1 --format edn` 只对内建调用且参数已证明为 String 的稳定源码提供自动迁移；Dynamic、非 String、quote、未知 macro 和一等函数引用需人工审阅。预览后携带 revision 应用，再重复预览并运行项目测试。WASM 缺少动态 Tag/Symbol intern；改名不会让原来不支持的调用变得可编译。

同一显式 fix 也能迁移部分旧 `turn-string` 调用：仅当参数已证明是内建 Nil、Bool、Number、String、Tag 或 Symbol，且源码上下文稳定时，改为首选 `to-string`。旧 `turn-string` 现通过 `ToString` trait 约束调用；真正的标量 primitive `&turn-string` 仅供内建实现使用。这使 List/Map/Unit/开放 Dynamic 在严格预处理时被拒绝，而不是等运行时报错；用户自定义 `ToString` 仍可经旧入口转换。自动 fix 继续只迁移六类标量，避免把未知实现差异误判为等价。

## WASM 运行时 Number 转文本的边界

已发布的正式 [0.28.0](https://github.com/calcit-lang/calcit/releases/tag/0.28.0) 包含运行时 Number 的精确文本格式化与已证明的 trait 调用，不需要等待 0.29.0。core WASM 与 WASI 0.3 对这些 `f64` 值使用与 native/JS 一致的最短十进制规则；`to-string` 的 Number 方法通过已证明的 `ToString` trait 实现进入同一运行时路径，不是新增的名称特判或 host import。

这项能力首次随 [0.28.0-alpha.1](https://github.com/calcit-lang/calcit/releases/tag/0.28.0-alpha.1) 发布。更早的 0.28 开发安全修复阶段，旧 `turn-string` 只保证绝对值不超过 2^53 的有限整数，小数、负零、超范围整数和非有限值会陷阱；不要把这个历史限制当作正式 0.28.0 的支持范围。

这也修正了 native 与 JS 在极少数 `f64` 最短表示末位上的分歧：统一采用 JS/Ryū 的选择。Number 二进制值和解析规则不变，但依赖数字文本逐字节相等的缓存键、快照或外部协议应在升级时重新比对。需要明确显示 Calcit 值或序列化结构数据时，分别使用 Debug/Show 或 Cirru EDN，不要把 `to-string` 当作通用序列化。

## JS 的 `str` 与 `println` 数字文本

生成 JS 中，`str`、`println` 以及嵌在 List/Map 等结构里打印的数字，现在与 `turn-string` 和 native/WASM 使用同一套数字文本：`inf`、`-inf`、`NaN`、`-0`，十进制展开不用指数（`1e21` 输出 `1000000000000000000000`，`1e-7` 输出 `0.0000001`）。此前 JS 会输出 `Infinity`、`-Infinity`、把 `-0` 写成 `0`，并输出 `1e+21`、`1e-7`。依赖 JS 侧旧文本做字符串比较、缓存键或日志解析的代码，升级时需要重新比对。这是语义修复，不提供自动源码改写；规则见 [Number](../data/number.md)。

## 索引、键、值与成员谓词

`contains?` 的旧方法形式依接收者表示不同命题，不能全局替换：List/String 检查索引，Map 检查键，Set 检查成员；Map 的旧 `.includes?` 则检查值。新代码首选 List/String `.contains-index?`、Map `.contains-key?` / `.contains-value?`，Set 成员保留 `.includes?`。String `.includes?` 判断子串，List `.includes?` 判断元素，均不得与索引判断混用。

List/String/Map/Set 的旧 `.contains?` 与 Map 的旧 `.includes?` 已在 0.29.0 删除（见下文“兼容入口的退场节奏”），写下它们会得到 `E_REMOVED_SYNTAX`。下面描述 0.28.x 上的迁移：已证明旧新方法同属 core 实现时，用 0.28.x 的 CLI 显式预览 `calcit calcit.cirru fix --rule core-predicate-method-v1 --format edn`，审阅建议和 revision 后再应用。规则不迁移 Struct/Enum、`Contains` trait、自定义同名方法、开放接收者或 attached `:tests` / `:examples`；这些位置需要人工检查。Struct/Enum 的 `.contains?` 在 0.29.0 仍可用。完整边界见 [API 命名角色](../features/api-roles.md#谓词与成员查询) 与 [fix 规则](fix.md)。

## 兼容入口的退场节奏

维护者决定：非 patch 版本允许 breaking change，用于废弃旧的不合理用法；patch 版本不删除入口，也不新增会让严格检查失败的诊断。流程是先发布新入口与 guarded fix rule，再在下一个非 patch 版本删除旧入口，并在本文列出删除项与迁移命令。

0.30.1 有上文列出的单项兼容性例外：提前交付缺失值原语的 Option 返回及 `&get-env` 参数变化。
这不授权其他弃用入口提前删除，也不改变后续 patch 版本的通常规则。

剩余集中迁移与旧入口的计划退场窗口为 **0.31.0**（0.30.0 发布时未删除这些入口，见 #2079），不撤回下文列出的 0.29.0 已删除项。到达计划版本仍须逐项核验实际消费者、已发布迁移窗口、类型与失败/求值语义，以及 core 方法实现解耦；源码、附带测试/示例、宏生成代码、锁定模块和未合并迁移都在核对范围内。只扫描到零调用、fix 预览为空或更新基线文件都不能代替这些证明。未满足条件的兼容入口继续保留，具体迁移仍按下面的旧新映射与当前 CLI 查询处理。

### 0.29.0 已删除：`.join`、Map `.values`、List/String `.contains?`

下面三组旧方法在 0.28.0 按 Rust/Clojure 习惯书写时能通过类型检查，但结果与直觉不符，已在 0.29.0 删除。写下它们会得到 `E_REMOVED_SYNTAX`，信息里给出首选替代；List 与 String 同时不再实现 `Contains` trait；Map 与 Set 也随后移出（见下文），需要该 trait 的泛型约束只剩 Struct 与 Enum，其余接收者请直接调用具名方法。

| 已删除 | 0.28 的行为 | 首选替代 | 迁移（使用 0.28.x 的 CLI） |
|---|---|---|---|
| List `.join` | 返回插入分隔符的 List，放入 `str` 也不报错 | `.intersperse`；字符串用 `.join-string` | `calcit calcit.cirru fix --rule core-list-intersperse-v1 --format edn` |
| Map `.values` | 值重复时只剩去重后的 Set 元素 | `.distinct-values` | `calcit calcit.cirru fix --rule core-map-distinct-values-v1 --format edn` |
| List/String `.contains?` | 判断下标，不判断成员 | `.contains-index?`；成员判断用 `.includes?` | `calcit calcit.cirru fix --rule core-predicate-method-v1 --format edn` |

三条迁移规则随旧方法一起退役：0.29.0 的 CLI 不再提供 `core-list-intersperse-v1`、`core-map-distinct-values-v1`，`core-predicate-method-v1` 的 Map/Set 部分也已退役（见下文），`core-api-0.28-v1` preset 因此先由 15 条规则减为 13 条。升级顺序是先在原工具链（0.28.x）上预览并应用这些规则，审阅 revision、再次预览并运行项目测试，然后才升级依赖和 CLI；规则只处理接收者类型已证明的方法调用，函数形式的 `join` / `vals`（仍可用，改名由 `core-function-alias-v1` 负责）、Dynamic 接收者与一等函数引用需要人工审阅。来不及迁移的项目会在严格检查时看到 `E_REMOVED_SYNTAX`，按提示逐处改名即可。

函数形式 `contains?` 不变：List 按下标、String 按下标、Map 按键、Set 按成员，调用方式与结果同 0.28。函数形式 `includes?` 也不变，Map 仍按值判断。

### 0.29.0 已删除：同实现的方法别名 `.round?`、`.write-text`、`.resolve`、`.reject`

下面四个方法别名与首选方法指向同一实现、同一类型契约，0.28.0 起已有对应的首选写法与 guarded fix rule，已知活跃下游默认分支没有真实调用，因此在 0.29.0 删除。写下它们会得到 `E_REMOVED_SYNTAX`，信息里给出首选替代。函数 `round?` 当时不受影响，后来在 0.31.0 删除。

| 已删除 | 首选替代 | 迁移（使用 0.28.x 的 CLI） |
|---|---|---|
| Number `.round?` | `.integer?` | `calcit calcit.cirru fix --rule core-integer-predicate-v1 --format edn` |
| FsPath `.write-text` | `.write-text!` | `calcit calcit.cirru fix --rule core-effect-method-v1 --format edn` |
| FfiResponse `.resolve` / `.reject` | `.resolve!` / `.reject!` | 同上 |

0.29.0 的 CLI 中，`core-integer-predicate-v1` 只改写 reader 解析为内建 Proc 的 `round?` 函数调用；`core-effect-method-v1` 只保留 FfiTask `.cancel` / `.cancel-with`。两条规则仍在 `core-api-0.28-v1` preset 中，preset 规则数不变。升级顺序同上：先在 0.28.x 上预览、应用并运行项目测试，再升级 CLI。

### 0.29.0 已删除：List/Map/Set 方法别名与 `foldl'`

下面的旧入口在 0.27.0 / 0.28.0 正式版中已有首选写法，方法别名也已有 guarded fix rule；已知活跃下游默认分支没有调用，因此在 0.29.0 删除。除 Map `.add` 外，旧方法与首选方法指向同一 core 实现。写下这些方法会得到 `E_REMOVED_SYNTAX`，信息里给出首选替代；`foldl'` 已从 core 删除，按未定义名字报错。

| 已删除 | 首选替代 | 迁移（使用 0.28.x 的 CLI） |
|---|---|---|
| List `.reduce` | `.fold` | `calcit calcit.cirru fix --rule core-list-fold-v1 --format edn` |
| List `.bind` | `.flat-map` | `calcit calcit.cirru fix --rule core-list-flat-map-v1 --format edn` |
| List `.join-str` | `.join-string` | `calcit calcit.cirru fix --rule core-list-join-string-v1 --format edn` |
| List `.nth` | `.get`，同样返回 `Option<T>` | `calcit calcit.cirru fix --rule core-list-get-v1 --format edn` |
| Set `.add` | `.include` | `calcit calcit.cirru fix --rule core-set-include-v1 --format edn` |
| Map `.mappend` / Set `.mappend` | `.merge` / `.union` | `calcit calcit.cirru fix --rule core-collection-combine-v1 --format edn` |
| Map `.add [key value]` | `.assoc key value` | 人工改写：旧方法只检查 entry 长度，不证明键值类型，没有 fix rule |
| 函数 `foldl'` | `fold`，参数顺序相同 | 人工改写 |

上表的 6 条迁移规则随旧方法一起退役：0.29.0 的 CLI 不再提供 `core-set-include-v1`、`core-list-fold-v1`、`core-list-flat-map-v1`、`core-list-join-string-v1`、`core-list-get-v1`、`core-collection-combine-v1`，用 `--rule` 指定它们或更早退役的 `core-list-intersperse-v1`、`core-map-distinct-values-v1` 时，CLI 会提示改用 0.28.x 的 CLI。升级顺序同上：先在 0.28.x 上预览、应用并运行项目测试，再升级 CLI。

List/String/Fn 的 `.mappend`、String/Enum 的 `.nth` 与 Fn 的 `.bind` 不受影响。

### 0.29.0 已删除：Map/Set `.contains?` 与 Map `.includes?`

Map 的两个谓词方法名分别检查键和值，Set `.contains?` 与 `.includes?` 是同一实现；0.28.0 起已有具名的首选方法与 guarded fix rule，已知活跃下游默认分支没有调用，因此在 0.29.0 删除。写下它们会得到 `E_REMOVED_SYNTAX`，信息里给出首选替代。

| 已删除 | 0.28 的行为 | 首选替代 | 迁移（使用 0.28.x 的 CLI） |
|---|---|---|---|
| Map `.contains?` | 判断键 | `.contains-key?` | `calcit calcit.cirru fix --rule core-predicate-method-v1 --format edn` |
| Map `.includes?` | 判断值，不判断键 | `.contains-value?` | 同上 |
| Set `.contains?` | 判断成员，与 `.includes?` 同一实现 | `.includes?` | 同上 |

Map 与 Set 同时不再实现 `Contains` trait。schema `:where` 中 `'T 'Contains` 的泛型约束现在只接受 Struct 与 Enum；需要同时接受 Map 或 Set 的泛型代码请改为具体类型参数，或在调用处直接使用上表的具名方法。函数形式 `contains?` 与 `includes?` 不变，仍按 0.28 的语义接受 Map 与 Set，包括静态类型未知的接收者。

`core-predicate-method-v1` 随之整条退役：0.29.0 的 CLI 用 `--rule` 指定它时会提示改用 0.28.x 的 CLI。连同上一节的 6 条规则，`core-api-0.28-v1` preset 由 13 条规则减为 6 条，`core-api-0.29-v1` 由 14 条减为 7 条。升级顺序同上：先在 0.28.x 上预览、应用并运行项目测试，再升级 CLI。Struct `.contains?` 与 Enum `.contains?` 在 0.29.0 仍可用，计划在 0.30.0 随 `Contains` trait 的去留一起处理；新代码改用 `.contains-field?` / `.contains-index?`。

### 0.29.0 已删除：函数 `some?`、`join-str`、`add-watch`、`cpu-time` 与 String `.count`

下面的旧入口在 0.26.0 至 0.28.0 正式版中已有首选写法；corokia、calcit-graphviz、calcit.std 合并迁移后，已知活跃下游默认分支的源码与附带测试不再调用，因此在 0.29.0 删除。首选入口现在直接拥有原实现，行为与 0.28 的旧名相同。

| 已删除 | 首选替代 | 迁移 |
|---|---|---|
| 函数 `some?` | `non-nil?`；Option variant 用 `.some?` | 使用 0.28.x 的 CLI：`calcit calcit.cirru fix --rule core-non-nil-predicate-v1 --format edn`；也可人工改写 |
| 函数 `join-str` | `join-string` | 人工改写；`core-function-alias-v1` 只在 0.29.0 预发布版中覆盖它 |
| 函数 `add-watch` | `add-watch!` | 人工改写，参数顺序与返回值不变 |
| 函数 `cpu-time` | `monotonic-time-ms` | 人工改写 |
| String `.count` | `.len`，同样按 Unicode 标量计数 | 使用 0.28.x 的 CLI：`calcit calcit.cirru fix --rule core-collection-len-v1 --format edn`；紧凑写法 `text.count` 需人工改写 |

残留的函数调用在检查时报告未知名字，告警末尾给出首选写法，例如 `` `some?` was removed from calcit.core in 0.29.0, use `non-nil?` ``；残留的 String `.count` 得到 `E_REMOVED_SYNTAX`。函数 `count`、`&trait-call Countable :count` 与 `where T: Countable` 的泛型调用仍接受 String；List、Map、Set、Struct 与 Enum 的 `.count` 不受影响。宏 `with-cpu-time` 保留原名，展开后改为调用 `monotonic-time-ms`。

`core-non-nil-predicate-v1` 随 `some?` 整条退役：0.29.0 的 CLI 用 `--rule` 指定它时会提示改用 0.28.x 的 CLI。`core-api-0.28-v1` preset 由 6 条规则减为 5 条，`core-api-0.29-v1` 由 7 条减为 6 条。`core-function-alias-v1` 继续迁移 `optionally`、`join` 与 `vals`；`core-collection-len-v1` 继续迁移 List、Map、Set 的 `.count`。升级顺序同上：先在 0.28.x 上预览、应用并运行项目测试，再升级 CLI。

### 0.29.0 弃用、0.31.0 删除（部分保留）：合并后的 CLI 入口（#1566）

下面的子命令在 0.29.0 仍可运行，stdout 与退出码不变，只在 stderr 多输出一行 `[Deprecated] ...` 迁移提示；0.30.0 仍保留。0.31.0 已删除其中的 `analyze dynamic-methods`、`analyze deprecated`、`query pkg`、`query modules`、`tree batch-delete` 与 `config version`；`analyze check-types`、`analyze check-public`、`analyze quality` 因生态 CI 仍在调用而保留（见本手册“0.31.0 删除已弃用的 CLI 入口”一节）。新入口复用同一实现，结构化输出保留原有 `command` 名与字段，因此读取 `analyze.check-types`、`analyze.check-public` 等 envelope 的脚本只需改命令行；这些 envelope 名在删除旧入口后保持不变。

| 已弃用 | 替代 | 说明 |
| --- | --- | --- |
| `analyze check-types [--only <levels>]` | `analyze weak-types --only coverage [--coverage-level <levels>]` | 其余选项不变 |
| `analyze dynamic-methods` | `analyze weak-types --only dynamic-method` | 不接受 `--ns`/`--ns-prefix`，与原命令一致 |
| `analyze deprecated` | `analyze weak-types --only deprecated-call` | 不接受 `--incremental`，与原命令一致 |
| `analyze check-public --ns <ns> [--deps] [--summary-only] [--format …]` | `calcit <snapshot> --check-only --ns <ns> [--deps] [--summary-only] [--format edn\|json]` | 计数与报告相同，另外支持 EDN |
| `analyze quality [--baseline …]` | `--check-only` 判断正确性，`analyze weak-types [--only coverage\|deprecated-call]` 定位债务 | 0.31.0 仍保留（生态 CI 仍在调用），继续读取 baseline 并输出弃用提示；清零后从 CI 删除该命令与 baseline 文件 |
| `query pkg` | `query config` | human 输出在 `# Project configuration` 标题之后的 `Package:` 行给出包名；结构化输出见 `config show --format edn` 的 `:package` |
| `query modules` | `config modules` | 默认 entry 的模块列表相同，标题改为 `Modules in entry 'default':` |
| `tree batch-delete <target> --paths …`，以及 `edit transaction` 中的 `["tree","batch-delete",…]` 操作 | `edit transaction`，每个路径一条 `tree delete`，按下标从大到小排列 | 删除顺序与原命令相同；事务整体成功或整体不写入。0.31.0 起事务中使用旧操作会让整个事务在写入前失败 |
| `config version` / `config set version` | `caps version get/set/bump` | 早已只输出迁移提示并失败；0.31.0 删除 `config version`，`config set version` 仍报错 |

迁移命令示例：

```bash
calcit calcit.cirru analyze weak-types --only coverage --summary-only --format edn
calcit calcit.cirru analyze weak-types --only deprecated-call --ns-prefix app. --format edn
calcit --entry node calcit.cirru --check-only --ns app.lib --deps --summary-only --format edn
calcit calcit.cirru config modules
calcit calcit.cirru edit transaction --dry-run --format edn --code '[["tree","delete","app.main/f","--path","@3.2"],["tree","delete","app.main/f","--path","@3.1"]]'
```

`--check-only --format json` 必须带 `--ns`：缺少 `--ns` 时它是普通的顶层参数错误，只输出 stderr 文本；旧的 `analyze check-public --format json` 不带 `--ns` 时会在 stdout 输出 JSON 错误 envelope。依赖该 envelope 的脚本应先确认至少传了一个 `--ns`。

升级时同步修改 CI workflow、`package.json` 脚本与 Agent 指南；在 0.29.x 上看到 stderr 的 `[Deprecated]` 行即说明还有旧入口未迁移。

### 0.30.0 弃用、0.31.0 删除：零引用的 CLI 入口（#1566）

下面的子命令在仓库 CI、脚本与已盘点的生态仓库中都没有调用。它们在 0.30.0 仍可运行，stdout 与退出码不变，只在 stderr 多输出一行 `[Deprecated] ...` 迁移提示；已在 0.31.0 删除。合并为选项的入口与旧命令共用同一实现，输出逐字节相同。

| 已弃用 | 替代 | 说明 |
| --- | --- | --- |
| `analyze count-calls [--sort count\|name] [--format text\|json]` | `analyze call-graph --counts [--sort count\|name] [--format text\|json]` | 其余选项不变；`--counts` 不接受 `--max-depth`、`--show-unused`。计数相同的定义按名字排序；`--sort` 只接受 `count` 或 `name`，其他值报错，并同样作用于 `--format json`；JSON 格式下 `Counting calls from:` 状态行改写到 stderr，stdout 只有一个 JSON 文档 |
| `analyze call-graph-diff <ref>` | `analyze call-graph --diff <ref>` | 只输出文本；不接受 `--format json`、`--show-unused`；`--counts` 与 `--diff` 不能同时使用 |
| `analyze js-escape <symbol>`、`analyze js-unescape <name>` | 无 | 删除后不再提供命令行转换；JS 代码生成的转义规则不变 |
| `docs read-lines <file> [--start <n>] [--lines <n>]` | `docs read <file> [--start <n>] [--lines <n>]` | 给出 `--start` 或 `--lines` 时按行读取，默认值仍为 0 与 80；不能与标题关键词、`--full`、`--with-lines`、`--no-subheadings` 混用；`--start` 不小于文件行数时报错（原来会 panic），范围超出结尾时截断 |
| `cirru show-guide` | `docs read cirru-syntax.md` | 读取同一份 `~/.config/calcit/docs/cirru-syntax.md`；`docs read` 带标题渲染，也可按标题关键词或行范围读取 |
| `edit rm-example <ns/def> <index>`，以及 `edit transaction` 中的 `["edit","rm-example",…]` 操作 | `edit examples <ns/def>` 写入剩余示例，或 `edit ns` 写回修改后的 `:examples` | 先用 `query examples` 读取现有示例；事务中改用 `["edit","examples",…]` 操作。0.31.0 起事务中使用旧操作会让整个事务在写入前失败 |
| `edit ns-doc <ns> <doc>`，以及 `edit transaction` 中的 `["edit","ns-doc",…]` 操作 | `edit ns <ns>` 写回修改了 `:ns` 条目 `:doc` 的 `query ns <ns> --format cirru` 数据 | `edit ns` 自带 `--dry-run` 与 `--expect-revision`，但不能放进 `edit transaction`；原事务中的 `ns-doc` 操作需拆成单独的 `edit ns` 步骤 |

迁移命令示例：

```bash
calcit calcit.cirru analyze call-graph --counts --sort name
calcit calcit.cirru analyze call-graph --diff HEAD~1 --ns-prefix app.
calcit calcit.cirru docs read common-patterns.md --start 100 --lines 50
calcit calcit.cirru docs read cirru-syntax.md
calcit calcit.cirru query examples app.main/f
calcit calcit.cirru edit examples app.main/f --code 'quote $ f 1'
calcit calcit.cirru query ns app.main --format cirru > .calcit/snippets/app.main.cirru
# 修改 `:ns $ %{} 'NsEntry (:doc |...)` 后写回
calcit calcit.cirru edit ns app.main --file .calcit/snippets/app.main.cirru --dry-run
```

### 0.29.2 弃用、0.31.0 删除：`tree insert` / `tree swap` 与 `query host-procs`（#1566）

`tree` 的四个插入叶子合并为一个入口，两个交换叶子合并为一个入口。旧叶子在 0.29.2 至 0.30.x 仍可运行，stdout 与退出码不变，只在 stderr 多输出一行 `[Deprecated] ...` 提示；新旧写法共用同一实现，改写的 Snapshot 逐字节相同。0.31.0 已删除这些旧叶子，`edit transaction` 中的旧操作会让整个事务在写入前失败；新操作 `["tree","insert",…]`、`["tree","swap",…]` 可直接放进事务。

| 已弃用 | 替代 | 说明 |
| --- | --- | --- |
| `tree insert-before <target> --path <p> …` | `tree insert <target> --at before --path <p> …` | `--code`、`--file`、`--input-format`、`--expect`、`--depth` 不变 |
| `tree insert-after <target> --path <p> …` | `tree insert <target> --at after --path <p> …` | 同上 |
| `tree insert-child <target> --path <p> …` | `tree insert <target> --at prepend-child --path <p> …` | `--path` 指向父列表，节点成为第一个子节点 |
| `tree append-child <target> --path <p> …` | `tree insert <target> --at append-child --path <p> …` | `--path` 指向父列表，节点成为最后一个子节点 |
| `tree swap-next <target> --path <p>` | `tree swap <target> --with next --path <p>` | 与下一个兄弟交换 |
| `tree swap-prev <target> --path <p>` | `tree swap <target> --with prev --path <p>` | 与上一个兄弟交换 |
| `query host-procs [--tag <tag>]` | 无 | 除 effects-graph RFC 中的一行说明（已更新）外，仓库代码、文档、脚本与已盘点的生态仓库均无引用；删除后不再提供宿主注册 proc 的命令行清单 |

`--at` 只接受 `before`、`after`、`prepend-child`、`append-child`，`--with` 只接受 `next`、`prev`，其他值在写入前报错。`cursor apply` 的操作名（`insert-before`、`swap-next` 等）不属于已弃用叶子，保持不变。

迁移命令示例：

```bash
calcit calcit.cirru tree insert app.main/main! --at after --path '@1.0' --input-format cirru --code 'quote (println |done)'
calcit calcit.cirru tree swap app.main/main! --with prev --path '@1.1'
calcit calcit.cirru edit transaction --dry-run --format edn --code '[["tree","insert","app.main/f","--at","append-child","--path","@3","--code","quote x"]]'
```

### 0.29.2 弃用、0.31.0 删除：`cursor` 的移动、锚点、书签、剪贴板与 Paredit 叶子（#1566）

`cursor` 组的 21 个叶子并入已有入口：导航并入新增的 `cursor move`，锚点、书签、剪贴板各用一个带动作的入口，slurp / barf / duplicate 并入 `cursor apply`。旧叶子在 0.29.2 至 0.30.x 仍可运行，stdout 与退出码不变，只在 stderr 多输出一行 `[Deprecated] ...` 提示；新旧写法共用同一实现，改写的 Snapshot 与 cursor 状态逐字节相同。0.31.0 已删除这些旧叶子。

| 已弃用 | 替代 | 说明 |
| --- | --- | --- |
| `cursor parent` | `cursor move parent` | |
| `cursor child [index] [--last]` | `cursor move child [index] [--last]` | `index` 与 `--last` 只属于 `child` |
| `cursor next` / `prev` `[--count n]` | `cursor move next` / `prev` `[--count n]` | |
| `cursor forward` / `backward` `[--count n]` | `cursor move forward` / `backward` `[--count n]` | 深度优先结构顺序 |
| `cursor back [--count n]` | `cursor move back [--count n]` | 只回退 cursor 历史，不撤销源码 |
| `cursor clear-anchor` | `cursor anchor clear` | `cursor anchor`（等价于 `anchor set`）保持可用 |
| `cursor region [--format f]` | `cursor anchor show [--format f]` | |
| `cursor mark <name>` | `cursor marks set <name>` | `cursor marks`（等价于 `marks list`）保持可用 |
| `cursor goto <name>` | `cursor marks go <name>` | |
| `cursor rm-mark <name>` | `cursor marks drop <name>` | |
| `cursor copy` / `cut` | `cursor clipboard copy` / `cut` | `cursor clipboard`（等价于 `clipboard show`）保持可用 |
| `cursor paste [--at p]` | `cursor clipboard paste [--at p]` | `--at` 默认 `after` |
| `cursor clear-clipboard` | `cursor clipboard clear` | |
| `cursor slurp-next` / `slurp-prev` / `barf-last` / `barf-first` | `cursor apply slurp-next` / `slurp-prev` / `barf-last` / `barf-first` | 不接受 `--code`、`--file`、`--input-format`、`--at` |
| `cursor duplicate [--at p]` | `cursor apply duplicate [--at p]` | `--at` 只接受 `before`、`after`，默认 `after` |

`move` 的方向只接受 `parent`、`child`、`next`、`prev`、`forward`、`backward`、`back`；`anchor` 只接受 `set`、`clear`、`show`；`marks` 只接受 `list`、`set`、`go`、`drop`（后三者必须带名字，`list` 不带名字）；`clipboard` 只接受 `show`、`copy`、`cut`、`paste`、`clear`，`--at` 只属于 `paste`。方向、动作或选项组合不合法时在写入 Snapshot 和 cursor 之前报错。`cursor set`、`show`、`clear`、`push`、`pop` 本版本不变。

迁移命令示例：

```bash
calcit calcit.cirru cursor move next --count 2
calcit calcit.cirru cursor marks set render-start
calcit calcit.cirru cursor clipboard paste --at before
calcit calcit.cirru cursor apply slurp-next
```

### 0.29.2 起新增：统一的 `--format human|edn|json`（#1566）

所有带结构化输出的叶子命令都接受同一组值：`human`（默认）、`edn`（Cirru EDN，推荐）与 `json`（仅用于对接 JSON-only 工具）。本次只新增入口，旧写法全部保留：

| 命令 | 新增或统一 | 仍然可用 |
| --- | --- | --- |
| `analyze call-graph`、`analyze count-calls` | `--format human\|edn\|json` | `--format text` 等价于 `human` |
| `analyze effects-graph` | `--format human\|edn\|json` | `--format tree` 等价于 `human` |
| `test`、`analyze quality`、`cursor show/region/marks/clipboard` | 增加 `--format edn` | `human`、`json` 不变 |
| `query ns`、`query schema`、`tree show` | 增加 `--format edn\|json`（`query ns` 另保留 `cirru`） | 默认 human 输出不变 |

遗留的 `--json` 开关（`query schema`、`query def`、`tree show`、`ffi export`）在 0.29.2 至 0.30.x 行为不变，但每次使用会在 stderr 多输出一行 `[Deprecated] ...` 提示（0.31.0 删除了前三个命令的 `--json`，`ffi export --json` 仍保留为弃用）；请改用 `--format json`（或推荐的 `--format edn`）。`--json` 与显式的矛盾 `--format` 同时出现会报错：`query schema`、`query def`、`tree show` 不接受 `--json` 搭配 `edn`/`cirru`，`ffi export` 只接受 `--json` 搭配 `json`。`query search-expr --json` 与 `cirru format` 的 JSON 参数描述的是输入编码而非输出格式，不在此列。

`analyze call-graph`、`count-calls`、`effects-graph` 对无法识别的 `--format` 值此前静默按文本输出；0.29.2 至 0.30.x 保持该行为并在 stderr 输出 `[Warn]`，0.31.0 起改为报错 `Expected human (or text, tree), edn, or json`。`text` 与 `tree` 在这三个命令上都等价于 `human`。根命令的 `--format` 仍只属于 `--check-only` 报告；给子命令传格式时，把 `--format` 写在子命令之后。

迁移示例：

```bash
calcit calcit.cirru analyze call-graph --format edn
calcit calcit.cirru query schema app.main/main! --format edn
calcit calcit.cirru tree show app.main/main! --path @3 --format edn
```

### 0.30.x 兼容名迁移对照（历史）

下表记录 0.30.x 保留的兼容入口及迁移方式，不表示它们在当前 CLI 中仍可用。已在 0.31.0 删除的函数、宏和方法见本文对应小节；旧项目先使用 0.30.x 的 CLI 预览并应用相应规则，再升级，不能在新 CLI 中运行已退役规则。新代码使用右侧写法；没有 fix 规则的用法逐处人工审阅。

| 兼容名 | 首选写法 | 迁移 |
|---|---|---|
| `%some` / `%none` / `%ok` / `%err`（0.31.0 已删除） | `Option :some x` / `Option :none` / `Result :ok x` / `Result :err e` | 使用 0.30.x 的 CLI：`calcit calcit.cirru fix --rule core-nominal-constructor-v1 --format edn` |
| `vals`（0.31.0 已删除） | `distinct-values` | 使用 0.30.x 的 CLI：`calcit calcit.cirru fix --rule core-function-alias-v1 --format edn` |
| `round?` | `integer?` / `.integer?` | 使用 0.30.x 的 CLI：`calcit calcit.cirru fix --rule core-integer-predicate-v1 --format edn` |
| `turn-string`（0.31.0 已删除） | `to-string` | 参数已证明为标量时用 0.30.x 的 `core-identity-conversion-v1`，其余人工改写 |
| `remove-watch`（0.31.0 已删除） | `remove-watch!` | 人工改写 |
| List `.add` | `.append`，返回新的同型 List，不修改原集合 | 使用 0.30.x 的 CLI：`calcit calcit.cirru fix --rule core-list-add-v1 --format edn`；仅改写已证明的 List、相同 core 实现和签名，不处理 Set/Map 或用户同名方法 |
| List/Map/Set `.count` | `.len`，保留原集合长度语义 | 使用 0.30.x 的 CLI：`calcit calcit.cirru fix --rule core-collection-len-v1 --format edn`；未知接收者、自定义 Countable 与泛型 bound 需人工审阅；String 旧方法已删除，见上文 |
| FfiTask `.cancel` / `.cancel-with reason` | `.cancel!` / `.cancel-with! reason`，保留原 Unit、参数求值与宿主取消合同 | 使用 0.30.x 的 CLI：`calcit calcit.cirru fix --rule core-effect-method-v1 --format edn`；仅改写已证明的 core nominal/trait 来源、同签名同实现调用；开放 host、用户方法和未知 macro 不自动改写，不新增 JS/WASM/WASI 宿主能力 |
| `case-default`（0.31.0 已删除） | `match`，默认值写成末尾 `_` 分支 | 使用 0.30.x 的 CLI：`case-default-to-match-v1`（字面量模式） |
| `foldl-shortcut` | `fold-while`，reducer 返回 `ControlFlow :continue acc` 或 `ControlFlow :break value`，从未 break 时返回累积值 | 人工改写：`(:: false acc)` 改为 `ControlFlow :continue acc`，`(:: true v)` 改为 `ControlFlow :break v`；旧写法在从未 break 时返回第三个参数 `default`，需要时在调用处判断后显式给出 |
| `let{}`（0.31.0 已删除） | 显式 `let` 与 `get`，审阅原 nil/缺失行为后处理 Option；已知 Struct 字段用 `(:field value)`，不是 JS 属性访问 `.-field` | 人工改写；原 Map 求值一次，不自动插入 unwrap 或业务默认值 |
| `let-destruct`（0.31.0 已删除） | symbol 模式写 `let`，`([] ...)` 模式写 `let[]` | 人工改写（生态中未见调用） |
| `option:let` | 嵌套 `.and-then`：`option:let ((a x) (b (f a))) body` 写成 `x .and-then $ fn (a) $ (f a) .and-then $ fn (b) body` | 人工改写（生态中 1 处） |
| `let-sugar` | symbol 绑定写 `let`，`([] ...)` 模式写 `let[]` | `let-sugar-to-let-v1`（`({} ...)` 模式人工改写） |
| `list-match` | `match (destruct-list xs)`，分支写 `(:none)` 与 `(:some head tail)` | `list-match-to-match-v1`（`xs` 已证明为 List 时；其余先 decode 或收窄） |
| `apply-args` | `loop ((param value) ...) body`，body 中用 `recur` 进入下一轮 | `apply-args-to-loop-v1`（callee 是字面量 `fn` / `defn` 时） |
| 宏 `w-log` | `dbg`，打印同样的源码与值并返回值 | `calcit calcit.cirru fix --rule core-macro-alias-v1 --format edn` |
| 宏 `wo-log` / `wo-js-log` | 去掉外层，直接写参数 | 同上 |
| 宏 `flipped` | 按实际顺序写参数：`flipped f a b` 写成 `f b a` | 同上；位于 `->` 等线程宏中时需要人工改写 |
| 宏 `w-js-log` | `dbg`；需要在浏览器控制台查看宿主对象时显式写 `js/console.log` | 同上，只给 `requires-review` |

尚未退场的兼容入口继续遵循上述门槛，不因达到计划版本号自动删除：已知活跃下游默认分支（源码、附带测试/示例、宏生成代码与 CI/文档引用）清零只是必要条件；还须同时满足消费者验证、已发布迁移窗口、类型/失败/求值与相关后端语义验证，以及 core 实现解耦条件，之后才可在下一个非 patch 版本删除，并在本文列出删除项。依赖模块和未合并迁移也须核对；已经删除的入口按对应版本小节迁移，不再视为待退场项。

### std 定时器与信号订阅命名

[calcit.std 0.2.40](https://github.com/calcit-lang/calcit.std/releases/tag/0.2.40) 配套 Calcit **0.29.0-alpha.27**，是使用 alpha 编译器的模块预发布版。新代码用带 `!` 的名称表达注册宿主工作：

| 兼容名 | 首选写法 |
| --- | --- |
| `calcit.std.time/set-timeout` | `calcit.std.time/set-timeout!` |
| `calcit.std.time/set-interval` | `calcit.std.time/set-interval!` |
| `calcit.std.process/on-ctrl-c` | `calcit.std.process/on-ctrl-c!` |

旧名仍是同一函数的引用，现带弃用提示；callback、参数顺序、返回的 `FfiTask`、取消与退出行为不变。升级模块前先核对工具链，固定精确版本并通过 Caps 正常安装，在目标机器构建 native dylib。更新项目中的 import、调用和附带 `:tests` / `:examples`，随后运行项目原有的异步与退出回归；严格零弃用门禁下，仍引用旧名的代码需要一并迁移。

可通过已有查询查看已安装模块的签名、文档和例子，不必增加工具入口：

```bash
calcit .calcit/modules/calcit.std/calcit.cirru query context 'calcit.std.time/set-timeout!' --format edn
calcit .calcit/modules/calcit.std/calcit.cirru query examples 'calcit.std.process/on-ctrl-c!'
```

模块自身的附带测试和 smoke 使用相对于模块根目录的夹具；验证正常安装的模块时，在该目录执行：

```bash
(
  cd .calcit/modules/calcit.std
  calcit calcit.cirru test --tag lifecycle --require-match
  bash scripts/check-c-safe-async.sh
)
```

这是已审阅的 Calcit-facing 名称迁移，不修改 native symbol 或业务回调。自动语义改名遇到宏来源而返回 `requires-review` 时，先人工核对来源与契约，再通过现有 `edit` / `tree` 的 dry-run 和 revision 守卫事务修改；不要绕过门禁或批量替换同名用户函数。旧名的删除仍须满足本节的消费者与迁移窗口条件，不随这次模块升级删除；JS/WASM/WASI 的支持范围也不因此扩大。

### Ref watcher 重复注册

`add-watch!` 的 Tag key 在同一个 Ref 上不可重复。JS runtime 现在与 native 一样拒绝重复注册，保留原 watcher，不再静默替换回调。确需替换已注册的回调时，先用 `remove-watch!` 移除该 key，再用 `add-watch!` 注册新回调；这两步仍是显式效果，不提供自动改写。首次注册和移除仍返回 Unit，callback 的新值、旧值参数顺序不变。此修复不扩展 WASM/WASI 的局部 Ref 支持。

### Ref 构造名

`Ref<T>` 的首选构造名是 `ref`（局部）与 `defref`（命名空间级），与 `type-of` 返回的 `:ref` 和谓词 `ref?` 一致。`atom` / `defatom` 在 0.29.0 仍可调用，读取为同一个实现，行为、类型与 native/JS/WASM 支持范围都不变（`atom` 已在 0.31.0 删除，见“删除已弃用的核心名字”一节）。自本次变更起它们带 `:deprecated` 标记，`calcit analyze deprecated` 会列出调用点，使用 `deprecatedCalls` 预算的项目升级前请先运行 `calcit fix --rule core-ref-constructor-v1`；已知活跃下游（Respo、Recollect 等）默认分支已无调用。

```bash
calcit calcit.cirru fix --rule core-ref-constructor-v1 --include-attached --format edn
calcit calcit.cirru fix --preset core-api-0.29-v1 --include-attached --format edn
```

`core-api-0.29-v1` 包含 `core-api-0.28-v1` 的全部规则并追加本规则。0.29.0 起读取器把 `ref` 解析为内建构造（与 `atom` 相同），名为 `ref` 的局部绑定或函数参数会在预处理时报错，需要改用其他名字；calcit.core 的 `add-watch!` / `remove-watch!` 参数已相应改名。`atom` / `defatom` 按与上表相同的条件退场。

### 类型表示的历史变体盘点（#1554）

`CalcitTypeAnnotation` 的 `Optional`、`Custom`、`DynFn`、`StructValue` / `EnumValue` 与 `StructDef` / `EnumDef` 在 0.30.0 仍然保留。它们不只是 Snapshot 的旧写法：当前源码、core 内置 proc 签名和活跃下游默认分支都还在构造它们，删除会让这些项目的 schema 失效，因此没有满足退场条件。

| 变体 | 当前仍在使用的位置 | 结论 |
|---|---|---|
| `Optional` | 本仓库中的类型解析、推导（无 else 的 `if`、`nil` 分支合并）、struct 字段缺省与分析器词汇；2026-10-19 扫描到的少量下游默认分支 schema（未覆盖的仓库不算零，删除前重新普查） | 0.33.0 已删除，见 [0.33.0 删除 `'Optional` 公共 schema 与旧 Optional 类型](#033-删除-optional-公共-schema-与旧-optional-类型)。加载时报 `E_LEGACY_SYNTAX`；无 else 分支的推导结果改为 schema 写不出的内部 `T?` |
| `Custom` | `'Struct`、`'StructDef`、`'EnumDef`、`'Trait`、`'Impl` 作为 schema 标记，在 110 个下游仓库的 `*.cirru` 中出现（`'Trait` 440 处、`'StructDef` 434 处）；`Calcit::Impl` 的推断结果与 `from_calcit` 的兜底也使用它 | 保留。需要先为这些标记提供专用变体或明确诊断，再删除兜底 |
| `DynFn` | 19 个下游仓库的 `calcit.cirru` 在 `:args` 等位置写裸 `'Fn`（87 行，含 Respo/respo.calcit、Respo/alerts.calcit、mvc-works/ws-edn.calcit、Termina/termina）；内置 proc 与 `E_FFI_IR_CALLBACK_TYPE` 诊断也依赖它 | 保留。是否表示为参数与返回均为 Dynamic 的 `Fn`，须先让证明与诊断对两者保持一致 |
| `StructValue` / `EnumValue` 与 `StructDef` / `EnumDef` | 前者描述值的推断类型，后者描述 `defstruct` / `defenum` 产生的一等定义值，分支语义不同 | 保留，没有可合并的重复分支 |

退场条件与 [兼容入口的退场节奏](#兼容入口的退场节奏) 相同：已知活跃下游默认分支（源码、附带测试/示例、宏生成代码、CI/文档引用）对旧写法清零，依赖模块与未合并迁移核对完毕，才在下一个非 patch 版本删除，并在本文列出删除项与迁移命令。扫描范围为 calcit-lang、Respo、Cumulo、TopixIM、mvc-works、Quamolit、Cirru、Memkits、Phlox-GL、Quatrefoil-GL、Triadica、Erigeron、Termina、WebGPU-Art、worktools 等组织下带 `calcit.cirru` 的默认分支，只统计 `*.cirru` 源码。

## WASM 的 nil 类型证据

WASM 后端现在依据静态类型证据 lowering `nil?`，从而让 `non-nil? false`、`non-nil? 0` 与 native、JavaScript 保持一致。当前 scalar ABI 中 nil、false 与数值 0 的位表示不能单靠运行时比较区分；因此具体类型的参数会直接得到确定的 nil 判断结果，同时原表达式仍严格求值一次，不会跳过副作用。

泛型 helper 在直接调用点取得具体实参类型后会被单态化，跨 namespace 的普通 Calcit 引用同样有效；不需要改成 native call，也不需要为 helper 建立额外加载路径。名义 `Option` 自身不是 nil，所以 `non-nil? $ Option :none` 仍为 true，不能替代 Option 的 `.some?`。

无法取得具体类型证据的开放 `Dynamic`、未绑定泛型，以及把 nil-sensitive 泛型 helper 作为一等函数或公开 WASM 导出的边界，会明确报出 `E_WASM_TARGET`。带 `&` 的 spread 调用没有固定实参形状，不能充当泛型特化点；如果目标 helper 依赖 nil 类型证据，同样会在编译期拒绝，而不是留下运行时 trap。应改为类型已具体化的普通直接调用，或增加一个签名闭合、无需猜测 payload 类型的 wrapper。

旧 `Optional<T>` 只有在 payload 使用确定非零的引用/句柄表示时才可做运行时 nil 判断，例如 `Optional<String>`（WASI `get-env` 已改为返回名义 `Option`）；`Optional<Number>` 与 `Optional<Bool>` 仍会拒绝，因为 0/false 和 nil 在 scalar ABI 中相同。这类边界应先收紧 schema、迁到名义 `Option`，或在 Calcit 调用点完成具体化；编译器不会猜测零值，也不会为了兼容扩展动态追踪规则。此次修复不改变 scalar ABI，也没有提供掩盖开放类型的自动转换。

```cirru
assert= true $ non-nil? false

assert= true $ non-nil? 0

assert= false $ non-nil? nil

assert= true $ non-nil? $ Option :none
```

## 非 nil 谓词改名

使用 `non-nil?` 表示“值不为 nil”。旧 `some?` 已在 0.29.0 删除，它从未表示 Option variant 判断。`Option :none` 本身是一个非 nil 的名义值，因此 `non-nil? $ Option :none` 仍返回 true；要判断 Option variant，请使用 `.some?`、`.none?` 或原生 `match`。

```cirru
assert= true $ non-nil? false

assert= true $ non-nil? 0

assert= false $ non-nil? nil

assert= true $ non-nil? $ Option :none

assert= false $ (Option :none) .some?
```

0.28.x 的 CLI 提供迁移规则，需在升级 CLI 前运行：

```bash
calcit calcit.cirru fix --rule core-non-nil-predicate-v1 --format edn
```

规则只改写编译器已解析到 `calcit.core/some?` 的源码引用，并使用明确限定的 `calcit.core/non-nil?` 防止同名局部变量或 import 改变解析结果；它不把 `some? option` 猜成 `option.some?`，不改写用户自定义同名函数。0.29.0 的 CLI 不再提供该规则，残留调用由未知名字告警定位。

`non-nil?` 仍不能擦除宿主空值边界：`JsNullish<T>` 必须使用 `js-present?` / `js-nullish?`。对名义 Option 使用 `non-nil?` 也会保留提示，因为它通常表示把“容器存在”误当成“variant 为 some”。

## 字符串搜索索引单位修复

`.find-index` / `str-find-index` 现在返回 Unicode 标量索引，与 `.get/.slice/.len` 一致。此前 native/WASM 返回 UTF-8 字节偏移，JS 返回 UTF-16 单元偏移，例如在 `😀a` 中搜索 `a` 分别得到 4 和 2；修复后统一为 `Option :some 1`。ASCII、找不到、空 pattern 与首次匹配行为不变，`Option<Number>` 类型也不变。

正常源码无需改写；请移除应用中为旧偏移错误添加的编码补偿，并检查把搜索结果交给 JS `slice` 或协议 byte offset 的 FFI 边界。此类补偿含业务语义，不提供全局自动 fix；不能把返回值直接当作宿主编码单位。需要 UTF-8 长度时继续显式使用 `&str:utf8-byte-count`，不要用 `.len` 代替。调用形态、组合字符与跨目标范围见 [String 搜索契约](../data/string.md#子串搜索索引)。

## 字符串填充长度单位修复

`&str:pad-left` / `&str:pad-right` 现在按 Unicode 标量计长度，与 `count` 一致。此前 native 按 UTF-8 字节比较原串长度，JS 按 UTF-16 单元，WASM 按字节截断 pattern；例如 `&str:pad-left |中文 5 |abc` 在 native 返回 `中文`、JS 返回 `abc中文`，修复后统一为 `abc中文`。空 pattern 现在原样返回（此前 native 报错），NaN 与负长度不填充（此前 WASM trap）。ASCII 输入的结果不变。

正常源码无需改写；为旧字节或 UTF-16 长度添加的补偿应删除。填充不计算显示宽度，需要按列宽对齐时请自行处理。规则见 [String 填充](../data/string.md#填充)。

## 开放值进入具体参数

严格模式下，显式开放的值进入具体参数前需要证明。显式开放的值指由 `fn-type` 或 schema 声明为
`Dynamic`、`List<Dynamic>`、`Map<K,Dynamic>` 等开放类型的函数参数，以及用 `&let`/`let` 从这些参数计算出的开放值，
例如从 `List<Dynamic>` 参数中取出的元素；具体参数包括带 `Number`、`String`、`List<T>` 等合同的函数参数（含
`+`、`inc` 等 core 函数）和闭合 Enum 的 payload，例如 `Data :number`。缺少证明时在调用点报告
`E_CALL_ARGUMENT_UNPROVEN`，位置指向该实参，而不是被调函数内部的运算。下例中开放元素直接进入 Number 参数：

```cirru.no-check
let
    number-only $ fn (value)
      fn-type $ Fn Number (-> Number)
      &+ value 1
    from-open $ fn (items)
      fn-type $ Fn (List Dynamic) (-> Number)
      number-only $ &list:nth items 0
  from-open $ [] |wrong
```

迁移时在调用前给出证明：用 `number?` 等谓词收窄、`match (data-view v)` 分类，或用 `try-decode-map-as`
解码；无法处理的分支由业务决定返回值或报错。

```cirru
let
    number-only $ fn (value)
      fn-type $ Fn Number (-> Number)
      &+ value 1
    from-open $ fn (items)
      fn-type $ Fn (List Dynamic) (-> Number)
      &let
        v $ &list:nth items 0
        if (number? v) (number-only v) 0
  assert= 3 $ from-open $ [] 2
```

开放值仍可直接保存、转交给 `Dynamic` 参数或经泛型函数传递；未标注且没有类型证据的局部变量不受这条规则影响。

### 限制

- 只检查调用点可见的类型证据，不在运行时插入入口检查。
- 内建 proc（如 `&+`）的参数仍沿用原有检查。
- 类型推导暂时无法表达而回退为 `Dynamic` 的值（Map 条目 pair、匿名 enum payload、未声明合同的回调参数等）不在本规则内。

## Map 条目参与排序与组件调用

旧的 `&map:to-list` 生成异构的 `[key value]` 列表；即使输入是 `Map<K,V>`，
该列表的成员也不能同时被推断为 `K` 和 `V`。把它解构后直接传给接受具名 Struct 的函数，
可能遇到 `E_CALL_ARGUMENT_UNPROVEN`。此处不应给旧原语伪造一个同质列表类型，也不要用
`assert-type` 将未经证明的动态值硬转为具名类型。

需要保留类型时，改用 `map-entries`。它返回 `List<MapEntry<K,V>>`，条目提供 `:key` 与
`:value` 字段；下游排序、`map-indexed` 与组件调用继续按各自的类型检查。以下片段依赖
项目中的 `tasks`、`comp-task` 定义，是迁移模板而非独立可执行的表达式：

```cirru.no-check
-> tasks map-entries
  &list:sort-by :key
  map-indexed $ fn (idx entry)
    comp-task (:value entry) idx false || ||
```

如果排序键位于值内部，例如 `Task.sort-id`，仍可对条目使用 `sort`，但当前对嵌套的比较函数
不会自动从泛型容器推断 `a`、`b` 的精确类型；在比较函数内声明 `fn-type` 的 `:args` 为
`MapEntry<K,V>`，再读取 `(:sort-id $ :value a)`。例如，`Task` 是项目中的具名 Struct 时：

```cirru.no-check
sort entries $ fn (a b)
  fn-type $ Fn (MapEntry String app.schema/Task) (MapEntry String app.schema/Task) (-> Number)
  &compare
    :sort-id $ :value a
    :sort-id $ :value b
```

这是局部、显式的类型补充，不需要新增
编译器特殊规则。`map-entries` 不会自动修改旧调用；升级时应在实际消费者项目中运行
`--check-only --ns`、对应测试及 JS 构建，确认业务排序和渲染结果。

## 当前目标与历史版本迁移

当前项目以默认严格 `--check-only`、对应 entry 的实际运行和目标后端回归为升级验收；
静态分析报告用于定位，不另设覆盖率或 Dynamic 数量门槛。WASM 请选择 `calcit wasm` 或
`calcit wasi`；`calcit wasi` 从 0.24 起默认输出 WASI 0.3.1 `wasi:cli/command` Component，
Preview 1 core module 需显式 `--boundary native`（时钟、`wait-ms`、安全随机数、`.read-dir`
等尚未迁移能力仍走该路径）。Component 的当前支持范围以
[WASM Component 边界](../installation/wasm-component-boundary.md) 为准。

0.14 的两阶段修复桥接、默认严格诊断与 0.19 的兼容清理见
[历史版本迁移记录](upgrade-history.md)。历史版本当时的“尚未支持”不代表当前能力。

---

## 1）升级前检查位置

### 先建立可回滚基线

不要在未提交的业务修改上直接同时升级 CLI、依赖、Snapshot 和类型。先确认工作区状态，创建升级分支，
并记录旧工具链下确实成功的命令、entry 和构建产物：

```bash
git status --short
git switch -c upgrade/calcit-latest
calcit --version
calcit compact.cirru            # 仅在 0.13.48 或更早的旧工具链记录基线
yarn test                       # 替换为项目原有的测试/构建命令
```

如果旧项目当前就不能通过原有测试，应先把失败记录为已知基线；不要把它误归因于新版类型系统。
Snapshot 文件迁移、依赖升级和类型修复建议分别提交，任何阶段都能单独回退和比较。
不要要求旧 CLI 支持本文后续介绍的所有新版子命令；这些校验应在 Step A 更新工具后再执行。

升级前先检查以下文件与配置是否齐全：

- 运行入口：`calcit.cirru`（严格版本不再接受 `compact.cirru`）
  - `:entries.default`（默认入口及 `:mode`）
  - `:entries.<name>`（额外入口及各自 `:mode`）
- 命令入口：`README`、项目脚本、CI workflow
- Node 工具链：`package.json`、`yarn.lock`、Corepack/Yarn 版本
- 注意 git fetch 检查最新历史, 避免基于老版本操作导致变更冲突
- 依赖边界：运行/编译期需要的模块放在 `:dependencies`；只供当前项目测试、examples、文档检查和维护脚本使用的模块放在 `:dev-dependencies`
- 结构化编辑优先使用 `calcit edit` / `calcit tree`；若直接改过 `calcit.cirru`，提交前执行一次 `calcit calcit.cirru edit format`
- 静态质量基线：`weak-types`（含 `coverage` 视图）、公开 namespace examples 与 Markdown 示例

### 快照文件迁移说明

以前的 Calcit 项目使用两套文件：

- `calcit.cirru` — 存放完整 AST 快照，内容包含全部编译信息（带所有代码位置、类型标注等）
- `compact.cirru` — 存放精简代码，是人工读写的主要文件

Calcit 0.13.48 是接受 `compact.cirru` 文件名的最后一个兼容版本；0.13.49 起会在反序列化前拒绝该文件名并给出迁移命令。
严格版本只把精简 Snapshot 保存在 `calcit.cirru` 中。
如果两个文件同时存在，不要仅凭文件名猜测哪个是有效源码；先在旧版本下分别检查 Git 历史、文件体积、
项目脚本和实际运行入口。确认 `compact.cirru` 是当前可运行的精简 Snapshot 后再迁移：

1. 确认 `compact.cirru` 是项目实际精简化代码，`calcit.cirru` 是完整 AST 快照（差异通常很大）
2. 使用 0.13.48 或更早的可运行工具链确认基线，再在独立提交或临时分支中将 `compact.cirru` 复制/重命名为 `calcit.cirru`，不要和业务逻辑修复混在一起
3. 执行 `calcit calcit.cirru edit format`，审阅 diff，再对新的 `calcit.cirru` 运行 `--check-only` 和原有 entry/构建测试
4. 新旧入口行为一致后再删除旧文件并提交；后续所有 `calcit` 命令都显式基于单一的 `calcit.cirru`

如果新版 `calcit` 连旧的完整 `calcit.cirru` 都无法反序列化，先确认旁边的 `compact.cirru` 能在旧工具链运行，
并从 Git 状态/历史确认它是最后的有效精简源码。当前 `edit format` 有一个与 runtime loader 隔离的一次性迁移入口，
可读取早期 compact Snapshot 的 direct quoted namespace/definition 以及顶层 `:configs`，再写成 canonical Snapshot；
同时包含旧 `:configs` 的历史 named entry 若省略 `:mode`，按旧版 native 默认值恢复；已声明的 mode/target 保留。
恢复后用 `config show` 审阅所有入口，按实际应用选择 native 或 JS 及对应 target，再执行各入口的检查与构建。
现代 Snapshot 的入口仍须显式声明 mode，单有 direct quote 不会放宽这一要求。
普通运行、检查和其他编辑命令仍严格拒绝这些旧结构。按以下可恢复步骤重建：

```bash
cp calcit.cirru calcit.full-snapshot.backup.cirru
cp compact.cirru compact.migration-backup.cirru
$EDITOR compact.cirru
# 在每个 ns 规则中将 :require-macros 改为 :require，并确认不再有旧 clause
if rg -q ':require-macros' compact.cirru; then
  echo '请先逐个迁移 compact.cirru 中的 :require-macros 规则'
  exit 1
else
  status=$?
  if [ "$status" -ne 1 ]; then
    echo '无法检查 compact.cirru 中的 :require-macros 规则'
    exit "$status"
  fi
fi
cp compact.cirru calcit.cirru
calcit calcit.cirru edit format
git diff -- calcit.cirru
calcit calcit.cirru --check-only
```

若 `rg` 没有匹配，才继续复制和格式化；如果仍有匹配，应逐个编辑 namespace 规则，而不是用全局替换，
以免改动代码字符串中的同名文本。不要删除备份或旧文件，直到所有 entry 与原有 native/JS 测试均通过。现在反序列化错误会带上失败的
Snapshot 路径；如果同目录存在 `compact.cirru`，还会直接给出上述恢复方向。严格版本不能直接格式化名为
`compact.cirru` 的文件；必须先复制或重命名为 `calcit.cirru`。如果迁移日志报告 direct quote/configs 计数，需单独审阅生成的
`CodeEntry` / `NsEntry` 和 `entries.default`。旧普通 definition 会得到明确的 `Dynamic` schema；direct-quote `defmacro`
会按参数列表恢复为保守的严格 `Macro` contract：每个参数为 `Syntax`，expansion 为 `Expr<Dynamic>`，capabilities 为空。
这只让迁移结果可被当前严格 loader 读取，不会猜测业务类型或授权编译期副作用；随后应人工收窄语义类型并声明确需的 capability。

早期 named entry 可能带有旧编辑器使用的字段（如 Cumulo 项目里的 `:storage-key`、`:port`），当前 entry 不再有对应语义。
`edit format` 遇到未知字段时会一次列出所有 named entry 的未知字段并给出完整命令；审阅这些值确认不再需要后，逐个显式删除：

```bash
calcit calcit.cirru edit format \
  --drop-legacy-entry-field server.storage-key \
  --drop-legacy-entry-field server.port
```

输出会列出每个被删除字段的原值，未点名的未知字段仍会被拒绝。该参数只接受 `<entry>.<field>`，
拒绝当前 entry 字段（如 `:mode`、`:modules`，这些用 `calcit config` 修改）以及不存在的 entry 或字段。
按最后一个点分隔 entry 名与字段名，例如 `server.prod.port` 表示 `server.prod` 的 `port`；两部分均不能为空。
字段的 tag、symbol 与字符串写法按同一名称匹配（如 `:port`、`'port`、`|:port`）；
同名的多种写法都会被显式删除并逐项报告原值。任何目标无效或仍有未点名的未知字段时，原文件保持不变。

旧 namespace 里的 `:require-macros` 也必须在 Snapshot 规范化前处理。宏与普通值现在共用
`:require` 规则，例如把：

```cirru.no-check
ns app.main $ :require-macros
  legacy.macros :refer $ defcomp
```

改为：

```cirru.no-check
ns app.main $ :require
  legacy.macros :refer $ defcomp
```

遇到旧写法时，加载阶段会明确报告 `:require-macros` 迁移提示，而不是只返回笼统的 invalid `ns` form。

> `calcit` 仍然读取 Snapshot，只是当前约定把精简 Snapshot 直接命名为 `calcit.cirru`；不要把它理解为
> “不再依赖 Snapshot”。`calcit edit` / `calcit tree` 会直接修改该文件。确认迁移完成后，可以移除旧的
> `.gitattributes` generated 标记和过时的双文件生成脚本；不要把仍可能承载源码的文件直接加入 ignore。

新版 CLI 在任何 Snapshot 写入前都会核对相邻 `deps.cirru :calcit-version`。这避免全局安装的新版本
把 Snapshot 写成项目 CI 固定的旧版本无法读取的格式。版本不一致时，先决定是使用项目固定版本完成
当前编辑，还是显式运行 `caps deps.cirru upgrade --all` 升级整条工具链；不要为了绕过门禁临时删除版本声明。
如果已确认将项目升级到当前 CLI 版本，也可以执行 `calcit calcit.cirru edit format --update-calcit-version`：
当相邻 `deps.cirru` 中的 `:calcit-version` 早于当前 CLI 版本时，该选项会原子更新 `deps.cirru` 中的 `:calcit-version`
（保留原格式与其他字段）并继续规范格式化 `calcit.cirru`；若 `deps.cirru` 固定了更新的版本，命令仍会拒绝执行，
禁止静默降级；若版本已一致、未声明 `:calcit-version` 或没有 `deps.cirru`，则按常规格式化继续。

---

## 2）标准升级流程（建议顺序）

下面流程按“先确认版本，再对齐工具链，再更新依赖，最后按 CI 链路验证”的顺序执行。

### 快速命令清单

使用页首 [当前升级闭环](#当前升级闭环) 的唯一命令清单；下文 Step A–E 展开其中第 3–4 步，Step F 展开第 8–10 步。
项目自己的 test/build 命令从 `package.json` 和 CI 读取，Vite 或某种静态分析报告不是所有项目的默认升级门禁。

旧项目遇到 `E_LEGACY_SYNTAX` 时，可先按单个定义检查原始 `?` 参数：

```bash
calcit calcit.cirru fix --rule optional-parameters-v1 --ns app.main --def legacy-helper --format edn
```

预览中的 `declared_type` 来自现有 schema；仅在声明足够具体时才给出 `candidate_type`。
如果所有尾参数都具备可用的声明类型，且原 Fn 声明的参数、返回与 rest 没有开放的 `Dynamic` 成员，
`candidate_fn_schema_edn` 会给出完整的只读 Fn schema 候选，
保留原参数、返回、泛型与 feature 元数据，并把旧 `?` 尾参数写成 `Option<T>`。它是 Cirru EDN 字符串，
可供审阅或作为手动编辑的起点；不表示函数体与调用点已可安全自动改写。
命名类型引用需要能解析为确定的 nominal struct/enum；无法证实的别名不生成完整候选。
同一建议的 `origin_chain` 还列出编译器解析到的项目源码引用：直接调用、带展开参数的调用、
函数值引用及 macro 生成的引用分开报告，并标明直接调用的实参数量，以及显式 `nil`、`false` 的位置。
`project-reference-scan` 明确报告扫描范围和无法预处理的定义；目前只覆盖定义源码，
definition-attached tests/examples 与仓库外消费者仍未纳入完整性证明。
候选并不证明函数体对缺失值的处理、显式 `nil` 与省略调用是否等价，也不证明 macro、跨模块消费者
和函数值调用均可定位。因此该规则目前一律标记 `needs-review`，不接受 `--apply`，也不在默认 preset 中。
人工迁移应在审阅这些语义后，把声明和所有调用点一起改为明确的 `Option` 契约并运行严格检查与业务测试；
不要把 `nil` 一律改成 `Option :none`，也不要为了通过检查扩大 `Dynamic`。

### Step A：确认 Calcit CLI 版本

```bash
calcit --version
caps --version
caps --help
```

说明：`calcit` 和 `caps` 是独立发布的用户工具。安装或升级前先读取项目 `deps.cirru :calcit-version`，
确认对应 release 已发布，再分别固定 Calcit 与经过真实项目 smoke 验证的 caps 稳定版本；
旧版安装组合仅见[历史版本迁移记录](upgrade-history.md)。不要先用未经验证的旧 `caps` 改依赖，
再用新 `calcit` 判断结果；也不要只更新本机而让 CI 继续安装另一版本。若团队通过其他受控方式分发二进制，
使用该方式即可，但要分别记录实际版本，并确认 `caps --help` 已包含项目需要的新选项。
从对应 release notes 或 `setup-calcit` 已验证的版本矩阵选择一对明确版本；
本手册不固定会过期的全局安装版本，也不要省略安装命令的 `--version` 而隐式安装两个 latest。

> ⚠️ CI 中 Calcit runtime/compiler 的项目版本来自 `deps.cirru :calcit-version`；caps 使用 setup-calcit 独立固定的稳定版本，必要时通过 `caps-version` 显式覆盖。普通 workflow 不重复传 `version`。Action 会对新 Calcit release 临时提供 `cr -> calcit` 兼容链接；对旧 release 则回退到 `cr` asset 并暴露 `calcit`。新命令统一写 `calcit`。已发布的 `calcit-lang/setup-cr` tag 继续支持旧项目；GitHub Actions 不会为 Action 仓库改名重定向，因此迁移必须显式替换 `uses:`。详见 [GitHub Actions](../installation/github-actions.md)。

### Step B：先对齐项目版本与 Node 工具链

重点先检查并对齐以下几处：

- `deps.cirru` 里的 `:calcit-version`
- `package.json` 里的 `@calcit/procs`
- `package.json` 里的 `packageManager`
- `.yarnrc.yml` 是否需要 `nodeLinker: node-modules`
- `.gitignore` 是否已忽略 `.yarn/*.gz`（避免 Yarn 压缩状态文件入库）

先把这些基础版本与工具链约定对齐，再继续更新依赖，能减少后面重复改 lockfile 或 CI 的次数。

非常旧的项目如果仍使用 `package.cirru`，先把它重命名为 `deps.cirru` 并单独提交；新版 `caps`
会拒绝旧文件名并给出迁移提示。不要同时保留两份依赖清单，否则项目脚本和维护者可能更新不同文件。

更新依赖前先读取当前 Agent/CLI 指南，避免沿用旧命令边界：

```bash
calcit docs agents --contract
```

### Step C：检查并更新 `deps.cirru`

先审计依赖分组。新版 `caps` 对根项目同时安装 `:dependencies` 和
`:dev-dependencies`，但递归解析某个依赖模块时只读取它的 `:dependencies`，不会把该模块
自己的开发依赖带入消费者。升级旧项目时，应把测试、examples、文档验证与维护工具专用模块
迁到 `:dev-dependencies`，避免递归依赖图继续无边界扩张：

以下仅展示分组结构；尖括号版本占位符必须换成已发布并经项目验证的具体版本：

```cirru.no-check
{} (:calcit-version |<published-calcit-version>)
  :dependencies $ {} (|calcit-lang/respo.calcit |<respo-version>)
  :dev-dependencies $ {} (|calcit-lang/calcit-test |<test-version>)
```

可以用 `caps add --dev <org/repo>@<ref>` 和 `caps remove --dev <org/repo>` 管理开发依赖。
同一个仓库不要以不同 ref 同时出现在两个分组；新版会直接拒绝这种歧义配置。

```bash
caps upgrade --all
```

说明：`caps upgrade --all` 会检查 `:dependencies` 与根项目的 `:dev-dependencies`，更新
对应分组中的依赖版本与 `:calcit-version`；如果确实发生升级，还会顺带执行一次
`yarn up @calcit/procs@<calcit-version>`，把 JS 运行时包精确同步到当前 Calcit 发布链路。

如果依赖清单本来已经是最新、但 `package.json` 中的 `@calcit/procs` 仍旧，`caps upgrade --all`
可能没有产生更新动作。此时应显式执行 `yarn up @calcit/procs@<calcit-version>`，审阅
`package.json` / `yarn.lock`，然后在 `yarn install` 后运行 `caps verify --toolchain`。这个命令会
要求 `deps.cirru :calcit-version`、PATH 中 `calcit` 报告的版本、`package.json` 的 `@calcit/procs` 声明
以及 Yarn 解析出的实际包版本全部精确一致；caps 自身独立发布的版本号不参与这一相等检查，适合直接作为 CI 门禁。

如果你只想批量把旧版本提升到最新标签，也可以继续用：

```bash
caps outdated --yes
```

这个命令只更新 `deps.cirru`，不触发 `yarn up @calcit/procs`。

### Step D：同步模块内容

```bash
caps
caps tree
caps status
caps verify
```

说明：这一步才会按当前 `deps.cirru` 下载/同步模块内容。根项目的两个依赖分组都会安装，
依赖模块的 `:dev-dependencies` 会在递归解析中排除。`tree` 用于审阅最终递归图，`status` 检查
项目链接和期望版本，`verify` 进一步检查 immutable store、源码修改和 native 构建收据。分支 ref
或版本冲突在迁移期可以先作为明确告警处理；准备固定 CI 时再用 `caps --strict --ci` 阻断这些告警。

### Step E：用 Yarn Berry 安装并校验

```bash
corepack enable
corepack prepare yarn@4.12.0 --activate  # 示例；优先采用 packageManager 固定的版本
yarn --version
yarn install --immutable
caps verify --toolchain
```

说明：团队若习惯 Yarn Berry，建议固定 `packageManager` 并使用 `--immutable` 做一致性校验。

如果项目仍依赖 `node_modules` 目录解析，还应补一个 `.yarnrc.yml`：

```yaml
nodeLinker: node-modules
```

### Step F：从 CI workflow 和 package.json 提取检查命令并本地先跑

先看 `.github/workflows/` 里实际执行了哪些命令，再看 `package.json` 里是否有额外构建脚本，然后按同顺序在本地跑一遍。

常见链路例如：

```bash
caps && yarn install --immutable
calcit calcit.cirru --check-only
calcit calcit.cirru
calcit calcit.cirru --entry <entry-name>
calcit calcit.cirru js && yarn vite build --base=./
```

`calcit calcit.cirru` 默认单次执行并选择 `entries.default`；指定 entry 时用 `--entry <name>`。entry 的 `:mode` 已决定 native 运行或 JS 生成，项目脚本与 CI 应优先依赖该配置。只有热更新才加 `-w` / `--watch`；显式 `js` 是兼容/定向 codegen 覆盖，不是每个 JS 项目的必需写法。

`--check-only` 会同时预处理所选 entry 的 init/reload 定义，因此可以发现遗留的 `:reload-fn`
已不存在、调用参数/返回值不匹配、Struct/Enum 字段错误、trait 实现不完整等问题。它在预处理产生
warning 时会非零退出，是类型逐渐严格过程中的主要编译门禁。named entry 不继承 default 配置，
所以必须逐个执行，不能只验证 default：

```bash
calcit calcit.cirru --check-only
calcit calcit.cirru --entry test --check-only
calcit calcit.cirru --entry production --check-only
```

旧项目若一次出现大量错误，按“配置/缺失定义 → deprecated API → nominal data/trait → 函数参数和
返回值 → dynamic/nil debt”的顺序修复。每清完一类就提交并重跑所有 entry，避免用
`&core:ignore-type-warning`、`--skip-arity-check` 或批量改成 `'Dynamic` 掩盖迁移问题。

`--check-only` 的范围是所选 entry 可达的预处理路径，不等于“仓库中每个公开定义都已检查”。
未被应用入口调用的类库 API 应由 definition-attached tests、`check-examples` 或真实消费者覆盖；
不要因为 default entry 通过就跳过公开 namespace 和其他 entry。

如果 `package.json` 里有编译、构建、测试相关脚本，也应本地执行一遍；没有额外脚本可跳过。若项目直接通过 Vite 构建，可执行：

```bash
yarn up vite
yarn vite build --base=./
```

说明：若项目依赖 Vite，升级时建议显式执行一次 `yarn up vite`，并重跑构建确认兼容性。

例如还有：

```bash
yarn <script-name>
```

目标：把 CI 会跑的命令和项目脚本都在本地提前验证，减少合并后失败概率。

---

## 3）近期项目结构与类型迁移

这一节必须在 Step A–E 已完成、项目确实使用新版 `calcit` 和新版依赖后执行。先运行一次
`calcit calcit.cirru edit format` 并单独审阅/提交规范化 diff，再根据 `--check-only` 和静态报告逐类
修复语义问题；不要让自动格式化与大规模业务修复混在同一个不可审阅的提交中。

### 3.1 类型标注语法规范化

新版本把 schema 类型的推荐写法统一为 quoted symbol：`'String`、`'Number`、`'List`、`'Ref`、
`'Fn` 和 `'Dynamic`。旧的 `:string`、`:number`、`:list`、`:ref`、`:fn`、`:dynamic` 仍可加载，
以便平滑升级；普通 tag 数据（例如 enum variant `:ok`、struct field key 和 schema 的
`:return`/`:kind` key）不会被改变。

```bash
calcit calcit.cirru edit format
git diff -- calcit.cirru
calcit calcit.cirru --check-only
```

`edit format` 只改写 schema、`fn-type`、`assert-type`、`unsafe-coerce`、`defstruct` 和 `defenum`
等类型位置，并将 entry schema 重新序列化为 canonical symbols；它不会猜测或加强实际类型契约。
提交前检查 diff，尤其是具有手写 tag 数据的宏或 DSL。

### 3.2 Struct / Enum 数据模型命名迁移

新数据模型明确区分定义和值：`defstruct` 返回 `StructDef`，`defenum` 返回 `EnumDef`；实例类型
分别是 `Struct` 和 `Enum`。没有具名定义的临时值使用 `%{} _ ...` 和 `%:: _ ...`。旧的
record / tuple 公开名称会产生 `W_REMOVED_DATA_API`，诊断中同时给出替代写法；新 Snapshot 不再
写出 `:record`、`:tuple`、`Record` 或 `Tuple`。

常用迁移如下：

| 旧写法 | 新写法 |
| --- | --- |
| `record?` | `struct?`（值）或 `struct-def?`（定义） |
| `tuple?` | `enum?`（值）或 `enum-def?`（定义） |
| `record-struct` | `struct-definition` |
| `tuple-enum` | `enum-definition` |
| `record-with` / `record-match` | `struct-with` / `struct-match` |
| `&record:*` / `&tuple:*` | 对应的 `&struct:*` / `&enum:*`；定义元数据使用 `&struct-def:*` / `&enum-def:*` |
| `%:: Result :ok value` | `Result :ok value` |
| `%{} Person (:name name)` | `Person :name name` |

具名定义优先直接调用；`%::` / `%{}` 只保留给显式运行时 prototype、动态跨模块构造和兼容边界。
`surface-latest-v2` 会自动处理能静态解析到项目定义的旧写法，并跳过匿名 `_`、动态或被局部遮蔽的原型。

Struct 字段是定义的一部分，因此已知 struct 上的 `:field` 和 `.field` 直接返回字段声明类型，
不再自动包装 `Option<T>`。不存在的字段会在静态检查阶段报告，运行期也会抛出普通错误；
升级业务代码时应删除这类访问后的 `.unwrap`。Map 等动态容器的访问仍返回 `Option<T>`，
`get-in` 也继续保留可失败路径语义，不能批量删除其 unwrap。

推荐先执行 `calcit calcit.cirru --check-only`，按诊断逐项替换，再运行完整 JS 回归。不要先全局删除
`.unwrap`；只处理接收者已被推断为 Struct 且字段在 `defstruct` 中声明的访问。

#### Option 返回 API 对照

以下 API 不再用 `nil` 或 `-1` 表示缺失。把结果直接传给算术、字符串或集合函数时，诊断会显示完整的
`Option<T>` 推断类型，并建议用类型化 `*-or` 查询终点、`.unwrap-or`、`if-let` 或 `match` 显式处理：

| API | 当前返回类型 | 迁移注意点 |
| --- | --- | --- |
| `find-index` | `Option<Number>` | 不再用 `-1`；索引运算前先处理 `Option :none` |
| `first` / `last` | `Option<T>` | 空集合和空字符串可能没有元素 |
| `nth` | `Option<T>` | 越界是 `Option :none`；不要把结果直接当元素值 |
| `get` | `Option<T>` | Map/List 等可缺失查找返回 Option；显式 `Dynamic` 的运行值若为 Struct，则按运行时字段名返回 `Option<Dynamic>`；已知 Struct 改用 `(:field value)` |
| `get-in` | main 的 0.31.0-alpha.1 起为 `Result<T, PathError>`（开放动态路径常为 `Result<Dynamic, PathError>`） | 缺失是 `PathError :missing`，中间值形状错误是 `PathError :shape`，见[路径查询迁移](#get-in-result) |
| `get-env` | `Option<String>` | 未设置的环境变量是 `Option :none` |

不要用 `str` 掩盖尚未处理的 `Option<T>` / `Result<T,E>`。默认 strict mode 会以
`E_ENUM_CONTRACT` 拒绝这种隐式转换；先用 `match`、`.unwrap-or` 或对应 helper 取出 payload。
如果目的就是打印 enum 的诊断表示，显式使用 `to-lispy-string`。迁移期间可用
`--compat-types` 暂时保留旧渲染路径。

默认严格诊断还会检查这些访问 API 的接收者能力。`first`、`last`、`nth` 只接受可静态确认的
`List<T>`、`String` 或 `Enum`，`get` 另外接受 `Map<K,V>`；把 Number、Set、静态已知 Struct、函数或未收窄的
optional/FFI host value 传入时会报告 `E_FN_ARG_TYPE_MISMATCH`，而不是把 core schema 中保留的
Dynamic 接收者位置当成任意值逃生口。Struct 字段改用 `(:field value)`，optional receiver 先 match/unwrap，
FFI value 在 adapter 边界完成 validate/convert。显式声明的 `Dynamic` receiver 仍保留开放数据运行时路径；
当运行值为 Struct 时，`get` 按 tag/string/symbol 字段名返回 `Option<Dynamic>`，便于在不调用 raw primitive
的前提下实现允许缺失的边界查询。

```cirru
let
    xs $ [] 1 2 3
    predicate $ fn (x)
      fn-type $ Fn Number (-> Bool)
      > x 1
  let
      idx $ find-index xs predicate
      safe-idx $ idx .unwrap-or 0
    &+ safe-idx 1

match (get-env |APP_MODE)
  (:some mode) (println mode)
  (:none) (println |development)
```

上例使用原生 `match`，它统一处理 `Option` 的 `:some` / `:none` 并提供穷举检查。
Calcit 0.14.16 已移除旧 `tag-match` 表层入口；升级前请用 Calcit 0.14.15 执行
`calcit fix --rule tag-match-to-match-v1`。

只有业务语义确实有合理默认值时才用 `unwrap-or`；需要区分“缺失”和“存在”时保留两个分支。

查询结果立即采用默认值时可直接机械迁移，不改变原查询 API 的 Option 契约：

```cirru.no-check
get-or config :port 6000
; =>
(get config :port) .unwrap-or 6000

get-env-or |mode |release
; =>
(get-env |mode) .unwrap-or |release
```

`get-in-or`、`first-or`、`last-or`、`nth-or` 同样改为对应查询后调用 `.unwrap-or`。
fallback 必须与 payload 类型兼容；需要区分缺失分支时改用 `if-let` 或穷尽 `match`。

上述 method 迁移要求查询接收者能静态推断为 `Option<T>`。如果 legacy Map、配置或 FFI
边界仍把查询结果擦除为 `Dynamic`，检查器会报告 `W_DYNAMIC_NOMINAL_METHOD_RECEIVER`，而不是
允许代码在运行时把 Option 值误当作 operator。先在真实边界 decode 或 narrow，并声明能由实现
证明的 schema；业务层得到 `Option<T>` 后使用接收者 method。`option:unwrap-or` 等函数形式不是
未类型化边界的逃生口：把裸 Dynamic 传入它们同样受到严格名义参数检查，不能靠具体 fallback
证明输入已经是 Option。已证明的 `Option<Dynamic>` 可以合法保留开放 payload；读取结果后，
仍须在具体使用处提供相应证据，不能把 fallback 当作 payload 验证。

开启 strict mode 后，同一问题会升级为 `E_DYNAMIC_METHOD_DISPATCH`（prefix）或
`E_DYNAMIC_METHOD_DISPATCH`（postfix），不再继续生成运行时动态派发。这里的迁移是确定性的：补出
`Option<T>` / `Result<T, E>` receiver schema，或用受检 adapter 先转换外部值，再返回名义结果；
仅改成 `option:*` / `result:*` 调用不会建立输入证据，不要用 `unsafe-coerce` 批量压制。

其他无法静态 specialization 的项目 method 也会在 strict mode 使用相同的 prefix/postfix error。
诊断会区分缺失 schema、Dynamic value/callable、legacy Optional、未绑定 generic/type-slot，以及显式
`:js-ffi` Dynamic boundary。按分类补 concrete/nominal schema、trait `:where` 或 entry slot binding。
`:js-ffi` 只声明 host capability，不授权运行时 method lookup；adapter 必须在返回业务层前转换 host
值或附加 external-object trait。

strict 项目源码也不能直接依赖 `&get-raw`、`record-get` / `&struct:get`、手写 `&%{}`，或缺少匹配 nominal
layout/index/tag evidence 的 `&struct:nth`。这些形式会报告 `E_STRUCT_CONTRACT`。
collection lookup 改用返回 `Option<T>` 的公开 API，Struct 字段改用 `(:field value)`，已知 Struct 构造改为直接调用
`StructName :field value`。
compiler/macro lowering、core internals、可复用 `defimpl`，以及 evidence 完整的 persisted indexed IR 保持可用。
已持久化的 `&%{}` IR 也可以保留，但必须能解析到具体 `defstruct`，并且每个声明字段恰好出现一次；
缺字段、重复字段或未知字段仍会被拒绝。

默认严格诊断下，`unsafe-coerce` 还必须位于当前 definition 的结构化 `Fn` schema 所声明的
`:features $ #{} :js-ffi` 或 `:erased-cache`（类型擦除缓存的恢复点，见上文）词法范围内，否则报告 `E_UNSCOPED_UNSAFE_COERCE`。`js-ffi.raw.*`
一类 namespace 约定只用于 inventory，不授予权限。迁移时把 assertion 收拢到小 adapter，完成 host
value 的 validate/convert 后只返回 typed Calcit data；即使已正确标记，release quality gate 仍需审核
对应的 per-definition `unsafeCoerce` baseline。

#### `.trim` / `.blank?` 接收者迁移

`.trim` 与 `.blank?` 只对静态推断为 String 的接收者可用。若错误写成 `unknown method .trim for map`，
重点不是给 Map 增加方法，而是先修正数据流：当前接收者已被推断成 Map。可将接收者收紧/转换为 String，
或改成 `(trim receiver)` / `(blank? receiver)` 获取直接的参数类型诊断。新的 unknown-method 错误会同时写出
实际接收者类型和这两个函数形式；不要用 `unsafe-coerce` 掩盖业务数据类型错误。

#### 接收者方法与内部函数的边界

业务源码统一写接收者方法，例如 `xs .map f`、`m .keys` 和 `cell .deref`。当接收者类型已知时，
预处理器会根据类型及其 impl 表把调用专门化为对应的小写内部函数，例如 `&list:map`、`&map:keys`
或 `&atom:deref`；这些 `&scope:name` 名称是编译器、core 实现和生成代码之间的内部 ABI，诊断和
迁移建议不应要求业务代码手写完整内部名称。本阶段已让内建 Map/Ref 接收者生成直接内部调用；
自定义 nominal 类型会先按其 impl 表静态选中实现，而匿名函数实现到直接符号调用的代码生成仍会分阶段收紧。
默认严格模式拒绝未能静态专门化的 Dynamic 接收者方法调用，并报告 `E_DYNAMIC_METHOD_DISPATCH` 或
`E_DYNAMIC_METHOD_DISPATCH`；应通过补 schema、类型收窄或显式边界继续迁移。只有兼容模式可能保留历史动态分派。

这次收紧后，常见迁移如下：

| 旧的宽松写法 | 类型化写法 | 原因 |
| --- | --- | --- |
| `deref custom-box` | `custom-box .deref` | 公共 `deref` 只接受 `Ref<T>`；nominal 类型由自己的 impl 解析 |
| `keys struct-value` | `struct-value .to-map .keys` | `.keys` 的接收者是 `Map<K,V>`，Struct 字段来自静态定义 |
| `merge struct-value patch` | `struct-with struct-value (:field value)` | `merge` 保持同一 `Map<K,V>` 契约，不再兼作 Struct 更新 |
| `merge map-value nil` | `map-value` 或显式条件分支 | `nil` 不再充当空 Map；缺失状态应建模为 `Option<Map<K,V>>` |

`&map:keys` 在 native、JS 与 WASM 后端都返回 `Set<K>`，与公开 `.keys` schema 一致。若项目曾直接
依赖这个内部函数返回 List，应迁移为 `.keys` 并在确实需要顺序容器的位置显式转换。

`&list:nth` 是 core/backend 使用的内部、成功返回 `T` 的索引原语；越界或非整数索引现在会报错或 trap，
不会再以 `nil` 冒充 `T`。业务代码需要表达缺失时使用公开 `nth`，其结果是 `Option<T>`。

### 3.3 统一 entries

顶层 `:configs` 已停止被普通 runtime loader 加载。使用当前 Calcit 的一次性 formatter 迁移入口执行：

```bash
calcit calcit.cirru edit format
calcit calcit.cirru config show
```

`edit format` 会把旧 `:configs` 迁移为 `:entries.default` 并输出迁移计数；普通 runtime loader 不保留双格式解码分支。
若旧 `:configs` 与现有 `:entries.default` 冲突，或包含未知字段，formatter 会报错而不会静默覆盖。迁移后应审阅：

当前 formatter 还会把 `:files` 下的 namespace key 与 `:defs` 下的 definition key 统一写成 Symbol。loader 继续兼容旧 String key；若同一名字同时以 String 和 Symbol 出现，归一化后会明确报重名，避免静默覆盖。该变化只规范化标识符表示，不改变定义语义。

- 每个 entry 都有明确的 `:mode :native` 或 `:mode :js`。
- named entry 是完整配置，不继承 default 的 modules/type slots。
- `:init-fn` / `:reload-fn` 使用 definition symbol，而不是继续新增字符串值。
- entry 用 `:description` 说明用途，便于维护者和 Agent 选择正确入口。

### 3.4 Type slots

类库用 `deftype-slot` 声明由应用提供的编译期类型时，每个使用该 slot 的 entry 都要单独绑定：

```bash
calcit calcit.cirru config type-slots
calcit calcit.cirru config set-type-slot :dispatch-op app.schema/DispatchOp
calcit calcit.cirru config set-type-slot --entry test :dispatch-op app.test-schema/TestDispatchOp
```

未绑定 slot 会回退到 `Dynamic`，可能让 callback 检查和 method specialization 失去静态证据，因此 0.37.0 起报 `E_UNBOUND_TYPE_SLOT` 错误（绑定成 `Dynamic` 也一样；0.36.x 是 `W_UNBOUND_TYPE_SLOT` Notes）。升级后应逐 entry 检查，而不是只验证 default。

### 3.5 旧 schema 与动态类型

`:any` 只保留为 `:dynamic` 的兼容拼写；新 schema 不应继续引入。`edit format` 会输出 `W_LEGACY_ANY` / `W_DYNAMIC_TYPE_DEBT`，但不会猜测并自动改写类型关系。执行：

```bash
calcit calcit.cirru analyze weak-types --only coverage --summary-only
calcit calcit.cirru analyze weak-types --only coverage --deps --summary-only --format json
calcit calcit.cirru analyze weak-types \
  --only schema-dynamic,unresolved-type-slot,code-dynamic,code-nil \
  --intent unresolved,declared-unit \
  --summary-only
calcit calcit.cirru analyze weak-types --only deprecated-call --summary-only
```

兼容函数的 `:deprecated` 标签与定义文档也可由 `query context` 查询（`app.compat/old-text` 只是示例，换成弃用报告列出的你项目里的定义）：

```bash
calcit calcit.cirru query context app.compat/old-text --format edn
calcit calcit.cirru fix --preset surface-latest-v2 --include-attached --format edn
calcit calcit.cirru fix --preset core-api-0.28-v1 --include-attached --format edn
```

`calcit.core` 已没有带弃用标签的定义，最后一个 `&format-ternary-tree` 在 0.33.0 删除；`vals`、`optionally`、`join`、`turn-str`、`turn-string`、`remove-watch` 已在 0.31.0 删除，见上方删除表，不需要另一份迁移名称表。
普通函数成功预处理时，弃用报告用编译器解析目标排除局部同名参数并识别 namespace alias；
quoted data 不计为调用，推荐方法复用旧内部 helper 也不计为旧函数调用。
无法预处理的定义保留保守 source 报告，仍需修正原编译问题后重新检查。
这些新增标签会改变旧项目的 `deprecatedCalls` 预算，随非 patch 升级交付；入口本身仍保留，
不要仅为压低预算删除断言或放宽类型。fix 的附带扫描需显式选择 `--include-attached`，
先审阅 preview，再以新 revision 应用，随后重放 `:tests` 和业务入口。

`case-default` 已在 0.31.0 删除，首选原生 `match`，迁移方式见“删除已弃用的核心名字”一节。`case` 暂未标记弃用，字面量模式下同样展开为 `match`。

旧的 macro `Fn` / whole-`Dynamic` schema 不再作为运行时兼容格式：Snapshot loader 会在解析阶段以 definition 的完整 path 拒绝它。
若旧 Snapshot 已经包含结构化 `CodeEntry` 和 canonical `:entries`，可用当前 `edit schema` 显式补齐严格
`Macro` contract（声明 `:required` / `:optional` / `:rest`、`:expansion` 和 `:capabilities`）。这条源码修正路径
仍校验被修改的契约和 namespace 边界；普通查询、格式化和执行不会因此接受旧宏。若 package 声明与本地 namespace
不一致，可把 `config set package` 与所有必要的 `edit schema` 放在同一事务，先 dry-run，再携带返回的 revision 应用。
事务提交前要求整个 Snapshot 的宏契约合法；只修改 package 而留下旧宏的事务会失败，原文件不变。
尚有旧 `:configs` 的结构化 Snapshot 仍需先用最终兼容的 Calcit 0.13.50 做格式转换；0.13.51 也保留为旧契约修正入口。
若来源仍是更早的 direct-quote Snapshot，则直接用当前 `calcit calcit.cirru edit format`：隔离 formatter 会从参数形状生成
`Syntax` / `Expr<Dynamic>` / 空 capabilities 的保守严格 contract，避免要求一个无法读取该 direct-quote 格式的中间版本。
两条路径都必须审阅并收窄生成的 contract，并使用 `--deps` 检查实际解析的模块版本，不能用依赖仓库尚未发布的 main 代替。

有命中时去掉 `--summary-only` 查看 definition、Snapshot path、detail、suggestion 和 deprecated
目标文档。`--only coverage` 会把缺失或部分 schema（包括没有元素类型的 List/Map/Ref）列出来；
`weak-types` 同时区分 unresolved dynamic、unbound type slot、明确 JS FFI 边界、Unit nil 和旧 Optional 兼容债务；
`deprecated-call` 视图按调用位置指出已废弃 API。输入/输出共享类型时用 `:generics`，只约束能力时用 trait
`:where`，collection/ref 保留类型参数，有限异构值使用 enum。真正的 JS FFI 边界应显式标记
`:features $ #{} :js-ffi`，并在进入 typed code 前 validate/convert。无返回值使用 `Unit`；业务缺失
使用 `Option`，需要错误信息时使用 `Result`，不要让旧 `Optional<T>` 或裸 `nil` 无限保留。

strict mode 还会以 `E_BROAD_TYPE` 拒绝既没有结构化根 schema、也没有嵌入式
结构化 `Fn` hint 的可达项目函数，以及绕过 Snapshot loader、没有结构化根 schema 就直接进入预处理的
programmatically supplied macro；宏体内嵌套的函数 hint 不属于 macro contract。迁移时先声明完整 `Fn`
或 phase-aware `Macro` 结构；旧 Snapshot 中已有的嵌入式 `Fn` hint 仍可作为函数契约证据。正常从
Snapshot 加载的 legacy runtime `Fn` / whole-`Dynamic` macro 会更早在 loader
阶段携定义路径失败。若参数、返回值或宏表达式确实开放，只在对应位置写 `Dynamic` /
`Expr<Dynamic>`，不要用根 `Dynamic` 擦除整个契约。

当 `Dynamic` 实参进入重复出现的泛型位置时，strict mode 会进一步报告
`E_ERASED_GENERIC_RELATION`。例如 `Fn<T>(T) -> T`、同类型比较或参数化容器转换都依赖调用点保留
`T` 的关系；把未知值直接传入会让返回值或其他参数无法再被静态关联。应先 narrow/validate 成具体
类型，再调用泛型 API。确实开放的操作应收拢到一个小型 adapter，并让 adapter 的结构化契约明确
不承诺该泛型关系；开放容器直接用通用入口：`Map<K,Dynamic>` 用 `merge`，`List<Dynamic>` 用 `concat`，
泛型参数绑定为 `Dynamic` 即可，不要再在业务代码里直接使用 `&merge` / `&list:concat`。旧的
`merge-dynamic` / `concat-dynamic` 已弃用；`core-function-alias-v1` 已在 0.31.0 退役，需在升级前用 0.30.x 的 CLI 运行该规则迁移。
非 strict 模式保持原有兼容行为，便于渐进迁移。

当开放 `Dynamic`（或同形容器中的 `Dynamic` 成员）进入包含 Struct / Enum 的封闭参数契约时，
strict mode 报告 `E_CALL_ARGUMENT_UNPROVEN`，并指出参数位置和目标契约。文本边界使用
`parse-cirru-edn-as` / `try-parse-cirru-edn-as`，已求值的 host/FFI 数据使用 `decode-map-as` /
`try-decode-map-as`；更复杂的 host 值在小型 typed FFI adapter 内完成验证和收窄。该规则不扩大为
所有 `Dynamic` 到 primitive 的调用，非 strict 模式也继续支持渐进迁移。

需要定位未能静态分派的调用时，可对每个 entry 运行只读动态方法报告：

```bash
calcit calcit.cirru analyze weak-types --only dynamic-method --summary-only --format json
calcit calcit.cirru --entry test analyze weak-types --only dynamic-method --format json
```

该报告只统计无法静态专门化的方法调用，不混入普通类型或 JS FFI warning；默认不统计依赖，
维护模块时可加 `--deps` 查看完整可达范围。报告本身不再提供 `--max` 数量门槛；
CI 应运行默认严格 `--check-only`，由编译器诊断决定类型正确性。

### 3.6 存量项目的类型收紧策略

先让默认严格 `--check-only`、definition `:tests`、目标后端行为测试通过；
`weak-types` 及其 `coverage`、`deprecated-call` 视图是定位报告，不按命中数充当类型正确性门禁。
确实动态的 JS FFI 边界应显式声明和收窄，不要通过忽略 warning 伪造通过。

`analyze quality` 与 baseline 已在 0.41.0 删除；升级到 0.41.0 时从 CI 删掉这一步和 baseline 文件（见本页 0.41.0 一节）。旧格式、按 definition 的预算及 0.14.x 迁移命令只作历史参考，见
[历史版本迁移记录](upgrade-history.md#014x-质量-baseline-迁移)。

```bash
calcit calcit.cirru --check-only
calcit calcit.cirru --entry test
```

#### 公共 equality 改为同类型契约

公共 `=`、`not=` 和 `/=` 只接受同一静态类型的操作数：`=` 的第一个参数和所有 rest 参数共享类型变量
`T`，另外两个函数的左右参数也共享 `T`。底层运行时仍能比较不同类别的值，但应用代码不能再依赖这种
隐式跨类型行为；它通常来自未收窄的 FFI 值、把类型谓词写成 equality，或遗漏了 nominal enum 的
pattern match。

泛型 `T` 一旦由实参确定为 Number、String 或某个名义类型，后续 `nil` 不会把它隐式扩成
`Optional<T>`；先传 `nil` 再传具体值也会拒绝。这同时适用于固定参数和 rest 参数。
`= nil nil` 仍合法；空 List 与 `Option :none` 中的 `Never` 仍可由后续同型实参的 payload
精化，因为没有 payload 的底类型与实际的 `nil` 值不同。需要表达业务缺席值时使用名义 `Option`。

升级后出现 `W_FN_ARG_TYPE_MISMATCH` 时，根据值的来源选择明确迁移：

- 两边本应是同一种数据：先 parse/normalize，再比较；
- 一边来自 Dynamic 或 FFI：在 adapter 中使用 typed FFI、validator 或 `assert-type` 收窄；
- 只是判断类别：使用 `string?`、`number?`、`tag?` 等类型谓词；
- 比较 Option/Result 或其他 nominal enum：先使用对应 predicate/method 或 pattern match，再比较 payload。

不要在应通过类型收窄或名义建模解决的业务代码中盲目用 `&=` 掩盖真实类型错误。`calcit.core/&=` 作为唯一经过审计的跨后端开放深比较入口，已正式去掉 `:internal` 标记并在 Native / JS / WASM（非碰撞或装箱操作数）上提供一致的结构比较合同（宿主句柄仍由 `E_FN_ARG_TYPE_MISMATCH` 拒绝）；`&compare` 继续保留内部跨类型全序语义，开放 Cirru EDN 排序应优先使用受检入口 `edn:sort`。

### 3.7 format 的边界

`calcit edit format` 负责可解析性、canonical serialization 和已知旧结构迁移；它不是完整的语义 linter。告警写到 stderr 且不会阻止格式化。CI 需要在 format 后检查 `git diff`，并单独读取 `weak-types --only coverage --format edn` 与 `weak-types --format edn`；对接 JSON-only 工具时再选 `--format json`。存量项目自己的质量阈值不得代替默认严格类型诊断。

### 3.8 Trait impl 从 tag method bag 迁移为 nominal impl

旧代码可能把 tag 作为 `defimpl` 的 trait 参数：

```cirru.no-check
defimpl :RenderImpl :Render $ .render
  fn (x) str x
```

这种 originless inherent method bag 已退役：`defimpl` 现在要求第一个参数是被实现的 struct/enum 类型、trait 是 symbol，遇到 tag 会以
`E_LEGACY_DEFIMPL_TAG` 失败。它本来也不会满足 `assert-traits`、函数/数据结构的 `:where` 约束，也不能被
`&trait-call` 选中。需要能力约束的代码应改成：

```cirru
deftrait Render (.render :fn)
defstruct Widget (:name String)
defimpl Widget Render
  .render $ fn (x) str x
```

升级时还要修复以前被宽松实现接受的问题：

- concrete trait impl 必须完整实现声明的方法，且不能夹带 trait 未声明的方法；
- trait method 的值必须可调用；native 预处理在签名信息可用时还会检查函数签名；
- 同名方法不会跨 impl 拼接成一个 trait，也不会让两个独立 trait 互相冒充；
- list/map/set/string/number/struct/enum 等内建能力现在由 native 与 JS 共用的 nominal core impl 表提供。

建议在升级验证中显式覆盖两类负向用例：只有 `TraitA/.method` 时，`assert-traits value TraitB` 和 `&trait-call TraitB :method value` 都必须失败。

WASM 现在通过 `calcit wasm` 与 `calcit wasi` 提供公开 preview 命令，但仍不承诺 trait runtime table。能在预处理阶段消除的 trait 元数据仍可参与编译；残留的 `&impl::new`、`impl-traits` 或 `&assert-traits` 会明确报出“不支持 runtime trait table”，而不是静默返回 `nil`。现有 JS 生态可以继续以 JS 为主；希望迁移到 WASM 的项目应先用 `--check-only` 获取明确的 unsupported 边界，再逐步收窄宿主能力。

---

## 4）Yarn Berry 升级检查

### 4.1 packageManager 固定

```json
{
  "packageManager": "yarn@4.12.0"
}
```

### 4.2 CI 基础模板（GitHub Actions）

```yaml
- uses: actions/setup-node@v6
  with:
    node-version: 24

- name: Enable Corepack
  run: |
    corepack enable
    corepack prepare yarn@4.12.0 --activate
    yarn --version

- uses: calcit-lang/setup-calcit@v1

- name: Install deps
  run: caps --ci && yarn install --immutable

- name: Verify Calcit runtime toolchain
  run: caps verify --toolchain

- name: Validate Calcit snapshot and types
  run: |
    calcit calcit.cirru edit format
    git diff --exit-code -- calcit.cirru
    # `calcit config show` lists every configured :entries item, including default.
    while IFS= read -r entry; do
      if [ "$entry" = "default" ]; then
        calcit calcit.cirru --check-only
      else
        calcit calcit.cirru --entry "$entry" --check-only
      fi
    done < <(calcit calcit.cirru config show | awk '/^Snapshot Entries:/{in_entries=1; next} in_entries && /^  [^ ]/{print $1}')

- name: Run project tests
  run: |
    calcit calcit.cirru test --tag unit --require-match --summary-only --format json
    calcit calcit.cirru --entry test
```

> ⚠️ CI 中安装的 Calcit 项目版本来自 `deps.cirru`，Action release 只决定安装器协议是否足够新。普通 workflow 不传 `version`；升级时修改 `deps.cirru`，并在需要新安装器能力时更新 `calcit-lang/setup-calcit`。不要在 `caps --ci` 之前运行 `calcit` 命令，否则会使用默认旧版模块缓存。完整模板见 [GitHub Actions](../installation/github-actions.md)。

说明：若项目依赖 `packageManager: "yarn@4.12.0"`，优先先执行 Corepack 激活，再让 CI 触发 Yarn。不要让 `setup-node` 的 Yarn cache 或其他 Yarn 调用早于 `corepack enable` / `corepack prepare`，否则可能误用 runner 上的全局 Yarn 1。 `caps --ci` 参数保证在 CI 加载模块时使用 HTTPS 协议，避免 CI 环境下的 SSH key 问题。

注意：`weak-types` 及其 `coverage`、`deprecated-call` 视图仍是展示报告，不按命中数量失败；类型正确性只由 `--check-only` 判定。
`analyze quality --baseline ...` 已在 0.41.0 删除，旧 CI 里的这一步要一并删掉。
`test --require-match` 会避免 tag 或 scope 写错后零测试仍退出成功。项目没有 named `test` entry 或
definition-attached unit tests 时，应删除对应示例行并替换成项目真实测试命令，而不是机械照抄。

### 4.3 lockfile 迁移

如果 `yarn install --immutable` 因 lockfile 格式变化失败：

1. 先执行一次 `yarn install` 生成新格式 lockfile；
2. 再执行 `yarn install --immutable` 做严格校验。

---

## 5）升级后最小验证矩阵

验收顺序与证据以页首 [当前升级闭环](#当前升级闭环) 第 4、8–11 步为准。下列检查补充该顺序中按项目情况才需要的部分：

1. `caps tree`：确认根开发依赖存在，传递模块的开发依赖未进入图
2. 需要定位未能静态分派的方法时，对相关 entry 运行只读 `analyze weak-types --only dynamic-method --format json`
3. 从 CI 删掉 `analyze quality --baseline ...` 和 baseline 文件（0.41.0 已删除该命令）；`coverage`、dynamic/nil `weak-types`、`deprecated-call` 只作为定位报告
4. 声明支持 watch 的 entry 另行验收 `-w`；普通运行默认 once
5. `package.json` 中与编译/构建相关的脚本

### 老项目失败时的定位顺序

| 阶段 | 命令 | 主要发现 | 是否自动阻断 |
| --- | --- | --- | --- |
| 依赖图 | `caps tree/status/verify` | 递归版本、链接、store/native 收据 | 状态异常会阻断；普通图告警用 `--strict` 收紧 |
| Snapshot 规范化 | `calcit edit format` + `git diff` | 旧 configs/schema 拼写和规范化建议 | format 告警不阻断，diff 需人工审阅 |
| 问题写法 | `calcit fix --preset surface-latest-v2 --format edn` | 多表达式 body 与单表达式位置的冗余 `do`、旧数据 API、具名 `%::` / `%{}` 构造与可应用 replacement | preview 不写入；Cirru EDN 展开 rule IDs；apply 前后均需 staged validation |
| entry 预处理 | `calcit --entry ... --check-only` | 配置、缺失定义、参数/返回值、数据与 trait 类型错误 | 错误或 warning 均阻断 |
| 动态分派 | `calcit analyze weak-types --only dynamic-method --format json` | 动态 receiver 与无法专门化的方法；默认排除依赖和无关 FFI warning | 只读定位；`--deps` 可审计依赖，正确性由 entry 预处理判断 |
| 静态债务 | `analyze weak-types [--only coverage\|deprecated-call] --format edn` | 覆盖率、dynamic、nil/Optional、废弃调用 | 报告本身不按命中数阻断 |
| Typed Core IR 就绪度 | `analyze typed-ir [--ns <ns>] [--strict] --format edn` | `:portable-ready`、`:js-target-ready`、Core Lint、Perceus RC 与逐项 `:remedy` | 默认只读报告；传 `--strict` 按可移植静态核心阻断 |
| 示例与测试 | `check-examples`、`docs check-md`、`calcit test --require-match` | API 示例、文档片段、definition-attached tests | 失败或未匹配测试时阻断 |
| 行为与后端 | entry、Node/Vite、项目测试 | native/JS/FFI 的真实行为差异 | 由进程退出码阻断 |

每次失败先查看终端诊断；需要完整运行栈时再看 `.calcit/error.cirru` 或执行
`calcit calcit.cirru query error`。针对单个定义可用 `calcit query context <ns/def> --format edn`，针对
具体表达式可用诊断返回的 Snapshot path 调用 `calcit query type-at <ns/def> --path code@... --format edn`；只有对接 JSON-only consumer 时才显式改用 JSON。

call graph 的 `--show-unused` 只能作为 entry-relative 线索；公开 API 和替代入口可能被列为 unreachable，不能据此自动删除。

## 限制

- Number 精确文本支持不允许把未经解码、无法证明 `ToString` 的开放 `Dynamic` 自动当作可转换值。
- 二义的 trait 调用仍可能被静态拒绝。
- 未证明的一等函数边界仍可能被静态拒绝。
- `calcit js`（含 `:mode :js` 与 `calcit js --check-only`）直接对入口可达定义执行 Typed Core JS 目标校验（拒绝 `Dynamic`、`Opaque`、`defwasm-import` 与未授权 `:js-ffi` 边界），升级前可运行 `calcit analyze typed-ir` 一并完成全程序 Core Lint 与 Perceus 引用计数验证。
