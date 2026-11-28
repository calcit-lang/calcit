## 开发与验证流程

### 核心步骤

- **代码规范**：执行 `cargo fmt` 保持代码格式一致性。
- **质量检查**：执行 `cargo clippy -- -D warnings` 消除潜在风险与性能问题。
- **构建验证**：执行 `yarn compile` 确保前端 TS 与 Rust 核心构建正常。
- **运行测试**：执行 `cargo test` 验证单元测试；本仓库全量集成回归沿用 CI 的 `CALCIT_PROOF_AUDIT=0 CALCIT_LINT_CORE=1 yarn check-all`。fixture 模式与默认审计门禁的关系见[主仓库开发回归](docs/features/testing.md#主仓库开发回归)，普通业务项目继续使用默认证明审计。
- **本地并发与高速回归**：优先利用本机硬件并发与 `--profile ci`（`Cargo.toml` 定义：在关闭 LTO 的同时开启优化，并保留 `debug-assertions` 与 `overflow-checks`）压缩测试执行时间：
  - Rust 单元测试与集成测试优先使用 `cargo test --profile ci`；若本机已安装 `cargo-nextest`，优先使用 `cargo nextest run --cargo-profile ci` 跨测试二进制并行调度（nextest 的 `--profile` 指它自己的配置档）。
  - 全量 `check-all` 回归先构建一次共享产物 `yarn compile && cargo build --profile ci --bin calcit`，再执行 `CALCIT_BIN="$(pwd)/target/ci/calcit" CALCIT_PROOF_AUDIT=0 CALCIT_LINT_CORE=1 node scripts/ci-check-all.mjs --shard 0/1`：复用预编译的优化二进制、跳过重复 `cargo build`/`tsc`，并在 >4 核开发机上自动放开 `check-known-assertion.mjs`、独立顶层检查与 `check-core-tests` 的并发上限（仅对共享 `./js-out/` 的 `try-js`/`try-wasm` 串行隔离；可用 `CALCIT_CHECK_JOBS=<n>` 微调并发数）。不要在运行完整门禁前重复串行前置 `check-known-assertion.mjs` 等已包含在 `check-all` 中的重型脚本。
  - Markdown 文档检查同样复用预编译产物：`CALCIT_BIN=target/ci/calcit bash scripts/check-docs-md.sh`。
- **Agent CLI 协议检查**：在本仓库执行 `yarn check-agent-interface`，验证显式选择 `--format json` 的兼容路径 stdout 可解析为单个 JSON，并记录语义查询耗时与输出字节数。该命令属于 Calcit 仓库开发流程，不适用于普通业务项目；它不改变 Cirru EDN 的原生格式地位。
- **外部项目回归**：CLI 查询、编辑或类型分析改动完成后，用已全局安装的新 `calcit` 在 Respo 等真实项目验证；有写入风险的编辑命令先作用于 Snapshot 临时副本。大项目只需要统计时使用 `--summary-only`，examples 回归优先使用 `calcit analyze check-examples --ns <ns> --def <definition>`。

### 功能准则

- **明确边界**：功能改动需考虑边界条件、错误行为及兼容性。
- **一致性**：复用现有模式，保持日志和错误信息风格统一。
- **测试覆盖**：新功能必须补齐正常路径与异常分支的测试用例。

### 收敛准则

语言与工具链优先变得更简练：一条通用规则覆盖一类问题，一个入口完成一类工作。

- **迁移期先交付下游**：优先完成真实旧项目的 canonical source、正式工具链和类型加强；新增 proof / 审计特性必须关联仍被阻断的下游仓库、最小复现与现有门禁不能表达的问题。没有真实阻塞先记录 issue，不扩展编译器；通用类型检查和跨后端语义缺陷仍按原流程修复。
- **固定改写是临时桥梁**：每条迁移改写记录适用旧写法、消费者及退场条件。已知活跃下游默认分支的源码、附带测试/示例、宏生成代码和 CI/文档引用清零，且依赖模块与未合并迁移均已核对后，在下一个非 patch 版本退役；扫描失败、未覆盖或仅语法零命中不能当作清零。旧版本迁移指南仍可发现，不为版本跨度再扩展硬编码 rule / preset 矩阵（#1568、#1694、#1696）。
- **检查留在编译器，修复交给 Agent**：长期保留通用类型/质量门禁、明确诊断与 source 定位，以及 query / tree / edit 的受保护接口；AI 根据当前合同生成项目级临时事务，经过 dry-run、revision 守卫、测试和目标后端检查再应用。业务默认值、类型放宽或 unsafe 不由编译器自动选择；安全类型关系不因固定改写退役而弱化。通用重构、schema 生成和历史命名替换优先使用现有结构化工具，不新增逐个场景的内置 fix。
- **通用类型关系优先**：收紧类型检查时，修改通用的类型关系或证明（例如 Dynamic 进入具体类型时需要证明，见 #1538），让同一规则覆盖所有构造。新增诊断编号时，在 PR 中说明为什么现有编号无法表达。
- **证据丢失走统一校验**：某个构造经改写（macro 展开、内联、`recur`、Option lowering）后丢失类型证据时，先把最小用例加入改写后校验（#1553）的回归集，再修复；同类问题优先在校验层一次解决。#1553 落地前，先把最小用例加入现有测试（`calcit/test-*.cirru` 或 `tests/` 下对应用例），并在 PR 中标注 `#1553`，之后迁入回归集。
- **跨后端回放复用一个运行器**：统一运行器（#1560）落地后，在 native / JS / WASM 上按 tag 重放 core `:tests`，新的回放需求通过给 `:tests` 加 tag 并加入统一运行器完成。落地前，继续使用现有 native core、JS 和 WASM fixture 的独立命令，扩展现有脚本而不是复制骨架；两个阶段都不新增 `scripts/check-*.mjs` 文件。
- **契约数据由工具生成**：API 基线只保存名称与签名，由 `query` 导出生成；失败语义写在定义自身的 schema、doc 或 proc 元数据中（#1558），不在基线里另写一份文字描述。
- **查询词汇保持少而稳定**：`query` 输出新增字段或概念前，先确认现有字段无法表达，并记录在 #1566；同一事实只用一个名字。
- **非 patch 版本允许 breaking change**：为废弃不合理的旧名字和旧用法，非 patch 版本可以删除旧入口；patch 版本不删除入口，也不新增会让严格检查失败的诊断。流程是先发布新入口与 guarded `calcit fix` 规则，下一个非 patch 版本再删除旧入口，并在 `docs/run/upgrade.md` 写明删除项与迁移命令（见 #1458、#1625、#1626、#1627）。
- **低层构造只留给动态场景**：类型能静态解析时，名义值使用直接构造器（`Person :name |Ada`、`Result :ok value`），不新增 `%{}` / `%::` 用法；两者保留给动态 prototype，Snapshot 中的 `%{} 'CodeEntry` 等记录字面量属于存储格式，不受影响（#1625）。
- **require 使用 Cirru syntax list**：`:require` 下的 import rule 不加前导 `[]`，`:refer` 名称列表也不加 `[]`；写成 `respo.core :refer $ render! clear-cache!`、`respo.cursor :refer $ update-state-tree` 或 `respo-ui.router :as router`。这些位置本身就是语法列表，不是运行时 List 构造。旧标记仍兼容解析，但会产生 warning；新代码、示例及 CLI 事务不要再引入。
- **文档先写事实**：用户文档和 README 先说明实际行为、用法和示例，限制集中写在末尾的“限制”小节，每条一句。避免连续的否定式声明，issue 状态、提交 SHA 和 CI 链接只写在 issue 或 PR 中。

### 测试放置（Calcit-first）

- **优先 definition `:tests`**：用户可观察的语言语义、类型推导、macro 展开、core API、runtime 行为与跨 backend 契约，默认写成 Calcit definition 的 `:tests`，用用户会写的表达式断言输入与预期结果，便于 reviewer 直接看到契约。
- **Rust 测试的边界**：parser/serializer、内部数据结构、host/FFI 边界、内存与并发 invariant、错误恢复，以及无法通过稳定 Calcit 接口合理构造的低层条件留在 Rust。backend-specific 实现可保留 Rust 精确测试，但应同时有 Calcit 侧共享语义测试。
- **迁移而非重复**：修改已有行为时，若 Rust 测试只是在间接验证可由 Calcit 表达的语义，优先迁移到 `:tests`；确认 Calcit 覆盖等价或更强后，可以删除重复的 Rust 测试。
- **不追指标**：不新增 Rust/Calcit 测试数量比例、coverage 百分比或统计 analyzer；测试位置由可 review 的语义边界决定。
- **CI 防呆**：CI 继续执行 definition-attached tests，并用 `--require-match` 或等价机制避免选择条件错误时出现“零测试通过”。新增或修改语义的 PR 需说明测试放在 `:tests` 的原因，或必须留在 Rust 的具体低层理由。详见 `docs/features/testing.md`。

### 依赖版本引用

- **版本号是 source of truth**：正式依赖、CLI 和 GitHub Actions 必须优先使用明确、已发布的精确版本或 release tag（例如 `v1.4.0`）。不要在版本位置使用裸 commit hash 代替版本号，也不要用 `@<sha> # v1.4.0` 这类注释让 hash 代理版本语义。
- **hash 只表示 revision 或完整性**：仅在上游尚未发布、复现/二分问题，或已有明确供应链策略要求不可变 revision 时使用完整 commit hash；必须在 Issue/PR 中说明原因，并另外记录对应的正式版本/tag（没有则明确写 `unreleased`）。hash/checksum 可以作为版本之外的完整性证据，不能冒充版本本身。
- **避免可移动版本**：工具支持时使用精确 release tag（如 `v1.4.0`），不使用会随发布移动的宽泛 tag（如 `v1`）。升级时直接更新可读版本，并按仓库门禁重新验证。

### 语言定位与文档一致性

- **以 Calcit 自身为中心**：文档直接介绍 nominal struct/enum、traits 与方法、Option/Result、静态分析、typed FFI、Cirru source model 和跨 backend 语义，不再以 “ClojureScript dialect” 或其他语言类比作为主要解释框架。
- **历史比较只服务迁移**：Clojure/ClojureScript 等历史影响可在迁移提示中保留；只有在避免具体语法、参数顺序或语义误判时才使用比较，不把外部语言当作设计依据。
- **统一实时应用模型**：面向 Web 应用的设计围绕 Calcium Workflow：typed operation/message envelope、串行确定性 updater、Respo/Recollect projection 与 diff/patch、revision/ack/resync、有界异步、可观测收敛。
- **能力优先以方法暴露**：新增公共抽象优先通过 trait 与 method 形成一致 API；先强化 nominal types 和 typed boundaries，再考虑增加语法或借鉴其他语言特性。
- **跨项目验证**：相关语言/生态改动优先在 Calcium Workflow 回归，并逐步用 TopixIM/Timegrass 类真实实时应用验证；Calcit、Respo、Recollect、WebSocket 与 native FFI 模块应保持层次清晰、职责一致。
- **双语协作记录**：关联 Issue 与 PR 的标题、正文和阶段性进度保持中英双语，便于跨项目追踪同一设计方向。
- **PR 开头先写用户变化**：新建或更新 PR 时，正文开头先用一段中文，从用户使用 Calcit 的角度说明本次变化：现在能做什么、行为或升级步骤有何变化，以及影响评估所需的边界。不要只罗列实现细节；纯内部、测试或协作规范改动也须如实说明是否有直接可见的使用变化。此段之后再给出原有的完整中文和英文技术说明，包含范围、设计与验证信息，不代替双语技术正文。已有 PR 不要求仅为这一规则批量追溯改写。
- **PR 双语分段**：新建或更新 PR 时，正文必须分别提供完整的中文段落和英文段落，不把两种语言混写在同一段中；已有 PR 不要求追溯改写。
- **文档与注释语言**：新增或修改面向用户的仓库文档使用中文；源代码中的注释和 doc comment 使用英文。已有内容不要求仅为统一语言而改写。
- **输出格式层次**：不传格式参数时，面向人的 CLI 输出保持 Markdown-compatible human；显式请求结构化 Calcit 数据时优先提供并在自有文档中推荐 `--format edn`，使用 Cirru EDN 的 tag、kebab-case key 与原生值语义；`--format json` 作为对接 JSON-only 工具链的显式兼容选项保留，不得成为 Calcit 自有工作流的默认结构化格式。两种结构化 envelope 必须语义等价且 stdout 各自只包含一个可解析文档；不得为格式差异新增顶层命令。
- **分层语义**：以 `RFCs/09-12-layered-semantics-and-agent-fixes-rfc.md` 为共同契约。Cirru/Snapshot 保存结构化 source；表层语言拥有用户语义；macro 展开和 typed core 只做保持语义的解析、证明与 lowering；native/JS/WASM backend 实现共同语义或明确报告 unsupported。不得让 backend 限制静默变成新的表层类型规则。
- **开放值语义**：内部 Unknown/Unresolved、用户显式 Dynamic 与 JsObject/host value 是不同概念。Dynamic 可以被保存、传递和包装，只有具体使用其内容时才要求 decode/narrow/unsafe 证据；优先修正通用类型关系，不扩展普通/动态两套平行 API。
- **Agent 可执行修复**：编译器内部 lowering 不直接写回 Snapshot。只有能唯一回到 source AST、证明保持求值与失败语义、并携带 revision/fingerprint 前置条件的建议才能成为自动 fix；不得自动插入 `unsafe-coerce`、扩大 Dynamic、选择业务默认值或修改测试预期。

### 仓库职责与拆分模块追踪

- **主仓库边界**：parser/source model、Snapshot、preprocess/type system、runtime、JS/WASM backend 语义、`@calcit/procs`、`calcit` CLI/Agent interface 以及权威 RFC/离线文档留在本仓库。短期不规划 LSP，不为假设中的 LSP consumer 拆独立 analysis 仓库。
- **拆分总索引**：跨仓库职责和迁移顺序由 [calcit#549](https://github.com/calcit-lang/calcit/issues/549) 追踪；bindgen、caps 和 native ABI 的具体任务使用总索引中的 child Issues，避免重复立项。
- **生态 Wiki 外置**：生态目录、边界、依赖层次和批量演进说明只维护在独立的 [`calcit-lang/calcit` GitHub Wiki](https://github.com/calcit-lang/calcit/wiki)，不在主仓库保存正文副本或自动镜像脚本。Wiki 用于发现和导航，各模块仓库 README/AGENTS.md、主仓库版本化文档与测试仍是具体契约的 source of truth。
- **状态必须可发现**：每个拆出或供多个仓库复用的模块，都必须在自己的 README 或 AGENTS.md 说明状态（production / experimental / template / internal）、职责与非职责、上游/下游契约和 source of truth、兼容矩阵、版本与发布策略、迁移/验证命令以及关联 umbrella/child Issues。
- **模板不冒充产品**：workflow/template 仓库必须明确标记用途及“不随业务功能迭代版本”；实验性 benchmark 也必须明确结果可比性和非生产定位。
- **迁移完成才删除**：只有目标仓库具备文档、Actions、发布或实验运行入口、兼容验证与跨仓库 smoke 后，才能从主仓库删除原实现；迁移期 README 必须同时说明当前入口与目标状态。
- **Bindgen 契约**：拆分已完成；core 只拥有 `calcit ffi export`、版本化 Interface IR schema、导出语义和最小 conformance tests。确定性 Rust/Calcit/TypeScript/WIT generation、compatibility diff、manifest、stale check、WIT validation 与 capability matrix 以 [`calcit-lang/calcit-bindgen`](https://github.com/calcit-lang/calcit-bindgen) 为准；不得把 generator preview、golden 或 WIT tooling 重新加入 core release。
- **WASM 优先**：Calcit 不再生成 Calx target。backend 投入集中在现有 WASM lowering，以可验证的小步扩大支持的表层语义；共同能力优先复用 Calcit definition `:tests`，WASM 专属 Rust/脚本测试只覆盖编码、ABI、memory layout 与 unsupported 边界。

直接使用命令修改 calcit 程序时不需要调用 cargo, 直接按照文档给出的命令行示例执行即可。

在开始任何 `calcit edit` / `calcit tree` / `calcit cursor` 修改前，先读取内嵌的紧凑 mutation contract：

```bash
calcit docs agents --contract
```

首次使用、contract digest 改变，或任务涉及契约未覆盖的能力时，再运行 `calcit docs agents --full` 或读取相关章节；不要让普通应用修改默认加载全部 ABI 与历史迁移资料。未先阅读当前契约时，不要直接改 `calcit.cirru`；旧文件名 `compact.cirru` 已停用，必须先按升级指南迁移。

### 运行模式更新（calcit / js）

- `calcit <entry>`、`calcit <entry> js` 默认都是**单次执行**（once）。
- 需要监听时，显式传 `-w` 或 `--watch`（如 `calcit -w <entry>`、`calcit <entry> js -w`）。
- `calcit <entry> ir` 仅用于编译器与生成结果调试，不作为普通项目的运行或验证方式。
- WASM codegen 通过 `calcit wasm`（browser/embedded core module）与 `calcit wasi`（WASI command module）提供公开 preview 命令；两者必须共享加载、预处理、target validation 与 codegen 语义。`calcit wasi` 默认输出 WASI 0.3.1 `wasi:cli/command` Component，支持零参数入口、`get-args`、`get-env`、`println` / `eprintln` / `echo`、`quit!`、`read-stdin-text` 与 `FsPath .read-text` / `.write-text!`；旧 `.write-text` 已在 0.29.0 退役，迁移按 `docs/run/upgrade.md` 的效果命名指引操作。预览期未迁移的宿主能力（时钟、`wait-ms`、安全随机数、`.read-dir`）保留显式 `--boundary native`（Preview 1）入口并逐项验证，不得静默回退。不要恢复 `cr-wasm` 或新增平行公开入口；Preview 1 自举通过 feature-gated 的 `calcit-wasi-preprocess-harness` 与 `scripts/test-wasi-preprocess.sh` 验证，WASI 0.3 command 另用真实 Wasmtime smoke 验证。

### calcit eval 基础与常见踩坑

- **用途定位**：`calcit eval` 适合快速验证语义/类型提示与宏展开，不等同于完整项目运行。
- **项目上下文显式加载**：位置参数 `calcit calcit.cirru eval ...` 不会自动加载项目定义；在项目根目录用 `calcit eval --dep ./ '<namespace/definition> ...'`，或指定 `--dep ./calcit.cirru`。加载不运行该项目 init/reload，片段自身调用仍正常执行；首行 `ns :require` 只导入已加载的名字，不能替代 `--dep`。用实际项目定义验证，不以 core `range` 的成功代替上下文验收。
- **可加载外部模块**：`calcit eval` 支持重复传入 `--dep`，可加载多个模块目录（路径以 `/` 结尾时读取其中的 `calcit.cirru`；仅有 `compact.cirru` 的模块会被拒绝并提示迁移）。
  - 多行 `ns` 和表达式使用真实换行，不把单引号内的字面量 `\n` 当作换行；示例见 `docs/run/eval.md`。
- **首表达式 `ns` 会注入当前 eval 程序**：当 snippet 第一个表达式是 `ns` 时，会把 `ns <NS> ...` 从第 3 个节点开始（通常是 `:require` 等规则）合并到片段自己的 namespace，用于在 eval 中显式导入命名空间。该入口会避开显式依赖中的已有 namespace，不覆盖项目的 `app.main`。
- **`docs check-md` 也支持依赖模块**：`calcit docs check-md` 可通过多次 `--dep` 传参，内部会透传给 `eval`/`--check-only`。这样 markdown 代码块可配合首行 `ns ... :require ...` 访问模块函数。
  - `docs check-md --snapshot <file>` 选择求值用的 Snapshot 文件；顶层和 config 的 `--entry` 选择 Snapshot 内的 named entry。旧 `docs check-md --entry` 会明确报错并提示迁移，不要在新脚本中使用。
  - ✅ `cargo run --bin calcit -- calcit/test.cirru docs check-md docs/CalcitAgent.md --dep ~/.config/calcit/modules/respo.calcit/`
- **顶层无需额外括号**：Cirru 语法本身就不需要"最外层括号"，顶层可以直接是表达式。可用 `calcit cirru parse -e` 观察解析结果。
  - ✅ `cargo run --bin calcit -- calcit/test.cirru eval 'range 3'`
  - ✅ `cargo run --bin calcit -- calcit/test.cirru eval 'let ((x 1)) (+ x 2)'`
  - ❌ `cargo run --bin calcit -- calcit/test.cirru eval '(range 3)'`（多一层括号会改变调用语义）
- **`let` 绑定语法**：必须用成对列表，形如 `((name value))`。
  - ✅ `let ((x 1)) x`
  - ❌ `let (x 1) x`（会触发"expects pairs in list for let"）
- **`$ (expr)` 双重求值陷阱**：在 `let` 绑定中，`x $ (f a)` 会被解析为"先求 `(f a)` 再以结果为操作符再调用一次"，触发"cannot be used as operator"。原因是 `$` 后接 `(...)` 形成了两层调用。正确写法是省略 `$`，直接写 `x (f a)` 或 `x f a`。独立一行的 `(expr)` 同理（等同于把结果再调用一次），需加前导 `,` 或改写为非括号形式。
- **末尾符号被当作函数调用**：在 `fn` 或 `let` 的最后一行，单个符号（变量名）会被当作调用（如 `acc` → 触发 "cannot be used as operator"）。需用 `, acc` 加逗号前缀传递值，或将其包在 `println` 等函数调用中返回。
  - ❌ `fn (acc item) if flag (acc) acc`（末尾 `acc` 被当作调用）
  - ✅ `fn (acc item) if flag (acc) , acc`（`, acc` 表示"按值传递"）
- **`foldl` 初始空集合语法**：`foldl xs [] $ fn ...` 中，`[]` 会因 `$` 右结合被解析为 `([] (fn ...))` 而非空列表。正确写法是先绑定 `init $ []`，再传 `init`；或对空 map 同理使用 `init $ {}`。
- **告警会使 eval 失败**：有类型告警时，`calcit eval` 会以错误退出（这是预期行为，便于阻断不安全用法）。
  - 例：`cargo run --bin calcit -- calcit/test.cirru eval '&list:nth 1 0'` 会提示 `:list` vs `:number` 的类型告警。
- **JS FFI 动态访问告警（opt-in）**：传 `--warn-dyn-method` 时，裸 `JsObject` 上的 `.-`/`.!`/`aget`/`aset`/`js-get`/`js-set`（静态字面量 key）会额外报告 `W_JS_FFI_UNTYPED_ACCESS`，提示声明 external-object trait 提升类型覆盖度；不传 flag 时静默。
- **assert-type 仅做检查**：`assert-type` 在预处理阶段生效，不会改变运行值。
  - 例：`cargo run --bin calcit -- calcit/test.cirru eval 'let ((x 1)) (assert-type x :list) x'` 依然返回 `1`，并在检查阶段报告类型不匹配。
- **常用排错方式**：遇到报错先看 `.calcit/error.cirru`，它会提供更完整的栈信息。
- **查示例用法**：可用 `calcit query examples <namespace/definition>` 查目标定义的示例。
  - 例：`cargo run --bin calcit -- calcit/test.cirru query examples calcit.core/let`

### CLI 修改指南与约束

- **优先使用 `search-replace`**：在 `calcit tree` 操作中，优先使用 `search-replace` 而非 `replace`。它基于内容定位，且在不唯一时会报错，比手动指定索引更安全。
- **全量取消 `--stdin` 支持**：由于 Shell 重定向和多行输入的复杂性，所有的修改类子命令（`edit` 和 `tree` 系列）已移除该选项。
  - ✅ 新调用使用 `--input-format cirru --code 'quote ...'` 或 `--input-format json-ast --code '[...]'` 显式声明 syntax-node 传输格式；`auto` 仅保留旧脚本兼容。
  - ✅ 使用 `--file file` 进行多行或复杂结构输入（推荐在 `.calcit/snippets/` 下创建临时文件），并同样显式传 `--input-format`。
  - ✅ 省略 `--code` `--file` 时自动从 stdin 读取（推荐用于多行代码和避免转义）。
- **路径索引动态性**：在 `tree` 系列操作中（如 `delete`, `insert`），操作会引起同级后续节点索引变化。建议**从后往前**操作，或每次修改后使用 `query search` 重新定位。
- **结构引用替换 (`tree rewrite`)**：`tree replace` 仅支持简单替换。涉及引用原始节点及其内容的复杂替换（使用 `--with name=path`）已统一移动至 `calcit tree rewrite` 命令。
- **常用的编辑操作**：
  - `edit mv-def <source> <target>`：移动定义到另一命名空间；同命名空间重命名用 `edit rename <source> <new-name>`。
  - `edit cp <target> --from <path> --path <path> [--at <pos>]`：在 AST 节点间复制内容，支持 `before`, `after` (默认), `prepend-child`, `append-child`, `replace`。
- **`calcit edit` 命名空间 import 操作格式**（三个命令的 `--code` 输入格式不同，混淆会导致静默损坏）：
  - `edit add-ns <ns>`：推荐不传 `--code`，创建空 ns 再逐条 `add-import`。若传 `--code`，必须是完整 `ns` 表达式且内部名称与位置参数完全一致。
  - `edit imports <ns> --code 'src-ns :refer $ sym'`：**不含 `:require` 前缀**，直接是规则体；多条规则用 `--file file`（每行一条）或 stdin 传入 JSON 数组 `[["src",":refer",["sym"]],...]`。
  - `edit add-import <ns> --code 'src-ns :refer $ sym'`：格式与 `imports` 单条规则相同；已存在同名来源时加 `--overwrite` 覆盖。
  - 优先用 `add-import`（带校验和覆盖保护），`imports` 只在需要全量重置所有 import 时使用。

## 发布流程规范

### 版本升级

升级版本时需同步更新两处，缺一会导致 crates.io 或 npm 发布不一致：

- 修改 `Cargo.toml` 中的 `version` 字段
- 修改 `package.json` 中的 `version` 字段（保持一致）
- 执行 `cargo update --workspace` 更新 `Cargo.lock`

### PR 与发布流程

**0.30.1 维护分支例外（维护者于 2026-10-16 明确批准）**：该版及新的配对预发布从 `release/0.30.1` 开发、验收和发布，以已发布的 `0.30.1-alpha.4` 为基线，仅回移 milestone #62 的修复及必要文档/验收。不要带入 main 上后续版本的变更，特别是 #2136 的 `get-in → Result`。下列流程中针对本版的 `main` 替换为此维护分支：普通源码、测试、CI 和文档仍通过 PR；仅纯版本提交可直接提交；必须先验证精确维护分支 SHA 的 Test 和默认 CodeQL「Push on release/0.30.1」，再从同一 SHA 打 annotated tag、发布配对 CLI / @calcit/procs 并完成消费者验收与成果 Discussion。维护线保留分支保护，不跳过 review、检查或 provenance；其他版本仍遵循 main 流程。既有 tag 不移动，其恢复使用 tag 内原有 workflow。

1. **先合并功能改动到 main**：功能分支完成后推送并等待 GitHub Actions 全绿；确认稳定后通过 PR 合并到 `main`。
2. **升级版本**：版本号更新允许直接在已验证的 `main` 上进行，不需要为版本号本身创建 PR。该例外只允许修改 `Cargo.toml`、`package.json` 的版本字段，以及仅由该版本变化产生的 lockfile metadata。执行 `cargo update --workspace` 后必须检查 diff；若依赖集合、依赖版本或其他字段发生变化，改用普通分支和 PR。提交 `chore: release <version>` 并推送 `main`。
   普通 PR 与 main push 的 Test 只跑轻量检查；发版 PR 用 `release/<version>` 分支名（或 `chore: release <version>` 标题）触发全量检查。直接推送到 main 的版本提交在 main 上自动跑全量；release PR 合并后 tree 不变时 main 上保持轻量（见 `scripts/ci-plan.mjs`）。
3. **等待 main 验证**：release PR 合并或版本提交推送后拉取最新 `main`，把当前 commit 记录为 `VERIFIED_SHA`，确认目标 tag 尚不存在，并按该 SHA 查询每个 required workflow。所有 required runs 都必须为 `completed/success`；失败、缺失或仍在运行时不得打 tag。
4. **从 main 打 tag 并发布**：只在上述验证成功后，在已同步的 `main` 上创建并推送不带 `v` 前缀的 annotated tag。推送前必须确认 tag peel 后的 commit 恰好等于 `VERIFIED_SHA`，随后创建 GitHub release；这一步不需要发布分支。它会触发 `publish.yaml` 自动发布到 crates.io 和 npm，之后继续轮询并确认发布 workflow 成功。
5. **最终确认发布成功**：轮询 GitHub Actions 直到 publish workflow 成功，并在 crates.io / npm 上确认新版本可见（版本号一致）。
   部分上传后失败时，先修复具体故障，再按 [发布恢复](docs/installation/release-recovery.md) 从同一 workflow 恢复原 tag；不要移动 tag 或用重跑代替诊断。
6. **发布 milestone 成果长文**：从当前 milestone 起，每个 milestone 收尾时，除完成发版外，还必须在本仓库 GitHub Discussions 发布一篇中文长篇成果文章，再标记阶段交付完成。不能用 Release notes、commit/issue 清单或聊天摘要代替。

```bash
# 版本号更新（允许直接在已验证的 main 操作；不要求创建 release PR）
git switch main
git pull --ff-only origin main
# 修改 Cargo.toml、package.json，随后：
cargo update --workspace
git add Cargo.toml package.json Cargo.lock
git commit -m "chore: release 0.13.8"
git push origin main

# release PR 合并后回到 main，再打 tag 并推送（不带 v 前缀；不再创建 tag 分支）
git switch main
git pull --ff-only origin main
VERIFIED_SHA="$(git rev-parse HEAD)"
gh run list --commit "$VERIFIED_SHA" --limit 100 \
  --json name,status,conclusion,headSha,url
# 人工确认每个 required workflow 的 headSha 都是 VERIFIED_SHA，且为 completed/success。
test "$(git rev-parse HEAD)" = "$VERIFIED_SHA"
git tag 0.12.28 -m "Release 0.12.28"
test "$(git rev-parse '0.12.28^{}')" = "$VERIFIED_SHA"
git push origin 0.12.28

# 创建 GitHub release（触发 publish.yaml）
gh release create 0.12.28 --title "0.12.28" --notes "..."

# 验证 publish workflow 状态（用轮询，不要用 gh run watch——它是交互式 TUI，会卡住脚本）
gh run list --limit 5

# 发布后抽样确认远端版本（示例）
cargo search calcit --limit 1
npm view @calcit/procs version
```

> ⚠️ **`gh run watch` 是交互式 pager（类似 less），在脚本或 Agent 场景下会卡住**，按 `q` 退出后续命令也不会被执行。验证时统一用 `gh pr checks <pr-number>` 和 `gh run list --limit 5` 轮询。

### Milestone 成果 Discussion

- **面向维护者理解成果**：先概括本阶段解决了什么实际问题、用户现在可以做什么，以及对 AI Agents 开发效率的具体改善；再解释关键设计取舍。围绕成果组织长文，不按提交顺序堆砌，也不为篇幅填充内容。
- **用实例展示变化**：提供代表性的改进前后代码、可执行命令、预期输出或真实项目案例。按需使用小表格或示意图帮助理解；明确 native、JS、WASM/WASI 各自实际支持与验证到的范围。
- **交代证据与边界**：链接 milestone、正式 Release、关键 issues/PR 和验证记录；说明升级步骤、兼容性变化、已知限制、延期事项及下一阶段方向。未验证的能力与未来计划不得写成已交付成果。
- **便于发现且不重复维护**：发布前检查同一 milestone 是否已有成果 Discussion，已有则更新而不重复发帖。发布后在 milestone 描述和 Release notes 中回链该文章，并向用户提供链接；正文留在 Discussions，不在仓库另存一份长期镜像。
- **受阻时如实收尾**：如果 Discussions 不可用或权限不足，保留草稿并说明待发布，不宣称成果文章已完成。未完成的 milestone 不提前发布完成总结；不自动补写所有历史 milestone，除非用户另有要求。

## 性能与资源验证

### 技术基准

- **启动耗时验证**：使用 `time ./target/release/calcit calcit/add.cirru`，与改动前同平台 release 基线比较。若数值大幅增加，需检查 `build.rs` 的序列化或 `include_bytes!` 是否失效；旧 `-1` once 参数已经移除。
- **构建体积监控**：使用 `stat -c '%s %n' target/release/calcit`（macOS 系统 `stat` 可用等价参数）记录精确字节数，并与改动前同平台 release 基线比较；当前 arm64 产物约 8 MiB，不再使用过时的 5 MiB 绝对阈值。引入新依赖前务必检查其 Transitive Dependencies，优先选择同步轻量库（如 `ureq`）。
- **IO 纯净度检测**：确保 stdout 仅保留程序逻辑输出。版本信息、预热日志、告警均应通过 `eprintln!` 输出至 stderr。验证：`./calcit -v > /dev/null` 不应有任何输出。

### 内存性能检查

- **高频分配规约**：在 Preprocessing 阶段，严禁在循环内调用 `Arc::new(CalcitTypeAnnotation::Dynamic)`。应始终 clone 单例 `crate::calcit::DYNAMIC_TYPE`。
- **验证手段**：对于大规模 Cirru 项目的预处理，可通过 `repeat 10 { time ./target/release/calcit ... }` 观察耗时抖动。若抖动剧烈，通常预示着堆内存申请频率过高或冷热数据加载策略存在问题。

### JS 代码生成可读性

- JS codegen 采用**行级缩进**（复用 `indent_block`，O(n) 单遍处理），不做 AST 级美化：函数体与嵌套语句块缩进一级，顶层函数间插入空行。改动 codegen 时保持这一低成本风格即可，不要引入完整格式化器。

## 项目结构概览

- `src/`：Rust 核心实现（`src/calcit/` 数据结构, `src/runner/` 运行时, `src/builtins/` 语法, `src/codegen/` IR/JS/WASM 输出）。
- `calcit/`：Cirru 源码与测试用例（`*.cirru`）。
- `lib/` & `js-out/`：JS 共享库与编译输出。
- `docs/` & `demos/`：开发文档与实验性示例。

### 编辑历史

`editing-history/` 是可检索的历史档案；不要为了统一格式批量改写已有记录。对当前版本已无价值的记录（琐碎改动、已删除功能或已退役行为的记录）可以删除，Git 历史保留全文；仍解释现行设计决策、兼容边界或跨模块契约的记录要保留，删除前检查并修正引用。
语义设计、复杂故障修复、跨模块契约变化在提交前新增一个以年月日时分开头的文件，记录决策依据、兼容边界和验证方式。
机械格式化、纯版本号更新、简单测试调整等日常提交不强制新增文件，由 commit 与 PR 保留过程；只补测试、修正文档或回放已有契约的 PR 不新增文件。
不能用 editing-history 代替当前 RFC、用户文档和可执行测试；历史记录中的旧方案不自动成为当前规范。

## Issue、分支与 PR

- GitHub Issues 与 milestones 记录目标、范围、依赖、优先级和验收条件；只把确实阻塞当前版本的工作放进当前 milestone，延期事项移动到后续 milestone 并说明原因。
- 开始修改前检查相关开放 Issue、PR 和目标路径，避免与进行中的工作重叠。并行任务各用独立 branch 与 worktree；不要进入、清理或重置他人的 worktree。
- 除纯版本号 release commit 外，功能、修复、重构、测试、CI 和文档改动都必须通过 PR。只 push 分支或贴 commit 链接不算完成。
- PR 应关联 Issue，并记录修改范围与验证结果。一个 Issue 修改多个仓库时，每个仓库分别创建 PR，并在主 Issue 汇总。
- 同一 Issue 下只补测试或文档的改动合并到一个 PR，不为每个边界单独开 PR；行为修复与其测试放在同一个 PR。
- Issue 进度评论保持简短：结论、相关 PR 链接、剩余事项。验证命令、CI 记录和 SHA 写在 PR 描述中，评论里不重复。
- PR 必须等待最新 head 的 bot 或用户 review 完成，处理所有有效意见并清零 review threads；required Actions 全绿且 mergeability 为 CLEAN 后才能合并。Actions 失败时查明并修复原因，不能用重跑代替处理。
- PR 合并后等待精确 main HEAD 的 required Actions 成功，再进行依赖发布或关闭发布门槛。Wiki 内容只维护在外部 Wiki，不在仓库重复保存。
- 纯版本号 release commit 可直接在已验证的 `main` 完成（0.30.1 使用上文批准的维护分支例外）；只允许版本字段及由此产生的 lockfile metadata，不得改变依赖集合或夹带源码、测试、CI、文档。必须在精确发布分支 SHA 的 required Actions 成功后才创建指向同一 SHA 的 annotated tag 与 GitHub Release。
