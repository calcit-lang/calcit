import { initTernaryTreeMap, Hash, insert } from "@calcit/ternary-tree";
import { CalcitValue } from "./js-primes.mjs";
import { option_none, option_some } from "./js-option-value.mjs";
import { core_enum_value } from "./js-core-enum-value.mjs";
import { CalcitImpl } from "./js-impl.mjs";
import {
  newTag,
  castTag,
  toString,
  CalcitTag,
  CalcitSymbol,
  getStringName,
  findInFields,
  compareTagNames,
  canonicalizeTagPairs,
} from "./calcit-data.mjs";

import { CalcitMap, CalcitSliceMap } from "./js-map.mjs";

import { CalcitStructDef } from "./js-struct-def.mjs";
import { valueMatchesTypeForm } from "./js-type-form.mjs";

/// Field writes check the declared field type, like the native runtime.
export let assertFieldValue = (structRef: CalcitStructDef, idx: number, value: CalcitValue, operation: string, requireEvidence = false): void => {
  const fieldType = structRef?.fieldTypes?.[idx];
  const validator = structRef?.fieldValidators?.[idx];
  if (validator != null ? !validator(value, requireEvidence)
    : fieldType != null && !valueMatchesTypeForm(value, fieldType, requireEvidence)) {
    throw new Error(`${operation} field :${structRef.fields[idx].value} expects type ${toString(fieldType, true)}, but received ${toString(value, true)}`);
  }
};

export class CalcitStructValue {
  name: CalcitTag;
  fields: Array<CalcitTag>;
  values: Array<CalcitValue>;
  structRef: CalcitStructDef;
  cachedHash: Hash;
  constructor(
    name: CalcitTag,
    fields: Array<CalcitTag>,
    values?: Array<CalcitValue>,
    structRef?: CalcitStructDef,
    canonical: boolean = false
  ) {
    this.name = name;
    if (canonical && structRef != null) {
      this.fields = fields;
      this.values = values ?? new Array(fields.length);
      this.structRef = structRef;
    } else {
      const fieldNames = fields.map(castTag);
      const sourceValues = values ?? new Array(fieldNames.length);
      const [canonicalFields, canonicalValues] = canonicalizeTagPairs(fieldNames, sourceValues, "CalcitStructValue");
      this.fields = canonicalFields;
      this.values = canonicalValues;
      this.structRef = structRef ?? new CalcitStructDef(name, canonicalFields, new Array(canonicalFields.length).fill(null));
    }
    this.cachedHash = null;
  }
  get(k: CalcitValue) {
    let field = castTag(k);
    let idx = findInFields(this.fields, field);
    if (idx >= 0) {
      return this.values[idx];
    } else {
      return undefined;
    }
  }
  getRequired(k: CalcitValue): CalcitValue {
    const value = this.get(k);
    if (value !== undefined) return value;
    throw new Error(`struct '${this.name.value}' does not define field ${castTag(k).toString()}`);
  }
  getOrNil(k: CalcitValue) {
    let field = castTag(k);
    let idx = findInFields(this.fields, field);
    if (idx >= 0) {
      return this.values[idx];
    } else {
      return undefined;
    }
  }
  assoc(k: CalcitValue, v: CalcitValue): CalcitStructValue {
    const field = castTag(k);
    const idx = findInFields(this.fields, field);
    if (idx < 0) {
      throw new Error(`&struct:assoc invalid field ${field.toString()} for struct '${this.name.value}'`);
    }
    assertFieldValue(this.structRef, idx, v, "&struct:assoc", true);
    const values = this.values.slice();
    values[idx] = v;
    return new CalcitStructValue(this.name, this.fields, values, this.structRef, true);
  }
  nthAt(index: CalcitValue, field: CalcitValue): CalcitValue {
    const idx = checkedStructIndex(index, "&struct:nth");
    this.assertFieldAt(idx, field, "&struct:nth");
    return this.values[idx];
  }
  assocAt(index: CalcitValue, field: CalcitValue, value: CalcitValue): CalcitStructValue {
    const idx = checkedStructIndex(index, "&struct:assoc-at");
    this.assertFieldAt(idx, field, "&struct:assoc-at");
    assertFieldValue(this.structRef, idx, value, "&struct:assoc-at");
    const values = this.values.slice();
    values[idx] = value;
    return new CalcitStructValue(this.name, this.fields, values, this.structRef, true);
  }
  withAt(...triples: CalcitValue[]): CalcitStructValue {
    if (triples.length % 3 !== 0) {
      throw new Error("&struct:with-at expected index/tag/value triples");
    }
    const values = this.values.slice();
    for (let base = 0; base < triples.length; base += 3) {
      const idx = checkedStructIndex(triples[base], "&struct:with-at");
      this.assertFieldAt(idx, triples[base + 1], "&struct:with-at");
      assertFieldValue(this.structRef, idx, triples[base + 2], "&struct:with-at");
      values[idx] = triples[base + 2];
    }
    return new CalcitStructValue(this.name, this.fields, values, this.structRef, true);
  }
  private assertFieldAt(idx: number, field: CalcitValue, operation: string): void {
    if (idx >= this.fields.length) {
      throw new Error(`${operation} index ${idx} out of range for struct '${this.name.value}' with ${this.fields.length} fields`);
    }
    const fieldTag = castTag(field);
    const expectedTag = this.fields[idx];
    if (expectedTag.value !== fieldTag.value) {
      throw new Error(`${operation} index ${idx} expects field :${expectedTag.value}, but received :${fieldTag.value}`);
    }
  }
  /** return -1 for missing */
  findIndex(k: CalcitValue) {
    let field = castTag(k);
    let idx = findInFields(this.fields, field);
    return idx;
  }
  contains(k: CalcitValue) {
    let idx = this.findIndex(k);
    return idx >= 0;
  }
  toString(disableJsDataWarning: boolean = false): string {
    // Optimize string building using array join instead of concatenation
    const parts = this.name.value === "_" ? ["(%{} _"] : ["(%{} '", this.name.value];
    for (let idx = 0; idx < this.fields.length; idx++) {
      parts.push(" (", this.fields[idx].toString(), " ", toString(this.values[idx], true, disableJsDataWarning), ")");
    }
    parts.push(")");
    return parts.join("");
  }
  withImpls(impl: CalcitValue | CalcitImpl[]): CalcitStructValue {
    let nextImpls: CalcitImpl[];
    if (impl instanceof CalcitImpl) {
      nextImpls = [impl];
    } else if (Array.isArray(impl)) {
      nextImpls = impl;
    } else {
      throw new Error("Expected an impl or array of impls");
    }
    let nextStruct = this.structRef.withImpls(this.structRef.impls.concat(nextImpls));
    return new CalcitStructValue(this.name, this.fields, this.values, nextStruct, true);
  }
}

export let new_struct_value = (name: CalcitValue, ...fields: Array<CalcitValue>): CalcitValue => {
  let fieldNames = fields.map(castTag).sort(compareTagNames);
  assertUniqueFields(fieldNames, "Unexpected duplication in struct fields");
  return new CalcitStructValue(castTag(name), fieldNames);
};

export let new_impl_struct_value = (impl: CalcitImpl, name: CalcitValue, ...fields: Array<CalcitValue>): CalcitValue => {
  let fieldNames = fields.map(castTag).sort(compareTagNames);
  assertUniqueFields(fieldNames, "Unexpected duplication in struct fields");
  let nameTag = castTag(name);
  let structRef = new CalcitStructDef(nameTag, fieldNames, new Array(fieldNames.length).fill(null), [impl]);
  return new CalcitStructValue(nameTag, fieldNames, undefined, structRef);
};

/** Loose record: `?{} :field1 val1 :field2 val2` – record without a declared struct.
 *  Fields use the same lexical layout as named structs. The record name is "_". */
export let _$q__$M_ = (...xs: Array<CalcitValue>): CalcitValue => {
  if (xs.length % 2 !== 0) {
    throw new Error("?{} expected pairs of :field value");
  }
  let pairs: Array<[CalcitTag, CalcitValue]> = [];
  for (let i = 0; i < xs.length; i += 2) {
    pairs.push([castTag(xs[i]), xs[i + 1]]);
  }
  pairs.sort((a, b) => compareTagNames(a[0], b[0]));
  // Check for duplicate fields after sorting
  for (let i = 1; i < pairs.length; i++) {
    if (pairs[i][0].value === pairs[i - 1][0].value) {
      throw new Error(`?{} received duplicate field: :${getStringName(pairs[i][0])}`);
    }
  }
  let fieldNames = pairs.map((p) => p[0]);
  let values = pairs.map((p) => p[1]);
  let looseTag = newTag("_");
  return new CalcitStructValue(looseTag, fieldNames, values);
};

function checkedStructIndex(value: CalcitValue, operation: string): number {
  if (typeof value !== "number" || !Number.isSafeInteger(value) || value < 0) {
    throw new Error(`${operation} expected a non-negative integer index, but received: ${value}`);
  }
  return value;
}

function assertUniqueFields(fields: CalcitTag[], message: string): void {
  for (let idx = 1; idx < fields.length; idx++) {
    if (fields[idx - 1].value === fields[idx].value) {
      throw new Error(`${message}: ${fields[idx].toString()}`);
    }
  }
}

export let fieldsEqual = (xs: Array<CalcitTag>, ys: Array<CalcitTag>): boolean => {
  if (xs === ys) {
    return true; // special case, referential equal
  }
  if (xs.length !== ys.length) {
    return false;
  }
  for (let idx = 0; idx < xs.length; idx++) {
    if (xs[idx] !== ys[idx]) {
      return false;
    }
  }
  return true;
};

// Share complete construction without spreading map contents into call arguments.
const constructStruct = (proto: CalcitValue, xs: Array<CalcitValue>): CalcitValue => {
  if (!(proto instanceof CalcitStructDef)) {
    throw new Error("Expected prototype to be a StructDef");
  }
  if (xs.length % 2 !== 0) {
    throw new Error("Expected even number of key/value");
  }
  if (xs.length !== proto.fields.length * 2) {
    throw new Error("fields size does not match");
  }
  const values = new Array<CalcitValue>(proto.fields.length);
  const seen = new Set<number>();
  for (let i = 0; i < xs.length; i += 2) {
    const key = xs[i];
    if (!(key instanceof CalcitTag) && !(key instanceof CalcitSymbol) && typeof key !== "string") {
      throw new Error("&%{} requires field in string/tag/symbol");
    }
    const idx = findInFields(proto.fields, castTag(key));
    if (idx < 0) {
      throw new Error("invalid field name for this struct");
    }
    if (seen.has(idx)) {
      throw new Error("struct field already has value, probably duplicated key");
    }
    seen.add(idx);
    assertFieldValue(proto, idx, xs[i + 1], "&%{}");
    values[idx] = xs[i + 1];
  }
  return new CalcitStructValue(proto.name, proto.fields, values, proto, true);
};

export let _$n__PCT__$M_ = (proto: CalcitValue, ...xs: Array<CalcitValue>): CalcitValue => constructStruct(proto, xs);

/// update record with new values
export let _$n_struct_$o_with = (proto: CalcitValue, ...xs: Array<CalcitValue>): CalcitValue => {
  if (proto instanceof CalcitStructValue) {
    if (xs.length % 2 !== 0) {
      throw new Error("Expected even number of key/value");
    }
    let values = proto.values.slice();
    for (let i = 0; i < xs.length; i += 2) {
      let k = castTag(xs[i]);
      let v = xs[i + 1];
      let idx = findInFields(proto.fields, k);
      if (idx < 0) {
        throw new Error(`Cannot find field ${k} among ${proto.fields}`);
      }
      assertFieldValue(proto.structRef, idx, v, "&struct:with", true);
      values[idx] = v;
    }
    return new CalcitStructValue(proto.name, proto.fields, values, proto.structRef, true);
  } else {
    throw new Error("Expected prototype to be a StructDef");
  }
};

/// Checked non-throwing struct field update returning `Result S String`.
export let _$n_struct_$o_try_with = (proto: CalcitValue, ...xs: Array<CalcitValue>): CalcitValue => {
  if (xs.length < 2 || xs.length % 2 !== 0) {
    throw new Error("&struct:try-with expected a struct and one or more key/value pairs");
  }
  const resultErr = (msg: string): CalcitValue => core_enum_value("calcit.core/Result", "err", [msg]);
  if (!(proto instanceof CalcitStructValue)) {
    return resultErr(`&struct:try-with requires a struct value as prototype, but received: ${toString(proto, false)}`);
  }
  let values = proto.values.slice();
  for (let i = 0; i < xs.length; i += 2) {
    const rawKey = xs[i];
    if (!(rawKey instanceof CalcitTag) && !(rawKey instanceof CalcitSymbol) && typeof rawKey !== "string") {
      return resultErr(`&struct:try-with requires field in string/tag, but received: ${toString(rawKey, false)}`);
    }
    const k = castTag(rawKey);
    const v = xs[i + 1];
    const idx = findInFields(proto.fields, k);
    if (idx < 0) {
      return resultErr(`&struct:try-with unexpected field ${k} for struct: ${proto.fields}`);
    }
    try {
      assertFieldValue(proto.structRef, idx, v, "&struct:try-with", true);
    } catch (err) {
      return resultErr(err instanceof Error ? err.message : String(err));
    }
    values[idx] = v;
  }
  return core_enum_value("calcit.core/Result", "ok", [
    new CalcitStructValue(proto.name, proto.fields, values, proto.structRef, true),
  ]);
};

export let _$n_struct_$o_get_name = (x: CalcitValue): CalcitTag => {
  if (x instanceof CalcitStructValue) {
    return x.name;
  } else {
    throw new Error("Expected a struct value");
  }
};

export let _$n_struct_$o_definition = (x: CalcitValue): CalcitValue => {
  if (x instanceof CalcitStructValue) {
    if (x.name.value === "_") return option_none();
    return x.structRef == null ? option_none() : option_some(x.structRef);
  } else {
    throw new Error("Expected a struct value");
  }
};

export let _$n_struct_$o_from_map = (proto: CalcitValue, data: CalcitValue): CalcitValue => {
  if (!(proto instanceof CalcitStructDef)) {
    throw new Error("Expected prototype to be struct");
  }
  if (!(data instanceof CalcitMap) && !(data instanceof CalcitSliceMap)) {
    throw new Error("&struct:from-map requires a Map");
  }
  const fields: CalcitValue[] = [];
  for (const [key, value] of data.pairs()) {
    if (!(key instanceof CalcitTag) && typeof key !== "string") {
      throw new Error("&struct:from-map requires field in string/tag");
    }
    fields.push(key, value);
  }
  return constructStruct(proto, fields);
};

export let _$n_struct_$o_to_map = (x: CalcitValue): CalcitValue => {
  if (x instanceof CalcitStructValue) {
    var dict: Array<CalcitValue> = [];
    for (let idx = 0; idx < x.fields.length; idx++) {
      dict.push(x.fields[idx], x.values[idx]);
    }
    return new CalcitSliceMap(dict);
  } else {
    throw new Error("Expected a struct value");
  }
};

export let _$n_struct_$o_matches_$q_ = (x: CalcitValue, y: CalcitValue): boolean => {
  let targetStruct: CalcitStructDef;
  if (y instanceof CalcitStructValue) {
    targetStruct = y.structRef;
  } else if (y instanceof CalcitStructDef) {
    targetStruct = y;
  } else {
    throw new Error("Expected second argument to be a struct value or StructDef");
  }

  if (x instanceof CalcitStructValue) {
    // Host-created values can carry a definition inconsistent with their
    // actual header/layout; preserve those checks before trusting the owner.
    if (x.name !== targetStruct.name || !fieldsEqual(x.fields, targetStruct.fields)) {
      return false;
    }
    return targetStruct.definitionRef == null || x.structRef.sameNominalDefinition(targetStruct);
  } else {
    throw new Error("Expected first argument to be a struct value");
  }
};

export function _$n_struct_$o_extend_as(obj: CalcitValue, new_name: CalcitValue, new_key: CalcitValue, new_value: CalcitValue) {
  if (arguments.length !== 4) throw new Error(`Expected 4 arguments, got ${arguments.length}`);
  if (!(obj instanceof CalcitStructValue)) throw new Error("Expected a struct value");
  let field = castTag(new_key);
  let new_name_tag = castTag(new_name);
  let new_fields: CalcitTag[] = [];
  let new_values: CalcitValue[] = [];
  let inserted = false;

  for (let i = 0; i < obj.fields.length; i++) {
    let k = obj.fields[i];
    if (inserted) {
      new_fields.push(k);
      new_values.push(obj.values[i]);
    } else {
      let ordering = compareTagNames(field, k);
      if (ordering < 0) {
        new_fields.push(field);
        new_values.push(new_value);
        inserted = true;

        new_fields.push(k);
        new_values.push(obj.values[i]);
      } else if (ordering > 0) {
        new_fields.push(k);
        new_values.push(obj.values[i]);
      } else {
        throw new Error("Cannot extend an existing struct field");
      }
    }
  }
  if (!inserted) {
    new_fields.push(field);
    new_values.push(new_value);
  }

  return new CalcitStructValue(new_name_tag, new_fields, new_values);
}
