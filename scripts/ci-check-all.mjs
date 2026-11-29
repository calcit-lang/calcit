#!/usr/bin/env node
// Run one CI shard of `yarn check-all` against a prebuilt CLI ($CALCIT_BIN).
//
// Usage:
//   node scripts/ci-check-all.mjs --shard i/n [--dry-run]
//   node scripts/ci-check-all.mjs --smoke [--shard i/n] [--changed files.txt] [--dry-run]
//   node scripts/ci-check-all.mjs --smoke --suggest-shards [--changed files.txt]
//
// `--smoke` is the light mode for ordinary pull requests and main pushes: it runs
// SMOKE_STEPS plus every check-all step whose commands name a changed file (one path
// per line in `--changed`). Release pull requests run the full shards. When the touched
// steps are heavy, the plan job asks `--suggest-shards` for a shard count and the smoke
// selection is spread over that many runners with `--shard i/n`.
//
// The top-level steps of `check-all` in package.json stay the single source of
// truth: every step runs in exactly one shard, and a step added there later
// lands in a shard without touching the workflow. Known-assertion parts are
// spread over all shards and run beside the sequential steps.

import { execFileSync, spawn } from "node:child_process";
import { readFileSync } from "node:fs";
import { availableParallelism } from "node:os";

// Approximate seconds per step on a GitHub runner, used only to balance shards.
// Unlisted steps count as DEFAULT_WEIGHT.
const WEIGHTS = {
  "yarn check-js-runtime": 150,
  "yarn check-js-ffi-source": 60,
  "yarn check-strict-default": 160,
  "yarn check-agent-interface": 200,
  "yarn check-core-tests": 120,
  "yarn try-core-tests": 15,
  "yarn try-rs": 25,
  "yarn try-js": 20,
  "yarn try-wasm": 60,
};
const DEFAULT_WEIGHT = 30;
const KNOWN_ASSERTION = "node scripts/check-known-assertion.mjs";
// Serial seconds of all known-assertion parts on one 4-core runner, and the smoke
// seconds per runner worth adding another shard for.
const KNOWN_ASSERTION_WEIGHT = 600;
const SMOKE_SHARD_TARGET = 300;
const MAX_SHARDS = 5;
// Native, JS and WASM runs of the shared test entries: enough to catch a broken build
// or backend after a merge, in about two minutes.
const SMOKE_STEPS = ["yarn try-core-tests", "yarn try-rs", "yarn try-js", "yarn try-wasm"];

const args = process.argv.slice(2);
const smoke = args.includes("--smoke");
const suggestShards = args.includes("--suggest-shards");
const shardArg = args[args.indexOf("--shard") + 1];
const match = /^(\d+)\/(\d+)$/.exec(args.includes("--shard") ? shardArg : smoke ? "0/1" : "");
if (!match || Number(match[1]) >= Number(match[2]) || (suggestShards && !smoke)) {
  console.error("usage: node scripts/ci-check-all.mjs --shard i/n [--dry-run]\n"
    + "       node scripts/ci-check-all.mjs --smoke [--shard i/n] [--changed files.txt] [--dry-run]\n"
    + "       node scripts/ci-check-all.mjs --smoke --suggest-shards [--changed files.txt]");
  process.exit(2);
}
const [index, count] = [Number(match[1]), Number(match[2])];
const changedArg = args.includes("--changed") ? args[args.indexOf("--changed") + 1] : undefined;
const changed = changedArg
  ? readFileSync(changedArg, "utf8").split("\n").map((line) => line.trim()).filter(Boolean)
  : [];
const dryRun = args.includes("--dry-run");
// The check-all fixtures exercise language features, including open idioms the
// default proof audit rejects, so they run like `--no-proof-audit`. The audit
// itself is covered by the Rust tests and check-strict-default, which clears this.
process.env.CALCIT_PROOF_AUDIT ??= "0";
if (!dryRun && !suggestShards && !process.env.CALCIT_BIN) {
  console.error("CALCIT_BIN must point at the prebuilt CLI");
  process.exit(2);
}

const scripts = JSON.parse(readFileSync("package.json", "utf8")).scripts;
const expand = (command) => command.split(" && ").flatMap((part) => {
  const yarn = /^yarn ([\w:-]+)$/.exec(part);
  return yarn && scripts[yarn[1]] ? expand(scripts[yarn[1]]) : [part];
});
// The CLI is prebuilt and the JS runtime is compiled before any shard starts.
// A core-test run list is inlined, so its runs can be split over workers and matched to changes.
const RUN_LIST = /^node scripts\/run-core-tests\.mjs --list (\S+)$/;
const rewrite = (part) => {
  if (part === "cargo build --bin calcit" || part === "rm -rf lib" || part === "tsc") return [];
  if (part === KNOWN_ASSERTION) return [];
  const list = RUN_LIST.exec(part);
  if (list) {
    return readFileSync(list[1], "utf8").split("\n").map((line) => line.trim()).filter((line) => line && !line.startsWith("#"));
  }
  return [part.replace(/^cargo run --bin calcit -- /, '"$CALCIT_BIN" ')];
};

const steps = scripts["check-all"].split(" && ").map((step) => ({
  step,
  sources: expand(step),
  commands: expand(step).flatMap(rewrite),
  weight: WEIGHTS[step] ?? DEFAULT_WEIGHT,
})).filter(({ commands }) => commands.length > 0);
if (!expand(scripts["check-all"]).includes(KNOWN_ASSERTION)) {
  throw new Error(`check-all no longer runs ${KNOWN_ASSERTION}; update this script`);
}

// Longest step first onto the lightest shard; ties keep package.json order.
const assign = (list) => {
  const loads = Array(count).fill(0);
  const assigned = Array.from({ length: count }, () => []);
  for (const step of [...list].sort((a, b) => b.weight - a.weight)) {
    const target = loads.indexOf(Math.min(...loads));
    loads[target] += step.weight;
    assigned[target].push(step);
  }
  return assigned;
};
// A step is "touched" when one of its commands names a changed file, e.g. an edited
// scripts/check-*.mjs or a calcit/*.cirru fixture that the step runs.
const touches = (command, path) => command.includes(path);
// With package.json changed, a step whose expanded commands differ from the base branch
// counts as touched too (needs the base ref fetched, as `fetch-depth: 0` does).
const baseScripts = (() => {
  if (!changed.includes("package.json") || !process.env.GITHUB_BASE_REF) return null;
  try {
    return JSON.parse(execFileSync("git", ["show", `origin/${process.env.GITHUB_BASE_REF}:package.json`], { encoding: "utf8" })).scripts;
  } catch (error) {
    console.log(`cannot read base package.json (${error.message.split("\n")[0]}); running every step`);
    return {};
  }
})();
const redefined = (step) => {
  if (!baseScripts) return false;
  const expandWith = (table, command) => command.split(" && ").flatMap((part) => {
    const yarn = /^yarn ([\w:-]+)$/.exec(part);
    return yarn && table[yarn[1]] ? expandWith(table, table[yarn[1]]) : [part];
  });
  return expandWith(baseScripts, step.step).join(" && ") !== expandWith(scripts, step.step).join(" && ");
};
const touched = (step) => redefined(step) || changed.some((path) => step.commands.some((command) => touches(command, path))
  || step.sources.some((command) => touches(command, path)) || touches(step.step, path));
const selected = smoke ? steps.filter((step) => SMOKE_STEPS.includes(step.step) || touched(step)) : steps;
if (smoke && SMOKE_STEPS.some((name) => !steps.some((step) => step.step === name))) {
  throw new Error(`check-all no longer runs all of ${SMOKE_STEPS.join(", ")}; update SMOKE_STEPS`);
}
// The known-assertion suite is long; smoke runs it only when it or check-strict-default changed.
const runKnownAssertion = !smoke || changed.some((path) => touches(KNOWN_ASSERTION, path)
  || touches(scripts["check-strict-default"], path))
  || steps.some((step) => step.step === "yarn check-strict-default" && redefined(step));
if (suggestShards) {
  const total = selected.reduce((sum, { weight }) => sum + weight, 0) + (runKnownAssertion ? KNOWN_ASSERTION_WEIGHT : 0);
  console.log(String(Math.min(MAX_SHARDS, Math.max(1, Math.ceil(total / SMOKE_SHARD_TARGET)))));
  process.exit(0);
}
const mine = assign(selected)[index];

const SHARED_JS_OUT_STEPS = new Set(["yarn try-js", "yarn try-wasm"]);
const SPLITTABLE_STEPS = new Set(["yarn check-core-tests", "yarn check-js-runtime", "yarn check-strict-default"]);
const cpus = Math.max(1, availableParallelism());
const parsedJobs = process.env.CALCIT_CHECK_JOBS ? Number.parseInt(process.env.CALCIT_CHECK_JOBS, 10) : NaN;
const stepJobs = Number.isInteger(parsedJobs) && parsedJobs > 0
  ? parsedJobs
  : cpus > 4
    ? Math.max(2, cpus - (runKnownAssertion ? Math.min(4, Math.floor(cpus / 3)) : 0))
    : 1;
const knownAssertionJobs = Math.max(1, Math.min(11, cpus > 4 ? Math.ceil(cpus * 0.6) : cpus - 1));

console.log(smoke
  ? `check-all smoke shard ${index + 1}/${count}: ${mine.length} of ${selected.length} selected steps (${steps.length} total, ${changed.length} changed files), known-assertion ${runKnownAssertion ? "on" : "off"} (stepJobs=${stepJobs}, knownAssertionJobs=${knownAssertionJobs})`
  : `check-all shard ${index + 1}/${count}: known-assertion parts with index % ${count} == ${index} (stepJobs=${stepJobs}, knownAssertionJobs=${knownAssertionJobs})`);
for (const { step, commands } of mine) console.log(`  ${step}\n    ${commands.join("\n    ")}`);
if (dryRun) process.exit(0);

const started = Date.now();
const elapsed = () => `${((Date.now() - started) / 1000).toFixed(1)}s`;
const run = (command, env = process.env) => new Promise((done) => {
  const child = spawn("bash", ["-c", command], { stdio: "inherit", env });
  child.on("close", (status, signal) => done(status === 0 ? null : `${command} failed (${signal ?? `exit ${status}`})`));
});
const runBuffered = (command, env = process.env) => new Promise((done) => {
  const stepStarted = Date.now();
  const child = spawn("bash", ["-c", command], { stdio: ["ignore", "pipe", "pipe"], env });
  const chunks = [];
  child.stdout.on("data", (chunk) => chunks.push(chunk));
  child.stderr.on("data", (chunk) => chunks.push(chunk));
  child.on("close", (status, signal) => {
    done({
      command,
      output: Buffer.concat(chunks).toString("utf8"),
      seconds: ((Date.now() - stepStarted) / 1000).toFixed(1),
      failure: status === 0 ? null : `${command} failed (${signal ?? `exit ${status}`})`,
    });
  });
});
const isCoreTestCommand = (command) => /^(?:[A-Z_]+=\S+\s+)*node scripts\/run-core-tests\.mjs(?:\s|$)/.test(command);
const runParallel = async (tasks, concurrency, env = process.env) => {
  const queue = tasks.map((task) => typeof task === "string" ? { label: task, command: task } : task);
  const failures = [];
  const workers = Array.from({ length: Math.min(concurrency, queue.length) }, async () => {
    while (queue.length > 0) {
      const task = queue.shift();
      const result = await runBuffered(task.command, env);
      const newline = result.output.length === 0 || result.output.endsWith("\n") ? "" : "\n";
      const statusLabel = result.failure ? "failed" : "passed";
      process.stdout.write(`::group::${task.label}\n${result.output}${newline}::endgroup::\n${task.label} ${statusLabel} in ${result.seconds}s (at ${elapsed()})\n`);
      if (result.failure) failures.push(result.failure);
    }
  });
  await Promise.all(workers);
  return failures;
};

// Known-assertion parts buffer their own output, so they can run beside the other steps.
const knownAssertion = !runKnownAssertion ? Promise.resolve(null) : run(KNOWN_ASSERTION, {
  ...process.env,
  CALCIT_KNOWN_ASSERTION_SHARD: `${index}/${count}`,
  CALCIT_KNOWN_ASSERTION_JOBS: process.env.CALCIT_KNOWN_ASSERTION_JOBS ?? String(knownAssertionJobs),
}).then((failure) => {
  console.log(`known-assertion shard finished after ${elapsed()}`);
  return failure;
});

const failures = [];
if (stepJobs > 1) {
  const parallelTasks = [];
  const sharedJsOutSteps = mine.filter(({ step }) => SHARED_JS_OUT_STEPS.has(step));
  if (sharedJsOutSteps.length > 0) {
    parallelTasks.push({
      label: sharedJsOutSteps.map(({ step }) => step).join(" && "),
      command: sharedJsOutSteps.flatMap(({ commands }) => commands).join(" && "),
      weight: sharedJsOutSteps.reduce((sum, { weight }) => sum + weight, 0),
    });
  }
  for (const { step, commands, weight } of mine) {
    if (SHARED_JS_OUT_STEPS.has(step)) continue;
    if (SPLITTABLE_STEPS.has(step) && commands.length > 1) {
      const perCommandWeight = Math.max(10, Math.round(weight / commands.length));
      for (const command of commands) {
        parallelTasks.push({ label: `${step}: ${command}`, command, weight: perCommandWeight });
      }
      continue;
    }
    parallelTasks.push({ label: step, command: commands.join(" && "), weight });
  }
  parallelTasks.sort((a, b) => b.weight - a.weight);
  failures.push(...await runParallel(parallelTasks, stepJobs));
} else {
  for (const { step, commands } of mine) {
    const firstCoreTest = commands.findIndex(isCoreTestCommand);
    const canParallelizeCoreTests = firstCoreTest >= 0
      && commands.slice(firstCoreTest).every(isCoreTestCommand)
      && commands.length - firstCoreTest > 1;
    if (canParallelizeCoreTests) {
      const prefix = commands.slice(0, firstCoreTest);
      const coreTests = commands.slice(firstCoreTest);
      console.log(`::group::${step} (${coreTests.length} core-test runs)`);
      let stepFailure = prefix.length > 0 ? await run(prefix.join(" && ")) : null;
      console.log(`::endgroup::`);
      if (!stepFailure) {
        const concurrency = runKnownAssertion ? 2 : Math.min(3, cpus);
        const subFailures = await runParallel(coreTests, concurrency);
        if (subFailures.length > 0) stepFailure = subFailures.join("\n");
      }
      console.log(`${step} ${stepFailure ? "failed" : "passed"} at ${elapsed()}`);
      if (stepFailure) failures.push(stepFailure);
      continue;
    }
    console.log(`::group::${step}`);
    const failure = await run(commands.join(" && "));
    console.log(`::endgroup::`);
    console.log(`${step} ${failure ? "failed" : "passed"} at ${elapsed()}`);
    if (failure) failures.push(failure);
  }
}
const knownFailure = await knownAssertion;
if (knownFailure) failures.push(knownFailure);
if (failures.length > 0) {
  console.error(failures.join("\n"));
  process.exit(1);
}
console.log(`check-all ${smoke ? "smoke " : ""}shard ${index + 1}/${count} passed in ${elapsed()}`);
