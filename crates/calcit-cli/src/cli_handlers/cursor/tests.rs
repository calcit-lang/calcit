use super::display::build_cursor_preview;
use super::edit_ops::{apply_at_cursor, barf_first, barf_last, duplicate_cursor, slurp_next, slurp_prev};
use super::maintenance::{
  maintain_cursor_after_node_move, maintain_cursor_after_tree_mutation, retarget_auxiliary_positions, transform_auxiliary_positions,
};
use super::navigation::{RestoreSource, move_cursor_across_siblings, move_cursor_depth_first, move_cursor_to_child, restore_cursor};
use super::set_cursor_selection;
use super::state::{
  CursorClipboard, CursorDocument, CursorLastQuery, CursorState, DEFAULT_CURSOR, node_fingerprint, push_bounded, read_cursor_target,
};
use super::storage::{
  commit_snapshot_then_cursor_staged_files, cursor_file_path, cursor_state_to_edn, legacy_cursor_file_path, load_cursor_document,
  load_cursor_state, render_cursor_document, save_cursor_document, save_cursor_state,
};
use crate::cli_args::CursorApplyCommand;
use crate::cli_handlers::atomic_write::stage_atomic_file;
use crate::cli_handlers::edit::{apply_operation_at_path, load_snapshot, save_snapshot};
use crate::cli_handlers::test_support::TestProject;
use crate::cli_handlers::tree_mutation::{TreeCursorMutation, TreeOperation, transform_cursor_path};
use cirru_edn::Edn;
use cirru_parser::Cirru;
use std::collections::BTreeMap;
use std::fs;

type TestCursorSnapshot = TestProject;

#[test]
fn stale_anchor_does_not_block_other_cursor_positions() {
  let fixture = TestCursorSnapshot::from_fixture();
  let snapshot_file = fixture.snapshot_string();
  let path = vec![fixture.main_tail, 1];
  let (node, revision) = read_cursor_target(&snapshot_file, "app.main/main!", None, &path).expect("target exists");
  let valid = CursorState {
    snapshot: snapshot_file.clone(),
    target: "app.main/main!".to_string(),
    test: None,
    path,
    definition_revision: revision,
    fingerprint: node_fingerprint(&node),
  };
  let stale = CursorState {
    path: vec![9999],
    ..valid.clone()
  };
  let mut document = CursorDocument {
    active_name: DEFAULT_CURSOR.to_string(),
    active: valid.clone(),
    inactive_cursors: BTreeMap::new(),
    history: vec![],
    stack: vec![],
    anchor: Some(stale.clone()),
    marks: BTreeMap::from([("valid".to_string(), valid.clone())]),
    last_query: None,
    clipboard: None,
  };
  let snapshot = load_snapshot(&snapshot_file).expect("fixture snapshot");
  transform_auxiliary_positions(&mut document, "app.main/main!", None, &snapshot_file, &snapshot, |path| {
    path.to_vec()
  })
  .expect("stale anchor must not prevent maintenance");
  assert_eq!(document.anchor, Some(stale.clone()));
  assert_eq!(document.marks.get("valid"), Some(&valid));
  retarget_auxiliary_positions(&mut document, "app.main/main!", "app.main/test-fn", &snapshot_file, &snapshot)
    .expect("stale anchor must not prevent retargeting");
  assert_eq!(document.anchor, Some(stale));
}

#[test]
fn bounded_push_trims_oversized_persisted_state() {
  let mut items = vec![1, 2, 3, 4];
  push_bounded(&mut items, 5, 3);
  assert_eq!(items, vec![3, 4, 5]);
}

#[test]
fn insertion_before_cursor_shifts_matching_sibling_branch() {
  let mutation = TreeCursorMutation::InsertBefore { path: vec![3, 2] };
  assert_eq!(transform_cursor_path(&[3, 4, 1], &mutation).0, vec![3, 5, 1]);
  assert_eq!(transform_cursor_path(&[2, 4], &mutation).0, vec![2, 4]);
}

#[test]
fn deletion_before_cursor_shifts_and_selected_delete_moves_parent() {
  let before = TreeCursorMutation::Delete { path: vec![3, 2] };
  assert_eq!(transform_cursor_path(&[3, 4, 1], &before).0, vec![3, 3, 1]);

  let selected = TreeCursorMutation::Delete { path: vec![3, 4] };
  assert_eq!(transform_cursor_path(&[3, 4, 1], &selected).0, vec![3]);
}

#[test]
fn swap_and_unwrap_keep_cursor_attached_to_subtree() {
  let swap = TreeCursorMutation::SwapPrev { path: vec![3, 4] };
  assert_eq!(transform_cursor_path(&[3, 3, 1], &swap).0, vec![3, 4, 1]);

  let unwrap = TreeCursorMutation::Unwrap {
    path: vec![3, 2],
    child_count: 3,
  };
  assert_eq!(transform_cursor_path(&[3, 2, 1, 4], &unwrap).0, vec![3, 3, 4]);
  assert_eq!(transform_cursor_path(&[3, 5], &unwrap).0, vec![3, 7]);
}

#[test]
fn cursor_state_round_trips_as_cirru_edn() {
  let fixture = TestCursorSnapshot::from_fixture();
  let snapshot_file = fixture.snapshot_string();
  let path = vec![fixture.main_tail, 1];
  let (node, revision) = read_cursor_target(&snapshot_file, "app.main/main!", None, &path).expect("fixture cursor target should exist");
  let state = CursorState {
    snapshot: snapshot_file.clone(),
    target: "app.main/main!".to_string(),
    test: None,
    path,
    definition_revision: revision,
    fingerprint: node_fingerprint(&node),
  };

  save_cursor_state(&snapshot_file, &state).expect("cursor state should save");
  assert_eq!(load_cursor_state(&snapshot_file).expect("cursor state should load"), state);
  let content = fs::read_to_string(cursor_file_path(&snapshot_file)).expect("cursor state file should read");
  let root = cirru_edn::parse(&content)
    .expect("cursor state should parse")
    .view_map()
    .expect("cursor state should be a map");
  assert_eq!(
    root
      .tag_get("active")
      .expect("cursor active name should exist")
      .read_tag_str()
      .expect("cursor active name should be a tag")
      .as_ref(),
    DEFAULT_CURSOR,
  );
  assert_eq!(
    root
      .tag_get("schema-version")
      .expect("cursor schema version should exist")
      .read_number()
      .expect("cursor schema version should be numeric"),
    4.0
  );
  assert!(
    !content.contains(":preview"),
    "cursor history should not persist full subtree previews"
  );
}

#[test]
fn staged_cursor_commit_reports_snapshot_success_when_cursor_commit_fails() {
  let fixture = TestCursorSnapshot::from_fixture();
  let snapshot_destination = fixture.directory.join("paste-snapshot.cirru");
  let cursor_destination = fixture.directory.join("paste-cursor.cirru");
  fs::write(&snapshot_destination, "source").expect("paste snapshot destination should initialize");
  fs::write(&cursor_destination, "cursor").expect("paste cursor destination should initialize");
  let staged_snapshot = stage_atomic_file(&snapshot_destination, b"pasted", "test snapshot").expect("snapshot should stage");
  let staged_cursor = stage_atomic_file(&cursor_destination, b"next cursor", "test cursor").expect("cursor should stage");
  fs::remove_file(&cursor_destination).expect("cursor destination should be replaced for failure injection");
  fs::create_dir(&cursor_destination).expect("cursor failure directory should be created");

  let error = commit_snapshot_then_cursor_staged_files(staged_snapshot, staged_cursor, "Duplicate", false)
    .expect_err("cursor commit should fail");
  assert!(error.contains("Duplicate succeeded in the snapshot"), "error: {error}");
  assert!(error.contains("Do not retry blindly"), "error: {error}");
  assert_eq!(
    fs::read_to_string(&snapshot_destination).expect("pasted snapshot should persist"),
    "pasted"
  );
}

#[test]
fn persisted_cursor_moves_after_insertion_before_it() {
  let fixture = TestCursorSnapshot::from_fixture();
  let snapshot_file = fixture.snapshot_string();
  let cursor_path = vec![fixture.main_tail, 1];
  let (node, revision) =
    read_cursor_target(&snapshot_file, "app.main/main!", None, &cursor_path).expect("fixture cursor target should exist");
  let state = CursorState {
    snapshot: snapshot_file.clone(),
    target: "app.main/main!".to_string(),
    test: None,
    path: cursor_path,
    definition_revision: revision,
    fingerprint: node_fingerprint(&node),
  };
  save_cursor_document(
    &snapshot_file,
    &CursorDocument {
      active_name: DEFAULT_CURSOR.to_string(),
      active: state.clone(),
      inactive_cursors: BTreeMap::new(),
      history: vec![],
      stack: vec![],
      anchor: Some(state.clone()),
      marks: BTreeMap::from([("insertion".to_string(), state)]),
      last_query: None,
      clipboard: None,
    },
  )
  .expect("cursor document should save");

  let mut snapshot = load_snapshot(&snapshot_file).expect("fixture snapshot should load");
  let entry = snapshot
    .files
    .get_mut("app.main")
    .and_then(|file| file.defs.get_mut("main!"))
    .expect("fixture main definition should exist");
  entry.code = apply_operation_at_path(
    &entry.code,
    &[fixture.main_tail, 1],
    TreeOperation::InsertBefore,
    Some(&cirru_parser::Cirru::leaf("false")),
  )
  .expect("fixture insertion should succeed");
  save_snapshot(&snapshot, &snapshot_file).expect("mutated fixture should save");

  maintain_cursor_after_tree_mutation(
    &snapshot_file,
    "app.main/main!",
    None,
    &TreeCursorMutation::InsertBefore {
      path: vec![fixture.main_tail, 1],
    },
  )
  .expect("cursor maintenance should succeed");
  let updated = load_cursor_state(&snapshot_file).expect("updated cursor should load");
  assert_eq!(updated.path, vec![fixture.main_tail, 2]);
  let document = load_cursor_document(&snapshot_file).expect("cursor document should load");
  assert_eq!(
    document.anchor.as_ref().map(|state| state.path.as_slice()),
    Some([fixture.main_tail, 2].as_slice())
  );
  assert_eq!(
    document.marks.get("insertion").map(|state| state.path.as_slice()),
    Some([fixture.main_tail, 2].as_slice())
  );
  assert_eq!(
    read_cursor_target(&snapshot_file, "app.main/main!", None, &updated.path)
      .expect("updated cursor target should exist")
      .0,
    cirru_parser::Cirru::leaf("true")
  );
}

#[test]
fn cursor_maintenance_isolates_stale_mark_and_saves_valid_updates() {
  let fixture = TestCursorSnapshot::from_fixture();
  let snapshot_file = fixture.snapshot_string();
  let anchor_path = vec![fixture.main_tail, 1];
  let (node, revision) = read_cursor_target(&snapshot_file, "app.main/main!", None, &anchor_path).expect("target should exist");
  let valid_state = CursorState {
    snapshot: snapshot_file.clone(),
    target: "app.main/main!".to_string(),
    test: None,
    path: anchor_path,
    definition_revision: revision.clone(),
    fingerprint: node_fingerprint(&node),
  };
  let stale_mark = CursorState {
    snapshot: snapshot_file.clone(),
    target: "app.main/main!".to_string(),
    test: None,
    path: vec![fixture.main_tail, 99],
    definition_revision: revision,
    fingerprint: "stale".to_string(),
  };
  let document = CursorDocument {
    active_name: DEFAULT_CURSOR.to_string(),
    active: valid_state.clone(),
    inactive_cursors: BTreeMap::new(),
    history: vec![],
    stack: vec![],
    anchor: Some(valid_state.clone()),
    marks: BTreeMap::from([("valid".to_string(), valid_state), ("stale".to_string(), stale_mark.clone())]),
    last_query: None,
    clipboard: None,
  };
  save_cursor_document(&snapshot_file, &document).expect("cursor document should save");

  let mut snapshot = load_snapshot(&snapshot_file).expect("fixture should load");
  let code_entry = snapshot
    .files
    .get_mut("app.main")
    .and_then(|file| file.defs.get_mut("main!"))
    .expect("main! should exist");
  code_entry.code = apply_operation_at_path(
    &code_entry.code,
    &[fixture.main_tail, 1],
    TreeOperation::InsertBefore,
    Some(&cirru_parser::Cirru::leaf("false")),
  )
  .expect("fixture insertion should succeed");
  save_snapshot(&snapshot, &snapshot_file).expect("mutated fixture should save");

  maintain_cursor_after_tree_mutation(
    &snapshot_file,
    "app.main/main!",
    None,
    &TreeCursorMutation::InsertBefore {
      path: vec![fixture.main_tail, 1],
    },
  )
  .expect("stale mark should not fail cursor maintenance");

  let updated = load_cursor_document(&snapshot_file).expect("updated cursor document should save and load");
  assert_eq!(updated.active.path, vec![fixture.main_tail, 2]);
  assert_eq!(
    updated.anchor.as_ref().map(|state| state.path.as_slice()),
    Some([fixture.main_tail, 2].as_slice())
  );
  assert_eq!(
    updated.marks.get("valid").map(|state| state.path.as_slice()),
    Some([fixture.main_tail, 2].as_slice())
  );
  assert_eq!(updated.marks.get("stale"), Some(&stale_mark));
}

#[test]
fn cursor_document_round_trips_named_cursors_history_stack_and_clipboard() {
  let fixture = TestCursorSnapshot::from_fixture();
  let snapshot_file = fixture.snapshot_string();
  let path = vec![fixture.main_tail, 1];
  let (node, revision) = read_cursor_target(&snapshot_file, "app.main/main!", None, &path).expect("fixture cursor target should exist");
  let state = CursorState {
    snapshot: snapshot_file.clone(),
    target: "app.main/main!".to_string(),
    test: None,
    path: path.clone(),
    definition_revision: revision,
    fingerprint: node_fingerprint(&node),
  };
  let inactive_path = vec![fixture.main_tail, 0];
  let (inactive_node, inactive_revision) =
    read_cursor_target(&snapshot_file, "app.main/main!", None, &inactive_path).expect("inactive cursor target should exist");
  let inactive_state = CursorState {
    snapshot: snapshot_file.clone(),
    target: "app.main/main!".to_string(),
    test: None,
    path: inactive_path,
    definition_revision: inactive_revision,
    fingerprint: node_fingerprint(&inactive_node),
  };
  let document = CursorDocument {
    active_name: "agent-a".to_string(),
    active: state.clone(),
    inactive_cursors: BTreeMap::from([("agent-b".to_string(), inactive_state.clone())]),
    history: vec![state.clone()],
    stack: vec![state.clone()],
    anchor: Some(state.clone()),
    marks: BTreeMap::from([("main".to_string(), state.clone())]),
    last_query: Some(CursorLastQuery {
      command: "search".to_string(),
      pattern: "true".to_string(),
      filter: Some("app.main/main!".to_string()),
      test: None,
      exact: true,
      regex: false,
      max_depth: 0,
      start_path: None,
      entry: None,
      source: "all".to_string(),
      pattern_is_json: false,
      selected_index: 0,
      snapshot_revision: "md5:test".to_string(),
    }),
    clipboard: Some(CursorClipboard {
      mode: "copy".to_string(),
      source_target: state.target.clone(),
      source_path: path,
      fingerprint: node_fingerprint(&node),
      tree: node,
    }),
  };

  save_cursor_document(&snapshot_file, &document).expect("cursor document should save");
  let loaded = load_cursor_document(&snapshot_file).expect("cursor document should load");
  assert_eq!(loaded.active, state);
  assert_eq!(loaded.inactive_cursors.get("agent-b"), Some(&inactive_state));
  assert_eq!(loaded, document);
}

#[test]
fn oversized_cursor_clipboard_is_rejected_before_writing() {
  let fixture = TestCursorSnapshot::from_fixture();
  let snapshot_file = fixture.snapshot_string();
  let path = vec![fixture.main_tail, 1];
  let (node, revision) = read_cursor_target(&snapshot_file, "app.main/main!", None, &path).expect("fixture cursor target should exist");
  let state = CursorState {
    snapshot: snapshot_file,
    target: "app.main/main!".to_string(),
    test: None,
    path: path.clone(),
    definition_revision: revision,
    fingerprint: node_fingerprint(&node),
  };
  let document = CursorDocument {
    active_name: DEFAULT_CURSOR.to_string(),
    active: state.clone(),
    inactive_cursors: BTreeMap::new(),
    history: vec![],
    stack: vec![],
    anchor: None,
    marks: BTreeMap::new(),
    last_query: None,
    clipboard: Some(CursorClipboard {
      mode: "copy".to_string(),
      source_target: state.target,
      source_path: path,
      fingerprint: state.fingerprint,
      tree: Cirru::leaf(format!("|{}", "x".repeat(70 * 1024))),
    }),
  };

  let error = render_cursor_document(&document).expect_err("oversized clipboard should fail");
  assert!(error.contains("exceeding the 65536 byte limit"), "error: {error}");
  assert!(
    error.contains("calcit cursor clear") && error.contains("calcit cursor set"),
    "error: {error}"
  );
  assert!(
    error.contains("recover any pending tree") && error.contains("docs/run/upgrade.md"),
    "error: {error}"
  );
  assert!(!error.contains("oversized clipboard"), "error: {error}");
}

#[test]
fn legacy_v1_cursor_document_loads_with_empty_extensions() {
  let fixture = TestCursorSnapshot::from_fixture();
  let snapshot_file = fixture.snapshot_string();
  let path = vec![fixture.main_tail, 1];
  let (node, revision) = read_cursor_target(&snapshot_file, "app.main/main!", None, &path).expect("fixture cursor target should exist");
  let state = CursorState {
    snapshot: snapshot_file.clone(),
    target: "app.main/main!".to_string(),
    test: None,
    path,
    definition_revision: revision,
    fingerprint: node_fingerprint(&node),
  };
  let legacy = cirru_edn::format(
    &Edn::map_from_iter([
      (Edn::tag("schema-version"), Edn::from(1_u8)),
      (Edn::tag("active"), Edn::tag("main")),
      (
        Edn::tag("cursors"),
        Edn::map_from_iter([(Edn::tag("main"), cursor_state_to_edn(&state))]),
      ),
    ]),
    false,
  )
  .expect("legacy cursor should format");
  fs::write(legacy_cursor_file_path(&snapshot_file), legacy).expect("legacy cursor should write");

  let loaded = load_cursor_document(&snapshot_file).expect("legacy cursor should load");
  assert_eq!(loaded.active, state);
  assert!(loaded.history.is_empty());
  assert!(loaded.stack.is_empty());
  assert!(loaded.anchor.is_none());
  assert!(loaded.marks.is_empty());
  assert!(loaded.last_query.is_none());
  assert!(loaded.clipboard.is_none());
}

#[test]
fn focused_preview_preserves_definition_signature() {
  let fixture = TestCursorSnapshot::from_fixture();
  let snapshot_file = fixture.snapshot_string();
  let path = vec![fixture.main_tail, 1];
  let (node, revision) = read_cursor_target(&snapshot_file, "app.main/main!", None, &path).expect("fixture cursor target should exist");
  let state = CursorState {
    snapshot: snapshot_file.clone(),
    target: "app.main/main!".to_string(),
    test: None,
    path,
    definition_revision: revision,
    fingerprint: node_fingerprint(&node),
  };

  let preview = build_cursor_preview(&snapshot_file, &state, "focus").expect("focused preview should build");
  let Cirru::List(items) = preview else {
    panic!("definition preview should remain a list")
  };
  assert_eq!(items[0], Cirru::leaf("defn"));
  assert_eq!(items[1], Cirru::leaf("main!"));
  assert!(matches!(&items[2], Cirru::List(_)));
  let rendered = cirru_parser::format(&[Cirru::List(items)], false.into()).expect("focused preview should render");
  assert!(rendered.contains("CURSOR"));
  assert!(!rendered.contains("FOCUSED"));
}

#[test]
fn cursor_follows_moved_subtree_even_when_fingerprint_is_duplicated() {
  let fixture = TestCursorSnapshot::from_fixture();
  let snapshot_file = fixture.snapshot_string();
  let path = vec![fixture.main_tail, 1];
  let (node, revision) = read_cursor_target(&snapshot_file, "app.main/main!", None, &path).expect("fixture cursor target should exist");
  save_cursor_state(
    &snapshot_file,
    &CursorState {
      snapshot: snapshot_file.clone(),
      target: "app.main/main!".to_string(),
      test: None,
      path: path.clone(),
      definition_revision: revision,
      fingerprint: node_fingerprint(&node),
    },
  )
  .expect("cursor state should save");

  let mut snapshot = load_snapshot(&snapshot_file).expect("fixture snapshot should load");
  let entry = snapshot
    .files
    .get_mut("app.main")
    .and_then(|file| file.defs.get_mut("main!"))
    .expect("fixture main definition should exist");
  let duplicated = apply_operation_at_path(&entry.code, &[fixture.main_tail, 1], TreeOperation::InsertAfter, Some(&node))
    .expect("duplicate should insert");
  let after_move_insert = apply_operation_at_path(&duplicated, &[fixture.main_tail, 0], TreeOperation::InsertAfter, Some(&node))
    .expect("move destination should insert");
  entry.code = apply_operation_at_path(&after_move_insert, &[fixture.main_tail, 2], TreeOperation::Delete, None)
    .expect("old source should delete");
  save_snapshot(&snapshot, &snapshot_file).expect("mutated fixture should save");

  maintain_cursor_after_node_move(
    &snapshot_file,
    "app.main/main!",
    None,
    &[fixture.main_tail, 1],
    &[fixture.main_tail, 0],
    TreeOperation::InsertAfter,
    0,
  )
  .expect("cursor should follow the moved duplicate deterministically");
  assert_eq!(load_cursor_state(&snapshot_file).expect("moved cursor should load").path, path);
}

#[test]
fn cursor_navigation_supports_last_child_sibling_counts_and_multi_back() {
  let fixture = TestCursorSnapshot::from_fixture();
  let snapshot_file = fixture.snapshot_string();
  set_cursor_selection(&snapshot_file, "app.main/main!", vec![fixture.main_tail]).expect("cursor should select parent list");

  move_cursor_to_child(&snapshot_file, None, true).expect("cursor should enter the last child");
  assert_eq!(
    load_cursor_state(&snapshot_file).expect("last child cursor should load").path,
    vec![fixture.main_tail, 1]
  );

  restore_cursor(&snapshot_file, RestoreSource::History, 1).expect("cursor should return to parent");
  move_cursor_to_child(&snapshot_file, Some(0), false).expect("cursor should enter the first child");
  move_cursor_across_siblings(&snapshot_file, 1, true).expect("cursor should skip one sibling forward");
  assert_eq!(
    load_cursor_state(&snapshot_file).expect("next cursor should load").path,
    vec![fixture.main_tail, 1]
  );

  restore_cursor(&snapshot_file, RestoreSource::History, 2).expect("cursor should rewind two recorded locations");
  assert_eq!(
    load_cursor_state(&snapshot_file).expect("rewound cursor should load").path,
    vec![fixture.main_tail]
  );

  set_cursor_selection(&snapshot_file, "app.main/main!", vec![fixture.main_tail, 0]).expect("cursor should select first sibling");
  let error = move_cursor_across_siblings(&snapshot_file, 2, true).expect_err("out-of-range skip should fail");
  assert!(error.contains("only 1 next sibling"), "error: {error}");
  assert_eq!(
    load_cursor_state(&snapshot_file).expect("failed move should preserve cursor").path,
    vec![fixture.main_tail, 0]
  );
}

#[test]
fn cursor_native_swap_paredit_and_duplicate_keep_selection_attached() {
  let fixture = TestCursorSnapshot::from_fixture();
  let snapshot_file = fixture.snapshot_string();
  let mut snapshot = load_snapshot(&snapshot_file).expect("cursor paredit fixture should load");
  let entry = snapshot
    .files
    .get_mut("app.main")
    .and_then(|file| file.defs.get_mut("main!"))
    .expect("cursor paredit definition should exist");
  entry.code = Cirru::List(vec![
    Cirru::leaf("head"),
    Cirru::List(vec![Cirru::leaf("a"), Cirru::leaf("b")]),
    Cirru::leaf("tail"),
  ]);
  save_snapshot(&snapshot, &snapshot_file).expect("cursor paredit fixture should save");

  set_cursor_selection(&snapshot_file, "app.main/main!", vec![1, 0]).expect("cursor should select first list child");
  apply_at_cursor(
    &snapshot_file,
    &CursorApplyCommand {
      operation: "swap-next".to_string(),
      file: None,
      code: None,
      input_format: crate::cli_args::SyntaxInputFormat::Auto,
      depth: 2,
      at: None,
      verify: false,
    },
  )
  .expect("cursor-native swap should succeed");
  assert_eq!(
    load_cursor_state(&snapshot_file).expect("swapped cursor should load").path,
    vec![1, 1]
  );

  set_cursor_selection(&snapshot_file, "app.main/main!", vec![1]).expect("cursor should select list");
  slurp_next(&snapshot_file).expect("selected list should slurp its next sibling");
  assert_eq!(load_cursor_state(&snapshot_file).expect("slurped cursor should load").path, vec![1]);
  assert_eq!(
    read_cursor_target(&snapshot_file, "app.main/main!", None, &[1])
      .expect("slurped list should exist")
      .0,
    Cirru::List(vec![Cirru::leaf("b"), Cirru::leaf("a"), Cirru::leaf("tail")])
  );

  barf_last(&snapshot_file).expect("selected list should barf its last child");
  assert_eq!(load_cursor_state(&snapshot_file).expect("barfed cursor should load").path, vec![1]);
  slurp_prev(&snapshot_file).expect("selected list should slurp its previous sibling");
  assert_eq!(
    load_cursor_state(&snapshot_file).expect("backward-slurped cursor should load").path,
    vec![0]
  );
  assert_eq!(
    read_cursor_target(&snapshot_file, "app.main/main!", None, &[0])
      .expect("backward-slurped list should exist")
      .0,
    Cirru::List(vec![Cirru::leaf("head"), Cirru::leaf("b"), Cirru::leaf("a")])
  );

  barf_first(&snapshot_file).expect("selected list should barf its first child");
  assert_eq!(
    load_cursor_state(&snapshot_file).expect("first-barfed cursor should load").path,
    vec![1]
  );
  duplicate_cursor(&snapshot_file, "after").expect("cursor duplicate should succeed");
  assert_eq!(
    load_cursor_state(&snapshot_file).expect("duplicate cursor should load").path,
    vec![2]
  );
  assert_eq!(
    read_cursor_target(&snapshot_file, "app.main/main!", None, &[])
      .expect("duplicated definition should exist")
      .0,
    Cirru::List(vec![
      Cirru::leaf("head"),
      Cirru::List(vec![Cirru::leaf("b"), Cirru::leaf("a")]),
      Cirru::List(vec![Cirru::leaf("b"), Cirru::leaf("a")]),
      Cirru::leaf("tail"),
    ])
  );
}

#[test]
fn cursor_depth_first_navigation_crosses_list_boundaries_once_per_command() {
  let fixture = TestCursorSnapshot::from_fixture();
  let snapshot_file = fixture.snapshot_string();
  let mut snapshot = load_snapshot(&snapshot_file).expect("cursor traversal fixture should load");
  let entry = snapshot
    .files
    .get_mut("app.main")
    .and_then(|file| file.defs.get_mut("main!"))
    .expect("cursor traversal definition should exist");
  entry.code = Cirru::List(vec![
    Cirru::leaf("a"),
    Cirru::List(vec![Cirru::leaf("b"), Cirru::List(vec![Cirru::leaf("c")])]),
    Cirru::leaf("d"),
  ]);
  save_snapshot(&snapshot, &snapshot_file).expect("cursor traversal fixture should save");

  set_cursor_selection(&snapshot_file, "app.main/main!", vec![]).expect("cursor should select definition root");
  move_cursor_depth_first(&snapshot_file, 5, true).expect("cursor should cross into a nested list");
  assert_eq!(
    load_cursor_state(&snapshot_file).expect("forward cursor should load").path,
    vec![1, 1, 0]
  );

  move_cursor_depth_first(&snapshot_file, 3, false).expect("cursor should cross back out of a nested list");
  assert_eq!(
    load_cursor_state(&snapshot_file).expect("backward cursor should load").path,
    vec![1]
  );

  let error = move_cursor_depth_first(&snapshot_file, 10, true).expect_err("cursor should not move past definition end");
  assert!(error.contains("reached the definition end"), "error: {error}");
  assert_eq!(
    load_cursor_state(&snapshot_file)
      .expect("failed traversal should preserve cursor")
      .path,
    vec![1]
  );
}

#[test]
fn cursor_native_edits_reject_invalid_boundaries_without_changing_snapshot() {
  let fixture = TestCursorSnapshot::from_fixture();
  let snapshot_file = fixture.snapshot_string();
  let mut snapshot = load_snapshot(&snapshot_file).expect("cursor boundary fixture should load");
  let entry = snapshot
    .files
    .get_mut("app.main")
    .and_then(|file| file.defs.get_mut("main!"))
    .expect("cursor boundary definition should exist");
  entry.code = Cirru::List(vec![Cirru::leaf("a"), Cirru::List(vec![])]);
  save_snapshot(&snapshot, &snapshot_file).expect("cursor boundary fixture should save");
  let original = fs::read_to_string(&snapshot_file).expect("cursor boundary fixture should read");

  set_cursor_selection(&snapshot_file, "app.main/main!", vec![]).expect("cursor should select definition root");
  assert!(
    slurp_next(&snapshot_file)
      .expect_err("root cannot slurp")
      .contains("Definition root")
  );
  assert!(barf_last(&snapshot_file).expect_err("root cannot barf").contains("definition root"));
  assert!(
    barf_first(&snapshot_file)
      .expect_err("root cannot barf first")
      .contains("definition root")
  );
  assert!(
    duplicate_cursor(&snapshot_file, "after")
      .expect_err("root cannot duplicate")
      .contains("definition root")
  );
  assert!(
    duplicate_cursor(&snapshot_file, "sideways")
      .expect_err("invalid duplicate position should fail")
      .contains("Use before or after")
  );

  set_cursor_selection(&snapshot_file, "app.main/main!", vec![0]).expect("cursor should select leaf");
  assert!(
    slurp_next(&snapshot_file)
      .expect_err("leaf cannot slurp")
      .contains("requires the selected node to be a list")
  );
  assert!(
    slurp_prev(&snapshot_file)
      .expect_err("first sibling cannot slurp previous")
      .contains("requires the selected node to be a list")
  );
  let error = apply_at_cursor(
    &snapshot_file,
    &CursorApplyCommand {
      operation: "swap-next".to_string(),
      file: None,
      code: Some("quote ignored".to_string()),
      input_format: crate::cli_args::SyntaxInputFormat::Auto,
      depth: 2,
      at: None,
      verify: false,
    },
  )
  .expect_err("code should be rejected for a code-free operation");
  assert!(
    error.contains("does not accept --file, --code, or --input-format"),
    "error: {error}"
  );

  set_cursor_selection(&snapshot_file, "app.main/main!", vec![1]).expect("cursor should select empty list");
  assert!(
    slurp_next(&snapshot_file)
      .expect_err("last sibling cannot slurp")
      .contains("no next sibling")
  );
  assert!(barf_last(&snapshot_file).expect_err("empty list cannot barf").contains("no child"));
  assert!(
    barf_first(&snapshot_file)
      .expect_err("empty list cannot barf first")
      .contains("no child")
  );
  assert_eq!(
    fs::read_to_string(&snapshot_file).expect("cursor boundary fixture should reread"),
    original
  );
}

#[test]
fn search_expr_test_cursor_and_cursor_apply_replace_mutate_test_ast_only() {
  use crate::cli_args::{CursorCommand, CursorSetCommand, CursorSubcommand, QueryCommand, QuerySearchExprCommand, QuerySubcommand};

  let fixture = TestCursorSnapshot::from_fixture();
  let snapshot_file = fixture.snapshot_string();
  let mut snapshot = load_snapshot(&snapshot_file).expect("load fixture");
  let entry = snapshot
    .files
    .get_mut("app.main")
    .and_then(|file| file.defs.get_mut("main!"))
    .expect("app.main/main!");
  entry.tests.push(calcit_core::snapshot::TestEntry {
    name: "basic".to_string(),
    code: Cirru::List(vec![
      Cirru::leaf("assert="),
      Cirru::List(vec![Cirru::leaf("+"), Cirru::leaf("1"), Cirru::leaf("2")]),
      Cirru::leaf("3"),
    ]),
    tags: Default::default(),
    expect_trap: None,
  });
  let original_main_code = entry.code.clone();
  save_snapshot(&snapshot, &snapshot_file).expect("save fixture with test");

  // Select test expression via `query search-expr --test basic --set-cursor 0`.
  crate::cli_handlers::query::handle_query_command(
    &QueryCommand {
      subcommand: QuerySubcommand::SearchExpr(QuerySearchExprCommand {
        pattern: "+ 1 2".to_string(),
        filter: Some("app.main/main!".to_string()),
        ns: None,
        test: Some("basic".to_string()),
        exact: true,
        max_depth: 0,
        start_path: None,
        json: false,
        entry: None,
        detail_offset: 0,
        summary_only: true,
        format: "human".to_string(),
        set_cursor: Some(0),
      }),
    },
    &snapshot_file,
    None,
  )
  .expect("query search-expr --test basic --set-cursor 0 should set cursor");

  let selected = load_cursor_state(&snapshot_file).expect("cursor state should load");
  assert_eq!(selected.target, "app.main/main!");
  assert_eq!(selected.test.as_deref(), Some("basic"));
  assert_eq!(selected.path, vec![1]);

  // Apply replacement at cursor: mutates test AST while leaving main code untouched.
  super::handle_cursor_command(
    &CursorCommand {
      subcommand: CursorSubcommand::Apply(CursorApplyCommand {
        operation: "replace".to_string(),
        file: None,
        code: Some("quote $ + 2 1".to_string()),
        input_format: crate::cli_args::SyntaxInputFormat::Cirru,
        depth: 2,
        at: None,
        verify: false,
      }),
    },
    &snapshot_file,
  )
  .expect("cursor apply replace on test should succeed");

  let reloaded = load_snapshot(&snapshot_file).expect("reload snapshot");
  let reloaded_entry = &reloaded.files["app.main"].defs["main!"];
  assert_eq!(reloaded_entry.code, original_main_code, "main code must remain untouched");
  assert_eq!(
    reloaded_entry.tests[0].code,
    Cirru::List(vec![
      Cirru::leaf("assert="),
      Cirru::List(vec![Cirru::leaf("+"), Cirru::leaf("2"), Cirru::leaf("1")]),
      Cirru::leaf("3"),
    ])
  );

  // Also verify `cursor set --path test:basic@2` round-trips cleanly.
  super::handle_cursor_command(
    &CursorCommand {
      subcommand: CursorSubcommand::Set(CursorSetCommand {
        target: "app.main/main!".to_string(),
        test: None,
        path: "test:basic@2".to_string(),
      }),
    },
    &snapshot_file,
  )
  .expect("cursor set --path test:basic@2 should succeed");
  let reset_state = load_cursor_state(&snapshot_file).expect("reload cursor state");
  assert_eq!(reset_state.test.as_deref(), Some("basic"));
  assert_eq!(reset_state.path, vec![2]);
}
