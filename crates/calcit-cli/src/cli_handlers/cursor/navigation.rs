use cirru_parser::Cirru;
use colored::Colorize;

use super::display::emit_focus_after_cursor_action;
use super::state::{
  CURSOR_HISTORY_LIMIT, CursorState, push_bounded, read_cursor_definition, read_cursor_target, refresh_cursor_state,
  relocate_saved_state, validate_cursor,
};
use super::storage::{load_cursor_document, save_cursor_document};
use crate::cli_handlers::common::{format_path, format_scoped_path};
use crate::cli_handlers::edit::navigate_to_path;

#[derive(Clone, Copy)]
pub(super) enum RestoreSource {
  History,
}

pub(super) fn move_cursor<F>(snapshot_file: &str, update: F) -> Result<(), String>
where
  F: FnOnce(&mut Vec<usize>) -> Result<(), String>,
{
  let mut state = validate_cursor(snapshot_file, true)?;
  let old_state = state.clone();
  update(&mut state.path)?;
  commit_cursor_move(snapshot_file, old_state, state)
}

fn commit_cursor_move(snapshot_file: &str, old_state: CursorState, mut state: CursorState) -> Result<(), String> {
  let old_path = old_state.path.clone();
  let old_test = old_state.test.clone();
  refresh_cursor_state(&mut state, snapshot_file)?;
  let mut document = load_cursor_document(snapshot_file)?;
  push_bounded(&mut document.history, old_state, CURSOR_HISTORY_LIMIT);
  document.active = state.clone();
  save_cursor_document(snapshot_file, &document)?;
  println!(
    "{} Cursor moved: {} → {}",
    "✓".green(),
    format_scoped_path(old_test.as_deref(), &old_path),
    format_scoped_path(state.test.as_deref(), &state.path)
  );
  emit_focus_after_cursor_action(snapshot_file, &state, "cursor moved")
}

pub(super) fn move_cursor_to_child(snapshot_file: &str, index: Option<usize>, last: bool) -> Result<(), String> {
  if last && index.is_some() {
    return Err("`cursor move child` accepts either an index or `--last`, not both.".to_string());
  }
  let mut state = validate_cursor(snapshot_file, true)?;
  let old_state = state.clone();
  let (node, _) = read_cursor_target(snapshot_file, &state.target, state.test.as_deref(), &state.path)?;
  let Cirru::List(children) = node else {
    return Err("Selected leaf has no children.".to_string());
  };
  if children.is_empty() {
    return Err("Selected list has no children.".to_string());
  }
  let child_index = if last { children.len() - 1 } else { index.unwrap_or(0) };
  if child_index >= children.len() {
    return Err(format!(
      "Child index {child_index} is out of range; selected list has {} child(ren).",
      children.len()
    ));
  }
  state.path.push(child_index);
  commit_cursor_move(snapshot_file, old_state, state)
}

pub(super) fn move_cursor_across_siblings(snapshot_file: &str, count: usize, forward: bool) -> Result<(), String> {
  if count == 0 {
    return Err("`--count` must be greater than zero.".to_string());
  }
  let mut state = validate_cursor(snapshot_file, true)?;
  let old_state = state.clone();
  let Some(&current_index) = state.path.last() else {
    return Err(format!(
      "Definition root has no {} sibling.",
      if forward { "next" } else { "previous" }
    ));
  };
  let parent_path = &state.path[..state.path.len() - 1];
  let (parent, _) = read_cursor_target(snapshot_file, &state.target, state.test.as_deref(), parent_path)?;
  let Cirru::List(siblings) = parent else {
    return Err("Cursor parent is not a list and has no sibling sequence.".to_string());
  };
  let new_index = if forward {
    current_index.checked_add(count).ok_or("Sibling index overflowed.")?
  } else {
    current_index.checked_sub(count).ok_or_else(|| {
      format!("Cannot move back {count} sibling(s) from index {current_index}; only {current_index} previous sibling(s) exist.")
    })?
  };
  if new_index >= siblings.len() {
    return Err(format!(
      "Cannot move forward {count} sibling(s) from index {current_index}; only {} next sibling(s) exist.",
      siblings.len().saturating_sub(current_index + 1)
    ));
  }
  *state.path.last_mut().expect("non-root cursor path has a final index") = new_index;
  commit_cursor_move(snapshot_file, old_state, state)
}

fn depth_first_step(root: &Cirru, path: &[usize], forward: bool) -> Result<Option<Vec<usize>>, String> {
  if forward {
    if let Cirru::List(children) = navigate_to_path(root, path)?
      && !children.is_empty()
    {
      let mut child = path.to_vec();
      child.push(0);
      return Ok(Some(child));
    }

    let mut candidate = path.to_vec();
    while let Some(index) = candidate.pop() {
      let Cirru::List(siblings) = navigate_to_path(root, &candidate)? else {
        return Err(format!("Cursor parent {} is not a list.", format_path(&candidate)));
      };
      if index + 1 < siblings.len() {
        candidate.push(index + 1);
        return Ok(Some(candidate));
      }
    }
    Ok(None)
  } else {
    let mut candidate = path.to_vec();
    let Some(index) = candidate.pop() else {
      return Ok(None);
    };
    if index == 0 {
      return Ok(Some(candidate));
    }
    candidate.push(index - 1);
    loop {
      match navigate_to_path(root, &candidate)? {
        Cirru::List(children) if !children.is_empty() => candidate.push(children.len() - 1),
        _ => return Ok(Some(candidate)),
      }
    }
  }
}

pub(super) fn move_cursor_depth_first(snapshot_file: &str, count: usize, forward: bool) -> Result<(), String> {
  if count == 0 {
    return Err("`--count` must be greater than zero.".to_string());
  }
  let mut state = validate_cursor(snapshot_file, true)?;
  let old_state = state.clone();
  let (definition, _) = read_cursor_definition(snapshot_file, &state.target, state.test.as_deref())?;
  for completed in 0..count {
    let Some(next) = depth_first_step(&definition, &state.path, forward)? else {
      return Err(format!(
        "Cannot move {} {count} structural node(s) from {}; reached the definition {} after {completed} step(s).",
        if forward { "forward" } else { "backward" },
        format_scoped_path(old_state.test.as_deref(), &old_state.path),
        if forward { "end" } else { "start" }
      ));
    };
    state.path = next;
  }
  commit_cursor_move(snapshot_file, old_state, state)
}

pub(super) fn restore_cursor(snapshot_file: &str, source: RestoreSource, count: usize) -> Result<(), String> {
  if count == 0 {
    return Err("`--count` must be greater than zero.".to_string());
  }
  let mut document = load_cursor_document(snapshot_file)?;
  let available = match source {
    RestoreSource::History => document.history.len(),
  };
  if count > available {
    return Err(format!(
      "Cannot restore {count} cursor location(s); only {available} history entr{} available.",
      if available == 1 { "y is" } else { "ies are" }
    ));
  }
  let mut restored = None;
  for _ in 0..count {
    restored = Some(match source {
      RestoreSource::History => document.history.pop().expect("history length checked"),
    });
  }
  let restored = restored.expect("positive restore count");
  let restored = relocate_saved_state(snapshot_file, restored)?;
  document.active = restored.clone();
  save_cursor_document(snapshot_file, &document)?;
  let action = match source {
    RestoreSource::History => "Cursor moved back",
  };
  println!(
    "{} {action}{}: {} {}",
    "✓".green(),
    if count == 1 { String::new() } else { format!(" {count} steps") },
    restored.target,
    format_scoped_path(restored.test.as_deref(), &restored.path)
  );
  emit_focus_after_cursor_action(snapshot_file, &restored, "cursor restored")
}
