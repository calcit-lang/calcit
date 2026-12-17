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
  // Independent groups of cross-backend replay & CLI/JS/WASM artifact smoke checks.
  // Pure preprocessor, proof-audit, WASM target/codegen, and source-core rejection matrices
  // run in-process in `tests/cli_types/known_assertion_rejections_cli.rs` and
  // `tests/cli_types/known_assertion_in_process_p6.rs`.
  const parts = [
    // Part 1: test-types-inference replays (#2351, #2341, #2310, #2121) + rigid-fold 4-backend smoke.
    async () => {
      const predicateResults = join(project, "predicate-evaluation.json");
      const inferenceSnap = "calcit/test-types-inference.cirru";
      const inferenceDefs = await loadSnapshotDefs(inferenceSnap);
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
        ]),
        // Representative 4-backend CLI/artifact smoke for rigid-fold (#2121/#1553).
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

    // Part 2 (collapsed former Parts 2 + 3): enum/inference/lexical-binder replays, CLI/JS/WASM smokes, and `query type-at`.
    async () => {
      const factoryNs = "test-types-inference.main";
      const factoryOptions = { ...options, env: { ...process.env, CALCIT_PROOF_AUDIT: "1" } };
      const traitSnapshot = "calcit/test-traits.cirru";
      const [traitSource, inferenceDefs] = await Promise.all([
        readFile(traitSnapshot),
        loadSnapshotDefs("calcit/test-types-inference.cirru"),
      ]);

      await Promise.all([
        // Batched core replays
        runCoreTestsAsync(["--snapshot", "calcit/test-types-inference.cirru", "--tag", "empty-field-struct", "--backend", "native,js,wasm"],
          { CALCIT_PROOF_AUDIT: "1" }),
        runCoreTestsAsync(["--snapshot", "calcit/test-enum.cirru", "--backend", "native,js,wasm", "--tag", "nominal-namespace"]),
        runCoreTestsAsync(["--snapshot", "calcit/test-enum.cirru", "--backend", "native,js", "--tag", "local-type-shadow"]),
        runCoreTestsAsync(["--snapshot", "calcit/test-types-inference.cirru",
          "--target", "test-types-inference.main/slice-with-contract",
          "--target", "test-types-inference.main/option-recur-sum",
          "--target", "test-types-inference.main/option-recursive-count",
          "--backend", "native,js,wasm"]),
        runBatchedCoreTests("calcit/test-types-inference.cirru", inferenceDefs, "native,js", [
          { target: "test-types-inference.main/test-fn-inference", tag: "callback-arity" },
          { tag: "lexical-binder" },
        ]),

        // Representative smokes + `query type-at` (all isolated and concurrent)
        (async () => {
          const factorySnapshot = join(project, "factory-existing-alias.cirru");
          await copyFile("calcit/test-types-inference.cirru", factorySnapshot);
          const probe = "return-only-existing-alias-probe!";
          await runEditsTransactionAsync([
            ["edit", "def", `${factoryNs}/${probe}`, "--input-format", "cirru", "--code",
              `quote $ defn ${probe} () (let ((box (empty-field-box |seed))) (assert-type box (test-types-inference.main/EmptyFieldBox Number String)) (assert-type box (test-types-inference.main/EmptyFieldBox String String))) &unit`],
            ["edit", "schema", `${factoryNs}/${probe}`, "--input-format", "cirru", "--code", "quote $ Fn (-> Unit)"],
            ["config", "set", "init-fn", `${factoryNs}/${probe}`],
            ["config", "set", "reload-fn", `${factoryNs}/${probe}`],
            ["config", "set", "mode", "js"],
          ], factorySnapshot);
          await assertModesRejected({
            snap: factorySnapshot, modes: [["--check-only"], ["js"]],
            emitPrefix: "factory-existing-alias", label: "factory existing-alias",
            diagnostic: /(?=[\s\S]*E_ASSERT_TYPE_MISMATCH)(?=[\s\S]*EmptyFieldBox<:string, :string>)/,
            requireJsArtifact: true, checkedOptions: factoryOptions,
            extraCheck: ({ result }) => assert.match(result.stdout + result.stderr, new RegExp(`${factoryNs}/${probe}`)),
          });
        })(),
        (async () => {
          const recursiveSnapshot = join(project, "recursive-nominal.cirru");
          await copyFile("calcit/add.cirru", recursiveSnapshot);
          await runEditsTransactionAsync([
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
            snap: recursiveSnapshot, modes: [["--check-only", "--all-defs"], [], ["js"]],
            emitPrefix: "recursive-nominal", label: "same-spelled enum payload type",
            diagnostic: /app\.declared\/Payload/, requireJsArtifact: true,
          });
        })(),
        (async () => {
          const sliceSnapshot = join(project, "sliceable-input.cirru");
          await copyFile("calcit/add.cirru", sliceSnapshot);
          await runEditsTransactionAsync([
            ["edit", "def", "app.main/main!", "--overwrite", "--input-format", "cirru", "--code",
              "quote $ defn main! ()\n  slice |abcd 0 (Option :some |bad)\n  , &unit"],
            ["edit", "schema", "app.main/main!", "--input-format", "cirru", "--code", "quote $ Fn (-> Unit)"],
            ["config", "set", "reload-fn", "app.main/main!"],
          ], sliceSnapshot);
          await assertModesRejected({
            snap: sliceSnapshot, modes: [["--check-only", "--all-defs"], [], ["js"]],
            emitPrefix: "sliceable-wrong-option", label: "sliceable wrong-option",
            diagnostic: /E_CALL_ARGUMENT_(?:MISMATCH|UNPROVEN)|E_(?:LOCAL_FN|FN|PROC|METHOD)_ARG_TYPE_MISMATCH/,
            requireJsArtifact: true,
            extraCheck: ({ result }) => assert.match(result.stdout + result.stderr, /app\.main\/main!/),
          });
        })(),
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
        (async () => {
          const binderSnapshot = join(project, "lexical-binder-macro.cirru");
          await copyFile("calcit/add.cirru", binderSnapshot);
          await runEditsTransactionAsync([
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
        (async () => {
          const boundedSnap = join(project, "bounded-captured-smoke.cirru");
          await copyFile("calcit/add.cirru", boundedSnap);
          await runEditsTransactionAsync([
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
        })(),
        (async () => {
          const descriptorSnapshot = join(project, "trait-descriptor-direct.cirru");
          await copyFile("calcit/add.cirru", descriptorSnapshot);
          await runEditsTransactionAsync([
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
        })(),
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
    },

    // Part 3 (former Part 4): #2077 named-entry replays, fs:path native test, guarded-match JS reject,
    // #2114 js-array-spread replay + type-at, #2053 logging native/JS host test, and #2054 open-ref smoke.
    async () => {
      const entrySnapshot = resolve("calcit/test-replay-entry.cirru");
      const originalEntryConfig = JSON.parse(await runAsyncOn(entrySnapshot, "query", "config", "--format", "json"));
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

        // #2048: real filesystem native test on calcit.core/fs:path
        runAsyncOn("crates/calcit-core/cirru/calcit-core.cirru", "test", "calcit.core/fs:path", "--tag", "native", "--tag", "file", "--require-match"),

        // #2148: Typed Core IR JS rejects untyped Dynamic parameters on read-guarded
        (async () => {
          const guardedMatch = join(project, "guarded-struct-match.cirru");
          await copyFile("calcit/add.cirru", guardedMatch);
          await runEditsTransactionAsync([
            ["config", "set", "reload-fn", "app.main/main!"],
            ["edit", "def", "app.main/GuardedRecord", "--input-format", "cirru", "--code",
              "quote $ defstruct GuardedRecord (:value Number)"],
            ["edit", "schema", "app.main/GuardedRecord", "--input-format", "cirru", "--code", "quote 'StructDef"],
            ["edit", "def", "app.main/read-guarded", "--input-format", "cirru", "--code",
              "quote $ defn read-guarded (value) (struct-match value (GuardedRecord current current) (_ other (raise |Wrong-struct)))"],
            ["edit", "schema", "app.main/read-guarded", "--input-format", "cirru", "--code",
              "quote $ Fn Dynamic (-> app.main/GuardedRecord) (:open :reflect)"],
            ["edit", "def", "app.main/main!", "--overwrite", "--input-format", "cirru", "--code",
              "quote $ defn main! () (let ((original (GuardedRecord :value 7))) (assert= 7 (:value (read-guarded original))))"],
            ["edit", "schema", "app.main/main!", "--input-format", "cirru", "--code", "quote $ Fn (-> Unit)"],
          ], guardedMatch);
          const guardedJsRejected = await spawnAsync(binary, [guardedMatch, "--emit-path", join(project, "guarded-match-js"), "js"]);
          assert.equal(guardedJsRejected.status, 1, "Typed Core IR JS rejects untyped Dynamic parameters on read-guarded");
          assert.match(guardedJsRejected.stdout + guardedJsRejected.stderr, /app\.main\/read-guarded.*Dynamic/);
        })(),

        // #2114: js-array-spread JS replay + CLI `query type-at` check
        runCoreTestsAsync(["--snapshot", "tests/fixtures/def-value-schema.cirru", "--tag", "js-array-spread", "--backend", "js"]),
        (async () => {
          const arrayType = JSON.parse(await runAsyncOn("tests/fixtures/def-value-schema.cirru",
            "query", "type-at", "app.js-spread/make-arrays", "--path", "code@3", "--format", "json"));
          assert.equal(arrayType.data.inferred_type, "JsObject");
        })(),

        // #2053: actual Unit returns, proof, silent output, stdout/stderr, and JS host failures
        (async () => {
          const loggingSnap = join(project, "logging-unit.cirru");
          await copyFile("calcit/add.cirru", loggingSnap);
          const loggingOps = [
            ["edit", "def", "app.main/log-unit", "--input-format", "cirru", "--code", "quote $ defn log-unit (value) (println value)"],
            ["edit", "schema", "app.main/log-unit", "--input-format", "cirru", "--code", "quote $ Fn String (-> Unit) (:features :io)"],
            ["edit", "def", "app.main/failing-log", "--input-format", "cirru", "--code",
              "quote $ defn failing-log () (println |must-not-print $ raise |log-argument-failed)"],
            ["edit", "schema", "app.main/failing-log", "--input-format", "cirru", "--code", "quote $ Fn (-> Unit) (:features :io)"],
            ["edit", "def", "app.main/main!", "--overwrite", "--input-format", "cirru", "--code",
              "quote $ defn main! () (assert= &unit $ log-unit |unit-stdout-probe) (assert= &unit $ eprintln |unit-stderr-probe) (assert= &unit $ echo |unit-echo-probe) &unit"],
            ["edit", "schema", "app.main/main!", "--input-format", "cirru", "--code", "quote $ Fn (-> Unit) (:features :io)"],
            ["config", "set", "reload-fn", "app.main/main!"],
          ];
          await runEditsTransactionAsync(loggingOps, loggingSnap);
          const loggingBefore = await readFile(loggingSnap);
          const logJsOutput = join(project, "logging-js");
          const [loggingProofRaw, , nativeLog, silent, nativeFailure] = await Promise.all([
            runAsyncOn(loggingSnap, "fix", "--rule", "concrete-return-proof-v1", "--ns", "app.main", "--def", "log-unit", "--format", "json"),
            runAsyncOn(loggingSnap, "fix", "--workflow", "strict", "--verify", "--format", "json"),
            spawnAsync(binary, [loggingSnap]),
            spawnAsync(binary, ["crates/calcit-core/cirru/calcit-core.cirru", "test", "calcit.core/dbg",
              "--tag", "log", "--summary-only", "--require-match", "--format", "json"]),
            spawnAsync(binary, [loggingSnap, "--init-fn", "app.main/failing-log", "--reload-fn", "app.main/failing-log"]),
            runAsyncOn(loggingSnap, "--emit-path", logJsOutput, "js"),
          ]);
          assert.deepEqual(JSON.parse(loggingProofRaw).diagnostics, []);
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

        // #2054: representative CLI smoke for open-ref-proof
        (async () => {
          const openRefSnap = join(project, "open-ref-proof.cirru");
          await copyFile("tests/fixtures/def-value-schema.cirru", openRefSnap);
          await runEditsTransactionAsync([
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
          ], openRefSnap);
          const openRefDiag = /E_CALL_ARGUMENT_(?:UNPROVEN|MISMATCH)|E_FN_ARG_TYPE_MISMATCH|E_ERASED_GENERIC_RELATION/;
          await Promise.all([
            assertFixRejected({ snap: openRefSnap, ns: "app.open-ref-proof", def: "consume", rule: "callable-contract-proof-v1", diagnostic: openRefDiag, label: "open-ref-narrow-input" }),
            assertModesRejected({
              snap: openRefSnap, modes: [["--check-only"]],
              baseArgs: ["--init-fn", "app.open-ref-proof/consume", "--reload-fn", "app.open-ref-proof/consume"],
              emitPrefix: "open-ref-narrow-input", label: "open-ref-narrow-input",
              diagnostic: openRefDiag, checkArtifacts: false,
            }),
          ]);
        })(),
      ]);

      const afterEntryConfig = JSON.parse(await runAsyncOn(entrySnapshot, "query", "config", "--format", "json"));
      assert.deepEqual(afterEntryConfig, originalEntryConfig, "replay must not mutate the source entry configuration");
    },

    // Part 4 (collapsed former Parts 5 + 7): batched def-value-schema replays, CLI fix/5-mode smokes,
    // and WASM scalar truthiness exports + 2 representative WASM/WASI artifact smokes.
    async () => {
      const dvSnap = "tests/fixtures/def-value-schema.cirru";
      const dvDefs = await loadSnapshotDefs(dvSnap);

      await Promise.all([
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

        // Representative CLI `fix` and 5-mode backend smokes (all 92 positive proofs + 69 rejection cases run in-process).
        (async () => {
          const roSnap = join(project, "def-value-ro.cirru");
          await copyFile("tests/fixtures/def-value-schema.cirru", roSnap);
          const original = await readFile(roSnap);
          await Promise.all([
            assertFixRejected({ snap: roSnap, ns: "app.empty-evidence", def: "wrong-grown-map", rule: "assert-type-proof-v1", format: "edn", diagnostic: /E_ASSERT_TYPE_UNPROVEN|E_ASSERT_TYPE_MISMATCH/ }),
            assertFixRejected({ snap: roSnap, ns: "app.callback-origin", def: "enum-claim-open", rule: "assert-type-proof-v1", format: "json", diagnostic: /E_ASSERT_TYPE_UNPROVEN|E_ASSERT_TYPE_MISMATCH|E_CALL_ARGUMENT_UNPROVEN|E_FN_ARG_TYPE_MISMATCH/ }),
          ]);
          assert.deepEqual(await readFile(roSnap), original);
        })(),
        (async () => {
          const caseSnap = join(project, "sort-selector-open-scalar-direct.cirru");
          await copyFile("tests/fixtures/def-value-schema.cirru", caseSnap);
          await runEditsTransactionAsync([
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
              snap: caseSnap, modes: [["--check-only"], [], ["js"], ["wasm"], ["wasi"]],
              baseArgs: ["--init-fn", "app.sort-selector/rejected-entry!", "--reload-fn", "app.sort-selector/rejected-entry!"],
              emitPrefix: "open-scalar-direct", label: "open-scalar direct",
              diagnostic: /E_CALL_ARGUMENT_UNPROVEN|E_ERASED_GENERIC_RELATION/,
            }),
          ]);
        })(),
        (async () => {
          const caseSnap = join(project, "callback-shape-smoke.cirru");
          await copyFile("tests/fixtures/def-value-schema.cirru", caseSnap);
          await runEditsTransactionAsync([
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
        })(),

        // Former Part 7: WASM scalar truthiness exports + 2 representative CLI wasm/wasi artifact smokes
        // (full 14-case wasm/wasi rejection matrix runs in-process in `p6_part7_wasm_and_wasi_scalar_truthiness_rejections`).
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
            // 2 representative CLI artifact-isolation smokes: preprocessor E_NON_BOOL_CONDITION + E_WASM_TARGET.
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
    },

    // Part 5 (former Part 6): batched def-value-schema replays, representative smokes, and truthiness native/JS/WASM replays.
    async () => {
      const dvSnap = "tests/fixtures/def-value-schema.cirru";
      const truthinessCore = "crates/calcit-core/cirru/calcit-core.cirru";
      const [dvDefs, truthinessOriginal] = await Promise.all([
        loadSnapshotDefs(dvSnap),
        readFile(truthinessCore),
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

        // Representative CLI/JS/artifact smokes for branch-call, short-circuit, and non-tail-recur
        (async () => {
          const branchSnap = join(project, "branch-call-smoke.cirru");
          await copyFile("tests/fixtures/def-value-schema.cirru", branchSnap);
          const before = await readFile(branchSnap);
          await Promise.all([
            assertModesRejected({
              snap: branchSnap, modes: [["--check-only"], ["js"]],
              baseArgs: ["--init-fn", "app.branch-call/open-style", "--reload-fn", "app.branch-call/open-style"],
              emitPrefix: "branch-call-open-style", label: "open-style",
              diagnostic: /E_CALL_ARGUMENT_(UNPROVEN|MISMATCH)|E_FN_ARG_TYPE_MISMATCH/, requireJsArtifact: true,
            }),
            assertFixRejected({
              snap: branchSnap, ns: "app.branch-call", def: "open-style", rule: "callable-contract-proof-v1",
              diagnostic: /E_CALL_ARGUMENT_(UNPROVEN|MISMATCH)|E_FN_ARG_TYPE_MISMATCH/, label: "open-style",
            }),
          ]);
          assert.deepEqual(await readFile(branchSnap), before);
          await runEditsTransactionAsync([
            ["edit", "def", "app.short-circuit/rejected", "--overwrite", "--input-format", "json-ast", "--code",
              JSON.stringify(["defn", "rejected", ["k", "effect"], ["if", ["or", ["number?", "k"], "true"], ["&+", "k", "1"], "0"]])],
            ["edit", "schema", "app.short-circuit/rejected", "--input-format", "cirru", "--code",
              "quote $ Fn Dynamic (Fn Dynamic (-> Bool)) (-> Number) (:open :reflect)"],
          ], branchSnap);
          const scBefore = await readFile(branchSnap);
          const scRejected = await assertFixRejected({
            snap: branchSnap, ns: "app.short-circuit", def: "rejected", rule: "callable-contract-proof-v1",
            diagnostic: /E_CALL_ARGUMENT_UNPROVEN/, label: "one-or-arm",
          });
          assert.ok(JSON.parse(scRejected.stdout).diagnostics.some(d => d.code === "E_CALL_ARGUMENT_UNPROVEN"));
          assert.deepEqual(await readFile(branchSnap), scBefore);
        })(),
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

        // Truthiness shared surface contract replay + JS strict Bool guard
        (async () => {
          const [reportRaw, coreDefs] = await Promise.all([
            runAsyncOn(truthinessCore, "test", "--tag", "truthiness", "--summary-only", "--require-match", "--format", "json"),
            loadSnapshotDefs(truthinessCore),
          ]);
          const truthinessReport = JSON.parse(reportRaw);
          assert.equal(truthinessReport.selected, 15);
          assert.equal(truthinessReport.passed, 15);
          const truthinessTests = ["if", "or", "and"].flatMap(name =>
            coreDefs.get(`calcit.core/${name}`).tests.filter(test => test.tags.includes("truthiness")));
          assert.equal(truthinessTests.length, 15);
          const truthinessTrapTests = new Set([
            "condition-and-selected-branch-errors-propagate",
            "then-branch-error-propagates",
            "else-branch-error-propagates",
            "rejects-non-bool-conditions-at-runtime",
            "rejects-non-bool-operands-at-runtime",
          ]);
          const replayableTruthinessTests = truthinessTests.filter(test => !truthinessTrapTests.has(test.name));
          const truthinessSnapshot = join(project, "truthiness.cirru");
          await writeCalcitPackageBase(truthinessSnapshot);
          await runEditsTransactionAsync([
            ["edit", "add-ns", "calcit.core-truthiness"],
            ["edit", "def", "calcit.core-truthiness/choose-bool", "--input-format", "json-ast", "--code",
              JSON.stringify(["defn", "choose-bool", ["condition"], ["if", "condition", "|yes", "|no"]])],
            ["edit", "schema", "calcit.core-truthiness/choose-bool", "--input-format", "cirru", "--code",
              "quote $ Fn Bool (-> String)"],
            ["edit", "def", "calcit.core-truthiness/run-tests", "--input-format", "json-ast", "--code",
              JSON.stringify(["defn", "run-tests", [], ...replayableTruthinessTests.map(test => test.code),
                ["assert=", "|yes", ["choose-bool", "true"]], ["assert=", "|no", ["choose-bool", "false"]], "&unit"])],
            ["edit", "schema", "calcit.core-truthiness/run-tests", "--input-format", "cirru", "--code",
              "quote $ Fn (-> Unit) (:open :reflect)"],
          ], truthinessSnapshot);
          const truthinessEntry = ["--init-fn", "calcit.core-truthiness/run-tests", "--reload-fn", "calcit.core-truthiness/run-tests"];
          const truthinessOutput = join(project, "truthiness-js");
          const [, openTruthinessJs] = await Promise.all([
            runAsyncOn(truthinessSnapshot, ...truthinessEntry),
            spawnAsync(binary, [truthinessSnapshot, ...truthinessEntry, "--emit-path", truthinessOutput, "js"]),
          ]);
          assert.equal(openTruthinessJs.status, 1, "Typed Core IR JS rejects open Fn Dynamic truthiness helpers");
          assert.match(openTruthinessJs.stdout + openTruthinessJs.stderr, /Dynamic/);
          const staticTruthinessTests = replayableTruthinessTests.filter(test => test.name !== "narrows-non-nil-and-bool-predicates");
          await runEditsTransactionAsync([
            ["edit", "def", "calcit.core-truthiness/run-tests", "--overwrite", "--input-format", "json-ast", "--code",
              JSON.stringify(["defn", "run-tests", [], ...staticTruthinessTests.map(test => test.code),
                ["assert=", "|yes", ["choose-bool", "true"]], ["assert=", "|no", ["choose-bool", "false"]], "&unit"])],
          ], truthinessSnapshot);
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
          assert.deepEqual(await readFile(truthinessCore), truthinessOriginal);
        })(),

        // Single-evaluation condition semantics across native, JS, and WASM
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
            runAsyncOn(effectsSnapshot, ...effectsEntry),
            runAsyncOn(effectsSnapshot, ...effectsEntry, "--emit-path", effectsJs, "js"),
            runAsyncOn(effectsSnapshot, ...effectsEntry, "--emit-path", effectsWasm, "wasm"),
          ]);
          (await import(pathToFileURL(join(effectsJs, "calcit.core-truthiness-effects.mjs")).href)).run_tests();
          (await loadWasmNoHost(join(effectsWasm, "program.wasm"), "conditional effect host")).instance.exports["run-tests"]();
        })(),
      ]);
    },

    // Part 6 (former Part 8): env-workflow, reset-result, reset-global-wasm, and consolidated test-struct replays (all concurrent!).
    async () => {
      const [structDefs, coreDefs] = await Promise.all([
        loadSnapshotDefs("calcit/test-struct.cirru"),
        loadSnapshotDefs("crates/calcit-core/cirru/calcit-core.cirru"),
        copyFile("calcit/util.cirru", join(project, "util.cirru")),
      ]);

      await Promise.all([
        // 1. Environment proof workflow (native + JS with controlled host env values)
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

        // 2. Reset result workflow (native + JS + WASM global ref + 1 CLI fix smoke)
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
            runAsyncOn(resetSnapshot),
            runAsyncOn(resetSnapshot, "--emit-path", resetOutput, "js"),
            runAsyncOn(resetWasm, "--init-fn", "app.main/run-tests", "--reload-fn", "app.main/run-tests", "--emit-path", resetWasmOutput, "wasm"),
          ]);
          (await import(pathToFileURL(join(resetOutput, "app.main.mjs")).href)).main_$x_();
          (await loadWasmNoHost(join(resetWasmOutput, "program.wasm"), "reset host")).instance.exports["run-tests"]();

          // Representative CLI `fix --rule` smoke for `reset!`
          const target = "app.main/reset-open-return";
          await runEditsTransactionAsync([
            ["edit", "def", target, "--input-format", "cirru", "--code", "quote $ defn reset-open-return (source value) (reset! source value)"],
            ["edit", "schema", target, "--input-format", "cirru", "--code", "quote $ Fn (Ref Dynamic) Dynamic (-> String) (:features :state) (:open :reflect)"],
          ], resetSnapshot);
          const rejected = await assertFixRejected({
            snap: resetSnapshot, ns: "app.main", def: "reset-open-return",
            rule: "concrete-return-proof-v1", diagnostic: /E_FN_RETURN_UNPROVEN/, label: target,
          });
          assert.ok(JSON.parse(rejected.stdout).diagnostics.some(d => d.code === "E_FN_RETURN_UNPROVEN" && d.definition === target), target);
        })(),

        // 3. Consolidated `test-struct.cirru` positive replay (5 tags + 25 attached tests in ONE native + JS compile)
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
          await Promise.all([
            mapLimit(["nominal-contextual", "collection-proof", "empty-container-proof", "contextual-proof", "js-nullish-container"], 4,
              tag => runAsyncOn(structSnap, "test", "--tag", tag, "--require-match")),
          ]);
          await runEditsTransactionAsync([
            ["edit", "def", "test-struct.main/all-proof-replays", "--input-format", "json-ast", "--code",
              JSON.stringify(["defn", "all-proof-replays", [], ...allStructTests.map(t => t.code), "&unit"])],
            ["edit", "schema", "test-struct.main/all-proof-replays", "--input-format", "cirru", "--code", "quote $ Fn (-> Unit)"],
          ], structSnap);
          const entry = ["--init-fn", "test-struct.main/all-proof-replays", "--reload-fn", "test-struct.main/all-proof-replays"];
          const structJsOut = join(project, "test-struct-all-js");
          await Promise.all([
            runAsyncOn(structSnap, ...entry),
            runAsyncOn(structSnap, ...entry, "--emit-path", structJsOut, "js"),
          ]);
          (await import(pathToFileURL(join(structJsOut, "test-struct.main.mjs")).href)).all_proof_replays();
        })(),

        // 4. Representative CLI/JS artifact smokes for `test-struct.cirru` (try removal + nominal/collection/contextual/nullish)
        Promise.all([
          ["try-removed", "quote $ defn rejected () $ try 7 $ fn (message) 0", "quote $ Fn (-> Number)", /E_REMOVED_SYNTAX/, [["--check-only"], ["js"]]],
          ["nominal-generic-wrong-field", "quote $ defn rejected () $ read-context-box $ {} (:value 1) (:count |wrong)", "quote $ Fn (-> Number)",
            /E_FN_ARG_TYPE_MISMATCH|E_CALL_ARGUMENT_UNPROVEN|E_LEGACY_SYNTAX|map-to-struct rewrite skipped/, [["--check-only"], [], ["js"]]],
          ["collection-mixed-wrong-payload", "quote $ defn rejected () (NullableNumberStore :values ({} (:live |wrong) (:absent nil)) :nested ([]))",
            "quote $ Fn (-> Dynamic) (:open :host)", /E_FN_ARG_TYPE_MISMATCH/, [["--check-only"], ["js"]]],
        ].map(async ([label, code, schema, diagnostic, modes]) => {
          const caseSnap = join(project, `struct-smoke-${label}.cirru`);
          await copyFile("calcit/test-struct.cirru", caseSnap);
          const target = "test-struct.main/rejected";
          await runEditsTransactionAsync([
            ["edit", "def", target, "--overwrite", "--input-format", "cirru", "--code", code],
            ["edit", "schema", target, "--input-format", "cirru", "--code", schema],
          ], caseSnap);
          await assertModesRejected({
            snap: caseSnap, modes,
            baseArgs: ["--init-fn", target, "--reload-fn", target],
            emitPrefix: label, label, diagnostic, requireJsArtifact: true,
          });
        })),
      ]);
    },

    // Part 7 (collapsed former Parts 9 + 10): calcit-core native tests & cross-backend replays (tail/shortcut/boundary/async/enum-key)
    // + WASM positive exports, nominal-write, and 2 WASM + 1 7-mode artifact smokes.
    async () => {
      const coreFile = "crates/calcit-core/cirru/calcit-core.cirru";
      const coreOriginal = await readFile(coreFile);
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
        ["test", "calcit.core/&list:foldl-shortcut", "--tag", "shortcut-fold-proof", "--require-match"],
        ["test", "calcit.core/&list:foldl-shortcut", "--tag", "open-fold-proof", "--require-match"],
      ];

      // Parse calcit-core.cirru ONCE while running its 20 native test filters concurrently.
      const coreDefs = await loadSnapshotDefs(coreFile);
      const coreTestsDone = mapLimit(coreTestRuns, 6, args => runAsyncOn(coreFile, ...args));

      const tagged = (target, tag, expectedLen) => {
        const matched = coreDefs.get(target).tests.filter(test => test.tags.includes(tag));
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
      const recurTests = coreDefs.get("calcit.core/recur").tests;
      assert.deepEqual(recurTests.map(t => t.name), ["recurs-from-try-and-match-tail-positions", "recurs-from-match-tail-position"]);
      assert.deepEqual(recurTests[1].code, recurTests[0].code[2]);
      const restTests = tagged("calcit.core/&str-spaced", "tail-return-proof", 1);
      const formattingTests = tagged("calcit.core/str-spaced", "tail-return-proof", 1);
      const mappingTests = tagged("calcit.core/&list:map", "generic-fold-proof", 1);
      const definitionTests = tagged("calcit.core/&enum:definition", "nominal-definition-proof", 1);
      const assertionTests = tagged("calcit.core/assert=", "tail-return-proof", 1);
      const resultTests = tagged("calcit.core/Result", "nominal-branch-proof", 1);
      tagged("calcit.core/hint-fn", "checked-exit-proof", 1);
      const applyTests = coreDefs.get("calcit.core/&list:apply").tests.filter(t => t.name === "preserves-homogeneous-function-result-types");
      assert.equal(applyTests.length, 1);
      const shortcutTests = tagged("calcit.core/&list:foldl-shortcut", "shortcut-fold-proof", 5);
      const openFoldTests = tagged("calcit.core/&list:foldl-shortcut", "open-fold-proof", 3);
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
        coreTestsDone,

        // Block A: tail exits (native/JS/WASM closure + named) + str-spaced zero-arg 5-mode rejection
        (async () => {
          const tailSnap = await makeEvidenceSnap("ev-tail.cirru",
            [...tailTests, ...restTests, ...genericTests, ...formattingTests, ...mappingTests, ...assertionTests, ...resultTests, ...applyTests].map(t => t.code));
          const tailJsOut = join(project, "tail-exits-js");
          await Promise.all([runAsyncOn(tailSnap), runAsyncOn(tailSnap, "--emit-path", tailJsOut, "js")]);
          assert.equal((await import(pathToFileURL(join(tailJsOut, "calcit.assert-evidence.mjs")).href)).run_tests(), 1);

          const scalarTailTests = tailTests.filter(t => t.name === "typed-number-exits");
          assert.equal(scalarTailTests.length, 1);
          const stepCode = scalarTailTests[0].code[1][0][1];
          assert.equal(stepCode[0], "fn");
          assert.equal(stepCode[2][0], "hint-fn");
          const [closureSnap, namedSnap, emptyFmtSnap] = await Promise.all([
            makeEvidenceSnap("ev-tail-closure.cirru", scalarTailTests.map(t => t.code)),
            makeEvidenceSnap("ev-tail-named.cirru", [["assert=", "0", ["tail-step", "4"]]], [
              ["edit", "def", "calcit.assert-evidence/tail-step", "--input-format", "json-ast", "--code",
                JSON.stringify(["defn", "tail-step", ...stepCode.slice(1)])],
              ["edit", "schema", "calcit.assert-evidence/tail-step", "--input-format", "json-ast", "--code",
                JSON.stringify(stepCode[2][1][0] === "quote" ? stepCode[2][1][1] : stepCode[2][1])],
            ]),
            makeEvidenceSnap("ev-empty-fmt.cirru", [["str-spaced"]]),
          ]);
          await Promise.all([
            runWasmExport(closureSnap, join(project, "closure-tail-wasm"), "tail closure"),
            runWasmExport(namedSnap, join(project, "tail-exits-wasm"), "tail named"),
            assertModesRejected({
              snap: emptyFmtSnap, modes: [[], ["--check-only"], ["js"], ["wasm"], ["wasi"]],
              emitPrefix: "empty-format", label: "str-spaced zero args",
              diagnostic: /lack of args in str-spaced/, checkArtifacts: false,
              extraCheck: async ({ output }) => assert.rejects(readFile(join(output, "program.wasm")), { code: "ENOENT" }),
            }),
          ]);
        })(),

        // Block B: shortcut fold (fix/native/JS/WASM) + open-result fix smoke + ref alias + open-fold
        (async () => {
          const directShortcutTests = shortcutTests.filter(t => t.name === "shortcut-right-order");
          assert.equal(directShortcutTests.length, 1);
          const userOpenFoldTests = openFoldTests.filter(t => t.name === "open-receiver-ordinary-fold");
          assert.equal(userOpenFoldTests.length, 1);
          const [shortcutFixSnap, shortcutRunSnap, refSnap, refPerceusSnap, openFoldFixSnap, openFoldSnap] = await Promise.all([
            makeEvidenceSnap("ev-shortcut-fix.cirru", directShortcutTests.map(t => t.code.slice(0, -1)), [
              ["edit", "def", "calcit.assert-evidence/open-result", "--input-format", "cirru", "--code",
                "quote $ defn open-result (raw flag) (if flag (Result :ok raw) (Result :err |failed))"],
              ["edit", "schema", "calcit.assert-evidence/open-result", "--input-format", "cirru", "--code",
                "quote $ Fn Dynamic Bool (-> (Result Number String))"],
            ]),
            makeEvidenceSnap("ev-shortcut-run.cirru", directShortcutTests.map(t => t.code)),
            makeEvidenceSnap("ev-ref.cirru", refTests.map(t => t.code)),
            makeEvidenceSnap("ev-ref-perceus.cirru", [["try-decode-map-as", "&unit", ["::", "'Ref", "'Number"]]]),
            makeEvidenceSnap("ev-open-fold-fix.cirru", userOpenFoldTests.map(t => t.code.slice(0, -1))),
            makeEvidenceSnap("ev-open-fold.cirru", userOpenFoldTests.map(t => t.code)),
          ]);
          const shortcutWasmOut = join(project, "shortcut-wasm");
          const shortcutJsOut = join(project, "shortcut-js-out");
          const [, , , , openRefJs, , openFoldJs] = await Promise.all([
            runAsyncOn(shortcutFixSnap, "fix", "--rule", "concrete-return-proof-v1", "--ns", "calcit.assert-evidence", "--def", "run-tests", "--format", "edn"),
            assertFixRejected({
              snap: shortcutFixSnap, ns: "calcit.assert-evidence", def: "open-result", rule: "concrete-return-proof-v1",
              diagnostic: /E_FN_RETURN_UNPROVEN/, format: "edn", label: "used-open-payload",
            }),
            runWasmExport(shortcutRunSnap, shortcutWasmOut, "shortcut"),
            runAsyncOn(shortcutRunSnap),
            spawnAsync(binary, [refSnap, "--emit-path", join(project, "ref-alias-js"), "js"]),
            runAsyncOn(refSnap),
            spawnAsync(binary, [openFoldSnap, "--emit-path", join(project, "open-fold-js"), "js"]),
            runAsyncOn(shortcutRunSnap, "--emit-path", shortcutJsOut, "js"),
            runAsyncOn(refPerceusSnap, "wasm", "--emit-path", join(project, "ref-decode-perceus-wasm")),
            runAsyncOn(openFoldFixSnap, "fix", "--rule", "concrete-return-proof-v1", "--ns", "calcit.assert-evidence", "--def", "run-tests", "--format", "edn"),
            runAsyncOn(openFoldSnap),
          ]);
          assert.equal((await import(pathToFileURL(join(shortcutJsOut, "calcit.assert-evidence.mjs")).href)).run_tests(), 1);
          assert.equal(openRefJs.status, 1, "Typed Core IR JS rejects open Ref Dynamic alias test");
          assert.match(openRefJs.stdout + openRefJs.stderr, /Dynamic/);
          assert.equal(openFoldJs.status, 1, "Typed Core IR JS rejects open Dynamic fold helpers");
          assert.match(openFoldJs.stdout + openFoldJs.stderr, /Dynamic/);
        })(),

        // Block C: boundary/call/hint/async/quote replays + JS async Promise adoption + scalar WASM + enum-key host boundary
        (async () => {
          const coreOnlyVariadic = new Set([
            "literal-spread-into-rest-local", "plain-call-into-rest-local",
            "iife-with-rest-param", "iife-rest-param-recur", "rest-callee-in-hof",
          ]);
          const userCallTests = callTests.filter(t => !coreOnlyVariadic.has(t.name));
          const concreteCalls = callTests.filter(t => t.tags.includes("concrete-call-proof"));
          const callableTests = callTests.filter(t => ["fixed-callback-call-contract", "typed-callable-to-open-storage"].includes(t.name));
          assert.equal(concreteCalls.length, 4);
          assert.equal(callableTests.length, 2);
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
            ["edit", "schema", "calcit.assert-evidence/enum-key", "--input-format", "json-ast", "--code",
              JSON.stringify(["::", "'Fn", ["{}", [":generics", ["[]", "'T", "'K"]],
                [":where", ["{}", ["'T", ["[]", "'Contains"]]]], [":args", ["[]", "'T", "'K"]], [":return", "'Bool"]]])],
            ...enumKeyCases.flatMap(([name, key]) => [
              ["edit", "def", `calcit.assert-evidence/enum-key-${name}`, "--input-format", "json-ast", "--code",
                JSON.stringify(["defwasm-export", `enum-key-${name}`, [], ["enum-key", ["Option", ":some", "1"], key]])],
              ["edit", "schema", `calcit.assert-evidence/enum-key-${name}`, "--input-format", "cirru", "--code", "quote $ Fn (-> Bool)"],
            ]),
          ];

          const [concreteSnap, callableSnap, openBoundSnap, staticBoundSnap, enumKeySnap] = await Promise.all([
            makeEvidenceSnap("ev-concrete.cirru", concreteCalls.map(t => t.code)),
            makeEvidenceSnap("ev-callable.cirru", callableTests.map(t => t.code)),
            makeEvidenceSnap("ev-open-bound.cirru", [...tests, ...returnTests, ...userCallTests, ...hintTests, ...asyncTests, ...quoteTests].map(t => t.code)),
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
          const [, , , openBoundJs] = await Promise.all([
            runAsyncOn(concreteSnap, "fix", "--rule", "concrete-return-proof-v1", "--ns", "calcit.assert-evidence", "--def", "run-tests", "--format", "edn"),
            runAsyncOn(callableSnap, "fix", "--rule", "callable-contract-proof-v1", "--ns", "calcit.assert-evidence", "--def", "run-tests", "--format", "edn"),
            runAsyncOn(openBoundSnap),
            spawnAsync(binary, [openBoundSnap, "--emit-path", join(project, "open-bound-js"), "js"]),
            runAsyncOn(staticBoundSnap, "--emit-path", staticOut, "js"),
            runAsyncOn(enumKeySnap, "--emit-path", enumJsOut, "js"),
            runAsyncOn(enumKeySnap, "wasm", "--emit-path", enumWasmOut),
          ]);
          assert.equal(openBoundJs.status, 1, "Typed Core IR JS rejects open Dynamic and runtime quote tests");
          assert.match(openBoundJs.stdout + openBoundJs.stderr, /Dynamic|Opaque/);
          const staticMod = await import(pathToFileURL(join(staticOut, "calcit.assert-evidence.mjs")).href);
          assert.equal(staticMod.run_tests(), 1);
          const pending = staticMod.make_async_tail()(3);
          assert.ok(pending instanceof Promise, "async forwarding must return a Promise");
          assert.equal(await pending, 3);

          const enumJs = await import(pathToFileURL(join(enumJsOut, "calcit.assert-evidence.mjs")).href);
          const { instance: enumWasm } = await loadWasmNoHost(join(enumWasmOut, "program.wasm"), "enum-key");
          assert.equal(enumWasm.exports["run-tests"](), 1);
          await mapLimit(enumKeyCases, 4, async ([name, , valid]) => {
            const target = `calcit.assert-evidence/enum-key-${name}`;
            const native = await spawnAsync(binary, [enumKeySnap, "--init-fn", target, "--reload-fn", target]);
            assert.equal(native.error, undefined);
            assert.equal(native.status, valid ? 0 : 1, `${target}: ${native.stdout}\n${native.stderr}`);
            if (valid) {
              assert.equal(enumJs[`enum_key_${name.replaceAll("-", "_")}`](), true, target);
              assert.equal(enumWasm.exports[`enum-key-${name}`](), 1, target);
            } else {
              assert.match(native.stderr, /Enum \.contains\? expected a Number index/);
              assert.throws(() => enumJs[`enum_key_${name}`](), Error, target);
              assert.throws(() => enumWasm.exports[`enum-key-${name}`](), WebAssembly.RuntimeError, target);
            }
          });
        })(),

        // Block D (former Part 10): WASM positives (uncalled helper, named do, runtime parameter, unit, nominal-write)
        // + 2 representative CLI WASM artifact smokes + 1 7-mode shared-preprocessor smoke.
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
          const [uncalledSnap, namedDoSnap, paramSnap, unitSnap, nominalSnap, quoteSmokeSnap, helperSmokeSnap, sevenModeSnap] = await Promise.all([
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
            makeEvidenceSnap("p10-quote-smoke.cirru", [["quote", ["+", "1", "2"]]]),
            makeEvidenceSnap("p10-helper-smoke.cirru", [["helper/format-value"]], helperEdits),
            makeEvidenceSnap("p10-7mode-smoke.cirru", [["assert-type", "|hello", "'Number"]]),
          ]);
          const paramOut = join(project, "p10-param-wasm");
          const unitOut = join(project, "p10-unit-wasm");
          const nominalJsOut = join(project, "p10-nominal-js");
          const nominalWasmOut = join(project, "p10-nominal-wasm");
          const quoteOut = join(project, "p10-quote-out");
          const helperOut = join(project, "p10-helper-out");

          const [, , , , , , , , quoteRej, helperRej] = await Promise.all([
            runWasmExport(uncalledSnap, join(project, "p10-uncalled-wasm"), "uncalled"),
            runWasmExport(namedDoSnap, join(project, "p10-named-do-wasm"), "named-do"),
            runAsyncOn(namedDoSnap),
            runAsyncOn(paramSnap, "wasm", "--emit-path", paramOut),
            runAsyncOn(unitSnap, "wasm", "--emit-path", unitOut),
            runAsyncOn(nominalSnap, "fix", "--rule", "nominal-write-proof-v1", "--ns", "calcit.assert-evidence", "--def", "write-count", "--format", "edn"),
            runAsyncOn(nominalSnap),
            runAsyncOn(nominalSnap, "--emit-path", nominalJsOut, "js"),
            spawnAsync(binary, [quoteSmokeSnap, "wasm", "--emit-path", quoteOut]),
            spawnAsync(binary, [helperSmokeSnap, "wasm", "--emit-path", helperOut]),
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
          assert.notEqual(quoteRej.status, 0);
          assert.match(quoteRej.stderr, /unsupported runtime quote value in WASM/);
          await assert.rejects(readFile(join(quoteOut, "program.wasm")), { code: "ENOENT" });
          assert.notEqual(helperRej.status, 0);
          assert.match(helperRej.stderr, /reachable `calcit\.placeholder-helper\/format-value` cannot compile/);
          await assert.rejects(readFile(join(helperOut, "program.wasm")), { code: "ENOENT" });
        })(),
      ]);
      assert.deepEqual(await readFile(coreFile), coreOriginal);
    },

    // Part 8 (collapsed former Parts 11 + 12): recursive-fields macro/JS replay, def-value-schema replays,
    // trait-bound-return, count-contract, typed-rest-spread, set!, and fake-pred (all independent groups concurrent!).
    async () => {
      const [defValueDefs, traitDefs, countDefs, restSpreadDefs, testJsDefs] = await Promise.all([
        loadSnapshotDefs("tests/fixtures/def-value-schema.cirru"),
        loadSnapshotDefs("tests/fixtures/trait-bound-return.cirru"),
        loadSnapshotDefs("tests/fixtures/count-contract.cirru"),
        loadSnapshotDefs("tests/fixtures/typed-rest-spread.cirru"),
        loadSnapshotDefs("calcit/test-js.cirru"),
      ]);

      await Promise.all([
        // 1. Former Part 11: recursive nominal fields + macro expansion count check + JS replay
        // (starts from minimal writeCalcitPackageBase, skipping replayEvidence's 2 calcit-core queries!).
        (async () => {
          const recSnap = join(project, "recursive-fields.cirru");
          await writeCalcitPackageBase(recSnap);
          const recursiveSetupEdits = [
            ["edit", "add-ns", "calcit.assert-evidence"],
            ["edit", "add-ns", "calcit.constructor-wrappers"],
            ["edit", "def", "calcit.constructor-wrappers/ImportedShape", "--input-format", "cirru", "--code",
              "quote $ defstruct ImportedShape (:left Number) (:right Number)"],
            ["edit", "schema", "calcit.constructor-wrappers/ImportedShape", "--input-format", "cirru", "--code", "quote 'StructDef"],
            ...[["empty-tree", "Option :none"], ["open-tree", "Option :some 1"]].flatMap(([name, expression]) => [
              ["edit", "def", `calcit.constructor-wrappers/${name}`, "--input-format", "cirru", "--code", `quote $ defn ${name} () $ ${expression}`],
              ["edit", "schema", `calcit.constructor-wrappers/${name}`, "--input-format", "cirru", "--code", "quote $ Fn (-> $ Option Dynamic)"],
            ]),
            ["edit", "add-import", "calcit.assert-evidence", "--input-format", "cirru", "--code",
              "quote $ calcit.constructor-wrappers :as wrappers"],
            ["edit", "def", "calcit.assert-evidence/run-tests", "--input-format", "cirru", "--code", "quote $ defwasm-export run-tests () 1"],
            ["edit", "schema", "calcit.assert-evidence/run-tests", "--input-format", "cirru", "--code", "quote $ Fn (-> Number) (:open :reflect)"],
            ["config", "set", "init-fn", "calcit.assert-evidence/run-tests"],
            ["config", "set", "reload-fn", "calcit.assert-evidence/run-tests"],
          ];
          for (const [name, code, schema] of [
            ["RecursiveNode", "defenum RecursiveNode (:element calcit.assert-evidence/RecursiveElement) (:component calcit.assert-evidence/RecursiveComponent)", "'EnumDef"],
            ["RecursivePair", "defstruct RecursivePair (:key Dynamic) (:node calcit.assert-evidence/RecursiveNode)", "'StructDef"],
            ["RecursiveElement", "defstruct RecursiveElement (:children $ :: 'List 'calcit.assert-evidence/RecursivePair)", "'StructDef"],
            ["RecursiveComponent", "defstruct RecursiveComponent (:tree $ :: 'Option 'calcit.assert-evidence/RecursiveNode)", "'StructDef"],
            ["RecursiveSignal", "defenum RecursiveSignal ([] T) (:idle) (:data T)", "'EnumDef"],
            ["RecursiveSignalHolder", "defstruct RecursiveSignalHolder (:signal $ :: 'calcit.assert-evidence/RecursiveSignal 'calcit.assert-evidence/RecursiveNode)", "'StructDef"],
            ["RecursiveCell", "defstruct RecursiveCell ([] T) (:value T)", "'StructDef"],
            ["BroadNodeHolder", "defstruct BroadNodeHolder (:cell $ :: 'calcit.assert-evidence/RecursiveCell 'AnyStruct) (:tree $ :: 'Option 'AnyStruct)", "'StructDef"],
            ["make-empty-tree", "defn make-empty-tree () $ Option :none", ":: 'Fn $ {} (:args $ []) (:return $ :: 'Option 'Dynamic) (:open :reflect)"],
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
          await runEditsTransactionAsync(recursiveSetupEdits, recSnap);
          const [, , recDefs] = await Promise.all([
            runAsyncOn(recSnap, "test", "calcit.assert-evidence/recursive-count", "--tag", "recursive-empty-tail", "--require-match"),
            runAsyncOn(recSnap, "test", "calcit.assert-evidence/recursive-count", "--tag", "recursive-fields", "--require-match"),
            loadSnapshotDefs(recSnap),
          ]);
          const recursiveTests = recDefs.get("calcit.assert-evidence/recursive-count").tests.filter(t => t.tags.includes("recursive-fields"));
          assert.equal(recursiveTests.length, 13);
          const staticRecursiveTests = recursiveTests.filter(t =>
            t.name !== "recursive-nominal-fields" && t.name !== "loop-source-contracts" && t.name !== "first-method-independent-boundary");
          assert.equal(staticRecursiveTests.length, 10);
          const recStaticSnap = join(project, "recursive-fields-static.cirru");
          await copyFile(recSnap, recStaticSnap);
          await Promise.all([
            runEditsTransactionAsync([["edit", "def", "calcit.assert-evidence/run-tests", "--overwrite", "--input-format", "json-ast", "--code",
              JSON.stringify(["defwasm-export", "run-tests", [], ...recursiveTests.map(t => t.code), "1"])]], recSnap),
            runEditsTransactionAsync([["edit", "def", "calcit.assert-evidence/run-tests", "--overwrite", "--input-format", "json-ast", "--code",
              JSON.stringify(["defwasm-export", "run-tests", [], ...staticRecursiveTests.map(t => t.code), "1"])]], recStaticSnap),
          ]);
          const recursiveOutput = join(project, "recursive-fields-js");
          const [loggedLoop, , openRecursiveJs] = await Promise.all([
            spawnAsync(binary, [recSnap, "--check-only"]),
            runAsyncOn(recSnap),
            spawnAsync(binary, [recSnap, "--emit-path", join(project, "recursive-open-js"), "js"]),
            runAsyncOn(recStaticSnap, "--emit-path", recursiveOutput, "js"),
          ]);
          if (loggedLoop.error) throw loggedLoop.error;
          assert.equal(loggedLoop.status, 0, `${loggedLoop.stdout}\n${loggedLoop.stderr}`);
          assert.equal((`${loggedLoop.stdout}\n${loggedLoop.stderr}`.match(/loop-expansion-token/g) ?? []).length, 1);
          assert.equal((`${loggedLoop.stdout}\n${loggedLoop.stderr}`.match(/loop-occurrence-token/g) ?? []).length, 5);
          assert.equal((`${loggedLoop.stdout}\n${loggedLoop.stderr}`.match(/loop-assertion-token/g) ?? []).length, 2);
          assert.equal(openRecursiveJs.status, 1, "Typed Core IR JS rejects open Dynamic recursive helpers");
          assert.match(openRecursiveJs.stdout + openRecursiveJs.stderr, /Dynamic/);
          assert.equal((await import(pathToFileURL(join(recursiveOutput, "calcit.assert-evidence.mjs")).href)).run_tests(), 1);
        })(),

        // 2. Minimal-snapshot 7-mode WriteState smoke + stale `&struct:assoc-at` WASM lint rejection (former Part 11)
        (async () => {
          const writeSmoke = join(project, "write-state-smoke.cirru");
          const staleSnap = join(project, "write-state-stale.cirru");
          await Promise.all([writeCalcitPackageBase(writeSmoke), writeCalcitPackageBase(staleSnap)]);
          const writeBase = [
            ["edit", "add-ns", "calcit.assert-evidence"],
            ["edit", "def", "calcit.assert-evidence/WriteState", "--input-format", "cirru", "--code",
              "quote $ defstruct WriteState (:count Number) (:label String)"],
            ["config", "set", "init-fn", "calcit.assert-evidence/run-tests"],
            ["config", "set", "reload-fn", "calcit.assert-evidence/run-tests"],
          ];
          await Promise.all([
            runEditsTransactionAsync([
              ...writeBase,
              ["edit", "def", "calcit.assert-evidence/run-tests", "--input-format", "cirru", "--code",
                "quote $ defwasm-export run-tests () (WriteState :count |wrong :label |kept) 1"],
              ["edit", "schema", "calcit.assert-evidence/run-tests", "--input-format", "cirru", "--code", "quote $ Fn (-> Number)"],
            ], writeSmoke),
            runEditsTransactionAsync([
              ...writeBase,
              ["edit", "def", "calcit.assert-evidence/run-tests", "--input-format", "json-ast", "--code",
                JSON.stringify(["defwasm-export", "run-tests", [], ["&struct:assoc-at", ["WriteState", ":count", "1", ":label", "|kept"], "1", ":count", "2"], "1"])],
              ["edit", "schema", "calcit.assert-evidence/run-tests", "--input-format", "cirru", "--code", "quote $ Fn (-> Number)"],
            ], staleSnap),
          ]);
          const [, staleWasm] = await Promise.all([
            assertModesRejected({
              snap: writeSmoke,
              modes: [[], ["--check-only"], ["js"], ["wasm"], ["wasm", "--check-only"], ["wasi"], ["wasi", "--check-only"]],
              emitPrefix: "recursive-rejected-smoke", label: "wrong-scalar-literal",
              diagnostic: /E_FN_ARG_TYPE_MISMATCH/, requireJsArtifact: true,
            }),
            spawnAsync(binary, [staleSnap, "wasm", "--emit-path", join(project, "stale-wasm-out")]),
          ]);
          if (staleWasm.error) throw staleWasm.error;
          assert.notEqual(staleWasm.status, 0, `${staleWasm.stdout}\n${staleWasm.stderr}`);
          assert.match(`${staleWasm.stdout}\n${staleWasm.stderr}`, /invalid-struct-op.*WriteState.*count/);
        })(),

        // 3. Former Part 12 `def-value-schema.cirru` replays (diary, field-origin, optional-empty, nullable-binding) + smokes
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
          const bindingTests = bindingNames.flatMap(name => defValueDefs.get(`app.binding-proof/${name}`).tests.map(t => t.code));
          const closedBindingTests = bindingNames.slice(0, 5).flatMap(name => defValueDefs.get(`app.binding-proof/${name}`).tests.map(t => t.code));

          await Promise.all([
            mapLimit(["def-value-contract", "diary-boundary", "struct-field-origin", "optional-empty-field",
              "nullable-branch-binding", "open-match-payload"], 4, tag => runAsyncOn(dvSrc, "test", "--tag", tag, "--require-match")),
            // Diary JS open reject + closed replay
            (async () => {
              const sOpen = join(project, "dv-diary-open.cirru");
              const sClosed = join(project, "dv-diary-closed.cirru");
              await Promise.all([copyFile(dvSrc, sOpen), copyFile(dvSrc, sClosed)]);
              await Promise.all([
                runEditsTransactionAsync([
                  ["edit", "def", "app.main/verify-diary-boundaries", "--input-format", "json-ast", "--code",
                    JSON.stringify(["defn", "verify-diary-boundaries", [], ...diaryTests.map(t => t.code), "&unit"])],
                  ["edit", "schema", "app.main/verify-diary-boundaries", "--input-format", "cirru", "--code", "quote $ Fn (-> Unit)"],
                  ["config", "set", "init-fn", "app.main/verify-diary-boundaries"],
                ], sOpen),
                runEditsTransactionAsync([
                  ["edit", "def", "app.main/verify-diary-boundaries", "--input-format", "json-ast", "--code",
                    JSON.stringify(["defn", "verify-diary-boundaries", [], ["verify-login-decode"], ...closedDiaryTests.map(t => t.code), "&unit"])],
                  ["edit", "schema", "app.main/verify-diary-boundaries", "--input-format", "cirru", "--code", "quote $ Fn (-> Unit)"],
                  ["config", "set", "init-fn", "app.main/verify-diary-boundaries"],
                ], sClosed),
              ]);
              const out = join(project, "def-value-js-out");
              const [, openJs] = await Promise.all([
                runAsyncOn(sOpen, "--check-only"),
                spawnAsync(binary, ["--emit-path", join(project, "def-value-open-js"), sOpen, "js"]),
                runAsyncOn(sClosed, "--emit-path", out, "js"),
              ]);
              assert.equal(openJs.status, 1);
              assert.match(openJs.stdout + openJs.stderr, /Dynamic/);
              const mod = await import(pathToFileURL(join(out, "app.main.mjs")).href);
              mod.verify_values();
              mod.verify_diary_boundaries();
            })(),
            // Field-origin + optional-empty JS replays
            ...[["dv-field.cirru", "app.field-consumer", fieldTests, "field-origin-js"],
              ["dv-optional.cirru", "app.empty-fields", optionalTests, "optional-empty-js"]].map(async ([file, ns, body, outName]) => {
              const s = join(project, file);
              await copyFile(dvSrc, s);
              await runEditsTransactionAsync([
                ["edit", "def", `${ns}/replay!`, "--input-format", "json-ast", "--code", JSON.stringify(["defn", "replay!", [], ...body, "&unit"])],
                ["edit", "schema", `${ns}/replay!`, "--input-format", "cirru", "--code", "quote $ Fn (-> Unit)"],
                ["config", "set", "init-fn", `${ns}/replay!`],
                ["config", "set", "reload-fn", `${ns}/replay!`],
              ], s);
              const out = join(project, outName);
              await Promise.all([runAsyncOn(s, "--check-only"), runAsyncOn(s, "--emit-path", out, "js")]);
              (await import(pathToFileURL(join(out, `${ns}.mjs`)).href)).replay_$x_();
            }),
            // Nullable-binding JS open reject + closed replay
            (async () => {
              const sOpen = join(project, "dv-bind-open.cirru");
              const sClosed = join(project, "dv-bind-closed.cirru");
              await Promise.all([copyFile(dvSrc, sOpen), copyFile(dvSrc, sClosed)]);
              await Promise.all([
                runEditsTransactionAsync([
                  ["edit", "def", "app.binding-proof/replay!", "--input-format", "json-ast", "--code", JSON.stringify(["defn", "replay!", [], ...bindingTests, "&unit"])],
                  ["edit", "schema", "app.binding-proof/replay!", "--input-format", "cirru", "--code", "quote $ Fn (-> Unit)"],
                  ["config", "set", "init-fn", "app.binding-proof/replay!"],
                  ["config", "set", "reload-fn", "app.binding-proof/replay!"],
                ], sOpen),
                runEditsTransactionAsync([
                  ["edit", "def", "app.binding-proof/replay!", "--input-format", "json-ast", "--code", JSON.stringify(["defn", "replay!", [], ...closedBindingTests, "&unit"])],
                  ["edit", "schema", "app.binding-proof/replay!", "--input-format", "cirru", "--code", "quote $ Fn (-> Unit)"],
                  ["config", "set", "init-fn", "app.binding-proof/replay!"],
                  ["config", "set", "reload-fn", "app.binding-proof/replay!"],
                ], sClosed),
              ]);
              const out = join(project, "nullable-binding-js");
              const [, openJs] = await Promise.all([
                runAsyncOn(sOpen, "--check-only"),
                spawnAsync(binary, ["--emit-path", join(project, "nullable-binding-open-js"), sOpen, "js"]),
                runAsyncOn(sClosed, "--emit-path", out, "js"),
              ]);
              assert.equal(openJs.status, 1);
              assert.match(openJs.stdout + openJs.stderr, /app\.binding-proof\/decode-result.*Dynamic/);
              (await import(pathToFileURL(join(out, "app.binding-proof.mjs")).href)).replay_$x_();
            })(),
            // Representative CLI/JS smokes for def-value-schema (4-mode mismatch + field + optional + binding)
            (async () => {
              const s = join(project, "def-value-schema-0.cirru");
              await copyFile(dvSrc, s);
              await runEditsTransactionAsync([["edit", "schema", "app.values/initial-state", "--input-format", "cirru", "--code", "quote $ Map Tag String"]], s);
              await assertModesRejected({
                snap: s, modes: [["--check-only"], ["js"], ["wasm", "--check-only"], ["wasi", "--check-only"]],
                emitPrefix: "def-value-mismatch-0", label: "app.values/initial-state",
                diagnostic: /E_SCHEMA_DEF_MISMATCH/, checkArtifacts: false,
              });
            })(),
            (async () => {
              const s = join(project, "field-foreign-map-value.cirru");
              await copyFile(dvSrc, s);
              await runEditsTransactionAsync([
                ["edit", "def", "app.field-consumer/replay!", "--overwrite", "--input-format", "cirru", "--code",
                  "quote $ defn replay! () (owner/Database :users ({} (|one (User :name |wrong-origin))) :maybe (Option :none)) &unit"],
                ["edit", "schema", "app.field-consumer/replay!", "--input-format", "cirru", "--code", "quote $ Fn (-> Unit)"],
                ["config", "set", "init-fn", "app.field-consumer/replay!"],
                ["config", "set", "reload-fn", "app.field-consumer/replay!"],
              ], s);
              await assertModesRejected({
                snap: s, modes: [["--check-only"], ["js"]],
                emitPrefix: "field-foreign-map-value", label: "foreign-map-value",
                diagnostic: /expects type|E_FN_ARG_TYPE_MISMATCH/, requireJsArtifact: true,
              });
            })(),
            (async () => {
              const s = join(project, "binding-nullable-is-not-value.cirru");
              await copyFile(dvSrc, s);
              await runEditsTransactionAsync([
                ["edit", "def", "app.binding-proof/RequiredValue", "--input-format", "cirru", "--code",
                  "quote $ defstruct RequiredValue (:value app.binding-proof/Value)"],
                ["edit", "schema", "app.binding-proof/RequiredValue", "--input-format", "cirru", "--code", "quote 'StructDef"],
                ["edit", "def", "app.binding-proof/rejected", "--overwrite", "--input-format", "cirru", "--code",
                  "quote $ defn rejected (present value) (let ((selected (if present value nil))) (RequiredValue :value selected) &unit)"],
                ["edit", "schema", "app.binding-proof/rejected", "--input-format", "cirru", "--code",
                  "quote $ :: 'Fn $ {} (:args ([] 'Bool 'app.binding-proof/Value)) (:return 'Unit) (:open :host)"],
                ["config", "set", "init-fn", "app.binding-proof/rejected"],
                ["config", "set", "reload-fn", "app.binding-proof/rejected"],
              ], s);
              await assertModesRejected({
                snap: s, modes: [["--check-only"], ["js"]],
                emitPrefix: "binding-nullable-is-not-value", label: "nullable-is-not-value",
                diagnostic: /E_FN_ARG_TYPE_MISMATCH|E_NIL_LITERAL_FORBIDDEN/, requireJsArtifact: true,
              });
            })(),
          ]);
        })(),

        // 4. Former Part 12 `trait-bound-return.cirru` (replays + strict + JS + body-hint 3-mode smoke)
        (async () => {
          const traitBase = "tests/fixtures/trait-bound-return.cirru";
          const traitReplaySnap = join(project, "trait-return-replay.cirru");
          const bodyHintSmoke = join(project, "body-hint-smoke.cirru");
          await Promise.all([copyFile(traitBase, traitReplaySnap), copyFile(traitBase, bodyHintSmoke)]);
          const traitTests = ["checked-count", "render-with-trait", "identity-with-trait", "typed-rest-forward"]
            .flatMap(name => traitDefs.get(`fix-command.main/${name}`).tests.map(t => t.code));
          assert.equal(traitTests.length, 4);
          await Promise.all([
            runEditsTransactionAsync([["edit", "def", "fix-command.main/main!", "--overwrite", "--input-format", "json-ast", "--code",
              JSON.stringify(["defn", "main!", [], ...traitTests, "&unit"])]], traitReplaySnap),
            runEditsTransactionAsync([
              ["edit", "def", "fix-command.main/rejected-body-hint", "--input-format", "cirru", "--code",
                "quote $ defn rejected-body-hint (value) (hint-fn $ Fn Number (-> String)) (hint-fn $ Fn String (-> String)) $ to-string value"],
              ["edit", "schema", "fix-command.main/rejected-body-hint", "--input-format", "cirru", "--code", "quote $ Fn Number (-> String)"],
              ["edit", "def", "fix-command.main/main!", "--overwrite", "--input-format", "cirru", "--code", "quote $ defn main! () (rejected-body-hint 1)"],
              ["edit", "schema", "fix-command.main/main!", "--input-format", "cirru", "--code", "quote $ Fn (-> String)"],
            ], bodyHintSmoke),
          ]);
          const traitOutput = join(project, "trait-return-js");
          await Promise.all([
            runBatchedCoreTests(traitBase, traitDefs, "native,js", [
              { tag: "body-hint-contract" },
              { tag: "update-method-contract" },
            ]),
            runAsyncOn(traitBase, "test", "--require-match"),
            runAsyncOn(traitBase, "fix", "--workflow", "strict", "--verify", "--format", "edn"),
            runAsyncOn(traitReplaySnap, "--check-only"),
            runAsyncOn(traitReplaySnap, "--emit-path", traitOutput, "js"),
            assertModesRejected({
              snap: bodyHintSmoke, modes: [["--check-only", "--all-defs", "--format", "edn"], [], ["js"]],
              emitPrefix: "body-hint-duplicate-conflicting", label: "duplicate-conflicting",
              diagnostic: /E_SCHEMA_DEF_MISMATCH/, checkArtifacts: false,
              extraCheck: ({ mode, result }) => {
                const output = `${result.stdout}\n${result.stderr}`;
                assert.match(output, /only one body hint-fn Map/);
                if (mode.length === 0 || mode.includes("js")) assert.match(output, /fix-command\.main\/rejected-body-hint @4(?:\D|$)/);
              },
            }),
          ]);
          (await import(pathToFileURL(join(traitOutput, "fix-command.main.mjs")).href)).main_$x_();
        })(),

        // 5. Former Part 12 `count-contract`, `typed-rest-spread`, `set!`, `rejected-map`, and `fake-pred`
        (async () => {
          const countSrc = "tests/fixtures/count-contract.cirru";
          const restSrc = "tests/fixtures/typed-rest-spread.cirru";
          const countDefNames = ["typed-rest-forward", "nominal-counts", "checked-open-count", "checked-string-count",
            "checked-core-alias-count", "local-bound-counts", "typed-loop-count"];
          const countExprs = countDefNames.flatMap(d => countDefs.get(`fix-command.main/${d}`).tests.map(t => t.code));
          const staticCountExprs = ["typed-rest-forward", "nominal-counts", "local-bound-counts", "typed-loop-count"]
            .flatMap(d => countDefs.get(`fix-command.main/${d}`).tests.map(t => t.code));
          const restExprs = restSpreadDefs.get("fix-command.main/typed-rest-forward").tests.map(t => t.code);
          assert.equal(countExprs.length, 7);
          assert.equal(restExprs.length, 2);

          await Promise.all([
            mapLimit(countDefNames, 4, def => runAsyncOn(countSrc, "test", `fix-command.main/${def}`, "--require-match")),
            runAsyncOn(restSrc, "test", "fix-command.main/typed-rest-forward", "--require-match"),
            // count-contract open JS reject + static JS replay
            (async () => {
              const sOpen = join(project, "count-open.cirru");
              const sStatic = join(project, "count-static.cirru");
              await Promise.all([copyFile(countSrc, sOpen), copyFile(countSrc, sStatic)]);
              await Promise.all([
                runEditsTransactionAsync([
                  ["edit", "def", "fix-command.main/replay-count-tests", "--input-format", "json-ast", "--code", JSON.stringify(["defn", "replay-count-tests", [], ...countExprs, "&unit"])],
                  ["edit", "schema", "fix-command.main/replay-count-tests", "--input-format", "cirru", "--code", "quote $ Fn (-> Unit)"],
                  ["config", "set", "init-fn", "fix-command.main/replay-count-tests"],
                  ["config", "set", "reload-fn", "fix-command.main/replay-count-tests"],
                ], sOpen),
                runEditsTransactionAsync([
                  ["edit", "def", "fix-command.main/replay-count-tests", "--input-format", "json-ast", "--code", JSON.stringify(["defn", "replay-count-tests", [], ...staticCountExprs, "&unit"])],
                  ["edit", "schema", "fix-command.main/replay-count-tests", "--input-format", "cirru", "--code", "quote $ Fn (-> Unit)"],
                  ["config", "set", "init-fn", "fix-command.main/replay-count-tests"],
                  ["config", "set", "reload-fn", "fix-command.main/replay-count-tests"],
                ], sStatic),
              ]);
              const out = join(project, "count-contract-js");
              const [, openJs] = await Promise.all([
                runAsyncOn(sOpen, "--check-only"),
                spawnAsync(binary, [sOpen, "--emit-path", join(project, "count-open-js"), "js"]),
                runAsyncOn(sStatic, "--emit-path", out, "js"),
              ]);
              assert.equal(openJs.status, 1);
              assert.match(openJs.stdout + openJs.stderr, /Dynamic/);
              (await import(pathToFileURL(join(out, "fix-command.main.mjs")).href)).replay_count_tests();
            })(),
            // typed-rest-spread JS replay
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
              await Promise.all([runAsyncOn(s, "--check-only"), runAsyncOn(s, "--emit-path", out, "js")]);
              (await import(pathToFileURL(join(out, "fix-command.main.mjs")).href)).replay_count_tests();
            })(),
            // set! positive JS replay + negative smoke
            (async () => {
              const assignSnap = join(project, "reassign-same-generic.cirru");
              const assignNeg = join(project, "concrete-assignment-neg.cirru");
              await Promise.all([copyFile(countSrc, assignSnap), copyFile(countSrc, assignNeg)]);
              const assignSrc = testJsDefs.get("test-js.main/reassign-same-generic");
              assert.equal(assignSrc.tests.length, 3);
              await Promise.all([
                runEditsTransactionAsync([
                  ["edit", "def", "fix-command.main/reassign-same-generic", "--input-format", "json-ast", "--code", JSON.stringify(assignSrc.code)],
                  ["edit", "schema", "fix-command.main/reassign-same-generic", "--input-format", "json-ast", "--code", JSON.stringify(assignSrc.schema)],
                  ...assignSrc.tests.map(test => ["edit", "add-test", "fix-command.main/reassign-same-generic", test.name, "--input-format", "json-ast", "--code", JSON.stringify(test.code)]),
                ], assignSnap),
                runEditsTransactionAsync([
                  ["edit", "def", "fix-command.main/rejected-assignment", "--input-format", "cirru", "--code",
                    "quote $ defn rejected-assignment (value) (calcit.js/set! value ([] |wrong)) value"],
                  ["edit", "schema", "fix-command.main/rejected-assignment", "--input-format", "cirru", "--code",
                    "quote $ Fn T (-> T) (:generics T) (:features :js-ffi)"],
                  ["edit", "def", "fix-command.main/main!", "--overwrite", "--input-format", "cirru", "--code",
                    "quote $ defn main! () (rejected-assignment ([] 1)) &unit"],
                  ["edit", "schema", "fix-command.main/main!", "--input-format", "cirru", "--code", "quote $ Fn (-> Unit) (:features :js-ffi)"],
                  ["config", "set", "init-fn", "fix-command.main/main!"],
                  ["config", "set", "reload-fn", "fix-command.main/main!"],
                ], assignNeg),
              ]);
              await Promise.all([
                runCoreTestsAsync(["--snapshot", assignSnap, "--backend", "js", "--target", "fix-command.main/reassign-same-generic"]),
                assertModesRejected({
                  snap: assignNeg, modes: [["--check-only", "--all-defs", "--format", "json"], ["js"]],
                  emitPrefix: "concrete-assignment", label: "concrete-assignment",
                  diagnostic: /E_CALL_ARGUMENT_UNPROVEN[\s\S]*set! value cannot prove the local/, checkArtifacts: false,
                }),
              ]);
            })(),
            // rejected-map 2-mode smoke + fake-pred eval & 5-mode smoke
            (async () => {
              const mapSnap = join(project, "rejected-map-smoke.cirru");
              await copyFile(countSrc, mapSnap);
              await runEditsTransactionAsync([
                ["edit", "def", "fix-command.main/rejected-map", "--input-format", "cirru", "--code",
                  "quote $ defn rejected-map (xs) (map-list-kv xs $ fn (key value) (hint-fn $ Fn String Number (-> Number)) value)"],
                ["edit", "schema", "fix-command.main/rejected-map", "--input-format", "cirru", "--code",
                  "quote $ Fn (Map Number Number) (-> (List Number))"],
              ], mapSnap);
              await assertModesRejected({
                snap: mapSnap, modes: [["--check-only"], ["js"]],
                baseArgs: ["--init-fn", "fix-command.main/rejected-map", "--reload-fn", "fix-command.main/rejected-map"],
                emitPrefix: "map-rejected-wrong-key", label: "wrong-key",
                diagnostic: /(?:E_FN_ARG_TYPE_MISMATCH|E_FN_RETURN_TYPE_MISMATCH|E_CALL_ARGUMENT_UNPROVEN|E_ERASED_GENERIC_RELATION)/,
                requireJsArtifact: true,
              });
            })(),
            (async () => {
              const caseDir = await mkdtemp(join(project, "fake-pred-"));
              const caseSnap = join(caseDir, "calcit.cirru");
              await copyFile(countSrc, caseSnap);
              await runEditsTransactionAsync([
                ["edit", "add-ns", "fix-command.fake"],
                ["edit", "def", "fix-command.fake/string?", "--input-format", "cirru", "--code", "quote $ fn (value) true"],
                ["edit", "schema", "fix-command.fake/string?", "--input-format", "cirru", "--code", "quote $ Fn Dynamic (-> Bool)"],
              ], caseSnap);
              const evalOk = await spawnAsync(binary, [caseSnap, "eval", "--dep", `${caseDir}/`, "assert= true $ fix-command.fake/string? 1"]);
              if (evalOk.error) throw evalOk.error;
              assert.equal(evalOk.status, 0, `string? eval\n${evalOk.stdout}\n${evalOk.stderr}`);
              await runEditsTransactionAsync([
                ["edit", "def", "fix-command.main/rejected-predicate", "--input-format", "cirru", "--code",
                  "quote $ defn rejected-predicate (value) (if (fix-command.fake/string? value) (count value) 0)"],
                ["edit", "schema", "fix-command.main/rejected-predicate", "--input-format", "cirru", "--code", "quote $ Fn Dynamic (-> Number)"],
                ["edit", "def", "fix-command.main/main!", "--overwrite", "--input-format", "cirru", "--code",
                  "quote $ defn main! () (rejected-predicate 1) &unit"],
              ], caseSnap);
              await assertModesRejected({
                snap: caseSnap, modes: [["--check-only"], [], ["js"], ["wasm"], ["wasi"]],
                emitPrefix: "predicate-rejected-string", label: "string?",
                diagnostic: /E_GENERIC_WHERE_BOUND_MISMATCH/,
              });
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
