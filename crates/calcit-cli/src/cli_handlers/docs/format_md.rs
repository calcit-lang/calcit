//! `calcit docs format-md` handler for canonicalizing fenced Cirru blocks in Markdown.

use colored::Colorize;
use std::fs;
use std::path::Path;

use super::check_md::{CirruCheckMode, cirru_fence_mode};
use crate::cli_handlers::atomic_write::stage_atomic_file;
use crate::cli_handlers::stdout::cli_println as println;

#[derive(Debug)]
pub(super) struct FormattedMarkdown {
  pub(super) content: String,
  pub(super) total_blocks: usize,
  pub(super) changed_blocks: usize,
}

/// Format supported fenced Cirru blocks while retaining all Markdown text and fence labels.
///
/// The code inside each fence is parsed and rendered directly as a vector of
/// Cirru roots. This preserves a block containing multiple top-level forms,
/// unlike routing it through the JSON-based `cirru format` command.
pub(super) fn format_markdown_cirru_blocks(content: &str) -> Result<FormattedMarkdown, String> {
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

pub(super) fn handle_format_md(file_path: &str, check: bool) -> Result<(), String> {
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
