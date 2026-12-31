import pkg from "./package.json" with { type: "json" };

export const calcit_version = pkg.version;
export const calcit_package_json = pkg;

import { parse, ICirruNode } from "@cirru/parser.ts";
import { writeCirruCode } from "@cirru/writer.ts";

import { CalcitValue } from "./js-primes.mjs";
import {
  CalcitSymbol,
  CalcitTag,
  CalcitFn,
  CalcitRecur,
  castTag,
  newTag,
  refsRegistry,
  toString,
  format_calcit_number,
  getStringName,
  compareTagNames,
  _$n__$e_,
  hashFunction,
  isMethodValue,
} from "./calcit-data.mjs";
import { typeBoundsIdentity } from "./js-type-form.mjs";

import { CalcitRef, ref } from "./js-ref.mjs";
import { CalcitStructValue, assertFieldValue } from "./js-struct-value.mjs";
import { CalcitImpl } from "./js-impl.mjs";
import { CalcitStructDef } from "./js-struct-def.mjs";
import { CalcitEnumDef } from "./js-enum-def.mjs";
import { CalcitUnionDef } from "./js-union-def.mjs";
import { CalcitTrait } from "./js-trait.mjs";
import { CalcitAnyBox } from "./js-any-box.mjs";
import { CalcitDynTrait } from "./js-dyn-trait.mjs";

export * from "./calcit-data.mjs";
export * from "./js-any-box.mjs";
export * from "./js-struct-value.mjs";
export * from "./js-impl.mjs";
export * from "./js-struct-def.mjs";
export * from "./js-enum-def.mjs";
export * from "./js-map.mjs";
export * from "./js-list.mjs";
export * from "./js-set.mjs";
export * from "./js-primes.mjs";
export * from "./js-enum-value.mjs";
export { CalcitTrait } from "./js-trait.mjs";
export { CalcitDynTrait } from "./js-dyn-trait.mjs";
export * from "./custom-formatter.mjs";
export * from "./js-cirru.mjs";
export * from "./js-arity-helpers.mjs";
export * from "./js-tag-helpers.mjs";
export * from "./js-buf-list.mjs";
export { _$n_compare } from "./js-primes.mjs";

import { CalcitList, CalcitSliceList, foldl } from "./js-list.mjs";
import { CalcitBufList } from "./js-buf-list.mjs";
import { CalcitMap, CalcitSliceMap } from "./js-map.mjs";
import { CalcitSet } from "./js-set.mjs";
import { CalcitEnumValue } from "./js-enum-value.mjs";
import { option_none, option_some } from "./js-option-value.mjs";
import { core_enum_value } from "./js-core-enum-value.mjs";
import { to_calcit_data, extract_cirru_edn, extract_cirru_edn_for_typed, extract_edn_value, CalcitCirruQuote } from "./js-cirru.mjs";
import { TypedEdnMapView, TypedEdnSetView } from "./typed-edn.mjs";
import { FingerVec } from "@calcit/finger-vec";

let inNodeJs = typeof process !== "undefined" && process?.release?.name === "node";

export let type_of = (x: any): CalcitTag => {
  if (typeof x === "string") {
    return newTag("string");
  }
  if (typeof x === "number") {
    return newTag("number");
  }
  if (x instanceof CalcitTag) {
    return newTag("tag");
  }
  if (x instanceof CalcitList || x instanceof CalcitSliceList) {
    return newTag("list");
  }
  if (x instanceof CalcitMap || x instanceof CalcitSliceMap) {
    return newTag("map");
  }
  if (x === null) {
    return newTag("nil");
  }
  if (x === undefined) return newTag("unit");
  if (x instanceof CalcitRef) {
    return newTag("ref");
  }
  if (x instanceof CalcitEnumValue) {
    return newTag("enum");
  }
  if (x instanceof CalcitSymbol) {
    return newTag("symbol");
  }
  if (x instanceof CalcitSet) {
    return newTag("set");
  }
  if (x instanceof CalcitStructValue) {
    return newTag("struct");
  }
  if (x instanceof CalcitImpl) {
    return newTag("impl");
  }
  if (x instanceof CalcitStructDef) {
    return newTag("struct-def");
  }
  if (x instanceof CalcitEnumDef) {
    return newTag("enum-def");
  }
  if (x instanceof CalcitUnionDef) {
    return newTag("union-def");
  }
  if (x instanceof CalcitTrait) {
    return newTag("trait");
  }
  if (x instanceof CalcitDynTrait) {
    return newTag("dyn-trait");
  }
  if (x instanceof CalcitCirruQuote) {
    return newTag("cirru-quote");
  }
  if (x instanceof CalcitAnyBox) {
    return newTag("any-box");
  }
  if (x instanceof Uint8Array) {
    return newTag("buffer");
  }
  if (x instanceof CalcitBufList) {
    return newTag("buf-list");
  }
  if (x === true || x === false) {
    return newTag("bool");
  }
  if (typeof x === "function") {
    if (isMethodValue(x)) return newTag("method");
    if (x.isMacro) {
      // this is faked...
      return newTag("macro");
    }
    return newTag("fn");
  }
  if (typeof x === "object") {
    return newTag("js-object");
  }
  throw new Error(`Unknown data ${x}`);
};

// The intrinsic getter reads typed-array slots across realms, ignoring a forged Symbol.toStringTag.
const typedArrayTag = Object.getOwnPropertyDescriptor(Object.getPrototypeOf(Uint8Array.prototype), Symbol.toStringTag)!.get!;

/** Match plain Uint8Array, Node Buffer, and cross-realm Uint8Array views without trusting Symbol.toStringTag. */
const isUint8ArrayView = (value: unknown): value is Uint8Array =>
  ArrayBuffer.isView(value) && typedArrayTag.call(value) === "Uint8Array";

/** Copy Node Buffer subclasses, cross-realm Uint8Arrays, and sliced views into an owned local Uint8Array. */
const isolateCalcitBuffer = (input: Uint8Array): Uint8Array =>
  Object.getPrototypeOf(input) === Uint8Array.prototype
  && input.byteOffset === 0
  && input.byteLength === input.buffer.byteLength
    ? input
    : new Uint8Array(input);

// Members every function has, so they never show that a callable is a host rather than a Calcit function.
const functionIntrinsicMembers = new Set(["name", "length", "prototype", "arguments", "caller"]);

/** Find the member on the callable itself or a prototype other than Function.prototype/Object.prototype, without reading it. */
const hasHostOwnedMember = (value: Function, member: string): boolean => {
  if (functionIntrinsicMembers.has(member)) return false;
  for (let holder: object | null = value; holder != null; holder = Reflect.getPrototypeOf(holder)) {
    if (Object.prototype.hasOwnProperty.call(holder, member)) return holder !== Function.prototype && holder !== Object.prototype;
  }
  return false;
};

type JsCastFailure = { readonly detail: string; readonly cause?: unknown };

/** Shared runtime host-shape validator backing both `js_cast` and `try_js_cast` so their predicates never drift. */
const validateJsCast = (
  value: unknown,
  fields: readonly string[],
  methods: readonly string[],
): JsCastFailure | null => {
  // Calcit objects (including Buffers) are not interchangeable with external handles.
  // Keep the runtime's own value classification authoritative instead of another registry.
  let host: boolean;
  let isBufferLike = false;
  try {
    if (typeof value === "function") {
      // Calcit compiles its own functions to plain JS functions, so a callable only counts as a host
      // when a declared member exists beyond what every function carries (an SDK export or class).
      host = type_of(value).value === "fn" && [...fields, ...methods].some(member => hasHostOwnedMember(value, member));
    } else {
      isBufferLike = isUint8ArrayView(value);
      host = value !== null && typeof value === "object"
        && !isBufferLike
        && !(value instanceof CalcitRecur) && type_of(value).value === "js-object";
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
    let present: boolean;
    try {
      present = field in value;
    } catch (cause) {
      return { detail: `field ${JSON.stringify(field)} lookup failed`, cause };
    }
    if (!present) return { detail: `missing field ${JSON.stringify(field)}` };
  }
  for (const method of methods) {
    let member: unknown;
    try {
      member = Reflect.get(value, method);
    } catch (cause) {
      return { detail: `method ${JSON.stringify(method)} lookup failed`, cause };
    }
    if (typeof member !== "function") return { detail: `method ${JSON.stringify(method)} is not callable` };
  }
  return null;
};

/** Check host member shape without invoking methods or claiming their signature is verified. */
export const js_cast = (value: unknown, trait: string, fields: readonly string[], methods: readonly string[]): object => {
  const failure = validateJsCast(value, fields, methods);
  if (failure !== null) {
    const error = new TypeError(`js-cast ${trait}: ${failure.detail}`);
    Object.defineProperty(error, "cause", { value: failure.cause, configurable: true });
    throw error;
  }
  return value as object;
};

/** Non-throwing checked host narrower returning `Option :some(value)` on match and `Option :none` on mismatch. */
export const try_js_cast = (
  value: unknown,
  _trait: string,
  fields: readonly string[],
  methods: readonly string[],
): CalcitEnumValue => {
  return validateJsCast(value, fields, methods) === null ? option_some(value as CalcitValue) : option_none();
};

const list_items = (item: CalcitValue): CalcitValue[] => {
  if (item instanceof CalcitList || item instanceof CalcitSliceList) {
    return Array.from(item.items());
  }
  throw new Error(`Expected list entry, got: ${item}`);
};

const isQuotedTypeVar = (item: CalcitValue): boolean => {
  if (item instanceof CalcitSymbol) {
    return true;
  }
  if (item instanceof CalcitList || item instanceof CalcitSliceList) {
    const items = Array.from(item.items());
    return items.length === 2 && items[0] instanceof CalcitSymbol && items[0].value === "quote" && items[1] instanceof CalcitSymbol;
  }
  return false;
};

const isGenericsEntry = (entry: CalcitValue): boolean => {
  if (!(entry instanceof CalcitList || entry instanceof CalcitSliceList)) {
    return false;
  }
  const items = Array.from(entry.items());
  return items.length > 0 && items.every(isQuotedTypeVar);
};

const isWhereMapEntry = (entry: CalcitValue): boolean => {
  // where-bound can be emitted as a CalcitMap (from _$n__$M_) or as a list-of-pairs
  if (entry instanceof CalcitMap || entry instanceof CalcitSliceMap) {
    return true;
  }
  if (!(entry instanceof CalcitList || entry instanceof CalcitSliceList)) {
    return false;
  }
  const items = Array.from(entry.items());
  if (items.length < 2) {
    return false;
  }
  const head = items[0];
  if (head instanceof CalcitTag || head instanceof CalcitSymbol || typeof head === "string") {
    return false;
  }
  return items.slice(1).every((item) => {
    if (!(item instanceof CalcitList || item instanceof CalcitSliceList)) {
      return false;
    }
    const pair = Array.from(item.items());
    return pair.length === 2;
  });
};

const dataDefinitionEntries = (entries: CalcitValue[]): { fields: CalcitValue[]; generics: CalcitValue[]; whereBounds: CalcitValue } => {
  let start = 0;
  let generics: CalcitValue[] = [];
  let whereBounds: CalcitValue = null;
  if (entries[start] != null && isGenericsEntry(entries[start])) {
    const names = list_items(entries[start]).map(item => getStringName(item instanceof CalcitSymbol ? item : list_items(item)[1]));
    generics = [...new Set(names)].map(name => new CalcitSymbol(name));
    start += 1;
  }
  if (entries[start] != null && isWhereMapEntry(entries[start])) {
    whereBounds = entries[start];
    start += 1;
  }
  whereBounds = typeBoundsIdentity(whereBounds, generics.map(getStringName));
  return { fields: entries.slice(start), generics, whereBounds };
};

export let _$n_trait_$o__$o_new = function (name: CalcitValue, methods: CalcitValue, parents?: CalcitValue): CalcitTrait {
  if (arguments.length !== 2 && arguments.length !== 3) throw new Error("&trait::new expected 2 or 3 arguments");
  const items = list_items(methods);
  const methodNames: CalcitValue[] = [];
  const methodTypes: CalcitValue[] = [];
  for (let entry of items) {
    const pair = list_items(entry);
    if (pair.length !== 2) {
      throw new Error(`&trait::new expects (method type) pairs, got: ${toString(entry, true)}`);
    }
    methodNames.push(pair[0]);
    methodTypes.push(pair[1]);
  }
  const requires = parents == null ? [] : list_items(parents);
  for (const parent of requires) {
    if (!(parent instanceof CalcitTrait)) {
      throw new Error(`trait ${toString(name, false)}: each requires entry must be a trait, but received: ${toString(parent, true)}`);
    }
  }
  const traitDef = new CalcitTrait(name, methodNames, methodTypes, requires as CalcitTrait[]);
  const owners = new Map<string, CalcitTrait>();
  for (const reachable of traitDef.reachable()) {
    for (const member of reachable.methods) {
      const owner = owners.get(member.value);
      if (owner != null && owner !== reachable) {
        throw new Error(`member \`${member.value}\` is declared by both ${owner.name.toString()} and ${reachable.name.toString()}; keep it on one trait`);
      }
      owners.set(member.value, reachable);
    }
  }
  return traitDef;
};

/** Reject duplicate nominal trait origins and require impls of all traits each origin requires on the same type. */
let checkAttachedTraitImpls = (impls: (CalcitImpl | null | undefined)[], procName: string): void => {
  const seenOrigins = new Set<CalcitTrait>();
  for (const impl of impls) {
    const origin = impl?.origin;
    if (origin == null) continue;
    if (seenOrigins.has(origin)) {
      throw new Error(
        `[E_DUPLICATE_TRAIT_IMPL] ${procName}: duplicate implementation of trait ${origin.name.toString()} on the same type; a type has at most one implementation per nominal trait origin`
      );
    }
    seenOrigins.add(origin);
  }
  for (const impl of impls) {
    const origin = impl?.origin;
    if (origin == null) continue;
    for (const required of origin.reachable()) {
      if (required === origin) continue;
      if (!impls.some((candidate) => candidate?.origin === required)) {
        throw new Error(
          `[E_IMPL_MISSING_REQUIRED_TRAIT] ${procName}: an impl of trait ${origin.name.toString()} requires an impl of trait ${required.name.toString()} on the same type; attach one before or with it`
        );
      }
    }
  }
};

export let _$n_assert_traits = function (value: CalcitValue, traitDef: CalcitValue): CalcitValue {
  if (arguments.length !== 2) throw new Error("&assert-traits expected 2 arguments");
  if (!(traitDef instanceof CalcitTrait)) {
    throw new Error(`&assert-traits expected a trait definition, but received: ${toString(traitDef, true)}`);
  }
  if (value instanceof CalcitDynTrait) {
    if (!value.traitDef.reachable().includes(traitDef)) {
      throw new Error(`assert-traits failed: ${value.toString()} does not satisfy required trait ${traitDef.toString()}`);
    }
    return value;
  }
  // Resolve the requested origin from builtin + attached impls. Ordinary
  // method tables may already belong to a later generated core; instance-only
  // lookup would also miss builtin record/tuple traits.
  const pair = lookup_impls(value, traitDef);
  if (pair == null) {
    throw new Error(`&assert-traits cannot resolve impls for: ${toString(value, true)}`);
  }
  const impls = pair[0];
  const reverse = value instanceof CalcitStructValue || value instanceof CalcitEnumValue;
  const ordered = reverse ? [...impls].reverse() : impls;
  const selected = ordered.find((impl) => impl != null && impl.origin === traitDef);
  if (selected == null) {
    const available = impls
      .filter((impl) => impl?.origin != null)
      .map((impl) => impl.origin!.name.toString())
      .join(" ");
    throw new Error(
      `assert-traits failed: ${toString(value, true)} does not nominally implement ${traitDef.toString()}. Available trait impls: ${
        available || "(none)"
      }`
    );
  }
  const missing = traitDef.methods.filter((method) => selected.getOrNil(method) == null);
  if (missing.length > 0) {
    throw new Error(
      `assert-traits failed: impl ${selected.name.toString()} for trait ${traitDef.name.toString()} is incomplete. Missing: ${missing.join(
        " "
      )}`
    );
  }
  const unmet = traitDef.reachable().find((required) =>
    required !== traitDef && !lookup_impls(value, required)?.[0].some((impl) => impl?.origin === required));
  if (unmet != null) {
    throw new Error(
      `assert-traits failed: ${toString(value, true)} implements ${traitDef.name.toString()} but not its required trait ${unmet.name.toString()}`
    );
  }
  return value;
};

export let defstruct = (name: CalcitValue, ...entries: CalcitValue[]): CalcitStructDef => {
  const structName = castTag(name);
  const fields: Array<{ tag: CalcitTag; type: CalcitValue; default: CalcitValue }> = [];
  const { fields: fieldEntries, generics, whereBounds } = dataDefinitionEntries(entries);

  for (let entry of fieldEntries) {
    const items = list_items(entry);
    if (items.length !== 2 && items.length !== 3) {
      throw new Error(`defstruct expects (field type) or (field type default) entries, got: ${toString(entry, true)}`);
    }
    const fieldTag = castTag(items[0]);
    const fieldType = items[1];
    fields.push({ tag: fieldTag, type: fieldType, default: items.length === 3 ? items[2] : null });
  }

  fields.sort((a, b) => compareTagNames(a.tag, b.tag));
  for (let i = 1; i < fields.length; i++) {
    if (fields[i - 1].tag.value === fields[i].tag.value) {
      throw new Error(`defstruct duplicated field: ${fields[i].tag.toString()}`);
    }
  }

  const fieldTags = fields.map((entry) => entry.tag);
  const fieldTypes = fields.map((entry) => entry.type);
  const fieldDefaults = fields.some((entry) => entry.default != null) ? fields.map((entry) => entry.default) : [];
  return new CalcitStructDef(structName, fieldTags, fieldTypes, [], null, null, generics, whereBounds, fieldDefaults);
};

export let defenum = (name: CalcitValue, ...variants: CalcitValue[]): CalcitEnumDef => {
  const enumName = castTag(name);
  const entries: Array<{ tag: CalcitTag; payload: CalcitSliceList }> = [];
  const { fields: variantEntries } = dataDefinitionEntries(variants);

  for (let variant of variantEntries) {
    const items = list_items(variant);
    if (items.length === 0) {
      throw new Error("defenum expects variant tag and payload types, got empty list");
    }
    const tag = castTag(items[0]);
    const payload = new CalcitSliceList(items.slice(1));
    entries.push({ tag, payload });
  }

  entries.sort((a, b) => compareTagNames(a.tag, b.tag));
  for (let i = 1; i < entries.length; i++) {
    if (entries[i - 1].tag.value === entries[i].tag.value) {
      throw new Error(`defenum duplicated variant: ${entries[i].tag.toString()}`);
    }
  }

  const tags = entries.map((entry) => entry.tag);
  const values = entries.map((entry) => entry.payload);
  const prototype = new CalcitStructValue(enumName, tags, values, null);
  return new CalcitEnumDef(prototype);
};

export let _$n_impl_$o__$o_new = (name: CalcitValue, ...pairs: CalcitValue[]): CalcitImpl => {
  if (name === undefined) throw new Error("&impl::new expected arguments");
  const origin = name instanceof CalcitTrait ? name : null;
  const implName = origin ? origin.name : castTag(name);
  const entries: Array<{ tag: CalcitTag; value: CalcitValue }> = [];
  let sourcePairs = pairs;
  if (pairs.length === 1 && pairs[0] instanceof CalcitImpl) {
    const sourceImpl = pairs[0];
    sourcePairs = sourceImpl.fields.map(
      (field, idx) => new CalcitEnumValue(newTag(field.value), [sourceImpl.values[idx]], null)
    );
  }
  for (let idx = 0; idx < sourcePairs.length; idx++) {
    const pairValue = sourcePairs[idx];
    let fieldTag: CalcitTag;
    let value: CalcitValue;
    if (pairValue instanceof CalcitEnumValue) {
      if (pairValue.extra.length !== 1) {
        throw new Error(`&impl::new expects (field value) pairs, got: ${toString(pairValue, true)}`);
      }
      fieldTag = castTag(pairValue.tag);
      value = pairValue.extra[0];
    } else {
      const pair = list_items(pairValue);
      if (pair.length !== 2) {
        throw new Error(`&impl::new expects (field value) pairs, got: ${toString(pairValue, true)}`);
      }
      fieldTag = castTag(pair[0]);
      value = pair[1];
    }
    entries.push({ tag: fieldTag, value });
  }
  entries.sort((a, b) => compareTagNames(a.tag, b.tag));
  for (let i = 1; i < entries.length; i++) {
    if (entries[i - 1].tag.value === entries[i].tag.value) {
      throw new Error(`&impl::new duplicated field: ${entries[i].tag.toString()}`);
    }
  }
  const fields = entries.map((entry) => entry.tag);
  const values = entries.map((entry) => entry.value);
  if (origin != null) {
    const missing = origin.methods.filter((method) => !fields.some((field) => field.value === method.value));
    const unexpected = fields.filter((field) => !origin.methods.some((method) => method.value === field.value));
    if (missing.length > 0 || unexpected.length > 0) {
      const details: string[] = [];
      if (missing.length > 0) details.push(`missing methods: ${missing.join(" ")}`);
      if (unexpected.length > 0) details.push(`methods not declared by the trait: ${unexpected.join(" ")}`);
      throw new Error(`&impl::new does not conform to trait ${origin.name.toString()}: ${details.join("; ")}`);
    }
    for (const entry of entries) {
      if (typeof entry.value !== "function") {
        throw new Error(`&impl::new expects trait method .${entry.tag.value} to be a function, but received: ${toString(entry.value, true)}`);
      }
    }
  }
  return new CalcitImpl(implName, fields, values, origin);
};

export let _$n_struct_def_$o_new = (name: CalcitValue, ...entries: CalcitValue[]): CalcitStructDef => {
  return defstruct(name, ...entries);
};

export let _$n_enum_def_$o_new = (name: CalcitValue, ...variants: CalcitValue[]): CalcitEnumDef => {
  if (variants.length === 0) {
    throw new Error("&enum-def:new expects a name and definition entries");
  }
  return defenum(name, ...variants);
};

export let _$n_union_def_$o_new = (name: CalcitValue, ...members: CalcitValue[]): CalcitUnionDef => {
  if (members.length < 2) {
    throw new Error("&union-def:new expects at least two member types");
  }
  return new CalcitUnionDef(castTag(name).value, members);
};

export let print = (...xs: CalcitValue[]): void => {
  // TODO stringify each values
  console.log(xs.map((x) => toString(x, false)).join(" "));
};

export function _$n_list_$o_count(x: CalcitValue): number {
  if (x instanceof CalcitList || x instanceof CalcitSliceList) return x.len();

  throw new Error(`expected a list ${x}`);
}
export function _$n_str_$o_count(x: CalcitValue): number {
  if (typeof x === "string") {
    let count = 0;
    for (const _scalar of x) count += 1;
    return count;
  }

  throw new Error(`expected a string ${x}`);
}
export function _$n_str_$o_utf8_byte_count(x: CalcitValue): number {
  if (typeof x !== "string") throw new Error(`&str:utf8-byte-count expected a string ${x}`);

  let bytes = 0;
  for (let i = 0; i < x.length; i += 1) {
    const code = x.charCodeAt(i);
    if (code < 0x80) {
      bytes += 1;
    } else if (code < 0x800) {
      bytes += 2;
    } else if (code >= 0xd800 && code <= 0xdbff && i + 1 < x.length) {
      const next = x.charCodeAt(i + 1);
      if (next >= 0xdc00 && next <= 0xdfff) {
        bytes += 4;
        i += 1;
      } else {
        bytes += 3;
      }
    } else {
      bytes += 3;
    }
  }
  return bytes;
}
export function _$n_map_$o_count(x: CalcitValue): number {
  if (x instanceof CalcitMap || x instanceof CalcitSliceMap) return x.len();

  throw new Error(`expected a map ${x}`);
}
export function _$n_struct_$o_count(x: CalcitValue): number {
  if (x instanceof CalcitStructValue) return x.fields.length;

  throw new Error(`expected a struct value ${x}`);
}

export function _$n_struct_$o_field_tag(x: CalcitValue, idx: CalcitValue): CalcitTag {
  if (!(x instanceof CalcitStructValue)) throw new Error(`&struct:field-tag expected a struct value, got ${x}`);
  const i = idx as number;
  if (i < 0 || i >= x.fields.length) throw new Error(`&struct:field-tag index ${i} out of bounds (${x.fields.length})`);
  return x.fields[i];
}

export function _$n_struct_$o_nth(x: CalcitValue, idx: CalcitValue, field?: CalcitValue): CalcitValue {
  if (!(x instanceof CalcitStructValue)) throw new Error(`&struct:nth expected a struct value, got ${x}`);
  if (field !== undefined) return x.nthAt(idx, field);
  const i = idx as number;
  if (i < 0 || i >= x.values.length) throw new Error(`&struct:nth index ${i} out of range for struct with ${x.values.length} fields`);
  return x.values[i];
}

export function _$n_struct_$o_assoc_at(x: CalcitValue, idx: CalcitValue, field: CalcitValue, value: CalcitValue): CalcitValue {
  if (!(x instanceof CalcitStructValue)) throw new Error(`&struct:assoc-at expected a struct value, got ${x}`);
  return x.assocAt(idx, field, value);
}

export function _$n_struct_$o_with_at(x: CalcitValue, ...triples: CalcitValue[]): CalcitValue {
  if (!(x instanceof CalcitStructValue)) throw new Error(`&struct:with-at expected a struct value, got ${x}`);
  return x.withAt(...triples);
}


export function _$n_set_$o_count(x: CalcitValue): number {
  if (x instanceof CalcitSet) return x.len();

  throw new Error(`expected a set ${x}`);
}

export let _$L_ = (...xs: CalcitValue[]): CalcitSliceList => {
  return new CalcitSliceList(xs);
};
// single quote as alias for list
export let _SQUO_ = (...xs: CalcitValue[]): CalcitSliceList => {
  return new CalcitSliceList(xs);
};

export let _$n__$M_ = (...xs: CalcitValue[]): CalcitSliceMap => {
  if (xs.length % 2 !== 0) {
    throw new Error("&map expects even number of arguments");
  }
  return new CalcitSliceMap(xs);
};

export let defatom = (path: string, x: CalcitValue): CalcitValue => {
  let v = new CalcitRef(x, path);
  refsRegistry.set(path, v);
  return v;
};

export { ref } from "./js-ref.mjs";

export let peekDefatom = (path: string): CalcitRef => {
  return refsRegistry.get(path);
};

export let _$n_atom_$o_deref = (x: CalcitRef): CalcitValue => {
  if (x instanceof CalcitRef) {
    return x.value;
  } else {
    throw new Error("Expected CalcitRef");
  }
};

const assertNumber = (x: CalcitValue, op: string): number => {
  if (typeof x !== "number") {
    throw new Error(`${op} expected a number, but received: ${toString(x, true)}`);
  }
  return x;
};

const assertString = (x: CalcitValue, op: string): string => {
  if (typeof x !== "string") {
    throw new Error(`${op} expected a string, but received: ${toString(x, true)}`);
  }
  return x;
};

export let _$n__ADD_ = (x: number, y: number): number => {
  return assertNumber(x, "+") + assertNumber(y, "+");
};

export let _$n__$s_ = (x: number, y: number): number => {
  return assertNumber(x, "*") * assertNumber(y, "*");
};

export let _$n_str = (x: CalcitValue): string => {
  if (x === null) {
    return "";
  }
  if (typeof x === "string") {
    return x;
  }
  return toString(x, false);
};

export let _$n_str_$o_contains_$q_ = (xs: CalcitValue, x: CalcitValue): boolean => {
  if (typeof xs === "string") {
    checkStringIndex(x);
    return stringScalarOffset(xs, x) < xs.length;
  }

  throw new Error("string `contains?` expected a string");
};

export let _$n_list_$o_contains_$q_ = (xs: CalcitValue, x: CalcitValue): boolean => {
  if (xs instanceof CalcitList || xs instanceof CalcitSliceList) {
    if (typeof x != "number") {
      throw new Error("Expected number index for detecting");
    }
    let size = xs.len();
    if (Number.isInteger(x) && x >= 0 && x < size) {
      return true;
    }
    return false;
  }

  throw new Error("list `contains?` expected a list");
};

export let _$n_map_$o_contains_$q_ = (xs: CalcitValue, x: CalcitValue): boolean => {
  if (xs instanceof CalcitMap || xs instanceof CalcitSliceMap) return xs.contains(x);

  throw new Error("map `contains?` expected a map");
};

export let _$n_struct_$o_contains_$q_ = (xs: CalcitValue, x: CalcitValue): boolean => {
  if (xs instanceof CalcitStructValue) return xs.contains(x);

  throw new Error("struct `contains?` expected a struct value");
};

export let _$n_str_$o_includes_$q_ = (xs: CalcitValue, x: CalcitValue): boolean => {
  if (typeof xs === "string") {
    if (typeof x !== "string") {
      throw new Error("Expected string");
    }
    return xs.includes(x as string);
  }

  throw new Error("string includes? expected a string");
};

export let _$n_list_$o_includes_$q_ = (xs: CalcitValue, x: CalcitValue): boolean => {
  if (xs instanceof CalcitList || xs instanceof CalcitSliceList) {
    let size = xs.len();
    for (let v of xs.items()) {
      if (_$n__$e_(v, x)) {
        return true;
      }
    }
    return false;
  }

  throw new Error("list includes? expected a list");
};

export let _$n_map_$o_includes_$q_ = (xs: CalcitValue, x: CalcitValue): boolean => {
  if (xs instanceof CalcitMap || xs instanceof CalcitSliceMap) {
    let pairs = xs.pairs();
    for (let idx = 0; idx < pairs.length; idx = idx + 1) {
      let v = pairs[idx][1];
      if (_$n__$e_(v, x)) {
        return true;
      }
    }
    return false;
  }

  throw new Error("map includes? expected a map");
};

export let _$n_set_$o_includes_$q_ = (xs: CalcitValue, x: CalcitValue): boolean => {
  if (xs instanceof CalcitSet) {
    return xs.contains(x);
  }

  throw new Error("set includes? expected a set");
};

/** Scalar at `k`, or `null` when `k` is past the end (callers decide how absence is reported). */
const strNthOrNull = (xs: CalcitValue, k: CalcitValue): string | null => {
  checkStringIndex(k);

  if (typeof xs === "string") {
    const offset = stringScalarOffset(xs, k);
    const scalar = xs.codePointAt(offset);
    return scalar === undefined ? null : String.fromCodePoint(scalar);
  }

  throw new Error("Does not support `nth` on this type");
};

export let _$n_str_$o_nth = function (xs: CalcitValue, k: CalcitValue) {
  if (arguments.length !== 2) throw new Error("nth takes 2 arguments");
  const scalar = strNthOrNull(xs, k);
  return scalar === null ? option_none() : option_some(scalar);
};

export let _$n_list_$o_nth = function (xs: CalcitValue, k: CalcitValue) {
  if (arguments.length !== 2) throw new Error("nth takes 2 arguments");
  if (typeof k !== "number") throw new Error("Expected number index for a list");

  if (xs instanceof CalcitList || xs instanceof CalcitSliceList) {
    if (!Number.isInteger(k) || k < 0 || k >= xs.len()) {
      throw new Error(`&list:nth index ${k} out of bounds for list of length ${xs.len()}`);
    }
    return xs.get(k);
  }

  throw new Error("Does not support `nth` on this type");
};

export let _$n_enum_$o_nth = function (xs: CalcitValue, k: CalcitValue) {
  if (arguments.length !== 2) throw new Error("nth takes 2 arguments");
  if (typeof k !== "number") throw new Error("Expected number index for a list");

  if (xs instanceof CalcitEnumValue) return xs.get(k);

  throw new Error("Does not support `nth` on this type");
};
export let _$n_enum_$o_count = function (xs: CalcitValue) {
  if (arguments.length !== 1) throw new Error("&enum:count takes 1 arguments");

  if (xs instanceof CalcitEnumValue) return xs.count();

  throw new Error("Does not support `count` on this type");
};

const coerce_impl = (value: CalcitValue, procName: string): CalcitImpl => {
  if (value instanceof CalcitImpl) {
    return value;
  }
  throw new Error(`${procName} expects trait impls as impls`);
};

export let _$n_enum_$o_impls = function (x: CalcitEnumValue) {
  if (arguments.length !== 1) throw new Error("&enum:impls takes 1 argument");
  return new CalcitSliceList(x.impls);
};

export let _$n_enum_$o_params = function (x: CalcitEnumValue) {
  if (arguments.length !== 1) throw new Error("&enum:params takes 1 argument");
  return new CalcitSliceList(x.extra);
};

export let _$n_enum_$o_definition = function (x: CalcitEnumValue) {
  if (arguments.length !== 1) throw new Error("&enum:definition takes 1 argument");
  if (!(x instanceof CalcitEnumValue)) throw new Error("&enum:definition expects an enum value");
  if (x.enumPrototype == null) {
    return option_none();
  }
  return option_some(x.enumPrototype);
};

const unwrap_enum_prototype = (enumPrototype: CalcitValue, procName: string): CalcitStructValue => {
  if (enumPrototype instanceof CalcitEnumDef) {
    return enumPrototype.prototype;
  }
  if (enumPrototype instanceof CalcitStructValue) {
    throw new Error(`${procName} no longer accepts a struct prototype; pass an EnumDef produced by defenum`);
  }
  throw new Error(`${procName} expects an EnumDef as first argument`);
};

const assert_enum_tag_args = (procName: string, enumPrototype: CalcitValue, variantTag: CalcitTag): CalcitStructValue => {
  const proto = unwrap_enum_prototype(enumPrototype, procName);
  if (!(variantTag instanceof CalcitTag)) {
    throw new Error(`${procName} expects tag as second argument`);
  }
  return proto;
};

export let _$n_enum_def_$o_has_variant_$q_ = function (enumPrototype: CalcitValue, variantTag: CalcitTag) {
  if (arguments.length !== 2) throw new Error("&enum-def:has-variant? takes 2 arguments");
  const proto = assert_enum_tag_args("&enum-def:has-variant?", enumPrototype, variantTag);
  return proto.contains(variantTag);
};

export let _$n_enum_def_$o_variant_arity = function (enumPrototype: CalcitValue, variantTag: CalcitTag) {
  if (arguments.length !== 2) throw new Error("&enum-def:variant-arity takes 2 arguments");
  const proto = assert_enum_tag_args("&enum-def:variant-arity", enumPrototype, variantTag);

  const variant = proto.getOrNil(variantTag);
  if (variant === undefined) {
    throw new Error(`Variant ${variantTag.value} not found in enum ${proto.name.value}`);
  }

  if (variant instanceof CalcitSliceList) {
    return variant.len();
  }
  throw new Error("Expected variant to be a list");
};

export let _$n_enum_$o_validate = function (enumValue: CalcitValue, tag: CalcitValue): void {
  if (arguments.length !== 2) throw new Error("&enum:validate takes 2 arguments");
  if (!(enumValue instanceof CalcitEnumValue)) throw new Error("&enum:validate expects an enum value as first argument");
  if (enumValue.enumPrototype == null) {
    return;
  }

  const proto = assert_enum_tag_args("&enum:validate", enumValue.enumPrototype as CalcitValue, tag as CalcitTag);

  const tagValue = tag as CalcitTag;
  const variant = proto.getOrNil(tagValue);
  if (variant === undefined) {
    throw new Error(`enum does not have variant ${tagValue.value} for ${enumValue}`);
  }

  if (variant instanceof CalcitSliceList) {
    const expected = variant.len();
    const actual = enumValue.extra.length;
    if (expected !== actual) {
      throw new Error(`enum variant expects ${expected} payload(s), got ${actual} for ${enumValue}`);
    }
    return;
  }

  throw new Error("Expected variant to be a list");
};

export let _$n_struct_$o_get = function (xs: CalcitValue, k: CalcitTag) {
  if (arguments.length !== 2) {
    throw new Error("&struct:get takes 2 arguments");
  }

  if (xs instanceof CalcitStructValue) return xs.getRequired(k);

  throw new Error("Does not support `&get` on this type");
};

export let _$n_list_$o_assoc = function (xs: CalcitValue, k: CalcitValue, v: CalcitValue) {
  if (arguments.length !== 3) throw new Error("assoc takes 3 arguments");

  if (xs instanceof CalcitList || xs instanceof CalcitSliceList) {
    if (typeof k !== "number") {
      throw new Error("Expected number index for lists");
    }
    return xs.assoc(k, v);
  }
  throw new Error("list `assoc` expected a list");
};
export let _$n_enum_$o_assoc = function (xs: CalcitValue, k: CalcitValue, v: CalcitValue) {
  if (arguments.length !== 3) throw new Error("assoc takes 3 arguments");

  if (xs instanceof CalcitEnumValue) {
    if (typeof k !== "number") {
      throw new Error("Expected number index for lists");
    }
    return xs.assoc(k, v);
  }

  throw new Error("enum `assoc` expected an enum value");
};
export let _$n_map_$o_assoc = function (xs: CalcitValue, ...args: CalcitValue[]) {
  if (arguments.length < 3) throw new Error("assoc takes at least 3 arguments");
  if (args.length % 2 !== 0) throw new Error("assoc expected odd arguments");

  if (xs instanceof CalcitMap || xs instanceof CalcitSliceMap) return xs.assoc(...args);

  throw new Error("map `assoc` expected a map");
};
export let _$n_struct_$o_assoc = function (xs: CalcitValue, k: CalcitValue, v: CalcitValue) {
  if (arguments.length !== 3) throw new Error("assoc takes 3 arguments");

  if (xs instanceof CalcitStructValue) return xs.assoc(k, v);

  throw new Error("struct `assoc` expected a struct value");
};

export let _$n_struct_$o_impls = function (xs: CalcitValue) {
  if (arguments.length !== 1) throw new Error("&struct:impls takes 1 argument");
  if (xs instanceof CalcitStructValue) return new CalcitSliceList(xs.structRef.impls);
  throw new Error("&struct:impls expected a struct value");
};

export let _$n_struct_def_$o_impl_traits = function (xs: CalcitValue, ...traits: CalcitValue[]) {
  if (traits.length < 1) throw new Error("&struct-def:impl-traits takes 2+ arguments");
  if (!(xs instanceof CalcitStructDef)) throw new Error("&struct-def:impl-traits expected a struct definition");
  const addedImpls = traits.map((trait) => coerce_impl(trait, "&struct-def:impl-traits"));
  const baseImpls = xs.impls ?? [];
  checkAttachedTraitImpls(baseImpls.concat(addedImpls), "&struct-def:impl-traits");
  return xs.withImpls(baseImpls.concat(addedImpls));
};

export let _$n_enum_def_$o_impl_traits = function (xs: CalcitValue, ...traits: CalcitValue[]) {
  if (traits.length < 1) throw new Error("&enum-def:impl-traits takes 2+ arguments");
  const addedImpls = traits.map((trait) => coerce_impl(trait, "&enum-def:impl-traits"));
  if (xs instanceof CalcitEnumDef) {
    checkAttachedTraitImpls([...(xs.impls ?? []), ...addedImpls], "&enum-def:impl-traits");
    return xs.withImpls(addedImpls);
  }
  throw new Error("&enum-def:impl-traits expected an enum definition");
};

export let _$n_impl_$o_origin = function (impl: CalcitValue): CalcitValue {
  if (arguments.length !== 1) throw new Error("&impl:origin expected 1 argument");
  if (impl instanceof CalcitImpl) {
    return impl.origin == null ? option_none() : option_some(impl.origin);
  }
  throw new Error(`&impl:origin expected an impl, but received: ${toString(impl, true)}`);
};

export let _$n_impl_$o_get = function (impl: CalcitValue, name: CalcitValue): CalcitValue {
  if (arguments.length !== 2) throw new Error("&impl:get expected 2 arguments");
  if (!(impl instanceof CalcitImpl)) {
    throw new Error(`&impl:get expected an impl as first argument, but received: ${toString(impl, true)}`);
  }
  return impl.get(name);
};

export let _$n_impl_$o_nth = function (impl: CalcitValue, index: CalcitValue): CalcitValue {
  if (arguments.length !== 2) throw new Error("&impl:nth expected 2 arguments");
  if (!(impl instanceof CalcitImpl)) {
    throw new Error(`&impl:nth expected an impl as first argument, but received: ${toString(impl, true)}`);
  }
  if (typeof index !== "number" || !Number.isInteger(index) || index < 0) {
    throw new Error(`&impl:nth expected a non-negative integer index, but received: ${toString(index, true)}`);
  }
  return impl.values[index];
};

export let _$n_list_$o_assoc_before = function (xs: CalcitList | CalcitSliceList, k: number, v: CalcitValue): CalcitList {
  if (arguments.length !== 3) {
    throw new Error("assoc takes 3 arguments");
  }
  if (xs instanceof CalcitList || xs instanceof CalcitSliceList) {
    if (typeof k !== "number") {
      throw new Error("Expected number index for lists");
    }
    return xs.assocBefore(k, v);
  }

  throw new Error("Does not support `assoc-before` on this type");
};

export let _$n_list_$o_assoc_after = function (xs: CalcitSliceList, k: number, v: CalcitValue): CalcitList | CalcitSliceList {
  if (arguments.length !== 3) {
    throw new Error("assoc takes 3 arguments");
  }
  if (xs instanceof CalcitList || xs instanceof CalcitSliceList) {
    if (typeof k !== "number") {
      throw new Error("Expected number index for lists");
    }
    return xs.assocAfter(k, v);
  }

  throw new Error("Does not support `assoc-after` on this type");
};

export let _$n_list_$o_dissoc = function (xs: CalcitValue | CalcitSliceList, k: CalcitValue) {
  if (arguments.length !== 2) throw new Error("dissoc takes 2 arguments");

  if (xs instanceof CalcitList || xs instanceof CalcitSliceList) {
    if (typeof k !== "number") throw new Error("Expected number index for lists");

    return xs.dissoc(k);
  }

  throw new Error("`dissoc` expected a list");
};
export let _$n_map_$o_dissoc = function (xs: CalcitValue, ...args: CalcitValue[]) {
  if (args.length < 1) throw new Error("dissoc takes at least 2 arguments");

  if (xs instanceof CalcitMap || xs instanceof CalcitSliceMap) {
    return xs.dissoc(...args);
  }

  throw new Error("`dissoc` expected a map");
};

export let reset_$x_ = (a: CalcitRef, v: CalcitValue): CalcitValue => {
  if (!(a instanceof CalcitRef)) {
    throw new Error("Expected ref for reset!");
  }
  a.value = v;
  return v;
};

// Same eager range limit as native `MAX_RANGE_LEN` and WASM, 2^24 elements (#1852).
const MAX_RANGE_LENGTH = 2 ** 24;
const rangeTooLarge = () => new Error(`&list:range result is too large: more than ${MAX_RANGE_LENGTH} elements`);

export let range = (n: number, m?: number, step: number = 1): CalcitSliceList => {
  const base = m == null ? 0 : n;
  const bound = m == null ? n : m;

  if (!Number.isFinite(base) || !Number.isFinite(bound) || !Number.isFinite(step)) {
    throw new TypeError("&list:range expected finite numbers for base, bound, and step");
  }
  if (base === bound) {
    return new CalcitSliceList([]);
  }
  if (step === 0 || (bound > base && step < 0) || (bound < base && step > 0)) {
    throw new Error("&list:range cannot construct list with a step of 0 or invalid step direction");
  }

  // Avoid overflowing `bound - base` when finite endpoints have opposite signs.
  const estimatedLength = (base < 0) !== (bound < 0)
    ? Math.ceil(Math.abs(base) / Math.abs(step) + Math.abs(bound) / Math.abs(step))
    : Math.ceil((bound - base) / step);
  if (!Number.isFinite(estimatedLength) || estimatedLength > MAX_RANGE_LENGTH) {
    throw rangeTooLarge();
  }

  const result: Array<CalcitValue> = [];
  if (step > 0) {
    for (let value = base; value < bound; ) {
      if (result.length >= MAX_RANGE_LENGTH) throw rangeTooLarge();
      result.push(value);
      const next = value + step;
      if (next === value) {
        throw new Error("&list:range step does not advance the current value");
      }
      value = next;
    }
  } else {
    for (let value = base; value > bound; ) {
      if (result.length >= MAX_RANGE_LENGTH) throw rangeTooLarge();
      result.push(value);
      const next = value + step;
      if (next === value) {
        throw new Error("&list:range step does not advance the current value");
      }
      value = next;
    }
  }
  return new CalcitSliceList(result);
};

export function _$n_list_$o_empty_$q_(xs: CalcitValue): boolean {
  if (xs instanceof CalcitList || xs instanceof CalcitSliceList) return xs.isEmpty();
  throw new Error(`expected a list ${xs}`);
}
export function _$n_str_$o_empty_$q_(xs: CalcitValue): boolean {
  if (typeof xs === "string") return xs.length === 0;
  throw new Error(`expected a string ${xs}`);
}
export function _$n_map_$o_empty_$q_(xs: CalcitValue): boolean {
  if (xs instanceof CalcitMap || xs instanceof CalcitSliceMap) return xs.isEmpty();

  throw new Error(`expected a map ${xs}`);
}
export function _$n_set_$o_empty_$q_(xs: CalcitValue): boolean {
  if (xs instanceof CalcitSet) return xs.len() === 0;
  throw new Error(`expected a set ${xs}`);
}

export let _$n_list_$o_first = (xs: CalcitValue): CalcitValue => {
  if (xs instanceof CalcitList || xs instanceof CalcitSliceList) {
    if (xs.isEmpty()) {
      return option_none();
    }
    return option_some(xs.first());
  }
  console.error(xs);
  throw new Error("Expected a list");
};

export let _$n_list_$o_last = (xs: CalcitValue): CalcitValue => {
  if (xs instanceof CalcitList || xs instanceof CalcitSliceList) {
    if (xs.isEmpty()) {
      return option_none();
    }
    return option_some(xs.get(xs.len() - 1));
  }
  console.error(xs);
  throw new Error("Expected a list");
};

export let _$n_str_$o_first = (xs: CalcitValue): CalcitValue => {
  if (typeof xs === "string") {
    return _$n_str_$o_nth(xs, 0);
  }
  console.error(xs);
  throw new Error("Expected a string");
};

export let _$n_map_$o_destruct = (xs: CalcitValue): CalcitValue => {
  if (xs instanceof CalcitMap || xs instanceof CalcitSliceMap) {
    // order not stable
    if (xs.len() > 0) {
      let pair = xs.pairs()[0];
      let k0 = pair[0];
      return core_enum_value("calcit.core/MapDestruct", "some", [pair[0], pair[1], xs.dissoc(k0)]);
    } else {
      return core_enum_value("calcit.core/MapDestruct", "none", []);
    }
  }
  console.error(xs);
  throw new Error("Expected a map");
};

export let _$n_set_$o_destruct = (xs: CalcitValue): CalcitValue => {
  if (xs instanceof CalcitSet) {
    const parts = xs.destruct();
    return parts == null
      ? core_enum_value("calcit.core/SetDestruct", "none", [])
      : core_enum_value("calcit.core/SetDestruct", "some", [parts.get(0), parts.get(1)]);
  }

  console.error(xs);
  throw new Error("Expect a set");
};

export let timeout_call = (duration: number, f: CalcitFn): void => {
  if (typeof duration !== "number") {
    throw new Error("Expected duration in number");
  }
  if (typeof f !== "function") {
    throw new Error("Expected callback in fn");
  }
  setTimeout(f, duration);
};

export let _$n_list_$o_rest = (xs: CalcitValue): CalcitList | CalcitSliceList => {
  if (xs instanceof CalcitList || xs instanceof CalcitSliceList) {
    if (xs.len() === 0) {
      return xs.slice(0, 0);
    }
    return xs.rest();
  }
  console.error(xs);
  throw new Error("Expected a list");
};

export let _$n_str_$o_rest = (xs: CalcitValue): CalcitValue => {
  if (typeof xs === "string") return xs.slice(stringScalarOffset(xs, 1));

  console.error(xs);
  throw new Error("Expects a string");
};

export let recur = (...xs: CalcitValue[]): CalcitRecur => {
  return new CalcitRecur(xs);
};

export let _$n_get_calcit_backend = () => {
  return newTag("js");
};

export let not = (x: boolean): boolean => {
  if (typeof x !== "boolean") {
    throw new Error(`not expects a Bool, got ${x === null || x === undefined ? "nil" : typeof x}`);
  }
  return !x;
};

export let assert_bool = (x: unknown): boolean => {
  if (typeof x !== "boolean") {
    throw new Error(`if condition expects a Bool, got ${x === null || x === undefined ? "nil" : typeof x}`);
  }
  return x;
};

export let prepend = (xs: CalcitValue, v: CalcitValue): CalcitList => {
  if (!(xs instanceof CalcitList || xs instanceof CalcitSliceList)) {
    throw new Error("Expected array");
  }
  return xs.prepend(v);
};

export let append = (xs: CalcitValue, v: CalcitValue): CalcitList | CalcitSliceList => {
  if (!(xs instanceof CalcitList || xs instanceof CalcitSliceList)) {
    throw new Error("Expected array");
  }
  return xs.append(v);
};

export let last = (xs: CalcitValue): CalcitValue => {
  if (xs instanceof CalcitList || xs instanceof CalcitSliceList) {
    if (xs.isEmpty()) {
      return null;
    }
    return xs.get(xs.len() - 1);
  }
  if (typeof xs === "string") {
    return strNthOrNull(xs, Math.max(0, _$n_str_$o_count(xs) - 1));
  }
  console.error(xs);
  throw new Error("Data not ready for last");
};

export let butlast = (xs: CalcitValue): CalcitList | CalcitSliceList | string => {
  if (xs instanceof CalcitList || xs instanceof CalcitSliceList) {
    if (xs.len() === 0) {
      return xs.slice(0, 0);
    }
    return xs.slice(0, xs.len() - 1);
  }
  if (typeof xs === "string") {
    return _$n_str_$o_slice(xs, 0, Math.max(0, _$n_str_$o_count(xs) - 1));
  }
  console.error(xs);
  throw new Error("Data not ready for butlast");
};

export let _SHA__$M_ = (...xs: CalcitValue[]): CalcitValue => {
  var result: CalcitValue[] = [];
  for (let idx = 0; idx < xs.length; idx++) {
    result.push(xs[idx]);
  }
  return new CalcitSet(result);
};

let idCounter = 0;
const defaultIdCharset = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";

export let generate_id_$x_ = (size?: number, charset?: string): string => {
  if (size === undefined) {
    idCounter = idCounter + 1;
    let time = Date.now();
    return `gen_id_${idCounter}_${time}`;
  }
  if (typeof size !== "number" || !Number.isFinite(size) || !Number.isInteger(size) || size < 0) {
    throw new TypeError(`generate-id! expected a non-negative integer size, got ${size}`);
  }
  const sourceCharset = charset === undefined ? defaultIdCharset : charset;
  if (typeof sourceCharset !== "string") {
    throw new TypeError(`generate-id! expected a string for charset, got ${typeof sourceCharset}`);
  }
  const chars = Array.from(sourceCharset);
  if (chars.length === 0) {
    throw new Error("generate-id! charset cannot be empty");
  }
  let out = "";
  for (let i = 0; i < size; i++) {
    idCounter = (idCounter + 1) >>> 0;
    const idx = Math.floor(Math.random() * chars.length);
    out += chars[idx];
  }
  return out;
};

export let _$n_display_stack = (): void => {
  console.trace();
};

export let _$n_list_$o_slice = (xs: CalcitList, from: number, to: number): CalcitSliceList | CalcitList => {
  if (xs === null) {
    throw new Error("&list:slice expected a list, but received: nil");
  }
  let size = xs.len();
  if (to == null) {
    to = size;
  }
  // Bounds are integers with 0 <= from <= to <= size, as in native (docs/data/number.md).
  if (!Number.isInteger(from) || !Number.isInteger(to) || from < 0 || from > to || to > size) {
    throw new Error(`&list:slice expected integer bounds within 0..${size}, but received: ${from} ${to}`);
  }
  if (from === to) {
    return new CalcitSliceList([]);
  }
  return xs.slice(from, to);
};

export let _$n_list_$o_concat = (...lists: (CalcitList | CalcitSliceList)[]): CalcitList | CalcitSliceList => {
  let result: CalcitSliceList | CalcitList = new CalcitSliceList([]);
  for (let idx = 0; idx < lists.length; idx++) {
    let item = lists[idx];
    if (item instanceof CalcitList || item instanceof CalcitSliceList) {
      if (result.isEmpty()) {
        result = item;
      } else {
        result = result.concat(item);
      }
    } else {
      throw new Error("Expected list for concatenation");
    }
  }
  return result;
};

export let _$n_list_$o_reverse = (xs: CalcitList): CalcitList => {
  if (xs === null) {
    throw new Error("&list:reverse expected a list, but received: nil");
  }
  return xs.reverse();
};

export let _$n__GT_ = (a: number, b: number): boolean => {
  return assertNumber(a, ">") > assertNumber(b, ">");
};
export let _$n__LT_ = (a: number, b: number): boolean => {
  return assertNumber(a, "<") < assertNumber(b, "<");
};
export let _$n__ = (a: number, b: number): number => {
  return assertNumber(a, "-") - assertNumber(b, "-");
};
export let _$n__SLSH_ = (a: number, b: number): number => {
  return assertNumber(a, "/") / assertNumber(b, "/");
};
/** Truncated remainder over safe integers, matching native and WASM; the result is never `-0`.
 * Operands in the error use the native number text (`inf`, expanded exponents) so messages match native. */
export let _$n_number_$o_rem = (a: number, b: number): number => {
  if (!Number.isSafeInteger(a) || !Number.isSafeInteger(b)) {
    throw new Error(`&number:rem requires safe integers, but received: ${format_calcit_number(a)} ${format_calcit_number(b)}`);
  }
  if (b === 0) {
    throw new Error("&number:rem divisor must not be zero");
  }
  return (a % b) + 0;
};
export let _$n_number_$o_fits_$q_ = (value: number, target: CalcitTag): boolean => {
  assertNumber(value, "&number:fits?");
  if (!(target instanceof CalcitTag)) {
    throw new TypeError(`&number:fits? expected a numeric refinement tag, got ${toString(target, true)}`);
  }
  const safeInteger = Number.isSafeInteger(value);
  switch (target.value) {
    case "int8":
      return safeInteger && value >= -128 && value <= 127;
    case "uint8":
      return safeInteger && value >= 0 && value <= 255;
    case "int16":
      return safeInteger && value >= -32768 && value <= 32767;
    case "uint16":
      return safeInteger && value >= 0 && value <= 65535;
    case "int32":
      return safeInteger && value >= -2147483648 && value <= 2147483647;
    case "uint32":
      return safeInteger && value >= 0 && value <= 4294967295;
    case "int64":
      return safeInteger;
    case "uint64":
      return safeInteger && value >= 0;
    case "float32":
      return !Number.isNaN(value) && Math.fround(value) === value;
    case "float64":
      return true;
    default:
      throw new Error(`&number:fits? expected a numeric refinement tag, got :${target.value}`);
  }
};
export let integer_$q_ = (a: number) => {
  return Number.isInteger(assertNumber(a, "integer?"));
};
export let _$n_str_$o_concat = (a: string, b: string) => {
  if (a === null || b === null) {
    throw new Error("&str:concat does not accept nil; convert Option with `.unwrap-or` or pass an explicit string");
  }
  // Optimize string concatenation by avoiding unnecessary toString calls
  const aStr = toString(a, false);
  const bStr = toString(b, false);
  return aStr + bStr;
};
export let sort = (xs: CalcitList | CalcitSliceList, f: CalcitFn): CalcitSliceList => {
  if (xs instanceof CalcitList || xs instanceof CalcitSliceList) {
    let ys = xs.toArray();
    return new CalcitSliceList(ys.sort(f as any));
  }
  throw new Error("Expected list");
};

export let floor = (n: number): number => {
  return Math.floor(assertNumber(n, "floor"));
};

export let _$n_merge = (a: CalcitValue, b: CalcitMap | CalcitSliceMap): CalcitValue => {
  if (a instanceof CalcitMap || a instanceof CalcitSliceMap) {
    if (b instanceof CalcitMap || b instanceof CalcitSliceMap) {
      return a.merge(b);
    } else {
      throw new Error("Expected an argument of map");
    }
  }
  if (a instanceof CalcitStructValue) {
    if (b instanceof CalcitMap || b instanceof CalcitSliceMap) {
      let values = a.values.slice();
      let pairs = b.pairs();
      for (let idx = 0; idx < pairs.length; idx++) {
        let k = pairs[idx][0];
        let v = pairs[idx][1];
        let field: CalcitTag;
        if (k instanceof CalcitTag) {
          field = k;
        } else {
          field = newTag(getStringName(k));
        }
        let position = a.findIndex(field);
        if (position >= 0) {
          assertFieldValue(a.structRef, position, v, "&merge", true);
          values[position] = v;
        } else {
          throw new Error(`Cannot find field ${field} among (${a.fields.join(", ")})`);
        }
      }
      return new CalcitStructValue(a.name, a.fields, values, a.structRef, true);
    }
  }
  throw new Error("Expected map or struct value");
};

export let to_pairs = (xs: CalcitValue): CalcitValue | CalcitSliceList => {
  if (xs instanceof CalcitMap || xs instanceof CalcitSliceMap) {
    let result: Array<CalcitSliceList> = [];
    let pairs = xs.pairs();
    for (let idx = 0; idx < pairs.length; idx++) {
      result.push(new CalcitSliceList(pairs[idx]));
    }
    return new CalcitSet(result);
  } else if (xs instanceof CalcitStructValue) {
    let arr_result: Array<CalcitSliceList> = [];
    for (let idx = 0; idx < xs.fields.length; idx++) {
      arr_result.push(new CalcitSliceList([xs.fields[idx], xs.values[idx]]));
    }
    return new CalcitSet(arr_result);
  } else {
    throw new Error("Expected a map");
  }
};

// Math functions

export let sin = (n: number) => {
  return Math.sin(assertNumber(n, "sin"));
};
export let cos = (n: number) => {
  return Math.cos(assertNumber(n, "cos"));
};
export let pow = (n: number, m: number) => {
  assertNumber(n, "pow");
  assertNumber(m, "pow");
  // IEEE 754 pow, which Math.pow breaks: pow(1, y) is 1 for any y, pow(-1, ±Infinity) is 1.
  if (n === 1 || (n === -1 && (m === Infinity || m === -Infinity))) {
    return 1;
  }
  return Math.pow(n, m);
};
export let ceil = (n: number) => {
  return Math.ceil(assertNumber(n, "ceil"));
};
export let round = (n: number) => {
  assertNumber(n, "round");
  // Ties round away from zero; `Math.round` alone rounds them toward +Infinity.
  // Negating keeps `-0` for inputs such as -0.4.
  return n < 0 ? -Math.round(-n) : Math.round(n);
};
export let _$n_number_$o_fract = (n: number) => {
  assertNumber(n, "&number:fract");
  return n - Math.floor(n);
};
export let sqrt = (n: number) => {
  return Math.sqrt(assertNumber(n, "sqrt"));
};

// Set functions

export let _$n_include = (xs: CalcitSet, y: CalcitValue): CalcitSet => {
  if (!(xs instanceof CalcitSet)) {
    throw new Error("Expected a set");
  }
  return xs.include(y);
};

export let _$n_exclude = (xs: CalcitSet, y: CalcitValue): CalcitSet => {
  if (!(xs instanceof CalcitSet)) {
    throw new Error("Expected a set");
  }
  return xs.exclude(y);
};

export let _$n_difference = (xs: CalcitSet, ys: CalcitSet): CalcitSet => {
  if (!(xs instanceof CalcitSet)) {
    throw new Error("Expected a set");
  }
  if (!(ys instanceof CalcitSet)) {
    throw new Error("Expected a set for ys");
  }
  return xs.difference(ys);
};

export let _$n_union = (xs: CalcitSet, ys: CalcitSet): CalcitSet => {
  if (!(xs instanceof CalcitSet)) {
    throw new Error("Expected a set");
  }
  if (!(ys instanceof CalcitSet)) {
    throw new Error("Expected a set for ys");
  }
  return xs.union(ys);
};

export let _$n_set_$o_intersection = (xs: CalcitSet, ys: CalcitSet): CalcitSet => {
  if (!(xs instanceof CalcitSet)) {
    throw new Error("Expected a set");
  }
  if (!(ys instanceof CalcitSet)) {
    throw new Error("Expected a set for ys");
  }
  return xs.intersection(ys);
};

export let _$n_str_$o_replace = (x: string, y: string, z: string): string => {
  assertString(x, "&str:replace");
  assertString(y, "&str:replace");
  assertString(z, "&str:replace");
  // Use a callback replacement so `$` sequences in `z` remain literal, matching Rust's
  // `str::replace`. Escaping `y` preserves the proc's literal-pattern contract, while the
  // global regex completes each original match once even when `z` contains `y`.
  const literalPattern = y.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  return x.replace(new RegExp(literalPattern, "gu"), () => z);
};

export let split = (xs: string, x: string): CalcitSliceList => {
  assertString(xs, "split");
  assertString(x, "split");
  // An empty delimiter splits by code point, matching native for astral characters.
  if (x === "") {
    return new CalcitSliceList(Array.from(xs));
  }
  // Drop empty pieces to match native and WASM: `split | |,` is an empty list.
  return new CalcitSliceList(xs.split(x).filter((piece) => piece !== ""));
};
export let split_lines = (xs: string): CalcitSliceList => {
  assertString(xs, "split-lines");
  return new CalcitSliceList(xs.split("\n"));
};
function checkStringIndex(index: CalcitValue): asserts index is number {
  if (typeof index !== "number" || !Number.isInteger(index) || index < 0) {
    throw new Error("String index must be a non-negative integer");
  }
}

// Translate scalar indices without allocating an array of characters. Clamp
// to the end, matching Rust's chars().skip(); never split a surrogate pair.
function stringScalarOffset(text: string, index: number): number {
  if (index === 0) return 0;
  // ASCII/BMP text needs no scalar-to-code-unit translation. Let the engine
  // scan this common path instead of allocating or walking characters in JS.
  if (!/[\uD800-\uDBFF]/.test(text)) return Math.min(index, text.length);
  let offset = 0;
  for (let scalar = 0; scalar < index && offset < text.length; scalar += 1) {
    offset += text.codePointAt(offset)! > 0xffff ? 2 : 1;
  }
  return offset;
}

export let _$n_str_$o_slice = (xs: string, m: number, n?: number): string => {
  if (typeof xs !== "string") throw new Error("&str:slice expected a string");
  checkStringIndex(m);
  if (n !== undefined) checkStringIndex(n);
  if (n !== undefined && n <= m) return "";
  const start = stringScalarOffset(xs, m);
  const end = n === undefined ? xs.length : stringScalarOffset(xs, n);
  return xs.slice(start, end);
};

export let _$n_str_$o_find_index = (x: string, y: string): number => {
  assertString(x, "&str:find-index");
  assertString(y, "&str:find-index");
  const index = x.indexOf(y);
  if (index <= 0 || !/[\uD800-\uDBFF]/.test(x)) return index;
  // Count only the matched prefix, without allocating a character array.
  // Lone host surrogates retain the same one-unit behavior as stringScalarOffset.
  let scalar = 0;
  for (let offset = 0; offset < index; scalar += 1) {
    offset += x.codePointAt(offset)! > 0xffff ? 2 : 1;
  }
  return scalar;
};

export let _$n_parse_float = (x: string): CalcitValue => {
  assertString(x, "&parse-float");
  if (/^[+-]?nan$/i.test(x)) return option_some(NaN);
  if (/^[+-]?(?:inf|infinity)$/i.test(x)) return option_some(x.startsWith("-") ? -Infinity : Infinity);
  if (!/^[+-]?(?:\d+(?:\.\d*)?|\.\d+)(?:[eE][+-]?\d+)?$/.test(x)) {
    return option_none();
  }
  const value = Number(x);
  return Number.isNaN(value) ? option_none() : option_some(value);
};
export let trim = (x: string, c?: string): string => {
  assertString(x, "trim");
  if (c !== undefined) {
    assertString(c, "trim");
    // Validate single Unicode scalar value (not UTF-16 code unit length) to match Native and WASM.
    const scalars = Array.from(c);
    if (scalars.length !== 1) {
      throw new Error(`trim requires single character pattern, but received string of length: ${scalars.length}`);
    }
    const step = c.length;
    let start = 0;
    let end = x.length;
    while (start + step <= end && x.startsWith(c, start)) {
      start += step;
    }
    while (end - step >= start && x.endsWith(c, end)) {
      end -= step;
    }
    return x.slice(start, end);
  }
  return x.trim();
};

export let _$n_number_$o_format = (x: number, n: number): string => {
  return assertNumber(x, "&number:format").toFixed(assertNumber(n, "&number:format"));
};

export let _$n_number_$o_display_by = (x: number, n: number): string => {
  // a non-negative safe integer, printed exactly (docs/data/number.md)
  if (typeof x !== "number" || !Number.isSafeInteger(x) || x < 0) {
    throw new Error(`&number:display-by expected a non-negative safe integer, but received: ${x}`);
  }
  switch (n) {
    case 2:
      return `0b${x.toString(2)}`;
    case 8:
      return `0o${x.toString(8)}`;
    case 16:
      return `0x${x.toString(16)}`;
    default:
      throw new Error("Expected n of 2, 8, or 16");
  }
};

export let get_char_code = (c: string): number => {
  if (typeof c !== "string") {
    throw new Error("Expected a character");
  }
  const code = c.codePointAt(0);
  if (code === undefined || code >= 0xd800 && code <= 0xdfff || String.fromCodePoint(code) !== c) {
    throw new Error("Expected a single Unicode scalar character");
  }
  return code;
};

export let char_from_code = (n: number): string => {
  if (!Number.isInteger(n) || n < 0 || n > 0x10ffff || n >= 0xd800 && n <= 0xdfff) {
    throw new Error("Expected a Unicode scalar value");
  }
  return String.fromCodePoint(n);
};

export let _$n_set_$o_to_list = (x: CalcitSet): CalcitSliceList => {
  return new CalcitSliceList(x.values());
};

export let aget = (x: any, name: string): any => {
  return x[name];
};
export let aset = (x: any, name: string, v: any): any => {
  return (x[name] = v);
};
export let js_get = (x: any, name: string): any => x[name] ?? null;
export let js_set = aset;
/** generates `delete a.b` */
export let js_delete = (obj: any, name: string): any => {
  return delete obj[name];
};

export let _$n_get_env = (name: string): CalcitValue => {
  let v = undefined;
  if (inNodeJs) {
    // only available for Node.js
    v = process.env[name];
  } else if (typeof URLSearchParams != null && typeof location != null) {
    v = new URLSearchParams(location.search).get(name);
  }
  if (v == null) {
    return option_none();
  }
  return option_some(v);
};

// Keep already-emitted JS bundles loadable across the nominal Option migration.
// Newly generated code calls the internal raw proc; source-level `get-env`
// remains the typed Option wrapper defined in calcit.core.
export let get_env = _$n_get_env;

export let _$n_get_args = (): CalcitList => {
  const args = inNodeJs ? process.argv : [];
  return new CalcitList(FingerVec.from(args));
};

export let get_args = _$n_get_args;

export let _$n_cwd = (): string => {
  if (inNodeJs && typeof process.cwd === "function") {
    return process.cwd();
  }
  return "/";
};

export let cwd = _$n_cwd;

export let _$n_env_map = (): CalcitSliceMap => {
  const entries: CalcitValue[] = [];
  if (inNodeJs && process.env) {
    for (const [k, v] of Object.entries(process.env)) {
      if (v !== undefined) {
        entries.push(String(k), String(v));
      }
    }
  }
  return new CalcitSliceMap(entries);
};

export let env_map = _$n_env_map;

export let _$n_stdin_tty_$q_ = (): boolean => {
  return inNodeJs ? Boolean(process.stdin?.isTTY) : false;
};

export let stdin_tty_$q_ = _$n_stdin_tty_$q_;

export let _$n_stdout_tty_$q_ = (): boolean => {
  return inNodeJs ? Boolean(process.stdout?.isTTY) : false;
};

export let stdout_tty_$q_ = _$n_stdout_tty_$q_;

export let _$n_read_stdin_line = (): CalcitEnumValue => {
  const injection = (globalThis as { __calcit_injections__?: CalcitHostInjections }).__calcit_injections__?.read_stdin_line;
  if (typeof injection === "function") {
    const res = injection();
    return res == null ? option_none() : option_some(String(res));
  }
  if (!inNodeJs) {
    return option_none();
  }
  const proc = process as typeof process & {
    getBuiltinModule?: (id: string) => { readSync?: (fd: number, buf: Uint8Array, offset: number, length: number, pos: number | null) => number } | undefined;
  };
  const fsMod = typeof proc.getBuiltinModule === "function" ? proc.getBuiltinModule("node:fs") : undefined;
  if (!fsMod || typeof fsMod.readSync !== "function") {
    return option_none();
  }
  const bytes: number[] = [];
  const buf = new Uint8Array(1);
  while (true) {
    let n = 0;
    try {
      n = fsMod.readSync(0, buf, 0, 1, null);
    } catch (err) {
      const code = (err as { code?: string } | null)?.code;
      if (code === "EOF") {
        n = 0;
      } else if (code === "EAGAIN") {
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
      return option_some(new TextDecoder("utf-8", { fatal: true, ignoreBOM: true }).decode(new Uint8Array(bytes)));
    }
    bytes.push(b);
  }
  if (bytes.length === 0) {
    return option_none();
  }
  return option_some(new TextDecoder("utf-8", { fatal: true, ignoreBOM: true }).decode(new Uint8Array(bytes)));
};

export let read_stdin_line = _$n_read_stdin_line;

/** Block for an integral millisecond duration and preserve host failures as Result values. */
export let _$n_wait_ms = (resultType: CalcitEnumDef, milliseconds: number, hostError: string): CalcitEnumValue => {
  const error = (message: string) => new CalcitEnumValue(newTag("err"), [message], resultType);
  const success = () => new CalcitEnumValue(newTag("ok"), [undefined], resultType);
  if (!Number.isInteger(milliseconds) || milliseconds < 0 || milliseconds > 4_294_967_295) {
    return error(`wait-ms expected an integer millisecond duration in 0..4294967295, got: ${milliseconds}`);
  }
  if (milliseconds === 0) {
    return success();
  }
  try {
    const injection = get_wait_injection();
    if (typeof injection === "function") {
      const outcome = injection(milliseconds);
      if (
        outcome != null &&
        (typeof outcome === "object" || typeof outcome === "function") &&
        typeof (outcome as PromiseLike<unknown>).then === "function"
      ) {
        void Promise.resolve(outcome).catch((_cause: unknown): void => {});
        return error(`${hostError}: wait_ms injection must complete synchronously`);
      }
      return success();
    }
    if (typeof SharedArrayBuffer === "undefined" || typeof Atomics.wait !== "function") {
      return error(`${hostError}: blocking wait is unavailable in this JavaScript host`);
    }
    Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, milliseconds);
    return success();
  } catch (cause) {
    return error(`${hostError}: ${cause instanceof Error ? cause.message : String(cause)}`);
  }
};

/** Fill a Buffer with Web Crypto and preserve expected failures as Result values. */
export let _$n_secure_random_bytes = (resultType: CalcitEnumDef, size: number, hostError: string): CalcitEnumValue => {
  const error = (message: string) => new CalcitEnumValue(newTag("err"), [message], resultType);
  if (!Number.isInteger(size) || size < 0 || size > 65_536) {
    return error(`secure-random-bytes expected an integer byte count in 0..65536, got: ${size}`);
  }
  if (globalThis.crypto?.getRandomValues == null) {
    return error(`${hostError}: Web Crypto getRandomValues is unavailable`);
  }
  try {
    const bytes = new Uint8Array(size);
    globalThis.crypto.getRandomValues(bytes);
    return new CalcitEnumValue(newTag("ok"), [bytes], resultType);
  } catch (cause) {
    return error(`${hostError}: ${cause instanceof Error ? cause.message : String(cause)}`);
  }
};

export let turn_tag = (x: CalcitValue): CalcitTag => {
  if (typeof x === "string") {
    return newTag(x);
  }
  if (x instanceof CalcitTag) {
    return x;
  }
  if (x instanceof CalcitSymbol) {
    return newTag(x.value);
  }
  console.error(x);
  throw new Error("Unexpected data for tag");
};

export let turn_symbol = (x: CalcitValue): CalcitSymbol => {
  if (typeof x === "string") {
    return new CalcitSymbol(x);
  }
  if (x instanceof CalcitSymbol) {
    return x;
  }
  if (x instanceof CalcitTag) {
    return new CalcitSymbol(x.value);
  }
  console.error(x);
  throw new Error("Unexpected data for symbol");
};

export let to_lispy_string = (...args: CalcitValue[]): string => {
  return args.map((x) => toString(x, true)).join(" ");
};

/** helper function for println, js only */
export let printable = (...args: CalcitValue[]): string => {
  return args.map((x) => x === null ? "" : toString(x, false)).join(" ");
};

// Unix epoch milliseconds from the system clock, which is not monotonic.
export let unix_time_ms = (): number => {
  const milliseconds = Date.now();
  if (milliseconds < 0) {
    throw new Error("unix-time-ms failed: system clock is before the Unix epoch");
  }
  return milliseconds;
};

// monotonic milliseconds since app start
export let monotonic_time_ms = (): number => {
  if (inNodeJs) {
    // uptime returns in seconds
    return process.uptime() * 1000;
  }
  // returns in milliseconds
  return performance.now();
};

export let quit_$x_ = (code: number): void => {
  if (!Number.isInteger(code) || code < 0 || code > 255) {
    throw new TypeError(`quit! expected an integer exit code in 0..255, got: ${code}`);
  }
  if (inNodeJs) {
    process.exit(code);
  } else {
    throw new Error(`quit!(${code})`);
  }
};

export let turn_string = (x: CalcitValue): string => {
  if (x === null) {
    throw new Error("&turn-string does not accept nil; Nil no longer implements ToString, convert Option with `.unwrap-or` or pass an explicit string");
  }
  if (typeof x === "string") {
    return x;
  }
  if (x instanceof CalcitTag) {
    return x.value;
  }
  if (x instanceof CalcitSymbol) {
    return x.value;
  }
  if (typeof x === "number") {
    return format_calcit_number(x);
  }
  if (typeof x === "boolean") {
    return x.toString();
  }
  console.error(x);
  throw new Error("Unexpected data to turn string");
};

export let identical_$q_ = (x: CalcitValue, y: CalcitValue): boolean => {
  return x === y;
};

export let starts_with_$q_ = (xs: CalcitValue, y: CalcitValue): boolean => {
  if (typeof xs === "string" && typeof y === "string") {
    return xs.startsWith(y);
  }
  if (xs instanceof CalcitTag && y instanceof CalcitTag) {
    return xs.value.startsWith(y.value);
  }
  if (xs instanceof CalcitTag && typeof y === "string") {
    return xs.value.startsWith(y);
  }
  throw new Error("expected strings or tags");
};
export let ends_with_$q_ = (xs: string, y: string): boolean => {
  return assertString(xs, "ends-with?").endsWith(assertString(y, "ends-with?"));
};

export let blank_$q_ = (x: string): boolean => {
  if (typeof x === "string") {
    return x.trim() === "";
  } else {
    throw new Error("Expected a string");
  }
};

export let _$n_str_$o_compare = (x: string, y: string) => {
  assertString(x, "&str:compare");
  assertString(y, "&str:compare");
  if (x < y) {
    return -1;
  }
  if (x > y) {
    return 1;
  }
  return 0;
};

export let arrayToList = (xs: Array<CalcitValue>): CalcitSliceList => {
  return new CalcitSliceList(xs ?? []);
};

export let listToArray = (xs: CalcitList | CalcitSliceList): Array<CalcitValue> => {
  if (xs instanceof CalcitList || xs instanceof CalcitSliceList) {
    return xs.toArray();
  }
  throw new Error("Expected list");
};

export let number_$q_ = (x: CalcitValue): boolean => {
  return typeof x === "number";
};
export let string_$q_ = (x: CalcitValue): boolean => {
  return typeof x === "string";
};
export let bool_$q_ = (x: CalcitValue): boolean => {
  return typeof x === "boolean";
};
export let nil_$q_ = (x: CalcitValue): boolean => {
  return x === null;
};
export let tag_$q_ = (x: CalcitValue): boolean => {
  return x instanceof CalcitTag;
};
export let symbol_$q_ = (x: CalcitValue): boolean => {
  return x instanceof CalcitSymbol;
};
export let map_$q_ = (x: CalcitValue): boolean => {
  return x instanceof CalcitSliceMap || x instanceof CalcitMap;
};
export let list_$q_ = (x: CalcitValue): boolean => {
  return x instanceof CalcitSliceList || x instanceof CalcitList;
};
export let set_$q_ = (x: CalcitValue): boolean => {
  return x instanceof CalcitSet;
};
export let fn_$q_ = (x: CalcitValue): boolean => {
  return typeof x === "function" && !isMethodValue(x);
};
export let ref_$q_ = (x: CalcitValue): boolean => {
  return x instanceof CalcitRef;
};
export let struct_$q_ = (x: CalcitValue): boolean => {
  if (x instanceof CalcitStructDef) {
    throw new Error("`struct?` now checks struct values; use `struct-def?` for a value produced by `defstruct`");
  }
  return x instanceof CalcitStructValue;
};
export let enum_$q_ = (x: CalcitValue): boolean => {
  if (x instanceof CalcitEnumDef) {
    throw new Error("`enum?` now checks enum values; use `enum-def?` for a value produced by `defenum`");
  }
  return x instanceof CalcitEnumValue;
};
export let buffer_$q_ = (x: CalcitValue): boolean => {
  return x instanceof Uint8Array;
};

export let _$n_str_$o_escape = (x: string) => JSON.stringify(assertString(x, "&str:escape"));

export type CalcitFileInjections = {
  exists?: (path: string) => unknown;
  read_bytes?: (path: string) => unknown;
  write_bytes?: (path: string, bytes: Uint8Array) => unknown;
  create_dir_all?: (path: string) => unknown;
  remove_file?: (path: string) => unknown;
  rename?: (from: string, to: string) => unknown;
  read_stdin?: (maximumBytes: number) => unknown;
  read_stdin_line?: () => unknown;
  read_file?: (path: string) => unknown;
  read_dir?: (path: string, recursive: boolean) => unknown;
  write_file?: (path: string, content: string) => unknown;
};

export type CalcitWaitInjections = {
  wait_ms?: (milliseconds: number) => unknown;
};

type CalcitHostInjections = CalcitFileInjections & CalcitWaitInjections;

const get_file_injection = <K extends keyof CalcitFileInjections>(name: K): NonNullable<CalcitFileInjections[K]> => {
  const injections = (globalThis as { __calcit_injections__?: CalcitHostInjections }).__calcit_injections__;
  const injection = injections?.[name];
  if (typeof injection !== "function") {
    throw new Error(`${name} is unavailable: the JavaScript host did not provide a __calcit_injections__.${name} function`);
  }
  return injection as NonNullable<CalcitFileInjections[K]>;
};

const get_wait_injection = (): CalcitWaitInjections["wait_ms"] =>
  (globalThis as { __calcit_injections__?: CalcitHostInjections }).__calcit_injections__?.wait_ms;

export let read_file = (path: string): string => {
  if (inNodeJs) {
    const content = get_file_injection("read_file")(path);
    if (typeof content !== "string") {
      throw new TypeError(`read_file injection expected a string result, got ${typeof content}`);
    }
    return content;
  } else {
    // no actual File API in browser
    const content = localStorage.getItem(path);
    if (content === null) {
      throw new Error(`read-file failed at ${path}: key not found in localStorage`);
    }
    return content;
  }
};

/** Read UTF-8 text and preserve host failures as nominal Result values. */
export let _$n_fs_read_text = (resultType: CalcitEnumDef, path: string, hostError: string): CalcitEnumValue => {
  try {
    return new CalcitEnumValue(newTag("ok"), [read_file(path)], resultType);
  } catch (cause) {
    const message = cause instanceof Error ? cause.message : String(cause);
    return new CalcitEnumValue(newTag("err"), [`${hostError}: ${message}`], resultType);
  }
};

const requireSyncFileResult = (value: unknown, operation: string): unknown => {
  if (value != null && typeof (value as PromiseLike<unknown>).then === "function") {
    void Promise.resolve(value).catch(() => {});
    throw new TypeError(`${operation} injection must complete synchronously`);
  }
  return value;
};

export let _$n_fs_read_bytes = (resultType: CalcitEnumDef, path: string, hostError: string): CalcitEnumValue => {
  try {
    const bytes = requireSyncFileResult(get_file_injection("read_bytes")(path), "read_bytes");
    if (!(bytes instanceof Uint8Array)) throw new TypeError("read_bytes injection must return Uint8Array");
    return new CalcitEnumValue(newTag("ok"), [new Uint8Array(bytes)], resultType);
  } catch (cause) {
    return new CalcitEnumValue(newTag("err"), [`${hostError}: ${cause instanceof Error ? cause.message : String(cause)}`], resultType);
  }
};

export let _$n_fs_write_bytes = (resultType: CalcitEnumDef, path: string, content: Uint8Array, hostError: string): CalcitEnumValue => {
  try {
    if (!(content instanceof Uint8Array)) throw new TypeError("write_bytes expects a Calcit Buffer");
    requireSyncFileResult(get_file_injection("write_bytes")(path, new Uint8Array(content)), "write_bytes");
    return new CalcitEnumValue(newTag("ok"), [undefined], resultType);
  } catch (cause) {
    return new CalcitEnumValue(newTag("err"), [`${hostError}: ${cause instanceof Error ? cause.message : String(cause)}`], resultType);
  }
};

export let _$n_fs_exists_$q_ = (path: string): boolean => {
  if (inNodeJs) {
    const exists = requireSyncFileResult(get_file_injection("exists")(path), "exists");
    if (typeof exists !== "boolean") throw new TypeError(`exists injection must return boolean, got ${typeof exists}`);
    return exists;
  }
  return localStorage.getItem(path) !== null;
};

export let _$n_fs_create_dir_all = (resultType: CalcitEnumDef, path: string, hostError: string): CalcitEnumValue => {
  try {
    if (path !== "") {
      requireSyncFileResult(get_file_injection("create_dir_all")(path), "create_dir_all");
    }
    return new CalcitEnumValue(newTag("ok"), [undefined], resultType);
  } catch (cause) {
    return new CalcitEnumValue(newTag("err"), [`${hostError}: ${cause instanceof Error ? cause.message : String(cause)}`], resultType);
  }
};

export let _$n_fs_remove_file = (resultType: CalcitEnumDef, path: string, hostError: string): CalcitEnumValue => {
  try {
    requireSyncFileResult(get_file_injection("remove_file")(path), "remove_file");
    return new CalcitEnumValue(newTag("ok"), [undefined], resultType);
  } catch (cause) {
    return new CalcitEnumValue(newTag("err"), [`${hostError}: ${cause instanceof Error ? cause.message : String(cause)}`], resultType);
  }
};

export let _$n_fs_rename = (resultType: CalcitEnumDef, from: string, to: string, hostError: string): CalcitEnumValue => {
  try {
    requireSyncFileResult(get_file_injection("rename")(from, to), "rename");
    return new CalcitEnumValue(newTag("ok"), [undefined], resultType);
  } catch (cause) {
    return new CalcitEnumValue(newTag("err"), [`${hostError}: ${cause instanceof Error ? cause.message : String(cause)}`], resultType);
  }
};

/** Read bounded stdin bytes through the explicit Node host boundary. */
export let _$n_read_stdin_text = (resultType: CalcitEnumDef, hostError: string): CalcitEnumValue => {
  if (!inNodeJs) {
    return new CalcitEnumValue(newTag("err"), ["read-stdin-text is unsupported in browser JavaScript hosts"], resultType);
  }
  try {
    const limit = 4 * 1024 * 1024;
    const bytes = get_file_injection("read_stdin")(limit + 1);
    if (!(bytes instanceof Uint8Array) || bytes.byteLength > limit) {
      return new CalcitEnumValue(newTag("err"), [hostError], resultType);
    }
    // Preserve a leading BOM as text, matching native and WASM decoding.
    const text = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true }).decode(bytes);
    return new CalcitEnumValue(newTag("ok"), [text], resultType);
  } catch {
    return new CalcitEnumValue(newTag("err"), [hostError], resultType);
  }
};
/** List immediate or recursive children as nominal filesystem paths and preserve host failures as Result values. */
export let _$n_fs_read_dir = (
  resultType: CalcitEnumDef,
  pathType: CalcitStructDef,
  path: string,
  hostError: string,
  recursive: boolean = false,
): CalcitEnumValue => {
  if (typeof recursive !== "boolean") {
    throw new TypeError(`&fs-read-dir expected a boolean recursive flag, got ${typeof recursive}`);
  }
  try {
    const paths = Array.from(read_dir(path, recursive).items()).map(
      (child) => new CalcitStructValue(pathType.name, pathType.fields, [child], pathType),
    );
    return new CalcitEnumValue(newTag("ok"), [new CalcitSliceList(paths)], resultType);
  } catch (cause) {
    const message = cause instanceof Error ? cause.message : String(cause);
    return new CalcitEnumValue(newTag("err"), [`${hostError}: ${message}`], resultType);
  }
};
export let read_dir = (path: string, recursive: boolean): CalcitSliceList => {
  if (!inNodeJs) {
    throw new Error("read_dir is unavailable in browser JavaScript hosts");
  }
  const paths = get_file_injection("read_dir")(path, recursive);
  if (!Array.isArray(paths) || !paths.every((item) => typeof item === "string")) {
    throw new TypeError("read_dir injection expected an array of strings");
  }
  return new CalcitSliceList([...paths].sort());
};
export let write_file = (path: string, content: string): void => {
  if (inNodeJs) {
    get_file_injection("write_file")(path, content);
  } else {
    // no actual File API in browser
    localStorage.setItem(path, content);
  }
};

/** Write UTF-8 text and preserve host failures as nominal Result values. */
export let _$n_fs_write_text = (
  resultType: CalcitEnumDef,
  path: string,
  content: string,
  hostError: string,
): CalcitEnumValue => {
  try {
    write_file(path, content);
    return new CalcitEnumValue(newTag("ok"), [undefined], resultType);
  } catch (cause) {
    const message = cause instanceof Error ? cause.message : String(cause);
    return new CalcitEnumValue(newTag("err"), [`${hostError}: ${message}`], resultType);
  }
};

export let parse_cirru = (code: string): CalcitCirruQuote => {
  return new CalcitCirruQuote(parse(code));
};

let try_parse_with_result = (
  resultType: CalcitEnumDef,
  code: CalcitValue,
  procName: string,
  parser: (text: string) => CalcitValue,
): CalcitEnumValue => {
  if (!(resultType instanceof CalcitEnumDef)) {
    throw new TypeError(`${procName} expected the Result enum definition`);
  }
  if (typeof code !== "string") {
    throw new TypeError(`${procName} expected a string, got: ${toString(code, true)}`);
  }
  try {
    return new CalcitEnumValue(newTag("ok"), [parser(code)], resultType);
  } catch (cause) {
    const message = cause instanceof Error ? cause.message : String(cause);
    return new CalcitEnumValue(newTag("err"), [message], resultType);
  }
};

/** Parse Cirru text into Result<CirruQuote, String> without throwing syntax errors. */
export let _$n_try_parse_cirru = (resultType: CalcitEnumDef, code: string): CalcitEnumValue => {
  return try_parse_with_result(resultType, code, "&try-parse-cirru", (text) => parse_cirru(text));
};

// for JavaScript, it's same as parse_cirru
export let parse_cirru_list = (code: string): CalcitList => {
  return to_calcit_data(parse(code), true) as CalcitList;
};

/** Parse Cirru text into Result<List<CirruNode>, String> without throwing syntax errors. */
export let _$n_try_parse_cirru_list = (resultType: CalcitEnumDef, code: string): CalcitEnumValue => {
  return try_parse_with_result(resultType, code, "&try-parse-cirru-list", (text) => parse_cirru_list(text));
};

export let parse_cirru_edn = (code: string, options: CalcitValue) => {
  let nodes = parse(code);
  if (nodes.length === 1) {
    return extract_cirru_edn(nodes[0], options);
  } else {
    throw new Error(`Expected EDN in a single node, got ${nodes.length}`);
  }
};

/** Parse Cirru EDN text into closed Result<EdnValue, String> without throwing syntax errors. */
export let _$n_try_parse_edn_value = (resultType: CalcitEnumDef, ednValueType: CalcitEnumDef, code: string): CalcitEnumValue => {
  if (!(ednValueType instanceof CalcitEnumDef)) {
    throw new Error(`&try-parse-edn-value expected EdnValue enum definition, got: ${toString(ednValueType, true)}`);
  }
  return try_parse_with_result(resultType, code, "&try-parse-edn-value", (text) => {
    let nodes = parse(text);
    if (nodes.length !== 1) {
      throw new Error(`Expected EDN in a single node, got ${nodes.length}`);
    }
    return extract_edn_value(nodes[0], ednValueType);
  });
};

type DataShapeNode =
  | { kind: "nil" | "unit" | "bool" | "number" | "string" | "symbol" | "tag" | "buffer" | "cirru-quote" | "ffi-resource" | "dynamic" }
  | { kind: "numeric"; target: string }
  | { kind: "list" | "set" | "ref"; inner: number }
  | { kind: "tuple"; items: number[] }
  | { kind: "map"; key: number; value: number }
  | { kind: "map-option"; nominal: CalcitEnumDef; inner: number }
  | { kind: "struct"; nominal: CalcitStructDef; fields: Array<[string, number]> }
  | { kind: "enum"; nominal: CalcitEnumDef; variants: Array<{ tag: string; payload: number[] }> }
  | { kind: "union"; name: string; members: number[] };

type DataShapeGraph = {
  version: number;
  root: number;
  fingerprint: string;
  nodes: DataShapeNode[];
};

const same_nominal_struct = (actual: CalcitStructDef, expected: CalcitStructDef): boolean =>
  actual === expected || (actual != null && expected != null && expected.definitionRef != null &&
    actual.definitionRef === expected.definitionRef && actual.name.value === expected.name.value &&
    actual.fields.length === expected.fields.length && actual.fields.every((field, idx) =>
      field.value === expected.fields[idx].value && _$n__$e_(actual.fieldTypes[idx], expected.fieldTypes[idx])) &&
    actual.generics.length === expected.generics.length &&
    actual.generics.every((generic, idx) => _$n__$e_(generic, expected.generics[idx])) &&
    _$n__$e_(actual.whereBounds, expected.whereBounds));

const same_nominal_enum = (actual: CalcitEnumDef, expected: CalcitEnumDef): boolean =>
  actual === expected || (actual != null && expected != null &&
    same_nominal_struct(actual.prototype.structRef, expected.prototype.structRef) &&
    _$n__$e_(actual.prototype, expected.prototype));

/** Validate existing data without the decoder's map conversion or Option lifting. */
export function validate_data_shape(input: CalcitValue, graph: DataShapeGraph): boolean {
  if (graph.version !== 3) throw new Error(`validate-data-shape expected ABI version 3, got ${graph.version}`);
  // A ref can hold itself. Meeting the same ref at the same node again is accepted, which keeps the check finite.
  const visiting = new Map<CalcitRef, Set<number>>();
  const check = (value: CalcitValue, nodeId: number, depth: number): boolean => {
    if (depth > 1024) return false;
    const node = graph.nodes[nodeId];
    if (node == null) return false;
    switch (node.kind) {
      case "dynamic": return true;
      case "nil": return value === null;
      case "unit": return value === undefined;
      case "bool": return typeof value === "boolean";
      case "number": return typeof value === "number";
      case "numeric": return typeof value === "number" && _$n_number_$o_fits_$q_(value, newTag(node.target));
      case "string": return typeof value === "string";
      case "symbol": return value instanceof CalcitSymbol;
      case "tag": return value instanceof CalcitTag;
      // Non-copying shape guards must stay aligned with `buffer?` / `&buffer:*` (`instanceof Uint8Array`);
      // cross-realm Uint8Arrays enter only through copying decoders (`decode_typed_edn_node` -> `isolateCalcitBuffer`).
      case "buffer": return value instanceof Uint8Array;
      case "cirru-quote": return value instanceof CalcitCirruQuote;
      case "ffi-resource": return false;
      case "list": {
        if (!(value instanceof CalcitList || value instanceof CalcitSliceList)) return false;
        for (const item of value.items()) if (!check(item, node.inner, depth + 1)) return false;
        return true;
      }
      case "tuple": {
        if (!(value instanceof CalcitList || value instanceof CalcitSliceList)) return false;
        const items = Array.from(value.items());
        return items.length === node.items.length && node.items.every((child, idx) => check(items[idx], child, depth + 1));
      }
      case "set": return value instanceof CalcitSet && value.values().every(item => check(item, node.inner, depth + 1));
      case "map": return (value instanceof CalcitMap || value instanceof CalcitSliceMap) && value.pairs().every(([key, item]) =>
        check(key, node.key, depth + 1) && check(item, node.value, depth + 1));
      case "ref": {
        if (!(value instanceof CalcitRef)) return false;
        let seen = visiting.get(value);
        if (seen?.has(node.inner)) return true;
        if (seen == null) {
          seen = new Set();
          visiting.set(value, seen);
        }
        seen.add(node.inner);
        try {
          return check(value.value, node.inner, depth + 1);
        } finally {
          seen.delete(node.inner);
        }
      }
      case "struct": return value instanceof CalcitStructValue && same_nominal_struct(value.structRef, node.nominal) &&
        value.values.length === node.fields.length && node.fields.every(([name, child], idx) =>
          value.fields[idx]?.value === name && check(value.values[idx], child, depth + 1));
      case "map-option":
      case "enum": {
        if (!(value instanceof CalcitEnumValue) || value.enumPrototype == null ||
          !same_nominal_enum(value.enumPrototype, node.nominal) || !(value.tag instanceof CalcitTag)) return false;
        if (node.kind === "map-option") {
          return value.tag.value === "none" ? value.extra.length === 0 : value.tag.value === "some" &&
            value.extra.length === 1 && check(value.extra[0], node.inner, depth + 1);
        }
        const tag = value.tag.value;
        const variant = node.variants.find(candidate => candidate.tag === tag);
        return variant != null && value.extra.length === variant.payload.length &&
          variant.payload.every((child, idx) => check(value.extra[idx], child, depth + 1));
      }
      case "union": return node.members.some(member => check(value, member, depth + 1));
    }
  };
  return check(input, graph.root, 0);
}

const typed_edn_kind = (value: any): string => {
  if (value === null) return "nil";
  if (value === undefined) return "unit";
  if (typeof value === "boolean") return "bool";
  if (typeof value === "number") return "number";
  if (typeof value === "string") return "string";
  if (value instanceof CalcitSymbol) return "symbol";
  if (value instanceof CalcitTag) return "tag";
  if (value instanceof CalcitList || value instanceof CalcitSliceList) return "list";
  if (value instanceof CalcitMap || value instanceof CalcitSliceMap || value instanceof TypedEdnMapView) return "map";
  if (value instanceof CalcitSet || value instanceof TypedEdnSetView) return "set";
  if (value instanceof CalcitStructValue) return "struct";
  if (value instanceof CalcitEnumValue) return "enum";
  if (value instanceof CalcitRef) return "atom";
  if (value instanceof CalcitCirruQuote) return "cirru-quote";
  if (isUint8ArrayView(value)) return "buffer";
  return "unsupported";
};

const typed_edn_error = (path: string, message: string): never => {
  throw new Error(`parse-cirru-edn-as failed at ${path}: ${message}`);
};

const enum_prototype_name = (value: CalcitEnumDef | CalcitStructValue): string => {
  return value instanceof CalcitEnumDef ? value.name() : value.name.value;
};

/** Shallow runtime-kind test that selects a union member. Typed Cirru EDN
 * names nominal values; runtime maps compare definitions. */
const union_member_matches = (node: DataShapeNode, input: any, byIdentity: boolean): boolean => {
  switch (node.kind) {
    case "number":
    case "numeric": return typeof input === "number";
    case "bool": return typeof input === "boolean";
    case "string": return typeof input === "string";
    case "symbol": return input instanceof CalcitSymbol;
    case "tag": return input instanceof CalcitTag;
    case "buffer": return isUint8ArrayView(input);
    case "cirru-quote": return input instanceof CalcitCirruQuote;
    case "list":
    case "tuple": return input instanceof CalcitList || input instanceof CalcitSliceList;
    case "set": return input instanceof CalcitSet || input instanceof TypedEdnSetView;
    case "map": return input instanceof CalcitMap || input instanceof CalcitSliceMap || input instanceof TypedEdnMapView;
    case "ref": return input instanceof CalcitRef;
    case "struct":
      return input instanceof CalcitStructValue &&
        (byIdentity ? same_nominal_struct(input.structRef, node.nominal) : input.name.value === node.nominal.name.value);
    // `decode-map-as` builds an open shape where `Option T` is a `map-option` node.
    case "enum":
    case "map-option":
      return input instanceof CalcitEnumValue && input.enumPrototype != null &&
        (byIdentity ? same_nominal_enum(input.enumPrototype, node.nominal) : enum_prototype_name(input.enumPrototype) === node.nominal.name());
    default: return false;
  }
};

const union_description = (graph: DataShapeGraph, node: { name: string; members: number[] }): string => {
  const kinds = node.members.map((member) => {
    const child = graph.nodes[member];
    if (child?.kind === "struct") return `struct :${child.nominal.name.value}`;
    if (child?.kind === "enum") return `enum :${child.nominal.name()}`;
    return child?.kind ?? `#${member}`;
  });
  return `union :${node.name} (${kinds.join(" | ")})`;
};

/** Try the members whose runtime kind matches, in declaration order; with
 * `mapToStruct`, a runtime map then reaches struct members. */
const decode_union_node = (
  graph: DataShapeGraph,
  node: { name: string; members: number[] },
  input: any,
  path: string,
  decodeMember: (member: number) => any,
  fail: (path: string, message: string) => never,
  byIdentity: boolean,
  mapToStruct: boolean
): any => {
  const exact = node.members.filter((member) => union_member_matches(graph.nodes[member], input, byIdentity));
  const fallback = node.members.filter((member) => {
    if (exact.includes(member)) return false;
    const child = graph.nodes[member];
    if (child == null) return false;
    if (mapToStruct && (input instanceof CalcitMap || input instanceof CalcitSliceMap || input instanceof TypedEdnMapView) && child.kind === "struct") {
      return true;
    }
    if (!byIdentity && child.kind === "enum") {
      const isEdnValue = (child.nominal as any).definitionRef === "calcit.core/EdnValue" || child.nominal.name() === "EdnValue";
      if (!isEdnValue) {
        if (input instanceof CalcitEnumValue && input.enumPrototype == null && (input as any).sourceEnumName == null) return true;
        if (input instanceof CalcitTag) return true;
        if ((input instanceof CalcitList || input instanceof CalcitSliceList) && input.len() >= 1 && input.get(0) instanceof CalcitTag) return true;
      }
    }
    if (child.kind === "map-option") return true;
    return false;
  });
  let firstError: unknown = null;
  for (const member of [...exact, ...fallback]) {
    try {
      return decodeMember(member);
    } catch (error) {
      if (error instanceof Error && error.message.includes("decode nesting exceeds")) throw error;
      if (firstError == null) firstError = error;
    }
  }
  if (firstError != null) throw firstError;
  return fail(path, `expected ${union_description(graph, node)}, got ${typed_edn_kind(input)}`);
};

type DecodeFailMemo = WeakMap<object, Map<number, string>>;

const extract_fail_suffix_and_msg = (errMsg: string, path: string): string | null => {
  const idx = errMsg.indexOf(` failed at ${path}`);
  if (idx < 0) return null;
  return errMsg.slice(idx + ` failed at ${path}`.length);
};

const decode_typed_edn_node = (
  graph: DataShapeGraph,
  nodeId: number,
  input: any,
  path: string,
  depth: number,
  fail = typed_edn_error,
  failed: DecodeFailMemo = new WeakMap()
): any => {
  if (depth > 1024) fail(path, "decode nesting exceeds 1024");
  const isObj = input !== null && typeof input === "object";
  if (isObj) {
    const cached = failed.get(input)?.get(nodeId);
    if (cached != null) {
      const colonIdx = cached.indexOf(": ");
      if (colonIdx >= 0) {
        return fail(`${path}${cached.slice(0, colonIdx)}`, cached.slice(colonIdx + 2));
      }
    }
  }
  try {
    return decode_typed_edn_node_uncached(graph, nodeId, input, path, depth, fail, failed);
  } catch (err) {
    if (isObj && err instanceof Error && !err.message.includes("decode nesting exceeds")) {
      const tail = extract_fail_suffix_and_msg(err.message, path);
      if (tail != null) {
        let perObj = failed.get(input);
        if (!perObj) {
          perObj = new Map();
          failed.set(input, perObj);
        }
        perObj.set(nodeId, tail);
      }
    }
    throw err;
  }
};

const decode_typed_edn_node_uncached = (
  graph: DataShapeGraph,
  nodeId: number,
  input: any,
  path: string,
  depth: number,
  fail = typed_edn_error,
  failed: DecodeFailMemo
): any => {
  const node = graph.nodes[nodeId];
  if (node == null) fail(path, `invalid data shape node #${nodeId}`);

  switch (node.kind) {
    case "nil":
      if (input === null) return null;
      return fail(path, `expected nil, got ${typed_edn_kind(input)}`);
    case "unit":
      if (input === undefined) return input;
      return fail(path, `expected &unit, got ${typed_edn_kind(input)}`);
    case "bool":
      if (typeof input === "boolean") return input;
      return fail(path, `expected bool, got ${typed_edn_kind(input)}`);
    case "number":
      if (typeof input === "number") return input;
      return fail(path, `expected number, got ${typed_edn_kind(input)}`);
    case "numeric":
      if (typeof input !== "number") return fail(path, `expected ${node.target}, got ${typed_edn_kind(input)}`);
      if (_$n_number_$o_fits_$q_(input, newTag(node.target))) return input;
      return fail(path, `number ${input} does not fit ${node.target}`);
    case "string":
      if (typeof input === "string") return input;
      return fail(path, `expected string, got ${typed_edn_kind(input)}`);
    case "symbol":
      if (input instanceof CalcitSymbol) return input;
      return fail(path, `expected symbol, got ${typed_edn_kind(input)}`);
    case "tag":
      if (input instanceof CalcitTag) return input;
      return fail(path, `expected tag, got ${typed_edn_kind(input)}`);
    case "buffer":
      if (isUint8ArrayView(input)) return isolateCalcitBuffer(input);
      return fail(path, `expected buffer, got ${typed_edn_kind(input)}`);
    case "cirru-quote":
      if (input instanceof CalcitCirruQuote) return input;
      return fail(path, `expected cirru-quote, got ${typed_edn_kind(input)}`);
    case "ffi-resource":
      return fail(path, `expected ffi-resource, got ${typed_edn_kind(input)}`);
    case "list": {
      if (!(input instanceof CalcitList || input instanceof CalcitSliceList)) {
        return fail(path, `expected list, got ${typed_edn_kind(input)}`);
      }
      const values = Array.from(input.items()).map((value, idx) =>
        decode_typed_edn_node(graph, node.inner, value, `${path}[${idx}]`, depth + 1, fail, failed)
      );
      return new CalcitSliceList(values);
    }
    case "tuple": {
      if (!(input instanceof CalcitList || input instanceof CalcitSliceList)) {
        return fail(path, `expected tuple, got ${typed_edn_kind(input)}`);
      }
      const items = Array.from(input.items());
      if (items.length !== node.items.length) {
        return fail(path, `expected tuple of ${node.items.length} items, got ${items.length}`);
      }
      return new CalcitSliceList(node.items.map((child, idx) =>
        decode_typed_edn_node(graph, child, items[idx], `${path}[${idx}]`, depth + 1, fail, failed)
      ));
    }
    case "set": {
      if (!(input instanceof CalcitSet || input instanceof TypedEdnSetView)) {
        return fail(path, `expected set, got ${typed_edn_kind(input)}`);
      }
      const values: any[] = [];
      const inputValues = input instanceof TypedEdnSetView ? input.items : input.values();
      inputValues.forEach((value) => {
        const itemPath = `${path}.item`;
        const decoded = decode_typed_edn_node(graph, node.inner, value, itemPath, depth + 1, fail, failed);
        if (values.some((existing) => _$n__$e_(existing, decoded))) {
          fail(itemPath, "duplicate decoded set value");
        }
        values.push(decoded);
      });
      return new CalcitSet(values);
    }
    case "map": {
      if (!(input instanceof CalcitMap || input instanceof CalcitSliceMap || input instanceof TypedEdnMapView)) {
        return fail(path, `expected map, got ${typed_edn_kind(input)}`);
      }
      const entries: any[] = [];
      const sourceEntries = input instanceof TypedEdnMapView ? input.entries : input.pairs();
      sourceEntries.forEach(([key, value]) => {
        const keyPath = `${path}.key`;
        const decodedKey = decode_typed_edn_node(graph, node.key, key, keyPath, depth + 1, fail, failed);
        for (let idx = 0; idx < entries.length; idx += 2) {
          if (_$n__$e_(entries[idx], decodedKey)) {
            fail(keyPath, "duplicate decoded map key");
          }
        }
        const decodedValue = decode_typed_edn_node(graph, node.value, value, `${path}.value`, depth + 1, fail, failed);
        entries.push(decodedKey, decodedValue);
      });
      return new CalcitSliceMap(entries);
    }
    case "map-option": {
      if (input instanceof CalcitEnumValue) {
        const innerHasOptVariant = (idx: number, vName: string): boolean => {
          const n = graph.nodes[idx];
          if (n == null) return false;
          if (n.kind === "ref") return innerHasOptVariant(n.inner, vName);
          if (n.kind === "enum") return n.variants.some((vr) => vr.tag === vName);
          if (n.kind === "union") return n.members.some((m) => innerHasOptVariant(m, vName));
          return false;
        };
        const explicitName = input.enumPrototype != null
          ? enum_prototype_name(input.enumPrototype)
          : ((input as any).sourceEnumName ?? null);
        const isExplicitOpt = explicitName != null
          ? (explicitName === "Option" || explicitName === "calcit.core/Option")
          : (input.tag instanceof CalcitTag
            && ((input.tag.value === "none" && input.extra.length === 0) || (input.tag.value === "some" && input.extra.length === 1))
            && !innerHasOptVariant(node.inner, input.tag.value));
        if (isExplicitOpt) {
          if (!(input.tag instanceof CalcitTag)) return fail(path, "Option variant is not a tag");
          if (input.tag.value === "none" && input.extra.length === 0) {
            return new CalcitEnumValue(newTag("none"), [], node.nominal);
          }
          if (input.tag.value === "some" && input.extra.length === 1) {
            const val = decode_typed_edn_node(graph, node.inner, input.extra[0], path, depth + 1, fail, failed);
            return new CalcitEnumValue(newTag("some"), [val], node.nominal);
          }
          return fail(path, "invalid Option value");
        }
      }
      if (input === null) {
        try {
          const val = decode_typed_edn_node(graph, node.inner, input, path, depth + 1, fail, failed);
          return new CalcitEnumValue(newTag("some"), [val], node.nominal);
        } catch (err) {
          if (err instanceof Error && err.message.includes("decode nesting exceeds")) throw err;
          return new CalcitEnumValue(newTag("none"), [], node.nominal);
        }
      }
      return new CalcitEnumValue(
        newTag("some"),
        [decode_typed_edn_node(graph, node.inner, input, path, depth + 1, fail, failed)],
        node.nominal
      );
    }
    case "ref":
      if (!(input instanceof CalcitRef)) return fail(path, `expected atom, got ${typed_edn_kind(input)}`);
      return ref(decode_typed_edn_node(graph, node.inner, input.value, `${path}.value`, depth + 1, fail, failed));
    case "struct": {
      let entryPairs: Array<[string, any]> = [];
      if (input instanceof CalcitStructValue) {
        const expectedShort = node.nominal.name.value;
        const expectedFull = node.nominal.definitionRef;
        if (input.name.value !== expectedShort && (expectedFull == null || input.name.value !== expectedFull)) {
          return fail(path, `expected struct :${expectedShort}, got struct :${input.name.value}`);
        }
        entryPairs = input.fields.map((field, idx) => [field.value, input.values[idx]]);
      } else if (input instanceof CalcitMap || input instanceof CalcitSliceMap || input instanceof TypedEdnMapView) {
        const rawEntries = input instanceof TypedEdnMapView ? input.entries : input.pairs();
        for (const [k, v] of rawEntries) {
          const keyName = k instanceof CalcitTag ? k.value : typeof k === "string" ? k : null;
          if (keyName == null) {
            return fail(path, "struct map keys must be tags or strings");
          }
          entryPairs.push([keyName, v]);
        }
      } else {
        return fail(path, `expected struct :${node.nominal.name.value}, got ${typed_edn_kind(input)}`);
      }
      const expectedNames = node.fields.map(([name]) => name);
      const requiredNames = node.fields
        .filter(([name, fNodeIdx]) => {
          if (graph.nodes[fNodeIdx]?.kind === "map-option") return false;
          const declIdx = node.nominal.fields.findIndex((f) => f.value === name);
          return !(declIdx >= 0 && (node.nominal as any).fieldDefaults?.[declIdx] != null);
        })
        .map(([name]) => name);
      const actualNames = entryPairs.map(([name]) => name);
      const seen = new Set<string>();
      const dups = new Set<string>();
      for (const n of actualNames) {
        if (seen.has(n)) dups.add(n);
        seen.add(n);
      }
      if (dups.size > 0) {
        return fail(path, `struct :${node.nominal.name.value} has duplicate fields [${Array.from(dups).sort().join(", ")}]`);
      }
      const missing = requiredNames.filter((name) => !seen.has(name)).sort();
      const unknown = actualNames.filter((name) => !expectedNames.includes(name)).sort();
      if (missing.length > 0 || unknown.length > 0) {
        return fail(
          path,
          `struct :${node.nominal.name.value} fields mismatch; missing [${missing.join(", ")}], unknown [${unknown.join(", ")}]`
        );
      }
      const entryLookup = new Map<string, any>(entryPairs);
      const decodedFields = new Map<string, CalcitValue>();
      node.fields.forEach(([name, fieldNode]) => {
        if (entryLookup.has(name)) {
          decodedFields.set(name, decode_typed_edn_node(graph, fieldNode, entryLookup.get(name), `${path}.${name}`, depth + 1, fail, failed));
        } else {
          const fn = graph.nodes[fieldNode];
          if (fn?.kind === "map-option") {
            decodedFields.set(name, new CalcitEnumValue(newTag("none"), [], fn.nominal));
          } else {
            const declIdx = node.nominal.fields.findIndex((f) => f.value === name);
            const defaultVal = declIdx >= 0 ? (node.nominal as any).fieldDefaults?.[declIdx] : null;
            if (defaultVal == null) {
              return fail(path, `struct :${node.nominal.name.value} is missing required field :${name}`);
            }
            decodedFields.set(name, defaultVal);
          }
        }
      });
      if (decodedFields.size !== node.nominal.fields.length) {
        return fail(path, `struct :${node.nominal.name.value} decoder fields do not match its nominal declaration`);
      }
      const values = node.nominal.fields.map((field) => {
        if (!decodedFields.has(field.value)) {
          return fail(path, `struct :${node.nominal.name.value} is missing declared field :${field.value}`);
        }
        return decodedFields.get(field.value)!;
      });
      return new CalcitStructValue(node.nominal.name, node.nominal.fields, values, node.nominal);
    }
    case "enum": {
      const expectedFull = (node.nominal as any).definitionRef;
      const isEdnValue = expectedFull === "calcit.core/EdnValue" || node.nominal.name() === "EdnValue";
      let tagValue: string | null = null;
      let rawExtra: any[] = [];
      if (input instanceof CalcitEnumValue) {
        const actualEnumName = input.enumPrototype != null
          ? enum_prototype_name(input.enumPrototype)
          : ((input as any).sourceEnumName ?? null);
        if (actualEnumName != null) {
          if (actualEnumName !== node.nominal.name() && (expectedFull == null || actualEnumName !== expectedFull)) {
            return fail(path, `expected enum :${node.nominal.name()}, got enum :${actualEnumName}`);
          }
        } else if (isEdnValue) {
          return fail(path, "cannot decode anonymous-enum into calcit.core/EdnValue");
        }
        if (!(input.tag instanceof CalcitTag)) {
          return fail(path, `enum :${node.nominal.name()} variant must be a tag`);
        }
        tagValue = input.tag.value;
        rawExtra = input.extra;
      } else if (!isEdnValue && input instanceof CalcitTag) {
        tagValue = input.value;
        rawExtra = [];
      } else if (!isEdnValue && (input instanceof CalcitList || input instanceof CalcitSliceList) && input.len() >= 1 && input.get(0) instanceof CalcitTag) {
        const items = Array.from(input.items());
        tagValue = (items[0] as CalcitTag).value;
        rawExtra = items.slice(1);
      } else {
        return fail(path, `expected enum :${node.nominal.name()}, got ${typed_edn_kind(input)}`);
      }
      const variant = node.variants.find((candidate) => candidate.tag === tagValue);
      if (variant == null) {
        return fail(path, `enum :${node.nominal.name()} has no variant :${tagValue}`);
      }
      if (variant.payload.length !== rawExtra.length) {
        return fail(
          path,
          `enum :${node.nominal.name()} variant :${variant.tag} expects ${variant.payload.length} payload(s), got ${rawExtra.length}`
        );
      }
      const values = variant.payload.map((payloadNode, idx) =>
        decode_typed_edn_node(graph, payloadNode, rawExtra[idx], `${path}.payload[${idx}]`, depth + 1, fail, failed)
      );
      return new CalcitEnumValue(newTag(variant.tag), values, node.nominal);
    }
    case "union":
      return decode_union_node(
        graph,
        node,
        input,
        path,
        (member) => decode_typed_edn_node(graph, member, input, path, depth + 1, fail, failed),
        fail,
        false,
        true
      );
    default:
      return fail(path, `invalid data shape node kind: ${(node as any).kind}`);
  }
};

export let parse_cirru_edn_as = (code: string, graph: DataShapeGraph): CalcitValue => {
  if (typeof code !== "string") throw new Error(`parse-cirru-edn-as expected a string, got ${typed_edn_kind(code)}`);
  if (graph.version !== 3) throw new Error(`parse-cirru-edn-as expected data shape ABI version 3, got ${graph.version}`);
  if (typeof graph.fingerprint !== "string" || graph.fingerprint.length === 0) {
    throw new Error("parse-cirru-edn-as expected a non-empty data shape fingerprint");
  }
  const enumOptions: CalcitValue[] = [];
  for (const node of graph.nodes) {
    if (node.kind === "enum" || node.kind === "map-option") {
      enumOptions.push(newTag(node.nominal.name()), node.nominal);
      const fullRef = (node.nominal as any).definitionRef;
      if (typeof fullRef === "string" && fullRef.length > 0 && fullRef !== node.nominal.name()) {
        enumOptions.push(newTag(fullRef), node.nominal);
      }
    }
  }

  let input: any;
  try {
    const nodes = parse(code);
    if (nodes.length !== 1) throw new Error(`expected EDN in a single node, got ${nodes.length}`);
    input = extract_cirru_edn_for_typed(nodes[0], new CalcitSliceMap(enumOptions));
  } catch (error) {
    const message = error instanceof Error ? error.message : `${error}`;
    throw new Error(`parse-cirru-edn-as failed to parse Cirru EDN: ${message}`);
  }
  return decode_typed_edn_node(graph, graph.root, input, "$", 0) as CalcitValue;
};

const map_decode_error = (path: string, message: string): never => {
  throw new Error(`decode-map-as failed at ${path}: ${message}`);
};

const decode_runtime_map_node = (
  graph: DataShapeGraph,
  nodeId: number,
  input: any,
  path: string,
  depth: number,
  failed: DecodeFailMemo = new WeakMap()
): any => {
  if (depth > 1024) map_decode_error(path, "decode nesting exceeds 1024");
  const isObj = input !== null && typeof input === "object";
  if (isObj) {
    const cached = failed.get(input)?.get(nodeId);
    if (cached != null) {
      const colonIdx = cached.indexOf(": ");
      if (colonIdx >= 0) {
        return map_decode_error(`${path}${cached.slice(0, colonIdx)}`, cached.slice(colonIdx + 2));
      }
    }
  }
  try {
    return decode_runtime_map_node_uncached(graph, nodeId, input, path, depth, failed);
  } catch (err) {
    if (isObj && err instanceof Error && !err.message.includes("decode nesting exceeds")) {
      const tail = extract_fail_suffix_and_msg(err.message, path);
      if (tail != null) {
        let perObj = failed.get(input);
        if (!perObj) {
          perObj = new Map();
          failed.set(input, perObj);
        }
        perObj.set(nodeId, tail);
      }
    }
    throw err;
  }
};

const decode_runtime_map_node_uncached = (
  graph: DataShapeGraph,
  nodeId: number,
  input: any,
  path: string,
  depth: number,
  failed: DecodeFailMemo
): any => {
  const node = graph.nodes[nodeId];
  if (node == null) map_decode_error(path, `invalid data shape node #${nodeId}`);

  switch (node.kind) {
    case "dynamic":
      return input;
    case "map-option": {
      if (input instanceof CalcitEnumValue && input.enumPrototype != null) {
        const sameOption = same_nominal_enum(input.enumPrototype, node.nominal);
        if (!sameOption && input.enumPrototype.name() === node.nominal.name()) {
          map_decode_error(path, `expected Option enum :${node.nominal.name()}, got incompatible enum definition`);
        }
        if (sameOption) {
          const tag: CalcitValue = input.tag;
          if (!(tag instanceof CalcitTag)) map_decode_error(path, "Option variant is not a tag");
          const tag_name = (tag as CalcitTag).value;
          if (tag_name === "none" && input.extra.length === 0) {
            return input.enumPrototype === node.nominal ? input : new CalcitEnumValue(tag as CalcitTag, [], node.nominal);
          }
          if (tag_name === "some" && input.extra.length === 1) {
            const value = decode_runtime_map_node(graph, node.inner, input.extra[0], path, depth + 1, failed);
            return input.enumPrototype === node.nominal && Object.is(value, input.extra[0])
              ? input
              : new CalcitEnumValue(tag as CalcitTag, [value], node.nominal);
          }
          return map_decode_error(path, "invalid Option value");
        }
      }
      return new CalcitEnumValue(newTag("some"), [decode_runtime_map_node(graph, node.inner, input, path, depth + 1, failed)], node.nominal);
    }
    case "struct": {
      if (input instanceof CalcitStructValue) {
        if (!same_nominal_struct(input.structRef, node.nominal)) {
          map_decode_error(path, `expected nominal struct :${node.nominal.name.value}, got :${input.structRef.name.value}`);
        }
        if (input.name.value !== node.nominal.name.value || input.fields.length !== node.fields.length || input.values.length !== node.fields.length) {
          map_decode_error(path, `struct :${node.nominal.name.value} fields do not match its nominal declaration`);
        }
        const values = node.fields.map(([field, child], idx) => {
          if (input.fields[idx]?.value !== field) {
            map_decode_error(path, `struct :${node.nominal.name.value} field #${idx} does not match :${field}`);
          }
          return decode_runtime_map_node(graph, child, input.values[idx], `${path}.${field}`, depth + 1, failed);
        });
        if (values.every((value, idx) => Object.is(value, input.values[idx]))) return input;
        return new CalcitStructValue(node.nominal.name, node.nominal.fields, values, node.nominal);
      }
      if (!(input instanceof CalcitMap || input instanceof CalcitSliceMap)) {
        return map_decode_error(path, `expected map for struct :${node.nominal.name.value}, got ${typed_edn_kind(input)}`);
      }
      const entries = new Map<string, any>();
      input.pairs().forEach(([key, value]) => {
        const name = key instanceof CalcitTag ? key.value : typeof key === "string" ? key : null;
        if (name == null) map_decode_error(path, "struct map keys must be tags or strings");
        if (!node.fields.some(([field]) => field === name)) {
          map_decode_error(path, `struct :${node.nominal.name.value} has unknown field :${name}`);
        }
        if (entries.has(name)) map_decode_error(path, `struct :${node.nominal.name.value} has duplicate field :${name}`);
        entries.set(name, value);
      });
      const decoded = new Map<string, any>();
      node.fields.forEach(([field, child]) => {
        if (entries.has(field)) {
          decoded.set(field, decode_runtime_map_node(graph, child, entries.get(field), `${path}.${field}`, depth + 1, failed));
        } else {
          const fieldNode = graph.nodes[child];
          if (fieldNode?.kind === "map-option") {
            decoded.set(field, new CalcitEnumValue(newTag("none"), [], fieldNode.nominal));
          } else {
            const declIdx = node.nominal.fields.findIndex((f) => f.value === field);
            const defaultVal = declIdx >= 0 ? (node.nominal as any).fieldDefaults?.[declIdx] : null;
            if (defaultVal != null) {
              decoded.set(field, defaultVal);
            } else {
              map_decode_error(path, `struct :${node.nominal.name.value} is missing required field :${field}`);
            }
          }
        }
      });
      const values = node.nominal.fields.map((field) => decoded.get(field.value));
      return new CalcitStructValue(node.nominal.name, node.nominal.fields, values, node.nominal);
    }
    case "list": {
      if (!(input instanceof CalcitList || input instanceof CalcitSliceList)) {
        return map_decode_error(path, `expected list, got ${typed_edn_kind(input)}`);
      }
      let unchanged = true;
      const values = Array.from(input.items()).map((value, idx) => {
        const decoded = decode_runtime_map_node(graph, node.inner, value, `${path}[${idx}]`, depth + 1, failed);
        unchanged &&= Object.is(decoded, value);
        return decoded;
      });
      return unchanged ? input : new CalcitSliceList(values);
    }
    case "tuple": {
      if (!(input instanceof CalcitList || input instanceof CalcitSliceList)) {
        return map_decode_error(path, `expected tuple, got ${typed_edn_kind(input)}`);
      }
      const items = Array.from(input.items());
      if (items.length !== node.items.length) {
        return map_decode_error(path, `expected tuple of ${node.items.length} items, got ${items.length}`);
      }
      let unchanged = true;
      const values = node.items.map((child, idx) => {
        const decoded = decode_runtime_map_node(graph, child, items[idx], `${path}[${idx}]`, depth + 1, failed);
        unchanged &&= Object.is(decoded, items[idx]);
        return decoded;
      });
      return unchanged ? input : new CalcitSliceList(values);
    }
    case "set": {
      if (!(input instanceof CalcitSet || input instanceof TypedEdnSetView)) {
        return map_decode_error(path, `expected set, got ${typed_edn_kind(input)}`);
      }
      let unchanged = input instanceof CalcitSet;
      const values: any[] = [];
      const source = input instanceof TypedEdnSetView ? input.items : input.values();
      source.forEach((value) => {
        const decoded = decode_runtime_map_node(graph, node.inner, value, `${path}.item`, depth + 1, failed);
        if (values.some((item) => _$n__$e_(item, decoded))) map_decode_error(path, "duplicate decoded set value");
        unchanged &&= Object.is(decoded, value);
        values.push(decoded);
      });
      return unchanged ? input : new CalcitSet(values);
    }
    case "map": {
      if (!(input instanceof CalcitMap || input instanceof CalcitSliceMap)) {
        return map_decode_error(path, `expected map, got ${typed_edn_kind(input)}`);
      }
      let unchanged = true;
      const entries: any[] = [];
      input.pairs().forEach(([key, value]) => {
        const decodedKey = decode_runtime_map_node(graph, node.key, key, `${path}.key`, depth + 1, failed);
        if (entries.some(([existing]) => _$n__$e_(existing, decodedKey))) map_decode_error(path, "duplicate decoded map key");
        const decodedValue = decode_runtime_map_node(graph, node.value, value, `${path}.value`, depth + 1, failed);
        unchanged &&= Object.is(decodedKey, key) && Object.is(decodedValue, value);
        entries.push([decodedKey, decodedValue]);
      });
      return unchanged ? input : new CalcitSliceMap(entries.flat());
    }
    case "ref":
      if (!(input instanceof CalcitRef)) return map_decode_error(path, `expected atom, got ${typed_edn_kind(input)}`);
      return ref(decode_runtime_map_node(graph, node.inner, input.value, `${path}.value`, depth + 1, failed));
    case "enum": {
      if (!(input instanceof CalcitEnumValue) || input.enumPrototype == null) {
        return map_decode_error(path, `expected enum :${node.nominal.name()}, got ${typed_edn_kind(input)}`);
      }
      const actualEnumName = enum_prototype_name(input.enumPrototype);
      if (!same_nominal_enum(input.enumPrototype, node.nominal)) {
        const detail = actualEnumName === node.nominal.name() ? " (incompatible definition)" : "";
        return map_decode_error(path, `expected enum :${node.nominal.name()}, got enum :${actualEnumName}${detail}`);
      }
      if (!(input.tag instanceof CalcitTag)) return map_decode_error(path, `enum :${node.nominal.name()} variant must be a tag`);
      const inputTag = input.tag as CalcitTag;
      const variant = node.variants.find((candidate) => candidate.tag === inputTag.value);
      if (variant == null) return map_decode_error(path, `enum :${node.nominal.name()} has no variant :${inputTag.value}`);
      if (variant.payload.length !== input.extra.length) {
        return map_decode_error(
          path,
          `enum :${node.nominal.name()} variant :${variant.tag} expects ${variant.payload.length} payload(s), got ${input.extra.length}`
        );
      }
      const values = variant.payload.map((payloadNode, idx) =>
        decode_runtime_map_node(graph, payloadNode, input.extra[idx], `${path}.payload[${idx}]`, depth + 1, failed)
      );
      // Reuse only the exact nominal definition and payload values that needed no decoding.
      if (input.enumPrototype === node.nominal && values.every((value, idx) => Object.is(value, input.extra[idx]))) return input;
      return new CalcitEnumValue(newTag(variant.tag), values, node.nominal);
    }
    case "union":
      return decode_union_node(
        graph,
        node,
        input,
        path,
        (member) => decode_runtime_map_node(graph, member, input, path, depth + 1, failed),
        map_decode_error,
        true,
        true
      );
    default:
      return decode_typed_edn_node(graph, nodeId, input, path, depth, map_decode_error, failed);
  }
};

export let decode_map_as = (value: CalcitValue, graph: DataShapeGraph): CalcitValue => {
  if (graph.version !== 3) throw new Error(`decode-map-as expected data shape ABI version 3, got ${graph.version}`);
  if (typeof graph.fingerprint !== "string" || graph.fingerprint.length === 0) {
    throw new Error("decode-map-as expected a non-empty data shape fingerprint");
  }
  return decode_runtime_map_node(graph, graph.root, value, "$", 0) as CalcitValue;
};

const map_encode_error = (path: string, message: string): never => {
  throw new Error(`encode-map-as failed at ${path}: ${message}`);
};

/** Inverse of `decode_runtime_map_node` (#2562): typed value -> open shape `decode-map-as` reads back. */
const encode_runtime_map_node = (graph: DataShapeGraph, nodeId: number, input: any, path: string, depth: number): any => {
  if (depth > 1024) map_encode_error(path, "encode nesting exceeds 1024");
  const node: any = graph.nodes[nodeId];
  if (node == null) map_encode_error(path, `invalid data shape node #${nodeId}`);
  switch (node.kind) {
    case "map-option":
      return encode_runtime_option(graph, node, input, false, path, depth);
    case "struct": {
      if (!(input instanceof CalcitStructValue) || !same_nominal_struct(input.structRef, node.nominal)) {
        return map_encode_error(path, `expected struct :${node.nominal.name.value}, got ${typed_edn_kind(input)}`);
      }
      const entries: any[] = [];
      node.fields.forEach(([field, child]: [string, number], idx: number) => {
        if (input.fields[idx]?.value !== field) map_encode_error(path, `struct :${node.nominal.name.value} field #${idx} does not match :${field}`);
        const value = input.values[idx];
        if (graph.nodes[child]?.kind === "map-option" && value instanceof CalcitEnumValue && value.extra.length === 0 && value.tag instanceof CalcitTag && value.tag.value === "none") {
          return;
        }
        entries.push(newTag(field), encode_runtime_map_node(graph, child, value, `${path}.${field}`, depth + 1));
      });
      return new CalcitSliceMap(entries);
    }
    case "list": {
      if (!(input instanceof CalcitList || input instanceof CalcitSliceList)) return map_encode_error(path, `expected list, got ${typed_edn_kind(input)}`);
      return new CalcitSliceList(Array.from(input.items()).map((value, idx) => encode_runtime_map_node(graph, node.inner, value, `${path}[${idx}]`, depth + 1)));
    }
    case "tuple": {
      if (!(input instanceof CalcitList || input instanceof CalcitSliceList)) return map_encode_error(path, `expected tuple, got ${typed_edn_kind(input)}`);
      const items = Array.from(input.items());
      if (items.length !== node.items.length) return map_encode_error(path, `expected tuple of ${node.items.length} items, got ${items.length}`);
      return new CalcitSliceList(node.items.map((child: number, idx: number) => encode_runtime_map_node(graph, child, items[idx], `${path}[${idx}]`, depth + 1)));
    }
    case "set": {
      if (!(input instanceof CalcitSet)) return map_encode_error(path, `expected set, got ${typed_edn_kind(input)}`);
      const values: any[] = [];
      input.values().forEach((value: any) => {
        const encoded = encode_runtime_map_node(graph, node.inner, value, `${path}.item`, depth + 1);
        if (values.some((item) => _$n__$e_(item, encoded))) map_encode_error(path, "two set items encode to the same value");
        values.push(encoded);
      });
      return new CalcitSet(values);
    }
    case "map": {
      if (!(input instanceof CalcitMap || input instanceof CalcitSliceMap)) return map_encode_error(path, `expected map, got ${typed_edn_kind(input)}`);
      const entries: any[] = [];
      input.pairs().forEach(([key, value]) => {
        const encodedKey = encode_runtime_map_node(graph, node.key, key, `${path}.key`, depth + 1);
        if (entries.some(([existing]) => _$n__$e_(existing, encodedKey))) map_encode_error(path, "two map keys encode to the same value");
        entries.push([encodedKey, encode_runtime_map_node(graph, node.value, value, `${path}.value`, depth + 1)]);
      });
      return new CalcitSliceMap(entries.flat());
    }
    case "ref":
      if (!(input instanceof CalcitRef)) return map_encode_error(path, `expected atom, got ${typed_edn_kind(input)}`);
      return ref(encode_runtime_map_node(graph, node.inner, input.value, `${path}.value`, depth + 1));
    case "enum": {
      if (!(input instanceof CalcitEnumValue) || input.enumPrototype == null || !same_nominal_enum(input.enumPrototype, node.nominal)) {
        return map_encode_error(path, `expected enum :${node.nominal.name()}, got ${typed_edn_kind(input)}`);
      }
      const tag = input.tag as CalcitTag;
      const variant = node.variants.find((candidate: any) => candidate.tag === tag.value);
      if (variant == null || variant.payload.length !== input.extra.length) {
        return map_encode_error(path, `enum :${node.nominal.name()} has no variant :${tag.value} with ${input.extra.length} payload(s)`);
      }
      const values = variant.payload.map((payloadNode: number, idx: number) =>
        encode_runtime_map_node(graph, payloadNode, input.extra[idx], `${path}.payload[${idx}]`, depth + 1)
      );
      if (values.every((value: any, idx: number) => Object.is(value, input.extra[idx]))) return input;
      return new CalcitEnumValue(tag, values, input.enumPrototype);
    }
    case "union": {
      let firstError: unknown = null;
      for (const member of node.members as number[]) {
        let encoded: any;
        try {
          const memberNode: any = graph.nodes[member];
          // A bare payload would be read as another member; keep the Option value.
          encoded = memberNode?.kind === "map-option"
            ? encode_runtime_option(graph, memberNode, input, true, path, depth)
            : encode_runtime_map_node(graph, member, input, path, depth + 1);
        } catch (error) {
          firstError ??= error;
          continue;
        }
        // The decoder tries members in this order and keeps the first that fits;
        // an earlier fit would turn the value into another member.
        const exact = node.members.filter((candidate: number) => union_member_matches(graph.nodes[candidate], encoded, true));
        const fallback = encoded instanceof CalcitMap || encoded instanceof CalcitSliceMap
          ? node.members.filter((candidate: number) => graph.nodes[candidate]?.kind === "struct" && !exact.includes(candidate))
          : [];
        for (const candidate of [...exact, ...fallback]) {
          if (candidate === member) return encoded;
          try {
            decode_runtime_map_node(graph, candidate, encoded, path, depth + 1);
            break;
          } catch {
            // this member does not read the encoded value
          }
        }
        return map_encode_error(path, "the encoded value would decode as another union member; the union has members that share one shape");
      }
      throw firstError ?? new Error(`encode-map-as failed at ${path}: value matches no union member`);
    }
    default:
      // Scalar and Dynamic leaves are their own encoding; the decoder checks their kind.
      try {
        return decode_runtime_map_node(graph, nodeId, input, path, depth);
      } catch (error) {
        return map_encode_error(path, String((error as Error).message).replace(/^decode-map-as failed at [^:]*: /, ""));
      }
  }
};

/** `Option :some x` encodes as `x`, unless `keep` is set or `x` encodes to an Option the decoder would read as this one. */
const encode_runtime_option = (graph: DataShapeGraph, node: any, input: any, keep: boolean, path: string, depth: number): any => {
  if (!(input instanceof CalcitEnumValue) || input.enumPrototype == null || !same_nominal_enum(input.enumPrototype, node.nominal)) {
    return map_encode_error(path, `expected Option, got ${typed_edn_kind(input)}`);
  }
  const tag = input.tag instanceof CalcitTag ? input.tag.value : null;
  if (tag === "none" && input.extra.length === 0) return input;
  if (tag !== "some" || input.extra.length !== 1) return map_encode_error(path, "invalid Option value");
  const encoded = encode_runtime_map_node(graph, node.inner, input.extra[0], path, depth + 1);
  const readsAsOption = encoded instanceof CalcitEnumValue && encoded.enumPrototype != null && same_nominal_enum(encoded.enumPrototype, node.nominal);
  return keep || readsAsOption ? new CalcitEnumValue(input.tag as CalcitTag, [encoded], input.enumPrototype) : encoded;
};

export let encode_map_as = (value: CalcitValue, graph: DataShapeGraph): CalcitValue => {
  if (graph.version !== 3) throw new Error(`encode-map-as expected data shape ABI version 3, got ${graph.version}`);
  if (typeof graph.fingerprint !== "string" || graph.fingerprint.length === 0) {
    throw new Error("encode-map-as expected a non-empty data shape fingerprint");
  }
  return encode_runtime_map_node(graph, graph.root, value, "$", 0) as CalcitValue;
};

const json_to_calcit = (value: any): CalcitValue => {
  if (value == null) return null;
  if (typeof value === "string") return value;
  if (typeof value === "number") return value;
  if (typeof value === "boolean") return value;
  if (Array.isArray(value)) {
    return new CalcitSliceList(value.map(json_to_calcit));
  }
  if (typeof value === "object") {
    const entries: CalcitValue[] = [];
    for (const key of Object.keys(value)) {
      entries.push(newTag(key), json_to_calcit(value[key]));
    }
    return new CalcitSliceMap(entries);
  }
  throw new Error(`Unsupported JSON value: ${value}`);
};

const calcit_json_key = (value: CalcitValue): string => {
  if (value instanceof CalcitTag) return value.value;
  if (typeof value === "string") return value;
  throw new Error(`json-stringify expected object keys to be tags or strings, got: ${toString(value, true)}`);
};

const cirru_quote_to_json = (value: ICirruNode): any => {
  if (typeof value === "string") return value;
  if (Array.isArray(value)) return value.map(cirru_quote_to_json);
  throw new Error(`Unsupported cirru quote node: ${value}`);
};

const calcit_to_json = (value: CalcitValue): any => {
  if (value === null) return null;
  if (typeof value === "string") return value;
  if (typeof value === "number") {
    if (Number.isFinite(value)) return value;
    throw new Error(`json-stringify cannot encode number: ${value}`);
  }
  if (typeof value === "boolean") return value;
  if (value instanceof CalcitTag) return value.value;
  if (value instanceof CalcitSymbol) return value.value;
  if (value instanceof CalcitList || value instanceof CalcitSliceList) {
    return Array.from(value.items()).map(calcit_to_json);
  }
  if (value instanceof CalcitSet) {
    return value.values().map(calcit_to_json);
  }
  if (value instanceof CalcitMap || value instanceof CalcitSliceMap) {
    const result: Record<string, any> = {};
    for (const [key, item] of value.pairs()) {
      result[calcit_json_key(key)] = calcit_to_json(item);
    }
    return result;
  }
  if (value instanceof CalcitEnumValue) {
    return [calcit_to_json(value.tag), ...value.extra.map(calcit_to_json)];
  }
  if (value instanceof CalcitCirruQuote) {
    return cirru_quote_to_json(value.value as ICirruNode);
  }
  if (value instanceof CalcitStructValue) {
    const result: Record<string, any> = {};
    for (let idx = 0; idx < value.fields.length; idx++) {
      result[value.fields[idx].value] = calcit_to_json(value.values[idx]);
    }
    return result;
  }
  if (value instanceof CalcitAnyBox) {
    throw new Error("json-stringify cannot encode closed Any box");
  }
  throw new Error(`json-stringify cannot encode value: ${toString(value, true)}`);
};

export let json_parse = function (code: CalcitValue): CalcitValue {
  if (arguments.length !== 1) throw new Error("json-parse expected 1 argument");
  if (typeof code !== "string") {
    throw new Error(`json-parse expected a string, got: ${toString(code, true)}`);
  }
  return json_to_calcit(JSON.parse(code));
};

const json_to_json_value = (jsonValueType: CalcitEnumDef, value: any): CalcitEnumValue => {
  if (value === null) {
    return new CalcitEnumValue(newTag("null"), [], jsonValueType);
  }
  if (typeof value === "boolean") {
    return new CalcitEnumValue(newTag("bool"), [value], jsonValueType);
  }
  if (typeof value === "number") {
    if (!Number.isFinite(value)) {
      throw new Error(`json number cannot fit into calcit number: ${value}`);
    }
    return new CalcitEnumValue(newTag("number"), [value], jsonValueType);
  }
  if (typeof value === "string") {
    return new CalcitEnumValue(newTag("string"), [value], jsonValueType);
  }
  if (Array.isArray(value)) {
    return new CalcitEnumValue(
      newTag("array"),
      [new CalcitSliceList(value.map((item) => json_to_json_value(jsonValueType, item)))],
      jsonValueType,
    );
  }
  if (typeof value === "object") {
    const entries: CalcitValue[] = [];
    for (const key of Object.keys(value)) {
      entries.push(key, json_to_json_value(jsonValueType, value[key]));
    }
    return new CalcitEnumValue(newTag("object"), [new CalcitSliceMap(entries)], jsonValueType);
  }
  throw new Error(`Unsupported JSON value: ${value}`);
};

/** Parse JSON text into closed Result<JsonValue, String> without throwing syntax errors. */
export let _$n_try_parse_json_value = (resultType: CalcitEnumDef, jsonValueType: CalcitEnumDef, code: string): CalcitEnumValue => {
  if (!(jsonValueType instanceof CalcitEnumDef)) {
    throw new Error(`&try-parse-json-value expected JsonValue enum definition, got: ${toString(jsonValueType, true)}`);
  }
  return try_parse_with_result(resultType, code, "&try-parse-json-value", (text) =>
    json_to_json_value(jsonValueType, JSON.parse(text)),
  );
};

export let json_stringify = function (value: CalcitValue): string {
  if (arguments.length !== 1) throw new Error("json-stringify expected 1 argument");
  return JSON.stringify(calcit_to_json(value));
};

export let json_pretty = function (value: CalcitValue): string {
  if (arguments.length !== 1) throw new Error("json-pretty expected 1 argument");
  return JSON.stringify(calcit_to_json(value), null, 2);
};

export let format_to_lisp = (x: CalcitValue): string => {
  if (x === null) {
    return "nil";
  } else if (x === undefined) {
    return "&unit";
  } else if (x instanceof CalcitSymbol) {
    return x.value;
  } else if (x instanceof CalcitList || x instanceof CalcitSliceList) {
    let chunk = "(";
    for (let item of x.items()) {
      if (chunk != "(") {
        chunk += " ";
      }
      chunk += format_to_lisp(item);
    }
    chunk += ")";
    return chunk;
  } else if (typeof x === "string") {
    return toString(x, true);
  } else {
    return x.toString();
  }
};

export let format_to_cirru = (x: CalcitValue): string => {
  let xs = transform_code_to_cirru(x);
  console.log("tree", xs);
  return writeCirruCode([xs], { useInline: false });
};

export let transform_code_to_cirru = (x: CalcitValue): ICirruNode => {
  if (x === null) {
    return "nil";
  } else if (x === undefined) {
    return "&unit";
  } else if (x instanceof CalcitSymbol) {
    return x.value;
  } else if (x instanceof CalcitList || x instanceof CalcitSliceList) {
    let xs: ICirruNode[] = [];
    for (let item of x.items()) {
      xs.push(transform_code_to_cirru(item));
    }
    return xs;
  } else if (typeof x === "string") {
    return JSON.stringify("|" + x);
  } else {
    return x.toString();
  }
};

/** for quickly creating js Array */
export let js_array = (...xs: CalcitValue[]): CalcitValue[] => {
  return xs;
};

/** for..await alternative with function */
export let js_for_await = async (stream: AsyncIterableIterator<CalcitValue>, f: (v: CalcitValue) => Promise<CalcitValue>) => {
  if (typeof f !== "function") {
    throw new Error(`Expected function for: ${f}`);
  }
  let ret = null;
  for await (let item of stream) {
    ret = await f(item);
  }
  return ret;
};

export let _$n_js_object = (...xs: CalcitValue[]): Record<string, CalcitValue> => {
  if (xs.length % 2 !== 0) {
    throw new Error("&js-object expects even number of arguments");
  }
  var ret: Record<string, CalcitValue> = {}; // object
  let halfLength = xs.length >> 1;
  for (let idx = 0; idx < halfLength; idx++) {
    let k = xs[idx << 1];
    let v = xs[(idx << 1) + 1];
    if (typeof k === "string") {
      ret[k] = v;
    } else if (k instanceof CalcitTag) {
      ret[turn_string(k)] = v;
    } else {
      throw new Error("Invalid key for js Object");
    }
  }
  return ret;
};

export let _$o__$o_ = (tagName: CalcitValue, ...extra: CalcitValue[]): CalcitEnumValue => {
  return new CalcitEnumValue(tagName, extra, null);
};

export let _PCT__$o__$o_ = (enumPrototype: CalcitValue, tag: CalcitValue, ...extra: CalcitValue[]): CalcitEnumValue => {
  const proto = assert_enum_tag_args("%::", enumPrototype, tag as CalcitTag);
  const tagValue = tag as CalcitTag;

  const variantDefinition = proto.getOrNil(tagValue);
  if (variantDefinition === undefined) {
    throw new Error(`Enum ${proto.name.value} does not have variant ${tagValue.value}`);
  }

  if (variantDefinition instanceof CalcitSliceList) {
    const expectedArity = variantDefinition.len();
    const actualArity = extra.length;
    if (expectedArity !== actualArity) {
      throw new Error(`Variant ${tagValue.value} expects ${expectedArity} payload(s), but got ${actualArity}`);
    }
  } else {
    throw new Error(`Expected variant definition to be a list, got ${variantDefinition}`);
  }

  // Payloads are checked to their leaves, as native `%::` does.
  const validators = enumPrototype instanceof CalcitEnumDef ? enumPrototype.payloadValidators?.[tagValue.value] : undefined;
  if (validators != null) {
    for (let idx = 0; idx < extra.length; idx++) {
      const validator = validators[idx];
      if (validator != null && !validator(extra[idx])) {
        throw new Error(`Enum \`${proto.name.value}::${tagValue.value}\` payload ${idx + 1} does not match its declared type: ${toString(extra[idx], true)}`);
      }
    }
  }

  return new CalcitEnumValue(tag, extra, enumPrototype as CalcitEnumDef);
};

export let _PCT__PCT__$o__$o_ = (impl: CalcitValue, enumPrototype: CalcitValue, tag: CalcitValue, ...extra: CalcitValue[]): CalcitEnumValue => {
  // Runtime validation: check if tag exists in enum and arity matches
  const proto = assert_enum_tag_args("%%::", enumPrototype, tag as CalcitTag);
  const tagValue = tag as CalcitTag;

  const variantDefinition = proto.getOrNil(tagValue);
  if (variantDefinition === undefined) {
    throw new Error(`Enum ${proto.name.value} does not have variant ${tagValue.value}`);
  }

  if (variantDefinition instanceof CalcitSliceList) {
    const expectedArity = variantDefinition.len();
    const actualArity = extra.length;
    if (expectedArity !== actualArity) {
      throw new Error(`Variant ${tagValue.value} expects ${expectedArity} payload(s), but got ${actualArity}`);
    }
  } else {
    throw new Error(`Expected variant definition to be a list, got ${variantDefinition}`);
  }

  const implValue = coerce_impl(impl, "%:: with impl");
  return new CalcitEnumValue(tag, extra, (enumPrototype as CalcitEnumDef).withImpls(implValue));
};

// mutable place for core to register
type CalcitImplEntry = CalcitImpl | CalcitList | CalcitSliceList | null;

let calcit_builtin_impls = {
  number: null as CalcitImplEntry,
  string: null as CalcitImplEntry,
  set: null as CalcitImplEntry,
  list: null as CalcitImplEntry,
  map: null as CalcitImplEntry,
  fn: null as CalcitImplEntry,
  enum: null as CalcitImplEntry,
  struct: null as CalcitImplEntry,
  scalar: null as CalcitImplEntry,
  cirruQuote: null as CalcitImplEntry,
  textScalar: null as CalcitImplEntry,
  ref: null as CalcitImplEntry,
  anyBox: null as CalcitImplEntry,
  buffer: null as CalcitImplEntry,
  bufList: null as CalcitImplEntry,
  def: null as CalcitImplEntry,
};

const calcit_builtin_impls_by_trait = new WeakMap<CalcitTrait, Partial<typeof calcit_builtin_impls>>();

/** Register ordinary-method tables and retain each nominal origin's receiver entries. */
export let register_calcit_builtin_impls = (options: Partial<typeof calcit_builtin_impls> & Record<string, CalcitImplEntry>) => {
  const keyAliases: Record<string, keyof typeof calcit_builtin_impls> = {
    "cirru-quote": "cirruQuote",
    "text-scalar": "textScalar",
    "buf-list": "bufList",
  };
  const normalized: Partial<typeof calcit_builtin_impls> = {};
  for (const rawKey of Object.keys(options)) {
    const mappedKey = keyAliases[rawKey] ?? (rawKey as keyof typeof calcit_builtin_impls);
    normalized[mappedKey] = options[rawKey];
  }
  Object.assign(calcit_builtin_impls, normalized);
  // Explicit trait calls retain their graph's tables. Weak keys do not keep an
  // otherwise unreachable trait generation alive; ordinary methods use latest.
  for (const kind of Object.keys(normalized) as (keyof typeof calcit_builtin_impls)[]) {
    const entry = normalized[kind];
    const impls = entry instanceof CalcitImpl ? [entry]
      : entry instanceof CalcitList || entry instanceof CalcitSliceList ? list_items(entry) : [];
    for (const impl of impls) {
      // Index valid origins without moving malformed-entry validation from use
      // to registration. The original entry still reaches normalize_builtin_impls.
      if (!(impl instanceof CalcitImpl) || impl.origin == null) continue;
      let registered = calcit_builtin_impls_by_trait.get(impl.origin);
      if (registered == null) {
        registered = {};
        calcit_builtin_impls_by_trait.set(impl.origin, registered);
      }
      registered[kind] = entry;
    }
  }
};

/** method used as closure */
export function invoke_method_closure(p: string) {
  const f = (obj: CalcitValue, ...args: CalcitValue[]) => {
    return invoke_method(p, obj, ...args);
  };
  (f as { __calcitMethodName?: string }).__calcitMethodName = p;
  return f;
}

function normalize_builtin_impls(entry: CalcitImplEntry): CalcitImpl[] | null {
  if (entry == null) return null;
  if (entry instanceof CalcitImpl) return [entry];
  if (entry instanceof CalcitList || entry instanceof CalcitSliceList) {
    return list_items(entry).map((item) => {
      if (item instanceof CalcitImpl) return item;
      throw new Error(`invoke-method expects impls in list, but received: ${toString(item, true)}`);
    }) as CalcitImpl[];
  }
  return null;
}

function lookup_impls(obj: CalcitValue, traitOrigin?: CalcitTrait, includeDefInstanceImpls = false): [CalcitImpl[], string] {
  const scoped = traitOrigin == null ? undefined : calcit_builtin_impls_by_trait.get(traitOrigin);
  let impls: CalcitImpl[];
  let tag: string;
  if (obj instanceof CalcitList || obj instanceof CalcitSliceList) {
    tag = "&core-list-methods";
    impls = normalize_builtin_impls(scoped?.list ?? calcit_builtin_impls.list);
  } else if (obj instanceof CalcitMap || obj instanceof CalcitSliceMap) {
    tag = "&core-map-methods";
    impls = normalize_builtin_impls(scoped?.map ?? calcit_builtin_impls.map);
  } else if (obj instanceof CalcitStructValue) {
    tag = obj.name.toString();
    let instanceImpls = obj.structRef.impls;
    let builtinRecordImpls = normalize_builtin_impls(scoped?.struct ?? calcit_builtin_impls.struct);
    if (builtinRecordImpls && instanceImpls && instanceImpls.length > 0) {
      impls = [...builtinRecordImpls, ...instanceImpls];
    } else if (builtinRecordImpls) {
      impls = builtinRecordImpls;
    } else {
      impls = instanceImpls;
    }
  } else if (obj instanceof CalcitEnumValue) {
    tag = obj.tag.toString();
    let instanceImpls = obj.impls;
    let builtinTupleImpls = normalize_builtin_impls(scoped?.enum ?? calcit_builtin_impls.enum);
    if (builtinTupleImpls && instanceImpls && instanceImpls.length > 0) {
      impls = [...builtinTupleImpls, ...instanceImpls];
    } else if (builtinTupleImpls) {
      impls = builtinTupleImpls;
    } else {
      impls = instanceImpls;
    }
  } else if (obj instanceof CalcitSet) {
    tag = "&core-set-methods";
    impls = normalize_builtin_impls(scoped?.set ?? calcit_builtin_impls.set);
  } else if (obj instanceof CalcitStructDef && includeDefInstanceImpls) {
    // Bare type definitions (not yet instantiated) carry their own attached
    // impls, so introspection tools like `&methods-of` can answer "what
    // methods will instances of this type have" without a concrete instance.
    tag = obj.name.toString();
    const builtinRecordImpls = normalize_builtin_impls(scoped?.struct ?? calcit_builtin_impls.struct) ?? [];
    impls = [...builtinRecordImpls, ...(obj.impls ?? [])];
  } else if (obj instanceof CalcitEnumDef && includeDefInstanceImpls) {
    tag = obj.name();
    const builtinTupleImpls = normalize_builtin_impls(scoped?.enum ?? calcit_builtin_impls.enum) ?? [];
    impls = [...builtinTupleImpls, ...(obj.impls ?? [])];
  } else if (typeof obj === "number") {
    tag = "&core-number-methods";
    impls = normalize_builtin_impls(scoped?.number ?? calcit_builtin_impls.number);
  } else if (typeof obj === "string") {
    tag = "&core-string-methods";
    impls = normalize_builtin_impls(scoped?.string ?? calcit_builtin_impls.string);
  } else if (isMethodValue(obj)) {
    tag = "&core-def-impls";
    impls = normalize_builtin_impls(scoped?.def ?? calcit_builtin_impls.def);
  } else if (typeof obj === "function") {
    tag = "&core-fn-methods";
    impls = normalize_builtin_impls(scoped?.fn ?? calcit_builtin_impls.fn);
  } else if (obj instanceof CalcitRef) {
    tag = "&core-ref-methods";
    impls = normalize_builtin_impls(scoped?.ref ?? calcit_builtin_impls.ref);
  } else if (
    typeof obj === "boolean" ||
    obj instanceof CalcitTag ||
    obj instanceof CalcitSymbol
  ) {
    tag = "&core-text-scalar-impls";
    impls = normalize_builtin_impls(scoped?.textScalar ?? calcit_builtin_impls.textScalar);
  } else if (obj instanceof CalcitCirruQuote) {
    tag = "&core-cirru-quote-impls";
    impls = normalize_builtin_impls(scoped?.cirruQuote ?? calcit_builtin_impls.cirruQuote);
  } else if (obj instanceof CalcitAnyBox) {
    tag = "&core-any-box-impls";
    impls = normalize_builtin_impls(scoped?.anyBox ?? calcit_builtin_impls.anyBox);
  } else if (obj === undefined || obj === null) {
    tag = "&core-scalar-impls";
    impls = normalize_builtin_impls(scoped?.scalar ?? calcit_builtin_impls.scalar);
  } else if (obj instanceof Uint8Array) {
    tag = "&core-buffer-impls";
    impls = normalize_builtin_impls(scoped?.buffer ?? calcit_builtin_impls.buffer);
  } else if (obj instanceof CalcitBufList) {
    tag = "&core-buf-list-impls";
    impls = normalize_builtin_impls(scoped?.bufList ?? calcit_builtin_impls.bufList);
  } else if (
    obj instanceof CalcitStructDef ||
    obj instanceof CalcitEnumDef ||
    obj instanceof CalcitUnionDef ||
    obj instanceof CalcitTrait ||
    obj instanceof CalcitImpl
  ) {
    tag = "&core-def-impls";
    impls = normalize_builtin_impls(scoped?.def ?? calcit_builtin_impls.def);
  } else {
    return null;
  }
  if (impls == null) return null;
  return [impls, tag];
}

export function dyn_box(value: CalcitValue, traitDef: CalcitValue): CalcitDynTrait {
  if (arguments.length !== 2) throw new Error("dyn:box expected 2 arguments");
  if (!(traitDef instanceof CalcitTrait)) {
    throw new Error(`[E_DYN_BOX_TYPE] dyn:box expects a trait definition as second argument, but received: ${toString(traitDef, true)}`);
  }
  if (value instanceof CalcitDynTrait) {
    throw new Error("[E_DYN_BOX_TYPE] dyn:box cannot re-box an existing (Dyn ...) trait object");
  }
  const vtable = new Map<string, (...args: CalcitValue[]) => CalcitValue>();
  for (const required of traitDef.reachable()) {
    const pair = lookup_impls(value, required);
    if (pair == null) {
      throw new Error(`[E_DYN_BOX_TYPE] dyn:box cannot resolve impls for: ${toString(value, true)}`);
    }
    const matching = pair[0].filter((impl) => impl != null && impl.origin === required);
    if (matching.length > 1) {
      throw new Error(
        `[E_DUPLICATE_TRAIT_IMPL] dyn:box: trait ${required.name.toString()} has ${matching.length} implementations on ${toString(value, true)}`
      );
    }
    if (matching.length === 0) {
      throw new Error(
        `[E_DYN_BOX_TYPE] dyn:box: ${toString(value, true)} does not implement trait ${required.name.toString()}`
      );
    }
    const selected = matching[0];
    for (const member of required.methods) {
      const fn = selected.getOrNil(member.value);
      if (typeof fn !== "function") {
        throw new Error(
          `[E_DYN_BOX_TYPE] dyn:box: method .${member.value} for trait ${required.name.toString()} is not a function: ${toString(fn, true)}`
        );
      }
      vtable.set(member.value, fn);
    }
  }
  return new CalcitDynTrait(traitDef, value, vtable);
}

export function invoke_method(p: string, obj: CalcitValue, ...args: CalcitValue[]) {
  if (obj instanceof CalcitDynTrait) {
    const fn = obj.vtable.get(p);
    if (fn == null) {
      throw new Error(`No method '.${p}' for '${obj.toString()}' object.`);
    }
    return fn(obj.value, ...args);
  }
  if (obj instanceof CalcitStructDef || obj instanceof CalcitEnumDef) {
    const defImpls = normalize_builtin_impls(calcit_builtin_impls.def) ?? [];
    for (let idx = 0; idx < defImpls.length; idx++) {
      const klass = defImpls[idx];
      if (klass != null) {
        const method = klass.getOrNil(p);
        if (method != null) {
          if (typeof method !== "function") {
            throw new Error(`Method '.${p}' for '${obj.toString()}' is not a function: ${method}`);
          }
          return method(obj, ...args);
        }
      }
    }
    throw new Error(`No method '.${p}' for definition object '${obj.toString()}'.`);
  }
  if (
    obj instanceof CalcitStructValue ||
    obj instanceof CalcitEnumValue
  ) {
    let userImpls: CalcitImpl[];
    let builtinImpls: CalcitImpl[];
    let tag: string;
    if (obj instanceof CalcitStructValue) {
      tag = obj.name.toString();
      userImpls = obj.structRef.impls ?? [];
      builtinImpls = normalize_builtin_impls(calcit_builtin_impls.struct) ?? [];
    } else {
      tag = obj.tag.toString();
      userImpls = obj.impls ?? [];
      builtinImpls = normalize_builtin_impls(calcit_builtin_impls.enum) ?? [];
    }
    const userMatches = userImpls.filter((klass) => klass != null && klass.getOrNil(p) != null);
    if (userMatches.length === 1) {
      const method = userMatches[0].getOrNil(p);
      if (typeof method !== "function") {
        throw new Error(`Method '.${p}' for '${tag}' is not a function: ${method}`);
      }
      return method(obj, ...args);
    }
    if (userMatches.length > 1) {
      const firstOrigin = userMatches[0].origin;
      const duplicateOrigin = firstOrigin != null && userMatches.every((m) => m.origin === firstOrigin);
      const origins = userMatches
        .map((m) => (m.origin != null ? m.origin.name.toString() : `<originless>/${m.name.toString()}`))
        .join(", ");
      if (duplicateOrigin) {
        throw new Error(
          `[E_DUPLICATE_TRAIT_IMPL] ambiguous method \`.${p}\` has multiple implementations of the same nominal trait origin: ${origins}; remove duplicate impl attachments`
        );
      }
      throw new Error(
        `[E_AMBIGUOUS_TRAIT_METHOD] ambiguous method \`.${p}\` has multiple nominal trait origins: ${origins}; use \`&trait-call Trait :${p} receiver ...\` to select a nominal trait origin`
      );
    }
    for (let idx = 0; idx < builtinImpls.length; idx++) {
      const klass = builtinImpls[idx];
      if (klass != null) {
        const method = klass.getOrNil(p);
        if (method != null) {
          if (typeof method !== "function") {
            throw new Error(`Method '.${p}' for '${tag}' is not a function: ${method}`);
          }
          return method(obj, ...args);
        }
      }
    }
    throw new Error(`No method '.${p}' for '${tag}' object '${obj}'.`);
  }
  let pair = lookup_impls(obj);
  if (pair == null) {
    throw new Error(`No implementation for ${obj?.toString() || JSON.stringify(obj)} to lookup .${p}`);
  }
  let impls = pair[0];
  let tag = pair[1];
  // Built-in impl lists are ordered by priority in calcit-core.
  for (let idx = 0; idx < impls.length; idx++) {
    let klass = impls[idx];
    if (klass != null) {
      let method = klass.getOrNil(p);
      if (method != null) {
        if (typeof method !== "function") {
          throw new Error(`Method '.${p}' for '${tag}' is not a function: ${method}`);
        }
        return method(obj, ...args);
      }
    }
  }
  throw new Error(`No method '.${p}' for '${tag}' object '${obj}'.`);
}

/** Dispatch through one nominal origin; duplicate implementations never select by order. */
export function _$n_trait_call(traitDef: CalcitValue, method: CalcitValue, obj: CalcitValue, ...args: CalcitValue[]) {
  if (arguments.length < 3) {
    throw new Error("&trait-call expected 3+ arguments (trait, method, receiver, & args)");
  }
  if (!(traitDef instanceof CalcitTrait)) {
    throw new Error(`&trait-call expected a trait definition as first argument, but received: ${toString(traitDef, true)}`);
  }
  const methodName = getStringName(method);
  const traitHasMethod = traitDef.methods.some((m) => m.value === methodName);
  if (!traitHasMethod) {
    const ms = traitDef.methods.map((m) => m.toString()).join(" ");
    throw new Error(`&trait-call: trait ${traitDef.name.toString()} does not define method :${methodName}. Available methods: ${ms}`);
  }
  if (obj instanceof CalcitDynTrait) {
    if (!obj.traitDef.reachable().includes(traitDef)) {
      throw new Error(`&trait-call: ${obj.toString()} does not provide trait ${traitDef.name.toString()}`);
    }
    const fn = obj.vtable.get(methodName);
    if (fn == null) {
      throw new Error(`&trait-call: ${obj.toString()} has no method :${methodName}`);
    }
    return fn(obj.value, ...args);
  }
  const pair = lookup_impls(obj, traitDef);
  if (pair == null) {
    throw new Error(`&trait-call cannot resolve impls for: ${toString(obj, true)}`);
  }
  const impls = pair[0];
  // Explicit trait selection disambiguates origins, not implementations of
  // one origin. Check all candidates before invoking any method.
  const matchingImpls = impls.filter((impl) => impl != null && impl.origin === traitDef);
  if (matchingImpls.length > 1) {
    throw new Error(
      `[E_DUPLICATE_TRAIT_IMPL] &trait-call: trait ${traitDef.name.toString()} has ${matchingImpls.length} implementations attached to the same receiver; dispatch cannot choose between duplicate impls`
    );
  }
  if (matchingImpls.length === 1) {
    const fn = matchingImpls[0].getOrNil(methodName);
    if (fn != null) {
      if (typeof fn !== "function") {
        throw new Error(`&trait-call: method :${methodName} for trait ${traitDef.name.toString()} is not a function: ${toString(fn, true)}`);
      }
      return fn(obj, ...args);
    }
  }
  throw new Error(
    `&trait-call: cannot find impl for trait ${traitDef.name.toString()} on ${toString(obj, true)}. Hint: use defimpl to create impls tagged by trait.`
  );
}

export let _$n_map_$o_fold_kv = (m: CalcitValue, initial: CalcitValue, reducer: CalcitFn): CalcitValue => {
  if (!(m instanceof CalcitMap || m instanceof CalcitSliceMap)) {
    throw new Error("&map:fold-kv expected a Map");
  }
  if (typeof reducer !== "function") {
    throw new Error("&map:fold-kv expected a callback function");
  }
  let accumulator = initial;
  for (const [key, value] of m.pairs()) {
    accumulator = reducer(accumulator, key, value);
  }
  return accumulator;
};

export let _$n_map_$o_to_list = (m: CalcitValue): CalcitSliceList => {
  if (m instanceof CalcitMap || m instanceof CalcitSliceMap) {
    let ys = [];
    let pairs = m.pairs();
    for (let idx = 0; idx < pairs.length; idx++) {
      let pair = pairs[idx];
      ys.push(new CalcitSliceList(pair));
    }
    return new CalcitSliceList(ys);
  } else {
    throw new Error("&map:to-list expected a Map");
  }
};

export let _$n_map_$o_keys = (m: CalcitValue): CalcitSet => {
  if (m instanceof CalcitMap || m instanceof CalcitSliceMap) {
    return new CalcitSet(m.keysArray());
  } else {
    throw new Error("&map:keys expected a Map");
  }
};

export let _$n_map_$o_vals = (m: CalcitValue): CalcitSliceList => {
  if (m instanceof CalcitMap || m instanceof CalcitSliceMap) {
    return new CalcitSliceList(m.pairs().map((pair) => pair[1]));
  } else {
    throw new Error("&map:vals expected a Map");
  }
};

export let _$n_map_$o_diff_new = (a: CalcitValue, b: CalcitValue): CalcitMap => {
  if ((a instanceof CalcitMap || a instanceof CalcitSliceMap) && (b instanceof CalcitMap || b instanceof CalcitSliceMap)) {
    return a.diffNew(b);
  } else {
    throw new Error("expected 2 maps");
  }
};

export let _$n_map_$o_diff_keys = (a: CalcitValue, b: CalcitValue): CalcitSet => {
  if ((a instanceof CalcitMap || a instanceof CalcitSliceMap) && (b instanceof CalcitMap || b instanceof CalcitSliceMap)) {
    return a.diffKeys(b);
  } else {
    throw new Error("expected 2 maps");
  }
};

export let _$n_map_$o_common_keys = (a: CalcitValue, b: CalcitValue): CalcitSet => {
  if ((a instanceof CalcitMap || a instanceof CalcitSliceMap) && (b instanceof CalcitMap || b instanceof CalcitSliceMap)) {
    return a.commonKeys(b);
  } else {
    throw new Error("expected 2 maps");
  }
};

/** Single-pass diff: returns [drop-keys, new-diff, common-triples] in two traversals instead of 3+ */
export let _$n_map_$o_diff_triple = (a: CalcitValue, b: CalcitValue): CalcitSliceList => {
  if ((a instanceof CalcitMap || a instanceof CalcitSliceMap) && (b instanceof CalcitMap || b instanceof CalcitSliceMap)) {
    let dropKeys: CalcitValue[] = [];
    let commonTriples: CalcitValue[] = [];

    // One pass over a: split into drop-keys and common-triples
    let aKeys = a.keysArray();
    for (let i = 0; i < aKeys.length; i++) {
      let k = aKeys[i];
      if (b.contains(k)) {
        commonTriples.push(new CalcitSliceList([k, a.get(k), b.get(k)]));
      } else {
        dropKeys.push(k);
      }
    }

    // One pass over b: collect entries not in a
    let newDiffPairs: CalcitValue[] = [];
    let bKeys = b.keysArray();
    for (let i = 0; i < bKeys.length; i++) {
      let k = bKeys[i];
      if (!a.contains(k)) {
        newDiffPairs.push(k);
        newDiffPairs.push(b.get(k));
      }
    }

    return new CalcitSliceList([new CalcitSet(dropKeys), new CalcitSliceMap(newDiffPairs), new CalcitSliceList(commonTriples)]);
  } else {
    throw new Error("&map:diff-triple expected 2 maps");
  }
};

// Bitwise operands are integers within i32 ∪ u32 (-2147483648..=4294967295) (docs/data/number.md); JS would otherwise wrap or truncate out-of-range values.
let bit_operand = (name: string, x: number): number => {
  if (typeof x !== "number" || !Number.isInteger(x) || x < -2147483648 || x > 4294967295) {
    throw new Error(`&math:${name} operand expected an integer within 32-bit range (-2147483648..=4294967295), but got: ${x}`);
  }
  return x;
};
export let bit_shr = (base: number, step: number): number => {
  return bit_operand("bit-shr", base) >> bit_operand("bit-shr", step);
};
export let bit_ushr = (base: number, step: number): number => {
  return bit_operand("bit-ushr", base) >>> bit_operand("bit-ushr", step);
};
export let bit_shl = (base: number, step: number): number => {
  return bit_operand("bit-shl", base) << bit_operand("bit-shl", step);
};
export let bit_and = (a: number, b: number): number => {
  return bit_operand("bit-and", a) & bit_operand("bit-and", b);
};
export let bit_or = (a: number, b: number): number => {
  return bit_operand("bit-or", a) | bit_operand("bit-or", b);
};
export let bit_xor = (a: number, b: number): number => {
  return bit_operand("bit-xor", a) ^ bit_operand("bit-xor", b);
};
export let bit_imul = (a: number, b: number): number => {
  return Math.imul(bit_operand("bit-imul", a), bit_operand("bit-imul", b));
};
export let bit_not = (a: number): number => {
  return ~bit_operand("bit-not", a);
};

export let _$n_list_$o_to_set = (xs: CalcitList): CalcitSet => {
  var result: CalcitValue[] = [];
  let data = xs.toArray();
  for (let idx = 0; idx < data.length; idx++) {
    result.push(data[idx]);
  }
  return new CalcitSet(result);
};

export let _$n_list_$o_distinct = (xs: CalcitList): CalcitSliceList => {
  var result: CalcitValue[] = [];
  let data = xs.toArray();
  outer: for (let idx = 0; idx < data.length; idx++) {
    for (let j = 0; j < result.length; j++) {
      if (_$n__$e_(data[idx], result[j])) {
        continue outer;
      }
    }
    result.push(data[idx]);
  }
  return new CalcitSliceList(result);
};

// Longest padded string, the V8 string length limit, so every backend fails at the same size.
const MAX_PADDED_LEN = 536870888;

// Padding for `&str:pad-left` / `&str:pad-right`, measured in Unicode scalars like `&str:count`
// (not UTF-16 units, so astral characters are never split). NaN and negative lengths pad nothing,
// and so does an empty pattern.
const strPadding = (procName: string, s: string, size: number, pattern: string): string => {
  if (size > MAX_PADDED_LEN) {
    throw new Error(`${procName} expected a finite length up to ${MAX_PADDED_LEN}, but received: ${format_calcit_number(size)}`);
  }
  if (!(size > 0) || pattern === "") return "";
  let missing = Math.floor(size);
  for (const _scalar of s) {
    missing -= 1;
    if (missing <= 0) return "";
  }
  let patternCount = 0;
  for (const _scalar of pattern) patternCount += 1;
  let padding = pattern.repeat(Math.floor(missing / patternCount));
  let rest = missing % patternCount;
  for (const scalar of pattern) {
    if (rest <= 0) break;
    padding += scalar;
    rest -= 1;
  }
  return padding;
};

export let _$n_str_$o_pad_left = (s: string, size: number, pattern: string): string => {
  assertString(s, "&str:pad-left");
  assertNumber(size, "&str:pad-left");
  assertString(pattern, "&str:pad-left");
  return strPadding("&str:pad-left", s, size, pattern) + s;
};

export let _$n_str_$o_pad_right = (s: string, size: number, pattern: string): string => {
  assertString(s, "&str:pad-right");
  assertNumber(size, "&str:pad-right");
  assertString(pattern, "&str:pad-right");
  return s + strPadding("&str:pad-right", s, size, pattern);
};

export let _$n_get_os = (): CalcitTag => {
  return newTag("js-engine");
};

const hexBytePattern = /^[0-9a-fA-F]{2}$/;

export let _$n_buffer = (...xs: CalcitValue[]): Uint8Array => {
  const buf = new Uint8Array(xs.length);
  for (let idx = 0; idx < xs.length; idx++) {
    const x = xs[idx];
    if (typeof x === "number") {
      buf[idx] = Math.min(255, Math.max(0, Math.round(x)));
    } else if (typeof x === "string") {
      if (x.length !== 2 || !hexBytePattern.test(x)) {
        throw new Error(`&buffer expected a length 2 hex string, but received: ${x}`);
      }
      buf[idx] = parseInt(x, 16);
    } else {
      throw new Error(`&buffer expected a number or hex string, but received: ${x}`);
    }
  }
  return buf;
};

/** Return the byte length of a Buffer (Uint8Array). */
export let _$n_buffer_$o_count = function (buf: CalcitValue): number {
  if (arguments.length !== 1) {
    throw new Error("&buffer:count takes 1 argument");
  }
  if (!(buf instanceof Uint8Array)) {
    throw new TypeError(`&buffer:count expected a Buffer, got: ${toString(buf, true)}`);
  }
  return buf.length;
};

let utf8Encoder: TextEncoder | undefined;

const encodeUtf8Fallback = (text: string): Uint8Array => {
  const bytes: number[] = [];
  for (let i = 0; i < text.length; i += 1) {
    let code = text.charCodeAt(i);
    if (code < 0x80) {
      bytes.push(code);
    } else if (code < 0x800) {
      bytes.push(0xc0 | (code >> 6), 0x80 | (code & 0x3f));
    } else if (code >= 0xd800 && code <= 0xdbff) {
      const next = i + 1 < text.length ? text.charCodeAt(i + 1) : 0;
      if (next >= 0xdc00 && next <= 0xdfff) {
        const cp = 0x10000 + ((code - 0xd800) << 10) + (next - 0xdc00);
        bytes.push(
          0xf0 | (cp >> 18),
          0x80 | ((cp >> 12) & 0x3f),
          0x80 | ((cp >> 6) & 0x3f),
          0x80 | (cp & 0x3f)
        );
        i += 1;
      } else {
        bytes.push(0xef, 0xbf, 0xbd);
      }
    } else if (code >= 0xdc00 && code <= 0xdfff) {
      bytes.push(0xef, 0xbf, 0xbd);
    } else {
      bytes.push(0xe0 | (code >> 12), 0x80 | ((code >> 6) & 0x3f), 0x80 | (code & 0x3f));
    }
  }
  return new Uint8Array(bytes);
};

const encodeUtf8String = (text: string): Uint8Array => {
  if (typeof TextEncoder === "function") {
    utf8Encoder ??= new TextEncoder();
    return utf8Encoder.encode(text);
  }
  return encodeUtf8Fallback(text);
};

/** Encode a String as UTF-8 bytes into an immutable Buffer (Uint8Array). */
export let _$n_buffer_$o_from_utf8 = function (s: CalcitValue): Uint8Array {
  if (arguments.length !== 1) {
    throw new Error("&buffer:from-utf8 takes 1 argument");
  }
  if (typeof s !== "string") {
    throw new TypeError(`&buffer:from-utf8 expected a String, got: ${toString(s, true)}`);
  }
  return encodeUtf8String(s);
};

/** Decode a Buffer as strict UTF-8 text and return Result<String, String> without replacing invalid bytes. */
export let _$n_buffer_$o_to_utf8 = function (resultType: CalcitEnumDef, buf: CalcitValue): CalcitEnumValue {
  if (arguments.length !== 2) {
    throw new Error("&buffer:to-utf8 takes 2 arguments");
  }
  if (!(resultType instanceof CalcitEnumDef)) {
    throw new TypeError("&buffer:to-utf8 expected the Result enum definition");
  }
  if (!(buf instanceof Uint8Array)) {
    throw new TypeError(`&buffer:to-utf8 expected a Buffer, got: ${toString(buf, true)}`);
  }
  try {
    // Preserve a leading BOM and reject malformed UTF-8 instead of replacing with U+FFFD.
    const text = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true }).decode(buf);
    return new CalcitEnumValue(newTag("ok"), [text], resultType);
  } catch (cause) {
    const message = cause instanceof Error ? cause.message : String(cause);
    return new CalcitEnumValue(newTag("err"), [`invalid UTF-8 bytes: ${message}`], resultType);
  }
};

/** Construct an immutable Buffer (Uint8Array) from a List of byte numbers. */
export let _$n_buffer_$o_from_bytes = function (xs: CalcitValue): Uint8Array {
  if (arguments.length !== 1) {
    throw new Error("&buffer:from-bytes takes 1 argument");
  }
  if (!(xs instanceof CalcitList || xs instanceof CalcitSliceList)) {
    throw new TypeError(`&buffer:from-bytes expected a List, got: ${toString(xs, true)}`);
  }
  const len = xs.len();
  const buf = new Uint8Array(len);
  for (let idx = 0; idx < len; idx += 1) {
    const x = xs.get(idx);
    if (typeof x !== "number") {
      throw new TypeError(`&buffer:from-bytes expected a List of numbers, got: ${toString(x, true)}`);
    }
    buf[idx] = Math.min(255, Math.max(0, Math.round(x)));
  }
  return buf;
};

/** Convert an immutable Buffer (Uint8Array) into a List of byte numbers (0..=255). */
export let _$n_buffer_$o_to_bytes = function (buf: CalcitValue): CalcitSliceList {
  if (arguments.length !== 1) {
    throw new Error("&buffer:to-bytes takes 1 argument");
  }
  if (!(buf instanceof Uint8Array)) {
    throw new TypeError(`&buffer:to-bytes expected a Buffer, got: ${toString(buf, true)}`);
  }
  const out = new Array<number>(buf.length);
  for (let idx = 0; idx < buf.length; idx += 1) {
    out[idx] = buf[idx];
  }
  return new CalcitSliceList(out);
};

/** Read a single byte (0..=255) from an immutable Buffer at `idx`, returning Option<Number>. */
export let _$n_buffer_$o_get = function (buf: CalcitValue, idx: CalcitValue): CalcitValue {
  if (arguments.length !== 2) {
    throw new Error("&buffer:get takes 2 arguments");
  }
  if (!(buf instanceof Uint8Array)) {
    throw new TypeError(`&buffer:get expected a Buffer, got: ${toString(buf, true)}`);
  }
  if (typeof idx !== "number") {
    throw new TypeError(`&buffer:get expected a Number index, got: ${toString(idx, true)}`);
  }
  if (Number.isInteger(idx) && idx >= 0 && idx < buf.length) {
    return option_some(buf[idx]);
  }
  return option_none();
};

/** Slice an immutable Buffer [start..end), matching `&str:slice` clamping/range semantics. */
export let _$n_buffer_$o_slice = function (buf: CalcitValue, start: CalcitValue, end?: CalcitValue): Uint8Array {
  if (arguments.length < 2 || arguments.length > 3) {
    throw new Error("&buffer:slice takes 2 or 3 arguments");
  }
  if (!(buf instanceof Uint8Array)) {
    throw new TypeError(`&buffer:slice expected a Buffer, got: ${toString(buf, true)}`);
  }
  if (typeof start !== "number" || !Number.isInteger(start) || start < 0) {
    throw new Error(`&buffer:slice expected a valid index, but received: ${String(start)}`);
  }
  if (end !== undefined) {
    if (typeof end !== "number" || !Number.isInteger(end) || end < 0) {
      throw new Error(`&buffer:slice expected a valid index, but received: ${String(end)}`);
    }
    if (start >= end) {
      return new Uint8Array(0);
    }
    return buf.slice(start, end);
  }
  return buf.slice(start);
};

/** Concatenate two immutable Buffers into a new Buffer. */
export let _$n_buffer_$o_concat = function (a: CalcitValue, b: CalcitValue): Uint8Array {
  if (arguments.length !== 2) {
    throw new Error("&buffer:concat takes 2 arguments");
  }
  if (!(a instanceof Uint8Array)) {
    throw new TypeError(`&buffer:concat expected a Buffer, got: ${toString(a, true)}`);
  }
  if (!(b instanceof Uint8Array)) {
    throw new TypeError(`&buffer:concat expected a Buffer, got: ${toString(b, true)}`);
  }
  const out = new Uint8Array(a.length + b.length);
  out.set(a, 0);
  out.set(b, a.length);
  return out;
};

const assertJsStringValue = (value: unknown, op: string): string => {
  if (typeof value !== "string") {
    throw new TypeError(`${op} expected a JavaScript string primitive, got: ${toString(value as CalcitValue, true)}`);
  }
  return value;
};

/** Validate a primitive JavaScript string at the checked js-string boundary without relaxing js_cast. */
export let _$n_js_str_$o_check = function (s: CalcitValue): string {
  if (arguments.length !== 1) {
    throw new Error("&js-str:check takes 1 argument");
  }
  return assertJsStringValue(s, "js-string");
};

/** Invoke JavaScript String.prototype.toUpperCase() on a validated string primitive. */
export let _$n_js_str_$o_to_upper_case = function (s: CalcitValue): string {
  if (arguments.length !== 1) {
    throw new Error("&js-str:to-upper-case takes 1 argument");
  }
  return assertJsStringValue(s, "&js-str:to-upper-case").toUpperCase();
};

/** Invoke JavaScript String.prototype.toLowerCase() on a validated string primitive. */
export let _$n_js_str_$o_to_lower_case = function (s: CalcitValue): string {
  if (arguments.length !== 1) {
    throw new Error("&js-str:to-lower-case takes 1 argument");
  }
  return assertJsStringValue(s, "&js-str:to-lower-case").toLowerCase();
};

/** Invoke JavaScript String.prototype.replace(pattern, replacement) preserving single-match JS semantics. */
export let _$n_js_str_$o_replace = function (s: CalcitValue, pattern: CalcitValue, replacement: CalcitValue): string {
  if (arguments.length !== 3) {
    throw new Error("&js-str:replace takes 3 arguments");
  }
  const base = assertJsStringValue(s, "&js-str:replace");
  const pat = assertJsStringValue(pattern, "&js-str:replace");
  const rep = assertJsStringValue(replacement, "&js-str:replace");
  return base.replace(pat, rep);
};

/**
 * Invoke JavaScript String.prototype.replace(regex, callback) while adapting JS's
 * `(match, ...groups, offset, whole)` callback arguments to Calcit's 1-arg `Fn String (-> String)`.
 */
export let _$n_js_str_$o_replace_regex = function (
  s: CalcitValue,
  regex: CalcitValue,
  callback: CalcitValue,
): string {
  if (arguments.length !== 3) {
    throw new Error("&js-str:replace-regex takes 3 arguments");
  }
  const base = assertJsStringValue(s, "&js-str:replace-regex");
  if (!(regex instanceof RegExp)) {
    throw new TypeError(`&js-str:replace-regex expected a JavaScript RegExp, got: ${toString(regex, true)}`);
  }
  if (typeof callback !== "function") {
    throw new TypeError(`&js-str:replace-regex expected a callback function, got: ${toString(callback, true)}`);
  }
  return base.replace(regex, (matched: string) => {
    const out = callback(matched);
    return assertJsStringValue(out, "&js-str:replace-regex callback return");
  });
};

/**
 * Read a UTF-16 code unit from a validated JavaScript string primitive via String.prototype.charCodeAt(index).
 * Returns Option :some(codeUnit) for a valid non-negative integer index within UTF-16 length,
 * and Option :none for empty strings or negative/non-integer/out-of-bounds indices so JS NaN never leaks.
 */
export let _$n_js_str_$o_char_code_at = function (s: CalcitValue, idx: CalcitValue): CalcitEnumValue {
  if (arguments.length !== 2) {
    throw new Error("&js-str:char-code-at takes 2 arguments");
  }
  const base = assertJsStringValue(s, "&js-str:char-code-at");
  if (typeof idx !== "number") {
    throw new TypeError(`&js-str:char-code-at expected a number index, got: ${toString(idx, true)}`);
  }
  if (!Number.isInteger(idx) || idx < 0 || idx >= base.length) {
    return option_none();
  }
  return option_some(base.charCodeAt(idx));
};

/**
 * Validate a JavaScript callable (`typeof value === "function"`) at the checked js-callable boundary
 * without relaxing js_cast. Returns the original JS function reference unchanged so external-object
 * methods (such as `dayjs.extend(plugin)`) receive the underlying callable directly.
 */
export let _$n_js_callable_$o_check = function (value: CalcitValue): Function {
  if (arguments.length !== 1) {
    throw new Error("&js-callable:check takes 1 argument");
  }
  if (typeof value !== "function") {
    const kind = value === null ? "null" : typeof value;
    throw new TypeError(`js-callable expected a JavaScript function, got ${kind}`);
  }
  return value;
};

export let _$n_cirru_nth = (xs: CalcitCirruQuote, idx: number) => {
  if (xs instanceof CalcitCirruQuote) {
    return xs.nth(idx);
  } else {
    throw new Error("Expected a Cirru Quote");
  }
};

export let _$n_cirru_type = (xs: CalcitCirruQuote, idx: number) => {
  if (xs instanceof CalcitCirruQuote) {
    return Array.isArray(xs.value) ? newTag("list") : newTag("leaf");
  } else {
    throw new Error("Expected a Cirru Quote");
  }
};

export let _$n_hash = (x: CalcitValue): number => {
  return hashFunction(x);
};

export let _$n_cirru_quote_$o_to_list = function (x: CalcitCirruQuote): CalcitValue {
  if (arguments.length !== 1) throw new Error("&cirru-quote:to-list takes 1 argument");
  if (!(x instanceof CalcitCirruQuote)) {
    throw new Error(`&cirru-quote:to-list requires a Cirru quote, but received: ${toString(x, true)}`);
  }
  if (!Array.isArray(x.value)) {
    throw new Error(
      `&cirru-quote:to-list requires a list root, but received the leaf \`${x.value}\`; use .to-list for Option<List> or .leaf-text for the token`,
    );
  }
  return x.toList();
};

export let _$n_cirru_quote_$o_leaf_text = function (x: CalcitCirruQuote): string {
  if (arguments.length !== 1) throw new Error("&cirru-quote:leaf-text takes 1 argument");
  if (!(x instanceof CalcitCirruQuote)) {
    throw new Error(`&cirru-quote:leaf-text requires a Cirru quote, but received: ${toString(x, true)}`);
  }
  if (Array.isArray(x.value)) {
    throw new Error("&cirru-quote:leaf-text requires a leaf root, but received a list; use .leaf-text for Option<String>");
  }
  return x.value;
};

// special procs have to be defined manually
export let reduce = foldl;

let unavailableProc = (...xs: []) => {
  console.warn("NOT available for calcit-js");
};

// not available for calcit-js
export let _$n_reset_gensym_index_$x_ = unavailableProc;
export let gensym = unavailableProc;
export let macroexpand = unavailableProc;
export let macroexpand_all = unavailableProc;
export let _$n_get_calcit_running_mode = unavailableProc;
export let _$n_get_def_doc = unavailableProc;
export let _$n_get_def_schema = unavailableProc;
// A missing native lifecycle capability must not look like a successful Unit.
const unavailableNativeFfi = (operation: string): never => {
  throw new Error(`${operation}: native FFI capability is not available for calcit-js`);
};
export let _$n_ffi_response_resolve = (..._args: CalcitValue[]): never => unavailableNativeFfi("&ffi-response-resolve");
export let _$n_ffi_response_reject = (..._args: CalcitValue[]): never => unavailableNativeFfi("&ffi-response-reject");
export let _$n_ffi_task_cancel = (..._args: CalcitValue[]): never => unavailableNativeFfi("&ffi-task-cancel");

// already handled in code emitter
export let raise = unavailableProc;
