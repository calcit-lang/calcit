//! Query subcommand handlers
//!
//! Handles: calcit query ns, defs, def, at, peek, examples, find, usages, pkg, config, error, modules

mod context;
mod inspect;
mod refs;
mod schema;
mod search;
#[cfg(test)]
mod tests;
mod type_query;
mod usages;

use super::common::cirru_to_json_value as cirru_to_json;
use super::cursor::{resolve_active_cursor_reference, resolve_cursor_path_argument, resolve_cursor_target_argument};
use super::stdout::cli_println as println;
use super::structured_output::{StructuredOutputFormat, format_json_value_as_edn};
use crate::cli_args::{QueryCommand, QuerySubcommand};
use calcit_core::core_snapshot;
use calcit_core::snapshot;
use calcit_core::util::string::strip_shebang;
use calcit_core::{program, runner};
use cirru_parser::Cirru;
use colored::Colorize;
use md5::{Digest, Md5};
use serde::Serialize;
use std::borrow::Cow;
use std::collections::HashSet;
use std::fs;
use std::path::Path;

pub(crate) use refs::{
  ResolvedRefTarget, build_core_heads, enum_matches_target, infer_receiver_type, is_declaration_name_path, match_node_enum_def,
  resolve_refs_target_parts, struct_matches_target,
};
pub(crate) use schema::{format_definition_schema_oneline, lookup_special_builtin_schema_oneline};
pub(crate) use search::resolve_path_expression;
pub(crate) use type_query::{find_preprocessed_node_at_path, infer_type_at_target, resolve_definition_type_query};
pub use type_query::{
  format_cirru_expression, format_type_query_annotation, prepare_program_code_data_for_query, prepare_program_for_type_query,
  source_expression_type_at, type_at_confidence,
};
pub(crate) use usages::target_reference_symbols;

use context::{ContextDiagnostic, handle_context};
use inspect::{handle_config, handle_def, handle_def_batch, handle_defs, handle_error, handle_ns, handle_ns_cirru_view};
use refs::handle_refs;
use schema::{handle_schema, handle_schema_batch};
use search::{SearchCommonOpts, SearchSource, handle_search_expr, handle_search_leaf};
use type_query::{handle_type, handle_type_at};
use usages::{handle_find, handle_fuzzy_search, handle_usages};

const DETAILED_RESULTS_WINDOW: usize = 3;
const TYPE_AT_SCHEMA_VERSION: u32 = 2;

type QueryRenderFormat = StructuredOutputFormat;

fn parse_query_render_format(raw: &str) -> Result<QueryRenderFormat, String> {
  StructuredOutputFormat::parse(raw, "query output")
}

fn emit_query_structured<T: Serialize>(value: &T, format: QueryRenderFormat, context: &str) -> Result<(), String> {
  let rendered = match format {
    QueryRenderFormat::Edn => {
      let json = serde_json::to_value(value).map_err(|error| format!("Failed to encode {context}: {error}"))?;
      format_json_value_as_edn(&json)?
    }
    QueryRenderFormat::Json => serde_json::to_string_pretty(value).map_err(|error| format!("Failed to encode {context}: {error}"))?,
    QueryRenderFormat::Human => return Err(format!("Cannot emit human {context} as structured output")),
  };
  println!("{rendered}");
  Ok(())
}

fn semantic_revision(parts: &[&str]) -> String {
  let mut hasher = Md5::new();
  for part in parts {
    hasher.update((part.len() as u64).to_le_bytes());
    hasher.update(part.as_bytes());
  }
  format!("md5:{}", hex::encode(hasher.finalize()))
}

#[derive(Debug, Serialize)]
struct SemanticQueryEnvelope<T> {
  schema_version: u32,
  command: &'static str,
  revision: String,
  data: T,
  diagnostics: Vec<ContextDiagnostic>,
  next: Vec<String>,
}

fn detailed_window(detail_offset: usize, total: usize) -> (usize, usize) {
  if total == 0 {
    return (0, 0);
  }
  let start = detail_offset.min(total.saturating_sub(1));
  let end = (start + DETAILED_RESULTS_WINDOW).min(total);
  (start, end)
}

fn print_detail_window_hint(total: usize, detail_offset: usize, subject: &str) {
  if total > DETAILED_RESULTS_WINDOW {
    let (start, end) = detailed_window(detail_offset, total);
    println!("Detail window for {subject}: [{start}, {end}) (detail-offset={detail_offset}); other entries are compressed.");
  }
}

fn in_detail_window(index: usize, total: usize, detail_offset: usize) -> bool {
  if total <= DETAILED_RESULTS_WINDOW {
    return true;
  }
  let (start, end) = detailed_window(detail_offset, total);
  index >= start && index < end
}

fn preview_node_oneline(node: &Cirru, max_len: usize) -> (String, bool) {
  let text = match node {
    Cirru::Leaf(s) => s.to_string(),
    _ => node.format_one_liner().unwrap_or_default(),
  };
  if text.is_empty() {
    return ("(matched)".to_string(), false);
  }
  match char_prefix_if_truncated(&text, max_len) {
    Some(prefix) => (prefix.to_owned(), true),
    None => (text, false),
  }
}

fn is_token_delimiter(ch: Option<char>) -> bool {
  ch.is_none_or(|c| c.is_whitespace() || matches!(c, '(' | ')' | '[' | ']' | '{' | '}' | '$' | ','))
}

fn highlight_target_text(text: &str, target: Option<&str>, loose: bool) -> String {
  let Some(target) = target else {
    return text.to_string();
  };
  if target.is_empty() || !text.contains(target) {
    return text.to_string();
  }

  if loose {
    return text.replace(target, &format!("{}", target.bright_yellow().bold()));
  }

  let mut highlighted = String::with_capacity(text.len());
  let mut last_index = 0;

  for (idx, _) in text.match_indices(target) {
    let prev_char = text[..idx].chars().next_back();
    let next_char = text[idx + target.len()..].chars().next();
    if is_token_delimiter(prev_char) && is_token_delimiter(next_char) {
      highlighted.push_str(&text[last_index..idx]);
      highlighted.push_str(&format!("{}", target.bright_yellow().bold()));
      last_index = idx + target.len();
    }
  }

  if last_index == 0 {
    text.to_string()
  } else {
    highlighted.push_str(&text[last_index..]);
    highlighted
  }
}

fn path_parent(path: &[usize]) -> Option<Vec<usize>> {
  if path.is_empty() {
    None
  } else {
    Some(path[..path.len() - 1].to_vec())
  }
}

fn get_node_at_path(code: &Cirru, path: &[usize]) -> Option<Cirru> {
  if path.is_empty() {
    return Some(code.clone());
  }
  let mut current = code;
  for &idx in path {
    match current {
      Cirru::List(items) => current = items.get(idx)?,
      Cirru::Leaf(_) => return None,
    }
  }
  Some(current.clone())
}

fn count_nodes_limited(node: &Cirru, limit: usize) -> usize {
  fn walk(node: &Cirru, acc: &mut usize, limit: usize) {
    if *acc >= limit {
      return;
    }
    *acc += 1;
    if let Cirru::List(items) = node {
      for item in items {
        if *acc >= limit {
          break;
        }
        walk(item, acc, limit);
      }
    }
  }
  let mut acc = 0;
  walk(node, &mut acc, limit);
  acc
}

fn can_show_parent_preview(expr_path: &[usize], parent_node: &Cirru) -> bool {
  if expr_path.len() > 8 {
    return false;
  }
  if let Cirru::List(items) = parent_node
    && items.len() > 8
  {
    return false;
  }
  count_nodes_limited(parent_node, 40) < 40
}

fn expression_and_parent_preview(
  code: &Cirru,
  match_path: &[usize],
  matched_node: &Cirru,
  highlight_target: Option<&str>,
  loose: bool,
) -> ((String, bool), Vec<(String, bool)>) {
  let expr_path = if matches!(matched_node, Cirru::Leaf(_)) {
    path_parent(match_path).unwrap_or_else(|| match_path.to_vec())
  } else {
    match_path.to_vec()
  };

  let expr_node = get_node_at_path(code, &expr_path).unwrap_or_else(|| matched_node.clone());
  let (expr_text, expr_truncated) = preview_node_oneline(&expr_node, 110);
  let expr_preview = (highlight_target_text(&expr_text, highlight_target, loose), expr_truncated);

  let mut parent_previews: Vec<(String, bool)> = Vec::new();
  let mut current_path = expr_path;

  for _ in 0..2 {
    let Some(parent_path) = path_parent(&current_path) else {
      break;
    };
    let Some(parent_node) = get_node_at_path(code, &parent_path) else {
      break;
    };

    if can_show_parent_preview(&parent_path, &parent_node) {
      let (preview_text, preview_truncated) = preview_node_oneline(&parent_node, 110);
      parent_previews.push((highlight_target_text(&preview_text, highlight_target, loose), preview_truncated));
    }

    current_path = parent_path;
  }

  (expr_preview, parent_previews)
}

/// Parse "namespace/definition" format into (namespace, definition).
/// Splits at the FIRST '/' so operator definitions like '/' and '/=' are handled correctly.
fn parse_target(target: &str) -> Result<(&str, &str), String> {
  target
    .split_once('/')
    .ok_or_else(|| format!("Invalid target format: '{target}'. Expected 'namespace/definition' (e.g. 'app.core/main')"))
}

fn resolve_search_cursor_references(
  input_path: &str,
  filter: &mut Option<String>,
  start_path: &mut Option<String>,
) -> Result<(), String> {
  if filter.as_deref() == Some("@cursor") || start_path.as_deref() == Some("@cursor") {
    let (cursor_target, cursor_path) = resolve_active_cursor_reference(input_path)?;
    if let Some(filter_target) = filter.as_deref()
      && filter_target != "@cursor"
      && filter_target != cursor_target
    {
      return Err(format!(
        "Cursor-scoped search targets '{cursor_target}', but --filter targets '{filter_target}'. Omit --filter or use --filter @cursor."
      ));
    }
    *filter = Some(cursor_target);
    if start_path.as_deref() == Some("@cursor") {
      *start_path = Some(cursor_path);
    }
  }
  Ok(())
}

fn resolve_query_cursor_references(cmd: &mut QueryCommand, input_path: &str) -> Result<(), String> {
  match &mut cmd.subcommand {
    QuerySubcommand::Def(opts) => {
      opts.target = resolve_cursor_target_argument(input_path, &opts.target)?;
      for extra in &mut opts.extra_targets {
        *extra = resolve_cursor_target_argument(input_path, extra)?;
      }
    }
    QuerySubcommand::Usages(opts) => opts.target = resolve_cursor_target_argument(input_path, &opts.target)?,
    QuerySubcommand::Search(opts) => {
      if opts.filter.is_some() && opts.ns.is_some() {
        return Err("Pass either `--filter` or `--ns` (alias for `--filter`), not both.".to_owned());
      }
      if opts.filter.is_none() {
        opts.filter = opts.ns.take();
      }
      resolve_search_cursor_references(input_path, &mut opts.filter, &mut opts.start_path)?;
    }
    QuerySubcommand::SearchExpr(opts) => {
      if opts.filter.is_some() && opts.ns.is_some() {
        return Err("Pass either `--filter` or `--ns` (alias for `--filter`), not both.".to_owned());
      }
      if opts.filter.is_none() {
        opts.filter = opts.ns.take();
      }
      resolve_search_cursor_references(input_path, &mut opts.filter, &mut opts.start_path)?;
    }
    QuerySubcommand::Schema(opts) => {
      opts.target = resolve_cursor_target_argument(input_path, &opts.target)?;
      for extra in &mut opts.extra_targets {
        *extra = resolve_cursor_target_argument(input_path, extra)?;
      }
    }
    QuerySubcommand::Type(opts) => opts.target = resolve_cursor_target_argument(input_path, &opts.target)?,
    QuerySubcommand::TypeAt(opts) => {
      if opts.target == "@cursor" && opts.path.len() == 1 && opts.path[0] == "@cursor" {
        let (target, path) = resolve_active_cursor_reference(input_path)?;
        opts.target = target;
        opts.path[0] = path;
      } else {
        opts.target = resolve_cursor_target_argument(input_path, &opts.target)?;
        for path in &mut opts.path {
          *path = resolve_cursor_path_argument(input_path, &opts.target, path)?;
        }
      }
    }
    QuerySubcommand::Context(opts) => opts.target = resolve_cursor_target_argument(input_path, &opts.target)?,
    QuerySubcommand::Refs(opts) => opts.target = resolve_cursor_target_argument(input_path, &opts.target)?,
    QuerySubcommand::Ns(_)
    | QuerySubcommand::Defs(_)
    | QuerySubcommand::Config(_)
    | QuerySubcommand::Error(_)
    | QuerySubcommand::Find(_) => {}
  }
  Ok(())
}

fn structured_query_request(cmd: &QueryCommand) -> Option<(QueryRenderFormat, &'static str, &str)> {
  let (raw_format, command, target) = match &cmd.subcommand {
    QuerySubcommand::Type(opts) => (opts.format.as_str(), "query.type", opts.target.as_str()),
    QuerySubcommand::TypeAt(opts) => (opts.format.as_str(), "query.type-at", opts.target.as_str()),
    QuerySubcommand::Context(opts) => (opts.format.as_str(), "query.context", opts.target.as_str()),
    QuerySubcommand::Def(opts) => (opts.format.as_str(), "query.def", opts.target.as_str()),
    QuerySubcommand::Schema(opts) => (opts.format.as_str(), "query.schema", opts.target.as_str()),
    QuerySubcommand::Defs(opts) => (opts.format.as_str(), "query.defs", opts.namespace.as_str()),
    QuerySubcommand::Search(opts) => (opts.format.as_str(), "query.search", opts.pattern.as_str()),
    QuerySubcommand::SearchExpr(opts) => (opts.format.as_str(), "query.search-expr", opts.pattern.as_str()),
    QuerySubcommand::Refs(opts) => (opts.format.as_str(), "query.refs", opts.target.as_str()),
    _ => return None,
  };
  match parse_query_render_format(raw_format).ok()? {
    QueryRenderFormat::Human => None,
    format => Some((format, command, target)),
  }
}

fn query_failure_code(command: &str, error: &str) -> &'static str {
  let legacy_tag = format!("[{}]", snapshot::LEGACY_TYPE_SYNTAX_CODE);
  if error.starts_with(&legacy_tag) || (error.starts_with("Failed to load Snapshot ") && error.contains(&legacy_tag)) {
    snapshot::LEGACY_TYPE_SYNTAX_CODE
  } else if (command == "query.type" && (error.starts_with("Unknown builtin type") || error.contains("Failed to parse type")))
    || error.starts_with("Path index")
    || error.starts_with("Invalid path")
    || error.starts_with("Invalid start path")
    || error.contains("not found")
    || error.contains("does not exist")
  {
    "E_QUERY_FAILED"
  } else if error.contains("preprocess") || error.contains("compile") {
    "E_PREPROCESS"
  } else {
    "E_QUERY_FAILED"
  }
}

fn query_failure_envelope(command: &str, target: &str, error: &str) -> serde_json::Value {
  serde_json::json!({
    "schema_version": if command == "query.type-at" { TYPE_AT_SCHEMA_VERSION } else { 1 },
    "command": command,
    "revision": null,
    "data": null,
    "diagnostics": [{
      "code": query_failure_code(command, error),
      "phase": "query",
      "severity": "error",
      "message": error,
      "path": null,
      "intent": null,
      "provenance": [],
      "target": target,
    }],
    "next": [],
  })
}

pub fn handle_query_command(cmd: &QueryCommand, input_path: &str, entry: Option<&str>) -> Result<(), String> {
  let result = handle_query_command_inner(cmd, input_path, entry);
  if let Err(error) = &result
    && let Some((format, command, target)) = structured_query_request(cmd)
  {
    let envelope = query_failure_envelope(command, target, error);
    emit_query_structured(&envelope, format, "query failure")?;
  }
  result
}

/// Reject an unknown global `--entry` before any view runs, so views that only
/// read the project Snapshot (or never load dependencies) do not silently ignore it.
fn validate_query_entry(input_path: &str, entry: Option<&str>) -> Result<(), String> {
  if entry.is_none() {
    return Ok(());
  }
  load_main_snapshot(input_path)?.select_entry(entry)
}

fn handle_query_command_inner(cmd: &QueryCommand, input_path: &str, entry: Option<&str>) -> Result<(), String> {
  let mut resolved = cmd.clone();
  resolve_query_cursor_references(&mut resolved, input_path)?;
  validate_query_entry(input_path, entry)?;
  match &resolved.subcommand {
    QuerySubcommand::Ns(opts) => match (opts.format.as_str(), opts.namespace.as_deref()) {
      ("cirru", Some(namespace)) => handle_ns_cirru_view(input_path, namespace, entry),
      ("cirru", None) => Err("`query ns --format cirru` needs a namespace: `query ns <namespace> --format cirru`".to_owned()),
      (raw, namespace) => {
        let format = StructuredOutputFormat::parse(raw, "query ns")
          .map_err(|_| format!("Unsupported query ns format '{raw}'. Expected human, edn, json, or cirru."))?;
        handle_ns(input_path, namespace, opts.deps, format, entry)
      }
    },
    QuerySubcommand::Defs(opts) => handle_defs(input_path, opts, entry),
    QuerySubcommand::Config(opts) => handle_config(input_path, opts),
    QuerySubcommand::Error(_) => handle_error(input_path),
    QuerySubcommand::Def(opts) => {
      if opts.extra_targets.is_empty() {
        let (ns, def) = parse_target(&opts.target)?;
        handle_def(input_path, ns, def, opts, entry)
      } else {
        handle_def_batch(input_path, opts, entry)
      }
    }
    QuerySubcommand::Find(opts) => {
      if opts.exact {
        handle_find(input_path, &opts.symbol, opts.deps, opts.detail_offset, entry)
      } else {
        handle_fuzzy_search(input_path, &opts.symbol, opts.deps, opts.limit, opts.detail_offset, entry)
      }
    }
    QuerySubcommand::Usages(opts) => {
      let (ns, def) = parse_target(&opts.target)?;
      handle_usages(input_path, ns, def, opts.deps, opts.detail_offset, entry)
    }
    QuerySubcommand::Search(opts) => {
      let common_opts = SearchCommonOpts {
        filter: opts.effective_filter()?,
        test: opts.test.as_deref(),
        loose: !opts.exact,
        regex: opts.regex,
        max_depth: opts.max_depth,
        entry: opts.entry.as_deref().or(entry),
        source: SearchSource::parse(&opts.source)?,
        detail_offset: opts.detail_offset,
        parent_path: opts.parent_path,
        format: parse_query_render_format(&opts.format)?,
        set_cursor: opts.set_cursor,
        compact_output: false,
        summary_only: opts.summary_only,
      };
      handle_search_leaf(input_path, &opts.pattern, opts.start_path.as_deref(), &common_opts)
    }
    QuerySubcommand::SearchExpr(opts) => {
      let common_opts = SearchCommonOpts {
        filter: opts.effective_filter()?,
        test: opts.test.as_deref(),
        loose: !opts.exact,
        regex: false,
        max_depth: opts.max_depth,
        entry: opts.entry.as_deref().or(entry),
        source: SearchSource::All,
        detail_offset: opts.detail_offset,
        parent_path: false,
        format: parse_query_render_format(&opts.format)?,
        set_cursor: opts.set_cursor,
        compact_output: false,
        summary_only: opts.summary_only,
      };
      handle_search_expr(input_path, &opts.pattern, opts.json, opts.start_path.as_deref(), &common_opts)
    }
    QuerySubcommand::Schema(opts) => {
      let format = StructuredOutputFormat::parse(&opts.format, "query schema")?;
      if opts.extra_targets.is_empty() {
        let (ns, def) = parse_target(&opts.target)?;
        handle_schema(input_path, ns, def, format, entry)
      } else {
        handle_schema_batch(input_path, opts, format, entry)
      }
    }
    QuerySubcommand::Type(opts) => handle_type(input_path, opts, entry),
    QuerySubcommand::TypeAt(opts) => handle_type_at(input_path, opts, entry),
    QuerySubcommand::Context(opts) => handle_context(input_path, opts, entry),
    QuerySubcommand::Refs(opts) => handle_refs(input_path, opts, entry),
  }
}

fn char_prefix_if_truncated(text: &str, max_chars: usize) -> Option<&str> {
  text.char_indices().nth(max_chars).map(|(byte_index, _)| &text[..byte_index])
}

fn truncate_chars(text: &str, max_chars: usize) -> (String, bool) {
  match char_prefix_if_truncated(text, max_chars) {
    Some(prefix) => (format!("{prefix}…"), true),
    None => (text.to_owned(), false),
  }
}

fn truncate_chars_with_dots(text: &str, max_chars: usize) -> String {
  match char_prefix_if_truncated(text, max_chars) {
    Some(prefix) => format!("{prefix}..."),
    None => text.to_owned(),
  }
}

fn count_cirru_nodes(node: &Cirru) -> usize {
  match node {
    Cirru::Leaf(_) => 1,
    Cirru::List(items) => 1 + items.iter().map(count_cirru_nodes).sum::<usize>(),
  }
}

fn namespace_source(snapshot: &snapshot::Snapshot, namespace: &str) -> String {
  if calcit_core::calcit::is_bundled_core_ns(namespace) {
    "core".to_owned()
  } else if namespace == snapshot.package || namespace.starts_with(&format!("{}.", snapshot.package)) {
    "project".to_owned()
  } else {
    "dependency".to_owned()
  }
}

/// Load a module silently (without println)
fn load_module_silent(path: &str, base_dir: &Path, module_folder: &Path) -> Result<snapshot::Snapshot, String> {
  let previous = calcit_core::quiet_tool_output();
  calcit_core::set_quiet_tool_output(true);
  let result = calcit_core::load_module(path, base_dir, module_folder);
  calcit_core::set_quiet_tool_output(previous);
  result
}

pub fn load_module_with_sources_silent(
  path: &str,
  base_dir: &Path,
  module_folder: &Path,
) -> Result<calcit_core::LoadedModuleSnapshot, String> {
  let previous = calcit_core::quiet_tool_output();
  calcit_core::set_quiet_tool_output(true);
  let result = calcit_core::load_module_with_sources(path, base_dir, module_folder);
  calcit_core::set_quiet_tool_output(previous);
  result
}

fn load_snapshot(input_path: &str, entry: Option<&str>) -> Result<snapshot::Snapshot, String> {
  load_snapshot_with_entry(input_path, entry)
}

pub fn load_main_snapshot(input_path: &str) -> Result<snapshot::Snapshot, String> {
  let resolved_input_path = Path::new(input_path);
  calcit_core::validate_snapshot_path(resolved_input_path)?;
  let resolved_input_str = resolved_input_path.to_string_lossy().to_string();
  if !resolved_input_path.exists() {
    return Err(format!("{} does not exist", resolved_input_path.display()));
  }

  let mut content = fs::read_to_string(resolved_input_path).map_err(|e| format!("Failed to read file: {e}"))?;
  strip_shebang(&mut content);
  let data = cirru_edn::parse(&content).map_err(|e| {
    eprintln!("\nFailed to parse file '{}':", resolved_input_path.display());
    eprintln!("{e}");
    format!("Failed to parse file '{}'", resolved_input_path.display())
  })?;
  let snapshot = snapshot::load_snapshot_data_for_source_tools(&data, &resolved_input_str)?;
  let project_namespaces = snapshot.files.keys().cloned().collect::<HashSet<_>>();
  runner::preprocess::set_project_namespaces(&project_namespaces);
  let base_dir = resolved_input_path.parent().unwrap_or_else(|| Path::new("."));
  program::configure_include_base_dir(Some(base_dir.to_path_buf()));
  Ok(snapshot)
}

/// Prefer the project Snapshot for metadata-only queries. Dependencies and
/// core are loaded only when the requested namespace is not local; dependencies
/// come from the selected entry's modules (the default entry when `entry` is None).
/// An unknown entry is rejected even when the namespace is local.
pub(super) fn is_core_namespace(namespace: &str) -> bool {
  namespace == calcit_core::calcit::CORE_NS || namespace == "calcit.internal"
}

pub(super) fn load_snapshot_or_core_for_namespace(
  input_path: &str,
  namespace: &str,
  selected_entry: Option<&str>,
) -> Result<Cow<'static, snapshot::Snapshot>, String> {
  let resolved_input = Path::new(input_path);
  calcit_core::validate_snapshot_path(resolved_input)?;
  if resolved_input.exists() {
    load_snapshot_with_entry(input_path, selected_entry).map(Cow::Owned)
  } else if is_core_namespace(namespace) {
    core_snapshot().map(Cow::Borrowed)
  } else {
    Err(format!("{} does not exist", resolved_input.display()))
  }
}

/// Load the Snapshot needed for `query context`. When inspecting a bundled core
/// namespace without `--deps`, skip loading dependency modules because core
/// definitions cannot depend on project modules and non-project usages are filtered out.
pub(super) fn load_snapshot_for_context(
  input_path: &str,
  namespace: &str,
  selected_entry: Option<&str>,
  include_deps: bool,
) -> Result<Cow<'static, snapshot::Snapshot>, String> {
  let resolved_input = Path::new(input_path);
  calcit_core::validate_snapshot_path(resolved_input)?;
  if !resolved_input.exists() {
    if is_core_namespace(namespace) {
      return core_snapshot().map(Cow::Borrowed);
    }
    return Err(format!("{} does not exist", resolved_input.display()));
  }

  let mut snapshot = load_main_snapshot(input_path)?;
  snapshot.select_entry(selected_entry)?;

  if is_core_namespace(namespace) && !include_deps && !snapshot.files.contains_key(namespace) {
    for (ns_name, file_data) in &core_snapshot()?.files {
      snapshot.files.entry(ns_name.clone()).or_insert_with(|| file_data.clone());
    }
    return Ok(Cow::Owned(snapshot));
  }

  attach_modules_and_core_to_snapshot(snapshot, input_path).map(Cow::Owned)
}

fn load_snapshot_for_namespaces(
  input_path: &str,
  namespaces: &[&str],
  entry: Option<&str>,
) -> Result<Cow<'static, snapshot::Snapshot>, String> {
  let mut main_snapshot = load_main_snapshot(input_path)?;
  if entry.is_some() {
    main_snapshot.select_entry(entry)?;
  }
  if namespaces.iter().all(|ns| main_snapshot.files.contains_key(*ns)) {
    return Ok(Cow::Owned(main_snapshot));
  }
  if !namespaces.is_empty() && namespaces.iter().all(|ns| is_core_namespace(ns)) {
    return core_snapshot().map(Cow::Borrowed);
  }
  if entry.is_none() {
    main_snapshot.select_entry(None)?;
  }
  attach_modules_and_core_to_snapshot(main_snapshot, input_path).map(Cow::Owned)
}

fn load_snapshot_for_namespace(
  input_path: &str,
  namespace: &str,
  entry: Option<&str>,
) -> Result<Cow<'static, snapshot::Snapshot>, String> {
  load_snapshot_for_namespaces(input_path, &[namespace], entry)
}

pub fn load_snapshot_for_static_analysis(input_path: &str, entry: Option<&str>) -> Result<snapshot::Snapshot, String> {
  load_snapshot_with_entry(input_path, entry)
}

fn load_snapshot_with_entry(input_path: &str, entry: Option<&str>) -> Result<snapshot::Snapshot, String> {
  let mut snapshot = load_main_snapshot(input_path)?;
  snapshot.select_entry(entry)?;
  attach_modules_and_core_to_snapshot(snapshot, input_path)
}

fn attach_modules_and_core_to_snapshot(mut snapshot: snapshot::Snapshot, input_path: &str) -> Result<snapshot::Snapshot, String> {
  // Load modules (dependencies) silently
  let base_dir = Path::new(input_path).parent().unwrap_or_else(|| Path::new("."));
  let module_folder = calcit_core::project_module_folder(base_dir);
  let modules_to_load =
    calcit_core::resolve_effective_module_paths(&snapshot.active_entry()?.modules, base_dir, &module_folder, false)?;

  for module_path in &modules_to_load {
    match load_module_silent(module_path, base_dir, &module_folder) {
      Ok(module_snapshot) => {
        calcit_core::merge_project_module_files(&mut snapshot, &module_snapshot, module_path)?;
      }
      Err(e) => {
        eprintln!("Warning: Failed to load module '{module_path}': {e}");
      }
    }
  }

  // Merge calcit.core definitions from built-in calcit-core.cirru when missing.
  if !snapshot.files.contains_key(calcit_core::calcit::CORE_NS)
    || !snapshot.files.contains_key("calcit.internal")
    || !snapshot.files.contains_key("calcit.$meta")
  {
    for (ns_name, file_data) in &core_snapshot()?.files {
      snapshot.files.entry(ns_name.clone()).or_insert_with(|| file_data.clone());
    }
  }

  Ok(snapshot)
}
