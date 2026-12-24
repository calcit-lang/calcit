#!/usr/bin/env node
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { performance } from "node:perf_hooks";
import { pathToFileURL } from "node:url";

const REPO_ROOT = path.resolve(import.meta.dirname, "../..");
const BENCH_DIR = import.meta.dirname;
const BUILD_DIR = path.join(REPO_ROOT, "target", "bench-nextgen");
const SNAPSHOT = path.join(REPO_ROOT, "calcit", "bench-suite.cirru");

const WORKLOADS = [
  { id: "fib_recursive", label: "fib_recursive(32)", expected: 2178309, mbExport: "run_fib" },
  { id: "sum_loop", label: "sum_loop(200k)", expected: 999899587, mbExport: "run_sum" },
  { id: "adt_eval", label: "adt_eval(14)", expected: 66970, mbExport: "run_adt" },
  { id: "struct_update", label: "struct_update(50k)", expected: 506498624, mbExport: "run_struct" },
  { id: "list_pipeline", label: "list_pipeline(20k)", expected: 299980000, mbExport: "run_list" },
  { id: "map_aggregate", label: "map_aggregate(20k)", expected: 200010000, mbExport: "run_map" },
];

const args = process.argv.slice(2);
const jsonMode = args.includes("--json");
const onlyArg = args.find((a) => a.startsWith("--only="))?.slice("--only=".length);
const onlySet = onlyArg ? new Set(onlyArg.split(",").map((s) => s.trim()).filter(Boolean)) : null;

function shouldRun(targetId) {
  return !onlySet || onlySet.has(targetId);
}

function cmdVersion(cmd, verArgs = ["--version"]) {
  try {
    return execFileSync(cmd, verArgs, { encoding: "utf8", stdio: ["ignore", "pipe", "pipe"] })
      .trim()
      .split("\n")[0];
  } catch {
    return null;
  }
}

function resolveCalcitBin() {
  if (process.env.CALCIT_BIN) return process.env.CALCIT_BIN;
  const releaseBin = path.join(REPO_ROOT, "target", "release", "calcit");
  if (fs.existsSync(releaseBin)) return releaseBin;
  const ciBin = path.join(REPO_ROOT, "target", "ci", "calcit");
  if (fs.existsSync(ciBin)) return ciBin;
  return "calcit";
}

function parseBenchLines(stdout, label) {
  const results = {};
  for (const line of stdout.split("\n")) {
    if (!line.startsWith("BENCH:")) continue;
    const parts = line.trim().split(":");
    if (parts.length !== 6) continue;
    const [, name, med, min, max, checksum] = parts;
    const expected = WORKLOADS.find((w) => w.id === name)?.expected;
    if (expected === undefined) continue;
    if (Number(checksum) !== expected) {
      throw new Error(`[${label}] checksum mismatch for ${name}: got ${checksum}, expected ${expected}`);
    }
    results[name] = {
      median_ms: Number(med),
      min_ms: Number(min),
      max_ms: Number(max),
      checksum: Number(checksum),
    };
  }
  for (const w of WORKLOADS) {
    if (!results[w.id]) {
      throw new Error(`[${label}] missing benchmark result for ${w.id}\nstdout:\n${stdout}`);
    }
  }
  return results;
}

function measureInProcess(label, fns) {
  const results = {};
  for (const w of WORKLOADS) {
    const fn = fns[w.id];
    const warm = Number(fn());
    if (warm !== w.expected) {
      throw new Error(`[${label}] warmup checksum mismatch for ${w.id}: got ${warm}, expected ${w.expected}`);
    }
    const samples = [];
    for (let i = 0; i < 5; i += 1) {
      const t0 = performance.now();
      const res = Number(fn());
      const dt = performance.now() - t0;
      if (res !== w.expected) {
        throw new Error(`[${label}] checksum mismatch for ${w.id}: got ${res}, expected ${w.expected}`);
      }
      samples.push(dt);
    }
    samples.sort((a, b) => a - b);
    results[w.id] = {
      median_ms: Number(samples[2].toFixed(4)),
      min_ms: Number(samples[0].toFixed(4)),
      max_ms: Number(samples[4].toFixed(4)),
      checksum: w.expected,
    };
  }
  return results;
}

fs.mkdirSync(BUILD_DIR, { recursive: true });

const calcitBin = resolveCalcitBin();
const envInfo = {
  platform: `${os.platform()} ${os.arch()}`,
  cpu: os.cpus()[0]?.model ?? "unknown",
  cores: os.cpus().length,
  calcit: cmdVersion(calcitBin, ["-v"]),
  node: process.version,
  wasmtime: cmdVersion("wasmtime"),
  rustc: cmdVersion("rustc"),
  moon: cmdVersion("moon", ["version"]),
  go: cmdVersion("go", ["version"]),
  python3: cmdVersion("python3"),
};

const targets = [];

// 1. Calcit WASI 0.3 (Perceus RC on Wasmtime)
if (shouldRun("calcit-wasi") && envInfo.wasmtime) {
  const outDir = path.join(BUILD_DIR, "calcit-wasi");
  fs.mkdirSync(outDir, { recursive: true });
  execFileSync(calcitBin, [SNAPSHOT, "wasi", "--emit-path", outDir], { stdio: "pipe" });
  const stdout = execFileSync(
    "wasmtime",
    [
      "run",
      "-W",
      "component-model-more-async-builtins=y",
      "-W",
      "component-model-async-stackful=y",
      path.join(outDir, "program.wasm"),
    ],
    { encoding: "utf8" }
  );
  targets.push({ id: "calcit-wasi", label: "Calcit WASI 0.3", results: parseBenchLines(stdout, "calcit-wasi") });
}

// 2. Calcit JS (Typed Core JS on Node V8)
if (shouldRun("calcit-js")) {
  const outDir = path.join(BUILD_DIR, "calcit-js");
  fs.mkdirSync(outDir, { recursive: true });
  execFileSync(calcitBin, [SNAPSHOT, "js", "--emit-path", outDir], { stdio: "pipe" });
  const mod = await import(pathToFileURL(path.join(outDir, "bench-suite.main.mjs")).href);
  const results = measureInProcess("calcit-js", {
    fib_recursive: () => mod.fib_recursive(32),
    sum_loop: () => mod.sum_loop(200000),
    adt_eval: () => mod.adt_eval(14),
    struct_update: () => mod.struct_update(50000),
    list_pipeline: () => mod.list_pipeline(20000),
    map_aggregate: () => mod.map_aggregate(20000),
  });
  targets.push({ id: "calcit-js", label: "Calcit JS (V8)", results });
}

// 3. Calcit Native (Rust interpreter)
if (shouldRun("calcit-native")) {
  const stdout = execFileSync(calcitBin, [SNAPSHOT], { encoding: "utf8" });
  targets.push({ id: "calcit-native", label: "Calcit Native", results: parseBenchLines(stdout, "calcit-native") });
}

// 4. Rust (-O)
if (shouldRun("rust") && envInfo.rustc) {
  const bin = path.join(BUILD_DIR, "rust-bench");
  execFileSync("rustc", ["-O", path.join(BENCH_DIR, "rust", "main.rs"), "-o", bin], { stdio: "pipe" });
  const stdout = execFileSync(bin, [], { encoding: "utf8" });
  targets.push({ id: "rust", label: "Rust (-O)", results: parseBenchLines(stdout, "rust") });
}

// 5. MoonBit (WASM-GC on Node V8 + JS on Node V8)
if ((shouldRun("moonbit-wasm-gc") || shouldRun("moonbit-js")) && envInfo.moon) {
  const mbDir = path.join(BENCH_DIR, "moonbit");
  if (shouldRun("moonbit-wasm-gc")) {
    execFileSync("moon", ["build", "--target", "wasm-gc", "--release"], { cwd: mbDir, stdio: "pipe" });
    const wasmPath = path.join(mbDir, "_build", "wasm-gc", "release", "build", "nextgen-bench.wasm");
    const bytes = fs.readFileSync(wasmPath);
    const { instance } = await WebAssembly.instantiate(bytes, {});
    const ex = instance.exports;
    const results = measureInProcess(
      "moonbit-wasm-gc",
      Object.fromEntries(WORKLOADS.map((w) => [w.id, () => ex[w.mbExport]()]))
    );
    targets.push({ id: "moonbit-wasm-gc", label: "MoonBit WASM-GC", results });
  }
  if (shouldRun("moonbit-js")) {
    execFileSync("moon", ["build", "--target", "js", "--release"], { cwd: mbDir, stdio: "pipe" });
    const jsPath = path.join(mbDir, "_build", "js", "release", "build", "nextgen-bench.js");
    const mod = await import(pathToFileURL(jsPath).href);
    const results = measureInProcess(
      "moonbit-js",
      Object.fromEntries(WORKLOADS.map((w) => [w.id, () => mod[w.mbExport]()]))
    );
    targets.push({ id: "moonbit-js", label: "MoonBit JS (V8)", results });
  }
}

// 6. Go
if (shouldRun("go") && envInfo.go) {
  const bin = path.join(BUILD_DIR, "go-bench");
  execFileSync("go", ["build", "-o", bin, path.join(BENCH_DIR, "go", "main.go")], { stdio: "pipe" });
  const stdout = execFileSync(bin, [], { encoding: "utf8" });
  targets.push({ id: "go", label: "Go", results: parseBenchLines(stdout, "go") });
}

// 7. Idiomatic JS (Node V8)
if (shouldRun("js")) {
  const stdout = execFileSync(process.execPath, [path.join(BENCH_DIR, "js", "bench.mjs")], { encoding: "utf8" });
  targets.push({ id: "js", label: "JS (Node V8)", results: parseBenchLines(stdout, "js") });
}

// 8. Python 3
if (shouldRun("python") && envInfo.python3) {
  const stdout = execFileSync("python3", [path.join(BENCH_DIR, "python", "bench.py")], { encoding: "utf8" });
  targets.push({ id: "python", label: "Python 3", results: parseBenchLines(stdout, "python") });
}

if (jsonMode) {
  console.log(JSON.stringify({ environment: envInfo, workloads: WORKLOADS, targets }, null, 2));
} else {
  console.log("### Environment");
  for (const [k, v] of Object.entries(envInfo)) {
    if (v) console.log(`- ${k}: ${v}`);
  }
  console.log("\n### Median Runtime (ms, lower is better; 1 warmup + 5 samples, all checksums verified)\n");
  const header = `| Workload | ${targets.map((t) => t.label).join(" | ")} |`;
  const sep = `| --- | ${targets.map(() => "---:").join(" | ")} |`;
  console.log(header);
  console.log(sep);
  for (const w of WORKLOADS) {
    const cells = targets.map((t) => {
      const m = t.results[w.id].median_ms;
      return m < 1 ? m.toFixed(3) : m.toFixed(2);
    });
    console.log(`| \`${w.label}\` | ${cells.join(" | ")} |`);
  }
}
