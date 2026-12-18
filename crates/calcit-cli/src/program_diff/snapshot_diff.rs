use super::cirru_diff::{
  SeqEdit, align_sequence, format_cirru_preview, render_change_block, render_cirru_diff, render_cirru_leaf_value, render_text,
};
use super::{DiffNode, DiffStatus};
use calcit_core::calcit::CalcitTypeAnnotation;
use calcit_core::snapshot::{CodeEntry, FileInSnapShot, NsEntry, Snapshot, SnapshotEntry, VerificationConfig};
use cirru_edn::Edn;
use cirru_parser::Cirru;
use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

pub(super) fn diff_snapshot(old: &Snapshot, new: &Snapshot) -> DiffNode {
  let Snapshot {
    package: old_package,
    about: old_about,
    version: old_version,
    entries: old_entries,
    verification: old_verification,
    files: old_files,
    ..
  } = old;
  let Snapshot {
    package: new_package,
    about: new_about,
    version: new_version,
    entries: new_entries,
    verification: new_verification,
    files: new_files,
    ..
  } = new;

  let children = vec![
    diff_string("package", Some(old_package.as_str()), Some(new_package.as_str())),
    diff_optional_string("about", old_about.as_deref(), new_about.as_deref()),
    diff_string("version", Some(old_version.as_str()), Some(new_version.as_str())),
    diff_entries("entries", old_entries, new_entries),
    diff_verification("verification", old_verification, new_verification),
    diff_files("files", old_files, new_files),
  ];

  DiffNode::new("program", aggregate_status(&children)).with_children(children)
}

fn diff_verification(label: &str, old: &VerificationConfig, new: &VerificationConfig) -> DiffNode {
  let profile_strings = |config: &VerificationConfig| {
    config
      .profiles
      .iter()
      .map(|(name, profile)| {
        let checks = profile.checks.iter().map(|check| check.as_str()).collect::<Vec<_>>().join(",");
        (
          name.clone(),
          format!(
            "entries=[{}];checks=[{}];on-failure={}",
            profile.entries.join(","),
            checks,
            profile.on_failure.as_str()
          ),
        )
      })
      .collect::<HashMap<_, _>>()
  };
  let old_profiles = profile_strings(old);
  let new_profiles = profile_strings(new);
  let old_schema_version = old.schema_version.to_string();
  let new_schema_version = new.schema_version.to_string();
  let children = vec![
    diff_string("schema-version", Some(&old_schema_version), Some(&new_schema_version)),
    diff_string_map("host-requirements", &old.host_requirements, &new.host_requirements),
    diff_string_list("external-gates", &old.external_gates, &new.external_gates),
    diff_string_map("profiles", &old_profiles, &new_profiles),
  ];
  DiffNode::new(label, aggregate_status(&children)).with_children(children)
}

pub(super) fn diff_entry(label: &str, old: Option<&SnapshotEntry>, new: Option<&SnapshotEntry>) -> DiffNode {
  match (old, new) {
    (Some(old), Some(new)) => {
      let SnapshotEntry {
        mode: old_mode,
        init_fn: old_init_fn,
        reload_fn: old_reload_fn,
        description: old_description,
        modules: old_modules,
        type_slots: old_type_slots,
        feature_policy: old_feature_policy,
        target: old_target,
      } = old;
      let SnapshotEntry {
        mode: new_mode,
        init_fn: new_init_fn,
        reload_fn: new_reload_fn,
        description: new_description,
        modules: new_modules,
        type_slots: new_type_slots,
        feature_policy: new_feature_policy,
        target: new_target,
      } = new;

      let old_feature_policy = feature_policy_strings(old_feature_policy);
      let new_feature_policy = feature_policy_strings(new_feature_policy);

      let children = vec![
        diff_string("mode", Some(old_mode.as_str()), Some(new_mode.as_str())),
        diff_string("init-fn", Some(old_init_fn.as_str()), Some(new_init_fn.as_str())),
        diff_string("reload-fn", Some(old_reload_fn.as_str()), Some(new_reload_fn.as_str())),
        diff_string("description", Some(old_description.as_str()), Some(new_description.as_str())),
        diff_string_list("modules", old_modules, new_modules),
        diff_string_map("type-slots", old_type_slots, new_type_slots),
        diff_string_map("feature-policy", &old_feature_policy, &new_feature_policy),
        diff_string(
          "target",
          old_target.map(|value| value.as_str()),
          new_target.map(|value| value.as_str()),
        ),
      ];
      DiffNode::new(label, aggregate_status(&children)).with_children(children)
    }
    (None, Some(value)) => build_entry_tree(label, value, DiffStatus::Added),
    (Some(value), None) => build_entry_tree(label, value, DiffStatus::Removed),
    (None, None) => DiffNode::new(label, DiffStatus::Unchanged),
  }
}

pub(super) fn diff_entries(label: &str, old: &HashMap<String, SnapshotEntry>, new: &HashMap<String, SnapshotEntry>) -> DiffNode {
  let mut keys = BTreeSet::new();
  keys.extend(old.keys().cloned());
  keys.extend(new.keys().cloned());

  let children = keys
    .into_iter()
    .map(|key| diff_entry(&key, old.get(&key), new.get(&key)))
    .collect::<Vec<_>>();

  DiffNode::new(label, aggregate_status(&children)).with_children(children)
}

fn diff_files(label: &str, old: &HashMap<String, FileInSnapShot>, new: &HashMap<String, FileInSnapShot>) -> DiffNode {
  let mut keys = BTreeSet::new();
  keys.extend(old.keys().cloned());
  keys.extend(new.keys().cloned());

  let children = keys
    .into_iter()
    .map(|key| diff_file(&key, old.get(&key), new.get(&key)))
    .collect::<Vec<_>>();

  DiffNode::new(label, aggregate_status(&children)).with_children(children)
}

fn diff_file(label: &str, old: Option<&FileInSnapShot>, new: Option<&FileInSnapShot>) -> DiffNode {
  match (old, new) {
    (Some(old), Some(new)) => {
      let children = vec![
        diff_ns_entry("ns", Some(&old.ns), Some(&new.ns)),
        diff_defs("defs", &old.defs, &new.defs),
      ];
      DiffNode::new(label, aggregate_status(&children)).with_children(children)
    }
    (None, Some(value)) => build_file_tree(label, value, DiffStatus::Added),
    (Some(value), None) => build_file_tree(label, value, DiffStatus::Removed),
    (None, None) => DiffNode::new(label, DiffStatus::Unchanged),
  }
}

fn diff_ns_entry(label: &str, old: Option<&NsEntry>, new: Option<&NsEntry>) -> DiffNode {
  match (old, new) {
    (Some(old), Some(new)) => {
      let children = vec![
        diff_string("doc", Some(old.doc.as_str()), Some(new.doc.as_str())),
        diff_cirru("code", Some(&old.code), Some(&new.code), "0"),
      ];
      DiffNode::new(label, aggregate_status(&children)).with_children(children)
    }
    (None, Some(value)) => build_ns_tree(label, value, DiffStatus::Added),
    (Some(value), None) => build_ns_tree(label, value, DiffStatus::Removed),
    (None, None) => DiffNode::new(label, DiffStatus::Unchanged),
  }
}

fn diff_defs(label: &str, old: &HashMap<String, CodeEntry>, new: &HashMap<String, CodeEntry>) -> DiffNode {
  let mut keys = BTreeSet::new();
  keys.extend(old.keys().cloned());
  keys.extend(new.keys().cloned());

  let children = keys
    .into_iter()
    .map(|key| diff_code_entry(&key, old.get(&key), new.get(&key)))
    .collect::<Vec<_>>();

  DiffNode::new(label, aggregate_status(&children)).with_children(children)
}

pub(crate) fn diff_code_entry(label: &str, old: Option<&CodeEntry>, new: Option<&CodeEntry>) -> DiffNode {
  match (old, new) {
    (Some(old), Some(new)) => {
      let children = vec![
        diff_string("doc", Some(old.doc.as_str()), Some(new.doc.as_str())),
        diff_schema("schema", &old.schema, &new.schema),
        diff_tag_set("tags", &old.tags, &new.tags),
        diff_optional_edn("ffi", old.ffi.as_ref(), new.ffi.as_ref()),
        diff_cirru_list("examples", &old.examples, &new.examples),
        diff_tests("tests", &old.tests, &new.tests),
        diff_cirru("code", Some(&old.code), Some(&new.code), "0"),
      ];
      DiffNode::new(label, aggregate_status(&children)).with_children(children)
    }
    (None, Some(value)) => build_code_entry_tree(label, value, DiffStatus::Added),
    (Some(value), None) => build_code_entry_tree(label, value, DiffStatus::Removed),
    (None, None) => DiffNode::new(label, DiffStatus::Unchanged),
  }
}

/// Match Snapshot schema serialization, including omission versus explicit Dynamic.
fn persisted_schema(schema: &Arc<CalcitTypeAnnotation>) -> Option<Edn> {
  (!calcit_core::snapshot::schema_annotation_is_missing(schema))
    .then(|| calcit_core::snapshot::schema_annotation_to_edn(schema.as_ref()))
}

/// Source spelling of a schema for review output: the compact payload that
/// Snapshot files write after `quote $` (e.g. `Fn String (-> String)`), or the
/// canonical EDN when no compact spelling round-trips.
fn schema_display(schema: &Arc<CalcitTypeAnnotation>) -> Option<String> {
  if calcit_core::snapshot::schema_annotation_is_missing(schema) {
    return None;
  }
  Some(match calcit_core::snapshot::schema_annotation_to_storage_edn(schema.as_ref()) {
    Edn::Quote(compact) => calcit_core::snapshot::render_cirru_inline(&compact),
    other => other.to_string(),
  })
}

/// Compare schemas by their persisted EDN; display them in source spelling.
pub(super) fn diff_schema(label: &str, old: &Arc<CalcitTypeAnnotation>, new: &Arc<CalcitTypeAnnotation>) -> DiffNode {
  let status = match (persisted_schema(old), persisted_schema(new)) {
    (Some(a), Some(b)) if a == b => DiffStatus::Unchanged,
    (Some(_), Some(_)) => DiffStatus::Modified,
    (None, Some(_)) => DiffStatus::Added,
    (Some(_), None) => DiffStatus::Removed,
    (None, None) => return DiffNode::new(label, DiffStatus::Unchanged),
  };
  let (old_text, new_text) = (schema_display(old), schema_display(new));
  let node = DiffNode::new(label, status);
  match status {
    DiffStatus::Modified => node.with_detail(format!(
      "{:?} -> {:?}",
      old_text.unwrap_or_default().replace('\n', "⏎"),
      new_text.unwrap_or_default().replace('\n', "⏎")
    )),
    DiffStatus::Removed => node.with_detail(render_text(&old_text.unwrap_or_default())),
    _ => node.with_detail(render_text(&new_text.unwrap_or_default())),
  }
}

/// Compare persisted metadata structurally; display text is only for review.
fn diff_optional_edn(label: &str, old: Option<&Edn>, new: Option<&Edn>) -> DiffNode {
  match (old, new) {
    (Some(old), Some(new)) if old == new => DiffNode::new(label, DiffStatus::Unchanged).with_detail(render_text(&old.to_string())),
    (Some(old), Some(new)) => DiffNode::new(label, DiffStatus::Modified).with_detail(format!(
      "{:?} -> {:?}",
      old.to_string().replace('\n', "⏎"),
      new.to_string().replace('\n', "⏎")
    )),
    (None, Some(new)) => DiffNode::new(label, DiffStatus::Added).with_detail(render_text(&new.to_string())),
    (Some(old), None) => DiffNode::new(label, DiffStatus::Removed).with_detail(render_text(&old.to_string())),
    (None, None) => DiffNode::new(label, DiffStatus::Unchanged),
  }
}

fn diff_tests(label: &str, old: &[calcit_core::snapshot::TestEntry], new: &[calcit_core::snapshot::TestEntry]) -> DiffNode {
  let mut names = BTreeSet::new();
  names.extend(old.iter().map(|test| test.name.as_str()));
  names.extend(new.iter().map(|test| test.name.as_str()));
  let children = names
    .into_iter()
    .map(|name| {
      let old_test = old.iter().find(|test| test.name == name);
      let new_test = new.iter().find(|test| test.name == name);
      match (old_test, new_test) {
        (Some(old_test), Some(new_test)) => {
          let mut children = vec![
            diff_tag_set("tags", &old_test.tags, &new_test.tags),
            diff_cirru("code", Some(&old_test.code), Some(&new_test.code), name),
          ];
          if old_test.expect_trap.is_some() || new_test.expect_trap.is_some() {
            children.push(diff_optional_string(
              "expect-trap",
              old_test.expect_trap.as_deref(),
              new_test.expect_trap.as_deref(),
            ));
          }
          DiffNode::new(name, aggregate_status(&children)).with_children(children)
        }
        (None, Some(test)) => build_test_entry_tree(test, DiffStatus::Added),
        (Some(test), None) => build_test_entry_tree(test, DiffStatus::Removed),
        (None, None) => unreachable!(),
      }
    })
    .collect::<Vec<_>>();
  DiffNode::new(label, aggregate_status(&children)).with_children(children)
}

fn diff_string(label: &str, old: Option<&str>, new: Option<&str>) -> DiffNode {
  match (old, new) {
    (Some(old), Some(new)) if old == new => DiffNode::new(label, DiffStatus::Unchanged).with_detail(render_text(old)),
    (Some(old), Some(new)) => {
      DiffNode::new(label, DiffStatus::Modified).with_detail(format!("{} -> {}", render_text(old), render_text(new)))
    }
    (None, Some(new)) => DiffNode::new(label, DiffStatus::Added).with_detail(render_text(new)),
    (Some(old), None) => DiffNode::new(label, DiffStatus::Removed).with_detail(render_text(old)),
    (None, None) => DiffNode::new(label, DiffStatus::Unchanged),
  }
}

fn diff_optional_string(label: &str, old: Option<&str>, new: Option<&str>) -> DiffNode {
  diff_string(label, old, new)
}

fn diff_tag_set(
  label: &str,
  old: &std::collections::HashSet<cirru_edn::EdnTag>,
  new: &std::collections::HashSet<cirru_edn::EdnTag>,
) -> DiffNode {
  let mut old_tags: Vec<String> = old.iter().map(|tag| tag.ref_str().to_string()).collect();
  let mut new_tags: Vec<String> = new.iter().map(|tag| tag.ref_str().to_string()).collect();
  old_tags.sort();
  new_tags.sort();
  diff_string_list(label, &old_tags, &new_tags)
}

fn diff_string_list(label: &str, old: &[String], new: &[String]) -> DiffNode {
  let edits = align_sequence(old, new);
  let mut children = Vec::with_capacity(edits.len());

  for edit in edits {
    match edit {
      SeqEdit::Match(i, _) => {
        children.push(DiffNode::new(format!("[{i}]"), DiffStatus::Unchanged).with_detail(render_text(&old[i])));
      }
      SeqEdit::Replace(i, j) => {
        children.push(DiffNode::new(format!("[{i}]"), DiffStatus::Modified).with_detail(format!(
          "{} -> {}",
          render_text(&old[i]),
          render_text(&new[j])
        )));
      }
      SeqEdit::Remove(i) => {
        children.push(DiffNode::new(format!("[{i}]"), DiffStatus::Removed).with_detail(render_text(&old[i])));
      }
      SeqEdit::Insert(j) => {
        children.push(DiffNode::new(format!("[{j}]"), DiffStatus::Added).with_detail(render_text(&new[j])));
      }
    }
  }

  DiffNode::new(label, aggregate_status(&children)).with_children(children)
}

fn diff_string_map(label: &str, old: &HashMap<String, String>, new: &HashMap<String, String>) -> DiffNode {
  let mut keys = BTreeSet::new();
  keys.extend(old.keys().cloned());
  keys.extend(new.keys().cloned());

  let children = keys
    .into_iter()
    .map(|key| {
      diff_string(
        &format!(":{key}"),
        old.get(&key).map(String::as_str),
        new.get(&key).map(String::as_str),
      )
    })
    .collect::<Vec<_>>();

  DiffNode::new(label, aggregate_status(&children)).with_children(children)
}

fn diff_cirru_list(label: &str, old: &[Cirru], new: &[Cirru]) -> DiffNode {
  let edits = align_sequence(old, new);
  let mut children = Vec::with_capacity(edits.len());

  for edit in edits {
    match edit {
      SeqEdit::Match(i, _) => children.push(diff_cirru(&format!("[{i}]"), Some(&old[i]), Some(&old[i]), &i.to_string())),
      SeqEdit::Replace(i, j) => children.push(diff_cirru(&format!("[{i}]"), Some(&old[i]), Some(&new[j]), &i.to_string())),
      SeqEdit::Remove(i) => children.push(build_cirru_tree(&format!("[{i}]"), &old[i], DiffStatus::Removed, &i.to_string())),
      SeqEdit::Insert(j) => children.push(build_cirru_tree(&format!("[{j}]"), &new[j], DiffStatus::Added, &j.to_string())),
    }
  }

  DiffNode::new(label, aggregate_status(&children)).with_children(children)
}

pub(super) fn diff_cirru(label: &str, old: Option<&Cirru>, new: Option<&Cirru>, coord: &str) -> DiffNode {
  match (old, new) {
    (Some(old), Some(new)) if old == new => build_cirru_tree(label, new, DiffStatus::Unchanged, coord),
    (Some(old_node), Some(new_node)) => {
      DiffNode::new(label, DiffStatus::Modified).with_body(render_cirru_diff(old_node, new_node, coord, 0, true))
    }
    (None, Some(value)) => build_cirru_tree(label, value, DiffStatus::Added, coord),
    (Some(value), None) => build_cirru_tree(label, value, DiffStatus::Removed, coord),
    (None, None) => DiffNode::new(label, DiffStatus::Unchanged),
  }
}

pub(super) fn build_entry_tree(label: &str, value: &SnapshotEntry, status: DiffStatus) -> DiffNode {
  let SnapshotEntry {
    mode,
    init_fn,
    reload_fn,
    description,
    modules,
    type_slots,
    feature_policy,
    target,
  } = value;

  let feature_policy = feature_policy_strings(feature_policy);

  DiffNode::new(label, status).with_children(vec![
    DiffNode::new("mode", status).with_detail(render_text(mode.as_str())),
    DiffNode::new("init-fn", status).with_detail(render_text(init_fn)),
    DiffNode::new("reload-fn", status).with_detail(render_text(reload_fn)),
    DiffNode::new("description", status).with_detail(render_text(description)),
    build_string_list_tree("modules", modules, status),
    DiffNode::new("target", status).with_detail(render_text(target.map(|value| value.as_str()).unwrap_or(""))),
    build_string_map_tree("type-slots", type_slots, status),
    build_string_map_tree("feature-policy", &feature_policy, status),
  ])
}

fn feature_policy_strings(policies: &HashMap<String, calcit_core::snapshot::FeaturePolicy>) -> HashMap<String, String> {
  policies
    .iter()
    .map(|(feature, policy)| (feature.clone(), policy.as_str().to_owned()))
    .collect()
}

fn build_string_list_tree(label: &str, items: &[String], status: DiffStatus) -> DiffNode {
  let children = items
    .iter()
    .enumerate()
    .map(|(idx, item)| DiffNode::new(format!("[{idx}]"), status).with_detail(render_text(item)))
    .collect::<Vec<_>>();
  DiffNode::new(label, status).with_children(children)
}

fn build_string_map_tree(label: &str, values: &HashMap<String, String>, status: DiffStatus) -> DiffNode {
  let mut keys = values.keys().collect::<Vec<_>>();
  keys.sort();
  let children = keys
    .into_iter()
    .map(|key| DiffNode::new(format!(":{key}"), status).with_detail(render_text(&values[key])))
    .collect::<Vec<_>>();
  DiffNode::new(label, status).with_children(children)
}

fn build_file_tree(label: &str, value: &FileInSnapShot, status: DiffStatus) -> DiffNode {
  DiffNode::new(label, status).with_children(vec![
    build_ns_tree("ns", &value.ns, status),
    build_defs_tree("defs", &value.defs, status),
  ])
}

fn build_defs_tree(label: &str, defs: &HashMap<String, CodeEntry>, status: DiffStatus) -> DiffNode {
  let mut keys = defs.keys().cloned().collect::<Vec<_>>();
  keys.sort();
  let children = keys
    .into_iter()
    .map(|key| build_code_entry_tree(&key, defs.get(&key).expect("definition exists"), status))
    .collect::<Vec<_>>();
  DiffNode::new(label, status).with_children(children)
}

fn build_ns_tree(label: &str, value: &NsEntry, status: DiffStatus) -> DiffNode {
  DiffNode::new(label, status).with_children(vec![
    DiffNode::new("doc", status).with_detail(render_text(&value.doc)),
    build_cirru_tree("code", &value.code, status, "0"),
  ])
}

fn build_code_entry_tree(label: &str, value: &CodeEntry, status: DiffStatus) -> DiffNode {
  let examples = value
    .examples
    .iter()
    .enumerate()
    .map(|(idx, node)| build_cirru_tree(&format!("[{idx}]"), node, status, &idx.to_string()))
    .collect::<Vec<_>>();

  let mut tags: Vec<String> = value.tags.iter().map(|tag| tag.ref_str().to_string()).collect();
  tags.sort();

  DiffNode::new(label, status).with_children(vec![
    DiffNode::new("doc", status).with_detail(render_text(&value.doc)),
    DiffNode::new("schema", status)
      .with_detail(schema_display(&value.schema).map_or_else(|| "(none)".to_owned(), |text| render_text(&text))),
    build_string_list_tree("tags", &tags, status),
    DiffNode::new("ffi", status).with_detail(value.ffi.as_ref().map_or_else(|| "(none)".to_owned(), ToString::to_string)),
    DiffNode::new("examples", status).with_children(examples),
    DiffNode::new("tests", status).with_children(value.tests.iter().map(|test| build_test_entry_tree(test, status)).collect()),
    build_cirru_tree("code", &value.code, status, "0"),
  ])
}

fn build_test_entry_tree(test: &calcit_core::snapshot::TestEntry, status: DiffStatus) -> DiffNode {
  let mut tags = test.tags.iter().map(|tag| tag.ref_str().to_owned()).collect::<Vec<_>>();
  tags.sort();
  let mut children = vec![
    build_string_list_tree("tags", &tags, status),
    build_cirru_tree("code", &test.code, status, &test.name),
  ];
  if let Some(expect_trap) = &test.expect_trap {
    let detail = if expect_trap.is_empty() {
      "true".to_owned()
    } else {
      render_text(expect_trap)
    };
    children.push(DiffNode::new("expect-trap", status).with_detail(detail));
  }
  DiffNode::new(&test.name, status).with_children(children)
}

fn build_cirru_tree(label: &str, node: &Cirru, status: DiffStatus, coord: &str) -> DiffNode {
  match (status, node) {
    (DiffStatus::Added, _) => DiffNode::new(label, status)
      .with_detail(format_cirru_preview(node))
      .with_body(render_change_block("NEW", coord, node, 0)),
    (DiffStatus::Removed, _) => DiffNode::new(label, status)
      .with_detail(format_cirru_preview(node))
      .with_body(render_change_block("OLD", coord, node, 0)),
    (_, Cirru::Leaf(text)) => DiffNode::new(label, status).with_detail(format!(", {}", render_cirru_leaf_value(text))),
    (_, Cirru::List(_)) => DiffNode::new(label, status).with_detail(format_cirru_preview(node)),
  }
}

fn aggregate_status(children: &[DiffNode]) -> DiffStatus {
  if children.iter().all(|child| child.status == DiffStatus::Unchanged) {
    DiffStatus::Unchanged
  } else {
    DiffStatus::Modified
  }
}
