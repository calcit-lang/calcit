mod display;
mod edit_ops;
mod maintenance;
mod navigation;
mod state;
mod storage;
#[cfg(test)]
mod tests;

use colored::Colorize;
use std::collections::BTreeMap;
use std::fs;

use crate::cli_args::CursorCommand;
use crate::cli_handlers::common::{format_path, format_scoped_path, guard_snapshot_mutation_toolchain, resolve_scoped_test_and_path};
use crate::cli_handlers::normalize::CursorAction;

use self::display::{emit_focus_after_cursor_action, handle_cursor_show};
use self::edit_ops::{apply_at_cursor, barf_first, barf_last, duplicate_cursor, slurp_next, slurp_prev};
use self::navigation::{
  RestoreSource, move_cursor, move_cursor_across_siblings, move_cursor_depth_first, move_cursor_to_child, restore_cursor,
};
use self::state::{
  CURSOR_HISTORY_LIMIT, CursorDocument, CursorState, DEFAULT_CURSOR, push_bounded, refresh_cursor_state, validate_cursor,
};
use self::storage::{
  cursor_file_path, legacy_cursor_file_path, load_cursor_document_optional, save_cursor_document, warn_cursor_gitignore,
};

pub use self::display::set_cursor_after_mode;
pub(crate) use self::maintenance::{
  maintain_cursor_after_any_mutation, maintain_cursor_after_definition_delete, maintain_cursor_after_definition_move,
  maintain_cursor_after_definition_replace, maintain_cursor_after_namespace_delete, maintain_cursor_after_node_move,
  maintain_cursor_after_split_definition, maintain_cursor_after_tree_mutation,
};
pub(crate) use self::state::CursorLastQuery;

pub fn handle_cursor_command(cmd: &CursorCommand, snapshot_file: &str) -> Result<(), String> {
  let action = super::normalize::normalize_cursor_subcommand(&cmd.subcommand)?;
  let mutates_snapshot = matches!(
    &action,
    CursorAction::Apply(_)
      | CursorAction::SlurpNext
      | CursorAction::SlurpPrev
      | CursorAction::BarfLast
      | CursorAction::BarfFirst
      | CursorAction::Duplicate(_)
  );
  let _writer = if mutates_snapshot {
    Some(calcit_core::util::atomic_write::SnapshotWriteGuard::acquire(snapshot_file)?)
  } else {
    None
  };
  if mutates_snapshot {
    guard_snapshot_mutation_toolchain(snapshot_file)?;
  }
  match &action {
    CursorAction::Set(opts) => {
      if opts.path == "@cursor" {
        return Err("`cursor set --path` requires a concrete path, not `@cursor`.".to_string());
      }
      let (effective_test, path) = resolve_scoped_test_and_path(opts.test.as_deref(), &opts.path)?;
      let state = set_cursor_selection_scoped(snapshot_file, &opts.target, effective_test, path)?;
      warn_cursor_gitignore(snapshot_file);
      println!(
        "{} Cursor set: {} {}",
        "✓".green(),
        state.target,
        format_scoped_path(state.test.as_deref(), &state.path)
      );
      emit_focus_after_cursor_action(snapshot_file, &state, "cursor selected")
    }
    CursorAction::Show(opts) => handle_cursor_show(snapshot_file, &opts.format, &opts.view),
    CursorAction::Clear => {
      let file = cursor_file_path(snapshot_file);
      let legacy_file = legacy_cursor_file_path(snapshot_file);
      let mut removed = false;
      if file.exists() {
        fs::remove_file(&file).map_err(|error| format!("Failed to remove cursor file '{}': {error}", file.display()))?;
        removed = true;
      }
      if legacy_file.exists() {
        fs::remove_file(&legacy_file)
          .map_err(|error| format!("Failed to remove legacy cursor file '{}': {error}", legacy_file.display()))?;
        removed = true;
      }
      if removed {
        println!("{} Cursor cleared", "✓".green());
      } else {
        println!("{} No cursor is set", "•".dimmed());
      }
      Ok(())
    }
    CursorAction::Parent => move_cursor(snapshot_file, |path| {
      if path.is_empty() {
        Err("Cursor is already at the definition root.".to_string())
      } else {
        path.pop();
        Ok(())
      }
    }),
    CursorAction::Child { index, last } => move_cursor_to_child(snapshot_file, *index, *last),
    CursorAction::Next(count) => move_cursor_across_siblings(snapshot_file, *count, true),
    CursorAction::Prev(count) => move_cursor_across_siblings(snapshot_file, *count, false),
    CursorAction::Back(count) => restore_cursor(snapshot_file, RestoreSource::History, *count),
    CursorAction::Apply(opts) => apply_at_cursor(snapshot_file, opts),
    CursorAction::SlurpNext => slurp_next(snapshot_file),
    CursorAction::SlurpPrev => slurp_prev(snapshot_file),
    CursorAction::BarfLast => barf_last(snapshot_file),
    CursorAction::BarfFirst => barf_first(snapshot_file),
    CursorAction::Duplicate(at) => duplicate_cursor(snapshot_file, at),
    CursorAction::Forward(count) => move_cursor_depth_first(snapshot_file, *count, true),
    CursorAction::Backward(count) => move_cursor_depth_first(snapshot_file, *count, false),
  }
}

#[cfg(test)]
fn set_cursor_selection(snapshot_file: &str, target: &str, path: Vec<usize>) -> Result<CursorState, String> {
  set_cursor_selection_scoped(snapshot_file, target, None, path)
}

fn set_cursor_selection_scoped(
  snapshot_file: &str,
  target: &str,
  test: Option<String>,
  path: Vec<usize>,
) -> Result<CursorState, String> {
  set_cursor_selection_with_last_query(snapshot_file, target, test, path, None)
}

fn set_cursor_selection_with_last_query(
  snapshot_file: &str,
  target: &str,
  test: Option<String>,
  path: Vec<usize>,
  last_query: Option<CursorLastQuery>,
) -> Result<CursorState, String> {
  let mut state = CursorState {
    snapshot: snapshot_file.to_string(),
    target: target.to_string(),
    test,
    path,
    definition_revision: String::new(),
    fingerprint: String::new(),
  };
  refresh_cursor_state(&mut state, snapshot_file)?;
  let mut document = load_cursor_document_optional(snapshot_file)?.unwrap_or_else(|| CursorDocument {
    active_name: DEFAULT_CURSOR.to_string(),
    active: state.clone(),
    inactive_cursors: BTreeMap::new(),
    history: vec![],
    stack: vec![],
    anchor: None,
    marks: BTreeMap::new(),
    last_query: None,
    clipboard: None,
  });
  if document.active.target != state.target || document.active.test != state.test || document.active.path != state.path {
    push_bounded(&mut document.history, document.active.clone(), CURSOR_HISTORY_LIMIT);
  }
  document.active = state.clone();
  if let Some(last_query) = last_query {
    document.last_query = Some(last_query);
  }
  save_cursor_document(snapshot_file, &document)?;
  Ok(state)
}

pub(crate) fn set_cursor_from_query_match(
  snapshot_file: &str,
  target: &str,
  test: Option<String>,
  path: Vec<usize>,
  match_index: usize,
  last_query: CursorLastQuery,
) -> Result<(), String> {
  let state = set_cursor_selection_with_last_query(snapshot_file, target, test, path, Some(last_query))
    .map_err(|error| format!("Search match #{match_index} cannot become the project cursor: {error}"))?;
  warn_cursor_gitignore(snapshot_file);
  eprintln!(
    "{} Cursor set from search match #{}: {} {}",
    "✓".green(),
    match_index,
    state.target,
    format_scoped_path(state.test.as_deref(), &state.path)
  );
  emit_focus_after_cursor_action(snapshot_file, &state, "cursor selected from search")
}

pub(crate) fn resolve_cursor_path_argument(snapshot_file: &str, target: &str, path: &str) -> Result<String, String> {
  if path != "@cursor" {
    return Ok(path.to_string());
  }
  let (cursor_target, cursor_path) = resolve_active_cursor_reference(snapshot_file)?;
  if cursor_target != target {
    return Err(format!(
      "Cursor target mismatch: cursor points to '{cursor_target}', but command targets '{target}'."
    ));
  }
  Ok(cursor_path)
}

pub(crate) fn resolve_cursor_target_argument(snapshot_file: &str, target: &str) -> Result<String, String> {
  if target != "@cursor" {
    return Ok(target.to_string());
  }
  Ok(resolve_active_cursor_reference(snapshot_file)?.0)
}

pub(crate) fn resolve_active_cursor_reference(snapshot_file: &str) -> Result<(String, String), String> {
  let state = validate_cursor(snapshot_file, true)?;
  let path = match state.test.as_deref() {
    Some(test_name) => format_scoped_path(Some(test_name), &state.path),
    None => {
      if state.path.is_empty() {
        String::new()
      } else {
        format_path(&state.path)
      }
    }
  };
  Ok((state.target, path))
}
