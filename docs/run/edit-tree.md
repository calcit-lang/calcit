---
title: "CLI Code Editing (edit & tree)"
summary: "如何使用 calcit tree show/replace/search-replace/delete/insert/wrap/rewrite 查看和修改 AST 节点"
scope: "core"
kind: "reference"
category: "run"
aliases:
  - "edit tree"
  - "edit transaction"
  - "tree cursor"
  - "search-replace"
  - "add-import"
  - "tree replace"
  - "tree rewrite"
entry_for:
  - "calcit tree search-replace"
  - "calcit edit add-import"
  - "calcit edit transaction"
  - "calcit cursor"
  - "calcit query search"
id: core/run/edit-tree
parent: core/run
related:
  - core/run/query
  - core/structural-editor
requires:
  - core/run/query
leads_to:
  - core/structural-editor
---

# CLI Code Editing (edit & tree)

Calcit provides powerful CLI tools for modifying code directly without opening a text editor. These commands are optimized for both interactive use and automated scripts/agents.

## Core Editing (calcit edit)

The `edit` command handles high-level operations on namespaces and definitions.

```bash
# Refresh snapshot formatting without semantic changes
calcit edit format
# Bump an older `deps.cirru :calcit-version` to the running CLI version and format
calcit edit format --update-calcit-version
```

`calcit edit format` 默认严格核对相邻 `deps.cirru` 中的 `:calcit-version`，版本不一致时拒绝写入。显式传入 `--update-calcit-version` 后，若 `deps.cirru` 存在且其中的 `:calcit-version` 早于当前运行的 CLI 版本，命令会原子将其升级到当前 CLI 版本（保留 `deps.cirru` 原格式与其他字段）并继续规范化 `calcit.cirru`；若 `deps.cirru` 固定了更新的版本，仍会拒绝执行以避免静默降级；若版本已一致、未声明 `:calcit-version` 或不存在 `deps.cirru`，则正常执行格式化。

This command also rewrites older namespace records into canonical shapes. Namespace keys under `:files` and definition keys under `:defs` are written as Symbols; readers continue accepting legacy String keys. A snapshot containing both forms of the same normalized identifier is rejected instead of silently overwriting one entry. A retired `compact.cirru` must first be copied or renamed to `calcit.cirru`; then `edit format` alone can migrate early direct-quote code and top-level `:configs` through an isolated one-way loader. It reports migrated node counts and rejects ambiguous legacy configs. Runtime loading and other edits remain strict. A direct-quote `defmacro` is the narrow exception to ordinary Dynamic initialization: its parameter markers become conservative `Syntax` required/optional/rest slots, its expansion is `Expr<Dynamic>`, and its capability set is empty, so the canonical result is immediately readable without granting effects. Existing structured Dynamic macro schemas remain rejected. For accepted snapshots, stderr identifies `W_DYNAMIC_TYPE_DEBT` when follow-up work is recommended. It does not invent concrete semantic types; follow dynamic or unbound-slot warnings with `calcit analyze weak-types --only schema-dynamic,unresolved-type-slot,code-dynamic --intent unresolved`.

### 定义写入的形状检查

`edit def` 在写盘前检查定义形状。`defn`、`defmacro`、`def`、名义类型、trait 和 WASM 定义等具名形式，其第二个元素必须与目标 definition 名一致。项目或依赖中的定义宏（例如 `defcomp`、`defstyle`）通过源码和 import 解析识别，不按名字前缀猜测。顶层 `fn` 由 Snapshot 的 definition key 命名，必须提供参数列表和函数体。

```bash
calcit edit def app.util/double --input-format cirru --code 'quote $ defn double (x) (* x 2)'
```

`edit def` 按完整目标名新增定义，允许 `example` 与 `example!`、`ready` 与 `ready?` 同时存在。名称包含 shell 特殊字符时仍应给参数加引号。`--overwrite` 只允许替换目标名完全一致的定义，不会把写入重定向到相近名字；没有该选项时，已有定义保持不变。查询和只修改已有定义的命令仍保留缺失名称的拼写提示。

新增或改写表达式时，名称不一致、单独的 leaf 或无法识别的头部会非零退出，不修改 Snapshot；已有 AST 完全不变的原样覆盖可保留历史的 key/name 差异。事务中的任一非法定义使整个事务不写入。确需使用尚不能识别的自定义具名形式时，可显式加 `--allow-unknown-head`，但仍须满足 list 根节点及名称一致性检查。

`edit def` 和 `tree` 写回都拒绝把具名声明放进根节点的操作符 List，例如 `[["defn","increment",["n"],...]]`。这里多的一层 List 会在初始化时调用刚定义的函数，而不是保存函数本身；普通检查、strict workflow 和代码生成会在执行前报告定义位置。旧文件仍可查询并通过带 revision 守卫的编辑规范根节点；未编辑的其他旧定义不妨碍修复。匿名 `fn`、引用数据和合法函数体内的调用不受此根节点检查影响。

`deftype-slot` 独立声明一个 tag/string slot 名，不把 slot 名当作 definition key。

核心 `defimpl Type Trait` 的第二个元素是接收者类型。编辑时用目标路径指定实现的 definition key，源码中继续写接收者和 trait，例如 `calcit edit def app.model/PointLabelImpl --overwrite --code 'quote $ defimpl Point Label (.label (fn (self) |point))'`。 `edit rename`、`edit mv-def` 和语义重命名同样只处理实现的定义键，保留接收者和 trait。跨命名空间移动时，目标必须是接收者或 trait 的声明命名空间，且源码引用在目标中仍须指向原定义。

此检查不展开宏，也不替代类型检查；宏返回的表达式仍需后续检查验证。需要写盘前单步内存类型预检时，可显式加上 `--verify`（默认关闭，不产生额外常态开销；失败时拒绝落盘并返回诊断）。编辑后运行 `calcit --check-only` 与项目测试。不要把带标题或围栏的 Markdown 查询输出直接交给 `edit def`。

### Schema 缺省与显式 Dynamic

未声明 `:schema` 和显式 `Dynamic` 不是同一意图：前者表示缺少声明，后者表示用户选择开放类型边界。`edit def` 创建未标注定义，以及后续结构化编辑、`edit format`，均保留缺省状态，不自动写入 `Dynamic`。

`calcit edit schema app.main/helper --clear` 删除已有 schema 字段，而不是声明 `Dynamic`。如需显式开放声明，使用 `calcit edit schema app.main/helper --input-format cirru --code "quote Dynamic"`。两种状态拥有不同的 definition revision，不能混用旧的编辑前置条件或分析证据。

`query def`、`query schema` 和 `query context` 也区分两者：显式声明显示为 `Dynamic`（JSON 中为 `"Dynamic"`），缺省时显示 `_No explicit schema._`（JSON 中为 `null`）。`query defs` 用 `[schema]` 标记显式声明；加 `--signatures` 时显式声明显示为 `Dynamic`，缺省时显示 `(untyped)` 加定义头。

清除声明不等于通过类型检查，也不启用新的推断能力；当前严格模式仍要求无法证明的函数边界提供结构化 `Fn` 契约。编辑后继续运行 `calcit --check-only`。函数体推断由 [#1307](https://github.com/calcit-lang/calcit/issues/1307) 跟进，不应通过自动补写 `Dynamic` 绕过。

### Persistent Tree Cursor

#### 常用循环

最常用的 cursor 循环只有四步：搜索选中、展示、修改、再展示。

```bash
calcit query search render-item --filter 'app.main/render!' --exact
calcit query search render-item --filter 'app.main/render!' --exact --set-cursor 0
calcit cursor show
calcit cursor apply wrap --input-format cirru --code 'quote $ when visible? self'
calcit cursor show
```

常用补充：

- `cursor move parent`、`cursor move child [index]` / `move child --last`：进入父子层级。
- `cursor move next|prev --count N`：跨多个 sibling；跨 list 边界使用 `move forward|backward --count N`。
- `cursor apply duplicate --at before|after`：复制选中表达式并选中新副本。
- `query search ... --source project --start-path @cursor --set-cursor N`：只在当前 subtree 中继续搜索。
- `query context @cursor`、`tree show @cursor --path @cursor`：后续命令不再重复 target/path。
- `cursor move back` 只回退 cursor 位置，**不会撤销源码修改**。

cursor 密集操作可把顶层选项写在命令前，如 `calcit --cursor-after focus cursor move forward --count 4`，让每次移动立即展示上下文。需要机器确认真实选中节点时，使用 `calcit cursor show --format json --view node`。

`.calcit/` 是项目本地状态目录，应整体加入 `.gitignore`。其中 `cursor.cirru` 保存 active cursor、last query 与有限 history，硬上限 64 KiB；`error.cirru` 保存最近一次持久化 runtime/watcher stack，多行输入临时片段可放 `snippets/`。进入复制项目或已有 worktree 时先 `cursor show`；若选择与当前任务无关，执行 `cursor clear`。目前只有一个 active cursor，不负责多个进程的并发写入；并行 Agent 使用独立 worktree/Snapshot。

非法 cursor navigation 会保持 Snapshot 和 cursor 不变，失败后用 `cursor show` 确认。`unwrap` 会把所选 list 的所有 children splice 到 parent；对含额外语法的 wrapper，它不是 `wrap` 的撤销操作。

#### 命令参考

For a sequence of edits in one complex expression, `calcit cursor` stores the active tree selection in `.calcit/cursor.cirru` next to the snapshot. `.calcit/` is the shared project-local state directory for the cursor, recent error stack, snippets, and other bounded local artifacts; it does not become part of the source snapshot:

```bash
calcit calcit.cirru cursor set app.main/render! --path @3.2.1
calcit calcit.cirru cursor set app.main/render! --test smoke --path @1.0
calcit calcit.cirru cursor set app.main/render! --path 'test:smoke@1.0'
calcit calcit.cirru cursor show
calcit calcit.cirru cursor move parent
calcit calcit.cirru cursor move child             # first child
calcit calcit.cirru cursor move child 2
calcit calcit.cirru cursor move child --last      # last child
calcit calcit.cirru cursor move next --count 3
calcit calcit.cirru cursor move prev --count 2
calcit calcit.cirru cursor move forward --count 8
calcit calcit.cirru cursor move backward --count 5
calcit calcit.cirru cursor move back --count 4
calcit calcit.cirru cursor clear
```

Definition-oriented `query`, `tree`, and `edit` commands accept `@cursor` as their target. Path-based commands also accept it as the path, so the current definition and selection do not need to be repeated:

```bash
calcit calcit.cirru query context @cursor --format edn
calcit calcit.cirru query type-at @cursor --path @cursor --format edn
calcit calcit.cirru tree show @cursor --path @cursor
calcit calcit.cirru tree replace @cursor --path @cursor \
  --input-format cirru --code 'quote $ render-list items'
calcit calcit.cirru edit split-def @cursor --path @cursor --name render-items
```

For commands with two definition targets, `@cursor` denotes the source (`edit mv-def @cursor app.ui/render-items`). An explicit target/path that disagrees with the active cursor is rejected. Transaction operation files remain self-contained and should use concrete targets and paths rather than depending on mutable cursor state.

For the most common mutations, `cursor apply` infers both the definition target and path from the active selection. The operation is still delegated to the existing `tree` implementation, so validation, cursor migration, and result previews stay identical:

```bash
calcit calcit.cirru cursor apply swap-next
calcit calcit.cirru cursor apply replace --input-format cirru --code 'quote $ render-list items'
calcit calcit.cirru cursor apply wrap --input-format cirru --code 'quote $ when visible? self'
calcit calcit.cirru cursor apply insert-after --input-format cirru --file .calcit/snippets/branch.cirru
```

`cursor apply unwrap` splices every child of the selected list into its parent. It is not necessarily the inverse of a wrapper template containing extra syntax such as `quote $ do self`; use `raise` when the intent is to replace a parent with one selected child.

`edit split-def` also accepts `@cursor` in its target/path options. Definition overwrite, rename, move, split, and delete operations update the cursor target/path when the result is provable; ambiguous external or move changes still require a unique fingerprint match.

Once a cursor is set, successful tree mutations in that definition maintain it even when the command uses a concrete path. Inserting or deleting a sibling before the selected subtree shifts the saved coordinate; swaps follow the selected subtree; deleting the selected subtree moves the cursor to its parent. Cursor feedback is written to stderr and controlled by the top-level `--cursor-after none|summary|focus` option (`summary` is the default):

```text
[Cursor] app.main/render! @3.5 — @3.4 → @3.5 (node inserted before cursor)
```

```bash
calcit --cursor-after focus calcit.cirru tree replace app.main/render! \
  --path @cursor --input-format cirru --code 'quote $ render-list next-items'
```

`cursor show` reparses the snapshot and verifies the saved subtree fingerprint. If an external change invalidated the numeric path, a unique fingerprint match may relocate it; zero or multiple matches are rejected rather than guessed. The default `--view focus` uses Cirru's structural focus formatter on the surrounding definition and preserves its signature; `--view node` shows only the selection, while `--view full` shows the whole definition. Human display wraps only the presentation copy in `CURSOR`; `cursor show --format json` returns the real subtree as `tree` and the presentation tree as `preview_tree`, so the wrapper never changes source paths.

The cursor state keeps bounded navigation history:

```bash
calcit calcit.cirru cursor move back  # restore the previous cursor location; source is unchanged
```

`cursor move child` defaults to child 0, while `cursor move child --last` resolves the final child from the current tree. `move next` and `move prev` move only among siblings. `move forward` and `move backward` walk the whole definition in depth-first structural order, entering and leaving nested lists without requiring a separate `parent` or `child` move. All four accept `--count N`; `move back` accepts the same option for history. A multi-step move is recorded as one history transition. Invalid zero counts and out-of-range moves leave the cursor unchanged. With top-level `--cursor-after focus`, selection and navigation commands immediately print the focused structural context.

`cursor move back` rewinds only navigation state; it is not source undo. Parallel agents should use separate worktrees or Snapshots because the sidecar has one active cursor and does not coordinate concurrent source writes.

The first Paredit-style moves are `cursor apply` operations that act directly on the active selection:

```bash
calcit calcit.cirru cursor apply slurp-next  # selected list absorbs its next sibling
calcit calcit.cirru cursor apply slurp-prev  # selected list absorbs its previous sibling
calcit calcit.cirru cursor apply barf-last   # selected list ejects its last child
calcit calcit.cirru cursor apply barf-first  # selected list ejects its first child
calcit calcit.cirru cursor apply duplicate --at after
```

The four slurp/barf operations keep the cursor attached to the selected list and cover both structural directions. `duplicate` selects the new copy. Composite changes stage the Snapshot and cursor sidecar before committing, and reject roots, leaves, empty lists, missing siblings, and unsupported positions before changing the Snapshot.

Search results expose a zero-based global cursor index as `[#N]` in human output and `cursor_index` in JSON. Use `--set-cursor N` to select a result in the same invocation:

```bash
calcit calcit.cirru query search render-item \
  --filter app.main/render! --exact --set-cursor 0
calcit calcit.cirru query search-expr 'map items' \
  --filter app.main/render! --set-cursor 1 --format json
calcit calcit.cirru query search state --start-path @cursor --set-cursor 0
calcit calcit.cirru query search-expr 'div $ {}' --start-path @cursor
```

`--filter @cursor` searches the active definition. `--start-path @cursor` further restricts either leaf or expression search to the selected subtree and automatically infers the definition filter; a conflicting explicit filter is rejected. For editable searches, add `--source project`; the backward-compatible default is `all`. The cursor confirmation is written to stderr, so JSON stdout remains one parseable object. Search results from configured dependencies remain readable, but cannot become the editable project cursor unless that definition also belongs to the current snapshot. A successful `--set-cursor` saves the source scope with the other query arguments, selected index, and snapshot revision.

Use `calcit calcit.cirru cursor clear` to remove the local selection. Transaction child operations deliberately do not mutate the real cursor file; after a committed transaction, the parent command revalidates or uniquely relocates the cursor against the final snapshot and warns if manual recovery is required.

### Architecture Scaffold

`calcit edit scaffold` turns one feature-level architecture plan into a validated
set of definition work items. The recommended source is Cirru EDN under
`docs/architectures/`; the canonical graph uses Symbol FQNs in `:definitions`
and homogeneous typed anonymous-enum edges such as
`:: :call 'app.order/validate 'app.order/order-total`.

Preview first:

```bash
calcit calcit.cirru edit scaffold \
  --file docs/architectures/order-submission.cirru \
  --dry-run --format edn
```

Apply with a revision precondition:

```bash
calcit calcit.cirru edit scaffold \
  --file docs/architectures/order-submission.cirru \
  --expect-revision md5:... --format edn
```

Scaffold reconciliation keeps existing definitions in the result. Compatible
definitions become `reuse-complete` or `reuse-pending`; documentation and
Dynamic-schema differences are warnings; concrete kind/schema conflicts reject
the whole apply. Only missing `:ensure` definitions are created. Function stubs
contain `todo!` and are marked `:scaffold`; data definitions must provide an
explicit quoted `:code`.

The apply stages the complete Snapshot, rechecks its revision, and commits with
one atomic rename. A successful apply then revalidates the current cursor. The
work item is the unit assigned to an Agent; the first workflow keeps Snapshot
writes serial at the parent/coordinator even when implementation work is
parallel.

### Snapshot 写入保护

`edit`、`tree`、`config`、cursor mutation 和 `fix --apply` 在读取与修改 Snapshot 期间持有排他锁，同一文件的写命令最多等待 5 秒。超时会非零退出并提示重新读取后重试，不自动重试修改或合并结果。所有 Snapshot 保存使用临时文件加原子替换，提交前再次核对读取时的 revision。

锁保存在 Snapshot 所在目录的 `.calcit/<文件名>.lock`，原子保存的内部锁位于 `.calcit/atomic/`。锁文件保留稳定 inode，正常结束后清空持有者记录；进程中断后内核释放锁，下次写入会在 stderr 提示恢复。不要因文件超过 60 秒或仍存在就删除它，活跃事务可能持续更久。

Agent 仍应串行写入，使用独立 worktree/Snapshot 做并行开发，使用 transaction 与 `--expect-revision` 保护跨命令计划。锁保证使用当前协议的写命令互相协调；外部编辑器或旧版 CLI 不遵守该锁，revision 核对只能检测提交前已发生的内容变化，不是任意外部写入的文件系统 CAS。符号链接 Snapshot 与不支持文件锁的文件系统会明确拒绝写入。

### 内存原子批量编辑（`calcit edit apply`）

需要在一次进程调用中跨多个定义或 AST 节点执行结构化编辑时，使用 `calcit edit apply`。与逐条派生子进程的 `edit transaction` 不同，`edit apply` 只读取一次 Snapshot、在内存中原子执行全部操作，并仅在整批成功且非 `--dry-run` 时原子写回 `calcit.cirru`；任一操作失败或 revision 不匹配时整批回滚，不修改磁盘文件，并报告失败的 0-based `index` 与原因。

支持通过 `--file <path>`、`--ops <string>`（或 `--code <string>`）或 stdin 传入操作列表，默认自动识别 Cirru EDN（推荐）与 JSON（兼容），也可用 `--input-format edn|json|auto` 显式指定：

- 定义与元数据操作：`set-def`、`add-def`、`rm-def`、`mv-def`、`set-doc`、`set-schema`、`set-examples`
- AST 树操作：`tree-replace`、`tree-search-replace`、`tree-insert-before`、`tree-insert-after`、`tree-delete`、`tree-append`

Cirru EDN 示例（代码节点直接写 `quote ...`，无需二次转义）：

```cirru.no-check
[]
  {}
    :op :set-def
    :target |app.main/helper
    :code $ quote $ defn helper (x) (+ x 1)
  {}
    :op :tree-search-replace
    :target |app.main/helper
    :pattern |1
    :code $ quote 42
  {}
    :op :set-doc
    :target |app.main/helper
    :doc "|Adds 42 to x"
```

```bash
# 预检并读取 :previous-revision、预期 :new-revision 与 :scoped-revision（不写盘）。
calcit edit apply --file batch.cirru --dry-run --format edn

# 预检并在内存中运行类型/预处理检查（不写盘）。
calcit edit apply --file batch.cirru --dry-run --verify --format edn

# 携带乐观锁守卫正式提交，并在写盘前运行内存类型检查（失败自动回滚不改盘）。
calcit edit apply --file batch.cirru --expected-revision 'md5:...' --verify --format edn

# 同时对受影响定义运行附带的 :tests（隐含 --verify，任一失败均自动回滚）。
calcit edit apply --file batch.cirru --verify-tests --format edn
```

`--format edn`（推荐）与 `--format json`（兼容）输出语义等价的结构化结果，包含 `command`（`edit.apply`）、`dry-run`、`changed`、`previous-revision`、`new-revision`、`scoped-revision`、`applied-count` 与每条操作的摘要；启用 `--verify` / `--verify-tests` 时还会附带 `verification`（含 `status`、`mode`、`checked-targets`、`error-count`、`warning-count`、`tests`、`diagnostics`）。校验或操作失败时以非零状态退出、不修改磁盘文件，并在同一结构化输出中附带 `code`（如 `E_APPLY_VERIFY_FAILED`）、`rolled-back`（`true`）与 `diagnostics` / `verification` 字段。

### Atomic Transactions

`calcit edit transaction` applies existing `edit`, `tree`, and `config` mutations to a staged snapshot. The original snapshot is replaced only after every operation succeeds and the staged result can be loaded and serialized again. A failed operation, stale revision, or `--dry-run` leaves the original file unchanged.

仅修改 Snapshot 的 `edit ffi` 元数据可与 `edit schema` 和 tree 修改一起进入事务。这不会将外部 JavaScript 文件纳入事务或写入文件；`edit ffi --file` 只读取输入，然后更新 Snapshot。

`edit ns` 也可以与其他 Snapshot 修改放在同一事务中。多个 namespace 视图会一起校验和提交；后续视图无效或 revision 冲突时，前面的修改也不会写回原文件。`--file` 只读取视图输入。

The primary input format is a Cirru EDN list of CLI argument lists. Each inner list is exactly the argument sequence that would follow the snapshot path in an ordinary command. A `quote` value can be embedded directly after `--code`, so multiline Calcit code remains structured rather than escaped inside a string:

```cirru.no-check
[]
  [] |edit |doc |app.main/main! "|Updated by transaction"
  []
    , |tree
    , |replace
    , |app.main/main!
    , |--path
    , |@3.2
    , |--input-format
    , |cirru
    , |--code
    quote $ println |done
```

```bash
# 预览并读取当前 Snapshot revision。
calcit calcit.cirru edit transaction --file changes.cirru --dry-run --format edn

# 仅在 Snapshot 仍是该 revision 时提交。
calcit calcit.cirru edit transaction --file changes.cirru \
  --expect-revision md5:... --format edn
```

#### 定义粒度的 revision

dry-run 报告除整个 Snapshot 的 `original_revision` 外，还返回 `scoped_revision`，只记录本事务改动到的单元在修改前的
fingerprint，形如 `scope:def:app.main/f@md5:...`。单元是每个定义、每个命名空间声明（imports）、每个 entry 和项目字段；
新建的单元记为 `@absent`。把 `scoped_revision` 传给 `--expect-revision` 时，只要这些单元未变就可以提交，其他定义在此期间
被修改不会让它失效；这些单元有任何变化，或重新执行后的事务还会改到范围外的单元，命令以 `Definition conflict` 报错并列出
单元名，Snapshot 不变。传入整个 Snapshot 的 `md5:` revision 时行为与以前相同。

```bash
calcit calcit.cirru edit transaction --file a.cirru --dry-run --format edn   # 读取 :scoped-revision
calcit calcit.cirru edit transaction --file a.cirru --expect-revision 'scope:def:app.main/f@md5:...'
```

同一 Snapshot 的写入仍由写锁串行执行；scoped revision 让多个 Agent 修改不同定义时依次提交而不必重新预览。

#### 结构化三路合并与 Git 合并驱动

`calcit edit merge <base> <ours> <theirs> [--output <path>] [--format human|edn|json]` 按语义 AST 粒度（`namespace/def`、`ns :require`、`entry.field` 与顶层元数据）做三路合并：

- 未传 `--output` 时，在无冲突情况下以规范格式原子覆盖 `<ours>` 并以 `0` 退出（直接兼容 Git custom merge driver 的 `%O %A %B` 约定）；
- 仅一侧新增、修改或删除的单元直接采纳，两侧做出语义等价修改（`definition_revision` 相同）的单元自动收敛；
- 两侧对同一命名空间新增不冲突的 `ns :require` 规则或同一 `:refer` 规则的符号列表会自动合并去重，若同一 alias 或 refer 符号指向不同目标则报冲突；
- `:entries` 按 `(entry, field)` 粒度合并，`:modules` 等列表支持确定性并集去重；
- 存在真实语义冲突时采用 Fail-Closed 策略：绝不写入文本 `<<<<<<<` 标记或部分覆盖目标文件，保留 `<ours>` 原状，输出冲突列表（支持 `--format edn` / `--format json`）并以非零状态退出。

在本地仓库一键启用 Git merge driver（仅写仓库本地 `.git/config` 与 `.gitattributes`，不修改全局 Git 配置）：

```bash
calcit edit merge --setup-git
```

等价手动配置：

```bash
echo 'calcit.cirru merge=calcit-snapshot' >> .gitattributes
git config --local merge.calcit-snapshot.driver 'calcit edit merge %O %A %B'
```

旧写法 `calcit <ours> edit merge --base <base> --theirs <theirs>` 仍保持兼容。对方删除命名空间、我方新增或修改其中定义时，会保留我方文件并报告 `ns:<namespace>` 与对应 `def:<namespace>/<def>` 冲突；命名空间未被我方修改时可以正常删除。

合并完成后运行 `calcit --check-only` 与项目测试，再提交合并结果。

JSON argument lists remain accepted as a compatibility format for callers that already construct JSON, but JSON is not the recommended authoring format when operations contain Calcit code:

```json
[
  ["edit", "doc", "app.main/main!", "Updated by transaction"],
  ["tree", "replace", "app.main/main!", "--path", "@3.2", "--input-format", "cirru", "--code", "quote $ println |done"]
]
```

嵌套 transaction 与非 mutation 命令组会被拒绝。默认 human 输出使用 Markdown heading、metadata list 与 fenced operation output；`--format edn` 返回相同语义的稳定 Cirru EDN envelope，包含新旧 Snapshot revision，并分别捕获每条子命令的 stdout/stderr。只有对接 JSON-only consumer 时才使用 `--format json`。

### Agent 的 read → preview → apply → verify 流程

以下流程把源码边界与控制信息分开，也避免 Agent 在两次读取之间覆盖并发修改：

```bash
# read：先以 Markdown 查看目标代码，代码只出现在 fenced Cirru block 中。
calcit calcit.cirru tree show app.main/main! --path @3

# preview：dry-run 不写文件，从 EDN envelope 读取 :original-revision、:changed 与 :operations。
calcit calcit.cirru edit transaction --file changes.cirru --dry-run --format edn

# apply：原样使用 preview 的 operation 文件，并绑定返回的 revision。
calcit calcit.cirru edit transaction --file changes.cirru \
  --expect-revision 'md5:<original-revision>' --format edn

# verify：重新读取目标，再运行项目的严格检查与相关测试。
calcit calcit.cirru tree show app.main/main! --path @3
calcit calcit.cirru --check-only
calcit calcit.cirru test app.main/main! --require-match
```

`tree`、`cursor apply` 与 `fix` 的 human preview 都使用同一组 Markdown 边界：operation、path、revision、changed 等控制信息位于 fence 外，Before/After 源码位于 `cirru` fence 内。guard 失败也以 Expected/Actual 两个 fence 输出到 stderr。不要把 heading、列表项或截断提示复制回 Snapshot。

### 定点宏展开探测（`tree show --expanded`）

当诊断指向宏展开内部（例如 `cond`、`->`、`defstruct` 或项目自定义 `defmacro`）时，可以直接用 `tree show --expanded` 查看指定节点展开前后的 Cirru 树，无需手写 `calcit eval '(macroexpand ...)'`：

```bash
# 展开定义中指定路径的宏节点
calcit tree show app.main/classify --path @3 --expanded
# 输出结构化 Cirru EDN（或 --format json）
calcit tree show app.main/classify --path @3 --expanded --format edn
```

结构化输出包含展开前节点 `source`（与 `tree` 保持兼容）、展开后节点 `expanded`、`expanded_type`、`changed`、`expansion_steps` 与 `macros_applied`（EDN 为对应 kebab-case 键）。对不含宏的普通表达式或叶子节点，`changed` 为 `false` 且 `expanded` 与原节点一致。

### 命名空间数据写回（`edit ns`）

`calcit edit ns <ns> --file <data>` 接收 `query ns <ns> --format cirru` 输出的 `%{} 'FileEntry` 数据（也可用 `--code` 或
stdin）。数据先替换 Snapshot 中该命名空间的 `:files` 条目，再由读取 Snapshot 文件的同一个 loader 校验，然后按定义名比较：

- 数据中的每个字段都生效：`:code`、`:doc`、`:schema`、`:examples`、`:tests`、`:tags` 与 `:ffi` 写成什么就保存什么，`:ns` 条目变化时更新 imports 与命名空间 doc。
- 只有内容变化的定义被覆盖，新定义被添加；结果按定义报告 `added` / `changed` / `unchanged` / `removed`，`changed` 同时列出变化的字段。
- 数据中缺少的定义只有传 `--allow-remove` 才会删除；否则命令列出这些定义并失败，Snapshot 不变。
- 重命名定义用 `edit rename`。在数据里改 key 等于删除旧定义再添加新定义。
- 改动或新增的 `:code` 与 `edit def` 一样经过定义形状检查；同一份数据中新增的宏可以作为其他定义的定义头。需要自定义定义头时传 `--allow-unknown-head`。`defmacro` 需要在数据中写出 `Macro` schema，loader 不接受缺少 schema 的宏。
- FileEntry、NsEntry 与 CodeEntry 中的未知键（例如把 `:tests` 误写成 `:test`）、重复键，以及 `:defs` 中重复的定义名都会被拒绝，错误信息给出键名和定义。
- 数据无法解析、不符合 loader 规则或未通过形状检查时，命令在写入前失败，Snapshot 不变。
- `--dry-run` 只比较和校验，不写文件；dry-run 返回的 `scoped_revision` 只覆盖本次改动的定义，传给 `--expect-revision` 后提交。revision 不匹配时拒绝写入。
- 未修改的数据写回后 Snapshot 字节不变；只改一个定义的 `:code` 时，结果与对该定义执行 `edit def --overwrite` 相同。

```bash
calcit query ns app.main --format cirru > .calcit/snippets/app.main.cirru
# 修改 .calcit/snippets/app.main.cirru 中的若干 CodeEntry
calcit edit ns app.main --file .calcit/snippets/app.main.cirru --dry-run --format edn   # 读取 :scoped-revision
calcit edit ns app.main --file .calcit/snippets/app.main.cirru --expect-revision 'scope:def:app.main/f@md5:...'
calcit --check-only
```

保存多个命名空间时，把各条 `edit ns` 放入同一个 operation 文件，再统一 dry-run 和提交：

```cirru.no-check
[]
  [] |edit |ns |app.main |--file |.calcit/snippets/app.main.cirru
  [] |edit |ns |app.util |--file |.calcit/snippets/app.util.cirru
```

```bash
calcit edit transaction --file .calcit/snippets/save-namespaces.cirru --dry-run --format edn
calcit edit transaction --file .calcit/snippets/save-namespaces.cirru --expect-revision '<scoped-revision>'
```

### 语义安全重命名（`edit rename`）

`calcit edit rename <target> --to <new-name>` 复用 `query refs` 的语义引用解析与 `edit apply` 的内存事务、revision 守卫与失败回滚机制，可在单个原子命令内跨命名空间重命名：

- **顶层定义与名义类型**（`ns/def` 或项目内唯一裸名）：同步更新 Snapshot 中的定义键与声明头、各命名空间的 `:require :refer` 导入规则、所有跨命名空间的限定/非限定调用、类型引用、`:schema`、`:examples`、`:tests` 及匹配的 entry point，且绝不误改被局部绑定遮蔽的同名变量或其他命名空间的同名定义。
- **`defstruct` 字段**（`ns/Struct:field` 或 `--field <name>`）：同步更新 `defstruct` 字段声明（含字段默认值）、直接/旧式构造参数、字段读取（`:field` / `:-field` / `.:field` / `get` / `&struct:get`）与更新（`assoc` / `with` / `update` 及对应方法形式），基于静态类型推导绝不误改无关同名 `:tag` 或其他结构体字段。
- **`defenum` 变体**（`ns/Enum:variant` 或 `--variant <name>`）：同步更新 `defenum` 变体声明、变体构造（`Enum :variant ...`）以及对应枚举上的 `match` 分支模式，绝不误改无关同名 `:tag` 或其他枚举变体。

写入前会执行冲突前置校验：若目标命名空间、结构体或枚举内已存在同名符号/字段/变体，命令直接拒绝并返回 `E_RENAME_COLLISION`，不写盘。支持以下选项：

- `--dry-run`：仅在内存中预览所有改写位置与投影后的 `new_revision` / `scoped_revision`，不写盘。
- `--expected-revision <rev>`（别名 `--expect-revision`）：要求当前 Snapshot revision 或 scoped revision 匹配才允许提交，不匹配时返回 `E_REVISION_MISMATCH` / `E_SCOPED_REVISION_CONFLICT`。
- `--verify` / `--verify-tests`：写盘前在内存中对改动后的 Snapshot 执行预处理与类型检查（`--verify-tests` 额外运行受影响的 `:tests`），失败时返回 `E_RENAME_VERIFY_FAILED` 并自动回滚不写盘。
- `--format human|edn|json`：默认 `human`，推荐使用 `--format edn` 获取单文档 Cirru EDN 结构化报告，`--format json` 保持字段语义等价。

```bash
# 预览跨命名空间重命名顶层定义或名义类型（兼容旧位置参数写法 edit rename ns/old new）
calcit edit rename app.math/compute --to calculate --dry-run --format edn
calcit edit rename app.math/compute --to calculate --expected-revision 'md5:...' --verify-tests --format edn

# 重命名 defstruct 字段（不误改其他结构体或 map 中的同名 :tag）
calcit edit rename app.model/User:email --to contact-email --verify --format edn
calcit edit rename app.model/User --field email --to contact-email --verify

# 重命名 defenum 变体（同步更新构造与 match 分支）
calcit edit rename app.model/Action:submit --to dispatch --verify --format edn
calcit edit rename app.model/Action --variant submit --to dispatch --verify
```

### Managing Namespaces

```bash
# Move a definition to another namespace
calcit edit mv-def app.main/old-name app.util/old-name

# Semantically rename a definition across namespaces
calcit edit rename app.main/old-name --to new-name --verify

# Add a new namespace
calcit edit add-ns app.util

# Remove a namespace
calcit edit rm-ns app.util
```

### Managing Imports

import rule 的前导 `[]` 和 `:refer` 名称列表里的 `[]` 均已退役（自 0.58.0 起报 `E_LEGACY_SYNTAX`）。
新规则直接写 `respo.core :refer $ div span`；不要把导入规则当成运行时 List 构造。
已有 Snapshot 中的遗留 `[]` 可通过 `calcit <snapshot> edit format` 统一移除。

```bash
# Add an import to a namespace
calcit edit add-import app.main --input-format cirru --code 'quote (respo.core :refer $ deftime)'

# Bulk reset all imports for a namespace
calcit edit imports app.main --input-format cirru --file imports.cirru
```

`imports.cirru` quotes one Cirru imports vector node. The command removes the outer `quote`, checks the `[]` marker, and uses each child expression as one import rule:

```cirru
quote $ []
  respo.core :refer $ div span
  respo-ui.core :as ui
```

新调用应显式传 `--input-format cirru`。需要 JSON 时，`--input-format json-ast` 接收同一个完整节点，例如
`["[]",["respo.core",":refer",["div","span"]]]`；JSON 只用于必须对接 JSON 的 consumer。
默认的 `auto` 继续接受旧的规则数组 `[["respo.core",...]]`，但仅作为兼容读取。不要包含外层
`:require`；命令会自行重建。

这里用于批量传输多条规则的最外层 `quote $ []` 是命令输入容器，不是 namespace
里面的 import rule，因此不属于上述 warning；同样不要删掉程序中真正构造 List 的 `[]`。

### Managing Schemas and Examples

```bash
# Schema accepts exactly one quoted Cirru type node.
calcit edit schema 'app.main/*enabled?' --input-format cirru --code "quote $ :: 'Ref 'Bool"

# A defstruct/defenum value schema names its type like code does: `Store` when it
# is defined in this namespace or brought in with `:refer`, `schema/Store` via an
# `:as` alias, or the fully qualified `app.schema/Store`.
calcit edit schema app.schema/store --input-format cirru --code "quote Store"

# Each top-level quote becomes one example; leaves remain representable.
calcit edit meta app.main/add --examples << 'END'
quote $ add 1 2
quote $ add 3 4
quote |literal
END

# Execute only the examples attached to one definition.
calcit analyze check-examples --ns app.main --def add
```

## Fine-grained AST Operations (calcit tree)

The `tree` command allows precise manipulation of nodes within a definition's S-expression tree.

### Viewing the Tree

```bash
# View the AST of a definition with indices
calcit tree show app.main/main!
```

### Target-based Replacement

`search-replace` is the safest way to modify a specific node by its content:

```bash
# Replace numeric leaf '1' with '10' inside the definition
calcit tree search-replace app.main/main! --pattern '1' --input-format cirru --code 'quote 10'
```

### Path-based Operations

You can use numeric paths to locate deep nodes:

```bash
# Replace the node at path @1.2.0 (also accepts diagnostic/query `code@1.2.0` directly)
calcit tree replace app.main/main! --path '@1.2.0' \
  --expect 'quote old-value' --input-format cirru --code 'quote $ + 1 2'

# Inspect or mutate a named definition-attached `:tests` entry symmetrically
calcit tree show app.main/main! --test smoke --path '@1.0'
calcit tree replace app.main/main! --path 'test:smoke@1.0' \
  --input-format cirru --code 'quote $ assert= 2 (+ 1 1)' --verify

# Insert before a node (--at before|after|prepend-child|append-child)
calcit tree insert app.main/main! --at before --path '@1.0' \
  --expect 'quote (render-page)' --input-format cirru --code 'quote (println |started)'

# Swap a node with its next sibling (--with next|prev)
calcit tree swap app.main/main! --with next --path '@1.0'

# Delete a node
calcit tree delete app.main/main! --path '@1.0' --expect 'quote (render-page)'
```

`--path` 同时支持 `@1.2.0`、`1.2.0`、`root`，以及编译器诊断和 `query` 直接输出的 `code@1.2.0` / `code` 与挂载测试路径 `test:<name>@1.2.0`（等价于 `--test <name> --path '@1.2.0'`）；当同时传入 `--test` 与 `test:<name>@...` 且名称冲突时命令会明确报错拒绝。所有 `tree` 修改子命令均提供默认关闭的 `--verify` 开关，开启后在写盘前对内存中的暂存 Snapshot 执行预处理与类型检查，检查失败时保留原文件不变。

`tree insert --at prepend-child|append-child` treat the path as the parent list. The earlier leaves `tree insert-before`, `insert-after`, `insert-child`, `append-child`, `swap-next` and `swap-prev` were removed in 0.31.0; calling one fails with a message that names the `tree insert --at` / `tree swap --with` form. See [升级手册](upgrade.md).

`--expect` is optional, but recommended whenever a numeric path is copied from
an earlier query. The mutation is rejected before writing if the node (or insert
anchor) no longer has the expected shape. This catches both stale indices and a
path copied from an adjacent sibling. Use quoted Cirru or a JSON AST, following
the same input rules as `--code`.

### Moving Subtrees (`cursor apply`)

For structural moves within a definition, use `calcit cursor apply` (`slurp-next`, `slurp-prev`, `barf-last`, `barf-first`, `duplicate`) or `calcit tree` (`replace`, `insert`, `delete`, `swap`). (`calcit edit cp` and `calcit edit mv` were removed in 0.53.0.)

## 输入格式

新增自动化必须显式指定 syntax-node 的传输格式；这只是现有 mutation 命令的共同选项，不是新的工具入口：

- `--input-format cirru`：`--code`、`--file` 或 stdin 中必须提供带 `quote` 的 Cirru EDN。
- `--input-format json-ast`：JSON 字符串表示 leaf，JSON 数组表示 list。
- `--input-format auto`：兼容旧脚本的默认值，会按内容识别 JSON 数组或 quoted Cirru；新调用不要依赖它。

```bash
# symbol leaf
calcit tree replace app.main/main! --path @2 \
  --input-format cirru --code 'quote leaf'

# expression
calcit tree replace app.main/main! --path @2 \
  --input-format json-ast --code '["expr","1"]'
```

`json-ast` 能无歧义地区分 JSON 字符串 `"[]"`、JSON 空数组 `[]` 与表达式数组 `["[]"]`。Cirru 输入仍保留
`quote` 的语言语义：`quote $ []` 解码为包含 `[]` operator 的表达式，不等于空 syntax list。

显式格式会在 mutation 前输出格式、节点类型、canonical JSON AST 与结构化摘要。`calcit edit schema`、
`edit def`、`edit meta --add-example`、`edit add-test`、`edit add-ns`、`edit add-import`，以及接受新节点的
`tree` / `cursor apply` 操作共用这个契约。`edit meta --examples` 等批量数据格式继续保留各自的集合协议，不把集合与单节点
混为一谈。

多行内容优先使用 `--file` 或 stdin，避免 shell 转义；选择 `cirru` 时内容依然必须包含 `quote`。`--expect` 始终使用
quoted Cirru guard，独立于新节点的传输格式。

## Best Practices

1. **Check first**: Use `calcit query find`, `calcit query search <pattern> --ns <prefix>`, or `calcit tree show` to confirm the current state before mutating.
2. **From back to front**: When performing multiple `delete` or `insert` operations at the same level, start from the highest index to avoid shifting indices.
3. **Use search-replace**: It is usually safer than path-based replacement as it validates the current content.
4. **Verify compactly**: After editing, run `calcit fix --workflow strict --verify --summary-only` for a compact strict-mode pass/fail summary with blocking diagnostics.
