import assert from "node:assert/strict";
import { test } from "node:test";
import { extractPackageVersion, needsRustIntegration, planRun, selectIntegrationTests } from "./ci-plan.mjs";

const pr = (changed, extra = {}) => planRun({ event: "pull_request", ref: "refs/pull/1/merge", headRef: "fix/x", title: "fix: x", changed, ...extra });
const sources = {
  cli_edit_fix: 'fixture("fixtures/fix-command.cirru")\n"calcit/test-edit-defmacro.cirru"',
  cli_query_docs: "",
  cli_wasi: "tests/fixtures/wasi-command-03.cirru",
  cli_core: 'join("tests/fixtures/native-async-exit/Cargo.toml")',
};

test("release pull requests and manual runs are full", () => {
  assert.equal(pr([], { headRef: "release/0.36.0" }).mode, "full");
  assert.equal(pr([], { title: "chore: release 0.36.0" }).mode, "full");
  assert.equal(pr([], { title: "Chore(release): Release 1.0.0" }).mode, "full");
  assert.equal(pr([], { title: "chore: releases notes" }).mode, "light");
  assert.equal(planRun({ event: "workflow_dispatch", ref: "refs/heads/x", changed: null }).mode, "full");
  assert.equal(planRun({ event: "push", ref: "refs/heads/release/0.30.1", changed: null }).mode, "full");
});

test("main pushes are light unless a release commit lacks a full run for its tree", () => {
  const main = (headMessage, fullEvidence) => planRun({ event: "push", ref: "refs/heads/main", headMessage, fullEvidence, changed: null });
  assert.deepEqual(main("fix: a (#1)", false), { mode: "light", reason: "main push", rust: true, rustTests: [], wasi: false, stream: false, platform: false, macos: false });
  assert.equal(main("chore: release 0.36.0 (#2624)", false).mode, "full");
  assert.equal(main("chore: release 0.36.0 (#2624)", false).macos, false);
  assert.equal(main("chore: release 0.36.0 (#2624)", true).mode, "light");
  const merged = (fullEvidence) => planRun({ event: "push", ref: "refs/heads/main", headMessage: "Merge pull request #9 from x/release/1.0.0", versionBump: true, fullEvidence, changed: null });
  assert.equal(merged(false).mode, "full");
  assert.equal(merged(true).mode, "light");
});

test("light pull requests pick jobs by path", () => {
  const docs = pr(["docs/intro.md", "README.md"]);
  assert.equal(docs.rust, false);
  assert.equal(docs.wasi, false);
  const core = pr(["crates/calcit-core/src/runner/preprocess.rs"], { testSources: sources });
  assert.deepEqual([core.rust, core.wasi, core.platform, core.macos], [true, false, false, false]);
  assert.equal(pr(["crates/calcit-wasm/src/perceus_codegen.rs"]).wasi, true);
  assert.equal(pr(["wasm-runtime/http-outgoing/examples/verify.py"]).wasi, true);
  assert.equal(pr(["scripts/test-wasi-stdin.mjs"]).wasi, true);
  for (const path of ["calcit/test-traits.cirru", "tests/fixtures/def-value-schema.cirru", "crates/calcit-core/cirru/calcit-core.cirru", "scripts/run-core-tests.mjs"]) {
    assert.equal(pr([path]).wasi, true, path);
  }
  const workflow = pr([".github/workflows/test.yaml"]);
  assert.deepEqual([workflow.wasi, workflow.platform, workflow.macos], [true, true, false]);
  const deps = pr(["Cargo.lock"]);
  assert.deepEqual([deps.wasi, deps.platform, deps.macos], [true, true, false]);
  for (const path of ["build.rs", "crates/calcit-core/build.rs", "rust-toolchain.toml", ".cargo/config.toml"]) {
    assert.equal(pr([path]).macos, true, path);
  }
  assert.equal(pr(["Cargo.toml"], { headRef: "release/0.78.0" }).macos, false);
  assert.equal(pr(["build.rs"], { headRef: "release/0.78.0" }).macos, true);
});

test("the streaming business replay runs for its inputs and full checks", () => {
  for (const path of ["profiling/wasi-http-stream/db/verify.rs", "crates/calcit-wasm/src/perceus_component.rs", "crates/calcit-wasm/src/perceus_codegen.rs", "crates/calcit-wasm/src/wasm_cli.rs", ".github/workflows/test.yaml"]) {
    assert.equal(pr([path]).stream, true, path);
  }
  assert.equal(pr(["docs/intro.md"]).stream, false);
  assert.equal(pr(["scripts/test-wasi-stdin.mjs"]).stream, false);
  assert.equal(pr([], { headRef: "release/0.57.0" }).stream, true);
});

test("integration tests follow the changed files", () => {
  assert.ok(selectIntegrationTests(["crates/calcit-wasm/src/perceus_codegen.rs"], sources).includes("cli_wasi"));
  for (const module of ["component", "codecs", "validation"]) {
    assert.ok(selectIntegrationTests([`crates/calcit-wasm/src/perceus_${module}.rs`], sources).includes("cli_wasi"));
  }
  assert.ok(!selectIntegrationTests(["crates/calcit-wasm/src/target.rs"], sources).includes("cli_wasi"));
  assert.deepEqual(selectIntegrationTests(["tests/cli_edit_fix.rs"], sources), ["cli_edit_fix"]);
  assert.deepEqual(selectIntegrationTests(["tests/cli_edit_fix/fix_cli/schema_synthesis.rs"], sources), ["cli_edit_fix"]);
  assert.deepEqual(selectIntegrationTests(["tests/fixtures/fix-command.cirru"], sources), ["cli_edit_fix"]);
  assert.deepEqual(selectIntegrationTests(["calcit/test-edit-defmacro.cirru"], sources), ["cli_edit_fix"]);
  assert.deepEqual(selectIntegrationTests(["crates/calcit-cli/src/cli_handlers/query.rs"], sources), ["cli_query_docs"]);
  assert.deepEqual(selectIntegrationTests(["crates/calcit-cli/src/cli_handlers/fix/apply.rs"], sources), ["cli_edit_fix"]);
  assert.deepEqual(selectIntegrationTests(["tests/fixtures/native-async-exit/src/lib.rs"], sources), ["cli_core"]);
  assert.deepEqual(selectIntegrationTests(["src/lib.rs", "crates/calcit-cli/src/cli_handlers/mod.rs"], sources), []);
});

test("extractPackageVersion reads both [package] and [workspace.package]", () => {
  assert.equal(extractPackageVersion('[package]\nname = "calcit"\nversion = "0.58.0"\n'), "0.58.0");
  assert.equal(extractPackageVersion('[workspace.package]\nversion = "0.58.1"\n\n[package]\nname = "calcit"\nversion.workspace = true\n'), "0.58.1");
});

test("needsRustIntegration skips integration job unless full or tests selected", () => {
  assert.equal(needsRustIntegration(pr(["docs/intro.md"])), false);
  assert.equal(needsRustIntegration(pr(["src/lib.rs"], { testSources: sources })), false);
  assert.equal(needsRustIntegration(pr(["tests/cli_edit_fix.rs"], { testSources: sources })), true);
  assert.equal(needsRustIntegration(pr([], { headRef: "release/0.36.0" })), true);
  assert.equal(needsRustIntegration(planRun({ event: "push", ref: "refs/heads/main", headMessage: "fix: a (#1)", changed: null })), false);
});
