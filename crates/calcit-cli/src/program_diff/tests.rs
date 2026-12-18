use super::cirru_diff::{SeqEdit, align_sequence, cirru_similarity, render_cirru_diff, render_text};
use super::edit_advice::count_cirru_nodes;
use super::evidence::{collect_semantic_evidence, compare_schema};
use super::snapshot_diff::{build_entry_tree, diff_cirru, diff_code_entry, diff_entries, diff_entry, diff_schema, diff_snapshot};
use super::{CirruEditStrategy, DiffNode, DiffStatus, analyze_cirru_edit_advice, collect_stats, parse_snapshot};
use calcit_core::calcit::DYNAMIC_TYPE;
use calcit_core::snapshot::{CodeEntry, SnapshotEntry, SnapshotRunMode, TestEntry};
use cirru_edn::{Edn, EdnTag};
use cirru_parser::Cirru;
use std::collections::{HashMap, HashSet};

fn leaf(text: &str) -> Cirru {
  Cirru::Leaf(text.into())
}

fn list(items: Vec<Cirru>) -> Cirru {
  Cirru::List(items)
}

fn flat_list_with_node_count(node_count: usize, last: &str) -> Cirru {
  assert!(node_count >= 4, "fixture needs room for a head, name, and tail");
  let mut items = vec![leaf("defn"), leaf("demo")];
  while items.len() + 2 < node_count {
    items.push(leaf(&format!("arg-{}", items.len())));
  }
  items.push(leaf(last));
  let tree = list(items);
  assert_eq!(count_cirru_nodes(&tree), node_count);
  tree
}

fn large_list(last: &str) -> Cirru {
  flat_list_with_node_count(32, last)
}

fn entry_with_type_slots(slots: &[(&str, &str)]) -> SnapshotEntry {
  SnapshotEntry {
    mode: SnapshotRunMode::Native,
    init_fn: "app.main/main!".to_owned(),
    reload_fn: "app.main/reload!".to_owned(),
    description: String::new(),
    modules: vec![],
    type_slots: slots
      .iter()
      .map(|(slot, type_path)| ((*slot).to_owned(), (*type_path).to_owned()))
      .collect(),
    feature_policy: HashMap::new(),
    target: None,
  }
}

fn child<'a>(node: &'a DiffNode, label: &str) -> &'a DiffNode {
  node
    .children
    .iter()
    .find(|child| child.label == label)
    .unwrap_or_else(|| panic!("missing `{label}` in diff node `{}`", node.label))
}

#[test]
fn semantic_evidence_recognizes_canonical_format_only_changes() {
  let snapshot = parse_snapshot(
    include_str!("../../../../tests/fixtures/ffi-boundary-evidence.cirru"),
    "fixture",
    "calcit.cirru",
  )
  .expect("fixture should parse");
  let root = diff_snapshot(&snapshot, &snapshot);
  let stats = collect_stats(&root);
  let evidence =
    collect_semantic_evidence(&snapshot, &snapshot, "old layout", "new layout", &root, &stats).expect("evidence should collect");

  assert_eq!(evidence.classification, "canonical-format-only");
  assert!(!evidence.semantic_review_required);
  assert!(evidence.changes.is_empty());
}

#[test]
fn semantic_evidence_classifies_entry_schema_and_expression_changes() {
  let old = parse_snapshot(
    include_str!("../../../../tests/fixtures/ffi-boundary-evidence.cirru"),
    "fixture",
    "calcit.cirru",
  )
  .expect("fixture should parse");
  let mut new = old.clone();
  new.entries.get_mut("default").expect("default entry should exist").description = "Changed entry".to_owned();
  let definition = new
    .files
    .get_mut("ffi-evidence.main")
    .expect("namespace should exist")
    .defs
    .get_mut("main!")
    .expect("definition should exist");
  definition.schema = DYNAMIC_TYPE.clone();
  definition.code = leaf("changed-expression");

  let root = diff_snapshot(&old, &new);
  let stats = collect_stats(&root);
  let evidence = collect_semantic_evidence(&old, &new, "old", "new", &root, &stats).expect("evidence should collect");

  assert_eq!(evidence.classification, "semantic-change");
  assert!(evidence.semantic_review_required);
  assert_eq!(
    evidence.categories,
    vec!["entry-config", "executable-expression", "schema-signature"]
  );
  assert!(
    evidence
      .changes
      .iter()
      .any(|change| change.definition.as_deref() == Some("ffi-evidence.main/main!") && change.category == "schema-signature")
  );
}

#[test]
fn schema_changes_are_displayed_in_source_spelling() {
  let node = diff_schema("schema", &schema("Fn String (-> String)"), &schema("Fn Number (-> String)"));
  assert_eq!(node.status, DiffStatus::Modified);
  assert_eq!(
    node.detail.as_deref(),
    Some(r#""Fn String (-> String)" -> "Fn Number (-> String)""#)
  );

  let same = diff_schema("schema", &schema("Fn String (-> String)"), &schema("Fn String (-> String)"));
  assert_eq!(same.status, DiffStatus::Unchanged);
  assert_eq!(same.detail.as_deref(), Some(r#""Fn String (-> String)""#));
}

fn schema(text: &str) -> std::sync::Arc<calcit_core::calcit::CalcitTypeAnnotation> {
  let form = if text.contains(' ') {
    cirru_parser::parse(text)
      .expect("schema should parse")
      .into_iter()
      .next()
      .expect("one schema form")
  } else {
    leaf(text)
  };
  calcit_core::snapshot::parse_schema_annotation_for_write(&form).expect("schema should be valid")
}

#[test]
fn persisted_schema_changes_are_not_hidden_by_diagnostic_display() {
  use calcit_core::calcit::CalcitTypeAnnotation;
  use std::sync::Arc;

  let fixture = parse_snapshot(
    include_str!("../../../../tests/fixtures/ffi-boundary-evidence.cirru"),
    "fixture",
    "calcit.cirru",
  )
  .expect("fixture should parse");
  let mut number = Arc::new(CalcitTypeAnnotation::Number);
  let mut string = Arc::new(CalcitTypeAnnotation::String);
  for _ in 0..48 {
    number = Arc::new(CalcitTypeAnnotation::List(number));
    string = Arc::new(CalcitTypeAnnotation::List(string));
  }
  for (old_schema, new_schema, expect_display_collision) in [
    (schema("'Struct"), schema("'StructDef"), false),
    (schema("'Trait"), schema("'StructDef"), false),
    (schema("'StructDef"), schema("'EnumDef"), false),
    (
      schema(":: 'Fn $ {} (:args $ []) (:return 'Unit)"),
      schema(":: 'Fn $ {} (:args $ []) (:return 'Unit) (:features $ #{} :js-ffi)"),
      true,
    ),
    (DYNAMIC_TYPE.clone(), schema("'Dynamic"), true),
    (number, string, true),
  ] {
    if expect_display_collision {
      assert_eq!(
        old_schema.to_string(),
        new_schema.to_string(),
        "fixture must exercise a lossy display collision"
      );
    } else {
      assert_ne!(
        old_schema.to_string(),
        new_schema.to_string(),
        "OpenTypeFamily variants should display distinctly"
      );
    }
    let mut old = fixture.clone();
    let mut new = fixture.clone();
    old
      .files
      .get_mut("ffi-evidence.main")
      .unwrap()
      .defs
      .get_mut("main!")
      .unwrap()
      .schema = old_schema;
    new
      .files
      .get_mut("ffi-evidence.main")
      .unwrap()
      .defs
      .get_mut("main!")
      .unwrap()
      .schema = new_schema;
    let root = diff_snapshot(&old, &new);
    let stats = collect_stats(&root);
    let evidence = collect_semantic_evidence(&old, &new, "old", "new", &root, &stats).expect("evidence should collect");
    assert_eq!(evidence.classification, "semantic-change");
    assert!(evidence.semantic_review_required);
    assert_eq!(evidence.categories, vec!["schema-signature"]);
    assert!(evidence.schema_widening.is_empty());
    assert_eq!(evidence.changes.len(), 1);
    let change = &evidence.changes[0];
    assert_eq!(change.definition.as_deref(), Some("ffi-evidence.main/main!"));
    assert_eq!(change.path, "files/ffi-evidence.main/defs/main!/schema");
    assert_eq!(change.schema_direction.as_deref(), Some("changed"));
    assert!(change.widened_slots.is_empty() && change.narrowed_slots.is_empty());
    assert_ne!(change.before_revision, change.after_revision);
    let definition_diff = diff_code_entry(
      "main!",
      old.files["ffi-evidence.main"].defs.get("main!"),
      new.files["ffi-evidence.main"].defs.get("main!"),
    );
    let schema_diff = child(&definition_diff, "schema");
    if schema_diff.status == DiffStatus::Modified {
      let detail = schema_diff.detail.as_deref().expect("changed schema must have review detail");
      let (before, after) = detail.split_once(" -> ").expect("changed schema must display both values");
      assert_ne!(before, after, "human review must expose the actual schema difference: {detail}");
      assert!(!detail.contains('\n'), "schema review detail must remain one line");
    }
  }
}

#[test]
fn persisted_schema_rendering_preserves_kinds_and_ignores_set_order() {
  let entry = |schema| CodeEntry {
    doc: String::new(),
    examples: vec![],
    tests: vec![],
    tags: HashSet::new(),
    code: leaf("nil"),
    schema,
    ffi: None,
  };
  let original = entry(schema("'Struct"));
  let updated = entry(schema("'StructDef"));
  let diff = diff_code_entry("demo", Some(&original), Some(&updated));
  let rendered = child(&diff, "schema").detail.as_deref().expect("changed schemas must be readable");
  assert!(rendered.contains("StructDef") && rendered.contains("Struct"), "{rendered}");
  let added = diff_code_entry("demo", None, Some(&updated));
  assert!(child(&added, "schema").detail.as_deref().unwrap().contains("StructDef"));

  let forward = entry(schema(
    ":: 'Fn $ {} (:args $ []) (:return 'Unit) (:features $ #{} :feature-a :feature-b)",
  ));
  let reverse = entry(schema(
    ":: 'Fn $ {} (:features $ #{} :feature-b :feature-a) (:return 'Unit) (:args $ [])",
  ));
  let unchanged = diff_code_entry("demo", Some(&forward), Some(&reverse));
  assert_eq!(child(&unchanged, "schema").status, DiffStatus::Unchanged);
  assert_eq!(unchanged.status, DiffStatus::Unchanged);
}

#[test]
fn schema_changes_report_widening_and_narrowing_per_slot() {
  let fn_schema = |arg: &str, ret: &str| schema(&format!("::  'Fn $ {{}} (:args $ [] {arg}) (:return {ret})"));
  for (old, new, direction, widened, narrowed) in [
    (
      fn_schema("'Number", "'Number"),
      fn_schema("'Number", "'Dynamic"),
      "widened",
      vec!["return"],
      vec![],
    ),
    (
      fn_schema("(:: 'List 'Number)", "'Number"),
      fn_schema("(:: 'List 'Dynamic)", "'Number"),
      "widened",
      vec!["args.0"],
      vec![],
    ),
    (
      fn_schema("(:: 'Map 'Tag 'Number)", "'Number"),
      fn_schema("'Map", "'Number"),
      "widened",
      vec!["args.0"],
      vec![],
    ),
    (
      fn_schema("'Number", "'Dynamic"),
      fn_schema("'Number", "'Number"),
      "narrowed",
      vec![],
      vec!["return"],
    ),
    (
      fn_schema("'Dynamic", "'Number"),
      fn_schema("'Number", "'Dynamic"),
      "mixed",
      vec!["return"],
      vec!["args.0"],
    ),
    (schema("'Number"), schema("'String"), "changed", vec![], vec![]),
  ] {
    let change = compare_schema(&old, &new);
    assert_eq!(change.direction(), direction, "{old} -> {new}");
    assert_eq!(change.widened, widened, "{old} -> {new}");
    assert_eq!(change.narrowed, narrowed, "{old} -> {new}");
  }
}

#[test]
fn semantic_evidence_lists_definitions_with_widened_schemas() {
  let old = parse_snapshot(
    include_str!("../../../../tests/fixtures/ffi-boundary-evidence.cirru"),
    "fixture",
    "calcit.cirru",
  )
  .expect("fixture should parse");
  let mut new = old.clone();
  let main = |snapshot: &mut calcit_core::snapshot::Snapshot| {
    snapshot
      .files
      .get_mut("ffi-evidence.main")
      .expect("namespace should exist")
      .defs
      .get_mut("main!")
      .expect("definition should exist")
      .schema = schema("::  'Fn $ {} (:args $ []) (:return 'Number)");
  };
  let mut old = old;
  main(&mut old);
  new
    .files
    .get_mut("ffi-evidence.main")
    .unwrap()
    .defs
    .get_mut("main!")
    .unwrap()
    .schema = schema("::  'Fn $ {} (:args $ []) (:return 'Dynamic)");

  let root = diff_snapshot(&old, &new);
  let stats = collect_stats(&root);
  let evidence = collect_semantic_evidence(&old, &new, "old", "new", &root, &stats).expect("evidence should collect");
  assert_eq!(evidence.schema_widening, vec!["ffi-evidence.main/main!"]);
  let change = evidence
    .changes
    .iter()
    .find(|change| change.category == "schema-signature")
    .expect("schema change");
  assert_eq!(change.schema_direction.as_deref(), Some("widened"));
  assert_eq!(change.widened_slots, vec!["return"]);
  assert!(change.semantic_review_required);

  // An unchanged schema with a changed body reports no direction.
  let mut body_only = old.clone();
  body_only
    .files
    .get_mut("ffi-evidence.main")
    .unwrap()
    .defs
    .get_mut("main!")
    .unwrap()
    .code = leaf("changed-expression");
  let root = diff_snapshot(&old, &body_only);
  let stats = collect_stats(&root);
  let evidence = collect_semantic_evidence(&old, &body_only, "old", "new", &root, &stats).expect("evidence should collect");
  assert!(evidence.schema_widening.is_empty());
  assert!(evidence.changes.iter().all(|change| change.schema_direction.is_none()));
}

#[test]
fn diffs_type_slots_in_default_entry() {
  let old = entry_with_type_slots(&[("dispatch-op", "app.schema/ClientOp"), ("removed-op", "app.schema/RemovedOp")]);
  let new = entry_with_type_slots(&[("dispatch-op", "app.schema/ServerOp"), ("added-op", "app.schema/AddedOp")]);

  let diff = diff_entry("default", Some(&old), Some(&new));
  assert_eq!(diff.status, DiffStatus::Modified);

  let type_slots = child(&diff, "type-slots");
  assert_eq!(type_slots.status, DiffStatus::Modified);
  assert_eq!(child(type_slots, ":added-op").status, DiffStatus::Added);
  assert_eq!(child(type_slots, ":dispatch-op").status, DiffStatus::Modified);
  assert_eq!(child(type_slots, ":removed-op").status, DiffStatus::Removed);
}

#[test]
fn diffs_entry_description() {
  let old = entry_with_type_slots(&[]);
  let mut new = old.clone();
  new.description = "Runs the HTTP server".to_owned();

  let diff = diff_entry("default", Some(&old), Some(&new));
  assert_eq!(child(&diff, "description").status, DiffStatus::Modified);
}

#[test]
fn diffs_type_slots_in_named_entries() {
  let old = HashMap::from([(
    "server".to_owned(),
    entry_with_type_slots(&[("dispatch-op", "app.schema/ClientOp")]),
  )]);
  let new = HashMap::from([(
    "server".to_owned(),
    entry_with_type_slots(&[("dispatch-op", "app.schema/ServerOp")]),
  )]);

  let diff = diff_entries("entries", &old, &new);
  assert_eq!(diff.status, DiffStatus::Modified);
  assert_eq!(child(&diff, "server").status, DiffStatus::Modified);
  assert_eq!(
    child(child(child(&diff, "server"), "type-slots"), ":dispatch-op").status,
    DiffStatus::Modified
  );
}

#[test]
fn includes_type_slots_when_an_entry_is_added() {
  let entry = entry_with_type_slots(&[("dispatch-op", "app.schema/ServerOp")]);
  let diff = build_entry_tree("server", &entry, DiffStatus::Added);

  let type_slots = child(&diff, "type-slots");
  assert_eq!(type_slots.status, DiffStatus::Added);
  assert_eq!(child(type_slots, ":dispatch-op").status, DiffStatus::Added);
}

#[test]
fn ffi_metadata_is_compared_structurally_not_by_display_order() {
  let keys: Vec<String> = (0..24).map(|index| format!("(:key-{index} |value-{index})")).collect();
  let forward = cirru_edn::parse(&format!("{{}} {}", keys.join(" "))).expect("forward ffi map");
  let backward =
    cirru_edn::parse(&format!("{{}} {}", keys.iter().rev().cloned().collect::<Vec<_>>().join(" "))).expect("reversed ffi map");
  assert_eq!(forward, backward, "fixture maps must be structurally equal");

  let entry = |ffi: Option<Edn>| CodeEntry {
    doc: String::new(),
    examples: vec![],
    tests: vec![],
    tags: HashSet::new(),
    code: leaf("nil"),
    schema: DYNAMIC_TYPE.clone(),
    ffi,
  };
  let unchanged = diff_code_entry("demo", Some(&entry(Some(forward.clone()))), Some(&entry(Some(backward))));
  assert_eq!(child(&unchanged, "ffi").status, DiffStatus::Unchanged);
  assert_eq!(unchanged.status, DiffStatus::Unchanged);

  let changed = cirru_edn::parse("{} (:key-0 |other)").expect("changed ffi map");
  let modified = diff_code_entry("demo", Some(&entry(Some(forward.clone()))), Some(&entry(Some(changed))));
  assert_eq!(child(&modified, "ffi").status, DiffStatus::Modified);
  let added = diff_code_entry("demo", Some(&entry(None)), Some(&entry(Some(forward))));
  assert_eq!(child(&added, "ffi").status, DiffStatus::Added);
}

#[test]
fn diffs_named_test_code_and_tags() {
  let old = CodeEntry {
    doc: String::new(),
    examples: vec![],
    tests: vec![TestEntry {
      name: "identity".to_owned(),
      code: leaf("true"),
      tags: HashSet::from([EdnTag::new("unit")]),
      expect_trap: None,
    }],
    tags: HashSet::new(),
    code: leaf("nil"),
    schema: DYNAMIC_TYPE.clone(),
    ffi: None,
  };
  let mut new = old.clone();
  new.tests[0].code = leaf("false");
  new.tests[0].tags.insert(EdnTag::new("fast"));

  let diff = diff_code_entry("demo", Some(&old), Some(&new));
  let test = child(child(&diff, "tests"), "identity");
  assert_eq!(test.status, DiffStatus::Modified);
  assert_eq!(child(test, "tags").status, DiffStatus::Modified);
  assert_eq!(child(test, "code").status, DiffStatus::Modified);
}

#[test]
fn aligns_insert_without_turning_everything_into_replace() {
  let old = vec![1, 2, 3];
  let new = vec![1, 4, 2, 3];
  let edits = align_sequence(&old, &new);
  assert_eq!(edits.len(), 4);
}

#[test]
fn preserves_prefix_and_suffix_in_long_lists() {
  let old = vec![1, 2, 3, 4, 5, 6, 7, 8];
  let new = vec![1, 2, 3, 40, 50, 6, 7, 8];
  let edits = align_sequence(&old, &new);
  let matched = edits.iter().filter(|edit| matches!(edit, SeqEdit::Match(_, _))).count();
  assert!(matched >= 6);
}

#[test]
fn renders_shared_expression_edges_as_context_after_major_rewrites() {
  colored::control::set_override(false);
  let cases = [
    (
      "do shared-prefix a b c d e shared-tail done",
      "do shared-prefix v w x y z extra shared-tail done",
      "    do\n      , shared-prefix\n",
      "      , shared-tail done",
    ),
    ("do a b c d e", "do v w x y z", "    do\n", ""),
    ("first a b c d e done", "second v w x y z extra done", "", "      , done"),
  ];

  for (before, after, prefix, suffix) in cases {
    let wrap = |source: &str| list(vec![leaf("outer"), list(source.split_whitespace().map(leaf).collect())]);
    let rendered = render_cirru_diff(&wrap(before), &wrap(after), "0", 0, true);
    assert!(
      !rendered.lines().any(|line| matches!(line.trim(), "OLD@0.1" | "NEW@0.1")),
      "{rendered}"
    );
    assert!(rendered.contains("OLD@0.1.") && rendered.contains("NEW@0.1."), "{rendered}");
    assert!(rendered.contains(prefix) && rendered.ends_with(suffix), "{rendered}");
  }
}

#[test]
fn still_renders_unrelated_expressions_as_whole_changes() {
  colored::control::set_override(false);
  let old = list("do a b c d".split_whitespace().map(leaf).collect());
  let new = list("let v w x y".split_whitespace().map(leaf).collect());
  let rendered = render_cirru_diff(&old, &new, "0", 0, true);
  assert!(rendered.starts_with("OLD@0\n"), "{rendered}");
  assert!(rendered.contains("\nNEW@0\n"), "{rendered}");
}

#[test]
fn keeps_structurally_similar_lists_out_of_whole_change_mode() {
  let old = list(vec![
    leaf("{}"),
    list(vec![leaf(":title"), leaf("\"A")]),
    list(vec![leaf(":url"), leaf("\"/a")]),
  ]);
  let new = list(vec![
    leaf("{}"),
    list(vec![leaf(":title"), leaf("|A")]),
    list(vec![leaf(":url"), leaf("|/a")]),
  ]);
  assert!(cirru_similarity(&old, &new) > 0.45);
}

#[test]
fn diffs_leaf_change() {
  colored::control::set_override(false);
  let diff = diff_cirru("code", Some(&leaf("a")), Some(&leaf("b")), "0");
  assert_eq!(diff.status, DiffStatus::Modified);
  assert!(diff.body.is_some());
}

#[test]
fn diffs_list_change_recursively() {
  colored::control::set_override(false);
  let old = list(vec![leaf("defn"), leaf("foo"), leaf("x")]);
  let new = list(vec![leaf("defn"), leaf("foo"), leaf("y")]);
  let diff = diff_cirru("code", Some(&old), Some(&new), "0");
  assert_eq!(diff.status, DiffStatus::Modified);
  assert!(diff.body.is_some());
}

#[test]
fn classifies_additive_similar_edits_as_insert_strategy() {
  let old = large_list("x");
  let mut new_items = match old.clone() {
    Cirru::List(items) => items,
    Cirru::Leaf(_) => unreachable!("large_list always returns a list"),
  };
  new_items.push(leaf("y"));
  let new = list(new_items);
  let advice = analyze_cirru_edit_advice(&old, &new).expect("expected advice for similar edit");
  assert_eq!(advice.strategy, CirruEditStrategy::Insert);
}

#[test]
fn classifies_leaf_updates_as_replace_strategy() {
  let old = large_list("x");
  let new = large_list("y");
  let advice = analyze_cirru_edit_advice(&old, &new).expect("expected advice for similar edit");
  assert_eq!(advice.strategy, CirruEditStrategy::Replace);
}

#[test]
fn reports_identical_trees() {
  let old = large_list("x");
  let advice = analyze_cirru_edit_advice(&old, &old).expect("expected advice for identical trees");
  assert_eq!(advice.strategy, CirruEditStrategy::Identical);
}

#[test]
fn omits_advice_for_small_trees() {
  let old = list(vec![leaf("defn"), leaf("demo"), leaf("x")]);
  let new = list(vec![leaf("defn"), leaf("demo"), leaf("y")]);

  assert!(analyze_cirru_edit_advice(&old, &new).is_none());
  assert!(analyze_cirru_edit_advice(&old, &old).is_none());
}

#[test]
fn respects_edit_advice_node_threshold_boundaries() {
  let below_old = flat_list_with_node_count(31, "x");
  let below_new = flat_list_with_node_count(31, "y");
  assert!(analyze_cirru_edit_advice(&below_old, &below_new).is_none());

  let at_old = flat_list_with_node_count(32, "x");
  let at_new = flat_list_with_node_count(32, "y");
  let replacement = analyze_cirru_edit_advice(&at_old, &at_new).expect("32-node trees should receive advice");
  assert_eq!(replacement.strategy, CirruEditStrategy::Replace);

  let insertion = analyze_cirru_edit_advice(&below_old, &at_old).expect("new tree at threshold should receive advice");
  assert_eq!(insertion.strategy, CirruEditStrategy::Insert);

  let deletion = analyze_cirru_edit_advice(&at_old, &below_old).expect("old tree at threshold should receive advice");
  assert_eq!(deletion.strategy, CirruEditStrategy::Delete);
}

#[test]
fn classifies_large_mixed_add_remove_as_rewrite_strategy() {
  let old = list(vec![
    leaf("defn"),
    leaf("main!"),
    list(vec![]),
    list(vec![leaf("println"), leaf("|a")]),
    list(vec![leaf("println"), leaf("|b")]),
    list(vec![leaf("println"), leaf("|c")]),
    list(vec![leaf("println"), leaf("|d")]),
    list(vec![leaf("println"), leaf("|e")]),
    list(vec![leaf("println"), leaf("|f")]),
    list(vec![leaf("println"), leaf("|g")]),
    list(vec![leaf("println"), leaf("|h")]),
    list(vec![leaf("println"), leaf("|i")]),
    list(vec![leaf("do"), leaf("true")]),
  ]);
  let new = list(vec![
    leaf("defn"),
    leaf("main!"),
    list(vec![]),
    list(vec![leaf("println"), leaf("|a")]),
    list(vec![leaf("println"), leaf("|extra-1")]),
    list(vec![leaf("println"), leaf("|extra-2")]),
    list(vec![leaf("println"), leaf("|extra-3")]),
    list(vec![leaf("println"), leaf("|extra-4")]),
    list(vec![leaf("println"), leaf("|extra-5")]),
    list(vec![leaf("println"), leaf("|extra-6")]),
    list(vec![leaf("println"), leaf("|g")]),
    list(vec![leaf("println"), leaf("|h")]),
    list(vec![leaf("println"), leaf("|i")]),
    list(vec![leaf("do"), leaf("true")]),
  ]);
  let advice = analyze_cirru_edit_advice(&old, &new).expect("expected advice for mixed structural edit");
  assert_eq!(advice.strategy, CirruEditStrategy::Rewrite);
}

#[test]
fn truncates_rendered_text() {
  colored::control::set_override(false);
  let rendered = render_text(&"x".repeat(100));
  assert!(rendered.contains("..."));
}

#[test]
fn omits_comma_for_expression_head_leaf_in_list_diff() {
  colored::control::set_override(false);
  let old = list(vec![
    leaf("def"),
    leaf("entries"),
    list(vec![leaf("{}"), leaf(":sites"), leaf("nil")]),
  ]);
  let new = list(vec![
    leaf("def"),
    leaf("entries"),
    list(vec![leaf("{}"), leaf(":sites"), leaf("[]")]),
  ]);
  let rendered = render_cirru_diff(&old, &new, "0", 0, true);
  assert!(rendered.contains("  def\n    , entries\n"), "unexpected render:\n{rendered}");
  assert!(rendered.contains("    {}\n      , :sites\n"), "unexpected render:\n{rendered}");
  assert!(rendered.contains("NEW@0.2.2\n        , []"), "unexpected render:\n{rendered}");
}

#[test]
fn keeps_comma_for_non_head_leaf_change() {
  colored::control::set_override(false);
  let old = list(vec![leaf("def"), leaf("a")]);
  let new = list(vec![leaf("def"), leaf("b")]);
  let rendered = render_cirru_diff(&old, &new, "0", 0, true);
  assert!(rendered.contains("OLD@0.1\n      , a"), "unexpected render:\n{rendered}");
  assert!(rendered.contains("NEW@0.1\n      , b"), "unexpected render:\n{rendered}");
  assert!(rendered.starts_with("  def\n"), "unexpected render:\n{rendered}");
}

#[test]
fn merges_consecutive_comma_siblings_into_one_line() {
  colored::control::set_override(false);
  let node = list(vec![
    leaf("str-spaced"),
    leaf("css/global"),
    leaf("css/fullscreen"),
    leaf("css/column"),
  ]);
  let rendered = render_cirru_diff(&node, &node, "0", 0, true);
  assert!(
    rendered.contains("  str-spaced\n    , css/global css/fullscreen css/column"),
    "unexpected render:\n{rendered}"
  );
}

#[test]
fn uses_cirru_leaf_quoting_rules() {
  assert_eq!(cirru_parser::generate_leaf("defn"), "defn");
  assert_eq!(cirru_parser::generate_leaf("hello world"), "\"hello world\"");
  assert_eq!(cirru_parser::generate_leaf("line\nbreak"), "\"line\\nbreak\"");
}
