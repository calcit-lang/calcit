import { CalcitTag, CalcitSymbol, CalcitFn, CalcitRecur, compareUnicodeStrings } from "./calcit-data.mjs";
import { CalcitRef } from "./js-ref.mjs";
import { CalcitList, CalcitSliceList } from "./js-list.mjs";
import { CalcitStructValue } from "./js-struct-value.mjs";
import { CalcitImpl } from "./js-impl.mjs";
import { CalcitStructDef } from "./js-struct-def.mjs";
import { CalcitEnumDef } from "./js-enum-def.mjs";
import { CalcitUnionDef } from "./js-union-def.mjs";
import { CalcitMap, CalcitSliceMap } from "./js-map.mjs";
import { CalcitSet as CalcitSet } from "./js-set.mjs";
import { CalcitEnumValue } from "./js-enum-value.mjs";
import { CalcitCirruQuote, cirru_deep_equal } from "./js-cirru.mjs";
import { CalcitTrait, traitIdentity } from "./js-trait.mjs";
import { CalcitAnyBox } from "./js-any-box.mjs";
import { CalcitDynTrait } from "./js-dyn-trait.mjs";

export type CalcitValue =
  | string
  | number
  | boolean
  | CalcitMap
  | CalcitSliceMap
  | CalcitList
  | CalcitSliceList
  | CalcitSet
  | CalcitTag
  | CalcitSymbol
  | CalcitRef
  | CalcitEnumValue
  | CalcitFn
  | CalcitRecur // should not be exposed to function
  | CalcitStructValue
  | CalcitImpl
  | CalcitTrait
  | CalcitDynTrait
  | CalcitStructDef
  | CalcitEnumDef
  | CalcitUnionDef
  | CalcitCirruQuote
  | CalcitAnyBox
  | Uint8Array
  | undefined
  | null;

export let isLiteral = (x: CalcitValue): boolean => {
  if (x == null) return true;
  if (typeof x == "string") return true;
  if (typeof x == "boolean") return true;
  if (typeof x == "number") return true;
  if (x instanceof CalcitTag) return true;
  if (x instanceof CalcitSymbol) return true;
  return false;
};

enum PseudoTypeIndex {
  nil,
  unit,
  bool,
  number,
  symbol,
  tag,
  string,
  ref,
  enum_value,
  buffer,
  recur,
  list,
  set,
  map,
  struct_value,
  struct_def,
  enum_def,
  union_def,
  trait,
  dyn_trait,
  impl,
  fn,
  cirru_quote,
  any_box,
}

let typeAsInt = (x: CalcitValue): number => {
  // based on order used in Ord trait
  if (x === null) return PseudoTypeIndex.nil;
  if (x === undefined) return PseudoTypeIndex.unit;
  let t = typeof x;
  if (t === "boolean") return PseudoTypeIndex.bool;
  if (t === "number") return PseudoTypeIndex.number;
  if (x instanceof CalcitSymbol) return PseudoTypeIndex.symbol;
  if (x instanceof CalcitTag) return PseudoTypeIndex.tag;
  if (t === "string") return PseudoTypeIndex.string;
  if (x instanceof CalcitRef) return PseudoTypeIndex.ref;
  if (x instanceof CalcitEnumValue) return PseudoTypeIndex.enum_value;
  if (x instanceof Uint8Array) return PseudoTypeIndex.buffer;
  if (x instanceof CalcitRecur) return PseudoTypeIndex.recur;
  if (x instanceof CalcitList || x instanceof CalcitSliceList) return PseudoTypeIndex.list;
  if (x instanceof CalcitSet) return PseudoTypeIndex.set;
  if (x instanceof CalcitMap || x instanceof CalcitSliceMap) return PseudoTypeIndex.map;
  if (x instanceof CalcitStructValue) return PseudoTypeIndex.struct_value;
  if (x instanceof CalcitImpl) return PseudoTypeIndex.impl;
  if (x instanceof CalcitStructDef) return PseudoTypeIndex.struct_def;
  if (x instanceof CalcitEnumDef) return PseudoTypeIndex.enum_def;
  if (x instanceof CalcitUnionDef) return PseudoTypeIndex.union_def;
  if (x instanceof CalcitTrait) return PseudoTypeIndex.trait;
  if (x instanceof CalcitDynTrait) return PseudoTypeIndex.dyn_trait;
  if (x instanceof CalcitCirruQuote) return PseudoTypeIndex.cirru_quote;
  if (x instanceof CalcitAnyBox) return PseudoTypeIndex.any_box;
  // proc, fn, macro, syntax, not distinguished
  if (t === "function") return PseudoTypeIndex.fn;
  throw new Error("unknown type to compare");
};

let rawCompare = (x: any, y: any): number => {
  if (x < y) {
    return -1;
  } else if (x > y) {
    return 1;
  } else {
    return 0;
  }
};

/** total order over numbers: `-0` equals `0`, NaN equals NaN and sorts after every number */
export let compareNumbers = (x: number, y: number): number => {
  if (x < y) return -1;
  if (x > y) return 1;
  return (Number.isNaN(x) ? 1 : 0) - (Number.isNaN(y) ? 1 : 0);
};

/** lexicographic order over two sequences of values, a shorter prefix sorts first (same as Rust `Vec::cmp`) */
let compareSequences = (xs: CalcitValue[], ys: CalcitValue[]): number => {
  let n = Math.min(xs.length, ys.length);
  for (let i = 0; i < n; i++) {
    let order = _$n_compare(xs[i], ys[i]);
    if (order !== 0) return order;
  }
  return rawCompare(xs.length, ys.length);
};

let listToArray = (x: CalcitList | CalcitSliceList): CalcitValue[] => Array.from(x.items());

/** lexicographic order matching Rust `enum Cirru { Leaf(..), List(..) }` */
const compareCirruNodes = (a: unknown, b: unknown): number => {
  const aIsLeaf = typeof a === "string";
  const bIsLeaf = typeof b === "string";
  if (aIsLeaf && bIsLeaf) {
    return compareUnicodeStrings(a, b);
  }
  if (aIsLeaf !== bIsLeaf) {
    return aIsLeaf ? -1 : 1;
  }
  if (!Array.isArray(a) || !Array.isArray(b)) {
    throw new Error("CalcitCirruQuote contains invalid Cirru node");
  }
  const n = Math.min(a.length, b.length);
  for (let i = 0; i < n; i++) {
    const order = compareCirruNodes(a[i], b[i]);
    if (order !== 0) return order;
  }
  return rawCompare(a.length, b.length);
};

// Plain functions compare by identity. IDs are process-local, never serialized,
// and kept weakly so ordering does not retain closures or mutate frozen hosts.
const functionOrderIds = new WeakMap<CalcitFn, number>();
let nextFunctionOrderId = 0;
const functionOrderId = (fn: CalcitFn): number => {
  let id = functionOrderIds.get(fn);
  if (id === undefined) {
    id = ++nextFunctionOrderId;
    functionOrderIds.set(fn, id);
  }
  return id;
};

export let _$n_compare = (a: CalcitValue, b: CalcitValue): number => {
  if (a === b) return 0;
  let ta = typeAsInt(a);
  let tb = typeAsInt(b);
  if (ta === tb) {
    switch (ta) {
      case PseudoTypeIndex.nil:
      case PseudoTypeIndex.unit:
        return 0;
      case PseudoTypeIndex.bool:
        return rawCompare(a, b);
      case PseudoTypeIndex.number:
        return compareNumbers(a as number, b as number);
      case PseudoTypeIndex.tag:
        return compareUnicodeStrings((a as CalcitTag).value, (b as CalcitTag).value);
      case PseudoTypeIndex.symbol:
        return compareUnicodeStrings((a as CalcitSymbol).value, (b as CalcitSymbol).value);
      case PseudoTypeIndex.string:
        return compareUnicodeStrings(a as string, b as string);
      case PseudoTypeIndex.ref:
        return compareUnicodeStrings((a as CalcitRef).path, (b as CalcitRef).path);
      case PseudoTypeIndex.trait:
        return rawCompare(traitIdentity(a as CalcitTrait), traitIdentity(b as CalcitTrait));
      case PseudoTypeIndex.dyn_trait: {
        const left = a as CalcitDynTrait;
        const right = b as CalcitDynTrait;
        const traitOrd = rawCompare(traitIdentity(left.traitDef), traitIdentity(right.traitDef));
        return traitOrd !== 0 ? traitOrd : _$n_compare(left.value, right.value);
      }
      case PseudoTypeIndex.fn: {
        const left = a as CalcitFn & { __calcitMethodName?: string };
        const right = b as CalcitFn & { __calcitMethodName?: string };
        // Method closures use name equality, unlike ordinary function values.
        if (left.__calcitMethodName != null || right.__calcitMethodName != null) {
          if (left.__calcitMethodName == null) return -1;
          if (right.__calcitMethodName == null) return 1;
          return compareUnicodeStrings(left.__calcitMethodName, right.__calcitMethodName);
        }
        return rawCompare(functionOrderId(left), functionOrderId(right));
      }
      case PseudoTypeIndex.impl: {
        const left = a as CalcitImpl;
        const right = b as CalcitImpl;
        const nameOrder = compareUnicodeStrings(left.name.value, right.name.value);
        if (nameOrder !== 0) return nameOrder;
        if (left.origin == null && right.origin != null) return -1;
        if (left.origin != null && right.origin == null) return 1;
        if (left.origin != null && right.origin != null) {
          const originOrder = rawCompare(traitIdentity(left.origin), traitIdentity(right.origin));
          if (originOrder !== 0) return originOrder;
        }
        return compareSequences(left.fields, right.fields) || compareSequences(left.values, right.values);
      }
      case PseudoTypeIndex.struct_def: {
        const left = a as CalcitStructDef;
        const right = b as CalcitStructDef;
        const referenceOrder = left.definitionRef === right.definitionRef ? 0
          : left.definitionRef == null ? -1 : right.definitionRef == null ? 1
            : compareUnicodeStrings(left.definitionRef, right.definitionRef);
        return referenceOrder || compareUnicodeStrings(left.name.value, right.name.value)
          || compareSequences(left.fields, right.fields) || compareSequences(left.fieldTypeIdentities, right.fieldTypeIdentities)
          || compareSequences(left.generics, right.generics) || _$n_compare(left.whereBounds, right.whereBounds)
          || rawCompare(left.impls.length, right.impls.length) || compareSequences(left.impls, right.impls);
      }
      case PseudoTypeIndex.struct_value: {
        const left = a as CalcitStructValue;
        const right = b as CalcitStructValue;
        const nameOrder = compareUnicodeStrings(left.name.value, right.name.value);
        if (nameOrder !== 0) return nameOrder;
        const leftRef = left.structRef.definitionRef;
        const rightRef = right.structRef.definitionRef;
        if (leftRef !== rightRef) {
          if (leftRef == null) return -1;
          if (rightRef == null) return 1;
          return compareUnicodeStrings(leftRef, rightRef);
        }
        for (let index = 0; index < Math.min(left.fields.length, right.fields.length); index++) {
          const fieldOrder = compareUnicodeStrings(left.fields[index].value, right.fields[index].value);
          if (fieldOrder !== 0) return fieldOrder;
        }
        const fieldCountOrder = rawCompare(left.fields.length, right.fields.length);
        if (fieldCountOrder !== 0) return fieldCountOrder;
        for (let index = 0; index < Math.min(left.values.length, right.values.length); index++) {
          const valueOrder = _$n_compare(left.values[index], right.values[index]);
          if (valueOrder !== 0) return valueOrder;
        }
        return rawCompare(left.values.length, right.values.length);
      }
      case PseudoTypeIndex.cirru_quote:
        return compareCirruNodes((a as CalcitCirruQuote).value, (b as CalcitCirruQuote).value);
      case PseudoTypeIndex.recur:
        return compareSequences((a as CalcitRecur).args, (b as CalcitRecur).args);
      case PseudoTypeIndex.any_box: {
        const left = a as CalcitAnyBox;
        const right = b as CalcitAnyBox;
        return compareUnicodeStrings(left.typeKey, right.typeKey) || _$n_compare(left.value, right.value);
      }
      case PseudoTypeIndex.list:
        return compareSequences(listToArray(a as CalcitList), listToArray(b as CalcitList));
      case PseudoTypeIndex.enum_value: {
        const left = a as CalcitEnumValue;
        const right = b as CalcitEnumValue;
        const tagOrder = _$n_compare(left.tag, right.tag);
        if (tagOrder !== 0) return tagOrder;
        return compareSequences(left.extra, right.extra);
      }
      case PseudoTypeIndex.buffer: {
        const left = a as Uint8Array;
        const right = b as Uint8Array;
        const n = Math.min(left.length, right.length);
        for (let i = 0; i < n; i++) {
          if (left[i] !== right[i]) return left[i] < right[i] ? -1 : 1;
        }
        return rawCompare(left.length, right.length);
      }
      case PseudoTypeIndex.union_def: {
        // Native order: name, then member type forms.
        const left = a as CalcitUnionDef;
        const right = b as CalcitUnionDef;
        const nameOrder = compareUnicodeStrings(left.name, right.name);
        if (nameOrder !== 0) return nameOrder;
        return compareSequences(left.members, right.members);
      }
      case PseudoTypeIndex.enum_def: {
        const left = a as CalcitEnumDef;
        const right = b as CalcitEnumDef;
        const leftRef = left.prototype.structRef.definitionRef;
        const rightRef = right.prototype.structRef.definitionRef;
        if (leftRef !== rightRef) {
          if (leftRef == null) return -1;
          if (rightRef == null) return 1;
          return compareUnicodeStrings(leftRef, rightRef);
        }
        const nameOrder = compareUnicodeStrings(left.name(), right.name());
        if (nameOrder !== 0) return nameOrder;
        const variantCountOrder = rawCompare(left.prototype.fields.length, right.prototype.fields.length);
        if (variantCountOrder !== 0) return variantCountOrder;
        for (let index = 0; index < left.prototype.fields.length; index++) {
          const tagOrder = _$n_compare(left.prototype.fields[index], right.prototype.fields[index]);
          if (tagOrder !== 0) return tagOrder;
          const leftPayload = left.prototype.values[index];
          const rightPayload = right.prototype.values[index];
          // Native orders variant payloads by arity before comparing types.
          if ((leftPayload instanceof CalcitList || leftPayload instanceof CalcitSliceList)
            && (rightPayload instanceof CalcitList || rightPayload instanceof CalcitSliceList)) {
            const arityOrder = rawCompare(leftPayload.len(), rightPayload.len());
            if (arityOrder !== 0) return arityOrder;
          }
          const payloadOrder = _$n_compare(leftPayload, rightPayload);
          if (payloadOrder !== 0) return payloadOrder;
        }
        return rawCompare(left.impls.length, right.impls.length) || compareSequences(left.impls, right.impls);
      }
      case PseudoTypeIndex.set: {
        // like native: smaller sets first, then the sorted elements
        const left = Array.from((a as CalcitSet).values());
        const right = Array.from((b as CalcitSet).values());
        const sizeOrder = rawCompare(left.length, right.length);
        if (sizeOrder !== 0) return sizeOrder;
        return compareSequences(left.sort(_$n_compare), right.sort(_$n_compare));
      }
      case PseudoTypeIndex.map: {
        // like native: smaller maps first, then the (key, value) pairs sorted by key and value
        const sortPairs = (pairs: Array<[CalcitValue, CalcitValue]>) =>
          pairs.sort((x, y) => _$n_compare(x[0], y[0]) || _$n_compare(x[1], y[1]));
        const left = sortPairs((a as CalcitMap).pairs());
        const right = sortPairs((b as CalcitMap).pairs());
        const sizeOrder = rawCompare(left.length, right.length);
        if (sizeOrder !== 0) return sizeOrder;
        for (let i = 0; i < left.length; i++) {
          const order = _$n_compare(left[i][0], right[i][0]) || _$n_compare(left[i][1], right[i][1]);
          if (order !== 0) return order;
        }
        return 0;
      }
      default:
        throw new Error(`unsupported comparison for type index ${ta}`);
    }
  } else {
    return rawCompare(ta, tb);
  }
};
