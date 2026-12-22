//! Edit and Tree subcommand handlers and shared utilities
//!
//! Handles: calcit edit - code editing operations (definitions, namespaces, modules, configs)
//! Shared by: calcit tree - fine-grained tree operations (replace, insert, delete, swap, wrap)
//!
//! Supports code input via:
//! - `--file <path>` - read from file
//! - `--code <string>` - inline text
//! - stdin - pipe or redirect input
//!
//! Syntax-node commands select `cirru` or `json-ast` explicitly; `auto` remains for compatibility.

use crate::cli_args::{EditCommand, EditFormatCommand, EditMergeCommand, EditSubcommand};
use calcit_core::snapshot::{self, CodeEntry, Snapshot, render_snapshot_content, save_snapshot_to_file};
use cirru_edn::Edn;
use colored::Colorize;
use std::collections::HashSet;
use std::fs;
use std::path::Path;

use calcit_core::util::string::strip_shebang;

use super::common::{
  deps_path_for_snapshot, guard_snapshot_mutation_toolchain, parse_path, print_cli_warning_block, resolve_definition_lookup,
  shell_quote,
};
use super::cursor::{
  maintain_cursor_after_any_mutation, maintain_cursor_after_definition_delete, maintain_cursor_after_definition_move,
  maintain_cursor_after_definition_replace, maintain_cursor_after_namespace_delete, maintain_cursor_after_split_definition,
  maintain_cursor_after_tree_mutation, resolve_active_cursor_reference, resolve_cursor_path_argument, resolve_cursor_target_argument,
};
use super::handle_scaffold_command;
use super::tree_mutation::TreeCursorMutation;

mod apply;
mod apply_verify;
mod definition;
mod metadata;
mod namespace;
mod rename;
mod transaction;
mod tree_ops;

#[cfg(test)]
mod tests;

pub(super) use definition::move_node;
pub(crate) use definition::{
  definition_head_is_macro, definition_head_macro_code, rename_definition_declaration, validate_definition_shape,
};
use definition::{handle_def, handle_mv_def, handle_rm_def, handle_split_def};
use rename::handle_rename;

pub(crate) use metadata::find_edn_map_value_mut;
use metadata::{handle_add_test, handle_ffi, handle_meta, handle_schema};

pub(crate) use namespace::extract_require_rules;
use namespace::{handle_add_import, handle_add_ns, handle_imports, handle_rm_import, handle_rm_ns};

use apply::handle_apply;
use transaction::handle_transaction;
pub(crate) use transaction::{
  StagedFixReport, TransactionOperationReport, run_staged_fix_transaction, run_staged_transaction_with_options,
  snapshot_content_revision,
};

pub(crate) use tree_ops::{apply_operation_at_path, navigate_to_path, process_node_with_references};

/// Parse "namespace/definition" format into (namespace, definition)
/// Splits at the FIRST '/' so operator definitions like '/' and '/=' are handled correctly.
pub(crate) fn parse_target(target: &str) -> Result<(&str, &str), String> {
  target
    .split_once('/')
    .ok_or_else(|| format!("Invalid target format: '{target}'. Expected 'namespace/definition' (e.g. 'app.core/main')"))
}

pub fn handle_edit_command(cmd: &EditCommand, snapshot_file: &str) -> Result<(), String> {
  let _writer = if edit_mutates_snapshot(&cmd.subcommand) {
    Some(calcit_core::util::atomic_write::SnapshotWriteGuard::acquire(snapshot_file)?)
  } else {
    None
  };
  if edit_mutates_snapshot(&cmd.subcommand) && !matches!(cmd.subcommand, EditSubcommand::Format(_)) {
    guard_snapshot_mutation_toolchain(snapshot_file)?;
  }
  let mut resolved = cmd.clone();
  resolve_edit_cursor_references(&mut resolved, snapshot_file)?;
  let mut def_stored_target: Option<String> = None;
  let result = match &resolved.subcommand {
    EditSubcommand::Format(opts) => handle_format(opts, snapshot_file),
    EditSubcommand::Merge(opts) => handle_merge(opts, snapshot_file),
    EditSubcommand::Transaction(opts) => handle_transaction(opts, snapshot_file),
    EditSubcommand::Apply(opts) => handle_apply(opts, snapshot_file),
    EditSubcommand::Scaffold(opts) => handle_scaffold_command(opts, snapshot_file),
    EditSubcommand::Def(opts) => {
      def_stored_target = Some(handle_def(opts, snapshot_file)?);
      Ok(())
    }
    EditSubcommand::MvDef(opts) => handle_mv_def(opts, snapshot_file),
    EditSubcommand::RmDef(opts) => handle_rm_def(opts, snapshot_file),
    EditSubcommand::Rename(opts) => handle_rename(opts, snapshot_file),
    EditSubcommand::SplitDef(opts) => handle_split_def(opts, snapshot_file),
    EditSubcommand::Meta(opts) => handle_meta(opts, snapshot_file),
    EditSubcommand::Schema(opts) => handle_schema(opts, snapshot_file),
    EditSubcommand::Ffi(opts) => handle_ffi(opts, snapshot_file),
    EditSubcommand::AddTest(opts) => handle_add_test(opts, snapshot_file),
    EditSubcommand::AddNs(opts) => handle_add_ns(opts, snapshot_file),
    EditSubcommand::RmNs(opts) => handle_rm_ns(opts, snapshot_file),
    EditSubcommand::Ns(opts) => super::ns_view::handle_edit_ns(opts, snapshot_file),
    EditSubcommand::Imports(opts) => handle_imports(opts, snapshot_file),
    EditSubcommand::AddImport(opts) => handle_add_import(opts, snapshot_file),
    EditSubcommand::RmImport(opts) => handle_rm_import(opts, snapshot_file),
  };
  result?;
  maintain_cursor_after_edit(&resolved, snapshot_file, def_stored_target.as_deref())
}

fn edit_mutates_snapshot(cmd: &EditSubcommand) -> bool {
  match cmd {
    EditSubcommand::Transaction(opts) => !opts.dry_run,
    EditSubcommand::Apply(opts) => !opts.dry_run,
    EditSubcommand::Scaffold(opts) => !opts.dry_run,
    EditSubcommand::Ns(opts) => !opts.dry_run,
    EditSubcommand::Meta(opts) => !opts.dry_run,
    EditSubcommand::Rename(opts) => !opts.dry_run,
    // Git owns the merge driver's temporary files; no other writer can race on them.
    EditSubcommand::Merge(_) => false,
    _ => true,
  }
}

fn resolve_edit_cursor_references(cmd: &mut EditCommand, snapshot_file: &str) -> Result<(), String> {
  let target = match &mut cmd.subcommand {
    EditSubcommand::Def(opts) => Some(&mut opts.target),
    EditSubcommand::MvDef(opts) => Some(&mut opts.source),
    EditSubcommand::RmDef(opts) => Some(&mut opts.target),
    EditSubcommand::Meta(opts) => Some(&mut opts.target),
    EditSubcommand::Schema(opts) => Some(&mut opts.target),
    EditSubcommand::Ffi(opts) => Some(&mut opts.target),
    EditSubcommand::AddTest(opts) => Some(&mut opts.target),
    EditSubcommand::Rename(opts) => Some(&mut opts.target),
    EditSubcommand::SplitDef(opts) => Some(&mut opts.target),
    EditSubcommand::Format(_)
    | EditSubcommand::Merge(_)
    | EditSubcommand::Transaction(_)
    | EditSubcommand::Apply(_)
    | EditSubcommand::Scaffold(_)
    | EditSubcommand::AddNs(_)
    | EditSubcommand::RmNs(_)
    | EditSubcommand::Ns(_)
    | EditSubcommand::Imports(_)
    | EditSubcommand::AddImport(_)
    | EditSubcommand::RmImport(_) => None,
  };
  let active_reference = if target.as_deref().is_some_and(|target| target == "@cursor") {
    Some(resolve_active_cursor_reference(snapshot_file)?)
  } else {
    None
  };
  if let Some(target) = target {
    *target = match &active_reference {
      Some((active_target, _)) => active_target.clone(),
      None => resolve_cursor_target_argument(snapshot_file, target)?,
    };
  }

  let resolve_path = |target: &str, path: &str| -> Result<String, String> {
    if path == "@cursor"
      && let Some((active_target, active_path)) = &active_reference
    {
      if active_target != target {
        return Err(format!(
          "Cursor target mismatch: cursor points to '{active_target}', but command targets '{target}'."
        ));
      }
      Ok(active_path.clone())
    } else {
      resolve_cursor_path_argument(snapshot_file, target, path)
    }
  };

  if let EditSubcommand::SplitDef(opts) = &mut cmd.subcommand {
    opts.path = resolve_path(&opts.target, &opts.path)?;
  }
  Ok(())
}

fn maintain_cursor_after_edit(cmd: &EditCommand, snapshot_file: &str, def_stored_target: Option<&str>) -> Result<(), String> {
  match &cmd.subcommand {
    EditSubcommand::Def(opts) => {
      let final_target = def_stored_target.unwrap_or(&opts.target);
      if final_target != opts.target {
        maintain_cursor_after_definition_move(snapshot_file, &opts.target, final_target)?;
      }
      maintain_cursor_after_definition_replace(snapshot_file, final_target)
    }
    EditSubcommand::MvDef(opts) => maintain_cursor_after_definition_move(snapshot_file, &opts.source, &opts.target),
    EditSubcommand::RmDef(opts) => maintain_cursor_after_definition_delete(snapshot_file, &opts.target),
    EditSubcommand::RmNs(opts) => maintain_cursor_after_namespace_delete(snapshot_file, &opts.namespace),
    EditSubcommand::Rename(opts) if !opts.dry_run => {
      if opts.field.is_none()
        && opts.variant.is_none()
        && let Some((namespace, def_part)) = opts.target.split_once('/')
        && !def_part.contains(':')
        && let Some(new_name) = opts.to.as_deref().or(opts.new_name.as_deref())
      {
        maintain_cursor_after_definition_move(snapshot_file, &opts.target, &format!("{namespace}/{new_name}"))
      } else {
        maintain_cursor_after_any_mutation(snapshot_file, "validated after edit rename")
      }
    }
    EditSubcommand::SplitDef(opts) => {
      let (namespace, _) = parse_target(&opts.target)?;
      maintain_cursor_after_split_definition(
        snapshot_file,
        &opts.target,
        &parse_path(&opts.path)?,
        &format!("{namespace}/{}", opts.new_name),
      )
    }
    EditSubcommand::Meta(opts) if !opts.dry_run => {
      maintain_cursor_after_tree_mutation(snapshot_file, &opts.target, &TreeCursorMutation::NoPathShift)
    }
    EditSubcommand::Schema(opts) => maintain_cursor_after_tree_mutation(snapshot_file, &opts.target, &TreeCursorMutation::NoPathShift),
    EditSubcommand::Ffi(opts) => maintain_cursor_after_tree_mutation(snapshot_file, &opts.target, &TreeCursorMutation::NoPathShift),
    EditSubcommand::AddTest(opts) => maintain_cursor_after_tree_mutation(snapshot_file, &opts.target, &TreeCursorMutation::NoPathShift),
    EditSubcommand::Transaction(opts) if !opts.dry_run => {
      maintain_cursor_after_any_mutation(snapshot_file, "validated after edit transaction")
    }
    EditSubcommand::Apply(opts) if !opts.dry_run => maintain_cursor_after_any_mutation(snapshot_file, "validated after edit apply"),
    EditSubcommand::Scaffold(opts) if !opts.dry_run => {
      maintain_cursor_after_any_mutation(snapshot_file, "validated after scaffold apply")
    }
    EditSubcommand::Ns(opts) if !opts.dry_run => maintain_cursor_after_any_mutation(snapshot_file, "validated after edit ns"),
    _ => Ok(()),
  }
}

/// Merge `--theirs` into this Snapshot relative to `--base`, one definition at a time.
/// The result is written in canonical format; conflicting units keep our version
/// and make the command fail so Git reports the conflict.
fn handle_merge(opts: &EditMergeCommand, snapshot_file: &str) -> Result<(), String> {
  let base = load_snapshot(&opts.base)?;
  let ours = load_snapshot(snapshot_file)?;
  let theirs = load_snapshot(&opts.theirs)?;
  let result = super::snapshot_scope::merge_snapshots(&base, &ours, &theirs)?;
  let content = render_snapshot_content(&result.merged)?;
  fs::write(snapshot_file, content.as_bytes()).map_err(|error| format!("Failed to write merged Snapshot {snapshot_file}: {error}"))?;
  if result.conflicts.is_empty() {
    println!("{} Merged Snapshot per definition into '{}'", "✓".green(), snapshot_file.cyan());
    println!("Run `calcit --check-only` and the project tests before committing the merge.");
    return Ok(());
  }
  println!("# Snapshot merge conflicts\n");
  println!("Both sides changed these units differently; the file keeps our version of each:\n");
  for unit in &result.conflicts {
    println!("- `{unit}`");
    if let Some(path) = unit.strip_prefix("def:")
      && let Some((namespace, definition)) = path.split_once('/')
    {
      for (label, side) in [("base", &base), ("ours", &ours), ("theirs", &theirs)] {
        match side.files.get(namespace).and_then(|file| file.defs.get(definition)) {
          Some(entry) => println!(
            "  - {label}: `{}`",
            entry.code.format_one_liner().unwrap_or_else(|_| "(unprintable)".to_owned())
          ),
          None => println!("  - {label}: _(absent)_"),
        }
      }
    }
  }
  Err(format!(
    "{} Snapshot unit(s) conflict; resolve them with `calcit edit`, then run `calcit --check-only`",
    result.conflicts.len()
  ))
}

/// Namespaces of every module the snapshot's entries load, so `edit format`
/// does not shorten a type name to an alias that a dependency namespace
/// shadows. `None` when a module cannot be loaded.
pub(super) fn load_dependency_namespaces(snapshot: &snapshot::Snapshot, snapshot_file: &str) -> Option<HashSet<String>> {
  let base_dir = Path::new(snapshot_file).parent().unwrap_or_else(|| Path::new("."));
  let module_folder = calcit_core::project_module_folder(base_dir);
  let mut namespaces = HashSet::new();
  let mut seen = HashSet::new();
  for entry in snapshot.entries.values() {
    for module_path in &entry.modules {
      if !seen.insert(module_path.clone()) {
        continue;
      }
      let module = calcit_core::load_module(module_path, base_dir, &module_folder).ok()?;
      namespaces.extend(module.files.keys().cloned());
    }
  }
  Some(namespaces)
}

struct PendingDepsVersionUpdate {
  deps_path: String,
  from_version: String,
  to_version: String,
  updated_content: String,
}

fn staging_target_path(path: &str) -> std::path::PathBuf {
  let path_ref = Path::new(path);
  if path_ref.parent().is_some_and(|parent| parent.as_os_str().is_empty()) {
    Path::new(".").join(path_ref)
  } else {
    path_ref.to_path_buf()
  }
}

fn edn_maps_equal_except_calcit_version(
  original: &cirru_edn::EdnMapView,
  updated: &cirru_edn::EdnMapView,
  updated_version: &str,
) -> bool {
  if updated.get_or_nil("calcit-version") != Edn::str(updated_version) {
    return false;
  }
  if original.0.len() != updated.0.len() {
    return false;
  }
  original.0.iter().all(|(key, value)| match key {
    Edn::Tag(tag) if tag.ref_str() == "calcit-version" => updated.0.get(key) == Some(&Edn::str(updated_version)),
    Edn::Str(text) if text.as_ref() == "calcit-version" => updated.0.get(key) == Some(&Edn::str(updated_version)),
    _ => updated.0.get(key) == Some(value),
  })
}

fn replace_calcit_version_preserving_layout(
  original_content: &str,
  original_map: &cirru_edn::EdnMapView,
  declared: &str,
  target_version: &str,
) -> Option<String> {
  const KEY_TOKENS: [&str; 3] = [":calcit-version", "|calcit-version", "\"calcit-version\""];
  let bytes = original_content.as_bytes();
  for key_token in KEY_TOKENS {
    let mut search_from = 0;
    while let Some(rel_idx) = original_content[search_from..].find(key_token) {
      let key_start = search_from + rel_idx;
      let key_end = key_start + key_token.len();
      search_from = key_end;

      let valid_prefix = key_start == 0
        || original_content[..key_start]
          .chars()
          .next_back()
          .is_some_and(|ch| ch.is_ascii_whitespace() || ch == '(');
      if !valid_prefix {
        continue;
      }

      let mut cursor = key_end;
      let mut saw_whitespace = false;
      while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
        saw_whitespace = true;
        cursor += 1;
      }
      if !saw_whitespace {
        continue;
      }

      let (val_start, val_end, token_end) = if original_content[cursor..].starts_with('|') {
        let start = cursor + 1;
        let end = start + declared.len();
        if !original_content[start..].starts_with(declared) {
          continue;
        }
        (start, end, end)
      } else if original_content[cursor..].starts_with("\"|") {
        let start = cursor + 2;
        let end = start + declared.len();
        if !original_content[start..].starts_with(declared) || !original_content[end..].starts_with('"') {
          continue;
        }
        (start, end, end + 1)
      } else {
        continue;
      };

      let valid_suffix = token_end == bytes.len()
        || original_content[token_end..]
          .chars()
          .next()
          .is_some_and(|ch| ch.is_ascii_whitespace() || ch == ')');
      if !valid_suffix {
        continue;
      }

      let mut candidate = String::with_capacity(original_content.len() + target_version.len());
      candidate.push_str(&original_content[..val_start]);
      candidate.push_str(target_version);
      candidate.push_str(&original_content[val_end..]);

      if let Ok(Edn::Map(updated_map)) = cirru_edn::parse(&candidate)
        && edn_maps_equal_except_calcit_version(original_map, &updated_map, target_version)
      {
        return Some(candidate);
      }
    }
  }
  None
}

fn update_deps_calcit_version_content(
  original_content: &str,
  original_map: &cirru_edn::EdnMapView,
  declared: &str,
  target_version: &str,
) -> Result<String, String> {
  if let Some(updated) = replace_calcit_version_preserving_layout(original_content, original_map, declared, target_version) {
    return Ok(updated);
  }
  let mut updated_map = original_map.clone();
  let key = if updated_map.str_get("calcit-version").is_some() {
    Edn::str("calcit-version")
  } else {
    Edn::tag("calcit-version")
  };
  updated_map.insert(key, Edn::str(target_version));
  cirru_edn::format(&Edn::Map(updated_map), true).map_err(|error| format!("Failed to format updated deps.cirru EDN: {error}"))
}

fn prepare_deps_calcit_version_update(snapshot_file: &str) -> Result<Option<PendingDepsVersionUpdate>, String> {
  let deps_path = deps_path_for_snapshot(snapshot_file);
  if !Path::new(&deps_path).exists() {
    return Ok(None);
  }

  let content = fs::read_to_string(&deps_path).map_err(|error| format!("Failed to read {deps_path}: {error}"))?;
  let data = cirru_edn::parse(&content).map_err(|error| format!("Failed to parse {deps_path}: {error}"))?;
  let deps = data
    .view_map()
    .map_err(|error| format!("Invalid dependency manifest {deps_path}: {error}"))?;
  let declared = match deps.get_or_nil("calcit-version") {
    Edn::Str(version) if !version.trim().is_empty() => version.to_string(),
    Edn::Str(_) | Edn::Nil => return Ok(None),
    value => return Err(format!("Invalid :calcit-version in {deps_path}: expected a string, got {value}")),
  };

  let declared_ver =
    semver::Version::parse(&declared).map_err(|error| format!("Invalid :calcit-version '{declared}' in {deps_path}: {error}"))?;
  let running = crate::cli_args::CALCIT_VERSION;
  let running_ver = semver::Version::parse(running).map_err(|error| format!("Invalid running CLI version '{running}': {error}"))?;

  if declared == running {
    return Ok(None);
  }
  if declared_ver > running_ver {
    let quoted_deps_path = shell_quote(&deps_path);
    return Err(format!(
      "Snapshot mutation blocked: {deps_path} pins newer Calcit {declared}, but the running CLI is {running} (`--update-calcit-version` refuses to downgrade).\n\
       Re-run with Calcit {declared} or newer, or explicitly update {quoted_deps_path} if you intend to target {running}.\n\
       No changes were written to {deps_path} or {snapshot_file}."
    ));
  }

  let updated_content = update_deps_calcit_version_content(&content, &deps, &declared, running)?;
  Ok(Some(PendingDepsVersionUpdate {
    deps_path,
    from_version: declared,
    to_version: running.to_owned(),
    updated_content,
  }))
}

fn handle_format(opts: &EditFormatCommand, snapshot_file: &str) -> Result<(), String> {
  let pending_deps_update = if opts.update_calcit_version {
    prepare_deps_calcit_version_update(snapshot_file)?
  } else {
    guard_snapshot_mutation_toolchain(snapshot_file)?;
    None
  };

  let original_content = fs::read_to_string(snapshot_file).map_err(|e| format!("Failed to read {snapshot_file}: {e}"))?;
  let mut original_edn = cirru_edn::parse(&original_content).map_err(|e| format!("Failed to parse EDN: {e}"))?;
  let dropped_fields = snapshot::drop_legacy_entry_fields(&mut original_edn, &opts.drop_legacy_entry_fields)?;
  let (mut snapshot, legacy_migration) =
    snapshot::load_snapshot_data_for_format(&original_edn, snapshot_file).map_err(|e| format!("Failed to load snapshot: {e}"))?;
  let advisories = collect_format_advisories(snapshot_file, &snapshot);
  let stripped_require_lists = snapshot::canonicalize_snapshot_require_lists(&mut snapshot);
  let rewritten_hint_fns = snapshot::canonicalize_snapshot_hint_fn(&mut snapshot);
  let canonicalized_type_forms = snapshot::canonicalize_snapshot_type_syntax(&mut snapshot);
  let shortened_options = snapshot::shorten_snapshot_option_constructors(&mut snapshot);
  let dependency_namespaces = load_dependency_namespaces(&snapshot, snapshot_file);
  let shortened_type_names = snapshot::shorten_snapshot_type_names(&mut snapshot, dependency_namespaces.as_ref());
  let canonicalized_defimpl_renames = snapshot::canonicalize_snapshot_defimpl_keys(&mut snapshot);
  let canonicalized_defimpl_keys = canonicalized_defimpl_renames.len();
  let formatted_content = render_snapshot_content(&snapshot)?;

  let snapshot_changed = formatted_content != original_content;
  let staged_snapshot = if snapshot_changed {
    Some(calcit_core::util::atomic_write::stage_atomic_file(
      &staging_target_path(snapshot_file),
      formatted_content.as_bytes(),
      "snapshot",
    )?)
  } else {
    None
  };
  let staged_deps = pending_deps_update
    .as_ref()
    .map(|update| {
      calcit_core::util::atomic_write::stage_atomic_file(
        &staging_target_path(&update.deps_path),
        update.updated_content.as_bytes(),
        "deps manifest",
      )
    })
    .transpose()?;

  if let Some(staged) = staged_snapshot {
    staged.commit()?;
  }
  if let Some(staged) = staged_deps {
    staged.commit()?;
  }
  for (ns, old_key, new_key) in &canonicalized_defimpl_renames {
    maintain_cursor_after_definition_move(snapshot_file, &format!("{ns}/{old_key}"), &format!("{ns}/{new_key}"))?;
  }

  if let Some(update) = &pending_deps_update {
    println!(
      "{} Updated :calcit-version in '{}': {} -> {}",
      "✓".green(),
      update.deps_path.cyan(),
      update.from_version,
      update.to_version
    );
  }
  if !snapshot_changed {
    println!("{} No formatting changes for '{}'", "·".dimmed(), snapshot_file.dimmed());
  } else {
    println!("{} Formatted snapshot file '{}'", "✓".green(), snapshot_file.cyan());
  }
  if stripped_require_lists > 0 {
    println!(
      "{} Stripped legacy `[]` marker(s) from {stripped_require_lists} `:require` rule(s)",
      "✓".green()
    );
  }
  if rewritten_hint_fns > 0 {
    println!("{} Rewrote {rewritten_hint_fns} legacy `hint-fn` form(s) to `fn-type`", "✓".green());
  }
  if canonicalized_type_forms > 0 {
    println!(
      "{} Rewrote {canonicalized_type_forms} type form(s) to the current type syntax",
      "✓".green()
    );
  }
  if shortened_options > 0 {
    println!(
      "{} Rewrote {shortened_options} `Option :some` / `Option :none` form(s) to `Some` / `None`",
      "✓".green()
    );
  }
  if shortened_type_names > 0 {
    println!(
      "{} Shortened {shortened_type_names} fully qualified type name(s) in schemas to the name the namespace resolves",
      "✓".green()
    );
  }
  if canonicalized_defimpl_keys > 0 {
    println!("{} Canonicalized {canonicalized_defimpl_keys} opaque `defimpl` key(s)", "✓".green());
  }
  for (field, value) in &dropped_fields {
    println!("{} Dropped legacy entry field `{field}`: {value}", "✓".green());
  }
  if legacy_migration.happened() {
    println!(
      "{} Migrated legacy Snapshot data: {} namespace quote(s), {} definition quote(s), configs={}",
      "✓".green(),
      legacy_migration.direct_quote_namespaces,
      legacy_migration.direct_quote_definitions,
      legacy_migration.legacy_configs
    );
  }

  for advisory in advisories {
    print_cli_warning_block(&advisory);
  }
  Ok(())
}

pub(super) fn collect_format_advisories(snapshot_file: &str, snapshot: &Snapshot) -> Vec<String> {
  let mut advisories = vec![];
  let snapshot_arg = shell_quote(snapshot_file);

  let selected = std::collections::BTreeSet::from([
    crate::type_coverage::WeakTypeKind::SchemaDynamic,
    crate::type_coverage::WeakTypeKind::UnresolvedTypeSlot,
    crate::type_coverage::WeakTypeKind::CodeDynamic,
  ]);
  let mut unresolved_occurrences = 0usize;
  let mut unresolved_definitions = 0usize;
  let mut category_counts: std::collections::BTreeMap<&'static str, usize> = std::collections::BTreeMap::new();
  let mut observed_kinds: std::collections::BTreeSet<crate::type_coverage::WeakTypeKind> = std::collections::BTreeSet::new();
  for (namespace, file) in &snapshot.files {
    if namespace.ends_with(".$meta") || !(namespace == &snapshot.package || namespace.starts_with(&format!("{}.", snapshot.package))) {
      continue;
    }
    for (definition, entry) in &file.defs {
      if let Some(row) = crate::type_coverage::analyze_weak_types_entry(namespace, definition, entry, &selected) {
        let mut def_hits = 0usize;
        for occurrence in row
          .occurrences
          .iter()
          .filter(|occurrence| occurrence.intent == crate::type_coverage::WeakTypeIntent::Unresolved)
        {
          def_hits += 1;
          observed_kinds.insert(occurrence.kind);
          let category = if occurrence.kind == crate::type_coverage::WeakTypeKind::SchemaDynamic
            && occurrence.path == "schema"
            && snapshot::schema_annotation_is_missing(&entry.schema)
          {
            "missing-schema"
          } else {
            occurrence.kind.as_str()
          };
          *category_counts.entry(category).or_insert(0) += 1;
        }
        if def_hits > 0 {
          unresolved_definitions += 1;
          unresolved_occurrences += def_hits;
        }
      }
    }
  }
  if unresolved_occurrences > 0 {
    let breakdown = category_counts
      .iter()
      .map(|(category, count)| format!("{category}: {count}"))
      .collect::<Vec<_>>()
      .join(", ");
    let only_kinds = observed_kinds
      .iter()
      .map(crate::type_coverage::WeakTypeKind::as_str)
      .collect::<Vec<_>>()
      .join(",");
    advisories.push(format!(
      "[W_DYNAMIC_TYPE_DEBT] Found {unresolved_occurrences} unresolved weak-type debt occurrence(s) in {unresolved_definitions} local definition(s) ({breakdown}); formatting does not guess or rewrite semantic type contracts.\n\
       Next: run `calcit {snapshot_arg} analyze weak-types --only {only_kinds} --intent unresolved --summary-only`, then rerun without `--summary-only` for paths and recommendations."
    ));
  }

  advisories
}

pub(crate) fn load_snapshot(snapshot_file: &str) -> Result<Snapshot, String> {
  let edn = read_snapshot_edn(snapshot_file)?;
  snapshot::load_snapshot_data_for_source_tools(&edn, snapshot_file).map_err(|e| format!("Failed to load snapshot: {e}"))
}

pub(super) fn load_snapshot_for_metadata(snapshot_file: &str) -> Result<Snapshot, String> {
  let edn = read_snapshot_edn(snapshot_file)?;
  snapshot::load_snapshot_data_for_metadata(&edn, snapshot_file, None)
}

pub(super) fn read_snapshot_edn(snapshot_file: &str) -> Result<Edn, String> {
  let mut content = fs::read_to_string(snapshot_file).map_err(|e| format!("Failed to read {snapshot_file}: {e}"))?;
  strip_shebang(&mut content);
  cirru_edn::parse(&content).map_err(|e| format!("Failed to parse EDN: {e}"))
}

pub(crate) fn save_snapshot(snapshot: &Snapshot, snapshot_file: &str) -> Result<(), String> {
  save_snapshot_to_file(snapshot_file, snapshot)
}

/// Check if namespace belongs to the current package (can be edited)
pub(crate) fn check_ns_editable(snapshot: &Snapshot, namespace: &str) -> Result<(), String> {
  let pkg = &snapshot.package;
  // Namespace must match package name or start with "package."
  if namespace == pkg || namespace.starts_with(&format!("{pkg}.")) {
    Ok(())
  } else {
    Err(format!(
      "Cannot modify namespace '{namespace}': only namespaces under package '{pkg}' can be edited.\nThis namespace belongs to a dependency or core library."
    ))
  }
}

// ═══════════════════════════════════════════════════════════════════════════════

pub(super) fn get_code_entry_mut<'a>(
  snapshot: &'a mut Snapshot,
  namespace: &str,
  definition: &str,
) -> Result<(String, &'a mut CodeEntry), String> {
  check_ns_editable(snapshot, namespace)?;
  let file_data = snapshot
    .files
    .get_mut(namespace)
    .ok_or_else(|| format!("Namespace '{namespace}' not found"))?;
  let resolved_definition =
    resolve_definition_lookup(namespace, definition, file_data.defs.keys().map(|name| name.as_str()), false)?.resolved;
  let code_entry = file_data
    .defs
    .get_mut(resolved_definition.as_str())
    .ok_or_else(|| format!("Definition '{resolved_definition}' not found in namespace '{namespace}'"))?;
  Ok((resolved_definition, code_entry))
}
