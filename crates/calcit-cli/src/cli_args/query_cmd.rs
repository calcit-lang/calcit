//! Project information query subcommands (`calcit query ...`).

use argh::FromArgs;

#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "query")]
/// query project and builtin information (namespaces, definitions, configs)
pub struct QueryCommand {
  #[argh(subcommand)]
  pub subcommand: QuerySubcommand,
}

#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand)]
pub enum QuerySubcommand {
  /// list namespaces (or show ns details if namespace provided)
  Ns(QueryNsCommand),
  /// list definitions in a namespace
  Defs(QueryDefsCommand),
  /// read project configs
  Config(QueryConfigCommand),
  /// read .calcit/error.cirru file
  Error(QueryErrorCommand),
  /// read a definition's full code, summary (`--summary`), or examples/tests (`--only`)
  Def(QueryDefCommand),
  /// find symbol across namespaces
  Find(QueryFindCommand),
  /// find usages of a definition
  Usages(QueryUsagesCommand),
  /// search for leaf nodes (strings) in definition
  Search(QuerySearchCommand),
  /// search for structural expressions (Cirru expr or JSON array) in definition
  SearchExpr(QuerySearchExprCommand),
  /// read a definition's schema (type information)
  Schema(QuerySchemaCommand),
  /// inspect a type and its statically available methods
  Type(QueryTypeCommand),
  /// inspect the inferred and expected type at one Snapshot expression path
  TypeAt(QueryTypeAtCommand),
  /// gather bounded semantic context for one definition
  Context(QueryContextCommand),
  /// find project-wide semantic references to a definition, type, field, variant, or trait method
  Refs(QueryRefsCommand),
}

#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "schema")]
/// read one or more definitions' schemas (type information)
pub struct QuerySchemaCommand {
  /// target in format "namespace/definition"
  #[argh(positional)]
  pub target: String,
  /// additional targets in format "namespace/definition"
  #[argh(positional)]
  pub extra_targets: Vec<String>,
  /// output format: Markdown-compatible human (default), edn, or json
  #[argh(option, default = "String::from(\"human\")")]
  pub format: String,
}

impl QuerySchemaCommand {
  pub fn targets(&self) -> Vec<&str> {
    std::iter::once(self.target.as_str())
      .chain(self.extra_targets.iter().map(String::as_str))
      .collect()
  }
}

#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "type")]
/// inspect a type, its traits/shape, or a trait's implementors and methods
pub struct QueryTypeCommand {
  /// type annotation (e.g. Number, "List Number"), core trait (e.g. Countable), or namespace/definition (e.g. calcit.core/Countable)
  #[argh(positional)]
  pub target: String,
  /// output format: Markdown-compatible human (default), edn, or json
  #[argh(option, default = "String::from(\"human\")")]
  pub format: String,
  /// omit empty fields and verbose detail strings; print a compact table in human output
  #[argh(switch)]
  pub compact: bool,
  /// case-insensitive substring filter on method names (e.g. map)
  #[argh(option)]
  pub filter: Option<String>,
}

#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "type-at")]
/// inspect static type evidence for one or more Snapshot paths, or all bindings of a definition, without running the program
pub struct QueryTypeAtCommand {
  /// target in format "namespace/definition"
  #[argh(positional)]
  pub target: String,
  /// optional named test attached to the definition
  #[argh(option, long = "test")]
  pub test: Option<String>,
  /// snapshot path, e.g. "code@3.2", "@3.2", "3.2", or "test:<name>@3.2" (repeatable; omit when using --all-bindings)
  #[argh(option)]
  pub path: Vec<String>,
  /// infer a compact table of all parameter, let, narrowed branch, and return types for the definition
  #[argh(switch, long = "all-bindings")]
  pub all_bindings: bool,
  /// output format: Markdown-compatible human (default), edn, or json
  #[argh(option, default = "String::from(\"human\")")]
  pub format: String,
}

#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "context")]
/// gather bounded Snapshot metadata, static analysis, dependencies, and usages for one definition
pub struct QueryContextCommand {
  /// target in format "namespace/definition"
  #[argh(positional)]
  pub target: String,
  /// approximate character budget for variable-size content
  #[argh(option, default = "6000")]
  pub budget: usize,
  /// output format: Markdown-compatible human (default), edn, or json
  #[argh(option, default = "String::from(\"human\")")]
  pub format: String,
  /// include references from dependency and core namespaces
  #[argh(switch)]
  pub deps: bool,
  /// maximum number of direct dependencies to include
  #[argh(option, default = "12")]
  pub dependency_limit: usize,
  /// maximum number of usages to include
  #[argh(option, default = "8")]
  pub usage_limit: usize,
  /// maximum number of examples to include
  #[argh(option, default = "3")]
  pub example_limit: usize,
  /// maximum number of definition-attached tests to include
  #[argh(option, default = "3")]
  pub test_limit: usize,
  /// also list core macro/syntax dependencies and the generic Fn methods shared by every function
  #[argh(switch)]
  pub include_core: bool,
}

#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "refs")]
/// find project-wide semantic references to a definition, nominal type, struct field, enum variant, or trait method
pub struct QueryRefsCommand {
  /// target: "ns/def", "ns/Type:field", "ns/Enum:variant", "ns/Trait:.method", or uniquely resolved bare name
  #[argh(positional)]
  pub target: String,
  /// struct field name (e.g. "email" or ":email"), alternative to "ns/Type:field"
  #[argh(option)]
  pub field: Option<String>,
  /// enum variant tag (e.g. "submit" or ":submit"), alternative to "ns/Enum:variant"
  #[argh(option)]
  pub variant: Option<String>,
  /// trait method name (e.g. ".render" or "render"), alternative to "ns/Trait:.method"
  #[argh(option)]
  pub method: Option<String>,
  /// restrict references to a specific namespace
  #[argh(option)]
  pub ns: Option<String>,
  /// maximum number of reference items to return (0 = unlimited)
  #[argh(option, default = "0")]
  pub limit: usize,
  /// show definition-level summary counts without individual reference items
  #[argh(switch, long = "summary-only")]
  pub summary_only: bool,
  /// include references from dependency and core namespaces
  #[argh(switch)]
  pub deps: bool,
  /// follow reverse references transitively to report multi-hop callers, affected entries, and attached tests
  #[argh(switch)]
  pub transitive: bool,
  /// maximum hop depth when using --transitive (1 = direct references only; omit for unlimited)
  #[argh(option, long = "max-depth")]
  pub max_depth: Option<usize>,
  /// output format: Markdown-compatible human (default), edn, or json
  #[argh(option, default = "String::from(\"human\")")]
  pub format: String,
}

#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "ns")]
/// list namespaces, or show ns details if namespace provided
pub struct QueryNsCommand {
  /// namespace to show details (optional, lists all if omitted)
  #[argh(positional)]
  pub namespace: Option<String>,
  /// include dependency and core namespaces
  #[argh(switch)]
  pub deps: bool,
  /// output format: Markdown-compatible human (default), edn, json, or cirru (the namespace's `%{} 'FileEntry` data as stored in the Snapshot, accepted by `edit ns`; generated namespaces such as `<package>.$meta` are not stored and are rejected)
  #[argh(option, default = "String::from(\"human\")")]
  pub format: String,
}

#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "defs")]
/// list definitions in a namespace
pub struct QueryDefsCommand {
  /// namespace to query
  #[argh(positional)]
  pub namespace: String,
  /// filter definitions that contain this tag (e.g. macro or :macro)
  #[argh(option)]
  pub tag: Option<String>,
  /// show each definition's signature (schema, or its declaration head when untyped) instead of a [schema] marker
  #[argh(switch)]
  pub signatures: bool,
  /// output format: Markdown-compatible human (default), edn, or json
  #[argh(option, default = "String::from(\"human\")")]
  pub format: String,
}

#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "config")]
/// read project configs (init_fn, reload_fn, version)
pub struct QueryConfigCommand {
  /// output format: Markdown-compatible human (default), edn, or json
  #[argh(option, default = "String::from(\"human\")")]
  pub format: String,
}

#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "error")]
/// read .calcit/error.cirru file for error stack traces
pub struct QueryErrorCommand {}

#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "def")]
/// read one or more definitions' full code, summary (`--summary`), examples/tests (`--only`), or builtin metadata
pub struct QueryDefCommand {
  /// target in format "namespace/definition"
  #[argh(positional)]
  pub target: String,
  /// additional targets in format "namespace/definition"
  #[argh(positional)]
  pub extra_targets: Vec<String>,
  /// output format: Markdown-compatible human (default), edn, json, or cirru (`quote $ <definition>` for `edit def --overwrite`, or with `--only examples` one `quote $ <example>` per example without JSON AST for `edit meta --examples`)
  #[argh(option, default = "String::from(\"human\")")]
  pub format: String,
  /// show compact signature/doc/schema/cases/counts preview without full body
  #[argh(switch)]
  pub summary: bool,
  /// show only one section of the definition: examples or tests
  #[argh(option)]
  pub only: Option<String>,
  /// preferred nodes per display fragment when large expressions are chunked
  #[argh(option, default = "56")]
  pub chunk_target_nodes: usize,
  /// stop recursive chunk splitting once fragments fall below this node count
  #[argh(option, default = "68")]
  pub chunk_max_nodes: usize,
  /// only enable chunked display when total expression nodes reach this threshold
  #[argh(option, default = "88")]
  pub chunk_trigger_nodes: usize,
  /// only enable chunked display when the formatted definition reaches this many bytes
  #[argh(option, default = "2048")]
  pub chunk_trigger_bytes: usize,
  /// non-chunked Markdown output; use --format cirru for source that can be written back
  #[argh(switch)]
  pub raw: bool,
  /// include macro-expanded Cirru code alongside the raw definition source
  #[argh(switch)]
  pub expanded: bool,
}

impl QueryDefCommand {
  pub fn targets(&self) -> Vec<&str> {
    std::iter::once(self.target.as_str())
      .chain(self.extra_targets.iter().map(String::as_str))
      .collect()
  }
}

#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "find")]
/// find symbol across namespaces (fuzzy match by default; use --exact for precise match)
pub struct QueryFindCommand {
  /// symbol name or pattern to search for (fuzzy match by default)
  #[argh(positional)]
  pub symbol: String,
  /// include dependency namespaces in search
  #[argh(switch)]
  pub deps: bool,
  /// exact match: only match definitions with this exact name
  #[argh(switch)]
  pub exact: bool,
  /// maximum number of results (default 20)
  #[argh(option, default = "20")]
  pub limit: usize,
  /// start index for detailed display window (3 detailed items)
  #[argh(option, long = "detail-offset", default = "0")]
  pub detail_offset: usize,
}

#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "usages")]
/// find usages of a definition across the project
pub struct QueryUsagesCommand {
  /// target in format "namespace/definition"
  #[argh(positional)]
  pub target: String,
  /// include dependency namespaces in search
  #[argh(switch)]
  pub deps: bool,
  /// start index for detailed display window (3 detailed items)
  #[argh(option, long = "detail-offset", default = "0")]
  pub detail_offset: usize,
}

#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "search")]
/// search for leaf nodes across selected sources or a specific namespace/definition (fuzzy match by default)
pub struct QuerySearchCommand {
  /// string pattern to search for in leaf nodes
  #[argh(positional)]
  pub pattern: String,
  /// filter search to specific namespace or namespace/definition (optional)
  #[argh(option, long = "filter")]
  pub filter: Option<String>,
  /// alias for --filter: filter search to specific namespace or namespace/definition (optional)
  #[argh(option, long = "ns")]
  pub ns: Option<String>,
  /// search inside the named definition-attached `:tests` entry instead of main definition code
  #[argh(option, long = "test")]
  pub test: Option<String>,
  /// exact match: only match nodes equal to the pattern (default is contains-match)
  #[argh(switch)]
  pub exact: bool,
  /// regex match: treat pattern as a regular expression for leaf node matching
  #[argh(switch, long = "regex")]
  pub regex: bool,
  /// maximum search depth (0 = unlimited)
  #[argh(option, default = "0")]
  pub max_depth: usize,
  /// start search from specific path (dot-separated indices preferred, e.g. "@2.1.0")
  #[argh(option, long = "start-path")]
  pub start_path: Option<String>,
  /// include modules configured for a specific entry in `entries`
  #[argh(option, long = "entry")]
  pub entry: Option<String>,
  /// source scope: project, core, deps, or all (default)
  #[argh(option, default = "String::from(\"all\")")]
  pub source: String,
  /// start index for detailed display window (3 detailed items)
  #[argh(option, long = "detail-offset", default = "0")]
  pub detail_offset: usize,
  /// also print parent path for each match (strip trailing index for editable node)
  #[argh(switch, long = "parent-path")]
  pub parent_path: bool,
  /// show definition-level match counts without individual matches
  #[argh(switch, long = "summary-only")]
  pub summary_only: bool,
  /// output format: Markdown-compatible human (default), edn, or json
  #[argh(option, default = "String::from(\"human\")")]
  pub format: String,
  /// set the persistent cursor to this zero-based global match index
  #[argh(option, long = "set-cursor")]
  pub set_cursor: Option<usize>,
}

impl QuerySearchCommand {
  pub fn effective_filter(&self) -> Result<Option<&str>, String> {
    match (self.filter.as_deref(), self.ns.as_deref()) {
      (Some(_), Some(_)) => Err("Pass either `--filter` or `--ns` (alias for `--filter`), not both.".to_owned()),
      (Some(filter), None) | (None, Some(filter)) => Ok(Some(filter)),
      (None, None) => Ok(None),
    }
  }
}

#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "search-expr")]
/// search for structural expressions (Cirru expr or JSON array) across project or in specific namespace/definition (fuzzy match by default)
pub struct QuerySearchExprCommand {
  /// pattern to search for (Cirru one-liner or JSON array with --json)
  #[argh(positional)]
  pub pattern: String,
  /// filter search to specific namespace or namespace/definition (optional)
  #[argh(option, long = "filter")]
  pub filter: Option<String>,
  /// alias for --filter: filter search to specific namespace or namespace/definition (optional)
  #[argh(option, long = "ns")]
  pub ns: Option<String>,
  /// search inside the named definition-attached `:tests` entry instead of main definition code
  #[argh(option, long = "test")]
  pub test: Option<String>,
  /// exact match: only match structurally identical expressions (default is prefix/contains match)
  #[argh(switch)]
  pub exact: bool,
  /// maximum search depth (0 = unlimited)
  #[argh(option, default = "0")]
  pub max_depth: usize,
  /// start search from a concrete path or the active cursor
  #[argh(option, long = "start-path")]
  pub start_path: Option<String>,
  /// treat pattern as JSON array instead of Cirru expr
  #[argh(switch)]
  pub json: bool,
  /// include modules configured for a specific entry in `entries`
  #[argh(option, long = "entry")]
  pub entry: Option<String>,
  /// start index for detailed display window (3 detailed items)
  #[argh(option, long = "detail-offset", default = "0")]
  pub detail_offset: usize,
  /// show definition-level match counts without individual matches
  #[argh(switch, long = "summary-only")]
  pub summary_only: bool,
  /// output format: Markdown-compatible human (default), edn, or json
  #[argh(option, default = "String::from(\"human\")")]
  pub format: String,
  /// set the persistent cursor to this zero-based global match index
  #[argh(option, long = "set-cursor")]
  pub set_cursor: Option<usize>,
}

impl QuerySearchExprCommand {
  pub fn effective_filter(&self) -> Result<Option<&str>, String> {
    match (self.filter.as_deref(), self.ns.as_deref()) {
      (Some(_), Some(_)) => Err("Pass either `--filter` or `--ns` (alias for `--filter`), not both.".to_owned()),
      (Some(filter), None) | (None, Some(filter)) => Ok(Some(filter)),
      (None, None) => Ok(None),
    }
  }
}
