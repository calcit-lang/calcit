//! Structured three-way AST merge for `calcit.cirru` Snapshots and Git merge driver setup.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use calcit_core::program::{ImportRule, extract_import_rule};
use calcit_core::snapshot::{
  self, CodeEntry, FileInSnapShot, NsEntry, Snapshot, SnapshotEntry, VerificationConfig, render_snapshot_content,
};
use calcit_core::util::atomic_write::stage_atomic_file;
use calcit_core::util::string::strip_shebang;
use cirru_parser::Cirru;
use colored::Colorize;
use serde::Serialize;

use crate::cli_args::EditMergeCommand;

use super::super::structured_output::{StructuredOutputFormat, format_json_value_as_edn};
use super::namespace::build_ns_code;

const GIT_DRIVER_NAME: &str = "calcit-snapshot";
const GIT_DRIVER_DESCRIPTION: &str = "Calcit structured AST merge driver";
const GIT_DRIVER_COMMAND: &str = "calcit edit merge %O %A %B";
const GITATTRIBUTES_PATTERN: &str = "calcit.cirru";
const GITATTRIBUTES_ATTR: &str = "merge=calcit-snapshot";

/// Outcome of merging one unit: choose ours, choose theirs, or report a conflict.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pick {
  Ours,
  Theirs,
  Conflict,
}

fn pick<T: PartialEq>(base: Option<&T>, ours: Option<&T>, theirs: Option<&T>) -> Pick {
  if ours == theirs || base == theirs {
    Pick::Ours
  } else if base == ours {
    Pick::Theirs
  } else {
    Pick::Conflict
  }
}

fn pick_val<T: PartialEq>(base: &T, ours: &T, theirs: &T) -> Pick {
  if ours == theirs || base == theirs {
    Pick::Ours
  } else if base == ours {
    Pick::Theirs
  } else {
    Pick::Conflict
  }
}

/// Deterministic three-way merge for ordered sets (e.g. `:modules`, `:targets`, `:refer` symbols).
/// Respects single-side deletions of base items, includes additions from both sides, and deduplicates.
fn merge_ordered_set<T: Clone + PartialEq>(base: &[T], ours: &[T], theirs: &[T]) -> Vec<T> {
  let removed_by_theirs: Vec<&T> = base.iter().filter(|item| !theirs.contains(item)).collect();
  let mut result: Vec<T> = Vec::new();
  for item in ours {
    if !removed_by_theirs.contains(&item) && !result.contains(item) {
      result.push(item.clone());
    }
  }
  for item in theirs {
    if !base.contains(item) && !result.contains(item) {
      result.push(item.clone());
    }
  }
  result
}

/// One semantic conflict encountered during a three-way Snapshot merge.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct MergeConflict {
  pub unit: String,
  pub kind: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub namespace: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub definition: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub field: Option<String>,
  pub reason: String,
  pub base: String,
  pub ours: String,
  pub theirs: String,
}

/// Result of a structured three-way Snapshot merge.
#[derive(Debug, Clone)]
pub(crate) struct SnapshotMergeResult {
  pub merged: Snapshot,
  pub conflicts: Vec<MergeConflict>,
}

#[derive(Debug, Clone, Serialize)]
struct MergeReport {
  ok: bool,
  status: &'static str,
  base: String,
  ours: String,
  theirs: String,
  output: String,
  written: bool,
  conflict_count: usize,
  conflicts: Vec<MergeConflict>,
}

#[derive(Debug, Clone, Serialize)]
struct SetupGitReport {
  ok: bool,
  repo_root: String,
  driver_name: String,
  driver_command: String,
  git_config_scope: String,
  gitattributes_path: String,
  gitattributes_status: String,
}

/// Load a Snapshot for three-way merging, normalizing historical/legacy syntax in memory.
pub(crate) fn load_merge_snapshot(path: &str) -> Result<Snapshot, String> {
  let mut content = fs::read_to_string(path).map_err(|error| format!("Failed to read Snapshot '{path}': {error}"))?;
  strip_shebang(&mut content);
  let edn = cirru_edn::parse(&content).map_err(|error| format!("Failed to parse Snapshot '{path}': {error}"))?;
  match snapshot::load_historical_snapshot_data(&edn, path) {
    Ok((snap, _normalized)) => Ok(snap),
    Err(hist_err) => {
      if let Ok(mut snap) = snapshot::load_snapshot_data_for_source_tools(&edn, path) {
        snapshot::canonicalize_snapshot_require_lists(&mut snap);
        return Ok(snap);
      }
      if let Ok((mut snap, migration)) = snapshot::load_snapshot_data_for_format(&edn, path)
        && migration.happened()
      {
        snapshot::canonicalize_snapshot_require_lists(&mut snap);
        snapshot::canonicalize_snapshot_type_syntax(&mut snap);
        return Ok(snap);
      }
      Err(format!("Failed to load Snapshot '{path}': {hist_err}"))
    }
  }
}

fn summarize_code_entry(entry: Option<&CodeEntry>) -> String {
  match entry {
    Some(entry) => entry.code.format_one_liner().unwrap_or_else(|_| "(unprintable)".to_owned()),
    None => "(absent)".to_owned(),
  }
}

fn summarize_cirru(node: Option<&Cirru>) -> String {
  match node {
    Some(node) => node.format_one_liner().unwrap_or_else(|_| "(unprintable)".to_owned()),
    None => "(absent)".to_owned(),
  }
}

fn summarize_opt_str(value: Option<&String>) -> String {
  match value {
    Some(text) => text.clone(),
    None => "(absent)".to_owned(),
  }
}

fn summarize_debug<T: std::fmt::Debug>(value: Option<&T>) -> String {
  match value {
    Some(v) => format!("{v:?}"),
    None => "(absent)".to_owned(),
  }
}

fn conflict_reason<T>(base: Option<&T>, ours: Option<&T>, theirs: Option<&T>) -> &'static str {
  match (base.is_some(), ours.is_some(), theirs.is_some()) {
    (false, true, true) => "added differently on both sides",
    (true, true, false) => "modified in ours, deleted in theirs",
    (true, false, true) => "deleted in ours, modified in theirs",
    _ => "modified differently on both sides",
  }
}

/// Merge `theirs` into `ours` relative to `base` at semantic AST granularity:
/// - Top-level metadata (`project.<field>`)
/// - Entry configs (`entry:<name>.<field>`, with deterministic set-union for `:modules`)
/// - Namespaces (`ns:<namespace>`, with semantic `:require` rule merging and alias/refer collision detection)
/// - Definitions (`def:<namespace>/<def>`, using `definition_revision` for equivalence)
pub(crate) fn merge_snapshots_ast(base: &Snapshot, ours: &Snapshot, theirs: &Snapshot) -> Result<SnapshotMergeResult, String> {
  let mut merged = ours.clone();
  let mut conflicts = Vec::new();

  // 1. Top-level project fields
  merge_project_fields(base, ours, theirs, &mut merged, &mut conflicts);

  // 2. `:entries` at (entry_name, field) granularity
  merge_entries(base, ours, theirs, &mut merged, &mut conflicts);

  // 3. `:files` at (namespace, ns/:require, def) granularity
  merge_files(base, ours, theirs, &mut merged, &mut conflicts)?;

  Ok(SnapshotMergeResult { merged, conflicts })
}

fn merge_project_fields(
  base: &Snapshot,
  ours: &Snapshot,
  theirs: &Snapshot,
  merged: &mut Snapshot,
  conflicts: &mut Vec<MergeConflict>,
) {
  match pick_val(&base.package, &ours.package, &theirs.package) {
    Pick::Ours => {}
    Pick::Theirs => merged.package.clone_from(&theirs.package),
    Pick::Conflict => conflicts.push(MergeConflict {
      unit: "project.package".to_owned(),
      kind: "project".to_owned(),
      namespace: None,
      definition: None,
      field: Some("package".to_owned()),
      reason: "modified differently on both sides".to_owned(),
      base: base.package.clone(),
      ours: ours.package.clone(),
      theirs: theirs.package.clone(),
    }),
  }

  match pick_val(&base.about, &ours.about, &theirs.about) {
    Pick::Ours => {}
    Pick::Theirs => merged.about.clone_from(&theirs.about),
    Pick::Conflict => conflicts.push(MergeConflict {
      unit: "project.about".to_owned(),
      kind: "project".to_owned(),
      namespace: None,
      definition: None,
      field: Some("about".to_owned()),
      reason: "modified differently on both sides".to_owned(),
      base: summarize_opt_str(base.about.as_ref()),
      ours: summarize_opt_str(ours.about.as_ref()),
      theirs: summarize_opt_str(theirs.about.as_ref()),
    }),
  }

  match pick_val(&base.version, &ours.version, &theirs.version) {
    Pick::Ours => {}
    Pick::Theirs => merged.version.clone_from(&theirs.version),
    Pick::Conflict => conflicts.push(MergeConflict {
      unit: "project.version".to_owned(),
      kind: "project".to_owned(),
      namespace: None,
      definition: None,
      field: Some("version".to_owned()),
      reason: "modified differently on both sides".to_owned(),
      base: base.version.clone(),
      ours: ours.version.clone(),
      theirs: theirs.version.clone(),
    }),
  }

  merged.targets = merge_ordered_set(&base.targets, &ours.targets, &theirs.targets);
  merged.verification = merge_verification(&base.verification, &ours.verification, &theirs.verification, conflicts);
}

fn merge_verification(
  base: &VerificationConfig,
  ours: &VerificationConfig,
  theirs: &VerificationConfig,
  conflicts: &mut Vec<MergeConflict>,
) -> VerificationConfig {
  let mut merged = ours.clone();

  match pick_val(&base.schema_version, &ours.schema_version, &theirs.schema_version) {
    Pick::Ours => {}
    Pick::Theirs => merged.schema_version = theirs.schema_version,
    Pick::Conflict => conflicts.push(MergeConflict {
      unit: "project.verification.schema-version".to_owned(),
      kind: "project".to_owned(),
      namespace: None,
      definition: None,
      field: Some("verification.schema-version".to_owned()),
      reason: "modified differently on both sides".to_owned(),
      base: base.schema_version.to_string(),
      ours: ours.schema_version.to_string(),
      theirs: theirs.schema_version.to_string(),
    }),
  }

  merged.profiles = merge_hash_map(
    &base.profiles,
    &ours.profiles,
    &theirs.profiles,
    "project",
    "project.verification.profiles",
    "verification.profiles",
    conflicts,
  );
  merged.host_requirements = merge_hash_map(
    &base.host_requirements,
    &ours.host_requirements,
    &theirs.host_requirements,
    "project",
    "project.verification.host-requirements",
    "verification.host-requirements",
    conflicts,
  );
  merged.external_gates = merge_ordered_set(&base.external_gates, &ours.external_gates, &theirs.external_gates);

  merged
}

fn merge_hash_map<V: Clone + PartialEq + std::fmt::Debug>(
  base: &HashMap<String, V>,
  ours: &HashMap<String, V>,
  theirs: &HashMap<String, V>,
  kind: &str,
  unit_prefix: &str,
  field_prefix: &str,
  conflicts: &mut Vec<MergeConflict>,
) -> HashMap<String, V> {
  let all_keys: BTreeSet<&String> = base.keys().chain(ours.keys()).chain(theirs.keys()).collect();
  let mut merged = HashMap::new();
  for key in all_keys {
    let b = base.get(key);
    let o = ours.get(key);
    let t = theirs.get(key);
    match pick(b, o, t) {
      Pick::Ours => {
        if let Some(val) = o {
          merged.insert(key.clone(), val.clone());
        }
      }
      Pick::Theirs => {
        if let Some(val) = t {
          merged.insert(key.clone(), val.clone());
        }
      }
      Pick::Conflict => {
        if let Some(val) = o {
          merged.insert(key.clone(), val.clone());
        }
        conflicts.push(MergeConflict {
          unit: format!("{unit_prefix}.{key}"),
          kind: kind.to_owned(),
          namespace: None,
          definition: None,
          field: Some(format!("{field_prefix}.{key}")),
          reason: conflict_reason(b, o, t).to_owned(),
          base: summarize_debug(b),
          ours: summarize_debug(o),
          theirs: summarize_debug(t),
        });
      }
    }
  }
  merged
}

fn merge_entries(base: &Snapshot, ours: &Snapshot, theirs: &Snapshot, merged: &mut Snapshot, conflicts: &mut Vec<MergeConflict>) {
  let all_entries: BTreeSet<&String> = base
    .entries
    .keys()
    .chain(ours.entries.keys())
    .chain(theirs.entries.keys())
    .collect();
  let mut result_entries = HashMap::new();

  for entry_name in all_entries {
    let b = base.entries.get(entry_name);
    let o = ours.entries.get(entry_name);
    let t = theirs.entries.get(entry_name);

    match (b, o, t) {
      (Some(b_entry), Some(o_entry), Some(t_entry)) => {
        let merged_entry = merge_entry_fields(entry_name, b_entry, o_entry, t_entry, conflicts);
        result_entries.insert(entry_name.clone(), merged_entry);
      }
      _ => match pick(b, o, t) {
        Pick::Ours => {
          if let Some(entry) = o {
            result_entries.insert(entry_name.clone(), entry.clone());
          }
        }
        Pick::Theirs => {
          if let Some(entry) = t {
            result_entries.insert(entry_name.clone(), entry.clone());
          }
        }
        Pick::Conflict => {
          if let Some(entry) = o {
            result_entries.insert(entry_name.clone(), entry.clone());
          }
          conflicts.push(MergeConflict {
            unit: format!("entry:{entry_name}"),
            kind: "entry".to_owned(),
            namespace: None,
            definition: None,
            field: None,
            reason: conflict_reason(b, o, t).to_owned(),
            base: summarize_debug(b),
            ours: summarize_debug(o),
            theirs: summarize_debug(t),
          });
        }
      },
    }
  }

  merged.entries = result_entries;
}

fn merge_entry_fields(
  entry_name: &str,
  base: &SnapshotEntry,
  ours: &SnapshotEntry,
  theirs: &SnapshotEntry,
  conflicts: &mut Vec<MergeConflict>,
) -> SnapshotEntry {
  let mut merged = ours.clone();

  macro_rules! merge_scalar_entry_field {
    ($field:ident, $label:expr) => {
      match pick_val(&base.$field, &ours.$field, &theirs.$field) {
        Pick::Ours => {}
        Pick::Theirs => merged.$field = theirs.$field.clone(),
        Pick::Conflict => conflicts.push(MergeConflict {
          unit: format!("entry:{entry_name}.{}", $label),
          kind: "entry".to_owned(),
          namespace: None,
          definition: None,
          field: Some($label.to_owned()),
          reason: "modified differently on both sides".to_owned(),
          base: format!("{:?}", base.$field),
          ours: format!("{:?}", ours.$field),
          theirs: format!("{:?}", theirs.$field),
        }),
      }
    };
  }

  merge_scalar_entry_field!(mode, "mode");
  merge_scalar_entry_field!(init_fn, "init-fn");
  merge_scalar_entry_field!(reload_fn, "reload-fn");
  merge_scalar_entry_field!(description, "description");
  merge_scalar_entry_field!(target, "target");

  merged.modules = merge_ordered_set(&base.modules, &ours.modules, &theirs.modules);
  merged.type_slots = merge_hash_map(
    &base.type_slots,
    &ours.type_slots,
    &theirs.type_slots,
    "entry",
    &format!("entry:{entry_name}.type-slots"),
    "type-slots",
    conflicts,
  );
  merged.feature_policy = merge_hash_map(
    &base.feature_policy,
    &ours.feature_policy,
    &theirs.feature_policy,
    "entry",
    &format!("entry:{entry_name}.feature-policy"),
    "feature-policy",
    conflicts,
  );

  merged
}

fn file_unchanged_from_base(base: &FileInSnapShot, side: &FileInSnapShot) -> Result<bool, String> {
  if base.ns != side.ns || base.defs.len() != side.defs.len() {
    return Ok(false);
  }
  for (name, b_def) in &base.defs {
    let Some(s_def) = side.defs.get(name) else {
      return Ok(false);
    };
    if snapshot::definition_revision(b_def)? != snapshot::definition_revision(s_def)? {
      return Ok(false);
    }
  }
  Ok(true)
}

fn merge_files(
  base: &Snapshot,
  ours: &Snapshot,
  theirs: &Snapshot,
  merged: &mut Snapshot,
  conflicts: &mut Vec<MergeConflict>,
) -> Result<(), String> {
  let all_namespaces: BTreeSet<&String> = base
    .files
    .keys()
    .chain(ours.files.keys())
    .chain(theirs.files.keys())
    .filter(|ns| !ns.ends_with(".$meta"))
    .collect();

  let mut result_files: HashMap<String, FileInSnapShot> = HashMap::new();
  // Preserve any generated `.$meta` entries from ours if present.
  for (ns, file) in &ours.files {
    if ns.ends_with(".$meta") {
      result_files.insert(ns.clone(), file.clone());
    }
  }

  for namespace in all_namespaces {
    let b_file = base.files.get(namespace);
    let o_file = ours.files.get(namespace);
    let t_file = theirs.files.get(namespace);

    match (b_file, o_file, t_file) {
      (None, Some(o), None) => {
        result_files.insert(namespace.clone(), o.clone());
      }
      (None, None, Some(t)) => {
        result_files.insert(namespace.clone(), t.clone());
      }
      (None, Some(o), Some(t)) => {
        // Both sides added the same namespace: merge ns + defs against an empty baseline.
        let empty_ns = NsEntry {
          doc: String::new(),
          code: build_ns_code(namespace, &[]),
        };
        let merged_ns = merge_ns_entry(namespace, &empty_ns, &o.ns, &t.ns, conflicts);
        let empty_defs = HashMap::new();
        let merged_defs = merge_defs(namespace, &empty_defs, &o.defs, &t.defs, conflicts)?;
        result_files.insert(
          namespace.clone(),
          FileInSnapShot {
            ns: merged_ns,
            defs: merged_defs,
          },
        );
      }
      (Some(_), None, None) | (None, None, None) => {}
      (Some(b), Some(o), None) => {
        if !file_unchanged_from_base(b, o)? {
          // Ours modified/added definitions or ns while theirs deleted the namespace.
          result_files.insert(namespace.clone(), o.clone());
          let mut def_names: BTreeSet<&String> = b.defs.keys().chain(o.defs.keys()).collect();
          for def_name in def_names.split_off(&String::new()) {
            let b_def = b.defs.get(def_name);
            let o_def = o.defs.get(def_name);
            let changed = match (b_def, o_def) {
              (Some(bd), Some(od)) => snapshot::definition_revision(bd)? != snapshot::definition_revision(od)?,
              (None, Some(_)) => true,
              _ => false,
            };
            if changed {
              conflicts.push(MergeConflict {
                unit: format!("def:{namespace}/{def_name}"),
                kind: "definition".to_owned(),
                namespace: Some(namespace.clone()),
                definition: Some(def_name.clone()),
                field: Some("code".to_owned()),
                reason: "modified in ours, namespace deleted in theirs".to_owned(),
                base: summarize_code_entry(b_def),
                ours: summarize_code_entry(o_def),
                theirs: "(absent)".to_owned(),
              });
            }
          }
          conflicts.push(MergeConflict {
            unit: format!("ns:{namespace}"),
            kind: "namespace".to_owned(),
            namespace: Some(namespace.clone()),
            definition: None,
            field: None,
            reason: "namespace modified in ours, deleted in theirs".to_owned(),
            base: summarize_cirru(Some(&b.ns.code)),
            ours: summarize_cirru(Some(&o.ns.code)),
            theirs: "(absent)".to_owned(),
          });
        }
      }
      (Some(b), None, Some(t)) => {
        if !file_unchanged_from_base(b, t)? {
          // Theirs modified/added definitions or ns while ours deleted the namespace.
          for def_name in b.defs.keys().chain(t.defs.keys()).collect::<BTreeSet<_>>() {
            let b_def = b.defs.get(def_name);
            let t_def = t.defs.get(def_name);
            let changed = match (b_def, t_def) {
              (Some(bd), Some(td)) => snapshot::definition_revision(bd)? != snapshot::definition_revision(td)?,
              (None, Some(_)) => true,
              _ => false,
            };
            if changed {
              conflicts.push(MergeConflict {
                unit: format!("def:{namespace}/{def_name}"),
                kind: "definition".to_owned(),
                namespace: Some(namespace.clone()),
                definition: Some(def_name.clone()),
                field: Some("code".to_owned()),
                reason: "namespace deleted in ours, modified in theirs".to_owned(),
                base: summarize_code_entry(b_def),
                ours: "(absent)".to_owned(),
                theirs: summarize_code_entry(t_def),
              });
            }
          }
          conflicts.push(MergeConflict {
            unit: format!("ns:{namespace}"),
            kind: "namespace".to_owned(),
            namespace: Some(namespace.clone()),
            definition: None,
            field: None,
            reason: "namespace deleted in ours, modified in theirs".to_owned(),
            base: summarize_cirru(Some(&b.ns.code)),
            ours: "(absent)".to_owned(),
            theirs: summarize_cirru(Some(&t.ns.code)),
          });
        }
      }
      (Some(b), Some(o), Some(t)) => {
        let merged_ns = merge_ns_entry(namespace, &b.ns, &o.ns, &t.ns, conflicts);
        let merged_defs = merge_defs(namespace, &b.defs, &o.defs, &t.defs, conflicts)?;
        result_files.insert(
          namespace.clone(),
          FileInSnapShot {
            ns: merged_ns,
            defs: merged_defs,
          },
        );
      }
    }
  }

  merged.files = result_files;
  Ok(())
}

fn merge_defs(
  namespace: &str,
  base_defs: &HashMap<String, CodeEntry>,
  our_defs: &HashMap<String, CodeEntry>,
  their_defs: &HashMap<String, CodeEntry>,
  conflicts: &mut Vec<MergeConflict>,
) -> Result<HashMap<String, CodeEntry>, String> {
  let all_defs: BTreeSet<&String> = base_defs.keys().chain(our_defs.keys()).chain(their_defs.keys()).collect();
  let mut merged = HashMap::new();

  for def_name in all_defs {
    let b = base_defs.get(def_name);
    let o = our_defs.get(def_name);
    let t = their_defs.get(def_name);

    let b_rev = b.map(snapshot::definition_revision).transpose()?;
    let o_rev = o.map(snapshot::definition_revision).transpose()?;
    let t_rev = t.map(snapshot::definition_revision).transpose()?;

    match pick(b_rev.as_ref(), o_rev.as_ref(), t_rev.as_ref()) {
      Pick::Ours => {
        if let Some(entry) = o {
          merged.insert(def_name.clone(), entry.clone());
        }
      }
      Pick::Theirs => {
        if let Some(entry) = t {
          merged.insert(def_name.clone(), entry.clone());
        }
      }
      Pick::Conflict => {
        if let Some(entry) = o {
          merged.insert(def_name.clone(), entry.clone());
        }
        conflicts.push(MergeConflict {
          unit: format!("def:{namespace}/{def_name}"),
          kind: "definition".to_owned(),
          namespace: Some(namespace.to_owned()),
          definition: Some(def_name.clone()),
          field: Some("code".to_owned()),
          reason: conflict_reason(b, o, t).to_owned(),
          base: summarize_code_entry(b),
          ours: summarize_code_entry(o),
          theirs: summarize_code_entry(t),
        });
      }
    }
  }

  Ok(merged)
}

fn merge_ns_entry(namespace: &str, base: &NsEntry, ours: &NsEntry, theirs: &NsEntry, conflicts: &mut Vec<MergeConflict>) -> NsEntry {
  let doc = match pick_val(&base.doc, &ours.doc, &theirs.doc) {
    Pick::Ours => ours.doc.clone(),
    Pick::Theirs => theirs.doc.clone(),
    Pick::Conflict => {
      conflicts.push(MergeConflict {
        unit: format!("ns:{namespace}"),
        kind: "namespace".to_owned(),
        namespace: Some(namespace.to_owned()),
        definition: None,
        field: Some("doc".to_owned()),
        reason: "namespace doc modified differently on both sides".to_owned(),
        base: base.doc.clone(),
        ours: ours.doc.clone(),
        theirs: theirs.doc.clone(),
      });
      ours.doc.clone()
    }
  };

  let code = match pick_val(&base.code, &ours.code, &theirs.code) {
    Pick::Ours => ours.code.clone(),
    Pick::Theirs => theirs.code.clone(),
    Pick::Conflict => merge_ns_code_requires(namespace, &base.code, &ours.code, &theirs.code, conflicts),
  };

  NsEntry { doc, code }
}

/// Extract `(declared_ns, require_rules)` if the node is a standard `(ns <name>)` or `(ns <name> (:require ...))`.
fn parse_standard_ns_form(code: &Cirru) -> Option<(&str, Vec<Cirru>)> {
  let Cirru::List(items) = code else {
    return None;
  };
  match items.as_slice() {
    [head, Cirru::Leaf(declared)] if head.eq_leaf("ns") => Some((declared.as_ref(), vec![])),
    [head, Cirru::Leaf(declared), Cirru::List(req)]
      if head.eq_leaf("ns") && req.first().is_some_and(|node| node.eq_leaf(":require")) =>
    {
      Some((declared.as_ref(), req[1..].to_vec()))
    }
    _ => None,
  }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum RequireRuleKey {
  As(String),
  Default(String),
  Refer(String),
  Other(String),
}

enum ParsedRequireRule {
  As(String, String),
  Default(String, String),
  Refer(String, Vec<String>),
  Other(Cirru),
}

fn parse_require_rule(rule: &Cirru) -> ParsedRequireRule {
  if let Cirru::List(items) = rule
    && items.len() == 3
    && let Cirru::Leaf(src_ns) = &items[0]
    && let Cirru::Leaf(kind) = &items[1]
  {
    match (kind.as_ref(), &items[2]) {
      (":as", Cirru::Leaf(alias)) => return ParsedRequireRule::As(src_ns.to_string(), alias.to_string()),
      (":default", Cirru::Leaf(alias)) => return ParsedRequireRule::Default(src_ns.to_string(), alias.to_string()),
      (":refer", Cirru::List(syms)) if syms.iter().all(|s| matches!(s, Cirru::Leaf(_))) => {
        let names = syms
          .iter()
          .filter_map(|s| match s {
            Cirru::Leaf(name) => Some(name.to_string()),
            Cirru::List(_) => None,
          })
          .collect();
        return ParsedRequireRule::Refer(src_ns.to_string(), names);
      }
      _ => {}
    }
  }
  ParsedRequireRule::Other(rule.clone())
}

fn rule_key(rule: &Cirru) -> RequireRuleKey {
  match parse_require_rule(rule) {
    ParsedRequireRule::As(ns, _) => RequireRuleKey::As(ns),
    ParsedRequireRule::Default(ns, _) => RequireRuleKey::Default(ns),
    ParsedRequireRule::Refer(ns, _) => RequireRuleKey::Refer(ns),
    ParsedRequireRule::Other(node) => RequireRuleKey::Other(node.format_one_liner().unwrap_or_else(|_| format!("{node}"))),
  }
}

fn build_as_rule(src_ns: &str, alias: &str) -> Cirru {
  Cirru::List(vec![
    Cirru::Leaf(Arc::from(src_ns)),
    Cirru::Leaf(Arc::from(":as")),
    Cirru::Leaf(Arc::from(alias)),
  ])
}

fn build_default_rule(src_ns: &str, alias: &str) -> Cirru {
  Cirru::List(vec![
    Cirru::Leaf(Arc::from(src_ns)),
    Cirru::Leaf(Arc::from(":default")),
    Cirru::Leaf(Arc::from(alias)),
  ])
}

fn build_refer_rule(src_ns: &str, syms: &[String]) -> Cirru {
  Cirru::List(vec![
    Cirru::Leaf(Arc::from(src_ns)),
    Cirru::Leaf(Arc::from(":refer")),
    Cirru::List(syms.iter().map(|s| Cirru::Leaf(Arc::from(s.as_str()))).collect()),
  ])
}

struct IndexedRequires {
  as_rules: BTreeMap<String, String>,
  default_rules: BTreeMap<String, String>,
  refer_rules: BTreeMap<String, Vec<String>>,
  other_rules: Vec<Cirru>,
  order: Vec<RequireRuleKey>,
}

fn index_requires(rules: &[Cirru]) -> IndexedRequires {
  let mut indexed = IndexedRequires {
    as_rules: BTreeMap::new(),
    default_rules: BTreeMap::new(),
    refer_rules: BTreeMap::new(),
    other_rules: Vec::new(),
    order: Vec::new(),
  };
  for rule in rules {
    let key = rule_key(rule);
    if !indexed.order.contains(&key) {
      indexed.order.push(key);
    }
    match parse_require_rule(rule) {
      ParsedRequireRule::As(ns, alias) => {
        indexed.as_rules.insert(ns, alias);
      }
      ParsedRequireRule::Default(ns, alias) => {
        indexed.default_rules.insert(ns, alias);
      }
      ParsedRequireRule::Refer(ns, syms) => {
        let entry = indexed.refer_rules.entry(ns).or_default();
        for sym in syms {
          if !entry.contains(&sym) {
            entry.push(sym);
          }
        }
      }
      ParsedRequireRule::Other(node) => {
        if !indexed.other_rules.contains(&node) {
          indexed.other_rules.push(node);
        }
      }
    }
  }
  indexed
}

fn collect_duplicate_bindings(rules: &[Cirru]) -> BTreeSet<String> {
  let mut seen: HashMap<String, Arc<ImportRule>> = HashMap::new();
  let mut duplicates = BTreeSet::new();
  for rule in rules {
    if let Ok(pairs) = extract_import_rule(rule) {
      for (binding, target) in pairs {
        let name = binding.to_string();
        if let Some(prev) = seen.get(&name) {
          if prev.as_ref() != target.as_ref() {
            duplicates.insert(name);
          }
        } else {
          seen.insert(name, target);
        }
      }
    }
  }
  duplicates
}

/// Semantically merge `:require` clauses of two diverged `ns` declarations.
fn merge_ns_code_requires(
  namespace: &str,
  base_code: &Cirru,
  ours_code: &Cirru,
  theirs_code: &Cirru,
  conflicts: &mut Vec<MergeConflict>,
) -> Cirru {
  let (Some((b_decl, b_rules)), Some((o_decl, o_rules)), Some((t_decl, t_rules))) = (
    parse_standard_ns_form(base_code),
    parse_standard_ns_form(ours_code),
    parse_standard_ns_form(theirs_code),
  ) else {
    conflicts.push(MergeConflict {
      unit: format!("ns:{namespace}"),
      kind: "namespace".to_owned(),
      namespace: Some(namespace.to_owned()),
      definition: None,
      field: Some("code".to_owned()),
      reason: "namespace declaration modified differently on both sides".to_owned(),
      base: summarize_cirru(Some(base_code)),
      ours: summarize_cirru(Some(ours_code)),
      theirs: summarize_cirru(Some(theirs_code)),
    });
    return ours_code.clone();
  };

  if b_decl != o_decl || b_decl != t_decl {
    conflicts.push(MergeConflict {
      unit: format!("ns:{namespace}"),
      kind: "namespace".to_owned(),
      namespace: Some(namespace.to_owned()),
      definition: None,
      field: Some("code".to_owned()),
      reason: "declared namespace name differs across merge sides".to_owned(),
      base: summarize_cirru(Some(base_code)),
      ours: summarize_cirru(Some(ours_code)),
      theirs: summarize_cirru(Some(theirs_code)),
    });
    return ours_code.clone();
  }

  let b_idx = index_requires(&b_rules);
  let o_idx = index_requires(&o_rules);
  let t_idx = index_requires(&t_rules);

  let mut merged_as: BTreeMap<String, String> = BTreeMap::new();
  for src_ns in b_idx
    .as_rules
    .keys()
    .chain(o_idx.as_rules.keys())
    .chain(t_idx.as_rules.keys())
    .collect::<BTreeSet<_>>()
  {
    let b = b_idx.as_rules.get(src_ns);
    let o = o_idx.as_rules.get(src_ns);
    let t = t_idx.as_rules.get(src_ns);
    match pick(b, o, t) {
      Pick::Ours => {
        if let Some(alias) = o {
          merged_as.insert(src_ns.clone(), alias.clone());
        }
      }
      Pick::Theirs => {
        if let Some(alias) = t {
          merged_as.insert(src_ns.clone(), alias.clone());
        }
      }
      Pick::Conflict => {
        if let Some(alias) = o {
          merged_as.insert(src_ns.clone(), alias.clone());
        }
        conflicts.push(MergeConflict {
          unit: format!("ns:{namespace}"),
          kind: "ns-require".to_owned(),
          namespace: Some(namespace.to_owned()),
          definition: None,
          field: Some("require".to_owned()),
          reason: format!("conflicting `:as` alias for `{src_ns}` ({})", conflict_reason(b, o, t)),
          base: summarize_opt_str(b),
          ours: summarize_opt_str(o),
          theirs: summarize_opt_str(t),
        });
      }
    }
  }

  let mut merged_default: BTreeMap<String, String> = BTreeMap::new();
  for src_ns in b_idx
    .default_rules
    .keys()
    .chain(o_idx.default_rules.keys())
    .chain(t_idx.default_rules.keys())
    .collect::<BTreeSet<_>>()
  {
    let b = b_idx.default_rules.get(src_ns);
    let o = o_idx.default_rules.get(src_ns);
    let t = t_idx.default_rules.get(src_ns);
    match pick(b, o, t) {
      Pick::Ours => {
        if let Some(alias) = o {
          merged_default.insert(src_ns.clone(), alias.clone());
        }
      }
      Pick::Theirs => {
        if let Some(alias) = t {
          merged_default.insert(src_ns.clone(), alias.clone());
        }
      }
      Pick::Conflict => {
        if let Some(alias) = o {
          merged_default.insert(src_ns.clone(), alias.clone());
        }
        conflicts.push(MergeConflict {
          unit: format!("ns:{namespace}"),
          kind: "ns-require".to_owned(),
          namespace: Some(namespace.to_owned()),
          definition: None,
          field: Some("require".to_owned()),
          reason: format!("conflicting `:default` import for `{src_ns}` ({})", conflict_reason(b, o, t)),
          base: summarize_opt_str(b),
          ours: summarize_opt_str(o),
          theirs: summarize_opt_str(t),
        });
      }
    }
  }

  let mut merged_refer: BTreeMap<String, Vec<String>> = BTreeMap::new();
  for src_ns in b_idx
    .refer_rules
    .keys()
    .chain(o_idx.refer_rules.keys())
    .chain(t_idx.refer_rules.keys())
    .collect::<BTreeSet<_>>()
  {
    let b_syms = b_idx.refer_rules.get(src_ns).map(Vec::as_slice).unwrap_or(&[]);
    let o_syms = o_idx.refer_rules.get(src_ns).map(Vec::as_slice).unwrap_or(&[]);
    let t_syms = t_idx.refer_rules.get(src_ns).map(Vec::as_slice).unwrap_or(&[]);
    let syms = merge_ordered_set(b_syms, o_syms, t_syms);
    if !syms.is_empty() {
      merged_refer.insert(src_ns.clone(), syms);
    }
  }

  let merged_other = merge_ordered_set(&b_idx.other_rules, &o_idx.other_rules, &t_idx.other_rules);
  let mut other_by_key: BTreeMap<String, Cirru> = BTreeMap::new();
  for node in merged_other {
    let key = node.format_one_liner().unwrap_or_else(|_| format!("{node}"));
    other_by_key.insert(key, node);
  }

  // Reconstruct rules deterministically: follow `ours` order, then new keys from `theirs`.
  let mut ordered_keys: Vec<RequireRuleKey> = Vec::new();
  for key in o_idx.order.iter().chain(t_idx.order.iter()) {
    if !ordered_keys.contains(key) {
      ordered_keys.push(key.clone());
    }
  }

  let mut merged_rules: Vec<Cirru> = Vec::new();
  for key in ordered_keys {
    match key {
      RequireRuleKey::As(src_ns) => {
        if let Some(alias) = merged_as.remove(&src_ns) {
          merged_rules.push(build_as_rule(&src_ns, &alias));
        }
      }
      RequireRuleKey::Default(src_ns) => {
        if let Some(alias) = merged_default.remove(&src_ns) {
          merged_rules.push(build_default_rule(&src_ns, &alias));
        }
      }
      RequireRuleKey::Refer(src_ns) => {
        if let Some(syms) = merged_refer.remove(&src_ns) {
          merged_rules.push(build_refer_rule(&src_ns, &syms));
        }
      }
      RequireRuleKey::Other(label) => {
        if let Some(node) = other_by_key.remove(&label) {
          merged_rules.push(node);
        }
      }
    }
  }

  // Verify no newly introduced alias/refer binding collisions across merged rules.
  let base_duplicates = collect_duplicate_bindings(&b_rules);
  let mut seen_bindings: HashMap<String, Arc<ImportRule>> = HashMap::new();
  let mut reported_bindings: BTreeSet<String> = BTreeSet::new();
  for rule in &merged_rules {
    if let Ok(pairs) = extract_import_rule(rule) {
      for (binding, target) in pairs {
        let name = binding.to_string();
        if let Some(prev) = seen_bindings.get(&name) {
          if prev.as_ref() != target.as_ref() && !base_duplicates.contains(&name) && reported_bindings.insert(name.clone()) {
            conflicts.push(MergeConflict {
              unit: format!("ns:{namespace}"),
              kind: "ns-require".to_owned(),
              namespace: Some(namespace.to_owned()),
              definition: None,
              field: Some("require".to_owned()),
              reason: format!("conflicting import binding `{name}` points to different targets across branches"),
              base: summarize_cirru(Some(base_code)),
              ours: summarize_cirru(Some(ours_code)),
              theirs: summarize_cirru(Some(theirs_code)),
            });
          }
        } else {
          seen_bindings.insert(name, target);
        }
      }
    }
  }

  build_ns_code(o_decl, &merged_rules)
}

fn resolve_merge_inputs(opts: &EditMergeCommand, snapshot_file: &str) -> Result<(String, String, String, String), String> {
  let has_pos = !opts.files.is_empty();
  let has_opt = opts.base.is_some() || opts.theirs.is_some();

  if has_pos && has_opt {
    return Err(
      "Cannot mix positional `<base> <ours> <theirs>` with `--base`/`--theirs` options. Use `calcit edit merge <base> <ours> <theirs> [--output <path>]`."
        .to_owned(),
    );
  }

  if has_pos {
    let [base, ours, theirs] = opts.files.as_slice() else {
      return Err(format!(
        "Expected three positional Snapshot paths (`<base> <ours> <theirs>`), got {}.",
        opts.files.len()
      ));
    };
    let output = opts.output.clone().unwrap_or_else(|| ours.clone());
    return Ok((base.clone(), ours.clone(), theirs.clone(), output));
  }

  if has_opt {
    let (Some(base), Some(theirs)) = (opts.base.clone(), opts.theirs.clone()) else {
      return Err(
        "Compatibility option form requires both `--base <base>` and `--theirs <theirs>` (or use positional `calcit edit merge <base> <ours> <theirs>`)."
          .to_owned(),
      );
    };
    let ours = snapshot_file.to_owned();
    let output = opts.output.clone().unwrap_or_else(|| ours.clone());
    return Ok((base, ours, theirs, output));
  }

  Err(
    "Missing merge inputs. Usage: `calcit edit merge <base> <ours> <theirs> [--output <path>]` or `calcit edit merge --setup-git`."
      .to_owned(),
  )
}

fn emit_merge_report(report: &MergeReport, output_format: StructuredOutputFormat) -> Result<(), String> {
  match output_format {
    StructuredOutputFormat::Json => {
      println!(
        "{}",
        serde_json::to_string(report).map_err(|error| format!("Failed to serialize merge report: {error}"))?
      );
    }
    StructuredOutputFormat::Edn => {
      let value = serde_json::to_value(report).map_err(|error| format!("Failed to encode merge report: {error}"))?;
      println!("{}", format_json_value_as_edn(&value)?);
    }
    StructuredOutputFormat::Human => {
      if report.ok {
        println!("{} Merged Snapshot into '{}'", "✓".green(), report.output.cyan());
        println!("Run `calcit --check-only` and the project tests before committing the merge.");
      } else {
        println!("# Snapshot merge conflicts\n");
        println!(
          "{} unit(s) conflicted; '{}' was left unchanged (no conflict markers written):\n",
          report.conflict_count, report.output
        );
        for conflict in &report.conflicts {
          println!("- `{}` ({})", conflict.unit, conflict.reason);
          println!("  - base: `{}`", conflict.base);
          println!("  - ours: `{}`", conflict.ours);
          println!("  - theirs: `{}`", conflict.theirs);
        }
      }
    }
  }
  Ok(())
}

/// Update `.gitattributes` content so `calcit.cirru` uses `merge=calcit-snapshot`.
/// Returns `(updated_content, status)` where status is `"created"`, `"updated"`, or `"unchanged"`.
pub(crate) fn ensure_gitattributes_entry(existing: Option<&str>) -> (String, &'static str) {
  let Some(content) = existing else {
    return (format!("{GITATTRIBUTES_PATTERN} {GITATTRIBUTES_ATTR}\n"), "created");
  };

  let mut lines: Vec<String> = Vec::new();
  let mut found_pattern = false;
  let mut changed = false;

  for raw_line in content.lines() {
    let trimmed = raw_line.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') {
      lines.push(raw_line.to_owned());
      continue;
    }
    let mut parts = trimmed.split_whitespace();
    if parts.next() == Some(GITATTRIBUTES_PATTERN) {
      found_pattern = true;
      let attrs: Vec<&str> = parts.collect();
      if attrs.contains(&GITATTRIBUTES_ATTR) {
        lines.push(raw_line.to_owned());
      } else {
        changed = true;
        let mut new_attrs: Vec<&str> = Vec::new();
        let mut replaced_merge = false;
        for attr in attrs {
          if attr.starts_with("merge=") {
            if !replaced_merge {
              new_attrs.push(GITATTRIBUTES_ATTR);
              replaced_merge = true;
            }
          } else {
            new_attrs.push(attr);
          }
        }
        if !replaced_merge {
          new_attrs.push(GITATTRIBUTES_ATTR);
        }
        lines.push(format!("{GITATTRIBUTES_PATTERN} {}", new_attrs.join(" ")));
      }
    } else {
      lines.push(raw_line.to_owned());
    }
  }

  if !found_pattern {
    lines.push(format!("{GITATTRIBUTES_PATTERN} {GITATTRIBUTES_ATTR}"));
    changed = true;
  }

  if !changed {
    return (content.to_owned(), "unchanged");
  }

  let mut out = lines.join("\n");
  out.push('\n');
  (out, "updated")
}

fn handle_setup_git(opts: &EditMergeCommand, output_format: StructuredOutputFormat) -> Result<(), String> {
  if !opts.files.is_empty() || opts.base.is_some() || opts.theirs.is_some() || opts.output.is_some() {
    return Err("`calcit edit merge --setup-git` does not accept merge file paths or `--output`.".to_owned());
  }

  let toplevel = Command::new("git")
    .args(["rev-parse", "--show-toplevel"])
    .output()
    .map_err(|error| format!("Failed to invoke `git`: {error}"))?;
  if !toplevel.status.success() {
    return Err("Not inside a Git repository; run `calcit edit merge --setup-git` inside a Git worktree.".to_owned());
  }
  let repo_root = String::from_utf8_lossy(&toplevel.stdout).trim().to_owned();
  if repo_root.is_empty() {
    return Err("Could not determine Git repository root.".to_owned());
  }

  for (key, value) in [
    (format!("merge.{GIT_DRIVER_NAME}.name"), GIT_DRIVER_DESCRIPTION),
    (format!("merge.{GIT_DRIVER_NAME}.driver"), GIT_DRIVER_COMMAND),
  ] {
    let status = Command::new("git")
      .current_dir(&repo_root)
      .args(["config", "--local", &key, value])
      .output()
      .map_err(|error| format!("Failed to run `git config --local {key}`: {error}"))?;
    if !status.status.success() {
      let stderr = String::from_utf8_lossy(&status.stderr);
      return Err(format!("`git config --local {key}` failed: {}", stderr.trim()));
    }
  }

  let gitattributes_path = Path::new(&repo_root).join(".gitattributes");
  let existing = if gitattributes_path.exists() {
    Some(
      fs::read_to_string(&gitattributes_path).map_err(|error| format!("Failed to read '{}': {error}", gitattributes_path.display()))?,
    )
  } else {
    None
  };
  let (next_content, status) = ensure_gitattributes_entry(existing.as_deref());
  if status != "unchanged" {
    stage_atomic_file(&gitattributes_path, next_content.as_bytes(), ".gitattributes")?.commit()?;
  }

  let report = SetupGitReport {
    ok: true,
    repo_root: repo_root.clone(),
    driver_name: GIT_DRIVER_NAME.to_owned(),
    driver_command: GIT_DRIVER_COMMAND.to_owned(),
    git_config_scope: "local".to_owned(),
    gitattributes_path: gitattributes_path.display().to_string(),
    gitattributes_status: status.to_owned(),
  };

  match output_format {
    StructuredOutputFormat::Json => {
      println!(
        "{}",
        serde_json::to_string(&report).map_err(|error| format!("Failed to serialize setup-git report: {error}"))?
      );
    }
    StructuredOutputFormat::Edn => {
      let value = serde_json::to_value(&report).map_err(|error| format!("Failed to encode setup-git report: {error}"))?;
      println!("{}", format_json_value_as_edn(&value)?);
    }
    StructuredOutputFormat::Human => {
      println!(
        "{} Configured repo-local Git merge driver `{}` in '{}'",
        "✓".green(),
        GIT_DRIVER_NAME.cyan(),
        repo_root
      );
      println!("- `.git/config` (local): `merge.{GIT_DRIVER_NAME}.driver = {GIT_DRIVER_COMMAND}`");
      println!("- `.gitattributes` ({status}): `{GITATTRIBUTES_PATTERN} {GITATTRIBUTES_ATTR}`");
    }
  }
  Ok(())
}

/// Entry point for `calcit edit merge`.
pub(super) fn handle_merge(opts: &EditMergeCommand, snapshot_file: &str) -> Result<(), String> {
  let output_format = StructuredOutputFormat::parse(&opts.format, "edit merge")?;
  let _structured_guard = super::super::common::StructuredMutationOutputGuard::new(output_format != StructuredOutputFormat::Human);

  if opts.setup_git {
    return handle_setup_git(opts, output_format);
  }

  let (base_path, ours_path, theirs_path, output_path) = resolve_merge_inputs(opts, snapshot_file)?;
  let base = load_merge_snapshot(&base_path)?;
  let ours = load_merge_snapshot(&ours_path)?;
  let theirs = load_merge_snapshot(&theirs_path)?;

  let result = merge_snapshots_ast(&base, &ours, &theirs)?;
  if result.conflicts.is_empty() {
    let content = snapshot::preserve_existing_shebang(&ours_path, render_snapshot_content(&result.merged)?);
    stage_atomic_file(Path::new(&output_path), content.as_bytes(), "merged Snapshot")?.commit()?;
    let report = MergeReport {
      ok: true,
      status: "merged",
      base: base_path,
      ours: ours_path,
      theirs: theirs_path,
      output: output_path,
      written: true,
      conflict_count: 0,
      conflicts: vec![],
    };
    emit_merge_report(&report, output_format)?;
    return Ok(());
  }

  // Fail-closed: do NOT overwrite `<ours>` or `<output>` on semantic conflict.
  let conflict_count = result.conflicts.len();
  let report = MergeReport {
    ok: false,
    status: "conflict",
    base: base_path,
    ours: ours_path,
    theirs: theirs_path,
    output: output_path,
    written: false,
    conflict_count,
    conflicts: result.conflicts,
  };
  emit_merge_report(&report, output_format)?;
  Err(format!(
    "{conflict_count} Snapshot unit(s) conflict; resolve them with `calcit edit`, then run `calcit --check-only`"
  ))
}

#[cfg(test)]
mod tests {
  use super::*;
  use calcit_core::calcit::DYNAMIC_TYPE;
  use calcit_core::snapshot::{ModuleTarget, SnapshotRunMode};
  use cirru_edn::EdnTag;
  use std::collections::HashSet;

  fn parse_cirru(code: &str) -> Cirru {
    cirru_parser::parse(code)
      .expect("cirru should parse")
      .into_iter()
      .next()
      .expect("non-empty cirru")
  }

  fn make_entry(code: &str) -> CodeEntry {
    CodeEntry {
      doc: String::new(),
      examples: vec![],
      tests: vec![],
      tags: HashSet::new(),
      code: parse_cirru(code),
      schema: DYNAMIC_TYPE.clone(),
      ffi: None,
    }
  }

  fn make_base_snapshot() -> Snapshot {
    let mut entries = HashMap::new();
    entries.insert(
      "default".to_owned(),
      SnapshotEntry {
        mode: SnapshotRunMode::Native,
        init_fn: "app.main/main!".to_owned(),
        reload_fn: "app.main/reload!".to_owned(),
        description: "main app".to_owned(),
        modules: vec!["mod-a/calcit.cirru".to_owned(), "mod-b/calcit.cirru".to_owned()],
        type_slots: HashMap::new(),
        feature_policy: HashMap::new(),
        target: None,
      },
    );
    let mut defs = HashMap::new();
    defs.insert("main!".to_owned(), make_entry("defn main! () (println |hi)"));
    defs.insert("helper".to_owned(), make_entry("defn helper (x) (+ x 1)"));

    let mut files = HashMap::new();
    files.insert(
      "app.main".to_owned(),
      FileInSnapShot {
        ns: NsEntry {
          doc: "Main namespace".to_owned(),
          code: parse_cirru("ns app.main\n  :require\n    app.util :refer $ u1"),
        },
        defs,
      },
    );

    Snapshot {
      package: "app".to_owned(),
      about: Some("demo".to_owned()),
      version: "0.1.0".to_owned(),
      targets: vec![ModuleTarget::Native],
      entries,
      files,
      verification: VerificationConfig::default(),
      active_entry: "default".to_owned(),
    }
  }

  #[test]
  fn merges_disjoint_defs_and_namespaces_cleanly() {
    let base = make_base_snapshot();
    let mut ours = base.clone();
    let mut theirs = base.clone();

    ours
      .files
      .get_mut("app.main")
      .unwrap()
      .defs
      .insert("from-ours".to_owned(), make_entry("defn from-ours () 1"));
    theirs
      .files
      .get_mut("app.main")
      .unwrap()
      .defs
      .insert("from-theirs".to_owned(), make_entry("defn from-theirs () 2"));
    theirs.files.insert(
      "app.extra".to_owned(),
      FileInSnapShot {
        ns: NsEntry {
          doc: String::new(),
          code: parse_cirru("ns app.extra"),
        },
        defs: HashMap::from([("ping".to_owned(), make_entry("defn ping () :pong"))]),
      },
    );

    let result = merge_snapshots_ast(&base, &ours, &theirs).expect("merge succeeds");
    assert!(result.conflicts.is_empty(), "unexpected conflicts: {:?}", result.conflicts);
    let main_defs = &result.merged.files["app.main"].defs;
    assert!(main_defs.contains_key("from-ours"));
    assert!(main_defs.contains_key("from-theirs"));
    assert!(main_defs.contains_key("main!"));
    assert!(result.merged.files.contains_key("app.extra"));
  }

  #[test]
  fn converges_semantically_equivalent_definition_edits() {
    let base = make_base_snapshot();
    let mut ours = base.clone();
    let mut theirs = base.clone();

    let mut o_entry = make_entry("defn helper (x) (+ x 2)");
    o_entry.tags = HashSet::from([EdnTag::new("alpha"), EdnTag::new("beta")]);
    let mut t_entry = make_entry("defn helper (x) (+ x 2)");
    t_entry.tags = HashSet::from([EdnTag::new("beta"), EdnTag::new("alpha")]);

    ours.files.get_mut("app.main").unwrap().defs.insert("helper".to_owned(), o_entry);
    theirs.files.get_mut("app.main").unwrap().defs.insert("helper".to_owned(), t_entry);

    let result = merge_snapshots_ast(&base, &ours, &theirs).expect("merge succeeds");
    assert!(result.conflicts.is_empty(), "equivalent edits must converge cleanly");
  }

  #[test]
  fn merges_non_conflicting_ns_require_additions_and_refer_symbols() {
    let base = make_base_snapshot();
    let mut ours = base.clone();
    let mut theirs = base.clone();

    ours.files.get_mut("app.main").unwrap().ns.code =
      parse_cirru("ns app.main\n  :require\n    app.util :refer $ u1 u2\n    app.alpha :as alpha");
    theirs.files.get_mut("app.main").unwrap().ns.code =
      parse_cirru("ns app.main\n  :require\n    app.util :refer $ u1 u3\n    app.beta :as beta");

    let result = merge_snapshots_ast(&base, &ours, &theirs).expect("merge succeeds");
    assert!(result.conflicts.is_empty(), "unexpected conflicts: {:?}", result.conflicts);
    let rendered_ns = result.merged.files["app.main"].ns.code.format_one_liner().expect("format ns");
    assert!(rendered_ns.contains("app.alpha :as alpha"), "{rendered_ns}");
    assert!(rendered_ns.contains("app.beta :as beta"), "{rendered_ns}");
    assert!(rendered_ns.contains("u1 u2 u3"), "{rendered_ns}");
  }

  #[test]
  fn detects_conflicting_ns_require_alias_and_refer_collisions() {
    let base = make_base_snapshot();
    let mut ours = base.clone();
    let mut theirs = base.clone();

    ours.files.get_mut("app.main").unwrap().ns.code =
      parse_cirru("ns app.main\n  :require\n    app.util :refer $ u1\n    app.a :as shared");
    theirs.files.get_mut("app.main").unwrap().ns.code =
      parse_cirru("ns app.main\n  :require\n    app.util :refer $ u1\n    app.b :as shared");

    let result = merge_snapshots_ast(&base, &ours, &theirs).expect("merge runs");
    assert_eq!(result.conflicts.len(), 1);
    assert_eq!(result.conflicts[0].unit, "ns:app.main");
    assert_eq!(result.conflicts[0].kind, "ns-require");
    assert!(result.conflicts[0].reason.contains("shared"));

    // Same referred symbol from different namespaces must also conflict.
    let mut ours2 = base.clone();
    let mut theirs2 = base.clone();
    ours2.files.get_mut("app.main").unwrap().ns.code =
      parse_cirru("ns app.main\n  :require\n    app.util :refer $ u1\n    app.a :refer $ dup");
    theirs2.files.get_mut("app.main").unwrap().ns.code =
      parse_cirru("ns app.main\n  :require\n    app.util :refer $ u1\n    app.b :refer $ dup");

    let result2 = merge_snapshots_ast(&base, &ours2, &theirs2).expect("merge runs");
    assert_eq!(result2.conflicts.len(), 1);
    assert_eq!(result2.conflicts[0].kind, "ns-require");
    assert!(result2.conflicts[0].reason.contains("dup"));
  }

  #[test]
  fn merges_entry_fields_and_modules_deterministically() {
    let base = make_base_snapshot();
    let mut ours = base.clone();
    let mut theirs = base.clone();

    let o_entry = ours.entries.get_mut("default").unwrap();
    o_entry.init_fn = "app.main/start!".to_owned();
    o_entry.modules = vec!["mod-a/calcit.cirru".to_owned(), "mod-c/calcit.cirru".to_owned()];

    let t_entry = theirs.entries.get_mut("default").unwrap();
    t_entry.reload_fn = "app.main/hot!".to_owned();
    t_entry.modules = vec![
      "mod-a/calcit.cirru".to_owned(),
      "mod-b/calcit.cirru".to_owned(),
      "mod-d/calcit.cirru".to_owned(),
    ];

    // Also test independent project fields
    ours.version = "0.2.0".to_owned();
    theirs.about = Some("updated description".to_owned());

    let result = merge_snapshots_ast(&base, &ours, &theirs).expect("merge succeeds");
    assert!(result.conflicts.is_empty(), "unexpected conflicts: {:?}", result.conflicts);
    assert_eq!(result.merged.version, "0.2.0");
    assert_eq!(result.merged.about.as_deref(), Some("updated description"));
    let entry = &result.merged.entries["default"];
    assert_eq!(entry.init_fn, "app.main/start!");
    assert_eq!(entry.reload_fn, "app.main/hot!");
    // mod-b was removed by ours, mod-c added by ours, mod-d added by theirs
    assert_eq!(
      entry.modules,
      vec![
        "mod-a/calcit.cirru".to_owned(),
        "mod-c/calcit.cirru".to_owned(),
        "mod-d/calcit.cirru".to_owned()
      ]
    );
  }

  #[test]
  fn reports_definition_modify_and_modify_delete_conflicts() {
    let base = make_base_snapshot();
    let mut ours = base.clone();
    let mut theirs = base.clone();

    ours
      .files
      .get_mut("app.main")
      .unwrap()
      .defs
      .insert("helper".to_owned(), make_entry("defn helper (x) (+ x 10)"));
    theirs.files.get_mut("app.main").unwrap().defs.remove("helper");

    let result = merge_snapshots_ast(&base, &ours, &theirs).expect("merge runs");
    assert_eq!(result.conflicts.len(), 1);
    assert_eq!(result.conflicts[0].unit, "def:app.main/helper");
    assert_eq!(result.conflicts[0].reason, "modified in ours, deleted in theirs");
  }

  #[test]
  fn ensure_gitattributes_entry_is_idempotent_and_upgrades_existing() {
    let (created, status) = ensure_gitattributes_entry(None);
    assert_eq!(status, "created");
    assert_eq!(created, "calcit.cirru merge=calcit-snapshot\n");

    let (same, status) = ensure_gitattributes_entry(Some(&created));
    assert_eq!(status, "unchanged");
    assert_eq!(same, created);

    let (upgraded, status) = ensure_gitattributes_entry(Some("*.png binary\ncalcit.cirru merge=calcit\n"));
    assert_eq!(status, "updated");
    assert_eq!(upgraded, "*.png binary\ncalcit.cirru merge=calcit-snapshot\n");

    let (appended, status) = ensure_gitattributes_entry(Some("*.png binary\n"));
    assert_eq!(status, "updated");
    assert_eq!(appended, "*.png binary\ncalcit.cirru merge=calcit-snapshot\n");
  }
}
