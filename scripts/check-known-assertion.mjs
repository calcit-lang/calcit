import assert from "node:assert/strict";
import { execFile, spawn } from "node:child_process";
import { copyFile, mkdtemp, readFile, readdir, rm, symlink, writeFile } from "node:fs/promises";
import { availableParallelism, tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const binary = resolve(process.env.CALCIT_BIN ?? "target/debug/calcit");
const project = await mkdtemp(join(tmpdir(), "calcit-known-assertion-"));
const options = { encoding: "utf8", stdio: "pipe", timeout: 180000, maxBuffer: 16 * 1024 * 1024 };

// Async CLI execution so independent checks over isolated snapshots proceed in parallel.
const spawnAsync = (command, args, customOptions = options) => new Promise((done) => {
  execFile(command, args, customOptions, (error, stdout, stderr) => {
    const exited = error === null || typeof error.code === "number";
    done({ status: error === null ? 0 : exited ? error.code : null, stdout, stderr, error: exited ? undefined : error });
  });
});

const runAsyncOn = async (targetSnapshot, ...args) => {
  const result = await spawnAsync(binary, [targetSnapshot, ...args]);
  if (result.error) throw result.error;
  assert.equal(result.status, 0, `${args.join(" ")}\n${result.stdout}\n${result.stderr}`);
  return result.stdout;
};

const runCoreTestsAsync = async (args, extraEnv = {}) => {
  const result = await spawnAsync(process.execPath, ["scripts/run-core-tests.mjs", ...args], {
    ...options,
    env: { ...process.env, CALCIT_BIN: binary, ...extraEnv },
  });
  if (result.error) throw result.error;
  assert.equal(result.status, 0, `run-core-tests ${args.join(" ")}\n${result.stdout}\n${result.stderr}`);
  return result.stdout;
};

// Parse a snapshot EDN file once via `cirru parse-edn` instead of spawning N `query def` calls.
const stripSym = (name) => name.replace(/^'/, "");
const ednTags = (value) => (value?.__edn_set ?? []).map((tag) => tag.__edn_tag ?? tag);
const loadSnapshotDefs = async (file) => {
  const result = await spawnAsync(binary, ["cirru", "parse-edn", "--file", file], { ...options, maxBuffer: 256 * 1024 * 1024 });
  if (result.error) throw result.error;
  assert.equal(result.status, 0, `cirru parse-edn ${file}\n${result.stderr}`);
  const parsed = JSON.parse(result.stdout);
  const defs = new Map();
  for (const [nsKey, fileEntry] of Object.entries(parsed[":files"] ?? {})) {
    const ns = stripSym(nsKey);
    for (const [defKey, entry] of Object.entries(fileEntry.defs ?? {})) {
      const name = stripSym(defKey);
      defs.set(`${ns}/${name}`, {
        id: `${ns}/${name}`,
        code: entry.code?.__edn_quote,
        schema: entry.schema?.__edn_quote,
        tests: (entry.tests ?? []).map((t) => ({
          name: t.name,
          tags: ednTags(t.tags),
          code: t.code?.__edn_quote,
        })),
      });
    }
  }
  return defs;
};

const selectTestIds = (defs, filters) => {
  const ids = new Set();
  for (const filter of filters) {
    let matched = 0;
    for (const [defId, def] of defs.entries()) {
      for (const test of def.tests) {
        if (filter.target && defId !== filter.target) continue;
        if (filter.tag && !test.tags.includes(filter.tag)) continue;
        if (filter.names && !filter.names.includes(test.name)) continue;
        ids.add(`${defId}#${test.name}`);
        matched++;
      }
    }
    assert.ok(matched > 0, `expected at least one test matching ${JSON.stringify(filter)}`);
  }
  return [...ids];
};

const runBatchedCoreTests = (snapshotPath, defs, backend, filters, extraEnv = {}) => {
  const ids = selectTestIds(defs, filters);
  return runCoreTestsAsync(
    ["--snapshot", snapshotPath, "--backend", backend, ...ids.flatMap(id => ["--target", id])],
    extraEnv,
  );
};

const calcitPackageTemplate = `{}\n  :about "|temporary test snapshot"\n  :package |calcit\n  :entries $ {} $ :default\n    {} (:description |) (:init-fn 'calcit.core/main!) (:mode :native) (:reload-fn 'calcit.core/main!)\n      :feature-policy $ {}\n      :modules $ []\n      :type-slots $ {}\n  :files $ {}\n`;
const writeCalcitPackageBase = (dest) => writeFile(dest, calcitPackageTemplate, "utf8");

// Apply multiple `edit` operations in a single atomic CLI invocation instead of N cold starts.
const runEditsTransactionAsync = async (edits, targetSnapshot) => {
  const result = await spawnAsync(binary, [targetSnapshot, "edit", "transaction", "--code", JSON.stringify(edits), "--format", "json"]);
  if (result.error) throw result.error;
  assert.equal(result.status, 0, `edit transaction ${targetSnapshot}\n${result.stdout}\n${result.stderr}`);
  return result.stdout;
};

async function assertFixRejected({ ns, def, rule, diagnostic, format = "json", label = `${ns}/${def}`, snap }) {
  const result = await spawnAsync(binary, [snap, "fix", "--rule", rule, "--ns", ns, "--def", def, "--format", format]);
  if (result.error) throw result.error;
  assert.equal(result.status, 1, `${label}\n${result.stdout}\n${result.stderr}`);
  assert.match(`${result.stdout}\n${result.stderr}`, diagnostic, `${label}: missing expected diagnostic`);
  return result;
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

// Run independent rejection checks across multiple CLI modes in parallel over an unchanged snapshot.
async function assertModesRejected({
  snap,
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

const loadWasmNoHost = async (wasmPath, label = "host") => {
  const module = new WebAssembly.Module(await readFile(wasmPath));
  const imports = {};
  for (const { module: mod, name, kind } of WebAssembly.Module.imports(module)) {
    assert.equal(kind, "function");
    (imports[mod] ??= {})[name] = () => { throw new Error(`unexpected ${label} call: ${mod}/${name}`); };
  }
  return { instance: new WebAssembly.Instance(module, imports), imports };
};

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

try {
  // Independent groups of cross-backend replay & CLI/JS/WASM artifact smoke checks (5 balanced parts).
  // Pure preprocessor, proof-audit, WASM target/codegen, source-core rejection matrices,
  // attached native `:tests`, macro-expansion counts, native eval matrices, and Typed Core IR JS
  // rejections run in-process in `tests/cli_types/known_assertion_rejections_cli.rs`,
  // `tests/cli_types/known_assertion_in_process_p6.rs`,
  // `tests/cli_types/known_assertion_in_process_p7.rs`, and
  // `tests/cli_types/known_assertion_in_process_p8.rs`.
  const parts = [
    // Part 1 (collapsed former Parts 1 + 2): test-types-inference / test-enum cross-backend replays,
    // CLI envelope smokes (`edit transaction --dry-run`, `callback-arity`, `lexical-binder-macro`), and `query type-at`.
    async () => {
      const predicateResults = join(project, "predicate-evaluation.json");
      const inferenceSnap = "calcit/test-types-inference.cirru";
      const factoryOptions = { ...options, env: { ...process.env, CALCIT_PROOF_AUDIT: "1" } };
      const traitSnapshot = "calcit/test-traits.cirru";
      const [traitSource, inferenceDefs] = await Promise.all([
        readFile(traitSnapshot),
        loadSnapshotDefs(inferenceSnap),
      ]);

      await Promise.all([
        runCoreTestsAsync(["--snapshot", inferenceSnap, "--target", "test-types-inference.main/test-fn-inference",
          "--tag", "predicate-evaluation", "--backend", "native,js,wasm", "--results-json", predicateResults]),
        runBatchedCoreTests(inferenceSnap, inferenceDefs, "native,js,wasm", [
          { target: "test-types-inference.main/test-list-inference", tag: "fold-method-context" },
          { tag: "list-reverse-index", names: ["typed-number-receiver", "keeps-number-and-string-element-types"] },
          { tag: "contextual-map-output" },
          { tag: "loop-empty-accumulator" },
        ]),
        runBatchedCoreTests(inferenceSnap, inferenceDefs, "native,js", [
          { target: "test-types-inference.main/test-fn-inference", tag: "predicate-errors" },
          { tag: "list-reverse-index" },
          { target: "test-types-inference.main/test-fn-inference", tag: "callback-arity" },
          { tag: "lexical-binder" },
        ]),
        runCoreTestsAsync(["--snapshot", inferenceSnap, "--tag", "empty-field-struct", "--backend", "native,js,wasm"],
          { CALCIT_PROOF_AUDIT: "1" }),
        runCoreTestsAsync(["--snapshot", "calcit/test-enum.cirru", "--backend", "native,js,wasm", "--tag", "nominal-namespace"]),
        runCoreTestsAsync(["--snapshot", "calcit/test-enum.cirru", "--backend", "native,js", "--tag", "local-type-shadow"]),
        runCoreTestsAsync(["--snapshot", inferenceSnap,
          "--target", "test-types-inference.main/slice-with-contract",
          "--target", "test-types-inference.main/option-recur-sum",
          "--target", "test-types-inference.main/option-recursive-count",
          "--backend", "native,js,wasm"]),

        // Representative 4-backend CLI/artifact smoke + `edit transaction --dry-run` / `--expect-revision` (#2121/#1553).
        (async () => {
          const rigidSnapshot = join(project, "rigid-fold-prefix.cirru");
          await copyFile("calcit/add.cirru", rigidSnapshot);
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
          const rigidPreview = JSON.parse(await runAsyncOn(rigidSnapshot, "edit", "transaction", "--code", rigidTransaction, "--dry-run", "--format", "json"));
          await runAsyncOn(rigidSnapshot, "edit", "transaction", "--code", rigidTransaction, "--expect-revision", rigidPreview.scoped_revision, "--format", "edn");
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
        })(),
        // CLI `--check-only --format json` + `fix --workflow strict --verify --format json` + side-effect suppression.
        (async () => {
          const aritySnapshot = join(project, "callback-arity.cirru");
          await copyFile("tests/fixtures/count-contract.cirru", aritySnapshot);
          await runEditsTransactionAsync([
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
            assertModesRejected({
              snap: aritySnapshot, modes: [[], ["js"], ["wasm"], ["wasi"]],
              emitPrefix: "callback-arity-extra", label: "callback-arity extra",
              diagnostic: /E_FN_ARG_TYPE_MISMATCH/, checkedOptions: factoryOptions,
              extraCheck: ({ detail, result }) => {
                assert.match(detail, /expects 1 args, got 2/);
                assert.doesNotMatch(result.stdout, /^arity-side-effect-must-not-run$/m);
              },
            }),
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
        })(),
        // CLI `query search --format json` coord == `fix --workflow strict --verify --format json` location.
        (async () => {
          const binderSnapshot = join(project, "lexical-binder-macro.cirru");
          await copyFile("calcit/add.cirru", binderSnapshot);
          await runEditsTransactionAsync([
            ["edit", "def", "app.main/make-callback", "--input-format", "cirru", "--code",
              "quote $ defmacro make-callback (captured)\n  quasiquote $ fn (other)\n    fn-type $ Fn T (-> T) (:generics T)\n    , ~captured"],
            ["edit", "def", "app.main/producer", "--input-format", "cirru", "--code",
              "quote $ defn producer (value)\n  let\n      callback $ make-callback value\n    &+ (callback 1) 1"],
            ["edit", "schema", "app.main/producer", "--input-format", "cirru", "--code",
              "quote $ Fn T (-> Number) (:generics T)"],
            ["edit", "def", "app.main/main!", "--overwrite", "--input-format", "cirru", "--code",
              "quote $ defn main! () (producer |outer)"],
            ["edit", "schema", "app.main/main!", "--input-format", "cirru", "--code", "quote $ Fn (-> Number)"],
            ["config", "set", "reload-fn", "app.main/main!"],
          ], binderSnapshot);
          const original = await readFile(binderSnapshot);
          const [refsRaw, strict] = await Promise.all([
            runAsyncOn(binderSnapshot, "query", "search", "value", "--exact", "--filter", "app.main/producer", "--format", "json"),
            spawnAsync(binary, [binderSnapshot, "fix", "--workflow", "strict", "--verify", "--format", "json"]),
            assertModesRejected({
              snap: binderSnapshot, modes: [["--check-only", "--all-defs"], [], ["js"]],
              emitPrefix: "lexical-binder-macro", label: "lexical macro smoke",
              diagnostic: /E_ERASED_GENERIC_RELATION/, requireJsArtifact: true,
              extraCheck: ({ result }) => assert.doesNotMatch(`${result.stdout}\n${result.stderr}`, /#lexical:|#call-type:/),
            }),
          ]);
          const returnLeaves = JSON.parse(refsRaw).data.definitions[0].matches.filter(match => match.node_kind === "leaf");
          assert.equal(returnLeaves.length, 1);
          const sourceCoord = returnLeaves[0].path.slice("code@".length).split(".").map(Number);
          if (strict.error) throw strict.error;
          assert.equal(strict.status, 1, strict.stderr);
          const diagnostics = JSON.parse(strict.stdout).diagnostics.filter(item => item.code === "E_ERASED_GENERIC_RELATION");
          assert.ok(diagnostics.length > 0);
          for (const diagnostic of diagnostics) {
            assert.deepEqual(diagnostic.location, { ns: "app.main", def: "producer", coord: sourceCoord });
          }
          assert.deepEqual(await readFile(binderSnapshot), original);
        })(),
        // CLI `query type-at --format json` on `test-traits.cirru`.
        (async () => {
          const [traitReceiverRes, descriptorTypeRes] = await Promise.all([
            runAsyncOn(traitSnapshot, "query", "type-at", "test-traits.main/describe-greeting", "--path", "code@3.1.0", "--format", "json"),
            runAsyncOn(traitSnapshot, "query", "type-at", "test-traits.main/retain-trait-metadata", "--path", "code@3.2", "--format", "json"),
          ]);
          const traitReceiver = JSON.parse(traitReceiverRes).data;
          assert.equal(traitReceiver.inferred_type, "T", "capabilities do not replace caller identity");
          for (const name of [".greeting", ".label"]) {
            const method = traitReceiver.static_methods.find(m => m.name === name);
            assert.equal(method?.status, "proven", `${name}: retain the declared qualified capability`);
            assert.equal(method.return_type, "string");
          }
          const descriptorType = JSON.parse(descriptorTypeRes);
          assert.deepEqual(descriptorType.diagnostics, []);
          assert.equal(descriptorType.data.inferred_type, "Trait");
          assert.deepEqual(
            (descriptorType.data.static_methods ?? []).map(m => m.name).sort(),
            [".debug", ".eq?", ".hash"],
            "descriptors advertise only core definition methods and do not advertise instance methods",
          );
          assert.deepEqual(await readFile(traitSnapshot), traitSource);
        })(),
      ]);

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

    // Part 2 (collapsed former Parts 3 + 4): #2077 named-entry replays, #2114 js-array-spread + type-at,
    // #2053 logging native/JS host test, batched def-value-schema replays, CLI fix edn/json smoke, and WASM scalar truthiness.
    async () => {
      const entrySnapshot = resolve("calcit/test-replay-entry.cirru");
      const dvSnap = "tests/fixtures/def-value-schema.cirru";
      const [originalEntryConfigRaw, dvDefs] = await Promise.all([
        runAsyncOn(entrySnapshot, "query", "config", "--format", "json"),
        loadSnapshotDefs(dvSnap),
      ]);
      const originalEntryConfig = JSON.parse(originalEntryConfigRaw);
      const browserTest = "app.replay.browser/answer#uses-the-selected-entry-target";
      const nodeTest = "app.replay.node/answer#uses-the-selected-entry-target";

      await Promise.all([
        // #2077: all 5 named-entry replays run concurrently.
        Promise.all([
          ["named-node", ["--entry", "node", "--target", "app.replay.node/answer"], 0, "js"],
          ["named-node-universal", ["--entry", "node", "--target", "app.replay.browser/answer"], 0, "native,js"],
          ["explicit-browser", ["--entry", "default", "--target", "app.replay.node/answer"], 1, "js"],
          ["mixed-default", [], 1, "js"],
          ["unknown-entry", ["--entry", "does-not-exist", "--target", "app.replay.browser/answer"], 1, "js"],
        ].map(async ([name, selection, expectedStatus, backends]) => {
          const report = join(project, `entry-${name}.json`);
          const result = await spawnAsync(process.execPath, ["scripts/run-core-tests.mjs",
            "--snapshot", entrySnapshot, "--backend", backends, "--results-json", report, ...selection],
          { ...options, env: { ...process.env, CALCIT_BIN: binary } });
          if (result.error) throw result.error;
          assert.equal(result.status, expectedStatus, `${name}: ${result.stdout}\n${result.stderr}`);
          if (name === "unknown-entry") {
            assert.match(result.stderr, /does-not-exist/);
            assert.doesNotMatch(result.stdout, /All non-excluded definition tests passed/);
            return;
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
        })),

        // #2114: js-array-spread JS replay + CLI `query type-at` check
        runCoreTestsAsync(["--snapshot", dvSnap, "--tag", "js-array-spread", "--backend", "js"]),
        (async () => {
          const arrayType = JSON.parse(await runAsyncOn(dvSnap,
            "query", "type-at", "app.js-spread/make-arrays", "--path", "code@3", "--format", "json"));
          assert.equal(arrayType.data.inferred_type, "JsObject");
        })(),

        // #2053: actual Unit returns, silent output, stdout/stderr, and JS host failures
        // (`log-unit` concrete-return-proof-v1 runs in-process in `p8_logging_unit_concrete_return_proof`).
        (async () => {
          const loggingSnap = join(project, "logging-unit.cirru");
          await copyFile("calcit/add.cirru", loggingSnap);
          await runEditsTransactionAsync([
            ["edit", "def", "app.main/log-unit", "--input-format", "cirru", "--code", "quote $ defn log-unit (value) (println value)"],
            ["edit", "schema", "app.main/log-unit", "--input-format", "cirru", "--code", "quote $ Fn String (-> Unit) (:features :io)"],
            ["edit", "def", "app.main/failing-log", "--input-format", "cirru", "--code",
              "quote $ defn failing-log () (println |must-not-print $ raise |log-argument-failed)"],
            ["edit", "schema", "app.main/failing-log", "--input-format", "cirru", "--code", "quote $ Fn (-> Unit) (:features :io)"],
            ["edit", "def", "app.main/main!", "--overwrite", "--input-format", "cirru", "--code",
              "quote $ defn main! () (assert= &unit $ log-unit |unit-stdout-probe) (assert= &unit $ eprintln |unit-stderr-probe) (assert= &unit $ echo |unit-echo-probe) &unit"],
            ["edit", "schema", "app.main/main!", "--input-format", "cirru", "--code", "quote $ Fn (-> Unit) (:features :io)"],
            ["config", "set", "reload-fn", "app.main/main!"],
          ], loggingSnap);
          const loggingBefore = await readFile(loggingSnap);
          const logJsOutput = join(project, "logging-js");
          const [, nativeLog, silent, nativeFailure] = await Promise.all([
            runAsyncOn(loggingSnap, "fix", "--workflow", "strict", "--verify", "--format", "json"),
            spawnAsync(binary, [loggingSnap]),
            spawnAsync(binary, ["crates/calcit-core/cirru/calcit-core.cirru", "test", "calcit.core/dbg",
              "--tag", "log", "--summary-only", "--require-match", "--format", "json"]),
            spawnAsync(binary, [loggingSnap, "--init-fn", "app.main/failing-log", "--reload-fn", "app.main/failing-log"]),
            runAsyncOn(loggingSnap, "--emit-path", logJsOutput, "js"),
          ]);
          assert.equal(nativeLog.status, 0, `${nativeLog.stdout}\n${nativeLog.stderr}`);
          assert.match(nativeLog.stdout, /^unit-stdout-probe$/m);
          assert.match(nativeLog.stdout, /^unit-echo-probe$/m);
          assert.doesNotMatch(nativeLog.stdout, /^unit-stderr-probe$/m);
          assert.match(nativeLog.stderr, /^unit-stderr-probe$/m);
          assert.equal(silent.status, 0, `${silent.stdout}\n${silent.stderr}`);
          const silentSummary = JSON.parse(silent.stdout);
          assert.equal(silentSummary.failed, 0);
          assert.equal(silentSummary.executed, 7);
          assert.doesNotMatch(silent.stderr, /unit-stderr|log-first-argument|log-second-argument/);
          assert.notEqual(nativeFailure.status, 0);
          assert.match(nativeFailure.stderr, /log-argument-failed/);
          assert.doesNotMatch(nativeFailure.stdout, /^must-not-print$/m);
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
          assert.deepEqual(await readFile(loggingSnap), loggingBefore);
        })(),

        // Batched def-value-schema replays + representative CLI `fix --rule` edn/json envelope smoke
        runBatchedCoreTests(dvSnap, dvDefs, "native,js,wasm", [
          { tag: "empty-collection-evidence" },
          { tag: "string-option-presence" },
          { tag: "enum-generic-payload" },
        ]),
        runBatchedCoreTests(dvSnap, dvDefs, "native,js", [
          { tag: "sort-selector-context" },
          { tag: "callback-container-shape" },
          { tag: "empty-collection-ref" },
          { tag: "recursive-nullable-exit" },
          { tag: "string-option-effects" },
        ]),
        runBatchedCoreTests(dvSnap, dvDefs, "js", [
          { tag: "sort-selector-assignment" },
          { tag: "empty-collection-assignment" },
        ]),
        (async () => {
          const roSnap = join(project, "def-value-ro.cirru");
          await copyFile(dvSnap, roSnap);
          const original = await readFile(roSnap);
          await Promise.all([
            assertFixRejected({ snap: roSnap, ns: "app.empty-evidence", def: "wrong-grown-map", rule: "assert-type-proof-v1", format: "edn", diagnostic: /E_ASSERT_TYPE_UNPROVEN|E_ASSERT_TYPE_MISMATCH/ }),
            assertFixRejected({ snap: roSnap, ns: "app.callback-origin", def: "enum-claim-open", rule: "assert-type-proof-v1", format: "json", diagnostic: /E_ASSERT_TYPE_UNPROVEN|E_ASSERT_TYPE_MISMATCH|E_CALL_ARGUMENT_UNPROVEN|E_FN_ARG_TYPE_MISMATCH/ }),
          ]);
          assert.deepEqual(await readFile(roSnap), original);
        })(),

        // WASM scalar truthiness exports + 2 representative CLI wasm/wasi --boundary native artifact smokes
        (async () => {
          const scalarSnapshot = join(project, "truthiness-scalars.cirru");
          await writeCalcitPackageBase(scalarSnapshot);
          const scalarNs = "calcit.core-truthiness-scalars";
          const scalarEntry = ["--init-fn", `${scalarNs}/main!`, "--reload-fn", `${scalarNs}/main!`];
          const scalarDef = (name, parameters, schema, body) => [
            ["edit", "def", `${scalarNs}/${name}`, "--input-format", "json-ast", "--code",
              JSON.stringify(["defwasm-export", name, parameters, body])],
            ["edit", "schema", `${scalarNs}/${name}`, "--input-format", "cirru", "--code", schema],
          ];
          await runEditsTransactionAsync([
            ["edit", "add-ns", scalarNs],
            ["edit", "def", `${scalarNs}/main!`, "--input-format", "json-ast", "--code", JSON.stringify(["defn", "main!", [], "&unit"])],
            ["edit", "schema", `${scalarNs}/main!`, "--input-format", "cirru", "--code", "quote $ Fn (-> Unit)"],
            ...scalarDef("choose-bool", ["value"], "quote $ Fn Bool (-> Number)", ["if", "value", "1", "2"]),
            ...scalarDef("empty-text", [], "quote $ Fn (-> String)", "|"),
            ...scalarDef("a-first-function", [], "quote $ Fn (-> Number)", "0"),
          ], scalarSnapshot);
          const scalarOutput = join(project, "truthiness-scalars-wasm");
          await Promise.all([
            (async () => {
              await runAsyncOn(scalarSnapshot, ...scalarEntry, "--emit-path", scalarOutput, "wasm");
              const { instance } = await loadWasmNoHost(join(scalarOutput, "program.wasm"), "scalar host");
              assert.equal(instance.exports["choose-bool"](0), 2);
              assert.equal(instance.exports["choose-bool"](1), 1);
              assert.notEqual(instance.exports["empty-text"](), 0, "an empty String must retain a nonzero heap identity");
            })(),
            ...[["choose-number", ["value"], "quote $ Fn Number (-> Number)", ["if", "value", "1", "2"], /E_NON_BOOL_CONDITION/],
              ["open", ["value"], "quote $ Fn Dynamic (-> Number)", ["if", "value", "1", "2"], /E_WASM_TARGET/]]
              .map(async ([label, parameters, schema, body, diagnostic]) => {
                const caseSnapshot = join(project, `truthiness-${label}.cirru`);
                await copyFile(scalarSnapshot, caseSnapshot);
                await runEditsTransactionAsync(scalarDef(`reject-${label}`, parameters, schema, body), caseSnapshot);
                await Promise.all([["wasm", []], ["wasi", ["--boundary", "native"]]].map(async ([target, extra]) => {
                  const output = join(project, `truthiness-${label}-${target}`);
                  const result = await spawnAsync(binary, [target, caseSnapshot, ...scalarEntry, ...extra, "--emit-path", output]);
                  if (result.error) throw result.error;
                  assert.notEqual(result.status, 0, `${label}/${target} must reject`);
                  assert.match(result.stderr, diagnostic);
                  await assertRejectedArtifacts(output, `${label}/${target}`, diagnostic);
                }));
              }),
          ]);
        })(),
      ]);

      const afterEntryConfig = JSON.parse(await runAsyncOn(entrySnapshot, "query", "config", "--format", "json"));
      assert.deepEqual(afterEntryConfig, originalEntryConfig, "replay must not mutate the source entry configuration");
    },

    // Part 3 (collapsed former Parts 5 + 6): batched def-value-schema replays, non-tail-recur 7-mode smoke,
    // truthiness JS/WASM replays, env-workflow, reset-result JS/WASM, and consolidated test-struct JS replay.
    async () => {
      const dvSnap = "tests/fixtures/def-value-schema.cirru";
      const truthinessCore = "crates/calcit-core/cirru/calcit-core.cirru";
      const [dvDefs, coreDefs, structDefs] = await Promise.all([
        loadSnapshotDefs(dvSnap),
        loadSnapshotDefs(truthinessCore),
        loadSnapshotDefs("calcit/test-struct.cirru"),
        copyFile("calcit/util.cirru", join(project, "util.cirru")),
      ]);

      await Promise.all([
        runBatchedCoreTests(dvSnap, dvDefs, "native,js", [
          { tag: "nested-literal-spread" },
          { tag: "empty-generic-family" },
          { tag: "ref-callback-inference" },
          { tag: "nominal-callback-origin" },
          { tag: "branch-call-proof" },
          { tag: "optional-callable" },
          { tag: "short-circuit-proof" },
        ]),
        runCoreTestsAsync(["--snapshot", dvSnap,
          "--target", "app.short-circuit/false-path", "--target", "app.short-circuit/two-values",
          "--target", "app.short-circuit/lexical-guard", "--target", "app.short-circuit/common-or",
          "--target", "app.short-circuit/compound#checked-index", "--target", "app.short-circuit/nested",
          "--backend", "native,wasm"]),

        // 7-mode CLI artifact smoke for non-tail-recur
        (async () => {
          const recurFixture = join(project, "non-tail-recur.cirru");
          await copyFile("tests/fixtures/non-tail-recur.cirru", recurFixture);
          await assertModesRejected({
            snap: recurFixture,
            modes: [[], ["--check-only"], ["js"], ["wasm"], ["wasm", "--check-only"], ["wasi"], ["wasi", "--check-only"]],
            baseArgs: ["--init-fn", "app.main/bad-in-list", "--reload-fn", "app.main/bad-in-list"],
            emitPrefix: "recur-bad-in-list", label: "bad-in-list",
            diagnostic: /tail position/, requireJsArtifact: true,
          });
        })(),

        // Truthiness JS strict Bool guard replay
        (async () => {
          const truthinessTests = ["if", "or", "and"].flatMap(name =>
            coreDefs.get(`calcit.core/${name}`).tests.filter(test => test.tags.includes("truthiness")));
          assert.equal(truthinessTests.length, 15);
          const truthinessExcluded = new Set([
            "condition-and-selected-branch-errors-propagate",
            "then-branch-error-propagates",
            "else-branch-error-propagates",
            "rejects-non-bool-conditions-at-runtime",
            "rejects-non-bool-operands-at-runtime",
            "narrows-non-nil-and-bool-predicates",
          ]);
          const staticTruthinessTests = truthinessTests.filter(test => !truthinessExcluded.has(test.name));
          const truthinessSnapshot = join(project, "truthiness.cirru");
          await writeCalcitPackageBase(truthinessSnapshot);
          await runEditsTransactionAsync([
            ["edit", "add-ns", "calcit.core-truthiness"],
            ["edit", "def", "calcit.core-truthiness/choose-bool", "--input-format", "json-ast", "--code",
              JSON.stringify(["defn", "choose-bool", ["condition"], ["if", "condition", "|yes", "|no"]])],
            ["edit", "schema", "calcit.core-truthiness/choose-bool", "--input-format", "cirru", "--code",
              "quote $ Fn Bool (-> String)"],
            ["edit", "def", "calcit.core-truthiness/run-tests", "--input-format", "json-ast", "--code",
              JSON.stringify(["defn", "run-tests", [], ...staticTruthinessTests.map(test => test.code),
                ["assert=", "|yes", ["choose-bool", "true"]], ["assert=", "|no", ["choose-bool", "false"]], "&unit"])],
            ["edit", "schema", "calcit.core-truthiness/run-tests", "--input-format", "cirru", "--code",
              "quote $ Fn (-> Unit)"],
          ], truthinessSnapshot);
          const truthinessEntry = ["--init-fn", "calcit.core-truthiness/run-tests", "--reload-fn", "calcit.core-truthiness/run-tests"];
          const truthinessOutput = join(project, "truthiness-js");
          await runAsyncOn(truthinessSnapshot, ...truthinessEntry, "--emit-path", truthinessOutput, "js");
          const truthinessModule = await import(pathToFileURL(join(truthinessOutput, "calcit.core-truthiness.mjs")).href);
          truthinessModule.run_tests();
          assert.equal(truthinessModule.choose_bool(true), "yes");
          assert.equal(truthinessModule.choose_bool(false), "no");
          for (const value of [null, undefined, 0, -0, "", NaN, Infinity, {}, [], Symbol("host"),
            { [Symbol.toPrimitive]() { throw new Error("coercion must not run"); } }]) {
            assert.throws(() => truthinessModule.choose_bool(value), /if condition expects a Bool/,
              "non-Bool JS value must throw in choose_bool");
          }
          const truthinessCode = await readFile(join(truthinessOutput, "calcit.core-truthiness.mjs"), "utf8");
          assert.match(truthinessCode, /\$assertBool\(condition\)/,
            "unchecked Bool parameter conditions must enforce runtime strict Bool check");
          assert.doesNotMatch(truthinessCode, /_calcit_truthy/, "conditional lowering must not require a new runtime export");
        })(),

        // Single-evaluation condition semantics across JS and WASM (native eval runs in-process in `p8_truthiness_effects_native_eval`)
        (async () => {
          const effectsSnapshot = join(project, "truthiness-effects.cirru");
          await writeCalcitPackageBase(effectsSnapshot);
          const bumpCount = ["let", [], ["reset!", "truthiness-count", ["inc", ["deref", "truthiness-count"]]]];
          const effectsTest = ["do",
            ["reset!", "truthiness-count", "0"], ["assert=", "1", ["truthiness-bool-once", "true"]],
            ["assert=", "2", ["deref", "truthiness-count"]],
            ["reset!", "truthiness-count", "0"], ["assert=", "2", ["truthiness-bool-once", "false"]],
            ["assert=", "2", ["deref", "truthiness-count"]]];
          await runEditsTransactionAsync([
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
          ], effectsSnapshot);
          const effectsEntry = ["--init-fn", "calcit.core-truthiness-effects/run-tests", "--reload-fn", "calcit.core-truthiness-effects/run-tests"];
          const effectsJs = join(project, "truthiness-effects-js");
          const effectsWasm = join(project, "truthiness-effects-wasm");
          await Promise.all([
            runAsyncOn(effectsSnapshot, ...effectsEntry, "--emit-path", effectsJs, "js"),
            runAsyncOn(effectsSnapshot, ...effectsEntry, "--emit-path", effectsWasm, "wasm"),
          ]);
          (await import(pathToFileURL(join(effectsJs, "calcit.core-truthiness-effects.mjs")).href)).run_tests();
          (await loadWasmNoHost(join(effectsWasm, "program.wasm"), "conditional effect host")).instance.exports["run-tests"]();
        })(),

        // Environment proof workflow (native + JS with controlled host env values)
        (async () => {
          const envDef = structDefs.get("test-struct.main/read-env-option");
          const envTests = envDef.tests.filter(test => test.tags.includes("env-proof"));
          const envCoreTests = coreDefs.get("calcit.core/get-env").tests;
          assert.equal(envTests.length, 2);
          assert.equal(envCoreTests.length, 2);
          const envSnapshot = join(project, "env-workflow.cirru");
          await copyFile("tests/fixtures/deep-recursion.cirru", envSnapshot);
          await runEditsTransactionAsync([
            ["edit", "rm-def", "app.main/f"],
            ["edit", "def", "app.main/read-env-option", "--input-format", "json-ast", "--code", JSON.stringify(envDef.code)],
            ["edit", "schema", "app.main/read-env-option", "--input-format", "json-ast", "--code", JSON.stringify(envDef.schema)],
            ["edit", "def", "app.main/main!", "--overwrite", "--input-format", "json-ast", "--code",
              JSON.stringify(["defn", "main!", [], ...[...envCoreTests, ...envTests].map(test => test.code), "&unit"])],
            ["edit", "def", "app.main/reload!", "--overwrite", "--input-format", "json-ast", "--code",
              JSON.stringify(["defn", "reload!", [], "&unit"])],
          ], envSnapshot);
          const envSource = await readFile(envSnapshot);
          const envOutput = join(project, "env-js");
          await Promise.all([
            runAsyncOn(envSnapshot, "fix", "--workflow", "strict", "--verify", "--format", "edn"),
            runAsyncOn(envSnapshot, "--emit-path", envOutput, "js"),
          ]);
          const envModule = await import(pathToFileURL(join(envOutput, "app.main.mjs")).href);
          const envKey = "__CALCIT_ENV_PROOF_1788__";
          const missingEnvKey = "__CALCIT_ENV_MISSING_7E01__";
          const savedEnv = new Map([envKey, missingEnvKey].map(key => [key, process.env[key]]));
          try {
            delete process.env[missingEnvKey];
            await Promise.all([undefined, "", "hello", "你好 🌱"].map(async value => {
              const childEnv = { ...process.env };
              delete childEnv[missingEnvKey];
              if (value === undefined) delete childEnv[envKey];
              else childEnv[envKey] = value;
              const res = await spawnAsync(binary, [envSnapshot], { ...options, env: childEnv });
              if (res.error) throw res.error;
              assert.equal(res.status, 0, `env native (${String(value)})\n${res.stdout}\n${res.stderr}`);
            }));
            for (const value of [undefined, "", "hello", "你好 🌱"]) {
              if (value === undefined) delete process.env[envKey];
              else process.env[envKey] = value;
              envModule.main_$x_();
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
        })(),

        // Reset result workflow (strict workflow + JS + WASM global ref; native eval runs in-process in `p8_reset_result_native_eval`)
        (async () => {
          const resetOwners = ["assign-number", "assign-alias", "assign-option", "assign-open", "reset-proof-count", "assign-global"];
          const resetDefinitions = resetOwners.map(name => structDefs.get(`test-struct.main/${name}`));
          const resetTests = resetDefinitions.flatMap(d => d.tests.filter(test => test.tags.includes("reset-proof")));
          const resetCoreTests = ["reset!", "swap!"].flatMap(name =>
            coreDefs.get(`calcit.core/${name}`).tests.filter(test => test.tags.includes("reset-proof")));
          assert.equal(resetTests.length, 4);
          assert.deepEqual(resetCoreTests.map(test => test.name).sort(), [
            "empty-initializer-needs-explicit-payload", "expanded-result-is-the-assigned-value",
            "function-map-keys-survive-writes", "nested-assignment-returns-final-value",
            "opaque-function-storage-is-reflexive", "preserves-typed-ref-with-extra-args",
            "returns-assigned-scalar",
          ]);
          const portableResetCoreTests = resetCoreTests.filter(test =>
            test.name !== "function-map-keys-survive-writes" && test.name !== "opaque-function-storage-is-reflexive");
          const resetSnapshot = join(project, "reset-result.cirru");
          const resetWasm = join(project, "reset-global.wasm.cirru");
          await Promise.all([
            copyFile("tests/fixtures/deep-recursion.cirru", resetSnapshot),
            copyFile("tests/fixtures/deep-recursion.cirru", resetWasm),
          ]);
          const resetOps = [["edit", "rm-def", "app.main/f"]];
          for (const definition of resetDefinitions) {
            const name = definition.id.split("/")[1];
            resetOps.push(
              ["edit", "def", `app.main/${name}`, "--input-format", "json-ast", "--code", JSON.stringify(definition.code)],
              ["edit", "schema", `app.main/${name}`, "--input-format", "json-ast", "--code", JSON.stringify(definition.schema)],
            );
          }
          resetOps.push(
            ["edit", "def", "app.main/main!", "--overwrite", "--input-format", "json-ast", "--code",
              JSON.stringify(["defn", "main!", [], ...[...resetTests, ...portableResetCoreTests].map(test => test.code), "&unit"])],
            ["edit", "schema", "app.main/main!", "--input-format", "cirru", "--code",
              "quote $ Fn (-> Unit) (:features :state) (:open :reflect)"],
            ["edit", "def", "app.main/reload!", "--overwrite", "--input-format", "cirru", "--code", "quote $ defn reload! () &unit"],
          );
          const resetWasmTests = resetTests.filter(test => test.tags.includes("reset-wasm"));
          assert.equal(resetWasmTests.length, 1);
          const resetWasmOps = [
            ...resetOps.filter(op => op[0] === "edit" && ["app.main/f", "app.main/reset-proof-count", "app.main/assign-global"].includes(op[2])),
            ...["main!", "reload!"].map(name => ["edit", "def", `app.main/${name}`, "--overwrite", "--input-format", "json-ast", "--code",
              JSON.stringify(["defn", name, [], "&unit"])]),
            ["edit", "def", "app.main/run-tests", "--input-format", "json-ast", "--code",
              JSON.stringify(["defwasm-export", "run-tests", [], ...resetWasmTests.map(test => test.code), "&unit"])],
            ["edit", "schema", "app.main/run-tests", "--input-format", "cirru", "--code", "quote $ Fn (-> Unit)"],
          ];
          await Promise.all([
            runEditsTransactionAsync(resetOps, resetSnapshot),
            runEditsTransactionAsync(resetWasmOps, resetWasm),
          ]);
          const resetOutput = join(project, "reset-js");
          const resetWasmOutput = join(project, "reset-global-wasm");
          await Promise.all([
            runAsyncOn(resetSnapshot, "fix", "--workflow", "strict", "--verify", "--format", "edn"),
            runAsyncOn(resetSnapshot, "--emit-path", resetOutput, "js"),
            runAsyncOn(resetWasm, "--init-fn", "app.main/run-tests", "--reload-fn", "app.main/run-tests", "--emit-path", resetWasmOutput, "wasm"),
          ]);
          (await import(pathToFileURL(join(resetOutput, "app.main.mjs")).href)).main_$x_();
          (await loadWasmNoHost(join(resetWasmOutput, "program.wasm"), "reset host")).instance.exports["run-tests"]();
        })(),

        // Consolidated `test-struct.cirru` JS runtime replay (25 attached tests; native runs in `p7_part6_test_struct_attached_tests`)
        (async () => {
          const structSnap = join(project, "test-struct-replay.cirru");
          await copyFile("calcit/test-struct.cirru", structSnap);
          const pickTag = (owners, tag, expected) => {
            const matched = owners.flatMap(name => structDefs.get(`test-struct.main/${name}`).tests.filter(t => t.tags.includes(tag)));
            assert.equal(matched.length, expected, `test-struct tag=${tag}`);
            return matched;
          };
          const allStructTests = [
            ...pickTag(["read-context-box", "read-number-box"], "nominal-contextual", 2),
            ...pickTag(["NullableNumberStore", "NullableEventStore", "NullableLiteralStore",
              "nullable-literal-return", "nullish-literal-list", "checked-literal-alias"], "collection-proof", 7),
            ...pickTag(["empty-list-proof", "empty-set-proof", "empty-map-proof", "collect-unique-proof"], "empty-container-proof", 4),
            ...pickTag(["nullable-choice", "nullable-reversed-choice", "nullable-match", "nullable-let-choice",
              "nullable-shadow-choice", "nullable-callback-choice", "nullable-raised-choice"], "contextual-proof", 7),
            ...pickTag(["NullableNumberStore", "NullableEventStore"], "js-nullish-container", 5),
          ];
          await runEditsTransactionAsync([
            ["edit", "def", "test-struct.main/all-proof-replays", "--input-format", "json-ast", "--code",
              JSON.stringify(["defn", "all-proof-replays", [], ...allStructTests.map(t => t.code), "&unit"])],
            ["edit", "schema", "test-struct.main/all-proof-replays", "--input-format", "cirru", "--code", "quote $ Fn (-> Unit)"],
          ], structSnap);
          const entry = ["--init-fn", "test-struct.main/all-proof-replays", "--reload-fn", "test-struct.main/all-proof-replays"];
          const structJsOut = join(project, "test-struct-all-js");
          await runAsyncOn(structSnap, ...entry, "--emit-path", structJsOut, "js");
          (await import(pathToFileURL(join(structJsOut, "test-struct.main.mjs")).href)).all_proof_replays();
        })(),
      ]);
    },

    // Part 4 (former Part 7): calcit-core cross-backend JS/WASM runtime replays
    // (tail/shortcut/async/enum-key), WASM positive exports, nominal-write, and 7-mode artifact smoke.
    async () => {
      const coreFile = "crates/calcit-core/cirru/calcit-core.cirru";
      const coreDefs = await loadSnapshotDefs(coreFile);

      const tagged = (target, tag, expectedLen) => {
        const matched = coreDefs.get(target).tests.filter(test => test.tags.includes(tag));
        assert.equal(matched.length, expectedLen, `${target} tag=${tag}`);
        return matched;
      };
      const tests = tagged("calcit.core/assert-type", "assert-boundary", 10);
      const returnTests = tagged("calcit.core/fn-type", "return-boundary", 3);
      const callTests = tagged("calcit.core/fn-type", "call-boundary", 19);
      const genericTests = tagged("calcit.core/fn-type", "generic-call-proof", 1);
      const hintTests = tagged("calcit.core/fn-type", "hint-value-boundary", 3);
      const asyncTests = tagged("calcit.core/fn-type", "async-return-boundary", 1);
      const tailTests = tagged("calcit.core/foldl-compare", "tail-return-proof", 3);
      const restTests = tagged("calcit.core/&str-spaced", "tail-return-proof", 1);
      const formattingTests = tagged("calcit.core/str-spaced", "tail-return-proof", 1);
      const mappingTests = tagged("calcit.core/&list:map", "generic-fold-proof", 1);
      const assertionTests = tagged("calcit.core/assert=", "tail-return-proof", 1);
      const resultTests = tagged("calcit.core/Result", "nominal-branch-proof", 1);
      const applyTests = coreDefs.get("calcit.core/&list:apply").tests.filter(t => t.name === "preserves-homogeneous-function-result-types");
      assert.equal(applyTests.length, 1);
      const shortcutTests = tagged("calcit.core/&list:foldl-shortcut", "shortcut-fold-proof", 5);
      const scalar = tests.filter(test => test.tags.includes("assert-scalar-wasm"));
      assert.equal(scalar.length, 4);

      const makeEvidenceSnap = async (fileName, trees, extraEdits = []) => {
        const snap = join(project, fileName);
        await writeCalcitPackageBase(snap);
        await runEditsTransactionAsync([
          ["edit", "add-ns", "calcit.assert-evidence"],
          ["edit", "def", "calcit.assert-evidence/run-tests", "--overwrite", "--input-format", "json-ast", "--code",
            JSON.stringify(["defwasm-export", "run-tests", [], ...trees, "1"])],
          ["edit", "schema", "calcit.assert-evidence/run-tests", "--input-format", "cirru", "--code",
            "quote $ Fn (-> Number) (:open :reflect)"],
          ["config", "set", "init-fn", "calcit.assert-evidence/run-tests"],
          ["config", "set", "reload-fn", "calcit.assert-evidence/run-tests"],
          ...extraEdits,
        ], snap);
        return snap;
      };

      const runWasmExport = async (snap, outDir, label) => {
        await runAsyncOn(snap, "wasm", "--emit-path", outDir);
        const { instance } = await loadWasmNoHost(join(outDir, "program.wasm"), label);
        assert.equal(instance.exports["run-tests"](), 1);
      };

      await Promise.all([
        // Block A: tail exits (JS + WASM closure & named; `str-spaced` zero-arg rejection runs in-process in `p8_str_spaced_*`)
        (async () => {
          const tailSnap = await makeEvidenceSnap("ev-tail.cirru",
            [...tailTests, ...restTests, ...genericTests, ...formattingTests, ...mappingTests, ...assertionTests, ...resultTests, ...applyTests].map(t => t.code));
          const tailJsOut = join(project, "tail-exits-js");
          await runAsyncOn(tailSnap, "--emit-path", tailJsOut, "js");
          assert.equal((await import(pathToFileURL(join(tailJsOut, "calcit.assert-evidence.mjs")).href)).run_tests(), 1);

          const scalarTailTests = tailTests.filter(t => t.name === "typed-number-exits");
          assert.equal(scalarTailTests.length, 1);
          const stepCode = scalarTailTests[0].code[1][0][1];
          assert.equal(stepCode[0], "fn");
          assert.equal(stepCode[2][0], "fn-type");
          const [closureSnap, namedSnap] = await Promise.all([
            makeEvidenceSnap("ev-tail-closure.cirru", scalarTailTests.map(t => t.code)),
            makeEvidenceSnap("ev-tail-named.cirru", [["assert=", "0", ["tail-step", "4"]]], [
              ["edit", "def", "calcit.assert-evidence/tail-step", "--input-format", "json-ast", "--code",
                JSON.stringify(["defn", "tail-step", ...stepCode.slice(1)])],
              ["edit", "schema", "calcit.assert-evidence/tail-step", "--input-format", "json-ast", "--code",
                JSON.stringify(stepCode[2][1][0] === "quote" ? stepCode[2][1][1] : stepCode[2][1])],
            ]),
          ]);
          await Promise.all([
            runWasmExport(closureSnap, join(project, "closure-tail-wasm"), "tail closure"),
            runWasmExport(namedSnap, join(project, "tail-exits-wasm"), "tail named"),
          ]);
        })(),

        // Block B: shortcut fold (JS + WASM runtime)
        (async () => {
          const directShortcutTests = shortcutTests.filter(t => t.name === "shortcut-right-order");
          assert.equal(directShortcutTests.length, 1);
          const shortcutRunSnap = await makeEvidenceSnap("ev-shortcut-run.cirru", directShortcutTests.map(t => t.code));
          const shortcutWasmOut = join(project, "shortcut-wasm");
          const shortcutJsOut = join(project, "shortcut-js-out");
          await Promise.all([
            runWasmExport(shortcutRunSnap, shortcutWasmOut, "shortcut"),
            runAsyncOn(shortcutRunSnap, "--emit-path", shortcutJsOut, "js"),
          ]);
          assert.equal((await import(pathToFileURL(join(shortcutJsOut, "calcit.assert-evidence.mjs")).href)).run_tests(), 1);
        })(),

        // Block C: static boundary JS + JS async Promise adoption + scalar WASM + enum-key JS/WASM host boundary
        // (8-case native `enum-key-*` matrix runs in-process in `p8_enum_key_contains_native_eval_matrix`).
        (async () => {
          const coreOnlyVariadic = new Set([
            "literal-spread-into-rest-local", "plain-call-into-rest-local",
            "iife-with-rest-param", "iife-rest-param-recur", "rest-callee-in-hof",
          ]);
          const userCallTests = callTests.filter(t => !coreOnlyVariadic.has(t.name));
          const openBoundaryNames = new Set([
            "preserves-explicit-open-identity", "callable-return-contract", "dynamic-storage-return-contract",
            "dynamic-storage-call-contract", "checked-number-to-concrete-call", "explicit-unit-return-contract",
            "typed-callable-to-open-storage", "open-element-narrowed-before-concrete-call",
            "open-element-classified-before-payload", "open-element-generic-propagation",
          ]);
          const staticBoundaryTests = [...tests, ...returnTests, ...userCallTests, ...hintTests, ...asyncTests]
            .filter(t => !openBoundaryNames.has(t.name));

          const enumKeyCases = [
            ["zero", "0", true], ["negative-zero", "-0", true], ["fraction", "1.5", true],
            ["unit", "&unit", false], ["false", "false", false], ["true", "true", false],
            ["string", "|0", false], ["tag", ":zero", false],
          ];
          const enumKeyEdits = [
            ["edit", "def", "calcit.assert-evidence/enum-key", "--input-format", "json-ast", "--code",
              JSON.stringify(["defn", "enum-key", ["value", "key"], [".contains?", "value", "key"]])],
            ["edit", "schema", "calcit.assert-evidence/enum-key", "--input-format", "cirru", "--code",
              "quote $ Fn T K (-> Bool) (:generics T K) (:where $ T Contains)"],
            ...enumKeyCases.flatMap(([name, key]) => [
              ["edit", "def", `calcit.assert-evidence/enum-key-${name}`, "--input-format", "json-ast", "--code",
                JSON.stringify(["defwasm-export", `enum-key-${name}`, [], ["enum-key", ["Option", ":some", "1"], key]])],
              ["edit", "schema", `calcit.assert-evidence/enum-key-${name}`, "--input-format", "cirru", "--code", "quote $ Fn (-> Bool)"],
            ]),
          ];

          const [staticBoundSnap, enumKeySnap] = await Promise.all([
            makeEvidenceSnap("ev-static-bound.cirru", staticBoundaryTests.map(t => t.code), [
              ["edit", "def", "calcit.assert-evidence/make-async-tail", "--input-format", "json-ast", "--code",
                JSON.stringify(["defn", "make-async-tail", [], asyncTests[0].code])],
              ["edit", "schema", "calcit.assert-evidence/make-async-tail", "--input-format", "cirru", "--code",
                "quote $ Fn (-> AnyFn) (:open :host)"],
            ]),
            makeEvidenceSnap("ev-enum-key.cirru", scalar.map(t => t.code), enumKeyEdits),
          ]);
          const staticOut = join(project, "static-bound-js");
          const enumJsOut = join(project, "enum-key-js");
          const enumWasmOut = join(project, "enum-key-wasm");
          await Promise.all([
            runAsyncOn(staticBoundSnap, "--emit-path", staticOut, "js"),
            runAsyncOn(enumKeySnap, "--emit-path", enumJsOut, "js"),
            runAsyncOn(enumKeySnap, "wasm", "--emit-path", enumWasmOut),
          ]);
          const staticMod = await import(pathToFileURL(join(staticOut, "calcit.assert-evidence.mjs")).href);
          assert.equal(staticMod.run_tests(), 1);
          const pending = staticMod.make_async_tail()(3);
          assert.ok(pending instanceof Promise, "async forwarding must return a Promise");
          assert.equal(await pending, 3);

          const enumJs = await import(pathToFileURL(join(enumJsOut, "calcit.assert-evidence.mjs")).href);
          const { instance: enumWasm } = await loadWasmNoHost(join(enumWasmOut, "program.wasm"), "enum-key");
          assert.equal(enumWasm.exports["run-tests"](), 1);
          for (const [name, , valid] of enumKeyCases) {
            const target = `calcit.assert-evidence/enum-key-${name}`;
            if (valid) {
              assert.equal(enumJs[`enum_key_${name.replaceAll("-", "_")}`](), true, target);
              assert.equal(enumWasm.exports[`enum-key-${name}`](), 1, target);
            } else {
              assert.throws(() => enumJs[`enum_key_${name}`](), Error, target);
              assert.throws(() => enumWasm.exports[`enum-key-${name}`](), WebAssembly.RuntimeError, target);
            }
          }
        })(),

        // Block D: WASM positives (uncalled helper, named do, runtime parameter, unit, nominal-write)
        // + 7-mode shared-preprocessor CLI artifact smoke.
        (async () => {
          const helperEdits = [
            ["edit", "add-ns", "calcit.placeholder-helper"],
            ["edit", "def", "calcit.placeholder-helper/format-value", "--input-format", "cirru", "--code",
              "quote $ defn format-value () $ format-to-lisp 42"],
            ["edit", "schema", "calcit.placeholder-helper/format-value", "--input-format", "cirru", "--code", "quote $ Fn (-> String)"],
            ["edit", "def", "calcit.placeholder-helper/do", "--input-format", "cirru", "--code", "quote $ defn do () 42"],
            ["edit", "schema", "calcit.placeholder-helper/do", "--input-format", "cirru", "--code", "quote $ Fn (-> Number)"],
            ["edit", "add-import", "calcit.assert-evidence", "--input-format", "cirru", "--code",
              "quote $ calcit.placeholder-helper :refer $ format-value"],
            ["edit", "add-import", "calcit.assert-evidence", "--overwrite", "--input-format", "cirru", "--code",
              "quote $ calcit.placeholder-helper :as helper"],
          ];
          const nominalWriteTest = ["let", [["original", ["WriteState", ":count", "1", ":label", "|kept"]],
            ["updated", ["write-count", "original", "2"]]],
            ["assert=", "1", [":count", "original"]], ["assert=", "2", [":count", "updated"]],
            ["assert=", "|kept", [":label", "updated"]],
            ["assert", "|updated-keeps-WriteState-definition", ["=", ["Option", ":some", "WriteState"], ["&struct:definition", "updated"]]]];
          const [uncalledSnap, namedDoSnap, paramSnap, unitSnap, nominalSnap, sevenModeSnap] = await Promise.all([
            makeEvidenceSnap("p10-uncalled.cirru", scalar.map(t => t.code), helperEdits),
            makeEvidenceSnap("p10-named-do.cirru", [["assert=", "42", ["let", [["callback", "helper/do"]], ["callback"]]]], helperEdits),
            makeEvidenceSnap("p10-param.cirru", [], [
              ["edit", "def", "calcit.assert-evidence/run-tests", "--overwrite", "--input-format", "cirru", "--code",
                "quote $ defwasm-export run-tests (flag) $ if flag 0 7"],
              ["edit", "schema", "calcit.assert-evidence/run-tests", "--input-format", "cirru", "--code", "quote $ Fn Bool (-> Number)"],
            ]),
            makeEvidenceSnap("p10-unit.cirru", [], [
              ["edit", "def", "calcit.assert-evidence/run-tests", "--overwrite", "--input-format", "cirru", "--code",
                "quote $ defwasm-export run-tests (flag) $ if flag &unit &unit"],
              ["edit", "schema", "calcit.assert-evidence/run-tests", "--input-format", "cirru", "--code", "quote $ Fn Bool (-> Unit)"],
            ]),
            makeEvidenceSnap("p10-nominal.cirru", [nominalWriteTest], [
              ["edit", "def", "calcit.assert-evidence/WriteState", "--input-format", "cirru", "--code",
                "quote $ defstruct WriteState (:count Number) (:label String)"],
              ["edit", "def", "calcit.assert-evidence/write-count", "--input-format", "cirru", "--code",
                "quote $ defn write-count (state incoming) (state .assoc :count incoming)"],
              ["edit", "schema", "calcit.assert-evidence/write-count", "--input-format", "cirru", "--code",
                "quote $ Fn WriteState Number (-> WriteState)"],
            ]),
            makeEvidenceSnap("p10-7mode-smoke.cirru", [["assert-type", "|hello", "'Number"]]),
          ]);
          const paramOut = join(project, "p10-param-wasm");
          const unitOut = join(project, "p10-unit-wasm");
          const nominalJsOut = join(project, "p10-nominal-js");
          const nominalWasmOut = join(project, "p10-nominal-wasm");

          await Promise.all([
            runWasmExport(uncalledSnap, join(project, "p10-uncalled-wasm"), "uncalled"),
            runWasmExport(namedDoSnap, join(project, "p10-named-do-wasm"), "named-do"),
            runAsyncOn(paramSnap, "wasm", "--emit-path", paramOut),
            runAsyncOn(unitSnap, "wasm", "--emit-path", unitOut),
            runAsyncOn(nominalSnap, "--emit-path", nominalJsOut, "js"),
            runWasmExport(nominalSnap, nominalWasmOut, "nominal"),
            assertModesRejected({
              snap: sevenModeSnap,
              modes: [[], ["--check-only"], ["js"], ["wasm"], ["wasm", "--check-only"], ["wasi"], ["wasi", "--check-only"]],
              emitPrefix: "p10-7mode", label: "assert-type |hello 'Number",
              diagnostic: /E_ASSERT_TYPE_MISMATCH/, checkArtifacts: false,
              extraCheck: async ({ mode, output, result }) => {
                const diag = `${result.stdout}\n${result.stderr}`;
                assert.ok(diag.includes("calcit.assert-evidence/run-tests"), diag);
                assert.ok(/preprocessing|(?:warnings|errors), (?:runner|codegen) blocked/.test(diag), diag);
                if (mode.includes("wasm") || mode.includes("wasi")) {
                  await assert.rejects(readFile(join(output, "program.wasm")), { code: "ENOENT" });
                }
              },
            }),
          ]);
          const paramWasm = (await loadWasmNoHost(join(paramOut, "program.wasm"), "param")).instance;
          assert.equal(paramWasm.exports["run-tests"](1), 0);
          assert.equal(paramWasm.exports["run-tests"](0), 7);
          const unitWasm = (await loadWasmNoHost(join(unitOut, "program.wasm"), "unit")).instance;
          assert.equal(unitWasm.exports["run-tests"](1), 0);
          assert.equal(unitWasm.exports["run-tests"](0), 0);
          assert.equal((await import(pathToFileURL(join(nominalJsOut, "calcit.assert-evidence.mjs")).href)).run_tests(), 1);
        })(),
      ]);
    },

    // Part 5 (former Part 8): JS runtime replays (first-method, def-value-schema,
    // trait-bound-return, count-contract, typed-rest-spread, set!).
    async () => {
      const [defValueDefs, traitDefs, countDefs, restSpreadDefs, testJsDefs] = await Promise.all([
        loadSnapshotDefs("tests/fixtures/def-value-schema.cirru"),
        loadSnapshotDefs("tests/fixtures/trait-bound-return.cirru"),
        loadSnapshotDefs("tests/fixtures/count-contract.cirru"),
        loadSnapshotDefs("tests/fixtures/typed-rest-spread.cirru"),
        loadSnapshotDefs("calcit/test-js.cirru"),
      ]);

      await Promise.all([
        // 1. Static first-method-* JS runtime replay
        (async () => {
          const recStaticSnap = join(project, "recursive-fields-static.cirru");
          await writeCalcitPackageBase(recStaticSnap);
          const firstMethodDefs = [
            ["loop-occurrence-log", "defmacro loop-occurrence-log () (println |loop-occurrence-token) (quasiquote 7)", "Macro (-> $ Expr Number) (:capabilities :log)"],
            ["first-method-direct", "defn first-method-direct () $ loop ((n 0) (value (Option :none))) (if (&< n 1) (recur 1 (Option :some 7)) ((value .unwrap) .to-string))", "Fn (-> String)"],
            ["first-method-reversed", "defn first-method-reversed () $ loop ((n 0) (value (Option :none))) (if (&>= n 1) ((value .unwrap) .to-string) (recur 1 (Option :some 7)))", "Fn (-> String)"],
            ["first-method-alias", "defn first-method-alias () $ loop ((n 0) (value (Option :none))) (let ((alias value)) (if (&< n 1) (recur 1 (Option :some 7)) ((alias .unwrap) .to-string)))", "Fn (-> String)"],
            ["first-method-captured", "defn first-method-captured () $ loop ((n 0) (value (Option :none))) (let ((render (fn () ((value .unwrap) .to-string)))) (if (&< n 1) (recur 1 (Option :some 7)) (render)))", "Fn (-> String)"],
            ["first-method-shadowed", "defn first-method-shadowed () $ loop ((n 0) (value (Option :none))) (let ((alias value) (value (Option :some |shadow))) (assert= |shadow ((value .unwrap) .to-string)) (if (&< n 1) (recur 1 (Option :some 7)) ((alias .unwrap) .to-string)))", "Fn (-> String)"],
            ["first-method-effects", "defn first-method-effects () $ loop ((n 0) (value (Option :none))) (if (&< n 1) (recur 1 (Option :some (loop-occurrence-log))) ((value .unwrap) .to-string))", "Fn (-> String)"],
            ["first-method-forwarded", "defn first-method-forwarded () $ loop ((n 0) (left (Option :none)) (right (Option :none))) (if (&< n 2) (recur (inc n) (Option :some 7) left) ((right .unwrap) .to-string))", "Fn (-> String)"],
            ["first-method-staged", "defn first-method-staged () $ loop ((n 0) (left (Option :none)) (right (Option :none))) (if (&< n 1) (recur 1 (Option :some 7) right) (if (&< n 2) (recur 2 left (Option :some (left .unwrap))) ((right .unwrap) .to-string)))", "Fn (-> String)"],
            ["first-method-match-join", "defn first-method-match-join () $ loop ((n 0) (value (Option :none))) (let ((next (match value ((:none) (Option :some 7)) ((:some payload) value)))) (if (&< n 1) (recur 1 next) ((value .unwrap) .to-string)))", "Fn (-> String)"],
            ["first-method-if-join", "defn first-method-if-join () $ loop ((n 0) (value (Option :none))) (let ((next (if (&>= n 1) value (Option :some 7)))) (if (&< n 1) (recur 1 next) ((value .unwrap) .to-string)))", "Fn (-> String)"],
          ];
          const firstMethodCalls = firstMethodDefs.slice(1).map(([name]) => ["assert=", "|7", [name]]);
          await runEditsTransactionAsync([
            ["edit", "add-ns", "calcit.assert-evidence"],
            ...firstMethodDefs.flatMap(([name, code, schema]) => [
              ["edit", "def", `calcit.assert-evidence/${name}`, "--input-format", "cirru", "--code", `quote $ ${code}`],
              ["edit", "schema", `calcit.assert-evidence/${name}`, "--input-format", "cirru", "--code", `quote $ ${schema}`],
            ]),
            ["edit", "def", "calcit.assert-evidence/run-tests", "--input-format", "json-ast", "--code",
              JSON.stringify(["defwasm-export", "run-tests", [], ...firstMethodCalls, "1"])],
            ["edit", "schema", "calcit.assert-evidence/run-tests", "--input-format", "cirru", "--code", "quote $ Fn (-> Number)"],
            ["config", "set", "init-fn", "calcit.assert-evidence/run-tests"],
            ["config", "set", "reload-fn", "calcit.assert-evidence/run-tests"],
          ], recStaticSnap);
          const recursiveOutput = join(project, "recursive-fields-js");
          await runAsyncOn(recStaticSnap, "--emit-path", recursiveOutput, "js");
          assert.equal((await import(pathToFileURL(join(recursiveOutput, "calcit.assert-evidence.mjs")).href)).run_tests(), 1);
        })(),

        // 2. `def-value-schema.cirru` closed JS runtime replays (diary, field-origin, optional-empty, nullable-binding)
        (async () => {
          const dvSrc = "tests/fixtures/def-value-schema.cirru";
          const diaryTests = defValueDefs.get("app.main/verify-login-decode").tests.filter(t => t.tags.includes("diary-boundary"));
          assert.equal(diaryTests.length, 6);
          const closedDiaryTests = diaryTests.filter(t => t.name !== "checked-login-projection" && t.name !== "checked-patch-projection");
          assert.equal(closedDiaryTests.length, 4);
          const fieldTests = ["verify-map", "verify-optional", "verify-generic", "verify-generic-origin", "verify-update"]
            .flatMap(name => defValueDefs.get(`app.field-consumer/${name}`).tests.map(t => t.code));
          assert.equal(fieldTests.length, 5);
          const optionalTests = ["verify-empty", "verify-nil"]
            .flatMap(name => defValueDefs.get(`app.empty-fields/${name}`).tests.map(t => t.code));
          assert.equal(optionalTests.length, 2);
          const bindingNames = ["if-value-first", "if-nil-first", "choose-option", "choose-nullable", "choose-nil", "decode-result"];
          const closedBindingTests = bindingNames.slice(0, 5).flatMap(name => defValueDefs.get(`app.binding-proof/${name}`).tests.map(t => t.code));

          await Promise.all([
            (async () => {
              const sClosed = join(project, "dv-diary-closed.cirru");
              await copyFile(dvSrc, sClosed);
              await runEditsTransactionAsync([
                ["edit", "def", "app.main/verify-diary-boundaries", "--input-format", "json-ast", "--code",
                  JSON.stringify(["defn", "verify-diary-boundaries", [], ["verify-login-decode"], ...closedDiaryTests.map(t => t.code), "&unit"])],
                ["edit", "schema", "app.main/verify-diary-boundaries", "--input-format", "cirru", "--code", "quote $ Fn (-> Unit)"],
                ["config", "set", "init-fn", "app.main/verify-diary-boundaries"],
              ], sClosed);
              const out = join(project, "def-value-js-out");
              await runAsyncOn(sClosed, "--emit-path", out, "js");
              const mod = await import(pathToFileURL(join(out, "app.main.mjs")).href);
              mod.verify_values();
              mod.verify_diary_boundaries();
            })(),
            ...[["dv-field.cirru", "app.field-consumer", fieldTests, "field-origin-js"],
              ["dv-optional.cirru", "app.empty-fields", optionalTests, "optional-empty-js"],
              ["dv-bind-closed.cirru", "app.binding-proof", closedBindingTests, "nullable-binding-js"]].map(async ([file, ns, body, outName]) => {
              const s = join(project, file);
              await copyFile(dvSrc, s);
              await runEditsTransactionAsync([
                ["edit", "def", `${ns}/replay!`, "--input-format", "json-ast", "--code", JSON.stringify(["defn", "replay!", [], ...body, "&unit"])],
                ["edit", "schema", `${ns}/replay!`, "--input-format", "cirru", "--code", "quote $ Fn (-> Unit)"],
                ["config", "set", "init-fn", `${ns}/replay!`],
                ["config", "set", "reload-fn", `${ns}/replay!`],
              ], s);
              const out = join(project, outName);
              await runAsyncOn(s, "--emit-path", out, "js");
              (await import(pathToFileURL(join(out, `${ns}.mjs`)).href)).replay_$x_();
            }),
          ]);
        })(),

        // 3. `trait-bound-return.cirru` replays + strict workflow + JS runtime replay
        (async () => {
          const traitBase = "tests/fixtures/trait-bound-return.cirru";
          const traitReplaySnap = join(project, "trait-return-replay.cirru");
          await copyFile(traitBase, traitReplaySnap);
          const traitTests = ["checked-count", "render-with-trait", "identity-with-trait", "typed-rest-forward"]
            .flatMap(name => traitDefs.get(`fix-command.main/${name}`).tests.map(t => t.code));
          assert.equal(traitTests.length, 4);
          await runEditsTransactionAsync([["edit", "def", "fix-command.main/main!", "--overwrite", "--input-format", "json-ast", "--code",
            JSON.stringify(["defn", "main!", [], ...traitTests, "&unit"])]], traitReplaySnap);
          const traitOutput = join(project, "trait-return-js");
          await Promise.all([
            runBatchedCoreTests(traitBase, traitDefs, "native,js", [
              { tag: "body-hint-contract" },
              { tag: "update-method-contract" },
            ]),
            runAsyncOn(traitBase, "fix", "--workflow", "strict", "--verify", "--format", "edn"),
            runAsyncOn(traitReplaySnap, "--emit-path", traitOutput, "js"),
          ]);
          (await import(pathToFileURL(join(traitOutput, "fix-command.main.mjs")).href)).main_$x_();
        })(),

        // 4. `count-contract`, `typed-rest-spread`, and `set!` JS runtime replays
        (async () => {
          const countSrc = "tests/fixtures/count-contract.cirru";
          const restSrc = "tests/fixtures/typed-rest-spread.cirru";
          const staticCountExprs = ["typed-rest-forward", "nominal-counts", "local-bound-counts", "typed-loop-count"]
            .flatMap(d => countDefs.get(`fix-command.main/${d}`).tests.map(t => t.code));
          const restExprs = restSpreadDefs.get("fix-command.main/typed-rest-forward").tests.map(t => t.code);
          assert.equal(staticCountExprs.length, 4);
          assert.equal(restExprs.length, 2);

          await Promise.all([
            (async () => {
              const sStatic = join(project, "count-static.cirru");
              await copyFile(countSrc, sStatic);
              await runEditsTransactionAsync([
                ["edit", "def", "fix-command.main/replay-count-tests", "--input-format", "json-ast", "--code", JSON.stringify(["defn", "replay-count-tests", [], ...staticCountExprs, "&unit"])],
                ["edit", "schema", "fix-command.main/replay-count-tests", "--input-format", "cirru", "--code", "quote $ Fn (-> Unit)"],
                ["config", "set", "init-fn", "fix-command.main/replay-count-tests"],
                ["config", "set", "reload-fn", "fix-command.main/replay-count-tests"],
              ], sStatic);
              const out = join(project, "count-contract-js");
              await runAsyncOn(sStatic, "--emit-path", out, "js");
              (await import(pathToFileURL(join(out, "fix-command.main.mjs")).href)).replay_count_tests();
            })(),
            (async () => {
              const s = join(project, "typed-rest-spread-replay.cirru");
              await copyFile(restSrc, s);
              await runEditsTransactionAsync([
                ["edit", "def", "fix-command.main/replay-count-tests", "--input-format", "json-ast", "--code", JSON.stringify(["defn", "replay-count-tests", [], ...restExprs, "&unit"])],
                ["edit", "schema", "fix-command.main/replay-count-tests", "--input-format", "cirru", "--code", "quote $ Fn (-> Unit)"],
                ["config", "set", "init-fn", "fix-command.main/replay-count-tests"],
                ["config", "set", "reload-fn", "fix-command.main/replay-count-tests"],
              ], s);
              const out = join(project, "typed-rest-spread-js");
              await runAsyncOn(s, "--emit-path", out, "js");
              (await import(pathToFileURL(join(out, "fix-command.main.mjs")).href)).replay_count_tests();
            })(),
            (async () => {
              const assignSnap = join(project, "reassign-same-generic.cirru");
              await copyFile(countSrc, assignSnap);
              const assignSrc = testJsDefs.get("test-js.main/reassign-same-generic");
              assert.equal(assignSrc.tests.length, 3);
              await runEditsTransactionAsync([
                ["edit", "def", "fix-command.main/reassign-same-generic", "--input-format", "json-ast", "--code", JSON.stringify(assignSrc.code)],
                ["edit", "schema", "fix-command.main/reassign-same-generic", "--input-format", "json-ast", "--code", JSON.stringify(assignSrc.schema)],
                ...assignSrc.tests.map(test => ["edit", "add-test", "fix-command.main/reassign-same-generic", test.name, "--input-format", "json-ast", "--code", JSON.stringify(test.code)]),
              ], assignSnap);
              await runCoreTestsAsync(["--snapshot", assignSnap, "--backend", "js", "--target", "fix-command.main/reassign-same-generic"]);
            })(),
          ]);
        })(),
      ]);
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
