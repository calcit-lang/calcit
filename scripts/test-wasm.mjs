#!/usr/bin/env node
// Verify WASM codegen: load program.wasm and check exported function results.
// Usage: node scripts/test-wasm.mjs

import { readFileSync, existsSync } from "fs";
import assert from "node:assert/strict";

const wasmPath = process.argv[2] ?? "js-out/program.wasm";
const wasm = readFileSync(wasmPath);
const mod = new WebAssembly.Module(wasm);
const isPerceus = WebAssembly.Module.exports(mod).some((item) => item.name === "__perceus_live_allocs");

// Collect values printed from WASM for test assertions
const wasmLog = [];

let inst;
function makeHostImports() {
  return {
    math: {
      pow: Math.pow,
      sin: Math.sin,
      cos: Math.cos,
    },
    io: {
      // log_line(channel, ptr) — one formatted line, routed to stdout (1) or stderr (2).
      log_line: (channel, ptr) => {
        if (channel !== 1 && channel !== 2) throw new Error(`io.log_line received invalid channel ${channel}`);
        const text = readWasmStr(ptr);
        if (text === null) throw new Error("io.log_line expected a tagged string pointer");
        (channel === 2 ? console.error : console.log)("[wasm-println]", text);
        wasmLog.push(text);
        return 0;
      },
      // log_value(v: f64) — decode v and print using host memory view
      log_value: (v) => {
        const text = readWasmStr(v);
        if (text !== null) {
          console.log("[wasm-println]", text);
          wasmLog.push(text);
          return 0;
        }
        // Fall back: print as number
        console.log("[wasm-println]", v);
        wasmLog.push(v);
        return 0;
      },
      // log_str(ptr) — log a heap string directly (efficient string logging)
      log_str: (ptr) => {
        const s = readWasmStr(ptr);
        if (s !== null) {
          console.log("[wasm-println]", s);
          wasmLog.push(s);
        }
        return 0;
      },
      // read_file_str(ptr) — read file contents as string; returns ptr to new heap string or nil (0)
      read_file_str: (ptr) => {
        const path = readWasmStr(ptr);
        if (path === null) return 0;
        try {
          const content = readFileSync(path, "utf-8");
          return makeWasmStr(content);
        } catch (e) {
          console.error("[wasm] read_file_str failed:", e.message);
          return 0;
        }
      },
      // file_exists(ptr) — check if file exists; returns 1.0 or 0.0
      file_exists: (ptr) => {
        const path = readWasmStr(ptr);
        if (path === null) return 0;
        return existsSync(path) ? 1.0 : 0.0;
      },
      // parse_json(ptr) — parse JSON string; returns ptr to parsed value or nil (0)
      parse_json: (ptr) => {
        const jsonStr = readWasmStr(ptr);
        if (jsonStr === null) return 0;
        try {
          const parsed = JSON.parse(jsonStr);
          // For now, just return the stringified version as a debug hint
          // Full JSON value translation would require more complex WASM data structures
          const hint = JSON.stringify(parsed);
          return makeWasmStr(hint);
        } catch (e) {
          console.error("[wasm] parse_json failed:", e.message);
          return 0;
        }
      },
      // current_time() — get current time in milliseconds
      current_time: () => {
        return performance.now();
      },
      // get_env(ptr) — get environment variable; returns ptr to value string or nil (0)
      get_env: (ptr) => {
        const key = readWasmStr(ptr);
        if (key === null) return 0;
        const value = process.env[key];
        if (value === undefined) return 0;
        return makeWasmStr(value);
      },
    },
    // User-declared FFI import used by `defwasm-import` regression tests.
    host: {
      "string-upcase": (ptr) => {
        const input = readWasmStr(ptr);
        if (input === null) return 0;
        return makeWasmStr(input.toUpperCase());
      },
    },
  };
}
inst = new WebAssembly.Instance(mod, makeHostImports());
const e = inst.exports;

let fail = 0;

function checkModuleContract(label, matched) {
  if (matched) {
    console.log(`  ${label}  OK`);
  } else {
    console.log(`  ${label}  FAIL`);
    fail++;
  }
}

const moduleExports = new Set(WebAssembly.Module.exports(mod).filter((item) => item.kind === "function").map((item) => item.name));
checkModuleContract("exports wasm-ffi-add", moduleExports.has("wasm-ffi-add"));
checkModuleContract("exports wasm-ffi-upcase", moduleExports.has("wasm-ffi-upcase"));

const moduleImports = WebAssembly.Module.imports(mod);
checkModuleContract(
  "imports host/string-upcase",
  moduleImports.some((item) => item.kind === "function" && item.module === "host" && item.name === "string-upcase")
);

function check(label, expected, fn, ...args) {
  const got = fn(...args);
  if (got === expected) {
    console.log(`  ${label} = ${got}  OK`);
  } else {
    console.log(`  ${label} = ${got}  FAIL (expected ${expected})`);
    fail++;
  }
}

function checkApprox(label, expected, fn, ...args) {
  const got = fn(...args);
  if (Math.abs(got - expected) < 1e-10) {
    console.log(`  ${label} ≈ ${got}  OK`);
  } else {
    console.log(`  ${label} = ${got}  FAIL (expected ≈${expected})`);
    fail++;
  }
}

const HEAP_MAGIC = 0xca1c17a9 | 0;
// Type-tag indices depend on the tags used by the compiled program. New
// modules export the actual value; for older generators, recover it from the
// static string pool instead of assuming a stable index.
const STRING_TAG = isPerceus ? 1 : (inst.exports.__string_tag?.value ?? findStaticStringTag());

function findStaticStringTag() {
  const mem = new DataView(inst.exports.memory.buffer);
  const heapTop = inst.exports.__heap_ptr.value;
  for (let rawPtr = 0; rawPtr <= heapTop - 8; rawPtr += 8) {
    if (mem.getInt32(rawPtr, true) === HEAP_MAGIC) {
      return mem.getInt32(rawPtr + 4, true);
    }
  }
  throw new Error("cannot recover string type tag from static WASM data");
}

function allocPerceusStrFromBytes(bytes, targetInst = inst) {
  const heapTop = targetInst.exports.__perceus_heap_ptr();
  const scratch = heapTop + 64 + ((bytes.length + 31) & ~7);
  const needed = scratch + bytes.length;
  if (needed > targetInst.exports.memory.buffer.byteLength) {
    const pages = Math.ceil((needed - targetInst.exports.memory.buffer.byteLength) / 65536);
    targetInst.exports.memory.grow(pages);
  }
  new Uint8Array(targetInst.exports.memory.buffer, scratch, bytes.length).set(bytes);
  return targetInst.exports.__perceus_str_new(scratch, bytes.length);
}

// Allocate a new heap string and return its pointer
// String layout: [heap_ptr][ptr+0][ptr+8]
//   [HEAP_MAGIC:i32][str_tag_id:i32][byte_len:f64][bytes:u8[]]
// After allocation, caller writes byte_len at ptr and bytes at ptr+8
function allocString(byteLen) {
  if (isPerceus) {
    return allocPerceusStrFromBytes(new Uint8Array(byteLen));
  }
  const mem = new DataView(inst.exports.memory.buffer);
  const heapPtr = inst.exports.__heap_ptr.value;
  if (!Number.isSafeInteger(byteLen) || byteLen < 0) {
    throw new RangeError(`invalid string byte length: ${byteLen}`);
  }
  // Total: 8-byte header plus the 8-byte length field and data, aligned to 8.
  const payloadSize = 8 + byteLen; // byte_len (8) + bytes
  const paddedPayload = (payloadSize + 7) & ~7;
  const newHeapPtr = heapPtr + 8 + paddedPayload;
  if (!Number.isSafeInteger(heapPtr) || heapPtr < 0 || newHeapPtr > mem.byteLength) {
    throw new RangeError(`WASM string allocation is outside linear memory: ${heapPtr}..${newHeapPtr}`);
  }
  inst.exports.__heap_ptr.value = newHeapPtr;
  // Set up header
  mem.setInt32(heapPtr, HEAP_MAGIC, true);
  mem.setInt32(heapPtr + 4, STRING_TAG, true);
  return heapPtr + 8; // logical string ptr (after byte_len)
}

function readWasmStr(ptr, targetInst = inst) {
  const mem = new DataView(targetInst.exports.memory.buffer);
  if (!Number.isFinite(ptr) || !Number.isInteger(ptr)) return null;
  const iptr = ptr;
  if (isPerceus) {
    if (iptr < 16 || iptr + 12 > mem.byteLength) return null;
    const descId = mem.getInt32(iptr + 4, true) & 0xffff;
    if (descId !== 1) return null;
    const byteLen = mem.getInt32(iptr + 8, true);
    if (byteLen < 0 || iptr + 12 + byteLen > mem.byteLength) return null;
    return new TextDecoder().decode(new Uint8Array(mem.buffer, iptr + 12, byteLen));
  }
  if (iptr < 8 || iptr + 8 > mem.byteLength) return null;
  const magic = mem.getInt32(iptr - 8, true);
  if (magic !== HEAP_MAGIC) return null;
  const tag = mem.getInt32(iptr - 4, true);
  if (tag !== STRING_TAG) return null;
  const byteLen = mem.getFloat64(iptr, true);
  const payloadStart = iptr + 8;
  if (!Number.isSafeInteger(byteLen) || byteLen < 0 || byteLen > mem.byteLength - payloadStart) return null;
  return new TextDecoder().decode(new Uint8Array(mem.buffer, iptr + 8, byteLen));
}

function checkStr(label, expected, fn, ...args) {
  const got = fn(...args);
  const s = readWasmStr(got);
  if (isPerceus && Number.isInteger(got) && got > 0) {
    inst.exports.__perceus_rc_drop(got);
  }
  if (s === expected) {
    console.log(`  ${label} = ${JSON.stringify(s)}  OK`);
  } else {
    console.log(`  ${label} = ${JSON.stringify(s)}  FAIL (expected ${JSON.stringify(expected)})`);
    fail++;
  }
}

function makeWasmStr(value) {
  const bytes = new TextEncoder().encode(value);
  if (isPerceus) {
    return allocPerceusStrFromBytes(bytes);
  }
  const ptr = allocString(bytes.length);
  const mem = new DataView(inst.exports.memory.buffer);
  mem.setFloat64(ptr, bytes.length, true);
  new Uint8Array(mem.buffer, ptr + 8, bytes.length).set(bytes);
  return ptr;
}

function checkTrap(label, fn) {
  try {
    fn();
    console.log(`  ${label}  FAIL (expected WASM trap)`);
    fail++;
  } catch (error) {
    if (!(error instanceof WebAssembly.RuntimeError)) throw error;
    console.log(`  ${label}  OK (WASM trap)`);
  }
}

function getHashSlots(n) {
  const hash = e["test-map-hash-value"](n) >>> 0;
  return [hash & 31, (hash >>> 5) & 31];
}

function findSameTopDifferentLeaf(limit = 4096) {
  const byTop = new Map();
  for (let n = 1; n <= limit; n++) {
    const [idx0, idx1] = getHashSlots(n);
    const seen = byTop.get(idx0);
    if (seen != null && seen.idx1 !== idx1) {
      return [seen.value, n, idx0, seen.idx1, idx0, idx1];
    }
    if (seen == null) {
      byTop.set(idx0, { value: n, idx1 });
    }
  }
  throw new Error("failed to find numeric pair with shared top slot");
}

function findSameBucketCollision(limit = 4096) {
  const seenBuckets = new Map();
  for (let n = 1; n <= limit; n++) {
    const [idx0, idx1] = getHashSlots(n);
    const bucketKey = `${idx0}:${idx1}`;
    const seen = seenBuckets.get(bucketKey);
    if (seen != null) {
      return [seen, n, idx0, idx1, idx0, idx1];
    }
    seenBuckets.set(bucketKey, n);
  }
  throw new Error("failed to find numeric bucket collision for WASM map test");
}

console.log("=== WASM codegen test (Node.js) ===");

check("fibo(10)", 89, e.fibo, 10);
check("factorial(10)", 3628800, e.factorial, 10);
check("add-two(3.5,2.5)", 6, e["add-two"], 3.5, 2.5);
check("sum-range(10)", 55, e["sum-range"], 10);
check("tail-count(100000)", 0, e["tail-count"], 100000);
// match (destruct-list xs) with recur in a top-level defn (#1943)
check("sum-destruct-range(0)", 0, e["sum-destruct-range"], 0);
check("sum-destruct-range(1)", 0, e["sum-destruct-range"], 1);
check("sum-destruct-range(5)", 10, e["sum-destruct-range"], 5);
check("test-floor(3.7)", 3, e["test-floor"], 3.7);
check("test-ceil(3.2)", 4, e["test-ceil"], 3.2);
check("test-round(3.5)", 4, e["test-round"], 3.5);
check("test-sqrt(81)", 9, e["test-sqrt"], 81);
check("test-rem(33,4)", 1, e["test-rem"], 33, 4);
check("test-rem(-7,3)", -1, e["test-rem"], -7, 3);
check("test-rem(4294967296,7)", 4, e["test-rem"], 4294967296, 7);
assert.ok(Object.is(e["test-rem"](-4, 2), 0), "rem must not return -0");
checkTrap("test-rem(1,0)", () => e["test-rem"](1, 0));
checkTrap("test-rem(1,-0)", () => e["test-rem"](1, -0));
checkTrap("test-rem(5.5,2)", () => e["test-rem"](5.5, 2));
checkTrap("test-rem(5,0.5)", () => e["test-rem"](5, 0.5));
checkTrap("test-rem(2^53,3)", () => e["test-rem"](2 ** 53, 3));
checkTrap("test-rem(NaN,3)", () => e["test-rem"](NaN, 3));
check("test-compare(1,2)", -1, e["test-compare"], 1, 2);
check("test-compare(2,1)", 1, e["test-compare"], 2, 1);
check("test-compare(1,1)", 0, e["test-compare"], 1, 1);
check("test-not(0)", 1, e["test-not"], 0);
check("test-not(1)", 0, e["test-not"], 1);
check("test-let-chain(3)", 20, e["test-let-chain"], 3);
check("collatz-steps(27)", 111, e["collatz-steps"], 27);
check("gcd(48,18)", 6, e.gcd, 48, 18);

// --- Ref tests: namespace `defref` values lower to WASM globals ---
check("bump-ref-counter(5)", 15, e["bump-ref-counter"], 5);
check("bump-ref-counter(5) keeps state", 20, e["bump-ref-counter"], 5);
check("bump-atom-counter(1)", 21, e["bump-atom-counter"], 1);

// --- Tag tests ---
check("test-tag-eq()", 1, e["test-tag-eq"]);
check("test-tag-neq()", 0, e["test-tag-neq"]);
check("test-enum-structural-equality()", 1, e["test-enum-structural-equality"]);
check("test-enum-structural-inequality()", 1, e["test-enum-structural-inequality"]);
check("test-enum-map-set-equality()", 1, e["test-enum-map-set-equality"]);
check("test-enum-map-set-inequality()", 1, e["test-enum-map-set-inequality"]);

// --- Struct tests ---
check("test-struct-sum(3,4)", 7, e["test-struct-sum"], 3, 4);
check("test-struct-sum(10,20)", 30, e["test-struct-sum"], 10, 20);
for (const [name, expected] of [
  ["test-struct-field-order", ["struct-order-y", "struct-order-x"]],
  ["test-struct-field-order-forward", ["struct-order-x", "struct-order-y"]],
]) {
  const start = wasmLog.length;
  check(`${name}()`, 1, e[name]);
  assert.deepEqual(wasmLog.slice(start), expected, "Struct payloads must evaluate once in source order");
}
const fieldFailureStart = wasmLog.length;
assert.throws(() => e["test-struct-field-order-failure"](0), WebAssembly.RuntimeError);
assert.deepEqual(wasmLog.slice(fieldFailureStart).filter(value => typeof value === "string" && value.startsWith("struct-failure-")),
  ["struct-failure-y"], "Later fields must not run after failure");
check("test-struct-matches-true()", 1, e["test-struct-matches-true"]);
check("test-struct-field-tag()", 1, e["test-struct-field-tag"]);
check("test-struct-contains-field()", 1, e["test-struct-contains-field"]);
check("test-struct-nominal-equality()", 1, e["test-struct-nominal-equality"]);
check("test-struct-hash()", 1, e["test-struct-hash"]);
check("test-struct-map-key()", 1, e["test-struct-map-key"]);
check("test-struct-container-hash()", 1, e["test-struct-container-hash"]);
check("test-struct-layout-identity()", 1, e["test-struct-layout-identity"]);
check("test-struct-edn-identity()", 1, e["test-struct-edn-identity"]);
check("test-codec-map-and-union-parity()", 1, e["test-codec-map-and-union-parity"]);
check("test-turn-string-bool()", 1, e["test-turn-string-bool"]);
check("test-turn-string-tag()", 1, e["test-turn-string-tag"]);
check("test-turn-string-number()", 1, e["test-turn-string-number"]);
check("test-turn-string-string()", 1, e["test-turn-string-string"]);
check("test-struct-get-name()", 1, e["test-struct-get-name"]);
check("test-struct-eq()", 1, e["test-struct-eq"]);
check("test-struct-to-map()", 3, e["test-struct-to-map"]);
check("test-call-spread-rest()", 15, e["test-call-spread-rest"]);

// --- Enum tests ---
check("test-enum-sum()", 30, e["test-enum-sum"]);
check("test-enum-count()", 3, e["test-enum-count"]);

// A valid Number may equal a live heap pointer. Its proven scalar type must
// win over pointer heuristics in direct, generic and explicit-origin lowering.
const enumNumericPointer = isPerceus ? makeWasmStr("") : allocString(0);
if (!isPerceus) {
  new DataView(inst.exports.memory.buffer).setFloat64(enumNumericPointer, 0, true);
}
assert.equal(readWasmStr(enumNumericPointer), "", "the numeric alias must identify a real live heap object");
for (const route of ["direct", "helper", "trait"]) {
  const name = `test-enum-number-index-${route}`;
  check(`${name}(live heap pointer as Number)`, 0, e[name], enumNumericPointer);
}

// Known nominal calls inline their trait implementation; generic calls use
// scalar specialization. Neither route may compare an erased nil/Bool/Tag as Number.
for (const route of ["direct", "helper", "trait"]) {
  for (const key of ["nil", "false", "true", "string", "tag"]) {
    const name = `test-enum-invalid-${route}-${key}`;
    checkTrap(`${name}()`, () => e[name]());
  }
}
for (const [name, expected] of [
  ["test-enum-invalid-ordered", ["enum-receiver", "enum-key"]],
  ["test-enum-receiver-error", ["enum-receiver"]],
  ["test-enum-key-error", ["enum-receiver", "enum-key"]],
  ["test-enum-trait-invalid-ordered", ["enum-receiver", "enum-key"]],
  ["test-enum-trait-receiver-error", ["enum-receiver"]],
  ["test-enum-trait-key-error", ["enum-receiver", "enum-key"]],
  ["test-enum-recur-receiver-error", ["recur-receiver", "recur-key", "recur-receiver"]],
  ["test-enum-recur-key-error", ["recur-receiver", "recur-key", "recur-receiver", "recur-key"]],
]) {
  const start = wasmLog.length;
  checkTrap(`${name}()`, () => e[name]());
  assert.deepEqual(wasmLog.slice(start), expected, `${name}: preserve ordered single evaluation before failure`);
}

// --- Bitwise tests ---
check("test-bit-and(0xFF,0x0F)", 0x0f, e["test-bit-and"], 0xff, 0x0f);
check("test-bit-or(0xF0,0x0F)", 0xff, e["test-bit-or"], 0xf0, 0x0f);
check("test-bit-xor(0xFF,0x0F)", 0xf0, e["test-bit-xor"], 0xff, 0x0f);
check("test-bit-not(0)", -1, e["test-bit-not"], 0);
check("test-bit-shl(1,8)", 256, e["test-bit-shl"], 1, 8);
check("test-bit-shr(256,4)", 16, e["test-bit-shr"], 256, 4);
check("test-bit-ushr(-1,0)", 4294967295, e["test-bit-ushr"], -1, 0);
check("test-bit-ushr(-1,1)", 2147483647, e["test-bit-ushr"], -1, 1);
check("test-bit-ushr(0xffffffff,16)", 65535, e["test-bit-ushr"], 0xffffffff, 16);
check("test-bit-imul(2654435761,2)", 1013904226, e["test-bit-imul"], 2654435761, 2);
check("test-bit-imul(0xffffffff,5)", -5, e["test-bit-imul"], 0xffffffff, 5);
check("test-bit-imul(-2147483648,-1)", -2147483648, e["test-bit-imul"], -2147483648, -1);
// Bitwise operands are integers within i32 ∪ u32 (-2147483648..=4294967295); anything else traps.
check("test-bit-and(-2147483648,2147483647)", 0, e["test-bit-and"], -2147483648, 2147483647);
check("test-bit-xor(2147483648,0)", -2147483648, e["test-bit-xor"], 2147483648, 0);
check("test-bit-xor(0xffffffff,0x12345678)", -305419897, e["test-bit-xor"], 0xffffffff, 0x12345678);
checkTrap("test-bit-and(5.5,3)", () => e["test-bit-and"](5.5, 3));
checkTrap("test-bit-and(4294967296,1)", () => e["test-bit-and"](4294967296, 1));
checkTrap("test-bit-or(1,NaN)", () => e["test-bit-or"](1, NaN));
checkTrap("test-bit-not(-2147483649)", () => e["test-bit-not"](-2147483649));
checkTrap("test-bit-shl(1,1.5)", () => e["test-bit-shl"](1, 1.5));
checkTrap("test-bit-shr(Infinity,1)", () => e["test-bit-shr"](Infinity, 1));
checkTrap("test-bit-ushr(4294967296,1)", () => e["test-bit-ushr"](4294967296, 1));
checkTrap("test-bit-imul(4294967296,1)", () => e["test-bit-imul"](4294967296, 1));

// --- Match tests ---
check("test-match-tag(3,7)", 10, e["test-match-tag"], 3, 7);
check("test-match-sub(10,3)", 7, e["test-match-sub"], 10, 3);
check("test-match-wildcard()", -1, e["test-match-wildcard"]);
check("test-hash-number()", 1, e["test-hash-number"]);

// --- Host import tests (pow, sin, cos) ---
check("test-pow(2,10)", 1024, e["test-pow"], 2, 10);
check("test-pow(3,3)", 27, e["test-pow"], 3, 3);
checkApprox("test-sin(0)", 0, e["test-sin"], 0);
checkApprox("test-sin(π/2)", 1, e["test-sin"], Math.PI / 2);
checkApprox("test-cos(0)", 1, e["test-cos"], 0);
checkApprox("test-cos(π)", -1, e["test-cos"], Math.PI);

// --- Cross-namespace tests ---
check("test-cross-ns(3,7)", 20, e["test-cross-ns"], 3, 7);
check("test-cross-ns(5,5)", 20, e["test-cross-ns"], 5, 5);

// --- calcit.core function tests (abs, negate, &<=, &>=) ---
check("test-abs(5)", 5, e["test-abs"], 5);
check("test-abs(-7)", 7, e["test-abs"], -7);
check("test-abs(0)", 0, e["test-abs"], 0);
check("test-negate(3)", -3, e["test-negate"], 3);
check("test-negate(-4)", 4, e["test-negate"], -4);
check("test-negate(0)", 0, e["test-negate"], 0);
check("test-lte(3,5)", 1, e["test-lte"], 3, 5);
check("test-lte(5,5)", 1, e["test-lte"], 5, 5);
check("test-lte(7,5)", 0, e["test-lte"], 7, 5);
check("test-gte(7,5)", 1, e["test-gte"], 7, 5);
check("test-gte(5,5)", 1, e["test-gte"], 5, 5);
check("test-gte(3,5)", 0, e["test-gte"], 3, 5);
check("test-min(3,7)", 3, e["test-min"], 3, 7);
check("test-min(9,2)", 2, e["test-min"], 9, 2);
check("test-max(3,7)", 7, e["test-max"], 3, 7);
check("test-max(9,2)", 9, e["test-max"], 9, 2);

// --- List tests ---
check("test-list-count()", 3, e["test-list-count"]);
check("test-list-index-methods()", 50, e["test-list-index-methods"]);
check("test-list-nth(0)", 10, e["test-list-nth"], 0);
check("test-list-nth(2)", 30, e["test-list-nth"], 2);
check("test-list-first-generic()", 42, e["test-list-first-generic"]);
check("test-closure-capture-map()", 1, e["test-closure-capture-map"]);
check("test-closure-map-indexed()", 1, e["test-closure-map-indexed"]);
check("test-list-nth(3)", 40, e["test-list-nth"], 3);
assert.throws(
  () => e["test-list-nth"](4),
  WebAssembly.RuntimeError,
  "out-of-bounds &list:nth must trap instead of loading unchecked memory",
);
check("test-enum-update-nth(1)", 11, e["test-enum-update-nth"], 1);
check("test-enum-update-nth(2)", 12, e["test-enum-update-nth"], 2);
checkTrap("test-enum-update-nth(3)", () => e["test-enum-update-nth"](3));
checkTrap("test-enum-update-nth(7)", () => e["test-enum-update-nth"](7));
check("test-list-first()", 42, e["test-list-first"]);
check("test-list-rest-generic-first()", 20, e["test-list-rest-generic-first"]);
check("test-list-rest-empty()", 0, e["test-list-rest-empty"]);
check("test-list-rest-first()", 20, e["test-list-rest-first"]);
check("test-list-empty-true()", 1, e["test-list-empty-true"]);
check("test-list-empty-false()", 0, e["test-list-empty-false"]);
check("test-list-empty-method()", 0, e["test-list-empty-method"]);
check("test-list-empty?-method()", 1, e["test-list-empty?-method"]);
check("test-list-prepend()", 5, e["test-list-prepend"]);
check("test-enum-assoc()", 29, e["test-enum-assoc"]);
check("test-list-butlast()", 2, e["test-list-butlast"]);
check("test-list-butlast-empty()", 0, e["test-list-butlast-empty"]);
check("test-list-slice()", 23, e["test-list-slice"]); // count=3 + first=20
// Slice bounds are integers with 0 <= start <= end <= count; anything else traps (#1849).
check("test-list-slice-count(1,3)", 2, e["test-list-slice-count"], 1, 3);
check("test-list-slice-count(3,3)", 0, e["test-list-slice-count"], 3, 3);
checkTrap("test-list-slice-count(0.5,2)", () => e["test-list-slice-count"](0.5, 2));
checkTrap("test-list-slice-count(-1,2)", () => e["test-list-slice-count"](-1, 2));
checkTrap("test-list-slice-count(2,1)", () => e["test-list-slice-count"](2, 1));
checkTrap("test-list-slice-count(0,4)", () => e["test-list-slice-count"](0, 4));
checkTrap("test-list-slice-count(NaN,1)", () => e["test-list-slice-count"](NaN, 1));
check("test-list-reverse()", 40, e["test-list-reverse"]); // first=30 + nth(2)=10
check("test-list-sort-ascending()", 14, e["test-list-sort-ascending"]); // first=1, last=4
check("test-list-sort-descending()", 41, e["test-list-sort-descending"]); // first=4, last=1
check("test-list-sort-stable()", 11321, e["test-list-sort-stable"]); // ids 10,11,20,21
check("test-list-sort-input-immutable()", 41, e["test-list-sort-input-immutable"]); // source first=4, sorted first=1
check("test-list-sort-dynamic-callee()", 14, e["test-list-sort-dynamic-callee"]);
check("test-list-flat-map-method()", 16, e["test-list-flat-map-method"]);
check("test-list-join-string()", 10, e["test-list-join-string"]);
check("test-list-assoc-before()", 103, e["test-list-assoc-before"]); // count=4 + nth(1)=99
check("test-list-assoc-after()", 103, e["test-list-assoc-after"]); // count=4 + nth(1)=99
check("test-list-contains()", 1, e["test-list-contains"]); // 1+0
check("test-list-includes()", 1, e["test-list-includes"]); // 1+0
check("test-list-contains-method()", 1, e["test-list-contains-method"]); // 1+0
check("test-list-includes-method()", 1, e["test-list-includes-method"]); // 1+0
check("test-list-max-empty()", -1, e["test-list-max-empty"]);
check("test-find-found()", 2, e["test-find-found"]);
check("test-find-not-found()", -1, e["test-find-not-found"]);
check("test-find-index-found()", 1, e["test-find-index-found"]);
check("test-find-index-not-found()", -1, e["test-find-index-not-found"]);

// --- Map tests ---
check("test-map-count()", 3, e["test-map-count"]);
check("test-map-get()", 20, e["test-map-get"]);
check("test-map-empty-true()", 1, e["test-map-empty-true"]);
check("test-map-empty-false()", 0, e["test-map-empty-false"]);
check("test-map-empty-method()", 0, e["test-map-empty-method"]);
check("test-map-contains()", 1, e["test-map-contains"]); // 1+0
check("test-map-includes()", 1, e["test-map-includes"]); // 1+0
check("test-map-contains-method()", 1, e["test-map-contains-method"]); // 1+0
check("test-map-includes-method()", 1, e["test-map-includes-method"]); // 1+0

// --- Set tests ---
check("test-set-count()", 3, e["test-set-count"]);
check("test-set-empty()", 1, e["test-set-empty"]); // 1+0
check("test-set-empty-method()", 0, e["test-set-empty-method"]);
check("test-set-includes()", 1, e["test-set-includes"]); // 1+0
check("test-set-contains-fn()", 1, e["test-set-contains-fn"]); // 1+0
check("test-set-includes-method()", 1, e["test-set-includes-method"]); // 1+0
check("test-set-max-method()", 30, e["test-set-max-method"]);
check("test-set-min-method()", 10, e["test-set-min-method"]);
check("test-set-include()", 3, e["test-set-include"]);
check("test-set-exclude()", 2, e["test-set-exclude"]);
check("test-set-difference()", 2, e["test-set-difference"]); // {10,30} from {10,20,30,40} - {20,40}
check("test-set-difference-empty()", 2, e["test-set-difference-empty"]); // disjoint, keeps all
check("test-set-union()", 4, e["test-set-union"]); // {10,20,30,40}
check("test-set-union-same()", 3, e["test-set-union-same"]); // {10,20,30}
check("test-set-union-method()", 4, e["test-set-union-method"]);
check("test-to-pairs()", 4, e["test-to-pairs"]); // list count=2 + first pair count=2

// --- Map merge/diff tests ---
check("test-map-merge()", 3, e["test-map-merge"]); // {a:1, b:3, c:4}
check("test-map-merge-value()", 99, e["test-map-merge-value"]); // b overridden to 99
check("test-map-merge-method()", 99, e["test-map-merge-method"]);
check("test-filter-map-kv()", 32, e["test-filter-map-kv"]); // count=2 plus transformed c=30
check("test-map-keys-method()", 2, e["test-map-keys-method"]); // typed .keys lowers to &map:keys and returns Set

const sameTopDifferentLeaf = findSameTopDifferentLeaf();
check(
  `test-map-two-keys-sum(${sameTopDifferentLeaf[0]},${sameTopDifferentLeaf[1]})`,
  30,
  e["test-map-two-keys-sum"],
  sameTopDifferentLeaf[0],
  sameTopDifferentLeaf[1]
);

const sameBucketCollision = findSameBucketCollision();
check(
  `test-map-two-keys-sum collision(${sameBucketCollision[0]},${sameBucketCollision[1]})`,
  30,
  e["test-map-two-keys-sum"],
  sameBucketCollision[0],
  sameBucketCollision[1]
);
check(
  `test-map-bucket-update(${sameBucketCollision[0]},${sameBucketCollision[1]})`,
  109,
  e["test-map-bucket-update"],
  sameBucketCollision[0],
  sameBucketCollision[1]
);

// --- Range tests ---
check("test-range()", 5, e["test-range"]); // [0,1,2,3,4]
check("test-range-sum()", 4, e["test-range-sum"]); // 0+4
check("test-range-two-args()", 3, e["test-range-two-args"]); // [2,3,4]
// Same values and length as native/JS: repeated addition, fractional bounds kept (#1849).
check("range(0,1,0.1) count", 11, e["test-range-count"], 0, 1, 0.1);
check("range(0,1,0.1) last", 0.9999999999999999, e["test-range-last"], 0, 1, 0.1);
check("range(5,0,-2) count", 3, e["test-range-count"], 5, 0, -2);
check("range(1,2,0.25) last", 1.75, e["test-range-last"], 1, 2, 0.25);
check("range(3,3,0) empty", 0, e["test-range-count"], 3, 3, 0);
check("range(3,3) empty", 0, e["test-range-count-from"], 3, 3);
check("range(1.5,3.7) count", 3, e["test-range-count-from"], 1.5, 3.7);
check("range(1.5,3.7) first", 1.5, e["test-range-first-from"], 1.5, 3.7);
check("range(2.5) count", 3, e["test-range-count-to"], 2.5);
check("range(-3,3,2) count", 3, e["test-range-count"], -3, 3, 2);
checkTrap("range(3,0) direction", () => e["test-range-count-from"](3, 0));
checkTrap("range(-1) direction", () => e["test-range-count-to"](-1));
checkTrap("range(0,5,-1) direction", () => e["test-range-count"](0, 5, -1));
checkTrap("range(5,0,1) direction", () => e["test-range-count"](5, 0, 1));
checkTrap("range(0,5,0) zero step", () => e["test-range-count"](0, 5, 0));
checkTrap("range(NaN)", () => e["test-range-count-to"](NaN));
checkTrap("range(0,Infinity)", () => e["test-range-count-from"](0, Infinity));
checkTrap("range(0,1,NaN)", () => e["test-range-count"](0, 1, NaN));
checkTrap("range(0,16777217) too long", () => e["test-range-count-from"](0, 16777217));
checkTrap("range(-1e308,1e308,1e-300) too long", () => e["test-range-count"](-1e308, 1e308, 1e-300));
checkTrap("range(1e20,1e20-1e6,-1) stalled", () => e["test-range-count"](1e20, 1e20 - 1e6, -1));

// --- Rest args tests ---
check("test-rest-count()", 3, e["test-rest-count"]);
check("test-rest-sum() 1+2+3+4+5", 15, e["test-rest-sum"]);
check("test-rest-empty() 10+20", 30, e["test-rest-empty"]);

// --- type-of tests ---
check("test-type-of-list", 1, e["test-type-of-list"]);
check("test-type-of-map", 1, e["test-type-of-map"]);
check("test-type-of-set", 1, e["test-type-of-set"]);
check("test-type-of-number", 1, e["test-type-of-number"]);
check("test-type-of-enum", 1, e["test-type-of-enum"]);

// --- derived predicates (list?, number?, map?) ---
check("test-number-predicate-recursion()", 1, e["test-number-predicate-recursion"]);
check("test-number-predicate-hof-pointer(live heap pointer as Number)", 2, e["test-number-predicate-hof-pointer"], enumNumericPointer);
check("test-proven-scalar-argument-error(false)", 0, e["test-proven-scalar-argument-error"], 0);
const scalarArgumentFailureStart = wasmLog.length;
checkTrap("number? preserves a proven Bool producer failure", () => e["test-proven-scalar-argument-error"](1));
assert.deepEqual(wasmLog.slice(scalarArgumentFailureStart), ["scalar-kind-argument-error"],
  "the predicate must evaluate its Bool argument exactly once before propagating failure");
check("test-list?-true", 1, e["test-list?-true"]);
check("test-list?-false", 0, e["test-list?-false"]);
check("test-number?-true", 1, e["test-number?-true"]);
check("test-map?-true", 1, e["test-map?-true"]);

// --- BufList tests ---
check("test-buf-list-push()", 3, e["test-buf-list-push"]);
check("test-buf-list-to-list()", 3, e["test-buf-list-to-list"]);
check("test-buf-list-each()", 3, e["test-buf-list-each"]);
check("test-buf-list-doseq()", 4, e["test-buf-list-doseq"]);
check("test-buf-list-map()", 3, e["test-buf-list-map"]);
check("test-buf-list-filter()", 2, e["test-buf-list-filter"]);

// --- String operation tests ---
checkStr("char-from-code(128512)", "😀", e["test-char-from-code"], 128512);
check("get-char-code('😀')", 128512, e["test-get-char-code"], makeWasmStr("😀"));
check("'😀'.get-char-code()", 128512, e["test-method-get-char-code"], makeWasmStr("😀"));
checkTrap("char-from-code(surrogate)", () => e["test-char-from-code"](55296));
checkTrap("char-from-code(out of range)", () => e["test-char-from-code"](1114112));
checkTrap("char-from-code(fractional)", () => e["test-char-from-code"](1.5));
checkTrap("char-from-code(NaN)", () => e["test-char-from-code"](NaN));
checkTrap("char-from-code(infinity)", () => e["test-char-from-code"](Infinity));
checkTrap("get-char-code('ab')", () => e["test-get-char-code"](makeWasmStr("ab")));
checkTrap("get-char-code('')", () => e["test-get-char-code"](makeWasmStr("")));
checkTrap("'ab'.get-char-code()", () => e["test-method-get-char-code"](makeWasmStr("ab")));
check("test-str-count()", 5, e["test-str-count"]);
check("test-str-character-count()", 2, e["test-str-character-count"]);
check("test-str-utf8-byte-count()", 5, e["test-str-utf8-byte-count"]);
check("test-str-empty-true()", 1, e["test-str-empty-true"]); // count("") == 0
check("test-str-empty-false()", 0, e["test-str-empty-false"]); // count("hi") == 0 is false
check("test-str-concat()", 6, e["test-str-concat"]);
check("test-str-generic-loop()", 0, e["test-str-generic-loop"]);
check("test-str-nth()", 1, e["test-str-nth"]); // &str:nth returns the one-character string "e"
checkStr("test-str-first()", "h", e["test-str-first"]); // &str:first returns "h" as a one-character string
check("test-str-rest()", 4, e["test-str-rest"]);
check("test-str-slice()", 3, e["test-str-slice"]); // &str:slice "abcde" 1 4 = "bcd"
check("test-str-compare-eq()", 0, e["test-str-compare-eq"]);
check("test-str-compare-lt()", -1, e["test-str-compare-lt"]);
check("test-str-compare-gt()", 1, e["test-str-compare-gt"]);
check("test-number-compare-method()", -1, e["test-number-compare-method"]);
check("test-string-compare-method()", -1, e["test-string-compare-method"]);
check("test-option-unwrap-or()", 7, e["test-option-unwrap-or"]);
check("test-result-unwrap-or()", 7, e["test-result-unwrap-or"]);
check("test-option-some-method()", 1, e["test-option-some-method"]);
check("test-result-ok-method()", 1, e["test-result-ok-method"]);
check("test-static-option-result-methods()", 16, e["test-static-option-result-methods"]);
check("test-static-option-result-inline-closures()", 35, e["test-static-option-result-inline-closures"]);
check("test-str-contains-true()", 1, e["test-str-contains-true"]); // idx 1 < len 5
check("test-str-contains-false()", 0, e["test-str-contains-false"]); // idx 10 >= len 5
check("test-str-find-index-found()", 1, e["test-str-find-index-found"]); // "ell" at scalar index 1
check("test-str-find-index-not-found()", -1, e["test-str-find-index-not-found"]); // "xyz" not found
check("test-str-includes-true()", 1, e["test-str-includes-true"]); // "ell" in "hello"
check("test-str-includes-false()", 0, e["test-str-includes-false"]); // "xyz" not in "hello"
check("test-str-pad-left()", 5, e["test-str-pad-left"]); // pad-left "hi" 5 "-" = "---hi"
check("test-str-pad-right()", 5, e["test-str-pad-right"]); // pad-right "hi" 5 "-" = "hi---"
check("test-display-by-bin()", 7, e["test-display-by-bin"]); // 17 in binary = "0b10001" (len 7)
check("test-display-by-hex()", 4, e["test-display-by-hex"]); // 17 in hex = "0x11" (len 4)
// display-by takes a non-negative safe integer in base 2, 8 or 16; anything else traps (#1849).
check("test-display-by-count(4294967296,16)", 11, e["test-display-by-count"], 4294967296, 16); // "0x100000000"
check("test-display-by-count(9007199254740991,2)", 55, e["test-display-by-count"], 9007199254740991, 2);
checkTrap("test-display-by-count(-255,2)", () => e["test-display-by-count"](-255, 2));
checkTrap("test-display-by-count(1.5,16)", () => e["test-display-by-count"](1.5, 16));
checkTrap("test-display-by-count(9007199254740992,16)", () => e["test-display-by-count"](9007199254740992, 16));
checkTrap("test-display-by-count(17,10)", () => e["test-display-by-count"](17, 10));
check("test-coherent-point-containers(10)", 75, e["test-coherent-point-containers"], 10);
check("test-coherent-enum-many-variants(11)", 1578, e["test-coherent-enum-many-variants"], 11);

// --- __str_new FFI test (JS → WASM string passing) ---
{
  const encoder = new TextEncoder();
  const bytes = encoder.encode("world");
  let strPtr;
  let decoded;
  if (isPerceus) {
    strPtr = allocPerceusStrFromBytes(bytes);
    decoded = readWasmStr(strPtr);
    inst.exports.__perceus_rc_drop(strPtr);
  } else {
    const mem = inst.exports.memory.buffer;
    const heapTop = inst.exports.__heap_ptr.value;
    new Uint8Array(mem, heapTop + 16, bytes.length).set(bytes);
    strPtr = inst.exports.__str_new(heapTop + 16, bytes.length);
    const view = new DataView(mem);
    const byteLen = view.getFloat64(strPtr | 0, true);
    decoded = new TextDecoder().decode(new Uint8Array(mem, (strPtr | 0) + 8, byteLen));
  }
  if (decoded === "world") {
    console.log("  __str_new FFI: 'world'  OK");
  } else {
    console.log(`  __str_new FFI: '${decoded}'  FAIL (expected 'world')`);
    fail++;
  }
}

// --- Declared WASM FFI regression tests ---
check("wasm-ffi-add(20, 22)", 42, e["wasm-ffi-add"], 20, 22);
{
  const strPtr = makeWasmStr("Calcit");
  checkStr("wasm-ffi-upcase('Calcit')", "CALCIT", e["wasm-ffi-upcase"], strPtr);
}

// --- println host import test ---
wasmLog.length = 0;
e["test-println"]();
if (wasmLog[0] === "42") {
  console.log("  test-println() logged 42  OK");
} else {
  console.log(`  test-println() logged ${wasmLog[0]}  FAIL (expected \"42\")`);
  fail++;
}

// --- Lambda-lifted closures & zero-capture singletons ---
check("test-closure-lifted-suite()", 1, e["test-closure-lifted-suite"]);
check("test-compact-enum-and-option-niche()", 1, e["test-compact-enum-and-option-niche"]);
// Also verify WebAssembly module emits zero CallIndirect/funcref table imports/definitions/exports
function inspectWasmTables(bytes) {
  let offset = 8; // skip magic + version
  const readVarUint = () => {
    let result = 0;
    let shift = 0;
    while (offset < bytes.length) {
      const byte = bytes[offset++];
      result |= (byte & 0x7f) << shift;
      if ((byte & 0x80) === 0) return result;
      shift += 7;
    }
    throw new Error("unexpected EOF reading LEB128");
  };
  let tableCount = 0;
  let tableImportCount = 0;
  while (offset < bytes.length) {
    const id = bytes[offset++];
    const size = readVarUint();
    const end = offset + size;
    if (id === 2) {
      // Import section: count, then (module, field, kind, ...)
      const count = readVarUint();
      for (let i = 0; i < count; i++) {
        const modLen = readVarUint();
        offset += modLen;
        const fieldLen = readVarUint();
        offset += fieldLen;
        const kind = bytes[offset++];
        if (kind === 0x00) {
          readVarUint(); // typeidx
        } else if (kind === 0x01) {
          tableImportCount++;
          offset++; // elemtype
          const flags = readVarUint();
          readVarUint();
          if (flags & 0x01) readVarUint();
        } else if (kind === 0x02) {
          const flags = readVarUint();
          readVarUint();
          if (flags & 0x01) readVarUint();
        } else if (kind === 0x03) {
          offset += 2; // valtype + mut
        }
      }
    } else if (id === 4) {
      // Table section
      tableCount += readVarUint();
    }
    offset = end;
  }
  return { tableCount, tableImportCount };
}
if (isPerceus) {
  checkStr(
    "test-defref-heap-promotion()",
    "step-1-ok;a-1+c-3;v-1+v-2;box-7!:8;msg-9+/10",
    e["test-defref-heap-promotion"],
  );
  checkStr("test-defref-same-turn-old()", "before-1->after-2", e["test-defref-same-turn-old"]);

  // Verify zero dynamic allocation leaks on a clean Perceus instance across stateful `defref` + pure exports!
  const prevInst = inst;
  const cleanInst = new WebAssembly.Instance(mod, makeHostImports());
  inst = cleanInst;
  const ce = cleanInst.exports;
  assert.equal(ce["bump-ref-counter"](5), 15);
  assert.equal(ce["bump-ref-counter"](5), 20);
  assert.equal(ce["bump-atom-counter"](1), 21);
  assert.equal(ce["test-coherent-point-containers"](10), 75);
  {
    const p1 = ce["test-defref-heap-promotion"]();
    assert.equal(readWasmStr(p1, cleanInst), "step-1-ok;a-1+c-3;v-1+v-2;box-7!:8;msg-9+/10");
    ce.__perceus_rc_drop(p1);
  }
  {
    const p2 = ce["test-defref-same-turn-old"]();
    assert.equal(readWasmStr(p2, cleanInst), "before-1->after-2");
    ce.__perceus_rc_drop(p2);
  }
  assert.equal(ce["test-closure-lifted-suite"](), 1);
  assert.equal(ce["test-compact-enum-and-option-niche"](), 1);
  assert.equal(ce["test-struct-edn-identity"](), 1);
  assert.equal(ce["test-filter-map-kv"](), 32);
  assert.equal(ce["test-to-pairs"](), 4);
  ce.__perceus_drop_globals?.();
  const leaked = ce.__perceus_live_allocs();
  inst = prevInst;
  if (leaked === 0) {
    console.log("  Perceus __perceus_live_allocs() === 0 after __perceus_drop_globals()  OK");
  } else {
    console.log(`  Perceus __perceus_live_allocs() = ${leaked}  FAIL (expected 0)`);
    fail++;
  }
} else {
  const wasmTableStats = inspectWasmTables(wasm);
  if (
    wasmTableStats.tableCount > 0 ||
    wasmTableStats.tableImportCount > 0 ||
    WebAssembly.Module.exports(mod).some((item) => item.kind === "table") ||
    WebAssembly.Module.imports(mod).some((item) => item.kind === "table")
  ) {
    console.log(
      `  unexpected table in WASM module (defined=${wasmTableStats.tableCount}, imported=${wasmTableStats.tableImportCount})  FAIL`,
    );
    fail++;
  }
}

if (fail > 0) {
  console.log(`WASM verification FAILED (${fail} failures)`);
  process.exit(1);
}

console.log("=== All WASM checks passed ===");
