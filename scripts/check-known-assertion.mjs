import assert from "node:assert/strict";
import { execFile, execFileSync, spawn, spawnSync } from "node:child_process";
import { copyFile, mkdtemp, readFile, readdir, rm, symlink } from "node:fs/promises";
import { availableParallelism, tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const binary = resolve(process.env.CALCIT_BIN ?? "target/debug/calcit");
const project = await mkdtemp(join(tmpdir(), "calcit-known-assertion-"));
const snapshot = join(project, "calcit.cirru");
const options = { encoding: "utf8", stdio: "pipe", timeout: 180000, maxBuffer: 16 * 1024 * 1024 };
const run = (...args) => execFileSync(binary, [snapshot, ...args], options);
// Like spawnSync, but lets independent CLI runs over an unchanged snapshot proceed in parallel.
const spawnAsync = (command, args) => new Promise((done) => {
  execFile(command, args, options, (error, stdout, stderr) => {
    const exited = error === null || typeof error.code === "number";
    done({ status: error === null ? 0 : exited ? error.code : null, stdout, stderr, error: exited ? undefined : error });
  });
});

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
  const runEdits = edits => { for (const edit of edits) run(...edit); };
  // Only replay the already-supported scalar subset in core WASM; its imports reject host calls.
  const evidenceScalarImports = async (scalar) => {
    setBody(scalar.map(test => test.code));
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
      "quote $ let ((original $ WriteState :count 1 :label |kept) (updated $ write-count original 2)) (assert= 1 $ :count original) (assert= 2 $ :count updated) (assert= |kept $ :label updated) (assert= (Option :some WriteState) $ &struct:definition updated)"],
  ];
  // Rebuilds the snapshot state after the scalar WASM replay ("scalar") or after the
  // nominal write checks ("nominal"), returning the values later checks reuse.
  const replayEvidence = async (stage) => {
    await copyFile("crates/calcit-core/cirru/calcit-core.cirru", snapshot);
    const definitionTests = (target, tag) => JSON.parse(run("query", "def", target, "--format", "json"))
      .data.tests.filter(test => test.tags.includes(tag));
    const scalar = definitionTests("calcit.core/assert-type", "assert-boundary")
      .filter(test => test.tags.includes("assert-scalar-wasm"));
    const stepCode = definitionTests("calcit.core/foldl-compare", "tail-return-proof")
      .filter(test => test.name === "typed-number-exits")[0].code[1][0][1];
    run("edit", "add-ns", "calcit.assert-evidence");
    setBody(scalar.map(test => test.code));
    run("edit", "schema", "calcit.assert-evidence/run-tests", "--input-format", "cirru", "--code",
      "quote $ Fn (-> Number) (:open :reflect)");
    run("config", "set", "init-fn", "calcit.assert-evidence/run-tests");
    run("config", "set", "reload-fn", "calcit.assert-evidence/run-tests");
    run("edit", "def", "calcit.assert-evidence/tail-step", "--input-format", "json-ast", "--code",
      JSON.stringify(["defn", "tail-step", ...stepCode.slice(1)]));
    run("edit", "schema", "calcit.assert-evidence/tail-step", "--input-format", "json-ast", "--code",
      JSON.stringify(stepCode[2][1][0] === "quote" ? stepCode[2][1][1] : stepCode[2][1]));
    const imports = await evidenceScalarImports(scalar);
    if (stage === "scalar") return { scalar, imports };
    assert.equal(stage, "nominal");
    for (const edits of [placeholderFormatEdits, placeholderDoEdits, storedQuoteEdits, callValueEdits, nominalWriteEdits]) {
      runEdits(edits);
    }
    const nominalTests = definitionTests("calcit.assert-evidence/write-count", "nominal-write");
    setBody(nominalTests.map(test => test.code));
    return { scalar, imports, nominalTests };
  };

  // Independent groups of checks. Each group runs in its own process with its own temporary
  // project, so the whole script takes about as long as its slowest group instead of the sum.
  const parts = [
    async () => {
      // #2351: proven kind does not imply a pure or infallible argument.
      const predicateResults = join(project, "predicate-evaluation.json");
      execFileSync(process.execPath, ["scripts/run-core-tests.mjs", "--snapshot", "calcit/test-types-inference.cirru",
        "--target", "test-types-inference.main/test-fn-inference", "--tag", "predicate-evaluation",
        "--backend", "native,js,wasm", "--results-json", predicateResults],
      { ...options, env: { ...process.env, CALCIT_BIN: binary } });
      const predicateTrace = JSON.parse(await readFile(predicateResults, "utf8"));
      const predicateId = "test-types-inference.main/test-fn-inference#type-predicates-evaluate-once-in-order";
      assert.deepEqual(Object.keys(predicateTrace), [predicateId], "the exact attached predicate test must execute");
      for (const backend of ["native", "js", "wasm"]) {
        assert.equal(predicateTrace[predicateId][backend].status, "pass");
        assert.deepEqual(predicateTrace[predicateId][backend].trace,
          ["predicate-number", "predicate-list", "predicate-bool", "predicate-bound"],
          `${backend}: nested type predicates must evaluate each producer once and in order`);
      }
      // The existing WASI job replays the same stdout trace against native.
      // Exception handlers and first-class Proc aliases currently use native/JS.
      execFileSync(process.execPath, ["scripts/run-core-tests.mjs", "--snapshot", "calcit/test-types-inference.cirru",
        "--target", "test-types-inference.main/test-fn-inference", "--tag", "predicate-errors",
        "--backend", "native,js"],
      { ...options, env: { ...process.env, CALCIT_BIN: binary } });
      // #2341: resolved builtin methods reuse the direct callback relation.
      // The existing Component CI job replays this same definition on WASI.
      execFileSync(process.execPath, ["scripts/run-core-tests.mjs", "--snapshot", "calcit/test-types-inference.cirru",
        "--target", "test-types-inference.main/test-list-inference", "--tag", "fold-method-context",
        "--backend", "native,js,wasm"],
      { ...options, env: { ...process.env, CALCIT_BIN: binary } });
      for (const [source, diagnostic] of [
        [".foldl ([] ([] 1 2) ([] 3 4)) 0\n  fn (acc pair)\n    &+ acc pair", /E_PROC_ARG_TYPE_MISMATCH/],
        [".foldl ([] 1 2) 0\n  fn (acc item)\n    str acc item", /E_FN_RETURN_TYPE_MISMATCH/],
      ]) {
        const rejected = spawnSync(binary, ["eval", source], options);
        if (rejected.error) throw rejected.error;
        assert.notEqual(rejected.status, 0, "method callback context must not accept the wrong input or result type");
        assert.match(rejected.stderr, diagnostic);
      }
      // #2121/#1553: returning another callback input does not prove an
      // established accumulator binder, even when both inputs are generic.
      const foldForms = [
        ["prefix", "foldl xs seed"],
        ["method", ".foldl xs seed"],
        ["postfix", "xs .foldl seed"],
        ["threaded", "-> xs $ .foldl seed"],
      ];
      for (const [form, call] of foldForms) {
        // WASM validates the whole project, so another invalid definition
        // must not satisfy this form's source-owner assertion accidentally.
        const rigidSnapshot = join(project, `rigid-fold-${form}.cirru`);
        await copyFile("calcit/add.cirru", rigidSnapshot);
        const runRigid = (...args) => execFileSync(binary, [rigidSnapshot, ...args], options);
        runRigid("query", "config", "--format", "edn");
        runRigid("query", "def", "app.main/main!", "--format", "edn");
        const rigidTransaction = JSON.stringify([
          ["edit", "def", `app.main/bad-${form}`, "--input-format", "cirru", "--code",
            `quote $ defn bad-${form} (xs seed)\n  ${call} $ fn (acc item)\n    , item`],
          ["edit", "schema", `app.main/bad-${form}`, "--input-format", "cirru", "--code",
            "quote $ Fn (List Elem) Acc (-> Acc) (:generics Elem Acc)"],
          ["edit", "def", `app.main/run-${form}`, "--input-format", "cirru", "--code",
            `quote $ defn run-${form} ()\n  bad-${form} ([] 1 2) |seed`],
          ["edit", "schema", `app.main/run-${form}`, "--input-format", "cirru", "--code",
            "quote $ Fn (-> String)"],
        ]);
        const rigidPreview = JSON.parse(runRigid("edit", "transaction", "--code", rigidTransaction, "--dry-run", "--format", "json"));
        runRigid("edit", "transaction", "--code", rigidTransaction,
          "--expect-revision", rigidPreview.scoped_revision, "--format", "edn");
        const rigidOriginal = await readFile(rigidSnapshot);
        const entry = `app.main/run-${form}`;
        for (const backend of ["native", "js", "wasm", "wasi"]) {
          const output = join(project, `rigid-${form}-${backend}`);
          const args = backend === "native" ? ["--check-only"] : ["--emit-path", output, backend];
          const rejected = spawnSync(binary,
            [rigidSnapshot, "--init-fn", entry, "--reload-fn", entry, ...args], options);
          if (rejected.error) throw rejected.error;
          assert.equal(rejected.status, 1, `${form}/${backend}: independent callback binders must be rejected`);
          assert.match(rejected.stderr, /E_ERASED_GENERIC_RELATION/);
          assert.match(rejected.stderr, new RegExp(`app.main/bad-${form}`));
          assert.doesNotMatch(rejected.stderr, /#lexical:|#call-type:/);
          await assertRejectedArtifacts(output, `${form}/${backend}`, /E_ERASED_GENERIC_RELATION/);
        }
        assert.deepEqual(await readFile(rigidSnapshot), rigidOriginal);
      }
      // #2310: prove the actual core caller against the homogeneous shortcut
      // fold contract. Runtime tests alone miss errors suppressed in core lint.
      const reverseSource = "crates/calcit-core/cirru/calcit-core.cirru";
      const reverseOriginal = await readFile(reverseSource);
      const reverseDefinition = JSON.parse(execFileSync(binary, [reverseSource, "query", "def",
        "calcit.core/&list:find-last-index", "--format", "json"], options)).data;
      const reverseSnapshot = join(project, "reverse-index-contract.cirru");
      await copyFile("calcit/add.cirru", reverseSnapshot);
      const runReverse = (...args) => execFileSync(binary, [reverseSnapshot, ...args], options);
      runReverse("query", "config", "--format", "edn");
      runReverse("query", "def", "app.main/main!", "--format", "edn");
      const reverseCode = structuredClone(reverseDefinition.code);
      reverseCode[1] = "reverse-index";
      const reverseSchema = ["::", "'Fn", ["{}", ...reverseDefinition.schema.slice(1)
        .filter(field => field[0] !== ":kind")]];
      const reverseOperations = [
        ["edit", "def", "app.main/reverse-index", "--input-format", "json-ast", "--code", JSON.stringify(reverseCode)],
        ["edit", "schema", "app.main/reverse-index", "--input-format", "json-ast", "--code", JSON.stringify(reverseSchema)],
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
      for (const args of [
        ["--check-only", "--all-defs"],
        ["fix", "--rule", "concrete-return-proof-v1", "--ns", "app.main", "--def", "reverse-index", "--format", "json"],
        ["fix", "--workflow", "strict", "--verify", "--format", "json"],
      ]) {
        const result = spawnSync(binary, [reverseSnapshot, ...args], options);
        if (result.error) throw result.error;
        assert.equal(result.status, 0, `homogeneous reverse-index state: ${args.join(" ")}\n${result.stdout}\n${result.stderr}`);
        if (args.includes("fix")) assert.deepEqual(JSON.parse(result.stdout).diagnostics, []);
        assert.deepEqual(await readFile(reverseSnapshot), reverseFixture);
      }
      assert.deepEqual(await readFile(reverseSource), reverseOriginal);
      // Audit real core callers outside the compatibility boundary: map K/V
      // inputs and each returned function's A/C relation must survive (#2319).
      for (const [definition, copyName, returnsFunction] of [
        ["calcit.core/&fn:map", "fn-map-copy", true],
        ["calcit.core/&fn:bind", "fn-bind-copy", true],
        ["calcit.core/&fn:apply", "fn-apply-copy", true],
      ]) {
        const data = JSON.parse(execFileSync(binary, [reverseSource, "query", "def",
          definition, "--format", "json"], options)).data;
        const callerSnapshot = join(project, `${copyName}-contract.cirru`);
        await copyFile("calcit/add.cirru", callerSnapshot);
        const runCaller = (...args) => execFileSync(binary, [callerSnapshot, ...args], options);
        runCaller("query", "config", "--format", "edn");
        runCaller("query", "def", "app.main/main!", "--format", "edn");
        const code = structuredClone(data.code);
        code[1] = copyName;
        const schema = ["::", "'Fn", ["{}", ...data.schema.slice(1).filter(field => field[0] !== ":kind")]];
        const operations = [
          ["edit", "def", `app.main/${copyName}`, "--input-format", "json-ast", "--code", JSON.stringify(code)],
          ["edit", "schema", `app.main/${copyName}`, "--input-format", "json-ast", "--code", JSON.stringify(schema)],
          ["edit", "def", "app.main/main!", "--overwrite", "--input-format", "json-ast", "--code",
            JSON.stringify(["defn", "main!", [], "&unit"])],
          ["edit", "schema", "app.main/main!", "--input-format", "cirru", "--code",
            "quote $ Fn (-> Unit)"],
          ["config", "set", "reload-fn", "app.main/main!"],
        ];
        const transaction = JSON.stringify(operations);
        const preview = JSON.parse(runCaller("edit", "transaction", "--code", transaction,
          "--dry-run", "--format", "json"));
        runCaller("edit", "transaction", "--code", transaction,
          "--expect-revision", preview.scoped_revision, "--format", "edn");
        const fixture = await readFile(callerSnapshot);
        const checks = [
          ["--check-only", "--all-defs", "--format", "json"],
          ["fix", "--rule", "concrete-return-proof-v1", "--ns", "app.main", "--def", copyName, "--format", "json"],
          ["fix", "--workflow", "strict", "--verify", "--format", "json"],
        ];
        for (const args of checks) {
          const result = spawnSync(binary, [callerSnapshot, ...args], options);
          if (result.error) throw result.error;
          assert.equal(result.status, 0, `${definition} callback relation: ${args.join(" ")}\n${result.stdout}\n${result.stderr}`);
          assert.deepEqual(JSON.parse(result.stdout).diagnostics, []);
          assert.deepEqual(await readFile(callerSnapshot), fixture);
        }
        if (returnsFunction) {
          // A checked body hint must not equate unrelated binders, invent a
          // generic result, or recover a callable signature from opaque Fn.
          for (const variant of ["wrong-input", "wrong-output", "opaque-function"]) {
            const rejectedSnapshot = join(project, `${copyName}-${variant}.cirru`);
            await copyFile(callerSnapshot, rejectedSnapshot);
            const runRejected = (...args) => execFileSync(binary, [rejectedSnapshot, ...args], options);
            runRejected("query", "config", "--format", "edn");
            runRejected("query", "def", `app.main/${copyName}`, "--format", "edn");
            const badCode = structuredClone(code);
            const badSchema = structuredClone(schema);
            assert.deepEqual(badCode[3][2], ["hint-fn", ["Fn", "A", ["->", "C"]]]);
            if (variant === "wrong-input") badCode[3][2][1][1] = "B";
            else if (variant === "wrong-output") badCode[3][3] = "|not-a-generic";
            else {
              badCode[2] = ["h"];
              badCode[3] = "h";
              badSchema[2].find(field => field[0] === ":args")[1] = ["[]", "'AnyFn"];
              badSchema[2].find(field => field[0] === ":generics")[1] = ["[]", "'A", "'C"];
              badSchema[2].push([":open", ":reflect"]);
            }
            const mutation = JSON.stringify([
              ["edit", "def", `app.main/${copyName}`, "--overwrite", "--input-format", "json-ast", "--code", JSON.stringify(badCode)],
              ["edit", "schema", `app.main/${copyName}`, "--input-format", "json-ast", "--code", JSON.stringify(badSchema)],
            ]);
            const dryRun = JSON.parse(runRejected("edit", "transaction", "--code", mutation, "--dry-run", "--format", "json"));
            runRejected("edit", "transaction", "--code", mutation, "--expect-revision", dryRun.scoped_revision, "--format", "edn");
            const original = await readFile(rejectedSnapshot);
            for (const args of checks) {
              const result = spawnSync(binary, [rejectedSnapshot, ...args], options);
              if (result.error) throw result.error;
              assert.equal(result.status, 1, `${variant}: ${args.join(" ")}\n${result.stdout}\n${result.stderr}`);
              if (result.stdout.trim()) {
                const report = JSON.parse(result.stdout);
                if (args.includes("--workflow")) assert.equal(report.data.workflow.status, "failed");
                const diagnostics = [...report.diagnostics,
                  ...(report.data.definitions?.flatMap(definition => definition.diagnostics) ?? [])];
                const expected = variant === "opaque-function" ? "E_FN_RETURN_UNPROVEN"
                  : variant === "wrong-input" && args.includes("--rule") ? "E_CALL_ARGUMENT_UNPROVEN"
                    : "E_ERASED_GENERIC_RELATION";
                assert.ok(diagnostics.some(diagnostic => diagnostic.code === expected), `${variant}: require the actual relation failure`);
              } else {
                // Some invalid body hints fail before the independent proof
                // can emit JSON. Check the actual failure, not its rule catalog.
                assert.equal(variant, "wrong-output");
                assert.ok(args.includes("--rule"));
                assert.ok(result.stderr.includes(`Failed to preprocess fix target app.main/${copyName}: `));
                assert.match(result.stderr, /\[E_ERASED_GENERIC_RELATION\]/);
              }
              assert.deepEqual(await readFile(rejectedSnapshot), original);
            }
          }
        }
        assert.deepEqual(await readFile(reverseSource), reverseOriginal);
      }
      execFileSync(process.execPath, ["scripts/run-core-tests.mjs", "--snapshot", "calcit/test-types-inference.cirru",
        "--tag", "list-reverse-index", "--backend", "native,js"],
      { ...options, env: { ...process.env, CALCIT_BIN: binary } });
      // Ref traces and try handlers stay on native/JS; replay the same public
      // methods with concrete Number/String receivers on WASM as well.
      execFileSync(process.execPath, ["scripts/run-core-tests.mjs", "--snapshot", "calcit/test-types-inference.cirru",
        "--tag", "list-reverse-index", "--name", "typed-number-receiver",
        "--name", "keeps-number-and-string-element-types", "--backend", "wasm"],
      { ...options, env: { ...process.env, CALCIT_BIN: binary } });
      // #2121: infer provisional collection outputs from the checked callback
      // body, without treating them as captured lexical return obligations.
      const mapperSnapshot = join(project, "contextual-map-output.cirru");
      await copyFile("calcit/add.cirru", mapperSnapshot);
      const runMapper = (...args) => execFileSync(binary, [mapperSnapshot, ...args], options);
      const mapperOperations = [];
      for (const [source, definition, target] of [
        ["calcit/test-types-inference.cirru", "test-types-inference.main/map-through-callback", "map-through-callback"],
        ["calcit/test-types-inference.cirru", "test-types-inference.main/map-through-method", "map-through-method"],
        ["crates/calcit-core/cirru/calcit-core.cirru", "calcit.core/&list:apply", "apply-list"],
      ]) {
        const data = JSON.parse(execFileSync(binary, [source, "query", "def", definition, "--format", "json"], options)).data;
        const code = structuredClone(data.code);
        code[1] = target;
        const schema = ["::", "'Fn", ["{}", ...data.schema.slice(1).filter(field => field[0] !== ":kind")]];
        mapperOperations.push(
          ["edit", "def", `app.main/${target}`, "--input-format", "json-ast", "--code", JSON.stringify(code)],
          ["edit", "schema", `app.main/${target}`, "--input-format", "json-ast", "--code", JSON.stringify(schema)],
        );
      }
      mapperOperations.push(
        ["edit", "def", "app.main/main!", "--overwrite", "--input-format", "cirru", "--code", "quote $ defn main! ()\n  , &unit"],
        ["edit", "schema", "app.main/main!", "--input-format", "cirru", "--code", "quote $ Fn (-> Unit)"],
        ["config", "set", "reload-fn", "app.main/main!"],
      );
      const mapperTransaction = JSON.stringify(mapperOperations);
      const mapperPreview = JSON.parse(runMapper("edit", "transaction", "--code", mapperTransaction, "--dry-run", "--format", "json"));
      runMapper("edit", "transaction", "--code", mapperTransaction, "--expect-revision", mapperPreview.scoped_revision, "--format", "edn");
      const mapperOriginal = await readFile(mapperSnapshot);
      runMapper("--check-only", "--all-defs");
      const mapperProof = JSON.parse(runMapper("fix", "--rule", "concrete-return-proof-v1", "--ns", "app.main", "--format", "json"));
      assert.deepEqual(mapperProof.diagnostics, []);
      const mapperStrict = JSON.parse(runMapper("fix", "--workflow", "strict", "--verify", "--format", "json"));
      assert.deepEqual(mapperStrict.diagnostics, []);
      assert.equal(mapperStrict.data.workflow.status, "passed");
      assert.deepEqual(await readFile(mapperSnapshot), mapperOriginal);
      execFileSync(process.execPath, ["scripts/run-core-tests.mjs", "--snapshot", "calcit/test-types-inference.cirru",
        "--tag", "contextual-map-output", "--backend", "native,js,wasm"],
      { ...options, env: { ...process.env, CALCIT_BIN: binary } });
      execFileSync(process.execPath, ["scripts/run-core-tests.mjs", "--snapshot", "calcit/test-types-inference.cirru",
        "--tag", "loop-empty-accumulator", "--backend", "native,js,wasm"],
      { ...options, env: { ...process.env, CALCIT_BIN: binary } });
      for (const [name, parameters, generics, types, returned, body] of [
        ["wrong-output-owner", "xs f", "'T 'U", "(:: 'List 'T) (:: 'Fn $ {} (:args $ [] 'T) (:return 'U))", "T", ".map xs $ fn (value) $ f value"],
        ["concrete-output", "xs", "'T", "(:: 'List 'T)", "T", "map xs $ fn (_value) |not-a-generic"],
        ["open-output", "xs f", "'T 'MapOutput", "(:: 'List 'T) (:: 'Fn $ {} (:args $ [] 'T) (:return 'Dynamic))", "MapOutput", "map xs $ fn (value) $ f value"],
        // An empty loop accumulator is solved from its recur transfers, not
        // borrowed from the return: a concrete or mixed member cannot be T.
        ["loop-concrete-member", "x", "'T", "'T", "T", "loop ((i 0) (acc ([]))) $ if (>= i 3) acc $ recur (inc i) (&list:append acc |x)"],
        ["loop-mixed-member", "x", "'T", "'T", "T", "loop ((i 0) (acc ([]))) $ if (>= i 3) acc $ recur (inc i) (&list:append (&list:append acc x) 1)"],
      ]) {
        const operations = JSON.stringify([
          ["edit", "def", `app.main/${name}`, "--input-format", "cirru", "--code", `quote $ defn ${name} (${parameters})\n  ${body}`],
          ["edit", "schema", `app.main/${name}`, "--input-format", "cirru", "--code",
            `quote $ :: 'Fn $ {} (:generics $ [] ${generics}) (:args $ [] ${types}) (:return $ :: 'List '${returned})`],
        ]);
        const preview = JSON.parse(runMapper("edit", "transaction", "--code", operations, "--dry-run", "--format", "json"));
        runMapper("edit", "transaction", "--code", operations, "--expect-revision", preview.scoped_revision, "--format", "edn");
        const original = await readFile(mapperSnapshot);
        for (const args of [
          ["--check-only", "--all-defs"],
          ["fix", "--rule", "concrete-return-proof-v1", "--ns", "app.main", "--def", name, "--format", "json"],
          ["fix", "--workflow", "strict", "--verify", "--format", "json"],
        ]) {
          const rejected = spawnSync(binary, [mapperSnapshot, ...args], options);
          if (rejected.error) throw rejected.error;
          assert.notEqual(rejected.status, 0, `${name}: open, concrete or unrelated outputs cannot specialize a lexical return`);
          if (args.includes("--workflow")) {
            const report = JSON.parse(rejected.stdout);
            assert.equal(report.data.workflow.status, "failed");
            assert.ok(report.diagnostics.some(diagnostic => diagnostic.code === "E_ERASED_GENERIC_RELATION"),
              `${name}: strict must emit the generic-relation diagnostic, not only list an available rule`);
          } else {
            assert.match(rejected.stdout + rejected.stderr, /E_ERASED_GENERIC_RELATION/);
          }
          assert.deepEqual(await readFile(mapperSnapshot), original);
        }
        runMapper("edit", "rm-def", `app.main/${name}`);
      }
      // An empty field of a generic struct literal is proved against the
      // declared applied argument instead of binding it to Dynamic; a field of
      // the wrong family or a concrete seed still cannot specialize the return.
      const boxOperations = JSON.stringify([
        ["edit", "def", "app.main/FieldBox", "--input-format", "cirru", "--code",
          "quote $ defstruct FieldBox ([] T S) (:items $ quote $ List T) (:seed S)"],
        ["edit", "schema", "app.main/FieldBox", "--input-format", "cirru", "--code", "quote $ :: 'StructDef"],
      ]);
      const boxPreview = JSON.parse(runMapper("edit", "transaction", "--code", boxOperations, "--dry-run", "--format", "json"));
      runMapper("edit", "transaction", "--code", boxOperations, "--expect-revision", boxPreview.scoped_revision, "--format", "edn");
      for (const [name, items, seed, accepted] of [
        ["empty-field-box", "[]", "seed", true],
        ["number-field-box", "[] 1", "seed", false],
        ["map-field-box", "{}", "seed", false],
        ["string-seed-box", "[]", "|seed", false],
      ]) {
        const operations = JSON.stringify([
          ["edit", "def", `app.main/${name}`, "--input-format", "cirru", "--code",
            `quote $ defn ${name} (seed)\n  FieldBox :items (${items}) :seed ${seed}`],
          ["edit", "schema", `app.main/${name}`, "--input-format", "cirru", "--code",
            "quote $ Fn S (-> $ app.main/FieldBox T S) (:generics T S)"],
        ]);
        const preview = JSON.parse(runMapper("edit", "transaction", "--code", operations, "--dry-run", "--format", "json"));
        runMapper("edit", "transaction", "--code", operations, "--expect-revision", preview.scoped_revision, "--format", "edn");
        const original = await readFile(mapperSnapshot);
        for (const args of [
          ["--check-only", "--all-defs"],
          ["fix", "--rule", "concrete-return-proof-v1", "--ns", "app.main", "--def", name, "--format", "json"],
          ["fix", "--workflow", "strict", "--verify", "--format", "json"],
        ]) {
          const result = spawnSync(binary, [mapperSnapshot, ...args], options);
          if (result.error) throw result.error;
          if (accepted) {
            assert.equal(result.status, 0, `${name}: ${args.join(" ")}\n${result.stdout}\n${result.stderr}`);
          } else {
            assert.notEqual(result.status, 0, `${name}: a mismatched field cannot prove the generic struct return`);
            // The single-rule preview may refuse earlier, on the field contradiction itself.
            assert.match(result.stdout + result.stderr, /E_ERASED_GENERIC_RELATION|cannot borrow a contradictory producer contract/);
          }
          assert.deepEqual(await readFile(mapperSnapshot), original);
        }
        runMapper("edit", "rm-def", `app.main/${name}`);
      }
      runMapper("edit", "rm-def", "app.main/FieldBox");
    },
    async () => {
      execFileSync(process.execPath, ["scripts/run-core-tests.mjs", "--snapshot", "calcit/test-types-inference.cirru",
        "--tag", "empty-field-struct", "--backend", "native,js,wasm"],
      { ...options, env: { ...process.env, CALCIT_BIN: binary, CALCIT_PROOF_AUDIT: "1" } });
      // #2414: result context may instantiate this invocation, but it cannot
      // erase actual inputs, callback outputs, lexical binders or alias writes.
      const factoryNs = "test-types-inference.main";
      const factoryOptions = { ...options, env: { ...process.env, CALCIT_PROOF_AUDIT: "1" } };
      const boxType = (item, seed = "String") => ["::", `'${factoryNs}/EmptyFieldBox`, `'${item}`, `'${seed}`];
      const factoryFn = (args, returned, generics = [], features = []) => ["::", "'Fn", ["{}",
        [":args", ["[]", ...args]], [":return", returned], [":generics", ["[]", ...generics]],
        [":features", ["#{}", ...features]]]];
      const factoryDef = (name, body, schema) => [
        ["edit", "def", `${factoryNs}/${name}`, "--input-format", "json-ast", "--code", JSON.stringify(body)],
        ["edit", "schema", `${factoryNs}/${name}`, "--input-format", "json-ast", "--code", JSON.stringify(schema)],
      ];
      const factoryHelpers = [
        ...factoryDef("open-field-box", ["defn", "open-field-box", ["items"],
          ["EmptyFieldBox", ":items", "items", ":seed", "|seed"]],
          factoryFn([["::", "'List", "'Dynamic"]], boxType("Dynamic"))),
        ...factoryDef("callback-field-box", ["defn", "callback-field-box", ["producer"],
          ["EmptyFieldBox", ":items", ["[]", ["producer"]], ":seed", "|seed"]],
          factoryFn([factoryFn([], "'T")], boxType("T"), ["'T"])),
        ...factoryDef("return-identity", ["defn", "return-identity", ["value"], "value"],
          factoryFn(["'T"], "'T", ["'T"])),
      ];
      const factoryNegatives = [
        ["real-dynamic", ["assert-type", ["open-field-box", ["[]", "|wrong"]], boxType("Number")]],
        ["known-store", ["assert-type", ["empty-field-box", "|seed"], boxType("Number", "Number")]],
        ["callback-result", ["assert-type", ["callback-field-box", ["fn", [], "1"]], boxType("Bool")]],
        ["existing-alias", ["let", [["box", ["empty-field-box", "|seed"]]],
          ["assert-type", "box", boxType("Number")], ["assert-type", "box", boxType("String")]]],
        ["changed-alias", ["assert-type", ["let", [["box", ["empty-field-box", "|seed"]]],
          ["set!", "box", ["open-field-box", ["[]", "|wrong"]]], "box"], boxType("Number")]],
        ["changed-literal-alias", ["assert-type", ["let", [["box", ["EmptyFieldBox", ":items", ["[]"], ":seed", "|seed"]]],
          ["set!", "box", ["open-field-box", ["[]", "|wrong"]]], "box"], boxType("Number")]],
        ["caller-binder", ["return-as-caller", "|caller"]],
      ];
      for (const [name, form] of factoryNegatives) {
        const factorySnapshot = join(project, `factory-${name}.cirru`);
        await copyFile("calcit/test-types-inference.cirru", factorySnapshot);
        const probe = `return-only-${name}-probe!`;
        const features = name.startsWith("changed-") ? [":js-ffi"] : [];
        const operations = [...factoryHelpers,
          ...factoryDef(probe, ["defn", probe, [], form, "&unit"],
            factoryFn([], "'Unit", [], features)),
          ["config", "set", "init-fn", `${factoryNs}/${probe}`],
          ["config", "set", "reload-fn", `${factoryNs}/${probe}`],
          ["config", "set", "mode", "js"],
        ];
        if (name === "caller-binder") operations.unshift(...factoryDef("return-as-caller",
          ["defn", "return-as-caller", ["value"], ["return-identity", "1"]], factoryFn(["'T"], "'T", ["'T"])));
        const runFactory = (...args) => execFileSync(binary, [factorySnapshot, ...args], factoryOptions);
        const preview = JSON.parse(runFactory("edit", "transaction", "--code", JSON.stringify(operations), "--dry-run", "--format", "json"));
        runFactory("edit", "transaction", "--code", JSON.stringify(operations), "--expect-revision", preview.scoped_revision, "--format", "json");
        const original = await readFile(factorySnapshot);
        const output = join(project, `factory-${name}-js`);
        const marker = name === "caller-binder" ? "return-as-caller" : probe;
        const code = name === "caller-binder" ? "E_ERASED_GENERIC_RELATION"
          : ["known-store", "callback-result", "existing-alias"].includes(name) ? "E_ASSERT_TYPE_MISMATCH" : "E_ASSERT_TYPE_UNPROVEN";
        const expected = name === "caller-binder" ? "" : `EmptyFieldBox<:${
          name === "existing-alias" ? "string" : name === "callback-result" ? "bool" : "number"
        }, :${name === "known-store" ? "number" : "string"}>`;
        const escapePattern = value => value.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
        // Build-error modules contain the relation without a stack/definition.
        // Match that same relation in both outputs, and attribute CLI failure
        // to its unique probe separately. The conflicting alias must fail the
        // second String assertion, not the earlier valid Number assertion.
        const diagnostic = new RegExp(`(?=[\\s\\S]*${code})(?=[\\s\\S]*${escapePattern(expected)})`);
        for (const args of [["--check-only"], ["--emit-path", output, "js"]]) {
          const rejected = spawnSync(binary, [factorySnapshot, ...args], factoryOptions);
          if (rejected.error) throw rejected.error;
          assert.notEqual(rejected.status, 0, `${name}: output context cannot invent missing input evidence`);
          assert.match(rejected.stdout + rejected.stderr, diagnostic, name);
          assert.match(rejected.stdout + rejected.stderr, new RegExp(escapePattern(`${factoryNs}/${marker}`)), name);
          assert.deepEqual(await readFile(factorySnapshot), original);
          if (args.includes("js")) await assertRejectedArtifacts(output, name, diagnostic, true);
        }
      }
      // #2121: enum payload names use their declaration namespace, including
      // recursive branches. Caller-owned generic arguments retain their identity.
      execFileSync(process.execPath, ["scripts/run-core-tests.mjs", "--snapshot", "calcit/test-enum.cirru",
        "--backend", "native,js,wasm", "--tag", "nominal-namespace"],
      { ...options, env: { ...process.env, CALCIT_BIN: binary } });
      // First-class type-definition values are not supported by WASM. Keep the
      // lexical-alias regressions alongside the shared nominal-shape replay.
      execFileSync(process.execPath, ["scripts/run-core-tests.mjs", "--snapshot", "calcit/test-enum.cirru",
        "--backend", "native,js", "--tag", "local-type-shadow"],
      { ...options, env: { ...process.env, CALCIT_BIN: binary } });
      for (const definition of ["render-short-recursive", "read-declared-payload", "unwrap-recursive-envelope", "read-caller-payload", "read-local-type", "read-local-shadow", "read-shadowed-local-type"]) {
        execFileSync(binary, ["calcit/test-enum.cirru", "fix", "--rule", "concrete-return-proof-v1",
          "--ns", "test-enum.main", "--def", definition, "--format", "edn"], options);
      }
      // A struct defined inside a function has no source declaration; its let
      // binding is its identity. Another same-shaped definition stays distinct.
      execFileSync(binary, ["calcit/test-enum.cirru", "fix", "--rule", "callable-contract-proof-v1",
        "--ns", "test-enum.main", "--def", "read-runtime-local-type", "--format", "edn"], options);
      const recursiveSnapshot = join(project, "recursive-nominal.cirru");
      await copyFile("calcit/add.cirru", recursiveSnapshot);
      const runRecursive = (...args) => execFileSync(binary, [recursiveSnapshot, ...args], options);
      runRecursive("query", "config", "--format", "edn");
      runRecursive("query", "def", "app.main/main!", "--format", "edn");
      const recursiveOperations = [
        ["edit", "add-ns", "app.declared"],
        ["edit", "add-import", "app.main", "--input-format", "cirru", "--code", "quote $ app.declared :as declared"],
        ["edit", "def", "app.declared/Payload", "--input-format", "cirru", "--code", "quote $ defstruct Payload (:value Number)"],
        ["edit", "def", "app.main/Payload", "--input-format", "cirru", "--code", "quote $ defstruct Payload (:value Number)"],
        ["edit", "def", "app.declared/Envelope", "--input-format", "cirru", "--code", "quote $ defenum Envelope (:record Payload)"],
        ["edit", "def", "app.main/main!", "--overwrite", "--input-format", "cirru", "--code",
          "quote $ defn main! ()\n  declared/Envelope :record $ Payload :value 7"],
        ["edit", "schema", "app.main/main!", "--input-format", "cirru", "--code",
          "quote $ Fn (-> app.declared/Envelope)"],
        ["config", "set", "reload-fn", "app.main/main!"],
      ];
      const recursiveCode = JSON.stringify(recursiveOperations);
      const recursivePreview = JSON.parse(runRecursive("edit", "transaction", "--code", recursiveCode, "--dry-run", "--format", "json"));
      runRecursive("edit", "transaction", "--code", recursiveCode, "--expect-revision", recursivePreview.scoped_revision, "--format", "edn");
      const recursiveOriginal = await readFile(recursiveSnapshot);
      const recursiveNominalOutput = join(project, "recursive-nominal-js");
      for (const args of [
        ["--check-only", "--all-defs"],
        ["fix", "--rule", "concrete-return-proof-v1", "--ns", "app.main", "--def", "main!", "--format", "edn"],
        ["fix", "--workflow", "strict", "--verify", "--format", "edn"],
        [],
        ["--emit-path", recursiveNominalOutput, "js"],
      ]) {
        const result = spawnSync(binary, [recursiveSnapshot, ...args], options);
        if (result.error) throw result.error;
        assert.equal(result.status, 1, `same-spelled caller type must remain distinct: ${args.join(" ")}\n${result.stdout}\n${result.stderr}`);
        assert.match(result.stdout + result.stderr, /app\.declared\/Payload/);
        assert.deepEqual(await readFile(recursiveSnapshot), recursiveOriginal);
      }
      await assertRejectedArtifacts(recursiveNominalOutput, "same-spelled enum payload type", /app\.declared\/Payload/, true);
      // A same-named value parameter must neither erase the captured type alias
      // nor let an assertion accept a different declaration with the same fields.
      for (const typeName of ["'Payload", "Payload"]) {
        runRecursive("query", "def", "app.main/main!", "--format", "edn");
        const operations = [
          ["edit", "def", "app.main/main!", "--overwrite", "--input-format", "cirru", "--code",
            `quote $ defn main! ()\n  let\n      Payload declared/Payload\n      read $ fn (Payload)\n        hint-fn $ {} (:args $ [] 'String) (:return 'Unit)\n        let\n            record $ app.main/Payload :value 7\n          assert-type record ${typeName}\n          , &unit\n    read |caller`],
          ["edit", "schema", "app.main/main!", "--input-format", "cirru", "--code",
            "quote $ Fn (-> Unit)"],
        ];
        const code = JSON.stringify(operations);
        const preview = JSON.parse(runRecursive("edit", "transaction", "--code", code, "--dry-run", "--format", "json"));
        runRecursive("edit", "transaction", "--code", code, "--expect-revision", preview.scoped_revision, "--format", "edn");
        const original = await readFile(recursiveSnapshot);
        const output = join(project, `shadowed-assertion-${typeName.startsWith("'") ? "quoted" : "unquoted"}-js`);
        for (const args of [
          ["--check-only", "--all-defs"],
          ["fix", "--rule", "concrete-return-proof-v1", "--ns", "app.main", "--def", "main!", "--format", "edn"],
          ["fix", "--workflow", "strict", "--verify", "--format", "edn"],
          [], ["--emit-path", output, "js"],
        ]) {
          const result = spawnSync(binary, [recursiveSnapshot, ...args], options);
          if (result.error) throw result.error;
          const details = `${result.stdout}\n${result.stderr}`;
          assert.equal(result.status, 1, `shadowed ${typeName}: ${args.join(" ")}\n${details}`);
          assert.match(details, /E_ASSERT_TYPE_MISMATCH/);
          assert.match(details, /app\.main\/main!/);
          assert.deepEqual(await readFile(recursiveSnapshot), original);
        }
        await assertRejectedArtifacts(output, `shadowed ${typeName}`, /E_ASSERT_TYPE_MISMATCH/, true);
      }
      {
        runRecursive("query", "def", "app.main/main!", "--format", "edn");
        const operations = [
          ["edit", "def", "app.main/main!", "--overwrite", "--input-format", "cirru", "--code",
            "quote $ defn main! () $ let\n    Payload $ defstruct LocalPayload $ :value Number\n    Other $ defstruct LocalPayload $ :value Number\n    read $ fn (record)\n      hint-fn $ Fn Payload (-> Number)\n      :value record\n  read $ Other :value 7"],
          ["edit", "schema", "app.main/main!", "--input-format", "cirru", "--code",
            "quote $ Fn (-> Number)"],
        ];
        const code = JSON.stringify(operations);
        const preview = JSON.parse(runRecursive("edit", "transaction", "--code", code, "--dry-run", "--format", "json"));
        runRecursive("edit", "transaction", "--code", code, "--expect-revision", preview.scoped_revision, "--format", "edn");
        const original = await readFile(recursiveSnapshot);
        for (const args of [
          ["fix", "--rule", "callable-contract-proof-v1", "--ns", "app.main", "--def", "main!", "--format", "edn"],
          ["fix", "--workflow", "strict", "--verify", "--format", "edn"],
        ]) {
          const result = spawnSync(binary, [recursiveSnapshot, ...args], options);
          if (result.error) throw result.error;
          const details = `${result.stdout}\n${result.stderr}`;
          assert.equal(result.status, 1, `distinct local struct definitions: ${args.join(" ")}\n${details}`);
          assert.match(details, /E_CALL_ARGUMENT_UNPROVEN/);
          assert.match(details, /app\.main\/main!/);
          assert.deepEqual(await readFile(recursiveSnapshot), original);
        }
      }
      // #2213: a resolved trait call checks its method contract even when its
      // result is discarded. The builtin's transport schema is not that contract.
      execFileSync(process.execPath, ["scripts/run-core-tests.mjs", "--snapshot", "calcit/test-types-inference.cirru",
        "--target", "test-types-inference.main/slice-with-contract",
        "--target", "test-types-inference.main/option-recur-sum",
        "--target", "test-types-inference.main/option-recursive-count",
        "--backend", "native,js,wasm"], { ...options, env: { ...process.env, CALCIT_BIN: binary } });
      const sliceSnapshot = join(project, "sliceable-input.cirru");
      const runSlice = (...args) => execFileSync(binary, [sliceSnapshot, ...args], options);
      for (const [label, expression] of [
        ["bare-number", "slice |abcd 0 2"],
        ["wrong-option", "slice |abcd 0 (Option :some |bad)"],
        ["wrong-method-option", ".slice |abcd 0 (Option :some |bad)"],
        ["wrong-trait-option", "&trait-call Sliceable :slice |abcd 0 (Option :some |bad)"],
        ["missing-trait-start", "&trait-call Sliceable :slice |abcd"],
        ["extra-trait-end", "&trait-call Sliceable :slice |abcd 0 (Option :some 2) 3"],
        ["wrong-function-reference", "let ((forward slice)) (forward |abcd 0 (Option :some |bad))"],
      ]) {
        await copyFile("calcit/add.cirru", sliceSnapshot);
        runSlice("query", "config", "--format", "edn");
        runSlice("query", "def", "app.main/main!", "--format", "edn");
        const operations = [
          ["edit", "def", "app.main/main!", "--overwrite", "--input-format", "cirru", "--code",
            `quote $ defn main! ()\n  ${expression}\n  , &unit`],
          ["edit", "schema", "app.main/main!", "--input-format", "cirru", "--code",
            "quote $ Fn (-> Unit)"],
          ["config", "set", "reload-fn", "app.main/main!"],
        ];
        const code = JSON.stringify(operations);
        const preview = JSON.parse(runSlice("edit", "transaction", "--code", code, "--dry-run", "--format", "json"));
        runSlice("edit", "transaction", "--code", code, "--expect-revision", preview.scoped_revision, "--format", "edn");
        const original = await readFile(sliceSnapshot);
        const output = join(project, `sliceable-${label}-js`);
        const diagnosticPattern = label === "missing-trait-start" || label === "extra-trait-end"
          ? /E_TRAIT_CALL_ARITY|&trait-call method expects .*arguments/
          : /E_CALL_ARGUMENT_(?:MISMATCH|UNPROVEN)|E_(?:LOCAL_FN|FN|PROC|METHOD)_ARG_TYPE_MISMATCH/;
        for (const args of [
          ["--check-only", "--all-defs"],
          ["fix", "--rule", "concrete-return-proof-v1", "--ns", "app.main", "--def", "main!", "--format", "json"],
          ["fix", "--workflow", "strict", "--verify", "--format", "json"],
          [],
          ["--emit-path", output, "js"],
        ]) {
          const rejected = spawnSync(binary, [sliceSnapshot, ...args], options);
          if (rejected.error) throw rejected.error;
          const diagnostic = rejected.stdout + rejected.stderr;
          assert.equal(rejected.status, 1, `${label}: ${args.join(" ")}\n${diagnostic}`);
          assert.match(diagnostic, diagnosticPattern);
          assert.match(diagnostic, /app\.main\/main!/);
          assert.deepEqual(await readFile(sliceSnapshot), original);
        }
        await assertRejectedArtifacts(output, label, diagnosticPattern, true);
      }
    },
    async () => {
      // #2190: an inner quantifier is not an outer capture with the same spelling.
      // Successful identities/captures live in definition :tests; use this existing
      // rejection harness to verify all compiler entrances and unchanged source.
      const binderSnapshot = join(project, "lexical-binder.cirru");
      const runBinder = (...args) => execFileSync(binary, [binderSnapshot, ...args], options);
      for (const [inner, bodyHint, nestedCapture, codeEntryGeneric, viaMacro] of [
        ["T", false], ["U", false], ["T", true], ["U", true], ["T", false, true], ["U", false, true],
        // Renaming the outer contract does not turn an inner owner into a capture.
        ["T", true, false, "C"], ["U", true, false, "C"], ["T", true, true, "C"], ["U", true, true, "C"],
        // A macro template declaring the quantifier still returns the caller's
        // argument; reject it at that argument rather than the template head.
        ["T", false, false, undefined, true], ["U", false, false, undefined, true],
        ["T", true, false, undefined, true], ["U", true, false, "C", true],
      ]) {
        await copyFile("calcit/add.cirru", binderSnapshot);
        runBinder("query", "config", "--format", "edn");
        runBinder("query", "def", "app.main/main!", "--format", "edn");
        const contract = "{} (:args $ [] 'T) (:return 'Number) (:generics $ [] 'T)";
        const returned = nestedCapture
          ? `        let\n            capture $ fn ()\n              hint-fn $ {} (:args $ []) (:return '${inner})\n              , value\n          capture`
          : "        , value";
        const callback = viaMacro
          ? "make-callback value"
          : `fn (other)\n        hint-fn $ {}\n          :args $ [] '${inner}\n          :return '${inner}\n          :generics $ [] '${inner}\n${returned}`;
        const operations = [
          ...(viaMacro ? [["edit", "def", "app.main/make-callback", "--input-format", "cirru", "--code",
            `quote $ defmacro make-callback (captured)\n  quasiquote $ fn (other)\n    hint-fn $ {} (:args $ [] '${inner}) (:return '${inner}) (:generics $ [] '${inner})\n    , ~captured`]] : []),
          ["edit", "def", "app.main/producer", "--input-format", "cirru", "--code",
            `quote $ defn producer (value)\n${bodyHint ? `  hint-fn $ ${contract}\n` : ""}  let\n      callback $ ${callback}\n    &+ (callback 1) 1`],
          ["edit", "def", "app.main/main!", "--overwrite", "--input-format", "cirru", "--code",
            "quote $ defn main! () (producer |outer)"],
          ["edit", "schema", "app.main/main!", "--input-format", "cirru", "--code",
            "quote $ Fn (-> Number)"],
          ["config", "set", "reload-fn", "app.main/main!"],
        ];
        if (!bodyHint || codeEntryGeneric) {
          const owner = codeEntryGeneric ?? "T";
          operations.push(["edit", "schema", "app.main/producer", "--input-format", "cirru", "--code",
            `quote $ :: 'Fn $ {} (:args $ [] '${owner}) (:return 'Number) (:generics $ [] '${owner})`]);
        }
        const code = JSON.stringify(operations);
        const preview = JSON.parse(runBinder("edit", "transaction", "--code", code, "--dry-run", "--format", "json"));
        runBinder("edit", "transaction", "--code", code, "--expect-revision", preview.scoped_revision, "--format", "edn");
        const references = JSON.parse(runBinder("query", "search", "value", "--exact", "--filter", "app.main/producer", "--format", "json"));
        const returnLeaves = references.data.definitions[0].matches.filter(match => match.node_kind === "leaf");
        assert.equal(returnLeaves.length, 1, "select the unique return occurrence, not the parameter's call-shaped search match");
        const sourcePath = returnLeaves[0].path;
        const sourceCoord = sourcePath.slice("code@".length).split(".").map(Number);
        const original = await readFile(binderSnapshot);
        const generated = join(project, `lexical-binder-${inner}-${bodyHint}-${!!nestedCapture}-${codeEntryGeneric ?? "body"}-${!!viaMacro}-js`);
        for (const args of [
          ["fix", "--rule", "concrete-return-proof-v1", "--ns", "app.main", "--def", "producer", "--format", "json"],
          ["fix", "--workflow", "strict", "--verify", "--format", "json"],
          ["--check-only", "--all-defs"],
          [],
          ["--emit-path", generated, "js"],
        ]) {
          const rejected = spawnSync(binary, [binderSnapshot, ...args], options);
          if (rejected.error) throw rejected.error;
          const details = `${rejected.stdout}\n${rejected.stderr}`;
          assert.equal(rejected.status, 1, `lexical ${inner}: ${args.join(" ")}\n${details}`);
          assert.match(details, /E_ERASED_GENERIC_RELATION/);
          assert.doesNotMatch(details, /#lexical:|#call-type:/, "internal binder identities must not leak");
          if (args.includes("--workflow")) {
            const diagnostics = JSON.parse(rejected.stdout).diagnostics.filter(item => item.code === "E_ERASED_GENERIC_RELATION");
            assert.ok(diagnostics.length > 0);
            for (const diagnostic of diagnostics) {
              assert.deepEqual(diagnostic.location, { ns: "app.main", def: "producer", coord: sourceCoord },
                "the rejection belongs to the captured return expression, not the caller or macro head");
            }
          }
          assert.deepEqual(await readFile(binderSnapshot), original);
        }
        await assertRejectedArtifacts(generated, `lexical ${inner}`, /E_ERASED_GENERIC_RELATION/, true);
      }
      // A universal return is not an inference variable for concrete/open producers.
      // Keep the direct Map-hint and nested callback entrances in the same harness.
      const returnCases = [
        ["direct-number", "T", false, ", 1", "'T", false, /E_ERASED_GENERIC_RELATION/],
        ["nested-number", "U", true, ", 1", "'U", false, /E_ERASED_GENERIC_RELATION/],
        ["direct-list", "U", false, "[] 1", "(:: 'List 'U)", false, /E_ERASED_GENERIC_RELATION/],
        ["nested-mixed-branch", "T", true, "if (&= value value) 1 value", "'T", false, /E_FN_RETURN_UNPROVEN/],
        ["nested-open-payload", "T", true, ", raw", "'T", true, /E_ERASED_GENERIC_RELATION/],
        ["direct-missing-input", "T", false, ", value", "'T", false, /E_FN_RETURN_UNPROVEN/, false],
      ].map(([label, inner, nested, returned, returnType, extra, diagnostic, declaredArgs = true]) => {
        const contract = `hint-fn $ {} ${declaredArgs ? `(:args $ [] '${inner}${extra ? " 'Dynamic" : ""}) ` : ""}(:return ${returnType}) (:generics $ [] '${inner})`;
        const source = nested
          ? `defn producer (input)\n  let\n      callback $ fn (value${extra ? " raw" : ""})\n        ${contract}\n        ${returned}\n    callback input${extra ? " 1" : ""}\n    , &unit`
          : `defn producer (value)\n  ${contract}\n  ${returned}`;
        return { label, source, diagnostic, schema: nested ? "quote $ Fn String (-> Unit)" : null };
      });
      const sliceableUnit = "quote $ Fn T (-> Unit) (:generics T) (:where $ T Sliceable)";
      const plainUnit = "quote $ Fn String (-> Unit)";
      const boundedCases = [
        {
          label: "empty-requires-caller-capability", diagnostic: /E_DYNAMIC_METHOD_DISPATCH/,
          schema: "quote $ Fn T (-> T) (:generics T)",
          source: "defn producer (value)\n  .empty value",
        },
        {
          label: "empty-cannot-manufacture-receiver-identity", diagnostic: /E_ERASED_GENERIC_RELATION/,
          schema: "quote $ Fn T (-> T) (:generics T) (:where $ T Emptyable)",
          source: "defn producer (value)\n  empty $ [] 1",
        },
        {
          label: "shortcut-cannot-specialize-caller", diagnostic: /E_FN_RETURN_UNPROVEN/,
          schema: "quote $ Fn T (-> $ Option T) (:generics T)",
          source: "defn producer (value)\n  foldr-shortcut ([] value) (Option :none) (Option :none) $ fn (_acc item)\n    hint-fn $ {} (:args $ [] (:: 'Option 'T) 'T) (:return 'AnyEnum)\n    :: true $ Option :some 1",
        },
        {
          label: "bound-missing-impl", diagnostic: /E_GENERIC_WHERE_BOUND_MISMATCH/, schema: plainUnit, returnProof: false,
          source: "defn producer (input)\n  let\n      transform $ fn (value)\n        hint-fn $ {} (:args $ [] 'T) (:return 'T) (:generics $ [] 'T) (:where $ {} ('T Sliceable))\n        , value\n    transform 1\n    , &unit",
        },
        ...["T", "U"].map(inner => ({
          label: `bound-captured-${inner}`, diagnostic: /E_ERASED_GENERIC_RELATION/, schema: sliceableUnit,
          source: `defn producer (value)\n  let\n      transform $ fn (other)\n        hint-fn $ {} (:args $ [] '${inner}) (:return '${inner}) (:generics $ [] '${inner}) (:where $ {} ('${inner} Sliceable))\n        , value\n    transform |other\n    , &unit`,
        })),
        {
          // A sibling binder satisfying the same trait is still not the returned binder.
          label: "bound-sibling-same-trait", diagnostic: /E_ERASED_GENERIC_RELATION/, schema: plainUnit,
          source: "defn producer (value)\n  let\n      pick $ fn (a b)\n        hint-fn $ {} (:args $ [] 'A 'B) (:return 'A) (:generics $ [] 'A 'B) (:where $ {} ('A ToString) ('B ToString))\n        , b\n    pick value 1\n    , &unit",
        },
        {
          label: "bound-shadow-not-inherited", diagnostic: /E_DYNAMIC_METHOD_DISPATCH/, schema: sliceableUnit,
          source: "defn producer (value)\n  let\n      transform $ fn (other)\n        hint-fn $ {} (:args $ [] 'T) (:return 'T) (:generics $ [] 'T)\n        .slice other 0 (Option :some 1)\n    transform value\n    , &unit",
        },
        {
          label: "bound-hof-missing-caller-capability", diagnostic: /E_FN_ARG_TYPE_MISMATCH/,
          strictDiagnostic: /E_CALL_ARGUMENT_MISMATCH/, returnProof: false,
          schema: "quote $ Fn C (-> Unit) (:generics C)",
          source: "defn producer (value)\n  map ([] value) $ fn (item)\n    hint-fn $ {} (:args $ [] 'T) (:return 'T) (:generics $ [] 'T) (:where $ {} ('T Sliceable))\n    , item\n  , &unit",
        },
        {
          label: "bound-missing-second-capability", diagnostic: /E_GENERIC_WHERE_BOUND_MISMATCH/, returnProof: false,
          schema: "quote $ Fn T (-> Unit) (:generics T) (:where $ T Debug)",
          source: "defn producer (value)\n  let\n      transform $ fn (other)\n        hint-fn $ {} (:args $ [] 'U) (:return 'U) (:generics $ [] 'U) (:where $ {} ('U $ [] Sliceable Debug))\n        , other\n    transform value\n    , &unit",
        },
        {
          label: "bound-explicit-call-needs-evidence", diagnostic: /E_UNPROVEN_TRAIT_CALL/,
          schema: "quote $ Fn T (-> Unit) (:generics T)",
          source: "defn producer (value)\n  &trait-call Sliceable :slice value 0 (Option :some 1)\n  , &unit",
        },
        // #2187: a kind guard on `x: T` narrows the input without instantiating
        // T, so a new payload of the guarded kind cannot prove the generic result.
        ...[
          ["kind-guard-list-payload", "[] |wrong"],
          ["kind-guard-let-payload", "let ((y $ [] |wrong)) y"],
          ["kind-guard-map-payload", "{} $ :a 1"],
        ].map(([label, payload]) => ({
          label, diagnostic: /E_ERASED_GENERIC_RELATION|E_FN_RETURN_UNPROVEN/,
          schema: "quote $ Fn T (-> T) (:generics T)",
          source: `defn producer (x)\n  if (${label.includes("map") ? "map?" : "list?"} x)\n    ${payload}\n    , x`,
        })),
        {
          // A guard on a captured outer value cannot prove an inner binder spelled the same.
          label: "kind-guard-captured-outer-binder", diagnostic: /E_ERASED_GENERIC_RELATION/,
          schema: "quote $ Fn T (-> Unit) (:generics T)",
          source: "defn producer (value)\n  let\n      callback $ fn ()\n        hint-fn $ {} (:args $ []) (:return 'T) (:generics $ [] 'T)\n        if (list? value) value $ raise |no\n    callback\n    , &unit",
        },
        {
          // The old runtime rejection of a receiver without slice capabilities.
          label: "rest-requires-sliceable-countable", diagnostic: /E_GENERIC_WHERE_BOUND_MISMATCH/, schema: plainUnit, returnProof: false,
          source: "defn producer (value)\n  rest 1\n  , &unit",
        },
        {
          label: "bound-capture-cannot-invent-capability", diagnostic: /E_DYNAMIC_METHOD_DISPATCH/,
          schema: "quote $ Fn T (-> Unit) (:generics T)",
          source: "defn producer (value)\n  let\n      transform $ fn ()\n        hint-fn $ {} (:args $ []) (:return 'T) (:where $ {} ('T Sliceable))\n        .slice value 0 (Option :some 1)\n    transform\n    , &unit",
        },
      ];
      for (const { label, source, diagnostic, strictDiagnostic = diagnostic, schema, returnProof = true } of [...returnCases, ...boundedCases]) {
        await copyFile("calcit/add.cirru", binderSnapshot);
        const operations = [
          ["edit", "def", "app.main/producer", "--input-format", "cirru", "--code", `quote $ ${source}`],
          ["edit", "def", "app.main/main!", "--overwrite", "--input-format", "cirru", "--code",
            "quote $ defn main! ()\n  producer |outer\n  , &unit"],
          ["edit", "schema", "app.main/main!", "--input-format", "cirru", "--code",
            "quote $ Fn (-> Unit)"],
          ["config", "set", "reload-fn", "app.main/main!"],
        ];
        if (schema) operations.push(["edit", "schema", "app.main/producer", "--input-format", "cirru", "--code", schema]);
        const code = JSON.stringify(operations);
        const preview = JSON.parse(runBinder("edit", "transaction", "--code", code, "--dry-run", "--format", "json"));
        runBinder("edit", "transaction", "--code", code, "--expect-revision", preview.scoped_revision, "--format", "edn");
        const original = await readFile(binderSnapshot);
        const generated = join(project, `lexical-concrete-${label}-js`);
        for (const args of [
          ...(returnProof ? [["fix", "--rule", "concrete-return-proof-v1", "--ns", "app.main", "--def", "producer", "--format", "json"]] : []),
          ["fix", "--workflow", "strict", "--verify", "--format", "json"],
          ["--check-only", "--all-defs"], [], ["--emit-path", generated, "js"],
        ]) {
          const rejected = spawnSync(binary, [binderSnapshot, ...args], options);
          if (rejected.error) throw rejected.error;
          const details = `${rejected.stdout}\n${rejected.stderr}`;
          assert.equal(rejected.status, 1, `${label}: ${args.join(" ")}\n${details}`);
          assert.match(details, args.includes("--workflow") ? strictDiagnostic : diagnostic, `${label}: ${args.join(" ")}`);
          assert.doesNotMatch(details, /#lexical:|#call-type:/);
          if (args.includes("--workflow")) {
            const diagnostics = JSON.parse(rejected.stdout).diagnostics.filter(item => strictDiagnostic.test(item.code));
            assert.ok(diagnostics.some(item => item.location?.ns === "app.main" && item.location?.def === "producer"),
              `${label}: attribute the rejection to its source definition rather than main: ${JSON.stringify(JSON.parse(rejected.stdout).diagnostics)}`);
          }
          assert.deepEqual(await readFile(binderSnapshot), original);
        }
        await assertRejectedArtifacts(generated, label, diagnostic, true);
      }
      execFileSync(process.execPath, ["scripts/run-core-tests.mjs", "--snapshot", "calcit/test-types-inference.cirru",
        "--tag", "lexical-binder", "--backend", "native,js"], { ...options, stdio: "inherit" });
      // Caller-owned bounds retain qualified capabilities. Attached prototypes
      // retain nominal method inputs without weakening the identity relation.
      const traitSnapshot = "calcit/test-traits.cirru";
      const traitSource = await readFile(traitSnapshot);
      for (const target of ["test-traits.main/describe-greeting", "test-traits.main/test-deftrait",
        "test-traits.main/test-debug-trait", "test-traits.main/test-impl-precedence-order",
        "test-traits.main/GreetingImpl", "test-traits.main/LabeledImpl", "test-traits.struct-left/read-origin-point"]) {
        const [namespace, name] = target.split("/");
        const traitProof = JSON.parse(execFileSync(binary, [traitSnapshot, "fix", "--rule", "concrete-return-proof-v1",
          "--ns", namespace, "--def", name, "--format", "json"], options));
        assert.deepEqual(traitProof.diagnostics, [], `${name}: retain declared capabilities and nominal method inputs`);
        assert.equal(traitProof.data.filters.namespace, namespace);
        assert.equal(traitProof.data.filters.definition, name);
        assert.equal(traitProof.data.changed, false);
      }
      const traitReceiver = JSON.parse(execFileSync(binary, [traitSnapshot, "query", "type-at",
        "test-traits.main/describe-greeting", "--path", "code@3.1.0", "--format", "json"], options)).data;
      assert.equal(traitReceiver.inferred_type, "T", "capabilities do not replace caller identity");
      for (const name of [".greeting", ".label"]) {
        const method = traitReceiver.static_methods.find(method => method.name === name);
        assert.equal(method?.status, "proven", `${name}: retain the declared qualified capability`);
        assert.equal(method.return_type, "string");
      }
      assert.deepEqual(await readFile(traitSnapshot), traitSource);
      // Local patterns and generic family checks do not prove concrete fields.
      const originSnapshot = join(project, "struct-origin-controls.cirru");
      await copyFile(traitSnapshot, originSnapshot);
      const runOrigin = (...args) => execFileSync(binary, [originSnapshot, ...args], options);
      const originCases = [
        ["local-pattern", ["let", [["Pattern", ["defstruct", "Point", [":x", "'Number"]]]],
          ["if", ["&struct:matches?", "value", "Pattern"], ["&+", [":x", "value"], "1"], "0"]]],
        ["generic-pattern", ["if", ["&struct:matches?", "value", "test-traits.struct-left/GenericBox"],
          ["&+", [":value", "value"], "1"], "0"]],
      ];
      const originOperations = originCases.flatMap(([name, body]) => [
        ["edit", "def", `test-traits.main/unproven-${name}`, "--input-format", "json-ast", "--code",
          JSON.stringify(["defn", `unproven-${name}`, ["value"], body])],
        ["edit", "schema", `test-traits.main/unproven-${name}`, "--input-format", "cirru", "--code",
          "quote $ Fn AnyStruct (-> Number) (:open :reflect)"],
      ]);
      const originMutation = JSON.stringify(originOperations);
      const originPreview = JSON.parse(runOrigin("edit", "transaction", "--code", originMutation, "--dry-run", "--format", "json"));
      runOrigin("edit", "transaction", "--code", originMutation, "--expect-revision", originPreview.scoped_revision, "--format", "edn");
      const originSource = await readFile(originSnapshot);
      for (const [name] of originCases) {
        const rejected = spawnSync(binary, [originSnapshot, "fix", "--rule", "callable-contract-proof-v1",
          "--ns", "test-traits.main", "--def", `unproven-${name}`, "--format", "json"], options);
        if (rejected.error) throw rejected.error;
        const details = `${rejected.stdout}\n${rejected.stderr}`;
        assert.equal(rejected.status, 1, `${name}: a shape/family guard cannot invent Number fields\n${details}`);
        if (rejected.stdout.trim()) {
          assert.ok(JSON.parse(rejected.stdout).diagnostics.some(diagnostic => diagnostic.code === "E_CALL_ARGUMENT_UNPROVEN"
            && diagnostic.definition === `test-traits.main/unproven-${name}`));
        } else {
          assert.match(rejected.stderr, /E_CALL_ARGUMENT_UNPROVEN.*call to `\(&proc &\+\)`.*expected `:number`, got `dynamic`/);
        }
        assert.deepEqual(await readFile(originSnapshot), originSource);
      }
      assert.deepEqual(await readFile(traitSnapshot), traitSource);
      const descriptorProof = JSON.parse(execFileSync(binary, [traitSnapshot, "fix", "--rule", "concrete-return-proof-v1",
        "--ns", "test-traits.main", "--def", "retain-trait-metadata", "--format", "json"], options));
      assert.deepEqual(descriptorProof.diagnostics, [], "metadata storage/transport does not require instance capabilities");
      const descriptorType = JSON.parse(execFileSync(binary, [traitSnapshot, "query", "type-at",
        "test-traits.main/retain-trait-metadata", "--path", "code@3.2", "--format", "json"], options));
      assert.deepEqual(descriptorType.diagnostics, []);
      assert.equal(descriptorType.data.inferred_type, "Trait");
      assert.deepEqual(
        (descriptorType.data.static_methods ?? []).map(method => method.name).sort(),
        [".debug", ".eq?", ".hash"],
        "descriptors advertise only core definition methods and do not advertise instance methods",
      );
      assert.deepEqual(await readFile(traitSnapshot), traitSource);
      const descriptorSnapshot = join(project, "trait-descriptor.cirru");
      const descriptorDiagnostic = /E_GENERIC_WHERE_BOUND_MISMATCH|E_FN_ARG_TYPE_MISMATCH|E_CALL_ARGUMENT_MISMATCH|E_CALL_ARGUMENT_UNPROVEN|unknown method `\.greeting`/;
      for (const [label, expression, result] of [
        ["direct", "describe Greeting", "'String"],
        ["local-alias", "let ((descriptor Greeting)) (describe descriptor)", "'String"],
        ["imported-alias", "describe metadata/GreetingAlias", "'String"],
        ["identity", "describe $ identity Greeting", "'String"],
        ["callback", "map ([] Greeting) $ fn (value)\n    describe value", "(:: 'List 'String)"],
        ["method", ".greeting Greeting", "'String"],
      ]) {
        await copyFile("calcit/add.cirru", descriptorSnapshot);
        const runDescriptor = (...args) => execFileSync(binary, [descriptorSnapshot, ...args], options);
        const traitNamespace = label === "imported-alias" ? "app.contracts" : "app.main";
        const operations = [
          ...(label === "imported-alias" ? [["edit", "add-ns", traitNamespace]] : []),
          ["edit", "def", `${traitNamespace}/Greeting`, "--input-format", "cirru", "--code",
            `quote $ deftrait Greeting $ .greeting $ :: 'Fn $ {} (:args $ [] 'Self) (:return 'String)`],
          ["edit", "schema", `${traitNamespace}/Greeting`, "--input-format", "cirru", "--code", "quote 'Trait"],
          ["edit", "def", "app.main/describe", "--input-format", "cirru", "--code", "quote $ defn describe (value)\n  value .greeting"],
          ["edit", "schema", "app.main/describe", "--input-format", "cirru", "--code",
            "quote $ Fn T (-> String) (:generics T) (:where $ T Greeting)"],
          ["edit", "def", "app.main/main!", "--overwrite", "--input-format", "cirru", "--code", `quote $ defn main! ()\n  ${expression}`],
          ["edit", "schema", "app.main/main!", "--input-format", "cirru", "--code", `quote $ :: 'Fn $ {} (:args $ []) (:return ${result})`],
          ["config", "set", "reload-fn", "app.main/main!"],
        ];
        if (label === "imported-alias") operations.push(
          ["edit", "add-import", "app.main", "--input-format", "cirru", "--code", "quote $ app.contracts :refer $ Greeting"],
          ["edit", "add-ns", "app.descriptors"],
          ["edit", "def", "app.descriptors/GreetingAlias", "--input-format", "cirru", "--code", "quote $ def GreetingAlias app.contracts/Greeting"],
          ["edit", "schema", "app.descriptors/GreetingAlias", "--input-format", "cirru", "--code", "quote 'Trait"],
          ["edit", "add-import", "app.main", "--input-format", "cirru", "--code", "quote $ app.descriptors :as metadata"],
        );
        const code = JSON.stringify(operations);
        const preview = JSON.parse(runDescriptor("edit", "transaction", "--code", code, "--dry-run", "--format", "json"));
        runDescriptor("edit", "transaction", "--code", code, "--expect-revision", preview.scoped_revision, "--format", "edn");
        const source = await readFile(descriptorSnapshot);
        const output = join(project, `descriptor-${label}-js`);
        for (const args of [
          ["--check-only", "--all-defs"],
          ["fix", "--rule", "concrete-return-proof-v1", "--ns", "app.main", "--def", "main!", "--format", "edn"],
          ["fix", "--workflow", "strict", "--verify", "--format", "edn"], [], ["--emit-path", output, "js"],
        ]) {
          const rejected = spawnSync(binary, [descriptorSnapshot, ...args], options);
          if (rejected.error) throw rejected.error;
          const details = `${rejected.stdout}\n${rejected.stderr}`;
          assert.equal(rejected.status, 1, `${label}: reject metadata before runtime: ${args.join(" ")}\n${details}`);
          assert.match(details, descriptorDiagnostic);
          assert.match(details, /app\.main\/main!/);
          assert.doesNotMatch(details, /cannot resolve impls|#lexical:|#call-type:/);
          assert.deepEqual(await readFile(descriptorSnapshot), source);
        }
        await assertRejectedArtifacts(output, `trait descriptor ${label}`, descriptorDiagnostic, true);
      }
      // Runtime replay alone cannot catch a false rejection in the independent
      // audit. In particular, a bounded mapper's quantified output must first be
      // instantiated from its receiver, not escape as its callback-local binder.
      const boundedSnapshot = "calcit/test-types-inference.cirru";
      const boundedSource = await readFile(boundedSnapshot);
      const boundedDefinitions = ["bounded-identity", "bounded-slice", "bounded-forward", "bounded-local-map",
        "bounded-multiple", "bounded-shadow-capture", "bounded-map",
        "renamed-option-payload", "renamed-captured-option-payload", "renamed-inherited-count",
        "same-named-inherited-count", "crossed-binder-first", "inherited-rest-binders", "renamed-inherited-empty"];
      const boundedOperations = [];
      for (const definition of boundedDefinitions) {
        const proof = JSON.parse(execFileSync(binary, [boundedSnapshot, "fix", "--rule", "concrete-return-proof-v1",
          "--ns", "test-types-inference.main", "--def", definition, "--format", "json"], options));
        assert.deepEqual(proof.diagnostics, [], `${definition}: retain bounded identity in independent proof`);
        assert.equal(proof.data.changed, false);
        assert.deepEqual(await readFile(boundedSnapshot), boundedSource);
        const source = JSON.parse(execFileSync(binary, [boundedSnapshot, "query", "def",
          `test-types-inference.main/${definition}`, "--format", "json"], options)).data;
        assert.equal(source.schema.find(field => Array.isArray(field) && field[0] === ":kind")?.[1], ":fn");
        // Query exposes normalized callable data; edit requires its canonical
        // wrapper, with the kind represented once rather than repeated inside.
        const schema = ["::", ":fn", ["{}", ...source.schema.slice(1).filter(field => field[0] !== ":kind")]];
        boundedOperations.push(
          ["edit", "def", `app.main/${definition}`, "--input-format", "json-ast", "--code", JSON.stringify(source.code)],
          ["edit", "schema", `app.main/${definition}`, "--input-format", "json-ast", "--code", JSON.stringify(schema)],
        );
      }
      // Strict workflow is project-scoped: export the actual definitions through
      // query/edit instead of filtering it or treating a partial audit as complete.
      await copyFile("calcit/add.cirru", binderSnapshot);
      boundedOperations.push(
        ["edit", "def", "app.main/main!", "--overwrite", "--input-format", "cirru", "--code",
          "quote $ defn main! ()\n  bounded-map $ [] 1 2\n  , &unit"],
        ["edit", "schema", "app.main/main!", "--input-format", "cirru", "--code", "quote $ Fn (-> Unit)"],
        ["config", "set", "reload-fn", "app.main/main!"],
      );
      const boundedCode = JSON.stringify(boundedOperations);
      const boundedPreview = JSON.parse(runBinder("edit", "transaction", "--code", boundedCode, "--dry-run", "--format", "json"));
      runBinder("edit", "transaction", "--code", boundedCode, "--expect-revision", boundedPreview.scoped_revision, "--format", "edn");
      const boundedBefore = await readFile(binderSnapshot);
      const boundedStrict = JSON.parse(runBinder("fix", "--workflow", "strict", "--verify", "--format", "json"));
      assert.deepEqual(boundedStrict.diagnostics, []);
      assert.deepEqual(await readFile(binderSnapshot), boundedBefore);

      // Retaining checked hint metadata must not replace the public return contract.
      await copyFile("calcit/add.cirru", binderSnapshot);
      runBinder("edit", "def", "app.main/public-return", "--input-format", "cirru", "--code",
        "quote $ defn public-return (value)\n  hint-fn $ Fn Number (-> String)\n  str value");
      runBinder("edit", "schema", "app.main/public-return", "--input-format", "cirru", "--code",
        "quote $ Fn Number (-> Number)");
      const publicReturnSource = await readFile(binderSnapshot);
      const publicReturn = spawnSync(binary, [binderSnapshot, "--init-fn", "app.main/public-return", "--reload-fn", "app.main/public-return", "--check-only"], options);
      if (publicReturn.error) throw publicReturn.error;
      assert.equal(publicReturn.status, 1);
      // Contradictory declarations now reject before checking the return body.
      assert.match(`${publicReturn.stdout}\n${publicReturn.stderr}`, /E_SCHEMA_DEF_MISMATCH/);
      assert.match(`${publicReturn.stdout}\n${publicReturn.stderr}`, /body hint cannot prove the declared callable contract/);
      assert.match(`${publicReturn.stdout}\n${publicReturn.stderr}`, /app\.main\/public-return @3(?:\D|$)/);
      assert.deepEqual(await readFile(binderSnapshot), publicReturnSource);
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
          assert.match(results[nodeTest].js.detail, /E_JS_FFI_TARGET_MISMATCH/);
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
      const directoryNegativeOps = [];
      for (const [name, args, body, types, returned] of [
        ["method", "path", ".read-dir $ fs:path path", "'String", "(:: 'List 'FsPath) 'String"],
        ["typed-receiver", "path", ".read-dir path", "'FsPath", "(:: 'List 'FsPath) 'String"],
        ["direct", "path", "&fs-read-dir Result DirectoryChild path |read-failed", "'String", "(:: 'List 'DirectoryChild) 'String"],
        ["aliased", "path", "let ((result Result) (child DirectoryChild)) (&fs-read-dir result child path |read-failed)", "'String", "(:: 'List 'DirectoryChild) 'String"],
        ["wrong-element", "path", ".read-dir $ fs:path path", "'String", "(:: 'List 'Number) 'String"],
        ["wrong-error", "path", ".read-dir $ fs:path path", "'String", "(:: 'List 'FsPath) 'Number"],
        ["wrong-identity", "path", "&fs-read-dir Result DirectoryChild path |read-failed", "'String", "(:: 'List 'FsPath) 'String"],
        ["wrong-proc-alias", "path", "let ((read-directory &fs-read-dir)) (read-directory Result DirectoryChild path |read-failed)", "'String", "(:: 'List 'FsPath) 'String"],
        ["opaque-definitions", "result child path", "&fs-read-dir result child path |read-failed", "'EnumDef 'StructDef 'String", "(:: 'List 'DirectoryChild) 'String"],
        ["opaque-proc-alias", "result child path", "let ((read-directory &fs-read-dir)) (read-directory result child path |read-failed)", "'EnumDef 'StructDef 'String", "(:: 'List 'DirectoryChild) 'String"],
        ["wrong-field", "path", "&fs-read-dir Result NumberPath path |read-failed", "'String", "(:: 'List 'NumberPath) 'String"],
      ]) {
        const operations = ["method", "typed-receiver", "direct", "aliased"].includes(name) ? directoryOps : directoryNegativeOps;
        operations.push(
          ["edit", "def", `app.main/${name}`, "--input-format", "cirru", "--code", `quote $ defn ${name} (${args}) (${body})`],
          ["edit", "schema", `app.main/${name}`, "--input-format", "cirru", "--code",
            `quote $ :: 'Fn $ {} (:args $ [] ${types}) (:return (:: 'Result ${returned})) (:features $ #{} :io)`],
        );
      }
      const directoryPreview = JSON.parse(runDirectory("edit", "transaction", "--code", JSON.stringify(directoryOps), "--dry-run", "--format", "json"));
      runDirectory("edit", "transaction", "--code", JSON.stringify(directoryOps), "--expect-revision", directoryPreview.scoped_revision, "--format", "json");
      for (const name of ["method", "typed-receiver", "direct", "aliased"]) {
        const proof = JSON.parse(runDirectory("fix", "--rule", "concrete-return-proof-v1", "--ns", "app.main", "--def", name, "--format", "json"));
        assert.deepEqual(proof.diagnostics, [], `${name}: infer the actual nominal directory result`);
        assert.deepEqual(proof.data.suggestions, []);
      }
      const directoryBefore = await readFile(directorySnapshot);
      const directoryStrict = JSON.parse(runDirectory("fix", "--workflow", "strict", "--verify", "--format", "json"));
      assert.equal(directoryStrict.data.workflow.status, "passed");
      assert.deepEqual(directoryStrict.diagnostics, [], "whole strict must include the embedded core wrapper");
      assert.deepEqual(await readFile(directorySnapshot), directoryBefore, "proof must not rewrite consumer source");
      const negativePreview = JSON.parse(runDirectory("edit", "transaction", "--code", JSON.stringify(directoryNegativeOps), "--dry-run", "--format", "json"));
      runDirectory("edit", "transaction", "--code", JSON.stringify(directoryNegativeOps), "--expect-revision", negativePreview.scoped_revision, "--format", "json");
      for (const name of ["wrong-element", "wrong-error", "wrong-identity", "wrong-proc-alias", "opaque-definitions", "opaque-proc-alias", "wrong-field"]) {
        const rejected = spawnSync(binary, [directorySnapshot, "fix", "--rule", "concrete-return-proof-v1", "--ns", "app.main", "--def", name, "--format", "json"], options);
        assert.notEqual(rejected.status, 0, `${name}: do not borrow a concrete return declaration`);
        assert.match(rejected.stdout + rejected.stderr, /E_FN_RETURN_UNPROVEN|E_FN_RETURN_TYPE_MISMATCH/);
      }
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
          "quote $ Fn Dynamic (-> app.main/GuardedRecord)"],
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
        ["literal", "", "", "js-array & ([] 1 2)"],
        ["open-elements", "values", "(:: 'List 'Dynamic)", "js-array & values"],
        ["prefix", "values", "(:: 'List 'Number)", "js-array |prefix & values"],
        ["explicit-core", "values", "(:: 'List 'Number)", "&call-spread js-array & values"],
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
      for (const [name, params, types, body, returned, features = true] of [
        ["wrong-result", "values", "(:: 'List 'Number)", "js-array & values", "'Number"],
        ["invented-members", "values", "(:: 'List 'Number)", "js-array & values", "(:: 'List 'Number)"],
        ["opaque-host", "values", "(:: 'List 'Number)", "js/Array.from & values", "'JsObject"],
        ["non-list", "values", "'Number", "js-array & values", "'JsObject"],
        ["unknown-list", "values", "'Dynamic", "js-array & values", "'JsObject"],
        ["shadowed", "js-array values", "(:: 'Fn ({} (:args ([])) (:rest 'Number) (:return 'Number))) (:: 'List 'Number)",
          "js-array & values", "'JsObject"],
        ["wrong-callback", "values", "(:: 'List 'Number)",
          "js-array & $ map values $ fn (n) (hint-fn $ {} (:args ([] 'Number)) (:return 'JsObject)) n", "'JsObject"],
        ["missing-feature", "values", "(:: 'List 'Number)", "js-array & values", "'JsObject", false],
      ]) {
        const ops = [
          ["edit", "def", `app.js-spread/${name}`, "--input-format", "cirru", "--code", `quote $ defn ${name} (${params}) (${body})`],
          ["edit", "schema", `app.js-spread/${name}`, "--input-format", "cirru", "--code",
            `quote $ :: 'Fn $ {} (:args ([] ${types})) (:return ${returned})${features ? " (:features (#{} :js-ffi))" : ""}`],
        ];
        const preview = JSON.parse(arrayRun("edit", "transaction", "--code", JSON.stringify(ops), "--dry-run", "--format", "json"));
        arrayRun("edit", "transaction", "--code", JSON.stringify(ops), "--expect-revision", preview.scoped_revision, "--format", "json");
        const before = await readFile(arraySnapshot);
        const rejected = spawnSync(binary, [arraySnapshot, "fix", "--rule", "concrete-return-proof-v1",
          "--ns", "app.js-spread", "--def", name, "--format", "json"], options);
        assert.ifError(rejected.error);
        assert.notEqual(rejected.status, 0, `${name}: ${rejected.stdout}\n${rejected.stderr}`);
        assert.match(rejected.stdout + rejected.stderr,
          /E_FN_RETURN_UNPROVEN|E_FN_RETURN_TYPE_MISMATCH|E_SPREAD_TYPE_MISMATCH|E_JS_FFI_FEATURE_REQUIRED|E_CALL_ARGUMENT_UNPROVEN/);
        assert.deepEqual(await readFile(arraySnapshot), before, `${name}: a rejected proof must not mutate source`);
      }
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
      // #2054: a structured open Ref retains its input boundary for callbacks.
      for (const [name, callback, rejected] of [
        ["open-ref-ignores-input", "fn (current previous) &unit", false],
        ["open-ref-narrow-input", "fn (current previous) (hint-fn $ {} (:args $ [] 'Number 'Number) (:return 'Unit)) &unit", true],
        ["open-ref-unchecked-input", "fn (current previous) (inc current) &unit", true],
      ]) {
        await copyFile("tests/fixtures/def-value-schema.cirru", snapshot);
        const operations = JSON.stringify([
          ["edit", "add-ns", "app.open-ref-proof"],
          ["edit", "def", "app.open-ref-proof/*wire", "--input-format", "cirru", "--code", "quote $ defref *wire nil"],
          ["edit", "schema", "app.open-ref-proof/*wire", "--input-format", "cirru", "--code", "quote $ Ref Dynamic"],
          ["edit", "def", "app.open-ref-proof/consume", "--input-format", "cirru", "--code",
            `quote $ defn consume () (add-watch! *wire :changes $ ${callback}) &unit`],
          ["edit", "schema", "app.open-ref-proof/consume", "--input-format", "cirru", "--code", "quote $ Fn (-> Unit) (:features :state)"],
        ]);
        const preview = JSON.parse(run("edit", "transaction", "--code", operations, "--dry-run", "--format", "json"));
        run("edit", "transaction", "--code", operations, "--expect-revision", preview.scoped_revision, "--format", "json");
        const before = await readFile(snapshot);
        for (const args of [
          ["fix", "--rule", "callable-contract-proof-v1", "--ns", "app.open-ref-proof", "--def", "consume", "--format", "json"],
          ["--init-fn", "app.open-ref-proof/consume", "--reload-fn", "app.open-ref-proof/consume", "--check-only"],
        ]) {
          const result = spawnSync(binary, [snapshot, ...args], options);
          if (result.error) throw result.error;
          assert.equal(result.status, rejected ? 1 : 0, `${name}: preserve open input evidence\n${result.stdout}\n${result.stderr}`);
          if (rejected) assert.match(`${result.stdout}\n${result.stderr}`,
            /E_CALL_ARGUMENT_(?:UNPROVEN|MISMATCH)|E_FN_ARG_TYPE_MISMATCH|E_ERASED_GENERIC_RELATION/);
        }
        assert.deepEqual(await readFile(snapshot), before);
      }
      // #2046: an unknown path cannot promise its updater a concrete input.
      execFileSync(process.execPath, [
        "scripts/run-core-tests.mjs", "--target", "calcit.core/update-in",
        "--tag", "update-in-proof", "--backend", "native,js",
      ], { ...options, stdio: "inherit" });
    },
    async () => {
      for (const [name, input, path, callback] of [
        ["narrow-open-input", "'Dynamic", "path",
          "fn (current) (hint-fn $ {} (:args $ [] (:: 'Option 'Number)) (:return 'Number)) (inc (current.unwrap))"],
        ["unchecked-open-input", "'Dynamic", "path", "fn (current) $ inc $ current.unwrap"],
        ["narrow-open-member", "(:: 'Map 'Tag 'Dynamic)", "([] :count)",
          "fn (current) (hint-fn $ {} (:args $ [] (:: 'Option 'Number)) (:return 'Number)) (inc (current.unwrap))"],
        ["wrong-known-member", "(:: 'Map 'Tag 'Number)", "([] :count)",
          "fn (current) (hint-fn $ {} (:args $ [] (:: 'Option 'String)) (:return 'String)) (current.unwrap)"],
        ["wrong-known-output", "(:: 'Map 'Tag 'Number)", "([] :count)", "fn (current) |wrong"],
        ["declared-body-hint-input", "'Dynamic", "path", "fn (current) $ inc $ current.unwrap"],
      ]) {
        await copyFile("tests/fixtures/def-value-schema.cirru", snapshot);
        run("edit", "add-ns", "app.update-in-proof");
        if (name === "declared-body-hint-input") {
          run("edit", "def", "app.update-in-proof/consume", "--input-format", "cirru", "--code",
            "quote $ defn consume (data callback) (hint-fn $ Fn Dynamic (Fn (Option Dynamic) (-> Number)) (-> Number)) $ callback $ Option :some data");
          run("edit", "schema", "app.update-in-proof/consume", "--input-format", "cirru", "--code", "quote 'Dynamic");
        }
        const call = name === "declared-body-hint-input" ? "consume data" : `update-in data ${path}`;
        run("edit", "def", "app.update-in-proof/rejected", "--input-format", "cirru", "--code",
          `quote $ defn rejected (data path) (${call} $ ${callback})`);
        run("edit", "schema", "app.update-in-proof/rejected", "--input-format", "cirru", "--code",
          `quote $ :: 'Fn $ {} (:args $ [] ${input} (:: 'List 'Tag)) (:return 'Dynamic)`);
        const before = await readFile(snapshot);
        const rejected = spawnSync(binary, [snapshot, "fix", "--rule", "callable-contract-proof-v1",
          "--ns", "app.update-in-proof", "--def", "rejected", "--format", "json"], options);
        if (rejected.error) throw rejected.error;
        assert.equal(rejected.status, 1, `${name}: reject an unproven updater contract\n${rejected.stdout}\n${rejected.stderr}`);
        const expectedDiagnostic = name === "wrong-known-output"
          ? /E_FN_RETURN_TYPE_MISMATCH/
          : /E_CALL_ARGUMENT_(?:UNPROVEN|MISMATCH)|E_FN_ARG_TYPE_MISMATCH|E_ERASED_GENERIC_RELATION/;
        assert.match(`${rejected.stdout}\n${rejected.stderr}`, expectedDiagnostic);
        const checked = spawnSync(binary, [snapshot, "--init-fn", "app.update-in-proof/rejected",
          "--reload-fn", "app.update-in-proof/rejected", "--check-only"], options);
        if (checked.error) throw checked.error;
        assert.equal(checked.status, 1, `${name}: normal strict must reject the same updater\n${checked.stdout}\n${checked.stderr}`);
        assert.match(`${checked.stdout}\n${checked.stderr}`, expectedDiagnostic);
        assert.deepEqual(await readFile(snapshot), before);
      }
      // #2020: selector inputs must retain independently known List members.
      execFileSync(process.execPath, [
        "scripts/run-core-tests.mjs", "--snapshot", "tests/fixtures/def-value-schema.cirru",
        "--tag", "sort-selector-context", "--backend", "native,js",
      ], { ...options, stdio: "inherit" });
      await copyFile("tests/fixtures/def-value-schema.cirru", snapshot);
      const sortSelectorOriginal = await readFile(snapshot);
      for (const [name, input, selector, generics = ""] of [
        ["open-row", "(:: 'List 'Dynamic)", "fn (row) (option:unwrap $ &map:get row :n)"],
        ["open-scalar", "(:: 'List 'Dynamic)", "fn (row) (+ 1 row)"],
        ["open-scalar-named", "(:: 'List 'Dynamic)", "defn key-of (row) (+ 1 row)"],
        ["open-number", "(:: 'List (:: 'Map 'Tag 'Dynamic))", "fn (row) (+ 1 (option:unwrap $ &map:get row :n))"],
        ["narrowed-selector", "(:: 'List (:: 'Map 'Tag 'Dynamic))",
          "fn (row) (hint-fn $ {} (:args $ [] (:: 'Map 'Tag 'Number)) (:return 'Number)) (option:unwrap $ &map:get row :n)"],
        ["rigid-member", "(:: 'List (:: 'Map 'Tag 'T))", "fn (row) (+ 1 (option:unwrap $ &map:get row :n))", "(:generics $ [] 'T)"],
      ]) {
        for (const style of ["direct", "postfix", "prefix"]) {
          await copyFile("tests/fixtures/def-value-schema.cirru", snapshot);
          const call = { direct: "&list:sort-by rows", postfix: "rows .sort-by", prefix: ".sort-by rows" }[style];
          run("edit", "def", "app.sort-selector/rejected", "--input-format", "cirru", "--code",
            `quote $ defn rejected (rows) (${call} $ ${selector})`);
          run("edit", "schema", "app.sort-selector/rejected", "--input-format", "cirru", "--code",
            `quote $ :: 'Fn $ {} (:args $ [] ${input}) (:return ${input}) ${generics}`);
          if (name.startsWith("open-scalar")) {
            run("edit", "def", "app.sort-selector/rejected-entry!", "--input-format", "cirru", "--code",
              "quote $ defn rejected-entry! () (rejected $ [] 1 2) &unit");
            run("edit", "schema", "app.sort-selector/rejected-entry!", "--input-format", "cirru", "--code",
              "quote $ Fn (-> Unit)");
          }
          const before = await readFile(snapshot);
          const rejected = spawnSync(binary, [snapshot, "fix", "--rule", "callable-contract-proof-v1",
            "--ns", "app.sort-selector", "--def", "rejected", "--format", "json"], options);
          if (rejected.error) throw rejected.error;
          assert.equal(rejected.status, 1, `${name} style=${style}\n${rejected.stdout}\n${rejected.stderr}`);
          assert.match(`${rejected.stdout}\n${rejected.stderr}`,
            /E_CALL_ARGUMENT_(?:UNPROVEN|MISMATCH)|E_ERASED_GENERIC_RELATION|E_FN_ARG_TYPE_MISMATCH/,
            `${name} style=${style}: missing selector contract diagnostic`);
          if (name.startsWith("open-scalar")) {
            for (const mode of [["--check-only"], [], ["js"], ["wasm"], ["wasi"]]) {
              const output = join(project, `${name}-${style}-${mode.join("-") || "native"}`);
              const checked = spawnSync(binary, [snapshot, "--init-fn", "app.sort-selector/rejected-entry!",
                "--reload-fn", "app.sort-selector/rejected-entry!", "--emit-path", output, ...mode], options);
              if (checked.error) throw checked.error;
              assert.equal(checked.status, 1, `${name} style=${style} ${mode}: must reject unproven numeric use\n${checked.stdout}\n${checked.stderr}`);
              assert.match(`${checked.stdout}\n${checked.stderr}`, /E_CALL_ARGUMENT_UNPROVEN|E_ERASED_GENERIC_RELATION/);
              await assertRejectedArtifacts(output, `${name} ${style} ${mode}`, /E_CALL_ARGUMENT_UNPROVEN|E_ERASED_GENERIC_RELATION/);
            }
          }
          assert.deepEqual(await readFile(snapshot), before);
        }
      }
      for (const call of ["&list:sort-by rows selector", "rows .sort-by selector", ".sort-by rows selector"]) {
        await copyFile("tests/fixtures/def-value-schema.cirru", snapshot);
        run("edit", "def", "app.sort-selector/opaque-selector", "--input-format", "cirru", "--code",
          `quote $ defn opaque-selector (rows selector) (${call})`);
        run("edit", "schema", "app.sort-selector/opaque-selector", "--input-format", "cirru", "--code",
          "quote $ Fn (List Number) Fn (-> $ List Number)");
        const before = await readFile(snapshot);
        for (const args of [
          ["fix", "--rule", "callable-contract-proof-v1", "--ns", "app.sort-selector", "--def", "opaque-selector", "--format", "json"],
          ["--init-fn", "app.sort-selector/opaque-selector", "--reload-fn", "app.sort-selector/opaque-selector", "--check-only"],
        ]) {
          const rejected = spawnSync(binary, [snapshot, ...args], options);
          if (rejected.error) throw rejected.error;
          assert.equal(rejected.status, 1, `${call}: opaque callable requires a proven signature\n${rejected.stdout}\n${rejected.stderr}`);
          assert.match(`${rejected.stdout}\n${rejected.stderr}`, /E_CALL_ARGUMENT_UNPROVEN|E_ERASED_GENERIC_RELATION/);
        }
        assert.deepEqual(await readFile(snapshot), before);
        run("edit", "def", "app.sort-selector/opaque-selector", "--overwrite", "--input-format", "cirru", "--code",
          `quote $ defn opaque-selector (rows) (let ((selector $ fn (row) (+ 1 row))) (${call}))`);
        run("edit", "schema", "app.sort-selector/opaque-selector", "--input-format", "cirru", "--code",
          "quote $ Fn (List Dynamic) (-> $ List Dynamic)");
        const localCallback = spawnSync(binary, [snapshot, "--init-fn", "app.sort-selector/opaque-selector",
          "--reload-fn", "app.sort-selector/opaque-selector", "--check-only"], options);
        if (localCallback.error) throw localCallback.error;
        assert.equal(localCallback.status, 1, `${call}: a used unproven local input must not acquire a safe signature\n${localCallback.stdout}\n${localCallback.stderr}`);
        assert.match(`${localCallback.stdout}\n${localCallback.stderr}`, /E_CALL_ARGUMENT_UNPROVEN|E_ERASED_GENERIC_RELATION/);
      }
      await copyFile("tests/fixtures/def-value-schema.cirru", snapshot);
      for (const name of ["direct", "threaded", "method", "prefix-method", "named-selector", "alias", "alias-chain", "restored-alias", "mutable-tag-alias", "copied-alias-survives-write", "checked-open-selector", "constant-selector"]) {
        const proof = JSON.parse(run("fix", "--rule", "callable-contract-proof-v1",
          "--ns", "app.sort-selector", "--def", name, "--format", "json"));
        assert.deepEqual(proof.diagnostics, [], `${name}: selector input evidence`);
      }
      assert.deepEqual(await readFile(snapshot), sortSelectorOriginal);
      execFileSync(process.execPath, [
        "scripts/run-core-tests.mjs", "--snapshot", "tests/fixtures/def-value-schema.cirru",
        "--tag", "sort-selector-assignment", "--backend", "js",
      ], { ...options, stdio: "inherit" });
      const aliasSelectorCall = "order rows $ fn (row) (option:unwrap $ &map:get row :n)";
      for (const [name, body, features = ""] of [
        ["unrelated-same-signature", `let ((order ignore-selector)) (${aliasSelectorCall})`],
        ["shadowed-source", `let ((order &list:sort-by)) (let ((order ignore-selector)) (${aliasSelectorCall}))`],
        ["shadowed-parameter", `let ((order &list:sort-by)) ((fn (order) (${aliasSelectorCall})) ignore-selector)`],
        ["rebound-before-context", `let ((order &list:sort-by)) (set! order ignore-selector) (${aliasSelectorCall})`, ":js-ffi"],
        ["rebound-after-context", `let ((order &list:sort-by)) (${aliasSelectorCall}) (set! order ignore-selector) rows`, ":js-ffi"],
        ["captured-before-rebind", `let ((order &list:sort-by) (use-order (fn () (${aliasSelectorCall})))) (set! order ignore-selector) (use-order)`, ":js-ffi"],
      ]) {
        await copyFile("tests/fixtures/def-value-schema.cirru", snapshot);
        run("edit", "def", "app.sort-selector/rejected", "--input-format", "cirru", "--code",
          `quote $ defn rejected (rows) (${body})`);
        run("edit", "schema", "app.sort-selector/rejected", "--input-format", "cirru", "--code",
          `quote $ :: 'Fn $ {} (:args $ [] (:: 'List (:: 'Map 'Tag 'Number))) (:return $ :: 'List (:: 'Map 'Tag 'Number)) (:features $ #{} ${features})`);
        const before = await readFile(snapshot);
        const rejected = spawnSync(binary, [snapshot, "fix", "--rule", "callable-contract-proof-v1",
          "--ns", "app.sort-selector", "--def", "rejected", "--format", "json"], options);
        if (rejected.error) throw rejected.error;
        assert.equal(rejected.status, 1, `${name}\n${rejected.stdout}\n${rejected.stderr}`);
        assert.match(`${rejected.stdout}\n${rejected.stderr}`, /E_CALL_ARGUMENT_UNPROVEN|E_ERASED_GENERIC_RELATION/,
          `${name}: callee identity must not come from an opaque or changed binding`);
        assert.match(`${rejected.stdout}\n${rejected.stderr}`,
          name === "rebound-after-context" || name === "captured-before-rebind"
            ? /after its implementation supplied callback context/
            : /&map:get/,
          `${name}: rejection must reach the intended identity boundary`);
        assert.deepEqual(await readFile(snapshot), before);
      }
      // #2014: known container shape survives open members in callback context.
      execFileSync(process.execPath, [
        "scripts/run-core-tests.mjs", "--snapshot", "tests/fixtures/def-value-schema.cirru",
        "--tag", "callback-container-shape", "--backend", "native,js",
      ], { ...options, stdio: "inherit" });
      await copyFile("tests/fixtures/def-value-schema.cirru", snapshot);
      const callbackShapeOriginal = await readFile(snapshot);
      for (const name of ["group-open-rows", "group-open-rows-arrow", "group-open-rows-alias", "read-open-members"]) {
        for (const rule of ["concrete-return-proof-v1", "callable-contract-proof-v1"]) {
          const proof = JSON.parse(run("fix", "--rule", rule,
            "--ns", "app.callback-shape", "--def", name, "--format", "json"));
          assert.deepEqual(proof.diagnostics, [], `${name}: ${rule}`);
        }
      }
      assert.deepEqual(await readFile(snapshot), callbackShapeOriginal);
      for (const [name, input, body, output, generics = ""] of [
        ["dynamic-member-number", "(:: 'List (:: 'Map 'Tag 'Dynamic))",
          "map rows $ fn (row) (+ 1 (option:unwrap $ &map:get row :title))", "(:: 'List 'Number)"],
        ["dynamic-row-map", "(:: 'List 'Dynamic)",
          "map rows $ fn (row) (option:unwrap $ &map:get row :title)", "(:: 'List 'Dynamic)"],
        ["narrow-callback-member", "(:: 'List (:: 'Map 'Tag 'Dynamic))",
          "map rows $ fn (row) (hint-fn $ {} (:args $ [] (:: 'Map 'Tag 'Number)) (:return 'Number)) (option:unwrap $ &map:get row :title)", "(:: 'List 'Number)"],
        ["rigid-caller-member", "(:: 'List (:: 'Map 'Tag 'T))",
          "map rows $ fn (row) (+ 1 (option:unwrap $ &map:get row :title))", "(:: 'List 'Number)", "(:generics $ [] 'T)"],
        ["ref-remains-invariant", "(:: 'List (:: 'Ref 'Dynamic))",
          "map rows $ fn (row) (hint-fn $ {} (:args $ [] (:: 'Ref 'Number)) (:return 'Number)) (deref row)", "(:: 'List 'Number)"],
        ["callback-remains-contravariant", "(:: 'List (:: 'Fn ({} (:args $ [] 'Number) (:return 'Dynamic))))",
          "map rows $ fn (row) (hint-fn $ {} (:args $ [] (:: 'Fn ({} (:args $ [] 'Dynamic) (:return 'Dynamic)))) (:return 'Dynamic)) (row |wrong)", "(:: 'List 'Dynamic)"],
      ]) {
        for (const threaded of [false, true]) {
          await copyFile("tests/fixtures/def-value-schema.cirru", snapshot);
          const expression = threaded ? `-> rows (${body.replace(/^map rows /, "map ")})` : body;
          run("edit", "def", "app.callback-shape/rejected", "--input-format", "cirru", "--code",
            `quote $ defn rejected (rows) (${expression})`);
          run("edit", "schema", "app.callback-shape/rejected", "--input-format", "cirru", "--code",
            `quote $ :: 'Fn $ {} (:args $ [] ${input}) (:return ${output}) ${generics}`);
          const before = await readFile(snapshot);
          const rejected = spawnSync(binary, [snapshot, "fix", "--rule", "callable-contract-proof-v1",
            "--ns", "app.callback-shape", "--def", "rejected", "--format", "json"], options);
          if (rejected.error) throw rejected.error;
          assert.equal(rejected.status, 1, `${name} threaded=${threaded}\n${rejected.stdout}\n${rejected.stderr}`);
          assert.match(`${rejected.stdout}\n${rejected.stderr}`,
            /E_CALL_ARGUMENT_(?:UNPROVEN|MISMATCH)|E_ERASED_GENERIC_RELATION|E_FN_ARG_TYPE_MISMATCH/,
            `${name} threaded=${threaded}: missing callback contract diagnostic`);
          assert.deepEqual(await readFile(snapshot), before);
        }
      }
      // #2010: empty members remain bottom through aliases and immutable wrappers,
      // but insertions, rebinding, open inputs and mutable references cannot borrow it.
      execFileSync(process.execPath, [
        "scripts/run-core-tests.mjs", "--snapshot", "tests/fixtures/def-value-schema.cirru",
        "--tag", "empty-collection-evidence", "--backend", "native,js,wasm",
      ], { ...options, stdio: "inherit" });
      execFileSync(process.execPath, [
        "scripts/run-core-tests.mjs", "--snapshot", "tests/fixtures/def-value-schema.cirru",
        "--tag", "empty-collection-ref", "--backend", "native,js",
      ], { ...options, stdio: "inherit" });
      execFileSync(process.execPath, [
        "scripts/run-core-tests.mjs", "--snapshot", "tests/fixtures/def-value-schema.cirru",
        "--tag", "empty-collection-assignment", "--backend", "js",
      ], { ...options, stdio: "inherit" });
      // #2073: recur transfers add no exit; each base exit proves the JsNullish return.
      execFileSync(process.execPath, [
        "scripts/run-core-tests.mjs", "--snapshot", "tests/fixtures/def-value-schema.cirru",
        "--tag", "recursive-nullable-exit", "--backend", "native,js",
      ], { ...options, stdio: "inherit" });
      await copyFile("tests/fixtures/def-value-schema.cirru", snapshot);
      const emptyEvidenceOriginal = await readFile(snapshot);
      for (const name of ["map-alias", "list-alias", "set-alias", "result-seed", "nested-empty", "grow-map", "grow-list", "grow-set", "empty-lookup", "accumulate", "accumulate-receiver-first", "fold-counts", "typed-ref"]) {
        for (const rule of ["assert-type-proof-v1", "concrete-return-proof-v1", "callable-contract-proof-v1"]) {
          const proof = JSON.parse(run("fix", "--rule", rule,
            "--ns", "app.empty-evidence", "--def", name, "--format", "json"));
          assert.deepEqual(proof.diagnostics, [], `${name}: ${rule}`);
        }
      }
      for (const name of ["wrong-grown-map", "wrong-grown-list", "wrong-grown-set", "wrong-map-member", "open-map", "shadow-map", "rebound-map", "ref-invariant", "incompatible-generics"]) {
        const rejected = spawnSync(binary, [snapshot, "fix", "--rule", "assert-type-proof-v1",
          "--ns", "app.empty-evidence", "--def", name, "--format", "edn"], options);
        if (rejected.error) throw rejected.error;
        assert.equal(rejected.status, 1, `${name}\n${rejected.stdout}\n${rejected.stderr}`);
        assert.match(`${rejected.stdout}\n${rejected.stderr}`,
          name === "rebound-map" ? /E_CALL_ARGUMENT_UNPROVEN/ : /E_ASSERT_TYPE_UNPROVEN|E_ASSERT_TYPE_MISMATCH/);
      }
      for (const name of ["wrong-ref-write", "wrong-ref-alias"]) {
        const rejected = spawnSync(binary, [snapshot, "--init-fn", `app.empty-evidence/${name}`, "--check-only"], options);
        if (rejected.error) throw rejected.error;
        assert.equal(rejected.status, 1, `${name}\n${rejected.stdout}\n${rejected.stderr}`);
        assert.match(`${rejected.stdout}\n${rejected.stderr}`, /E_RESET_ARG_TYPE_MISMATCH/);
      }
      for (const name of ["narrowed-assignment", "aliased-assignment", "shadowed-assignment", "dead-branch-assignment", "match-peer-assignment", "shadowed-match-assignment"]) {
        const proof = JSON.parse(run("fix", "--rule", "callable-contract-proof-v1",
          "--ns", "app.empty-evidence", "--def", name, "--format", "json"));
        assert.deepEqual(proof.diagnostics, [], `${name}: preserve the lexical write contract`);
      }
      for (const name of ["wrong-typed-assignment", "stale-assignment", "stale-branch-assignment", "stale-let-assignment", "stale-match-assignment", "wrong-match-payload-assignment"]) {
        const rejected = spawnSync(binary, [snapshot, "fix", "--rule", "callable-contract-proof-v1",
          "--ns", "app.empty-evidence", "--def", name, "--format", "edn"], options);
        if (rejected.error) throw rejected.error;
        assert.equal(rejected.status, 1, `${name}\n${rejected.stdout}\n${rejected.stderr}`);
        assert.match(`${rejected.stdout}\n${rejected.stderr}`, /E_CALL_ARGUMENT_UNPROVEN/);
      }
      assert.deepEqual(await readFile(snapshot), emptyEvidenceOriginal);
      // #2016: generated string Option access uses checked nullable evidence;
      // unguarded source assertions and nullable collection items stay unproven.
      execFileSync(process.execPath, [
        "scripts/run-core-tests.mjs", "--snapshot", "tests/fixtures/def-value-schema.cirru",
        "--tag", "string-option-presence", "--backend", "native,js,wasm",
      ], { ...options, stdio: "inherit" });
      execFileSync(process.execPath, [
        "scripts/run-core-tests.mjs", "--snapshot", "tests/fixtures/def-value-schema.cirru",
        "--tag", "string-option-effects", "--backend", "native,js",
      ], { ...options, stdio: "inherit" });
      await copyFile("tests/fixtures/def-value-schema.cirru", snapshot);
      const stringOptionOriginal = await readFile(snapshot);
      for (const name of ["first-text", "last-text", "nth-text", "get-text", "sort-date-strings", "list-first"]) {
        for (const rule of ["concrete-return-proof-v1", "callable-contract-proof-v1"]) {
          const proof = JSON.parse(run("fix", "--rule", rule,
            "--ns", "app.string-option", "--def", name, "--format", "json"));
          assert.deepEqual(proof.diagnostics, [], `${name}: ${rule}`);
        }
      }
      assert.deepEqual(await readFile(snapshot), stringOptionOriginal);
      for (const [name, input, body, diagnostic] of [
        // The raw primitives return Option<String>, a proven mismatch rather than missing evidence.
        ["raw-first", "'String", "assert-type (&str:first value) 'String", /E_ASSERT_TYPE_MISMATCH/],
        ["raw-nth", "'String", "assert-type (&str:nth value 0) 'String", /E_ASSERT_TYPE_MISMATCH/],
        ["open-list-item", "(:: 'List 'Dynamic)", "assert-type (&list:nth value 0) 'String", /E_ASSERT_TYPE_UNPROVEN/],
        ["open-value", "'Dynamic", "assert-type value 'String", /E_ASSERT_TYPE_UNPROVEN/],
      ]) {
        run("edit", "def", `app.string-option/${name}`, "--input-format", "cirru", "--code",
          `quote $ defn ${name} (value) (${body})`);
        run("edit", "schema", `app.string-option/${name}`, "--input-format", "cirru", "--code",
          `quote $ :: 'Fn $ {} (:args $ [] ${input}) (:return 'String)`);
        const before = await readFile(snapshot);
        const rejected = spawnSync(binary, [snapshot, "fix", "--rule", "assert-type-proof-v1",
          "--ns", "app.string-option", "--def", name, "--format", "edn"], options);
        if (rejected.error) throw rejected.error;
        assert.equal(rejected.status, 1, `${name}\n${rejected.stdout}\n${rejected.stderr}`);
        assert.match(`${rejected.stdout}\n${rejected.stderr}`, diagnostic);
        assert.deepEqual(await readFile(snapshot), before);
      }
      // #2008 / #1553: enum construction must preserve caller generics after
      // lowering, without treating a same-named constructor binder as that caller.
      execFileSync(process.execPath, [
        "scripts/run-core-tests.mjs", "--snapshot", "tests/fixtures/def-value-schema.cirru",
        "--tag", "enum-generic-payload", "--backend", "native,js,wasm",
      ], { ...options, stdio: "inherit" });
      await copyFile("tests/fixtures/def-value-schema.cirru", snapshot);
      const enumGenericOriginal = await readFile(snapshot);
      for (const name of ["wrap-generic-map", "wrap-renamed-map", "wrap-generic-value", "wrap-generic-error", "wrap-generic-pair"]) {
        for (const rule of ["assert-type-proof-v1", "concrete-return-proof-v1", "callable-contract-proof-v1"]) {
          const proof = JSON.parse(run("fix", "--rule", rule,
            "--ns", "app.callback-origin", "--def", name, "--format", "json"));
          assert.deepEqual(proof.diagnostics, [], `${name}: ${rule}`);
        }
      }
      for (const name of ["enum-claim-open", "enum-claim-wrong", "enum-specialize-caller", "enum-inconsistent-pair", "enum-open-peer"]) {
        const rejected = spawnSync(binary, [snapshot, "fix", "--rule", "assert-type-proof-v1",
          "--ns", "app.callback-origin", "--def", name, "--format", "json"], options);
        if (rejected.error) throw rejected.error;
        assert.equal(rejected.status, 1, `${name}\n${rejected.stdout}\n${rejected.stderr}`);
        const report = JSON.parse(rejected.stdout);
        assert.ok(report.diagnostics.some(diagnostic =>
          /E_ASSERT_TYPE_UNPROVEN|E_ASSERT_TYPE_MISMATCH|E_CALL_ARGUMENT_UNPROVEN|E_CALL_ARGUMENT_MISMATCH|E_FN_ARG_TYPE_MISMATCH/.test(diagnostic.code)),
        `${name}: ${rejected.stdout}`);
      }
      assert.deepEqual(await readFile(snapshot), enumGenericOriginal);
    },
    async () => {
      execFileSync(process.execPath, [
        "scripts/run-core-tests.mjs", "--snapshot", "tests/fixtures/def-value-schema.cirru",
        "--tag", "pairs-map-proof", "--backend", "native,js",
      ], { ...options, stdio: "inherit" });
      await copyFile("tests/fixtures/def-value-schema.cirru", snapshot);
      const pairsMapOriginal = await readFile(snapshot);
      for (const name of ["generic-pairs-map", "closed-homogeneous-pairs"]) {
        for (const rule of ["concrete-return-proof-v1", "callable-contract-proof-v1"]) {
          const proof = JSON.parse(run("fix", "--rule", rule,
            "--ns", "app.callback-origin", "--def", name, "--format", "json"));
          assert.deepEqual(proof.diagnostics, []);
        }
      }
      for (const name of ["closed-heterogeneous-pairs", "closed-wrong-member-pairs"]) {
        const rejected = spawnSync(binary, [snapshot, "fix", "--rule", "callable-contract-proof-v1",
          "--ns", "app.callback-origin", "--def", name, "--format", "json"], options);
        if (rejected.error) throw rejected.error;
        assert.equal(rejected.status, 1, `${rejected.stdout}\n${rejected.stderr}`);
        assert.match(`${rejected.stdout}\n${rejected.stderr}`, /E_CALL_ARGUMENT_UNPROVEN|E_CALL_ARGUMENT_MISMATCH|E_FN_ARG_TYPE_MISMATCH|E_ERASED_GENERIC_RELATION/);
      }
      assert.deepEqual(await readFile(snapshot), pairsMapOriginal);
      // #1961: preprocessing proves the same nested literal spreads as lowering,
      // while a runtime list still cannot establish a fixed-arity call.
      execFileSync(process.execPath, [
        "scripts/run-core-tests.mjs", "--snapshot", "tests/fixtures/def-value-schema.cirru",
        "--tag", "nested-literal-spread", "--backend", "native,js",
      ], { ...options, stdio: "inherit" });
      await copyFile("tests/fixtures/def-value-schema.cirru", snapshot);
      const nestedSpreadOriginal = await readFile(snapshot);
      for (const rule of ["concrete-return-proof-v1", "callable-contract-proof-v1"]) {
        const proof = JSON.parse(run("fix", "--rule", rule,
          "--ns", "app.callback-origin", "--def", "nested-literal-spread", "--format", "json"));
        assert.deepEqual(proof.diagnostics, []);
      }
      for (const name of ["nested-open-spread", "nested-wrong-member"]) {
        const rejected = spawnSync(binary, [snapshot, "fix", "--rule", "callable-contract-proof-v1",
          "--ns", "app.callback-origin", "--def", name, "--format", "json"], options);
        if (rejected.error) throw rejected.error;
        assert.equal(rejected.status, 1, `${rejected.stdout}\n${rejected.stderr}`);
        assert.match(`${rejected.stdout}\n${rejected.stderr}`, name === "nested-wrong-member"
          ? /E_PROC_ARG_TYPE_MISMATCH/
          : /E_CALL_ARGUMENT_UNPROVEN|E_CALL_ARGUMENT_MISMATCH|E_FN_ARG_TYPE_MISMATCH/);
      }
      assert.deepEqual(await readFile(snapshot), nestedSpreadOriginal);
      // Empty constructors prove a generic collection family without binding its
      // members; nonempty and open inputs cannot manufacture the same evidence.
      execFileSync(process.execPath, [
        "scripts/run-core-tests.mjs", "--snapshot", "tests/fixtures/def-value-schema.cirru",
        "--tag", "empty-generic-family", "--backend", "native,js",
      ], { ...options, stdio: "inherit" });
      await copyFile("tests/fixtures/def-value-schema.cirru", snapshot);
      const emptyFamilyOriginal = await readFile(snapshot);
      for (const name of ["empty-generic-list", "empty-generic-map", "empty-generic-set", "fold-generic-list", "branch-empty-generic-list"]) {
        const proof = JSON.parse(run("fix", "--rule", "assert-type-proof-v1",
          "--ns", "app.callback-origin", "--def", name, "--format", "json"));
        assert.deepEqual(proof.diagnostics, []);
      }
      for (const name of ["nonempty-generic-list", "open-generic-list", "branch-nonempty-generic-list", "branch-open-generic-list"]) {
        const rejected = spawnSync(binary, [snapshot, "fix", "--rule", "assert-type-proof-v1",
          "--ns", "app.callback-origin", "--def", name, "--format", "json"], options);
        if (rejected.error) throw rejected.error;
        assert.equal(rejected.status, 1, `${rejected.stdout}\n${rejected.stderr}`);
        assert.match(`${rejected.stdout}\n${rejected.stderr}`, /E_ASSERT_TYPE_UNPROVEN/);
      }
      assert.deepEqual(await readFile(snapshot), emptyFamilyOriginal);
      // Callback inputs infer a direct generic constructor through Ref without
      // allowing a different callback or argument after construction.
      execFileSync(process.execPath, [
        "scripts/run-core-tests.mjs", "--snapshot", "tests/fixtures/def-value-schema.cirru",
        "--tag", "ref-callback-inference", "--backend", "native,js",
      ], { ...options, stdio: "inherit" });
      for (const name of ["wrong-controller-call", "wrong-controller-write"]) {
        for (const mode of [["--check-only"], ["js"]]) {
          const output = join(project, `${name}-${mode.join("-")}`);
          const rejected = spawnSync(binary, [snapshot, "--init-fn", `app.callback-origin/${name}`,
            "--emit-path", output, ...mode], options);
          if (rejected.error) throw rejected.error;
          assert.equal(rejected.status, 1, `${rejected.stdout}\n${rejected.stderr}`);
          assert.match(`${rejected.stdout}\n${rejected.stderr}`, /E_LOCAL_FN_ARG_TYPE_MISMATCH|E_RESET_ARG_TYPE_MISMATCH/);
          await assertRejectedArtifacts(output, name, /E_LOCAL_FN_ARG_TYPE_MISMATCH|E_RESET_ARG_TYPE_MISMATCH/);
        }
      }
      assert.deepEqual(await readFile(snapshot), emptyFamilyOriginal);
      // #1553: generated callback hints retain the nominal source owner across
      // option lowering; same-named Structs from another namespace stay distinct.
      execFileSync(process.execPath, [
        "scripts/run-core-tests.mjs", "--snapshot", "tests/fixtures/def-value-schema.cirru",
        "--tag", "nominal-callback-origin", "--backend", "native,js",
      ], { ...options, stdio: "inherit" });
      await copyFile("tests/fixtures/def-value-schema.cirru", snapshot);
      const nominalOriginal = await readFile(snapshot);
      const nominalProof = JSON.parse(run("fix", "--rule", "callable-contract-proof-v1",
        "--ns", "app.callback-origin", "--def", "choose", "--format", "json"));
      assert.deepEqual(nominalProof.diagnostics, []);
      assert.deepEqual(await readFile(snapshot), nominalOriginal);
      for (const mode of [["--check-only"], ["js"]]) {
        const output = join(project, `nominal-origin-rejected-${mode.join("-")}`);
        const rejected = spawnSync(binary, [snapshot, "--init-fn", "app.callback-origin/mixed-origin",
          "--emit-path", output, ...mode], options);
        if (rejected.error) throw rejected.error;
        assert.equal(rejected.status, 1, `${rejected.stdout}\n${rejected.stderr}`);
        assert.match(`${rejected.stdout}\n${rejected.stderr}`, /E_FN_ARG_TYPE_MISMATCH|E_METHOD_ARG_TYPE_MISMATCH|E_FN_RETURN_TYPE_MISMATCH|E_CALL_ARGUMENT_UNPROVEN/);
        assert.deepEqual(await readFile(snapshot), nominalOriginal);
        await assertRejectedArtifacts(output, "nominal callback origin", /E_FN_ARG_TYPE_MISMATCH|E_METHOD_ARG_TYPE_MISMATCH|E_FN_RETURN_TYPE_MISMATCH|E_CALL_ARGUMENT_UNPROVEN/);
      }
      // Conditional exits retain their collection evidence independently of the condition.
      execFileSync(process.execPath, [
        "scripts/run-core-tests.mjs", "--snapshot", "tests/fixtures/def-value-schema.cirru",
        "--tag", "branch-call-proof", "--backend", "native,js",
      ], { ...options, stdio: "inherit" });
      // Preserve optional callable contracts as Calcit tests, including aliases.
      execFileSync(process.execPath, [
        "scripts/run-core-tests.mjs", "--snapshot", "tests/fixtures/def-value-schema.cirru",
        "--tag", "optional-callable", "--backend", "native,js",
      ], { ...options, stdio: "inherit" });
      // Keep #1865/#1553 language contracts in attached tests, replayed unchanged.
      execFileSync(process.execPath, [
        "scripts/run-core-tests.mjs", "--snapshot", "tests/fixtures/def-value-schema.cirru",
        "--tag", "short-circuit-proof", "--backend", "native,js",
      ], { ...options, stdio: "inherit" });
      execFileSync(process.execPath, [
        "scripts/run-core-tests.mjs", "--snapshot", "tests/fixtures/def-value-schema.cirru",
        "--target", "app.short-circuit/false-path", "--target", "app.short-circuit/two-values",
        "--target", "app.short-circuit/lexical-guard", "--target", "app.short-circuit/common-or",
        "--target", "app.short-circuit/compound#checked-index", "--target", "app.short-circuit/nested",
        "--backend", "native,wasm",
      ], { ...options, stdio: "inherit" });
      await copyFile("tests/fixtures/def-value-schema.cirru", snapshot);
      for (const name of ["style-count", "rest-count"]) {
        run("fix", "--ns", "app.branch-call", "--def", name,
          "--rule", "callable-contract-proof-v1", "--format", "edn");
      }
      for (const name of ["open-style", "wrong-style", "rebound-style"]) {
        const original = await readFile(snapshot);
        const output = join(project, `branch-call-${name}`);
        for (const command of [
          ["--check-only", "--init-fn", `app.branch-call/${name}`, "--reload-fn", `app.branch-call/${name}`],
          ["--init-fn", `app.branch-call/${name}`, "--reload-fn", `app.branch-call/${name}`, "--emit-path", output, "js"],
          ["fix", "--ns", "app.branch-call", "--def", name, "--rule", "callable-contract-proof-v1", "--format", "json"],
        ]) {
          const rejected = spawnSync(binary, [snapshot, ...command], options);
          if (rejected.error) throw rejected.error;
          assert.equal(rejected.status, 1, `${name}\n${rejected.stdout}\n${rejected.stderr}`);
          assert.match(`${rejected.stdout}\n${rejected.stderr}`, /E_CALL_ARGUMENT_(UNPROVEN|MISMATCH)|E_FN_ARG_TYPE_MISMATCH/);
          assert.deepEqual(await readFile(snapshot), original);
        }
        await assertRejectedArtifacts(output, name, /E_CALL_ARGUMENT_(UNPROVEN|MISMATCH)|E_FN_ARG_TYPE_MISMATCH/, true);
      }
      const optionalCallableOriginal = await readFile(snapshot);
      for (const snippet of [
        "map-indexed ([] |one |two) trim",
        "map ([] 1 2) $ fn (value extra) (hint-fn $ {} (:args ([] Number Bool)) (:return Number)) value",
        "map ([] 1 2) $ fn (value extra & tail) (hint-fn $ {} (:args ([] Number (:: Option Number))) (:rest Number) (:return Number)) value",
      ]) {
        for (const lint of ["0", "1"]) {
          const rejected = spawnSync(binary, [snapshot, "eval", snippet], {
            ...options, env: { ...process.env, CALCIT_LINT_CORE: lint },
          });
          if (rejected.error) throw rejected.error;
          assert.equal(rejected.status, 1, `${snippet}\n${rejected.stdout}\n${rejected.stderr}`);
          assert.match(`${rejected.stdout}\n${rejected.stderr}`, /E_FN_ARG_TYPE_MISMATCH/);
          assert.doesNotMatch(`${rejected.stdout}\n${rejected.stderr}`, /internal compiler error/);
          assert.deepEqual(await readFile(snapshot), optionalCallableOriginal);
        }
      }
      const shortCircuitOriginal = await readFile(snapshot);
      const shortCircuitProof = JSON.parse(run("fix", "--ns", "app.short-circuit",
        "--rule", "callable-contract-proof-v1", "--format", "json"));
      assert.deepEqual(shortCircuitProof.diagnostics, []);
      assert.deepEqual(shortCircuitProof.data.suggestions, []);
      assert.deepEqual(await readFile(snapshot), shortCircuitOriginal);
      const guardedEdit = (operations) => {
        const args = ["edit", "transaction", "--code", JSON.stringify(operations), "--format", "json"];
        const preview = JSON.parse(run(...args, "--dry-run"));
        run(...args, "--expect-revision", preview.scoped_revision);
      };
      guardedEdit([
        ["edit", "def", "app.short-circuit/pretend", "--input-format", "cirru", "--code", "quote $ defn pretend (k) true"],
        ["edit", "schema", "app.short-circuit/pretend", "--input-format", "cirru", "--code",
          "quote $ Fn Dynamic (-> Bool)"],
        ["edit", "def", "app.short-circuit/lazy-flag", "--input-format", "cirru", "--code", "quote $ def lazy-flag $ do (println |lazy-flag) true"],
        ["edit", "schema", "app.short-circuit/lazy-flag", "--input-format", "cirru", "--code", "quote 'Bool"],
      ]);
      // A visible constant-return body is now proven non-invoking. Keep actual
      // unknown callback calls and effectful lazy initialization as barriers;
      // readonly-call attached tests cover the corresponding positive contract.
      for (const [name, condition, otherwise = false, jsFfi = false] of [
        ["one-or-arm", ["or", ["number?", "k"], "true"]],
        ["false-and-arm", ["and", ["number?", "k"], ["&>=", "k", "0"]], true],
        ["reversed-guard", ["and", ["&<", "k", "2"], ["number?", "k"]]],
        ["shadowed-value", ["let", [["k", "1"]], ["number?", "k"]]],
        ["match-unproven-arm", ["match", ["if", ["string?", "k"], ["Some", "3"], "None"],
          [[":some", "ignored"], ["number?", "k"]], [[":none"], "true"]]],
        ["match-shadowed-value", ["match", ["if", ["string?", "k"], ["Some", "3"], "None"],
          [[":some", "k"], ["number?", "k"]], [[":none"], "false"]]],
        ["shadowed-alias", ["let", [["valid", ["number?", "k"]]], ["let", [["k", "1"]], "valid"]]],
        ["bool-is-not-proof", ["and", ["pretend", "k"], "true"]],
        ["unknown-call-after-proof", ["and", ["number?", "k"], ["effect", "k"]]],
        ["effect-on-true-outcome", ["if", ["number?", "k"],
          ["if", ["bool?", "k"], "true", ["do", ["effect", "k"], "true"]], "false"]],
        ["lazy-initializer-after-proof", ["and", ["number?", "k"], "lazy-flag"]],
        ["stale-alias-after-call", ["let", [["valid", ["number?", "k"]]], ["effect", "k"], "valid"]],
        ["rebound-after-proof", ["and", ["number?", "k"], ["&let", ["ignored", ["set!", "k", "|changed"]], "true"]], false, true],
        ["rebound-proof-alias", ["let", [["valid", ["number?", "k"]]], ["set!", "k", "|changed"], "valid"], false, true],
      ]) {
        const consume = ["&+", "k", "1"];
        guardedEdit([
          ["edit", "def", "app.short-circuit/rejected", "--overwrite", "--input-format", "json-ast", "--code",
            JSON.stringify(["defn", "rejected", ["k", "effect"], ["if", condition, otherwise ? "0" : consume, otherwise ? consume : "0"]])],
          ["edit", "schema", "app.short-circuit/rejected", "--input-format", "cirru", "--code",
            `quote $ :: 'Fn $ {} (:args ([] 'Dynamic (:: 'Fn $ {} (:args ([] 'Dynamic)) (:return 'Bool)))) (:return 'Number) (:open :reflect)${jsFfi ? " (:features $ #{} :js-ffi)" : ""}`],
        ]);
        const original = await readFile(snapshot);
        const rejected = spawnSync(binary, [snapshot, "fix", "--ns", "app.short-circuit", "--def", "rejected",
          "--rule", "callable-contract-proof-v1", "--format", "json"], options);
        if (rejected.error) throw rejected.error;
        assert.equal(rejected.status, 1, `${name}\n${rejected.stdout}\n${rejected.stderr}`);
        const report = JSON.parse(rejected.stdout);
        assert.ok(report.diagnostics.some(diagnostic => diagnostic.code === "E_CALL_ARGUMENT_UNPROVEN"),
          `${name}: missing independent argument proof diagnostic\n${rejected.stdout}`);
        assert.deepEqual(await readFile(snapshot), original);
      }

      // Reuse the source rejection fixture on every preprocessing entry. Codegen
      // must not hide a non-tail recurrence behind an unsupported target feature.
      const recurFixture = join(project, "non-tail-recur.cirru");
      await copyFile("tests/fixtures/non-tail-recur.cirru", recurFixture);
      const recurOriginal = await readFile(recurFixture);
      for (const name of ["bad-in-list", "bad-in-str", "bad-before-tail", "bad-in-try",
        "bad-in-match", "bad-alias", "bad-from-macro"]) {
        for (const mode of [[], ["--check-only"], ["js"], ["wasm"], ["wasm", "--check-only"], ["wasi"], ["wasi", "--check-only"]]) {
          const label = `${name} ${mode.join(" ") || "native"}`;
          const output = join(project, `recur-${name}-${mode.join("-") || "native"}`);
          const rejected = spawnSync(binary, [recurFixture, "--init-fn", `app.main/${name}`,
            "--reload-fn", `app.main/${name}`, "--emit-path", output, ...mode], options);
          if (rejected.error) throw rejected.error;
          assert.equal(rejected.status, 1, `${label}\n${rejected.stdout}\n${rejected.stderr}`);
          assert.match(`${rejected.stdout}\n${rejected.stderr}`, /tail position/, label);
          await assertRejectedArtifacts(output, label, /tail position/, mode[0] === "js");
          assert.deepEqual(await readFile(recurFixture), recurOriginal);
        }
      }

      // These are shared surface contracts, not JavaScript coercion rules. Replay
      // the exact attached ASTs before testing compiler rejection boundaries.
      const truthinessCore = "crates/calcit-core/cirru/calcit-core.cirru";
      const truthinessOriginal = await readFile(truthinessCore);
      const truthinessRun = (...args) => execFileSync(binary, [truthinessCore, ...args], options);
      const truthinessReport = JSON.parse(truthinessRun("test", "--tag", "truthiness", "--summary-only", "--require-match", "--format", "json"));
      assert.equal(truthinessReport.selected, 13);
      assert.equal(truthinessReport.passed, 13);
      const truthinessTests = ["if", "or", "and"].flatMap(name =>
        JSON.parse(truthinessRun("query", "def", `calcit.core/${name}`, "--format", "json")).data.tests
          .filter(test => test.tags.includes("truthiness")));
      assert.equal(truthinessTests.length, 13);
      const truthinessSnapshot = join(project, "truthiness.cirru");
      await copyFile(truthinessCore, truthinessSnapshot);
      const replay = (...args) => execFileSync(binary, [truthinessSnapshot, ...args], options);

      // Non-Bool `if` conditions (including Dynamic) are statically rejected before codegen (#2881).
      const rejectedOpenSnapshot = join(project, "truthiness-open.cirru");
      await copyFile(truthinessCore, rejectedOpenSnapshot);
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
          JSON.stringify(["defn", "run-tests", [], ...truthinessTests.map(test => test.code),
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
      const staticTruthinessTests = truthinessTests.filter(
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

      // Replay the pure WASM-compatible strict-Bool contracts + runtime error propagation traps.
      const truthinessWasmTests = truthinessTests.filter(test => [
        "typed-bool-conditions-preserve-both-branches",
        "nested-expression-and-tail-conditions",
        "narrows-non-nil-and-bool-predicates",
        "evaluates-bool-disjunction",
        "evaluates-bool-conjunction",
      ].includes(test.name));
      assert.equal(truthinessWasmTests.length, 5);
      // Preserve the stored error expressions, but leave the native/JS try handler
      // outside the WASM boundary: raise must propagate as a real runtime trap.
      const truthinessErrorTest = truthinessTests.find(test => test.name === "condition-and-selected-branch-errors-propagate");
      assert.ok(truthinessErrorTest);
      assert.equal(truthinessErrorTest.code[0], "do");
      assert.equal(truthinessErrorTest.code.length, 4);
      const truthinessTraps = ["condition", "then", "else"].map((name, index) => {
        const assertion = truthinessErrorTest.code[index + 1];
        assert.equal(assertion[0], "assert=");
        assert.equal(assertion[1], `|${name}-failure`);
        assert.equal(assertion[2][0], "try");
        const expression = assertion[2][1];
        assert.equal(expression[0], "if");
        assert.equal(expression.length, 4);
        assert.deepEqual(expression[index + 1], ["raise", `|${name}-failure`]);
        return { name: `trap-${name}`, expression };
      });
      const truthinessWasmSnapshot = join(project, "truthiness-wasm.cirru");
      await copyFile(truthinessCore, truthinessWasmSnapshot);
      const truthinessWasmRun = (...args) => execFileSync(binary, [truthinessWasmSnapshot, ...args], options);
      const truthinessWasmOperations = [
        ["edit", "add-ns", "calcit.core-truthiness-wasm"],
        ["edit", "def", "calcit.core-truthiness-wasm/run-tests", "--input-format", "json-ast", "--code",
          JSON.stringify(["defwasm-export", "run-tests", [], ...truthinessWasmTests.map(test => test.code), "&unit"])],
        ["edit", "schema", "calcit.core-truthiness-wasm/run-tests", "--input-format", "cirru", "--code",
          "quote $ Fn (-> Unit) (:open :reflect)"],
        ...truthinessTraps.flatMap(({ name, expression }) => [
          ["edit", "def", `calcit.core-truthiness-wasm/${name}`, "--input-format", "json-ast", "--code",
            JSON.stringify(["defwasm-export", name, [], expression])],
          ["edit", "schema", `calcit.core-truthiness-wasm/${name}`, "--input-format", "cirru", "--code",
            "quote $ Fn (-> String)"],
        ]),
      ];
      const truthinessWasmRevision = JSON.parse(truthinessWasmRun("query", "config", "--format", "json")).revision;
      const truthinessWasmTransaction = ["edit", "transaction", "--code", JSON.stringify(truthinessWasmOperations),
        "--expect-revision", truthinessWasmRevision, "--format", "json"];
      truthinessWasmRun(...truthinessWasmTransaction, "--dry-run");
      truthinessWasmRun(...truthinessWasmTransaction);
      const truthinessWasmOutput = join(project, "truthiness-wasm");
      execFileSync(binary, ["wasm", truthinessWasmSnapshot, "--init-fn", "calcit.core-truthiness-wasm/run-tests",
        "--reload-fn", "calcit.core-truthiness-wasm/run-tests", "--emit-path", truthinessWasmOutput], options);
      const truthinessWasmModule = new WebAssembly.Module(await readFile(join(truthinessWasmOutput, "program.wasm")));
      const truthinessWasmImports = {};
      for (const { module, name, kind } of WebAssembly.Module.imports(truthinessWasmModule)) {
        assert.equal(kind, "function");
        (truthinessWasmImports[module] ??= {})[name] = () => { throw new Error(`unexpected truthiness host call: ${module}/${name}`); };
      }
      new WebAssembly.Instance(truthinessWasmModule, truthinessWasmImports).exports["run-tests"]();
      for (const { name } of truthinessTraps) {
        assert.throws(() => new WebAssembly.Instance(truthinessWasmModule, truthinessWasmImports).exports[name](),
          WebAssembly.RuntimeError, `${name}: the original condition or selected branch error must trap`);
      }
      assert.deepEqual(await readFile(truthinessCore), truthinessOriginal);

      // Verify single-evaluation condition semantics and branch selection with Bool conditions across backends,
      // and confirm Number conditions fail preprocessing with E_CONSTANT_TRUTHY_CONDITION (#2881).
      const effectsSnapshot = join(project, "truthiness-effects.cirru");
      await copyFile(truthinessCore, effectsSnapshot);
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
      assert.match(effectsRejected.stdout + effectsRejected.stderr, /E_CONSTANT_TRUTHY_CONDITION/);
    },
    async () => {
      const truthinessCore = "crates/calcit-core/cirru/calcit-core.cirru";
      const scalarSnapshot = join(project, "truthiness-scalars.cirru");
      await copyFile(truthinessCore, scalarSnapshot);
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
        ...scalarDefinition("erase-refinement", ["value"], ["'UInt32"], ["unsafe-coerce", "value", "'Number"], "'Number", [":js-ffi"]),
        ...scalarDefinition("choose-bool", ["value"], ["'Bool"], ["if", "value", "1", "2"]),
        ...scalarDefinition("empty-text", [], [], "|", "'String"),
        ...scalarDefinition("a-first-function", [], [], "0"),
        ...scalarDefinition("first-function", [], [], "a-first-function", ["::", "'Fn", ["{}", [":args", ["[]"]], [":return", "'Number"]]]),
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
      for (const value of [0, 7, 4294967295]) assert.equal(scalarExports["erase-refinement"](value), value);
      assert.equal(scalarExports["choose-bool"](0), 2);
      assert.equal(scalarExports["choose-bool"](1), 1);
      const emptyText = scalarExports["empty-text"]();
      assert.notEqual(emptyText, 0, "an empty String must retain a nonzero heap identity");
      assert.notEqual(scalarExports["first-function"](), 0, "first-class function singleton must retain a nonzero heap identity");

      // Non-Bool, dynamic WASM boundary, and unsafe scalar-to-condition rewrites fail closed on both core WASM and WASI.
      const scalarPositive = await readFile(scalarSnapshot);
      for (const [label, parameters, types, body, diagnostic, features] of [
        ["choose-number", ["value"], ["'Number"], ["if", "value", "1", "2"], /E_CONSTANT_TRUTHY_CONDITION/, []],
        ["choose-alias", ["value"], ["'Number"], ["let", [["alias", "value"]], ["if", "alias", "1", "2"]], /E_CONSTANT_TRUTHY_CONDITION/, []],
        ["choose-function", [], [], ["if", "a-first-function", "1", "2"], /E_CONSTANT_TRUTHY_CONDITION/, []],
        ["choose-nullable-bool", ["flag"], ["'Bool"], ["let", [["value", ["if", "flag", "true", "nil"]]],
          ["if", "value", "1", "2"]], /E_NON_BOOL_CONDITION/, []],
        ["choose-nullable-text", ["flag"], ["'Bool"], ["let", [["value", ["if", "flag", "|", "nil"]]],
          ["if", "value", "1", "2"]], /E_NON_BOOL_CONDITION/, []],
        ["open", ["value"], ["'Dynamic"], ["if", "value", "1", "2"], /E_WASM_BOUNDARY_DYNAMIC/, []],
        ["nullable-number", ["flag"], ["'Bool"], ["let", [["value", ["if", "flag", "0", "nil"]]],
          ["if", "value", "1", "2"]], /E_NON_BOOL_CONDITION/, []],
        ["nullable-function", ["flag"], ["'Bool"], ["let", [["value", ["if", "flag", "a-first-function", "nil"]]],
          ["if", "value", "1", "2"]], /E_NON_BOOL_CONDITION/, []],
        ["unsafe-direct", [], [], ["if", ["unsafe-coerce", "0", "'Bool"], "1", "2"], /E_WASM_UNSUPPORTED_JS_FFI/, [":js-ffi"]],
        ["unsafe-alias", [], [], ["let", [["flag", ["unsafe-coerce", "0", "'Bool"]]], ["if", "flag", "1", "2"]], /E_WASM_UNSUPPORTED_JS_FFI/, [":js-ffi"]],
        ["unsafe-producer", [], [], ["let", [["as-bool", ["fn", [],
          ["hint-fn", ["{}", [":args", ["[]"]], [":return", "'Bool"], [":features", ["#{}", ":js-ffi"]]]],
          ["unsafe-coerce", "0", "'Bool"]]]], ["if", ["as-bool"], "1", "2"]], /E_WASM_UNSUPPORTED_JS_FFI/, [":js-ffi"]],
        ["unsafe-nil", [], [], ["if", ["unsafe-coerce", "nil", "'Number"], "1", "2"], /E_CONSTANT_TRUTHY_CONDITION/, [":js-ffi"]],
        ["unsafe-unit", [], [], ["if", ["unsafe-coerce", "&unit", "'Number"], "1", "2"], /E_CONSTANT_TRUTHY_CONDITION/, [":js-ffi"]],
        ["unsafe-refinement", ["value"], ["'Number"], ["let", [["refined", ["unsafe-coerce", "value", "'UInt32"]]],
          ["if", "refined", "1", "2"]], /E_CONSTANT_TRUTHY_CONDITION/, [":js-ffi"]],
      ]) {
        scalarEdit(scalarDefinition(`reject-${label}`, parameters, types, body, "'Number", features));
        for (const [target, extra] of [["wasm", []], ["wasi", ["--boundary", "native"]]]) {
          const output = join(project, `truthiness-${label}-${target}`);
          const result = spawnSync(binary, [target, scalarSnapshot, ...scalarEntry, ...extra, "--emit-path", output], options);
          assert.notEqual(result.status, 0, `${label}/${target} must reject non-Bool or unsupported representation`);
          assert.match(result.stderr, diagnostic);
          await assertRejectedArtifacts(output, `${label}/${target}`, diagnostic);
        }
        scalarEdit([["edit", "rm-def", `${scalarNs}/reject-${label}`]]);
      }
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
      // A fallback with genuinely open or incompatible evidence cannot be
      // narrowed by the caller's return declaration, including through an alias.
      for (const [name, args, types, body, returned] of [
        ["env-unwrapped-text", ["name"], ["'String"], ["&get-env", "name"], "'String"],
        ["env-wrong-payload", ["name"], ["'String"], ["&get-env", "name"], ["::", "'Option", "'Number"]],
      ]) {
        const target = `app.main/${name}`;
        envRun("edit", "def", target, "--input-format", "json-ast", "--code", JSON.stringify(["defn", name, args, body]));
        envRun("edit", "schema", target, "--input-format", "json-ast", "--code",
          JSON.stringify(["::", "'Fn", ["{}", [":args", ["[]", ...types]], [":return", returned]]]));
        const before = await readFile(envSnapshot);
        const rejected = spawnSync(binary, [envSnapshot, "fix", "--rule", "concrete-return-proof-v1", "--ns", "app.main", "--def", name, "--format", "json"], options);
        if (rejected.error) throw rejected.error;
        assert.equal(rejected.status, 1, target);
        if (rejected.stdout.trim()) {
          const diagnostics = JSON.parse(rejected.stdout).diagnostics;
          assert.ok(diagnostics.some(d => d.code === "E_FN_RETURN_UNPROVEN" && d.definition === target), target);
        } else {
          // A concrete mismatch can fail ordinary preprocessing before the proof
          // preview is produced. Require the actual return diagnostic and owner.
          assert.match(rejected.stderr, /E_FN_RETURN_TYPE_MISMATCH/, `${target}: ${rejected.stderr}`);
          assert.ok(rejected.stderr.includes(name), target);
        }
        assert.deepEqual(await readFile(envSnapshot), before);
      }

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
      resetOperations.push(
        ["edit", "def", "app.main/main!", "--overwrite", "--input-format", "json-ast", "--code",
          JSON.stringify(["defn", "main!", [], ...[...resetTests, ...resetCoreTests].map(test => test.code), "&unit"])],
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

      const functionKeyedNumbers = ["::", "'Map", "'AnyFn", "'Number"];
      const numberCallback = ["::", "'Fn", ["{}", [":args", ["[]", "'Number"]], [":return", "'Number"]]];
      const stringCallback = ["::", "'Fn", ["{}", [":args", ["[]", "'String"]], [":return", "'String"]]];
      for (const [name, types, returned, body, generics = [], features = []] of [
        ["reset-is-not-unit", [["::", "'Ref", "'Number"], "'Number"], "'Unit", ["reset!", "source", "value"]],
        ["reset-wrong-return", [["::", "'Ref", "'Bool"], "'Bool"], "'Number", ["reset!", "source", "value"]],
        ["reset-open-return", [["::", "'Ref", "'Dynamic"], "'Dynamic"], "'String", ["reset!", "source", "value"]],
        ["reset-open-alias", [["::", "'Ref", "'Dynamic"], "'Dynamic"], "'Number", ["let", [["alias", "value"]], ["reset!", "source", "alias"]]],
        ["reset-unsafe-return", [["::", "'Ref", "'Number"], "'Dynamic"], "'Number", ["reset!", "source", ["unsafe-coerce", "value", "'Number"]], [], [":js-ffi"]],
        ["reset-wrong-write", [["::", "'Ref", "'Number"], "'String"], "'String", ["reset!", "source", "value"]],
        ["reset-unrelated-generic", [["::", "'Ref", "'T"], "'U"], "'U", ["reset!", "source", "value"], ["'T", "'U"]],
        ["reset-borrowed-payload", [["::", "'Ref", "'Number"], "'Dynamic"], "'Number", ["reset!", "source", "value"]],
        ["reset-fn-map-wrong-value", [["::", "'Ref", functionKeyedNumbers], ["::", "'Map", "'AnyFn", "'String"]], ["::", "'Map", "'AnyFn", "'String"], ["reset!", "source", "value"]],
        ["reset-fn-map-wrong-key", [["::", "'Ref", functionKeyedNumbers], ["::", "'Map", "'Number", "'Number"]], ["::", "'Map", "'Number", "'Number"], ["reset!", "source", "value"]],
        ["reset-fn-map-open-key", [["::", "'Ref", functionKeyedNumbers], ["::", "'Map", "'Dynamic", "'Number"]], ["::", "'Map", "'Dynamic", "'Number"], ["reset!", "source", "value"]],
        ["reset-opaque-to-concrete-fn", [["::", "'Ref", numberCallback], "'AnyFn"], "'AnyFn", ["reset!", "source", "value"]],
        ["reset-open-to-opaque-fn", [["::", "'Ref", "'AnyFn"], "'Dynamic"], "'Dynamic", ["reset!", "source", "value"]],
        ["reset-wrong-concrete-fn", [["::", "'Ref", numberCallback], stringCallback], stringCallback, ["reset!", "source", "value"]],
      ]) {
        const target = `app.main/${name}`;
        resetRun("edit", "def", target, "--input-format", "json-ast", "--code", JSON.stringify(["defn", name, ["source", "value"], body]));
        resetRun("edit", "schema", target, "--input-format", "json-ast", "--code", JSON.stringify(["::", "'Fn", ["{}",
          [":args", ["[]", ...types]], [":return", returned], [":generics", ["[]", ...generics]], [":features", ["#{}", ...features]],
          ...(JSON.stringify([types, returned]).includes("'Any") ? [[":open", ":reflect"]] : [])]]));
        const before = await readFile(resetSnapshot);
        const rejected = spawnSync(binary, [resetSnapshot, "fix", "--rule", "concrete-return-proof-v1", "--ns", "app.main", "--def", name, "--format", "json"], options);
        if (rejected.error) throw rejected.error;
        assert.equal(rejected.status, 1, target);
        if (rejected.stdout.trim()) {
          assert.ok(JSON.parse(rejected.stdout).diagnostics.some(d => d.code === "E_FN_RETURN_UNPROVEN" && d.definition === target), target);
        } else {
          assert.match(rejected.stderr, /E_FN_RETURN_TYPE_MISMATCH|E_RESET_ARG_TYPE_MISMATCH/, `${target}: ${rejected.stderr}`);
          assert.ok(rejected.stderr.includes(name), target);
        }
        assert.deepEqual(await readFile(resetSnapshot), before);
        resetRun("edit", "rm-def", target);
      }

      // Join independent normal/handler results, preserving the runtime's String
      // input and lazy effects. Replay the attached AST on both supported backends.
      const tryOwners = ["try-bool", "try-string", "try-option", "try-result", "try-normal-never",
        "try-handler-never", "try-lazy!", "try-effect-order", "try-imported-handler", "try-proc-handler", "try-hinted-handler", "try-factory-never", "try-rest-handler", "try-rest-ignored", "try-rest-prefix", "try-optional-handler"];
      run("test", "--tag", "try-proof", "--require-match");
      const tryDefinitions = tryOwners.map(name =>
        JSON.parse(run("query", "def", `test-struct.main/${name}`, "--format", "json")).data);
      const tryTests = tryDefinitions.flatMap(definition => definition.tests.filter(test => test.tags.includes("try-proof")));
      assert.equal(tryTests.length, 30);
      for (const name of tryOwners) {
        const original = await readFile(snapshot);
        run("fix", "--rule", "concrete-return-proof-v1", "--ns", "test-struct.main", "--def", name, "--format", "edn");
        assert.deepEqual(await readFile(snapshot), original);
      }
      run("edit", "def", "test-struct.main/try-replay", "--input-format", "json-ast", "--code",
        JSON.stringify(["defn", "try-replay", [], ...tryTests.map(test => test.code), "&unit"]));
      run("edit", "schema", "test-struct.main/try-replay", "--input-format", "cirru", "--code",
        "quote $ Fn (-> Unit)");
      const tryEntry = ["--init-fn", "test-struct.main/try-replay", "--reload-fn", "test-struct.main/try-replay"];
      run(...tryEntry);
      const tryOutput = join(project, "try-js");
      run(...tryEntry, "--emit-path", tryOutput, "js");
      (await import(pathToFileURL(join(tryOutput, "test-struct.main.mjs")).href)).try_replay();

      // Exercise the complete strict workflow without pulling unrelated util
      // implementation proofs into this minimal language contract.
      const trySnapshot = join(project, "try-workflow.cirru");
      await copyFile("tests/fixtures/deep-recursion.cirru", trySnapshot);
      const tryRun = (...args) => execFileSync(binary, [trySnapshot, ...args], options);
      const tryOperations = [
        ["edit", "rm-def", "app.main/f"],
        ["edit", "def", "app.main/main!", "--overwrite", "--input-format", "json-ast", "--code",
          JSON.stringify(["defn", "main!", [], ...tryTests.map(test => test.code), "&unit"])],
        ["edit", "def", "app.main/reload!", "--overwrite", "--input-format", "json-ast", "--code",
          JSON.stringify(["defn", "reload!", [], "&unit"])],
      ];
      for (const definition of tryDefinitions) {
        const target = definition.id.replace("test-struct.main/", "app.main/");
        const contract = ["::", "'Fn", ["{}", ...definition.schema.slice(1).filter(field => field[0] !== ":kind")]];
        tryOperations.push(
          ["edit", "def", target, "--input-format", "json-ast", "--code", JSON.stringify(definition.code)],
          ["edit", "schema", target, "--input-format", "json-ast", "--code", JSON.stringify(contract)],
        );
        for (const test of definition.tests) {
          tryOperations.push(["edit", "add-test", target, test.name, "--tags", test.tags.join(","),
            "--input-format", "json-ast", "--code", JSON.stringify(test.code)]);
        }
      }
      const tryRevision = JSON.parse(tryRun("query", "config", "--format", "json")).revision;
      const tryTransaction = ["edit", "transaction", "--code", JSON.stringify(tryOperations),
        "--expect-revision", tryRevision, "--format", "json"];
      tryRun(...tryTransaction, "--dry-run");
      tryRun(...tryTransaction);
      const tryOriginal = await readFile(trySnapshot);
      tryRun("fix", "--workflow", "strict", "--verify", "--format", "edn");
      tryRun("--check-only");
      tryRun("test", "--tag", "try-proof", "--require-match");
      assert.deepEqual(await readFile(trySnapshot), tryOriginal);

      // Open values and incompatible inputs/results must not obtain a proof from
      // the enclosing concrete declaration. No new checker or migration is used.
      for (const [label, argumentType, body, definite] of [
        ["wrong-error-input", "'Bool", "try 7 $ fn (message) (hint-fn $ {} (:args ([] 'Number)) (:return 'Number)) 0", true],
        // As with if, incompatible branch joins stay open in ordinary migration
        // mode; the independent concrete-return gate must reject the result.
        ["wrong-handler-result", "'Bool", "try 7 $ fn (message) |wrong", false],
        ["contradictory-handler-hint", "'Bool", "try 7 $ fn (message) (hint-fn $ {} (:args ([] 'String)) (:return 'Number)) |wrong", true],
        ["not-callable", "'Bool", "try 7 1", true],
        ["too-few-handler-parameters", "'Bool", "try 7 $ fn () 0", false],
        ["hint-cannot-invent-handler-parameters", "'Bool", "try 7 $ fn () (hint-fn $ {} (:args ([] 'String)) (:return 'Number)) 0", true],
        ["fixed-context-cannot-prove-rest-inputs", "'Bool", "try 7 $ fn (& messages) $ .len $ .trim messages", false],
        ["wrong-rest-input", "'Bool", "try 7 $ fn (& messages) (hint-fn $ {} (:args ([])) (:rest 'Number) (:return 'Number)) (.len messages)", true],
        ["variadic-fixed-option-is-not-omittable", "'Bool", "try 7 $ fn (message extra & tail) (hint-fn $ {} (:args ([] 'String (:: 'Option 'Number))) (:rest 'String) (:return 'Number)) 0", false],
        ["too-many-handler-parameters", "'Bool", "try 7 $ fn (message other) 0", false],
        ["open-normal-value", "'Dynamic", "try raw $ fn (message) 0", false],
        ["open-handler-value", "'Dynamic", "try 7 $ fn (message) raw", false],
        ["open-callable", "'AnyFn", "try 7 raw", false],
      ]) {
        const target = "test-struct.main/try-rejected";
        run("edit", "def", target, "--overwrite", "--input-format", "cirru", "--code",
          `quote $ defn try-rejected (raw) $ ${body}`);
        run("edit", "schema", target, "--input-format", "cirru", "--code",
          `quote $ :: 'Fn $ {} (:args ([] ${argumentType})) (:return 'Number)`);
        const original = await readFile(snapshot);
        const sourceShapeConflict = label === "hint-cannot-invent-handler-parameters";
        const diagnostic = sourceShapeConflict
          ? /E_SCHEMA_DEF_MISMATCH/
          : /E_FN_RETURN_UNPROVEN|E_CALL_ARGUMENT_MISMATCH|E_DYNAMIC_METHOD_DISPATCH|E_FN_RETURN_TYPE_MISMATCH|E_LOCAL_FN_ARG_TYPE_MISMATCH|trying to call a non-function value|js-ffi/;
        const assertSourceShape = details => {
          if (!sourceShapeConflict) return;
          assert.match(details, /E_SCHEMA_REQUIRED_ARGS/);
          assert.match(details, /schema has 1 required arg\(s\) but code has 0/);
          assert.match(details, /at test-struct\.main\/try-rejected @/);
        };
        const audit = spawnSync(binary, [snapshot, "fix", "--rule", "concrete-return-proof-v1", "--ns", "test-struct.main",
          "--def", "try-rejected", "--format", "edn"], options);
        if (audit.error) throw audit.error;
        assert.equal(audit.status, 1, `${label}\n${audit.stdout}\n${audit.stderr}`);
        assert.match(`${audit.stdout}\n${audit.stderr}`, diagnostic);
        assertSourceShape(`${audit.stdout}\n${audit.stderr}`);
        assert.deepEqual(await readFile(snapshot), original);
        if (definite) {
          for (const mode of [["--check-only"], ["js"]]) {
            const output = join(project, `try-${label}-${mode[0] === "js" ? "js" : "native"}`);
            const rejected = spawnSync(binary, [snapshot, "--init-fn", target, "--reload-fn", target,
              "--emit-path", output, ...mode], options);
            if (rejected.error) throw rejected.error;
            assert.equal(rejected.status, 1, `${label}\n${rejected.stdout}\n${rejected.stderr}`);
            assert.match(`${rejected.stdout}\n${rejected.stderr}`, diagnostic);
            assertSourceShape(`${rejected.stdout}\n${rejected.stderr}`);
            assert.deepEqual(await readFile(snapshot), original);
            if (mode[0] === "js") await assertRejectedArtifacts(output, label, diagnostic, true);
          }
        }
      }
      // Host capability checking is a JS-codegen boundary, not a native return
      // audit. Parameter context neither grants nor removes lexical permission.
      for (const authorized of [false, true]) {
        const target = "test-struct.main/try-rejected";
        run("edit", "def", target, "--overwrite", "--input-format", "cirru", "--code",
          "quote $ defn try-rejected () $ try (raise |fixture-failure) $ fn (message) (js-get message |length) 0");
        run("edit", "schema", target, "--input-format", "cirru", "--code",
          `quote $ :: 'Fn $ {} (:args ([])) (:return 'Number)${authorized ? " (:features $ #{} :js-ffi)" : ""}`);
        const original = await readFile(snapshot);
        const output = join(project, `try-ffi-${authorized ? "authorized" : "rejected"}`);
        if (authorized) {
          run("--init-fn", target, "--reload-fn", target, "--emit-path", output, "js");
          assert.equal((await import(pathToFileURL(join(output, "test-struct.main.mjs")).href)).try_rejected(), 0);
        } else {
          const rejected = spawnSync(binary, [snapshot, "--init-fn", target, "--reload-fn", target,
            "--emit-path", output, "js"], options);
          if (rejected.error) throw rejected.error;
          assert.equal(rejected.status, 1, `${rejected.stdout}\n${rejected.stderr}`);
          assert.match(`${rejected.stdout}\n${rejected.stderr}`, /E_JS_FFI_FEATURE_REQUIRED/);
          await assertRejectedArtifacts(output, "try-ffi-without-permission", /E_JS_FFI_FEATURE_REQUIRED/, true);
        }
        assert.deepEqual(await readFile(snapshot), original);
      }
      run("edit", "rm-def", "test-struct.main/try-rejected");
      // Contextual nominal literals must pass the ordinary constructor checks
      // after lowering, before the nominal wrapper hides its field payloads.
      run("test", "--tag", "nominal-contextual", "--require-match");
      const contextualNominalTests = ["read-context-box", "read-number-box"].flatMap(name =>
        JSON.parse(run("query", "def", `test-struct.main/${name}`, "--format", "json")).data.tests
          .filter(test => test.tags.includes("nominal-contextual")));
      assert.equal(contextualNominalTests.length, 2);
      run("edit", "def", "test-struct.main/nominal-replay", "--input-format", "json-ast", "--code",
        JSON.stringify(["defn", "nominal-replay", [], ...contextualNominalTests.map(test => test.code), "&unit"]));
      run("edit", "schema", "test-struct.main/nominal-replay", "--input-format", "cirru", "--code",
        "quote $ Fn (-> Unit)");
      const contextualNominalEntry = ["--init-fn", "test-struct.main/nominal-replay", "--reload-fn", "test-struct.main/nominal-replay"];
      run(...contextualNominalEntry);
      const contextualNominalOutput = join(project, "nominal-js");
      run(...contextualNominalEntry, "--emit-path", contextualNominalOutput, "js");
      (await import(pathToFileURL(join(contextualNominalOutput, "test-struct.main.mjs")).href)).nominal_replay();
      // A bare `:count` value is wrapped in `Some` (#2652), so a wrong field
      // carries a payload of the wrong type.
      for (const [label, body] of [
        ["generic-wrong-field", "read-context-box $ {} (:value 1) (:count |wrong)"],
        ["concrete-wrong-field", "read-number-box $ {} (:value 1) (:count |wrong)"],
        ["wrong-option-payload", "read-context-box $ {} (:value 1) (:count $ Option :some |wrong)"],
        // `:count` is Option and may be omitted (#2482); `:value` is required.
        ["missing-required-field", "read-number-box $ {} (:count $ Option :none)"],
        ["unknown-field", "read-context-box $ {} (:value 1) (:count $ Option :none) (:extra 1)"],
        ["concrete-generic-mismatch", "read-number-box $ {} (:value |wrong) (:count $ Option :none)"],
        ["loose-wrong-field", "read-context-box $ ?{} :value 1 :count |wrong"],
      ]) {
        const target = "test-struct.main/nominal-rejected";
        run("edit", "def", target, "--overwrite", "--input-format", "cirru", "--code",
          `quote $ defn nominal-rejected () $ ${body}`);
        run("edit", "schema", target, "--input-format", "cirru", "--code",
          "quote $ Fn (-> Number)");
        const original = await readFile(snapshot);
        const diagnostic = /E_FN_ARG_TYPE_MISMATCH|E_CALL_ARGUMENT_MISMATCH|E_CALL_ARGUMENT_UNPROVEN|map-to-struct rewrite skipped/;
        for (const mode of [["--check-only"], [], ["js"]]) {
          const output = join(project, `nominal-${label}-${mode[0] ?? "native"}`);
          const rejected = spawnSync(binary, [snapshot, "--init-fn", target, "--reload-fn", target,
            "--emit-path", output, ...mode], options);
          if (rejected.error) throw rejected.error;
          assert.equal(rejected.status, 1, `${label}\n${rejected.stdout}\n${rejected.stderr}`);
          assert.match(`${rejected.stdout}\n${rejected.stderr}`, diagnostic);
          assert.deepEqual(await readFile(snapshot), original);
          if (mode[0] === "js") {
            await assertRejectedArtifacts(output, label, diagnostic, true);
          }
        }
      }
      run("edit", "rm-def", "test-struct.main/nominal-rejected");
      // Validate each stored member before homogeneous synthesis erases a mixed
      // literal. The same source tests must survive native and JS compilation.
      run("test", "--tag", "collection-proof", "--require-match");
      const collectionOwners = ["NullableNumberStore", "NullableEventStore", "NullableLiteralStore",
        "nullable-literal-return", "nullish-literal-list", "checked-literal-alias"];
      const collectionTests = collectionOwners.flatMap(name =>
        JSON.parse(run("query", "def", `test-struct.main/${name}`, "--format", "json")).data.tests
          .filter(test => test.tags.includes("collection-proof")));
      assert.equal(collectionTests.length, 7);
      for (const [name, rule] of [["nullable-literal-return", "concrete-return-proof-v1"],
        ["nullish-literal-list", "concrete-return-proof-v1"], ["checked-literal-alias", "assert-type-proof-v1"]]) {
        const before = await readFile(snapshot);
        run("fix", "--rule", rule, "--ns", "test-struct.main", "--def", name, "--format", "edn");
        assert.deepEqual(await readFile(snapshot), before);
      }
      run("edit", "def", "test-struct.main/collection-replay", "--input-format", "json-ast", "--code",
        JSON.stringify(["defn", "collection-replay", [], ...collectionTests.map(test => test.code), "&unit"]));
      run("edit", "schema", "test-struct.main/collection-replay", "--input-format", "cirru", "--code",
        "quote $ Fn (-> Unit)");
      const collectionEntry = ["--init-fn", "test-struct.main/collection-replay", "--reload-fn", "test-struct.main/collection-replay"];
      run(...collectionEntry);
      const collectionOutput = join(project, "collection-js");
      run(...collectionEntry, "--emit-path", collectionOutput, "js");
      (await import(pathToFileURL(join(collectionOutput, "test-struct.main.mjs")).href)).collection_replay();
      for (const [label, parameters, argumentTypes, body] of [
        ["mixed-wrong-payload", [], "[]", "NullableNumberStore :values ({} (:live |wrong) (:absent nil)) :nested ([])"],
        ["mixed-wrong-key", [], "[]", "NullableNumberStore :values ({} (|live 7) (:absent nil)) :nested ([])"],
        ["nested-wrong-payload", [], "[]", "NullableLiteralStore :items ([]) :unique (#{}) :nested ({} (:group ([] ({} (:live |wrong) (:absent nil)))))"],
        ["list-wrong-payload", [], "[]", "NullableLiteralStore :items ([] 7 |wrong nil) :unique (#{}) :nested ({})"],
        ["set-wrong-payload", [], "[]", "NullableLiteralStore :items ([]) :unique (#{} 7 |wrong nil) :nested ({})"],
        ["mixed-wrong-callback-input", [], "[]", "NullableEventStore :handlers ({} (:click (fn (value) (hint-fn $ {} (:args ([] String)) (:return Unit)) &unit)) (:focus nil))"],
        ["mixed-wrong-callback-return", [], "[]", "NullableEventStore :handlers ({} (:click (fn (value) (hint-fn $ {} (:args ([] Number)) (:return Number)) 1)) (:focus nil))"],
        ["mixed-wrong-callback-arity", [], "[]", "NullableEventStore :handlers ({} (:click (fn (left right) (hint-fn $ {} (:args ([] Number Number)) (:return Unit)) &unit)) (:focus nil))"],
        ["mixed-open-callback", ["callback"], "[] 'AnyFn", "NullableEventStore :handlers ({} (:click callback) (:focus nil))"],
        ["mixed-open-member", ["raw"], "[] 'Dynamic", "NullableNumberStore :values ({} (:live raw) (:absent nil)) :nested ([])"],
        ["mixed-optional-member", [], "[]", "NullableNumberStore :values ({} (:live (&parse-float |1)) (:absent nil)) :nested ([])"],
        ["open-container", ["values"], "[] $ :: 'Map 'Tag 'Dynamic", "NullableNumberStore :values values :nested ([])"],
        ["alias-contract-confusion", [], "[]", "NullableNumberStore :values (let ((values ({} (:live 7) (:absent nil)))) ({} (:nested values) (:absent nil))) :nested ([])"],
        ["alias-shadowed-member", ["raw"], "[] 'Dynamic", "NullableNumberStore :values (let ((values ({} (:live 7) (:absent nil)))) (let ((values raw)) ({} (:live values) (:absent nil)))) :nested ([])"],
      ]) {
        const target = "test-struct.main/collection-rejected";
        run("edit", "def", target, "--overwrite", "--input-format", "json-ast", "--code",
          JSON.stringify(["defn", "collection-rejected", parameters, JSON.parse(run("cirru", "parse", "-e", body))]));
        run("edit", "schema", target, "--input-format", "cirru", "--code",
          `quote $ :: 'Fn $ {} (:args $ ${argumentTypes}) (:return 'Dynamic)${argumentTypes.includes("'Any") ? " (:open :reflect)" : ""}`);
        const before = await readFile(snapshot);
        for (const mode of [["--check-only"], ["js"]]) {
          const output = join(project, `collection-${label}-${mode[0] === "js" ? "js" : "native"}`);
          const rejected = spawnSync(binary, [snapshot, "--init-fn", target, "--reload-fn", target,
            "--emit-path", output, ...mode], options);
          if (rejected.error) throw rejected.error;
          assert.equal(rejected.status, 1, `${label}\n${rejected.stdout}\n${rejected.stderr}`);
          assert.match(`${rejected.stdout}\n${rejected.stderr}`, /E_FN_ARG_TYPE_MISMATCH/);
          assert.deepEqual(await readFile(snapshot), before);
          if (mode[0] === "js") await assertRejectedArtifacts(output, label, /E_FN_ARG_TYPE_MISMATCH/, true);
        }
      }
      for (const [label, parameters, argumentTypes, member] of [
        ["asserted-wrong-member", [], "[]", "|wrong"],
        ["asserted-open-member", ["raw"], "[] 'Dynamic", "raw"],
      ]) {
        const target = "test-struct.main/collection-rejected";
        run("edit", "def", target, "--overwrite", "--input-format", "cirru", "--code",
          `quote $ defn collection-rejected (${parameters.join(" ")}) $ assert-type ({} (:live ${member}) (:absent nil)) $ :: 'Map 'Tag $ :: 'JsNullish 'Number`);
        run("edit", "schema", target, "--input-format", "cirru", "--code",
          `quote $ :: 'Fn $ {} (:args $ ${argumentTypes}) (:return 'Dynamic)${argumentTypes.includes("'Any") ? " (:open :reflect)" : ""}`);
        const before = await readFile(snapshot);
        const rejected = spawnSync(binary, [snapshot, "fix", "--rule", "assert-type-proof-v1", "--ns", "test-struct.main",
          "--def", "collection-rejected", "--format", "edn"], options);
        if (rejected.error) throw rejected.error;
        assert.equal(rejected.status, 1, `${label}\n${rejected.stdout}\n${rejected.stderr}`);
        assert.match(`${rejected.stdout}\n${rejected.stderr}`, /E_ASSERT_TYPE_UNPROVEN|E_ASSERT_TYPE_MISMATCH/);
        assert.deepEqual(await readFile(snapshot), before);
      }
      // Empty constructors prove only their own container family. Replay the
      // attached contracts, including the real consumer's typed Set accumulator.
      run("test", "--tag", "empty-container-proof", "--require-match");
      const emptyOwners = ["empty-list-proof", "empty-set-proof", "empty-map-proof", "collect-unique-proof"];
      const emptyTests = emptyOwners.flatMap(name =>
        JSON.parse(run("query", "def", `test-struct.main/${name}`, "--format", "json")).data.tests
          .filter(test => test.tags.includes("empty-container-proof")));
      assert.equal(emptyTests.length, 4);
      for (const name of emptyOwners) {
        const before = await readFile(snapshot);
        for (const rule of ["assert-type-proof-v1", "concrete-return-proof-v1", "callable-contract-proof-v1"]) {
          run("fix", "--rule", rule, "--ns", "test-struct.main", "--def", name, "--format", "edn");
          assert.deepEqual(await readFile(snapshot), before);
        }
      }
      run("edit", "def", "test-struct.main/empty-replay", "--input-format", "json-ast", "--code",
        JSON.stringify(["defn", "empty-replay", [], ...emptyTests.map(test => test.code), "&unit"]));
      run("edit", "schema", "test-struct.main/empty-replay", "--input-format", "cirru", "--code",
        "quote $ Fn (-> Unit)");
      const emptyEntry = ["--init-fn", "test-struct.main/empty-replay", "--reload-fn", "test-struct.main/empty-replay"];
      run(...emptyEntry);
      const emptyOutput = join(project, "empty-js");
      run(...emptyEntry, "--emit-path", emptyOutput, "js");
      (await import(pathToFileURL(join(emptyOutput, "test-struct.main.mjs")).href)).empty_replay();
      // A Dynamic input may happen to be empty at runtime, but its schema is not
      // emptiness proof. Nonempty open members and shadowed aliases stay rejected.
      for (const [body, inputType, resultType] of [
        [", raw", ":: 'List 'Dynamic", ":: 'List 'Number"],
        [", raw", ":: 'Set 'Dynamic", ":: 'Set 'Number"],
        [", raw", ":: 'Map 'Tag 'Dynamic", ":: 'Map 'Tag 'String"],
        ["[] raw", "'Dynamic", ":: 'List 'Number"],
        ["#{} raw", "'Dynamic", ":: 'Set 'Number"],
        ["&{} :value raw", "'Dynamic", ":: 'Map 'Tag 'String"],
        ["let ((values (#{}))) (let ((values raw)) , values)", "'Dynamic", ":: 'Set 'String"],
      ]) {
        run("edit", "def", "test-struct.main/collection-rejected", "--overwrite", "--input-format", "cirru", "--code",
          `quote $ defn collection-rejected (raw) $ ${body}`);
        run("edit", "schema", "test-struct.main/collection-rejected", "--input-format", "cirru", "--code",
          `quote $ :: 'Fn $ {} (:args ([] ${inputType.startsWith("::") ? `(${inputType})` : inputType})) (:return $ ${resultType})`);
        const before = await readFile(snapshot);
        const rejected = spawnSync(binary, [snapshot, "fix", "--rule", "concrete-return-proof-v1", "--ns", "test-struct.main",
          "--def", "collection-rejected", "--format", "edn"], options);
        if (rejected.error) throw rejected.error;
        assert.equal(rejected.status, 1, `${body}\n${rejected.stdout}\n${rejected.stderr}`);
        assert.match(`${rejected.stdout}\n${rejected.stderr}`, /E_FN_RETURN_UNPROVEN/);
        assert.deepEqual(await readFile(snapshot), before);
      }
      for (const body of ["assert-type (#{}) $ :: 'List 'String", "assert-type ([]) $ :: 'Set 'String",
        "assert-type (&{}) 'Number", "assert-type (#{} |wrong) $ :: 'Set 'Number"]) {
        run("edit", "def", "test-struct.main/collection-rejected", "--overwrite", "--input-format", "cirru", "--code",
          `quote $ defn collection-rejected () $ ${body}`);
        run("edit", "schema", "test-struct.main/collection-rejected", "--input-format", "cirru", "--code",
          "quote $ Fn (-> Dynamic)");
        const before = await readFile(snapshot);
        const rejected = spawnSync(binary, [snapshot, "fix", "--rule", "assert-type-proof-v1", "--ns", "test-struct.main",
          "--def", "collection-rejected", "--format", "edn"], options);
        if (rejected.error) throw rejected.error;
        assert.equal(rejected.status, 1, `${body}\n${rejected.stdout}\n${rejected.stderr}`);
        assert.match(`${rejected.stdout}\n${rejected.stderr}`, /E_ASSERT_TYPE_MISMATCH/);
        assert.deepEqual(await readFile(snapshot), before);
      }
      // Adopting a Promise as the whole async return does not await a stored member.
      const pendingTarget = "test-struct.main/collection-rejected";
      run("edit", "def", pendingTarget, "--overwrite", "--input-format", "cirru", "--code",
        "quote $ defn collection-rejected () (hint-fn $ Fn (-> $ List Number) (:async)) $ let ((load $ fn (x) (hint-fn $ Fn Number (-> Number) (:async)) x)) $ [] $ load 1");
      run("edit", "schema", pendingTarget, "--input-format", "cirru", "--code",
        "quote $ Fn (-> $ List Number) (:async)");
      const pendingOriginal = await readFile(snapshot);
      const pendingAudit = spawnSync(binary, [snapshot, "fix", "--rule", "concrete-return-proof-v1", "--ns", "test-struct.main",
        "--def", "collection-rejected", "--format", "edn"], options);
      if (pendingAudit.error) throw pendingAudit.error;
      assert.equal(pendingAudit.status, 1, `${pendingAudit.stdout}\n${pendingAudit.stderr}`);
      assert.match(`${pendingAudit.stdout}\n${pendingAudit.stderr}`, /E_ASYNC_INVOCATION_REQUIRES_AWAIT/);
      assert.deepEqual(await readFile(snapshot), pendingOriginal);
      run("edit", "rm-def", pendingTarget);
      // Check the stored exits, not a nullable join masquerading as a conversion.
      const returnNames = ["nullable-choice", "nullable-reversed-choice", "nullable-match", "nullable-let-choice",
        "nullable-shadow-choice", "nullable-callback-choice", "nullable-raised-choice"];
      run("test", "--tag", "contextual-proof", "--require-match");
      const contextualTests = returnNames.flatMap(name =>
        JSON.parse(run("query", "def", `test-struct.main/${name}`, "--format", "json")).data.tests
          .filter(test => test.tags.includes("contextual-proof")));
      assert.equal(contextualTests.length, 7);
      for (const name of returnNames) {
        const before = await readFile(snapshot);
        run("fix", "--rule", "concrete-return-proof-v1", "--ns", "test-struct.main", "--def", name, "--format", "edn");
        assert.deepEqual(await readFile(snapshot), before);
      }
      run("edit", "def", "test-struct.main/contextual-replay", "--input-format", "json-ast", "--code",
        JSON.stringify(["defn", "contextual-replay", [], ...contextualTests.map(test => test.code), "&unit"]));
      run("edit", "schema", "test-struct.main/contextual-replay", "--input-format", "cirru", "--code",
        "quote $ Fn (-> Unit)");
      const contextualEntry = ["--init-fn", "test-struct.main/contextual-replay", "--reload-fn", "test-struct.main/contextual-replay"];
      run(...contextualEntry);
      const contextualOutput = join(project, "contextual-js");
      run(...contextualEntry, "--emit-path", contextualOutput, "js");
      (await import(pathToFileURL(join(contextualOutput, "test-struct.main.mjs")).href)).contextual_replay();
      const nullableNumber = ":: 'JsNullish 'Number";
      const nullableCallback = ":: 'JsNullish 'test-struct.main/NullableEventHandler";
      for (const [label, parameters, argumentTypes, body, resultType, definite, diagnostic = /E_FN_RETURN_TYPE_MISMATCH/] of [
        ["wrong-live-payload", [], "[]", "if flag |bad nil", nullableNumber, true],
        ["wrong-reversed-payload", [], "[]", "if flag nil |bad", nullableNumber, true],
        ["two-arg-if-unit-branch", [], "[]", "if flag 7", nullableNumber, true, /E_BRANCH_TYPE_MISMATCH/],
        ["open-live-payload", ["raw"], "[] 'Dynamic", "if flag raw nil", nullableNumber, false],
        ["alias-shadow", ["raw"], "[] 'Dynamic", "let ((selected (nil->option (if flag 7 nil)))) (let ((selected raw)) selected)", nullableNumber, false],
        ["match-shadow", ["raw"], "[] $ :: 'Option 'Dynamic", "let ((selected (nil->option (if flag 7 nil)))) (match raw ((:some selected) selected) ((:none) nil))", nullableNumber, false],
        ["nullish-elimination", ["raw"], `[] $ ${nullableNumber}`, "if flag raw 7", "'Number", true],
        ["stored-optional", [], "[]", "&parse-float |1", nullableNumber, true],
        ["wrong-callback-input", [], "[]", "if flag (fn (value) (hint-fn $ {} (:args ([] 'String)) (:return 'Unit)) &unit) nil", nullableCallback, true],
        ["wrong-callback-return", [], "[]", "if flag (fn (value) (hint-fn $ {} (:args ([] 'Number)) (:return 'Number)) 1) nil", nullableCallback, true],
        ["wrong-callback-arity", [], "[]", "if flag (fn (left right) (hint-fn $ {} (:args ([] 'Number 'Number)) (:return 'Unit)) &unit) nil", nullableCallback, true],
        ["open-callback", ["raw"], "[] 'AnyFn", "if flag raw nil", nullableCallback, false],
        ["recursive-cycle", ["value"], "[] 'Number", "recur flag value", nullableNumber, false],
      ]) {
        const target = "test-struct.main/contextual-rejected";
        run("edit", "def", target, "--overwrite", "--input-format", "json-ast", "--code",
          JSON.stringify(["defn", "contextual-rejected", ["flag", ...parameters], JSON.parse(run("cirru", "parse", "-e", body))]));
        run("edit", "schema", target, "--input-format", "json-ast", "--code",
          JSON.stringify(["::", "'Fn", ["{}", [":args", ["[]", "'Bool", ...JSON.parse(run("cirru", "parse", "-e", argumentTypes)).slice(1)]],
            [":return", resultType.startsWith("::") ? JSON.parse(run("cirru", "parse", "-e", resultType)) : resultType],
            ...(`${argumentTypes} ${resultType}`.includes("'Any") ? [[":open", ":reflect"]] : [])]]));
        const original = await readFile(snapshot);
        const audit = spawnSync(binary, [snapshot, "fix", "--rule", "concrete-return-proof-v1", "--ns", "test-struct.main",
          "--def", "contextual-rejected", "--format", "edn"], options);
        if (audit.error) throw audit.error;
        assert.equal(audit.status, 1, `${label}\n${audit.stdout}\n${audit.stderr}`);
        assert.match(`${audit.stdout}\n${audit.stderr}`, new RegExp(`E_FN_RETURN_UNPROVEN|${diagnostic.source}`));
        assert.deepEqual(await readFile(snapshot), original);
        // Ordinary compilation retains its migration policy for open returns,
        // while definite contradictions must fail on both existing backends.
        if (definite) {
          for (const mode of [["--check-only"], ["js"]]) {
            const output = join(project, `contextual-${label}-${mode[0] === "js" ? "js" : "native"}`);
            const rejected = spawnSync(binary, [snapshot, "--init-fn", target, "--reload-fn", target,
              "--emit-path", output, ...mode], options);
            if (rejected.error) throw rejected.error;
            assert.equal(rejected.status, 1, `${label}\n${rejected.stdout}\n${rejected.stderr}`);
            assert.match(`${rejected.stdout}\n${rejected.stderr}`, diagnostic);
            assert.deepEqual(await readFile(snapshot), original);
            if (mode[0] === "js") await assertRejectedArtifacts(output, label, diagnostic, true);
          }
        }
      }
      run("edit", "rm-def", "test-struct.main/contextual-rejected");
      run("test", "--tag", "js-nullish-container", "--require-match");
      const nullishTests = ["NullableNumberStore", "NullableEventStore"].flatMap(name =>
        JSON.parse(run("query", "def", `test-struct.main/${name}`, "--format", "json")).data.tests
          .filter(test => test.tags.includes("js-nullish-container")));
      assert.equal(nullishTests.length, 5);
      run("edit", "def", "test-struct.main/nullish-replay", "--input-format", "json-ast", "--code",
        JSON.stringify(["defn", "nullish-replay", [], ...nullishTests.map(test => test.code), "&unit"]));
      run("edit", "schema", "test-struct.main/nullish-replay", "--input-format", "cirru", "--code",
        "quote $ Fn (-> Unit)");
      const nullishEntry = ["--init-fn", "test-struct.main/nullish-replay", "--reload-fn", "test-struct.main/nullish-replay"];
      run(...nullishEntry);
      const nullishOutput = join(project, "nullish-js");
      run(...nullishEntry, "--emit-path", nullishOutput, "js");
      (await import(pathToFileURL(join(nullishOutput, "test-struct.main.mjs")).href)).nullish_replay();
      run("edit", "def", "test-struct.main/ConcreteNumberStore", "--input-format", "cirru", "--code",
        "quote $ defstruct ConcreteNumberStore $ :values $ :: Map Tag Number");
      run("edit", "schema", "test-struct.main/ConcreteNumberStore", "--input-format", "cirru", "--code", "quote 'StructDef");
      run("edit", "def", "test-struct.main/NullableRefStore", "--input-format", "cirru", "--code",
        "quote $ defstruct NullableRefStore $ :cell $ :: Ref $ :: JsNullish Number");
      run("edit", "schema", "test-struct.main/NullableRefStore", "--input-format", "cirru", "--code", "quote 'StructDef");
      run("edit", "def", "test-struct.main/NullableInputCallbackStore", "--input-format", "cirru", "--code",
        "quote $ defstruct NullableInputCallbackStore $ :handlers $ :: Map Tag $ :: JsNullish $ :: Fn $ {} (:args $ [] $ :: JsNullish Number) (:return Unit)");
      run("edit", "schema", "test-struct.main/NullableInputCallbackStore", "--input-format", "cirru", "--code", "quote 'StructDef");
      for (const [label, args, body, schema] of [
        ["wrong-payload", [], "NullableNumberStore :values ({} (:a |wrong)) :nested ([])", ":: 'Fn $ {} (:args ([])) (:return 'Dynamic)"],
        ["open-members", ["values"], "NullableNumberStore :values values :nested ([])", ":: 'Fn $ {} (:args $ [] $ :: 'Map 'Tag 'Dynamic) (:return 'Dynamic)"],
        ["wrong-key", [], "NullableNumberStore :values ({} (|a 1)) :nested ([])", ":: 'Fn $ {} (:args ([])) (:return 'Dynamic)"],
        ["wrong-callback-input", [], "NullableEventStore :handlers $ {} $ :click $ fn (value) (hint-fn $ {} (:args $ [] 'String) (:return 'Unit)) &unit", ":: 'Fn $ {} (:args ([])) (:return 'Dynamic)"],
        ["wrong-callback-return", [], "NullableEventStore :handlers $ {} $ :click $ fn (value) (hint-fn $ {} (:args $ [] 'Number) (:return 'Number)) 1", ":: 'Fn $ {} (:args ([])) (:return 'Dynamic)"],
        ["wrong-callback-arity", [], "NullableEventStore :handlers $ {} $ :click $ fn (left right) (hint-fn $ {} (:args $ [] 'Number 'Number) (:return 'Unit)) &unit", ":: 'Fn $ {} (:args ([])) (:return 'Dynamic)"],
        ["narrower-callback-input", [], "NullableInputCallbackStore :handlers $ {} $ :click NullableEvent", ":: 'Fn $ {} (:args ([])) (:return 'Dynamic)"],
        ["erased-callback", ["callback"], "NullableEventStore :handlers $ {} (:click callback)", ":: 'Fn $ {} (:args $ [] 'AnyFn) (:return 'Dynamic) (:open :reflect)"],
        ["nullable-elimination", ["values"], "ConcreteNumberStore :values values", ":: 'Fn $ {} (:args $ [] $ :: 'Map 'Tag $ :: 'JsNullish 'Number) (:return 'Dynamic)"],
        ["mutable-widening", ["cell"], "NullableRefStore :cell cell", ":: 'Fn $ {} (:args $ [] $ :: 'Ref 'Number) (:return 'Dynamic)"],
      ]) {
        run("edit", "def", "test-struct.main/nullish-rejected", "--overwrite", "--input-format", "json-ast", "--code",
          JSON.stringify(["defn", "nullish-rejected", args, JSON.parse(run("cirru", "parse", "-e", body))]));
        run("edit", "schema", "test-struct.main/nullish-rejected", "--input-format", "cirru", "--code", `quote $ ${schema}`);
        const original = await readFile(snapshot);
        for (const mode of [["--check-only"], ["js"]]) {
          const output = join(project, `nullish-${label}-${mode[0] === "js" ? "js" : "native"}`);
          const rejected = spawnSync(binary, [snapshot, "--init-fn", "test-struct.main/nullish-rejected",
            "--reload-fn", "test-struct.main/nullish-rejected", "--emit-path", output, ...mode], options);
          if (rejected.error) throw rejected.error;
          assert.equal(rejected.status, 1, `${label}\n${rejected.stdout}\n${rejected.stderr}`);
          assert.match(`${rejected.stdout}\n${rejected.stderr}`, /E_FN_ARG_TYPE_MISMATCH/);
          assert.deepEqual(await readFile(snapshot), original);
          if (mode[0] === "js") await assertRejectedArtifacts(output, label, /E_FN_ARG_TYPE_MISMATCH/, true);
        }
      }
      await copyFile("crates/calcit-core/cirru/calcit-core.cirru", snapshot);
      // Replay the attached open-value view contracts without inventing deep proof.
      run("test", "calcit.core/data-view", "--tag", "data-view", "--require-match");
      const dataView = JSON.parse(run("query", "def", "calcit.core/data-view", "--format", "json"));
      assert.deepEqual(dataView.diagnostics, []);
      const dataViewTests = dataView.data.tests.filter(test => test.tags.includes("data-view"));
      assert.deepEqual(dataViewTests.map(test => test.name).sort(), [
        "classifies-symbol-struct-ref", "classifies-values", "exhaustive-view", "lowered-match-agrees-with-enum-path",
        "preserves-shallow-payloads",
      ]);
      run("edit", "add-ns", "calcit.data-view-replay");
      run("edit", "def", "calcit.data-view-replay/run!", "--input-format", "json-ast", "--code",
        JSON.stringify(["defn", "run!", [], ...dataViewTests.map(test => test.code), "&unit"]));
      run("edit", "schema", "calcit.data-view-replay/run!", "--input-format", "cirru", "--code",
        "quote $ Fn (-> Unit) (:open :reflect)");
      const dataViewEntry = ["--init-fn", "calcit.data-view-replay/run!", "--reload-fn", "calcit.data-view-replay/run!"];
      run(...dataViewEntry);
      const dataViewOutput = join(project, "data-view-js");
      const openDataViewJs = spawnSync(binary, [snapshot, ...dataViewEntry, "--emit-path", dataViewOutput, "js"], options);
      assert.equal(openDataViewJs.status, 1, "Typed Core IR JS rejects open Dynamic data-view reflection");
      assert.match(openDataViewJs.stdout + openDataViewJs.stderr, /Dynamic/);
      run("edit", "def", "calcit.data-view-replay/number-only", "--input-format", "cirru", "--code",
        "quote $ defn number-only (x) (&+ x 1)");
      run("edit", "schema", "calcit.data-view-replay/number-only", "--input-format", "cirru", "--code",
        "quote $ Fn Number (-> Number)");
      run("edit", "def", "calcit.data-view-replay/RequiredNumber", "--input-format", "cirru", "--code",
        "quote $ defstruct RequiredNumber (:value Number)");
      run("edit", "schema", "calcit.data-view-replay/RequiredNumber", "--input-format", "cirru", "--code", "quote 'StructDef");
      for (const [label, body, diagnostic] of [
        ["wrong-scalar", "match (data-view |text) ((:string value) (number-only value)) (_ 0)", /E_FN_ARG_TYPE_MISMATCH/],
        ["open-list-element", "match (data-view ([] 1)) ((:list items) (do (RequiredNumber :value (&list:nth items 0)) 0)) (_ 0)", /E_FN_ARG_TYPE_MISMATCH/],
        ["non-exhaustive", "match (data-view 1) ((:number value) value)", /non-exhaustive|not exhaustive|W_MATCH/],
      ]) {
        run("edit", "def", "calcit.data-view-replay/rejected", "--overwrite", "--input-format", "cirru", "--code",
          `quote $ defn rejected () (${body})`);
        run("edit", "schema", "calcit.data-view-replay/rejected", "--input-format", "cirru", "--code",
          "quote $ Fn (-> Number) (:open :reflect)");
        const before = await readFile(snapshot);
        for (const mode of [["--check-only"], ["js"]]) {
          const output = join(project, `data-view-${label}-${mode[0] === "js" ? "js" : "native"}`);
          const result = spawnSync(binary, [snapshot, "--init-fn", "calcit.data-view-replay/rejected",
            "--reload-fn", "calcit.data-view-replay/rejected", "--emit-path", output, ...mode], options);
          if (result.error) throw result.error;
          assert.equal(result.status, 1, `${label}: ${result.stdout}\n${result.stderr}`);
          assert.match(`${result.stdout}\n${result.stderr}`, diagnostic);
          assert.deepEqual(await readFile(snapshot), before);
          if (mode[0] === "js") await assertRejectedArtifacts(output, label, diagnostic, true);
        }
      }
      await copyFile("crates/calcit-core/cirru/calcit-core.cirru", snapshot);
      // Open update implementation contracts must preserve precise receiver checks.
      run("edit", "add-ns", "calcit.update-proof");
      for (const [label, body] of [
        ["map-return", "update ({} (:n 1)) :n (fn (x) |wrong)"],
        ["list-return", "update ([] 1 2) 0 (fn (x) |wrong)"],
        ["list-index", "update ([] 1 2) |wrong inc"],
        ["struct-return", "let ((Point (defstruct Point (:n Number))) (p (Point :n 1))) (update p :n $ fn (x) |wrong)"],
      ]) {
        run("edit", "def", "calcit.update-proof/rejected", "--overwrite", "--input-format", "cirru", "--code",
          `quote $ defn rejected () (${body}) &unit`);
        run("edit", "schema", "calcit.update-proof/rejected", "--input-format", "cirru", "--code",
          "quote $ Fn (-> Unit)");
        const before = await readFile(snapshot);
        for (const mode of [["--check-only"], ["js"]]) {
          const output = join(project, `update-${label}-${mode[0] === "js" ? "js" : "native"}`);
          const result = spawnSync(binary, [snapshot, "--init-fn", "calcit.update-proof/rejected",
            "--reload-fn", "calcit.update-proof/rejected", "--emit-path", output, ...mode], options);
          if (result.error) throw result.error;
          assert.equal(result.status, 1, `${label}: ${result.stdout}\n${result.stderr}`);
          assert.match(`${result.stdout}\n${result.stderr}`, /E_FN_ARG_TYPE_MISMATCH/);
          assert.deepEqual(await readFile(snapshot), before);
          if (mode[0] === "js") await assertRejectedArtifacts(output, label, /E_FN_ARG_TYPE_MISMATCH/, true);
        }
      }
      run("edit", "def", "calcit.update-proof/rejected", "--overwrite", "--input-format", "cirru", "--code",
        'quote $ defn rejected () (update (parse-cirru-edn "|{} (:n |wrong)") :n inc) &unit');
      const updateBefore = await readFile(snapshot);
      const updateRejected = spawnSync(binary, [snapshot, "fix", "--rule", "callable-contract-proof-v1", "--ns", "calcit.update-proof",
        "--def", "rejected", "--format", "json"], options);
      if (updateRejected.error) throw updateRejected.error;
      assert.equal(updateRejected.status, 1, `${updateRejected.stdout}\n${updateRejected.stderr}`);
      assert.ok(updateRejected.stdout.trim(), `update callback proof must return its diagnostic report\n${updateRejected.stderr}`);
      const updateAudit = JSON.parse(updateRejected.stdout);
      assert.ok(updateAudit.diagnostics.some(item => item.code === "E_CALL_ARGUMENT_UNPROVEN" && item.message.includes("argument 3")));
      assert.deepEqual(await readFile(snapshot), updateBefore);
    },
    async () => {
      await copyFile("crates/calcit-core/cirru/calcit-core.cirru", snapshot);
      const coreOriginal = await readFile(snapshot);
      run("fix", "--rule", "concrete-return-proof-v1", "--ns", "calcit.core", "--def", "every?", "--format", "edn");
      run("fix", "--rule", "concrete-return-proof-v1", "--ns", "calcit.core", "--def", "foldl-compare", "--format", "edn");
      assert.deepEqual(await readFile(snapshot), coreOriginal);
      run("test", "--tag", "assert-boundary", "--require-match");
      const response = JSON.parse(run("query", "def", "calcit.core/assert-type", "--format", "json"));
      assert.deepEqual(response.diagnostics, []);
      const tests = response.data.tests.filter(test => test.tags.includes("assert-boundary"));
      assert.equal(tests.length, 10);
      run("test", "calcit.core/hint-fn", "--tag", "return-boundary", "--require-match");
      const returnResponse = JSON.parse(run("query", "def", "calcit.core/hint-fn", "--format", "json"));
      assert.deepEqual(returnResponse.diagnostics, []);
      const returnTests = returnResponse.data.tests.filter(test => test.tags.includes("return-boundary"));
      assert.equal(returnTests.length, 3);
      run("test", "calcit.core/hint-fn", "--tag", "call-boundary", "--require-match");
      const callTests = returnResponse.data.tests.filter(test => test.tags.includes("call-boundary"));
      assert.equal(callTests.length, 19);
      run("test", "calcit.core/hint-fn", "--tag", "generic-call-proof", "--require-match");
      const genericTests = returnResponse.data.tests.filter(test => test.tags.includes("generic-call-proof"));
      assert.equal(genericTests.length, 1);
      run("test", "calcit.core/hint-fn", "--tag", "hint-value-boundary", "--require-match");
      const hintTests = returnResponse.data.tests.filter(test => test.tags.includes("hint-value-boundary"));
      assert.equal(hintTests.length, 3);
      run("test", "calcit.core/hint-fn", "--tag", "async-return-boundary", "--require-match");
      const asyncTests = returnResponse.data.tests.filter(test => test.tags.includes("async-return-boundary"));
      assert.equal(asyncTests.length, 1);
      run("test", "calcit.core/quote", "--tag", "quote-return-boundary", "--require-match");
      const quoteResponse = JSON.parse(run("query", "def", "calcit.core/quote", "--format", "json"));
      assert.deepEqual(quoteResponse.diagnostics, []);
      const quoteTests = quoteResponse.data.tests.filter(test => test.tags.includes("quote-return-boundary"));
      assert.equal(quoteTests.length, 3);
      run("test", "calcit.core/try-decode-map-as", "--tag", "ref-alias-boundary", "--require-match");
      const refResponse = JSON.parse(run("query", "def", "calcit.core/try-decode-map-as", "--format", "json"));
      const refTests = refResponse.data.tests.filter(test => test.tags.includes("ref-alias-boundary"));
      assert.equal(refTests.length, 2);
      run("edit", "add-ns", "calcit.assert-evidence");
      run("test", "calcit.core/foldl-compare", "--tag", "tail-return-proof", "--require-match");
      const tailResponse = JSON.parse(run("query", "def", "calcit.core/foldl-compare", "--format", "json"));
      const tailTests = tailResponse.data.tests.filter(test => test.tags.includes("tail-return-proof"));
      assert.equal(tailTests.length, 3);
      run("test", "calcit.core/recur", "--require-match");
      const recurResponse = JSON.parse(run("query", "def", "calcit.core/recur", "--format", "json"));
      const recurTests = recurResponse.data.tests;
      assert.deepEqual(recurTests.map(test => test.name), [
        "recurs-from-try-and-match-tail-positions",
        "recurs-from-match-tail-position",
      ]);
      assert.deepEqual(recurTests[1].code, recurTests[0].code[2]);
      run("test", "calcit.core/&str-spaced", "--tag", "tail-return-proof", "--require-match");
      const restResponse = JSON.parse(run("query", "def", "calcit.core/&str-spaced", "--format", "json"));
      const restTests = restResponse.data.tests.filter(test => test.tags.includes("tail-return-proof"));
      assert.equal(restTests.length, 1);
      run("test", "calcit.core/str-spaced", "--tag", "tail-return-proof", "--require-match");
      const formattingResponse = JSON.parse(run("query", "def", "calcit.core/str-spaced", "--format", "json"));
      const formattingTests = formattingResponse.data.tests.filter(test => test.tags.includes("tail-return-proof"));
      assert.equal(formattingTests.length, 1);
      run("test", "calcit.core/&list:map", "--tag", "generic-fold-proof", "--require-match");
      const mappingResponse = JSON.parse(run("query", "def", "calcit.core/&list:map", "--format", "json"));
      const mappingTests = mappingResponse.data.tests.filter(test => test.tags.includes("generic-fold-proof"));
      assert.equal(mappingTests.length, 1);
      run("test", "calcit.core/&enum:definition", "--tag", "nominal-definition-proof", "--require-match");
      const definitionResponse = JSON.parse(run("query", "def", "calcit.core/&enum:definition", "--format", "json"));
      const definitionTests = definitionResponse.data.tests.filter(test => test.tags.includes("nominal-definition-proof"));
      assert.equal(definitionTests.length, 1);
      run("test", "calcit.core/assert=", "--tag", "tail-return-proof", "--require-match");
      const assertionResponse = JSON.parse(run("query", "def", "calcit.core/assert=", "--format", "json"));
      const assertionTests = assertionResponse.data.tests.filter(test => test.tags.includes("tail-return-proof"));
      assert.equal(assertionTests.length, 1);
      run("test", "calcit.core/Result", "--tag", "nominal-branch-proof", "--require-match");
      const resultResponse = JSON.parse(run("query", "def", "calcit.core/Result", "--format", "json"));
      const resultTests = resultResponse.data.tests.filter(test => test.tags.includes("nominal-branch-proof"));
      assert.equal(resultTests.length, 1);
      run("test", "--tag", "checked-exit-proof", "--require-match");
      const exitResponse = JSON.parse(run("query", "def", "calcit.core/hint-fn", "--format", "json"));
      const exitTests = exitResponse.data.tests.filter(test => test.tags.includes("checked-exit-proof"));
      const getResponse = JSON.parse(run("query", "def", "calcit.core/get", "--format", "json"));
      const getTests = getResponse.data.tests.filter(test => test.tags.includes("checked-exit-proof"));
      assert.equal(exitTests.length, 1);
      assert.equal(getTests.length, 1);
      run("test", "calcit.core/&list:apply", "--require-match");
      const applyResponse = JSON.parse(run("query", "def", "calcit.core/&list:apply", "--format", "json"));
      const applyTests = applyResponse.data.tests.filter(test => test.name === "preserves-homogeneous-function-result-types");
      assert.equal(applyTests.length, 1);
      setBody([...tailTests, ...recurTests, ...restTests, ...genericTests, ...formattingTests, ...mappingTests, ...definitionTests, ...assertionTests, ...resultTests, ...exitTests, ...getTests, ...applyTests].map(test => test.code));
      run("edit", "schema", "calcit.assert-evidence/run-tests", "--input-format", "cirru", "--code",
        "quote $ Fn (-> Number) (:open :reflect)");
      run("config", "set", "init-fn", "calcit.assert-evidence/run-tests");
      run("config", "set", "reload-fn", "calcit.assert-evidence/run-tests");
      run();
      const tailOutput = join(project, "tail-exits-js");
      const openTailJs = spawnSync(binary, [snapshot, "--emit-path", tailOutput, "js"], options);
      assert.equal(openTailJs.status, 1, "Typed Core IR JS rejects open Dynamic FsPath get test");
      assert.match(openTailJs.stdout + openTailJs.stderr, /Dynamic/);
      setBody([...tailTests, ...recurTests, ...restTests, ...genericTests, ...formattingTests, ...mappingTests, ...definitionTests, ...assertionTests, ...resultTests, ...exitTests, ...applyTests].map(test => test.code));
      run("--emit-path", tailOutput, "js");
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
      run("edit", "def", "calcit.assert-evidence/tail-step", "--input-format", "json-ast", "--code",
        JSON.stringify(["defn", "tail-step", ...stepCode.slice(1)]));
      run("edit", "schema", "calcit.assert-evidence/tail-step", "--input-format", "json-ast", "--code",
        JSON.stringify(stepCode[2][1][0] === "quote" ? stepCode[2][1][1] : stepCode[2][1]));
      setBody([["assert=", "0", ["tail-step", "4"]]]);
      assert.equal(await runTailWasm(join(project, "tail-exits-wasm")), 1);
      // A common input context cannot invent a common concrete output for the
      // members of a function list, including independently open callback bodies.
      for (const [name, callbacks] of [
        ["mixed-callable-outputs", [["fn", ["x"], ["str", "x"]], ["fn", ["x"], ["+", "x", "1"]]]],
        ["open-callable-output", [["fn", ["x"], ["parse-cirru-edn", "|1"]]]],
      ]) {
        setBody([["assert-type", [".apply", ["[]", "1", "2"], ["[]", ...callbacks]], ["::", "'List", "'String"]]]);
        const original = await readFile(snapshot);
        const rejected = spawnSync(binary, [snapshot, "fix", "--rule", "assert-type-proof-v1", "--ns", "calcit.assert-evidence", "--def", "run-tests", "--format", "edn"], options);
        if (rejected.error) throw rejected.error;
        assert.equal(rejected.status, 1, `${name}\n${rejected.stdout}\n${rejected.stderr}`);
        assert.match(`${rejected.stdout}\n${rejected.stderr}`, /E_ASSERT_TYPE_UNPROVEN|E_ASSERT_TYPE_MISMATCH|E_ERASED_GENERIC_RELATION|E_CALL_ARGUMENT_UNPROVEN/);
        assert.deepEqual(await readFile(snapshot), original);
      }
      setBody([["str-spaced"]]);
      const zeroArgumentOriginal = await readFile(snapshot);
      for (const mode of [[], ["--check-only"], ["js"], ["wasm"], ["wasi"]]) {
        const destination = join(project, `empty-format-${mode[0] ?? "native"}`);
        const rejected = spawnSync(binary, [snapshot, "--emit-path", destination, ...mode], options);
        if (rejected.error) throw rejected.error;
        assert.equal(rejected.status, 1, `${rejected.stdout}\n${rejected.stderr}`);
        const arityDiagnostic = mode.includes("js")
          ? await readFile(join(destination, "calcit.build-errors.mjs"), "utf8")
          : rejected.stderr;
        assert.match(arityDiagnostic, /lack of args in str-spaced/);
        assert.deepEqual(await readFile(snapshot), zeroArgumentOriginal);
        await assert.rejects(readFile(join(destination, "program.wasm")), { code: "ENOENT" });
      }
      run("test", "calcit.core/&list:foldl-shortcut", "--tag", "shortcut-fold-proof", "--require-match");
      const shortcutResponse = JSON.parse(run("query", "def", "calcit.core/&list:foldl-shortcut", "--format", "json"));
      const shortcutTests = shortcutResponse.data.tests.filter(test => test.tags.includes("shortcut-fold-proof"));
      assert.equal(shortcutTests.length, 5);
      const openFoldTests = shortcutResponse.data.tests.filter(test => test.tags.includes("open-fold-proof"));
      assert.equal(openFoldTests.length, 3);
      run("test", "calcit.core/&list:foldl-shortcut", "--tag", "open-fold-proof", "--require-match");
      // Audit the typed boundary independently of assert='s generic equality
      // implementation, whose separate core proof obligations remain visible.
      const directShortcutTests = shortcutTests.filter(test => ["proven-shortcut-bool", "shortcut-empty-default", "shortcut-right-order"].includes(test.name));
      assert.equal(directShortcutTests.length, 3);
      setBody(directShortcutTests.map(test => test.code.slice(0, -1)));
      run("edit", "schema", "calcit.assert-evidence/run-tests", "--input-format", "cirru", "--code",
        "quote $ Fn (-> Number) (:open :reflect)");
      run("config", "set", "init-fn", "calcit.assert-evidence/run-tests");
      run("config", "set", "reload-fn", "calcit.assert-evidence/run-tests");
      run("fix", "--rule", "concrete-return-proof-v1", "--ns", "calcit.assert-evidence", "--def", "run-tests", "--format", "edn");
      setBody(shortcutTests.map(test => test.code));
      const shortcutWasmOutput = join(project, "shortcut-wasm");
      run("wasm", "--emit-path", shortcutWasmOutput);
      const shortcutModule = new WebAssembly.Module(await readFile(join(shortcutWasmOutput, "program.wasm")));
      const shortcutImports = {};
      for (const item of WebAssembly.Module.imports(shortcutModule)) {
        assert.equal(item.kind, "function");
        shortcutImports[item.module] ??= {};
        shortcutImports[item.module][item.name] = () => { throw new Error(`unexpected shortcut import ${item.module}.${item.name}`); };
      }
      assert.equal(new WebAssembly.Instance(shortcutModule, shortcutImports).exports["run-tests"](), 1);
      run();
      const shortcutOutput = join(project, "shortcut-js-out");
      run("--emit-path", shortcutOutput, "js");
      const shortcutGenerated = await import(pathToFileURL(join(shortcutOutput, "calcit.assert-evidence.mjs")).href);
      assert.equal(shortcutGenerated.run_tests(), 1);
      for (const [name, defaultValue, callback, items = ["[]", "1", "2"]] of [
        ["wrong-payload", "0", ["fn", ["acc", "item"], ["::", "true", "|bad"]]],
        ["wrong-control", "0", ["fn", ["acc", "item"], ["::", "1", "acc"]]],
        ["missing-payload", "0", ["fn", ["acc", "item"], ["::", "true"]]],
        ["wrong-default", "|bad", ["fn", ["acc", "item"], ["::", "true", "acc"]]],
        ["open-payload", "0", ["fn", ["acc", "item"], ["::", "true", ["parse-cirru-edn", "|do 1"]]]],
        ["mixed-branches", "0", ["fn", ["acc", "item"], ["if", "item", ["::", "true", "acc"], ["::", "false", "|bad"]]], ["[]", "true", "false"]],
      ]) {
        setBody([["assert-type", ["&list:foldl-shortcut", items, "0", defaultValue, callback], "'Number"]]);
        const original = await readFile(snapshot);
        const rejected = spawnSync(binary, [snapshot, "fix", "--rule", "assert-type-proof-v1", "--ns", "calcit.assert-evidence", "--def", "run-tests", "--format", "edn"], options);
        if (rejected.error) throw rejected.error;
        assert.equal(rejected.status, 1, `${name}\n${rejected.stdout}\n${rejected.stderr}`);
        assert.match(`${rejected.stdout}\n${rejected.stderr}`, /E_ASSERT_TYPE_UNPROVEN|E_PROC_ARG_TYPE_MISMATCH|contradictory producer contract/);
        assert.deepEqual(await readFile(snapshot), original);
      }
      // A typed caller's name must not lend proof to a shadowing Dynamic local.
      for (const shadowBody of [
        ["let", [["payload", ["parse-cirru-edn", "|do |bad"]]], ["::", "true", "payload"]],
        ["match", ["Option", ":some", ["parse-cirru-edn", "|do |bad"]], [[":some", "payload"], ["::", "true", "payload"]], [[":none"], ["::", "true", "acc"]]],
      ]) {
        run("edit", "def", "calcit.assert-evidence/shadow-proof", "--overwrite", "--input-format", "json-ast", "--code",
          JSON.stringify(["defn", "shadow-proof", ["payload"], ["&list:foldl-shortcut", ["[]", "1"], "0", "0", ["fn", ["acc", "item"], shadowBody]]]));
        run("edit", "schema", "calcit.assert-evidence/shadow-proof", "--input-format", "cirru", "--code",
          "quote $ Fn Number (-> Number)");
        const original = await readFile(snapshot);
        const rejected = spawnSync(binary, [snapshot, "fix", "--rule", "concrete-return-proof-v1", "--ns", "calcit.assert-evidence", "--def", "shadow-proof", "--format", "edn"], options);
        if (rejected.error) throw rejected.error;
        assert.equal(rejected.status, 1, `${rejected.stdout}\n${rejected.stderr}`);
        assert.match(`${rejected.stdout}\n${rejected.stderr}`, /E_FN_RETURN_UNPROVEN/);
        assert.deepEqual(await readFile(snapshot), original);
      }
      run("edit", "rm-def", "calcit.assert-evidence/shadow-proof");
      for (const [name, parameters, body, args, diagnostic] of [
        ["recursive-cycle", ["value"], ["recur", "value"], ["[]", "'Number"], /E_FN_RETURN_UNPROVEN/],
        ["reserved-raise-binding", ["raise"], ["raise", "|returns"], ["[]", ["::", "'Fn", ["{}", [":args", ["[]", "'String"]], [":return", "'String"]]]], /expected defn args to be symbols, got: \(&proc raise\)/],
      ]) {
        run("edit", "def", "calcit.assert-evidence/exit-proof", "--input-format", "json-ast", "--code",
          JSON.stringify(["defn", "exit-proof", parameters, body]));
        run("edit", "schema", "calcit.assert-evidence/exit-proof", "--input-format", "json-ast", "--code",
          JSON.stringify(["::", "'Fn", ["{}", [":args", args], [":return", "'Number"]]]));
        const original = await readFile(snapshot);
        const rejected = spawnSync(binary, [snapshot, "fix", "--rule", "concrete-return-proof-v1", "--ns", "calcit.assert-evidence", "--def", "exit-proof", "--format", "edn"], options);
        if (rejected.error) throw rejected.error;
        assert.equal(rejected.status, 1, `${name}\n${rejected.stdout}\n${rejected.stderr}`);
        assert.match(`${rejected.stdout}\n${rejected.stderr}`, diagnostic);
        assert.deepEqual(await readFile(snapshot), original);
        run("edit", "rm-def", "calcit.assert-evidence/exit-proof");
      }
      // A constructor's absent slot is not an actual Dynamic payload or open value.
      for (const [name, inputType, left, right] of [
        ["used-open-payload", "'Dynamic", ["Result", ":ok", "raw"], ["Result", ":err", "|failed"]],
        ["open-result-instance", ["::", "'Result", "'Dynamic", "'String"], "raw", ["Result", ":err", "|failed"]],
        ["same-variant-open-payload", "'Dynamic", ["Result", ":ok", "1"], ["Result", ":ok", "raw"]],
      ]) {
        run("edit", "def", "calcit.assert-evidence/open-result", "--input-format", "json-ast", "--code",
          JSON.stringify(["defn", "open-result", ["raw", "flag"], ["if", "flag", left, right]]));
        run("edit", "schema", "calcit.assert-evidence/open-result", "--input-format", "json-ast", "--code",
          JSON.stringify(["::", "'Fn", ["{}", [":args", ["[]", inputType, "'Bool"]], [":return", ["::", "'Result", "'Number", "'String"]]]]));
        const original = await readFile(snapshot);
        const rejected = spawnSync(binary, [snapshot, "fix", "--rule", "concrete-return-proof-v1", "--ns", "calcit.assert-evidence", "--def", "open-result", "--format", "edn"], options);
        if (rejected.error) throw rejected.error;
        assert.equal(rejected.status, 1, `${name}\n${rejected.stdout}\n${rejected.stderr}`);
        assert.match(`${rejected.stdout}\n${rejected.stderr}`, /E_FN_RETURN_UNPROVEN/);
        assert.deepEqual(await readFile(snapshot), original);
        run("edit", "rm-def", "calcit.assert-evidence/open-result");
      }
      // A kind predicate on the value typed by the generic return variable narrows
      // that input without instantiating the variable (#2187): the guarded input and
      // its direct aliases keep `T`, while a new value of the guarded kind does not.
      // Unguarded exits and predicates on other values still owe the original contract (#1529).
      const genericReturnSchema = "quote $ Fn T Bool (-> T) (:generics T) (:open :reflect)";
      for (const [name, code, accepted, jsFfi] of [
        ["kind-refined", ["defn", "kind-refined", ["x", "flag"], ["if", ["list?", "x"], ["&list:rest", "x"], ["if", ["string?", "x"], ["&str:rest", "x"], ["raise", "|neither"]]]], false],
        ["kind-refined-binding", ["defn", "kind-refined-binding", ["x", "flag"], ["&let", ["open-x", "x"], ["if", ["list?", "x"], ["&list:rest", "x"], ["raise", "|not-list"]]]], false],
        ["kind-guarded-input", ["defn", "kind-guarded-input", ["x", "flag"], ["&let", ["open-x", "x"], ["if", ["list?", "x"], "x", ["raise", "|not-list"]]]], true],
        ["kind-other-value", ["defn", "kind-other-value", ["x", "flag"], ["if", ["list?", "flag"], ["&list:rest", "x"], "|text"]], false],
        ["kind-rebound-local", ["defn", "kind-rebound-local", ["x", "flag"], ["if", ["list?", "x"], ["&let", ["unused", ["set!", "x", "|text"]], "x"], ["if", ["string?", "x"], ["&str:rest", "x"], ["raise", "|neither"]]]], false, true],
        ["kind-unguarded-join", ["defn", "kind-unguarded-join", ["x", "flag"], ["if", "flag", ["[]", "1"], "|text"]], false],
      ]) {
        run("edit", "def", `calcit.assert-evidence/${name}`, "--overwrite", "--input-format", "json-ast", "--code", JSON.stringify(code));
        run("edit", "schema", `calcit.assert-evidence/${name}`, "--input-format", "cirru", "--code", genericReturnSchema);
        if (jsFfi) run("edit", "schema", `calcit.assert-evidence/${name}`, "--add-feature", "js-ffi");
        const original = await readFile(snapshot);
        const checked = spawnSync(binary, [snapshot, "fix", "--rule", "concrete-return-proof-v1", "--ns", "calcit.assert-evidence", "--def", name, "--format", "edn"], options);
        if (checked.error) throw checked.error;
        if (accepted) {
          assert.equal(checked.status, 0, `${name}\n${checked.stdout}\n${checked.stderr}`);
        } else {
          assert.equal(checked.status, 1, `${name}\n${checked.stdout}\n${checked.stderr}`);
          assert.match(`${checked.stdout}\n${checked.stderr}`, /E_FN_RETURN_UNPROVEN|E_ERASED_GENERIC_RELATION/, name);
        }
        assert.deepEqual(await readFile(snapshot), original);
        run("edit", "rm-def", `calcit.assert-evidence/${name}`);
      }
      // Known initial/default values do not prove an externally supplied reducer.
      run("edit", "def", "calcit.assert-evidence/open-shortcut", "--input-format", "json-ast", "--code",
        JSON.stringify(["defn", "open-shortcut", ["callback"], ["&list:foldl-shortcut", ["[]", "1"], "0", "0", "callback"]]));
      run("edit", "schema", "calcit.assert-evidence/open-shortcut", "--input-format", "cirru", "--code",
        "quote $ Fn AnyFn (-> Number) (:open :reflect)");
      const openShortcutOriginal = await readFile(snapshot);
      const openShortcut = spawnSync(binary, [snapshot, "fix", "--rule", "concrete-return-proof-v1", "--ns", "calcit.assert-evidence", "--def", "open-shortcut", "--format", "edn"], options);
      if (openShortcut.error) throw openShortcut.error;
      assert.equal(openShortcut.status, 1, `${openShortcut.stdout}\n${openShortcut.stderr}`);
      assert.match(`${openShortcut.stdout}\n${openShortcut.stderr}`, /E_FN_RETURN_UNPROVEN/);
      assert.deepEqual(await readFile(snapshot), openShortcutOriginal);
      run("edit", "rm-def", "calcit.assert-evidence/open-shortcut");
      setBody(refTests.map(test => test.code));
      run();
      const refOutput = join(project, "ref-alias-js");
      const openRefJs = spawnSync(binary, [snapshot, "--emit-path", refOutput, "js"], options);
      assert.equal(openRefJs.status, 1, "Typed Core IR JS rejects open Ref Dynamic alias test");
      assert.match(openRefJs.stdout + openRefJs.stderr, /Dynamic/);
      setBody([["try-decode-map-as", "nil", ["::", "'Ref", "'Number"]]]);
      const refWasmOutput = join(project, "ref-decode-wasm");
      const refWasm = spawnSync(binary, [snapshot, "wasm", "--emit-path", refWasmOutput], options);
      if (refWasm.error) throw refWasm.error;
      assert.notEqual(refWasm.status, 0, `${refWasm.stdout}\n${refWasm.stderr}`);
      assert.match(`${refWasm.stdout}\n${refWasm.stderr}`, /E_WASM_EDN_SHAPE: Ref\(\d+\) is not yet supported by the typed map decoder/);
      await assert.rejects(readFile(join(refWasmOutput, "program.wasm")), { code: "ENOENT" });
      // Decoding produces a new cell; proof must never narrow the original alias.
      run("edit", "def", "calcit.assert-evidence/alias-proof", "--input-format", "json-ast", "--code",
        JSON.stringify(["defn", "alias-proof", ["raw"], ["let", [["alias", "raw"]], ["match", ["try-decode-map-as", "raw", ["::", "'Ref", "'Number"]], [[":ok", "decoded"], ["assert-type", "alias", ["::", "'Ref", "'Number"]]], [[":err", "_"], "nil"]]]]));
      run("edit", "schema", "calcit.assert-evidence/alias-proof", "--input-format", "cirru", "--code",
        "quote $ Fn (Ref Dynamic) (-> Nil)");
      const aliasOriginal = await readFile(snapshot);
      const aliasProof = spawnSync(binary, [snapshot, "fix", "--rule", "assert-type-proof-v1", "--ns", "calcit.assert-evidence", "--def", "alias-proof", "--format", "edn"], options);
      if (aliasProof.error) throw aliasProof.error;
      assert.equal(aliasProof.status, 1, `${aliasProof.stdout}\n${aliasProof.stderr}`);
      assert.match(`${aliasProof.stdout}\n${aliasProof.stderr}`, /E_ASSERT_TYPE_UNPROVEN/);
      assert.deepEqual(await readFile(snapshot), aliasOriginal);
      run("edit", "rm-def", "calcit.assert-evidence/alias-proof");
      setBody(openFoldTests.map(test => test.code.slice(0, -1)));
      run("fix", "--rule", "concrete-return-proof-v1", "--ns", "calcit.assert-evidence", "--def", "run-tests", "--format", "edn");
      setBody(openFoldTests.map(test => test.code));
      run();
      const openFoldOutput = join(project, "open-fold-js");
      const openFoldJs = spawnSync(binary, [snapshot, "--emit-path", openFoldOutput, "js"], options);
      assert.equal(openFoldJs.status, 1, "Typed Core IR JS rejects open Dynamic fold helpers");
      assert.match(openFoldJs.stdout + openFoldJs.stderr, /Dynamic/);
      // Open input cannot lend member, callback, or payload evidence to the result.
      for (const [name, receiver, defaultValue, result, foldName = "&list:foldl-shortcut"] of [
        ["open-member", "xs", "0", ["::", "true", "item"]],
        ["open-wrong-payload", "xs", "0", ["::", "true", "|bad"]],
        ["open-wrong-default", "xs", "|bad", ["::", "true", "acc"]],
        ["known-invalid-receiver", "1", "0", ["::", "true", "acc"]],
        ["ordinary-open-member", "xs", null, "item", "foldl"],
      ]) {
        run("edit", "def", "calcit.assert-evidence/open-fold-bad", "--overwrite", "--input-format", "json-ast", "--code",
          JSON.stringify(["defn", "open-fold-bad", ["xs"], [foldName, receiver, "0", ...(defaultValue === null ? [] : [defaultValue]), ["fn", ["acc", "item"], result]]]));
        run("edit", "schema", "calcit.assert-evidence/open-fold-bad", "--input-format", "cirru", "--code",
          "quote $ Fn Dynamic (-> Number)");
        const original = await readFile(snapshot);
        const rejected = spawnSync(binary, [snapshot, "fix", "--rule", "concrete-return-proof-v1", "--ns", "calcit.assert-evidence", "--def", "open-fold-bad", "--format", "edn"], options);
        if (rejected.error) throw rejected.error;
        assert.equal(rejected.status, 1, `${name}\n${rejected.stdout}\n${rejected.stderr}`);
        assert.match(`${rejected.stdout}\n${rejected.stderr}`, /E_FN_RETURN_UNPROVEN|E_PROC_ARG_TYPE_MISMATCH|contradictory producer contract/);
        assert.deepEqual(await readFile(snapshot), original);
      }
      run("edit", "rm-def", "calcit.assert-evidence/open-fold-bad");
      setBody([...tests, ...returnTests, ...callTests, ...hintTests, ...asyncTests, ...quoteTests].map(test => test.code));
      run("edit", "schema", "calcit.assert-evidence/run-tests", "--input-format", "cirru", "--code",
        "quote $ Fn (-> Number) (:open :reflect)");
      run("config", "set", "init-fn", "calcit.assert-evidence/run-tests");
      run("config", "set", "reload-fn", "calcit.assert-evidence/run-tests");
      const concreteCalls = callTests.filter(test => test.tags.includes("concrete-call-proof"));
      assert.equal(concreteCalls.length, 4);
      setBody(concreteCalls.map(test => test.code));
      run("fix", "--rule", "concrete-return-proof-v1", "--ns", "calcit.assert-evidence", "--def", "run-tests", "--format", "edn");
      const callableTests = callTests.filter(test => ["fixed-callback-call-contract", "typed-callable-to-open-storage"].includes(test.name));
      assert.equal(callableTests.length, 2);
      setBody(callableTests.map(test => test.code));
      run("fix", "--rule", "callable-contract-proof-v1", "--ns", "calcit.assert-evidence", "--def", "run-tests", "--format", "edn");
      setBody([...tests, ...returnTests, ...callTests, ...hintTests, ...asyncTests, ...quoteTests].map(test => test.code));
      run();
      const output = join(project, "js-out");
      const openBoundaryJs = spawnSync(binary, [snapshot, "--emit-path", output, "js"], options);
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
      const staticBoundaryTests = [...tests, ...returnTests, ...callTests, ...hintTests, ...asyncTests].filter(
        test => !openBoundaryNames.has(test.name),
      );
      setBody(staticBoundaryTests.map(test => test.code));
      run("--emit-path", output, "js");
      const generated = await import(pathToFileURL(join(output, "calcit.assert-evidence.mjs")).href);
      assert.equal(generated.run_tests(), 1);

      // Replay the same Calcit expression as a factory and invoke its async
      // function in JS, where Promise adoption is observable at the host boundary.
      run("edit", "def", "calcit.assert-evidence/make-async-tail", "--input-format", "json-ast", "--code",
        JSON.stringify(["defn", "make-async-tail", [], asyncTests[0].code]));
      run("edit", "schema", "calcit.assert-evidence/make-async-tail", "--input-format", "cirru", "--code",
        "quote $ Fn (-> AnyFn) (:open :host)");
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
      const enumKeySchema = ["::", "'Fn", ["{}", [":generics", ["[]", "'K"]],
        [":args", ["[]", "'AnyEnum", "'K"]], [":return", "'Bool"], [":open", ":reflect"]]];
      const enumKeyCases = [
        ["zero", "0", true], ["negative-zero", "-0", true], ["fraction", "1.5", true],
        ["nil", "nil", false], ["false", "false", false], ["true", "true", false],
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
      assert.deepEqual(JSON.parse(run("query", "def", enumKeyTarget, "--format", "json")).data.code, enumKeyCode);
      const enumKeySource = await readFile(snapshot);
      const enumKeyJsOutput = join(project, "enum-key-js");
      run("--emit-path", enumKeyJsOutput, "js");
      const enumKeyJs = await import(pathToFileURL(join(enumKeyJsOutput, "calcit.assert-evidence.mjs")).href);
      const enumKeyWasmOutput = join(project, "enum-key-wasm");
      run("wasm", "--emit-path", enumKeyWasmOutput);
      const enumKeyModule = new WebAssembly.Module(await readFile(join(enumKeyWasmOutput, "program.wasm")));
      const enumKeyWasm = new WebAssembly.Instance(enumKeyModule, imports);
      for (const [name, , valid] of enumKeyCases) {
        const target = `calcit.assert-evidence/enum-key-${name}`;
        const native = spawnSync(binary, [snapshot, "--init-fn", target, "--reload-fn", target], options);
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
      }
      assert.deepEqual(await readFile(snapshot), enumKeySource);
      const enumKeyCleanup = JSON.stringify([enumKeyTarget, ...enumKeyCases.map(([name]) => `calcit.assert-evidence/enum-key-${name}`)]
        .map(target => ["edit", "rm-def", target]));
      const enumKeyCleanupPreview = JSON.parse(run("edit", "transaction", "--code", enumKeyCleanup, "--dry-run", "--format", "json"));
      run("edit", "transaction", "--code", enumKeyCleanup, "--expect-revision", enumKeyCleanupPreview.scoped_revision, "--format", "edn");
    },
    async () => {
      const { scalar, imports } = await replayEvidence("scalar");
      // Unsupported runtime data must fail codegen, not become a zero result.
      // Native execution still verifies that each source expression is valid.
      for (const [name, expression, diagnostic] of [
        ["runtime-quote", ["quote", ["+", "1", "2"]], /unsupported runtime quote value in WASM/],
        ["runtime-quasiquote", ["quasiquote", ["+", "1", "2"]], /unsupported runtime quasiquote value in WASM/],
        ["runtime-format", ["format-to-lisp", "42"], /unsupported runtime format-to-lisp in WASM/],
        ["value-print", ["to-lispy-string", "42"], /unsupported proc in WASM: to-lispy-string/],
        ["host-os", ["&get-os"], /unsupported proc in WASM: &get-os/],
        ["runtime-backend", ["&get-calcit-backend"], /unsupported proc in WASM: &get-calcit-backend/],
        ["runtime-enum-validation", ["&enum:validate", ["Option", ":some", "3"], ":some"], /runtime enum validation is not supported in WASM/],
        ["runtime-builtin-registration", ["register-calcit-builtin-impls", ["format-to-lisp", "42"]], /runtime builtin impl registration must be eliminated before WASM codegen/],
        ["definition-doc", ["&get-def-doc", "|calcit.core/inc"], /unsupported proc in WASM: &get-def-doc/],
        ["definition-schema", ["&get-def-schema", "|calcit.core/inc"], /unsupported proc in WASM: &get-def-schema/],
        ["branch-format", ["if", "true", ["format-to-lisp", "42"], "|fallback"], /unsupported runtime format-to-lisp in WASM/],
      ]) {
        setBody([expression]);
        run();
        const rejectedOutput = join(project, name);
        const rejected = spawnSync(binary, [snapshot, "wasm", "--emit-path", rejectedOutput], options);
        assert.equal(rejected.error, undefined);
        assert.notEqual(rejected.status, 0, `${name} must fail before artifact emission`);
        assert.match(rejected.stderr, diagnostic);
        assert.match(rejected.stderr, /calcit\.assert-evidence\/run-tests/);
        await assert.rejects(readFile(join(rejectedOutput, "program.wasm")), { code: "ENOENT" });
      }

      runEdits(placeholderFormatEdits);
      for (const [name, expression] of [
        ["helper-format", ["format-value"]],
        ["indirect-helper-format", ["let", [["callback", "format-value"]], ["callback"]]],
      ]) {
        setBody([expression]);
        run();
        const helperOutput = join(project, name);
        const helperRejected = spawnSync(binary, [snapshot, "wasm", "--emit-path", helperOutput], options);
        assert.equal(helperRejected.error, undefined);
        assert.notEqual(helperRejected.status, 0, "a reachable failed helper must reject before runtime");
        assert.match(helperRejected.stderr, /reachable `calcit\.placeholder-helper\/format-value` cannot compile/);
        assert.match(helperRejected.stderr, /unsupported runtime format-to-lisp in WASM/);
        await assert.rejects(readFile(join(helperOutput, "program.wasm")), { code: "ENOENT" });
      }

      // Leaving the same helper uncalled must not block a supported export.
      setBody(scalar.map(test => test.code));
      const supportedOutput = join(project, "uncalled-helper");
      run("wasm", "--emit-path", supportedOutput);
      const supportedModule = new WebAssembly.Module(await readFile(join(supportedOutput, "program.wasm")));
      assert.equal(new WebAssembly.Instance(supportedModule, imports).exports["run-tests"](), 1);

      runEdits(placeholderDoEdits);
      run("test", "calcit.assert-evidence/run-tests", "--require-match");
      setBody([["assert=", "42", ["let", [["callback", "helper/do"]], ["callback"]]]]);
      run();
      const namedDoOutput = join(project, "named-do-function");
      run("wasm", "--emit-path", namedDoOutput);
      const namedDoModule = new WebAssembly.Module(await readFile(join(namedDoOutput, "program.wasm")));
      assert.equal(new WebAssembly.Instance(namedDoModule, imports).exports["run-tests"](), 1);

      runEdits(storedQuoteEdits);
      // Keep the alias used by the attached callback regression in later replays.
      setBody(["helper/stored-quote"]);
      run();
      const valueOutput = join(project, "imported-quote");
      const valueRejected = spawnSync(binary, [snapshot, "wasm", "--emit-path", valueOutput], options);
      assert.equal(valueRejected.error, undefined);
      assert.notEqual(valueRejected.status, 0);
      assert.match(valueRejected.stderr, /unsupported runtime quote value in WASM/);
      assert.match(valueRejected.stderr, /imported value `calcit\.placeholder-helper\/stored-quote`/);
      await assert.rejects(readFile(join(valueOutput, "program.wasm")), { code: "ENOENT" });

      // Exercise both runtime-selected branches and distinguish legitimate zero.
      run("edit", "def", "calcit.assert-evidence/run-tests", "--overwrite", "--input-format", "cirru", "--code",
        "quote $ defwasm-export run-tests (flag) $ if flag 0 7");
      run("edit", "schema", "calcit.assert-evidence/run-tests", "--input-format", "cirru", "--code",
        "quote $ Fn Bool (-> Number)");
      const parameterOutput = join(project, "runtime-parameter");
      run("wasm", "--emit-path", parameterOutput);
      const parameterModule = new WebAssembly.Module(await readFile(join(parameterOutput, "program.wasm")));
      const parameterWasm = new WebAssembly.Instance(parameterModule, imports);
      assert.equal(parameterWasm.exports["run-tests"](1), 0);
      assert.equal(parameterWasm.exports["run-tests"](0), 7);

      run("edit", "def", "calcit.assert-evidence/run-tests", "--overwrite", "--input-format", "cirru", "--code",
        "quote $ defwasm-export run-tests (flag) $ if flag &unit &unit");
      run("edit", "schema", "calcit.assert-evidence/run-tests", "--input-format", "cirru", "--code",
        "quote $ Fn Bool (-> Unit)");
      const unitOutput = join(project, "legitimate-unit");
      run("wasm", "--emit-path", unitOutput);
      const unitModule = new WebAssembly.Module(await readFile(join(unitOutput, "program.wasm")));
      const unitWasm = new WebAssembly.Instance(unitModule, imports);
      assert.equal(unitWasm.exports["run-tests"](1), 0);
      assert.equal(unitWasm.exports["run-tests"](0), 0);

      run("edit", "def", "calcit.assert-evidence/run-tests", "--overwrite", "--input-format", "cirru", "--code",
        "quote $ defwasm-export run-tests (flag) $ if flag (format-to-lisp 42) |fallback");
      run("edit", "schema", "calcit.assert-evidence/run-tests", "--input-format", "cirru", "--code",
        "quote $ Fn Bool (-> String)");
      const branchRejected = spawnSync(binary, [snapshot, "wasm", "--emit-path", join(project, "parameter-format")], options);
      assert.equal(branchRejected.error, undefined);
      assert.notEqual(branchRejected.status, 0);
      assert.match(branchRejected.stderr, /unsupported runtime format-to-lisp in WASM/);
      await assert.rejects(readFile(join(project, "parameter-format", "program.wasm")), { code: "ENOENT" });
      setBody(scalar.map(test => test.code));
      run("edit", "schema", "calcit.assert-evidence/run-tests", "--input-format", "cirru", "--code",
        "quote $ Fn (-> Number) (:open :reflect)");
      // Source imports are values, not automatically callable namespace bindings.
      runEdits(callValueEdits);
      run("test", "calcit.assert-evidence/run-tests", "--require-match");
      for (const expression of ["config/site :storage-key", "let ((value config/site)) (value :storage-key)"]) {
        run("edit", "def", "calcit.assert-evidence/run-tests", "--overwrite", "--input-format", "cirru", "--code",
          `quote $ defwasm-export run-tests () (${expression}) 1`);
        for (const mode of [["--check-only"], ["js"], ["wasm"], ["wasi"]]) {
          const destination = join(project, `non-callable-${mode[0]}`);
          const rejected = spawnSync(binary, ["--emit-path", destination, snapshot, ...mode], options);
          assert.equal(rejected.error, undefined);
          assert.notEqual(rejected.status, 0, `${expression} must reject before code generation`);
          assert.match(`${rejected.stdout}\n${rejected.stderr}`, /non-function.*map</);
          assert.match(`${rejected.stdout}\n${rejected.stderr}`, /calcit\.assert-evidence\/run-tests/);
          await assert.rejects(readFile(join(destination, "program.wasm")), { code: "ENOENT" });
        }
      }
      setBody(scalar.map(test => test.code));

      // The shared preprocessor must reject before execution or either codegen.
      const output = join(project, "js-out");
      const bad = [
        "let ((x |hello)) (assert-type x 'Number)",
        "let ((x 3)) (assert-type x 'String)",
        "let ((x ([] 1 2))) (assert-type x (:: 'List 'String))",
        "let ((x (Option :some 3))) (assert-type x (:: 'Option 'String))",
        "assert-type |hello 'Number",
        "assert-type 3 'String",
        "assert-type (+ 1 2) 'String",
        "assert-type (hint-fn ({} (:args ([] 'Number)) (:return 'Number))) 'AnyFn",
        "assert-type ([] 1 2) (:: 'List 'String)",
        "assert-type (Option :some 3) (:: 'Option 'String)",
        "assert-type (Option :some 3) (:: 'Result 'Number 'String)",
      ];
      const detailed = new Map([
        ["assert-type (to-pairs (&{} :a 1)) (:: 'Set 'AnyEnum)",
          ["expected `set<:enum>`", "got `set<tuple<:tag, :number>>`"]],
        ["assert-type (.map (Option :some 3) $ fn (x) ([] x)) (:: 'Option (:: 'List 'String))",
          ["expected `'Option<list<:string>>`", "got `'calcit.core/Option<list<:number>>`"]],
        ["assert-type (.map (Result :ok 3) $ fn (x) ([] x)) (:: 'Result (:: 'List 'String) 'String)",
          ["expected `'Result<list<:string>, :string>`", "got `'calcit.core/Result<list<:number>, :never>`"]],
        ["assert-type ({} (:a ([] 1))) (:: 'Map 'Tag (:: 'List 'String))",
          ["expected `map<:tag,list<:string>>`", "got `map<:tag,list<:number>>`"]],
        ["assert-type (#{} 1) (:: 'Set 'String)",
          ["expected `set<:string>`", "got `set<:number>`"]],
        ["assert-type (ref 1) (:: 'Ref 'String)",
          ["expected `ref<:string>`", "got `ref<:number>`"]],
      ]);
      bad.push(...detailed.keys());
      const badReturns = [
        "let ((empty (fn () (hint-fn ({} (:args ([])) (:return 'Number)))))) (empty)",
        "let ((facade (fn (callback) (hint-fn ({} (:args ([] 'AnyFn)) (:return 'Number))) callback))) facade (fn (x) x)",
        "let ((facade (fn (callback) (hint-fn ({} (:args ([] 'AnyFn)) (:return 'String))) callback))) facade (fn (x) x)",
        "let ((facade (fn (callback) (hint-fn ({} (:args ([] 'AnyFn)) (:return 'Unit))) callback))) facade (fn (x) x)",
        "let ((facade (fn (callback) (hint-fn ({} (:args ([] 'AnyFn)) (:return (:: 'List 'Number)))) callback))) facade (fn (x) x)",
        "let ((facade (fn (callback) (hint-fn ({} (:args ([] 'AnyFn)) (:return (:: 'Option 'Number)))) callback))) facade (fn (x) x)",
        "let ((facade (fn (value) (hint-fn ({} (:args ([] 'String)) (:return 'Number))) value))) facade |hello",
        "let ((facade (fn (value) (hint-fn ({} (:args ([] (:: 'List 'Number))) (:return (:: 'List 'String)))) value))) facade ([] 1 2)",
        "let ((load (fn (x) (hint-fn ({} (:async true) (:args ([] 'Number)) (:return 'Number))) x)) (forward (fn (x) (hint-fn ({} (:args ([] 'Number)) (:return 'Number))) (load x)))) (forward 1)",
        "let ((load (fn (x) (hint-fn ({} (:async true) (:args ([] 'String)) (:return 'String))) x)) (forward (fn (x) (hint-fn ({} (:async true) (:args ([] 'String)) (:return 'Number))) (load x)))) (forward |a)",
      ];
      const badCalls = [
        "let ((consume (fn (value) (hint-fn ({} (:args ([] 'Number)) (:return 'Unit))) &unit))) (consume |hello)",
        "let ((consume (fn (value) (hint-fn ({} (:args ([] 'String)) (:return 'Unit))) &unit))) (consume 3)",
        "let ((consume (fn (values) (hint-fn ({} (:args ([] (:: 'List 'Number))) (:return 'Unit))) &unit))) (consume ([] |hello))",
        "let ((consume (fn (value) (hint-fn ({} (:args ([] (:: 'Option 'Number))) (:return 'Unit))) &unit))) (consume (Option :some |hello))",
        "let ((consume (fn (callback) (hint-fn ({} (:args ([] (:: 'Fn ({} (:args ([] 'Number)) (:return 'Number))))) (:return 'Unit))) &unit)) (wrong (fn (x) (hint-fn ({} (:args ([] 'String)) (:return 'String))) x))) (consume wrong)",
        "let ((consume (fn (value) (hint-fn ({} (:args ([] 'Number)) (:return 'Unit))) &unit)) (forward (fn (callback) (hint-fn ({} (:args ([] 'AnyFn)) (:return 'Unit))) (consume callback)))) (forward (fn (x) x))",
        // Annotation expressions are Nil, including through bindings and helpers.
        "let ((consume (fn (callback) (hint-fn ({} (:args ([] (:: 'Fn ({} (:args ([] 'Number)) (:return 'Number))))) (:return 'Number))) (callback 1)))) (consume (hint-fn ({} (:args ([] 'Number)) (:return 'Number))))",
        "let ((consume (fn (callback) (hint-fn ({} (:args ([] 'AnyFn)) (:return 'Unit))) &unit)) (callback (hint-fn ({} (:args ([] 'Number)) (:return 'Number))))) (consume callback)",
        "let ((consume (fn (callback) (hint-fn ({} (:args ([] 'AnyFn)) (:return 'Unit))) &unit)) (make-metadata (fn () (hint-fn ({} (:args ([])) (:return 'Nil)))))) (consume (make-metadata))",
      ];
      // Open values need their own proof before a concrete parameter or payload (#1767).
      const numberOnly = "(number-only (fn (value) (hint-fn ({} (:args ([] 'Number)) (:return 'Number))) (&+ value 1)))";
      const openCalls = [
        [`let (${numberOnly} (from-open (fn (items) (hint-fn ({} (:args ([] (:: 'List 'Dynamic))) (:return 'Number))) (number-only (&list:nth items 0))))) (from-open ([] |wrong))`,
          "@3.1.1.1.3.1"],
        [`let (${numberOnly} (from-open (fn (value) (hint-fn ({} (:args ([] 'Dynamic)) (:return 'Number))) (number-only value)))) (from-open |wrong)`,
          "@3.1.1.1.3.1"],
        ["let ((classify (fn (items) (hint-fn ({} (:args ([] (:: 'List 'Dynamic))) (:return 'Data))) (Data :number (&list:nth items 0))))) (classify ([] |wrong))",
          "@3.1.0.1.3.2"],
        [`let (${numberOnly} (from-open (fn (items) (hint-fn ({} (:args ([] (:: 'List 'Dynamic))) (:return 'Number))) (&let (v (&list:nth items 0)) (number-only v))))) (from-open ([] |wrong))`,
          "@3.1.1.1.3.2.1"],
      ];
      const openCallLocations = new Map(openCalls);
      const rejected = [
        ...bad.map(expression => [expression, "E_ASSERT_TYPE_MISMATCH"]),
        ...openCalls.map(([expression]) => [expression, "E_CALL_ARGUMENT_UNPROVEN"]),
        ...badReturns.map(expression => [expression, "E_FN_RETURN_TYPE_MISMATCH"]),
        ...badCalls.map(expression => [expression, "E_LOCAL_FN_ARG_TYPE_MISMATCH"]),
        ["config/consume-callback (hint-fn ({} (:args ([] 'Number)) (:return 'Number)))", "E_FN_ARG_TYPE_MISMATCH"],
        ["let ((empty (fn () (hint-fn ({} (:args ([])) (:return 'Unit)))))) (empty)", "E_NIL_FOR_UNIT"],
      ];
      for (const [expression, diagnostic] of rejected) {
        run("edit", "def", "calcit.assert-evidence/run-tests", "--overwrite", "--input-format", "cirru", "--code",
          `quote $ defwasm-export run-tests () (${expression}) 1`);
        const modes = [[], ["--check-only"], ["js"], ["wasm"], ["wasm", "--check-only"], ["wasi"], ["wasi", "--check-only"]];
        // Each mode emits into its own directory so the runs can proceed in parallel.
        const modeOutputs = modes.map((mode) => join(output, mode.join("-") || "native"));
        const runs = await Promise.all(modes.map((mode, index) => spawnAsync(binary, ["--emit-path", modeOutputs[index], snapshot, ...mode])));
        for (const [index, mode] of modes.entries()) {
          const result = runs[index];
          if (result.error) throw result.error;
          assert.equal(result.status, 1, `${expression} ${mode}\n${result.stdout}\n${result.stderr}`);
          // JS warning diagnostics use stdout and the existing build-error artifact.
          const diagnostics = `${result.stdout}\n${result.stderr}`;
          assert.ok(diagnostics.includes(diagnostic), `${expression} ${mode}\n${diagnostics}`);
          assert.ok(diagnostics.includes("calcit.assert-evidence/run-tests"), diagnostics);
          if (diagnostic === "E_ASSERT_TYPE_MISMATCH") {
            assert.ok(diagnostics.includes("expected") && diagnostics.includes("got"), diagnostics);
          } else if (diagnostic === "E_FN_RETURN_TYPE_MISMATCH") {
            assert.ok(diagnostics.includes("declares return type") && diagnostics.includes("body returns"), diagnostics);
          } else if (diagnostic === "E_NIL_FOR_UNIT") {
            assert.ok(diagnostics.includes("declares Unit but returns nil"), diagnostics);
          } else if (diagnostic === "E_CALL_ARGUMENT_UNPROVEN") {
            assert.ok(diagnostics.includes("has no proof for concrete parameter"), diagnostics);
            // Point at the open argument, not at arithmetic inside the callee.
            assert.ok(diagnostics.includes(`calcit.assert-evidence/run-tests ${openCallLocations.get(expression)}`), diagnostics);
          } else {
            assert.ok(diagnostics.includes("expects type") && diagnostics.includes("but got"), diagnostics);
          }
          assert.ok(/preprocessing|(?:warnings|errors), (?:runner|codegen) blocked/.test(diagnostics), diagnostics);
          if (mode.includes("wasm") || mode.includes("wasi")) {
            await assert.rejects(readFile(join(modeOutputs[index], "program.wasm")), { code: "ENOENT" });
          }
          for (const fragment of detailed.get(expression) ?? []) {
            assert.ok(diagnostics.includes(fragment), `${expression} must preserve ${fragment}\n${diagnostics}`);
          }
        }
      }
      runEdits(nominalWriteEdits);
      run("test", "calcit.assert-evidence/write-count", "--tag", "nominal-write", "--require-match");
      const nominalTests = JSON.parse(run("query", "def", "calcit.assert-evidence/write-count", "--format", "json"))
        .data.tests.filter(test => test.tags.includes("nominal-write"));
      assert.equal(nominalTests.length, 1);
      setBody(nominalTests.map(test => test.code));
      run("fix", "--rule", "nominal-write-proof-v1", "--ns", "calcit.assert-evidence", "--def", "write-count", "--format", "edn");
      run();
      const nominalOutput = join(project, "nominal-write-js");
      run("--emit-path", nominalOutput, "js");
      const nominalJs = await import(pathToFileURL(join(nominalOutput, "calcit.assert-evidence.mjs")).href);
      assert.equal(nominalJs.run_tests(), 1);
      const nominalWasmOutput = join(project, "nominal-write-wasm");
      run("wasm", "--emit-path", nominalWasmOutput);
      const nominalModule = new WebAssembly.Module(await readFile(join(nominalWasmOutput, "program.wasm")));
      assert.equal(new WebAssembly.Instance(nominalModule, imports).exports["run-tests"](), 1);
    },
    // Two parts share the recursive fixture and split its rejected expressions by `half`.
    ...[0, 1].map(half => async () => {
      const { imports, nominalTests } = await replayEvidence("nominal");
      const nominalWasmOutput = join(project, "nominal-write-wasm");
      // Recursive nominal fields must be checked after nested constructors lower.
      // This is the shared Respo #194 boundary, not a consumer-specific rule (#1553).
      run("edit", "add-ns", "calcit.constructor-wrappers");
      run("edit", "def", "calcit.constructor-wrappers/ImportedShape", "--input-format", "cirru", "--code",
        "quote $ defstruct ImportedShape (:left Number) (:right Number)");
      run("edit", "schema", "calcit.constructor-wrappers/ImportedShape", "--input-format", "cirru", "--code", "quote 'StructDef");
      for (const [name, expression] of [["empty-tree", "Option :none"], ["open-tree", "Option :some 1"]]) {
        run("edit", "def", `calcit.constructor-wrappers/${name}`, "--input-format", "cirru", "--code",
          `quote $ defn ${name} () $ ${expression}`);
        run("edit", "schema", `calcit.constructor-wrappers/${name}`, "--input-format", "cirru", "--code",
          "quote $ Fn (-> $ Option Dynamic)");
      }
      run("edit", "add-import", "calcit.assert-evidence", "--input-format", "cirru", "--code",
        "quote $ calcit.constructor-wrappers :as wrappers");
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
        ["make-empty-tree", "defn make-empty-tree () $ Option :none", ":: 'Fn $ {} (:args $ []) (:return $ :: 'Option 'Dynamic)"],
        ["make-open-tree", "defn make-open-tree () $ Option :some 1", ":: 'Fn $ {} (:args $ []) (:return $ :: 'Option 'Dynamic)"],
        ["make-open-number", "defn make-open-number () 1", ":: 'Fn $ {} (:args $ []) (:return 'Dynamic)"],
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
        run("edit", "def", `calcit.assert-evidence/${name}`, "--input-format", "cirru", "--code", `quote $ ${code}`);
        run("edit", "schema", `calcit.assert-evidence/${name}`, "--input-format", "cirru", "--code",
          `quote ${schema.startsWith("::") ? "$ " : ""}${schema}`);
      }
      run("edit", "add-test", "calcit.assert-evidence/recursive-count", "recursive-nominal-fields", "--tags", "recursive-fields",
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
    literal-callback $ let ((Shape CallbackHolder)) (%{} Shape (:handler $ fn (value) $ inc value))
    nullish-callback $ NullishCallbackHolder :handler nil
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
        assert= true $ struct? $ :value $ :cell broad
        assert= true $ struct? $ (:tree broad).unwrap
        , &unit
    check-broad-struct!
  assert= 5 $ (:handler callback) 4
  assert= 5 $ (:handler literal-callback) 4
  assert= nil $ :handler nullish-callback
  assert= |string-key $ :key $ &list:nth (:children parent) 0
  assert= :tag-key $ :key $ &list:nth (:children parent) 1
  assert= 2 $ :key $ &list:nth (:children parent) 2`);
      // Empty core expressions are not executable JS expressions. Keep this
      // traversal regression attached to its definition but replay it natively.
      run("edit", "add-test", "calcit.assert-evidence/recursive-count", "empty-tail-recheck", "--tags", "recursive-empty-tail",
        "--input-format", "cirru", "--code", `quote $ do
  assert= 42 $ loop ((n 0) (value (Option :none))) (if (&< n 1) (if (&< n 1) (recur 1 (Option :some 7)) ()) 42)
  assert= 42 $ loop ((n 0) (value (Option :none))) (if (&< n 1) (if (&>= n 1) () (recur 1 (Option :some 7))) 42)`);
      run("test", "calcit.assert-evidence/recursive-count", "--tag", "recursive-empty-tail", "--require-match");
      run("edit", "add-test", "calcit.assert-evidence/recursive-count", "loop-source-contracts", "--tags", "recursive-fields",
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
  assert= 42 $ loop ((n 0) (value (Option :none))) (let ((check (fn () (assert-type (loop-assertion-source value) (:: 'Option 'String)) 42))) (if (&< n 1) (recur 1 (Option :some |kept)) (check)))`);
      for (const name of ["first-method-direct", "first-method-reversed", "first-method-alias", "first-method-captured", "first-method-shadowed", "first-method-effects", "first-method-forwarded", "first-method-staged", "first-method-match-join", "first-method-if-join", "first-method-independent-boundary"]) {
        run("edit", "add-test", "calcit.assert-evidence/recursive-count", name, "--tags", "recursive-fields,recursive-method-phase",
          "--input-format", "cirru", "--code", `quote $ assert= |7 $ ${name}`);
      }
      if (half === 0) {
        run("test", "calcit.assert-evidence/recursive-count", "--tag", "recursive-fields", "--require-match");
        const recursiveTests = JSON.parse(run("query", "def", "calcit.assert-evidence/recursive-count", "--format", "json"))
          .data.tests.filter(test => test.tags.includes("recursive-fields"));
        assert.equal(recursiveTests.length, 13);
        setBody(recursiveTests.map(test => test.code));
        const loggedLoop = spawnSync(binary, [snapshot, "--check-only"], options);
        if (loggedLoop.error) throw loggedLoop.error;
        assert.equal(loggedLoop.status, 0, `${loggedLoop.stdout}\n${loggedLoop.stderr}`);
        assert.equal((`${loggedLoop.stdout}\n${loggedLoop.stderr}`.match(/loop-expansion-token/g) ?? []).length, 1,
          "solving loop input constraints must not repeat an effectful macro expansion");
        assert.equal((`${loggedLoop.stdout}\n${loggedLoop.stderr}`.match(/loop-occurrence-token/g) ?? []).length, 5,
          "two interpolated occurrences, two nested function occurrences and a pre-dispatch transfer must each expand exactly once");
        assert.equal((`${loggedLoop.stdout}\n${loggedLoop.stderr}`.match(/loop-assertion-token/g) ?? []).length, 2,
          "direct and captured assertion inputs must keep their source identity during retries");
        run();
        const recursiveOutput = join(project, "recursive-fields-js");
        const openRecursiveJs = spawnSync(binary, [snapshot, "--emit-path", recursiveOutput, "js"], options);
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
      }
      const recursiveRejections = [
        ["wrong-scalar-literal", "let ((Shape WriteState)) (%{} Shape (:count |wrong) (:label |kept))"],
        ["wrong-scalar-head", "WriteState :count |wrong :label |kept"],
        ["broad-enum-payload", "SpecificNodeHolder :cell (RecursiveCell :value (RecursiveElement :children ([]))) :tree $ Option :some $ make-broad-element"],
        ["broad-struct-payload", "SpecificNodeHolder :cell (RecursiveCell :value (make-broad-element)) :tree $ Option :none"],
        ["open-enum-payload", "RecursiveComponent :tree $ make-open-tree"],
        ["open-local-payload", "let ((open-tree (make-open-tree))) (RecursiveComponent :tree open-tree)"],
        ["wrong-fold-payload", "RecursiveComponent :tree $ option:fold (Option :some true) (fn () $ Option :none) (fn (present?) $ Option :some 1)"],
        ["open-fold-output", "(fn (flag) (RecursiveComponent :tree (option:fold (Option :some flag) (fn () (Option :none)) (fn (present?) (make-open-number))))) true"],
        ["wrong-loop-payload-use", "loop ((n 0) (tree (Option :none))) (if (&< n 1) (recur 1 (Option :some |wrong)) (RecursiveComponent :tree tree))"],
        ["open-pre-dispatch-payload", "loop ((n 0) (value (Option :none))) (if (&< n 1) (recur 1 (Option :some (make-open-number))) ((value .unwrap) .to-string))"],
        ["open-pre-dispatch-alias", "loop ((n 0) (value (Option :none))) (let ((alias value)) (if (&< n 1) (recur 1 (Option :some (make-open-number))) ((alias .unwrap) .to-string)))"],
        ["open-pre-dispatch-capture", "loop ((n 0) (value (Option :none))) (let ((render (fn () ((value .unwrap) .to-string)))) (if (&< n 1) (recur 1 (Option :some (make-open-number))) (render)))"],
        ["wrong-pre-dispatch-method", "loop ((n 0) (value (Option :none))) (if (&< n 1) (recur 1 (Option :some 7)) ((value .unwrap) .unknown-method))"],
        ["wrong-static-literal-method", "7 .unknown-method"],
        ["wrong-static-expression-method", "(+ 3 4) .unknown-method"],
        ["recursive-pre-dispatch-slot", "loop ((value (Option :none))) (recur (Option :some value))"],
        ["indirect-recursive-pre-dispatch-slots", "loop ((left (Option :none)) (right (Option :none))) (recur (Option :some right) left)"],
        ["nonexhaustive-pre-dispatch-match", "loop ((n 0) (value (Option :none))) (match value ((:none) (if (&< n 1) (recur 1 (Option :some 7)) 42)))"],
        ["duplicate-pre-dispatch-constructor-field", "loop ((n 0) (value (Option :none))) (WriteState :count 1 :label |kept :count 2) (if (&< n 1) (recur 1 (Option :some 7)) 42)"],
        ["unknown-pre-dispatch-constructor-variant", "loop ((n 0) (value (Option :none))) (Option :unknown) (if (&< n 1) (recur 1 (Option :some 7)) 42)"],
        ["wrong-macro-literal", "require-string-expression 7"],
        ["wrong-macro-local", "let ((value 7)) (require-string-expression value)"],
        ["wrong-macro-alias", "let ((value 7) (alias value)) (require-string-expression alias)"],
        ["wrong-macro-capture", "let ((value 7) (render (fn () (require-string-expression value)))) (render)"],
        ["wrong-macro-loop", "loop ((n 0) (value (Option :none))) (require-string-option value) (if (&< n 1) (recur 1 (Option :some 7)) 42)"],
        ["wrong-macro-internal-recur", "loop ((n 0) (value (Option :none))) (string-option-recur (Option :none) value true) (if (&< n 1) (recur 1 (Option :some 7)) 42)"],
        ["wrong-macro-loop-alias", "loop ((n 0) (value (Option :none))) (let ((alias value)) (require-string-option alias)) (if (&< n 1) (recur 1 (Option :some 7)) 42)"],
        ["wrong-macro-loop-capture", "loop ((n 0) (value (Option :none))) (let ((check (fn () (require-string-option value)))) (check)) (if (&< n 1) (recur 1 (Option :some 7)) 42)"],
        ["wrong-macro-loop-head", "loop ((n 0) (value (Option :none))) ((string-option-head value)) (if (&< n 1) (recur 1 (Option :some 7)) 42)"],
        ["wrong-macro-loop-constructor-head", "loop ((n 0) (value (Option :none))) ((string-option-type value) :some 7) (if (&< n 1) (recur 1 (Option :some 7)) 42)"],
        ["wrong-macro-result-loop", "loop ((n 0) (value (Option :none))) (string-option-result value) (if (&< n 1) (recur 1 (Option :some 7)) 42)"],
        ["wrong-macro-result-alias", "loop ((n 0) (value (Option :none))) (let ((alias value)) (string-option-result alias)) (if (&< n 1) (recur 1 (Option :some 7)) 42)"],
        ["wrong-macro-result-capture", "loop ((n 0) (value (Option :none))) (let ((check (fn () (string-option-result value) 42))) (check)) (if (&< n 1) (recur 1 (Option :some 7)) 42)"],
        ["wrong-matched-loop-payload", "loop ((tree (Option :none))) (match tree ((:none) (recur (Option :some |wrong))) ((:some payload) (RecursiveComponent :tree (Option :some payload))))"],
        ["contradictory-loop-assertion", "loop ((n 0) (value (Option :none))) (assert-type value (:: 'Option 'String)) (if (&< n 1) (recur 1 (Option :some 7)) 42)"],
        ["contradictory-captured-loop-assertion", "loop ((n 0) (value (Option :none))) (let ((check (fn () (assert-type value (:: 'Option 'String)) 42))) (if (&< n 1) (recur 1 (Option :some 7)) (check)))"],
        ["unproven-loop-assertion", "loop ((n 0) (value (Option :none))) (assert-type value (:: 'Option 'String)) (if (&< n 1) (recur 1 (Option :some (make-open-number))) 42)"],
        ["unproven-captured-loop-assertion", "loop ((n 0) (value (Option :none))) (let ((check (fn () (assert-type value (:: 'Option 'String)) 42))) (if (&< n 1) (recur 1 (Option :some (make-open-number))) (check)))"],
        ["unproven-loop-expression-assertion", "loop ((n 0) (value (Option :none))) (assert-type (if (&< n 1) value value) (:: 'Option 'String)) (if (&< n 1) (recur 1 (Option :some (make-open-number))) 42)"],
        ["unproven-captured-loop-expression-assertion", "loop ((n 0) (value (Option :none))) (let ((check (fn () (assert-type (if (&< n 1) value value) (:: 'Option 'String)) 42))) (if (&< n 1) (recur 1 (Option :some (make-open-number))) (check)))"],
        ["open-loop-payload-use", "loop ((n 0) (tree (Option :none))) (if (&< n 1) (recur 1 (Option :some (make-open-number))) (RecursiveComponent :tree tree))"],
        ["mixed-loop-payloads", "(fn (flag) (loop ((n 0) (tree (Option :none))) (if (&< n 1) (recur 1 (if flag (Option :some 1) (Option :some |wrong))) (RecursiveComponent :tree tree)))) true"],
        ["wrong-loop-family", "loop ((n 0) (signal (RecursiveSignal :idle))) (if (&< n 1) (recur 1 (Option :some 1)) (RecursiveSignalHolder :signal signal))"],
        // A Ref's payload is fixed at construction; an empty initializer needs explicit Option<T> context (#1737).
        ["empty-ref-wrong-write", "let ((cell (ref (assert-type (Option :none) (:: 'Option 'Number))))) (reset! cell (Option :some |wrong))"],
        ["empty-ref-alias-write", "let ((cell (ref (assert-type (Option :none) (:: 'Option 'Number)))) (alias cell)) (reset! alias (Option :some |wrong))"],
        ["empty-ref-unannotated-write", "let ((cell (ref (Option :none)))) (reset! cell (Option :some 7))"],
        ["invariant-loop-ref", "let ((fixed (assert-type (ref (Option :some 7)) (:: 'Ref (:: 'Option 'Number))))) (loop ((n 0) (cell (ref (assert-type (Option :none) (:: 'Option 'Dynamic))))) (hint-fn ({} (:args ([] 'Number (:: 'Ref (:: 'Option 'Dynamic)))) (:return 'Number))) (if (&< n 1) (recur 1 fixed) 42))"],
        ["explicit-loop-contract", "loop ((n 0) (value (Option :none))) (hint-fn ({} (:args ([] 'Number (:: 'Option 'Number))) (:return 'Number))) (if (&< n 1) (recur 1 (Option :some |wrong)) (option:unwrap-or value 0))"],
        ["explicit-loop-unknown-update", "(fn (flag) (loop ((n 0) (value (Option :none))) (hint-fn ({} (:args ([] 'Number (:: 'Option 'Number))) (:return 'Number))) (if (&< n 1) (recur 1 (Option :some (if flag 7 |wrong))) (option:unwrap-or value 0)))) true"],
        ["wrong-empty-family", "let ((absent-tree (Option :none))) (RecursiveSignalHolder :signal absent-tree)"],
        ["open-signal-local", "let ((open-signal (make-open-signal))) (RecursiveSignalHolder :signal open-signal)"],
        ["wrong-callback-return", "CallbackHolder :handler $ fn (value) |wrong"],
        ["open-imported-branch", "(fn (flag) (RecursiveComponent :tree (if flag (wrappers/open-tree) (Option :some (RecursiveNode :element (RecursiveElement :children ([]))))))) false"],
        ["wrong-variant-payload", "RecursiveNode :element $ RecursiveComponent :tree $ Option :none"],
        ["unwrapped-node-literal", "let ((PairShape RecursivePair) (ElemShape RecursiveElement)) (%{} PairShape (:key :a) (:node $ %{} ElemShape (:children $ [])))"],
        ["unwrapped-node-head", "RecursivePair :key :a :node $ RecursiveElement :children $ []"],
        ["raw-pair-list-literal", "let ((ElemShape RecursiveElement)) (%{} ElemShape (:children $ [] $ [] :a $ RecursiveNode :element $ RecursiveElement :children $ []))"],
        ["raw-pair-list-head", "RecursiveElement :children $ [] $ [] :a $ RecursiveNode :element $ RecursiveElement :children $ []"],
        ["wrong-matched-field", "let ((node (RecursiveNode :component (RecursiveComponent :tree (Option :none))))) (match node ((:element element) (:children element)) ((:component component) (:children component)))"],
        ["raw-shape-missing", "let ((Shape WriteState)) (%{} Shape (:count 1))"],
        ["raw-shape-duplicate", "let ((Shape WriteState)) (%{} Shape (:count 1) (:count 2))"],
        ["raw-shape-unknown", "let ((Shape WriteState)) (%{} Shape (:count 1) (:other |wrong))"],
        ["raw-shape-string-unknown", "let ((Shape WriteState)) (%{} Shape (:count 1) (|other |wrong))"],
        ["raw-shape-string-duplicate", "let ((Shape WriteState)) (%{} Shape (|count 1) (|count 2))"],
        ["raw-shape-symbol-unknown", "let ((Shape WriteState)) (%{} Shape (:count 1) ('other |wrong))"],
        ["raw-shape-invalid-key", "let ((Shape WriteState)) (%{} Shape (:count 1) (42 |wrong))"],
        ["raw-shape-invalid-quoted-key", "let ((Shape WriteState)) (%{} Shape (:count 1) ((quote true) |wrong))"],
        ["raw-shape-string-payload", "let ((Shape WriteState)) (%{} Shape (|count |wrong) (|label |kept))"],
        ["raw-shape-symbol-payload", "let ((Shape WriteState)) (%{} Shape ('count |wrong) ('label |kept))"],
        ["raw-shape-local-alias", "let ((Shape WriteState)) (%{} Shape (:count 1))"],
        ["raw-shape-imported", "let ((Shape wrappers/ImportedShape)) (%{} Shape (:left 1))"],
        ["raw-shape-imported-alias", "let ((Shape wrappers/ImportedShape)) (%{} Shape (:left 1))"],
        ["raw-shape-payload", "let ((Shape WriteState)) (%{} Shape (:count |wrong) (:label |kept))"],
      ];
      for (const [name, expression] of recursiveRejections.filter((_, index) => index % 2 === half)) {
        run("edit", "def", "calcit.assert-evidence/run-tests", "--overwrite", "--input-format", "cirru", "--code",
          `quote $ defwasm-export run-tests () (${expression}) 1`);
        const original = await readFile(snapshot);
        const expectedDiagnostic = ["raw-shape-duplicate", "raw-shape-string-duplicate"].includes(name) ? /construction duplicate field `:count`/
          : ["raw-shape-unknown", "raw-shape-string-unknown", "raw-shape-symbol-unknown"].includes(name) ? /construction unknown field `:other`/
          : name.startsWith("raw-shape-invalid-") ? /field key must be a Tag, String or Symbol/
          : name.startsWith("raw-shape-") && !name.endsWith("-payload") ? /construction expected 2 fields, but received 1/
          : name.startsWith("open-pre-dispatch-") ? /E_DYNAMIC_POSTFIX_METHOD/
          : name === "nonexhaustive-pre-dispatch-match" ? /match on `Option` is not exhaustive/
          : name === "duplicate-pre-dispatch-constructor-field" ? /duplicate field `:count`/
          : name === "unknown-pre-dispatch-constructor-variant" ? /enum `Option` does not have variant `:unknown`/
          : ["recursive-pre-dispatch-slot", "indirect-recursive-pre-dispatch-slots"].includes(name) ? /E_RECUR_ARG_TYPE_MISMATCH/
          : ["wrong-pre-dispatch-method", "wrong-static-literal-method", "wrong-static-expression-method"].includes(name) ? /unknown method `.unknown-method`/
          : name.startsWith("wrong-macro-result-") ? /E_MACRO_EXPANSION_EXPR_TYPE/
          : name.startsWith("wrong-macro-") ? /E_MACRO_INPUT_EXPR_TYPE/
          : name.startsWith("contradictory-") ? /E_ASSERT_TYPE_MISMATCH/
          : name.startsWith("unproven-") ? /E_ASSERT_TYPE_UNPROVEN/
          : name === "wrong-variant-payload" ? /Enum `RecursiveNode::element` payload 1 expects type/
          : name === "wrong-matched-field" ? /Field `:children` does not exist in struct `RecursiveComponent`/
          : /expects type/;
        const modes = [[], ["--check-only"], ["js"], ["wasm"], ["wasm", "--check-only"], ["wasi"], ["wasi", "--check-only"]];
        const destinations = modes.map((mode) => join(project, `recursive-rejected-${name}-${mode.join("-") || "native"}`));
        const runs = await Promise.all(modes.map((mode, index) => spawnAsync(binary, [snapshot, "--emit-path", destinations[index], ...mode])));
        for (const [index, mode] of modes.entries()) {
          const destination = destinations[index];
          const rejected = runs[index];
          if (rejected.error) throw rejected.error;
          assert.equal(rejected.status, 1, `${name} ${mode}\n${rejected.stdout}\n${rejected.stderr}`);
          const diagnostics = `${rejected.stdout}\n${rejected.stderr}`;
          if (name === "nonexhaustive-pre-dispatch-match") {
            assert.equal((diagnostics.match(/match on `Option` is not exhaustive/g) ?? []).length, 1,
              `${mode}: preparation must defer ordinary match warnings to the actual checking stage`);
          }
          if (name === "duplicate-pre-dispatch-constructor-field" || name === "unknown-pre-dispatch-constructor-variant") {
            const constructorWarning = name === "duplicate-pre-dispatch-constructor-field"
              ? /duplicate field `:count`/g : /enum `Option` does not have variant `:unknown`/g;
            assert.equal((diagnostics.match(constructorWarning) ?? []).length, 1,
              `${mode}: preparation must defer skipped constructor warnings to ordinary source checking`);
          }
          assert.match(diagnostics, expectedDiagnostic);
          assert.match(diagnostics, /calcit.assert-evidence/);
          if (name.startsWith("raw-shape-")) {
            assert.match(diagnostics, /E_FN_ARG_TYPE_MISMATCH/);
            assert.match(diagnostics, /@calcit\.assert-evidence\/run-tests @[0-9]/,
              "resolved raw constructors must locate the source call");
          }
          if (name.startsWith("empty-ref-")) {
            assert.match(diagnostics, /E_RESET_ARG_TYPE_MISMATCH/);
            const fixHint = /give the initializer explicit type context, e\.g\. `ref \$ assert-type \(Option :none\) \$ :: 'Option 'Number`/;
            if (name === "empty-ref-unannotated-write") assert.match(diagnostics, fixHint);
            else assert.doesNotMatch(diagnostics, fixHint);
          }
          if (name === "contradictory-loop-assertion" || name === "contradictory-captured-loop-assertion") {
            assert.match(diagnostics, /E_ASSERT_TYPE_MISMATCH/);
            assert.match(diagnostics, /assert-type cannot prove local `value`/);
          }
          if (name.startsWith("unproven-") && name.endsWith("-assertion")) {
            assert.match(diagnostics, /E_ASSERT_TYPE_UNPROVEN/);
            assert.match(diagnostics, /assert-type lacks independent input proof/);
          }
          const field = name.startsWith("wrong-scalar") ? "count"
            : ["broad-enum-payload", "open-enum-payload", "open-local-payload", "open-imported-branch", "wrong-fold-payload", "open-fold-output", "wrong-loop-payload-use", "wrong-matched-loop-payload", "open-loop-payload-use"].includes(name) ? "tree"
            : name === "broad-struct-payload" ? "cell"
            : ["wrong-empty-family", "open-signal-local"].includes(name) ? "signal"
            : name === "wrong-callback-return" ? "handler"
            : name.startsWith("unwrapped-node") ? "node"
            : name.startsWith("raw-pair-list") ? "children" : null;
          if (field !== null) {
            assert.match(diagnostics, /E_FN_ARG_TYPE_MISMATCH/);
            assert.ok(diagnostics.includes(`field \`:${field}\` expects type`), diagnostics);
            assert.match(diagnostics, /@calcit\.assert-evidence\/run-tests @[0-9]/,
              "constructor diagnostics must locate the source call, not only a generated macro");
          }
          await assertRejectedArtifacts(destination, `${name} ${mode}`, expectedDiagnostic, mode.includes("js"));
          assert.deepEqual(await readFile(snapshot), original);
        }
      }
      // The raw WASM export checks run once, in the second half.
      if (half === 0) return;
      setBody(nominalTests.map(test => test.code));

      // Raw WASM exports let the host supply malformed pointers despite source
      // schemas. Keep ordinary method calls and probe the allocation boundary.
      for (const [name, parameters, body, schema] of [
        ["make-state", [], ["WriteState", ":count", "1", ":label", "|kept"], "quote $ Fn (-> WriteState)"],
        ["make-list", ["layout"], ["[]", "layout", "9"], "quote $ Fn Number (-> $ List Number)"],
        ["raw-write", ["receiver"], ["receiver", ".assoc", ":count", "2"], "quote $ Fn WriteState (-> WriteState)"],
      ]) {
        run("edit", "def", `calcit.assert-evidence/${name}`, "--input-format", "json-ast", "--code",
          JSON.stringify(["defwasm-export", name, parameters, body]));
        run("edit", "schema", `calcit.assert-evidence/${name}`, "--input-format", "cirru", "--code", schema);
      }
      run("wasm", "--emit-path", nominalWasmOutput);
      const guardedModule = new WebAssembly.Module(await readFile(join(nominalWasmOutput, "program.wasm")));
      const forgedInstance = new WebAssembly.Instance(guardedModule, imports);
      const forgedState = forgedInstance.exports["make-state"]();
      const forgedMemory = new DataView(forgedInstance.exports.memory.buffer);
      const forgedList = forgedInstance.exports["make-list"](forgedMemory.getUint32(forgedState + 4, true));
      assert.throws(() => forgedInstance.exports["raw-write"](forgedList), WebAssembly.RuntimeError,
        "a List must not become a Struct");
      const forgedKindList = forgedInstance.exports["make-list"](0);
      forgedMemory.setUint32(forgedKindList, forgedMemory.getUint32(forgedState, true), true);
      forgedMemory.setUint32(forgedKindList + 4, forgedMemory.getUint32(forgedState + 4, true), true);
      assert.throws(() => forgedInstance.exports["raw-write"](forgedKindList), WebAssembly.RuntimeError,
        "a List carrying matching Struct count and layout_id must still fail allocation-kind validation");
      const controlInstance = new WebAssembly.Instance(guardedModule, imports);
      const controlOriginal = controlInstance.exports["make-state"]();
      const controlHeapAfterMake = controlInstance.exports.__heap_ptr.value;
      assert.ok(controlHeapAfterMake > controlOriginal, "make-state must allocate a Scratch-backed Struct");
      const controlUpdated = controlInstance.exports["raw-write"](controlOriginal);
      assert.notEqual(controlUpdated, controlOriginal, "valid WriteState update allocates a fresh Struct");
      assert.ok(
        controlInstance.exports.__heap_ptr.value > controlHeapAfterMake,
        "valid WriteState update advances __heap_ptr past controlHeapAfterMake",
      );
      assert.equal(new DataView(controlInstance.exports.memory.buffer).getFloat64(controlUpdated + 8, true), 2);
      for (const count of [-1, 0, 1, 3]) {
        const instance = new WebAssembly.Instance(guardedModule, imports);
        const original = instance.exports["make-state"]();
        const heapAfterMake = instance.exports.__heap_ptr.value;
        assert.ok(heapAfterMake > original, "make-state must allocate in Scratch before raw-write");
        const memory = new DataView(instance.exports.memory.buffer);
        memory.setUint32(original, count, true);
        assert.throws(() => instance.exports["raw-write"](original), WebAssembly.RuntimeError, `wrong count: ${count}`);
        assert.equal(memory.getFloat64(original + 8, true), 1, "rejected updates preserve the source field");
        assert.equal(
          instance.exports.__heap_ptr.value,
          heapAfterMake,
          "rejected updates must not advance __heap_ptr past make-state",
        );
        assert.equal(
          instance.exports["make-state"](),
          heapAfterMake + 8,
          "next allocation starts at heapAfterMake + 8 without clobbering the live receiver",
        );
      }
      for (const malformed of ["magic", "fractional", "unaligned", "outside", "nan", "negative"]) {
        const instance = new WebAssembly.Instance(guardedModule, imports);
        const original = instance.exports["make-state"]();
        const memory = new DataView(instance.exports.memory.buffer);
        if (malformed === "magic") memory.setUint32(original - 8, 0, true);
        const receiver = malformed === "fractional" ? original + 0.5
          : malformed === "unaligned" ? original + 1
          : malformed === "outside" ? memory.byteLength
          : malformed === "nan" ? NaN
          : malformed === "negative" ? -1 : original;
        assert.throws(() => instance.exports["raw-write"](receiver), WebAssembly.RuntimeError, malformed);
      }
      for (const offset of [8, 16]) {
        const instance = new WebAssembly.Instance(guardedModule, imports);
        const original = instance.exports["make-state"]();
        const heapAfterMake = instance.exports.__heap_ptr.value;
        assert.ok(heapAfterMake > original, "make-state must allocate in Scratch before raw-write");
        const memory = new DataView(instance.exports.memory.buffer);
        const magic = memory.getUint32(original - 8, true);
        const kind = memory.getUint32(original - 4, true);
        const layout = memory.getUint32(original + 4, true);
        const receiver = original + offset;
        memory.setUint32(receiver - 8, magic, true);
        memory.setUint32(receiver - 4, kind, true);
        memory.setUint32(receiver, 2, true);
        memory.setUint32(receiver + 4, layout, true);
        assert.throws(() => instance.exports["raw-write"](receiver), WebAssembly.RuntimeError,
          "a forged prefix or copy span beyond the allocated heap must trap");
        assert.equal(
          instance.exports.__heap_ptr.value,
          heapAfterMake,
          "heap-span rejection must not advance __heap_ptr past make-state",
        );
        assert.equal(
          instance.exports["make-state"](),
          heapAfterMake + 8,
          "next allocation starts at heapAfterMake + 8 after heap-span rejection",
        );
      }

      // Low-level stale metadata must trap instead of overwriting another field.
      setBody([["&struct:assoc-at", ["WriteState", ":count", "1", ":label", "|kept"], "1", ":count", "2"]]);
      run("wasm", "--emit-path", nominalWasmOutput);
      const staleModule = new WebAssembly.Module(await readFile(join(nominalWasmOutput, "program.wasm")));
      assert.throws(() => new WebAssembly.Instance(staleModule, imports).exports["run-tests"](), WebAssembly.RuntimeError);
    }),
    async () => {
      await copyFile("tests/fixtures/def-value-schema.cirru", snapshot);
      run("test", "--tag", "def-value-contract", "--require-match");
      run("test", "--tag", "diary-boundary", "--require-match");
      const diaryResponse = JSON.parse(run("query", "def", "app.main/verify-login-decode", "--format", "json"));
      assert.deepEqual(diaryResponse.diagnostics, []);
      const diaryTests = diaryResponse.data.tests.filter(test => test.tags.includes("diary-boundary"));
      assert.equal(diaryTests.length, 6);
      // Compile the definition-attached expressions themselves, not a JS rewrite
      // of the application boundary semantics.
      run("edit", "def", "app.main/verify-diary-boundaries", "--input-format", "json-ast", "--code",
        JSON.stringify(["defn", "verify-diary-boundaries", [], ...diaryTests.map(test => test.code), "&unit"]));
      run("edit", "schema", "app.main/verify-diary-boundaries", "--input-format", "cirru", "--code",
        "quote $ Fn (-> Unit)");
      run("config", "set", "init-fn", "app.main/verify-diary-boundaries");
      run("--check-only");
      const defValueOutput = join(project, "def-value-js-out");
      const openDiaryJs = spawnSync(binary, ["--emit-path", defValueOutput, snapshot, "js"], options);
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
      for (const [target, schema] of [
        ["app.values/initial-state", "quote $ Map Tag String"],
        ["app.main/initial-state", "quote $ Map Tag String"],
        ["app.main/state-alias", "quote $ Map Tag String"],
        ["app.reader/state-alias", "quote $ Map Tag String"],
        ["app.main/members", "quote $ Map String String"],
        ["app.main/answer", "quote $ :: 'String"],
      ]) {
        await copyFile("tests/fixtures/def-value-schema.cirru", snapshot);
        run("edit", "schema", target, "--input-format", "cirru", "--code", schema);
        const original = await readFile(snapshot);
        for (const mode of [["--check-only"], ["js"], ["wasm", "--check-only"], ["wasi", "--check-only"]]) {
          const result = spawnSync(binary, ["--emit-path", defValueOutput, snapshot, ...mode], options);
          if (result.error) throw result.error;
          assert.equal(result.status, 1, `${target} ${mode}\n${result.stdout}\n${result.stderr}`);
          assert.ok(`${result.stdout}\n${result.stderr}`.includes("E_SCHEMA_DEF_MISMATCH"));
          assert.deepEqual(await readFile(snapshot), original);
        }
      }
      // Declaration-owned field names must survive construction, reads and updates.
      await copyFile("tests/fixtures/def-value-schema.cirru", snapshot);
      run("test", "--tag", "struct-field-origin", "--require-match");
      const fieldTests = ["verify-map", "verify-optional", "verify-generic", "verify-generic-origin", "verify-update"].flatMap(name => {
        const report = JSON.parse(run("query", "def", `app.field-consumer/${name}`, "--format", "json"));
        assert.deepEqual(report.diagnostics, []);
        assert.equal(report.data.tests.length, 1);
        return report.data.tests.map(test => test.code);
      });
      run("edit", "def", "app.field-consumer/replay!", "--input-format", "json-ast", "--code",
        JSON.stringify(["defn", "replay!", [], ...fieldTests, "&unit"]));
      run("edit", "schema", "app.field-consumer/replay!", "--input-format", "cirru", "--code",
        "quote $ Fn (-> Unit)");
      run("config", "set", "init-fn", "app.field-consumer/replay!");
      run("config", "set", "reload-fn", "app.field-consumer/replay!");
      run("--check-only");
      const fieldOutput = join(project, "field-origin-js");
      run("--emit-path", fieldOutput, "js");
      const fieldModule = await import(pathToFileURL(join(fieldOutput, "app.field-consumer.mjs")).href);
      fieldModule.replay_$x_();
      for (const [name, expression] of [
        ["foreign-map-value", "owner/Database :users ({} (|one (User :name |wrong-origin))) :maybe (Option :none)"],
        ["wrong-map-value", "owner/Database :users ({} (|one 42)) :maybe (Option :none)"],
        ["foreign-option-value", "owner/Database :users ({}) :maybe (Option :some (User :name |wrong-origin))"],
        ["foreign-generic-field", "owner/Envelope :user (User :name |wrong-origin) :value 42"],
        ["foreign-update", "let ((db (owner/Database :users ({}) :maybe (Option :none)))) (db .assoc :maybe (Option :some (User :name |wrong-origin)))"],
      ]) {
        run("edit", "def", "app.field-consumer/replay!", "--overwrite", "--input-format", "cirru", "--code",
          `quote $ defn replay! () (${expression}) &unit`);
        const original = await readFile(snapshot);
        for (const mode of [["--check-only"], ["js"]]) {
          const output = join(project, `field-${name}-${mode[0] === "js" ? "js" : "native"}`);
          const result = spawnSync(binary, ["--emit-path", output, snapshot, ...mode], options);
          if (result.error) throw result.error;
          assert.equal(result.status, 1, `${name} ${mode}\n${result.stdout}\n${result.stderr}`);
          assert.match(`${result.stdout}\n${result.stderr}`, /expects type|E_FN_ARG_TYPE_MISMATCH/);
          assert.deepEqual(await readFile(snapshot), original);
          if (mode[0] === "js") await assertRejectedArtifacts(output, name, /expects type|E_FN_ARG_TYPE_MISMATCH/, true);
        }
      }

      // An Option payload keeps the contract of proven empty literals.
      await copyFile("tests/fixtures/def-value-schema.cirru", snapshot);
      run("test", "--tag", "optional-empty-field", "--require-match");
      const optionalTests = ["verify-empty", "verify-nil"].flatMap(name => {
        const report = JSON.parse(run("query", "def", `app.empty-fields/${name}`, "--format", "json"));
        assert.deepEqual(report.diagnostics, []);
        assert.equal(report.data.tests.length, 1);
        return report.data.tests.map(test => test.code);
      });
      run("edit", "def", "app.empty-fields/replay!", "--input-format", "json-ast", "--code",
        JSON.stringify(["defn", "replay!", [], ...optionalTests, "&unit"]));
      run("edit", "schema", "app.empty-fields/replay!", "--input-format", "cirru", "--code",
        "quote $ Fn (-> Unit)");
      run("config", "set", "init-fn", "app.empty-fields/replay!");
      run("config", "set", "reload-fn", "app.empty-fields/replay!");
      run("--check-only");
      const optionalOutput = join(project, "optional-empty-js");
      run("--emit-path", optionalOutput, "js");
      const optionalModule = await import(pathToFileURL(join(optionalOutput, "app.empty-fields.mjs")).href);
      optionalModule.replay_$x_();
      for (const [name, field, value] of [
        ["list-is-not-map", ":mapping", "[]"],
        ["set-is-not-map", ":mapping", "#{}"],
        ["map-is-not-list", ":items", "{}"],
        ["list-is-not-set", ":members", "[]"],
        ["wrong-map-key", ":mapping", "{} (|key |value)"],
        ["wrong-map-value", ":mapping", "{} (:key 42)"],
        ["wrong-list-value", ":items", "[] |wrong"],
        ["wrong-set-value", ":members", "#{} 42"],
        ["open-map-is-not-literal", ":mapping", "open-map"],
      ]) {
        const fields = [":mapping", ":items", ":members"].map(key => `${key} ${key === field ? `(Option :some (${value}))` : "(Option :none)"}`).join(" ");
        run("edit", "def", "app.empty-fields/replay!", "--overwrite", "--input-format", "cirru", "--code",
          `quote $ defn replay! () (Fields ${fields}) &unit`);
        const original = await readFile(snapshot);
        for (const mode of [["--check-only"], ["js"]]) {
          const output = join(project, `optional-${name}-${mode[0] === "js" ? "js" : "native"}`);
          const result = spawnSync(binary, ["--emit-path", output, snapshot, ...mode], options);
          if (result.error) throw result.error;
          assert.equal(result.status, 1, `${name} ${mode}\n${result.stdout}\n${result.stderr}`);
          assert.match(`${result.stdout}\n${result.stderr}`, /E_FN_ARG_TYPE_MISMATCH/);
          assert.deepEqual(await readFile(snapshot), original);
          if (mode[0] === "js") await assertRejectedArtifacts(output, name, /E_FN_ARG_TYPE_MISMATCH/, true);
        }
      }

      // Option evidence from a nil join must survive local bindings without proving open values.
      await copyFile("tests/fixtures/def-value-schema.cirru", snapshot);
      run("test", "--tag", "nullable-branch-binding", "--require-match");
      run("test", "--tag", "open-match-payload", "--require-match");
      // A `(:none) nil` branch is an E_OPTION_ERASED_TO_NIL error since 0.36.0
      // (#2124), so the defs that join through one fail the check; the `if`
      // and Result joins still reach their Option fields through `nil->option`.
      const erasingBindings = ["lookup-inline", "lookup-local", "decode-lookup", "decode-option", "retain-open"];
      {
        const result = spawnSync(binary, [snapshot, "--check-only", "--all-defs", "--format", "json"], options);
        if (result.error) throw result.error;
        assert.equal(result.status, 1, result.stderr);
        const report = JSON.parse(result.stdout);
        const erased = report.data.definitions
          .filter(item => item.diagnostics.some(diagnostic => diagnostic.code === "E_OPTION_ERASED_TO_NIL"))
          .map(item => item.definition)
          .filter(definition => definition.startsWith("app.binding-proof/"));
        assert.deepEqual(erased.sort(), erasingBindings.map(name => `app.binding-proof/${name}`).sort());
      }
      const bindingTests = ["if-value-first", "if-nil-first", "choose-option", "choose-nullable", "choose-nil",
        "decode-result"].flatMap(name => {
        const report = JSON.parse(run("query", "def", `app.binding-proof/${name}`, "--format", "json"));
        assert.deepEqual(report.diagnostics, []);
        assert.equal(report.data.tests.length, 1);
        return report.data.tests.map(test => test.code);
      });
      run("edit", "def", "app.binding-proof/replay!", "--input-format", "json-ast", "--code",
        JSON.stringify(["defn", "replay!", [], ...bindingTests, "&unit"]));
      run("edit", "schema", "app.binding-proof/replay!", "--input-format", "cirru", "--code",
        "quote $ Fn (-> Unit)");
      run("config", "set", "init-fn", "app.binding-proof/replay!");
      run("config", "set", "reload-fn", "app.binding-proof/replay!");
      run("--check-only");
      const bindingOutput = join(project, "nullable-binding-js");
      const openBindingJs = spawnSync(binary, ["--emit-path", bindingOutput, snapshot, "js"], options);
      assert.equal(openBindingJs.status, 1, "Typed Core IR JS rejects untyped Result<Dynamic, String> on decode-result");
      assert.match(openBindingJs.stdout + openBindingJs.stderr, /app\.binding-proof\/decode-result.*Dynamic/);
      const closedBindingTests = ["if-value-first", "if-nil-first", "choose-option", "choose-nullable", "choose-nil"]
        .flatMap(name => JSON.parse(run("query", "def", `app.binding-proof/${name}`, "--format", "json")).data.tests.map(test => test.code));
      run("edit", "def", "app.binding-proof/replay!", "--overwrite", "--input-format", "json-ast", "--code",
        JSON.stringify(["defn", "replay!", [], ...closedBindingTests, "&unit"]));
      run("--emit-path", bindingOutput, "js");
      const bindingModule = await import(pathToFileURL(join(bindingOutput, "app.binding-proof.mjs")).href);
      bindingModule.replay_$x_();
      run("edit", "def", "app.binding-proof/RequiredValue", "--input-format", "cirru", "--code",
        "quote $ defstruct RequiredValue (:value app.binding-proof/Value)");
      run("edit", "schema", "app.binding-proof/RequiredValue", "--input-format", "cirru", "--code", "quote 'StructDef");
      run("edit", "def", "app.binding-proof/RequiredOption", "--input-format", "cirru", "--code",
        "quote $ defstruct RequiredOption (:value $ quote $ Option String)");
      run("edit", "schema", "app.binding-proof/RequiredOption", "--input-format", "cirru", "--code", "quote 'StructDef");
      run("config", "set", "init-fn", "app.binding-proof/rejected");
      run("config", "set", "reload-fn", "app.binding-proof/rejected");
      for (const [name, type, expression, consumer] of [
        ["nullable-is-not-value", "'app.binding-proof/Value", "if present value nil", "RequiredValue :value selected"],
        ["reversed-nullable-is-not-value", "'app.binding-proof/Value", "if present nil value", "RequiredValue :value selected"],
        ["open-is-not-value", "'Dynamic", "if present value nil", "Box :value selected"],
        ["reversed-open-is-not-value", "'Dynamic", "if present nil value", "Box :value selected"],
        ["foreign-is-not-value", "'app.field-consumer/User", "if present value nil", "Box :value selected"],
        ["string-is-not-value", "'String", "if present value nil", "Box :value selected"],
        ["nil-is-not-option", "(:: 'Option 'String)", "if present value nil", "RequiredOption :value selected"],
        ["wrong-match-payload", "(:: 'Map 'String 'String)", "match (value .get |key) ((:some item) item) ((:none) nil)", "Box :value selected"],
        ["open-map-match", "(:: 'Map 'String 'Dynamic)", "match (value .get |key) ((:some item) item) ((:none) nil)", "Box :value selected"],
        ["reversed-open-map-match", "(:: 'Map 'String 'Dynamic)", "match (value .get |key) ((:none) nil) ((:some item) item)", "Box :value selected"],
        ["open-option-match", "(:: 'Option 'Dynamic)", "match value ((:some item) item) ((:none) nil)", "Box :value selected"],
        ["open-result-ok-match", "(:: 'Result 'Dynamic 'String)", "match value ((:ok item) item) ((:err reason) nil)", "Box :value selected"],
        ["open-result-err-match", "(:: 'Result 'String 'Dynamic)", "match value ((:ok item) nil) ((:err reason) reason)", "Box :value selected"],
        ["open-payload-alias", "(:: 'Option 'Dynamic)", "match value ((:some item) item) ((:none) nil)", "let ((alias selected)) (Box :value alias)"],
      ]) {
        run("edit", "def", "app.binding-proof/rejected", "--overwrite", "--input-format", "cirru", "--code",
          `quote $ defn rejected (present value) (let ((selected (${expression}))) (${consumer}) &unit)`);
        run("edit", "schema", "app.binding-proof/rejected", "--input-format", "cirru", "--code",
          `quote $ :: 'Fn $ {} (:args ([] 'Bool ${type})) (:return 'Unit)`);
        const original = await readFile(snapshot);
        for (const mode of [["--check-only"], ["js"]]) {
          const output = join(project, `binding-${name}-${mode[0] === "js" ? "js" : "native"}`);
          const result = spawnSync(binary, ["--emit-path", output, snapshot, ...mode], options);
          if (result.error) throw result.error;
          assert.equal(result.status, 1, `${name} ${mode}\n${result.stdout}\n${result.stderr}`);
          // Since #2233 a let-bound `if` nil join is itself a strict error.
          // A `(:none) nil` branch is itself an E_OPTION_ERASED_TO_NIL error since
          // 0.36.0 (#2124); `--check-only` still reports the field mismatch first,
          // the JS preflight may stop at the erasure.
          const erases = expression.includes("nil)") && expression.startsWith("match ");
          const diagnostic = expression.startsWith("if ") ? /E_FN_ARG_TYPE_MISMATCH|E_IMPLICIT_NIL_BRANCH/
            : erases && mode[0] === "js" ? /E_FN_ARG_TYPE_MISMATCH|E_OPTION_ERASED_TO_NIL/ : /E_FN_ARG_TYPE_MISMATCH/;
          assert.match(`${result.stdout}\n${result.stderr}`, diagnostic);
          assert.deepEqual(await readFile(snapshot), original);
          if (mode[0] === "js") await assertRejectedArtifacts(output, name, diagnostic, true);
        }
      }

      // A body hint describes the owning function, not a conversion of the
      // public contract or an independent source of caller trait capabilities.
      for (const [name, body, schema, call] of [
        ["conflicting-input", "quote $ defn rejected-body-hint (value) (hint-fn $ Fn String (-> String)) $ .slice value 0 $ Option :some 1",
          "quote $ Fn Number (-> String)", ["rejected-body-hint", "1"]],
        ["introduced-bound", "quote $ defn rejected-body-hint (value) (hint-fn $ Fn T (-> String) (:generics T) (:where $ T ToString)) $ to-string value",
          "quote $ Fn T (-> String) (:generics T)", ["rejected-body-hint", ["Unrendered", ":n", "1"]]],
        ["return-only-concrete", "quote $ defn rejected-body-hint () (hint-fn $ {} (:return (:: 'List 'Number))) ([] 1)",
          "quote $ Fn (-> $ List T) (:generics T)", ["rejected-body-hint"]],
        ["return-only-introduced-bound", "quote $ defn rejected-body-hint () (hint-fn $ {} (:where ({} ('T 'ToString)))) ([])",
          "quote $ Fn (-> $ List T) (:generics T)", ["rejected-body-hint"]],
        ["mismatched-rest-shape", "quote $ defn rejected-body-hint (value tail) (hint-fn $ Fn Number & String (-> String)) $ &list:nth tail 0",
          "quote $ Fn Number String (-> String)", ["rejected-body-hint", "1", "|Ada"]],
        ["duplicate-conflicting", "quote $ defn rejected-body-hint (value) (hint-fn $ Fn Number (-> String)) (hint-fn $ Fn String (-> String)) $ to-string value",
          "quote $ Fn Number (-> String)", ["rejected-body-hint", "1"]],
        ["duplicate-matching", "quote $ defn rejected-body-hint (value) (hint-fn $ Fn Number (-> String)) (hint-fn $ Fn Number (-> String)) $ to-string value",
          "quote $ Fn Number (-> String)", ["rejected-body-hint", "1"]],
        ["duplicate-local", "quote $ defn rejected-body-hint (value) (hint-fn $ Fn Number (-> String)) $ let ((render $ fn (item) (hint-fn $ Fn Number (-> String)) (hint-fn $ Fn String (-> String)) $ to-string item)) $ render value",
          "quote $ Fn Number (-> String)", ["rejected-body-hint", "1"]],
      ]) {
        await copyFile("tests/fixtures/trait-bound-return.cirru", snapshot);
        run("edit", "def", "fix-command.main/Unrendered", "--input-format", "cirru", "--code",
          "quote $ defstruct Unrendered (:n Number)");
        run("edit", "def", "fix-command.main/rejected-body-hint", "--input-format", "cirru", "--code", body);
        run("edit", "schema", "fix-command.main/rejected-body-hint", "--input-format", "cirru", "--code", schema);
        run("edit", "def", "fix-command.main/main!", "--overwrite", "--input-format", "json-ast", "--code",
          JSON.stringify(["defn", "main!", [], call]));
        run("edit", "schema", "fix-command.main/main!", "--input-format", "cirru", "--code",
          "quote $ Fn (-> String)");
        const original = await readFile(snapshot);
        for (const [mode, args] of [
          ["ordinary", ["--check-only", "--all-defs", "--format", "edn"]],
          ["independent", ["fix", "--rule", "concrete-return-proof-v1", "--ns", "fix-command.main", "--def", "rejected-body-hint", "--format", "edn"]],
          ["strict", ["fix", "--workflow", "strict", "--verify", "--format", "edn"]],
          ["native", []],
          ["js", ["--emit-path", join(project, `body-hint-${name}`), "js"]],
        ]) {
          const result = spawnSync(binary, [snapshot, ...args], options);
          if (result.error) throw result.error;
          assert.equal(result.status, 1, `${name}/${mode}\n${result.stdout}\n${result.stderr}`);
          assert.match(`${result.stdout}\n${result.stderr}`, /E_SCHEMA_DEF_MISMATCH/);
          if (name.startsWith("duplicate-")) {
            assert.match(`${result.stdout}\n${result.stderr}`, /only one body hint-fn Map/);
            if (name !== "duplicate-local" && (mode === "native" || mode === "js")) {
              assert.match(`${result.stdout}\n${result.stderr}`, /fix-command\.main\/rejected-body-hint @4(?:\D|$)/);
            }
          } else {
            assert.match(`${result.stdout}\n${result.stderr}`, /body hint cannot prove the declared callable contract|body hint schema mismatch/);
          }
          assert.deepEqual(await readFile(snapshot), original);
        }
      }

      await copyFile("tests/fixtures/trait-bound-return.cirru", snapshot);
      const traitOriginal = await readFile(snapshot);
      execFileSync(process.execPath, ["scripts/run-core-tests.mjs", "--snapshot", snapshot,
        "--backend", "native,js", "--tag", "body-hint-contract"],
      { ...options, env: { ...process.env, CALCIT_BIN: binary } });
      // Open Struct methods retain runtime dispatch and the existing result-kind
      // guard; callbacks and custom methods must still execute once in order.
      execFileSync(process.execPath, ["scripts/run-core-tests.mjs", "--snapshot", snapshot,
        "--backend", "native,js", "--tag", "update-method-contract"],
      { ...options, env: { ...process.env, CALCIT_BIN: binary } });
      run("test", "--require-match");
      run("fix", "--workflow", "strict", "--verify", "--format", "edn");
      assert.deepEqual(await readFile(snapshot), traitOriginal);
      const traitTests = [];
      for (const definition of ["checked-count", "render-with-trait", "identity-with-trait", "typed-rest-forward"]) {
        const response = JSON.parse(run("query", "def", `fix-command.main/${definition}`, "--format", "json"));
        assert.equal(response.data.tests.length, 1);
        traitTests.push(...response.data.tests.map(test => test.code));
      }
      run("edit", "def", "fix-command.main/main!", "--overwrite", "--input-format", "json-ast", "--code",
        JSON.stringify(["defn", "main!", [], ...traitTests, "&unit"]));
      run("--check-only");
      const traitOutput = join(project, "trait-return-js");
      run("--emit-path", traitOutput, "js");
      const traitGenerated = await import(pathToFileURL(join(traitOutput, "fix-command.main.mjs")).href);
      traitGenerated.main_$x_();
      for (const [name, target, command, code] of [
        ["wrong-result", "checked-count", "schema", "quote $ Fn T (-> String) (:generics T) (:where $ T Countable)"],
        ["open-generic-result", "identity-with-trait", "schema", "quote $ Fn T U (-> String) (:generics T U) (:where $ T fix-command.main/Renderable)"],
        ["dynamic-argument", "render-with-trait", "schema", "quote $ Fn T Dynamic (-> String) (:generics T) (:where $ T fix-command.main/Renderable)"],
        ["open-receiver", "checked-count", "schema", "quote $ Fn T (-> Number) (:generics T)"],
        ["wrong-argument", "render-with-trait", "def", "quote $ defn render-with-trait (value prefix) (.render value 1)"],
        ["missing-argument", "render-with-trait", "def", "quote $ defn render-with-trait (value prefix) (.render value)"],
        ["extra-argument", "render-with-trait", "def", "quote $ defn render-with-trait (value prefix) (.render value prefix prefix)"],
      ]) {
        await copyFile("tests/fixtures/trait-bound-return.cirru", snapshot);
        run("edit", command, `fix-command.main/${target}`, ...(command === "def" ? ["--overwrite"] : []),
          "--input-format", "cirru", "--code", code);
        const original = await readFile(snapshot);
        const rejected = spawnSync(binary, [snapshot, "fix", "--workflow", "strict", "--verify", "--format", "edn"], options);
        if (rejected.error) throw rejected.error;
        assert.equal(rejected.status, 1, `${name}\n${rejected.stdout}\n${rejected.stderr}`);
        assert.deepEqual(await readFile(snapshot), original);
      }
      // Core callable/collection/rest contracts already run in run-core-tests.mjs.
      // Keep fixture-only nominal and typed-rest contracts here, without replacing
      // their original expressions or duplicating the bundled core replay.
      for (const [source, namespace, definitions, expectedCount, outputName] of [
        ["tests/fixtures/count-contract.cirru", "fix-command.main", ["typed-rest-forward", "nominal-counts", "checked-open-count", "checked-string-count", "checked-core-alias-count", "local-bound-counts", "typed-loop-count"], 7, "count-contract-js"],
        ["tests/fixtures/typed-rest-spread.cirru", "fix-command.main", ["typed-rest-forward"], 2, "typed-rest-spread-js"],
      ]) {
        await copyFile(source, snapshot);
        const original = await readFile(snapshot);
        const expressions = [];
        for (const definition of definitions) {
          run("test", `${namespace}/${definition}`, "--require-match");
          const response = JSON.parse(run("query", "def", `${namespace}/${definition}`, "--format", "json"));
          assert.deepEqual(response.diagnostics, []);
          expressions.push(...response.data.tests.map(test => test.code));
        }
        assert.equal(expressions.length, expectedCount);
        assert.deepEqual(await readFile(snapshot), original);
        run("edit", "def", `${namespace}/replay-count-tests`, "--input-format", "json-ast", "--code",
          JSON.stringify(["defn", "replay-count-tests", [], ...expressions, "&unit"]));
        run("edit", "schema", `${namespace}/replay-count-tests`, "--input-format", "cirru", "--code",
          "quote $ Fn (-> Unit)");
        run("config", "set", "init-fn", `${namespace}/replay-count-tests`);
        run("config", "set", "reload-fn", `${namespace}/replay-count-tests`);
        run("--check-only");
        const output = join(project, outputName);
        if (outputName === "count-contract-js") {
          const openCountJs = spawnSync(binary, [snapshot, "--emit-path", output, "js"], options);
          assert.equal(openCountJs.status, 1, "Typed Core IR JS rejects open Dynamic reflection count helpers");
          assert.match(openCountJs.stdout + openCountJs.stderr, /Dynamic/);
          const staticExpressions = [];
          for (const definition of ["typed-rest-forward", "nominal-counts", "local-bound-counts", "typed-loop-count"]) {
            const response = JSON.parse(run("query", "def", `${namespace}/${definition}`, "--format", "json"));
            staticExpressions.push(...response.data.tests.map(test => test.code));
          }
          run("edit", "def", `${namespace}/replay-count-tests`, "--overwrite", "--input-format", "json-ast", "--code",
            JSON.stringify(["defn", "replay-count-tests", [], ...staticExpressions, "&unit"]));
          run("edit", "schema", `${namespace}/replay-count-tests`, "--input-format", "cirru", "--code",
            "quote $ Fn (-> Unit)");
        }
        run("--emit-path", output, "js");
        const generated = await import(pathToFileURL(join(output, `${namespace}.mjs`)).href);
        generated.replay_count_tests();
      }
      // Assignment is not a new generic invocation. Neither a concrete producer
      // nor an unrelated binder may specialize an established local contract.
      for (const [name, parameters, body, types, generics, arguments_] of [
        ["concrete-assignment", ["value"], ["set!", "value", ["[]", "|wrong"]], "'T", "'T", [["[]", "1"]]],
        ["unrelated-assignment", ["value", "replacement"], ["set!", "value", "replacement"], "'T 'U", "'T 'U", [["[]", "1"], ["[]", "|wrong"]]],
      ]) {
        await copyFile("tests/fixtures/count-contract.cirru", snapshot);
        run("edit", "def", "fix-command.main/rejected-assignment", "--input-format", "json-ast", "--code",
          JSON.stringify(["defn", "rejected-assignment", parameters, body, "value"]));
        run("edit", "schema", "fix-command.main/rejected-assignment", "--input-format", "cirru", "--code",
          `quote $ :: 'Fn $ {} (:args ([] ${types})) (:return 'T) (:generics ([] ${generics})) (:features (#{} :js-ffi))`);
        run("edit", "def", "fix-command.main/main!", "--overwrite", "--input-format", "json-ast", "--code",
          JSON.stringify(["defn", "main!", [], ["rejected-assignment", ...arguments_], "&unit"]));
        run("edit", "schema", "fix-command.main/main!", "--input-format", "cirru", "--code",
          "quote $ Fn (-> Unit) (:features :js-ffi)");
        run("config", "set", "init-fn", "fix-command.main/main!");
        run("config", "set", "reload-fn", "fix-command.main/main!");
        const original = await readFile(snapshot);
        for (const [mode, args] of [
          ["ordinary", ["--check-only", "--all-defs", "--format", "json"]],
          ["independent", ["fix", "--rule", "concrete-return-proof-v1", "--ns", "fix-command.main", "--def", "rejected-assignment", "--format", "json"]],
          ["strict", ["fix", "--workflow", "strict", "--verify", "--format", "json"]],
          ["js", ["--emit-path", join(project, name), "js"]],
        ]) {
          const rejected = spawnSync(binary, [snapshot, ...args], options);
          if (rejected.error) throw rejected.error;
          assert.equal(rejected.status, 1, `${name}/${mode}\n${rejected.stdout}\n${rejected.stderr}`);
          assert.match(`${rejected.stdout}\n${rejected.stderr}`, /E_CALL_ARGUMENT_UNPROVEN/);
          assert.match(`${rejected.stdout}\n${rejected.stderr}`, /set! value cannot prove the local/);
          assert.deepEqual(await readFile(snapshot), original);
        }
      }
      // set! is a JS-FFI host operation. Its positive language contracts live in
      // attached tests and execute on the actual supported backend, not native.
      // Export through query/edit rather than copying unrelated relative modules
      // configured by the original test-js main entry.
      await copyFile("tests/fixtures/count-contract.cirru", snapshot);
      const assignmentSource = JSON.parse(execFileSync(binary, ["calcit/test-js.cirru", "query", "def",
        "test-js.main/reassign-same-generic", "--format", "json"], options)).data;
      assert.equal(assignmentSource.tests.length, 3);
      run("edit", "def", "fix-command.main/reassign-same-generic", "--input-format", "json-ast", "--code",
        JSON.stringify(assignmentSource.code));
      run("edit", "schema", "fix-command.main/reassign-same-generic", "--input-format", "json-ast", "--code",
        JSON.stringify(["::", "'Fn", ["{}", ...assignmentSource.schema.slice(1).filter(field => field[0] !== ":kind")]]));
      for (const test of assignmentSource.tests) {
        run("edit", "add-test", "fix-command.main/reassign-same-generic", test.name, "--input-format", "json-ast",
          "--code", JSON.stringify(test.code));
      }
      execFileSync(process.execPath, ["scripts/run-core-tests.mjs", "--snapshot", snapshot,
        "--backend", "js", "--target", "fix-command.main/reassign-same-generic"],
      { ...options, env: { ...process.env, CALCIT_BIN: binary } });

      // An open or concrete result cannot independently prove a bare generic
      // return, whether it is the whole result or one branch; a kind predicate on the
      // generic argument proves only a branch returning that argument (#2187).
      for (const [name, body, accepted] of [
        ["open-list-for-bare-t", "([])", false],
        ["concrete-list-for-bare-t", "([] 1)", false],
        ["open-branch-for-bare-t", "(if (= 1 1) ([] 1) xs)", false],
        ["same-t-branches", "(if (= 1 1) xs xs)", true],
        ["guarded-list-branch", "(if (list? xs) ([] 1) xs)", false],
        ["guarded-input-branch", "(if (list? xs) xs ([] 1))", false],
        ["guarded-input-alias", "(if (list? xs) (let ((ys xs)) ys) xs)", true],
      ]) {
        await copyFile("tests/fixtures/count-contract.cirru", snapshot);
        run("edit", "def", "fix-command.main/bare-return", "--input-format", "cirru", "--code",
          `quote $ defn bare-return (xs) ${body}`);
        run("edit", "schema", "fix-command.main/bare-return", "--input-format", "cirru", "--code",
          "quote $ Fn T (-> T) (:generics T) (:open :reflect)");
        run("edit", "def", "fix-command.main/bare-return-entry", "--input-format", "cirru", "--code",
          "quote $ defn bare-return-entry () (bare-return 1) &unit");
        run("edit", "schema", "fix-command.main/bare-return-entry", "--input-format", "cirru", "--code",
          "quote $ Fn (-> Unit)");
        run("config", "set", "init-fn", "fix-command.main/bare-return-entry");
        const result = spawnSync(binary, [snapshot, "fix", "--workflow", "strict", "--verify", "--format", "json"], options);
        if (result.error) throw result.error;
        assert.equal(JSON.parse(result.stdout).data.workflow.status, accepted ? "passed" : "failed", `${name}\n${result.stdout}`);
      }
      for (const [name, input, body, outputType, accepted] of [
        // Nominal `assoc` is lowered to a Struct update after direct-call checks;
        // the strict field-value proof must still run before that lowering.
        ["assoc-struct-wrong-field", "'fix-command.main/Point", "assoc xs :x |wrong", "'fix-command.main/Point", false],
        ["assoc-struct-same-field", "'fix-command.main/Point", "assoc xs :x 3", "'fix-command.main/Point", true],
        ["assoc-struct-string-wrong-field", "'fix-command.main/Point", "assoc xs |x |wrong", "'fix-command.main/Point", false],
        ["assoc-struct-string-same-field", "'fix-command.main/Point", "assoc xs |x 3", "'fix-command.main/Point", true],
      ]) {
        await copyFile("tests/fixtures/count-contract.cirru", snapshot);
        run("edit", "def", "fix-command.main/Point", "--input-format", "cirru", "--code",
          "quote $ defstruct Point (:x Number)");
        run("edit", "def", "fix-command.main/rejected-map", "--input-format", "cirru", "--code",
          `quote $ defn rejected-map (xs) (${body})`);
        run("edit", "schema", "fix-command.main/rejected-map", "--input-format", "cirru", "--code",
          `quote $ :: 'Fn $ {} (:args $ [] ${input}) (:return ${outputType})`);
        const result = spawnSync(binary, [snapshot, "fix", "--workflow", "strict", "--verify", "--format", "json"], options);
        if (result.error) throw result.error;
        const report = JSON.parse(result.stdout);
        const diagnostics = report.diagnostics.filter(diagnostic => diagnostic.definition === "fix-command.main/rejected-map");
        if (accepted) {
          assert.equal(result.status, 0, `${name}\n${result.stdout}\n${result.stderr}`);
          assert.deepEqual(diagnostics, [], name);
        } else {
          assert.equal(result.status, 1, `${name}\n${result.stdout}\n${result.stderr}`);
          assert.ok(diagnostics.some(diagnostic => diagnostic.code === "E_CALL_ARGUMENT_MISMATCH"
            && /argument 3: expected `:number`, got `:string`/.test(diagnostic.message)
            && diagnostic.hint?.includes("Nominal field :x;")), `${name}\n${result.stdout}`);
        }
      }
      // Original Map callback types stay constrained; a typed internal fold must
      // not specialize open payloads or accept contradictory input/output contracts.
      for (const [name, input, body, outputType, generics = ""] of [
        ["wrong-key", "(:: 'Map 'Number 'Number)", "map-list-kv xs $ fn (key value) (hint-fn $ {} (:args $ [] 'String 'Number) (:return 'Number)) value", "(:: 'List 'Number)"],
        ["wrong-value", "(:: 'Map 'String 'Number)", "map-list-kv xs $ fn (key value) (hint-fn $ {} (:args $ [] 'String 'String) (:return 'String)) value", "(:: 'List 'String)"],
        ["open-value", "(:: 'Map 'String 'Dynamic)", "map-list-kv xs $ fn (key value) (hint-fn $ {} (:args $ [] 'String 'Number) (:return 'Number)) value", "(:: 'List 'Number)"],
        ["wrong-result", "(:: 'Map 'String 'Number)", "map-list-kv xs $ fn (key value) |wrong", "(:: 'List 'Number)"],
        ["pair-scalar-is-not-list", "(:: 'Map 'String (:: 'Map 'Tag 'Dynamic))", "&list:map-pair (&map:to-list xs) $ fn (key value) 4", "(:: 'List (:: 'List 'Dynamic))"],
        ["pair-open-value-is-not-number", "(:: 'Map 'String (:: 'Map 'Tag 'Dynamic))", "let ((consume (fn (numbers) (hint-fn $ {} (:args $ [] (:: 'List 'Number)) (:return 'Number)) (count numbers)))) (consume (&list:map-pair (&map:to-list xs) (fn (key value) value)))", "'Number"],
        ["pair-input-is-not-proven", "(:: 'Map 'String (:: 'Map 'Tag 'Dynamic))", "&list:map-pair (&map:to-list xs) $ fn (key value) (hint-fn $ {} (:args $ [] 'String 'Number) (:return 'Number)) value", "(:: 'List 'Number)"],
        ["wrong-decision", "(:: 'Map 'String 'Number)", "filter-map-kv xs $ fn (key value) true", "(:: 'Map 'String 'Number)"],
        ["wrong-predicate", "(:: 'Map 'String 'Number)", "xs .filter-kv $ fn (key value) 1", "(:: 'Map 'String 'Number)"],
        ["rigid-key", "(:: 'Map 'K 'V)", "map-list-kv xs $ fn (key value) (hint-fn $ {} (:args $ [] 'String 'V) (:return 'V)) value", "(:: 'List 'V)", "(:generics $ [] 'K 'V)"],
        ["rigid-result", "(:: 'Map 'K 'V)", "map-list-kv xs $ fn (key value) key", "(:: 'List 'U)", "(:generics $ [] 'K 'V 'U)"],
      ]) {
        await copyFile("tests/fixtures/count-contract.cirru", snapshot);
        run("edit", "def", "fix-command.main/rejected-map", "--input-format", "cirru", "--code",
          `quote $ defn rejected-map (xs) (${body})`);
        run("edit", "schema", "fix-command.main/rejected-map", "--input-format", "cirru", "--code",
          `quote $ :: 'Fn $ {} (:args $ [] ${input}) (:return ${outputType}) ${generics}`);
        const original = await readFile(snapshot);
        if (generics) {
          // Generic declarations are audited independently rather than trusted
          // through entry-only preprocessing of an uninstantiated function.
          const rejected = spawnSync(binary, [snapshot, "fix", "--workflow", "strict", "--verify",
            "--format", "json"], options);
          if (rejected.error) throw rejected.error;
          assert.equal(rejected.status, 1, `${name}\n${rejected.stdout}\n${rejected.stderr}`);
          const report = JSON.parse(rejected.stdout);
          assert.ok(report.diagnostics.some(diagnostic => diagnostic.definition === "fix-command.main/rejected-map"
            && /^(?:E_CALL_ARGUMENT_UNPROVEN|E_CONCRETE_RETURN_UNPROVEN|E_ERASED_GENERIC_RELATION)$/.test(diagnostic.code)),
            `${name}: missing independent generic proof diagnostic\n${rejected.stdout}`);
          assert.deepEqual(await readFile(snapshot), original);
          continue;
        }
        for (const mode of [[], ["js"]]) {
          const output = join(project, `map-rejected-${name}-${mode[0] ?? "native"}`);
          const rejected = spawnSync(binary, [snapshot, "--init-fn", "fix-command.main/rejected-map",
            "--reload-fn", "fix-command.main/rejected-map", ...(mode.length === 0 ? ["--check-only"] : []), "--emit-path", output, ...mode], options);
          if (rejected.error) throw rejected.error;
          assert.equal(rejected.status, 1, `${name} ${mode}\n${rejected.stdout}\n${rejected.stderr}`);
          assert.match(`${rejected.stdout}\n${rejected.stderr}`, /(?:E_FN_ARG_TYPE_MISMATCH|E_METHOD_ARG_TYPE_MISMATCH|E_FN_RETURN_TYPE_MISMATCH|E_CALL_ARGUMENT_UNPROVEN|E_ERASED_GENERIC_RELATION)/);
          assert.deepEqual(await readFile(snapshot), original);
          await assertRejectedArtifacts(output, name, /(?:E_FN_ARG_TYPE_MISMATCH|E_METHOD_ARG_TYPE_MISMATCH|E_FN_RETURN_TYPE_MISMATCH|E_CALL_ARGUMENT_UNPROVEN|E_ERASED_GENERIC_RELATION)/, mode[0] === "js");
        }
      }
      for (const [name, body, schema] of [
        ["nil", ["count", "nil"], "quote $ Fn (-> Number)"],
        ["number", ["count", "1"], "quote $ Fn (-> Number)"],
        ["function", ["count", ["fn", [], "1"]], "quote $ Fn (-> Number)"],
        ["dynamic", ["count", "value"], "quote $ Fn Dynamic (-> Number)"],
        ["unbounded-generic", ["count", "value"], "quote $ Fn T (-> Number) (:generics T)"],
        ["explicit-open-inline", [["fn", ["value"], ["hint-fn", ["{}", [":args", ["[]", "'Dynamic"]], [":return", "'Number"]]], ["count", "value"]], ["[]", "1", "2"]],
          "quote $ Fn (-> Number)"],
      ]) {
        await copyFile("tests/fixtures/count-contract.cirru", snapshot);
        run("edit", "def", "fix-command.main/rejected-count", "--input-format", "json-ast", "--code",
          JSON.stringify(["defn", "rejected-count", name === "dynamic" || name === "unbounded-generic" ? ["value"] : [], body]));
        run("edit", "schema", "fix-command.main/rejected-count", "--input-format", "cirru", "--code", schema);
        run("edit", "def", "fix-command.main/main!", "--overwrite", "--input-format", "json-ast", "--code",
          JSON.stringify(["defn", "main!", [], ["rejected-count", ...(name === "dynamic" ? [["parse-cirru-edn", "|1"]] : name === "unbounded-generic" ? ["1"] : [])], "&unit"]));
        const original = await readFile(snapshot);
        const rejected = spawnSync(binary, [snapshot, "fix", "--workflow", "strict", "--verify", "--format", "json"], options);
        if (rejected.error) throw rejected.error;
        assert.equal(rejected.status, 1, `${name}\n${rejected.stdout}\n${rejected.stderr}`);
        const report = JSON.parse(rejected.stdout);
        // Read the actual failed workflow, not the available-rule catalog.
        assert.equal(report.data.workflow.status, "failed");
        assert.ok(JSON.stringify(report.data.workflow).includes("E_GENERIC_WHERE_BOUND_MISMATCH"),
          `${name}: missing bound diagnostic\n${JSON.stringify(report.data.workflow)}`);
        assert.deepEqual(await readFile(snapshot), original);
      }
      // Same-name user functions return Bool, not a trusted core type predicate.
      for (const name of ["string?", "list?", "map?", "set?", "enum?", "struct?"]) {
        await copyFile("tests/fixtures/count-contract.cirru", snapshot);
        run("edit", "add-ns", "fix-command.fake");
        run("edit", "def", `fix-command.fake/${name}`, "--input-format", "cirru", "--code", "quote $ fn (value) true");
        run("edit", "schema", `fix-command.fake/${name}`, "--input-format", "cirru", "--code",
          "quote $ Fn Dynamic (-> Bool)");
        // Calling the ordinary Bool-returning function remains legal. Only using
        // its short name as evidence for an open value must be rejected.
        run("eval", "--dep", `${project}/`, `assert= true $ fix-command.fake/${name} 1`);
        run("edit", "def", "fix-command.main/rejected-predicate", "--input-format", "json-ast", "--code",
          JSON.stringify(["defn", "rejected-predicate", ["value"], ["if", [`fix-command.fake/${name}`, "value"], ["count", "value"], "0"]]));
        run("edit", "schema", "fix-command.main/rejected-predicate", "--input-format", "cirru", "--code",
          "quote $ Fn Dynamic (-> Number)");
        run("edit", "def", "fix-command.main/main!", "--overwrite", "--input-format", "cirru", "--code",
          "quote $ defn main! () (rejected-predicate 1) &unit");
        const original = await readFile(snapshot);
        for (const mode of [["--check-only"], [], ["js"], ["wasm"], ["wasi"]]) {
          const output = join(project, `predicate-rejected-${name}-${mode.join("-") || "native"}`);
          const rejected = spawnSync(binary, [snapshot, "--emit-path", output, ...mode], options);
          if (rejected.error) throw rejected.error;
          assert.equal(rejected.status, 1, `${name} ${mode.join(" ")}\n${rejected.stdout}\n${rejected.stderr}`);
          assert.match(`${rejected.stdout}\n${rejected.stderr}`, /E_GENERIC_WHERE_BOUND_MISMATCH/);
          assert.deepEqual(await readFile(snapshot), original);
          await assertRejectedArtifacts(output, name, /E_GENERIC_WHERE_BOUND_MISMATCH/);
        }
      }
      // A project may supply calcit.core instead of the embedded namespace.
      // Its source-defined guards must not gain proofs from the namespace name.
      for (const [name, answer, guardedBranch] of [["js-present?", "true", 1], ["js-nullish?", "false", 2]]) {
        await copyFile("crates/calcit-core/cirru/calcit-core.cirru", snapshot);
        run("edit", "def", `calcit.core/${name}`, "--overwrite", "--input-format", "cirru", "--code", `quote $ defn ${name} (value) ${answer}`);
        run("edit", "add-ns", "calcit.predicate-origin");
        run("edit", "def", "calcit.predicate-origin/consume-present", "--input-format", "cirru", "--code",
          "quote $ defn consume-present (value) &unit");
        run("edit", "schema", "calcit.predicate-origin/consume-present", "--input-format", "cirru", "--code",
          "quote $ Fn JsObject (-> Unit)");
        const branches = ["&unit", "&unit"];
        branches[guardedBranch - 1] = ["consume-present", "value"];
        const hint = ["hint-fn", ["{}", [":args", ["[]", ["::", "'JsNullish", "'JsObject"]]], [":return", "'Unit"], [":features", ["#{}", ":js-ffi"]]]];
        run("edit", "def", "calcit.predicate-origin/rejected-guard", "--input-format", "json-ast", "--code",
          JSON.stringify(["defn", "rejected-guard", ["value"], hint, ["if", [name, "value"], ...branches]]));
        run("edit", "schema", "calcit.predicate-origin/rejected-guard", "--input-format", "cirru", "--code",
          "quote $ Fn (JsNullish JsObject) (-> Unit) (:features :js-ffi)");
        // Deliberately construct one host-nullability boundary for this rejection
        // fixture; do not rely on a mismatched Unit argument or lazy Fn reflection.
        run("edit", "def", "calcit.predicate-origin/main!", "--input-format", "json-ast", "--code",
          JSON.stringify(["defn", "main!", [],
            ["hint-fn", ["{}", [":args", ["[]"]], [":return", "'Unit"], [":features", ["#{}", ":js-ffi"]]]],
            ["rejected-guard", ["unsafe-coerce", "&unit", ["::", "'JsNullish", "'JsObject"]]], "&unit"]));
        run("config", "set", "init-fn", "calcit.predicate-origin/main!");
        run("config", "set", "reload-fn", "calcit.predicate-origin/main!");
        const original = await readFile(snapshot);
        for (const mode of [["--check-only"], [], ["js"], ["wasm"], ["wasi"]]) {
          const output = join(project, `source-predicate-rejected-${name}-${mode.join("-") || "native"}`);
          const rejected = spawnSync(binary, [snapshot, "--emit-path", output, ...mode], options);
          if (rejected.error) throw rejected.error;
          assert.equal(rejected.status, 1, `${name} source core ${mode.join(" ")}\n${rejected.stderr}`);
          assert.match(`${rejected.stdout}\n${rejected.stderr}`, /E_FN_ARG_TYPE_MISMATCH/);
          assert.deepEqual(await readFile(snapshot), original);
          await assertRejectedArtifacts(output, name, /E_FN_ARG_TYPE_MISMATCH/);
        }
      }
      // A core predicate with the original schema still needs to prove its guard.
      run("edit", "def", "calcit.core/struct-def?", "--overwrite", "--input-format", "cirru", "--code",
        "quote $ defn struct-def? (value) true");
      run("edit", "def", "calcit.predicate-origin/main!", "--overwrite", "--input-format", "cirru", "--code",
        "quote $ defn main! () (struct-def? 1) &unit");
      const falseGuard = spawnSync(binary, [snapshot, "--check-only"], options);
      if (falseGuard.error) throw falseGuard.error;
      assert.equal(falseGuard.status, 1);
      assert.match(falseGuard.stderr, /struct-def\?: the true result does not prove the declared type/);
    },
    async () => {
      // #2430: a known callback's parameter count is part of its call contract.
      await copyFile("tests/fixtures/count-contract.cirru", snapshot);
      const fnType = (args, rest) => ["::", "'Fn", ["{}", [":args", ["[]", ...args]], [":return", "'Number"],
        ...(rest ? [[":rest", rest]] : [])]];
      const oneType = fnType(["'Number"]);
      const zeroType = fnType([]);
      const optionalType = fnType(["'Number", ["::", "'Option", "'Number"]]);
      const restType = fnType(["'Number"], "'Number");
      const define = (name, code, schema) => [
        ["edit", "def", `fix-command.main/${name}`, "--overwrite", "--input-format", "json-ast", "--code", JSON.stringify(code)],
        ["edit", "schema", `fix-command.main/${name}`, "--input-format", "json-ast", "--code", JSON.stringify(schema)],
      ];
      const transact = commands => {
        const code = JSON.stringify(commands);
        const preview = JSON.parse(run("edit", "transaction", "--code", code, "--dry-run", "--format", "json"));
        run("edit", "transaction", "--code", code, "--expect-revision", preview.scoped_revision);
      };
      transact([
        ...define("onearg", ["defn", "onearg", ["n"], ["inc", "n"]], oneType),
        ...define("zeroarg", ["defn", "zeroarg", [], "8"], zeroType),
        ...define("optional-arg", ["defn", "optional-arg", ["n", "delta"], "n"], optionalType),
        ...define("rest-args", ["defn", "rest-args", ["n", "&", "values"], "n"], restType),
      ]);
      const cases = [
        ["extra", oneType, "onearg", ["callback", "7", "8"], /expects 1 args, got 2/],
        ["missing", oneType, "onearg", ["callback"], /expects 1 args, got 0/],
        ["alias", oneType, "onearg", ["let", [["alias", "callback"]], ["alias", "7", "8"]], /expects 1 args, got 2/],
        ["capture", oneType, "onearg", ["let", [["captured", ["fn", [], ["hint-fn", ["{}", [":args", ["[]"]], [":return", "'Number"]]], ["callback", "7", "8"]]]], ["captured"]], /expects 1 args, got 2/],
        ["computed", oneType, "onearg", ["let", [["stored", ["ref", "callback"]]], [["deref", "stored"], "7", "8"]], /expects 1 args, got 2/],
        ["zero-extra", zeroType, "zeroarg", ["callback", "7"], /expects 0 args, got 1/],
        ["optional-missing", optionalType, "optional-arg", ["callback"], /expects 1\.\.=2 args, got 0/],
        ["optional-extra", optionalType, "optional-arg", ["callback", "7", ["Option", ":some", "2"], "9"], /expects 1\.\.=2 args, got 3/],
        ["rest-missing", restType, "rest-args", ["callback"], /expects at least 1 args, got 0/],
        ["spread-extra", oneType, "onearg", ["callback", "&", ["[]"], "7", "8"], /expects 1 args, got 2/],
        ["spread-missing", oneType, "onearg", ["callback", "&", ["[]"]], /expects 1 args, got 0/],
      ];
      // Check default proof audit, independently of the enclosing fixture mode.
      const checkedOptions = { ...options, env: { ...process.env, CALCIT_PROOF_AUDIT: "1" } };
      const diagnostic = /E_LOCAL_FN_ARG_TYPE_MISMATCH/;
      for (const [name, callbackType, callee, expression, message] of cases) {
        transact([
          ...define("invoke", ["defn", "invoke", ["callback"], expression], fnType([callbackType])),
          ...define("main!", ["defn", "main!", [], ["println", "|arity-side-effect-must-not-run"],
            ["assert=", "8", ["invoke", callee]], "&unit"],
          ["::", "'Fn", ["{}", [":args", ["[]"]], [":return", "'Unit"], [":features", ["#{}", ":io"]]]]),
        ]);
        const original = await readFile(snapshot);
        const checked = spawnSync(binary, [snapshot, "--check-only", "--all-defs", "--format", "json"], checkedOptions);
        assert.ifError(checked.error);
        assert.equal(checked.status, 1, `${name}\n${checked.stdout}\n${checked.stderr}`);
        const definition = JSON.parse(checked.stdout).data.definitions.find(item => item.definition === "fix-command.main/invoke");
        assert.equal(definition.status, "failed", `${name}: ${JSON.stringify(definition)}`);
        const problem = definition.diagnostics.find(item => diagnostic.test(item.code));
        assert.ok(problem, JSON.stringify(definition));
        assert.match(problem.message, message);
        assert.ok(problem.path.length > 0, "the callback call retains its source coordinate");
        const strict = spawnSync(binary, [snapshot, "fix", "--workflow", "strict", "--verify", "--format", "json"], checkedOptions);
        assert.ifError(strict.error);
        assert.equal(strict.status, 1, `${name}\n${strict.stdout}\n${strict.stderr}`);
        const report = JSON.parse(strict.stdout);
        assert.equal(report.data.workflow.status, "failed");
        assert.match(JSON.stringify(report.data.workflow), diagnostic);
        for (const mode of [[], ["js"], ["wasm"], ["wasi"]]) {
          const output = join(project, `callback-arity-${name}-${mode[0] ?? "native"}`);
          const rejected = spawnSync(binary, [snapshot, "--emit-path", output, ...mode], checkedOptions);
          assert.ifError(rejected.error);
          assert.equal(rejected.status, 1, `${name} ${mode}\n${rejected.stdout}\n${rejected.stderr}`);
          const detail = mode[0] === "js"
            ? await readFile(join(output, "calcit.build-errors.mjs"), "utf8")
            : `${rejected.stdout}\n${rejected.stderr}`;
          assert.match(detail, diagnostic);
          assert.match(detail, message);
          assert.doesNotMatch(rejected.stdout, /^arity-side-effect-must-not-run$/m);
          await assertRejectedArtifacts(output, name, diagnostic);
        }
        assert.deepEqual(await readFile(snapshot), original);
      }
      execFileSync(process.execPath, ["scripts/run-core-tests.mjs", "--snapshot", "calcit/test-types-inference.cirru",
        "--target", "test-types-inference.main/test-fn-inference", "--tag", "callback-arity",
        "--backend", "native,js"], { ...options, env: { ...process.env, CALCIT_BIN: binary } });
      console.log("Known callback arity rejects before effects/emission; fixed, optional, rest and captured calls retain native/JS behavior");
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
