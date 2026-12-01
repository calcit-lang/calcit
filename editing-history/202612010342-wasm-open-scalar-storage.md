# WASM 开放字段中的标量表示

Recollect 会把记录转成 Map，递归计算字段差异，再把字段键和值装入名义 Enum。以年龄从 10 改成 11 为例，消费者既要得到 `:assoc :age 11`，也要能取出 11 继续运算。仅检查操作数目或展示出来的类型会漏掉把载荷地址作为数字返回的问题。

WASM 生成器区分语言类型和实际存储方式。固定形状列表按运行时索引选中标量后，跨越开放边界时保留标量标签与载荷；已知的普通数值继续沿用原有表示。把两条控制流的值汇合、将值传入递归或从嵌套容器取出时，生成的指令需要与下一次读取掌握的存储方式一致。只有已经证明是堆值的一侧才可按标签访问；普通数字即使恰好等于有效地址，也要保留数值语义。

名义 Enum 的显式 Dynamic 字段在构造时接受带标签的值。泛型函数如果把参数放入此类字段，调用处需要提供具体类型或已有的存储证据。读取固定位置时，只考虑含有该位置的变体；越界仍沿用原本的错误语义。对独立构造的开放 Enum，标签与载荷共同决定标量相等性，相等的键还需要得到一致的哈希。

验证使用 `tests/fixtures/wasm-enum-definition.cirru` 的定义测试，在 native、JS、WASM、WASI 上执行相同的数值运算、更新和比较。真实消费者单独回放 Recollect 的 `diff-twig` 与 `patch-twig`。修复记录字段差分仅证明这一条路径；包含 nil 键的 Map 与补丁回放仍需要各自的证据。

`&map:diff-triple` 返回的公共行带有确定的位置合同。公共行列表长度取决于输入，每行仍分别携带键、左值、右值的类型与存储信息。只有当左表键的完整候选集为 Nil 和 Tag 时，才可用零与非零区分它们并在公共行里装箱；Map 内部继续使用原键。回归以无序集合比较两行第一个槽的运行时类型，避免依赖 Map 遍历顺序。生产 Recollect 的 wrap-pick 分支结果仍有单独的存储合流问题。

同一名义 Enum 的 Dynamic 字段由构造器统一装箱，调用处无需再把它标成某个变体特有的存储方式。否则当程序在“包含一个操作的列表”和空列表之间选择时，编译器会要求两者提供相同的字段证据。用同一个函数执行有操作和无操作两条分支，验证四个后端的返回值。

开放枚举字段经 `&enum:params` 投影为已知的数字列表时，消费者应当读到数字本身。复现中 12 加 1 在 WASI 得到了 19137。现在构造器在每个槽的类型证据中记录是否按名义 Dynamic 字段存储，投影时据此读取标量。通过 AnyEnum 调用同一函数验证 Number、Tag、Bool、String，以及匿名枚举中的普通数字。

匹配已知名义枚举时，构造点同时证明了分支标签、字段数量和开放字段里存入的具体类型。推断与生成代码共用同一项证明；两条路径不能各自挑选不同分支。测试让同一个处理函数分别接收 replace 和 assoc，验证两次执行都能得到预期 Map。缺少完整构造证据的匹配保留运行时分派及原有校验。

递归函数的终止分支可能有精确返回类型。若调用者已经构造了变体，检查该变体能到达的分支，就能区分直接返回 Map 与进入下一轮的路径。回归同时覆盖返回 Map 的终止分支和切换变体后再返回的分支。Recollect 的单个 replace 与 assoc 补丁现在可直接比较完整 Map 结果。

混合 Map 在创建和更新时保留值的存储证据。合并到开放 Map 时，只给已证明是原始标量的值补标签，不读取数字可能指向的内存。定义测试覆盖左右顺序、重复键覆盖、多参数合并、删除和成员判断。未改写的 Recollect 在 Wasmtime 上通过了两组 nil 键身份差分；三组 patch-twig 往返仍待处理。

从直接构造的列表按已知下标读取名义枚举时，可以沿用该位置的构造器和载荷类型。回归把不同变体放在同一列表，读取第二项后验证返回的完整 Map。下标越界、运行时下标和含展开参数的构造仍走已有路径。Recollect 的对照用例区分了直接取值、列表解构和递归应用补丁三条路径。

非空分支解构操作列表时，只有所有元素都证明同一名义构造器及载荷布局，才向头元素传递分支信息。尾列表继续满足该性质；不同变体仍在运行时分派。对“空时返回累积值、非空时更新累积值并递归处理尾部”的循环，用仅带类型和存储方式的累积值再检查一次更新表达式。更新前后均满足同一合同时，调用者可按该合同读取最终值。验证包含连续两次替换整个 Map，以及混合列表尾部的变体判断。

真实 Recollect 的 as-map 把已知 Map 放入泛型 Some，返回契约写作 Option<Map<Dynamic,Dynamic>>。在匹配分支中沿用构造时已经证明的堆值类型，可以保留 Map 的键和值。泛型字段继续按原有布局读取。定义测试分别验证 Tag 键、Number 键和输入不是 Map 时的 None 分支；真实补丁用例验证经 as-map 删除键和执行 map-splice 后的完整结果。

开放字段里的数字跨函数返回时，调用者需要使用与类型推断一致的专门化函数。在旧实现中取出 replace 的数值 2，实际可能拿到装箱地址。函数返回 List<名义枚举> 时，推断保留列表元素的构造信息；显式构造的空列表不引入其他变体。测试覆盖运行时有变更和无变更两条路径。使用真实 Recollect diff-twig 的返回值调用 patch-twig，Wasmtime 已验证数字变化、数字不变、字符串和布尔值的往返结果。

Recollect 的 Set 差分经公共 diff-twig 入口分派时，会先调用 literal?。现在 WASM 能根据已知实参判断该函数中 type-of 标签的比较，同时保留条件的实际求值。两组 Set 经过差分、生成补丁和递归应用，在 Wasmtime 中能还原更新后的完整集合。Map 与 List 的补丁仍有待验证。


Recollect 的无预算和带预算 Map 差分都会遍历公共行。同一张 Map 的不同 Tag 可以分别对应 Map、List、Set 或 String。统一的值类型会丢失这些差别。编译器现在从字面量构造值保留每个字段的实际类型；序列化所用的合成 Struct 仅作为 codec 提示。公共行按键分组，布局相同的键共用一个分支。递归特化接受可证明属于外层值的有限子字段，例如 Map 中 List 的元素。原定义测试保留同值 Map 和不同值 List 两种情况，并检查所有公共行都被访问。

Recollect 的 patch-twig 接受空的改动列表，此时返回传入的原值。WASM 对已求值且已知为空的局部列表只检查可达的 none 分支。循环可能改变 Map 的键和字段类型，因此回边无法维持字段证据时会丢弃该证据并重新推断。原始 EDN 解析命令还要求函数返回的异构固定列表保留每个位置的 Result 类型；同一类操作组成的可增长列表则沿用函数声明的列表合同。

同一个函数按分支返回不同 change-op 时，匹配标签之前无法统一两个构造器的载荷布局。WASM 现在按同一名义枚举的标签保留各自的布局，匹配标签后才用对应证据绑定载荷。若经过受检列表查找后只保留了封箱存储证明，四则运算会先求值两个参数，再检查 Number 标签并读取数值。旧实现对保存的 5 加 1 得到 19193，因为参与计算的是地址。

向 List 追加从函数取得的同类型枚举时，旧实现把元素的具名类型引用展开成构造器的 schema，循环的第二轮因而只剩 List Dynamic。收集与合并元素类型都应展开值类型别名。回归在循环中把三次函数结果追加到已有一个元素的列表，并验证最终长度为四。

Recollect 的 diff-map-step 在没有公共键时应原样返回起始操作。若两张字面量 Map 的完整字段都已知且键互不相交，编译器现在把第三个差分结果识别为空列表。直接对函数调用的结果使用 destruct-list 时，普通 match 也保留首个枚举元素的构造信息。用原 diff-map-step 验证空 Map 和互不相交的 Map 后，匹配 :replace 取得的 Map 均与输入相等。有公共键的循环仍需独立证明累积操作的载荷。

Recollect 的 wrap-pick 在 match 的不同分支里分别直接构造操作、调用返回具名操作的函数。两种写法的列表注解可能不同，但元素是同一枚举。按值类型展开比较元素，并在合并列表类型时同时合并构造器证据，保留各标签已证明的载荷。直接构造与函数返回混合的用例在四后端验证；键与载荷不匹配的旧拒绝规则继续有效。

非空的公共行会在 Recollect 的 diff-map-step 中触发条件递归。沿 if 和局部绑定检查每个尾调用：必须前进至同一条列表尾，且其他形参原样传递。将初始操作与下一轮可能追加的构造器合并，再验证该结果能用于下一次迭代。相同标签的载荷不能证明一致时，保留原有拒绝。空、相同、不同和混合公共行的真实验收现在都能在 WASI 读取原有 :replace 的 Map 载荷。

当声明为 Dynamic 的 recur 循环在回边改变类型（例如连续替换 Map -> Number -> String）时，重编译会将该循环参数加宽为 Dynamic 与 OpenStorage::Boxed，在进入循环前对入口标量按 Boxed 装箱，并保持回边不再沿用首轮的 Map 等具体类型；同时保留对循环后续代码误将结果当作 Map、未装箱标量或以未证明的开放 Dynamic 传入 Boxed 回边的静态拒绝。调用端按分支合并与可调用返回推断保留 Boxed 存储与容器类型，并将 nil/unit 纳入 Boxed 标量相等性检查。新增 `apply-changes#consecutive-mixed-replacements` 在 native、JS、WASM、WASI 四端通过。未改写 Recollect 的 15 项回放在 WASI 上保持 12/15；其余 3 项（`roundtrips-diff-results`、`budgeted-complete-roundtrip`、`nil-key-identity-roundtrip`）阻塞于开放 Map/Set 相等性（`E_WASM_NIL_TYPE_EVIDENCE` 与 `E_WASM_SET_ELEMENT_KIND`）以及 `patch-twig -> patch-one -> patch-child` 经 `Option<Dynamic>` 的互递归开放专门化。

## Phase 2 完成摘要

- 完成两级 6-bit / 12-bit `ContainerSlotKind` + `ELEM_STRICT_BOXED_FLAG` + `ScalarKindTag` 容器槽位描述符（`List`、`Set`、`BufList`、`Map`）与跨层级读写/查找/集合/等值/哈希一致性（`heap.rs`、`lists.rs`、`maps.rs`、`equality.rs`、`runtime/mod.rs`、`runtime/collections.rs`）。
- 统一匿名 `::`、退化 `&enum:assoc`（`layout_id == 0` / flat）与 Component ABI `Enum` / `Option` / `Result` lift-lower 载荷封箱，并补齐 `__rt_identical_boxed`、`__rt_enum_load_payload_boxed`、`__rt_enum_params_boxed` 与跨布局标量/封箱比较与哈希。
- 修复 `emit_wasm.rs` 中将 `expand_schema_alias` 误用于 `proven_scalar_kind` 导致返回 `StructDef`/`EnumDef` 误判而提前触发 `__rt_turn_end` 回退的问题，改为 `expand_wasm_value_type`。
- 互相递归函数对开放 `Dynamic` 参数归约为规范的 `BoxedDynamic` 特化签名（`specialization.rs`）。
- 验证：未修改 `recollect` `--entry test` 在 `native` 与 `wasi` 上均为 `15/15`（`0 excluded`）；新增正向 `:tests`（`tests/fixtures/wasm-enum-definition.cirru`）与负向单测（`src/wasm/emit_wasm/tests.rs`）。
