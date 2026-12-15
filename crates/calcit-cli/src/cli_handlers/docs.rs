//! Docs subcommand handlers
//!
//! Handles: calcit docs scopes, search, list, sections, read (including `--start`/`--lines` ranges)

use super::stdout::{cli_print as print, cli_println as println};
use crate::cli_args::{DocsCommand, DocsReadCommand, DocsSubcommand};
use colored::Colorize;
use md5::{Digest, Md5};
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::Once;
use walkdir::WalkDir;

use calcit_core::ProgramEntries;
use calcit_core::calcit::LocatedWarning;
use calcit_core::call_stack::CallStackList;
use calcit_core::program;
use calcit_core::runner;
use calcit_core::snapshot;
use calcit_core::util;

use super::atomic_write::stage_atomic_file;
use super::libs::handle_libs_command;
use super::markdown_read::{RenderMarkdownOptions, build_heading_sections, render_markdown_sections};
use super::tips::command_guidance_enabled;

const VALID_DOC_CATEGORIES: &[&str] = &[
  "run",
  "features",
  "installation",
  "data",
  "intro",
  "syntax",
  "tools",
  "ecosystem",
  "reference",
  "docs",
];

#[derive(Debug, Clone)]
pub struct GuideDoc {
  filename: String,
  path: String,
  content: String,
  scope: GuideDocScope,
  frontmatter: GuideDocFrontmatter,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct GuideDocFrontmatter {
  title: Option<String>,
  summary: Option<String>,
  scope: Option<String>,
  kind: Option<String>,
  category: Option<String>,
  aliases: Vec<String>,
  entry_for: Vec<String>,
  code_refs: Vec<String>,
}

/// Structured knowledge metadata kept separate from the legacy search metadata.
///
/// This lets existing `GuideDoc` callers remain source-compatible while the
/// knowledge-index schema grows independently from the original frontmatter
/// ranking fields.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[allow(dead_code)]
pub(crate) struct DocKnowledgeMetadata {
  pub title: Option<String>,
  pub summary: Option<String>,
  pub id: Option<String>,
  pub code_refs: Vec<String>,
  pub parent: Option<String>,
  pub related: Vec<String>,
  pub requires: Vec<String>,
  pub leads_to: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum GuideDocScope {
  Core,
  Module(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SearchResult {
  doc_index: usize,
  merged_ranges: Vec<(usize, usize)>,
  score: usize,
  matched_section: Option<String>,
}

impl GuideDoc {
  fn display_title(&self) -> String {
    let base_title = self.frontmatter.title.as_deref().unwrap_or(&self.filename);
    match &self.scope {
      GuideDocScope::Core => base_title.to_string(),
      GuideDocScope::Module(module) => format!("{base_title} [module:{module}]"),
    }
  }
}

fn match_score(value: &str, query_lower: &str, exact_score: usize, contains_score: usize) -> usize {
  let value_lower = value.to_lowercase();
  if value_lower == query_lower {
    exact_score
  } else if value_lower.contains(query_lower) {
    contains_score
  } else {
    0
  }
}

fn accumulate_match_score(total: &mut usize, matched: &mut bool, value: &str, query_lower: &str, exact: usize, contains: usize) {
  let score = match_score(value, query_lower, exact, contains);
  if score > 0 {
    *total += score;
    *matched = true;
  }
}

fn parse_guide_doc(filename: String, path: String, raw_content: &str, scope: GuideDocScope) -> Result<GuideDoc, String> {
  let (frontmatter, content) = parse_doc_frontmatter(raw_content);
  validate_doc_frontmatter(&path, &frontmatter)?;
  Ok(GuideDoc {
    filename,
    path,
    content,
    scope,
    frontmatter,
  })
}

struct ReadRenderOptions<'a> {
  display_title: &'a str,
  display_path: &'a str,
  command_hint: &'a str,
  no_match_error: &'a str,
  content: &'a str,
  heading_queries: &'a [String],
  include_subheadings: bool,
  full: bool,
  with_lines: bool,
}

pub fn handle_docs_command(cmd: &DocsCommand) -> Result<(), String> {
  match &cmd.subcommand {
    DocsSubcommand::Scopes(_) => handle_scopes(),
    DocsSubcommand::RemoteLibs(opts) => handle_libs_command(opts),
    DocsSubcommand::Search(opts) => handle_search(
      &opts.keyword,
      opts.context,
      opts.filename.as_deref(),
      opts.module.as_deref(),
      opts.summary,
    ),
    DocsSubcommand::List(opts) => handle_list(opts.module.as_deref()),
    DocsSubcommand::Sections(opts) => handle_sections(&opts.filename, opts.module.as_deref(), opts.with_lines),
    DocsSubcommand::Read(opts) if opts.start.is_some() || opts.lines.is_some() => {
      reject_read_line_range_conflicts(opts)?;
      handle_read_lines(
        &opts.filename,
        opts.start.unwrap_or(0),
        opts.lines.unwrap_or(80),
        opts.module.as_deref(),
      )
    }
    DocsSubcommand::Read(opts) => handle_read(
      &opts.filename,
      &opts.headings,
      !opts.no_subheadings,
      opts.full,
      opts.with_lines,
      opts.module.as_deref(),
    ),
    DocsSubcommand::Agents(opts) => handle_agents(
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
      handle_check_md(&opts.file, &opts.snapshot, &opts.dep, opts.quiet, opts.failures_only)
    }
    DocsSubcommand::FormatMd(opts) => handle_format_md(&opts.file, opts.check),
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DefinitionDocLink {
  pub id: String,
  pub path: String,
  pub title: Option<String>,
  pub summary: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DefinitionDocsLookup {
  pub links: Vec<DefinitionDocLink>,
  pub unreadable_files: Vec<(String, String)>,
}

/// Resolve documentation nodes for a definition by scanning markdown
/// frontmatter (`id`, `title`, `summary`, `code_refs`) in memory.
pub(crate) fn lookup_definition_docs(definition: &str) -> Result<DefinitionDocsLookup, String> {
  let sources = load_core_doc_sources()?;
  let mut links = Vec::new();
  let mut seen_ids: HashMap<String, String> = HashMap::new();
  for entry in sources.entries {
    let metadata = parse_doc_knowledge_metadata(&entry.content);
    let Some(id) = metadata.id else {
      continue;
    };
    if let Some(previous_path) = seen_ids.insert(id.clone(), entry.relative_path.clone()) {
      return Err(format!(
        "Duplicate documentation node id '{id}' in '{previous_path}' and '{}'",
        entry.relative_path
      ));
    }
    if id != definition && !metadata.code_refs.iter().any(|reference| reference == definition) {
      continue;
    }
    links.push(DefinitionDocLink {
      id,
      path: entry.relative_path,
      title: metadata.title,
      summary: metadata.summary,
    });
  }
  links.sort_by(|left, right| left.id.cmp(&right.id).then(left.path.cmp(&right.path)));
  links.dedup_by(|left, right| left.id == right.id && left.path == right.path);
  Ok(DefinitionDocsLookup {
    links,
    unreadable_files: sources.unreadable_files,
  })
}

const AGENTS_DOC_URL: &str = "https://repo.calcit-lang.org/calcit/docs/CalcitAgent.md";
const AGENT_MUTATION_CONTRACT_VERSION: u32 = 1;
const AGENT_MUTATION_CONTRACT_HEADING: &str = "Mutation contract v1";

struct AgentsDocument {
  content: String,
  display_path: String,
  refreshed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct AgentMutationContract {
  content: String,
  digest: String,
}

fn extract_agent_mutation_contract(content: &str) -> Result<AgentMutationContract, String> {
  let (_, content) = parse_doc_frontmatter(content);
  let sections = build_heading_sections(&content);
  let section = sections
    .iter()
    .find(|section| section.title == AGENT_MUTATION_CONTRACT_HEADING)
    .ok_or_else(|| format!("Agents.md is missing the required `{AGENT_MUTATION_CONTRACT_HEADING}` section"))?;
  let lines = content.lines().collect::<Vec<_>>();
  let contract = lines[section.line - 1..section.content_end].join("\n") + "\n";
  let digest = format!("md5:{}", hex::encode(Md5::digest(contract.as_bytes())));
  Ok(AgentMutationContract { content: contract, digest })
}

#[cfg(test)]
type TestEmbeddedDocsState = Option<Option<Vec<(String, String)>>>;

#[cfg(test)]
thread_local! {
  static TEST_HOME_OVERRIDE: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
  static TEST_EMBEDDED_DOCS_OVERRIDE: std::cell::RefCell<TestEmbeddedDocsState> = const { std::cell::RefCell::new(None) };
}

fn calcit_home_dir() -> Result<PathBuf, String> {
  #[cfg(test)]
  if let Some(override_dir) = TEST_HOME_OVERRIDE.with(|slot| slot.borrow().clone()) {
    return Ok(override_dir);
  }
  std::env::var("HOME")
    .map(PathBuf::from)
    .map_err(|_| "Unable to get HOME environment variable".to_string())
}

fn get_agents_cache_path() -> Result<PathBuf, String> {
  Ok(calcit_home_dir()?.join(".config/calcit/Agents.md"))
}

fn download_agents_doc() -> Result<String, String> {
  let response = ureq::get(AGENTS_DOC_URL)
    .call()
    .map_err(|e| format!("Failed to download Agents.md: {e}"))?;

  response
    .into_body()
    .read_to_string()
    .map_err(|e| format!("Failed to read Agents.md response: {e}"))
}

fn load_agents_document(force_refresh: bool) -> Result<AgentsDocument, String> {
  if !force_refresh {
    let content = crate::embedded_agents_doc().ok_or_else(|| {
      "Embedded Agents guide is not registered; call calcit_cli::set_embedded_agents_doc(...) first or pass --refresh.".to_owned()
    })?;
    return Ok(AgentsDocument {
      content: content.to_owned(),
      display_path: format!("embedded:docs/CalcitAgent.md@{}", env!("CARGO_PKG_VERSION")),
      refreshed: false,
    });
  }

  let cache_path = get_agents_cache_path()?;
  let content = download_agents_doc()?;
  if let Some(parent) = cache_path.parent() {
    fs::create_dir_all(parent).map_err(|e| format!("Failed to create cache directory {parent:?}: {e}"))?;
  }
  fs::write(&cache_path, &content).map_err(|e| format!("Failed to write Agents cache {cache_path:?}: {e}"))?;

  Ok(AgentsDocument {
    content,
    display_path: cache_path.to_string_lossy().to_string(),
    refreshed: true,
  })
}

fn handle_read_content(options: ReadRenderOptions<'_>) -> Result<(), String> {
  let command_prefix = format!("calcit docs {}", options.command_hint);

  println!("{} ({})", options.display_title.cyan().bold(), options.display_path.dimmed());
  println!("{}", "=".repeat(60).dimmed());

  render_markdown_sections(
    options.content,
    options.heading_queries,
    RenderMarkdownOptions {
      include_subheadings: options.include_subheadings,
      full: options.full,
      with_lines: options.with_lines,
      command_prefix: &command_prefix,
      with_file_option: false,
      no_headings_message: "No Markdown headings found in this document.",
      print_full_when_no_headings: false,
      no_match_error: options.no_match_error,
    },
  )
}

fn score_doc_query(doc: &GuideDoc, query_lower: &str) -> usize {
  let mut score: usize = 0;
  score += match_score(&doc.filename, query_lower, 320, 180);
  score += match_score(&doc.path, query_lower, 280, 140);

  if let Some(title) = &doc.frontmatter.title {
    score += match_score(title, query_lower, 260, 150);
  }

  for alias in &doc.frontmatter.aliases {
    score += match_score(alias, query_lower, 220, 120);
  }

  for entry in &doc.frontmatter.entry_for {
    score += match_score(entry, query_lower, 180, 96);
  }

  for code_ref in &doc.frontmatter.code_refs {
    score += match_score(code_ref, query_lower, 240, 130);
  }

  // Document shape ranks actual matches; it must not manufacture relevance.
  if score == 0 {
    return 0;
  }
  score.saturating_add_signed(score_doc_shape(doc))
}

fn find_doc_by_query<'a>(guide_docs: &'a [GuideDoc], query: &str) -> Result<&'a GuideDoc, String> {
  let query_lower = query.to_lowercase();
  guide_docs
    .iter()
    .filter_map(|doc| {
      let score = score_doc_query(doc, &query_lower);
      (score > 0).then_some((doc, score))
    })
    .max_by(|(left_doc, left_score), (right_doc, right_score)| {
      left_score.cmp(right_score).then_with(|| right_doc.path.cmp(&left_doc.path))
    })
    .map(|(doc, _)| doc)
    .ok_or_else(|| {
      format!("Document '{query}' not found. Use 'calcit docs list' or 'calcit docs search {query}' to locate matching documents.")
    })
}

fn get_guidebook_dir() -> Result<PathBuf, String> {
  let home_dir = calcit_home_dir()?;
  let docs_dir = home_dir.join(".config/calcit/docs");

  if !docs_dir.exists() {
    let calcit_repo_dir = home_dir.join(".config/calcit/calcit");
    return Err(format!(
      "Guidebook documentation directory not found: {docs_dir:?}\n\nDownload the Calcit docs repo with git, then create a symlink for the docs directory:\nmkdir -p ~/.config/calcit\ngit clone https://github.com/calcit-lang/calcit.git {}\nln -s {}/docs {}",
      calcit_repo_dir.display(),
      calcit_repo_dir.display(),
      docs_dir.display()
    ));
  }

  Ok(docs_dir)
}

fn trim_frontmatter_value(raw: &str) -> String {
  let value = raw.trim();
  if value.len() >= 2 {
    let first = value.chars().next().unwrap_or_default();
    let last = value.chars().last().unwrap_or_default();
    if (first == '"' && last == '"') || (first == '\'' && last == '\'') {
      return value[1..value.len() - 1].to_string();
    }
  }
  value.to_string()
}

fn validate_doc_frontmatter(path: &str, frontmatter: &GuideDocFrontmatter) -> Result<(), String> {
  if let Some(category) = frontmatter.category.as_deref()
    && !VALID_DOC_CATEGORIES.contains(&category)
  {
    return Err(format!(
      "Invalid frontmatter category '{category}' in {path}. Use one of: {}. See docs/docs-indexing.md.",
      VALID_DOC_CATEGORIES.join(", ")
    ));
  }

  Ok(())
}

fn parse_doc_frontmatter(raw: &str) -> (GuideDocFrontmatter, String) {
  if !raw.starts_with("---\n") {
    return (GuideDocFrontmatter::default(), raw.to_string());
  }

  let mut frontmatter = GuideDocFrontmatter::default();
  let mut body_lines = Vec::new();
  let mut in_frontmatter = true;
  let mut saw_closing = false;
  let mut active_list: Option<&str> = None;

  for (index, line) in raw.lines().enumerate() {
    if index == 0 {
      continue;
    }

    if in_frontmatter {
      if line.trim() == "---" {
        in_frontmatter = false;
        saw_closing = true;
        active_list = None;
        continue;
      }

      let trimmed = line.trim();
      if let Some(item) = trimmed.strip_prefix("- ") {
        let value = trim_frontmatter_value(item);
        match active_list {
          Some("aliases") => frontmatter.aliases.push(value),
          Some("entry_for") => frontmatter.entry_for.push(value),
          Some("code_refs") => frontmatter.code_refs.push(value),
          _ => {}
        }
        continue;
      }

      if let Some((key, value)) = trimmed.split_once(':') {
        let key = key.trim();
        let value = value.trim();
        active_list = None;
        match key {
          "title" => frontmatter.title = Some(trim_frontmatter_value(value)),
          "summary" => frontmatter.summary = Some(trim_frontmatter_value(value)),
          "scope" => frontmatter.scope = Some(trim_frontmatter_value(value)),
          "kind" => frontmatter.kind = Some(trim_frontmatter_value(value)),
          "category" => frontmatter.category = Some(trim_frontmatter_value(value)),
          "aliases" if value.is_empty() => active_list = Some("aliases"),
          "entry_for" if value.is_empty() => active_list = Some("entry_for"),
          "code_ref" => frontmatter.code_refs.push(trim_frontmatter_value(value)),
          "code_refs" if value.is_empty() => active_list = Some("code_refs"),
          "aliases" => frontmatter.aliases.push(trim_frontmatter_value(value)),
          "entry_for" => frontmatter.entry_for.push(trim_frontmatter_value(value)),
          "code_refs" => frontmatter.code_refs.push(trim_frontmatter_value(value)),
          _ => {}
        }
        continue;
      }

      active_list = None;
    } else {
      body_lines.push(line);
    }
  }

  if !saw_closing {
    return (GuideDocFrontmatter::default(), raw.to_string());
  }

  let body = body_lines.join("\n").trim_start_matches('\n').to_string();
  (frontmatter, body)
}

/// Parse the stable, graph-oriented part of document frontmatter.
///
/// This parser intentionally accepts only the first version of the schema;
/// unknown fields remain ignored by the legacy parser and can be added later
/// under an extension namespace without changing current search behavior.
pub(crate) fn parse_doc_knowledge_metadata(raw: &str) -> DocKnowledgeMetadata {
  if !raw.starts_with("---\n") {
    return DocKnowledgeMetadata::default();
  }

  let mut metadata = DocKnowledgeMetadata::default();
  let mut active_list: Option<&str> = None;
  let mut saw_closing = false;

  for (index, line) in raw.lines().enumerate() {
    if index == 0 {
      continue;
    }
    if line.trim() == "---" {
      saw_closing = true;
      break;
    }

    let trimmed = line.trim();
    if let Some(item) = trimmed.strip_prefix("- ") {
      let value = trim_frontmatter_value(item);
      match active_list {
        Some("related") => metadata.related.push(value),
        Some("requires") => metadata.requires.push(value),
        Some("leads_to") => metadata.leads_to.push(value),
        Some("code_refs") => metadata.code_refs.push(value),
        _ => {}
      }
      continue;
    }

    let Some((key, value)) = trimmed.split_once(':') else {
      active_list = None;
      continue;
    };
    let key = key.trim();
    let value = value.trim();
    active_list = None;
    match key {
      "title" => metadata.title = Some(trim_frontmatter_value(value)),
      "summary" => metadata.summary = Some(trim_frontmatter_value(value)),
      "id" => metadata.id = Some(trim_frontmatter_value(value)),
      "code_ref" => metadata.code_refs.push(trim_frontmatter_value(value)),
      "code_refs" if value.is_empty() => active_list = Some("code_refs"),
      "code_refs" => metadata.code_refs.push(trim_frontmatter_value(value)),
      "parent" => metadata.parent = Some(trim_frontmatter_value(value)),
      "related" if value.is_empty() => active_list = Some("related"),
      "requires" if value.is_empty() => active_list = Some("requires"),
      "leads_to" if value.is_empty() => active_list = Some("leads_to"),
      "related" => metadata.related.push(trim_frontmatter_value(value)),
      "requires" => metadata.requires.push(trim_frontmatter_value(value)),
      "leads_to" => metadata.leads_to.push(trim_frontmatter_value(value)),
      _ => {}
    }
  }

  if saw_closing { metadata } else { DocKnowledgeMetadata::default() }
}

fn visit_markdown_dir(dir: &Path, base_dir: &Path, docs: &mut Vec<GuideDoc>, scope: &GuideDocScope) -> Result<(), String> {
  for entry in fs::read_dir(dir).map_err(|e| format!("Failed to read directory: {e}"))? {
    let entry = entry.map_err(|e| format!("Failed to read directory entry: {e}"))?;
    let path = entry.path();

    if path.is_dir() {
      if path.file_name().and_then(|s| s.to_str()).is_some_and(|name| name.starts_with('.')) {
        continue;
      }
      visit_markdown_dir(&path, base_dir, docs, scope)?;
    } else if path.extension().and_then(|s| s.to_str()) == Some("md") {
      let raw_content = fs::read_to_string(&path).map_err(|e| format!("Failed to read file {path:?}: {e}"))?;
      let relative_path = path.strip_prefix(base_dir).map_err(|_| "Unable to get relative path")?;
      let filename = path.file_name().and_then(|s| s.to_str()).unwrap_or("unknown").to_string();
      let relative_path_str = relative_path.to_string_lossy().to_string();
      docs.push(parse_guide_doc(filename, relative_path_str, &raw_content, scope.clone())?);
    }
  }
  Ok(())
}

struct RawCoreDocEntry {
  relative_path: String,
  content: String,
}

struct CoreDocSources {
  entries: Vec<RawCoreDocEntry>,
  unreadable_files: Vec<(String, String)>,
}

fn has_hidden_component(path: &Path, base_dir: &Path) -> bool {
  path
    .strip_prefix(base_dir)
    .is_ok_and(|rel| rel.components().any(|c| c.as_os_str().to_string_lossy().starts_with('.')))
}

fn load_embedded_guide_entries() -> Option<Vec<(String, String)>> {
  #[cfg(test)]
  if let Some(overridden) = TEST_EMBEDDED_DOCS_OVERRIDE.with(|slot| slot.borrow().clone()) {
    return overridden;
  }
  if let Some(docs) = crate::embedded_guide_docs() {
    return Some(
      docs
        .iter()
        .map(|(path, content)| ((*path).to_owned(), (*content).to_owned()))
        .collect(),
    );
  }
  #[cfg(test)]
  {
    let repo_docs = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs");
    if repo_docs.is_dir() {
      let mut entries = Vec::new();
      for entry in WalkDir::new(&repo_docs).sort_by_file_name() {
        let Ok(entry) = entry else {
          continue;
        };
        let path = entry.path();
        if has_hidden_component(path, &repo_docs) {
          continue;
        }
        if !entry.file_type().is_file() || path.extension().and_then(|v| v.to_str()) != Some("md") {
          continue;
        }
        if let (Ok(rel), Ok(content)) = (path.strip_prefix(&repo_docs), fs::read_to_string(path)) {
          let rel_str = rel.to_string_lossy().replace(std::path::MAIN_SEPARATOR, "/");
          entries.push((rel_str, content));
        }
      }
      return Some(entries);
    }
  }
  None
}

fn load_core_doc_sources() -> Result<CoreDocSources, String> {
  let embedded = load_embedded_guide_entries();
  let mut entries = Vec::new();
  let mut embedded_paths = HashSet::new();

  if let Some(embedded_docs) = &embedded {
    for (relative_path, content) in embedded_docs {
      embedded_paths.insert(relative_path.clone());
      entries.push(RawCoreDocEntry {
        relative_path: relative_path.clone(),
        content: content.clone(),
      });
    }
  }

  let mut unreadable_files = Vec::new();
  let external_docs_dir = match calcit_home_dir() {
    Ok(home_dir) => {
      let docs_dir = home_dir.join(".config/calcit/docs");
      docs_dir.exists().then_some(docs_dir)
    }
    Err(_) if embedded.is_some() => None,
    Err(err) => return Err(err),
  };

  if let Some(docs_dir) = external_docs_dir {
    for entry in WalkDir::new(&docs_dir).sort_by_file_name() {
      let entry = entry.map_err(|err| format!("Failed to walk documentation directory {docs_dir:?}: {err}"))?;
      let path = entry.path();
      if has_hidden_component(path, &docs_dir) {
        continue;
      }
      if !entry.file_type().is_file() || path.extension().and_then(|value| value.to_str()) != Some("md") {
        continue;
      }
      let relative_path = path
        .strip_prefix(&docs_dir)
        .map_err(|_| format!("Unable to make documentation path relative: {path:?}"))?
        .to_string_lossy()
        .replace(std::path::MAIN_SEPARATOR, "/");
      // Version-matched embedded docs take precedence over an older external clone
      // on the same relative path, while custom external pages are preserved.
      if embedded_paths.contains(&relative_path) {
        continue;
      }
      match fs::read_to_string(path) {
        Ok(content) => entries.push(RawCoreDocEntry { relative_path, content }),
        Err(err) => unreadable_files.push((relative_path, err.to_string())),
      }
    }
  } else if embedded.is_none() {
    let _ = get_guidebook_dir()?;
  }

  entries.sort_by(|left, right| left.relative_path.cmp(&right.relative_path));
  Ok(CoreDocSources { entries, unreadable_files })
}

fn load_guidebook_docs() -> Result<Vec<GuideDoc>, String> {
  let sources = load_core_doc_sources()?;
  if let Some((path, err)) = sources.unreadable_files.first() {
    return Err(format!("Failed to read file {path:?}: {err}"));
  }
  let mut guide_docs = Vec::with_capacity(sources.entries.len());
  for entry in sources.entries {
    let filename = Path::new(&entry.relative_path)
      .file_name()
      .and_then(|s| s.to_str())
      .unwrap_or("unknown")
      .to_string();
    guide_docs.push(parse_guide_doc(filename, entry.relative_path, &entry.content, GuideDocScope::Core)?);
  }
  Ok(guide_docs)
}

fn load_module_docs_from_dir(modules_dir: &Path, module_filter: Option<&str>) -> Result<Vec<GuideDoc>, String> {
  let mut docs = Vec::new();
  let mut seen_modules = HashSet::new();

  for entry in fs::read_dir(modules_dir).map_err(|e| format!("Failed to read modules directory {modules_dir:?}: {e}"))? {
    let entry = entry.map_err(|e| format!("Failed to read modules directory entry: {e}"))?;
    let path = entry.path();
    if !path.is_dir() {
      continue;
    }

    let module_name = match path.file_name().and_then(|s| s.to_str()) {
      Some(name) if !name.starts_with('.') => name.to_string(),
      _ => continue,
    };

    if let Some(filter) = module_filter
      && module_name != filter
    {
      continue;
    }

    seen_modules.insert(module_name.clone());
    let scope = GuideDocScope::Module(module_name.clone());

    let agents_path = path.join("Agents.md");
    if agents_path.exists() {
      let raw_content = fs::read_to_string(&agents_path).map_err(|e| format!("Failed to read file {agents_path:?}: {e}"))?;
      let agents_doc_path = format!("{module_name}/Agents.md");
      docs.push(parse_guide_doc(
        "Agents.md".to_string(),
        agents_doc_path,
        &raw_content,
        scope.clone(),
      )?);
    }

    let docs_path = path.join("docs");
    if docs_path.exists() {
      visit_markdown_dir(&docs_path, &path, &mut docs, &scope)?;
    }
  }

  if let Some(filter) = module_filter
    && !seen_modules.contains(filter)
  {
    return Err(format!(
      "Module '{filter}' not found under {modules_dir:?}. Run `caps` to materialize the current project's .calcit/modules/ view."
    ));
  }

  Ok(docs)
}

fn load_module_docs(module_filter: Option<&str>) -> Result<Vec<GuideDoc>, String> {
  let project_root = std::env::current_dir().map_err(|e| format!("Unable to get current directory: {e}"))?;
  load_module_docs_for_project(&project_root, module_filter)
}

fn load_module_docs_for_project(project_root: &Path, module_filter: Option<&str>) -> Result<Vec<GuideDoc>, String> {
  let modules_dir = calcit_core::project_module_folder(project_root);
  load_module_docs_from_dir(&modules_dir, module_filter)
}

fn collect_docs_for_query(module_filter: Option<&str>) -> Result<Vec<GuideDoc>, String> {
  let mut docs = if module_filter.is_some() {
    load_module_docs(module_filter)?
  } else {
    load_guidebook_docs()?
  };
  docs.sort_by(|a, b| a.path.cmp(&b.path));
  Ok(docs)
}

fn list_doc_scopes() -> Result<Vec<String>, String> {
  let project_root = std::env::current_dir().map_err(|e| format!("Unable to get current directory: {e}"))?;
  list_doc_scopes_for_project(&project_root)
}

fn list_doc_scopes_for_project(project_root: &Path) -> Result<Vec<String>, String> {
  let modules_dir = calcit_core::project_module_folder(project_root);
  list_doc_scopes_from_dir(&modules_dir)
}

fn list_doc_scopes_from_dir(modules_dir: &Path) -> Result<Vec<String>, String> {
  let mut scopes = vec!["calcit".to_string()];

  let read_dir = match fs::read_dir(modules_dir) {
    Ok(entries) => entries,
    Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(scopes),
    Err(err) => return Err(format!("Failed to read modules directory {modules_dir:?}: {err}")),
  };

  for entry in read_dir {
    let entry = entry.map_err(|e| format!("Failed to read modules directory entry: {e}"))?;
    let path = entry.path();
    if !path.is_dir() {
      continue;
    }

    if let Some(name) = path.file_name().and_then(|s| s.to_str())
      && !name.starts_with('.')
    {
      scopes.push(name.to_string());
    }
  }

  scopes.sort();
  scopes.dedup();
  Ok(scopes)
}

fn score_metadata_hit(doc: &GuideDoc, keyword_lower: &str) -> (usize, bool) {
  let mut score = 0;
  let mut matched = false;

  if let Some(title) = &doc.frontmatter.title {
    accumulate_match_score(&mut score, &mut matched, title, keyword_lower, 240, 160);
  }

  if let Some(summary) = &doc.frontmatter.summary {
    accumulate_match_score(&mut score, &mut matched, summary, keyword_lower, 200, 130);
  }

  for alias in &doc.frontmatter.aliases {
    accumulate_match_score(&mut score, &mut matched, alias, keyword_lower, 220, 120);
  }

  for entry in &doc.frontmatter.entry_for {
    accumulate_match_score(&mut score, &mut matched, entry, keyword_lower, 180, 90);
  }

  for code_ref in &doc.frontmatter.code_refs {
    accumulate_match_score(&mut score, &mut matched, code_ref, keyword_lower, 240, 130);
  }

  (score, matched)
}

fn score_doc_shape(doc: &GuideDoc) -> isize {
  let kind_score = match doc.frontmatter.kind.as_deref() {
    Some("reference") => 18,
    Some("guide") => 14,
    Some("hub") => 8,
    Some("agent") => 4,
    Some("spec") => -6,
    Some(_) | None => 0,
  };

  let category_score = match doc.frontmatter.category.as_deref() {
    Some("run") | Some("features") | Some("installation") | Some("data") | Some("intro") => 4,
    Some("docs") => -2,
    Some(_) | None => 0,
  };

  let scope_score = match (&doc.scope, doc.frontmatter.scope.as_deref()) {
    (GuideDocScope::Module(_), Some("module")) => 4,
    (GuideDocScope::Core, Some("core")) => 2,
    _ => 0,
  };

  kind_score + category_score + scope_score
}

fn score_search_hit(doc: &GuideDoc, lines: &[&str], keyword_lower: &str, matching_lines: &[usize]) -> usize {
  let (mut score, _) = score_metadata_hit(doc, keyword_lower);
  score = score.saturating_add_signed(score_doc_shape(doc));
  score += match_score(&doc.filename, keyword_lower, 140, 80);
  score += match_score(&doc.path, keyword_lower, 120, 36);

  // Cap plain body-line accumulation so long changelogs cannot drown out
  // canonical guides matched by title, heading, alias, or `code_refs`.
  const MAX_BODY_LINE_SCORE: usize = 60;
  let mut body_line_score: usize = 0;

  for line_index in matching_lines {
    let line = lines[*line_index];
    let lower = line.to_lowercase();
    let trimmed = line.trim_start();
    let trimmed_lower = lower.trim_start();

    if trimmed.starts_with('#') {
      score += 48;
      if trimmed_lower == keyword_lower {
        score += 36;
      }
      if trimmed_lower.starts_with(keyword_lower) {
        score += 18;
      }
      if lower.contains(&format!("`{keyword_lower}`")) {
        score += 14;
      }
      if *line_index < 40 {
        score += 6;
      }
    } else {
      let mut line_score = 10;
      if trimmed_lower == keyword_lower {
        line_score += 36;
      }
      if trimmed_lower.starts_with(keyword_lower) {
        line_score += 18;
      }
      if lower.contains(&format!("`{keyword_lower}`")) {
        line_score += 14;
      }
      if *line_index < 40 {
        line_score += 6;
      }
      let remaining = MAX_BODY_LINE_SCORE.saturating_sub(body_line_score);
      let added = line_score.min(remaining);
      body_line_score += added;
      score += added;
    }
  }

  score
}

fn find_best_matching_section(content: &str, keyword_lower: &str, matching_lines: &[usize]) -> Option<String> {
  let sections = build_heading_sections(content);
  if sections.is_empty() {
    return None;
  }

  if let Some(section) = sections
    .iter()
    .filter(|section| section.title.to_lowercase().contains(keyword_lower))
    .max_by(|left, right| {
      let left_exact = left.title.to_lowercase() == keyword_lower;
      let right_exact = right.title.to_lowercase() == keyword_lower;
      left_exact
        .cmp(&right_exact)
        .then_with(|| right.level.cmp(&left.level))
        .then_with(|| right.line.cmp(&left.line))
    })
  {
    return Some(section.title.clone());
  }

  if matching_lines.is_empty() {
    return None;
  }

  let mut counts: HashMap<usize, usize> = HashMap::new();
  for &line_idx in matching_lines {
    let line_num = line_idx + 1;
    // Prefer the most specific (deepest / latest-starting) section containing this line.
    if let Some((sec_idx, _)) = sections
      .iter()
      .enumerate()
      .filter(|(_, section)| section.line <= line_num && line_num <= section.content_end)
      .max_by(|(_, left), (_, right)| left.line.cmp(&right.line).then_with(|| left.level.cmp(&right.level)))
    {
      *counts.entry(sec_idx).or_insert(0) += 1;
    }
  }

  counts
    .into_iter()
    .max_by(|(left_idx, left_count), (right_idx, right_count)| {
      left_count
        .cmp(right_count)
        .then_with(|| sections[*left_idx].level.cmp(&sections[*right_idx].level))
        .then_with(|| sections[*right_idx].line.cmp(&sections[*left_idx].line))
    })
    .map(|(sec_idx, _)| sections[sec_idx].title.clone())
}

fn shell_quote_single(value: &str) -> String {
  if !value.contains('\'') {
    format!("'{value}'")
  } else {
    format!("'{}'", value.replace('\'', "'\\''"))
  }
}

fn format_docs_read_command(path: &str, section: Option<&str>, module_filter: Option<&str>) -> String {
  let mut parts = vec!["calcit docs read".to_string()];
  if let Some(module) = module_filter {
    parts.push(format!("--module {module}"));
  }
  parts.push(path.to_string());
  if let Some(heading) = section {
    parts.push(shell_quote_single(heading));
  }
  parts.join(" ")
}

fn merge_ranges(mut matching_ranges: Vec<(usize, usize)>) -> Vec<(usize, usize)> {
  matching_ranges.sort_by_key(|range| range.0);
  let mut merged_ranges: Vec<(usize, usize)> = Vec::new();

  for (start, end) in matching_ranges {
    if let Some(last) = merged_ranges.last_mut()
      && start <= last.1
    {
      last.1 = last.1.max(end);
      continue;
    }
    merged_ranges.push((start, end));
  }

  merged_ranges
}

fn collect_search_results(
  guide_docs: &[GuideDoc],
  keyword_lower: &str,
  context_lines: usize,
  filename_filter: Option<&str>,
) -> Vec<SearchResult> {
  let mut results = Vec::new();

  for (doc_index, doc) in guide_docs.iter().enumerate() {
    if doc.filename.to_uppercase().contains("SUMMARY") {
      continue;
    }

    if let Some(filter) = filename_filter
      && !doc.filename.contains(filter)
      && !doc.path.contains(filter)
    {
      continue;
    }

    let lines: Vec<&str> = doc.content.lines().collect();
    let mut matching_ranges: Vec<(usize, usize)> = Vec::new();
    let mut matching_lines: Vec<usize> = Vec::new();
    let (_, metadata_matched) = score_metadata_hit(doc, keyword_lower);

    for (line_num, line) in lines.iter().enumerate() {
      if line.to_lowercase().contains(keyword_lower) {
        let start = line_num.saturating_sub(context_lines);
        let end = (line_num + context_lines + 1).min(lines.len());
        matching_ranges.push((start, end));
        matching_lines.push(line_num);
      }
    }

    if matching_ranges.is_empty() && !metadata_matched {
      continue;
    }

    if matching_ranges.is_empty() {
      let preview_end = lines.len().min(context_lines.saturating_mul(2).max(6));
      if preview_end > 0 {
        matching_ranges.push((0, preview_end));
      }
    }

    results.push(SearchResult {
      doc_index,
      merged_ranges: merge_ranges(matching_ranges),
      score: score_search_hit(doc, &lines, keyword_lower, &matching_lines),
      matched_section: find_best_matching_section(&doc.content, keyword_lower, &matching_lines),
    });
  }

  results.sort_by(|a, b| {
    b.score
      .cmp(&a.score)
      .then_with(|| guide_docs[a.doc_index].path.cmp(&guide_docs[b.doc_index].path))
  });

  results
}

fn handle_scopes() -> Result<(), String> {
  let scopes = list_doc_scopes()?;

  println!("{}", "Available Documentation Scopes:".bold());
  println!("{}", "calcit".cyan().bold());

  for scope in scopes.iter().filter(|scope| scope.as_str() != "calcit") {
    println!("  {}", scope.cyan());
  }

  println!("\n{} {} scopes", "Total:".dimmed(), scopes.len());
  if command_guidance_enabled() {
    println!("{}", "Use 'calcit docs list' to list guidebook files in calcit.".dimmed());
    println!(
      "{}",
      "    Use 'calcit docs list --module <module>' to list files in an installed module.".dimmed()
    );
  }

  Ok(())
}

fn handle_search(
  keyword: &str,
  context_lines: usize,
  filename_filter: Option<&str>,
  module_filter: Option<&str>,
  summary_mode: bool,
) -> Result<(), String> {
  let guide_docs = collect_docs_for_query(module_filter)?;
  let keyword_lower = keyword.to_lowercase();

  let results = collect_search_results(&guide_docs, &keyword_lower, context_lines, filename_filter);

  for result in &results {
    let doc = &guide_docs[result.doc_index];

    // Build title with optional [Hub] marker
    let mut title = doc.display_title();
    if doc.frontmatter.kind.as_deref() == Some("hub") {
      title = format!("{} {}", "[Hub]", title);
    }
    println!("{} ({})", title.cyan().bold(), doc.path.dimmed());

    // Summary mode: show title, summary, best matching section, and a ready-to-run read command
    if summary_mode {
      if let Some(summary) = &doc.frontmatter.summary {
        println!("  {}", summary.dimmed());
      } else {
        println!("  {}", "(no summary)".dimmed());
      }
      if let Some(section) = &result.matched_section {
        println!("  {} {}", "Section:".dimmed(), section);
      }
      let read_cmd = format_docs_read_command(&doc.path, result.matched_section.as_deref(), module_filter);
      println!("  {} {}", "Read:".dimmed(), read_cmd.dimmed());
      println!();
      continue;
    }

    println!("{}", "-".repeat(60).dimmed());

    let lines: Vec<&str> = doc.content.lines().collect();
    for (start, end) in &result.merged_ranges {
      for (idx, line) in lines[*start..*end].iter().enumerate() {
        let line_num = *start + idx + 1;
        if line.to_lowercase().contains(&keyword_lower) {
          println!("{} {}", format!("{line_num:4}:").yellow(), line);
        } else {
          println!("{} {}", format!("{line_num:4}:").dimmed(), line.dimmed());
        }
      }
      println!();
    }
  }

  if results.is_empty() {
    println!("{}", "No matching content found.".yellow());
    if command_guidance_enabled() {
      println!(
        "{}",
        "Next: Try `calcit query schema <ns/def>`, `calcit query def <ns/def> --only examples`, `calcit docs list`, or `--module <name>`."
          .dimmed()
      );
    }
  } else if command_guidance_enabled() {
    if summary_mode {
      println!(
        "{}",
        "Tip: Omit --summary to see full context snippets. Use --context <num> for more context.".dimmed()
      );
    } else {
      println!(
        "{}",
        "Tip: Use --context <num> to show more context lines (e.g., 'calcit docs search <keyword> --context 20')".dimmed()
      );
    }
    println!(
      "{}",
      "    Use --filename <filename> to filter by filename. Use --module <name> to search module docs.".dimmed()
    );
  }

  Ok(())
}

fn handle_sections(filename: &str, module_filter: Option<&str>, with_lines: bool) -> Result<(), String> {
  let guide_docs = collect_docs_for_query(module_filter)?;
  let doc = find_doc_by_query(&guide_docs, filename)?;

  handle_read_content(ReadRenderOptions {
    display_title: &doc.display_title(),
    display_path: &doc.path,
    command_hint: "sections",
    no_match_error: "No sections found in document.",
    content: &doc.content,
    heading_queries: &[],
    include_subheadings: true,
    full: false,
    with_lines,
  })
}

fn handle_agents(
  heading_queries: &[String],
  include_subheadings: bool,
  full: bool,
  contract: bool,
  with_lines: bool,
  force_refresh: bool,
) -> Result<(), String> {
  if contract && (full || with_lines || !heading_queries.is_empty() || !include_subheadings) {
    return Err(
      "`calcit docs agents --contract` cannot be combined with headings, --full, --with-lines, or --no-subheadings".to_string(),
    );
  }
  let document = load_agents_document(force_refresh)?;
  if document.refreshed {
    println!("{}", format!("Refreshed remote Agents doc cache from: {AGENTS_DOC_URL}").dimmed());
  }
  let (frontmatter, content) = parse_doc_frontmatter(&document.content);
  validate_doc_frontmatter(&document.display_path, &frontmatter)?;
  let byte_len = content.len();
  let line_len = content.lines().count();

  if contract {
    let contract = extract_agent_mutation_contract(&document.content)?;
    println!("{} v{AGENT_MUTATION_CONTRACT_VERSION}", "Agent mutation contract:".dimmed());
    println!("{} {}", "Agent source:".dimmed(), document.display_path.cyan());
    println!("{} {}", "Agent contract digest:".dimmed(), contract.digest.cyan());
    println!(
      "{} {} bytes, {} lines",
      "Agent contract length:".dimmed(),
      contract.content.len().to_string().cyan(),
      contract.content.lines().count().to_string().cyan()
    );
    println!();
    print!("{}", contract.content);
    return Ok(());
  }

  println!("{} {}", "Agent source:".dimmed(), document.display_path.cyan());
  println!(
    "{} {} bytes, {} lines",
    "Agent length:".dimmed(),
    byte_len.to_string().cyan(),
    line_len.to_string().cyan()
  );

  handle_read_content(ReadRenderOptions {
    display_title: frontmatter.title.as_deref().unwrap_or("Agents.md"),
    display_path: &document.display_path,
    command_hint: "agents",
    no_match_error: "No heading matched in Agents.md. Run 'calcit docs agents' to list available headings.",
    content: &content,
    heading_queries,
    include_subheadings,
    full,
    with_lines,
  })
}

fn handle_read(
  filename: &str,
  heading_queries: &[String],
  include_subheadings: bool,
  full: bool,
  with_lines: bool,
  module_filter: Option<&str>,
) -> Result<(), String> {
  let guide_docs = collect_docs_for_query(module_filter)?;
  let doc = find_doc_by_query(&guide_docs, filename)?;
  let read_full = full || heading_queries.is_empty();
  let result = handle_read_content(ReadRenderOptions {
    display_title: &doc.display_title(),
    display_path: &doc.path,
    command_hint: "read",
    no_match_error: "No section matched in document.",
    content: &doc.content,
    heading_queries,
    include_subheadings,
    full: read_full,
    with_lines,
  });

  if result.is_err() && !heading_queries.is_empty() {
    return Err(format!(
      "No section matched: {}. Use 'calcit docs sections {filename}' to list available headings.",
      heading_queries.join(", ")
    ));
  }

  result
}

fn handle_read_lines(filename: &str, start: usize, lines_to_read: usize, module_filter: Option<&str>) -> Result<(), String> {
  let guide_docs = collect_docs_for_query(module_filter)?;
  let doc = find_doc_by_query(&guide_docs, filename)?;

  let all_lines: Vec<&str> = doc.content.lines().collect();
  let total_lines = all_lines.len();
  if start >= total_lines && start > 0 {
    return Err(format!(
      "`--start {start}` is past the end of `{}` ({total_lines} lines); use a start below {total_lines}.",
      doc.path
    ));
  }
  let end = start.saturating_add(lines_to_read).min(total_lines);

  println!("{} ({})", doc.display_title().cyan().bold(), doc.path.dimmed());
  println!("{}", "=".repeat(60).dimmed());

  for (idx, line) in all_lines[start..end].iter().enumerate() {
    let line_num = start + idx + 1;
    println!("{} {}", format!("{line_num:4}:").dimmed(), line);
  }

  println!();
  println!(
    "{}",
    format!("Lines {}-{} of {} (total {} lines)", start + 1, end, total_lines, total_lines).dimmed()
  );

  if end < total_lines {
    let remaining = total_lines - end;
    println!(
      "{}",
      format!("More content available ({remaining} lines remaining). Next start line: {end}.").yellow()
    );
  } else {
    println!("{}", "End of document.".green());
  }

  if command_guidance_enabled() {
    println!(
      "{}",
      "Tip: Use --start <start> --lines <lines> to read a specific range (e.g., 'calcit docs read file.md --start 20 --lines 30')"
        .dimmed()
    );
  }

  Ok(())
}

fn handle_list(module_filter: Option<&str>) -> Result<(), String> {
  let guide_docs = collect_docs_for_query(module_filter)?;
  let header = match module_filter {
    Some(module) => format!("Available Documentation Files for module {module}:"),
    None => "Available Documentation Files for calcit:".to_string(),
  };

  println!("{}", header.bold());

  let mut docs: Vec<&GuideDoc> = guide_docs.iter().collect();
  docs.sort_by_key(|d| &d.path);

  for doc in &docs {
    let preview = if doc.content.len() > 100 {
      format!("{}...", doc.content.lines().next().unwrap_or(""))
    } else {
      doc.content.lines().next().unwrap_or("").to_string()
    };

    println!("  {} - {}", doc.filename.cyan(), preview.dimmed());
  }

  println!("\n{} {} topics", "Total:".dimmed(), docs.len());
  if command_guidance_enabled() {
    println!(
      "{}",
      "Use 'calcit docs sections <filename>' to list headings in a document".dimmed()
    );
    println!(
      "{}",
      "    'calcit docs read <filename> <heading-keyword>' to read matched sections".dimmed()
    );
    println!("{}", "    'calcit docs read <filename>' to read the full document".dimmed());
    println!(
      "{}",
      "    'calcit docs read <filename> --start <start> --lines <lines>' for line-based reading".dimmed()
    );
    println!("{}", "    'calcit docs search <keyword>' to search content".dimmed());
  }

  Ok(())
}

#[cfg(test)]
#[path = "docs_tests.rs"]
mod tests;

/// Check mode for a cirru code block in markdown.
///
/// - `cirru`          → Run: parse + preprocess + eval
/// - `cirru.no-run`   → NoRun: parse + preprocess (type-check), skip eval
/// - `cirru.no-cli`   → NoCli: parse + preprocess only
/// - `cirru.no-check` → NoCheck: parse only (syntax validation)
/// - `cirru.edn`      → Edn: parse as EDN data (e.g. schema/config snippets), not Calcit code
#[derive(Debug, Clone, Copy, PartialEq)]
enum CirruCheckMode {
  Run,
  NoRun,
  NoCli,
  NoCheck,
  Edn,
}

fn cirru_fence_mode(fence: &str) -> Option<CirruCheckMode> {
  match fence {
    "```cirru" => Some(CirruCheckMode::Run),
    "```cirru.no-run" => Some(CirruCheckMode::NoRun),
    "```cirru.no-check" => Some(CirruCheckMode::NoCheck),
    "```cirru.cli" => Some(CirruCheckMode::NoCli),
    "```cirru.edn" => Some(CirruCheckMode::Edn),
    _ => None,
  }
}

impl std::fmt::Display for CirruCheckMode {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    match self {
      CirruCheckMode::Run => write!(f, "run"),
      CirruCheckMode::NoRun => write!(f, "no-run"),
      CirruCheckMode::NoCli => write!(f, "no-cli"),
      CirruCheckMode::NoCheck => write!(f, "no-check"),
      CirruCheckMode::Edn => write!(f, "edn"),
    }
  }
}

/// Extract cirru code blocks from markdown content.
/// Recognizes:  ```cirru  ```cirru.no-run  ```cirru.no-cli  ```cirru.no-check  ```cirru.edn
/// Returns (line_number, check_mode, code_content) triples.
fn extract_cirru_blocks(content: &str) -> Vec<(usize, CirruCheckMode, String)> {
  let mut blocks = Vec::new();
  let mut in_block = false;
  let mut in_non_cirru_block = false;
  let mut block_start_line = 0;
  let mut block_mode = CirruCheckMode::Run;
  let mut block_lines: Vec<&str> = Vec::new();

  for (idx, line) in content.lines().enumerate() {
    let trimmed = line.trim();
    if !in_block && !in_non_cirru_block && trimmed.starts_with("```") {
      if trimmed == "```cirru" {
        in_block = true;
        block_start_line = idx + 1;
        block_mode = CirruCheckMode::Run;
        block_lines.clear();
      } else if trimmed == "```cirru.no-run" {
        in_block = true;
        block_start_line = idx + 1;
        block_mode = CirruCheckMode::NoRun;
        block_lines.clear();
      } else if trimmed == "```cirru.no-check" {
        in_block = true;
        block_start_line = idx + 1;
        block_mode = CirruCheckMode::NoCheck;
        block_lines.clear();
      } else if trimmed == "```cirru.cli" {
        in_block = true;
        block_start_line = idx + 1;
        block_mode = CirruCheckMode::NoCli;
        block_lines.clear();
      } else if trimmed == "```cirru.edn" {
        in_block = true;
        block_start_line = idx + 1;
        block_mode = CirruCheckMode::Edn;
        block_lines.clear();
      } else {
        in_non_cirru_block = true;
      }
    } else if (in_block || in_non_cirru_block) && trimmed == "```" {
      if in_block && !block_lines.is_empty() {
        blocks.push((block_start_line, block_mode, block_lines.join("\n")));
      }
      in_block = false;
      in_non_cirru_block = false;
    } else if in_block {
      block_lines.push(line);
    }
  }

  blocks
}

#[derive(Debug)]
struct FormattedMarkdown {
  content: String,
  total_blocks: usize,
  changed_blocks: usize,
}

/// Format supported fenced Cirru blocks while retaining all Markdown text and fence labels.
///
/// The code inside each fence is parsed and rendered directly as a vector of
/// Cirru roots. This preserves a block containing multiple top-level forms,
/// unlike routing it through the JSON-based `cirru format` command.
fn format_markdown_cirru_blocks(content: &str) -> Result<FormattedMarkdown, String> {
  let line_ending = if content.contains("\r\n") { "\r\n" } else { "\n" };
  let mut output = String::with_capacity(content.len());
  let mut in_cirru_block = false;
  let mut format_cirru_block = false;
  let mut in_other_block = false;
  let mut block_start_line = 0;
  let mut code_lines: Vec<String> = Vec::new();
  let mut raw_code_lines: Vec<String> = Vec::new();
  let mut total_blocks = 0;
  let mut changed_blocks = 0;

  for (line_index, raw_line) in content.split_inclusive('\n').enumerate() {
    let line = raw_line.strip_suffix('\n').unwrap_or(raw_line);
    let line = line.strip_suffix('\r').unwrap_or(line);
    let trimmed = line.trim();

    if !in_cirru_block && !in_other_block && trimmed.starts_with("```") {
      if let Some(mode) = cirru_fence_mode(trimmed) {
        in_cirru_block = true;
        format_cirru_block = mode != CirruCheckMode::Edn;
        block_start_line = line_index + 2;
        code_lines.clear();
        raw_code_lines.clear();
      } else {
        in_other_block = true;
      }
      output.push_str(raw_line);
    } else if (in_cirru_block || in_other_block) && trimmed == "```" {
      if in_cirru_block {
        total_blocks += 1;
        if format_cirru_block {
          let source = code_lines.join("\n");
          let nodes = cirru_parser::parse(&source)
            .map_err(|error| format!("Failed to parse Cirru block starting at line {block_start_line}: {error}"))?;
          let formatted = cirru_parser::format(&nodes, true.into())
            .map_err(|error| format!("Failed to format Cirru block starting at line {block_start_line}: {error}"))?;
          let canonical = formatted.trim();
          if source != canonical {
            changed_blocks += 1;
          }
          if !canonical.is_empty() {
            for formatted_line in canonical.split('\n') {
              output.push_str(formatted_line);
              output.push_str(line_ending);
            }
          }
        } else {
          for raw_code_line in &raw_code_lines {
            output.push_str(raw_code_line);
          }
        }
      }
      in_cirru_block = false;
      format_cirru_block = false;
      in_other_block = false;
      output.push_str(raw_line);
    } else if in_cirru_block {
      code_lines.push(line.to_string());
      raw_code_lines.push(raw_line.to_string());
    } else {
      output.push_str(raw_line);
    }
  }

  if in_cirru_block {
    return Err(format!("Unclosed Cirru code block starting at line {block_start_line}"));
  }

  Ok(FormattedMarkdown {
    content: output,
    total_blocks,
    changed_blocks,
  })
}

fn handle_format_md(file_path: &str, check: bool) -> Result<(), String> {
  let content = fs::read_to_string(file_path).map_err(|error| format!("Failed to read file '{file_path}': {error}"))?;
  let formatted = format_markdown_cirru_blocks(&content)?;

  if check {
    if formatted.changed_blocks == 0 {
      println!(
        "{}  {} Cirru blocks already canonical  {}",
        file_path.cyan(),
        formatted.total_blocks,
        "✓".green()
      );
      return Ok(());
    }
    return Err(format!(
      "{} Cirru block(s) in '{file_path}' need formatting. Run `calcit docs format-md {file_path}`.",
      formatted.changed_blocks
    ));
  }

  if formatted.changed_blocks == 0 {
    println!(
      "{}  {} Cirru blocks already canonical  {}",
      file_path.cyan(),
      formatted.total_blocks,
      "✓".green()
    );
    return Ok(());
  }

  let staged = stage_atomic_file(Path::new(file_path), formatted.content.as_bytes(), "Markdown")?;
  staged.commit()?;
  println!(
    "{}  formatted {} of {} Cirru blocks  {}",
    file_path.cyan(),
    formatted.changed_blocks,
    formatted.total_blocks,
    "✓".green()
  );
  Ok(())
}

fn ensure_runtime_initialized() {
  static RUNTIME_INIT: Once = Once::new();
  RUNTIME_INIT.call_once(|| {
    calcit_core::builtins::effects::init_effects_states();
    #[cfg(not(target_arch = "wasm32"))]
    crate::injection::inject_platform_apis();
  });
}

fn collect_check_md_module_paths(entry: &str, deps: &[String]) -> Result<Vec<String>, String> {
  let snapshot = load_entry_snapshot_for_check_md(entry)?;
  let mut module_paths = snapshot.active_entry()?.modules.clone();
  module_paths.extend(deps.iter().cloned());

  let mut seen_modules: HashSet<String> = HashSet::new();
  module_paths.retain(|module_path| seen_modules.insert(module_path.to_owned()));
  Ok(module_paths)
}

pub(crate) fn load_entry_snapshot_for_check_md(entry: &str) -> Result<snapshot::Snapshot, String> {
  let resolved_entry = Path::new(entry);
  calcit_core::validate_snapshot_path(resolved_entry)?;
  let mut content =
    fs::read_to_string(resolved_entry).map_err(|e| format!("Failed to read entry file '{}': {e}", resolved_entry.display()))?;
  util::string::strip_shebang(&mut content);
  let data = cirru_edn::parse(&content).map_err(|e| format!("Failed to parse entry file '{}': {e}", resolved_entry.display()))?;
  snapshot::load_snapshot_data(&data, &resolved_entry.display().to_string())
}

fn load_shared_files_for_check_md(entry: &str, deps: &[String]) -> Result<HashMap<String, snapshot::FileInSnapShot>, String> {
  ensure_runtime_initialized();

  let entry_path = PathBuf::from(entry);
  let base_dir = entry_path.parent().unwrap_or_else(|| Path::new("."));
  let module_folder = calcit_core::project_module_folder(base_dir);
  let module_paths = collect_check_md_module_paths(entry, deps)?;

  let mut shared_files: HashMap<String, snapshot::FileInSnapShot> = HashMap::new();

  for module_path in &module_paths {
    let module_data = calcit_core::load_module(module_path, base_dir, &module_folder)?;
    for (k, v) in &module_data.files {
      if let Some(existing) = shared_files.get(k) {
        if existing == v {
          continue;
        }
        return Err(format!(
          "namespace `{k}` conflicts with existing content when loading module `{module_path}`"
        ));
      }
      shared_files.insert(k.to_owned(), v.to_owned());
    }
  }

  let core_snapshot = calcit_core::load_core_snapshot()?;
  for (k, v) in core_snapshot.files {
    shared_files.insert(k, v);
  }

  Ok(shared_files)
}

fn build_entries_from_snapshot(snapshot: &snapshot::Snapshot) -> Result<ProgramEntries, String> {
  let selected_entry = snapshot.active_entry()?;
  let config_init = selected_entry.init_fn.to_string();
  let config_reload = selected_entry.reload_fn.to_string();
  let (init_ns, init_def) = util::string::extract_ns_def(&config_init)?;
  let (reload_ns, reload_def) = util::string::extract_ns_def(&config_reload)?;

  Ok(ProgramEntries {
    init_fn: Arc::from(config_init),
    reload_fn: Arc::from(config_reload),
    init_def: Arc::from(init_def),
    init_ns: Arc::from(init_ns),
    reload_ns: Arc::from(reload_ns),
    reload_def: Arc::from(reload_def),
  })
}

fn prepare_program_for_snippet(
  entry: &str,
  shared_files: &HashMap<String, snapshot::FileInSnapShot>,
  code: &str,
) -> Result<ProgramEntries, String> {
  ensure_runtime_initialized();

  // `check-md` runs many snippets in one process; clear stale runtime/compiled
  // state so each block is evaluated from the freshly built app.main snapshot.
  program::clear_runtime_caches_for_reload(Arc::from("app.main"), Arc::from("app.main"), true)?;

  let mut snapshot = load_entry_snapshot_for_check_md(entry).map_err(|e| format!("check-md: failed to load entry `{entry}`: {e}"))?;
  let mut project_namespaces = snapshot.files.keys().cloned().collect::<HashSet<_>>();
  let main_file = snapshot::create_file_from_snippet(code)?;

  for (k, v) in shared_files {
    snapshot.files.insert(k.to_owned(), v.to_owned());
  }
  // Insert snippet last so loaded modules cannot overwrite the markdown block under test.
  snapshot.files.insert(String::from("app.main"), main_file);
  project_namespaces.insert(String::from("app.main"));
  runner::preprocess::set_project_namespaces(&project_namespaces);

  let base_dir = Path::new(entry).parent().unwrap_or_else(|| Path::new("."));
  program::configure_include_base_dir(Some(base_dir.to_path_buf()));
  {
    let mut prgm = program::PROGRAM_CODE_DATA.write().map_err(|_| "open program data".to_string())?;
    *prgm = program::extract_program_data(&snapshot)?;
  }

  let check_warnings: &RefCell<Vec<LocatedWarning>> = &RefCell::new(vec![]);
  runner::preprocess::ensure_ns_def_compiled(
    calcit_core::calcit::CORE_NS,
    calcit_core::calcit::BUILTIN_IMPLS_ENTRY,
    check_warnings,
    &CallStackList::default(),
  )
  .map_err(|e| e.msg)?;

  let mut entries = build_entries_from_snapshot(&snapshot)?;
  // Snippet is always mounted at `app.main`; override the project's init/reload
  // entries so run_eval_in_process calls app.main/main! rather than the project
  // entry (which may require JS-only APIs, a running server, etc.).
  entries.init_ns = Arc::from("app.main");
  entries.init_def = Arc::from("main!");
  entries.init_fn = Arc::from("|app.main/main!");
  entries.reload_fn = Arc::from("|app.main/reload!");
  entries.reload_ns = Arc::from("app.main");
  entries.reload_def = Arc::from("reload!");
  Ok(entries)
}

fn run_check_only_in_process(entries: &ProgramEntries) -> Result<(), String> {
  let check_warnings: &RefCell<Vec<LocatedWarning>> = &RefCell::new(vec![]);

  let compile_entry_def = |ns: &Arc<str>, def: &Arc<str>| {
    runner::preprocess::ensure_ns_def_compiled(ns, def, check_warnings, &CallStackList::default()).map_err(|failure| failure.msg)
  };

  // `prepare_program_for_snippet` always injects the markdown block as `app.main`.
  // Prefer checking those defs so entry init/reload from the loaded project do not
  // shadow snippet validation when they compile successfully.
  let snippet_targets: Vec<(Arc<str>, Arc<str>)> = {
    let program_data = program::PROGRAM_CODE_DATA.read().map_err(|_| "open program data".to_string())?;
    program_data
      .get("app.main")
      .map(|file_data| {
        file_data
          .defs
          .keys()
          .map(|def_name| (Arc::from("app.main"), def_name.to_owned()))
          .collect()
      })
      .unwrap_or_default()
  };

  if !snippet_targets.is_empty() {
    for (ns_name, def_name) in snippet_targets {
      compile_entry_def(&ns_name, &def_name).map_err(|e| format!("compile {ns_name}/{def_name}: {e}"))?;
    }
  } else {
    let entry_check =
      compile_entry_def(&entries.init_ns, &entries.init_def).and_then(|_| compile_entry_def(&entries.reload_ns, &entries.reload_def));

    if let Err(entry_err) = entry_check {
      if entry_err.contains("unknown ns/def in program") {
        let targets: Vec<(Arc<str>, Arc<str>)> = {
          let program_data = program::PROGRAM_CODE_DATA.read().map_err(|_| "open program data".to_string())?;
          let mut pairs: Vec<(Arc<str>, Arc<str>)> = Vec::new();
          for (ns_name, file_data) in &*program_data {
            if ns_name.starts_with("app.") {
              for def_name in file_data.defs.keys() {
                pairs.push((ns_name.to_owned(), def_name.to_owned()));
              }
            }
          }
          pairs
        };

        if targets.is_empty() {
          return Err(entry_err);
        }

        for (ns_name, def_name) in targets {
          compile_entry_def(&ns_name, &def_name)?;
        }
      } else {
        return Err(entry_err);
      }
    }
  }

  let warnings = check_warnings.borrow();
  if !warnings.is_empty() {
    let mut lines = vec![format!("Errors: ({} errors)", warnings.len())];
    lines.extend(warnings.iter().map(|w| w.to_string()));
    return Err(lines.join("\n"));
  }

  Ok(())
}

fn run_eval_in_process(entries: &ProgramEntries) -> Result<(), String> {
  match calcit_core::run_program_with_docs(entries.init_ns.to_owned(), entries.init_def.to_owned(), &[]) {
    Ok(_) => Ok(()),
    Err(e) => {
      let mut lines: Vec<String> = vec![];
      if !e.warnings.is_empty() {
        lines.push(format!("Errors: ({} errors)", e.warnings.len()));
        lines.extend(e.warnings.iter().map(|w| w.to_string()));
      }
      lines.push(format!("Error: {}", e.msg));
      Err(lines.join("\n"))
    }
  }
}

fn run_parse_only_in_process(code: &str) -> Result<(), String> {
  cirru_parser::parse(code)
    .map(|_| ())
    .map_err(|e| format!("Error: Failed to parse code snippet: {e}"))
}

fn run_edn_parse_only(code: &str) -> Result<(), String> {
  cirru_edn::parse(code)
    .map(|_| ())
    .map_err(|e| format!("Error: Failed to parse code snippet as EDN: {e}"))
}

struct QuietToolOutputGuard {
  previous: bool,
}

impl QuietToolOutputGuard {
  fn new(enabled: bool) -> Option<Self> {
    if enabled {
      let previous = calcit_core::quiet_tool_output();
      calcit_core::set_quiet_tool_output(true);
      Some(Self { previous })
    } else {
      None
    }
  }
}

impl Drop for QuietToolOutputGuard {
  fn drop(&mut self) {
    calcit_core::set_quiet_tool_output(self.previous);
  }
}

fn handle_check_md(file_path: &str, entry: &str, deps: &[String], quiet: bool, failures_only: bool) -> Result<(), String> {
  let content = fs::read_to_string(file_path).map_err(|e| format!("Failed to read file '{file_path}': {e}"))?;

  let blocks = extract_cirru_blocks(&content);

  if blocks.is_empty() {
    if !quiet && !failures_only {
      println!("{}", "No cirru code blocks found in the file.".yellow());
    }
    return Ok(());
  }

  let requires_calcit_context = blocks.iter().any(|(_, mode, _)| *mode != CirruCheckMode::Edn);
  if requires_calcit_context && !Path::new(entry).exists() {
    return Err(format!(
      "Snapshot file '{entry}' not found. Use --snapshot <file> to select an existing .cirru evaluation context."
    ));
  }

  // Always suppress tool output during check-md to avoid noise
  let _quiet_guard = QuietToolOutputGuard::new(true);
  let shared_files = if requires_calcit_context {
    load_shared_files_for_check_md(entry, deps)?
  } else {
    HashMap::new()
  };

  let mut passed = 0;
  let mut failed = 0;
  let total = blocks.len();
  let _run_count = blocks.iter().filter(|(_, mode, _)| *mode == CirruCheckMode::Run).count();
  let _no_run_count = blocks.iter().filter(|(_, mode, _)| *mode == CirruCheckMode::NoRun).count();
  let _no_cli_count = blocks.iter().filter(|(_, mode, _)| *mode == CirruCheckMode::NoCli).count();
  let _no_check_count = blocks.iter().filter(|(_, mode, _)| *mode == CirruCheckMode::NoCheck).count();
  let _edn_count = blocks.iter().filter(|(_, mode, _)| *mode == CirruCheckMode::Edn).count();
  let mut failure_details = String::new();

  for (line_num, mode, code) in &blocks {
    let preview: String = code.lines().next().unwrap_or("").chars().take(60).collect();
    let preview_suffix = if code.lines().count() > 1 || preview.len() >= 60 {
      "..."
    } else {
      ""
    };

    let mode_label = match mode {
      CirruCheckMode::Run => "",
      CirruCheckMode::NoRun => "[no-run] ",
      CirruCheckMode::NoCli => "[cli] ",
      CirruCheckMode::NoCheck => "[no-check] ",
      CirruCheckMode::Edn => "[edn] ",
    };

    let check_result = match mode {
      CirruCheckMode::Run => prepare_program_for_snippet(entry, &shared_files, code).and_then(|entries| run_eval_in_process(&entries)),
      CirruCheckMode::NoRun | CirruCheckMode::NoCli => {
        prepare_program_for_snippet(entry, &shared_files, code).and_then(|entries| run_check_only_in_process(&entries))
      }
      CirruCheckMode::NoCheck => run_parse_only_in_process(code),
      CirruCheckMode::Edn => run_edn_parse_only(code),
    };

    if check_result.is_ok() {
      passed += 1;
    } else {
      failed += 1;
      let stderr = check_result
        .as_ref()
        .err()
        .cloned()
        .unwrap_or_else(|| "Error: Unknown error".to_string());
      failure_details.push_str(&format!(
        "  {} L{}: {}{}{}\n",
        "✗".red(),
        format!("{line_num}").yellow(),
        mode_label,
        preview,
        preview_suffix
      ));
      for line in stderr.lines() {
        if !line.trim().is_empty() {
          failure_details.push_str(&format!("    {}\n", line.red()));
        }
      }
    }
  }

  if !quiet && !failures_only {
    // One-line per file summary for success, detailed for failures
    if failed == 0 && !quiet {
      println!("{}  {} blocks, {} passed  {}", file_path.cyan(), total, passed, "✓".green());
    }
  }

  if failed > 0 {
    if !failures_only {
      println!(
        "{}  {} blocks, {} passed, {} failed  {}",
        file_path.cyan(),
        total,
        passed,
        failed,
        "✗".red()
      );
    } else {
      // In failures-only mode, just print the file name and failure details
      println!("{}  {} blocks, {} passed, {} failed", file_path.cyan(), total, passed, failed);
    }
    print!("{failure_details}");
  }

  let summary = format!("Results: {total} blocks, {passed} passed, {failed} failed");
  if failed > 0 {
    if !quiet && !failures_only {
      println!("{}", summary.red().bold());
    }
    Err(format!("check-md failed: {summary}\n{failure_details}"))
  } else if quiet || failures_only {
    Ok(())
  } else {
    println!("{}", summary.green().bold());
    Ok(())
  }
}
