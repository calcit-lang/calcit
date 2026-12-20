//! Documentation, Cirru syntax, and remote library subcommands (`calcit docs ...`, `calcit cirru ...`).

use argh::FromArgs;

#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "docs")]
/// documentation tools for calcit guidebook and installed module docs
pub struct DocsCommand {
  #[argh(subcommand)]
  pub subcommand: DocsSubcommand,
}

#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand)]
pub enum DocsSubcommand {
  /// list available doc scopes (calcit and installed modules)
  Scopes(DocsScopesCommand),
  /// browse remote library registry and read remote library docs
  RemoteLibs(DocsRemoteLibsCommand),
  /// search calcit guidebook or installed module docs by keyword
  Search(DocsSearchCommand),
  /// look up a concise quick-fix card for a diagnostic code
  Error(DocsErrorCommand),
  /// list available files in calcit guidebook or one installed module
  List(DocsListCommand),
  /// list markdown section headings in one file
  Sections(DocsSectionsCommand),
  /// read markdown content from calcit guidebook or one installed module
  Read(DocsReadCommand),
  /// read the embedded Agents guide or compact mutation contract
  Agents(DocsAgentsCommand),
  /// check ```cirru code blocks in a markdown file via eval
  CheckMd(DocsCheckMdCommand),
  /// format fenced ```cirru code blocks in a markdown file
  FormatMd(DocsFormatMdCommand),
}

#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "scopes")]
/// list available doc scopes (calcit and installed modules)
pub struct DocsScopesCommand {}

#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "remote-libs")]
/// browse remote library registry and read remote library docs
pub struct DocsRemoteLibsCommand {
  #[argh(subcommand)]
  pub subcommand: Option<LibsSubcommand>,
}

#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "search")]
/// search calcit guidebook by default, or switch to one installed module with --module
pub struct DocsSearchCommand {
  /// keyword to search
  #[argh(positional)]
  pub keyword: String,
  /// number of context lines to show before and after match (default: 5)
  #[argh(option, default = "5")]
  pub context: usize,
  /// filter by filename (optional)
  #[argh(option)]
  pub filename: Option<String>,
  /// search docs for a specific installed module (e.g. respo.calcit)
  #[argh(option)]
  pub module: Option<String>,
  /// search across the bundled calcit guidebook and all installed module docs
  #[argh(switch, long = "all")]
  pub all: bool,
  /// show only document title and summary (no content snippets)
  #[argh(switch, long = "summary")]
  pub summary: bool,
  /// output format: human (default), edn, or json
  #[argh(option, default = "String::from(\"human\")")]
  pub format: String,
}

#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "error")]
/// look up a concise quick-fix card for a diagnostic code
pub struct DocsErrorCommand {
  /// diagnostic code to look up (e.g. E_CALL_ARGUMENT_UNPROVEN); omit when using --list
  #[argh(positional)]
  pub code: Option<String>,
  /// list all diagnostic codes (optionally filtered by --category)
  #[argh(switch, long = "list")]
  pub list: bool,
  /// filter --list output by category (type, boundary, effect, syntax, backend, cli)
  #[argh(option)]
  pub category: Option<String>,
  /// output format: human (default), edn, or json
  #[argh(option, default = "String::from(\"human\")")]
  pub format: String,
}

#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "list")]
/// list available files in calcit guidebook or one installed module
pub struct DocsListCommand {
  /// limit listing to one installed module (e.g. respo.calcit)
  #[argh(option)]
  pub module: Option<String>,
}

#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "sections")]
/// list markdown section headings in one file
pub struct DocsSectionsCommand {
  /// filename to inspect (e.g., "intro.md")
  #[argh(positional)]
  pub filename: String,
  /// read docs from a specific installed module (e.g. respo.calcit)
  #[argh(option)]
  pub module: Option<String>,
  /// show line numbers in section titles
  #[argh(switch)]
  pub with_lines: bool,
}

#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "read")]
/// read markdown content from calcit guidebook by default, or from one installed module with --module
pub struct DocsReadCommand {
  /// filename to read (e.g., "syntax.md")
  #[argh(positional)]
  pub filename: String,
  /// optional section heading keyword(s) for fuzzy match, can pass multiple; omit to read full file
  #[argh(positional)]
  pub headings: Vec<String>,
  /// do not include nested subheadings when showing matched parent heading content
  #[argh(switch)]
  pub no_subheadings: bool,
  /// show full file content directly
  #[argh(switch)]
  pub full: bool,
  /// show line numbers in heading list and section titles
  #[argh(switch)]
  pub with_lines: bool,
  /// read docs from a specific installed module (e.g. respo.calcit)
  #[argh(option)]
  pub module: Option<String>,
  /// read a line range that skips this many lines (default 0 when --lines is given)
  #[argh(option)]
  pub start: Option<usize>,
  /// number of lines in a line range (default 80 when --start is given)
  #[argh(option)]
  pub lines: Option<usize>,
}

#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "agents")]
/// read the embedded Agents guide, compact mutation contract, or refreshed remote guide
pub struct DocsAgentsCommand {
  /// heading keyword(s) for fuzzy match, can pass multiple; if omitted, list all markdown headings
  #[argh(positional)]
  pub headings: Vec<String>,
  /// do not include nested subheadings when showing matched parent heading content
  #[argh(switch)]
  pub no_subheadings: bool,
  /// show full file content directly
  #[argh(switch)]
  pub full: bool,
  /// show the compact versioned mutation contract
  #[argh(switch)]
  pub contract: bool,
  /// show line numbers in heading list and section titles
  #[argh(switch)]
  pub with_lines: bool,
  /// force refresh from remote and ignore cache age
  #[argh(switch)]
  pub refresh: bool,
}

#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "check-md")]
/// check ```cirru code blocks in a markdown file via eval
pub struct DocsCheckMdCommand {
  /// path to the markdown file to check
  #[argh(positional)]
  pub file: String,
  /// snapshot .cirru file for eval context (default: calcit.cirru)
  #[argh(option, default = "String::from(\"calcit.cirru\")")]
  pub snapshot: String,
  /// retired spelling for --snapshot; --entry selects a named entry elsewhere
  #[argh(option, long = "entry")]
  pub legacy_entry: Option<String>,
  /// extra dependency module path for eval context, can be provided multiple times; defaults to modules from entries.default.modules; paths ending with '/' resolve calcit.cirru and reject retired compact.cirru modules
  #[argh(option)]
  pub dep: Vec<String>,
  /// suppress successful block logs; still prints failures and summary on error
  #[argh(switch)]
  pub quiet: bool,
  /// only display failed blocks and summary; implies --quiet
  #[argh(switch, long = "failures-only")]
  pub failures_only: bool,
}

#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "format-md")]
/// format fenced ```cirru code blocks in a markdown file
pub struct DocsFormatMdCommand {
  /// path to the markdown file to format
  #[argh(positional)]
  pub file: String,
  /// report non-canonical blocks without writing the file
  #[argh(switch)]
  pub check: bool,
}

// ═══════════════════════════════════════════════════════════════════════════════
// Cirru subcommand - syntax tools
// ═══════════════════════════════════════════════════════════════════════════════

#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "cirru")]
/// Cirru syntax tools (parse, format, edn)
pub struct CirruCommand {
  #[argh(subcommand)]
  pub subcommand: CirruSubcommand,
}

#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand)]
pub enum CirruSubcommand {
  /// parse Cirru code to JSON
  Parse(CirruParseCommand),
  /// format JSON to Cirru code
  Format(CirruFormatCommand),
  /// parse Cirru EDN to JSON
  ParseEdn(CirruParseEdnCommand),
}

#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "parse")]
/// parse Cirru code to JSON
pub struct CirruParseCommand {
  /// cirru code to parse
  #[argh(positional)]
  pub code: String,
  /// parse input as a single-line Cirru expression (one-liner parser, default is multi-line)
  #[argh(switch, short = 'e', long = "expr-one")]
  pub expr_one_liner: bool,
  /// perform basic syntax validation after parsing (checks keywords, strings, numbers)
  #[argh(switch, long = "validate")]
  pub validate: bool,
}

#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "format")]
/// format JSON to Cirru code
pub struct CirruFormatCommand {
  /// JSON data to format (as string)
  #[argh(positional)]
  pub json: String,
}

#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "parse-edn")]
/// parse Cirru EDN to JSON
pub struct CirruParseEdnCommand {
  /// cirru EDN to parse; use --file - to read stdin
  #[argh(positional)]
  pub edn: Option<String>,
  /// read cirru EDN from a file; use - to read stdin
  #[argh(option)]
  pub file: Option<String>,
}

// ═══════════════════════════════════════════════════════════════════════════════
// Remote library subcommands
// ═══════════════════════════════════════════════════════════════════════════════

#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand)]
pub enum LibsSubcommand {
  /// show README of a library
  Readme(LibsReadmeCommand),
  /// search libraries by keyword
  Search(LibsSearchCommand),
  /// scan markdown files in a module directory
  ScanMd(LibsScanMdCommand),
}

#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "readme")]
/// show README of a library from local ~/.config/calcit/modules or GitHub
pub struct LibsReadmeCommand {
  /// package name to look up
  #[argh(positional)]
  pub package: String,
  /// heading keyword(s) for fuzzy match, can pass multiple; if omitted, list markdown headings
  #[argh(positional)]
  pub headings: Vec<String>,
  /// optional file path relative to package directory (e.g., "Skills.md")
  #[argh(option)]
  pub file: Option<String>,
  /// do not include nested subheadings when showing matched parent heading content
  #[argh(switch)]
  pub no_subheadings: bool,
  /// show full file content directly
  #[argh(switch)]
  pub full: bool,
  /// show line numbers in heading list and section titles
  #[argh(switch)]
  pub with_lines: bool,
}

#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "search")]
/// search libraries by keyword in name or description
pub struct LibsSearchCommand {
  /// keyword to search
  #[argh(positional)]
  pub keyword: String,
}

#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "scan-md")]
/// scan markdown files in a module directory
pub struct LibsScanMdCommand {
  /// module name to scan
  #[argh(positional, default = "String::new()")]
  pub module: String,
}
