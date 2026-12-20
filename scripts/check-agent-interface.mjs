import { spawnSync } from "node:child_process";
import { copyFileSync, mkdirSync, mkdtempSync, readFileSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { pathToFileURL } from "node:url";
import assert from "node:assert/strict";

const binary = process.env.CALCIT_AGENT_BIN ?? process.env.CALCIT_AGENT_CR ?? process.env.CALCIT_BIN ?? "./target/debug/calcit";

const scenarios = [
  {
    name: "semantic reference query for struct field",
    args: ["calcit/test-types.cirru", "query", "refs", "test-types.main/GreetPerson:name", "--format", "json"],
    check(result) {
      assert.equal(result.schema_version, 1);
      assert.equal(result.command, "query.refs");
      assert.match(result.revision, /^md5:/);
      assert.equal(result.data.target.canonical, "test-types.main/GreetPerson:name");
      assert.equal(result.data.target.target_kind, "struct-field");
      assert.equal(result.data.target.member, ":name");
      assert.ok(result.data.total >= 1);
      assert.ok(result.data.items.some(item => item.id === "test-types.main/GreetPersonImpl" && item.kind === "field-access"));
    },
  },
  {
    name: "namespace definition enumeration with signatures",
    args: ["calcit/test-types.cirru", "query", "defs", "test-types.main", "--signatures", "--format", "json"],
    check(result) {
      assert.equal(result.command, "query.defs");
      assert.match(result.revision, /^md5:/);
      const { definitions, count, definition_count, filters } = result.data;
      assert.equal(count, definition_count);
      assert.equal(count, definitions.length);
      assert.deepEqual(filters, { tag: null, signatures: true });
      const names = definitions.map(item => item.name);
      assert.deepEqual(names, [...names].sort());
      assert.match(definitions.find(item => item.name === "add-numbers").signature, /^Fn .*Number/);
    },
  },
  {
    name: "complete definition metadata",
    args: ["calcit/test.cirru", "query", "def", "app.main/main!", "--raw", "--format", "json"],
    check(result) {
      if (result.schema_version !== 1 || result.command !== "query.def" || result.data.id !== "app.main/main!") {
        throw new Error("unexpected query.def envelope");
      }
      if (!Array.isArray(result.data.code) || result.data.ffi !== null || result.data.ffi_edn !== null || !result.revision.startsWith("md5:")) {
        throw new Error("query.def lost code, absent metadata, or revision");
      }
    },
  },
  {
    name: "targeted tree show --expanded macro inspection",
    args: ["calcit/test-macro.cirru", "tree", "show", "test-macro.main/test-thread-macros", "--path", "@5.2", "--expanded", "--format", "json"],
    check(result) {
      assert.equal(result.schema_version, 1);
      assert.equal(result.command, "tree.show");
      assert.equal(result.path, "@5.2");
      assert.equal(result.changed, true);
      assert.ok(result.expansion_steps >= 1);
      assert.ok(result.macros_applied.includes("calcit.core/->%"));
      assert.equal(result.source[0], "->%");
      assert.equal(result.expanded[0], "&let");
    },
  },
  {
    name: "query def --expanded macro inspection",
    args: ["calcit/test-macro.cirru", "query", "def", "test-macro.main/test-thread-macros", "--expanded", "--format", "json"],
    check(result) {
      assert.equal(result.schema_version, 1);
      assert.equal(result.command, "query.def");
      assert.equal(result.data.expansion_changed, true);
      assert.ok(result.data.expansion_steps >= 1);
      assert.ok(Array.isArray(result.data.expanded_code));
      assert.ok(result.data.macros_applied.includes("calcit.core/->%"));
    },
  },
  {
    name: "builtin definition metadata",
    args: ["calcit/test.cirru", "query", "def", "calcit.core/to-js-data", "--format", "json"],
    check(result) {
      if (result.command !== "query.def" || !result.data.builtin || result.data.code !== null || result.data.ffi !== null) {
        throw new Error("query.def lost builtin metadata contract");
      }
      if (!result.data.tags.includes("js-ffi")) {
        throw new Error("query.def lost special-builtin semantic tags");
      }
    },
  },
  {
    name: "Option helper context recommends receiver method",
    args: ["crates/calcit-core/cirru/calcit-core.cirru", "query", "context", "calcit.core/option:some?", "--format", "json"],
    check(result) {
      assert.equal(result.data.id, "calcit.core/option:some?");
      assert.match(result.data.doc, /\.some\?/);
      assert.equal(result.data.examples.items[0]?.cirru, "assert= true $\n  Some 1\n  , .some?");
    },
  },
  ...["def", "schema", "context"].map(command => ({
    name: `to-calcit-data ${command} preserves the optional Bool contract`,
    args: ["crates/calcit-core/cirru/calcit-core.cirru", "query", command, "calcit.core/to-calcit-data", "--format", "json"],
    check(result) {
      assert.deepEqual(result.data.runtime_arity, { min: 1, max: 2 });
      const schema = JSON.stringify(result.data.schema ?? result.data.canonical_schema);
      assert.ok(schema.includes("Dynamic") && schema.includes("Bool"), schema);
      assert.doesNotMatch(schema, /Optional|JsNullish/, "omission must not widen the Bool value type");
      if (command !== "schema") {
        assert.match(result.data.doc, /defaults to false/);
        assert.match(result.data.doc, /true.*String/);
      }
    },
  })),
  ...["def", "context"].map(command => ({
    name: `read-dir ${command} preserves Proc omission evidence`,
    args: ["crates/calcit-core/cirru/calcit-core.cirru", "query", command, "calcit.core/read-dir", "--format", "json"],
    check(result) {
      assert.deepEqual(result.data.runtime_arity, { min: 1, max: 2 });
      assert.equal(result.data.id, "calcit.core/read-dir");
    },
  })),
  ...["def", "schema", "context"].map(command => ({
    name: `struct name ${command} requires a Struct value and returns a Tag`,
    args: ["calcit/test.cirru", "query", command, "calcit.core/&struct:get-name", "--format", "json"],
    check(result) {
      assert.equal(result.data.id, "calcit.core/&struct:get-name");
      if (command === "def") {
        const fields = new Map(result.data.schema.slice(1));
        assert.deepEqual(fields.get(":args"), ["[]", "'Struct"]);
        assert.equal(fields.get(":return"), "'Tag");
      } else {
        const schema = result.data.schema ?? result.data.canonical_schema;
        assert.match(schema, /^Fn Struct \$ -> Tag$/);
      }
    },
  })),
  {
    name: "non-nil predicate context distinguishes Option variants",
    args: ["crates/calcit-core/cirru/calcit-core.cirru", "query", "context", "calcit.core/non-nil?", "--format", "json"],
    check(result) {
      assert.equal(result.data.id, "calcit.core/non-nil?");
      assert.match(result.data.doc, /Option variant/);
      assert.equal(result.data.schema, "Fn T (-> Bool) (:generics T)");
      assert.equal(result.data.examples.items[0]?.cirru, "assert= true $ non-nil? 0");
    },
  },
  {
    name: "Result helper context recommends receiver method",
    args: ["crates/calcit-core/cirru/calcit-core.cirru", "query", "context", "calcit.core/result:ok?", "--format", "json"],
    check(result) {
      assert.equal(result.data.id, "calcit.core/result:ok?");
      assert.match(result.data.doc, /\.ok\?/);
      assert.equal(result.data.examples.items[0]?.cirru, "assert= true $\n  Result :ok 1\n  , .ok?");
    },
  },
  ...[
    ["option:and-then", "Option", ".and-then", 1],
    ["option:fold", "Option", ".fold", 2],
    ["option:ok-or", "Option", ".ok-or", 1],
    ["option:ok-or-else", "Option", ".ok-or-else", 1],
    ["option:or-else", "Option", ".or-else", 1],
    ["option:unwrap", "Option", ".unwrap", 1],
    ["option:unwrap-or", "Option", ".unwrap-or", 1],
    ["option:unwrap-or-else", "Option", ".unwrap-or-else", 1],
    ["result:and-then", "Result", ".and-then", 1],
    ["result:err", "Result", ".err", 1],
    ["result:map-err", "Result", ".map-err", 1],
    ["result:ok", "Result", ".ok", 1],
    ["result:or-else", "Result", ".or-else", 1],
    ["result:unwrap", "Result", ".unwrap", 1],
    ["result:unwrap-or", "Result", ".unwrap-or", 1],
    ["result:unwrap-or-else", "Result", ".unwrap-or-else", 1],
  ].map(([helper, constructor, method, count]) => ({
    name: `${helper} examples use nominal constructors and receiver methods`,
    args: ["crates/calcit-core/cirru/calcit-core.cirru", "query", "context", `calcit.core/${helper}`, "--format", "json"],
    check(result) {
      assert.equal(result.data.id, `calcit.core/${helper}`);
      assert.equal(result.data.examples.total, count);
      assert.equal(result.data.examples.items.length, count);
      for (const example of result.data.examples.items) {
        // Option examples use the 0.41 short constructors `Some` / `None` (#2683).
        assert.match(example.cirru, constructor === "Option" ? /\b(?:Some|None)\b|Option :/ : new RegExp(`${constructor} :`));
        assert.ok(example.cirru.includes(method));
        assert.doesNotMatch(example.cirru, /%(?:some|none|ok|err)\b/);
        assert.ok(!example.cirru.includes(helper), "the implementation helper is not the recommended call form");
      }
    },
  })),
  {
    name: "module-owned JS FFI definition provenance",
    args: ["calcit/js-ffi-consumer.cirru", "query", "def", "app.main/base-name", "--format", "json"],
    check(result) {
      const ffi = result.data.js_ffi;
      assert.equal(ffi?.target, "node");
      assert.equal(ffi?.owner_module, "app");
      assert.equal(ffi?.source_kind, "file");
      assert.equal(ffi?.source_file, "js-ffi-assets/base-name.js");
      assert.equal(ffi?.modules.path, "node:path");
      assert.match(ffi.module_root, /js-ffi-module$/);
    },
  },
  {
    name: "module-owned JS FFI context provenance",
    args: ["calcit/js-ffi-consumer.cirru", "query", "context", "app.main/plus-one", "--format", "json"],
    check(result) {
      assert.equal(result.data.js_ffi?.source_kind, "inline");
      assert.equal(result.data.js_ffi?.owner_module, "app");
      assert.ok(result.next.includes("calcit query def app.main/plus-one"));
    },
  },
  {
    name: "typed FFI Interface IR",
    args: ["calcit/test.cirru", "ffi", "export", "--format", "json"],
    check(result) {
      if (result.schema_version !== 1 || result.command !== "ffi.export") {
        throw new Error("unexpected ffi.export envelope");
      }
      if (!result.interface_schema?.endsWith("ffi-interface-ir-v4.schema.json")) {
        throw new Error("ffi.export did not identify its Interface IR schema");
      }
      if (result.data.interface.version !== 4 || !Array.isArray(result.data.interface.declarations) || !result.revision.startsWith("md5:")) {
        throw new Error("ffi.export lost its versioned deterministic interface");
      }
      if (!Array.isArray(result.data.interface.definitions) || !Array.isArray(result.diagnostics)) {
        throw new Error("ffi.export omitted inventory or diagnostics");
      }
    },
  },
  {
    name: "static type methods",
    args: ["calcit/test.cirru", "query", "type", ":number", "--format", "json"],
    check(result) {
      if (result.schema_version !== 1 || result.command !== "query.type") {
        throw new Error("unexpected query.type envelope");
      }
      if (!result.data.methods.some((method) => method.name === ".ceil")) {
        throw new Error("query.type did not expose .ceil");
      }
    },
  },
  ...["Number", "Dynamic"].map(payload => ({
    name: `Option ${payload} map retains implementation callback evidence`,
    args: ["crates/calcit-core/cirru/calcit-core.cirru", "query", "type", `:: 'Option '${payload}`, "--format", "json"],
    check(result) {
      const method = result.data.methods.find(method => method.name === ".map");
      assert.equal(method.status, payload === "Number" ? "proven" : "open");
      assert.deepEqual(method.generics, ["U"]);
      assert.equal(method.definition, "calcit.core/option:map");
      assert.equal(method.return_type, "type calcit.core/Option<'U>");
      if (payload === "Number") {
        assert.deepEqual(method.call_types.returns, ["::", "'calcit.core/Option", "'U"]);
        assert.equal(method.call_types.parameters[0][1], "'Fn");
      } else {
        assert.equal(method.call_types, undefined);
      }
    },
  })),
  {
    name: "checked Result map declares its unbound output variable",
    args: ["crates/calcit-core/cirru/calcit-core.cirru", "query", "type", ":: 'Result 'Number 'String", "--format", "json"],
    check(result) {
      const method = result.data.methods.find(method => method.name === ".map");
      assert.equal(method.status, "proven");
      assert.deepEqual(method.generics, ["ResultMapOutput"]);
      assert.deepEqual(method.call_types.returns, ["::", "'calcit.core/Result", "'ResultMapOutput", "'String"]);
    },
  },
  {
    name: "ordinary trait query includes required methods with their source origin",
    args: ["calcit/test-traits.cirru", "query", "type", "test-traits.main/Greeting", "--format", "json"],
    check(result) {
      assert.equal(result.data.resolved_from, "source trait definition");
      assert.deepEqual(result.data.methods.map(method => method.name), [".greeting", ".label"]);
      const method = result.data.methods.find(method => method.name === ".label");
      assert.equal(method.origin, "test-traits.main/Labeled");
      assert.equal(method.definition, "test-traits.main/Labeled");
      assert.equal(method.status, "proven");
      assert.deepEqual(method.parameter_types, []);
      assert.equal(method.return_type, "string");
    },
  },
  {
    name: "external trait query includes inherited methods but not fields",
    args: ["calcit/js-ffi-consumer.cirru", "query", "type", "app.main/TallyHost", "--format", "json"],
    check(result) {
      assert.deepEqual(result.data.methods.map(method => method.name), [".add!"]);
      const method = result.data.methods[0];
      assert.equal(method.origin, "app.main/CounterHost");
      assert.equal(method.definition, "app.main/CounterHost");
      assert.equal(method.status, "proven");
      assert.deepEqual(method.parameter_types, ["number"]);
      assert.equal(method.return_type, "number");
    },
  },
  {
    name: "FsPath write method leads to a safe canonical example",
    args: ["calcit/test.cirru", "query", "type", "calcit.core/FsPath", "--format", "json"],
    check(result) {
      const write = result.data.methods.find((method) => method.name === ".write-text!");
      assert.equal(write?.status, "proven");
      assert.equal(result.data.methods.find((method) => method.name === ".write-text"), undefined);
      assert.equal(write?.definition, "calcit.core/fs-path:write-text");
      assert.deepEqual(write?.parameter_types, ["string"]);
      assert.equal(write?.return_type, "type Result<unit, string>");
    },
  },
  {
    name: "FsPath write definition example uses the preferred method",
    args: ["crates/calcit-core/cirru/calcit-core.cirru", "query", "context", "calcit.core/fs-path:write-text", "--format", "json"],
    check(result) {
      assert.equal(result.data.examples.total, 1);
      assert.match(result.data.examples.items[0]?.cirru, /\.write-text!/);
      assert.match(result.data.examples.items[0]?.cirru, /\.err\?/);
    },
  },
  {
    name: "list append, length, fold, intersperse, and index lookup expose proven contracts",
    args: ["calcit/test.cirru", "query", "type", ":: 'List 'Number", "--format", "json"],
    check(result) {
      const append = result.data.methods.find((method) => method.name === ".append");
      assert.equal(append?.status, "proven");
      assert.deepEqual(append.parameter_types, ["number"]);
      assert.equal(append.return_type, "list<number>");
      const len = result.data.methods.find((method) => method.name === ".len");
      assert.equal(len?.status, "proven");
      assert.equal(len.return_type, "number");
      const fold = result.data.methods.find((method) => method.name === ".fold");
      for (const retired of [".reduce", ".bind", ".join-str", ".nth"]) {
        assert.ok(!result.data.methods.some((method) => method.name === retired), `${retired} was retired from List`);
      }
      assert.equal(fold?.status, "proven");
      assert.equal(fold?.definition, "calcit.core/fold");
      assert.equal(fold.call_types.parameters[0], "'U");
      assert.deepEqual(fold.call_types.parameters[1].slice(0, 2), ["::", "'Fn"]);
      assert.equal(fold.call_types.returns, "'U");
      const intersperse = result.data.methods.find((method) => method.name === ".intersperse");
      assert.ok(!result.data.methods.some((method) => method.name === ".join"), ".join was retired from List");
      assert.equal(intersperse?.status, "proven");
      assert.equal(intersperse?.definition, "calcit.core/intersperse");
      assert.deepEqual(intersperse?.parameter_types, ["number"]);
      assert.equal(intersperse?.return_type, "list<number>");
      const flatMap = result.data.methods.find((method) => method.name === ".flat-map");
      assert.equal(flatMap?.status, "proven");
      assert.equal(flatMap?.definition, "calcit.core/mapcat");
      assert.deepEqual(flatMap?.parameter_types, ["fn(number) -> list<'U> (:features :pass)"]);
      assert.equal(flatMap?.return_type, "list<'U>");
      const joinString = result.data.methods.find((method) => method.name === ".join-string");
      assert.equal(joinString?.status, "proven");
      assert.equal(joinString?.definition, "calcit.core/join-string");
      assert.deepEqual(joinString?.parameter_types, ["string"]);
      assert.equal(joinString?.return_type, "string");
      const get = result.data.methods.find((method) => method.name === ".get");
      assert.equal(get?.status, "proven");
      assert.equal(get?.definition, "calcit.internal/&seq-list-nth");
      assert.deepEqual(get?.parameter_types, ["number"]);
      assert.equal(get?.return_type, "type calcit.core/Option<number>");
      assert.deepEqual(get.call_types, {
        parameters: ["'Number"],
        rest: null,
        returns: ["::", "'calcit.core/Option", "'Number"],
      });
      const each = result.data.methods.find((method) => method.name === ".each");
      assert.equal(each?.status, "proven");
      assert.deepEqual(each.parameter_types, ["fn(number) -> 'R (:features :pass)"]);
      assert.equal(each.return_type, "unit");
      assert.equal(each.rest_type, null);
      assert.equal(each.definition, "calcit.internal/&iter-list-each");
    },
  },
  {
    name: "map distinct-values exposes its deduplicating Set contract",
    args: ["calcit/test.cirru", "query", "type", ":: 'Map 'Tag 'Number", "--format", "json"],
    check(result) {
      const distinctValues = result.data.methods.find((method) => method.name === ".distinct-values");
      assert.ok(!result.data.methods.some((method) => method.name === ".values"), ".values was retired from Map");
      assert.equal(distinctValues?.status, "proven");
      assert.equal(distinctValues?.definition, "calcit.core/distinct-values");
      assert.deepEqual(distinctValues?.parameter_types, []);
      assert.equal(distinctValues?.return_type, "set<number>");
    },
  },
  {
    name: "map merge and key/value predicates are exposed without retired aliases",
    args: ["calcit/test.cirru", "query", "type", ":: 'Map 'Tag 'Number", "--format", "json"],
    check(result) {
      const merge = result.data.methods.find((method) => method.name === ".merge");
      assert.equal(merge?.status, "proven");
      assert.equal(merge?.definition, "calcit.core/merge");
      for (const [preferred, definition] of [[".contains-key?", "calcit.core/&map:contains?"], [".contains-value?", "calcit.core/&map:includes?"]]) {
        assert.equal(result.data.methods.find((method) => method.name === preferred)?.definition, definition);
      }
      for (const retired of [".mappend", ".add", ".contains?", ".includes?"]) {
        assert.ok(!result.data.methods.some((method) => method.name === retired), `${retired} was retired from Map`);
      }
    },
  },
  {
    name: "set union and include replace the retired aliases",
    args: ["calcit/test.cirru", "query", "type", ":: 'Set 'Number", "--format", "json"],
    check(result) {
      const union = result.data.methods.find((method) => method.name === ".union");
      assert.equal(union?.status, "proven");
      assert.equal(union?.definition, "calcit.core/union");
      for (const preferred of [".include", ".includes?"]) {
        assert.ok(result.data.methods.some((method) => method.name === preferred), `${preferred} stays on Set`);
      }
      for (const retired of [".mappend", ".add", ".contains?"]) {
        assert.ok(!result.data.methods.some((method) => method.name === retired), `${retired} was retired from Set`);
      }
    },
  },
  {
    name: "explicit Dynamic and closed Any stay intact",
    args: ["calcit/test.cirru", "query", "type", "'Dynamic", "--format", "json"],
    check(result) {
      if (result.command !== "query.type" || result.data.canonical_type !== "Dynamic" || result.data.methods !== null) {
        throw new Error("query.type did not preserve explicit Dynamic semantics");
      }
    },
  },
  {
    name: "closed Any preserves nominal type",
    args: ["calcit/test.cirru", "query", "type", "'Any", "--format", "json"],
    check(result) {
      if (result.command !== "query.type" || result.data.canonical_type !== "Any") {
        throw new Error("query.type did not preserve closed Any");
      }
    },
  },
  {
    name: "string parsing queries preserve closed Result boundaries and omit retired open methods",
    args: ["calcit/test.cirru", "query", "type", "'String", "--format", "json"],
    check(result) {
      for (const retired of [".parse-json", ".parse-cirru-edn"]) {
        assert.ok(!result.data.methods.some(method => method.name === retired), `${retired} was retired from String`);
      }
      // Since 0.35.0 Cirru rows are `List CirruNode` (#2556), a closed result.
      const rows = result.data.methods.find(method => method.name === ".parse-cirru-list");
      assert.equal(rows?.status, "proven");
      assert.match(rows.return_type, /CirruNode/);
      assert.deepEqual(rows.parameter_types, []);
      assert.ok(rows.call_types, "proven rows must export call types");
      const closed = result.data.methods.find(method => method.name === ".parse-float");
      assert.equal(closed?.status, "proven");
      assert.deepEqual(closed.call_types.returns, ["::", "'calcit.core/Result", "'Number", "'String"]);
      assert.ok(result.data.methods.some(method => method.name === ".len"), "String keeps .len");
      assert.ok(!result.data.methods.some(method => method.name === ".count"), ".count was retired from String");
    },
  },
  {
    name: "open variadic queries retain rest annotations without call proof",
    args: ["calcit/test.cirru", "query", "type", ":: 'List 'Dynamic", "--format", "json"],
    check(result) {
      const concat = result.data.methods.find(method => method.name === ".concat");
      assert.equal(concat?.status, "open");
      assert.deepEqual(concat.parameter_types, []);
      assert.equal(concat.rest_type, "list");
      assert.equal(concat.return_type, "list");
      assert.ok(!Object.hasOwn(concat, "call_types"));
    },
  },
  {
    name: "builtin FFI context",
    args: [
      "calcit/test.cirru",
      "query",
      "context",
      "calcit.core/to-js-data",
      "--format",
      "json",
      "--budget",
      "1800",
    ],
    check(result) {
      if (result.schema_version !== 1 || result.command !== "query.context") {
        throw new Error("unexpected query.context envelope");
      }
      if (result.data.coverage !== "intentional-dynamic") {
        throw new Error("FFI context lost intentional dynamic classification");
      }
      if (result.data.examples.total !== 3 || !result.data.examples.items[2].tree) {
        throw new Error("builtin examples were not preserved as syntax trees");
      }
    },
  },
  {
    name: "project definition context",
    args: [
      "calcit/test.cirru",
      "query",
      "context",
      "app.main/main!",
      "--format",
      "json",
      "--budget",
      "1800",
    ],
    check(result) {
      if (result.data.id !== "app.main/main!") {
        throw new Error("project definition identity changed");
      }
      if (result.data.uri !== "calcit://definition/app.main/main!") {
        throw new Error("definition resource URI is missing");
      }
      if (!result.revision.startsWith("md5:") || result.data.code.root !== "code") {
        throw new Error("definition revision or Snapshot root path is missing");
      }
      if (!Array.isArray(result.data.dependencies.items) || !Array.isArray(result.data.usages.items)) {
        throw new Error("semantic relation collections are missing");
      }
    },
  },
  {
    name: "expression type evidence",
    args: [
      "calcit/test.cirru",
      "query",
      "type-at",
      "test-struct.main/sum-point",
      "--path",
      "code@3.1",
      "--format",
      "json",
    ],
    check(result) {
      if (result.schema_version !== 2 || result.command !== "query.type-at") {
        throw new Error("unexpected query.type-at envelope");
      }
      if (result.data.inferred_type !== "Number" || result.data.expected_type !== "Number") {
        throw new Error("type-at lost inferred or expected type evidence");
      }
      if (!result.data.bindings.some((binding) => binding.name === "p")) {
        throw new Error("type-at did not expose the referenced typed binding");
      }
      if (result.diagnostics.length !== 0) {
        throw new Error("type-at reported diagnostics for a valid expression");
      }
    },
  },
  {
    name: "lexical collection query keeps source generic names",
    args: ["crates/calcit-core/cirru/calcit-core.cirru", "query", "type-at", "calcit.core/interleave", "--path", "code@3.3.2", "--format", "json"],
    check(result) {
      assert.deepEqual(result.diagnostics, []);
      assert.equal(result.data.inferred_type, "List T");
      const method = result.data.static_methods.find(item => item.name === ".get");
      assert.deepEqual(method.generics, []);
      assert.deepEqual(method.call_types.returns, ["::", "'calcit.core/Option", "'T"]);
      assert.doesNotMatch(JSON.stringify(result), /#lexical:|#call-type:/);
    },
  },
  ...[
    ["bounded-slice", "code@3.0", "C"],
    ["bounded-local-map", "code@3.1.0.1.3", "T"],
  ].map(([definition, path, variable]) => ({
    name: `bounded receiver ${definition} retains identity and capabilities`,
    args: ["calcit/test-types-inference.cirru", "query", "type-at", `test-types-inference.main/${definition}`, "--path", path, "--format", "json"],
    check(result) {
      assert.deepEqual(result.diagnostics, []);
      assert.equal(result.data.inferred_type, variable);
      assert.deepEqual(result.data.static_methods.map(method => method.name), [".slice"]);
      const method = result.data.static_methods[0];
      assert.equal(method.status, "proven");
      assert.equal(method.return_type, `'${variable}`);
      assert.equal(method.call_types.returns, `'${variable}`);
      assert.equal(method.definition, "calcit.core/Sliceable");
      assert.doesNotMatch(JSON.stringify(result), /#lexical:|#call-type:/);
    },
  })),
  {
    name: "source-backed data type",
    args: [
      "calcit/test.cirru",
      "query",
      "type",
      "test-struct.main/Person",
      "--format",
      "json",
    ],
    check(result) {
      if (result.data.resolved_from !== "definition inference") {
        throw new Error("query.type did not infer a source-backed defstruct");
      }
      if (!result.data.methods.some((method) => method.name === ".assoc")) {
        throw new Error("source-backed struct methods are missing");
      }
    },
  },
  {
    name: "machine structural search",
    args: [
      "calcit/test.cirru",
      "query",
      "search",
      "Option",
      "--exact",
      "--source",
      "project",
      "--filter",
      "app.main/query-search-node-kinds",
      "--parent-path",
      "--format",
      "json",
    ],
    check(result) {
      if (result.command !== "query.search" || result.data.summary.matches !== 2) {
        throw new Error("query.search JSON summary is incorrect");
      }
      const definition = result.data.definitions[0];
      if (definition?.source !== "project" || definition?.origin.package !== "app") {
        throw new Error("query.search did not expose the project definition origin");
      }
      const matches = definition.matches;
      if (matches[0]?.cursor_index !== 0 || matches[0]?.path !== "code@2.1" || matches[0]?.node_kind !== "leaf") {
        throw new Error("query.search did not identify the bare enum leaf");
      }
      if (matches[1]?.cursor_index !== 1 || matches[1]?.path !== "code@2.2.0" || matches[1]?.node_kind !== "call") {
        throw new Error("query.search did not identify the invoked enum constructor");
      }
      if (matches.some((match) => match.source !== "project" || match.origin.package !== "app")) {
        throw new Error("query.search matches lost their project origins");
      }
    },
  },
  {
    name: "core-only structural search",
    args: ["calcit/test.cirru", "query", "search", "Option", "--exact", "--source", "core", "--format", "json"],
    check(result) {
      const countedMatches = result.data.definitions.reduce((sum, definition) => sum + definition.match_count, 0);
      const wrongOrigin = result.data.definitions.some(
        (definition) => definition.source !== "core" || definition.origin.package !== "calcit" || definition.origin.module !== "builtin",
      );
      if (
        result.data.summary.matches === 0 ||
        result.data.summary.matches !== countedMatches ||
        result.data.summary.definitions !== result.data.definitions.length ||
        wrongOrigin
      ) {
        throw new Error("core-only query.search summary or origins are inconsistent");
      }
    },
  },
  {
    name: "dependency-only structural search",
    args: ["calcit/test.cirru", "query", "search", "Option", "--exact", "--source", "deps", "--format", "json"],
    check(result) {
      const countedMatches = result.data.definitions.reduce((sum, definition) => sum + definition.match_count, 0);
      const wrongOrigin = result.data.definitions.some(
        (definition) => definition.source !== "deps" || !definition.origin.module?.startsWith("./"),
      );
      if (
        result.data.summary.matches === 0 ||
        result.data.summary.matches !== countedMatches ||
        result.data.summary.definitions !== result.data.definitions.length ||
        wrongOrigin
      ) {
        throw new Error("dependency-only query.search summary or origins are inconsistent");
      }
    },
  },
  {
    name: "all-source structural search",
    args: ["calcit/test.cirru", "query", "search", "Option", "--exact", "--source", "all", "--format", "json"],
    check(result) {
      const countedMatches = result.data.definitions.reduce((sum, definition) => sum + definition.match_count, 0);
      const sources = new Set(result.data.definitions.map((definition) => definition.source));
      if (
        result.data.summary.matches === 0 ||
        result.data.summary.matches !== countedMatches ||
        result.data.summary.definitions !== result.data.definitions.length ||
        [...sources].sort().join(",") !== "core,deps,project"
      ) {
        throw new Error("all-source query.search summary or origins are inconsistent");
      }
    },
  },
  {
    name: "machine-readable config entries",
    args: ["calcit/type-fail/type-slot-entry-scope.cirru", "config", "show", "--format", "json"],
    check(result) {
      if (result.schema_version !== 1 || result.command !== "config.show" || result.diagnostics.length !== 0) {
        throw new Error("unexpected config.show envelope");
      }
      if (result.data.entries.map((entry) => entry.name).join(",") !== "default,server") {
        throw new Error("config.show entries are not deterministically ordered");
      }
      const server = result.data.entries[1];
      if (server.mode !== "native" || server.type_slots["dispatch-op"] !== "type-fail-type-slot-entry-scope.main/ServerOp") {
        throw new Error("config.show lost entry mode or type slots");
      }
      if (!result.revision.startsWith("md5:")) {
        throw new Error("config.show lost its Snapshot revision");
      }
    },
  },
  {
    name: "core library config inventory",
    args: ["crates/calcit-core/cirru/calcit-core.cirru", "config", "show", "--format", "json"],
    check(result) {
      const entry = result.data?.entries?.[0];
      if (result.command !== "config.show" || result.data?.package !== "calcit" || entry?.name !== "default") {
        throw new Error("calcit-core automation could not read its config inventory");
      }
      if (entry.target !== null || entry.modules.length !== 0 || Object.keys(entry.type_slots).length !== 0) {
        throw new Error("calcit-core empty config fields did not round-trip");
      }
    },
  },
  {
    name: "machine-readable config modules",
    args: ["calcit/test.cirru", "config", "modules", "--format", "json"],
    check(result) {
      if (result.command !== "config.modules" || result.data.entry.name !== "default") {
        throw new Error("unexpected config.modules envelope");
      }
      if (result.data.modules.length !== result.data.entry.modules.length || result.data.modules.some((module) => module.status !== "loaded")) {
        throw new Error("config.modules lost resolved module status");
      }
    },
  },
  {
    name: "machine-readable config type slots",
    args: ["calcit/type-fail/type-slot-entry-scope.cirru", "config", "type-slots", "--entry", "server", "--format", "json"],
    check(result) {
      if (result.command !== "config.type-slots" || result.data.entry.name !== "server") {
        throw new Error("unexpected config.type-slots envelope");
      }
      if (result.data.type_slots["dispatch-op"] !== "type-fail-type-slot-entry-scope.main/ServerOp") {
        throw new Error("config.type-slots lost the selected binding");
      }
    },
  },
  {
    name: "missing config entry stays structured",
    args: ["calcit/test.cirru", "config", "show", "--entry", "missing", "--format", "json"],
    expectedStatus: 1,
    check(result) {
      if (result.command !== "config.show" || result.data !== null || result.diagnostics[0]?.code !== "E_CONFIG_INVALID") {
        throw new Error("missing config entry lost its structured diagnostic");
      }
    },
  },
  {
    name: "malformed config stays structured",
    args: ["package.json", "config", "show", "--format", "json"],
    expectedStatus: 1,
    check(result) {
      if (result.command !== "config.show" || result.data !== null || result.diagnostics[0]?.code !== "E_CONFIG_INVALID") {
        throw new Error("malformed config lost its structured diagnostic");
      }
    },
  },
  {
    name: "staged edit transaction",
    args: [
      "calcit/test.cirru",
      "edit",
      "transaction",
      "--code",
      `[]
  [] |edit |meta |app.main/main! |--doc "|Updated by transaction"
  []
    , |tree
    , |replace
    , |app.main/main!
    , |--path
    , |@41.1
    , |--code
    quote false`,
      "--dry-run",
      "--format",
      "json",
    ],
    check(result) {
      if (result.schema_version !== 1 || result.command !== "edit.transaction") {
        throw new Error("unexpected edit.transaction envelope");
      }
      if (!result.dry_run || !result.changed || result.operations.length !== 2) {
        throw new Error("edit.transaction did not preserve dry-run batch semantics");
      }
      if (!result.original_revision.startsWith("md5:") || !result.new_revision.startsWith("md5:")) {
        throw new Error("edit.transaction did not expose snapshot revisions");
      }
    },
  },
  {
    name: "compiler-guided fix preview",
    args: [
      "tests/fixtures/fix-command.cirru",
      "fix",
      "--ns",
      "fix-command.main",
      "--def",
      "fixable",
      "--rule",
      "removed-data-api-v1",
      "--format",
      "json",
    ],
    check(result) {
      if (result.schema_version !== 1 || result.command !== "fix" || result.data.mode !== "preview") {
        throw new Error("unexpected fix preview envelope");
      }
      const suggestion = result.data.suggestions[0];
      const rule = result.data.filters.expanded_rules?.[0];
      if (
        result.data.changed !== true ||
        suggestion?.rule_id !== "removed-data-api-v1" ||
        suggestion?.diagnostic_code !== "E_REMOVED_DATA_API" ||
        rule?.rule_id !== "removed-data-api-v1" ||
        rule?.diagnostic_code !== "E_REMOVED_DATA_API" ||
        rule?.evidence_source !== "current-diagnostic" ||
        rule?.lifecycle !== "current-semantics" ||
        rule?.source_version_required !== false
      ) {
        throw new Error("fix preview lost compiler evidence or deterministic rule identity");
      }
      if (
        suggestion.path !== "code@3.0" ||
        suggestion.applicability !== "machine-applicable" ||
        suggestion.original?.value !== "&tuple:enum" ||
        suggestion.replacement?.value !== "&enum:definition"
      ) {
        throw new Error("fix preview lost its source path or quoted AST replacement");
      }
    },
  },
  {
    name: "strict proven workflow manifest",
    args: ["tests/fixtures/enum-impl-cycle.cirru", "fix", "--workflow", "strict", "--format", "json"],
    check(result) {
      const workflow = result.data?.workflow;
      if (result.schema_version !== 1 || result.command !== "fix" || workflow?.workflow !== "strict-v1" ||
          workflow.mode !== "preview" || workflow.status !== "planned" || result.diagnostics?.length !== 0) {
        throw new Error("proven nominal cycle must retain a successful strict plan without dependency proof errors");
      }
      if (!workflow.resume?.revision?.startsWith("md5:") || workflow.resume?.apply_command?.[0] !== "calcit" ||
          workflow.verification?.commands?.[0]?.[0] !== "calcit") {
        throw new Error("proven workflow lost its revision-bound resume or verification commands");
      }
    },
  },
  {
    name: "strict project workflow manifest",
    args: ["tests/fixtures/fix-command.cirru", "fix", "--workflow", "strict", "--format", "json"],
    expectedStatus: 1,
    check(result) {
      const workflow = result.data?.workflow;
      if (result.schema_version !== 1 || result.command !== "fix" || workflow?.workflow !== "strict-v1") {
        throw new Error("unexpected strict workflow envelope");
      }
      if (workflow.mode !== "preview" || workflow.status !== "requires-review" || workflow.safe_fixes?.preset !== "surface-latest-v2") {
        throw new Error("strict workflow lost its plan or safe preset identity");
      }
      const expected = [
        ["E_GENERIC_WHERE_BOUND_MISMATCH", "fix-command.main/dynamic-struct-field"],
        ["E_FN_RETURN_UNPROVEN", "fix-command.main/fixable"],
        ["E_FN_RETURN_UNPROVEN", "fix-command.main/legacy-enum"],
        ["E_FN_RETURN_UNPROVEN", "fix-command.main/legacy-enum-overlap"],
        ["E_FN_RETURN_UNPROVEN", "fix-command.main/legacy-nested"],
        ["E_FN_ARG_TYPE_MISMATCH", "fix-command.main/option-struct-field"],
        ["E_GENERIC_WHERE_BOUND_MISMATCH", "fix-command.main/runtime-struct-field"],
        ["E_FN_ARG_TYPE_MISMATCH", "fix-command.main/union-struct-field"],
        ["E_GENERIC_WHERE_BOUND_MISMATCH", "fix-command.main/unknown-struct-field"],
      ];
      if (result.diagnostics?.length !== expected.length ||
          expected.some(([code, definition]) => !result.diagnostics.some(item => item.code === code && item.definition === definition))) {
        throw new Error("migration review must report exact project contract diagnostics, not unrelated core proof debt");
      }
      for (const definition of ["fix-command.main/option-struct-field", "fix-command.main/union-struct-field"]) {
        const diagnostic = result.diagnostics.find(item => item.definition === definition);
        assert.ok(diagnostic.message.includes("argument 2: expected `:number`, got `:tag`"));
        assert.equal(diagnostic.location.ns, "fix-command.main");
        assert.deepEqual(diagnostic.location.coord, [3]);
      }
      if (!workflow.resume?.revision?.startsWith("md5:") || workflow.resume?.apply_command?.[0] !== "calcit") {
        throw new Error("strict workflow lost its resumable revision-bound command");
      }
      if (
        !Array.isArray(workflow.entries) ||
        !Array.isArray(workflow.review_required?.type_findings) ||
        !Array.isArray(workflow.retained_type_boundaries)
      ) {
        throw new Error("strict workflow lost project inventory fields");
      }
      if (workflow.verification?.commands?.[0]?.[0] !== "calcit" || workflow.verification?.external_commands?.length !== 0) {
        throw new Error("strict workflow verification commands are not explicit token lists");
      }
    },
  },
  {
    name: "machine value schema",
    args: [
      "calcit/test.cirru",
      "query",
      "schema",
      "app.main/*ref-demo",
      "--format",
      "json",
    ],
    check(result) {
      if (
        result.command !== "query.schema" ||
        result.data.id !== "app.main/*ref-demo"
      ) {
        throw new Error("query.schema JSON envelope is incorrect");
      }
      if (result.data.canonical_schema !== "Ref Number") {
        throw new Error("parameterized value schema was not preserved");
      }
      if (JSON.stringify(result.data.tree) !== '["Ref","Number"]') {
        throw new Error("parameterized value schema tree is incorrect");
      }
    },
  },
  {
    name: "type coverage analysis",
    args: [
      "calcit/test.cirru",
      "analyze",
      "weak-types",
      "--only",
      "coverage",
      "--ns",
      "app.main",
      "--coverage-level",
      "partial",
      "--format",
      "json",
    ],
    check(result) {
      if (result.command !== "analyze.check-types" || result.data.summary.definitions === 0) {
        throw new Error("type coverage result is incomplete");
      }
      if (!result.data.definitions.every((definition) => definition.coverage === "partial")) {
        throw new Error("weak-types --only coverage --coverage-level filter was not preserved");
      }
      if (typeof result.data.summary.polymorphism?.generic_definitions !== "number") {
        throw new Error("coverage view lost polymorphism evidence counts");
      }
    },
  },
  {
    name: "read-only Option-to-nil source evidence",
    args: ["tests/fixtures/option-nil-roundtrip.cirru", "analyze", "weak-types", "--only", "option-nil-roundtrip", "--format", "json"],
    check(result) {
      assert.equal(result.command, "analyze.weak-types");
      assert.equal(result.data.view, "option-nil-roundtrip");
      assert.deepEqual(result.diagnostics, []);
      assert.deepEqual(result.data.summary, { findings: 6, unknown: 0 });
      const finding = result.data.findings.find(item => item.definition === "app.roundtrip/read-field");
      assert.equal(finding.path, "code@3.1.0.1");
      assert.equal(finding.input.inferred_type, "calcit.core/Option Dynamic");
      assert.equal(finding.consumer.head, "v");
    },
  },
  {
    name: "intentional dynamic analysis",
    args: [
      "calcit/test.cirru",
      "analyze",
      "weak-types",
      "--ns",
      "test-js.main",
      "--intent",
      "intentional-js-ffi",
      "--format",
      "json",
    ],
    check(result) {
      if (result.schema_version !== 9 || result.command !== "analyze.weak-types" || result.data.summary.hits === 0) {
        throw new Error("weak type result is incomplete");
      }
      const occurrences = result.data.definitions.flatMap((definition) => definition.occurrences);
      if (!occurrences.every((occurrence) => occurrence.intent === "intentional-js-ffi")) {
        throw new Error("weak-types --intent filter was not preserved");
      }
      if (!occurrences.every((occurrence) => typeof occurrence.path === "string" && typeof occurrence.detail === "string")) {
        throw new Error("weak-type occurrences lost source evidence");
      }
    },
  },
  {
    name: "FFI boundary evidence",
    args: [
      "tests/fixtures/ffi-boundary-evidence.cirru",
      "analyze",
      "weak-types",
      "--ffi-evidence",
      "--format",
      "json",
    ],
    check(result) {
      const boundaries = result.data?.evidence?.ffi_boundaries;
      if (result.schema_version !== 9 || !Array.isArray(boundaries) || boundaries.length === 0) {
        throw new Error("FFI evidence envelope is incomplete");
      }
      const boundary = boundaries.find((item) => item.definition === "ffi-evidence.main/query-host");
      if (boundary?.classification !== "mixed" || boundary?.target !== "browser") {
        throw new Error("FFI evidence lost boundary classification or target");
      }
      if (boundary.diagnostic_code !== "I_FFI_BOUNDARY_EVIDENCE") {
        throw new Error("FFI evidence lost its stable informational code");
      }
      if (!boundary.operations.some((item) => item.classification === "npm-import")) {
        throw new Error("FFI evidence lost npm import provenance");
      }
      if (boundaries.some((item) => item.definition.startsWith("ffi-evidence.pure/"))) {
        throw new Error("Pure Calcit namespace imports must not produce FFI boundaries or adapters");
      }
      const mixed = boundaries.find((item) => item.definition === "ffi-evidence.main/mixed-imports");
      if (mixed?.classification !== "node" || mixed.operations.length !== 2
        || mixed.operations[0].source !== "fs/existsSync"
        || mixed.operations[1].source !== "existsSync" || mixed.operations[1].member !== "existsSync"
        || mixed.adapter_candidates.length !== 1
        || mixed.adapter_candidates[0].source !== "node:fs/existsSync") {
        throw new Error("Mixed imports must retain only the executable host import boundary");
      }
      if (boundary.helper_candidates?.[0]?.origin !== "dependency") {
        throw new Error("FFI evidence did not prefer an exact-schema dependency helper");
      }
      if (result.data.evidence.runtime_trust_inferred !== false) {
        throw new Error("FFI evidence must remain review-only");
      }
    },
  },
  {
    name: "summary-only type coverage",
    args: [
      "calcit/test.cirru",
      "analyze",
      "weak-types",
      "--only",
      "coverage",
      "--ns",
      "test-struct.main",
      "--summary-only",
      "--format",
      "json",
    ],
    check(result) {
      if (result.data.summary.definitions === 0) {
        throw new Error("summary-only coverage lost aggregate counts");
      }
      if (result.data.definitions.length !== 0 || result.data.filters.summary_only !== true) {
        throw new Error("summary-only coverage still emitted definition rows");
      }
    },
  },
  {
    name: "strict bundled core public source check",
    args: [
      "calcit/test-wasi-command.cirru",
      "--check-only",
      "--ns",
      "calcit.core",
      "--ns",
      "calcit.test",
      "--ns",
      "calcit.internal",
      "--deps",
      "--summary-only",
      "--format",
      "json",
    ],
    expectedStatus: 0,
    check(result) {
      const summary = result.data?.summary;
      if (result.schema_version !== 1 || result.command !== "analyze.check-public") {
        throw new Error("bundled core check lost its structured envelope");
      }
      if (
        summary?.complete !== true ||
        summary?.passed !== true ||
        summary?.definitions_checked !== summary?.definitions_selected ||
        summary?.definitions_passed !== summary?.definitions_selected ||
        summary?.definitions_source_passed + summary?.definitions_intrinsic !== summary?.definitions_selected ||
        summary?.definitions_intrinsic === 0 ||
        result.diagnostics.length !== 0
      ) {
        throw new Error("bundled core source and intrinsic coverage is incomplete");
      }
      if (!result.data.checked_definition_ids.includes("calcit.core/unsafe-coerce") || result.data.definitions.length !== 0) {
        throw new Error("bundled core summary omitted checked definitions or included detailed rows");
      }
    },
  },
  {
    name: "target-aware public check failure",
    args: [
      "calcit/type-fail/js-nullish-dereference-strict.cirru",
      "--check-only",
      "--ns",
      "type-fail-js-nullish-dereference-strict.main",
      "--format",
      "json",
    ],
    expectedStatus: 1,
    check(result) {
      if (result.schema_version !== 1 || result.command !== "analyze.check-public") {
        throw new Error("unexpected analyze.check-public envelope");
      }
      if (result.data.target !== "node" || result.data.summary.complete !== true || result.data.summary.passed !== false) {
        throw new Error("check-public lost target, completeness, or failure state");
      }
      if (result.data.checked_definition_ids.length !== 2 || result.diagnostics.length === 0) {
        throw new Error("check-public omitted checked definition IDs or diagnostics");
      }
    },
  },
  {
    name: "public check preflight failure stays structured",
    args: [
      "calcit/type-fail/js-nullish-dereference-strict.cirru",
      "--check-only",
      "--ns",
      "missing.ns",
      "--format",
      "json",
    ],
    expectedStatus: 1,
    check(result) {
      if (result.schema_version !== 1 || result.command !== "analyze.check-public") {
        throw new Error("preflight check-public lost its structured envelope");
      }
      if (result.data.summary.complete !== false || result.data.summary.definitions_checked !== 0) {
        throw new Error("preflight failure reported partial public coverage");
      }
      if (result.diagnostics[0]?.code !== "E_PUBLIC_CHECK_INVALID") {
        throw new Error("preflight failure lost its structured diagnostic");
      }
    },
  },
  {
    name: "keep-going strict check failure stays structured",
    defaultStrict: true,
    args: [
      "calcit/type-fail/js-nullish-dereference-strict.cirru",
      "--check-only",
      "--keep-going",
      "--format",
      "json",
    ],
    expectedStatus: 1,
    check(result) {
      if (result.schema_version !== 1 || result.command !== "check-only") {
        throw new Error("keep-going check lost its structured envelope");
      }
      if (result.data.summary.failed !== 1 || result.data.summary.blocked !== 0 || result.data.status !== "failed") {
        throw new Error("keep-going check lost confirmed and blocked status counts");
      }
      const failed = result.data.definitions.find((definition) => definition.status === "failed");
      if (failed?.diagnostics[0]?.code !== "E_JS_FFI_CONTRACT" || !Array.isArray(failed.diagnostics[0].path)) {
        throw new Error("keep-going check lost stable code or source path");
      }
    },
  },
  {
    name: "summary-only keep-going strict check keeps failure codes, messages and omits passed rows",
    defaultStrict: true,
    args: [
      "calcit/type-fail/js-nullish-dereference-strict.cirru",
      "--check-only",
      "--keep-going",
      "--summary-only",
      "--format",
      "json",
    ],
    expectedStatus: 1,
    check(result) {
      if (result.schema_version !== 1 || result.command !== "check-only") {
        throw new Error("summary-only keep-going check lost its structured envelope");
      }
      if (result.data.summary_only !== true || result.data.summary.failed !== 1 || result.data.status !== "failed") {
        throw new Error("summary-only keep-going check lost summary counts or flag");
      }
      if (result.data.definitions.some((definition) => definition.status === "passed")) {
        throw new Error("summary-only keep-going check still emitted passed definition rows");
      }
      const failed = result.data.definitions.find((definition) => definition.status === "failed");
      if (
        failed?.diagnostics[0]?.code !== "E_JS_FFI_CONTRACT" ||
        !Array.isArray(failed.diagnostics[0].path) ||
        typeof failed.diagnostics[0].message !== "string" ||
        failed.diagnostics[0].message.trim().length === 0 ||
        failed.diagnostics[0].provenance !== undefined
      ) {
        throw new Error("summary-only keep-going check lost compact diagnostic shape");
      }
    },
  },
  ...[
    ["calcit.core/range", "static-core"],
    ["calcit.core/to-js-data", "js-ffi-boundary"],
    ["calcit.core/defstruct", "compile-time-macro"],
    ["calcit.core/read-stdin-text", "wasi-host-boundary"],
    ["calcit.core/read-dir", "wasi-host-boundary"],
    ["calcit.core/FsPath", "wasi-host-boundary"],
    ["calcit.core/ffi:task", "native-ffi-boundary"],
    ["calcit.core/ffi-task:cancel", "native-ffi-boundary"],
  ].flatMap(([defId, expectedLayer]) =>
    ["def", "context"].map((command) => ({
      name: `query ${command} exposes explicit layer ${expectedLayer} for ${defId}`,
      args: ["crates/calcit-core/cirru/calcit-core.cirru", "query", command, defId, "--format", "json"],
      check(result) {
        assert.equal(result.command, `query.${command}`);
        assert.equal(result.data.layer, expectedLayer);
      },
    })),
  ),
];

for (const [definition, method, legacy] of [
  ["&str:includes?", ".includes?", ".contains?"],
  ["&map:contains?", ".contains-key?", ".contains?"],
  ["fold", ".fold", ".reduce"],
  ["option:none?", ".none?", "%none"],
  ["result:err?", ".err?", "%err"],
]) {
  scenarios.push({
    name: `${definition} offers a canonical receiver example`,
    args: ["crates/calcit-core/cirru/calcit-core.cirru", "query", "context", `calcit.core/${definition}`, "--format", "json"],
    check(result) {
      const example = result.data.examples.items[0]?.cirru;
      assert.equal(result.data.id, `calcit.core/${definition}`);
      assert.ok(example?.includes(method), `${definition} must show ${method}`);
      assert.ok(!example.includes(legacy), `${definition} must not recommend ${legacy}`);
    },
  });
}

const rows = [];
for (const scenario of scenarios) {
  const started = process.hrtime.bigint();
  const fixtureArgs = scenario.args;
  const child = spawnSync(binary, fixtureArgs, {
    cwd: process.cwd(),
    encoding: "utf8",
    maxBuffer: 4 * 1024 * 1024,
  });
  const elapsedMs = Number(process.hrtime.bigint() - started) / 1e6;

  if (child.error) {
    throw child.error;
  }
  const expectedStatus = scenario.expectedStatus ?? 0;
  if (child.status !== expectedStatus) {
    throw new Error(`${scenario.name} returned ${child.status}, expected ${expectedStatus}:\n${child.stderr}`);
  }

  let parsed;
  try {
    parsed = JSON.parse(child.stdout);
  } catch (error) {
    throw new Error(`${scenario.name} polluted JSON stdout:\n${child.stdout}\n${error}`);
  }
  scenario.check(parsed);
  rows.push({
    scenario: scenario.name,
    milliseconds: elapsedMs.toFixed(2),
    stdoutBytes: Buffer.byteLength(child.stdout),
  });
}

// Keep EDN native while comparing its envelope semantics against JSON interoperability.
const normalizeEdnKeys = (value, reference) => {
  if (Array.isArray(value)) return value.map((child, index) => normalizeEdnKeys(child, reference?.[index]));
  if (value !== null && typeof value === "object") {
    return Object.fromEntries(
      Object.entries(value).map(([key, child]) => {
        const raw = key.startsWith(":") ? key.slice(1) : key;
        const normalized = reference && Object.hasOwn(reference, raw) ? raw : raw.replaceAll("-", "_");
        return [normalized, normalizeEdnKeys(child, reference?.[normalized])];
      }),
    );
  }
  return value;
};
const parseEdnRaw = (text, name) => {
  const parsed = spawnSync(binary, ["cirru", "parse-edn", text], { encoding: "utf8", maxBuffer: 4 * 1024 * 1024 });
  assert.equal(parsed.status, 0, `${name}: EDN output is not one parseable document:\n${text}\n${parsed.stderr}`);
  return JSON.parse(parsed.stdout);
};
const parseEdnEnvelope = (text, name, reference) => normalizeEdnKeys(parseEdnRaw(text, name), reference);
const querySnapshotBefore = readFileSync("calcit/test.cirru");
for (const { name, base, expectedStatus = 0, check } of [
  ...scenarios.filter(scenario => scenario.name.startsWith("to-calcit-data ")
    || scenario.name.startsWith("struct name ")
    || scenario.name === "lexical collection query keeps source generic names"
    || scenario.name.startsWith("bounded receiver ")).map(({ name, args, check }) => ({
    name: `${name} EDN`,
    base: args.slice(0, -2),
    check,
  })),
  {
    name: "required external method EDN",
    base: ["calcit/js-ffi-consumer.cirru", "query", "type", "app.main/TallyHost"],
    check: (result) => {
      assert.deepEqual(result.data.methods.map(method => method.name), [".add!"]);
      assert.equal(result.data.methods[0].origin, "app.main/CounterHost");
      assert.equal(result.data.methods[0].status, "proven");
    },
  },
  {
    name: "builtin type EDN",
    base: ["calcit/test.cirru", "query", "type", "'String"],
    check: (result) => assert.ok(result.data.methods.some((method) => method.name === ".contains-index?")),
  },
  {
    name: "variadic list method EDN",
    base: ["calcit/test.cirru", "query", "type", ":: 'List 'Number"],
    check: (result) => {
      const method = result.data.methods.find((item) => item.name === ".concat");
      assert.equal(method?.status, "proven");
      assert.deepEqual(method.parameter_types, []);
      assert.equal(method.rest_type, "list<number>");
      assert.equal(method.return_type, "list<number>");
      assert.equal(method.definition, "calcit.core/&list:concat");
    },
  },
  {
    name: "runtime-only context EDN",
    base: ["calcit/test.cirru", "query", "context", "calcit.core/&list:contains?", "--budget", "1800"],
    check: (result) => {
      assert.equal(result.data.code.cirru, "&runtime-implementation");
      assert.ok(result.diagnostics.some((item) => item.code === "I_CONTEXT_UNAVAILABLE"));
    },
  },
  {
    name: "source definition EDN",
    base: ["calcit/test.cirru", "query", "def", "app.main/main!"],
    check: (result) => assert.equal(result.data.id, "app.main/main!"),
  },
  {
    name: "expression type EDN",
    base: ["calcit/test.cirru", "query", "type-at", "test-struct.main/sum-point", "--path", "code@3.1"],
    check: (result) => assert.equal(result.data.inferred_type, "Number"),
  },
  {
    name: "source search EDN",
    base: ["calcit/test.cirru", "query", "search", "main!", "--filter", "app.main/main!"],
    check: (result) => assert.ok(result.data.summary.matches > 0),
  },
  {
    name: "type mismatch diagnostics EDN",
    base: [
      "calcit/type-fail/schema-call-arg-type-mismatch.cirru",
      "query",
      "type-at",
      "type-fail-schema-call-arg-type.main/main!",
      "--path",
      "code@3",
    ],
    check: (result) => assert.ok(result.diagnostics.some((item) => item.code === "E_FN_ARG_TYPE_MISMATCH")),
  },
  {
    name: "invalid type EDN failure",
    base: ["calcit/test.cirru", "query", "type", "not-a-type"],
    expectedStatus: 1,
    check: (result) => assert.equal(result.diagnostics[0].code, "E_QUERY_FAILED"),
  },
  {
    name: "retired :any type EDN failure",
    base: ["calcit/test.cirru", "query", "type", ":any"],
    expectedStatus: 1,
    check: (result) => assert.equal(result.diagnostics[0].code, "E_LEGACY_SYNTAX"),
  },
  {
    name: "retired nested :any type EDN failure",
    base: ["calcit/test.cirru", "query", "type", "List :any"],
    expectedStatus: 1,
    check: (result) => assert.equal(result.diagnostics[0].code, "E_LEGACY_SYNTAX"),
  },
  {
    name: "invalid expression path EDN failure",
    base: ["calcit/test.cirru", "query", "type-at", "test-struct.main/sum-point", "--path", "code@999"],
    expectedStatus: 1,
    check: (result) => {
      assert.equal(result.schema_version, 2);
      assert.equal(result.diagnostics[0].code, "E_QUERY_FAILED");
    },
  },
  {
    name: "missing definition EDN failure",
    base: ["calcit/test.cirru", "query", "context", "calcit.core/not-there"],
    expectedStatus: 1,
    check: (result) => assert.equal(result.diagnostics[0].code, "E_QUERY_FAILED"),
  },
  {
    name: "invalid search path EDN failure",
    base: ["calcit/test.cirru", "query", "search", "main!", "--filter", "app.main/main!", "--start-path", "banana"],
    expectedStatus: 1,
    check: (result) => {
      assert.equal(result.command, "query.search");
      assert.equal(result.diagnostics[0].code, "E_QUERY_FAILED");
    },
  },
  {
    name: "invalid expression search EDN failure",
    base: ["calcit/test.cirru", "query", "search-expr", "foo ("],
    expectedStatus: 1,
    check: (result) => {
      assert.equal(result.command, "query.search-expr");
      assert.equal(result.diagnostics[0].code, "E_QUERY_FAILED");
    },
  },
  {
    name: "entry config EDN",
    base: ["calcit/test.cirru", "config", "show"],
    check: (result) => assert.equal(result.data.package, "app"),
  },
  {
    name: "query config EDN",
    base: ["calcit/test.cirru", "query", "config"],
    check: (result) => assert.equal(result.command, "config.show"),
  },
  {
    name: "entry modules EDN",
    base: ["calcit/test.cirru", "config", "modules"],
    check: (result) => assert.equal(result.data.entry.name, "default"),
  },
  {
    name: "entry type slots EDN",
    base: ["calcit/test.cirru", "config", "type-slots"],
    check: (result) => assert.equal(result.data.entry.name, "default"),
  },
  {
    name: "missing entry EDN failure",
    base: ["calcit/test.cirru", "config", "modules", "--entry", "not-there"],
    expectedStatus: 1,
    check: (result) => assert.equal(result.diagnostics[0].code, "E_CONFIG_INVALID"),
  },
]) {
  const json = spawnSync(binary, [...base, "--format", "json"], { encoding: "utf8", maxBuffer: 4 * 1024 * 1024 });
  const edn = spawnSync(binary, [...base, "--format", "edn"], { encoding: "utf8", maxBuffer: 4 * 1024 * 1024 });
  assert.equal(json.status, expectedStatus, `${name}: JSON failed:\n${json.stderr}`);
  assert.equal(edn.status, expectedStatus, `${name}: EDN failed:\n${edn.stderr}`);
  const jsonEnvelope = JSON.parse(json.stdout);
  const ednEnvelope = parseEdnEnvelope(edn.stdout, name, jsonEnvelope);
  assert.deepEqual(ednEnvelope, jsonEnvelope, `${name}: EDN and JSON semantics diverged`);
  check(ednEnvelope);
}
assert.deepEqual(readFileSync("calcit/test.cirru"), querySnapshotBefore, "query and config reads must not mutate the Snapshot");

const lexicalHuman = spawnSync(binary, ["crates/calcit-core/cirru/calcit-core.cirru", "query", "type-at", "calcit.core/interleave", "--path", "code@3.3.2"], {
  encoding: "utf8", maxBuffer: 4 * 1024 * 1024, env: { ...process.env, NO_COLOR: "1" },
});
assert.ifError(lexicalHuman.error);
assert.equal(lexicalHuman.status, 0, lexicalHuman.stderr);
assert.doesNotMatch(lexicalHuman.stdout, /#lexical:|#call-type:/);

const unicodeDefsChild = spawnSync(binary, ["calcit/test-wasi-command.cirru", "query", "defs", "app.main"], {
  cwd: process.cwd(),
  encoding: "utf8",
  maxBuffer: 4 * 1024 * 1024,
  env: { ...process.env, NO_COLOR: "1" },
});
assert.ifError(unicodeDefsChild.error);
assert.equal(unicodeDefsChild.status, 0, unicodeDefsChild.stderr);
assert.match(unicodeDefsChild.stdout, /用确定性的 WASI 假宿主验证时钟编号与纳秒到毫秒的换算。/);
assert.match(
  unicodeDefsChild.stdout,
  /filesystem-read-error\?.*泄漏\.\.\./,
  "long definition summaries must keep the ASCII ellipsis format",
);

const contractChild = spawnSync(binary, ["docs", "agents", "--contract"], {
  cwd: process.cwd(),
  encoding: "utf8",
  maxBuffer: 64 * 1024,
  env: { ...process.env, NO_COLOR: "1" },
});
assert.ifError(contractChild.error);
assert.equal(contractChild.status, 0, contractChild.stderr);
assert.match(contractChild.stdout, /Agent mutation contract: v1/);
assert.match(contractChild.stdout, /Agent contract digest: md5:[0-9a-f]{32}/);
assert.match(contractChild.stdout, /calcit docs read edit-tree\.md 'Atomic Transactions'/);
assert.ok(Buffer.byteLength(contractChild.stdout) < 5_000, "compact mutation contract should remain bounded");

const fullAgentGuide = spawnSync(binary, ["docs", "agents", "--full"], { encoding: "utf8" });
assert.ifError(fullAgentGuide.error);
assert.equal(fullAgentGuide.status, 0, fullAgentGuide.stderr);
assert.match(fullAgentGuide.stdout, /测试函数的返回值不参与通过判定/);
assert.match(fullAgentGuide.stdout, /features\/testing\.md 通过条件与显式断言/);

const retiredAnyQuery = spawnSync(binary, ["calcit/test.cirru", "query", "type", ":any", "--format", "json"], {
  encoding: "utf8",
  maxBuffer: 64 * 1024,
});
assert.notEqual(retiredAnyQuery.status, 0, "query type :any must fail");
assert.match(retiredAnyQuery.stderr, /E_LEGACY_SYNTAX/, "query type :any must report E_LEGACY_SYNTAX");

const apiTypeQuery = spawnSync(binary, ["crates/calcit-core/cirru/calcit-core.cirru", "query", "type", ":: 'Option 'Number"], {
  encoding: "utf8",
  maxBuffer: 4 * 1024 * 1024,
  env: { ...process.env, NO_COLOR: "1" },
});
assert.equal(apiTypeQuery.status, 0, apiTypeQuery.stderr);
assert.match(apiTypeQuery.stdout, /\.unwrap.*proven/);
assert.match(apiTypeQuery.stdout, /implementation reference, not a second recommended call form/);
assert.doesNotMatch(apiTypeQuery.stdout, /confirmed preferred|compatibility names|role not yet classified/i);
for (const target of [":: 'List 'Number", ":: 'Map 'Tag 'Number", ":: 'Set 'Number"]) {
  const query = format => spawnSync(binary, ["query", "type", target, ...format], {
    encoding: "utf8", maxBuffer: 4 * 1024 * 1024,
    env: { ...process.env, NO_COLOR: "1" },
  });
  const human = query([]);
  const structured = query(["--format", "json"]);
  assert.ifError(human.error);
  assert.ifError(structured.error);
  assert.equal(human.status, 0, human.stderr);
  assert.equal(structured.status, 0, structured.stderr);
  const methods = JSON.parse(structured.stdout).data.methods;
  assert.ok(methods.length > 0, `${target} must expose methods`);
  assert.ok(human.stdout.includes(`Count: ${methods.length}\n`));
  assert.deepEqual([...human.stdout.matchAll(/^- `(\.[^`]+)`/gm)].map(match => match[1]), methods.map(method => method.name));
  assert.doesNotMatch(human.stdout, /confirmed preferred|compatibility names|role not yet classified|^### /im);
  for (const method of methods) {
    for (const field of ["role", "preferred_name", "fix_rule"]) {
      assert.ok(!Object.hasOwn(method, field), `${target} must not expose retired ${field}`);
    }
    assert.ok(human.stdout.includes(`- \`${method.name}\` (\`${method.origin}\`): ${method.status}`));
  }
  assert.ok(methods.some(method => method.name === ".len" && method.status === "proven"));
  assert.ok(!methods.some(method => method.name === ".count"));
  if (target.includes("'List")) {
    assert.ok(methods.some(method => method.name === ".append" && method.status === "proven"));
    assert.ok(!methods.some(method => method.name === ".add"));
  }
}
for (const [definition, role] of [["option:unwrap", "internal"], ["&str:includes?", "internal"]]) {
  const queried = spawnSync(binary, ["crates/calcit-core/cirru/calcit-core.cirru", "query", "def", `calcit.core/${definition}`, "--format", "json"], {
    encoding: "utf8",
    maxBuffer: 4 * 1024 * 1024,
    env: { ...process.env, NO_COLOR: "1" },
  });
  assert.equal(queried.status, 0, `${definition}: ${queried.stderr}`);
  assert.ok(JSON.parse(queried.stdout).data.tags.includes(role), `${definition} lost its ${role} role`);
}

const directOptionQuery = spawnSync(binary, ["crates/calcit-core/cirru/calcit-core.cirru", "query", "def", "calcit.core/Option", "--format", "json"], {
  encoding: "utf8",
  maxBuffer: 4 * 1024 * 1024,
  env: { ...process.env, NO_COLOR: "1" },
});
assert.equal(directOptionQuery.status, 0, directOptionQuery.stderr);
assert.match(JSON.parse(directOptionQuery.stdout).data.doc, /Option :some value/);

// Public data constructors and numeric functions must not look like implementation helpers.
for (const definition of ["Option", "Result", "cos", "sin", "sqrt", "floor", "ceil", "round", "pow"]) {
  const queried = spawnSync(binary, ["crates/calcit-core/cirru/calcit-core.cirru", "query", "context", `calcit.core/${definition}`, "--format", "json"], {
    encoding: "utf8",
    maxBuffer: 4 * 1024 * 1024,
    env: { ...process.env, NO_COLOR: "1" },
  });
  assert.ifError(queried.error);
  assert.equal(queried.status, 0, `${definition}: ${queried.stderr}`);
  const data = JSON.parse(queried.stdout).data;
  assert.equal(data.id, `calcit.core/${definition}`);
  assert.ok(!data.tags.includes("internal"), `${definition} must remain discoverable as a public API`);
  assert.doesNotMatch(data.doc, /internal function/i);
  assert.equal(data.kind, ["Option", "Result"].includes(definition) ? "data" : "proc");
}

const remoteLibsHelp = spawnSync(binary, ["docs", "remote-libs", "--help"], { encoding: "utf8" });
assert.ifError(remoteLibsHelp.error);
assert.equal(remoteLibsHelp.status, 0, remoteLibsHelp.stderr);
assert.match(remoteLibsHelp.stdout, /readme/);
assert.match(remoteLibsHelp.stdout, /search/);
const topLevelHelp = spawnSync(binary, ["--help"], { encoding: "utf8" });
assert.ifError(topLevelHelp.error);
assert.equal(topLevelHelp.status, 0, topLevelHelp.stderr);
assert.doesNotMatch(topLevelHelp.stdout, /^  libs\s/m);
const testHelp = spawnSync(binary, ["test", "--help"], { encoding: "utf8" });
assert.ifError(testHelp.error);
assert.equal(testHelp.status, 0, testHelp.stderr);
assert.match(testHelp.stdout, /Assert expected results explicitly/);
assert.match(testHelp.stdout, /returned false, nil or Unit does not\s+fail a test/);
const retiredLibs = spawnSync(binary, ["libs", "search", "web"], { encoding: "utf8" });
assert.ifError(retiredLibs.error);
assert.notEqual(retiredLibs.status, 0, "the retired top-level libs command must not reappear");
assert.match(retiredLibs.stderr, /Unrecognized argument: search/);

const stdinEval = spawnSync(binary, ["eval", "--stdin"], { encoding: "utf8", input: "range 3\n" });
assert.ifError(stdinEval.error);
assert.equal(stdinEval.status, 0, stdinEval.stderr);
assert.match(stdinEval.stdout, /\(\[\] 0 1 2\)/);
const dependencyEval = spawnSync(binary, [
  "eval", "--stdin", "--dep", "./calcit/util.cirru", "--dep", "./examples/wasi-http-client/calcit.cirru",
], {
  encoding: "utf8",
  input: "util.core/log-title |dependency-ready\ncomponent-wasm-async-import.starter/main!\n",
});
assert.ifError(dependencyEval.error);
assert.equal(dependencyEval.status, 0, dependencyEval.stderr);
assert.match(dependencyEval.stdout, /dependency-ready/);
assert.match(dependencyEval.stdout, /took .*: 0/);
for (const [args, input, message] of [
  [["eval"], "", /No snippet provided/],
  [["eval", "--stdin"], "", /No snippet read from stdin/],
  // Conflicting arguments are rejected before stdin is read; do not race that exit with a pipe write.
  [["eval", "--stdin", "range 3"], "", /Choose either a positional snippet/],
]) {
  const invalidEval = spawnSync(binary, args, { encoding: "utf8", input });
  assert.ifError(invalidEval.error);
  assert.equal(invalidEval.status, 1);
  assert.match(invalidEval.stderr, message);
}
// Argument rejection does not consume stdin. Supplying bytes can produce EPIPE before the assertions run.
const retiredExec = spawnSync(binary, ["exec", "--dep", "test.cirru"], { encoding: "utf8" });
assert.ifError(retiredExec.error);
assert.equal(retiredExec.status, 1);
assert.match(retiredExec.stderr, /Unrecognized argument: --dep/);
assert.doesNotMatch(topLevelHelp.stdout, /^  exec\s/m);
const evalHelp = spawnSync(binary, ["eval", "--help"], { encoding: "utf8" });
assert.ifError(evalHelp.error);
assert.equal(evalHelp.status, 0, evalHelp.stderr);
assert.match(evalHelp.stdout, /--stdin/);
assert.match(topLevelHelp.stdout, /ir\s+diagnostic compiler output/);

// Real CLI round trips, including the legacy wire format and negative paths.
const fixtureDir = mkdtempSync(join(tmpdir(), "calcit-query-def-"));
try {
  // Exercise the same offline reader with checkout docs in an isolated module;
  // the user's installed guidebook may be an older release and must not change.
  const namingDocs = join(fixtureDir, ".calcit", "modules", "naming-contract", "docs");
  mkdirSync(namingDocs, { recursive: true });
  copyFileSync("docs/features/api-roles.md", join(namingDocs, "api-roles.md"));
  const namingBinary = binary.includes("/") || binary.includes("\\") ? resolve(binary) : binary;
  // Execute the queried examples through the real JS compiler, not a second
  // hand-written copy of their source or a host-only conversion assertion.
  const conversionSnapshot = join(fixtureDir, "conversion.cirru");
  copyFileSync("crates/calcit-core/cirru/calcit-core.cirru", conversionSnapshot);
  symlinkSync(resolve("node_modules"), join(fixtureDir, "node_modules"), "dir");
  const conversionRun = (...args) => {
    const child = spawnSync(namingBinary, [conversionSnapshot, ...args], { encoding: "utf8", maxBuffer: 4 * 1024 * 1024 });
    assert.ifError(child.error);
    assert.equal(child.status, 0, `${args.join(" ")}: ${child.stderr}`);
    return child;
  };
  conversionRun("query", "config", "--format", "json");
  const conversionMeta = JSON.parse(conversionRun("query", "def", "calcit.core/to-calcit-data", "--format", "json").stdout).data;
  assert.equal(conversionMeta.examples.length, 5);
  const typedConversionExamples = conversionMeta.examples.slice(2).map(example => {
    const [, expected, call] = example;
    const targetType = expected[1] === "|:keyword" ? ["List", "String"] : ["List", "Tag"];
    return ["assert=", expected, ["decode-map-as", call, targetType]];
  });
  const conversionCode = ["defn", "verify-examples", [], ...typedConversionExamples, "&unit"];
  const conversionOps = [
    ["edit", "add-ns", "calcit.query-conversion"],
    ["edit", "def", "calcit.query-conversion/verify-examples", "--input-format", "json-ast", "--code", JSON.stringify(conversionCode)],
    ["edit", "schema", "calcit.query-conversion/verify-examples", "--input-format", "cirru", "--code",
      "quote $ Fn (-> Unit) (:features :js-ffi)"],
    ["config", "set", "init-fn", "calcit.query-conversion/verify-examples"],
    ["config", "set", "reload-fn", "calcit.query-conversion/verify-examples"],
    ["config", "set", "mode", "js"],
    ["config", "set", "target", "node"],
  ];
  const conversionPreview = JSON.parse(conversionRun("edit", "transaction", "--code", JSON.stringify(conversionOps), "--dry-run", "--format", "json").stdout);
  conversionRun("edit", "transaction", "--code", JSON.stringify(conversionOps), "--expect-revision", conversionPreview.scoped_revision, "--format", "json");
  assert.deepEqual(JSON.parse(conversionRun("query", "def", "calcit.query-conversion/verify-examples", "--format", "json").stdout).data.code, conversionCode);
  conversionRun("--check-only");
  const conversionOutput = join(fixtureDir, "conversion-js");
  conversionRun("--emit-path", conversionOutput, "js");
  const conversionExecution = spawnSync(process.execPath, ["--input-type=module", "-e",
    `const examples = await import(${JSON.stringify(pathToFileURL(join(conversionOutput, "calcit.query-conversion.mjs")).href)}); examples.verify_examples();`],
    { encoding: "utf8", maxBuffer: 4 * 1024 * 1024 });
  assert.ifError(conversionExecution.error);
  assert.equal(conversionExecution.status, 0, conversionExecution.stderr);
  const namingGuide = spawnSync(namingBinary, ["docs", "read", "api-roles.md", "逐族命名决策", "--module", "naming-contract"], {
    cwd: fixtureDir,
    encoding: "utf8",
    maxBuffer: 4 * 1024 * 1024,
  });
  assert.ifError(namingGuide.error);
  assert.equal(namingGuide.status, 0, namingGuide.stderr);
  assert.match(namingGuide.stdout, /不是“以下新名字已经可用”/);
  assert.match(namingGuide.stdout, /谓词与成员查询/);
  assert.match(namingGuide.stdout, /non-nil\?/);
  assert.match(namingGuide.stdout, /不把旧.*contains/);

  copyFileSync("docs/features/testing.md", join(namingDocs, "testing.md"));
  const testingGuide = spawnSync(namingBinary, ["docs", "read", "testing.md", "通过条件与显式断言", "--module", "naming-contract"], {
    cwd: fixtureDir,
    encoding: "utf8",
  });
  assert.ifError(testingGuide.error);
  assert.equal(testingGuide.status, 0, testingGuide.stderr);
  assert.match(testingGuide.stdout, /测试函数的返回值不参与通过判定/);
  assert.match(testingGuide.stdout, /throws\?.*只返回布尔值/);
  assert.match(testingGuide.stdout, /\(:none\) \(raise \|Expected-answer\)/);

  // #2115: eval imports explicit dependencies, not its positional Snapshot,
  // and loading a project must not execute its configured application entry.
  const evalProject = join(fixtureDir, "eval-project");
  mkdirSync(evalProject);
  const evalSnapshot = join(evalProject, "calcit.cirru");
  copyFileSync("calcit/util.cirru", evalSnapshot);
  const evalRun = (...args) => spawnSync(namingBinary, [evalSnapshot, ...args], {
    cwd: evalProject, encoding: "utf8", maxBuffer: 4 * 1024 * 1024,
  });
  const evalOps = ["main!", "reload!"].map(name => ["edit", "def", `util.core/${name}`, "--overwrite",
    "--input-format", "cirru", "--code", `quote $ defn ${name} () $ raise |eval-must-not-run-project-entry`]);
  const evalPreview = evalRun("edit", "transaction", "--code", JSON.stringify(evalOps), "--dry-run", "--format", "json");
  assert.ifError(evalPreview.error);
  assert.equal(evalPreview.status, 0, evalPreview.stderr);
  const evalEdit = evalRun("edit", "transaction", "--code", JSON.stringify(evalOps), "--expect-revision",
    JSON.parse(evalPreview.stdout).scoped_revision, "--format", "json");
  assert.ifError(evalEdit.error);
  assert.equal(evalEdit.status, 0, evalEdit.stderr);
  const evalBefore = readFileSync(evalSnapshot);
  const unloadedProject = evalRun("eval", "util.core/log-title |project-loaded");
  assert.ifError(unloadedProject.error);
  assert.equal(unloadedProject.status, 1);
  assert.match(unloadedProject.stderr, /unknown ns target: util.core\/log-title/);
  for (const [dependency, snippet] of [
    ["./", "util.core/log-title |project-loaded"],
    ["./calcit.cirru", "util.core/log-title |project-loaded"],
    ["./", "ns app.demo\n  :require\n    util.core :refer $ log-title\n\nlog-title |project-loaded"],
  ]) {
    const loadedProject = evalRun("eval", "--dep", dependency, snippet);
    assert.ifError(loadedProject.error);
    assert.equal(loadedProject.status, 0, loadedProject.stderr);
    assert.match(loadedProject.stdout, /project-loaded/);
    assert.doesNotMatch(loadedProject.stdout + loadedProject.stderr, /eval-must-not-run-project-entry/);
    assert.deepEqual(readFileSync(evalSnapshot), evalBefore, "eval must leave project source unchanged");
  }

  const fixture = join(fixtureDir, "calcit.cirru");
  copyFileSync("calcit/test.cirru", fixture);
  const run = (...args) => {
    const child = spawnSync(binary, [fixture, ...args], { encoding: "utf8", maxBuffer: 4 * 1024 * 1024 });
    assert.ifError(child.error);
    return child;
  };
  const genericOperations = [
    ["edit", "def", "app.main/query-bounded-assert", "--input-format", "cirru", "--code",
      "quote $ defn query-bounded-assert (value)\n  fn-type $ {} (:args $ [] 'T) (:return 'T) (:generics $ [] 'T) (:where $ {} ('T Sliceable))\n  assert-type value 'T\n  , value"],
    ["edit", "def", "app.main/query-bounded-fold", "--input-format", "cirru", "--code",
      "quote $ defn query-bounded-fold (value)\n  fn-type $ {} (:args $ [] 'T) (:return 'T) (:generics $ [] 'T) (:where $ {} ('T Sliceable))\n  if true value value"],
  ];
  const genericCode = JSON.stringify(genericOperations);
  const genericPreview = run("edit", "transaction", "--code", genericCode, "--dry-run", "--format", "json");
  assert.equal(genericPreview.status, 0, genericPreview.stderr);
  const genericApply = run("edit", "transaction", "--code", genericCode, "--expect-revision",
    JSON.parse(genericPreview.stdout).scoped_revision, "--format", "json");
  assert.equal(genericApply.status, 0, genericApply.stderr);
  const genericBefore = readFileSync(fixture);
  for (const [definition, path] of [["query-bounded-assert", "code@4.1"], ["query-bounded-assert", "code@5"],
    ["query-bounded-fold", "code@4.2"]]) {
    const queryGeneric = format => run("query", "type-at", `app.main/${definition}`, "--path", path, "--format", format);
    const json = queryGeneric("json");
    assert.equal(json.status, 0, json.stderr);
    const result = JSON.parse(json.stdout);
    assert.deepEqual(result.diagnostics, []);
    assert.equal(result.data.inferred_type, "T");
    assert.deepEqual(result.data.static_methods.map(method => method.name), [".slice"]);
    assert.equal(result.data.static_methods[0].status, "proven");
    assert.equal(result.data.static_methods[0].return_type, "'T");
    const edn = queryGeneric("edn");
    assert.equal(edn.status, 0, edn.stderr);
    assert.deepEqual(normalizeEdnKeys(parseEdnRaw(edn.stdout, "bounded source occurrence"), result), result);
    assert.deepEqual(readFileSync(fixture), genericBefore);
  }
  const names = Array.from({ length: 300 }, (_, i) => `(:member-${i} ${JSON.stringify(`|宿主\\\"\n${i}`)})`).join(" ");
  const ffi = `{} (:backend :js) (:names $ {} ${names} (:foo_bar |first) (:foo-bar |second))`;
  const edit = run("edit", "ffi", "app.main/main!", "--code", ffi);
  assert.equal(edit.status, 0, edit.stderr);
  const query = (...flags) => run("query", "def", "app.main/main!", ...flags);
  const machine = query("--format", "json", "--raw");
  assert.equal(machine.status, 0, machine.stderr);
  const data = JSON.parse(machine.stdout).data;
  const nativeEdn = query("--format", "edn");
  assert.equal(nativeEdn.status, 0, nativeEdn.stderr);
  const nativeEnvelope = parseEdnRaw(nativeEdn.stdout, "definition FFI EDN");
  assert.deepEqual(nativeEnvelope[":data"][":ffi"], data.ffi, "EDN FFI must remain native rather than JSON-encoded metadata");
  const jsonEnvelope = JSON.parse(machine.stdout);
  const normalizedEnvelope = normalizeEdnKeys(nativeEnvelope, jsonEnvelope);
  normalizedEnvelope.data.ffi = data.ffi;
  assert.deepEqual(normalizedEnvelope, jsonEnvelope);
  assert.equal(Object.keys(data.ffi[":names"]).length, 302);
  assert.equal(data.ffi[":names"][":member-299"], "宿主\\\"\n299");
  assert.equal(data.ffi[":names"][":foo_bar"], "first");
  assert.equal(data.ffi[":names"][":foo-bar"], "second");
  const roundTrip = run("cirru", "parse-edn", data.ffi_edn);
  assert.equal(roundTrip.status, 0, roundTrip.stderr);
  assert.deepEqual(JSON.parse(roundTrip.stdout), data.ffi);
  const legacy = query("--raw", "--json");
  assert.notEqual(legacy.status, 0, "the removed --json switch must fail");
  assert.equal(legacy.stdout, "", "the removed --json switch must not print a report");
  assert.match(legacy.stderr, /`calcit query def --json` was removed in 0\.31\.0; use `--format json`/);
  const raw = query("--raw");
  assert.equal(raw.status, 0, raw.stderr);
  assert.ok(raw.stdout.includes(data.ffi_edn), "raw human FFI must also be complete");
  assert.match(query().stdout, /FFI \(preview; use --raw/);
  for (const [args, structured] of [
    [["query", "def", "app.main/nonexistent-875", "--format", "json"], true],
    [["query", "def", "app.main/main!", "--format", "invalid"], false],
  ]) {
    const failed = run(...args);
    assert.notEqual(failed.status, 0);
    if (structured) {
      const envelope = JSON.parse(failed.stdout);
      assert.equal(envelope.data, null, "query failure must not emit partial success data");
      assert.equal(envelope.diagnostics[0].code, "E_QUERY_FAILED");
    } else {
      assert.equal(failed.stdout, "", "unknown output format has no parseable structured contract");
    }
    assert.ok(failed.stderr.length > 0);
  }
  const inertEntry = run("edit", "def", "app.main/main!", "--overwrite", "--code", "quote $ defn main! () $ raise |query-must-not-run");
  assert.equal(inertEntry.status, 0, inertEntry.stderr);
  const inertReload = run("edit", "def", "app.main/reload!", "--overwrite", "--code", "quote $ defn reload! () $ raise |reload-must-not-run");
  assert.equal(inertReload.status, 0, inertReload.stderr);
  const beforeRead = readFileSync(fixture);
  for (const { name, args, command, expectedStatus = 0, expectedDiagnostic } of [
    { name: "type", args: ["query", "type", "'String"], command: "query.type" },
    { name: "type-at", args: ["query", "type-at", "app.main/main!", "--path", "code@3"], command: "query.type-at" },
    { name: "context", args: ["query", "context", "app.main/main!"], command: "query.context" },
    { name: "definition", args: ["query", "def", "app.main/main!"], command: "query.def" },
    { name: "query config", args: ["query", "config"], command: "config.show" },
    { name: "config show", args: ["config", "show"], command: "config.show" },
    { name: "config modules", args: ["config", "modules"], command: "config.modules" },
    { name: "missing context", args: ["query", "context", "app.main/not-there"], command: "query.context", expectedStatus: 1, expectedDiagnostic: "E_QUERY_FAILED" },
    { name: "invalid type", args: ["query", "type", "not-a-type"], command: "query.type", expectedStatus: 1, expectedDiagnostic: "E_QUERY_FAILED" },
  ]) {
    for (const format of ["edn", "json"]) {
      const readOnlyQuery = run(...args, "--format", format);
      assert.equal(readOnlyQuery.status, expectedStatus, `${name} ${format} must not execute init/reload:\n${readOnlyQuery.stderr}`);
      const envelope = format === "edn"
        ? parseEdnRaw(readOnlyQuery.stdout, `${name} EDN`)
        : JSON.parse(readOnlyQuery.stdout);
      assert.equal(envelope[format === "edn" ? ":command" : "command"], command, `${name} ${format} lost its structured envelope`);
      if (expectedDiagnostic) {
        const diagnostics = envelope[format === "edn" ? ":diagnostics" : "diagnostics"];
        assert.equal(diagnostics?.[0]?.[format === "edn" ? ":code" : "code"], expectedDiagnostic, `${name} ${format} reported the wrong diagnostic`);
      }
      assert.deepEqual(readFileSync(fixture), beforeRead, `${name} ${format} must leave the Snapshot unchanged`);
    }
  }
  const retiredAnySnapshot = join(fixtureDir, "retired-any.cirru");
  writeFileSync(
    retiredAnySnapshot,
    [
      "{} (:package |mini)",
      "  :version |0.0.0",
      "  :entries $ {}",
      "    :default $ {} (:mode :native) (:init-fn |mini/main!) (:reload-fn |mini/main!)",
      "      :modules $ []",
      "  :files $ {}",
      "    |mini $ %{} :FileEntry",
      "      :ns $ %{} :CodeEntry (:doc |) (:code $ quote (ns mini)) (:examples $ []) (:schema nil)",
      "      :defs $ {}",
      "        |main! $ %{} :CodeEntry (:doc |)",
      "          :code $ quote (def main! 1)",
      "          :examples $ []",
      "          :schema :any",
      "",
    ].join("\n"),
    "utf8",
  );
  for (const format of ["edn", "json"]) {
    const contextFailure = spawnSync(binary, [retiredAnySnapshot, "query", "context", "mini/main!", "--format", format], {
      encoding: "utf8",
      maxBuffer: 4 * 1024 * 1024,
    });
    assert.equal(contextFailure.status, 1, `retired :any snapshot ${format} must fail:\n${contextFailure.stderr}`);
    const envelope = format === "edn"
      ? parseEdnRaw(contextFailure.stdout, `retired :any context ${format}`)
      : JSON.parse(contextFailure.stdout);
    assert.equal(
      envelope[format === "edn" ? ":diagnostics" : "diagnostics"]?.[0]?.[format === "edn" ? ":code" : "code"],
      "E_LEGACY_SYNTAX",
      `retired :any snapshot ${format} lost E_LEGACY_SYNTAX`,
    );
  }
} finally {
  rmSync(fixtureDir, { recursive: true, force: true });
}

for (const rule of ["tag-match-to-match-v1", "required-struct-field-v1"]) {
  const retired = spawnSync(
    binary,
    ["tests/fixtures/fix-command.cirru", "fix", "--rule", rule, "--format", "json"],
    { cwd: process.cwd(), encoding: "utf8", maxBuffer: 4 * 1024 * 1024 },
  );
  assert.ifError(retired.error);
  assert.notEqual(retired.status, 0, `${rule} must stay outside the current fix surface`);
  assert.match(retired.stderr, /Unknown fix rule/);
  assert.match(retired.stderr, /docs\/run\/upgrade-history\.md/);
}

// Reading tasks answered through query views instead of the raw Snapshot text (#1564).
// Each view must contain the answer and read fewer bytes than the Snapshot it replaces.
const viewTasks = [
  {
    task: "JS text conversion: optional string-preserving argument",
    snapshot: "crates/calcit-core/cirru/calcit-core.cirru",
    args: ["query", "schema", "calcit.core/to-calcit-data"],
    answer: /Runtime Proc arity: `1\.\.=2`[\s\S]*Fn Dynamic Bool/,
  },
  {
    task: "JS text conversion: executable string-preserving example",
    snapshot: "crates/calcit-core/cirru/calcit-core.cirru",
    args: ["query", "def", "calcit.core/to-calcit-data", "--only", "examples"],
    answer: /assert= \(\[\] \|:keyword\)\n  calcit\.js\/to-calcit-data \(calcit\.js\/js-array \|:keyword\) true/,
  },
  {
    task: "module overview: add-numbers signature",
    snapshot: "calcit/test-types.cirru",
    args: ["query", "defs", "test-types.main", "--signatures"],
    answer: /add-numbers\s+Fn Number Number \$ -> Number/,
  },
  {
    task: "one definition: describe-typed contract",
    snapshot: "calcit/test-types.cirru",
    args: ["query", "schema", "test-types.main/describe-typed"],
    answer: /Fn String Number \$ -> String/,
  },
  {
    task: "one definition: option:some? usage example",
    snapshot: "crates/calcit-core/cirru/calcit-core.cirru",
    args: ["query", "def", "calcit.core/option:some?", "--only", "examples"],
    answer: /Some 1\n\s+, \.some\?/,
  },
  {
    task: "impact before edit: add-numbers callers",
    snapshot: "calcit/test-types.cirru",
    args: ["query", "usages", "test-types.main/add-numbers"],
    answer: /Usages: 3[\s\S]*test-types\.main\/chained-return-type[\s\S]*test-types\.main\/main![\s\S]*test-types\.main\/test-complex-threading/,
  },
  {
    task: "type question: add-numbers body type",
    snapshot: "calcit/test-types.cirru",
    args: ["query", "type-at", "test-types.main/add-numbers", "--path", "code@3", "--format", "edn"],
    answer: /:inferred-type \|Number/,
  },
  {
    task: "impact before edit: chained-return-type dependencies",
    snapshot: "calcit/test-types.cirru",
    args: ["query", "context", "test-types.main/chained-return-type", "--format", "edn"],
    answer: /test-types\.main\/add-numbers/,
  },
  {
    task: "macro inspection: targeted thread macro expansion",
    snapshot: "calcit/test-macro.cirru",
    args: ["tree", "show", "test-macro.main/test-thread-macros", "--path", "@5.2", "--expanded", "--format", "edn"],
    answer: /:changed true[\s\S]*:expanded \$ \[\] \|&let/,
  },
  {
    task: "semantic refs: CoherentResult:ok enum variant construct",
    snapshot: "calcit/test-types.cirru",
    args: ["query", "refs", "test-types.main/CoherentResult:ok", "--format", "edn"],
    answer: /:command \|query\.refs[\s\S]*:variant-construct/,
  },
];
const viewRows = viewTasks.map(({ task, snapshot, args, answer }) => {
  const child = spawnSync(binary, ["--tips-level", "none", snapshot, ...args], {
    cwd: process.cwd(),
    encoding: "utf8",
    maxBuffer: 4 * 1024 * 1024,
  });
  assert.ifError(child.error);
  assert.equal(child.status, 0, `${task} failed:\n${child.stderr}`);
  assert.match(child.stdout, answer, `${task} view lost its answer`);
  const viewBytes = Buffer.byteLength(child.stdout);
  const snapshotBytes = readFileSync(snapshot).length;
  assert.ok(viewBytes < snapshotBytes, `${task} read ${viewBytes} bytes, not fewer than the ${snapshotBytes}-byte Snapshot`);
  return { task, viewBytes, snapshotBytes, ratio: `${((viewBytes / snapshotBytes) * 100).toFixed(1)}%`, answered: true };
});

console.log(
  `Agent interface smoke passed: ${rows.length}/${scenarios.length}, plus retired migration, mutation contract, and definition protocol checks`,
);
console.table(rows);
console.log(`View reading tasks answered: ${viewRows.length}/${viewTasks.length}`);
console.table(viewRows);
