//! Fine-grained AST tree editing and virtual cursor subcommands (`calcit tree ...`, `calcit cursor ...`).

use argh::FromArgs;

use super::SyntaxInputFormat;

#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "tree")]
/// fine-grained code tree operations (view and modify AST nodes)
pub struct TreeCommand {
  #[argh(subcommand)]
  pub subcommand: TreeSubcommand,
}

#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand)]
pub enum TreeSubcommand {
  Show(TreeShowCommand),
  Replace(TreeReplaceCommand),
  ReplaceLeaf(TreeReplaceLeafCommand),
  Delete(TreeDeleteCommand),
  Insert(TreeInsertCommand),
  Swap(TreeSwapCommand),
  Unwrap(TreeUnwrapCommand),
  Raise(TreeRaiseCommand),
  Wrap(TreeWrapCommand),
  SearchReplace(TreeSearchReplaceCommand),
  Rewrite(TreeStructuralCommand),
}

/// view tree node at specific path
#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "show")]
pub struct TreeShowCommand {
  /// target in format "namespace/definition"
  #[argh(positional)]
  pub target: String,
  /// optional named test attached to the definition (edit/show that test's AST instead of the definition code)
  #[argh(option, long = "test")]
  pub test: Option<String>,
  /// path to the node (dot-separated preferred; e.g. "@2.1.0"); omit to show from root
  #[argh(option)]
  pub path: Option<String>,
  /// max depth for result preview (0 = unlimited, default 2)
  #[argh(option, default = "2")]
  pub depth: usize,
  /// output format: Markdown-compatible human (default), edn, or json (the selected node as a JSON AST document)
  #[argh(option, default = "String::from(\"human\")")]
  pub format: String,
  /// preferred nodes per display fragment when large expressions are chunked
  #[argh(option, default = "56")]
  pub chunk_target_nodes: usize,
  /// stop recursive chunk splitting once fragments fall below this node count
  #[argh(option, default = "68")]
  pub chunk_max_nodes: usize,
  /// only enable chunked display when total expression nodes reach this threshold
  #[argh(option, default = "88")]
  pub chunk_trigger_nodes: usize,
  /// nested chunk layers to expand beyond ROOT (default 1 shows ROOT + direct chunks only)
  #[argh(option, default = "1")]
  pub chunk_expand_depth: usize,
  /// force raw subtree display without chunking
  #[argh(switch)]
  pub raw: bool,
  /// annotate each nested list with its path index
  #[argh(switch)]
  pub path_annotations: bool,
  /// expand macros in the selected node and show both source and expanded Cirru trees
  #[argh(switch)]
  pub expanded: bool,
}

/// rewrite node using references; requires `--with name=path` (use `replace` if no references)
#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "rewrite")]
pub struct TreeStructuralCommand {
  /// target in format "namespace/definition"
  #[argh(positional)]
  pub target: String,
  /// optional named test attached to the definition
  #[argh(option, long = "test")]
  pub test: Option<String>,
  /// path to the node (dot-separated coordinates, e.g. "@2.1.0")
  #[argh(option)]
  pub path: String,
  /// read syntax_tree from file; select its transport with --input-format
  #[argh(option)]
  pub file: Option<String>,
  /// syntax_tree as inline text; select its transport with --input-format
  #[argh(option, long = "code")]
  pub code: Option<String>,
  /// syntax-node transport format: cirru, json-ast, or compatibility mode auto
  #[argh(option, long = "input-format", default = "SyntaxInputFormat::Auto")]
  pub input_format: SyntaxInputFormat,
  /// bind placeholder to original-node path: `--with self=.` , `--with rhs=2`
  #[argh(option, long = "with")]
  pub with: Vec<String>,
  /// max depth for result preview (0 = unlimited, default 2)
  #[argh(option, default = "2")]
  pub depth: usize,
  /// verify the mutated in-memory snapshot before writing to disk
  #[argh(switch, long = "verify")]
  pub verify: bool,
}

/// find unique leaf node and replace it; if multiple found, returns error with helpful hints
#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "search-replace")]
pub struct TreeSearchReplaceCommand {
  /// target in format "namespace/definition"
  #[argh(positional)]
  pub target: String,
  /// optional named test attached to the definition
  #[argh(option, long = "test")]
  pub test: Option<String>,
  /// pattern to search for (exact match on leaf nodes by default; use --regex for regex matching)
  #[argh(option, long = "pattern")]
  pub pattern: String,
  /// treat pattern as a regular expression for matching leaf nodes
  #[argh(switch, long = "regex")]
  pub regex: bool,
  /// read syntax_tree from file; select its transport with --input-format
  #[argh(option)]
  pub file: Option<String>,
  /// syntax_tree as inline text; select its transport with --input-format
  #[argh(option, long = "code")]
  pub code: Option<String>,
  /// syntax-node transport format: cirru, json-ast, or compatibility mode auto
  #[argh(option, long = "input-format", default = "SyntaxInputFormat::Auto")]
  pub input_format: SyntaxInputFormat,
  /// max depth for result preview (0 = unlimited, default 2)
  #[argh(option, default = "2")]
  pub depth: usize,
  /// pick the Nth candidate (0-based) when multiple matches are found
  #[argh(option, long = "pick")]
  pub pick: Option<usize>,
  /// semantic path expression to narrow search scope
  /// e.g. "path heading def {} :name |add nth 2 heading let nth 0"
  #[argh(option, long = "selector")]
  pub selector: Option<String>,
  /// verify the mutated in-memory snapshot before writing to disk
  #[argh(switch, long = "verify")]
  pub verify: bool,
}

/// replace node at specific path
#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "replace")]
pub struct TreeReplaceCommand {
  /// target in format "namespace/definition"
  #[argh(positional)]
  pub target: String,
  /// optional named test attached to the definition
  #[argh(option, long = "test")]
  pub test: Option<String>,
  /// path to the node (dot-separated coordinates, e.g. "@2.1.0")
  #[argh(option)]
  pub path: String,
  /// read syntax_tree from file; select its transport with --input-format
  #[argh(option)]
  pub file: Option<String>,
  /// syntax_tree as inline text; select its transport with --input-format
  #[argh(option, long = "code")]
  pub code: Option<String>,
  /// syntax-node transport format: cirru, json-ast, or compatibility mode auto
  #[argh(option, long = "input-format", default = "SyntaxInputFormat::Auto")]
  pub input_format: SyntaxInputFormat,
  /// require the current node to equal this quoted Cirru node before replacing
  #[argh(option)]
  pub expect: Option<String>,
  /// max depth for result preview (0 = unlimited, default 2)
  #[argh(option, default = "2")]
  pub depth: usize,
  /// verify the mutated in-memory snapshot before writing to disk
  #[argh(switch, long = "verify")]
  pub verify: bool,
}

/// find and replace all matching leaf nodes in definition (no path needed)
#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "replace-leaf")]
pub struct TreeReplaceLeafCommand {
  /// target in format "namespace/definition"
  #[argh(positional)]
  pub target: String,
  /// optional named test attached to the definition
  #[argh(option, long = "test")]
  pub test: Option<String>,
  /// pattern to search for (exact match on leaf nodes by default; use --regex for regex matching)
  #[argh(option, long = "pattern")]
  pub pattern: String,
  /// treat pattern as a regular expression for matching leaf nodes
  #[argh(switch, long = "regex")]
  pub regex: bool,
  /// read syntax_tree from file; select its transport with --input-format
  #[argh(option)]
  pub file: Option<String>,
  /// syntax_tree as inline text; select its transport with --input-format
  #[argh(option, long = "code")]
  pub code: Option<String>,
  /// syntax-node transport format: cirru, json-ast, or compatibility mode auto
  #[argh(option, long = "input-format", default = "SyntaxInputFormat::Auto")]
  pub input_format: SyntaxInputFormat,
  /// max depth for result preview (0 = unlimited, default 2)
  #[argh(option, default = "2")]
  pub depth: usize,
  /// verify the mutated in-memory snapshot before writing to disk
  #[argh(switch, long = "verify")]
  pub verify: bool,
}

/// delete node at specific path
#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "delete")]
pub struct TreeDeleteCommand {
  /// target in format "namespace/definition"
  #[argh(positional)]
  pub target: String,
  /// optional named test attached to the definition
  #[argh(option, long = "test")]
  pub test: Option<String>,
  /// path to the node (dot-separated coordinates, e.g. "@2.1.0")
  #[argh(option)]
  pub path: String,
  /// require the node at path to equal this quoted Cirru node before deleting
  #[argh(option)]
  pub expect: Option<String>,
  /// max depth for result preview (0 = unlimited, default 2)
  #[argh(option, default = "2")]
  pub depth: usize,
  /// verify the mutated in-memory snapshot before writing to disk
  #[argh(switch, long = "verify")]
  pub verify: bool,
}

/// insert node relative to the target at a path: --at before, after, prepend-child, or append-child
#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "insert")]
pub struct TreeInsertCommand {
  /// target in format "namespace/definition"
  #[argh(positional)]
  pub target: String,
  /// optional named test attached to the definition
  #[argh(option, long = "test")]
  pub test: Option<String>,
  /// path to the anchor node (dot-separated coordinates, e.g. "@2.1.0")
  #[argh(option)]
  pub path: String,
  /// insert position relative to the anchor: before, after, prepend-child, or append-child
  #[argh(option)]
  pub at: String,
  /// read syntax_tree from file; select its transport with --input-format
  #[argh(option)]
  pub file: Option<String>,
  /// syntax_tree as inline text; select its transport with --input-format
  #[argh(option, long = "code")]
  pub code: Option<String>,
  /// syntax-node transport format: cirru, json-ast, or compatibility mode auto
  #[argh(option, long = "input-format", default = "SyntaxInputFormat::Auto")]
  pub input_format: SyntaxInputFormat,
  /// require the anchor node to equal this quoted Cirru node before inserting
  #[argh(option)]
  pub expect: Option<String>,
  /// max depth for result preview (0 = unlimited, default 2)
  #[argh(option, default = "2")]
  pub depth: usize,
  /// verify the mutated in-memory snapshot before writing to disk
  #[argh(switch, long = "verify")]
  pub verify: bool,
}

/// swap node with a sibling: --with next or prev
#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "swap")]
pub struct TreeSwapCommand {
  /// target in format "namespace/definition"
  #[argh(positional)]
  pub target: String,
  /// optional named test attached to the definition
  #[argh(option, long = "test")]
  pub test: Option<String>,
  /// path to the node (dot-separated coordinates, e.g. "@2.1.0")
  #[argh(option)]
  pub path: String,
  /// sibling to swap with: next or prev
  #[argh(option, long = "with")]
  pub with: String,
  /// max depth for result preview (0 = unlimited, default 2)
  #[argh(option, default = "2")]
  pub depth: usize,
  /// verify the mutated in-memory snapshot before writing to disk
  #[argh(switch, long = "verify")]
  pub verify: bool,
}

/// splice all children of a node into its parent (inverse of wrap/rewrite)
#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "unwrap")]
pub struct TreeUnwrapCommand {
  /// target in format "namespace/definition"
  #[argh(positional)]
  pub target: String,
  /// optional named test attached to the definition
  #[argh(option, long = "test")]
  pub test: Option<String>,
  /// path to the node to unwrap (dot-separated coordinates, e.g. "@2.1.0")
  #[argh(option)]
  pub path: String,
  /// max depth for result preview (0 = unlimited, default 2)
  #[argh(option, default = "2")]
  pub depth: usize,
  /// verify the mutated in-memory snapshot before writing to disk
  #[argh(switch, long = "verify")]
  pub verify: bool,
}

/// replace the parent node with this child node (Paredit raise-sexp)
#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "raise")]
pub struct TreeRaiseCommand {
  /// target in format "namespace/definition"
  #[argh(positional)]
  pub target: String,
  /// optional named test attached to the definition
  #[argh(option, long = "test")]
  pub test: Option<String>,
  /// path to the child node to raise (must have at least one element; its parent will be replaced)
  #[argh(option)]
  pub path: String,
  /// max depth for result preview (0 = unlimited, default 2)
  #[argh(option, default = "2")]
  pub depth: usize,
  /// verify the mutated in-memory snapshot before writing to disk
  #[argh(switch, long = "verify")]
  pub verify: bool,
}

/// wrap the node at path inside a new expression, using `self` as placeholder for the original node
#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "wrap")]
pub struct TreeWrapCommand {
  /// target in format "namespace/definition"
  #[argh(positional)]
  pub target: String,
  /// optional named test attached to the definition
  #[argh(option, long = "test")]
  pub test: Option<String>,
  /// path to the node to wrap (dot-separated coordinates, e.g. "@2.1.0")
  #[argh(option)]
  pub path: String,
  /// wrapping expression with `self` as placeholder for the original node (e.g. 'println self')
  #[argh(option, long = "code")]
  pub code: Option<String>,
  /// read wrapping expression from file; select its transport with --input-format
  #[argh(option)]
  pub file: Option<String>,
  /// syntax-node transport format: cirru, json-ast, or compatibility mode auto
  #[argh(option, long = "input-format", default = "SyntaxInputFormat::Auto")]
  pub input_format: SyntaxInputFormat,
  /// max depth for result preview (0 = unlimited, default 2)
  #[argh(option, default = "2")]
  pub depth: usize,
  /// verify the mutated in-memory snapshot before writing to disk
  #[argh(switch, long = "verify")]
  pub verify: bool,
}

// ========================================================================
// Cursor command - persistent virtual tree selection
// ========================================================================

#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "cursor")]
/// maintain the project-local virtual tree cursor
pub struct CursorCommand {
  #[argh(subcommand)]
  pub subcommand: CursorSubcommand,
}

#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand)]
pub enum CursorSubcommand {
  Set(CursorSetCommand),
  Show(CursorShowCommand),
  Clear(CursorClearCommand),
  Move(CursorMoveCommand),
  Apply(CursorApplyCommand),
}

#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "set")]
/// set the virtual cursor to a definition tree path
pub struct CursorSetCommand {
  /// target in format "namespace/definition"
  #[argh(positional)]
  pub target: String,
  /// optional named test attached to the definition
  #[argh(option, long = "test")]
  pub test: Option<String>,
  /// path to the selected node (dot-separated, e.g. "@2.1.0" or "test:<name>@2.1.0")
  #[argh(option)]
  pub path: String,
}

#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "show")]
/// validate and display the current virtual cursor
pub struct CursorShowCommand {
  /// output format: human (default), edn, or json
  #[argh(option, default = "String::from(\"human\")")]
  pub format: String,
  /// preview view: focus (default), node, or full
  #[argh(option, default = "String::from(\"focus\")")]
  pub view: String,
}

#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "clear")]
/// remove the current virtual cursor
pub struct CursorClearCommand {}

#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "move")]
/// move the virtual cursor: parent, child [INDEX] [--last], next, prev, forward, backward, or back
pub struct CursorMoveCommand {
  /// direction: parent, child, next, prev, forward, backward, or back
  #[argh(positional)]
  pub direction: String,
  /// zero-based child index for `child` (defaults to the first child)
  #[argh(positional)]
  pub index: Option<usize>,
  /// enter the last child (only with `child`)
  #[argh(switch)]
  pub last: bool,
  /// steps for next, prev, forward, backward, or back (default 1)
  #[argh(option)]
  pub count: Option<usize>,
}

#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "apply")]
/// apply a structural tree operation to the active cursor without repeating target or path
pub struct CursorApplyCommand {
  /// operation: delete, swap-next, swap-prev, unwrap (alias splice), raise, replace, wrap, insert-before, insert-after, insert-child, append-child, slurp-next, slurp-prev, barf-last, barf-first, duplicate
  #[argh(positional)]
  pub operation: String,
  /// read the replacement, wrapper, or inserted expression from a file
  #[argh(option)]
  pub file: Option<String>,
  /// replacement, wrapper, or inserted syntax; select its transport with --input-format
  #[argh(option, long = "code")]
  pub code: Option<String>,
  /// syntax-node transport format: cirru, json-ast, or compatibility mode auto
  #[argh(option, long = "input-format", default = "SyntaxInputFormat::Auto")]
  pub input_format: SyntaxInputFormat,
  /// max depth for the underlying tree command result preview
  #[argh(option, default = "2")]
  pub depth: usize,
  /// position of the new copy for `duplicate`: before or after (default)
  #[argh(option)]
  pub at: Option<String>,
  /// verify the mutated in-memory snapshot before writing to disk
  #[argh(switch, long = "verify")]
  pub verify: bool,
}
