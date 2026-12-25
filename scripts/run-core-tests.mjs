#!/usr/bin/env node
// Replay definition-attached `:tests` of a Snapshot (default: the bundled
// core) on native, generated JS and WASM (plus an opt-in WASI 0.3 command),
// from temporary Snapshots. Every selected test runs on every backend unless
// scripts/core-tests-exclusions.cirru names it (or one of its tags) for that
// backend with a reason.
//
// Usage:
//   node scripts/run-core-tests.mjs [--backend native,js,wasm[,wasi]] [--tag t]...
//     [--exclude-tag t]... [--name test-name] [--target ns|ns/def|test-id]...
//     [--exclusions file] [--snapshot file] [--entry name] [--report-unexpected-pass] [--support-matrix file]
//     [--results-json file]
//   node scripts/run-core-tests.mjs --list file
//
// `--list` runs each non-comment line of the file as a shell command, in order, and
// stops at the first failure (see scripts/core-test-runs.txt).
//
// Native is the reference: the println trace of each test on the other
// backends must match its native trace. A run that selects zero tests fails.

import { execFileSync, spawnSync } from "node:child_process";
import { existsSync, mkdirSync, readdirSync, readFileSync, renameSync, unlinkSync, writeFileSync } from "node:fs";
import { copyFile, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { parse as parseCirru } from "@cirru/parser.ts";
import { writeCirruCode } from "@cirru/writer.ts";
import { hasNativeParity, markerProtocolError, parseBackendSelection, parseMarkers, parseWasmDiagnosticTable, prepareReplayProject, replayFailureCause, replayRevision } from "./core-test-protocol.mjs";

// `wasi` (a WASI 0.3 command run by $WASMTIME_CLI) is opt-in via --backend.
const BACKENDS = ["native", "js", "wasm", "wasi"];
const DEFAULT_BACKENDS = ["native", "js", "wasm"];

const parseArgs = (argv) => {
  const options = {
    backends: [...DEFAULT_BACKENDS], tags: [], excludeTags: [], names: [], targets: [],
    snapshot: "crates/calcit-core/cirru/calcit-core.cirru", entry: undefined, exclusions: "scripts/core-tests-exclusions.cirru",
    supportMatrix: "docs/installation/wasm-support.md",
    reportUnexpectedPass: false, resultsJson: undefined,
    perceus: false,
    legacyWasm: false,
    explicitPerceus: false,
    explicitLegacyWasm: false,
  };
  for (let i = 0; i < argv.length; i++) {
    const flag = argv[i];
    const value = () => {
      if (i + 1 >= argv.length) throw new Error(`${flag} expects a value`);
      return argv[++i];
    };
    switch (flag) {
      case "--backend": options.backends = parseBackendSelection(value(), BACKENDS); break;
      case "--tag": options.tags.push(value()); break;
      case "--exclude-tag": options.excludeTags.push(value()); break;
      case "--name": options.names.push(value()); break;
      case "--target": options.targets.push(value()); break;
      case "--snapshot": options.snapshot = value(); break;
      case "--entry": options.entry = value(); break;
      case "--exclusions": options.exclusions = value(); break;
      case "--support-matrix": options.supportMatrix = value(); break;
      case "--report-unexpected-pass": options.reportUnexpectedPass = true; break;
      case "--results-json": options.resultsJson = value(); break;
      case "--perceus": options.explicitPerceus = true; break;
      default: throw new Error(`unknown argument: ${flag}`);
    }
  }
  options.perceus = options.explicitPerceus || process.env.CALCIT_WASM_PERCEUS === "1";
  for (const backend of options.backends) {
    if (!BACKENDS.includes(backend)) throw new Error(`unknown backend: ${backend}`);
  }
  // Removing an exclusion requires a successful native reference, even for a narrowed run.
  if (options.reportUnexpectedPass && !options.backends.includes("native")) options.backends.unshift("native");
  if (options.backends.includes("wasi") && !process.env.WASMTIME_CLI) {
    throw new Error("--backend wasi needs WASMTIME_CLI pointing at a Wasmtime executable");
  }
  return options;
};

const readRunList = (file) => readFileSync(file, "utf8").split("\n")
  .map((line) => line.trim()).filter((line) => line && !line.startsWith("#"));
if (process.argv[2] === "--list") {
  if (process.argv.length !== 4) throw new Error("--list expects exactly one file and no other arguments");
  for (const command of readRunList(process.argv[3])) {
    console.log(`$ ${command}`);
    const result = spawnSync("bash", ["-c", command], { stdio: "inherit" });
    if (result.status !== 0) process.exit(result.status ?? 1);
  }
  process.exit(0);
}
const options = parseArgs(process.argv.slice(2));
const binary = resolve(process.env.CALCIT_BIN ?? "target/debug/calcit");
// Replayed tests are fixture programs, including core tests the project-only
// proof audit never sees in place, so they run like `--no-proof-audit`.
process.env.CALCIT_PROOF_AUDIT ??= "0";
const execOptions = { encoding: "utf8", stdio: "pipe", timeout: 300000, maxBuffer: 256 * 1024 * 1024 };
// Preserve the selected entry's target, modules, slots and feature policy in
// every source query, temporary mutation and backend compilation.
const entryArgs = options.entry === undefined ? [] : ["--entry", options.entry];
const run = (...args) => execFileSync(binary, [...entryArgs, ...args], execOptions);
const attempt = (...args) => spawnSync(binary, [...entryArgs, ...args], execOptions);
const corePath = resolve(options.snapshot);

const ednTags = (value) => (value?.__edn_set ?? []).map((tag) => tag.__edn_tag ?? tag);
const parseExpectTrap = (value) => {
  if (value === undefined || value === null || value === false) return undefined;
  if (value === true) return "";
  if (typeof value === "string") return value;
  throw new Error(`Invalid TestEntry :expect-trap value: ${JSON.stringify(value)}`);
};
const stripNs = (name) => name.replace(/^'/, "");

// --- selection -------------------------------------------------------------

const source = JSON.parse(run("cirru", "parse-edn", "--file", corePath));
if (typeof source[":package"] !== "string" || source[":package"].length === 0) throw new Error("Snapshot package is required for replay ownership");
const REPLAY_NS = `${source[":package"]}.core-test-replay`;
const allTests = [];
for (const [nsKey, file] of Object.entries(source[":files"])) {
  const ns = stripNs(nsKey);
  for (const [defKey, entry] of Object.entries(file.defs ?? {})) {
    const def = stripNs(defKey);
    for (const test of entry.tests ?? []) {
      allTests.push({
        id: `${ns}/${def}#${test.name}`, ns, def, name: test.name,
        tags: ednTags(test.tags), code: test.code.__edn_quote,
        expectTrap: parseExpectTrap(test["expect-trap"]),
      });
    }
  }
}

const selected = allTests.filter((test) =>
  options.tags.every((tag) => test.tags.includes(tag))
  && !options.excludeTags.some((tag) => test.tags.includes(tag))
  && (options.names.length === 0 || options.names.includes(test.name))
  && (options.targets.length === 0 || options.targets.some((target) =>
    target === test.ns || target === `${test.ns}/${test.def}` || target === test.id)));
if (selected.length === 0) {
  console.error("No definition tests matched the selection; refusing to report an empty pass.");
  process.exit(1);
}
// The `calcit test` synthetic name keeps core-only test permissions intact.
selected.forEach((test, index) => {
  test.index = index;
  test.fn = `&calcit:test:${index}`;
  test.jsName = `_$n_calcit_$o_test_$o_${index}`;
});

// --- exclusions ------------------------------------------------------------

// Intentional WASM open-`Dynamic` boxed-value ABI tests inside
// `tests/fixtures/wasm-enum-definition.cirru` (scoped to this fixture because
// multiple fixture snapshots share the generic `app.main` namespace).
const WASM_ENUM_DEF_JS_EXCLUSIONS = new Set([
  "app.main/Change#compare-independent-constructions",
  "app.main/Change#recover-open-number",
  "app.main/Change#nominal-and-empty-branches",
  "app.main/Change#match-known-map-operations",
  "app.main/Change#reads-payload-from-mixed-match-results",
  "app.main/Change#update-open-number",
  "app.main/Measurement#read-open-field-values",
  "app.main/Pair#changing-payload-keeps-definition",
  "app.main/advance#named-fold",
  "app.main/apply-changes#tail-replaces-entire-map",
  "app.main/apply-changes#preserves-empty-and-replaced-map-fields",
  "app.main/apply-changes#consecutive-mixed-replacements",
  "app.main/apply-many#replaces-and-preserves-scalars-across-empty-and-nonempty",
  "app.main/choose#same-shape-different-definitions",
  "app.main/collect-score-ops#preserves-change-payloads-through-conditional-append",
  "app.main/concat-single-boxed-nil?#preserves-boxed-slot-storage",
  "app.main/finish-operation#destruct-mixed-variants-dispatches-second",
  "app.main/finish-operation#returns-map-on-terminal-branch",
  "app.main/finish-operation#returns-value-after-recur",
  "app.main/finish-operation#indexed-constructor-keeps-payload",
  "app.main/finish-operation#destruct-preserves-common-constructor",
  "app.main/indexed-value#caller-adds-payload",
  "app.main/indexed-value#caller-rejects-false",
  "app.main/indexed-value#list-roundtrip",
  "app.main/indexed-value#recursive-roundtrip",
  "app.main/indexed-value#recursive-value-can-change-kind",
  "app.main/indexed-value#recursive-list-replaces-boxed-field",
  "app.main/indexed-value#widening-preserves-returned-number",
  "app.main/indexed-value#option-roundtrip",
  "app.main/indexed-value#map-roundtrip",
  "app.main/indexed-value#match-joins-boxed-and-raw",
  "app.main/indexed-value#heterogeneous-map-roundtrip",
  "app.main/indexed-value#compare-returned-scalar-by-kind",
  "app.main/indexed-value#identical-reads-open-scalar-by-kind",
  "app.main/indexed-value#merge-open-map-values-in-both-orders",
  "app.main/indexed-value#open-map-update-preserves-values",
  "app.main/maybe-map#generic-payload-retains-map-key",
  "app.main/maybe-map#distinct-call-sites-retain-their-own-payloads",
  "app.main/missing-at?#missing-is-distinct-from-zero-false-and-unit",
  "app.main/mutual-boxed-a#mutual-boxed-dynamic",
  "app.main/number-changes#applies-computed-replacement-or-empty-list",
  "app.main/number-changes#collects-nominal-results",
  "app.main/number-changes#concatenated-replacements",
  "app.main/number-changes#reads-each-variant",
  "app.main/number-changes#matches-aggregate-payloads-by-variant",
  "app.main/number-changes#checked-arithmetic-on-lookup",
  "app.main/number-changes#matches-transformed-operation",
  "app.main/number-changes#disjoint-common-rows",
  "app.main/open-boxed-containers-parity#boxed-cross-tier",
  "app.main/parameters#closed-payload-crosses-call",
  "app.main/parameters#fold-preserves-number-fields",
  "app.main/parameters#immediate-call-layout",
  "app.main/parameters#projects-compact-booleans",
  "app.main/parameters#open-nominal-slot-keeps-scalar-values",
  "app.main/payload#anonymous-parameters",
  "app.main/probe-nested-paths#portable-nested-path-ops",
  "app.main/scalar-change?#retains-live-operation-through-type-of-predicate",
  "app.main/switch-list#rebound-list-dispatch",
  "app.main/walk#preserves-scalar-and-boxed-distinction",
  "app.main/walk-descend#descends-closed-and-open-instances",
  "app.main/walk-open#switches-open-value-across-mutual-recursion",
  "app.main/zero-after-step?#same-loop-payload",
]);
const exclusionData = JSON.parse(run("cirru", "parse-edn", "--file", resolve(options.exclusions)));
const exclusionProblems = [];
const isWasmEnumDefinitionFixture = corePath.endsWith("wasm-enum-definition.cirru");
if (isWasmEnumDefinitionFixture) {
  for (const id of WASM_ENUM_DEF_JS_EXCLUSIONS) {
    if (!allTests.some((test) => test.id === id)) {
      exclusionProblems.push(`js ${id}: no such test in wasm-enum-definition.cirru (stale exclusion)`);
    }
  }
}
const jsStaticCoreExclusions = new Map(
  Object.entries(exclusionData[":js"]?.[":tests"] ?? {}).filter(
    ([, reason]) =>
      typeof reason === "string" &&
      (reason.startsWith("unsupported: untyped-dynamic-rejected-by-typed-core-js:") ||
        reason.startsWith("unsupported: CoreLint ")),
  ),
);
const exclusionFor = {};
for (const backend of BACKENDS) {
  const section = exclusionData[`:${backend}`] ?? {};
  const tags = section[":tags"] ?? {};
  const tests = section[":tests"] ?? {};
  for (const [key, reason] of [...Object.entries(tags), ...Object.entries(tests)]) {
    if (typeof reason !== "string" || reason.trim() === "") {
      exclusionProblems.push(`${backend} ${key}: every exclusion needs a non-empty reason`);
    }
  }
  const tagReasons = new Map(Object.entries(tags).map(([tag, reason]) => [tag.replace(/^:/, ""), reason]));
  const testReasons = new Map(Object.entries(tests));
  for (const id of testReasons.keys()) {
    // Entries of namespaces outside this Snapshot belong to another selection.
    const known = Object.hasOwn(source[":files"], `'${id.split("/")[0]}`);
    if (known && !allTests.some((test) => test.id === id)) exclusionProblems.push(`${backend} ${id}: no such test (stale exclusion)`);
  }
  const usesStaticCore = backend === "js" || ((backend === "wasm" || backend === "wasi") && !options.legacyWasm);
  exclusionFor[backend] = (test) => {
    if (usesStaticCore && isWasmEnumDefinitionFixture && WASM_ENUM_DEF_JS_EXCLUSIONS.has(test.id)) {
      return "unsupported: untyped-dynamic-rejected-by-typed-core-js: WASM open Dynamic boxed-value ABI fixture";
    }
    if (testReasons.has(test.id)) return testReasons.get(test.id);
    const tag = test.tags.find((item) => tagReasons.has(item));
    if (tag !== undefined) return `tag :${tag}: ${tagReasons.get(tag)}`;
    if ((backend === "wasm" || backend === "wasi") && !options.legacyWasm && jsStaticCoreExclusions.has(test.id)) {
      return jsStaticCoreExclusions.get(test.id);
    }
    return undefined;
  };
}
// The WASM support matrix documents every unsupported proc and diagnostic code
// that an exclusion reason cites, so the two lists cannot drift apart.
const matrixText = readFileSync(resolve(options.supportMatrix), "utf8");
const matrixCodes = parseWasmDiagnosticTable(matrixText);
const matrixProcs = new Set((/```text wasm-unsupported-procs\n([\s\S]*?)```/.exec(matrixText)?.[1] ?? "")
  .split("\n").map((line) => line.trim()).filter((line) => line !== ""));
for (const backend of ["wasm", "wasi"]) {
  const section = exclusionData[`:${backend}`] ?? {};
  for (const reason of [...Object.values(section[":tags"] ?? {}), ...Object.values(section[":tests"] ?? {})]) {
    if (typeof reason !== "string") continue;
    for (const [, proc] of reason.matchAll(/unsupported proc in WASM: (\S+)/g)) {
      if (!matrixProcs.has(proc)) exclusionProblems.push(`${backend}: \`${proc}\` is cited as unsupported but missing from ${options.supportMatrix}`);
    }
    for (const [code] of reason.matchAll(/E_WASM_[A-Z_]+/g)) {
      if (!matrixCodes.has(code)) exclusionProblems.push(`${backend}: ${code} is cited but missing from the diagnostic table in ${options.supportMatrix}`);
    }
  }
}
if (exclusionProblems.length > 0) {
  console.error(`Invalid exclusion list ${options.exclusions}:\n  ${[...new Set(exclusionProblems)].join("\n  ")}`);
  process.exit(1);
}

// --- temporary Snapshots ---------------------------------------------------

const fixtureRoot = await mkdtemp(join(tmpdir(), "calcit-core-tests-"));
let fixture;
try {
  fixture = await prepareReplayProject({
    root: fixtureRoot, snapshotPath: corePath, snapshot: source,
    entry: options.entry ?? "default", nodeModules: resolve("node_modules"),
    readSnapshot: (path) => JSON.parse(run("cirru", "parse-edn", "--file", path)),
    readModules: (path, entry) => {
      const config = JSON.parse(execFileSync(binary, [path, "config", "show", "--format", "json"], execOptions));
      return config.data.entries.find(candidate => candidate.name === entry)?.modules;
    },
  });
} catch (error) {
  await rm(fixtureRoot, { recursive: true, force: true });
  throw error;
}
let snapshotCounter = 0;

// Replayed tests and the generated main! print markers and may touch Refs,
// so they declare both effects (missing ones fail the check since 0.43, #2726).
const unitSchema = ["quote", ["Fn", ["->", "Unit"], [":features", ":state", ":io"]]];
const namespaceForms = new Map();
const sourceNamespace = (ns) => {
  if (!namespaceForms.has(ns)) namespaceForms.set(ns, parseCirru(run(corePath, "query", "ns", ns, "--format", "cirru"))[0]);
  return structuredClone(namespaceForms.get(ns));
};

// Tests placed outside their owning namespace keep its require rules and refer
// its own definitions (calcit.core is visible everywhere already).
const replayRequires = (tests) => {
  const rules = new Map();
  for (const ns of new Set(tests.map((test) => test.ns))) {
    const file = source[":files"][`'${ns}`];
    for (const item of (file.ns?.code?.__edn_quote ?? []).slice(2)) {
      if (Array.isArray(item) && item[0] === ":require") {
        for (const rule of item.slice(1)) rules.set(JSON.stringify(rule), rule);
      }
    }
    if (ns !== "calcit.core") rules.set(`refer:${ns}`, [ns, ":refer", Object.keys(file.defs ?? {}).map(stripNs)]);
  }
  return [...rules.values()];
};

// Like `calcit test`, each test becomes a definition of its owning namespace,
// so names and namespace-level permissions resolve exactly as in the source.
// One zero-argument function per test keeps every failure attributable.
// Guarded namespace writes add replay definitions in batches without depending
// on a serialized namespace layout. With owner: false, tests live in the replay
// namespace instead (see the WASM runner).
const buildSnapshot = async (tests, { withMain, dispatchByArg = false, markEach = false, head = "defwasm-export", owner = true }) => {
  const snapshot = join(fixture, `replay-${snapshotCounter++}.cirru`);
  await copyFile(corePath, snapshot);
  const home = (test) => owner ? test.ns : REPLAY_NS;
  const operations = [];
  const namespaces = new Map();
  const addDefinition = (ns, name, code) => {
    if (!namespaces.has(ns)) namespaces.set(ns, sourceNamespace(ns));
    const defs = namespaces.get(ns).find((field) => Array.isArray(field) && field[0] === ":defs")?.[1];
    if (!Array.isArray(defs) || defs[0] !== "{}") throw new Error(`Namespace ${ns} has no definition map`);
    defs.push([`'${name}`, ["%{}", "'CodeEntry", [":doc", "|"], [":code", ["quote", code]],
      [":examples", ["[]"]], [":schema", unitSchema]]]);
  };
  if (!owner || withMain || dispatchByArg) {
    const nsCode = owner ? ["ns", REPLAY_NS] : ["ns", REPLAY_NS, [":require", ...replayRequires(tests)]];
    operations.push(["edit", "add-ns", REPLAY_NS, "--input-format", "json-ast", "--code", JSON.stringify(nsCode)]);
    namespaces.set(REPLAY_NS, ["%{}", "'FileEntry", [":defs", ["{}"]],
      [":ns", ["%{}", "'NsEntry", [":doc", "|"], [":code", ["quote", nsCode]]]]]);
  }
  for (const test of tests) {
    const body = markEach
      ? [["println", `|@@core-test:${test.index}`], test.code, ["println", `|@@core-test-end:${test.index}`], "&unit"]
      : [test.code, "&unit"];
    addDefinition(home(test), test.fn, [head, test.fn, [], ...body]);
  }
  let entry = `${home(tests[0])}/${tests[0].fn}`;
  if (dispatchByArg) {
    entry = `${REPLAY_NS}/main!`;
    // Dispatch a single selected test by CLI argument (last element of get-args)
    // so `:expect-trap` tests share one compiled WASI binary.
    const branches = tests.map((test) => [
      ["=", "selected", `|${test.index}`],
      ["do", ["println", `|@@core-test:${test.index}`], [`${home(test)}/${test.fn}`], ["println", `|@@core-test-end:${test.index}`], "&unit"],
    ]);
    const mainBody = [
      "let",
      [["args", ["get-args"]], ["selected", ["&list:nth", "args", ["&-", ["&list:count", "args"], "1"]]]],
      ["cond", ...branches, ["true", ["raise", "|unknown-dispatch-test"]]],
    ];
    addDefinition(REPLAY_NS, "main!", ["defn", "main!", [], mainBody, "&unit"]);
  } else if (withMain) {
    entry = `${REPLAY_NS}/main!`;
    const body = tests.flatMap((test) => [["println", `|@@core-test:${test.index}`],
      [`${home(test)}/${test.fn}`], ["println", `|@@core-test-end:${test.index}`]]);
    addDefinition(REPLAY_NS, "main!", ["defn", "main!", [], ...body, "&unit"]);
  }
  operations.push(["config", "set", "mode", "native", ...entryArgs]);
  const transaction = `${snapshot}.transaction.json`;
  await writeFile(transaction, JSON.stringify(operations));
  const preview = JSON.parse(run(snapshot, "edit", "transaction", "--file", transaction, "--dry-run", "--format", "json"));
  run(snapshot, "edit", "transaction", "--file", transaction, "--expect-revision", replayRevision(preview), "--format", "json");
  let namespaceIndex = 0;
  // `edit ns` owns its atomic write and is not a transaction child command.
  for (const [ns, form] of namespaces) {
    const namespaceFile = `${snapshot}.namespace-${namespaceIndex++}.cirru`;
    await writeFile(namespaceFile, writeCirruCode([form]));
    const args = [snapshot, "edit", "ns", ns, "--file", namespaceFile, "--format", "json"];
    const preview = JSON.parse(run(...args, "--dry-run"));
    run(...args, "--expect-revision", replayRevision(preview));
  }
  return { snapshot, entry: ["--init-fn", entry, "--reload-fn", entry] };
};

const tail = (text, lines = 40) => text.trim().split(/\r?\n/).slice(-lines).join("\n");

const referencesDef = (test, ns, def) => {
  const visit = (node) => Array.isArray(node) ? node.some(visit)
    : node === `${ns}/${def}` || (node === def && (ns === test.ns || ns === "calcit.core"));
  return visit(test.code);
};

// Build the largest passing subset. A rejection that names test definitions
// drops just those; otherwise bisect, so one unsupported test cannot hide the
// result of every other test.
const buildBisect = async (tests, build, rejected) => {
  let pending = tests;
  while (pending.length > 0) {
    const result = await build(pending);
    if (result.ok) return [{ tests: pending, artifact: result.artifact }];
    const cause = replayFailureCause(result.error);
    const named = new Set([...cause.matchAll(/&calcit:test:(\d+)/g)].map((match) => Number(match[1])));
    // A rejected shared definition blames every test that references it directly.
    for (const failedDef of cause.matchAll(/(?:preprocessing failed for |\s+-\s+)([^\s:/]+)\/([^\s:]+):/g)) {
      if (!failedDef[2].startsWith("&calcit:test:")) {
        for (const test of pending) if (referencesDef(test, failedDef[1], failedDef[2])) named.add(test.index);
      }
    }
    const blamed = pending.filter((test) => named.has(test.index));
    if (blamed.length > 0 && blamed.length < pending.length) {
      for (const test of blamed) rejected.set(test.id, result.error);
      pending = pending.filter((test) => !named.has(test.index));
      continue;
    }
    if (pending.length === 1) {
      rejected.set(pending[0].id, result.error);
      return [];
    }
    const middle = Math.ceil(pending.length / 2);
    return [
      ...await buildBisect(pending.slice(0, middle), build, rejected),
      ...await buildBisect(pending.slice(middle), build, rejected),
    ];
  }
  return [];
};

// --- backends --------------------------------------------------------------

const results = new Map(); // id -> { backend -> { status, detail, trace } }
// A native reference trace alone cannot prove the expected evaluation count.
const expectedTraces = new Map([
  ["calcit.core/number?#tag-kind-predicates-evaluate-once", Array(3).fill("proven-tag-value")],
  ["app.wasm-alias/invoke-number-key#known-callback-argument-once", ["known-callback-value"]],
  ["app.wasm-alias/reverse-key#known-target-receiver-once", ["known-sort-receiver"]],
  ["test-traits.main/test-collection-traits#struct-empty-evaluates-receiver-once",
    ["struct-empty-receiver", "struct-empty-receiver"]],
]);
const record = (test, backend, status, detail = "", trace = []) => {
  const expectedTrace = expectedTraces.get(test.id);
  if (status === "pass" && expectedTrace && JSON.stringify(trace) !== JSON.stringify(expectedTrace)) {
    status = "fail";
    detail = `stdout trace mismatch: expected ${JSON.stringify(expectedTrace)}, got ${JSON.stringify(trace)}`;
  }
  if (!results.has(test.id)) results.set(test.id, {});
  results.get(test.id)[backend] = { status, detail, trace };
};

// Native and WASI commands run every test from one entry that prints a marker
// before each test. A failing test stops the process, so the rest rerun after it.
const runMarked = async (backend, tests, { head, compile, execute }) => {
  let pending = tests;
  while (pending.length > 0) {
    const built = await buildSnapshot(pending, { withMain: true, head });
    const compiled = compile(built);
    if (!compiled.ok) {
      // Isolate the definitions the backend rejects; everything else still runs.
      const rejected = new Map();
      const groups = await buildBisect(pending, async (subset) => compile(await buildSnapshot(subset, { withMain: true, head })), rejected);
      if (rejected.size === 0) {
        for (const test of pending) record(test, backend, "compile-error", compiled.error);
        return;
      }
      for (const test of pending) if (rejected.has(test.id)) record(test, backend, "compile-error", rejected.get(test.id));
      pending = groups.flatMap((group) => group.tests);
      continue;
    }
    const output = execute(built, compiled);
    const { traces, last, events } = parseMarkers(output.stdout ?? "");
    const protocolError = markerProtocolError(events, pending, output.status === 0);
    if (protocolError) {
      for (const test of pending) record(test, backend, "fail", protocolError, traces.get(test.index) ?? []);
      return;
    }
    if (output.status === 0) {
      for (const test of pending) record(test, backend, "pass", "", traces.get(test.index) ?? []);
      return;
    }
    const failedIndex = pending.findIndex((test) => test.index === last);
    if (failedIndex < 0) {
      for (const test of pending) record(test, backend, "fail", tail(`${output.stdout}\n${output.stderr}`));
      return;
    }
    for (const test of pending.slice(0, failedIndex)) record(test, backend, "pass", "", traces.get(test.index) ?? []);
    const failed = pending[failedIndex];
    record(failed, backend, "fail", tail(output.stderr ?? ""), traces.get(failed.index) ?? []);
    pending = pending.slice(failedIndex + 1);
  }
};

const expectTrapSuffix = (expected) => expected ? ` containing ${JSON.stringify(expected)}` : "";

const runNative = async (tests) => {
  const normalTests = tests.filter((test) => test.expectTrap === undefined);
  const trapTests = tests.filter((test) => test.expectTrap !== undefined);
  if (normalTests.length > 0) {
    await runMarked("native", normalTests, {
      head: "defwasm-export",
      // Preprocessing is lazy at runtime; a check-only pass attributes rejections.
      compile: ({ snapshot, entry }) => {
        const check = attempt(snapshot, ...entry, "--check-only");
        return check.status === 0 ? { ok: true } : { ok: false, error: tail(`${check.stdout}\n${check.stderr}`) };
      },
      execute: ({ snapshot, entry }) => attempt(snapshot, ...entry),
    });
  }
  if (trapTests.length > 0) {
    const rejected = new Map();
    const groups = await buildBisect(trapTests, async (subset) => {
      const built = await buildSnapshot(subset, { withMain: true, markEach: true, head: "defwasm-export" });
      const check = attempt(built.snapshot, ...built.entry, "--check-only");
      return check.status === 0 ? { ok: true, artifact: built } : { ok: false, error: tail(`${check.stdout}\n${check.stderr}`) };
    }, rejected);
    for (const test of trapTests) if (rejected.has(test.id)) record(test, "native", "compile-error", rejected.get(test.id));
    for (const { tests: group, artifact: { snapshot } } of groups) {
      for (const test of group) {
        const entry = `${test.ns}/${test.fn}`;
        const output = attempt(snapshot, "--init-fn", entry, "--reload-fn", entry);
        const stdout = output.stdout ?? "";
        const { traces } = parseMarkers(stdout.replace(/\r?\n$/, ""));
        const trace = traces.get(test.index) ?? [];
        if (output.status === 0) {
          record(test, "native", "fail", `expected runtime trap${expectTrapSuffix(test.expectTrap)}, but test returned normally`, trace);
        } else {
          const combined = `${output.stderr ?? ""}\n${stdout}`;
          if (test.expectTrap === "" || combined.includes(test.expectTrap)) {
            record(test, "native", "pass", "", trace);
          } else {
            record(test, "native", "fail", `expected runtime trap${expectTrapSuffix(test.expectTrap)}, got:\n${tail(output.stderr ?? "")}`, trace);
          }
        }
      }
    }
  }
};

let wasiIndex = 0;
// A WASI 0.3 command owns its entry export, so tests are plain functions here.
const runWasi = async (tests) => {
  const normalTests = tests.filter((test) => test.expectTrap === undefined);
  const trapTests = tests.filter((test) => test.expectTrap !== undefined);
  const compileWasi = ({ snapshot, entry }) => {
    const output = join(fixture, `wasi-${wasiIndex++}`);
    const wasiCmd = ["wasi"];
    const emitted = attempt(...wasiCmd, snapshot, ...entry, "--emit-path", output);
    return emitted.status === 0 ? { ok: true, output, artifact: output } : { ok: false, error: tail(`${emitted.stdout}\n${emitted.stderr}`) };
  };
  const executeWasi = (output, extraArgs = []) => spawnSync(process.env.WASMTIME_CLI, [
    "run", "-S", "p3", "-W", "component-model-async-stackful=y",
    "-W", "component-model-more-async-builtins=y",
    "--dir", "tests/fixtures::tests/fixtures",
    join(output, "program.wasm"),
    ...extraArgs,
  ], execOptions);
  if (normalTests.length > 0) {
    await runMarked("wasi", normalTests, {
      head: "defn",
      compile: compileWasi,
      execute: (_built, { output }) => executeWasi(output),
    });
  }
  if (trapTests.length > 0) {
    const rejected = new Map();
    const groups = await buildBisect(trapTests, async (subset) => {
      const built = await buildSnapshot(subset, { dispatchByArg: true, head: "defn" });
      return compileWasi(built);
    }, rejected);
    for (const test of trapTests) if (rejected.has(test.id)) record(test, "wasi", "compile-error", rejected.get(test.id));
    for (const { tests: group, artifact: outputDir } of groups) {
      for (const test of group) {
        const output = executeWasi(outputDir, [String(test.index)]);
        const { traces, events } = parseMarkers((output.stdout ?? "").replace(/\r?\n$/, ""));
        const trace = traces.get(test.index) ?? [];
        const started = events.length >= 1 && events[0][0] === "start" && events[0][1] === test.index;
        const ended = events.some(([kind, idx]) => kind === "end" && idx === test.index);
        if (output.status === 0 || ended) {
          record(test, "wasi", "fail", `expected runtime trap${expectTrapSuffix(test.expectTrap)}, but test returned normally`, trace);
        } else if (!started) {
          record(test, "wasi", "fail", `WASI process exited before entering test:\n${tail(`${output.stdout}\n${output.stderr}`)}`, trace);
        } else {
          record(test, "wasi", "pass", "", trace);
        }
      }
    }
  }
};

const runJs = async (tests) => {
  const rejected = new Map();
  let buildIndex = 0;
  const groups = await buildBisect(tests, async (subset) => {
    // Reference every selected test before codegen, including tests outside the
    // first namespace. Otherwise an uncompiled test can masquerade as a missing
    // JS module/export instead of retaining its original compiler diagnostic.
    const { snapshot, entry } = await buildSnapshot(subset, { withMain: true });
    const output = join(fixture, `js-${buildIndex++}`);
    const emitted = attempt(snapshot, ...entry, "--emit-path", output, "js");
    return emitted.status === 0 ? { ok: true, artifact: output } : { ok: false, error: tail(`${emitted.stdout}\n${emitted.stderr}`) };
  }, rejected);
  for (const test of tests) if (rejected.has(test.id)) record(test, "js", "compile-error", rejected.get(test.id));
  // Node is a file-capable JS host; browser hosts inject nothing (see ts-src).
  const previousInjections = globalThis.__calcit_injections__;
  globalThis.__calcit_injections__ = {
    exists: (path) => existsSync(path),
    read_file: (path) => readFileSync(path, "utf8"),
    write_file: (path, content) => writeFileSync(path, content, "utf8"),
    read_bytes: (path) => new Uint8Array(readFileSync(path)),
    write_bytes: (path, bytes) => writeFileSync(path, bytes),
    create_dir_all: (path) => { if (path !== "") mkdirSync(path, { recursive: true }); },
    remove_file: (path) => unlinkSync(path),
    rename: (from, to) => renameSync(from, to),
    read_dir: (path, recursive) => readdirSync(path, { recursive: recursive === true }).map((item) => join(path, item)),
  };
  try {
    await runJsGroups(groups);
  } finally {
    if (previousInjections === undefined) delete globalThis.__calcit_injections__;
    else globalThis.__calcit_injections__ = previousInjections;
  }
};

const runJsGroups = async (groups) => {
  for (const { tests: group, artifact } of groups) {
    const modules = new Map();
    for (const ns of new Set(group.map((test) => test.ns))) {
      modules.set(ns, await import(pathToFileURL(join(artifact, `${ns}.mjs`)).href));
    }
    for (const test of group) {
      const compiled = modules.get(test.ns);
      const trace = [];
      const stderr = [];
      const original = { log: console.log, error: console.error, warn: console.warn };
      console.log = (...values) => trace.push(values.join(" "));
      // assert= reports Left/Right through eprintln; keep it for the report.
      console.error = console.warn = (...values) => stderr.push(values.join(" "));
      try {
        compiled[test.jsName]();
        Object.assign(console, original);
        if (test.expectTrap !== undefined) {
          record(test, "js", "fail", `expected runtime trap${expectTrapSuffix(test.expectTrap)}, but test returned normally`, trace);
        } else {
          record(test, "js", "pass", "", trace);
        }
      } catch (error) {
        Object.assign(console, original);
        const message = String(error?.stack ?? error).split("\n").slice(0, 3);
        const fullError = [...stderr.filter((line) => line.trim() !== ""), String(error?.message ?? error), String(error?.stack ?? "")].join("\n");
        if (test.expectTrap !== undefined) {
          if (test.expectTrap === "" || fullError.includes(test.expectTrap)) {
            record(test, "js", "pass", "", trace);
          } else {
            record(test, "js", "fail", `expected runtime trap${expectTrapSuffix(test.expectTrap)}, got:\n${message.join("\n")}`, trace);
          }
        } else {
          record(test, "js", "fail", [...stderr.filter((line) => line.trim() !== ""), ...message].join("\n"), trace);
        }
      }
    }
  }
};

const runWasm = async (tests) => {
  const rejected = new Map();
  let buildIndex = 0;
  const groups = await buildBisect(tests, async (subset) => {
    // `calcit wasm` preprocesses and exports every definition of the entry
    // namespace, which in calcit.core includes syntax placeholders; replay from
    // a separate namespace, as user code calls core.
    const { snapshot, entry } = await buildSnapshot(subset, { withMain: false, owner: false });
    const output = join(fixture, `wasm-${buildIndex++}`);
    const wasmCmd = ["wasm"];
    const emitted = attempt(...wasmCmd, snapshot, ...entry, "--emit-path", output);
    if (emitted.status !== 0) return { ok: false, error: tail(`${emitted.stdout}\n${emitted.stderr}`) };
    // Codegen success is not enough: the engine must also accept the module.
    try {
      const module = new WebAssembly.Module(await readFile(join(output, "program.wasm")));
      // Unsupported dependencies compile to trapping stubs; keep them so a
      // runtime trap can be attributed in the report.
      const traps = new Map([...`${emitted.stdout}\n${emitted.stderr}`
        .matchAll(/trapping unsupported dependency ([^\s:]+)\/([^\s:]+): (.*)/g)]
        .map((match) => [`${match[1]}/${match[2]}`, match[3].trim()]));
      return { ok: true, artifact: { module, traps } };
    } catch (error) {
      return { ok: false, error: `invalid WASM module: ${error.message}` };
    }
  }, rejected);
  for (const test of tests) if (rejected.has(test.id)) record(test, "wasm", "compile-error", rejected.get(test.id));
  for (const { tests: group, artifact } of groups) {
    const { module, traps } = artifact;
    const isPerceus = WebAssembly.Module.exports(module).some((item) => item.name === "__perceus_live_allocs");
    const trapsReached = (test) => [...traps.entries()]
      .filter(([id]) => { const [ns, def] = id.split("/"); return referencesDef(test, ns, def); })
      .map(([id, reason]) => `trapping stub ${id}: ${reason}`);
    let trace = [];
    let instance;
    const HEAP_MAGIC = 0xca1c17a9 | 0;
    // log_value receives any f64; only tagged heap strings decode as text.
    const readValue = (value) => {
      const memory = new DataView(instance.exports.memory.buffer);
      if (isPerceus) {
        if (Number.isInteger(value) && value >= 16 && value + 12 <= memory.byteLength) {
          const descId = memory.getInt32(value + 4, true) & 0xffff;
          if (descId === 1) {
            const length = memory.getInt32(value + 8, true);
            if (length >= 0 && value + 12 + length <= memory.byteLength) {
              return new TextDecoder().decode(new Uint8Array(memory.buffer, value + 12, length));
            }
          }
        }
        return String(value);
      }
      const stringTag = instance.exports.__string_tag?.value;
      if (Number.isInteger(value) && value >= 8 && value + 8 <= memory.byteLength
        && memory.getInt32(value - 8, true) === HEAP_MAGIC
        && (stringTag === undefined || memory.getInt32(value - 4, true) === stringTag)) {
        const length = memory.getFloat64(value, true);
        if (Number.isSafeInteger(length) && length >= 0 && value + 8 + length <= memory.byteLength) {
          return new TextDecoder().decode(new Uint8Array(memory.buffer, value + 8, length));
        }
      }
      return String(value);
    };
    const imports = {};
    for (const { module: namespace, name, kind } of WebAssembly.Module.imports(module)) {
      if (kind !== "function") throw new Error(`unexpected WASM import kind: ${namespace}.${name} ${kind}`);
      (imports[namespace] ??= {})[name] = () => { throw new Error(`unexpected host call: ${namespace}.${name}`); };
    }
    if (imports.math) for (const name of Object.keys(imports.math)) if (typeof Math[name] === "function") imports.math[name] = Math[name];
    let stderrTrace = [];
    if (imports.io?.log_str) imports.io.log_str = (ptr) => { trace.push(readValue(ptr)); return 0; };
    if (imports.io?.log_value) imports.io.log_value = (value) => { trace.push(readValue(value)); return 0; };
    if (imports.io?.log_line) imports.io.log_line = (channel, ptr) => {
      const line = readValue(ptr);
      if (channel === 2) stderrTrace.push(line);
      else if (channel === 1) trace.push(line);
      else throw new Error(`invalid WASM log channel: ${channel}`);
      return 0;
    };
    instance = new WebAssembly.Instance(module, imports);
    for (const test of group) {
      trace = [];
      stderrTrace = [];
      try {
        instance.exports[test.fn]();
        if (test.expectTrap !== undefined) {
          record(test, "wasm", "fail", `expected runtime trap${expectTrapSuffix(test.expectTrap)}, but test returned normally`, trace);
          continue;
        }
        const expectedStdout = {
          "registered-stdout-returns-unit": ["", "", "unit-stdout", "unit-echo"],
          "registered-log-preserves-zero-bool-and-tag-formatting": ["0 false :unit-log-tag"],
          "registered-log-preserves-nil-arguments": [" unit-log-nil-middle "],
          "registered-log-callback-returns-unit": ["callback-a", "callback-b"],
          "registered-log-arguments-evaluate-once-in-order": [
            "log-first-argument",
            "log-second-argument",
            "first second",
          ],
        }[test.name] ?? null;
        if (expectedStdout !== null && JSON.stringify(trace) !== JSON.stringify(expectedStdout)) {
          record(test, "wasm", "fail", `stdout trace mismatch: expected ${JSON.stringify(expectedStdout)}, got ${JSON.stringify(trace)}`, trace);
          continue;
        }
        const expectedStderr = test.name === "registered-stderr-returns-unit" ? ["", "unit-stderr"] : [];
        if (JSON.stringify(stderrTrace) !== JSON.stringify(expectedStderr)) {
          record(test, "wasm", "fail", `stderr trace mismatch: expected ${JSON.stringify(expectedStderr)}, got ${JSON.stringify(stderrTrace)}`, trace);
        } else {
          record(test, "wasm", "pass", "", trace);
        }
      } catch (error) {
        if (test.expectTrap !== undefined) {
          const errorMessage = String(error?.message ?? error);
          const stubs = trapsReached(test);
          if (errorMessage.startsWith("unexpected host call:")) {
            record(test, "wasm", "fail", errorMessage, trace);
          } else if (stubs.length > 0) {
            record(test, "wasm", "fail", `trapped via unsupported stub instead of runtime error:\n${stubs.join("\n")}`, trace);
          } else {
            record(test, "wasm", "pass", "", trace);
          }
        } else {
          const message = String(error?.stack ?? error).split("\n").slice(0, 2);
          record(test, "wasm", "fail", [...stderrTrace.filter((line) => line.trim() !== ""), ...trace, ...message, ...trapsReached(test)].join("\n"), trace);
        }
        // A trap may leave the shared instance inconsistent; continue on a fresh one.
        instance = new WebAssembly.Instance(module, imports);
      }
    }
  }
};

const runners = { native: runNative, js: runJs, wasm: runWasm, wasi: runWasi };

// --- run and report --------------------------------------------------------

const excluded = Object.fromEntries(BACKENDS.map((backend) => [backend, []]));
try {
  for (const backend of options.backends) {
    const included = [];
    for (const test of selected) {
      const reason = exclusionFor[backend](test);
      if (reason === undefined) included.push(test);
      else {
        excluded[backend].push(test);
        if (options.reportUnexpectedPass) included.push(test);
      }
    }
    const started = Date.now();
    if (included.length > 0) await runners[backend](included);
    console.log(`${backend}: ran ${included.length} tests in ${((Date.now() - started) / 1000).toFixed(1)}s`);
  }
} finally {
  await rm(fixtureRoot, { recursive: true, force: true });
}

// Per-test, per-backend status and trace for tools that judge results themselves.
if (options.resultsJson) {
  await writeFile(options.resultsJson, JSON.stringify(Object.fromEntries(results), null, 1));
}

const failures = [];
const unexpectedPasses = [];
for (const test of selected) {
  const byBackend = results.get(test.id) ?? {};
  const native = byBackend.native;
  for (const backend of options.backends) {
    const outcome = byBackend[backend];
    if (!outcome) continue;
    const reason = exclusionFor[backend](test);
    if (reason !== undefined) {
      if (options.reportUnexpectedPass && hasNativeParity(outcome, native, backend)) {
        unexpectedPasses.push(`${backend} ${test.id} (${reason})`);
      }
      continue;
    }
    if (outcome.status !== "pass") {
      failures.push({ test, backend, kind: outcome.status, expected: "pass", actual: outcome.detail });
    } else if (backend !== "native" && native?.status === "pass"
      && JSON.stringify(outcome.trace) !== JSON.stringify(native.trace)) {
      failures.push({
        test, backend, kind: "trace-mismatch",
        expected: JSON.stringify(native.trace), actual: JSON.stringify(outcome.trace),
      });
    }
  }
}

console.log(`Selected ${selected.length} of ${allTests.length} definition tests from ${options.snapshot}`);
for (const backend of options.backends) {
  const ran = [...results.values()].filter((item) => item[backend]).length;
  const passed = [...results.values()].filter((item) => item[backend]?.status === "pass").length;
  console.log(`  ${backend}: ${passed}/${ran} passed, ${excluded[backend].length} excluded`);
}
if (unexpectedPasses.length > 0) {
  console.log(`Excluded tests that now pass (${unexpectedPasses.length}); consider removing them from the list:`);
  for (const line of unexpectedPasses) console.log(`  ${line}`);
}
if (failures.length > 0) {
  console.error(`\n${failures.length} failure(s):`);
  for (const { test, backend, kind, expected, actual } of failures) {
    console.error(`\n- ${test.id} [${backend}] ${kind}`);
    console.error(`  expected: ${expected}`);
    console.error(`  actual:   ${actual.split("\n").join("\n            ")}`);
    const others = options.backends.filter((other) => other !== backend)
      .map((other) => `${other}=${results.get(test.id)?.[other]?.status ?? "excluded"}`);
    if (others.length > 0) console.error(`  other backends: ${others.join(", ")}`);
  }
  process.exit(1);
}
console.log("All non-excluded definition tests passed on every requested backend.");
