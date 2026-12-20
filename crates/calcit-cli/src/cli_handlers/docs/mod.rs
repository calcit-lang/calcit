//! Docs subcommand handlers
//!
//! Handles: `calcit docs scopes`, `search`, `list`, `sections`, `read` (including `--start`/`--lines` ranges),
//! `agents`, `check-md`, `format-md`, and `remote-libs`.

mod agents;
mod check_md;
mod error;
mod format_md;
mod frontmatter;
mod loader;
mod read;
mod search;

use crate::cli_args::{DocsCommand, DocsReadCommand, DocsSubcommand};

use super::libs::handle_libs_command;

#[allow(unused_imports)]
pub(crate) use check_md::load_entry_snapshot_for_check_md;
#[allow(unused_imports)]
pub use frontmatter::GuideDoc;
#[allow(unused_imports)]
pub(crate) use frontmatter::{DocKnowledgeMetadata, parse_doc_knowledge_metadata};
#[allow(unused_imports)]
pub(crate) use loader::{DefinitionDocLink, DefinitionDocsLookup, lookup_definition_docs};

#[cfg(test)]
use agents::{AGENT_MUTATION_CONTRACT_VERSION, extract_agent_mutation_contract, load_agents_document};
#[cfg(test)]
use check_md::{CirruCheckMode, collect_check_md_module_paths, extract_cirru_blocks, handle_check_md, run_edn_parse_only};
#[cfg(test)]
use error::{build_card, guidance_for_stem, load_diagnostic_code_records, lookup_diagnostic_card, suggest_diagnostic_codes};
#[cfg(test)]
use format_md::{format_markdown_cirru_blocks, handle_format_md};
#[cfg(test)]
use frontmatter::{GuideDocFrontmatter, GuideDocScope, parse_doc_frontmatter, validate_doc_frontmatter};
#[cfg(test)]
use loader::{
  TEST_EMBEDDED_DOCS_OVERRIDE, TEST_HOME_OVERRIDE, TestEmbeddedDocsState, collect_all_docs_for_project, collect_docs_for_query,
  list_doc_scopes_for_project, load_module_docs_for_project, load_module_docs_from_dir,
};
#[cfg(test)]
use search::{collect_search_results, find_doc_by_query, format_docs_read_command, score_doc_query, score_doc_shape};

pub fn handle_docs_command(cmd: &DocsCommand) -> Result<(), String> {
  match &cmd.subcommand {
    DocsSubcommand::Scopes(_) => read::handle_scopes(),
    DocsSubcommand::RemoteLibs(opts) => handle_libs_command(opts),
    DocsSubcommand::Search(opts) => search::handle_search(
      &opts.keyword,
      opts.context,
      opts.filename.as_deref(),
      opts.module.as_deref(),
      opts.all,
      opts.summary,
      &opts.format,
    ),
    DocsSubcommand::Error(opts) => error::handle_error(opts.code.as_deref(), opts.list, opts.category.as_deref(), &opts.format),
    DocsSubcommand::List(opts) => read::handle_list(opts.module.as_deref()),
    DocsSubcommand::Sections(opts) => read::handle_sections(&opts.filename, opts.module.as_deref(), opts.with_lines),
    DocsSubcommand::Read(opts) if opts.start.is_some() || opts.lines.is_some() => {
      reject_read_line_range_conflicts(opts)?;
      read::handle_read_lines(
        &opts.filename,
        opts.start.unwrap_or(0),
        opts.lines.unwrap_or(80),
        opts.module.as_deref(),
      )
    }
    DocsSubcommand::Read(opts) => read::handle_read(
      &opts.filename,
      &opts.headings,
      !opts.no_subheadings,
      opts.full,
      opts.with_lines,
      opts.module.as_deref(),
    ),
    DocsSubcommand::Agents(opts) => agents::handle_agents(
      &opts.headings,
      !opts.no_subheadings,
      opts.full,
      opts.contract,
      opts.with_lines,
      opts.refresh,
    ),
    DocsSubcommand::CheckMd(opts) => {
      if opts.legacy_entry.is_some() {
        return Err(
          "docs check-md --entry used to select a Snapshot file. Use --snapshot <file> instead; --entry selects a named entry in other commands."
            .to_owned(),
        );
      }
      check_md::handle_check_md(&opts.file, &opts.snapshot, &opts.dep, opts.quiet, opts.failures_only)
    }
    DocsSubcommand::FormatMd(opts) => format_md::handle_format_md(&opts.file, opts.check),
  }
}

/// `docs read --start/--lines` reads a line range, which cannot be combined with heading selection.
fn reject_read_line_range_conflicts(opts: &DocsReadCommand) -> Result<(), String> {
  for (flag, present) in [
    ("<headings>", !opts.headings.is_empty()),
    ("--no-subheadings", opts.no_subheadings),
    ("--full", opts.full),
    ("--with-lines", opts.with_lines),
  ] {
    if present {
      return Err(format!("`docs read --start/--lines` does not support `{flag}`."));
    }
  }
  Ok(())
}

#[cfg(test)]
#[path = "../docs_tests.rs"]
mod tests;
