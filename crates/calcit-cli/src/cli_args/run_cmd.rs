//! Execution, emission, evaluation, testing, migration, and FFI export subcommands.

use argh::FromArgs;

#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(
  subcommand,
  name = "fix",
  note = "Project upgrades follow one ordered sequence: run `calcit docs agents 项目升级入口` (embedded in this CLI), then `calcit docs read upgrade.md '当前升级闭环'` from a guidebook checked out at the same release tag."
)]
/// preview or apply compiler-guided migrations or reviewed structural source rewrites
pub struct FixCommand {
  /// write applicable fixes atomically after validation
  #[argh(switch)]
  pub apply: bool,
  /// explicitly request preview mode; preview is also the default
  #[argh(switch, long = "dry-run")]
  pub dry_run: bool,
  /// include definition tests and examples in supported migration rules
  #[argh(switch, long = "include-attached")]
  pub include_attached: bool,
  /// output format: human (default), edn (primary structured data), or json (interoperability)
  #[argh(option, default = "String::from(\"human\")")]
  pub format: String,
  /// restrict fixes to one exact project namespace
  #[argh(option)]
  pub ns: Option<String>,
  /// restrict fixes to one definition; requires --ns
  #[argh(option, long = "def")]
  pub definition: Option<String>,
  /// restrict fixes to one stable rule ID
  #[argh(option)]
  pub rule: Option<String>,
  /// select surface-latest-v1 or surface-latest-v2 migration rules
  #[argh(option)]
  pub preset: Option<String>,
  /// match one exact Cirru source pattern with ?name subtree variables (reviewed syntax only)
  #[argh(option)]
  pub pattern: Option<String>,
  /// replacement Cirru template for --pattern; does not prove semantic equivalence
  #[argh(option, long = "replace")]
  pub replacement: Option<String>,
  /// compose a project workflow; currently supports strict
  #[argh(option)]
  pub workflow: Option<String>,
  /// verify a selected project workflow without mutating the snapshot
  #[argh(switch)]
  pub verify: bool,
  /// show strict verification status and failure locations without the full migration report
  #[argh(switch, long = "summary-only")]
  pub summary_only: bool,
  /// replacement name required by rename-definition-v1 and rename-local-v1
  #[argh(option, long = "to")]
  pub replacement_name: Option<String>,
  /// path of the local binding name for rename-local-v1, such as 3.1.0.0
  #[argh(option)]
  pub at: Option<String>,
  /// require the snapshot content to match this revision before applying
  #[argh(option, long = "expect-revision")]
  pub expect_revision: Option<String>,
  /// allow applying while the Git working tree contains changes
  #[argh(switch, long = "allow-dirty")]
  pub allow_dirty: bool,
  /// allow applying when the project is not inside a Git worktree
  #[argh(switch, long = "allow-no-vcs")]
  pub allow_no_vcs: bool,
}

#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "ffi")]
/// inspect and export typed FFI interface contracts
pub struct FfiCommand {
  #[argh(subcommand)]
  pub subcommand: FfiSubcommand,
}

#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand)]
pub enum FfiSubcommand {
  /// export versioned Interface IR from local definitions with typed schemas and FFI lowering metadata
  Export(FfiExportCommand),
}

#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "export")]
/// export versioned Interface IR from local definitions with typed schemas and FFI lowering metadata
pub struct FfiExportCommand {
  /// select native raw bindings or the directional component surface
  #[argh(option, default = "String::from(\"native\")")]
  pub boundary: String,
  /// output format: human, edn, or json; component defaults to edn
  #[argh(option)]
  pub format: Option<String>,
  /// restrict export to one exact local namespace
  #[argh(option)]
  pub ns: Option<String>,
}

/// discover and run definition-attached tests.
///
/// Assert expected results explicitly; a returned false, nil or Unit does not
/// fail a test.
#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "test")]
pub struct TestCommand {
  /// optional namespace or namespace/definition scope
  #[argh(positional)]
  pub target: Option<String>,
  /// select a configured entry; scopes discovery to namespaces reachable from that entry
  #[argh(option)]
  pub entry: Option<String>,
  /// restrict tests to one exact namespace
  #[argh(option)]
  pub ns: Option<String>,
  /// restrict tests to one definition; requires --ns
  #[argh(option, long = "def")]
  pub definition: Option<String>,
  /// run only a test with this exact name
  #[argh(option)]
  pub name: Option<String>,
  /// run tests tagged with this tag; repeat to require multiple tags
  #[argh(option)]
  pub tag: Vec<String>,
  /// skip tests tagged with this tag; repeat to exclude any matching tag
  #[argh(option)]
  pub exclude_tag: Vec<String>,
  /// select tests that statically depend on this namespace/definition; repeat for multiple changed definitions
  #[argh(option)]
  pub affected: Vec<String>,
  /// execution backend(s): native (default), js, wasm, all, or a comma-separated subset
  #[argh(option, default = "String::from(\"native\")")]
  pub backend: String,
  /// list selected tests without running them
  #[argh(switch)]
  pub list: bool,
  /// stop after the first failed test
  #[argh(switch)]
  pub fail_fast: bool,
  /// fail when the requested scope and filters select no tests
  #[argh(switch)]
  pub require_match: bool,
  /// omit individual test rows; useful for large CI and agent runs
  #[argh(switch)]
  pub summary_only: bool,
  /// output format: human (default), edn, or json
  #[argh(option, default = "String::from(\"human\")")]
  pub format: String,
}

/// emit JavaScript rather than interpreting
#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "js")]
pub struct EmitJsCommand {
  /// enable watch mode (default behavior is run once)
  #[argh(switch, short = 'w')]
  pub watch: bool,
  /// check-only mode for JS emit
  #[argh(switch)]
  pub check_only: bool,
  /// continue checking after errors and report all reachable definitions (requires --check-only)
  #[argh(switch)]
  pub keep_going: bool,
  /// check every project definition across all namespaces (requires --check-only)
  #[argh(switch)]
  pub all_defs: bool,
  /// output counts and file summaries without per-definition details (requires --check-only --all-defs or --keep-going)
  #[argh(switch)]
  pub summary_only: bool,
  /// show only failing namespaces in summary output (requires --check-only --summary-only)
  #[argh(switch)]
  pub failures_only: bool,
  /// suppress downstream cascading errors when an upstream definition already failed (requires --check-only --all-defs or --keep-going)
  #[argh(switch)]
  pub root_cause_only: bool,
  /// attach deduplicated caller and callee canonical type schemas to diagnostics (requires --check-only --all-defs or --keep-going)
  #[argh(switch)]
  pub include_schemas: bool,
  /// also statically preprocess and type-check definition-attached :tests blocks (requires --check-only)
  #[argh(switch)]
  pub include_tests: bool,
  /// output format for structured check-only diagnostics: human, edn, or json
  #[argh(option)]
  pub format: Option<String>,
  /// output directory for generated JavaScript; defaults to the top-level emit path
  #[argh(option)]
  pub emit_path: Option<String>,
}

/// emit a browser or embedded WebAssembly core module
#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "wasm")]
pub struct EmitWasmCommand {
  /// enable watch mode (default behavior is run once)
  #[argh(switch, short = 'w')]
  pub watch: bool,
  /// input source file, defaults to "calcit.cirru"
  #[argh(positional)]
  pub input: Option<String>,
  /// output directory for program.wasm; defaults to the top-level emit path
  #[argh(option)]
  pub emit_path: Option<String>,
  /// output file path for the compiled .wasm artifact (mutually exclusive with --emit-path)
  #[argh(option, short = 'o')]
  pub output: Option<String>,
  /// select a configured entry
  #[argh(option)]
  pub entry: Option<String>,
  /// override the configured initialization definition
  #[argh(option)]
  pub init_fn: Option<String>,
  /// override the configured reload definition
  #[argh(option)]
  pub reload_fn: Option<String>,
  /// output ABI boundary: native (default) or component
  #[argh(option, default = "String::from(\"native\")")]
  pub boundary: String,
  /// validate the core module without writing program.wasm
  #[argh(switch)]
  pub check_only: bool,
}

/// emit a WebAssembly command module for a WASI host
#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "wasi")]
pub struct EmitWasiCommand {
  /// enable watch mode (default behavior is run once)
  #[argh(switch, short = 'w')]
  pub watch: bool,
  /// input source file, defaults to "calcit.cirru"
  #[argh(positional)]
  pub input: Option<String>,
  /// output directory for program.wasm; defaults to the top-level emit path
  #[argh(option)]
  pub emit_path: Option<String>,
  /// output file path for the compiled .wasm artifact (mutually exclusive with --emit-path)
  #[argh(option, short = 'o')]
  pub output: Option<String>,
  /// select a configured entry
  #[argh(option)]
  pub entry: Option<String>,
  /// override the configured initialization definition; it must take no arguments
  #[argh(option)]
  pub init_fn: Option<String>,
  /// override the configured reload definition
  #[argh(option)]
  pub reload_fn: Option<String>,
  /// output ABI boundary: component (WASI 0.3 default) or native (Preview 1)
  #[argh(option, default = "String::from(\"component\")")]
  pub boundary: String,
  /// target WASI world: command (WASI 0.3 default), http (WASI 0.2 proxy), realtime (calcit:realtime Component), or component (auto-assembled WIT Component)
  #[argh(option, default = "String::from(\"command\")")]
  pub world: String,
  /// WASI 0.2 interface version for `--world http` (e.g. `0.2.0`, `0.2.6`, `0.2.12`; default `0.2.12`)
  #[argh(option)]
  pub wasi_version: Option<String>,
  /// emit a raw Canonical ABI core module without built-in Component packaging (for external WIT embedding and component composition)
  #[argh(switch)]
  pub emit_core: bool,
  /// compose a WIT interface import with a provider WASI Component (`<wit-interface>=<path.wasm>`, repeatable)
  #[argh(option)]
  pub compose: Vec<String>,
  /// validate the WASI component without writing program.wasm
  #[argh(switch)]
  pub check_only: bool,
}

/// diagnostic compiler output; not an application execution target
#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "ir")]
pub struct EmitIrCommand {
  /// enable watch mode (default behavior is run once)
  #[argh(switch, short = 'w')]
  pub watch: bool,
  /// write only `:meta`, `:configs` and `:sources` (source, docs, types, deps) for program viewers
  #[argh(switch)]
  pub sources_only: bool,
  /// emit path for generated IR file (overrides top-level --emit-path)
  #[argh(option)]
  pub emit_path: Option<String>,
}

/// evaluate snippet
#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "eval")]
pub struct EvalCommand {
  /// evaluate a snippet
  #[argh(positional)]
  pub snippet: Option<String>,
  /// read a snippet from stdin instead of a positional argument
  #[argh(switch)]
  pub stdin: bool,
  /// entry file path
  #[argh(option)]
  pub dep: Vec<String>,
}

/// initialize a new standalone Calcit Snapshot script or project file
#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "init")]
pub struct InitCommand {
  /// create an executable single-file Snapshot script with a `#!/usr/bin/env -S calcit --script` shebang
  #[argh(switch)]
  pub script: bool,
  /// output Snapshot file path (defaults to `script.cirru` with `--script`, or `calcit.cirru`)
  #[argh(positional)]
  pub output: Option<String>,
  /// package name for the generated Snapshot (defaults to `script` for `--script`, or `app`)
  #[argh(option)]
  pub package: Option<String>,
  /// overwrite the output file if it already exists
  #[argh(switch, short = 'f')]
  pub force: bool,
}
