//! Coarse-grained code editing subcommands (`calcit edit ...`) and syntax input transport format.

use argh::FromArgs;

/// Transport format used when a mutation command receives one syntax node.
#[derive(PartialEq, Eq, Debug, Clone, Copy, Default)]
pub enum SyntaxInputFormat {
  /// Preserve the historical JSON-array/Cirru-quote content detection path.
  #[default]
  Auto,
  /// Cirru EDN whose payload crosses the code/data boundary through `quote`.
  Cirru,
  /// A serialized Cirru AST represented by JSON strings and arrays.
  JsonAst,
}

impl std::fmt::Display for SyntaxInputFormat {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.write_str(match self {
      Self::Auto => "auto",
      Self::Cirru => "cirru",
      Self::JsonAst => "json-ast",
    })
  }
}

impl std::str::FromStr for SyntaxInputFormat {
  type Err = String;

  fn from_str(raw: &str) -> Result<Self, Self::Err> {
    match raw {
      "auto" => Ok(Self::Auto),
      "cirru" | "cirru-edn" => Ok(Self::Cirru),
      "json-ast" | "json" => Ok(Self::JsonAst),
      other => Err(format!(
        "Unknown syntax input format `{other}`. Expected `cirru`, `json-ast`, or compatibility mode `auto`."
      )),
    }
  }
}

#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "edit")]
/// coarse-grained code editing (namespaces, definitions, metadata). For internal structural changes within definitions, use the `tree` command.
pub struct EditCommand {
  #[argh(subcommand)]
  pub subcommand: EditSubcommand,
}

#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand)]
pub enum EditSubcommand {
  /// rewrite snapshot file in canonical format without semantic changes
  Format(EditFormatCommand),
  /// three-way merge another Snapshot version into this one per definition (Git merge driver)
  Merge(EditMergeCommand),
  /// apply multiple existing edit/tree/config commands against one staged snapshot
  Transaction(EditTransactionCommand),
  /// apply a batch of structured edit/tree operations atomically in memory
  Apply(EditApplyCommand),
  /// validate a definition-graph architecture plan and preview scaffold work
  Scaffold(EditScaffoldCommand),
  /// add or update a definition
  Def(EditDefCommand),
  /// move a definition to another namespace
  MvDef(EditMvDefCommand),
  /// delete a definition
  RmDef(EditRmDefCommand),
  /// update definition metadata (doc, tags, examples, test removals)
  Meta(EditMetaCommand),
  /// update definition schema payload (inside quote)
  Schema(EditSchemaCommand),
  /// set or clear host FFI metadata on a definition
  Ffi(EditFfiCommand),
  /// add a named test to a definition
  AddTest(EditAddTestCommand),
  /// add a new namespace
  AddNs(EditAddNsCommand),
  /// delete a namespace
  RmNs(EditRmNsCommand),
  /// write back a namespace's `FileEntry` data from `query ns --format cirru`, updating only changed definitions
  Ns(EditNsCommand),
  /// update namespace imports (replace all)
  Imports(EditImportsCommand),
  /// add a single import rule to namespace
  AddImport(EditAddImportCommand),
  /// remove an import rule from namespace
  RmImport(EditRmImportCommand),
  /// semantically rename a definition, nominal type, struct field, or enum variant across namespaces
  Rename(EditRenameCommand),
  /// extract a sub-expression into a new definition and replace in-place with the new name
  SplitDef(EditSplitDefCommand),
}

#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "format")]
/// rewrite target snapshot file in canonical format
pub struct EditFormatCommand {
  /// remove a reviewed unknown legacy entry field before migrating, as `<entry>.<field>`
  /// (repeatable); each dropped value is reported
  #[argh(option, long = "drop-legacy-entry-field")]
  pub drop_legacy_entry_fields: Vec<String>,
  /// bump an older `:calcit-version` in adjacent `deps.cirru` to the running CLI version
  /// before formatting; refuses to downgrade a newer `:calcit-version`
  #[argh(switch, long = "update-calcit-version")]
  pub update_calcit_version: bool,
}

#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "merge")]
/// three-way AST merge for Snapshot files (`calcit edit merge <base> <ours> <theirs> [--output <path>]`),
/// or configure the repo-local Git merge driver (`calcit edit merge --setup-git`)
pub struct EditMergeCommand {
  /// positional Snapshot files: `<base> <ours> <theirs>`
  #[argh(positional)]
  pub files: Vec<String>,
  /// common ancestor Snapshot file (compatibility option form: `calcit <ours> edit merge --base <base> --theirs <theirs>`)
  #[argh(option)]
  pub base: Option<String>,
  /// other branch ("theirs") Snapshot file (compatibility option form)
  #[argh(option)]
  pub theirs: Option<String>,
  /// write merged Snapshot to this path instead of atomically overwriting `<ours>`
  #[argh(option, short = 'o')]
  pub output: Option<String>,
  /// output format: human (default), edn (primary structured data), or json (interoperability)
  #[argh(option, default = "String::from(\"human\")")]
  pub format: String,
  /// configure repo-local `.git/config` (`merge.calcit-snapshot.driver`) and `.gitattributes` (`calcit.cirru merge=calcit-snapshot`)
  #[argh(switch, long = "setup-git")]
  pub setup_git: bool,
}

#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "transaction")]
/// apply multiple existing mutating commands atomically (input via --file, --code, or stdin)
pub struct EditTransactionCommand {
  /// read transaction operations from a Cirru EDN file (JSON is also accepted)
  #[argh(option)]
  pub file: Option<String>,
  /// transaction operations as inline Cirru EDN (JSON is also accepted)
  #[argh(option, long = "code")]
  pub code: Option<String>,
  /// require the snapshot content to match this revision before applying
  #[argh(option, long = "expect-revision")]
  pub expect_revision: Option<String>,
  /// validate and preview the transaction without replacing the snapshot
  #[argh(switch, long = "dry-run")]
  pub dry_run: bool,
  /// output format: human (default), edn (primary structured data), or json (interoperability)
  #[argh(option, default = "String::from(\"human\")")]
  pub format: String,
}

/// Batch transport format for `calcit edit apply`.
#[derive(PartialEq, Eq, Debug, Clone, Copy, Default)]
pub enum BatchInputFormat {
  /// Auto-detect JSON (`[...]` / `{...}`) vs Cirru EDN.
  #[default]
  Auto,
  /// Cirru EDN batch specification.
  Edn,
  /// JSON batch specification.
  Json,
}

impl std::fmt::Display for BatchInputFormat {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.write_str(match self {
      Self::Auto => "auto",
      Self::Edn => "edn",
      Self::Json => "json",
    })
  }
}

impl std::str::FromStr for BatchInputFormat {
  type Err = String;

  fn from_str(raw: &str) -> Result<Self, Self::Err> {
    match raw {
      "auto" => Ok(Self::Auto),
      "edn" | "cirru" | "cirru-edn" => Ok(Self::Edn),
      "json" => Ok(Self::Json),
      other => Err(format!("Unknown batch input format `{other}`. Expected `edn`, `json`, or `auto`.")),
    }
  }
}

#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "apply")]
/// apply a transactional batch of structured edit/tree operations atomically in memory
pub struct EditApplyCommand {
  /// read batch operations from a Cirru EDN or JSON file
  #[argh(option)]
  pub file: Option<String>,
  /// batch operations as inline Cirru EDN or JSON
  #[argh(option, long = "ops")]
  pub ops: Option<String>,
  /// alias for --ops: batch operations as inline Cirru EDN or JSON
  #[argh(option, long = "code")]
  pub code: Option<String>,
  /// batch input format: edn, json, or auto (default: auto)
  #[argh(option, long = "input-format", default = "BatchInputFormat::Auto")]
  pub input_format: BatchInputFormat,
  /// require the snapshot content to match this revision before applying
  #[argh(option, long = "expected-revision")]
  pub expected_revision: Option<String>,
  /// alias for --expected-revision
  #[argh(option, long = "expect-revision")]
  pub expect_revision: Option<String>,
  /// validate and preview all operations in memory without writing the snapshot
  #[argh(switch, long = "dry-run")]
  pub dry_run: bool,
  /// verify the mutated in-memory snapshot with preprocess/type checking before writing to disk
  #[argh(switch, long = "verify")]
  pub verify: bool,
  /// run affected definition-attached `:tests` (implies `--verify`) before writing to disk
  #[argh(switch, long = "verify-tests")]
  pub verify_tests: bool,
  /// output format: human (default), edn (primary structured data), or json (interoperability)
  #[argh(option, default = "String::from(\"human\")")]
  pub format: String,
}

#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "scaffold")]
/// preview or atomically create a definition-graph architecture scaffold
pub struct EditScaffoldCommand {
  /// read architecture Cirru EDN from file
  #[argh(option)]
  pub file: Option<String>,
  /// architecture Cirru EDN as inline text
  #[argh(option, long = "code")]
  pub code: Option<String>,
  /// require the snapshot content to match this revision before planning
  #[argh(option, long = "expect-revision")]
  pub expect_revision: Option<String>,
  /// validate and preview the scaffold without replacing the snapshot
  #[argh(switch, long = "dry-run")]
  pub dry_run: bool,
  /// output format: human (default), edn, or json
  #[argh(option, default = "String::from(\"human\")")]
  pub format: String,
}

// --- Definition operations ---

#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "def")]
/// add a new definition (input via --file, --code, or pipe via stdin)
pub struct EditDefCommand {
  /// target in format "namespace/definition"
  #[argh(positional)]
  pub target: String,
  /// read syntax_tree from file; select its transport with --input-format
  #[argh(option)]
  pub file: Option<String>,
  /// syntax_tree as inline text; select its transport with --input-format
  #[argh(option, long = "code")]
  pub code: Option<String>,
  /// syntax-node transport format: cirru, json-ast, or compatibility mode auto
  #[argh(option, long = "input-format", default = "SyntaxInputFormat::Auto")]
  pub input_format: SyntaxInputFormat,
  /// overwrite existing definition if it already exists
  #[argh(switch, long = "overwrite")]
  pub overwrite: bool,
  /// allow an unrecognized definition head; shape and name checks still apply
  #[argh(switch, long = "allow-unknown-head")]
  pub allow_unknown_head: bool,
  /// verify the mutated in-memory snapshot with preprocess/type checking before writing to disk
  #[argh(switch, long = "verify")]
  pub verify: bool,
}

#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "mv-def")]
/// move a definition to another namespace or rename it
pub struct EditMvDefCommand {
  /// source in format "namespace/definition"
  #[argh(positional)]
  pub source: String,
  /// target in format "namespace/definition"
  #[argh(positional)]
  pub target: String,
}

#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "rm-def")]
/// delete a definition
pub struct EditRmDefCommand {
  /// target in format "namespace/definition"
  #[argh(positional)]
  pub target: String,
}

#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "meta")]
/// update definition metadata (`doc`, `tags`, `examples`, `tests` removals)
pub struct EditMetaCommand {
  /// target in format "namespace/definition"
  #[argh(positional)]
  pub target: String,
  /// set definition documentation text verbatim
  #[argh(option)]
  pub doc: Option<String>,
  /// replace tags with a comma-separated list (pass "" to clear)
  #[argh(option)]
  pub tags: Option<String>,
  /// add a tag (repeatable)
  #[argh(option, long = "add-tag")]
  pub add_tags: Vec<String>,
  /// remove a tag (repeatable)
  #[argh(option, long = "rm-tag")]
  pub rm_tags: Vec<String>,
  /// clear all tags
  #[argh(switch, long = "clear-tags")]
  pub clear_tags: bool,
  /// replace all examples from --file, --code, or stdin (one top-level quote per example)
  #[argh(switch, long = "examples")]
  pub examples: bool,
  /// append or insert one example from --file, --code, or stdin
  #[argh(switch, long = "add-example")]
  pub add_example: bool,
  /// insertion index for --add-example (default: append to end)
  #[argh(option, long = "at")]
  pub at: Option<usize>,
  /// clear all examples
  #[argh(switch, long = "clear-examples")]
  pub clear_examples: bool,
  /// read example payload from file (used with --examples or --add-example)
  #[argh(option)]
  pub file: Option<String>,
  /// inline example payload (used with --examples or --add-example)
  #[argh(option, long = "code")]
  pub code: Option<String>,
  /// syntax-node transport format for --add-example: cirru, json-ast, or compatibility mode auto
  #[argh(option, long = "input-format", default = "SyntaxInputFormat::Auto")]
  pub input_format: SyntaxInputFormat,
  /// remove a named test from the definition (repeatable)
  #[argh(option, long = "rm-test")]
  pub rm_tests: Vec<String>,
  /// require snapshot content to match this revision before writing
  #[argh(option, long = "expect-revision")]
  pub expect_revision: Option<String>,
  /// preview metadata changes without writing the snapshot
  #[argh(switch, long = "dry-run")]
  pub dry_run: bool,
  /// output format: human (default), edn (primary structured data), or json (interoperability)
  #[argh(option, default = "String::from(\"human\")")]
  pub format: String,
}

#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "schema")]
/// update definition schema (input via --file, --code, or pipe via stdin; validates structure before writing)
pub struct EditSchemaCommand {
  /// target in format "namespace/definition"
  #[argh(positional)]
  pub target: String,
  /// read one quoted Cirru type node from file
  #[argh(option)]
  pub file: Option<String>,
  /// one quoted Cirru type node; core Option/Result may be short, project nominal types must be qualified
  #[argh(option, long = "code")]
  pub code: Option<String>,
  /// syntax-node transport format: cirru, json-ast, or compatibility mode auto
  #[argh(option, long = "input-format", default = "SyntaxInputFormat::Auto")]
  pub input_format: SyntaxInputFormat,
  /// remove the schema declaration; does not declare Dynamic or bypass strict checking
  #[argh(switch, long = "clear")]
  pub clear: bool,
  /// add a feature (js-ffi, erased-cache, state or io) to an existing structured Fn schema without replacing its signature
  #[argh(option, long = "add-feature")]
  pub add_feature: Option<String>,
}

#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "ffi")]
/// update optional host FFI metadata stored on a CodeEntry
pub struct EditFfiCommand {
  /// target in format "namespace/definition"
  #[argh(positional)]
  pub target: String,
  /// read a Cirru EDN map from file
  #[argh(option)]
  pub file: Option<String>,
  /// FFI metadata as Cirru EDN map
  #[argh(option, long = "code")]
  pub code: Option<String>,
  /// clear FFI metadata
  #[argh(switch, long = "clear")]
  pub clear: bool,
}

#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "add-test")]
/// add a named test to a definition (input via --file, --code, or pipe via stdin)
pub struct EditAddTestCommand {
  /// target in format "namespace/definition"
  #[argh(positional)]
  pub target: String,
  /// stable test name, unique within the definition
  #[argh(positional)]
  pub name: String,
  /// comma-separated test tags
  #[argh(option)]
  pub tags: Option<String>,
  /// expect the test to trap/raise at runtime; pass a required error substring, or "" for any trap
  #[argh(option, long = "expect-trap")]
  pub expect_trap: Option<String>,
  /// read test expression from file
  #[argh(option)]
  pub file: Option<String>,
  /// test expression as inline text
  #[argh(option, long = "code")]
  pub code: Option<String>,
  /// syntax-node transport format: cirru, json-ast, or compatibility mode auto
  #[argh(option, long = "input-format", default = "SyntaxInputFormat::Auto")]
  pub input_format: SyntaxInputFormat,
  /// replace an existing test with the same name
  #[argh(switch, long = "overwrite")]
  pub overwrite: bool,
}

/// semantically rename a definition, nominal type, struct field, or enum variant across namespaces
#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "rename")]
pub struct EditRenameCommand {
  /// target definition, nominal type, or member (e.g. "ns/def", "ns/Struct:field", "ns/Enum:variant", or unique bare name)
  #[argh(positional)]
  pub target: String,
  /// optional positional new name (legacy shorthand for `--to <new-name>`)
  #[argh(positional)]
  pub new_name: Option<String>,
  /// new name for the target definition, field, or variant
  #[argh(option, long = "to")]
  pub to: Option<String>,
  /// rename a `defstruct` field on the target struct (e.g. `--field email` or `--field :email`)
  #[argh(option, long = "field")]
  pub field: Option<String>,
  /// rename a `defenum` variant on the target enum (e.g. `--variant submit` or `--variant :submit`)
  #[argh(option, long = "variant")]
  pub variant: Option<String>,
  /// require the snapshot content (or scoped revision) to match before applying
  #[argh(option, long = "expected-revision")]
  pub expected_revision: Option<String>,
  /// alias for --expected-revision
  #[argh(option, long = "expect-revision")]
  pub expect_revision: Option<String>,
  /// preview the rename in memory without writing the snapshot
  #[argh(switch, long = "dry-run")]
  pub dry_run: bool,
  /// verify the mutated in-memory snapshot with preprocess/type checking before writing to disk
  #[argh(switch, long = "verify")]
  pub verify: bool,
  /// run affected definition-attached `:tests` (implies `--verify`) before writing to disk
  #[argh(switch, long = "verify-tests")]
  pub verify_tests: bool,
  /// output format: human (default), edn (primary structured data), or json (interoperability)
  #[argh(option, default = "String::from(\"human\")")]
  pub format: String,
}

/// extract a sub-expression into a new definition and replace the original location with the new name
#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "split-def")]
pub struct EditSplitDefCommand {
  /// source definition in format "namespace/definition"
  #[argh(positional)]
  pub target: String,
  /// path to the node to extract (dot-separated coordinates, e.g. "@3.2.1")
  #[argh(option, long = "path")]
  pub path: String,
  /// name for the new extracted definition (within the same namespace)
  #[argh(option, long = "name")]
  pub new_name: String,
}

// --- Namespace operations ---

#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "add-ns")]
/// add a new namespace (optional ns syntax via --file, --code, or stdin)
pub struct EditAddNsCommand {
  /// namespace name to create
  #[argh(positional)]
  pub namespace: String,
  /// read ns syntax_tree from file; select its transport with --input-format
  #[argh(option)]
  pub file: Option<String>,
  /// ns syntax_tree as inline text; select its transport with --input-format
  #[argh(option, long = "code")]
  pub code: Option<String>,
  /// syntax-node transport format: cirru, json-ast, or compatibility mode auto
  #[argh(option, long = "input-format", default = "SyntaxInputFormat::Auto")]
  pub input_format: SyntaxInputFormat,
}

#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "rm-ns")]
/// delete a namespace
pub struct EditRmNsCommand {
  /// namespace to delete
  #[argh(positional)]
  pub namespace: String,
}

#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "ns")]
/// write back the `%{} 'FileEntry` data from `query ns <ns> --format cirru`: validate it with the Snapshot loader, compare per
/// definition, and write only added or changed definitions (input via --file, --code, or pipe via stdin)
pub struct EditNsCommand {
  /// namespace whose `:files` entry the data replaces
  #[argh(positional)]
  pub namespace: String,
  /// read the namespace data from file
  #[argh(option)]
  pub file: Option<String>,
  /// namespace data as inline text
  #[argh(option, long = "code")]
  pub code: Option<String>,
  /// require the snapshot content (or a scoped revision from a dry-run) to match before writing
  #[argh(option, long = "expect-revision")]
  pub expect_revision: Option<String>,
  /// compare and validate without replacing the snapshot
  #[argh(switch, long = "dry-run")]
  pub dry_run: bool,
  /// delete definitions that are missing from the data
  #[argh(switch, long = "allow-remove")]
  pub allow_remove: bool,
  /// allow unrecognized definition heads in changed or added definitions; shape and name checks still apply
  #[argh(switch, long = "allow-unknown-head")]
  pub allow_unknown_head: bool,
  /// output format: human (default), edn (primary structured data), or json (interoperability)
  #[argh(option, default = "String::from(\"human\")")]
  pub format: String,
}

#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "imports")]
/// update namespace imports — replaces all (input via --file, --code, or pipe via stdin)
pub struct EditImportsCommand {
  /// namespace to update
  #[argh(positional)]
  pub namespace: String,
  /// read one imports-vector syntax node from file; select its transport with --input-format
  #[argh(option)]
  pub file: Option<String>,
  /// one imports-vector syntax node as inline text; select its transport with --input-format
  #[argh(option, long = "code")]
  pub code: Option<String>,
  /// syntax-node transport format: cirru, json-ast, or compatibility mode auto
  #[argh(option, long = "input-format", default = "SyntaxInputFormat::Auto")]
  pub input_format: SyntaxInputFormat,
}

#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "add-import")]
/// add a single import rule to namespace (input via --file, --code, or pipe via stdin)
pub struct EditAddImportCommand {
  /// namespace to add import rule to
  #[argh(positional)]
  pub namespace: String,
  /// read one import-rule node from file; select its transport with --input-format
  #[argh(option)]
  pub file: Option<String>,
  /// one import-rule node as inline text; select its transport with --input-format
  #[argh(option, long = "code")]
  pub code: Option<String>,
  /// syntax-node transport format: cirru, json-ast, or compatibility mode auto
  #[argh(option, long = "input-format", default = "SyntaxInputFormat::Auto")]
  pub input_format: SyntaxInputFormat,
  /// overwrite existing rule for the same source namespace
  #[argh(switch, long = "overwrite")]
  pub overwrite: bool,
}

#[derive(FromArgs, PartialEq, Debug, Clone)]
#[argh(subcommand, name = "rm-import")]
/// remove an import rule from namespace
pub struct EditRmImportCommand {
  /// namespace to remove import rule from
  #[argh(positional)]
  pub namespace: String,
  /// source namespace to remove (e.g. "calcit.core")
  #[argh(positional)]
  pub source_ns: String,
}
