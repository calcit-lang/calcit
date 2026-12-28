use calcit_core::project_state::{self, CURSOR_STATE_FILE};
use calcit_core::snapshot;
use cirru_edn::{Edn, EdnListView};
use colored::Colorize;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

#[cfg(test)]
use super::state::DEFAULT_CURSOR;
use super::state::{CURSOR_MARK_LIMIT, CursorClipboard, CursorDocument, CursorLastQuery, CursorState};
use crate::cli_handlers::atomic_write::{StagedFile, stage_atomic_file};

const LEGACY_CURSOR_FILE: &str = ".calcit-cursor.cirru";
const CURSOR_SCHEMA_VERSION: u8 = 4;
const CURSOR_FILE_MAX_BYTES: usize = 64 * 1024;

pub(super) fn cursor_file_path(snapshot_file: &str) -> PathBuf {
  project_state::state_file_for_snapshot(snapshot_file, CURSOR_STATE_FILE)
}

pub(super) fn legacy_cursor_file_path(snapshot_file: &str) -> PathBuf {
  project_state::project_directory_for_snapshot(snapshot_file).join(LEGACY_CURSOR_FILE)
}

fn migrate_legacy_cursor(snapshot_file: &str) -> Result<bool, String> {
  let legacy = legacy_cursor_file_path(snapshot_file);
  let destination = cursor_file_path(snapshot_file);
  project_state::migrate_legacy_file(&legacy, &destination).map_err(|error| {
    format!(
      "Failed to migrate legacy cursor file '{}' to '{}': {error}",
      legacy.display(),
      destination.display()
    )
  })
}

pub(super) fn cursor_state_exists(snapshot_file: &str) -> bool {
  cursor_file_path(snapshot_file).exists() || legacy_cursor_file_path(snapshot_file).exists()
}

pub(super) fn load_cursor_document_optional(snapshot_file: &str) -> Result<Option<CursorDocument>, String> {
  if migrate_legacy_cursor(snapshot_file)? {
    eprintln!(
      "{} Moved legacy cursor state into '{}'.",
      "[Cursor]".cyan().bold(),
      cursor_file_path(snapshot_file).display()
    );
  }
  let file = cursor_file_path(snapshot_file);
  let content = match fs::read_to_string(&file) {
    Ok(content) => content,
    Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
    Err(error) => return Err(format!("Failed to read cursor file '{}': {error}", file.display())),
  };
  let edn = cirru_edn::parse(&content).map_err(|error| format!("Failed to parse cursor Cirru EDN '{}': {error}", file.display()))?;
  let root = edn.view_map().map_err(|error| format!("Cursor root must be a map: {error}"))?;
  let version = root
    .tag_get("schema-version")
    .ok_or("Cursor file is missing :schema-version")?
    .read_number()?;
  if ![1.0, 2.0, 3.0, f64::from(CURSOR_SCHEMA_VERSION)]
    .iter()
    .any(|supported| (version - supported).abs() <= f64::EPSILON)
  {
    return Err(format!("Unsupported cursor schema version {version}."));
  }
  let active_name = root
    .tag_get("active")
    .ok_or("Cursor file is missing :active")?
    .read_tag_str()?
    .to_string();
  let cursors = root.tag_get("cursors").ok_or("Cursor file is missing :cursors")?.view_map()?;
  let mut cursor_states = cursors
    .0
    .iter()
    .map(|(name, value)| Ok((name.read_tag_str()?.to_string(), cursor_state_from_edn(value)?)))
    .collect::<Result<BTreeMap<_, _>, String>>()?;
  let active = cursor_states
    .remove(&active_name)
    .ok_or_else(|| format!("Cursor file has no entry for active cursor :{active_name}"))?;
  let history = optional_state_list(&root, "history")?;
  let stack = optional_state_list(&root, "stack")?;
  let anchor = match root.tag_get("anchor") {
    None | Some(Edn::Nil) => None,
    Some(value) => Some(cursor_state_from_edn(value)?),
  };
  let marks = optional_marks(&root)?;
  let last_query = match root.tag_get("last-query") {
    None | Some(Edn::Nil) => None,
    Some(value) => Some(cursor_last_query_from_edn(value)?),
  };
  let clipboard = match root.tag_get("clipboard") {
    None | Some(Edn::Nil) => None,
    Some(value) => Some(cursor_clipboard_from_edn(value)?),
  };

  Ok(Some(CursorDocument {
    active_name,
    active,
    inactive_cursors: cursor_states,
    history,
    stack,
    anchor,
    marks,
    last_query,
    clipboard,
  }))
}

pub(super) fn load_cursor_document(snapshot_file: &str) -> Result<CursorDocument, String> {
  load_cursor_document_optional(snapshot_file)?.ok_or_else(|| {
    format!(
      "No cursor is set. Use `calcit cursor set <target> --path <path>` first (expected '{}').",
      cursor_file_path(snapshot_file).display()
    )
  })
}

#[cfg(test)]
pub(super) fn load_cursor_state(snapshot_file: &str) -> Result<CursorState, String> {
  Ok(load_cursor_document(snapshot_file)?.active)
}

fn cursor_state_from_edn(value: &Edn) -> Result<CursorState, String> {
  let entry = value.view_map()?;
  let section = entry.tag_get("section").ok_or("Cursor entry is missing :section")?.read_tag_str()?;
  if !matches!(section.as_ref(), "code" | "test") {
    return Err(format!("Unsupported cursor section :{section}; expected :code or :test."));
  }
  let test = optional_string(&entry, "test")?;
  if section.as_ref() == "test" && test.is_none() {
    return Err("Cursor entry with :section :test is missing :test name.".to_owned());
  }
  let path = entry
    .tag_get("path")
    .ok_or("Cursor entry is missing :path")?
    .view_list()?
    .0
    .iter()
    .map(|value| {
      let number = value.read_number()?;
      if number < 0.0 || number.fract().abs() > f64::EPSILON {
        Err(format!("Cursor path index must be a non-negative integer, got {number}."))
      } else {
        Ok(number as usize)
      }
    })
    .collect::<Result<Vec<_>, _>>()?;

  Ok(CursorState {
    snapshot: required_string(&entry, "snapshot")?,
    target: required_string(&entry, "target")?,
    test,
    path,
    definition_revision: required_string(&entry, "definition-revision")?,
    fingerprint: required_string(&entry, "fingerprint")?,
  })
}

fn cursor_clipboard_from_edn(value: &Edn) -> Result<CursorClipboard, String> {
  let entry = value.view_map()?;
  Ok(CursorClipboard {
    mode: required_string(&entry, "mode")?,
    source_target: required_string(&entry, "source-target")?,
    source_path: required_path(&entry, "source-path")?,
    fingerprint: required_string(&entry, "fingerprint")?,
    tree: entry
      .tag_get("tree")
      .ok_or("Cursor clipboard is missing :tree")?
      .read_quoted_cirru()?,
  })
}

fn cursor_last_query_from_edn(value: &Edn) -> Result<CursorLastQuery, String> {
  let entry = value.view_map()?;
  Ok(CursorLastQuery {
    command: required_string(&entry, "command")?,
    pattern: required_string(&entry, "pattern")?,
    filter: optional_string(&entry, "filter")?,
    test: optional_string(&entry, "test")?,
    exact: required_bool(&entry, "exact")?,
    regex: required_bool(&entry, "regex")?,
    max_depth: required_usize(&entry, "max-depth")?,
    start_path: optional_string(&entry, "start-path")?,
    entry: optional_string(&entry, "entry")?,
    source: optional_string(&entry, "source")?.unwrap_or_else(|| "all".to_owned()),
    pattern_is_json: required_bool(&entry, "pattern-is-json")?,
    selected_index: required_usize(&entry, "selected-index")?,
    snapshot_revision: required_string(&entry, "snapshot-revision")?,
  })
}

fn validate_mark_name(name: &str) -> Result<(), String> {
  if name.is_empty()
    || name.len() > 32
    || !name
      .chars()
      .all(|character| character.is_ascii_alphanumeric() || matches!(character, '_' | '-'))
  {
    return Err("Mark name must contain 1..32 ASCII letters, digits, underscores, or hyphens.".to_string());
  }
  Ok(())
}

fn optional_marks(map: &cirru_edn::EdnMapView) -> Result<BTreeMap<String, CursorState>, String> {
  let Some(value) = map.tag_get("marks") else {
    return Ok(BTreeMap::new());
  };
  let values = value.view_map()?;
  if values.0.len() > CURSOR_MARK_LIMIT {
    return Err(format!(
      "Cursor file contains {} marks, exceeding the supported limit of {CURSOR_MARK_LIMIT}.",
      values.0.len()
    ));
  }
  values
    .0
    .iter()
    .map(|(key, value)| {
      let name = key.read_tag_str()?.to_string();
      validate_mark_name(&name)?;
      Ok((name, cursor_state_from_edn(value)?))
    })
    .collect()
}

fn optional_state_list(map: &cirru_edn::EdnMapView, key: &str) -> Result<Vec<CursorState>, String> {
  let Some(value) = map.tag_get(key) else {
    return Ok(vec![]);
  };
  value
    .view_list()?
    .0
    .iter()
    .map(cursor_state_from_edn)
    .collect::<Result<Vec<_>, _>>()
}

fn required_path(map: &cirru_edn::EdnMapView, key: &str) -> Result<Vec<usize>, String> {
  map
    .tag_get(key)
    .ok_or_else(|| format!("Cursor entry is missing :{key}"))?
    .view_list()?
    .0
    .iter()
    .map(|value| {
      let number = value.read_number()?;
      if number < 0.0 || number.fract().abs() > f64::EPSILON {
        Err(format!("Cursor path index must be a non-negative integer, got {number}."))
      } else {
        Ok(number as usize)
      }
    })
    .collect::<Result<Vec<_>, _>>()
}

fn required_string(map: &cirru_edn::EdnMapView, key: &str) -> Result<String, String> {
  map
    .tag_get(key)
    .ok_or_else(|| format!("Cursor entry is missing :{key}"))?
    .read_string()
}

fn optional_string(map: &cirru_edn::EdnMapView, key: &str) -> Result<Option<String>, String> {
  match map.tag_get(key) {
    None | Some(Edn::Nil) => Ok(None),
    Some(value) => value.read_string().map(Some),
  }
}

fn required_bool(map: &cirru_edn::EdnMapView, key: &str) -> Result<bool, String> {
  match map.tag_get(key) {
    Some(Edn::Bool(value)) => Ok(*value),
    Some(value) => Err(format!("Cursor entry :{key} must be a boolean, got {value:?}.")),
    None => Err(format!("Cursor entry is missing :{key}")),
  }
}

fn required_usize(map: &cirru_edn::EdnMapView, key: &str) -> Result<usize, String> {
  let number = map
    .tag_get(key)
    .ok_or_else(|| format!("Cursor entry is missing :{key}"))?
    .read_number()?;
  if number < 0.0 || number.fract().abs() > f64::EPSILON {
    Err(format!("Cursor entry :{key} must be a non-negative integer, got {number}."))
  } else {
    Ok(number as usize)
  }
}

pub(super) fn cursor_state_to_edn(state: &CursorState) -> Edn {
  let mut items = vec![
    (Edn::tag("snapshot"), Edn::str(state.snapshot.as_str())),
    (Edn::tag("target"), Edn::str(state.target.as_str())),
    (Edn::tag("section"), Edn::tag(if state.test.is_some() { "test" } else { "code" })),
    (
      Edn::tag("path"),
      Edn::List(EdnListView(state.path.iter().copied().map(Edn::from).collect())),
    ),
    (Edn::tag("definition-revision"), Edn::str(state.definition_revision.as_str())),
    (Edn::tag("fingerprint"), Edn::str(state.fingerprint.as_str())),
  ];
  if let Some(test) = &state.test {
    items.push((Edn::tag("test"), Edn::str(test.as_str())));
  }
  Edn::map_from_iter(items)
}

fn cursor_clipboard_to_edn(clipboard: &CursorClipboard) -> Edn {
  Edn::map_from_iter([
    (Edn::tag("mode"), Edn::str(clipboard.mode.as_str())),
    (Edn::tag("source-target"), Edn::str(clipboard.source_target.as_str())),
    (
      Edn::tag("source-path"),
      Edn::List(EdnListView(clipboard.source_path.iter().copied().map(Edn::from).collect())),
    ),
    (Edn::tag("fingerprint"), Edn::str(clipboard.fingerprint.as_str())),
    (Edn::tag("tree"), Edn::Quote(clipboard.tree.clone())),
  ])
}

fn cursor_last_query_to_edn(query: &CursorLastQuery) -> Edn {
  let mut items = vec![
    (Edn::tag("command"), Edn::str(query.command.as_str())),
    (Edn::tag("pattern"), Edn::str(query.pattern.as_str())),
    (
      Edn::tag("filter"),
      query.filter.as_ref().map(|value| Edn::str(value.as_str())).unwrap_or(Edn::Nil),
    ),
    (Edn::tag("exact"), Edn::Bool(query.exact)),
    (Edn::tag("regex"), Edn::Bool(query.regex)),
    (Edn::tag("max-depth"), Edn::from(query.max_depth)),
    (
      Edn::tag("start-path"),
      query.start_path.as_ref().map(|value| Edn::str(value.as_str())).unwrap_or(Edn::Nil),
    ),
    (
      Edn::tag("entry"),
      query.entry.as_ref().map(|value| Edn::str(value.as_str())).unwrap_or(Edn::Nil),
    ),
    (Edn::tag("source"), Edn::str(query.source.as_str())),
    (Edn::tag("pattern-is-json"), Edn::Bool(query.pattern_is_json)),
    (Edn::tag("selected-index"), Edn::from(query.selected_index)),
    (Edn::tag("snapshot-revision"), Edn::str(query.snapshot_revision.as_str())),
  ];
  if let Some(test) = &query.test {
    items.push((Edn::tag("test"), Edn::str(test.as_str())));
  }
  Edn::map_from_iter(items)
}

#[cfg(test)]
pub(super) fn save_cursor_state(snapshot_file: &str, state: &CursorState) -> Result<(), String> {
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
  document.active = state.clone();
  save_cursor_document(snapshot_file, &document)
}

pub(super) fn render_cursor_document(document: &CursorDocument) -> Result<String, String> {
  let mut cursors = document.inactive_cursors.clone();
  cursors.insert(document.active_name.clone(), document.active.clone());
  let mut content = cirru_edn::format(
    &Edn::map_from_iter([
      (Edn::tag("schema-version"), Edn::from(CURSOR_SCHEMA_VERSION)),
      (Edn::tag("active"), Edn::tag(document.active_name.as_str())),
      (
        Edn::tag("cursors"),
        Edn::map_from_iter(
          cursors
            .iter()
            .map(|(name, state)| (Edn::tag(name.as_str()), cursor_state_to_edn(state))),
        ),
      ),
      (
        Edn::tag("history"),
        Edn::List(EdnListView(document.history.iter().map(cursor_state_to_edn).collect())),
      ),
      (
        Edn::tag("stack"),
        Edn::List(EdnListView(document.stack.iter().map(cursor_state_to_edn).collect())),
      ),
      (
        Edn::tag("anchor"),
        document.anchor.as_ref().map(cursor_state_to_edn).unwrap_or(Edn::Nil),
      ),
      (
        Edn::tag("marks"),
        Edn::map_from_iter(
          document
            .marks
            .iter()
            .map(|(name, state)| (Edn::tag(name.as_str()), cursor_state_to_edn(state))),
        ),
      ),
      (
        Edn::tag("last-query"),
        document.last_query.as_ref().map(cursor_last_query_to_edn).unwrap_or(Edn::Nil),
      ),
      (
        Edn::tag("clipboard"),
        document.clipboard.as_ref().map(cursor_clipboard_to_edn).unwrap_or(Edn::Nil),
      ),
    ]),
    false,
  )
  .map_err(|error| format!("Failed to format cursor Cirru EDN: {error}"))?;
  content.push('\n');
  if content.len() > CURSOR_FILE_MAX_BYTES {
    return Err(format!(
      "Cursor state is {} bytes, exceeding the {} byte limit. Back up the cursor file. Before clearing, check whether a `:clipboard` cut was already pasted and recover any pending tree as described in docs/run/upgrade.md. Then run `calcit cursor clear` and select the target again with `calcit cursor set`.",
      content.len(),
      CURSOR_FILE_MAX_BYTES
    ));
  }
  Ok(content)
}

pub(super) fn stage_cursor_document(snapshot_file: &str, document: &CursorDocument) -> Result<StagedFile, String> {
  let destination = cursor_file_path(snapshot_file);
  let content = render_cursor_document(document)?;
  stage_atomic_file(&destination, content.as_bytes(), "cursor")
}

pub(super) fn stage_snapshot(snapshot_file: &str, value: &snapshot::Snapshot) -> Result<StagedFile, String> {
  let content = snapshot::preserve_existing_shebang(Path::new(snapshot_file), snapshot::render_snapshot_content(value)?);
  stage_atomic_file(Path::new(snapshot_file), content.as_bytes(), "snapshot")
}

pub(super) fn commit_snapshot_then_cursor_staged_files(
  staged_snapshot: StagedFile,
  staged_cursor: StagedFile,
  action: &str,
  clipboard_available: bool,
) -> Result<(), String> {
  staged_snapshot
    .commit()
    .map_err(|error| format!("{action} was not applied: {error}"))?;
  staged_cursor.commit().map_err(|error| {
    format!(
      "{action} succeeded in the snapshot, but cursor state could not be updated: {error}. Do not retry blindly; run `calcit cursor show` or `calcit cursor set` first.{}",
      if clipboard_available {
        " The clipboard remains available."
      } else {
        ""
      }
    )
  })
}

pub(super) fn save_cursor_document(snapshot_file: &str, document: &CursorDocument) -> Result<(), String> {
  stage_cursor_document(snapshot_file, document)?.commit()
}

pub(super) fn warn_cursor_gitignore(snapshot_file: &str) {
  let project_dir = project_state::project_directory_for_snapshot(snapshot_file);
  let gitignore = project_dir.join(".gitignore");
  let ignored = fs::read_to_string(&gitignore).is_ok_and(|content| {
    content.lines().any(|line| {
      let pattern = line.trim();
      matches!(
        pattern,
        ".calcit" | ".calcit/" | "/.calcit" | "/.calcit/" | "**/.calcit/" | ".calcit/cursor.cirru" | "*.cirru"
      )
    })
  });
  if !ignored {
    eprintln!(
      "{} Add `.calcit/` to '{}' so local Calcit state is not committed.",
      "[Cursor]".yellow().bold(),
      gitignore.display()
    );
  }
}
