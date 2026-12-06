import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import { cp, mkdtemp, readFile, readdir, rename, rm, symlink, writeFile } from "node:fs/promises";
import { join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { runInNewContext } from "node:vm";
import * as procs from "../lib/calcit.procs.mjs";

const repository = fileURLToPath(new URL("..", import.meta.url));
const fixture = await mkdtemp(join(repository, "target/js-ffi-fixture-"));
const relocated = await mkdtemp(join(repository, "target/js-ffi-relocated-"));
try {
  // A shared target directory must not select another checkout's runtime.
  for (const directory of [fixture, relocated]) {
    await symlink(resolve(repository, "node_modules"), join(directory, "node_modules"), "dir");
  }
  const input = join(fixture, "calcit.cirru");
  const output = join(fixture, "generated");
  await cp(resolve(repository, "calcit/js-ffi-consumer.cirru"), input);
  await cp(resolve(repository, "calcit/js-ffi-module"), join(fixture, "js-ffi-module"), { recursive: true });
  const moduleSnapshot = join(fixture, "js-ffi-module/calcit.cirru");
  const binary = resolve(process.env.CALCIT_BIN ?? join(repository, "target/debug/calcit"));
  const run = (snapshot, ...args) => execFileSync(binary, [snapshot, ...args], { cwd: fixture, encoding: "utf8", stdio: "pipe" });
  run(moduleSnapshot, "docs", "agents", "--contract");
  // The identity adapter uses a nominal host declared by its dependency.
  const hostConsumer = join(fixture, "named-host.cirru");
  await cp(input, hostConsumer);
  run(hostConsumer, "config", "add-entry", "inactive", "--from", "default");
  run(hostConsumer, "config", "add-module", "./missing-inactive-module/", "--entry", "inactive");
  run(hostConsumer, "edit", "add-import", "test-nil.main", "--overwrite", "--code",
    "quote $ app.main :refer $ plus-one plus-two count-a count-b CounterHost");
  const identity = "test-nil.main/host-identity";
  run(hostConsumer, "edit", "def", identity, "--code", "quote $ defn host-identity (x) x");
  run(hostConsumer, "edit", "schema", identity, "--code", "quote $ Fn app.main/CounterHost (-> app.main/CounterHost) (:features :js-ffi)");
  run(hostConsumer, "edit", "ffi", identity, "--code", '{} (:target :node) (:js $ {} $ :inline "|x => x")');
  run(hostConsumer, "edit", "schema", identity, "--code", "quote $ Fn CounterHost (-> CounterHost) (:features :js-ffi)");
  const acceptedHostSchema = await readFile(hostConsumer, "utf8");
  for (const name of ["app.main/MissingHost", "app.main/make-counter-host"]) {
    const rejected = spawnSync(binary, [hostConsumer, "edit", "schema", identity, "--code",
      `quote $ Fn ${name} (-> app.main/CounterHost) (:features :js-ffi)`], { cwd: fixture, encoding: "utf8" });
    assert.notEqual(rejected.status, 0);
    assert.match(rejected.stderr, /unsupported ABI type/);
    assert.equal(await readFile(hostConsumer, "utf8"), acceptedHostSchema);
  }
  const wrongHost = join(fixture, "wrong-host.cirru");
  await cp(hostConsumer, wrongHost);
  run(wrongHost, "edit", "def", "test-nil.main/wrong-host", "--code", "quote $ defn wrong-host (x) (host-identity x)");
  run(wrongHost, "edit", "schema", "test-nil.main/wrong-host", "--code",
    "quote $ Fn app.main/RestHost (-> app.main/CounterHost) (:features :js-ffi)");
  const wrongCall = spawnSync(binary, [wrongHost, "--init-fn", "test-nil.main/wrong-host", "--check-only"],
    { cwd: fixture, encoding: "utf8" });
  assert.notEqual(wrongCall.status, 0, "unrelated external-object declarations must stay distinct");
  assert.match(wrongCall.stdout + wrongCall.stderr, /CounterHost/);
  assert.match(wrongCall.stdout + wrongCall.stderr, /RestHost/);
  const wrongTarget = spawnSync(binary, [hostConsumer, "edit", "ffi", identity, "--code",
    '{} (:target :browser) (:js $ {} $ :inline "|x => x")'], { cwd: fixture, encoding: "utf8" });
  assert.notEqual(wrongTarget.status, 0);
  assert.match(wrongTarget.stderr, /unsupported ABI type/);
  assert.equal(await readFile(hostConsumer, "utf8"), acceptedHostSchema);
  run(hostConsumer, "edit", "schema", identity, "--code",
    "quote $ Fn (JsNullish CounterHost) (-> $ JsNullish CounterHost) (:features :js-ffi)");
  run(hostConsumer, "edit", "def", "test-nil.main/host-roots!", "--code", "quote $ defn host-roots! () host-identity &unit");
  run(hostConsumer, "edit", "schema", "test-nil.main/host-roots!", "--code", "quote $ Fn (-> Unit) (:features :js-ffi)");
  const aliasConsumer = join(fixture, "alias-host.cirru");
  await cp(hostConsumer, aliasConsumer);
  run(aliasConsumer, "edit", "schema", identity, "--code", "quote $ Fn app.main/CounterHost (-> app.main/CounterHost) (:features :js-ffi)");
  run(aliasConsumer, "edit", "add-import", "test-nil.main", "--overwrite", "--code", "quote $ app.main :as host");
  run(aliasConsumer, "edit", "schema", identity, "--code",
    "quote $ Fn (JsNullish host/CounterHost) (-> $ JsNullish host/CounterHost) (:features :js-ffi)");
  run(aliasConsumer, "--init-fn", "test-nil.main/host-roots!", "--emit-path", join(fixture, "alias-out"), "js");
  for (const flags of [[], ["--incremental"]]) {
    const report = JSON.parse(run(aliasConsumer, "analyze", "weak-types", "--ffi-evidence", "--format", "json", ...flags));
    const boundary = report.data.evidence.ffi_boundaries.find(item => item.definition === identity);
    assert.ok(boundary?.provenance.includes("js-inline"), "static FFI analysis resolves the dependency's host trait through its alias");
  }
  const namedHostOut = join(fixture, "named-host-out");
  run(hostConsumer, "--init-fn", "test-nil.main/host-roots!", "--emit-path", namedHostOut, "js");
  const identityModule = await import(pathToFileURL(join(namedHostOut, "test-nil.main.mjs")).href);
  const specimen = Object.freeze({ "total-value": 5, add() { return 5; } });
  assert.equal(identityModule.host_identity(specimen), specimen);
  assert.equal(identityModule.host_identity(null), null);
  assert.equal(identityModule.host_identity(undefined), undefined);
  // Exercise real default imports: eval-only imports do not reproduce this boundary.
  const functionSnapshot = join(fixture, "function-import.cirru");
  await cp(resolve(repository, "calcit/add.cirru"), functionSnapshot);
  const mutateFunction = operations => {
    const code = JSON.stringify(operations);
    const preview = JSON.parse(run(functionSnapshot, "edit", "transaction", "--code", code, "--dry-run", "--format", "json"));
    run(functionSnapshot, "edit", "transaction", "--code", code, "--expect-revision", preview.scoped_revision, "--format", "json");
  };
  mutateFunction([
    ["edit", "add-import", "app.main", "--input-format", "json-ast", "--code", JSON.stringify(["|node:assert", ":default", "host-assert"])],
    ["edit", "def", "app.main/accept", "--input-format", "cirru", "--code", "quote $ defn accept (callback) (assert= true $ fn? callback) &unit"],
    ["edit", "schema", "app.main/accept", "--input-format", "cirru", "--code", "quote $ Fn AnyFn (-> Unit) (:open :reflect)"],
    ["edit", "def", "app.main/main!", "--overwrite", "--input-format", "cirru", "--code", "quote $ defn main! () &unit"],
    ["edit", "schema", "app.main/main!", "--input-format", "cirru", "--code", "quote $ Fn (-> Unit) (:features :js-ffi) (:open :reflect)"],
    ["config", "set", "init-fn", "app.main/main!"],
    ["config", "set", "reload-fn", "app.main/main!"],
  ]);
  for (const [name, expression, accepted, actual] of [
    ["non-function", "accept 1", false, ":number"],
    ["unguarded-import", "accept host-assert", false, ":js-object"],
    ["guarded-import", "if (fn? host-assert) (accept host-assert) (raise |Expected-function)", false, ":js-object"],
    ["guarded-local", "let ((value host-assert)) (if (fn? value) (accept value) (raise |Expected-function))", true, null],
  ]) {
    mutateFunction([["edit", "def", "app.main/main!", "--overwrite", "--input-format", "cirru", "--code", `quote $ defn main! () (${expression})`]]);
    for (const args of [["--check-only", "--all-defs"], ["js", "--check-only"]]) {
      const checked = spawnSync(binary, [functionSnapshot, ...args], { cwd: fixture, encoding: "utf8" });
      assert.ifError(checked.error);
      assert.equal(checked.status, accepted ? 0 : 1, `${name}: ${checked.stdout}\n${checked.stderr}`);
      if (!accepted) {
        const diagnostic = `${checked.stdout}\n${checked.stderr}`;
        assert.match(diagnostic, /E_FN_ARG_TYPE_MISMATCH/);
        assert.ok(diagnostic.includes(actual));
        if (actual === ":js-object") {
          assert.match(diagnostic, /first bind it to a local with `let`, then guard that local with `fn\?`/);
          assert.match(diagnostic, /not parameter, return or async contracts/);
          assert.doesNotMatch(diagnostic, /unsafe-coerce|boundary decoder/);
        } else {
          assert.doesNotMatch(diagnostic, /guard that local|unsafe-coerce/);
        }
      }
    }
  }
  const functionOutput = join(fixture, "function-generated");
  const functionProof = JSON.parse(run(functionSnapshot, "fix", "--workflow", "strict", "--verify", "--format", "json"));
  assert.equal(functionProof.data.workflow.status, "passed");
  assert.deepEqual(functionProof.diagnostics, []);
  run(functionSnapshot, "--emit-path", functionOutput, "js");
  const functionModule = await import(pathToFileURL(join(functionOutput, "app.main.mjs")).href);
  functionModule["main_$x_"]();
  // The guard must not manufacture a concrete input/output signature.
  mutateFunction([["edit", "schema", "app.main/accept", "--input-format", "cirru", "--code",
    "quote $ Fn (Fn Number (-> Unit)) (-> Unit)"]]);
  const signatureCheck = spawnSync(binary, [functionSnapshot, "fix", "--workflow", "strict", "--verify", "--format", "json"],
    { cwd: fixture, encoding: "utf8" });
  assert.ifError(signatureCheck.error);
  assert.equal(signatureCheck.status, 1, `fn? proves kind only: ${signatureCheck.stdout}\n${signatureCheck.stderr}`);
  const signatureProof = JSON.parse(signatureCheck.stdout);
  assert.equal(signatureProof.data.workflow.status, "failed");
  assert.ok(signatureProof.diagnostics.some(item => item.code === "E_CALL_ARGUMENT_UNPROVEN"
    && item.definition === "app.main/main!" && item.hint.includes("not just fn? at runtime")));
  mutateFunction([["edit", "def", "app.main/main!", "--overwrite", "--input-format", "cirru", "--code", "quote $ defn main! () (accept host-assert)"]]);
  const concreteCheck = spawnSync(binary, [functionSnapshot, "js", "--check-only"], { cwd: fixture, encoding: "utf8" });
  assert.ifError(concreteCheck.error);
  assert.equal(concreteCheck.status, 1);
  assert.match(`${concreteCheck.stdout}\n${concreteCheck.stderr}`, /concrete signature still requires an accurately declared and tested typed FFI boundary/);
  console.log("JS function import diagnostics preserve strict rejection and the existing local fn? route");
  // The active inline/file sources, not deliberately invalid shadow bodies, own execution.
  const shadowOperations = [
    ["edit", "def", "app.main/plus-one", "--overwrite", "--input-format", "cirru", "--code",
      "quote $ defn plus-one (value) (app.main/plus-two value) (&map:get value :not-a-map)"],
    ["edit", "def", "app.main/plus-two", "--overwrite", "--input-format", "cirru", "--code",
      "quote $ defn plus-two (value) |unselected-string-return"],
    ["edit", "def", "app.main/real-caller", "--input-format", "cirru", "--code",
      "quote $ defn real-caller (value) (plus-two value)"],
    ["edit", "schema", "app.main/real-caller", "--input-format", "cirru", "--code",
      "quote $ Fn Number (-> Number)"],
  ];
  const shadowPreview = JSON.parse(run(moduleSnapshot, "edit", "transaction", "--code", JSON.stringify(shadowOperations), "--dry-run", "--format", "json"));
  run(moduleSnapshot, "edit", "transaction", "--code", JSON.stringify(shadowOperations), "--expect-revision", shadowPreview.scoped_revision, "--format", "json");
  const unitCase = JSON.parse(run(moduleSnapshot, "query", "def", "app.main/unit-adapter", "--format", "json")).data.tests;
  assert.equal(unitCase.length, 1, "keep the definition-attached Unit boundary contract");
  const unitOperations = [
    ["tree", "insert", "test-nil.main/main!", "--path", "@3", "--at", "before", "--input-format", "cirru", "--code",
      "quote $ assert= &unit $ app.main/unit-adapter"],
    ["tree", "insert", "test-nil.main/main!", "--path", "@3", "--at", "before", "--input-format", "cirru", "--code",
      "quote $ assert= 4 $ app.main/real-caller 2"],
  ];
  const unitPreview = JSON.parse(run(input, "edit", "transaction", "--code", JSON.stringify(unitOperations), "--dry-run", "--format", "json"));
  run(input, "edit", "transaction", "--code", JSON.stringify(unitOperations), "--expect-revision", unitPreview.scoped_revision, "--format", "json");
  await writeFile(join(fixture, "js-ffi-module/js-ffi-assets/browser-available.js"), '() => typeof document !== "undefined"\n');
  for (const args of [
    ["edit", "def", "app.main/browser-available?", "--code", "quote $ defn browser-available? () false"],
    ["edit", "schema", "app.main/browser-available?", "--code", "quote $ Fn (-> Bool) (:features :js-ffi)"],
    ["edit", "ffi", "app.main/browser-available?", "--code", "{} (:target :browser) (:js $ {} $ :file |js-ffi-assets/browser-available.js)"],
  ]) {
    execFileSync(binary, [moduleSnapshot, ...args], { cwd: fixture, stdio: "pipe" });
  }
  const native = spawnSync(binary, [input], {
    cwd: fixture,
    encoding: "utf8",
  });
  assert.notEqual(native.status, 0, "native execution must reject JS-only definitions");
  assert.match(native.stderr, /unavailable in the native runtime/);
  const wasm = spawnSync(binary, ["wasm", input, "--check-only"], {
    cwd: fixture,
    encoding: "utf8",
  });
  assert.notEqual(wasm.status, 0, "WASM checking must reject JS-only definitions");
  assert.match(wasm.stderr, /E_WASM_UNSUPPORTED_JS_FFI/);
  execFileSync(binary, [input, "--emit-path", output, "js"], {
    cwd: fixture,
    stdio: "inherit",
  });
  const selectedProof = JSON.parse(run(input, "fix", "--workflow", "strict", "--verify", "--format", "json"));
  assert.equal(selectedProof.data.workflow.status, "passed", "selected JS bodies must not borrow proofs from shadow Cirru");
  assert.deepEqual(selectedProof.diagnostics, []);
  const ffiEvidence = JSON.parse(run(moduleSnapshot, "analyze", "weak-types", "--ffi-evidence", "--format", "json"));
  const selectedBoundary = ffiEvidence.data.evidence.ffi_boundaries.find(item => item.definition === "app.main/plus-one");
  assert.equal(selectedBoundary.target, "node");
  assert.equal(selectedBoundary.classification, "node");
  assert.deepEqual(selectedBoundary.operations, [], "unselected shadow operations are not JS implementation evidence");
  assert.deepEqual(selectedBoundary.helper_candidates, [], "do not suggest replacements inferred from an unselected body");
  assert.ok(selectedBoundary.provenance.includes("js-inline"));
  assert.ok(selectedBoundary.provenance.includes("no-runtime-trust-inference"));
  const selectedFile = ffiEvidence.data.evidence.ffi_boundaries.find(item => item.definition === "app.main/plus-two");
  assert.ok(selectedFile.provenance.includes("js-file:js-ffi-assets/add-two.js"));
  assert.deepEqual(selectedFile.operations, []);
  assert.ok(!selectedFile.callers.includes("app.main/plus-one"), "an unselected shadow call is not caller evidence");
  assert.ok(selectedFile.callers.includes("app.main/real-caller"), "retain calls from actual Calcit implementations");

  const ordinarySnapshot = join(fixture, "ordinary-body.cirru");
  await cp(input, ordinarySnapshot);
  const ordinaryOperations = [
    ["edit", "def", "test-nil.main/ordinary-body", "--input-format", "cirru", "--code",
      "quote $ defn ordinary-body (value) (&map:get value :not-a-map)"],
    ["edit", "schema", "test-nil.main/ordinary-body", "--input-format", "cirru", "--code",
      "quote $ Fn Number (-> Number) (:features :js-ffi)"],
    ["edit", "def", "test-nil.main/wrong-ffi-call", "--input-format", "cirru", "--code",
      "quote $ defn wrong-ffi-call () (app.main/plus-one |not-a-number)"],
    ["edit", "schema", "test-nil.main/wrong-ffi-call", "--input-format", "cirru", "--code",
      "quote $ Fn (-> Number)"],
  ];
  const ordinaryPreview = JSON.parse(run(ordinarySnapshot, "edit", "transaction", "--code", JSON.stringify(ordinaryOperations), "--dry-run", "--format", "json"));
  run(ordinarySnapshot, "edit", "transaction", "--code", JSON.stringify(ordinaryOperations), "--expect-revision", ordinaryPreview.scoped_revision, "--format", "json");
  const ordinaryProof = spawnSync(binary, [ordinarySnapshot, "fix", "--workflow", "strict", "--verify", "--format", "json"], { cwd: fixture, encoding: "utf8" });
  assert.notEqual(ordinaryProof.status, 0, "a :js-ffi feature alone must not hide a Calcit implementation error");
  assert.match(`${ordinaryProof.stdout}\n${ordinaryProof.stderr}`, /ordinary-body/);
  const rejectedCalls = JSON.parse(ordinaryProof.stdout).diagnostics;
  assert.ok(rejectedCalls.some(item => item.definition === "test-nil.main/wrong-ffi-call" && /arg/i.test(item.message)),
    "opaque implementation selection must retain concrete caller argument checks");

  const browserInput = join(fixture, "browser-consumer.cirru");
  const browserOutput = join(fixture, "browser-generated");
  await cp(input, browserInput);
  execFileSync(binary, [browserInput, "config", "set", "target", "browser"], {
    cwd: fixture,
    stdio: "pipe",
  });
  execFileSync(binary, [browserInput, "--init-fn", "test-nil.main/reload!", "--emit-path", browserOutput, "js"], {
    cwd: fixture,
    stdio: "pipe",
  });
  for (const name of await readdir(browserOutput)) {
    if (name.endsWith(".mjs")) {
      assert.doesNotMatch(await readFile(join(browserOutput, name), "utf8"), /from "node:path"/);
    }
  }
  const browserModule = await readFile(join(browserOutput, "app.main.mjs"), "utf8");
  assert.match(browserModule, /JS FFI: app\.main\/browser-available\?/);
  assert.doesNotMatch(browserModule, /JS FFI: app\.main\/(?:plus-one|plus-two|base-name)/);
  const crossTarget = spawnSync(binary, [browserInput, "--init-fn", "test-nil.main/main!", "--check-only"], {
    cwd: fixture,
    encoding: "utf8",
  });
  assert.notEqual(crossTarget.status, 0, "a browser entry must reject a reachable Node-only JS FFI call");
  assert.match(crossTarget.stderr, /E_JS_FFI_TARGET_MISMATCH/);
  for (const args of [
    ["edit", "def", "test-nil.main/reference-only", "--code", "quote $ defn reference-only () (println app.main/base-name)"],
    ["edit", "schema", "test-nil.main/reference-only", "--code", "quote $ Fn (-> Unit)"],
  ]) {
    execFileSync(binary, [browserInput, ...args], { cwd: fixture, stdio: "pipe" });
  }
  const crossTargetValue = spawnSync(binary, [browserInput, "--init-fn", "test-nil.main/reference-only", "--check-only"], {
    cwd: fixture,
    encoding: "utf8",
  });
  assert.notEqual(crossTargetValue.status, 0, "a browser entry must reject a Node-only JS FFI function value");
  assert.match(crossTargetValue.stderr, /E_JS_FFI_TARGET_MISMATCH/);

  await cp(output, join(relocated, "generated"), { recursive: true });
  const generated = join(relocated, "generated");
  const source = await readFile(join(generated, "app.main.mjs"), "utf8");
  const apiSource = await readFile(join(generated, "app.api.mjs"), "utf8");
  const consumerSource = await readFile(join(generated, "test-nil.main.mjs"), "utf8");
  assert.match(source, /JS FFI: app\.main\/plus-two/);
  assert.match(source, /JS FFI: app\.main\/plus-one/);
  assert.doesNotMatch(source, /JS FFI: app\.main\/browser-available\?/);
  assert.match(source, /sourceMappingURL=data:application\/json;base64,/);
  assert.match(source, /JS FFI module: calcit:\/\/app@[^\n]+ alias path\nimport \* as [^\n]+ from "node:path"/);
  assert.match(source, /\(value\) => value \+ 2/);
  assert.match(source, /from "node:path"/);
  assert.doesNotMatch(source, /\.\/\.ffi\//);
  assert.match(apiSource, /from "\.\/app\.main\.mjs"/);
  assert.match(consumerSource, /from "\.\/app\.api\.mjs"/);
  assert.match(consumerSource, /from "\.\/app\.main\.mjs"/);
  assert.doesNotMatch(apiSource, /js-ffi-assets|\.ffi\//);
  assert.ok(!(await readdir(generated)).includes(".ffi"), "JS snippets must not be copied as modules");
  for (const namespace of ["app.main", "app.api", "test-nil.main"]) {
    execFileSync(process.execPath, ["--check", join(generated, `${namespace}.mjs`)]);
  }
  const consumer = await import(pathToFileURL(join(generated, "test-nil.main.mjs")).href);
  consumer["main_$x_"]();
  const module = await import(pathToFileURL(join(generated, "app.main.mjs")).href);
  const api = await import(pathToFileURL(join(generated, "app.api.mjs")).href);
  assert.equal(module.plus_one(2), 3);
  assert.equal(module.plus_two(2), 4);
  assert.equal(module.base_name("/tmp/example.txt"), "example.txt");
  assert.equal(api.plus_four(2), 6);
  assert.equal(api.file_label("/tmp/example.txt"), "example.txt");
  assert.equal(module.count_a(), 3);
  assert.equal(api.next_count(), 4, "normal Calcit imports must share one JS FFI definition instance");
  assert.notEqual(module.count_a, module.count_b, "each Calcit definition receives its own expression instance");

  // Keep the original attached assertions discoverable, without granting the
  // synthetic runner the owning definition's host permissions.
  for (const [target, count] of [["app.main/checked-counter-host", 6], ["app.main/counter-add", 2], ["app.main/rest-host-output", 8], ["app.main/narrow-js-value", 1]]) {
    const hostContext = JSON.parse(execFileSync(binary,
      [input, "query", "context", target, "--test-limit", "8", "--budget", "20000", "--format", "json"], { cwd: fixture, encoding: "utf8" }));
    assert.equal(hostContext.data.tests.truncated, false);
    assert.equal(hostContext.data.tests.items.length, count);
    assert.ok(hostContext.data.tests.items.every(test => !test.truncated && test.tree), "replay complete source tests, never truncated views");
  }
  const replayScript = resolve(repository, "scripts/run-core-tests.mjs");
  const replayResults = join(fixture, "host-test-results.json");
  const replayOptions = { cwd: repository, encoding: "utf8", env: { ...process.env, CALCIT_BIN: binary }, maxBuffer: 16 * 1024 * 1024 };
  execFileSync(process.execPath, [replayScript, "--snapshot", moduleSnapshot, "--backend", "js", "--results-json", replayResults], replayOptions);
  const hostResults = JSON.parse(await readFile(replayResults, "utf8"));
  assert.equal(Object.keys(hostResults).length, 18, "replay every original attached test");
  for (const [id, result] of Object.entries(hostResults)) assert.equal(result.js.status, "pass", `${id}: ${JSON.stringify(result)}`);

  const missingFeatureSnapshot = join(fixture, "js-ffi-module/missing-test-feature.cirru");
  await cp(moduleSnapshot, missingFeatureSnapshot);
  const missingFeatureTest = JSON.parse(run(moduleSnapshot, "query", "def", "app.main/checked-counter-host", "--format", "json"))
    .data.tests.find(test => test.name === "mapped-field").code;
  // Remove only the explicit local annotation; retain the exact host assertion.
  assert.equal(missingFeatureTest[1][0][1][2][0], "hint-fn");
  missingFeatureTest[1][0][1].splice(2, 1);
  run(missingFeatureSnapshot, "edit", "add-test", "app.main/checked-counter-host", "mapped-field", "--overwrite",
    "--input-format", "json-ast", "--code", JSON.stringify(missingFeatureTest), "--tags", "unit");
  const missingFeature = spawnSync(process.execPath, [replayScript, "--snapshot", missingFeatureSnapshot,
    "--target", "app.main/checked-counter-host", "--name", "mapped-field", "--backend", "js"], replayOptions);
  assert.ifError(missingFeature.error);
  assert.notEqual(missingFeature.status, 0, "tests must not inherit their owner's js-ffi feature");
  assert.match(`${missingFeature.stdout}\n${missingFeature.stderr}`, /E_JS_FFI_FEATURE_REQUIRED/);
  const nativeMissingFeature = spawnSync(binary, [missingFeatureSnapshot, "test", "app.main/checked-counter-host",
    "--name", "mapped-field", "--format", "json"], { cwd: fixture, encoding: "utf8" });
  assert.notEqual(nativeMissingFeature.status, 0);
  assert.match(`${nativeMissingFeature.stdout}\n${nativeMissingFeature.stderr}`, /E_JS_FFI_FEATURE_REQUIRED/);
  run(missingFeatureSnapshot, "edit", "add-test", "app.main/checked-counter-host", "explicit-native-context",
    "--input-format", "cirru", "--code",
    "quote $ let ((check! $ fn () (hint-fn $ Fn (-> Unit) (:features :js-ffi)) (assert= 3 $ + 1 2) &unit)) (check!)");
  const nativeContext = JSON.parse(run(missingFeatureSnapshot, "test", "app.main/checked-counter-host",
    "--name", "explicit-native-context", "--format", "json"));
  assert.equal(nativeContext.passed, 1, "native tests retain explicit local annotations without needing a JS host");

  // Emit the public adapters used by the independent JS host-shape checks below.
  // Merely reference them; their attached assertions were replayed above.
  const hostEntry = ["defn", "host-fixture-roots!", [], "make-counter-host", "make-callable-counter-host",
    "checked-counter-host", "counter-add", "&unit"];
  run(moduleSnapshot, "edit", "def", "app.main/host-fixture-roots!", "--input-format", "json-ast", "--code", JSON.stringify(hostEntry));
  run(moduleSnapshot, "edit", "schema", "app.main/host-fixture-roots!", "--input-format", "cirru", "--code", "quote $ Fn (-> Unit)");
  const hostOutput = join(fixture, "host-generated");
  run(input, "--init-fn", "app.main/host-fixture-roots!", "--emit-path", hostOutput, "js");
  const hostModule = await import(pathToFileURL(join(hostOutput, "app.main.mjs")).href);
  const restProof = JSON.parse(run(moduleSnapshot, "fix", "--workflow", "strict", "--verify", "--format", "json"));
  assert.equal(restProof.data.workflow.status, "passed", "method spread preserves independent return and argument proof");
  assert.deepEqual(restProof.diagnostics, []);
  // Check the same declared rest contract at source before emitting any host call.
  for (const [name, expression, diagnostic] of [
    ["wrong-direct", ".emit host 1", /expects type `:string`, but got `:number`/],
    ["wrong-spread", "let ((items $ [] 1)) (.emit host & items)", /expects type `list<string>`, but got `list<number>`/],
    ["missing-prefix", ".prefix host", /expects at least 2 args/],
    ["wrong-prefix-before-spreads", "let ((items $ [] |one)) (.prefix host 1 & items & items)", /expects type `:string`, but got `:number`/],
  ]) {
    const negativeSnapshot = join(fixture, `rest-${name}.cirru`);
    await cp(input, negativeSnapshot);
    const operations = [
      ["edit", "def", "test-nil.main/rejected-rest", "--input-format", "cirru", "--code",
        `quote $ defn rejected-rest (host) (${expression})`],
      ["edit", "schema", "test-nil.main/rejected-rest", "--input-format", "cirru", "--code",
        "quote $ Fn app.main/RestHost (-> String) (:features :js-ffi)"],
    ];
    const preview = JSON.parse(run(negativeSnapshot, "edit", "transaction", "--code", JSON.stringify(operations), "--dry-run", "--format", "json"));
    run(negativeSnapshot, "edit", "transaction", "--code", JSON.stringify(operations), "--expect-revision", preview.scoped_revision, "--format", "json");
    const rejected = spawnSync(binary, [negativeSnapshot, "--init-fn", "test-nil.main/rejected-rest", "--check-only", "js"],
      { cwd: fixture, encoding: "utf8" });
    assert.notEqual(rejected.status, 0, `reject ${name} before host execution`);
    assert.match(`${rejected.stdout}\n${rejected.stderr}`, /E_METHOD_ARG_TYPE_MISMATCH/);
    assert.match(`${rejected.stdout}\n${rejected.stderr}`, /test-nil\.main\/rejected-rest/);
    assert.match(`${rejected.stdout}\n${rejected.stderr}`, diagnostic);
    const proof = spawnSync(binary, [negativeSnapshot, "fix", "--workflow", "strict", "--verify", "--format", "json"],
      { cwd: fixture, encoding: "utf8" });
    assert.notEqual(proof.status, 0, `strict proof also rejects ${name}`);
    assert.ok(proof.stdout.trim(), `strict proof must return a structured report: ${proof.stderr}`);
    const diagnostics = JSON.parse(proof.stdout).diagnostics;
    const expectedProofCode = name === "wrong-prefix-before-spreads"
      ? /E_CALL_ARGUMENT_UNPROVEN/
      : /(?:E_METHOD_ARG_TYPE_MISMATCH|E_CALL_ARGUMENT_MISMATCH)/;
    assert.ok(diagnostics.some(item => item.definition === "test-nil.main/rejected-rest"
      && expectedProofCode.test(item.code)), `retain a source argument diagnostic for ${name}: ${JSON.stringify(diagnostics)}`);
    if (name === "wrong-prefix-before-spreads") {
      const argument = diagnostics.find(item => item.code === "E_CALL_ARGUMENT_UNPROVEN");
      assert.equal(argument.location.ns, "test-nil.main");
      assert.equal(argument.location.def, "rejected-rest");
      assert.match(argument.message, /cannot independently prove spread arguments/);
    }
  }
  const host = hostModule.make_counter_host(3);
  assert.equal(hostModule.checked_counter_host(host), host, "checked casts preserve frozen host identity");
  const foreignBuffer = runInNewContext("new Uint8Array(1)");
  assert.equal(foreignBuffer instanceof Uint8Array, false, "the fixture must use a different realm");
  foreignBuffer["total-value"] = 3;
  foreignBuffer.add = () => 3;
  assert.throws(() => hostModule.checked_counter_host(foreignBuffer), /expected a JavaScript host object/);
  Object.defineProperty(foreignBuffer, Symbol.toStringTag, { value: "Host" });
  assert.throws(() => hostModule.checked_counter_host(foreignBuffer), /expected a JavaScript host object/);
  for (const value of [null, undefined, 1, "host", {}, { "total-value": 3, add: 7 }, procs._$L_(3), procs.newTag("host"), new Uint8Array(1), Buffer.from("5L2g5aW9", "base64")]) {
    assert.throws(() => hostModule.checked_counter_host(value), /js-cast app\.main\/CounterHost:/);
  }
  assert.throws(
    () => procs.js_cast(Buffer.from("5L2g5aW9", "base64"), "BufferHost", [], ["toString"]),
    /js-cast BufferHost: expected a JavaScript host object/
  );
  const { CalcitEnumDef } = await import(pathToFileURL(resolve("lib/js-enum-def.mjs")).href);
  const { register_core_enum } = await import(pathToFileURL(resolve("lib/js-core-enum-value.mjs")).href);
  register_core_enum(
    "calcit.core/Option",
    new CalcitEnumDef(procs.newTag("Option"), [procs.newTag("none"), procs.newTag("some")], [[], [null]], [], "calcit.core/Option"),
  );
  const legacyResultDef = new CalcitEnumDef(
    procs.newTag("Result"),
    [procs.newTag("err"), procs.newTag("ok")],
    [[null], [null]],
    [],
    "calcit.core/Result",
  );
  const okDecoded = procs._$n_buffer_$o_to_utf8(legacyResultDef, Buffer.from("5L2g5aW9", "base64"));
  assert.equal(okDecoded.tag.value, "ok");
  assert.equal(okDecoded.extra[0], "你好");
  const bomDecoded = procs._$n_buffer_$o_to_utf8(legacyResultDef, Buffer.from([0xef, 0xbb, 0xbf, 0x61]));
  assert.equal(bomDecoded.tag.value, "ok");
  assert.equal(bomDecoded.extra[0], "\ufeffa");
  const errDecoded = procs._$n_buffer_$o_to_utf8(legacyResultDef, Buffer.from([0xff, 0xfe]));
  assert.equal(errDecoded.tag.value, "err");
  assert.equal(errDecoded.extra[0].includes("\ufffd"), false);
  assert.throws(() => procs._$n_buffer_$o_to_utf8(legacyResultDef, {}), /&buffer:to-utf8 expected a Buffer/);
  const emptyEncoded = procs._$n_buffer_$o_from_utf8("");
  assert.ok(emptyEncoded instanceof Uint8Array);
  assert.equal(emptyEncoded.length, 0);
  assert.deepEqual(Array.from(procs._$n_buffer_$o_from_utf8("abc")), [0x61, 0x62, 0x63]);
  const utf8Encoded = procs._$n_buffer_$o_from_utf8("你好🚀");
  assert.ok(utf8Encoded instanceof Uint8Array);
  const utf8RoundTrip = procs._$n_buffer_$o_to_utf8(legacyResultDef, utf8Encoded);
  assert.equal(utf8RoundTrip.tag.value, "ok");
  assert.equal(utf8RoundTrip.extra[0], "你好🚀");
  assert.throws(() => procs._$n_buffer_$o_from_utf8(), /&buffer:from-utf8 takes 1 argument/);
  assert.throws(() => procs._$n_buffer_$o_from_utf8("a", "b"), /&buffer:from-utf8 takes 1 argument/);
  assert.throws(() => procs._$n_buffer_$o_from_utf8(123), /&buffer:from-utf8 expected a String/);
  assert.throws(() => procs._$n_buffer_$o_from_utf8(null), /&buffer:from-utf8 expected a String/);
  assert.throws(() => procs._$n_buffer_$o_from_utf8({}), /&buffer:from-utf8 expected a String/);
  assert.equal(procs._$n_buffer_$o_count(procs._$n_buffer()), 0);
  assert.equal(procs._$n_buffer_$o_count(emptyEncoded), 0);
  assert.equal(procs._$n_buffer_$o_count(utf8Encoded), 10);
  assert.throws(() => procs._$n_buffer_$o_count(), /&buffer:count takes 1 argument/);
  assert.throws(() => procs._$n_buffer_$o_count(emptyEncoded, utf8Encoded), /&buffer:count takes 1 argument/);
  assert.throws(() => procs._$n_buffer_$o_count("ff"), /&buffer:count expected a Buffer/);
  assert.throws(() => procs._$n_buffer_$o_count(123), /&buffer:count expected a Buffer/);
  assert.throws(() => procs._$n_buffer_$o_count(null), /&buffer:count expected a Buffer/);
  const inherited = Object.create(host);
  assert.equal(hostModule.checked_counter_host(inherited), inherited, "host members may come from a prototype");
  const underlying = new Error("host getter failed");
  const hostile = { "total-value": 3, get add() { throw underlying; } };
  assert.throws(() => hostModule.checked_counter_host(hostile), error => error instanceof TypeError && error.cause === underlying);
  const fieldGetter = { get "total-value"() { throw underlying; }, add() { return 3; } };
  assert.equal(hostModule.checked_counter_host(fieldGetter), fieldGetter, "field-presence checks do not invoke getters");
  const trapping = new Proxy(host, { has() { throw underlying; } });
  assert.throws(() => hostModule.checked_counter_host(trapping), error => error instanceof TypeError && error.cause === underlying);
  // A shape check must not be represented as validation of foreign signatures.
  const declaredTrust = { "total-value": "wrong", add() { return "wrong"; } };
  assert.equal(hostModule.checked_counter_host(declaredTrust), declaredTrust);
  // Callable SDK exports and classes are hosts when they carry the declared members (#2153).
  const callable = hostModule.make_callable_counter_host(3);
  assert.equal(typeof callable, "function");
  assert.equal(hostModule.checked_counter_host(callable), callable, "callable hosts keep their identity");
  assert.equal(hostModule.counter_add(callable, 4), 7, "callable host methods keep the callable as receiver");
  class CounterClass { static "total-value" = 3; static add(amount) { return this["total-value"] + amount; } }
  class DerivedCounter extends CounterClass {}
  assert.equal(hostModule.checked_counter_host(CounterClass), CounterClass, "classes with static members are hosts");
  assert.equal(hostModule.counter_add(CounterClass, 5), 8);
  assert.equal(hostModule.checked_counter_host(DerivedCounter), DerivedCounter, "inherited statics are visible members");
  assert.equal(hostModule.counter_add(DerivedCounter, 1), 4);
  assert.throws(() => hostModule.checked_counter_host(Object.assign(function partial() {}, { "total-value": 3 })),
    /js-cast app\.main\/CounterHost: method "add" is not callable/);
  assert.throws(() => hostModule.checked_counter_host(Object.assign(() => 0, { add() { return 0; } })),
    /js-cast app\.main\/CounterHost: missing field "total-value"/);
  // Calcit functions compile to plain JS functions and carry only members every function has.
  const calcitFunctions = [function bare() {}, hostModule.counter_add, hostModule.checked_counter_host, procs.invoke_method_closure("add")];
  for (const fn of calcitFunctions) {
    assert.throws(() => hostModule.checked_counter_host(fn), /js-cast app\.main\/CounterHost: expected a JavaScript host object/);
    assert.throws(() => procs.js_cast(fn, "fixture/FunctionShape", ["name", "length", "prototype"], ["call", "apply", "bind", "toString"]),
      /expected a JavaScript host object/, "Function.prototype members never make a callable a host");
    assert.throws(() => procs.js_cast(fn, "fixture/Empty", [], []), /expected a JavaScript host object/);
  }
  const trappingCallable = new Proxy(callable, { getOwnPropertyDescriptor() { throw underlying; } });
  assert.throws(() => hostModule.checked_counter_host(trappingCallable), error => error instanceof TypeError && error.cause === underlying);
  // `try_js_cast` shares `js_cast` validation without throwing on mismatches, cyclic objects, or hostile proxies.
  for (const validHost of [host, inherited, fieldGetter, declaredTrust, callable, CounterClass, DerivedCounter]) {
    const matched = procs.try_js_cast(validHost, "app.main/CounterHost", ["total-value"], ["add"]);
    assert.equal(matched.tag.value, "some");
    assert.equal(matched.extra[0], validHost);
  }
  const cyclicNonHost = {};
  cyclicNonHost.self = cyclicNonHost;
  for (const invalidHost of [
    null,
    undefined,
    1,
    "host",
    true,
    [1, 2],
    {},
    cyclicNonHost,
    { "total-value": 3, add: 7 },
    Object.assign(function partial() {}, { "total-value": 3 }),
    Object.assign(() => 0, { add() { return 0; } }),
    procs._$L_(3),
    procs.newTag("host"),
    new Uint8Array(1),
    Buffer.from("5L2g5aW9", "base64"),
    foreignBuffer,
    hostile,
    trapping,
    trappingCallable,
    ...calcitFunctions,
  ]) {
    const missed = procs.try_js_cast(invalidHost, "app.main/CounterHost", ["total-value"], ["add"]);
    assert.equal(missed.tag.value, "none");
    assert.equal(missed.extra.length, 0);
  }
  const castNative = spawnSync(binary, [moduleSnapshot, "test", "app.main/checked-counter-host", "--name", "mapped-field", "--format", "json"],
    { cwd: fixture, encoding: "utf8" });
  assert.notEqual(castNative.status, 0);
  assert.match(`${castNative.stdout}\n${castNative.stderr}`, /unavailable in the native runtime/);

  const checkedSchema = "quote $ Fn JsObject (-> app.main/CounterHost) (:features :js-ffi)";
  const checkedBody = "quote $ defn checked-counter-host (value) (js-cast value 'CounterHost)";
  const mutateCast = (command, code) => execFileSync(binary,
    [moduleSnapshot, "edit", command, "app.main/checked-counter-host", ...(command === "def" ? ["--overwrite"] : []),
      "--input-format", "cirru", "--code", code], { cwd: fixture, stdio: "pipe" });
  const rejectCast = (pattern, entry = "app.main/host-fixture-roots!") => {
    const checked = spawnSync(binary,
      [input, "--init-fn", entry, "--emit-path", hostOutput, "js"], { cwd: fixture, encoding: "utf8" });
    assert.notEqual(checked.status, 0, "invalid cast contracts must fail before JS execution");
    assert.match(`${checked.stdout}\n${checked.stderr}`, pattern);
  };
  mutateCast("schema", "quote $ Fn JsObject (-> app.main/CounterHost)");
  rejectCast(/E_JS_FFI_FEATURE_REQUIRED/);
  execFileSync(binary, [input, "config", "set", "feature-policy.js-ffi", "allow"],
    { cwd: fixture, stdio: "pipe" });
  rejectCast(/E_JS_FFI_FEATURE_REQUIRED/);
  execFileSync(binary, [input, "config", "set", "feature-policy.js-ffi", "error"],
    { cwd: fixture, stdio: "pipe" });
  mutateCast("schema", checkedSchema);
  for (const target of ["Number", "calcit.core/Len", "MissingHost"]) {
    mutateCast("def", `quote $ defn checked-counter-host (value) (js-cast value '${target})`);
    rejectCast(/external-object trait/);
  }
  mutateCast("def", "quote $ defn checked-counter-host (value) (js-cast value)");
  rejectCast(/expects a value and an external-object trait/);
  mutateCast("def", checkedBody);
  // Host handles have no value equality, even with an explicit host capability.
  execFileSync(binary, [moduleSnapshot, "edit", "def", "app.main/reject-host-equality!",
    "--input-format", "cirru", "--code",
    "quote $ defn reject-host-equality! () $ let ((host $ checked-counter-host $ make-counter-host 3)) (assert= true $ = host host) &unit"],
    { cwd: fixture, stdio: "pipe" });
  run(moduleSnapshot, "edit", "schema", "app.main/reject-host-equality!", "--input-format", "cirru", "--code",
    "quote $ Fn (-> Unit) (:features :js-ffi)");
  rejectCast(/E_HOST_VALUE_EQUALITY[^\n]*identical\?/, "app.main/reject-host-equality!");

  const fileExpression = join(fixture, "js-ffi-module/js-ffi-assets/add-two.js");
  const originalExpression = await readFile(fileExpression, "utf8");
  const buildContractCase = (name) => {
    const caseOutput = join(fixture, `contract-${name}`);
    execFileSync(binary, [input, "--emit-path", caseOutput, "js"], {
      cwd: fixture,
      stdio: "pipe",
    });
    execFileSync(process.execPath, ["--check", join(caseOutput, "app.main.mjs")]);
    return caseOutput;
  };
  await writeFile(fileExpression, "42\n");
  const nonFunctionOutput = buildContractCase("non-function");
  const nonFunction = spawnSync(process.execPath, ["--input-type=module", "-e", 'import("./app.main.mjs").then((module) => module.plus_two(2))'], {
    cwd: nonFunctionOutput,
    encoding: "utf8",
  });
  assert.notEqual(nonFunction.status, 0, "a syntactically valid non-function must fail when the Calcit definition is called");
  assert.match(nonFunction.stderr, /TypeError/);
  for (const [name, expression, actual] of [
    ["wrong-return", '() => "wrong"\n', "wrong"],
    ["null-return", "() => null\n", "null"],
    ["undefined-return", "() => undefined\n", "undefined"],
  ]) {
    await writeFile(fileExpression, expression);
    const caseOutput = buildContractCase(name);
    const observed = spawnSync(process.execPath, ["--input-type=module", "-e", 'import("./app.main.mjs").then((module) => { const value = module.plus_two(2); if (typeof value !== "number") { console.error(`FFI_RETURN_CONTRACT_MISMATCH:${String(value)}`); process.exitCode = 23; } })'], {
      cwd: caseOutput,
      encoding: "utf8",
    });
    assert.equal(observed.status, 23, `${name} must remain visible to an external runtime-contract check`);
    assert.match(observed.stderr, new RegExp(`FFI_RETURN_CONTRACT_MISMATCH:${actual}`));
  }
  await writeFile(fileExpression, originalExpression);
  const rebuilt = join(fixture, "rebuilt");
  const rebuild = () => execFileSync(binary, [input, "--emit-path", rebuilt, "js"], {
    cwd: fixture,
    stdio: "inherit",
  });
  await writeFile(join(fixture, "js-ffi-module/js-ffi-assets/add-two.js"), "(value) => value + 3\n");
  rebuild();
  assert.match(await readFile(join(rebuilt, "app.main.mjs"), "utf8"), /\(value\) => value \+ 3/);
  const replacement = join(fixture, "js-ffi-module/js-ffi-assets/add-two.js.next");
  await writeFile(replacement, "(value) => value + 4\n");
  await rename(replacement, join(fixture, "js-ffi-module/js-ffi-assets/add-two.js"));
  rebuild();
  assert.match(await readFile(join(rebuilt, "app.main.mjs"), "utf8"), /\(value\) => value \+ 4/);
  await writeFile(join(fixture, "js-ffi-module/js-ffi-assets/add-two.js"), '\r\n(value) => {\r\n  const label = "测试";\r\n  throw new Error(`ffi-intentional ${label}`, { cause: new Error("underlying") });\r\n}\r\n');
  rebuild();
  const relocatedRebuild = join(relocated, "rebuilt");
  await cp(rebuilt, relocatedRebuild, { recursive: true });
  const thrown = spawnSync(process.execPath, ["--enable-source-maps", "--input-type=module", "-e", 'import("./app.api.mjs").then((api) => { try { api.plus_four(2); } catch (error) { if (error.cause?.message !== "underlying") process.exit(3); throw error; } })'], {
    cwd: relocatedRebuild,
    encoding: "utf8",
  });
  assert.notEqual(thrown.status, 0, "a JS FFI exception must propagate through the Calcit wrapper");
  assert.match(thrown.stderr, /ffi-intentional/);
  assert.match(thrown.stderr, /calcit:\/\/app@[^/]*\/app\.main\/plus-two\/file\/js-ffi-assets\/add-two\.js\?hash=[a-f0-9]+:4:9/);
  assert.match(thrown.stderr, /calcit:\/\/app@[^/]*\/app\.api\/plus-four\/defn\.cirru\?hash=[a-f0-9]+:2:1/);
  assert.match(await readFile(join(rebuilt, "app.main.mjs"), "utf8"), /JS FFI: app\.main\/plus-two/);
  const moduleSnapshotSource = await readFile(moduleSnapshot, "utf8");
  await writeFile(moduleSnapshot, moduleSnapshotSource.replace("|node:path", "|missing-ffi-package-1362"));
  const missingOutput = join(fixture, "missing-generated");
  execFileSync(binary, [input, "--emit-path", missingOutput, "js"], {
    cwd: fixture,
    stdio: "inherit",
  });
  const missingCode = await readFile(join(missingOutput, "app.main.mjs"), "utf8");
  assert.match(missingCode, /JS FFI module: calcit:\/\/app@[^\n]+ alias path\nimport \* as [^\n]+ from "missing-ffi-package-1362"/);
  const missingModule = spawnSync(process.execPath, ["--input-type=module", "-e", 'import("./app.main.mjs")'], {
    cwd: missingOutput,
    encoding: "utf8",
  });
  assert.notEqual(missingModule.status, 0);
  assert.match(missingModule.stderr, /ERR_MODULE_NOT_FOUND/);
  assert.match(missingModule.stderr, /missing-ffi-package-1362/);
  await writeFile(moduleSnapshot, moduleSnapshotSource);
  await writeFile(join(fixture, "js-ffi-module/js-ffi-assets/add-two.js"), "(value) => {\n");
  rebuild();
  const invalidSource = await readFile(join(rebuilt, "app.main.mjs"), "utf8");
  assert.match(invalidSource, /JS FFI: app\.main\/plus-two \(calcit:\/\//);
  const syntax = spawnSync(process.execPath, ["--check", join(rebuilt, "app.main.mjs")], { encoding: "utf8" });
  assert.notEqual(syntax.status, 0, "invalid external JavaScript must fail syntax validation");
  assert.match(syntax.stderr, /SyntaxError/);
  assert.match(syntax.stderr, /app\.main\.mjs/);
  await writeFile(fileExpression, "(value) => value + 2\n");
  const renamedExpression = join(fixture, "js-ffi-module/js-ffi-assets/add-two-renamed.js");
  await rename(fileExpression, renamedExpression);
  execFileSync(binary, [
    moduleSnapshot,
    "edit", "ffi", "app.main/plus-two",
    "--code", "{} (:target :node) (:js $ {} $ :file |js-ffi-assets/add-two-renamed.js)",
  ], { cwd: fixture, stdio: "pipe" });
  rebuild();
  const renamedSource = await readFile(join(rebuilt, "app.main.mjs"), "utf8");
  assert.match(renamedSource, /JS FFI: app\.main\/plus-two \(calcit:\/\/app@[^/]+\/app\.main\/plus-two\/file\/js-ffi-assets\/add-two-renamed\.js\?hash=/);
  const sourceMapData = renamedSource.match(/sourceMappingURL=data:application\/json;base64,([^\n]+)/)?.[1];
  assert.ok(sourceMapData, "renamed JS FFI must emit a source map");
  const renamedMap = JSON.parse(Buffer.from(sourceMapData, "base64").toString("utf8"));
  assert.ok(renamedMap.sources.some((sourceName) => sourceName.includes("/file/js-ffi-assets/add-two-renamed.js?hash=")));
  assert.ok(renamedMap.sources.every((sourceName) => !sourceName.includes("/file/js-ffi-assets/add-two.js?hash=")));
  assert.ok(renamedMap.sourcesContent.includes("(value) => value + 2\n"));
  execFileSync(process.execPath, ["--check", join(rebuilt, "app.main.mjs")]);
  console.log("embedded JS FFI, runtime contract failures, ordinary Calcit imports, exception stack, and explicit JS-only rebuild/rename passed");
} finally {
  await rm(fixture, { recursive: true, force: true });
  await rm(relocated, { recursive: true, force: true });
}
