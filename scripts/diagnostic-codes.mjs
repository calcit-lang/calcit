// Generates docs/diagnostic-codes.md from the diagnostic code literals in src/ and crates/.
// Usage: node scripts/diagnostic-codes.mjs --write|--check
import { readFileSync, readdirSync, statSync, writeFileSync } from "node:fs";
import { dirname, join, relative, resolve, sep } from "node:path";
import { fileURLToPath } from "node:url";

const mode = process.argv[2];
if (mode !== "--write" && mode !== "--check") {
  throw new Error("usage: node scripts/diagnostic-codes.mjs --write|--check");
}

const repository = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const cratesRoot = join(repository, "crates");
const sourceRoots = [
  join(repository, "src"),
  ...readdirSync(cratesRoot)
    .sort()
    .map((entry) => join(cratesRoot, entry, "src"))
    .filter((path) => statSync(path).isDirectory()),
];
const outputPath = join(repository, "docs/diagnostic-codes.md");

// Test-only sources assert on codes but do not emit them.
const skippedDirectories = new Set([join(repository, "src/bin/cr_tests")]);

function rustFiles(directory) {
  const files = [];
  for (const name of readdirSync(directory).sort()) {
    const path = join(directory, name);
    if (statSync(path).isDirectory()) {
      if (!skippedDirectories.has(path)) files.push(...rustFiles(path));
    } else if (name.endsWith(".rs") && !name.endsWith("_tests.rs") && name !== "tests.rs") {
      files.push(path);
    }
  }
  return files;
}

const allRustFiles = sourceRoots.flatMap((root) => rustFiles(root));

// Strip inline `#[cfg(test)] mod <name> { ... }` blocks while keeping
// production items that follow external `#[cfg(test)] mod tests;` declarations
// or mid-file test modules (e.g. `#[allow(clippy::items_after_test_module)]`).
function productionSource(text) {
  let out = "";
  let cursor = 0;
  const modHeader = /^#\[cfg\(test\)\](?:[ \t]*\r?\n[ \t]*#\[[^\]]*\])*[ \t]*\r?\n[ \t]*(?:pub(?:\([^)]*\))?[ \t]+)?mod[ \t]+\w+[ \t]*\{/gm;
  let match;
  while ((match = modHeader.exec(text)) !== null) {
    out += text.slice(cursor, match.index);
    let depth = 1;
    let i = match.index + match[0].length;
    while (i < text.length && depth > 0) {
      const ch = text[i];
      const next = text[i + 1];
      // Line comment
      if (ch === "/" && next === "/") {
        i += 2;
        while (i < text.length && text[i] !== "\n") i++;
        continue;
      }
      // Block comment (Rust supports nesting)
      if (ch === "/" && next === "*") {
        let blockDepth = 1;
        i += 2;
        while (i < text.length && blockDepth > 0) {
          if (text[i] === "/" && text[i + 1] === "*") {
            blockDepth++;
            i += 2;
          } else if (text[i] === "*" && text[i + 1] === "/") {
            blockDepth--;
            i += 2;
          } else {
            i++;
          }
        }
        continue;
      }
      // Raw string literal: r"...", r#"..."#, br#"..."#
      if ((ch === "r" || (ch === "b" && next === "r")) && (text[i + (ch === "b" ? 2 : 1)] === "#" || text[i + (ch === "b" ? 2 : 1)] === '"')) {
        let j = i + (ch === "b" ? 2 : 1);
        let hashes = 0;
        while (text[j] === "#") {
          hashes++;
          j++;
        }
        if (text[j] === '"') {
          j++;
          const closing = `"${"#".repeat(hashes)}`;
          const end = text.indexOf(closing, j);
          i = end === -1 ? text.length : end + closing.length;
          continue;
        }
      }
      // Normal string literal
      if (ch === '"') {
        i++;
        while (i < text.length) {
          if (text[i] === "\\") {
            i += 2;
          } else if (text[i] === '"') {
            i++;
            break;
          } else {
            i++;
          }
        }
        continue;
      }
      // Char literal (avoid lifetimes like `'a`)
      if (ch === "'") {
        if (next === "\\") {
          const close = text.indexOf("'", i + 2);
          if (close !== -1 && close - i <= 10) {
            i = close + 1;
            continue;
          }
        } else if (i + 2 < text.length && text[i + 2] === "'") {
          i += 3;
          continue;
        }
      }
      if (ch === "{") depth++;
      else if (ch === "}") depth--;
      i++;
    }
    cursor = i;
    modHeader.lastIndex = cursor;
  }
  out += text.slice(cursor);
  return out;
}

// Codes appear as whole string literals ("E_FOO") or lead a longer message
// ("E_FOO: ..."); both start right after an opening quote.
const codePattern = /"([EWIP]_[A-Z][A-Z0-9_]*[A-Z0-9])(?=["]|: )/g;
const codes = new Map();
for (const file of allRustFiles) {
  const source = productionSource(readFileSync(file, "utf8"));
  const path = relative(repository, file).split(sep).join("/");
  for (const match of source.matchAll(codePattern)) {
    const code = match[1];
    const files = codes.get(code) ?? new Set();
    files.add(path);
    codes.set(code, files);
  }
}

// Some sites fall back to a code derived from the error kind, such as
// `format!("E_{}", error.kind…)` producing `E_SYNTAX`; index one code per
// `CalcitErrKind` variant at each such site.
const kindFallbackPattern = /format!\("E_\{\}",\s*[\w.]*kind\b/;
const kindEnumPath = join(repository, "crates/calcit-core/src/calcit.rs");
const kindEnum = readFileSync(kindEnumPath, "utf8").match(/pub enum CalcitErrKind \{([^}]*)\}/);
if (!kindEnum) throw new Error("CalcitErrKind enum not found in crates/calcit-core/src/calcit.rs");
const kindCodes = kindEnum[1]
  .split(",")
  .map((variant) => variant.trim())
  .filter(Boolean)
  .map((variant) => `E_${variant.toUpperCase()}`);
for (const file of allRustFiles) {
  if (!kindFallbackPattern.test(productionSource(readFileSync(file, "utf8")))) continue;
  const path = relative(repository, file).split(sep).join("/");
  for (const code of kindCodes) {
    const files = codes.get(code) ?? new Set();
    files.add(path);
    codes.set(code, files);
  }
}

const channels = [
  ["E_", "Error：阻断检查、运行、测试与 codegen"],
  ["W_", "Warning：默认列在 `Notes:` 或分析报告中，检查仍通过；`--deny-migration-warnings` 可将降级迁移警告升格为阻断错误，且被引用依赖触发的 `W_JS_FFI_UNTYPED_ACCESS` 在常规检查中也会直接阻断"],
  ["I_", "Info：报告与证据，不影响检查结果"],
  ["P_", "按需/依赖动态方法分析：在 `analyze weak-types --only dynamic-method` 只读盘点以及常规检查（如被引用依赖触发的 `P_DYNAMIC_POSTFIX_METHOD` 会作为错误阻断）中报告"],
];

// Six canonical, orthogonal diagnostic categories (#3425, #3426).
// Every discovered diagnostic code must map cleanly to exactly one category.
const categories = [
  ["type", "类型检查、名义类型（struct/enum）、联合类型、Trait、泛型与类型推导/覆盖率"],
  ["boundary", "Static Core 边界、Dynamic/Open、Any、nil、unsafe-coerce、宿主/JS FFI 与 wire 编解码边界"],
  ["effect", "状态、I/O、全局状态策略、异步调用、编译期资源内嵌与宏纯度/能力"],
  ["syntax", "解析、Snapshot/Cirru 结构、定义/特殊形式语法、宏输入与展开、已移除或遗留语法"],
  ["backend", "WASM/WASI/Component ABI、FFI Interface IR、Native Typed IR 与目标后端限制"],
  ["cli", "CLI 配置、预检、查询、公开 API 检查、脚手架与修复工作流"],
];
const validCategoryIds = new Set(categories.map(([id]) => id));

// Exact overrides for codes whose names don't follow a single category prefix.
const exactCategories = new Map([
  // type
  ["E_ARITY", "type"],
  ["E_BARE_CONTAINER_SCHEMA", "type"],
  ["E_BARE_ENUM_CONSTRUCTOR_VALUE", "type"],
  ["E_BRANCH_TYPE_MISMATCH", "type"],
  ["E_COND_MISSING_DEFAULT", "type"],
  ["E_CONSTANT_TRUTHY_CONDITION", "type"],
  ["E_CORE_FN_ARG_TYPE_MISMATCH", "type"],
  ["E_DUPLICATE_TRAIT_IMPL", "type"],
  ["E_DYN_BOX_TYPE", "type"],
  ["E_ERASED_GENERIC_RELATION", "type"],
  ["E_GENERIC_WHERE_BOUND_MISMATCH", "type"],
  ["E_INVALID_TRAIT_SCHEMA", "type"],
  ["E_LOCAL_FN_ARG_TYPE_MISMATCH", "type"],
  ["E_MISSING_TRAIT_IMPL", "type"],
  ["E_NON_BOOL_CONDITION", "type"],
  ["E_NON_HASHABLE_KEY", "type"],
  ["E_OPTION_HELPER_CALL", "type"],
  ["E_ORIGINLESS_METHOD_DISPATCH", "type"],
  ["E_POST_LOWERING_INVARIANT", "type"],
  ["E_PREDICATE_GUARD_UNPROVEN", "type"],
  ["E_PREPROCESS", "type"],
  ["E_RAW_PRIMITIVE_IN_TYPED_CODE", "type"],
  ["E_REF_CYCLE_UNSAFE", "type"],
  ["E_REQUIRED_STRUCT_FIELD_TYPE", "type"],
  ["E_RESET_ARG_TYPE_MISMATCH", "type"],
  ["E_SCHEMA_DEF_MISMATCH", "type"],
  ["E_SHADOWED_CORE_NAME", "type"],
  ["E_SHOW_NOT_IMPLEMENTED", "type"],
  ["E_SPREAD_TYPE_MISMATCH", "type"],
  ["E_STALE_IMPORT_SHADOWED_BY_CORE", "type"],
  ["E_TAG_CALL_ARITY", "type"],
  ["E_TUPLE_INDEX", "type"],
  ["E_TYPE", "type"],
  ["E_UNBOUND_TYPE_SLOT", "type"],
  ["E_UNEXPECTED", "type"],
  ["E_UNEXPECTED_PREPROCESS_DATA", "type"],
  ["E_UNIMPLEMENTED", "type"],
  ["E_UNPROVEN_TRAIT_CALL", "type"],
  ["E_UNSUPPORTED_INDEXED_RECEIVER", "type"],
  ["E_VALUE_TYPE_ALIAS", "type"],
  ["E_VAR", "type"],
  ["I_DISPATCH_CANDIDATE_EVIDENCE", "type"],
  ["I_MAP_SHAPE_CANDIDATE_EVIDENCE", "type"],
  ["I_SCHEMA_CANDIDATE_EVIDENCE", "type"],
  ["I_SCHEMA_INFERRED", "type"],
  ["W_PREPROCESS", "type"],
  ["W_REDUNDANT_HINT_FN", "type"],
  ["W_SCHEMA_MISMATCH", "type"],
  ["W_SCHEMA_MISSING", "type"],
  ["W_UNRESOLVED_TYPE_SLOT", "type"],

  // boundary
  ["E_BROAD_TYPE", "boundary"],
  ["E_HOST_VALUE_EQUALITY", "boundary"],
  ["E_IMPLICIT_NIL_BRANCH", "boundary"],
  ["E_INSPECT_TYPE_DYNAMIC", "boundary"],
  ["E_LEGACY_NIL_USAGE", "boundary"],
  ["E_LOCAL_NOMINAL_FORBIDDEN", "boundary"],
  ["E_OPEN_WITHOUT_REASON", "boundary"],
  ["E_OPTION_ERASED_TO_NIL", "boundary"],
  ["E_OPTION_NIL_CHECK", "boundary"],
  ["E_PARSE_CIRRU_EDN_AS_ARITY", "boundary"],
  ["E_PARTIAL_STRUCT_NIL_FILL", "boundary"],
  ["E_RUNTIME_TYPE_PREDICATE", "boundary"],
  ["E_STATIC_CORE_BOUNDARY", "boundary"],
  ["E_TRY_JS_ARITY", "boundary"],
  ["E_UNSAFE_COERCE_ARITY", "boundary"],
  ["E_UNSCOPED_UNSAFE_COERCE", "boundary"],
  ["E_UNTYPED_JS_OBJECT_ACCESS", "boundary"],
  ["E_WHOLE_DYNAMIC_PUBLIC_SCHEMA", "boundary"],
  ["I_FFI_BOUNDARY_EVIDENCE", "boundary"],
  ["W_DEPRECATED_DYNAMIC_APPLY", "boundary"],
  ["W_DEPRECATED_TRY", "boundary"],
  ["W_IMPLICIT_NIL_BRANCH", "boundary"],
  ["W_MACRO_SCHEMA_DYNAMIC", "boundary"],
  ["W_OPEN_FAMILY", "boundary"],
  ["W_RUNTIME_TYPE_PREDICATE", "boundary"],
  ["W_SCHEMA_DYNAMIC", "boundary"],

  // effect
  ["E_ASYNC_INVOCATION_REQUIRES_AWAIT", "effect"],
  ["E_DBG_IN_ENTRY", "effect"],
  ["E_EFFECT", "effect"],
  ["E_GLOBAL_STATE_POLICY", "effect"],
  ["E_IO_FEATURE_REQUIRED", "effect"],
  ["E_MACRO_IMPURE_EFFECT", "effect"],
  ["E_STATE_FEATURE_REQUIRED", "effect"],
  ["E_TODO", "effect"],
  ["E_TODO_ARGS", "effect"],
  ["W_DBG_IN_ENTRY", "effect"],
  ["W_GLOBAL_STATE_POLICY", "effect"],
  ["W_IO_FEATURE_REQUIRED", "effect"],
  ["W_MACRO_IMPURE_READ_FILE", "effect"],
  ["W_STATE_FEATURE_REQUIRED", "effect"],

  // syntax
  ["E_DEFINITION_ROOT_INVALID", "syntax"],
  ["E_DEFN_ARGS_NOT_SYMBOLS", "syntax"],
  ["E_DEFN_HEADER", "syntax"],
  ["E_DEFWASM_IMPORT_ARGS", "syntax"],
  ["E_IF_ARITY", "syntax"],
  ["E_LET_BINDING_SHAPE", "syntax"],
  ["E_RECORD_LITERAL_ENTRY", "syntax"],
  ["E_RETIRED_METHOD", "syntax"],
  ["E_SOURCE_PARSE", "syntax"],
  ["E_TYPE_EXPR_SYNTAX", "syntax"],

  // backend
  ["E_JS_FFI_NATIVE_UNSUPPORTED", "backend"],
  ["E_JS_FFI_TARGET_MISMATCH", "backend"],
  ["E_MODULE_TARGET_INCOMPATIBLE", "backend"],
  ["E_OPAQUE_COMPONENT_HANDLE_CONSTRUCTION", "backend"],

  // cli
  ["E_INVALID_DEFINITION_ID", "cli"],
  ["E_WORKFLOW_OUTPUT", "cli"],
  ["I_DIAGNOSTICS_TRUNCATED", "cli"],
  ["I_DOC_INDEX_UNAVAILABLE", "cli"],
  ["I_SOURCE_BODY_UNAVAILABLE", "cli"],
  ["W_DEPENDENCY_ANALYSIS_FAILED", "cli"],
  ["W_STATIC_METADATA_UNAVAILABLE", "cli"],
]);

// Prefix rules evaluated in order when a code has no exact override.
const prefixCategoryRules = [
  // backend
  [/^E_(?:COMPONENT|FFI_IR|WASI|WASM|NATIVE_TYPED_IR)_/, "backend"],
  [/^E_NATIVE_TYPED_IR$/, "backend"],

  // boundary
  [/^[EWIP]_DYNAMIC_/, "boundary"],
  [/^[EW]_JS_(?:FFI|CAST)_/, "boundary"],
  [/^E_ANY_/, "boundary"],
  [/^E_(?:DECODE|DECODER|ENCODE|ENCODER)_/, "boundary"],
  [/^[EW]_NIL_/, "boundary"],

  // effect
  [/^E_MACRO_CAPABILITY_/, "effect"],
  [/^E_INCLUDE_/, "effect"],

  // syntax
  [/^[EW]_LEGACY_/, "syntax"],
  [/^E_REMOVED_/, "syntax"],
  [/^W_DEPRECATED_/, "syntax"],
  [/^E_HINT_FN_/, "syntax"],
  [/^E_MACRO_(?:EXPANSION|INPUT)_/, "syntax"],
  [/^E_SYNTAX(?:_|$)/, "syntax"],

  // cli
  [/^E_(?:CONFIG|PREFLIGHT|PUBLIC_CHECK|QUERY)_/, "cli"],
  [/^[EW]_VERIFY_/, "cli"],
  [/^W_SCAFFOLD_/, "cli"],

  // type
  [/^E_(?:AMBIGUOUS|ASSERT|CALL|ENUM|FN|IMPL|MATCH|METHOD|NOMINAL_ENUM|PROC|RECUR|STRUCT|TRAIT|TYPE|UNION|UNKNOWN|WITH_TYPE_SLOT)_/, "type"],
  [/^W_TYPE_(?:AT|COVERAGE)_/, "type"],
];

function classifyCode(code) {
  const exact = exactCategories.get(code);
  if (exact) return exact;
  for (const [pattern, category] of prefixCategoryRules) {
    if (pattern.test(code)) return category;
  }
  return null;
}

const uncategorized = [];
const staleExactOverrides = [];
const byCategory = new Map(categories.map(([id]) => [id, []]));

for (const [code, category] of exactCategories.entries()) {
  if (!validCategoryIds.has(category)) {
    throw new Error(`Invalid category "${category}" for exact override "${code}"`);
  }
  if (!codes.has(code)) {
    staleExactOverrides.push(code);
  }
}

for (const [code, files] of [...codes.entries()].sort(([a], [b]) => a.localeCompare(b))) {
  const category = classifyCode(code);
  if (!category || !validCategoryIds.has(category)) {
    uncategorized.push(code);
    continue;
  }
  byCategory.get(category).push([code, files]);
}

if (uncategorized.length > 0) {
  console.error(
    `Uncategorized diagnostic code(s) (${uncategorized.length}); map each to one of [${[...validCategoryIds].join(", ")}] in scripts/diagnostic-codes.mjs:\n  ${uncategorized.join("\n  ")}`,
  );
  process.exit(1);
}

if (staleExactOverrides.length > 0) {
  console.error(
    `Stale diagnostic code override(s) in scripts/diagnostic-codes.mjs (${staleExactOverrides.length}); remove dead entries:\n  ${staleExactOverrides.join("\n  ")}`,
  );
  process.exit(1);
}

const lines = [
  "<!-- Generated by scripts/diagnostic-codes.mjs; run `yarn generate-diagnostic-codes` after adding or removing a code. -->",
  "# 诊断编码索引",
  "",
  `源码中共有 **${codes.size}** 个诊断编码，按 **${categories.length}** 个正交分类组织（#3425、#3426）。前缀表示通道（#2698）：`,
  "",
  "| 前缀 | 含义 |",
  "| --- | --- |",
  ...channels.map(([prefix, meaning]) => `| \`${prefix}\` | ${meaning} |`),
  "",
  "同名的 `E_` / `W_` 成对编码表示同一检查在不同策略下的两种结果（例如 feature policy 为 `:error` 与 `:warn`）。消息正文在源码中，本表按分类列出编码及其所在生产源文件，方便按领域与编码检索。",
  "",
  "## 分类总览",
  "",
  "| 分类 | 职责范围 | 合计 | `E_` | `W_` | `I_` | `P_` |",
  "| --- | --- | ---: | ---: | ---: | ---: | ---: |",
];

let totalE = 0;
let totalW = 0;
let totalI = 0;
let totalP = 0;
for (const [category, description] of categories) {
  const entries = byCategory.get(category);
  const countE = entries.filter(([code]) => code.startsWith("E_")).length;
  const countW = entries.filter(([code]) => code.startsWith("W_")).length;
  const countI = entries.filter(([code]) => code.startsWith("I_")).length;
  const countP = entries.filter(([code]) => code.startsWith("P_")).length;
  totalE += countE;
  totalW += countW;
  totalI += countI;
  totalP += countP;
  lines.push(
    `| [\`${category}\`](#${category}) | ${description} | ${entries.length} | ${countE} | ${countW} | ${countI} | ${countP} |`,
  );
}
lines.push(`| **合计** | | **${codes.size}** | **${totalE}** | **${totalW}** | **${totalI}** | **${totalP}** |`);

for (const [category, description] of categories) {
  const entries = byCategory.get(category);
  lines.push(
    "",
    `<a id="${category}"></a>`,
    `## \`${category}\`（${entries.length}）`,
    "",
    description,
    "",
    "| 编码 | 通道 | 源文件 |",
    "| --- | --- | --- |",
  );
  for (const [code, files] of entries) {
    const channel = code.slice(0, 2);
    lines.push(`| \`${code}\` | \`${channel}\` | ${[...files].sort().map((file) => `\`${file}\``).join("<br>")} |`);
  }
}
const output = `${lines.join("\n")}\n`;

if (mode === "--write") {
  writeFileSync(outputPath, output);
  console.log(`wrote ${relative(repository, outputPath)} (${codes.size} codes across ${categories.length} categories)`);
} else {
  let current = "";
  try {
    current = readFileSync(outputPath, "utf8");
  } catch {
    // treated as out of date below
  }
  if (current.replace(/\r\n/g, "\n") !== output) {
    console.error(
      "docs/diagnostic-codes.md is out of date with the diagnostic codes in src/; run `yarn generate-diagnostic-codes` and commit the result",
    );
    process.exit(1);
  }
  console.log(`docs/diagnostic-codes.md matches src/ (${codes.size} codes across ${categories.length} categories)`);
}
