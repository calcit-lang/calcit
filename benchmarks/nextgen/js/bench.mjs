import { performance } from "node:perf_hooks";

const MOD = 1_000_000_007;

function fibRecursive(n) {
  if (n < 2) return n;
  return fibRecursive(n - 1) + fibRecursive(n - 2);
}

function sumLoop(n) {
  let acc = 0;
  for (let i = 0; i < n; i++) {
    acc = (acc + i * 3 + 1) % MOD;
  }
  return acc;
}

function buildExpr(depth, seed) {
  if (depth <= 0) return { tag: "lit", v: (seed % 7) + 1 };
  const r = depth % 3;
  if (r === 0) {
    return {
      tag: "add",
      a: buildExpr(depth - 1, seed * 2 + 1),
      b: buildExpr(depth - 1, seed * 2 + 2),
    };
  }
  if (r === 1) {
    return {
      tag: "inc",
      a: {
        tag: "add",
        a: buildExpr(depth - 1, seed * 2 + 1),
        b: buildExpr(depth - 1, seed * 2 + 3),
      },
    };
  }
  return {
    tag: "mul",
    a: buildExpr(depth - 1, seed * 2 + 1),
    b: { tag: "lit", v: (seed % 3) + 1 },
  };
}

function evalExpr(e) {
  switch (e.tag) {
    case "lit":
      return e.v;
    case "add":
      return (evalExpr(e.a) + evalExpr(e.b)) % MOD;
    case "mul":
      return (evalExpr(e.a) * evalExpr(e.b)) % MOD;
    case "inc":
      return (evalExpr(e.a) + 1) % MOD;
  }
}

function adtEval(depth) {
  return evalExpr(buildExpr(depth, 1));
}

function stepParticle(p, i) {
  return {
    x: (p.x + p.vx + i) % MOD,
    y: (p.y + p.vy + i * 2) % MOD,
    z: (p.z + p.vz + i * 3) % MOD,
    vx: (p.vx + 1) % 97,
    vy: (p.vy + 3) % 89,
    vz: (p.vz + 5) % 83,
  };
}

function structUpdate(n) {
  let p = { x: 1, y: 2, z: 3, vx: 4, vy: 5, vz: 6 };
  for (let i = 0; i < n; i++) {
    p = stepParticle(p, i);
  }
  return (p.x + p.y + p.z) % MOD;
}

function listPipeline(n) {
  const xs = [];
  for (let i = 0; i < n; i++) xs.push(i);
  const evens = xs.filter((x) => x % 2 === 0);
  const mapped = evens.map((x) => x * 3 + 1);
  return mapped.reduce((acc, x) => (acc + x) % MOD, 0);
}

function mapAggregate(n) {
  const table = new Map();
  for (let i = 0; i < n; i++) {
    const k = (i * 17) % 256;
    const prev = table.get(k) ?? 0;
    table.set(k, (prev + i + 1) % MOD);
  }
  let total = 0;
  for (let k = 0; k < 256; k++) {
    total = (total + (table.get(k) ?? 0)) % MOD;
  }
  return total;
}

function measure(name, expected, work) {
  const warm = work();
  if (warm !== expected) {
    throw new Error(`checksum mismatch for ${name}: ${warm} != ${expected}`);
  }
  const samples = [];
  for (let i = 0; i < 5; i++) {
    const t0 = performance.now();
    const res = work();
    const dt = performance.now() - t0;
    if (res !== expected) {
      throw new Error(`checksum mismatch for ${name}: ${res} != ${expected}`);
    }
    samples.push(dt);
  }
  samples.sort((a, b) => a - b);
  console.log(`BENCH:${name}:${samples[2].toFixed(4)}:${samples[0].toFixed(4)}:${samples[4].toFixed(4)}:${expected}`);
}

measure("fib_recursive", 2178309, () => fibRecursive(32));
measure("sum_loop", 999899587, () => sumLoop(200000));
measure("adt_eval", 66970, () => adtEval(14));
measure("struct_update", 506498624, () => structUpdate(50000));
measure("list_pipeline", 299980000, () => listPipeline(20000));
measure("map_aggregate", 200010000, () => mapAggregate(20000));
