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
  "fn-type",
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
  "ControlFlow",
  "MapEntryDecision",
  "PathError",
  "Option",
  "Result",
]);
const runtimePolymorphic = new Set([
  "%::",
  "&enum:assoc",
  "&enum:nth",
  "&enum:params",
  "&get-def-doc",
  "&get-def-schema",
  "&get-in",
  "&get-raw",
  "&impl:get",
  "&impl:nth",
  "&list:flatten",
  "&list:foldl-shortcut",
  "&list:sort-by",
  "&struct:assoc",
  "&struct:contains?",
  "&struct:extend-as",
  "&struct:from-map",
  "&struct:get",
  "&struct:matches?",
  "&struct:to-map",
  "&struct:try-with",
  "&struct:with",
  "&struct:with-at",
  "&trait-call",
  "&{}",
  "::",
  "?",
  "?{}",
  "impl-traits",
  "unsafe-coerce",
]);
const openDataBoundaries = new Set([
  "&struct:try-to-map",
  "&try-parse-cirru-edn",
  "&try-parse-json",
  "data-definition-clause?",
  "data-definition-clauses",
  "data-definition-form",
  "data-definition-malformed-nesting?",
  "data-definition-where-form?",
  "decode-map-as",
  "parse-cirru-list",
  "try-decode-map-as",
  "try-parse-cirru-list",
  "try-struct->map",
]);
const compilerSpecializedPositions = new Map([
  [
    "&fs-read-dir|schema.return",
    "检查器从已知的 enum 和路径 struct 定义推断目录结果。构造器不透明时保留开放结果，公开 FsPath 方法仍返回具体的 Result。",
  ],
  [
    "&map:assoc|schema.rest",
    "表面 schema 的单一 :rest 槽位无法表达 K 与 V 交替出现的变参对；预处理将每组尾随键值按接收者的 (K, V) 展开校验，并拒绝不成对的参数数量。",
  ],
]);
const reviewedCompatibilityPositions = new Map([]);
const reviewedPublicBoundaryPositions = new Map([
  [
    "&list:filter-pair|schema.args.1.args.0",
    "Outer fallback callback receives heterogeneous key/value slots from a homogeneous List; static Tuple<K, V> and List<E> callers use :cases and always require a Bool predicate.",
  ],
  [
    "&list:filter-pair|schema.args.1.args.1",
    "Outer fallback callback receives heterogeneous key/value slots from a homogeneous List; static Tuple<K, V> and List<E> callers use :cases and always require a Bool predicate.",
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
    "ffi:response|schema.args.0",
    "Handwritten :native-ffi host adapter boundary sealing an opaque host-issued async response capability token into the closed nominal FfiResponse struct (FfiResponseOps: .resolve!, .reject!); raw capability tokens are never exposed to generated bindings or application types.",
  ],
  [
    "ffi:task|schema.args.0",
    "Handwritten :native-ffi host adapter boundary sealing an opaque host-issued async task capability token into the closed nominal FfiTask struct (FfiTaskOps: .cancel!, .cancel-with!); raw capability tokens are never exposed to generated bindings or application types.",
  ],
  [
    "str|schema.rest",
    "Variadic string conversion deliberately accepts every runtime value; Dynamic is the honest universal presentation input rather than a relation between arguments.",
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
      rationale:
        "内部宏展开辅助函数规范化 trait 方法类型语法（兼容 Symbol、Tag 与嵌套 List），属于编译期语法元数据而非公开值契约。",
    };
  }
  if (name === "&impl::new") {
    return {
      owner: "runtime-internals",
      decision: "retain-reviewed",
      rationale:
        "内部 impl 构造器：首参接受 Trait/Tag/String/Symbol，尾参接受来源 Impl 或异质 (method fn) / :&associated-types 元数据条目，由编译器生成与校验。",
    };
  }
  if (name === "&trait::new") {
    return {
      owner: "runtime-internals",
      decision: "retain-reviewed",
      rationale:
        "内部 trait 构造器：requires 列表已收紧为 List Trait；其余槽位承载名称（Tag/Symbol）、方法签名对与关联类型/GAT 声明语法。",
    };
  }
  if (runtimeMetadata.has(name)) {
    return {
      owner: "runtime-internals",
      decision: "retain-reviewed",
      rationale: "This definition transports compiler/runtime nominal metadata rather than ordinary application data.",
    };
  }
  if (name === "&data-to-code") {
    return {
      owner: "compiler-forms",
      decision: "retain-reviewed",
      rationale: "编译期宏/代码生成原语：将开放 EDN 数据转换为随展开阶段变化的可执行 Calcit 代码。",
    };
  }
  if (name === "&extract-code-into-edn") {
    return {
      owner: "compiler-forms",
      decision: "retain-reviewed",
      rationale: "编译期宏/反射原语：将引用代码提取为开放 EDN 数据结构用于序列化与展开分析。",
    };
  }
  if (name === "defmacro" || name === "defn") {
    return {
      owner: "compiler-forms",
      decision: "retain-reviewed",
      rationale: "核心编译期语法形式：直接消费未求值的名称、参数列表与函数体语法，不作为运行时函数调用。",
    };
  }
  if (name === "eval") {
    return {
      owner: "compiler-forms",
      decision: "retain-reviewed",
      rationale: "隔离的运行时 eval 边界：输入已收紧为 Syntax，返回值类型取决于被求值代码，需在调用点显式收窄。",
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
  if (name === "&str") {
    return {
      owner: "runtime-primitives",
      decision: "retain-reviewed",
      rationale: "首项已收紧为泛型 T；仅保留历史兼容的异质尾随参数求值边界，不参与返回值或业务类型证明。",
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
  if (name === "&impl:get") {
    return {
      owner: "runtime-primitives",
      decision: "retain-reviewed",
      rationale: "内部 impl 反射读取：方法名接受 Tag/String/Symbol，返回异质的方法闭包条目；已知方法分派由编译器静态解析。",
    };
  }
  if (name === "&impl:nth") {
    return {
      owner: "runtime-primitives",
      decision: "retain-reviewed",
      rationale: "内部 impl 按槽位索引读取：Impl 内各槽位存放异质方法函数，运行期索引返回值类型依赖具体槽位。",
    };
  }
  if (name === "&trait-call") {
    return {
      owner: "runtime-primitives",
      decision: "retain-reviewed",
      rationale: "显式 trait 分派原语：已知 Trait、方法名与接收者的调用由编译器独立校验与特化；表面签名仅作多态运行期兜底。",
    };
  }
  if (name === "&get-def-doc") {
    return {
      owner: "runtime-primitives",
      decision: "retain-reviewed",
      rationale: "仅限 cr/eval 运行时的定义文档反射原语：参数接受 ns/def 形式的 String 或 Symbol，返回闭合 String。",
    };
  }
  if (name === "&get-def-schema") {
    return {
      owner: "runtime-primitives",
      decision: "retain-reviewed",
      rationale: "仅限 cr/eval 运行时的定义 schema 反射原语：参数接受 ns/def 形式的 String 或 Symbol，返回开放 EDN schema 数据。",
    };
  }
  if (runtimePolymorphic.has(name)) {
    return {
      owner: "runtime-primitives",
      decision: "retain-reviewed",
      rationale: "The low-level runtime operation is deliberately representation-polymorphic; typed project APIs must not use it as an escape hatch.",
    };
  }
  if (name === "&try-parse-cirru-edn") {
    return {
      owner: "open-data-boundaries",
      decision: "retain-reviewed",
      rationale: "Internal open-EDN parser primitive kept for legacy tests and backend lowering; application code uses closed `edn:parse` (`Result EdnValue String`) or `try-parse-cirru-edn-as` (`Result T String`).",
    };
  }
  if (name === "&try-parse-json") {
    return {
      owner: "open-data-boundaries",
      decision: "retain-reviewed",
      rationale: "Internal open-JSON parser primitive kept for legacy tests and backend lowering; application code uses closed `json:parse` (`Result JsonValue String`) with `try-decode-map-as`.",
    };
  }
  if (name === "decode-map-as" || name === "try-decode-map-as") {
    return {
      owner: "open-data-boundaries",
      decision: "retain-reviewed",
      rationale: "Only the runtime input value stays open (`EdnValue`, `JsonValue`, `Map`, or host data); the target type argument is `Syntax`, already-nominal structs are rejected, and the result is typed (`T` or `Result T String`).",
    };
  }
  if (name === "encode-map-as") {
    return {
      owner: "open-data-boundaries",
      decision: "retain-reviewed",
      rationale: "The target type argument is `Syntax` and the input is typed `T`; only the surface return stays open wire data because its shape depends on the target `TypeExpr` (known shapes infer concrete wire types during preprocessing and Typed IR lowering).",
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
