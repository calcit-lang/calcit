//! Handlers for listing scopes/files and reading documentation sections or line ranges.

use colored::Colorize;

use super::frontmatter::GuideDoc;
use super::loader::{collect_docs_for_query, list_doc_scopes};
use super::search::find_doc_by_query;
use crate::cli_handlers::markdown_read::{RenderMarkdownOptions, render_markdown_sections};
use crate::cli_handlers::stdout::cli_println as println;
use crate::cli_handlers::tips::command_guidance_enabled;

pub(super) struct ReadRenderOptions<'a> {
  pub(super) display_title: &'a str,
  pub(super) display_path: &'a str,
  pub(super) command_hint: &'a str,
  pub(super) no_match_error: &'a str,
  pub(super) content: &'a str,
  pub(super) heading_queries: &'a [String],
  pub(super) include_subheadings: bool,
  pub(super) full: bool,
  pub(super) with_lines: bool,
}

pub(super) fn handle_read_content(options: ReadRenderOptions<'_>) -> Result<(), String> {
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

pub(super) fn handle_scopes() -> Result<(), String> {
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

pub(super) fn handle_sections(filename: &str, module_filter: Option<&str>, with_lines: bool) -> Result<(), String> {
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

pub(super) fn handle_read(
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

pub(super) fn handle_read_lines(filename: &str, start: usize, lines_to_read: usize, module_filter: Option<&str>) -> Result<(), String> {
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

pub(super) fn handle_list(module_filter: Option<&str>) -> Result<(), String> {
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
