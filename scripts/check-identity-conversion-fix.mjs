import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import { copyFile, mkdtemp, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

const binary = resolve(process.env.CALCIT_BIN ?? "target/debug/calcit");
const run = (...args) => execFileSync(binary, args, { encoding: "utf8", stdio: "pipe", timeout: 60000 });
const rule = "core-identity-conversion-v1";
const fixture = await mkdtemp(join(tmpdir(), "calcit-identity-conversion-fix-"));

try {
  const rejectedList = spawnSync(binary, ["calcit/test.cirru", "eval", "to-string $ [] 1"], { encoding: "utf8", timeout: 60000 });
  assert.notEqual(rejectedList.status, 0, "List input must fail strict preprocessing before conversion");
  assert.match(rejectedList.stderr, /E_GENERIC_WHERE_BOUND_MISMATCH/);

  const snapshot = join(fixture, "calcit.cirru");
  await copyFile("calcit/test-wasm.cirru", snapshot);
  run(snapshot, "query", "config");
  run(snapshot, "edit", "add-ns", "test-wasm.conversion");
  for (const [name, code, schema] of [
    ["safe-tag", "quote $ defn safe-tag () $ &turn-tag |ready", "quote $ Fn (-> Tag)"],
    ["safe-symbol", "quote $ defn safe-symbol () $ turn-symbol |ready", "quote $ Fn (-> Symbol)"],
    ["dynamic-tag", "quote $ defn dynamic-tag (value) $ &turn-tag value", "quote $ Fn Dynamic (-> Tag)"],
    ["open-symbol", "quote $ defn open-symbol (value) $ turn-symbol value", "quote $ Fn T (-> Symbol) (:generics T)"],
    ["dynamic-string", "quote $ defn dynamic-string (value) $ to-string value", "quote $ Fn Dynamic (-> String)"],
    ["tag-input", "quote $ defn tag-input () $ &turn-tag :ready", "quote $ Fn (-> Tag)"],
    ["macro-tag", "quote $ defn macro-tag () $ if-not false (&turn-tag |ready) :fallback", "quote $ Fn (-> Tag)"],
    ["name-value", "quote $ defn name-value () |ready", "quote $ Fn (-> String)"],
    ["from-fn", "quote $ defn from-fn () $ &turn-tag $ name-value", "quote $ Fn (-> Tag)"],
    ["from-macro", "quote $ defn from-macro () $ &turn-tag $ macro-name", "quote $ Fn (-> Tag)"],
    ["quoted", "quote $ defn quoted () $ quote $ &turn-tag |ready", "quote $ Fn (-> Dynamic)"],
  ]) {
    run(snapshot, "edit", "def", `test-wasm.conversion/${name}`, "--input-format", "cirru", "--code", code);
    if (schema) {
      run(snapshot, "edit", "schema", `test-wasm.conversion/${name}`, "--input-format", "cirru", "--code", schema);
    }
  }
  run(snapshot, "edit", "def", "test-wasm.conversion/macro-name", "--input-format", "cirru", "--code", "quote $ defmacro macro-name () |ready");
  run(snapshot, "edit", "add-test", "test-wasm.conversion/safe-tag", "preserves-tag", "--tags", "unit", "--input-format", "cirru", "--code", "quote $ assert= :ready $ safe-tag");
  run(snapshot, "edit", "add-test", "test-wasm.conversion/safe-symbol", "preserves-symbol", "--tags", "unit", "--input-format", "cirru", "--code", "quote $ assert= |ready $ to-string $ safe-symbol");
  run(snapshot, "edit", "add-test", "test-wasm.conversion/from-fn", "preserves-function-argument", "--tags", "unit", "--input-format", "cirru", "--code", "quote $ assert= :ready $ from-fn");
  run(snapshot, "test", "test-wasm.conversion/safe-tag", "--require-match");
  run(snapshot, "test", "test-wasm.conversion/safe-symbol", "--require-match");
  run(snapshot, "test", "test-wasm.conversion/from-fn", "--require-match");
  // An explicit open input cannot acquire ToString merely from its use in
  // the body, even outside the rule's own conversions. Invalid source must fail staged validation atomically, rather
  // than being silently inferred as a capability-bearing parameter.
  const invalidSource = await readFile(snapshot, "utf8");
  const invalidPreview = spawnSync(binary, [snapshot, "fix", "--rule", rule, "--ns", "test-wasm.conversion", "--format", "json"],
    { encoding: "utf8", timeout: 60000 });
  assert.equal(invalidPreview.error, undefined);
  assert.notEqual(invalidPreview.status, 0, "an unproven Dynamic conversion must block staged validation");
  assert.match(invalidPreview.stderr, /E_GENERIC_WHERE_BOUND_MISMATCH/);
  assert.equal(await readFile(snapshot, "utf8"), invalidSource, "failed validation must not write partial fixes");
  run(snapshot, "query", "def", "test-wasm.conversion/dynamic-string");
  run(snapshot, "edit", "rm-def", "test-wasm.conversion/dynamic-string");
  run(snapshot, "edit", "def", "test-wasm.conversion/dynamic-symbol", "--input-format", "cirru", "--code", "quote $ defn dynamic-symbol (value) $ turn-symbol value");
  run(snapshot, "edit", "schema", "test-wasm.conversion/dynamic-symbol", "--input-format", "cirru", "--code", "quote $ Fn Dynamic (-> Symbol)");
  const beforeDynamicSymbol = await readFile(snapshot, "utf8");
  const unprovenDynamicSymbol = spawnSync(binary, [snapshot, "fix", "--rule", rule, "--ns", "test-wasm.conversion", "--format", "json"],
    { encoding: "utf8", timeout: 60000 });
  assert.equal(unprovenDynamicSymbol.error, undefined);
  assert.notEqual(unprovenDynamicSymbol.status, 0, "explicit Dynamic passed into concrete turn-symbol must fail staged validation");
  assert.match(unprovenDynamicSymbol.stderr, /E_CALL_ARGUMENT_UNPROVEN/);
  assert.equal(await readFile(snapshot, "utf8"), beforeDynamicSymbol, "failed validation must not write partial fixes");
  run(snapshot, "edit", "rm-def", "test-wasm.conversion/dynamic-symbol");
  const before = await readFile(snapshot, "utf8");
  const preview = JSON.parse(run(snapshot, "fix", "--rule", rule, "--ns", "test-wasm.conversion", "--format", "json"));
  const applicable = preview.data.suggestions.filter((item) => item.applicability === "machine-applicable");
  assert.deepEqual(applicable.map((item) => item.definition).sort(), [
    "test-wasm.conversion/from-fn", "test-wasm.conversion/safe-symbol", "test-wasm.conversion/safe-tag",
  ]);
  assert.equal(preview.data.suggestions.some((item) => item.definition === "test-wasm.conversion/tag-input"), false,
    "Tag input must not be treated as the new String-only contract");
  assert.equal(preview.data.suggestions.find((item) => item.definition === "test-wasm.conversion/dynamic-tag")?.applicability, "requires-review");
  assert.equal(preview.data.suggestions.find((item) => item.definition === "test-wasm.conversion/open-symbol")?.applicability, "requires-review");
  assert.equal(preview.data.suggestions.find((item) => item.definition === "test-wasm.conversion/macro-tag")?.applicability, "requires-review");
  const macroArgument = preview.data.suggestions.find((item) => item.definition === "test-wasm.conversion/from-macro");
  assert.equal(macroArgument?.origin_chain?.[0]?.argument_type, "string", "the macro result must be proven String to exercise the provenance guard");
  assert.equal(macroArgument.applicability, "requires-review");
  assert.equal(preview.data.suggestions.some((item) => item.definition === "test-wasm.conversion/quoted"), false);
  assert.equal(await readFile(snapshot, "utf8"), before, "preview must not modify the Snapshot");

  const stale = spawnSync(binary, [snapshot, "fix", "--rule", rule, "--ns", "test-wasm.conversion", "--apply", "--expect-revision", "md5:stale", "--allow-no-vcs", "--format", "json"], { encoding: "utf8", timeout: 60000 });
  assert.notEqual(stale.status, 0, "a stale revision must not apply changes");
  assert.equal(await readFile(snapshot, "utf8"), before);

  const applied = JSON.parse(run(snapshot, "fix", "--rule", rule, "--ns", "test-wasm.conversion", "--apply", "--expect-revision", preview.revision, "--allow-no-vcs", "--format", "json"));
  assert.equal(applied.data.changed, true);
  const safeTag = JSON.parse(run(snapshot, "query", "def", "test-wasm.conversion/safe-tag", "--format", "json"));
  const safeSymbol = JSON.parse(run(snapshot, "query", "def", "test-wasm.conversion/safe-symbol", "--format", "json"));
  assert.match(JSON.stringify(safeTag.data.code), /calcit\.core\/to-tag/);
  assert.match(JSON.stringify(safeSymbol.data.code), /calcit\.core\/to-symbol/);
  run(snapshot, "test", "test-wasm.conversion/safe-tag", "--require-match");
  run(snapshot, "test", "test-wasm.conversion/safe-symbol", "--require-match");
  run(snapshot, "test", "test-wasm.conversion/from-fn", "--require-match");
  for (const [name, result] of [["safe-tag", /:ready/], ["safe-symbol", /'ready/]]) {
    const executed = spawnSync(binary, [snapshot, "--init-fn", `test-wasm.conversion/${name}`, "--reload-fn", `test-wasm.conversion/${name}`], { encoding: "utf8", timeout: 60000 });
    assert.equal(executed.error, undefined, `native execution failed: ${executed.error?.message ?? "unknown error"}`);
    assert.equal(executed.status, 0, executed.stderr);
    assert.match(executed.stderr, result);
  }
  const remaining = JSON.parse(run(snapshot, "fix", "--rule", rule, "--ns", "test-wasm.conversion", "--format", "json"));
  assert.equal(remaining.data.suggestions.some((item) => item.applicability === "machine-applicable"), false,
    "applying the guarded fix twice must be idempotent");
} finally {
  await rm(fixture, { recursive: true, force: true });
}
