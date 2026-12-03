import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { isDeepStrictEqual } from "node:util";
import { parse_cirru_edn } from "../lib/calcit.procs.mjs";
import { CalcitSymbol, CalcitTag, newTag } from "../lib/calcit-data.mjs";
import { CalcitMap, CalcitSliceMap } from "../lib/js-map.mjs";
import { CalcitSliceList } from "../lib/js-list.mjs";
import { CalcitCirruQuote, format_cirru_edn } from "../lib/js-cirru.mjs";

export const baselinePath = "docs/data/core-api-0.28-baseline.edn";
const scopePath = "docs/data/core-api-0.28-scope.edn";
// Reviewed, versioned signature changes. Each entry names the exact frozen row
// before and after the change, so it cannot waive any other drift.
export const migrationsPath = "docs/data/core-api-contract-migrations.edn";

// JSON is only the Node subprocess bridge; the versioned artifact is native EDN.
export function encode(value) {
  if (value?.quote) return new CalcitCirruQuote(value.quote);
  if (value?.symbol) return new CalcitSymbol(value.symbol);
  if (Array.isArray(value)) return new CalcitSliceList(value.map(encode));
  if (value !== null && typeof value === "object") {
    return new CalcitMap(null).assoc(...Object.entries(value).flatMap(([key, item]) => [newTag(key), encode(item)]));
  }
  return value;
}

export function decode(value) {
  if (value instanceof CalcitCirruQuote) return { quote: value.value };
  if (value instanceof CalcitSymbol) return { symbol: value.value };
  if (value instanceof CalcitTag) return `:${value.value}`;
  if (value instanceof CalcitMap || value instanceof CalcitSliceMap) {
    return Object.fromEntries(value.pairs().map(([key, item]) => [key.value, decode(item)]));
  }
  if (value?.toArray) return value.toArray().map(decode);
  return value;
}

export const readEdn = text => decode(parse_cirru_edn(text));
export const writeEdn = value => `${format_cirru_edn(encode(value))}\n`;

function declaration(code) {
  if (!Array.isArray(code)) return null;
  if (code[0] === "def") return declaration(code[2]);
  if (["defenum", "defstruct", "deftrait"].includes(code[0])) {
    return {
      quote: code[0] === "defenum" || code[0] === "defstruct"
        ? code.filter(slot => !(Array.isArray(slot) && slot[0] === ":impls"))
        : code,
    };
  }
  return null;
}

function sourceArity(code) {
  // Macro parameters describe syntax input, not ordinary runtime arguments.
  if (!Array.isArray(code) || code[0] !== "defn") return null;
  const args = code[2];
  assert.ok(Array.isArray(args), "source callable must declare arguments");
  let min = 0, max = 0, optional = false;
  for (const arg of args) {
    assert.equal(typeof arg, "string", "source arity requires ordinary named arguments");
    if (arg === "?") optional = true;
    else if (arg === "&") return { min, max: null };
    else { if (!optional) min++; max++; }
  }
  return { min, max };
}

// `(:open …)` documents why a signature stays open; type relations ignore it,
// so the frozen API compares signatures without it (#2649).
export function withoutOpenReason(node) {
  if (!Array.isArray(node)) return node;
  const items = node[0] === "{}" ? node.filter(item => !(Array.isArray(item) && item[0] === ":open")) : node;
  return items.map(withoutOpenReason);
}

export function collect(scope, query) {
  const cache = new Map();
  const receivers = new Map();
  const definition = name => {
    if (!cache.has(name)) cache.set(name, query("def", name));
    const data = cache.get(name);
    assert.ok(data?.code !== undefined, `definition missing: ${name}`);
    // A written `Dynamic` declares no static contract, the same as an omitted
    // schema; `query def` shows it since #2486, but the frozen API does not change.
    return {
      schema: data.schema == null || data.schema === "Dynamic" ? null : { quote: withoutOpenReason(data.schema) },
      declaration: declaration(data.code),
      "runtime-arity": data.runtime_arity ?? sourceArity(data.code),
    };
  };
  const methods = scope.methods.map(item => {
    if (!receivers.has(item.receiver)) receivers.set(item.receiver, query("type", item.receiver));
    const data = receivers.get(item.receiver);
    const method = data.methods.find(method => method.name === item.name);
    assert.equal(method?.status, "proven", `${item.receiver} ${item.name} requires proven dispatch`);
    assert.notEqual(method.role, "compatibility", `${item.name} is not the preferred spelling`);
    assert.ok(method.definition, `${item.name} requires schema provenance`);
    const evidence = definition(method.definition);
    // A primitive may omit a source schema while its public trait declares one.
    const trait = !evidence.schema && method.origin ? definition(method.origin).declaration?.quote : null;
    const declaredMethod = trait?.[0] === "deftrait"
      ? trait.slice(2).find(row => Array.isArray(row) && row[0] === item.name)
      : null;
    const schema = evidence.schema ?? (declaredMethod?.[1] ? { quote: declaredMethod[1] } : null);
    assert.ok(schema, `${item.name} requires declared generic/receiver evidence`);
    return {
      ...item,
      schema,
      "runtime-arity": evidence["runtime-arity"],
      features: method.features,
      provenance: { symbol: method.definition },
    };
  });
  return {
    version: scope.version,
    scope: scope.scope,
    definitions: scope.definitions.map(item => ({ ...item, ...definition(item.name.symbol) })),
    methods,
    "method-contracts": scope.methods.map(item => {
      const data = receivers.get(item.receiver);
      const method = data.methods.find(method => method.name === item.name);
      assert.ok(method.call_types, `${item.receiver} ${item.name} requires resolved call type syntax`);
      return {
        receiver: item.receiver,
        name: item.name,
        parameters: method.call_types.parameters.map(quote => ({ quote })),
        rest: method.call_types.rest == null ? null : { quote: method.call_types.rest },
        returns: { quote: method.call_types.returns },
      };
    }),
  };
}

const legacyTypeTags = new Map(Object.entries({
  ":fn": "'Fn", ":string": "'String", ":number": "'Number", ":bool": "'Bool", ":tag": "'Tag", ":symbol": "'Symbol",
  ":list": "'List", ":map": "'Map", ":set": "'Set", ":dynamic": "'Dynamic", ":unit": "'Unit", ":nil": "'Nil", ":ref": "'Ref",
}));

// Canonical code for a compact `quote $ Fn …` payload, mirroring
// src/calcit/type_expr.rs for the shapes frozen declarations use.
function desugarCompact(node) {
  if (!Array.isArray(node)) return node.startsWith("*") ? node : `'${node}`;
  const [head, ...items] = node;
  if (head !== "Fn" && head !== "Macro") return ["::", `'${head}`, ...items.map(desugarCompact)];
  const args = [], map = [];
  let rest = null, ret = null;
  for (let i = 0; i < items.length; i++) {
    const item = items[i];
    if (item === "&") { rest = desugarCompact(items[++i]); continue; }
    if (Array.isArray(item) && item[0] === "->") { ret = desugarCompact(item[1]); continue; }
    if (Array.isArray(item) && typeof item[0] === "string" && item[0].startsWith(":")) {
      const [key, ...values] = item;
      if (key === ":generics") map.push([key, ["[]", ...values.map(name => `'${name}`)]]);
      else if (key === ":where") map.push([key, ["{}", ...values.map(([subject, ...traits]) =>
        [`'${subject}`, traits.length === 1 ? `'${traits[0]}` : ["[]", ...traits.map(name => `'${name}`)]])]]);
      else if (key === ":async") map.push([key, "true"]);
      else if (key === ":features" || key === ":capabilities") map.push([key, ["#{}", ...values]]);
      else if (key === ":optional") map.push([key, ["[]", ...values.map(desugarCompact)]]);
      continue;
    }
    args.push(desugarCompact(item));
  }
  const entries = head === "Fn"
    ? [[":args", ["[]", ...args]], [":return", ret]]
    : [[":required", ["[]", ...args]], [":expansion", ret]];
  if (rest) entries.push([":rest", rest]);
  return ["::", `'${head}`, ["{}", ...entries, ...map]];
}

// Member types of defstruct/defenum/defunion may be written bare since #2516
// and compound ones since #2582
// (`Number`, `(List Number)`); compare them in the quoted spelling.
function quoteDeclaredType(node) {
  if (typeof node === "string") return /^[A-Z]/.test(node) || /^[\w.-]+\/[A-Z]/.test(node) ? `'${node}` : node;
  if (Array.isArray(node) && typeof node[0] === "string" && /^[A-Z]/.test(node[0])) return ["quote", node];
  return node;
}

function quoteDeclarationTypes(node) {
  if (!Array.isArray(node)) return node;
  const [head, name, ...slots] = node;
  if (head === "defunion") return [head, name, ...slots.map(quoteDeclaredType)];
  // deftrait method types may be written bare since #2582: `.show $ Fn T (-> String)`.
  if (head === "deftrait") {
    const method = entry => {
      if (!Array.isArray(entry)) return entry;
      if (entry.length === 2 && typeof entry[0] === "string" && entry[0].startsWith(".")) return [entry[0], quoteDeclaredType(entry[1])];
      if (entry.length === 3 && entry[0] === "[]") return [entry[0], entry[1], quoteDeclaredType(entry[2])];
      return entry;
    };
    return [head, name, ...slots.map(slot => (Array.isArray(slot) && slot[0] === "{}" ? slot.map((entry, i) => (i === 0 ? entry : method(entry))) : method(slot)))];
  }
  if (head !== "defstruct" && head !== "defenum") return node;
  const member = entry => {
    const last = head === "defstruct" ? Math.min(2, entry.length) : entry.length;
    return entry.map((item, index) => (index >= 1 && index < last ? quoteDeclaredType(item) : item));
  };
  const isTag = item => typeof item === "string" && item.startsWith(":");
  return [head, name, ...slots.map((slot, index) => {
    if (!Array.isArray(slot)) return slot;
    if (isTag(slot[0])) return member(slot);
    if (slot[0] === "{}") {
      return slot.map((entry, i) => {
        if (i === 0 || !Array.isArray(entry)) return entry;
        return isTag(entry[0]) ? member(entry) : [quoteDeclaredType(entry[0]), ...entry.slice(1)];
      });
    }
    if (index === 0 && slot.every(item => typeof item === "string")) {
      return slot.map(item => (item === "[]" ? item : quoteDeclaredType(item)));
    }
    return slot;
  })];
}

// Declarations keep their source spelling; compare their types in one canonical
// form so that `edit format` rewrites (legacy tags, compact quotes) are not API changes.
function canonicalTypeSyntax(node, inType = false) {
  if (!Array.isArray(node)) return inType && legacyTypeTags.has(node) ? legacyTypeTags.get(node) : node;
  if (node[0] === "quote" && node.length === 2 && Array.isArray(node[1]) && /^[A-Z]/.test(node[1][0])) return desugarCompact(node[1]);
  if (node[0] === "::") return node.map(item => canonicalTypeSyntax(item, true));
  const declaredKind = node[0] === "{}" ? node.find(item => Array.isArray(item) && item[0] === ":kind")?.[1] : null;
  const kind = legacyTypeTags.get(declaredKind) ?? declaredKind;
  if (kind === "'Fn" || kind === "'Macro") {
    return ["::", kind, canonicalTypeSyntax(node.filter(item => !Array.isArray(item) || item[0] !== ":kind"), true)];
  }
  if (node[0] === "{}" && inType) {
    const entries = node.slice(1).map(([key, value]) => [key, canonicalTypeSyntax(value, true)]);
    if (!entries.some(([key]) => key === ":args" || key === ":required")) entries.push([":args", ["[]"]]);
    return ["{}", ...entries];
  }
  if (node[0] === "[]" && inType) return node.map(item => canonicalTypeSyntax(item, true));
  return node.map(item => canonicalTypeSyntax(item, false));
}

// Implementation paths and display strings are not public signatures.
function contract(row, family, nominalNames = new Map(), variables = new Set()) {
  const { provenance, ...publicContract } = row;
  // Method call arity lives in method-contracts; an implementation may be variadic.
  if (family === "methods") delete publicContract["runtime-arity"];
  // EDN map entry order is not part of a type signature; argument lists are.
  const normalize = node => {
    if (!Array.isArray(node)) {
      if (typeof node === "string" && node.startsWith("'") && !variables.has(node.slice(1))) {
        return nominalNames.get(node.slice(1)) ?? node;
      }
      return node;
    }
    const children = node.map(normalize);
    if (children[0] === "{}") return ["{}", ...children.slice(1).sort((a, b) => JSON.stringify(a[0]).localeCompare(JSON.stringify(b[0])))];
    return children;
  };
  if (publicContract.declaration) publicContract.declaration = { quote: normalize(canonicalTypeSyntax(quoteDeclarationTypes(publicContract.declaration.quote))) };
  // Trait method types may be written bare since #2582; compare them in the quoted spelling.
  if (publicContract.schema) publicContract.schema = { quote: normalize(canonicalTypeSyntax(quoteDeclaredType(publicContract.schema.quote), true)) };
  if (publicContract.parameters) publicContract.parameters = publicContract.parameters.map(item => ({ quote: normalize(item.quote) }));
  if (publicContract.rest) publicContract.rest = { quote: normalize(publicContract.rest.quote) };
  if (publicContract.returns) publicContract.returns = { quote: normalize(publicContract.returns.quote) };
  return publicContract;
}

export const readMigrations = (path = migrationsPath) => readEdn(readFileSync(path, "utf8")).migrations ?? [];

export function assertPreserved(previous, current, migrations = []) {
  // Only declarations already frozen in core can prove an implicit-core
  // spelling equivalent. Never infer aliases from newly added declarations.
  const nominalNames = new Map((previous.definitions ?? []).flatMap(row => {
    const source = row.declaration?.quote;
    return ["defstruct", "defenum"].includes(source?.[0]) && row.name.symbol === `calcit.core/${source[1]}`
      ? [[source[1], `'${row.name.symbol}`]] : [];
  }));
  const sourceMethod = (data, row) => data.methods?.find(method => method.receiver === row.receiver && method.name === row.name);
  const genericNames = node => {
    if (!Array.isArray(node)) return [];
    if (node[0] === ":generics" && node[1]?.[0] === "[]") return node[1].slice(1).map(name => name.replace(/^'/, ""));
    return node.flatMap(genericNames);
  };
  for (const family of ["definitions", "methods", "method-contracts"]) {
    for (const old of previous[family] ?? []) {
      const row = (current[family] ?? []).find(row => family === "definitions"
        ? row.name.symbol === old.name.symbol
        : row.receiver === old.receiver && row.name === old.name);
      const before = family === "method-contracts" ? sourceMethod(previous, old) : null;
      const after = row && family === "method-contracts" ? sourceMethod(current, row) : null;
      // Call syntax is generated in its implementation's source namespace.
      // User origins, source schemas, declarations and lexical type variables
      // retain exact comparison; this does not waive a changed nominal type.
      const names = before?.provenance?.symbol.startsWith("calcit.core/") && (!after || after.provenance?.symbol.startsWith("calcit.core/"))
        ? nominalNames : new Map();
      const variables = new Set(genericNames(before?.schema?.quote));
      const frozenContract = contract(old, family, names, variables);
      if (!row) {
        const reviewedRemoval = migrations.some(migration => migration.family === family
          && migration.after === null
          && isDeepStrictEqual(contract(migration.before, family, names, variables), frozenContract));
        assert.ok(reviewedRemoval, `removed frozen ${family}: ${JSON.stringify(old.name)}`);
        continue;
      }
      const currentContract = contract(row, family, names, variables);
      const reviewed = migrations.some(migration => migration.family === family
        && migration.after != null
        && isDeepStrictEqual(contract(migration.before, family, names, variables), frozenContract)
        && isDeepStrictEqual(contract(migration.after, family, names, variables), currentContract));
      if (!reviewed) assert.deepEqual(currentContract, frozenContract, `changed frozen ${family}: ${JSON.stringify(old.name)}`);
    }
  }
}

export function assertHistoryPreserved(baseline, current, { repository = process.cwd(), baseRef, eventName, migrations = [] } = {}) {
  const git = args => execFileSync("git", args, { cwd: repository, encoding: "utf8" }).trim();
  const revisions = ["HEAD"];
  if (baseRef) revisions.push(git(["merge-base", "HEAD", `origin/${baseRef}`]));
  else if (eventName === "push") revisions.push("HEAD^1");
  for (const revision of revisions) {
    if (git(["ls-tree", revision, "--", baselinePath])) {
      const previous = readEdn(git(["show", `${revision}:${baselinePath}`]));
      assertPreserved(previous, baseline, migrations);
      assertPreserved(previous, current, migrations);
    }
  }
}

export function check() {
  const binary = resolve(process.env.CALCIT_BIN ?? "target/debug/calcit");
  const scope = readEdn(readFileSync(scopePath, "utf8"));
  const query = (kind, target) => {
    const response = JSON.parse(execFileSync(binary, ["crates/calcit-core/cirru/calcit-core.cirru", "query", kind, target, "--format", "json"], {
      encoding: "utf8", stdio: "pipe", timeout: 60000, maxBuffer: 16 * 1024 * 1024,
    }));
    assert.deepEqual(response.diagnostics, [], `query diagnostics: ${target}`);
    return response.data;
  };
  const current = collect(scope, query);
  if (process.argv.includes("--export")) {
    process.stdout.write(writeEdn(current));
    return;
  }
  const baseline = readEdn(readFileSync(baselinePath, "utf8"));
  const migrations = readMigrations();
  assertPreserved(baseline, current, migrations);
  // Compare the committed baseline too: editing the working copy is not a waiver.
  assertHistoryPreserved(baseline, current, { baseRef: process.env.GITHUB_BASE_REF, eventName: process.env.GITHUB_EVENT_NAME, migrations });
  console.log("Reviewed core contracts preserve native schemas, arity and specialized method call types");
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) check();
