// Calcit Typed Core IR — minimal static-core JS runtime preamble
const $EnumProto = Object.defineProperty({}, "fields", {
  get() {
    const n = this._arity ?? 0;
    if (n === 0) return [];
    if (n === 1) return [this.$0];
    if (n === 2) return [this.$0, this.$1];
    const out = new Array(n);
    for (let i = 0; i < n; i++) out[i] = this["$" + i];
    return out;
  },
  enumerable: false,
});
function $Enum0(e, t) { this.__enum = e; this.tag = t; this._arity = 0; }
$Enum0.prototype = $EnumProto;
function $Enum1(e, t, a) { this.__enum = e; this.tag = t; this._arity = 1; this.$0 = a; }
$Enum1.prototype = $EnumProto;
function $Enum2(e, t, a, b) { this.__enum = e; this.tag = t; this._arity = 2; this.$0 = a; this.$1 = b; }
$Enum2.prototype = $EnumProto;
function $Enum3(e, t, a, b, c) { this.__enum = e; this.tag = t; this._arity = 3; this.$0 = a; this.$1 = b; this.$2 = c; }
$Enum3.prototype = $EnumProto;
function $Enum4(e, t, a, b, c, d) { this.__enum = e; this.tag = t; this._arity = 4; this.$0 = a; this.$1 = b; this.$2 = c; this.$3 = d; }
$Enum4.prototype = $EnumProto;
function $EnumN(e, t, xs) {
  this.__enum = e;
  this.tag = t;
  const n = xs.length;
  this._arity = n;
  for (let i = 0; i < n; i++) this["$" + i] = xs[i];
}
$EnumN.prototype = $EnumProto;
function $enumArity(e) {
  return e._arity !== undefined ? e._arity : (e.fields ? e.fields.length : 0);
}
function $enumAt(e, i) {
  if (e._arity !== undefined) {
    if (i === 0) return e.$0;
    if (i === 1) return e.$1;
    if (i === 2) return e.$2;
    if (i === 3) return e.$3;
    return e["$" + i];
  }
  return e.fields[i];
}
function $enumFields(e) {
  if (e === null || typeof e !== "object") return [];
  if (e._arity === undefined) return Array.isArray(e.fields) ? e.fields.slice() : [];
  const n = e._arity;
  if (n === 0) return [];
  if (n === 1) return [e.$0];
  if (n === 2) return [e.$0, e.$1];
  const out = new Array(n);
  for (let i = 0; i < n; i++) out[i] = e["$" + i];
  return out;
}
function $makeEnum(e, t, xs) {
  const n = xs.length;
  if (n === 0) return new $Enum0(e, t);
  if (n === 1) return new $Enum1(e, t, xs[0]);
  if (n === 2) return new $Enum2(e, t, xs[0], xs[1]);
  if (n === 3) return new $Enum3(e, t, xs[0], xs[1], xs[2]);
  if (n === 4) return new $Enum4(e, t, xs[0], xs[1], xs[2], xs[3]);
  return new $EnumN(e, t, xs);
}
function $createEnum(enumId, tag, ...fields) {
  const n = fields.length;
  if (n === 0) return Object.freeze(new $Enum0(enumId, tag));
  if (n === 1) return new $Enum1(enumId, tag, fields[0]);
  if (n === 2) return new $Enum2(enumId, tag, fields[0], fields[1]);
  if (n === 3) return new $Enum3(enumId, tag, fields[0], fields[1], fields[2]);
  if (n === 4) return new $Enum4(enumId, tag, fields[0], fields[1], fields[2], fields[3]);
  return new $EnumN(enumId, tag, fields);
}
function $isEnum(v, tag) {
  if (v === null || typeof v !== "object" || typeof v.__enum !== "string") return false;
  return tag === undefined ? true : v.tag === tag;
}
const $none = Object.freeze(new $Enum0("calcit.core/Option", "none"));
const $some = (v) => new $Enum1("calcit.core/Option", "some", v);
const $ok = (v) => new $Enum1("calcit.core/Result", "ok", v);
const $err = (e) => new $Enum1("calcit.core/Result", "err", e);
const $cowState = (globalThis[Symbol.for("calcit.typed_ir.cow_state")] ??= { own: false });
const $sym = (s) => Object.freeze({ __kind: "symbol", value: String(s) });
const $CIRRU_QUOTES = (globalThis[Symbol.for("calcit.typed_ir.cirru_quotes")] ??= new WeakSet());
const $CIRRU_QUOTE_SYM = Symbol.for("calcit.typed_ir.cirru_quote");
const $cirruQuote = (node) => {
  const q = Object.freeze({ [$CIRRU_QUOTE_SYM]: true, node });
  $CIRRU_QUOTES.add(q);
  return q;
};
const $isCirruQuote = (v) => v !== null && typeof v === "object" && $CIRRU_QUOTES.has(v);
function $assertBool(v, site) {
  if (typeof v !== "boolean") {
    const where = site ? ` at ${site}` : "";
    const err = new TypeError(`if condition expects a Bool${where}, got ${$typeLabel(v)}`);
    if (site) err.calcitSite = site;
    throw err;
  }
  return v;
}
function $assertBuffer(v, context) {
  if (v instanceof Uint8Array) return v;
  if ($isUint8ArrayView(v)) {
    const out = new Uint8Array(v.byteLength);
    out.set(v);
    return out;
  }
  const label = context ? `${context}: ` : "";
  throw new TypeError(`${label}expected a Buffer (Uint8Array), got ${$typeLabel(v)}`);
}
const $implsByType = (globalThis[Symbol.for("calcit.typed_ir.impls")] ??= new Map());
const $enumDefs = (globalThis[Symbol.for("calcit.typed_ir.enum_defs")] ??= new Map());
const $structDefs = (globalThis[Symbol.for("calcit.typed_ir.struct_defs")] ??= new Map());
const $traitIdBox = (globalThis[Symbol.for("calcit.typed_ir.trait_id")] ??= { next: 1 });
const $fnIds = (globalThis[Symbol.for("calcit.typed_ir.fn_ids")] ??= { map: new WeakMap(), next: 1 });
const $STRUCT_DEF_SYM = Symbol.for("calcit.typed_ir.struct_def");
const $IMPL_METHODS_SYM = Symbol.for("calcit.typed_ir.impl_methods");
function $fnId(fn) {
  let id = $fnIds.map.get(fn);
  if (id === undefined) {
    id = $fnIds.next++;
    $fnIds.map.set(fn, id);
  }
  return id;
}
function $regEnumDef(def) {
  if (def && def.name && def.name.includes("/")) {
    $enumDefs.set(def.name, def);
  }
  return def;
}
function $regStructDef(def) {
  if (def && def.name && def.name.includes("/")) {
    $structDefs.set(def.name, def);
  }
  return def;
}
function $withStructDef(obj, def) {
  Object.defineProperty(obj, $STRUCT_DEF_SYM, { value: def, enumerable: false });
  return obj;
}
function $cloneStruct(base, patch) {
  const next = { ...base, ...patch };
  if (base && base[$STRUCT_DEF_SYM]) {
    Object.defineProperty(next, $STRUCT_DEF_SYM, { value: base[$STRUCT_DEF_SYM], enumerable: false });
  }
  return next;
}
function $makeImplDef(name, origin, fields, cmpKey, methodsObj) {
  const out = {};
  const methods = Object.create(null);
  if (methodsObj && typeof methodsObj === "object") {
    for (const k of Object.getOwnPropertyNames(methodsObj)) {
      Object.defineProperty(methods, k, { value: methodsObj[k], enumerable: true, configurable: false, writable: false });
    }
  }
  Object.freeze(methods);
  Object.defineProperty(out, $IMPL_METHODS_SYM, { value: methods, enumerable: false });
  Object.defineProperty(out, "__kind", { value: "impl-def", enumerable: false });
  Object.defineProperty(out, "name", { value: name, enumerable: false });
  Object.defineProperty(out, "origin", { value: origin, enumerable: false });
  Object.defineProperty(out, "fields", { value: fields, enumerable: false });
  Object.defineProperty(out, "cmpKey", { value: cmpKey, enumerable: false });
  return Object.freeze(out);
}
function $implMethod(vtable, method) {
  if (!vtable) return undefined;
  const bag = vtable[$IMPL_METHODS_SYM];
  if (bag) return bag[method];
  return Object.prototype.hasOwnProperty.call(vtable, method) ? vtable[method] : undefined;
}
const $coreOptionDef = $regEnumDef(Object.freeze({ __kind: "enum-def", name: "calcit.core/Option", shortName: "Option", hasOwner: true, variants: [["none", []], ["some", ["T"]]], cmpKey: ["calcit.core/Option", "Option", ["T"], [], [["none", []], ["some", [[4, "T"]]]], []] }));
const $coreResultDef = $regEnumDef(Object.freeze({ __kind: "enum-def", name: "calcit.core/Result", shortName: "Result", hasOwner: true, variants: [["err", ["E"]], ["ok", ["T"]]], cmpKey: ["calcit.core/Result", "Result", ["T", "E"], [], [["err", [[4, "E"]]], ["ok", [[4, "T"]]]], []] }));
const $corePathErrorDef = $regEnumDef(Object.freeze({ __kind: "enum-def", name: "calcit.core/PathError", shortName: "PathError", hasOwner: true, variants: [["missing", []], ["shape", ["String"]]], cmpKey: ["calcit.core/PathError", "PathError", [], [], [["missing", []], ["shape", [[1, "String"]]]], []] }));
const $coreListDestructDef = $regEnumDef(Object.freeze({ __kind: "enum-def", name: "calcit.core/ListDestruct", shortName: "ListDestruct", hasOwner: true, variants: [["none", []], ["some", ["T", "(List T)"]]], cmpKey: ["calcit.core/ListDestruct", "ListDestruct", ["T"], [], [["none", []], ["some", [[4, "T"], [5, [4, "T"]]]]], []] }));
const $coreMapEntryDecisionDef = $regEnumDef(Object.freeze({ __kind: "enum-def", name: "calcit.core/MapEntryDecision", shortName: "MapEntryDecision", hasOwner: true, variants: [["drop", []], ["keep", ["K", "V"]]], cmpKey: ["calcit.core/MapEntryDecision", "MapEntryDecision", ["K", "V"], [], [["drop", []], ["keep", [[4, "K"], [4, "V"]]]], []] }));
const $coreMapDestructDef = $regEnumDef(Object.freeze({ __kind: "enum-def", name: "calcit.core/MapDestruct", shortName: "MapDestruct", hasOwner: true, variants: [["none", []], ["some", ["K", "V", "(Map K V)"]]], cmpKey: ["calcit.core/MapDestruct", "MapDestruct", ["K", "V"], [], [["none", []], ["some", [[4, "K"], [4, "V"], [7, [4, "K"], [4, "V"]]]]], []] }));
const $coreSetDestructDef = $regEnumDef(Object.freeze({ __kind: "enum-def", name: "calcit.core/SetDestruct", shortName: "SetDestruct", hasOwner: true, variants: [["none", []], ["some", ["T", "(Set T)"]]], cmpKey: ["calcit.core/SetDestruct", "SetDestruct", ["T"], [], [["none", []], ["some", [[4, "T"], [6, [4, "T"]]]]], []] }));
const $coreStringDestructDef = $regEnumDef(Object.freeze({ __kind: "enum-def", name: "calcit.core/StringDestruct", shortName: "StringDestruct", hasOwner: true, variants: [["none", []], ["some", ["String", "String"]]], cmpKey: ["calcit.core/StringDestruct", "StringDestruct", [], [], [["none", []], ["some", [[1, "String"], [1, "String"]]]], []] }));
const $coreJsonValueDef = $regEnumDef(Object.freeze({ __kind: "enum-def", name: "calcit.core/JsonValue", shortName: "JsonValue", hasOwner: true, variants: [["array", ["(List JsonValue)"]], ["bool", ["Bool"]], ["null", []], ["number", ["Number"]], ["object", ["(Map String JsonValue)"]], ["string", ["String"]]], cmpKey: ["calcit.core/JsonValue", "JsonValue", [], [], [["array", []], ["bool", [[1, "Bool"]]], ["null", []], ["number", [[1, "Number"]]], ["object", []], ["string", [[1, "String"]]]], []] }));
const $coreEdnValueDef = $regEnumDef(Object.freeze({ __kind: "enum-def", name: "calcit.core/EdnValue", shortName: "EdnValue", hasOwner: true, variants: [["bool", ["Bool"]], ["list", ["(List EdnValue)"]], ["map", ["(Map EdnValue EdnValue)"]], ["nil", []], ["number", ["Number"]], ["set", ["(Set EdnValue)"]], ["string", ["String"]], ["symbol", ["String"]], ["tag", ["String"]]], cmpKey: ["calcit.core/EdnValue", "EdnValue", [], [], [["bool", [[1, "Bool"]]], ["list", []], ["map", []], ["nil", []], ["number", [[1, "Number"]]], ["set", []], ["string", [[1, "String"]]], ["symbol", [[1, "String"]]], ["tag", [[1, "String"]]]], []] }));
const $coreFsPathDef = $regStructDef(Object.freeze({ __kind: "struct-def", name: "calcit.core/FsPath", shortName: "FsPath", hasOwner: true, fields: ["value"], cmpKey: ["calcit.core/FsPath", "FsPath", ["value"], [[1, "String"]], [], [], [], []] }));
const $coreHttpStreamWriterDef = $regStructDef(Object.freeze({ __kind: "struct-def", name: "calcit.core/HttpStreamWriter", shortName: "HttpStreamWriter", hasOwner: true, fields: ["_id"], cmpKey: ["calcit.core/HttpStreamWriter", "HttpStreamWriter", ["_id"], [[1, "Int64"]], [], [], [], []] }));
const $coreHttpResponseDef = $regStructDef(Object.freeze({ __kind: "struct-def", name: "calcit.core/HttpResponse", shortName: "HttpResponse", hasOwner: true, fields: ["body", "headers", "status"], cmpKey: ["calcit.core/HttpResponse", "HttpResponse", ["body", "headers", "status"], [[1, "calcit.core/HttpBody"], [5, [1, "calcit.core/HttpHeader"]], [1, "Number"]], [], [], [], []] }));
const $coreHttpBodyDef = $regEnumDef(Object.freeze({ __kind: "enum-def", name: "calcit.core/HttpBody", shortName: "HttpBody", hasOwner: true, variants: [["bytes", ["Buffer"]], ["empty", []], ["text", ["String"]]], cmpKey: ["calcit.core/HttpBody", "HttpBody", [], [], [["bytes", [[1, "Buffer"]]], ["empty", []], ["text", [[1, "String"]]]], []] }));
const $coreMapEntryDef = $regStructDef(Object.freeze({ __kind: "struct-def", name: "calcit.core/MapEntry", shortName: "MapEntry", hasOwner: true, fields: ["key", "value"], cmpKey: ["calcit.core/MapEntry", "MapEntry", ["key", "value"], [[4, "K"], [4, "V"]], ["K", "V"], [], [], []] }));
const $coreJsStringDef = $regStructDef(Object.freeze({ __kind: "struct-def", name: "calcit.core/JsString", shortName: "JsString", hasOwner: true, fields: ["value"], cmpKey: ["calcit.core/JsString", "JsString", ["value"], [[1, "String"]], [], [], [], []] }));
const $coreJsCallableDef = $regStructDef(Object.freeze({ __kind: "struct-def", name: "calcit.core/JsCallable", shortName: "JsCallable", hasOwner: true, fields: [], cmpKey: ["calcit.core/JsCallable", "JsCallable", [], [], [], [], [], []] }));
const $coreJsValueDef = $regStructDef(Object.freeze({ __kind: "struct-def", name: "calcit.core/JsValue", shortName: "JsValue", hasOwner: true, fields: [], cmpKey: ["calcit.core/JsValue", "JsValue", [], [], [], [], [], []] }));

function $registerImpl(typeName, traitName, methods) {
  let table = $implsByType.get(typeName);
  if (!table) {
    table = new Map();
    $implsByType.set(typeName, table);
  }
  table.set(traitName, methods);
}

function $typeNameOf(value) {
  if (value !== null && typeof value === "object") {
    if ("__struct" in value) return value.__struct;
    if ("__enum" in value) return value.__enum;
  }
  return null;
}

function $builtinTraitVtable(traitName) {
  switch (traitName) {
    case "calcit.core/Hash":
    case "Hash":
      return { hash: $hash };
    case "calcit.core/Debug":
    case "Debug":
      return { debug: $toStr };
    case "calcit.core/Show":
    case "Show":
    case "calcit.core/ToString":
    case "ToString":
      return { "to-string": $turnStr, show: $turnStr };
    case "calcit.core/Eq":
    case "Eq":
      return { "eq?": $eq };
    case "calcit.core/Compare":
    case "Compare":
      return { compare: $compare };
    case "calcit.core/Countable":
    case "Countable":
    case "calcit.core/Len":
    case "Len":
      return { len: $count, count: $count };
    case "calcit.core/Empty":
    case "Empty":
      return { "empty?": $isEmpty, empty: $emptyColl };
    case "calcit.core/Contains":
    case "Contains":
      return { "contains?": $builtinContains };
    case "calcit.core/Mappend":
    case "Mappend":
      return { mappend: $mappend, add: $mappend };
    default:
      return null;
  }
}

function $lookupImpl(value, traitName) {
  const typeName = $typeNameOf(value);
  if (typeName) {
    const table = $implsByType.get(typeName);
    const vtable = table && table.get(traitName);
    if (vtable) return vtable;
  }
  const builtin = $builtinTraitVtable(traitName);
  if (builtin) return builtin;
  if (!typeName) throw new Error(`No nominal type for trait lookup: ${traitName}`);
  throw new Error(`Missing impl of trait ${traitName} for ${typeName}`);
}

function $dynBox(value, traitName) {
  if (value && value.__kind === "dyn") {
    if (value.trait === traitName) return value;
    const inner = value.value;
    return Object.freeze({ __kind: "dyn", value: inner, trait: traitName, vtable: $lookupImpl(inner, traitName) });
  }
  const vtable = $lookupImpl(value, traitName);
  return Object.freeze({ __kind: "dyn", value, trait: traitName, vtable });
}

function $traitCall(traitName, method, receiver, ...args) {
  if (receiver && receiver.__kind === "dyn") {
    const fn = $implMethod(receiver.vtable, method) ?? $implMethod($lookupImpl(receiver.value, traitName), method);
    if (typeof fn !== "function") throw new Error(`Missing method ${method} on dyn ${traitName}`);
    return fn(receiver.value, ...args);
  }
  const typeName = $typeNameOf(receiver);
  if (!typeName) {
    if (method === "eq?") return $eq(receiver, args[0]);
    if (method === "compare") return $compare(receiver, args[0]);
    if (method === "len" || method === "count") return $count(receiver);
    if (method === "to-string") return $turnStr(receiver);
    return $callMethod(receiver, method, ...args);
  }
  const table = $implsByType.get(typeName);
  const vtable = table && table.get(traitName);
  if (vtable) {
    const fn = $implMethod(vtable, method);
    if (typeof fn !== "function") throw new Error(`Missing method ${method} on trait ${traitName}`);
    return fn(receiver, ...args);
  }
  if (traitName.startsWith("calcit.core/")) {
    const builtin = $builtinTraitVtable(traitName);
    if (builtin && typeof builtin[method] === "function") {
      return builtin[method](receiver, ...args);
    }
    return $callMethod(receiver, method, ...args);
  }
  throw new Error(`Missing impl of trait ${traitName} for ${typeName}`);
}

function $callMethod(receiver, method, ...args) {
  if (receiver && receiver.__kind === "dyn") {
    const fn = $implMethod(receiver.vtable, method);
    if (typeof fn !== "function") throw new Error(`Missing method ${method} on dyn ${receiver.trait}`);
    return fn(receiver.value, ...args);
  }
  const typeName = $typeNameOf(receiver);
  if (typeName) {
    const table = $implsByType.get(typeName);
    if (table) {
      let foundFn = null;
      let count = 0;
      for (const vtable of table.values()) {
        const mFn = $implMethod(vtable, method);
        if (typeof mFn === "function") {
          foundFn = mFn;
          count++;
        }
      }
      if (count > 1) {
        throw new Error(`ambiguous method .${method} on ${typeName}`);
      }
      if (count === 1) {
        return foundFn(receiver, ...args);
      }
    }
  }
  if ($isRef(receiver)) {
    switch (method) {
      case "deref": return receiver.value;
    }
  }
  if (receiver && receiver.__struct === "calcit.core/FsPath") {
    switch (method) {
      case "to-string": return receiver.value;
      case "exists?": return $fsExists(receiver.value);
      case "read-text": return $fsReadText(receiver.value, "fs-path:read-text failed");
      case "write-text!": return $fsWriteText(receiver.value, args[0], "fs-path:write-text failed");
      case "read-bytes": return $fsReadBytes(receiver.value, "fs-path:read-bytes failed");
      case "write-bytes!": return $fsWriteBytes(receiver.value, args[0], "fs-path:write-bytes failed");
      case "create-dir-all!": return $fsCreateDirAll(receiver.value, "fs-path:create-dir-all failed");
      case "remove-file!": return $fsRemoveFile(receiver.value, "fs-path:remove-file failed");
      case "rename!": return $fsRename(receiver.value, args[0].value, "fs-path:rename failed");
      case "read-dir": return $fsReadDir(receiver.value, "fs-path:read-dir failed", false);
      case "walk-dir": return $fsReadDir(receiver.value, "fs-path:walk-dir failed", true);
      case "eq?": return $eq(receiver, args[0]);
    }
  }
  if (receiver && receiver.__enum === "calcit.core/Option") {
    switch (method) {
      case "some?": return receiver.tag === "some";
      case "none?": return receiver.tag === "none";
      case "unwrap": return $optionUnwrap(receiver);
      case "unwrap-or": return $optionUnwrapOr(receiver, args[0]);
      case "unwrap-or-else": return $optionUnwrapOrElse(receiver, args[0]);
      case "or": return receiver.tag === "some" ? receiver : args[0];
      case "or-else": return receiver.tag === "some" ? receiver : args[0]();
      case "filter": return $optionFilter(receiver, args[0]);
      case "zip": return $optionZip(receiver, args[0]);
      case "ok-or": return $optionOkOr(receiver, args[0]);
      case "ok-or-else": return $optionOkOrElse(receiver, args[0]);
      case "fold": return $optionFold(receiver, args[0], args[1]);
      case "foldl": return receiver.tag === "some" ? args[1](args[0], $enumAt(receiver, 0)) : args[0];
      case "map": return $optionMap(receiver, args[0]);
      case "and-then": return $optionAndThen(receiver, args[0]);
      case "eq?": return $eq(receiver, args[0]);
    }
  }
  if (receiver && receiver.__enum === "calcit.core/Result") {
    switch (method) {
      case "ok?": return receiver.tag === "ok";
      case "err?": return receiver.tag === "err";
      case "unwrap": return $resultUnwrap(receiver);
      case "unwrap-err": return $resultUnwrapErr(receiver);
      case "unwrap-or": return $resultUnwrapOr(receiver, args[0]);
      case "unwrap-or-else": return $resultUnwrapOrElse(receiver, args[0]);
      case "ok": return receiver.tag === "ok" ? $some($enumAt(receiver, 0)) : $none;
      case "err": return receiver.tag === "err" ? $some($enumAt(receiver, 0)) : $none;
      case "map": return $resultMap(receiver, args[0]);
      case "map-err": return $resultMapErr(receiver, args[0]);
      case "and-then": return $resultAndThen(receiver, args[0]);
      case "or": return $resultOr(receiver, args[0]);
      case "or-else": return $resultOrElse(receiver, args[0]);
      case "fold": return $resultFold(receiver, args[0], args[1]);
      case "eq?": return $eq(receiver, args[0]);
    }
  }
  if (receiver instanceof Uint8Array) {
    switch (method) {
      case "len":
      case "count": return receiver.length;
      case "empty?": return receiver.length === 0;
      case "empty": return new Uint8Array(0);
      case "to-utf8": return $bufferToUtf8(receiver);
      case "to-bytes": return $bufferToBytes(receiver);
      case "get": return $bufferGet(receiver, args[0]);
      case "get-or": return $bufferGetOr(receiver, args[0], args[1]);
      case "slice": return $slice(receiver, args[0], args.length > 1 ? args[1] : $none);
      case "concat": return $bufferConcat(receiver, args[0]);
      case "eq?": return $eq(receiver, args[0]);
    }
  }
  if (Array.isArray(receiver)) {
    switch (method) {
      case "len":
      case "count": return receiver.length;
      case "empty?": return receiver.length === 0;
      case "empty": return [];
      case "max": return $collMax(receiver);
      case "min": return $collMin(receiver);
      case "first": return $listFirst(receiver);
      case "last": return $listLast(receiver);
      case "rest": return receiver.slice(1);
      case "butlast": return receiver.slice(0, -1);
      case "nth":
      case "get": return $nth(receiver, args[0]);
      case "get-or": return $listGetOr(receiver, args[0], args[1]);
      case "slice": return $slice(receiver, args[0], args.length > 1 ? args[1] : $none);
      case "take": return $listTake(receiver, args[0]);
      case "take-last": return $listTakeLast(receiver, args[0]);
      case "drop": return $listDrop(receiver, args[0]);
      case "append": return [...receiver, args[0]];
      case "prepend": return [args[0], ...receiver];
      case "concat": return [].concat(receiver, ...args);
      case "reverse": return $listReverse(receiver);
      case "intersperse":
      case "interpose": return $intersperse(receiver, args[0]);
      case "join-string":
      case "join-str": return $joinString(receiver, args[0]);
      case "apply": return $listApply(receiver, args[0]);
      case "assoc": return $listAssoc(receiver, args[0], args[1]);
      case "update": return $update(receiver, args[0], args[1]);
      case "assoc-before": return $listAssocBefore(receiver, args[0], args[1]);
      case "assoc-after": return $listAssocAfter(receiver, args[0], args[1]);
      case "dissoc": return $listDissoc(receiver, args[0]);
      case "contains?":
      case "contains-index?": return $listContains(receiver, args[0]);
      case "includes?": return $listIncludes(receiver, args[0]);
      case "map": return $listMap(receiver, args[0]);
      case "map-indexed": return $listMapIndexed(receiver, args[0]);
      case "flat-map":
      case "mapcat": return $flatMap(receiver, args[0]);
      case "filter": return $listFilter(receiver, args[0]);
      case "filter-not": return $filterNot(receiver, args[0]);
      case "filter-map": return $filterMap(receiver, args[0]);
      case "fold":
      case "foldl":
      case "reduce": return $listFoldl(receiver, args[0], args[1]);
      case "try-map": return $listTryMap(receiver, args[0]);
      case "try-fold": return $listTryFold(receiver, args[0], args[1]);
      case "each": return $each(receiver, args[0]);
      case "find": return $listFind(receiver, args[0]);
      case "find-index": return $listFindIndex(receiver, args[0]);
      case "index-of": return $listIndexOf(receiver, args[0]);
      case "group-by": return $groupBy(receiver, args[0]);
      case "pairs-map": return $pairsMap(receiver);
      case "to-list": return receiver;
      case "to-set": return $listToSet(receiver);
      case "distinct": return $listDistinct(receiver);
      case "sort": return $listSort(receiver, args.length > 0 ? args[0] : $compare);
      case "sort-by": return $listSortBy(receiver, args[0]);
      case "any?": return $any(receiver, args[0]);
      case "every?": return $every(receiver, args[0]);
      case "eq?": return $eq(receiver, args[0]);
    }
  }
  if (receiver instanceof Set) {
    switch (method) {
      case "len":
      case "count": return receiver.size;
      case "empty?": return receiver.size === 0;
      case "empty": return new Set();
      case "max": return $collMax(receiver);
      case "min": return $collMin(receiver);
      case "contains?":
      case "includes?": return $setHas(receiver, args[0]);
      case "include": return $setInclude(receiver, ...args);
      case "exclude": return $setExclude(receiver, ...args);
      case "union": return $setUnion(receiver, ...args);
      case "difference": return $setDiff(receiver, ...args);
      case "intersection": return $setInter(receiver, ...args);
      case "to-list": return Array.from(receiver);
      case "to-set": return receiver;
      case "map": return $setMap(receiver, args[0]);
      case "filter": return $setFilter(receiver, args[0]);
      case "foldl": return $listFoldl(receiver, args[0], args[1]);
      case "any?": return $any(receiver, args[0]);
      case "every?": return $every(receiver, args[0]);
      case "each": return $each(receiver, args[0]);
      case "destruct": return $setDestruct(receiver);
      case "eq?": return $eq(receiver, args[0]);
    }
  }
  if (receiver instanceof Map) {
    switch (method) {
      case "len":
      case "count": return receiver.size;
      case "empty?": return receiver.size === 0;
      case "empty": return new Map();
      case "get": return $mapGet(receiver, args[0]);
      case "get-or": return $mapGetOr(receiver, args[0], args[1]);
      case "contains?":
      case "contains-key?": return $mapHas(receiver, args[0]);
      case "includes?":
      case "contains-value?": return $mapIncludes(receiver, args[0]);
      case "assoc": return $mapAssoc(receiver, ...args);
      case "upsert": return $mapUpsert(receiver, args[0], args[1], args[2]);
      case "update": return $update(receiver, args[0], args[1]);
      case "dissoc": return $mapDissoc(receiver, ...args);
      case "merge": return $mapMerge(receiver, ...args);
      case "keys": return new Set(receiver.keys());
      case "vals":
      case "values": return Array.from(receiver.values());
      case "distinct-values": return $mapDistinctValues(receiver);
      case "to-list": return Array.from(receiver.entries());
      case "to-pairs": return $toPairs(receiver);
      case "to-map": return receiver;
      case "map": return $mapMap(receiver, args[0]);
      case "map-list": return $mapMapList(receiver, args[0]);
      case "map-list-kv": return $mapMapListKv(receiver, args[0]);
      case "filter": return $mapFilter(receiver, args[0]);
      case "any?": return $any(receiver, args[0]);
      case "every?": return $every(receiver, args[0]);
      case "each": return $each(receiver, args[0]);
      case "filter-map-kv": return $filterMapKv(receiver, args[0]);
      case "foldl": return $listFoldl(receiver, args[0], args[1]);
      case "foldl-kv": return $mapFoldKv(receiver, args[0], args[1]);
      case "destruct": return $mapDestruct(receiver);
      case "eq?": return $eq(receiver, args[0]);
    }
    if (args.length === 0) {
      const hit = $mapFindKey(receiver, Symbol.for(":" + method));
      return hit.found ? receiver.get(hit.key) : null;
    }
  }
  if (typeof receiver === "string") {
    switch (method) {
      case "len":
      case "count": return Array.from(receiver).length;
      case "utf8-byte-count": return $utf8ByteCount(receiver);
      case "empty?": return receiver.length === 0;
      case "blank?": return receiver.trim().length === 0;
      case "trim": return args.length === 0 ? receiver.trim() : $strTrim(receiver, args[0]);
      case "split": return $strSplit(receiver, args[0]);
      case "split-lines": return $splitLines(receiver);
      case "starts-with?": return $startsWith(receiver, args[0]);
      case "ends-with?": return $endsWith(receiver, args[0]);
      case "strip-prefix": return $stripPrefix(receiver, args[0]);
      case "strip-suffix": return $stripSuffix(receiver, args[0]);
      case "includes?": return receiver.includes(args[0]);
      case "contains?":
      case "contains-index?": return $strContains(receiver, args[0]);
      case "replace": return $strReplace(receiver, args[0], args[1]);
      case "slice": return $slice(receiver, args[0], args.length > 1 ? args[1] : $none);
      case "first": return $strFirst(receiver);
      case "last": return $strLast(receiver);
      case "rest": return Array.from(receiver).slice(1).join("");
      case "nth": return $strNthStrict(receiver, args[0]);
      case "get": return $strNth(receiver, args[0]);
      case "find-index": return $strFindIndexOpt(receiver, args[0]);
      case "parse-float": return $parseFloatResult(receiver);
      case "parse-int": return $parseInt(receiver);
      case "parse-cirru": return $tryParseCirru(receiver);
      case "parse-cirru-list": return $tryParseCirruList(receiver);
      case "to-utf8-bytes": return $utf8Encode(receiver);
      case "escape": return JSON.stringify(receiver);
      case "pad-left": return $strPadLeft(receiver, args[0], args[1]);
      case "pad-right": return $strPadRight(receiver, args[0], args[1]);
      case "get-char-code": return $getCharCode(receiver);
      case "to-string": return receiver;
      case "add":
      case "mappend": return $strConcat2(receiver, args[0]);
      case "eq?": return receiver === args[0];
    }
  }
  if (typeof receiver === "number") {
    switch (method) {
      case "add":
      case "mappend": return receiver + args[0];
      case "fract": return $fract(receiver);
      case "rem": return $numberRem(receiver, args[0]);
      case "round": return $round(receiver);
      case "floor": return Math.floor(receiver);
      case "ceil": return Math.ceil(receiver);
      case "sqrt": return Math.sqrt(receiver);
      case "sin": return Math.sin(receiver);
      case "cos": return Math.cos(receiver);
      case "pow": return $pow(receiver, args[0]);
      case "integer?": return Number.isInteger(receiver);
      case "format": return $numberFormat(receiver, args[0]);
      case "to-radix": return $formatRadix(receiver, args[0]);
      case "display-by": return $displayNumberBy(receiver, args[0]);
      case "fits?": return $numberFits(receiver, args[0]);
      case "empty": return 0;
      case "to-string": return $formatNumber(receiver);
      case "eq?": return $eq(receiver, args[0]);
    }
  }
  if (typeof receiver === "boolean" || typeof receiver === "symbol") {
    if (method === "to-string") return $turnStr(receiver);
    if (method === "eq?") return receiver === args[0];
  }
  if (typeof receiver === "function") {
    switch (method) {
      case "map": return $fnMap(receiver, args[0]);
      case "bind": return $fnBind(receiver, args[0]);
      case "apply": return $fnApply(receiver, args[0]);
      case "mappend": return $fnMappend(receiver, args[0]);
      case "eq?": return receiver === args[0];
    }
  }
  if ($isCirruQuote(receiver)) {
    switch (method) {
      case "to-list": return $cirruQuoteToListOpt(receiver);
      case "leaf-text": return $cirruQuoteLeafTextOpt(receiver);
      case "list?": return $cirruQuoteIsList(receiver);
      case "leaf?": return $cirruQuoteIsLeaf(receiver);
      case "eq?": return $eq(receiver, args[0]);
    }
  }
  if (receiver && receiver.__struct === "calcit.core/FfiResponse") {
    switch (method) {
      case "resolve!": return $ffiResponseResolve(receiver, args[0]);
      case "reject!": return $ffiResponseReject(receiver, args[0]);
    }
  }
  if (receiver && receiver.__struct === "calcit.core/FfiTask") {
    switch (method) {
      case "cancel!": return $ffiTaskCancel(receiver);
      case "cancel-with!": return $ffiTaskCancelWith(receiver, args[0]);
    }
  }
  if (receiver && receiver.__enum === "calcit.core/JsonValue") {
    switch (method) {
      case "to-json": return $jsonStringify(receiver);
      case "to-pretty-json": return $jsonPretty(receiver);
      case "eq?": return $eq(receiver, args[0]);
    }
  }
  if (receiver && receiver.__enum === "calcit.core/EdnValue") {
    switch (method) {
      case "to-edn": return $ednFormatValue(receiver);
      case "eq?": return $eq(receiver, args[0]);
    }
  }
  if (receiver && receiver.__kind === "symbol") {
    if (method === "to-string") return receiver.value;
    if (method === "eq?") return Boolean(args[0] && args[0].__kind === "symbol" && receiver.value === args[0].value);
  }
  if ($isStruct(receiver) || $isEnum(receiver)) {
    if (method === "eq?") return $eq(receiver, args[0]);
    if (method === "len" || method === "count") return $count(receiver);
    if ($isStruct(receiver)) {
      if (method === "empty?") return $count(receiver) === 0;
      if (method === "contains?") return $structContains(receiver, args[0]);
      if (method === "contains-field?") return $structContainsField(receiver, args[0]);
      if (method === "to-map") return $structToMap(receiver);
      if (method === "to-pairs") return $toPairs(receiver);
      if (method === "update") return $updateStructBuiltin(receiver, args[0], args[1]);
    }
    if ($isEnum(receiver)) {
      if (method === "contains?") return $enumContains(receiver, args[0]);
      if (method === "contains-index?") return $containsIndex(receiver, args[0]);
      if (method === "nth" || method === "get") return $nth(receiver, args[0]);
      if (method === "assoc") return $enumAssoc(receiver, args[0], args[1]);
      if (method === "update") return $enumAssoc(receiver, args[0], args[1]($tupleNth(receiver, args[0])));
    }
  }
  if (method === "hash" && args.length === 0) return $hash(receiver);
  if (method === "debug" && args.length === 0) return $toStr(receiver);
  if (method === "compare" && args.length === 1) return $compare(receiver, args[0]);
  if (method === "eq?" && args.length === 1) return $eq(receiver, args[0]);
  throw new Error(`Unsupported method .${method} on value`);
}

function $anyBox(value, typeKey, typeHash) {
  return Object.freeze({ __kind: "any", value, typeKey, typeHash });
}

function $anyDowncast(boxed, typeKey, typeHash) {
  if (boxed && boxed.__kind === "any" && boxed.typeHash === typeHash && boxed.typeKey === typeKey) {
    return $some(boxed.value);
  }
  return $none;
}

class $Ref {
  constructor(value, path = "") {
    this.__kind = "ref";
    this.path = path;
    this.value = value;
    this.watches = new Map();
  }
}

function $isRef(v) {
  return v instanceof $Ref || (v !== null && typeof v === "object" && v.__kind === "ref");
}

function $defref(path, initFactory) {
  const reg = (globalThis[Symbol.for("calcit.typed_ir.refs")] ??= new Map());
  if (reg.has(path)) return reg.get(path);
  const cell = new $Ref(initFactory(), path);
  reg.set(path, cell);
  return cell;
}

function $deref(target) {
  if (!$isRef(target)) throw new TypeError("deref expected a Ref");
  return target.value;
}

function $resetRef(target, value) {
  if (!$isRef(target)) throw new TypeError("reset! expected a Ref");
  target.value = value;
  return value;
}

function $swapRef(target, fn, ...args) {
  if (!$isRef(target)) throw new TypeError("swap! expected a Ref");
  if (typeof fn !== "function") throw new TypeError("swap! expected an updater function");
  return $resetRef(target, fn(target.value, ...args));
}

function $raise(msg, site) {
  const err = new Error($toStr(msg));
  if (site) {
    err.calcitSite = site;
    if (globalThis.__CALCIT_DEBUG_RAISE__) {
      console.error(`[calcit] raise at ${site}: ${err.message}`);
    }
  }
  throw err;
}

function $formatNumber(n) {
  if (Object.is(n, -0)) return "-0";
  if (n === Infinity) return "inf";
  if (n === -Infinity) return "-inf";
  const text = n.toString();
  const exponentIndex = text.indexOf("e");
  if (exponentIndex < 0) return text;
  const mantissa = text.slice(0, exponentIndex);
  const exponent = Number(text.slice(exponentIndex + 1));
  const sign = mantissa.startsWith("-") ? "-" : "";
  const unsigned = sign ? mantissa.slice(1) : mantissa;
  const decimalPoint = unsigned.indexOf(".");
  const decimalIndex = (decimalPoint < 0 ? unsigned.length : decimalPoint) + exponent;
  const digits = unsigned.replace(".", "");
  if (decimalIndex <= 0) return `${sign}0.${"0".repeat(-decimalIndex)}${digits}`;
  if (decimalIndex >= digits.length) return `${sign}${digits}${"0".repeat(decimalIndex - digits.length)}`;
  return `${sign}${digits.slice(0, decimalIndex)}.${digits.slice(decimalIndex)}`;
}

function $isCjkCodepoint(cp) {
  return (cp >= 0x4E00 && cp <= 0x9FFF)
    || (cp >= 0x3400 && cp <= 0x4DBF)
    || (cp >= 0x3000 && cp <= 0x303F)
    || (cp >= 0xFF00 && cp <= 0xFFEF)
    || (cp >= 0x20000 && cp <= 0x2CEAF);
}

function $isSimpleCirruChar(cp) {
  return (cp >= 48 && cp <= 57) || (cp >= 65 && cp <= 90) || (cp >= 97 && cp <= 122)
    || cp === 45 || cp === 63 || cp === 46 || cp === 36 || cp === 44 || cp === 39
    || $isCjkCodepoint(cp);
}

function $isSimpleCirruStr(s) {
  for (let i = 0; i < s.length; ) {
    const cp = s.codePointAt(i);
    if (!$isSimpleCirruChar(cp)) return false;
    i += cp > 0xffff ? 2 : 1;
  }
  return true;
}

function $escapeCalcitStr(s) {
  let out = "\"|";
  for (let i = 0; i < s.length; ) {
    const cp = s.codePointAt(i);
    const ch = String.fromCodePoint(cp);
    i += cp > 0xffff ? 2 : 1;
    if ($isSimpleCirruChar(cp)) {
      out += ch;
    } else if (cp === 0x09) out += "\\t";
    else if (cp === 0x0a) out += "\\n";
    else if (cp === 0x0d) out += "\\r";
    else if (cp === 0x22) out += "\\\"";
    else if (cp === 0x5c) out += "\\\\";
    else if (cp >= 0x20 && cp <= 0x7e) out += ch;
    else out += `\\u{${cp.toString(16)}}`;
  }
  return out + "\"";
}

function $display(v) {
  if (v === null) return "nil";
  if (v === undefined) return "&unit";
  if (typeof v === "boolean") return String(v);
  if (typeof v === "number") return $formatNumber(v);
  if (typeof v === "string") {
    if ($isSimpleCirruStr(v)) return "|" + v;
    return $escapeCalcitStr(v);
  }
  if (typeof v === "symbol") return Symbol.keyFor(v) ?? v.toString();
  if (v && v.__kind === "symbol") return "'" + v.value;
  if ($isCirruQuote(v)) return `(&cirru-quote ${JSON.stringify(v.node)})`;
  if (v && v.__kind === "struct-def") return `(&struct ${v.shortName ?? v.name})`;
  if (v && v.__kind === "enum-def") return `(&enum ${v.shortName ?? v.name})`;
  if (v && v.__kind === "union-def") return `(&union ${v.shortName ?? v.name})`;
  if (v && v.__kind === "trait-def") return `(&trait ${v.shortName ?? v.name})`;
  if (v && v.__kind === "impl-def") return `(&impl ${v.name})`;
  if (typeof v === "function") return v.name ? `(&fn ${v.name})` : "(&fn)";
  if (v instanceof Uint8Array) {
    if (v.length === 0) return "(&buffer)";
    if (v.length > 8) {
      const head = Array.from(v.subarray(0, 8), (b) => b.toString(16).padStart(2, "0")).join(" ");
      return `(&buffer ${head} ..+${v.length - 8})`;
    }
    return "(&buffer " + Array.from(v, (b) => b.toString(16).padStart(2, "0")).join(" ") + ")";
  }
  if ($isRef(v)) return `(&ref ${v.path || ""} ...)`.replace("  ", " ");
  if (Array.isArray(v)) {
    if (v.__bufList) return `(&buf-list count=${v.length})`;
    return "([]" + v.map((x) => " " + $display(x)).join("") + ")";
  }
  if (v instanceof Set) {
    const sorted = Array.from(v).sort($compare);
    return "(#{}" + sorted.map((x) => " " + $display(x)).join("") + ")";
  }
  if (v instanceof Map) {
    const sorted = Array.from(v.entries()).sort(([a], [b]) => $compare(a, b));
    return "({}" + sorted.map(([k, val]) => ` (${$display(k)} ${$display(val)})`).join("") + ")";
  }
  if ($isStruct(v)) {
    const full = v.__struct;
    const short = full.includes("/") ? full.slice(full.indexOf("/") + 1) : full;
    const head = short === "_" || short === "AnonymousStruct" ? "(%{} _" : `(%{} '${short}`;
    const keys = Object.keys(v).filter((k) => k !== "__struct").sort();
    return head + keys.map((k) => ` (:${k} ${$display(v[k])})`).join("") + ")";
  }
  if ($isEnum(v)) {
    const full = v.__enum;
    const short = full === "AnonymousEnum" ? "_" : "'" + (full.includes("/") ? full.slice(full.indexOf("/") + 1) : full);
    const n = $enumArity(v);
    let out = `(%:: ${short} :${v.tag}`;
    for (let i = 0; i < n; i++) out += " " + $display($enumAt(v, i));
    return out + ")";
  }
  if (v && v.__kind === "dyn") {
    const short = v.trait.includes("/") ? v.trait.slice(v.trait.lastIndexOf("/") + 1) : v.trait;
    return `(&dyn ${short})`;
  }
  if (v && v.__kind === "any") {
    return "(&any-box)";
  }
  return String(v);
}

const $fnInc = ($x) => $x + 1;
const $fnDec = ($x) => $x - 1;
const $fnNegate = ($x) => -$x;
const $fnIdentity = ($x) => $x;
function $fnMap(f, g) {
  return ($x) => f(g($x));
}
function $fnBind(m, f) {
  return ($x) => f(m($x), $x);
}
function $fnApply(f, g) {
  return ($x) => g($x, f($x));
}
function $mappend(a, b) {
  if (Array.isArray(a) && Array.isArray(b)) return a.concat(b);
  if (a instanceof Map && b instanceof Map) return $mapMerge(a, b);
  if (a instanceof Set && b instanceof Set) return $setUnion(a, b);
  if (typeof a === "string" && typeof b === "string") return a + b;
  if (typeof a === "number" && typeof b === "number") return a + b;
  if (typeof a === "function" && typeof b === "function") return $fnMappend(a, b);
  if ($isStruct(a) || $isEnum(a) || (a && a.__kind === "dyn")) {
    return $callMethod(a, "mappend", b);
  }
  throw new TypeError(`mappend requires matching monoidal values, got ${$typeLabel(a)} and ${$typeLabel(b)}`);
}
function $fnMappend(f, g) {
  if (typeof f !== "function" || typeof g !== "function") {
    throw new TypeError("&fn:mappend expected two functions");
  }
  return ($x) => {
    const v1 = f($x);
    const v2 = g($x);
    return $mappend(v1, v2);
  };
}
function $formatToLisp(v) {
  if (Array.isArray(v) && !v.__bufList) {
    return "(" + v.map($formatToLisp).join(" ") + ")";
  }
  if (v !== null && typeof v === "object" && v.__kind === "symbol") {
    return v.value;
  }
  return $display(v);
}
function $noneVal() {
  return new $Enum0("calcit.core/Option", "none");
}
function $round(x) {
  if (!Number.isFinite(x) || x === 0) return x;
  return x < 0 ? -Math.round(-x) : Math.round(x);
}
function $pow(a, b) {
  if (a === 1 || (a === -1 && (b === Infinity || b === -Infinity))) return 1;
  return Math.pow(a, b);
}
function $numberRem(a, b) {
  if (!Number.isSafeInteger(a) || !Number.isSafeInteger(b)) {
    throw new Error(`&number:rem requires safe integers, but received: ${$formatNumber(a)} ${$formatNumber(b)}`);
  }
  if (b === 0) throw new Error("&number:rem divisor must not be zero");
  return (a % b) + 0;
}
function $numberRemConst(a, b) {
  if (!Number.isSafeInteger(a)) {
    throw new Error(`&number:rem requires safe integers, but received: ${$formatNumber(a)} ${$formatNumber(b)}`);
  }
  return (a % b) + 0;
}
function $numberFormat(a, n) {
  if (!Number.isInteger(n) || n < 0 || n > 100) {
    throw new Error(`&number:format expected 0 to 100 digits, but received: ${n}`);
  }
  return a.toFixed(n);
}
function $assertI32(x, op) {
  if (!Number.isInteger(x) || x < -2147483648 || x > 4294967295) {
    throw new Error(`${op} expected 32-bit integer (-2147483648..=4294967295), got ${x}`);
  }
}
function $bitOp(a, b, op) {
  $assertI32(a, op);
  $assertI32(b, op);
  switch (op) {
    case "&": return a & b;
    case "|": return a | b;
    case "^": return a ^ b;
    case "<<": return a << b;
    case ">>>": return a >>> b;
    case "imul": return Math.imul(a, b);
    default: return a >> b;
  }
}
function $bitNot(a) {
  $assertI32(a, "bit-not");
  return ~a;
}

function $toStr(v) {
  if (v === null) return "";
  if (typeof v === "string") return v;
  return $display(v);
}
function $strConcat2(a, b) {
  if (a === null || b === null) throw new TypeError("&str:concat does not accept nil");
  return $toStr(a) + $toStr(b);
}
function $strMulti(...xs) {
  if (xs.length === 0) return "";
  if (xs.length === 1) return $toStr(xs[0]);
  for (const x of xs) {
    if (x === null) throw new TypeError("str does not accept nil in multi-argument form");
  }
  return xs.map($toStr).join("");
}
function $strSpaced(...xs) {
  return xs.filter((x) => x !== null).map($toStr).join(" ");
}
function $nativeStrSpaced(head, ...xs) {
  if (xs.length === 0) return "";
  return (head ? "" : " ") + xs.map($toStr).join(" ");
}

function $toLispyString(...xs) {
  return xs.map((x) => $display(x)).join(" ");
}

function $turnStr(v) {
  if (v === null) throw new TypeError("&turn-string does not accept nil");
  if (typeof v === "symbol") {
    const key = Symbol.keyFor(v);
    return key !== undefined ? key.replace(/^:/, "") : v.toString();
  }
  if (v !== null && typeof v === "object" && v.__kind === "symbol") {
    return v.value;
  }
  return $toStr(v);
}

function $toStringTrait(v) {
  if (v === null) throw new TypeError("cannot find impl for trait :ToString on nil");
  if (v === undefined) throw new TypeError("cannot find impl for trait :ToString on unit");
  if (v && v.__kind === "dyn") {
    const fn = $implMethod(v.vtable, "to-string");
    if (typeof fn === "function") return fn(v.value);
  }
  const typeName = $typeNameOf(v);
  if (typeName) {
    const table = $implsByType.get(typeName);
    const vtable = table && (table.get("calcit.core/ToString") ?? table.get("ToString"));
    const fn = $implMethod(vtable, "to-string");
    if (typeof fn === "function") {
      return fn(v);
    }
    throw new TypeError(`cannot find impl for trait :ToString on ${typeName}`);
  }
  return $turnStr(v);
}

function $eq(a, b) {
  if (a === b || (Number.isNaN(a) && Number.isNaN(b))) return true;
  if (a === null || b === null || typeof a !== "object" || typeof b !== "object") return false;
  if (Array.isArray(a) && Array.isArray(b)) {
    if (a.length !== b.length) return false;
    for (let i = 0; i < a.length; i++) if (!$eq(a[i], b[i])) return false;
    return true;
  }
  if (a instanceof Set && b instanceof Set) {
    if (a.size !== b.size) return false;
    for (const item of a) if (!$setHas(b, item)) return false;
    return true;
  }
  if (a instanceof Map && b instanceof Map) {
    if (a.size !== b.size) return false;
    for (const [k, v] of a) {
      const hit = $mapFindKey(b, k);
      if (!hit.found || !$eq(v, b.get(hit.key))) return false;
    }
    return true;
  }
  if (a instanceof Uint8Array && b instanceof Uint8Array) {
    if (a.length !== b.length) return false;
    for (let i = 0; i < a.length; i++) if (a[i] !== b[i]) return false;
    return true;
  }
  if ("__enum" in a && "__enum" in b) {
    const sameTag = ("tagVal" in a || "tagVal" in b)
      ? $eq(a.tagVal !== undefined ? a.tagVal : Symbol.for(":" + a.tag), b.tagVal !== undefined ? b.tagVal : Symbol.for(":" + b.tag))
      : a.tag === b.tag;
    if (!sameTag) return false;
    const na = $enumArity(a);
    if (na !== $enumArity(b)) return false;
    for (let i = 0; i < na; i++) {
      if (!$eq($enumAt(a, i), $enumAt(b, i))) return false;
    }
    return true;
  }
  if ($isCirruQuote(a) || $isCirruQuote(b)) {
    return $isCirruQuote(a) && $isCirruQuote(b) && $eq(a.node, b.node);
  }
  if ("__struct" in a && "__struct" in b) {
    if (a.__struct !== b.__struct) return false;
    const keysA = Object.keys(a);
    const keysB = Object.keys(b);
    if (keysA.length !== keysB.length) return false;
    for (const k of keysA) if (!$eq(a[k], b[k])) return false;
    return true;
  }
  if ("__kind" in a && "__kind" in b) {
    if (a.__kind !== b.__kind) return false;
    if (a.__kind === "symbol") return a.value === b.value;
    if (a.__kind === "any") {
      return a.typeHash === b.typeHash && a.typeKey === b.typeKey && $eq(a.value, b.value);
    }
    if (a.__kind === "dyn") {
      return a.trait === b.trait && $eq(a.value, b.value);
    }
    if (a.__kind === "trait-def") {
      return $eq($traitCmpKeyFromObj(a), $traitCmpKeyFromObj(b));
    }
    if (a.__kind === "struct-def" || a.__kind === "enum-def" || a.__kind === "union-def") {
      return $eq(a.cmpKey ?? a.name, b.cmpKey ?? b.name);
    }
    if (a.__kind === "impl-def") {
      if (!$eq(a.cmpKey, b.cmpKey)) return false;
      for (const f of a.fields ?? []) {
        if (!$eq($implMethod(a, f), $implMethod(b, f))) return false;
      }
      return true;
    }
  }
  return false;
}

function $cmpRank(v) {
  if (v === null) return 0;
  if (v === undefined) return 1;
  if (typeof v === "boolean") return 2;
  if (typeof v === "number") return 3;
  if (v !== null && typeof v === "object" && v.__kind === "symbol") return 3.5;
  if (typeof v === "symbol") return 4;
  if (typeof v === "string") return 5;
  if ($isCirruQuote(v)) return 5.5;
  if ($isRef(v)) return 6;
  if ($isEnum(v)) return 7;
  if (v instanceof Uint8Array) return 8;
  if (Array.isArray(v)) return 9;
  if (v instanceof Set) return 10;
  if (v instanceof Map) return 11;
  if ($isStruct(v)) return 12;
  if (v !== null && typeof v === "object" && v.__kind === "struct-def") return 12.2;
  if (v !== null && typeof v === "object" && v.__kind === "enum-def") return 12.4;
  if (v !== null && typeof v === "object" && v.__kind === "union-def") return 12.6;
  if (v !== null && typeof v === "object" && v.__kind === "trait-def") return 12.8;
  if (v !== null && typeof v === "object" && v.__kind === "dyn") return 14;
  if (v !== null && typeof v === "object" && v.__kind === "impl-def") return 14.2;
  if (v !== null && typeof v === "object" && v.__kind === "any") return 14.5;
  if (typeof v === "function") return 15;
  return 16;
}

function $cmpCirruNode(a, b) {
  const aLeaf = typeof a === "string";
  const bLeaf = typeof b === "string";
  if (aLeaf && bLeaf) return $cmpUnicode(a, b);
  if (aLeaf !== bLeaf) return aLeaf ? -1 : 1;
  const len = Math.min(a.length, b.length);
  for (let i = 0; i < len; i++) {
    const c = $cmpCirruNode(a[i], b[i]);
    if (c !== 0) return c;
  }
  return a.length < b.length ? -1 : (a.length > b.length ? 1 : 0);
}

function $compare(a, b) {
  if (Object.is(a, b)) return 0;
  const ra = $cmpRank(a);
  const rb = $cmpRank(b);
  if (ra !== rb) return ra < rb ? -1 : 1;
  switch (ra) {
    case 0:
    case 1:
      return 0;
    case 2:
      return a === b ? 0 : (a ? 1 : -1);
    case 3: {
      const nanA = Number.isNaN(a);
      const nanB = Number.isNaN(b);
      if (nanA && nanB) return 0;
      if (nanA) return 1;
      if (nanB) return -1;
      if (a === 0 && b === 0) return 0;
      return a < b ? -1 : (a > b ? 1 : 0);
    }
    case 3.5:
      return $cmpUnicode(a.value, b.value);
    case 4: {
      const sa = (Symbol.keyFor(a) ?? String(a)).replace(/^:/, "");
      const sb = (Symbol.keyFor(b) ?? String(b)).replace(/^:/, "");
      return $cmpUnicode(sa, sb);
    }
    case 5:
      return $cmpUnicode(a, b);
    case 5.5:
      return $cmpCirruNode(a.node, b.node);
    case 6:
      return $compare(a.value, b.value);
    case 7: {
      const tc = $cmpUnicode(String(a.tag), String(b.tag));
      if (tc !== 0) return tc;
      const na = $enumArity(a);
      const nb = $enumArity(b);
      const len = Math.min(na, nb);
      for (let i = 0; i < len; i++) {
        const c = $compare($enumAt(a, i), $enumAt(b, i));
        if (c !== 0) return c;
      }
      return na < nb ? -1 : (na > nb ? 1 : 0);
    }
    case 8: {
      const len = Math.min(a.length, b.length);
      for (let i = 0; i < len; i++) {
        if (a[i] !== b[i]) return a[i] < b[i] ? -1 : 1;
      }
      return a.length < b.length ? -1 : (a.length > b.length ? 1 : 0);
    }
    case 9: {
      const len = Math.min(a.length, b.length);
      for (let i = 0; i < len; i++) {
        const c = $compare(a[i], b[i]);
        if (c !== 0) return c;
      }
      return a.length < b.length ? -1 : (a.length > b.length ? 1 : 0);
    }
    case 10: {
      if (a.size !== b.size) return a.size < b.size ? -1 : 1;
      const sa = Array.from(a).sort($compare);
      const sb = Array.from(b).sort($compare);
      return $compare(sa, sb);
    }
    case 11: {
      if (a.size !== b.size) return a.size < b.size ? -1 : 1;
      const ea = Array.from(a.entries()).sort((x, y) => $compare(x[0], y[0]));
      const eb = Array.from(b.entries()).sort((x, y) => $compare(x[0], y[0]));
      for (let i = 0; i < ea.length; i++) {
        const kc = $compare(ea[i][0], eb[i][0]);
        if (kc !== 0) return kc;
        const vc = $compare(ea[i][1], eb[i][1]);
        if (vc !== 0) return vc;
      }
      return 0;
    }
    case 12: {
      if (a.__struct !== b.__struct) return a.__struct < b.__struct ? -1 : 1;
      const keys = Object.keys(a).filter((k) => k !== "__struct").sort();
      for (const k of keys) {
        const c = $compare(a[k], b[k]);
        if (c !== 0) return c;
      }
      return 0;
    }
    case 12.2:
    case 12.4:
    case 12.6:
      return $compare(a.cmpKey ?? a.name, b.cmpKey ?? b.name);
    case 12.8:
      return $compare($traitCmpKeyFromObj(a), $traitCmpKeyFromObj(b));
    case 14:
      if (a.trait !== b.trait) return a.trait < b.trait ? -1 : 1;
      return $compare(a.value, b.value);
    case 14.2: {
      const c = $compare(a.cmpKey, b.cmpKey);
      if (c !== 0) return c;
      for (const f of a.fields ?? []) {
        const fc = $compare($implMethod(a, f), $implMethod(b, f));
        if (fc !== 0) return fc;
      }
      return 0;
    }
    case 14.5: {
      const ka = `${a.typeKey}#${a.typeHash}`;
      const kb = `${b.typeKey}#${b.typeHash}`;
      if (ka !== kb) return ka < kb ? -1 : 1;
      return $compare(a.value, b.value);
    }
    case 15: {
      const sa = $toStr(a);
      const sb = $toStr(b);
      if (sa !== sb) return sa < sb ? -1 : 1;
      const ida = $fnId(a);
      const idb = $fnId(b);
      return ida < idb ? -1 : (ida > idb ? 1 : 0);
    }
    default: {
      const sa = $toStr(a);
      const sb = $toStr(b);
      return sa < sb ? -1 : (sa > sb ? 1 : 0);
    }
  }
}

function $cmpUnicode(a, b) {
  if (a === b) return 0;
  let ia = 0;
  let ib = 0;
  while (ia < a.length && ib < b.length) {
    const ca = a.codePointAt(ia);
    const cb = b.codePointAt(ib);
    if (ca !== cb) return ca < cb ? -1 : 1;
    ia += ca > 0xffff ? 2 : 1;
    ib += cb > 0xffff ? 2 : 1;
  }
  return ia < a.length ? 1 : (ib < b.length ? -1 : 0);
}

function $fract(n) {
  return n - Math.floor(n);
}

function $strContains(s, idx) {
  if (!Number.isInteger(idx) || idx < 0) {
    throw new Error("&str:contains? expected a valid index, but received: " + String(idx));
  }
  return idx < Array.from(s).length;
}

function $listContains(xs, idx) {
  return Number.isInteger(idx) && idx >= 0 && idx < xs.length;
}

function $isStruct(v) {
  return v !== null && typeof v === "object" && "__struct" in v;
}

function $strFirst(s) {
  const chars = Array.from(s);
  return chars.length === 0 ? $none : $some(chars[0]);
}

function $strNth(s, idx) {
  if (!Number.isInteger(idx) || idx < 0) return $none;
  const chars = Array.from(s);
  return idx < chars.length ? $some(chars[idx]) : $none;
}

function $strNthStrict(s, idx) {
  if (!Number.isInteger(idx) || idx < 0) {
    throw new Error("&str:nth expected a valid index, but received: " + String(idx));
  }
  const chars = Array.from(s);
  return idx < chars.length ? $some(chars[idx]) : $none;
}

function $mapEntries(m) {
  const out = [];
  for (const [k, v] of m.entries()) {
    out.push(Object.freeze({ __struct: "calcit.core/MapEntry", key: k, value: v }));
  }
  return out;
}

function $listFirst(xs) {
  return xs.length === 0 ? $none : $some(xs[0]);
}

function $listLast(xs) {
  return xs.length === 0 ? $none : $some(xs[xs.length - 1]);
}

function $listNthStrict(xs, idx) {
  if (!Number.isInteger(idx) || idx < 0 || idx >= xs.length) {
    throw new RangeError(`&list:nth invalid or out-of-bounds index ${idx} for length ${xs.length}`);
  }
  return xs[idx];
}

function $listSliceStrict(xs, start, end) {
  if (!Number.isInteger(start) || start < 0) {
    throw new RangeError(`&list:slice invalid start index ${start}`);
  }
  const stop = end === undefined ? xs.length : end;
  if (!Number.isInteger(stop) || stop < 0) {
    throw new RangeError(`&list:slice invalid end index ${stop}`);
  }
  if (start > stop) {
    throw new RangeError(`Invalid slice range ${start}..${stop}`);
  }
  if (stop > xs.length) {
    throw new RangeError(`Slice range too large ${stop} for list of size ${xs.length}`);
  }
  return xs.slice(start, stop);
}

function $listAssoc(xs, idx, val) {
  if (!Number.isInteger(idx) || idx < 0 || idx >= xs.length) {
    throw new RangeError(`&list:assoc index ${idx} out of bounds for length ${xs.length}`);
  }
  const next = xs.slice();
  next[idx] = val;
  return next;
}

function $listAssocCow(xs, owned, idx, val) {
  if (!Number.isInteger(idx) || idx < 0 || idx >= xs.length) {
    throw new RangeError(`&list:assoc index ${idx} out of bounds for length ${xs.length}`);
  }
  const next = owned ? xs : xs.slice();
  next[idx] = val;
  return next;
}

function $listDissoc(xs, idx) {
  if (!Number.isInteger(idx) || idx < 0 || idx >= xs.length) {
    throw new RangeError(`&list:dissoc index ${idx} out of bounds for length ${xs.length}`);
  }
  return xs.slice(0, idx).concat(xs.slice(idx + 1));
}

function $range(a, b, step) {
  const start = b === undefined ? 0 : a;
  const end = b === undefined ? a : b;
  const s = step === undefined ? 1 : step;
  if (typeof start !== "number" || typeof end !== "number" || typeof s !== "number"
      || !Number.isFinite(start) || !Number.isFinite(end) || !Number.isFinite(s)) {
    throw new Error("&list:range expected finite numbers for base, bound, and step");
  }
  if (start === end) return [];
  if (s === 0 || (end > start && s < 0) || (end < start && s > 0)) {
    throw new Error("&list:range cannot construct list with a step of 0 or invalid step direction");
  }
  const maxRangeLen = 16777216;
  const est = ((start < 0) !== (end < 0))
    ? Math.ceil(Math.abs(start) / Math.abs(s) + Math.abs(end) / Math.abs(s))
    : Math.ceil((end - start) / s);
  if (!Number.isFinite(est) || est > maxRangeLen) {
    throw new Error(`&list:range result is too large: more than ${maxRangeLen} elements`);
  }
  const out = [];
  let i = start;
  if (s > 0) {
    while (i < end) {
      if (out.length >= maxRangeLen) throw new Error(`&list:range result is too large: more than ${maxRangeLen} elements`);
      out.push(i);
      const next = i + s;
      if (next === i) throw new Error("&list:range step does not advance the current value");
      i = next;
    }
  } else {
    while (i > end) {
      if (out.length >= maxRangeLen) throw new Error(`&list:range result is too large: more than ${maxRangeLen} elements`);
      out.push(i);
      const next = i + s;
      if (next === i) throw new Error("&list:range step does not advance the current value");
      i = next;
    }
  }
  return out;
}

function $isPrimitiveKey(k) {
  return k === null || (typeof k !== "object" && typeof k !== "function");
}

function $structContains(s, k) {
  const key = typeof k === "symbol"
    ? (Symbol.keyFor(k) ?? "").replace(/^:/, "")
    : (k !== null && typeof k === "object" && k.__kind === "symbol" ? k.value : String(k));
  return key !== "__struct" && Object.prototype.hasOwnProperty.call(s, key);
}

function $mapFindKey(m, k) {
  if ($isPrimitiveKey(k)) {
    return m.has(k) ? { found: true, key: k } : { found: false, key: undefined };
  }
  for (const existing of m.keys()) {
    if ($eq(existing, k)) return { found: true, key: existing };
  }
  return { found: false, key: undefined };
}

function $mapHas(m, k) {
  return $mapFindKey(m, k).found;
}

function $mapGet(m, k) {
  const hit = $mapFindKey(m, k);
  return hit.found ? $some(m.get(hit.key)) : $none;
}

function $mapGetPrim(m, k) {
  return m.has(k) ? $some(m.get(k)) : $none;
}

function $mapGetPrimOr(m, k, fallback) {
  return m.has(k) ? m.get(k) : fallback;
}

function $mapAssocPrim(m, ...kvs) {
  const next = new Map(m);
  for (let i = 0; i < kvs.length; i += 2) {
    next.set(kvs[i], kvs[i + 1]);
  }
  return next;
}

function $mapDissocPrim(m, ...keys) {
  const next = new Map(m);
  for (const k of keys) {
    next.delete(k);
  }
  return next;
}

function $mapIncludes(m, v) {
  for (const val of m.values()) {
    if ($eq(val, v)) return true;
  }
  return false;
}

function $mapAssoc(m, ...kvs) {
  const next = new Map(m);
  for (let i = 0; i < kvs.length; i += 2) {
    const k = kvs[i];
    const v = kvs[i + 1];
    const hit = $mapFindKey(next, k);
    next.set(hit.found ? hit.key : k, v);
  }
  return next;
}

function $mapAssocCow(m, owned, ...kvs) {
  const next = owned ? m : new Map(m);
  for (let i = 0; i < kvs.length; i += 2) {
    const k = kvs[i];
    const v = kvs[i + 1];
    const hit = $mapFindKey(next, k);
    next.set(hit.found ? hit.key : k, v);
  }
  return next;
}

function $mapDissoc(m, ...keys) {
  const next = new Map(m);
  for (const k of keys) {
    const hit = $mapFindKey(next, k);
    if (hit.found) next.delete(hit.key);
  }
  return next;
}

function $mapDissocCow(m, owned, ...keys) {
  const next = owned ? m : new Map(m);
  for (const k of keys) {
    const hit = $mapFindKey(next, k);
    if (hit.found) next.delete(hit.key);
  }
  return next;
}

function $mapMerge(base, ...others) {
  if ($isStruct(base)) {
    const patch = {};
    for (const m of others) {
      for (const [k, v] of m) {
        const field = typeof k === "symbol" ? (Symbol.keyFor(k) ?? "").replace(/^:/, "") : String(k);
        if (!Object.prototype.hasOwnProperty.call(base, field) || field === "__struct") {
          throw new Error(`&map:merge invalid field \`${field}\` for struct ${base.__struct}`);
        }
        Object.defineProperty(patch, field, {
          value: v,
          enumerable: true,
          configurable: true,
          writable: true,
        });
      }
    }
    return $cloneStruct(base, patch);
  }
  const next = new Map(base);
  for (const m of others) {
    for (const [k, v] of m) {
      const hit = $mapFindKey(next, k);
      next.set(hit.found ? hit.key : k, v);
    }
  }
  return next;
}

function $mapMergePrimCow(base, owned, ...others) {
  const next = owned ? base : new Map(base);
  for (const m of others) {
    for (const [k, v] of m) {
      next.set(k, v);
    }
  }
  return next;
}

function $mapMergeCow(base, owned, ...others) {
  const next = owned ? base : new Map(base);
  for (const m of others) {
    for (const [k, v] of m) {
      const hit = $mapFindKey(next, k);
      next.set(hit.found ? hit.key : k, v);
    }
  }
  return next;
}

function $setHas(s, x) {
  if ($isPrimitiveKey(x)) return s.has(x);
  for (const item of s) {
    if ($eq(item, x)) return true;
  }
  return false;
}

function $setInclude(s, ...xs) {
  const next = new Set(s);
  for (const x of xs) {
    if (!$setHas(next, x)) next.add(x);
  }
  return next;
}

function $setIncludeCow(s, owned, ...xs) {
  const next = owned ? s : new Set(s);
  for (const x of xs) {
    if (!$setHas(next, x)) next.add(x);
  }
  return next;
}

function $setExclude(s, ...xs) {
  const next = new Set(s);
  for (const x of xs) {
    if ($isPrimitiveKey(x)) {
      next.delete(x);
    } else {
      for (const item of next) {
        if ($eq(item, x)) {
          next.delete(item);
          break;
        }
      }
    }
  }
  return next;
}

function $setExcludeCow(s, owned, ...xs) {
  const next = owned ? s : new Set(s);
  for (const x of xs) {
    if ($isPrimitiveKey(x)) {
      next.delete(x);
    } else {
      for (const item of next) {
        if ($eq(item, x)) {
          next.delete(item);
          break;
        }
      }
    }
  }
  return next;
}

function $setUnion(base, ...others) {
  const next = new Set(base);
  for (const b of others) {
    for (const x of b) {
      if (!$setHas(next, x)) next.add(x);
    }
  }
  return next;
}

function $setDiff(base, ...others) {
  let current = new Set(base);
  for (const b of others) {
    const next = new Set();
    for (const x of current) if (!$setHas(b, x)) next.add(x);
    current = next;
  }
  return current;
}

function $setInter(base, ...others) {
  let current = new Set(base);
  for (const b of others) {
    const next = new Set();
    for (const x of current) if ($setHas(b, x)) next.add(x);
    current = next;
  }
  return current;
}

let $textEncoder = null;
let $fatalUtf8Decoder = null;

function $utf8Encode(s) {
  if (typeof s !== "string") throw new TypeError(`&buffer:from-utf8 expected a String, got ${$toStr(s)}`);
  if (!$textEncoder) $textEncoder = new TextEncoder();
  return $textEncoder.encode(s);
}

function $utf8ByteCount(s) {
  return $utf8Encode(s).length;
}

function $buffer(...xs) {
  const out = new Uint8Array(xs.length);
  for (let i = 0; i < xs.length; i++) {
    const x = xs[i];
    if (typeof x === "number") {
      out[i] = Math.min(255, Math.max(0, Math.round(x)));
    } else if (typeof x === "string") {
      if (x.length !== 2 || !/^[0-9a-fA-F]{2}$/.test(x)) {
        throw new Error(`&buffer expected a length 2 hex string, but received: ${x}`);
      }
      out[i] = Number.parseInt(x, 16);
    } else {
      throw new Error(`&buffer expected a number or hex string, but received: ${$toStr(x)}`);
    }
  }
  return out;
}

function $bufferToUtf8(bytes) {
  if (!(bytes instanceof Uint8Array)) {
    throw new TypeError(`&buffer:to-utf8 expected a Buffer, got ${$toStr(bytes)}`);
  }
  try {
    if (!$fatalUtf8Decoder) {
      $fatalUtf8Decoder = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true });
    }
    return $ok($fatalUtf8Decoder.decode(bytes));
  } catch (cause) {
    const msg = cause instanceof Error ? cause.message : String(cause);
    return $err(`invalid UTF-8 bytes: ${msg}`);
  }
}

function $bufferFromBytes(xs) {
  if (!Array.isArray(xs)) {
    throw new TypeError(`&buffer:from-bytes expected a List, got ${$toStr(xs)}`);
  }
  const out = new Uint8Array(xs.length);
  for (let i = 0; i < xs.length; i++) {
    const x = xs[i];
    if (typeof x !== "number") {
      throw new TypeError(`&buffer:from-bytes expected a List of numbers, got ${$toStr(x)}`);
    }
    out[i] = Math.min(255, Math.max(0, Math.round(x)));
  }
  return out;
}

function $bufferToBytes(bytes) {
  if (!(bytes instanceof Uint8Array)) {
    throw new TypeError(`&buffer:to-bytes expected a Buffer, got ${$toStr(bytes)}`);
  }
  const out = new Array(bytes.length);
  for (let i = 0; i < bytes.length; i++) {
    out[i] = bytes[i];
  }
  return out;
}

function $bufferGet(bytes, idx) {
  if (!(bytes instanceof Uint8Array)) {
    throw new TypeError(`&buffer:get expected a Buffer, got ${$toStr(bytes)}`);
  }
  if (typeof idx !== "number") {
    throw new TypeError(`&buffer:get expected a Number index, got ${$toStr(idx)}`);
  }
  if (Number.isInteger(idx) && idx >= 0 && idx < bytes.length) {
    return $some(bytes[idx]);
  }
  return $none;
}

function $bufferGetOr(bytes, idx, fallback) {
  if (!(bytes instanceof Uint8Array)) {
    throw new TypeError(`&buffer:get expected a Buffer, got ${$toStr(bytes)}`);
  }
  if (typeof idx !== "number") {
    throw new TypeError(`&buffer:get expected a Number index, got ${$toStr(idx)}`);
  }
  return (Number.isInteger(idx) && idx >= 0 && idx < bytes.length) ? bytes[idx] : fallback;
}

function $bufferSlice(bytes, start, end) {
  if (!(bytes instanceof Uint8Array)) {
    throw new TypeError(`&buffer:slice expected a Buffer, got ${$toStr(bytes)}`);
  }
  if (typeof start !== "number" || !Number.isInteger(start) || start < 0) {
    throw new Error("&buffer:slice expected a valid index, but received: " + String(start));
  }
  if (end === undefined) return bytes.slice(start);
  if (typeof end !== "number" || !Number.isInteger(end) || end < 0) {
    throw new Error("&buffer:slice expected a valid index, but received: " + String(end));
  }
  if (start >= end) return new Uint8Array(0);
  return bytes.slice(start, end);
}

function $bufferConcat(a, b) {
  if (!(a instanceof Uint8Array)) {
    throw new TypeError(`&buffer:concat expected a Buffer, got ${$toStr(a)}`);
  }
  if (!(b instanceof Uint8Array)) {
    throw new TypeError(`&buffer:concat expected a Buffer, got ${$toStr(b)}`);
  }
  const out = new Uint8Array(a.length + b.length);
  out.set(a, 0);
  out.set(b, a.length);
  return out;
}

function $mapUpsert(m, k, defaultVal, updater) {
  const hit = $mapFindKey(m, k);
  if (hit.found) {
    return $mapAssoc(m, k, updater(m.get(hit.key)));
  }
  return $mapAssoc(m, k, defaultVal);
}

function $parseIntRadix(s, radix) {
  if (typeof radix !== "number" || !Number.isInteger(radix) || radix < 2 || radix > 36) {
    return $err(`parse-int-radix: radix must be an integer in 2..=36, got: ${$toStr(radix)}`);
  }
  if (typeof s !== "string" || s.length === 0) {
    return $err("parse-int-radix: empty string");
  }
  const bytes = $utf8Encode(s);
  const len = bytes.length;
  if (len === 0) {
    return $err("parse-int-radix: empty string");
  }
  const first = bytes[0];
  const neg = first === 45;
  const start = (neg || first === 43) ? 1 : 0;
  if (start >= len) {
    return $err("parse-int-radix: missing digits");
  }
  let acc = 0;
  for (let i = start; i < len; i++) {
    const b = bytes[i];
    let d = -1;
    if (b >= 48 && b <= 57) d = b - 48;
    else if (b >= 65 && b <= 90) d = b - 55;
    else if (b >= 97 && b <= 122) d = b - 87;
    if (d < 0 || d >= radix) {
      return $err(`parse-int-radix: invalid digit in ${s}`);
    }
    if (acc > Math.floor((9007199254740991 - d) / radix)) {
      return $err(`parse-int-radix: integer overflow in ${s}`);
    }
    acc = acc * radix + d;
  }
  return $ok(neg && acc !== 0 ? -acc : acc);
}

function $parseInt(s) {
  const res = $parseIntRadix(s, 10);
  return res.tag === "ok" ? $some(res.fields[0]) : $none;
}

function $formatRadix(n, radix) {
  if (typeof radix !== "number" || !Number.isInteger(radix) || radix < 2 || radix > 36) {
    throw new Error(`format-radix: radix must be an integer in 2..=36, got: ${$toStr(radix)}`);
  }
  if (typeof n !== "number" || !Number.isInteger(n) || n < -9007199254740991 || n > 9007199254740991) {
    throw new Error(`format-radix: value must be a safe integer in -9007199254740991..=9007199254740991, got: ${$toStr(n)}`);
  }
  if (n === 0) return "0";
  return n.toString(radix);
}

function $printable(v) {
  if (v === null) return "";
  if (typeof v === "string") return v;
  return $toStr(v);
}

function $printableLine(...xs) {
  return xs.map((x) => $printable(x)).join(" ");
}

function $eqAll(...xs) {
  for (let i = 1; i < xs.length; i++) {
    if (!$eq(xs[0], xs[i])) return false;
  }
  return true;
}

function $strTrim(s, ch) {
  if (ch === undefined || ch === $none || ($isEnum(ch) && ch.__enum === "calcit.core/Option" && ch.tag === "none")) {
    return s.trim();
  }
  const pat = ($isEnum(ch) && ch.__enum === "calcit.core/Option" && ch.tag === "some") ? ch.fields[0] : ch;
  if (typeof pat !== "string" || Array.from(pat).length !== 1) {
    throw new Error(`trim expected a single-character string, got ${$toStr(pat)}`);
  }
  const chars = Array.from(s);
  let start = 0;
  let end = chars.length;
  while (start < end && chars[start] === pat) start++;
  while (end > start && chars[end - 1] === pat) end--;
  return chars.slice(start, end).join("");
}

function $strPadLeft(s, targetLen, pattern) {
  if (typeof targetLen !== "number" || targetLen > 536870888) {
    throw new Error("&str:pad-left expected a finite length up to 536870888, but received: " + String(targetLen));
  }
  const limit = Number.isNaN(targetLen) || targetLen <= 0 ? 0 : Math.floor(targetLen);
  const chars = Array.from(s);
  const pat = Array.from(pattern);
  if (pat.length === 0 || chars.length >= limit) return s;
  const needed = limit - chars.length;
  let pad = "";
  for (let i = 0; i < needed; i++) pad += pat[i % pat.length];
  return pad + s;
}

function $strPadRight(s, targetLen, pattern) {
  if (typeof targetLen !== "number" || targetLen > 536870888) {
    throw new Error("&str:pad-right expected a finite length up to 536870888, but received: " + String(targetLen));
  }
  const limit = Number.isNaN(targetLen) || targetLen <= 0 ? 0 : Math.floor(targetLen);
  const chars = Array.from(s);
  const pat = Array.from(pattern);
  if (pat.length === 0 || chars.length >= limit) return s;
  const needed = limit - chars.length;
  let pad = "";
  for (let i = 0; i < needed; i++) pad += pat[i % pat.length];
  return s + pad;
}

function $getCharCode(c) {
  if (typeof c !== "string") throw new Error("get-char-code expected a string");
  const code = c.codePointAt(0);
  if (code === undefined || (code >= 0xd800 && code <= 0xdfff) || String.fromCodePoint(code) !== c) {
    throw new Error("Expected a single Unicode scalar character");
  }
  return code;
}

function $charFromCode(n) {
  if (!Number.isInteger(n) || n < 0 || n > 0x10ffff || (n >= 0xd800 && n <= 0xdfff)) {
    throw new Error("Expected a Unicode scalar value");
  }
  return String.fromCodePoint(n);
}

function $count(v) {
  if (Array.isArray(v) || v instanceof Uint8Array) return v.length;
  if (v instanceof Map || v instanceof Set) return v.size;
  if (typeof v === "string") return Array.from(v).length;
  if ($isStruct(v)) return Object.keys(v).length - 1;
  if ($isEnum(v)) return v.fields.length + 1;
  throw new Error(`count unsupported on value: ${$toStr(v)}`);
}

function $isEmpty(v) {
  if (Array.isArray(v) || v instanceof Uint8Array) return v.length === 0;
  if (v instanceof Map || v instanceof Set) return v.size === 0;
  if (typeof v === "string") return v.length === 0;
  if ($isStruct(v)) return Object.keys(v).length <= 1;
  if ($isEnum(v)) return false;
  throw new Error(`empty? unsupported on value: ${$toStr(v)}`);
}

function $first(v) {
  if (Array.isArray(v)) return $listFirst(v);
  if (typeof v === "string") return $strFirst(v);
  if ($isEnum(v)) return $nth(v, 0);
  if ($isStruct(v)) return $callMethod(v, "first");
  throw new Error(`first unsupported on value: ${$toStr(v)}`);
}

function $last(v) {
  if (Array.isArray(v)) return $listLast(v);
  if (typeof v === "string") return $strLast(v);
  if ($isEnum(v)) return $nth(v, v.fields.length);
  if ($isStruct(v)) return $callMethod(v, "last");
  throw new Error(`last unsupported on value: ${$toStr(v)}`);
}

function $rest(v) {
  if (Array.isArray(v)) return v.slice(1);
  if (typeof v === "string") return Array.from(v).slice(1).join("");
  throw new Error(`rest unsupported on value: ${$toStr(v)}`);
}

function $strLast(s) {
  const chars = Array.from(s);
  return chars.length === 0 ? $none : $some(chars[chars.length - 1]);
}

function $anonEnum(tagVal, ...fields) {
  const tag = typeof tagVal === "symbol"
    ? (Symbol.keyFor(tagVal) ?? String(tagVal)).replace(/^:/, "")
    : $toStr(tagVal);
  const inst = $makeEnum("AnonymousEnum", tag, fields);
  inst.tagVal = tagVal;
  return Object.freeze(inst);
}

function $tupleNth(v, idx) {
  if (!Number.isInteger(idx) || idx < 0) {
    throw new RangeError(`tuple index must be a non-negative integer, got ${idx}`);
  }
  if (Array.isArray(v)) {
    if (idx >= v.length) throw new RangeError(`tuple index ${idx} out of range for length ${v.length}`);
    return v[idx];
  }
  if ($isEnum(v)) {
    if (idx === 0) return v.tagVal !== undefined ? v.tagVal : Symbol.for(":" + v.tag);
    if (idx - 1 < $enumArity(v)) return $enumAt(v, idx - 1);
    throw new RangeError(`&enum:nth index out of range: ${idx}`);
  }
  throw new TypeError(`&tuple:nth expected a tuple or enum, got ${$toStr(v)}`);
}

function $enumAssoc(e, idx, val) {
  if (!$isEnum(e)) throw new TypeError(`&enum:assoc expected an enum, got ${$toStr(e)}`);
  if (!Number.isInteger(idx) || idx < 0) throw new RangeError(`&enum:assoc invalid index ${idx}`);
  if (idx === 0) {
    const tag = typeof val === "symbol" ? (Symbol.keyFor(val) ?? String(val)).replace(/^:/, "") : $toStr(val);
    const inst = $makeEnum(e.__enum, tag, $enumFields(e));
    inst.tagVal = val;
    return Object.freeze(inst);
  }
  const arity = $enumArity(e);
  if (idx - 1 >= arity) throw new RangeError(`&enum:assoc index out of range: ${idx}`);
  const nextFields = $enumFields(e);
  nextFields[idx - 1] = val;
  const inst = $makeEnum(e.__enum, e.tag, nextFields);
  if (e.tagVal !== undefined) inst.tagVal = e.tagVal;
  return Object.freeze(inst);
}

function $nth(v, idx) {
  if ($isStruct(v)) return $callMethod(v, "nth", idx);
  if (!Number.isInteger(idx) || idx < 0) return $none;
  if (Array.isArray(v)) return idx < v.length ? $some(v[idx]) : $none;
  if (typeof v === "string") return $strNth(v, idx);
  if ($isEnum(v)) {
    if (idx === 0) return $some(v.tagVal !== undefined ? v.tagVal : Symbol.for(":" + v.tag));
    return idx - 1 < $enumArity(v) ? $some($enumAt(v, idx - 1)) : $none;
  }
  return $none;
}

function $hasAttachedMethod(receiver, method) {
  const typeName = $typeNameOf(receiver);
  if (!typeName) return false;
  const table = $implsByType.get(typeName);
  if (!table) return false;
  for (const vtable of table.values()) {
    if (typeof $implMethod(vtable, method) === "function") return true;
  }
  return false;
}

function $getPhysical(coll, k) {
  if (coll instanceof Map) return $mapGet(coll, k);
  if (Array.isArray(coll)) return $nth(coll, k);
  if (typeof coll === "string") return $strNth(coll, k);
  if (coll instanceof Uint8Array) return $bufferGet(coll, k);
  if ($isEnum(coll)) return $nth(coll, k);
  if ($isStruct(coll)) {
    if (!$structContains(coll, k)) return $none;
    const key = typeof k === "symbol"
      ? (Symbol.keyFor(k) ?? "").replace(/^:/, "")
      : (k !== null && typeof k === "object" && k.__kind === "symbol" ? k.value : String(k));
    return $some(coll[key]);
  }
  return $none;
}

function $get(coll, k) {
  if (coll instanceof Map) return $mapGet(coll, k);
  if (Array.isArray(coll)) return $nth(coll, k);
  if (typeof coll === "string") return $strNth(coll, k);
  if (coll instanceof Uint8Array) return $bufferGet(coll, k);
  if (($isStruct(coll) || $isEnum(coll)) && $hasAttachedMethod(coll, "get")) {
    return $callMethod(coll, "get", k);
  }
  return $getPhysical(coll, k);
}

function $assoc(coll, ...args) {
  if (coll instanceof Map) return $mapAssoc(coll, ...args);
  if (Array.isArray(coll) && args.length === 2) return $listAssoc(coll, args[0], args[1]);
  if (($isStruct(coll) || $isEnum(coll)) && args.length === 2 && $hasAttachedMethod(coll, "assoc")) {
    return $callMethod(coll, "assoc", args[0], args[1]);
  }
  if ($isEnum(coll) && args.length === 2) return $enumAssoc(coll, args[0], args[1]);
  if ($isStruct(coll) && args.length === 2) {
    const k = args[0];
    const key = typeof k === "symbol"
      ? (Symbol.keyFor(k) ?? "").replace(/^:/, "")
      : (k !== null && typeof k === "object" && k.__kind === "symbol" ? k.value : String(k));
    if (key === "__struct" || !Object.prototype.hasOwnProperty.call(coll, key)) {
      throw new Error(`&struct:assoc unknown field :${key} on ${coll.__struct}`);
    }
    return $cloneStruct(coll, { [key]: args[1] });
  }
  throw new Error("assoc unsupported on receiver");
}

function $dissoc(coll, ...args) {
  if (coll instanceof Map) return $mapDissoc(coll, ...args);
  if (Array.isArray(coll) && args.length === 1) return $listDissoc(coll, args[0]);
  if (($isStruct(coll) || $isEnum(coll)) && args.length >= 1 && $hasAttachedMethod(coll, "dissoc")) {
    let acc = coll;
    for (const k of args) acc = $callMethod(acc, "dissoc", k);
    return acc;
  }
  throw new Error("dissoc unsupported on receiver");
}

function $updateStructBuiltin(coll, k, f) {
  if (!$structContains(coll, k)) return coll;
  const key = typeof k === "symbol"
    ? (Symbol.keyFor(k) ?? "").replace(/^:/, "")
    : (k !== null && typeof k === "object" && k.__kind === "symbol" ? k.value : String(k));
  return $cloneStruct(coll, { [key]: f(coll[key]) });
}

function $update(coll, k, f) {
  if (coll instanceof Map) {
    const hit = $mapFindKey(coll, k);
    if (!hit.found) return coll;
    const next = new Map(coll);
    next.set(hit.key, f(coll.get(hit.key)));
    return next;
  }
  if (Array.isArray(coll)) {
    if (!Number.isInteger(k) || k < 0 || k >= coll.length) return coll;
    return $listAssoc(coll, k, f(coll[k]));
  }
  if (($isStruct(coll) || $isEnum(coll)) && $hasAttachedMethod(coll, "update")) {
    return $callMethod(coll, "update", k, f);
  }
  if ($isEnum(coll)) {
    return $enumAssoc(coll, k, f($tupleNth(coll, k)));
  }
  if ($isStruct(coll)) {
    return $updateStructBuiltin(coll, k, f);
  }
  throw new Error("update unsupported on receiver");
}

function $builtinContains(coll, k) {
  if (coll instanceof Map) return $mapHas(coll, k);
  if (coll instanceof Set) return $setHas(coll, k);
  if (Array.isArray(coll)) return $listContains(coll, k);
  if (typeof coll === "string") return $strContains(coll, k);
  if ($isStruct(coll)) return $structContains(coll, k);
  if ($isEnum(coll)) return $enumContains(coll, k);
  return false;
}

function $contains(coll, k) {
  if (coll instanceof Map) return $mapHas(coll, k);
  if (coll instanceof Set) return $setHas(coll, k);
  if (Array.isArray(coll)) return $listContains(coll, k);
  if (typeof coll === "string") return $strContains(coll, k);
  if ($isStruct(coll) || $isEnum(coll)) return $callMethod(coll, "contains?", k);
  return false;
}

function $includes(coll, v) {
  if ($isStruct(coll) || $isEnum(coll)) return $callMethod(coll, "includes?", v);
  if (coll instanceof Set) return $setHas(coll, v);
  if (coll instanceof Map) return $mapIncludes(coll, v);
  if (Array.isArray(coll)) return coll.some(($el) => $eq($el, v));
  if (typeof coll === "string") return coll.includes(v);
  return false;
}

function $slice(xs, start, endOpt) {
  if ($isStruct(xs) || $isEnum(xs)) {
    const opt = endOpt === undefined ? $none : (typeof endOpt === "number" ? $some(endOpt) : endOpt);
    return $callMethod(xs, "slice", start, opt);
  }
  const hasEnd = endOpt && typeof endOpt === "object" && endOpt.tag === "some";
  const endIdx = hasEnd ? endOpt.fields[0] : (typeof endOpt === "number" ? endOpt : undefined);
  if (Array.isArray(xs)) {
    return endIdx === undefined ? xs.slice(start) : xs.slice(start, endIdx);
  }
  if (typeof xs === "string") {
    const chars = Array.from(xs);
    return (endIdx === undefined ? chars.slice(start) : chars.slice(start, endIdx)).join("");
  }
  if (xs instanceof Uint8Array) {
    return $bufferSlice(xs, start, endIdx);
  }
  throw new Error("slice unsupported on receiver");
}

function $listAssocBefore(xs, idx, val) {
  return [...xs.slice(0, idx), val, ...xs.slice(idx)];
}

function $listAssocAfter(xs, idx, val) {
  return [...xs.slice(0, idx + 1), val, ...xs.slice(idx + 1)];
}

function $listDistinct(xs) {
  const out = [];
  for (const item of xs) {
    if (!out.some(($el) => $eq($el, item))) out.push(item);
  }
  return out;
}

function $listSort(xs, cmp) {
  return [...xs].sort((a, b) => cmp(a, b));
}

function $listFoldlShortcut(xs, init, defaultVal, f) {
  let state = init;
  for (const item of xs) {
    const res = f(state, item);
    if ($isEnum(res)) {
      if (res.__enum === "calcit.core/&fold-step") {
        if (res.fields.length < 1) {
          throw new TypeError("&list:foldl-shortcut expected a value in &fold-step");
        }
        if (res.tag === "stop") return res.fields[0];
        if (res.tag === "continue") {
          state = res.fields[0];
          continue;
        }
        throw new TypeError(`&list:foldl-shortcut invalid &fold-step tag: ${$toStr(res.tag)}`);
      }
      const isTrue = res.tagVal === true || (res.tagVal === undefined && res.tag === "true");
      const isFalse = res.tagVal === false || (res.tagVal === undefined && res.tag === "false");
      if (isTrue || isFalse) {
        if (res.fields.length < 1) {
          throw new TypeError("&list:foldl-shortcut expected a value in the enum");
        }
        if (isTrue) return res.fields[0];
        state = res.fields[0];
        continue;
      }
      throw new TypeError(`&list:foldl-shortcut return value must be a boolean or &fold-step, but received: ${$toStr(res.tag)}`);
    }
    if (Array.isArray(res) && res.length >= 2) {
      if (res[0] === true) return res[1];
      if (res[0] === false) {
        state = res[1];
        continue;
      }
      throw new TypeError(`&list:foldl-shortcut return value must be a boolean, but received: ${$toStr(res[0])}`);
    }
    throw new TypeError(`&list:foldl-shortcut return value must be :: boolean accumulator or &fold-step, but received: ${$toStr(res)}`);
  }
  return defaultVal;
}

function $setMap(xs, f) {
  let out = new Set();
  for (const item of xs) {
    const mapped = f(item);
    if (!$setHas(out, mapped)) out.add(mapped);
  }
  return out;
}

function $setFilter(xs, f) {
  const out = new Set();
  for (const item of xs) {
    if (f(item)) out.add(item);
  }
  return out;
}

function $mapMap(m, f) {
  let out = new Map();
  for (const [k, v] of m) {
    const pair = f([k, v]);
    if (!Array.isArray(pair) || pair.length !== 2) {
      throw new Error("expected 2-element pair returned from map callback on Map");
    }
    const hit = $mapFindKey(out, pair[0]);
    out.set(hit.found ? hit.key : pair[0], pair[1]);
  }
  return out;
}

function $mapFilter(m, f) {
  const out = new Map();
  for (const [k, v] of m) {
    if (f([k, v])) out.set(k, v);
  }
  return out;
}

function $mapFoldKv(m, init, f) {
  let acc = init;
  for (const [k, v] of m) {
    acc = f(acc, k, v);
  }
  return acc;
}

function $mapDestruct(m) {
  const iter = m.entries().next();
  if (iter.done) return Object.freeze(new $Enum0("calcit.core/MapDestruct", "none"));
  const [k, v] = iter.value;
  const rest = new Map(m);
  rest.delete(k);
  return Object.freeze(new $Enum3("calcit.core/MapDestruct", "some", k, v, rest));
}

function $setDestruct(s) {
  const iter = s.values().next();
  if (iter.done) return Object.freeze(new $Enum0("calcit.core/SetDestruct", "none"));
  const elem = iter.value;
  const rest = new Set(s);
  rest.delete(elem);
  return Object.freeze(new $Enum2("calcit.core/SetDestruct", "some", elem, rest));
}

function $destructStr(s) {
  const chars = Array.from(s);
  if (chars.length === 0) return Object.freeze(new $Enum0("calcit.core/StringDestruct", "none"));
  return Object.freeze(new $Enum2("calcit.core/StringDestruct", "some", chars[0], chars.slice(1).join("")));
}

function $structToMap(s) {
  const out = new Map();
  for (const k of Object.keys(s)) {
    if (k !== "__struct") out.set(Symbol.for(":" + k), s[k]);
  }
  return out;
}

function $tryStructToMap(v) {
  return $isStruct(v) ? $some($structToMap(v)) : $noneVal();
}

function $substCmpKey(ty, bindings) {
  if (!Array.isArray(ty) || ty.length === 0 || !bindings) return ty;
  switch (ty[0]) {
    case 4:
      return Object.prototype.hasOwnProperty.call(bindings, ty[1]) ? bindings[ty[1]] : ty;
    case 5:
    case 6:
    case 9:
      return [ty[0], $substCmpKey(ty[1], bindings)];
    case 7:
      return [7, $substCmpKey(ty[1], bindings), $substCmpKey(ty[2], bindings)];
    case 8:
      return [8, Array.isArray(ty[1]) ? ty[1].map((s) => $substCmpKey(s, bindings)) : []];
    case 11:
      return [11, ty[1], $substCmpKey(ty[2], bindings)];
    case 13:
    case 14:
      return [ty[0], ty[1], Array.isArray(ty[2]) ? ty[2].map((a) => $substCmpKey(a, bindings)) : []];
    default:
      return ty;
  }
}

function $matchesNumericRefinement(v, kind) {
  if (typeof v !== "number") return false;
  switch (kind) {
    case "int8": return Number.isInteger(v) && v >= -128 && v <= 127;
    case "uint8": return Number.isInteger(v) && v >= 0 && v <= 255;
    case "int16": return Number.isInteger(v) && v >= -32768 && v <= 32767;
    case "uint16": return Number.isInteger(v) && v >= 0 && v <= 65535;
    case "int32": return Number.isInteger(v) && v >= -2147483648 && v <= 2147483647;
    case "uint32": return Number.isInteger(v) && v >= 0 && v <= 4294967295;
    case "int64": return Number.isSafeInteger(v);
    case "uint64": return Number.isSafeInteger(v) && v >= 0;
    case "float32": return !Number.isNaN(v) && (v === Infinity || v === -Infinity || Math.abs(v) <= 3.4028234663852886e+38);
    case "float64": return true;
    default: return false;
  }
}

function $matchesCmpKeyType(v, ty) {
  if (!Array.isArray(ty) || ty.length === 0) return false;
  switch (ty[0]) {
    case 0:
      return true;
    case 4:
      return false;
    case 1:
      switch (ty[1]) {
        case "Nil": return v === null;
        case "Unit": return v === undefined;
        case "Bool": return typeof v === "boolean";
        case "Number": return typeof v === "number";
        case "String": return typeof v === "string";
        case "Tag": return typeof v === "symbol" && (Symbol.keyFor(v) ?? "").startsWith(":");
        case "Symbol": return v !== null && typeof v === "object" && v.__kind === "symbol";
        case "Buffer": return $isUint8ArrayView(v);
        case "CirruQuote": return $isCirruQuote(v);
        case "Any": return v !== null && typeof v === "object" && v.__kind === "any-box";
        case "Never": return false;
        default: return false;
      }
    case 2:
      return $matchesNumericRefinement(v, ty[1]);
    case 3:
      return typeof v === "function";
    case 5:
      return Array.isArray(v) && v.every((x) => $matchesCmpKeyType(x, ty[1]));
    case 6:
      return v instanceof Set && Array.from(v).every((x) => $matchesCmpKeyType(x, ty[1]));
    case 7:
      return v instanceof Map && Array.from(v.entries()).every(([mk, mv]) => $matchesCmpKeyType(mk, ty[1]) && $matchesCmpKeyType(mv, ty[2]));
    case 8:
      return Array.isArray(v) && Array.isArray(ty[1]) && v.length === ty[1].length && ty[1].every((st, i) => $matchesCmpKeyType(v[i], st));
    case 9:
      return v !== null && typeof v === "object" && v.__kind === "ref" && $matchesCmpKeyType(v.value, ty[1]);
    case 11:
      return v === null || v === undefined || $matchesCmpKeyType(v, ty[2]);
    case 13: {
      if (!$isStruct(v) || !Array.isArray(ty[1])) return false;
      const expectedName = ty[1][0] || ty[1][1];
      if (!expectedName || v.__struct !== expectedName) return false;
      const fields = Array.isArray(ty[1][2]) ? ty[1][2] : null;
      const fTypes = Array.isArray(ty[1][3]) ? ty[1][3] : null;
      const generics = Array.isArray(ty[1][4]) ? ty[1][4] : [];
      const applied = Array.isArray(ty[2]) ? ty[2] : [];
      if (generics.length > 0 && applied.length !== generics.length) return false;
      if (fields && fTypes) {
        let bindings = null;
        if (generics.length > 0) {
          bindings = Object.create(null);
          for (let i = 0; i < generics.length; i++) bindings[generics[i]] = applied[i];
        }
        for (let i = 0; i < fields.length; i++) {
          const fname = fields[i];
          if (!Object.prototype.hasOwnProperty.call(v, fname)) return false;
          const ft = bindings ? $substCmpKey(fTypes[i], bindings) : fTypes[i];
          if (!$matchesCmpKeyType(v[fname], ft)) return false;
        }
      }
      return true;
    }
    case 14: {
      if (!$isEnum(v) || !Array.isArray(ty[1])) return false;
      const expectedName = ty[1][0] || ty[1][1];
      if (!expectedName || v.__enum !== expectedName) return false;
      const generics = Array.isArray(ty[1][2]) ? ty[1][2] : [];
      const variants = Array.isArray(ty[1][4]) ? ty[1][4] : null;
      const applied = Array.isArray(ty[2]) ? ty[2] : [];
      if (!variants || (generics.length > 0 && applied.length !== generics.length)) return false;
      const hit = variants.find((entry) => Array.isArray(entry) && entry[0] === v.tag);
      if (!hit || !Array.isArray(hit[1])) return false;
      const payloadTys = hit[1];
      const arity = $enumArity(v);
      if (arity !== payloadTys.length) return false;
      let bindings = null;
      if (generics.length > 0) {
        bindings = Object.create(null);
        for (let i = 0; i < generics.length; i++) bindings[generics[i]] = applied[i];
      }
      for (let i = 0; i < payloadTys.length; i++) {
        const pt = bindings ? $substCmpKey(payloadTys[i], bindings) : payloadTys[i];
        if (!$matchesCmpKeyType($enumAt(v, i), pt)) return false;
      }
      return true;
    }
    case 22:
      return false;
    default:
      return false;
  }
}

function $structKeyName(rawKey, opName) {
  if (typeof rawKey === "symbol" && (Symbol.keyFor(rawKey) ?? "").startsWith(":")) {
    return (Symbol.keyFor(rawKey) ?? "").slice(1);
  }
  if (typeof rawKey === "string") {
    return rawKey;
  }
  if (rawKey !== null && typeof rawKey === "object" && rawKey.__kind === "symbol") {
    return rawKey.value;
  }
  throw new Error(`${opName} requires a field in string/tag, got ${typeof rawKey}`);
}

function $structGet(s, k) {
  if (!$isStruct(s)) {
    throw new Error(`&struct:get requires a struct value, got ${typeof s}`);
  }
  const key = $structKeyName(k, "&struct:get");
  if (key === "__struct" || !Object.prototype.hasOwnProperty.call(s, key)) {
    throw new Error(`&struct:get struct ${s.__struct} does not define field :${key}`);
  }
  return s[key];
}

function $structAssoc(s, k, v) {
  if (!$isStruct(s)) {
    throw new Error(`&struct:assoc requires a struct value, got ${typeof s}`);
  }
  const key = $structKeyName(k, "&struct:assoc");
  if (key === "__struct" || !Object.prototype.hasOwnProperty.call(s, key)) {
    throw new Error(`&struct:assoc invalid field :${key} on ${s.__struct}`);
  }
  const patch = Object.create(null);
  patch[key] = v;
  return $cloneStruct(s, patch);
}

function $structWith(s, ...xs) {
  if (!$isStruct(s)) {
    throw new Error(`&struct:with requires a struct value, got ${typeof s}`);
  }
  if (xs.length < 2 || xs.length % 2 !== 0) {
    throw new Error("&struct:with expected a struct and one or more key/value pairs");
  }
  const patch = Object.create(null);
  for (let i = 0; i < xs.length; i += 2) {
    const key = $structKeyName(xs[i], "&struct:with");
    if (key === "__struct" || !Object.prototype.hasOwnProperty.call(s, key)) {
      throw new Error(`&struct:with invalid field :${key} on ${s.__struct}`);
    }
    patch[key] = xs[i + 1];
  }
  return $cloneStruct(s, patch);
}

function $structTryWith(proto, ...xs) {
  if (xs.length < 2 || xs.length % 2 !== 0) {
    throw new Error("&struct:try-with expected a struct and one or more key/value pairs");
  }
  if (!$isStruct(proto)) {
    return $err(`&struct:try-with requires a struct value as prototype, got ${typeof proto}`);
  }
  const def = proto[$STRUCT_DEF_SYM] ?? $structDefs.get(proto.__struct);
  const cmpFields = def && Array.isArray(def.cmpKey) && Array.isArray(def.cmpKey[2]) ? def.cmpKey[2] : null;
  const cmpTypes = def && Array.isArray(def.cmpKey) && Array.isArray(def.cmpKey[3]) ? def.cmpKey[3] : null;
  const patch = Object.create(null);
  for (let i = 0; i < xs.length; i += 2) {
    const rawKey = xs[i];
    let key;
    if (typeof rawKey === "symbol" && (Symbol.keyFor(rawKey) ?? "").startsWith(":")) {
      key = (Symbol.keyFor(rawKey) ?? "").slice(1);
    } else if (typeof rawKey === "string") {
      key = rawKey;
    } else if (rawKey !== null && typeof rawKey === "object" && rawKey.__kind === "symbol") {
      key = rawKey.value;
    } else {
      return $err(`&struct:try-with requires field in string/tag, got ${typeof rawKey}`);
    }
    if (key === "__struct" || !Object.prototype.hasOwnProperty.call(proto, key)) {
      return $err(`&struct:try-with unexpected field :${key} for struct ${proto.__struct}`);
    }
    const val = xs[i + 1];
    if (cmpFields && cmpTypes) {
      const fIdx = cmpFields.indexOf(key);
      if (fIdx >= 0 && fIdx < cmpTypes.length && !$matchesCmpKeyType(val, cmpTypes[fIdx])) {
        return $err(`&struct:try-with field :${key} value failed type validation on ${proto.__struct}`);
      }
    }
    patch[key] = val;
  }
  return $ok($cloneStruct(proto, patch));
}

function $tryStructAssoc(s, k, v) {
  return $structTryWith(s, k, v);
}

function $map(coll, f) {
  if ($isStruct(coll) || $isEnum(coll)) return $callMethod(coll, "map", f);
  if (Array.isArray(coll)) return coll.map(($item) => f($item));
  if (coll instanceof Set) return $setMap(coll, f);
  if (coll instanceof Map) return $mapMap(coll, f);
  throw new Error("map unsupported on receiver");
}

function $filter(coll, f) {
  if ($isStruct(coll) || $isEnum(coll)) return $callMethod(coll, "filter", f);
  if (Array.isArray(coll)) return coll.filter(($item) => Boolean(f($item)));
  if (coll instanceof Set) return $setFilter(coll, f);
  if (coll instanceof Map) return $mapFilter(coll, f);
  throw new Error("filter unsupported on receiver");
}

function $zipWith(xs, ys, f) {
  const len = Math.min(xs.length, ys.length);
  const out = new Array(len);
  for (let i = 0; i < len; i++) out[i] = f(xs[i], ys[i]);
  return out;
}

function $any(xs, f) {
  if ($isStruct(xs) || $isEnum(xs)) return $callMethod(xs, "any?", f);
  for (const item of xs) if (f(item)) return true;
  return false;
}

function $every(xs, f) {
  if ($isStruct(xs) || $isEnum(xs)) return $callMethod(xs, "every?", f);
  for (const item of xs) if (!f(item)) return false;
  return true;
}

function $optionUnwrap(opt) {
  if (opt && opt.tag === "some") return $enumAt(opt, 0);
  throw new Error("option:unwrap called on Option :none");
}

function $optionUnwrapOr(opt, fallback) {
  return opt && opt.tag === "some" ? $enumAt(opt, 0) : fallback;
}

function $optionMap(opt, f) {
  return opt && opt.tag === "some" ? $some(f($enumAt(opt, 0))) : $none;
}

function $optionAndThen(opt, f) {
  return opt && opt.tag === "some" ? f($enumAt(opt, 0)) : $none;
}

function $resultUnwrap(res) {
  if (res && res.tag === "ok") return $enumAt(res, 0);
  throw new Error(`result:unwrap-received-err: ${$toStr(res ? $enumAt(res, 0) : undefined)}`);
}

function $resultUnwrapOr(res, fallback) {
  return res && res.tag === "ok" ? $enumAt(res, 0) : fallback;
}

function $resultMap(res, f) {
  return res && res.tag === "ok" ? $ok(f($enumAt(res, 0))) : res;
}

function $resultMapErr(res, f) {
  return res && res.tag === "err" ? $err(f($enumAt(res, 0))) : res;
}

function $resultAndThen(res, f) {
  return res && res.tag === "ok" ? f($enumAt(res, 0)) : res;
}

function $ltChain(...xs) {
  for (let i = 1; i < xs.length; i++) if (!(xs[i - 1] < xs[i])) return false;
  return true;
}

function $gtChain(...xs) {
  for (let i = 1; i < xs.length; i++) if (!(xs[i - 1] > xs[i])) return false;
  return true;
}

function $leChain(...xs) {
  for (let i = 1; i < xs.length; i++) if (!(xs[i - 1] <= xs[i])) return false;
  return true;
}

function $geChain(...xs) {
  for (let i = 1; i < xs.length; i++) if (!(xs[i - 1] >= xs[i])) return false;
  return true;
}

function $startsWith(s, pat) {
  const left = typeof s === "symbol" ? (Symbol.keyFor(s) ?? "").replace(/^:/, "") : s;
  const right = typeof pat === "symbol" ? (Symbol.keyFor(pat) ?? "").replace(/^:/, "") : pat;
  return left.startsWith(right);
}

function $endsWith(s, pat) {
  return s.endsWith(pat);
}

function $strSplit(s, sep) {
  if (sep === "") return Array.from(s);
  return s.split(sep).filter((piece) => piece !== "");
}

function $splitLines(s) {
  if (s.length === 0) return [];
  const trimmed = s.endsWith("\r\n") ? s.slice(0, -2) : (s.endsWith("\n") ? s.slice(0, -1) : s);
  return trimmed.split(/\r?\n/);
}

function $strReplace(s, from, to) {
  return s.replaceAll(from, to);
}

function $stripPrefix(s, p) {
  return s.startsWith(p) ? s.slice(p.length) : s;
}

function $stripSuffix(s, p) {
  return p.length > 0 && s.endsWith(p) ? s.slice(0, s.length - p.length) : s;
}

function $strSlice(s, start, end) {
  if (!Number.isInteger(start) || start < 0) {
    throw new Error("&str:slice expected a valid index, but received: " + String(start));
  }
  const chars = Array.from(s);
  if (end === undefined) return chars.slice(start).join("");
  if (!Number.isInteger(end) || end < 0) {
    throw new Error("&str:slice expected a valid index, but received: " + String(end));
  }
  if (start >= end) return "";
  return chars.slice(start, end).join("");
}

function $strFindIndex(s, sub) {
  const idx = s.indexOf(sub);
  return idx === -1 ? -1 : Array.from(s.slice(0, idx)).length;
}

function $strFindIndexOpt(s, sub) {
  const idx = $strFindIndex(s, sub);
  return idx === -1 ? $none : $some(idx);
}

function $tryParseFloat(s) {
  if (typeof s !== "string") throw new TypeError("&parse-float expected a String");
  if (/^[+-]?nan$/i.test(s)) return $some(NaN);
  if (/^[+-]?(?:inf|infinity)$/i.test(s)) return $some(s.startsWith("-") ? -Infinity : Infinity);
  if (!/^[+-]?(?:\d+(?:\.\d*)?|\.\d+)(?:[eE][+-]?\d+)?$/.test(s)) return $none;
  const val = Number(s);
  return Number.isNaN(val) ? $none : $some(val);
}

function $parseFloatResult(s) {
  const parsed = $tryParseFloat(s);
  return parsed.tag === "some" ? $ok(parsed.fields[0]) : $err(s);
}

function $joinString(xs, sep) {
  return xs.map($toStr).join(sep);
}

function $intersperse(xs, sep) {
  if (xs.length <= 1) return xs.slice();
  const out = new Array(xs.length * 2 - 1);
  out[0] = xs[0];
  for (let i = 1; i < xs.length; i++) {
    out[i * 2 - 1] = sep;
    out[i * 2] = xs[i];
  }
  return out;
}

function $listReverse(xs) {
  return xs.slice().reverse();
}

function $listTake(xs, n) {
  return n <= 0 ? [] : xs.slice(0, n);
}

function $listTakeLast(xs, n) {
  if (n <= 0) return [];
  return n >= xs.length ? xs.slice() : xs.slice(xs.length - n);
}

function $listDrop(xs, n) {
  if (n <= 0) return xs.slice();
  return n >= xs.length ? [] : xs.slice(n);
}

function $listIncludes(xs, item) {
  return xs.some(($el) => $eq($el, item));
}

function $listMap(xs, f) {
  const len = xs.length;
  const out = new Array(len);
  for (let i = 0; i < len; i++) out[i] = f(xs[i]);
  return out;
}

function $listMapIndexed(xs, f) {
  const len = xs.length;
  const out = new Array(len);
  for (let i = 0; i < len; i++) out[i] = f(i, xs[i]);
  return out;
}

function $listFilter(xs, f) {
  const len = xs.length;
  const out = [];
  for (let i = 0; i < len; i++) {
    const item = xs[i];
    if (f(item)) out.push(item);
  }
  return out;
}

function $listFoldl(xs, init, f) {
  let acc = init;
  if (Array.isArray(xs)) {
    const len = xs.length;
    for (let i = 0; i < len; i++) acc = f(acc, xs[i]);
    return acc;
  }
  if (xs instanceof Map) {
    for (const [k, v] of xs) acc = f(acc, [k, v]);
    return acc;
  }
  if (xs instanceof Set) {
    for (const item of xs) acc = f(acc, item);
    return acc;
  }
  throw new TypeError(`foldl expected a List, Map, or Set, got ${$toStr(xs)}`);
}

function $foldableFoldl(r, init, f) {
  if (Array.isArray(r) || r instanceof Map || r instanceof Set) return $listFoldl(r, init, f);
  if (r && r.__enum === "calcit.core/Option") return r.tag === "some" ? f(init, r.fields[0]) : init;
  return $callMethod(r, "foldl", init, f);
}

function $repeat(x, n) {
  if (!Number.isInteger(n) || n < 0) throw new RangeError(`repeat expected non-negative integer, got ${n}`);
  return Array.from({ length: n }, () => x);
}
function $interleave(xs, ys) {
  const len = Math.min(xs.length, ys.length);
  const out = [];
  for (let i = 0; i < len; i++) out.push(xs[i], ys[i]);
  return out;
}
function $chunks(xs, n) {
  if (!Number.isInteger(n) || n <= 0) throw new RangeError(`chunks expected positive integer, got ${n}`);
  const out = [];
  for (let i = 0; i < xs.length; i += n) out.push(xs.slice(i, i + n));
  return out;
}
function $conj(coll, ...items) {
  if (Array.isArray(coll)) return [...coll, ...items];
  if (coll instanceof Set) return $setInclude(coll, ...items);
  if (coll instanceof Map && items.length === 1 && Array.isArray(items[0]) && items[0].length === 2) {
    return $mapAssoc(coll, items[0][0], items[0][1]);
  }
  if (coll instanceof Map && items.length === 2) {
    return $mapAssoc(coll, items[0], items[1]);
  }
  throw new Error("conj unsupported on receiver");
}
function $selectKeys(m, ks) {
  const out = new Map();
  for (const k of ks) {
    const hit = $mapFindKey(m, k);
    if (hit.found) out.set(hit.key, m.get(hit.key));
  }
  return out;
}
function $unselectKeys(m, ks) {
  return $mapDissoc(m, ...ks);
}
function $nativeGetIn(coll, path) {
  if (!Array.isArray(path)) throw new Error(`expects path in a list, got: ${$toStr(path)}`);
  if (coll === null || coll === undefined) return $none;
  let cur = coll;
  for (const k of path) {
    if (cur === null || cur === undefined) return $none;
    if (cur instanceof Map) {
      const hit = $mapFindKey(cur, k);
      if (!hit.found) return $none;
      cur = cur.get(hit.key);
    } else if (Array.isArray(cur)) {
      if (!Number.isInteger(k) || k < 0 || k >= cur.length) return $none;
      cur = cur[k];
    } else if (typeof cur === "string") {
      if (!Number.isInteger(k) || k < 0) return $none;
      const opt = $strNth(cur, k);
      if (opt.tag === "none") return $none;
      cur = opt.fields[0];
    } else if ($isStruct(cur)) {
      const name = typeof k === "symbol" ? (Symbol.keyFor(k) ?? "").replace(/^:/, "") : String(k);
      if (!Object.prototype.hasOwnProperty.call(cur, name) || name === "__struct") return $none;
      cur = cur[name];
    } else if ($isEnum(cur)) {
      if (!Number.isInteger(k) || k < 0 || k > cur.fields.length) return $none;
      cur = k === 0 ? (cur.tagVal !== undefined ? cur.tagVal : Symbol.for(":" + cur.tag)) : cur.fields[k - 1];
    } else {
      return $none;
    }
  }
  return $some(cur);
}
function $foldWhile(xs, init, f) {
  let acc = init;
  for (const item of xs) {
    const step = f(acc, item);
    if ($isEnum(step)) {
      if (step.tag === "halt" || step.tag === "stop" || step.tag === "break") return step.fields[0];
      acc = step.fields[0];
    } else {
      acc = step;
    }
  }
  return acc;
}
function $foldrShortcut(xs, init, defaultVal, f) {
  let acc = init;
  for (let i = xs.length - 1; i >= 0; i--) {
    const step = f(acc, xs[i]);
    if ($isEnum(step)) {
      if (step.tag === "break") return step.fields[0];
      acc = step.fields[0];
    } else {
      acc = step;
    }
  }
  return defaultVal;
}
function $foldlCompare(xs, init, f) {
  let prev = init;
  for (const item of xs) {
    if (!f(prev, item)) return false;
    prev = item;
  }
  return true;
}
function $listSortBy(xs, keyOrFn) {
  const project = typeof keyOrFn === "function"
    ? keyOrFn
    : (item) => {
        if ($isStruct(item) && typeof keyOrFn === "symbol") {
          const f = (Symbol.keyFor(keyOrFn) ?? "").replace(/^:/, "");
          return item[f];
        }
        return $get(item, keyOrFn);
      };
  return [...xs].sort((a, b) => $compare(project(a), project(b)));
}
function $listFindLast(xs, f) {
  for (let i = xs.length - 1; i >= 0; i--) {
    if (f(xs[i])) return $some(xs[i]);
  }
  return $none;
}
function $listFindLastIndex(xs, f) {
  for (let i = xs.length - 1; i >= 0; i--) {
    if (f(xs[i])) return $some(i);
  }
  return $none;
}
function $listLastIndexOf(xs, item) {
  for (let i = xs.length - 1; i >= 0; i--) {
    if ($eq(xs[i], item)) return $some(i);
  }
  return $none;
}
function $listFilterPair(xs, f) {
  if (!Array.isArray(xs)) throw new TypeError(`&list:filter-pair expected a List, got ${$toStr(xs)}`);
  const out = [];
  for (const pair of xs) {
    if (!Array.isArray(pair) || pair.length !== 2) {
      throw new TypeError(`&list:filter-pair expected 2-element pairs, got ${$toStr(pair)}`);
    }
    if ($assertBool(f(pair[0], pair[1]))) out.push(pair);
  }
  return out;
}
function $listMapPair(xs, f) {
  if (!Array.isArray(xs)) throw new TypeError(`&list:map-pair expected a List, got ${$toStr(xs)}`);
  const out = [];
  for (const pair of xs) {
    if (!Array.isArray(pair) || pair.length !== 2) {
      throw new TypeError(`&list:map-pair expected 2-element pairs, got ${$toStr(pair)}`);
    }
    out.push(f(pair[0], pair[1]));
  }
  return out;
}
function $mapFilterKv(m, f) {
  const out = new Map();
  for (const [k, v] of m) {
    if (f(k, v)) out.set(k, v);
  }
  return out;
}
function $mapCommonKeys(a, b) {
  const out = new Set();
  for (const k of a.keys()) {
    if ($mapHas(b, k)) out.add(k);
  }
  return out;
}
function $mapDiffKeys(a, b) {
  const out = new Set();
  for (const k of a.keys()) {
    if (!$mapHas(b, k)) out.add(k);
  }
  return out;
}
function $mapDiffNew(a, b) {
  const out = new Map();
  for (const [k, v] of a) {
    if (!$mapHas(b, k)) out.set(k, v);
  }
  return out;
}
function $mapDiffTriple(a, b) {
  const dropKeys = new Set();
  const commonTriples = [];
  for (const [k, va] of a) {
    const hit = $mapFindKey(b, k);
    if (hit.found) {
      commonTriples.push([k, va, b.get(hit.key)]);
    } else {
      dropKeys.add(k);
    }
  }
  const newDiff = new Map();
  for (const [k, vb] of b) {
    if (!$mapHas(a, k)) newDiff.set(k, vb);
  }
  return [dropKeys, newDiff, commonTriples];
}

function $each(coll, f) {
  if ($isStruct(coll) || $isEnum(coll)) return $callMethod(coll, "each", f);
  for (const item of coll) f(item);
  return undefined;
}

function $listFind(xs, f) {
  for (const item of xs) if (f(item)) return $some(item);
  return $none;
}

function $listFindIndex(xs, f) {
  for (let i = 0; i < xs.length; i++) if (f(xs[i])) return $some(i);
  return $none;
}

function $listIndexOf(xs, target) {
  for (let i = 0; i < xs.length; i++) if ($eq(xs[i], target)) return $some(i);
  return $none;
}

function $listToSet(xs) {
  return $setInclude(new Set(), ...xs);
}

function $makeBufList(...items) {
  const arr = items.slice();
  Object.defineProperty(arr, "__bufList", { value: true, enumerable: false });
  return arr;
}

function $bufListPush(b, x) {
  b.push(x);
  return b;
}

function $bufListConcat(b, xs) {
  b.push(...xs);
  return b;
}

function $toList(coll) {
  if (Array.isArray(coll)) return coll.slice();
  if (coll instanceof Set) return Array.from(coll);
  if (coll instanceof Map) return Array.from(coll.entries());
  throw new Error("to-list unsupported on receiver");
}

function $toPairs(coll) {
  if (coll instanceof Map) return new Set(Array.from(coll.entries()));
  if ($isStruct(coll)) {
    const out = new Set();
    for (const k of Object.keys(coll)) {
      if (k !== "__struct") out.add([Symbol.for(":" + k), coll[k]]);
    }
    return out;
  }
  throw new Error("to-pairs unsupported on receiver");
}

function $pairsMap(xs) {
  const out = new Map();
  for (const pair of xs) {
    if (!Array.isArray(pair) || pair.length !== 2) {
      throw new Error(`expects pair for pairs-map, got: ${$toStr(pair)}`);
    }
    const hit = $mapFindKey(out, pair[0]);
    out.set(hit.found ? hit.key : pair[0], pair[1]);
  }
  return out;
}

function $mapDistinctValues(m) {
  return $setInclude(new Set(), ...m.values());
}

function $mapMapList(m, f) {
  const out = [];
  for (const [k, v] of m) out.push(f([k, v]));
  return out;
}

function $mapMapListKv(m, f) {
  const out = [];
  for (const [k, v] of m) out.push(f(k, v));
  return out;
}

function $zipmap(ks, vs) {
  const out = new Map();
  const len = Math.min(ks.length, vs.length);
  for (let i = 0; i < len; i++) {
    const hit = $mapFindKey(out, ks[i]);
    out.set(hit.found ? hit.key : ks[i], vs[i]);
  }
  return out;
}

function $groupBy(xs, f) {
  const out = new Map();
  for (const item of xs) {
    const key = f(item);
    const hit = $mapFindKey(out, key);
    if (hit.found) {
      out.get(hit.key).push(item);
    } else {
      out.set(key, [item]);
    }
  }
  return out;
}

function $frequencies(xs) {
  const out = new Map();
  for (const item of xs) {
    const hit = $mapFindKey(out, item);
    if (hit.found) {
      out.set(hit.key, out.get(hit.key) + 1);
    } else {
      out.set(item, 1);
    }
  }
  return out;
}

const $typedArrayTag = Object.getOwnPropertyDescriptor(Object.getPrototypeOf(Uint8Array.prototype), Symbol.toStringTag)?.get;
const $fnIntrinsicMembers = new Set(["name", "length", "prototype", "arguments", "caller"]);

function $isUint8ArrayView(value) {
  return ArrayBuffer.isView(value) && $typedArrayTag?.call(value) === "Uint8Array";
}

function $hasHostOwnedMember(value, member) {
  if ($fnIntrinsicMembers.has(member)) return false;
  for (let holder = value; holder != null; holder = Reflect.getPrototypeOf(holder)) {
    if (Object.prototype.hasOwnProperty.call(holder, member)) {
      return holder !== Function.prototype && holder !== Object.prototype;
    }
  }
  return false;
}

function $isCalcitInternalObject(value) {
  if (Array.isArray(value) || value instanceof Map || value instanceof Set) return true;
  if ($isCirruQuote(value)) return true;
  if ("__struct" in value || "__enum" in value || "__kind" in value) return true;
  return false;
}

function $validateJsCast(value, fields, methods) {
  let host = false;
  let isBufferLike = false;
  try {
    if (typeof value === "function") {
      host = [...fields, ...methods].some((m) => $hasHostOwnedMember(value, m));
    } else {
      isBufferLike = $isUint8ArrayView(value);
      host = value !== null && typeof value === "object" && !isBufferLike && !$isCalcitInternalObject(value);
    }
  } catch (cause) {
    return { detail: "host classification failed", cause };
  }
  if (isBufferLike) {
    return {
      detail:
        "expected a JavaScript host object (got Buffer/Uint8Array; use try-decode-map-as ... Buffer and .to-utf8 instead of js-cast)",
    };
  }
  if (!host || value === null || (typeof value !== "object" && typeof value !== "function")) {
    return { detail: "expected a JavaScript host object" };
  }
  for (const field of fields) {
    let present = false;
    try {
      present = field in value;
    } catch (cause) {
      return { detail: `field ${JSON.stringify(field)} lookup failed`, cause };
    }
    if (!present) return { detail: `missing field ${JSON.stringify(field)}` };
  }
  for (const method of methods) {
    let member;
    try {
      member = Reflect.get(value, method);
    } catch (cause) {
      return { detail: `method ${JSON.stringify(method)} lookup failed`, cause };
    }
    if (typeof member !== "function") return { detail: `method ${JSON.stringify(method)} is not callable` };
  }
  return null;
}

function $jsCast(value, traitLabel, fields, methods, site) {
  const failure = $validateJsCast(value, fields, methods);
  if (failure !== null) {
    const where = site ? ` at ${site}` : "";
    const error = new TypeError(`js-cast ${traitLabel}: ${failure.detail}${where}`);
    if (site) error.calcitSite = site;
    if (failure.cause !== undefined) {
      Object.defineProperty(error, "cause", { value: failure.cause, configurable: true });
    }
    throw error;
  }
  return value;
}

function $tryJsCast(value, _traitLabel, fields, methods) {
  return $validateJsCast(value, fields, methods) === null ? $some(value) : $none;
}

function $wrapJsCastFn(value, returnsUnit, isAsync) {
  if (!returnsUnit) return value;
  if (isAsync) {
    return async (...args) => {
      await value(...args);
      return undefined;
    };
  }
  return (...args) => {
    value(...args);
    return undefined;
  };
}

function $jsCastFn(value, sigLabel, returnsUnit, isAsync, site) {
  if (typeof value !== "function") {
    const where = site ? ` at ${site}` : "";
    const error = new TypeError(
      `js-cast ${sigLabel}: expected a JavaScript function, got ${value === null ? "null" : typeof value}${where}`
    );
    if (site) error.calcitSite = site;
    throw error;
  }
  return $wrapJsCastFn(value, returnsUnit, isAsync);
}

function $tryJsCastFn(value, returnsUnit, isAsync) {
  if (typeof value !== "function") return $none;
  return $some($wrapJsCastFn(value, returnsUnit, isAsync));
}

function $jsStrCheck(s, opName = "js-string") {
  if (typeof s !== "string") {
    throw new TypeError(`${opName} expected a JavaScript string primitive, got ${s === null ? "null" : typeof s}`);
  }
  return s;
}

function $jsStrUnwrap(v, unwrapStruct, opName) {
  const raw = unwrapStruct && v && typeof v === "object" && v.__struct === "calcit.core/JsString" ? v.value : v;
  return $jsStrCheck(raw, opName);
}

function $jsStrUpper(v, unwrapStruct) {
  return $jsStrUnwrap(v, unwrapStruct, "&js-str:to-upper-case").toUpperCase();
}

function $jsStrLower(v, unwrapStruct) {
  return $jsStrUnwrap(v, unwrapStruct, "&js-str:to-lower-case").toLowerCase();
}

function $jsStrReplace(v, pattern, replacement, unwrapStruct) {
  const base = $jsStrUnwrap(v, unwrapStruct, "&js-str:replace");
  const pat = $jsStrCheck(pattern, "&js-str:replace");
  const rep = $jsStrCheck(replacement, "&js-str:replace");
  return base.replace(pat, rep);
}

function $jsStrReplaceRegex(v, regex, callback, unwrapStruct) {
  const base = $jsStrUnwrap(v, unwrapStruct, "&js-str:replace-regex");
  if (!(regex instanceof RegExp)) {
    throw new TypeError("&js-str:replace-regex expected a JavaScript RegExp");
  }
  if (typeof callback !== "function") {
    throw new TypeError("&js-str:replace-regex expected a callback function");
  }
  return base.replace(regex, (matched) => $jsStrCheck(callback(matched), "&js-str:replace-regex callback return"));
}

function $jsStrCharCodeAt(v, idx, unwrapStruct) {
  const base = $jsStrUnwrap(v, unwrapStruct, "&js-str:char-code-at");
  if (typeof idx !== "number") {
    throw new TypeError("&js-str:char-code-at expected a number index");
  }
  if (!Number.isInteger(idx) || idx < 0 || idx >= base.length) {
    return $none;
  }
  return $some(base.charCodeAt(idx));
}

function $jsCallableCheck(value) {
  if (typeof value !== "function") {
    const kind = value === null ? "null" : typeof value;
    throw new TypeError(`js-callable expected a JavaScript function, got ${kind}`);
  }
  return value;
}

function $jsKeyName(k) {
  if (typeof k === "string" || typeof k === "number") return k;
  if (typeof k === "symbol") {
    const key = Symbol.keyFor(k);
    if (key !== undefined) return key.startsWith(":") ? key.slice(1) : key;
  }
  throw new TypeError(`Invalid JavaScript property key: ${$toStr(k)}`);
}

function $jsObject(...kvs) {
  const out = {};
  for (let i = 0; i < kvs.length; i += 2) {
    out[$jsKeyName(kvs[i])] = kvs[i + 1];
  }
  return out;
}

function $jsIndexGet(target, key, nullishCoalesce) {
  const prop = $jsKeyName(key);
  const val = target[prop];
  return nullishCoalesce ? (val ?? null) : val;
}

function $jsIndexSet(target, key, value) {
  const prop = $jsKeyName(key);
  return (target[prop] = value);
}

function $jsNullish(value, negate) {
  const isNullish = value === null || value === undefined;
  return negate ? !isNullish : isNullish;
}

function $jsNullishToOption(value) {
  return value === null || value === undefined ? $none : $some(value);
}

function $callSpread(callee, ...parts) {
  if (parts.length === 0) return callee();
  const spreadList = parts[parts.length - 1];
  if (!Array.isArray(spreadList)) {
    throw new TypeError(`&call-spread expected a List as final spread argument, got ${$toStr(spreadList)}`);
  }
  return callee(...parts.slice(0, -1), ...spreadList);
}

function $methodSpread(methodName, ...parts) {
  if (parts.length === 0) throw new TypeError(`&method-spread expected receiver and spread list`);
  const spreadList = parts[parts.length - 1];
  if (!Array.isArray(spreadList)) {
    throw new TypeError(`&method-spread expected a List as final spread argument, got ${$toStr(spreadList)}`);
  }
  const argsArr = [...parts.slice(0, -1), ...spreadList];
  return $callMethod(argsArr[0], methodName, ...argsArr.slice(1));
}

function $applyProc(procName, ...parts) {
  if (parts.length === 0) throw new TypeError(`&apply-proc expected spread list`);
  const spreadList = parts[parts.length - 1];
  if (!Array.isArray(spreadList)) {
    throw new TypeError(`&apply-proc expected a List as final spread argument, got ${$toStr(spreadList)}`);
  }
  const argsArr = [...parts.slice(0, -1), ...spreadList];
  switch (procName) {
    case "&+": return argsArr.reduce(($a, $b) => $a + $b, 0);
    case "&-": return argsArr.length === 1 ? -argsArr[0] : argsArr.slice(1).reduce(($a, $b) => $a - $b, argsArr[0]);
    case "&*": return argsArr.reduce(($a, $b) => $a * $b, 1);
    case "&/": return argsArr.length === 1 ? (1 / argsArr[0]) : argsArr.slice(1).reduce(($a, $b) => $a / $b, argsArr[0]);
    case "&list:concat": return [].concat(...argsArr);
    case "&list:nth": return $listNthStrict(argsArr[0], argsArr[1]);
    case "&map:dissoc": return $mapDissoc(...argsArr);
    case "&map:assoc": return $mapAssoc(...argsArr);
    case "&include": return $setInclude(...argsArr);
    case "&exclude": return $setExclude(...argsArr);
    case "&str:concat": return $strConcat2(argsArr[0], argsArr[1]);
    case "&str": return $strMulti(...argsArr);
    case "[]": return [...argsArr];
    case '#{}':
    case "&set": return $setInclude(new Set(), ...argsArr);
    case "&get-in": return $nativeGetIn(argsArr[0], argsArr[1]);
    case "&trait-call": {
      if (argsArr.length < 3) throw new Error("&trait-call expected trait, method, and receiver");
      const traitArg = argsArr[0];
      const traitName = traitArg && typeof traitArg === "object" && typeof traitArg.name === "string"
        ? traitArg.name
        : String(traitArg);
      const rawMethod = argsArr[1];
      const method = typeof rawMethod === "symbol"
        ? (Symbol.keyFor(rawMethod) ?? String(rawMethod)).replace(/^:/, "").replace(/^\./, "")
        : (rawMethod && rawMethod.__kind === "symbol"
          ? rawMethod.value.replace(/^:/, "").replace(/^\./, "")
          : String(rawMethod).replace(/^:/, "").replace(/^\./, ""));
      return $traitCall(traitName, method, argsArr[2], ...argsArr.slice(3));
    }
    case "format-cirru": return $formatCirru(argsArr[0], argsArr.length > 1 ? argsArr[1] : false);
    case "format-cirru-one-liner":
      if (argsArr.length !== 1) throw new Error("format-cirru-one-liner expected 1 argument");
      return $formatCirruOneLiner(argsArr[0]);
    default: throw new Error(`unsupported spread proc: ${procName}`);
  }
}

function $listApply(xs, fs) {
  const out = [];
  for (const f of fs) {
    for (const x of xs) out.push(f(x));
  }
  return out;
}

function $optionUnwrapOrElse(opt, f) {
  return opt && opt.tag === "some" ? opt.fields[0] : f();
}

function $optionOr(opt, other) {
  return opt && opt.tag === "some" ? opt : other;
}

function $optionOrElse(opt, f) {
  return opt && opt.tag === "some" ? opt : f();
}

function $optionFilter(opt, f) {
  return opt && opt.tag === "some" && f(opt.fields[0]) ? opt : $none;
}

function $optionZip(opt1, opt2) {
  return opt1 && opt1.tag === "some" && opt2 && opt2.tag === "some"
    ? $some([opt1.fields[0], opt2.fields[0]])
    : $none;
}

function $optionFlatten(opt) {
  return opt && opt.tag === "some" ? opt.fields[0] : $none;
}

function $optionOkOr(opt, err) {
  return opt && opt.tag === "some" ? $ok(opt.fields[0]) : $err(err);
}

function $optionOkOrElse(opt, f) {
  return opt && opt.tag === "some" ? $ok(opt.fields[0]) : $err(f());
}

function $optionFold(opt, onNone, onSome) {
  return opt && opt.tag === "some" ? onSome(opt.fields[0]) : onNone();
}

function $resultUnwrapErr(res) {
  if (res && res.tag === "err") return res.fields[0];
  throw new Error(`result:unwrap-err called on Result :ok: ${$toStr(res?.fields?.[0])}`);
}

function $resultUnwrapOrElse(res, f) {
  return res && res.tag === "ok" ? res.fields[0] : f(res?.fields?.[0]);
}

function $resultOk(res) {
  return res && res.tag === "ok" ? $some(res.fields[0]) : $none;
}

function $resultErr(res) {
  return res && res.tag === "err" ? $some(res.fields[0]) : $none;
}

function $resultFold(res, onErr, onOk) {
  return res && res.tag === "ok" ? onOk(res.fields[0]) : onErr(res?.fields?.[0]);
}

function $resultOr(res, fallback) {
  return res && res.tag === "ok" ? $ok(res.fields[0]) : fallback;
}

function $resultFlatten(res) {
  return res && res.tag === "ok" ? res.fields[0] : res;
}

function $flatMap(xs, f) {
  const out = [];
  for (const item of xs) {
    const chunk = f(item);
    if (Array.isArray(chunk)) out.push(...chunk);
    else for (const el of chunk) out.push(el);
  }
  return out;
}

function $filterNot(coll, f) {
  return $filter(coll, ($x) => !f($x));
}

function $filterMap(xs, f) {
  const out = [];
  for (const item of xs) {
    const res = f(item);
    if (res && res.tag === "some") out.push(res.fields[0]);
  }
  return out;
}

function $listFindMap(xs, f) {
  for (const item of xs) {
    const res = f(item);
    if (res && res.tag === "some") return res;
  }
  return $none;
}

function $listTryMap(xs, f) {
  const out = [];
  for (const item of xs) {
    const res = f(item);
    if (res && res.tag === "err") return res;
    out.push(res.fields[0]);
  }
  return $ok(out);
}

function $listTryFold(xs, init, f) {
  let acc = init;
  for (const item of xs) {
    const res = f(acc, item);
    if (res && res.tag === "err") return res;
    acc = res.fields[0];
  }
  return $ok(acc);
}

function $listPartition(xs, pred) {
  const matched = [];
  const unmatched = [];
  for (const item of xs) {
    if (pred(item)) matched.push(item);
    else unmatched.push(item);
  }
  return [matched, unmatched];
}

function $listZip(xs, ys) {
  const len = Math.min(xs.length, ys.length);
  const out = [];
  for (let i = 0; i < len; i++) {
    out.push([xs[i], ys[i]]);
  }
  return out;
}

function $listUnzip(xs) {
  const left = [];
  const right = [];
  for (const pair of xs) {
    left.push(pair[0]);
    right.push(pair[1]);
  }
  return [left, right];
}

function $listMinBy(xs, f) {
  if (xs.length === 0) return $none;
  let best = xs[0];
  let bestKey = f(best);
  for (let i = 1; i < xs.length; i++) {
    const item = xs[i];
    const k = f(item);
    if (k < bestKey) {
      best = item;
      bestKey = k;
    }
  }
  return $some(best);
}

function $listMaxBy(xs, f) {
  if (xs.length === 0) return $none;
  let best = xs[0];
  let bestKey = f(best);
  for (let i = 1; i < xs.length; i++) {
    const item = xs[i];
    const k = f(item);
    if (k > bestKey) {
      best = item;
      bestKey = k;
    }
  }
  return $some(best);
}

function $listSplitAt(xs, n) {
  if (n <= 0) return [[], xs.slice()];
  if (n >= xs.length) return [xs.slice(), []];
  return [xs.slice(0, n), xs.slice(n)];
}

function $listWindows(xs, n) {
  if (n <= 0 || n > xs.length) return [];
  const out = [];
  const lastStart = xs.length - n;
  for (let i = 0; i <= lastStart; i++) {
    out.push(xs.slice(i, i + n));
  }
  return out;
}

function $listDedup(xs) {
  if (xs.length === 0) return [];
  const out = [xs[0]];
  let prev = xs[0];
  for (let i = 1; i < xs.length; i++) {
    const item = xs[i];
    if (!$eq(item, prev)) {
      out.push(item);
      prev = item;
    }
  }
  return out;
}

function $mapMapValues(m, f) {
  const out = new Map();
  for (const [k, v] of m) out.set(k, f(v));
  return out;
}

function $mapMapKeys(m, f) {
  const out = new Map();
  for (const [k, v] of m) {
    const nextKey = f(k);
    const hit = $mapFindKey(out, nextKey);
    out.set(hit.found ? hit.key : nextKey, v);
  }
  return out;
}

function $mapFilterValues(m, pred) {
  const out = new Map();
  for (const [k, v] of m) {
    if (pred(v)) out.set(k, v);
  }
  return out;
}

function $mapFilterKeys(m, pred) {
  const out = new Map();
  for (const [k, v] of m) {
    if (pred(k)) out.set(k, v);
  }
  return out;
}

function $mapMergeWith(m1, m2, f) {
  const out = new Map(m1);
  for (const [k, v] of m2) {
    const hit = $mapFindKey(out, k);
    if (hit.found) out.set(hit.key, f(out.get(hit.key), v));
    else out.set(k, v);
  }
  return out;
}

function $mapPick(m, keys) {
  const out = new Map();
  for (const k of keys) {
    const hit = $mapFindKey(m, k);
    if (hit.found) {
      const outHit = $mapFindKey(out, hit.key);
      out.set(outHit.found ? outHit.key : hit.key, m.get(hit.key));
    }
  }
  return out;
}

function $mapOmit(m, keys) {
  const out = new Map(m);
  for (const k of keys) {
    const hit = $mapFindKey(out, k);
    if (hit.found) out.delete(hit.key);
  }
  return out;
}

function $mapGetOr(m, k, fallback) {
  const hit = $mapFindKey(m, k);
  return hit.found ? m.get(hit.key) : fallback;
}

function $listGetOr(xs, idx, fallback) {
  if (!Array.isArray(xs)) {
    throw new TypeError(`list:get-or expected a List, got ${$toStr(xs)}`);
  }
  if (typeof idx !== "number" || idx < 0 || idx >= xs.length) return fallback;
  if (!Number.isInteger(idx)) return $listNthStrict(xs, idx);
  return xs[idx];
}

function $mapInvert(m) {
  const out = new Map();
  for (const [k, v] of m) {
    const hit = $mapFindKey(out, v);
    out.set(hit.found ? hit.key : v, k);
  }
  return out;
}

function $listTakeWhile(xs, pred) {
  const out = [];
  for (const item of xs) {
    if (!pred(item)) break;
    out.push(item);
  }
  return out;
}

function $listDropWhile(xs, pred) {
  let i = 0;
  while (i < xs.length && pred(xs[i])) i++;
  return xs.slice(i);
}

function $listEnumerate(xs) {
  const out = new Array(xs.length);
  for (let i = 0; i < xs.length; i++) out[i] = [i, xs[i]];
  return out;
}

function $listIndexBy(xs, f) {
  const out = new Map();
  for (const item of xs) {
    const key = f(item);
    const hit = $mapFindKey(out, key);
    out.set(hit.found ? hit.key : key, item);
  }
  return out;
}

function $setSubset(xs, ys) {
  if (xs.size > ys.size) return false;
  for (const item of xs) {
    if (!$setHas(ys, item)) return false;
  }
  return true;
}

function $setSuperset(xs, ys) {
  return $setSubset(ys, xs);
}

function $setDisjoint(xs, ys) {
  const [small, large] = xs.size <= ys.size ? [xs, ys] : [ys, xs];
  for (const item of small) {
    if ($setHas(large, item)) return false;
  }
  return true;
}

function $setSymmetricDifference(xs, ys) {
  const out = new Set();
  for (const x of xs) {
    if (!$setHas(ys, x)) out.add(x);
  }
  for (const y of ys) {
    if (!$setHas(xs, y) && !$setHas(out, y)) out.add(y);
  }
  return out;
}

function $strSplitOnce(s, sep) {
  const idx = s.indexOf(sep);
  if (idx < 0) return $none;
  return $some([s.slice(0, idx), s.slice(idx + sep.length)]);
}

function $strRsplitOnce(s, sep) {
  const idx = s.lastIndexOf(sep);
  if (idx < 0) return $none;
  return $some([s.slice(0, idx), s.slice(idx + sep.length)]);
}

function $strChars(s) {
  return Array.from(s);
}

function $strRepeat(s, n) {
  let acc = "";
  for (let k = n; k > 0; k -= 1) acc += s;
  return acc;
}

function $filterMapKv(m, f) {
  const out = new Map();
  for (const [k, v] of m) {
    const decision = f(k, v);
    if (decision && decision.tag === "keep") {
      const hit = $mapFindKey(out, decision.fields[0]);
      out.set(hit.found ? hit.key : decision.fields[0], decision.fields[1]);
    }
  }
  return out;
}

function $displayNumberBy(n, base) {
  if (!Number.isInteger(n) || n < 0 || !Number.isSafeInteger(n)) {
    throw new Error(`&number:display-by expected a non-negative integer, got ${$toStr(n)}`);
  }
  if (base === 2) return "0b" + n.toString(2);
  if (base === 8) return "0o" + n.toString(8);
  if (base === 16) return "0x" + n.toString(16);
  throw new Error(`&number:display-by expected base 2, 8, or 16, got ${$toStr(base)}`);
}

function $numberFits(n, tag) {
  if (typeof n !== "number") return false;
  const raw = typeof tag === "symbol" ? (Symbol.keyFor(tag) ?? "").replace(/^:/, "") : String(tag);
  const kind = raw.toLowerCase();
  if (kind === "f32" || kind === "float32") return Number.isFinite(n) && Object.is(Math.fround(n), n);
  if (kind === "f64" || kind === "float64") return Number.isFinite(n);
  if (!Number.isInteger(n)) return false;
  switch (kind) {
    case "i8":
    case "int8": return n >= -128 && n <= 127;
    case "i16":
    case "int16": return n >= -32768 && n <= 32767;
    case "i32":
    case "int32": return n >= -2147483648 && n <= 2147483647;
    case "i64":
    case "int64":
    case "isize": return Number.isSafeInteger(n);
    case "u8":
    case "uint8": return n >= 0 && n <= 255;
    case "u16":
    case "uint16": return n >= 0 && n <= 65535;
    case "u32":
    case "uint32": return n >= 0 && n <= 4294967295;
    case "u64":
    case "uint64":
    case "usize": return n >= 0 && Number.isSafeInteger(n);
    default: throw new Error(`&number:fits? unsupported numeric kind: ${raw}`);
  }
}

function $enumContains(e, k) {
  if (typeof k !== "number") {
    throw new TypeError(`Enum .contains? expected a Number index, got ${$toStr(k)}`);
  }
  return k >= 0 && k < e.fields.length + 1;
}

function $structContainsField(s, k) {
  if (!$isStruct(s)) throw new TypeError(`contains-field? expected a Struct, got ${$toStr(s)}`);
  if (typeof k !== "symbol") throw new TypeError(`contains-field? expected a Tag field key, got ${$toStr(k)}`);
  return $structContains(s, k);
}

function $containsIndex(coll, idx) {
  if (coll && coll.__kind === "dyn") {
    const fn = $implMethod(coll.vtable, "contains-index?");
    if (typeof fn === "function") return fn(coll.value, idx);
    coll = coll.value;
  }
  if (typeof idx !== "number") throw new TypeError(`contains-index? expected a Number index, got ${$toStr(idx)}`);
  if (!Number.isInteger(idx) || idx < 0) return false;
  if (Array.isArray(coll)) return idx < coll.length;
  if (typeof coll === "string") return idx < Array.from(coll).length;
  if ($isEnum(coll)) return idx <= coll.fields.length;
  return $callTrait(coll, "calcit.core/ContainsIndex", "contains-index?", idx);
}

function $structDefinition(s) {
  if (!$isStruct(s) || s.__struct === "_" || s.__struct === "AnonymousStruct") return $none;
  if (s[$STRUCT_DEF_SYM]) return $some(s[$STRUCT_DEF_SYM]);
  const reg = $structDefs.get(s.__struct);
  if (reg) return $some(reg);
  const fields = Object.keys(s).filter((k) => k !== "__struct").sort();
  const hasOwner = s.__struct.includes("/");
  const shortName = hasOwner ? s.__struct.slice(s.__struct.lastIndexOf("/") + 1) : s.__struct;
  const cmpKey = [hasOwner ? s.__struct : null, shortName, fields, fields.map(() => [0]), [], [], [], []];
  return $some(Object.freeze({ __kind: "struct-def", name: s.__struct, shortName, hasOwner, fields, cmpKey }));
}

function $structFieldTag(s, idx) {
  const def = $isStruct(s)
    ? Object.keys(s).filter((k) => k !== "__struct").sort()
    : (s && s.__kind === "struct-def" ? s.fields : null);
  if (!def) throw new TypeError(`&struct:field-tag expected a struct or struct-def, got ${$toStr(s)}`);
  if (!Number.isInteger(idx) || idx < 0 || idx >= def.length) {
    throw new RangeError(`&struct:field-tag index ${idx} out of range for ${def.length} fields`);
  }
  return Symbol.for(":" + def[idx]);
}

function $structGetName(s) {
  const raw = $isStruct(s) ? s.__struct : (s && s.__kind === "struct-def" ? s.name : null);
  if (!raw) throw new TypeError(`&struct:get-name expected a struct or struct-def, got ${$toStr(s)}`);
  const shortName = raw.includes("/") ? raw.slice(raw.lastIndexOf("/") + 1) : raw;
  return Symbol.for(":" + shortName);
}

function $structMatches(a, b) {
  if (!$isStruct(a)) {
    throw new TypeError(`&struct:matches? first argument requires a struct value, but received: ${$toStr(a)}`);
  }
  let rightDef = null;
  if (b && b.__kind === "struct-def") {
    rightDef = b;
  } else if ($isStruct(b)) {
    const opt = $structDefinition(b);
    if (opt.tag === "some") rightDef = opt.fields[0];
  } else {
    throw new TypeError(`&struct:matches? second argument requires a struct or struct-def, but received: ${$toStr(b)}`);
  }
  if (!rightDef) return false;
  if (!rightDef.hasOwner && !rightDef.name.includes("/")) {
    const aShort = a.__struct.includes("/") ? a.__struct.slice(a.__struct.lastIndexOf("/") + 1) : a.__struct;
    const bShort = rightDef.shortName ?? rightDef.name;
    if (aShort !== bShort) return false;
    const aKeys = Object.keys(a).filter((k) => k !== "__struct");
    return Array.isArray(rightDef.fields)
      && aKeys.length === rightDef.fields.length
      && rightDef.fields.every((f) => Object.prototype.hasOwnProperty.call(a, f));
  }
  if (a[$STRUCT_DEF_SYM]) return $eq(a[$STRUCT_DEF_SYM], rightDef);
  return a.__struct === rightDef.name;
}

function $nativeStructConstruct(proto, ...pairs) {
  if (!proto || proto.__kind !== "struct-def") {
    throw new TypeError(`&%{} requires a struct (from defstruct) as prototype, got ${$toStr(proto)}`);
  }
  if (pairs.length % 2 !== 0) throw new Error("&%{} expected field-value pairs");
  const expectedCount = proto.fields.length;
  if (pairs.length / 2 !== expectedCount) {
    throw new Error(`&%{} unexpected number of fields. Expected ${expectedCount}, but received ${pairs.length / 2}`);
  }
  const obj = { __struct: proto.name };
  const seen = new Set();
  for (let i = 0; i < pairs.length; i += 2) {
    const k = pairs[i];
    let field = null;
    if (typeof k === "symbol") field = (Symbol.keyFor(k) ?? "").replace(/^:/, "");
    else if (typeof k === "string") field = k;
    else if (k !== null && typeof k === "object" && k.__kind === "symbol") field = k.value;
    else throw new TypeError(`&%{} requires field in string/tag, but received: ${$toStr(k)}`);
    if (field === "__struct" || !proto.fields.includes(field)) {
      throw new TypeError(`&%{} unexpected field \`${field}\` for struct ${proto.name}`);
    }
    if (seen.has(field)) {
      throw new TypeError(`&%{} duplicate field: :${field}`);
    }
    seen.add(field);
    Object.defineProperty(obj, field, {
      value: pairs[i + 1],
      enumerable: true,
      configurable: true,
      writable: true,
    });
  }
  return !proto.hasOwner ? $withStructDef(obj, proto) : Object.freeze(obj);
}

function $traitCmpKeyFromObj(t) {
  if (Array.isArray(t.cmpKey)) return t.cmpKey;
  if (t.runtimeId !== null && t.runtimeId !== undefined) return [1, t.runtimeSource ?? 0, t.runtimeId];
  return [0, t.hasOwner ? t.name : null, t.shortName ?? t.name, t.methods ?? []];
}

function $parseRuntimeTypeExpr(expr, generics) {
  if (expr === null) return [1, "Nil"];
  if (expr === undefined) return [1, "Unit"];
  if (expr && expr.__kind === "trait-def") return [17, $traitCmpKeyFromObj(expr)];
  if (expr && expr.__kind === "struct-def") return [13, expr.cmpKey, []];
  if (expr && expr.__kind === "enum-def") return [14, expr.cmpKey, []];
  if ($isCirruQuote(expr)) return $parseRuntimeTypeExpr(expr.node, generics);
  const symText = (x) => {
    if (typeof x === "string") return x.replace(/^'/, "");
    if (x && x.__kind === "symbol") return x.value.replace(/^'/, "");
    if (typeof x === "symbol") return (Symbol.keyFor(x) ?? "").replace(/^:/, "");
    return null;
  };
  const parseFnSchemaMap = (m) => {
    if (m.size === 0) return [3];
    const argsList = $mapGet(m, Symbol.for(":args"));
    const retOpt = $mapGet(m, Symbol.for(":return"));
    const genOpt = $mapGet(m, Symbol.for(":generics"));
    const whereOpt = $mapGet(m, Symbol.for(":where"));
    const restOpt = $mapGet(m, Symbol.for(":rest"));
    const kindOpt = $mapGet(m, Symbol.for(":kind"));
    const asyncOpt = $mapGet(m, Symbol.for(":async"));
    const featOpt = $mapGet(m, Symbol.for(":features"));
    const openOpt = $mapGet(m, Symbol.for(":open"));
    const fnGens = genOpt.tag === "some" && Array.isArray(genOpt.fields[0])
      ? Array.from(new Set(genOpt.fields[0].map((g) => symText(g)).filter(Boolean)))
      : [];
    const allGens = [...generics, ...fnGens];
    const whereBounds = whereOpt.tag === "some" ? ($parseRuntimeWhereBounds(whereOpt.fields[0], allGens) ?? []) : [];
    const fnArgs = argsList.tag === "some" && Array.isArray(argsList.fields[0])
      ? argsList.fields[0].map((a) => $parseRuntimeTypeExpr(a, allGens))
      : [];
    const fnRet = retOpt.tag === "some" ? $parseRuntimeTypeExpr(retOpt.fields[0], allGens) : [0];
    const kindStr = kindOpt.tag === "some" && symText(kindOpt.fields[0])?.toLowerCase() === "macro" ? "macro" : "fn";
    const restKey = restOpt.tag === "some" ? $parseRuntimeTypeExpr(restOpt.fields[0], allGens) : null;
    const isAsync = asyncOpt.tag === "some" && Boolean(asyncOpt.fields[0]);
    const feats = featOpt.tag === "some" && featOpt.fields[0] instanceof Set
      ? Array.from(featOpt.fields[0], (f) => symText(f)).filter(Boolean).sort()
      : [];
    const openKey = openOpt.tag === "some" ? (symText(openOpt.fields[0]) ?? null) : null;
    return [22, fnGens, whereBounds, fnArgs, fnRet, kindStr, restKey, isAsync, feats, openKey];
  };
  if ($isEnum(expr) && symText(expr.tagVal ?? expr.tag) === "Fn" && expr.fields.length === 1 && expr.fields[0] instanceof Map) {
    return parseFnSchemaMap(expr.fields[0]);
  }
  if (Array.isArray(expr)) {
    if (expr.length === 2 && (symText(expr[0]) === "quote" || expr[0] === "quote")) {
      return $parseRuntimeTypeExpr(expr[1], generics);
    }
    const head = symText(expr[0]);
    if (head === "List") return [5, expr.length > 1 ? $parseRuntimeTypeExpr(expr[1], generics) : [0]];
    if (head === "Set") return [6, expr.length > 1 ? $parseRuntimeTypeExpr(expr[1], generics) : [0]];
    if (head === "Map") return [7, expr.length > 1 ? $parseRuntimeTypeExpr(expr[1], generics) : [0], expr.length > 2 ? $parseRuntimeTypeExpr(expr[2], generics) : [0]];
    if (head === "Tuple") return [8, expr.slice(1).map((s) => $parseRuntimeTypeExpr(s, generics))];
    if (head === "Ref") return [9, expr.length > 1 ? $parseRuntimeTypeExpr(expr[1], generics) : [0]];
    if (head === "Variadic") return [10, expr.length > 1 ? $parseRuntimeTypeExpr(expr[1], generics) : [0]];
    if (head === "JsNullish") return [11, "js-host", expr.length > 1 ? $parseRuntimeTypeExpr(expr[1], generics) : [0]];
    if (head === "Option") return [14, $coreOptionDef.cmpKey, [expr.length > 1 ? $parseRuntimeTypeExpr(expr[1], generics) : [0]]];
    if (head === "Result") return [14, $coreResultDef.cmpKey, [expr.length > 1 ? $parseRuntimeTypeExpr(expr[1], generics) : [0], expr.length > 2 ? $parseRuntimeTypeExpr(expr[2], generics) : [0]]];
    if (head === "::" && symText(expr[1]) === "Fn" && expr[2] instanceof Map) {
      return parseFnSchemaMap(expr[2]);
    }
    if (head) return [20, head, expr.slice(1).map((a) => $parseRuntimeTypeExpr(a, generics))];
  }
  const s = symText(expr);
  if (s !== null) {
    if (generics.includes(s)) return [4, s];
    if (s === "Dynamic") return [0];
    if (s === "AnyFn" || s === "fn") return [3];
    if (s === "List") return [5, [0]];
    if (s === "Set") return [6, [0]];
    if (s === "Map") return [7, [0], [0]];
    if (s === "Ref") return [9, [0]];
    if (["Nil", "Unit", "Bool", "Number", "String", "Symbol", "Tag", "Buffer", "BufList", "CirruQuote", "Method", "FfiResource", "Any", "JsObject", "Never"].includes(s)) {
      return [1, s];
    }
    if (s === "StructDef") return [12, ":struct-def"];
    if (s === "EnumDef") return [12, ":enum-def"];
    if (s === "Trait") return [12, ":trait"];
    if (s === "Impl") return [12, ":impl"];
    if (s === "AnyStruct") return [12, ":struct"];
    if (s === "AnyEnum") return [12, ":enum"];
    return [20, s, []];
  }
  return [0];
}

function $parseRuntimeGenerics(form) {
  if (!Array.isArray(form)) return null;
  const vars = [];
  for (const item of form) {
    if (item && item.__kind === "symbol") {
      vars.push(item.value.replace(/^'/, ""));
    } else if (Array.isArray(item) && item.length === 2 && item[0] && item[0].__kind === "symbol" && item[0].value === "quote" && item[1] && item[1].__kind === "symbol") {
      vars.push(item[1].value.replace(/^'/, ""));
    } else {
      return null;
    }
  }
  return Array.from(new Set(vars));
}

function $parseRuntimeWhereBounds(form, generics) {
  const m = form instanceof Map ? form : (Array.isArray(form) && form.length === 1 && form[0] instanceof Map ? form[0] : null);
  if (!m) return null;
  const bounds = [];
  for (const [k, v] of m.entries()) {
    let gName = null;
    if (k && k.__kind === "symbol") gName = k.value.replace(/^'/, "");
    else if (typeof k === "string") gName = k.replace(/^:/, "").replace(/^'/, "");
    if (!gName || !generics.includes(gName)) continue;
    let traitList = null;
    if (v && v.__kind === "trait-def") traitList = [v];
    else if (Array.isArray(v) && v.every((x) => x && x.__kind === "trait-def")) traitList = v;
    if (!traitList || traitList.length === 0) continue;
    bounds.push([gName, traitList.map($traitCmpKeyFromObj)]);
  }
  bounds.sort((a, b) => $cmpUnicode(a[0], b[0]));
  return bounds;
}

function $traitNew(nameArg, methodsArg, requiresArg) {
  let shortName = null;
  if (typeof nameArg === "symbol") shortName = (Symbol.keyFor(nameArg) ?? "").replace(/^:/, "");
  else if (nameArg && nameArg.__kind === "symbol") shortName = nameArg.value;
  else throw new TypeError(`&trait::new expects a tag/symbol as name, got ${$toStr(nameArg)}`);
  if (!Array.isArray(methodsArg)) throw new TypeError(`&trait::new expects a list of method specs, got ${$toStr(methodsArg)}`);
  const methods = [];
  for (const entry of methodsArg) {
    if (!Array.isArray(entry) || entry.length !== 2) {
      throw new TypeError(`&trait::new expects (method type) pairs, got ${$toStr(entry)}`);
    }
    const m = entry[0];
    if (typeof m === "symbol") methods.push((Symbol.keyFor(m) ?? "").replace(/^:/, ""));
    else if (m && m.__kind === "symbol") methods.push(m.value);
    else throw new TypeError(`&trait::new expects method names as tags/symbols, got ${$toStr(m)}`);
  }
  if (requiresArg !== undefined) {
    if (!Array.isArray(requiresArg) || !requiresArg.every((r) => r && r.__kind === "trait-def")) {
      throw new TypeError(`trait ${shortName} expects requires entries as a list of traits`);
    }
  }
  const runtimeId = $traitIdBox.next++;
  return Object.freeze({
    __kind: "trait-def",
    name: shortName,
    shortName,
    hasOwner: false,
    runtimeSource: 1,
    runtimeId,
    methods,
    cmpKey: [1, 1, runtimeId],
  });
}

function $implNew(head, ...items) {
  let name = null;
  let origin = null;
  if (head && head.__kind === "trait-def") {
    name = head.shortName ?? head.name;
    origin = head;
  } else if (typeof head === "symbol") {
    name = (Symbol.keyFor(head) ?? "").replace(/^:/, "");
  } else if (head && head.__kind === "symbol") {
    name = head.value;
  } else if (typeof head === "string") {
    name = head;
  } else {
    throw new TypeError(`&impl::new requires a trait or name, got ${$toStr(head)}`);
  }
  const pairs = [];
  const srcItems = items.length === 1 && items[0] && items[0].__kind === "impl-def"
    ? (items[0].fields ?? []).map((f) => [Symbol.for(":" + f), $implMethod(items[0], f)])
    : items;
  for (const item of srcItems) {
    let kRaw;
    let fnVal;
    if (Array.isArray(item) && item.length === 2) {
      [kRaw, fnVal] = item;
    } else if ($isEnum(item) && item.fields.length === 1) {
      kRaw = item.tagVal !== undefined ? item.tagVal : Symbol.for(":" + item.tag);
      fnVal = item.fields[0];
    } else {
      throw new TypeError(`&impl::new expects (field value) pairs, got ${$toStr(item)}`);
    }
    const fName = typeof kRaw === "symbol"
      ? (Symbol.keyFor(kRaw) ?? "").replace(/^:/, "")
      : (kRaw && kRaw.__kind === "symbol" ? kRaw.value : String(kRaw));
    if (fName === "&associated-types") continue;
    pairs.push([fName, fnVal]);
  }
  pairs.sort((a, b) => $cmpUnicode(a[0], b[0]));
  for (let i = 1; i < pairs.length; i++) {
    if (pairs[i - 1][0] === pairs[i][0]) throw new Error(`&impl::new duplicated field: :${pairs[i][0]}`);
  }
  const fields = pairs.map((p) => p[0]);
  const methodsObj = {};
  for (const [k, v] of pairs) {
    Object.defineProperty(methodsObj, k, {
      value: v,
      enumerable: true,
      configurable: true,
      writable: true,
    });
  }
  const originKey = origin ? $traitCmpKeyFromObj(origin) : null;
  return $makeImplDef(name, origin, fields, [name, originKey, fields], methodsObj);
}

function $implOrigin(imp) {
  if (!imp || imp.__kind !== "impl-def") throw new TypeError(`&impl:origin expected an impl, got ${$toStr(imp)}`);
  return imp.origin ? $some(imp.origin) : $none;
}

function $implGet(imp, k) {
  if (!imp || imp.__kind !== "impl-def") throw new TypeError(`&impl:get expected an impl, got ${$toStr(imp)}`);
  const name = typeof k === "symbol"
    ? (Symbol.keyFor(k) ?? "").replace(/^:/, "")
    : (k && k.__kind === "symbol" ? k.value : String(k));
  if (!(imp.fields ?? []).includes(name)) throw new Error(`&impl:get cannot find method \`${name}\` in impl \`${imp.name}\``);
  return $implMethod(imp, name);
}

function $implNth(imp, idx) {
  if (!imp || imp.__kind !== "impl-def") throw new TypeError(`&impl:nth expected an impl, got ${$toStr(imp)}`);
  if (!Number.isInteger(idx) || idx < 0 || idx >= (imp.fields ?? []).length) {
    throw new RangeError(`&impl:nth index ${idx} out of bounds for impl \`${imp.name}\``);
  }
  return $implMethod(imp, imp.fields[idx]);
}

function $parseStructFieldDefault(rawForm, fTy) {
  let form = rawForm;
  while (true) {
    if ($isCirruQuote(form)) {
      form = form.node;
      continue;
    }
    if (Array.isArray(form) && form.length === 2) {
      const h = form[0];
      const hName = typeof h === "string" ? h : (h && h.__kind === "symbol" ? h.value : null);
      if (hName === "quote") {
        form = form[1];
        continue;
      }
    }
    break;
  }
  let defKey = null;
  if (typeof form === "boolean") {
    defKey = [1, form];
  } else if (typeof form === "number") {
    defKey = [2, form];
  } else if (typeof form === "symbol") {
    defKey = [4, (Symbol.keyFor(form) ?? String(form)).replace(/^:/, "")];
  } else if (typeof form === "string") {
    if (rawForm !== form) {
      if (form === "true" || form === "false") defKey = [1, form === "true"];
      else if (form.startsWith(":")) defKey = [4, form.slice(1)];
      else if (form.startsWith("|") || form.startsWith("\"")) defKey = [3, form.slice(1)];
      else if (/^[+-]?(?:\d+(?:\.\d*)?|\.\d+)(?:[eE][+-]?\d+)?$/.test(form)) defKey = [2, Number(form)];
    } else {
      defKey = [3, form];
    }
  } else if (Array.isArray(form)) {
    if (form.length === 0) {
      defKey = [5];
    } else if (form.length === 1) {
      const h = form[0];
      const hName = typeof h === "string" ? h : (h && h.__kind === "symbol" ? h.value : null);
      if (hName === "[]") defKey = [5];
      else if (hName === "{}" || hName === "&{}") defKey = [6];
      else if (hName === '#{}') defKey = [7];
    }
  } else if (form instanceof Map && form.size === 0) {
    defKey = [6];
  } else if (form instanceof Set && form.size === 0) {
    defKey = [7];
  }
  if (!defKey) {
    throw new TypeError(`&struct-def:new expected a literal Number, String, Tag, Bool, or empty [], {}, #{}, got ${$toStr(rawForm)}`);
  }
  if (fTy[0] === 4) {
    throw new TypeError("a field typed by a generic parameter cannot have a literal default");
  }
  if ((fTy[0] === 14 && $eq(fTy[1], $coreOptionDef.cmpKey)) || (fTy[0] === 20 && (fTy[1] === "Option" || fTy[1] === "calcit.core/Option"))) {
    throw new TypeError("an Option field already defaults to Option :none");
  }
  if (fTy[0] === 1) {
    const prim = fTy[1];
    const ok = (prim === "Bool" && defKey[0] === 1)
      || (prim === "Number" && defKey[0] === 2)
      || (prim === "String" && defKey[0] === 3)
      || (prim === "Tag" && defKey[0] === 4);
    if (!ok) throw new TypeError(`&struct-def:new field default does not match field type ${prim}`);
  } else if ((fTy[0] === 5 && defKey[0] !== 5) || (fTy[0] === 6 && defKey[0] !== 7) || (fTy[0] === 7 && defKey[0] !== 6)) {
    throw new TypeError("&struct-def:new field default does not match container field type");
  }
  return defKey;
}

function $structDefNew(nameArg, ...rest) {
  if (typeof nameArg !== "symbol") throw new TypeError(`&struct-def:new expects a tag name, got ${$toStr(nameArg)}`);
  const shortName = (Symbol.keyFor(nameArg) ?? "").replace(/^:/, "");
  let idx = 0;
  let generics = [];
  if (idx < rest.length) {
    const maybeGen = $parseRuntimeGenerics(rest[idx]);
    if (maybeGen !== null) {
      generics = maybeGen;
      idx++;
    }
  }
  let whereBounds = [];
  if (idx < rest.length) {
    const maybeWhere = $parseRuntimeWhereBounds(rest[idx], generics);
    if (maybeWhere !== null) {
      whereBounds = maybeWhere;
      idx++;
    }
  }
  const entries = [];
  for (; idx < rest.length; idx++) {
    const item = rest[idx];
    if (!Array.isArray(item) || item.length < 2 || item.length > 3) {
      throw new TypeError(`&struct-def:new expects field pair lists, got ${$toStr(item)}`);
    }
    const fRaw = item[0];
    const fName = typeof fRaw === "symbol"
      ? (Symbol.keyFor(fRaw) ?? "").replace(/^:/, "")
      : (fRaw && fRaw.__kind === "symbol" ? fRaw.value : String(fRaw));
    const fTy = $parseRuntimeTypeExpr(item[1], generics);
    const fDef = item.length === 3 ? $parseStructFieldDefault(item[2], fTy) : null;
    entries.push([fName, fTy, fDef]);
  }
  entries.sort((a, b) => $cmpUnicode(a[0], b[0]));
  for (let i = 1; i < entries.length; i++) {
    if (entries[i - 1][0] === entries[i][0]) throw new Error(`&struct-def:new duplicated field: :${entries[i][0]}`);
  }
  const fields = entries.map((e) => e[0]);
  const fieldTypes = entries.map((e) => e[1]);
  const fieldDefaults = entries.some((e) => e[2] !== null) ? entries.map((e) => e[2]) : [];
  const cmpKey = [null, shortName, fields, fieldTypes, generics, whereBounds, fieldDefaults, []];
  return Object.freeze({ __kind: "struct-def", name: shortName, shortName, hasOwner: false, fields, cmpKey });
}

function $enumDefNew(nameArg, ...rest) {
  if (typeof nameArg !== "symbol") throw new TypeError(`&enum-def:new expects a tag name, got ${$toStr(nameArg)}`);
  const shortName = (Symbol.keyFor(nameArg) ?? "").replace(/^:/, "");
  let idx = 0;
  let generics = [];
  if (idx < rest.length) {
    const maybeGen = $parseRuntimeGenerics(rest[idx]);
    if (maybeGen !== null) {
      generics = maybeGen;
      idx++;
    }
  }
  let whereBounds = [];
  if (idx < rest.length) {
    const maybeWhere = $parseRuntimeWhereBounds(rest[idx], generics);
    if (maybeWhere !== null) {
      whereBounds = maybeWhere;
      idx++;
    }
  }
  if (idx >= rest.length) throw new Error("&enum-def:new expects at least one variant");
  const rawVariants = [];
  for (; idx < rest.length; idx++) {
    const item = rest[idx];
    if (!Array.isArray(item) || item.length === 0) {
      throw new TypeError(`&enum-def:new expects non-empty variant lists, got ${$toStr(item)}`);
    }
    const vRaw = item[0];
    const vTag = typeof vRaw === "symbol"
      ? (Symbol.keyFor(vRaw) ?? "").replace(/^:/, "")
      : (vRaw && vRaw.__kind === "symbol" ? vRaw.value : null);
    if (!vTag) throw new TypeError(`&enum-def:new variant expects a tag, got ${$toStr(vRaw)}`);
    const payloads = item.slice(1);
    rawVariants.push([vTag, payloads]);
  }
  rawVariants.sort((a, b) => $cmpUnicode(a[0], b[0]));
  for (let i = 1; i < rawVariants.length; i++) {
    if (rawVariants[i - 1][0] === rawVariants[i][0]) throw new Error(`&enum-def:new duplicated variant: :${rawVariants[i][0]}`);
  }
  const variants = rawVariants.map(([tag, ps]) => [tag, ps.map((p) => $toStr(p))]);
  const cmpVariants = rawVariants.map(([tag, ps]) => [tag, ps.map((p) => $parseRuntimeTypeExpr(p, generics))]);
  const cmpKey = [null, shortName, generics, whereBounds, cmpVariants, []];
  return Object.freeze({ __kind: "enum-def", name: shortName, shortName, hasOwner: false, variants, cmpKey });
}

function $enumDefHasVariant(enumDef, tagVal) {
  if (!enumDef || enumDef.__kind !== "enum-def") throw new TypeError(`&enum-def:has-variant? expected an EnumDef, got ${$toStr(enumDef)}`);
  if (typeof tagVal !== "symbol") throw new TypeError(`&enum-def:has-variant? expected a tag, got ${$toStr(tagVal)}`);
  const t = (Symbol.keyFor(tagVal) ?? "").replace(/^:/, "");
  return enumDef.variants.some((v) => v[0] === t);
}

function $enumDefVariantArity(enumDef, tagVal) {
  if (!enumDef || enumDef.__kind !== "enum-def") throw new TypeError(`&enum-def:variant-arity expected an EnumDef, got ${$toStr(enumDef)}`);
  if (typeof tagVal !== "symbol") throw new TypeError(`&enum-def:variant-arity expected a tag, got ${$toStr(tagVal)}`);
  const t = (Symbol.keyFor(tagVal) ?? "").replace(/^:/, "");
  const found = enumDef.variants.find((v) => v[0] === t);
  if (!found) throw new Error(`&enum-def:variant-arity: enum \`${enumDef.shortName ?? enumDef.name}\` does not have variant \`${t}\``);
  return found[1].length;
}

function $typeOf(v) {
  if (v === null) return Symbol.for(":nil");
  if (v === undefined) return Symbol.for(":unit");
  if (typeof v === "boolean") return Symbol.for(":bool");
  if (typeof v === "number") return Symbol.for(":number");
  if (typeof v === "string") return Symbol.for(":string");
  if (typeof v === "symbol") return Symbol.for(":tag");
  if (typeof v === "function") return Symbol.for(":fn");
  if (Array.isArray(v)) return v.__bufList ? Symbol.for(":buf-list") : Symbol.for(":list");
  if (v instanceof Map) return Symbol.for(":map");
  if (v instanceof Set) return Symbol.for(":set");
  if (v instanceof Uint8Array) return Symbol.for(":buffer");
  if ($isRef(v)) return Symbol.for(":ref");
  if ($isStruct(v)) return Symbol.for(":struct");
  if ($isEnum(v)) return Symbol.for(":enum");
  if ($isCirruQuote(v)) return Symbol.for(":cirru-quote");
  if (v && v.__kind === "symbol") return Symbol.for(":symbol");
  if (v && v.__kind === "any") return Symbol.for(":any-box");
  if (v && v.__kind === "dyn") return Symbol.for(":dyn-trait");
  if (v && v.__kind === "struct-def") return Symbol.for(":struct-def");
  if (v && v.__kind === "enum-def") return Symbol.for(":enum-def");
  if (v && v.__kind === "union-def") return Symbol.for(":union-def");
  if (v && v.__kind === "trait-def") return Symbol.for(":trait");
  if (v && v.__kind === "impl-def") return Symbol.for(":impl");
  return Symbol.for(":js-object");
}

function $fnv1a32(str, seed = 0x811c9dc5) {
  let h = seed >>> 0;
  for (let i = 0; i < str.length; i++) {
    h ^= str.charCodeAt(i);
    h = Math.imul(h, 0x01000193) >>> 0;
  }
  return h >>> 0;
}

function $mixHash(acc, item) {
  let h = (acc ^ (item >>> 0)) >>> 0;
  h = Math.imul(h, 0x01000193) >>> 0;
  return h;
}

function $hash(v) {
  if (v === null) return 0x10000001;
  if (v === undefined) return 0x10000002;
  if (typeof v === "boolean") return v ? 0x10000003 : 0x10000004;
  if (typeof v === "number") {
    if (Number.isNaN(v)) return 0x7ff80000;
    if (v === 0) return 0x20000000;
    return $fnv1a32("n:" + String(v));
  }
  if (typeof v === "string") return $fnv1a32("s:" + v);
  if (typeof v === "symbol") return $fnv1a32("t:" + (Symbol.keyFor(v) ?? String(v)));
  if (v !== null && typeof v === "object" && v.__kind === "symbol") return $fnv1a32("sym:" + v.value);
  if (Array.isArray(v)) {
    let h = 0x30000001;
    for (const el of v) h = $mixHash(h, $hash(el));
    return h;
  }
  if (v instanceof Uint8Array) {
    let h = 0x30000002;
    for (const b of v) h = $mixHash(h, b);
    return h;
  }
  if (v instanceof Set) {
    let sum = 0;
    for (const el of v) sum = (sum + $hash(el)) >>> 0;
    return $mixHash(0x30000003, sum);
  }
  if (v instanceof Map) {
    let sum = 0;
    for (const [k, val] of v) sum = (sum + $mixHash($hash(k), $hash(val))) >>> 0;
    return $mixHash(0x30000004, sum);
  }
  if ($isStruct(v)) {
    let h = $fnv1a32("st:" + v.__struct);
    for (const k of Object.keys(v).sort()) {
      if (k !== "__struct") h = $mixHash($mixHash(h, $fnv1a32(k)), $hash(v[k]));
    }
    return h;
  }
  if ($isEnum(v)) {
    const tv = v.tagVal !== undefined ? v.tagVal : Symbol.for(":" + v.tag);
    let h = $mixHash(0x30000005, $hash(tv));
    const n = $enumArity(v);
    for (let i = 0; i < n; i++) h = $mixHash(h, $hash($enumAt(v, i)));
    return h;
  }
  if (v !== null && typeof v === "object" && v.__kind === "any") {
    return $mixHash($fnv1a32(`any:${v.typeKey}#${v.typeHash}`), $hash(v.value));
  }
  if (v !== null && typeof v === "object" && v.__kind === "dyn") {
    const hFn = $implMethod(v.vtable, "hash");
    if (typeof hFn === "function") return hFn(v.value) >>> 0;
    return $mixHash($fnv1a32("dyn:" + v.trait), $hash(v.value));
  }
  if ($isCirruQuote(v)) {
    return $mixHash(0x30000006, $hash(v.node));
  }
  if (v !== null && typeof v === "object" && v.__kind === "struct-def") {
    return $mixHash(0x40000001, $hash(v.cmpKey ?? v.name));
  }
  if (v !== null && typeof v === "object" && v.__kind === "enum-def") {
    return $mixHash(0x40000002, $hash(v.cmpKey ?? v.name));
  }
  if (v !== null && typeof v === "object" && v.__kind === "union-def") {
    return $mixHash(0x40000005, $hash(v.cmpKey ?? v.name));
  }
  if (v !== null && typeof v === "object" && v.__kind === "trait-def") {
    return $mixHash(0x40000003, $hash($traitCmpKeyFromObj(v)));
  }
  if (v !== null && typeof v === "object" && v.__kind === "impl-def") {
    return $mixHash(0x40000004, $hash(v.cmpKey));
  }
  if (typeof v === "function") {
    return $fnv1a32("fn:" + String($fnId(v)));
  }
  return 0x40000000;
}

const $shapeCache = new Map();
function $loadShapeGraph(shapeJson) {
  let g = $shapeCache.get(shapeJson);
  if (!g) {
    g = JSON.parse(shapeJson);
    $shapeCache.set(shapeJson, g);
  }
  return g;
}

function $unquoteCirruLeaf(tok) {
  if (typeof tok !== "string" || !tok.startsWith("\"")) return tok;
  if (tok.length < 2 || !tok.endsWith("\"")) throw new Error(`Unclosed string literal: ${tok}`);
  let out = "";
  for (let i = 1; i < tok.length - 1; i++) {
    const c = tok[i];
    if (c !== "\\") {
      out += c;
      continue;
    }
    i++;
    if (i >= tok.length - 1) throw new Error("Incomplete escape sequence");
    const esc = tok[i];
    if (esc === "\"") out += "\"";
    else if (esc === "'") out += "'";
    else if (esc === "t") out += "\t";
    else if (esc === "n") out += "\n";
    else if (esc === "r") out += "\r";
    else if (esc === "\\") out += "\\";
    else if (esc === "u") throw new Error("Unicode escape sequences (\\u) are not supported");
    else throw new Error(`Invalid escape sequence: \\${esc}`);
  }
  return out;
}

function $parseEdnScalar(rawTok) {
  const tok = $unquoteCirruLeaf(rawTok);
  if (tok === "nil") return null;
  if (tok === "true") return true;
  if (tok === "false") return false;
  if (tok.startsWith(":")) return Symbol.for(tok);
  if (tok.startsWith("|") || tok.startsWith("\"")) return tok.slice(1);
  if (tok.startsWith("'")) return $sym(tok.slice(1));
  if (/^[+-]?(?:\d+(?:\.\d*)?|\.\d+)(?:[eE][+-]?\d+)?$/.test(tok)) return Number(tok);
  throw new Error(`Invalid Cirru EDN token: ${rawTok}`);
}

function $tokenizeEdnLine(line) {
  const tokens = [];
  let i = 0;
  while (i < line.length) {
    const ch = line[i];
    if (ch === "\t") throw new Error("Tab is not allowed in Cirru EDN");
    if (ch === " " || ch === ",") {
      i++;
      continue;
    }
    if (ch === ";") break;
    if (ch === "(" || ch === ")") {
      tokens.push(ch);
      i++;
      continue;
    }
    if (ch === "\"") {
      let j = i + 1;
      while (j < line.length) {
        if (line[j] === "\\") j += 2;
        else if (line[j] === "\"") {
          j++;
          break;
        } else j++;
      }
      tokens.push(line.slice(i, j));
      i = j;
      continue;
    }
    let j = i;
    while (j < line.length && line[j] !== " " && line[j] !== "(" && line[j] !== ")") {
      if (line[j] === "\t") throw new Error("Tab is not allowed in Cirru EDN");
      j++;
    }
    tokens.push(line.slice(i, j));
    i = j;
  }
  return tokens;
}

function $parseCirruTree(raw) {
  const rawLines = raw.replace(/\r\n/g, "\n").split("\n");
  const lines = [];
  for (const line of rawLines) {
    let indent = 0;
    while (indent < line.length && line[indent] === " ") indent++;
    const rest = line.slice(indent);
    if (rest.trim().length === 0) {
      if (line.includes("\t")) throw new Error("Tab is not allowed in Cirru EDN");
      continue;
    }
    if (rest.trimStart().startsWith(";")) continue;
    const leadingComma = rest.startsWith(",");
    lines.push({ indent, leadingComma, tokens: $tokenizeEdnLine(rest) });
  }
  if (lines.length === 0) throw new Error("Empty Cirru EDN input");

  function parseInlineTokens(tokens, posRef) {
    const items = [];
    while (posRef.idx < tokens.length) {
      const tok = tokens[posRef.idx++];
      if (tok === ")") break;
      if (tok === "$") {
        const sub = parseInlineTokens(tokens, posRef);
        Object.defineProperty(sub, "__fromDollar", { value: true, enumerable: false });
        items.push(sub);
        break;
      }
      if (tok === "(") {
        items.push(parseInlineTokens(tokens, posRef));
      } else {
        items.push(tok);
      }
    }
    return items;
  }

  function attachBlockChild(target, child) {
    const last = target[target.length - 1];
    if (Array.isArray(last) && last.__fromDollar) {
      attachBlockChild(last, child);
    } else {
      target.push(child);
    }
  }

  function parseBlock(lineIdxRef, minIndent) {
    const line = lines[lineIdxRef.idx++];
    const posRef = { idx: 0 };
    const headItems = parseInlineTokens(line.tokens, posRef);
    while (lineIdxRef.idx < lines.length && lines[lineIdxRef.idx].indent > line.indent) {
      attachBlockChild(headItems, parseBlock(lineIdxRef, lines[lineIdxRef.idx].indent));
    }
    if (line.leadingComma && headItems.length === 1) {
      return headItems[0];
    }
    if (headItems.length === 1 && !Array.isArray(headItems[0]) && line.indent === minIndent && !raw.trimStart().startsWith("(")) {
      const only = headItems[0];
      if (only !== "{}" && only !== "[]" && only !== '#{}') return only;
    }
    return headItems;
  }

  const ref = { idx: 0 };
  return parseBlock(ref, lines[0].indent);
}

function $evalEdnNode(node, strictRecords = false) {
  if (!Array.isArray(node)) return $parseEdnScalar(node);
  if (node.length === 0) return [];
  const evalChild = (child) => $evalEdnNode(child, strictRecords);
  const head = $unquoteCirruLeaf(node[0]);
  if (head === "[]") return node.slice(1).map(evalChild);
  if (head === '#{}') return $setInclude(new Set(), ...node.slice(1).map(evalChild));
  if (head === "{}") {
    const out = new Map();
    for (const entry of node.slice(1)) {
      if (!Array.isArray(entry) || entry.length < 2) throw new Error("Invalid map entry in Cirru EDN");
      const k = evalChild(entry[0]);
      const v = evalChild(entry[1]);
      const hit = $mapFindKey(out, k);
      out.set(hit.found ? hit.key : k, v);
    }
    return out;
  }
  if (head === "::") {
    const rawTag = evalChild(node[1]);
    const tagName = typeof rawTag === "symbol"
      ? (Symbol.keyFor(rawTag) ?? "").replace(/^:/, "")
      : (rawTag && rawTag.__kind === "symbol" ? rawTag.value : String(rawTag));
    const fields = node.slice(2).map(evalChild);
    return $anonEnum(Symbol.for(":" + tagName), ...fields);
  }
  if (head === "%::") {
    const rawEnum = evalChild(node[1]);
    const enumName = typeof rawEnum === "symbol"
      ? (Symbol.keyFor(rawEnum) ?? "").replace(/^:/, "")
      : (rawEnum && rawEnum.__kind === "symbol" ? rawEnum.value : String(rawEnum));
    const tagSym = evalChild(node[2]);
    const tag = typeof tagSym === "symbol"
      ? (Symbol.keyFor(tagSym) ?? "").replace(/^:/, "")
      : (tagSym && tagSym.__kind === "symbol" ? tagSym.value : String(tagSym));
    const fields = node.slice(3).map(evalChild);
    return Object.freeze({ __enum: enumName, tag, fields });
  }
  if (head === "%{}") {
    const rawStruct = evalChild(node[1]);
    const structName = typeof rawStruct === "symbol"
      ? (Symbol.keyFor(rawStruct) ?? "").replace(/^:/, "")
      : (rawStruct && rawStruct.__kind === "symbol" ? rawStruct.value : String(rawStruct));
    const obj = { __struct: structName };
    for (const entry of node.slice(2)) {
      if (!Array.isArray(entry) || entry.length < 2) throw new Error("Invalid record entry in Cirru EDN");
      const k = evalChild(entry[0]);
      const field = typeof k === "symbol" ? (Symbol.keyFor(k) ?? "").replace(/^:/, "") : String(k);
      if (field === "__struct") throw new Error("Reserved field `__struct` in Cirru EDN record");
      if (strictRecords && Object.hasOwn(obj, field)) {
        throw new Error(`struct :${structName} has duplicate field :${field}`);
      }
      Object.defineProperty(obj, field, {
        value: evalChild(entry[1]),
        enumerable: true,
        configurable: true,
        writable: true,
      });
    }
    return Object.freeze(obj);
  }
  if (head === "quote") {
    const unq = (n) => (Array.isArray(n) ? n.map(unq) : $unquoteCirruLeaf(n));
    return $cirruQuote(unq(node[1]));
  }
  if (head === "buf") {
    const items = node.slice(1).filter((c) => !(Array.isArray(c) && c[0] === ";"));
    if (items.length === 0) return new Uint8Array(0);
    if (items.length === 1) {
      if (Array.isArray(items[0])) throw new Error("expected hex string in buffer, got list");
      const rawHex = $unquoteCirruLeaf(items[0]);
      const hexStr = rawHex.startsWith("|") ? rawHex.slice(1) : rawHex;
      if (!rawHex.startsWith("|") && hexStr.length === 0) {
        throw new Error("expected non-empty even-length hex string in buffer, got empty leaf");
      }
      if (hexStr.length % 2 !== 0 || !/^[0-9a-fA-F]*$/.test(hexStr)) {
        throw new Error(`invalid hex string in buffer, got: ${rawHex}`);
      }
      const out = new Uint8Array(hexStr.length >> 1);
      for (let i = 0; i < out.length; i++) {
        out[i] = parseInt(hexStr.slice(i * 2, i * 2 + 2), 16);
      }
      return out;
    }
    const out = new Uint8Array(items.length);
    for (let i = 0; i < items.length; i++) {
      if (Array.isArray(items[i])) throw new Error("expected length 2 hex string in buffer, got list");
      const leaf = $unquoteCirruLeaf(items[i]);
      if (!/^[0-9a-fA-F]{2}$/.test(leaf)) {
        throw new Error(`expected length 2 hex string in buffer, got: ${leaf}`);
      }
      out[i] = parseInt(leaf, 16);
    }
    return out;
  }
  if (head === "do" && node.length === 2) return evalChild(node[1]);
  return node.map(evalChild);
}

function $typeLabel(v) {
  if (v === null) return "nil";
  if (v === undefined) return "&unit";
  if (typeof v === "boolean") return "bool";
  if (typeof v === "number") return "number";
  if (typeof v === "string") return "string";
  if (typeof v === "symbol") return "tag";
  if (v && v.__kind === "symbol") return "symbol";
  if ($isCirruQuote(v)) return "cirru-quote";
  if (Array.isArray(v)) return v.__bufList ? "buf-list" : "list";
  if (v instanceof Map) return "map";
  if (v instanceof Set) return "set";
  if (v instanceof Uint8Array) return "buffer";
  if ($isRef(v)) return "ref";
  if ($isStruct(v)) return "struct";
  if ($isEnum(v)) return "enum";
  return typeof v;
}

function $isClosedWireEnum(val) {
  return $isEnum(val) && (val.__enum === "calcit.core/JsonValue" || val.__enum === "calcit.core/EdnValue");
}

const $MAX_DECODE_DEPTH = 1024;
const $DECODE_FAIL = Symbol("calcit.decode_fail");

function $decodeFail(errBox, msg) {
  if (!errBox) throw new Error(msg);
  errBox.msg = msg;
  return $DECODE_FAIL;
}

class $DecodeDepthError extends Error {
  constructor(path) {
    super(`${path}: decode nesting exceeds ${$MAX_DECODE_DEPTH}`);
  }
}

function $unwrapClosedWireMap(entries, normalizeMapKeys, path, errBox = null) {
  if (!normalizeMapKeys) return new Map(entries);
  const out = new Map();
  for (const [key, value] of entries) {
    const normalized = $unwrapClosedWireShallow(key, false, path, errBox);
    if (normalized === $DECODE_FAIL) return $DECODE_FAIL;
    if ($mapFindKey(out, normalized).found) return $decodeFail(errBox, `${path}: duplicate decoded map key`);
    out.set(normalized, value);
  }
  return out;
}

function $unwrapClosedWireShallow(val, normalizeMapKeys = false, path = "$", errBox = null) {
  if (!$isClosedWireEnum(val)) return val;
  const fields = Array.isArray(val.fields) ? val.fields : null;
  if (typeof val.tag !== "string" || fields === null) {
    return $decodeFail(errBox, `${path}: wire value variant must be a tag`);
  }
  if (val.__enum === "calcit.core/JsonValue") {
    if (val.tag === "null" && fields.length === 0) return null;
    if (val.tag === "bool" && fields.length === 1 && typeof fields[0] === "boolean") return fields[0];
    if (val.tag === "number" && fields.length === 1 && typeof fields[0] === "number") return fields[0];
    if (val.tag === "string" && fields.length === 1 && typeof fields[0] === "string") return fields[0];
    if (val.tag === "array" && fields.length === 1 && Array.isArray(fields[0])) return fields[0];
    if (val.tag === "object" && fields.length === 1 && fields[0] instanceof Map) {
      return $unwrapClosedWireMap(fields[0], normalizeMapKeys, path, errBox);
    }
    return $decodeFail(errBox, `${path}: invalid ${val.__enum} :${val.tag} payload`);
  }
  if (val.tag === "nil" && fields.length === 0) return null;
  if (val.tag === "bool" && fields.length === 1 && typeof fields[0] === "boolean") return fields[0];
  if (val.tag === "number" && fields.length === 1 && typeof fields[0] === "number") return fields[0];
  if (val.tag === "string" && fields.length === 1 && typeof fields[0] === "string") return fields[0];
  if (val.tag === "tag" && fields.length === 1 && typeof fields[0] === "string") return Symbol.for(":" + fields[0]);
  if (val.tag === "symbol" && fields.length === 1 && typeof fields[0] === "string") return $sym(fields[0]);
  if (val.tag === "list" && fields.length === 1 && Array.isArray(fields[0])) return fields[0];
  if (val.tag === "set" && fields.length === 1 && fields[0] instanceof Set) return new Set(fields[0]);
  if (val.tag === "map" && fields.length === 1 && fields[0] instanceof Map) {
    return $unwrapClosedWireMap(fields[0], normalizeMapKeys, path, errBox);
  }
  return $decodeFail(errBox, `${path}: invalid ${val.__enum} :${val.tag} payload`);
}

function $unwrapClosedWireEnum(val, path = "$", depth = 0, errBox = null) {
  if (depth > $MAX_DECODE_DEPTH) throw new $DecodeDepthError(path);
  if (!$isClosedWireEnum(val)) return val;
  const shallow = $unwrapClosedWireShallow(val, false, path, errBox);
  if (shallow === $DECODE_FAIL) return $DECODE_FAIL;
  if (Array.isArray(shallow)) {
    const out = new Array(shallow.length);
    for (let i = 0; i < shallow.length; i++) {
      const item = $unwrapClosedWireEnum(shallow[i], path, depth + 1, errBox);
      if (item === $DECODE_FAIL) return $DECODE_FAIL;
      out[i] = item;
    }
    return out;
  }
  if (shallow instanceof Set) {
    const out = new Set();
    for (const item of shallow) {
      const decoded = $unwrapClosedWireEnum(item, path, depth + 1, errBox);
      if (decoded === $DECODE_FAIL) return $DECODE_FAIL;
      if ($setHas(out, decoded)) return $decodeFail(errBox, `${path}: duplicate decoded set value`);
      out.add(decoded);
    }
    return out;
  }
  if (shallow instanceof Map) {
    const out = new Map();
    for (const [k, v] of shallow) {
      const uk = $unwrapClosedWireEnum(k, path, depth + 1, errBox);
      if (uk === $DECODE_FAIL) return $DECODE_FAIL;
      if ($mapFindKey(out, uk).found) return $decodeFail(errBox, `${path}: duplicate decoded map key`);
      const uv = $unwrapClosedWireEnum(v, path, depth + 1, errBox);
      if (uv === $DECODE_FAIL) return $DECODE_FAIL;
      out.set(uk, uv);
    }
    return out;
  }
  return shallow;
}

function $nodeAcceptsRuntimeKind(node, val) {
  if (!node) return false;
  switch (node.k) {
    case "number":
    case "numeric": return typeof val === "number";
    case "bool": return typeof val === "boolean";
    case "string": return typeof val === "string";
    case "symbol": return val !== null && typeof val === "object" && val.__kind === "symbol";
    case "tag": return typeof val === "symbol";
    case "nil": return val === null;
    case "unit": return val === undefined;
    case "buffer": return $isUint8ArrayView(val);
    case "quote": return $isCirruQuote(val);
    case "ffi_resource": return val !== null && typeof val === "object" && val.__ffiResource === true;
    case "list":
    case "tuple": return Array.isArray(val);
    case "set": return val instanceof Set;
    case "map": return val instanceof Map;
    case "ref": return $isRef(val);
    case "struct": {
      if (!$isStruct(val)) return false;
      const shortExpected = node.name || (node.id.includes("/") ? node.id.slice(node.id.lastIndexOf("/") + 1) : node.id);
      return val.__struct === node.id || val.__struct === shortExpected;
    }
    case "enum": {
      if (!$isEnum(val)) return false;
      const shortExpected = node.name || (node.id.includes("/") ? node.id.slice(node.id.lastIndexOf("/") + 1) : node.id);
      return val.__enum === node.id || val.__enum === shortExpected;
    }
    case "map_option":
      return $isEnum(val) && val.__enum === "calcit.core/Option";
    default:
      return false;
  }
}

function $unionCandidates(members, nodes, val, mapToStruct) {
  const exact = [];
  const fallback = [];
  for (const mIdx of members) {
    const mNode = nodes[mIdx];
    if (!mNode) continue;
    if ($nodeAcceptsRuntimeKind(mNode, val)) {
      exact.push(mIdx);
    } else if (mapToStruct && val instanceof Map && mNode.k === "struct") {
      fallback.push(mIdx);
    }
  }
  return exact.concat(fallback);
}

function $decodePlainToEdnValue(val, nodeIdx, nodes, path, fromWire, depth, failed, errBox = null) {
  const mk = (tag, ...fields) => Object.freeze($makeEnum("calcit.core/EdnValue", tag, fields));
  if (val === null) return mk("nil");
  if (typeof val === "boolean") return mk("bool", val);
  if (typeof val === "number") {
    if (!Number.isFinite(val)) return $decodeFail(errBox, `${path}: EdnValue number must be finite, got ${val}`);
    return mk("number", val);
  }
  if (typeof val === "string") return mk("string", val);
  if (typeof val === "symbol") {
    const key = Symbol.keyFor(val);
    if (typeof key !== "string" || !key.startsWith(":")) {
      return $decodeFail(errBox, `${path}: cannot decode ${$typeLabel(val)} into calcit.core/EdnValue`);
    }
    return mk("tag", key.slice(1));
  }
  if (val !== null && typeof val === "object" && val.__kind === "symbol") {
    return mk("symbol", val.value);
  }
  if (Array.isArray(val) && !val.__bufList) {
    const out = new Array(val.length);
    for (let i = 0; i < val.length; i++) {
      const d = $decodeWithNodeResult(val[i], nodeIdx, nodes, `${path}[${i}]`, fromWire, depth + 1, failed, errBox);
      if (d === $DECODE_FAIL) return $DECODE_FAIL;
      out[i] = d;
    }
    return mk("list", out);
  }
  if (val instanceof Set) {
    const out = new Set();
    for (const el of val) {
      const d = $decodeWithNodeResult(el, nodeIdx, nodes, `${path}.item`, fromWire, depth + 1, failed, errBox);
      if (d === $DECODE_FAIL) return $DECODE_FAIL;
      if ($setHas(out, d)) return $decodeFail(errBox, `${path}: duplicate decoded set value`);
      out.add(d);
    }
    return mk("set", out);
  }
  if (val instanceof Map) {
    const out = new Map();
    for (const [k, v] of val) {
      const dk = $decodeWithNodeResult(k, nodeIdx, nodes, `${path}.key`, fromWire, depth + 1, failed, errBox);
      if (dk === $DECODE_FAIL) return $DECODE_FAIL;
      if ($mapFindKey(out, dk).found) return $decodeFail(errBox, `${path}: duplicate decoded map key`);
      const dv = $decodeWithNodeResult(v, nodeIdx, nodes, `${path}.value`, fromWire, depth + 1, failed, errBox);
      if (dv === $DECODE_FAIL) return $DECODE_FAIL;
      out.set(dk, dv);
    }
    return mk("map", out);
  }
  if ($isStruct(val)) {
    return $decodeFail(errBox, `${path}: cannot decode struct :${val.__struct} into calcit.core/EdnValue`);
  }
  return $decodeFail(errBox, `${path}: cannot decode ${$typeLabel(val)} into calcit.core/EdnValue`);
}

function $materializeShapeDefault(def) {
  if (!def) return undefined;
  switch (def.k) {
    case "bool": return def.v;
    case "number": return def.v;
    case "string": return def.v;
    case "tag": return Symbol.for(":" + def.v);
    case "nil": return null;
    case "empty_list": return [];
    case "empty_map": return new Map();
    case "empty_set": return new Set();
    default: return undefined;
  }
}

function $decodeWithNodeResult(rawVal, nodeIdx, nodes, path, fromWire = true, depth = 0, failed = new WeakMap(), errBox = { msg: "" }) {
  if (depth > $MAX_DECODE_DEPTH) throw new $DecodeDepthError(path);
  const isObj = rawVal !== null && typeof rawVal === "object";
  if (isObj) {
    const cached = failed.get(rawVal)?.get(nodeIdx);
    if (cached !== undefined) return $decodeFail(errBox, `${path}${cached}`);
  }
  const res = $decodeWithNodeUncached(rawVal, nodeIdx, nodes, path, fromWire, depth, failed, errBox);
  if (res === $DECODE_FAIL) {
    if (isObj && errBox.msg.startsWith(path)) {
      let perObj = failed.get(rawVal);
      if (!perObj) {
        perObj = new Map();
        failed.set(rawVal, perObj);
      }
      perObj.set(nodeIdx, errBox.msg.slice(path.length));
    }
    return $DECODE_FAIL;
  }
  return res;
}

function $decodeWithNode(rawVal, nodeIdx, nodes, path, fromWire = true, depth = 0, failed = new WeakMap()) {
  const errBox = { msg: "" };
  const res = $decodeWithNodeResult(rawVal, nodeIdx, nodes, path, fromWire, depth, failed, errBox);
  if (res === $DECODE_FAIL) throw new Error(errBox.msg);
  return res;
}

function $decodeWithNodeUncached(rawVal, nodeIdx, nodes, path, fromWire, depth, failed, errBox) {
  const node = nodes[nodeIdx];
  const shortEnumExpected = node?.k === "enum"
    ? (node.name || (node.id.includes("/") ? node.id.slice(node.id.lastIndexOf("/") + 1) : node.id))
    : null;
  const preserveExactWireEnum = node?.k === "enum" && $isEnum(rawVal) && (rawVal.__enum === node.id || rawVal.__enum === shortEnumExpected);
  const unwrappedClosedWire = !fromWire && $isClosedWireEnum(rawVal) && node?.k !== "union" && node?.k !== "map_option" && !preserveExactWireEnum;
  const val = unwrappedClosedWire
    ? (node?.k === "dynamic"
        ? $unwrapClosedWireEnum(rawVal, path, depth, errBox)
        : $unwrapClosedWireShallow(rawVal, node?.k === "struct", path, errBox))
    : rawVal;
  if (val === $DECODE_FAIL) return $DECODE_FAIL;
  switch (node?.k) {
    case "dynamic":
      return val;
    case "unit":
      if (val === undefined || (fromWire && val === null)) return undefined;
      return $decodeFail(errBox, `${path}: expected &unit, got ${$typeLabel(val)}`);
    case "nil":
      if (val === null) return null;
      return $decodeFail(errBox, `${path}: expected nil, got ${$typeLabel(val)}`);
    case "bool":
      if (typeof val === "boolean") return val;
      return $decodeFail(errBox, `${path}: expected bool, got ${$typeLabel(val)}`);
    case "number":
      if (typeof val === "number" && (!fromWire || !Number.isNaN(val))) return val;
      return $decodeFail(errBox, `${path}: expected number, got ${$typeLabel(val)}`);
    case "numeric":
      if (typeof val === "number" && $numberFits(val, node.kind)) return val;
      return $decodeFail(errBox, `${path}: expected ${node.kind}, got ${$typeLabel(val)}`);
    case "string":
      if (typeof val === "string") return val;
      return $decodeFail(errBox, `${path}: expected string, got ${$typeLabel(val)}`);
    case "symbol":
      if (val && val.__kind === "symbol") return val;
      return $decodeFail(errBox, `${path}: expected symbol, got ${$typeLabel(val)}`);
    case "tag":
      if (typeof val === "symbol") return val;
      return $decodeFail(errBox, `${path}: expected tag, got ${$typeLabel(val)}`);
    case "buffer":
      if ($isUint8ArrayView(val)) {
        const out = new Uint8Array(val.byteLength);
        out.set(val);
        return out;
      }
      return $decodeFail(errBox, `${path}: expected Buffer, got ${$toStr(val)}`);
    case "quote":
      if ($isCirruQuote(val)) return val;
      return $decodeFail(errBox, `${path}: expected cirru-quote, got ${$typeLabel(val)}`);
    case "ffi_resource":
      if (val !== null && typeof val === "object" && val.__ffiResource === true) return val;
      return $decodeFail(errBox, `encode-map-as: expected FfiResource, got ${$toStr(val)}`);
    case "ref": {
      if ($isRef(val)) {
        const inner = $decodeWithNodeResult(val.value, node.inner, nodes, `${path}.value`, fromWire, depth + 1, failed, errBox);
        return inner === $DECODE_FAIL ? $DECODE_FAIL : new $Ref(inner);
      }
      if (!fromWire) return $decodeFail(errBox, `${path}: expected ref, got ${$typeLabel(val)}`);
      const inner = $decodeWithNodeResult(val, node.inner, nodes, path, fromWire, depth + 1, failed, errBox);
      return inner === $DECODE_FAIL ? $DECODE_FAIL : new $Ref(inner);
    }
    case "map_option": {
      if (val === undefined) return $none;
      let wireNil = false;
      if (!fromWire && $isClosedWireEnum(val)) {
        const shallow = $unwrapClosedWireShallow(val, false, path, errBox);
        if (shallow === $DECODE_FAIL) return $DECODE_FAIL;
        wireNil = shallow === null;
      }
      if (val === null || wireNil) {
        const savedMsg = errBox.msg;
        const inner = $decodeWithNodeResult(val, node.inner, nodes, path, fromWire, depth + 1, failed, errBox);
        if (inner !== $DECODE_FAIL) return $some(inner);
        errBox.msg = savedMsg;
        return $none;
      }
      if ($isEnum(val)) {
        const innerHasVariant = (idx, vName) => {
          const n = nodes[idx];
          if (!n) return false;
          if (n.k === "ref") return innerHasVariant(n.inner, vName);
          if (n.k === "enum") return Array.isArray(n.variants) && n.variants.some((vr) => vr[0] === vName);
          if (n.k === "union") return Array.isArray(n.members) && n.members.some((m) => innerHasVariant(m, vName));
          return false;
        };
        const isExplicitOpt = val.__enum === "calcit.core/Option"
          || val.__enum === "Option"
          || (fromWire && val.__enum === "AnonymousEnum"
            && ((val.tag === "none" && val.fields.length === 0) || (val.tag === "some" && val.fields.length === 1))
            && !innerHasVariant(node.inner, val.tag));
        if (isExplicitOpt) {
          if (val.tag === "none" && Array.isArray(val.fields) && val.fields.length === 0) {
            return val.__enum === "calcit.core/Option" ? val : $none;
          }
          if (val.tag === "some" && Array.isArray(val.fields) && val.fields.length === 1) {
            const inner = $decodeWithNodeResult(val.fields[0], node.inner, nodes, path, fromWire, depth + 1, failed, errBox);
            if (inner === $DECODE_FAIL) return $DECODE_FAIL;
            return (val.__enum === "calcit.core/Option" && Object.is(inner, val.fields[0])) ? val : $some(inner);
          }
          return $decodeFail(errBox, `${path}: invalid Option value`);
        }
      }
      const inner = $decodeWithNodeResult(val, node.inner, nodes, path, fromWire, depth + 1, failed, errBox);
      return inner === $DECODE_FAIL ? $DECODE_FAIL : $some(inner);
    }
    case "list": {
      if (!Array.isArray(val)) return $decodeFail(errBox, `${path}: expected list, got ${$typeLabel(val)}`);
      if (nodes[node.inner]?.k === "dynamic" && !fromWire) {
        if (val.length > 0 && depth + 1 > $MAX_DECODE_DEPTH) throw new $DecodeDepthError(`${path}[0]`);
        let hasWire = false;
        for (let i = 0; i < val.length; i++) {
          if ($isClosedWireEnum(val[i])) {
            hasWire = true;
            break;
          }
        }
        if (!hasWire) return val;
      }
      let changed = false;
      const out = new Array(val.length);
      for (let i = 0; i < val.length; i++) {
        const el = val[i];
        const d = $decodeWithNodeResult(el, node.inner, nodes, `${path}[${i}]`, fromWire, depth + 1, failed, errBox);
        if (d === $DECODE_FAIL) return $DECODE_FAIL;
        if (!Object.is(d, el)) changed = true;
        out[i] = d;
      }
      return changed ? out : val;
    }
    case "set": {
      if (val instanceof Set && nodes[node.inner]?.k === "dynamic" && !fromWire) {
        if (val.size > 0 && depth + 1 > $MAX_DECODE_DEPTH) throw new $DecodeDepthError(`${path}.item`);
        let hasWire = false;
        for (const el of val) {
          if ($isClosedWireEnum(el)) {
            hasWire = true;
            break;
          }
        }
        if (!hasWire) return val;
      }
      const items = val instanceof Set ? Array.from(val) : (fromWire && Array.isArray(val) ? val : null);
      if (!items) return $decodeFail(errBox, `${path}: expected set, got ${$typeLabel(val)}`);
      let changed = !(val instanceof Set);
      const out = new Set();
      for (let i = 0; i < items.length; i++) {
        const d = $decodeWithNodeResult(items[i], node.inner, nodes, `${path}.item`, fromWire, depth + 1, failed, errBox);
        if (d === $DECODE_FAIL) return $DECODE_FAIL;
        if (!Object.is(d, items[i])) changed = true;
        if ($setHas(out, d)) {
          if (!fromWire) return $decodeFail(errBox, `${path}: duplicate decoded set value`);
        } else {
          out.add(d);
        }
      }
      return (!changed && val instanceof Set && out.size === val.size) ? val : out;
    }
    case "tuple": {
      if (!Array.isArray(val) || val.length !== node.slots.length) {
        return $decodeFail(errBox, `${path}: expected tuple of length ${node.slots.length}`);
      }
      let changed = false;
      const out = new Array(node.slots.length);
      for (let i = 0; i < node.slots.length; i++) {
        const d = $decodeWithNodeResult(val[i], node.slots[i], nodes, `${path}[${i}]`, fromWire, depth + 1, failed, errBox);
        if (d === $DECODE_FAIL) return $DECODE_FAIL;
        if (!Object.is(d, val[i])) changed = true;
        out[i] = d;
      }
      return changed ? out : val;
    }
    case "map": {
      if (!(val instanceof Map)) return $decodeFail(errBox, `${path}: expected map, got ${$typeLabel(val)}`);
      if (nodes[node.key]?.k === "dynamic" && nodes[node.value]?.k === "dynamic" && !fromWire) {
        if (val.size > 0 && depth + 1 > $MAX_DECODE_DEPTH) throw new $DecodeDepthError(`${path}.key`);
        let hasWire = false;
        for (const [k, v] of val) {
          if ($isClosedWireEnum(k) || $isClosedWireEnum(v)) {
            hasWire = true;
            break;
          }
        }
        if (!hasWire) return val;
      }
      const out = new Map();
      let changed = false;
      for (const [k, v] of val) {
        const dk = $decodeWithNodeResult(k, node.key, nodes, `${path}.key`, fromWire, depth + 1, failed, errBox);
        if (dk === $DECODE_FAIL) return $DECODE_FAIL;
        const dv = $decodeWithNodeResult(v, node.value, nodes, `${path}.value`, fromWire, depth + 1, failed, errBox);
        if (dv === $DECODE_FAIL) return $DECODE_FAIL;
        if (!Object.is(dk, k) || !Object.is(dv, v)) changed = true;
        const hit = $mapFindKey(out, dk);
        if (hit.found && !fromWire) return $decodeFail(errBox, `${path}: duplicate decoded map key`);
        out.set(hit.found ? hit.key : dk, dv);
      }
      return (!changed && out.size === val.size) ? val : out;
    }
    case "struct": {
      const shortExpected = node.name || (node.id.includes("/") ? node.id.slice(node.id.lastIndexOf("/") + 1) : node.id);
      if ($isStruct(val)) {
        if (val.__struct !== shortExpected && val.__struct !== node.id) {
          return $decodeFail(errBox, `${path}: expected struct ${node.id}, got ${val.__struct}`);
        }
        if (fromWire) {
          const expected = new Set(node.fields.map(([name]) => name));
          const required = new Set(
            node.fields
              .map(([name, fTy], i) => ((node.defaults && node.defaults[i]) || nodes[fTy]?.k === "map_option" ? null : name))
              .filter((name) => name !== null)
          );
          const actual = new Set(Object.keys(val).filter((name) => name !== "__struct"));
          const missing = [...required].filter((name) => !actual.has(name)).sort();
          const unknown = [...actual].filter((name) => !expected.has(name)).sort();
          if (missing.length !== 0 || unknown.length !== 0) {
            return $decodeFail(
              errBox,
              `${path}: struct :${shortExpected} fields mismatch; missing [${missing.join(", ")}], unknown [${unknown.join(", ")}]`
            );
          }
        }
        const out = { __struct: node.id };
        let changed = val.__struct !== node.id;
        for (let fi = 0; fi < node.fields.length; fi++) {
          const [fName, fTy] = node.fields[fi];
          if (!Object.prototype.hasOwnProperty.call(val, fName)) {
            if (nodes[fTy]?.k === "map_option") {
              Object.defineProperty(out, fName, { value: $none, enumerable: true, configurable: true, writable: true });
              changed = true;
              continue;
            }
            if (node.defaults && node.defaults[fi]) {
              Object.defineProperty(out, fName, { value: $materializeShapeDefault(node.defaults[fi]), enumerable: true, configurable: true, writable: true });
              changed = true;
              continue;
            }
            return $decodeFail(errBox, `${path}: missing required field :${fName} for ${node.id}`);
          }
          const d = $decodeWithNodeResult(val[fName], fTy, nodes, `${path}.${fName}`, fromWire, depth + 1, failed, errBox);
          if (d === $DECODE_FAIL) return $DECODE_FAIL;
          if (!Object.is(d, val[fName])) changed = true;
          Object.defineProperty(out, fName, { value: d, enumerable: true, configurable: true, writable: true });
        }
        return !changed ? val : Object.freeze(out);
      }
      const isMap = val instanceof Map;
      const isPlain = val !== null && typeof val === "object" && !Array.isArray(val) && !isMap && !$isStruct(val) && !$isEnum(val);
      if (!isMap && !isPlain) return $decodeFail(errBox, `${path}: expected map or struct for ${node.id}, got ${$typeLabel(val)}`);
      if (!unwrappedClosedWire) {
        const expectedFields = new Set(node.fields.map(([fName]) => fName));
        if (isMap) {
          const seenFields = new Set();
          for (const k of val.keys()) {
            let keyName = null;
            if (typeof k === "symbol" && (Symbol.keyFor(k) ?? "").startsWith(":")) {
              keyName = (Symbol.keyFor(k) ?? "").slice(1);
            } else if (typeof k === "string") {
              keyName = k;
            }
            if (keyName === null || !expectedFields.has(keyName)) {
              return $decodeFail(errBox, `${path}: unexpected field ${$toStr(k)} for ${node.id}`);
            }
            if (seenFields.has(keyName)) {
              return $decodeFail(errBox, `${path}: duplicate field :${keyName} for ${node.id}`);
            }
            seenFields.add(keyName);
          }
        } else {
          for (const k of Object.keys(val)) {
            if (!expectedFields.has(k)) {
              return $decodeFail(errBox, `${path}: unexpected field :${k} for ${node.id}`);
            }
          }
        }
      }
      const out = { __struct: node.id };
      for (let fi = 0; fi < node.fields.length; fi++) {
        const [fName, fTy] = node.fields[fi];
        let present = false;
        let rawFieldVal = undefined;
        if (isMap) {
          const symKey = Symbol.for(":" + fName);
          if (val.has(symKey)) {
            present = true;
            rawFieldVal = val.get(symKey);
          } else if (val.has(fName)) {
            present = true;
            rawFieldVal = val.get(fName);
          }
        } else if (Object.prototype.hasOwnProperty.call(val, fName)) {
          present = true;
          rawFieldVal = val[fName];
        }
        if (!present) {
          if (nodes[fTy]?.k === "map_option") {
            Object.defineProperty(out, fName, { value: $none, enumerable: true, configurable: true, writable: true });
            continue;
          }
          if (node.defaults && node.defaults[fi]) {
            Object.defineProperty(out, fName, { value: $materializeShapeDefault(node.defaults[fi]), enumerable: true, configurable: true, writable: true });
            continue;
          }
          return $decodeFail(errBox, `${path}: missing required field :${fName} for ${node.id}`);
        }
        const decodedField = $decodeWithNodeResult(rawFieldVal, fTy, nodes, `${path}.${fName}`, fromWire, depth + 1, failed, errBox);
        if (decodedField === $DECODE_FAIL) return $DECODE_FAIL;
        Object.defineProperty(out, fName, {
          value: decodedField,
          enumerable: true,
          configurable: true,
          writable: true,
        });
      }
      return Object.freeze(out);
    }
    case "enum": {
      const shortExpected = node.name || (node.id.includes("/") ? node.id.slice(node.id.lastIndexOf("/") + 1) : node.id);
      const isCoreEdnValue = node.id === "calcit.core/EdnValue";
      if (isCoreEdnValue && !$isEnum(val)) {
        return $decodePlainToEdnValue(val, nodeIdx, nodes, path, fromWire, depth, failed, errBox);
      }
      if (!fromWire && !unwrappedClosedWire) {
        if (!$isEnum(val) || val.__enum === "AnonymousEnum") {
          return $decodeFail(errBox, `${path}: expected enum ${node.id}, got ${$typeLabel(val)}`);
        }
        if (val.__enum !== node.id && val.__enum !== shortExpected) {
          return $decodeFail(errBox, `${path}: expected enum ${node.id}, got ${val.__enum}`);
        }
      }
      let vTag = null;
      let rawPayloads = [];
      if ($isEnum(val)) {
        if (isCoreEdnValue && val.__enum === "AnonymousEnum") {
          return $decodeFail(errBox, `${path}: expected enum ${node.id}, got anonymous-enum`);
        }
        if (val.__enum !== "AnonymousEnum" && val.__enum !== node.id && val.__enum !== shortExpected) {
          return $decodeFail(errBox, `${path}: expected enum ${node.id}, got ${val.__enum}`);
        }
        vTag = String(val.tag).replace(/^:/, "");
        rawPayloads = val.fields;
      } else if (typeof val === "symbol") {
        vTag = (Symbol.keyFor(val) ?? "").replace(/^:/, "");
      } else if (unwrappedClosedWire && typeof val === "string") {
        vTag = val.replace(/^:/, "");
      } else if (Array.isArray(val) && val.length >= 1) {
        let h = val[0];
        if (unwrappedClosedWire && $isClosedWireEnum(h)) {
          h = $unwrapClosedWireShallow(h, false, path, errBox);
          if (h === $DECODE_FAIL) return $DECODE_FAIL;
        }
        if (typeof h === "symbol") {
          vTag = (Symbol.keyFor(h) ?? "").replace(/^:/, "");
        } else if (unwrappedClosedWire && typeof h === "string") {
          vTag = h.replace(/^:/, "");
        } else {
          return $decodeFail(errBox, `${path}: enum ${node.id} list must start with a variant tag`);
        }
        rawPayloads = val.slice(1);
      } else {
        return $decodeFail(errBox, `${path}: expected enum ${node.id}, got ${$typeLabel(val)}`);
      }
      const spec = node.variants.find((vr) => vr[0] === vTag);
      if (!spec) return $decodeFail(errBox, `${path}: unknown variant :${vTag} for ${node.id}`);
      const specPayloads = spec[1];
      if (rawPayloads.length !== specPayloads.length) {
        return $decodeFail(errBox, `${path}: variant :${vTag} expected ${specPayloads.length} payload(s), got ${rawPayloads.length}`);
      }
      const decodedPayloads = new Array(specPayloads.length);
      for (let i = 0; i < specPayloads.length; i++) {
        const d = $decodeWithNodeResult(rawPayloads[i], specPayloads[i], nodes, `${path}:${vTag}[${i}]`, fromWire, depth + 1, failed, errBox);
        if (d === $DECODE_FAIL) return $DECODE_FAIL;
        decodedPayloads[i] = d;
      }
      if (isCoreEdnValue && spec[0] === "number" && !Number.isFinite(decodedPayloads[0])) {
        return $decodeFail(errBox, `${path}: EdnValue number must be finite, got ${decodedPayloads[0]}`);
      }
      if ($isEnum(val) && val.__enum === node.id && val.tag === spec[0]
          && decodedPayloads.every((d, i) => Object.is(d, rawPayloads[i]))) {
        return val;
      }
      return Object.freeze($makeEnum(node.id, spec[0], decodedPayloads));
    }
    case "union": {
      let candidates;
      if (fromWire) {
        const exact = $unionCandidates(node.members, nodes, val, false);
        const exactSet = new Set(exact);
        const fallback = [];
        for (const mIdx of node.members) {
          if (exactSet.has(mIdx)) continue;
          const mNode = nodes[mIdx];
          if (!mNode) continue;
          if (mNode.k === "enum" && mNode.id === "calcit.core/EdnValue") {
            if (val === null || typeof val === "boolean" || typeof val === "number" || typeof val === "string"
                || typeof val === "symbol" || (val && val.__kind === "symbol")
                || Array.isArray(val) || val instanceof Set || val instanceof Map) {
              exact.push(mIdx);
              exactSet.add(mIdx);
            }
          } else if (mNode.k === "struct" && val instanceof Map) {
            fallback.push(mIdx);
          } else if (mNode.k === "enum" && mNode.id !== "calcit.core/EdnValue"
              && (($isEnum(val) && val.__enum === "AnonymousEnum")
                || typeof val === "symbol"
                || (Array.isArray(val) && val.length >= 1 && typeof val[0] === "symbol"))) {
            fallback.push(mIdx);
          } else if (mNode.k === "map_option") {
            fallback.push(mIdx);
          }
        }
        candidates = exact.concat(fallback);
      } else {
        const isWire = $isClosedWireEnum(val);
        const wireArms = isWire
          ? node.members.filter((mIdx) => nodes[mIdx]?.k === "enum" && $nodeAcceptsRuntimeKind(nodes[mIdx], val))
          : [];
        if (wireArms.length > 0) {
          candidates = wireArms;
        } else {
          const probe = isWire ? $unwrapClosedWireShallow(val, false, path, errBox) : val;
          if (probe === $DECODE_FAIL) return $DECODE_FAIL;
          if (probe === null && node.members.some((mIdx) => nodes[mIdx]?.k === "map_option")) {
            const baseSet = new Set($unionCandidates(node.members, nodes, probe, true));
            candidates = node.members.filter((mIdx) => baseSet.has(mIdx) || nodes[mIdx]?.k === "map_option");
          } else {
            candidates = $unionCandidates(node.members, nodes, probe, true);
          }
          if (isWire) {
            if (typeof probe === "symbol" || typeof probe === "string" || Array.isArray(probe)) {
              for (const mIdx of node.members) {
                if (!candidates.includes(mIdx) && nodes[mIdx]?.k === "enum" && nodes[mIdx]?.id !== "calcit.core/EdnValue") {
                  candidates.push(mIdx);
                }
              }
            }
            if (probe !== null) {
              for (const mIdx of node.members) {
                if (!candidates.includes(mIdx) && nodes[mIdx]?.k === "map_option") {
                  candidates.push(mIdx);
                }
              }
            }
          }
        }
      }
      let firstErrMsg = null;
      for (const memberIdx of candidates) {
        const res = $decodeWithNodeResult(val, memberIdx, nodes, path, fromWire, depth + 1, failed, errBox);
        if (res !== $DECODE_FAIL) {
          errBox.msg = "";
          return res;
        }
        if (firstErrMsg === null) firstErrMsg = errBox.msg;
      }
      if (firstErrMsg !== null) return $decodeFail(errBox, firstErrMsg);
      return $decodeFail(errBox, `${path}: value did not match any union arm of ${node.name}`);
    }
    default:
      return $decodeFail(errBox, `Unsupported DataShape node kind: ${node?.k}`);
  }
}

function $encodeWithNode(val, nodeIdx, nodes) {
  const node = nodes[nodeIdx];
  switch (node.k) {
    case "unit":
      if (val !== undefined) throw new Error(`encode-map-as failed at $: expected &unit, got ${$typeLabel(val)}`);
      return undefined;
    case "nil":
      if (val !== null) throw new Error(`encode-map-as failed at $: expected nil, got ${$typeLabel(val)}`);
      return null;
    case "dynamic":
    case "bool":
    case "number":
    case "numeric":
    case "string":
    case "symbol":
    case "tag":
    case "buffer":
    case "quote":
      return val;
    case "ffi_resource":
      if (val !== null && typeof val === "object" && val.__ffiResource === true) return val;
      throw new Error(`encode-map-as: expected FfiResource, got ${$toStr(val)}`);
    case "ref":
      if (!$isRef(val)) throw new Error(`encode-map-as failed at $: expected ref, got ${$typeLabel(val)}`);
      return new $Ref($encodeWithNode(val.value, node.inner, nodes));
    case "map_option": {
      if (val === null || val === undefined) return $none;
      if ($isEnum(val) && val.__enum === "calcit.core/Option") {
        if (val.tag === "none") return val;
        const encoded = $encodeWithNode(val.fields[0], node.inner, nodes);
        return ($isEnum(encoded) && encoded.__enum === "calcit.core/Option") ? $some(encoded) : encoded;
      }
      return $encodeWithNode(val, node.inner, nodes);
    }
    case "list":
      return val.map((el) => $encodeWithNode(el, node.inner, nodes));
    case "set":
      return $setInclude(new Set(), ...Array.from(val, (el) => $encodeWithNode(el, node.inner, nodes)));
    case "tuple":
      return node.slots.map((elemIdx, i) => $encodeWithNode(val[i], elemIdx, nodes));
    case "map": {
      const out = new Map();
      for (const [k, v] of val) {
        const ek = $encodeWithNode(k, node.key, nodes);
        const ev = $encodeWithNode(v, node.value, nodes);
        const hit = $mapFindKey(out, ek);
        out.set(hit.found ? hit.key : ek, ev);
      }
      return out;
    }
    case "struct": {
      const out = new Map();
      for (const [fName, fTy] of node.fields) {
        const fVal = val[fName];
        if (nodes[fTy]?.k === "map_option" && ($isEnum(fVal) && fVal.__enum === "calcit.core/Option" && fVal.tag === "none")) {
          continue;
        }
        out.set(Symbol.for(":" + fName), $encodeWithNode(fVal, fTy, nodes));
      }
      return out;
    }
    case "enum": {
      const spec = node.variants.find((vr) => vr[0] === val.tag);
      const encodedPayloads = spec ? spec[1].map((pIdx, i) => $encodeWithNode(val.fields[i], pIdx, nodes)) : val.fields;
      if (val.__enum === "AnonymousEnum") {
        const tv = val.tagVal !== undefined ? val.tagVal : Symbol.for(":" + val.tag);
        return $anonEnum(tv, ...encodedPayloads);
      }
      return Object.freeze($makeEnum(val.__enum, val.tag, encodedPayloads));
    }
    case "union": {
      const selectCandidates = $unionCandidates(node.members, nodes, val, false);
      let memberIdx = -1;
      const probeErr = { msg: "" };
      const selectFailed = new WeakMap();
      for (const cand of selectCandidates) {
        if ($decodeWithNodeResult(val, cand, nodes, "$", false, 0, selectFailed, probeErr) !== $DECODE_FAIL) {
          memberIdx = cand;
          break;
        }
      }
      if (memberIdx < 0) {
        throw new Error(`encode-map-as failed at $: value did not match any union arm of ${node.name}`);
      }
      const mNode = nodes[memberIdx];
      const encoded = (mNode?.k === "map_option" && $isEnum(val) && val.__enum === "calcit.core/Option")
        ? (val.tag === "none" ? val : $some($encodeWithNode(val.fields[0], mNode.inner, nodes)))
        : $encodeWithNode(val, memberIdx, nodes);
      const verifyFailed = new WeakMap();
      for (const cand of $unionCandidates(node.members, nodes, encoded, true)) {
        if (cand === memberIdx) {
          $decodeWithNode(encoded, cand, nodes, "$", false, 0, verifyFailed);
          return encoded;
        }
        if ($decodeWithNodeResult(encoded, cand, nodes, "$", false, 0, verifyFailed, probeErr) !== $DECODE_FAIL) {
          break;
        }
      }
      throw new Error("encode-map-as failed at $: the encoded value would decode as another union member; the union has members that share one shape");
    }
    default:
      return val;
  }
}

function $tryParseCirruEdnAs(raw, shapeJson) {
  try {
    if (typeof raw !== "string") return $err(`expected String input, got ${$toStr(raw)}`);
    const tree = $parseCirruTree(raw);
    const ednVal = $evalEdnNode(tree, true);
    const g = $loadShapeGraph(shapeJson);
    const errBox = { msg: "" };
    const decoded = $decodeWithNodeResult(ednVal, g.root, g.nodes, "$", true, 0, new WeakMap(), errBox);
    if (decoded === $DECODE_FAIL) return $err(errBox.msg);
    return $ok(decoded);
  } catch (err) {
    return $err(err instanceof Error ? err.message : String(err));
  }
}

function $parseCirruEdnAs(raw, shapeJson) {
  const res = $tryParseCirruEdnAs(raw, shapeJson);
  if (res.tag === "ok") return res.fields[0];
  throw new Error(`parse-cirru-edn-as failed: ${res.fields[0]}`);
}

function $tryDecodeMapAs(val, shapeJson) {
  try {
    const g = $loadShapeGraph(shapeJson);
    const errBox = { msg: "" };
    const decoded = $decodeWithNodeResult(val, g.root, g.nodes, "$", false, 0, new WeakMap(), errBox);
    if (decoded === $DECODE_FAIL) return $err(`decode-map-as failed at ${errBox.msg}`);
    return $ok(decoded);
  } catch (err) {
    return $err(`decode-map-as failed at ${err instanceof Error ? err.message : String(err)}`);
  }
}

function $decodeMapAs(val, shapeJson) {
  const res = $tryDecodeMapAs(val, shapeJson);
  if (res.tag === "ok") return res.fields[0];
  throw new Error(res.fields[0]);
}

function $encodeMapAs(val, shapeJson) {
  const g = $loadShapeGraph(shapeJson);
  return $encodeWithNode(val, g.root, g.nodes);
}

function $jsonPlainKind(v) {
  if (v === null) return "null";
  if (Array.isArray(v)) return "array";
  return typeof v;
}

function $decodeJsonWithNode(rawVal, nodeIdx, nodes, path, depth = 0) {
  if (depth > 1024) throw new $DecodeDepthError(`${path}: JSON decode nesting exceeds 1024`);
  const node = nodes[nodeIdx];
  switch (node.k) {
    case "nil":
      if (rawVal === null) return null;
      throw new Error(`${path}: expected null, got ${$jsonPlainKind(rawVal)}`);
    case "bool":
      if (typeof rawVal === "boolean") return rawVal;
      throw new Error(`${path}: expected bool, got ${$jsonPlainKind(rawVal)}`);
    case "number":
      if (typeof rawVal === "number" && Number.isFinite(rawVal)) return rawVal;
      throw new Error(`${path}: expected number, got ${$jsonPlainKind(rawVal)}`);
    case "numeric":
      if (typeof rawVal === "number" && $numberFits(rawVal, node.kind)) return rawVal;
      throw new Error(`${path}: expected ${node.kind}, got ${$jsonPlainKind(rawVal)}`);
    case "string":
      if (typeof rawVal === "string") return rawVal;
      throw new Error(`${path}: expected string, got ${$jsonPlainKind(rawVal)}`);
    case "tag":
      if (typeof rawVal === "string") return Symbol.for(":" + rawVal);
      throw new Error(`${path}: expected tag string, got ${$jsonPlainKind(rawVal)}`);
    case "map_option": {
      if (rawVal === null) return $none;
      return $some($decodeJsonWithNode(rawVal, node.inner, nodes, path, depth + 1));
    }
    case "list": {
      if (!Array.isArray(rawVal)) throw new Error(`${path}: expected array for list, got ${$jsonPlainKind(rawVal)}`);
      return rawVal.map((el, i) => $decodeJsonWithNode(el, node.inner, nodes, `${path}[${i}]`, depth + 1));
    }
    case "tuple": {
      if (!Array.isArray(rawVal)) throw new Error(`${path}: expected array for tuple, got ${$jsonPlainKind(rawVal)}`);
      if (rawVal.length !== node.slots.length) {
        throw new Error(`${path}: expected tuple of ${node.slots.length} items, got ${rawVal.length}`);
      }
      return node.slots.map((slotIdx, i) => $decodeJsonWithNode(rawVal[i], slotIdx, nodes, `${path}[${i}]`, depth + 1));
    }
    case "set": {
      if (!Array.isArray(rawVal)) throw new Error(`${path}: expected array for set, got ${$jsonPlainKind(rawVal)}`);
      const out = new Set();
      for (let i = 0; i < rawVal.length; i++) {
        const d = $decodeJsonWithNode(rawVal[i], node.inner, nodes, `${path}[${i}]`, depth + 1);
        if ($setHas(out, d)) throw new Error(`${path}: duplicate decoded set value`);
        out.add(d);
      }
      return out;
    }
    case "map": {
      if (rawVal === null || typeof rawVal !== "object" || Array.isArray(rawVal)) {
        throw new Error(`${path}: expected object for map, got ${$jsonPlainKind(rawVal)}`);
      }
      const keyNode = nodes[node.key];
      const out = new Map();
      for (const [k, v] of Object.entries(rawVal)) {
        let dk;
        if (keyNode?.k === "string") {
          dk = k;
        } else if (keyNode?.k === "tag") {
          dk = Symbol.for(":" + k);
        } else {
          throw new Error(`${path}: JSON object keys must be String or Tag`);
        }
        const dv = $decodeJsonWithNode(v, node.value, nodes, `${path}.${k}`, depth + 1);
        out.set(dk, dv);
      }
      return out;
    }
    case "struct": {
      if (rawVal === null || typeof rawVal !== "object" || Array.isArray(rawVal)) {
        throw new Error(`${path}: expected object for struct ${node.id}, got ${$jsonPlainKind(rawVal)}`);
      }
      const expectedFields = new Set(node.fields.map(([fName]) => fName));
      for (const k of Object.keys(rawVal)) {
        if (!expectedFields.has(k)) {
          throw new Error(`${path}: struct ${node.id} has unknown field :${k}`);
        }
      }
      const out = { __struct: node.id };
      for (let fi = 0; fi < node.fields.length; fi++) {
        const [fName, fTy] = node.fields[fi];
        if (!Object.prototype.hasOwnProperty.call(rawVal, fName)) {
          if (nodes[fTy]?.k === "map_option") {
            Object.defineProperty(out, fName, { value: $none, enumerable: true, configurable: true, writable: true });
            continue;
          }
          if (node.defaults && node.defaults[fi]) {
            Object.defineProperty(out, fName, { value: $materializeShapeDefault(node.defaults[fi]), enumerable: true, configurable: true, writable: true });
            continue;
          }
          throw new Error(`${path}: struct ${node.id} is missing required field :${fName}`);
        }
        const d = $decodeJsonWithNode(rawVal[fName], fTy, nodes, `${path}.${fName}`, depth + 1);
        Object.defineProperty(out, fName, { value: d, enumerable: true, configurable: true, writable: true });
      }
      return Object.freeze(out);
    }
    case "enum": {
      if (node.id === "calcit.core/JsonValue") {
        return $fromJsonPlainToJsonValue(rawVal);
      }
      if (typeof rawVal === "string") {
        const spec = node.variants.find((vr) => vr[0] === rawVal);
        if (!spec) throw new Error(`${path}: enum ${node.id} has no variant :${rawVal}`);
        if (spec[1].length !== 0) {
          throw new Error(`${path}: enum ${node.id} variant :${rawVal} expects ${spec[1].length} payload(s), got 0`);
        }
        return Object.freeze(new $Enum0(node.id, rawVal));
      }
      if (Array.isArray(rawVal)) {
        if (rawVal.length === 0 || typeof rawVal[0] !== "string") {
          throw new Error(`${path}: enum ${node.id} array must start with a variant tag string`);
        }
        const tag = rawVal[0];
        const spec = node.variants.find((vr) => vr[0] === tag);
        if (!spec) throw new Error(`${path}: enum ${node.id} has no variant :${tag}`);
        if (rawVal.length !== 1 + spec[1].length) {
          throw new Error(`${path}: enum ${node.id} variant :${tag} expects ${spec[1].length} payload(s), got ${rawVal.length - 1}`);
        }
        const fields = spec[1].map((pIdx, i) => $decodeJsonWithNode(rawVal[i + 1], pIdx, nodes, `${path}.payload[${i}]`, depth + 1));
        return Object.freeze({ __enum: node.id, tag, fields });
      }
      throw new Error(`${path}: expected string or array for enum ${node.id}, got ${$jsonPlainKind(rawVal)}`);
    }
    case "union": {
      let firstErr = null;
      for (const mIdx of node.members) {
        try {
          return $decodeJsonWithNode(rawVal, mIdx, nodes, path, depth + 1);
        } catch (err) {
          if (err instanceof $DecodeDepthError) throw err;
          if (!firstErr) firstErr = err;
        }
      }
      if (firstErr) throw firstErr;
      throw new Error(`${path}: value did not match any union arm of ${node.name}`);
    }
    default:
      throw new Error(`${path}: unsupported JSON DataShape node kind: ${node?.k}`);
  }
}

function $encodeJsonWithNode(val, nodeIdx, nodes, path, depth = 0) {
  if (depth > 1024) throw new Error(`${path}: JSON encode nesting exceeds 1024`);
  const node = nodes[nodeIdx];
  switch (node.k) {
    case "nil":
      if (val !== null) throw new Error(`${path}: expected nil, got ${$typeLabel(val)}`);
      return null;
    case "bool":
      if (typeof val !== "boolean") throw new Error(`${path}: expected bool, got ${$typeLabel(val)}`);
      return val;
    case "number":
      if (typeof val !== "number" || !Number.isFinite(val)) {
        throw new Error(`${path}: format-json-as cannot encode number: ${val}`);
      }
      return val;
    case "numeric":
      if (typeof val !== "number" || !$numberFits(val, node.kind)) {
        throw new Error(`${path}: expected ${node.kind}, got ${$typeLabel(val)}`);
      }
      return val;
    case "string":
      if (typeof val !== "string") throw new Error(`${path}: expected string, got ${$typeLabel(val)}`);
      return val;
    case "tag":
      if (typeof val !== "symbol") throw new Error(`${path}: expected tag, got ${$typeLabel(val)}`);
      return (Symbol.keyFor(val) ?? String(val)).replace(/^:/, "");
    case "map_option": {
      if ($isEnum(val) && val.__enum === "calcit.core/Option") {
        if (val.tag === "none") return null;
        if (val.tag === "some") return $encodeJsonWithNode(val.fields[0], node.inner, nodes, path, depth + 1);
      }
      throw new Error(`${path}: expected Option, got ${$typeLabel(val)}`);
    }
    case "list":
      if (!Array.isArray(val)) throw new Error(`${path}: expected list, got ${$typeLabel(val)}`);
      return val.map((el, i) => $encodeJsonWithNode(el, node.inner, nodes, `${path}[${i}]`, depth + 1));
    case "tuple":
      if (!Array.isArray(val) || val.length !== node.slots.length) {
        throw new Error(`${path}: expected tuple of ${node.slots.length} items`);
      }
      return node.slots.map((slotIdx, i) => $encodeJsonWithNode(val[i], slotIdx, nodes, `${path}[${i}]`, depth + 1));
    case "set":
      if (!(val instanceof Set)) throw new Error(`${path}: expected set, got ${$typeLabel(val)}`);
      return Array.from(val, (el) => $encodeJsonWithNode(el, node.inner, nodes, `${path}.item`, depth + 1));
    case "map": {
      if (!(val instanceof Map)) throw new Error(`${path}: expected map, got ${$typeLabel(val)}`);
      const keyNode = nodes[node.key];
      const out = {};
      for (const [k, v] of val) {
        let keyStr;
        if (keyNode?.k === "string" && typeof k === "string") {
          keyStr = k;
        } else if (keyNode?.k === "tag" && typeof k === "symbol") {
          keyStr = (Symbol.keyFor(k) ?? String(k)).replace(/^:/, "");
        } else {
          throw new Error(`${path}: JSON object keys must be String or Tag`);
        }
        Object.defineProperty(out, keyStr, {
          value: $encodeJsonWithNode(v, node.value, nodes, `${path}.${keyStr}`, depth + 1),
          enumerable: true,
          configurable: true,
          writable: true,
        });
      }
      return out;
    }
    case "struct": {
      if (!$isStruct(val)) throw new Error(`${path}: expected struct ${node.id}, got ${$typeLabel(val)}`);
      const out = {};
      for (const [fName, fTy] of node.fields) {
        Object.defineProperty(out, fName, {
          value: $encodeJsonWithNode(val[fName], fTy, nodes, `${path}.${fName}`, depth + 1),
          enumerable: true,
          configurable: true,
          writable: true,
        });
      }
      return out;
    }
    case "enum": {
      if (!$isEnum(val)) throw new Error(`${path}: expected enum ${node.id}, got ${$typeLabel(val)}`);
      if (node.id === "calcit.core/JsonValue") {
        return $toJsonPlain(val);
      }
      const spec = node.variants.find((vr) => vr[0] === val.tag);
      if (!spec) throw new Error(`${path}: unknown enum variant :${val.tag}`);
      if (spec[1].length === 0) return val.tag;
      return [val.tag, ...spec[1].map((pIdx, i) => $encodeJsonWithNode(val.fields[i], pIdx, nodes, `${path}.payload[${i}]`, depth + 1))];
    }
    case "union": {
      const candidates = $unionCandidates(node.members, nodes, val, false);
      for (const cand of candidates) {
        try {
          return $encodeJsonWithNode(val, cand, nodes, path, depth + 1);
        } catch (_) {}
      }
      throw new Error(`${path}: value did not match any union arm of ${node.name}`);
    }
    default:
      throw new Error(`${path}: unsupported JSON DataShape node kind: ${node?.k}`);
  }
}

function $tryParseJsonAs(raw, shapeJson) {
  try {
    if (typeof raw !== "string") return $err(`try-parse-json-as expected String input, got ${$toStr(raw)}`);
    let parsed;
    try {
      parsed = JSON.parse(raw);
    } catch (parseErr) {
      return $err(`try-parse-json-as failed at $: invalid JSON syntax: ${parseErr instanceof Error ? parseErr.message : String(parseErr)}`);
    }
    const g = $loadShapeGraph(shapeJson);
    return $ok($decodeJsonWithNode(parsed, g.root, g.nodes, "$", 0));
  } catch (err) {
    return $err(`try-parse-json-as failed at ${err instanceof Error ? err.message : String(err)}`);
  }
}

function $formatCirruEdnToken(prefix, text) {
  if (text === "") {
    return prefix === "|" ? "|" : `"${prefix}"`;
  }
  const bytes = new TextEncoder().encode(text);
  let needsQuote = false;
  for (let i = 0; i < bytes.length; i++) {
    const b = bytes[i];
    if (b <= 0x20 || b >= 0x7f || b === 34 || b === 92 || b === 40 || b === 41 || b === 59 || b === 44 || b === 36) {
      needsQuote = true;
      break;
    }
  }
  if (!needsQuote) return prefix + text;
  let out = `"` + prefix;
  for (const ch of text) {
    if (ch === "\n") out += "\\n";
    else if (ch === "\r") out += "\\r";
    else if (ch === "\t") out += "\\t";
    else if (ch === "\"") out += "\\\"";
    else if (ch === "\\") out += "\\\\";
    else out += ch;
  }
  return out + `"`;
}

function $formatCirruQuoteInline(node) {
  if (Array.isArray(node)) {
    return `(${node.map($formatCirruQuoteInline).join(" ")})`;
  }
  const text = String(node);
  const bytes = new TextEncoder().encode(text);
  let needsQuote = text === "";
  for (let i = 0; !needsQuote && i < bytes.length; i++) {
    const b = bytes[i];
    if (b <= 0x20 || b >= 0x7f || b === 34 || b === 92 || b === 40 || b === 41 || b === 59 || b === 44 || b === 36) {
      needsQuote = true;
    }
  }
  if (!needsQuote) return text;
  let out = `"`;
  for (const ch of text) {
    if (ch === "\n") out += "\\n";
    else if (ch === "\r") out += "\\r";
    else if (ch === "\t") out += "\\t";
    else if (ch === "\"") out += "\\\"";
    else if (ch === "\\") out += "\\\\";
    else out += ch;
  }
  return out + `"`;
}

function $formatEdnListForm(head, items, nested) {
  const body = items.length === 0 ? head : `${head} ${items.join(" ")}`;
  return nested ? `(${body})` : body;
}

function $encodeEdnValueCanonical(val, path, nested, depth) {
  if (depth > 1024) throw new Error(`${path}: Cirru EDN encode nesting exceeds 1024`);
  if (!$isEnum(val) || val.__enum !== "calcit.core/EdnValue") {
    throw new Error(`${path}: expected EdnValue, got ${$typeLabel(val)}`);
  }
  const leaf = (tok) => (nested ? tok : `do ${tok}`);
  switch (val.tag) {
    case "nil": return leaf("nil");
    case "bool": return leaf(val.fields[0] ? "true" : "false");
    case "number": {
      const n = val.fields[0];
      if (typeof n !== "number" || !Number.isFinite(n)) {
        throw new Error(`${path}: format-cirru-edn-as cannot encode non-finite number: ${n}`);
      }
      return leaf(Object.is(n, -0) ? "0" : String(n));
    }
    case "string": return leaf($formatCirruEdnToken("|", val.fields[0]));
    case "tag": return leaf($formatCirruEdnToken(":", val.fields[0]));
    case "symbol": return leaf($formatCirruEdnToken("'", val.fields[0]));
    case "list":
      return $formatEdnListForm("[]", val.fields[0].map((el, i) => $encodeEdnValueCanonical(el, `${path}[${i}]`, true, depth + 1)), nested);
    case "set": {
      const items = Array.from(val.fields[0], (el) => $encodeEdnValueCanonical(el, `${path}.item`, true, depth + 1)).sort();
      return $formatEdnListForm('#{}', items, nested);
    }
    case "map": {
      const pairs = Array.from(val.fields[0].entries(), ([k, v]) => [
        $encodeEdnValueCanonical(k, `${path}.key`, true, depth + 1),
        $encodeEdnValueCanonical(v, `${path}.value`, true, depth + 1),
      ]).sort(([ak], [bk]) => (ak < bk ? -1 : ak > bk ? 1 : 0));
      return $formatEdnListForm("{}", pairs.map(([fk, fv]) => `(${fk} ${fv})`), nested);
    }
    default:
      throw new Error(`${path}: invalid EdnValue :${val.tag}`);
  }
}

function $encodeEdnWithNode(val, nodeIdx, nodes, path, nested = false, depth = 0) {
  if (depth > 1024) throw new Error(`${path}: Cirru EDN encode nesting exceeds 1024`);
  const node = nodes[nodeIdx];
  const leaf = (tok) => (nested ? tok : `do ${tok}`);
  switch (node.k) {
    case "nil":
      if (val !== null) throw new Error(`${path}: expected nil, got ${$typeLabel(val)}`);
      return leaf("nil");
    case "bool":
      if (typeof val !== "boolean") throw new Error(`${path}: expected bool, got ${$typeLabel(val)}`);
      return leaf(val ? "true" : "false");
    case "number":
      if (typeof val !== "number" || !Number.isFinite(val)) {
        throw new Error(`${path}: format-cirru-edn-as cannot encode non-finite number: ${val}`);
      }
      return leaf(Object.is(val, -0) ? "0" : String(val));
    case "numeric":
      if (typeof val !== "number" || !Number.isFinite(val) || !$numberFits(val, node.kind)) {
        throw new Error(`${path}: expected ${node.kind}, got ${$typeLabel(val)}`);
      }
      return leaf(Object.is(val, -0) ? "0" : String(val));
    case "string":
      if (typeof val !== "string") throw new Error(`${path}: expected string, got ${$typeLabel(val)}`);
      return leaf($formatCirruEdnToken("|", val));
    case "tag":
      if (typeof val !== "symbol") throw new Error(`${path}: expected tag, got ${$typeLabel(val)}`);
      return leaf($formatCirruEdnToken(":", (Symbol.keyFor(val) ?? String(val)).replace(/^:/, "")));
    case "symbol":
      if (!val || val.__kind !== "symbol") throw new Error(`${path}: expected symbol, got ${$typeLabel(val)}`);
      return leaf($formatCirruEdnToken("'", val.value));
    case "buffer": {
      if (!$isUint8ArrayView(val)) throw new Error(`${path}: expected buffer, got ${$typeLabel(val)}`);
      if (val.byteLength === 0) return $formatEdnListForm("buf", [], nested);
      let hex = "";
      for (let i = 0; i < val.byteLength; i++) {
        hex += val[i].toString(16).padStart(2, "0");
      }
      return $formatEdnListForm("buf", [hex], nested);
    }
    case "quote":
      if (!$isCirruQuote(val)) throw new Error(`${path}: expected cirru-quote, got ${$typeLabel(val)}`);
      return $formatEdnListForm("quote", [$formatCirruQuoteInline(val.node)], nested);
    case "map_option": {
      if ($isEnum(val) && val.__enum === "calcit.core/Option") {
        if (val.tag === "none") return leaf("nil");
        if (val.tag === "some") return $encodeEdnWithNode(val.fields[0], node.inner, nodes, path, nested, depth + 1);
      }
      throw new Error(`${path}: expected Option, got ${$typeLabel(val)}`);
    }
    case "list":
      if (!Array.isArray(val)) throw new Error(`${path}: expected list, got ${$typeLabel(val)}`);
      return $formatEdnListForm("[]", val.map((el, i) => $encodeEdnWithNode(el, node.inner, nodes, `${path}[${i}]`, true, depth + 1)), nested);
    case "tuple":
      if (!Array.isArray(val) || val.length !== node.slots.length) {
        throw new Error(`${path}: expected tuple of ${node.slots.length} items`);
      }
      return $formatEdnListForm("[]", node.slots.map((sIdx, i) => $encodeEdnWithNode(val[i], sIdx, nodes, `${path}[${i}]`, true, depth + 1)), nested);
    case "set": {
      if (!(val instanceof Set)) throw new Error(`${path}: expected set, got ${$typeLabel(val)}`);
      const items = Array.from(val, (el) => $encodeEdnWithNode(el, node.inner, nodes, `${path}.item`, true, depth + 1)).sort();
      return $formatEdnListForm('#{}', items, nested);
    }
    case "map": {
      if (!(val instanceof Map)) throw new Error(`${path}: expected map, got ${$typeLabel(val)}`);
      const pairs = Array.from(val.entries(), ([k, v]) => [
        $encodeEdnWithNode(k, node.key, nodes, `${path}.key`, true, depth + 1),
        $encodeEdnWithNode(v, node.value, nodes, `${path}.value`, true, depth + 1),
      ]).sort(([ak], [bk]) => (ak < bk ? -1 : ak > bk ? 1 : 0));
      return $formatEdnListForm("{}", pairs.map(([fk, fv]) => `(${fk} ${fv})`), nested);
    }
    case "struct": {
      const shortExpected = node.name || (node.id.includes("/") ? node.id.slice(node.id.lastIndexOf("/") + 1) : node.id);
      if (!$isStruct(val) || (val.__struct !== node.id && val.__struct !== shortExpected)) {
        throw new Error(`${path}: expected struct ${node.id}, got ${$typeLabel(val)}`);
      }
      const rendered = [];
      for (const [fName, fTy] of node.fields) {
        const fVal = val[fName];
        const fNode = nodes[fTy];
        if (fNode?.k === "map_option") {
          if (!$isEnum(fVal) || fVal.__enum !== "calcit.core/Option") {
            throw new Error(`${path}.${fName}: expected Option, got ${$typeLabel(fVal)}`);
          }
          if (fVal.tag === "none") continue;
          const fk = $formatCirruEdnToken(":", fName);
          const fv = $encodeEdnWithNode(fVal.fields[0], fNode.inner, nodes, `${path}.${fName}`, true, depth + 1);
          rendered.push(`(${fk} ${fv})`);
          continue;
        }
        const fk = $formatCirruEdnToken(":", fName);
        const fv = $encodeEdnWithNode(fVal, fTy, nodes, `${path}.${fName}`, true, depth + 1);
        rendered.push(`(${fk} ${fv})`);
      }
      return $formatEdnListForm("{}", rendered, nested);
    }
    case "enum": {
      if (node.id === "calcit.core/EdnValue") {
        return $encodeEdnValueCanonical(val, path, nested, depth);
      }
      const shortExpected = node.name || (node.id.includes("/") ? node.id.slice(node.id.lastIndexOf("/") + 1) : node.id);
      if (!$isEnum(val) || (val.__enum !== node.id && val.__enum !== shortExpected)) {
        throw new Error(`${path}: expected enum ${node.id}, got ${$typeLabel(val)}`);
      }
      const spec = node.variants.find((vr) => vr[0] === val.tag);
      if (!spec) throw new Error(`${path}: unknown enum variant :${val.tag}`);
      if (val.fields.length !== spec[1].length) {
        throw new Error(`${path}: enum ${node.id} variant :${val.tag} expects ${spec[1].length} payload(s), got ${val.fields.length}`);
      }
      const vTok = $formatCirruEdnToken(":", val.tag);
      if (spec[1].length === 0) return leaf(vTok);
      const items = [
        vTok,
        ...spec[1].map((pIdx, i) => $encodeEdnWithNode(val.fields[i], pIdx, nodes, `${path}.payload[${i}]`, true, depth + 1)),
      ];
      return $formatEdnListForm("::", items, nested);
    }
    case "union": {
      const candidates = $unionCandidates(node.members, nodes, val, false);
      for (const mIdx of candidates) {
        try {
          return $encodeEdnWithNode(val, mIdx, nodes, path, nested, depth + 1);
        } catch (_) {}
      }
      throw new Error(`${path}: value matches no union member of ${node.name}`);
    }
    default:
      throw new Error(`${path}: unsupported Cirru EDN DataShape node kind: ${node?.k}`);
  }
}

function $formatCirruEdnAs(val, shapeJson) {
  const g = $loadShapeGraph(shapeJson);
  return $encodeEdnWithNode(val, g.root, g.nodes, "$", false, 0);
}

function $formatJsonAs(val, shapeJson) {
  const g = $loadShapeGraph(shapeJson);
  const plain = $encodeJsonWithNode(val, g.root, g.nodes, "$", 0);
  return JSON.stringify(plain);
}

function $destructList(xs) {
  if (xs.length === 0) {
    return Object.freeze(new $Enum0("calcit.core/ListDestruct", "none"));
  }
  return Object.freeze(new $Enum2("calcit.core/ListDestruct", "some", xs[0], xs.slice(1)));
}

function $emptyColl(v) {
  if (Array.isArray(v)) return [];
  if (v instanceof Map) return new Map();
  if (v instanceof Set) return new Set();
  if (typeof v === "string") return "";
  if (typeof v === "number") return 0;
  throw new Error(`empty unsupported on value: ${$toStr(v)}`);
}

function $numMax(a, b) {
  return Math.max(a, b);
}

function $numMin(a, b) {
  return Math.min(a, b);
}

function $maxFn(a, ...rest) {
  return rest.length === 0 ? $collMax(a) : Math.max(a, ...rest);
}

function $minFn(a, ...rest) {
  return rest.length === 0 ? $collMin(a) : Math.min(a, ...rest);
}

function $collMax(xs) {
  let has = false;
  let best = undefined;
  for (const x of xs) {
    if (!has || x > best) {
      best = x;
      has = true;
    }
  }
  return has ? $some(best) : $none;
}

function $collMin(xs) {
  let has = false;
  let best = undefined;
  for (const x of xs) {
    if (!has || x < best) {
      best = x;
      has = true;
    }
  }
  return has ? $some(best) : $none;
}

const $inNodeJs = typeof globalThis.process === "object"
  && globalThis.process !== null
  && typeof globalThis.process.versions?.node === "string";

function $tryCatch(thunk, getHandler) {
  try {
    return thunk();
  } catch (err) {
    const handler = getHandler();
    return handler(typeof err?.message === "string" ? err.message : String(err));
  }
}

function $optionToJsNullish(o) {
  return o.tag === "some" ? o.fields[0] : undefined;
}

function $resultOrElse(r, f) {
  return r.tag === "ok" ? r : f();
}

function $jsValueAsString(v) {
  return typeof v === "string" ? $some(v) : $none;
}

function $jsValueAsNumber(v) {
  return typeof v === "number" && Number.isFinite(v) ? $some(v) : $none;
}

function $jsValueAsBool(v) {
  return typeof v === "boolean" ? $some(v) : $none;
}

function $jsValueAsObject(v) {
  try {
    return v !== null && typeof v === "object" && !Array.isArray(v) && !(v instanceof Map) && !(v instanceof Set) && !$isCirruQuote(v) && !$isUint8ArrayView(v) && !("__struct" in v || "__enum" in v || "__kind" in v) ? $some(v) : $none;
  } catch {
    return $none;
  }
}

function $jsValueAsArray(v) {
  try {
    return Array.isArray(v) ? $some(v) : $none;
  } catch {
    return $none;
  }
}

function $jsValueAsCallable(v) {
  return typeof v === "function" ? $some(v) : $none;
}

function $jsValueIsNullish(v) {
  return v === null || v === undefined;
}

function $jsValueAsBuffer(v) {
  try {
    if (!$isUint8ArrayView(v)) return $none;
    if (v instanceof Uint8Array) return $some(v);
    const out = new Uint8Array(v.byteLength);
    out.set(v);
    return $some(out);
  } catch {
    return $none;
  }
}

function $jsErrorMessage(err) {
  try {
    if (err !== null && (typeof err === "object" || typeof err === "function")) {
      const msg = err.message;
      if (typeof msg === "string") return msg;
    }
    return String(err);
  } catch {
    return "JavaScript host error";
  }
}

function $tryJs(thunk) {
  try {
    return $ok(thunk());
  } catch (err) {
    return $err($jsErrorMessage(err));
  }
}

function $assert(cond, msg) {
  if (!cond) throw new Error(msg);
  return undefined;
}

function $dbg(v) {
  console.log($display(v));
  return v;
}

function $dbgLabeled(label, v) {
  console.log(`${$printable(label)}: ${$display(v)}`);
  return v;
}

function $getArgs() {
  return $inNodeJs && Array.isArray(globalThis.process.argv) ? globalThis.process.argv.slice() : [];
}

function $getEnv(name) {
  let v = undefined;
  if ($inNodeJs && globalThis.process.env) {
    v = globalThis.process.env[name];
  } else if (typeof URLSearchParams !== "undefined" && typeof location !== "undefined") {
    v = new URLSearchParams(location.search).get(name);
  }
  return v == null ? $none : $some(String(v));
}

function $cwd() {
  if ($inNodeJs && typeof globalThis.process.cwd === "function") {
    return globalThis.process.cwd();
  }
  return "/";
}

function $envMap() {
  const m = new Map();
  if ($inNodeJs && globalThis.process.env) {
    for (const [k, v] of Object.entries(globalThis.process.env)) {
      if (v !== undefined) {
        m.set(String(k), String(v));
      }
    }
  }
  return m;
}

function $stdinTty() {
  return $inNodeJs ? Boolean(globalThis.process.stdin?.isTTY) : false;
}

function $stdoutTty() {
  return $inNodeJs ? Boolean(globalThis.process.stdout?.isTTY) : false;
}

function $readStdinLine() {
  const injection = globalThis.__calcit_injections__?.read_stdin_line;
  if (typeof injection === "function") {
    const res = injection();
    return res == null ? $none : $some(String(res));
  }
  if (!$inNodeJs) {
    return $none;
  }
  const fsMod = typeof globalThis.process?.getBuiltinModule === "function"
    ? globalThis.process.getBuiltinModule("node:fs")
    : null;
  if (!fsMod || typeof fsMod.readSync !== "function") {
    return $none;
  }
  const bytes = [];
  const buf = new Uint8Array(1);
  while (true) {
    let n = 0;
    try {
      n = fsMod.readSync(0, buf, 0, 1, null);
    } catch (err) {
      if (err && err.code === "EOF") {
        n = 0;
      } else if (err && err.code === "EAGAIN") {
        continue;
      } else {
        throw err;
      }
    }
    if (n === 0) {
      break;
    }
    const b = buf[0];
    if (b === 0x0a) {
      if (bytes.length > 0 && bytes[bytes.length - 1] === 0x0d) {
        bytes.pop();
      }
      return $some(new TextDecoder("utf-8", { fatal: true, ignoreBOM: true }).decode(new Uint8Array(bytes)));
    }
    bytes.push(b);
  }
  if (bytes.length === 0) {
    return $none;
  }
  return $some(new TextDecoder("utf-8", { fatal: true, ignoreBOM: true }).decode(new Uint8Array(bytes)));
}

function $quit(code) {
  if (!Number.isInteger(code) || code < 0 || code > 255) {
    throw new TypeError(`quit! expected an integer exit code in 0..255, got: ${code}`);
  }
  if ($inNodeJs) {
    globalThis.process.exit(code);
  }
  throw new Error(`quit!(${code})`);
}

function $monotonicTimeMs() {
  if ($inNodeJs && typeof globalThis.process.uptime === "function") {
    return globalThis.process.uptime() * 1000;
  }
  return performance.now();
}

function $unixTimeMs() {
  const ms = Date.now();
  if (ms < 0) {
    throw new Error("unix-time-ms failed: system clock is before the Unix epoch");
  }
  return ms;
}

function $waitMs(milliseconds, hostError) {
  if (!Number.isInteger(milliseconds) || milliseconds < 0 || milliseconds > 4294967295) {
    return $err(`wait-ms expected an integer millisecond duration in 0..4294967295, got: ${milliseconds}`);
  }
  if (milliseconds === 0) return $ok(undefined);
  try {
    const injection = globalThis.__calcit_injections__?.wait_ms;
    if (typeof injection === "function") {
      const outcome = injection(milliseconds);
      if (outcome != null && (typeof outcome === "object" || typeof outcome === "function") && typeof outcome.then === "function") {
        void Promise.resolve(outcome).catch(() => {});
        return $err(`${hostError}: wait_ms injection must complete synchronously`);
      }
      return $ok(undefined);
    }
    if (typeof SharedArrayBuffer === "undefined" || typeof Atomics?.wait !== "function") {
      return $err(`${hostError}: blocking wait is unavailable in this JavaScript host`);
    }
    Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, milliseconds);
    return $ok(undefined);
  } catch (cause) {
    return $err(`${hostError}: ${cause instanceof Error ? cause.message : String(cause)}`);
  }
}

function $secureRandomBytes(size, hostError) {
  if (!Number.isInteger(size) || size < 0 || size > 65536) {
    return $err(`secure-random-bytes expected an integer byte count in 0..65536, got: ${size}`);
  }
  if (globalThis.crypto?.getRandomValues == null) {
    return $err(`${hostError}: Web Crypto getRandomValues is unavailable`);
  }
  try {
    const bytes = new Uint8Array(size);
    globalThis.crypto.getRandomValues(bytes);
    return $ok(bytes);
  } catch (cause) {
    return $err(`${hostError}: ${cause instanceof Error ? cause.message : String(cause)}`);
  }
}

function $getFileInjection(name) {
  const fn = globalThis.__calcit_injections__?.[name];
  if (typeof fn !== "function") {
    throw new Error(`${name} is unavailable: the JavaScript host did not provide a __calcit_injections__.${name} function`);
  }
  return fn;
}

function $requireSyncFileResult(value, operation) {
  if (value != null && typeof value.then === "function") {
    void Promise.resolve(value).catch(() => {});
    throw new TypeError(`${operation} injection must complete synchronously`);
  }
  return value;
}

function $readFile(path) {
  if ($inNodeJs) {
    const content = $getFileInjection("read_file")(path);
    if (typeof content !== "string") {
      throw new TypeError(`read_file injection expected a string result, got ${typeof content}`);
    }
    return content;
  }
  const content = localStorage.getItem(path);
  if (content === null) {
    throw new Error(`read-file failed at ${path}: key not found in localStorage`);
  }
  return content;
}

function $writeFile(path, content) {
  if ($inNodeJs) {
    $requireSyncFileResult($getFileInjection("write_file")(path, content), "write_file");
  } else {
    localStorage.setItem(path, content);
  }
  return undefined;
}

function $readDir(path, ...rest) {
  if (!$inNodeJs) {
    throw new Error("read_dir is unavailable in browser JavaScript hosts");
  }
  const fn = $getFileInjection("read_dir");
  const paths = rest.length === 0 ? fn(path) : fn(path, rest[0]);
  if (!Array.isArray(paths) || !paths.every((item) => typeof item === "string")) {
    throw new TypeError("read_dir injection expected an array of strings");
  }
  return [...paths].sort();
}

function $tryReadDirStrings(path, ...rest) {
  try {
    return $ok($readDir(path, ...rest));
  } catch (cause) {
    return $err(`try-read-dir failed: ${cause instanceof Error ? cause.message : String(cause)}`);
  }
}

function $fsReadText(path, hostError) {
  try {
    return $ok($readFile(path));
  } catch (cause) {
    return $err(`${hostError}: ${cause instanceof Error ? cause.message : String(cause)}`);
  }
}

function $fsWriteText(path, content, hostError) {
  try {
    $writeFile(path, content);
    return $ok(undefined);
  } catch (cause) {
    return $err(`${hostError}: ${cause instanceof Error ? cause.message : String(cause)}`);
  }
}

function $fsReadBytes(path, hostError) {
  try {
    const bytes = $requireSyncFileResult($getFileInjection("read_bytes")(path), "read_bytes");
    if (!(bytes instanceof Uint8Array)) throw new TypeError("read_bytes injection must return Uint8Array");
    return $ok(new Uint8Array(bytes));
  } catch (cause) {
    return $err(`${hostError}: ${cause instanceof Error ? cause.message : String(cause)}`);
  }
}

function $fsWriteBytes(path, content, hostError) {
  try {
    if (!(content instanceof Uint8Array)) throw new TypeError("write_bytes expects a Calcit Buffer");
    $requireSyncFileResult($getFileInjection("write_bytes")(path, new Uint8Array(content)), "write_bytes");
    return $ok(undefined);
  } catch (cause) {
    return $err(`${hostError}: ${cause instanceof Error ? cause.message : String(cause)}`);
  }
}

function $fsExists(path) {
  if ($inNodeJs) {
    const exists = $requireSyncFileResult($getFileInjection("exists")(path), "exists");
    if (typeof exists !== "boolean") throw new TypeError(`exists injection must return boolean, got ${typeof exists}`);
    return exists;
  }
  return localStorage.getItem(path) !== null;
}

const $httpStreamState = { nextId: 0, committed: false, activeWriterId: 0, chunks: [], textOnly: true };
const $FORBIDDEN_STREAM_HEADERS = new Set(["connection", "keep-alive", "proxy-connection", "transfer-encoding", "upgrade", "trailer"]);

function $isValidStreamHeaderName(name) {
  return typeof name === "string" && name.length > 0 && /^[0-9A-Za-z!#$%&'*+\-.^_`|~]+$/.test(name);
}

function $isValidStreamHeaderValue(val) {
  if (typeof val !== "string") return false;
  for (let i = 0; i < val.length; i++) {
    const c = val.charCodeAt(i);
    if (c !== 9 && (c < 0x20 || c >= 0x7f)) return false;
  }
  return true;
}

function $httpStreamResponse(writerDef, respDef, bodyDef, status, headers, callback) {
  if ($httpStreamState.committed) return $err("response stream already committed");
  if (typeof status !== "number" || !Number.isFinite(status) || Math.floor(status) !== status || status < 200 || status > 599) {
    return $err("invalid HTTP status code: expected integer in 200..599");
  }
  const hdrItems = Array.isArray(headers) ? headers : (typeof $toArray === "function" ? $toArray(headers) : Array.from(headers ?? []));
  for (const h of hdrItems) {
    const name = h?.name;
    const val = h?.value;
    if (typeof name !== "string" || typeof val !== "string") return $err("invalid HTTP response header entry");
    if (name.toLowerCase() === "content-length") return $err("streaming HTTP response cannot specify Content-Length header");
    if (!$isValidStreamHeaderName(name) || !$isValidStreamHeaderValue(val) || $FORBIDDEN_STREAM_HEADERS.has(name.toLowerCase())) {
      return $err("invalid or forbidden HTTP response header");
    }
  }
  const id = ++$httpStreamState.nextId;
  $httpStreamState.committed = true;
  $httpStreamState.activeWriterId = id;
  $httpStreamState.chunks = [];
  $httpStreamState.textOnly = true;
  let cbRes;
  let chunks;
  let textOnly;
  try {
    const writer = $withStructDef({ __struct: writerDef.name, _id: id }, writerDef);
    cbRes = callback(writer);
  } finally {
    chunks = $httpStreamState.chunks;
    textOnly = $httpStreamState.textOnly;
    $httpStreamState.activeWriterId = 0;
    $httpStreamState.committed = false;
    $httpStreamState.chunks = [];
    $httpStreamState.textOnly = true;
  }
  if (cbRes && cbRes.__enum && cbRes.tag === "err") {
    return $err(cbRes.fields?.[0] ?? "stream callback failed");
  }
  let totalLen = 0;
  for (const c of chunks) totalLen += c.byteLength;
  let body;
  if (totalLen === 0) {
    body = new $Enum0(bodyDef.name, "empty");
  } else {
    const out = new Uint8Array(totalLen);
    let off = 0;
    for (const c of chunks) {
      out.set(c, off);
      off += c.byteLength;
    }
    if (textOnly) {
      body = new $Enum1(bodyDef.name, "text", new TextDecoder("utf-8", { fatal: true }).decode(out));
    } else {
      body = new $Enum1(bodyDef.name, "bytes", out);
    }
  }
  const resp = $withStructDef({ __struct: respDef.name, status, headers, body }, respDef);
  return $ok(resp);
}

function $httpStreamResponseCore(status, headers, callback) {
  return $httpStreamResponse($coreHttpStreamWriterDef, $coreHttpResponseDef, $coreHttpBodyDef, status, headers, callback);
}

function $httpStreamWrite(writer, chunk) {
  if (typeof chunk !== "string") throw new TypeError("http-stream-write! expected String");
  if (!writer || writer._id !== $httpStreamState.activeWriterId || $httpStreamState.activeWriterId === 0) {
    return $err("stream write failed: writer is closed or inactive");
  }
  $httpStreamState.chunks.push(new TextEncoder().encode(chunk));
  return $ok(undefined);
}

function $httpStreamWriteBytes(writer, chunk) {
  const bytes = $assertBuffer(chunk, "http-stream-write-bytes!");
  if (!writer || writer._id !== $httpStreamState.activeWriterId || $httpStreamState.activeWriterId === 0) {
    return $err("stream write failed: writer is closed or inactive");
  }
  const copy = new Uint8Array(bytes.byteLength);
  copy.set(bytes);
  $httpStreamState.textOnly = false;
  $httpStreamState.chunks.push(copy);
  return $ok(undefined);
}

function $fsCreateDirAll(path, hostError) {
  try {
    if (path !== "") {
      $requireSyncFileResult($getFileInjection("create_dir_all")(path), "create_dir_all");
    }
    return $ok(undefined);
  } catch (cause) {
    return $err(`${hostError}: ${cause instanceof Error ? cause.message : String(cause)}`);
  }
}

function $fsRemoveFile(path, hostError) {
  try {
    $requireSyncFileResult($getFileInjection("remove_file")(path), "remove_file");
    return $ok(undefined);
  } catch (cause) {
    return $err(`${hostError}: ${cause instanceof Error ? cause.message : String(cause)}`);
  }
}

function $fsRename(from, to, hostError) {
  try {
    $requireSyncFileResult($getFileInjection("rename")(from, to), "rename");
    return $ok(undefined);
  } catch (cause) {
    return $err(`${hostError}: ${cause instanceof Error ? cause.message : String(cause)}`);
  }
}

function $fsReadDir(path, hostError, recursive = false) {
  if (typeof recursive !== "boolean") {
    throw new TypeError(`&fs-read-dir expected a boolean recursive flag, got ${typeof recursive}`);
  }
  try {
    const paths = $readDir(path, recursive).map((child) => Object.freeze({ __struct: "calcit.core/FsPath", value: child }));
    return $ok(paths);
  } catch (cause) {
    return $err(`${hostError}: ${cause instanceof Error ? cause.message : String(cause)}`);
  }
}

function $readStdinText(hostError) {
  if (!$inNodeJs) {
    return $err("read-stdin-text is unsupported in browser JavaScript hosts");
  }
  try {
    const limit = 4 * 1024 * 1024;
    const bytes = $getFileInjection("read_stdin")(limit + 1);
    if (!(bytes instanceof Uint8Array) || bytes.byteLength > limit) {
      return $err(hostError);
    }
    const text = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true }).decode(bytes);
    return $ok(text);
  } catch {
    return $err(hostError);
  }
}

async function $tryCatchAsync(thunk, getHandler) {
  try {
    return await thunk();
  } catch (err) {
    const handler = await getHandler();
    return await handler(typeof err?.message === "string" ? err.message : String(err));
  }
}

async function $tryJsAsync(thunk) {
  try {
    return $ok(await thunk());
  } catch (err) {
    return $err($jsErrorMessage(err));
  }
}

async function $jsForAwait(stream, fn) {
  if (typeof fn !== "function") throw new TypeError("js-for-await expected a callback function");
  let ret = null;
  for await (const item of stream) {
    ret = await fn(item);
  }
  return ret;
}

function $jsDelete(target, key) {
  return delete target[$jsKeyName(key)];
}

function $enumDefinition(e) {
  if (!$isEnum(e) || e.__enum === "AnonymousEnum" || e.__enum === "_") return $none;
  if (e.__enumDef) return $some(e.__enumDef);
  const reg = $enumDefs.get(e.__enum);
  if (reg) return $some(reg);
  const hasOwner = e.__enum.includes("/");
  const shortName = hasOwner ? e.__enum.slice(e.__enum.lastIndexOf("/") + 1) : e.__enum;
  const cmpKey = [hasOwner ? e.__enum : null, shortName, [], [], [[e.tag, e.fields.map(() => [0])]], []];
  return $some(Object.freeze({ __kind: "enum-def", name: e.__enum, shortName, hasOwner, variants: [[e.tag, []]], cmpKey }));
}

function $numberConvert(n, kind, opName) {
  if (typeof n !== "number") return $err(`${opName} expected a Number, got ${$toStr(n)}`);
  if (kind === "f32") {
    if (!Number.isFinite(n)) return $err(`${opName}: non-finite number ${n}`);
    const f32 = Math.fround(n);
    if (!Number.isFinite(f32) || !Object.is(f32, n)) return $err(`${opName} cannot represent ${n}`);
    return $ok(f32);
  }
  if (kind === "f64") {
    return Number.isFinite(n) ? $ok(n) : $err(`${opName}: non-finite number ${n}`);
  }
  return $numberFits(n, kind) ? $ok(n) : $err(`${opName}: ${n} is out of range for ${kind}`);
}

let $genIdCounter = 0;
function $generateId(len = 21, charset = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789") {
  if (typeof len !== "number" || !Number.isFinite(len) || !Number.isInteger(len) || len < 0) {
    throw new TypeError(`generate-id! expected a non-negative integer size, got ${$toStr(len)}`);
  }
  const n = len;
  const chars = Array.from(charset);
  if (chars.length === 0) throw new Error("generate-id! charset cannot be empty");
  let out = "";
  for (let i = 0; i < n; i++) {
    $genIdCounter = ($genIdCounter + 1) >>> 0;
    const idx = Math.floor(Math.random() * chars.length);
    out += chars[idx];
  }
  return out;
}

function $toJsDataInner(x, addColon) {
  if (x === null || x === undefined || typeof x === "boolean" || typeof x === "number" || typeof x === "string" || typeof x === "function") {
    return x;
  }
  if (typeof x === "symbol") {
    const raw = (Symbol.keyFor(x) ?? String(x)).replace(/^:/, "");
    return addColon ? `:${raw}` : raw;
  }
  if (x instanceof Uint8Array) return x;
  if ($isRef(x)) throw new Error("Cannot convert ref to plain data");
  if (Array.isArray(x)) return x.map((el) => $toJsDataInner(el, addColon));
  if (x instanceof Set) {
    const out = new Set();
    for (const el of x) out.add($toJsDataInner(el, addColon));
    return out;
  }
  if (x instanceof Map) {
    const out = {};
    for (const [k, v] of x) {
      Object.defineProperty(out, String($toJsDataInner(k, addColon)), {
        value: $toJsDataInner(v, addColon),
        enumerable: true,
        configurable: true,
        writable: true,
      });
    }
    return out;
  }
  if ($isStruct(x)) {
    const out = {};
    for (const k of Object.keys(x)) {
      if (k !== "__struct") {
        Object.defineProperty(out, k, {
          value: $toJsDataInner(x[k], false),
          enumerable: true,
          configurable: true,
          writable: true,
        });
      }
    }
    return out;
  }
  if ($isEnum(x)) {
    if (x.__enum === "calcit.core/Option") {
      return x.tag === "none" ? null : $toJsDataInner(x.fields[0], addColon);
    }
    return [x.tag, ...x.fields.map((f) => $toJsDataInner(f, false))];
  }
  return x;
}

function $toJsData(x, options) {
  if (typeof options === "boolean") {
    throw new Error("to-js-data no longer accepts a boolean second argument; pass an options map with :add-colon instead");
  }
  if (options !== undefined) {
    const jsOpts = $toJsDataInner(options, false);
    const addColon = Boolean(jsOpts?.[":add-colon"] || jsOpts?.["add-colon"]);
    return $toJsDataInner(x, addColon);
  }
  return $toJsDataInner(x, false);
}

function $toCalcitData(x, noKeyword = false) {
  if (x == null) return null;
  if (typeof x === "number" || typeof x === "boolean" || typeof x === "function") return x;
  if (typeof x === "symbol") return x;
  if (typeof x === "string") {
    if (!noKeyword && x.startsWith(":") && /^[\w\d_?!-]+$/.test(x.slice(1))) {
      return Symbol.for(x);
    }
    return x;
  }
  if (x instanceof Uint8Array || x instanceof Map || $isStruct(x) || $isEnum(x) || $isRef(x)) return x;
  if (Array.isArray(x)) return x.map((el) => $toCalcitData(el, noKeyword));
  if (x instanceof Set) return $setInclude(new Set(), ...Array.from(x, (el) => $toCalcitData(el, noKeyword)));
  if (typeof x === "object") {
    const out = new Map();
    for (const k of Object.keys(x)) {
      const ck = $toCalcitData(k, noKeyword);
      const cv = $toCalcitData(x[k], noKeyword);
      const hit = $mapFindKey(out, ck);
      out.set(hit.found ? hit.key : ck, cv);
    }
    return out;
  }
  return null;
}

function $toJsonPlain(x) {
  if (x === null || typeof x === "boolean" || typeof x === "string") return x;
  if (typeof x === "number") {
    if (!Number.isFinite(x)) throw new Error(`json-stringify cannot encode number: ${x}`);
    return x;
  }
  if (typeof x === "symbol") {
    return (Symbol.keyFor(x) ?? String(x)).replace(/^:/, "");
  }
  if (Array.isArray(x)) return x.map($toJsonPlain);
  if (x instanceof Set) return Array.from(x, $toJsonPlain);
  if (x instanceof Map) {
    const out = {};
    for (const [k, v] of x) {
      if (typeof k === "string") {
        Object.defineProperty(out, k, {
          value: $toJsonPlain(v),
          enumerable: true,
          configurable: true,
          writable: true,
        });
      } else if (typeof k === "symbol") {
        const key = (Symbol.keyFor(k) ?? String(k)).replace(/^:/, "");
        Object.defineProperty(out, key, {
          value: $toJsonPlain(v),
          enumerable: true,
          configurable: true,
          writable: true,
        });
      } else {
        throw new Error(`json-stringify expected object keys to be tags or strings, got: ${$toStr(k)}`);
      }
    }
    return out;
  }
  if ($isStruct(x)) {
    const out = {};
    for (const k of Object.keys(x)) {
      if (k !== "__struct") {
        Object.defineProperty(out, k, {
          value: $toJsonPlain(x[k]),
          enumerable: true,
          configurable: true,
          writable: true,
        });
      }
    }
    return out;
  }
  if ($isEnum(x)) {
    if (x.__enum === "calcit.core/JsonValue") {
      switch (x.tag) {
        case "null": return null;
        case "bool":
        case "number":
        case "string": return x.fields[0];
        case "array": return x.fields[0].map($toJsonPlain);
        case "object": return $toJsonPlain(x.fields[0]);
      }
    }
    if (x.__enum === "calcit.core/Option") {
      return x.tag === "none" ? null : $toJsonPlain(x.fields[0]);
    }
    return x.fields.length === 0 ? x.tag : [x.tag, ...x.fields.map($toJsonPlain)];
  }
  throw new Error(`json-stringify cannot encode value of type: ${String($typeOf(x))}`);
}

function $jsonStringify(x) {
  return JSON.stringify($toJsonPlain(x));
}

function $jsonPretty(x) {
  return JSON.stringify($toJsonPlain(x), null, 2);
}

function $fromJsonPlainToJsonValue(x) {
  if (x === null) return Object.freeze(new $Enum0("calcit.core/JsonValue", "null"));
  if (typeof x === "boolean") return Object.freeze(new $Enum1("calcit.core/JsonValue", "bool", x));
  if (typeof x === "number") return Object.freeze(new $Enum1("calcit.core/JsonValue", "number", x));
  if (typeof x === "string") return Object.freeze(new $Enum1("calcit.core/JsonValue", "string", x));
  if (Array.isArray(x)) {
    return Object.freeze(new $Enum1("calcit.core/JsonValue", "array", x.map($fromJsonPlainToJsonValue)));
  }
  const m = new Map();
  for (const [k, v] of Object.entries(x)) {
    m.set(k, $fromJsonPlainToJsonValue(v));
  }
  return Object.freeze(new $Enum1("calcit.core/JsonValue", "object", m));
}

function $jsonParseValue(raw) {
  if (typeof raw !== "string") return $err(`json:parse expected a String, got ${$toStr(raw)}`);
  try {
    const parsed = JSON.parse(raw);
    const checkFinite = (v) => {
      if (typeof v === "number" && !Number.isFinite(v)) throw new Error("JSON number overflow");
      if (Array.isArray(v)) for (const x of v) checkFinite(x);
      else if (v && typeof v === "object") for (const k of Object.keys(v)) checkFinite(v[k]);
    };
    checkFinite(parsed);
    return $ok($fromJsonPlainToJsonValue(parsed));
  } catch (err) {
    return $err(err instanceof Error ? err.message : String(err));
  }
}

function $tryParseCirruEdnRaw(raw) {
  try {
    if (typeof raw !== "string") return $err(`expected String input, got ${$toStr(raw)}`);
    const tree = $parseCirruTree(raw);
    return $ok($evalEdnNode(tree));
  } catch (err) {
    return $err(err instanceof Error ? err.message : String(err));
  }
}

function $parseCirruEdnRaw(raw) {
  const res = $tryParseCirruEdnRaw(raw);
  if (res.tag === "ok") return res.fields[0];
  throw new Error(`parse-cirru-edn failed: ${res.fields[0]}`);
}

function $evalEdnValueNode(node) {
  const mk = (tag, ...fields) => Object.freeze($makeEnum("calcit.core/EdnValue", tag, fields));
  if (!Array.isArray(node)) {
    const tok = $unquoteCirruLeaf(node);
    if (tok === "nil") return mk("nil");
    if (tok === "true") return mk("bool", true);
    if (tok === "false") return mk("bool", false);
    if (tok.startsWith("|") || tok.startsWith("\"")) return mk("string", tok.slice(1));
    if (tok.startsWith(":")) return mk("tag", tok.slice(1));
    if (tok.startsWith("'")) return mk("symbol", tok.slice(1));
    if (/^[+-]?(?:\d+(?:\.\d*)?|\.\d+)(?:[eE][+-]?\d+)?$/.test(tok)) {
      const n = Number(tok);
      if (!Number.isFinite(n)) throw new Error(`edn:parse number must be finite, got: ${tok}`);
      return mk("number", n);
    }
    throw new Error(`unknown syntax for EDN: ${tok}`);
  }
  if (node.length === 0) throw new Error("Cannot be empty form");
  const head = $unquoteCirruLeaf(node[0]);
  if (head === "do" && node.length === 2) return $evalEdnValueNode(node[1]);
  if (head === "[]") return mk("list", node.slice(1).map($evalEdnValueNode));
  if (head === '#{}') return mk("set", $setInclude(new Set(), ...node.slice(1).map($evalEdnValueNode)));
  if (head === "{}") {
    const out = new Map();
    for (const pair of node.slice(1)) {
      if (!Array.isArray(pair) || pair.length !== 2) throw new Error("Expected map pair in EDN");
      const k = $evalEdnValueNode(pair[0]);
      const v = $evalEdnValueNode(pair[1]);
      const hit = $mapFindKey(out, k);
      out.set(hit.found ? hit.key : k, v);
    }
    return mk("map", out);
  }
  throw new Error(`edn:parse unsupported Cirru EDN construct: ${head}`);
}

function $ednParseValue(raw) {
  try {
    if (typeof raw !== "string") return $err(`edn:parse expected String, got ${$toStr(raw)}`);
    const tree = $parseCirruTree(raw);
    return $ok($evalEdnValueNode(tree));
  } catch (err) {
    return $err(err instanceof Error ? err.message : String(err));
  }
}

function $toCirruEdnTree(v) {
  if (v === null || v === undefined) return "nil";
  if (typeof v === "boolean") return String(v);
  if (typeof v === "number") return $formatNumber(v);
  if (typeof v === "string") return "|" + v;
  if (typeof v === "symbol") {
    const key = Symbol.keyFor(v) ?? String(v);
    return key.startsWith(":") ? key : ":" + key;
  }
  if (v && v.__kind === "symbol") return "'" + v.value;
  if ($isCirruQuote(v)) return ["quote", v.node];
  if (v instanceof Uint8Array) {
    if (v.length === 0) return ["buf"];
    let hex = "";
    for (let i = 0; i < v.length; i++) {
      hex += v[i].toString(16).padStart(2, "0");
    }
    return ["buf", hex];
  }
  if ($isRef(v)) return ["atom", $toCirruEdnTree(v.value)];
  if (Array.isArray(v)) return ["[]", ...v.map($toCirruEdnTree)];
  if (v instanceof Set) {
    const sorted = Array.from(v).map($toCirruEdnTree).sort((a, b) => JSON.stringify(a).localeCompare(JSON.stringify(b)));
    return ['#{}', ...sorted];
  }
  if (v instanceof Map) {
    const entries = Array.from(v.entries())
      .map(([k, val]) => [$toCirruEdnTree(k), $toCirruEdnTree(val)])
      .sort(([ak], [bk]) => {
        const aLeaf = !Array.isArray(ak);
        const bLeaf = !Array.isArray(bk);
        if (aLeaf !== bLeaf) return aLeaf ? -1 : 1;
        return JSON.stringify(ak).localeCompare(JSON.stringify(bk));
      });
    return ["{}", ...entries];
  }
  if ($isStruct(v)) {
    const full = v.__struct;
    const short = full.includes("/") ? full.slice(full.lastIndexOf("/") + 1) : full;
    const keys = Object.keys(v).filter((k) => k !== "__struct").sort();
    return ["%{}", "'" + short, ...keys.map((k) => [":" + k, $toCirruEdnTree(v[k])])];
  }
  if ($isEnum(v)) {
    if (v.__enum === "calcit.core/EdnValue") {
      switch (v.tag) {
        case "nil": return "nil";
        case "bool": return String(v.fields[0]);
        case "number": return $formatNumber(v.fields[0]);
        case "string": return "|" + v.fields[0];
        case "symbol": return "'" + v.fields[0];
        case "tag": return ":" + v.fields[0];
        case "list": return ["[]", ...v.fields[0].map($toCirruEdnTree)];
        case "set": return ['#{}', ...Array.from(v.fields[0], $toCirruEdnTree).sort((a, b) => JSON.stringify(a).localeCompare(JSON.stringify(b)))];
        case "map": return $toCirruEdnTree(v.fields[0]);
      }
    }
    if (v.__enum === "AnonymousEnum") {
      const headTag = v.tagVal !== undefined
        ? (typeof v.tagVal === "symbol"
          ? "'" + (Symbol.keyFor(v.tagVal) ?? String(v.tagVal)).replace(/^:/, "")
          : $toCirruEdnTree(v.tagVal))
        : "'" + v.tag;
      return ["::", headTag, ...v.fields.map($toCirruEdnTree)];
    }
    const short = v.__enum.includes("/") ? v.__enum.slice(v.__enum.lastIndexOf("/") + 1) : v.__enum;
    return ["%::", "'" + short, "'" + v.tag, ...v.fields.map($toCirruEdnTree)];
  }
  return "|" + String(v);
}

function $cirruEdnLeaf(text) {
  if (
    text !== ""
    && text !== "$"
    && !text.startsWith(";")
    && !text.startsWith(",")
    && /^[A-Za-z0-9$\-:<>\[\]{}*=+.,\\/!?~_@#&%^|;']+$/.test(text)
  ) {
    return text;
  }
  let out = "\"";
  for (const ch of text) {
    if (ch === "\n") out += "\\n";
    else if (ch === "\t") out += "\\t";
    else if (ch === "\r") out += "\\r";
    else if (ch === "\"") out += "\\\"";
    else if (ch === "\\") out += "\\\\";
    else out += ch;
  }
  return out + "\"";
}

function $cirruEdnInline(xs) {
  return `(${xs.map((x) => (typeof x === "string" ? $cirruEdnLeaf(x) : $cirruEdnInline(x))).join(" ")})`;
}

function $cirruEdnKind(node) {
  if (typeof node === "string" || node.length === 0) return "leaf";
  if (node.length <= 8 && node.every((x) => typeof x === "string" && x.length <= 16)) return "simple";
  if (node.every((x) => Array.isArray(x))) return "boxed";
  return "expr";
}

function $writeCirruEdnTree(xs, insistHead, useInline, baseLevel, tailFolds) {
  let previousKind = "nil";
  let level = baseLevel;
  let result = "";
  const pad = (n) => "  ".repeat(n);
  for (let index = 0; index < xs.length; index++) {
    const cursor = xs[index];
    const kind = $cirruEdnKind(cursor);
    const nextLevel = level + 1;
    const childInsistHead = previousKind === "boxed" || previousKind === "expr" || index > 1;
    const atTail = index !== 0 && tailFolds < 2 && previousKind === "leaf" && index === xs.length - 1;
    let child;
    if (typeof cursor === "string") {
      child = $cirruEdnLeaf(cursor);
    } else if (atTail) {
      if (cursor.length === 0) child = "$";
      else {
        const content = $writeCirruEdnTree(cursor, false, useInline, level, tailFolds + 1);
        child = content.startsWith("\n") ? `$${content}` : `$ ${content}`;
      }
    } else if (index === 0 && insistHead) {
      child = $cirruEdnInline(cursor);
    } else if (kind === "leaf") {
      child = index === 0 ? `\n${pad(level)}()` : "()";
    } else if (kind === "simple") {
      if (previousKind === "leaf") child = $cirruEdnInline(cursor);
      else if (useInline && previousKind === "simple") child = ` ${$cirruEdnInline(cursor)}`;
      else child = `\n${pad(nextLevel)}${$writeCirruEdnTree(cursor, childInsistHead, useInline, nextLevel, 0)}`;
    } else if (kind === "expr") {
      const content = $writeCirruEdnTree(cursor, childInsistHead, useInline, nextLevel, 0);
      child = content.startsWith("\n") ? content : `\n${pad(nextLevel)}${content}`;
    } else {
      const content = $writeCirruEdnTree(cursor, childInsistHead, useInline, nextLevel, 0);
      if (childInsistHead) child = `\n${pad(nextLevel)}${content}`;
      else if (previousKind === "nil" || previousKind === "leaf" || previousKind === "simple") child = content;
      else child = `\n${pad(nextLevel)}${content}`;
    }
    const bended = kind === "leaf" && (previousKind === "boxed" || previousKind === "expr");
    if (atTail || (previousKind === "leaf" && (kind === "leaf" || kind === "simple")) || (previousKind === "simple" && kind === "leaf")) {
      result += ` ${child}`;
    } else if (bended) {
      result += `\n${pad(nextLevel)}, ${child}`;
    } else {
      result += child;
    }
    if (kind === "simple") {
      if (index === 0 && insistHead) previousKind = "simple";
      else if (useInline && (previousKind === "leaf" || previousKind === "simple")) previousKind = "simple";
      else previousKind = "expr";
    } else {
      previousKind = kind;
    }
    if (bended) level += 1;
  }
  return result;
}

function $formatCirruEdn(data, useInline = true) {
  if (typeof useInline !== "boolean") throw new Error("format-cirru-edn requires a boolean inline option");
  const node = $toCirruEdnTree(data);
  if (typeof node === "string") {
    return `\ndo ${$cirruEdnLeaf(node)}\n`;
  }
  return `\n${$writeCirruEdnTree(node, true, useInline, 0, 0)}\n`;
}

function $ednFormatExpr(v) {
  if (!$isEnum(v) || v.__enum !== "calcit.core/EdnValue") return $cirruEdnLeaf($toCirruEdnTree(v));
  switch (v.tag) {
    case "nil": return "nil";
    case "bool": return v.fields[0] ? "true" : "false";
    case "number": return JSON.stringify(v.fields[0]);
    case "string": return $cirruEdnLeaf("|" + v.fields[0]);
    case "tag": return $cirruEdnLeaf(":" + v.fields[0]);
    case "symbol": return $cirruEdnLeaf("'" + v.fields[0]);
    case "list": {
      const xs = v.fields[0];
      return xs.length === 0 ? "([])" : `([] ${xs.map($ednFormatExpr).join(" ")})`;
    }
    case "set": {
      const xs = Array.from(v.fields[0]);
      return xs.length === 0 ? "(#{})" : `(#{} ${xs.map($ednFormatExpr).join(" ")})`;
    }
    case "map": {
      const entries = Array.from(v.fields[0].entries());
      return entries.length === 0
        ? "({})"
        : `({} ${entries.map(([k, val]) => `(${$ednFormatExpr(k)} ${$ednFormatExpr(val)})`).join(" ")})`;
    }
    default:
      return "nil";
  }
}

function $ednFormatValue(val) {
  if ($isEnum(val) && val.__enum === "calcit.core/EdnValue") {
    switch (val.tag) {
      case "nil": return "do nil";
      case "bool": return val.fields[0] ? "do true" : "do false";
      case "number": return "do " + JSON.stringify(val.fields[0]);
      case "string": return "do " + $cirruEdnLeaf("|" + val.fields[0]);
      case "tag": return "do " + $cirruEdnLeaf(":" + val.fields[0]);
      case "symbol": return "do " + $cirruEdnLeaf("'" + val.fields[0]);
      case "list": {
        const xs = val.fields[0];
        return xs.length === 0 ? "[]" : `[] ${xs.map($ednFormatExpr).join(" ")}`;
      }
      case "set": {
        const xs = Array.from(val.fields[0]);
        return xs.length === 0 ? '#{}' : `#{} ${xs.map($ednFormatExpr).join(" ")}`;
      }
      case "map": {
        const entries = Array.from(val.fields[0].entries());
        return entries.length === 0
          ? "{}"
          : `{} ${entries.map(([k, v]) => `(${$ednFormatExpr(k)} ${$ednFormatExpr(v)})`).join(" ")}`;
      }
    }
  }
  return $formatCirruEdn(val, true);
}

const $CIRRU_DOLLAR_TOK = Object.freeze({ __cirruSyntax: "$" });
const $CIRRU_COMMA_TOK = Object.freeze({ __cirruSyntax: "," });

function $lexCirruCode(rawCode) {
  const code = rawCode.replace(/\r\n/g, "\n");
  const acc = [];
  let state = "indent";
  let buf = "";
  const emitToken = (s) => {
    if (s === "$") acc.push({ k: "leaf", v: $CIRRU_DOLLAR_TOK });
    else if (s === ",") acc.push({ k: "leaf", v: $CIRRU_COMMA_TOK });
    else acc.push({ k: "leaf", v: s });
  };
  const checkIndent = (len) => {
    if (len % 2 !== 0) throw new Error(`Invalid indentation: ${len}`);
    return { k: "indent", n: len >> 1 };
  };
  for (let i = 0; i < code.length; i++) {
    const c = code[i];
    if (state === "space") {
      if (c === " ") {
        buf = "";
      } else if (c === "\n") {
        state = "indent";
        buf = "";
      } else if (c === "(") {
        acc.push({ k: "open" });
        buf = "";
      } else if (c === ")") {
        acc.push({ k: "close" });
        buf = "";
      } else if (c === "\"") {
        state = "str";
        buf = "";
      } else {
        state = "token";
        buf = c;
      }
    } else if (state === "token") {
      if (c === " ") {
        emitToken(buf);
        state = "space";
        buf = "";
      } else if (c === "\"") {
        emitToken(buf);
        state = "str";
        buf = "";
      } else if (c === "\n") {
        emitToken(buf);
        state = "indent";
        buf = "";
      } else if (c === "(") {
        emitToken(buf);
        acc.push({ k: "open" });
        state = "space";
        buf = "";
      } else if (c === ")") {
        emitToken(buf);
        acc.push({ k: "close" });
        state = "space";
        buf = "";
      } else {
        buf += c;
      }
    } else if (state === "str") {
      if (c === "\"") {
        acc.push({ k: "leaf", v: buf });
        state = "space";
        buf = "";
      } else if (c === "\\") {
        state = "escape";
      } else if (c === "\n") {
        throw new Error("Unexpected newline in string literal");
      } else {
        buf += c;
      }
    } else if (state === "escape") {
      if (c === "\"") buf += "\"";
      else if (c === "'") buf += "'";
      else if (c === "t") buf += "\t";
      else if (c === "n") buf += "\n";
      else if (c === "r") buf += "\r";
      else if (c === "\\") buf += "\\";
      else if (c === "u") throw new Error("Unicode escape sequences (\\u) are not supported");
      else throw new Error(`Invalid escape sequence: \\${c}`);
      state = "str";
    } else {
      if (c === " ") {
        buf += c;
      } else if (c === "\n") {
        buf = "";
      } else if (c === "\"") {
        acc.push(checkIndent(buf.length));
        state = "str";
        buf = "";
      } else if (c === "(") {
        acc.push(checkIndent(buf.length));
        acc.push({ k: "open" });
        state = "space";
        buf = "";
      } else if (c === ")") {
        throw new Error("Unexpected closing `)` at line start");
      } else {
        acc.push(checkIndent(buf.length));
        state = "token";
        buf = c;
      }
    }
  }
  if (state === "token") emitToken(buf);
  else if (state === "escape") throw new Error("Incomplete escape sequence");
  else if (state === "str") throw new Error("Unclosed string literal");
  return acc;
}

function $resolveCirruIndentations(tokens) {
  if (tokens.length === 0) return [];
  const acc = [];
  let level = 0;
  for (const tok of tokens) {
    if (tok.k === "indent") {
      if (tok.n > level) {
        for (let d = 0; d < tok.n - level; d++) acc.push({ k: "open" });
      } else if (tok.n < level) {
        for (let d = 0; d < level - tok.n; d++) acc.push({ k: "close" });
        acc.push({ k: "close" });
        acc.push({ k: "open" });
      } else if (acc.length > 0) {
        acc.push({ k: "close" });
        acc.push({ k: "open" });
      }
      level = tok.n;
    } else {
      acc.push(tok);
    }
  }
  if (acc.length === 0) return [];
  const out = [{ k: "open" }, ...acc];
  for (let d = 0; d < level; d++) out.push({ k: "close" });
  out.push({ k: "close" });
  return out;
}

function $buildCirruExprs(tokens) {
  const acc = [];
  let idx = 0;
  while (idx < tokens.length) {
    const ck = tokens[idx++];
    if (ck.k === "open") {
      let pointer = [];
      const stack = [];
      while (true) {
        if (idx >= tokens.length) throw new Error("Unexpected EOF in Cirru");
        const c = tokens[idx++];
        if (c.k === "close") {
          if (stack.length === 0) {
            acc.push(pointer);
            break;
          }
          const prev = pointer;
          pointer = stack.pop();
          pointer.push(prev);
        } else if (c.k === "open") {
          stack.push(pointer);
          pointer = [];
        } else if (c.k === "leaf") {
          pointer.push(c.v);
        } else {
          throw new Error("Unexpected indent token in Cirru");
        }
      }
    } else if (ck.k === "close") {
      throw new Error("Unexpected closing `)` in Cirru");
    } else {
      throw new Error("Unexpected top-level token in Cirru");
    }
  }
  return acc;
}

function $resolveCirruDollar(xs) {
  for (const x of xs) {
    if (Array.isArray(x)) $resolveCirruDollar(x);
  }
  while (true) {
    let dollarPos = -1;
    for (let i = xs.length - 1; i >= 0; i--) {
      if (xs[i] === $CIRRU_DOLLAR_TOK) {
        dollarPos = i;
        break;
      }
    }
    if (dollarPos < 0) break;
    const tail = xs.splice(dollarPos + 1);
    xs.length = dollarPos;
    xs.push(tail);
  }
}

function $resolveCirruComma(xs) {
  while (true) {
    let commaPos = -1;
    for (let i = 0; i < xs.length; i++) {
      if (Array.isArray(xs[i]) && xs[i].length > 0 && xs[i][0] === $CIRRU_COMMA_TOK) {
        commaPos = i;
        break;
      }
    }
    if (commaPos < 0) break;
    const sub = xs[commaPos].slice(1);
    xs.splice(commaPos, 1, ...sub);
  }
  for (let i = xs.length - 1; i >= 0; i--) {
    if (xs[i] === $CIRRU_COMMA_TOK) xs.splice(i, 1);
  }
  for (const x of xs) {
    if (Array.isArray(x)) $resolveCirruComma(x);
  }
}

function $parseCirruListRaw(raw) {
  if (typeof raw !== "string") throw new TypeError(`parse-cirru expected a String, got ${$toStr(raw)}`);
  const lexed = $lexCirruCode(raw);
  const resolved = $resolveCirruIndentations(lexed);
  const tree = $buildCirruExprs(resolved);
  $resolveCirruDollar(tree);
  $resolveCirruComma(tree);
  return tree;
}

function $tryParseCirruList(s) {
  if (typeof s !== "string") return $err(`&try-parse-cirru-list expected a String, got ${$toStr(s)}`);
  try {
    return $ok($parseCirruListRaw(s));
  } catch (err) {
    return $err(`parse-cirru-list failed:\n${err instanceof Error ? err.message : String(err)}`);
  }
}

function $parseCirruList(s) {
  const res = $tryParseCirruList(s);
  if (res.tag === "ok") return res.fields[0];
  throw new Error(res.fields[0]);
}

function $tryParseCirru(s) {
  if (typeof s !== "string") return $err(`&try-parse-cirru expected a String, got ${$toStr(s)}`);
  try {
    return $ok($cirruQuote($parseCirruListRaw(s)));
  } catch (err) {
    return $err(`parse-cirru failed:\n${err instanceof Error ? err.message : String(err)}`);
  }
}

function $parseCirru(s) {
  const res = $tryParseCirru(s);
  if (res.tag === "ok") return res.fields[0];
  throw new Error(res.fields[0]);
}

function $calcitDataToCirru(x, opName) {
  if ($isCirruQuote(x)) return $cloneCirruNode(x.node);
  if (x === null) return "nil";
  if (x === undefined) return "&unit";
  if (typeof x === "boolean" || typeof x === "number") return String(x);
  if (typeof x === "string") return x;
  if (Array.isArray(x)) return x.map((child) => $calcitDataToCirru(child, opName));
  throw new Error(`${opName} failed: unknown data for cirru: ${$toStr(x)}`);
}

function $formatCirru(rawTree, useInline = false) {
  if (typeof useInline !== "boolean") throw new TypeError("format-cirru requires a boolean inline option");
  const tree = $calcitDataToCirru(rawTree, "format-cirru");
  if (!Array.isArray(tree)) throw new TypeError(`format-cirru expected a list for Cirru formatting, but received: ${$toStr(tree)}`);
  for (const line of tree) {
    if (!Array.isArray(line)) throw new Error("format-cirru failed: expected an exprs at top level");
  }
  if (tree.length === 0) return "";
  const rendered = tree.map((line) => {
    if (line.length === 0) return "";
    return $writeCirruEdnTree(line, true, useInline, 0, 0);
  });
  return `\n${rendered.join("\n\n")}\n`;
}

function $formatCirruOneLiner(rawExpr) {
  if (!Array.isArray(rawExpr)) {
    throw new TypeError(`format-cirru-one-liner expected a list for Cirru formatting, but received: ${$toStr(rawExpr)}`);
  }
  const expr = $calcitDataToCirru(rawExpr, "format-cirru-one-liner");
  if (expr.length === 0) return "";
  if (expr.length >= 2 && Array.isArray(expr[expr.length - 1])) {
    const tail = expr[expr.length - 1];
    const prefix = expr
      .slice(0, -1)
      .map((item) => (typeof item === "string" ? $cirruEdnLeaf(item) : $cirruEdnInline(item)))
      .join(" ");
    return tail.length === 0 ? `${prefix} $` : `${prefix} $ ${$formatCirruOneLiner(tail)}`;
  }
  return expr.map((item) => (typeof item === "string" ? $cirruEdnLeaf(item) : $cirruEdnInline(item))).join(" ");
}

function $cloneCirruNode(node) {
  return Array.isArray(node) ? node.map($cloneCirruNode) : node;
}

function $cirruType(q) {
  if (!$isCirruQuote(q)) throw new TypeError(`&cirru-type expected a CirruQuote, got ${$toStr(q)}`);
  return Array.isArray(q.node) ? Symbol.for(":list") : Symbol.for(":leaf");
}

function $cirruNth(q, idx) {
  if (!$isCirruQuote(q) || !Array.isArray(q.node)) {
    throw new TypeError(`&cirru-nth expected a list CirruQuote, got ${$toStr(q)}`);
  }
  if (!Number.isInteger(idx) || idx < 0 || idx >= q.node.length) {
    throw new RangeError(`&cirru-nth index ${idx} out of bounds for length ${q.node.length}`);
  }
  return $cirruQuote(q.node[idx]);
}

function $cirruQuoteToListStrict(q) {
  if (!$isCirruQuote(q)) throw new TypeError(`&cirru-quote:to-list requires a Cirru quote, got ${$toStr(q)}`);
  if (!Array.isArray(q.node)) {
    throw new TypeError(`&cirru-quote:to-list requires a list root, but received the leaf \`${q.node}\``);
  }
  return $cloneCirruNode(q.node);
}

function $cirruQuoteLeafTextStrict(q) {
  if (!$isCirruQuote(q)) throw new TypeError(`&cirru-quote:leaf-text requires a Cirru quote, got ${$toStr(q)}`);
  if (typeof q.node !== "string") {
    throw new TypeError("&cirru-quote:leaf-text requires a leaf root, but received a list");
  }
  return q.node;
}

function $cirruQuoteToListOpt(q) {
  if (!$isCirruQuote(q)) throw new TypeError(`cirru-quote:to-list requires a CirruQuote, got ${$toStr(q)}`);
  return Array.isArray(q.node) ? $some($cloneCirruNode(q.node)) : $none;
}

function $cirruQuoteLeafTextOpt(q) {
  if (!$isCirruQuote(q)) throw new TypeError(`cirru-quote:leaf-text requires a CirruQuote, got ${$toStr(q)}`);
  return typeof q.node === "string" ? $some(q.node) : $none;
}

function $cirruQuoteIsList(q) {
  if (!$isCirruQuote(q)) throw new TypeError(`cirru-quote:list? requires a CirruQuote, got ${$toStr(q)}`);
  return Array.isArray(q.node);
}

function $cirruQuoteIsLeaf(q) {
  if (!$isCirruQuote(q)) throw new TypeError(`cirru-quote:leaf? requires a CirruQuote, got ${$toStr(q)}`);
  return typeof q.node === "string";
}

function $ffiResponse(handle) {
  return Object.freeze({ __struct: "calcit.core/FfiResponse", handle });
}

function $ffiResponseResolve(resp, _val) {
  if (!resp || resp.__struct !== "calcit.core/FfiResponse") {
    throw new TypeError(`ffi-response:resolve expected FfiResponse, got ${$toStr(resp)}`);
  }
  throw new Error("ffi-response:resolve requires an active FFI response capability (&ffi-response-resolve is unavailable on empty handle)");
}

function $ffiResponseReject(resp, _err) {
  if (!resp || resp.__struct !== "calcit.core/FfiResponse") {
    throw new TypeError(`ffi-response:reject expected FfiResponse, got ${$toStr(resp)}`);
  }
  throw new Error("ffi-response:reject requires an active FFI response capability (&ffi-response-reject is unavailable on empty handle)");
}

function $ffiTask(handle) {
  return Object.freeze({ __struct: "calcit.core/FfiTask", handle });
}

function $ffiTaskCancel(task) {
  if (!task || task.__struct !== "calcit.core/FfiTask") {
    throw new TypeError(`ffi-task:cancel expected FfiTask, got ${$toStr(task)}`);
  }
  throw new Error("ffi-task:cancel requires an active FFI task capability (&ffi-task-cancel is unavailable on empty handle)");
}

function $ffiTaskCancelWith(task, _reason) {
  if (!task || task.__struct !== "calcit.core/FfiTask") {
    throw new TypeError(`ffi-task:cancel-with expected FfiTask, got ${$toStr(task)}`);
  }
  throw new Error("ffi-task:cancel-with requires an active FFI task capability (&ffi-task-cancel is unavailable on empty handle)");
}

const $compatToTag = (s) => Symbol.for(":" + $turnStr(s));
const $compatNewTag = (s) => (typeof s === "symbol" ? s : Symbol.for(":" + $turnStr(s).replace(/^:/, "")));
const $compatInitTags = (names) => Object.fromEntries(Array.from(names ?? [], (n) => [String(n), Symbol.for(":" + String(n).replace(/^:/, ""))]));
const $compatToSymbol = (s) => $sym($turnStr(s));
const $compatOptionNoneQ = (v) => Boolean(v && v.__enum === "calcit.core/Option" && v.tag === "none");
const $compatOptionSomeQ = (v) => Boolean(v && v.__enum === "calcit.core/Option" && v.tag === "some");
const $compatResultOkQ = (v) => Boolean(v && v.__enum === "calcit.core/Result" && v.tag === "ok");
const $compatResultErrQ = (v) => Boolean(v && v.__enum === "calcit.core/Result" && v.tag === "err");
const $compatNilToOption = (v) => (v === null || v === undefined ? $none : $some(v));
const $compatListToArray = (xs) => (Array.isArray(xs) ? [...xs] : typeof xs?.toArray === "function" ? xs.toArray() : Array.from(xs ?? []));
const $compatArrayToList = (xs) => (Array.isArray(xs) ? [...xs] : Array.from(xs ?? []));
const $compatList = (...xs) => xs;
const $compatMap = (...kvs) => {
  if (kvs.length % 2 !== 0) throw new Error("&{} expected even number of arguments");
  return $mapAssoc(new Map(), ...kvs);
};
const $compatConcat = (...lists) => lists.flatMap((xs) => (Array.isArray(xs) ? xs : Array.from(xs ?? [])));
function $compatEnumConstruct(enumDef, rawTag, ...payloads) {
  const t = typeof rawTag === "symbol" ? (Symbol.keyFor(rawTag) ?? String(rawTag)).replace(/^:/, "") : String(rawTag).replace(/^:/, "");
  if (enumDef?.name === "calcit.core/Option") return t === "none" ? $none : $some(payloads[0]);
  if (enumDef?.name === "calcit.core/Result") return t === "ok" ? $ok(payloads[0]) : $err(payloads[0]);
  const inst = $makeEnum(enumDef?.name ?? "AnonymousEnum", t, payloads);
  if (enumDef) inst.__enumDef = enumDef;
  return Object.freeze(inst);
}
function $compatCalcitEnumValue(rawTag, fields = [], enumDef = null) {
  const tagVal = typeof rawTag === "string"
    ? (rawTag.startsWith(":") ? Symbol.for(rawTag) : (enumDef ? Symbol.for(":" + rawTag) : rawTag))
    : rawTag;
  const t = typeof tagVal === "symbol" ? (Symbol.keyFor(tagVal) ?? String(tagVal)).replace(/^:/, "") : $toStr(tagVal);
  const arr = Array.isArray(fields) ? fields : Array.from(fields ?? []);
  if (enumDef?.name === "calcit.core/Option") return t === "none" ? $none : $some(arr[0]);
  if (enumDef?.name === "calcit.core/Result") return t === "ok" ? $ok(arr[0]) : $err(arr[0]);
  const inst = $makeEnum(enumDef?.name ?? "AnonymousEnum", t, arr);
  if (enumDef) inst.__enumDef = enumDef;
  inst.tagVal = tagVal;
  return Object.freeze(inst);
}
function $debugInspect(v) {
  if (v === null) return { kind: "nil", display: "nil" };
  if (v === undefined) return { kind: "unit", display: "&unit" };
  if ($isEnum(v)) {
    return { kind: "enum", type: v.__enum, tag: v.tag, arity: $enumArity(v), fields: $enumFields(v), display: $display(v) };
  }
  if ($isStruct(v)) {
    const fields = {};
    for (const k of Object.keys(v)) {
      if (k !== "__struct") fields[k] = v[k];
    }
    return { kind: "struct", type: v.__struct, fields, display: $display(v) };
  }
  if (v instanceof Uint8Array || v instanceof Int32Array || v instanceof Float64Array) {
    return { kind: v.constructor.name, length: v.length, display: $display(v) };
  }
  return { kind: $typeLabel(v), display: $display(v) };
}
globalThis[Symbol.for("calcit.typed_ir.inspect")] = $debugInspect;
