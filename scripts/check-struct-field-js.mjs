import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import { copyFile, mkdir, mkdtemp, readFile, readdir, rm, symlink } from "node:fs/promises";
import { join, resolve } from "node:path";
import { pathToFileURL } from "node:url";

const binary = resolve(process.env.CALCIT_BIN ?? "target/debug/calcit");
// Keep the written-value contracts in Calcit and replay the same expressions.
execFileSync(process.execPath, ["scripts/run-core-tests.mjs", "--snapshot", "tests/fixtures/def-value-schema.cirru",
  "--tag", "checked-struct-write", "--backend", "native"], {
  env: { ...process.env, CALCIT_BIN: binary }, stdio: "inherit",
});
execFileSync(process.execPath, ["scripts/run-core-tests.mjs", "--snapshot", "tests/fixtures/def-value-schema.cirru",
  "--tag", "static-write", "--backend", "native,js"], {
  env: { ...process.env, CALCIT_BIN: binary }, stdio: "inherit",
});
const dynConstruction = spawnSync(binary, ["tests/fixtures/def-value-schema.cirru", "--init-fn", "app.dynamic-construction/checked-pairs", "--reload-fn", "app.dynamic-construction/checked-pairs", "--check-only"], { encoding: "utf8" });
assert.notEqual(dynConstruction.status, 0, "dynamic `%{}` prototype construction must be rejected in user code");
assert.match(`${dynConstruction.stdout}\n${dynConstruction.stderr}`, /E_LEGACY_DYNAMIC_STYLE/);
const nativeTrace = execFileSync(binary, ["calcit/test-wasm.cirru", "test", "--tag", "struct-field-order", "--require-match"], { encoding: "utf8" });
assert.deepEqual(nativeTrace.split(/\r?\n/).filter(line => line.startsWith("struct-order-")),
  ["struct-order-y", "struct-order-x", "struct-order-x", "struct-order-y"]);
const nativeFailure = execFileSync(binary, ["calcit/test-wasm.cirru", "test", "--tag", "struct-field-failure", "--require-match"], { encoding: "utf8" });
assert.deepEqual(nativeFailure.split(/\r?\n/).filter(line => line.startsWith("struct-failure-")), ["struct-failure-y"]);
execFileSync(binary, ["calcit/test-struct.cirru", "test", "--tag", "struct-shape", "--require-match"], { stdio: "pipe" });
const typeQuery = JSON.parse(execFileSync(binary, ["calcit/test-wasm.cirru", "query", "type", "test-wasm.main/Point", "--format", "json"], { encoding: "utf8" }));
const fieldMethod = typeQuery.data.methods.find((method) => method.name === ".contains-field?");
assert.equal(fieldMethod?.status, "proven", "Agent method discovery must prove the Struct field contract");
assert.deepEqual(fieldMethod.parameter_types, ["tag"]);
assert.equal(fieldMethod.return_type, "bool");
const invalid = "defstruct Point (:x Number)\nlet ((point (Point :x 1))) (point .contains-field? |x)";
const mismatch = spawnSync(binary, ["crates/calcit-core/cirru/calcit-core.cirru", "eval", invalid], { encoding: "utf8" });
assert.notEqual(mismatch.status, 0, "String field names must fail strict type checking");
assert.match(mismatch.stderr, /E_METHOD_ARG_TYPE_MISMATCH/);

// Linux `/tmp` makes the CLI warn about a snapshot in a global temporary directory.
const scratchRoot = resolve("target/tmp");
await mkdir(scratchRoot, { recursive: true });
const output = await mkdtemp(join(scratchRoot, "calcit-struct-field-js-"));
try {
  const writeFixture = "tests/fixtures/def-value-schema.cirru";
  const writeSource = await readFile(writeFixture);
  for (const name of ["checked-assoc", "checked-with", "write-generic", "write-function", "write-ref",
    "write-generic-string", "write-function-string", "write-function-with",
    "write-generic-core", "write-function-core", "write-function-core-string"]) {
    const proof = JSON.parse(execFileSync(binary, [writeFixture, "fix", "--ns", "app.dynamic-write", "--def", name,
      "--rule", "callable-contract-proof-v1", "--format", "json"], { encoding: "utf8", stdio: "pipe" }));
    assert.deepEqual(proof.diagnostics, [], `${name}: static or checked runtime evidence must suffice`);
  }
  assert.deepEqual(await readFile(writeFixture), writeSource);
  const writeNegative = join(output, "unproven-struct-writes.cirru");
  await copyFile(writeFixture, writeNegative);
  const writeOperations = ["assoc", ".assoc"].flatMap((call, index) => [
    ["edit", "def", `app.dynamic-write/erased-static-${index}`, "--input-format", "cirru", "--code",
      `quote $ defn erased-static-${index} (box value)\n  ${call} box :apply value`],
    ["edit", "schema", `app.dynamic-write/erased-static-${index}`, "--input-format", "cirru", "--code",
      "quote $ Fn app.dynamic-write/FunctionBox Dynamic (-> app.dynamic-write/FunctionBox)"],
  ]);
  const writeMutation = [writeNegative, "edit", "transaction", "--code", JSON.stringify(writeOperations), "--format", "json"];
  const writePreview = JSON.parse(execFileSync(binary, [...writeMutation, "--dry-run"], { encoding: "utf8", stdio: "pipe" }));
  execFileSync(binary, [...writeMutation, "--expect-revision", writePreview.scoped_revision], { stdio: "pipe" });
  const negativeSource = await readFile(writeNegative);
  for (const name of ["checked-assoc-at", "checked-with-at", "erased-static-0", "erased-static-1"]) {
    const proof = spawnSync(binary, [writeNegative, "fix", "--ns", "app.dynamic-write", "--def", name,
      "--rule", "callable-contract-proof-v1", "--format", "json"], { encoding: "utf8" });
    assert.ifError(proof.error);
    assert.equal(proof.status, 1, `${name}: indexed lowering must not hide missing source evidence\n${proof.stdout}\n${proof.stderr}`);
    if (name === "erased-static-0" && proof.stdout.trim() === "") {
      // `calcit.core/assoc` now rejects unproven Dynamic writes to callable struct fields during preprocessing.
      assert.match(proof.stderr, /E_ERASED_GENERIC_RELATION/, `${name}: expected preprocess rejection\n${proof.stderr}`);
    } else {
      assert.notEqual(proof.stdout.trim(), "", `${name}: rejection must include its structured diagnostic\n${proof.stderr}`);
      assert.ok(JSON.parse(proof.stdout).diagnostics.some(diagnostic => diagnostic.code === "E_CALL_ARGUMENT_UNPROVEN"), name);
    }
  }
  assert.deepEqual(await readFile(writeNegative), negativeSource);
  await symlink(resolve("node_modules"), join(output, "node_modules"), "dir");
  execFileSync(binary, ["--emit-path", output, "calcit/test-wasm.cirru", "js"], { stdio: "pipe" });
  const compiled = await import(pathToFileURL(join(output, "test-wasm.main.mjs")).href);
  const trace = [];
  const originalLog = console.log;
  try {
    console.log = (...values) => trace.push(values.join(" "));
    assert.equal(compiled.test_struct_field_order(), 1);
    assert.equal(compiled.test_struct_field_order_forward(), 1);
    assert.deepEqual(trace, ["struct-order-y", "struct-order-x", "struct-order-x", "struct-order-y"]);
    trace.length = 0;
    assert.throws(() => compiled.test_struct_field_order_failure(0));
    assert.deepEqual(trace, ["struct-failure-y"]);
  } finally {
    console.log = originalLog;
  }
  assert.equal(compiled.test_struct_contains_field(), 1, "generated JS must preserve the Tag field predicate");
  const shapeOutput = join(output, "struct-shape");
  const dynamicShapeRejected = spawnSync(binary, ["tests/fixtures/def-value-schema.cirru",
    "--init-fn", "app.dynamic-construction/checked-pairs",
    "--reload-fn", "app.dynamic-construction/checked-pairs",
    "--emit-path", shapeOutput, "js"], { encoding: "utf8" });
  assert.notEqual(dynamicShapeRejected.status, 0,
    "Typed Core JS must reject dynamic `%{}` struct prototype constructors");
  assert.match(dynamicShapeRejected.stderr, /E_LEGACY_DYNAMIC_STYLE/);
  assert.equal(compiled.test_struct_nominal_equality(), 1, "generated JS must preserve definition identity and structural equality");
  assert.equal(compiled.test_struct_hash(), 1, "equal nested Struct values must have equal hashes");
  assert.equal(compiled.test_struct_map_key(), 1, "Map keys must preserve nominal Struct identity");
  assert.equal(compiled.test_struct_container_hash(), 1, "hashing must recurse through containers of nominal values");
  assert.equal(compiled.test_struct_layout_identity(), 1, "same-named definitions must retain their own field layout");
  assert.equal(compiled.test_struct_edn_identity(), 1, "typed EDN decoding must restore the requested definition identity");

  // Replay the actual attached expressions, including normal method calls,
  // imported schema aliases, two Db types and unrelated open history payloads.
  const appliedFixture = "tests/fixtures/applied-struct-evidence.cirru";
  execFileSync(binary, [appliedFixture, "--check-only", "--all-defs"], { stdio: "pipe" });
  execFileSync(process.execPath, ["scripts/run-core-tests.mjs", "--snapshot", appliedFixture,
    "--tag", "applied-struct-evidence", "--backend", "native"], {
    env: { ...process.env, CALCIT_BIN: binary }, stdio: "pipe",
  });
  execFileSync(process.execPath, ["scripts/run-core-tests.mjs", "--snapshot", appliedFixture,
    "--tag", "applied-struct-closed", "--backend", "native,js,wasm"], {
    env: { ...process.env, CALCIT_BIN: binary }, stdio: "pipe",
  });

  // Generated Typed Core JS preserves canonical qualified nominal identities,
  // while @calcit/procs host runtime helpers retain their own type-form checks.
  const writeOutput = join(output, "checked-field-write");
  execFileSync(binary, ["--emit-path", writeOutput, appliedFixture, "js"], { stdio: "pipe" });
  const procs = await import(pathToFileURL(resolve("lib/calcit.procs.mjs")).href);
  const boxes = await import(pathToFileURL(join(writeOutput, "app.checked-write.mjs")).href);
  const core = await import(pathToFileURL(join(writeOutput, "calcit.core.mjs")).href);
  const foreignEnums = await import(pathToFileURL(join(writeOutput, "app.foreign-nominal.mjs")).href);
  assert.equal(boxes.NilBox.name, "app.checked-write/NilBox");
  assert.equal(boxes.NumBox.name, "app.checked-write/NumBox");
  assert.equal(boxes.CoreNominalBox.name, "app.checked-write/CoreNominalBox");
  assert.equal(core.Option.name, "calcit.core/Option");
  assert.equal(core.Result.name, "calcit.core/Result");
  assert.equal(core.MapEntry.name, "calcit.core/MapEntry");
  assert.equal(foreignEnums.Option.name, "app.foreign-nominal/Option");
  assert.equal(foreignEnums.Result.name, "app.foreign-nominal/Result");
  const { CalcitStructDef, bind_struct_definition } = await import(pathToFileURL(resolve("lib/js-struct-def.mjs")).href);
  const { CalcitEnumValue } = await import(pathToFileURL(resolve("lib/js-enum-value.mjs")).href);
  const { CalcitStructValue } = await import(pathToFileURL(resolve("lib/js-struct-value.mjs")).href);
  const { valueMatchesTypeForm } = await import(pathToFileURL(resolve("lib/js-type-form.mjs")).href);
  const { CalcitSymbol } = await import(pathToFileURL(resolve("lib/calcit-data.mjs")).href);
  const { CalcitSliceList } = await import(pathToFileURL(resolve("lib/js-list.mjs")).href);
  const makeBox = (def, fields) =>
    procs._$n__PCT__$M_(def, ...Object.entries(fields).flatMap(([name, value]) => [procs.newTag(name), value]));
  const writeField = (box, name, value) => procs._$n_struct_$o_with(box, procs.newTag(name), value);
  const accepts = (box, name, value) => assert.doesNotThrow(() => writeField(box, name, value), `:${name} must accept ${procs.toString(value, true)}`);
  const rejects = (box, name, value) => assert.throws(() => writeField(box, name, value), /expects type/, `:${name} must reject ${procs.toString(value, true)}`);
  const typeForm = (name, ...inner) => new CalcitSliceList([new CalcitSymbol("::"), new CalcitSymbol(name), ...inner]);
  const nilBoxDef = new CalcitStructDef(procs.newTag("NilBox"), [procs.newTag("none"), procs.newTag("host")],
    [new CalcitSymbol("Nil"), typeForm("JsNullish", new CalcitSymbol("Number"))], [], "app.checked-write/NilBox");
  const nilBox = makeBox(nilBoxDef, { none: null, host: null });
  assert.throws(() => makeBox(nilBox, { none: null, host: null }), /StructDef/);
  assert.throws(() => procs._$n_struct_$o_from_map(nilBoxDef, nilBox), /requires a Map/);
  accepts(nilBox, "none", null);
  rejects(nilBox, "none", undefined);
  accepts(nilBox, "host", null);
  accepts(nilBox, "host", undefined);
  accepts(nilBox, "host", 2);
  rejects(nilBox, "host", "2");

  const numBoxDef = new CalcitStructDef(procs.newTag("NumBox"),
    [procs.newTag("small"), procs.newTag("tiny"), procs.newTag("wide"), procs.newTag("single")],
    [new CalcitSymbol("Int8"), new CalcitSymbol("Int8"), new CalcitSymbol("UInt16"), new CalcitSymbol("Float32")],
    [], "app.checked-write/NumBox");
  const numBox = makeBox(numBoxDef, { small: 1, tiny: 1, wide: 1, single: 0.5 });
  accepts(numBox, "small", -128);
  rejects(numBox, "small", 300);
  rejects(numBox, "small", 1.5);
  rejects(numBox, "small", "1");
  accepts(numBox, "tiny", 127);
  rejects(numBox, "tiny", 128);
  accepts(numBox, "wide", 65535);
  rejects(numBox, "wide", -1);
  accepts(numBox, "single", 0.25);
  rejects(numBox, "single", 0.1);

  const callableForm = typeForm("Fn", new CalcitSliceList([]));
  {
    const form = typeForm("JsNullish", callableForm);
    const definition = new CalcitStructDef(procs.newTag("JsNullish"), [procs.newTag("value")], [form]);
    const value = makeBox(definition, { value: null });
    for (const update of [procs._$n_struct_$o_assoc, procs._$n_struct_$o_with]) {
      assert.equal(update(value, procs.newTag("value"), null).values[0], null);
      assert.equal(update(value, procs.newTag("value"), undefined).values[0], undefined);
      assert.throws(() => update(value, procs.newTag("value"), x => x), /expects type/);
    }
  }
  const validators = [value => typeof value === "string", value => typeof value === "number"];
  const ordered = new CalcitStructDef(procs.newTag("Ordered"), [procs.newTag("z"), procs.newTag("a")],
    [new CalcitSymbol("String"), new CalcitSymbol("Number")], [], "test/Ordered", validators);
  for (const definition of [ordered, ordered.withImpls([])]) {
    const value = makeBox(definition, { a: 1, z: "z" });
    accepts(value, "a", 2);
    rejects(value, "a", "wrong");
    accepts(value.withImpls([]), "z", "next");
    rejects(value.withImpls([]), "z", 3);
  }
  const enumEntry = (tag, ...payload) => new CalcitSliceList([procs.newTag(tag), ...payload]);
  const coreOptionDef = bind_struct_definition(
    procs.defenum(procs.newTag("Option"), enumEntry("none"), enumEntry("some", new CalcitSymbol("T"))),
    "calcit.core/Option",
  );
  const coreResultDef = bind_struct_definition(
    procs.defenum(procs.newTag("Result"), enumEntry("err", new CalcitSymbol("E")), enumEntry("ok", new CalcitSymbol("T"))),
    "calcit.core/Result",
  );
  const foreignEnumOptionDef = bind_struct_definition(
    procs.defenum(procs.newTag("Option"), enumEntry("none"), enumEntry("some", new CalcitSymbol("Number"))),
    "app.foreign-nominal/Option",
  );
  const foreignEnumResultDef = bind_struct_definition(
    procs.defenum(procs.newTag("Result"), enumEntry("err", new CalcitSymbol("String")), enumEntry("ok", new CalcitSymbol("Number"))),
    "app.foreign-nominal/Result",
  );
  const isCoreEnum = (ref) => (value) =>
    value instanceof CalcitEnumValue && value.enumPrototype?.prototype?.structRef?.definitionRef === ref;
  const coreNominalBoxDef = new CalcitStructDef(procs.newTag("CoreNominalBox"),
    [procs.newTag("maybe"), procs.newTag("outcome"), procs.newTag("qualified")],
    [typeForm("Option", new CalcitSymbol("Number")), typeForm("Result", new CalcitSymbol("Number"), new CalcitSymbol("String")), typeForm("calcit.core/Option", new CalcitSymbol("Number"))],
    [], "app.checked-write/CoreNominalBox",
    [isCoreEnum("calcit.core/Option"), isCoreEnum("calcit.core/Result"), isCoreEnum("calcit.core/Option")]);
  const foreignOptionDef = new CalcitStructDef(procs.newTag("Option"), [], [], [], "foreign.schema/Option");
  const foreignOption = new CalcitStructValue(procs.newTag("Option"), [], [], foreignOptionDef);
  const variant = (def, tag, ...payload) => procs._PCT__$o__$o_(def, procs.newTag(tag), ...payload);
  const none = variant(coreOptionDef, "none");
  const nominalBox = makeBox(coreNominalBoxDef, { maybe: none, qualified: none, outcome: variant(coreResultDef, "ok", 1) });
  accepts(nominalBox, "maybe", variant(coreOptionDef, "some", 2));
  rejects(nominalBox, "maybe", 2);
  rejects(nominalBox, "maybe", null);
  rejects(nominalBox, "maybe", variant(coreResultDef, "ok", 2));
  accepts(nominalBox, "qualified", variant(coreOptionDef, "some", 3));
  rejects(nominalBox, "qualified", 3);
  rejects(nominalBox, "maybe", foreignOption);
  rejects(nominalBox, "qualified", foreignOption);
  rejects(nominalBox, "maybe", variant(foreignEnumOptionDef, "some", 2));
  rejects(nominalBox, "qualified", variant(foreignEnumOptionDef, "some", 3));
  rejects(nominalBox, "outcome", variant(foreignEnumResultDef, "ok", 1));
  const coreOptionAlias = bind_struct_definition(coreOptionDef, "app.foreign-nominal/OptionAlias");
  assert.equal(coreOptionAlias, coreOptionDef, "alias binding must preserve the original Enum identity");
  accepts(nominalBox, "maybe", variant(coreOptionAlias, "some", 4));
  assert.equal(coreOptionDef.withImpls([]).prototype.structRef.definitionRef, "calcit.core/Option");
  assert.equal(foreignEnumOptionDef.withImpls([]).prototype.structRef.definitionRef, "app.foreign-nominal/Option");
  rejects(nominalBox, "qualified", variant(foreignEnumOptionDef.withImpls([]), "some", 5));
  const coreMapEntryDef = new CalcitStructDef(procs.newTag("MapEntry"), [procs.newTag("key"), procs.newTag("value")],
    [new CalcitSymbol("K"), new CalcitSymbol("V")], [], "calcit.core/MapEntry");
  const mapEntry = makeBox(coreMapEntryDef, { key: procs.newTag("key"), value: 1 });
  assert.equal(valueMatchesTypeForm(mapEntry, new CalcitSymbol("calcit.core/MapEntry")), true);
  assert.equal(valueMatchesTypeForm(mapEntry, new CalcitSymbol("MapEntry")), true);
  const foreignEntryDef = new CalcitStructDef(procs.newTag("MapEntry"), [], [], [], "foreign.schema/MapEntry");
  const foreignEntry = new CalcitStructValue(procs.newTag("MapEntry"), [], [], foreignEntryDef);
  assert.equal(valueMatchesTypeForm(foreignEntry, new CalcitSymbol("calcit.core/MapEntry")), false);
  assert.equal(valueMatchesTypeForm(foreignEntry, new CalcitSymbol("MapEntry")), false);
  accepts(nominalBox, "outcome", variant(coreResultDef, "err", "failed"));
  rejects(nominalBox, "outcome", "failed");

  const snapshot = join(output, "applied-struct-negative.cirru");
  const a = "model/ReelLike :base (data/DbA :value 1) :db (data/DbA :value 2) :records ([]) :merged? false";
  const b = "model/ReelLike :base (data/DbB :value |one) :db (data/DbB :value |two) :records ([]) :merged? false";
  const failures = [
    ["mixed-db", "model/ReelLike :base (data/DbA :value 1) :db (data/DbB :value |two) :records ([]) :merged? false"],
    ["wrong-updater", `model/step (${a}) append-b`],
    ["wrong-concrete-argument", `read-a $ ${b}`],
    ["wrong-local-alias", `let ((alias (${b}))) (read-a alias)`],
    ["wrong-nested-field", `read-nested-a $ model/OuterLike :reel $ ${b}`],
    ["wrong-method-update", `.assoc (${a}) :db $ data/DbB :value |wrong`],
    ["borrowed-return", b, ":: 'model/ReelLike 'data/DbA"],
    ["bare-cannot-prove-applied", "read-a reel", "'Number", "'model/ReelLike", a],
    ["open-cannot-prove-applied", "read-a reel", "'Number", "(:: 'model/ReelLike 'Dynamic)", a],
    ["unbound-cannot-prove-applied", "read-a reel", "'Number", "(:: 'model/ReelLike 'Db)", a, "'Db"],
    ["borrowed-generic-return", "reel", "(:: 'model/ReelLike 'Other)", "(:: 'model/ReelLike 'Db)", a, "'Db 'Other"],
    ["borrowed-generic-concrete-return", b, "(:: 'model/ReelLike 'Db)", "(:: 'model/ReelLike 'Db)", a, "'Db"],
  ];
  for (const [name, expression, returned = "'Unit", input, argument, generic] of failures) {
    await copyFile(appliedFixture, snapshot);
    const body = `quote $ defn invalid! (${input ? "reel" : ""})\n  ${expression}${returned === "'Unit" ? "\n  , &unit" : ""}`;
    const operations = [
      ["edit", "def", "app.applied-reader/invalid!", "--input-format", "cirru", "--code", body],
      ["edit", "schema", "app.applied-reader/invalid!", "--input-format", "cirru", "--code",
        `quote $ :: 'Fn $ {} (:args $ []${input ? ` ${input}` : ""}) (:return ${returned})${generic ? ` (:generics $ [] ${generic})` : ""}`],
      ["edit", "def", "app.applied-reader/main!", "--input-format", "cirru", "--code",
        `quote $ defn main! ()\n  invalid!${input ? ` $ ${argument}` : ""}\n  , &unit`],
      ["edit", "schema", "app.applied-reader/main!", "--input-format", "cirru", "--code",
        "quote $ Fn (-> Unit)"],
      ["config", "set", "init-fn", "app.applied-reader/main!"],
      ["config", "set", "reload-fn", "app.applied-reader/main!"],
    ];
    // This Node host consumes JSON explicitly; source remains quoted Cirru.
    const mutation = [snapshot, "edit", "transaction", "--code", JSON.stringify(operations), "--format", "json"];
    const before = await readFile(snapshot);
    const preview = JSON.parse(execFileSync(binary, [...mutation, "--dry-run"], { encoding: "utf8" }));
    assert.deepEqual(await readFile(snapshot), before);
    assert.match(preview.original_revision, /^md5:/);
    execFileSync(binary, [...mutation, "--expect-revision", preview.original_revision], { stdio: "pipe" });
    const original = await readFile(snapshot);
    const modes = name.startsWith("borrowed-generic-")
      ? [["fix", "--workflow", "strict", "--verify", "--format", "json"]]
      : [["--check-only"], ["js"]];
    for (const mode of modes) {
      const destination = join(output, name);
      const result = spawnSync(binary, ["--emit-path", destination, snapshot, ...mode], { encoding: "utf8" });
      assert.ifError(result.error);
      assert.equal(result.signal, null);
      assert.equal(result.status, 1, `${name} ${mode}\n${result.stdout}\n${result.stderr}`);
      let diagnostics = `${result.stdout}\n${result.stderr}`;
      if (mode[0] === "fix") {
        const report = JSON.parse(result.stdout);
        assert.ok(report.diagnostics.some(diagnostic => diagnostic.definition === "app.applied-reader/invalid!"
          && diagnostic.code === "E_ERASED_GENERIC_RELATION"), diagnostics);
      }
      if (mode[0] === "js" && result.stderr.includes("codegen blocked")) {
        assert.deepEqual(await readdir(destination), ["calcit.build-errors.mjs"]);
        diagnostics += await readFile(join(destination, "calcit.build-errors.mjs"), "utf8");
      }
      const expectedDiagnostic = name === "wrong-method-update"
        ? /struct update field `:db` expects type/
        : name === "borrowed-return"
          ? /E_FN_RETURN_TYPE_MISMATCH/
          : name.startsWith("borrowed-generic-")
            ? /E_ERASED_GENERIC_RELATION/
            : name === "open-cannot-prove-applied"
              ? /E_DYNAMIC_NOMINAL_ARGUMENT/
              : /E_FN_ARG_TYPE_MISMATCH/;
      assert.match(diagnostics, expectedDiagnostic, `${name} ${mode}`);
      assert.deepEqual(await readFile(snapshot), original);
    }
  }
  console.log("Applied Struct evidence: all-defs entry checking, 4 native/JS attached tests, JS runtime field-write checks, 1 shared WASM test, 10 native/JS strict rejections and 2 rigid generic return audits.");
} finally {
  await rm(output, { recursive: true, force: true });
}
