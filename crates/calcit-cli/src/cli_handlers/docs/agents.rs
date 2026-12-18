//! `calcit docs agents` handler and mutation contract extraction.

use colored::Colorize;
use md5::{Digest, Md5};
use std::fs;
use std::path::PathBuf;

use super::frontmatter::{parse_doc_frontmatter, validate_doc_frontmatter};
use super::loader::calcit_home_dir;
use super::read::{ReadRenderOptions, handle_read_content};
use crate::cli_handlers::markdown_read::build_heading_sections;
use crate::cli_handlers::stdout::{cli_print as print, cli_println as println};

const AGENTS_DOC_URL: &str = "https://repo.calcit-lang.org/calcit/docs/CalcitAgent.md";
pub(super) const AGENT_MUTATION_CONTRACT_VERSION: u32 = 1;
const AGENT_MUTATION_CONTRACT_HEADING: &str = "Mutation contract v1";

pub(super) struct AgentsDocument {
  pub(super) content: String,
  pub(super) display_path: String,
  pub(super) refreshed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct AgentMutationContract {
  pub(super) content: String,
  pub(super) digest: String,
}

pub(super) fn extract_agent_mutation_contract(content: &str) -> Result<AgentMutationContract, String> {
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

pub(super) fn load_agents_document(force_refresh: bool) -> Result<AgentsDocument, String> {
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

pub(super) fn handle_agents(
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
