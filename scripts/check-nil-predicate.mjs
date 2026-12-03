import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import { copyFile, mkdtemp, readFile, rm, symlink } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { pathToFileURL } from "node:url";

const binary = resolve(process.env.CALCIT_BIN ?? "target/debug/calcit");
const run = (...args) => execFileSync(binary, args, {
  encoding: "utf8", stdio: "pipe", timeout: 60000, maxBuffer: 16 * 1024 * 1024,
});
const corePath = resolve("crates/calcit-core/cirru/calcit-core.cirru");
const core = JSON.parse(run("cirru", "parse-edn", "--file", corePath));
assert.equal(core[":files"]["'calcit.core"].defs["'some?"], undefined, "`some?` was removed in 0.29.0");
const canonicalTests = core[":files"]["'calcit.core"].defs["'non-nil?"].tests;
assert.deepEqual(canonicalTests.map(test => test.name).sort(), [
  "distinguishes-nil-from-values-and-option-variants", "typed-callers-preserve-non-nil-semantics",
]);
// #2653 / 0.47.0 (#2973): in a project namespace, `non-nil?` on Option literals
// fails with E_OPTION_NIL_CHECK and `non-nil?` on concrete non-nullable types
// fails with E_LEGACY_NIL_USAGE, so the project-namespace replay drops those
// direct assertions and concrete `typed-bool`/`typed-number` bindings while
// verifying generic helpers and checking concrete rejection explicitly below.
const isOptionLiteral = arg => arg === "None"
  || (Array.isArray(arg) && (arg[0] === "Option" || arg[0] === "Some" || arg[0] === "None"));
const isDirectProjectRejectedNilCheck = form => Array.isArray(form) && form[0] === "assert="
  && Array.isArray(form[2]) && form[2][0] === "non-nil?" && form[2][1] !== "nil";
const isConcreteTypedCallerLet = form => Array.isArray(form) && form[0] === "let"
  && Array.isArray(form[1])
  && form[1].some(binding => Array.isArray(binding) && (binding[0] === "typed-bool" || binding[0] === "typed-number"));
const tests = canonicalTests.map(test => {
  const code = test.code.__edn_quote;
  return {
    ...test,
    code: {
      __edn_quote: code.filter(form => !isDirectProjectRejectedNilCheck(form) && !isConcreteTypedCallerLet(form)),
    },
  };
});
assert.equal(tests.flatMap(test => test.code.__edn_quote).filter(isDirectProjectRejectedNilCheck).length, 0);
assert.equal(tests.flatMap(test => test.code.__edn_quote).filter(isConcreteTypedCallerLet).length, 0);
assert.equal(
  canonicalTests
    .flatMap(test => test.code.__edn_quote)
    .filter(form => Array.isArray(form) && form[0] === "assert=" && Array.isArray(form[2]) && form[2][0] === "non-nil?" && isOptionLiteral(form[2][1]))
    .length,
  2,
  "the canonical test still asserts `non-nil?` on both Option variants",
);

const fixture = await mkdtemp(join(tmpdir(), "calcit-nil-predicate-"));
try {
  // #2351: replay the previously erased unsupported call too. Exclusion
  // is not evidence of rejection, so inspect actual outcomes on every backend.
  const boundaryCases = [
    ["calcit.core/hint-fn#typed-callable-to-open-storage", ["native", "js", "wasm", "wasi"],
      null, null],
  ];
  const boundaryBackends = process.env.WASMTIME_CLI ? ["native", "js", "wasm", "wasi"] : ["native", "js", "wasm"];
  const boundaryReport = join(fixture, "predicate-boundaries.json");
  execFileSync(process.execPath, ["scripts/run-core-tests.mjs", "--snapshot", corePath,
    ...boundaryCases.flatMap(([id]) => ["--target", id]),
    "--backend", boundaryBackends.join(","), "--report-unexpected-pass", "--results-json", boundaryReport],
  { encoding: "utf8", timeout: 180000, maxBuffer: 16 * 1024 * 1024, env: { ...process.env, CALCIT_BIN: binary } });
  const boundaries = JSON.parse(await readFile(boundaryReport, "utf8"));
  assert.deepEqual(Object.keys(boundaries).sort(), boundaryCases.map(([id]) => id).sort());
  for (const [id, supported, jsDiagnostic, wasmDiagnostic] of boundaryCases) {
    for (const backend of boundaryBackends) {
      const outcome = boundaries[id][backend];
      assert.equal(outcome.status, supported.includes(backend) ? "pass" : "compile-error", `${backend}: ${id}`);
      if (!supported.includes(backend)) {
        assert.match(outcome.detail, backend === "js" ? jsDiagnostic : wasmDiagnostic, `${backend}: ${id}`);
      }
    }
  }
  console.log(`Predicate calls retain real supported execution and explicit unsupported rejection on ${boundaryBackends.join(" / ")}`);
  const snapshot = join(fixture, "calcit.cirru");
  await copyFile(corePath, snapshot);
  await symlink(resolve("node_modules"), join(fixture, "node_modules"), "dir");
  run(snapshot, "query", "config");
  run(snapshot, "edit", "add-ns", "calcit.nil-predicate");
  run(snapshot, "edit", "add-ns", "calcit.nil-helper");
  run(snapshot, "edit", "def", "calcit.nil-helper/generic", "--input-format", "cirru", "--code",
    "quote $ defn generic (x)\n  non-nil? x");
  run(snapshot, "edit", "schema", "calcit.nil-helper/generic", "--input-format", "cirru", "--code",
    "quote $ Fn T (-> Bool) (:generics T) (:open :reflect)");
  run(snapshot, "edit", "def", "calcit.nil-helper/generic-forward", "--input-format", "cirru", "--code",
    "quote $ defn generic-forward (x)\n  calcit.nil-helper/generic x");
  run(snapshot, "edit", "schema", "calcit.nil-helper/generic-forward", "--input-format", "cirru", "--code",
    "quote $ Fn T (-> Bool) (:generics T)");

  const extraAssertions = [
    ["assert=", "true", ["calcit.nil-helper/generic", "false"]],
    ["assert=", "true", ["calcit.nil-helper/generic", "0"]],
    ["assert=", "false", ["calcit.nil-helper/generic", "nil"]],
    ["assert=", "true", ["calcit.nil-helper/generic-forward", "false"]],
    ["assert=", "true", ["calcit.nil-helper/generic-forward", "0"]],
    ["assert=", "false", ["calcit.nil-helper/generic-forward", "nil"]],
    ["assert=", "true", ["calcit.nil-helper/generic-forward", ["Option", ":none"]]],
    ["assert=", "true", ["calcit.nil-helper/generic", ["Option", ":none"]]],
    ["assert=", "true", ["calcit.nil-helper/generic", ["Option", ":some", "nil"]]],
    ["assert=", "true", ["calcit.nil-helper/generic-forward", ["Option", ":some", "nil"]]],
  ];
  run(snapshot, "edit", "def", "calcit.nil-predicate/run-tests", "--input-format", "json-ast", "--code",
    JSON.stringify(["defwasm-export", "run-tests", [], ...tests.map(test => test.code.__edn_quote), ...extraAssertions, "&unit"]));
  run(snapshot, "edit", "schema", "calcit.nil-predicate/run-tests", "--input-format", "cirru", "--code",
    "quote $ Fn (-> Unit) (:open :reflect)");
  // #2351: a known Bool result cannot erase the producer's failure. Keep
  // the shared Calcit assertion on its definition; this probes host traps.
  run(snapshot, "edit", "def", "calcit.nil-predicate/fail-predicate", "--input-format", "cirru", "--code",
    "quote $ defwasm-export fail-predicate () $ let\n    produce $ fn ()\n      hint-fn $ Fn (-> Bool)\n      raise |predicate-must-run\n  bool? $ produce");
  run(snapshot, "edit", "schema", "calcit.nil-predicate/fail-predicate", "--input-format", "cirru", "--code",
    "quote $ Fn (-> Bool) (:open :reflect)");
  const entry = [snapshot, "--init-fn", "calcit.nil-predicate/run-tests", "--reload-fn", "calcit.nil-predicate/run-tests"];
  run(...entry);
  const failingEntry = [snapshot, "--init-fn", "calcit.nil-predicate/fail-predicate", "--reload-fn", "calcit.nil-predicate/fail-predicate"];
  const nativeFailure = spawnSync(binary, failingEntry, { encoding: "utf8", timeout: 60000 });
  assert.ifError(nativeFailure.error);
  assert.equal(nativeFailure.status, 1);
  assert.match(nativeFailure.stderr, /predicate-must-run/);

  const jsOutput = join(fixture, "js-out");
  run(...entry, "--emit-path", jsOutput, "js");
  const compiled = await import(pathToFileURL(join(jsOutput, "calcit.nil-predicate.mjs")).href);
  compiled.run_tests();
  assert.throws(() => compiled.fail_predicate(), /predicate-must-run/);

  run("wasm", ...entry, "--emit-path", fixture);
  const module = new WebAssembly.Module(await readFile(join(fixture, "program.wasm")));
  const imports = {};
  for (const { module: namespace, name, kind } of WebAssembly.Module.imports(module)) {
    assert.equal(kind, "function");
    (imports[namespace] ??= {})[name] = () => { throw new Error(`Unexpected host call: ${namespace}.${name}`); };
  }
  const wasm = new WebAssembly.Instance(module, imports);
  wasm.exports["run-tests"]();
  assert.throws(() => wasm.exports["fail-predicate"](), WebAssembly.RuntimeError);
  console.log("Nil predicate definition tests passed on native / generated JS / core WASM");

  const deadSchemaSnapshot = join(fixture, "dead-nil-schema.cirru");
  await copyFile(snapshot, deadSchemaSnapshot);
  run(deadSchemaSnapshot, "edit", "def", "calcit.nil-helper/typed-bool", "--input-format", "cirru", "--code",
    "quote $ defn typed-bool (x)\n  non-nil? x");
  run(deadSchemaSnapshot, "edit", "schema", "calcit.nil-helper/typed-bool", "--input-format", "cirru", "--code",
    "quote $ Fn Bool (-> Bool)");
  run(deadSchemaSnapshot, "edit", "def", "calcit.nil-predicate/dead-schema-check", "--input-format", "cirru", "--code",
    "quote $ defn dead-schema-check ()\n  calcit.nil-helper/typed-bool false");
  run(deadSchemaSnapshot, "edit", "schema", "calcit.nil-predicate/dead-schema-check", "--input-format", "cirru", "--code",
    "quote $ Fn (-> Bool)");
  const deadSchemaRejected = spawnSync(binary, [
    deadSchemaSnapshot, "--init-fn", "calcit.nil-predicate/dead-schema-check", "--reload-fn", "calcit.nil-predicate/dead-schema-check", "--check-only",
  ], { encoding: "utf8", timeout: 60000 });
  assert.ifError(deadSchemaRejected.error);
  assert.notEqual(deadSchemaRejected.status, 0, "schema-typed concrete non-nil? check must fail in project source");
  assert.match(deadSchemaRejected.stderr, /E_LEGACY_NIL_USAGE/);

  const deadLiteralSnapshot = join(fixture, "dead-nil-literal.cirru");
  await copyFile(snapshot, deadLiteralSnapshot);
  run(deadLiteralSnapshot, "edit", "def", "calcit.nil-predicate/dead-literal-check", "--input-format", "cirru", "--code",
    "quote $ defn dead-literal-check ()\n  non-nil? 0");
  run(deadLiteralSnapshot, "edit", "schema", "calcit.nil-predicate/dead-literal-check", "--input-format", "cirru", "--code",
    "quote $ Fn (-> Bool)");
  const deadLiteralRejected = spawnSync(binary, [
    deadLiteralSnapshot, "--init-fn", "calcit.nil-predicate/dead-literal-check", "--reload-fn", "calcit.nil-predicate/dead-literal-check", "--check-only",
  ], { encoding: "utf8", timeout: 60000 });
  assert.ifError(deadLiteralRejected.error);
  assert.notEqual(deadLiteralRejected.status, 0, "literal concrete non-nil? check must fail in project source");
  assert.match(deadLiteralRejected.stderr, /E_LEGACY_NIL_USAGE/);

  const openSnapshot = join(fixture, "open.cirru");
  await copyFile(snapshot, openSnapshot);
  run(openSnapshot, "edit", "def", "calcit.nil-predicate/open-nil", "--input-format", "cirru", "--code",
    "quote $ defwasm-export open-nil (x)\n  non-nil? x");
  run(openSnapshot, "edit", "schema", "calcit.nil-predicate/open-nil", "--input-format", "cirru", "--code",
    "quote $ Fn T (-> Bool) (:generics T) (:open :reflect)");
  const rejected = spawnSync(binary, ["wasm", openSnapshot, ...entry.slice(1), "--emit-path", join(fixture, "open-output")], {
    encoding: "utf8", timeout: 60000,
  });
  assert.ifError(rejected.error);
  assert.notEqual(rejected.status, 0, "an unbound generic nil check must fail closed");
  assert.match(rejected.stderr, /E_WASM_NIL_TYPE_EVIDENCE/);
  assert.match(rejected.stderr, /open-nil/);

  const spreadSnapshot = join(fixture, "spread.cirru");
  await copyFile(snapshot, spreadSnapshot);
  run(spreadSnapshot, "edit", "def", "calcit.nil-predicate/generic-rest", "--input-format", "cirru", "--code",
    "quote $ defn generic-rest (x & xs)\n  non-nil? x");
  run(spreadSnapshot, "edit", "schema", "calcit.nil-predicate/generic-rest", "--input-format", "cirru", "--code",
    "quote $ Fn T & T (-> Bool) (:generics T) (:open :reflect)");
  run(spreadSnapshot, "edit", "def", "calcit.nil-predicate/spread-nil", "--input-format", "cirru", "--code",
    "quote $ defwasm-export spread-nil ()\n  generic-rest 0 & $ []");
  run(spreadSnapshot, "edit", "schema", "calcit.nil-predicate/spread-nil", "--input-format", "cirru", "--code",
    "quote $ Fn (-> Bool)");
  const spreadRejected = spawnSync(binary, [
    "wasm", spreadSnapshot, ...entry.slice(1), "--emit-path", join(fixture, "spread-output"),
  ], { encoding: "utf8", timeout: 60000 });
  assert.ifError(spreadRejected.error);
  assert.notEqual(spreadRejected.status, 0, "a spread call must not bypass nil specialization");
  assert.match(spreadRejected.stderr, /E_WASM_NIL_TYPE_EVIDENCE/);
  assert.match(spreadRejected.stderr, /spread call/);

  const shadowSnapshot = join(fixture, "shadow.cirru");
  await copyFile(snapshot, shadowSnapshot);
  run(shadowSnapshot, "edit", "def", "calcit.nil-predicate/dynamic-number", "--input-format", "cirru", "--code",
    "quote $ defn dynamic-number () 0");
  run(shadowSnapshot, "edit", "schema", "calcit.nil-predicate/dynamic-number", "--input-format", "cirru", "--code",
    "quote $ Fn (-> Number)");
  run(shadowSnapshot, "edit", "def", "calcit.nil-predicate/shadow-value", "--input-format", "json-ast", "--code",
    JSON.stringify(["defwasm-export", "shadow-value", ["x"], ["let", [
      // Keep this predicate polymorphic so WASM must specialize the shadowed
      // parameter. An inferred Number would make the nil check statically dead.
      ["f", ["fn", ["x"], ["hint-fn", ["Fn", "T", ["->", "Bool"], [":generics", "T"], [":open", ":reflect"]]], ["non-nil?", "x"]]],
    ], ["f", ["dynamic-number"]]]]));
  run(shadowSnapshot, "edit", "schema", "calcit.nil-predicate/shadow-value", "--input-format", "cirru", "--code",
    "quote $ Fn String (-> Bool) (:open :reflect)");
  const shadowOutput = join(fixture, "shadow-output");
  run("wasm", shadowSnapshot, ...entry.slice(1), "--emit-path", shadowOutput);
  const shadowModule = new WebAssembly.Module(await readFile(join(shadowOutput, "program.wasm")));
  const shadowImports = {};
  for (const { module: namespace, name, kind } of WebAssembly.Module.imports(shadowModule)) {
    assert.equal(kind, "function");
    (shadowImports[namespace] ??= {})[name] = () => { throw new Error(`Unexpected host call: ${namespace}.${name}`); };
  }
  const shadowWasm = new WebAssembly.Instance(shadowModule, shadowImports);
  assert.equal(shadowWasm.exports["shadow-value"](0), 1,
    "an inline closure parameter must not inherit a same-named captured String type");

  if (process.env.WASMTIME_CLI) {
    run(snapshot, "tree", "show", "calcit.nil-predicate/run-tests");
    run(snapshot, "tree", "search-replace", "calcit.nil-predicate/run-tests", "--pattern", "defwasm-export",
      "--input-format", "cirru", "--code", "quote defn");
    run(snapshot, "tree", "show", "calcit.nil-predicate/fail-predicate");
    run(snapshot, "tree", "search-replace", "calcit.nil-predicate/fail-predicate", "--pattern", "defwasm-export",
      "--input-format", "cirru", "--code", "quote defn");
    const component = join(fixture, "component");
    run("wasi", ...entry, "--emit-path", component);
    execFileSync(process.env.WASMTIME_CLI, [
      "run", "-S", "p3", "-W", "component-model-async-stackful=y",
      "-W", "component-model-more-async-builtins=y", join(component, "program.wasm"),
    ], { encoding: "utf8", timeout: 60000 });
    console.log("Nil predicate definition tests passed on WASI 0.3 Component / Wasmtime");
    run(snapshot, "edit", "def", "calcit.nil-predicate/fail-command", "--input-format", "cirru", "--code",
      "quote $ defn fail-command ()\n  fail-predicate\n  , &unit");
    run(snapshot, "edit", "schema", "calcit.nil-predicate/fail-command", "--input-format", "cirru", "--code",
      "quote $ Fn (-> Unit)");
    const failingCommand = [snapshot, "--init-fn", "calcit.nil-predicate/fail-command", "--reload-fn", "calcit.nil-predicate/fail-command"];
    const failureOutput = join(fixture, "failing-component");
    run("wasi", ...failingCommand, "--emit-path", failureOutput);
    const wasiFailure = spawnSync(process.env.WASMTIME_CLI, [
      "run", "-S", "p3", "-W", "component-model-async-stackful=y",
      "-W", "component-model-more-async-builtins=y", join(failureOutput, "program.wasm"),
    ], { encoding: "utf8", timeout: 60000 });
    assert.ifError(wasiFailure.error);
    assert.equal(typeof wasiFailure.status, "number", "Wasmtime must exit rather than time out or receive a signal");
    assert.notEqual(wasiFailure.status, 0, "the predicate must not turn its producer's trap into success");
    assert.match(wasiFailure.stderr, /wasm trap:.*unreachable|wasm `unreachable` instruction executed/s);
    console.log("Type-predicate argument failures preserved on native / JS / WASM / WASI");
  }
} finally {
  await rm(fixture, { recursive: true, force: true });
}
