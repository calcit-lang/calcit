use calcit_core::snapshot;
use colored::Colorize;

use super::display::{cursor_after_mode, emit_cursor_after};
use super::state::{CursorDocument, refresh_cursor_state, refresh_cursor_state_from_snapshot, validate_cursor};
use super::storage::{cursor_state_exists, load_cursor_document, save_cursor_document};
use crate::cli_handlers::common::format_scoped_path;
use crate::cli_handlers::edit::{load_snapshot, parse_target};
use crate::cli_handlers::tree_mutation::{
  TreeCursorMutation, TreeOperation, adjusted_source_path_after_insertion, transform_cursor_path, transform_delete,
};

const CURSOR_MAINTENANCE_ENV: &str = "CALCIT_CURSOR_MAINTENANCE";

pub(crate) fn maintain_cursor_after_tree_mutation(
  snapshot_file: &str,
  target: &str,
  test: Option<&str>,
  mutation: &TreeCursorMutation,
) -> Result<(), String> {
  if std::env::var(CURSOR_MAINTENANCE_ENV).is_ok_and(|value| value == "disabled") {
    return Ok(());
  }
  if !cursor_state_exists(snapshot_file) {
    return Ok(());
  }

  let mut document = load_cursor_document(snapshot_file)?;
  let active_matches = document.active.target == target && document.active.test.as_deref() == test;
  if !active_matches {
    let has_auxiliary_target = document
      .anchor
      .as_ref()
      .is_some_and(|state| state.target == target && state.test.as_deref() == test)
      || document
        .marks
        .values()
        .any(|state| state.target == target && state.test.as_deref() == test);
    if !has_auxiliary_target {
      return Ok(());
    }
  }

  let snapshot = load_snapshot(snapshot_file)?;
  let old_path = document.active.path.clone();
  let mut note = "auxiliary cursor state updated";
  if active_matches {
    let (new_path, active_note) = transform_cursor_path(&document.active.path, mutation);
    document.active.path = new_path;
    note = active_note;
    refresh_cursor_state_from_snapshot(&mut document.active, snapshot_file, &snapshot).map_err(|error| {
      format!("Snapshot mutation succeeded, but cursor maintenance failed: {error}. Run `calcit cursor set` to select it again.")
    })?;
  }
  transform_auxiliary_positions(&mut document, target, test, snapshot_file, &snapshot, |path| {
    transform_cursor_path(path, mutation).0
  })?;
  save_cursor_document(snapshot_file, &document).map_err(|error| {
    format!("Snapshot mutation succeeded, but cursor state could not be saved: {error}. Run `calcit cursor show` before editing again.")
  })?;

  let detail = if !active_matches {
    note.to_string()
  } else if old_path != document.active.path {
    format!(
      "{} → {} ({note})",
      format_scoped_path(test, &old_path),
      format_scoped_path(test, &document.active.path)
    )
  } else {
    format!("{} ({note})", format_scoped_path(test, &document.active.path))
  };
  emit_cursor_after(snapshot_file, &document.active, &detail)?;
  Ok(())
}

pub(crate) fn maintain_cursor_after_definition_move(snapshot_file: &str, source: &str, target: &str) -> Result<(), String> {
  if std::env::var(CURSOR_MAINTENANCE_ENV).is_ok_and(|value| value == "disabled") || !cursor_state_exists(snapshot_file) {
    return Ok(());
  }
  let mut document = load_cursor_document(snapshot_file)?;
  let has_auxiliary_target =
    document.anchor.as_ref().is_some_and(|state| state.target == source) || document.marks.values().any(|state| state.target == source);
  if document.active.target != source && !has_auxiliary_target {
    return Ok(());
  }
  let snapshot = load_snapshot(snapshot_file)?;
  if document.active.target == source {
    document.active.target = target.to_string();
    refresh_cursor_state_from_snapshot(&mut document.active, snapshot_file, &snapshot).map_err(|error| {
      format!("Definition move succeeded, but cursor maintenance failed: {error}. Run `calcit cursor set` to select it again.")
    })?;
  }
  retarget_auxiliary_positions(&mut document, source, target, snapshot_file, &snapshot)?;
  save_cursor_document(snapshot_file, &document)?;
  emit_cursor_after(snapshot_file, &document.active, &format!("target updated: {source} → {target}"))
}

pub(super) fn transform_auxiliary_positions<F>(
  document: &mut CursorDocument,
  target: &str,
  test: Option<&str>,
  snapshot_file: &str,
  snapshot: &snapshot::Snapshot,
  transform: F,
) -> Result<(), String>
where
  F: Fn(&[usize]) -> Vec<usize>,
{
  if let Some(anchor) = document.anchor.as_mut()
    && anchor.target == target
    && anchor.test.as_deref() == test
  {
    let mut updated = anchor.clone();
    updated.path = transform(&updated.path);
    match refresh_cursor_state_from_snapshot(&mut updated, snapshot_file, snapshot) {
      Ok(()) => *anchor = updated,
      Err(error) => eprintln!("{} Retained stale cursor anchor: {error}", "[Cursor]".yellow().bold()),
    }
  }
  for (name, mark) in &mut document.marks {
    if mark.target == target && mark.test.as_deref() == test {
      let mut updated = mark.clone();
      updated.path = transform(&updated.path);
      match refresh_cursor_state_from_snapshot(&mut updated, snapshot_file, snapshot) {
        Ok(()) => *mark = updated,
        Err(error) => {
          eprintln!("{} Retained stale cursor mark '{name}': {error}", "[Cursor]".yellow().bold());
        }
      }
    }
  }
  Ok(())
}

pub(super) fn retarget_auxiliary_positions(
  document: &mut CursorDocument,
  source: &str,
  target: &str,
  snapshot_file: &str,
  snapshot: &snapshot::Snapshot,
) -> Result<(), String> {
  if let Some(anchor) = document.anchor.as_mut()
    && anchor.target == source
  {
    let mut updated = anchor.clone();
    updated.target = target.to_string();
    match refresh_cursor_state_from_snapshot(&mut updated, snapshot_file, snapshot) {
      Ok(()) => *anchor = updated,
      Err(error) => eprintln!("{} Retained stale cursor anchor: {error}", "[Cursor]".yellow().bold()),
    }
  }
  for (name, mark) in &mut document.marks {
    if mark.target == source {
      let mut updated = mark.clone();
      updated.target = target.to_string();
      match refresh_cursor_state_from_snapshot(&mut updated, snapshot_file, snapshot) {
        Ok(()) => *mark = updated,
        Err(error) => {
          eprintln!("{} Retained stale cursor mark '{name}': {error}", "[Cursor]".yellow().bold());
        }
      }
    }
  }
  Ok(())
}

pub(crate) fn maintain_cursor_after_definition_replace(snapshot_file: &str, target: &str) -> Result<(), String> {
  maintain_cursor_after_tree_mutation(snapshot_file, target, None, &TreeCursorMutation::Replace { path: vec![] })
}

pub(crate) fn maintain_cursor_after_definition_delete(snapshot_file: &str, target: &str) -> Result<(), String> {
  if std::env::var(CURSOR_MAINTENANCE_ENV).is_ok_and(|value| value == "disabled") || !cursor_state_exists(snapshot_file) {
    return Ok(());
  }
  let document = load_cursor_document(snapshot_file)?;
  if document.active.target == target && cursor_after_mode() != 0 {
    eprintln!(
      "{} Selected definition '{target}' was deleted; the cursor is stale. Use `calcit cursor move back` or `calcit cursor set`.",
      "[Cursor]".yellow().bold()
    );
  }
  Ok(())
}

pub(crate) fn maintain_cursor_after_namespace_delete(snapshot_file: &str, namespace: &str) -> Result<(), String> {
  if std::env::var(CURSOR_MAINTENANCE_ENV).is_ok_and(|value| value == "disabled") || !cursor_state_exists(snapshot_file) {
    return Ok(());
  }
  let document = load_cursor_document(snapshot_file)?;
  let cursor_namespace = parse_target(&document.active.target)?.0;
  if cursor_namespace == namespace && cursor_after_mode() != 0 {
    eprintln!(
      "{} Selected namespace '{namespace}' was deleted; the cursor is stale. Use `calcit cursor move back` or `calcit cursor set`.",
      "[Cursor]".yellow().bold()
    );
  }
  Ok(())
}

pub(crate) fn maintain_cursor_after_split_definition(
  snapshot_file: &str,
  source: &str,
  split_path: &[usize],
  target: &str,
) -> Result<(), String> {
  if std::env::var(CURSOR_MAINTENANCE_ENV).is_ok_and(|value| value == "disabled") || !cursor_state_exists(snapshot_file) {
    return Ok(());
  }
  let mut document = load_cursor_document(snapshot_file)?;
  if document.active.target != source || document.active.test.is_some() {
    return Ok(());
  }
  let detail = if document.active.path.starts_with(split_path) {
    document.active.target = target.to_string();
    document.active.path = document.active.path[split_path.len()..].to_vec();
    format!("followed extracted subtree: {source} → {target}")
  } else {
    document.active.path = transform_cursor_path(&document.active.path, &TreeCursorMutation::Replace { path: split_path.to_vec() }).0;
    "split expression replaced by new definition reference".to_string()
  };
  refresh_cursor_state(&mut document.active, snapshot_file)?;
  save_cursor_document(snapshot_file, &document)?;
  emit_cursor_after(snapshot_file, &document.active, &detail)
}

pub(crate) fn maintain_cursor_after_node_move(
  snapshot_file: &str,
  target: &str,
  test: Option<&str>,
  source_path: &[usize],
  destination_path: &[usize],
  operation: TreeOperation,
  append_index: usize,
) -> Result<(), String> {
  if std::env::var(CURSOR_MAINTENANCE_ENV).is_ok_and(|value| value == "disabled") || !cursor_state_exists(snapshot_file) {
    return Ok(());
  }
  let mut document = load_cursor_document(snapshot_file)?;
  if document.active.target != target || document.active.test.as_deref() != test {
    return Ok(());
  }

  let inserted_path = operation.inserted_path(destination_path, append_index)?;
  let insertion = operation.cursor_mutation(destination_path.to_vec());
  let adjusted_source = adjusted_source_path_after_insertion(source_path, destination_path, operation);
  let next_path = if document.active.path.starts_with(source_path) {
    let mut moved = inserted_path;
    moved.extend_from_slice(&document.active.path[source_path.len()..]);
    transform_delete(&moved, &adjusted_source).0
  } else {
    let after_insert = transform_cursor_path(&document.active.path, &insertion).0;
    transform_delete(&after_insert, &adjusted_source).0
  };
  document.active.path = next_path;
  refresh_cursor_state(&mut document.active, snapshot_file)?;
  save_cursor_document(snapshot_file, &document)?;
  emit_cursor_after(snapshot_file, &document.active, "cursor followed node move")
}

pub(crate) fn maintain_cursor_after_any_mutation(snapshot_file: &str, detail: &str) -> Result<(), String> {
  if std::env::var(CURSOR_MAINTENANCE_ENV).is_ok_and(|value| value == "disabled") || !cursor_state_exists(snapshot_file) {
    return Ok(());
  }
  match validate_cursor(snapshot_file, true) {
    Ok(state) => emit_cursor_after(snapshot_file, &state, detail),
    Err(error) => {
      if cursor_after_mode() != 0 {
        eprintln!(
          "{} Transaction committed, but the cursor needs attention: {error} Use `calcit cursor move back` or `calcit cursor set`.",
          "[Cursor]".yellow().bold()
        );
      }
      Ok(())
    }
  }
}
