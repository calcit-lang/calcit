use cirru_parser::Cirru;
use colored::Colorize;

use super::display::emit_cursor_after;
use super::state::{
  CURSOR_HISTORY_LIMIT, CursorState, concrete_cursor_path, push_bounded, read_cursor_target, refresh_cursor_state_from_snapshot,
  resolve_cursor_entry_tree, validate_cursor,
};
use super::storage::{commit_snapshot_then_cursor_staged_files, load_cursor_document, stage_cursor_document, stage_snapshot};
use crate::cli_args::{
  CursorApplyCommand, TreeCommand, TreeDeleteCommand, TreeInsertCommand, TreeRaiseCommand, TreeReplaceCommand, TreeSubcommand,
  TreeSwapCommand, TreeUnwrapCommand, TreeWrapCommand,
};
use crate::cli_handlers::common::format_scoped_path;
use crate::cli_handlers::edit::{apply_operation_at_path, check_ns_editable, load_snapshot, navigate_to_path, parse_target};
use crate::cli_handlers::tree_mutation::TreeOperation;

pub(super) fn apply_at_cursor(snapshot_file: &str, opts: &CursorApplyCommand) -> Result<(), String> {
  let state = validate_cursor(snapshot_file, true)?;
  let target = state.target;
  let test = state.test;
  let path = concrete_cursor_path(None, &state.path);
  let accepts_code = matches!(
    opts.operation.as_str(),
    "replace" | "wrap" | "insert-before" | "insert-after" | "insert-child" | "append-child"
  );
  if !accepts_code && (opts.file.is_some() || opts.code.is_some() || opts.input_format != crate::cli_args::SyntaxInputFormat::Auto) {
    return Err(format!(
      "Cursor operation '{}' does not accept --file, --code, or --input-format.",
      opts.operation
    ));
  }

  let subcommand = match opts.operation.as_str() {
    "delete" => TreeSubcommand::Delete(TreeDeleteCommand {
      target,
      test,
      path,
      expect: None,
      depth: opts.depth,
      verify: opts.verify,
    }),
    "swap-next" | "swap-prev" => TreeSubcommand::Swap(TreeSwapCommand {
      target,
      test,
      path,
      with: opts.operation.trim_start_matches("swap-").to_owned(),
      depth: opts.depth,
      verify: opts.verify,
    }),
    "unwrap" | "splice" => TreeSubcommand::Unwrap(TreeUnwrapCommand {
      target,
      test,
      path,
      depth: opts.depth,
      verify: opts.verify,
    }),
    "raise" => TreeSubcommand::Raise(TreeRaiseCommand {
      target,
      test,
      path,
      depth: opts.depth,
      verify: opts.verify,
    }),
    "replace" => TreeSubcommand::Replace(TreeReplaceCommand {
      target,
      test,
      path,
      file: opts.file.clone(),
      code: opts.code.clone(),
      input_format: opts.input_format,
      expect: None,
      depth: opts.depth,
      verify: opts.verify,
    }),
    "wrap" => TreeSubcommand::Wrap(TreeWrapCommand {
      target,
      test,
      path,
      code: opts.code.clone(),
      file: opts.file.clone(),
      input_format: opts.input_format,
      depth: opts.depth,
      verify: opts.verify,
    }),
    "insert-before" => TreeSubcommand::Insert(TreeInsertCommand {
      target,
      test,
      path,
      at: "before".to_owned(),
      file: opts.file.clone(),
      code: opts.code.clone(),
      input_format: opts.input_format,
      expect: None,
      depth: opts.depth,
      verify: opts.verify,
    }),
    "insert-after" => TreeSubcommand::Insert(TreeInsertCommand {
      target,
      test,
      path,
      at: "after".to_owned(),
      file: opts.file.clone(),
      code: opts.code.clone(),
      input_format: opts.input_format,
      expect: None,
      depth: opts.depth,
      verify: opts.verify,
    }),
    "insert-child" => TreeSubcommand::Insert(TreeInsertCommand {
      target,
      test,
      path,
      at: "prepend-child".to_owned(),
      file: opts.file.clone(),
      code: opts.code.clone(),
      input_format: opts.input_format,
      expect: None,
      depth: opts.depth,
      verify: opts.verify,
    }),
    "append-child" => TreeSubcommand::Insert(TreeInsertCommand {
      target,
      test,
      path,
      at: "append-child".to_owned(),
      file: opts.file.clone(),
      code: opts.code.clone(),
      input_format: opts.input_format,
      expect: None,
      depth: opts.depth,
      verify: opts.verify,
    }),
    other => {
      return Err(format!(
        "Unsupported cursor operation '{other}'. Use delete, swap-next, swap-prev, unwrap, splice, raise, replace, wrap, insert-before, insert-after, insert-child, append-child, slurp-next, slurp-prev, barf-last, barf-first, or duplicate."
      ));
    }
  };
  crate::cli_handlers::tree::handle_tree_command(&TreeCommand { subcommand }, snapshot_file)
}

fn move_node_for_paredit(snapshot_file: &str, state: &CursorState, from_path: &[usize], at: &str) -> Result<(), String> {
  crate::cli_handlers::edit::move_node(
    &state.target,
    &concrete_cursor_path(state.test.as_deref(), from_path),
    &concrete_cursor_path(state.test.as_deref(), &state.path),
    at,
    snapshot_file,
  )
}

pub(super) fn slurp_next(snapshot_file: &str) -> Result<(), String> {
  let state = validate_cursor(snapshot_file, true)?;
  if state.path.is_empty() {
    return Err("Definition root has no next sibling to slurp.".to_string());
  }
  let (selected, _) = read_cursor_target(snapshot_file, &state.target, state.test.as_deref(), &state.path)?;
  if !matches!(selected, Cirru::List(_)) {
    return Err("`cursor apply slurp-next` requires the selected node to be a list.".to_string());
  }
  let mut next_path = state.path.clone();
  let current_index = *next_path.last().expect("non-root cursor has a final index");
  let parent_path = &state.path[..state.path.len() - 1];
  let (parent, _) = read_cursor_target(snapshot_file, &state.target, state.test.as_deref(), parent_path)?;
  let Cirru::List(siblings) = parent else {
    return Err("Cursor parent is not a list and has no sibling sequence.".to_string());
  };
  if current_index + 1 >= siblings.len() {
    return Err("Selected list has no next sibling to slurp.".to_string());
  }
  *next_path.last_mut().expect("non-root cursor has a final index") += 1;
  move_node_for_paredit(snapshot_file, &state, &next_path, "append-child")
}

pub(super) fn slurp_prev(snapshot_file: &str) -> Result<(), String> {
  let state = validate_cursor(snapshot_file, true)?;
  if state.path.is_empty() {
    return Err("Definition root has no previous sibling to slurp.".to_string());
  }
  let (selected, _) = read_cursor_target(snapshot_file, &state.target, state.test.as_deref(), &state.path)?;
  if !matches!(selected, Cirru::List(_)) {
    return Err("`cursor apply slurp-prev` requires the selected node to be a list.".to_string());
  }
  let mut previous_path = state.path.clone();
  let current_index = *previous_path.last().expect("non-root cursor has a final index");
  if current_index == 0 {
    return Err("Selected list has no previous sibling to slurp.".to_string());
  }
  *previous_path.last_mut().expect("non-root cursor has a final index") -= 1;
  move_node_for_paredit(snapshot_file, &state, &previous_path, "prepend-child")
}

pub(super) fn barf_last(snapshot_file: &str) -> Result<(), String> {
  let state = validate_cursor(snapshot_file, true)?;
  if state.path.is_empty() {
    return Err("Cannot barf a child out of the definition root.".to_string());
  }
  let (selected, _) = read_cursor_target(snapshot_file, &state.target, state.test.as_deref(), &state.path)?;
  let Cirru::List(children) = selected else {
    return Err("`cursor apply barf-last` requires the selected node to be a list.".to_string());
  };
  let Some(last_index) = children.len().checked_sub(1) else {
    return Err("Selected list has no child to barf.".to_string());
  };
  let mut child_path = state.path.clone();
  child_path.push(last_index);
  move_node_for_paredit(snapshot_file, &state, &child_path, "after")
}

pub(super) fn barf_first(snapshot_file: &str) -> Result<(), String> {
  let state = validate_cursor(snapshot_file, true)?;
  if state.path.is_empty() {
    return Err("Cannot barf a child out of the definition root.".to_string());
  }
  let (selected, _) = read_cursor_target(snapshot_file, &state.target, state.test.as_deref(), &state.path)?;
  let Cirru::List(children) = selected else {
    return Err("`cursor apply barf-first` requires the selected node to be a list.".to_string());
  };
  if children.is_empty() {
    return Err("Selected list has no child to barf.".to_string());
  }
  let mut child_path = state.path.clone();
  child_path.push(0);
  let first_child = children[0].clone();
  let mut document = load_cursor_document(snapshot_file)?;
  let (namespace, definition) = parse_target(&state.target)?;
  let mut snapshot = load_snapshot(snapshot_file)?;
  check_ns_editable(&snapshot, namespace)?;
  let entry = snapshot
    .files
    .get_mut(namespace)
    .and_then(|file| file.defs.get_mut(definition))
    .ok_or_else(|| format!("Definition '{}' not found", state.target))?;
  let root = resolve_cursor_entry_tree(entry, state.test.as_deref(), &state.target)?;
  let without_first = apply_operation_at_path(root, &child_path, TreeOperation::Delete, None)?;
  let updated_tree = apply_operation_at_path(&without_first, &state.path, TreeOperation::InsertBefore, Some(&first_child))?;
  match state.test.as_deref() {
    None => entry.code = updated_tree,
    Some(name) => {
      entry.tests.iter_mut().find(|t| t.name == name).expect("validated test exists").code = updated_tree;
    }
  }

  let mut selected_path = state.path.clone();
  *selected_path.last_mut().expect("root was rejected above") += 1;
  push_bounded(&mut document.history, state.clone(), CURSOR_HISTORY_LIMIT);
  document.active.path = selected_path;
  refresh_cursor_state_from_snapshot(&mut document.active, snapshot_file, &snapshot)?;

  let staged_snapshot = stage_snapshot(snapshot_file, &snapshot)?;
  let staged_cursor = stage_cursor_document(snapshot_file, &document)?;
  commit_snapshot_then_cursor_staged_files(staged_snapshot, staged_cursor, "Barf-first", false)?;
  println!(
    "{} Moved the selected list's first child out before it; cursor now at {}",
    "✓".green(),
    format_scoped_path(document.active.test.as_deref(), &document.active.path)
  );
  emit_cursor_after(snapshot_file, &document.active, "cursor follows list after barf-first")?;
  Ok(())
}

pub(super) fn duplicate_cursor(snapshot_file: &str, at: &str) -> Result<(), String> {
  if !matches!(at, "before" | "after") {
    return Err(format!("Unsupported duplicate position '{at}'. Use before or after."));
  }
  let state = validate_cursor(snapshot_file, true)?;
  if state.path.is_empty() {
    return Err("Cannot duplicate the definition root as a sibling.".to_string());
  }
  let mut document = load_cursor_document(snapshot_file)?;
  let (namespace, definition) = parse_target(&state.target)?;
  let mut snapshot = load_snapshot(snapshot_file)?;
  check_ns_editable(&snapshot, namespace)?;
  let entry = snapshot
    .files
    .get_mut(namespace)
    .and_then(|file| file.defs.get_mut(definition))
    .ok_or_else(|| format!("Definition '{}' not found", state.target))?;
  let root = resolve_cursor_entry_tree(entry, state.test.as_deref(), &state.target)?;
  let selected = navigate_to_path(root, &state.path)?;
  let updated_tree = apply_operation_at_path(
    root,
    &state.path,
    if at == "before" {
      TreeOperation::InsertBefore
    } else {
      TreeOperation::InsertAfter
    },
    Some(&selected),
  )?;
  match state.test.as_deref() {
    None => entry.code = updated_tree,
    Some(name) => {
      entry.tests.iter_mut().find(|t| t.name == name).expect("validated test exists").code = updated_tree;
    }
  }

  let mut duplicated_path = state.path.clone();
  if at == "after" {
    *duplicated_path.last_mut().expect("root was rejected above") += 1;
  }
  push_bounded(&mut document.history, state, CURSOR_HISTORY_LIMIT);
  document.active.path = duplicated_path;
  refresh_cursor_state_from_snapshot(&mut document.active, snapshot_file, &snapshot)?;

  let staged_snapshot = stage_snapshot(snapshot_file, &snapshot)?;
  let staged_cursor = stage_cursor_document(snapshot_file, &document)?;
  commit_snapshot_then_cursor_staged_files(staged_snapshot, staged_cursor, "Duplicate", false)?;
  println!(
    "{} Duplicated selection {} cursor; cursor now at {}",
    "✓".green(),
    at,
    format_scoped_path(document.active.test.as_deref(), &document.active.path)
  );
  emit_cursor_after(snapshot_file, &document.active, "cursor follows duplicated expression")?;
  Ok(())
}
