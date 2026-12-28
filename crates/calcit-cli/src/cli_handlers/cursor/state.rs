use calcit_core::snapshot;
use cirru_parser::Cirru;
use colored::Colorize;
use md5::{Digest, Md5};
use std::collections::BTreeMap;

use super::storage::{load_cursor_document, save_cursor_document};
use crate::cli_handlers::common::{cirru_to_json_value, format_scoped_path};
use crate::cli_handlers::edit::{load_snapshot, navigate_to_path, parse_target};

pub(super) const DEFAULT_CURSOR: &str = "default";
pub(super) const CURSOR_HISTORY_LIMIT: usize = 32;
pub(super) const CURSOR_MARK_LIMIT: usize = 16;

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub(super) struct CursorState {
  pub(super) snapshot: String,
  pub(super) target: String,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub(super) test: Option<String>,
  pub(super) path: Vec<usize>,
  pub(super) definition_revision: String,
  pub(super) fingerprint: String,
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct CursorClipboard {
  pub(super) mode: String,
  pub(super) source_target: String,
  pub(super) source_path: Vec<usize>,
  pub(super) fingerprint: String,
  pub(super) tree: Cirru,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct CursorLastQuery {
  pub command: String,
  pub pattern: String,
  pub filter: Option<String>,
  pub test: Option<String>,
  pub exact: bool,
  pub regex: bool,
  pub max_depth: usize,
  pub start_path: Option<String>,
  pub entry: Option<String>,
  pub source: String,
  pub pattern_is_json: bool,
  pub selected_index: usize,
  pub snapshot_revision: String,
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct CursorDocument {
  pub(super) active_name: String,
  pub(super) active: CursorState,
  pub(super) inactive_cursors: BTreeMap<String, CursorState>,
  pub(super) history: Vec<CursorState>,
  pub(super) stack: Vec<CursorState>,
  pub(super) anchor: Option<CursorState>,
  pub(super) marks: BTreeMap<String, CursorState>,
  pub(super) last_query: Option<CursorLastQuery>,
  pub(super) clipboard: Option<CursorClipboard>,
}

pub(super) fn push_bounded<T>(items: &mut Vec<T>, value: T, limit: usize) {
  while items.len() >= limit && !items.is_empty() {
    items.remove(0);
  }
  items.push(value);
}

pub(super) fn concrete_cursor_path(test: Option<&str>, path: &[usize]) -> String {
  match test {
    Some(name) => format_scoped_path(Some(name), path),
    None => {
      if path.is_empty() {
        String::new()
      } else {
        format_scoped_path(None, path)
      }
    }
  }
}

pub(super) fn resolve_cursor_entry_tree<'a>(
  entry: &'a snapshot::CodeEntry,
  test: Option<&str>,
  target: &str,
) -> Result<&'a Cirru, String> {
  match test {
    None => Ok(&entry.code),
    Some(name) => entry.tests.iter().find(|t| t.name == name).map(|t| &t.code).ok_or_else(|| {
      let available: Vec<&str> = entry.tests.iter().map(|t| t.name.as_str()).collect();
      if available.is_empty() {
        format!("Test '{name}' not found on '{target}' (no tests attached)")
      } else {
        format!("Test '{name}' not found on '{target}'. Available tests: {}", available.join(", "))
      }
    }),
  }
}

pub(super) fn node_fingerprint(node: &Cirru) -> String {
  let encoded = cirru_to_json_value(node).to_string();
  let mut hasher = Md5::new();
  hasher.update(encoded.as_bytes());
  format!("md5:{}", hex::encode(hasher.finalize()))
}

pub(super) fn read_cursor_context(
  snapshot_file: &str,
  target: &str,
  test: Option<&str>,
  path: &[usize],
) -> Result<(Cirru, Cirru, String), String> {
  let (namespace, definition_name) = parse_target(target)?;
  let snapshot = load_snapshot(snapshot_file)?;
  let file = snapshot
    .files
    .get(namespace)
    .ok_or_else(|| format!("Cursor namespace '{namespace}' no longer exists."))?;
  let entry = file
    .defs
    .get(definition_name)
    .ok_or_else(|| format!("Cursor definition '{target}' no longer exists."))?;
  let root = resolve_cursor_entry_tree(entry, test, target)?;
  let node = navigate_to_path(root, path).map_err(|error| {
    format!(
      "Cursor path {} is no longer valid in '{}': {error}",
      format_scoped_path(test, path),
      target
    )
  })?;
  Ok((root.clone(), node, snapshot::definition_revision(entry)?))
}

pub(super) fn read_cursor_target(
  snapshot_file: &str,
  target: &str,
  test: Option<&str>,
  path: &[usize],
) -> Result<(Cirru, String), String> {
  let (_, node, revision) = read_cursor_context(snapshot_file, target, test, path)?;
  Ok((node, revision))
}

pub(super) fn read_cursor_definition(snapshot_file: &str, target: &str, test: Option<&str>) -> Result<(Cirru, String), String> {
  let (namespace, definition) = parse_target(target)?;
  let snapshot = load_snapshot(snapshot_file)?;
  let file = snapshot
    .files
    .get(namespace)
    .ok_or_else(|| format!("Cursor namespace '{namespace}' no longer exists."))?;
  let entry = file
    .defs
    .get(definition)
    .ok_or_else(|| format!("Cursor definition '{target}' no longer exists."))?;
  let root = resolve_cursor_entry_tree(entry, test, target)?;
  Ok((root.clone(), snapshot::definition_revision(entry)?))
}

pub(super) fn refresh_cursor_state(state: &mut CursorState, snapshot_file: &str) -> Result<(), String> {
  let snapshot = load_snapshot(snapshot_file)?;
  refresh_cursor_state_from_snapshot(state, snapshot_file, &snapshot)
}

pub(super) fn refresh_cursor_state_from_snapshot(
  state: &mut CursorState,
  snapshot_file: &str,
  value: &snapshot::Snapshot,
) -> Result<(), String> {
  let (namespace, definition_name) = parse_target(&state.target)?;
  let file = value
    .files
    .get(namespace)
    .ok_or_else(|| format!("Cursor namespace '{namespace}' no longer exists."))?;
  let entry = file
    .defs
    .get(definition_name)
    .ok_or_else(|| format!("Cursor definition '{}' no longer exists.", state.target))?;
  let root = resolve_cursor_entry_tree(entry, state.test.as_deref(), &state.target)?;
  let node = navigate_to_path(root, &state.path).map_err(|error| {
    format!(
      "Cursor path {} is no longer valid in '{}': {error}",
      format_scoped_path(state.test.as_deref(), &state.path),
      state.target
    )
  })?;
  state.snapshot = snapshot_file.to_string();
  state.definition_revision = snapshot::definition_revision(entry)?;
  state.fingerprint = node_fingerprint(&node);
  Ok(())
}

pub(super) fn validate_cursor(snapshot_file: &str, announce: bool) -> Result<CursorState, String> {
  Ok(validate_cursor_with_status(snapshot_file, announce)?.0)
}

pub(super) fn validate_cursor_with_status(snapshot_file: &str, announce: bool) -> Result<(CursorState, &'static str), String> {
  let mut document = load_cursor_document(snapshot_file)?;
  let mut state = document.active.clone();
  let (namespace, definition) = parse_target(&state.target)?;
  let snapshot = load_snapshot(snapshot_file)?;
  let file = snapshot
    .files
    .get(namespace)
    .ok_or_else(|| format!("Cursor namespace '{namespace}' no longer exists."))?;
  let entry = file
    .defs
    .get(definition)
    .ok_or_else(|| format!("Cursor definition '{}' no longer exists.", state.target))?;
  let root = resolve_cursor_entry_tree(entry, state.test.as_deref(), &state.target)?;

  if let Ok(node) = navigate_to_path(root, &state.path)
    && node_fingerprint(&node) == state.fingerprint
  {
    let revision = snapshot::definition_revision(entry)?;
    let status = if state.definition_revision != revision || state.snapshot != snapshot_file {
      "verified-at-path"
    } else {
      "exact"
    };
    if state.definition_revision != revision || state.snapshot != snapshot_file {
      state.definition_revision = revision;
      state.snapshot = snapshot_file.to_string();
      document.active = state.clone();
      save_cursor_document(snapshot_file, &document)?;
    }
    return Ok((state, status));
  }

  let mut matches = vec![];
  collect_fingerprint_paths(root, &state.fingerprint, &mut vec![], &mut matches);
  if matches.len() == 1 {
    let old_path = state.path.clone();
    state.path = matches.remove(0);
    refresh_cursor_state(&mut state, snapshot_file)?;
    document.active = state.clone();
    save_cursor_document(snapshot_file, &document)?;
    if announce {
      eprintln!(
        "{} Cursor relocated: {} → {} after external tree changes",
        "[Cursor]".cyan().bold(),
        format_scoped_path(state.test.as_deref(), &old_path),
        format_scoped_path(state.test.as_deref(), &state.path)
      );
    }
    Ok((state, "relocated"))
  } else {
    Err(format!(
      "Cursor is stale: saved node at {} in '{}' has {} fingerprint match(es). Refusing to guess; run `calcit cursor set <target> --path <path>`.",
      format_scoped_path(state.test.as_deref(), &state.path),
      state.target,
      matches.len()
    ))
  }
}

pub(super) fn relocate_saved_state(snapshot_file: &str, state: CursorState) -> Result<CursorState, String> {
  let snapshot = load_snapshot(snapshot_file)?;
  relocate_saved_state_from_snapshot(snapshot_file, state, &snapshot)
}

fn relocate_saved_state_from_snapshot(
  snapshot_file: &str,
  mut state: CursorState,
  snapshot: &snapshot::Snapshot,
) -> Result<CursorState, String> {
  let (namespace, definition_name) = parse_target(&state.target)?;
  let entry = snapshot
    .files
    .get(namespace)
    .ok_or_else(|| format!("Saved cursor namespace '{namespace}' no longer exists."))?
    .defs
    .get(definition_name)
    .ok_or_else(|| format!("Saved cursor definition '{}' no longer exists.", state.target))?;
  let root = resolve_cursor_entry_tree(entry, state.test.as_deref(), &state.target)?;
  if let Ok(node) = navigate_to_path(root, &state.path)
    && node_fingerprint(&node) == state.fingerprint
  {
    refresh_cursor_state_from_snapshot(&mut state, snapshot_file, snapshot)?;
    return Ok(state);
  }

  let mut matches = vec![];
  collect_fingerprint_paths(root, &state.fingerprint, &mut vec![], &mut matches);
  if matches.len() != 1 {
    return Err(format!(
      "Saved cursor location {} in '{}' has {} fingerprint match(es); refusing to restore ambiguously.",
      format_scoped_path(state.test.as_deref(), &state.path),
      state.target,
      matches.len()
    ));
  }
  state.path = matches.remove(0);
  refresh_cursor_state_from_snapshot(&mut state, snapshot_file, snapshot)?;
  Ok(state)
}

fn collect_fingerprint_paths(node: &Cirru, fingerprint: &str, path: &mut Vec<usize>, output: &mut Vec<Vec<usize>>) {
  if node_fingerprint(node) == fingerprint {
    output.push(path.clone());
  }
  if let Cirru::List(children) = node {
    for (index, child) in children.iter().enumerate() {
      path.push(index);
      collect_fingerprint_paths(child, fingerprint, path, output);
      path.pop();
    }
  }
}
