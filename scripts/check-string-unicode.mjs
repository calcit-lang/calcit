import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { copyFile, mkdtemp, readFile, rm, symlink } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { _$n_compare, char_from_code, get_char_code } from "../lib/calcit.procs.mjs";
import { CalcitRef } from "../lib/js-ref.mjs";

// Ensure JS Ref path comparison follows Unicode scalar order (U+E000 < U+1F600), not UTF-16 code units.
assert.equal(_$n_compare(new CalcitRef(null, "\uE000"), new CalcitRef(null, "😀")), -1);
assert.equal(_$n_compare(new CalcitRef(null, "😀"), new CalcitRef(null, "\uE000")), 1);

assert.equal(char_from_code(0x1f600), "😀");
assert.equal(get_char_code("😀"), 0x1f600);
for (const code of [NaN, Infinity, -1, 0xd800, 0x110000, 1.5]) {
  assert.throws(() => char_from_code(code), /Unicode scalar value/);
}
for (const text of ["", "ab", "\ud800"]) {
  assert.throws(() => get_char_code(text), /Unicode scalar character/);
}

const binary = resolve(process.env.CALCIT_BIN ?? "target/debug/calcit");
const run = (...args) => execFileSync(binary, args, { encoding: "utf8", stdio: "pipe", maxBuffer: 16 * 1024 * 1024 });
const corePath = resolve("crates/calcit-core/cirru/calcit-core.cirru");
// Read the authoritative definition tests as AST, not a second JS assertion suite.
const core = JSON.parse(run("cirru", "parse-edn", "--file", corePath));
const definitions = core[":files"]["'calcit.core"].defs;
const successNames = ["unicode-scalar-indexing", "scalar-slice-boundaries", "scalar-search-indices",
  "roundtrips-astral-scalar", "reads-astral-scalar-code", "preserves-source-line-terminators"];
const failureNames = ["rejects-invalid-string-indices", "scalar-slice-invalid-evaluation",
  "rejects-invalid-scalars", "rejects-multiple-characters"];
const available = [...definitions["'last"].tests, ...definitions["'&str:slice"].tests, ...definitions["'str-find-index"].tests,
  ...definitions["'char-from-code"].tests, ...definitions["'get-char-code"].tests];
const successTests = successNames.map((name) => {
  const test = available.find((entry) => entry.name === name);
  assert.ok(test, `missing Unicode definition test: ${name}`);
  return test;
});
const failureTests = failureNames.map((name) => {
  const test = available.find((entry) => entry.name === name);
  assert.ok(test, `missing Unicode definition test: ${name}`);
  assert.ok(test["expect-trap"], `expected :expect-trap on Unicode failure test: ${name}`);
  return test;
});
const expectedTrace = ["unicode-receiver", "unicode-start", "unicode-end",
  "unicode-search-receiver", "unicode-search-needle",
  "unicode-source-prefix", "unicode-source-suffix",
  "unicode-invalid-receiver", "unicode-invalid-start", "unicode-invalid-end"];
const fixture = await mkdtemp(join(tmpdir(), "calcit-string-unicode-"));
try {
  const snapshot = join(fixture, "calcit.cirru");
  await copyFile(corePath, snapshot);
  await symlink(resolve("node_modules"), join(fixture, "node_modules"), "dir");
  run(snapshot, "edit", "add-ns", "calcit.unicode");
  run(snapshot, "edit", "def", "calcit.unicode/main!", "--input-format", "json-ast", "--code",
    JSON.stringify(["defn", "main!", [], ...successTests.map((test) => test.code.__edn_quote), "&unit"]));
  run(snapshot, "edit", "schema", "calcit.unicode/main!", "--input-format", "cirru", "--code", "quote $ Fn (-> Unit) (:features :io)");
  for (const [index, test] of failureTests.entries()) {
    const defName = `calcit.unicode/invalid-${index}!`;
    run(snapshot, "edit", "def", defName, "--input-format", "json-ast", "--code",
      JSON.stringify(["defn", `invalid-${index}!`, [], test.code.__edn_quote, "&unit"]));
    run(snapshot, "edit", "schema", defName, "--input-format", "cirru", "--code", "quote $ Fn (-> Unit) (:features :io)");
  }
  const entry = [snapshot, "--init-fn", "calcit.unicode/main!", "--reload-fn", "calcit.unicode/main!"];
  const nativeTrace = run(...entry).split(/\r?\n/).filter((line) => line.startsWith("unicode-"));
  for (const [index, test] of failureTests.entries()) {
    const defName = `calcit.unicode/invalid-${index}!`;
    let trapped = false;
    try {
      run(snapshot, "--init-fn", defName, "--reload-fn", defName);
    } catch (error) {
      trapped = true;
      const stdout = String(error?.stdout ?? "");
      nativeTrace.push(...stdout.split(/\r?\n/).filter((line) => line.startsWith("unicode-")));
    }
    assert.ok(trapped, `expected native trap for Unicode failure test: ${test.name}`);
  }
  assert.deepEqual(nativeTrace, expectedTrace);
  const output = join(fixture, "js-out");
  run(...entry, "--emit-path", output, "js");
  const compiled = await import(pathToFileURL(join(output, "calcit.unicode.mjs")).href);
  const jsTrace = [];
  const originalLog = console.log;
  try {
    console.log = (...values) => jsTrace.push(values.join(" "));
    compiled.main_$x_();
    for (const [index, test] of failureTests.entries()) {
      const fnName = `invalid_${index}_$x_`;
      assert.equal(typeof compiled[fnName], "function", `missing JS export ${fnName} for ${test.name}`);
      assert.throws(() => compiled[fnName](), `expected JS throw for Unicode failure test: ${test.name}`);
    }
  } finally {
    console.log = originalLog;
  }
  assert.deepEqual(jsTrace, expectedTrace, "JS must evaluate each argument once, including before invalid-index failure");
  console.log("Unicode definition tests passed on native and generated JS");

  // The existing WASM subset has no catchable try boundary. Run successful
  // assertions unchanged; expose invalid operations separately to check traps.
  run(snapshot, "edit", "rm-def", "calcit.unicode/main!");
  for (const index of failureTests.keys()) {
    run(snapshot, "edit", "rm-def", `calcit.unicode/invalid-${index}!`);
  }
  const testExpressions = (test) => test.code.__edn_quote[0] === "do" ? test.code.__edn_quote.slice(1) : [test.code.__edn_quote];
  const assertions = successTests.flatMap(testExpressions);
  for (const [index, assertion] of assertions.entries()) {
    const name = `wasm-case-${index}`;
    run(snapshot, "edit", "def", `calcit.unicode/${name}`, "--input-format", "json-ast", "--code",
      JSON.stringify(["defwasm-export", name, [], assertion, "&unit"]));
    run(snapshot, "edit", "schema", `calcit.unicode/${name}`, "--code", "quote $ Fn (-> Unit)");
  }
  const invalidAssertions = failureTests.flatMap(testExpressions);
  for (const [index, assertion] of invalidAssertions.entries()) {
    const name = `wasm-invalid-${index}`;
    run(snapshot, "edit", "def", `calcit.unicode/${name}`, "--input-format", "json-ast", "--code",
      JSON.stringify(["defwasm-export", name, [], assertion, "&unit"]));
    run(snapshot, "edit", "schema", `calcit.unicode/${name}`, "--code", "quote $ Fn (-> Unit)");
  }
  // Host f64 values include NaN/infinities that have no ordinary source literal.
  const hostOperations = [["&str:nth", "|😀", "index"], ["&str:contains?", "|😀", "index"], ["&str:slice", "|😀", "0", "index"]];
  for (const [index, operation] of hostOperations.entries()) {
    const name = `wasm-host-${index}`;
    run(snapshot, "edit", "def", `calcit.unicode/${name}`, "--input-format", "json-ast", "--code",
      JSON.stringify(["defwasm-export", name, ["index"], operation, "&unit"]));
    run(snapshot, "edit", "schema", `calcit.unicode/${name}`, "--code", "quote $ Fn Number (-> Unit)");
  }
  run("wasm", snapshot, "--init-fn", "calcit.unicode/wasm-case-0", "--reload-fn", "calcit.unicode/wasm-case-0", "--emit-path", fixture);
  const module = new WebAssembly.Module(await readFile(join(fixture, "program.wasm")));
  const imports = {};
  const wasmTrace = [];
  let wasm;
  for (const { module: namespace, name, kind } of WebAssembly.Module.imports(module)) {
    assert.equal(kind, "function");
    (imports[namespace] ??= {})[name] = () => { throw new Error(`Unexpected host call: ${namespace}.${name}`); };
  }
  const isPerceus = WebAssembly.Module.exports(module).some((item) => item.name === "__perceus_live_allocs");
  const captureString = (ptr) => {
    const memory = new DataView(wasm.exports.memory.buffer);
    const [offset, length] = isPerceus
      ? [ptr + 12, memory.getInt32(ptr + 8, true)]
      : [ptr + 8, memory.getFloat64(ptr, true)];
    const text = new TextDecoder("utf-8", { fatal: true }).decode(new Uint8Array(memory.buffer, offset, length));
    assert.ok(expectedTrace.includes(text), `unexpected WASM output: ${text}`);
    wasmTrace.push(text);
    return 0;
  };
  if (imports.io?.log_value) imports.io.log_value = captureString;
  if (imports.io?.log_str) imports.io.log_str = captureString;
  if (imports.io?.log_line) imports.io.log_line = (_channel, ptr) => captureString(ptr);
  wasm = new WebAssembly.Instance(module, imports);
  for (const [index, assertion] of assertions.entries()) {
    assert.doesNotThrow(() => wasm.exports[`wasm-case-${index}`](), JSON.stringify(assertion));
  }
  for (const [index, assertion] of invalidAssertions.entries()) {
    assert.throws(() => wasm.exports[`wasm-invalid-${index}`](), WebAssembly.RuntimeError, JSON.stringify(assertion));
  }
  assert.deepEqual(wasmTrace, expectedTrace, "WASM must preserve eager argument order and single evaluation");
  for (const index of hostOperations.keys()) {
    for (const value of [-1, 0.5, NaN, Infinity, -Infinity]) {
      assert.throws(() => wasm.exports[`wasm-host-${index}`](value), WebAssembly.RuntimeError);
    }
    assert.doesNotThrow(() => wasm.exports[`wasm-host-${index}`](1e100));
  }
  console.log("Unicode definition tests passed on generated WASM");
} finally {
  await rm(fixture, { recursive: true, force: true });
}
