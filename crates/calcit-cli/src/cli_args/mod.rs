//! Command-line argument definitions for the `calcit` executable.

mod analyze_cmd;
mod config_cmd;
mod docs_cmd;
mod edit_cmd;
mod query_cmd;
mod run_cmd;
mod tree_cmd;

#[cfg(test)]
mod tests;

pub use analyze_cmd::*;
pub use config_cmd::*;
pub use docs_cmd::*;
pub use edit_cmd::*;
pub use query_cmd::*;
pub use run_cmd::*;
pub use tree_cmd::*;

use argh::FromArgs;

pub const CALCIT_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CoreMetadataMode {
  #[default]
  Auto,
  None,
  Docs,
  Tests,
  Full,
}

impl std::str::FromStr for CoreMetadataMode {
  type Err = String;

  fn from_str(s: &str) -> Result<Self, Self::Err> {
    match s {
      "auto" => Ok(Self::Auto),
      "none" => Ok(Self::None),
      "docs" => Ok(Self::Docs),
      "tests" => Ok(Self::Tests),
      "full" => Ok(Self::Full),
      other => Err(format!(
        "invalid --core-metadata `{other}`; expected one of: auto, none, docs, tests, full"
      )),
    }
  }
}

#[derive(FromArgs, PartialEq, Debug, Clone)]
/// Top-level command.
pub struct ToplevelCalcit {
  #[argh(subcommand)]
  pub subcommand: Option<CalcitCommand>,
  /// enable watch mode for direct run mode (default behavior is run once)
  #[argh(switch, short = 'w')]
  pub watch: bool,
  /// check-only mode: validate without execution or codegen
  #[argh(switch)]
  pub check_only: bool,
  /// reuse a successful entry preprocessing result in check-only mode
  #[argh(switch)]
  pub incremental: bool,
  /// continue check-only validation across independent definitions
  #[argh(switch)]
  pub keep_going: bool,
  /// with --check-only, also check every definition in project namespaces (not only entry-reachable ones); implies --keep-going
  #[argh(switch)]
  pub all_defs: bool,
  /// with --check-only, check every definition in this public namespace for the active entry target; repeat for shared and target-specific namespaces
  #[argh(option)]
  pub ns: Vec<String>,
  /// with --check-only, enforce portable Static Core rules across Browser JS and WASI targets
  #[argh(switch, long = "static-core")]
  pub static_core: bool,
  /// enforce Typed Core IR lowering, Core Lint, and Typed IR evaluation for Native execution
  #[argh(switch, long = "strict-typed-ir")]
  pub strict_typed_ir: bool,
  /// with --check-only --ns, admit selected namespaces loaded from dependencies or calcit.core
  #[argh(switch)]
  pub deps: bool,
  /// with --check-only (--ns, --keep-going, or --all-defs), emit compact summary output without passed definition rows
  #[argh(switch, long = "summary-only")]
  pub summary_only: bool,
  /// with --check-only --summary-only and --all-defs or --keep-going, omit blocked rows while retaining counts and failures
  #[argh(switch, long = "failures-only")]
  pub failures_only: bool,
  /// with --check-only and --all-defs or --keep-going, report only root-cause failures and grouped diagnostics while suppressing downstream blocked/cascaded rows
  #[argh(switch, long = "root-cause-only")]
  pub root_cause_only: bool,
  /// with --check-only and --all-defs or --keep-going, attach compact call-site snippets and deduplicated caller/callee schemas to diagnostics
  #[argh(switch, long = "include-schemas")]
  pub include_schemas: bool,
  /// with --check-only, also statically preprocess and type-check definition-attached :tests blocks
  #[argh(switch, long = "include-tests")]
  pub include_tests: bool,
  /// check-only report format: human, edn, or json
  #[argh(option, default = "String::from(\"human\")")]
  pub format: String,
  /// disable stack trace for errors
  #[argh(switch)]
  pub disable_stack: bool,
  /// keep strict diagnostics but skip the default assertion-proof audit
  #[argh(switch)]
  pub no_proof_audit: bool,
  /// treat downgraded runtime predicate warnings (W_RUNTIME_TYPE_PREDICATE on `(:open :reflect|:decode)` boundaries) as blocking errors
  #[argh(switch, long = "deny-migration-warnings")]
  pub deny_migration_warnings: bool,
  /// print FFI dylib calls and callbacks for debugging native crashes
  #[argh(switch)]
  pub trace_ffi: bool,
  /// entry file path, defaults to "js-out/"
  #[argh(option, default = "String::from(\"js-out/\")")]
  pub emit_path: String,
  /// specify `init_fn` which is main function
  #[argh(option)]
  pub init_fn: Option<String>,
  /// specify `reload_fn` which is called after hot reload
  #[argh(option)]
  pub reload_fn: Option<String>,
  /// select an entry; defaults to "default"
  #[argh(option)]
  pub entry: Option<String>,
  #[argh(switch)]
  /// force reloading libs data during code reload
  pub reload_libs: bool,
  #[argh(option)]
  /// specify a path to watch assets changes
  pub watch_dir: Option<String>,
  /// input source file, defaults to "calcit.cirru"; retired compact.cirru inputs receive migration guidance
  #[argh(positional, default = "String::from(calcit_core::DEFAULT_SNAPSHOT_FILE)")]
  pub input: String,
  /// print version only
  #[argh(switch, short = 'v')]
  pub version: bool,
  /// suppress runtime startup and timing banners on stderr
  #[argh(switch, short = 'q')]
  pub quiet: bool,
  /// run a Snapshot file as a standalone script: implies --quiet and passes all arguments after <input> verbatim to `get-args`
  #[argh(switch)]
  pub script: bool,
  /// print progress details and timing while loading and compiling
  #[argh(switch)]
  pub verbose: bool,
  /// emit machine-readable macro expansion metrics to stderr on exit
  #[argh(switch)]
  pub macro_metrics: bool,
  /// emit machine-readable native async FFI metrics to stderr on exit
  #[argh(switch)]
  pub ffi_metrics: bool,
  /// maximum seconds for one JS/IR compilation (0 disables the limit)
  #[argh(option, default = "60")]
  pub timeout: u64,
  /// show full tips output in all commands
  #[argh(switch)]
  pub tips: bool,
  /// control tips verbosity: minimal (default), full, none
  #[argh(option)]
  pub tips_level: Option<String>,
  /// cursor feedback after mutating edit/tree commands: none, summary (default), focus
  #[argh(option, default = "String::from(\"summary\")")]
  pub cursor_after: String,
  /// embedded calcit.core metadata to load: auto (default), none, docs, tests, or full
  #[argh(option, long = "core-metadata", default = "CoreMetadataMode::Auto")]
  pub core_metadata: CoreMetadataMode,
}

#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand)]
pub enum CalcitCommand {
  /// emit JavaScript rather than interpreting
  EmitJs(EmitJsCommand),
  /// emit a browser or embedded WebAssembly core module
  EmitWasm(EmitWasmCommand),
  /// emit a WebAssembly command module for a WASI host
  EmitWasi(EmitWasiCommand),
  /// diagnostic: emit compiler IR as Cirru EDN to program-ir.cirru
  EmitIr(EmitIrCommand),
  /// evaluate snippet
  Eval(EvalCommand),
  /// discover and run definition-attached tests
  Test(TestCommand),
  /// preview or apply compiler-guided source migrations
  Fix(FixCommand),
  /// analyze code structure, type-debt views, and helpers (call-graph, program-diff, weak-types, check-examples, verify, typed-ir)
  Analyze(AnalyzeCommand),
  /// query project information (namespaces, definitions, configs)
  Query(QueryCommand),
  /// documentation tools for guidebook, installed module docs, and local markdown docs
  Docs(DocsCommand),
  /// Cirru syntax tools (parse, format)
  Cirru(CirruCommand),
  /// coarse-grained code editing (namespaces, definitions, metadata); for internal expression changes, use `tree` instead
  Edit(EditCommand),
  /// fine-grained tree operations (view and modify AST nodes within definitions)
  Tree(TreeCommand),
  /// maintain a persistent virtual cursor for tree navigation and editing
  Cursor(CursorCommand),
  /// manage project configuration (show, set, modules, add-module, rm-module)
  Config(ConfigCommand),
  /// inspect and export typed FFI interface contracts
  Ffi(FfiCommand),
  /// initialize a new standalone Calcit Snapshot script or project file
  Init(InitCommand),
}
