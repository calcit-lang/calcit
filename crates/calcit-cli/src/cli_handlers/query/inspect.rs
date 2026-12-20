//! Namespace, definition, examples, tests, peek, config, and error inspection handlers.

use super::context::{js_ffi_query_info, render_js_ffi_info};
use super::schema::{
  core_proc_failure, core_runtime_call_arity, definition_schema_cirru, format_query_schema, format_query_schema_oneline,
  format_schema_display, intrinsic_checker_rules, lookup_special_builtin_query_meta, render_proc_failure, render_runtime_call_arity,
  schema_cases_lines, write_intrinsic_checker_rules, write_schema_cases,
};
use super::type_query::{prepare_program_code_data_for_query, prepare_program_for_type_query};
use super::{
  QueryRenderFormat, SemanticQueryEnvelope, cirru_to_json, emit_query_structured, load_main_snapshot, load_snapshot,
  load_snapshot_for_namespace, load_snapshot_for_namespaces, parse_query_render_format, parse_target, semantic_revision,
  truncate_chars_with_dots,
};
use crate::cli_args::{ConfigCommand, ConfigShowCommand, ConfigSubcommand, QueryConfigCommand, QueryDefCommand, QueryDefsCommand};
use crate::cli_handlers::chunk_display::{ChunkDisplayOptions, ChunkedDisplay, maybe_chunk_node};
use crate::cli_handlers::common::{
  cirru_to_json_value, deps_path_for_snapshot, emit_cli_output, markdown_fenced_block, print_cli_warning_block,
  resolve_definition_lookup,
};
use crate::cli_handlers::stdout::{cli_print as print, cli_println as println};
use crate::cli_handlers::structured_output::{StructuredOutputFormat, json_value_to_edn};
use crate::cli_handlers::tips::command_guidance_enabled;
use calcit_core::CalcitTypeAnnotation;
use calcit_core::data::edn::format_edn_display;
use calcit_core::js_ffi_source::{JsFfiSource, parse_js_source};
use calcit_core::project_state::{self, ERROR_STATE_FILE};
use calcit_core::runner;
use calcit_core::snapshot;
use calcit_core::util::string::strip_shebang;
use cirru_edn::EdnTag;
use cirru_parser::Cirru;
use colored::Colorize;
use std::collections::HashSet;
use std::fmt::Write as _;
use std::fs;
use std::path::Path;
use std::sync::Arc;

/// Handle `query ns` - list namespaces or show ns details
pub(super) fn handle_ns(
  input_path: &str,
  namespace: Option<&str>,
  include_deps: bool,
  format: StructuredOutputFormat,
  entry: Option<&str>,
) -> Result<(), String> {
  // If namespace is provided, show details (merged read-ns functionality)
  if let Some(ns_name) = namespace {
    return handle_ns_details(input_path, ns_name, format, entry);
  }

  // Otherwise list all namespaces
  if !Path::new(input_path).exists() {
    return Err(format!("{input_path} does not exist"));
  }

  let mut content = fs::read_to_string(input_path).map_err(|e| format!("Failed to read file: {e}"))?;
  strip_shebang(&mut content);
  let data = cirru_edn::parse(&content).map_err(|e| {
    eprintln!("\nFailed to parse file '{input_path}':");
    eprintln!("{e}");
    format!("Failed to parse file '{input_path}'")
  })?;
  let main_snapshot = snapshot::load_snapshot_data_for_source_tools(&data, input_path)?;
  let main_package = main_snapshot.package.clone();

  let snapshot = if include_deps {
    load_snapshot(input_path, entry)?
  } else {
    main_snapshot
  };

  let mut namespaces: Vec<&String> = snapshot.files.keys().collect();
  namespaces.sort();

  let filtered: Vec<_> = namespaces
    .iter()
    .filter(|ns| {
      if !include_deps {
        ns.as_str() == main_package || ns.starts_with(&format!("{main_package}."))
      } else {
        true
      }
    })
    .collect();

  if format != StructuredOutputFormat::Human {
    let generated: Vec<_> = filtered.iter().filter(|ns| snapshot::is_generated_namespace(ns)).collect();
    return format.print_value(&serde_json::json!({
      "schema_version": 1,
      "command": "query.ns",
      "data": {
        "include_dependencies": include_deps,
        "count": filtered.len(),
        "namespaces": filtered,
        "generated": generated,
      },
    }));
  }

  println!(
    "{} ({} namespaces)",
    if include_deps { "All namespaces:" } else { "Project namespaces:" }.bold(),
    filtered.len()
  );

  for ns in &filtered {
    if snapshot::is_generated_namespace(ns) {
      println!("  {} {}", ns.cyan(), "(generated, not in Snapshot)".dimmed());
    } else {
      println!("  {}", ns.cyan());
    }
  }

  Ok(())
}

/// Print the namespace's `FileEntry` data as stored in the Snapshot, the input `edit ns` accepts.
pub(super) fn handle_ns_cirru_view(input_path: &str, namespace: &str, entry: Option<&str>) -> Result<(), String> {
  if snapshot::is_generated_namespace(namespace) {
    return Err(format!(
      "Namespace '{namespace}' is generated at load time and is not stored in the Snapshot, so it has no FileEntry source to edit"
    ));
  }
  let snapshot = load_snapshot_for_namespace(input_path, namespace, entry)?;
  let file_data = snapshot
    .files
    .get(namespace)
    .ok_or_else(|| format!("Namespace '{namespace}' not found"))?;
  print!("{}", crate::cli_handlers::ns_view::render_ns_view(file_data)?);
  Ok(())
}

/// Handle `query ns <namespace>` - show ns details
pub(super) fn handle_ns_details(
  input_path: &str,
  namespace: &str,
  format: StructuredOutputFormat,
  entry: Option<&str>,
) -> Result<(), String> {
  let snapshot = load_snapshot_for_namespace(input_path, namespace, entry)?;

  let file_data = snapshot
    .files
    .get(namespace)
    .ok_or_else(|| format!("Namespace '{namespace}' not found"))?;
  let generated = snapshot::is_generated_namespace(namespace);

  if format != StructuredOutputFormat::Human {
    return format.print_value(&serde_json::json!({
      "schema_version": 1,
      "command": "query.ns",
      "data": {
        "namespace": namespace,
        "generated": generated,
        "doc": file_data.ns.doc,
        "ns_code": cirru_to_json_value(&file_data.ns.code),
        "definition_count": file_data.defs.len(),
      },
    }));
  }

  if generated {
    println!("{}", "Generated at load time, not stored in the Snapshot.".dimmed());
  }

  if !file_data.ns.doc.is_empty() {
    println!("{} {}", "Doc:".bold(), file_data.ns.doc);
  }

  println!("\n{}", "NS declaration:".bold());
  let ns_str =
    cirru_parser::format(std::slice::from_ref(&file_data.ns.code), true.into()).unwrap_or_else(|_| "(failed to format)".to_string());
  println!("{}", ns_str.dimmed());

  println!("\n{} {}", "Definitions:".bold(), file_data.defs.len());

  Ok(())
}

fn parse_query_tag(raw: &str) -> Result<EdnTag, String> {
  let trimmed = raw.trim();
  if trimmed.is_empty() {
    return Err("empty tag".to_string());
  }
  let name = trimmed.strip_prefix(':').unwrap_or(trimmed);
  if name.is_empty() {
    return Err(format!("invalid tag: {raw}"));
  }
  Ok(EdnTag::new(name))
}

fn format_tags_display(tags: &HashSet<EdnTag>) -> String {
  let mut items: Vec<String> = tags.iter().map(|tag| format!(":{}", tag.ref_str())).collect();
  items.sort();
  items.join(",")
}

/// One-line signature for a namespace overview: the schema when declared,
/// otherwise the declaration head such as `defn greet (name)`.
pub(super) fn definition_signature(entry: &snapshot::CodeEntry) -> String {
  if let Ok(Some(schema)) = definition_schema_cirru(&entry.schema, true)
    && let Ok(text) = format_query_schema_oneline(&schema)
  {
    return text;
  }
  let Cirru::List(items) = &entry.code else {
    return "(untyped)".to_owned();
  };
  // Keep the parameter list of function-like declarations; values such as a
  // `defref` initializer stay out of the overview.
  let takes_params = items
    .first()
    .is_some_and(|head| ["defn", "defmacro", "defcomp", "defeffect"].iter().any(|name| head.eq_leaf(name)));
  let keep = if takes_params && matches!(items.get(2), Some(Cirru::List(_))) {
    3
  } else {
    2
  };
  let head = Cirru::List(items.iter().take(keep).cloned().collect());
  let text = head.format_one_liner().unwrap_or_else(|_| "(untyped)".to_owned());
  format!("(untyped) {text}")
}

pub(super) fn handle_defs(input_path: &str, opts: &QueryDefsCommand, entry: Option<&str>) -> Result<(), String> {
  let format = parse_query_render_format(&opts.format)?;
  let filter_tag = opts.tag.as_deref().map(parse_query_tag).transpose()?;
  let namespace = &opts.namespace;
  let snapshot = load_snapshot_for_namespace(input_path, namespace, entry)?;

  let file_data = snapshot
    .files
    .get(namespace)
    .ok_or_else(|| format!("Namespace '{namespace}' not found"))?;

  let mut defs: Vec<&String> = file_data.defs.keys().collect();
  defs.sort();
  let total = defs.len();

  if let Some(tag) = &filter_tag {
    defs.retain(|def| file_data.defs[*def].tags.contains(tag));
  }

  if format != QueryRenderFormat::Human {
    let definitions = defs
      .iter()
      .map(|name| {
        let mut definition = serde_json::json!({ "name": name });
        if opts.signatures {
          definition["signature"] = serde_json::json!(definition_signature(&file_data.defs[*name]));
        }
        definition
      })
      .collect::<Vec<_>>();
    let data = serde_json::json!({
      "namespace": namespace,
      "count": defs.len(),
      "definition_count": total,
      "filters": {
        "tag": filter_tag.as_ref().map(EdnTag::ref_str),
        "signatures": opts.signatures,
      },
      "definitions": definitions,
    });
    let fingerprint = serde_json::to_string(&data).map_err(|error| format!("Failed to encode definition list: {error}"))?;
    return emit_query_structured(
      &SemanticQueryEnvelope {
        schema_version: 1,
        command: "query.defs",
        revision: semantic_revision(&["query.defs", &fingerprint]),
        data,
        diagnostics: vec![],
        next: vec![],
      },
      format,
      "definition list",
    );
  }

  if let Some(tag) = &filter_tag {
    println!(
      "{} {} (filtered by {}, {} total)",
      "Definitions:".bold(),
      defs.len(),
      format!(":{}", tag.ref_str()).yellow(),
      total
    );
  } else {
    println!("{} {}", "Definitions:".bold(), defs.len());
  }

  for def in &defs {
    let entry = &file_data.defs[*def];
    let tags_hint = if entry.tags.is_empty() {
      String::new()
    } else {
      format!(" [{}]", format_tags_display(&entry.tags))
    };
    let schema_hint = if opts.signatures {
      format!("  {}", definition_signature(entry))
    } else if !snapshot::schema_annotation_is_missing(&entry.schema) {
      " [schema]".to_owned()
    } else {
      String::new()
    };
    if !entry.doc.is_empty() {
      let doc_first_line = entry.doc.lines().next().unwrap_or("");
      let doc_display = truncate_chars_with_dots(doc_first_line, 50);
      println!(
        "  {}{}{} - {}",
        def.green(),
        tags_hint.yellow(),
        schema_hint.dimmed(),
        doc_display.dimmed()
      );
    } else {
      println!("  {}{}{}", def.green(), tags_hint.yellow(), schema_hint.dimmed());
    }
  }

  Ok(())
}

pub(super) fn handle_config(input_path: &str, opts: &QueryConfigCommand) -> Result<(), String> {
  let format = parse_query_render_format(&opts.format)?;
  if format != QueryRenderFormat::Human {
    let command = ConfigCommand {
      subcommand: ConfigSubcommand::Show(ConfigShowCommand {
        entry: None,
        format: opts.format.clone(),
      }),
    };
    return crate::cli_handlers::config::handle_config_command(&command, input_path);
  }
  let snapshot = load_main_snapshot(input_path)?;

  println!("# Project configuration\n");
  println!("Package: `{}`\n", snapshot.package);
  let deps_path = deps_path_for_snapshot(input_path);
  println!("Version: managed in `deps.cirru` (use `caps version get {deps_path}`).\n");
  println!("## Snapshot entries\n");

  let mut names: Vec<&String> = snapshot.entries.keys().collect();
  names.sort();

  for name in names {
    let entry = snapshot
      .entries
      .get(name)
      .ok_or_else(|| format!("Missing entry config for '{name}'"))?;

    println!("### `{name}`\n");
    println!("- Mode: `{}`", entry.mode);
    println!("- Init: `{}`", entry.init_fn);
    println!("- Reload: `{}`", entry.reload_fn);
    println!("- Modules: `{:?}`", entry.modules);
    println!("- Type slots: `{:?}`\n", entry.type_slots);
  }

  Ok(())
}

pub(super) fn handle_error(input_path: &str) -> Result<(), String> {
  let project_directory = project_state::project_directory_for_snapshot(input_path);
  let error_file = project_state::state_file(project_directory, ERROR_STATE_FILE);
  let legacy_error_file = project_directory.join(".calcit-error.cirru");
  let mut selected_file = None;
  for candidate in [&error_file, &legacy_error_file] {
    // Only an absent path permits fallback; a broken symlink or unreadable
    // current file must not silently reveal an older diagnostic instead.
    match fs::symlink_metadata(candidate) {
      Ok(_) => {
        selected_file = Some(candidate);
        break;
      }
      Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
        if let Some(parent) = candidate.parent() {
          match fs::symlink_metadata(parent) {
            Ok(metadata) if metadata.is_symlink() => {
              fs::metadata(parent).map_err(|error| format!("Failed to get metadata of error file: {error}"))?;
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(format!("Failed to get metadata of error file: {error}")),
          }
        }
      }
      Err(error) => return Err(format!("Failed to get metadata of error file: {error}")),
    }
  }

  let Some(error_file) = selected_file else {
    println!("{}", "No .calcit/error.cirru file found.".yellow());
    if command_guidance_enabled() {
      println!();
      println!("{}", "Next steps:".blue().bold());
      println!("  • Start watcher: {} or {}", "calcit".cyan(), "calcit js".cyan());
      println!("  • Run syntax check: {}", "calcit --check-only".cyan());
    }
    return Ok(());
  };

  let metadata = fs::metadata(error_file).map_err(|e| format!("Failed to get metadata of error file: {e}"))?;
  if let Ok(modified) = metadata.modified()
    && let Ok(elapsed) = modified.elapsed()
    && elapsed.as_secs() > 10
  {
    println!(
      "{}",
      format!("Warning: {} was modified {} seconds ago.", error_file.display(), elapsed.as_secs()).yellow()
    );
    println!("{}", "It might be outdated, please recompile or check the watcher.".yellow());
    println!();
  }

  let content = fs::read_to_string(error_file).map_err(|e| format!("Failed to read error file: {e}"))?;
  if error_file == &legacy_error_file {
    eprintln!("Reading legacy error state from '{}' without moving it.", error_file.display());
  }

  if content.trim().is_empty() {
    println!("{}", "✓ Error file is empty (no recent errors).".green());
    println!();
    println!("{}", "Your code compiled successfully!".dimmed());
    println!(
      "{}",
      "Note: this only reflects recent Calcit parsing/preprocess/runtime status; still validate browser rendering, CSS values, and external side effects separately."
        .dimmed()
    );
  } else {
    println!("{}", "Last error stack trace:".bold().red());
    println!("{content}");
    if command_guidance_enabled() {
      println!();
      println!("{}", "Next steps to fix:".blue().bold());
      println!("  • Search for error location: {} '<symbol>'", "calcit query search".cyan());
      println!("  • View definition: {} '<ns/def>'", "calcit query def".cyan());
      println!("  • Find usages: {} '<ns/def>'", "calcit query usages".cyan());
      println!();
      println!("{}", "Tip: After fixing, watcher will recompile automatically (~300ms).".dimmed());
    }
    println!(
      "{}",
      "Note: even when this clears, non-Calcit issues like CSS strings, DOM behavior, and external integrations can still be wrong."
        .dimmed()
    );
  }

  Ok(())
}

fn render_chunked_display(display: &ChunkedDisplay) -> String {
  let mut out = String::new();
  let _ = writeln!(&mut out, "## Chunked Cirru\n");
  let _ = writeln!(
    &mut out,
    "nodes: {}, branches: {}, leaves: {}, max depth: {}, fragments: {}\n",
    display.total.nodes,
    display.total.branches,
    display.total.leaves,
    display.total.max_depth,
    display.fragments.len()
  );
  let _ = writeln!(&mut out);

  for fragment in &display.fragments {
    let _ = writeln!(&mut out, "### Fragment `{}`\n", fragment.id);
    let _ = writeln!(
      &mut out,
      "- Coordinate: `{}`\n- Nodes: {}\n- Max depth: {}\n",
      fragment.coord, fragment.nodes, fragment.depth
    );
    out.push_str(&markdown_fenced_block("cirru", &fragment.cirru));
    let _ = writeln!(&mut out);
  }

  out
}

/// Print only `quote $ <definition>`, the exact input `edit def --overwrite
/// --input-format cirru` accepts, so a read can be edited and written back.
pub(super) fn handle_def_cirru_view(input_path: &str, namespace: &str, definition: &str, entry: Option<&str>) -> Result<(), String> {
  let snapshot = load_snapshot_for_namespace(input_path, namespace, entry)?;
  let file_data = snapshot
    .files
    .get(namespace)
    .ok_or_else(|| format!("Namespace '{namespace}' not found"))?;
  let lookup = resolve_definition_lookup(namespace, definition, file_data.defs.keys().map(|name| name.as_str()), false)?;
  let code_entry = file_data
    .defs
    .get(lookup.resolved.as_str())
    .ok_or_else(|| format!("Definition '{namespace}/{definition}' has no source in this Snapshot"))?;
  let quoted = Cirru::List(vec![Cirru::Leaf(Arc::from("quote")), code_entry.code.clone()]);
  // Only print a view that parses back to the stored node, so writing it back is lossless.
  let text = [true, false]
    .into_iter()
    .filter_map(|use_inline| cirru_parser::format(std::slice::from_ref(&quoted), cirru_parser::CirruWriterOptions { use_inline }).ok())
    .find(|text| cirru_parser::parse(text).is_ok_and(|parsed| parsed == [quoted.clone()]))
    .ok_or_else(|| format!("Cannot render `{namespace}/{definition}` as Cirru text that parses back to the same source"))?;
  print!("{}", text.trim_start_matches('\n'));
  if !text.ends_with('\n') {
    println!();
  }
  Ok(())
}

fn validate_def_opts(opts: &QueryDefCommand, is_batch: bool) -> Result<(), String> {
  if opts.summary && opts.only.is_some() {
    return Err("`query def` accepts either `--summary` or `--only`, not both.".to_owned());
  }
  if let Some(only) = opts.only.as_deref()
    && !matches!(only, "examples" | "tests")
  {
    return Err(format!(
      "Unsupported `query def --only` value '{only}'. Expected `examples` or `tests`."
    ));
  }
  if opts.summary && (opts.format == "cirru" || opts.raw) {
    return Err("`query def --summary` cannot be combined with `--format cirru` or `--raw`.".to_owned());
  }
  if opts.only.is_some() && opts.raw {
    return Err("`query def --only` cannot be combined with `--raw`.".to_owned());
  }
  if is_batch && opts.format == "cirru" {
    return Err("`query def --format cirru` only supports a single target.".to_owned());
  }
  if opts.expanded && (opts.summary || opts.only.is_some() || opts.format == "cirru") {
    return Err("`query def --expanded` cannot be combined with `--summary`, `--only`, or `--format cirru`.".to_owned());
  }
  Ok(())
}

fn build_def_structured_item(
  input_path: &str,
  snapshot: &snapshot::Snapshot,
  namespace: &str,
  definition: &str,
  opts: &QueryDefCommand,
) -> Result<(serde_json::Value, Option<String>, Option<cirru_edn::Edn>), String> {
  let file_data = snapshot
    .files
    .get(namespace)
    .ok_or_else(|| format!("Namespace '{namespace}' not found"))?;

  if !file_data.defs.contains_key(definition)
    && let Some(meta) = lookup_special_builtin_query_meta(namespace, definition)?
  {
    let schema = meta
      .schema
      .as_function()
      .map(|annot| annot.to_schema_edn())
      .unwrap_or(cirru_edn::Edn::Nil);
    let layer = runner::preprocess::classify_special_builtin(namespace, definition, meta.semantic_tags).as_str();
    let mut data = match opts.only.as_deref() {
      Some("examples") => serde_json::json!({
        "id": format!("{namespace}/{definition}"),
        "examples": meta.examples.iter().map(cirru_to_json).collect::<Vec<_>>(),
        "builtin": true,
        "kind": "special-proc",
      }),
      Some("tests") => serde_json::json!({
        "id": format!("{namespace}/{definition}"),
        "tests": [],
        "builtin": true,
        "kind": "special-proc",
      }),
      _ if opts.summary => serde_json::json!({
        "id": format!("{namespace}/{definition}"),
        "doc": meta.doc,
        "tags": meta.semantic_tags,
        "examples_count": meta.examples.len(),
        "tests_count": 0,
        "schema": cirru_to_json(&snapshot::schema_edn_to_cirru(&schema)?),
        "cases": schema_cases_lines(meta.schema.as_ref())?,
        "checker_rules": intrinsic_checker_rules(namespace, definition, meta.schema.as_ref()),
        "builtin": true,
        "kind": "special-proc",
        "layer": layer,
      }),
      _ => serde_json::json!({
        "id": format!("{namespace}/{definition}"),
        "doc": meta.doc,
        "tags": meta.semantic_tags,
        "examples": meta.examples.iter().map(cirru_to_json).collect::<Vec<_>>(),
        "tests": [],
        "code": null,
        "schema": cirru_to_json(&snapshot::schema_edn_to_cirru(&schema)?),
        "ffi": null,
        "ffi_edn": null,
        "builtin": true,
        "kind": "special-proc",
        "layer": layer,
      }),
    };
    if let Some(arity) = meta.runtime_arity {
      data["runtime_arity"] = serde_json::to_value(arity).map_err(|error| format!("Failed to encode runtime arity: {error}"))?;
    }
    if opts.expanded {
      data["expanded_code"] = serde_json::Value::Null;
      data["expansion_changed"] = serde_json::json!(false);
      data["expansion_steps"] = serde_json::json!(0);
      data["macros_applied"] = serde_json::json!([]);
    }
    return Ok((data, None, None));
  }

  let lookup = resolve_definition_lookup(namespace, definition, file_data.defs.keys().map(|name| name.as_str()), true)?;
  if let Some(warning) = lookup.warning.as_deref() {
    print_cli_warning_block(warning);
  }
  let resolved_definition = lookup.resolved;
  let code_entry = file_data
    .defs
    .get(resolved_definition.as_str())
    .expect("resolved definition exists");

  let revision = Some(snapshot::definition_revision(code_entry)?);
  if opts.only.as_deref() == Some("examples") {
    let data = serde_json::json!({
      "id": format!("{namespace}/{resolved_definition}"),
      "examples": code_entry.examples.iter().map(cirru_to_json).collect::<Vec<_>>(),
    });
    return Ok((data, revision, None));
  }
  if opts.only.as_deref() == Some("tests") {
    let data = serde_json::json!({
      "id": format!("{namespace}/{resolved_definition}"),
      "tests": code_entry.tests.iter().map(test_entry_to_json).collect::<Vec<_>>(),
    });
    return Ok((data, revision, None));
  }
  if opts.summary {
    let mut tags: Vec<String> = code_entry.tags.iter().map(|tag| tag.ref_str().to_string()).collect();
    tags.sort();
    let layer = runner::preprocess::classify_code_entry(namespace, &resolved_definition, code_entry).as_str();
    let mut data = serde_json::json!({
      "id": format!("{namespace}/{resolved_definition}"),
      "layer": layer,
      "doc": code_entry.doc,
      "tags": tags,
      "schema": definition_schema_cirru(&code_entry.schema, false)?.map(|cirru| cirru_to_json(&cirru)),
      "cases": schema_cases_lines(code_entry.schema.as_ref())?,
      "checker_rules": intrinsic_checker_rules(namespace, resolved_definition.as_str(), code_entry.schema.as_ref()),
      "examples_count": code_entry.examples.len(),
      "tests_count": code_entry.tests.len(),
    });
    if let Some(arity) = core_runtime_call_arity(namespace, &resolved_definition, code_entry) {
      data["runtime_arity"] = serde_json::to_value(arity).map_err(|error| format!("Failed to serialize runtime arity: {error}"))?;
    }
    if let Some(failure) = core_proc_failure(namespace, &resolved_definition, code_entry) {
      data["failure"] = serde_json::to_value(failure).map_err(|error| format!("Failed to serialize failure class: {error}"))?;
    }
    return Ok((data, revision, None));
  }

  let layer = runner::preprocess::classify_code_entry(namespace, &resolved_definition, code_entry).as_str();
  let mut data = code_entry_to_json(code_entry)?;
  data["id"] = serde_json::json!(format!("{namespace}/{resolved_definition}"));
  data["layer"] = serde_json::json!(layer);
  if let Some(arity) = core_runtime_call_arity(namespace, &resolved_definition, code_entry) {
    data["runtime_arity"] = serde_json::to_value(arity).map_err(|error| format!("Failed to serialize runtime arity: {error}"))?;
  }
  if let Some(failure) = core_proc_failure(namespace, &resolved_definition, code_entry) {
    data["failure"] = serde_json::to_value(failure).map_err(|error| format!("Failed to serialize failure class: {error}"))?;
  }
  data["ffi_edn"] = data["ffi"].take();
  data["ffi"] = serde_json::to_value(&code_entry.ffi).map_err(|e| format!("Failed to serialize FFI metadata: {e}"))?;
  data["js_ffi"] = serde_json::to_value(
    code_entry
      .ffi
      .as_ref()
      .and_then(|ffi| js_ffi_query_info(input_path, snapshot, namespace, ffi)),
  )
  .map_err(|error| format!("Failed to serialize JavaScript FFI provenance: {error}"))?;
  if opts.expanded {
    let expansion = runner::preprocess::expand_cirru_macros_in_ns(&code_entry.code, namespace, &resolved_definition)?;
    data["expanded_code"] = cirru_to_json(&expansion.expanded);
    data["expansion_changed"] = serde_json::json!(expansion.changed);
    data["expansion_steps"] = serde_json::json!(expansion.expansion_steps);
    data["macros_applied"] = serde_json::json!(expansion.macros_applied);
  }
  Ok((data, revision, code_entry.ffi.clone()))
}

fn render_def_human_section(
  input_path: &str,
  snapshot: &snapshot::Snapshot,
  namespace: &str,
  definition: &str,
  opts: &QueryDefCommand,
) -> Result<(String, bool), String> {
  if opts.summary {
    return render_peek_human(snapshot, namespace, definition);
  }
  match opts.only.as_deref() {
    Some("examples") => return render_examples_human_from_snapshot(snapshot, namespace, definition),
    Some("tests") => return render_tests_human_from_snapshot(snapshot, namespace, definition),
    _ => {}
  }

  let file_data = snapshot
    .files
    .get(namespace)
    .ok_or_else(|| format!("Namespace '{namespace}' not found"))?;

  if !file_data.defs.contains_key(definition)
    && let Some(meta) = lookup_special_builtin_query_meta(namespace, definition)?
  {
    let layer = runner::preprocess::classify_special_builtin(namespace, definition, meta.semantic_tags).as_str();
    let mut out = String::new();
    let _ = writeln!(&mut out, "# Definition `{namespace}/{definition}`\n");
    let _ = writeln!(&mut out, "- Type: `{}`", meta.expr_preview);
    let _ = writeln!(&mut out, "- Layer: `{layer}`");
    if let Some(arity) = meta.runtime_arity {
      let _ = writeln!(&mut out, "- Runtime Proc arity: `{}`", render_runtime_call_arity(arity));
    }
    let _ = writeln!(&mut out, "- Examples: {}", meta.examples.len());
    let _ = writeln!(&mut out, "\n## Documentation\n\n> {}", meta.doc);
    let _ = writeln!(&mut out, "\n## Schema\n");
    out.push_str(&markdown_fenced_block("cirru", &format_query_schema(meta.schema.as_ref(), true)));
    let _ = writeln!(&mut out, "\n## Cirru\n");
    out.push_str(&markdown_fenced_block("text", meta.cirru_note));
    return Ok((out, false));
  }

  let lookup = resolve_definition_lookup(namespace, definition, file_data.defs.keys().map(|name| name.as_str()), true)?;
  let render_to_stderr = lookup.warning.is_some();
  if let Some(warning) = lookup.warning.as_deref() {
    print_cli_warning_block(warning);
  }
  let resolved_definition = lookup.resolved;
  let code_entry = file_data
    .defs
    .get(resolved_definition.as_str())
    .expect("resolved definition exists");

  let layer = runner::preprocess::classify_code_entry(namespace, &resolved_definition, code_entry).as_str();
  let mut out = String::new();
  let _ = writeln!(&mut out, "# Definition `{namespace}/{resolved_definition}`\n");
  let _ = writeln!(&mut out, "- Layer: `{layer}`");
  if let Some(arity) = core_runtime_call_arity(namespace, &resolved_definition, code_entry) {
    let _ = writeln!(&mut out, "- Runtime Proc arity: `{}`", render_runtime_call_arity(arity));
  }
  if let Some(failure) = core_proc_failure(namespace, &resolved_definition, code_entry) {
    let _ = writeln!(&mut out, "- Failure: {}", render_proc_failure(&failure));
  }

  if let Ok(code_data) = calcit_core::data::cirru::code_to_calcit(&code_entry.code, namespace, &resolved_definition, vec![])
    && let Some(summary) = CalcitTypeAnnotation::summarize_code(&code_data)
  {
    let _ = writeln!(&mut out, "- Type: `{summary}`");
  }

  let tags_text = format_tags_display(&code_entry.tags);
  if tags_text.is_empty() {
    let _ = writeln!(&mut out, "- Tags: _(none)_");
  } else {
    let _ = writeln!(&mut out, "- Tags: {tags_text}");
  }

  if !code_entry.doc.is_empty() {
    let _ = writeln!(&mut out, "\n## Documentation\n");
    for line in code_entry.doc.lines() {
      let _ = writeln!(&mut out, "> {line}");
    }
  }

  if let Some(ffi) = &code_entry.ffi {
    let full = format_ffi_edn(ffi)?;
    let (label, text) = if opts.raw {
      ("FFI:", full)
    } else {
      let preview = format_edn_display(ffi);
      (
        if preview == full {
          "FFI:"
        } else {
          "FFI (preview; use --raw for full metadata):"
        },
        preview,
      )
    };
    let _ = writeln!(&mut out, "\n## {}\n", label.trim_end_matches(':'));
    out.push_str(&markdown_fenced_block("cirru", &text));
    if let Some(info) = js_ffi_query_info(input_path, snapshot, namespace, ffi) {
      let inline_source = parse_js_source(ffi)
        .ok()
        .flatten()
        .and_then(|implementation| match implementation.source {
          JsFfiSource::Inline(source) => Some(source),
          JsFfiSource::File { .. } => None,
        });
      let _ = writeln!(&mut out);
      out.push_str(&render_js_ffi_info(&info, inline_source.as_deref()));
    }
  }

  if !code_entry.examples.is_empty() {
    let _ = writeln!(&mut out, "- Examples: {}", code_entry.examples.len());
  }
  if !code_entry.tests.is_empty() {
    let _ = writeln!(&mut out, "- Tests: {}", code_entry.tests.len());
  }

  let _ = writeln!(&mut out, "\n## Schema\n");
  let schema_str = format_schema_display(definition_schema_cirru(&code_entry.schema, true));
  if schema_str == "(none)" {
    let _ = writeln!(&mut out, "_No explicit schema._");
  } else {
    out.push_str(&markdown_fenced_block("cirru", &schema_str));
  }

  if !opts.raw {
    let chunk_options = ChunkDisplayOptions {
      trigger_nodes: opts.chunk_trigger_nodes,
      target_nodes: opts.chunk_target_nodes,
      max_nodes: opts.chunk_max_nodes,
      max_branches: 64,
    };
    let cirru_str =
      cirru_parser::format(std::slice::from_ref(&code_entry.code), true.into()).unwrap_or_else(|_| "(failed to format)".to_string());
    // Chunking only pays off for long source; short definitions read better whole.
    let chunked = if cirru_str.len() >= opts.chunk_trigger_bytes {
      maybe_chunk_node(&code_entry.code, &chunk_options)?
    } else {
      None
    };
    if let Some(display) = chunked {
      let _ = writeln!(&mut out);
      out.push_str(&render_chunked_display(&display));
    } else {
      let _ = writeln!(&mut out, "\n## Cirru\n");
      out.push_str(&markdown_fenced_block("cirru", &cirru_str));
    }
  } else {
    let _ = writeln!(&mut out, "\n## Cirru\n");
    let cirru_str =
      cirru_parser::format(std::slice::from_ref(&code_entry.code), true.into()).unwrap_or_else(|_| "(failed to format)".to_string());
    out.push_str(&markdown_fenced_block("cirru", &cirru_str));
  }

  if opts.expanded {
    let expansion = runner::preprocess::expand_cirru_macros_in_ns(&code_entry.code, namespace, &resolved_definition)?;
    let _ = writeln!(&mut out, "\n## Expanded Cirru\n");
    let _ = writeln!(&mut out, "- Changed: `{}`", expansion.changed);
    let _ = writeln!(&mut out, "- Expansion steps: {}", expansion.expansion_steps);
    if !expansion.macros_applied.is_empty() {
      let names = expansion
        .macros_applied
        .iter()
        .map(|name| format!("`{name}`"))
        .collect::<Vec<_>>()
        .join(", ");
      let _ = writeln!(&mut out, "- Macros applied: {names}");
    }
    let _ = writeln!(&mut out);
    if expansion.changed {
      let expanded_str = match &expansion.expanded {
        Cirru::Leaf(s) => s.to_string(),
        Cirru::List(_) => cirru_parser::format(std::slice::from_ref(&expansion.expanded), true.into())
          .unwrap_or_else(|_| "(failed to format)".to_string()),
      };
      out.push_str(&markdown_fenced_block("cirru", &expanded_str));
    } else {
      let _ = writeln!(&mut out, "_Unchanged (same as source)._");
    }
  }

  Ok((out, render_to_stderr))
}

/// Show multiple definitions in a single Snapshot load pass.
pub(super) fn handle_def_batch(input_path: &str, opts: &QueryDefCommand, entry: Option<&str>) -> Result<(), String> {
  validate_def_opts(opts, true)?;
  let format = parse_query_render_format(&opts.format)?;
  let structured = format != QueryRenderFormat::Human;

  let raw_targets = opts.targets();
  let mut parsed_targets = Vec::with_capacity(raw_targets.len());
  for raw in &raw_targets {
    parsed_targets.push(parse_target(raw)?);
  }
  let namespaces: Vec<&str> = parsed_targets.iter().map(|(ns, _)| *ns).collect();
  let snapshot = if opts.expanded {
    std::borrow::Cow::Owned(super::load_snapshot_for_static_analysis(input_path, entry)?)
  } else {
    load_snapshot_for_namespaces(input_path, &namespaces, entry)?
  };

  if opts.expanded {
    prepare_program_for_type_query(&snapshot)?;
  } else if !structured || !matches!(opts.only.as_deref(), Some("examples" | "tests")) {
    let _ = prepare_program_code_data_for_query(&snapshot);
  }

  if structured {
    let mut items = Vec::with_capacity(parsed_targets.len());
    let mut diagnostics = Vec::new();
    let mut revision_parts: Vec<String> = Vec::with_capacity(parsed_targets.len());
    let mut native_ffis: Vec<(usize, cirru_edn::Edn)> = Vec::new();

    for (index, &(namespace, definition)) in parsed_targets.iter().enumerate() {
      match build_def_structured_item(input_path, &snapshot, namespace, definition, opts) {
        Ok((mut item_data, item_revision, item_ffi)) => {
          if let Some(rev) = &item_revision {
            item_data["revision"] = serde_json::json!(rev);
            revision_parts.push(rev.clone());
          } else {
            revision_parts.push(format!("{namespace}/{definition}"));
          }
          if format == QueryRenderFormat::Edn
            && let Some(ffi) = item_ffi
          {
            if let Some(obj) = item_data.as_object_mut() {
              obj.remove("ffi");
            }
            native_ffis.push((index, ffi));
          }
          items.push(item_data);
        }
        Err(error) => {
          let id = format!("{namespace}/{definition}");
          revision_parts.push(format!("err:{id}:{error}"));
          items.push(serde_json::json!({
            "id": id,
            "error": error,
          }));
          diagnostics.push(serde_json::json!({
            "code": super::query_failure_code("query.def", &error),
            "phase": "query",
            "severity": "error",
            "message": error,
            "target": id,
          }));
        }
      }
    }

    let rev_refs: Vec<&str> = revision_parts.iter().map(String::as_str).collect();
    let revision = semantic_revision(&rev_refs);
    let envelope = serde_json::json!({
      "schema_version": 1,
      "command": "query.def",
      "revision": revision,
      "data": {
        "count": items.len(),
        "items": items,
      },
      "diagnostics": diagnostics,
    });

    match format {
      QueryRenderFormat::Json => {
        let json = serde_json::to_string(&envelope).map_err(|e| format!("Failed to encode batch definition query JSON: {e}"))?;
        println!("{json}");
      }
      QueryRenderFormat::Edn => {
        let mut value = json_value_to_edn(&envelope)?;
        if !native_ffis.is_empty()
          && let cirru_edn::Edn::Map(root) = &mut value
          && let Some(cirru_edn::Edn::Map(data)) = root.0.get_mut(&cirru_edn::Edn::tag("data"))
          && let Some(cirru_edn::Edn::List(edn_items)) = data.0.get_mut(&cirru_edn::Edn::tag("items"))
        {
          for (idx, ffi) in native_ffis {
            if let Some(cirru_edn::Edn::Map(item_map)) = edn_items.0.get_mut(idx) {
              item_map.insert(cirru_edn::Edn::tag("ffi"), ffi);
            }
          }
        }
        println!(
          "{}",
          cirru_edn::format(&value, true).map_err(|error| format!("Failed to format batch definition EDN: {error}"))?
        );
      }
      QueryRenderFormat::Human => unreachable!(),
    }
    return Ok(());
  }

  let mut sections = Vec::with_capacity(parsed_targets.len());
  let mut any_warning = false;
  for &(namespace, definition) in &parsed_targets {
    match render_def_human_section(input_path, &snapshot, namespace, definition, opts) {
      Ok((section, warn)) => {
        any_warning |= warn;
        sections.push(section);
      }
      Err(error) => {
        sections.push(format!("# Definition `{namespace}/{definition}`\n\n> Error: {error}\n"));
      }
    }
  }
  let combined = sections.join("\n---\n\n");
  emit_cli_output(&combined, any_warning);
  Ok(())
}

/// Show one definition as Markdown (chunked only when large), a summary preview
/// (`--summary`), an isolated section (`--only examples|tests`), a structured
/// envelope (`--format edn|json`), or writable source (`--format cirru`).
pub(super) fn handle_def(
  input_path: &str,
  namespace: &str,
  definition: &str,
  opts: &QueryDefCommand,
  entry: Option<&str>,
) -> Result<(), String> {
  validate_def_opts(opts, false)?;
  if let Some(only) = opts.only.as_deref()
    && opts.format == "cirru"
  {
    return match only {
      "examples" => handle_examples_cirru_view(input_path, namespace, definition, entry),
      _ => Err(
        "`query def --only tests` cannot be combined with `--format cirru`; default human output already renders Cirru without JSON AST."
          .to_owned(),
      ),
    };
  }

  if opts.format == "cirru" {
    return handle_def_cirru_view(input_path, namespace, definition, entry);
  }
  let format = parse_query_render_format(&opts.format)?;
  if opts.summary && format == QueryRenderFormat::Human {
    return handle_peek(input_path, namespace, definition, entry);
  }
  match opts.only.as_deref() {
    Some("examples") if format == QueryRenderFormat::Human => return handle_examples(input_path, namespace, definition, entry),
    Some("tests") if format == QueryRenderFormat::Human => return handle_tests(input_path, namespace, definition, entry),
    _ => {}
  }

  let structured = format != QueryRenderFormat::Human;
  let snapshot = if opts.expanded {
    std::borrow::Cow::Owned(super::load_snapshot_for_static_analysis(input_path, entry)?)
  } else {
    load_snapshot_for_namespace(input_path, namespace, entry)?
  };

  if opts.expanded {
    prepare_program_for_type_query(&snapshot)?;
  } else if !structured || !matches!(opts.only.as_deref(), Some("examples" | "tests")) {
    let _ = prepare_program_code_data_for_query(&snapshot);
  }

  if structured {
    let (data, revision, ffi) = build_def_structured_item(input_path, &snapshot, namespace, definition, opts)?;
    return emit_def_query(data, revision, format, ffi.as_ref());
  }

  let (out, render_to_stderr) = render_def_human_section(input_path, &snapshot, namespace, definition, opts)?;
  emit_cli_output(&out, render_to_stderr);
  Ok(())
}

fn format_ffi_edn(ffi: &cirru_edn::Edn) -> Result<String, String> {
  cirru_edn::format(ffi, true)
    .map(|text| text.trim().to_owned())
    .map_err(|e| format!("Failed to format FFI metadata: {e}"))
}

pub(super) fn format_def_query_json(data: serde_json::Value, revision: Option<String>) -> Result<String, String> {
  serde_json::to_string(&serde_json::json!({
    "schema_version": 1,
    "command": "query.def",
    "revision": revision,
    "data": data,
    "diagnostics": [],
  }))
  .map_err(|e| format!("Failed to encode definition query JSON: {e}"))
}

fn emit_def_query(
  mut data: serde_json::Value,
  revision: Option<String>,
  format: QueryRenderFormat,
  ffi: Option<&cirru_edn::Edn>,
) -> Result<(), String> {
  if format == QueryRenderFormat::Edn && ffi.is_some() {
    data
      .as_object_mut()
      .ok_or_else(|| "Definition query data must be an object".to_owned())?
      .remove("ffi");
  }
  let json = format_def_query_json(data, revision)?;
  match format {
    QueryRenderFormat::Json => println!("{json}"),
    QueryRenderFormat::Edn => {
      let json_value = serde_json::from_str::<serde_json::Value>(&json)
        .map_err(|error| format!("Failed to decode definition query result: {error}"))?;
      let mut value = json_value_to_edn(&json_value)?;
      if let Some(ffi) = ffi {
        let cirru_edn::Edn::Map(root) = &mut value else {
          return Err("Definition query envelope must be a map".to_owned());
        };
        let Some(cirru_edn::Edn::Map(data)) = root.0.get_mut(&cirru_edn::Edn::tag("data")) else {
          return Err("Definition query data must be a map".to_owned());
        };
        // The EDN form keeps FFI metadata native, not its JSON interoperability encoding.
        data.insert(cirru_edn::Edn::tag("ffi"), ffi.clone());
      }
      println!(
        "{}",
        cirru_edn::format(&value, true).map_err(|error| format!("Failed to format definition EDN: {error}"))?
      );
    }
    QueryRenderFormat::Human => return Err("Cannot emit human definition as structured output".to_owned()),
  }
  Ok(())
}

pub(super) fn test_entry_to_json(test: &snapshot::TestEntry) -> serde_json::Value {
  let mut tags = test.tags.iter().map(|tag| tag.ref_str().to_owned()).collect::<Vec<_>>();
  tags.sort();
  let mut obj = serde_json::Map::new();
  obj.insert("name".to_owned(), serde_json::Value::String(test.name.clone()));
  obj.insert("tags".to_owned(), serde_json::json!(tags));
  if let Some(expect_trap) = &test.expect_trap {
    let value = if expect_trap.is_empty() {
      serde_json::Value::Bool(true)
    } else {
      serde_json::Value::String(expect_trap.clone())
    };
    obj.insert("expect_trap".to_owned(), value);
  }
  obj.insert("code".to_owned(), cirru_to_json(&test.code));
  serde_json::Value::Object(obj)
}

pub(super) fn code_entry_to_json(entry: &snapshot::CodeEntry) -> Result<serde_json::Value, String> {
  let schema_json = definition_schema_cirru(&entry.schema, false)?.map(|cirru| cirru_to_json(&cirru));
  let mut tags: Vec<String> = entry.tags.iter().map(|tag| tag.ref_str().to_string()).collect();
  tags.sort();
  Ok(serde_json::json!({
    "doc": entry.doc,
    "tags": tags,
    "examples": entry.examples.iter().map(cirru_to_json).collect::<Vec<_>>(),
    "tests": entry.tests.iter().map(test_entry_to_json).collect::<Vec<_>>(),
    "code": cirru_to_json(&entry.code),
    "schema": schema_json,
    "ffi": entry.ffi.as_ref().map(format_ffi_edn).transpose()?,
  }))
}

pub(super) fn format_example_node(example: &Cirru) -> String {
  match example {
    Cirru::Leaf(value) => value.to_string(),
    Cirru::List(_) => cirru_parser::format(std::slice::from_ref(example), true.into())
      .map(|text| text.trim().to_owned())
      .unwrap_or_else(|_| format!("{example:?}")),
  }
}

pub(super) fn render_examples_cirru(target: &str, examples: &[Cirru]) -> Result<String, String> {
  if examples.is_empty() {
    return Ok(String::new());
  }
  let quoted: Vec<Cirru> = examples
    .iter()
    .map(|example| Cirru::List(vec![Cirru::Leaf(Arc::from("quote")), example.clone()]))
    .collect();
  // Only print a view that parses back to the stored nodes, so `edit meta --examples` round-trips cleanly.
  let text = [true, false]
    .into_iter()
    .filter_map(|use_inline| cirru_parser::format(&quoted, cirru_parser::CirruWriterOptions { use_inline }).ok())
    .find(|text| cirru_parser::parse(text).is_ok_and(|parsed| parsed == quoted))
    .ok_or_else(|| format!("Cannot render `{target}` examples as Cirru text that parses back to the same source"))?;
  let mut out = text.trim_start_matches('\n').to_owned();
  if !out.ends_with('\n') {
    out.push('\n');
  }
  Ok(out)
}

pub(super) fn handle_examples_cirru_view(
  input_path: &str,
  namespace: &str,
  definition: &str,
  entry: Option<&str>,
) -> Result<(), String> {
  let snapshot = load_snapshot_for_namespace(input_path, namespace, entry)?;

  let file_data = snapshot
    .files
    .get(namespace)
    .ok_or_else(|| format!("Namespace '{namespace}' not found"))?;

  if !file_data.defs.contains_key(definition)
    && let Some(meta) = lookup_special_builtin_query_meta(namespace, definition)?
  {
    let text = render_examples_cirru(&format!("{namespace}/{definition}"), &meta.examples)?;
    print!("{text}");
    return Ok(());
  }

  let lookup = resolve_definition_lookup(namespace, definition, file_data.defs.keys().map(|name| name.as_str()), false)?;
  let code_entry = file_data.defs.get(lookup.resolved.as_str()).expect("resolved definition exists");

  let text = render_examples_cirru(&format!("{namespace}/{}", lookup.resolved), &code_entry.examples)?;
  print!("{text}");
  Ok(())
}

pub(super) fn render_examples_human(target: &str, examples: &[Cirru]) -> String {
  let mut out = String::new();
  let _ = writeln!(&mut out, "# Examples for `{target}`\n");
  if examples.is_empty() {
    let _ = writeln!(&mut out, "_No examples._");
    return out;
  }
  let _ = writeln!(&mut out, "Count: {}.\n", examples.len());
  for (index, example) in examples.iter().enumerate() {
    let _ = writeln!(&mut out, "## Example {index}\n");
    out.push_str(&markdown_fenced_block("cirru", &format_example_node(example)));
    let _ = writeln!(&mut out, "\n### JSON AST\n");
    out.push_str(&markdown_fenced_block(
      "json",
      &serde_json::to_string_pretty(&cirru_to_json(example)).unwrap(),
    ));
    let _ = writeln!(&mut out);
  }
  out
}

// ═══════════════════════════════════════════════════════════════════════════════
// Progressive disclosure commands
// ═══════════════════════════════════════════════════════════════════════════════

fn render_examples_human_from_snapshot(
  snapshot: &snapshot::Snapshot,
  namespace: &str,
  definition: &str,
) -> Result<(String, bool), String> {
  let file_data = snapshot
    .files
    .get(namespace)
    .ok_or_else(|| format!("Namespace '{namespace}' not found"))?;

  if !file_data.defs.contains_key(definition)
    && let Some(meta) = lookup_special_builtin_query_meta(namespace, definition)?
  {
    return Ok((render_examples_human(&format!("{namespace}/{definition}"), &meta.examples), false));
  }

  let lookup = resolve_definition_lookup(namespace, definition, file_data.defs.keys().map(|name| name.as_str()), true)?;
  let render_to_stderr = lookup.warning.is_some();
  if let Some(warning) = lookup.warning.as_deref() {
    print_cli_warning_block(warning);
  }
  let resolved_definition = lookup.resolved;

  let code_entry = file_data
    .defs
    .get(resolved_definition.as_str())
    .expect("resolved definition exists");

  Ok((
    render_examples_human(&format!("{namespace}/{resolved_definition}"), &code_entry.examples),
    render_to_stderr,
  ))
}

pub(super) fn handle_examples(input_path: &str, namespace: &str, definition: &str, entry: Option<&str>) -> Result<(), String> {
  let snapshot = load_snapshot_for_namespace(input_path, namespace, entry)?;
  let (out, render_to_stderr) = render_examples_human_from_snapshot(&snapshot, namespace, definition)?;
  emit_cli_output(&out, render_to_stderr);
  Ok(())
}

fn render_tests_human_from_snapshot(
  snapshot: &snapshot::Snapshot,
  namespace: &str,
  definition: &str,
) -> Result<(String, bool), String> {
  let file = snapshot
    .files
    .get(namespace)
    .ok_or_else(|| format!("Namespace '{namespace}' not found"))?;
  if !file.defs.contains_key(definition) && lookup_special_builtin_query_meta(namespace, definition)?.is_some() {
    return Ok((format!("# Tests for `{namespace}/{definition}`\n\n_No tests._\n"), false));
  }
  let lookup = resolve_definition_lookup(namespace, definition, file.defs.keys().map(|name| name.as_str()), true)?;
  let render_to_stderr = lookup.warning.is_some();
  if let Some(warning) = lookup.warning.as_deref() {
    print_cli_warning_block(warning);
  }
  let entry = file.defs.get(lookup.resolved.as_str()).expect("resolved definition exists");
  let mut out = String::new();
  let _ = writeln!(&mut out, "# Tests for `{namespace}/{}`\n", lookup.resolved);
  if entry.tests.is_empty() {
    let _ = writeln!(&mut out, "_No tests._");
  } else {
    let _ = writeln!(&mut out, "Count: {}.\n", entry.tests.len());
    for test in &entry.tests {
      let mut tags = test.tags.iter().map(|tag| format!(":{}", tag.ref_str())).collect::<Vec<_>>();
      tags.sort();
      let _ = writeln!(&mut out, "## Test `{}`\n", test.name);
      if !tags.is_empty() {
        let _ = writeln!(&mut out, "- Tags: {}\n", tags.join(" "));
      }
      if let Some(expect_trap) = &test.expect_trap {
        if expect_trap.is_empty() {
          let _ = writeln!(&mut out, "- Expect trap: `true`\n");
        } else {
          let _ = writeln!(&mut out, "- Expect trap: `{expect_trap}`\n");
        }
      }
      out.push_str(&markdown_fenced_block("cirru", &format_example_node(&test.code)));
      let _ = writeln!(&mut out);
    }
  }
  Ok((out, render_to_stderr))
}

pub(super) fn handle_tests(input_path: &str, namespace: &str, definition: &str, entry: Option<&str>) -> Result<(), String> {
  let snapshot = load_snapshot_for_namespace(input_path, namespace, entry)?;
  let (out, render_to_stderr) = render_tests_human_from_snapshot(&snapshot, namespace, definition)?;
  emit_cli_output(&out, render_to_stderr);
  Ok(())
}

fn render_peek_human(snapshot: &snapshot::Snapshot, namespace: &str, definition: &str) -> Result<(String, bool), String> {
  let file_data = snapshot
    .files
    .get(namespace)
    .ok_or_else(|| format!("Namespace '{namespace}' not found"))?;

  if !file_data.defs.contains_key(definition)
    && let Some(meta) = lookup_special_builtin_query_meta(namespace, definition)?
  {
    let layer = runner::preprocess::classify_special_builtin(namespace, definition, meta.semantic_tags).as_str();
    let mut out = String::new();
    let _ = writeln!(&mut out, "# Definition preview `{namespace}/{definition}`\n");
    let _ = writeln!(&mut out, "- Layer: `{layer}`");
    if let Some(arity) = meta.runtime_arity {
      let _ = writeln!(&mut out, "- Runtime Proc arity: `{}`", render_runtime_call_arity(arity));
    }
    let _ = writeln!(&mut out, "- Examples: {}", meta.examples.len());
    let _ = writeln!(&mut out, "\n## Documentation\n\n> {}", meta.doc);
    let _ = writeln!(&mut out, "\n## Expression\n");
    out.push_str(&markdown_fenced_block("cirru", meta.expr_preview));
    let _ = writeln!(&mut out, "\n## Schema\n");
    out.push_str(&markdown_fenced_block("cirru", &format_query_schema(meta.schema.as_ref(), true)));
    return Ok((out, false));
  }

  let lookup = resolve_definition_lookup(namespace, definition, file_data.defs.keys().map(|name| name.as_str()), true)?;
  let render_to_stderr = lookup.warning.is_some();
  if let Some(warning) = lookup.warning.as_deref() {
    print_cli_warning_block(warning);
  }
  let resolved_definition = lookup.resolved;

  let code_entry = file_data
    .defs
    .get(resolved_definition.as_str())
    .expect("resolved definition exists");

  let layer = runner::preprocess::classify_code_entry(namespace, &resolved_definition, code_entry).as_str();
  let mut out = String::new();
  let _ = writeln!(&mut out, "# Definition preview `{namespace}/{resolved_definition}`\n");
  let _ = writeln!(&mut out, "- Layer: `{layer}`\n");

  if code_entry.doc.is_empty() {
    let _ = writeln!(&mut out, "_No documentation._");
  } else {
    let _ = writeln!(&mut out, "## Documentation\n");
    for line in code_entry.doc.lines() {
      let _ = writeln!(&mut out, "> {line}");
    }
  }

  let _ = writeln!(&mut out, "\n## Expression preview\n");
  match &code_entry.code {
    Cirru::List(items) if !items.is_empty() => {
      let preview = code_entry.code.format_one_liner()?;
      let display = truncate_chars_with_dots(&preview, 120);
      out.push_str(&markdown_fenced_block("cirru", &display));
    }
    Cirru::Leaf(leaf) => {
      out.push_str(&markdown_fenced_block("cirru", leaf));
    }
    _ => {
      let _ = writeln!(&mut out, "_Empty or invalid definition._");
    }
  }

  let _ = writeln!(&mut out, "\n- Examples: {}", code_entry.examples.len());
  let _ = writeln!(&mut out, "- Tests: {}", code_entry.tests.len());

  let _ = writeln!(&mut out, "\n## Schema\n");
  if let Some(cirru) = definition_schema_cirru(&code_entry.schema, true)? {
    let preview = format_query_schema_oneline(&cirru)?;
    let display = truncate_chars_with_dots(&preview, 120);
    out.push_str(&markdown_fenced_block("cirru", &display));
  } else {
    let _ = writeln!(&mut out, "_No explicit schema._");
  }
  if let Some(cases) = schema_cases_lines(code_entry.schema.as_ref())? {
    write_schema_cases(&mut out, &cases);
  }
  if let Some(rules) = intrinsic_checker_rules(namespace, resolved_definition.as_str(), code_entry.schema.as_ref()) {
    write_intrinsic_checker_rules(&mut out, rules);
  }

  Ok((out, render_to_stderr))
}

/// Peek definition - show signature/params/doc without full body
pub(super) fn handle_peek(input_path: &str, namespace: &str, definition: &str, entry: Option<&str>) -> Result<(), String> {
  let snapshot = load_snapshot_for_namespace(input_path, namespace, entry)?;
  let (out, render_to_stderr) = render_peek_human(&snapshot, namespace, definition)?;
  emit_cli_output(&out, render_to_stderr);
  Ok(())
}
