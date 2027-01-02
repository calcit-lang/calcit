//! Code structure analysis subcommands (`calcit analyze ...`).

use argh::FromArgs;

#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "analyze")]
/// analyze code structure, type-debt views, and helpers (call-graph, program-diff, api-diff, weak-types, check-examples, verify, typed-ir)
pub struct AnalyzeCommand {
  #[argh(subcommand)]
  pub subcommand: AnalyzeSubcommand,
}

#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand)]
pub enum AnalyzeSubcommand {
  /// analyze call graph structure from entry point; `--counts` counts calls, `--diff <ref>` compares against a Git ref, `--effects` builds the State/Transform/Effect graph
  CallGraph(CallGraphCommand),
  /// compare current snapshot (or one definition) against a Git ref with structured tree diff
  ProgramDiff(ProgramDiffCommand),
  /// classify public Snapshot contract changes into SemVer compatibility levels (breaking / additive / patch / none)
  ApiDiff(ApiDiffCommand),
  /// check examples in namespace
  CheckExamples(CheckExamplesCommand),
  /// locate weakly-typed hotspots, type coverage, dynamic method dispatch, or deprecated calls (select with --only)
  WeakTypes(WeakTypesCommand),
  /// run a declarative project verification profile
  Verify(VerifyCommand),
  /// inspect Typed Core IR static-core audit and Perceus RC / in-place reuse analysis
  TypedIr(TypedIrCommand),
}

/// inspect Typed Core IR static-core audit and Perceus RC / in-place reuse analysis
#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "typed-ir")]
pub struct TypedIrCommand {
  /// exact namespace to analyze (defaults to all project namespaces)
  #[argh(option)]
  pub ns: Option<String>,
  /// exact definition to inspect (`<def>` with `--ns`, or `<ns>/<def>`)
  #[argh(option)]
  pub def: Option<String>,
  /// include optimized JS codegen output and applied JS optimization summary for inspected definition(s)
  #[argh(switch, long = "emit-js")]
  pub emit_js: bool,
  /// exit non-zero if any static-core IR finding or Perceus verification error exists
  #[argh(switch)]
  pub strict: bool,
  /// emit aggregate counts and readiness metrics without per-definition details
  #[argh(switch, long = "summary-only")]
  pub summary_only: bool,
  /// output format: human (default), edn (primary structured data), or json (interoperability)
  #[argh(option, default = "String::from(\"human\")")]
  pub format: String,
}

/// run a declarative project verification profile
#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "verify")]
pub struct VerifyCommand {
  /// profile name from snapshot :verification.profiles
  #[argh(option)]
  pub profile: String,
  /// output format: human (default), edn (primary structured data), or json (interoperability)
  #[argh(option, default = "String::from(\"human\")")]
  pub format: String,
}

/// Options of the public-definition check that `--check-only --ns` runs.
#[derive(PartialEq, Debug, Clone)]
pub struct CheckPublicCommand {
  /// exact public namespaces to check, shared and target-specific
  pub ns: Vec<String>,
  /// output format: human, edn, or json
  pub format: String,
  /// allow selected namespaces loaded from dependencies or calcit.core
  pub deps: bool,
  /// emit aggregate counts without per-definition rows
  pub summary_only: bool,
  /// enforce portable Static Core rules without requiring an entry :target
  pub static_core: bool,
}

/// Options of the type-coverage view that `analyze weak-types --only coverage` runs.
#[derive(PartialEq, Debug, Clone)]
pub struct CheckTypesCommand {
  /// exact namespace to analyze
  pub ns: Option<String>,
  /// namespace prefix scope filter
  pub ns_prefix: Option<String>,
  /// coverage levels to include, comma-separated: none,partial,full
  pub only: Option<String>,
  /// output format: human, edn, or json
  pub format: String,
  /// include dependency/core namespaces
  pub deps: bool,
  /// emit aggregate counts without per-definition details
  pub summary_only: bool,
  /// reuse revision-keyed per-definition analysis from .calcit local state
  pub incremental: bool,
}

/// locate weakly-typed hotspots, type coverage, dynamic method dispatch, or deprecated calls
#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "weak-types")]
pub struct WeakTypesCommand {
  /// exact namespace to analyze
  #[argh(option)]
  pub ns: Option<String>,
  /// namespace prefix scope filter
  #[argh(option)]
  pub ns_prefix: Option<String>,
  /// match kinds to include, comma-separated: schema-dynamic,schema-open,unresolved-type-slot,code-dynamic,code-nil,unsafe-coerce,data-dynamic (opt-in, not in the default report); or exactly one view: coverage, dynamic-method, deprecated-call, option-nil-roundtrip, inferred-dynamic, legacy-migration
  #[argh(option)]
  pub only: Option<String>,
  /// with --only coverage, coverage levels to include, comma-separated: none,partial,full
  #[argh(option, long = "coverage-level")]
  pub coverage_level: Option<String>,
  /// intent classes to include, comma-separated: unresolved,intentional-js-ffi,js-ffi-non-host,intentional-macro-syntax,intentional-type-slot-dynamic,intentional-decode,intentional-open,explicit-unsafe,declared-unit
  #[argh(option)]
  pub intent: Option<String>,
  /// output format: human (default), edn, or json
  #[argh(option, default = "String::from(\"human\")")]
  pub format: String,
  /// include dependency/core namespaces
  #[argh(switch)]
  pub deps: bool,
  /// include review-only JS FFI boundary evidence and migration candidates
  #[argh(switch, long = "ffi-evidence")]
  pub ffi_evidence: bool,
  /// include review-only schema, map-shape, and dispatch candidates
  #[argh(switch, long = "schema-evidence")]
  pub schema_evidence: bool,
  /// emit aggregate counts without per-definition details
  #[argh(switch, long = "summary-only")]
  pub summary_only: bool,
  /// reuse revision-keyed per-definition analysis from .calcit local state
  #[argh(switch)]
  pub incremental: bool,
}

/// options of `analyze weak-types --only dynamic-method`, normalized from `WeakTypesCommand`
#[derive(PartialEq, Debug, Clone)]
pub struct DynamicMethodsCommand {
  /// output format: human (default), edn, or json
  pub format: String,
  /// include dependency namespaces
  pub deps: bool,
  /// emit aggregate counts without individual findings
  pub summary_only: bool,
  /// reuse entry preprocessing findings when its dependency closure is unchanged
  pub incremental: bool,
}

/// options of `analyze weak-types --only deprecated-call`, normalized from `WeakTypesCommand`
#[derive(PartialEq, Debug, Clone)]
pub struct DeprecatedCommand {
  /// exact namespace to analyze
  pub ns: Option<String>,
  /// namespace prefix scope filter
  pub ns_prefix: Option<String>,
  /// output format: human (default), edn, or json
  pub format: String,
  /// include dependency/core namespaces
  pub deps: bool,
  /// emit aggregate counts without per-definition details
  pub summary_only: bool,
}

/// check examples in namespace
#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "check-examples")]
pub struct CheckExamplesCommand {
  /// target namespace to check examples
  #[argh(option)]
  pub ns: String,
  /// check only one definition in the namespace
  #[argh(option, long = "def")]
  pub definition: Option<String>,
  /// run examples through JavaScript codegen and Node.js
  #[argh(switch)]
  pub js: bool,
}

/// analyze call tree structure from entry point; `--counts` counts call occurrences, `--diff <ref>` compares against a Git ref, `--effects` builds the State/Transform/Effect graph
#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "call-graph")]
pub struct CallGraphCommand {
  /// directly specify root definition to analyze (format: ns/def). If omitted, uses init-fn from config
  #[argh(option)]
  pub root: Option<String>,
  /// only show definitions whose namespace starts with this prefix
  #[argh(option)]
  pub ns_prefix: Option<String>,
  /// include core/library calls in the output
  #[argh(switch)]
  pub include_core: bool,
  /// maximum depth to traverse (default: 0 = unlimited, or 2 with --effects)
  #[argh(option)]
  pub max_depth: Option<usize>,
  /// show definitions unreachable from the selected entry (may include external entry points)
  #[argh(switch)]
  pub show_unused: bool,
  /// output format: human (default, LLM-friendly; legacy aliases text, tree), edn, or json; `--diff` supports human only
  #[argh(option, default = "String::from(\"text\")")]
  pub format: String,
  /// count call occurrences per definition instead of printing the tree
  #[argh(switch)]
  pub counts: bool,
  /// with --counts, sort by "count" (default, descending) or "name"
  #[argh(option)]
  pub sort: Option<String>,
  /// compare the call graph against a Git ref (e.g. HEAD~1, main, or a commit SHA) and annotate code changes
  #[argh(option)]
  pub diff: Option<String>,
  /// decompose entry into a State / Transform / Effect dependency graph instead of a plain call tree
  #[argh(switch)]
  pub effects: bool,
  /// with --effects, transform compression level: summary (default), full, or minimal
  #[argh(option)]
  pub detail: Option<String>,
  /// with --effects, enable ANSI colors in tree output (default: true; pass false to disable)
  #[argh(option)]
  pub color: Option<bool>,
}

/// options of `analyze call-graph --effects`, normalized from `CallGraphCommand`
#[derive(PartialEq, Debug, Clone)]
pub struct EffectsGraphCommand {
  /// directly specify root definition to analyze (format: ns/def). If omitted, uses init-fn from config
  pub root: Option<String>,
  /// only show definitions whose namespace starts with this prefix
  pub ns_prefix: Option<String>,
  /// include core/library calls in the output
  pub include_core: bool,
  /// maximum depth to traverse (0 = unlimited, 2 = default)
  pub max_depth: usize,
  /// output format: human (default, State / Transform / Effect tree; legacy alias tree), edn, or json
  pub format: String,
  /// transform compression level: summary, full, or minimal
  pub detail: String,
  /// enable ANSI colors in tree output (default: true; pass false to disable)
  pub color: bool,
}

/// options of `analyze call-graph --diff <ref>`, normalized from `CallGraphCommand`
#[derive(PartialEq, Debug, Clone)]
pub struct CallGraphDiffCommand {
  /// git reference to compare against, e.g. HEAD~1, main, v0.1.0, or a commit SHA
  pub git_ref: String,
  /// directly specify root definition to analyze (format: ns/def). If omitted, uses current config init-fn
  pub root: Option<String>,
  /// only show definitions whose namespace starts with this prefix
  pub ns_prefix: Option<String>,
  /// include core/library calls in the output
  pub include_core: bool,
  /// maximum depth to traverse (0 = unlimited)
  pub max_depth: usize,
}

/// options of `analyze call-graph --counts`, normalized from `CallGraphCommand`
#[derive(PartialEq, Debug, Clone)]
pub struct CountCallsCommand {
  /// directly specify root definition to analyze (format: ns/def). If omitted, uses init-fn from config
  pub root: Option<String>,
  /// only show definitions whose namespace starts with this prefix
  pub ns_prefix: Option<String>,
  /// include core/library calls in the count
  pub include_core: bool,
  /// output format: human (default; legacy alias text), edn, or json
  pub format: String,
  /// sort by: "count" (default, descending) or "name"
  pub sort: String,
}

/// compare current snapshot (or one definition) against a Git ref with structured tree diff;
/// use --base to diff two arbitrary refs from git history
#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "program-diff")]
pub struct ProgramDiffCommand {
  /// git reference to compare against, e.g. HEAD~1, main, v0.1.0, or a commit SHA
  #[argh(positional)]
  pub git_ref: String,
  /// base git reference for two-ref diff (compare base vs positional ref, both from git history).
  /// When omitted, compares working tree against the positional ref.
  #[argh(option)]
  pub base: Option<String>,
  /// narrow diff to a single definition in format ns/def
  #[argh(option)]
  pub def: Option<String>,
  /// output format: human (default), edn (primary structured data), or json (interoperability)
  #[argh(option, default = "String::from(\"human\")")]
  pub format: String,
  /// exit with an error after printing when any definition schema widens a slot (whole Snapshot only; rejected with --def)
  #[argh(switch)]
  pub fail_on_widening: bool,
}

/// classify public Snapshot contract changes into SemVer compatibility levels (breaking / additive / patch / none)
#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "api-diff")]
pub struct ApiDiffCommand {
  /// base (old) Snapshot file path to compare from
  #[argh(positional)]
  pub base_snapshot: String,
  /// target (new) Snapshot file path to compare to (defaults to the main Snapshot input)
  #[argh(positional)]
  pub target_snapshot: Option<String>,
  /// output format: human (default), edn (primary structured data), or json (interoperability)
  #[argh(option, default = "String::from(\"human\")")]
  pub format: String,
}
