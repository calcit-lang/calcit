//! Documentation search, ranking, and query matching.

use colored::Colorize;
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};

use super::frontmatter::{GuideDoc, GuideDocScope};
use super::loader::{collect_all_docs_for_query, collect_docs_for_query};
use crate::cli_handlers::markdown_read::build_heading_sections;
use crate::cli_handlers::stdout::cli_println as println;
use crate::cli_handlers::structured_output::StructuredOutputFormat;
use crate::cli_handlers::tips::command_guidance_enabled;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SearchResult {
  pub(super) doc_index: usize,
  pub(super) merged_ranges: Vec<(usize, usize)>,
  pub(super) score: usize,
  pub(super) matched_section: Option<String>,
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

pub(super) fn score_doc_query(doc: &GuideDoc, query_lower: &str) -> usize {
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

pub(super) fn find_doc_by_query<'a>(guide_docs: &'a [GuideDoc], query: &str) -> Result<&'a GuideDoc, String> {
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

pub(super) fn score_doc_shape(doc: &GuideDoc) -> isize {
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

pub(super) fn format_docs_read_command(path: &str, section: Option<&str>, module_filter: Option<&str>) -> String {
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

pub(super) fn collect_search_results(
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

#[derive(Debug, Serialize)]
struct DocsSearchEnvelope {
  schema_version: u32,
  command: &'static str,
  data: DocsSearchData,
}

#[derive(Debug, Serialize)]
struct DocsSearchData {
  query: String,
  all_scopes: bool,
  scopes_searched: Vec<String>,
  total_matches: usize,
  groups: Vec<DocsSearchScopeGroup>,
}

#[derive(Debug, Serialize)]
struct DocsSearchScopeGroup {
  scope: String,
  match_count: usize,
  matches: Vec<DocsSearchMatchEntry>,
}

#[derive(Debug, Serialize)]
struct DocsSearchMatchEntry {
  scope: String,
  path: String,
  title: String,
  summary: Option<String>,
  score: usize,
  matched_section: Option<String>,
  read_command: String,
  snippets: Vec<DocsSearchSnippet>,
}

#[derive(Debug, Serialize)]
struct DocsSearchSnippet {
  start_line: usize,
  end_line: usize,
  lines: Vec<String>,
}

fn group_results_by_scope<'a>(guide_docs: &'a [GuideDoc], results: &'a [SearchResult]) -> Vec<(String, Vec<&'a SearchResult>)> {
  let mut core_hits: Vec<&'a SearchResult> = Vec::new();
  let mut module_hits: BTreeMap<String, Vec<&'a SearchResult>> = BTreeMap::new();

  for result in results {
    let doc = &guide_docs[result.doc_index];
    match &doc.scope {
      GuideDocScope::Core => core_hits.push(result),
      GuideDocScope::Module(module) => module_hits.entry(module.clone()).or_default().push(result),
    }
  }

  let mut groups = Vec::new();
  if !core_hits.is_empty() {
    groups.push(("calcit".to_owned(), core_hits));
  }
  for (module, hits) in module_hits {
    groups.push((module, hits));
  }
  groups
}

fn print_single_result_human(
  doc: &GuideDoc,
  result: &SearchResult,
  keyword_lower: &str,
  summary_mode: bool,
  module_for_read: Option<&str>,
) {
  let mut title = doc.display_title();
  if doc.frontmatter.kind.as_deref() == Some("hub") {
    title = format!("{} {}", "[Hub]", title);
  }
  println!("{} ({})", title.cyan().bold(), doc.path.dimmed());

  if summary_mode {
    if let Some(summary) = &doc.frontmatter.summary {
      println!("  {}", summary.dimmed());
    } else {
      println!("  {}", "(no summary)".dimmed());
    }
    if let Some(section) = &result.matched_section {
      println!("  {} {}", "Section:".dimmed(), section);
    }
    let read_cmd = format_docs_read_command(&doc.path, result.matched_section.as_deref(), module_for_read);
    println!("  {} {}", "Read:".dimmed(), read_cmd.dimmed());
    println!();
    return;
  }

  println!("{}", "-".repeat(60).dimmed());

  let lines: Vec<&str> = doc.content.lines().collect();
  for (start, end) in &result.merged_ranges {
    for (idx, line) in lines[*start..*end].iter().enumerate() {
      let line_num = *start + idx + 1;
      if line.to_lowercase().contains(keyword_lower) {
        println!("{} {}", format!("{line_num:4}:").yellow(), line);
      } else {
        println!("{} {}", format!("{line_num:4}:").dimmed(), line.dimmed());
      }
    }
    println!();
  }
}

fn build_structured_search_envelope(
  keyword: &str,
  all_scopes: bool,
  scopes_searched: Vec<String>,
  guide_docs: &[GuideDoc],
  results: &[SearchResult],
  summary_mode: bool,
) -> DocsSearchEnvelope {
  let grouped = group_results_by_scope(guide_docs, results);
  let groups = grouped
    .into_iter()
    .map(|(scope, hits)| {
      let matches = hits
        .into_iter()
        .map(|result| {
          let doc = &guide_docs[result.doc_index];
          let module_for_read = doc.scope.module_name();
          let snippets = if summary_mode {
            Vec::new()
          } else {
            let lines: Vec<&str> = doc.content.lines().collect();
            result
              .merged_ranges
              .iter()
              .map(|(start, end)| DocsSearchSnippet {
                start_line: start + 1,
                end_line: *end,
                lines: lines[*start..*end].iter().map(|line| (*line).to_owned()).collect(),
              })
              .collect()
          };

          DocsSearchMatchEntry {
            scope: scope.clone(),
            path: doc.path.clone(),
            title: doc.frontmatter.title.clone().unwrap_or_else(|| doc.filename.clone()),
            summary: doc.frontmatter.summary.clone(),
            score: result.score,
            matched_section: result.matched_section.clone(),
            read_command: format_docs_read_command(&doc.path, result.matched_section.as_deref(), module_for_read),
            snippets,
          }
        })
        .collect::<Vec<_>>();

      DocsSearchScopeGroup {
        scope,
        match_count: matches.len(),
        matches,
      }
    })
    .collect();

  DocsSearchEnvelope {
    schema_version: 1,
    command: "docs.search",
    data: DocsSearchData {
      query: keyword.to_owned(),
      all_scopes,
      scopes_searched,
      total_matches: results.len(),
      groups,
    },
  }
}

pub(super) fn handle_search(
  keyword: &str,
  context_lines: usize,
  filename_filter: Option<&str>,
  module_filter: Option<&str>,
  all_scopes: bool,
  summary_mode: bool,
  raw_format: &str,
) -> Result<(), String> {
  if all_scopes && module_filter.is_some() {
    return Err(
      "Cannot combine `--all` with `--module`. Use `--all` to search all scopes or `--module <name>` for one module.".to_owned(),
    );
  }

  let output_format = StructuredOutputFormat::parse(raw_format, "docs search")?;
  let (scopes_searched, guide_docs) = if all_scopes {
    collect_all_docs_for_query()?
  } else {
    let docs = collect_docs_for_query(module_filter)?;
    let scope = module_filter.unwrap_or("calcit").to_owned();
    (vec![scope], docs)
  };
  let keyword_lower = keyword.to_lowercase();

  let results = collect_search_results(&guide_docs, &keyword_lower, context_lines, filename_filter);

  if output_format != StructuredOutputFormat::Human {
    let envelope = build_structured_search_envelope(keyword, all_scopes, scopes_searched, &guide_docs, &results, summary_mode);
    let value = serde_json::to_value(&envelope).map_err(|e| format!("Failed to serialize docs.search output: {e}"))?;
    return output_format.print_value(&value);
  }

  if all_scopes {
    let groups = group_results_by_scope(&guide_docs, &results);
    for (scope, hits) in groups {
      let match_word = if hits.len() == 1 { "match" } else { "matches" };
      println!("{}", format!("=== Scope: {scope} ({} {match_word}) ===", hits.len()).green().bold());
      for result in hits {
        let doc = &guide_docs[result.doc_index];
        print_single_result_human(doc, result, &keyword_lower, summary_mode, doc.scope.module_name());
      }
    }
  } else {
    for result in &results {
      let doc = &guide_docs[result.doc_index];
      print_single_result_human(doc, result, &keyword_lower, summary_mode, module_filter);
    }
  }

  if results.is_empty() {
    println!("{}", "No matching content found.".yellow());
    if command_guidance_enabled() {
      println!(
        "{}",
        "Next: Try `calcit query schema <ns/def>`, `calcit query def <ns/def> --only examples`, `calcit docs list`, `--module <name>`, or `--all`."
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
      "    Use --filename <filename> to filter by filename. Use --module <name> or --all to search module docs.".dimmed()
    );
  }

  Ok(())
}
