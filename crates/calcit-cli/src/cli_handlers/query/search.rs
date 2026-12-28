//! Leaf/expression structural search and path expression resolution for `calcit query`.

use super::{
  QueryRenderFormat, detailed_window, expression_and_parent_preview, is_core_namespace, load_main_snapshot, load_module_silent,
  preview_node_oneline, print_detail_window_hint, semantic_revision,
};
use crate::cli_handlers::common::{
  cirru_to_json_value, format_path, format_scoped_path, format_snapshot_scoped_path, markdown_fenced_block,
  resolve_scoped_test_and_path,
};
use crate::cli_handlers::cursor::{CursorLastQuery, set_cursor_from_query_match};
use crate::cli_handlers::edit::navigate_to_path;
use crate::cli_handlers::stdout::cli_println as println;
use calcit_core::core_snapshot;
use calcit_core::snapshot;
use cirru_parser::Cirru;
use colored::Colorize;
use md5::{Digest, Md5};
use serde::Serialize;
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

/// Type alias for search results: (namespace, definition, matches)
pub(super) type SearchResults = Vec<(String, String, Vec<(Vec<usize>, Cirru)>)>;

#[derive(Clone)]
pub(super) struct SearchCommonOpts<'a> {
  pub(super) filter: Option<&'a str>,
  pub(super) test: Option<&'a str>,
  pub(super) loose: bool,
  pub(super) regex: bool,
  pub(super) max_depth: usize,
  pub(super) entry: Option<&'a str>,
  pub(super) source: SearchSource,
  pub(super) detail_offset: usize,
  pub(super) parent_path: bool,
  pub(super) format: QueryRenderFormat,
  pub(super) set_cursor: Option<usize>,
  pub(super) compact_output: bool,
  pub(super) summary_only: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum SearchSource {
  Project,
  Core,
  Deps,
  All,
}

impl SearchSource {
  pub(super) fn parse(raw: &str) -> Result<Self, String> {
    match raw {
      "project" => Ok(Self::Project),
      "core" => Ok(Self::Core),
      "deps" => Ok(Self::Deps),
      "all" => Ok(Self::All),
      other => Err(format!(
        "Unknown query search source `{other}`. Expected `project`, `core`, `deps`, or `all`."
      )),
    }
  }

  fn as_str(self) -> &'static str {
    match self {
      Self::Project => "project",
      Self::Core => "core",
      Self::Deps => "deps",
      Self::All => "all",
    }
  }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(super) struct SearchOrigin {
  pub(super) package: String,
  pub(super) module: Option<String>,
}

#[derive(Debug)]
pub(super) struct SearchCatalog {
  pub(super) snapshot: Cow<'static, snapshot::Snapshot>,
  pub(super) sources: BTreeMap<String, (SearchSource, SearchOrigin)>,
}

pub(super) fn snapshot_search_sources(
  snapshot: &snapshot::Snapshot,
  source: SearchSource,
  module: Option<&str>,
) -> BTreeMap<String, (SearchSource, SearchOrigin)> {
  snapshot
    .files
    .keys()
    .map(|namespace| {
      (
        namespace.clone(),
        (
          source,
          SearchOrigin {
            package: snapshot.package.clone(),
            module: module.map(str::to_owned),
          },
        ),
      )
    })
    .collect()
}

pub(super) fn load_snapshot_for_search(input_path: &str, options: &SearchCommonOpts) -> Result<SearchCatalog, String> {
  let mut snapshot = load_main_snapshot(input_path)?;
  snapshot.select_entry(options.entry)?;

  if options.source == SearchSource::Core {
    let snapshot = core_snapshot()?;
    let sources = snapshot_search_sources(snapshot, SearchSource::Core, Some("builtin"));
    return Ok(SearchCatalog {
      snapshot: Cow::Borrowed(snapshot),
      sources,
    });
  }

  let mut sources = snapshot_search_sources(&snapshot, SearchSource::Project, None);
  if options.source == SearchSource::Project {
    return Ok(SearchCatalog {
      snapshot: Cow::Owned(snapshot),
      sources,
    });
  }
  if options.source == SearchSource::All
    && options.entry.is_none()
    && let Some(filter) = options.filter
  {
    let namespace = filter.split_once('/').map(|(namespace, _)| namespace).unwrap_or(filter);
    if snapshot.files.contains_key(namespace) {
      return Ok(SearchCatalog {
        snapshot: Cow::Owned(snapshot),
        sources,
      });
    }
    if is_core_namespace(namespace) {
      let snapshot = core_snapshot()?;
      let sources = snapshot_search_sources(snapshot, SearchSource::Core, Some("builtin"));
      return Ok(SearchCatalog {
        snapshot: Cow::Borrowed(snapshot),
        sources,
      });
    }
  }

  let base_dir = Path::new(input_path).parent().unwrap_or_else(|| Path::new("."));
  let module_folder = calcit_core::project_module_folder(base_dir);
  let modules_to_load =
    calcit_core::resolve_effective_module_paths(&snapshot.active_entry()?.modules, base_dir, &module_folder, false)?;

  for module_path in &modules_to_load {
    match load_module_silent(module_path, base_dir, &module_folder) {
      Ok(module_snapshot) => {
        let module_package = module_snapshot.package.clone();
        let module_namespaces = module_snapshot.files.keys().cloned().collect::<Vec<_>>();
        calcit_core::merge_project_module_files(&mut snapshot, &module_snapshot, module_path)?;
        for namespace in module_namespaces {
          if snapshot.files.contains_key(&namespace) && !sources.contains_key(&namespace) {
            sources.insert(
              namespace,
              (
                SearchSource::Deps,
                SearchOrigin {
                  package: module_package.clone(),
                  module: Some(module_path.clone()),
                },
              ),
            );
          }
        }
      }
      Err(error) => eprintln!("Warning: Failed to load module '{module_path}': {error}"),
    }
  }

  if options.source == SearchSource::All
    && (!snapshot.files.contains_key(calcit_core::calcit::CORE_NS)
      || !snapshot.files.contains_key("calcit.internal")
      || !snapshot.files.contains_key("calcit.$meta"))
  {
    let core_snapshot = core_snapshot()?;
    let core_package = &core_snapshot.package;
    for (namespace, file_data) in &core_snapshot.files {
      if let std::collections::hash_map::Entry::Vacant(entry) = snapshot.files.entry(namespace.clone()) {
        sources.insert(
          namespace.clone(),
          (
            SearchSource::Core,
            SearchOrigin {
              package: core_package.clone(),
              module: Some("builtin".to_owned()),
            },
          ),
        );
        entry.insert(file_data.clone());
      }
    }
  }

  if options.source == SearchSource::Deps {
    snapshot
      .files
      .retain(|namespace, _| sources.get(namespace).is_some_and(|(source, _)| *source == SearchSource::Deps));
    sources.retain(|_, (source, _)| *source == SearchSource::Deps);
  }

  Ok(SearchCatalog {
    snapshot: Cow::Owned(snapshot),
    sources,
  })
}

fn snapshot_scoped_path(test_name: Option<&str>, path: &[usize]) -> String {
  format_snapshot_scoped_path(test_name, path)
}

fn entry_target_root<'a>(entry: &'a snapshot::CodeEntry, test_name: Option<&str>) -> Option<&'a Cirru> {
  match test_name {
    None => Some(&entry.code),
    Some(name) => entry.tests.iter().find(|t| t.name == name).map(|t| &t.code),
  }
}

fn search_node_kind(code: &Cirru, path: &[usize], node: &Cirru) -> &'static str {
  match node {
    Cirru::List(_) => "expr",
    Cirru::Leaf(_) => {
      if path.last() == Some(&0)
        && navigate_to_path(code, &path[..path.len().saturating_sub(1)]).is_ok_and(|parent| matches!(parent, Cirru::List(_)))
      {
        "call"
      } else {
        "leaf"
      }
    }
  }
}

fn build_search_results_value(
  command: &'static str,
  pattern: &str,
  pattern_is_json: bool,
  start_path: Option<&str>,
  common_opts: &SearchCommonOpts,
  catalog: &SearchCatalog,
  results: &SearchResults,
) -> Result<serde_json::Value, String> {
  let snapshot = &catalog.snapshot;
  let total_matches = results.iter().map(|(_, _, matches)| matches.len()).sum::<usize>();
  let mut cursor_index = 0_usize;
  let definitions = results
    .iter()
    .map(|(namespace, definition, matches)| -> Result<serde_json::Value, String> {
      let code_entry = snapshot
        .files
        .get(namespace)
        .and_then(|file| file.defs.get(definition))
        .ok_or_else(|| format!("Definition disappeared while formatting search results: {namespace}/{definition}"))?;
      let (source, origin) = catalog
        .sources
        .get(namespace)
        .ok_or_else(|| format!("Source origin disappeared while formatting search results: {namespace}/{definition}"))?;
      let target_root = entry_target_root(code_entry, common_opts.test).unwrap_or(&code_entry.code);
      if common_opts.summary_only {
        let mut item = serde_json::json!({
          "id": format!("{namespace}/{definition}"),
          "source": source,
          "origin": origin,
          "match_count": matches.len(),
        });
        if let Some(test_name) = common_opts.test {
          item["test"] = serde_json::Value::String(test_name.to_owned());
        }
        return Ok(item);
      }
      let mut item = serde_json::json!({
        "id": format!("{namespace}/{definition}"),
        "namespace": namespace,
        "name": definition,
        "source": source,
        "origin": origin,
        "match_count": matches.len(),
        "matches": matches.iter().map(|(path, node)| {
          let current_cursor_index = cursor_index;
          cursor_index += 1;
          let parent_path = common_opts.parent_path.then(|| {
            if path.is_empty() {
              None
            } else {
              Some(snapshot_scoped_path(common_opts.test, &path[..path.len() - 1]))
            }
          }).flatten();
          serde_json::json!({
            "cursor_index": current_cursor_index,
            "path": snapshot_scoped_path(common_opts.test, path),
            "parent_path": parent_path,
            "node_kind": search_node_kind(target_root, path, node),
            "tree": cirru_to_json_value(node),
            "source": source,
            "origin": origin,
          })
        }).collect::<Vec<_>>(),
      });
      if let Some(test_name) = common_opts.test {
        item["test"] = serde_json::Value::String(test_name.to_owned());
      }
      Ok(item)
    })
    .collect::<Result<Vec<_>, String>>()?;

  let mut revision_parts = vec![
    command.to_owned(),
    pattern.to_owned(),
    common_opts.filter.unwrap_or_default().to_owned(),
    common_opts.test.unwrap_or_default().to_owned(),
    common_opts.source.as_str().to_owned(),
    start_path.unwrap_or_default().to_owned(),
  ];
  for (namespace, definition, _) in results {
    let entry = snapshot
      .files
      .get(namespace)
      .and_then(|file| file.defs.get(definition))
      .ok_or_else(|| format!("Definition disappeared while formatting search results: {namespace}/{definition}"))?;
    revision_parts.push(format!("{namespace}/{definition}:{}", snapshot::definition_revision(entry)?));
  }
  let revision_refs = revision_parts.iter().map(String::as_str).collect::<Vec<_>>();

  let mut filters = serde_json::json!({
    "definition": common_opts.filter,
    "exact": !common_opts.loose,
    "regex": common_opts.regex,
    "max_depth": common_opts.max_depth,
    "start_path": start_path,
    "entry": common_opts.entry,
    "source": common_opts.source,
    "pattern_is_json": pattern_is_json,
  });
  if let Some(test_name) = common_opts.test {
    filters["test"] = serde_json::Value::String(test_name.to_owned());
  }

  let envelope = serde_json::json!({
    "schema_version": 1,
    "command": command,
    "revision": semantic_revision(&revision_refs),
    "data": {
      "pattern": pattern,
      "filters": filters,
      "summary": {
        "definitions": results.len(),
        "matches": total_matches,
      },
      "definitions": definitions,
    },
    "diagnostics": [],
  });
  Ok(envelope)
}

#[cfg(test)]
pub(super) fn format_search_results_json(
  command: &'static str,
  pattern: &str,
  pattern_is_json: bool,
  start_path: Option<&str>,
  common_opts: &SearchCommonOpts,
  catalog: &SearchCatalog,
  results: &SearchResults,
) -> Result<String, String> {
  let envelope = build_search_results_value(command, pattern, pattern_is_json, start_path, common_opts, catalog, results)?;
  if common_opts.summary_only {
    serde_json::to_string(&envelope)
  } else {
    serde_json::to_string_pretty(&envelope)
  }
  .map_err(|error| format!("Failed to encode search JSON: {error}"))
}

pub(super) fn maybe_set_cursor_from_search_results(
  input_path: &str,
  results: &SearchResults,
  selected_index: usize,
  last_query: CursorLastQuery,
) -> Result<(), String> {
  let total_matches = results.iter().map(|(_, _, matches)| matches.len()).sum::<usize>();
  let main_snapshot = load_main_snapshot(input_path)?;
  let mut current_index = 0_usize;
  for (namespace, definition, matches) in results {
    for (path, _) in matches {
      if current_index == selected_index {
        if !main_snapshot.files.contains_key(namespace) {
          return Err(format!(
            "Search match #{selected_index} belongs to dependency or builtin namespace '{namespace}', which cannot become a project edit cursor. Narrow the search with `--filter <project-namespace>` and choose its displayed cursor index."
          ));
        }
        let target_test = last_query.test.clone();
        return set_cursor_from_query_match(
          input_path,
          &format!("{namespace}/{definition}"),
          target_test,
          path.clone(),
          selected_index,
          last_query,
        );
      }
      current_index += 1;
    }
  }
  Err(format!(
    "Search cursor index {selected_index} is out of range; query returned {total_matches} match(es)."
  ))
}

pub(super) fn snapshot_content_revision(input_path: &str) -> Result<String, String> {
  let content = fs::read(input_path).map_err(|error| format!("Failed to read snapshot revision from '{input_path}': {error}"))?;
  let mut hasher = Md5::new();
  hasher.update(&content);
  Ok(format!("md5:{}", hex::encode(hasher.finalize())))
}

fn cursor_last_query(
  input_path: &str,
  command: &str,
  pattern: &str,
  pattern_is_json: bool,
  start_path: Option<&str>,
  common_opts: &SearchCommonOpts,
  selected_index: usize,
) -> Result<CursorLastQuery, String> {
  Ok(CursorLastQuery {
    command: command.to_string(),
    pattern: pattern.to_string(),
    filter: common_opts.filter.map(str::to_string),
    test: common_opts.test.map(str::to_string),
    exact: !common_opts.loose,
    regex: common_opts.regex,
    max_depth: common_opts.max_depth,
    start_path: start_path.map(str::to_string),
    entry: common_opts.entry.map(str::to_string),
    source: common_opts.source.as_str().to_owned(),
    pattern_is_json,
    selected_index,
    snapshot_revision: snapshot_content_revision(input_path)?,
  })
}

fn parse_search_test_and_start_path(
  explicit_test: Option<&str>,
  start_path: Option<&str>,
) -> Result<(Option<String>, Option<Vec<usize>>), String> {
  match start_path {
    Some(raw) => {
      let (test, coords) =
        resolve_scoped_test_and_path(explicit_test, raw).map_err(|error| format!("Invalid start path '{raw}': {error}"))?;
      Ok((test, Some(coords)))
    }
    None => {
      if let Some(explicit) = explicit_test
        && explicit.trim().is_empty()
      {
        return Err("--test name cannot be empty.".to_owned());
      }
      Ok((explicit_test.map(|s| s.trim().to_owned()), None))
    }
  }
}

fn parse_search_filter(filter: Option<&str>) -> Result<(Option<&str>, Option<&str>), String> {
  let Some(filter) = filter else {
    return Ok((None, None));
  };
  let mut parts = filter.split('/');
  let namespace = parts.next();
  let definition = parts.next();
  if parts.next().is_some() {
    return Err(format!(
      "Invalid filter format: '{filter}'. Use 'namespace' or 'namespace/definition'"
    ));
  }
  Ok((namespace, definition))
}

fn collect_search_results<F>(
  snapshot: &snapshot::Snapshot,
  start_path: Option<&[usize]>,
  filter: Option<&str>,
  test_name: Option<&str>,
  mut search: F,
) -> Result<SearchResults, String>
where
  F: FnMut(&Cirru, &[usize]) -> Vec<(Vec<usize>, Cirru)>,
{
  let (filter_ns, filter_def) = parse_search_filter(filter)?;
  if let (Some(ns), Some(def), Some(requested_test)) = (filter_ns, filter_def, test_name) {
    let entry = snapshot
      .files
      .get(ns)
      .ok_or_else(|| format!("Namespace '{ns}' not found"))?
      .defs
      .get(def)
      .ok_or_else(|| format!("Definition '{def}' not found in namespace '{ns}'"))?;
    if !entry.tests.iter().any(|t| t.name == requested_test) {
      let available: Vec<&str> = entry.tests.iter().map(|t| t.name.as_str()).collect();
      return if available.is_empty() {
        Err(format!("Test '{requested_test}' not found on '{ns}/{def}' (no tests attached)"))
      } else {
        Err(format!(
          "Test '{requested_test}' not found on '{ns}/{def}'. Available tests: {}",
          available.join(", ")
        ))
      };
    }
  }
  let mut all_results: SearchResults = Vec::new();

  for (ns, file_data) in &snapshot.files {
    if filter_ns.is_some_and(|filter_namespace| ns != filter_namespace) {
      continue;
    }
    for (def_name, code_entry) in &file_data.defs {
      if filter_def.is_some_and(|filter_definition| def_name != filter_definition) {
        continue;
      }
      let Some(entry_root) = entry_target_root(code_entry, test_name) else {
        continue;
      };
      let owned_search_root = if let Some(path) = start_path {
        match navigate_to_path(entry_root, path) {
          Ok(node) => Some(node),
          Err(error) => {
            eprintln!(
              "{} Failed to navigate to start path in {}/{}: {}",
              "Warning:".yellow(),
              ns,
              def_name,
              error
            );
            continue;
          }
        }
      } else {
        None
      };
      let search_root = owned_search_root.as_ref().unwrap_or(entry_root);
      let results = search(search_root, start_path.unwrap_or(&[]));
      if !results.is_empty() {
        all_results.push((ns.clone(), def_name.clone(), results));
      }
    }
  }

  all_results.sort_by(|a, b| b.2.len().cmp(&a.2.len()).then_with(|| a.0.cmp(&b.0)).then_with(|| a.1.cmp(&b.1)));
  Ok(all_results)
}

#[derive(Clone, Copy)]
struct SearchResultDisplay {
  bracket_path: bool,
  show_parent_path: bool,
}

fn print_search_results_human(
  catalog: &SearchCatalog,
  all_results: &SearchResults,
  common_opts: &SearchCommonOpts,
  display: SearchResultDisplay,
) {
  let snapshot = &catalog.snapshot;
  if all_results.is_empty() {
    println!("# Search results\n\n_No matches found._");
    return;
  }

  let total_matches: usize = all_results.iter().map(|(_, _, results)| results.len()).sum();
  println!(
    "# Search results\n\n- Matches: {total_matches}\n- Definitions: {}\n",
    all_results.len(),
  );

  let mut definition_offset = 0_usize;
  for (ns, def_name, results) in all_results {
    let source_label = catalog
      .sources
      .get(ns)
      .map(|(source, origin)| {
        let origin_label = origin.module.as_deref().unwrap_or(origin.package.as_str());
        format!("{}:{origin_label}", source.as_str())
      })
      .unwrap_or_else(|| "unknown".to_owned());
    let heading_suffix = common_opts.test.map(|name| format!(" (test `{name}`)")).unwrap_or_default();
    println!(
      "## `{ns}/{def_name}`{heading_suffix}\n\n- Matches: {}\n- Source: `{source_label}`\n",
      results.len()
    );
    print_detail_window_hint(results.len(), common_opts.detail_offset, "matches");

    if let Some(file_data) = snapshot.files.get(ns)
      && let Some(code_entry) = file_data.defs.get(def_name)
    {
      let preview_root = entry_target_root(code_entry, common_opts.test).unwrap_or(&code_entry.code);
      let total = results.len();
      let (start, end) = detailed_window(common_opts.detail_offset, total);
      let detailed_count = end.saturating_sub(start);

      for (local_index, (path, node)) in results.iter().enumerate().skip(start).take(detailed_count) {
        let cursor_index = definition_offset + local_index;
        if path.is_empty() {
          let (content, truncated) = preview_node_oneline(preview_root, 110);
          let root_label = format_scoped_path(common_opts.test, path);
          println!(
            "### Match #{cursor_index}\n\n- Path: `{root_label}`{}\n\n{}",
            if truncated { "\n- Preview: truncated" } else { "" },
            markdown_fenced_block("cirru", &content)
          );
        } else {
          let path_str = format_scoped_path(common_opts.test, path);
          let path_label = if display.bracket_path { format!("[{path_str}]") } else { path_str };
          let ((expr_preview, expr_truncated), parent_previews) =
            expression_and_parent_preview(preview_root, path, node, None, common_opts.loose);
          let (display_preview, display_truncated) = parent_previews
            .first()
            .map(|(text, truncated)| (text.as_str(), *truncated))
            .unwrap_or((expr_preview.as_str(), expr_truncated));
          println!(
            "### Match #{cursor_index}\n\n- Path: `{path_label}`{}\n\n{}",
            if display_truncated { "\n- Preview: truncated" } else { "" },
            markdown_fenced_block("cirru", display_preview)
          );
          if display.show_parent_path && common_opts.parent_path {
            let parent_path_str = snapshot_scoped_path(common_opts.test, &path[..path.len() - 1]);
            println!("- Parent: `{parent_path_str}`\n");
          }
        }
      }

      if start > 0 {
        println!(
          "_Matches #{}–#{} compressed before this window ({})._",
          definition_offset,
          definition_offset + start - 1,
          start,
        );
      }
      if end < total {
        println!(
          "_Matches #{}–#{} compressed after this window ({})._",
          definition_offset + end,
          definition_offset + total - 1,
          total - end,
        );
      }
    }

    definition_offset += results.len();
    println!();
  }

  if total_matches > 10 && common_opts.loose {
    println!("## Tip\n\nMany matches ({total_matches}); add `--exact` to show exact matches only.");
  }
}

struct SearchCommandInfo<'a> {
  envelope_command: &'static str,
  cursor_command: &'static str,
  pattern: &'a str,
  pattern_is_json: bool,
  start_path: Option<&'a str>,
  display: SearchResultDisplay,
}

fn finish_search_results(
  input_path: &str,
  catalog: &SearchCatalog,
  all_results: &SearchResults,
  common_opts: &SearchCommonOpts,
  info: SearchCommandInfo<'_>,
) -> Result<(), String> {
  if let Some(selected_index) = common_opts.set_cursor {
    let last_query = cursor_last_query(
      input_path,
      info.cursor_command,
      info.pattern,
      info.pattern_is_json,
      info.start_path,
      common_opts,
      selected_index,
    )?;
    maybe_set_cursor_from_search_results(input_path, all_results, selected_index, last_query)?;
  }

  if common_opts.compact_output {
    return Ok(());
  }
  if common_opts.format != QueryRenderFormat::Human {
    let envelope = build_search_results_value(
      info.envelope_command,
      info.pattern,
      info.pattern_is_json,
      info.start_path,
      common_opts,
      catalog,
      all_results,
    )?;
    match common_opts.format {
      QueryRenderFormat::Json => {
        let json = if common_opts.summary_only {
          serde_json::to_string(&envelope)
        } else {
          serde_json::to_string_pretty(&envelope)
        }
        .map_err(|error| format!("Failed to encode search JSON: {error}"))?;
        println!("{json}");
      }
      QueryRenderFormat::Edn => {
        println!("{}", super::format_json_value_as_edn(&envelope)?);
      }
      QueryRenderFormat::Human => unreachable!("structured search format checked above"),
    }
    return Ok(());
  }
  if common_opts.summary_only {
    let total_matches: usize = all_results.iter().map(|(_, _, matches)| matches.len()).sum();
    println!(
      "# Search results\n\n- Matches: {total_matches}\n- Definitions: {}\n",
      all_results.len()
    );
    for (namespace, definition, matches) in all_results {
      let source = catalog
        .sources
        .get(namespace)
        .map(|(source, _)| source.as_str())
        .unwrap_or("unknown");
      println!("- `{namespace}/{definition}`: {} ({source})", matches.len());
    }
    return Ok(());
  }
  print_search_results_human(catalog, all_results, common_opts, info.display);
  Ok(())
}

/// Search for leaf nodes (strings) in a definition
pub(super) fn handle_search_leaf(
  input_path: &str,
  pattern: &str,
  start_path: Option<&str>,
  common_opts: &SearchCommonOpts,
) -> Result<(), String> {
  let (resolved_test, parsed_start_path) = parse_search_test_and_start_path(common_opts.test, start_path)?;
  let mut effective_opts = common_opts.clone();
  effective_opts.test = resolved_test.as_deref();
  let catalog = load_snapshot_for_search(input_path, &effective_opts)?;
  let all_results = collect_search_results(
    &catalog.snapshot,
    parsed_start_path.as_deref(),
    effective_opts.filter,
    effective_opts.test,
    |search_root, base_path| {
      search_leaf_nodes(
        search_root,
        pattern,
        effective_opts.loose,
        effective_opts.regex,
        effective_opts.max_depth,
        base_path,
      )
    },
  )?;

  finish_search_results(
    input_path,
    &catalog,
    &all_results,
    &effective_opts,
    SearchCommandInfo {
      envelope_command: "query.search",
      cursor_command: "search",
      pattern,
      pattern_is_json: false,
      start_path,
      display: SearchResultDisplay {
        bracket_path: false,
        show_parent_path: true,
      },
    },
  )
}

/// Search for structural expressions across project or in filtered scope
pub(super) fn handle_search_expr(
  input_path: &str,
  pattern: &str,
  json: bool,
  start_path: Option<&str>,
  common_opts: &SearchCommonOpts,
) -> Result<(), String> {
  let (resolved_test, parsed_start_path) = parse_search_test_and_start_path(common_opts.test, start_path)?;
  let mut effective_opts = common_opts.clone();
  effective_opts.test = resolved_test.as_deref();
  let catalog = load_snapshot_for_search(input_path, &effective_opts)?;

  let pattern_node = if json {
    let json_val: serde_json::Value = serde_json::from_str(pattern).map_err(|e| format!("Failed to parse JSON pattern: {e}"))?;
    json_to_cirru(&json_val)?
  } else {
    cirru_parser::parse(pattern)
      .map_err(|e| format!("Failed to parse Cirru pattern: {e}"))?
      .first()
      .ok_or("Pattern is empty")?
      .clone()
  };

  let all_results = collect_search_results(
    &catalog.snapshot,
    parsed_start_path.as_deref(),
    effective_opts.filter,
    effective_opts.test,
    |search_root, base_path| {
      search_expr_nodes(
        search_root,
        &pattern_node,
        effective_opts.loose,
        effective_opts.max_depth,
        base_path,
      )
    },
  )?;

  finish_search_results(
    input_path,
    &catalog,
    &all_results,
    &effective_opts,
    SearchCommandInfo {
      envelope_command: "query.search-expr",
      cursor_command: "search-expr",
      pattern,
      pattern_is_json: json,
      start_path,
      display: SearchResultDisplay {
        bracket_path: true,
        show_parent_path: false,
      },
    },
  )
}

/// Helper function to convert JSON to Cirru
fn json_to_cirru(json: &serde_json::Value) -> Result<Cirru, String> {
  match json {
    serde_json::Value::String(s) => Ok(Cirru::Leaf(s.as_str().into())),
    serde_json::Value::Array(arr) => {
      let items: Result<Vec<_>, _> = arr.iter().map(json_to_cirru).collect();
      Ok(Cirru::List(items?))
    }
    _ => Err("Pattern must be a string or array".to_string()),
  }
}

/// Print search results with parent context
/// Search for leaf nodes with exact or loose matching
fn search_leaf_nodes(
  node: &Cirru,
  pattern: &str,
  loose: bool,
  regex: bool,
  max_depth: usize,
  current_path: &[usize],
) -> Vec<(Vec<usize>, Cirru)> {
  let mut results = Vec::new();

  // Check depth limit
  if max_depth > 0 && current_path.len() >= max_depth {
    return results;
  }

  // Compile regex once if needed
  let regex_pattern = if regex {
    match regex::Regex::new(pattern) {
      Ok(r) => Some(r),
      Err(e) => {
        eprintln!("{} Invalid regex '{}': {}", "Error:".red().bold(), pattern, e);
        return results;
      }
    }
  } else {
    None
  };

  // Only match leaf nodes
  match node {
    Cirru::Leaf(s) => {
      let matches = if regex {
        regex_pattern.as_ref().is_some_and(|r| r.is_match(s))
      } else if loose {
        // Loose: check if leaf contains pattern
        s.to_lowercase().contains(&pattern.to_lowercase())
      } else {
        // Exact: check if leaf equals pattern
        s.as_ref() == pattern
      };

      if matches {
        results.push((current_path.to_vec(), node.clone()));
      }
    }
    Cirru::List(items) => {
      // Recursively search children
      for (i, item) in items.iter().enumerate() {
        let mut new_path = current_path.to_vec();
        new_path.push(i);
        results.extend(search_leaf_nodes(item, pattern, loose, regex, max_depth, &new_path));
      }
    }
  }

  results
}

fn search_expr_nodes(node: &Cirru, pattern: &Cirru, loose: bool, max_depth: usize, current_path: &[usize]) -> Vec<(Vec<usize>, Cirru)> {
  let mut results = Vec::new();

  if max_depth > 0 && current_path.len() >= max_depth {
    return results;
  }

  // Check if current node matches pattern
  let matches = if loose {
    contains_pattern(node, pattern)
  } else {
    matches_exact_structure(node, pattern)
  };

  if matches {
    results.push((current_path.to_vec(), node.clone()));
  }

  // Recursively search children
  if let Cirru::List(items) = node {
    for (i, item) in items.iter().enumerate() {
      let mut new_path = current_path.to_vec();
      new_path.push(i);
      results.extend(search_expr_nodes(item, pattern, loose, max_depth, &new_path));
    }
  }

  results
}

/// Check if node starts with pattern (prefix matching)
/// In loose mode, pattern must match from the beginning of the list
fn contains_pattern(node: &Cirru, pattern: &Cirru) -> bool {
  match (node, pattern) {
    // Leaf nodes: check string containment
    (Cirru::Leaf(s), Cirru::Leaf(p)) => s.to_lowercase().contains(&p.as_ref().to_lowercase()),

    // List: pattern must match from the beginning (prefix match)
    (Cirru::List(items), Cirru::List(pattern_items)) => {
      if pattern_items.is_empty() {
        return true;
      }

      // Pattern must not be longer than the actual list
      if pattern_items.len() > items.len() {
        return false;
      }

      // Check if pattern matches from the beginning using prefix matching
      for (i, pattern_item) in pattern_items.iter().enumerate() {
        if !matches_prefix_structure(&items[i], pattern_item) {
          return false;
        }
      }
      true
    }

    _ => false,
  }
}

/// Check if node matches pattern as a prefix (allows node to be longer than pattern)
fn matches_prefix_structure(node: &Cirru, pattern: &Cirru) -> bool {
  crate::cli_handlers::structural_pattern::match_structure(node, pattern, true, false).is_some()
}

/// Check if node exactly matches pattern structure
fn matches_exact_structure(node: &Cirru, pattern: &Cirru) -> bool {
  crate::cli_handlers::structural_pattern::match_structure(node, pattern, false, false).is_some()
}

// ═══════════════════════════════════════════════════════════════════════════════
// L4: path expression resolver
// ═══════════════════════════════════════════════════════════════════════════════

pub(crate) fn resolve_path_expression(root: &Cirru, selector: &str) -> Result<Vec<usize>, String> {
  // Parse the selector as Cirru
  let parsed = cirru_parser::parse(selector).map_err(|e| format!("Failed to parse path selector: {e}"))?;
  let Some(first) = parsed.first() else {
    return Err("Empty path selector".to_string());
  };

  // Verify it starts with "path"
  let Cirru::List(steps) = first else {
    return Err("Path expression must be a list starting with 'path'".to_string());
  };
  if steps.is_empty() {
    return Err("Empty path expression".to_string());
  }
  let Cirru::Leaf(head) = &steps[0] else {
    return Err("Path expression must start with 'path'".to_string());
  };
  if head.as_ref() != "path" {
    return Err(format!("Expected 'path' at start, got '{head}'"));
  }

  // Walk the selectors
  let mut current_node = root.clone();
  let mut current_path: Vec<usize> = vec![];

  for step in &steps[1..] {
    match step {
      Cirru::Leaf(leaf_val) => {
        // Bare leaf: match the current node as a leaf
        let Cirru::Leaf(current_leaf) = &current_node else {
          return Err(format!("Expected leaf but got list at path {}", format_path(&current_path)));
        };
        if current_leaf.as_ref() != leaf_val.as_ref() {
          return Err(format!(
            "Leaf mismatch at path {}: expected {:?}, got {:?}",
            format_path(&current_path),
            leaf_val.as_ref(),
            current_leaf.as_ref()
          ));
        }
        // Leaf matched — search next sibling by going up and right
        // For simplicity, we just verify and move on
      }
      Cirru::List(selector_list) => {
        if selector_list.is_empty() {
          return Err("Empty selector".to_string());
        }
        let Cirru::Leaf(op) = &selector_list[0] else {
          return Err("Selector must start with an operator leaf".to_string());
        };
        match op.as_ref() {
          "heading" => {
            // Match current node's children against pattern
            let Cirru::List(ref current_children) = current_node else {
              return Err("heading requires a list node".to_string());
            };
            let pattern = &selector_list[1..];
            if !starts_with_pattern(current_children, pattern) {
              return Err(format!(
                "heading mismatch at path {}: node does not start with expected pattern",
                format_path(&current_path)
              ));
            }
          }
          "nth" => {
            if selector_list.len() < 2 {
              return Err("nth requires an index argument".to_string());
            }
            let Cirru::Leaf(idx_leaf) = &selector_list[1] else {
              return Err("nth index must be a number".to_string());
            };
            let idx: usize = idx_leaf
              .as_ref()
              .parse()
              .map_err(|_| format!("Invalid nth index: '{}'", idx_leaf.as_ref()))?;
            let Cirru::List(ref children) = current_node else {
              return Err("nth requires a list node".to_string());
            };
            if idx >= children.len() {
              return Err(format!("nth index {} out of bounds ({} children)", idx, children.len()));
            }
            current_path.push(idx);
            current_node = children[idx].clone();
          }
          _ => return Err(format!("Unknown selector: '{}'", op.as_ref())),
        }
      }
    }
  }

  Ok(current_path)
}

fn starts_with_pattern(node_children: &[Cirru], pattern: &[Cirru]) -> bool {
  if pattern.len() > node_children.len() {
    return false;
  }
  for (i, pat) in pattern.iter().enumerate() {
    match pat {
      Cirru::Leaf(pat_leaf) => {
        let Cirru::Leaf(child_leaf) = &node_children[i] else {
          return false;
        };
        if child_leaf.as_ref() != pat_leaf.as_ref() {
          return false;
        }
      }
      Cirru::List(pat_list) => {
        let Cirru::List(child_list) = &node_children[i] else {
          return false;
        };
        if !starts_with_pattern(child_list, pat_list) {
          return false;
        }
      }
    }
  }
  true
}
