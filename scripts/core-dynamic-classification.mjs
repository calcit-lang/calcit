import { spawnSync } from "node:child_process";
import { readFileSync, writeFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const mode = process.argv[2];
if (mode !== "--write" && mode !== "--check") {
  throw new Error("usage: node scripts/core-dynamic-classification.mjs --write|--check");
}

const repository = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const calcit = resolve(process.env.CALCIT_BIN ?? resolve(repository, "target/debug/calcit"));
const outputPath = resolve(repository, "docs/core-dynamic-classification.md");
const result = spawnSync(
  calcit,
  ["crates/calcit-core/cirru/calcit-core.cirru", "analyze", "weak-types", "--only", "schema-dynamic", "--format", "json"],
  { cwd: repository, encoding: "utf8" },
);
if (result.error) {
  throw new Error(`failed to run ${calcit}; build it first with cargo build --bin calcit: ${result.error.message}`);
}
if (result.status !== 0) {
  throw new Error(`core weak-type analysis failed:\n${result.stderr}\n${result.stdout}`);
}

const report = JSON.parse(result.stdout);
const occurrences = report.data.definitions.flatMap((definition) =>
  definition.occurrences.map((occurrence) => ({ definition: definition.id, ...occurrence })),
);
if (occurrences.length !== report.data.summary.hits) {
  throw new Error(`analysis summary reports ${report.data.summary.hits} hits, but emitted ${occurrences.length}`);
}

const compilerForms = new Set([
  "&",
  "&call-spread",
  "&data-to-code",
  "&extract-code-into-edn",
  "&let",
  "'",
  "~",
  "~@",
  "assert-type",
  "defmacro",
  "defn",
  "eval",
  "gensym",
  "hint-fn",
  "if",
  "macroexpand",
  "macroexpand-1",
  "macroexpand-all",
  "quasiquote",
  "quote",
  "recur",
  "try",
]);
const runtimeMetadata = new Set([
  "&core-enum-impls",
  "&core-enum-methods",
  "&core-fn-impls",
  "&core-fn-methods",
  "&core-list-impls",
  "&core-list-methods",
  "&core-map-impls",
  "&core-map-methods",
  "&core-number-impls",
  "&core-number-methods",
  "&core-scalar-impls",
  "&core-cirru-quote-impls",
  "&core-cirru-quote-methods",
  "&core-text-scalar-impls",
  "&core-set-impls",
  "&core-set-methods",
  "&core-string-impls",
  "&core-string-methods",
  "&core-struct-impls",
  "&core-struct-methods",
  "&impl::new",
  "&trait::new",
  "register-calcit-builtin-impls",
  "ControlFlow",
  "MapEntryDecision",
  "PathError",
  "Option",
  "Result",
]);
const runtimePolymorphic = new Set([
  "%::",
  "&buffer",
  "&enum:assoc",
  "&enum:nth",
  "&enum:params",
  "&get-def-doc",
  "&get-def-schema",
  "&get-in",
  "&get-raw",
  "&impl:get",
  "&impl:nth",
  "&inspect-methods",
  "&inspect-type",
  "&list:flatten",
  "&list:foldl-shortcut",
  "&list:sort-by",
  "&list?",
  "&methods-of",
  "&str",
  "&struct:assoc",
  "&struct:contains?",
  "&struct:extend-as",
  "&struct:from-map",
  "&struct:get",
  "&struct:matches?",
  "&struct:to-map",
  "&struct:with",
  "&struct:with-at",
  "&trait-call",
  "&{}",
  "::",
  "?",
  "?{}",
  "ffi:response",
  "ffi:task",
  "impl-traits",
  "unsafe-coerce",
  "with-type-slot",
]);
const openDataBoundaries = new Set([
  "&edn:distinct-loop",
  "&edn:from-dynamic-at",
  "&edn:from-dynamic-list",
  "&edn:from-dynamic-map",
  "&edn:from-dynamic-set",
  "&edn:validate-dynamic-at",
  "&edn:validate-list",
  "&edn:validate-map",
  "&try-parse-cirru-edn",
  "&try-parse-json",
  "data-definition-clause?",
  "data-definition-clauses",
  "data-definition-form",
  "data-definition-malformed-nesting?",
  "data-definition-where-form?",
  "data-view",
  "decode-map-as",
  "edn:distinct",
  "edn:from-dynamic",
  "edn:sort",
  "json-parse",
  "parse-cirru-edn",
  "parse-cirru-list",
  "tagging-edn",
  "try-decode-map-as",
  "try-parse-cirru-edn",
  "try-parse-cirru-edn-as",
  "try-parse-cirru-list",
  "try-parse-json",
]);
const compilerSpecializedPositions = new Map([
  [
    "foldr-shortcut|schema.return",
    "仅当编译器从回调主体证明短路载荷的类型时，调用结果才继承累加器类型。",
  ],
  [
    "&fs-read-dir|schema.return",
    "检查器从已知的 enum 和路径 struct 定义推断目录结果。构造器不透明时保留开放结果，公开 FsPath 方法仍返回具体的 Result。",
  ],
  [
    "any?|schema.args.0",
    "The public facade accepts several runtime collection families; known List, Set, and Map receivers specialize the predicate input, with focused callback mismatch regressions preserving member or heterogeneous pair evidence.",
  ],
  [
    "assoc-in|schema.args.0",
    "完整类型的字面量 Map 路径直接 lowering；已证明的 Map 前缀可在开放 payload 上保留结果类型，但未知遍历仍走公开 walker。",
  ],
  [
    "assoc-in|schema.args.2",
    "Typed literal Map paths validate the replacement against the recovered leaf type before direct reconstruction; dynamic paths cannot honestly relate this value in the public fallback schema.",
  ],
  [
    "assoc-in|schema.return",
    "字面量路径保留已证明的 Map 前缀；Dynamic 子节点仍开放，空/未知路径与不相容的 key/具体 leaf 不承诺原 receiver 类型。",
  ],
  [
    "assoc|schema.args.0",
    "#2187：旧门面跨 List、Map、Struct、Enum 分派，不存在诚实的泛型 `T -> T` 关系；已知接收者降到 `&list:assoc`、`&map:assoc`、`&enum:assoc` 或 Struct 字段写入的精确合同，泛型接收者改用 `.assoc` 方法。",
  ],
  [
    "assoc|schema.args.1",
    "#2187：旧门面跨 List、Map、Struct、Enum 分派，不存在诚实的泛型 `T -> T` 关系；已知接收者降到 `&list:assoc`、`&map:assoc`、`&enum:assoc` 或 Struct 字段写入的精确合同，泛型接收者改用 `.assoc` 方法。",
  ],
  [
    "assoc|schema.args.2",
    "#2187：旧门面跨 List、Map、Struct、Enum 分派，不存在诚实的泛型 `T -> T` 关系；已知接收者降到 `&list:assoc`、`&map:assoc`、`&enum:assoc` 或 Struct 字段写入的精确合同，泛型接收者改用 `.assoc` 方法。",
  ],
  [
    "assoc|schema.return",
    "#2187：旧门面跨 List、Map、Struct、Enum 分派，不存在诚实的泛型 `T -> T` 关系；已知接收者降到 `&list:assoc`、`&map:assoc`、`&enum:assoc` 或 Struct 字段写入的精确合同，泛型接收者改用 `.assoc` 方法。",
  ],
  [
    "dissoc|schema.args.0",
    "#2187：旧门面只接受 List 或 Map，不存在诚实的泛型 `T -> T` 关系；已知接收者降到 `&list:dissoc`、`&map:dissoc` 的精确合同，泛型接收者改用 `.dissoc` 方法。",
  ],
  [
    "dissoc|schema.rest",
    "#2187：旧门面只接受 List 或 Map，不存在诚实的泛型 `T -> T` 关系；已知接收者降到 `&list:dissoc`、`&map:dissoc` 的精确合同，泛型接收者改用 `.dissoc` 方法。",
  ],
  [
    "dissoc|schema.return",
    "#2187：旧门面只接受 List 或 Map，不存在诚实的泛型 `T -> T` 关系；已知接收者降到 `&list:dissoc`、`&map:dissoc` 的精确合同，泛型接收者改用 `.dissoc` 方法。",
  ],
  [
    "dissoc-in|schema.args.0",
    "#2187：沿嵌套路径逐层读取并用 `assoc` / `dissoc` 重建，路径中途的容器类型无法由公开合同关联到输入；需要保留类型时对已知容器逐层使用 `.dissoc` / `.assoc` 方法。",
  ],
  [
    "dissoc-in|schema.return",
    "#2187 / #2506：已知 `Map<K,V>` 接收者配非空字面量路径、且每层载荷为 `Dynamic` 或同规则的 Map 时，预处理保留 `Map<K,V>`；其他接收者、空路径或动态路径的中间容器无法由公开合同关联到输入，需要保留类型时对已知容器逐层使用 `.dissoc` / `.assoc` 方法。",
  ],
  [
    "apply|schema.return",
    "Arbitrary callable arity is not representable in the schema; compatible homogeneous List calls recover the callable return type at preprocessing time, while unproved calls remain Dynamic.",
  ],
  [
    "first|schema.return.type-arg.0",
    "Supported sequence receivers recover the Option payload from List, String, or Enum evidence; the representation-polymorphic facade receiver is reviewed alongside this specialization.",
  ],
  [
    "&map:assoc|schema.rest",
    "表面 schema 的单一 :rest 槽位无法表达 K 与 V 交替出现的变参对；预处理将每组尾随键值按接收者的 (K, V) 展开校验，并拒绝不成对的参数数量。",
  ],
  [
    "each|schema.args.0",
    "Known List and Set receivers specialize callbacks to the member type, while Map callbacks receive the honest heterogeneous runtime pair; focused mismatch regressions cover all three families.",
  ],
  [
    "each|schema.args.1.args.0",
    "已知 List、Set 或 Map 接收者按成员或条目类型特化回调入参；开放接收者保留 Dynamic，避免从未证明的接收者推导出任意具体回调入参类型。",
  ],
  [
    "every?|schema.args.0",
    "Known List and Set receivers specialize Bool predicates to the member type, while Map predicates receive the honest heterogeneous runtime pair; focused mismatch regressions cover these contracts.",
  ],
  [
    "filter|schema.args.0",
    "Known List, Set, and Map receivers select typed shape-preserving implementations and specialize predicate inputs; unsupported runtime-polymorphic receivers stay on the compatibility facade.",
  ],
  [
    "first|schema.args.0",
    "List, String, and Enum receivers recover their indexed payload through preprocessing; the facade remains representation-polymorphic because the type grammar has no shared sequence capability with an associated item type.",
  ],
  [
    "last|schema.return.type-arg.0",
    "Supported sequence receivers recover the Option payload from List, String, or Enum evidence; the representation-polymorphic facade receiver is reviewed alongside this specialization.",
  ],
  [
    "nth|schema.return.type-arg.0",
    "Supported indexed receivers recover the Option payload from List, String, or Enum evidence; the representation-polymorphic facade receiver is reviewed alongside this specialization.",
  ],
  [
    "get|schema.args.1",
    "The receiver specializes the lookup key to the Map key or indexed Number contract; the representation-polymorphic facade receiver is reviewed alongside this specialization.",
  ],
  [
    "get|schema.return.type-arg.0",
    "The receiver specializes the Option payload to the Map value, List member, or String character contract; the representation-polymorphic facade receiver is reviewed alongside this specialization.",
  ],
  [
    "get|schema.args.0",
    "Known Map, List, String, and Enum receivers drive key checking and Option payload inference; the facade receiver remains open because these families do not share an expressible associated lookup contract.",
  ],
  [
    "get-in|schema.args.0",
    "Fully typed receivers with known literal paths recover each lookup hop and the Result payload; dynamic paths remain an explicit open-data compatibility boundary and Struct traversal is rejected.",
  ],
  [
    "contains-in?|schema.args.0",
    "Each path hop descends into a value of a different Map, List, or Enum type, so one receiver type variable cannot describe the recursion; the open receiver is the reviewed boundary and Struct traversal is rejected.",
  ],
  [
    "get-in|schema.return.type-arg.0",
    "A statically typed receiver plus a fully known literal Map/List path recovers the Result payload at preprocessing time; dynamic paths and Struct traversal remain on the reviewed fallback.",
  ],
  [
    "filter|schema.return",
    "A statically known List, Map, or Set receiver is rewritten to its typed core filter implementation, which preserves the receiver collection shape; the representation-polymorphic facade receiver is reviewed alongside this specialization.",
  ],
  [
    "includes?|schema.args.1",
    "The receiver specializes the searched value to the Map value, collection member, or String contract; the representation-polymorphic facade receiver is reviewed alongside this specialization.",
  ],
  [
    "includes?|schema.args.0",
    "Known Map, List, Set, and String receivers specialize the searched value contract; the public facade keeps the heterogeneous receiver boundary because no common associated-member capability is expressible.",
  ],
  [
    "last|schema.args.0",
    "List, String, and Enum receivers recover their indexed payload through preprocessing; the facade remains representation-polymorphic because the type grammar has no shared sequence capability with an associated item type.",
  ],
  [
    "map|schema.return",
    "Known List, Set, and Map receivers select typed native implementations whose result follows the callback and receiver family; the public Mappable trait currently cannot express an associated output constructor.",
  ],
  [
    "nth|schema.args.0",
    "List, String, and Enum receivers recover their indexed payload and enforce a Number index; the facade remains open because their shared associated-item capability is not expressible.",
  ],
  [
    "update|schema.args.1",
    "The receiver specializes the update key or index and the updater callback contract; the representation-polymorphic facade receiver is reviewed alongside this specialization.",
  ],
  [
    "update|schema.return",
    "Preprocessing preserves the concrete collection or Struct receiver as the update result; the representation-polymorphic facade receiver is reviewed alongside this specialization.",
  ],
  [
    "update|schema.args.0",
    "Known List, Map, and Struct receivers specialize the index or key and updater callback, and preserve the receiver as the result; the facade receiver covers incompatible runtime representations.",
  ],
  [
    "update|schema.args.2.args.0",
    "已知 List、Map 或 Struct 接收者按成员或字段类型约束 updater 输入；开放接收者保留 Dynamic，不能从未证明的槽恢复任意泛型。",
  ],
  [
    "update|schema.args.2.return",
    "已知接收者的 updater 返回必须满足相应成员或字段类型，并保留完整接收者类型；开放 fallback 的返回继续为 Dynamic。",
  ],
  [
    "update-in|schema.args.0",
    "完整类型的字面量 Map 路径直接 lowering；开放 payload 上的已证明 Map 前缀可保留结果类型，callback 输入仍需独立证明。",
  ],
  [
    "update-in|schema.return",
    "Typed literal Map paths pass Option<Leaf> to the updater and rebuild the concrete receiver type; the dynamic-path runtime fallback cannot expose that dependent relation in the current schema grammar.",
  ],
  [
    "update-in|schema.args.2.args.0.type-arg.0",
    "运行时 fallback 读取开放叶子并传递 Option<Dynamic>，独立输出不能证明输入。已证明的字面量 Map 路径保留成员类型，空路径保留整个接收者类型；开放 payload 在具体使用前校验。",
  ],
]);
const reviewedCompatibilityPositions = new Map([
  [
    "&turn-string|schema.args.0",
    "内部 primitive 仅接受五类内建标量（Bool/Number/String/Tag/Symbol），当前类型语法无法以单一输入类型表达该集合。对外的 to-string 要求 ToString 证据；应用代码不应直接调用此 Dynamic primitive。",
  ],
]);
const reviewedPublicBoundaryPositions = new Map([
  [
    "pairs-map|schema.return.key",
    "输入的异构两项 List 不能独立证明键类型；开放返回保留 Dynamic。已知 List<List<T>> 可由 receiver 合同保留 Map<T,T>，独立键值类型由 typed fold/assoc 构造。",
  ],
  [
    "pairs-map|schema.return.value",
    "输入的异构两项 List 不能独立证明值类型；开放返回保留 Dynamic。逐项长度校验、空输入、nil 和重复键最后值覆盖仍由原实现保证。",
  ],
  [
    "&list:map-pair|schema.args.1.args.0",
    "The pair callback receives heterogeneous key/value slots from a homogeneous List; its key stays open while the callback result is preserved by generic R.",
  ],
  [
    "&list:map-pair|schema.args.1.args.1",
    "The pair callback receives heterogeneous key/value slots from a homogeneous List; its value stays open while the callback result is preserved by generic R.",
  ],
  [
    "format-cirru|schema.args.0.item",
    "The formatter consumes recursively heterogeneous Cirru syntax nodes; the missing recursive leaf-or-list union is retained as a reviewed presentation boundary.",
  ],
  [
    "format-cirru-one-liner|schema.args.0.item",
    "The one-line formatter consumes recursively heterogeneous Cirru syntax nodes; the missing recursive leaf-or-list union is retained as a reviewed presentation boundary.",
  ],
  [
    "&str:concat|schema.args.0",
    "The internal concatenation primitive renders each operand with the same universal string conversion as str; Dynamic is the honest presentation input, and only the String result carries evidence.",
  ],
  [
    "&str:concat|schema.args.1",
    "The internal concatenation primitive renders each operand with the same universal string conversion as str; Dynamic is the honest presentation input, and only the String result carries evidence.",
  ],
  [
    "str|schema.args.0",
    "String conversion deliberately accepts every runtime value; Dynamic is the honest universal presentation input rather than lost business-domain evidence.",
  ],
  [
    "str|schema.rest",
    "Variadic string conversion deliberately accepts every runtime value; Dynamic is the honest universal presentation input rather than a relation between arguments.",
  ],
  [
    "str-spaced|schema.args.0",
    "公开格式化边界的必需首项沿用原 rest 的异质输入能力；转换后仅传递 String，不让此输入证明具体业务类型。",
  ],
  [
    "str-spaced|schema.rest",
    "Variadic spaced string conversion deliberately accepts every runtime value; Dynamic is the honest universal presentation input rather than a relation between arguments.",
  ],
]);
const reviewedTestPositions = new Map([]);

/** Classify one exact Dynamic occurrence while leaving unknown public positions in the migration queue. */
function classify(entry) {
  const separator = entry.definition.indexOf("/");
  const namespace = entry.definition.slice(0, separator);
  const name = entry.definition.slice(separator + 1);
  const specializedRationale = namespace === "calcit.core" ? compilerSpecializedPositions.get(`${name}|${entry.path}`) : undefined;
  if (specializedRationale !== undefined) {
    return {
      owner: "compiler-specialized-contracts",
      decision: "retain-reviewed",
      rationale: specializedRationale,
    };
  }
  const compatibilityRationale = namespace === "calcit.core" ? reviewedCompatibilityPositions.get(`${name}|${entry.path}`) : undefined;
  if (compatibilityRationale !== undefined) {
    return {
      owner: "legacy-compatibility-boundaries",
      decision: "retain-reviewed",
      rationale: compatibilityRationale,
    };
  }
  const publicBoundaryRationale =
    namespace === "calcit.core" ? reviewedPublicBoundaryPositions.get(`${name}|${entry.path}`) : undefined;
  if (publicBoundaryRationale !== undefined) {
    return {
      owner: "public-open-boundaries",
      decision: "retain-reviewed",
      rationale: publicBoundaryRationale,
    };
  }
  const testRationale = namespace === "calcit.test" ? reviewedTestPositions.get(`${name}|${entry.path}`) : undefined;
  if (testRationale !== undefined) {
    return {
      owner: "test-library",
      decision: "retain-reviewed",
      rationale: testRationale,
    };
  }
  if (entry.intent === "intentional-macro-syntax") {
    return {
      owner: "macro-system",
      decision: "retain-reviewed",
      rationale: "宏语法随展开阶段变化；保留显式开放边界，并通过专项测试验证语义。",
    };
  }
  if (namespace === "calcit.internal") {
    return {
      owner: "runtime-internals",
      decision: "retain-reviewed",
      rationale: "编译器自有的 trait/impl 元数据不是公开值契约；保留可审阅的边界说明。",
    };
  }
  if (runtimeMetadata.has(name)) {
    return {
      owner: "runtime-internals",
      decision: "retain-reviewed",
      rationale: "This definition transports compiler/runtime nominal metadata rather than ordinary application data.",
    };
  }
  if (compilerForms.has(name)) {
    return {
      owner: "compiler-forms",
      decision: "retain-reviewed",
      rationale: "This compiler form consumes or produces code/syntax whose value shape is phase-dependent.",
    };
  }
  if (name === "&buf-list:to-list") {
    return {
      owner: "runtime-primitives",
      decision: "retain-reviewed",
      rationale: "可变缓冲列表允许逐次追加不同类型的值；冻结后仍保留各元素，调用方读取时需检查实际类型。",
    };
  }
  if (name === "&enum-def:new") {
    return {
      owner: "runtime-internals",
      decision: "retain-reviewed",
      rationale: "内部构造器按位置解析变体列表、泛型列表和 where 元数据，最终生成 EnumDef。",
    };
  }
  if (name === "&display-stack") {
    return {
      owner: "runtime-internals",
      decision: "retain-reviewed",
      rationale: "保留历史调用的尾随参数求值；打印当前调用栈时只使用调用上下文。",
    };
  }
  if (name === "&union-def:new") {
    return {
      owner: "runtime-internals",
      decision: "retain-reviewed",
      rationale: "联合类型成员以类型语法传入，复用预处理的联合类型成员校验。",
    };
  }
  if (name === "&%{}") {
    return {
      owner: "runtime-primitives",
      decision: "retain-reviewed",
      rationale: "内部构造器接收字段与值的交替参数。具名 Struct 的字段类型由构造检查逐项验证。",
    };
  }
  if (name === "&struct:assoc-at" || name === "&struct:nth") {
    return {
      owner: "runtime-primitives",
      decision: "retain-reviewed",
      rationale: "索引读取的返回类型随字段而变。写入时原语按实际结构体字段定义校验值。",
    };
  }
  if (name === "&struct-def:new") {
    return {
      owner: "runtime-internals",
      decision: "retain-reviewed",
      rationale: "内部构造器按位置解析字段列表、泛型列表和 where 元数据，最终生成 StructDef。",
    };
  }
  if (runtimePolymorphic.has(name)) {
    return {
      owner: "runtime-primitives",
      decision: "retain-reviewed",
      rationale: "The low-level runtime operation is deliberately representation-polymorphic; typed project APIs must not use it as an escape hatch.",
    };
  }
  if (name === "encode-map-as") {
    return {
      owner: "open-data-boundaries",
      decision: "retain-reviewed",
      rationale: "The encoder takes a type expression and produces open wire data from a typed value; the result leaves the typed program and is read back through decode-map-as.",
    };
  }
  if (openDataBoundaries.has(name)) {
    return {
      owner: "open-data-boundaries",
      decision: "retain-reviewed",
      rationale: "The parser/decoder boundary accepts open data; callers must decode or narrow before entering nominal business APIs.",
    };
  }
  return {
    owner: namespace === "calcit.test" ? "test-library" : "public-core-api",
    decision: "migrate",
    rationale:
      "This caller-visible contract still loses type evidence and is assigned to calcit#701 for an honest generic, trait-associated, recursive nominal, or reviewed-boundary decision.",
  };
}

const rows = occurrences.map((entry) => ({ ...entry, ...classify(entry) }));
for (const row of rows) {
  if (!row.owner || !row.decision || !row.rationale) {
    throw new Error(`incomplete classification for ${row.definition} ${row.path}`);
  }
  if (row.intent === "intentional-macro-syntax" && row.decision !== "retain-reviewed") {
    throw new Error(`intentional macro syntax must remain reviewed: ${row.definition} ${row.path}`);
  }
}
const classifiedSpecializedPositions = new Set(
  rows
    .filter((row) => row.owner === "compiler-specialized-contracts")
    .map((row) => `${row.definition.slice(row.definition.indexOf("/") + 1)}|${row.path}`),
);
for (const position of compilerSpecializedPositions.keys()) {
  if (!classifiedSpecializedPositions.has(position)) {
    throw new Error(`configured compiler-specialized position is absent from the current inventory: ${position}`);
  }
}
const classifiedCompatibilityPositions = new Set(
  rows
    .filter((row) => row.owner === "legacy-compatibility-boundaries")
    .map((row) => `${row.definition.slice(row.definition.indexOf("/") + 1)}|${row.path}`),
);
for (const position of reviewedCompatibilityPositions.keys()) {
  if (!classifiedCompatibilityPositions.has(position)) {
    throw new Error(`configured reviewed compatibility position is absent from the current inventory: ${position}`);
  }
}
const classifiedPublicBoundaryPositions = new Set(
  rows
    .filter((row) => row.owner === "public-open-boundaries")
    .map((row) => `${row.definition.slice(row.definition.indexOf("/") + 1)}|${row.path}`),
);
for (const position of reviewedPublicBoundaryPositions.keys()) {
  if (!classifiedPublicBoundaryPositions.has(position)) {
    throw new Error(`configured reviewed public boundary is absent from the current inventory: ${position}`);
  }
}
const classifiedTestPositions = new Set(
  rows
    .filter((row) => row.owner === "test-library" && row.decision === "retain-reviewed")
    .map((row) => `${row.definition.slice(row.definition.indexOf("/") + 1)}|${row.path}`),
);
for (const position of reviewedTestPositions.keys()) {
  if (!classifiedTestPositions.has(position)) {
    throw new Error(`configured reviewed test position is absent from the current inventory: ${position}`);
  }
}

const counts = new Map();
for (const row of rows) {
  const key = `${row.decision}/${row.owner}`;
  counts.set(key, (counts.get(key) ?? 0) + 1);
}
const summaryRows = [...counts].sort(([a], [b]) => a.localeCompare(b));
const migrationCount = rows.filter((row) => row.decision === "migrate").length;
const escapeCell = (value) => String(value).replaceAll("|", "\\|").replaceAll("\n", " ");
const lines = [
  "<!-- Generated by scripts/core-dynamic-classification.mjs; edit the classifier, not this table. -->",
  "# 内置 core 的 Dynamic 边界清单",
  "",
  `清单包含 **${rows.length}** 个 schema-Dynamic 位置，分布于 **${report.data.summary.definitions}** 个定义。`,
  "",
  `当前待迁移位置：**${migrationCount}** 个。`,
  "",
  "每个位置都标明所属子系统与迁移决策。`retain-reviewed` 表示已审阅的开放边界，不代表类型正确性豁免；清单用于审阅，不按位置数量判定类型正确性。`migrate` 标记需要优先收敛的调用方可见契约。",
  "",
  "## 汇总",
  "",
  "| 决策 / 所属子系统 | 位置数 |",
  "| --- | ---: |",
  ...summaryRows.map(([key, count]) => `| ${escapeCell(key)} | ${count} |`),
  "",
  "## 完整清单",
  "",
  "| 定义 | Schema 路径 | 分析意图 | 所属子系统 | 决策 | 原因 |",
  "| --- | --- | --- | --- | --- | --- |",
  ...rows.map(
    (row) =>
      `| \`${escapeCell(row.definition)}\` | \`${escapeCell(row.path)}\` | ${escapeCell(row.intent)} | ${escapeCell(row.owner)} | ${escapeCell(row.decision)} | ${escapeCell(row.rationale)} |`,
  ),
  "",
];
const generated = `${lines.join("\n")}\n`;

if (mode === "--write") {
  writeFileSync(outputPath, generated);
  console.log(`wrote ${outputPath} (${rows.length} positions)`);
} else {
  let current;
  try {
    current = readFileSync(outputPath, "utf8");
  } catch (error) {
    throw new Error(`missing ${outputPath}; run yarn generate-core-dynamic-classification`, { cause: error });
  }
  if (current !== generated) {
    throw new Error(
      "bundled core Dynamic classification is stale; review the changed positions and run yarn generate-core-dynamic-classification",
    );
  }
  console.log(`core Dynamic classification is current (${rows.length} positions)`);
}
