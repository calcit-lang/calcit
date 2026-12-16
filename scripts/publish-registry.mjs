import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { appendFile, readFile } from "node:fs/promises";
import { resolve } from "node:path";
import { fileURLToPath } from "node:url";

export function validateReleaseSource(tag, sha, release, versions) {
  assert.match(tag, /^\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?$/);
  assert.match(sha, /^[0-9a-f]{40}$/);
  assert.equal(release.tagName, tag);
  assert.equal(release.isDraft, false, "Publish only an existing, non-draft Release");
  assert.equal(release.isPrerelease, tag.includes("-"), "Release channel must match the version");
  assert.deepEqual(versions, [tag, tag], "Cargo and npm must both match the immutable tag");
}

export function validateRelease(tag, sha, release, versions, runs) {
  validateReleaseSource(tag, sha, release, versions);
  validateBranchCI(sha, runs, publicationBranch(tag));
}

export function publicationBranch(tag) {
  // This is a version-scoped maintenance exception, not a caller override.
  if (/^0\.30\.1(?:-[0-9A-Za-z.-]+)?$/.test(tag)) return "release/0.30.1";
  if (/^0\.64\.2(?:-[0-9A-Za-z.-]+)?$/.test(tag)) return "release/0.64.2";
  return "main";
}

const branchWorkflows = branch => [
  ["Test", "push", ".github/workflows/test.yaml"],
  [`Push on ${branch}`, "dynamic", "dynamic/github-code-scanning/codeql"],
];

function latestBranchRun(sha, runs, branch, [name, event, path]) {
  return runs.filter(run => run.name === name && run.head_sha === sha
    && run.event === event && run.path === path && run.head_branch === branch)
    .sort((a, b) => b.id - a.id)[0];
}

function validateBranchCI(sha, runs, branch) {
  for (const workflow of branchWorkflows(branch)) {
    const [name] = workflow;
    const latest = latestBranchRun(sha, runs, branch, workflow);
    assert.ok(latest, `Missing exact-${branch} ${name} workflow for ${sha}`);
    assert.equal(latest.status, "completed", `${name} must finish before publication`);
    assert.equal(latest.conclusion, "success", `${name} must pass before publication`);
  }
}

// A release is often tagged right after its merge, while branch CI on that commit is still running.
// Wait for pending runs instead of failing; a missing run gets a short grace period, a finished
// non-success run fails at once, and the final decision is the strict validateBranchCI above.
export async function waitForBranchCI(sha, branch, fetchRuns, {
  now = () => performance.now(),
  sleep = delay => new Promise(resolve => setTimeout(resolve, delay)),
  timeoutMs = 45 * 60 * 1000,
  missingTimeoutMs = 5 * 60 * 1000,
  intervalMs = 30000,
  log = console.log,
} = {}) {
  const start = now();
  for (;;) {
    let runs;
    try {
      runs = await fetchRuns();
    } catch (error) {
      // A GitHub API hiccup during a long wait is retried; the deadline still bounds it.
      assert.ok(now() - start < timeoutMs, error.message);
      log(`Retrying workflow run lookup: ${error.message}`);
      await sleep(intervalMs);
      continue;
    }
    const elapsed = now() - start;
    const waiting = [];
    for (const workflow of branchWorkflows(branch)) {
      const [name] = workflow;
      const latest = latestBranchRun(sha, runs, branch, workflow);
      if (!latest) {
        assert.ok(elapsed < missingTimeoutMs, `Missing exact-${branch} ${name} workflow for ${sha}`);
        waiting.push(`${name} (not started)`);
      } else if (latest.status !== "completed") {
        waiting.push(`${name} (${latest.status})`);
      } else {
        assert.equal(latest.conclusion, "success", `${name} must pass before publication`);
      }
    }
    if (waiting.length === 0) {
      validateBranchCI(sha, runs, branch);
      return runs;
    }
    assert.ok(elapsed < timeoutMs, `Timed out waiting for ${waiting.join(", ")} on ${sha}`);
    log(`Waiting for ${waiting.join(", ")} on ${sha}`);
    await sleep(Math.min(intervalMs, timeoutMs - elapsed));
  }
}

export function verifyPublishedSource(metadata, sha, registry) {
  const publishedSha = registry === "crate" ? metadata.git?.sha1 : metadata.gitHead;
  assert.equal(publishedSha, sha, `Existing ${registry} version belongs to a different or unknown commit`);
  if (registry === "crate") assert.notEqual(metadata.git?.dirty, true, "Published crate must have a clean source tree");
}

export function versionLessThan(left, right) {
  const parse = value => {
    const match = /^(\d+)\.(\d+)\.(\d+)(?:-([0-9A-Za-z.-]+))?$/.exec(value);
    assert.ok(match, `Cannot compare release version ${value}`);
    return { core: match.slice(1, 4).map(BigInt), pre: match[4]?.split(".") };
  };
  const a = parse(left), b = parse(right);
  for (let i = 0; i < 3; i++) if (a.core[i] !== b.core[i]) return a.core[i] < b.core[i];
  if (!a.pre || !b.pre) return Boolean(a.pre && !b.pre);
  for (let i = 0; i < Math.max(a.pre.length, b.pre.length); i++) {
    if (a.pre[i] === b.pre[i]) continue;
    if (a.pre[i] === undefined || b.pre[i] === undefined) return a.pre[i] === undefined;
    const an = /^\d+$/.test(a.pre[i]), bn = /^\d+$/.test(b.pre[i]);
    if (an && bn) return BigInt(a.pre[i]) < BigInt(b.pre[i]);
    if (an !== bn) return an;
    return a.pre[i] < b.pre[i];
  }
  return false;
}

export function validateWorkflowSource(environment, tag, sha) {
  // Registry provenance validation binds these claims to the OIDC certificate.
  assert.equal(environment.GITHUB_REF, `refs/tags/${tag}`, "Run publication from the release tag, not main or another ref");
  assert.equal(environment.GITHUB_SHA, sha, "Workflow source SHA must equal the release checkout");
}

const run = (command, args, options = {}) => execFileSync(command, args, { encoding: "utf8", ...options });
const json = (command, args) => JSON.parse(run(command, args));

async function fetchChecked(url, allowMissing = false) {
  const response = await fetch(url, { signal: AbortSignal.timeout(30000) });
  if (allowMissing && response.status === 404) return null;
  assert.ok(response.ok, `${url}: HTTP ${response.status}; refusing to treat a registry error as absence`);
  return response;
}

export const WORKSPACE_CRATES = ["calcit-core", "calcit-js", "calcit-wasm", "calcit-cli", "calcit"];

export function crateSparseIndexUrl(crateName) {
  const lower = crateName.toLowerCase();
  let prefix;
  if (lower.length === 1) prefix = "1";
  else if (lower.length === 2) prefix = "2";
  else if (lower.length === 3) prefix = `3/${lower[0]}`;
  else prefix = `${lower.slice(0, 2)}/${lower.slice(2, 4)}`;
  return `https://index.crates.io/${prefix}/${lower}`;
}

export function validateWorkspaceCrates(packages, tag) {
  const internalNames = new Set(WORKSPACE_CRATES);
  const byName = new Map(packages.map(pkg => [pkg.name, pkg]));
  for (const crateName of WORKSPACE_CRATES) {
    const pkg = byName.get(crateName);
    assert.ok(pkg, `Workspace is missing crate ${crateName}`);
    assert.equal(pkg.version, tag, `Crate ${crateName} version ${pkg.version} must match release tag ${tag}`);
    for (const dep of pkg.dependencies ?? []) {
      if (internalNames.has(dep.name)) {
        assert.equal(
          dep.req,
          `=${tag}`,
          `Crate ${crateName} internal dependency ${dep.name} must be pinned to =${tag}, got ${dep.req}`,
        );
      }
    }
  }
}

export async function existingCrate(version, sha, crateName = "calcit") {
  const response = await fetchChecked(crateSparseIndexUrl(crateName), true);
  if (!response) return false;
  const index = await response.text();
  const entry = index.trim().split("\n").map(line => JSON.parse(line)).find(item => item.vers === version);
  if (!entry) return false;
  assert.equal(entry.yanked, false, `Do not resume from a yanked crate (${crateName}@${version})`);
  const archive = Buffer.from(
    await (await fetchChecked(`https://static.crates.io/crates/${crateName}/${crateName}-${version}.crate`)).arrayBuffer(),
  );
  assert.equal(createHash("sha256").update(archive).digest("hex"), entry.cksum, `Registry crate checksum mismatch (${crateName}@${version})`);
  const metadata = JSON.parse(run("tar", ["-xzOf", "-", `${crateName}-${version}/.cargo_vcs_info.json`], { input: archive }));
  verifyPublishedSource(metadata, sha, "crate");
  return true;
}

export async function existingNpm(version, sha) {
  const response = await fetchChecked(`https://registry.npmjs.org/@calcit%2fprocs/${version}`, true);
  if (!response) return false;
  const metadata = await response.json();
  assert.equal(metadata.name, "@calcit/procs");
  assert.equal(metadata.version, version);
  verifyPublishedSource(metadata, sha, "npm");
  return true;
}

export async function waitForPublished(registry, version, sha, exists, {
  now = () => performance.now(),
  sleep = delay => new Promise(resolve => setTimeout(resolve, delay)),
} = {}) {
  const timeoutMs = registry === "npm" ? 20 * 60 * 1000 : 60 * 1000;
  const intervalMs = registry === "npm" ? 10000 : 5000;
  const deadline = now() + timeoutMs;
  // Only absence is retryable. Identity, integrity and network errors propagate.
  do {
    if (await exists(version, sha)) return;
    const remaining = deadline - now();
    if (remaining <= 0) break;
    await sleep(Math.min(intervalMs, remaining));
  } while (now() < deadline);
  throw new Error(`${registry} upload succeeded but ${version} is not visible; inspect registry processing or manual review before same-tag recovery`);
}

async function main() {
  const [mode, tag] = process.argv.slice(2);
  assert.ok(["prepare", "ci", "crate", "npm"].includes(mode), "Expected prepare, ci, crate or npm and a release tag");
  assert.match(tag ?? "", /^\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?$/);
  const sha = run("git", ["rev-parse", "HEAD"]).trim();
  assert.equal(run("git", ["cat-file", "-t", `refs/tags/${tag}`]).trim(), "tag", "Release tag must be annotated");
  assert.equal(run("git", ["rev-parse", `refs/tags/${tag}^{}`]).trim(), sha, "Checkout must equal the tag commit");
  validateWorkflowSource(process.env, tag, sha);
  const pkg = JSON.parse(await readFile("package.json", "utf8"));
  const metadata = json("cargo", ["metadata", "--locked", "--no-deps", "--format-version", "1"]);
  validateWorkspaceCrates(metadata.packages, tag);
  const cargo = metadata.packages.find(item => item.name === "calcit");
  assert.equal(pkg.name, "@calcit/procs");
  assert.equal(pkg.version, tag);
  assert.equal(cargo?.version, tag);

  const repo = process.env.GITHUB_REPOSITORY;
  if (mode === "prepare") {
    assert.equal(repo, "calcit-lang/calcit");
    run("git", ["merge-base", "--is-ancestor", sha, `refs/remotes/origin/${publicationBranch(tag)}`]);
    const release = json("gh", ["release", "view", tag, "--repo", repo, "--json", "tagName,isDraft,isPrerelease"]);
    validateReleaseSource(tag, sha, release, [cargo.version, pkg.version]);
    assert.equal(run("git", ["status", "--porcelain"]).trim(), "", "Release checkout must start clean");
    await appendFile(process.env.GITHUB_OUTPUT, `sha=${sha}\nprerelease=${release.isPrerelease}\n`);
    console.log(`Verified immutable release source ${tag} at ${sha}`);
    return;
  }

  if (mode === "ci") {
    assert.equal(repo, "calcit-lang/calcit");
    assert.equal(process.env.RELEASE_SHA, sha, "Branch CI must be checked for the preflight-verified SHA");
    const branch = publicationBranch(tag);
    await waitForBranchCI(sha, branch, async () => json("gh", ["api", "--paginate", "--slurp",
      `repos/${repo}/actions/runs?head_sha=${sha}&per_page=100`]).flatMap(page => page.workflow_runs));
    console.log(`Verified ${branch} Test and CodeQL for ${sha}`);
    return;
  }

  assert.equal(process.env.RELEASE_SHA, sha, "Publication must use the preflight-verified SHA");
  assert.equal(run("git", ["status", "--porcelain"]).trim(), "", "Publication must not include uncommitted source changes");
  if (mode === "crate") {
    for (const crateName of WORKSPACE_CRATES) {
      const exists = (version, sourceSha) => existingCrate(version, sourceSha, crateName);
      if (await exists(tag, sha)) {
        console.log(`crate ${crateName}@${tag} already exists at ${sha}; no republish needed`);
        continue;
      }
      run("cargo", ["publish", "-p", crateName, "--locked", "--no-verify"], { stdio: "inherit" });
      // Wait for the accepted upload so downstream workspace crates can resolve it.
      await waitForPublished(`crate (${crateName})`, tag, sha, exists);
    }
    return;
  }

  if (await existingNpm(tag, sha)) {
    console.log(`${mode} ${tag} already exists at ${sha}; no republish needed`);
    return;
  }
  const channel = tag.includes("-") ? "next" : "latest";
  const distTags = json("npm", ["view", "@calcit/procs", "dist-tags", "--json"]);
  assert.ok(!distTags[channel] || !versionLessThan(tag, distTags[channel]), `Refusing to roll ${channel} back from ${distTags[channel]} to ${tag}`);
  run("npm", ["publish", "--provenance", "--access", "public", "--tag", channel], {
    stdio: "inherit",
  });
  // Wait for the accepted upload without publishing it a second time.
  await waitForPublished(mode, tag, sha, existingNpm);
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  main().catch(error => { console.error(error.message); process.exitCode = 1; });
}
