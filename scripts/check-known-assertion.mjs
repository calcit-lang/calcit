import assert from "node:assert/strict";
import { execFile, execFileSync, spawn, spawnSync } from "node:child_process";
import { copyFile, mkdtemp, readFile, readdir, rm, symlink, writeFile } from "node:fs/promises";
import { availableParallelism, tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const binary = resolve(process.env.CALCIT_BIN ?? "target/debug/calcit");
const project = await mkdtemp(join(tmpdir(), "calcit-known-assertion-"));
const snapshot = join(project, "calcit.cirru");
const options = { encoding: "utf8", stdio: "pipe", timeout: 180000, maxBuffer: 16 * 1024 * 1024 };
const run = (...args) => execFileSync(binary, [snapshot, ...args], options);
// Like spawnSync, but lets independent CLI runs over an unchanged snapshot proceed in parallel.
const spawnAsync = (command, args, customOptions = options) => new Promise((done) => {
  execFile(command, args, customOptions, (error, stdout, stderr) => {
    const exited = error === null || typeof error.code === "number";
    done({ status: error === null ? 0 : exited ? error.code : null, stdout, stderr, error: exited ? undefined : error });
  });
});

// Bounded parallel map so independent read-only CLI checks finish faster without oversubscribing CPU.
async function mapLimit(items, limit, fn) {
  const results = new Array(items.length);
  let next = 0;
  await Promise.all(Array.from({ length: Math.min(limit, items.length) }, async () => {
    while (next < items.length) {
      const idx = next++;
      results[idx] = await fn(items[idx], idx);
    }
  }));
  return results;
}

const runAsync = async (...args) => {
  const result = await spawnAsync(binary, [snapshot, ...args]);
  if (result.error) throw result.error;
  assert.equal(result.status, 0, `${args.join(" ")}\n${result.stdout}\n${result.stderr}`);
  return result.stdout;
};

const runCoreTests = (args, extraEnv = {}, extraOpts = {}) =>
  execFileSync(process.execPath, ["scripts/run-core-tests.mjs", ...args], {
    ...options,
    ...extraOpts,
    env: { ...process.env, CALCIT_BIN: binary, ...extraEnv },
  });

const runCoreTestsAsync = async (args, extraEnv = {}) => {
  const result = await spawnAsync(process.execPath, ["scripts/run-core-tests.mjs", ...args], {
    ...options,
    env: { ...process.env, CALCIT_BIN: binary, ...extraEnv },
  });
  if (result.error) throw result.error;
  assert.equal(result.status, 0, `run-core-tests ${args.join(" ")}\n${result.stdout}\n${result.stderr}`);
  return result.stdout;
};

const calcitPackageTemplate = `{}\n  :about "|temporary test snapshot"\n  :package |calcit\n  :entries $ {} $ :default\n    {} (:description |) (:init-fn 'calcit.core/main!) (:mode :native) (:reload-fn 'calcit.core/main!)\n      :feature-policy $ {}\n      :modules $ []\n      :type-slots $ {}\n  :files $ {}\n`;
const writeCalcitPackageBase = (dest) => writeFile(dest, calcitPackageTemplate, "utf8");

// Apply multiple `edit` operations in a single atomic CLI invocation instead of N cold starts.
const runEditsTransaction = (edits, targetSnapshot = snapshot) =>
  execFileSync(binary, [targetSnapshot, "edit", "transaction", "--code", JSON.stringify(edits), "--format", "json"], options);

async function assertFixClean(ns, defs, rules, format = "json") {
  const pairs = defs.flatMap(def => rules.map(rule => [def, rule]));
  await mapLimit(pairs, 4, async ([def, rule]) => {
    const stdout = await runAsync("fix", "--rule", rule, "--ns", ns, "--def", def, "--format", format);
    if (format === "json") {
      assert.deepEqual(JSON.parse(stdout).diagnostics, [], `${ns}/${def}: ${rule}`);
    }
  });
}

async function assertFixRejected({ ns, def, rule, diagnostic, format = "json", label = `${ns}/${def}`, snap = snapshot }) {
  const result = await spawnAsync(binary, [snap, "fix", "--rule", rule, "--ns", ns, "--def", def, "--format", format]);
  if (result.error) throw result.error;
  assert.equal(result.status, 1, `${label}\n${result.stdout}\n${result.stderr}`);
  assert.match(`${result.stdout}\n${result.stderr}`, diagnostic, `${label}: missing expected diagnostic`);
  return result;
}

// Run independent rejection checks across multiple CLI modes in parallel over an unchanged snapshot.
async function assertModesRejected({
  snap = snapshot,
  modes,
  baseArgs = [],
  emitPrefix,
  label,
  diagnostic,
  requireJsArtifact = false,
  checkArtifacts = true,
  extraCheck,
  checkedOptions = options,
}) {
  const original = await readFile(snap);
  await Promise.all(modes.map(async (mode, idx) => {
    const modeTag = mode.join("-") || "native";
    const output = join(project, `${emitPrefix}-${idx}-${modeTag}`);
    const result = await spawnAsync(binary, [snap, ...baseArgs, "--emit-path", output, ...mode], checkedOptions);
    if (result.error) throw result.error;
    assert.equal(result.status, 1, `${label} ${mode.join(" ")}\n${result.stdout}\n${result.stderr}`);
    const isJs = mode.includes("js");
    const detail = isJs
      ? await readFile(join(output, "calcit.build-errors.mjs"), "utf8").catch(() => `${result.stdout}\n${result.stderr}`)
      : `${result.stdout}\n${result.stderr}`;
    assert.match(detail, diagnostic, `${label} ${mode.join(" ")}: missing diagnostic`);
    if (checkArtifacts) {
      await assertRejectedArtifacts(output, `${label} ${mode.join(" ")}`, diagnostic, requireJsArtifact && isJs);
    }
    if (extraCheck) await extraCheck({ mode, output, result, detail });
  }));
  assert.deepEqual(await readFile(snap), original);
}

// Runs each selected part in its own process and temporary project, at most `jobs` at a time,
// and reports each failed part with its output.
async function runParts(selected, count, jobs) {
  const script = fileURLToPath(import.meta.url);
  const runPart = (index) => new Promise((done) => {
    const started = Date.now();
    const child = spawn(process.execPath, [script], {
      env: { ...process.env, CALCIT_KNOWN_ASSERTION_PART: String(index) },
      stdio: ["ignore", "pipe", "pipe"],
    });
    let output = "";
    child.stdout.on("data", (chunk) => (output += chunk));
    child.stderr.on("data", (chunk) => (output += chunk));
    child.on("close", (status, signal) => done({ index, status, signal, output, seconds: ((Date.now() - started) / 1000).toFixed(1) }));
  });
  const queue = [...selected];
  const results = [];
  await Promise.all(Array.from({ length: Math.min(jobs, queue.length) }, async () => {
    while (queue.length > 0) results.push(await runPart(queue.shift()));
  }));
  results.sort((a, b) => a.index - b.index);
  const failures = [];
  for (const { index, status, signal, output, seconds } of results) {
    process.stdout.write(output);
    const label = `known-assertion part ${index + 1}/${count}`;
    if (status === 0) console.log(`${label} passed in ${seconds}s`);
    else failures.push(`${label} failed (${signal ?? `exit ${status}`}) after ${seconds}s`);
  }
  if (failures.length > 0) throw new Error(failures.join("\n"));
}

async function assertRejectedArtifacts(output, label, diagnostic, requireDiagnosticArtifact = false) {
  const artifacts = await readdir(output).catch(error => {
    if (error.code !== "ENOENT") throw error;
    return [];
  });
  assert.deepEqual(artifacts.filter(file => file !== "calcit.build-errors.mjs"), [],
    `${label}: rejected preprocessing must not emit application or WASM artifacts`);
  if (requireDiagnosticArtifact) {
    assert.ok(artifacts.includes("calcit.build-errors.mjs"),
      `${label}: JS rejection must emit calcit.build-errors.mjs`);
  }
  if (artifacts.includes("calcit.build-errors.mjs")) {
    assert.match(await readFile(join(output, "calcit.build-errors.mjs"), "utf8"), diagnostic);
  }
}

try {
  // The calcit.assert-evidence checks extend one copy of calcit.core step by step and run as
  // several parts. Each later part first replays the persistent edits of the earlier ones
  // (replayEvidence), so it starts from the snapshot state that one sequential run reaches.
  const setBody = trees => run("edit", "def", "calcit.assert-evidence/run-tests", "--overwrite",
    "--input-format", "json-ast", "--code", JSON.stringify(["defwasm-export", "run-tests", [], ...trees, "1"]));
  const runEdits = edits => runEditsTransaction(edits);
  // Only replay the already-supported scalar subset in core WASM; its imports reject host calls.
  const evidenceScalarImports = async (scalar, skipSetBody = false) => {
    if (!skipSetBody) setBody(scalar.map(test => test.code));
    run("wasm", "--emit-path", project);
    const module = new WebAssembly.Module(await readFile(join(project, "program.wasm")));
    const imports = {};
    for (const item of WebAssembly.Module.imports(module)) {
      assert.equal(item.kind, "function");
      (imports[item.module] ??= {})[item.name] = () => { throw new Error(`Unexpected host call: ${item.name}`); };
    }
    const wasm = new WebAssembly.Instance(module, imports);
    assert.equal(wasm.exports["run-tests"](), 1);
    return imports;
  };
  const placeholderFormatEdits = [
    ["edit", "add-ns", "calcit.placeholder-helper"],
    ["edit", "def", "calcit.placeholder-helper/format-value", "--input-format", "cirru", "--code",
      "quote $ defn format-value () $ format-to-lisp 42"],
    ["edit", "schema", "calcit.placeholder-helper/format-value", "--input-format", "cirru", "--code",
      "quote $ Fn (-> String)"],
    ["edit", "add-import", "calcit.assert-evidence", "--input-format", "cirru", "--code",
      "quote $ calcit.placeholder-helper :refer $ format-value"],
  ];
  const placeholderDoEdits = [
    ["edit", "def", "calcit.placeholder-helper/do", "--input-format", "cirru", "--code",
      "quote $ defn do () 42"],
    ["edit", "schema", "calcit.placeholder-helper/do", "--input-format", "cirru", "--code",
      "quote $ Fn (-> Number)"],
    ["edit", "add-import", "calcit.assert-evidence", "--overwrite", "--input-format", "cirru", "--code",
      "quote $ calcit.placeholder-helper :as helper"],
    ["edit", "add-test", "calcit.assert-evidence/run-tests", "keeps-imported-named-function-value", "--tags", "unit",
      "--input-format", "cirru", "--code", "quote $ assert= 42 $ let ((callback helper/do)) (callback)"],
  ];
  const storedQuoteEdits = [
    ["edit", "def", "calcit.placeholder-helper/stored-quote", "--input-format", "cirru", "--code",
      "quote $ def stored-quote $ quote $ + 1 2"],
  ];
  const callValueEdits = [
    ["edit", "add-ns", "calcit.call-values"],
    ["edit", "def", "calcit.call-values/site", "--input-format", "cirru", "--code",
      "quote $ def site $ {} (:storage-key |proto-shuangpin)"],
    ["edit", "schema", "calcit.call-values/site", "--input-format", "cirru", "--code",
      "quote $ Map Tag String"],
    ["edit", "def", "calcit.call-values/consume-callback", "--input-format", "cirru", "--code",
      "quote $ defn consume-callback (callback) (callback 1)"],
    ["edit", "schema", "calcit.call-values/consume-callback", "--input-format", "cirru", "--code",
      "quote $ Fn (Fn Number (-> Number)) (-> Number)"],
    ["edit", "add-import", "calcit.assert-evidence", "--input-format", "cirru", "--code",
      "quote $ calcit.call-values :as config"],
    ["edit", "add-test", "calcit.assert-evidence/run-tests", "reads-imported-map", "--tags", "unit",
      "--input-format", "cirru", "--code", "quote $ assert= |proto-shuangpin $ (get config/site :storage-key) .unwrap"],
  ];
  const nominalWriteEdits = [
    ["edit", "def", "calcit.assert-evidence/WriteState", "--input-format", "cirru", "--code",
      "quote $ defstruct WriteState (:count Number) (:label String)"],
    ["edit", "def", "calcit.assert-evidence/write-count", "--input-format", "cirru", "--code",
      "quote $ defn write-count (state incoming) (state .assoc :count incoming)"],
    ["edit", "schema", "calcit.assert-evidence/write-count", "--input-format", "cirru", "--code",
      "quote $ Fn WriteState Number (-> WriteState)"],
    ["edit", "add-test", "calcit.assert-evidence/write-count", "nominal-method-write", "--tags", "nominal-write",
      "--input-format", "cirru", "--code",
      "quote $ let ((original $ WriteState :count 1 :label |kept) (updated $ write-count original 2)) (assert= 1 $ :count original) (assert= 2 $ :count updated) (assert= |kept $ :label updated) (assert |updated-keeps-WriteState-definition $ = (Option :some WriteState) $ &struct:definition updated)"],
  ];
  // Rebuilds the snapshot state after the scalar WASM replay ("scalar") or after the
  // nominal write checks ("nominal"), returning the values later checks reuse.
  // User-namespace evidence projects use a minimal `:package |calcit` snapshot so the binary
  // reuses its embedded `calcit.core` instead of re-parsing a 2.5 MB copy on every invocation.
  const replayEvidence = async (stage) => {
    const coreFile = "crates/calcit-core/cirru/calcit-core.cirru";
    await writeCalcitPackageBase(snapshot);
    const [assertRes, foldRes] = await Promise.all([
      spawnAsync(binary, [coreFile, "query", "def", "calcit.core/assert-type", "--format", "json"]),
      spawnAsync(binary, [coreFile, "query", "def", "calcit.core/foldl-compare", "--format", "json"]),
    ]);
    assert.equal(assertRes.status, 0, assertRes.stderr);
    assert.equal(foldRes.status, 0, foldRes.stderr);
    const scalar = JSON.parse(assertRes.stdout).data.tests
      .filter(test => test.tags.includes("assert-boundary") && test.tags.includes("assert-scalar-wasm"));
    const stepCode = JSON.parse(foldRes.stdout).data.tests
      .filter(test => test.tags.includes("tail-return-proof") && test.name === "typed-number-exits")[0].code[1][0][1];
    const baseEdits = [
      ["edit", "add-ns", "calcit.assert-evidence"],
      ["edit", "def", "calcit.assert-evidence/run-tests", "--overwrite", "--input-format", "json-ast", "--code",
        JSON.stringify(["defwasm-export", "run-tests", [], ...scalar.map(test => test.code), "1"])],
      ["edit", "schema", "calcit.assert-evidence/run-tests", "--input-format", "cirru", "--code",
        "quote $ Fn (-> Number) (:open :reflect)"],
      ["edit", "def", "calcit.assert-evidence/tail-step", "--input-format", "json-ast", "--code",
        JSON.stringify(["defn", "tail-step", ...stepCode.slice(1)])],
      ["edit", "schema", "calcit.assert-evidence/tail-step", "--input-format", "json-ast", "--code",
        JSON.stringify(stepCode[2][1][0] === "quote" ? stepCode[2][1][1] : stepCode[2][1])],
      ["config", "set", "init-fn", "calcit.assert-evidence/run-tests"],
      ["config", "set", "reload-fn", "calcit.assert-evidence/run-tests"],
    ];
    if (stage === "scalar") {
      runEditsTransaction(baseEdits);
      const imports = await evidenceScalarImports(scalar, true);
      return { scalar, imports };
    }
    assert.equal(stage, "nominal");
    runEditsTransaction([
      ...baseEdits,
      ...placeholderFormatEdits,
      ...placeholderDoEdits,
      ...storedQuoteEdits,
      ...callValueEdits,
      ...nominalWriteEdits,
    ]);
    return { scalar };
  };

  // Independent groups of checks. Each group runs in its own process with its own temporary
  // project, so the whole script takes about as long as its slowest group instead of the sum.
  const parts = [
    async () => {
      // #2351, #2341, #2310, #2121: run independent read-only test-types-inference replays concurrently.
      const predicateResults = join(project, "predicate-evaluation.json");
      const part1ReplaysDone = mapLimit([
        ["--snapshot", "calcit/test-types-inference.cirru", "--target", "test-types-inference.main/test-fn-inference",
          "--tag", "predicate-evaluation", "--backend", "native,js,wasm", "--results-json", predicateResults],
        ["--snapshot", "calcit/test-types-inference.cirru", "--target", "test-types-inference.main/test-fn-inference",
          "--tag", "predicate-errors", "--backend", "native,js"],
        ["--snapshot", "calcit/test-types-inference.cirru", "--target", "test-types-inference.main/test-list-inference",
          "--tag", "fold-method-context", "--backend", "native,js,wasm"],
        ["--snapshot", "calcit/test-types-inference.cirru", "--tag", "list-reverse-index", "--backend", "native,js"],
        ["--snapshot", "calcit/test-types-inference.cirru", "--tag", "list-reverse-index",
          "--name", "typed-number-receiver", "--name", "keeps-number-and-string-element-types", "--backend", "wasm"],
        ["--snapshot", "calcit/test-types-inference.cirru", "--tag", "contextual-map-output", "--backend", "native,js,wasm"],
        ["--snapshot", "calcit/test-types-inference.cirru", "--tag", "loop-empty-accumulator", "--backend", "native,js,wasm"],
      ], 4, args => runCoreTestsAsync(args));
      // The full `.foldl` callback context (2), rigid-fold 4-form (4), `&fn:map`/`&fn:bind`/`&fn:apply`
      // callback relation (12), contextual mapper/loop (5), and `FieldBox` generic struct (4) matrices
      // run in-process in `tests/cli_types/known_assertion_rejections_cli.rs`.
      // Keep one representative 4-backend CLI/artifact smoke check for rigid-fold (#2121/#1553).
      {
        const rigidSnapshot = join(project, "rigid-fold-prefix.cirru");
        await copyFile("calcit/add.cirru", rigidSnapshot);
        const runRigid = (...args) => execFileSync(binary, [rigidSnapshot, ...args], options);
        const rigidTransaction = JSON.stringify([
          ["edit", "def", "app.main/bad-prefix", "--input-format", "cirru", "--code",
            "quote $ defn bad-prefix (xs seed)\n  foldl xs seed $ fn (acc item)\n    , item"],
          ["edit", "schema", "app.main/bad-prefix", "--input-format", "cirru", "--code",
            "quote $ Fn (List Elem) Acc (-> Acc) (:generics Elem Acc)"],
          ["edit", "def", "app.main/run-prefix", "--input-format", "cirru", "--code",
            "quote $ defn run-prefix ()\n  bad-prefix ([] 1 2) |seed"],
          ["edit", "schema", "app.main/run-prefix", "--input-format", "cirru", "--code",
            "quote $ Fn (-> String)"],
        ]);
        const rigidPreview = JSON.parse(runRigid("edit", "transaction", "--code", rigidTransaction, "--dry-run", "--format", "json"));
        runRigid("edit", "transaction", "--code", rigidTransaction,
          "--expect-revision", rigidPreview.scoped_revision, "--format", "edn");
        await assertModesRejected({
          snap: rigidSnapshot,
          modes: [["--check-only"], ["js"], ["wasm"], ["wasi"]],
          baseArgs: ["--init-fn", "app.main/run-prefix", "--reload-fn", "app.main/run-prefix"],
          emitPrefix: "rigid-prefix", label: "rigid-prefix",
          diagnostic: /E_ERASED_GENERIC_RELATION/,
          extraCheck: ({ result }) => {
            assert.match(result.stderr, /app\.main\/bad-prefix/);
            assert.doesNotMatch(result.stderr, /#lexical:|#call-type:/);
          },
        });
      }
      // #2310 & #2319: prove real core callers (`&list:find-last-index`, `&fn:map`) outside the
      // compatibility boundary, plus one representative negative CLI/strict smoke check.
      const reverseSource = "crates/calcit-core/cirru/calcit-core.cirru";
      const reverseOriginal = await readFile(reverseSource);
      const [reverseDefinition, fnMapData] = await Promise.all([
        spawnAsync(binary, [reverseSource, "query", "def", "calcit.core/&list:find-last-index", "--format", "json"]),
        spawnAsync(binary, [reverseSource, "query", "def", "calcit.core/&fn:map", "--format", "json"]),
      ]).then(results => results.map(r => {
        if (r.error) throw r.error;
        assert.equal(r.status, 0, r.stderr);
        return JSON.parse(r.stdout).data;
      }));
      const reverseSnapshot = join(project, "reverse-index-contract.cirru");
      await copyFile("calcit/add.cirru", reverseSnapshot);
      const runReverse = (...args) => execFileSync(binary, [reverseSnapshot, ...args], options);
      const reverseCode = structuredClone(reverseDefinition.code);
      reverseCode[1] = "reverse-index";
      const reverseSchema = ["::", "'Fn", ["{}", ...reverseDefinition.schema.slice(1)
        .filter(field => field[0] !== ":kind")]];
      const fnMapCode = structuredClone(fnMapData.code);
      fnMapCode[1] = "fn-map-copy";
      const fnMapSchema = ["::", "'Fn", ["{}", ...fnMapData.schema.slice(1).filter(field => field[0] !== ":kind")]];
      const reverseOperations = [
        ["edit", "def", "app.main/reverse-index", "--input-format", "json-ast", "--code", JSON.stringify(reverseCode)],
        ["edit", "schema", "app.main/reverse-index", "--input-format", "json-ast", "--code", JSON.stringify(reverseSchema)],
        ["edit", "def", "app.main/fn-map-copy", "--input-format", "json-ast", "--code", JSON.stringify(fnMapCode)],
        ["edit", "schema", "app.main/fn-map-copy", "--input-format", "json-ast", "--code", JSON.stringify(fnMapSchema)],
        ["edit", "def", "app.main/main!", "--overwrite", "--input-format", "cirru", "--code",
          "quote $ defn main! ()\n  assert= (Option :some 2) $ reverse-index ([] 1 2 3) $ fn (value) $ > value 1\n  , &unit"],
        ["edit", "schema", "app.main/main!", "--input-format", "cirru", "--code",
          "quote $ Fn (-> Unit)"],
        ["config", "set", "reload-fn", "app.main/main!"],
      ];
      const reverseTransaction = JSON.stringify(reverseOperations);
      const reversePreview = JSON.parse(runReverse("edit", "transaction", "--code", reverseTransaction,
        "--dry-run", "--format", "json"));
      runReverse("edit", "transaction", "--code", reverseTransaction,
        "--expect-revision", reversePreview.scoped_revision, "--format", "edn");
      const reverseFixture = await readFile(reverseSnapshot);
      await Promise.all([
        ["--check-only", "--all-defs", "--format", "json"],
        ["fix", "--rule", "concrete-return-proof-v1", "--ns", "app.main", "--def", "reverse-index", "--format", "json"],
        ["fix", "--rule", "concrete-return-proof-v1", "--ns", "app.main", "--def", "fn-map-copy", "--format", "json"],
        ["fix", "--workflow", "strict", "--verify", "--format", "json"],
      ].map(async args => {
        const result = await spawnAsync(binary, [reverseSnapshot, ...args]);
        if (result.error) throw result.error;
        assert.equal(result.status, 0, `core caller contract: ${args.join(" ")}\n${result.stdout}\n${result.stderr}`);
        assert.deepEqual(JSON.parse(result.stdout).diagnostics, []);
      }));
      assert.deepEqual(await readFile(reverseSnapshot), reverseFixture);
      assert.deepEqual(await readFile(reverseSource), reverseOriginal);
      // One representative negative CLI/strict smoke for `&fn:map` (`opaque-function`).
      {
        const badCode = structuredClone(fnMapCode);
        const badSchema = structuredClone(fnMapSchema);
        badCode[2] = ["h"];
        badCode[3] = "h";
        badSchema[2].find(field => field[0] === ":args")[1] = ["[]", "'AnyFn"];
        badSchema[2].find(field => field[0] === ":generics")[1] = ["[]", "'A", "'C"];
        badSchema[2].push([":open", ":reflect"]);
        runEditsTransaction([
          ["edit", "def", "app.main/fn-map-copy", "--overwrite", "--input-format", "json-ast", "--code", JSON.stringify(badCode)],
          ["edit", "schema", "app.main/fn-map-copy", "--input-format", "json-ast", "--code", JSON.stringify(badSchema)],
        ], reverseSnapshot);
        const original = await readFile(reverseSnapshot);
        await Promise.all([
          ["--check-only", "--all-defs", "--format", "json"],
          ["fix", "--workflow", "strict", "--verify", "--format", "json"],
        ].map(async args => {
          const result = await spawnAsync(binary, [reverseSnapshot, ...args]);
          if (result.error) throw result.error;
          assert.equal(result.status, 1, `opaque-function: ${args.join(" ")}\n${result.stdout}\n${result.stderr}`);
          const report = JSON.parse(result.stdout);
          if (args.includes("--workflow")) assert.equal(report.data.workflow.status, "failed");
          const diagnostics = [...report.diagnostics, ...(report.data.definitions?.flatMap(d => d.diagnostics) ?? [])];
          assert.ok(diagnostics.some(d => d.code === "E_FN_RETURN_UNPROVEN"), "opaque-function: require E_FN_RETURN_UNPROVEN");
        }));
        assert.deepEqual(await readFile(reverseSnapshot), original);
      }
      // #2121: positive contextual-map-output & FieldBox CLI/strict check + 1 negative smoke.
      const mapperSnapshot = join(project, "contextual-map-output.cirru");
      await copyFile("calcit/add.cirru", mapperSnapshot);
      const runMapper = (...args) => execFileSync(binary, [mapperSnapshot, ...args], options);
      const mapperQueried = await Promise.all([
        ["calcit/test-types-inference.cirru", "test-types-inference.main/map-through-callback", "map-through-callback"],
        ["calcit/test-types-inference.cirru", "test-types-inference.main/map-through-method", "map-through-method"],
        ["crates/calcit-core/cirru/calcit-core.cirru", "calcit.core/&list:apply", "apply-list"],
      ].map(async ([source, definition, target]) => {
        const res = await spawnAsync(binary, [source, "query", "def", definition, "--format", "json"]);
        if (res.error) throw res.error;
        assert.equal(res.status, 0, res.stderr);
        const data = JSON.parse(res.stdout).data;
        const code = structuredClone(data.code);
        code[1] = target;
        const schema = ["::", "'Fn", ["{}", ...data.schema.slice(1).filter(field => field[0] !== ":kind")]];
        return [
          ["edit", "def", `app.main/${target}`, "--input-format", "json-ast", "--code", JSON.stringify(code)],
          ["edit", "schema", `app.main/${target}`, "--input-format", "json-ast", "--code", JSON.stringify(schema)],
        ];
      }));
      const mapperOperations = [
        ...mapperQueried.flat(),
        ["edit", "def", "app.main/FieldBox", "--input-format", "cirru", "--code",
          "quote $ defstruct FieldBox ([] T S) (:items $ quote $ List T) (:seed S)"],
        ["edit", "schema", "app.main/FieldBox", "--input-format", "cirru", "--code", "quote $ :: 'StructDef"],
        ["edit", "def", "app.main/empty-field-box", "--input-format", "cirru", "--code",
          "quote $ defn empty-field-box (seed)\n  FieldBox :items ([]) :seed seed"],
        ["edit", "schema", "app.main/empty-field-box", "--input-format", "cirru", "--code",
          "quote $ Fn S (-> $ app.main/FieldBox T S) (:generics T S)"],
        ["edit", "def", "app.main/main!", "--overwrite", "--input-format", "cirru", "--code", "quote $ defn main! ()\n  , &unit"],
        ["edit", "schema", "app.main/main!", "--input-format", "cirru", "--code", "quote $ Fn (-> Unit)"],
        ["config", "set", "reload-fn", "app.main/main!"],
      ];
      const mapperTransaction = JSON.stringify(mapperOperations);
      const mapperPreview = JSON.parse(runMapper("edit", "transaction", "--code", mapperTransaction, "--dry-run", "--format", "json"));
      runMapper("edit", "transaction", "--code", mapperTransaction, "--expect-revision", mapperPreview.scoped_revision, "--format", "edn");
      const mapperOriginal = await readFile(mapperSnapshot);
      await Promise.all([
        spawnAsync(binary, [mapperSnapshot, "--check-only", "--all-defs"]),
        spawnAsync(binary, [mapperSnapshot, "fix", "--rule", "concrete-return-proof-v1", "--ns", "app.main", "--format", "json"]),
        spawnAsync(binary, [mapperSnapshot, "fix", "--workflow", "strict", "--verify", "--format", "json"]),
      ]).then(([chk, proof, strict]) => {
        for (const r of [chk, proof, strict]) {
          if (r.error) throw r.error;
          assert.equal(r.status, 0, `${r.stdout}\n${r.stderr}`);
        }
        assert.deepEqual(JSON.parse(proof.stdout).diagnostics, []);
        const strictReport = JSON.parse(strict.stdout);
        assert.deepEqual(strictReport.diagnostics, []);
        assert.equal(strictReport.data.workflow.status, "passed");
      });
      assert.deepEqual(await readFile(mapperSnapshot), mapperOriginal);
      // One representative CLI/strict smoke for contextual mapper negative (`wrong-output-owner`).
      runEditsTransaction([
        ["edit", "def", "app.main/wrong-output-owner", "--input-format", "cirru", "--code",
          "quote $ defn wrong-output-owner (xs f)\n  .map xs $ fn (value) $ f value"],
        ["edit", "schema", "app.main/wrong-output-owner", "--input-format", "cirru", "--code",
          "quote $ :: 'Fn $ {} (:generics $ [] 'T 'U) (:args $ [] (:: 'List 'T) (:: 'Fn $ {} (:args $ [] 'T) (:return 'U))) (:return $ :: 'List 'T)"],
      ], mapperSnapshot);
      const mapperNegBefore = await readFile(mapperSnapshot);
      const mapperStrictNeg = await spawnAsync(binary, [mapperSnapshot, "fix", "--workflow", "strict", "--verify", "--format", "json"]);
      if (mapperStrictNeg.error) throw mapperStrictNeg.error;
      assert.notEqual(mapperStrictNeg.status, 0);
      const mapperNegReport = JSON.parse(mapperStrictNeg.stdout);
      assert.equal(mapperNegReport.data.workflow.status, "failed");
      assert.ok(mapperNegReport.diagnostics.some(d => d.code === "E_ERASED_GENERIC_RELATION"));
      assert.deepEqual(await readFile(mapperSnapshot), mapperNegBefore);
      await part1ReplaysDone;
      const predicateTrace = JSON.parse(await readFile(predicateResults, "utf8"));
      const predicateId = "test-types-inference.main/test-fn-inference#type-predicates-evaluate-once-in-order";
      assert.deepEqual(Object.keys(predicateTrace), [predicateId], "the exact attached predicate test must execute");
      for (const backend of ["native", "js", "wasm"]) {
        assert.equal(predicateTrace[predicateId][backend].status, "pass");
        assert.deepEqual(predicateTrace[predicateId][backend].trace,
          ["predicate-number", "predicate-list", "predicate-bool", "predicate-bound"],
          `${backend}: nested type predicates must evaluate each producer once and in order`);
      }
    },
    async () => {
      // Run all independent read-only replays in Part 2 (including collapsed Part 13 callback-arity) concurrently.
      const part2ReplaysDone = Promise.all([
        runCoreTestsAsync(["--snapshot", "calcit/test-types-inference.cirru", "--tag", "empty-field-struct", "--backend", "native,js,wasm"],
          { CALCIT_PROOF_AUDIT: "1" }),
        runCoreTestsAsync(["--snapshot", "calcit/test-enum.cirru", "--backend", "native,js,wasm", "--tag", "nominal-namespace"]),
        runCoreTestsAsync(["--snapshot", "calcit/test-enum.cirru", "--backend", "native,js", "--tag", "local-type-shadow"]),
        runCoreTestsAsync(["--snapshot", "calcit/test-types-inference.cirru",
          "--target", "test-types-inference.main/slice-with-contract",
          "--target", "test-types-inference.main/option-recur-sum",
          "--target", "test-types-inference.main/option-recursive-count",
          "--backend", "native,js,wasm"]),
        runCoreTestsAsync(["--snapshot", "calcit/test-types-inference.cirru",
          "--target", "test-types-inference.main/test-fn-inference", "--tag", "callback-arity",
          "--backend", "native,js"]),
        mapLimit(["render-short-recursive", "read-declared-payload", "unwrap-recursive-envelope", "read-caller-payload",
          "read-local-type", "read-local-shadow", "read-shadowed-local-type"], 4, async definition => {
          const res = await spawnAsync(binary, ["calcit/test-enum.cirru", "fix", "--rule", "concrete-return-proof-v1",
            "--ns", "test-enum.main", "--def", definition, "--format", "edn"]);
          if (res.error) throw res.error;
          assert.equal(res.status, 0, `${definition}\n${res.stdout}\n${res.stderr}`);
        }),
      ]);
      // The full factory-negative (7), nominal/shadow/local-struct (4), sliceable-input (7),
      // and known-callback-arity (11) matrices run in-process in
      // `tests/cli_types/known_assertion_rejections_cli.rs`.
      // Keep one representative CLI/JS/artifact smoke check for each matrix below.
      const factoryNs = "test-types-inference.main";
      const factoryOptions = { ...options, env: { ...process.env, CALCIT_PROOF_AUDIT: "1" } };
      {
        const factorySnapshot = join(project, "factory-existing-alias.cirru");
        await copyFile("calcit/test-types-inference.cirru", factorySnapshot);
        const probe = "return-only-existing-alias-probe!";
        runEditsTransaction([
          ["edit", "def", `${factoryNs}/${probe}`, "--input-format", "cirru", "--code",
            `quote $ defn ${probe} () (let ((box (empty-field-box |seed))) (assert-type box (test-types-inference.main/EmptyFieldBox Number String)) (assert-type box (test-types-inference.main/EmptyFieldBox String String))) &unit`],
          ["edit", "schema", `${factoryNs}/${probe}`, "--input-format", "cirru", "--code", "quote $ Fn (-> Unit)"],
          ["config", "set", "init-fn", `${factoryNs}/${probe}`],
          ["config", "set", "reload-fn", `${factoryNs}/${probe}`],
          ["config", "set", "mode", "js"],
        ], factorySnapshot);
        await assertModesRejected({
          snap: factorySnapshot,
          modes: [["--check-only"], ["js"]],
          emitPrefix: "factory-existing-alias", label: "factory existing-alias",
          diagnostic: /(?=[\s\S]*E_ASSERT_TYPE_MISMATCH)(?=[\s\S]*EmptyFieldBox<:string, :string>)/,
          requireJsArtifact: true, checkedOptions: factoryOptions,
          extraCheck: ({ result }) => {
            assert.match(result.stdout + result.stderr, new RegExp(`${factoryNs}/${probe}`));
          },
        });
      }
      {
        const recursiveSnapshot = join(project, "recursive-nominal.cirru");
        await copyFile("calcit/add.cirru", recursiveSnapshot);
        runEditsTransaction([
          ["edit", "add-ns", "app.declared"],
          ["edit", "add-import", "app.main", "--input-format", "cirru", "--code", "quote $ app.declared :as declared"],
          ["edit", "def", "app.declared/Payload", "--input-format", "cirru", "--code", "quote $ defstruct Payload (:value Number)"],
          ["edit", "def", "app.main/Payload", "--input-format", "cirru", "--code", "quote $ defstruct Payload (:value Number)"],
          ["edit", "def", "app.declared/Envelope", "--input-format", "cirru", "--code", "quote $ defenum Envelope (:record Payload)"],
          ["edit", "def", "app.main/main!", "--overwrite", "--input-format", "cirru", "--code",
            "quote $ defn main! ()\n  declared/Envelope :record $ Payload :value 7"],
          ["edit", "schema", "app.main/main!", "--input-format", "cirru", "--code", "quote $ Fn (-> app.declared/Envelope)"],
          ["config", "set", "reload-fn", "app.main/main!"],
        ], recursiveSnapshot);
        await assertModesRejected({
          snap: recursiveSnapshot,
          modes: [["--check-only", "--all-defs"], [], ["js"]],
          emitPrefix: "recursive-nominal", label: "same-spelled enum payload type",
          diagnostic: /app\.declared\/Payload/, requireJsArtifact: true,
        });
      }
      {
        const sliceSnapshot = join(project, "sliceable-input.cirru");
        await copyFile("calcit/add.cirru", sliceSnapshot);
        runEditsTransaction([
          ["edit", "def", "app.main/main!", "--overwrite", "--input-format", "cirru", "--code",
            "quote $ defn main! ()\n  slice |abcd 0 (Option :some |bad)\n  , &unit"],
          ["edit", "schema", "app.main/main!", "--input-format", "cirru", "--code", "quote $ Fn (-> Unit)"],
          ["config", "set", "reload-fn", "app.main/main!"],
        ], sliceSnapshot);
        await assertModesRejected({
          snap: sliceSnapshot,
          modes: [["--check-only", "--all-defs"], [], ["js"]],
          emitPrefix: "sliceable-wrong-option", label: "sliceable wrong-option",
          diagnostic: /E_CALL_ARGUMENT_(?:MISMATCH|UNPROVEN)|E_(?:LOCAL_FN|FN|PROC|METHOD)_ARG_TYPE_MISMATCH/,
          requireJsArtifact: true,
          extraCheck: ({ result }) => assert.match(result.stdout + result.stderr, /app\.main\/main!/),
        });
      }
      // #2430 (collapsed from former Part 13): one representative 4-backend CLI/strict smoke for callback arity.
      {
        const aritySnapshot = join(project, "callback-arity.cirru");
        await copyFile("tests/fixtures/count-contract.cirru", aritySnapshot);
        runEditsTransaction([
          ["edit", "def", "fix-command.main/onearg", "--overwrite", "--input-format", "cirru", "--code", "quote $ defn onearg (n) (inc n)"],
          ["edit", "schema", "fix-command.main/onearg", "--input-format", "cirru", "--code", "quote $ Fn Number (-> Number)"],
          ["edit", "def", "fix-command.main/invoke", "--overwrite", "--input-format", "cirru", "--code", "quote $ defn invoke (callback) (callback 7 8)"],
          ["edit", "schema", "fix-command.main/invoke", "--input-format", "cirru", "--code", "quote $ Fn (Fn Number (-> Number)) (-> Number)"],
          ["edit", "def", "fix-command.main/main!", "--overwrite", "--input-format", "cirru", "--code",
            "quote $ defn main! () (println |arity-side-effect-must-not-run) (assert= 8 (invoke onearg)) &unit"],
          ["edit", "schema", "fix-command.main/main!", "--input-format", "cirru", "--code", "quote $ Fn (-> Unit) (:features :io)"],
        ], aritySnapshot);
        const [checked, strict] = await Promise.all([
          spawnAsync(binary, [aritySnapshot, "--check-only", "--all-defs", "--format", "json"], factoryOptions),
          spawnAsync(binary, [aritySnapshot, "fix", "--workflow", "strict", "--verify", "--format", "json"], factoryOptions),
        ]);
        if (checked.error) throw checked.error;
        if (strict.error) throw strict.error;
        assert.equal(checked.status, 1, checked.stderr);
        const defEntry = JSON.parse(checked.stdout).data.definitions.find(item => item.definition === "fix-command.main/invoke");
        assert.equal(defEntry.status, "failed");
        const problem = defEntry.diagnostics.find(item => /E_FN_ARG_TYPE_MISMATCH/.test(item.code));
        assert.ok(problem && /expects 1 args, got 2/.test(problem.message) && problem.path.length > 0);
        assert.equal(strict.status, 1, strict.stderr);
        assert.equal(JSON.parse(strict.stdout).data.workflow.status, "failed");
        await assertModesRejected({
          snap: aritySnapshot,
          modes: [[], ["js"], ["wasm"], ["wasi"]],
          emitPrefix: "callback-arity-extra", label: "callback-arity extra",
          diagnostic: /E_FN_ARG_TYPE_MISMATCH/, checkedOptions: factoryOptions,
          extraCheck: ({ detail, result }) => {
            assert.match(detail, /expects 1 args, got 2/);
            assert.doesNotMatch(result.stdout, /^arity-side-effect-must-not-run$/m);
          },
        });
      }
      await part2ReplaysDone;
    },
    async () => {
      // #2190: The full lexical-binder (14), return/bounded (23), struct-origin (2),
      // trait-descriptor (6), and public-return (1) rejection matrices run in-process in
      // `tests/cli_types/known_assertion_rejections_cli.rs`.
      // Keep one representative CLI/JS/artifact smoke check per matrix and run read-only audits concurrently.
      const lexicalReplayDone = runCoreTestsAsync(["--snapshot", "calcit/test-types-inference.cirru",
        "--tag", "lexical-binder", "--backend", "native,js"]);

      // 1. Representative lexical-binder macro smoke (verifying query search coord + strict workflow + JS artifacts).
      {
        const binderSnapshot = join(project, "lexical-binder-macro.cirru");
        await copyFile("calcit/add.cirru", binderSnapshot);
        const runBinder = (...args) => execFileSync(binary, [binderSnapshot, ...args], options);
        runEditsTransaction([
          ["edit", "def", "app.main/make-callback", "--input-format", "cirru", "--code",
            "quote $ defmacro make-callback (captured)\n  quasiquote $ fn (other)\n    hint-fn $ {} (:args $ [] 'T) (:return 'T) (:generics $ [] 'T)\n    , ~captured"],
          ["edit", "def", "app.main/producer", "--input-format", "cirru", "--code",
            "quote $ defn producer (value)\n  let\n      callback $ make-callback value\n    &+ (callback 1) 1"],
          ["edit", "schema", "app.main/producer", "--input-format", "cirru", "--code",
            "quote $ :: 'Fn $ {} (:args $ [] 'T) (:return 'Number) (:generics $ [] 'T)"],
          ["edit", "def", "app.main/main!", "--overwrite", "--input-format", "cirru", "--code",
            "quote $ defn main! () (producer |outer)"],
          ["edit", "schema", "app.main/main!", "--input-format", "cirru", "--code", "quote $ Fn (-> Number)"],
          ["config", "set", "reload-fn", "app.main/main!"],
        ], binderSnapshot);
        const references = JSON.parse(runBinder("query", "search", "value", "--exact", "--filter", "app.main/producer", "--format", "json"));
        const returnLeaves = references.data.definitions[0].matches.filter(match => match.node_kind === "leaf");
        assert.equal(returnLeaves.length, 1);
        const sourceCoord = returnLeaves[0].path.slice("code@".length).split(".").map(Number);
        const original = await readFile(binderSnapshot);
        const strict = await spawnAsync(binary, [binderSnapshot, "fix", "--workflow", "strict", "--verify", "--format", "json"]);
        if (strict.error) throw strict.error;
        assert.equal(strict.status, 1, strict.stderr);
        const diagnostics = JSON.parse(strict.stdout).diagnostics.filter(item => item.code === "E_ERASED_GENERIC_RELATION");
        assert.ok(diagnostics.length > 0);
        for (const diagnostic of diagnostics) {
          assert.deepEqual(diagnostic.location, { ns: "app.main", def: "producer", coord: sourceCoord });
        }
        await assertModesRejected({
          snap: binderSnapshot, modes: [["--check-only", "--all-defs"], [], ["js"]],
          emitPrefix: "lexical-binder-macro", label: "lexical macro smoke",
          diagnostic: /E_ERASED_GENERIC_RELATION/, requireJsArtifact: true,
          extraCheck: ({ result }) => assert.doesNotMatch(`${result.stdout}\n${result.stderr}`, /#lexical:|#call-type:/),
        });
        assert.deepEqual(await readFile(binderSnapshot), original);
      }

      // 2. Representative bounded-return smoke (`bound-captured-T`).
      {
        const boundedSnap = join(project, "bounded-captured-smoke.cirru");
        await copyFile("calcit/add.cirru", boundedSnap);
        runEditsTransaction([
          ["edit", "def", "app.main/producer", "--input-format", "cirru", "--code",
            "quote $ defn producer (value)\n  let\n      transform $ fn (other)\n        hint-fn $ {} (:args $ [] 'T) (:return 'T) (:generics $ [] 'T) (:where $ {} ('T Sliceable))\n        , value\n    transform |other\n    , &unit"],
          ["edit", "schema", "app.main/producer", "--input-format", "cirru", "--code",
            "quote $ Fn T (-> Unit) (:generics T) (:where $ T Sliceable)"],
          ["edit", "def", "app.main/main!", "--overwrite", "--input-format", "cirru", "--code",
            "quote $ defn main! ()\n  producer |outer\n  , &unit"],
          ["edit", "schema", "app.main/main!", "--input-format", "cirru", "--code", "quote $ Fn (-> Unit)"],
          ["config", "set", "reload-fn", "app.main/main!"],
        ], boundedSnap);
        await assertModesRejected({
          snap: boundedSnap, modes: [["--check-only", "--all-defs"], ["js"]],
          emitPrefix: "bounded-captured-T", label: "bound-captured-T",
          diagnostic: /E_ERASED_GENERIC_RELATION/, requireJsArtifact: true,
          extraCheck: ({ result }) => assert.doesNotMatch(`${result.stdout}\n${result.stderr}`, /#lexical:|#call-type:/),
        });
      }

      // 3. Representative trait-descriptor smoke (`direct`).
      {
        const descriptorSnapshot = join(project, "trait-descriptor-direct.cirru");
        await copyFile("calcit/add.cirru", descriptorSnapshot);
        runEditsTransaction([
          ["edit", "def", "app.main/Greeting", "--input-format", "cirru", "--code",
            "quote $ deftrait Greeting $ .greeting $ :: 'Fn $ {} (:args $ [] 'Self) (:return 'String)"],
          ["edit", "schema", "app.main/Greeting", "--input-format", "cirru", "--code", "quote 'Trait"],
          ["edit", "def", "app.main/describe", "--input-format", "cirru", "--code", "quote $ defn describe (value)\n  value .greeting"],
          ["edit", "schema", "app.main/describe", "--input-format", "cirru", "--code",
            "quote $ Fn T (-> String) (:generics T) (:where $ T Greeting)"],
          ["edit", "def", "app.main/main!", "--overwrite", "--input-format", "cirru", "--code", "quote $ defn main! ()\n  describe Greeting"],
          ["edit", "schema", "app.main/main!", "--input-format", "cirru", "--code", "quote $ Fn (-> String)"],
          ["config", "set", "reload-fn", "app.main/main!"],
        ], descriptorSnapshot);
        await assertModesRejected({
          snap: descriptorSnapshot, modes: [["--check-only", "--all-defs"], ["js"]],
          emitPrefix: "descriptor-direct", label: "trait descriptor direct",
          diagnostic: /E_GENERIC_WHERE_BOUND_MISMATCH|E_FN_ARG_TYPE_MISMATCH|E_CALL_ARGUMENT_UNPROVEN|unknown method `\.greeting`/,
          requireJsArtifact: true,
          extraCheck: ({ result }) => {
            const details = `${result.stdout}\n${result.stderr}`;
            assert.match(details, /app\.main\/main!/);
            assert.doesNotMatch(details, /cannot resolve impls|#lexical:|#call-type:/);
          },
        });
      }

      // 4. Positive trait capability & bounded-definition audits (read-only checks run concurrently).
      const traitSnapshot = "calcit/test-traits.cirru";
      const traitSource = await readFile(traitSnapshot);
      await mapLimit(["test-traits.main/describe-greeting", "test-traits.main/test-deftrait",
        "test-traits.main/test-debug-trait", "test-traits.main/test-impl-precedence-order",
        "test-traits.main/GreetingImpl", "test-traits.main/LabeledImpl", "test-traits.struct-left/read-origin-point",
        "test-traits.main/retain-trait-metadata"], 4, async target => {
        const [namespace, name] = target.split("/");
        const res = await spawnAsync(binary, [traitSnapshot, "fix", "--rule", "concrete-return-proof-v1",
          "--ns", namespace, "--def", name, "--format", "json"]);
        if (res.error) throw res.error;
        assert.equal(res.status, 0, `${target}\n${res.stdout}\n${res.stderr}`);
        const traitProof = JSON.parse(res.stdout);
        assert.deepEqual(traitProof.diagnostics, [], `${name}: retain declared capabilities and nominal method inputs`);
        assert.equal(traitProof.data.changed, false);
      });
      const [traitReceiverRes, descriptorTypeRes] = await Promise.all([
        spawnAsync(binary, [traitSnapshot, "query", "type-at", "test-traits.main/describe-greeting", "--path", "code@3.1.0", "--format", "json"]),
        spawnAsync(binary, [traitSnapshot, "query", "type-at", "test-traits.main/retain-trait-metadata", "--path", "code@3.2", "--format", "json"]),
      ]);
      const traitReceiver = JSON.parse(traitReceiverRes.stdout).data;
      assert.equal(traitReceiver.inferred_type, "T", "capabilities do not replace caller identity");
      for (const name of [".greeting", ".label"]) {
        const method = traitReceiver.static_methods.find(method => method.name === name);
        assert.equal(method?.status, "proven", `${name}: retain the declared qualified capability`);
        assert.equal(method.return_type, "string");
      }
      const descriptorType = JSON.parse(descriptorTypeRes.stdout);
      assert.deepEqual(descriptorType.diagnostics, []);
      assert.equal(descriptorType.data.inferred_type, "Trait");
      assert.deepEqual(
        (descriptorType.data.static_methods ?? []).map(method => method.name).sort(),
        [".debug", ".eq?", ".hash"],
        "descriptors advertise only core definition methods and do not advertise instance methods",
      );
      assert.deepEqual(await readFile(traitSnapshot), traitSource);

      const boundedSnapshot = "calcit/test-types-inference.cirru";
      const boundedSource = await readFile(boundedSnapshot);
      const boundedDefinitions = ["bounded-identity", "bounded-slice", "bounded-forward", "bounded-local-map",
        "bounded-multiple", "bounded-shadow-capture", "bounded-map",
        "renamed-option-payload", "renamed-captured-option-payload", "renamed-inherited-count",
        "same-named-inherited-count", "crossed-binder-first", "inherited-rest-binders", "renamed-inherited-empty"];
      const boundedResults = await mapLimit(boundedDefinitions, 4, async definition => {
        const [proofRes, queryRes] = await Promise.all([
          spawnAsync(binary, [boundedSnapshot, "fix", "--rule", "concrete-return-proof-v1",
            "--ns", "test-types-inference.main", "--def", definition, "--format", "json"]),
          spawnAsync(binary, [boundedSnapshot, "query", "def",
            `test-types-inference.main/${definition}`, "--format", "json"]),
        ]);
        if (proofRes.error) throw proofRes.error;
        if (queryRes.error) throw queryRes.error;
        assert.equal(proofRes.status, 0, `${definition}\n${proofRes.stderr}`);
        assert.equal(queryRes.status, 0, `${definition}\n${queryRes.stderr}`);
        const proof = JSON.parse(proofRes.stdout);
        assert.deepEqual(proof.diagnostics, [], `${definition}: retain bounded identity in independent proof`);
        assert.equal(proof.data.changed, false);
        const source = JSON.parse(queryRes.stdout).data;
        assert.equal(source.schema.find(field => Array.isArray(field) && field[0] === ":kind")?.[1], ":fn");
        const schema = ["::", ":fn", ["{}", ...source.schema.slice(1).filter(field => field[0] !== ":kind")]];
        return [
          ["edit", "def", `app.main/${definition}`, "--input-format", "json-ast", "--code", JSON.stringify(source.code)],
          ["edit", "schema", `app.main/${definition}`, "--input-format", "json-ast", "--code", JSON.stringify(schema)],
        ];
      });
      assert.deepEqual(await readFile(boundedSnapshot), boundedSource);
      const binderSnapshot = join(project, "bounded-strict.cirru");
      await copyFile("calcit/add.cirru", binderSnapshot);
      const boundedOperations = [
        ...boundedResults.flat(),
        ["edit", "def", "app.main/main!", "--overwrite", "--input-format", "cirru", "--code",
          "quote $ defn main! ()\n  bounded-map $ [] 1 2\n  , &unit"],
        ["edit", "schema", "app.main/main!", "--input-format", "cirru", "--code", "quote $ Fn (-> Unit)"],
        ["config", "set", "reload-fn", "app.main/main!"],
      ];
      runEditsTransaction(boundedOperations, binderSnapshot);
      const boundedBefore = await readFile(binderSnapshot);
      const boundedStrict = JSON.parse(execFileSync(binary, [binderSnapshot, "fix", "--workflow", "strict", "--verify", "--format", "json"], options));
      assert.deepEqual(boundedStrict.diagnostics, []);
      assert.deepEqual(await readFile(binderSnapshot), boundedBefore);
      await lexicalReplayDone;
    },
    async () => {
      // #2077: the shared replay must keep named-entry target boundaries and report
      // a rejected non-first namespace as a compiler error, not a missing export.
      const entrySnapshot = resolve("calcit/test-replay-entry.cirru");
      const entryConfig = () => JSON.parse(execFileSync(binary,
        [entrySnapshot, "query", "config", "--format", "json"], options));
      const originalEntryConfig = entryConfig();
      const browserTest = "app.replay.browser/answer#uses-the-selected-entry-target";
      const nodeTest = "app.replay.node/answer#uses-the-selected-entry-target";
      for (const [name, selection, expectedStatus, backends = "js"] of [
        ["named-node", ["--entry", "node", "--target", "app.replay.node/answer"], 0],
        ["named-node-universal", ["--entry", "node", "--target", "app.replay.browser/answer"], 0, "native,js"],
        ["explicit-browser", ["--entry", "default", "--target", "app.replay.node/answer"], 1],
        ["mixed-default", [], 1],
        ["unknown-entry", ["--entry", "does-not-exist", "--target", "app.replay.browser/answer"], 1],
      ]) {
        const report = join(project, `entry-${name}.json`);
        const result = spawnSync(process.execPath, ["scripts/run-core-tests.mjs",
          "--snapshot", entrySnapshot, "--backend", backends, "--results-json", report, ...selection],
        { ...options, env: { ...process.env, CALCIT_BIN: binary } });
        if (result.error) throw result.error;
        assert.equal(result.status, expectedStatus, `${name}: ${result.stdout}\n${result.stderr}`);
        if (name === "unknown-entry") {
          assert.match(result.stderr, /does-not-exist/);
          assert.doesNotMatch(result.stdout, /All non-excluded definition tests passed/);
          continue;
        }
        const results = JSON.parse(await readFile(report, "utf8"));
        if (name === "named-node") {
          assert.equal(results[nodeTest].js.status, "pass");
          assert.equal(Object.keys(results).length, 1);
        } else if (name === "named-node-universal") {
          assert.equal(results[browserTest].native.status, "pass");
          assert.equal(results[browserTest].js.status, "pass");
          assert.equal(Object.keys(results).length, 1);
        } else {
          assert.equal(results[nodeTest].js.status, "compile-error");
          assert.match(results[nodeTest].js.detail, /E_TARGET_MISMATCH/);
          assert.doesNotMatch(result.stderr, /ERR_MODULE_NOT_FOUND|is not a function/);
          if (name === "mixed-default") assert.equal(results[browserTest].js.status, "pass");
        }
      }
      assert.deepEqual(entryConfig(), originalEntryConfig, "replay must not mutate the source entry configuration");

      // Native handles cannot be fabricated for a successful call: audit real wrapper
      // bodies here, while the HTTP host smoke covers their actual Unit/error behavior.
      const nativeCapabilities = join(project, "native-capability-signatures.cirru");
      await copyFile("tests/fixtures/def-value-schema.cirru", nativeCapabilities);
      const runCapability = (...args) => execFileSync(binary, [nativeCapabilities, ...args], options);
      runCapability("docs", "agents", "--contract");
      const capabilityOperations = [["edit", "add-ns", "app.native-contract"]];
      for (const [name, parameters, body, argTypes, generics] of [
        ["resolve-unit", "response value", ".resolve! response value", "'FfiResponse 'T", true],
        ["reject-unit", "response value", ".reject! response value", "'FfiResponse 'T", true],
        ["cancel-unit", "task", ".cancel! task", "'FfiTask", false],
        ["cancel-reason-unit", "task reason", ".cancel-with! task reason", "'FfiTask 'T", true],
      ]) {
        capabilityOperations.push(
          ["edit", "def", `app.native-contract/${name}`, "--input-format", "cirru", "--code", `quote $ defn ${name} (${parameters}) (${body})`],
          ["edit", "schema", `app.native-contract/${name}`, "--input-format", "cirru", "--code",
            `quote $ :: 'Fn $ {} (:args $ [] ${argTypes}) (:return 'Unit)${generics ? " (:generics $ [] 'T)" : ""}`],
        );
      }
      const capabilityPreview = JSON.parse(runCapability("edit", "transaction", "--code", JSON.stringify(capabilityOperations), "--dry-run", "--format", "json"));
      runCapability("edit", "transaction", "--code", JSON.stringify(capabilityOperations), "--expect-revision", capabilityPreview.scoped_revision, "--format", "json");
      const capabilityProof = JSON.parse(runCapability("fix", "--rule", "concrete-return-proof-v1", "--ns", "app.native-contract", "--format", "json"));
      assert.deepEqual(capabilityProof.diagnostics, [], "native wrapper Unit returns require actual registered intrinsic signatures");
      assert.deepEqual(capabilityProof.data.suggestions, [], "native contracts must not need downstream casts or Unit tails");

      // #2048: constructor arguments, not a return declaration, establish the
      // directory intrinsic's nominal result. Filesystem values live in :tests.
      const directorySnapshot = join(project, "directory-result.cirru");
      await copyFile("calcit/add.cirru", directorySnapshot);
      const runDirectory = (...args) => execFileSync(binary, [directorySnapshot, ...args], options);
      runDirectory("docs", "agents", "--contract");
      const directoryOps = [
        ["config", "set", "reload-fn", "app.main/main!"],
        ["edit", "def", "app.main/main!", "--overwrite", "--input-format", "cirru", "--code",
          "quote $ defn main! () (.read-dir $ fs:path |unused)"],
        ["edit", "schema", "app.main/main!", "--input-format", "cirru", "--code",
          "quote $ Fn (-> (Result (List FsPath) String)) (:features :io)"],
        ["edit", "def", "app.main/NumberPath", "--input-format", "cirru", "--code",
          "quote $ def NumberPath $ defstruct NumberPath (:value Number)"],
        ["edit", "schema", "app.main/NumberPath", "--input-format", "cirru", "--code", "quote 'StructDef"],
        ["edit", "def", "app.main/DirectoryChild", "--input-format", "cirru", "--code",
          "quote $ def DirectoryChild $ defstruct DirectoryChild (:value String)"],
        ["edit", "schema", "app.main/DirectoryChild", "--input-format", "cirru", "--code", "quote 'StructDef"],
      ];
      for (const [name, args, body, types, returned] of [
        ["method", "path", ".read-dir $ fs:path path", "'String", "(:: 'List 'FsPath) 'String"],
        ["typed-receiver", "path", ".read-dir path", "'FsPath", "(:: 'List 'FsPath) 'String"],
        ["direct", "path", "&fs-read-dir Result DirectoryChild path |read-failed", "'String", "(:: 'List 'DirectoryChild) 'String"],
        ["aliased", "path", "let ((result Result) (child DirectoryChild)) (&fs-read-dir result child path |read-failed)", "'String", "(:: 'List 'DirectoryChild) 'String"],
      ]) {
        directoryOps.push(
          ["edit", "def", `app.main/${name}`, "--input-format", "cirru", "--code", `quote $ defn ${name} (${args}) (${body})`],
          ["edit", "schema", `app.main/${name}`, "--input-format", "cirru", "--code",
            `quote $ :: 'Fn $ {} (:args $ [] ${types}) (:return (:: 'Result ${returned})) (:features $ #{} :io)`],
        );
      }
      const directoryPreview = JSON.parse(runDirectory("edit", "transaction", "--code", JSON.stringify(directoryOps), "--dry-run", "--format", "json"));
      runDirectory("edit", "transaction", "--code", JSON.stringify(directoryOps), "--expect-revision", directoryPreview.scoped_revision, "--format", "json");
      const directoryBefore = await readFile(directorySnapshot);
      await Promise.all([
        ...["method", "typed-receiver", "direct", "aliased"].map(async name => {
          const res = await spawnAsync(binary, [directorySnapshot, "fix", "--rule", "concrete-return-proof-v1",
            "--ns", "app.main", "--def", name, "--format", "json"]);
          if (res.error) throw res.error;
          assert.equal(res.status, 0, `${name}\n${res.stdout}\n${res.stderr}`);
          const proof = JSON.parse(res.stdout);
          assert.deepEqual(proof.diagnostics, [], `${name}: infer the actual nominal directory result`);
          assert.deepEqual(proof.data.suggestions, []);
        }),
        (async () => {
          const res = await spawnAsync(binary, [directorySnapshot, "fix", "--workflow", "strict", "--verify", "--format", "json"]);
          if (res.error) throw res.error;
          assert.equal(res.status, 0, `${res.stdout}\n${res.stderr}`);
          const strict = JSON.parse(res.stdout);
          assert.equal(strict.data.workflow.status, "passed");
          assert.deepEqual(strict.diagnostics, [], "whole strict must include the embedded core wrapper");
        })(),
      ]);
      assert.deepEqual(await readFile(directorySnapshot), directoryBefore, "proof must not rewrite consumer source");
      // The full 7-case directory negative matrix runs in-process in
      // `tests/cli_types/known_assertion_rejections_cli.rs`. Keep one CLI `fix --rule` smoke check.
      runEditsTransaction([
        ["edit", "def", "app.main/wrong-element", "--input-format", "cirru", "--code",
          "quote $ defn wrong-element (path) (.read-dir $ fs:path path)"],
        ["edit", "schema", "app.main/wrong-element", "--input-format", "cirru", "--code",
          "quote $ Fn String (-> (Result (List Number) String)) (:features :io)"],
      ], directorySnapshot);
      await assertFixRejected({
        snap: directorySnapshot, ns: "app.main", def: "wrong-element",
        rule: "concrete-return-proof-v1", diagnostic: /E_FN_RETURN_UNPROVEN|E_FN_RETURN_TYPE_MISMATCH/,
        label: "wrong-element",
      });
      execFileSync(binary, ["crates/calcit-core/cirru/calcit-core.cirru", "test", "calcit.core/fs:path", "--tag", "native", "--tag", "file", "--require-match"], options);

      // #2148: the public match keeps both its runtime guard and nominal proof
      // around the selected body; a declared return must not prove an open input.
      const guardedMatch = join(project, "guarded-struct-match.cirru");
      await copyFile("calcit/add.cirru", guardedMatch);
      const runGuardedMatch = (...args) => execFileSync(binary, [guardedMatch, ...args], options);
      const guardedMatchOps = [
        ["config", "set", "reload-fn", "app.main/main!"],
        ["edit", "def", "app.main/GuardedRecord", "--input-format", "cirru", "--code",
          "quote $ defstruct GuardedRecord (:value Number)"],
        ["edit", "schema", "app.main/GuardedRecord", "--input-format", "cirru", "--code", "quote 'StructDef"],
        ["edit", "def", "app.main/read-guarded", "--input-format", "cirru", "--code",
          "quote $ defn read-guarded (value) (struct-match value (GuardedRecord current current) (_ other (raise |Wrong-struct)))"],
        ["edit", "schema", "app.main/read-guarded", "--input-format", "cirru", "--code",
          "quote $ Fn Dynamic (-> app.main/GuardedRecord) (:open :reflect)"],
        ["edit", "def", "app.main/main!", "--overwrite", "--input-format", "cirru", "--code",
          "quote $ defn main! () (let ((original (GuardedRecord :value 7))) (assert= true (identical? original (read-guarded original))) (assert= 7 (:value (read-guarded original))))"],
        ["edit", "schema", "app.main/main!", "--input-format", "cirru", "--code",
          "quote $ Fn (-> Unit)"],
      ];
      const matchPreview = JSON.parse(runGuardedMatch("edit", "transaction", "--code", JSON.stringify(guardedMatchOps), "--dry-run", "--format", "json"));
      runGuardedMatch("edit", "transaction", "--code", JSON.stringify(guardedMatchOps), "--expect-revision", matchPreview.scoped_revision, "--format", "json");
      const matchStrict = JSON.parse(runGuardedMatch("fix", "--workflow", "strict", "--verify", "--format", "json"));
      assert.equal(matchStrict.data.workflow.status, "passed");
      assert.deepEqual(matchStrict.diagnostics, []);
      runGuardedMatch();
      const guardedMatchJs = join(project, "guarded-match-js");
      const guardedJsRejected = spawnSync(binary, [guardedMatch, "--emit-path", guardedMatchJs, "js"], options);
      assert.equal(guardedJsRejected.status, 1, "Typed Core IR JS rejects untyped Dynamic parameters on read-guarded");
      assert.match(guardedJsRejected.stdout + guardedJsRejected.stderr, /app\.main\/read-guarded.*Dynamic/);
      const matchNegativeOps = [["edit", "def", "app.main/read-guarded", "--overwrite", "--input-format", "cirru", "--code",
        "quote $ defn read-guarded (value) (try (struct-match value (GuardedRecord current current) (_ other (raise |Wrong-struct))) (fn (message) &unit)) value"]];
      const negativeMatchPreview = JSON.parse(runGuardedMatch("edit", "transaction", "--code", JSON.stringify(matchNegativeOps), "--dry-run", "--format", "json"));
      runGuardedMatch("edit", "transaction", "--code", JSON.stringify(matchNegativeOps), "--expect-revision", negativeMatchPreview.scoped_revision, "--format", "json");
      const caughtMatch = spawnSync(binary, [guardedMatch, "fix", "--workflow", "strict", "--verify", "--format", "json"], options);
      assert.notEqual(caughtMatch.status, 0, "a caught match cannot validate the original open value after failure");
      assert.match(caughtMatch.stdout + caughtMatch.stderr, /E_FN_RETURN_UNPROVEN/);
      // #2114: constructor identity, not its caller's declaration or element
      // types, proves the opaque result of a non-literal JS array spread.
      execFileSync(process.execPath, ["scripts/run-core-tests.mjs", "--snapshot",
        "tests/fixtures/def-value-schema.cirru", "--tag", "js-array-spread", "--backend", "js"],
      { ...options, stdio: "inherit" });
      const arraySnapshot = join(project, "js-array-spread.cirru");
      await copyFile("calcit/add.cirru", arraySnapshot);
      const arrayRun = (...args) => execFileSync(binary, [arraySnapshot, ...args], options);
      const arraySource = JSON.parse(execFileSync(binary, ["tests/fixtures/def-value-schema.cirru",
        "query", "def", "app.js-spread/make-arrays", "--format", "json"], options)).data;
      const arraySchema = JSON.parse(execFileSync(binary, ["tests/fixtures/def-value-schema.cirru",
        "query", "schema", "app.js-spread/make-arrays", "--format", "json"], options)).data.canonical_schema;
      const arrayOps = [
        ["edit", "add-ns", "app.js-spread"],
        ["edit", "def", "app.js-spread/make-arrays", "--input-format", "json-ast", "--code", JSON.stringify(arraySource.code)],
        ["edit", "schema", "app.js-spread/make-arrays", "--input-format", "cirru", "--code", `quote $ ${arraySchema}`],
        ["edit", "def", "app.main/main!", "--overwrite", "--input-format", "cirru", "--code",
          "quote $ defn main! () (app.js-spread/make-arrays 3) &unit"],
        ["edit", "schema", "app.main/main!", "--input-format", "cirru", "--code",
          "quote $ Fn (-> Unit) (:features :js-ffi)"],
        ["config", "set", "reload-fn", "app.main/main!"],
      ];
      for (const [name, params, types, body] of [
        ["literal", "", "", "calcit.js/js-array & ([] 1 2)"],
        ["open-elements", "values", "(:: 'List 'Dynamic)", "calcit.js/js-array & values"],
        ["prefix", "values", "(:: 'List 'Number)", "calcit.js/js-array |prefix & values"],
        ["explicit-core", "values", "(:: 'List 'Number)", "&call-spread calcit.js/js-array & values"],
        ["aliased-result", "n", "'Number", "let ((result (make-arrays n))) result"],
      ]) {
        arrayOps.push(
          ["edit", "def", `app.js-spread/${name}`, "--input-format", "cirru", "--code", `quote $ defn ${name} (${params}) (${body})`],
          ["edit", "schema", `app.js-spread/${name}`, "--input-format", "cirru", "--code",
            `quote $ :: 'Fn $ {} (:args ([] ${types})) (:return 'JsObject) (:features (#{} :js-ffi))`],
        );
      }
      const arrayPreview = JSON.parse(arrayRun("edit", "transaction", "--code", JSON.stringify(arrayOps), "--dry-run", "--format", "json"));
      arrayRun("edit", "transaction", "--code", JSON.stringify(arrayOps), "--expect-revision", arrayPreview.scoped_revision, "--format", "json");
      const arrayBefore = await readFile(arraySnapshot);
      const arrayProof = JSON.parse(arrayRun("fix", "--rule", "concrete-return-proof-v1", "--ns", "app.js-spread", "--format", "json"));
      assert.deepEqual(arrayProof.diagnostics, []);
      assert.deepEqual(arrayProof.data.suggestions, []);
      const arrayType = JSON.parse(arrayRun("query", "type-at", "app.js-spread/make-arrays", "--path", "code@3", "--format", "json"));
      assert.equal(arrayType.data.inferred_type, "JsObject");
      const arrayVerification = spawnSync(binary, [arraySnapshot, "fix", "--workflow", "strict", "--verify", "--format", "json"], options);
      assert.ifError(arrayVerification.error);
      const arrayStrict = JSON.parse(arrayVerification.stdout);
      assert.equal(arrayVerification.status, 0, JSON.stringify({ diagnostics: arrayStrict.diagnostics,
        preflight: arrayStrict.data.workflow.preflight, verification: arrayStrict.data.workflow.verification.results }));
      assert.equal(arrayStrict.data.workflow.status, "passed");
      assert.deepEqual(await readFile(arraySnapshot), arrayBefore, "array proofs must not rewrite the source");
      // The full 8-case JS array spread rejection matrix runs in-process in
      // `tests/cli_types/known_assertion_rejections_cli.rs`. Keep one CLI `fix --rule` smoke check.
      runEditsTransaction([
        ["edit", "def", "app.js-spread/wrong-result", "--input-format", "cirru", "--code",
          "quote $ defn wrong-result (values) (calcit.js/js-array & values)"],
        ["edit", "schema", "app.js-spread/wrong-result", "--input-format", "cirru", "--code",
          "quote $ Fn (List Number) (-> Number) (:features :js-ffi)"],
      ], arraySnapshot);
      const arrayNegBefore = await readFile(arraySnapshot);
      await assertFixRejected({
        snap: arraySnapshot, ns: "app.js-spread", def: "wrong-result",
        rule: "concrete-return-proof-v1",
        diagnostic: /E_FN_RETURN_UNPROVEN|E_FN_RETURN_TYPE_MISMATCH|E_FN_ARG_TYPE_MISMATCH|E_JS_FFI_FEATURE_REQUIRED|E_CALL_ARGUMENT_UNPROVEN/,
        label: "wrong-result",
      });
      assert.deepEqual(await readFile(arraySnapshot), arrayNegBefore, "wrong-result: a rejected proof must not mutate source");
      // #2053: actual Unit returns, proof, silent output, and host failures agree.
      await copyFile("calcit/add.cirru", snapshot);
      const loggingOps = [
        ["edit", "def", "app.main/log-unit", "--input-format", "cirru", "--code",
          "quote $ defn log-unit (value) (println value)"],
        ["edit", "schema", "app.main/log-unit", "--input-format", "cirru", "--code",
          "quote $ Fn String (-> Unit) (:features :io)"],
        ["edit", "def", "app.main/failing-log", "--input-format", "cirru", "--code",
          "quote $ defn failing-log () (println |must-not-print $ raise |log-argument-failed)"],
        ["edit", "schema", "app.main/failing-log", "--input-format", "cirru", "--code",
          "quote $ Fn (-> Unit) (:features :io)"],
        ["edit", "def", "app.main/main!", "--overwrite", "--input-format", "cirru", "--code",
          "quote $ defn main! () (assert= &unit $ log-unit |unit-stdout-probe) (assert= &unit $ eprintln |unit-stderr-probe) (assert= &unit $ echo |unit-echo-probe) &unit"],
        ["edit", "schema", "app.main/main!", "--input-format", "cirru", "--code",
          "quote $ Fn (-> Unit) (:features :io)"],
        ["config", "set", "reload-fn", "app.main/main!"],
      ];
      const loggingPreview = JSON.parse(run("edit", "transaction", "--code", JSON.stringify(loggingOps), "--dry-run", "--format", "json"));
      run("edit", "transaction", "--code", JSON.stringify(loggingOps), "--expect-revision", loggingPreview.scoped_revision, "--format", "json");
      const loggingBefore = await readFile(snapshot);
      const loggingProof = JSON.parse(run("fix", "--rule", "concrete-return-proof-v1", "--ns", "app.main", "--def", "log-unit", "--format", "json"));
      assert.deepEqual(loggingProof.diagnostics, []);
      run("fix", "--workflow", "strict", "--verify", "--format", "json");
      const nativeLog = spawnSync(binary, [snapshot], options);
      assert.equal(nativeLog.status, 0, `${nativeLog.stdout}\n${nativeLog.stderr}`);
      assert.match(nativeLog.stdout, /^unit-stdout-probe$/m);
      assert.match(nativeLog.stdout, /^unit-echo-probe$/m);
      assert.doesNotMatch(nativeLog.stdout, /^unit-stderr-probe$/m);
      assert.match(nativeLog.stderr, /^unit-stderr-probe$/m);
      const silent = spawnSync(binary, ["crates/calcit-core/cirru/calcit-core.cirru", "test", "calcit.core/dbg",
        "--tag", "log", "--summary-only", "--require-match", "--format", "json"], options);
      assert.equal(silent.status, 0, `${silent.stdout}\n${silent.stderr}`);
      const silentSummary = JSON.parse(silent.stdout);
      assert.equal(silentSummary.failed, 0);
      assert.equal(silentSummary.executed, 7);
      assert.doesNotMatch(silent.stderr, /unit-stderr|log-first-argument|log-second-argument/);
      const nativeFailure = spawnSync(binary, [snapshot, "--init-fn", "app.main/failing-log", "--reload-fn", "app.main/failing-log"], options);
      assert.notEqual(nativeFailure.status, 0);
      assert.match(nativeFailure.stderr, /log-argument-failed/);
      assert.doesNotMatch(nativeFailure.stdout, /^must-not-print$/m);
      const logJsOutput = join(project, "logging-js");
      run("--emit-path", logJsOutput, "js");
      const logJs = await import(pathToFileURL(join(logJsOutput, "app.main.mjs")).href);
      const oldConsole = { log: console.log, error: console.error };
      const hostFailure = new Error("logging-host-failed");
      try {
        console.log = console.error = () => 123;
        assert.equal(logJs.log_unit("discard-host-result"), undefined);
        logJs.main_$x_();
        const unexpectedLog = [];
        console.log = (...values) => unexpectedLog.push(values);
        assert.throws(() => logJs.failing_log(), /log-argument-failed/);
        assert.deepEqual(unexpectedLog, []);
        console.log = () => { throw hostFailure; };
        assert.throws(() => logJs.log_unit("host-error"), error => error === hostFailure);
        console.log = () => undefined;
        console.error = () => { throw hostFailure; };
        assert.throws(() => logJs.main_$x_(), error => error === hostFailure);
      } finally {
        Object.assign(console, oldConsole);
      }
      assert.deepEqual(await readFile(snapshot), loggingBefore);
      console.log("Logging Unit proof, silent results, stdout/stderr, argument and JS host failures passed");
      // #2054: The full 3-case open-ref-proof matrix runs in-process in
      // `tests/cli_types/known_assertion_rejections_cli.rs`. Keep one CLI smoke check.
      await copyFile("tests/fixtures/def-value-schema.cirru", snapshot);
      runEditsTransaction([
        ["edit", "add-ns", "app.open-ref-proof"],
        ["edit", "def", "app.open-ref-proof/*wire", "--input-format", "cirru", "--code", "quote $ defref *wire &unit"],
        ["edit", "schema", "app.open-ref-proof/*wire", "--input-format", "cirru", "--code", "quote $ Ref Dynamic"],
        ["edit", "def", "app.open-ref-proof/on-change", "--input-format", "cirru", "--code",
          "quote $ defn on-change (r f) (let ((v (deref r))) (f v v))"],
        ["edit", "schema", "app.open-ref-proof/on-change", "--input-format", "cirru", "--code",
          "quote $ Fn (Ref T) (Fn T T (-> Unit)) (-> Unit) (:generics T) (:features :state)"],
        ["edit", "def", "app.open-ref-proof/consume", "--input-format", "cirru", "--code",
          "quote $ defn consume () (on-change *wire $ fn (current previous) (hint-fn $ Fn Number Number (-> Unit)) &unit) &unit"],
        ["edit", "schema", "app.open-ref-proof/consume", "--input-format", "cirru", "--code", "quote $ Fn (-> Unit) (:features :state)"],
      ]);
      const openRefDiag = /E_CALL_ARGUMENT_(?:UNPROVEN|MISMATCH)|E_FN_ARG_TYPE_MISMATCH|E_ERASED_GENERIC_RELATION/;
      await Promise.all([
        assertFixRejected({ ns: "app.open-ref-proof", def: "consume", rule: "callable-contract-proof-v1", diagnostic: openRefDiag, label: "open-ref-narrow-input" }),
        assertModesRejected({
          modes: [["--check-only"]],
          baseArgs: ["--init-fn", "app.open-ref-proof/consume", "--reload-fn", "app.open-ref-proof/consume"],
          emitPrefix: "open-ref-narrow-input", label: "open-ref-narrow-input",
          diagnostic: openRefDiag, checkArtifacts: false,
        }),
      ]);
    },
    async () => {
      // Run all independent read-only def-value-schema core-test replays concurrently.
      const defValueCoreReplays = [
        ["--tag", "sort-selector-context", "--backend", "native,js"],
        ["--tag", "sort-selector-assignment", "--backend", "js"],
        ["--tag", "callback-container-shape", "--backend", "native,js"],
        ["--tag", "empty-collection-evidence", "--backend", "native,js,wasm"],
        ["--tag", "empty-collection-ref", "--backend", "native,js"],
        ["--tag", "empty-collection-assignment", "--backend", "js"],
        ["--tag", "recursive-nullable-exit", "--backend", "native,js"],
        ["--tag", "string-option-presence", "--backend", "native,js,wasm"],
        ["--tag", "string-option-effects", "--backend", "native,js"],
        ["--tag", "enum-generic-payload", "--backend", "native,js,wasm"],
      ];
      const replaysDone = mapLimit(defValueCoreReplays, 4, args =>
        runCoreTestsAsync(["--snapshot", "tests/fixtures/def-value-schema.cirru", ...args]));

      // Read-only proof checks on unmodified def-value-schema.cirru (#2020, #2014, #2010, #2016, #2008).
      await copyFile("tests/fixtures/def-value-schema.cirru", snapshot);
      const defValueOriginal = await readFile(snapshot);
      await assertFixClean("app.sort-selector",
        ["direct", "threaded", "method", "prefix-method", "named-selector", "alias", "alias-chain", "restored-alias", "mutable-tag-alias", "copied-alias-survives-write", "checked-open-selector", "constant-selector"],
        ["callable-contract-proof-v1"]);
      await assertFixClean("app.callback-shape",
        ["group-open-rows", "group-open-rows-arrow", "group-open-rows-alias", "read-open-members"],
        ["concrete-return-proof-v1", "callable-contract-proof-v1"]);
      await assertFixClean("app.empty-evidence",
        ["map-alias", "list-alias", "set-alias", "result-seed", "nested-empty", "grow-map", "grow-list", "grow-set", "empty-lookup", "accumulate", "accumulate-receiver-first", "fold-counts", "typed-ref"],
        ["assert-type-proof-v1", "concrete-return-proof-v1", "callable-contract-proof-v1"]);
      await assertFixClean("app.empty-evidence",
        ["narrowed-assignment", "aliased-assignment", "shadowed-assignment", "dead-branch-assignment", "match-peer-assignment", "shadowed-match-assignment"],
        ["callable-contract-proof-v1"]);
      await assertFixClean("app.string-option",
        ["first-text", "last-text", "nth-text", "get-text", "sort-date-strings", "list-first"],
        ["concrete-return-proof-v1", "callable-contract-proof-v1"]);
      await assertFixClean("app.callback-origin",
        ["wrap-generic-map", "wrap-renamed-map", "wrap-generic-value", "wrap-generic-error", "wrap-generic-pair"],
        ["assert-type-proof-v1", "concrete-return-proof-v1", "callable-contract-proof-v1"]);
      // The full 22-case read-only `def-value-schema` rejection matrix, plus
      // `declared-body-hint-input` (1), `sortSelectorCases` (18), `opaque-selector` (6),
      // `aliasSelectorCall` (6), `callbackShapeCases` (12), and `stringOptionNegatives` (4)
      // run in-process in `tests/cli_types/known_assertion_rejections_cli.rs`.
      // Keep representative CLI `fix` and 5-mode backend smoke checks here.
      await Promise.all([
        assertFixRejected({ ns: "app.empty-evidence", def: "wrong-grown-map", rule: "assert-type-proof-v1", format: "edn", diagnostic: /E_ASSERT_TYPE_UNPROVEN|E_ASSERT_TYPE_MISMATCH/ }),
        assertFixRejected({ ns: "app.callback-origin", def: "enum-claim-open", rule: "assert-type-proof-v1", format: "json", diagnostic: /E_ASSERT_TYPE_UNPROVEN|E_ASSERT_TYPE_MISMATCH|E_CALL_ARGUMENT_UNPROVEN|E_FN_ARG_TYPE_MISMATCH/ }),
      ]);
      assert.deepEqual(await readFile(snapshot), defValueOriginal);

      // Representative 5-mode CLI/artifact smoke for `sort-by` selector callback rejection (`open-scalar direct`).
      {
        const caseSnap = join(project, "sort-selector-open-scalar-direct.cirru");
        await copyFile("tests/fixtures/def-value-schema.cirru", caseSnap);
        runEditsTransaction([
          ["edit", "def", "app.sort-selector/rejected", "--input-format", "cirru", "--code",
            "quote $ defn rejected (rows) (&list:sort-by rows $ fn (row) (+ 1 row))"],
          ["edit", "schema", "app.sort-selector/rejected", "--input-format", "cirru", "--code",
            "quote $ Fn (List Dynamic) (-> $ List Dynamic)"],
          ["edit", "def", "app.sort-selector/rejected-entry!", "--input-format", "cirru", "--code",
            "quote $ defn rejected-entry! () (rejected $ [] 1 2) &unit"],
          ["edit", "schema", "app.sort-selector/rejected-entry!", "--input-format", "cirru", "--code",
            "quote $ Fn (-> Unit)"],
        ], caseSnap);
        await Promise.all([
          assertFixRejected({
            snap: caseSnap, ns: "app.sort-selector", def: "rejected", rule: "callable-contract-proof-v1",
            diagnostic: /E_CALL_ARGUMENT_(?:UNPROVEN|MISMATCH)|E_ERASED_GENERIC_RELATION|E_FN_ARG_TYPE_MISMATCH/,
            label: "open-scalar direct",
          }),
          assertModesRejected({
            snap: caseSnap,
            modes: [["--check-only"], [], ["js"], ["wasm"], ["wasi"]],
            baseArgs: ["--init-fn", "app.sort-selector/rejected-entry!", "--reload-fn", "app.sort-selector/rejected-entry!"],
            emitPrefix: "open-scalar-direct", label: "open-scalar direct",
            diagnostic: /E_CALL_ARGUMENT_UNPROVEN|E_ERASED_GENERIC_RELATION/,
          }),
        ]);
      }

      // Representative CLI `fix` smoke for `callbackShapeCases` (`dynamic-member-number`).
      {
        const caseSnap = join(project, "callback-shape-smoke.cirru");
        await copyFile("tests/fixtures/def-value-schema.cirru", caseSnap);
        runEditsTransaction([
          ["edit", "def", "app.callback-shape/rejected", "--input-format", "cirru", "--code",
            "quote $ defn rejected (rows) (map rows $ fn (row) (+ 1 (option:unwrap $ &map:get row :title)))"],
          ["edit", "schema", "app.callback-shape/rejected", "--input-format", "cirru", "--code",
            "quote $ Fn (List (Map Tag Dynamic)) (-> $ List Number)"],
        ], caseSnap);
        await assertFixRejected({
          snap: caseSnap, ns: "app.callback-shape", def: "rejected", rule: "callable-contract-proof-v1",
          diagnostic: /E_CALL_ARGUMENT_(?:UNPROVEN|MISMATCH)|E_ERASED_GENERIC_RELATION|E_FN_ARG_TYPE_MISMATCH/,
          label: "dynamic-member-number",
        });
      }

      await replaysDone;
    },
    async () => {
      // Run all independent read-only def-value-schema replays concurrently (#1961, #1553, #1865).
      const part6Replays = [
        ["--tag", "nested-literal-spread", "--backend", "native,js"],
        ["--tag", "empty-generic-family", "--backend", "native,js"],
        ["--tag", "ref-callback-inference", "--backend", "native,js"],
        ["--tag", "nominal-callback-origin", "--backend", "native,js"],
        ["--tag", "branch-call-proof", "--backend", "native,js"],
        ["--tag", "optional-callable", "--backend", "native,js"],
        ["--tag", "short-circuit-proof", "--backend", "native,js"],
        ["--target", "app.short-circuit/false-path", "--target", "app.short-circuit/two-values",
          "--target", "app.short-circuit/lexical-guard", "--target", "app.short-circuit/common-or",
          "--target", "app.short-circuit/compound#checked-index", "--target", "app.short-circuit/nested",
          "--backend", "native,wasm"],
      ];
      const part6ReplaysDone = mapLimit(part6Replays, 4, args =>
        runCoreTestsAsync(["--snapshot", "tests/fixtures/def-value-schema.cirru", ...args]));

      await copyFile("tests/fixtures/def-value-schema.cirru", snapshot);
      const part6Original = await readFile(snapshot);
      await assertFixClean("app.callback-origin", ["nested-literal-spread"], ["concrete-return-proof-v1", "callable-contract-proof-v1"]);
      await assertFixClean("app.callback-origin",
        ["empty-generic-list", "empty-generic-map", "empty-generic-set", "fold-generic-list", "branch-empty-generic-list"],
        ["assert-type-proof-v1"]);
      await assertFixClean("app.callback-origin", ["choose"], ["callable-contract-proof-v1"]);
      await assertFixClean("app.branch-call", ["style-count", "rest-count"], ["callable-contract-proof-v1"], "edn");

      await mapLimit([
        ...["nested-open-spread", "nested-wrong-member"].map(name => ({
          ns: "app.callback-origin", def: name, rule: "callable-contract-proof-v1",
          diagnostic: name === "nested-wrong-member" ? /E_FN_ARG_TYPE_MISMATCH/ : /E_CALL_ARGUMENT_UNPROVEN|E_FN_ARG_TYPE_MISMATCH/,
        })),
        ...["nonempty-generic-list", "open-generic-list", "branch-nonempty-generic-list", "branch-open-generic-list"].map(name => ({
          ns: "app.callback-origin", def: name, rule: "assert-type-proof-v1", diagnostic: /E_ASSERT_TYPE_UNPROVEN/,
        })),
      ], 4, spec => assertFixRejected(spec));

      await Promise.all([
        ...["wrong-controller-call", "wrong-controller-write"].map(name =>
          assertModesRejected({
            modes: [["--check-only"], ["js"]],
            baseArgs: ["--init-fn", `app.callback-origin/${name}`],
            emitPrefix: name, label: name, diagnostic: /E_FN_ARG_TYPE_MISMATCH/,
          })),
        assertModesRejected({
          modes: [["--check-only"], ["js"]],
          baseArgs: ["--init-fn", "app.callback-origin/mixed-origin"],
          emitPrefix: "nominal-origin-rejected", label: "nominal callback origin",
          diagnostic: /E_FN_ARG_TYPE_MISMATCH|E_FN_RETURN_TYPE_MISMATCH|E_CALL_ARGUMENT_UNPROVEN/,
        }),
        ...["open-style", "wrong-style", "rebound-style"].flatMap(name => [
          assertModesRejected({
            modes: [["--check-only"], ["js"]],
            baseArgs: ["--init-fn", `app.branch-call/${name}`, "--reload-fn", `app.branch-call/${name}`],
            emitPrefix: `branch-call-${name}`, label: name,
            diagnostic: /E_CALL_ARGUMENT_(UNPROVEN|MISMATCH)|E_FN_ARG_TYPE_MISMATCH/, requireJsArtifact: true,
          }),
          assertFixRejected({
            ns: "app.branch-call", def: name, rule: "callable-contract-proof-v1",
            diagnostic: /E_CALL_ARGUMENT_(UNPROVEN|MISMATCH)|E_FN_ARG_TYPE_MISMATCH/, label: name,
          }),
        ]),
      ]);

      // The full optional-callable (3), short-circuit barrier (14), and non-tail-recur (7)
      // rejection matrices run in-process in `tests/cli_types/known_assertion_rejections_cli.rs`.
      // Keep representative CLI `fix` and 7-mode backend artifact smoke checks here.
      assert.deepEqual(await readFile(snapshot), part6Original);
      await part6ReplaysDone;
      const shortCircuitProof = JSON.parse(run("fix", "--ns", "app.short-circuit",
        "--rule", "callable-contract-proof-v1", "--format", "json"));
      assert.deepEqual(shortCircuitProof.diagnostics, []);
      assert.deepEqual(shortCircuitProof.data.suggestions, []);
      assert.deepEqual(await readFile(snapshot), part6Original);
      runEditsTransaction([
        ["edit", "def", "app.short-circuit/rejected", "--overwrite", "--input-format", "json-ast", "--code",
          JSON.stringify(["defn", "rejected", ["k", "effect"], ["if", ["or", ["number?", "k"], "true"], ["&+", "k", "1"], "0"]])],
        ["edit", "schema", "app.short-circuit/rejected", "--input-format", "cirru", "--code",
          "quote $ Fn Dynamic (Fn Dynamic (-> Bool)) (-> Number) (:open :reflect)"],
      ]);
      const scBefore = await readFile(snapshot);
      const scRejected = await assertFixRejected({
        ns: "app.short-circuit", def: "rejected", rule: "callable-contract-proof-v1",
        diagnostic: /E_CALL_ARGUMENT_UNPROVEN/, label: "one-or-arm",
      });
      assert.ok(JSON.parse(scRejected.stdout).diagnostics.some(d => d.code === "E_CALL_ARGUMENT_UNPROVEN"));
      assert.deepEqual(await readFile(snapshot), scBefore);

      const recurFixture = join(project, "non-tail-recur.cirru");
      await copyFile("tests/fixtures/non-tail-recur.cirru", recurFixture);
      await assertModesRejected({
        snap: recurFixture,
        modes: [[], ["--check-only"], ["js"], ["wasm"], ["wasm", "--check-only"], ["wasi"], ["wasi", "--check-only"]],
        baseArgs: ["--init-fn", "app.main/bad-in-list", "--reload-fn", "app.main/bad-in-list"],
        emitPrefix: "recur-bad-in-list", label: "bad-in-list",
        diagnostic: /tail position/, requireJsArtifact: true,
      });

      // These are shared surface contracts, not JavaScript coercion rules. Replay
      // the exact attached ASTs before testing compiler rejection boundaries.
      const truthinessCore = "crates/calcit-core/cirru/calcit-core.cirru";
      const truthinessOriginal = await readFile(truthinessCore);
      const truthinessRun = (...args) => execFileSync(binary, [truthinessCore, ...args], options);
      const truthinessReport = JSON.parse(truthinessRun("test", "--tag", "truthiness", "--summary-only", "--require-match", "--format", "json"));
      assert.equal(truthinessReport.selected, 15);
      assert.equal(truthinessReport.passed, 15);
      const truthinessTests = ["if", "or", "and"].flatMap(name =>
        JSON.parse(truthinessRun("query", "def", `calcit.core/${name}`, "--format", "json")).data.tests
          .filter(test => test.tags.includes("truthiness")));
      assert.equal(truthinessTests.length, 15);
      const truthinessTrapTests = new Set([
        "condition-and-selected-branch-errors-propagate",
        "then-branch-error-propagates",
        "else-branch-error-propagates",
        // Core-only `try` trap tests remain covered by `calcit test --tag truthiness`
        // inside `calcit.core`, but cannot be replayed in a user namespace under 0.65.0 (#3454).
        "rejects-non-bool-conditions-at-runtime",
        "rejects-non-bool-operands-at-runtime",
      ]);
      const replayableTruthinessTests = truthinessTests.filter(test => !truthinessTrapTests.has(test.name));
      const truthinessSnapshot = join(project, "truthiness.cirru");
      await writeCalcitPackageBase(truthinessSnapshot);
      const replay = (...args) => execFileSync(binary, [truthinessSnapshot, ...args], options);

      // Non-Bool `if` conditions (including Dynamic) are statically rejected before codegen (#2881).
      const rejectedOpenSnapshot = join(project, "truthiness-open.cirru");
      await writeCalcitPackageBase(rejectedOpenSnapshot);
      const rejectedOpenRev = JSON.parse(execFileSync(binary, [rejectedOpenSnapshot, "query", "config", "--format", "json"], options)).revision;
      execFileSync(binary, [rejectedOpenSnapshot, "edit", "transaction", "--expect-revision", rejectedOpenRev, "--code", JSON.stringify([
        ["edit", "add-ns", "calcit.core-truthiness-open"],
        ["edit", "def", "calcit.core-truthiness-open/choose-open", "--input-format", "json-ast", "--code",
          JSON.stringify(["defn", "choose-open", ["condition"], ["if", "condition", "|yes", "|no"]])],
        ["edit", "schema", "calcit.core-truthiness-open/choose-open", "--input-format", "cirru", "--code",
          "quote $ :: 'Fn $ {} (:args ([] 'Dynamic)) (:return 'String)"],
        ["edit", "def", "calcit.core-truthiness-open/main!", "--input-format", "json-ast", "--code",
          JSON.stringify(["defn", "main!", [], ["choose-open", "true"], "&unit"])],
        ["edit", "schema", "calcit.core-truthiness-open/main!", "--input-format", "cirru", "--code",
          "quote $ Fn (-> Unit)"],
      ])], options);
      const beforeOpenReject = await readFile(rejectedOpenSnapshot);
      const openRejected = spawnSync(binary, [rejectedOpenSnapshot, "--check-only", "--init-fn", "calcit.core-truthiness-open/main!", "--reload-fn", "calcit.core-truthiness-open/main!"], options);
      assert.notEqual(openRejected.status, 0, "Dynamic condition in `if` must be statically rejected");
      assert.match(openRejected.stdout + openRejected.stderr, /E_NON_BOOL_CONDITION/);
      assert.deepEqual(await readFile(rejectedOpenSnapshot), beforeOpenReject);

      const truthinessOperations = [
        ["edit", "add-ns", "calcit.core-truthiness"],
        ["edit", "def", "calcit.core-truthiness/choose-bool", "--input-format", "json-ast", "--code",
          JSON.stringify(["defn", "choose-bool", ["condition"], ["if", "condition", "|yes", "|no"]])],
        ["edit", "schema", "calcit.core-truthiness/choose-bool", "--input-format", "cirru", "--code",
          "quote $ :: 'Fn $ {} (:args ([] 'Bool)) (:return 'String)"],
        ["edit", "def", "calcit.core-truthiness/run-tests", "--input-format", "json-ast", "--code",
          JSON.stringify(["defn", "run-tests", [], ...replayableTruthinessTests.map(test => test.code),
            ["assert=", "|yes", ["choose-bool", "true"]], ["assert=", "|no", ["choose-bool", "false"]], "&unit"])],
        ["edit", "schema", "calcit.core-truthiness/run-tests", "--input-format", "cirru", "--code",
          "quote $ Fn (-> Unit) (:open :reflect)"],
      ];
      const truthinessRevision = JSON.parse(replay("query", "config", "--format", "json")).revision;
      const truthinessTransaction = ["edit", "transaction", "--code", JSON.stringify(truthinessOperations),
        "--expect-revision", truthinessRevision, "--format", "json"];
      replay(...truthinessTransaction, "--dry-run");
      replay(...truthinessTransaction);
      const truthinessEntry = ["--init-fn", "calcit.core-truthiness/run-tests", "--reload-fn", "calcit.core-truthiness/run-tests"];
      replay(...truthinessEntry);
      const truthinessOutput = join(project, "truthiness-js");
      const openTruthinessJs = spawnSync(binary, [truthinessSnapshot, ...truthinessEntry, "--emit-path", truthinessOutput, "js"], options);
      assert.equal(openTruthinessJs.status, 1, "Typed Core IR JS rejects open Fn Dynamic truthiness helpers");
      assert.match(openTruthinessJs.stdout + openTruthinessJs.stderr, /Dynamic/);
      const staticTruthinessTests = replayableTruthinessTests.filter(
        test =>
          test.name !== "rejects-non-bool-operands-at-runtime" &&
          test.name !== "rejects-non-bool-conditions-at-runtime" &&
          test.name !== "narrows-non-nil-and-bool-predicates",
      );
      replay("edit", "def", "calcit.core-truthiness/run-tests", "--overwrite", "--input-format", "json-ast", "--code",
        JSON.stringify(["defn", "run-tests", [], ...staticTruthinessTests.map(test => test.code),
          ["assert=", "|yes", ["choose-bool", "true"]], ["assert=", "|no", ["choose-bool", "false"]], "&unit"]));
      replay("edit", "schema", "calcit.core-truthiness/run-tests", "--input-format", "cirru", "--code",
        "quote $ Fn (-> Unit) (:open :reflect)");
      replay(...truthinessEntry, "--emit-path", truthinessOutput, "js");
      const truthinessModule = await import(pathToFileURL(join(truthinessOutput, "calcit.core-truthiness.mjs")).href);
      truthinessModule.run_tests();
      // Host-only and non-Bool values must trigger the runtime strict Bool guard without coercing.
      assert.equal(truthinessModule.choose_bool(true), "yes");
      assert.equal(truthinessModule.choose_bool(false), "no");
      for (const value of [null, undefined, 0, -0, "", NaN, Infinity, {}, [], Symbol("host"),
        { [Symbol.toPrimitive]() { throw new Error("coercion must not run"); } }]) {
        assert.throws(() => truthinessModule.choose_bool(value), /if condition expects a Bool/,
          `non-Bool JS value must throw in choose_bool`);
      }
      const truthinessCode = await readFile(join(truthinessOutput, "calcit.core-truthiness.mjs"), "utf8");
      assert.match(truthinessCode, /\$assertBool\(condition\)/,
        "unchecked Bool parameter conditions must enforce runtime strict Bool check");
      assert.doesNotMatch(truthinessCode, /_calcit_truthy/, "conditional lowering must not require a new runtime export");
      assert.deepEqual(await readFile(truthinessCore), truthinessOriginal);

      // Verify single-evaluation condition semantics and branch selection with Bool conditions across backends,
      // and confirm Number conditions fail preprocessing with E_NON_BOOL_CONDITION (#2881).
      const effectsSnapshot = join(project, "truthiness-effects.cirru");
      await writeCalcitPackageBase(effectsSnapshot);
      const effectsRun = (...args) => execFileSync(binary, [effectsSnapshot, ...args], options);
      const bumpCount = ["let", [], ["reset!", "truthiness-count", ["inc", ["deref", "truthiness-count"]]]];
      const effectsTest = ["do",
        ["reset!", "truthiness-count", "0"],
        ["assert=", "1", ["truthiness-bool-once", "true"]],
        ["assert=", "2", ["deref", "truthiness-count"]],
        ["reset!", "truthiness-count", "0"],
        ["assert=", "2", ["truthiness-bool-once", "false"]],
        ["assert=", "2", ["deref", "truthiness-count"]]];
      const effectsOperations = [
        ["edit", "add-ns", "calcit.core-truthiness-effects"],
        ["edit", "def", "calcit.core-truthiness-effects/truthiness-count", "--input-format", "json-ast", "--code",
          JSON.stringify(["defref", "truthiness-count", "0"])],
        ["edit", "def", "calcit.core-truthiness-effects/truthiness-bool-once", "--input-format", "json-ast", "--code",
          JSON.stringify(["defn", "truthiness-bool-once", ["value"],
            ["if", [...bumpCount, "value"], [...bumpCount, "1"], [...bumpCount, "2"]]])],
        ["edit", "schema", "calcit.core-truthiness-effects/truthiness-bool-once", "--input-format", "cirru", "--code",
          "quote $ Fn Bool (-> Number) (:features :state)"],
        ["edit", "def", "calcit.core-truthiness-effects/run-tests", "--input-format", "json-ast", "--code",
          JSON.stringify(["defwasm-export", "run-tests", [], effectsTest, "&unit"])],
        ["edit", "schema", "calcit.core-truthiness-effects/run-tests", "--input-format", "cirru", "--code",
          "quote $ Fn (-> Unit) (:features :state)"],
      ];
      const effectsRevision = JSON.parse(effectsRun("query", "config", "--format", "json")).revision;
      const effectsTransaction = ["edit", "transaction", "--code", JSON.stringify(effectsOperations),
        "--expect-revision", effectsRevision, "--format", "json"];
      effectsRun(...effectsTransaction, "--dry-run");
      effectsRun(...effectsTransaction);
      const effectsEntry = ["--init-fn", "calcit.core-truthiness-effects/run-tests", "--reload-fn", "calcit.core-truthiness-effects/run-tests"];
      effectsRun(...effectsEntry);
      const effectsJs = join(project, "truthiness-effects-js");
      effectsRun(...effectsEntry, "--emit-path", effectsJs, "js");
      (await import(pathToFileURL(join(effectsJs, "calcit.core-truthiness-effects.mjs")).href)).run_tests();
      const effectsWasm = join(project, "truthiness-effects-wasm");
      effectsRun(...effectsEntry, "--emit-path", effectsWasm, "wasm");
      const effectsModule = new WebAssembly.Module(await readFile(join(effectsWasm, "program.wasm")));
      const effectsImports = {};
      for (const { module, name, kind } of WebAssembly.Module.imports(effectsModule)) {
        assert.equal(kind, "function");
        (effectsImports[module] ??= {})[name] = () => { throw new Error(`unexpected conditional effect host call: ${module}/${name}`); };
      }
      new WebAssembly.Instance(effectsModule, effectsImports).exports["run-tests"]();
      const effectsNumberRev = JSON.parse(effectsRun("query", "config", "--format", "json")).revision;
      effectsRun("edit", "transaction", "--expect-revision", effectsNumberRev, "--code", JSON.stringify([
        ["edit", "def", "calcit.core-truthiness-effects/truthiness-number-once", "--input-format", "json-ast", "--code",
          JSON.stringify(["defn", "truthiness-number-once", ["value"], ["if", "value", "1", "2"]])],
        ["edit", "schema", "calcit.core-truthiness-effects/truthiness-number-once", "--input-format", "cirru", "--code",
          "quote $ Fn Number (-> Number)"],
        ["edit", "def", "calcit.core-truthiness-effects/run-tests", "--overwrite", "--input-format", "json-ast", "--code",
          JSON.stringify(["defwasm-export", "run-tests", [], ["truthiness-number-once", "1"], "&unit"])],
      ]));
      const effectsRejected = spawnSync(binary, [effectsSnapshot, "--check-only", ...effectsEntry], options);
      assert.notEqual(effectsRejected.status, 0, "Number condition must be rejected statically");
      assert.match(effectsRejected.stdout + effectsRejected.stderr, /E_NON_BOOL_CONDITION/);
    },
    async () => {
      const scalarSnapshot = join(project, "truthiness-scalars.cirru");
      await writeCalcitPackageBase(scalarSnapshot);
      const scalarNs = "calcit.core-truthiness-scalars";
      const scalarEntry = ["--init-fn", `${scalarNs}/main!`, "--reload-fn", `${scalarNs}/main!`];
      const scalarRun = (...args) => execFileSync(binary, [scalarSnapshot, ...args], options);
      const scalarEdit = operations => {
        const original = execFileSync(binary, [scalarSnapshot, "query", "config", "--format", "json"], options);
        const transaction = ["edit", "transaction", "--code", JSON.stringify(operations),
          "--expect-revision", JSON.parse(original).revision, "--format", "json"];
        scalarRun(...transaction, "--dry-run");
        scalarRun(...transaction);
      };
      const scalarDefinition = (name, parameters, type, body, returnType = "'Number", features = []) => [
        ["edit", "def", `${scalarNs}/${name}`, "--input-format", "json-ast", "--code",
          JSON.stringify(["defwasm-export", name, parameters, body])],
        ["edit", "schema", `${scalarNs}/${name}`, "--input-format", "json-ast", "--code",
          JSON.stringify(["::", "'Fn", ["{}", [":args", ["[]", ...type]], [":return", returnType],
            ...(features.length ? [[":features", ["#{}", ...features]]] : [])]])],
      ];
      scalarEdit([
        ["edit", "add-ns", scalarNs],
        ["edit", "def", `${scalarNs}/main!`, "--input-format", "json-ast", "--code", JSON.stringify(["defn", "main!", [], "&unit"])],
        ["edit", "schema", `${scalarNs}/main!`, "--input-format", "cirru", "--code",
          "quote $ Fn (-> Unit)"],
        ...scalarDefinition("choose-bool", ["value"], ["'Bool"], ["if", "value", "1", "2"]),
        ...scalarDefinition("empty-text", [], [], "|", "'String"),
        ...scalarDefinition("a-first-function", [], [], "0"),
      ]);
      const scalarOutput = join(project, "truthiness-scalars-wasm");
      scalarRun(...scalarEntry, "--emit-path", scalarOutput, "wasm");
      const scalarModule = new WebAssembly.Module(await readFile(join(scalarOutput, "program.wasm")));
      const scalarImports = {};
      for (const { module, name, kind } of WebAssembly.Module.imports(scalarModule)) {
        assert.equal(kind, "function");
        (scalarImports[module] ??= {})[name] = () => { throw new Error(`unexpected scalar host call: ${module}/${name}`); };
      }
      const scalarExports = new WebAssembly.Instance(scalarModule, scalarImports).exports;
      assert.equal(scalarExports["choose-bool"](0), 2);
      assert.equal(scalarExports["choose-bool"](1), 1);
      const emptyText = scalarExports["empty-text"]();
      assert.notEqual(emptyText, 0, "an empty String must retain a nonzero heap identity");

      // Non-Bool, dynamic WASM boundary, and unsafe scalar-to-condition rewrites fail closed on both core WASM and WASI.
      const scalarPositive = await readFile(scalarSnapshot);
      const scalarRejectionCases = [
        ["choose-number", ["value"], ["'Number"], ["if", "value", "1", "2"], /E_NON_BOOL_CONDITION/, []],
        ["choose-alias", ["value"], ["'Number"], ["let", [["alias", "value"]], ["if", "alias", "1", "2"]], /E_NON_BOOL_CONDITION/, []],
        ["choose-function", [], [], ["if", "a-first-function", "1", "2"], /E_NON_BOOL_CONDITION/, []],
        ["choose-nullable-bool", ["flag"], ["'Bool"], ["let", [["value", ["if", "flag", "true", "nil"]]],
          ["if", "value", "1", "2"]], /E_NON_BOOL_CONDITION|E_NIL_LITERAL_FORBIDDEN/, []],
        ["choose-nullable-text", ["flag"], ["'Bool"], ["let", [["value", ["if", "flag", "|", "nil"]]],
          ["if", "value", "1", "2"]], /E_NON_BOOL_CONDITION|E_NIL_LITERAL_FORBIDDEN/, []],
        ["open", ["value"], ["'Dynamic"], ["if", "value", "1", "2"], /E_WASM_TARGET/, []],
        ["nullable-number", ["flag"], ["'Bool"], ["let", [["value", ["if", "flag", "0", "nil"]]],
          ["if", "value", "1", "2"]], /E_NON_BOOL_CONDITION|E_NIL_LITERAL_FORBIDDEN/, []],
        ["nullable-function", ["flag"], ["'Bool"], ["let", [["value", ["if", "flag", "a-first-function", "nil"]]],
          ["if", "value", "1", "2"]], /E_NON_BOOL_CONDITION|E_NIL_LITERAL_FORBIDDEN/, []],
        ["unsafe-direct", [], [], ["if", ["unsafe-coerce", "0", "'Bool"], "1", "2"], /E_WASM_TARGET|\[js-host-boundary\]: .*belongs to `:js-ffi` and is rejected in portable Static Core/, [":js-ffi"]],
        ["unsafe-alias", [], [], ["let", [["flag", ["unsafe-coerce", "0", "'Bool"]]], ["if", "flag", "1", "2"]], /E_WASM_TARGET|\[js-host-boundary\]: .*belongs to `:js-ffi` and is rejected in portable Static Core/, [":js-ffi"]],
        ["unsafe-producer", [], [], ["let", [["as-bool", ["fn", [],
          ["hint-fn", ["{}", [":args", ["[]"]], [":return", "'Bool"], [":features", ["#{}", ":js-ffi"]]]],
          ["unsafe-coerce", "0", "'Bool"]]]], ["if", ["as-bool"], "1", "2"]], /E_WASM_TARGET|\[js-host-boundary\]: .*belongs to `:js-ffi` and is rejected in portable Static Core/, [":js-ffi"]],
        ["unsafe-nil", [], [], ["if", ["unsafe-coerce", "nil", "'Number"], "1", "2"], /E_NON_BOOL_CONDITION/, [":js-ffi"]],
        ["unsafe-unit", [], [], ["if", ["unsafe-coerce", "&unit", "'Number"], "1", "2"], /E_NON_BOOL_CONDITION/, [":js-ffi"]],
        ["unsafe-refinement", ["value"], ["'Number"], ["let", [["refined", ["unsafe-coerce", "value", "'UInt32"]]],
          ["if", "refined", "1", "2"]], /E_NON_BOOL_CONDITION/, [":js-ffi"]],
      ];
      await mapLimit(scalarRejectionCases, 4, async ([label, parameters, types, body, diagnostic, features]) => {
        const caseSnapshot = join(project, `truthiness-${label}.cirru`);
        await copyFile(scalarSnapshot, caseSnapshot);
        runEditsTransaction(scalarDefinition(`reject-${label}`, parameters, types, body, "'Number", features), caseSnapshot);
        await Promise.all([["wasm", []], ["wasi", ["--boundary", "native"]]].map(async ([target, extra]) => {
          const output = join(project, `truthiness-${label}-${target}`);
          const result = await spawnAsync(binary, [target, caseSnapshot, ...scalarEntry, ...extra, "--emit-path", output]);
          if (result.error) throw result.error;
          assert.notEqual(result.status, 0, `${label}/${target} must reject non-Bool or unsupported representation`);
          assert.match(result.stderr, diagnostic);
          await assertRejectedArtifacts(output, `${label}/${target}`, diagnostic);
        }));
      });
      assert.deepEqual(await readFile(scalarSnapshot), scalarPositive);
    },
    async () => {
      const truthinessCore = "crates/calcit-core/cirru/calcit-core.cirru";
      const truthinessRun = (...args) => execFileSync(binary, [truthinessCore, ...args], options);
      // Replay the stored language contracts; nullability introduction must not
      // authorize elimination, mutable widening, or unproved callback signatures.
      await copyFile("calcit/test-struct.cirru", snapshot);
      await copyFile("calcit/util.cirru", join(project, "util.cirru"));
      // Environment results come from the raw operation, not a wrapper's return
      // declaration. Replay the same stored contracts with controlled host values.
      const envOwners = ["read-env-option"];
      const envDefinitions = envOwners.map(name =>
        JSON.parse(run("query", "def", `test-struct.main/${name}`, "--format", "json")).data);
      const envTests = envDefinitions.flatMap(definition => definition.tests.filter(test => test.tags.includes("env-proof")));
      const envCoreTests = JSON.parse(truthinessRun("query", "def", "calcit.core/get-env", "--format", "json")).data.tests;
      assert.equal(envTests.length, 2);
      assert.equal(envCoreTests.length, 2);
      const envSnapshot = join(project, "env-workflow.cirru");
      await copyFile("tests/fixtures/deep-recursion.cirru", envSnapshot);
      const envRun = (...args) => execFileSync(binary, [envSnapshot, ...args], options);
      const envOperations = [["edit", "rm-def", "app.main/f"]];
      for (const definition of envDefinitions) {
        const name = definition.id.split("/")[1];
        assert.equal(definition.schema[0], "{}");
        assert.deepEqual(definition.schema.find(field => field[0] === ":kind"), [":kind", ":fn"]);
        const schema = ["::", "'Fn", ["{}", ...definition.schema.slice(1).filter(field => field[0] !== ":kind")]];
        envOperations.push(
          ["edit", "def", `app.main/${name}`, "--input-format", "json-ast", "--code", JSON.stringify(definition.code)],
          ["edit", "schema", `app.main/${name}`, "--input-format", "json-ast", "--code", JSON.stringify(schema)],
        );
      }
      envOperations.push(
        ["edit", "def", "app.main/main!", "--overwrite", "--input-format", "json-ast", "--code",
          JSON.stringify(["defn", "main!", [], ...[...envCoreTests, ...envTests].map(test => test.code), "&unit"])],
        ["edit", "def", "app.main/reload!", "--overwrite", "--input-format", "json-ast", "--code",
          JSON.stringify(["defn", "reload!", [], "&unit"])],
      );
      const envRevision = JSON.parse(envRun("query", "config", "--format", "json")).revision;
      const envTransaction = ["edit", "transaction", "--code", JSON.stringify(envOperations), "--expect-revision", envRevision, "--format", "json"];
      const envBefore = await readFile(envSnapshot);
      envRun(...envTransaction, "--dry-run");
      assert.deepEqual(await readFile(envSnapshot), envBefore);
      envRun(...envTransaction);
      const envSource = await readFile(envSnapshot);
      envRun("fix", "--workflow", "strict", "--verify", "--format", "edn");
      assert.deepEqual(await readFile(envSnapshot), envSource);
      const envOutput = join(project, "env-js");
      envRun("--emit-path", envOutput, "js");
      const envModule = await import(pathToFileURL(join(envOutput, "app.main.mjs")).href);
      const envKey = "__CALCIT_ENV_PROOF_1788__";
      const missingEnvKey = "__CALCIT_ENV_MISSING_7E01__";
      const savedEnv = new Map([envKey, missingEnvKey].map(key => [key, process.env[key]]));
      try {
        delete process.env[missingEnvKey];
        for (const value of [undefined, "", "hello", "你好 🌱"]) {
          if (value === undefined) delete process.env[envKey];
          else process.env[envKey] = value;
          execFileSync(binary, [envSnapshot], { ...options, env: process.env });
          envModule.main_$x_();
          // The host supplies exact text. Empty text is present, never None;
          // native and generated JS replay the stored assertions above.
          const result = envModule.read_env_option(envKey);
          assert.equal(String(result.tag.value ?? result.tag), value === undefined ? "none" : "some");
          if (value !== undefined) assert.equal((result.fields ?? result.extra)[0], value);
        }
      } finally {
        for (const [key, value] of savedEnv) {
          if (value === undefined) delete process.env[key];
          else process.env[key] = value;
        }
      }
      assert.deepEqual(await readFile(envSnapshot), envSource);
      // The 2 `&get-env` return-contract rejection cases run in-process in
      // `tests/cli_types/known_assertion_rejections_cli.rs`.

      // Reset returns independent assigned-value evidence, not Unit or a borrowed
      // receiver payload. Replay the stored source contracts on native and JS.
      const resetOwners = ["assign-number", "assign-alias", "assign-option", "assign-open", "reset-proof-count", "assign-global"];
      const resetDefinitions = resetOwners.map(name =>
        JSON.parse(execFileSync(binary, ["calcit/test-struct.cirru", "query", "def", `test-struct.main/${name}`, "--format", "json"], options)).data);
      const resetTests = resetDefinitions.flatMap(definition => definition.tests.filter(test => test.tags.includes("reset-proof")));
      const resetCoreTests = ["reset!", "swap!"].flatMap(name =>
        JSON.parse(truthinessRun("query", "def", `calcit.core/${name}`, "--format", "json")).data.tests
          .filter(test => test.tags.includes("reset-proof")));
      assert.equal(resetTests.length, 4);
      assert.deepEqual(resetCoreTests.map(test => test.name).sort(), [
        "empty-initializer-needs-explicit-payload",
        "expanded-result-is-the-assigned-value",
        "function-map-keys-survive-writes",
        "nested-assignment-returns-final-value",
        "opaque-function-storage-is-reflexive",
        "preserves-typed-ref-with-extra-args",
        "returns-assigned-scalar",
      ]);
      const resetSnapshot = join(project, "reset-result.cirru");
      await copyFile("tests/fixtures/deep-recursion.cirru", resetSnapshot);
      const resetRun = (...args) => execFileSync(binary, [resetSnapshot, ...args], options);
      const resetOperations = [["edit", "rm-def", "app.main/f"]];
      for (const definition of resetDefinitions) {
        const name = definition.id.split("/")[1];
        const schema = name === "reset-proof-count" ? ["::", "'Ref", "'Number"]
          : ["::", "'Fn", ["{}", ...definition.schema.slice(1).filter(field => field[0] !== ":kind")]];
        resetOperations.push(
          ["edit", "def", `app.main/${name}`, "--input-format", "json-ast", "--code", JSON.stringify(definition.code)],
          ["edit", "schema", `app.main/${name}`, "--input-format", "json-ast", "--code", JSON.stringify(schema)],
        );
      }
      const portableResetCoreTests = resetCoreTests.filter(test =>
        test.name !== "function-map-keys-survive-writes" && test.name !== "opaque-function-storage-is-reflexive");
      resetOperations.push(
        ["edit", "def", "app.main/main!", "--overwrite", "--input-format", "json-ast", "--code",
          JSON.stringify(["defn", "main!", [], ...[...resetTests, ...portableResetCoreTests].map(test => test.code), "&unit"])],
        ["edit", "schema", "app.main/main!", "--input-format", "cirru", "--code",
          "quote $ Fn (-> Unit) (:features :state) (:open :reflect)"],
        ["edit", "def", "app.main/reload!", "--overwrite", "--input-format", "cirru", "--code", "quote $ defn reload! () &unit"],
      );
      const resetRevision = JSON.parse(resetRun("query", "config", "--format", "json")).revision;
      const resetTransaction = ["edit", "transaction", "--code", JSON.stringify(resetOperations), "--expect-revision", resetRevision, "--format", "json"];
      const resetBefore = await readFile(resetSnapshot);
      resetRun(...resetTransaction, "--dry-run");
      assert.deepEqual(await readFile(resetSnapshot), resetBefore);
      resetRun(...resetTransaction);
      const resetSource = await readFile(resetSnapshot);
      resetRun("fix", "--workflow", "strict", "--verify", "--format", "edn");
      resetRun();
      const resetOutput = join(project, "reset-js");
      resetRun("--emit-path", resetOutput, "js");
      (await import(pathToFileURL(join(resetOutput, "app.main.mjs")).href)).main_$x_();
      assert.deepEqual(await readFile(resetSnapshot), resetSource);

      // The numeric global-ref contract is already supported on WASM; local
      // ref allocation and generic Ref forwarding remain explicit boundaries.
      const resetWasm = join(project, "reset-global.wasm.cirru");
      await copyFile("tests/fixtures/deep-recursion.cirru", resetWasm);
      const resetWasmRun = (...args) => execFileSync(binary, [resetWasm, ...args], options);
      const resetWasmOperations = resetOperations.filter(operation =>
        operation[0] === "edit" && ["app.main/f", "app.main/reset-proof-count", "app.main/assign-global"].includes(operation[2]));
      const resetWasmTests = resetTests.filter(test => test.tags.includes("reset-wasm"));
      assert.equal(resetWasmTests.length, 1);
      resetWasmOperations.push(
        ...["main!", "reload!"].map(name => ["edit", "def", `app.main/${name}`, "--overwrite", "--input-format", "json-ast", "--code",
          JSON.stringify(["defn", name, [], "&unit"])]),
        ["edit", "def", "app.main/run-tests", "--input-format", "json-ast", "--code",
          JSON.stringify(["defwasm-export", "run-tests", [], ...resetWasmTests.map(test => test.code), "&unit"])],
        ["edit", "schema", "app.main/run-tests", "--input-format", "cirru", "--code", "quote $ Fn (-> Unit)"],
      );
      const resetWasmRevision = JSON.parse(resetWasmRun("query", "config", "--format", "json")).revision;
      const resetWasmTransaction = ["edit", "transaction", "--code", JSON.stringify(resetWasmOperations), "--expect-revision", resetWasmRevision, "--format", "json"];
      resetWasmRun(...resetWasmTransaction, "--dry-run");
      resetWasmRun(...resetWasmTransaction);
      const resetWasmOutput = join(project, "reset-global-wasm");
      resetWasmRun("--init-fn", "app.main/run-tests", "--reload-fn", "app.main/run-tests", "--emit-path", resetWasmOutput, "wasm");
      const resetModule = new WebAssembly.Module(await readFile(join(resetWasmOutput, "program.wasm")));
      const resetImports = {};
      for (const { module, name, kind } of WebAssembly.Module.imports(resetModule)) {
        assert.equal(kind, "function");
        (resetImports[module] ??= {})[name] = () => { throw new Error(`unexpected reset host call: ${module}/${name}`); };
      }
      new WebAssembly.Instance(resetModule, resetImports).exports["run-tests"]();

      // The full 14-case `reset!` return/write rejection matrix runs in-process in
      // `tests/cli_types/known_assertion_rejections_cli.rs`. Keep one CLI `fix --rule` smoke check.
      {
        const target = "app.main/reset-open-return";
        runEditsTransaction([
          ["edit", "def", target, "--input-format", "cirru", "--code", "quote $ defn reset-open-return (source value) (reset! source value)"],
          ["edit", "schema", target, "--input-format", "cirru", "--code", "quote $ Fn (Ref Dynamic) Dynamic (-> String) (:features :state) (:open :reflect)"],
        ], resetSnapshot);
        const before = await readFile(resetSnapshot);
        const rejected = await assertFixRejected({
          snap: resetSnapshot, ns: "app.main", def: "reset-open-return",
          rule: "concrete-return-proof-v1", diagnostic: /E_FN_RETURN_UNPROVEN/, label: target,
        });
        assert.ok(JSON.parse(rejected.stdout).diagnostics.some(d => d.code === "E_FN_RETURN_UNPROVEN" && d.definition === target), target);
        assert.deepEqual(await readFile(resetSnapshot), before);
      }

      // 0.65.0 (#3454): user-code `try` is retired and rejected before execution/emission.
      {
        const target = "test-struct.main/try-rejected";
        run("edit", "def", target, "--overwrite", "--input-format", "cirru", "--code",
          "quote $ defn try-rejected () $ try 7 $ fn (message) 0");
        run("edit", "schema", target, "--input-format", "cirru", "--code",
          "quote $ Fn (-> Number)");
        const original = await readFile(snapshot);
        for (const mode of [["--check-only"], ["js"]]) {
          const output = join(project, `try-removed-${mode[0] === "js" ? "js" : "native"}`);
          const rejected = spawnSync(binary, [snapshot, "--init-fn", target, "--reload-fn", target,
            "--emit-path", output, ...mode], options);
          if (rejected.error) throw rejected.error;
          assert.equal(rejected.status, 1, `${mode}\n${rejected.stdout}\n${rejected.stderr}`);
          assert.match(`${rejected.stdout}\n${rejected.stderr}`, /E_REMOVED_SYNTAX/);
          assert.deepEqual(await readFile(snapshot), original);
          if (mode[0] === "js") await assertRejectedArtifacts(output, "try-removed", /E_REMOVED_SYNTAX/, true);
        }
        run("edit", "rm-def", target);
      }
      // Contextual nominal literals must pass the ordinary constructor checks
      // after lowering, before the nominal wrapper hides its field payloads.
      run("test", "--tag", "nominal-contextual", "--require-match");
      const contextualNominalTests = ["read-context-box", "read-number-box"].flatMap(name =>
        JSON.parse(run("query", "def", `test-struct.main/${name}`, "--format", "json")).data.tests
          .filter(test => test.tags.includes("nominal-contextual")));
      assert.equal(contextualNominalTests.length, 2);
      runEditsTransaction([
        ["edit", "def", "test-struct.main/nominal-replay", "--input-format", "json-ast", "--code",
          JSON.stringify(["defn", "nominal-replay", [], ...contextualNominalTests.map(test => test.code), "&unit"])],
        ["edit", "schema", "test-struct.main/nominal-replay", "--input-format", "cirru", "--code",
          "quote $ Fn (-> Unit)"],
      ]);
      const contextualNominalEntry = ["--init-fn", "test-struct.main/nominal-replay", "--reload-fn", "test-struct.main/nominal-replay"];
      run(...contextualNominalEntry);
      const contextualNominalOutput = join(project, "nominal-js");
      run(...contextualNominalEntry, "--emit-path", contextualNominalOutput, "js");
      (await import(pathToFileURL(join(contextualNominalOutput, "test-struct.main.mjs")).href)).nominal_replay();
      // The full 7-case contextual nominal literal rejection matrix runs in-process in
      // `tests/cli_types/known_assertion_rejections_cli.rs`. Keep one CLI/JS artifact smoke check.
      {
        const target = "test-struct.main/nominal-rejected";
        runEditsTransaction([
          ["edit", "def", target, "--overwrite", "--input-format", "cirru", "--code",
            "quote $ defn nominal-rejected () $ read-context-box $ {} (:value 1) (:count |wrong)"],
          ["edit", "schema", target, "--input-format", "cirru", "--code", "quote $ Fn (-> Number)"],
        ]);
        await assertModesRejected({
          modes: [["--check-only"], [], ["js"]],
          baseArgs: ["--init-fn", target, "--reload-fn", target],
          emitPrefix: "nominal-generic-wrong-field", label: "generic-wrong-field",
          diagnostic: /E_FN_ARG_TYPE_MISMATCH|E_CALL_ARGUMENT_UNPROVEN|E_LEGACY_SYNTAX|map-to-struct rewrite skipped/,
          requireJsArtifact: true,
        });
        run("edit", "rm-def", target);
      }
      // Validate each stored member before homogeneous synthesis erases a mixed
      // literal. The same source tests must survive native and JS compilation.
      run("test", "--tag", "collection-proof", "--require-match");
      const collectionOwners = ["NullableNumberStore", "NullableEventStore", "NullableLiteralStore",
        "nullable-literal-return", "nullish-literal-list", "checked-literal-alias"];
      const collectionTests = (await mapLimit(collectionOwners, 4, async name =>
        JSON.parse(await runAsync("query", "def", `test-struct.main/${name}`, "--format", "json")).data.tests
          .filter(test => test.tags.includes("collection-proof")))).flat();
      assert.equal(collectionTests.length, 7);
      const beforeCollectionFix = await readFile(snapshot);
      await mapLimit([["nullable-literal-return", "concrete-return-proof-v1"],
        ["nullish-literal-list", "concrete-return-proof-v1"], ["checked-literal-alias", "assert-type-proof-v1"]], 3,
      ([name, rule]) => runAsync("fix", "--rule", rule, "--ns", "test-struct.main", "--def", name, "--format", "edn"));
      assert.deepEqual(await readFile(snapshot), beforeCollectionFix);
      runEditsTransaction([
        ["edit", "def", "test-struct.main/collection-replay", "--input-format", "json-ast", "--code",
          JSON.stringify(["defn", "collection-replay", [], ...collectionTests.map(test => test.code), "&unit"])],
        ["edit", "schema", "test-struct.main/collection-replay", "--input-format", "cirru", "--code",
          "quote $ Fn (-> Unit)"],
      ]);
      const collectionEntry = ["--init-fn", "test-struct.main/collection-replay", "--reload-fn", "test-struct.main/collection-replay"];
      run(...collectionEntry);
      const collectionOutput = join(project, "collection-js");
      run(...collectionEntry, "--emit-path", collectionOutput, "js");
      (await import(pathToFileURL(join(collectionOutput, "test-struct.main.mjs")).href)).collection_replay();
      // The full 16-case mixed-collection & asserted-member rejection matrix runs in-process in
      // `tests/cli_types/known_assertion_rejections_cli.rs`. Keep one CLI/JS artifact smoke check.
      {
        const target = "test-struct.main/collection-rejected";
        runEditsTransaction([
          ["edit", "def", target, "--overwrite", "--input-format", "cirru", "--code",
            "quote $ defn collection-rejected () (NullableNumberStore :values ({} (:live |wrong) (:absent nil)) :nested ([]))"],
          ["edit", "schema", target, "--input-format", "cirru", "--code", "quote $ Fn (-> Dynamic) (:open :host)"],
        ]);
        await assertModesRejected({
          modes: [["--check-only"], ["js"]],
          baseArgs: ["--init-fn", target, "--reload-fn", target],
          emitPrefix: "collection-mixed-wrong-payload", label: "mixed-wrong-payload",
          diagnostic: /E_FN_ARG_TYPE_MISMATCH/, requireJsArtifact: true,
        });
        run("edit", "rm-def", target);
      }
      // Empty constructors prove only their own container family. Replay the
      // attached contracts, including the real consumer's typed Set accumulator.
      run("test", "--tag", "empty-container-proof", "--require-match");
      const emptyOwners = ["empty-list-proof", "empty-set-proof", "empty-map-proof", "collect-unique-proof"];
      const emptyTests = (await mapLimit(emptyOwners, 4, async name =>
        JSON.parse(await runAsync("query", "def", `test-struct.main/${name}`, "--format", "json")).data.tests
          .filter(test => test.tags.includes("empty-container-proof")))).flat();
      assert.equal(emptyTests.length, 4);
      const beforeEmptyFix = await readFile(snapshot);
      await assertFixClean("test-struct.main", emptyOwners, ["assert-type-proof-v1", "concrete-return-proof-v1", "callable-contract-proof-v1"], "edn");
      assert.deepEqual(await readFile(snapshot), beforeEmptyFix);
      runEditsTransaction([
        ["edit", "def", "test-struct.main/empty-replay", "--input-format", "json-ast", "--code",
          JSON.stringify(["defn", "empty-replay", [], ...emptyTests.map(test => test.code), "&unit"])],
        ["edit", "schema", "test-struct.main/empty-replay", "--input-format", "cirru", "--code",
          "quote $ Fn (-> Unit)"],
      ]);
      const emptyEntry = ["--init-fn", "test-struct.main/empty-replay", "--reload-fn", "test-struct.main/empty-replay"];
      run(...emptyEntry);
      const emptyOutput = join(project, "empty-js");
      run(...emptyEntry, "--emit-path", emptyOutput, "js");
      (await import(pathToFileURL(join(emptyOutput, "test-struct.main.mjs")).href)).empty_replay();
      // The 12 empty-container & unawaited async-member rejection cases run in-process in
      // `tests/cli_types/known_assertion_rejections_cli.rs`.
      // Check the stored exits, not a nullable join masquerading as a conversion.
      const returnNames = ["nullable-choice", "nullable-reversed-choice", "nullable-match", "nullable-let-choice",
        "nullable-shadow-choice", "nullable-callback-choice", "nullable-raised-choice"];
      run("test", "--tag", "contextual-proof", "--require-match");
      const contextualTests = (await mapLimit(returnNames, 4, async name =>
        JSON.parse(await runAsync("query", "def", `test-struct.main/${name}`, "--format", "json")).data.tests
          .filter(test => test.tags.includes("contextual-proof")))).flat();
      assert.equal(contextualTests.length, 7);
      const beforeContextualFix = await readFile(snapshot);
      await assertFixClean("test-struct.main", returnNames, ["concrete-return-proof-v1"], "edn");
      assert.deepEqual(await readFile(snapshot), beforeContextualFix);
      runEditsTransaction([
        ["edit", "def", "test-struct.main/contextual-replay", "--input-format", "json-ast", "--code",
          JSON.stringify(["defn", "contextual-replay", [], ...contextualTests.map(test => test.code), "&unit"])],
        ["edit", "schema", "test-struct.main/contextual-replay", "--input-format", "cirru", "--code",
          "quote $ Fn (-> Unit)"],
      ]);
      const contextualEntry = ["--init-fn", "test-struct.main/contextual-replay", "--reload-fn", "test-struct.main/contextual-replay"];
      run(...contextualEntry);
      const contextualOutput = join(project, "contextual-js");
      run(...contextualEntry, "--emit-path", contextualOutput, "js");
      (await import(pathToFileURL(join(contextualOutput, "test-struct.main.mjs")).href)).contextual_replay();
      // The full 13-case contextual nullable-return rejection matrix runs in-process in
      // `tests/cli_types/known_assertion_rejections_cli.rs`. Keep one CLI/JS artifact smoke check.
      {
        const target = "test-struct.main/contextual-rejected";
        runEditsTransaction([
          ["edit", "def", target, "--overwrite", "--input-format", "cirru", "--code",
            "quote $ defn contextual-rejected (flag) (if flag |bad nil)"],
          ["edit", "schema", target, "--input-format", "cirru", "--code",
            "quote $ Fn Bool (-> (JsNullish Number)) (:open :host)"],
        ]);
        await assertModesRejected({
          modes: [["--check-only"], ["js"]],
          baseArgs: ["--init-fn", target, "--reload-fn", target],
          emitPrefix: "contextual-wrong-live-payload", label: "wrong-live-payload",
          diagnostic: /E_FN_RETURN_TYPE_MISMATCH/, requireJsArtifact: true,
        });
        run("edit", "rm-def", target);
      }
      run("test", "--tag", "js-nullish-container", "--require-match");
      const nullishTests = ["NullableNumberStore", "NullableEventStore"].flatMap(name =>
        JSON.parse(run("query", "def", `test-struct.main/${name}`, "--format", "json")).data.tests
          .filter(test => test.tags.includes("js-nullish-container")));
      assert.equal(nullishTests.length, 5);
      runEditsTransaction([
        ["edit", "def", "test-struct.main/nullish-replay", "--input-format", "json-ast", "--code",
          JSON.stringify(["defn", "nullish-replay", [], ...nullishTests.map(test => test.code), "&unit"])],
        ["edit", "schema", "test-struct.main/nullish-replay", "--input-format", "cirru", "--code",
          "quote $ Fn (-> Unit)"],
      ]);
      const nullishEntry = ["--init-fn", "test-struct.main/nullish-replay", "--reload-fn", "test-struct.main/nullish-replay"];
      run(...nullishEntry);
      const nullishOutput = join(project, "nullish-js");
      run(...nullishEntry, "--emit-path", nullishOutput, "js");
      (await import(pathToFileURL(join(nullishOutput, "test-struct.main.mjs")).href)).nullish_replay();
      // The full 10-case `js-nullish-container` and 5-case `update` rejection matrices run in-process in
      // `tests/cli_types/known_assertion_rejections_cli.rs`. Keep one CLI/JS artifact smoke check.
      {
        const target = "test-struct.main/nullish-rejected";
        runEditsTransaction([
          ["edit", "def", target, "--overwrite", "--input-format", "cirru", "--code",
            "quote $ defn nullish-rejected () (NullableNumberStore :values ({} (:a |wrong)) :nested ([]))"],
          ["edit", "schema", target, "--input-format", "cirru", "--code", "quote $ Fn (-> Dynamic) (:open :host)"],
        ]);
        await assertModesRejected({
          modes: [["--check-only"], ["js"]],
          baseArgs: ["--init-fn", target, "--reload-fn", target],
          emitPrefix: "nullish-wrong-payload", label: "wrong-payload",
          diagnostic: /E_FN_ARG_TYPE_MISMATCH/, requireJsArtifact: true,
        });
      }
    },
    async () => {
      const coreFile = "crates/calcit-core/cirru/calcit-core.cirru";
      const coreOriginal = await readFile(coreFile);
      const runCoreAsync = async (...args) => {
        const result = await spawnAsync(binary, [coreFile, ...args]);
        if (result.error) throw result.error;
        assert.equal(result.status, 0, `${args.join(" ")}\n${result.stdout}\n${result.stderr}`);
        return result.stdout;
      };
      const queryTargets = [
        "calcit.core/assert-type", "calcit.core/hint-fn", "calcit.core/quote",
        "calcit.core/try-decode-map-as", "calcit.core/foldl-compare", "calcit.core/recur",
        "calcit.core/&str-spaced", "calcit.core/str-spaced", "calcit.core/&list:map",
        "calcit.core/&enum:definition", "calcit.core/assert=", "calcit.core/Result",
        "calcit.core/&list:apply",
      ];
      const coreTestRuns = [
        ["test", "--tag", "assert-boundary", "--require-match"],
        ["test", "calcit.core/hint-fn", "--tag", "return-boundary", "--require-match"],
        ["test", "calcit.core/hint-fn", "--tag", "call-boundary", "--require-match"],
        ["test", "calcit.core/hint-fn", "--tag", "generic-call-proof", "--require-match"],
        ["test", "calcit.core/hint-fn", "--tag", "hint-value-boundary", "--require-match"],
        ["test", "calcit.core/hint-fn", "--tag", "async-return-boundary", "--require-match"],
        ["test", "calcit.core/quote", "--tag", "quote-return-boundary", "--require-match"],
        ["test", "calcit.core/try-decode-map-as", "--tag", "ref-alias-boundary", "--require-match"],
        ["test", "calcit.core/foldl-compare", "--tag", "tail-return-proof", "--require-match"],
        ["test", "calcit.core/recur", "--require-match"],
        ["test", "calcit.core/&str-spaced", "--tag", "tail-return-proof", "--require-match"],
        ["test", "calcit.core/str-spaced", "--tag", "tail-return-proof", "--require-match"],
        ["test", "calcit.core/&list:map", "--tag", "generic-fold-proof", "--require-match"],
        ["test", "calcit.core/&enum:definition", "--tag", "nominal-definition-proof", "--require-match"],
        ["test", "calcit.core/assert=", "--tag", "tail-return-proof", "--require-match"],
        ["test", "calcit.core/Result", "--tag", "nominal-branch-proof", "--require-match"],
        ["test", "--tag", "checked-exit-proof", "--require-match"],
        ["test", "calcit.core/&list:apply", "--require-match"],
      ];
      const [, queriedList] = await Promise.all([
        mapLimit(["every?", "foldl-compare"], 2, def => runCoreAsync("fix", "--rule", "concrete-return-proof-v1", "--ns", "calcit.core", "--def", def, "--format", "edn")),
        mapLimit(queryTargets, 4, async target => [target, JSON.parse(await runCoreAsync("query", "def", target, "--format", "json"))]),
        mapLimit(coreTestRuns, 4, args => runCoreAsync(...args)),
      ]);
      assert.deepEqual(await readFile(coreFile), coreOriginal);
      await writeCalcitPackageBase(snapshot);
      const queried = Object.fromEntries(queriedList);
      for (const target of ["calcit.core/assert-type", "calcit.core/hint-fn", "calcit.core/quote"]) {
        assert.deepEqual(queried[target].diagnostics, []);
      }
      const tagged = (target, tag, expectedLen) => {
        const matched = queried[target].data.tests.filter(test => test.tags.includes(tag));
        assert.equal(matched.length, expectedLen, `${target} tag=${tag}`);
        return matched;
      };
      const tests = tagged("calcit.core/assert-type", "assert-boundary", 10);
      const returnTests = tagged("calcit.core/hint-fn", "return-boundary", 3);
      const callTests = tagged("calcit.core/hint-fn", "call-boundary", 19);
      const genericTests = tagged("calcit.core/hint-fn", "generic-call-proof", 1);
      const hintTests = tagged("calcit.core/hint-fn", "hint-value-boundary", 3);
      const asyncTests = tagged("calcit.core/hint-fn", "async-return-boundary", 1);
      const quoteTests = tagged("calcit.core/quote", "quote-return-boundary", 3);
      const refTests = tagged("calcit.core/try-decode-map-as", "ref-alias-boundary", 2);
      const tailTests = tagged("calcit.core/foldl-compare", "tail-return-proof", 3);
      const recurTests = queried["calcit.core/recur"].data.tests;
      assert.deepEqual(recurTests.map(test => test.name), [
        "recurs-from-try-and-match-tail-positions",
        "recurs-from-match-tail-position",
      ]);
      assert.deepEqual(recurTests[1].code, recurTests[0].code[2]);
      const restTests = tagged("calcit.core/&str-spaced", "tail-return-proof", 1);
      const formattingTests = tagged("calcit.core/str-spaced", "tail-return-proof", 1);
      const mappingTests = tagged("calcit.core/&list:map", "generic-fold-proof", 1);
      const definitionTests = tagged("calcit.core/&enum:definition", "nominal-definition-proof", 1);
      const assertionTests = tagged("calcit.core/assert=", "tail-return-proof", 1);
      const resultTests = tagged("calcit.core/Result", "nominal-branch-proof", 1);
      tagged("calcit.core/hint-fn", "checked-exit-proof", 1);
      const applyTests = queried["calcit.core/&list:apply"].data.tests.filter(test => test.name === "preserves-homogeneous-function-result-types");
      assert.equal(applyTests.length, 1);
      // `raise-only-return-contract` uses core-only `try` to assert both runtime traps
      // inside `calcit.core` (already executed above via `calcit test --tag checked-exit-proof`);
      // exclude it when replaying in the user namespace `calcit.assert-evidence` under 0.65.0 (#3454).
      runEditsTransaction([
        ["edit", "add-ns", "calcit.assert-evidence"],
        ["edit", "def", "calcit.assert-evidence/run-tests", "--overwrite", "--input-format", "json-ast", "--code",
          JSON.stringify(["defwasm-export", "run-tests", [], ...[...tailTests, ...restTests, ...genericTests, ...formattingTests, ...mappingTests, ...assertionTests, ...resultTests, ...applyTests].map(test => test.code), "1"])],
        ["edit", "schema", "calcit.assert-evidence/run-tests", "--input-format", "cirru", "--code",
          "quote $ Fn (-> Number) (:open :reflect)"],
        ["config", "set", "init-fn", "calcit.assert-evidence/run-tests"],
        ["config", "set", "reload-fn", "calcit.assert-evidence/run-tests"],
      ]);
      const tailOutput = join(project, "tail-exits-js");
      await Promise.all([runAsync(), runAsync("--emit-path", tailOutput, "js")]);
      const tailGenerated = await import(pathToFileURL(join(tailOutput, "calcit.assert-evidence.mjs")).href);
      assert.equal(tailGenerated.run_tests(), 1);
      const scalarTailTests = tailTests.filter(test => test.name === "typed-number-exits");
      assert.equal(scalarTailTests.length, 1);
      setBody(scalarTailTests.map(test => test.code));
      const runTailWasm = async (output) => {
        run("wasm", "--emit-path", output);
        const module = new WebAssembly.Module(await readFile(join(output, "program.wasm")));
        const imports = {};
        for (const item of WebAssembly.Module.imports(module)) {
          assert.equal(item.kind, "function");
          imports[item.module] ??= {};
          imports[item.module][item.name] = () => { throw new Error(`unexpected tail import ${item.module}.${item.name}`); };
        }
        return new WebAssembly.Instance(module, imports).exports["run-tests"]();
      };
      // A fixed-arity local closure with tail recur lowers to a specialized loop.
      assert.equal(await runTailWasm(join(project, "closure-tail-wasm")), 1);
      // Replay the same recurrence as a named function.
      const stepCode = scalarTailTests[0].code[1][0][1];
      assert.equal(stepCode[0], "fn");
      assert.equal(stepCode[2][0], "hint-fn");
      runEditsTransaction([
        ["edit", "def", "calcit.assert-evidence/tail-step", "--input-format", "json-ast", "--code",
          JSON.stringify(["defn", "tail-step", ...stepCode.slice(1)])],
        ["edit", "schema", "calcit.assert-evidence/tail-step", "--input-format", "json-ast", "--code",
          JSON.stringify(stepCode[2][1][0] === "quote" ? stepCode[2][1][1] : stepCode[2][1])],
        ["edit", "def", "calcit.assert-evidence/run-tests", "--overwrite", "--input-format", "json-ast", "--code",
          JSON.stringify(["defwasm-export", "run-tests", [], ["assert=", "0", ["tail-step", "4"]], "1"])],
      ]);
      assert.equal(await runTailWasm(join(project, "tail-exits-wasm")), 1);
      // The 2 `.apply` mixed/open callable-output rejection cases run in-process in
      // `tests/cli_types/known_assertion_rejections_cli.rs`.
      setBody([["str-spaced"]]);
      const [, , shortcutRaw] = await Promise.all([
        assertModesRejected({
          modes: [[], ["--check-only"], ["js"], ["wasm"], ["wasi"]],
          emitPrefix: "empty-format", label: "str-spaced zero args",
          diagnostic: /lack of args in str-spaced/, checkArtifacts: false,
          extraCheck: async ({ output }) => {
            await assert.rejects(readFile(join(output, "program.wasm")), { code: "ENOENT" });
          },
        }),
        runCoreAsync("test", "calcit.core/&list:foldl-shortcut", "--tag", "shortcut-fold-proof", "--require-match"),
        runCoreAsync("query", "def", "calcit.core/&list:foldl-shortcut", "--format", "json"),
        runCoreAsync("test", "calcit.core/&list:foldl-shortcut", "--tag", "open-fold-proof", "--require-match"),
      ]);
      const shortcutResponse = JSON.parse(shortcutRaw);
      const shortcutTests = shortcutResponse.data.tests.filter(test => test.tags.includes("shortcut-fold-proof"));
      assert.equal(shortcutTests.length, 5);
      const openFoldTests = shortcutResponse.data.tests.filter(test => test.tags.includes("open-fold-proof"));
      assert.equal(openFoldTests.length, 3);
      // Audit the typed boundary independently of assert='s generic equality
      // implementation, whose separate core proof obligations remain visible.
      // In user namespaces bare `::` is banned, so only nominal `foldr-shortcut`
      // (`ControlFlow`) runs in `calcit.assert-evidence`; `&list:foldl-shortcut`
      // with bare `::` stays internal to `calcit.core` (verified above).
      const directShortcutTests = shortcutTests.filter(test => test.name === "shortcut-right-order");
      assert.equal(directShortcutTests.length, 1);
      setBody(directShortcutTests.map(test => test.code.slice(0, -1)));
      run("fix", "--rule", "concrete-return-proof-v1", "--ns", "calcit.assert-evidence", "--def", "run-tests", "--format", "edn");
      setBody(directShortcutTests.map(test => test.code));
      const shortcutWasmOutput = join(project, "shortcut-wasm");
      const shortcutOutput = join(project, "shortcut-js-out");
      await Promise.all([
        runAsync("wasm", "--emit-path", shortcutWasmOutput),
        runAsync(),
        runAsync("--emit-path", shortcutOutput, "js"),
      ]);
      const shortcutModule = new WebAssembly.Module(await readFile(join(shortcutWasmOutput, "program.wasm")));
      const shortcutImports = {};
      for (const item of WebAssembly.Module.imports(shortcutModule)) {
        assert.equal(item.kind, "function");
        shortcutImports[item.module] ??= {};
        shortcutImports[item.module][item.name] = () => { throw new Error(`unexpected shortcut import ${item.module}.${item.name}`); };
      }
      assert.equal(new WebAssembly.Instance(shortcutModule, shortcutImports).exports["run-tests"](), 1);
      const shortcutGenerated = await import(pathToFileURL(join(shortcutOutput, "calcit.assert-evidence.mjs")).href);
      assert.equal(shortcutGenerated.run_tests(), 1);
      // The full 26-case shortcut-fold, shadow-proof, exit-proof, open-result,
      // kind-predicate, open-shortcut, alias-proof, and open-fold rejection matrix
      // runs in-process in `tests/cli_types/known_assertion_rejections_cli.rs`.
      // Keep one representative CLI `fix --rule concrete-return-proof-v1` smoke check.
      {
        runEditsTransaction([
          ["edit", "def", "calcit.assert-evidence/open-result", "--input-format", "cirru", "--code",
            "quote $ defn open-result (raw flag) (if flag (Result :ok raw) (Result :err |failed))"],
          ["edit", "schema", "calcit.assert-evidence/open-result", "--input-format", "cirru", "--code",
            "quote $ Fn Dynamic Bool (-> (Result Number String))"],
        ]);
        const original = await readFile(snapshot);
        await assertFixRejected({
          ns: "calcit.assert-evidence", def: "open-result", rule: "concrete-return-proof-v1",
          diagnostic: /E_FN_RETURN_UNPROVEN/, format: "edn", label: "used-open-payload",
        });
        assert.deepEqual(await readFile(snapshot), original);
        runEditsTransaction([
          ["edit", "rm-def", "calcit.assert-evidence/open-result"],
          ["edit", "def", "calcit.assert-evidence/run-tests", "--overwrite", "--input-format", "json-ast", "--code",
            JSON.stringify(["defwasm-export", "run-tests", [], ...refTests.map(test => test.code), "1"])],
        ]);
      }
      const refOutput = join(project, "ref-alias-js");
      const [, openRefJs] = await Promise.all([
        runAsync(),
        spawnAsync(binary, [snapshot, "--emit-path", refOutput, "js"]),
      ]);
      assert.equal(openRefJs.status, 1, "Typed Core IR JS rejects open Ref Dynamic alias test");
      assert.match(openRefJs.stdout + openRefJs.stderr, /Dynamic/);
      setBody([["try-decode-map-as", "&unit", ["::", "'Ref", "'Number"]]]);
      // Perceus WASM supports static typed validation of `try-decode-map-as` into `Ref<T>`.
      const refPerceusOutput = join(project, "ref-decode-perceus-wasm");
      const refPerceus = spawnSync(binary, [snapshot, "wasm", "--emit-path", refPerceusOutput], options);
      if (refPerceus.error) throw refPerceus.error;
      assert.equal(refPerceus.status, 0, `${refPerceus.stdout}\n${refPerceus.stderr}`);
      const userOpenFoldTests = openFoldTests.filter(test => test.name === "open-receiver-ordinary-fold");
      assert.equal(userOpenFoldTests.length, 1);
      setBody(userOpenFoldTests.map(test => test.code.slice(0, -1)));
      run("fix", "--rule", "concrete-return-proof-v1", "--ns", "calcit.assert-evidence", "--def", "run-tests", "--format", "edn");
      setBody(userOpenFoldTests.map(test => test.code));
      const openFoldOutput = join(project, "open-fold-js");
      const [, openFoldJs] = await Promise.all([
        runAsync(),
        spawnAsync(binary, [snapshot, "--emit-path", openFoldOutput, "js"]),
      ]);
      assert.equal(openFoldJs.status, 1, "Typed Core IR JS rejects open Dynamic fold helpers");
      assert.match(openFoldJs.stdout + openFoldJs.stderr, /Dynamic/);
      // Core-only variadic `fn (... & ...)` tests remain valid inside `calcit.core`,
      // but are rejected in user namespaces under 0.65.0 (#3454).
      const coreOnlyVariadicCallTests = new Set([
        "literal-spread-into-rest-local",
        "plain-call-into-rest-local",
        "iife-with-rest-param",
        "iife-rest-param-recur",
        "rest-callee-in-hof",
      ]);
      const userCallTests = callTests.filter(test => !coreOnlyVariadicCallTests.has(test.name));
      const concreteCalls = callTests.filter(test => test.tags.includes("concrete-call-proof"));
      assert.equal(concreteCalls.length, 4);
      setBody(concreteCalls.map(test => test.code));
      run("fix", "--rule", "concrete-return-proof-v1", "--ns", "calcit.assert-evidence", "--def", "run-tests", "--format", "edn");
      const callableTests = callTests.filter(test => ["fixed-callback-call-contract", "typed-callable-to-open-storage"].includes(test.name));
      assert.equal(callableTests.length, 2);
      setBody(callableTests.map(test => test.code));
      run("fix", "--rule", "callable-contract-proof-v1", "--ns", "calcit.assert-evidence", "--def", "run-tests", "--format", "edn");
      setBody([...tests, ...returnTests, ...userCallTests, ...hintTests, ...asyncTests, ...quoteTests].map(test => test.code));
      const output = join(project, "js-out");
      const [, openBoundaryJs] = await Promise.all([
        runAsync(),
        spawnAsync(binary, [snapshot, "--emit-path", output, "js"]),
      ]);
      assert.equal(openBoundaryJs.status, 1, "Typed Core IR JS rejects open Dynamic and runtime quote tests");
      assert.match(openBoundaryJs.stdout + openBoundaryJs.stderr, /Dynamic|Opaque/);
      const openBoundaryNames = new Set([
        "preserves-explicit-open-identity",
        "callable-return-contract",
        "dynamic-storage-return-contract",
        "dynamic-storage-call-contract",
        "checked-number-to-concrete-call",
        "explicit-unit-return-contract",
        "typed-callable-to-open-storage",
        "open-element-narrowed-before-concrete-call",
        "open-element-classified-before-payload",
        "open-element-generic-propagation",
      ]);
      const staticBoundaryTests = [...tests, ...returnTests, ...userCallTests, ...hintTests, ...asyncTests].filter(
        test => !openBoundaryNames.has(test.name),
      );
      setBody(staticBoundaryTests.map(test => test.code));
      run("--emit-path", output, "js");
      const generated = await import(pathToFileURL(join(output, "calcit.assert-evidence.mjs")).href);
      assert.equal(generated.run_tests(), 1);

      // Replay the same Calcit expression as a factory and invoke its async
      // function in JS, where Promise adoption is observable at the host boundary.
      runEditsTransaction([
        ["edit", "def", "calcit.assert-evidence/make-async-tail", "--input-format", "json-ast", "--code",
          JSON.stringify(["defn", "make-async-tail", [], asyncTests[0].code])],
        ["edit", "schema", "calcit.assert-evidence/make-async-tail", "--input-format", "cirru", "--code",
          "quote $ Fn (-> AnyFn) (:open :host)"],
      ]);
      const asyncOutput = join(project, "async-js-out");
      run("--emit-path", asyncOutput, "js");
      const asyncGenerated = await import(pathToFileURL(join(asyncOutput, "calcit.assert-evidence.mjs")).href);
      const pending = asyncGenerated.make_async_tail()(3);
      assert.ok(pending instanceof Promise, "async forwarding must return a Promise, not merely a synchronous value");
      assert.equal(await pending, 3);
      run("edit", "rm-def", "calcit.assert-evidence/make-async-tail");

      const scalar = tests.filter(test => test.tags.includes("assert-scalar-wasm"));
      assert.equal(scalar.length, 4);
      const imports = await evidenceScalarImports(scalar);

      // The scalar ABI aliases nil/false/zero. Check rejection at the host
      // boundary because WASM cannot run the Calcit `try` assertion itself.
      // Generic Number calls must specialize, rather than trap with bad keys.
      const enumKeyTarget = "calcit.assert-evidence/enum-key";
      const enumKeyCode = ["defn", "enum-key", ["value", "key"], [".contains?", "value", "key"]];
      const enumKeySchema = ["::", "'Fn", ["{}", [":generics", ["[]", "'T", "'K"]],
        [":where", ["{}", ["'T", ["[]", "'Contains"]]]],
        [":args", ["[]", "'T", "'K"]], [":return", "'Bool"]]];
      const enumKeyCases = [
        ["zero", "0", true], ["negative-zero", "-0", true], ["fraction", "1.5", true],
        ["unit", "&unit", false], ["false", "false", false], ["true", "true", false],
        ["string", "|0", false], ["tag", ":zero", false],
      ];
      const enumKeyOperations = [
        ["edit", "def", enumKeyTarget, "--input-format", "json-ast", "--code", JSON.stringify(enumKeyCode)],
        ["edit", "schema", enumKeyTarget, "--input-format", "json-ast", "--code", JSON.stringify(enumKeySchema)],
      ];
      for (const [name, key] of enumKeyCases) {
        enumKeyOperations.push(
          ["edit", "def", `calcit.assert-evidence/enum-key-${name}`, "--input-format", "json-ast", "--code",
            JSON.stringify(["defwasm-export", `enum-key-${name}`, [], ["enum-key", ["Option", ":some", "1"], key]])],
          ["edit", "schema", `calcit.assert-evidence/enum-key-${name}`, "--input-format", "cirru", "--code",
            "quote $ Fn (-> Bool)"],
        );
      }
      const enumKeyTransaction = JSON.stringify(enumKeyOperations);
      const enumKeyPreview = JSON.parse(run("edit", "transaction", "--code", enumKeyTransaction, "--dry-run", "--format", "json"));
      run("edit", "transaction", "--code", enumKeyTransaction, "--expect-revision", enumKeyPreview.scoped_revision, "--format", "edn");
      const enumKeySource = await readFile(snapshot);
      const enumKeyJsOutput = join(project, "enum-key-js");
      const enumKeyWasmOutput = join(project, "enum-key-wasm");
      const [enumKeyDefRaw] = await Promise.all([
        runAsync("query", "def", enumKeyTarget, "--format", "json"),
        runAsync("--emit-path", enumKeyJsOutput, "js"),
        runAsync("wasm", "--emit-path", enumKeyWasmOutput),
      ]);
      assert.deepEqual(JSON.parse(enumKeyDefRaw).data.code, enumKeyCode);
      const enumKeyJs = await import(pathToFileURL(join(enumKeyJsOutput, "calcit.assert-evidence.mjs")).href);
      const enumKeyModule = new WebAssembly.Module(await readFile(join(enumKeyWasmOutput, "program.wasm")));
      const enumKeyWasm = new WebAssembly.Instance(enumKeyModule, imports);
      await mapLimit(enumKeyCases, 4, async ([name, , valid]) => {
        const target = `calcit.assert-evidence/enum-key-${name}`;
        const native = await spawnAsync(binary, [snapshot, "--init-fn", target, "--reload-fn", target]);
        assert.equal(native.error, undefined);
        assert.equal(native.status, valid ? 0 : 1, `${target}: ${native.stdout}\n${native.stderr}`);
        if (valid) {
          assert.equal(enumKeyJs[`enum_key_${name.replaceAll("-", "_")}`](), true, target);
          assert.equal(enumKeyWasm.exports[`enum-key-${name}`](), 1, target);
        } else {
          assert.match(native.stderr, /Enum \.contains\? expected a Number index/);
          assert.throws(() => enumKeyJs[`enum_key_${name}`](), Error, target);
          assert.throws(() => enumKeyWasm.exports[`enum-key-${name}`](), WebAssembly.RuntimeError, target);
        }
      });
      assert.deepEqual(await readFile(snapshot), enumKeySource);
      const enumKeyCleanup = JSON.stringify([enumKeyTarget, ...enumKeyCases.map(([name]) => `calcit.assert-evidence/enum-key-${name}`)]
        .map(target => ["edit", "rm-def", target]));
      const enumKeyCleanupPreview = JSON.parse(run("edit", "transaction", "--code", enumKeyCleanup, "--dry-run", "--format", "json"));
      run("edit", "transaction", "--code", enumKeyCleanup, "--expect-revision", enumKeyCleanupPreview.scoped_revision, "--format", "edn");
    },
    async () => {
      const { scalar, imports } = await replayEvidence("scalar");
      // Unsupported runtime data must fail codegen, not become a zero result.
      // Native execution verifies all 11 source expressions in one run; WASM codegen
      // rejections run concurrently on isolated copies.
      const wasmRejectedCases = [
        ["runtime-quote", ["quote", ["+", "1", "2"]], /unsupported runtime quote value in WASM/],
        ["runtime-quasiquote", ["quasiquote", ["+", "1", "2"]], /unsupported runtime quasiquote value in WASM/],
        ["runtime-format", ["format-to-lisp", "42"], /unsupported runtime format-to-lisp in WASM/],
        ["value-print", ["to-lispy-string", "42"], /unsupported CalcitProc `to-lispy-string` in Perceus RC WASM/],
        ["host-os", ["&get-os"], /unsupported proc in WASM: &get-os/],
        ["runtime-backend", ["&get-calcit-backend"], /unsupported proc in WASM: &get-calcit-backend/],
        ["runtime-enum-validation", ["&enum:validate", ["Option", ":some", "3"], ":some"], /runtime enum validation is not supported in WASM/],
        ["runtime-builtin-registration", ["register-calcit-builtin-impls", ["format-to-lisp", "42"]], /runtime builtin impl registration must be eliminated before WASM codegen/],
        ["definition-doc", ["&get-def-doc", "|calcit.core/inc"], /unsupported proc in WASM: &get-def-doc/],
        ["definition-schema", ["&get-def-schema", "|calcit.core/inc"], /unsupported proc in WASM: &get-def-schema/],
        ["branch-format", ["if", "true", ["format-to-lisp", "42"], "|fallback"], /unsupported runtime format-to-lisp in WASM/],
      ];
      setBody(wasmRejectedCases.map(([, expr]) => expr));
      run();
      await mapLimit(wasmRejectedCases, 4, async ([name, expression, diagnostic]) => {
        const caseSnap = join(project, `${name}.cirru`);
        await copyFile(snapshot, caseSnap);
        runEditsTransaction([
          ["edit", "def", "calcit.assert-evidence/run-tests", "--overwrite", "--input-format", "json-ast", "--code",
            JSON.stringify(["defwasm-export", "run-tests", [], expression, "1"])],
        ], caseSnap);
        const rejectedOutput = join(project, name);
        const rejected = await spawnAsync(binary, [caseSnap, "wasm", "--emit-path", rejectedOutput]);
        assert.equal(rejected.error, undefined);
        assert.notEqual(rejected.status, 0, `${name} must fail before artifact emission`);
        assert.match(rejected.stderr, diagnostic);
        assert.match(rejected.stderr, /calcit\.assert-evidence\/run-tests/);
        await assert.rejects(readFile(join(rejectedOutput, "program.wasm")), { code: "ENOENT" });
      });

      runEdits(placeholderFormatEdits);
      await Promise.all([
        ["helper-format", ["format-value"]],
        ["indirect-helper-format", ["let", [["callback", "format-value"]], ["callback"]]],
      ].map(async ([name, expression]) => {
        const caseSnap = join(project, `${name}.cirru`);
        await copyFile(snapshot, caseSnap);
        runEditsTransaction([
          ["edit", "def", "calcit.assert-evidence/run-tests", "--overwrite", "--input-format", "json-ast", "--code",
            JSON.stringify(["defwasm-export", "run-tests", [], expression, "1"])],
        ], caseSnap);
        const helperOutput = join(project, name);
        const [nativeOk, helperRejected] = await Promise.all([
          spawnAsync(binary, [caseSnap]),
          spawnAsync(binary, [caseSnap, "wasm", "--emit-path", helperOutput]),
        ]);
        assert.equal(nativeOk.error, undefined);
        assert.equal(nativeOk.status, 0, `${name} native: ${nativeOk.stderr}`);
        assert.equal(helperRejected.error, undefined);
        assert.notEqual(helperRejected.status, 0, "a reachable failed helper must reject before runtime");
        assert.match(helperRejected.stderr, /reachable `calcit\.placeholder-helper\/format-value` cannot compile/);
        assert.match(helperRejected.stderr, /unsupported runtime format-to-lisp in WASM/);
        await assert.rejects(readFile(join(helperOutput, "program.wasm")), { code: "ENOENT" });
      }));

      // Leaving the same helper uncalled must not block a supported export.
      setBody(scalar.map(test => test.code));
      const supportedOutput = join(project, "uncalled-helper");
      run("wasm", "--emit-path", supportedOutput);
      const supportedModule = new WebAssembly.Module(await readFile(join(supportedOutput, "program.wasm")));
      assert.equal(new WebAssembly.Instance(supportedModule, imports).exports["run-tests"](), 1);

      runEdits([
        ...placeholderDoEdits,
        ["edit", "def", "calcit.assert-evidence/run-tests", "--overwrite", "--input-format", "json-ast", "--code",
          JSON.stringify(["defwasm-export", "run-tests", [], ["assert=", "42", ["let", [["callback", "helper/do"]], ["callback"]]], "1"])],
      ]);
      const namedDoOutput = join(project, "named-do-function");
      await Promise.all([
        runAsync("test", "calcit.assert-evidence/run-tests", "--require-match"),
        runAsync(),
        runAsync("wasm", "--emit-path", namedDoOutput),
      ]);
      const namedDoModule = new WebAssembly.Module(await readFile(join(namedDoOutput, "program.wasm")));
      assert.equal(new WebAssembly.Instance(namedDoModule, imports).exports["run-tests"](), 1);

      runEdits([
        ...storedQuoteEdits,
        ["edit", "def", "calcit.assert-evidence/run-tests", "--overwrite", "--input-format", "json-ast", "--code",
          JSON.stringify(["defwasm-export", "run-tests", [], "helper/stored-quote", "1"])],
      ]);
      const valueOutput = join(project, "imported-quote");
      const [, valueRejected] = await Promise.all([
        runAsync(),
        spawnAsync(binary, [snapshot, "wasm", "--emit-path", valueOutput]),
      ]);
      assert.equal(valueRejected.error, undefined);
      assert.notEqual(valueRejected.status, 0);
      assert.match(valueRejected.stderr, /unsupported runtime quote value in WASM/);
      assert.match(valueRejected.stderr, /imported value `calcit\.placeholder-helper\/stored-quote`/);
      await assert.rejects(readFile(join(valueOutput, "program.wasm")), { code: "ENOENT" });

      // Exercise both runtime-selected branches and distinguish legitimate zero.
      runEditsTransaction([
        ["edit", "def", "calcit.assert-evidence/run-tests", "--overwrite", "--input-format", "cirru", "--code",
          "quote $ defwasm-export run-tests (flag) $ if flag 0 7"],
        ["edit", "schema", "calcit.assert-evidence/run-tests", "--input-format", "cirru", "--code",
          "quote $ Fn Bool (-> Number)"],
      ]);
      const parameterOutput = join(project, "runtime-parameter");
      run("wasm", "--emit-path", parameterOutput);
      const parameterModule = new WebAssembly.Module(await readFile(join(parameterOutput, "program.wasm")));
      const parameterWasm = new WebAssembly.Instance(parameterModule, imports);
      assert.equal(parameterWasm.exports["run-tests"](1), 0);
      assert.equal(parameterWasm.exports["run-tests"](0), 7);

      runEditsTransaction([
        ["edit", "def", "calcit.assert-evidence/run-tests", "--overwrite", "--input-format", "cirru", "--code",
          "quote $ defwasm-export run-tests (flag) $ if flag &unit &unit"],
        ["edit", "schema", "calcit.assert-evidence/run-tests", "--input-format", "cirru", "--code",
          "quote $ Fn Bool (-> Unit)"],
      ]);
      const unitOutput = join(project, "legitimate-unit");
      run("wasm", "--emit-path", unitOutput);
      const unitModule = new WebAssembly.Module(await readFile(join(unitOutput, "program.wasm")));
      const unitWasm = new WebAssembly.Instance(unitModule, imports);
      assert.equal(unitWasm.exports["run-tests"](1), 0);
      assert.equal(unitWasm.exports["run-tests"](0), 0);

      runEditsTransaction([
        ["edit", "def", "calcit.assert-evidence/run-tests", "--overwrite", "--input-format", "cirru", "--code",
          "quote $ defwasm-export run-tests (flag) $ if flag (format-to-lisp 42) |fallback"],
        ["edit", "schema", "calcit.assert-evidence/run-tests", "--input-format", "cirru", "--code",
          "quote $ Fn Bool (-> String)"],
      ]);
      const branchRejected = spawnSync(binary, [snapshot, "wasm", "--emit-path", join(project, "parameter-format")], options);
      assert.equal(branchRejected.error, undefined);
      assert.notEqual(branchRejected.status, 0);
      assert.match(branchRejected.stderr, /unsupported runtime format-to-lisp in WASM/);
      await assert.rejects(readFile(join(project, "parameter-format", "program.wasm")), { code: "ENOENT" });
      runEditsTransaction([
        ["edit", "def", "calcit.assert-evidence/run-tests", "--overwrite", "--input-format", "json-ast", "--code",
          JSON.stringify(["defwasm-export", "run-tests", [], ...scalar.map(test => test.code), "1"])],
        ["edit", "schema", "calcit.assert-evidence/run-tests", "--input-format", "cirru", "--code",
          "quote $ Fn (-> Number) (:open :reflect)"],
        ...callValueEdits,
      ]);
      run("test", "calcit.assert-evidence/run-tests", "--require-match");
      for (const [idx, expression] of ["config/site :storage-key", "let ((value config/site)) (value :storage-key)"].entries()) {
        run("edit", "def", "calcit.assert-evidence/run-tests", "--overwrite", "--input-format", "cirru", "--code",
          `quote $ defwasm-export run-tests () (${expression}) 1`);
        await assertModesRejected({
          modes: [["--check-only"], ["js"], ["wasm"], ["wasi"]],
          emitPrefix: `non-callable-${idx}`, label: expression,
          diagnostic: /non-function.*map</, checkArtifacts: false,
          extraCheck: async ({ output, result }) => {
            assert.match(`${result.stdout}\n${result.stderr}`, /calcit\.assert-evidence\/run-tests/);
            await assert.rejects(readFile(join(output, "program.wasm")), { code: "ENOENT" });
          },
        });
      }

      // The full 42-case shared-preprocessor rejection matrix runs in-process in
      // `tests/cli_types/known_assertion_rejections_cli.rs`. Keep one representative
      // CLI smoke check across all 7 backend modes to verify exit codes and artifact isolation.
      const output = join(project, "js-out");
      run("edit", "def", "calcit.assert-evidence/run-tests", "--overwrite", "--input-format", "cirru", "--code",
        "quote $ defwasm-export run-tests () (assert-type |hello 'Number) 1");
      {
        const modes = [[], ["--check-only"], ["js"], ["wasm"], ["wasm", "--check-only"], ["wasi"], ["wasi", "--check-only"]];
        const modeOutputs = modes.map((mode) => join(output, mode.join("-") || "native"));
        const runs = await Promise.all(modes.map((mode, index) => spawnAsync(binary, ["--emit-path", modeOutputs[index], snapshot, ...mode])));
        for (const [index, mode] of modes.entries()) {
          const result = runs[index];
          if (result.error) throw result.error;
          assert.equal(result.status, 1, `assert-type |hello 'Number ${mode}\n${result.stdout}\n${result.stderr}`);
          const diagnostics = `${result.stdout}\n${result.stderr}`;
          assert.ok(diagnostics.includes("E_ASSERT_TYPE_MISMATCH"), `${mode}\n${diagnostics}`);
          assert.ok(diagnostics.includes("calcit.assert-evidence/run-tests"), diagnostics);
          assert.ok(/preprocessing|(?:warnings|errors), (?:runner|codegen) blocked/.test(diagnostics), diagnostics);
          if (mode.includes("wasm") || mode.includes("wasi")) {
            await assert.rejects(readFile(join(modeOutputs[index], "program.wasm")), { code: "ENOENT" });
          }
        }
      }
      runEdits(nominalWriteEdits);
      const [, nominalQueryRaw] = await Promise.all([
        runAsync("test", "calcit.assert-evidence/write-count", "--tag", "nominal-write", "--require-match"),
        runAsync("query", "def", "calcit.assert-evidence/write-count", "--format", "json"),
      ]);
      const nominalTests = JSON.parse(nominalQueryRaw).data.tests.filter(test => test.tags.includes("nominal-write"));
      assert.equal(nominalTests.length, 1);
      setBody(nominalTests.map(test => test.code));
      const nominalOutput = join(project, "nominal-write-js");
      const nominalWasmOutput = join(project, "nominal-write-wasm");
      await Promise.all([
        runAsync("fix", "--rule", "nominal-write-proof-v1", "--ns", "calcit.assert-evidence", "--def", "write-count", "--format", "edn"),
        runAsync(),
        runAsync("--emit-path", nominalOutput, "js"),
        runAsync("wasm", "--emit-path", nominalWasmOutput),
      ]);
      const nominalJs = await import(pathToFileURL(join(nominalOutput, "calcit.assert-evidence.mjs")).href);
      assert.equal(nominalJs.run_tests(), 1);
      const nominalModule = new WebAssembly.Module(await readFile(join(nominalWasmOutput, "program.wasm")));
      assert.equal(new WebAssembly.Instance(nominalModule, imports).exports["run-tests"](), 1);
    },
    async () => {
      await replayEvidence("nominal");
      const nominalWasmOutput = join(project, "nominal-write-wasm");
      // Recursive nominal fields must be checked after nested constructors lower.
      // This is the shared Respo #194 boundary, not a consumer-specific rule (#1553).
      const recursiveSetupEdits = [
        ["edit", "add-ns", "calcit.constructor-wrappers"],
        ["edit", "def", "calcit.constructor-wrappers/ImportedShape", "--input-format", "cirru", "--code",
          "quote $ defstruct ImportedShape (:left Number) (:right Number)"],
        ["edit", "schema", "calcit.constructor-wrappers/ImportedShape", "--input-format", "cirru", "--code", "quote 'StructDef"],
        ...[["empty-tree", "Option :none"], ["open-tree", "Option :some 1"]].flatMap(([name, expression]) => [
          ["edit", "def", `calcit.constructor-wrappers/${name}`, "--input-format", "cirru", "--code",
            `quote $ defn ${name} () $ ${expression}`],
          ["edit", "schema", `calcit.constructor-wrappers/${name}`, "--input-format", "cirru", "--code",
            "quote $ Fn (-> $ Option Dynamic)"],
        ]),
        ["edit", "add-import", "calcit.assert-evidence", "--input-format", "cirru", "--code",
          "quote $ calcit.constructor-wrappers :as wrappers"],
      ];
      for (const [name, code, schema] of [
        ["RecursiveNode", "defenum RecursiveNode (:element calcit.assert-evidence/RecursiveElement) (:component calcit.assert-evidence/RecursiveComponent)", "'EnumDef"],
        ["RecursivePair", "defstruct RecursivePair (:key Dynamic) (:node calcit.assert-evidence/RecursiveNode)", "'StructDef"],
        ["RecursiveElement", "defstruct RecursiveElement (:children $ :: 'List 'calcit.assert-evidence/RecursivePair)", "'StructDef"],
        ["RecursiveComponent", "defstruct RecursiveComponent (:tree $ :: 'Option 'calcit.assert-evidence/RecursiveNode)", "'StructDef"],
        ["RecursiveSignal", "defenum RecursiveSignal ([] T) (:idle) (:data T)", "'EnumDef"],
        ["RecursiveSignalHolder", "defstruct RecursiveSignalHolder (:signal $ :: 'calcit.assert-evidence/RecursiveSignal 'calcit.assert-evidence/RecursiveNode)", "'StructDef"],
        ["make-open-signal", "defn make-open-signal () $ RecursiveSignal :data 1", ":: 'Fn $ {} (:args $ []) (:return $ :: 'calcit.assert-evidence/RecursiveSignal 'Dynamic)"],
        ["RecursiveCell", "defstruct RecursiveCell ([] T) (:value T)", "'StructDef"],
        ["BroadNodeHolder", "defstruct BroadNodeHolder (:cell $ :: 'calcit.assert-evidence/RecursiveCell 'AnyStruct) (:tree $ :: 'Option 'AnyStruct)", "'StructDef"],
        ["SpecificNodeHolder", "defstruct SpecificNodeHolder (:cell $ :: 'calcit.assert-evidence/RecursiveCell 'calcit.assert-evidence/RecursiveElement) (:tree $ :: 'Option 'calcit.assert-evidence/RecursiveElement)", "'StructDef"],
        ["make-broad-element", "defn make-broad-element () $ RecursiveElement :children $ []", ":: 'Fn $ {} (:args $ []) (:return 'AnyStruct) (:open :reflect)"],
        ["make-empty-tree", "defn make-empty-tree () $ Option :none", ":: 'Fn $ {} (:args $ []) (:return $ :: 'Option 'Dynamic) (:open :reflect)"],
        ["make-open-tree", "defn make-open-tree () $ Option :some 1", ":: 'Fn $ {} (:args $ []) (:return $ :: 'Option 'Dynamic) (:open :reflect)"],
        ["make-open-number", "defn make-open-number () 1", ":: 'Fn $ {} (:args $ []) (:return 'Dynamic) (:open :reflect)"],
        ["CallbackHolder", "defstruct CallbackHolder (:handler $ :: 'Fn $ {} (:args $ [] 'Number) (:return 'Number))", "'StructDef"],
        ["NullishCallbackHolder", "defstruct NullishCallbackHolder (:handler $ :: 'JsNullish $ :: 'Fn $ {} (:args $ [] 'Number) (:return 'Number))", "'StructDef"],
        ["imported-component", "defn imported-component (flag) $ RecursiveComponent :tree $ if flag (wrappers/empty-tree) (Option :some (RecursiveNode :element (RecursiveElement :children ([]))))", ":: 'Fn $ {} (:args $ [] 'Bool) (:return 'calcit.assert-evidence/RecursiveComponent)"],
        ["joined-local-component", "defn joined-local-component (flag) $ let ((absent-tree (Option :none))) (RecursiveComponent :tree (if flag absent-tree (Option :some (RecursiveNode :element (RecursiveElement :children ([]))))))", ":: 'Fn $ {} (:args $ [] 'Bool) (:return 'calcit.assert-evidence/RecursiveComponent)"],
        ["folded-component", "defn folded-component (flag) $ RecursiveComponent :tree $ .fold (if flag (Option :some true) (Option :none)) (fn () $ wrappers/empty-tree) (fn (present?) $ Option :some $ RecursiveNode :element $ RecursiveElement :children $ [])", ":: 'Fn $ {} (:args $ [] 'Bool) (:return 'calcit.assert-evidence/RecursiveComponent)"],
        ["folded-signal", "defn folded-signal (flag) $ RecursiveSignalHolder :signal $ .fold (if flag (Option :some true) (Option :none)) (fn () $ RecursiveSignal :data $ RecursiveNode :element $ RecursiveElement :children $ []) (fn (present?) $ RecursiveSignal :idle)", ":: 'Fn $ {} (:args $ [] 'Bool) (:return 'calcit.assert-evidence/RecursiveSignalHolder)"],
        ["folded-open", "defn folded-open (flag) $ .fold (if flag (Option :some true) (Option :none)) (fn () $ Option :none) (fn (present?) $ make-open-number)", ":: 'Fn $ {} (:args $ [] 'Bool) (:return 'Dynamic)"],
        ["loop-component", "defn loop-component (flag) $ loop ((remaining (if flag 1 0)) (tree (Option :none))) (if (&> remaining 0) (recur (dec remaining) (Option :some (RecursiveNode :element (RecursiveElement :children ([]))))) (RecursiveComponent :tree tree))", ":: 'Fn $ {} (:args $ [] 'Bool) (:return 'calcit.assert-evidence/RecursiveComponent)"],
        ["loop-signal", "defn loop-signal (flag) $ loop ((remaining (if flag 1 0)) (signal (RecursiveSignal :idle))) (if (&> remaining 0) (let ((next (RecursiveSignal :data (RecursiveNode :element (RecursiveElement :children ([])))))) (recur (dec remaining) next)) (RecursiveSignalHolder :signal signal))", ":: 'Fn $ {} (:args $ [] 'Bool) (:return 'calcit.assert-evidence/RecursiveSignalHolder)"],
        ["loop-alias", "defn loop-alias () $ let ((absent (Option :none))) (loop ((n 0) (value absent)) (if (&< n 1) (let ((next (Option :some 7)) (alias next)) (recur 1 alias)) (.unwrap-or value 0)))", ":: 'Fn $ {} (:args $ []) (:return 'Number)"],
        ["loop-propagated", "defn loop-propagated () $ loop ((n 0) (left (Option :none)) (right (Option :none))) (if (&< n 2) (recur (inc n) (Option :some 7) left) (.unwrap-or right 0))", ":: 'Fn $ {} (:args $ []) (:return 'Number)"],
        ["loop-matched", "defn loop-matched () $ loop ((value (Option :none))) (match value ((:none) (recur (Option :some 7))) ((:some payload) (+ payload 1)))", ":: 'Fn $ {} (:args $ []) (:return 'Number)"],
        ["loop-asserted", "defn loop-asserted () $ loop ((n 0) (value (Option :none))) (assert-type value (:: 'Option 'Number)) (if (&< n 1) (recur 1 (Option :some 7)) (value .unwrap-or 0))", ":: 'Fn $ {} (:args $ []) (:return 'Number)"],
        ["loop-once-log", "defmacro loop-once-log () (println |loop-expansion-token) (quasiquote 7)", ":: 'Macro $ {} (:required $ []) (:capabilities $ #{} :log) (:expansion $ :: 'Expr 'Number)"],
        ["require-string-expression", "defmacro require-string-expression (value) (quasiquote 42)", ":: 'Macro $ {} (:required $ [] $ :: 'Expr 'String) (:expansion $ :: 'Expr 'Number)"],
        ["require-string-option", "defmacro require-string-option (value) (quasiquote 42)", ":: 'Macro $ {} (:required $ [] $ :: 'Expr $ :: 'Option 'String) (:expansion $ :: 'Expr 'Number)"],
        ["string-option-recur", "defmacro string-option-recur (value replacement pending?) (let ((flag? (fn (v) (hint-fn $ Fn Dynamic (-> Bool) (:open :reflect)) (and (bool? v) v)))) (if (flag? pending?) (recur replacement replacement false) (quasiquote 42)))", ":: 'Macro $ {} (:required $ [] (:: 'Expr (:: 'Option 'String)) 'Syntax 'Syntax) (:expansion $ :: 'Expr 'Number)"],
        ["string-option-result", "defmacro string-option-result (value) , value", ":: 'Macro $ {} (:required $ [] 'Syntax) (:expansion $ :: 'Expr $ :: 'Option 'String)"],
        ["string-option-head", "defmacro string-option-head (value) (quasiquote $ fn () 42)", ":: 'Macro $ {} (:required $ [] $ :: 'Expr $ :: 'Option 'String) (:expansion $ :: 'Expr $ :: 'Fn $ {} (:args $ []) (:return 'Number))"],
        ["string-option-type", "defmacro string-option-type (value) (quasiquote Option)", ":: 'Macro $ {} (:required $ [] $ :: 'Expr $ :: 'Option 'String) (:expansion $ :: 'Expr 'EnumDef)"],
        ["loop-generic-identity", "defmacro loop-generic-identity (value) , value", ":: 'Macro $ {} (:generics $ [] 'T) (:required $ [] $ :: 'Expr 'T) (:expansion $ :: 'Expr 'T)"],
        ["loop-occurrence-log", "defmacro loop-occurrence-log () (println |loop-occurrence-token) (quasiquote 7)", ":: 'Macro $ {} (:required $ []) (:capabilities $ #{} :log) (:expansion $ :: 'Expr 'Number)"],
        ["loop-assertion-source", "defmacro loop-assertion-source (value) (println |loop-assertion-token) , value", ":: 'Macro $ {} (:generics $ [] 'T) (:required $ [] $ :: 'Expr 'T) (:capabilities $ #{} :log) (:expansion $ :: 'Expr 'T)"],
        ["loop-repeat-source", "defmacro loop-repeat-source (form) (quasiquote $ &let () (~ form) (~ form))", ":: 'Macro $ {} (:required $ [] 'Syntax) (:expansion $ :: 'Expr 'Number)"],
        ["loop-duplicated-effects", "defn loop-duplicated-effects () $ loop ((n 0) (value (Option :none))) (if (&< n 1) (recur 1 (Option :some (loop-repeat-source (loop-occurrence-log)))) (value .unwrap-or 0))", ":: 'Fn $ {} (:args $ []) (:return 'Number)"],
        ["loop-captured-effects", "defn loop-captured-effects () $ loop ((n 0) (value (Option :none))) (let ((render (fn () (loop-occurrence-log)))) (if (&< n 1) (recur 1 (Option :some (render))) (value .unwrap-or 0)))", ":: 'Fn $ {} (:args $ []) (:return 'Number)"],
        ["loop-head-effects", "defn loop-head-effects () $ loop ((n 0) (value (Option :none))) (if (&< n 1) (recur 1 (Option :some ((fn () (loop-occurrence-log))))) (value .unwrap-or 0))", ":: 'Fn $ {} (:args $ []) (:return 'Number)"],
        ["first-method-direct", "defn first-method-direct () $ loop ((n 0) (value (Option :none))) (if (&< n 1) (recur 1 (Option :some 7)) ((value .unwrap) .to-string))", ":: 'Fn $ {} (:args $ []) (:return 'String)"],
        ["first-method-reversed", "defn first-method-reversed () $ loop ((n 0) (value (Option :none))) (if (&>= n 1) ((value .unwrap) .to-string) (recur 1 (Option :some 7)))", ":: 'Fn $ {} (:args $ []) (:return 'String)"],
        ["first-method-alias", "defn first-method-alias () $ loop ((n 0) (value (Option :none))) (let ((alias value)) (if (&< n 1) (recur 1 (Option :some 7)) ((alias .unwrap) .to-string)))", ":: 'Fn $ {} (:args $ []) (:return 'String)"],
        ["first-method-captured", "defn first-method-captured () $ loop ((n 0) (value (Option :none))) (let ((render (fn () ((value .unwrap) .to-string)))) (if (&< n 1) (recur 1 (Option :some 7)) (render)))", ":: 'Fn $ {} (:args $ []) (:return 'String)"],
        ["first-method-shadowed", "defn first-method-shadowed () $ loop ((n 0) (value (Option :none))) (let ((alias value) (value (Option :some |shadow))) (assert= |shadow ((value .unwrap) .to-string)) (if (&< n 1) (recur 1 (Option :some 7)) ((alias .unwrap) .to-string)))", ":: 'Fn $ {} (:args $ []) (:return 'String)"],
        ["first-method-effects", "defn first-method-effects () $ loop ((n 0) (value (Option :none))) (if (&< n 1) (recur 1 (Option :some (loop-occurrence-log))) ((value .unwrap) .to-string))", ":: 'Fn $ {} (:args $ []) (:return 'String)"],
        ["first-method-forwarded", "defn first-method-forwarded () $ loop ((n 0) (left (Option :none)) (right (Option :none))) (if (&< n 2) (recur (inc n) (Option :some 7) left) ((right .unwrap) .to-string))", ":: 'Fn $ {} (:args $ []) (:return 'String)"],
        ["first-method-staged", "defn first-method-staged () $ loop ((n 0) (left (Option :none)) (right (Option :none))) (if (&< n 1) (recur 1 (Option :some 7) right) (if (&< n 2) (recur 2 left (Option :some (left .unwrap))) ((right .unwrap) .to-string)))", ":: 'Fn $ {} (:args $ []) (:return 'String)"],
        ["first-method-match-join", "defn first-method-match-join () $ loop ((n 0) (value (Option :none))) (let ((next (match value ((:none) (Option :some 7)) ((:some payload) value)))) (if (&< n 1) (recur 1 next) ((value .unwrap) .to-string)))", ":: 'Fn $ {} (:args $ []) (:return 'String)"],
        ["first-method-if-join", "defn first-method-if-join () $ loop ((n 0) (value (Option :none))) (let ((next (if (&>= n 1) value (Option :some 7)))) (if (&< n 1) (recur 1 next) ((value .unwrap) .to-string)))", ":: 'Fn $ {} (:args $ []) (:return 'String)"],
        ["first-method-open-seven", "defn first-method-open-seven () 7", ":: 'Fn $ {} (:args $ []) (:return 'Dynamic)"],
        ["first-method-independent-boundary", "defn first-method-independent-boundary () $ loop ((n 0) (value (Option :none))) (if (&< n 1) (recur 1 (Option :some (assert-type (first-method-open-seven) 'Number))) ((value .unwrap) .to-string))", ":: 'Fn $ {} (:args $ []) (:return 'String)"],
        ["loop-expansion-once", "defn loop-expansion-once () $ loop ((n 0) (value (Option :none))) (if (&< n 1) (recur 1 (Option :some (loop-once-log))) (value .unwrap-or 0))", ":: 'Fn $ {} (:args $ []) (:return 'Number)"],
        ["recursive-count", `defn recursive-count (node)
  match node
    (:element element)
      inc $ foldl (:children element) 0 $ fn (total pair)
        + total $ recursive-count $ :node pair
    (:component component)
      match (:tree component)
        (:none) 0
        (:some child) $ recursive-count child`, ":: 'Fn $ {} (:args $ [] 'calcit.assert-evidence/RecursiveNode) (:return 'Number)"],
      ]) {
        recursiveSetupEdits.push(
          ["edit", "def", `calcit.assert-evidence/${name}`, "--input-format", "cirru", "--code", `quote $ ${code}`],
          ["edit", "schema", `calcit.assert-evidence/${name}`, "--input-format", "cirru", "--code",
            `quote ${schema.startsWith("::") ? "$ " : ""}${schema}`],
        );
      }
      recursiveSetupEdits.push(
        ["edit", "add-test", "calcit.assert-evidence/recursive-count", "recursive-nominal-fields", "--tags", "recursive-fields",
          "--input-format", "cirru", "--code", `quote $ let
    leaf $ RecursiveElement :children $ []
    wrapped $ RecursiveNode :element leaf
    present $ RecursiveComponent :tree $ Option :some wrapped
    absent $ RecursiveComponent :tree $ Option :none
    absent-tree $ Option :none
    absent-alias absent-tree
    local-absent $ RecursiveComponent :tree absent-alias
    folded-tree $ if true (Option :none) (Option :some wrapped)
    folded-absent $ RecursiveComponent :tree folded-tree
    imported-tree $ wrappers/empty-tree
    local-imported $ RecursiveComponent :tree imported-tree
    idle-signal $ RecursiveSignal :idle
    signal-holder $ RecursiveSignalHolder :signal idle-signal
    node-cell $ ref $ assert-type (Option :none) $ :: 'Option 'calcit.assert-evidence/RecursiveNode
    from-wrapper $ RecursiveComponent :tree $ make-empty-tree
    from-import $ RecursiveComponent :tree $ wrappers/empty-tree
    broad $ BroadNodeHolder :cell (RecursiveCell :value leaf) :tree $ Option :some leaf
    callback $ CallbackHolder :handler $ fn (value) $ inc value
    literal-callback $ CallbackHolder :handler $ fn (value) $ inc value
    parent $ RecursiveElement :children
      []
        RecursivePair :key |string-key :node $ RecursiveNode :component present
        RecursivePair :key :tag-key :node $ RecursiveNode :component absent
        RecursivePair :key 2 :node wrapped
  assert= 3 $ recursive-count $ RecursiveNode :element parent
  assert= 0 $ recursive-count $ RecursiveNode :component absent
  assert= 0 $ recursive-count $ RecursiveNode :component local-absent
  assert= 0 $ recursive-count $ RecursiveNode :component folded-absent
  assert= 0 $ recursive-count $ RecursiveNode :component local-imported
  reset! node-cell $ Option :some wrapped
  assert= 1 $ recursive-count $ RecursiveNode :component $ RecursiveComponent :tree $ deref node-cell
  assert= 7 $ match (:signal signal-holder) ((:idle) 7) ((:data node) (recursive-count node))
  assert= 0 $ recursive-count $ RecursiveNode :component from-wrapper
  assert= 0 $ recursive-count $ RecursiveNode :component from-import
  assert= 1 $ recursive-count $ RecursiveNode :component $ imported-component false
  assert= 0 $ recursive-count $ RecursiveNode :component $ imported-component true
  assert= 1 $ recursive-count $ RecursiveNode :component $ joined-local-component false
  assert= 0 $ recursive-count $ RecursiveNode :component $ joined-local-component true
  assert= 1 $ recursive-count $ RecursiveNode :component $ folded-component true
  assert= 0 $ recursive-count $ RecursiveNode :component $ folded-component false
  assert= 7 $ match (:signal $ folded-signal true) ((:idle) 7) ((:data node) (recursive-count node))
  assert= 1 $ match (:signal $ folded-signal false) ((:idle) 7) ((:data node) (recursive-count node))
  assert= 1 $ folded-open true
  assert= (Option :none) $ folded-open false
  assert= 1 $ recursive-count $ RecursiveNode :component $ loop-component true
  assert= 0 $ recursive-count $ RecursiveNode :component $ loop-component false
  assert= 1 $ match (:signal $ loop-signal true) ((:idle) 0) ((:data node) (recursive-count node))
  assert= 0 $ match (:signal $ loop-signal false) ((:idle) 0) ((:data node) (recursive-count node))
  assert= 7 $ loop-alias
  assert= 7 $ loop-propagated
  assert= 8 $ loop-matched
  assert= 7 $ loop-asserted
  assert= 42 $ let ((value |kept)) (require-string-expression value)
  assert= 42 $ let ((value |kept) (alias value)) (require-string-expression alias)
  assert= 42 $ let ((value |kept) (render (fn () (require-string-expression value)))) (render)
  assert= 42 $ loop
      n 0
      cell $ ref $ assert-type (Option :none) $ :: 'Option 'Dynamic
    hint-fn $ {} (:args $ [] 'Number $ :: 'Ref $ :: 'Option 'Dynamic) (:return 'Number)
    if (&< n 1)
      recur 1 $ ref $ assert-type (Option :some 7) $ :: 'Option 'Dynamic
      , 42
  assert= 1 $ loop
      n 0
      value $ Option :none
    if (&< n 1)
      let
          decoded $ decode-map-as ([] 7) $ List Number
        recur 1 $ Option :some $ count decoded
      value .unwrap-or 0
  assert= 7 $ loop-expansion-once
  assert= 7 $ loop
      n 0
      value $ Option :none
    if (&< n 1)
      recur 1 $ Option :some 7
      value .unwrap-or 0
  let
      check-broad-struct! $ fn ()
        hint-fn $ Fn (-> Unit) (:open :reflect)
        assert= true $ &struct? $ :value $ :cell broad
        assert= true $ &struct? $ (:tree broad).unwrap
        , &unit
    check-broad-struct!
  assert= 5 $ (:handler callback) 4
  assert= 5 $ (:handler literal-callback) 4
  let
      check-nullish-callback! $ fn ()
        hint-fn $ Fn (-> Unit) (:features :js-ffi)
        let
            nullish-callback $ NullishCallbackHolder :handler nil
          assert= true $ js-nullish? $ :handler nullish-callback
        , &unit
    check-nullish-callback!
  assert= |string-key $ :key $ &list:nth (:children parent) 0
  assert= :tag-key $ :key $ &list:nth (:children parent) 1
  assert= 2 $ :key $ &list:nth (:children parent) 2`],
        // Empty core expressions are not executable JS expressions. Keep this
        // traversal regression attached to its definition but replay it natively.
        ["edit", "add-test", "calcit.assert-evidence/recursive-count", "empty-tail-recheck", "--tags", "recursive-empty-tail",
          "--input-format", "cirru", "--code", `quote $ do
  assert= 42 $ loop ((n 0) (value (Option :none))) (if (&< n 1) (if (&< n 1) (recur 1 (Option :some 7)) ()) 42)
  assert= 42 $ loop ((n 0) (value (Option :none))) (if (&< n 1) (if (&>= n 1) () (recur 1 (Option :some 7))) 42)`],
        ["edit", "add-test", "calcit.assert-evidence/recursive-count", "loop-source-contracts", "--tags", "recursive-fields",
          "--input-format", "cirru", "--code", `quote $ do
  assert= 42 $ loop ((n 0) (value (Option :none))) (require-string-option value) (if (&< n 1) (recur 1 (Option :some |kept)) 42)
  assert= 42 $ loop ((n 0) (value (Option :none))) (string-option-recur (Option :none) value true) (if (&< n 1) (recur 1 (Option :some |kept)) 42)
  assert= 42 $ loop ((n 0) (value (Option :none))) (let ((alias value)) (require-string-option alias)) (if (&< n 1) (recur 1 (Option :some |kept)) 42)
  assert= 42 $ loop ((n 0) (value (Option :none))) (let ((check (fn () (require-string-option value)))) (check)) (if (&< n 1) (recur 1 (Option :some |kept)) 42)
  assert= 42 $ loop ((n 0) (value (Option :none))) (let ((value (Option :some |kept))) (require-string-option value)) (if (&< n 1) (recur 1 (Option :some 7)) 42)
  assert= 42 $ loop ((n 0) (value (Option :none))) ((string-option-head value)) (if (&< n 1) (recur 1 (Option :some |kept)) 42)
  assert= 42 $ loop ((n 0) (value (Option :none))) ((string-option-type value) :some 7) (if (&< n 1) (recur 1 (Option :some |kept)) 42)
  assert= 42 $ loop ((n 0) (value (Option :none))) (string-option-result value) (if (&< n 1) (recur 1 (Option :some |kept)) 42)
  assert= 7 $ loop ((n 0) (value (Option :none))) (if (&< n 1) (recur 1 (Option :some 7)) ((loop-generic-identity value) .unwrap-or 0))
  assert= 7 $ loop-duplicated-effects
  assert= 7 $ loop-captured-effects
  assert= 7 $ loop-head-effects
  assert= 42 $ loop ((n 0) (value (Option :none))) (assert-type value (:: 'Option 'String)) (if (&< n 1) (recur 1 (Option :some |kept)) 42)
  assert= 42 $ loop ((n 0) (value (Option :none))) (let ((check (fn () (assert-type value (:: 'Option 'String)) 42))) (if (&< n 1) (recur 1 (Option :some |kept)) (check)))
  assert= 42 $ loop ((n 0) (value (Option :none))) (assert-type (if (&< n 1) value value) (:: 'Option 'String)) (if (&< n 1) (recur 1 (Option :some |kept)) 42)
  assert= 42 $ loop ((n 0) (value (Option :none))) (let ((value (Option :some |kept))) (assert-type value (:: 'Option 'String))) (if (&< n 1) (recur 1 (Option :some 7)) 42)
  assert= 42 $ loop ((n 0) (value (Option :none))) (assert-type (make-open-number) 'Number) (if (&< n 1) (recur 1 (Option :some |kept)) 42)
  assert= 42 $ loop ((n 0) (value (Option :none))) (assert-type (loop-assertion-source value) (:: 'Option 'String)) (if (&< n 1) (recur 1 (Option :some |kept)) 42)
  assert= 42 $ loop ((n 0) (value (Option :none))) (let ((check (fn () (assert-type (loop-assertion-source value) (:: 'Option 'String)) 42))) (if (&< n 1) (recur 1 (Option :some |kept)) (check)))`],
        ...["first-method-direct", "first-method-reversed", "first-method-alias", "first-method-captured", "first-method-shadowed", "first-method-effects", "first-method-forwarded", "first-method-staged", "first-method-match-join", "first-method-if-join", "first-method-independent-boundary"]
          .map(name => ["edit", "add-test", "calcit.assert-evidence/recursive-count", name, "--tags", "recursive-fields,recursive-method-phase",
            "--input-format", "cirru", "--code", `quote $ assert= |7 $ ${name}`]),
      );
      runEditsTransaction(recursiveSetupEdits);
      const [, , recursiveQueryRaw] = await Promise.all([
        runAsync("test", "calcit.assert-evidence/recursive-count", "--tag", "recursive-empty-tail", "--require-match"),
        runAsync("test", "calcit.assert-evidence/recursive-count", "--tag", "recursive-fields", "--require-match"),
        runAsync("query", "def", "calcit.assert-evidence/recursive-count", "--format", "json"),
      ]);
      const recursiveTests = JSON.parse(recursiveQueryRaw)
        .data.tests.filter(test => test.tags.includes("recursive-fields"));
      assert.equal(recursiveTests.length, 13);
      setBody(recursiveTests.map(test => test.code));
      const recursiveOutput = join(project, "recursive-fields-js");
      const [loggedLoop, , openRecursiveJs] = await Promise.all([
        spawnAsync(binary, [snapshot, "--check-only"]),
        runAsync(),
        spawnAsync(binary, [snapshot, "--emit-path", recursiveOutput, "js"]),
      ]);
      if (loggedLoop.error) throw loggedLoop.error;
      assert.equal(loggedLoop.status, 0, `${loggedLoop.stdout}\n${loggedLoop.stderr}`);
      assert.equal((`${loggedLoop.stdout}\n${loggedLoop.stderr}`.match(/loop-expansion-token/g) ?? []).length, 1,
        "solving loop input constraints must not repeat an effectful macro expansion");
      assert.equal((`${loggedLoop.stdout}\n${loggedLoop.stderr}`.match(/loop-occurrence-token/g) ?? []).length, 5,
        "two interpolated occurrences, two nested function occurrences and a pre-dispatch transfer must each expand exactly once");
      assert.equal((`${loggedLoop.stdout}\n${loggedLoop.stderr}`.match(/loop-assertion-token/g) ?? []).length, 2,
        "direct and captured assertion inputs must keep their source identity during retries");
      assert.equal(openRecursiveJs.status, 1, "Typed Core IR JS rejects open Dynamic recursive helpers");
      assert.match(openRecursiveJs.stdout + openRecursiveJs.stderr, /Dynamic/);
      const staticRecursiveTests = recursiveTests.filter(
        test =>
          test.name !== "recursive-nominal-fields" &&
          test.name !== "loop-source-contracts" &&
          test.name !== "first-method-independent-boundary",
      );
      assert.equal(staticRecursiveTests.length, 10);
      setBody(staticRecursiveTests.map(test => test.code));
      run("--emit-path", recursiveOutput, "js");
      const recursiveJs = await import(pathToFileURL(join(recursiveOutput, "calcit.assert-evidence.mjs")).href);
      assert.equal(recursiveJs.run_tests(), 1);

      // The full 74-case recursive/loop/macro/raw-shape rejection matrix runs in-process in
      // `tests/cli_types/known_assertion_rejections_cli.rs`. Keep one representative CLI
      // mode-rejection smoke check across all 7 backend modes with artifact isolation checks.
      run("edit", "def", "calcit.assert-evidence/run-tests", "--overwrite", "--input-format", "cirru", "--code",
        "quote $ defwasm-export run-tests () (WriteState :count |wrong :label |kept) 1");
      await assertModesRejected({
        modes: [[], ["--check-only"], ["js"], ["wasm"], ["wasm", "--check-only"], ["wasi"], ["wasi", "--check-only"]],
        emitPrefix: "recursive-rejected-smoke",
        label: "wrong-scalar-literal",
        diagnostic: /E_FN_ARG_TYPE_MISMATCH/,
        requireJsArtifact: true,
      });

      // Low-level stale metadata is rejected statically by Typed Core IR lint before WASM emission.
      setBody([["&struct:assoc-at", ["WriteState", ":count", "1", ":label", "|kept"], "1", ":count", "2"]]);
      const staleWasm = spawnSync(binary, [snapshot, "wasm", "--emit-path", nominalWasmOutput], options);
      if (staleWasm.error) throw staleWasm.error;
      assert.notEqual(staleWasm.status, 0, `${staleWasm.stdout}\n${staleWasm.stderr}`);
      assert.match(`${staleWasm.stdout}\n${staleWasm.stderr}`, /invalid-struct-op.*WriteState.*count/);
    },
    async () => {
      await copyFile("tests/fixtures/def-value-schema.cirru", snapshot);
      const [, , diaryRaw] = await Promise.all([
        runAsync("test", "--tag", "def-value-contract", "--require-match"),
        runAsync("test", "--tag", "diary-boundary", "--require-match"),
        runAsync("query", "def", "app.main/verify-login-decode", "--format", "json"),
      ]);
      const diaryResponse = JSON.parse(diaryRaw);
      assert.deepEqual(diaryResponse.diagnostics, []);
      const diaryTests = diaryResponse.data.tests.filter(test => test.tags.includes("diary-boundary"));
      assert.equal(diaryTests.length, 6);
      // Compile the definition-attached expressions themselves, not a JS rewrite
      // of the application boundary semantics.
      runEditsTransaction([
        ["edit", "def", "app.main/verify-diary-boundaries", "--input-format", "json-ast", "--code",
          JSON.stringify(["defn", "verify-diary-boundaries", [], ...diaryTests.map(test => test.code), "&unit"])],
        ["edit", "schema", "app.main/verify-diary-boundaries", "--input-format", "cirru", "--code",
          "quote $ Fn (-> Unit)"],
        ["config", "set", "init-fn", "app.main/verify-diary-boundaries"],
      ]);
      const defValueOutput = join(project, "def-value-js-out");
      const [, openDiaryJs] = await Promise.all([
        runAsync("--check-only"),
        spawnAsync(binary, ["--emit-path", defValueOutput, snapshot, "js"]),
      ]);
      assert.equal(openDiaryJs.status, 1, "Typed Core IR JS rejects open Map<Tag, Dynamic> diary patch helper");
      assert.match(openDiaryJs.stdout + openDiaryJs.stderr, /Dynamic/);
      const closedDiaryTests = diaryTests.filter(
        test => test.name !== "checked-login-projection" && test.name !== "checked-patch-projection",
      );
      assert.equal(closedDiaryTests.length, 4);
      run("edit", "def", "app.main/verify-diary-boundaries", "--overwrite", "--input-format", "json-ast", "--code",
        JSON.stringify(["defn", "verify-diary-boundaries", [], ["verify-login-decode"], ...closedDiaryTests.map(test => test.code), "&unit"]));
      run("--emit-path", defValueOutput, "js");
      const defValues = await import(pathToFileURL(join(defValueOutput, "app.main.mjs")).href);
      defValues.verify_values();
      defValues.verify_diary_boundaries();
      // The full 6-case `def-value-schema` mismatch matrix runs in-process in
      // `tests/cli_types/known_assertion_rejections_cli.rs`. Keep one 4-mode CLI smoke check.
      {
        const caseSnap = join(project, "def-value-schema-0.cirru");
        await copyFile("tests/fixtures/def-value-schema.cirru", caseSnap);
        runEditsTransaction([["edit", "schema", "app.values/initial-state", "--input-format", "cirru", "--code", "quote $ Map Tag String"]], caseSnap);
        await assertModesRejected({
          snap: caseSnap,
          modes: [["--check-only"], ["js"], ["wasm", "--check-only"], ["wasi", "--check-only"]],
          emitPrefix: "def-value-mismatch-0", label: "app.values/initial-state",
          diagnostic: /E_SCHEMA_DEF_MISMATCH/, checkArtifacts: false,
        });
      }
      // Declaration-owned field names must survive construction, reads and updates.
      await copyFile("tests/fixtures/def-value-schema.cirru", snapshot);
      const [, fieldTestGroups] = await Promise.all([
        runAsync("test", "--tag", "struct-field-origin", "--require-match"),
        mapLimit(["verify-map", "verify-optional", "verify-generic", "verify-generic-origin", "verify-update"], 4, async name => {
          const report = JSON.parse(await runAsync("query", "def", `app.field-consumer/${name}`, "--format", "json"));
          assert.deepEqual(report.diagnostics, []);
          assert.equal(report.data.tests.length, 1);
          return report.data.tests.map(test => test.code);
        }),
      ]);
      const fieldTests = fieldTestGroups.flat();
      runEditsTransaction([
        ["edit", "def", "app.field-consumer/replay!", "--input-format", "json-ast", "--code",
          JSON.stringify(["defn", "replay!", [], ...fieldTests, "&unit"])],
        ["edit", "schema", "app.field-consumer/replay!", "--input-format", "cirru", "--code",
          "quote $ Fn (-> Unit)"],
        ["config", "set", "init-fn", "app.field-consumer/replay!"],
        ["config", "set", "reload-fn", "app.field-consumer/replay!"],
      ]);
      const fieldOutput = join(project, "field-origin-js");
      await Promise.all([runAsync("--check-only"), runAsync("--emit-path", fieldOutput, "js")]);
      const fieldModule = await import(pathToFileURL(join(fieldOutput, "app.field-consumer.mjs")).href);
      fieldModule.replay_$x_();
      // Full 5-case field-origin rejection matrix runs in-process in
      // `tests/cli_types/known_assertion_rejections_cli.rs`. Keep one CLI/JS artifact smoke check.
      {
        const caseSnap = join(project, "field-foreign-map-value.cirru");
        await copyFile(snapshot, caseSnap);
        runEditsTransaction([
          ["edit", "def", "app.field-consumer/replay!", "--overwrite", "--input-format", "cirru", "--code",
            "quote $ defn replay! () (owner/Database :users ({} (|one (User :name |wrong-origin))) :maybe (Option :none)) &unit"],
        ], caseSnap);
        await assertModesRejected({
          snap: caseSnap, modes: [["--check-only"], ["js"]],
          emitPrefix: "field-foreign-map-value", label: "foreign-map-value",
          diagnostic: /expects type|E_FN_ARG_TYPE_MISMATCH/, requireJsArtifact: true,
        });
      }

      // An Option payload keeps the contract of proven empty literals.
      await copyFile("tests/fixtures/def-value-schema.cirru", snapshot);
      const [, optGroups] = await Promise.all([
        runAsync("test", "--tag", "optional-empty-field", "--require-match"),
        Promise.all(["verify-empty", "verify-nil"].map(async name => {
          const report = JSON.parse(await runAsync("query", "def", `app.empty-fields/${name}`, "--format", "json"));
          assert.deepEqual(report.diagnostics, []);
          assert.equal(report.data.tests.length, 1);
          return report.data.tests.map(test => test.code);
        })),
      ]);
      const optionalTests = optGroups.flat();
      runEditsTransaction([
        ["edit", "def", "app.empty-fields/replay!", "--input-format", "json-ast", "--code",
          JSON.stringify(["defn", "replay!", [], ...optionalTests, "&unit"])],
        ["edit", "schema", "app.empty-fields/replay!", "--input-format", "cirru", "--code",
          "quote $ Fn (-> Unit)"],
        ["config", "set", "init-fn", "app.empty-fields/replay!"],
        ["config", "set", "reload-fn", "app.empty-fields/replay!"],
      ]);
      const optionalOutput = join(project, "optional-empty-js");
      await Promise.all([runAsync("--check-only"), runAsync("--emit-path", optionalOutput, "js")]);
      const optionalModule = await import(pathToFileURL(join(optionalOutput, "app.empty-fields.mjs")).href);
      optionalModule.replay_$x_();
      // Full 9-case empty-field rejection matrix runs in-process in
      // `tests/cli_types/known_assertion_rejections_cli.rs`. Keep one CLI/JS artifact smoke check.
      {
        const caseSnap = join(project, "optional-list-is-not-map.cirru");
        await copyFile(snapshot, caseSnap);
        runEditsTransaction([
          ["edit", "def", "app.empty-fields/replay!", "--overwrite", "--input-format", "cirru", "--code",
            "quote $ defn replay! () (Fields :mapping (Option :some ([])) :items (Option :none) :members (Option :none)) &unit"],
        ], caseSnap);
        await assertModesRejected({
          snap: caseSnap, modes: [["--check-only"], ["js"]],
          emitPrefix: "optional-list-is-not-map", label: "list-is-not-map",
          diagnostic: /E_FN_ARG_TYPE_MISMATCH/, requireJsArtifact: true,
        });
      }

      // Option evidence from a nil join must survive local bindings without proving open values.
      await copyFile("tests/fixtures/def-value-schema.cirru", snapshot);
      const erasingBindings = ["lookup-local", "decode-lookup", "decode-option", "retain-open"];
      const bindingTestNames = ["if-value-first", "if-nil-first", "choose-option", "choose-nullable", "choose-nil", "decode-result"];
      const [, , allDefsResult, bindingEntries] = await Promise.all([
        runAsync("test", "--tag", "nullable-branch-binding", "--require-match"),
        runAsync("test", "--tag", "open-match-payload", "--require-match"),
        spawnAsync(binary, [snapshot, "--check-only", "--all-defs", "--format", "json"]),
        mapLimit(bindingTestNames, 4, async name => {
          const report = JSON.parse(await runAsync("query", "def", `app.binding-proof/${name}`, "--format", "json"));
          assert.deepEqual(report.diagnostics, []);
          assert.equal(report.data.tests.length, 1);
          return [name, report.data.tests.map(test => test.code)];
        }),
      ]);
      if (allDefsResult.error) throw allDefsResult.error;
      assert.equal(allDefsResult.status, 1, allDefsResult.stderr);
      const erased = JSON.parse(allDefsResult.stdout).data.definitions
        .filter(item => item.diagnostics.some(diagnostic => diagnostic.code === "E_NIL_LITERAL_FORBIDDEN"))
        .map(item => item.definition)
        .filter(definition => definition.startsWith("app.binding-proof/"));
      assert.deepEqual(erased.sort(), erasingBindings.map(name => `app.binding-proof/${name}`).sort());
      const bindingTestsByName = Object.fromEntries(bindingEntries);
      const bindingTests = bindingTestNames.flatMap(name => bindingTestsByName[name]);
      runEditsTransaction([
        ["edit", "def", "app.binding-proof/replay!", "--input-format", "json-ast", "--code",
          JSON.stringify(["defn", "replay!", [], ...bindingTests, "&unit"])],
        ["edit", "schema", "app.binding-proof/replay!", "--input-format", "cirru", "--code",
          "quote $ Fn (-> Unit)"],
        ["config", "set", "init-fn", "app.binding-proof/replay!"],
        ["config", "set", "reload-fn", "app.binding-proof/replay!"],
      ]);
      const bindingOutput = join(project, "nullable-binding-js");
      const [, openBindingJs] = await Promise.all([
        runAsync("--check-only"),
        spawnAsync(binary, ["--emit-path", bindingOutput, snapshot, "js"]),
      ]);
      assert.equal(openBindingJs.status, 1, "Typed Core IR JS rejects untyped Result<Dynamic, String> on decode-result");
      assert.match(openBindingJs.stdout + openBindingJs.stderr, /app\.binding-proof\/decode-result.*Dynamic/);
      const closedBindingTests = ["if-value-first", "if-nil-first", "choose-option", "choose-nullable", "choose-nil"]
        .flatMap(name => bindingTestsByName[name]);
      run("edit", "def", "app.binding-proof/replay!", "--overwrite", "--input-format", "json-ast", "--code",
        JSON.stringify(["defn", "replay!", [], ...closedBindingTests, "&unit"]));
      run("--emit-path", bindingOutput, "js");
      const bindingModule = await import(pathToFileURL(join(bindingOutput, "app.binding-proof.mjs")).href);
      bindingModule.replay_$x_();
      // Full 14-case nullable-branch / open-match rejection matrix runs in-process in
      // `tests/cli_types/known_assertion_rejections_cli.rs`. Keep one CLI/JS artifact smoke check.
      runEditsTransaction([
        ["edit", "def", "app.binding-proof/RequiredValue", "--input-format", "cirru", "--code",
          "quote $ defstruct RequiredValue (:value app.binding-proof/Value)"],
        ["edit", "schema", "app.binding-proof/RequiredValue", "--input-format", "cirru", "--code", "quote 'StructDef"],
        ["edit", "def", "app.binding-proof/rejected", "--overwrite", "--input-format", "cirru", "--code",
          "quote $ defn rejected (present value) (let ((selected (if present value nil))) (RequiredValue :value selected) &unit)"],
        ["edit", "schema", "app.binding-proof/rejected", "--input-format", "cirru", "--code",
          "quote $ :: 'Fn $ {} (:args ([] 'Bool 'app.binding-proof/Value)) (:return 'Unit) (:open :host)"],
        ["config", "set", "init-fn", "app.binding-proof/rejected"],
        ["config", "set", "reload-fn", "app.binding-proof/rejected"],
      ]);
      await assertModesRejected({
        modes: [["--check-only"], ["js"]],
        emitPrefix: "binding-nullable-is-not-value", label: "nullable-is-not-value",
        diagnostic: /E_FN_ARG_TYPE_MISMATCH|E_NIL_LITERAL_FORBIDDEN/,
        requireJsArtifact: true,
      });

      // The full 8-case body-hint rejection matrix runs in-process in
      // `tests/cli_types/known_assertion_rejections_cli.rs`. Keep one CLI/JS smoke check.
      {
        await copyFile("tests/fixtures/trait-bound-return.cirru", snapshot);
        runEditsTransaction([
          ["edit", "def", "fix-command.main/rejected-body-hint", "--input-format", "cirru", "--code",
            "quote $ defn rejected-body-hint (value) (hint-fn $ Fn Number (-> String)) (hint-fn $ Fn String (-> String)) $ to-string value"],
          ["edit", "schema", "fix-command.main/rejected-body-hint", "--input-format", "cirru", "--code",
            "quote $ Fn Number (-> String)"],
          ["edit", "def", "fix-command.main/main!", "--overwrite", "--input-format", "cirru", "--code",
            "quote $ defn main! () (rejected-body-hint 1)"],
          ["edit", "schema", "fix-command.main/main!", "--input-format", "cirru", "--code", "quote $ Fn (-> String)"],
        ]);
        await assertModesRejected({
          modes: [["--check-only", "--all-defs", "--format", "edn"], [], ["js"]],
          emitPrefix: "body-hint-duplicate-conflicting", label: "duplicate-conflicting",
          diagnostic: /E_SCHEMA_DEF_MISMATCH/, checkArtifacts: false,
          extraCheck: ({ mode, result }) => {
            const output = `${result.stdout}\n${result.stderr}`;
            assert.match(output, /only one body hint-fn Map/);
            if (mode.length === 0 || mode.includes("js")) {
              assert.match(output, /fix-command\.main\/rejected-body-hint @4(?:\D|$)/);
            }
          },
        });
      }

      await copyFile("tests/fixtures/trait-bound-return.cirru", snapshot);
      const traitOriginal = await readFile(snapshot);
      const [, , , , traitTestGroups] = await Promise.all([
        runCoreTestsAsync(["--snapshot", snapshot, "--backend", "native,js", "--tag", "body-hint-contract"]),
        runCoreTestsAsync(["--snapshot", snapshot, "--backend", "native,js", "--tag", "update-method-contract"]),
        runAsync("test", "--require-match"),
        runAsync("fix", "--workflow", "strict", "--verify", "--format", "edn"),
        Promise.all(["checked-count", "render-with-trait", "identity-with-trait", "typed-rest-forward"].map(async definition => {
          const response = JSON.parse(await runAsync("query", "def", `fix-command.main/${definition}`, "--format", "json"));
          assert.equal(response.data.tests.length, 1);
          return response.data.tests.map(test => test.code);
        })),
      ]);
      assert.deepEqual(await readFile(snapshot), traitOriginal);
      const traitTests = traitTestGroups.flat();
      run("edit", "def", "fix-command.main/main!", "--overwrite", "--input-format", "json-ast", "--code",
        JSON.stringify(["defn", "main!", [], ...traitTests, "&unit"]));
      const traitOutput = join(project, "trait-return-js");
      await Promise.all([runAsync("--check-only"), runAsync("--emit-path", traitOutput, "js")]);
      const traitGenerated = await import(pathToFileURL(join(traitOutput, "fix-command.main.mjs")).href);
      traitGenerated.main_$x_();
      // The 7 `trait-bound-return` strict-workflow rejection cases run in-process in
      // `tests/cli_types/known_assertion_rejections_cli.rs`.
      // Core callable/collection/rest contracts already run in run-core-tests.mjs.
      // Keep fixture-only nominal and typed-rest contracts here, without replacing
      // their original expressions or duplicating the bundled core replay.
      for (const [source, namespace, definitions, expectedCount, outputName] of [
        ["tests/fixtures/count-contract.cirru", "fix-command.main", ["typed-rest-forward", "nominal-counts", "checked-open-count", "checked-string-count", "checked-core-alias-count", "local-bound-counts", "typed-loop-count"], 7, "count-contract-js"],
        ["tests/fixtures/typed-rest-spread.cirru", "fix-command.main", ["typed-rest-forward"], 2, "typed-rest-spread-js"],
      ]) {
        await copyFile(source, snapshot);
        const original = await readFile(snapshot);
        const exprEntries = await mapLimit(definitions, 4, async definition => {
          const [, raw] = await Promise.all([
            runAsync("test", `${namespace}/${definition}`, "--require-match"),
            runAsync("query", "def", `${namespace}/${definition}`, "--format", "json"),
          ]);
          const response = JSON.parse(raw);
          assert.deepEqual(response.diagnostics, []);
          return [definition, response.data.tests.map(test => test.code)];
        });
        const exprByDef = Object.fromEntries(exprEntries);
        const expressions = definitions.flatMap(def => exprByDef[def]);
        assert.equal(expressions.length, expectedCount);
        assert.deepEqual(await readFile(snapshot), original);
        runEditsTransaction([
          ["edit", "def", `${namespace}/replay-count-tests`, "--input-format", "json-ast", "--code",
            JSON.stringify(["defn", "replay-count-tests", [], ...expressions, "&unit"])],
          ["edit", "schema", `${namespace}/replay-count-tests`, "--input-format", "cirru", "--code",
            "quote $ Fn (-> Unit)"],
          ["config", "set", "init-fn", `${namespace}/replay-count-tests`],
          ["config", "set", "reload-fn", `${namespace}/replay-count-tests`],
        ]);
        const output = join(project, outputName);
        if (outputName === "count-contract-js") {
          const [, openCountJs] = await Promise.all([
            runAsync("--check-only"),
            spawnAsync(binary, [snapshot, "--emit-path", output, "js"]),
          ]);
          assert.equal(openCountJs.status, 1, "Typed Core IR JS rejects open Dynamic reflection count helpers");
          assert.match(openCountJs.stdout + openCountJs.stderr, /Dynamic/);
          const staticExpressions = ["typed-rest-forward", "nominal-counts", "local-bound-counts", "typed-loop-count"]
            .flatMap(def => exprByDef[def]);
          runEditsTransaction([
            ["edit", "def", `${namespace}/replay-count-tests`, "--overwrite", "--input-format", "json-ast", "--code",
              JSON.stringify(["defn", "replay-count-tests", [], ...staticExpressions, "&unit"])],
            ["edit", "schema", `${namespace}/replay-count-tests`, "--input-format", "cirru", "--code",
              "quote $ Fn (-> Unit)"],
          ]);
          run("--emit-path", output, "js");
        } else {
          await Promise.all([runAsync("--check-only"), runAsync("--emit-path", output, "js")]);
        }
        const generated = await import(pathToFileURL(join(output, `${namespace}.mjs`)).href);
        generated.replay_count_tests();
      }
      // The 2 generic `set!` assignment rejection cases run in-process in
      // `tests/cli_types/known_assertion_rejections_cli.rs`. Keep one CLI/JS smoke check.
      {
        await copyFile("tests/fixtures/count-contract.cirru", snapshot);
        runEditsTransaction([
          ["edit", "def", "fix-command.main/rejected-assignment", "--input-format", "cirru", "--code",
            "quote $ defn rejected-assignment (value) (calcit.js/set! value ([] |wrong)) value"],
          ["edit", "schema", "fix-command.main/rejected-assignment", "--input-format", "cirru", "--code",
            "quote $ Fn T (-> T) (:generics T) (:features :js-ffi)"],
          ["edit", "def", "fix-command.main/main!", "--overwrite", "--input-format", "cirru", "--code",
            "quote $ defn main! () (rejected-assignment ([] 1)) &unit"],
          ["edit", "schema", "fix-command.main/main!", "--input-format", "cirru", "--code",
            "quote $ Fn (-> Unit) (:features :js-ffi)"],
          ["config", "set", "init-fn", "fix-command.main/main!"],
          ["config", "set", "reload-fn", "fix-command.main/main!"],
        ]);
        await assertModesRejected({
          modes: [["--check-only", "--all-defs", "--format", "json"], ["js"]],
          emitPrefix: "concrete-assignment", label: "concrete-assignment",
          diagnostic: /E_CALL_ARGUMENT_UNPROVEN[\s\S]*set! value cannot prove the local/,
          checkArtifacts: false,
        });
      }
      // set! is a JS-FFI host operation. Its positive language contracts live in
      // attached tests and execute on the actual supported backend, not native.
      // Export through query/edit rather than copying unrelated relative modules
      // configured by the original test-js main entry.
      await copyFile("tests/fixtures/count-contract.cirru", snapshot);
      const assignmentSource = JSON.parse(execFileSync(binary, ["calcit/test-js.cirru", "query", "def",
        "test-js.main/reassign-same-generic", "--format", "json"], options)).data;
      assert.equal(assignmentSource.tests.length, 3);
      runEditsTransaction([
        ["edit", "def", "fix-command.main/reassign-same-generic", "--input-format", "json-ast", "--code",
          JSON.stringify(assignmentSource.code)],
        ["edit", "schema", "fix-command.main/reassign-same-generic", "--input-format", "json-ast", "--code",
          JSON.stringify(["::", "'Fn", ["{}", ...assignmentSource.schema.slice(1).filter(field => field[0] !== ":kind")]])],
        ...assignmentSource.tests.map(test =>
          ["edit", "add-test", "fix-command.main/reassign-same-generic", test.name, "--input-format", "json-ast",
            "--code", JSON.stringify(test.code)]),
      ]);
      execFileSync(process.execPath, ["scripts/run-core-tests.mjs", "--snapshot", snapshot,
        "--backend", "js", "--target", "fix-command.main/reassign-same-generic"],
      { ...options, env: { ...process.env, CALCIT_BIN: binary } });

      // The full bare-return (7), assoc-struct (4), rejected-map (11), rejected-count (6),
      // and fake-predicate (6) matrices run in-process in
      // `tests/cli_types/known_assertion_rejections_cli.rs`.
      // Keep one CLI/JS artifact smoke check for map callbacks and one 5-mode CLI smoke check for fake predicates.
      {
        await copyFile("tests/fixtures/count-contract.cirru", snapshot);
        runEditsTransaction([
          ["edit", "def", "fix-command.main/rejected-map", "--input-format", "cirru", "--code",
            "quote $ defn rejected-map (xs) (map-list-kv xs $ fn (key value) (hint-fn $ Fn String Number (-> Number)) value)"],
          ["edit", "schema", "fix-command.main/rejected-map", "--input-format", "cirru", "--code",
            "quote $ Fn (Map Number Number) (-> (List Number))"],
        ]);
        await assertModesRejected({
          modes: [["--check-only"], ["js"]],
          baseArgs: ["--init-fn", "fix-command.main/rejected-map", "--reload-fn", "fix-command.main/rejected-map"],
          emitPrefix: "map-rejected-wrong-key", label: "wrong-key",
          diagnostic: /(?:E_FN_ARG_TYPE_MISMATCH|E_FN_RETURN_TYPE_MISMATCH|E_CALL_ARGUMENT_UNPROVEN|E_ERASED_GENERIC_RELATION)/,
          requireJsArtifact: true,
        });
      }
      {
        const caseDir = await mkdtemp(join(project, "fake-pred-"));
        const caseSnap = join(caseDir, "calcit.cirru");
        await copyFile("tests/fixtures/count-contract.cirru", caseSnap);
        runEditsTransaction([
          ["edit", "add-ns", "fix-command.fake"],
          ["edit", "def", "fix-command.fake/string?", "--input-format", "cirru", "--code", "quote $ fn (value) true"],
          ["edit", "schema", "fix-command.fake/string?", "--input-format", "cirru", "--code", "quote $ Fn Dynamic (-> Bool)"],
        ], caseSnap);
        const evalOk = await spawnAsync(binary, [caseSnap, "eval", "--dep", `${caseDir}/`, "assert= true $ fix-command.fake/string? 1"]);
        if (evalOk.error) throw evalOk.error;
        assert.equal(evalOk.status, 0, `string? eval\n${evalOk.stdout}\n${evalOk.stderr}`);
        runEditsTransaction([
          ["edit", "def", "fix-command.main/rejected-predicate", "--input-format", "cirru", "--code",
            "quote $ defn rejected-predicate (value) (if (fix-command.fake/string? value) (count value) 0)"],
          ["edit", "schema", "fix-command.main/rejected-predicate", "--input-format", "cirru", "--code",
            "quote $ Fn Dynamic (-> Number)"],
          ["edit", "def", "fix-command.main/main!", "--overwrite", "--input-format", "cirru", "--code",
            "quote $ defn main! () (rejected-predicate 1) &unit"],
        ], caseSnap);
        await assertModesRejected({
          snap: caseSnap, modes: [["--check-only"], [], ["js"], ["wasm"], ["wasi"]],
          emitPrefix: "predicate-rejected-string", label: "string?",
          diagnostic: /E_GENERIC_WHERE_BOUND_MISMATCH/,
        });
      }
      // A project may supply calcit.core instead of the embedded namespace.
      // Its source-defined guards must not gain proofs from the namespace name.
      await Promise.all([["js-present?", "true", 1], ["js-nullish?", "false", 2]].map(async ([name, answer, guardedBranch]) => {
        const tag = name.replace(/[^a-z-]/g, "");
        const caseSnap = join(project, `source-predicate-${tag}.cirru`);
        await copyFile("crates/calcit-core/cirru/calcit-core.cirru", caseSnap);
        const branches = ["&unit", "&unit"];
        branches[guardedBranch - 1] = ["consume-present", "value"];
        const hint = ["hint-fn", ["{}", [":args", ["[]", ["::", "'JsNullish", "'JsObject"]]], [":return", "'Unit"], [":features", ["#{}", ":js-ffi"]]]];
        runEditsTransaction([
          ["edit", "def", `calcit.core/${name}`, "--overwrite", "--input-format", "cirru", "--code", `quote $ defn ${name} (value) ${answer}`],
          ["edit", "add-ns", "calcit.predicate-origin"],
          ["edit", "def", "calcit.predicate-origin/consume-present", "--input-format", "cirru", "--code",
            "quote $ defn consume-present (value) &unit"],
          ["edit", "schema", "calcit.predicate-origin/consume-present", "--input-format", "cirru", "--code",
            "quote $ Fn JsObject (-> Unit)"],
          ["edit", "def", "calcit.predicate-origin/rejected-guard", "--input-format", "json-ast", "--code",
            JSON.stringify(["defn", "rejected-guard", ["value"], hint, ["if", [name, "value"], ...branches]])],
          ["edit", "schema", "calcit.predicate-origin/rejected-guard", "--input-format", "cirru", "--code",
            "quote $ Fn (JsNullish JsObject) (-> Unit) (:features :js-ffi)"],
          // Deliberately construct one host-nullability boundary for this rejection
          // fixture; do not rely on a mismatched Unit argument or lazy Fn reflection.
          ["edit", "def", "calcit.predicate-origin/main!", "--input-format", "json-ast", "--code",
            JSON.stringify(["defn", "main!", [],
              ["hint-fn", ["{}", [":args", ["[]"]], [":return", "'Unit"], [":features", ["#{}", ":js-ffi"]]]],
              ["rejected-guard", ["unsafe-coerce", "&unit", ["::", "'JsNullish", "'JsObject"]]], "&unit"])],
          ["config", "set", "init-fn", "calcit.predicate-origin/main!"],
          ["config", "set", "reload-fn", "calcit.predicate-origin/main!"],
        ], caseSnap);
        await assertModesRejected({
          snap: caseSnap,
          modes: [["--check-only"], [], ["js"], ["wasm"], ["wasi"]],
          emitPrefix: `source-predicate-rejected-${tag}`,
          label: `${name} source core`, diagnostic: /E_FN_ARG_TYPE_MISMATCH/,
        });
      }));
      // A core predicate with the original schema still needs to prove its guard.
      await copyFile("crates/calcit-core/cirru/calcit-core.cirru", snapshot);
      runEditsTransaction([
        ["edit", "add-ns", "calcit.predicate-origin"],
        ["edit", "def", "calcit.core/struct-def?", "--overwrite", "--input-format", "cirru", "--code",
          "quote $ defn struct-def? (value) true"],
        ["edit", "def", "calcit.predicate-origin/main!", "--overwrite", "--input-format", "cirru", "--code",
          "quote $ defn main! () (struct-def? 1) &unit"],
        ["config", "set", "init-fn", "calcit.predicate-origin/main!"],
        ["config", "set", "reload-fn", "calcit.predicate-origin/main!"],
      ]);
      const falseGuard = spawnSync(binary, [snapshot, "--check-only"], options);
      if (falseGuard.error) throw falseGuard.error;
      assert.equal(falseGuard.status, 1);
      assert.match(falseGuard.stderr, /struct-def\?: the true result does not prove the declared type/);
    },
  ];

  const selected = process.env.CALCIT_KNOWN_ASSERTION_PART;
  if (selected === undefined) {
    // CI spreads parts over runners with CALCIT_KNOWN_ASSERTION_SHARD=i/n (parts with index % n == i).
    const [shard, shards] = (process.env.CALCIT_KNOWN_ASSERTION_SHARD ?? "0/1").split("/").map(Number);
    const indexes = parts.map((_, index) => index).filter((index) => index % shards === shard);
    await runParts(indexes, parts.length, Number(process.env.CALCIT_KNOWN_ASSERTION_JOBS ?? availableParallelism()));
    console.log("Known assertions and return/call contracts rejected before native/JS/WASM/WASI; native/JS positives, JS async adoption, scalar WASM assertions, value schema contracts, Diary boundaries, lowered trait return proofs, Countable count contracts and predicate origins passed");
  } else {
    await symlink(resolve("node_modules"), join(project, "node_modules"), "dir");
    await parts[Number(selected)]();
  }
} finally {
  await rm(project, { recursive: true, force: true });
}
