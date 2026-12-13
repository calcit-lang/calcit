# RFC 整理索引

更新时间：2026-12-13

## 当前入口与状态

- [分层语义与 Agent 可执行修复](09-12-layered-semantics-and-agent-fixes-rfc.md) 是当前表层语言、typed core、backend 与 source fix 的共同契约。
- 实际操作以 [Agent 指南](../docs/CalcitAgent.md)、[类型指南](../docs/type-guidance.md)、[项目升级手册](../docs/run/upgrade.md) 和代码/测试为准；RFC 描述设计边界，不代替可执行验收。
- `Active` 表示仍有约束力的设计或正在推进的提案；`Implemented` 表示已落地的设计记录；`Partial` 表示仅部分落地，阅读时必须核对未完成项。
- `Superseded` 表示已被较新的契约取代，不再作为新增实现依据；`Historical` / `Withdrawn` 仅供追溯，不能当作当前推荐方案。`Draft` 与 `Review-needed` 尚未成为已接受的规范。
- 保留过时 RFC 的设计背景时，在正文开头标明替代入口；已有 [editing-history 档案](../editing-history/README.md) 不做大规模重写。

## 当前保留文件

| 文件 | 状态 | 建议 |
| --- | --- | --- |
| `02-04-runtime-traits-plan.md` | Implemented | 已落地的 trait 设计记录；用户语法以 traits 文档为准。 |
| `02-17-register-platform-api-rfc.md` | Active | host capability / register API 规范草案。 |
| `03-16-runtime-boundary-refactor-plan.md` | Historical | DefId/CompiledDef/RuntimeCell 已落地的内部重构记录。 |
| `03-18-query-def-tree-show-chunked-display-plan.md` | Implemented | query def / tree show 分块展示已实现（`--chunk-*` 参数）。 |
| `04-13-call-arg-literal-rewrite-rfc.md` | Historical | 调用参数字面量重写的设计记录；当前行为见 structs 文档的 Map-to-Struct 改写一节。 |
| `04-13-type-slot-mechanism-rfc.md` | Partial | Revision 3：已落地无条件擦除与 entry `:type-slots`；环境指纹和 namespaced identity 暂缓。 |
| `04-15-match-syntax-rfc.md` | Historical | 原生 `match` 当前写法见 enums 文档；`tag-match` 已删除。 |
| `04-15-type-directed-optimization-catalog.md` | Implemented | P0–P7 已完成的优化记录。 |
| `05-12-program-diff-rfc.md` | Implemented | `calcit analyze program-diff <GIT REF>` 的设计记录；当前参数与输出以 CLI 帮助和 query 文档为准。 |
| `06-01-generic-binding-unification-rfc.md` | Partial | 命名类型泛型绑定统一；泛型 Struct/Enum 已落地，当前写法见 structs 与 static-analysis 文档。 |
| `06-15-effects-graph-rfc.md` | Partial | Phase A 只读分析已实现，effect schema 未做。 |
| `07-06-semantic-tree-navigation-rfc.md` | Partial | path 选择器与 anchors 已实现；按 `--anchor` 编辑未做。 |
| `07-08-ffi-features-and-js-object-type-rfc.md` | Implemented | 函数 schema `:features $ #{} :js-ffi` 与 JsObject 类型的设计记录；当前规则见 js-interop 文档。 |
| `07-19-doc-knowledge-index-rfc.md` | Partial | `docs graph` 已实现；snapshot code_refs 与 LLM 上下文未做。 |
| `07-19-type-introspection-consistency-rfc.md` | Implemented | 类型自省一致性改进：`&methods-of` 支持裸类型定义、`Enum` Display 补 variants、`to-pairs`/`keys` 类型签名修正（第 4 项可选新增 proc 延后）。 |
| `07-26-agent-machine-protocol-rfc.md` | Partial | Agent typed result、Cirru EDN 优先、JSON 兼容的结构化输出与 definition descriptor 已实现；daemon/LSP 不做。 |
| `07-26-static-semantic-analysis-rfc.md` | Draft | 静态类型发现、类型证据、动态边界分类与统一结构化诊断。 |
| `07-26-safe-structured-editing-rfc.md` | Partial | revision/fingerprint 前置条件与 `edit transaction` 原子编辑已实现；受影响范围验证部分落地。 |
| `07-26-agent-docs-and-evaluation-rfc.md` | Partial | definition URI、文档 frontmatter 与 `yarn check-agent-interface` 已实现；完整 Agent 基准未做。 |
| `07-28-git-module-store-rfc.md` | Implemented | 当前行为见 load-deps 文档。 |
| `07-28-persistent-tree-cursor-rfc.md` | Partial | cursor 已实现，cursor user 未做。 |
| `08-14-architecture-scaffold-rfc.md` | Implemented | Cirru EDN architecture graph、existing-definition reconciliation、atomic scaffold apply、work items 与多 Agent 分工边界。 |
| `08-14-todo-placeholder-rfc.md` | Partial | compiler-known `todo!`、`E_TODO` 与 native/JS/WASM 中止行为已落地；完整 Never/control-flow inference 后续实现。 |
| `08-04-strict-cirru-edn-decoding-rfc.md` | Implemented | Phase 1：`parse-cirru-edn-as` 严格类型化反序列化、无 Dynamic 的 `EdnDecoderGraph`、名义身份与 Native/JS 一致性。 |
| `08-05-systematic-nil-reduction-rfc.md` | Implemented | 公开 nil 契约已冻结；后续生态迁移不改变当前 Option/Result 语义。 |
| `08-08-cross-backend-host-ffi-contracts-rfc.md` | Partial | `:ffi` 元数据与 JS external trait 已落地，native/WASM adapter 未做。 |
| `08-18-calcit-typed-js-ffi-boundary-rfc.md` | Partial | 三个 `E_JS_FFI_*` 诊断（`FEATURE_REQUIRED`、`FIELD_READONLY`、`TARGET_MISMATCH`）已实现；`E_JS_FFI_UNSAFE_ASSERTION` 未做。 |
| `08-21-setup-calcit-version-and-toolchain-contract-rfc.md` | Implemented | 以 `deps.cirru` 为正常项目的唯一 Calcit 版本来源；只下载 `calcit`，并由 Action 提供 `cr` 兼容链接。 |
| `08-21-js-ffi-runtime-contract-validation-rfc.md` | Draft | 在现有 typed JS FFI 声明之上增加 host guard、decoder、runtime contract tests 与 unsafe evidence。 |
| `08-21-static-type-system-evolution-roadmap.md` | Historical | 方向已并入 09-12 与 #2456。 |
| `08-29-snapshot-symbol-keys-and-tag-match-deprecation-rfc.md` | Implemented | Snapshot namespace/definition key 宽读 String/Symbol、窄写 Symbol；`tag-match` 已删除，使用原生 `match`。 |
| `09-12-layered-semantics-and-agent-fixes-rfc.md` | Active | 已接受的当前分层语义与 Agent source-fix 契约；跨层语义以此为准。 |
| `09-19-external-object-declaration-shorthand-rfc.md` | Implemented | `defexternal` 简写声明 external-object trait，lowering 为等价 `deftrait` + `:ffi` 元数据；P1、P2 已落地，P3 为可选，已延后。 |
| `10-03-trait-requires-rfc.md` | Implemented | `deftrait` / `defexternal` 的 `requires` 子句；js-ffi 已改用 `requires`。 |
| `11-16-trait-defimpl-self-rfc.md` | Implemented | `defimpl Type Trait` 内联方法的 `hint-fn` 把 `Self` 隐式绑定为实现类型，省略 `(:generics Self)` 与显式写法等价；能力挂载仍由 `(:impls …)` 显式声明（#2727）。 |
| `12-13-static-core-architecture-roadmap-rfc.md` | Active | Post-`0.62.0-alpha.5` Static Core 架构路线图：梳理 Typed Core IR / Perceus RC / `Any` / `(Dyn Trait)` / `defunion` 基线、`Unknown` 与 `Dynamic` 分离、`match`/`Never` 可达性对齐、`:features` 效应降级、双向推断边界与跨后端分阶段验证。 |

## 历史状态与后续维护

- 2026-11-29 删除了已过时的语言理论路线图（02-18）、函数 schema 双轨（03-05）、WASM 可行性与数据结构（04-15、04-16）、泛型 `:where` MFS（05-31）、`unsafe-coerce` 边界计划（07-31）与类型质量 CI（08-21）RFC，可从 Git 历史检索。
- 已删除的早期类型草案、审查快照，以及已退役的 `%{}?` 可选字段宏、`get-or` 等 Option 查询宏、`option:let` / `result:let` 绑定宏 RFC 与早期工程路线图，可从 Git 历史检索，不恢复为当前阅读入口。

## 后续维护规则

1. 若文档里的语法示例已经不符合当前实现，优先修正；
2. 若文档主要价值只剩“历史过程”，明确标为 `Historical`、`Superseded` 或 `Withdrawn` 并指向当前契约；确无独立价值时再删除；
3. 若文档保留，至少应保证示例语法与当前代码库一致。
