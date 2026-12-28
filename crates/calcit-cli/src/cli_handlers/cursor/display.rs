use cirru_parser::Cirru;
use colored::Colorize;
use std::sync::atomic::{AtomicU8, Ordering};

use super::state::{CURSOR_MARK_LIMIT, CursorDocument, CursorState, read_cursor_context, validate_cursor_with_status};
use super::storage::{cursor_file_path, load_cursor_document};
use crate::cli_handlers::common::{cirru_to_json_value, format_scoped_path};
use crate::cli_handlers::edit::apply_operation_at_path;
use crate::cli_handlers::structured_output::StructuredOutputFormat;
use crate::cli_handlers::tree_mutation::TreeOperation;

/// 0 = none, 1 = summary, 2 = focus.
static CURSOR_AFTER_MODE: AtomicU8 = AtomicU8::new(1);

pub fn set_cursor_after_mode(mode: &str) -> Result<(), String> {
  let value = match mode {
    "none" => 0,
    "summary" => 1,
    "focus" => 2,
    other => {
      return Err(format!(
        "Unsupported --cursor-after mode '{other}'. Expected none, summary, or focus."
      ));
    }
  };
  CURSOR_AFTER_MODE.store(value, Ordering::Relaxed);
  Ok(())
}

pub(super) fn cursor_after_mode() -> u8 {
  CURSOR_AFTER_MODE.load(Ordering::Relaxed)
}

pub(super) fn handle_cursor_show(snapshot_file: &str, format: &str, view: &str) -> Result<(), String> {
  let format = StructuredOutputFormat::parse(format, "cursor")?;
  if !matches!(view, "focus" | "node" | "full") {
    return Err(format!("Unsupported cursor view '{view}'. Expected focus, node, or full."));
  }
  let (state, status) = validate_cursor_with_status(snapshot_file, true)?;
  let document = load_cursor_document(snapshot_file)?;
  let (definition, node, _) = read_cursor_context(snapshot_file, &state.target, state.test.as_deref(), &state.path)?;
  let preview = build_cursor_preview_from_tree(&definition, &node, &state.path, view)?;

  if format != StructuredOutputFormat::Human {
    let mut payload = serde_json::json!({
      "schema_version": 3,
      "command": "cursor.show",
      "status": status,
      "view": view,
      "target": state.target,
      "path": format_scoped_path(state.test.as_deref(), &state.path),
      "definition_revision": state.definition_revision,
      "fingerprint": state.fingerprint,
      "state_file": cursor_file_path(snapshot_file),
      "anchor": document.anchor.as_ref().map(|anchor| serde_json::json!({
        "target": anchor.target,
        "path": format_scoped_path(anchor.test.as_deref(), &anchor.path),
        "fingerprint": anchor.fingerprint,
      })),
      "marks": document.marks.iter().map(|(name, mark)| serde_json::json!({
        "name": name,
        "target": mark.target,
        "path": format_scoped_path(mark.test.as_deref(), &mark.path),
        "fingerprint": mark.fingerprint,
      })).collect::<Vec<_>>(),
      "last_query": document.last_query.as_ref().map(|query| serde_json::json!({
        "command": query.command,
        "pattern": query.pattern,
        "filter": query.filter,
        "selected_index": query.selected_index,
        "snapshot_revision": query.snapshot_revision,
      })),
      "tree": cirru_to_json_value(&node),
      "preview_tree": cirru_to_json_value(&preview),
    });
    if let Some(test_name) = &state.test {
      payload["test"] = serde_json::Value::String(test_name.clone());
    }
    format.print_value(&payload)?;
  } else {
    println!("{}", render_cursor_human(&state, &document, status, &preview)?);
  }
  Ok(())
}

pub(super) fn build_cursor_preview(snapshot_file: &str, state: &CursorState, view: &str) -> Result<Cirru, String> {
  let (definition, node, _) = read_cursor_context(snapshot_file, &state.target, state.test.as_deref(), &state.path)?;
  build_cursor_preview_from_tree(&definition, &node, &state.path, view)
}

fn build_cursor_preview_from_tree(definition: &Cirru, node: &Cirru, path: &[usize], view: &str) -> Result<Cirru, String> {
  if view == "node" {
    return Ok(Cirru::List(vec![Cirru::leaf("CURSOR"), node.clone()]));
  }

  if view == "focus" {
    let options = cirru_parser::CirruFocusOptions::default()
      .with_focus_marker("CURSOR")
      .with_root_prefix(3);
    Ok(cirru_parser::focus_cirru_preview_with_options(definition, path, &options))
  } else {
    let marker = Cirru::List(vec![Cirru::leaf("CURSOR"), node.clone()]);
    apply_operation_at_path(definition, path, TreeOperation::Replace, Some(&marker))
  }
}

fn render_cursor_human(state: &CursorState, document: &CursorDocument, status: &str, preview: &Cirru) -> Result<String, String> {
  let rendered = cirru_parser::format(
    std::slice::from_ref(preview),
    cirru_parser::CirruWriterOptions { use_inline: false },
  )
  .map_err(|error| format!("Failed to render cursor preview: {error}"))?;
  Ok(format!(
    "{}: {}\n{}: {}\n{}: {}\n{}: {}\n{}: {}\n{}: {}/{}\n{}: {}\n\n{}",
    "Target".green().bold(),
    state.target,
    "Path".green().bold(),
    format_scoped_path(state.test.as_deref(), &state.path),
    "Revision".green().bold(),
    state.definition_revision,
    "Status".green().bold(),
    status,
    "Anchor".green().bold(),
    document
      .anchor
      .as_ref()
      .map(|anchor| format!("{} {}", anchor.target, format_scoped_path(anchor.test.as_deref(), &anchor.path)))
      .unwrap_or_else(|| "(none)".to_string()),
    "Marks".green().bold(),
    document.marks.len(),
    CURSOR_MARK_LIMIT,
    "Last query".green().bold(),
    document
      .last_query
      .as_ref()
      .map(|query| format!("{} #{}", query.command, query.selected_index))
      .unwrap_or_else(|| "(none)".to_string()),
    rendered
  ))
}

pub(super) fn emit_focus_after_cursor_action(snapshot_file: &str, state: &CursorState, detail: &str) -> Result<(), String> {
  if cursor_after_mode() == 2 {
    emit_cursor_after(snapshot_file, state, detail)
  } else {
    Ok(())
  }
}

pub(super) fn emit_cursor_after(snapshot_file: &str, state: &CursorState, detail: &str) -> Result<(), String> {
  match cursor_after_mode() {
    0 => Ok(()),
    1 => {
      eprintln!(
        "{} {} {} — {detail}",
        "[Cursor]".cyan().bold(),
        state.target,
        format_scoped_path(state.test.as_deref(), &state.path)
      );
      Ok(())
    }
    2 => {
      let preview = build_cursor_preview(snapshot_file, state, "focus")?;
      let rendered = cirru_parser::format(
        std::slice::from_ref(&preview),
        cirru_parser::CirruWriterOptions { use_inline: false },
      )
      .map_err(|error| format!("Failed to render automatic cursor preview: {error}"))?;
      eprintln!(
        "{} {} {} — {detail}\n{}",
        "[Cursor]".cyan().bold(),
        state.target,
        format_scoped_path(state.test.as_deref(), &state.path),
        rendered
      );
      Ok(())
    }
    _ => unreachable!(),
  }
}
